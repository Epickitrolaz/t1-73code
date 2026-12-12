//! JSON-RPC method surface shared by the HTTP API and the WebSocket transport.
//!
//! Method names mirror the upstream T3 server where practical
//! (`server.getConfig`, `orchestration.launchThread`,
//! `orchestration.dispatchCommand`) so clients built for T3 have a familiar
//! shape, while `thread.*` / `project.*` aliases keep scripts short.

use crate::app::{AppState, LaunchThread};
use anyhow::{anyhow, Result};
use serde_json::{json, Value};
use std::sync::Arc;

pub async fn handle(state: &Arc<AppState>, method: &str, params: Value) -> Result<Value> {
    match method {
        "ping" => Ok(json!({ "pong": true, "time": crate::util::now_ms() })),
        "server.getConfig" | "config.get" => state.config_snapshot().await.pipe_ok(),
        "server.status" | "environment.status" | "status" => {
            let threads = state.list_threads().await;
            let runs = state.runs.lock().await.len();
            let (id, name, _, tunnel) = state.credentials().await;
            Ok(json!({
                "environmentId": id,
                "environmentName": name,
                "serverVersion": crate::types::VERSION,
                "startedAt": state.started_at,
                "threads": threads.len(),
                "runningTurns": runs,
                "memory": memory_snapshot(),
                "tunnel": tunnel,
                "lan": state.config.lan,
                "host": state.config.host,
                "port": state.config.port,
            }))
        }
        "environment.descriptor" | "descriptor" => state.descriptor().await.pipe_ok(),
        "environment.name" => {
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string);
            state.set_environment_name(name).await;
            state.descriptor().await.pipe_ok()
        }
        "project.list" => Ok(json!({ "projects": state.list_projects().await })),
        "project.add" => {
            let path = params
                .get("path")
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("path is required"))?;
            let name = params
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string);
            let project = state.add_project(path, name).await?;
            Ok(json!({ "project": project }))
        }
        "thread.list" => {
            let project = params.get("projectId").and_then(Value::as_str);
            let mut threads = state.list_threads().await;
            if let Some(project) = project {
                threads.retain(|t| t.project_id.as_deref() == Some(project));
            }
            // Listing is intentionally light: callers can read one thread for messages.
            let light: Vec<Value> = threads
                .into_iter()
                .map(|t| {
                    json!({
                        "id": t.id,
                        "projectId": t.project_id,
                        "title": t.title,
                        "harness": t.harness,
                        "model": t.model,
                        "cwd": t.cwd,
                        "status": t.status,
                        "permissionMode": t.permission_mode,
                        "createdAt": t.created_at,
                        "updatedAt": t.updated_at,
                        "providerSessionId": t.provider_session_id,
                        "messageCount": t.messages.len(),
                        "error": t.error,
                    })
                })
                .collect();
            Ok(json!({ "threads": light }))
        }
        "thread.read" => {
            let id = required(&params, "threadId")?;
            let thread = state
                .get_thread(&id)
                .await
                .ok_or_else(|| anyhow!("thread not found"))?;
            Ok(json!({ "thread": thread }))
        }
        "thread.launch" | "orchestration.launchThread" => {
            let input: LaunchThread = serde_json::from_value(params)?;
            let thread = state.launch(input).await?;
            Ok(json!({ "thread": thread }))
        }
        "thread.send" | "message.send" => {
            let id = required(&params, "threadId")?;
            let text = params
                .get("text")
                .or_else(|| params.get("message"))
                .and_then(Value::as_str)
                .ok_or_else(|| anyhow!("text is required"))?;
            let thread = state.send(&id, text).await?;
            Ok(json!({ "thread": thread }))
        }
        "thread.stop" | "turn.stop" => {
            let id = required(&params, "threadId")?;
            let stopped = state.stop(&id).await;
            Ok(json!({ "stopped": stopped }))
        }
        "thread.delete" | "thread.archive" => {
            let id = required(&params, "threadId")?;
            let removed = state.delete_thread(&id).await;
            Ok(json!({ "removed": removed }))
        }
        "provider.list" => {
            let refresh = params
                .get("refresh")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Ok(json!({ "providers": state.providers(refresh).await }))
        }
        "provider.set" => {
            let kind = required(&params, "kind")?;
            let mut store = state.store.lock().await;
            let h = store
                .state
                .settings
                .harnesses
                .entry(kind.clone())
                .or_insert_with(|| {
                    let b = crate::types::builtin_harness(&kind);
                    crate::types::HarnessConfig {
                        kind: b.kind,
                        mode: b.mode,
                        command: b.command,
                        args: b.args,
                        enabled: b.enabled,
                    }
                });
            if let Some(v) = params.get("command").and_then(Value::as_str) {
                h.command = v.to_string();
            }
            if let Some(v) = params.get("mode").and_then(Value::as_str) {
                h.mode = v.to_string();
            }
            if let Some(v) = params.get("args").and_then(Value::as_array) {
                h.args = v
                    .iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect();
            }
            if let Some(v) = params.get("enabled").and_then(Value::as_bool) {
                h.enabled = v;
            }
            let _ = store.save();
            Ok(json!({ "ok": true }))
        }
        "orchestration.dispatchCommand" => {
            let payload = params
                .get("command")
                .cloned()
                .unwrap_or_else(|| params.clone());
            let kind = payload
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            match kind.as_str() {
                "message.dispatch" | "thread.send" | "message.send" => {
                    let id = payload
                        .get("threadId")
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow!("threadId is required"))?;
                    let text = payload
                        .get("text")
                        .or_else(|| payload.get("message"))
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow!("text is required"))?;
                    let thread = state.send(id, text).await?;
                    Ok(json!({ "thread": thread }))
                }
                "thread.stop" | "turn.stop" => {
                    let id = payload
                        .get("threadId")
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow!("threadId is required"))?;
                    Ok(json!({ "stopped": state.stop(id).await }))
                }
                "thread.archive" => {
                    let id = payload
                        .get("threadId")
                        .and_then(Value::as_str)
                        .ok_or_else(|| anyhow!("threadId is required"))?;
                    Ok(json!({ "removed": state.delete_thread(id).await }))
                }
                "thread.launch" => {
                    let input: LaunchThread =
                        serde_json::from_value(payload.get("input").cloned().unwrap_or(payload))?;
                    Ok(json!({ "thread": state.launch(input).await? }))
                }
                other => Err(anyhow!("unsupported command `{other}`")),
            }
        }
        other => Err(anyhow!("unknown method `{other}`")),
    }
}

fn required(params: &Value, key: &str) -> Result<String> {
    params
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .ok_or_else(|| anyhow!("{key} is required"))
}

fn memory_snapshot() -> Value {
    let (rss_kb, threads) = proc_status();
    json!({
        "rssKb": rss_kb,
        "threads": threads,
        "systemTotalMb": crate::util::total_memory_mb(),
    })
}

fn proc_status() -> (u64, u64) {
    let mut rss = 0u64;
    let mut threads = 0u64;
    if let Ok(text) = std::fs::read_to_string("/proc/self/status") {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("VmRSS:") {
                rss = rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
            }
            if let Some(rest) = line.strip_prefix("Threads:") {
                threads = rest.trim().parse().unwrap_or(0);
            }
        }
    }
    (rss, threads)
}

trait PipeOk {
    fn pipe_ok(self) -> Result<Value>;
}
impl PipeOk for Value {
    fn pipe_ok(self) -> Result<Value> {
        Ok(self)
    }
}
