import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";
import ts from "typescript";
import { EN } from "../src/en.ts";

const SRC = new URL("../src/", import.meta.url);
const CHINESE = /[\u4e00-\u9fff]/;
// RATIONALE: the language name is shown in its own language; search keywords are matched but never shown.
const OWN_WORDS = new Set(["中文"]);

export function untranslated(name, text) {
  const file = ts.createSourceFile(name, text, ts.ScriptTarget.Latest, true, name.endsWith("x") ? ts.ScriptKind.TSX : ts.ScriptKind.TS);
  const found = [];
  const visit = (node) => {
    const at = () => `${name}:${file.getLineAndCharacterOfPosition(node.getStart()).line + 1} `;
    if (ts.isJsxText(node) || ts.isTemplateHead(node) || ts.isTemplateMiddle(node) || ts.isTemplateTail(node)) {
      if (CHINESE.test(node.text)) found.push(at() + node.text.trim());
    } else if ((ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) && CHINESE.test(node.text)) {
      const keyword = ts.isPropertyAssignment(node.parent) && node.parent.name.getText() === "words";
      if (!keyword && !Object.hasOwn(EN, node.text) && !OWN_WORDS.has(node.text)) found.push(at() + node.text);
    }
    ts.forEachChild(node, visit);
  };
  visit(file);
  return found;
}

test("界面里的中文都有英文", () => {
  const files = readdirSync(SRC).filter((name) => /\.tsx?$/.test(name) && !/^en([A-Z]\w*)?\.ts$/.test(name));
  assert.deepEqual(files.flatMap((name) => untranslated(name, readFileSync(new URL(name, SRC), "utf8"))), []);
});

test("写死的中文会被发现", () => {
  assert.equal(untranslated("a.tsx", "const a = <p>没翻译</p>;").length, 1);
  assert.equal(untranslated("a.tsx", "const a = `第 ${n} 行`;").length, 2);
  assert.equal(untranslated("a.tsx", 'const a = <p title="没有英文的句子" />;').length, 1);
  assert.equal(untranslated("a.tsx", 'const a = t("取消");').length, 0);
});

test("服务端写进回复的只读说明，前端有同样的中文和英文", () => {
  const rust = readFileSync(new URL("../../../crates/studio-server/src/studio_runtime.rs", import.meta.url), "utf8");
  const part = rust.slice(rust.indexOf("const LOOK_ONLY_NOTE"), rust.indexOf("fn format_adapter_outcome"));
  const store = readFileSync(new URL("store.ts", SRC), "utf8");
  const texts = [...part.matchAll(/"([^"]*[\u4e00-\u9fff][^"]*)"/g)].map((m) => m[1]);
  assert.equal(texts.length, 12);
  assert.deepEqual(texts.filter((text) => !Object.hasOwn(EN, text)), []);
  const codes = [...part.matchAll(/((?:"acp_\w+"\s*\|?\s*)+)=>\s*\{?\s*"([^"]+)"/g)].flatMap((m) => [...m[1].matchAll(/acp_\w+/g)].map((c) => [c[0], m[2]]));
  assert.equal(codes.length, 9);
  assert.deepEqual(codes.filter(([code, text]) => !store.includes(`  ${code}: "${text}"`)), []);
});

test("写入被拒的原因，网关和服务端用到的每一句都有英文", () => {
  const read = (path) => readFileSync(new URL(`../../../crates/${path}`, import.meta.url), "utf8").split("#[cfg(test)]")[0];
  const between = (code, from, to) => code.slice(code.indexOf(from), code.indexOf(to));
  const access = read("studio-server/src/turn_access.rs");
  const shown = [
    read("gateway/src/acp_writes.rs"),
    read("gateway/src/acp_write_tools.rs"),
    between(read("gateway/src/live_adapters.rs"), "const REMINDER_NOTE", "pub type Recheck"),
    between(read("gateway/src/claude_writes.rs"), "fn edited", "fn unified_diff"),
    between(read("gateway/src/claude_writes.rs"), "fn told_to_the_person", "pub const LAUNCH_ARGS"),
    between(access, "impl ChangeNote", "struct Checked"),
    between(access, "fn may_go_on", "fn wait_for_human")
  ].flatMap((code) => [...code.matchAll(/"([^"\n]*[\u4e00-\u9fff][^"\n]*。)"/g)].map((m) => m[1]));
  assert.ok(shown.length >= 28, String(shown.length));
  assert.deepEqual(shown.filter((text) => !Object.hasOwn(EN, text)), []);
});
