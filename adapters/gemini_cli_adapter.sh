#!/usr/bin/env sh
# Read-only Gemini CLI adapter (`gemini --approval-mode plan -p`) for agent-kernel.
# Resolves gemini from GEMINI_BIN -> PATH -> /opt/homebrew/bin/gemini.

set -eu

if [ -n "${GEMINI_BIN:-}" ] && [ -x "$GEMINI_BIN" ]; then
  BIN="$GEMINI_BIN"
elif command -v gemini >/dev/null 2>&1; then
  BIN="$(command -v gemini)"
elif [ -x "/opt/homebrew/bin/gemini" ]; then
  BIN="/opt/homebrew/bin/gemini"
else
  echo '{"event":"rate_limited","kind":"quota_exhausted","retry_after_secs":null,"message":"gemini cli binary not found"}'
  exit 2
fi

TMP_IN="$(mktemp)"
TMP_PROMPT="$(mktemp)"
TMP_OUT="$(mktemp)"
TMP_ERR="$(mktemp)"
cleanup() {
  rm -f "$TMP_IN" "$TMP_PROMPT" "$TMP_OUT" "$TMP_ERR"
}
trap cleanup EXIT

cat > "$TMP_IN"

SUB_ID="$(python3 - "$TMP_IN" "$TMP_PROMPT" <<'PY'
import json, sys

with open(sys.argv[1], "r", encoding="utf-8") as f:
    data = json.load(f)

subtask = data.get("subtask") or {}
kind = subtask.get("kind", "investigate")
prompt = (
    f"POLICY:\n{data.get('policy_text', '')}\n\n"
    f"VERBATIM USER GOAL:\n{data.get('raw_user_prompt', '')}\n\n"
    f"SUBTASK ({kind}):\n{json.dumps(subtask, ensure_ascii=False)}\n\n"
    f"HANDOFF BUNDLE:\n{json.dumps(data.get('handoff', {}), ensure_ascii=False)}\n"
)
with open(sys.argv[2], "w", encoding="utf-8") as pf:
    pf.write(prompt)

print(subtask.get("id", "unknown"))
PY
)"

printf '{"event":"progress","message":"gemini CLI plan-mode for %s"}\n' "$SUB_ID"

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
      SILENT_TICKS=$((SILENT_TICKS + 1))
      printf '{"event":"heartbeat"}\n'
    fi
  done
) &
HB_PID=$!

REQ_MODEL="${AGENT_KERNEL_MODEL:-}"
REQ_EFFORT="${AGENT_KERNEL_REASONING_EFFORT:-}"
set -- --approval-mode plan
if [ -n "$REQ_MODEL" ]; then
  set -- "$@" -m "$REQ_MODEL"
fi
PROMPT_STR="$(cat "$TMP_PROMPT")"
set -- "$@" -p "$PROMPT_STR"

set +e
"$BIN" "$@" > "$TMP_OUT" 2> "$TMP_ERR"
RC=$?
set -e

kill "$HB_PID" 2>/dev/null || true
wait "$HB_PID" 2>/dev/null || true

if [ "$RC" -ne 0 ]; then
  if grep -qiE '429|rate.?limit|quota|resource_exhausted|too many requests' "$TMP_ERR" "$TMP_OUT"; then
    MSG="$(tr '\n' ' ' < "$TMP_ERR" | head -c 300 | sed 's/"/\\"/g')"
    printf '{"event":"rate_limited","kind":"window_exhausted","retry_after_secs":null,"message":"%s"}\n' "$MSG"
    exit 2
  fi
  if grep -qiE 'could not resolve|dns|enotfound|eai_again|econnreset|etimedout|econnrefused|ehostunreach|enetunreach|tls|ssl|handshake|stream disconnected|connection closed|network is unreachable|broken pipe|socket hang up|failed to connect|fetch failed' "$TMP_ERR" "$TMP_OUT"; then
    MSG="$(tr '\n' ' ' < "$TMP_ERR" | head -c 300 | sed 's/"/\\"/g')"
    printf '{"event":"network_error","message":"%s"}\n' "$MSG"
    exit 3
  fi
  cat "$TMP_ERR" >&2
  exit "$RC"
fi

python3 - "$TMP_OUT" "$REQ_MODEL" "$REQ_EFFORT" <<'PY'
import json, sys
with open(sys.argv[1], "r", encoding="utf-8") as f:
    summary = f.read().strip()
req_model = sys.argv[2].strip() or None
req_effort = sys.argv[3].strip() or None
print(json.dumps({"event": "model_resolved", "requested_model": req_model, "actual_model": req_model or "gemini-cli-default", "reasoning_effort": req_effort}))
print(json.dumps({"event": "done", "summary": summary, "candidate_sha": None, "claims": []}, ensure_ascii=False))
PY
