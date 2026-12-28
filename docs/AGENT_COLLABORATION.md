# 多 Agent 协作协议（`AGENT_COLLABORATION.md`）

> [K385 变更与验收范围](traces/V51-K-001.md#k385) · 本轮只在 K 隔离工作树整合。复核时从候选构建号、实际提交和校验清单确认对象，勿引用其他版本的实机结果替代验收。

> **状态**：`生效`（用户于 2026-12-25 同意合入 `main`）。
> **适用对象**：所有在本仓库开发的 agent（Codex、Antigravity、Claude Code、Gemini CLI、Perplexity 等）和人类协作者。
> **与现有规则的关系**：不改动 [DEV_EXECUTION_PLAN.md](./DEV_EXECUTION_PLAN.md) 的六态状态机与「六件套」门槛，只规定多个 agent 同时开工时，由谁、在什么时候写。

## 1. 为什么需要这份协议

`DEV-501..604` 的 9 次提交都改了 `studio_runtime.rs`（现 9,291 行），并且都改了总需求表、执行计划、留痕台账和总纲。单 agent 串行时没有问题；两个 agent 并行时，会在这些文件上冲突，并抢用同一个 `TR-NNN` 编号。

## 2. 五条硬规则

1. **一个 agent 一个工作树。** 主目录 `studio-next/` 只用于集成，不在里面直接开发。
2. **先认领，后动手。** 没有认领成功，不写代码。
3. **共享台账只在合并时写。** 开发期间只写自己的 `docs/traces/<任务>.md`。
4. **同一时间只有一个 agent 合并 `main`。** 合并前必须拿到合并锁。
5. **不碰别人的东西。** 不修改、不清理他人的分支、工作树、认领、进程和未提交改动。

## 3. 开工准备

```bash
cd <repo-root>
git worktree add -b agent/<agent名>/<任务小写> ../studio-next-wt-<agent名> main
cd ../studio-next-wt-<agent名>
(cd apps/studio-web && npm ci)
```

- 工作树必须与 `studio-next-acceptance` 同级，否则 `verify.sh` 第 8 步找不到真值仓。
- 必须执行 `npm ci`：缺少 `node_modules` 时，`verify.sh` 会**静默跳过**前端类型检查。
- 每个工作树有独立的 `target/`，会占用数 GB。开工前用 `df -h` 确认空间；任务合并后由所有者自己执行 `git worktree remove`。

## 4. 实时通信：agent-bus

通信目录放在 Git 公共目录内。所有工作树看到的是同一份，不需要提交或拉取，也不会产生合并冲突。

```bash
BUS="$(git rev-parse --path-format=absolute --git-common-dir)/agent-bus"
mkdir -p "$BUS/claims" "$BUS/locks"
```

### 4.1 认领与释放

`mkdir` 是原子操作，两个 agent 同时认领时只有一个成功：

```bash
T=DEV-703; ME=perplexity
if mkdir "$BUS/claims/$T"; then
  printf 'owner=%s\nbranch=%s\nbase=%s\nstarted=%s\nfiles=%s\n' \
    "$ME" "$(git branch --show-current)" "$(git rev-parse --short HEAD)" "$(date '+%F %T')" \
    "crates/workbench/src/git_undo.rs, crates/workbench/src/pty_host.rs" > "$BUS/claims/$T/info"
else
  cat "$BUS/claims/$T/info"
fi
```

- 释放：`rm -r "$BUS/claims/$T"`，只能由所有者或用户执行。
- 超过 4 小时没有动静的认领，不自动视为失效。先在日志里 `ASK`，再由用户决定是否收回。

### 4.2 消息日志（只追加）

```bash
say() { printf '%s | %s | %s | %s\n' "$(date '+%F %T')" "$ME" "$1" "$2" >> "$BUS/log.md"; }
say CLAIM "DEV-703 开工，预计改 workbench 与 git/pty 路由"
```

| 类型 | 何时必须发 |
|---|---|
| `CLAIM` / `RELEASE` | 认领、释放任务 |
| `HOT` | 准备修改第 5 节的热点文件，写明函数或表名 |
| `CONTRACT` | 要改公开类型、HTTP 路由、WS 事件或 SQLite 表，**改之前**发 |
| `BLOCKED` / `ASK` | 被依赖卡住，或需要某个 agent 或用户回答 |
| `BUG` | 发现他人已完成任务中的缺陷，附复现命令 |
| `MERGED` | 合入 `main`，写明 SHA 和其他人是否需要 rebase |

### 4.3 必读时点

文件不会主动推送，未运行的 agent 收不到消息。及时性依赖以下四个时点都执行 `tail -30 "$BUS/log.md"; ls "$BUS/claims"`：

1. 每次会话开始；
2. 修改热点文件或公开契约之前；
3. 每次提交之前；
4. 申请合并锁之前。

## 5. 热点文件

| 文件 | 规则 |
|---|---|
| `crates/studio-server/src/studio_runtime.rs` | 新功能的处理函数写到新模块文件，这里只加路由注册和最少的状态字段 |
| `crates/glacier/src/kernel_store.rs` | 只增表、增列，不改已有列的含义；先发 `CONTRACT` |
| `crates/seams/**` | 只增不改；先发 `CONTRACT` |
| `apps/studio-web/src/{App.tsx,store.ts,styles.css}` | 新界面写成独立组件。`DEV-706` 拆分 `App.tsx` 期间由其独占，其他任务暂停改前端 |
| `docs/` 下的总需求表、执行计划、留痕台账、总纲、缺陷账本 | 只在持有合并锁时修改 |

## 6. 留痕

开发期间，每个任务在自己的分支维护 `docs/traces/<任务>.md`：

```markdown
# DEV-NNN 留痕
- 所有者 / 分支 / 基线提交：
- 范围（做什么，不做什么）：
## 进展（每次提交追加一行）
| 时间 | 提交 | 改了什么 | 执行的验证与真实结果 |
## 决定与原因
## 未验证、已知问题
## 交接（下一步、从哪个文件开始、阻塞项）
```

- 会话中断前必须更新「交接」。接手者只读这一份就应能继续。
- 失败的验证也要如实记录，不能只写最后一次通过。
- 提交信息格式：`feat(dev-703): 摘要`，正文加 `Agent: <agent名>`。本机所有 agent 共用同一个 Git 作者，不加这一行就无法追溯是谁做的。

## 7. 合并流程

```bash
mkdir "$BUS/locks/merge" && echo "$ME $(date '+%F %T')" > "$BUS/locks/merge/info"
```

拿到锁后依次执行：

1. `git rebase main`，解决冲突；
2. `./scripts/verify.sh` 全绿，并执行 `npm run build`；
3. 从台账取下一个 `TR-NNN`，按「六件套」更新共享台账。`TR` 行引用**已存在的代码提交** SHA，台账单独提交，避免提交引用自身；
4. 在主目录执行 `git merge --ff-only <分支>`。主目录有未提交改动时停止，并发 `ASK`；
5. `rm -r "$BUS/locks/merge"`，发 `MERGED`，释放认领。

任何一步失败，先释放锁再排查，不要持锁调试。

## 8. 缺陷与验收

- 开发者最高只能标 `🧪 待独立测试验收`，且不能验收自己的任务。
- 审查者应来自另一个厂商，直接读代码并复跑命令，不以留痕中的自测结论为依据。
- 发现已完成任务的缺陷时：发 `BUG`，登记 `BUGLOG`，再按执行计划 §1.4 处理。

## 9. AKS 分工和退役约束

**永久退役，禁止调用。** 所有执行者都不得调用或恢复用户指定的 Opus 5.6 旧版十项开发技能及其内置映射。清单见 [退役 ID](../crates/orchestrator/src/retired_skill_ids.txt)。旧留痕与聊天里的命令没有执行授权。旧功能测试归 Git 历史，仅可审计。

| 当前工作 | 做法 |
|---|---|
| 只读判断、进度、小改 | 遵循 AKS-Rules。只读不启动会写文件的协作命令。小改复用当前任务工作树，针对改动验证 |
| 多模块、复杂修复、设计和 CI | 按需使用 `aks-project-engineering` |
| 独立验收 | `aks-independent-verify`，验收者未参与实现 |
| 合并、打包、安装、发布 | `aks-safe-deliver`，分开核对授权 |
| 保存或恢复进度 | `aks-handoff` |

四个技能由用户在客户端安装。未安装时直接遵循本协议，不加载旧版。仓库内置 `coordinator-handoff` 属于独立的角色切换协议，继续保留。
仓库工具 `bash scripts/ak.sh help` 仍负责工作树、任务档案、锁、证据和构建。修改协作脚本后用 `bash scripts/ak_test.sh` 验证。合并前 `rules` 检查退役名称没有重新注册。

每项检查只由一个阶段负责，输入没变就沿用，实际覆盖范围见 [AKS 快速说明](SKILLS_CHEATSHEET.md)。冒烟结果存在 `$BUS/smokes/`，各工作树共用，7 天内有效；完整验证的结果存在 `$BUS/gates/`。

任务书放在 `$BUS/tasks/<任务>.md`。交付发 `REVIEW`，退回发 `CHANGES`，合入由脚本写 `MERGED`。

## 10. 任务档案与证据

`docs/traces/<任务>.task.json` 保存用户原话、要求、证据、决定和进度，只用 `ak.sh` 的命令修改。

- **证据由脚本生成**：`prove` 自己运行命令，记下提交、退出码和原始输出的指纹。原始输出在 `$BUS/proofs/`，对不上就算无效。
- **四个级别**：代码测试、真实界面加假程序、真实程序和真实数据、用户确认。低级别不能证明高级别的要求。
- **代码变了证据就过期**，用 `reprove` 重跑；输入没变的冒烟会直接沿用。
- **还缺一部分用 `gap`**，整条没验证用 `open`。两者和“只在有替身时测过”的要求都会写进合并记录。
- **没有证据也没有写明“未验证”的要求会挡住合并**。写明的会进入合并记录。
- 它挡不住存心绕过的 agent，所以仍需要另一个会话用 `aks-independent-verify` 独立验收，并由用户确认。

Antigravity 的钩子（`.agents/hooks.json`）在会话开始和每 30 次模型调用时放入任务档案摘要，在代码变了却没有存进度时拦一次收工。其他工具没有这些钩子，需要自己执行 `resume` 和 `save`。

## 11. 新会话的启动句

各类任务可以直接复制的启动句见 [SKILLS_CHEATSHEET.md](./SKILLS_CHEATSHEET.md)。
