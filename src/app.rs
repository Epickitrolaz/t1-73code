//! Orchestration: projects, threads, turns and the event bus.
//!
//! One tokio task owns each running turn. A broadcast channel fans events out
//! to every connected WebSocket client without keeping per-client state.

use crate::config::{Config, Store};
use crate::harness::{self, AgentEvent, Cancel, TurnRequest};
use crate::types::*;
use crate::util::{hostname, now_ms, now_secs, random_hex, truncate};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::{broadcast, mpsc, Mutex};

const MAX_PERSISTED_EVENTS: usize = 250;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LaunchThread {
    pub harness: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub permission_mode: Option<String>,
    #[serde(default)]
    pub workspace_strategy: Option<String>,
    #[serde(default)]
    pub options: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub mode: String,
    pub enabled: bool,
    pub installed: bool,
    pub command: String,
    pub version: Option<String>,
    pub models: Vec<String>,
}

pub struct AppState {
    pub config: Config,
    pub store: Mutex<Store>,
    pub events: broadcast::Sender<TimelineEvent>,
    pub runs: Mutex<HashMap<String, Cancel>>,
    pub seq: AtomicU64,
    pub started_at: u64,
    provider_cache: Mutex<(u64, Vec<ProviderInfo>)>,
}

impl AppState {
    pub fn new(store: Store) -> Arc<Self> {
        let seq = store.state.seq;
        let started_at = now_secs();
        let (events, _) = broadcast::channel(1024);
        Arc::new(Self {
            config: store.config.clone(),
            store: Mutex::new(store),
            events,
            runs: Mutex::new(HashMap::new()),
            seq: AtomicU64::new(seq),
            started_at,
            provider_cache: Mutex::new((0, Vec::new())),
        })
    }

    pub fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub async fn descriptor(&self) -> Value {
        let store = self.store.lock().await;
        let mut d = store.descriptor();
        if let Some(obj) = d.as_object_mut() {
            obj.insert("lan".into(), json!(self.config.lan));
            obj.insert("tunnel".into(), json!(store.state.tunnel));
        }
        d
    }

    pub async fn token_valid(&self, token: &str) -> bool {
        let mut store = self.store.lock().await;
        store.validate(token).is_some()
    }

    pub async fn credentials(&self) -> (String, String, String, Option<TunnelState>) {
        let store = self.store.lock().await;
        (
            store.state.environment_id.clone(),
            store.state.environment_name.clone(),
            store.state.auth_token.clone(),
            store.state.tunnel.clone(),
        )
    }

    pub async fn set_environment_name(&self, name: Option<String>) {
        let mut store = self.store.lock().await;
        store.state.environment_name = name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(hostname);
        let _ = store.save();
    }

    pub async fn list_projects(&self) -> Vec<Project> {
        self.store.lock().await.state.projects.clone()
    }

