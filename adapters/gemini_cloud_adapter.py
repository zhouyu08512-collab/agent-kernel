#!/usr/bin/env python3
"""
Cloud Gemini JSONL Adapter for agent-kernel (HTTPS-only, ZERO local shell/FS execution).

Designed for cloud-hosted Gemini models:
- Mode 1 (semantic_review): strict JSON verdict matching Doc Section 15
- Mode 2 (research / ambiguity_hunter / verifier_design): read-only analysis
- Mode 3 (patch_proposal): emits strict JSON file edits for Local Hands (CloudPatchApplier)

Input (stdin): JSON payload from agent-kernel
Output (stdout): JSONL events: heartbeat | progress | usage | rate_limited | done
"""

import json
import os
import sys
import threading
import urllib.error
import urllib.request


def emit(event: dict) -> None:
    sys.stdout.write(json.dumps(event, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def heartbeat_loop(stop_evt: threading.Event, interval_secs: float = 15.0) -> None:
    while not stop_evt.wait(interval_secs):
        emit({"event": "heartbeat"})


def build_prompt(payload: dict) -> str:
    subtask = payload.get("subtask", {})
    kind = subtask.get("kind", "")
    mode_hint = ""
    if kind == "semantic_review":
        mode_hint = (
            "\nReturn strictly valid JSON matching:\n"
            '{"verdict":"pass|fail|uncertain","score":0.0,'
            '"blocking_issues":[],"non_blocking_issues":[],'
            '"evidence_checked":[],"recommended_next_step":"accept|revise|human_review"}\n'
        )
    elif kind in ("implement", "race_prototype"):
        mode_hint = (
            "\nYou are in Cloud Brain mode with NO local shell access. "
            'Return strictly valid JSON: {"summary":"...","edits":[{"path":"relative/path","content":"full file content"}]}\n'
        )
    return (
        f"POLICY:\n{payload.get('policy_text', '')}\n"
        f"{mode_hint}\n"
        f"VERBATIM USER GOAL:\n{payload.get('raw_user_prompt', '')}\n\n"
        f"SUBTASK:\n{json.dumps(subtask, ensure_ascii=False)}\n\n"
        f"HANDOFF BUNDLE:\n{json.dumps(payload.get('handoff', {}), ensure_ascii=False)}\n"
    )


def main() -> int:
    raw = sys.stdin.read().strip()
    if not raw:
        emit({"event": "done", "summary": "empty input", "candidate_sha": None, "claims": []})
        return 0

    payload = json.loads(raw)
    api_key = os.environ.get("GEMINI_API_KEY", "")
    req_model = os.environ.get("AGENT_KERNEL_MODEL", "").strip()
    req_effort = os.environ.get("AGENT_KERNEL_REASONING_EFFORT", "").strip() or None
    model = req_model or os.environ.get("GEMINI_MODEL", "gemini-2.5-pro")

    if not api_key:
        emit(
            {
                "event": "rate_limited",
                "kind": "quota_exhausted",
                "retry_after_secs": None,
                "message": "GEMINI_API_KEY not configured for cloud Gemini slot",
            }
        )
        return 2

    stop_evt = threading.Event()
    hb = threading.Thread(target=heartbeat_loop, args=(stop_evt, 15.0), daemon=True)
    hb.start()

    try:
        sub_id = payload.get("subtask", {}).get("id", "unknown")
        emit({"event": "progress", "message": f"calling cloud Gemini ({model}) for {sub_id}"})

        url = f"https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={api_key}"
        req_body = {
            "contents": [{"parts": [{"text": build_prompt(payload)}]}],
            "generationConfig": {"responseMimeType": "application/json"},
        }
        req = urllib.request.Request(
            url,
            data=json.dumps(req_body).encode("utf-8"),
            headers={"Content-Type": "application/json"},
            method="POST",
        )
        with urllib.request.urlopen(req, timeout=120) as resp:
            data = json.loads(resp.read().decode("utf-8"))

        meta = data.get("usageMetadata", {})
        actual_model = str(data.get("modelVersion") or model)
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
                "input_tokens": int(meta.get("promptTokenCount", 0)),
                "output_tokens": int(meta.get("candidatesTokenCount", 0)),
                "cached_tokens": int(meta.get("cachedContentTokenCount", 0)),
            }
        )

        text = data["candidates"][0]["content"]["parts"][0]["text"]
        emit({"event": "done", "summary": text, "candidate_sha": None, "claims": []})
        return 0
    except urllib.error.HTTPError as err:
        body_text = err.read().decode("utf-8", errors="replace")
        if err.code == 429:
            emit(
                {
                    "event": "rate_limited",
                    "kind": "window_exhausted",
                    "retry_after_secs": 60,
                    "message": body_text[:400],
                }
            )
            return 2
        sys.stderr.write(f"Gemini HTTP {err.code}: {body_text}\n")
        return 1
    except (urllib.error.URLError, TimeoutError, OSError) as err:
        emit({"event": "network_error", "message": str(err)[:400]})
        return 3
    finally:
        stop_evt.set()


if __name__ == "__main__":
    raise SystemExit(main())
