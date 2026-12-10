#!/usr/bin/env sh
# Real macOS Codex CLI JSONL adapter for agent-kernel.
# Resolves Codex from CODEX_BIN -> PATH -> /Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex.
# Uses `--ignore-user-config --skip-git-repo-check -c 'approval_policy="never"'`
# so auth in $CODEX_HOME is preserved while global MCP/configs are isolated.
# Sessions persist in Codex Desktop App by default unless CODEX_EPHEMERAL=1.

set -eu

if [ -n "${CODEX_BIN:-}" ] && [ -x "$CODEX_BIN" ]; then
  BIN="$CODEX_BIN"
elif command -v codex >/dev/null 2>&1; then
  BIN="$(command -v codex)"
elif [ -x "/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex" ]; then
  BIN="/Applications/ChatGPT.app/Contents/Resources/codex-cli/bin/codex"
else
  echo '{"event":"rate_limited","kind":"quota_exhausted","retry_after_secs":null,"message":"codex binary not found"}'
  exit 2
fi

if [ -n "${AGENT_KERNEL_PROFILE_DIR:-}" ]; then
  case "$AGENT_KERNEL_PROFILE_DIR" in
    "~"*)
      CODEX_HOME="${HOME}${AGENT_KERNEL_PROFILE_DIR#\~}"
      export CODEX_HOME
      ;;
    *)
      CODEX_HOME="$AGENT_KERNEL_PROFILE_DIR"
      export CODEX_HOME
      ;;
  esac
fi

TMP_IN="$(mktemp)"
TMP_PROMPT="$(mktemp)"
TMP_OUT="$(mktemp)"
TMP_ERR="$(mktemp)"
LAST_MSG="$(mktemp)"
cleanup() {
  rm -f "$TMP_IN" "$TMP_PROMPT" "$TMP_OUT" "$TMP_ERR" "$LAST_MSG"
}
trap cleanup EXIT

cat > "$TMP_IN"

META="$(python3 - "$TMP_IN" "$TMP_PROMPT" <<'PY'
import json, sys

with open(sys.argv[1], "r", encoding="utf-8") as f:
    data = json.load(f)

subtask = data.get("subtask") or {}
kind = subtask.get("kind", "implement")
workdir = data.get("worktree_path") or "."
read_only_kinds = {"investigate", "ambiguity_hunter", "verifier_design", "semantic_review"}
sandbox = "read-only" if kind in read_only_kinds else "workspace-write"

prompt = (
    f"POLICY:\n{data.get('policy_text', '')}\n\n"
    f"VERBATIM USER GOAL:\n{data.get('raw_user_prompt', '')}\n\n"
    f"SUBTASK ({kind}):\n{json.dumps(subtask, ensure_ascii=False)}\n\n"
    f"HANDOFF BUNDLE:\n{json.dumps(data.get('handoff', {}), ensure_ascii=False)}\n\n"
    f"WIP SNAPSHOT:\n{json.dumps(data.get('wip_snapshot'), ensure_ascii=False)}\n"
)
with open(sys.argv[2], "w", encoding="utf-8") as pf:
    pf.write(prompt)

print(json.dumps({"sandbox": sandbox, "workdir": workdir, "sub_id": subtask.get("id", "unknown")}))
PY
)"

SANDBOX="$(python3 -c 'import sys,json; print(json.loads(sys.argv[1])["sandbox"])' "$META")"
WORKDIR="$(python3 -c 'import sys,json; print(json.loads(sys.argv[1])["workdir"])' "$META")"
SUB_ID="$(python3 -c 'import sys,json; print(json.loads(sys.argv[1])["sub_id"])' "$META")"

printf '{"event":"progress","message":"codex exec (%s) for %s"}\n' "$SANDBOX" "$SUB_ID"

(
  LAST_BYTES=0
  SILENT_TICKS=0
  while true; do
    sleep 15
    OUT_B=$(wc -c < "$TMP_OUT" 2>/dev/null || echo 0)
    ERR_B=$(wc -c < "$TMP_ERR" 2>/dev/null || echo 0)
    CUR_BYTES=$((OUT_B + ERR_B))
    if [ "$CUR_BYTES" -gt "$LAST_BYTES" ]; then
      LAST_BYTES="$CUR_BYTES"
      SILENT_TICKS=0
      printf '{"event":"heartbeat"}\n'
    elif [ "$SILENT_TICKS" -lt 3 ]; then
      # Initial thinking/startup grace period (up to 45s) before requiring real I/O activity
      SILENT_TICKS=$((SILENT_TICKS + 1))
      printf '{"event":"heartbeat"}\n'
    fi
  done
) &
HB_PID=$!

EPHEMERAL_FLAG=""
if [ "${CODEX_EPHEMERAL:-0}" = "1" ]; then
  EPHEMERAL_FLAG="--ephemeral"
