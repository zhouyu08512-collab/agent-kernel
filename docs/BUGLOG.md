# `agent-kernel` 故障与经验台账（Bug & Incident Ledger）

> 本台账专门沉淀本系统在真实环境与社区反馈中遇到的实际 Bug、根因、实测证据与永久防复发措施。凡已标为 `Fixed` 的条目，必须配有自动化验证或契约约束防止回归。

---

## 一、待解决缺陷（Open — 纳入 v0.5 优先修复）

### BUG-004：`codex-local` / `antigravity-local` 本地估算额度与官方真实剩余额度严重失真（缺重置时间与周限额）
- **状态**：`Fixed`（v0.5a，详见 `src/quota_sync.rs`、`tests/v05_upgrade_quota_and_security.rs`）
- **发现时间**：2026-12-09
- **实测证据**：
  1. 在真实大型项目第 5 轮 `run-swarm`（`task-6150ca6c`）收口时，`agent-kernel` 因本地 `kernel.db` 累计值触及 19% 预留线而阻断并被迫连续调高 `soft_window_max_tokens` 至 `16,000,000`；
  2. 同一时刻，用户本机 **Codex Desktop 客户端** 真实显示：**5 小时用量上限剩余 `67%`、每周限额剩余 `7%`、额外额度 `0`**；
  3. 检查本机 `~/.codex/sessions/2026/12/09/*.jsonl` 最新 `token_count.rate_limits` 事件，可直接读出精准结构化数据：
     - `primary`: `used_percent: 33.0`, `window_minutes: 300`, `resets_at: 1796845193`（即 **5h 剩余 67%**，与 UI 100% 一致）
     - `secondary`: `used_percent: 93.0`, `window_minutes: 10080`, `resets_at: 1796889380`（即 **每周剩余 7%**，与 UI 100% 一致）
     - `credits`: `balance: "0"`, `unlimited: false`
  4. 执行本机 `agy usage` 同样可直接读出 Antigravity 官方真实水位与重置时间（如 `Gemini Models: Five Hour 80%, Weekly 74%`; `Claude and GPT models: Weekly 0%, Five Hour disabled`）。
- **根因分析**：
  1. `QuotaLedger` 仅靠每次运行后本地单调累加原始 Token（且未对 `cached_tokens` 折算权重），既不知官方 5h/weekly 重置时刻 `resets_at`，也无法感知用户手动重置、官方重置或跨终端外部消费；
  2. 原模型缺失**每周限额（Secondary/Weekly）**维度，导致可能出现 5h 看似充足但周限额即将耗尽（如仅剩 7%）的盲区；
  3. 把本地盲估的 `soft_window_max_tokens` 当成 `HardFilter` 硬拦截条件，引发 `QUOTA_SOFT_CAP_FALSE_BLOCK`。
- **永久解决方案（REQ-007）**：
  - 增加 `CodexRolloutRateLimitProbe`（读取最新 rollout 的 `token_count.rate_limits`）与 `AgyUsageProbe`（调用并解析 `agy usage`）；
  - 在 `provider_slots` 扩展真实水位字段（`primary_remaining_pct`, `primary_resets_at`, `secondary_remaining_pct`, `secondary_resets_at`, `credits_balance`, `real_synced_at`）；
  - 每次 `run-live` / `run-swarm` 前后及 `agent-kernel quota --sync` 实时校准；已过 `resets_at` 自动清零旧窗口；订阅槽位以真实上游剩余水位 + 真实 429 为准，杜绝假卡死。

---

### BUG-005：更新 `providers.toml` 参数后，已存在项目的 `kernel.db` 不热同步导致继续沿用旧配额/并发限制
- **状态**：`Fixed`（v0.5a，通过 `sync_slot_config` + `doctor --fix` 修复）
- **发现时间**：2026-12-09
- **根因分析**：`run_live_multi_platform` 与 `run_swarm_live` 启动时采用 `if store.get_slot(&slot.slot_id).await.is_err() { store.upsert_slot(slot).await?; }`，只要 DB 里已有槽位记录，用户后续调大配额或修改 `max_concurrency`、`adapter_args` 均不会生效。
- **永久解决方案**：实现配额与配置参数的热同步更新（更新配额上限、并发数、适配器参数与能力标签），同时严格保留实测窗口用量与真实水位状态；并在飞行黑匣子中记录 `CONFIG_DB_DRIFT`。

---

