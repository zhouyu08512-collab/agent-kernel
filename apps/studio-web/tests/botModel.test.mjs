import assert from "node:assert/strict";
import { test } from "node:test";
import { answeringBots, answersTogether, bindingOf, boundFields, groupModeOf, lastReplyBy, mentionedBots, modelsFor, pickOf, repick } from "../src/botModel.ts";

const model = (id, ...efforts) => ({ model_id: id, display_name: id.toUpperCase(), supported_efforts: efforts });
const accounts = [
  { slot_id: "a", label: "A", provider_key: "codex_app_server", discovered_models: [model("x1", "low", "high"), model("x2", "low", "medium")] },
  { slot_id: "b", label: "B", provider_key: "codex_app_server", discovered_models: [model("x2", "low", "medium"), model("x3")] },
  { slot_id: "c", label: "C", provider_key: "claude_stream_json", discovered_models: [] }
];
const asked = { provider: "gemini_cli", accountSlot: "", modelId: "asked", effort: "low" };
const bot = (id, extra = {}) => ({ id, display_name: `${id}名`, ...extra });
const roster = [bot("partner"), bot("architect"), bot("critic"), bot("writer")];

test("a bound role shows its own account, model and depth", () => {
  const whole = bindingOf(bot("w", { bound_provider: "codex_app_server", bound_account_slot: "a", bound_model_id: "x1", bound_effort: "high" }), accounts, asked);
  assert.deepEqual(whole, {
    choice: { provider: "codex_app_server", accountSlot: "a", modelId: "x1", effort: "high" },
    modelName: "X1",
    accountMissing: false
  });
  const noDepth = bindingOf(bot("w", { bound_provider: "claude_stream_json", bound_model_id: "m" }), accounts, asked);
  assert.equal(noDepth.choice.effort, "low");
  assert.equal(noDepth.choice.accountSlot, "");
});

test("half a binding is none, and a deleted account is reported instead of hidden", () => {
  assert.equal(bindingOf(bot("w", { bound_model_id: "typed" }), accounts, asked), null);
  assert.equal(bindingOf(bot("w", { bound_account_slot: "a", bound_provider: "codex_app_server" }), accounts, asked), null);
  assert.equal(bindingOf(bot("w", { bound_effort: "max" }), accounts, asked), null);
  assert.equal(bindingOf(bot("w", { bound_provider: "local_partner", bound_model_id: "partner-local-planner" }), accounts, asked), null);
  assert.equal(bindingOf(bot("w", { bound_account_slot: "gone", bound_model_id: "x1" }), accounts, asked).accountMissing, true);
});

test("names in the text are read the way the server reads them", () => {
  assert.deepEqual(mentionedBots("@writer，@Critic 看一下 @writer", roster), ["writer", "critic"]);
  assert.deepEqual(mentionedBots("请(@writer名)和@critic", roster), ["writer"]);
  assert.deepEqual(mentionedBots("mail@writer.com @src/main.rs @nobody", roster), []);
  assert.deepEqual(mentionedBots("一、@writer|@critic", roster), ["writer", "critic"]);
});

test("who answers follows target, names, owner, last reply and default in that order", () => {
  const thread = { channel_kind: "team", active_bot_id: "critic", has_explicit_owner: true, group_mode: "mentions" };
  const who = (extra) =>
    answeringBots({ text: "hi", target: "", thread, roster, lastReplyBy: "writer", teamDefault: "partner", ...extra });
  assert.deepEqual(who({ text: "@writer hi", target: "architect" }), ["architect"]);
  assert.deepEqual(who({ text: "@writer @critic hi" }), ["writer", "critic"]);
  assert.deepEqual(who({}), ["critic"]);
  assert.deepEqual(who({ thread: { ...thread, has_explicit_owner: false } }), ["writer"]);
  assert.deepEqual(who({ thread: { ...thread, has_explicit_owner: false }, lastReplyBy: undefined }), ["partner"]);
  assert.deepEqual(who({ thread: { ...thread, group_mode: "parallel" }, text: "@writer" }), ["architect", "critic"]);
  assert.deepEqual(who({ thread: { ...thread, channel_kind: "direct" }, text: "@writer" }), ["critic"]);
  for (const group_mode of ["parallel", "sequential", "independent"]) {
    const direct = { ...thread, channel_kind: "direct", group_mode };
    assert.deepEqual(who({ thread: direct, text: "@writer @partner" }), ["critic"], group_mode);
    assert.equal(answersTogether(groupModeOf(direct)), false, group_mode);
    assert.equal(groupModeOf({ ...direct, channel_kind: "team" }), group_mode);
  }
  assert.equal(groupModeOf(undefined), "mentions");
});