fi

REQ_MODEL="${AGENT_KERNEL_MODEL:-}"
REQ_EFFORT="${AGENT_KERNEL_REASONING_EFFORT:-}"

set -- exec --json --ignore-user-config
if [ -n "$EPHEMERAL_FLAG" ]; then
  set -- "$@" "$EPHEMERAL_FLAG"
fi
if [ -n "$REQ_MODEL" ]; then
  set -- "$@" -m "$REQ_MODEL"
fi
if [ -n "$REQ_EFFORT" ]; then
  set -- "$@" -c "model_reasoning_effort=\"$REQ_EFFORT\""
fi
set -- "$@" --skip-git-repo-check -c 'approval_policy="never"' -s "$SANDBOX" -C "$WORKDIR" -o "$LAST_MSG" -

set +e
"$BIN" "$@" < "$TMP_PROMPT" > "$TMP_OUT" 2> "$TMP_ERR"
RC=$?
set -e

kill "$HB_PID" 2>/dev/null || true
wait "$HB_PID" 2>/dev/null || true

if [ "$RC" -ne 0 ]; then
  if grep -qiE '429|rate.?limit|quota|usage.?limit|too many requests|insufficient_quota' "$TMP_ERR" "$TMP_OUT"; then
    MSG="$(tr '\n' ' ' < "$TMP_ERR" "$TMP_OUT" | head -c 300 | sed 's/"/\\"/g')"
    printf '{"event":"rate_limited","kind":"window_exhausted","retry_after_secs":null,"message":"%s"}\n' "$MSG"
    exit 2
  fi
  if grep -qiE 'could not resolve|dns|enotfound|eai_again|econnreset|etimedout|econnrefused|ehostunreach|enetunreach|tls|ssl|handshake|stream disconnected|connection closed|network is unreachable|broken pipe|socket hang up|failed to connect' "$TMP_ERR" "$TMP_OUT"; then
    MSG="$(tr '\n' ' ' < "$TMP_ERR" "$TMP_OUT" | head -c 300 | sed 's/"/\\"/g')"
    printf '{"event":"network_error","message":"%s"}\n' "$MSG"
    exit 3
  fi
  cat "$TMP_ERR" >&2
  exit "$RC"
fi

# Parse real thread.started, model, and turn.completed usage counters from codex exec --json output
python3 - "$TMP_OUT" "$REQ_MODEL" "$REQ_EFFORT" <<'PY'
import json, sys
inp = out = cached = 0
thread_id = ""
actual_model = ""
req_model = sys.argv[2].strip() or None
req_effort = sys.argv[3].strip() or None
try:
    with open(sys.argv[1], "r", encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            try:
                ev = json.loads(line)
            except Exception:
                continue
            if ev.get("model") and not actual_model:
                actual_model = str(ev["model"])
            if ev.get("type") == "thread.started":
                if ev.get("thread_id"):
                    thread_id = str(ev["thread_id"])
                if ev.get("model") and not actual_model:
                    actual_model = str(ev["model"])
            elif ev.get("type") == "turn.completed":
                u = ev.get("usage") or {}
                inp += int(u.get("input_tokens", 0))
                out += int(u.get("output_tokens", 0))
                cached += int(u.get("cached_input_tokens", 0))
except Exception:
    pass
if not actual_model:
    actual_model = req_model or "codex-default"
print(json.dumps({"event": "model_resolved", "requested_model": req_model, "actual_model": actual_model, "reasoning_effort": req_effort}))
if thread_id:
    print(json.dumps({"event": "progress", "message": f"codex thread_id={thread_id}"}))
if inp or out or cached:
    print(json.dumps({"event": "usage", "input_tokens": inp, "output_tokens": out, "cached_tokens": cached}))
PY

CAND_SHA=""
if [ "$SANDBOX" = "workspace-write" ] && git -C "$WORKDIR" rev-parse HEAD >/dev/null 2>&1; then
  if [ -n "$(git -C "$WORKDIR" status --porcelain)" ]; then
    git -C "$WORKDIR" add -A >/dev/null
    git -C "$WORKDIR" commit -m "codex-local: ${SUB_ID}" >/dev/null
  fi
  CAND_SHA="$(git -C "$WORKDIR" rev-parse HEAD)"
fi

python3 - "$LAST_MSG" "$CAND_SHA" <<'PY'
import json, sys
summary = ""
try:
    with open(sys.argv[1], "r", encoding="utf-8") as f:
        summary = f.read().strip()
except Exception:
    pass
cand = sys.argv[2].strip() or None
print(json.dumps({"event": "done", "summary": summary, "candidate_sha": cand, "claims": []}, ensure_ascii=False))
PY
