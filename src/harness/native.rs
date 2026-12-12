//! Native, one-shot CLI adapters.
//!
//! None of these keep a daemon alive. A turn starts a process, streams its
//! output, then the process exits. Follow-up turns resume by provider session
//! id, which is what keeps the Pi Zero 2 W inside its memory budget.

use super::{drain_stderr, send_event, spawn_child, terminate_child, AgentEvent, Cancel, TurnRequest};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

pub async fn run(req: TurnRequest, tx: mpsc::Sender<AgentEvent>, cancel: Cancel) -> Result<()> {
    match req.harness.kind.as_str() {
        "codex" => run_codex(req, tx, cancel).await,
        "claude" => run_claude(req, tx, cancel).await,
        "pi" => run_pi(req, tx, cancel).await,
        other => {
            send_event(
                &tx,
                AgentEvent::Error(format!("unknown native harness `{other}`")),
            )
            .await;
            Ok(())
        }
    }
}

fn permission_args(mode: &str) -> Vec<String> {
    match mode {
        "full-access" => vec!["--dangerously-bypass-approvals-and-sandbox".into()],
        "supervised" => vec!["--sandbox".into(), "read-only".into()],
        "auto" | "auto-accept-edits" => vec!["--sandbox".into(), "workspace-write".into()],
        _ => Vec::new(),
    }
}

async fn run_codex(
    req: TurnRequest,
    tx: mpsc::Sender<AgentEvent>,
    cancel: Cancel,
) -> Result<()> {
    let mut args: Vec<String> = vec![
        "exec".into(),
        "--json".into(),
        "--skip-git-repo-check".into(),
        "-C".into(),
        req.cwd.to_string_lossy().to_string(),
    ];
    if let Some(model) = req.model.as_deref().filter(|m| !m.is_empty() && *m != "default") {
        args.push("-m".into());
        args.push(model.to_string());
    }
    args.extend(permission_args(&req.permission_mode));
    if let Some(resume) = req.resume.as_deref().filter(|s| !s.trim().is_empty()) {
        args.push("resume".into());
        args.push(resume.to_string());
    }
    args.push(req.prompt.clone());

    let mut child = spawn_child(&req, &args)?;
    let pid = child.id().unwrap_or(0);
    cancel.attach(pid);
    // Codex appends piped stdin to the prompt and waits for EOF; close it.
    drop(child.stdin.take());
    let stderr_tail = drain_stderr(&mut child, "codex".into());

    let stdout = child.stdout.take().context("codex stdout")?;
    let mut lines = BufReader::new(stdout).lines();
    let mut text = String::new();
    let mut settled = false;

    loop {
        if cancel.is_cancelled() {
            break;
        }
        let next = tokio::time::timeout(Duration::from_millis(250), lines.next_line()).await;
        let line = match next {
            Ok(Ok(Some(line))) => line,
            Ok(Ok(None)) => break,
            Ok(Err(_)) => break,
            Err(_) => continue,
        };
        let value: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "thread.started" => {
                if let Some(id) = value.get("thread_id").and_then(Value::as_str) {
                    send_event(&tx, AgentEvent::Session(id.to_string())).await;
                }
            }
            "item.started" | "item.completed" => {
                let item = value.get("item").cloned().unwrap_or(Value::Null);
                let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
                let completed = kind == "item.completed";
                match item_type {
                    "agent_message" => {
                        if completed {
                            if let Some(t) = item.get("text").and_then(Value::as_str) {
                                if !t.is_empty() {
                                    text.push_str(t);
                                    send_event(&tx, AgentEvent::Text(t.to_string())).await;
                                }
                            }
                        }
                    }
                    "reasoning" => {
                        if let Some(t) = item.get("text").and_then(Value::as_str) {
                            send_event(&tx, AgentEvent::Thinking(t.to_string())).await;
                        }
                    }
                    "command_execution" => {
                        let command = item
                            .get("command")
                            .and_then(Value::as_str)
                            .unwrap_or("command");
                        let status = if completed {
                            item.get("status").and_then(Value::as_str).unwrap_or("completed")
                        } else {
                            "running"
                        };
                        let output = if completed {
                            item.get("aggregated_output")
                                .and_then(Value::as_str)
                                .map(str::to_string)
                        } else {
                            None
                        };
                        send_event(
                            &tx,
                            AgentEvent::Tool {
                                name: "shell".into(),
                                status: status.into(),
                                input: json!({ "command": command }),
                                output,
                            },
                        )
                        .await;
                    }
                    "file_change" => {
                        send_event(
                            &tx,
                            AgentEvent::Tool {
                                name: "file_change".into(),
                                status: if completed { "completed" } else { "running" }.into(),
                                input: item.get("changes").cloned().unwrap_or(Value::Null),
                                output: None,
                            },
                        )
                        .await;
                    }
                    "mcp_tool_call" => {
                        let name = item
                            .get("tool")
                            .and_then(Value::as_str)
                            .unwrap_or("mcp");
                        send_event(
                            &tx,
                            AgentEvent::Tool {
                                name: format!("mcp:{name}"),
                                status: if completed { "completed" } else { "running" }.into(),
                                input: item.get("arguments").cloned().unwrap_or(Value::Null),
                                output: item
                                    .get("result")
                                    .and_then(Value::as_str)
                                    .map(str::to_string),
                            },
                        )
                        .await;
                    }
                    _ => {}
                }
            }
            "turn.completed" => {
                if let Some(usage) = value.get("usage") {
                    send_event(
                        &tx,
                        AgentEvent::Usage {
                            input_tokens: usage.get("input_tokens").and_then(Value::as_u64),
                            output_tokens: usage.get("output_tokens").and_then(Value::as_u64),
                        },
                    )
                    .await;
                }
                settled = true;
                break;
            }
            "turn.failed" => {
                let msg = value
                    .get("error")
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("codex turn failed");
                send_event(&tx, AgentEvent::Error(msg.to_string())).await;
                settled = true;
                break;
            }
            "error" => {
                let msg = value
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("codex error");
                send_event(&tx, AgentEvent::Error(msg.to_string())).await;
                settled = true;
                break;
            }
            _ => {}
        }
    }

    terminate_child(&mut child, pid).await;
    cancel.detach(pid);

    if cancel.is_cancelled() {
        send_event(&tx, AgentEvent::Notice("Turn stopped.".into())).await;
        return Ok(());
    }
    if !settled {
        let tail = stderr_tail.lock().unwrap().clone();
        let detail = if tail.trim().is_empty() {
            "codex exited before completing the turn".to_string()
        } else {
            format!(
                "codex exited before completing the turn: {}",
                crate::util::truncate(tail.trim(), 600)
            )
        };
        send_event(&tx, AgentEvent::Error(detail)).await;
        return Ok(());
    }
    send_event(&tx, AgentEvent::Done { text }).await;
    Ok(())
}

