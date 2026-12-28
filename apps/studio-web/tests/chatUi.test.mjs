import assert from "node:assert/strict";
import { test } from "node:test";
import { applyCompletion, botItems, findTrigger, groupCommand, parseRule, slashItems } from "../src/completion.ts";
import { clampRail } from "../src/layout.ts";
import { createMascot, easeEnergy, isActive } from "../src/lumicoreScheduler.ts";
import { linkTarget, parseMarkdown } from "../src/markdown.ts";
import { placeMenu } from "../src/menuPosition.ts";
import { buildNameplate } from "../src/nameplate.ts";

const paragraph = (text) => parseMarkdown(text)[0].children;

test("斜杠命令只在开头触发，@ 不误伤邮箱", () => {
  assert.deepEqual(findTrigger("/pl", 3), { kind: "slash", query: "pl", start: 0, end: 3 });
  assert.equal(findTrigger("看 /pl", 5), null);
  assert.equal(findTrigger("a@b.com", 7), null);
  assert.deepEqual(findTrigger("请@工程", 4), { kind: "mention", query: "工程", start: 1, end: 4 });
  assert.equal(findTrigger("@工程师 看", 6), null);
});

test("补全只替换触发片段并给出光标位置", () => {
  const trigger = findTrigger("请@工 看看", 3);
  assert.deepEqual(applyCompletion("请@工 看看", trigger, "@工程师"), { text: "请@工程师 看看", caret: 5 });
  assert.deepEqual(slashItems("pl", false).map((i) => i.label), ["/plan"]);
  assert.deepEqual(botItems([{ id: "engineer", display_name: "工程师" }], "ENG").map((i) => i.insert), ["@工程师 "]);
  assert.equal(parseRule("/rule 只用中文"), "只用中文");
  assert.equal(parseRule("/rule"), null);
});

test("a one-to-one thread offers no command for several bots, and one typed by hand is recognised", () => {
  const names = (direct) => slashItems("", direct).map((i) => i.label);
  assert.deepEqual(names(false).filter((n) => !names(true).includes(n)), ["/swarm", "/compare"]);
  assert.deepEqual(["/swarm", " /Compare 看看 ", "/swarm\n看看"].map(groupCommand), ["parallel", "independent", "parallel"]);
  assert.deepEqual(["/plan", "/swarmy", "/swarm.md", "说说 /swarm", "swarm", ""].map(groupCommand), Array(6).fill(undefined));
});

test("价格不当公式，公式按行内和块级区分", () => {
  assert.deepEqual(paragraph("价格 $5 和 $6"), [{ type: "text", text: "价格 $5 和 $6" }]);
  assert.deepEqual(paragraph("$E=mc^2$"), [{ type: "math", text: "E=mc^2", display: false }]);
  assert.deepEqual(parseMarkdown("$$\nx\n$$"), [{ type: "math", text: "x" }]);
});

test("HTML 按原文显示，不进入解析结果的标签", () => {
  assert.deepEqual(parseMarkdown("<script>alert(1)</script>"), [
    { type: "paragraph", children: [{ type: "text", text: "<script>alert(1)</script>" }] }
  ]);
  assert.deepEqual(paragraph("a &lt;b&gt; `&amp;`"), [
    { type: "text", text: "a <b> " },
    { type: "code", text: "&amp;" }
  ]);
});

test("危险链接拦截，外链标明主机", () => {
  for (const bad of ["javascript:alert(1)", "JaVaScRiPt:alert(1)", "data:text/html,x", "file:///etc/passwd", "//evil.test/a"]) {
    assert.equal(linkTarget(bad).kind, "blocked", bad);
  }
  assert.equal(linkTarget("src/lib.rs").kind, "local");
  assert.equal(linkTarget("https://user@evil.test/openai.com").host, "evil.test");
});

const base = {
  provider: "codex_app_server",
  account_label: "工作号",
  model_requested: "gpt-6",
  model_confirmed: null,
  effort_requested: "high",
  effort_confirmed: null,
  receipt_confirmation: "unconfirmed"
};

test("名牌：没有回执就写未确认，不拿请求值冒充", () => {
  const plate = buildNameplate(base);
  assert.deepEqual(plate.parts, ["Codex 工作号", "模型未确认"]);
  assert.equal(plate.tone, "warn");
  const claimed = buildNameplate({ ...base, model_confirmed: "gpt-6" });
  assert.ok(claimed.parts.includes("模型未确认"));
  const confirmed = buildNameplate({ ...base, model_confirmed: "gpt-6", receipt_confirmation: "confirmed" });
  assert.deepEqual(confirmed.parts, ["Codex 工作号", "gpt-6"]);
  const mismatch = buildNameplate({ ...base, model_confirmed: "other", receipt_confirmation: "mismatch_blocked" });
  assert.equal(mismatch.tone, "danger");
});

test("菜单始终在视口内，下方不够时向上开", () => {
  const viewport = { width: 390, height: 800 };
  const up = placeMenu({ left: 300, top: 740, bottom: 770, width: 80 }, viewport, 320, 400);
  assert.equal(up.top, undefined);
  assert.ok(up.left >= 12 && up.left + up.minWidth <= 378);
  const down = placeMenu({ left: 0, top: 20, bottom: 50, width: 80 }, viewport, 900, 400);
  assert.equal(down.bottom, undefined);
  assert.ok(down.left + down.minWidth <= 378);
});

test("拖拽侧栏时给对话区留出空间", () => {
  assert.equal(clampRail("right", 9999, 1440, 200), 980);
  assert.equal(clampRail("right", 700, 1180, 200), 700);
  assert.equal(clampRail("left", 10, 1440, 360), 240);
  assert.equal(clampRail("left", 168, 1440, 360), 240);
  assert.equal(clampRail("left", 280, 1440, 360), 280);
});

test("头像空闲时能量归零，隐藏时不算活动", () => {
  const mascot = createMascot(null, 28, {}, "idle", false);
  assert.equal(isActive(mascot, 10_000, 0), false);
  assert.equal(isActive({ ...mascot, mode: "working" }, 10_000, 0), true);
  assert.equal(isActive({ ...mascot, mode: "working", visible: false }, 10_000, 0), false);
  let energy = 1;
  for (let i = 0; i < 200; i++) energy = easeEnergy(energy, false, 1 / 60);
  assert.equal(energy, 0);
});
