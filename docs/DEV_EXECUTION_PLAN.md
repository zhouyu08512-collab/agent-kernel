# AK Studio (`studio-next`) 可执行开发任务总规划表（Sprint 5 – Sprint 9 · 留痕与独立验收版）

> [K385 变更与验收范围](traces/V51-K-001.md#k385) · V51-K-001 已接入 B 指针和按画面反馈重新规划。下一项业务验证为完整包一次自主跨平台比较，记录来源、通勤和结论，受阻时如实记录，不人工接管补齐。

> **权威依据**：[MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md](./MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md)（10 模块 / 50 功能）+ 10 份独立模块技术规格书（`docs/specs/01..10-*.md`）
> **配套账本**：[CHANGE_TRACE_LOG.md](./CHANGE_TRACE_LOG.md)（永久修改与驳回留痕）· [BUGLOG.md](./BUGLOG.md)（缺陷与用户实测反例）· [STUDIO_MASTER_HUB.md](./STUDIO_MASTER_HUB.md)（总纲锚点）
> **基线提交**：`studio-next@df8be587a32f`（代码基线 `7623e9217fc2` / `sprint4-vision-review-ui-v1`） · **更新日期**：`2026-12-24`
> **三类独立诚实判定**：验收工具 `PASS(自测，待独立D复核)` · 候选产品 **`UNVERIFIED`**（`0 / 50` 独立验收通过）· 发布授权（方案 A）**`CONDITIONS_NOT_MET`**

---

## 一、任务全生命周期状态机、强制留痕与「用户实测驳回 → 重新梳理」硬流程

### 1.1 任务与功能状态流转图

```mermaid
stateDiagram-v2
    [*] --> TODO
    TODO --> IN_PROGRESS: "认领切片并按规格书开工"
    IN_PROGRESS --> PENDING_ACCEPTANCE: "代码+接线+UI+契约测试+烟测+全套文档修订+TR留痕"
    PENDING_ACCEPTANCE --> ACCEPTED: "独立第三方C/D/E与用户实测全通过"
    PENDING_ACCEPTANCE --> USER_REJECTED: "用户或独立测试发现任意问题(立刻标不可用)"
    ACCEPTED --> USER_REJECTED: "回归或用户后续实测发现问题(立刻撤销通过)"
    USER_REJECTED --> REANALYSIS: "登记REJ留痕+写入BUGLOG+重梳并修订specs规格书"
    REANALYSIS --> IN_PROGRESS: "派生DEV-FIX返工任务+补齐永久回归测试"
    ACCEPTED --> [*]
```

### 1.2 六态唯一定义（开发方严禁自签 `✅`）

| 状态标签 | 机器码 | 允许写入角色 | 含义与硬约束 |
|---|---|---|---|
| `📋 待开发` | `TODO` | 规划 / 开发 | 已明确归属 Sprint、规格书锚点与验收标准，尚未开工 |
| `🚧 开发中` | `IN_PROGRESS` | 开发（`B`） | 正在实现代码、接线运行时、补正反例契约测试或返工修复 |
| `🧪 待独立测试验收` | `PENDING_ACCEPTANCE` | 开发（`B`）**最高可写态** | **开发完成态（非产品通过）**：已满足「库+运+UI/CLI+正反例测试+烟测+全套文档修订+`TR-NNN` 留痕」，正式移交独立第三方测试与用户实测 |
| `🚫 不可用（用户实测驳回 · 待重梳）` | `USER_REJECTED` | **用户 / 独立测试（`C/D`）即时触发** | 文档或开发虽已标完成，但**实测存在任何问题即立刻翻转为此状态**；强制暂停后续宣称，进入「`REJ-NNN` 留痕 → `BUGLOG` 建档 → 重新梳理 `specs/NN-*.md` → 派生 `DEV-FIX-NNN` 返工」闭环 |
| `✅ 独立验收通过` | `ACCEPTED` | **仅独立复核（`D`）+ 用户确认** | 通过全部黑盒正反例与真机实测确认可用（当前 **`0 / 50`**） |
| `⏸️ 延后（Deferred）` | `DEFERRED` | 架构（`A`） | 显式冻结至前置核心闭环过关或实证胜出后启动（仅 3 项 `P3`） |

### 1.3 每完成一个 `DEV-NNN` 切片的「六件套同步修订与留痕」硬门槛

任何任务在未全部完成以下 6 项前，**禁止标记为 `🧪 待独立测试验收`**，也禁止进入下一个任务：
1. **代码与测试达标**：所有新增公开 Rust 模块均有实际执行的正反例契约测试；`./scripts/verify.sh` 全绿（`fmt` + `clippy -D warnings` + `git_probe` + `ci_gates` + 独立真值仓 `12/12`）+ 真实服务端/前端端到端烟测通过。
2. **修订总需求表**：更新 [MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md](./MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md) 中对应 `FNN-MM` 行的四维签 `[库/运/UI/机]`、主状态设为 `🧪 待独立测试验收`、刷新模块与全表汇总数字。
3. **修订对应模块规格书**：更新 `docs/specs/NN-*.md` 的 `§1 当前代码实盘与真实接线状态` 表，并在 `§4 本模块修改留痕与独立验收记录` 追加一行记录。
4. **修订本执行规划表**：将对应 `DEV-NNN` 行状态更新为 `🧪 待独立测试验收`，填入 Git Commit SHA、实测命令摘要与移交测试要点。
5. **写入永久修改留痕**：在 [CHANGE_TRACE_LOG.md](./CHANGE_TRACE_LOG.md) 追加 `TR-NNN` 记录（时间、Commit、关联 `DEV-NNN`/`FNN-MM`、修改文件列表、验证证据、状态变迁）。
6. **缺陷同步入账（如适用）**：若本切片修复了任意历史 Bug 或用户驳回项，同步更新 [BUGLOG.md](./BUGLOG.md) 写明根因与永久回归测试名；每完结一个 Sprint 同步更新 [STUDIO_MASTER_HUB.md](./STUDIO_MASTER_HUB.md)。

### 1.4 用户实测发现问题时的「不可用标记 + 重新梳理」强制 SOP

一旦文档已标记完成（`🧪 待独立测试验收` 或 `✅`），而用户（或独立测试官）实测出现任何不符合预期的问题，必须按以下 4 步**无条件执行**：
1. **即时翻红标不可用（0 辩解）**：立刻将 [MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md](./MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md) 对应 `FNN-MM`、本表对应 `DEV-NNN` 及 `docs/specs/NN-*.md` §4 状态翻转为 **`🚫 不可用（用户实测驳回 · 待重梳）`**。
2. **双账本留痕**：在 [CHANGE_TRACE_LOG.md](./CHANGE_TRACE_LOG.md) 的 `§二` 追加 `REJ-NNN` 驳回记录（用户原话/操作步骤/实际现象/期望结果），并在 [BUGLOG.md](./BUGLOG.md) 登记 `SN-BUG-NNN`（状态 `Open · User Rejected`）。
3. **强制重新梳理设计（禁止盲目打补丁）**：重读对应 `docs/specs/NN-*.md`，查明为什么原设计、接线或自测漏掉了真实使用场景；在规格书中修订方案与第三方反例测试条件，并将修订摘要记入 `§4`。
4. **派生返工任务并补永久回归**：在本表 `§六` 创建 `DEV-FIX-NNN`（高优插队，阻塞后续依赖项），实现修复 + 写入**能精准复现用户原问题的自动化回归测试** + 跑完 `verify.sh` 与实机烟测 + 全套文档留痕后，才可重新提交为 **`🧪 待独立测试验收`** 供用户复测。

---

## 二、12 个未接线库模块 (`UNWIRED_LIB_ONLY`) 100% 清零任务绑定表

| # | 未接线底层库模块 | 所属功能 ID | 唯一认领任务 | 预计清零阶段 | 当前状态 |
|---:|---|---|---|---|---|
| 1 | `crates/glacier/src/action_intent_wal.rs` | `F01-01` | `DEV-501` | Sprint 5 | `🧪 已接线（待独立验收）` |
| 2 | `crates/glacier/src/freeze_boundary.rs` | `F01-04` | `DEV-501` | Sprint 5 | `🧪 已接线（待独立验收）` |
| 3 | `crates/glacier/src/egress_client.rs` | `F01-03` | `DEV-502` | Sprint 5 | `🧪 已接线（待独立验收）` |
| 4 | `crates/glacier/src/process_supervisor.rs` | `F01-05` | `DEV-502` | Sprint 5 | `🧪 已接线（待独立验收）` |
| 5 | `crates/glacier/src/tier1_sandbox.rs` | `F01-03`, `F04-01` | `DEV-502` | Sprint 5 | `🧪 已接线（待独立验收）` |
| 6 | `crates/gateway/src/unified_session.rs` | `F05-03` | `DEV-503` | Sprint 5 | `🧪 已接线（待独立验收）` |
| 7 | `crates/gateway/src/quota_and_attribution.rs` | `F03-05` | `DEV-604` | Sprint 6 | `🧪 已接线（待独立验收）` |
| 8 | `crates/orchestrator/src/handoff_and_loop.rs` | `F05-05` | `DEV-702` | Sprint 7 | `🧪 已接线（待独立验收）` |
| 9 | `crates/workbench/src/browser_sandbox.rs` | `F06-05` | `DEV-704` | Sprint 7 | `🧪 已接线（待独立验收）` |
| 10 | `crates/arena/src/concurrent_arena.rs` | `F09-01` | `DEV-708` | Sprint 7 | `🧪 已接线（待独立验收）` |
| 11 | `crates/seams/src/pending_action.rs`（原在 `hyperdive`） | `F02-05` | `DEV-804` | Sprint 8 | `🧪 已接线（待独立验收）` |
| 12 | `crates/seams/src/task_guards.rs`（原在 `hyperdive`） | `F02-05` | `DEV-804` | Sprint 8 | `🧪 已接线（待独立验收）` |

---

## 三、Sprint 5 – Sprint 9 全量 25 个竖切开发任务明细表

### Sprint 5 · P0 微内核真接线、SQLite 持久化会话与零关键词显式群聊路由 {#sprint-5}

> **阶段出口**：消灭全部 6 个底座/会话未接线库；重启服务对话/线程/队列 100% 不丢；`REQ-244` `R1–R8` 全绿；所有 5 个任务全部同步修订文档、写入 `TR-NNN` 并进入 **`🧪 待独立测试验收`**。

| 任务 ID | 优先级 / 依赖 | 覆盖功能与规格锚点 | 消灭未接线库 | 具体代码与运行时交付清单 | 完成后必修订文档（留痕清单） | 开发自检门禁 & 独立第三方/用户验收标准 | 当前状态 |
|---|---|---|---|---|---|---|---|
| **`DEV-501`** | `P0` · 无前置 | [`F01-01`](./specs/01-microkernel-wal-security.md#f01-01), [`F01-04`](./specs/01-microkernel-wal-security.md#f01-04) | `action_intent_wal.rs`, `freeze_boundary.rs` | ① `studio-server` 副作用入口（`/api/git/undo`、`/api/workspace/write`、`/api/pty/write`、`/api/kernel/budget`）统一走 `KernelStore` 单事务 `ActionIntentWal`（WAL 前 `0600`、先 `fsync` 落盘 `Dispatching` + 单写者 `lease_epoch`）；② 启动调用 `recover_after_crash()` 并提供 `/api/kernel/unresolved` + `/api/kernel/unresolved/resolve` 与前端非阻塞人工处置卡（零自动重放）；③ 接入 `FreezeBoundary`（4 重软链 + 16B 随机 `Owner Token`）与 `/api/workspace/{freeze,unfreeze,write}` + `PtyHost` 冻结/无头 `guardUnavailable -> Deny` + 全量 `SafeRepoPath` 校验与前端冻结 UI；④ `KernelStore` 增补 4 泳道 Outbox（`/api/kernel/outbox`）与关闭前 `PRAGMA optimize` | `MASTER_REQUIREMENTS`、`specs/01`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG`（已同步） | **自检已过（`TR-005`）**：`verify.sh`（`105/105` 测试、`15/15` CI 植入、`12/12` 真值仓）+ `studio-web` 构建 + 实机 `SIGKILL` 崩溃恢复/4 泳道/符号链接逃逸/错 Token 烟测 PASS；**独立验收 (`A02`/`CORE-02`/`A11`)**：`Dispatching` 后 `SIGKILL` 重启恢复 `Unknown` 重复执行=`0`；10 并发同 `action_id` 执行=`1`；`link/..`、错 `Owner Token`、`/`/`$HOME`/iCloud 100% 拒收 | `🧪 待独立测试验收` |
| **`DEV-502`** | `P0` · 依赖 `DEV-501` | [`F01-02`](./specs/01-microkernel-wal-security.md#f01-02), [`F01-03`](./specs/01-microkernel-wal-security.md#f01-03), [`F01-05`](./specs/01-microkernel-wal-security.md#f01-05) | `egress_client.rs`, `process_supervisor.rs`, `tier1_sandbox.rs` | ① 全仓模型/外发请求前置过 `EgressClient::record_before_send()`（46 正则 + Luhn + bech32 + 3 对齐 Base64URL + 1MiB Fail-Closed + PEM/GCP 整包丢弃）并持久化 SQLite 哈希链 `egress_receipts`（`/api/kernel/egress{,/check}` + 前端卡片）；② `live_adapters`、`pty_host`（`/bin/zsh -f +m +Z`）、`live_voice_daemon` 统一接 `ProcessGroupHandle` + 锁无关 `AtomicU32 active_pgid` 与 `DirectEStopController` 联动强停；③ `live_voice_daemon` 统一复用 `glacier::tier1_sandbox`；④ `studio_events` 表落盘 + 异步 `control-event-persist` + 脱敏 `tool_*`/`evaluation_completed` 事件 + 跨重启 WS `last_seq` 控制泳道 `Stop/E-Stop` 抢占 | `MASTER_REQUIREMENTS`、`specs/01`、`specs/04`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG`（已同步） | **自检已过（`TR-006`）**：`npm run build` + `verify.sh`（`107/107` Rust 测试、`15/15` CI 植入、Mach-O、6 场景回滚、`12/12` 真值仓）+ 实机 `studio-server` 重启 WS 烟测（`egress_verified_count=1`, `server1_events=12`, `ws_replayed=12`, `ws_estop_latency_us=21`）PASS；**独立验收 (`A01`/`CORE-01`/`A10.1–10.4`)**：SQLite 独占写锁期间急停 `<20ms` 阻断并强杀子进程组；Tier-1 外连 `EPERM`；3 偏移 Base64 活密钥与 PEM 100% 拦；篡改哈希链 100% 检出 | `🧪 待独立测试验收` |
| **`DEV-503`** | `P0` · 依赖 `DEV-501` | [`F05-03`](./specs/05-partner-orchestrator-sessions.md#f05-03) | `unified_session.rs` | ① `KernelStore` 新增 `workspaces` / `threads` / `messages` / `thread_queues` 表；② 彻底删除 `studio_runtime.rs:92` 内存 `Vec<StudioMessage>`，接入 `UnifiedSessionProjection`；③ 落地多项目切换、多话题 Threads CRUD、消息编辑/重生成/分叉、只读旁路追问（`Side Note`）；④ 新增 `POST /api/chat/cancel`（`stopping→cancelled\|stop_unknown`）与 `Queue/Steer` 持久化（崩溃恢复校验历史绝不重跑 LLM）；⑤ 前端接线项目/线程列表、停止与队列控制 | `MASTER_REQUIREMENTS`、`specs/05`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG`（已同步） | **自检已过（`TR-007`）**：`npm run build`（`448ms`）+ `verify.sh`（`113/113` Rust 测试、`15/15` CI 植入、Mach-O、6 场景回滚、`12/12` 真值仓）+ 实机 `studio-server` 重启烟测（`workspaces=2`, `threads=3`, `messages=2`, `queue=1`, `side_note_persisted=false`, `idle_cancel=stop_unknown`）PASS；**独立验收 (`CORE-01`/`VOICE-03`/`REQ-041/153/169`)**：重启 `studio-server`/`studio-desktop` 全部项目、线程、消息、队列 100% 恢复；切项目/切线程旧响应丢弃；点击 `Stop` 立即中止零延迟写；崩溃恢复队列零重复调 LLM | `🧪 待独立测试验收` |
| **`DEV-504`** | `P0` · 依赖 `DEV-503` | [`F05-02`](./specs/05-partner-orchestrator-sessions.md#f05-02) | — | ① 落地 `REQ-244` 4 级确定性零关键词群聊路由 `Direct > Explicit > Owner > TeamDefault(只读)`；② 在 `threads` 持久化 `active_bot_id` 与 `write_granted`；未授权可写角色强制 `plan` 只读；③ 严格末行 `<<handoff:role_id\|reason>>` 解析落盘 + 前端人工确认交接卡（绝不自动执行）；④ 5 模式群聊含真盲审 `independent`（隐去前序工程师自评）+ `botSource` 降权与跳数上限（`hops<=3`/`单线程<=12`）；⑤ 落地 `R1–R8` 全自动正反例测试套件 | `MASTER_REQUIREMENTS`、`specs/05`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG`（已同步） | **自检已过（`TR-008`）**：`npm run build`（`447ms`）+ `verify.sh` 全 8 阶段 PASS（`117/117` Rust 测试、`15/15` CI 植入、Mach-O、6 场景回滚、`12/12` 真值仓）+ 实机 `studio-server` 烟测（`initial_default=partner`, `reject_writable_default=400`, `bug154_bot=architect/plan`, `designer_mode=workspace_write`, `blind_stripped=2`, `hop_cap=409`）PASS；**独立验收 (`R1–R8`/`A05`/`DESK-02`)**：架构师聊「设计」不切设计师；40 条含关键词消息全留只读且路由 LLM=`0`；未点交接卡写入=`0`；`independent` 盲审输入 0 工程师结论；附 5 步真机截图验收 | `🧪 待独立测试验收` |
| **`DEV-505`** | `P0` · 依赖 `DEV-504` | [`F05-01`](./specs/05-partner-orchestrator-sessions.md#f05-01) | — | ① 接通 `partner_orchestrator.rs` 四项可独立开关辅助（推荐专业工作流 / 转换专业需求 / 引导提问 / 按原话执行）；② 接入 `MethodPackV1` 检索展示（绝不擅自启用）；③ 落地三态分离（偏好静音不重放 / 版本化决定 / 执行单次）与中途改向级联作废旧审批；④ 旧项目升级自动补入 `partner` 并保留自定义名称/头像/历史会话；⑤ 硬锁 `can_self_approve=false` & `can_override_verifier=false` | `MASTER_REQUIREMENTS`、`specs/05`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG`（已同步） | **自检已过（`TR-009`）**：`npm run build`（`592ms`）+ `verify.sh` 全 8 阶段 PASS（`119/119` Rust 测试、`15/15` CI 植入、Mach-O、6 场景回滚、`12/12` 真值仓）+ 实机 `studio-server` 双实例重启烟测（`method_pack_found=mobile_video_subtitles_v1`, `self_approve=403`, `verifier_override=403`, `rejected_suppressed_after_restart=true`, `pivot_invalidated=409`, `single_use_scope_and_replay=409`, `legacy_roster_upgraded_and_persisted=true`）PASS；**独立验收 (`ADR-024`/`REQ-070..075/078`)**：全关建议按原话执行 0 降级；静音后重启/换模型不重放旧提议；中途改向（横屏→竖屏）自动作废旧审批；`partner` 越权自批/改验收拦截率 100% | `🧪 待独立测试验收` |

---

### Sprint 6 · 全厂商官方模型网关、多账号隔离槽、真实回执守恒与异步额度体系 {#sprint-6}

> **阶段出口**：消灭 `quota_and_attribution.rs` 未接线库；删除 `effort: Low` 硬编码；4 大官方厂商流式通道全部跑通；洁净首启 0 账号 0 被动 CLI 调用；所有 4 个任务全部修订文档、留痕并进入 **`🧪 待独立测试验收`**。

| 任务 ID | 优先级 / 依赖 | 覆盖功能与规格锚点 | 消灭未接线库 | 具体代码与运行时交付清单 | 完成后必修订文档（留痕清单） | 开发自检门禁 & 独立第三方/用户验收标准 | 当前状态 |
|---|---|---|---|---|---|---|---|
| **`DEV-601`** | `P0` · 依赖 `DEV-502` | [`F03-01`](./specs/03-model-gateway-accounts-quota.md#f03-01), [`F03-04`](./specs/03-model-gateway-accounts-quota.md#f03-04) | — | ① 重构 `studio-server` 全部聊天/语音/多角色调用统一经 `ModelGateway` 调度（前置 `BillingPolicy` 三档校验 + `EgressClient` + 锁版 `<=30` 行 `ModelOverlay`）；② 升级轮次级回执核验：分离锁定/请求/实证三字段，缺失诚实标「模型未确认」禁回填；③ 落地 `C01` 终态污染铁律（任一 `rejected/aborted` 永久判败）与 `C05` 用量守恒（`cache<=input`、`reasoning<=output`、流内与终态一致，失败留已知成本） | `MASTER_REQUIREMENTS`、`specs/03`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG`（已同步） | **自检已过（`TR-010`）**：`npm run build`（`458ms`）+ `verify.sh` 全 8 阶段 PASS（`122/122` Rust 测试、`15/15` CI 植入、Mach-O、6 场景回滚、`12/12` 真值仓）+ 实机 `studio-server` 烟测（`default_policy=subscription_only`, `paid_api_chat_receipt=billing_policy_blocked`, `overlay_31_lines=400`, `c01=409`, `c05=409`, `conflicting_frame=409`, `valid_receipt=200`）PASS；**独立验收 (`H10`/`A10.2(Tier 2)`/`B03`/`C01`/`C05`)**：`SubscriptionOnly` 100% 拒付费 API；先 `turn.rejected` 后 `turn.completed` 必判败；流内 `55+44` 终态 `5+4` 必拒；冲突模型回执 100% 阻断 | `🧪 待独立测试验收` |
| **`DEV-602`** | `P1` · 依赖 `DEV-601` | [`F03-02`](./specs/03-model-gateway-accounts-quota.md#f03-02) | — | ① 升级 `CodexAppServer`：`ephemeral:false` + 跨重启 `thread/resume` + 75% `thread/compact/start` + 发后断连零重放 + `account/rateLimits/updated` 推流；② 抽象通用 ACP 底座支持 `agy acp` 与 `gemini` CLI（`session/load`, `session/set_model`, `session/cancel`）；③ 新增 `Claude Code CLI` 双向 `stream-json --permission-prompt-tool stdio` 持久适配器；④ 新增严格隔离流式 `custom_api`（`openai_compat`/`anthropic`/`gemini_api` SSE，`0600` 独立 `api_key`，仅 `AllowPaidApi` 放行，防 URL 伪造与 CRLF 注入，前置 SQLite `egress_receipts`） | `MASTER_REQUIREMENTS`、`specs/03`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG`（已同步） | **自检已过（`TR-011`）**：`npm run build`（`486ms`）+ `verify.sh` 全 8 阶段 PASS（`127/127` Rust 测试、`0` 失败/`0` 忽略、`15/15` CI 植入、Mach-O、6 场景回滚、`12/12` 真值仓）+ 实机 `studio-server` 烟测（`post=200`, `key_file_mode=0600`, `sqlite_secret_absent=true`, `unlisted_host=403`, `spoof_host=403`, `custom_api_sub_receipt=billing_policy_blocked`, `gemini_installed=true/honest_jsonrpc_err`, `claude_installed=false/honest_missing_cli`）PASS；**独立验收 (`REQ-218/219/222`)**：重启后 `thread/resume` 记住上下文锚点词；发后断连零重复派发；全厂商支持流式 `text_delta` 喂首句播报；`custom_api` Key 不混入主配置且权限 `0600` | `🧪 待独立测试验收` |
| **`DEV-603`** | `P1` · 依赖 `DEV-602` | [`F03-03`](./specs/03-model-gateway-accounts-quota.md#f03-03) | — | ① 新增 `crates/gateway/src/account_vault.rs`：实现多账号目录隔离（`CODEX_HOME` + `file` 存储 `0700/0600`、`AGY_PROFILE` + 独立 `HOME`、`CLAUDE_CONFIG_DIR`、`GEMINI_CONFIG_DIR`、`custom_api`）；② 洁净首启 0 示例账号、被动启动/刷新/看设置页 0 外部 CLI 调用；③ 落地 `/api/accounts` CRUD、`login`（浏览器/设备码/终端 3 模）、`refresh-models`（官方 `model/list`）；④ **删除 `studio_runtime.rs` 全部硬编码 `ReasoningEffort::Low`**，全链路透传 `low/medium/high/max` 并硬禁 `persistent` 与无人值守 `max` | `MASTER_REQUIREMENTS`、`specs/03`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG`（已同步） | **自检已过（`TR-012`）**：`npm run build`（`473ms`）+ `verify.sh` 全 8 阶段 PASS（`131/131` Rust 测试、`0` 失败/`0` 忽略、`15/15` CI 植入、Mach-O、6 场景回滚、`12/12` 真值仓）+ `grep` 确认 `studio_runtime.rs` `0` 处 `ReasoningEffort::Low` + 实机 `studio-server` 烟测（`clean_accounts=0`, `passive_cli_invocations=0`, `codex_cfg_mode=0o600`, `codex_file_store=true`, `login_cli_invocations=0`, `effort_requested=high`, `effort_confirmed=null`, `persistent=400`, `unattended_max=400`, `ghost_slot=404`, `after_delete=0`）PASS；**独立验收 (`VOICE-05`/`REQ-140/150`/`BUG-053/121`)**：空配置启动 0 账号 0 外部 CLI 进程；显式切账号/模型/思考深度三方一致；无人值守 `persistent` 100% 拒绝 | `🧪 待独立测试验收` |
| **`DEV-604`** | `P1` · 依赖 `DEV-603` | [`F03-05`](./specs/03-model-gateway-accounts-quota.md#f03-05) | `quota_and_attribution.rs` | ① 将 `quota_and_attribution.rs` 接入 `studio-server` 后台单飞刷新器（健康 180s TTL / 失败 600s 退避，对话同步路径 `0ms` 阻塞）；② 3 信号隔离 + 身份指纹三明治核验防串号 + `/api/quota` 输出 3 级父子层级（Antigravity 双池 / Codex 5h & Weekly）；③ 显式槽位耗尽/不可用走 `StrictWait` 禁静默切号；④ 接入 `REQ-054` 失败归因（断网不降级、自动升级默认关）；⑤ 解绑普通对话 Token 上限、工程任务严守 `RootTaskBudget` | `MASTER_REQUIREMENTS`、`specs/03`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG`（已同步） | **自检已过（`TR-013`）**：`npm run build`（`485ms`）+ `verify.sh` 全 8 阶段 PASS（`135/135` Rust 测试、`0` 失败/`0` 忽略、`15/15` CI 植入、Mach-O、6 场景回滚、`12/12` 真值仓）+ 实机 `studio-server` 烟测（`vendors=antigravity+codex`, `sync_chat_blocking_ms=0`, `sandwich_drift=409`, `strict_wait=429`, `switched_slot=false`, `switched_model=false`, `req054_consumes_handoff=false`, `req054_escalated=false`, `ordinary_chat_3_turns_ok=true`, `engineering_budget_cap=409`）PASS；**独立验收 (`B01`/`REQ-054/217/218`)**：额度刷新阻塞对话 = `0ms`；跨号信号 100% 拒；指定号耗尽静默换号 = `0`；普通对话高用量不中断、工程任务超预算即停 | `🧪 待独立测试验收` |

---

### Sprint 7 · 完整协作治理、开发工作台、记忆自动注入与 Grok Build v2 旗舰工作台 {#sprint-7}

> **阶段出口**：消灭 `handoff_and_loop.rs`、`browser_sandbox.rs`、`concurrent_arena.rs` 全部 3 个未接线库；补齐 `E1` 前端 AST 门禁；前端全量升级 Grok Build v2（0 原生 `<select>`、3D 休眠头像、`MarkdownView`、10 页设置、7 支柱、`17421` 预览、双语）；所有 8 个任务逐一同步修订文档、留痕并进入 **`🧪 待独立测试验收`**。

| 任务 ID | 优先级 / 依赖 | 覆盖功能与规格锚点 | 消灭未接线库 | 具体代码与运行时交付清单 | 完成后必修订文档（留痕清单） | 开发自检门禁 & 独立第三方/用户验收标准 | 当前状态 |
|---|---|---|---|---|---|---|---|
| **`DEV-701`** | `P1` · 依赖 `DEV-505` | [`F05-04`](./specs/05-partner-orchestrator-sessions.md#f05-04) | — | ① 落地 `/api/bots` 自定义 Bot CRUD（3D 造型/指令/绑定模型/工具集，硬锁 `can_self_approve=false` & `can_override_verifier=false`）；② 落地渐进权限 `Plan / Ask / Auto` 与 `StudioApprovalBroker`（`/api/approvals/:id/{allow_once,reject}`，过期/错线程/错项目返 `409`、拒批零写入）；③ 落地 `.studio/skills/` 与 `MethodPackV1` `staged/disabled` 全文审批 + `ADR-013` 4 项静态账单校验（UTF-8 字节/Token/角色引用/总注入上下文） | `MASTER_REQUIREMENTS`、`specs/05`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG`（已同步） | **自检已过（`TR-015`）**：`npm run build`（`483ms`）+ `verify.sh` 全 8 阶段 PASS（`140/140` Rust 测试、`0` 失败/`0` 忽略、`19/19` CI 植入含 `F16–F19`、Mach-O、6 场景回滚、`12/12` 真值仓）+ 实机 `studio-server` 烟测（`bot_crud_and_restart=true`, `evil_bot=403`, `delete_builtin=403`, `plan_write=403`, `ask_unapproved=202`, `allow_always=403`, `wrong_thread=409`, `reject_and_replay=[200,409]`, `expired=409`, `allow_once_exec_replay=[200,200,409]`, `pty_high=403`, `skill_bad_sha_ok_bill=[409,200,true]`, `skl001=400`, `method_pack_approve=200`）PASS；**独立验收 (`GATE-01`/`A12`/`REQ-044/135`)**：自定义 Bot 不可自批越权；`Ask` 拒批写入=`0`；死技能/错角色/超字节 Token 100% CI 拦截 | `🧪 待独立测试验收` |
| **`DEV-702`** | `P1` · 依赖 `DEV-504` | [`F05-05`](./specs/05-partner-orchestrator-sessions.md#f05-05) | `handoff_and_loop.rs` | ① 将 `handoff_and_loop.rs` 接入 `studio-server` 自主执行循环（Level 1 软提醒含 19.4× 缓存失效观测 / Level 2 连续 `>=2` 次同失败签名暂停 + `<150` 行 `rotation-handoff.md` 清洁轮换 / Level 3 45m 硬停与禁无人值守 `persistent`）；② 落地反回退 Checkpoint（`Active Decisions` + `Reversals` + provenance + `git HEAD` 漂移强制 `Verify first`）；③ 解析官方流式思考与工具调用，实时经 WS 推送 `activity_step` 事件 | `MASTER_REQUIREMENTS`、`specs/05`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG` | **自检已过（`TR-017`）**：`verify.sh` 中英文环境各 8/8（Rust `157/157`），无头 Chrome 界面检查 0 页面错误，真实 Codex 两轮只读对话通过，明细见 [`traces/DEV-702.md`](./traces/DEV-702.md)；**独立验收 (`ADR-012`/`ADR-018`/`A05`)**：连续 2 次同失败签名必停；`HEAD` 漂移后旧 Checkpoint 自动降级 `Verify first`；时间轴实时流式显示真实步骤耗时 | `🧪 待独立测试验收` |
| **`DEV-703`** | `P1/P2` · 依赖 `DEV-501` | [`F06-01`](./specs/06-workbench-git-pty-review-browser.md#f06-01)（增量）, [`F06-02`](./specs/06-workbench-git-pty-review-browser.md#f06-02), [`F06-03`](./specs/06-workbench-git-pty-review-browser.md#f06-03) | — | ① `git_undo.rs` 补单文件 Stage & `stage-0 blob OID + mode` 精确撤回（并发编辑返 `409` 并备份 `.agent-kernel/diff-recovery`）+ Diff 行级批注 `[file:path#Lxx]` 持久化（行丢报 `anchor_missing`）；② 新增 macOS APFS `clonefile` 秒级 CoW 工作树 + 8 线程索引修补 + 路径重叠拦截 + `POST /api/git/preflight-merge`（禁 `.gitattributes` 裸沙箱 `merge-tree`）；③ `PtyHost` 升级为 WS 实时 `pty_chunk` 推流 + `resize` + ANSI 渲染 + 热重启交接骨架 | `MASTER_REQUIREMENTS`、`specs/06`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG` | **自检已过（`TR-018`）**：`verify.sh` 中英文环境各 8/8（Rust `195/195`），无头 Chrome 走完暂存、撤回、批注、终端、工作树全流程且 0 页面错误，真实 Codex 能按批注作答，明细见 [`traces/DEV-703.md`](./traces/DEV-703.md)；**独立验收 (`CORE-03`/`C07`/`C08`/`A11`/`ADR-017`)**：并发改后撤回必拒并保新编辑；裸沙箱冲突检出不脏 `.git/index`；PTY 实时无手动刷新且 `rm -rf /` 返 `403` | `🧪 待独立测试验收` |
| **`DEV-704`** | `P1/P2` · 依赖 `DEV-602`, `DEV-502` | [`F06-04`](./specs/06-workbench-git-pty-review-browser.md#f06-04), [`F06-05`](./specs/06-workbench-git-pty-review-browser.md#f06-05), [`F06-06`](./specs/06-workbench-git-pty-review-browser.md#f06-06) | `browser_sandbox.rs` | ① 新增 `POST /api/review/run-cross-vendor` 自动调异构官方模型全量 HEAD 盲审 + 磁盘 `±2` 行 + `assert_monotonic_convergence` + `check_deleted_exports` + SQLite 不可降级账本；② 将 `browser_sandbox.rs` 接入 `/api/browser/*` 驱动隔离 Profile Chromium（`--use-mock-keychain`、零个人配置/Cookie/Keychain、ARIA `@eN`、分级令牌、哨兵转义、有头 `handoff()`、L0–L3 纯 Rust RGBA 差分）；③ 新增 `crates/workbench/src/mcp_gateway.rs`（写记忆硬封顶 `Evidence/Hypothesis` 禁写 `Veto/Confirmed`、剥离幻觉字段与上游 OAuth 令牌、全量过 `EgressClient` + 高危带外人工确认） | `MASTER_REQUIREMENTS`、`specs/06`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG` | **② 自检已过（`TR-022`，见 [`traces/DEV-704-browser.md`](./traces/DEV-704-browser.md)）**；**自检**：`verify.sh` + 删导出/幻觉/同厂商 409 + 浏览器隔离令牌/哨兵 + MCP 禁提权正反例；**独立验收 (`ADR-016`/`E7`/`CORE-05`/`F13`/`A05/A10`)**：个人 Chrome/Keychain 读写=`0`；MCP 写 `Veto/Confirmed` 拦截率 100%；带 `Blocker` 无法签 `pass`；无孤儿浏览器进程 | `🧪 待独立测试验收（①②③ 已接线，L2 快照见 [`traces/F06-05-native.md`](./traces/F06-05-native.md)；自动盲审见 [`traces/DEV-704-auto-review.md`](./traces/DEV-704-auto-review.md)）` |
| **`DEV-705`** | `P1/P2` · 依赖 `DEV-503` | [`F07-01`](./specs/07-memory-portability.md#f07-01)（UI增强）, [`F07-02`](./specs/07-memory-portability.md#f07-02), [`F07-03`](./specs/07-memory-portability.md#f07-03), [`F07-04`](./specs/07-memory-portability.md#f07-04) | — | ① 对话前按 **6 条实证 Coding-Agent 规则**自动注入记忆（合成用户段保 KV-Cache、不列标题、压缩重注、隐匿 RRF、尊重「独立视角/关闭个性化」）；② 每次写/删/替代原子同步 `.studio/memory-pages/` `0444` 只读镜像；③ 补齐 `POST /api/memory/import` 验签离线跨项目导入（防篡改/防 AGPL/防秘钥）；④ 交付记忆管理三视图（列表/时间线/HiDPI Canvas 2D 关系图）+ 召回溯源调试器 + 仓信任/10 行 `OwnerCard`/删除审计 UI | `MASTER_REQUIREMENTS`、`specs/07`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG` | **自检已过（`TR-020`，见 [`traces/DEV-705.md`](./traces/DEV-705.md)）**：`verify.sh` + 6 规则注入/关闭个性化/镜像 0444/离线导入篡改拒收测试；**独立验收 (`A07`/`C09`/`REQ-072/075/081/086`/`T-55`)**：删/否决后重建索引召回率=`0%`；关个性化个人偏好注入=`0%`、项目硬约束 100% 保留；断网跨项目导入验签复原 | `🧪 待独立测试验收` |
| **`DEV-706`** | `P1/P2` · 依赖 `DEV-504`, `DEV-603`, `DEV-702` | [`F08-01`](./specs/08-studio-ui-desktop-shell.md#f08-01), [`F08-02`](./specs/08-studio-ui-desktop-shell.md#f08-02), [`F10-02`](./specs/10-governance-acceptance-release.md#f10-02)（补 `E1`） | — | ① 拆分 1,500L `App.tsx` 为清晰模块组件；② 落地 Grok Build v2 14 组纯黑/纯白 Token、无外边距 3 栏 120fps 拖拽、Portal `CustomSelect`（消灭全部原生 `<select>`）、统一 `6px` `QuotaBar`、100% `24×24` SVG、3D Canvas `Lumicore`（0 任务/隐藏页 0 重绘守 `BUG-119`）；③ 落地 `MarkdownView`（高亮/KaTeX/Mermaid/链接预览）、图片多模态拖拽、折叠思考/工具时间轴、诚实名牌、消息编辑/分叉/圆点导航、左置「发送给」+ 3 级选型 + `EffortKineticSlider` + `/`/`@` 补全 + 虚拟列表；④ 在 `scripts/ci_gates.py` 增补 **`E1` 前端 AST 门禁**（零 `<select>`、6 级字阶、`hooks-order-ast`）+ 反例自测 | `MASTER_REQUIREMENTS`、`specs/08`、`specs/10`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG` | **①②④ 自检已过（`TR-024`，见 [`traces/DEV-706.md`](./traces/DEV-706.md)）**：`verify.sh`（含新 `E1` 植入反例）+ `npm run build` + 空闲重绘实测；**独立验收 (`E1`/`BUG-097/119`/`DES-001`)**：0 原生 `<select>`、0 非法字阶、0 Hooks 违序；空闲 8s Canvas `clearRect`=`0`、轮询=`0`；中文输入法回车不误发；缺回执显「模型未确认」 | `🧪 待独立测试验收（③ 剩余项见 [`traces/DEV-706-rest.md`](./traces/DEV-706-rest.md)）` |
| **`DEV-707`** | `P2` · 依赖 `DEV-706`, `DEV-703`, `DEV-705` | [`F08-03`](./specs/08-studio-ui-desktop-shell.md#f08-03), [`F08-04`](./specs/08-studio-ui-desktop-shell.md#f08-04) | — | ① 落地 4 组 10 页全屏开放发丝线设置页（应用/账号与额度/模型与编程/运行与诊断，含多账号槽位页、3 级父子额度、96px Bot 3D 舞台、Worktrees、诊断）；② 落地 `.studio/` 7 支柱项目中心（规则/任务/计划/设计/文档/技能/记忆，隐藏 0 徽标）；③ `studio-server` 启动独立只读端口 `17421`（严格 CSP `connect-src 'none'`）实时产物预览（预览/源码/视口/DOM 点选批注 `<!-- ak-roi -->`/控制台日志）+ Diff `Unified/Split` 与行批注；④ 全链路 ZH/EN 双语切换 | `MASTER_REQUIREMENTS`、`specs/08`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG` | **自检**：`verify.sh`（`E1` PASS）+ `17421` CSP 隔离测试 + 双语构建测试；**独立验收 (`REQ-013/024/027/045/050/163`)**：`17421` 无法读控制 Token 或 `/api/*`；切 10 页横向位移=`0.00px`；原生 `<dialog>` 焦点陷阱完好；中英切换无截断残码 | `🧪 已接线（待独立验收；③ 预览与左右对照，见 [`traces/DEV-707-preview.md`](./traces/DEV-707-preview.md)；② 项目中心已接线，见 [`traces/DEV-707-project-center.md`](./traces/DEV-707-project-center.md)；① 设置页已接线，见 [`traces/DEV-707-settings.md`](./traces/DEV-707-settings.md)；④ 全界面中英文已接线，见 [`traces/DEV-707-english.md`](./traces/DEV-707-english.md)；一键官方登录、登录状态和余量刷新见 `TR-042`；调度预设见 [`traces/F08-03-schedule.md`](./traces/F08-03-schedule.md)）` |
| **`DEV-708`** | `P2` · 依赖 `DEV-703`, `DEV-602`, `DEV-706` | [`F09-01`](./specs/09-arena-evals-ablation.md#f09-01), [`F09-02`](./specs/09-arena-evals-ablation.md#f09-02) | `concurrent_arena.rs` | ① 将 `concurrent_arena.rs` 接入 `/api/arena/{run,:id,apply-winner}`，联动 APFS `clonefile` 2–4 隔离工作树屏障并发、磁盘全证据防污染绊线、`None != 0` 裁判聚合、`k=1` 噪声标注与 `ArenaModal` 并排对比无损应用；② 在 `KernelStore` 落地 `efficiency_trials` 表、活跃人工分钟合并记录器、失败留分母/0 交付报「本组未交付」/缺测报 `unknown`、三路消融统计导出与搭档 5 项实效报表 | `MASTER_REQUIREMENTS`、`specs/09`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG` | **自检**：`verify.sh` + 3 轮并发高压与裁判崩溃/效率统计防作弊正反例；**独立验收 (`CORE-04`/`A12`/`REQ-076`/`ADR-020/024`)**：3 轮默认并行高压通过且跨树污染=`0`；裁判崩溃记 `UNVERIFIED/None`；重复回调结算=`1`、模拟与真实隔离、简单任务对照组无明显拖慢 | `🧪 待独立测试验收`（① [`traces/DEV-708.md`](./traces/DEV-708.md)；② [`traces/DEV-708-efficiency.md`](./traces/DEV-708-efficiency.md)） |

---

### Sprint 8 · 真正好用的免提离线连续语音 + 原生桌面悬浮胶囊 + 桌面壳稳态加固 {#sprint-8}

> **阶段出口**：消灭最后 2 个未接线库（`pending_action.rs`、`task_guards.rs`）；彻底淘汰手动按停对讲机语音，实现边说边出字 + 全文 Serena 流式无缝播报 + `<=200ms` 打断；落地独立 `HyperDive.app` 原生置顶无焦点悬浮胶囊；`studio-desktop` 达 600s 稳态与故障自愈标准；全部 5 个任务修订文档、留痕并标 **`🧪 待独立测试验收`**。

| 任务 ID | 优先级 / 依赖 | 覆盖功能与规格锚点 | 消灭未接线库 | 具体代码与运行时交付清单 | 完成后必修订文档（留痕清单） | 开发自检门禁 & 独立第三方/用户验收标准 | 当前状态 |
|---|---|---|---|---|---|---|---|
| **`DEV-801`** | `P0/P1` · 依赖 `DEV-502` | [`F04-01`](./specs/04-offline-voice-pipeline.md#f04-01)（补声纹硬锁）, [`F04-02`](./specs/04-offline-voice-pipeline.md#f04-02) | — | ① `live_voice_daemon.rs` 强制校验 `serena_alto_anchor.wav` SHA-256（`ad2e6138...`）与 24 kHz，篡改 100% 拒启；② 拆分 `protocol_ready` vs `model_loaded` 与分阶段超时（协议 5s / 加载 30s / 首推 15s / 稳态 5s / TTS 45s），被动查状态 0 Python 启动；③ 进入连续语音即后台异步预热 Serena（普通启动与听写零预热）；④ 接入 `voice_pipeline.rs` GPU→CPU 自动容灾、无损重放环形 PCM 与每 16 次清 Metal 缓存 | `MASTER_REQUIREMENTS`、`specs/04`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG` | **自检已过（`TR-021`，见 [`traces/DEV-801.md`](./traces/DEV-801.md)）**：`verify.sh` + 声纹篡改/GPU OOM 注入/被动查询零启动正反例；**独立验收 (`VOICE-01`/`REQ-164/178/180/215/216/221`)**：拔网线出网=`0`；篡改声纹拦截 100%；主包不含权重与 `.venv`；注入 OOM 切 CPU 完整产出同一转写 | `🧪 待独立测试验收` |
| **`DEV-802`** | `P1` · 依赖 `DEV-801`, `DEV-503` | [`F04-03`](./specs/04-offline-voice-pipeline.md#f04-03) | — | ① 重构 `apps/studio-web/src/voiceAudio.ts` 彻底淘汰手动按停对讲机模式；② 落地 AudioWorklet 1.0s 环形预录缓冲 + 6 格实时 RMS 音量条 + VAD 静音停顿自动切段；③ 新增非破坏性 `POST /api/voice/partial` 边说边出字无损实时转写（预览零动作，终稿优先防 `asr_busy` 丢稿）；④ 旋转段保护（单段失败后下一已确认采集段不断联且失败段零重发）+ 服务端 `>=4480` 采样/纯语气词/回声门禁 + 绑定 `(project, thread, window, gen)` + 无麦提示 6s 自动消散 | `MASTER_REQUIREMENTS`、`specs/04`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG` | **自检已过（`TR-023`，见 [`traces/DEV-802.md`](./traces/DEV-802.md)；真人麦克风未测）**：`verify.sh` + 旋转段/短噪声/语气词/切线程串台正反例 + 真人麦实测；**独立验收 (`VOICE-02`/`VOICE-03`/`REQ-237/238/241/242`)**：说话中实时上屏且预览触发动作=`0`；`"嗯"`/短噪声/回声提交=`0`；单段失败不断联；切项目/线程零串话 | `🧪 待独立测试验收` |
| **`DEV-803`** | `P1/P2` · 依赖 `DEV-802`, `DEV-602` | [`F04-04`](./specs/04-offline-voice-pipeline.md#f04-04), [`F04-05`](./specs/04-offline-voice-pipeline.md#f04-05) | — | ① **修复 `studio_runtime.rs:1082` `/api/voice/tts` 仅播首句截断缺陷**；升级 `IncrementalSentenceSplitter` 首句 `>=8` 字安全标点快吐（跳过千分位/时间/URL/代码块）+ `0.4s`/`0.65s` 流间隔 + `240ms` 预缓冲全文无缝串播（`underruns=0`）+ 朗读层剥离 Markdown/表格/链接 + 禁朗读派单套话；② 插话 `<=200ms` 停播、递增 `tts_epoch` 清旧队且不进文字待发队列；③ 在 `studio-cli` 落地 `voice-check loopback` 静音闭环自检并支持全厂商流式语音共享同一持久化会话 | `MASTER_REQUIREMENTS`、`specs/04`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG` | **自检已过（`TR-030`，见 [`traces/DEV-803.md`](./traces/DEV-803.md)）**：`verify.sh` + `voice-check loopback` 实跑 PASS + 长文全句串播/打断测试；**独立验收 (`VOICE-02`/`R06`/`R08`/`REQ-179/197/213/221/223`)**：长文从首句播至尾句零截断；插话实测 `<=200ms` 停播且旧音频残留=`0`、文字队列新增=`0`；切厂商无需重启语音引擎 | `🧪 待独立测试验收` |
| **`DEV-804`** | `P0/P1` · 依赖 `DEV-504`, `DEV-802` | [`F02-05`](./specs/02-hyperdive-desktop-engine.md#f02-05), [`F02-06`](./specs/02-hyperdive-desktop-engine.md#f02-06) | `pending_action.rs`, `task_guards.rs` | ① 将 `pending_action.rs`（跨线程/跨项目/60s TTL/单次消费 + 自由文本桌面写确认）与 `task_guards.rs`（计算器多运算符/前导零/除零、Blender 未保存/弹窗暂停、Notes 无画布拒答）接入 `studio-server` & `studio-hyperdive`；② 用纯公有 AppKit/Carbon 构建独立 `HyperDive.app` Helper（置顶无焦点 `NSPanel` 胶囊、`⌘D`/`⇧⌘.` 热键、单槽位麦克风/停止切换、6 格音量条、实时字幕、暂停微胶囊、语音走本地鉴权回路绝不给 `studio-hyperdive` 链接音频库、开关联动显隐与关 Studio `<=2s` 回收）；③ 前端三态权限（`authorized`/`functional`/`active`）分项引导面板 | `MASTER_REQUIREMENTS`、`specs/02`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG` | **自检**：`verify.sh` + Mach-O 零音频/零私 API 审计 + 确认账本与业务护栏正反例 + 胶囊生命周期实测；**独立验收 (`DESK-03/06/07/08`/`H08`/`REQ-234/238/239`/`A06`/`R07`)**：`"嗯"/"好的"`/错线程/过期零派发；切到计算器/Blender 胶囊系统置顶不抢焦；关 Studio `<=2s` 零残留；杀掉 HyperDive 聊天/语音/设置 100% 正常 | `🧪 待独立测试验收（① 确认与护栏、③ 权限面板已接线，见 [`traces/DEV-804.md`](./traces/DEV-804.md)、[`traces/DEV-804-permissions.md`](./traces/DEV-804-permissions.md)；② 悬浮胶囊已接线，见 [`traces/DEV-804-capsule.md`](./traces/DEV-804-capsule.md)；真机点击与热键未测）` |
| **`DEV-805`** | `P1` · 依赖 `DEV-502`, `DEV-706`, `DEV-804` | [`F08-05`](./specs/08-studio-ui-desktop-shell.md#f08-05) | — | ① 升级 `apps/studio-desktop/src/main.rs`：用户私密目录 `0600` 单实例唤醒锁（双开聚焦原窗）；② 集成 `rfd` OS 原生选目录经 `SafeRepoPath` 切换/新增项目；③ `studio-server` 输出脱敏轮转日志 `logs/sidecar-studio.log`（`0700/0600`, `2MiB`）；④ 维护 `reaped` 防复用 PID、300s 内最多 3 次退避重启（`1s/3s/8s`）+ 实例身份握手校验（禁借用/误杀外部实例）+ 故障横幅重试按钮；⑤ 原生系统通知 + 全窗口快捷键 + `Cmd+Q` 全子进程树（含 `HyperDive.app`）回收 | `MASTER_REQUIREMENTS`、`specs/08`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG` | **自检**：`verify.sh` + `SIGKILL` 后端自愈与日志脱敏演练 + `Cmd+Q` 进程树零残留检查；**独立验收 (`H11`/`R04`/`R05`/`SHIP-02`)**：连续运行 `600s` 频繁切设置页 0 僵尸 0 `Load failed`；`SIGKILL` 自有后端日志落盘、自动恢复且零动作重放；`Cmd+Q` 100% 回收 | `🧪 待独立测试验收`（[`traces/DEV-805.md`](./traces/DEV-805.md)；真实窗口、菜单、故障横幅和选目录对话框未在屏幕上检查） |

---

### Sprint 9 · 真机视觉闭环打穿、受信代码签名与异构 `C/D/E` Tier-3 独立验收移交 {#sprint-9}

> **阶段出口**：真机跑通计算器平滑点击 `13578` + `REQ-243` 独立网页窗口连续通关；落地用户选定的受信代码签名并通过两构建跨版本 TCC 保活；将完整单一签名候选包移交独立异构 `C/D/E` 会话完成 39 主项 / 46 检查点全量取证；全部满足方案 A 五项硬前提后才允许签署 **`✅ 独立验收通过`** 并由受控执行器覆盖 `/Applications/`。

| 任务 ID | 优先级 / 依赖 | 覆盖功能与规格锚点 | 消灭未接线库 | 具体代码与运行时交付清单 | 完成后必修订文档（留痕清单） | 开发自检门禁 & 独立第三方/用户验收标准 | 当前状态 |
|---|---|---|---|---|---|---|---|
| **`DEV-901`** | `P0/P1` · 依赖 `DEV-602`, `DEV-804` | [`F02-03`](./specs/02-hyperdive-desktop-engine.md#f02-03), [`F02-04`](./specs/02-hyperdive-desktop-engine.md#f02-04) | — | ① `crates/hyperdive/src/vision_planner.rs` 扩展 `Claude` & `Gemini` 无工具隔离视觉后端；② 落地 `REQ-243` 独立可见网页窗口模式（仅裁内容区像素、零 DOM/CDP/脚本注入、每批 `<=8` 步 + 操作后复看截图 + `timeline.html`/`events.jsonl`/`chain.json` + 编号 JPEG 证据链 + 4× 停滞/24s 陈旧帧/失焦中止 + 区分 `dispatched_steps` 与 `verified_steps`）；③ 实机运行计算器 `13578` 平滑滑移纯鼠标点击（0 键盘事件）+ 自主网页 3 关通关取证（下一轮推进 7–9 关） | `MASTER_REQUIREMENTS`、`specs/02`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG` | **自检**：`verify.sh` + 独立离线证据链审计零异常 + 真实桌面闭环证据；**独立验收 (`DESK-01/04/05`/`R01/R03`/`REQ-243`/`T-221`)**：3 条口语 + 盲测数字纯鼠标平滑滑移 100% 通过、0 键盘事件；切窗/遮挡/PID 复用 0 错窗输入；急停 `<=20ms` 完整接管 `<=50ms`；自主网页 3 关离线帧链单调无重复且 0 未确认释放 | `🚧 开发中（①② 已接线，见 [`traces/DEV-901.md`](./traces/DEV-901.md)；③ 真机闭环需要用户在场并授予权限）` |
| **`DEV-902`** | `P0` · 依赖 `DEV-805`, 用户选定签名证书 | [`F10-03`](./specs/10-governance-acceptance-release.md#f10-03) | — | ① 经用户显式二选一确认签名证书（Apple Developer ID/Development 或用户明示授权专用本地持久化证书，绝不静默改系统信任库）；② 完善 `packaging/{sign-stable-local,build-candidate-bundle}.sh` 由内而外统一签 `studio-server` / `studio-hyperdive` / `HyperDive.app` / 主 `.app` 并动态同步版本与 `AKReviewCommit`；③ 构建两个不同内容签名候选包并在洁净环境执行覆盖安装 TCC 保活检查 | `MASTER_REQUIREMENTS`、`specs/10`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG` | **自检**：`codesign --verify --deep --strict` + `spctl`/链校验 + 版本/Commit 核对；**独立验收 (`R02`/`SHIP-01`/`SHIP-02`)**：连续覆盖安装两构建后辅助功能/录屏/输入监控/事件发送 4 项 TCC 100% 保活免重授；无源码洁净环境拉起通过 | `🚧 开发中（② 应用包、由内到外签名、版本与提交号已接线，见 [`traces/DEV-902.md`](./traces/DEV-902.md)；① 等用户选证书，③ 权限保活未测）` |
| **`DEV-903`** | `P0` · 依赖 `DEV-901`, `DEV-902` | [`F10-01`](./specs/10-governance-acceptance-release.md#f10-01), [`F10-04`](./specs/10-governance-acceptance-release.md#f10-04) + 全部存量与新增 `🧪` 项总验收 | — | ① 刷新 `docs/TIER3_ACCEPTANCE_HANDOFF.md` 与单一签名候选包 7 项 `ArtifactBundleHashes`；② 移交独立异构 `D` 复核 `studio-next-acceptance` 真值仓；③ 移交独立异构 `C/D/E` 会话在真实 macOS 跑完全部 39 主项 / 46 检查点（含用户实测抽验）与 6 场景受控安装/回滚复演；④ 仅在 5 项方案 A 硬前提全满足后方由受控执行器覆盖 `/Applications/`，并将通过项由 `🧪` 升级为 `✅ 独立验收通过` | `MASTER_REQUIREMENTS`、`specs/10`、`TIER3_ACCEPTANCE_HANDOFF`、`DEV_EXECUTION_PLAN`、`CHANGE_TRACE_LOG`、`STUDIO_MASTER_HUB` | **自检**：`verify.sh` + `studio-next-acceptance` `12/12` + `check_hub_integrity` 4 层 + `21/21` 反例；**独立验收 (`GATE-01..06`/`SHIP-01..03`/`A08`/`A09`/39 主项 46 检查点)**：独立 `C/D/E` 原始证据重算 100% `PASS`，任一用户实测问题即刻回退 `🚫 不可用` 重梳 | `📋 待开发` |

---

## 四、当前已标 `🧪 待独立测试验收` 的 8 项存量功能追踪表（绝不遗漏独立测试）

这 8 项在 `sprint4-vision-review-ui-v1`（`7623e9217fc2`）已完成确定性底层闭环，已从旧口径更正为 **`🧪 待独立测试验收`**，其增量补齐与独立实测出口明确落账如下：

| 功能 ID | 功能名称 | 规格书锚点 | 增量补齐任务 | 独立第三方测试 & 用户实测出口 | 当前状态 |
|---|---|---|---|---|---|
| **`F02-01`** | 独立无语音 `studio-hyperdive` 进程与 `0600` UDS 故障隔离 | [M02 §2.1](./specs/02-hyperdive-desktop-engine.md#f02-01) | 无（基础已齐） | `DEV-804` 胶囊联动 + `DEV-903` 独立真机 `A06`/`R07`/`H09`（含杀进程隔离与关 Studio `<=2s` 回收） | `🧪 待独立测试验收` |
| **`F02-02`** | `CaptureBroker` 按需采屏真值表与 Fail-Closed 先遮罩后 OCR | [M02 §2.2](./specs/02-hyperdive-desktop-engine.md#f02-02) | 无（基础已齐） | `DEV-903` 独立真机 `H07`/`H09`/`VOICE-04`（含密码窗遮罩、缺 AX 拒发与 30s 空闲停流） | `🧪 待独立测试验收` |
| **`F04-01`** | 严格本地无网语音沙箱、零系统听写与外置资产保护 | [M04 §2.1](./specs/04-offline-voice-pipeline.md#f04-01) | `DEV-502`（复用 `tier1_sandbox`）+ `DEV-801`（补 Serena 声纹 SHA-256） | `DEV-801` 完成后 + `DEV-903` 断网真机 `VOICE-01`/`A06`/`A07(RC5)` | `🧪 待独立测试验收` |
| **`F06-01`** | `GIT_QUARANTINE_PATH` 隔离检查点与对话先行撤销 | [M06 §2.1](./specs/06-workbench-git-pty-review-browser.md#f06-01) | `DEV-703`（补单文件 `stage-0 blob OID` 撤回与行批注） | `DEV-703` 完成后 + `DEV-903` 独立黑盒 `CORE-03`/`C07`/`C08` | `🧪 待独立测试验收` |
| **`F07-01`** | Phase 1 权限隔离 SQLite FTS5 + CJK 增量记忆核 | [M07 §2.1](./specs/07-memory-portability.md#f07-01) | `DEV-705`（补管理 UI 与对话注入） | `DEV-705` 完成后 + `DEV-903` 独立黑盒 `A07`/`C09` | `🧪 待独立测试验收` |
| **`F10-01`** | 六项治理职责物理隔离与三类独立判定体系 | [M10 §2.1](./specs/10-governance-acceptance-release.md#f10-01) | 无（12/12 自测已齐） | `DEV-903` 独立异构会话 `D` 二次代码审阅 `../studio-next-acceptance` | `🧪 待独立测试验收` |
| **`F10-02`** | 反漏检原子取证测试器与 `E1–E8` 自动化代码门禁 | [M10 §2.2](./specs/10-governance-acceptance-release.md#f10-02) | `DEV-706`（补齐 `E1` 前端 AST 门禁） | `DEV-706` 完成后 + `DEV-903` `GATE-03/04/05`/`A11/A12` 独立复跑 | `🧪 待独立测试验收` |
| **`F10-04`** | 授权方案 A 五项硬前提、受控安装与 6 场景原子回滚 | [M10 §2.4](./specs/10-governance-acceptance-release.md#f10-04) | 无（隔离 6 场景已齐） | `DEV-903` 单一签名包实机 `GATE-06`/`SHIP-03`/`A08`/`A09` | `🧪 待独立测试验收` |

---

## 五、3 项 `P3` 延后功能（`Deferred`）显式解冻门禁表

| 功能 ID | 功能名称 | 规格书锚点 | 冻结原因与强制解冻前置条件 | 当前状态 |
|---|---|---|---|---|
| **`F07-05`** | Phase 2 本地 CPU ONNX 向量/重排与异步结构化整合 | [M07 §2.5](./specs/07-memory-portability.md#f07-05) | 必须先完成 `DEV-705`（Phase 1 注入与离线评测）并通过 `<$25` Stage-0 烟测实证净胜 Phase 1 超越 `k=1` 噪声地板；永久禁 `pg0`/PyTorch MPS/CC BY-NC `jina-mlx` | `⏸️ 延后（Deferred）` |
| **`F09-03`** | `studio-next` 独立保留任务盲态文本消融（`A/B/C` + 删除测试） | [M09 §2.3](./specs/09-arena-evals-ablation.md#f09-03) | 必须先完成 Sprint 5–7（含 `E1–E8` 完整门禁）并构建独立未实现保留任务集，再固定 `E1–E8` 执行 3×3 隔离盲态消融 | `⏸️ 延后（Deferred）` |
| **`F09-04`** | Stage 2A/2B 自适应调度、离线 `harness2` 与可逆 RSI | [M09 §2.4](./specs/09-arena-evals-ablation.md#f09-04) | 严格冻结至 `DEV-903`（Tier-3 全量过关）且 `DEV-708`（真实外部项目 Batch A/B 效率对照）成立后才可评估离线启用 | `⏸️ 延后（Deferred）` |

---

## 六、用户实测驳回返工任务池（`DEV-FIX-NNN` · 发现即插队 · 最高优先级）

> 规则：每当用户（或独立验收官）在测试任一已标 `🧪 待独立测试验收` 或 `✅` 的功能时发现问题，立即在此表新增 `DEV-FIX-NNN`，联动 [CHANGE_TRACE_LOG.md](./CHANGE_TRACE_LOG.md) `REJ-NNN` 与 [BUGLOG.md](./BUGLOG.md) `SN-BUG-NNN`，重梳对应 `docs/specs/NN-*.md` 后优先完成修复与回归。

| 返工任务 ID | 关联驳回 `REJ-NNN` | 关联 `BUGLOG` ID | 涉及功能 ID & 原任务 | 实测问题摘要 | 规格书重新梳理锚点 | 新增永久回归测试 | 当前状态 |
|---|---|---|---|---|---|---|---|
| *（暂无待处理驳回返工项；一经用户实测提出问题立即建档插队）* | — | — | — | — | — | — | — |
| **`DEV-FIX-001`** | 无（开发者自查发现，非用户驳回） | `SN-BUG-006..010` | `F06-01`、`F05-03`、`F07-01` | 撤销写穿软链接、中文文件名与链接工作树撤销失败、中文环境冲突检测失败、切换项目后仍操作启动项目 | [M06 §2.1](./specs/06-workbench-git-pty-review-browser.md#f06-01)、[M05 §2.3](./specs/05-partner-orchestrator-sessions.md#f05-03) | `contract_git_undo_*`（新增 2）+ `contract_studio_runtime_*_devfix001_*`（2） | `🧪 待独立测试验收`（`TR-016`） |
| **`DEV-FIX-003`** | 无（用户要求“确保可以修改文件”，自查发现缺陷） | `SN-BUG-032..034` | `F05-04`、`F03-03` | Claude 通道不能改文件；项目自带设置可绕过只读；所选模型没有生效；工具之后的回答丢失 | [M05](./specs/05-partner-orchestrator-sessions.md) | `contract_claude_writes_*`（6）+ `contract_turn_access_*_claude_*`（2）+ [`真实程序冒烟`](./traces/DEV-FIX-003-claude-file-edits.md) | `🧪 待独立测试验收`（`TR-042`） |
