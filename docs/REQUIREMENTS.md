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
- **状态**：`Done`（v0.5a 已落地，详见 [quota_sync.rs](../src/quota_sync.rs)）
- **背景与痛点**：仅靠 `kernel.db` 本地单调累加原始 token，既不知道官方 5 小时 / 每周重置时间（`resets_at`），也感知不到用户手动重置/官方周期重置/购买补充额度或客户端外消耗，还会把高命中的 `cached_tokens` 误算进窗口上限导致假性卡死（详见 [BUG-004](./BUGLOG.md#bug-004)）。
- **详细要求**：
  1. **Antigravity 真实水位探针**：调用本机 `agy usage`（解析 `Five Hour Limit Remaining`、`Weekly Limit Remaining` 及各自重置时间，区分模型组如 `Gemini Models` / `Claude and GPT models`）。
  2. **Codex 真实水位探针**：读取 `$CODEX_HOME/sessions/.../*.jsonl` 最新 `token_count.rate_limits`（含 `primary` 5h `used_percent` + `resets_at`、`secondary` weekly `used_percent` + `resets_at`、`credits.balance` / `unlimited`），与 Codex Desktop 客户端 UI 保持 1:1 精准一致。
  3. **重置感知与双窗口路由**：超过 `resets_at` 自动清零/刷新窗口；用户手动重置或额度回升时实时覆盖旧估算；路由门禁同时校验 **5h 窗口 + 每周（Weekly）窗口** 余量（防止 5h 还有 `67%` 但 Weekly 只剩 `7%` 时踩坑）；`Subscription` 槽位以真实上游水位和 429 为硬准绳，本地 `soft_window_max_tokens` 仅作降权排序参考，不再假死卡停。
  4. **CLI 命令增强**：新增 `agent-kernel quota --sync`，每次 `run-live` / `run-swarm` 启动前后自动同步真实水位，并在启动日志中打印 `5h` 与 `Weekly` 真实剩余百分比及 `resets_at`。
- **验收标准**：对比本机 `agy usage`、Codex 最新 rollout `rate_limits` 与 `agent-kernel quota --sync` 输出完全一致；构造“旧估算已 100% 用尽但已跨 `resets_at` 或真实剩余 67%”测试场景，路由自动恢复为可用且不阻塞派单。

### REQ-008：后台静默「飞行黑匣子」与证据驱动无限进化引擎
- **状态**：`Done (v0.5c 黑匣子/聚类/演化方案生成 evolve-propose + UI 进化页)` / `Human-Gated (自托管自动合入故意保留人类签收门禁)`
- **详细要求**：
  1. **每次运行必落盘 `< 20 KB` 脱敏飞行黑匣子**：无论成功、失败、配额阻塞或审查打回，后台静默写入 `.agent-kernel/telemetry/flight-<task_id>.json` 并追加摘要到 `~/.config/agent-kernel/flight-index.jsonl`。严禁包含任何业务源码、diff、用户原话、本机路径用户名或凭证。
  2. **结构化摩擦码（Friction Codes）**：自动归因 `QUOTA_REAL_429`、`QUOTA_SOFT_CAP_FALSE_BLOCK`、`CONFIG_DB_DRIFT`、`ADAPTER_EMPTY_RESPONSE`、`CROSS_SLICE_SCHEMA_DRIFT`、`SEMANTIC_REVIEW_REJECT`、`COMBINER_MERGE_CONFLICT`、`ANTI_GAMING_BLOCK`、`WATCHDOG_STALL` 等，同时记录分阶段耗时与缓存命中率。
  3. **证据驱动演化流水线**：提供 `agent-kernel bundle-report`（`< 20 KB` 审阅包）、`agent-kernel evolve-analyze`（摩擦热点聚类）与 `agent-kernel evolve-propose`（生成 `EVOLUTION_PLAN.md`、`evolution-proposals.json` 并在 Mission Control「进化」页呈现；加 `--apply-swarm` 可调起自身交付隔离分支 `ak/<task_id>`，最终合并仍由人类签收把关）。

### REQ-009：实时过程透明化与双向协同控制台
- **状态**：`Done`（v0.5a 落地 `live_ui.rs` + `watch` + 双端口隔离 `ui` + `control`；v0.5b 升级为固定 `17420`/`17421` 端口可视化控制台、PWA、多项目切换与原生系统通知）
- **背景与痛点**：长耗时多 Agent 任务期间，外层宿主的折叠视图只显示 `Working`，用户无法判断是否卡死、各切片正在改哪些文件、以及中途是否跑偏。
- **详细要求**：
  1. **统一实时语义事件流**：所有关键阶段（`DAGSpawned`、`SubtaskStarted`、`ProgressNote`、`FilesTouched`、`TokenHeartbeat`、`CombinerResult`、`VerifierResult`、`SemanticReviewVerdict`、`RepairRoundStarted`）实时写入 `<repo>/.agent-kernel/live/events.jsonl`（同时维护最新状态快照 `live/current.json`）。
  2. **双形态实时监控与协同**：
     - 终端实时看板：`agent-kernel watch [--repo ...] [--task ...]`；
     - 零外网依赖内嵌本地 Web 控制台：`agent-kernel ui`（默认固定 `http://127.0.0.1:17420/` 控制端与 `http://127.0.0.1:17421/` 严格 CSP 隔离预览端），窄屏（380px+）与桌面 PWA 自适应，实时展示 DAG 子任务泳道、5h/Weekly 彩色水位条、Round Digest 可预览文件直链与事件时间线。
  3. **双向人机协同控制**：支持在不杀停整个系统或干净收口的前提下 **暂停任务（`pause`）**、**恢复（`resume`）**、**向运行中/下一轮注入人工纠偏（`inject-note`）**，或对已过硬测试但仍有低风险建议项的候选执行 **见好就收（`accept-current` 生成 `ak/<task_id>`）**，支持多项目一键切换与任务完成/阻断原生系统弹窗通知。

### REQ-010：无感平滑升级协议（Zero-Disruption Upgrade）
- **状态**：`Done`（v0.5a 已落地 Expand-Only 003 迁移 + 升级前自动 `.bak-v04-*` 备份 + `sync_slot_config` 热同步）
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

---

## 三、50 年架构演进与人类可视化协同需求（v0.5a → v1.0+）

### REQ-013：每轮人类可读产物摘要（Round Digest）与前端/设计稿即时预览（Live Artifact Preview）
- **状态**：`Done`（v0.5a / v0.5b 已落地 `RoundDigest` + `17421` 严格 CSP 隔离预览服务，详见 [BUG-009](./BUGLOG.md#bug-009)）
- **背景与痛点**：多轮收敛期间（如审查分数 `0.48 → 0.72 → 0.80` 推进），系统如果只吐出抽象得分和内部文件数，人类无法一眼看清这一轮到底新增/改好了什么，更无法直接体验或查看前端原型（`index.html`）和设计图，存在高额“方向跑偏盲跑”风险（详见 [BUG-009](./BUGLOG.md#bug-009)）。
- **详细要求**：
  1. **每轮增量摘要（Round Digest）**：每次合成与验收后自动输出人类可读摘要——新增/修改文件分组列表、相比上一轮已修复的 P0/P1、以及当前剩余待决项；
  2. **即时本地静态预览（Live Artifact Preview）**：只要当前合成树产出包含 HTML/前端原型（如 `index.html`）、SVG/图片/设计稿或 Markdown/Mermaid 文档，`agent-kernel ui` 与控制台自动挂载当前合成树静态预览路由（`http://127.0.0.1:17421/`），让人类在第 1 轮就能点开直接操作界面和审阅设计图，10 秒决定纠偏或放行。

### REQ-014：边际收敛控制器与 P0/P1/P2 分级门禁（Convergence Governor）
- **状态**：`Planned v0.6b`（详见 [ROADMAP_CHECKLIST.md](./ROADMAP_CHECKLIST.md#t-05)）
- **详细要求**：
  1. **三级严重度分级**：语义审查将问题严格分为 `P0`（安全风险/数据损坏/测试失败/硬契约破坏，必须拦）、`P1`（主路径功能缺口）、`P2`（风格与边界微观精修建议，默认不阻断放行）；
  2. **收益递减刹车**：当 `P0 = 0`、硬测试全绿，且得分增量进入收益递减区（如 `Δscore < 阈值` 或达到预算/轮次阈值）时自动停手询问人类——「已达可交付线（附 P2 清单），立即签收 `ak/<task_id>` 还是追加 1 轮精修？」，杜绝后期为微观细节烧穿周限额（详见 [BUG-010](./BUGLOG.md#bug-010)）。

### REQ-015：实时共享契约黑板（Typed Contract Blackboard）
- **状态**：`Planned v0.6`
- **详细要求**：内核维护带版本号的 `ContractSnapshot`，通过 `--contract-first` 事前冻结或 `FactBus` 实时同步跨模块命名、哈希规则、时间模型、Error Code 与 Schema 契约，把跨切片对齐从“事后返工多轮”压成“事前零冲突”。

### REQ-016：可执行的经验棘轮与社区验证器插件（Executable Verifier Packs）
- **状态**：`Planned v0.6`
- **详细要求**：将真实踩过的共性高危坑（如 JSON Schema Draft 2020-12 `oneOf(number, integer)` 重叠、DOM 根容器事件冒泡、跳过标签注入、静态构建检查等）沉淀为独立可插拔的 0-Token、毫秒级确定性验证器插件，供本地项目与开源社区积累复用。

### REQ-017：通用内容寻址工作区抽象（`WorkspaceProvider` Trait）
- **状态**：`Planned v1.0+`
- **详细要求**：将 `GitWorkspaceManager` 进一步抽象为通用的 `WorkspaceProvider` 接口，使微内核核心层只依赖内容哈希（Content Digest）+ Diff 摘要 + 验证证据，未来可无痛扩展到 `Jujutsu (jj)`、数据库分支、容器快照，以及 PCB/3D/视频/设计稿等多模态工程资产。

### REQ-018：语言与厂商无关的开放协议标准（AKP v1: Agent Kernel Protocol）
- **状态**：`Planned v1.0+`
- **详细要求**：定义极简、向后兼容的 6 个核心开放协议对象（`IntentRev`、`ContractSnapshot`、`CandidateRef`、`EvidenceAttestation`、`EffectIntent`、`FlightTrace`，均带 `schema_version`），让模型 CLI 适配器、Verifier Packs、UI 控制台在未来数十年随技术换代热插拔，而核心任务与证据资产永久保真。

### REQ-019：人类主权隔离与可验交付证明（Signed Proof Bundle）
- **状态**：`Planned v1.0+`
- **详细要求**：任何外部 AI 仅拥有“提交候选/提议动作”权限，物理隔离放行权与不可逆外部执行权以防提示词注入越权；每次通过门禁的 `ak/<task_id>` 自动打包不可篡改的机器可验证明 `Proof Bundle`（含原话哈希、基线/候选哈希、独立检查器版本哈希与结果、异构审查摘要与人类审批签名），作为企业审计与商业授权的核心能力。

### REQ-020：意图参考锚点（Reference Anchors）、真实运行切片优先与第 1 轮方向确认门禁（Gate 0）
- **状态**：`Partial (CLI 参数与提示词锚点已落地 v0.5a)` / `Planned v0.6b (Gate 0 强制卡点)`（最高优先级）
- **背景与痛点**：仅靠文字需求容易出现“7 轮跑出 0.95 高分，但实际页面/产品形态和用户设想相差甚远”的问题（详见 [BUG-011](./BUGLOG.md#bug-011)）。
- **详细要求**：
  1. **多模态意图锚定**：任务入口新增 `--ref-image <路径...>`（视觉/参考产品截图，如对标软件界面）、`--fixture <真实素材...>`（真实视频/音频/数据样本）与显式 `anti_patterns`（禁止项清单，如“禁止 CSS 假占位、禁止过度紫黑霓虹堆砌、禁止空黑边”）。
  2. **第 1 轮强制方向确认点（Gate 0 Direction Checkpoint）**：
     - 对原型、UI 视觉、架构文档类任务，**默认 `max_rounds = 1`**：第 1 轮必须给出真实可点击预览 + 真实截图，强制停手由人类确认“方向对/不对”，严禁无人确认直接自动连跑 6~7 轮；
     - 对真实工程研发，强制**真实可运行最小垂直切片优先**（先在真实工程里看到跑通的效果，再并发扩功能）。

### REQ-021：多模态真机视觉验收（Visual Reality Critic）与“产品结果优先于纸面细节”评分准则
- **状态**：`Planned v0.6b`（最高优先级）
- **详细要求**：
  1. **告别盲评，用真实截图验 UI**：凡交付物涉及前端/HTML/桌面 UI，独立验收阶段自动启动无头浏览器加载当前合成树页面，检查控制台错误与主功能交互，采集真实桌面/窄屏截图并连同 `--ref-image` 送入多模态视觉审查，直接核验屏占比、素材真实性、控件密度与风格一致度；
  2. **重构 `policies/reviewer.md` 权重（Outcome over Pedantry）**：
     - 50%：**真实产品体验与视觉基准对齐度**（是否真可运行、是否禁止了假占位/糊弄、是否接近参考图专业质感）；
     - 30%：**端到端主路径功能与硬测试验证**；
     - 20%：**内部 Schema 与工程规范细节**；
     - **硬防作弊锁**：若前 50% 未达标，即使内部 Schema 全对、测试全绿，审查总分上限强制锁死在 **`<= 0.50`** 并直接指出核心产品差距，彻底杜绝“内部自嗨 0.95 分”。

### REQ-022：渐进锁定漏斗与分阶段预算闸门（Progressive Lock-In Funnel & Stage Budget Gate）
- **状态**：`Planned v0.6b`（最高优先级架构铁律）
- **核心原则**：严禁在模糊意图上直接释放全功率并发与多轮迭代；内核强制按 **4 道不可逾越的锁** 逐步收缩失误半径，人类逐层校对签收后才解锁下一层高算力预算，让“耗费千万 Token 却得到南辕北辙产物”在结构上成为不可能：
  1. **Lock 0（意图与红线锁，预算 `< 2%`）**：开跑前输出半页纸结构化决策卡（目标类型：真运行软件 vs 概念原型；参考基准图 `--ref-image`；真实测试素材 `--fixture`；3 条绝对禁止项 Anti-Patterns），人类确认后生成不可变 **`IntentLock`**。
  2. **Lock 1（视觉与布局锁，预算 `< 8%`）**：凡涉及 UI / 前端 / 可视化产物，优先以低成本并发出 A/B 极简视觉骨架真机截图，并与参考图并排对照展示；支持 2~3 次短评快速微迭代校对（`CalibrationDelta`），锁定布局比例、配色与控件密度后生成不可变 **`VisualLock`**。未签收 `VisualLock` 前，内核物理拒绝进入大规模并发编码。
  3. **Lock 2（最小真运行切片锁，预算 `< 25%`）**：优先交付第 1 条真实端到端可运行垂直切片（真实加载样本素材、真实交互、真实自动化测试），向人类展示可交互真机预览与功能清单；人类确认骨架无误后生成 **`SkeletonLock`**。
  4. **Lock 3（全量并发交付与不可退化棘轮）**：仅在 `L0 + L1 + L2` 全锁定后才全面释放无上限多 Agent 并行扩展功能，并施加三道刚性棘轮：**Visual Regression**（每次改动后截图对照已批 `VisualLock` 防止被改丑或堆砌回流）、**Anti-Mock Gate**（拦截假占位图/假播放/空存根）、**P0/P1/P2 边际收敛刹车**。

### REQ-023：跨平台通用 Skill、独立系统托盘 HUD 伴侣与三平台 CI/发布（macOS / Linux / Windows）
- **状态**：`Done`（v0.5b 已落地）
- **背景与痛点**：不同编码 Agent 客户端（Codex、Antigravity、Claude Code）侧边栏无法直接互相注入共享 UI，且无头 Linux 服务器环境不能引入桌面 GUI 编译依赖。
- **详细要求**：
  1. **三端合一跨平台交互层（Core 无 GUI 依赖）**：
     - 任何 Agent 客户端通用引导：`agent-kernel setup` 自动释放 [skills/agent-kernel/SKILL.md](../skills/agent-kernel/SKILL.md) 至 `~/.config/agent-kernel/skills/agent-kernel/SKILL.md` 及 `~/.agents/skills/agent-kernel/SKILL.md`；
     - 浏览器/IDE Simple Browser/PWA 通用面板：固定 `17420`/`17421` 端口 + `/manifest.json` + `/icon.svg` + `/api/summary` + 多仓库注册切换（`projects.json`）；
     - 兼容 Windows（`%APPDATA%` / `%USERPROFILE%`、`.exe`/`.cmd`/`.bat`）、Linux（`notify-send` / AppIndicator）、macOS（`osascript` / Menu Bar）。
  2. **独立可选托盘伴侣 crate（`apps/hud`）**：与核心 `Cargo.toml` 解耦，基于 `tao + wry + tray-icon` 提供菜单栏/系统托盘常驻、`460×740` 原生 `WebView` 悬浮控制窗、隔离预览直达与 `/api/summary` 3 秒轮询状态提示。
  3. **三平台 GitHub Actions CI & Tag Release**：自动覆盖 `ubuntu-latest`、`macos-latest`、`windows-latest` 的格式化、Clippy、测试与打包发布。

### REQ-024：全链路中英双语支持（Mission Control / 预览页 / 托盘 HUD / Skill / 系统通知 / GitHub 文档）
- **状态**：`Done`（v0.5b 已落地）
- **详细要求**：
  1. **Mission Control Web UI**：基于 `localStorage` 与 `navigator.language` 自动识别默认语言，顶部提供一键无刷新 `中文 / EN` 切换按钮；覆盖全部标题、控制按钮、占位提示、额度标签与 Toast 反馈，并修复预览直链路径（`/{rel_path}`）。
  2. **隔离只读预览页 & 系统通知 & HUD 托盘**：预览根页采用中英双语标题与空状态说明；`is_zh_locale()` / `detect_zh_locale()` 遵循 `AGENT_KERNEL_LANG=zh|en`、Unix Locale 与 macOS `AppleLocale`，自动呈现中文或英文托盘菜单与桌面通知。
  3. **开源仓库与 Skill 文档双语完备**：提供中英双语主 [README.md](../README.md) 与中文 [README.zh-CN.md](../README.zh-CN.md) 互链切换，以及中英双语通用 [SKILL.md](../skills/agent-kernel/SKILL.md)。

### REQ-025：Apple HIG / Magpie 风格控制台与 Google A2UI v1.0 声明式渲染协议
- **状态**：`Done`（v0.5c 已落地）
- **详细要求**：
  1. **Apple macOS Sequoia HIG 视觉规范**：自适应浅色/深色主题（`<meta name="color-scheme" content="light dark">` + `light-dark()` 双模令牌 + 无闪烁首屏脚本 + 两态主题切换）、顶部分段标签栏（遵循无障碍 `tablist` / `hidden="until-found"` 与防截断横向滚动）、圆角白色分组列表（Magpie 同款卡片质感）、原生 `switch` 开关与原生 `<progress>` 进度条。
  2. **Google A2UI v1.0 声明式界面流（`GET /api/a2ui/surface`）**：内核以 `createSurface` + 扁平邻接表 `updateComponents` + JSON Pointer `updateDataModel` 下发白名单组件描述，前端通过零 `innerHTML` 的安全 DOM 构造器 `renderA2uiSurface` 实时渲染，隔离 Agent UI 生成风险。

---

## 四、v0.6+ 可靠性、决策收件箱与协议升级需求（待真实项目测试后按清单推进）

> 完整有序排期、涉及文件与验收标准见：[ROADMAP_CHECKLIST.md](./ROADMAP_CHECKLIST.md)。

### REQ-026：断网自动等待自愈与跨重启断点续跑（`NetworkOffline` + `agent-kernel resume`）
- **状态**：`Done`（**`v0.6a` 已落地**，详见 [BUG-012](./BUGLOG.md#bug-012) · [ROADMAP `T-01~T-03`](./ROADMAP_CHECKLIST.md#milestone-1--v06a-核心可靠性与透明化止损已交付)）
- **详细要求**：
  1. **错误语义严格分离**：在 `src/worker.rs`、`src/router.rs` 与 5 个外置适配器实现 `AdapterOutcome::NetworkOffline`。断网属于整机离线故障，**严禁将槽位标为 `Exhausted / Cooldown`，严禁累加 `max_handoffs`，并立即退还当前预扣额度**。
  2. **消除假心跳误判**：适配器心跳绑定 `$TMP_OUT`/`$TMP_ERR` 真实字节增长，避免 TCP 半开挂死屏蔽 Watchdog。
  3. **短断网自动等 + 长断网 `resume`**：
     - 捕获 `NetworkOffline` 后立刻保存安全 `DirtyWip`（`refs/agent-kernel/wip/...`）并切入 `TaskStage::WaitingNetwork`；在 `--offline-wait-secs` 窗口内按指数退避轻量探活，网络恢复后沿用原槽位保留 Prompt Cache 继续；
     - 超过等待上限后持久化 `SuspensionRecord(PauseReason::NetworkOffline)`；恢复联网后运行 `agent-kernel resume --repo <repo> --task <task_id>`（内部调用 `filter_incomplete_subtasks`）跳过已完成切片无损续跑。

### REQ-027：`Agent Kernel Studio` 本地多角色协作台（Role Bots + 共享活工作区 + 右侧实时产物预览）
- **状态**：`Done`（**`v0.6.1` 已真实落地于 [`src/studio.rs`](../src/studio.rs)、[`src/live_ui.rs`](../src/live_ui.rs) 与独立原生桌面端 [`apps/hud`](../apps/hud/src/main.rs)**；彻底替代此前无实用价值的运维监控面板方案）
- **详细要求**：
  1. **预设与可定制角色机器人（Role Bots）**：内置 `🔍 调研官`、`🏛 架构师`、`🎨 设计师`、`💻 工程师`、`🧪 验收官` 5 个角色（`.agent-kernel/bots.json`），支持随时新建/修改人设、权限（只读 vs 写工作区）、优先账号、绑定模型与思考档位。
  2. **多角色群聊 `@点名` 与无感跨账号接力**：支持单角色直聊与群聊 `@设计师` / `@工程师` `@验收官` 接力；底层通过 `FailoverExecutor` 在本地真实仓库里执行，当某账号 5h/周额度耗尽或断网时自动无缝切换到同梯队健康账号续写，并对人类隐藏一切内部管道术语。
  3. **右侧真正可操作的工作区舞台**：左栏切项目与选角色（底部显示精简配额水位）、中栏持久对话 + 拖拽/粘贴参考截图 + 一键撤销单轮改写（`undo`）、右栏真正嵌入 `17421` 实时隔离渲染的可交互原型与 Markdown 文档浏览器（任何改完的文件不用切 Git 分支即可直接打开/操作）。

### REQ-028：SSE 增量事件流、Capability 协商与原生引擎探针加固
- **状态**：`Planned v0.6c / v0.7`（P1）
- **详细要求**：
  1. 用轻量 SSE 增量事件流（`GET /api/events/stream`）+ Capability 字段协商替代 2.5s 全量轮询。
  2. 升级 Codex（JSON-RPC `account/read` + `account/rateLimits/read`）与 Antigravity（ACP 事件流 + 本地服务配额探针），引入切号作用域签名防止跨号脏配额，强制保障**探针超时/取消绝不杀停正在工作的共享 Worker**，并记录 `thread_id` / `conversation_id` 检查点。

### REQ-029：轻量 PWA `--bind-lan` 手机扫码审批与只读 DAG 依赖拓扑图
- **状态**：`Planned v0.7`（P2）
- **详细要求**：
  1. 复用现有响应式 PWA，显式 `--bind-lan` 配合一次性高强度 Bearer Token 扫码授权即可用手机查看实机截图/Diff 与审批 `ak/<task_id>`（绝不新增原生 App 维护负担）。
  2. 新增只读 DAG 依赖拓扑视图，直观展现 `--plan` 与 `run-swarm` 的切片依赖和合入状态。

### REQ-030：全链路模型型号与思考档位透明化（Model & Effort Pinning + Live Observability）
- **状态**：`Done`（**`v0.6a` 已落地**，详见 [BUG-013](./BUGLOG.md#bug-013) · [ROADMAP `T-03b`](./ROADMAP_CHECKLIST.md#milestone-1--v06a-核心可靠性与透明化止损已交付)）
- **详细要求**：
  1. **显式配置与按角色覆盖**：`providers.toml` 的 `[[slots]]` 新增可选 `model` 与 `reasoning_effort` 字段（并支持 `[roles.<role>]` 与 CLI 按角色/切片覆盖，例如让 `Investigate` 用轻量高速型号、`Implement` / `SemanticReview` 用顶配高思考档位）。
  2. **原生 CLI 透传与可用模型发现**：
     - [codex_adapter.sh](../adapters/codex_adapter.sh) 透传 `-m <model>` 与 `-c model_reasoning_effort=<effort>`；
     - [agy_adapter.sh](../adapters/agy_adapter.sh) 透传 `--model <model>` 与 `--effort <none|low|medium|high|xhigh|max>`；
     - `agent-kernel detect` / `doctor` 探测 `agy models` 与 Codex 默认/可用模型列表，并支持在控制台直接查看与切换。
  3. **全链路真实模型回传与留痕（拒绝黑盒）**：
     - 适配器 JSONL 事件规范新增 `model_resolved` / `usage` 扩展字段，统一上报 `requested_model`、`actual_model`（从 Codex/AGY 原生输出提取真实落地模型 ID）与 `reasoning_effort`；
     - `LiveSubtaskState`（Mission Control `Agent` / `会话` 页与 `agent-kernel watch`）、`SubtaskFlightStats`（`flight-*.json` 黑匣子）、`HANDOFF.md` 与 `AUDIT_REPORT.md` 全部强制展示真实执行模型与档位（如 `codex-local · gpt-5.x (high)` / `antigravity-local · gemini-x-pro (medium)`）。

---

## 五、`v0.6.0-alpha` 刚性交付底座需求（已实现并闭环验证）

### REQ-031：物理阻塞式硬闸门（Gate 1）、调度器实时控制消费与控制台审批卡片
- **状态**：`Done`（`v0.6.0-alpha` 已落地 · 源自 [BUG-014](./BUGLOG.md#bug-014) · 排期：[ROADMAP `T-00a`](./ROADMAP_CHECKLIST.md#a1-已完成核心里程碑)）
- **详细要求**：
  1. **调度器物理闸门与控制闭环（[src/scheduler.rs](../src/scheduler.rs)）**：通过 `RuntimeControlSource` trait 实时消费 `pause` / `resume` / `cancel` / `inject_note` / `approve_gate` / `reject_gate`；当 `enforce_intent_gate = true` 且 `intent` 闸门未处于 `Approved`/`NotApplicable` 时，物理阻断 `Implement`、`RacePrototype` 与 `SemanticReview` 派发（允许只读 `Investigate`/`AmbiguityHunter` 先行完成），返回可恢复状态而非误报死锁。
  2. **停机简报与恢复 CLI（[src/main.rs](../src/main.rs)）**：默认开启 Gate 1，`run-swarm` / `run-live` 暂停前生成可读简报 `.agent-kernel/review/<task_id>/GATE_BRIEF.md` 并触发 OS 通知；提供 `agent-kernel approve-gate`、`reject-gate`、`--resume-task`、`--wait-for-approval` 与受控 `--auto-approve-intent`；同步修订 [SKILL.md](../skills/agent-kernel/SKILL.md) 严禁 AI 在新功能或 UI 任务私自绕过闸门。
  3. **独立审批界面与隔离预览（[src/live_ui.rs](../src/live_ui.rs)）**：Mission Control `17420` 顶部提供 `Approval Gate` 置顶审批横幅、`Cancel` 按钮与 A2UI `approveGateBtn`/`rejectGateBtn` 组件；`17421` 预览服务经路径逃逸校验后安全只读提供 `.agent-kernel/review/` 文档查阅。

### REQ-032：`SemanticReview` 审查 Diff 字节预算上限、临时分支自动清理与 `.md` 文档可读导出
- **状态**：`Done`（`v0.6.0-alpha` 已落地 · 源自 [BUG-015](./BUGLOG.md#bug-015) · 排期：[ROADMAP `T-00b` / `T-00d`](./ROADMAP_CHECKLIST.md#a1-已完成核心里程碑)）
- **详细要求**：
  1. **48 KiB Diff 预算保护（[src/cloud_bridge.rs](../src/cloud_bridge.rs)）**：`CloudContextPacker::pack_review_bundle` 强制前置 `git diff --stat` 并对正文做 `MAX_REVIEW_DIFF_BYTES = 48 * 1024` UTF-8 字符边界安全截断，杜绝单次审查吞噬数百万 Token。
  2. **零残枝自动清理（[src/git_workspace.rs](../src/git_workspace.rs)）**：`GitWorkspaceManager::prune_kernel_slice_branches` 清理临时 `refs/heads/kernel/*` 分支且绝不触碰 `main`、`ak/*` 与活跃检出分支；接入 `run-live`、`run-swarm` 与 `doctor --fix`。
  3. **`.md` 产物自动可读导出（[src/main.rs](../src/main.rs)）**：任务合入验证树后自动抽取变更 `.md` 与 `INDEX.md` 至 `.agent-kernel/review/<task_id>/`；对 `cutkernel` 存量 `ak/task-bdae027c` 调研文档与 20+ 残枝完成一次性整理落地。

### REQ-033：双向互链分责 `.md` 治理规范与「宿主对话 + 2MB 独立导演伴侣」交互定型
- **状态**：`Done`（`v0.6.0-alpha` 已落地 · 排期：[ROADMAP `T-00c`](./ROADMAP_CHECKLIST.md#a1-已完成核心里程碑)）
- **详细要求**：
  1. **TaroBird vs Grok Bot 融合裁决（[docs/research/interaction-paradigm-decision.md](./research/interaction-paradigm-decision.md)）**：明确拒绝重型 Electron IM 聊天工作台与 12 窗监控墙；确立对话留宿主、独立轻量原生程序 `agent-kernel-hud`（~2MB）承担 10 秒导演审批收件箱与跨宿主权限隔离（对齐 Grok Bot 的外部 HITL Gate + Live Preview 与 TaroBird 的三栏/行级 Diff 批注精华）。
  2. **多文档分责互链（[AGENTS.md](../AGENTS.md)）**：锁定「[BUGLOG.md](./BUGLOG.md) ↔ [REQUIREMENTS.md](./REQUIREMENTS.md) ↔ [ROADMAP_CHECKLIST.md](./ROADMAP_CHECKLIST.md) ↔ [docs/research/](./research/) ↔ [SKILL.md](../skills/agent-kernel/SKILL.md)」单责边界与同步更新规则，做到发现即双写、闭环即同更。

---

## 六、四层共享上下文与下一代 Studio 混合重构需求（方案 1 · `OpenMausBot` + `TaroBird` 融创）

> **上游方案裁决**：[openmausbot-synthesis.md](./research/openmausbot-synthesis.md) · **规划蓝图**：[PLAN-001](../.studio/plans/PLAN-001-studio-next-architecture.md) · **合规声明**：[NOTICE](../NOTICE)

### REQ-034：四层共享上下文架构（`.studio/` 六大支柱）与统一 `Assignment` Coordinator 运行时
- **状态**：`Done`（Phase 1 `.studio/` + Phase 2 `src/runtime.rs` 已落地，[tests/v07_phase2_runtime_memory_skills_steer.rs](../tests/v07_phase2_runtime_memory_skills_steer.rs) 验证通过 · 排期：[ROADMAP `T-15` / `T-16`](./ROADMAP_CHECKLIST.md)）
- **详细要求**：
  1. **项目级六大共享上下文（[`.studio/README.md`](../.studio/README.md)）**：在仓库级建立 Git 可版本化的 **`Plans / Docs / Designs / Tasks / Skills / Memories`** 六大统一目录，供所有人类角色（Teammates）、顶层 Coordinator（默认 `pm` / `design` / `eng` / `critic`）与并行执行 Agent 共享唯一真相源，彻底打破单 Bot 记忆孤岛。
  2. **统一 `Assignment` 运行时（Phase 2 `src/runtime.rs`）**：将 1:1 对话、群聊 `@点名`、Coordinator 拆单与定时例行任务收口至单表 `assignments` 与不可变审计表 `assignment_events`；支持 `work | consult | notify` 三模式、忙等自动唤醒（`waiting`）、崩溃重启保护（未完成任务重开一律转 `paused` 等确认）及不可逆终态约束。
  3. **防递归雪崩与双轨执行（[coordinators-roster.md](../.studio/docs/coordinators-roster.md)）**：默认限制 `MAX_DEPTH = 1`（仅显式 `can_delegate: true` 的 Coordinator 可展开子作业，受总预算与 `max_handoffs` 硬熔断）；轻量讨论/调研/单文件原型走共享轨（附带 `checkpoint_sha` 一键撤回），重代码重构走独立 Git Worktree + `Combiner` + 异构审查。

### REQ-035：可审计 Markdown 记忆层与可移植 Skill/Team 安全审批生命周期
- **状态**：`Done`（Phase 2 `src/memory.rs` + `src/skills_pkg.rs` + `/api/studio/{memories,skills}` 已落地，[tests/v07_phase2_runtime_memory_skills_steer.rs](../tests/v07_phase2_runtime_memory_skills_steer.rs) 验证通过 · 排期：[ROADMAP `T-16`](./ROADMAP_CHECKLIST.md)）
- **详细要求**：
  1. **Markdown 记忆层（`src/memory.rs` · [PROJECT_MEMORY.md](../.studio/memories/PROJECT_MEMORY.md)）**：支持主记忆文件、主题笔记（YAML frontmatter `title / description / aliases`）、SQLite FTS 每轮自动精准召回、`until YYYY-MM-DD` 自动过期隐藏与归档、写入前强制 `redactSecrets` 密钥打码、Prompt 防注入安全围栏，以及基于 [JOURNAL.md](../.studio/memories/JOURNAL.md) 的逐条记忆 **1-Click Undo**。
  2. **Skill 与团队包安全审批机制（`src/skills_pkg.rs` · [REGISTRY.md](../.studio/skills/REGISTRY.md)）**：支持单 `.md` 技能与便携团队包解析导入；**所有新学或导入技能默认处于 `staged / disabled` 状态**，必须经人类明确点击批准才可激活注入 Coordinator；导出分享时物理剥离记忆、聊天记录、密钥、Token 指针与本机绝对路径。

### REQ-036：解耦式 React Studio 前端（`apps/studio-web`）与不杀进程 `Steer vs Queue`
- **状态**：`Done`（Phase 3 已落地：`apps/studio-web` React 19 + Tailwind v4 单文件编译嵌入 `src/live_ui.rs` 並由 `agent-kernel-hud` 桌面窗承载，结合 `src/steer.rs`、只读行级 `DiffViewer` 批注、SSE 推流、15% `<A2uiCardRenderer />` 动态卡与 40/40 全量集成测试通过 · 排期：[ROADMAP `T-17`](./ROADMAP_CHECKLIST.md)）
- **详细要求**：
  1. **合规摘取 Apache-2.0 组件构建 `apps/studio-web`（[DES-001](../.studio/designs/DES-001-studio-ui-spec.md)）**：保留 Rust ~10MB 微内核与 `~2MB` 跨平台原生 WebView 壳（`apps/hud`），以 React 19 + Vite + Tailwind 重构前端；合法借鉴/复用 `OpenMausBot`（Apache-2.0 OSS 核心，严禁引入 `enterprise/` 或商标，严格零引入 `tarobird` AGPL 源码）设计 Token、双模式、`⌘K` 命令面板、`⌘⇧K` 旁路追问与流式 Markdown 渲染。
  2. **`Simple / Advanced` 不重排双模式与六大共享上下文视图**：默认开启极简 `Simple` 模式（安静无红点噪音），一键原地切换 `Advanced` 展开真实模型/档位、5h/Weekly 额度条、命中记忆与并行拓扑；左栏集成 Team Room + Coordinators + `Plans/Docs/Designs/Tasks/Skills/Memories`，右栏常驻 `17421` 实时隔离预览（含参考图并排对比）与只读行级 `DiffViewer`（点击代码行直插 `[file:path#Lxx] <意见>`）。
  3. **不杀进程 `Steer vs Queue`（`src/steer.rs`）**：运行中按 Enter 零延迟进入可编辑/重排的 Pending Queue，双击 Enter 或点 Steer 经引擎安全协议边界注入纠正指令（`Steered | Refused | Indeterminate`），严禁通过 `SIGTERM/killpg` 粗暴打断思考过程；配合 SSE 增量流与流式行零入场动画，实现万行日志不卡顿。




