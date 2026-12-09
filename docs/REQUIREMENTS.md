# `agent-kernel` 需求台账（Requirements Ledger）

> **维护规则（REQ-012）**：凡在对话、真实项目联调或用户反馈中产生的新需求、设计变更与关键 Bug，必须同步记录到本文件与 [BUGLOG.md](./BUGLOG.md)，并绑定对应的测试或防回归门禁，杜绝问题失忆与重复踩坑。

---

## 一、已完成基线需求（v0.1 → v0.4）

| ID | 状态 | 版本 | 需求摘要 | 关键实现与验证 |
| :--- | :--- | :--- | :--- | :--- |
| **REQ-001** | Done | v0.1 | **零上限并发 DAG 调度与 `FactBus` 实时抢占剪枝**：架构不设并发 Agent 数量上限，按依赖就绪即派发，证伪假设或竞速胜出时毫秒级广播剪枝。 | [scheduler.rs](../src/scheduler.rs), [fact_bus.rs](../src/fact_bus.rs), `tests/handoff_and_preempt.rs` |
| **REQ-002** | Done | v0.1 | **原子业务协议与组合树独立验收**：`lease_epoch` Fencing、`spec_rev`/`base_sha` 级联失效、`Combiner` 组合树独立单测与防作弊门禁（`anti-gaming-diff-gate`）、Git CAS 合入。 | [domain.rs](../src/domain.rs), [verifier.rs](../src/verifier.rs), [git_workspace.rs](../src/git_workspace.rs), `tests/consistency_suite.rs` |
| **REQ-003** | Done | v0.1 | **物理隔离的幂等外部副作用代理（`EffectBroker`）**：Worker 剥离生产密钥（`env_clear()`），外部动作写前落盘幂等键；崩溃/超时后先查对端再裁决，零重复执行。 | [effect_broker.rs](../src/effect_broker.rs), `tests/effect_fault_inject.rs` |
| **REQ-004** | Done | v0.2/v0.3 | **多平台多账号额度路由、安全 `DirtyWip` 与三端权限分工**：SQLite WAL `BEGIN IMMEDIATE` / PG `FOR UPDATE` 防超卖、心跳续租、`<=20s` 短限流原地等、清理 `index.lock` 后写 `refs/agent-kernel/wip/...`、`avoid_same_vendor_as` 异构审查、Codex/Antigravity 本地 + Gemini 云端隔离桥接。 | [quota.rs](../src/quota.rs), [router.rs](../src/router.rs), [cloud_bridge.rs](../src/cloud_bridge.rs), `tests/quota_and_failover.rs`, `tests/v03_cloud_and_gates.rs` |
| **REQ-005** | Done | v0.4 | **GitHub 开源双许可与零路径依赖便携分发**：采用 `PolyForm Noncommercial 1.0.0` + [COMMERCIAL_LICENSE.md](../COMMERCIAL_LICENSE.md)（非商业免费、商业先获书面授权）；提供 `agent-kernel setup` 内嵌释放适配器/策略及 `~/.config/agent-kernel/providers.toml`，移除编译期路径绑定。 | [LICENSE](../LICENSE), [setup.rs](../src/setup.rs), `tests/v04_setup_and_swarm.rs` |
| **REQ-006** | Done | v0.4 | **真实多会话并发命令 `agent-kernel run-swarm`**：支持 `--slice` 并发切片与 `--plan <.json\|.toml>` 任意 DAG，同时拉起多个 Codex + Antigravity 会话并通过并发背压等待、Combiner 与异构 `SemanticReview` 产出 `ak/<task_id>` 交付分支。 | [swarm_runner.rs](../src/swarm_runner.rs), [main.rs](../src/main.rs), `task-1c65a6ff` 与 `task-c3de12f9` 实测 |

---

## 二、规划与进行中需求（v0.5a / v0.5b — 面向全网最好体验）

