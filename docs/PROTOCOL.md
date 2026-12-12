# Protocol reference

The server exposes three surfaces on one port (default `7844`):

1. **HTTP JSON API** — `/api/*` for scripts and the built-in dashboard.
2. **WebSocket JSON-RPC** — `/ws` for live threads and event streaming.
3. **MCP Streamable HTTP** — `/mcp` for outside agents.

Discovery is public; everything else requires a bearer token. The server binds `0.0.0.0:7844` by default (`--host 127.0.0.1` for loopback).

```
Authorization: Bearer <token>
```

or, for WebSocket and browser bootstrap only:

```
/ws?token=<token>
/?token=<token>
```

Tokens live in `<base-dir>/userdata/token` (mode 0600). `t3 pair` mints a
separate scoped session token and prints a pairing URL plus a `t3code://pair`
deep link.

---

## 1. Discovery

`GET /.well-known/t3/environment`

```json
{
  "environmentId": "env_7541728e560d9108c99d660f",
  "environmentName": "pi-zero",
  "serverName": "t1.73code",
  "serverVersion": "0.1.0",
  "orchestrationProtocolVersion": 2,
  "capabilities": {
    "ws": true,
    "mcp": true,
    "worktrees": false,
    "tunnels": true,
    "providers": ["codex", "claude", "antigravity", "pi", "acp"]
  },
  "lan": true,
  "tunnel": null
}
```

`GET /healthz` is unauthenticated and returns liveness plus the environment id.

---

## 2. HTTP JSON API

| Method | Route | Body / notes |
| --- | --- | --- |
| GET | `/api/status` | server status, RSS, running turns, tunnel |
| GET | `/api/config` | descriptor + settings + provider snapshot |
| GET | `/api/providers` | detected hosts and versions |
| POST | `/api/providers` | `{kind, command?, mode?, args?, enabled?}` |
| POST | `/api/environment/name` | `{name}` or `{}` to reset |
| GET | `/api/projects` | `{"projects":[…]}` |
| POST | `/api/projects` | `{path, name?}` |
| GET | `/api/threads` | light thread list |
| POST | `/api/threads` | launch (see below) |
| GET | `/api/threads/:id` | full thread + messages + events |
| DELETE | `/api/threads/:id` | delete |
| POST | `/api/threads/:id/messages` | `{text}` |
| POST | `/api/threads/:id/stop` | cancel the running turn |

### Launch body

```json
{
  "prompt": "fix the failing test",
  "harness": "codex",
  "model": "gpt-5.1-codex",
  "projectId": "prj_…",
  "cwd": "/home/pi/code/app",
  "title": "Fix test",
  "permissionMode": "full-access"
}
```

`harness` is one of `codex`, `claude`, `antigravity`, `pi`, `acp`. Omitting it
uses `settings.defaultHarness` (default `codex`). `cwd` overrides `projectId`.
`workspaceStrategy` is accepted and ignored (worktrees are not implemented).

Launch returns immediately with `status: "running"`; follow the thread over
WebSocket, by polling `GET /api/threads/:id`, or with `t3 thread show`.

### Errors

```json
{ "error": "request_failed", "message": "provider `codex` has no executable configured" }
```

---

## 3. WebSocket JSON-RPC

Connect to `GET /ws?token=<token>`. The first frame is:

```json
{
  "type": "ready",
  "serverVersion": "0.1.0",
  "orchestrationProtocolVersion": 2,
  "descriptor": { … }
}
```

Requests may use a standard JSON-RPC envelope:

```json
{ "jsonrpc": "2.0", "id": 1, "method": "thread.launch", "params": { … } }
```

or an Effect-style envelope, which is accepted at the transport level:

```json
{ "id": 1, "tag": "thread.launch", "payload": { … } }
```

Responses always use JSON-RPC:

```json
{ "jsonrpc": "2.0", "id": 1, "result": { … } }
{ "jsonrpc": "2.0", "id": 1, "error": { "code": -32000, "message": "…" } }
```

Events are pushed as:

```json
{ "type": "event", "event": { "seq": 12, "threadId": "thr_…", "kind": "message.delta", "data": { "text": "Hi" }, "createdAt": 1797070484 } }
```

### Methods

