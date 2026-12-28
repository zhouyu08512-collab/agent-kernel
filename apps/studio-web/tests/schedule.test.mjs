import assert from "node:assert/strict";
import { test } from "node:test";
import { nextModel, readChoices, withChoice } from "../src/scheduleRules.ts";

const choice = (modelId, provider = "p1") => ({ provider, accountSlot: "a", modelId, effort: "high" });

test("manual never chooses, not even in a thread that has a saved choice", () => {
  assert.equal(nextModel("manual", choice("x"), choice("x"), undefined).kind, "keep");
  assert.equal(nextModel("manual", choice("y"), choice("x"), choice("x")).kind, "keep");
});

test("a new thread asks once and then keeps its model", () => {
  assert.equal(nextModel("balanced", choice("x"), choice("x"), undefined).kind, "ask");
  assert.equal(nextModel("balanced", choice("z"), choice("z"), choice("z")).kind, "keep");
});

test("what the user picked by hand wins", () => {
  assert.equal(nextModel("quality", choice("y"), choice("x"), undefined).kind, "remember");
  assert.equal(nextModel("quality", choice("y"), choice("x"), choice("x")).kind, "remember");
  const sameModelOtherEffort = { ...choice("x"), effort: "low" };
  assert.equal(nextModel("quality", sameModelOtherEffort, choice("x"), undefined).kind, "remember");
});

test("only the most recent threads are kept, and a thread chosen again counts as recent", () => {
  let saved = {};
  for (let i = 0; i < 300; i++) saved = withChoice(saved, `t-${i}`, choice("x"));
  saved = withChoice(saved, "t-0", choice("y"));
  saved = withChoice(saved, "t-new", choice("x"));
  assert.equal(Object.keys(saved).length, 300);
  assert.equal(saved["t-0"].modelId, "y");
  assert.equal(saved["t-1"], undefined);
});

test("damaged saved choices are ignored one by one", () => {
  const good = choice("x");
  assert.deepEqual(readChoices(JSON.stringify({ good, bad: { provider: 1 }, none: null })), { good });
  for (const raw of [null, "", "{", "[]", "null", "3"]) assert.deepEqual(readChoices(raw), {});
});

test("a choice saved for the removed local channel is forgotten, so an old thread can still be used", () => {
  const good = choice("x");
  const raw = JSON.stringify({ old: choice("partner-local-planner", "local_partner"), kept: good });
  assert.deepEqual(readChoices(raw), { kept: good });
});
