import assert from "node:assert/strict";
import { test } from "node:test";
import { LONG_TASK_MS, notifyTransition } from "../src/desktopBridge.ts";

const idle = { approvals: 0, turnBusy: false, busySince: null };

test("a new approval notifies once; a short turn does not; a long turn does", () => {
  let r = notifyTransition(idle, { approvals: 1, turnBusy: false, now: 0 });
  assert.deepEqual(r.kinds, ["needs_approval"]);
  r = notifyTransition(r.memo, { approvals: 1, turnBusy: false, now: 1 });
  assert.deepEqual(r.kinds, []);
  r = notifyTransition(r.memo, { approvals: 1, turnBusy: true, now: 100 });
  r = notifyTransition(r.memo, { approvals: 1, turnBusy: false, now: 100 + LONG_TASK_MS - 1 });
  assert.deepEqual(r.kinds, [], "short turn stays quiet");
  r = notifyTransition(r.memo, { approvals: 0, turnBusy: true, now: 1000 });
  r = notifyTransition(r.memo, { approvals: 0, turnBusy: false, now: 1000 + LONG_TASK_MS });
  assert.deepEqual(r.kinds, ["task_done"]);
});
