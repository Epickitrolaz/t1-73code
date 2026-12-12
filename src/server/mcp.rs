//! MCP (Model Context Protocol) surface.
//!
//! Stateless Streamable HTTP: one JSON-RPC message per POST. The tool set is a
//! deliberate subset of T3's MCP toolkit: projects, threads, messages, status.

use crate::app::{AppState, LaunchThread};
use serde_json::{json, Value};
use std::sync::Arc;

pub async fn handle(state: &Arc<AppState>, message: Value) -> Option<Value> {
    if let Some(batch) = message.as_array() {
        let mut out = Vec::new();
        for item in batch {
            if let Some(reply) = handle_one(state, item.clone()).await {
                out.push(reply);
            }
        }
        return if out.is_empty() {
            None
        } else {
            Some(Value::Array(out))
        };
    }
    handle_one(state, message).await
}

async fn handle_one(state: &Arc<AppState>, message: Value) -> Option<Value> {
    let id = message.get("id").cloned();
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    let params = message.get("params").cloned().unwrap_or(Value::Null);

    // Notifications have no id and must not receive a response.
    if id.is_none() {
        return None;
    }
    let id = id.unwrap();

    let result = match method {
        "initialize" => {
            let protocol = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or("2025-06-18");
            Ok(json!({
                "protocolVersion": protocol,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": {
                    "name": crate::types::SERVER_NAME,
                    "version": crate::types::VERSION
                },
                "instructions": "t1.73code runs coding agents on a memory-frugal host. Use t3_thread_launch to start work and t3_thread_read to follow it."
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": tools() })),
        "resources/list" => Ok(json!({ "resources": [] })),
        "resources/templates/list" => Ok(json!({ "resourceTemplates": [] })),
        "prompts/list" => Ok(json!({ "prompts": [] })),
        "tools/call" => {
            let name = params.get("name").and_then(Value::as_str).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            match call_tool(state, name, args).await {
                Ok(value) => Ok(json!({
                    "content": [{ "type": "text", "text": serde_json::to_string(&value).unwrap_or_default() }],
                    "isError": false
                })),
                Err(e) => Ok(json!({
                    "content": [{ "type": "text", "text": format!("{e:#}") }],
                    "isError": true
                })),
            }
        }
        other => Err(format!("unknown MCP method `{other}`")),
    };

    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(message) => json!({
            "jsonrpc": "2.0", "id": id,
            "error": { "code": -32601, "message": message }
        }),
    })
}

async fn call_tool(state: &Arc<AppState>, name: &str, args: Value) -> anyhow::Result<Value> {
    match name {
        "t3_server_status" => crate::server::rpc::handle(state, "server.status", args).await,
        "t3_project_list" => crate::server::rpc::handle(state, "project.list", args).await,
        "t3_project_add" => crate::server::rpc::handle(state, "project.add", args).await,
        "t3_thread_list" => crate::server::rpc::handle(state, "thread.list", args).await,
        "t3_thread_read" => crate::server::rpc::handle(state, "thread.read", args).await,
        "t3_thread_launch" => {
            let input: LaunchThread = serde_json::from_value(args)?;
            Ok(json!({ "thread": state.launch(input).await? }))
        }
        "t3_thread_send" => crate::server::rpc::handle(state, "thread.send", args).await,
        "t3_thread_stop" => crate::server::rpc::handle(state, "thread.stop", args).await,
        "t3_pending_request_list" => Ok(json!({ "requests": [] })),
        other => anyhow::bail!("unknown tool `{other}`"),
    }
}

fn tools() -> Vec<Value> {
    vec![
        tool(
            "t3_server_status",
            "Show environment status, version, running turns and memory.",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "t3_project_list",
            "List projects registered on the environment.",
            json!({ "type": "object", "properties": {} }),
        ),
        tool(
            "t3_project_add",
            "Register a folder on the host as a project.",
            json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "name": { "type": "string" }
                },
                "required": ["path"]
            }),
        ),
        tool(
            "t3_thread_list",
            "List threads, optionally filtered by project.",
            json!({
                "type": "object",
                "properties": { "projectId": { "type": "string" } }
            }),
        ),
        tool(
            "t3_thread_read",
            "Read one thread with its messages and timeline events.",
            json!({
                "type": "object",
                "properties": { "threadId": { "type": "string" } },
                "required": ["threadId"]
            }),
        ),
        tool(
            "t3_thread_launch",
            "Launch a coding-agent thread. Returns as soon as the turn starts.",
            json!({
                "type": "object",
                "properties": {
                    "prompt": { "type": "string" },
                    "harness": { "type": "string", "description": "codex | claude | antigravity | pi | acp" },
                    "model": { "type": "string" },
                    "projectId": { "type": "string" },
                    "cwd": { "type": "string" },
                    "title": { "type": "string" },
                    "permissionMode": { "type": "string", "description": "supervised | auto-accept-edits | auto | full-access" }
                },
                "required": ["prompt"]
            }),
        ),
        tool(
            "t3_thread_send",
            "Send another user message to an existing thread.",
            json!({
                "type": "object",
                "properties": {
                    "threadId": { "type": "string" },
                    "text": { "type": "string" }
                },
                "required": ["threadId", "text"]
            }),
        ),
        tool(
            "t3_thread_stop",
            "Stop the running turn in a thread.",
            json!({
                "type": "object",
                "properties": { "threadId": { "type": "string" } },
                "required": ["threadId"]
            }),
        ),
        tool(
            "t3_pending_request_list",
            "List pending approvals (always empty: this build auto-approves tool calls).",
            json!({ "type": "object", "properties": {} }),
        ),
    ]
}

fn tool(name: &str, description: &str, input_schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": input_schema
    })
}
