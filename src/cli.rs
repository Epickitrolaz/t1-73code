//! Command line interface.
//!
//! The command names follow the upstream `t3` CLI (`serve`, `up`, `connect`,
//! `status`, `pair`, `service`, `doctor`, `update`, `thread`, `project`,
//! `provider`, `auth`, `environment`) so muscle memory carries over.

use crate::acp_server::AcpBridgeArgs;
use crate::app::AppState;
use crate::config::{Config, Store};
use crate::httpclient::LocalClient;
use crate::types::{all_harness_kinds, builtin_harness, HarnessConfig, VERSION};
use crate::util::{home_dir, human_bytes, local_ip, now_secs, open_browser, random_hex, which};
use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Parser, Debug)]
#[command(
    name = "t3",
    version = VERSION,
    about = "t1.73code — a memory-frugal T3 Code environment server",
    long_about = "Run coding agents (Codex, Claude Code, Antigravity, Pi, any ACP agent) on a small host and drive them from a browser, phone, or another T3 client."
)]
pub struct Cli {
    /// State directory (default: ~/.t3, or $T3_HOME)
    #[arg(long, global = true, env = "T3_HOME")]
    pub base_dir: Option<PathBuf>,
    /// Bind address for the server
    #[arg(long, global = true)]
    pub host: Option<String>,
    /// HTTP port (default: 7844, or $T3_PORT)
    #[arg(long, global = true, env = "T3_PORT")]
    pub port: Option<u16>,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Start the server in the foreground and open the web app
    Start(StartArgs),
    /// Start the server in the foreground
    Serve(ServeArgs),
    /// Set up remote access and a background service
    Up(UpArgs),
    /// Manage the public tunnel (T3 Connect-compatible remote access)
    Connect(ConnectArgs),
    /// Show how other devices can reach this host
    Status(StatusArgs),
    /// Print a one-time pairing URL for a client
    Pair(PairArgs),
    /// Manage the background service
    Service {
        #[command(subcommand)]
        cmd: ServiceCmd,
    },
    /// Inspect state and reclaim space
    Doctor(DoctorArgs),
    /// Update the t3 binary from GitHub Releases
    Update(UpdateArgs),
    /// Install this binary as ~/.local/bin/t3
    Install,
    /// Remove the launcher and service (keeps user data)
    Uninstall(UninstallArgs),
    /// Print version and build information
    Version,
    /// Work with threads from the host
    Thread {
        #[command(subcommand)]
        cmd: ThreadCmd,
    },
    /// Manage projects
    Project {
        #[command(subcommand)]
        cmd: ProjectCmd,
    },
    /// Inspect and configure agent providers
    Provider {
        #[command(subcommand)]
        cmd: ProviderCmd,
    },
    /// Manage pairing codes and sessions
    Auth {
        #[command(subcommand)]
        cmd: AuthCmd,
    },
    /// Name this environment or link another one
    Environment {
        #[command(subcommand)]
        cmd: EnvCmd,
    },
    /// Run only the public tunnel for an already-running server
    Tunnel,
    /// Open a directory as a project in the running environment
    App { path: Option<PathBuf> },
    /// Run this host as an ACP agent over stdio for an official T3 Code host
    AcpBridge(AcpBridgeArgs),
}

#[derive(Args, Debug, Default)]
pub struct ServeArgs {
    #[arg(long)]
    pub lan: bool,
    #[arg(long)]
    pub connect: bool,
    #[arg(long)]
    pub open: bool,
    #[arg(long)]
    pub no_open: bool,
}

#[derive(Args, Debug)]
pub struct StartArgs {
    pub path: Option<PathBuf>,
    #[arg(long)]
    pub lan: bool,
    #[arg(long)]
    pub connect: bool,
}

#[derive(Args, Debug, Default)]
pub struct UpArgs {
    #[arg(long)]
    pub connect: bool,
    #[arg(long)]
    pub lan: bool,
    #[arg(long)]
    pub no_lan: bool,
    #[arg(long)]
    pub yes: bool,
}

#[derive(Args, Debug)]
pub struct ConnectArgs {
    #[command(subcommand)]
    pub cmd: Option<ConnectCmd>,
    #[arg(long = "for")]
    pub for_email: Option<String>,
}

#[derive(Subcommand, Debug)]
pub enum ConnectCmd {
    /// Show the current tunnel
    Status,
    /// Request that an account owner approve this host
    Request {
        #[command(subcommand)]
        cmd: Option<ConnectRequestCmd>,
    },
    /// Print a sign-in link (hosted T3 Connect only)
    Login,
    /// Remove the saved tunnel
    Logout,
    /// Link another environment (requires full T3 Connect)
    Link { address: Option<String> },
    /// Unlink this environment
    Unlink,
    /// Download and verify the managed cloudflared binary
    Install,
    /// Remove the managed cloudflared binary
    Uninstall,
}

