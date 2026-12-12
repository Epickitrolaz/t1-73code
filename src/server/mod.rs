//! HTTP + WebSocket server.

pub mod mcp;
pub mod rpc;
pub mod ui;

use crate::app::AppState;
use crate::util::{now_ms, secret_eq};
use anyhow::Result;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tower_http::cors::CorsLayer;

pub async fn serve(state: Arc<AppState>) -> Result<()> {
    let addr = format!("{}:{}", state.config.host, state.config.port);
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("listening on http://{addr}");

    let public = Router::new()
        .route("/", get(index))
        .route("/healthz", get(healthz))
        .route("/.well-known/t3/environment", get(well_known));

    let protected = Router::new()
        .route("/api/status", get(api_status))
        .route("/api/config", get(api_config))
        .route("/api/providers", get(api_providers).post(api_provider_set))
        .route("/api/environment/name", post(api_environment_name))
        .route("/api/projects", get(api_projects).post(api_project_add))
        .route("/api/threads", get(api_threads).post(api_thread_launch))
        .route(
            "/api/threads/:id",
            get(api_thread_read).delete(api_thread_delete),
        )
        .route("/api/threads/:id/messages", post(api_thread_send))
        .route("/api/threads/:id/stop", post(api_thread_stop))
        .route("/ws", get(ws_handler))
        .route("/mcp", get(mcp_get).post(mcp_post))
        .layer(middleware::from_fn_with_state(state.clone(), auth_mw));

    let app = public
        .merge(protected)
        .layer(CorsLayer::permissive())
        .with_state(state.clone());

    let shutdown = async move {
        let ctrl_c = tokio::signal::ctrl_c();
        #[cfg(unix)]
        let terminate = async {
            if let Ok(mut signal) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                signal.recv().await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        #[cfg(not(unix))]
        let terminate = std::future::pending::<()>();
        tokio::select! {
            _ = ctrl_c => {},
            _ = terminate => {},
        }
        tracing::info!("shutting down");
    };
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await?;
    Ok(())
}

async fn index(Query(q): Query<HashMap<String, String>>) -> Html<String> {
    Html(ui::index_html(q.get("token").map(String::as_str)))
}

async fn healthz(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "server": crate::types::SERVER_NAME,
        "version": crate::types::VERSION,
        "environmentId": state.descriptor().await.get("environmentId"),
        "uptimeSecs": crate::util::now_secs().saturating_sub(state.started_at),
        "time": now_ms(),
    }))
}

async fn well_known(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.descriptor().await)
}

// ---------------------------------------------------------------------------
// Auth
// ---------------------------------------------------------------------------

fn token_from(headers: &HeaderMap, query: &HashMap<String, String>) -> Option<String> {
    if let Some(v) = query.get("token").or_else(|| query.get("wsTicket")) {
        if !v.is_empty() {
            return Some(v.clone());
        }
    }
    if let Some(v) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
        if let Some(rest) = v.strip_prefix("Bearer ") {
            if !rest.is_empty() {
                return Some(rest.to_string());
            }
        }
    }
    if let Some(v) = headers.get("x-t3-token").and_then(|v| v.to_str().ok()) {
        if !v.is_empty() {
            return Some(v.to_string());
        }
    }
    None
}

async fn auth_mw(
    State(state): State<Arc<AppState>>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    request: axum::http::Request<axum::body::Body>,
    next: Next,
) -> Response {
    if request.method() == axum::http::Method::OPTIONS {
        return next.run(request).await;
    }
    let token = token_from(&headers, &query);
    let ok = match token {
        Some(token) => state.token_valid(&token).await,
        None => false,
    };
    if !ok {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "error": "unauthorized",
                "message": "send `Authorization: Bearer <token>` or `?token=<token>`; run `t3 pair` on the host to get one"
            })),
        )
            .into_response();
    }
    next.run(request).await
}

// ---------------------------------------------------------------------------
// REST
// ---------------------------------------------------------------------------

async fn api_status(State(state): State<Arc<AppState>>) -> Response {
    rpc_response(state, "server.status", json!({})).await
}

async fn api_config(State(state): State<Arc<AppState>>) -> Response {
    rpc_response(state, "server.getConfig", json!({})).await
}

async fn api_providers(State(state): State<Arc<AppState>>) -> Response {
    let refresh = false;
    rpc_response(state, "provider.list", json!({ "refresh": refresh })).await
}

