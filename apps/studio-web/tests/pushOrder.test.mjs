import assert from "node:assert/strict";
import { test } from "node:test";
import { PushOrder, stopsSpeech } from "../src/pushOrder.ts";

const push = (seq, event_type = "chat_stream_delta", more = {}) => ({ seq, event_type, payload: {}, ...more });

test("events a stop overtook are still handled, and the position ends where the stream ends", () => {
  const order = new PushOrder();
  let at = 10;
  const seen = [];
  for (const p of [push(13, "control_stop", { preempt: true }), push(11), push(12), push(13, "control_stop"), push(12)]) {
    const next = order.admit(p, at);
    if (next === null) continue;
    seen.push(p.seq);
    at = next;
  }
  assert.deepEqual(seen, [13, 11, 12, 13]);
  assert.equal(at, 13);
});

test("an urgent copy never moves the position, so a reconnect asks for what it overtook", () => {
  const order = new PushOrder();
  assert.equal(order.admit(push(99, "control_stop", { preempt: true }), 10), 10);
  assert.equal(order.admit(push(9, "mcp_confirmation_requested", { preempt: true }), 10), 10);
  assert.equal(order.admit(push(10), 10), null);
});

test("speech queued before a stop stays silent, later speech plays", () => {
  const order = new PushOrder();
  order.halt(20);
  order.halt(15);
  assert.equal(order.isHalted(19), true);
  assert.equal(order.isHalted(21), false);
  assert.equal(stopsSpeech(push(1, "control_stop"), false), true);
  assert.equal(stopsSpeech(push(1, "estop_state", { payload: { engaged: true } }), false), false);
  assert.equal(stopsSpeech(push(1, "estop_state", { payload: { engaged: false } }), true), false);
  assert.equal(stopsSpeech(push(1, "chat_cancelled"), false), false);
  assert.equal(stopsSpeech(push(1, "chat_cancelled"), true), true);
});
