# `agent-kernel` 完整技术架构、工程原则与未来核心目标

> **核心定位**：`agent-kernel` 是一个用 Rust 编写的**零上限（Zero-Ceiling）Agent 运行时微内核**。它不把大模型关进“拟人角色聊天”或“硬编码推理剧本”的牢笼里，而是只用极薄的硬核物理边界（租约、版本失效、并行抢占、组合树独立验收、幂等外部事务、跨账号额度调度与防雪崩熔断），换取**任意模型、任意 Agent、无限并发**在真实工程项目中的**最快、最准、可恢复交付**。

---

## 一、设计渊源与第一性原理（为什么这样设计）

### 1. 对现有主流范式的批判与吸收

| 参考对象 | 吸取的核心资产 | 明确抛弃的结构性陷阱 |
| :--- | :--- | :--- |
| **MetaGPT** (`FoundationAgents/MetaGPT`) | **Artifact-over-Chat**（产物交接优于自然语言聊天）、`Team` 状态持久化意识、成本预算意识 | 静态“软件公司角色链”（PM→Architect→Engineer）与硬编码 SOP（连 MetaGPT 自身也在 `RoleZero` 中不得不加入 `use_fixed_sop = False`）；内存态总线无法跨会话持久化 |
| **Lauren Tan / GrokBot + `pstack`** | **`t=0` 深度取证**（Evidence Before Confidence）、实跑验证（Control Glass）、**失败转确定性约束棘轮**（Lint/Type/CI）、按需异构审查 | 把单台常驻 VM 当成多 Bot 唯一安全边界；所有思考仪式全部写进复杂 Prompt（随基座模型变强而贬值，违背 Bitter Lesson） |
| **Meta `Sapling/EdenFS` & Anthropic `Scion`** | **Server-Centric 变更集视角**、按需隔离工作区、**Derived Data（派生证据）**思想、CAS 原子指针更新 | 在第一天自研 VCS；忽略“文件路径无交集仍可能语义冲突”的组合验证；过早把基础设施做重 |
| **PraisonAI** (`MervinPraison/PraisonAI`) | 本地/离线兼容、自动发现仓库内 `AGENTS.md` / `.claude/rules` 规则 | 功能清单膨胀（Kitchen-Sink Syndrome）；把 `thinking / planning / memory / rag` 认知脚手架硬编码进 Rust 核心，导致模型演进时内核成为阻力 |

### 2. 三条不可动摇的架构公理

1. **内环无限自由，外环极薄物理（Maximum Agency Inside, Thin Physics Outside）**：
   * 内核**不管** Agent 内部如何思考、用什么模型、如何规划或拉起子任务；
   * 内核**只管**就算 AGI 时代也依然成立的物理法则：**状态不丢、权属不撞、交付必验、出界必事务、交接可复验**。
2. **黄金验收试金石（Agent A → Agent B Seamless Handoff）**：
   * 判断一个框架是否限制未来 Agent，只需做一件事：**让 Agent A（如 GPT）做到一半中断或耗尽额度，再让 Agent B（如 Grok/Claude/Gemini/Antigravity）接手，看它能否沿用仍然有效的产物、证据和审批，拒绝已经过期的审批和证据，并安全推翻前任的错误假设。**
3. **优化的终极目标函数**：
   * 不是“Token 看起来省了多少”或“PR 发了多少”，而是：**从开发者提出原始目标，到拿到满足目标、经独立验收可交付的结果，端到端总耗时最短（含等待与人工返工时间）、首次通过率最高、误报完成与越权事故趋近于零。**

---

## 二、总体架构全景图（v0.1 内核 + Hardened v0.2 多账号路由与熔断）

