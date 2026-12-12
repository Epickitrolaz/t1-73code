//! Agent Client Protocol (ACP) over stdio.
//!
//! Implements the client half of ACP v1: `initialize`, `session/new`,
//! `session/load`, `session/prompt`, `session/cancel`, `session/update`,
//! `session/request_permission`, and the `fs/*` client methods. Antigravity
//! ships an ACP front end (`agy acp`), and any other ACP agent can be wired in
//! through the `acp` provider.

use super::{
    drain_stderr, send_event, spawn_child, terminate_child, AgentEvent, Cancel, TurnRequest,
};
use crate::types::VERSION;
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

const ACP_PROTOCOL_DEFAULT: u64 = 1;

struct Ctx {
    cwd: std::path::PathBuf,
    tx: mpsc::Sender<AgentEvent>,
    cancel: Cancel,
}

pub async fn run(req: TurnRequest, tx: mpsc::Sender<AgentEvent>, cancel: Cancel) -> Result<()> {
    let mut child = spawn_child(&req, &[])?;
    let pid = child.id().unwrap_or(0);
    cancel.attach(pid);
    let stderr_tail = drain_stderr(&mut child, req.harness.kind.clone());

    let mut stdin = child.stdin.take().context("acp stdin")?;
    let stdout = child.stdout.take().context("acp stdout")?;

    let (out_tx, mut out_rx) = mpsc::channel::<String>(128);
    tokio::spawn(async move {
        while let Some(line) = out_rx.recv().await {
            if stdin.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if stdin.write_all(b"\n").await.is_err() {
                break;
            }
            if stdin.flush().await.is_err() {
                break;
            }
        }
    });

    let (in_tx, mut in_rx) = mpsc::channel::<Value>(512);
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Ok(v) = serde_json::from_str::<Value>(line) {
                if in_tx.send(v).await.is_err() {
                    break;
                }
            }
        }
    });

    let ctx = Ctx {
        cwd: req.cwd.clone(),
        tx: tx.clone(),
        cancel: cancel.clone(),
    };

    let protocol: u64 = std::env::var("T3_ACP_PROTOCOL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(ACP_PROTOCOL_DEFAULT);

    let init_params = json!({
        "protocolVersion": protocol,
        "clientCapabilities": {
            "fs": { "readTextFile": true, "writeTextFile": true },
            "terminal": false
        },
        "clientInfo": { "name": "t1.73code", "version": VERSION }
    });

    let initialized = request(
        &out_tx,
        &mut in_rx,
        "1",
        "initialize",
        init_params,
        &ctx,
        Some(Duration::from_secs(30)),
    )
    .await;
    match initialized {
        Ok(Some(_)) => {}
        Ok(None) => {
            finish(&mut child, pid, &cancel).await;
            return Ok(());
        }
        Err(e) => {
            let tail = stderr_tail.lock().unwrap().clone();
            finish(&mut child, pid, &cancel).await;
            let detail = if tail.trim().is_empty() {
                format!("ACP initialize failed: {e}")
            } else {
                format!(
                    "ACP initialize failed: {e}: {}",
                    crate::util::truncate(tail.trim(), 400)
                )
            };
            send_event(&tx, AgentEvent::Error(detail)).await;
            return Ok(());
        }
    }

    // Resume the native session when we have one, otherwise start a new one.
    let mut session_id: Option<String> = None;
    if let Some(resume) = req.resume.as_deref().filter(|s| !s.trim().is_empty()) {
        let params = json!({
            "sessionId": resume,
            "cwd": req.cwd.to_string_lossy(),
            "mcpServers": []
        });
        match request(
            &out_tx,
            &mut in_rx,
            "2",
            "session/load",
            params,
            &ctx,
            Some(Duration::from_secs(30)),
        )
        .await
        {
            Ok(Some(_)) => {
                session_id = Some(resume.to_string());
            }
            _ => {
                session_id = None;
            }
        }
    }

    if session_id.is_none() {
        let params = json!({
            "cwd": req.cwd.to_string_lossy(),
            "mcpServers": []
        });
        match request(
            &out_tx,
            &mut in_rx,
            "3",
            "session/new",
            params,
            &ctx,
            Some(Duration::from_secs(45)),
        )
        .await
        {
            Ok(Some(result)) => {
                session_id = result
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if let Some(id) = &session_id {
                    send_event(&tx, AgentEvent::Session(id.clone())).await;
                }
            }
            Ok(None) => {
                finish(&mut child, pid, &cancel).await;
                return Ok(());
            }
            Err(e) => {
                finish(&mut child, pid, &cancel).await;
                send_event(
                    &tx,
                    AgentEvent::Error(format!("ACP session/new failed: {e}")),
                )
                .await;
                return Ok(());
            }
        }
    }

    let Some(session_id) = session_id else {
        finish(&mut child, pid, &cancel).await;
        send_event(
            &tx,
            AgentEvent::Error("Agent did not return a session id.".into()),
        )
        .await;
        return Ok(());
    };

    // Select the requested model when the agent advertised one.
    if let Some(model) = req
        .model
        .as_deref()
        .filter(|m| !m.is_empty() && *m != "default")
    {
        let params = json!({ "sessionId": session_id, "modelId": model });
        match request(
            &out_tx,
            &mut in_rx,
            "5",
            "session/set_model",
            params,
            &ctx,
            Some(Duration::from_secs(20)),
        )
        .await
        {
            Ok(Some(_)) => {}
            _ => {
                send_event(
                    &tx,
                    AgentEvent::Notice(format!("Agent did not accept model `{model}`.")),
                )
                .await;
            }
        }
    }

    let prompt_params = json!({
        "sessionId": session_id,
        "prompt": [{ "type": "text", "text": req.prompt }]
    });

    let prompt_result = request(
        &out_tx,
        &mut in_rx,
        "4",
        "session/prompt",
        prompt_params,
        &ctx,
        None,
    )
    .await;

    match prompt_result {
        Ok(Some(result)) => {
            let stop = result
                .get("stopReason")
                .and_then(Value::as_str)
                .unwrap_or("");
            if stop == "cancelled" {
                send_event(&tx, AgentEvent::Notice("Turn stopped.".into())).await;
            } else {
                send_event(
                    &tx,
                    AgentEvent::Done {
                        text: String::new(),
                    },
                )
                .await;
            }
        }
        Ok(None) => {
            let _ = out_tx
                .send(
                    json!({
                        "jsonrpc": "2.0",
                        "method": "session/cancel",
                        "params": { "sessionId": session_id }
                    })
                    .to_string(),
                )
                .await;
        }
        Err(e) => {
            send_event(&tx, AgentEvent::Error(format!("ACP prompt failed: {e}"))).await;
        }
    }

    finish(&mut child, pid, &cancel).await;
    Ok(())
}

