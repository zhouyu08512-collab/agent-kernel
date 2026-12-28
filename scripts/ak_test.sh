#!/usr/bin/env bash
# RATIONALE: exercises ak.sh and ak_task.py in a throwaway clone with stand-in gates; it never touches this repository's branches, bus or apps.
set -u
SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
unset CARGO_TARGET_DIR RUSTC_WRAPPER SCCACHE_DIR SCCACHE_CACHE_SIZE
export AK_BUILD_VOL=/nonexistent
if [ -w /Volumes/AKBuild ]; then ROOT="$(mktemp -d /Volumes/AKBuild/ak-test.XXXXXX)"; else ROOT="$(mktemp -d -t ak-test)"; fi; trap 'rm -rf "$ROOT"' EXIT
cd "$ROOT" || exit 1
BAD=0
git clone -q "$SRC" studio-next 2>/dev/null; git -C studio-next switch -q -C main; cd studio-next
git config user.name t; git config user.email t@t
cp "$SRC/scripts/ak.sh" "$SRC/scripts/ak_task.py" "$SRC/scripts/ak_reuse.py" scripts/
printf '#!/usr/bin/env bash\necho "[1/8] fake args=${1:-none}"\n[ ! -f FAIL ] || { echo "error: planted"; exit 1; }\n' > scripts/verify.sh
printf 'import json,sys\nprint(json.dumps({"verify_repo_errors":[]}))\n' > scripts/ci_gates.py
git add -A; git commit -qm stub
mkdir -p "$ROOT/studio-next-acceptance"; echo "print(1)" > "$ROOT/studio-next-acceptance/run_all_checks.py"
A="$ROOT/studio-next/scripts/ak.sh"
t(){ local want=$1 name=$2; shift 2; out=$("$@" 2>&1); rc=$?; if [ $want = no ] && ! echo "$out" | grep -qE "${X:-停止|已被认领|结论|跳过|失败}"; then BAD=1; echo "FAIL(wrong reason) $name :: $out"; elif { [ $want = ok ] && [ $rc = 0 ]; } || { [ $want = no ] && [ $rc != 0 ]; }; then echo "PASS $name :: $(echo "$out"|tail -1|cut -c1-140)"; else BAD=1; echo "FAIL $name rc=$rc :: $out"; fi; }
t no "claim from main dir" bash $A claim X-1 a.rs
t no "gate from main dir" env AK_AGENT=z bash $A gate
t no "bad agent name" bash $A new "../x" y
t ok "new" bash $A new p1 fix-a
t ok "new again" bash $A new p1 fix-a
W="$ROOT/studio-next-wt-p1"; cd "$W" || exit 1
t ok "claim" bash scripts/ak.sh claim X-1 "crates/a b.rs" c.ts
T=scripts/ak.sh
t no "req without words" bash $T req X-1 --quote "保存按钮" --scene "点保存后看到已保存字样" --needs page
printf '做一个保存按钮，点了以后要真的存到磁盘\n重启后还在' > $ROOT/w; t ok "task words" bash -c "bash $T task X-1 < $ROOT/w"
t no "req invented quote" bash $T req X-1 --quote "要有导出按钮" --scene "点导出后看到文件生成" --needs page
t ok "req real" bash $T req X-1 --quote "点了以后要真的存到磁盘 重启后还在" --scene "点保存，退出，再打开，内容还在" --needs real
X="至少需要 page" t no "req on screen as code" bash $T req X-1 --quote "做一个保存按钮" --scene "能看到并点到保存按钮" --needs code
t ok "req code" bash $T req X-1 --quote "重启后还在" --scene "保存以后重新读取，得到同样的内容" --needs code
X="只能调高" t no "lower level" bash $T raise X-1 R1 page
t no "check none" bash $T check X-1
git add -A; git commit -qm task
X="什么也没有" t no "prove hollow" bash $T prove X-1 R2 --kind code --fake 无 -- echo ok
X="什么也没有" t no "prove hollow sh" bash $T prove X-1 R2 --kind code --fake 无 -- bash -c "echo PASS && true"
X="退出码 3" t no "prove failing" bash $T prove X-1 R2 --kind code --fake 无 -- python3 -c "import sys;print(1);sys.exit(3)"
X="一个测试也没有" t no "prove zero tests" bash $T prove X-1 R2 --kind code --fake 无 -- python3 -c "print('running 0 tests')"
X="抓不到" t no "prove red that passes" bash $T prove X-1 R2 --kind code --fake 无 --red -- python3 -c "print(1)"
t ok "prove red" bash $T prove X-1 R2 --kind code --fake 无 --red -- python3 -c "import sys;sys.exit(1)"
t ok "prove code" bash $T prove X-1 R2 --kind code --fake 无 -- python3 -c "print('running 3 tests')"
printf 'const fake=1; console.log(1)' > docs/traces/t.mjs; git add -A; git commit -qm t
X="不能算 real" t no "prove real uses fake" bash $T prove X-1 R1 --kind real --fake 无 -- node docs/traces/t.mjs
t ok "prove page" bash $T prove X-1 R1 --kind page --fake "假程序" -- node docs/traces/t.mjs
X="证据不够" t no "check weak" bash $T check X-1
X="124" t no "timeout" bash $T prove X-1 R1 --kind code --fake 无 --seconds 1 -- python3 -c "import time;time.sleep(5)"
X="用法: prove" t no "no command" bash $T prove X-1 R1 --kind code --fake 无
t ok "open" bash $T open X-1 R1 --why "需要用户在真实窗口里试一次"
X="过期" t no "check stale" bash $T check X-1
t ok "reprove" bash $T reprove X-1
t ok "check ok with open" bash $T check X-1
sed -i '' 's/"sha256": "[0-9a-f]\{8\}/"sha256": "00000000/' docs/traces/X-1.task.json
X="缺证据 R2" t no "check forged" bash $T check X-1
git checkout -q docs/traces/X-1.task.json 2>/dev/null; bash $T open X-1 R1 --why "需要用户在真实窗口里试一次" >/dev/null; bash $T prove X-1 R2 --kind code --fake 无 -- python3 -c "print('running 3 tests')" >/dev/null
H(){ echo "{\"cwd\":\"$W\",\"terminationReason\":\"NO_TOOL_CALL\",\"fullyIdle\":true,$2}" | python3 -B "$W/scripts/ak_task.py" hook "$1"; }
h(){ local name="$1" want="$2" got; got="$(H "$3" "$4")"; if echo "$got" | grep -qE "$want"; then echo "PASS hook $name"; else BAD=1; echo "FAIL hook $name :: $got"; fi; }
h "stop unsaved" '"continue"' stop '"continuationActive":false'
h "stop no loop" '^\{\}$' stop '"continuationActive":true'
t ok "save" bash $T save X-1 --did "写了按钮" --next "从 new.txt 开始接后端"
t ok "decide" bash $T decide X-1 "按钮放在右上角"
h "stop saved" '^\{\}$' stop '"continuationActive":false'
git add -A; git commit -qm s
h "stop saved then committed" '^\{\}$' stop '"continuationActive":false'
h "tick quiet" '^\{\}$' tick '"invocationNum":3'
h "tick speaks" '重启后还在' tick '"invocationNum":30'
h "session" '下一步  从 new.txt' session '"x":1'
if [ "$(echo garbage | python3 -B scripts/ak_task.py hook stop)" = "{}" ]; then echo "PASS hook garbage"; else BAD=1; echo "FAIL hook garbage"; fi
t ok "resume" bash $T resume
t ok "raise level" bash $T raise X-1 R2 page
X="证据不够" t no "check after raise" bash $T check X-1
git checkout -q docs/traces/X-1.task.json
t ok "claim same" bash scripts/ak.sh claim X-1 a
t no "claim other" env AK_AGENT=p2 bash scripts/ak.sh claim X-1 a
t no "release other" env AK_AGENT=p2 bash scripts/ak.sh release X-1
t no "say MERGED" bash scripts/ak.sh say MERGED x
t ok "say" bash scripts/ak.sh say NOTE $'两行\n内容'
echo x > new.txt
t no "gate dirty" bash scripts/ak.sh gate
t no "new over dirty" bash scripts/ak.sh new p1 other
git add -A; git commit -qm code
t no "new over unmerged" bash scripts/ak.sh new p1 other
t no "merge no lock" bash scripts/ak.sh merge X-1 "说明"
t ok "lock" bash scripts/ak.sh lock
t no "lock other" env AK_AGENT=p2 bash scripts/ak.sh lock
t no "unlock other" env AK_AGENT=p2 bash scripts/ak.sh unlock
t no "merge no gate" bash scripts/ak.sh merge X-1 "说明"
echo "// a" >> Cargo.toml.note; git add -A; git commit -qm "backend input"
t ok "gate one" bash scripts/ak.sh gate --one
t no "merge one-locale gate" bash scripts/ak.sh merge X-1 "说明"
touch FAIL; git add -A; git commit -qm bad
t no "gate red" bash scripts/ak.sh gate
git rm -q FAIL; git commit -qm good
printf '  it.skip("x")\n' > a.test.mjs; git add -A; git commit -qm skip
t no "check stale again" bash $T check X-1
bash $T reprove X-1; bash $T check X-1 | tail -5; git add -A; git commit -qm proofs
mkdir -p $(git rev-parse --path-format=absolute --git-common-dir)/agent-bus/locks/gate; printf 'owner=p9\npid=999999\n' > $(git rev-parse --path-format=absolute --git-common-dir)/agent-bus/locks/gate/info
t ok "gate green over dead lock" bash scripts/ak.sh gate
t no "merge no TR" bash scripts/ak.sh merge X-1 "说明"
echo "TR-068 x" >> docs/CHANGE_TRACE_LOG.md; git commit -qam docs
echo y >> new.txt; git commit -qam sneak
t no "merge code after gate" bash scripts/ak.sh merge X-1 "说明"
git reset -q --hard HEAD~1
echo z > ../studio-next/z; t no "merge dirty main dir" bash scripts/ak.sh merge X-1 "说明"; rm ../studio-next/z
t no "package before merge" bash scripts/ak.sh package --local-sign $ROOT/out
t ok "merge" bash scripts/ak.sh merge X-1 "说明"
t no "package no flag" bash scripts/ak.sh package $ROOT/out
t no "package in repo" bash scripts/ak.sh package --local-sign $W/out
t no "smoke denied" env STUDIO_SERVER_BIN=/x bash scripts/ak.sh smoke ACP-WRITES-smoke/gemini
t no "smoke missing" env STUDIO_SERVER_BIN=/x bash scripts/ak.sh smoke nope/x
t ok "new next task after merge" bash scripts/ak.sh new p1 next
t ok "rules" bash scripts/ak.sh rules
mkdir -p .agents/skills/fixture-only
printf '%s\n' '---' 'name: ak-dev' '---' > .agents/skills/fixture-only/SKILL.md
X="Retired skill" t no "refuse reintroduced legacy name" bash scripts/ak.sh rules
rm .agents/skills/fixture-only/SKILL.md
rmdir .agents/skills/fixture-only
t ok "status" bash scripts/ak.sh status 20
mkdir -p "$ROOT/akbuild"
if AK_BUILD_VOL="$ROOT/akbuild" bash scripts/ak.sh status 5 | grep -q "$ROOT/akbuild/targets/"; then
  echo "PASS AK_BUILD_VOL redirects TARGET_DIR"
