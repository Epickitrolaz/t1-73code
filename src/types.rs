//! Shared data model for the t1.73code environment server.
//!
//! The model is intentionally small: everything is plain JSON so a Pi Zero 2 W
//! never needs a database engine, a migration runner, or a native addon.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const SERVER_NAME: &str = "t1.73code";
pub const PROTOCOL_VERSION: u32 = 2;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct State {
    pub environment_id: String,
    pub environment_name: String,
    /// Local bearer secret. The file is created with mode 0600.
    pub auth_token: String,
    #[serde(default)]
    pub projects: Vec<Project>,
    #[serde(default)]
    pub threads: Vec<Thread>,
    #[serde(default)]
    pub sessions: Vec<Session>,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub tunnel: Option<TunnelState>,
    #[serde(default)]
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Project {
    pub id: String,
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Thread {
    pub id: String,
    #[serde(default)]
    pub project_id: Option<String>,
    pub title: String,
    /// Driver kind: codex | claude | antigravity | pi | acp
    pub harness: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub options: BTreeMap<String, Value>,
    pub cwd: String,
    #[serde(default)]
    pub provider_session_id: Option<String>,
    /// idle | running | error
    #[serde(default)]
    pub status: String,
    #[serde(default = "default_permission_mode")]
    pub permission_mode: String,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default)]
    pub events: Vec<TimelineEvent>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    /// user | assistant | system
    pub role: String,
    pub text: String,
    #[serde(default)]
    pub created_at: u64,
    /// Optional provider that produced the message.
    #[serde(default)]
    pub harness: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TimelineEvent {
    pub seq: u64,
    pub thread_id: String,
    pub kind: String,
    #[serde(default)]
    pub data: Value,
    pub created_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub token_hash: String,
    pub label: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub last_used: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    #[serde(default = "default_harness")]
    pub default_harness: String,
    #[serde(default = "default_permission_mode")]
    pub default_permission_mode: String,
    #[serde(default = "default_max_threads")]
    pub max_concurrent_turns: usize,
    /// NODE_OPTIONS=--max-old-space-size value for Node-based harnesses.
    #[serde(default = "default_node_heap")]
    pub node_heap_mb: u32,
    /// Optional RLIMIT_AS in MiB applied to harness processes (0 disables).
    #[serde(default)]
    pub child_memory_limit_mb: u64,
    #[serde(default)]
    pub allow_lan: bool,
    #[serde(default)]
    pub harnesses: BTreeMap<String, HarnessConfig>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_harness: default_harness(),
            default_permission_mode: default_permission_mode(),
            max_concurrent_turns: default_max_threads(),
            node_heap_mb: default_node_heap(),
            child_memory_limit_mb: 0,
            allow_lan: false,
            harnesses: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HarnessConfig {
    /// codex | claude | antigravity | pi | acp
    pub kind: String,
    /// "native" (one-shot CLI) or "acp" (Agent Client Protocol over stdio).
    #[serde(default = "default_mode")]
    pub mode: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TunnelState {
    pub url: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub started_at: u64,
}

pub fn default_permission_mode() -> String {
    "full-access".into()
}
pub fn default_harness() -> String {
    "codex".into()
}
pub fn default_max_threads() -> usize {
    1
}
pub fn default_node_heap() -> u32 {
    64
}
fn default_true() -> bool {
    true
}
fn default_mode() -> String {
    "native".into()
}

/// A resolved harness definition, after config + environment overrides.
#[derive(Debug, Clone)]
pub struct ResolvedHarness {
    pub kind: String,
    pub mode: String,
    pub command: String,
    pub args: Vec<String>,
    pub enabled: bool,
}

impl Settings {
    pub fn harness(&self, kind: &str) -> ResolvedHarness {
        let defaults = builtin_harness(kind);
        let configured = self.harnesses.get(kind);
        let mut out = defaults;
        if let Some(c) = configured {
            if !c.command.trim().is_empty() {
                out.command = c.command.clone();
            }
            if !c.args.is_empty() {
                out.args = c.args.clone();
            }
            if !c.mode.trim().is_empty() {
                out.mode = c.mode.clone();
            }
            out.enabled = c.enabled;
        }
        // Environment overrides win over settings.json, matching the upstream
        // CLI-first setup flow.
        let env_bin = match kind {
            "codex" => std::env::var("T3_CODEX_BIN").ok(),
            "claude" => std::env::var("T3_CLAUDE_BIN").ok(),
            "antigravity" => std::env::var("T3_AGY_BIN").ok(),
            "pi" => std::env::var("T3_PI_BIN").ok(),
            "acp" => std::env::var("T3_ACP_COMMAND").ok(),
            _ => None,
        };
        if let Some(bin) = env_bin.filter(|v| !v.trim().is_empty()) {
            if kind == "acp" {
                let mut parts = bin.split_whitespace();
                if let Some(first) = parts.next() {
                    out.command = first.to_string();
                    out.args = parts.map(str::to_string).collect();
                }
            } else {
                out.command = bin;
            }
        }
        out
    }
}

/// Built-in, memory-frugal launch strategies.
///
/// Codex and Claude run as one-shot print-mode processes (no resident daemon):
/// the process exits between turns and we resume by session id. Antigravity is
/// driven through its native ACP mode. Pi uses its JSON-RPC stdio mode.
pub fn builtin_harness(kind: &str) -> ResolvedHarness {
    match kind {
        "codex" => ResolvedHarness {
            kind: kind.into(),
            mode: "native".into(),
            command: "codex".into(),
            args: vec![],
            enabled: true,
        },
        "claude" => ResolvedHarness {
            kind: kind.into(),
            mode: "native".into(),
            command: "claude".into(),
            args: vec![],
            enabled: true,
        },
        "antigravity" => ResolvedHarness {
            kind: kind.into(),
            mode: "acp".into(),
            command: "agy".into(),
            args: vec!["acp".into()],
            enabled: true,
        },
        "pi" => ResolvedHarness {
            kind: kind.into(),
            mode: "native".into(),
            command: "pi".into(),
            args: vec!["--mode".into(), "rpc".into()],
            enabled: true,
        },
        "acp" => ResolvedHarness {
            kind: kind.into(),
            mode: "acp".into(),
            command: "".into(),
            args: vec![],
            enabled: false,
        },
        _ => ResolvedHarness {
            kind: kind.into(),
            mode: "acp".into(),
            command: kind.into(),
            args: vec![],
            enabled: false,
        },
    }
}

pub fn all_harness_kinds() -> &'static [&'static str] {
    &["codex", "claude", "antigravity", "pi", "acp"]
}