### BUG-006：`SemanticReview` 拒绝或门禁失败时直接退出码 1，未自动保存 `HANDOFF.md` / `AUDIT_REPORT.md` 与 `ak/<task_id>-wip` 分支
- **状态**：`Fixed`（v0.5a，失败时强制落盘 `ak/<task_id>-wip`、`HANDOFF.md`、`AUDIT_REPORT.md` 与 `flight-<task_id>.json`）
- **发现时间**：2026-12-09（`task-c3de12f9` 实测发现）
- **根因分析**：`run_swarm_live` 与 `run_live_multi_platform` 在 `anyhow::ensure!(gate.passed, ...)` 处直接提前返回错误，导致后续导出报告与打分支代码未执行，大量高质量中间产出停留在 `.agent-kernel/worktrees/*-combine/` 中。
- **永久解决方案**：门禁失败前强制保存隔离分支 `ak/<task_id>-wip`、导出 `HANDOFF.md` + `AUDIT_REPORT.md` + `flight-<task_id>.json`，再按结果决定进入有界修复轮或返回非零状态。

---

### BUG-007：多切片长任务执行期间过程不透明，宿主 UI 仅显示 `Working` 导致无法区分正常思考、排队背压还是技术故障
- **状态**：`Fixed`（v0.5a，已上线 `live/<task_id>.events.jsonl`、`agent-kernel watch`、`agent-kernel ui` 与 `agent-kernel control`）
- **发现时间**：2026-12-09（实战多轮运行反馈）
- **永久解决方案**：引入结构化实时事件流 `live/<task_id>.events.jsonl`、终端看板 `agent-kernel watch`、内嵌本地 Web 控制台 `agent-kernel ui`，以及 `pause` / `inject-note` / `accept-current` 协同控制命令。

---

### BUG-008：`t=0` 多切片并发未先冻结跨切片共享契约，易造成 Schema / 命名 / 哈希标准漂移
- **状态**：`Open` → **计划于 v0.5b / v0.6 修复（REQ-011 / REQ-015）**
- **发现时间**：2026-12-09（`task-c3de12f9` 实测：`ir-schema` 使用 `blake3` + `snake_case` + `{num, den}`，`agent-abi` 使用 `sha256` + `camelCase` + 字符串时间，导致首轮被异构 `SemanticReview` 打回，并多耗费数轮对齐修复）
- **永久解决方案**：增加 `--contract-first` 模式与共享契约黑板，先跑轻量 `contract-seed` 冻结共享命名与边界契约，再释放并行切片；并将此类跨切片不兼容统一记入摩擦码 `CROSS_SLICE_SCHEMA_DRIFT`。

---

### BUG-009：迭代过程只显示抽象评分（如 `0.48 → 0.72 → 0.80`），缺乏人类可读产物摘要与前端/设计稿即时预览
- **状态**：`Fixed`（v0.5a / v0.5b 已落地 `RoundDigest` + `17421` 隔离预览端，REQ-013）
- **发现时间**：2026-12-09（真实多轮实战反馈）
- **实测证据**：连续运行 5 轮已产出 3,261 行 `design/prototype/index.html` 与多份架构/UX 设计稿，但用户全程只能看见分数推进，既不知道每轮具体改变了什么，也无法点击打开当前前端原型或设计图预览，存在极高的“方向跑偏盲跑”风险。
- **永久解决方案（REQ-013）**：每轮自动生成人类可读的「本轮增量摘要（Round Digest）」，并在检测到合成树含 HTML/前端原型/图片/设计文档时由 `agent-kernel ui` 自动提供 `17421` 严格 CSP 隔离预览与直达链接，让用户在第 1 轮即可直接上手预览并决定是否纠偏或签收。

---

### BUG-010：缺少 P0/P1/P2 严重度分级与边际收敛刹车，导致后期为少数微观建议反复自动重跑整轮 Swarm 烧穿周限额
- **状态**：`Open` → **计划于 v0.5a 修复（高优先级，REQ-014）**
- **发现时间**：2026-12-09（实战第 3→4→5→6 轮收口过程实测，Codex 周限额被压至仅剩 `7%`）
- **根因分析**：现行 `SemanticReview` 只有布尔放行判断，缺少严重度分级与边际收益判断，模型会在核心架构与测试早已绿灯后，继续为少数边界建议或风格修辞自动发起整轮重跑。
- **永久解决方案（REQ-014）**：实施 `P0 / P1 / P2` 分级（`P2` 默认不阻断放行）与收敛控制器，在 `P0 = 0` 且进入边际收益递减区时自动停手并请求人类拍板。

---

