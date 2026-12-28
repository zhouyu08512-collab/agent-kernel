import assert from "node:assert/strict";
import { test } from "node:test";
import { groupThreads } from "../src/railThreads.ts";

const thread = (id, over = {}) => ({ thread_id: id, channel_kind: "team", active_bot_id: "partner", pinned: false, created_at_ms: 10, updated_at_ms: 10, ...over });
const ids = (list) => list.map((t) => t.thread_id);

test("最早的群聊话题是项目总群，其余排在它下面", () => {
  const { team } = groupThreads([thread("b", { created_at_ms: 20, updated_at_ms: 90 }), thread("a"), thread("c", { created_at_ms: 30, updated_at_ms: 95 })], []);
  assert.equal(team.main.thread_id, "a");
  assert.deepEqual(ids(team.children), ["c", "b"]);
});

test("置顶的子话题排在最前", () => {
  const { team } = groupThreads([thread("a"), thread("new", { created_at_ms: 20, updated_at_ms: 99 }), thread("pin", { created_at_ms: 21, pinned: true })], []);
  assert.deepEqual(ids(team.children), ["pin", "new"]);
});

test("单聊话题归到自己的 Bot，交接过的群聊仍在总群", () => {
  const direct = thread("d", { channel_kind: "direct", active_bot_id: "engineer" });
  const handedOver = thread("h", { active_bot_id: "engineer", created_at_ms: 40 });
  const { team, bots } = groupThreads([thread("a"), handedOver, direct], ["engineer", "critic"]);
  assert.equal(bots.engineer.main.thread_id, "d");
  assert.deepEqual(ids(team.children), ["h"]);
  assert.equal(bots.critic.main, null);
});

test("Bot 删除后，它的话题还能在总群下面找到", () => {
  const { team, bots } = groupThreads([thread("a"), thread("d", { channel_kind: "direct", active_bot_id: "gone" })], ["engineer"]);
  assert.deepEqual(ids(team.children), ["d"]);
  assert.equal(bots.engineer.main, null);
});
