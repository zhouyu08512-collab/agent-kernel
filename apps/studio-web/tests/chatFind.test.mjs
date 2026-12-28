import test from "node:test";
import assert from "node:assert/strict";
import { closeChatFind, countLabel, isChatFindOpen, chatFindSnapshot, locate, matchOffsets, openChatFind, restoreIndex, stepIndex } from "../src/chatFind.ts";

test("matchOffsets is case-insensitive, non-overlapping and capped", () => {
  assert.deepEqual(matchOffsets("Foo foo FOO", "foo"), [0, 4, 8]);
  assert.deepEqual(matchOffsets("aaaa", "aa"), [0, 2]);
  assert.deepEqual(matchOffsets("abc", "  "), []);
  assert.deepEqual(matchOffsets("x x x x", "x", 2), [0, 2]);
  assert.deepEqual(matchOffsets("中文查找中文", "中文"), [0, 4]);
});

test("locate maps joined offsets across text nodes", () => {
  assert.deepEqual(locate([3, 4], 2, 3), { startNode: 0, startOffset: 2, endNode: 1, endOffset: 2 });
  assert.deepEqual(locate([5], 0, 5), { startNode: 0, startOffset: 0, endNode: 0, endOffset: 5 });
  assert.equal(locate([2], 1, 5), null);
});

test("stepIndex wraps and starts from the right end", () => {
  assert.equal(stepIndex(-1, 3, 1), 0);
  assert.equal(stepIndex(-1, 3, -1), 2);
  assert.equal(stepIndex(2, 3, 1), 0);
  assert.equal(stepIndex(0, 3, -1), 2);
  assert.equal(stepIndex(0, 0, 1), -1);
});

test("restoreIndex keeps the current hit while content streams", () => {
  const keys = ["msg-a#0", "msg-b#0", "msg-b#1"];
  assert.equal(restoreIndex(keys, "msg-b#1"), 2);
  assert.equal(restoreIndex(keys, "msg-b#5"), 1);
  assert.equal(restoreIndex(keys, "msg-z#0"), 0);
  assert.equal(restoreIndex(keys, null), -1);
  assert.equal(restoreIndex([], "msg-a#0"), -1);
});

test("countLabel and open state", () => {
  assert.equal(countLabel(-1, 0, false), "无结果");
  assert.equal(countLabel(-1, 4, false), "共 4 处");
  assert.equal(countLabel(1, 2000, true), "2/2000+");
  openChatFind();
  assert.equal(isChatFindOpen(chatFindSnapshot()), true);
  closeChatFind();
  assert.equal(isChatFindOpen(chatFindSnapshot()), false);
});

import { hasPendingPreview, previewablePath, requestPreview, takePreview } from "../src/previewRequest.ts";

test("previewablePath accepts workspace documents only", () => {
  assert.equal(previewablePath("./docs/a.md#top"), "docs/a.md");
  assert.equal(previewablePath("docs/my%20note.md?x=1"), "docs/my note.md");
  assert.equal(previewablePath("img/a.PNG"), "img/a.PNG");
  for (const bad of ["../a.md", "docs/../../a.md", "%2e%2e/a.md", "/etc/a.md", "#anchor", "src/main.rs", "file:a.md", "%zz.md"]) {
    assert.equal(previewablePath(bad), null, bad);
  }
});

test("a preview request is taken exactly once", () => {
  requestPreview("docs/a.md");
  assert.equal(hasPendingPreview(), true);
  assert.equal(takePreview(), "docs/a.md");
  assert.equal(takePreview(), null);
  assert.equal(hasPendingPreview(), false);
});

import { groupMembers } from "../src/groupMembers.ts";

test("groupMembers puts the owner first and dedupes by first reply", () => {
  assert.deepEqual(groupMembers("partner", ["coder", "partner", "reviewer", "coder"]), ["partner", "coder", "reviewer"]);
  assert.deepEqual(groupMembers(undefined, []), []);
});

import { isRunnableSkip, latestForThread, OUTCOME_TEXT } from "../src/autoReview.ts";
import { EN } from "../src/en.ts";

test("every automatic review outcome has a sentence in both languages", () => {
  for (const code of ["wait_stopped", "wait_expired", "auto_off", "estop_engaged", "shutting_down", "plan_mode", "turn_failed", "uncommitted_changes", "no_other_vendor", "manual_review_running", "auto_review_running", "started", "passed", "failed", "error"]) {
    assert.ok(OUTCOME_TEXT[code], code);
    assert.ok(Object.hasOwn(EN, OUTCOME_TEXT[code]), code);
  }
  assert.equal(isRunnableSkip("auto_off"), true);
  assert.equal(isRunnableSkip("no_other_vendor"), false);
  const events = [{ event_id: 2, thread_id: "b" }, { event_id: 1, thread_id: "a" }];
  assert.equal(latestForThread(events, "a").event_id, 1);
  assert.equal(latestForThread(events, "z"), null);
});
