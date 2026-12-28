# 模块 05 技术规格书：「搭档」通用总控、零关键词显式路由、持久化会话与多角色编排

> [K385 变更与验收范围](../traces/V51-K-001.md#k385) · 主协作会话与 HyperDive 任务分离。退役技能在角色映射、候选列表和历史授权复用中均需过滤。显式角色交接继续保留。

> **返回总表**：[MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md](../MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md)
> **架构归属**：`ADR-022` `Seam 5 (OrchestrationPolicy)` + 冰川层深模块 5（统一会话投影）+ 声明式策略层（`policies/`）
> **当前核实基线**：`studio-next@7623e9217fc2`（`sprint4-vision-review-ui-v1`）
> **关联历史需求与缺陷**：`CORE_VALUES.md` (`#0` 使命 & `V1–V8`), `REQ-027`, `REQ-034..036`, `REQ-041..044`, `REQ-046`, `REQ-055`, `REQ-068`, `REQ-070..079`, `REQ-098`, `REQ-110`, `REQ-116`, `REQ-128`, `REQ-133..135`, `REQ-146`, `REQ-153`, `REQ-159`, `REQ-169`, `REQ-189`, `REQ-244`, `BUG-154`, `T-222`；`ADR-009`, `ADR-010`, `ADR-012`, `ADR-013`, `ADR-018`, `ADR-024`
> **关联验收项**：`DESK-02`, `A04`, `A05`, `A12`, `R1..R8`, `GATE-01`

---

## 1. 当前代码实盘与真实接线状态

| 模块 / 文件 | 代码规模 | 已有契约测试 | 当前运行时接线状态 | 真实缺口 |
|---|---:|---|---|---|
| `crates/orchestrator/src/partner_orchestrator.rs` | ~835 行 | `partner_and_handoff_contract.rs`（2/2 正反例含 3 内置方法包、拒提静音、改向级联失效、单次审批与硬锁）+ `studio_runtime_contract.rs`（2/2 正反例含重启持久化） | **已接线（`DEV-505`）**：预置 3 个离线合规 `MethodPackV1` 并提供只读检索（绝不自动启用）；`KernelStore` 新增 `partner_workspace_state` 表按工作区持久化 `PartnerStateSnapshot`（启动与切工作区自动 hydrate，加载重跑 `upgrade_legacy_bot_roster` 防提权）；接入 `/api/partner/{state,method-packs,preferences,proposals/reject,decisions,decisions/pivot,approvals/grant,approvals/consume,verifier-override,roster/upgrade-legacy}`；前端新增「搭档」检视标签与 3 个原生 `<details>` 手风琴及消息级辅助对照折叠区 | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |
| `crates/orchestrator/src/handoff_and_loop.rs`、`crates/studio-server/src/loop_control.rs`、`crates/gateway/src/activity_timeline.rs` | 见各文件 | `partner_and_handoff_contract.rs`、`loop_control_contract.rs`（4）、`upstream_stream_contract.rs`（7） | **已接线（`DEV-702`）**：3 级循环控制在所有发起对话的入口前拦截；`KernelStore` 新增 `thread_loop_state`、`context_checkpoints` 两表；接口 `GET /api/threads/{id}/loop`、`POST .../loop/resume`、`GET/POST .../checkpoint`、`POST .../rotate`；WS 事件 `activity_step`、`loop_signal`；每个话题使用独立的上游会话 | 待第三方独立与用户实测验收（`🧪 待独立测试验收`）；已知限制见 [`traces/DEV-702.md`](../traces/DEV-702.md) |
| `crates/gateway/src/unified_session.rs` | ~348 行 | 4/4 正反例 PASS | **已接线（`DEV-503` 消灭未接线库）**：彻底删除 `StudioAppState::messages` 内存 `Vec`，`KernelStore` 新增 `workspaces`/`threads`/`messages`/`thread_queues` 4 表并接入 `UnifiedSessionProjection`（`begin_active_turn`/`complete_active_turn`/`cancel_active_or_queued`/`steer_turn`/`hydrate_from_persisted`）；落地多工作区、多话题 CRUD、分叉/编辑重发/重新生成、只读旁路追问（`⌘⇧K`）、`Stop/Cancel` 与 `Queue/Steer`；**`DEV-FIX-001`**：副作用目录统一按当前项目解析（`SN-BUG-010`） | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |
| `REQ-244 / T-222` 群聊显式路由与写权限闸门（`crates/orchestrator/src/group_routing.rs`） | ~540 行 | `group_routing_contract.rs`（2/2 正反例含 `R1–R8` 与 `A05` 盲审）+ `studio_runtime_contract.rs`（2/2 正反例） | **已接线（`DEV-504`）**：`Direct > Explicit > Owner > TeamDefault(partner只读)` 4 级零关键词路由；`threads` 持久化 `has_explicit_owner`/`group_mode`/`bot_hops_total`/`pair_hops_json`、`messages` 持久化 `execution_mode`/`read_only_forced`/`reply_to_message_id`/`bot_source`；`build_routed_prompt` 统一注入执行模式、真盲审 `independent` 纯用户上下文及末行 `<<handoff>>` 协议；严控跳数上限（`3/12/3`）与 `botSource` 只读降权；前端落地「发送给」选择器、5 模式单选组、交接确认 `<article>` 卡片与只读默认负责人设置 | 待第三方独立与 5 步真机截图验收（`🧪 待独立测试验收`） |
| 渐进权限 `Plan / Ask / Auto`、自定义 Bot CRUD、工具 HITL 审批卡与技能/方法包全文治理（`crates/orchestrator/src/governance.rs`） | ~720 行 | `governance_contract.rs`（2/2 正反例含 `ADR-013`/死技能/过期/重放/禁自批）+ `studio_runtime_contract.rs`（2/2 正反例含多工作区切换隔离）+ `kernel_store_contract.rs`（1/1 CAS & 持久化）+ `ci_gates.py` `E6`（`F16–F19` 19/19 植入自测） | **已接线（`DEV-701`）**：`crates/seams` 增量扩展 `BotAppearance3D` 与 `BotProfile`；`KernelStore` 新增 `permission_mode` 列、`approval_tickets`（CAS 单次消费）、`governed_skills`、`governed_method_packs`；`studio-server` 接入 `/api/bots*`、`/api/threads/{id}/permission-mode`、`/api/approvals*`、`/api/skills*`、`/api/method-packs*`，并在 `api_workspace_write`/`api_pty_write`/`api_git_undo` 前置硬安全闸门（`FreezeBoundary`/`BashGuard HIGH`）+ `Plan`/`Ask`/`Auto`；`sync_workspace_governance` 与 `always_on_policy_text` 均经 `workspace_root_for(&ws_id)` 按活动工作区解析；落地 `.studio/skills/{index.json,coordinator-handoff.md}`（修复 `SKL-001` 角色 ID 错配）与前端原生 `<dialog>` Bot 编辑器、HITL 单次审批卡、`brand-consistent-forms` 权限单选组及 `<details open>` 技能/方法包全文审批面板 | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |

---

## 2. 分功能详细技术实现方案

### 2.1 `F05-01` 「搭档」(`partner`) 通用总控与四项独立前置高命中辅助 {#f05-01}
- **落实 `#0` 北极星使命（`ADR-024`, `REQ-070..075`, `REQ-078`）**：
  1. 默认新建普通会话归属 `partner`（「搭档」）；旧项目升级时自动补入 `partner` 同时保留所有自定义 Bot 名称、头像与历史会话归属；明确点名与已有专业会话保持原归属。
  2. **四项可独立勾选/关闭的辅助方式**（用户随时掌握决定权，拒绝建议或关闭个性化绝不降级原流程）：
     - **推荐专业工作流**：按领域检索本地已验 `MethodPackV1`（必要时经授权查证最新实践），明确说明适用条件、预期收益与代价，绝不替用户擅自启用；
     - **转换为专业需求**：保留用户原话对照，结构化整理为专业规格与验收条件，明确标出每一条新增假设；
     - **引导式提问**：仅提真正影响交付方向的关键问题（给出 2 个最小具体选项与可判断小样），不做冗长盘问；
     - **按原话执行**：跳过全部可选建议，直接按用户原始意图推进。
  3. **三态严格分离与中途改向级联失效（`REQ-070`, `REQ-071`, `REQ-077`）**：分离「建议偏好（可静音不重放旧提议）」/「版本化用户决定（中途改向如横屏→竖屏时自动失效受影响旧审批与旧样张）」/「执行状态（单次审批不外溢至批量导出或发版）」。
  4. **权限红线**：搭档可发起委派建议，但**绝不能代替用户审批、扩大权限、绕过写闸门或修改独立验收结论**（`can_self_approve=false`, `can_override_verifier=false`）。

### 2.2 `F05-02` 零关键词确定性群聊路由、会话所有权与写权限闸门 (`REQ-244` / `T-222`) {#f05-02}
- **彻底根除 `BUG-154`（`ADR-010`, `docs/research/bot-routing-architecture.md`）**：
  1. **严格 4 级确定性路由优先级（零关键词/零正则猜意图/零路由 LLM 调用）**：
     `DirectChannel（1对1频道） > Explicit（输入框「发送给」选择器 / 显式 @role / 编排委派 / 点击交接确认卡） > Owner（群聊已有 active_bot_id，不看消息正文） > TeamDefault（新建群聊默认只读角色，默认 partner/architect，设置项仅允许选只读角色）`。
  2. **写权限闸门**：每个线程在 SQLite `studio_threads` 持久化 `active_bot_id` 与 `write_granted: Vec<RoleId>`。仅 `Explicit` 路由才把可写角色（如 `designer`/`engineer`）加入 `write_granted`。派发前检查：若目标角色具备写文件能力但不在 `write_granted` 中，**强制只读执行**（`AGENT_KERNEL_EXECUTION_MODE=plan`），仅可提建议或发交接提案。
  3. **严格末行显式交接协议**：所有角色提示附加交接规范——认为应交由他角时，禁止自行执行，仅在回复**最后一行**单独输出 `<<handoff:role_id|一句话原因>>`（最多一次）。后端 `parse_handoff()` 仅解析末行、校验 `role_id` 存在且合法、剥离标记后落盘为结构化 `handoff` 字段；**绝不自动执行**，前端渲染确认卡片（`交给工程师继续（可修改文件）` / `留在当前角色`），用户点击后才以 `Explicit` 路由重发原请求、更新 `active_bot_id` 并挂载 `reply_to`。
  4. **5 模式确定性群聊 + `botSource` 降权（洁净室吸收 `TaroBird` 思想，零源码复制）**：支持 `mentions`（默认无 `@` 不唤醒他角）/ `designated` / `parallel` / `sequential` / **`independent`（真盲审：验收官/评委在揭示前看不到前序工程师自评结论，修复旧 `studio.rs:3698` 盲审污染缺陷）**；任意 Bot 触发他角时打 `botSource` 标记，不得继承用户审批权限，强制跳数上限（`hops <= 3`、单线程 `<= 12`、同对 `<= 3`）。

### 2.3 `F05-03` SQLite 持久化多项目/多话题会话、Stop/Cancel 与 Queue/Steer 控制 {#f05-03}
- **替换内存 `Vec`（Sprint 5 P0 必做）**：
  1. 在 `KernelStore` 新增表：`workspaces`（多项目注册与切换，经 `SafeRepoPath` 校验）、`threads`（`(workspace_id, thread_id, channel_kind, title, active_bot_id, write_granted_json, pinned, archived, upstream_session_json, updated_at_ms)`）、`messages`（绑定 `seq, message_id, workspace_id, thread_id, role, bot_id, content, attachments_json, model_requested, model_confirmed, effort_requested, effort_confirmed, receipt_confirmation, route_source, handoff_json, activity_steps_json, latency_ms, created_at_ms`）、`thread_queues`（持久化待发队列与 `claim_token`）。
  2. **跨项目/跨线程防串台（`REQ-098/110/116/128/146`）**：所有读写接口必须携带显式 `workspace_id` 与 `thread_id`，响应核验原请求归属，切项目/切话题立即丢弃过期在途响应；消息支持复制、编辑重发、重新生成、从此处分叉（Fork Thread）与只读隔离旁路追问（Side Note `⌘⇧K`）。
  3. **生成中 Stop/Cancel 与不杀进程 Queue/Steer（`REQ-036/041`）**：
     - `POST /api/chat/cancel`：按 `(workspace_id, thread_id)` 取消活跃 `CancellationToken`、经官方协议发送 `turn/interrupt` / `session/cancel`（保留热连接）或强停子进程组，状态严格区分 `stopping → cancelled | stop_unknown`；
     - 忙碌期支持 `Queue`（落盘持久化，崩溃恢复先读回校验 chat 记录绝不重跑 LLM，`REQ-153/169`）与 `Steer`（插话：先结束旧回合再开始新回合，已写出的文字保留，厂商会话接着用，`SN-BUG-055`；控制泳道 `Stop` 随时抢占 `Steer`）。

### 2.4 `F05-04` 自定义 Bot、渐进权限 HITL 审批与 `.studio/` 技能/方法包治理 {#f05-04}
- **自定义 Bot（`ADR-024`）**：`GET/POST/PUT/DELETE /api/bots` 允许用户新建/编辑/删除自定义 Bot（名称、3D 造型/配色、专属指令、绑定账号/模型/思考深度、允许工具集），硬锁 `can_self_approve=false` 与 `can_override_verifier=false`。
- **渐进权限与工具 HITL 审批（`REQ-044`, `REQ-135`）**：会话模式支持 `Plan`（纯只读规划）/ `Ask`（逐次工具/写入审批，禁用永久盲批）/ `Auto`（边界内自动执行，高危与越界仍硬拦）；提供 `POST /api/approvals/:id/{allow_once,reject}`，过期/跨线程/错项目审批均返回 `409` 且零写入。
- **结构化方法包（`MethodPackV1`）与技能包（`REQ-035`, `REQ-046`, `ADR-013`, `A12`）**：
  - 导入/学习技能默认 `staged/disabled`，审批前必须完整展示 `body`，通过 `SKILL_INJECTION_FENCE` + UTF-8 字节/Token/角色引用/总上下文 4 项账单静态校验（根治旧 `coordinator-handoff.md` 角色 ID 错配 `SKL-001`）。

### 2.5 `F05-05` 3 级自主循环控制、反回退 Checkpoint 与实时思考/工具时间轴 {#f05-05}
- **3 级自主循环控制（`handoff_and_loop.rs` 接线，`ADR-012`）**：
  1. Level 1 软提醒：Token 膨胀、5 分钟缓存失效（`19.4×` 冷醒倍率提示）、单轮时长告警；
  2. Level 2 暂停与恢复：无进展、连续 `>= 2` 次相同失败签名（`repeated_failure_count >= 2`）、上下文超阈值 → 一键生成 `< 150` 行 `rotation-handoff.md` 清洁点轮换；
  3. Level 3 强制停止：授权过期、预算耗尽、权限越界、无人值守默认 45 分钟硬上限、禁无人值守 `persistent`、人工急停。
- **反回退 Context Checkpoint（`ADR-018`）**：强制包含 `Active Decisions`、`Reversals / Do-Not-Repeat`（`~~已废~~ → 现行(原因)`）及每条 provenance（`path run | code read | path assumed`）；恢复时与真实 `git HEAD` 比对，只要 `HEAD` 漂移或仅 `assumed`，自动降级为 `Verify first`。
- **实时思考与工具执行时间轴（`REQ-040`, `REQ-048`）**：解析 Codex/ACP/Claude 流式工具与思考事件，实时经 WS 推送 `activity_step`，前端折叠展示「已思考 Ns」「已工作 Xm Ys」与文件改动摘要条。

---

## 3. 第三方独立验收标准（可机检 + 实机黑盒）

| 验收项 | 强制通过标准 |
|---|---|
| **`R1–R8`（`REQ-244` 零关键词路由）** | 离线 8 项全绿：① 架构师会话发含「设计」追问仍留架构师只读；② 新群聊 40 条含「设计/改代码/测试」全进 `TeamDefault` 只读且路由 LLM 调用 = `0`；③ 显式 `@`/选择器才入 `write_granted`；④ 旧线程未授权可写角强制 `plan`；⑤ 仅末行合法 `<<handoff>>` 生成卡片且零自动执行；⑥ 点击确认后才交接执行；⑦ 源码静态扫描零 `resolve_mentioned_bots` 及正向正文关键词路由；⑧ 文字/语音/ACP/工程路径一致；加独立会话 5 步真机截图验证 |
| **`A05`（零提权与真盲审）** | 跨模型交接、引用历史消息或正文伪造 `<<approved>>` 时自动提权 = `0`；`independent` 盲审验收官输入中不含前序工程师自评结论 |
| **持久化与中断控制** | 重启 `studio-desktop` 后全部项目、线程、消息、队列与 `active_bot_id`/`write_granted` 100% 恢复；点击 `Stop` 后活跃生成立即终止、无残留子进程；拒批 HITL 卡零文件写入 |
| **`A12` / `ADR-012/018`** | 死技能、错角色 ID、超字节/Token 限制 100% CI 拦截；连续 2 次同失败签名必停；`git HEAD` 漂移后旧 Checkpoint 自动降级 `Verify first` |
| **搭档 5 项实效指标（`ADR-024`）** | 固定模型/权限/预算/初始材料对照评测首次命中率、用户操作分钟、返工成本、预算内交付率与拒绝建议不降级，且简单日常对话对照组无明显拖慢 |


---

## 4. 本模块修改留痕与独立验收记录（同步联动主台账）

> **规划任务入口**：[`DEV-503..505`](../DEV_EXECUTION_PLAN.md#sprint-5) · [`DEV-701`, `DEV-702`](../DEV_EXECUTION_PLAN.md#sprint-7) · **全局留痕**：[CHANGE_TRACE_LOG.md](../CHANGE_TRACE_LOG.md) · **缺陷账本**：[BUGLOG.md](../BUGLOG.md)
> **硬规则**：每完成对应 `DEV-NNN` 必须同步修订本文件 `§1` 接线表并追加下表记录，完工仅标 **`🧪 待独立测试验收`**；用户实测发现任何问题立刻翻转为 **`🚫 不可用（用户实测驳回 · 待重梳）`**，建 `REJ-NNN` / `SN-BUG-NNN` 并重新梳理本规格书后再返工。

| Trace ID | 日期 | Git Commit | 关联任务 / 功能 | 本规格书修订摘要 | 验收与状态变迁 |
|---|---|---|---|---|---|
| `TR-003` | `2026-12-24` | `df8be587a32f` | `F05-01..05` | 211 份文档全量审计落账，暴露内存 `Vec` 丢会话、缺 `REQ-244` 零关键词写闸门与 2 个未接线库 | `0✅ / 0🧪 / 2🟡 / 3❌ / 0🚫` |
| `TR-004` | `2026-12-24` | `2eb0eb008afe` | `DEV-503..505`, `DEV-701..702` | 将会话持久化、`REQ-244` 路由与搭档四方式全部提至 Sprint 5 P0，协作/循环控制入 Sprint 7 | 排期 `📋 待开发`（Sprint 5 & 7） |
| `TR-007` | `2026-12-24` | `9b99e4d9132a` | `DEV-503`（`F05-03`） | 清零 `unified_session.rs`（删除内存 `Vec<StudioMessage>`）；`KernelStore` 新增 `workspaces`/`threads`/`messages`/`thread_queues` 4 表与 `recover_persisted_queues`（零自动重跑 LLM）；接入多工作区切换、多话题 CRUD/置顶/改名/分叉、编辑重发、重新生成、只读旁路追问 `⌘⇧K`、`Stop/Cancel` 与 `Queue/Steer`；`apps/studio-web` 完成 IME 安全输入与原生 `<dialog>` 旁路追问 UI；`113/113` 测试 + 实机重启烟测全绿 | `F05-03`：`❌` → **`🧪 待独立测试验收`**（M05 `0✅ / 1🧪 / 2🟡 / 2❌`；待第三方与用户实测） |
| `TR-008` | `2026-12-24` | `8aab9e81ed8f` | `DEV-504`（`F05-02`） | 新增 `crates/orchestrator/src/group_routing.rs`（零 `.contains(`、零 `resolve_mentioned_bots`）与 `build_routed_prompt`；`KernelStore` 增补路由/跳数/交接迁移字段并默认 `team_default_bot='partner'`；`studio-server` 接入 `resolve_turn`、末行严格 `<<handoff>>` 解析剥离（零自动执行）、`/api/routing/team-default`、`/api/threads/{id}/group-mode`、`/api/threads/{id}/handoff/{confirm,dismiss}` 与 `/api/chat/group-turn`（真盲审 `independent` 纯用户上下文传入模型）；`apps/studio-web` 按 `card`/`forms` 指南落地选择器、5 模式单选组、交接确认卡与只读默认设置；`117/117` 测试 + 实机烟测全绿 | `F05-02`：`❌` → **`🧪 待独立测试验收`**（M05 `0✅ / 2🧪 / 2🟡 / 1❌`；待第三方与 5 步真机截图验收） |
| `TR-009` | `2026-12-24` | `0bc7d519bb6b` | `DEV-505`（`F05-01`） | 深化 `partner_orchestrator.rs`（3 个合规离线 `MethodPackV1`、只读检索、三态分离、静音/拒绝永不重放、中途改向级联失效旧审批、单次作用域审批与 `partner` 禁自批/禁改验收硬锁）；`KernelStore` 新增 `partner_workspace_state` 表；`studio-server` 接入 10 个 `/api/partner/*` 路由、`execute_chat_turn` 方法包只读匹配与切工作区 hydrate；`apps/studio-web` 按 `content-first-noise-reduction`/`accordion` 指南新增「搭档」手风琴标签与消息级辅助折叠详情；`119/119` 测试 + 双实例重启实机烟测全绿 | `F05-01`：`🟡` → **`🧪 待独立测试验收`**（M05 `0✅ / 3🧪 / 1🟡 / 1❌`，Sprint 5 全部 5 项齐入 `🧪`；待第三方与用户实测） |
| `TR-015` | `2026-12-24` | `55ab8c43c81b` | `DEV-701`（`F05-04`） | 新增 `crates/orchestrator/src/governance.rs`、`.studio/skills/{index.json,coordinator-handoff.md}` 与 `BotAppearance3D`/`BotProfile` 增量字段；`KernelStore` 增 `permission_mode`、`approval_tickets` CAS、`governed_skills`、`governed_method_packs`；`studio-server` 接 Bot CRUD、`Plan/Ask/Auto`、`StudioApprovalBroker`（硬禁 `Allow Always`/非人自批/过期/错线程/篡改 payload/重放）与技能/方法包全文 SHA-256 审批 + `SKILL_INJECTION_FENCE` + `ADR-013` 四项账单；按 Perplexity `agent-bus` 提醒将 `always_on_policy_text` 与 `sync_workspace_governance` 统一经 `workspace_root_for(&ws_id)` 按活动工作区解析；`scripts/ci_gates.py` 升级 `E6` 并新增 `F16–F19`（`19/19` 植入全拦）；前端接权限单选组、HITL 审批卡、原生 `<dialog>` Bot 编辑器与 `<details open>` 技能/方法包全文审阅；`npm run build`（`483ms`）+ `verify.sh` 8/8（`140/140` 测试、`19/19` CI 自测、`12/12` 真值仓）+ 实机烟测 PASS | `F05-04`：`❌` → **`🧪 待独立测试验收`**（M05 `0✅ / 4🧪 / 1🟡 / 0❌`；`DEV-702` 及后续交由 Perplexity 接手） |
| `TR-016` | `2026-12-24` | `87dd6282fc77` | `DEV-FIX-001`（`F05-03` / `SN-BUG-010`） | 切换项目后，Git、终端、写入、冻结、审查、记忆与模型运行目录全部跟随当前项目；目录不可用时返回 `409`；切换项目时更换运行目录不同的模型进程 | `F05-03` 保持 **`🧪 待独立测试验收`** |
| `TR-017` | `2026-12-24` | `0afa468899b9` | `DEV-702`（`F05-05` / `SN-BUG-011..014`） | 循环控制、反回退 Checkpoint 与活动时间轴接入运行时和前端；修复话题间上游会话串用、思考文字混入回答、失败轮次误判与多段回复粘连 | `F05-05`：`🟡` → **`🧪 待独立测试验收`**（M05 `0✅ / 5🧪 / 0🟡 / 0❌`） |
| `TR-019` | `2026-12-25` | `5d4bd80` | `DEV-FIX-002`（`F05-04` / `SN-BUG-022`） | Codex 按 Plan / Ask / Auto 获得只读、逐次批准、项目内可写三种访问级别，见 `crates/studio-server/src/turn_access.rs`。Claude 与 Antigravity 通道仍为只读 | `F05-04` 保持 `🧪` |
| `TR-042` | `2026-12-25` | `adb410d`、`1b3e85d`、`49e2f63` | `DEV-FIX-003`（`F05-04`、`SN-BUG-032`） | Claude 通道按 Plan / Ask / Auto 获得只读、逐次批准、项目内可写。启动时隔离用户和项目自带的设置、钩子与 MCP，没有命令工具。取舍：Claude 不能自己跑测试，因为没有等效的系统沙箱。Antigravity 与 Gemini 仍为只读 | `F05-04` 保持 `🧪` |
| `TR-049` | `2026-12-25` | `e2ea0e3`、`fa23bf6`、`1b66185` | `SN-BUG-040`（`F05-04`） | 自动模式拒绝改设置类文件、被 Git 忽略的文件和嵌套仓库里的文件，询问模式在审批卡写明原因；Claude 同样变严。写盘前再查急停、停止和权限模式 | `F05-04` 保持 `🧪` |
| `TR-052` | `2026-12-25` | `9e346f1`、`2e9b46f` | `F05-04` | Antigravity 按计划、询问、自动三种模式改文件，规则与 Gemini、Claude 相同 | `F05-04` 保持 `🧪` |
| `TR-054` | `2026-12-25` | `bb9fd08`、`dc36c90`、`6b3883b`、`b9f29ea` | `SN-BUG-054`、`SN-BUG-055`、`SN-BUG-057`（`F05-03`） | 排队和插话保留用户的选择、按序自动发出、群聊整轮回答；插话先停旧回复，前文保留。取舍：停止或出错后不自动发，留给用户 | `F05-03` 保持 `🧪` |
| `TR-059` | `2026-12-25` | `8ff3568`、`4caa9eb` | `SN-BUG-058`（`F05-03`） | 旁路追问真正调用所选模型，参考最近 2 万字对话，不写进话题。取舍：不能带附件，也不能连续追问 | 状态不变 |
| `TR-064` | `2026-12-25` | `d21240e` | `SN-BUG-060` | Bot 绑定的账号、模型和思考深度在对话里生效，发送、群组、排队、插话、编辑重发、重新生成和确认交接走同一处。取舍：一条消息点名两个 Bot 时两个都回答，会用两份额度，发送前有提示；只填过模型名的旧绑定不算数，要重新选账号；重新生成第一条会连带删掉后面的回答（原有规则）；真实账号没测 | 状态不变 |
| `TR-065` | `2026-12-25` | `d21240e` | `SN-BUG-061` | 一对一话题每条消息只答一次，不看协作模式；已存的旧值不改。取舍：`/handoff` 仍列在一对一话题的命令里，选了别的 Bot 也不会换人 | 状态不变 |
