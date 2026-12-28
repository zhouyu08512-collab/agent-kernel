#!/usr/bin/env bash
# Security invariant: never writes /Applications, never pushes, never force-updates a branch, never removes another agent's lock or a claim whose work is not in main yet.
set -euo pipefail

usage() {
  cat <<'HELP'
用法: bash scripts/ak.sh <命令> [参数]      多 agent 协作的公共命令（协议见 docs/AGENT_COLLABORATION.md）

看情况
  status [行数]                 main、工作树、锁、认领、日志、磁盘、下一个编号
开工
  new <agent名> <任务小写>      建自己的工作树和分支，装好前端依赖；重复执行不会破坏已有内容
  claim <任务> <要改的文件…>    认领任务，写明文件；别人已认领时失败并显示是谁
  say <类型> <内容>             写一条协作日志（HOT CONTRACT BLOCKED ASK BUG REVIEW CHANGES NOTE）
  release <任务>                释放自己的认领；分支已经合入 main 的，谁都可以释放
任务档案（docs/traces/<任务>.task.json，防遗忘、防假验收；只用命令改，不要手写）
  task <任务>                   从标准输入记下用户原话，之后追加的话也用它
  req <任务> --quote 原话片段 --scene 怎么操作应看到什么 --needs code|page|real
  raise <任务> <R编号> page|real    证据级别定低了，调高；不能调低
  prove <任务> <R编号> --kind code|page|real --fake 哪些是假的 [--red] -- <命令>
                                由脚本运行命令并记下结果；--red 表示改动前应当失败
  reprove <任务> [R编号…]       代码变了以后重跑过期的证据
  open <任务> <R编号> --why 原因        这条要求整条没有验证
  gap <任务> <R编号> --why 哪一部分      有证据，但还有一部分没验证，例如只测过无头浏览器、没有打开桌面窗口
  user-ok <任务> <R编号> --words 用户原话   用户亲自试过并确认
  decide <任务> <决定>          记下已定的事
  save <任务> --did 做了什么 --next 下一步
  check [任务]                  逐条看要求有没有证据；缺证据时失败
  resume [任务]                 找回记忆：长期规定、用户原话、要求、决定、进度、下一步
验证（按影响范围复用有效结果，见 docs/SKILLS_CHEATSHEET.md）
  checks                        看改动范围，说明要跑哪几项、为什么、哪些结果可以沿用
  fast                          按改动范围快查：前端四项、受影响 Rust 包 fmt/clippy/test、脚本自测、规则快查
  web                           前端四项：类型、单测、界面规则、构建（约 1 分钟）
  rules                         仓库规则快查，用最近一次验证的测试记录（几秒）
  smoke [--force] [--app 包] <路径…>   真实界面冒烟，例如 UI-MODEL-SPLIT-001-smoke/model-split
                                代码、脚本、程序都没变时沿用上次通过的结果；--app 测签名包里的程序和界面；--force 一定重跑
  gate [--one|--full]           合并前的完整验证。已验证过的代码不重跑；后端没变时沿用上次的 Rust 结果，只验证变了的部分
                                --one 只跑 LC_ALL=C，--full 两种语言都从头跑全部 8 步
合并与发布
  lock | unlock                 拿、还合并锁
  merge <任务> <一句话说明>     检查全部条件后快进合并到 main、还锁、释放认领、写 MERGED
  package --local-sign <输出目录>   从干净的 main 打签名包（用户要求打包才能执行）

agent 名取自当前分支 agent/<agent名>/…；在主目录或游离状态下用环境变量 AK_AGENT 指定。
HELP
}

die() { echo "停止: $*" >&2; exit 1; }

TOP="$(git rev-parse --show-toplevel 2>/dev/null)" || die "不在 Git 仓库里"
COMMON="$(git rev-parse --path-format=absolute --git-common-dir)"
MAIN_DIR="$(dirname "$COMMON")"
BUS="$COMMON/agent-bus"
GATES="$BUS/gates"
SMOKES="$BUS/smokes"
mkdir -p "$BUS/claims" "$BUS/locks" "$BUS/tasks" "$GATES"
touch "$BUS/log.md"
BRANCH="$(git -C "$TOP" branch --show-current)"
BUILD_VOL="${AK_BUILD_VOL:-/Volumes/AKBuild}"
# RATIONALE: when the T7 APFS build volume is mounted, keep multi-GB Rust targets and sccache off the Mac's internal SSD; fall back cleanly to local target/ when unplugged.
if [ -z "${CARGO_TARGET_DIR:-}" ] && [ -d "$BUILD_VOL" ] && [ -w "$BUILD_VOL" ]; then
  mkdir -p "$BUILD_VOL/targets" "$BUILD_VOL/sccache"
  export CARGO_TARGET_DIR="$BUILD_VOL/targets/$(basename "$TOP")"
  mkdir -p "$CARGO_TARGET_DIR"
  if [ -z "${RUSTC_WRAPPER:-}" ] && command -v sccache >/dev/null 2>&1; then
    export RUSTC_WRAPPER="$(command -v sccache)"
    export SCCACHE_DIR="${SCCACHE_DIR:-$BUILD_VOL/sccache}"
    export SCCACHE_CACHE_SIZE="${SCCACHE_CACHE_SIZE:-20G}"
  fi
