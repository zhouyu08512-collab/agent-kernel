#!/usr/bin/env sh
# Generic POSIX wrapper template for external CLI agents (claude, codex, gemini, agy, etc.).
# Keeps stdout speaking the agent-kernel JSONL protocol and emits periodic heartbeats
# while long reasoning or test runs are alive so the kernel Watchdog does not false-kill.

set -eu

CLI_BIN="${1:-}"
if [ -z "$CLI_BIN" ]; then
  echo '{"event":"rate_limited","kind":"quota_exhausted","retry_after_secs":null,"message":"missing CLI binary arg"}'
  exit 2
fi

TMP_IN="$(mktemp)"
TMP_OUT="$(mktemp)"
TMP_ERR="$(mktemp)"
cleanup() {
  rm -f "$TMP_IN" "$TMP_OUT" "$TMP_ERR"
}
trap cleanup EXIT

cat > "$TMP_IN"

echo '{"event":"progress","message":"starting external cli"}'

# Background heartbeat loop every 15s while child CLI is alive
(
  while true; do
    sleep 15
    printf '{"event":"heartbeat"}\n'
  done
) &
HB_PID=$!

set +e
# Replace this invocation with vendor-specific non-interactive flags when needed:
"$CLI_BIN" < "$TMP_IN" > "$TMP_OUT" 2> "$TMP_ERR"
RC=$?
set -e

kill "$HB_PID" 2>/dev/null || true
wait "$HB_PID" 2>/dev/null || true

if [ "$RC" -ne 0 ]; then
  if grep -qiE '429|rate limit|quota|usage limit|too many requests' "$TMP_ERR" "$TMP_OUT"; then
    MSG="$(tr '\n' ' ' < "$TMP_ERR" | head -c 300 | sed 's/"/\\"/g')"
    printf '{"event":"rate_limited","kind":"window_exhausted","retry_after_secs":null,"message":"%s"}\n' "$MSG"
    exit 2
  fi
  cat "$TMP_ERR" >&2
  exit "$RC"
fi

SUMMARY="$(tr '\n' ' ' < "$TMP_OUT" | head -c 2000 | sed 's/"/\\"/g')"
printf '{"event":"done","summary":"%s","candidate_sha":null,"claims":[]}\n' "$SUMMARY"