async fn run_claude(
    mut req: TurnRequest,
    tx: mpsc::Sender<AgentEvent>,
    cancel: Cancel,
) -> Result<()> {
    // Claude refuses --dangerously-skip-permissions as root unless it is told
    // it already runs in a sandbox. The service user is the sandbox here.
    #[cfg(unix)]
    if unsafe { libc::geteuid() } == 0 {
        req.env
            .insert("IS_SANDBOX".to_string(), "1".to_string());
    }
    let mut args: Vec<String> = vec![
        "-p".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
    ];
    if let Some(model) = req.model.as_deref().filter(|m| !m.is_empty() && *m != "default") {
        args.push("--model".into());
        args.push(model.to_string());
    }
    match req.permission_mode.as_str() {
        "full-access" => args.push("--dangerously-skip-permissions".into()),
        "supervised" => {
            args.push("--permission-mode".into());
            args.push("default".into());
        }
        "auto" | "auto-accept-edits" => {
            args.push("--permission-mode".into());
            args.push("acceptEdits".into());
        }
        _ => {}
    }
    if let Some(resume) = req.resume.as_deref().filter(|s| !s.trim().is_empty()) {
        args.push("--resume".into());
        args.push(resume.to_string());
    }
    args.push(req.prompt.clone());

    let mut child = spawn_child(&req, &args)?;
    let pid = child.id().unwrap_or(0);
    cancel.attach(pid);
    // Print mode must not wait for a piped stdin block.
    drop(child.stdin.take());
    let stderr_tail = drain_stderr(&mut child, "claude".into());

    let stdout = child.stdout.take().context("claude stdout")?;
    let mut lines = BufReader::new(stdout).lines();
    let mut text = String::new();
    let mut session: Option<String> = None;
    let mut settled = false;
    let mut failed: Option<String> = None;

    loop {
        if cancel.is_cancelled() {
            break;
        }
        let next = tokio::time::timeout(Duration::from_millis(250), lines.next_line()).await;
        let line = match next {
            Ok(Ok(Some(line))) => line,
            Ok(Ok(None)) => break,
            Ok(Err(_)) => break,
            Err(_) => continue,
        };
        let value: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        if let Some(id) = value.get("session_id").and_then(Value::as_str) {
            if session.as_deref() != Some(id) {
                session = Some(id.to_string());
                send_event(&tx, AgentEvent::Session(id.to_string())).await;
            }
        }
        match value.get("type").and_then(Value::as_str).unwrap_or("") {
            "assistant" => {
                let content = value
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for block in content {
                    match block.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text" => {
                            if let Some(t) = block.get("text").and_then(Value::as_str) {
                                if !t.is_empty() {
                                    text.push_str(t);
                                    send_event(&tx, AgentEvent::Text(t.to_string())).await;
                                }
                            }
                        }
                        "tool_use" => {
                            let name = block
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("tool");
                            send_event(
                                &tx,
                                AgentEvent::Tool {
                                    name: name.to_string(),
                                    status: "running".into(),
                                    input: block.get("input").cloned().unwrap_or(Value::Null),
                                    output: None,
                                },
                            )
                            .await;
                        }
                        "thinking" => {
                            if let Some(t) = block.get("thinking").and_then(Value::as_str) {
                                send_event(&tx, AgentEvent::Thinking(t.to_string())).await;
                            }
                        }
                        _ => {}
                    }
                }
            }
            "user" => {
                let content = value
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                for block in content {
                    if block.get("type").and_then(Value::as_str) == Some("tool_result") {
                        let output = block
                            .get("content")
                            .and_then(|c| {
                                c.as_str().map(str::to_string).or_else(|| {
                                    c.as_array().and_then(|arr| {
                                        arr.iter()
                                            .find_map(|x| x.get("text").and_then(Value::as_str))
                                            .map(str::to_string)
                                    })
                                })
                            });
                        send_event(
                            &tx,
                            AgentEvent::Tool {
                                name: "tool_result".into(),
                                status: "completed".into(),
                                input: Value::Null,
                                output,
                            },
                        )
                        .await;
                    }
                }
            }
            "result" => {
                let is_error = value
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if is_error {
                    failed = Some(
                        value
                            .get("result")
                            .and_then(Value::as_str)
                            .unwrap_or("claude reported an error")
                            .to_string(),
                    );
                } else if text.is_empty() {
                    if let Some(r) = value.get("result").and_then(Value::as_str) {
                        if !r.is_empty() {
                            text.push_str(r);
                            send_event(&tx, AgentEvent::Text(r.to_string())).await;
                        }
                    }
                }
                if let Some(usage) = value.get("usage") {
                    send_event(
                        &tx,
                        AgentEvent::Usage {
                            input_tokens: usage.get("input_tokens").and_then(Value::as_u64),
                            output_tokens: usage.get("output_tokens").and_then(Value::as_u64),
                        },
                    )
                    .await;
                }
                settled = true;
                break;
            }
            "error" => {
                let msg = value
                    .get("error")
                    .and_then(Value::as_str)
                    .or_else(|| value.get("message").and_then(Value::as_str))
                    .unwrap_or("claude error");
                send_event(&tx, AgentEvent::Error(msg.to_string())).await;
                settled = true;
                break;
            }
            _ => {}
        }
    }

    terminate_child(&mut child, pid).await;
    cancel.detach(pid);

    if cancel.is_cancelled() {
        send_event(&tx, AgentEvent::Notice("Turn stopped.".into())).await;
        return Ok(());
    }
    if let Some(err) = failed {
        send_event(&tx, AgentEvent::Error(err)).await;
        return Ok(());
    }
    if !settled {
        let tail = stderr_tail.lock().unwrap().clone();
        let detail = if tail.trim().is_empty() {
            "claude exited before completing the turn".to_string()
        } else {
            format!(
                "claude exited before completing the turn: {}",
                crate::util::truncate(tail.trim(), 600)
            )
        };
        send_event(&tx, AgentEvent::Error(detail)).await;
        return Ok(());
    }
    let _ = session;
    send_event(&tx, AgentEvent::Done { text }).await;
    Ok(())
}