    pub async fn add_project(&self, path: &str, name: Option<String>) -> Result<Project> {
        let abs = std::fs::canonicalize(path).unwrap_or_else(|_| PathBuf::from(path));
        let now = now_secs();
        let project = Project {
            id: format!("prj_{}", random_hex(8)),
            name: name.unwrap_or_else(|| {
                abs.file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| abs.to_string_lossy().to_string())
            }),
            path: abs.to_string_lossy().to_string(),
            created_at: now,
            updated_at: now,
        };
        let mut store = self.store.lock().await;
        if let Some(existing) = store.state.projects.iter().find(|p| p.path == project.path) {
            return Ok(existing.clone());
        }
        store.state.projects.push(project.clone());
        let _ = store.save();
        Ok(project)
    }

    pub async fn list_threads(&self) -> Vec<Thread> {
        self.store.lock().await.state.threads.clone()
    }

    pub async fn get_thread(&self, id: &str) -> Option<Thread> {
        self.store
            .lock()
            .await
            .state
            .threads
            .iter()
            .find(|t| t.id == id)
            .cloned()
    }

    pub async fn delete_thread(&self, id: &str) -> bool {
        let mut store = self.store.lock().await;
        let before = store.state.threads.len();
        store.state.threads.retain(|t| t.id != id);
        let removed = store.state.threads.len() != before;
        if removed {
            let _ = store.save();
        }
        removed
    }

    pub async fn launch(self: &Arc<Self>, input: LaunchThread) -> Result<Thread> {
        let prompt = input.prompt.clone().unwrap_or_default();
        let (harness_kind, permission_mode, max_turns, model, settings) = {
            let store = self.store.lock().await;
            (
                input
                    .harness
                    .clone()
                    .filter(|h| !h.trim().is_empty())
                    .unwrap_or_else(|| store.state.settings.default_harness.clone()),
                input
                    .permission_mode
                    .clone()
                    .unwrap_or_else(|| store.state.settings.default_permission_mode.clone()),
                store.state.settings.max_concurrent_turns,
                input.model.clone(),
                store.state.settings.clone(),
            )
        };

        if max_turns > 0 {
            let runs = self.runs.lock().await;
            if runs.len() >= max_turns {
                anyhow::bail!(
                    "the environment is already running {}/{max_turns} turns; wait or raise maxConcurrentTurns",
                    runs.len()
                );
            }
        }

        let resolved = settings.harness(&harness_kind);
        if !resolved.enabled {
            anyhow::bail!("provider `{harness_kind}` is disabled");
        }
        if resolved.mode != "acp" && resolved.command.trim().is_empty() {
            anyhow::bail!("provider `{harness_kind}` has no executable configured");
        }

        let project_path = if let Some(pid) = &input.project_id {
            let store = self.store.lock().await;
            store
                .state
                .projects
                .iter()
                .find(|p| &p.id == pid)
                .map(|p| p.path.clone())
        } else {
            None
        };
        let cwd = input
            .cwd
            .clone()
            .or(project_path)
            .unwrap_or_else(|| {
                std::env::current_dir()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|_| ".".into())
            })
            .to_string();

        let now = now_secs();
        let title = input
            .title
            .clone()
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| {
                let first = prompt.lines().next().unwrap_or("").trim();
                if first.is_empty() {
                    "New thread".into()
                } else {
                    truncate(first, 80)
                }
            });

        let mut thread = Thread {
            id: format!("thr_{}", random_hex(10)),
            project_id: input.project_id.clone(),
            title,
            harness: harness_kind,
            model,
            options: input.options.clone(),
            cwd,
            provider_session_id: None,
            status: "idle".into(),
            permission_mode,
            created_at: now,
            updated_at: now,
            messages: Vec::new(),
            events: Vec::new(),
            error: None,
        };

        if !prompt.trim().is_empty() {
            thread.messages.push(Message {
                id: format!("msg_{}", random_hex(8)),
                role: "user".into(),
                text: prompt.clone(),
                created_at: now_ms(),
                harness: Some(thread.harness.clone()),
            });
        }

        {
            let mut store = self.store.lock().await;
            store.state.threads.push(thread.clone());
            let _ = store.save();
        }

        self.publish(
            &thread.id,
            "thread.created",
            json!({ "threadId": thread.id }),
            false,
        )
        .await;

        if !prompt.trim().is_empty() {
            self.spawn_turn(&thread, prompt).await;
            if let Some(updated) = self.get_thread(&thread.id).await {
                return Ok(updated);
            }
        }
        Ok(thread)
    }

    pub async fn send(self: &Arc<Self>, thread_id: &str, text: &str) -> Result<Thread> {
        let thread = self
            .get_thread(thread_id)
            .await
            .ok_or_else(|| anyhow::anyhow!("thread not found"))?;
        if thread.status == "running" {
            anyhow::bail!("thread is already running; stop it first");
        }
        let message = Message {
            id: format!("msg_{}", random_hex(8)),
            role: "user".into(),
            text: text.to_string(),
            created_at: now_ms(),
            harness: Some(thread.harness.clone()),
        };
        {
            let mut store = self.store.lock().await;
            if let Some(t) = store.state.threads.iter_mut().find(|t| t.id == thread_id) {
                t.messages.push(message);
                t.updated_at = now_secs();
                t.error = None;
            }
            let _ = store.save();
        }
        self.publish(thread_id, "message.user", json!({ "text": text }), false)
            .await;
        let thread = self
            .get_thread(thread_id)
            .await
            .ok_or_else(|| anyhow::anyhow!("thread not found"))?;
        self.spawn_turn(&thread, text.to_string()).await;
        Ok(self.get_thread(thread_id).await.unwrap_or(thread))
    }

    pub async fn stop(&self, thread_id: &str) -> bool {
        let cancel = self.runs.lock().await.get(thread_id).cloned();
        if let Some(cancel) = cancel {
            cancel.cancel();
            self.publish(thread_id, "turn.stopping", json!({}), false)
                .await;
            true
        } else {
            false
        }
    }

    async fn spawn_turn(self: &Arc<Self>, thread: &Thread, prompt: String) -> bool {
        let state = self.clone();
        let thread_id = thread.id.clone();
        let cancel = Cancel::new();
        let (settings, resume, model, permission) = {
            let store = self.store.lock().await;
            let latest = store
                .state
                .threads
                .iter()
                .find(|t| t.id == thread_id)
                .cloned()
                .unwrap_or_else(|| thread.clone());
            (
                store.state.settings.clone(),
                latest.provider_session_id.clone(),
                latest.model.clone(),
                latest.permission_mode.clone(),
            )
        };
        {
            let mut runs = self.runs.lock().await;
            if settings.max_concurrent_turns > 0 && runs.len() >= settings.max_concurrent_turns {
                drop(runs);
                let message = format!(
                    "the environment is already running {}/{} turns; wait or raise maxConcurrentTurns",
                    self.runs.lock().await.len(),
                    settings.max_concurrent_turns
                );
                let mut store = self.store.lock().await;
                if let Some(t) = store.state.threads.iter_mut().find(|t| t.id == thread_id) {
                    t.status = "error".into();
                    t.error = Some(message.clone());
                    t.updated_at = now_secs();
                }
                let _ = store.save();
                drop(store);
                self.publish(&thread_id, "error", json!({ "message": message }), true)
                    .await;
                return false;
            }
            runs.insert(thread_id.clone(), cancel.clone());
            let mut store = self.store.lock().await;
            if let Some(t) = store.state.threads.iter_mut().find(|t| t.id == thread_id) {
                t.status = "running".into();
                t.error = None;
                t.updated_at = now_secs();
            }
            let _ = store.save();
        }
        self.publish(&thread_id, "turn.started", json!({}), false)
            .await;
        let harness = settings.harness(&thread.harness);
        let node_heap = settings.node_heap_mb;
        let memory_limit = settings.child_memory_limit_mb;
        let mut env = BTreeMap::new();
        if let Ok(v) = std::env::var("T3_HARNESS_ENV") {
            for pair in v.split(';') {
                if let Some((k, val)) = pair.split_once('=') {
                    env.insert(k.trim().to_string(), val.to_string());
                }
            }
        }

        let req = TurnRequest {
            thread_id: thread_id.clone(),
            cwd: PathBuf::from(&thread.cwd),
            prompt,
            model,
            resume,
            permission_mode: permission,
            harness,
            node_heap_mb: node_heap,
            memory_limit_mb: memory_limit,
            env,
        };

        tokio::spawn(async move {
            let (tx, mut rx) = mpsc::channel::<AgentEvent>(512);
            let run_cancel = cancel.clone();
            let run = tokio::spawn(async move { harness::run_turn(req, tx, run_cancel).await });
            let mut assistant = String::new();
            let mut failure: Option<String> = None;

            while let Some(event) = rx.recv().await {
                match event {
                    AgentEvent::Text(text) => {
                        assistant.push_str(&text);
                        state
                            .publish(
                                &thread_id,
                                "message.delta",
                                json!({ "text": text, "role": "assistant" }),
                                false,
                            )
                            .await;
                    }
                    AgentEvent::Thinking(text) => {
                        state
                            .publish(
                                &thread_id,
                                "message.thinking",
                                json!({ "text": text }),
                                false,
                            )
                            .await;
                    }
                    AgentEvent::Tool {
                        name,
                        status,
                        input,
                        output,
                    } => {
                        state
                            .publish(
                                &thread_id,
                                "tool",
                                json!({
                                    "name": name,
                                    "status": status,
                                    "input": input,
                                    "output": output
                                }),
                                true,
                            )
                            .await;
                    }
                    AgentEvent::Session(session) => {
                        let mut store = state.store.lock().await;
                        if let Some(t) = store.state.threads.iter_mut().find(|t| t.id == thread_id)
                        {
                            t.provider_session_id = Some(session.clone());
                        }
                        state
                            .publish(
                                &thread_id,
                                "session",
                                json!({ "providerSessionId": session }),
                                false,
                            )
                            .await;
                    }
                    AgentEvent::Usage {
                        input_tokens,
                        output_tokens,
                    } => {
                        state
                            .publish(
                                &thread_id,
                                "usage",
                                json!({ "inputTokens": input_tokens, "outputTokens": output_tokens }),
                                true,
                            )
                            .await;
                    }
                    AgentEvent::Notice(text) => {
                        state
                            .publish(&thread_id, "notice", json!({ "text": text }), true)
                            .await;
                    }
                    AgentEvent::Error(err) => {
                        failure = Some(err.clone());
                        state
                            .publish(&thread_id, "error", json!({ "message": err }), true)
                            .await;
                    }
                    AgentEvent::Done { text } => {
                        if assistant.trim().is_empty() && !text.trim().is_empty() {
                            assistant.push_str(&text);
                        }
                    }
                }
            }
            let run_result = run.await;
            if let Ok(Err(e)) = run_result {
                if failure.is_none() {
                    failure = Some(format!("{e:#}"));
                }
            }
            let cancelled = cancel.is_cancelled();
            let now = now_ms();
            {
                let mut store = state.store.lock().await;
                if let Some(t) = store.state.threads.iter_mut().find(|t| t.id == thread_id) {
                    if !assistant.trim().is_empty() {
                        t.messages.push(Message {
                            id: format!("msg_{}", random_hex(8)),
                            role: "assistant".into(),
                            text: assistant.clone(),
                            created_at: now,
                            harness: Some(t.harness.clone()),
                        });
                    }
                    t.status = if failure.is_some() {
                        "error".into()
                    } else {
                        "idle".into()
                    };
                    t.error = failure.clone();
                    t.updated_at = now_secs();
                }
                state
                    .seq
                    .store(state.seq.load(Ordering::Relaxed), Ordering::Relaxed);
                let _ = store.save();
            }
            state.runs.lock().await.remove(&thread_id);
            if cancelled {
                state
                    .publish(&thread_id, "turn.cancelled", json!({}), false)
                    .await;
            } else if let Some(err) = failure {
                state
                    .publish(&thread_id, "turn.failed", json!({ "message": err }), false)
                    .await;
            } else {
                state
                    .publish(&thread_id, "turn.completed", json!({}), false)
                    .await;
            }
        });

        true
    }

    pub async fn publish(&self, thread_id: &str, kind: &str, data: Value, persist: bool) {
        let event = TimelineEvent {
            seq: self.next_seq(),
            thread_id: thread_id.to_string(),
            kind: kind.to_string(),
            data,
            created_at: now_ms(),
        };
        if persist {
            let mut store = self.store.lock().await;
            if let Some(t) = store.state.threads.iter_mut().find(|t| t.id == thread_id) {
                t.events.push(event.clone());
                if t.events.len() > MAX_PERSISTED_EVENTS {
                    let excess = t.events.len() - MAX_PERSISTED_EVENTS;
                    t.events.drain(0..excess);
                }
            }
        }
        let _ = self.events.send(event);
    }

    pub async fn providers(&self, refresh: bool) -> Vec<ProviderInfo> {
        {
            let cache = self.provider_cache.lock().await;
            if !refresh && now_secs().saturating_sub(cache.0) < 60 && !cache.1.is_empty() {
                return cache.1.clone();
            }
        }
        let settings = self.store.lock().await.state.settings.clone();
        let mut out = Vec::new();
        for kind in all_harness_kinds().iter() {
            let harness = settings.harness(kind);
            let installed_path = if harness.command.trim().is_empty() {
                None
            } else {
                crate::util::which(&harness.command)
            };
            let installed = installed_path.is_some();
            // Passive detection must stay cheap: `--version` starts a whole
            // Node process for most agents. Only probe on an explicit refresh.
            let version = if refresh {
                match &installed_path {
                    Some(path) => probe_version(path).await,
                    None => None,
                }
            } else {
                None
            };
            out.push(ProviderInfo {
                id: format!("{kind}-default"),
                name: provider_label(kind).to_string(),
                kind: kind.to_string(),
                mode: harness.mode.clone(),
                enabled: harness.enabled,
                installed,
                command: if harness.command.is_empty() {
                    format!("<configure {kind} command>")
                } else {
                    harness.command.clone()
                },
                version,
                models: provider_models(kind)
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
            });
        }
        *self.provider_cache.lock().await = (now_secs(), out.clone());
        out
    }

    pub async fn config_snapshot(&self) -> Value {
        let (descriptor, settings, environment_id, environment_name) = {
            let store = self.store.lock().await;
            (
                store.descriptor(),
                store.state.settings.clone(),
                store.state.environment_id.clone(),
                store.state.environment_name.clone(),
            )
        };
        let providers = self.providers(false).await;
        json!({
            "descriptor": descriptor,
            "settings": settings,
            "providers": providers,
            "environmentId": environment_id,
            "environmentName": environment_name,
            "root": self.config.base_dir.to_string_lossy(),
        })
    }
}