test("an edit counts only the replies before the edited message", () => {
  const said = (message_id, role, bot_id) => ({ message_id, role, bot_id });
  const talk = [said("1", "user", "partner"), said("2", "assistant", "writer"), said("3", "user", "partner"), said("4", "assistant", "critic")];
  assert.equal(lastReplyBy(talk), "critic");
  assert.equal(lastReplyBy(talk, "3"), "writer");
  assert.equal(lastReplyBy(talk, "1"), undefined);
  assert.equal(lastReplyBy([]), undefined);
});

test("each level of the form follows from the one above it", () => {
  const start = pickOf(null);
  assert.deepEqual(start, { account: "", model: "", effort: "" });
  const first = repick(start, { account: "slot:a" }, accounts);
  assert.deepEqual(first, { account: "slot:a", model: "x1", effort: "" });
  const deep = repick(first, { effort: "high" }, accounts);
  assert.deepEqual(repick(deep, { model: "x2" }, accounts), { account: "slot:a", model: "x2", effort: "medium" });
  assert.deepEqual(repick(deep, { account: "slot:b" }, accounts), { account: "slot:b", model: "x2", effort: "medium" });
  assert.deepEqual(repick(deep, { account: "" }, accounts), { account: "", model: "", effort: "" });
});

test("what the form saves is a whole binding or none", () => {
  const saved = boundFields({ account: "slot:a", model: "x1", effort: "" }, accounts);
  assert.deepEqual(saved, { bound_provider: "codex_app_server", bound_account_slot: "a", bound_model_id: "x1", bound_effort: undefined });
  assert.deepEqual(boundFields({ account: "slot:gone", model: "x1", effort: "" }, accounts), {});
  assert.deepEqual(boundFields({ account: "", model: "", effort: "" }, accounts), {});
  assert.equal(boundFields({ account: "login:claude_stream_json", model: "m", effort: "low" }, accounts).bound_account_slot, undefined);
  const again = pickOf(bot("w", { ...saved, bound_effort: "low" }));
  assert.deepEqual(again, { account: "slot:a", model: "x1", effort: "low" });
});

test("a default sign-in offers what the accounts of that vendor reported", () => {
  assert.deepEqual(modelsFor("codex_app_server", "", accounts).map((m) => m.model_id), ["x1", "x2", "x3"]);
  assert.deepEqual(modelsFor("claude_stream_json", "c", accounts), []);
  const typed = repick(pickOf(null), { account: "slot:c" }, accounts);
  assert.equal(typed.model, "claude-sonnet-4-5");
  assert.deepEqual(repick({ ...typed, model: "my-model" }, { effort: "max" }, accounts), { account: "slot:c", model: "my-model", effort: "max" });
  assert.deepEqual(modelsFor("auto", "", accounts), []);
});

test("grouped ACP models match effort-specific model IDs in bindingOf and repick", () => {
  const groupedAccounts = [
    {
      slot_id: "agy",
      label: "AGY",
      provider_key: "antigravity_acp",
      discovered_models: [
        {
          model_id: "gemini-2.5-pro-high",
          display_name: "Gemini 2.5 Pro",
          supported_efforts: ["low", "medium", "high", "xhigh"],
          default_effort: "high",
          effort_model_ids: {
            low: "gemini-2.5-pro-low",
            medium: "gemini-2.5-pro-medium",
            high: "gemini-2.5-pro-high",
            xhigh: "gemini-2.5-pro-xhigh"
          }
        }
      ]
    }
  ];
  const bound = bindingOf(
    bot("w", {
      bound_provider: "antigravity_acp",
      bound_account_slot: "agy",
      bound_model_id: "gemini-2.5-pro-xhigh",
      bound_effort: "xhigh"
    }),
    groupedAccounts,
    asked
  );
  assert.equal(bound?.modelName, "Gemini 2.5 Pro");
  assert.equal(bound?.choice.modelId, "gemini-2.5-pro-xhigh");

  const start = repick(pickOf(null), { account: "slot:agy" }, groupedAccounts);
  assert.equal(start.model, "gemini-2.5-pro-high");
  const moved = repick(start, { effort: "xhigh" }, groupedAccounts);
  assert.equal(moved.model, "gemini-2.5-pro-xhigh");
  assert.equal(moved.effort, "xhigh");
});
