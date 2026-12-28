import assert from "node:assert/strict";
import { test } from "node:test";
import { mergePending } from "../src/mcpMerge.ts";

test("reloaded cards come back from the server and dedupe with pushed ones", () => {
  const a = { ticket: "a", expires_at_ms: 2000 };
  const b = { ticket: "b", expires_at_ms: 2000 };
  const out = mergePending([a, b], [{ ...a }], 1000);
  assert.deepEqual(out.map((c) => c.ticket).sort(), ["a", "b"]);
});

test("expired cards are never offered for approval", () => {
  const out = mergePending([{ ticket: "x", expires_at_ms: 999 }], [{ ticket: "y", expires_at_ms: 1000 }], 1000);
  assert.equal(out.length, 0);
});

test("cards keep a stable order: oldest first, new ones at the end", () => {
  const old = { ticket: "zz", expires_at_ms: 5000 };
  const mid = { ticket: "aa", expires_at_ms: 6000 };
  const fresh = { ticket: "mm", expires_at_ms: 7000 };
  assert.deepEqual(mergePending([fresh, mid], [old], 1000).map((c) => c.ticket), ["zz", "aa", "mm"]);
  assert.deepEqual(mergePending([mid, old], [fresh], 1000).map((c) => c.ticket), ["zz", "aa", "mm"]);
});
