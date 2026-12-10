#!/usr/bin/env python3
"""
Minimal OpenAI-compatible external JSONL adapter for agent-kernel.
Uses Python stdlib only so CLI/API format updates never require Rust recompilation.

Input (stdin): JSON payload with task_id, spec_rev, raw_user_prompt, subtask, handoff, policy_text.
Output (stdout): JSONL events: heartbeat | progress | usage | claim | rate_limited | done
"""

import json
import os
import sys
import threading
import time
import urllib.error
import urllib.request


def emit(event: dict) -> None:
    sys.stdout.write(json.dumps(event, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def heartbeat_loop(stop_evt: threading.Event, interval_secs: float = 15.0) -> None:
    while not stop_evt.wait(interval_secs):
        emit({"event": "heartbeat"})


def parse_retry_after(headers) -> int | None:
    if not headers:
        return None
    raw = headers.get("retry-after") or headers.get("Retry-After")
    if raw and raw.strip().isdigit():
        return int(raw.strip())
    return None


def main() -> int:
    raw_input = sys.stdin.read().strip()
    if not raw_input:
        emit({"event": "done", "summary": "empty input", "candidate_sha": None, "claims": []})
        return 0

    payload = json.loads(raw_input)
    base_url = os.environ.get("OPENAI_BASE_URL", "https://api.openai.com/v1").rstrip("/")
    api_key = os.environ.get("OPENAI_API_KEY", "")
    req_model = os.environ.get("AGENT_KERNEL_MODEL", "").strip()
    req_effort = os.environ.get("AGENT_KERNEL_REASONING_EFFORT", "").strip() or None
    model = req_model or os.environ.get("OPENAI_MODEL", "gpt-4.1")

    if not api_key:
        emit(
            {
                "event": "rate_limited",
                "kind": "quota_exhausted",
                "retry_after_secs": None,
                "message": "OPENAI_API_KEY not configured for slot",
            }
        )
        return 2

    stop_evt = threading.Event()
    hb = threading.Thread(target=heartbeat_loop, args=(stop_evt, 15.0), daemon=True)
    hb.start()

    try:
        emit({"event": "progress", "message": f"calling {model} for {payload['subtask']['id']}"})
        body = {
            "model": model,
            "messages": [
                {"role": "system", "content": payload.get("policy_text", "")},
                {
                    "role": "user",
                    "content": json.dumps(
                        {
                            "raw_user_prompt": payload.get("raw_user_prompt"),
                            "subtask": payload.get("subtask"),
                            "handoff": payload.get("handoff"),
                        },
                        ensure_ascii=False,
                    ),
                },
            ],
        }
        req = urllib.request.Request(
            f"{base_url}/chat/completions",
            data=json.dumps(body).encode("utf-8"),
            headers={
                "Content-Type": "application/json",
                "Authorization": f"Bearer {api_key}",
            },
            method="POST",
        )
        with urllib.request.urlopen(req, timeout=120) as resp:
            data = json.loads(resp.read().decode("utf-8"))

        usage = data.get("usage", {})
        details = usage.get("prompt_tokens_details") or {}
        actual_model = str(data.get("model") or model)
        emit(
            {
                "event": "model_resolved",
                "requested_model": req_model or model,
                "actual_model": actual_model,
                "reasoning_effort": req_effort,
            }
        )
        emit(
            {
                "event": "usage",
                "input_tokens": int(usage.get("prompt_tokens", 0)),
                "output_tokens": int(usage.get("completion_tokens", 0)),
                "cached_tokens": int(details.get("cached_tokens", 0)),
            }
        )
        content = data["choices"][0]["message"]["content"]
        emit(
            {
                "event": "done",
                "summary": content,
                "candidate_sha": None,
                "claims": [],
            }
        )
        return 0
    except urllib.error.HTTPError as err:
        body_text = err.read().decode("utf-8", errors="replace")
        if err.code == 429:
            retry_after = parse_retry_after(err.headers)
            kind = "quota_exhausted" if "quota" in body_text.lower() else "rpm_burst"
            emit(
                {
                    "event": "rate_limited",
                    "kind": kind,
                    "retry_after_secs": retry_after,
                    "message": body_text[:400],
                }
            )
            return 2
        sys.stderr.write(f"HTTP {err.code}: {body_text}\n")
        return 1
    except (urllib.error.URLError, TimeoutError, OSError) as err:
        emit({"event": "network_error", "message": str(err)[:400]})
        return 3
    finally:
        stop_evt.set()


if __name__ == "__main__":
    raise SystemExit(main())
