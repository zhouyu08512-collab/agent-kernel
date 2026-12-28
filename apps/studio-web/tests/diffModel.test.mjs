import assert from "node:assert/strict";
import { test } from "node:test";
import { pairLines, parseDiff } from "../src/diffModel.ts";

const DIFF = [
  "diff --git a/a.ts b/a.ts",
  "--- a/a.ts",
  "+++ b/a.ts",
  "@@ -10,4 +10,5 @@ fn",
  " keep",
  "-old 1",
  "-old 2",
  "+new 1",
  "+new 2",
  "+new 3",
  " tail",
  "\\ No newline at end of file",
  "@@ -40,2 +41,1 @@",
  "-gone",
  " end",
  ""
].join("\n");

test("行号分别按旧文件和新文件计数", () => {
  const lines = parseDiff(DIFF);
  const at = (text) => lines.find((l) => l.text === text);
  assert.deepEqual([at(" keep").oldLine, at(" keep").line], [10, 10]);
  assert.deepEqual([at("-old 2").oldLine, at("-old 2").line], [12, null]);
  assert.deepEqual([at("+new 3").oldLine, at("+new 3").line], [null, 13]);
  assert.deepEqual([at(" tail").oldLine, at(" tail").line], [13, 14]);
  assert.deepEqual([at(" end").oldLine, at(" end").line], [41, 41]);
  assert.equal(lines.at(-1).text, " end");
});

test("左右对照把删除和新增逐行配对，多出的一侧留空", () => {
  const rows = pairLines(parseDiff(DIFF)).map((r) => (r.full ? "@@" : `${r.left?.text ?? ""}|${r.right?.text ?? ""}`));
  assert.deepEqual(rows, ["@@", " keep| keep", "-old 1|+new 1", "-old 2|+new 2", "|+new 3", " tail| tail", "@@", "-gone|", " end| end"]);
});

test("没有改动块的文件不产生对照行", () => {
  assert.deepEqual(pairLines(parseDiff("Binary files a/x.png and b/x.png differ\n")), []);
});
