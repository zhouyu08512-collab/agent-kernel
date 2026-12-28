import { test } from "node:test";
import assert from "node:assert/strict";
import { DiveFollowups, receiptText } from "../src/diveFollowups.ts";

const ack = { continuation_ready: true, dive_id: "hd-123" };
test("补充等到同一独立任务的已记录回执，合并按顺序仅发送一次", () => {
  const q = new DiveFollowups();
  q.begin("a");
  assert.equal(q.add("a","改为步行"), true);
  assert.equal(q.take("a"), null);
  q.finish("b",ack);
  assert.equal(q.take("a"), null);
  assert.equal(q.add("a","上限二十分钟"), true);
  q.finish("a",ack);
  assert.deepEqual(q.take("a"), { text: "改为步行\n上限二十分钟", after: "hd-123" });
  assert.equal(q.take("a"), null);
});
test("切换、清除、急停和中断丢弃旧补充，迟到回执不恢复旧操作", () => {
  for (const error of ["aborted:emergency_stop_active", "estop_engaged", "double_escape", "hyperdive_halted", "interrupted", "dive_session_changed"]) {
    const q = new DiveFollowups();
    q.begin("a");
    assert.equal(q.add("b","另一项目"), false);
    q.add("a","旧补充");
    q.finish("a",{...ack,error});
    q.finish("a",ack);
    assert.equal(q.take("a"), null);
    q.begin("a");q.add("a","旧补充");q.reset();q.finish("a",ack);
    assert.equal(q.take("a"),null);
  }
});
test("缺少可承接回执或超长，保留为草稿，禁止自动重发", () => {
  for (const receipt of [{},{...ack,journal_error:true},{dive_id:"hd-123"},{continuation_ready:true},ack]) {
    const text = receipt === ack ? "长".repeat(401):"补充";
    const q = new DiveFollowups();
    q.begin("a");q.add("a",text);q.finish("a",receipt);
    assert.deepEqual(q.take("a"),{text});
  }
});

test("空白应用名称和收据不能用作证据，空白任务编号不能触发接续", () => {
  for (const value of ["", " ", "\n\t", "\u3000", 123, {}, null, undefined]) {
    assert.equal(receiptText(value), "");
  }
  assert.equal(receiptText("  备忘录  "), "备忘录");
  const q = new DiveFollowups();
  q.begin("session");
  q.add("session", "补充任务");
  q.finish("session", { ...ack, dive_id: "  " });
  assert.deepEqual(q.take("session"), { text: "补充任务" });
});
