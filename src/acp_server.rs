//! ACP **server** over stdio.
//!
//! This lets a regular official T3 Code host (desktop app or `t3 serve` on a PC
//! or VPS) use the Pi as a provider without loading the official Node server on
//! the Pi. Configure a Local ACP command on the host:
//!
//! ```text
//! ssh pi /home/pi/.local/bin/t3 acp-bridge --harness codex --cwd /home/pi/code
//! ```
//!
//! The host keeps T3 Connect, projects, diffs and notifications; the Pi only
//! runs this ~3 MiB bridge plus the agent CLI for the duration of a turn.

use crate::harness::{self, AgentEvent, Cancel, TurnRequest};
use crate::types::{all_harness_kinds, builtin_harness, Settings};
use crate::util::{random_hex, truncate};
use anyhow::{bail, Result};
use clap::Args;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, Mutex};

#[derive(Args, Debug, Clone, Default)]
pub struct AcpBridgeArgs {
    /// Native harness to run: codex, claude, antigravity, pi
    #[arg(long)]
    pub harness: Option<String>,
    /// Working directory on the Pi (the host normally passes a path on its own machine)
    #[arg(long)]
    pub cwd: Option<PathBuf>,
    /// Initial model id
    #[arg(long)]
    pub model: Option<String>,
    /// supervised | auto-accept-edits | auto | full-access
    #[arg(long)]
    pub permission_mode: Option<String>,
}

#[derive(Clone)]
struct Session {
    cwd: PathBuf,
    model: Option<String>,
    permission_mode: String,
    resume: Option<String>,
    cancel: Option<Cancel>,
}

type Sessions = Arc<Mutex<HashMap<String, Session>>>;

pub async fn run(args: AcpBridgeArgs, base_dir: PathBuf) -> Result<()> {
    check_harness(&harness_kind(&args))?;
    let settings = load_settings(base_dir);
    let (out_tx, mut out_rx) = mpsc::channel::<String>(256);
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(line) = out_rx.recv().await {
            if stdout.write_all(line.as_bytes()).await.is_err() {
                break;
            }
            if stdout.write_all(b"\n").await.is_err() {
                break;
            }
            if stdout.flush().await.is_err() {
                break;
            }
        }
    });

    let sessions: Sessions = Arc::new(Mutex::new(HashMap::new()));
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(message) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        handle_message(message, &out_tx, &sessions, &args, &settings).await;
    }

    // stdin closed: stop any running turns.
    {
        let sessions = sessions.lock().await;
        for session in sessions.values() {
            if let Some(cancel) = &session.cancel {
                cancel.cancel();
            }
        }
    }
    drop(out_tx);
    let _ = writer.await;
    Ok(())
}