else
  BAD=1; echo "FAIL AK_BUILD_VOL did not redirect TARGET_DIR"
fi
echo "note" > docs/fast-check.md
t ok "fast docs only" bash scripts/ak.sh fast
rm -f docs/fast-check.md
B="$(git rev-parse --path-format=absolute --git-common-dir)/agent-bus"
says(){ local name="$1" want="$2"; shift 2; out=$("$@" 2>&1); if echo "$out" | grep -qE "$want"; then echo "PASS $name :: $(echo "$out" | grep -E "$want" | head -1 | cut -c1-140)"; else BAD=1; echo "FAIL $name :: $out"; fi; }
silent(){ local name="$1" bad="$2"; shift 2; out=$("$@" 2>&1); if echo "$out" | grep -qE "$bad"; then BAD=1; echo "FAIL $name :: $out"; else echo "PASS $name"; fi; }
says "gate already verified" "不用再跑" bash scripts/ak.sh gate
says "checks nothing changed" "没有改动" bash scripts/ak.sh checks
echo "note" > docs/a.md; git add -A; git commit -qm "docs"
says "checks docs need no gate" "不用 gate" bash scripts/ak.sh checks
says "gate after docs" "不用再跑" bash scripts/ak.sh gate
mkdir -p .studio/skills
echo "skill note" > .studio/skills/fixture-only.md; git add .studio/skills/fixture-only.md; git commit -qm "studio skill"
says "checks studio skills need no gate" "不用 gate" bash scripts/ak.sh checks
says "gate after studio skills" "不用再跑" bash scripts/ak.sh gate
sed -i '' 's/type="module"/type="module" data-t="1"/' apps/studio-web/index.html; git commit -qam "web"
says "checks web reuses rust" "沿用上次 Rust" bash scripts/ak.sh checks
says "gate after web reuses rust" "沿用它的 Rust 结果" bash scripts/ak.sh gate
if grep -q "构建" "$B/gates/$(git rev-parse HEAD).C.log" && ! ls "$B/gates/$(git rev-parse HEAD).rust" >/dev/null 2>&1; then echo "PASS light gate ran the web checks and is not a source for others"; else BAD=1; echo "FAIL light gate content :: rust=$(ls "$B/gates/$(git rev-parse HEAD).rust" 2>&1) :: $(tail -n 20 "$B/gates/$(git rev-parse HEAD).C.log")"; fi
printf 'export const broken: number = "x";\n' > apps/studio-web/src/broken.ts; git add -A; git commit -qm "broken web"
X="失败" t no "light gate fails on broken web" bash scripts/ak.sh gate
git reset -q --hard HEAD~1
echo "// b" >> crates/seams/src/lib.rs; git commit -qam "rust"
says "checks rust needs full gate" "完整跑一次" bash scripts/ak.sh checks
silent "gate after rust is full" "沿用" bash scripts/ak.sh gate
APP="$ROOT/T.app"; mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/web" docs/traces/T-smoke docs/traces/U-smoke
printf '#!/bin/sh\n' > "$APP/Contents/MacOS/studio-server"; chmod +x "$APP/Contents/MacOS/studio-server"; echo a > "$APP/Contents/Resources/web/index.html"
printf 'export const n = 1;\n' > docs/traces/U-smoke/lib.mjs
printf 'import { n } from "../U-smoke/lib.mjs";\nconsole.log("PASS", n, process.env.STUDIO_WEB_DIR);\n' > docs/traces/T-smoke/a.mjs
printf 'process.exit(1);\n' > docs/traces/T-smoke/red.mjs
git add -A; git commit -qm "smoke"
says "smoke first run" "通过  T-smoke/a" bash scripts/ak.sh smoke --app "$APP" T-smoke/a
says "smoke second run is reused" "沿用  T-smoke/a" bash scripts/ak.sh smoke --app "$APP" T-smoke/a
says "smoke forced" "通过  T-smoke/a" bash scripts/ak.sh smoke --force --app "$APP" T-smoke/a
echo "export const m = 2;" >> docs/traces/U-smoke/lib.mjs
says "smoke reruns when its library changed" "通过  T-smoke/a" bash scripts/ak.sh smoke --app "$APP" T-smoke/a
echo b > "$APP/Contents/Resources/web/index.html"
says "smoke reruns when the packaged page changed" "通过  T-smoke/a" bash scripts/ak.sh smoke --app "$APP" T-smoke/a
echo "#" >> "$APP/Contents/MacOS/studio-server"
says "smoke reruns when the packaged program changed" "通过  T-smoke/a" bash scripts/ak.sh smoke --app "$APP" T-smoke/a
mkdir -p "$APP/Contents/Helpers/HyperDive.app/Contents/MacOS"
echo "h1" > "$APP/Contents/Helpers/HyperDive.app/Contents/MacOS/HyperDive"
says "smoke first run with helper" "通过  T-smoke/a" bash scripts/ak.sh smoke --app "$APP" T-smoke/a
says "smoke reused with unchanged helper" "沿用  T-smoke/a" bash scripts/ak.sh smoke --app "$APP" T-smoke/a
echo "h2" > "$APP/Contents/Helpers/HyperDive.app/Contents/MacOS/HyperDive"
says "smoke reruns when helper changed" "通过  T-smoke/a" bash scripts/ak.sh smoke --app "$APP" T-smoke/a
echo "h3" > "$APP/Contents/Helpers/HyperDive.app/Contents/MacOS/HyperDive"
says "smoke SMOKE_ONLY=r1 first run" "通过  T-smoke/a" env SMOKE_ONLY=r1 bash scripts/ak.sh smoke --app "$APP" T-smoke/a
says "smoke SMOKE_ONLY=r1 reused" "沿用  T-smoke/a" env SMOKE_ONLY=r1 bash scripts/ak.sh smoke --app "$APP" T-smoke/a
says "smoke SMOKE_ONLY=r2 not reused from r1" "通过  T-smoke/a" env SMOKE_ONLY=r2 bash scripts/ak.sh smoke --app "$APP" T-smoke/a
says "smoke unset SMOKE_ONLY not reused from r1" "通过  T-smoke/a" bash scripts/ak.sh smoke --app "$APP" T-smoke/a
X="失败" t no "smoke red" bash scripts/ak.sh smoke --app "$APP" T-smoke/red
X="失败" t no "a failure is never reused" bash scripts/ak.sh smoke --app "$APP" T-smoke/red
silent "a program from the environment is not reused" "沿用" bash -c "for i in 1 2; do STUDIO_SERVER_BIN=/x bash scripts/ak.sh smoke T-smoke/a; done"
git checkout -q .
printf '小任务，按钮改个颜色\n' | bash $T task G-1 >/dev/null; bash $T req G-1 --quote "按钮改个颜色" --scene "打开首页看到按钮是新颜色" --needs page >/dev/null; git add -A; git commit -qm g
t ok "prove page by reuse" bash $T prove G-1 R1 --kind page --fake "假账号" -- bash scripts/ak.sh smoke --app "$APP" T-smoke/a
t ok "gap" bash $T gap G-1 R1 --why "没有打开真实桌面窗口看过"
says "gap survives a later prove" "没有打开真实桌面窗口" bash -c "bash $T prove G-1 R1 --kind page --fake 假账号 -- bash scripts/ak.sh smoke --app '$APP' T-smoke/a >/dev/null; bash $T check G-1"
says "check lists stand-ins" "只在有替身时测过（假账号）" bash $T check G-1
silent "a reused run is not independent" "独立验证" bash -c "AK_AGENT=other bash $T prove G-1 R1 --kind page --fake 假账号 -- bash scripts/ak.sh smoke --app '$APP' T-smoke/a >/dev/null; bash $T check G-1"
says "a forced run is independent" "独立验证" bash -c "AK_AGENT=other bash $T prove G-1 R1 --kind page --fake 假账号 -- bash scripts/ak.sh smoke --force --app '$APP' T-smoke/a >/dev/null; bash $T check G-1"
X="只有 --kind real" t no "gap not closed by page" bash $T prove G-1 R1 --kind page --fake 无 --closes-gaps -- bash scripts/ak.sh smoke --app "$APP" T-smoke/a
t ok "user-ok" bash $T user-ok G-1 R1 --words "可以了，颜色对"
silent "user-ok closes the gap" "没有打开真实桌面窗口" bash $T check G-1
git add -A; git commit -qm g2
t ok "claim unfinished" bash scripts/ak.sh claim U-1 a
X="只能由所有者" t no "release unfinished claim of another" env AK_AGENT=p2 bash scripts/ak.sh release U-1
echo "// c" >> crates/seams/src/lib.rs; git commit -qam c; git -C "$ROOT/studio-next" merge -q --ff-only agent/p1/next
echo w > unsaved; X="只能由所有者" t no "release claim with unsaved work" env AK_AGENT=p2 bash scripts/ak.sh release U-1; rm unsaved
t ok "release finished claim of another" env AK_AGENT=p2 bash scripts/ak.sh release U-1
t ok "gate default uses locale-only second pass" bash scripts/ak.sh gate
DEF_LOG="$(ls -t "$(git rev-parse --path-format=absolute --git-common-dir)"/agent-bus/gates/*.default.log | head -1)"
if grep -q "args=--locale-only" "$DEF_LOG"; then
  echo "PASS gate default passed --locale-only on second pass"
else
  BAD=1; echo "FAIL gate default did not pass --locale-only :: $(cat "$DEF_LOG")"
fi
t ok "gate --full uses full second pass" bash scripts/ak.sh gate --full
DEF_LOG2="$(ls -t "$(git rev-parse --path-format=absolute --git-common-dir)"/agent-bus/gates/*.default.log | head -1)"
if grep -q "args=--full" "$DEF_LOG2"; then
  echo "PASS gate --full passed --full on second pass"
else
  BAD=1; echo "FAIL gate --full did not pass --full :: $(cat "$DEF_LOG2")"
fi
python3 -c 'import pathlib,subprocess; p=pathlib.Path(subprocess.check_output(["git","rev-parse","--path-format=absolute","--git-common-dir"],text=True).strip())/"agent-bus"/"log.md"; p.write_bytes(p.read_bytes()+b"2026-12-26 00:00:00 | t | NOTE | bad\xffbyte\n")'
t ok "status handles invalid utf8 in log" bash scripts/ak.sh status 5
[ "$BAD" = 0 ] && echo "全部通过"
exit "$BAD"