```mermaid
flowchart TD
    Dev["开发者提出原始目标 (Verbatim raw_user_prompt)"] --> T0

    subgraph T0["1. t=0 关键路径无上限并行启动 (全部直读原话，绝不二手转述)"]
        direction LR
        P1["Investigate (全仓/依赖调研)"]
        P2["Repro (Bug 复现 / 边界探测)"]
        P3["VerifierDesign (独立验收提前起草)"]
        P4["AmbiguityHunter (异构视角猎杀高影响歧义)"]
    end

    P4 -- "仅高影响且仓内查不清的歧义" --> Susp["SuspensionRecord (2个最小样例拍板)"]
    T0 --> Router

    subgraph Router["2. Hardened v0.2 多平台多账号路由与额度账本 (src/quota.rs + src/router.rs)"]
        R1["三信号 QuotaLedger (SQLite WAL BEGIN IMMEDIATE / PG FOR UPDATE + 心跳续租)"]
        R2["HardFilter (最小上下文 / 能力 / 同梯队防降级 / 低水位 P0 预留 / 分层池)"]
        R3["StickyScore (CacheAffinity + 角色亲和 + 水位 - SameVendorPenalty)"]
        R4["熔断器 (max_handoffs=2 / max_task_tokens；<=20s 短限流原地等待不计入)"]
        R1 --> R2 --> R3 --> R4
    end

    Router -- "隔离单账号环境变量 + setsid 独立进程组" --> Exec

    subgraph Exec["3. 可替换外部 JSONL Adapter 与实时抢占 (src/worker.rs + src/scheduler.rs + src/fact_bus.rs)"]
        W1["adapters/ 外置脚本 (heartbeat / progress / usage / claim / rate_limited / done)"]
        W2["Watchdog (>=180s 可配) + 进程组 killpg 死透校验 (ESRCH)"]
        FB["FactBus (证伪即杀 / 竞速剪枝 / 局部挂起)"]
        W1 <--> W2
        W1 <--> FB
    end

    Exec -- "429/卡死 -> 清理 index.lock -> 独立 ref 存 DirtyWip" --> Handoff["双视图 HandoffBundle (base_sha + wip_sha + SourcedClaim + 原始日志)"]
    Handoff --> Router

    Exec -- "提交候选" --> Comb["4. Combiner 构建精确待合入组合树 (src/git_workspace.rs)"]
    Comb --> Ver["5. 独立四态验收 (src/verifier.rs: Pass/Fail/Unverified/NeedsHuman + Stale)"]
    Ver -- "Hermetic 确定复用 | NonHermetic 绑定时间与前提" --> Gate["6. Git CAS 原子合入 + 物理隔离 EffectBroker (src/effect_broker.rs)"]
    Gate -- "写前落盘幂等键 -> 远端执行 -> 超时先查对端再决定" --> Done["CANDIDATE_VERIFIED / MERGED / DEPLOYED"]
```

---

## 三、核心技术规格与工程不变量

### 1. 强类型业务状态与防竞态协议（`src/domain.rs`, `src/store/`）
* **单调递增值 Fencing 租约（`lease_epoch`）**：每次接管（Crash / Quota Failover / Takeover）原子递增 `lease_epoch`。任何旧僵尸进程携带过期 `epoch` 提交候选、修改状态或推进阶段，存储层在事务内直接原子拒绝（`KernelError::StaleLease`）。
* **需求修订与主干推进级联失效（`spec_rev`, `base_sha`）**：
  * 允许长任务中途修订需求（`revise_spec`）或推进主干（`update_base_sha`）；
  * 任何变化在同一个数据库事务内自动将受影响的历史 `verifications` 标记为 `stale`，并将受影响的 `approvals` 标记为失效（写入 `invalidated_reason`），绝不让旧审批张冠李戴用到新需求或新候选上。
* **精确恢复游标（`SuspensionRecord`）**：每次人工暂停必须记录 `pause_reason`、`resume_stage` 与强绑定的 `(bound_spec_rev, bound_candidate_sha, bound_effect_id)`；当需求修订后，旧挂起单据拒绝被静默恢复。
* **有溯源可推翻的交接包（`HandoffBundle`）**：
  * 包含：原始 `raw_user_prompt`、有效候选与 `SourcedClaim`（每条结论附来源文件、适用 SHA、复现命令及可被后任推翻的 `refuted_by` 字段）、有效 vs 过期（`Stale`）证据分离列表、未决挂起、有效审批、未决外部动作。