| Method | Params | Result |
| --- | --- | --- |
| `ping` | `{}` | `{pong, time}` |
| `server.getConfig` / `config.get` | `{}` | descriptor, settings, providers |
| `server.status` / `environment.status` | `{}` | status |
| `environment.descriptor` | `{}` | descriptor |
| `environment.name` | `{name?}` | descriptor |
| `project.list` | `{}` | `{projects}` |
| `project.add` | `{path, name?}` | `{project}` |
| `thread.list` | `{projectId?}` | `{threads}` (light) |
| `thread.read` | `{threadId}` | `{thread}` (full) |
| `thread.launch` / `orchestration.launchThread` | launch body | `{thread}` |
| `thread.send` / `message.send` | `{threadId, text}` | `{thread}` |
| `thread.stop` / `turn.stop` | `{threadId}` | `{stopped}` |
| `thread.delete` / `thread.archive` | `{threadId}` | `{removed}` |
| `provider.list` | `{refresh?}` | `{providers}` |
| `provider.set` | `{kind, command?, mode?, args?, enabled?}` | `{ok}` |
| `orchestration.dispatchCommand` | `{type, …}` | varies |

`orchestration.dispatchCommand` accepts these `type` values:

* `message.dispatch` / `thread.send` — `{threadId, text}`
* `thread.stop` / `turn.stop` — `{threadId}`
* `thread.archive` — `{threadId}`
* `thread.launch` — `{input}` or a flat launch body

### Event kinds

`thread.created`, `turn.started`, `message.delta`, `message.thinking`, `tool`,
`session`, `usage`, `notice`, `error`, `turn.completed`, `turn.cancelled`,
`turn.failed`, `turn.stopping`, `message.user`.

`message.delta` and `message.thinking` are live only. `tool`, `usage`,
`notice`, and `error` are also persisted in the thread’s bounded event tail
(250 events by default; `t3 doctor --fix` prunes).

The server sends WebSocket pings every 30 seconds and drops dead peers.

---

## 4. MCP

`POST /mcp` with `Authorization: Bearer <token>` and a single JSON-RPC message.
This is stateless Streamable HTTP: one request per POST, JSON response. Batch
arrays are accepted. Notifications (no `id`) return `202 Accepted`.

`initialize` echoes the requested `protocolVersion` (default `2025-06-18`) and
advertises the `tools` capability.

### Tools

| Tool | Arguments |
| --- | --- |
| `t3_server_status` | `{}` |
| `t3_project_list` | `{}` |
| `t3_project_add` | `{path, name?}` |
| `t3_thread_list` | `{projectId?}` |
| `t3_thread_read` | `{threadId}` |
| `t3_thread_launch` | `{prompt, harness?, model?, projectId?, cwd?, title?, permissionMode?}` |
| `t3_thread_send` | `{threadId, text}` |
| `t3_thread_stop` | `{threadId}` |
| `t3_pending_request_list` | `{}` — always empty; tools are auto-approved |

Tool results use the standard MCP shape:

```json
{
  "content": [{ "type": "text", "text": "{\"thread\":{…}}" }],
  "isError": false
}
```

Errors are returned as `isError: true` with a human-readable message, so an
outside agent can recover without a failed JSON-RPC request.

---

## 5. ACP client

The `acp` and `antigravity` providers speak the
[Agent Client Protocol](https://agentclientprotocol.com) over the agent’s stdio.

Implemented client methods:

* `initialize` (protocol version from `T3_ACP_PROTOCOL`, default `1`)
* `session/new`, `session/load`, `session/prompt`, `session/cancel`
* `session/update` notifications: `agent_message_chunk`, `agent_thought_chunk`,
  `tool_call`, `tool_call_update`, `plan`, `usage_update`
* `session/request_permission` — answers with the first `allow_once` option;
  returns `cancelled` when the turn is stopping
* `fs/read_text_file`, `fs/write_text_file`
* `terminal/*` is not advertised (`clientCapabilities.terminal = false`), so a
  conforming agent does not call it

If an agent needs an editor callback this client does not advertise, it should
degrade to its own terminal/filesystem tools rather than hanging. Unsupported
client methods return JSON-RPC `-32601`.

Antigravity is launched as `agy acp`. Configure a different binary or extra
arguments with `t3 provider set antigravity --command … --args=…`.

---

## 6. State

`<base-dir>/userdata/state.json` contains:

* environment id and name
* root token (mode-0600 file; also duplicated in `userdata/token`)
* sessions (hashed tokens, scopes, labels)
* projects
* threads with messages and a bounded event tail
* settings (default harness, permission mode, concurrency, heap cap, provider
  configurations)
* the last saved tunnel URL

Writes are atomic (`write-temp` + `rename`). There is no migration engine; the
schema is plain `serde` and unknown fields are ignored.
