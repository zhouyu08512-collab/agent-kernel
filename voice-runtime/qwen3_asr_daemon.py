#!/usr/bin/env python3
"""Persistent local MLX ASR NDJSON daemon (configurable model, default Qwen3-ASR-1.7B-4bit)."""

from __future__ import annotations

import base64
import json
import os
import resource
import sys
import tempfile
import threading
import time
import warnings
import wave

os.environ.setdefault("HF_HUB_DISABLE_PROGRESS_BARS", "1")
os.environ.setdefault("TOKENIZERS_PARALLELISM", "false")
os.environ.setdefault("TRANSFORMERS_VERBOSITY", "error")

DEFAULT_ASR_MODEL_ID = "mlx-community/Qwen3-ASR-1.7B-4bit"
SUPPORTED_MODELS = (
    "mlx-community/Qwen3-ASR-1.7B-4bit",
    "mlx-community/Qwen3-ASR-0.6B-8bit",
    "mlx-community/Qwen3-ASR-1.7B-8bit",
    "mlx-community/FireRedASR2-AED-mlx",
)

PROTO_OUT = sys.stdout
sys.stdout = sys.stderr
_write_lock = threading.Lock()
_model = None
_model_id = None


def emit(obj: dict) -> None:
    line = json.dumps(obj, ensure_ascii=False, separators=(",", ":"))
    with _write_lock:
        PROTO_OUT.write(line + "\n")
        PROTO_OUT.flush()


def peak_rss_mb() -> float:
    ru = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    # macOS reports ru_maxrss in bytes.
    return round(float(ru) / (1024.0 * 1024.0), 2)


def ensure_model(requested_model: str | None = None):
    global _model, _model_id
    target = (
        (requested_model or "").strip()
        or os.environ.get("AGENT_KERNEL_LOCAL_ASR_MODEL", "").strip()
        or DEFAULT_ASR_MODEL_ID
    )
    if _model is not None and _model_id == target:
        return _model, _model_id
    warnings.filterwarnings("ignore")
    from mlx_audio.stt.utils import load_model

    t0 = time.monotonic()
    _model = load_model(target)
    _model_id = target
    sys.stderr.write(
        f"[qwen3_asr_daemon] loaded {target} in {time.monotonic() - t0:.2f}s rss={peak_rss_mb()}MB\n"
    )
    sys.stderr.flush()
    return _model, _model_id


def write_pcm16k_wav(pcm_bytes: bytes, sample_rate: int, path: str) -> None:
    with wave.open(path, "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sample_rate)
        wf.writeframes(pcm_bytes)


def extract_text(res) -> str:
    if isinstance(res, str):
        return res.strip()
    if hasattr(res, "text"):
        return str(res.text or "").strip()
    if isinstance(res, dict):
        return str(res.get("text") or "").strip()
    return str(res or "").strip()


def handle_transcribe(req: dict) -> dict:
    req_id = req.get("id", "")
    model_req = req.get("model")
    language = req.get("language") or "Chinese"
    sample_rate = int(req.get("sample_rate") or 16000)
    wav_path = req.get("wav_path")
    pcm_b64 = req.get("pcm_base64")
    tmp_path = None
    try:
        model, mid = ensure_model(model_req)
        if not wav_path:
            if not pcm_b64:
                return {"id": req_id, "ok": False, "error": "missing_audio"}
            pcm_bytes = base64.b64decode(pcm_b64)
            if len(pcm_bytes) < 640:
                return {"id": req_id, "ok": False, "error": "audio_too_short"}
            fd, tmp_path = tempfile.mkstemp(prefix="ak_asr_", suffix=".wav")
            os.close(fd)
            write_pcm16k_wav(pcm_bytes, sample_rate, tmp_path)
            wav_path = tmp_path

        import hashlib
        with open(wav_path,"rb") as source:
            audio_sha256=hashlib.sha256(source.read()).hexdigest()
        t0 = time.monotonic()
        if hasattr(model, "generate"):
            try:
                res = model.generate(wav_path, language=language)
            except TypeError:
                res = model.generate(wav_path)
        else:
            from mlx_audio.stt.generate import generate_transcription

            res = generate_transcription(model=model, audio_path=wav_path, language=language)
        elapsed_ms = round((time.monotonic() - t0) * 1000.0, 2)
        return {
            "id": req_id,
            "ok": True,
            "text": extract_text(res),
            "audio_sha256": audio_sha256,
            "model": mid,
            "elapsed_ms": elapsed_ms,
            "peak_rss_mb": peak_rss_mb(),
        }
    except Exception as exc:
        return {
            "id": req_id,
            "ok": False,
            "error": str(exc),
            "model": _model_id or DEFAULT_ASR_MODEL_ID,
            "peak_rss_mb": peak_rss_mb(),
        }
    finally:
        if tmp_path and os.path.exists(tmp_path):
            try:
                os.unlink(tmp_path)
            except OSError:
                pass


def main() -> int:
    emit(
        {
            "event": "ready",
            "default_model": os.environ.get("AGENT_KERNEL_LOCAL_ASR_MODEL", DEFAULT_ASR_MODEL_ID),
            "supported_models": list(SUPPORTED_MODELS),
        }
    )
    for raw in sys.stdin:
        line = raw.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except Exception as exc:
            emit({"ok": False, "error": f"bad_json:{exc}"})
            continue
        cmd = req.get("cmd", "transcribe")
        if cmd == "ping":
            emit(
                {
                    "id": req.get("id", ""),
                    "ok": True,
                    "loaded_model": _model_id,
                    "default_model": os.environ.get(
                        "AGENT_KERNEL_LOCAL_ASR_MODEL", DEFAULT_ASR_MODEL_ID
                    ),
                    "supported_models": list(SUPPORTED_MODELS),
                    "peak_rss_mb": peak_rss_mb(),
                }
            )
        elif cmd == "preload":
            try:
                model, mid = ensure_model(req.get("model"))
                if model is None:
                    raise ValueError("model not loaded")
                emit({"id": req.get("id", ""), "ok": True, "model": mid, "loaded": True, "peak_rss_mb": peak_rss_mb()})
            except Exception as exc:
                emit({"id": req.get("id", ""), "ok": False, "error": str(exc)})
        elif cmd == "transcribe":
            emit(handle_transcribe(req))
        elif cmd == "quit":
            emit({"id": req.get("id", ""), "ok": True, "bye": True})
            return 0
        else:
            emit({"id": req.get("id", ""), "ok": False, "error": f"unknown_cmd:{cmd}"})
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