* **任务预算止损**：`record_attempt_or_halt` 超过 `budget_max_attempts` 时原子转入 `TaskStage::Halted { reason: HaltReason::BudgetExhausted }`。

3. **组合树先合并再验收 + Git CAS 合入 + 防作弊与独立语义审查（`src/git_workspace.rs`, `src/verifier.rs`）**
* **禁止“只验单分支就合入”**：哪怕两个修改文件路径完全不交集，也可能因配置默认值与调用方假设冲突而在组合后出错。因此 `Combiner` 必须在最新 `base_sha` 上依次应用所有候选生成精确的 `CombinedTree`，`IndependentVerifier` **只验这个精确组合树**；哪怕 `Combiner` 重构或开发者在 IDE 里微调了一行代码，放行前仍须对最新 SHA 重跑受影响的检查。
* **增量接口 + 首条垂直切片（Tracer Bullet）优先**：不设“整份大契约冻结后才允许开工”的阻塞屏障；工程骨架、调研与首条关键路径（如 `登录 -> 创建 -> 刷新可见`）在 `t=0` 同步启动，每确认一个接口即解锁依赖它的前后端实现，尽早暴露认证、持久化与联调缺陷。
* **Git Compare-And-Swap 合入**：`fast_forward_cas` 使用 `git update-ref refs/heads/<branch> <verified_combined_sha> <expected_base_sha>`，如果在组合验证与合入之间主干被其他人推进，合并原子失败并重走组合验证。
* **四态验收 + 严格区分 Hermetic 与 Non-Hermetic**：
  * 证据状态严格区分为 `Pass` / `Fail` / `Unverified` / `NeedsHuman` / `Stale`；
  * 只有 `VerificationKind::Hermetic` 且 `(verified_sha, oracle_id, oracle_hash, env_lock_hash, input_digest)` 全部命中时才允许缓存复用；
  * `NonHermeticRuntime`（依赖外部环境、权限、开关、数据）必须记录 `observed_target`、`observed_at` 与 `preconditions`，**绝不自动当成当前真值复用**；
  * `BugRepro` 模式明确校验是否在基线上因目标行为失败（避免缺依赖导致的假红绿）。
* **防测试作弊 Diff 门禁（`check_diff_anti_gaming`）**：在验收链最前段自动拦截新增 `#[ignore]`/`.skip`/`eslint-disable`/`@ts-ignore`、未经批准修改已有测试或受保护门禁配置，以及越出 `allowed_scope` 的修改。
* **独立语义审查契约（`record_semantic_review`）**：审查器在全新隔离上下文中读取原话、Diff 与证据，严禁静默改代码，强制输出严格 JSON（`verdict: pass|fail|uncertain`, `score`, `blocking_issues`, `non_blocking_issues`, `evidence_checked`, `recommended_next_step`），结果落盘为 `NonHermeticRuntime`。

### 3. 物理隔离权限与幂等外部动作（`src/worker.rs`, `src/effect_broker.rs`）
* **凭证物理隔离**：所有 Worker 子进程通过 `env_clear()` + 极小安全白名单启动，**绝不继承生产部署密钥、生产写凭证或其他账号池密钥**；只有独立进程 `EffectBroker` 持有 `BrokerCredentials`。
* **外部副作用防重复状态机**：
  1. 验证有效 `ApprovalRecord`（匹配 `spec_rev`、`target_sha`、`effect_id`）及 `ReleaseGate` 全绿；
  2. 调远端前在事务内落盘 `EffectIntent(IntentPersisted)` 与稳定业务 `idempotency_key`；
  3. 标记 `InFlight` 后调用远端；
  4. 若超时或写回执前崩溃，恢复后执行 `reconcile_effect`：**先查对端状态**（`query_status(idempotency_key)`），已执行则直接补录 `Succeeded`（**零重复执行**）；若对端既不可查也不支持同键安全重试，严格停在 `UnknownAwaitingDecision` 并创建 `SuspensionRecord(UnknownEffectResolution)` 等待人工裁决。