async fn handle_message(
    message: Value,
    out: &mpsc::Sender<String>,
    sessions: &Sessions,
    args: &AcpBridgeArgs,
    settings: &Settings,
) {
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let id = message.get("id").cloned();
    let params = message.get("params").cloned().unwrap_or(Value::Null);

    // Notifications: only cancellation matters here.
    if id.is_none() {
        if method == "session/cancel" {
            cancel_session(&params, sessions).await;
        }
        return;
    }
    let id = id.unwrap();

    match method.as_str() {
        "initialize" => {
            send(
                out,
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": 1,
                        "agentCapabilities": {
                            "loadSession": true,
                            "promptCapabilities": {
                                "image": false,
                                "audio": false,
                                "embeddedContext": false
                            }
                        },
                        "authMethods": []
                    }
                }),
            )
            .await;
        }
        "session/new" => {
            let sid = format!("bridge-{}", random_hex(10));
            let cwd = resolve_cwd(&params, args);
            let session = Session {
                cwd,
                model: args.model.clone(),
                permission_mode: args
                    .permission_mode
                    .clone()
                    .unwrap_or_else(|| "full-access".into()),
                resume: None,
                cancel: None,
            };
            let kind = harness_kind(args);
            let current_mode = session.permission_mode.clone();
            sessions.lock().await.insert(sid.clone(), session);
            send(
                out,
                json!({ "jsonrpc": "2.0", "id": id, "result": session_result(&sid, &kind, &current_mode) }),
            )
            .await;
        }
        "session/load" => {
            let sid = params
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if sid.is_empty() {
                send(out, error(id, -32602, "sessionId is required")).await;
                return;
            }
            let kind = harness_kind(args);
            {
                let mut sessions = sessions.lock().await;
                sessions.entry(sid.clone()).or_insert_with(|| Session {
                    cwd: resolve_cwd(&params, args),
                    model: args.model.clone(),
                    permission_mode: args
                        .permission_mode
                        .clone()
                        .unwrap_or_else(|| "full-access".into()),
                    resume: None,
                    cancel: None,
                });
            }
            let current_mode = sessions
                .lock()
                .await
                .get(&sid)
                .map(|s| s.permission_mode.clone())
                .unwrap_or_else(|| "full-access".into());
            send(
                out,
                json!({ "jsonrpc": "2.0", "id": id, "result": session_result(&sid, &kind, &current_mode) }),
            )
            .await;
        }
        "session/prompt" => {
            spawn_prompt(
                id,
                params,
                out.clone(),
                sessions.clone(),
                args.clone(),
                settings.clone(),
            )
            .await;
        }
        "session/cancel" => {
            cancel_session(&params, sessions).await;
            send(out, json!({ "jsonrpc": "2.0", "id": id, "result": {} })).await;
        }
        "session/set_model" => {
            let sid = params
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let model = params.get("modelId").and_then(Value::as_str);
            if let Some(session) = sessions.lock().await.get_mut(sid) {
                session.model = model.map(str::to_string);
                send(out, json!({ "jsonrpc": "2.0", "id": id, "result": {} })).await;
            } else {
                send(out, error(id, -32602, "unknown session")).await;
            }
        }
        "session/set_mode" => {
            let sid = params
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or("");
            let mode = params.get("modeId").and_then(Value::as_str);
            if let Some(session) = sessions.lock().await.get_mut(sid) {
                if let Some(mode) = mode {
                    session.permission_mode = map_mode(mode);
                }
                send(out, json!({ "jsonrpc": "2.0", "id": id, "result": {} })).await;
            } else {
                send(out, error(id, -32602, "unknown session")).await;
            }
        }
        other => {
            send(out, error(id, -32601, &format!("unknown method `{other}`"))).await;
        }
    }
}

fn harness_kind(args: &AcpBridgeArgs) -> String {
    args.harness
        .clone()
        .or_else(|| std::env::var("T3_BRIDGE_HARNESS").ok())
        .filter(|h| all_harness_kinds().contains(&h.as_str()))
        .unwrap_or_else(|| "codex".into())
}

