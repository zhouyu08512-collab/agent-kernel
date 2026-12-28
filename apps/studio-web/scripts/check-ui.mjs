#!/usr/bin/env node
// Real React bug checks only: hooks ordering and native <select> prevention.
import fs from "node:fs";
import path from "node:path";
import ts from "typescript";

const root = path.resolve(process.argv[2] ?? path.join(import.meta.dirname, ".."));
const src = path.join(root, "src");
const errors = [];
const HOOK = /^use[A-Z0-9]/;
const COMPONENT = /^[A-Z]/;

const files = fs
  .readdirSync(src, { recursive: true })
  .map(String)
  .filter((f) => /\.(tsx?)$/.test(f))
  .sort();

function calleeName(call) {
  const { expression } = call;
  if (ts.isIdentifier(expression)) return expression.text;
  return ts.isPropertyAccessExpression(expression) ? expression.name.text : "";
}

function functionName(fn) {
  if (fn.name && ts.isIdentifier(fn.name)) return fn.name.text;
  let node = fn.parent;
  while (ts.isCallExpression(node) && ["memo", "forwardRef"].includes(calleeName(node))) node = node.parent;
  return ts.isVariableDeclaration(node) && ts.isIdentifier(node.name) ? node.name.text : "";
}

function isBranch(node, child) {
  if (ts.isIfStatement(node)) return child !== node.expression;
  if (ts.isConditionalExpression(node)) return child !== node.condition;
  if (ts.isBinaryExpression(node)) {
    const op = node.operatorToken.kind;
    const shortCircuit =
      op === ts.SyntaxKind.AmpersandAmpersandToken ||
      op === ts.SyntaxKind.BarBarToken ||
      op === ts.SyntaxKind.QuestionQuestionToken;
    return shortCircuit && child === node.right;
  }
  return ts.isIterationStatement(node, false) || ts.isCaseOrDefaultClause(node) || ts.isTryStatement(node);
}

function checkHook(call, report) {
  let child = call;
  let node = call.parent;
  let branched = false;
  while (node && !ts.isFunctionLike(node)) {
    branched ||= isBranch(node, child);
    child = node;
    node = node.parent;
  }
  const name = calleeName(call);
  const owner = node ? functionName(node) : "";
  if (!HOOK.test(owner) && !COMPONENT.test(owner)) return report(call, "hooks-order", `${name} 不在组件或 Hook 的顶层`);
  if (branched) return report(call, "hooks-order", `${name} 位于条件、循环或 try 内`);
  let returned = false;
  const visit = (n) => {
    if (n !== node && ts.isFunctionLike(n)) return;
    if (ts.isReturnStatement(n) && n.end <= call.pos) returned = true;
    ts.forEachChild(n, visit);
  };
  visit(node);
  if (returned) report(call, "hooks-order", `${name} 位于提前 return 之后`);
}

function checkScript(rel, text) {
  const kind = rel.endsWith(".tsx") ? ts.ScriptKind.TSX : ts.ScriptKind.TS;
  const file = ts.createSourceFile(rel, text, ts.ScriptTarget.Latest, true, kind);
  const report = (node, rule, message) => {
    const { line } = file.getLineAndCharacterOfPosition(node.getStart());
    errors.push(`${rule}:src/${rel}:${line + 1}:${message}`);
  };
  const visit = (node) => {
    if ((ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) && node.tagName.getText() === "select") {
      report(node, "native-select", "使用了原生 select");
    }
    if (ts.isCallExpression(node)) {
      const name = calleeName(node);
      if (HOOK.test(name)) checkHook(node, report);
      const [first] = node.arguments;
      if (/^(createElement|jsxs?)$/.test(name) && first && ts.isStringLiteralLike(first) && first.text === "select") {
        report(node, "native-select", "使用了原生 select");
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(file);
}

for (const rel of files) {
  const text = fs.readFileSync(path.join(src, rel), "utf8");
  checkScript(rel, text);
}
if (files.length === 0) errors.push("no-sources:没有找到前端源码");

for (const error of errors) console.log(error);
console.log(`checked ${files.length} files`);
process.exit(errors.length === 0 ? 0 : 1);