async fn api_provider_set(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Response {
    rpc_response(state, "provider.set", body).await
}

async fn api_environment_name(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Response {
    rpc_response(state, "environment.name", body).await
}

async fn api_projects(State(state): State<Arc<AppState>>) -> Response {
    rpc_response(state, "project.list", json!({})).await
}

async fn api_project_add(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Response {
    rpc_response(state, "project.add", body).await
}

async fn api_threads(State(state): State<Arc<AppState>>) -> Response {
    rpc_response(state, "thread.list", json!({})).await
}

async fn api_thread_launch(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Response {
    rpc_response(state, "thread.launch", body).await
}

async fn api_thread_read(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    rpc_response(state, "thread.read", json!({ "threadId": id })).await
}

async fn api_thread_delete(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    rpc_response(state, "thread.delete", json!({ "threadId": id })).await
}

async fn api_thread_send(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(mut body): Json<Value>,
) -> Response {
    if let Some(obj) = body.as_object_mut() {
        obj.insert("threadId".into(), json!(id));
    }
    rpc_response(state, "thread.send", body).await
}

async fn api_thread_stop(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    rpc_response(state, "thread.stop", json!({ "threadId": id })).await
}

async fn rpc_response(state: Arc<AppState>, method: &str, params: Value) -> Response {
    match rpc::handle(&state, method, params).await {
        Ok(value) => Json(value).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "request_failed", "message": format!("{e:#}") })),
        )
            .into_response(),
    }
}

// ---------------------------------------------------------------------------
// WebSocket JSON-RPC
// ---------------------------------------------------------------------------

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<Arc<AppState>>) -> Response {
    ws.on_upgrade(move |socket| ws_loop(socket, state))
}

async fn ws_loop(socket: WebSocket, state: Arc<AppState>) {
    let (mut sender, mut receiver) = socket.split();
    let mut events = state.events.subscribe();
    let descriptor = state.descriptor().await;
    let ready = json!({
        "type": "ready",
        "serverVersion": crate::types::VERSION,
        "orchestrationProtocolVersion": crate::types::PROTOCOL_VERSION,
        "descriptor": descriptor,
    });
    if sender.send(Message::Text(ready.to_string())).await.is_err() {
        return;
    }

    loop {
        tokio::select! {
            event = events.recv() => {
                match event {
                    Ok(event) => {
                        let payload = json!({ "type": "event", "event": event });
                        if sender.send(Message::Text(payload.to_string())).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                }
            }
            incoming = receiver.next() => {
                match incoming {
                    Some(Ok(Message::Text(text))) => {
                        let reply = handle_ws_message(&state, &text).await;
                        if let Some(reply) = reply {
                            if sender.send(Message::Text(reply.to_string())).await.is_err() {
                                break;
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = sender.send(Message::Pong(payload)).await;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                }
            }
            _ = tokio::time::sleep(Duration::from_secs(30)) => {
                if sender.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
        }
    }
}

async fn handle_ws_message(state: &Arc<AppState>, text: &str) -> Option<Value> {
    let value: Value = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            return Some(json!({
                "jsonrpc": "2.0", "id": Value::Null,
                "error": { "code": -32700, "message": format!("parse error: {e}") }
            }))
        }
    };
    let id = value.get("id").cloned().unwrap_or(Value::Null);
    let (method, params) = if let Some(method) = value.get("method").and_then(Value::as_str) {
        (
            method.to_string(),
            value.get("params").cloned().unwrap_or(Value::Null),
        )
    } else if let Some(tag) = value.get("tag").and_then(Value::as_str) {
        // Effect RPC-shaped requests are accepted at the envelope level.
        (
            tag.to_string(),
            value.get("payload").cloned().unwrap_or(Value::Null),
        )
    } else {
        return Some(json!({
            "jsonrpc": "2.0", "id": id,
            "error": { "code": -32600, "message": "invalid request" }
        }));
    };
    match rpc::handle(state, &method, params).await {
        Ok(result) => Some(json!({ "jsonrpc": "2.0", "id": id, "result": result })),
        Err(e) => Some(json!({
            "jsonrpc": "2.0", "id": id,
            "error": { "code": -32000, "message": format!("{e:#}") }
        })),
    }
}

// ---------------------------------------------------------------------------
// MCP
// ---------------------------------------------------------------------------

async fn mcp_get() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [("allow", "POST")],
        Json(json!({
            "error": "method_not_allowed",
            "message": "this MCP endpoint is stateless Streamable HTTP; POST JSON-RPC messages here"
        })),
    )
        .into_response()
}

async fn mcp_post(State(state): State<Arc<AppState>>, body: String) -> Response {
    let value: Value = match serde_json::from_str(&body) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "jsonrpc": "2.0", "id": Value::Null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") }
                })),
            )
                .into_response()
        }
    };
    match mcp::handle(&state, value).await {
        Some(reply) => Json(reply).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

// Re-exported for tests.
#[allow(dead_code)]
pub fn tokens_match(a: &str, b: &str) -> bool {
    secret_eq(a, b)
}