fi
TARGET_DIR="${CARGO_TARGET_DIR:-$TOP/target}"

agent() {
  if [ -n "${AK_AGENT:-}" ]; then echo "$AK_AGENT"; return; fi
  case "$BRANCH" in
    agent/*/*) local rest="${BRANCH#agent/}"; echo "${rest%%/*}" ;;
    *) die "看不出你是谁：当前分支是「${BRANCH:-无}」。先执行 new，或设置 AK_AGENT" ;;
  esac
}
field() { sed -n "s/^$2=//p" "$1/info" 2>/dev/null | head -1 || true; }
check_name() {
  case "$1" in ""|-*|*[!A-Za-z0-9._-]*) die "名称只能用字母、数字、点、横线和下划线: $1" ;; esac
}
say() { printf '%s | %s | %s | %s\n' "$(date '+%F %T')" "$1" "$2" "$(printf '%s' "$3" | tr '\n' ' ')" >> "$BUS/log.md"; }
free_gb() { df -g "$1" | awk 'NR==2 {print $4}'; }
need_disk_at() { local path="$1" min="$2" g; g="$(free_gb "$path")"; [ "$g" -ge "$min" ] || die "${path} 磁盘只剩 ${g} GB，至少要 $min GB。先清理对应缓存或旧构建目录"; }
need_disk() { need_disk_at "$TOP" "$1"; }
need_build_disk() {
  local min="$1"
  if [ "$TARGET_DIR" != "$TOP/target" ]; then
    need_disk_at "$TOP" 5
    need_disk_at "$(dirname "$TARGET_DIR")" "$min"
  else
    need_disk_at "$TOP" "$min"
  fi
}
need_worktree() { [ "$TOP" != "$MAIN_DIR" ] || die "主目录只用于集成。先执行 new 建自己的工作树"; }
need_clean() { [ -z "$(git -C "$1" status --porcelain)" ] || die "$1 有未提交的改动"; }
next_id() { local n; n="$(git -C "$MAIN_DIR" show "main:$1" | grep -oE "$2-[0-9]{3}" | sort -u | tail -1 | grep -oE '[0-9]{3}$' || true)"; printf '%s-%03d' "$2" $((10#${n:-0} + 1)); }

cmd_status() {
  local lines="${1:-15}" c l b note
  echo "main     $(git -C "$MAIN_DIR" log -1 --format='%h %s' main)"
  echo "当前     $TOP"
  echo "分支     ${BRANCH:-游离状态}，比 main 多 $(git -C "$TOP" rev-list --count main..HEAD) 个提交、少 $(git -C "$TOP" rev-list --count HEAD..main) 个，未提交文件 $(git -C "$TOP" status --porcelain | wc -l | tr -d ' ') 个"
  echo "磁盘     本机剩余 $(free_gb "$TOP") GB；构建目录 ${TARGET_DIR}（剩余 $(free_gb "$(dirname "$TARGET_DIR")") GB）；sccache=$([ -n "${RUSTC_WRAPPER:-}" ] && echo 开 || echo 关)"
  echo "下一编号 $(next_id docs/CHANGE_TRACE_LOG.md TR)、$(next_id docs/BUGLOG.md SN-BUG)（只在持有合并锁时占用）"
  echo; echo "工作树"
  git worktree list | sed 's/^/  /'
  echo; echo "锁"
  for l in "$BUS/locks/"*; do [ -e "$l" ] && echo "  $(basename "$l")  $(tr '\n' ' ' < "$l/info" 2>/dev/null || true)"; done
  echo; echo "认领"
  for c in "$BUS/claims/"*; do
    [ -e "$c" ] || continue
    b="$(field "$c" branch)"; note="信息不全，先问"
    if [ -n "$b" ]; then
      if ! git show-ref -q --verify "refs/heads/$b"; then note="分支已不在"
      elif [ "$(git rev-parse "$b")" = "$(git rev-parse --verify -q "$(field "$c" base)^{commit}" || true)" ]; then note="进行中，还没有提交"
      elif git merge-base --is-ancestor "$b" main; then note="分支已合入，多半已结束"
      else note="进行中"; fi
    fi
    echo "  $(basename "$c")  $(field "$c" owner)  $b  [$note]"
  done
  echo; echo "最近日志"
  tail -n "$lines" "$BUS/log.md" | python3 -c 'import sys; [print("  " + l.rstrip("\r\n")[:600]) for l in open(0, encoding="utf-8", errors="replace")]'
}

cmd_new() {
  local who="${1:-}" slug="${2:-}" dir br
  [ -n "$who" ] && [ -n "$slug" ] || die "用法: new <agent名> <任务小写>"
  check_name "$who"; check_name "$slug"
  dir="$(dirname "$MAIN_DIR")/studio-next-wt-$who"; br="agent/$who/$slug"
  if [ -d "$dir" ]; then
    [ "$(git -C "$dir" rev-parse --path-format=absolute --git-common-dir)" = "$COMMON" ] || die "$dir 不是本仓库的工作树"
    if [ "$(git -C "$dir" branch --show-current)" != "$br" ]; then
      need_clean "$dir"
      git merge-base --is-ancestor "$(git -C "$dir" rev-parse HEAD)" main || die "$dir 里的 $(git -C "$dir" branch --show-current) 还没有合入 main。换一个 agent 名，不要覆盖它"
      if git show-ref -q --verify "refs/heads/$br"; then git -C "$dir" switch -q "$br"; else git -C "$dir" switch -q -c "$br" main; fi
    fi
  else
    need_build_disk 15
    if git show-ref -q --verify "refs/heads/$br"; then git worktree add -q "$dir" "$br"; else git worktree add -q -b "$br" "$dir" main; fi
  fi
  [ -d "$dir/apps/studio-web/node_modules" ] || (cd "$dir/apps/studio-web" && npm ci --silent --no-audit --no-fund)
  echo "WORKTREE=$dir"
  echo "BRANCH=$br"
  echo "接下来所有命令都在 WORKTREE 里执行"
}

cmd_claim() {
  local task="${1:-}" who c; who="$(agent)"
  [ $# -ge 2 ] || die "用法: claim <任务> <要改的文件…>"
  check_name "$task"; need_worktree; shift
  c="$BUS/claims/$task"
  if mkdir "$c" 2>/dev/null; then
    printf 'owner=%s\nbranch=%s\nbase=%s\nstarted=%s\nfiles=%s\n' "$who" "$BRANCH" "$(git rev-parse --short HEAD)" "$(date '+%F %T')" "$*" > "$c/info"
    say "$who" CLAIM "$task 开工，分支 ${BRANCH}，改 $*"
    echo "已认领 $task"
  elif [ "$(field "$c" owner)" = "$who" ]; then echo "$task 本来就是你的"
  else echo "$task 已被认领:" >&2; cat "$c/info" >&2 || true; exit 1; fi
}

# RATIONALE: a claim is finished only when its branch has commits of its own, all of them are in main, and no worktree still holds unsaved work on it.
finished_claim() {
  local b base dir; b="$(field "$1" branch)"; base="$(field "$1" base)"
  [ -n "$b" ] && [ -n "$base" ] && git show-ref -q --verify "refs/heads/$b" || return 1
  [ "$(git rev-parse "$b")" != "$(git rev-parse --verify -q "$base^{commit}" || true)" ] || return 1
  git merge-base --is-ancestor "$b" main || return 1
  dir="$(git worktree list --porcelain | awk -v b="branch refs/heads/$b" '/^worktree /{d=substr($0,10)} $0==b{print d}')"
  [ -z "$dir" ] || [ -z "$(git -C "$dir" status --porcelain 2>/dev/null)" ]
}

cmd_release() {
  local task="${1:-}" who c; who="$(agent)"; check_name "$task"; c="$BUS/claims/$task"
  [ -d "$c" ] || die "没有这个认领: $task"
  [ "$(field "$c" owner)" = "$who" ] || finished_claim "$c" || die "$task 属于 $(field "$c" owner)，只能由所有者或用户释放"
  rm "$c/info"; rmdir "$c"; say "$who" RELEASE "$task"; echo "已释放 $task"
}

cmd_say() {
  local who; who="$(agent)"
  [ $# -eq 2 ] || die "用法: say <类型> <内容>，内容要加引号"
  case "$1" in CLAIM|RELEASE|HOT|CONTRACT|BLOCKED|ASK|BUG|REVIEW|CHANGES|NOTE|ASSIGN|GATE|PACKAGE) ;; MERGED) die "MERGED 由 merge 命令写" ;; *) die "未知类型: $1" ;; esac
  say "$who" "$1" "$2"; tail -1 "$BUS/log.md"
}

take() {
  mkdir "$BUS/locks/$1" 2>/dev/null || die "$1 锁被占用: $(tr '\n' ' ' < "$BUS/locks/$1/info" 2>/dev/null || true)"
  printf 'owner=%s\nsince=%s\n' "$2" "$(date '+%F %T')" > "$BUS/locks/$1/info"
}
# CRASH-RECOVERY: a gate that was killed leaves its lock behind; its recorded process is gone, so the next gate may take over.
drop_dead_gate() {
  local pid; pid="$(field "$BUS/locks/gate" pid)"
  if [ -n "$pid" ] && ! kill -0 "$pid" 2>/dev/null; then rm "$BUS/locks/gate/info"; rmdir "$BUS/locks/gate"; fi
}
give() {
  [ -d "$BUS/locks/$1" ] || return 0
  [ "$(field "$BUS/locks/$1" owner)" = "$2" ] || die "$1 锁属于 $(field "$BUS/locks/$1" owner)"
  rm "$BUS/locks/$1/info"; rmdir "$BUS/locks/$1"
}
cmd_lock() { local who; who="$(agent)"; need_worktree; take merge "$who"; echo "已拿到合并锁"; }
cmd_unlock() { local who; who="$(agent)"; give merge "$who"; echo "已还合并锁"; }

cmd_web() {
  cd "$TOP/apps/studio-web"; [ -d node_modules ] || die "先在 apps/studio-web 执行 npm ci"
  local log; log="$(mktemp -t ak-web)"
  step() { local name="$1"; shift; if "$@" > "$log" 2>&1; then echo "通过  $name"; else echo "失败  ${name}，完整输出 $log"; grep -vE '^(ok|# (skipped|todo|cancelled))' "$log" | tail -40; exit 1; fi; }
  step "类型检查" npx tsc --noEmit
  step "单元测试" npm test
  step "界面规则" node scripts/check-ui.mjs
  step "构建" npm run build
  python3 -B "$TOP/scripts/ak_reuse.py" web > "$(web_stamp)"
}

web_stamp() { echo "$(git -C "$TOP" rev-parse --absolute-git-dir)/ak-web-stamp"; }
# RATIONALE: a smoke run against an old build would record a pass for code it never saw.
fresh_web() {
  [ "$(cat "$(web_stamp)" 2>/dev/null || true)" != "$(python3 -B "$TOP/scripts/ak_reuse.py" web)" ] || return 0
  echo "界面源码比构建新，先构建"
  (cd "$TOP/apps/studio-web" && npm run --silent build > /dev/null 2>&1) || die "界面构建失败，执行 web 看原因"
  python3 -B "$TOP/scripts/ak_reuse.py" web > "$(web_stamp)"
}

latest_test_log() { local f; for f in $(ls -t "$GATES"/*.log 2>/dev/null); do if grep -q '^rc=0$' "$f"; then echo "$f"; return; fi; done; }

cmd_rules() {
  python3 -B "$TOP/scripts/check_retired_skills.py" || return 1
  local log; log="$(latest_test_log)"; [ -n "$log" ] || die "还没有通过的完整验证记录，先执行 gate"
  python3 -B "$TOP/scripts/ci_gates.py" --verify-repo --test-log "$log" 2>&1 | python3 -c '
import json, sys
text = sys.stdin.read()
try:
    errors = json.loads(text)["verify_repo_errors"]
except (ValueError, KeyError):
    sys.exit(text[-2000:])
print("\n".join(errors) or "规则通过")
sys.exit(1 if errors else 0)'
}

cmd_fast() {
  local changed web=0 ak=0 ws=0 rust_any=0 line f pkg
  local -a pkgs=()
  changed="$(
    {
      git -C "$TOP" diff --name-only --no-renames main...HEAD 2>/dev/null || true
      git -C "$TOP" diff --name-only --no-renames 2>/dev/null || true
      git -C "$TOP" diff --cached --name-only --no-renames 2>/dev/null || true
      git -C "$TOP" ls-files --others --exclude-standard 2>/dev/null || true
    } | sort -u
  )"
  while IFS= read -r line; do
    [ -n "$line" ] || continue
    case "$line" in
      apps/studio-web/*) web=1 ;;
      Cargo.toml|Cargo.lock) ws=1; rust_any=1 ;;
      scripts/ak*) ak=1 ;;
      crates/*/*|apps/*/*)
        case "$line" in
          *.rs|*/Cargo.toml|*/Cargo.lock)
            f="${line%%/*}/$(printf '%s' "${line#*/}" | cut -d/ -f1)/Cargo.toml"
            if [ -f "$TOP/$f" ]; then
              pkg="$(sed -n 's/^name = "\(.*\)"/\1/p' "$TOP/$f" | head -1)"
              if [ -n "$pkg" ]; then
                rust_any=1
                if [[ " ${pkgs[*]:-} " != *" $pkg "* ]]; then pkgs+=("$pkg"); fi
              fi
            fi
            ;;
        esac
        ;;
    esac
  done <<< "$changed"
  if [ "$web" -eq 0 ] && [ "$rust_any" -eq 0 ] && [ "$ak" -eq 0 ]; then
    echo "没有代码改动，跳过编译；执行规则快查"
    if [ -n "$(latest_test_log)" ]; then cmd_rules; else echo "还没有通过的完整验证记录，跳过 rules"; fi
    return 0
  fi
  if [ "$web" -eq 1 ]; then
    echo "快查: 前端"
    cmd_web
  fi
  if [ "$rust_any" -eq 1 ]; then
    need_build_disk 10
    export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only
    echo "快查: cargo fmt"
    cargo fmt --all -- --check
    if [ "$ws" -eq 1 ]; then
      echo "快查: Rust 全工作区"
      cargo clippy --workspace --all-targets -- -D warnings
      cargo test --workspace
    else
      local -a pflags=()
      for pkg in "${pkgs[@]}"; do pflags+=(-p "$pkg"); done
      echo "快查: Rust 包 ${pkgs[*]}"
      cargo clippy "${pflags[@]}" --all-targets -- -D warnings
      cargo test "${pflags[@]}"
    fi
  fi
  if [ "$ak" -eq 1 ]; then
    echo "快查: ak_test.sh"
    bash "$TOP/scripts/ak_test.sh"
  fi
  if [ -n "$(latest_test_log)" ]; then cmd_rules; fi
  echo "快查通过"
}

