import assert from "node:assert/strict";
import test from "node:test";
import {
  accountQuotaPercent,
  findModelForId,
  modelIdForEffort,
  pickDefaultEffort,
  providerToVendor,
  vendorForModel
} from "../src/modelPickerHelpers.ts";

test("providerToVendor and vendorForModel map model families accurately", () => {
  assert.equal(providerToVendor("codex_app_server"), "codex");
  assert.equal(providerToVendor("antigravity_acp"), "antigravity");
  assert.equal(providerToVendor("claude_stream_json"), "claude");
  assert.equal(providerToVendor("gemini_cli"), "gemini");
  assert.equal(providerToVendor("auto"), "local");

  assert.equal(vendorForModel("claude-sonnet-4-5", "antigravity_acp"), "claude");
  assert.equal(vendorForModel("gpt-5.3-codex", "antigravity_acp"), "codex");
  assert.equal(vendorForModel("gemini-2.5-pro", "antigravity_acp"), "gemini");
  assert.equal(vendorForModel("custom-model", "custom_api"), "custom_api");
});

test("pickDefaultEffort honors explicit model default and all 6 effort tiers", () => {
  assert.equal(pickDefaultEffort(["low", "medium", "high", "xhigh", "max", "ultra"], "medium"), "medium");
  assert.equal(pickDefaultEffort(["low", "medium", "high", "xhigh", "max", "ultra"], "xhigh"), "xhigh");
  assert.equal(pickDefaultEffort(["low", "medium", "high", "max"]), "high");
  assert.equal(pickDefaultEffort(["low", "medium"]), "medium");
  assert.equal(pickDefaultEffort(["low"]), "low");
  assert.equal(pickDefaultEffort(undefined), "high");
});

test("findModelForId and modelIdForEffort resolve grouped ACP effort model IDs", () => {
  const models = [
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
  ];
  const matched = findModelForId(models, "gemini-2.5-pro-xhigh");
  assert.equal(matched?.display_name, "Gemini 2.5 Pro");
  assert.equal(modelIdForEffort(matched, "low"), "gemini-2.5-pro-low");
  assert.equal(modelIdForEffort(matched, "xhigh"), "gemini-2.5-pro-xhigh");
});

test("accountQuotaPercent shows the emptiest limit that stops the chosen model", () => {
  const left = (pools, model) =>
    accountQuotaPercent(
      {
        vendors: [
          {
            accounts: [
              {
                slot_id: "a",
                pools: pools.map(([pool_id, remaining_percent, reset_epoch_ms = null]) => ({
                  pool_id,
                  remaining_percent,
                  reset_epoch_ms
                }))
              }
            ]
          }
        ]
      },
      "a",
      model,
      1000
    );
  assert.equal(left([["window_5h", 90], ["window_weekly", 42]], "gpt-5.3-codex"), 42);
  assert.equal(left([["window_5h", 0], ["window_weekly", 42]], "gpt-5.3-codex"), 0);
  assert.equal(left([["window_5h", 0, 900], ["window_weekly", 42, 2000]], "gpt-5.3-codex"), 42);
  assert.equal(left([["window_5h", null]], "gpt-5.3-codex"), null);
  const agy = [["gemini_models", 71], ["claude_gpt", 0], ["extra:new", 3]];
  assert.equal(left(agy, "gemini-2.5-pro"), 71);
  assert.equal(left(agy, "claude-opus-4-1"), 0);
  assert.equal(left(agy, ""), 0);
  assert.equal(left([["window_5h", 80], ["seven_day_opus", 5]], "claude-sonnet-4-5"), 80);
  assert.equal(accountQuotaPercent({ vendors: [] }, "a", "m"), null);
  assert.equal(accountQuotaPercent(null, "a", "m"), null);
});
