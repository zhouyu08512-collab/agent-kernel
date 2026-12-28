import assert from "node:assert/strict";
import test from "node:test";
import { EN } from "../src/en.ts";
import { busyKinds, busyLabel, parseShellQuit, WAIT_CAP_MS, waitStep, withTimeout } from "../src/quitRequest.ts";

test("only a well-formed shell message opens or withdraws the prompt", () => {
  assert.deepEqual(parseShellQuit({ type: "quit_request", id: 3 }), { type: "request", id: 3 });
  assert.deepEqual(parseShellQuit({ type: "quit_cancel", id: 3 }), { type: "cancel", id: 3 });
  for (const bad of [null, {}, { type: "quit_request" }, { type: "quit_request", id: "3" }, { type: "quit_request", id: 1.5 }, { type: "retry", id: 1 }]) {
    assert.equal(parseShellQuit(bad), null);
  }
});

test("a failed, slow or odd readiness answer and unsent text all count as busy", async () => {
  assert.deepEqual(busyKinds({ ok: true, busy: [] }, "  \n"), []);
  assert.deepEqual(busyKinds({ ok: true, busy: [{ kind: "reply" }, {}] }, "半句话"), ["reply", "unknown", "draft"]);
  for (const bad of [null, {}, { ok: false, busy: [] }, { ok: true }]) assert.deepEqual(busyKinds(bad, ""), ["unknown"]);
  assert.equal(await withTimeout(new Promise(() => {}), 10), null);
  assert.equal(await withTimeout(Promise.reject(new Error("x")), 1000), null);
  assert.equal(await withTimeout(Promise.resolve(7), 1000), 7);
});

test("waiting goes on through new tasks, quits once idle and gives up at the limit", () => {
  assert.equal(waitStep(0, 1, ["reply"]), "keep_waiting");
  assert.equal(waitStep(0, WAIT_CAP_MS - 1, ["terminal"]), "keep_waiting");
  assert.equal(waitStep(0, WAIT_CAP_MS, ["terminal"]), "give_up");
  assert.equal(waitStep(0, WAIT_CAP_MS + 1, []), "quit_now");
});

test("every kind the server reports has its own label in both languages", () => {
  const unknown = busyLabel("approval_unknown");
  assert.equal(busyLabel("terminal_unknown"), unknown);
  assert.ok(EN[unknown]);
  for (const kind of ["reply", "desktop_task", "approval", "terminal", "voice", "arena", "auto_review", "draft"]) {
    assert.notEqual(busyLabel(kind), unknown, kind);
    assert.ok(EN[busyLabel(kind)], kind);
  }
});
