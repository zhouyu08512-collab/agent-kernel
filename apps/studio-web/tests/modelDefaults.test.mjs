import test from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import {
  CLAUDE_FALLBACK_MODELS,
  DEFAULT_MODEL,
  effectiveModelsForAccount,
  modelForAccount,
  startingModel
} from "../src/modelDefaults.ts";

const account = (provider_key, ...ids) => ({ provider_key, discovered_models: ids.map((model_id) => ({ model_id })) });

test("账号自己的模型列表优先于预填型号", () => {
  assert.equal(startingModel("antigravity_acp", account("antigravity_acp", "gemini-2.5-flash", "gemini-2.5-pro")), "gemini-2.5-flash");
  assert.equal(modelForAccount(account("gemini_cli", "auto"), "gemini_cli", "typed-by-hand"), "auto");
});

test("没有列表时使用真实默认型号，虚构模型名不再出现在源码中", () => {
  assert.equal(startingModel("codex_app_server"), "gpt-5.3-codex");
  assert.equal(startingModel("claude_stream_json"), "claude-sonnet-4-5");
  assert.equal(startingModel("antigravity_acp"), "gemini-2.5-pro");
  assert.equal(startingModel("gemini_cli"), "gemini-2.5-pro");
  assert.equal(startingModel("antigravity_acp", account("codex_app_server", "gpt-5.3-codex")), DEFAULT_MODEL.antigravity_acp);
  assert.equal(startingModel("auto"), "");

  const src = new URL("../src/", import.meta.url);
  const fictional = /["'](gpt-6-luna|gemini-4-hydrogen-low|claude-sonnet-5-5|gemini-3\.8-flash|gemini-3-pro)["']/;
  const stale = readdirSync(src).filter((f) => /\.tsx?$/.test(f) && fictional.test(readFileSync(new URL(f, src), "utf8")));
  assert.deepEqual(stale, []);
});

test("Claude 账号在未返回动态列表时自动提供真实可选默认模型，已发现列表始终优先", () => {
  const fallback = effectiveModelsForAccount("claude_stream_json", []);
  assert.deepEqual(fallback, CLAUDE_FALLBACK_MODELS);
  assert.ok(fallback.some((m) => m.model_id === "claude-sonnet-4-5"));

  const live = [{ model_id: "claude-opus-4-1", display_name: "Claude Opus 4.1", supported_efforts: ["high"] }];
  assert.deepEqual(effectiveModelsForAccount("claude_stream_json", live), live);
  assert.deepEqual(effectiveModelsForAccount("codex_app_server", []), []);
});

test("换到没有列表的账号：同一家保留手填型号，换厂商时不带走上一家的型号", () => {
  assert.equal(modelForAccount(account("codex_app_server"), "codex_app_server", "my-model"), "my-model");
  assert.equal(modelForAccount(account("claude_stream_json"), "codex_app_server", "gpt-5.3-codex"), DEFAULT_MODEL.claude_stream_json);
});
