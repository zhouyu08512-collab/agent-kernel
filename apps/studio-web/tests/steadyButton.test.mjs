import assert from "node:assert/strict";
import { test } from "node:test";
import { shouldHold, STEADY_MS } from "../src/steadyButton.ts";

test("a pointer click right after the button moved is held once", () => {
  assert.equal(shouldHold(1, 1000, 1000 + STEADY_MS - 1), true);
});

test("a pointer click on a button that stayed put goes through", () => {
  assert.equal(shouldHold(1, 1000, 1000 + STEADY_MS), false);
});

test("keyboard and screen reader activation is never held", () => {
  assert.equal(shouldHold(0, 1000, 1000), false);
});