#[derive(Subcommand, Debug)]
pub enum ConnectRequestCmd {
    Status,
    Cancel,
}

#[derive(Args, Debug, Default)]
pub struct StatusArgs {
    #[arg(long)]
    pub json: bool,
}

#[derive(Args, Debug, Default)]
pub struct PairArgs {
    #[arg(long)]
    pub tailscale: bool,
    #[arg(long)]
    pub scope: Vec<String>,
}

#[derive(Subcommand, Debug)]
pub enum ServiceCmd {
    Install {
        #[arg(long)]
        connect: bool,
        #[arg(long)]
        lan: bool,
    },
    Status,
    Restart,
    Uninstall,
    Protect {
        #[arg(long)]
        undo: bool,
    },
}

#[derive(Args, Debug, Default)]
pub struct DoctorArgs {
    #[arg(long)]
    pub dry_run: bool,
    #[arg(long)]
    pub fix: bool,
}

#[derive(Args, Debug, Default)]
pub struct UpdateArgs {
    pub version: Option<String>,
    #[arg(long)]
    pub channel: Option<String>,
    #[arg(long)]
    pub allow_downgrade: bool,
    #[arg(long)]
    pub yes: bool,
}

#[derive(Args, Debug, Default)]
pub struct UninstallArgs {
    #[arg(long)]
    pub yes: bool,
}