fn resolve_cwd(params: &Value, args: &AcpBridgeArgs) -> PathBuf {
    // An explicit --cwd wins: the official host passes a path on *its* machine,
    // which usually does not exist on the Pi.
    if let Some(cwd) = &args.cwd {
        return cwd.clone();
    }
    if let Some(cwd) = std::env::var("T3_BRIDGE_CWD")
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        return PathBuf::from(cwd);
    }
    let requested = params.get("cwd").and_then(Value::as_str).map(PathBuf::from);
    if let Some(path) = requested {
        if path.is_dir() {
            return path;
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn session_result(sid: &str, kind: &str, current_mode: &str) -> Value {
    let mut models: Vec<Value> = crate::app::provider_models(kind)
        .iter()
        .map(|id| json!({ "modelId": id, "name": id }))
        .collect();
    if models.is_empty() {
        models.push(json!({ "modelId": "default", "name": "default" }));
    }
    json!({
        "sessionId": sid,
        "models": {
            "availableModels": models,
            "currentModelId": "default"
        },
        "modes": {
            "currentModeId": current_mode,
            "availableModes": [
                { "id": "supervised", "name": "Supervised" },
                { "id": "auto-accept-edits", "name": "Auto-accept edits" },
                { "id": "auto", "name": "Auto" },
                { "id": "full-access", "name": "Full access" }
            ]
        }
    })
}

fn map_mode(mode: &str) -> String {
    match mode {
        "full-access" | "bypassPermissions" | "yolo" | "auto" => "full-access".into(),
        "accept-edits" | "acceptEdits" | "auto-accept-edits" => "auto-accept-edits".into(),
        "plan" | "supervised" | "default" => "supervised".into(),
        _ => "full-access".into(),
    }
}

async fn cancel_session(params: &Value, sessions: &Sessions) {
    let sid = params
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("");
    let cancel = sessions
        .lock()
        .await
        .get(sid)
        .and_then(|s| s.cancel.clone());
    if let Some(cancel) = cancel {
        cancel.cancel();
    }
}

async fn spawn_prompt(
    id: Value,
    params: Value,
    out: mpsc::Sender<String>,
    sessions: Sessions,
    args: AcpBridgeArgs,
    settings: Settings,
) {
    let sid = params
        .get("sessionId")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let prompt = prompt_text(params.get("prompt"));
    if prompt.trim().is_empty() {
        send(&out, error(id, -32602, "prompt is empty")).await;
        return;
    }
    let session = {
        let mut sessions = sessions.lock().await;
        let Some(session) = sessions.get_mut(&sid) else {
            drop(sessions);
            send(&out, error(id, -32602, "unknown session")).await;
            return;
        };
        if session.cancel.is_some() {
            drop(sessions);
            send(&out, error(id, -32000, "session is busy")).await;
            return;
        }
        let cancel = Cancel::new();
        session.cancel = Some(cancel.clone());
        (
            session.cwd.clone(),
            session.model.clone(),
            session.permission_mode.clone(),
            session.resume.clone(),
            cancel,
        )
    };
    let (cwd, model, permission_mode, resume, cancel) = session;
    let kind = harness_kind(&args);
    let resolved = settings.harness(&kind);
    if !resolved.enabled || (resolved.mode != "acp" && resolved.command.trim().is_empty()) {
        send(
            &out,
            error(
                id,
                -32000,
                &format!("harness `{kind}` is not installed or configured on the Pi"),
            ),
        )
        .await;
        if let Some(session) = sessions.lock().await.get_mut(&sid) {
            session.cancel = None;
        }
        return;
    }

    let req = TurnRequest {
        thread_id: sid.clone(),
        cwd,
        prompt,
        model: model.filter(|m| !m.is_empty() && m != "default"),
        resume,
        permission_mode,
        harness: resolved,
        node_heap_mb: settings.node_heap_mb,
        memory_limit_mb: settings.child_memory_limit_mb,
        env: Default::default(),
    };

    let out_for_task = out.clone();
    let sessions_for_task = sessions.clone();
    tokio::spawn(async move {
        let (event_tx, mut event_rx) = mpsc::channel::<AgentEvent>(256);
        let run_cancel = cancel.clone();
        let runner =
            tokio::spawn(async move { harness::run_turn(req, event_tx, run_cancel).await });
        let mut tool_ids: HashMap<String, u64> = HashMap::new();
        let next_tool = AtomicU64::new(1);
        let mut final_text = String::new();

        while let Some(event) = event_rx.recv().await {
            match event {
                AgentEvent::Text(text) => {
                    final_text.push_str(&text);
                    send_update(
                        &out_for_task,
                        &sid,
                        message_chunk("agent_message_chunk", &text),
                    )
                    .await;
                }
                AgentEvent::Thinking(text) => {
                    send_update(
                        &out_for_task,
                        &sid,
                        message_chunk("agent_thought_chunk", &text),
                    )
                    .await;
                }
                AgentEvent::Tool {
                    name,
                    status,
                    input,
                    output,
                } => {
                    let key = name.clone();
                    let tool_id = *tool_ids
                        .entry(key)
                        .or_insert_with(|| next_tool.fetch_add(1, Ordering::Relaxed));
                    let update = if status == "completed" || status == "failed" {
                        json!({
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": format!("tool-{tool_id}"),
                            "status": if status == "failed" { "failed" } else { "completed" },
                            "content": output
                                .map(|text| vec![json!({
                                    "type": "content",
                                    "content": { "type": "text", "text": truncate(&text, 4000) }
                                })])
                                .unwrap_or_default()
                        })
                    } else {
                        json!({
                            "sessionUpdate": "tool_call",
                            "toolCallId": format!("tool-{tool_id}"),
                            "title": name,
                            "kind": "other",
                            "status": "in_progress",
                            "rawInput": input,
                            "content": []
                        })
                    };
                    send_update(&out_for_task, &sid, update).await;
                }
                AgentEvent::Notice(text) => {
                    send_update(
                        &out_for_task,
                        &sid,
                        message_chunk("agent_message_chunk", &format!("_{text}_")),
                    )
                    .await;
                }
                AgentEvent::Error(err) => {
                    send_update(
                        &out_for_task,
                        &sid,
                        message_chunk("agent_message_chunk", &format!("Error: {err}")),
                    )
                    .await;
                }
                AgentEvent::Session(provider_session) => {
                    if let Some(session) = sessions_for_task.lock().await.get_mut(&sid) {
                        session.resume = Some(provider_session);
                    }
                }
                AgentEvent::Usage { .. } => {}
                AgentEvent::Done { text } => {
                    if final_text.trim().is_empty() && !text.trim().is_empty() {
                        final_text.push_str(&text);
                        send_update(
                            &out_for_task,
                            &sid,
                            message_chunk("agent_message_chunk", &text),
                        )
                        .await;
                    }
                }
            }
        }
        let run_result = runner.await;
        if let Ok(Err(e)) = run_result {
            send_update(
                &out_for_task,
                &sid,
                message_chunk("agent_message_chunk", &format!("Error: {e:#}")),
            )
            .await;
        }
        let cancelled = cancel.is_cancelled();
        {
            if let Some(session) = sessions_for_task.lock().await.get_mut(&sid) {
                session.cancel = None;
            }
        }
        send(
            &out_for_task,
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "stopReason": if cancelled { "cancelled" } else { "end_turn" } }
            }),
        )
        .await;
    });
}

