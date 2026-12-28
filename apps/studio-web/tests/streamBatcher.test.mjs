import assert from "node:assert/strict";
import { test } from "node:test";
import { STREAM_BATCH_INTERVAL_MS, StreamDeltaBatcher } from "../src/streamBatcher.ts";

function createHarness() {
  let now = 1000;
  let nextTimerId = 1;
  let nextFrameId = 1;
  const timers = new Map();
  const frames = new Map();
  const flushes = [];

  const batcher = new StreamDeltaBatcher({
    intervalMs: STREAM_BATCH_INTERVAL_MS,
    now: () => now,
    scheduleTimeout: (cb, ms) => {
      const id = nextTimerId++;
      timers.set(id, { cb, at: now + ms });
      return id;
    },
    clearScheduledTimeout: (id) => {
      timers.delete(id);
    },
    scheduleFrame: (cb) => {
      const id = nextFrameId++;
      frames.set(id, cb);
      return id;
    },
    cancelFrame: (id) => {
      frames.delete(id);
    },
    onFlush: (deltas, latestSeq) => {
      flushes.push({ entries: [...deltas.entries()], latestSeq, at: now });
    }
  });

  const runFrames = () => {
    const callbacks = [...frames.values()];
    frames.clear();
    for (const cb of callbacks) cb();
  };

  const advance = (ms) => {
    now += ms;
    for (const [id, entry] of [...timers.entries()]) {
      if (entry.at <= now) {
        timers.delete(id);
        entry.cb();
      }
    }
    runFrames();
  };

  return { batcher, flushes, timers, frames, runFrames, advance, getNow: () => now };
}

test("rapid chat_stream_delta chunks coalesce into a single 32ms rAF commit", () => {
  const h = createHarness();
  for (let i = 1; i <= 50; i++) {
    h.batcher.append("msg-1", `tok${i} `, i);
  }
  assert.equal(h.flushes.length, 0);
  assert.equal(h.frames.size, 1);

  h.runFrames();
  assert.equal(h.flushes.length, 1);
  assert.equal(h.flushes[0].latestSeq, 50);
  assert.equal(h.flushes[0].entries.length, 1);
  assert.ok(h.flushes[0].entries[0][1].startsWith("tok1 tok2 "));
  assert.ok(h.flushes[0].entries[0][1].endsWith("tok50 "));

  // Subsequent chunks inside the 32ms window wait until 32ms has elapsed.
  h.batcher.append("msg-1", "a", 51);
  h.batcher.append("msg-1", "b", 52);
  h.advance(16);
  assert.equal(h.flushes.length, 1);
  h.advance(16);
  assert.equal(h.flushes.length, 2);
  assert.deepEqual(h.flushes[1].entries, [["msg-1", "ab"]]);
  assert.equal(h.flushes[1].latestSeq, 52);
});

test("flushNow delivers buffered deltas synchronously and cancels pending timers/rAF", () => {
  const h = createHarness();
  h.batcher.append("msg-1", "hello ", 10);
  h.batcher.append("msg-1", "world", 11);
  assert.equal(h.flushes.length, 0);

  // Terminal event (chat_message / chat_done / chat_error / chat_cancelled) flushes immediately.
  h.batcher.flushNow();
  assert.equal(h.flushes.length, 1);
  assert.deepEqual(h.flushes[0].entries, [["msg-1", "hello world"]]);
  assert.equal(h.flushes[0].latestSeq, 11);
  assert.equal(h.timers.size, 0);
  assert.equal(h.frames.size, 0);

  // Flushing when empty is a no-op.
  h.batcher.flushNow();
  assert.equal(h.flushes.length, 1);
});

test("discard drops a single message or clears all pending deltas on scope switch", () => {
  const h = createHarness();
  h.batcher.append("msg-a", "keep", 1);
  h.batcher.append("msg-b", "drop", 2);
  h.batcher.discard("msg-b");
  h.batcher.flushNow();
  assert.equal(h.flushes.length, 1);
  assert.deepEqual(h.flushes[0].entries, [["msg-a", "keep"]]);

  h.batcher.append("msg-old", "stale", 3);
  h.batcher.discard();
  assert.equal(h.batcher.hasPending(), false);
  h.advance(100);
  assert.equal(h.flushes.length, 1);
});