### 4. Hardened v0.2：多平台/多账号额度调度与零丢失接力（`src/quota.rs`, `src/router.rs`, `adapters/`）
针对同时拥有 Gemini、GPT、Claude、Grok、Antigravity 多平台多账号的场景，通过以下 6 项硬机制实现安全自动分配与无缝接力：

1. **三信号混合额度账本（`QuotaLedger`）+ 原子防超卖**：
   * 结合 API 响应头、本地滑动窗口累计统计、以及被动 `429 / QuotaExhausted` 熔断信号维护每个 `ProviderSlot` 状态；
   * **SQLite WAL + `BEGIN IMMEDIATE`**：所有 `reserve_slot` / `settle_reservation` 事务显式走 `BEGIN IMMEDIATE`（PostgreSQL 走 `SELECT ... FOR UPDATE`），彻底消灭并发抢占下的 `SQLITE_BUSY` 升级死锁与额度超卖；
   * **心跳续租防长任务误回收**：`quota_reservations` 不依赖固定短 TTL，收到 Adapter 的 `heartbeat` / `progress` 事件即调用 `renew_reservation` 续期 `expires_at`。
2. **分层物理池与风控隔离（`SlotClass`）**：
   * `Subscription`（订阅账号：低并发如 `max_concurrency = 1` + 强制随机抖动 `min_jitter_ms`，只跑核心单线任务，降低同 IP 并发特征导致的连坐封号风险）；
   * `ApiPayg`（按量 API 账号：高并发，吸收 `Investigate` / `Repro` / `RacePrototype` 等并行探索流量）。
3. **两阶段 `CapabilityRouter`（硬过滤 + 粘性打分）**：
   * **Stage 1 `HardFilter`**：硬过滤上下文窗口不足（防 180k 上下文切进 64k 账号截断智障）、缺少所需能力、健康度非 `Healthy`、超出并发、非 `P0Critical` 任务触及低水位 `priority_reserve_pct`（默认预留 20% 给 P0 / `Combiner` 收口）、以及核心 `Implement` 默认禁止自动跨梯队降级（`allow_downgrade = false`）；
   * **Stage 2 人为 Pin 与 `StickyScore`**：支持人为硬指定（`StrictWait` 或 `PeerTierFailover`）；在可行池内综合 `CacheAffinity`（强加分保住 70%–90% Prompt Cache 命中率）+ 角色偏好 + 剩余水位 - 活跃负载 - `SameVendorPenalty`（自动实现 `AmbiguityHunter` / `VerifierDesign` 与 `Implement` 异构，打破同源认知盲区）。
4. **防级联雪崩熔断与短限流保护**：
   * **短限流原地等（`<= 20s`）**：遇到瞬时 `RpmBurst` 且 `retry_after_secs <= short_backoff_threshold_secs`（默认 `20s`）时，原地等待并在原 Slot 重试，**保住热缓存且不计入 `max_handoffs`**；
   * **任务级硬熔断**：真正切槽位累加 `handoffs_used`，默认 `max_handoffs = 2`（以及 `max_task_token_budget`），触顶立即写 `SuspensionRecord(QuotaHandoffLimitReached)` 停止，绝不把全池 8 个账号一锅端。
5. **外置 JSONL Adapter 协议 + 进程组 `killpg` + >=180s Watchdog**：
   * 各家 CLI/API 适配全部外置在 `adapters/` 脚本中，通过标准 6 事件 JSONL（`heartbeat`、`progress`、`usage`、`claim`、`rate_limited`、`done`）与 Rust 内核解耦；CLI 改版免重编译内核；
   * 每次启动用 `setsid()` 建独立会话进程组，Watchdog 默认阈值放宽到 `180s` 以上（可配），长思考或 `cargo test` 期间由 Adapter 定期发 `heartbeat` 防误杀；一旦真正卡死或取消，执行 `killpg(..., SIGKILL)` 并轮询确认 `ESRCH` 死透。
