//! Harness adapters.
//!
//! Two integration shapes are supported:
//!   * `native` – one-shot CLI processes (Codex `exec`, Claude `-p`, Pi RPC).
//!     The process exits between turns, so an idle environment uses no agent
//!     memory at all.
//!   * `acp` – the Agent Client Protocol over stdio. Used by Antigravity
//!     (`agy acp`) and any user-provided ACP agent.
//!
//! Every child is started in its own process group with a small Node heap cap
//! and an optional RLIMIT_AS, so a runaway agent cannot take the Pi down.

pub mod acp;
pub mod native;

use crate::types::ResolvedHarness;
use crate::util::{apply_rlimit_as_mb, kill_group};
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub struct TurnRequest {
    pub thread_id: String,
    pub cwd: PathBuf,
    pub prompt: String,
    pub model: Option<String>,
    pub resume: Option<String>,
    pub permission_mode: String,
    pub harness: ResolvedHarness,
    pub node_heap_mb: u32,
    pub memory_limit_mb: u64,
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub enum AgentEvent {
    Session(String),
    Text(String),
    Thinking(String),
    Tool {
        name: String,
        status: String,
        input: Value,
        output: Option<String>,
    },
    Notice(String),
    Usage {
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
    },
    Done { text: String },
    Error(String),
}

#[derive(Clone, Default)]
pub struct Cancel {
    inner: Arc<CancelInner>,
}

#[derive(Default)]
struct CancelInner {
    flag: AtomicBool,
    pids: Mutex<Vec<u32>>,
}

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_cancelled(&self) -> bool {
        self.inner.flag.load(Ordering::Relaxed)
    }

    pub fn cancel(&self) {
        self.inner.flag.store(true, Ordering::SeqCst);
        let pids = self.inner.pids.lock().unwrap().clone();
        for pid in pids {
            kill_group(pid, libc::SIGTERM);
        }
    }

    pub fn attach(&self, pid: u32) {
        if pid > 0 {
            self.inner.pids.lock().unwrap().push(pid);
        }
    }

    pub fn detach(&self, pid: u32) {
        self.inner.pids.lock().unwrap().retain(|p| *p != pid);
    }
}

/// Spawn a child using the memory-frugal profile.
pub fn spawn_child(req: &TurnRequest, extra_args: &[String]) -> Result<Child> {
    if req.harness.command.trim().is_empty() {
        anyhow::bail!(
            "harness `{}` has no executable configured; set a binary path with `t3 provider set`",
            req.harness.kind
        );
    }
    let mut cmd = Command::new(&req.harness.command);
    cmd.args(&req.harness.args);
    cmd.args(extra_args);
    cmd.current_dir(&req.cwd);
    cmd.env("T3CODE_THREAD_ID", &req.thread_id);
    cmd.env("T3CODE_SERVER", "1");
    cmd.env("CI", "1");
    cmd.env("NO_COLOR", "1");
    cmd.env("TERM", "dumb");
    if req.node_heap_mb > 0 {
        let existing = std::env::var("NODE_OPTIONS").unwrap_or_default();
        let opt = format!("--max-old-space-size={}", req.node_heap_mb);
        if existing.trim().is_empty() {
            cmd.env("NODE_OPTIONS", opt);
        } else if !existing.contains("--max-old-space-size") {
            cmd.env("NODE_OPTIONS", format!("{existing} {opt}"));
        }
    }
    for (k, v) in &req.env {
        cmd.env(k, v);
    }
    cmd.stdin(std::process::Stdio::piped());
    cmd.stdout(std::process::Stdio::piped());
    cmd.stderr(std::process::Stdio::piped());
    cmd.kill_on_drop(true);

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let std_cmd = cmd.as_std_mut();
        std_cmd.process_group(0);
        let limit = req.memory_limit_mb;
        if limit > 0 {
            unsafe {
                std_cmd.pre_exec(move || {
                    apply_rlimit_as_mb(limit);
                    Ok(())
                });
            }
        }
    }

    cmd.spawn()
        .with_context(|| format!("spawn {} {:?}", req.harness.command, extra_args))
}

pub fn drain_stderr(child: &mut Child, label: String) -> Arc<Mutex<String>> {
    let tail = Arc::new(Mutex::new(String::new()));
    if let Some(stderr) = child.stderr.take() {
        let tail = tail.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            let mut count = 0u64;
            while let Ok(Some(line)) = lines.next_line().await {
                count += 1;
                if count <= 40 {
                    tracing::debug!(target: "harness", "[{label}] {line}");
                }
                let mut t = tail.lock().unwrap();
                if t.len() < 4096 {
                    t.push_str(&line);
                    t.push('\n');
                }
            }
        });
    }
    tail
}

/// Dispatch a turn to the right adapter and stream events back.
pub async fn run_turn(
    req: TurnRequest,
    tx: mpsc::Sender<AgentEvent>,
    cancel: Cancel,
) -> Result<()> {
    if req.harness.mode == "acp" || req.harness.kind == "antigravity" {
        return acp::run(req, tx, cancel).await;
    }
    native::run(req, tx, cancel).await
}


pub fn text_of(v: &Value) -> Option<String> {
    if let Some(s) = v.as_str() {
        return Some(s.to_string());
    }
    if let Some(arr) = v.as_array() {
        let mut out = String::new();
        for item in arr {
            if let Some(s) = item.get("text").and_then(Value::as_str) {
                out.push_str(s);
            } else if let Some(s) = item.get("content").and_then(Value::as_str) {
                out.push_str(s);
            }
        }
        if !out.is_empty() {
            return Some(out);
        }
    }
    v.get("text")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            v.get("content")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
}


pub async fn send_event(tx: &mpsc::Sender<AgentEvent>, event: AgentEvent) {
    let _ = tx.send(event).await;
}

/// Give a harness a moment to flush its session, then kill the whole group.
pub async fn terminate_child(child: &mut Child, pid: u32) {
    #[cfg(unix)]
    kill_group(pid, libc::SIGTERM);
    #[cfg(not(unix))]
    let _ = child.start_kill();
    if tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .is_err()
    {
        let _ = child.start_kill();
        let _ = child.wait().await;
    }
}