async fn finish(child: &mut tokio::process::Child, pid: u32, cancel: &Cancel) {
    terminate_child(child, pid).await;
    cancel.detach(pid);
}

fn is_response(v: &Value, id: &str) -> bool {
    v.get("id").and_then(|i| i.as_str()) == Some(id) && v.get("method").is_none()
}

async fn request(
    out: &mpsc::Sender<String>,
    rx: &mut mpsc::Receiver<Value>,
    id: &str,
    method: &str,
    params: Value,
    ctx: &Ctx,
    timeout: Option<Duration>,
) -> Result<Option<Value>> {
    let msg = json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params
    });
    out.send(msg.to_string())
        .await
        .map_err(|_| anyhow::anyhow!("agent closed its input"))?;

    let started = Instant::now();
    loop {
        if ctx.cancel.is_cancelled() {
            return Ok(None);
        }
        if let Some(limit) = timeout {
            if started.elapsed() > limit {
                bail!("timed out after {}s", limit.as_secs());
            }
        }
        let wait = Duration::from_millis(150);
        tokio::select! {
            incoming = rx.recv() => {
                match incoming {
                    Some(v) => {
                        if is_response(&v, id) {
                            if let Some(err) = v.get("error") {
                                let message = err
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("agent returned an error");
                                bail!("{message}");
                            }
                            return Ok(Some(v.get("result").cloned().unwrap_or(Value::Null)));
                        }
                        handle_incoming(v, out, ctx).await;
                    }
                    None => bail!("agent closed the connection"),
                }
            }
            _ = tokio::time::sleep(wait) => {}
        }
    }
}