6. **安全的隔离 `DirtyWip` 双视图交接**：
   * 进程组确认死透后，先清理可能残留的 `<git_dir>/index.lock`；
   * 使用临时 `GIT_INDEX_FILE` 将未提交改动写入独立引用 `refs/agent-kernel/wip/<task_id>/<subtask_id>/<attempt>`，**绝不污染当前工作分支**；
   * 向接手方传递 `(base_sha, wip_sha)` 双视图与明确区分的 `WipKind::DirtyWip` / `DistilledUnverified { verified: false }`，接手方若判断前任已走歪（毒 WIP），可一键 `reset_worktree_to_base` 退回干净基线重做。

### 5. v0.3：三端权限分层（Codex 本地 + Antigravity 本地 + 云端 Gemini）与双层 `.md` 规范

1. **三端物理权限分工（`adapters/gemini_cloud_adapter.py`, `src/cloud_bridge.rs`）**：
   * **Codex（本地）**：具备本地 Shell/Git/编译权限，主力承接核心后端、逻辑重构与单测闭环。
   * **Antigravity（本地）**：具备本地文件/终端 + 真实浏览器/运行时验证能力，主力承接全栈切片、真实运行验收与 `Combiner` 联调。
   * **Gemini（云端，无本地控制权限）**：顺势把“无本地权限”转化为**零篡改隔离审查舱**，主力承担 `t=0` 调研/歧义猎手/验收设计、独立语义审查（`SubtaskKind::SemanticReview`）、以及备援编码时的 **「云端大脑 + 本地机械手（`CloudContextPacker` + `CloudPatchApplier`）」**——云端只输出受 `allowed_scope` 校验的 JSON Patch，本地机械手写入 Worktree 并执行验证，连续 2 次同类失败立即止损挂起。
2. **双层 `.md` 文件标准（`src/scaffold.rs`, `compose_repo_context`）**：
   * **项目初始化最小骨架（4 份极简静态文件，每份 `< 50` 行）**：`AGENTS.md`（跨端红线与构建测试命令）、`docs/repository-map.md`（模块与就近测试地图，让云端模型零本地扫描即可定位）、`contracts/README.md` + `contracts/slice-template.md`（垂直切片契约模板）、`.agent-kernel/roles/README.md`（按需局部覆盖）。
   * **动态留痕全部进数据库，Markdown 只作导出视图**：禁止多 Agent 并发写同一个 `WORKLOG.md` 制造合并冲突；运行态统一落盘 SQLite/PostgreSQL，`agent-kernel export-report` 随时从数据库真值渲染只读 `HANDOFF.md` 与 `AUDIT_REPORT.md`。

---

## 四、未来长期核心目标与演进路线图

我们的长期核心目标不是做一个“只跑 Demo 的多 Agent 玩具”，而是演进成**可长期无人值守的工程交付操作系统**：

1. **阶段 A（v0.1 + Hardened v0.2 + v0.3 — 已完成可运行内核与测试）**
   * 单仓/多账号任务与交付协议、SQLite WAL (`BEGIN IMMEDIATE`) + PostgreSQL 双存储、独立组合树验证与防作弊门禁、幂等 `EffectBroker`、多平台账号额度路由与 `DirtyWip` 隔离检查点交接、三端权限分层闭环及双层 `.md` 规范。
