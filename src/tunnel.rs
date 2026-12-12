//! Remote access without port forwarding.
//!
//! The upstream product brokers its own relay (T3 Connect). This build keeps the
//! same practical outcome with a standard Cloudflare quick tunnel, or any
//! command supplied through `T3CODE_TUNNEL_CMD`. The public URL is persisted in
//! `state.json` and printed by `t3 status`.

use crate::app::AppState;
use crate::types::TunnelState;
use crate::util::{now_secs, which};
use anyhow::{Context, Result};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

pub async fn run(state: Arc<AppState>) -> Result<()> {
    let port = state.config.port;
    let mut child = if let Ok(custom) = std::env::var("T3CODE_TUNNEL_CMD") {
        if custom.trim().is_empty() {
            anyhow::bail!("T3CODE_TUNNEL_CMD is empty");
        }
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(custom);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd.spawn().context("spawn T3CODE_TUNNEL_CMD")?
    } else if let Some(path) = which("cloudflared") {
        let mut cmd = Command::new(path);
        cmd.arg("tunnel")
            .arg("--url")
            .arg(format!("http://127.0.0.1:{port}"))
            .arg("--no-autoupdate")
            .arg("--loglevel")
            .arg("info")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cmd.spawn().context("spawn cloudflared")?
    } else {
        println!("No tunnel provider found.");
        println!("Install cloudflared (https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/downloads/),");
        println!("or set T3CODE_TUNNEL_CMD to any command that prints a public URL.");
        println!("LAN pairing still works: `t3 serve --lan` then `t3 pair`.");
        return Ok(());
    };

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (url_tx, mut url_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    for (stream, label) in [
        (stdout.map(StreamKind::Out), "stdout"),
        (stderr.map(StreamKind::Err), "stderr"),
    ] {
        let Some(stream) = stream else { continue };
        let url_tx = url_tx.clone();
        tokio::spawn(async move {
            match stream {
                StreamKind::Out(out) => {
                    let mut lines = BufReader::new(out).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        tracing::debug!(target: "tunnel", "[{label}] {line}");
                        if let Some(url) = extract_url(&line) {
                            let _ = url_tx.send(url);
                        }
                    }
                }
                StreamKind::Err(err) => {
                    let mut lines = BufReader::new(err).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        tracing::debug!(target: "tunnel", "[{label}] {line}");
                        if let Some(url) = extract_url(&line) {
                            let _ = url_tx.send(url);
                        }
                    }
                }
            }
        });
    }

    let url = tokio::time::timeout(Duration::from_secs(30), url_rx.recv())
        .await
        .ok()
        .flatten();

    match url {
        Some(url) => {
            let pair_token = {
                let mut store = state.store.lock().await;
                let (_session, token) = store.add_session("tunnel", vec!["*".into()]);
                let _ = store.save();
                token
            };
            println!("Tunnel ready: {url}");
            println!("Pair URL: {url}/?token={pair_token}");
            let mut store = state.store.lock().await;
            store.set_tunnel(Some(TunnelState {
                url: url.clone(),
                provider: if std::env::var("T3CODE_TUNNEL_CMD").is_ok() {
                    "custom".into()
                } else {
                    "cloudflared".into()
                },
                started_at: now_secs(),
            }));
            let _ = store.save();
        }
        None => {
            println!("Tunnel started, but no public URL was reported yet.");
            println!("Run `t3 status` in a moment, or check the tunnel logs.");
        }
    }

    tokio::select! {
        status = child.wait() => {
            let status = status?;
            let mut store = state.store.lock().await;
            store.set_tunnel(None);
            let _ = store.save();
            anyhow::bail!("tunnel exited with {status}");
        }
        _ = tokio::signal::ctrl_c() => {
            let _ = child.start_kill();
            let mut store = state.store.lock().await;
            store.set_tunnel(None);
            let _ = store.save();
            Ok(())
        }
    }
}

enum StreamKind {
    Out(tokio::process::ChildStdout),
    Err(tokio::process::ChildStderr),
}

fn extract_url(line: &str) -> Option<String> {
    for token in line.split_whitespace() {
        let token = token.trim_matches(|c: char| {
            c == '"' || c == '\'' || c == ',' || c == ')' || c == '('
        });
        if token.starts_with("https://") && token.len() > 12 {
            return Some(token.trim_end_matches('/').to_string());
        }
    }
    None
}