### REQ-007：官方真实额度实时同步（Real Quota Truth Sync）
- **状态**：`Planned v0.5a`（最高优先级）
- **背景与痛点**：仅靠 `kernel.db` 本地单调累加原始 token，既不知道官方 5 小时 / 每周重置时间（`resets_at`），也感知不到用户手动重置/官方周期重置/购买补充额度或客户端外消耗，还会把高命中的 `cached_tokens` 误算进窗口上限导致假性卡死（详见 [BUG-004](./BUGLOG.md#bug-004)）。
- **详细要求**：
  1. **Antigravity 真实水位探针**：调用本机 `agy usage`（解析 `Five Hour Limit Remaining`、`Weekly Limit Remaining` 及各自重置时间，区分模型组如 `Gemini Models` / `Claude and GPT models`）。
  2. **Codex 真实水位探针**：读取 `$CODEX_HOME/sessions/.../*.jsonl` 最新 `token_count.rate_limits`（含 `primary` 5h `used_percent` + `resets_at`、`secondary` weekly `used_percent` + `resets_at`、`credits.balance` / `unlimited`），与 Codex Desktop 客户端 UI 保持 1:1 精准一致。
  3. **重置感知与双窗口路由**：超过 `resets_at` 自动清零/刷新窗口；用户手动重置或额度回升时实时覆盖旧估算；路由门禁同时校验 **5h 窗口 + 每周（Weekly）窗口** 余量（防止 5h 还有 `67%` 但 Weekly 只剩 `7%` 时踩坑）；`Subscription` 槽位以真实上游水位和 429 为硬准绳，本地 `soft_window_max_tokens` 仅作降权排序参考，不再假死卡停。
  4. **CLI 命令增强**：新增 `agent-kernel quota --sync`，每次 `run-live` / `run-swarm` 启动前后自动同步真实水位，并在启动日志中打印 `5h` 与 `Weekly` 真实剩余百分比及 `resets_at`。
- **验收标准**：对比本机 `agy usage`、Codex 最新 rollout `rate_limits` 与 `agent-kernel quota --sync` 输出完全一致；构造“旧估算已 100% 用尽但已跨 `resets_at` 或真实剩余 67%”测试场景，路由自动恢复为可用且不阻塞派单。

### REQ-008：后台静默「飞行黑匣子」与证据驱动无限进化引擎
- **状态**：`Planned v0.5a / v0.5b`
- **详细要求**：
  1. **每次运行必落盘 `< 20 KB` 脱敏飞行黑匣子**：无论成功、失败、配额阻塞或审查打回，后台静默写入 `.agent-kernel/telemetry/flight-<task_id>.json` 并追加摘要到 `~/.config/agent-kernel/flight-index.jsonl`。严禁包含任何业务源码、diff、用户原话、本机路径用户名或凭证。
  2. **结构化摩擦码（Friction Codes）**：自动归因 `QUOTA_REAL_429`、`QUOTA_SOFT_CAP_FALSE_BLOCK`、`CONFIG_DB_DRIFT`、`ADAPTER_EMPTY_RESPONSE`、`CROSS_SLICE_SCHEMA_DRIFT`、`SEMANTIC_REVIEW_REJECT`、`COMBINER_MERGE_CONFLICT`、`ANTI_GAMING_BLOCK`、`WATCHDOG_STALL` 等，同时记录分阶段耗时与缓存命中率。
  3. **一键上传与社区进化流水线**：提供 `agent-kernel bundle-report`（聚合成单个 `< 20 KB` 审阅包供直接上传 Issue）与 `agent-kernel evolve analyze`（从本地或社区 `flight-report` Issue 聚类 Top 瓶颈 → 用 `agent-kernel` 自己写 Red 回归测试 + 修补 → 全量历史回归 + 基准测试防退化门禁通过后方可生成 PR）。

### REQ-009：实时过程透明化与双向协同控制台
- **状态**：`Planned v0.5a`
- **背景与痛点**：长耗时多 Agent 任务期间，外层宿主的折叠视图只显示 `Working`，用户无法判断是否卡死、各切片正在改哪些文件、以及中途是否跑偏。
- **详细要求**：
  1. **统一实时语义事件流**：所有关键阶段（`DAGSpawned`、`SubtaskStarted`、`ProgressNote`、`FilesTouched`、`TokenHeartbeat`、`CombinerResult`、`VerifierResult`、`SemanticReviewVerdict`、`RepairRoundStarted`）实时写入 `<repo>/.agent-kernel/live/<task_id>.events.jsonl`（同时维护最新状态快照 `live/current.json`）。
  2. **双形态实时监控与协同**：
     - 终端实时看板：`agent-kernel watch [--repo ...] [--task ...]`；
     - 零外网依赖内嵌本地 Web 控制台：`agent-kernel ui`（自动打开/绑定 `127.0.0.1` 随机端口），实时展示 DAG 泳道、每个 Agent 的当前动作与涉及文件、真实 5h/Weekly 额度水位、跨轮审查分数趋势与心跳倒计时。
  3. **双向人机协同控制**：支持在不杀停整个系统或干净收口的前提下 **暂停任务（`pause`）**、**向运行中/下一轮注入人工纠偏（`inject-note`）**，或对已过硬测试但仍有低风险建议项的候选执行 **见好就收（`accept-current` 生成 `ak/<task_id>`）**。

### REQ-010：无感平滑升级协议（Zero-Disruption Upgrade）
- **状态**：`Planned v0.5a`
- **详细要求**：当用户已用旧版（如 v0.4）在项目运行到一半时升级 `agent-kernel` 二进制：
  1. **只增不毁数据库迁移（Expand-Only Migrations）**：所有新表与新列必须带默认值或可空，严禁 `DROP`、`RENAME` 已有列或破坏现有 `tasks` / `candidates` / `verifications` / `provider_slots` 行记录。
  2. **升级前自动无感快照**：检测到数据库迁移版本号升高时，先在同目录静默备份 `.agent-kernel/kernel.db.bak-v<old>-<ts>` 再执行迁移。
  3. **配置向前/向后宽容解析与启动热同步**：旧版 `providers.toml` 缺新字段时全部用安全默认值补齐；新版启动时将 `providers.toml` 里的配额、并发度与超时配置热同步进已存在的 DB 槽位，同时保留历史用量与真实同期重置时间。
  4. **旧版现场冻结回归测试**：在 `tests/` 保留 v0.4 真实运行一半（含未决任务、已有交付分支与历史账本）的 SQLite + 仓库快照测试，CI 强制验证新版二进制可直接接管继续运行、零破坏。

### REQ-011：有界自动修复环、失败必落盘与前置契约冻结
- **状态**：`Planned v0.5a / v0.5b`
- **详细要求**：
  1. **失败必落盘**：哪怕最终未过门禁退出，也强制导出 `HANDOFF.md`、`AUDIT_REPORT.md`、`flight-<task_id>.json` 与 `ak/<task_id>-wip` 分支，严禁产出困在临时 worktree 中。
  2. **有界自动修复（`--max-repair-rounds`）**：`SemanticReview` 打回且给出明确 `blocking_issues` 时，支持自动基于当前合成树派发有界定向修复轮。
  3. **`--contract-first` 两段式防漂移**：在多切片并行前先跑轻量 `contract-seed` 冻结共享命名、哈希格式、时间模型与 Schema 规范，消除 `CROSS_SLICE_SCHEMA_DRIFT`。

### REQ-012：对话需求与重要 Bug 永久文档沉淀机制
- **状态**：`Done`（持续执行规范）
- **规则**：本系统自身仓库与使用本系统维护的项目，在每轮对话出现的新核心需求、架构决策与实测 Bug，均必须同步更新到对应 Markdown 台账（`docs/REQUIREMENTS.md`、`docs/BUGLOG.md`），并与具体测试/代码提交绑定，防止同类故障重复出现。
