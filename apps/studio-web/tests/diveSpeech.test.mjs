import assert from "node:assert/strict";
import { test } from "node:test";
import { DiveReplies } from "../src/diveSpeech.ts";
import { DiveFollowups } from "../src/diveFollowups.ts";

const receipt = {
  ok: true, dive_id: "verified", continuation_ready: true,
  evidence_audit: { ok: true, finished: true, unconfirmed_releases: 0, verified_steps: 1 },
  result: { outcome: { completed: true, reviewed_result: "private text", stop_reason: "done_with_observation" } }
};

function setup() {
  const replies = new DiveReplies();
  const heard = [];
  replies.subscribe((line) => heard.push(line));
  return { replies, heard };
}

test("only an accepted, reviewed receipt can announce completion and never speaks raw content", () => {
  const { replies, heard } = setup();
  const speech = replies.begin();
  replies.report(undefined, receipt, true);
  replies.report(speech, { pending: { project_id: "private", thread_id: "private" } });
  replies.report(speech, receipt, true);
  replies.report(speech, receipt, true);
  replies.report(replies.begin(), { ok: false, error: "private error" });
  assert.deepEqual(heard, ["这一步需要你确认，请查看桌面任务。", "桌面任务已完成，结果已核对。", "桌面任务没有完成，请查看任务详情。"]);
});

test("no completion from an unaccepted result, no proof, broken audit, dry run or interruption", () => {
  const { replies, heard } = setup();
  replies.report(replies.begin(), receipt, false);
  replies.report(replies.begin(), { ...receipt, result: { outcome: { completed: true } } }, true);
  replies.report(replies.begin(), { ...receipt, evidence_audit: { ok: false } }, true);
  replies.report(replies.begin(), { ...receipt, result: { dry_run: true } }, true);
  replies.report(replies.begin(), { error: "estop_engaged" });
  assert.equal(heard.length, 3);
  assert.ok(heard.every((text) => text.includes("无法核实")));
});

test("barge in, replacement, End and a new listening session invalidate old announcements", () => {
  const { replies, heard } = setup();
  const old = replies.begin();
  replies.interrupt();
  replies.report(old, receipt, true);
  const superseded = replies.begin();
  const ended = replies.begin();
  replies.report(superseded, receipt, true);
  replies.end();
  replies.begin();
  replies.report(ended, receipt, true);
  assert.deepEqual(heard, []);
});

test("End discards only unsubmitted spoken supplements, leaving typed instructions intact", () => {
  const { replies } = setup();
  const queue = new DiveFollowups();
  queue.begin("fence");
  queue.add("fence", "typed");
  queue.add("fence", "old speech", replies.begin());
  replies.end();
  queue.finish("fence", receipt);
  assert.deepEqual(queue.take("fence"), { text: "typed", after: "verified" });
  queue.begin("fence");
  const fresh = replies.begin();
  queue.add("fence", "new speech", fresh);
  queue.finish("fence", receipt);
  assert.equal(queue.take("fence").speech, fresh);
});

test("a frontmost-window receipt announces the window check only", () => {
  const { replies, heard } = setup();
  replies.report(replies.begin(), {
    ...receipt,
    evidence_audit: { ...receipt.evidence_audit, foreground_verified: true, verified_steps: 0 },
    result: { outcome: { completed: true, stop_reason: "foreground_verified" } }
  }, true);
  assert.deepEqual(heard, ["已确认目标窗口在前台，未执行应用内操作。"]);
});

test("blank or malformed receipt fields are never read as a verified result", () => {
  const { replies, heard } = setup();
  for (const value of ["   ", 1, {}, null]) {
    replies.report(replies.begin(), { ...receipt, dive_id: value }, true);
    replies.report(replies.begin(), { ...receipt, result: {
      outcome: { ...receipt.result.outcome, reviewed_result: value }
    } }, true);
    replies.report(replies.begin(), { ...receipt, result: {
      ...receipt.result, display_check: { matched: true, expected: value }
    } }, true);
  }
  assert.equal(heard.length, 12);
  assert.ok(heard.every((text) => text.includes("无法核实")));
});