pub fn provider_label(kind: &str) -> &'static str {
    match kind {
        "codex" => "Codex",
        "claude" => "Claude Code",
        "antigravity" => "Antigravity",
        "pi" => "Pi",
        "acp" => "ACP agent",
        _ => "Agent",
    }
}

pub fn provider_models(kind: &str) -> &'static [&'static str] {
    match kind {
        "codex" => &["default", "gpt-5.1-codex", "gpt-5.1-codex-mini", "gpt-5.1"],
        "claude" => &[
            "default",
            "claude-opus-4-6",
            "claude-sonnet-4-6",
            "claude-haiku-4-5",
        ],
        "antigravity" => &["default", "gemini-3-pro", "claude-sonnet-4-6", "gpt-5.1"],
        "pi" => &["default"],
        _ => &["default"],
    }
}

async fn probe_version(path: &std::path::Path) -> Option<String> {
    let mut command = tokio::process::Command::new(path);
    command.kill_on_drop(true);
    let fut = command
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output();
    let output = tokio::time::timeout(std::time::Duration::from_millis(1800), fut)
        .await
        .ok()?
        .ok()?;
    let text = if output.stdout.is_empty() {
        String::from_utf8_lossy(&output.stderr).to_string()
    } else {
        String::from_utf8_lossy(&output.stdout).to_string()
    };
    let first = text.lines().next().unwrap_or("").trim();
    if first.is_empty() {
        None
    } else {
        Some(truncate(first, 80))
    }
}
