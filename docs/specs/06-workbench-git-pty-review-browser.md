# 模块 06 技术规格书：开发工作台（Git 工作树/隔离撤销、持久化 PTY、跨厂商盲审、独立浏览器与 MCP）

> [K385 变更与验收范围](../traces/V51-K-001.md#k385) · 跨网站任务只针对可见窗口发出键鼠操作。不得依赖网页结构、站点专用脚本或绕开验证。工作台的预览与开发功能不构成桌面操作证据。

> **返回总表**：[MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md](../MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md)
> **架构归属**：`ADR-022` `Seam 6 (ExecutionEnv)`（`crates/workbench`、`crates/studio-server`）
> **当前核实基线**：`studio-next@7623e9217fc2`（`sprint4-vision-review-ui-v1`）
> **关联历史需求与缺陷**：`REQ-021`, `REQ-032`, `REQ-041`, `REQ-045`, `REQ-061`, `REQ-067`, `REQ-079`, `REQ-084`, `REQ-130..131`, `BUG-020`, `BUG-038`, `BUG-044`, `BUG-109`, `BUG-112`, `SN-BUG-004`；`ADR-014`, `ADR-016`, `ADR-017`, `ADR-021`
> **关联验收项**：`CORE-03`, `CORE-05`, `C07`, `C08`

---

## 1. 当前代码实盘与真实接线状态

| 模块 / 文件 | 代码规模 | 已有契约测试 | 当前运行时接线状态 | 真实缺口 |
|---|---:|---|---|---|
| `crates/workbench/src/{git_undo,file_ops,diff_annotations}.rs` | 见各文件 | `workbench_contract.rs`（8）、`file_ops_contract.rs`（8） | **已接线（`DEV-703`）**：单文件暂存、取消暂存、撤回与行级批注，接口 `POST /api/git/file/{stage,unstage,revert}`、`/api/git/annotations*`，前端 `DiffPanel.tsx`；版本不符返回 `409`，被替换的内容存入 `.agent-kernel/diff-recovery/` | 整个检查点的回滚只恢复“模型改过、之后没人动”的文件，其余保留并逐个列出（`undo_guard_contract.rs`，9）；回合进行中用户同时改的文件分不清，算作模型改的；检查点重启后仍可用（`checkpoint_persist_contract.rs`，23），每个仓库最多 50 个、14 天；`git push --mirror` 会带走快照 |
| `crates/workbench/src/{cow_worktree,merge_preflight}.rs` | 见各文件 | `cow_worktree_contract.rs`（7） | **已接线（`DEV-703`）**：`GET/POST /api/git/worktrees`、`POST /api/git/worktrees/remove`、`POST /api/git/preflight-merge`，前端 `WorktreePanel.tsx` | 不支持子模块、仓库子目录与裸仓；非 APFS 或跨卷时退回普通检出 |
| `crates/workbench/src/pty_host.rs` | 见文件 | `pty_host_contract.rs`（4） | **已接线（`DEV-703`）**：`/ws` 上的 `{"channel":"pty"}` 帧实时推流，新增 `/api/pty/{sessions,resize,interrupt}`，前端 `TerminalPanel.tsx` 用 xterm.js 渲染 | 热重启不断连只有交接票据骨架，未接入服务重启流程；重启服务仍会结束终端 |
| `crates/workbench/src/structured_review.rs`、`crates/studio-server/src/{review_runtime,auto_review}.rs` | 见各文件 | `review_runtime_contract.rs`（13）、`auto_review.rs`（11）、`workbench_contract.rs`（2） | **已接线（`DEV-704` ①）**：可在界面发起整个提交的跨厂商盲审，收敛检查与删除导出检查已接入，账本只能追加；大改动自动触发默认关闭，前端 `ReviewRunCard.tsx`、`AutoReviewCard.tsx` | 只审已提交的内容；等待提交的状态重启后会恢复；真实账号的自动触发未测 |
| `crates/workbench/src/browser_{sandbox,cdp,session,controller,visual,native}.rs` | 见各文件 | `browser_contract.rs`（13）、`browser_runtime_contract.rs`（2）、`workbench_contract.rs`（2） | **已接线（`DEV-704` ②）**：`/api/browser/*` 驱动隔离资料的真实 Chrome，前端 `BrowserPanel.tsx` | L2 只检查本机地址的页面，且不带登录状态；对话里的模型还不能自己调用浏览器；不读取内嵌页面 |
| `crates/workbench/src/mcp_gateway.rs`、`crates/studio-server/src/mcp_runtime.rs` | 见各文件 | `mcp_gateway_contract.rs`（5）、`mcp_runtime_contract.rs`（6）、`mcp_memory_bridge_contract.rs`（4） | **已接线（`DEV-704` ③）**：独立令牌、上游代理、非只读工具须在界面确认，外部写入的记忆不能成为否决项或规则 | 确认卡片在页面刷新后可以取回，服务重启后不保留 |

---

## 2. 分功能详细技术实现方案

### 2.1 `F06-01` `GIT_QUARANTINE_PATH` 隔离检查点、并发编辑保护与对话先行撤销 {#f06-01}
- **已落地机制**：`WorkspaceCheckpointLedger` 使用独立临时 `GIT_INDEX_FILE` + `GIT_QUARANTINE_PATH` + 进程内单调 `AtomicU64`（修复 `SN-BUG-004`）捕获树快照，绝不触碰用户活 `.git/index`；撤销时**先执行 `rollback_dialogue_first()` 再恢复跟踪文件**，完整保留未跟踪文件，检测外来 `.git/index.lock` 返回 `409` 绝不删锁（`C07`），二次消费旧检查点返回 `409`。
- **待补齐升级（Sprint 7）**：
  1. **单文件 Diff 暂存/精确撤回（`C08`, `REQ-131`）**：绑定 `(workspace, branch, commit, stage-0 blob OID, Unix mode)`，在私有临时索引重建，发布前复核文件未被并发编辑篡改（冲突返 `409` 并保留备份至 `.agent-kernel/diff-recovery`）；
  2. **Diff 行级批注与局部返工（`REQ-045`, `REQ-079`）**：允许在 Diff 具体行号挂接 `[file:path#Lxx]` 批注（绑定版本摘要，行锚丢失明确提示 `anchor_missing`），一键送回工程师定向修复，并由独立全量复验兜底；
  3. **裸沙箱 `merge-tree` 预检接入 UI**：暴露 `POST /api/git/preflight-merge`，在禁用 `.gitattributes` 恶意合并驱动的隔离裸仓中执行 `git merge-tree --write-tree`，提前拦截并行工作树合并冲突。

### 2.2 `F06-02` APFS `clonefile` 秒级 CoW 工作树与并行冲突防护 {#f06-02}
- **工程实现（吸收 `Orca` MIT 思路，Sprint 7）**：
  1. 校验 Git Index v2/v3/v4 与 SHA-1/SHA-256 校验和，拒绝含冲突/子模块/越界路径的源树；
  2. macOS 单次系统调用 `clonefile(src, dst, CLONE_NOFOLLOW | CLONE_NOOWNERCOPY)` 秒级零拷贝克隆工作树（含 `node_modules` CoW 共享），8 线程并发 `fstatat` 内存修补 `.git/index` 使 `git status` 瞬间洁净；
  3. 并发分支注册 `register_planned_lane()` 提前拦截路径重叠，清理旧工作树采用进程外异步回收且严禁盲目 `rm -rf` 脏目录（校验 repo/backlink/marker 与独占索引，`C07`）。

### 2.3 `F06-03` 持久化终端 `PtyHost` 与实时流式终端 UI {#f06-03}
- **已落地基础**：`PtyHost` + `tree-sitter-bash` 403 硬拒高危命令。
- **待补齐升级（Sprint 7）**：
  1. **WS 实时流式推送与终端 `resize`**：取消前端手动「刷新输出」按钮，由后台读线程经 `studio-server` WS 推流 `pty_chunk` 事件；
  2. **ANSI 渲染与热升不断连（P2 演进）**：引入轻量 `libghostty-vt` WASM 或 Canvas ANSI 渲染器（不引入重型 Electron 依赖），并实现服务热重启时的会话句柄交接（`prepareHandover → claimController → resumeStream`）。

### 2.4 `F06-04` 跨厂商全量 HEAD 结构化代码审查引擎 {#f06-04}
- **实证规则（`ADR-016`, `gstack` MIT + Playbook §15）**：
  1. 改动 `<= 100` 生产行且不触及安全/契约边界时默认简洁单通内联审查；超出阈值或触及安全/Seam 边界强制启动**跨厂商全量 HEAD 盲审**（同厂商复核返 `409`）；
  2. 每条阻断缺陷必须通过**磁盘原文 `±2` 行精确比对**（幻觉引用自动剔除记入 `dropped_hallucinations`），并叠加 `assert_monotonic_convergence`（阻断数必须单调收敛）与 `check_deleted_exports`（AST 检测到删除公开导出时禁止窄 Diff 复审、强制全量复审）；
  3. 任何非空 `Blocker` / `p0_blocking` 在 Rust 代码层硬锁 `verdict = "fail"`（评分封顶 `<= 0.50`），审查账本持久化进 SQLite 不可降级；
  4. **接线任务（Sprint 7）**：新增 `POST /api/review/run-cross-vendor`，由服务端直接调用异构官方模型执行全量 HEAD 盲审（隐去工程师自评）并自动跑完磁盘 `±2` 行 + 删导出 + 单调收敛门禁，前端高亮展示通过/剔除清单与一键定位文件行。

### 2.5 `F06-05` 按需独立 Profile 浏览器 (`$B` ARIA `@eN` + 有头 `handoff()`) 与 L0–L3 视觉验收 {#f06-05}
- **宪法级安全红线（`ADR-021`, `CORE-05`, `ci_gates.py` F13）**：
  - **永久严禁**读取用户个人 Chrome/Safari/Arc/Firefox 配置目录、Cookie、Keychain `Safe Storage` 或 Windows DPAPI；
  - **永久严禁**打包低精度 112MB 本地 ONNX 提示注入分类器；
  - Chrome 临时测试必须使用无账号隔离目录 + `--use-mock-keychain`（macOS），遇系统钥匙串弹窗立即停机绝不要求输密码（`BUG-112`）。
- **待接线与实现（Sprint 7）**：
  1. 将 `browser_sandbox.rs` 接入 `studio-server`（`/api/browser/{launch,snapshot,interact,handoff,close}`），通过独立进程受控驱动无头/有头隔离 Chromium；
  2. 暴露零 DOM 污染的 ARIA `@eN` 元素引用表、能力分级令牌（`ReadOnly` / `OwnTabInteract` / `AdminControl` 严格隔离，范围收缩立即吊销）、哨兵转义信封（包裹不可信网页内容防提示注入）；
  3. 需要人工登录/支付/验证码时，调用 `handoff_headed_to_human()` 切换为可见有头窗口交由用户亲自操作，绝不窃取 Cookie；
  4. 集成 `L0–L3` 渐进式视觉验证器（`REQ-084`：`L0` 跳过非 UI 改动 → `L1` `17421` DOM/控制台探针 → `L2` 原生 WebView 快照 → `L3` 单会话隔离 CDP + 纯 Rust RGBA 像素差分与 32px ROI 裁切）。

### 2.6 `F06-06` 安全 MCP 网关与凭据剥离代理 {#f06-06}
- **待开发项（Sprint 7）**：
  1. 服务端 MCP 端点：对记忆写入接口**硬封顶权限在 `Evidence`/`Hypothesis`**，严禁 MCP 客户端直接写入 `Veto`/`Confirmed`（需转人工审批提议，封堵 `src/mcp.rs:654` 提权漏洞）；容错剥离模型幻觉参数（`reasoning`/`explanation`）并补全 `ToolAnnotations`；
  2. 客户端上游 MCP 代理（P2）：所有外部 MCP 流量统一过 `EgressClient` 脱敏与哈希链落账，剥离上游 OAuth 凭据不向模型暴露，注销即瞬断流并强制带外人工确认高危工具（如 `git push`）。

---

## 3. 第三方独立验收标准（可机检 + 真机黑盒）

| 验收项 | 强制通过标准 |
|---|---|
| **`CORE-03` / `C07` / `C08`** | 预览 Diff 后并发修改原文件再撤回必被拒绝并保留用户新编辑；未跟踪文件保留率 100%；外来 `.git/index.lock` 删除次数 = `0`；对话先于文件回滚；二次撤销返回 `409`；无 `rm -rf` 误删脏目录 |
| **`ADR-016`（结构化盲审）** | 注入真实引用 + 幻觉引用，幻觉 100% 剔除；同厂商复核返回 `409`；非单调收敛与未列白名单删导出 100% 拦截；`Blocker` 非空无法签出 `pass` |
| **`CORE-05` / `ADR-021`** | 独立浏览器进程读写用户个人 Chrome/Safari/Keychain 次数 = `0`；跨标签页越权、越级令牌与弹窗期间盲点 100% 拦截；退出后 0 残留子进程；`PtyHost` 对 `rm -rf /` 等高危命令 100% 返回 `403` |
| **APFS CoW & `merge-tree`** | 裸沙箱 `merge-tree` 准确报出冲突行且不污染工作区 `.git/index`；并发重叠路径注册返回 `ConcurrentLanePathOverlap` |


---

## 4. 本模块修改留痕与独立验收记录（同步联动主台账）

> **规划任务入口**：[`DEV-703`, `DEV-704`](../DEV_EXECUTION_PLAN.md#sprint-7) · **全局留痕**：[CHANGE_TRACE_LOG.md](../CHANGE_TRACE_LOG.md) · **缺陷账本**：[BUGLOG.md](../BUGLOG.md)
> **硬规则**：每完成对应 `DEV-NNN` 必须同步修订本文件 `§1` 接线表并追加下表记录，完工仅标 **`🧪 待独立测试验收`**；用户实测发现任何问题立刻翻转为 **`🚫 不可用（用户实测驳回 · 待重梳）`**，建 `REJ-NNN` / `SN-BUG-NNN` 并重新梳理本规格书后再返工。

| Trace ID | 日期 | Git Commit | 关联任务 / 功能 | 本规格书修订摘要 | 验收与状态变迁 |
|---|---|---|---|---|---|
| `TR-003` | `2026-12-24` | `df8be587a32f` | `F06-01..06` | 211 份文档全量审计落账，盘出 `browser_sandbox.rs` 未接线与 APFS/盲审/MCP 缺口 | `F06-01` 基础隔离回滚就绪；`F06-03/04` `🟡`；`F06-02/05/06` `❌` |
| `TR-004` | `2026-12-24` | 本轮规划提交 | `DEV-703`, `DEV-704` | 将 `F06-01` 改标为 `🧪 待独立测试验收`，绑定全套工作台增量与安全 MCP 网关至 Sprint 7 | `0✅ / 1🧪 / 2🟡 / 3❌ / 0🚫` |
| `TR-016` | `2026-12-24` | `87dd6282fc77` | `DEV-FIX-001`（`F06-01` / `SN-BUG-006..010`） | 撤销不再写穿软链接；支持中文文件名、已删除文件、文件模式与链接工作树；Git 固定 `LC_ALL=C`；检查点绑定仓库与话题；回执新增 `pre_undo_tree_oid`，可找回被覆盖内容；终端会话按项目隔离 | `F06-01` 保持 **`🧪 待独立测试验收`**；`C08`（撤销覆盖检查点之后的用户编辑）仍待 `DEV-703` |
| `TR-018` | `2026-12-25` | `18bad8a` | `DEV-703`（`F06-01..03` / `SN-BUG-016`、`018`） | 单文件撤回与行批注、写时复制工作树与隔离合并预检、终端实时推流。规格偏差：终端推流用独立的 `channel:"pty"` 帧而不是 `pty_chunk` 事件，因为事件会写入数据库，终端输出不应落盘 | `F06-02` `❌` → **`🧪`**，`F06-03` `🟡` → **`🧪`**，`F06-01` 保持 `🧪`（M06 `0✅ / 3🧪 / 1🟡 / 2❌`） |
| `TR-022` | `2026-12-25` | `be6f492` | `DEV-704` ②（`F06-05`） | 隔离浏览器、分级令牌、`@eN` 引用、人工接管、L0/L1/L3 检查已接线。规格补充：命令走进程管道而不是调试端口；网页无法访问本应用的控制端口 | `F06-05` `❌` → `🟡`（M06 `0✅ / 3🧪 / 2🟡 / 1❌`） |
| `TR-025` | `2026-12-25` | `e7a249e` | `DEV-704` ①③（`F06-04`、`F06-06`） | 跨厂商盲审：完整 HEAD 分批送审，未审到的文件一律判 fail，账本只能追加。MCP 网关：独立令牌、每个上游单独加锁、撤销和急停可终止正在进行的调用、非只读工具须在界面确认 | `F06-04` 保持 `🟡`；`F06-06` `❌` → `🟡`（M06 `0✅ / 3🧪 / 3🟡 / 0❌`） |
| `TR-027` | `2026-12-25` | `21cbf36` | `DEV-704` ③（`F06-04`） | 盲审可从「Diff/审查」发起，可选账号；厂商按实际运行的账号判断；关掉页面也会跑完并入账。未做：大改动自动触发 | `F06-04` 保持 `🟡` |
| `TR-040` | `2026-12-25` | `274d865`、`f1222aa` | `DEV-704` ②（`F06-05`） | L2 快照已接线：`studio-websnap` 用系统 WKWebView 画出本机页面，不需要屏幕录制权限，不弹窗口；Chrome 正常而系统引擎空白、打不开或崩溃时判失败。取舍：只检查本机地址；用定时器代替动画帧，否则隐藏窗口里的页面会被误判为空白 | `F06-05` `🟡` → `🧪`（M06 `0✅ / 5🧪 / 1🟡 / 0❌`） |
| `TR-041` | `2026-12-25` | `f90880f`、`edee691` | `DEV-704` ①（`F06-04`） | 大改动自动盲审已接线：生产代码超过 100 行或碰到安全相关文件时，请另一家模型审查。取舍：默认关闭，因为会消耗另一家账号的额度；改动未提交时最长等 2 小时；只提示，不批准、不改代码 | `F06-04` `🟡` → `🧪`（M06 `0✅ / 6🧪 / 0🟡 / 0❌`） |
| `TR-043` | `2026-12-25` | `6922a8d`、`49e2f63` | `DEV-703`（`F06-01`，契约 `C08`）、`DEV-704` ③（`F06-06`） | 检查点回滚不再冲掉用户的编辑，保留的文件由用户逐个决定；MCP 确认卡片刷新后可取回。取舍：分不清时一律保留，不覆盖；未跟踪文件单个超过 8 MB 或总共超过 64 MB 时不记录 | 状态不变 |
| `TR-046` | `2026-12-25` | `2e4dfce`、`e16239f`、`17df1b3` | `SN-BUG-041`、`DEV-704` ①（`F06-04`） | 盲审按型号认厂商，看不出就不审；自动盲审的等待重启后恢复，最长仍是 2 小时，关闭期间也计时 | 状态不变 |
| `TR-047` | `2026-12-25` | `1401ca0`、`0efdbf3`、`17df1b3`、`17df1b3` | `DEV-703`（`F06-01`） | 检查点写进 `kernel.sqlite`，快照由 `refs/studio/checkpoints/` 下的引用保护，重启和 `git gc` 后仍能回滚。取舍：回滚中断后不自动续做，由用户逐个恢复；记录损坏或快照缺失时整体拒绝；`git push --mirror` 会带走这些快照 | 状态不变 |
| `TR-029` | `2026-12-25` | `4b3f9ac` | `DEV-704` ③（`F06-06`） | 外部工具写入的记忆能在对话中召回，单独分组并标明来源；要写否决项或规则时停下等用户确认，批准后也只存为事实；与用户否决项同主题的写入被拒 | `F06-06` `🟡` → `🧪`（M06 `0✅ / 4🧪 / 2🟡 / 0❌`） |
| `TR-055` | `2026-12-25` | `3588141`、`b9f29ea` | `SN-BUG-050`（`F06-01`、`F06-02`） | Studio 运行 git 时不再执行项目文件指定的程序；仓库被换掉时停下等用户确认；git 有时间上限；子文件夹工作区撤回不再写坏 LFS 文件。取舍：用户自己的过滤程序不拦，只提示 | 状态不变 |
| `TR-060` | `2026-12-25` | `46fadce`、`4caa9eb` | `SN-BUG-045`（`F06-01`） | 被 Git 忽略的文件和嵌套仓库里的文件，本轮改动会列出来，小文件可以撤回。取舍：原内容只在内存，重启后撤不回；超过 200 项的被忽略文件夹不检查 | 状态不变 |
