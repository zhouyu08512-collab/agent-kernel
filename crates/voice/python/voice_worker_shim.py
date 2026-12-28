import json
import runpy
import sys

MAX_INSPECTED_LINE = 65536


class ProtocolTap:
    def __init__(self, raw, clear_interval):
        self._raw = raw
        self._clear_interval = clear_interval
        self._completed = 0
        self._clear_due = False

    def write(self, text):
        written = self._raw.write(text)
        if completes_inference(text):
            self._completed += 1
            self._clear_due = self._completed % self._clear_interval == 0
        return written

    def flush(self):
        self._raw.flush()
        if not self._clear_due:
            return
        self._clear_due = False
        mx = sys.modules.get("mlx.core")
        if mx is None:
            return
        mx.clear_cache()
        notice = {"event": "cache_cleared", "type": "cache_cleared", "after_requests": self._completed}
        self._raw.write(json.dumps(notice) + "\n")
        self._raw.flush()

    def __getattr__(self, name):
        return getattr(self._raw, name)


def completes_inference(text):
    if len(text) > MAX_INSPECTED_LINE:
        return False
    try:
        message = json.loads(text)
    except ValueError:
        return False
    if not isinstance(message, dict) or not message.get("id"):
        return False
    return message.get("type") in ("done", "cancelled", "error") or "text" in message


def select_cpu():
    import mlx.core as mx
    import mlx.nn as nn

    mx.set_default_device(mx.cpu)
    load_weights = nn.Module.load_weights

    # RATIONALE: MLX emulates bf16 on CPU; the same 5.3s utterance took 154s in bf16 and 25-31s in float32 with an identical transcript.
    def load_weights_as_float32(self, *args, **kwargs):
        loaded = load_weights(self, *args, **kwargs)
        for _, module in self.named_modules():
            for name, value in list(module.items()):
                if (
                    isinstance(value, mx.array)
                    and mx.issubdtype(value.dtype, mx.floating)
                    and value.dtype != mx.float32
                ):
                    module[name] = value.astype(mx.float32)
        return loaded

    nn.Module.load_weights = load_weights_as_float32


def main():
    device, clear_interval, script = sys.argv[1], int(sys.argv[2]), sys.argv[3]
    if device == "cpu":
        try:
            select_cpu()
        except Exception as exc:
            print(
                json.dumps(
                    {"event": "fatal", "type": "fatal", "error": f"cpu_device_unavailable:{exc}"}
                ),
                flush=True,
            )
            return 1
    sys.stdout = ProtocolTap(sys.stdout, clear_interval)
    sys.argv = [script]
    runpy.run_path(script, run_name="__main__")
    return 0


raise SystemExit(main())
