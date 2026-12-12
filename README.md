<img src="assets/icon.svg" width="64" height="64" alt="">

# t1.73code

[![ci](https://github.com/Epickitrolaz/t1-73code/actions/workflows/ci.yml/badge.svg)](https://github.com/Epickitrolaz/t1-73code/actions/workflows/ci.yml)
[![release](https://img.shields.io/github/v/release/Epickitrolaz/t1-73code)](https://github.com/Epickitrolaz/t1-73code/releases)

An unofficial, from-scratch **Rust reimplementation of the T3 Code environment server**, designed to fit a **Raspberry Pi Zero 2 W** (512 MiB RAM, ~250 MiB taken by the OS).

It keeps the important parts of T3 Code — the `t3` CLI, pairing/remote access, a threaded agent control plane, the HTTP/WebSocket API, an MCP endpoint, and connections to Codex, Claude Code, Google Antigravity, Pi, and any ACP agent — and throws away the parts a 100 MiB budget cannot afford (SQLite, Effect RPC schema codegen, Electron, headless Chromium, the hosted relay).

> This project is **not affiliated with or endorsed by T3 Tools, Inc.** “T3 Code” is their trademark. This is an independent, unofficial Rust implementation. The upstream project is MIT licensed at [pingdotgg/t3code](https://github.com/pingdotgg/t3code).

---

## Memory budget

| Component | Budget | Measured / design |
| --- | ---: | --- |
| Raspberry Pi OS + base services | ~250 MiB | outside our control |
| One agent harness (Node) | ~150 MiB | left to the harness; heap capped |
| **t1.73code server** | **≤ 100 MiB** | **~2.5 MiB RSS idle** (measured, musl static build) |
| cloudflared (only with `--connect`) | ~25 MiB | downloaded and pinned automatically |
| Headroom / page cache | remainder | |

Design choices that keep the server small:

* **One static binary.** No Node, no Bun, no JIT, no V8.
* **No database.** State is a single JSON file (`userdata/state.json`), written atomically.
* **No background daemons per provider.** Codex and Claude run as one-shot `print`-mode processes that exit between turns. Pi exits after each RPC turn. Only Antigravity/other ACP agents are long-lived, and only while a turn runs.
* **Small runtime.** One tokio worker thread on <900 MiB hosts, 192 KiB stacks, four blocking threads.
* **Hard ceilings.** The systemd unit caps the whole service cgroup (server + one harness) at `MemoryHigh=320M` / `MemoryMax=450M`, while the server process itself measured **2.5 MiB RSS** idle on the release build. Node CLIs get `NODE_OPTIONS=--max-old-space-size=64`, and `childMemoryLimitMb` optionally applies `RLIMIT_AS` to non-Node agents.
* **LAN-first by default.** The server binds `0.0.0.0:7844` out of the box (`--host 127.0.0.1` restricts it) and every request needs a pairing token.
* **One concurrent turn by default.** A second turn is rejected instead of swapping the Pi to death.
* **Streaming, not buffering.** Output is forwarded over WebSocket as it arrives; only the final assistant message and a bounded event tail are persisted.

---

## What works

| Area | Status |
| --- | --- |
| `t3` CLI (`serve`, `start`, `up`, `connect`, `status`, `pair`, `service`, `doctor`, `update`, `install`, `uninstall`, `thread`, `project`, `provider`, `auth`, `environment`, `version`, `tunnel`) | ✅ |
| HTTP JSON API (`/api/*`) | ✅ |
| WebSocket JSON-RPC (`/ws`) with live event stream | ✅ |
| MCP Streamable HTTP (`/mcp`) with T3-style tools | ✅ |
| Environment discovery (`/.well-known/t3/environment`) | ✅ |
| Pairing tokens, scoped sessions, bearer auth | ✅ |
| LAN access + `t3 pair` / `t3code://` deep link | ✅ |
| Public remote access without port forwarding | ✅ via **cloudflared** (auto-installed, pinned, SHA-256 verified) or `T3CODE_TUNNEL_CMD` |
| Codex harness (native, no daemon) | ✅ |
| Claude Code harness (native, one-shot, resumable) | ✅ |
| Pi harness (`pi --mode rpc`) | ✅ |
| Antigravity harness (`agy acp`, ACP client) | ✅ |
| Generic ACP agent (`acp` provider) | ✅ |
| `t3 acp-bridge` for an official T3 Code host / T3 Connect | ✅ |
| ACP `initialize` / `session/new` / `session/load` / `session/prompt` / `session/cancel` / `session/update` / `session/request_permission` / `fs/*` | ✅ |
| Stop / cancel a running turn (whole process group) | ✅ |
| systemd user service with memory cap | ✅ |
| Self-update from GitHub Releases | ✅ |

## What is intentionally missing

This is a focused reimplementation, not a byte-for-byte port:

* **The hosted T3 Connect relay.** Remote access uses a Cloudflare quick tunnel (or any command that prints a URL). `t3 connect --for …`, device approval, and peer links are explained but not emulated.
* **Official-client wire compatibility.** The upstream app protocol is Effect RPC with generated schemas. This server exposes a JSON-RPC envelope that accepts both `{method, params}` and `{tag, payload}` requests, plus the same method names where practical, but it is **not** guaranteed to drive the official iOS/Android/desktop clients yet.
* Worktrees, diffs, PR creation, terminal tabs, browser/preview, workflows, guest links, subagents, checkpoints, usage-limit UIs, and provider OAuth flows.
* Per-request approval UI. Tool calls are auto-approved (see [Security](#security)).

---

## Install (prebuilt)

The Pi Zero 2 W never compiles anything. Release binaries are static musl builds for **aarch64** and **x86_64**.

```sh
curl -fsSL https://github.com/Epickitrolaz/t1-73code/releases/latest/download/install.sh | sh
```

With a systemd service:

```sh
curl -fsSL https://github.com/Epickitrolaz/t1-73code/releases/latest/download/install.sh \
  | sh -s -- --service --lan
```

Manual download:

| Platform | Asset |
| --- | --- |
| Raspberry Pi Zero 2 W / any ARM64 Linux | `t3-aarch64-unknown-linux-musl` |
| x86_64 Linux | `t3-x86_64-unknown-linux-musl` |
| Checksums | `SHA256SUMS` |

```sh
# on the Pi
curl -fL -o t3 https://github.com/Epickitrolaz/t1-73code/releases/latest/download/t3-aarch64-unknown-linux-musl
chmod +x t3 && sudo install -m755 t3 /usr/local/bin/t3
```

### Install an agent on the host

The server only *drives* agents; they must be installed and signed in on the Pi:

```sh
# pick one or more
codex login                 # OpenAI Codex CLI
claude auth login           # Claude Code
pi                          # then /login
agy                         # Google Antigravity, then sign in
```

Then verify what the server can see:

```sh
t3 provider list            # cheap `which` detection
t3 provider list --refresh  # also runs --version (starts each CLI once)
```

Node-based harnesses need Node 22+ on PATH. On a 512 MiB host, use zram or a small swap file (see [Pi tuning](#raspberry-pi-zero-2-w-tuning)).

---

## Quick start

```sh
# 1. run in the foreground, open the browser UI
t3

# 2. or run headless and print a pairing URL (binds 0.0.0.0:7844 by default)
t3 serve
t3 pair

# 3. run on boot
t3 service install --connect   # --connect adds a public tunnel

# 4. drive it from the host
t3 thread start --prompt "fix the failing test" --harness codex --cwd ~/code/app
t3 thread list
t3 thread show <thread-id>
t3 thread send <thread-id> "also update the changelog"
t3 thread stop <thread-id>
```

The browser UI at `/?token=…` is a single static HTML document served from the binary. It lists providers, launches threads, streams messages/tool events, and supports stop/delete.

---

## Using the official T3 Code app / T3 Connect

T3 Connect is **not a generic tunnel**. It is a hosted relay plus the official
server protocol (Effect RPC, DPoP-bound sessions, and the full T3 contracts).
A third-party server cannot simply register itself in your T3 account, and the
official server is far too large for a Pi Zero 2 W (it measured ~545 MB RSS in
this development environment).

The workable architecture is:

```
phone / PC ──T3 Connect──▶ official T3 Code host (PC or VPS)
                                   │  spawns ACP over SSH
                                   ▼
                         Pi: t3 acp-bridge (~3 MiB)
                                   │
                                   ├─ codex exec  ─┐
                                   ├─ claude -p    │ one-shot, exits per turn
                                   ├─ pi --mode rpc│
                                   └─ agy acp     ─┘
```

The official host owns T3 Connect, projects, worktrees, diffs, notifications
and mobile access. The Pi only runs the bridge and the agent CLI for the
duration of a turn.

### Setup

1. On the Pi, install and sign in to the agent(s), then install `t3`:

   ```sh
   t3 provider list
   ```

2. Make sure the T3 host can SSH to the Pi non-interactively (key auth):

   ```sh
   ssh pi@raspberrypi.local /home/pi/.local/bin/t3 --version
   ```

3. In the official T3 Code app on the host:
   **Settings → Providers → Add provider → Show more → Local ACP command**

   - Executable: `ssh`
   - Arguments (one per row, no shell expansion):

     ```text
     pi@raspberrypi.local
     /home/pi/.local/bin/t3
     acp-bridge
     --harness
     codex
     --cwd
     /home/pi/code
     ```

   - Display name: `Pi (Codex)`

   Repeat with `--harness claude`, `--harness pi`, or `--harness antigravity`
   for other providers. Optional: `--model <id>` and
   `--permission-mode supervised|auto-accept-edits|auto|full-access`.

4. Turn on T3 Connect on that host as usual, then open the host from your PC,
   phone, or `app.t3.codes`. Threads using the `Pi (Codex)` provider run the
   agent on the Pi.

The bridge loads the Pi's `~/.t3/userdata/state.json`, so binaries configured
with `t3 provider set codex --command …` are honoured. It also reads the usual
`T3_CODEX_BIN`, `T3_CLAUDE_BIN`, `T3_PI_BIN`, and `T3_AGY_BIN` overrides.

### Trade-offs

- The **official host must stay online** for T3 Connect to work; the Pi can
  sleep only if you stop using it.
- The host's project/worktree/diff/PR views operate on the **host**. The agent
  edits `--cwd` on the Pi. If you want the official diff view to show those
  edits, mount the Pi directory on the host (SSHFS), keep the repo in sync, or
  use the Pi's own web UI for agent control.
- The bridge is a standard ACP agent, so it also works from any other ACP
  client, not just T3 Code.
- Provider session ids are kept in memory for the life of the bridge process;
  if the host restarts the ACP process, the next turn starts a fresh native
  provider session (the chat transcript is still on the T3 host).

If you do not need the official app, the standalone `t3 serve` + Pair URL or
Tailscale route remains the simplest Pi-only setup.

## Providers, launched the memory-light way

Each provider has a `mode`:

* `native` — spawn a one-shot process per turn. It exits when the turn ends.
* `acp` — speak the [Agent Client Protocol](https://agentclientprotocol.com) over stdio.

| Provider | Default launch | Why it is light |
| --- | --- | --- |
| **Codex** | `codex exec --json --skip-git-repo-check -C <cwd> [-m model] [sandbox] [resume <id>] <prompt>` | No `codex app-server` daemon. The process exits after every turn; the thread id is stored for `exec resume`. |
| **Claude Code** | `claude -p --output-format stream-json --verbose [--model …] [--resume <id>] <prompt>` | Print mode, not a resident SDK server. Resume by `session_id`. |
| **Pi** | `pi --mode rpc [--session <path>]` | JSON-RPC stdio, one process per turn, native session file resumed next turn. |
| **Antigravity** | `agy acp` | Google’s official ACP front end; only alive during a turn. |
| **Any ACP agent** | `T3_ACP_COMMAND="my-agent --acp"` or `t3 provider set acp --command …` | Strict ACP client, no vendor special cases. |

Configure a binary path or launch args without editing JSON:

```sh
t3 provider set codex --command /usr/local/bin/codex
t3 provider set antigravity --command agy --mode acp
t3 provider set acp --command my-agent --args=--acp --enable
```

Environment overrides: `T3_CODEX_BIN`, `T3_CLAUDE_BIN`, `T3_AGY_BIN`, `T3_PI_BIN`, `T3_ACP_COMMAND`.

When the server runs as root, Claude Code is launched with `IS_SANDBOX=1` so its own bypass flag is accepted; prefer a dedicated non-root service user in production. The adapters were exercised against real Codex CLI, Claude Code 2.1.346, Antigravity 1.5.29 (`agy acp`), and Pi’s `--mode rpc` session format, in addition to protocol mocks in `tests/smoke.sh`.

### Permission modes

`supervised`, `auto-accept-edits`, `auto`, `full-access` map to each CLI’s native flags. The default is `full-access` so unattended turns do not block. Override per thread with `--permission-mode`.

---

## Remote access

### LAN / Tailscale

```sh
t3 serve                # binds 0.0.0.0:7844 by default
t3 pair                 # prints http://<lan-ip>:7844/?token=… and t3code://pair?…
```

Use `t3 serve --host 127.0.0.1` if you want loopback only. `--lan` is still accepted for compatibility but is no longer required.

Pairing tokens are scoped sessions stored in `state.json`; revoke them with `t3 auth session revoke <id>`.

### Public tunnel (no port forwarding)

```sh
t3 connect              # installs cloudflared if needed, then opens a quick tunnel
t3 connect install      # only install/verify the managed binary
t3 up --connect --yes   # background service + tunnel
t3 status               # prints the saved public URL
```

`t3 connect` prints the public Pair URL plus a `t3code://pair?...` deep link that uses the tunnel hostname. Open the Pair URL in any browser, or the deep link in the desktop/mobile app. `t3 pair` automatically prefers the active tunnel over the LAN address.

It downloads Cloudflare’s official static binary into `<base-dir>/tools/cloudflared`, verifies the pinned SHA-256, and reuses it. The download is ~38–40 MB on disk and uses roughly 25 MB RSS while the tunnel is open. Override with `T3_CLOUDFLARED_BIN` or `T3_CLOUDFLARED_URL` (+ `T3_CLOUDFLARED_SHA256`). Alternatively, any program that prints an `https://` URL works:

```sh
T3CODE_TUNNEL_CMD='ssh -R 80:localhost:7844 serveo.net' t3 connect
```

> The T3 Connect relay itself is a hosted service with Clerk identity, DPoP-bound bootstrap credentials, and Cloudflare tunnel allocations. It is not reimplemented here.

---

## API

All `/api`, `/ws`, and `/mcp` routes require the token:

```
Authorization: Bearer <token>
# or ?token=<token> for WebSocket / browser bootstrap
```

Discovery is public:

```sh
curl http://127.0.0.1:7844/.well-known/t3/environment
```

### REST

| Method | Route | Purpose |
| --- | --- | --- |
| GET | `/healthz` | liveness, version, environment id |
| GET | `/api/status` | threads, running turns, RSS, tunnel |
| GET | `/api/config` | descriptor, settings, providers |
| GET/POST | `/api/providers` | list / configure a harness |
| GET/POST | `/api/projects` | list / register a folder |
| GET/POST | `/api/threads` | list / launch |
| GET/DELETE | `/api/threads/:id` | read / delete |
| POST | `/api/threads/:id/messages` | send `{ "text": "…" }` |
| POST | `/api/threads/:id/stop` | cancel the running turn |

```sh
TOKEN=$(cat ~/.t3/userdata/token)
curl -s -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  -d '{"harness":"codex","prompt":"explain this repo","cwd":"~/code/app"}' \
  http://127.0.0.1:7844/api/threads
```

### WebSocket JSON-RPC

```jsonc
// → server
{"jsonrpc":"2.0","id":1,"method":"thread.launch","params":{"prompt":"…","harness":"claude"}}

// ← readiness, then responses and live events
{"type":"ready","orchestrationProtocolVersion":2,"descriptor":{…}}
{"jsonrpc":"2.0","id":1,"result":{"thread":{…}}}
{"type":"event","event":{"seq":12,"threadId":"thr_…","kind":"message.delta","data":{"text":"Hi"}}}
```

Methods: `server.getConfig`, `server.status`, `environment.descriptor`, `environment.name`, `project.list`, `project.add`, `thread.list`, `thread.read`, `thread.launch`, `thread.send`, `thread.stop`, `thread.delete`, `provider.list`, `provider.set`, plus the upstream-shaped `orchestration.launchThread` and `orchestration.dispatchCommand` (`message.dispatch`, `thread.stop`, `thread.archive`).

Event kinds: `thread.created`, `turn.started`, `message.delta`, `message.thinking`, `tool`, `session`, `usage`, `notice`, `error`, `turn.completed`, `turn.cancelled`, `turn.failed`.

### MCP

`POST /mcp` with `Authorization: Bearer <token>` speaks stateless Streamable HTTP:

```sh
curl -s -H "Authorization: Bearer $TOKEN" -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' http://127.0.0.1:7844/mcp
```

Tools: `t3_server_status`, `t3_project_list`, `t3_project_add`, `t3_thread_list`, `t3_thread_read`, `t3_thread_launch`, `t3_thread_send`, `t3_thread_stop`, `t3_pending_request_list`.

Full details: [docs/PROTOCOL.md](docs/PROTOCOL.md).

---

## CLI reference

```
t3 [path]                       start + open the web app
t3 serve [--lan] [--connect]    foreground server
t3 up [--connect] [--lan] [--yes]  install the background service
t3 connect [status|install|uninstall|logout]  public tunnel
t3 status [--json]              routes, tunnel, live RSS
t3 pair [--scope …]             one-time pairing URL
t3 service install|status|restart|uninstall|protect
t3 doctor [--fix]               state size, providers, prune events
t3 update [version]             download a release asset
t3 install | uninstall          launcher management
t3 thread start|list|show|send|stop|delete
t3 project add|list
t3 provider list|set
t3 auth pairing|session
t3 environment name|link
t3 acp-bridge [--harness …] [--cwd …]   ACP agent for an official T3 host
t3 version
```

Global flags: `--base-dir <dir>` (default `~/.t3`, env `T3_HOME`), `--host`, `--port` (default `7844`, env `T3_PORT`).

---

## Raspberry Pi Zero 2 W tuning

1. **64-bit OS.** Use Raspberry Pi OS Lite (64-bit) or Alpine/arm64. The release is `aarch64` musl and also runs on glibc distros.
2. **zram instead of SD swap.** `sudo apt install zram-tools` (or `systemd-zram-generator`) with 256 MiB. SD-card swap destroys latency and the card.
3. **Use one harness at a time.** `maxConcurrentTurns` defaults to `1`; leave it there on 512 MiB.
4. **Cap the Node heap.** Default `nodeHeapMb: 64`. Raise to 96 only if a provider fails with heap OOM; lower it to 48 for the tightest budget.
5. **Optional hard per-child cap.** Set `T3_LIMIT_CHILD_MB` / `childMemoryLimitMb` to e.g. `160` to apply `RLIMIT_AS` to harness processes.
6. **Keep state small.** `t3 doctor --fix` prunes the per-thread event tail (default 250 events).
7. **Don’t run as root** if you can avoid it; create a service user and `loginctl enable-linger`.

The systemd unit generated by `t3 service install` sets `MemoryHigh=320M`, `MemoryMax=450M` (override with `T3_SERVICE_MEMORY_HIGH` / `T3_SERVICE_MEMORY_MAX`), `OOMPolicy=continue`, `Nice=5`, and `Restart=always`. The cap covers the server **and** its harness child; the server’s own RSS is reported by `t3 status`.

---

## Build from source

```sh
cargo build --release                 # native
./target/release/t3 --help
```

Static cross-builds (same images used by CI):

```sh
docker run --rm -v "$PWD":/home/rust/src -w /home/rust/src \
  messense/rust-musl-cross:aarch64-musl \
  cargo build --release --target aarch64-unknown-linux-musl

docker run --rm -v "$PWD":/home/rust/src -w /home/rust/src \
  messense/rust-musl-cross:x86_64-musl \
  cargo build --release --target x86_64-unknown-linux-musl
```

Local release build (same images as CI):

```sh
./scripts/build-release.sh
```

CI and releases:

* `.github/workflows/ci.yml` runs on every push to `main` and every PR: `cargo fmt --check`, `cargo clippy -D warnings`, unit tests, the end-to-end smoke test, and static musl builds for both targets.
* `.github/workflows/release.yml` runs on a `v*` tag (or manual dispatch): re-runs the checks, verifies the tag matches `Cargo.toml`, builds both static binaries, writes `SHA256SUMS`, and publishes the GitHub release with `install.sh`.

To cut a release:

```sh
# bump version in Cargo.toml, commit, then
git tag v0.1.1
git push origin v0.1.1
```

Project layout:

```
src/main.rs          runtime + entry point
src/cli.rs           clap commands
src/config.rs        paths + JSON state store
src/app.rs           orchestration, threads, event bus
src/harness/         native + ACP adapters
src/server/          axum HTTP, WebSocket JSON-RPC, MCP, dashboard
src/cloudflared.rs   pinned cloudflared download + checksum
src/acp_server.rs    ACP server bridge for official T3 hosts
src/tunnel.rs        cloudflared / custom tunnel
src/service.rs       systemd user unit
install.sh           no-compile installer for the Pi
```

---

## Security

* The token in `userdata/token` is a bearer secret; the file is mode 0600. Treat pairing URLs like passwords.
* Pairing creates a **separate** scoped session token; revoke it with `t3 auth session revoke`.
* The server has full access to the service user’s filesystem. Run it as a dedicated user, not root.
* `full-access` auto-approves tool calls, exactly like Codex’s bypass flag. Use `supervised` when a harness supports it and you can watch the turn.
* The server listens on all interfaces by default. Every route except discovery/health requires the bearer token, but treat LAN access as a security boundary; use `--host 127.0.0.1` or a firewall when you do not need remote access.
* A public tunnel exposes the server to the internet; the bearer token is the only gate. Prefer Tailscale or LAN when possible.
* Report security issues privately rather than opening a public issue.

---

## License

MIT. See [LICENSE](LICENSE).

T3 Code is a trademark of T3 Tools, Inc. This repository is an independent, unofficial reimplementation and is not affiliated with, endorsed by, or sponsored by T3 Tools, Inc.