fn load_settings(base_dir: PathBuf) -> Settings {
    let config = crate::config::Config::new(Some(base_dir), None, None, false);
    crate::config::Store::open(config)
        .map(|store| store.state.settings)
        .unwrap_or_default()
}

fn message_chunk(kind: &str, text: &str) -> Value {
    json!({
        "sessionUpdate": kind,
        "content": { "type": "text", "text": text }
    })
}

async fn send_update(out: &mpsc::Sender<String>, sid: &str, update: Value) {
    send(
        out,
        json!({
            "jsonrpc": "2.0",
            "method": "session/update",
            "params": { "sessionId": sid, "update": update }
        }),
    )
    .await;
}

fn prompt_text(prompt: Option<&Value>) -> String {
    let mut text = String::new();
    if let Some(blocks) = prompt.and_then(Value::as_array) {
        for block in blocks {
            match block.get("type").and_then(Value::as_str) {
                Some("text") => {
                    if let Some(t) = block.get("text").and_then(Value::as_str) {
                        if !text.is_empty() {
                            text.push('\n');
                        }
                        text.push_str(t);
                    }
                }
                Some("resource_link") => {
                    if let Some(uri) = block.get("uri").and_then(Value::as_str) {
                        text.push_str(&format!("\n[resource: {uri}]"));
                    }
                }
                _ => {}
            }
        }
    }
    text
}

async fn send(out: &mpsc::Sender<String>, value: Value) {
    let _ = out.send(value.to_string()).await;
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

/// Validate that a harness exists before starting the bridge. Kept public for
/// the CLI to fail early with a useful message.
pub fn check_harness(kind: &str) -> Result<()> {
    if !all_harness_kinds().contains(&kind) {
        bail!("unknown harness `{kind}`; expected one of codex, claude, antigravity, pi, acp");
    }
    if builtin_harness(kind).command.is_empty() && kind != "acp" {
        bail!("harness `{kind}` has no command");
    }
    Ok(())
}
