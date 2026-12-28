import assert from "node:assert/strict";
import { test } from "node:test";
import {
  CUSTOM_API_PRESETS,
  extractHostFromApiUrl,
  extractHostFromHttpsUrl,
  isLocalLoopbackHost,
  nextUniqueSlotId,
  SLOT_ID_PATTERN
} from "../src/accountHelpers.ts";

test("账号 ID 自动生成：按厂商递增且避开大小写冲突", () => {
  assert.equal(nextUniqueSlotId("codex", []), "codex-account1");
  assert.equal(nextUniqueSlotId("codex", [{ slot_id: "Codex-Account1" }]), "codex-account2");
  assert.equal(nextUniqueSlotId("antigravity", []), "antigravity-account1");
  assert.equal(nextUniqueSlotId("claude", []), "claude-account1");
  assert.equal(nextUniqueSlotId("gemini", []), "gemini-account1");
  assert.equal(nextUniqueSlotId("custom_api", [{ slot_id: "custom-api-1" }]), "custom-api-2");
  assert.equal(nextUniqueSlotId("codex", [], true), "codex-local");
  assert.equal(nextUniqueSlotId("codex", [{ slot_id: "codex-local" }], true), "codex-local-2");
  assert.ok(SLOT_ID_PATTERN.test(nextUniqueSlotId("antigravity", [], true)));
});

test("HTTPS 接口地址主机名提取：只接受干净的 HTTPS 地址并拒绝凭据伪造", () => {
  assert.equal(extractHostFromHttpsUrl("https://api.openai.com/v1/chat/completions"), "api.openai.com");
  assert.equal(extractHostFromHttpsUrl("https://API.Anthropic.com/v1/messages"), "api.anthropic.com");
  assert.equal(extractHostFromHttpsUrl("http://api.openai.com/v1/chat/completions"), null);
  assert.equal(extractHostFromHttpsUrl("https://api.openai.com@evil.example/v1"), null);
  assert.equal(extractHostFromHttpsUrl("not-a-url"), null);
  for (const preset of Object.values(CUSTOM_API_PRESETS)) {
    assert.equal(extractHostFromHttpsUrl(preset.endpoint_url), preset.target_host);
  }
});

test("API 接口地址提取：支持本机环回 HTTP 同时继续拦截远程 HTTP", () => {
  assert.equal(extractHostFromApiUrl("http://127.0.0.1:11434/v1/chat/completions"), "127.0.0.1");
  assert.equal(extractHostFromApiUrl("http://localhost:1234/v1/chat/completions"), "localhost");
  assert.equal(extractHostFromApiUrl("https://api.openai.com/v1/chat/completions"), "api.openai.com");
  assert.equal(extractHostFromApiUrl("http://api.openai.com/v1/chat/completions"), null);
  assert.equal(extractHostFromApiUrl("http://192.168.1.10:11434/v1/chat/completions"), null);
  assert.equal(extractHostFromApiUrl("http://127.0.0.1@evil.example/v1"), null);
  assert.equal(isLocalLoopbackHost("127.0.0.1"), true);
  assert.equal(isLocalLoopbackHost("LOCALHOST"), true);
  assert.equal(isLocalLoopbackHost("api.openai.com"), false);
  assert.equal(isLocalLoopbackHost(undefined), false);
});
