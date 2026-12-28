import assert from "node:assert/strict";
import { test } from "node:test";
import { TerminalInputSender } from "../src/terminalInput.ts";

test("TerminalInputSender posts raw keystrokes directly to /api/pty/raw-input in FIFO order", async () => {
  const calls = [];
  const sender = new TerminalInputSender({
    post: async (path, body) => {
      calls.push({ path, body });
      return { ok: true, status: 200 };
    }
  });

  await Promise.all([
    sender.send("pty-1", "ls"),
    sender.send("pty-1", " -la\r"),
    sender.send("pty-1", "\x03")
  ]);

  assert.deepEqual(calls, [
    { path: "/api/pty/raw-input", body: { session_id: "pty-1", data: "ls" } },
    { path: "/api/pty/raw-input", body: { session_id: "pty-1", data: " -la\r" } },
    { path: "/api/pty/raw-input", body: { session_id: "pty-1", data: "\x03" } }
  ]);
});

test("TerminalInputSender falls back gracefully to /api/pty/write and /api/pty/interrupt on 404", async () => {
  const calls = [];
  const errors = [];
  const sender = new TerminalInputSender({
    post: async (path, body) => {
      calls.push({ path, body });
      if (path === "/api/pty/raw-input") return { ok: false, status: 404 };
      return { ok: true, status: 200 };
    },
    onError: (msg) => errors.push(msg)
  });

  await sender.send("pty-2", "pw");
  await sender.send("pty-2", "x\x7fd\r");
  await sender.send("pty-2", "\x03");

  assert.deepEqual(errors, []);
  assert.deepEqual(calls, [
    { path: "/api/pty/raw-input", body: { session_id: "pty-2", data: "pw" } },
    { path: "/api/pty/write", body: { session_id: "pty-2", command: "pwd" } },
    { path: "/api/pty/interrupt", body: { session_id: "pty-2" } }
  ]);
});

test("TerminalInputSender reports non-404 errors without switching to fallback mode", async () => {
  const errors = [];
  let rawCalls = 0;
  const sender = new TerminalInputSender({
    post: async (path) => {
      if (path === "/api/pty/raw-input") {
        rawCalls += 1;
        return { ok: false, status: 409, body: { error: "estop_engaged" } };
      }
      return { ok: true, status: 200 };
    },
    onError: (msg) => errors.push(msg)
  });

  await sender.send("pty-3", "a");
  await sender.send("pty-3", "b");
  assert.equal(rawCalls, 2);
  assert.deepEqual(errors, ["estop_engaged", "estop_engaged"]);
});