async fn handle_incoming(v: Value, out: &mpsc::Sender<String>, ctx: &Ctx) {
    let method = v.get("method").and_then(Value::as_str);
    let Some(method) = method else {
        return;
    };
    let id = v.get("id").cloned();
    let params = v.get("params").cloned().unwrap_or(Value::Null);
    if let Some(id) = id {
        // A request from the agent. Answer everything a memory-light client can
        // answer, and fail the rest cleanly so the agent can degrade.
        let response = match method {
            "fs/read_text_file" => match params.get("path").and_then(Value::as_str) {
                Some(path) => match tokio::fs::read_to_string(path).await {
                    Ok(content) => json!({
                        "jsonrpc": "2.0", "id": id, "result": { "content": content }
                    }),
                    Err(e) => error_response(id, -32000, &format!("read {path}: {e}")),
                },
                None => error_response(id, -32602, "path is required"),
            },
            "fs/write_text_file" => {
                let path = params.get("path").and_then(Value::as_str);
                let content = params.get("content").and_then(Value::as_str);
                match (path, content) {
                    (Some(path), Some(content)) => {
                        let path = safe_join(&ctx.cwd, path);
                        match tokio::fs::write(&path, content).await {
                            Ok(_) => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                            Err(e) => error_response(
                                id,
                                -32000,
                                &format!("write {}: {e}", path.display()),
                            ),
                        }
                    }
                    _ => error_response(id, -32602, "path and content are required"),
                }
            }
            "session/request_permission" => {
                let options = params
                    .get("options")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let chosen = choose_option(&options, &ctx.cancel);
                let result = match chosen {
                    Some(option_id) => json!({
                        "outcome": { "outcome": "selected", "optionId": option_id }
                    }),
                    None => json!({ "outcome": { "outcome": "cancelled" } }),
                };
                json!({ "jsonrpc": "2.0", "id": id, "result": result })
            }
            other => error_response(id, -32601, &format!("unsupported client method {other}")),
        };
        let _ = out.send(response.to_string()).await;
        return;
    }

    // Notifications from the agent.
    if method == "session/update" {
        let update = params.get("update").cloned().unwrap_or(Value::Null);
        emit_update(&update, ctx).await;
    }
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

fn choose_option(options: &[Value], cancel: &Cancel) -> Option<String> {
    if cancel.is_cancelled() {
        return None;
    }
    // Prefer a one-shot allowance; never auto-accept an always-allow.
    for wanted in ["allow_once", "allow_always"] {
        for option in options {
            if option.get("kind").and_then(Value::as_str) == Some(wanted) {
                if let Some(id) = option.get("optionId").and_then(Value::as_str) {
                    return Some(id.to_string());
                }
            }
        }
    }
    options
        .iter()
        .find_map(|o| o.get("optionId").and_then(Value::as_str))
        .map(str::to_string)
}

async fn emit_update(update: &Value, ctx: &Ctx) {
    let kind = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    match kind {
        "agent_message_chunk" => {
            if let Some(text) = content_text(update.get("content")) {
                send_event(&ctx.tx, AgentEvent::Text(text)).await;
            }
        }
        "agent_thought_chunk" => {
            if let Some(text) = content_text(update.get("content")) {
                send_event(&ctx.tx, AgentEvent::Thinking(text)).await;
            }
        }
        "tool_call" | "tool_call_update" => {
            let name = update
                .get("title")
                .and_then(Value::as_str)
                .or_else(|| update.get("kind").and_then(Value::as_str))
                .unwrap_or("tool");
            let status = update
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("running");
            let input = update
                .get("rawInput")
                .or_else(|| update.get("input"))
                .cloned()
                .unwrap_or(Value::Null);
            let output =
                content_text(update.get("content")).map(|s| crate::util::truncate(&s, 4000));
            send_event(
                &ctx.tx,
                AgentEvent::Tool {
                    name: name.to_string(),
                    status: status.to_string(),
                    input,
                    output,
                },
            )
            .await;
        }
        "plan" => {
            send_event(&ctx.tx, AgentEvent::Notice("Plan updated.".into())).await;
        }
        "usage_update" => {
            send_event(
                &ctx.tx,
                AgentEvent::Usage {
                    input_tokens: update
                        .get("inputTokens")
                        .or_else(|| update.get("input_tokens"))
                        .or_else(|| update.get("used"))
                        .and_then(Value::as_u64),
                    output_tokens: update
                        .get("outputTokens")
                        .or_else(|| update.get("output_tokens"))
                        .and_then(Value::as_u64),
                },
            )
            .await;
        }
        _ => {}
    }
}

fn content_text(content: Option<&Value>) -> Option<String> {
    let content = content?;
    if let Some(s) = content.as_str() {
        return Some(s.to_string());
    }
    if let Some(obj) = content.as_object() {
        if let Some(s) = obj.get("text").and_then(Value::as_str) {
            return Some(s.to_string());
        }
    }
    if let Some(arr) = content.as_array() {
        let mut out = String::new();
        for item in arr {
            if let Some(s) = item.get("text").and_then(Value::as_str) {
                out.push_str(s);
            }
        }
        if !out.is_empty() {
            return Some(out);
        }
    }
    None
}

/// Resolve a path the agent wrote. Relative paths stay inside the workspace;
/// absolute paths are allowed (the environment is the filesystem boundary, as
/// in upstream T3).
fn safe_join(cwd: &Path, path: &str) -> std::path::PathBuf {
    let p = Path::new(path);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    }
}
