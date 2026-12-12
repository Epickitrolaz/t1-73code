//! Paths, startup configuration and state persistence.

use crate::types::{HarnessConfig, Session, Settings, State, TunnelState, VERSION};
use crate::util::{
    default_base_dir, hostname, now_secs, random_hex, read_json, sha256_hex, write_json,
};
use anyhow::{Context, Result};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct Config {
    pub base_dir: PathBuf,
    pub data_dir: PathBuf,
    pub log_dir: PathBuf,
    pub host: String,
    pub port: u16,
    pub lan: bool,
}

impl Config {
    pub fn new(
        base_dir: Option<PathBuf>,
        host: Option<String>,
        port: Option<u16>,
        lan: bool,
    ) -> Self {
        let base_dir = base_dir.unwrap_or_else(default_base_dir);
        let data_dir = base_dir.join("userdata");
        let log_dir = base_dir.join("logs");
        // The server is a remote-control plane: bind all interfaces by default
        // (token-authenticated), like upstream T3. Pass --host 127.0.0.1 to
        // restrict it to loopback.
        let host = host.unwrap_or_else(|| "0.0.0.0".into());
        let lan = lan || host == "0.0.0.0" || host == "::";
        Self {
            base_dir,
            data_dir,
            log_dir,
            host,
            port: port.unwrap_or_else(default_port),
            lan,
        }
    }

    pub fn state_path(&self) -> PathBuf {
        self.data_dir.join("state.json")
    }

    pub fn token_path(&self) -> PathBuf {
        self.data_dir.join("token")
    }

