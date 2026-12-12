//! Remote access without port forwarding.
//!
//! The upstream product brokers its own relay (T3 Connect). This build keeps the
//! same practical outcome with a standard Cloudflare quick tunnel, or any
//! command supplied through `T3CODE_TUNNEL_CMD`. The public URL is persisted in
//! `state.json` and printed by `t3 status`.

use crate::app::AppState;
use crate::types::TunnelState;
use crate::util::now_secs;
use anyhow::{Context, Result};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

pub async fn run(state: Arc<AppState>) -> Result<()> {
    let port = state.config.port;
    let provider = if std::env::var("T3CODE_TUNNEL_CMD").is_ok() {
        "custom"
    } else {
        "cloudflared"
    };
    // cloudflared's banner mentions its terms URL before the real tunnel URL.
    let try_only = provider == "cloudflared";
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
    } else {
        let path = crate::cloudflared::ensure(&state.config.base_dir).await?;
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
                        if let Some(url) = extract_url(&line, try_only) {
                            let _ = url_tx.send(url);
                        }
                    }
                }
                StreamKind::Err(err) => {
                    let mut lines = BufReader::new(err).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        tracing::debug!(target: "tunnel", "[{label}] {line}");
                        if let Some(url) = extract_url(&line, try_only) {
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
            let (environment_id, _, _, _) = state.credentials().await;
            let pair_token = {
                let mut store = state.store.lock().await;
                let (_session, token) = store.add_session("tunnel", vec!["*".into()]);
                let _ = store.save();
                token
            };
            let host = crate::util::host_from_url(&url).unwrap_or_else(|| "127.0.0.1".into());
            println!("Tunnel ready: {url}");
            println!("Pair URL:     {url}/?token={pair_token}");
            println!();
            println!("Open this on your PC or phone:");
            println!(
                "t3code://pair?host={host}&port=443&token={pair_token}&environmentId={environment_id}"
            );
            let mut store = state.store.lock().await;
            store.set_tunnel(Some(TunnelState {
                url: url.clone(),
                provider: provider.to_string(),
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

fn extract_url(line: &str, try_only: bool) -> Option<String> {
    for (idx, _) in line.match_indices("https://") {
        let rest = &line[idx..];
        let end = rest
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(
                        c,
                        '"' | '\'' | '│' | '|' | '<' | '>' | ')' | '(' | ',' | '`'
                    )
            })
            .unwrap_or(rest.len());
        let url = rest[..end].trim_end_matches('/');
        if url.len() <= "https://".len() + 2 {
            continue;
        }
        let Some(host) = crate::util::host_from_url(url) else {
            continue;
        };
        if try_only {
            if host.ends_with(".trycloudflare.com") {
                return Some(url.to_string());
            }
        } else if host != "www.cloudflare.com"
            && host != "cloudflare.com"
            && !url.contains("/website-terms")
        {
            return Some(url.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_cloudflared_terms_banner() {
        let line = "Terms of Use (https://www.cloudflare.com/website-terms/), and";
        assert_eq!(extract_url(line, true), None);
    }

    #[test]
    fn finds_quick_tunnel_url_in_box() {
        let line = "2026 INF |  https://radio-lanka-ours-leave.trycloudflare.com   |";
        assert_eq!(
            extract_url(line, true).as_deref(),
            Some("https://radio-lanka-ours-leave.trycloudflare.com")
        );
    }

    #[test]
    fn custom_tunnel_accepts_other_hosts() {
        let line = "forwarding https://my-tunnel.example.net";
        assert_eq!(
            extract_url(line, false).as_deref(),
            Some("https://my-tunnel.example.net")
        );
    }
}