2. **阶段 B（v0.4 → v0.5a：便携开源分发、真机多会话并行与实时人机协同闭环）**
   * **非商业免费 + 商业双许可与零路径绑定分发（v0.4 已落地）**：采用 `PolyForm Noncommercial License 1.0.0` + `COMMERCIAL_LICENSE.md`，内置 `agent-kernel setup` 自动探测本机 CLI/API 并释放嵌入式适配器、策略与 `~/.config/agent-kernel/providers.toml`；分层解析 `--config` → 仓内 `.agent-kernel/providers.toml` → 全局 `~/.config/agent-kernel/providers.toml`，让任何 GitHub 拉取者在现有或新项目上开箱即用；
   * **真实多平台并行 DAG 调度 `run-swarm`（v0.4 已落地）**：通过 `RoutedSwarmWorker` 将 `SwarmScheduler::run_dag` + `FactBus` 接入真实 `FailoverExecutor` 与 `QuotaLedger`，支持 `--slice` 并发切片与 `--plan` JSON/TOML DAG 定义、槽位并发背压重试、自动 `Combiner` 合成、独立验证、`avoid_vendor` 异构 `SemanticReview` 以及交付分支 `ak/<task_id>`；
   * **v0.5a 紧接着落地的五大实战工程能力**：
     - **官方真实额度实时同步（`REQ-007`）**：通过 `agy usage` 与 Codex rollout `token_count.rate_limits` 精准同步 5h / Weekly 双窗口与 `resets_at` 重置，彻底消灭假性卡死；
     - **无感平滑升级协议（`REQ-010`）**：Expand-Only 数据库迁移、升级前自动 `.bak` 备份、配置文件热同步，保障进行中的老项目零破坏升级；
     - **实时过程透明化 + 即时前端/设计稿预览 + 双向协同（`REQ-009`, `REQ-013`）**：实时事件流、`agent-kernel watch`、零依赖本地控制台 `agent-kernel ui`，每轮自动产出 Round Digest 与前端/设计图直达预览链接，支持 `pause` / `inject-note` / `accept-current`；
     - **边际收敛控制器（`REQ-014`）**：`P0 / P1 / P2` 审查分级与收益递减停手刹车，把“够好了就签收”的决定权还给人类；
     - **渐进锁定漏斗与分阶段预算闸门（`REQ-020`, `REQ-021`, `REQ-022`）**：强制按照 `L0 IntentLock (<2%) → L1 VisualLock (<8%，A/B 真机截图反复校对) → L2 SkeletonLock (<25%，真运行垂直切片优先) → L3 全量并发 + Visual Regression / Anti-Mock 棘轮` 逐步收敛，配合参考图锚点与多模态真机视觉验收（前 50% 产品对齐度不达标总分封顶 `<= 0.50`），在结构上杜绝“高分自嗨与盲跑烧额度”；
     - **后台静默飞行黑匣子（`REQ-008`, `REQ-011`）**：`< 20 KB` 脱敏 `flight-<task_id>.json`、`bundle-report` 一键打包、以及失败必导出 `HANDOFF.md` / `AUDIT_REPORT.md` / `ak/<task_id>-wip`。
3. **阶段 C（v0.6 → v1.0+ — 面向未来 50 年的开放标准与复利进化基础设施）**
   * **v0.6 复利进化闭环**：实时共享契约黑板（`REQ-015` `--contract-first` 事前消除跨切片漂移）、可插拔 0-Token **Verifier Packs**（`REQ-016` 把社区高频 Bug 沉淀成永久机器免疫规则），以及社区黑匣子聚类 + 自托管进化流水线（`evolve analyze` → Red-Green 回归锁死 → 防退化基准门禁）；
   * **v1.0+ 50 年不朽标准**：发布语言与模型无关的开放协议 **AKP v1**（`REQ-018`，标准化 `IntentRev`、`ContractSnapshot`、`CandidateRef`、`EvidenceAttestation`、`EffectIntent`、`FlightTrace`）、抽离纯代码依赖的通用内容寻址 **`WorkspaceProvider` 接口**（`REQ-017`，无缝支持 `jj`、硬件/PCB/3D/视频等多模态资产）、以及物理隔离放行权与机器可验 **`Signed Proof Bundle`**（`REQ-019`）。