### BUG-011：“内部自嗨高分陷阱（Spec-Gaming / Blind Text Critic）”——跑完 7 轮千万级 Token 拿到 `score=0.95`，但真实视觉与产品可用性与参考基准差距巨大
- **状态**：`Open` → **计划于 v0.5a 彻底修复（最高优先级，REQ-020 / REQ-021 / REQ-022）**
- **发现时间**：2026-12-09（`cutkernel` 7 轮实战交付 `ak/task-1b253260` 与对标 `Editroom` 视觉对比实测）
- **实测证据**：
  1. 对标极简专业视频剪辑软件（图 1 `Editroom`：真实视频素材缩略图网格、高屏占比清晰视频预览画面、精确色轮与多轨真实音频波形时间轴），`agent-kernel` 连续跑了 7 轮，最终仍以 `score=0.95 Pass` 放行；
  2. 实际打开产出的 `design/prototype/index.html`（图 2），中心预览区只是一个极简陋的 CSS 渐变椭圆占位图 + 四周大片黑色留白，顶部堆满紫色发光按钮与 AI 术语徽章，且底层核心引擎尚未实现、无真实视频媒体播放。
- **根因分析**：
  1. **阶段切分失误**：把精力与 7 轮收口全压在“纯文档 + JSON Schema + 单文件假 HTML 原型”上，而不是优先交付第 1 条真实可运行的垂直切片；
  2. **缺少参考锚点与反模式红线**：仅靠抽象文字描述“超越剪映的 UX”，导致 LLM 自由发挥滑向通用“暗紫发光 AI 仪表盘风”，缺乏视觉基准图（`--ref-image`）与反例约束；
  3. **审查器盲评与 Goodhart 定律**：`SemanticReview` 只看纯文本 diff 和 JSON Schema，从未真实渲染浏览器截图对比；同时评分权重把内部 Schema 细节（有理数分母、字段 naming）排在产品真实可用性之前，导致模型“顺着测试和审查标准疯狂刷到 0.95 分”，而真实产品感极差；
  4. **缺少第 1 轮强制方向确认门禁**：第 1 轮输出原型方向就已偏离用户想象，但未强制停下让人类看一眼截图/预览拍板，导致后续 6 轮在偏离的方向上越跑越精、越烧越多。
- **永久解决方案（REQ-020 / REQ-021 / REQ-022）**：以四阶段**渐进锁定漏斗与分阶段预算闸门（`REQ-022`）**为主轴（Lock 0 `IntentLock` `<2%` → Lock 1 `VisualLock` `<8%` 真实 A/B 视觉截图反复微迭代校对 → Lock 2 `SkeletonLock` `<25%` 真运行垂直切片优先 → Lock 3 全量并发 + Visual Regression / Anti-Mock / 收敛刹车棘轮），配合 `--ref-image` / `--fixture` 参考锚点与多模态真机视觉审查权重锁（未达标总分封顶 `<= 0.50`），从机制上杜绝盲跑浪费千万级 Token。

---

