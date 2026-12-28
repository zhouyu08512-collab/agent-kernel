#!/usr/bin/env python3
"""Persistent MLX TTS streaming NDJSON daemon (Qwen3-TTS-12Hz-1.7B-Base-8bit ICL Anchor)."""

from __future__ import annotations

import base64
import hashlib
import json
import os
import queue
import sys
import threading
import time
import warnings

os.environ.setdefault("HF_HUB_DISABLE_PROGRESS_BARS", "1")
os.environ.setdefault("TOKENIZERS_PARALLELISM", "false")
os.environ.setdefault("TRANSFORMERS_VERBOSITY", "error")

QWEN3_BASE_8BIT_ID = "mlx-community/Qwen3-TTS-12Hz-1.7B-Base-8bit"
APPROVED_ANCHOR_SHA256 = "ad2e61385a4f965d89a1f3ada65f11f6893c5ba941af48ceb95dac5ff35c1270"
DEFAULT_ANCHOR_TEXT = "接下来几天大致是这样：12月18日小雨，2到4度。"

# Reserve original stdout exclusively for NDJSON responses so third-party prints
# go to stderr and never corrupt framed JSON messages.
PROTO_OUT = sys.stdout
sys.stdout = sys.stderr

_write_lock = threading.Lock()
_state_lock = threading.Lock()
_cancelled_ids: set[str] = set()
_active_req_id: str | None = None
_cmd_queue: "queue.Queue[dict]" = queue.Queue()
_shutdown_event = threading.Event()


def emit(obj: dict) -> None:
    line = json.dumps(obj, ensure_ascii=False, separators=(",", ":"))
    with _write_lock:
        PROTO_OUT.write(line + "\n")
        PROTO_OUT.flush()


def is_cancelled(req_id: str) -> bool:
    with _state_lock:
        return req_id in _cancelled_ids


def mark_cancelled(req_id: str) -> None:
    with _state_lock:
        _cancelled_ids.add(req_id)
        if len(_cancelled_ids) > 256:
            for k in list(_cancelled_ids)[:128]:
                _cancelled_ids.discard(k)


def resolve_anchor_wav_path() -> str | None:
    explicit = os.environ.get("AGENT_KERNEL_ANCHOR_WAV", "").strip()
    candidates = [explicit] if explicit else [
        os.path.join(os.path.dirname(os.path.abspath(__file__)), "serena_alto_anchor.wav"),
        os.path.expanduser("~/.config/agent-kernel/voice/anchors/serena_alto_anchor.wav"),
    ]
    for path in candidates:
        if not os.path.isfile(path):
            continue
        if os.path.islink(path):
            return None
        with open(path, "rb") as audio:
            if hashlib.sha256(audio.read(1024 * 1024)).hexdigest() != APPROVED_ANCHOR_SHA256:
                return None
        return path
    return None


def resolve_qwen3_base_model_id() -> str:
    return QWEN3_BASE_8BIT_ID


def resolve_explicit_language(text: str, requested: str | None) -> str:
    req = (requested or "").strip()
    if req and req.lower() != "auto":
        return req
    for ch in text:
        if "\u4e00" <= ch <= "\u9fff" or "\u3400" <= ch <= "\u4dbf":
            return "Chinese"
    return "English"


def stable_seed_for_turn(turn_id: str | None) -> int:
    if not turn_id:
        return 2026
    digest = hashlib.blake2b(turn_id.encode("utf-8"), digest_size=4).digest()
    return int.from_bytes(digest, "little") & 0x7FFF_FFFF


def stdin_reader() -> None:
    for raw in sys.stdin:
        raw = raw.strip()
        if not raw:
            continue
        try:
            msg = json.loads(raw)
        except Exception as exc:
            emit({"type": "error", "id": None, "error": f"invalid json: {exc}"})
            continue
        mtype = msg.get("type")
        if mtype == "cancel":
            cid = str(msg.get("id") or "")
            if cid:
                mark_cancelled(cid)
            emit({"type": "cancelled_ack", "id": cid})
        elif mtype == "cancel_all":
            with _state_lock:
                if _active_req_id:
                    _cancelled_ids.add(_active_req_id)
            emit({"type": "cancelled_ack", "id": None})
        elif mtype == "ping":
            emit({"type": "pong", "id": msg.get("id")})
        elif mtype == "shutdown":
            _shutdown_event.set()
            _cmd_queue.put({"type": "shutdown"})
            break
        else:
            _cmd_queue.put(msg)
    _shutdown_event.set()
    _cmd_queue.put({"type": "shutdown"})


