import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import {
  DEFAULT_DESKTOP_GOAL,
  DEFAULT_DESKTOP_MAX_ROUNDS,
  DESKTOP_DEFAULT_MODELS,
  desktopModelOptions,
  preferredDesktopModel
} from "../src/desktopTaskDefaults.ts";
import { roleWritesFiles } from "../src/roles.ts";

const readSrc = (name) => readFileSync(new URL(`../src/${name}`, import.meta.url), "utf8");

test("DesktopTaskCard defaults are clean with zero test fixtures and deadline-bounded max_rounds=0", () => {
  assert.equal(DEFAULT_DESKTOP_GOAL, "");
  assert.equal(DEFAULT_DESKTOP_MAX_ROUNDS, 0);
  assert.equal(DESKTOP_DEFAULT_MODELS.codex, "gpt-5.3-codex");
  assert.equal(DESKTOP_DEFAULT_MODELS.claude, "claude-sonnet-4-5");
  assert.equal(DESKTOP_DEFAULT_MODELS.acp, "gemini-2.5-pro");
  assert.equal(DESKTOP_DEFAULT_MODELS.gemini, "gemini-2.5-pro");

  const cardSrc = readSrc("DesktopTaskCard.tsx");
  assert.ok(!cardSrc.includes("依次点击 13578"));
  assert.ok(!cardSrc.includes("max_rounds: 12"));
  assert.ok(!cardSrc.includes("gpt-6-luna"));
  assert.ok(!cardSrc.includes("gemini-3.8-flash"));
});

test("desktopModelOptions prioritizes discovered account models and falls back cleanly for Claude", () => {
  const accounts = [
    {
      slot_id: "codex-1",
      vendor: "codex",
      provider_key: "codex_app_server",
      discovered_models: [
        { model_id: "gpt-5.3-codex", display_name: "GPT-5.3 Codex" },
        { model_id: "gpt-5.4", display_name: "GPT-5.4" }
      ]
    },
    {
      slot_id: "claude-1",
      vendor: "claude",
      provider_key: "claude_stream_json",
      discovered_models: []
    }
  ];

  assert.equal(preferredDesktopModel("codex", accounts, "codex-1"), "gpt-5.3-codex");
  const codexOpts = desktopModelOptions("codex", accounts, "codex-1", "");
  assert.deepEqual(
    codexOpts.map((o) => o.value),
    ["gpt-5.3-codex", "gpt-5.4"]
  );

  const claudeOpts = desktopModelOptions("claude", accounts, "claude-1", "");
  assert.ok(claudeOpts.some((o) => o.value === "claude-sonnet-4-5"));
  assert.ok(claudeOpts.some((o) => o.value === "claude-opus-4-1"));
});

test("full-trust defaults unlock partner writes, non-Codex diff edits, interactive xterm, and clean PartnerPanel", () => {
  assert.equal(roleWritesFiles("partner"), true);
  assert.equal(roleWritesFiles("designer"), true);
  assert.equal(roleWritesFiles("engineer"), true);
  assert.equal(roleWritesFiles("researcher"), false);
  assert.equal(roleWritesFiles("critic"), false);

  const appSrc = readSrc("App.tsx");
  assert.ok(!appSrc.includes('model.runsOn("engineer") === "codex_app_server"'));
  assert.ok(appSrc.includes("canEditFiles={true}"));

  const terminalSrc = readSrc("TerminalPanel.tsx");
  assert.ok(terminalSrc.includes("disableStdin: false"));
  assert.ok(!terminalSrc.includes("disableStdin: true"));

  const partnerSrc = readSrc("PartnerPanel.tsx");
  for (const fixture of ["dec-1", "16:9 横屏预览", "dec-2", "apr-preview-1", "single_preview"]) {
    assert.ok(!partnerSrc.includes(fixture), `unexpected fixture ${fixture} in PartnerPanel.tsx`);
  }

  const hubFilesSrc = readSrc("HubFiles.tsx");
  assert.ok(!hubFilesSrc.includes("尚未信任：.studio/rules/"));
});

test("HyperDive distinguishes exact model IDs when names collide or disagree", () => {
  const accounts = [{
    slot_id: "c", vendor: "codex", provider_key: "codex_app_server",
    discovered_models: [
      { model_id: "gpt-6.2-sol", display_name: "GPT-6 Sol" },
      { model_id: "gpt-6.1-sol", display_name: "GPT-6 Sol" },
      { model_id: "gpt-6.1-terra", display_name: "GPT-6.2 Terra" }
    ],
  }];
  const choices = desktopModelOptions("codex", accounts, "c", "gpt-6.1-sol");
  for (const id of ["gpt-6.1-sol","gpt-6.2-sol","gpt-6.1-terra"]) {
    const option = choices.find(x => x.value === id);
    assert.equal(option.label, id);
    assert.equal(choices.filter(x => x.label === id).length, 1);
  }
  assert.equal(desktopModelOptions("codex", [], "", "gpt-6.1-sol").at(-1).label, "gpt-6.1-sol");
});