    pub fn ensure_dirs(&self) -> Result<()> {
        std::fs::create_dir_all(&self.data_dir)?;
        std::fs::create_dir_all(&self.log_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ =
                std::fs::set_permissions(&self.base_dir, std::fs::Permissions::from_mode(0o700));
            let _ =
                std::fs::set_permissions(&self.data_dir, std::fs::Permissions::from_mode(0o700));
            let _ = std::fs::set_permissions(&self.log_dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(())
    }
}

pub fn default_port() -> u16 {
    std::env::var("T3_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(7844)
}

fn state_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

pub struct Store {
    pub config: Config,
    pub state: State,
    /// Nanosecond mtime of state.json when the in-memory copy was loaded.
    /// `u64::MAX` forces the next auth check to re-read the file.
    loaded_key: Cell<u64>,
}

impl Store {
    pub fn open(config: Config) -> Result<Self> {
        config.ensure_dirs()?;
        let path = config.state_path();
        let mut state: State = read_json(&path)?.unwrap_or_default();
        let mut dirty = false;

        if state.environment_id.trim().is_empty() {
            state.environment_id = format!("env_{}", random_hex(12));
            dirty = true;
        }
        if state.environment_name.trim().is_empty() {
            state.environment_name = hostname();
            dirty = true;
        }
        if state.auth_token.trim().is_empty() {
            state.auth_token = format!("t3_{}", random_hex(24));
            dirty = true;
        }
        if state.settings.default_harness.trim().is_empty() {
            state.settings = Settings::default();
            dirty = true;
        }
        // A turn cannot survive a restart: no child process is still attached.
        for thread in state.threads.iter_mut() {
            if thread.status == "running" {
                thread.status = "idle".into();
                thread.updated_at = now_secs();
                dirty = true;
            }
        }
        if state.settings.harnesses.is_empty() {
            let mut harnesses = BTreeMap::new();
            for kind in crate::types::all_harness_kinds() {
                let h = crate::types::builtin_harness(kind);
                harnesses.insert(
                    kind.to_string(),
                    HarnessConfig {
                        kind: h.kind,
                        mode: h.mode,
                        command: h.command,
                        args: h.args,
                        enabled: h.enabled,
                    },
                );
            }
            state.settings.harnesses = harnesses;
            dirty = true;
        }
        if dirty {
            write_json(&path, &state)?;
        }

        // Keep the local secret readable only by the service user.
        crate::util::atomic_write(&config.token_path(), state.auth_token.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(
                config.token_path(),
                std::fs::Permissions::from_mode(0o600),
            );
        }

        let store = Self {
            config,
            state,
            loaded_key: Cell::new(u64::MAX),
        };
        store.loaded_key.set(store.mtime_key());
        Ok(store)
    }

    pub fn save(&self) -> Result<()> {
        write_json(&self.config.state_path(), &self.state).context("save state.json")?;
        // Another process (or our own write) changed the file; re-read the
        // auth-relevant slices on the next request.
        self.loaded_key.set(u64::MAX);
        Ok(())
    }

    fn mtime_key(&self) -> u64 {
        state_mtime(&self.config.state_path())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0)
    }

    /// Pick up sessions and settings written by another `t3` process while the
    /// server is running. Threads, projects and the tunnel stay owned by the
    /// live server.
    fn refresh_from_disk(&mut self) {
        let key = self.mtime_key();
        if key != u64::MAX && key == self.loaded_key.get() {
            return;
        }
        if let Ok(Some(disk)) = read_json::<State>(&self.config.state_path()) {
            self.state.sessions = disk.sessions;
            self.state.settings = disk.settings;
            self.state.environment_name = disk.environment_name;
            self.state.auth_token = disk.auth_token;
        }
        self.loaded_key.set(key);
    }

    pub fn add_session(&mut self, label: &str, scopes: Vec<String>) -> (Session, String) {
        let token = format!("t3s_{}", random_hex(24));
        let session = Session {
            id: format!("ses_{}", random_hex(8)),
            token_hash: sha256_hex(&token),
            label: label.to_string(),
            scopes,
            created_at: now_secs(),
            last_used: now_secs(),
        };
        self.state.sessions.push(session.clone());
        (session, token)
    }

    pub fn validate(&mut self, token: &str) -> Option<Session> {
        self.refresh_from_disk();
        if crate::util::secret_eq(token, &self.state.auth_token) {
            return Some(Session {
                id: "local-root".into(),
                token_hash: String::new(),
                label: "Local token".into(),
                scopes: vec!["*".into()],
                created_at: 0,
                last_used: now_secs(),
            });
        }
        let hash = sha256_hex(token);
        for s in self.state.sessions.iter_mut() {
            if crate::util::secret_eq(&s.token_hash, &hash) {
                s.last_used = now_secs();
                return Some(s.clone());
            }
        }
        None
    }

    pub fn descriptor(&self) -> serde_json::Value {
        serde_json::json!({
            "environmentId": self.state.environment_id,
            "environmentName": self.state.environment_name,
            "serverVersion": VERSION,
            "serverName": crate::types::SERVER_NAME,
            "orchestrationProtocolVersion": crate::types::PROTOCOL_VERSION,
            "capabilities": {
                "ws": true,
                "mcp": true,
                "worktrees": false,
                "tunnels": true,
                "providers": crate::types::all_harness_kinds(),
            }
        })
    }

    pub fn set_tunnel(&mut self, tunnel: Option<TunnelState>) {
        self.state.tunnel = tunnel;
    }

    pub fn prune(&mut self, keep_events: usize) {
        for t in self.state.threads.iter_mut() {
            if t.events.len() > keep_events {
                let excess = t.events.len() - keep_events;
                t.events.drain(0..excess);
            }
        }
        // Retain at most 500 threads on tiny disks.
        if self.state.threads.len() > 500 {
            let excess = self.state.threads.len() - 500;
            self.state.threads.drain(0..excess);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_config() -> Config {
        let dir = std::env::temp_dir().join(format!("t3test-{}", crate::util::random_hex(6)));
        Config::new(Some(dir), None, Some(19999), false)
    }

    #[test]
    fn sessions_from_another_store_are_seen() {
        let config = temp_config();
        let mut server = Store::open(config.clone()).unwrap();
        let mut cli = Store::open(config.clone()).unwrap();
        let (_s, token) = cli.add_session("paired", vec!["*".into()]);
        std::thread::sleep(std::time::Duration::from_millis(10));
        cli.save().unwrap();
        assert!(
            server.validate(&token).is_some(),
            "new pairing token must be accepted"
        );
        let _ = std::fs::remove_dir_all(config.base_dir);
    }

    #[test]
    fn revoked_sessions_stop_working() {
        let config = temp_config();
        let mut server = Store::open(config.clone()).unwrap();
        let mut cli = Store::open(config.clone()).unwrap();
        let (session, token) = cli.add_session("paired", vec!["*".into()]);
        cli.save().unwrap();
        assert!(server.validate(&token).is_some());
        cli.state.sessions.retain(|s| s.id != session.id);
        std::thread::sleep(std::time::Duration::from_millis(10));
        cli.save().unwrap();
        assert!(
            server.validate(&token).is_none(),
            "revoked token must be rejected"
        );
        let _ = std::fs::remove_dir_all(config.base_dir);
    }
}