def main() -> int:
    warnings.filterwarnings("ignore")
    t_boot = time.monotonic()

    reader = threading.Thread(target=stdin_reader, daemon=True)
    reader.start()

    try:
        import mlx.core as mx
        import numpy as np
        from mlx_audio.tts.utils import load_model
        from mlx_audio.utils import load_audio
    except Exception as exc:
        emit({"type": "fatal", "error": f"import failed: {exc}"})
        return 1

    active_engine = "qwen3_base_icl"
    active_model_id = resolve_qwen3_base_model_id()
    anchor_path = resolve_anchor_wav_path()
    if anchor_path is None:
        emit({"type": "fatal", "error": "approved serena_alto_anchor.wav missing or changed"})
        return 1

    # The reader already owns stdin. Only the revised parent opts into
    # queuing while MLX loads. This is not a readiness claim.
    if os.environ.get("AGENT_KERNEL_TTS_PREPARING") == "1":
        emit({"type": "preparing", "model": active_model_id,
              "engine": active_engine, "anchor_sha256": APPROVED_ANCHOR_SHA256})

    try:
        mx.set_cache_limit(512 * 1024 * 1024)
        model = load_model(active_model_id)
        anchor_wav = load_audio(anchor_path, sample_rate=24000)
        for _ in model.generate(
            text="你好。",
            ref_audio=anchor_wav,
            ref_text=DEFAULT_ANCHOR_TEXT,
            lang_code="Chinese",
            temperature=0.65,
            top_p=0.85,
            top_k=30,
            repetition_penalty=1.5,
            max_tokens=96,
            stream=True,
            streaming_interval=0.65,
        ):
            break
        mx.clear_cache()
    except Exception as exc:
        emit({"type": "fatal", "error": f"model load failed: {exc}"})
        return 1

    load_ms = int((time.monotonic() - t_boot) * 1000)
    emit(
        {
            "type": "ready",
            "model": active_model_id,
            "engine": active_engine,
            "sample_rate": int(getattr(model, "sample_rate", 24000) or 24000),
            "speakers": ["serena_alto"],
            "anchor_sha256": APPROVED_ANCHOR_SHA256,
            "load_ms": load_ms,
        }
    )

    req_counter = 0
    while not _shutdown_event.is_set():
        try:
            cmd = _cmd_queue.get(timeout=0.5)
        except queue.Empty:
            continue
        if not isinstance(cmd, dict) or cmd.get("type") == "shutdown":
            break
        if cmd.get("type") != "synthesize":
            continue

        req_id = str(cmd.get("id") or "")
        with _state_lock:
            _active_req_id = req_id

        text = str(cmd.get("text") or "").strip()
        language = resolve_explicit_language(text, cmd.get("language"))
        turn_id = cmd.get("turn_id")
        if turn_id is not None:
            turn_id = str(turn_id).strip() or None

        temperature = float(cmd.get("temperature") or 0.65)
        top_p = float(cmd.get("top_p") or 0.85)
        top_k = int(cmd.get("top_k") or 30)
        repetition_penalty = float(cmd.get("repetition_penalty") or 1.5)
        streaming_interval = max(0.25, min(2.0, float(cmd.get("streaming_interval") or 0.65)))

        if not text:
            emit({"type": "done", "id": req_id, "chunks": 0, "total_samples": 0, "total_ms": 0})
            continue
        if is_cancelled(req_id):
            emit({"type": "cancelled", "id": req_id})
            continue

        t0 = time.monotonic()
        chunk_idx = 0
        total_samples = 0
        sample_rate = int(getattr(model, "sample_rate", 24000) or 24000)
        ttfb_ms = None
        was_cancelled = False

        try:
            mx.random.seed(stable_seed_for_turn(turn_id))
            max_tokens = max(96, min(1536, len(text) * 18))
            gen = model.generate(
                text=text,
                ref_audio=anchor_wav,
                ref_text=DEFAULT_ANCHOR_TEXT,
                lang_code=language,
                temperature=temperature,
                top_p=top_p,
                top_k=top_k,
                repetition_penalty=max(repetition_penalty, 1.5),
                max_tokens=max_tokens,
                stream=True,
                streaming_interval=streaming_interval,
            )

            for res in gen:
                if is_cancelled(req_id) or _shutdown_event.is_set():
                    was_cancelled = True
                    break
                arr = np.asarray(res.audio, dtype=np.float32).reshape(-1)
                if arr.size == 0:
                    continue
                sr = int(getattr(res, "sample_rate", sample_rate) or sample_rate)
                sample_rate = sr
                arr = np.clip(arr, -1.0, 1.0)

                # Gentle 3ms cosine fade-in on very first chunk only to avoid cold DAC click
                if chunk_idx == 0:
                    fade_n = min(arr.size, int(sr * 0.003))
                    if fade_n > 1:
                        ramp = 0.5 * (
                            1.0 - np.cos(np.pi * np.arange(fade_n, dtype=np.float32) / float(fade_n))
                        )
                        arr = arr.copy()
                        arr[:fade_n] *= ramp

                now_ms = int((time.monotonic() - t0) * 1000)
                if ttfb_ms is None:
                    ttfb_ms = now_ms

                b64 = base64.b64encode(arr.tobytes()).decode("ascii")
                total_samples += int(arr.size)
                emit(
                    {
                        "type": "chunk",
                        "id": req_id,
                        "chunk_idx": chunk_idx,
                        "sample_rate": sr,
                        "samples": int(arr.size),
                        "ttfb_ms": ttfb_ms,
                        "pcm_f32_b64": b64,
                    }
                )
                chunk_idx += 1

            total_ms = int((time.monotonic() - t0) * 1000)
            audio_ms = int((total_samples / float(sample_rate)) * 1000) if total_samples > 0 else 0
            rtf = round((total_ms / float(audio_ms)), 3) if audio_ms > 0 else 0.0
            if was_cancelled:
                emit({"type": "cancelled", "id": req_id, "chunks": chunk_idx, "total_samples": total_samples})
            else:
                emit(
                    {
                        "type": "done",
                        "id": req_id,
                        "engine": active_engine,
                        "model": active_model_id,
                        "chunks": chunk_idx,
                        "total_samples": total_samples,
                        "sample_rate": sample_rate,
                        "ttfb_ms": ttfb_ms if ttfb_ms is not None else total_ms,
                        "total_ms": total_ms,
                        "audio_ms": audio_ms,
                        "rtf": rtf,
                    }
                )
        except Exception as exc:
            emit({"type": "error", "id": req_id, "error": str(exc)})
        finally:
            with _state_lock:
                if _active_req_id == req_id:
                    _active_req_id = None
            req_counter += 1
            if req_counter % 16 == 0:
                try:
                    mx.clear_cache()
                except Exception:
                    pass

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