#[derive(Subcommand, Debug)]
pub enum ThreadCmd {
    Start {
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        harness: Option<String>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        cwd: Option<String>,
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        permission_mode: Option<String>,
        #[arg(long)]
        wait: bool,
        #[arg(long)]
        json: bool,
    },
    List {
        #[arg(long)]
        json: bool,
    },
    Show {
        id: String,
        #[arg(long)]
        json: bool,
    },
    Send {
        id: String,
        text: String,
        #[arg(long)]
        wait: bool,
    },
    Stop {
        id: String,
    },
    Delete {
        id: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum ProjectCmd {
    Add {
        path: PathBuf,
        #[arg(long)]
        name: Option<String>,
    },
    List {
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum ProviderCmd {
    List {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        refresh: bool,
    },
    Set {
        kind: String,
        #[arg(long)]
        command: Option<String>,
        #[arg(long)]
        mode: Option<String>,
        #[arg(long)]
        args: Vec<String>,
        #[arg(long)]
        enable: bool,
        #[arg(long)]
        disable: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum AuthCmd {
    Pairing {
        #[command(subcommand)]
        cmd: PairingCmd,
    },
    Session {
        #[command(subcommand)]
        cmd: SessionCmd,
    },
    ConnectDevice {
        #[command(subcommand)]
        cmd: Option<ConnectDeviceCmd>,
    },
}

#[derive(Subcommand, Debug)]
pub enum PairingCmd {
    Create {
        #[arg(long, default_value = "paired device")]
        label: String,
        #[arg(long)]
        scope: Vec<String>,
    },
    List,
    Revoke {
        id: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum SessionCmd {
    List,
    Revoke {
        id: String,
    },
    Issue {
        #[arg(long, default_value = "script")]
        label: String,
        #[arg(long)]
        scope: Vec<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConnectDeviceCmd {
    List,
    Approve { code: String },
    Revoke { code: String },
}

#[derive(Subcommand, Debug)]
pub enum EnvCmd {
    Name {
        name: Option<String>,
        #[arg(long)]
        reset: bool,
    },
    Link {
        address: Option<String>,
        #[arg(long)]
        pairing_code: Option<String>,
        #[arg(long)]
        access: Option<String>,
    },
}

pub async fn run(cli: Cli) -> Result<()> {
    let command = cli.command.unwrap_or(Command::Start(StartArgs {
        path: None,
        lan: false,
        connect: false,
    }));
    let lan = match &command {
        Command::Serve(a) => a.lan,
        Command::Start(a) => a.lan,
        Command::Up(a) => a.lan && !a.no_lan,
        Command::Service {
            cmd: ServiceCmd::Install { lan, .. },
        } => *lan,
        _ => false,
    };
    let config = Config::new(cli.base_dir.clone(), cli.host.clone(), cli.port, lan);

    match command {
        Command::Serve(args) => serve(config, args.open && !args.no_open, args.connect).await,
        Command::Start(args) => {
            let state = load_state(&config)?;
            if let Some(path) = &args.path {
                let project = state.add_project(&path.to_string_lossy(), None).await?;
                println!("Project: {} ({})", project.name, project.path);
            }
            serve_with_state(state, true, args.connect).await
        }
        Command::AcpBridge(args) => crate::acp_server::run(args, config.base_dir.clone()).await,
        Command::App { path } => {
            let state = load_state(&config)?;
            let path = path.unwrap_or(std::env::current_dir()?);
            let project = state.add_project(&path.to_string_lossy(), None).await?;
            println!("Added project {} ({})", project.name, project.path);
            Ok(())
        }
        Command::Up(args) => {
            let connect = args.connect;
            let lan = if args.no_lan {
                false
            } else {
                args.lan || config.lan
            };
            let mut config = config;
            config.lan = lan;
            if connect {
                crate::cloudflared::ensure(&config.base_dir).await?;
            }
            crate::service::install(&config, connect, lan)?;
            println!();
            println!("Environment: {}", config.base_dir.display());
            println!("Pair with:   t3 pair");
            println!("Status:      t3 status");
            if !args.yes {
                println!();
                println!("Tip: `t3 up --yes --connect --lan` is the non-interactive form.");
            }
            Ok(())
        }
        Command::Connect(args) => run_connect(config, args).await,
        Command::Tunnel => {
            let state = load_state(&config)?;
            crate::tunnel::run(state).await
        }
        Command::Status(args) => run_status(config, args).await,
        Command::Pair(args) => run_pair(config, args).await,
        Command::Service { cmd } => run_service(config, cmd).await,
        Command::Doctor(args) => run_doctor(config, args).await,
        Command::Update(args) => run_update(config, args).await,
        Command::Install => run_install(),
        Command::Uninstall(args) => run_uninstall(args).await,
        Command::Version => {
            println!("t3 {} ({})", VERSION, std::env::consts::ARCH);
            println!("server:      {}", crate::types::SERVER_NAME);
            println!("protocol:    {}", crate::types::PROTOCOL_VERSION);
            println!(
                "base dir:    {}",
                Config::new(cli.base_dir, None, None, false)
                    .base_dir
                    .display()
            );
            println!(
                "memory:      {} total",
                human_bytes(crate::util::total_memory_mb() * 1024 * 1024)
            );
            Ok(())
        }
        Command::Thread { cmd } => run_thread(config, cmd).await,
        Command::Project { cmd } => run_project(config, cmd).await,
        Command::Provider { cmd } => run_provider(config, cmd).await,
        Command::Auth { cmd } => run_auth(config, cmd).await,
        Command::Environment { cmd } => run_environment(config, cmd).await,
    }
}

fn load_state(config: &Config) -> Result<Arc<AppState>> {
    let store = Store::open(config.clone())?;
    Ok(AppState::new(store))
}

async fn serve(config: Config, open: bool, connect: bool) -> Result<()> {
    let state = load_state(&config)?;
    serve_with_state(state, open, connect).await
}

async fn serve_with_state(state: Arc<AppState>, open: bool, connect: bool) -> Result<()> {
    let (env_id, env_name, token, _) = state.credentials().await;
    let display_host = if state.config.host == "0.0.0.0" {
        local_ip().unwrap_or_else(|| "127.0.0.1".into())
    } else {
        state.config.host.clone()
    };
    let url = format!(
        "http://{display_host}:{}/?token={}",
        state.config.port, token
    );
    let service = std::env::var("T3_SERVICE").is_ok();
    println!("t1.73code {VERSION}");
    println!("environment  {env_name} ({env_id})");
    println!(
        "listening    http://{}:{}",
        state.config.host, state.config.port
    );
    if service {
        println!("open         run `t3 pair` to get a scoped pairing URL");
        println!("token file   {}", state.config.token_path().display());
    } else {
        println!("open         {url}");
        println!("token        {token}");
    }
    println!("state        {}", state.config.base_dir.display());
    println!(
        "memory       {} total, node heap {} MiB",
        human_bytes(crate::util::total_memory_mb() * 1024 * 1024),
        state.store.lock().await.state.settings.node_heap_mb
    );
    println!();

    if connect || std::env::var("T3_TUNNEL").ok().as_deref() == Some("1") {
        let tunnel_state = state.clone();
        tokio::spawn(async move {
            if let Err(e) = crate::tunnel::run(tunnel_state).await {
                tracing::warn!("tunnel stopped: {e:#}");
            }
        });
    }
    if open {
        let url = url.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
            open_browser(&url);
        });
    }
    crate::server::serve(state).await
}

async fn run_connect(config: Config, args: ConnectArgs) -> Result<()> {
    match args.cmd {
        None => {
            if let Some(email) = args.for_email {
                println!("T3 Connect device approval for {email} is a hosted T3 service.");
                println!("This build uses a Cloudflare/CUSTOM tunnel instead; starting it now.");
                println!("(Hosted account linking is intentionally not reimplemented.)");
                println!();
            }
            let state = load_state(&config)?;
            crate::tunnel::run(state).await
        }
        Some(ConnectCmd::Status) => {
            let state = load_state(&config)?;
            let (_, _, _, tunnel) = state.credentials().await;
            match tunnel {
                Some(t) => println!(
                    "{} ({}), started {}s ago",
                    t.url,
                    t.provider,
                    now_secs().saturating_sub(t.started_at)
                ),
                None => {
                    println!("No tunnel is saved. Run `t3 connect` or `t3 up --connect --yes`.")
                }
            }
            Ok(())
        }
        Some(ConnectCmd::Request { cmd }) => {
            match cmd {
                Some(ConnectRequestCmd::Status) => {
                    println!("No pending hosted request (hosted T3 Connect is not used).")
                }
                Some(ConnectRequestCmd::Cancel) => println!("Nothing to cancel."),
                None => {
                    println!("Hosted T3 Connect requires the official relay and a T3 account.");
                    println!("This build provides remote access through cloudflared or T3CODE_TUNNEL_CMD.");
                }
            }
            Ok(())
        }
        Some(ConnectCmd::Login) => {
            println!("Hosted T3 Connect sign-in is not reimplemented.");
            println!(
                "Use `t3 connect` for a public tunnel, or `t3 pair --tailscale` for a tailnet URL."
            );
            Ok(())
        }
        Some(ConnectCmd::Logout) | Some(ConnectCmd::Unlink) => {
            let store = Store::open(config)?;
            let mut store = store;
            store.set_tunnel(None);
            store.save()?;
            println!("Tunnel state cleared.");
            Ok(())
        }
        Some(ConnectCmd::Link { address }) => {
            println!("Peer links require the hosted T3 relay; not available in this build.");
            if let Some(address) = address {
                println!("Requested target: {address}");
            }
            Ok(())
        }
        Some(ConnectCmd::Install) => {
            let path = crate::cloudflared::ensure(&config.base_dir).await?;
            println!("cloudflared: {}", path.display());
            Ok(())
        }
        Some(ConnectCmd::Uninstall) => {
            let path = crate::cloudflared::managed_path(&config.base_dir);
            match std::fs::remove_file(&path) {
                Ok(_) => println!("Removed {}", path.display()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    println!("No managed cloudflared at {}", path.display());
                }
                Err(e) => return Err(e.into()),
            }
            Ok(())
        }
    }
}

async fn run_pair(config: Config, args: PairArgs) -> Result<()> {
    let mut store = Store::open(config.clone())?;
    let scopes = if args.scope.is_empty() {
        vec!["*".to_string()]
    } else {
        args.scope.clone()
    };
    let environment_id = store.state.environment_id.clone();
    let (_session, token) = store.add_session("pair", scopes);
    store.save()?;
    // Prefer the active public tunnel: that is the route a phone or another
    // PC can actually reach. --tailscale always means the local tailnet URL.
    let tunnel = if args.tailscale {
        None
    } else {
        store
            .state
            .tunnel
            .clone()
            .filter(|t| !t.url.trim().is_empty())
    };
    let (scheme, host, port, public_url) = if let Some(tunnel) = &tunnel {
        (
            "https",
            crate::util::host_from_url(&tunnel.url).unwrap_or_else(|| "127.0.0.1".into()),
            443u16,
            Some(tunnel.url.trim_end_matches('/').to_string()),
        )
    } else {
        let host = if args.tailscale || config.lan || config.host == "0.0.0.0" {
            local_ip().unwrap_or_else(|| "127.0.0.1".into())
        } else {
            "127.0.0.1".into()
        };
        ("http", host, config.port, None)
    };
    let url = if port == 443 {
        format!("{scheme}://{host}/?token={token}")
    } else {
        format!("{scheme}://{host}:{port}/?token={token}")
    };
    if let Some(public) = &public_url {
        println!("Tunnel: {public}");
    }
    println!("Pairing URL:");
    println!("{url}");
    println!();
    println!("Desktop/mobile deep link:");
    println!("t3code://pair?host={host}&port={port}&token={token}&environmentId={environment_id}");
    println!();
    println!(
        "Share this URL like a password. Sessions are stored in {}.",
        config.state_path().display()
    );
    Ok(())
}

async fn run_status(config: Config, args: StatusArgs) -> Result<()> {
    let state = load_state(&config)?;
    let (env_id, env_name, token, tunnel) = state.credentials().await;
    let host = if config.host == "0.0.0.0" {
        local_ip().unwrap_or_else(|| "127.0.0.1".into())
    } else {
        config.host.clone()
    };
    let client = LocalClient::new(&config.host, config.port, &token)?;
    let live = client
        .get("/healthz")
        .ok()
        .filter(|(s, _)| *s == 200)
        .map(|(_, v)| v);
    let status = client
        .get("/api/status")
        .ok()
        .filter(|(s, _)| *s == 200)
        .map(|(_, v)| v);
    if args.json {
        let value = json!({
            "environmentId": env_id,
            "environmentName": env_name,
            "serverVersion": VERSION,
            "url": format!("http://{host}:{}/", config.port),
            "localUrl": format!("http://127.0.0.1:{}/", config.port),
            "host": config.host,
            "port": config.port,
            "lan": config.lan,
            "running": live.is_some(),
            "tunnel": tunnel,
            "health": live,
            "status": status,
            "baseDir": config.base_dir,
        });
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    println!("environment   {env_name} ({env_id})");
    println!("local         http://127.0.0.1:{}/", config.port);
    if config.lan {
        println!("lan           http://{host}:{}/", config.port);
    }
    println!("pair          t3 pair   (prints a scoped token URL)");
    match &tunnel {
        Some(t) => println!("tunnel        {} ({})", t.url, t.provider),
        None => println!("tunnel        off"),
    }
    println!(
        "server        {}",
        if live.is_some() {
            "running"
        } else {
            "not responding"
        }
    );
    if let Some(s) = status {
        if let Some(mem) = s
            .get("memory")
            .and_then(|m| m.get("rssKb"))
            .and_then(Value::as_u64)
        {
            println!("rss           {}", human_bytes(mem * 1024));
        }
        println!(
            "threads       {}",
            s.get("threads").and_then(Value::as_u64).unwrap_or(0)
        );
        println!(
            "running turns {}",
            s.get("runningTurns").and_then(Value::as_u64).unwrap_or(0)
        );
    }
    println!("base dir      {}", config.base_dir.display());
    Ok(())
}

async fn run_service(config: Config, cmd: ServiceCmd) -> Result<()> {
    match cmd {
        ServiceCmd::Install { connect, lan } => {
            if connect {
                crate::cloudflared::ensure(&config.base_dir).await?;
            }
            crate::service::install(&config, connect, lan)
        }
        ServiceCmd::Status => crate::service::status(),
        ServiceCmd::Restart => crate::service::restart(),
        ServiceCmd::Uninstall => crate::service::uninstall(),
        ServiceCmd::Protect { undo } => {
            if undo {
                println!("Service protection was not enabled; nothing to undo.");
            } else {
                println!(
                    "Service protection is unnecessary: the generated unit uses Restart=always."
                );
            }
            Ok(())
        }
    }
}

async fn run_doctor(config: Config, args: DoctorArgs) -> Result<()> {
    let mut store = Store::open(config.clone())?;
    let state_path = config.state_path();
    let size = std::fs::metadata(&state_path).map(|m| m.len()).unwrap_or(0);
    println!(
        "state        {} ({})",
        state_path.display(),
        human_bytes(size)
    );
    println!("projects     {}", store.state.projects.len());
    println!("threads      {}", store.state.threads.len());
    println!(
        "events       {}",
        store
            .state
            .threads
            .iter()
            .map(|t| t.events.len())
            .sum::<usize>()
    );
    println!("sessions     {}", store.state.sessions.len());
    println!(
        "memory       {} total",
        human_bytes(crate::util::total_memory_mb() * 1024 * 1024)
    );
    let cloudflared = crate::cloudflared::find(&config.base_dir)
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "not installed (`t3 connect install`)".into());
    println!("cloudflared  {cloudflared}");
    println!("bind         {}:{}", config.host, config.port);
    println!("providers:");
    for kind in all_harness_kinds() {
        let h = store.state.settings.harness(kind);
        let found = which(&h.command).map(|p| p.display().to_string());
        println!(
            "  {:<12} {:<6} {:<20} {}",
            kind,
            h.mode,
            h.command,
            match found {
                Some(p) => format!("found {p}"),
                None => "not on PATH".into(),
            }
        );
    }
    if args.fix {
        if args.dry_run {
            println!("dry run: would prune old events");
        } else {
            store.prune(250);
            store.save()?;
            println!("pruned old timeline events");
        }
    } else {
        println!("Run `t3 doctor --fix` to prune old timeline events.");
    }
    Ok(())
}

async fn run_update(_config: Config, args: UpdateArgs) -> Result<()> {
    let asset = format!("t3-{}-unknown-linux-musl", std::env::consts::ARCH);
    let tag = args.version.as_deref().unwrap_or("latest");
    let api = if tag == "latest" {
        "https://api.github.com/repos/Epickitrolaz/t1-73code/releases/latest".to_string()
    } else {
        format!("https://api.github.com/repos/Epickitrolaz/t1-73code/releases/tags/{tag}")
    };
    println!("Looking up {asset} ({tag})…");
    let curl = which("curl").context("curl is required for self-update")?;
    let output = std::process::Command::new(&curl)
        .args(["-fsSL", &api])
        .output()
        .context("query GitHub releases")?;
    if !output.status.success() {
        anyhow::bail!(
            "GitHub API request failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let release: Value = serde_json::from_slice(&output.stdout)?;
    let url = release
        .get("assets")
        .and_then(Value::as_array)
        .and_then(|assets| {
            assets.iter().find_map(|a| {
                if a.get("name").and_then(Value::as_str) == Some(asset.as_str()) {
                    a.get("browser_download_url").and_then(Value::as_str)
                } else {
                    None
                }
            })
        })
        .ok_or_else(|| anyhow::anyhow!("no release asset named {asset}"))?;
    let exe = std::env::current_exe()?;
    let tmp = exe.with_extension("update");
    println!("Downloading {url}");
    let status = std::process::Command::new(&curl)
        .args(["-fL", url, "-o"])
        .arg(&tmp)
        .status()?;
    if !status.success() {
        anyhow::bail!("download failed");
    }
    // Verify the asset against SHA256SUMS when that asset is published.
    if let Some((base, _)) = url.rsplit_once('/') {
        let sums_url = format!("{base}/SHA256SUMS");
        let sums_path = tmp.with_extension("sums");
        let ok = std::process::Command::new(&curl)
            .args(["-fsSL", &sums_url, "-o"])
            .arg(&sums_path)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            let sums = std::fs::read_to_string(&sums_path).unwrap_or_default();
            let expected = sums.lines().find_map(|line| {
                let mut parts = line.split_whitespace();
                let hash = parts.next()?;
                let name = parts.next()?.trim_start_matches('*');
                (name == asset).then(|| hash.to_string())
            });
            if let Some(expected) = expected {
                use sha2::{Digest, Sha256};
                let mut hasher = Sha256::new();
                hasher.update(std::fs::read(&tmp)?);
                let actual = crate::util::hex(&hasher.finalize());
                if actual != expected {
                    let _ = std::fs::remove_file(&tmp);
                    anyhow::bail!("checksum mismatch: expected {expected}, got {actual}");
                }
                println!("Checksum verified.");
            }
        }
        let _ = std::fs::remove_file(&sums_path);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
    }
    std::fs::rename(&tmp, &exe).context("replace binary")?;
    println!("Updated {}.", exe.display());
    if which("systemctl").is_some() {
        let _ = std::process::Command::new("systemctl")
            .args(["--user", "restart", "t3"])
            .status();
    }
    Ok(())
}

fn run_install() -> Result<()> {
    let exe = std::env::current_exe()?;
    let target_dir = home_dir().join(".local/bin");
    std::fs::create_dir_all(&target_dir)?;
    let target = target_dir.join("t3");
    if exe != target {
        std::fs::copy(&exe, &target).with_context(|| format!("copy to {}", target.display()))?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
    }
    println!("Installed {}", target.display());
    if let Some(path) = std::env::var_os("PATH") {
        let has = std::env::split_paths(&path).any(|p| p == target_dir);
        if !has {
            println!(
                "Add {} to PATH (for example in ~/.profile).",
                target_dir.display()
            );
        }
    }
    println!("Next: `t3 service install` to run on boot.");
    Ok(())
}

async fn run_uninstall(args: UninstallArgs) -> Result<()> {
    if !args.yes {
        println!(
            "This removes ~/.local/bin/t3 and the background service, keeping ~/.t3/userdata."
        );
    }
    let _ = crate::service::uninstall();
    let target = home_dir().join(".local/bin/t3");
    match std::fs::remove_file(&target) {
        Ok(_) => println!("Removed {}", target.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

fn client(config: &Config, state: &Arc<AppState>) -> Result<LocalClient> {
    let token = futures_block_on_token(state)?;
    LocalClient::new(&config.host, config.port, &token)
}

fn futures_block_on_token(state: &Arc<AppState>) -> Result<String> {
    // The store is behind a tokio mutex; callers are already on the runtime.
    let store = state.store.try_lock();
    match store {
        Ok(store) => Ok(store.state.auth_token.clone()),
        Err(_) => {
            let path = state.config.token_path();
            Ok(std::fs::read_to_string(path)?.trim().to_string())
        }
    }
}

async fn run_thread(config: Config, cmd: ThreadCmd) -> Result<()> {
    let state = load_state(&config)?;
    let client = client(&config, &state)?;
    match cmd {
        ThreadCmd::Start {
            prompt,
            harness,
            model,
            cwd,
            project,
            permission_mode,
            wait,
            json: as_json,
        } => {
            let prompt = prompt.context("--prompt is required")?;
            let body = json!({
                "prompt": prompt,
                "harness": harness,
                "model": model,
                "cwd": cwd,
                "projectId": project,
                "permissionMode": permission_mode,
            });
            let (status, value) = client.post("/api/threads", &body)?;
            if status >= 400 {
                anyhow::bail!(
                    "{}",
                    value
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("launch failed")
                );
            }
            let thread = value.get("thread").cloned().unwrap_or(value);
            let id = thread.get("id").and_then(Value::as_str).unwrap_or("");
            if as_json {
                println!("{}", serde_json::to_string_pretty(&thread)?);
            } else {
                println!(
                    "{}  {}",
                    id,
                    thread.get("title").and_then(Value::as_str).unwrap_or("")
                );
            }
            if wait && !id.is_empty() {
                wait_for_thread(&client, id)?;
            }
            Ok(())
        }
        ThreadCmd::List { json: as_json } => {
            let (_, value) = client.get("/api/threads")?;
            print_thread_list(&value, as_json)
        }
        ThreadCmd::Show { id, json: as_json } => {
            let (_, value) = client.get(&format!("/api/threads/{id}"))?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else {
                print_thread(&value);
            }
            Ok(())
        }
        ThreadCmd::Send { id, text, wait } => {
            let (status, value) = client.post(
                &format!("/api/threads/{id}/messages"),
                &json!({ "text": text }),
            )?;
            if status >= 400 {
                anyhow::bail!(
                    "{}",
                    value
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("send failed")
                );
            }
            println!("sent to {id}");
            if wait {
                wait_for_thread(&client, &id)?;
            }
            Ok(())
        }
        ThreadCmd::Stop { id } => {
            let (_, value) = client.post(&format!("/api/threads/{id}/stop"), &json!({}))?;
            println!("{}", serde_json::to_string_pretty(&value)?);
            Ok(())
        }
        ThreadCmd::Delete { id } => {
            let (status, value) = client.delete(&format!("/api/threads/{id}"))?;
            if status >= 400 {
                anyhow::bail!(
                    "{}",
                    value
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("delete failed")
                );
            }
            println!("{}", serde_json::to_string_pretty(&value)?);
            Ok(())
        }
    }
}

fn wait_for_thread(client: &LocalClient, id: &str) -> Result<()> {
    loop {
        std::thread::sleep(std::time::Duration::from_millis(800));
        let (_, value) = client.get(&format!("/api/threads/{id}"))?;
        let thread = value.get("thread").cloned().unwrap_or(Value::Null);
        let status = thread.get("status").and_then(Value::as_str).unwrap_or("");
        if status != "running" {
            print_thread(&json!({ "thread": thread }));
            return Ok(());
        }
    }
}

fn print_thread_list(value: &Value, as_json: bool) -> Result<()> {
    if as_json {
        println!("{}", serde_json::to_string_pretty(value)?);
        return Ok(());
    }
    let threads = value
        .get("threads")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if threads.is_empty() {
        println!("No threads.");
        return Ok(());
    }
    for t in threads {
        println!(
            "{:<22} {:<8} {:<12} {}",
            t.get("id").and_then(Value::as_str).unwrap_or(""),
            t.get("status").and_then(Value::as_str).unwrap_or(""),
            t.get("harness").and_then(Value::as_str).unwrap_or(""),
            t.get("title").and_then(Value::as_str).unwrap_or("")
        );
    }
    Ok(())
}

fn print_thread(value: &Value) {
    let thread = value
        .get("thread")
        .cloned()
        .unwrap_or_else(|| value.clone());
    println!(
        "{}  [{}]  {}",
        thread.get("title").and_then(Value::as_str).unwrap_or(""),
        thread.get("status").and_then(Value::as_str).unwrap_or(""),
        thread.get("id").and_then(Value::as_str).unwrap_or("")
    );
    println!(
        "{} · {} · {}",
        thread.get("harness").and_then(Value::as_str).unwrap_or(""),
        thread
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("default"),
        thread.get("cwd").and_then(Value::as_str).unwrap_or("")
    );
    if let Some(err) = thread.get("error").and_then(Value::as_str) {
        println!("error: {err}");
    }
    println!();
    if let Some(messages) = thread.get("messages").and_then(Value::as_array) {
        for m in messages {
            println!(
                "── {} ──",
                m.get("role").and_then(Value::as_str).unwrap_or("?")
            );
            println!("{}", m.get("text").and_then(Value::as_str).unwrap_or(""));
            println!();
        }
    }
}

async fn run_project(config: Config, cmd: ProjectCmd) -> Result<()> {
    let state = load_state(&config)?;
    let client = client(&config, &state)?;
    match cmd {
        ProjectCmd::Add { path, name } => {
            let (status, value) = client.post(
                "/api/projects",
                &json!({ "path": path.to_string_lossy(), "name": name }),
            )?;
            if status >= 400 {
                anyhow::bail!(
                    "{}",
                    value
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("add failed")
                );
            }
            println!("{}", serde_json::to_string_pretty(&value)?);
            Ok(())
        }
        ProjectCmd::List { json: as_json } => {
            let (_, value) = client.get("/api/projects")?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&value)?);
            } else if let Some(projects) = value.get("projects").and_then(Value::as_array) {
                for p in projects {
                    println!(
                        "{:<22} {}",
                        p.get("id").and_then(Value::as_str).unwrap_or(""),
                        p.get("path").and_then(Value::as_str).unwrap_or("")
                    );
                }
            }
            Ok(())
        }
    }
}

async fn run_provider(config: Config, cmd: ProviderCmd) -> Result<()> {
    let state = load_state(&config)?;
    match cmd {
        ProviderCmd::List {
            json: as_json,
            refresh,
        } => {
            let providers = state.providers(refresh).await;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&providers)?);
            } else {
                for p in providers {
                    println!(
                        "{:<12} {:<6} {:<8} {:<20} {}",
                        p.kind,
                        p.mode,
                        if p.enabled { "on" } else { "off" },
                        p.command,
                        if p.installed {
                            p.version.unwrap_or_else(|| "installed".into())
                        } else {
                            "not found".into()
                        }
                    );
                }
            }
            Ok(())
        }
        ProviderCmd::Set {
            kind,
            command,
            mode,
            args,
            enable,
            disable,
        } => {
            let mut store = state.store.lock().await;
            let entry = store
                .state
                .settings
                .harnesses
                .entry(kind.clone())
                .or_insert_with(|| {
                    let b = builtin_harness(&kind);
                    HarnessConfig {
                        kind: b.kind,
                        mode: b.mode,
                        command: b.command,
                        args: b.args,
                        enabled: b.enabled,
                    }
                });
            if let Some(command) = command {
                entry.command = command;
            }
            if let Some(mode) = mode {
                entry.mode = mode;
            }
            if !args.is_empty() {
                entry.args = args;
            }
            if enable {
                entry.enabled = true;
            }
            if disable {
                entry.enabled = false;
            }
            store.save()?;
            println!("updated provider {kind}");
            Ok(())
        }
    }
}

fn new_session(store: &mut Store, label: &str, scopes: Vec<String>) {
    let (_session, token) = store.add_session(label, scopes);
    println!("token: {token}");
}

async fn run_auth(config: Config, cmd: AuthCmd) -> Result<()> {
    let mut store = Store::open(config.clone())?;
    match cmd {
        AuthCmd::Pairing { cmd } => match cmd {
            PairingCmd::Create { label, scope } => {
                let scopes = if scope.is_empty() {
                    vec!["*".into()]
                } else {
                    scope
                };
                new_session(&mut store, &label, scopes);
                store.save()?;
                Ok(())
            }
            PairingCmd::List => {
                for s in &store.state.sessions {
                    println!("{}  {}  {}", s.id, s.label, s.scopes.join(","));
                }
                Ok(())
            }
            PairingCmd::Revoke { id } => {
                store.state.sessions.retain(|s| s.id != id);
                store.save()?;
                println!("revoked {id}");
                Ok(())
            }
        },
        AuthCmd::Session { cmd } => match cmd {
            SessionCmd::List => {
                for s in &store.state.sessions {
                    println!(
                        "{}  {:<20} last used {}s ago",
                        s.id,
                        s.label,
                        now_secs().saturating_sub(s.last_used)
                    );
                }
                Ok(())
            }
            SessionCmd::Revoke { id } => {
                store.state.sessions.retain(|s| s.id != id);
                store.save()?;
                println!("revoked {id}");
                Ok(())
            }
            SessionCmd::Issue { label, scope } => {
                let scopes = if scope.is_empty() {
                    vec!["*".into()]
                } else {
                    scope
                };
                new_session(&mut store, &label, scopes);
                store.save()?;
                Ok(())
            }
        },
        AuthCmd::ConnectDevice { cmd } => {
            match cmd {
                Some(ConnectDeviceCmd::List) => {
                    println!("No hosted T3 Connect devices (not used by this build).")
                }
                Some(ConnectDeviceCmd::Approve { code }) => {
                    println!("Cannot approve {code}: hosted T3 Connect is not used.")
                }
                Some(ConnectDeviceCmd::Revoke { code }) => {
                    println!("Cannot revoke {code}: hosted T3 Connect is not used.")
                }
                None => println!("Hosted T3 Connect device approval is not reimplemented."),
            }
            Ok(())
        }
    }
}

async fn run_environment(config: Config, cmd: EnvCmd) -> Result<()> {
    let state = load_state(&config)?;
    match cmd {
        EnvCmd::Name { name, reset } => {
            let name = if reset { None } else { name };
            state.set_environment_name(name).await;
            let (_, env_name, _, _) = state.credentials().await;
            println!("environment name: {env_name}");
            Ok(())
        }
        EnvCmd::Link { address, .. } => {
            println!(
                "Peer environment links require the hosted T3 relay and are not reimplemented."
            );
            if let Some(address) = address {
                println!("Requested target: {address}");
            }
            Ok(())
        }
    }
}

#[allow(dead_code)]
fn random_label() -> String {
    format!("session-{}", random_hex(3))
}