cmd_checks() { mkdir -p "$SMOKES"; python3 -B "$TOP/scripts/ak_reuse.py" advise "$SMOKES"; }

cmd_smoke() {
  local force="" app="" name log rc bad=0 key old began took ran=0 total=0
  local -a todo=()
  while [ $# -gt 0 ]; do
    case "$1" in
      --force) force=1; shift ;;
      --app) app="${2:-}"; [ -x "$app/Contents/MacOS/studio-server" ] && [ -f "$app/Contents/Resources/web/index.html" ] || die "--app 后面写签名包 .app 的路径"; app="$(cd "$app" && pwd -P)"; shift 2 ;;
      -*) die "未知参数: $1" ;;
      *) break ;;
    esac
  done
  [ $# -gt 0 ] || die "用法: smoke [--force] [--app 包] <docs/traces 下的脚本路径，不带 .mjs>"
  cd "$TOP"; mkdir -p "$SMOKES"
  for name in "$@"; do
    name="${name#docs/traces/}"; name="${name%.mjs}"
    case "$name" in
      SN-BUG-035-smoke/*|ACP-WRITES-smoke/gemini|ACP-WRITES-smoke/agy|*real-*) echo "跳过  ${name}（会用真实账号或真实设备，要用户同意后单独运行）"; bad=1; continue ;;
    esac
    [ -f "docs/traces/$name.mjs" ] || { echo "失败  ${name}（没有这个脚本）"; bad=1; continue; }
    key="$(smoke_key "$name" "$app")"; old="$SMOKES/$key.txt"
    if [ -z "$force" ] && [ -n "$key" ] && [ -n "$(find "$old" -mtime -7 2>/dev/null)" ]; then
      echo "沿用  ${name}（$(field_of "$old" count) 项，$(field_of "$old" at) 由 $(field_of "$old" who) 在 $(field_of "$old" commit) 跑过，代码和脚本都没变）"
    else todo+=("$name"); fi
  done
  [ "${#todo[@]}" -gt 0 ] || return $bad
  if [ -n "$app" ]; then
    export STUDIO_SERVER_BIN="$app/Contents/MacOS/studio-server" STUDIO_WEB_DIR="$app/Contents/Resources/web"
  elif [ -z "${STUDIO_SERVER_BIN:-}" ]; then
    fresh_web
    echo "正在编译当前分支的 studio-server"
    CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only cargo build -q --bin studio-server
    STUDIO_SERVER_BIN="$TARGET_DIR/debug/studio-server"; export STUDIO_SERVER_BIN
  else echo "提醒: 用环境变量指定的程序不记录结果；测签名包请用 --app"; fi
  echo "被测程序 $STUDIO_SERVER_BIN"
  for name in "${todo[@]}"; do
    key=""; [ -n "${STUDIO_WEB_DIR:-}" ] && [ -z "$app" ] || key="$(smoke_key "$name" "$app")"
    log="$(mktemp -t ak-smoke)"; rc=0; began="$(date +%s)"
    perl -e 'alarm shift; exec @ARGV' "${AK_SMOKE_SECONDS:-600}" node --experimental-strip-types "docs/traces/$name.mjs" > "$log" 2>&1 || rc=$?
    took=$(( $(date +%s) - began )); ran=$((ran + 1)); total=$((total + took))
    if [ "$rc" -eq 0 ]; then
      rc="$(grep -cE 'PASS|通过' "$log" || true)"; echo "通过  ${name}（${rc} 项，${took} 秒）"
      if [ -n "$key" ] && [ "$rc" -gt 0 ] && [ "$key" = "$(smoke_key "$name" "$app")" ]; then
        cp "$log" "$SMOKES/$key.log"
        printf 'name=%s\nat=%s\nwho=%s\ncommit=%s\ncount=%s\nseconds=%s\napp=%s\n' "$name" "$(date '+%F %T')" "${AK_AGENT:-${BRANCH:-游离状态}}" "$(git rev-parse --short HEAD)" "$rc" "$took" "$app" > "$SMOKES/$key.txt"
      fi
    else bad=1; echo "失败  ${name}，退出码 ${rc}，${took} 秒，完整输出 $log"; grep -E 'FAIL|Error|失败' "$log" | grep -vE '^PASS' | cut -c1-300 | head -8 || true; fi
  done
  echo "共跑 ${ran} 个，${total} 秒"
  return $bad
}
field_of() { sed -n "s/^$2=//p" "$1" | head -1; }
smoke_key() { if [ -n "${STUDIO_SERVER_BIN:-}" ] && [ -z "$2" ] && [ "${STUDIO_SERVER_BIN}" != "$TARGET_DIR/debug/studio-server" ]; then return 0; fi; python3 -B "$TOP/scripts/ak_reuse.py" smoke "$1" "$2" 2>/dev/null || true; }

run_gate() {
  local tag="$1" log="$2" rc=0; shift 2
  "$@" > "$log" 2>&1 || rc=$?
  echo "rc=$rc" >> "$log"
  if [ "$rc" -eq 0 ]; then echo "通过  ${tag}  $log"; return 0; fi
  echo "失败  ${tag}  停在: $(grep -E '^\[[1-8]/8\]|^通过  ' "$log" | tail -1)"
  grep -nE '^error|^失败|^FAIL|^[A-Za-z]*Error:|panicked at|^test .* FAILED|^failures:|^ERROR|^Diff in|"E[1-8]:|not ok ' "$log" | cut -c1-300 | head -20 || true
  echo "完整输出 $log"; return 1
}

# RATIONALE: runs recorded before the key was saved count only if they are newer than the compiler that would build the same files today.
same_rust() {
  local f c
  for f in $(ls -t "$GATES"/*.C.log 2>/dev/null); do
    c="$(basename "$f" .C.log)"
    green "$c" && ! grep -q '^\[沿用\]' "$f" && git cat-file -e "$c^{commit}" 2>/dev/null || continue
    if [ -f "$GATES/$c.rust" ]; then [ "$(cat "$GATES/$c.rust")" = "$1" ] || continue
    else [ "$f" -nt "$(rustup which rustc 2>/dev/null || command -v rustc)" ] && [ "$(python3 -B "$TOP/scripts/ak_reuse.py" rust "$c")" = "$1" ] || continue; fi
    echo "$c"; return
  done
}

light_gate() {
  local from="$1" changed; changed="$(git diff --name-only --no-renames "$from" HEAD)"
  echo "[沿用] Rust 结果来自 $from"
  if grep -q '^apps/studio-web/' <<< "$changed"; then (cmd_web) || return 1; fi
  if grep -q '^scripts/ak' <<< "$changed"; then bash "$TOP/scripts/ak_test.sh" || return 1; fi
  python3 -B "$TOP/scripts/ci_gates.py" --verify-repo --test-log "$GATES/$from.C.log" --self-test || return 1
  python3 -B "$TOP/../studio-next-acceptance/run_all_checks.py" || return 1
  echo "以下是 $from 的完整输出"; grep -v '^rc=' "$GATES/$from.C.log"
}

cmd_gate() {
  local who sha bad=0 mode="${1:-}" second_args="" key done_at from; who="$(agent)"
  case "$mode" in ""|--one|--full) ;; *) die "用法: gate [--one|--full]" ;; esac
  need_worktree; need_clean "$TOP"
  if [ -z "$mode" ]; then
    done_at="$(verified_commit)"
    if [ -n "$done_at" ]; then echo "不用再跑：${done_at:0:7} 已完整验证通过，之后只改了文档、技能或验收脚本"; return 0; fi
  fi
  need_build_disk 10
  [ -d "$TOP/apps/studio-web/node_modules" ] || die "先在 apps/studio-web 执行 npm ci，否则前端类型检查会被跳过"
  if pgrep -x cargo >/dev/null || pgrep -x rustc >/dev/null; then die "有别的编译正在运行，同时跑会造成超时误报。等它结束再来"; fi
  sha="$(git rev-parse HEAD)"; drop_dead_gate; take gate "$who"; echo "pid=$$" >> "$BUS/locks/gate/info"; trap 'give gate "'"$who"'"' EXIT
  key="$(python3 -B "$TOP/scripts/ak_reuse.py" rust)"; from=""
  [ -n "$mode" ] || from="$(same_rust "$key")"
  if [ -n "$from" ]; then
    echo "后端和 ${from:0:7} 完全相同，沿用它的 Rust 结果，只验证变了的部分"
    run_gate 变了的部分 "$GATES/$sha.C.log" light_gate "$from" || bad=1
    if [ $bad -eq 0 ]; then cp "$GATES/$sha.C.log" "$GATES/$sha.default.log"; fi
    if [ "$(git rev-parse HEAD)" != "$sha" ] || [ -n "$(git status --porcelain)" ]; then rm -f "$GATES/$sha".*.log; die "验证期间代码变了，这次结果作废"; fi
    if [ $bad -eq 0 ]; then say "$who" GATE "${sha:0:7} 通过（后端没变，沿用 ${from:0:7} 的 Rust 结果）"; else say "$who" GATE "${sha:0:7} 没有通过"; fi
    return $bad
  fi
  say "$who" GATE "$BRANCH ${sha:0:7} 完整验证开始，请不要编译"
  export CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only
  run_gate C "$GATES/$sha.C.log" env LC_ALL=C bash "$TOP/scripts/verify.sh" --full || bad=1
  if [ "$mode" != --one ] && [ $bad -eq 0 ]; then
    if [ "$mode" = --full ]; then second_args="--full"; else second_args="--locale-only"; fi
    run_gate default "$GATES/$sha.default.log" env bash "$TOP/scripts/verify.sh" "$second_args" || bad=1
  fi
  if [ "$(git rev-parse HEAD)" != "$sha" ] || [ -n "$(git status --porcelain)" ]; then rm -f "$GATES/$sha".*.log; die "验证期间代码变了，这次结果作废"; fi
  if [ $bad -eq 0 ] && [ "$mode" != --one ]; then echo "$key" > "$GATES/$sha.rust"; fi
  if [ $bad -eq 0 ]; then say "$who" GATE "${sha:0:7} 通过${mode:+（${mode#--}）}"; else say "$who" GATE "${sha:0:7} 没有通过"; fi
  return $bad
}

green() { grep -q '^rc=0$' "$GATES/$1.C.log" 2>/dev/null && grep -q '^rc=0$' "$GATES/$1.default.log" 2>/dev/null; }
verified_commit() {
  local c
  for c in $(git rev-list --max-count=50 HEAD); do
    if green "$c" && [ -z "$(git diff --name-only --no-renames "$c" HEAD | grep -vE '^docs/|^\.agents/skills/|^\.studio/skills/' || true)" ]; then echo "$c"; return; fi
  done
}

cmd_merge() {
  local task="${1:-}" text="${2:-}" who good new open c; who="$(agent)"
  [ -n "$task" ] && [ -n "$text" ] || die "用法: merge <任务> <一句话说明>"
  check_name "$task"; need_worktree
  [ "$(field "$BUS/locks/merge" owner)" = "$who" ] || die "先执行 lock 拿到合并锁"
  need_clean "$TOP"; need_clean "$MAIN_DIR"
  [ "$(git -C "$MAIN_DIR" branch --show-current)" = main ] || die "主目录不在 main 分支上"
  git merge-base --is-ancestor main HEAD || die "main 已经前进。先把 main 合进来，再重新验证"
  [ "$(git rev-parse HEAD)" != "$(git rev-parse main)" ] || die "没有可合并的提交"
  good="$(verified_commit)"
  [ -n "$good" ] || die "当前代码没有双语言完整验证的通过记录。先执行 gate（之后只允许改 docs/、.agents/skills/ 和 .studio/skills/）"
  [ -n "$(git diff --name-only main HEAD -- docs/CHANGE_TRACE_LOG.md)" ] || die "docs/CHANGE_TRACE_LOG.md 没有新的 TR 记录"
  git cat-file -e "HEAD:docs/traces/$task.task.json" 2>/dev/null || die "没有提交任务档案 docs/traces/$task.task.json"
  python3 -B "$TOP/scripts/ak_task.py" check "$task" || die "有要求缺证据。补上证据，或用 open 如实记为未验证"
  open="$(python3 -B "$TOP/scripts/ak_task.py" unproven "$task")"
  cmd_rules
  git -C "$MAIN_DIR" merge -q --ff-only "$BRANCH"
  new="$(git rev-parse --short main)"
  give merge "$who"
  say "$who" MERGED "main=${new}：${task}，${text}。完整验证 ${good:0:7}。未验证：${open}。其他分支请从最新 main 拉"
  for c in "$BUS/claims/"*; do
    [ -d "$c" ] || continue
    if [ "$c" = "$BUS/claims/$task" ] && [ "$(field "$c" owner)" = "$who" ] || finished_claim "$c"; then cmd_release "$(basename "$c")"; fi
  done
  echo "已合并 main=${new}。未验证：${open}"
}

cmd_package() {
  local out who; who="$(agent)"
  [ "${1:-}" = --local-sign ] && [ -n "${2:-}" ] || die "用法: package --local-sign <输出目录>。会用本机证书签名，只在用户要求打包时执行"
  need_worktree; need_clean "$TOP"; need_build_disk 10
  [ "$(git rev-parse HEAD)" = "$(git rev-parse main)" ] || die "当前代码不是 main 的最新提交。先合并，或在自己的工作树切到 main 的提交"
  mkdir -p "$2"; out="$(cd "$2" && pwd -P)"
  [ -z "$(ls -A "$out")" ] || die "$out 不是空目录，换一个，不要覆盖旧包"
  case "$out/" in "$(cd "$TOP" && pwd -P)"/*|"$(cd "$MAIN_DIR" && pwd -P)"/*) rmdir "$out"; die "输出目录不能在仓库里" ;; esac
  STUDIO_SIGN_IDENTITY=local STUDIO_SIGN_LOCAL_CONSENT=yes CARGO_INCREMENTAL=0 bash packaging/build-app.sh "$out" > "$out/build.log" 2>&1 || { tail -30 "$out/build.log" >&2; die "打包失败，完整输出 $out/build.log"; }
  tail -4 "$out/build.log" | grep -E '^(APP_READY|version)='
  codesign -dvv "$out/AK Studio Next.app" 2>&1 | grep -E '^(Identifier|Authority|TeamIdentifier)=' || true
  ditto -c -k --keepParent "$out/AK Studio Next.app" "$out/AK Studio Next.zip" || die "回退用的压缩包没有做成"
  echo "回退备份 $out/AK Studio Next.zip（把 .app 拖进“应用程序”会移走原件，这一份留着）"
  say "$who" PACKAGE "$(git rev-parse --short HEAD) 已打好签名包：$out"
}

cd "$TOP"
CMD="${1:-help}"; [ $# -eq 0 ] || shift
case "$CMD" in
  status|new|claim|release|say|lock|unlock|checks|fast|web|rules|smoke|gate|merge|package) "cmd_$CMD" "$@" ;;
  task|req|raise|prove|reprove|open|gap|user-ok|decide|save|check|resume) exec python3 -B scripts/ak_task.py "$CMD" "$@" ;;
  help|-h|--help) usage ;;
  *) usage >&2; die "未知命令: $CMD" ;;
esac
