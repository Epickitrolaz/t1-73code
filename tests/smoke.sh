#!/bin/sh
# End-to-end smoke test. No real agent is needed: a tiny mock harness emits the
# same JSONL shape as Codex, so this runs anywhere.
#
#   ./tests/smoke.sh [path-to-t3]
set -eu

BIN="${1:-./target/debug/t3}"
PORT="${T3_TEST_PORT:-17844}"
TMP="$(mktemp -d)"
LOG="$TMP/server.log"
PID=""

cleanup() {
  [ -n "$PID" ] && kill "$PID" 2>/dev/null || true
  rm -rf "$TMP"
}
trap cleanup EXIT INT TERM

cat >"$TMP/mock-codex" <<'EOF'
#!/bin/sh
echo '{"type":"thread.started","thread_id":"smoke-session"}'
echo '{"type":"item.completed","item":{"type":"agent_message","text":"smoke ok"}}'
echo '{"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}}'
EOF
chmod +x "$TMP/mock-codex"

"$BIN" serve --base-dir "$TMP" --port "$PORT" >"$LOG" 2>&1 &
PID=$!

i=0
while [ $i -lt 50 ]; do
  if curl -fsS "http://127.0.0.1:$PORT/healthz" >/dev/null 2>&1; then break; fi
  i=$((i + 1))
  sleep 0.1
done
curl -fsS "http://127.0.0.1:$PORT/healthz" >/dev/null

TOKEN="$(cat "$TMP/userdata/token")"
auth="Authorization: Bearer $TOKEN"

# Discovery is public.
curl -fsS "http://127.0.0.1:$PORT/.well-known/t3/environment" | grep -q 'orchestrationProtocolVersion'

# Unauthenticated API requests are rejected.
code="$(curl -s -o /dev/null -w '%{http_code}' "http://127.0.0.1:$PORT/api/status")"
[ "$code" = "401" ] || { echo "expected 401, got $code" >&2; exit 1; }

# Point codex at the mock and launch a turn.
curl -fsS -X POST -H "$auth" -H 'content-type: application/json' \
  -d "{\"kind\":\"codex\",\"command\":\"$TMP/mock-codex\"}" \
  "http://127.0.0.1:$PORT/api/providers" >/dev/null

curl -fsS -X POST -H "$auth" -H 'content-type: application/json' \
  -d '{"harness":"codex","prompt":"say hi","cwd":"/tmp"}' \
  "http://127.0.0.1:$PORT/api/threads" >"$TMP/launch.json"

THREAD="$(sed -n 's/.*"id":"\(thr_[a-f0-9]*\)".*/\1/p' "$TMP/launch.json" | head -n1)"
[ -n "$THREAD" ] || { echo "no thread id in $TMP/launch.json" >&2; cat "$TMP/launch.json" >&2; exit 1; }

i=0
while [ $i -lt 80 ]; do
  curl -fsS -H "$auth" "http://127.0.0.1:$PORT/api/threads/$THREAD" >"$TMP/thread.json" || true
  if grep -q 'smoke ok' "$TMP/thread.json"; then break; fi
  i=$((i + 1))
  sleep 0.1
done
grep -q 'smoke ok' "$TMP/thread.json" || { echo "agent output missing" >&2; cat "$TMP/thread.json" >&2; exit 1; }
grep -q '"status":"idle"' "$TMP/thread.json" || { echo "thread did not settle" >&2; cat "$TMP/thread.json" >&2; exit 1; }
grep -q 'smoke-session' "$TMP/thread.json" || { echo "provider session not captured" >&2; exit 1; }

# MCP round trip.
curl -fsS -X POST -H "$auth" -H 'content-type: application/json' \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}' \
  "http://127.0.0.1:$PORT/mcp" | grep -q 't3_thread_launch'

# CLI can read the same state.
"$BIN" status --base-dir "$TMP" --port "$PORT" | grep -q 'server        running'

echo "smoke test passed"
