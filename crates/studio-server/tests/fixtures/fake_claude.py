#!/usr/bin/env python3
import json, re, sys, time


def out(frame):
    print(json.dumps(frame), flush=True)


for raw in sys.stdin:
    frame = json.loads(raw)
    model = next(a.split("=", 1)[1] for a in sys.argv if a.startswith("--model="))
    prompt = frame["message"]["content"][0]["text"]
    reply = (re.findall(r"【读】(.*?)【完】", prompt, re.S) or ["好的，马上就去处理。"])[-1]
    out({"type": "system", "subtype": "init", "session_id": "fake-session", "model": model})
    for at in range(0, len(reply), 3):
        time.sleep(0.005)
        out({"type": "stream_event", "event": {"delta": {"text": reply[at:at + 3]}}})
    out({"type": "assistant", "message": {"model": model, "content": [{"type": "text", "text": reply}]}})
    out({"type": "result", "subtype": "success", "session_id": "fake-session", "model": model})