### BUG-012：长任务执行中途断网直接失败退出，且 15s 固定假心跳掩盖 TCP 半开卡死
- **状态**：`Fixed`（**`v0.6a` 已修复**，[REQ-026](./REQUIREMENTS.md#req-026) · [ROADMAP `T-01~T-03`](./ROADMAP_CHECKLIST.md#milestone-1--v06a-核心可靠性与透明化止损已交付) · 自动化测试：`network_offline_preserves_slot_health_zero_handoffs_captures_wip_and_recovers`、`network_offline_timeout_suspends_and_resume_skips_completed_siblings`）
- **发现时间**：2026-12-10（代码审计确认 `src/router.rs` + `adapters/codex_adapter.sh` + `adapters/agy_adapter.sh`）
- **实测证据与根因分析**：
  1. `codex_adapter.sh` 与 `agy_adapter.sh` 当前只识别 `429 / quota / rate_limit`；一旦遇到断网（DNS 失败、`ECONNRESET`、`stream disconnected`），CLI 非零退出后会被内核判定为 `AdapterOutcome::Failed`（`src/router.rs`），导致整轮 Swarm 直接报错中止、未及时落盘 `DirtyWip`，且缺乏 `agent-kernel resume` 跳过已完成兄弟切片的机制；
  2. 两份脚本内的后台循环每 15s 无条件输出 `{"event":"heartbeat"}`，若断网使底层 CLI 卡死在 TCP 半开连接里，假心跳会持续给 Watchdog 续命，既不会切入离线等待也无法及时熔断保存现场。
- **永久解决方案（REQ-026）**：引入独立的 `AdapterOutcome::NetworkOffline`（不标黑槽位、不计入 `max_handoffs`、立即结算退还预扣），将 5 个适配器的心跳改为绑定 `$TMP_OUT` + `$TMP_ERR` 真实字节增长（允许前 3 次静默启动/思考期），并在断网时捕获 `DirtyWip` 后进入 `WaitingNetwork` 指数探活自愈；超长断网后记录 `PauseReason::NetworkOffline`，并通过 `agent-kernel resume` + `filter_incomplete_subtasks` 跳过已完成切片无损续跑。

---

### BUG-013：底层调用 Codex / Antigravity 的实际模型型号与思考档位完全黑盒（不可指定、不可观测、不可留痕）
- **状态**：`Fixed`（**`v0.6a` 已修复**，[REQ-030](./REQUIREMENTS.md#req-030) · [ROADMAP `T-03b`](./ROADMAP_CHECKLIST.md#milestone-1--v06a-核心可靠性与透明化止损已交付) · 自动化测试：`model_and_effort_config_flows_through_adapter_and_telemetry`）
- **发现时间**：2026-12-10（真实项目实测与源码审计确认）
- **实测证据与根因分析**：
  1. [codex_adapter.sh](../adapters/codex_adapter.sh) 当前固定传 `--ignore-user-config` 且未传入 `-m <model>` 与 `-c model_reasoning_effort=...`，会直接跳过用户在 `~/.codex/config.toml` 配置的默认模型；
  2. [agy_adapter.sh](../adapters/agy_adapter.sh) 当前未传入 `--model <model>` 与 `--effort <level>`，也未调用 `agy models` 探测可用模型目录；
  3. 两个适配器在解析 stdout JSON 时只上报 `thread_id`/`conversation_id` 与 `usage`，未上报实际落地的模型型号与思考档位；`ProviderSlot`、`LiveSubtaskState`、`SubtaskFlightStats`、`HANDOFF.md` 与 Mission Control 界面全链路只显示槽位名（`codex-local` / `antigravity-local`），无法判断调用的是顶配模型还是轻量模型，也无法按角色分级控成本。
- **永久解决方案（REQ-030）**：支持在 `providers.toml` 槽位、角色策略与 `--model` / `--reasoning-effort` 显式指定模型与思考档位；适配器透传 `codex -m / -c model_reasoning_effort` 与 `agy --model / --effort` 并上报 `model_resolved` 事件（`ResolvedModelInfo`）；`detect` 增加 `agy models` 与 `~/.codex/config.toml` 默认配置探测；控制台、`watch`、`HANDOFF.md`、`AUDIT_REPORT.md` 与 `flight-*.json` 全链路展示真实执行模型与档位。

---

### BUG-014：`intent` 审批闸门被硬编码放行，且 `consume_control_commands` / `list_task_gates` 在调度器运行时零调用（控制台审批与中途干预失灵）
- **状态**：`Fixed`（**`v0.6.0-alpha` 已修复**，[REQ-031](./REQUIREMENTS.md#req-031) · [ROADMAP `T-00a`](./ROADMAP_CHECKLIST.md#a1-已完成核心里程碑) · 自动化测试：`strict_intent_gate_physically_blocks_implement_until_approved`、`scheduler_consumes_live_control_commands_inject_note_and_cancel`）
- **发现时间**：2026-12-10（源码静态审计 + `cutkernel` 实测复盘）
- **实测证据与根因分析**：
  1. `src/main.rs` 的 `run_live_multi_platform` 与 `run_swarm_live` 无条件写死 `store.set_task_gate(&task_id, "intent", GateStatus::Approved, 1, None)`，导致无需人类确认直接进入编码；
  2. 全仓检索证实 `SqliteStore::list_task_gates` 与 `consume_control_commands` 除定义和单元测试外 **0 个运行时调用者**：用户在 `agent-kernel ui` 或 CLI 发出的 `pause` / `resume` / `inject_note` 只进了 SQLite 表，`SwarmScheduler::run_dag` 根本没有消费。
- **永久解决方案（REQ-031）**：
  - 在 `src/scheduler.rs` 引入 `RuntimeControlSource` trait 与 `enforce_intent_gate`：轮询实时控制指令（`pause`/`resume`/`cancel`/`inject_note`/`approve_gate`/`reject_gate`），并在 `intent` 未签批前物理阻止 `Implement | RacePrototype | SemanticReview` 派发（允许 `Investigate`/`AmbiguityHunter` 先产出简报）；
  - 在 `src/main.rs` 默认启用硬闸门，停机产出 `.agent-kernel/review/<task_id>/GATE_BRIEF.md` 并发送 OS 通知，新增 `approve-gate`、`reject-gate`、`--resume-task`、`--wait-for-approval` 与显式 `--auto-approve-intent`；
  - 在 `src/live_ui.rs` 新增顶部 `Approval Gate` 置顶审批横幅、`Cancel` 控制，以及 `17421` 对 `.agent-kernel/review/` 的安全只读预览支持。

---

### BUG-015：`SemanticReview` 审查 Diff 未设大小上限单轮烧 3.19M Token，且 `cutkernel` 遗留 20+ 临时 `kernel/*` 残枝、`.md` 调研文档被锁在 Git 分支里无法直接翻阅
- **状态**：`Fixed`（**`v0.6.0-alpha` 已修复**，[REQ-032](./REQUIREMENTS.md#req-032) · [ROADMAP `T-00b` / `T-00d`](./ROADMAP_CHECKLIST.md#a1-已完成核心里程碑) · 自动化测试：`review_diff_packer_enforces_byte_budget_and_branch_pruner_cleans_orphans`）
- **发现时间**：2026-12-10（`cutkernel` 实战黑匣子与分支审计）
- **实测证据与根因分析**：
  1. `CloudContextPacker::pack_review_bundle`（`src/cloud_bridge.rs`）将完整 `git diff base_sha verified_sha` 无裁剪塞入评审包，导致单次 8,768 行 HTML 的 `SemanticReview` 消耗高达 `3,190,112` Token；
  2. 异常退出或多次重试后，目标仓库残留大量 `refs/heads/kernel/task-*` 临时切片分支，`doctor --fix` 仅清 worktree 未清理临时分支；
  3. Swarm 产出的 `docs/research/*.md` 与架构报告停留在 `ak/<task_id>` 分支内，人类无法直接在工作区目录翻阅。
- **永久解决方案（REQ-032）**：
  - `CloudContextPacker::pack_review_bundle` 增加 `MAX_REVIEW_DIFF_BYTES = 48 KiB` + `git diff --stat` + UTF-8 字符边界安全截断；
  - 新增 `GitWorkspaceManager::prune_kernel_slice_branches`（清理 `kernel/*`，严禁触碰 `main` 与 `ak/*`），接入 `run-live` / `run-swarm` 收尾与 `doctor --fix`；
  - 新增 `export_review_markdown_files` 将变更 `.md` 文档与索引自动导出至 `.agent-kernel/review/<task_id>/`，并对 `cutkernel` 完成历史残枝清理与文档导出。

---

## 二、已修复历史问题（Fixed — 已锁进适配器或测试用例）

### BUG-001：Codex CLI 联调会话未在 Codex Desktop 左侧栏显示
- **状态**：`Fixed`（v0.3）
- **根因**：[codex_adapter.sh](../adapters/codex_adapter.sh) 曾默认传入 `--ephemeral`，且 `smoke-live` 运行于自动销毁的临时目录。
- **修复与验证**：默认移除 `--ephemeral`（仅 `CODEX_EPHEMERAL=1` 启用）并打印 `codex thread_id`；在持久化仓 `kernel-live-demo` 验证会话真实写入 `~/.codex/sessions/...jsonl`。

### BUG-002：`agy` 非交互写入模式未实际修改文件
- **状态**：`Fixed`（v0.3）
- **根因**：`agy --mode accept-edits --print=...` 在无工具确认通道下自动拒绝写文件，需显式 `--dangerously-skip-permissions --add-dir <WORKDIR>`。
- **修复与验证**：已在 [agy_adapter.sh](../adapters/agy_adapter.sh) 写入分支补齐该参数，并通过 `smoke-live --slot antigravity-local`。

### BUG-003：`agy --mode plan --output-format json` 返回空 `response: ""` 导致语义审查解析失败
- **状态**：`Fixed`（v0.3 / v0.4）
- **根因**：`agy --mode plan` 在 `--output-format json` 下返回空 `response`；同时工作目录未标准化为绝对路径且部分审查输出带外层解释文字。
- **修复与验证**：[agy_adapter.sh](../adapters/agy_adapter.sh) 只读子任务省略 `--mode plan` 与写权限标志、并将 `WORKDIR` 标准化为绝对路径；[verifier.rs](../src/verifier.rs) 的 `record_semantic_review` 增加首尾 `{...}` 容错提取；实测 `task-3b28ced2` 与 `task-1c65a6ff` 均一次通过审查。
