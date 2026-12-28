import test from "node:test";
import assert from "node:assert/strict";
import {
  __resetRecorderForTests,
  __setRecorderClockForTests,
  getRecorderSnapshot,
  noteActivity,
  startRecording,
  stopRecording,
  takeFinished,
} from "../src/activeRecorder.ts";

test("recorder binds to one trial, survives without a component, and cuts the tail at stop", () => {
  __resetRecorderForTests();
  let now = 1_000_000;
  __setRecorderClockForTests(() => now);
  assert.equal(startRecording("a", "q1 · AK 完整"), true);
  assert.equal(startRecording("b", "q2"), false, "only one trial at a time");
  assert.equal(getRecorderSnapshot().targetLabel, "q1 · AK 完整");
  noteActivity();
  now += 2_000;
  noteActivity();
  now += 1_000;
  const out = stopRecording();
  assert.deepEqual(out, [{ start_ms: 1_000_000, end_ms: 1_003_000 }], "tail is cut to the stop moment");
  assert.deepEqual(getRecorderSnapshot().finished.a, out);
  assert.equal(getRecorderSnapshot().targetId, null);
  takeFinished("a");
  assert.equal(getRecorderSnapshot().finished.a, undefined);
});

test("idle gap over a minute starts a new interval and nothing counts before input", () => {
  __resetRecorderForTests();
  let now = 0;
  __setRecorderClockForTests(() => now);
  noteActivity();
  assert.equal(getRecorderSnapshot().activeMs, 0, "no target, no time");
  startRecording("a", "x");
  now = 10_000;
  noteActivity();
  now = 200_000;
  noteActivity();
  now = 300_000;
  const out = stopRecording();
  assert.equal(out.length, 2);
  assert.equal(out.reduce((s, i) => s + i.end_ms - i.start_ms, 0), 10_000);
});