async fn run_pi(req: TurnRequest, tx: mpsc::Sender<AgentEvent>, cancel: Cancel) -> Result<()> {
    let mut extra = Vec::new();
    if let Some(session) = req.resume.as_deref().filter(|s| !s.trim().is_empty()) {
        extra.push("--session".to_string());
        extra.push(session.to_string());
    }
    if let Some(model) = req.model.as_deref().filter(|m| !m.is_empty() && *m != "default") {
        extra.push("--model".to_string());
        extra.push(model.to_string());
    }
    let mut child = spawn_child(&req, &extra)?;
    let pid = child.id().unwrap_or(0);
    cancel.attach(pid);
    let stderr_tail = drain_stderr(&mut child, "pi".into());

    let mut stdin = child.stdin.take().context("pi stdin")?;
    let request = json!({ "id": "1", "type": "prompt", "message": req.prompt });
    stdin.write_all(format!("{}\n", request).as_bytes()).await?;
    stdin.flush().await?;

    let stdout = child.stdout.take().context("pi stdout")?;
    let mut lines = BufReader::new(stdout).lines();
    let mut text = String::new();
    let mut session: Option<String> = None;
    let mut settled = false;
    let mut failed: Option<String> = None;

    loop {
        if cancel.is_cancelled() {
            break;
        }
        let next = tokio::time::timeout(Duration::from_millis(250), lines.next_line()).await;
        let line = match next {
            Ok(Ok(Some(line))) => line,
            Ok(Ok(None)) => break,
            Ok(Err(_)) => break,
            Err(_) => continue,
        };
        let value: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
        match kind {
            "message_update" => {
                let delta = value.get("assistantMessageEvent").cloned().unwrap_or(Value::Null);
                match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text_delta" => {
                        if let Some(d) = delta.get("delta").and_then(Value::as_str) {
                            text.push_str(d);
                            send_event(&tx, AgentEvent::Text(d.to_string())).await;
                        }
                    }
                    "thinking_delta" => {
                        if let Some(d) = delta.get("delta").and_then(Value::as_str) {
                            send_event(&tx, AgentEvent::Thinking(d.to_string())).await;
                        }
                    }
                    _ => {}
                }
            }
            "message_end" => {
                let message = value.get("message").cloned().unwrap_or(Value::Null);
                if message.get("role").and_then(Value::as_str) == Some("assistant") {
                    if let Some(content) = message.get("content") {
                        if let Some(t) = super::text_of(content) {
                            if !t.is_empty() && text.is_empty() {
                                text.push_str(&t);
                                send_event(&tx, AgentEvent::Text(t)).await;
                            }
                        }
                    }
                }
            }
            "tool_execution_start" => {
                let name = value
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or("tool");
                send_event(
                    &tx,
                    AgentEvent::Tool {
                        name: name.to_string(),
                        status: "running".into(),
                        input: value.get("args").cloned().unwrap_or(Value::Null),
                        output: None,
                    },
                )
                .await;
            }
            "tool_execution_end" => {
                let name = value
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or("tool");
                send_event(
                    &tx,
                    AgentEvent::Tool {
                        name: name.to_string(),
                        status: "completed".into(),
                        input: Value::Null,
                        output: value
                            .get("result")
                            .and_then(|r| super::text_of(r))
                            .map(|s| crate::util::truncate(&s, 2000)),
                    },
                )
                .await;
            }
            "agent_settled" | "agent_end" => {
                settled = true;
                break;
            }
            "response" => {
                if value.get("success").and_then(Value::as_bool) == Some(false) {
                    failed = Some(
                        value
                            .get("error")
                            .and_then(|e| e.as_str().map(str::to_string))
                            .or_else(|| value.get("error").map(|e| e.to_string()))
                            .unwrap_or_else(|| "pi request failed".into()),
                    );
                }
                if let Some(data) = value.get("data") {
                    for key in ["sessionFile", "sessionPath", "session"] {
                        if let Some(path) = data.get(key).and_then(Value::as_str) {
                            session = Some(path.to_string());
                        }
                    }
                }
            }
            "extension_error" => {
                if let Some(msg) = value.get("error").and_then(Value::as_str) {
                    send_event(&tx, AgentEvent::Notice(msg.to_string())).await;
                }
            }
            "auto_retry_start" => {
                send_event(&tx, AgentEvent::Notice("Provider retry started.".into())).await;
            }
            _ => {}
        }
    }

    if settled && !cancel.is_cancelled() {
        // Ask Pi where its native session lives so the next turn can resume it.
        let probe = json!({ "id": "2", "type": "get_state" });
        if stdin.write_all(format!("{}\n", probe).as_bytes()).await.is_ok() {
            let _ = stdin.flush().await;
            while let Ok(Ok(Some(line))) =
                tokio::time::timeout(Duration::from_millis(700), lines.next_line()).await
            {
                if let Ok(value) = serde_json::from_str::<Value>(&line) {
                    if value.get("type").and_then(Value::as_str) == Some("response") {
                        if let Some(data) = value.get("data") {
                            for key in ["sessionFile", "sessionPath", "session"] {
                                if let Some(path) = data.get(key).and_then(Value::as_str) {
                                    session = Some(path.to_string());
                                }
                            }
                        }
                        break;
                    }
                }
            }
        }
    }

    terminate_child(&mut child, pid).await;
    cancel.detach(pid);

    if cancel.is_cancelled() {
        send_event(&tx, AgentEvent::Notice("Turn stopped.".into())).await;
        return Ok(());
    }
    if let Some(err) = failed {
        send_event(&tx, AgentEvent::Error(err)).await;
        return Ok(());
    }
    if !settled {
        let tail = stderr_tail.lock().unwrap().clone();
        let detail = if tail.trim().is_empty() {
            "pi exited before settling the turn".to_string()
        } else {
            format!(
                "pi exited before settling the turn: {}",
                crate::util::truncate(tail.trim(), 600)
            )
        };
        send_event(&tx, AgentEvent::Error(detail)).await;
        return Ok(());
    }
    if let Some(session) = session {
        send_event(&tx, AgentEvent::Session(session)).await;
    }
    send_event(&tx, AgentEvent::Done { text }).await;
    Ok(())
}

