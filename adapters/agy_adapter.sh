#!/usr/bin/env sh
# Real macOS Antigravity CLI (agy) JSONL adapter for agent-kernel.
# Resolves agy from AGY_BIN -> PATH -> ~/.local/bin/agy.
# Uses `--mode <plan|accept-edits> --output-format json --print="$PROMPT_TEXT"`
# without `--disable-slash-commands` (which would disable `--mode plan`).

set -eu

if [ -n "${AGY_BIN:-}" ] && [ -x "$AGY_BIN" ]; then
  BIN="$AGY_BIN"
elif command -v agy >/dev/null 2>&1; then
  BIN="$(command -v agy)"
elif [ -x "${HOME}/.local/bin/agy" ]; then
  BIN="${HOME}/.local/bin/agy"
else
  echo '{"event":"rate_limited","kind":"quota_exhausted","retry_after_secs":null,"message":"agy binary not found"}'
  exit 2
fi

if [ -n "${AGENT_KERNEL_PROFILE_DIR:-}" ]; then
  case "$AGENT_KERNEL_PROFILE_DIR" in
    "~"*)
      AGY_PROFILE="${HOME}${AGENT_KERNEL_PROFILE_DIR#\~}"
      export AGY_PROFILE
      ;;
    *)
      AGY_PROFILE="$AGENT_KERNEL_PROFILE_DIR"
      export AGY_PROFILE
      ;;
  esac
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

META="$(python3 - "$TMP_IN" "$TMP_PROMPT" <<'PY'
import json, sys

with open(sys.argv[1], "r", encoding="utf-8") as f:
    data = json.load(f)

subtask = data.get("subtask") or {}
kind = subtask.get("kind", "implement")
workdir = data.get("worktree_path") or "."
read_only_kinds = {"investigate", "ambiguity_hunter", "verifier_design", "semantic_review"}
mode = "read-only" if kind in read_only_kinds else "accept-edits"

prompt = (
    f"POLICY:\n{data.get('policy_text', '')}\n\n"
    f"VERBATIM USER GOAL:\n{data.get('raw_user_prompt', '')}\n\n"
    f"SUBTASK ({kind}):\n{json.dumps(subtask, ensure_ascii=False)}\n\n"
    f"HANDOFF BUNDLE:\n{json.dumps(data.get('handoff', {}), ensure_ascii=False)}\n\n"
    f"WIP SNAPSHOT:\n{json.dumps(data.get('wip_snapshot'), ensure_ascii=False)}\n"
)
with open(sys.argv[2], "w", encoding="utf-8") as pf:
    pf.write(prompt)

print(json.dumps({"mode": mode, "workdir": workdir, "sub_id": subtask.get("id", "unknown")}))
PY
)"

MODE="$(python3 -c 'import sys,json; print(json.loads(sys.argv[1])["mode"])' "$META")"
WORKDIR="$(python3 -c 'import sys,json; print(json.loads(sys.argv[1])["workdir"])' "$META")"
WORKDIR="$(cd "$WORKDIR" && pwd)"
SUB_ID="$(python3 -c 'import sys,json; print(json.loads(sys.argv[1])["sub_id"])' "$META")"

printf '{"event":"progress","message":"agy (%s) for %s"}\n' "$MODE" "$SUB_ID"

(
  while true; do
    sleep 15
    printf '{"event":"heartbeat"}\n'
  done
) &
HB_PID=$!

MODE_FLAGS=""
if [ "$MODE" = "accept-edits" ]; then
  MODE_FLAGS="--mode accept-edits --dangerously-skip-permissions"
fi

PROMPT_TEXT="$(cat "$TMP_PROMPT")"
set +e
(cd "$WORKDIR" && "$BIN" ${MODE_FLAGS} --add-dir "$WORKDIR" --output-format json --print="$PROMPT_TEXT" > "$TMP_OUT" 2> "$TMP_ERR")
RC=$?
set -e

kill "$HB_PID" 2>/dev/null || true
wait "$HB_PID" 2>/dev/null || true

if [ "$RC" -ne 0 ]; then
  if grep -qiE '429|rate.?limit|quota|usage.?limit|too many requests|capacity|resource.?exhausted' "$TMP_ERR" "$TMP_OUT"; then
    MSG="$(tr '\n' ' ' < "$TMP_ERR" "$TMP_OUT" | head -c 300 | sed 's/"/\\"/g')"
    printf '{"event":"rate_limited","kind":"window_exhausted","retry_after_secs":null,"message":"%s"}\n' "$MSG"
    exit 2
  fi
  cat "$TMP_ERR" >&2
  exit "$RC"
fi

CAND_SHA=""
if [ "$MODE" = "accept-edits" ] && git -C "$WORKDIR" rev-parse HEAD >/dev/null 2>&1; then
  if [ -n "$(git -C "$WORKDIR" status --porcelain)" ]; then
    git -C "$WORKDIR" add -A >/dev/null
    git -C "$WORKDIR" commit -m "antigravity-local: ${SUB_ID}" >/dev/null
  fi
  CAND_SHA="$(git -C "$WORKDIR" rev-parse HEAD)"
fi

python3 - "$TMP_OUT" "$CAND_SHA" <<'PY'
import json, sys

raw = ""
try:
    with open(sys.argv[1], "r", encoding="utf-8") as f:
        raw = f.read().strip()
except Exception:
    pass

cand_sha = sys.argv[2] if sys.argv[2] else None
conv_id = ""
response_text = raw
inp = out = cached = 0

if raw:
    # Handle single JSON object or trailing JSON object in stdout
    parsed = None
    try:
        parsed = json.loads(raw)
    except Exception:
        start = raw.find("{")
        end = raw.rfind("}")
        if start != -1 and end > start:
            try:
                parsed = json.loads(raw[start:end + 1])
            except Exception:
                parsed = None
    if isinstance(parsed, dict):
        conv_id = str(parsed.get("conversation_id") or "")
        if "response" in parsed and parsed["response"] is not None:
            response_text = str(parsed["response"]).strip()
        u = parsed.get("usage") or {}
        inp = int(u.get("input_tokens") or 0)
        out = int(u.get("output_tokens") or 0)
        cached = int(u.get("cache_read_tokens") or 0)

if conv_id:
    print(json.dumps({"event": "progress", "message": f"agy conversation_id={conv_id}"}))
if inp or out or cached:
    print(json.dumps({"event": "usage", "input_tokens": inp, "output_tokens": out, "cached_tokens": cached}))
print(json.dumps({"event": "done", "summary": response_text, "candidate_sha": cand_sha, "claims": []}))
PY
