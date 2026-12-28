import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { botItems } from "../src/completion.ts";
import { BUILTIN_BOTS, botNameIn, nameToSave, threadTitleIn } from "../src/names.ts";

const rust = (path) => readFileSync(new URL(`../../../crates/${path}`, import.meta.url), "utf8");

test("内置角色和服务端的名单一致，英文名就是能点名的 ID", () => {
  const code = rust("orchestrator/src/partner_orchestrator.rs");
  const seeds = code.slice(code.indexOf("let entries: [BuiltinBotSeed"), code.indexOf("BotProfile {\n                id: RoleId"));
  const found = [...seeds.matchAll(/\(\s*"([a-z]+)",\s*"([^"]*[\u4e00-\u9fff][^"]*)",/g)].map((m) => [m[1], m[2]]);
  assert.equal(found.length, 6);
  assert.deepEqual(Object.fromEntries(found), BUILTIN_BOTS);
  for (const [id, name] of found) {
    assert.equal(botNameIn("en", id, name).toLowerCase(), id);
    assert.equal(botNameIn("zh", id, name), name);
  }
});

test("用户取的名字原样显示", () => {
  assert.equal(botNameIn("en", "engineer", "老王"), "老王");
  assert.equal(botNameIn("en", "my_bot", "工程师"), "工程师");
  assert.equal(botNameIn("en", "constructor", "工程师"), "工程师");
  for (const title of ["修登录 #3", "新话题 #3 续", "我的新话题 #3", "新话题", ""]) assert.equal(threadTitleIn("en", title), title);
});

test("服务端自动取的话题名有英文，三种写法都覆盖到", () => {
  const code = rust("studio-server/src/studio_runtime.rs");
  for (const made of ['"默认会话"', 'format!("新话题 #{seq}")', 'format!("分支话题 #{seq}")']) assert.ok(code.includes(made), made);
  assert.deepEqual(["默认会话", "新话题 #12", "分支话题 #3"].map((title) => threadTitleIn("en", title)), ["Default thread", "New thread #12", "Branch #3"]);
  assert.equal(threadTitleIn("zh", "新话题 #12"), "新话题 #12");
});

test("没改名就保存，不会把英文存进去", () => {
  assert.equal(nameToSave("工程师", "Engineer", " Engineer "), "工程师");
  assert.equal(nameToSave("工程师", "Engineer", "Builder "), "Builder");
  assert.equal(nameToSave("默认会话", "Default thread", ""), "");
});

test("点名列表用显示的名字，中文名和 ID 也找得到", () => {
  const bots = [{ id: "engineer", display_name: "工程师" }, { id: "critic", display_name: "验收官" }];
  const inEnglish = (bot) => botNameIn("en", bot.id, bot.display_name);
  for (const query of ["Eng", "工程", "engineer"]) assert.deepEqual(botItems(bots, query, inEnglish).map((i) => i.insert), ["@Engineer "]);
  assert.equal(botItems(bots, "工程")[0].label, "@工程师");
});
