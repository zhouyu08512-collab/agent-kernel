# `agent-kernel` 全量需求状态与有序开发任务清单（Master Roadmap Checklist）

> **状态图例**：  
> - `[x]` **已完成并已验证**（源码落地 + 自动化测试 / 构建验证通过）  
> - `[~]` **部分完成**（前置基线已落地，剩余闭环已拆解为下方未完成子任务）  
> - `[ ]` **未开始**（待真实项目测试采样汇总后，按本清单从上到下有序开工）  
>
> **当前总节奏（2026-12-10 · `v0.6.0-alpha` 已加固交付）**：已完成 `Milestone 0.5` 硬闸门与实时控制闭环（[AGENTS.md](../AGENTS.md) · [interaction-paradigm-decision.md](./research/interaction-paradigm-decision.md)）；接着按 **方案 B（Milestone 0 · `cutkernel` 真实实测采样）** 跑数，再按数据推进 **方案 A（Milestone 1–2–3）**。

---

## 总览：推进路线与任务映射

| 路线 | 对应里程碑与任务 | 核心目的 | 当前状态 |
|---|---|---|---|
| **已交付基线 (`v0.1 → v0.6a`)** | 下方 **Section A** 全量项 + **`Milestone 0.5`** + **`Milestone 1 (T-01 ~ T-03b)`** | 微内核、硬闸门、实时控盘、**断网自动等待与 `resume`**、**全链路模型与思考档位透明** | **`[x]` 已完成（33/33 测试全绿）** |
| **方案 B（真实项目采样）** | **Milestone 0 (`T-00`)** | 在 `cutkernel` 等真实项目跑需求并用 `evolve-propose` 收集实测数据 | **`[~]` 进行中** |
| **方案 A（下一站防盲跑）** | **Milestone 2 (`T-04 ~ T-06`)** | 无头真机视觉验收 `Visual Reality Critic` + `--contract-first` 契约锁 + `P0/P1/P2` 边际刹车 | **`[ ]` 待开工** |
| **独立桌面角色工作室 (`v0.6.1`)** | **Milestone 3 (`REQ-027`)** | **`Agent Kernel Studio`（[src/studio.rs](../src/studio.rs)、[src/live_ui.rs](../src/live_ui.rs)、[apps/hud](../apps/hud/src/main.rs)）**：预设 5 类 Role Bots + 群聊 `@点名` + 拖拽参考图 + 右侧真实可操作预览 & 文档阅读 | **`[x]` 已落地并启用** |
| **四层共享上下文与 React Studio (`v0.7-studio`)** | **Milestone 3.5 (`T-15 ~ T-18`)** | 方案 1（`OpenMausBot` Apache-2.0 + `TaroBird` 净室精华 + Rust 内核）：`.studio/` 六大共享上下文 + `Assignment` + 记忆/技能 + `apps/studio-web` | **`[~]` Phase 1–3 已完成 ✅，下一步 Phase 4 (端到端实战闭环)** |
| **远期扩展 (`v0.7 → v1.0+`)** | **Milestone 4–5 (`T-10 ~ T-14`)** | 原生探针加固、0-Token 验证插件、PWA `--bind-lan` 扫码审批、DAG 视图与开放标准 | **`[ ]` 远期规划** |

---

## Section A · 已完成与部分完成基线台账（`v0.1 → v0.5c`）

### A1. 已完成核心里程碑（`[x]`）

- [x] **v0.1 · 确定性编排微内核与一致协议**（[src/domain.rs](../src/domain.rs)、[src/scheduler.rs](../src/scheduler.rs)、[src/effect_broker.rs](../src/effect_broker.rs)、[src/fact_bus.rs](../src/fact_bus.rs)）
  - 租约 `lease_epoch` Fencing、`spec_rev` / `base_sha` 级联失效、Git Worktree 隔离并发、CAS 合入、`EffectBroker` 外部写隔离与故障对账、`SwarmScheduler` 零上限依赖 DAG + `FactBus` 实时抢占。
- [x] **v0.2 · 多平台额度路由与防雪崩熔断**（[src/quota.rs](../src/quota.rs)、[src/router.rs](../src/router.rs)）
  - `QuotaLedger`（SQLite WAL `BEGIN IMMEDIATE` / PG `FOR UPDATE` + 心跳续租 + P0 低水位预留）、`CapabilityRouter`（`HardFilter` + `CacheAffinity` + 异构 `SameVendorPenalty`）、`max_handoffs` 防雪崩、`<=20s` 原地短退避、隔离 `refs/agent-kernel/wip/...` 安全 `DirtyWip` 与 `killpg` 整树清理。
- [x] **v0.3 · 防作弊门禁、异构审查、云脑桥接与双层 `.md`**（[src/verifier.rs](../src/verifier.rs)、[src/cloud_bridge.rs](../src/cloud_bridge.rs)、[src/scaffold.rs](../src/scaffold.rs)）
  - 组合树 `Combiner` + `anti-gaming-diff-gate`、`SemanticReview` 异构审查、云脑本地手补丁循环、`init-project` 4 份极简静态文档、`export-report` 数据库真值导出报告、`codex` / `agy` 实机联动。
- [x] **v0.4 · 便携安装初始化与多会话真并发**（[src/setup.rs](../src/setup.rs)、[src/swarm_runner.rs](../src/swarm_runner.rs)）
  - `agent-kernel setup` / `detect` / `run-swarm`、PolyForm Noncommercial 1.0.0 + 商业双许可。
- [x] **v0.5a · 无感升级、真实 5h/Weekly 同步、黑匣子与双端口安全预览**（[src/quota_sync.rs](../src/quota_sync.rs)、[src/telemetry.rs](../src/telemetry.rs)、[src/live_ui.rs](../src/live_ui.rs)）
  - 老库升级前自动 `.bak-v04-*` 备份 + Expand-Only 003 迁移；`agy usage` + Codex rollout `rate_limits` 真实水位与重置时间校准；`<20KB` 脱敏 `flight-*.json` + `bundle-report` + `evolve-analyze`；`doctor --fix`、`watch`、`17420`/`17421` 物理异源隔离 + `RoundDigest`。
- [x] **v0.5b · 跨平台双语 PWA、通用 Skill 与三平台托盘 HUD**（[skills/agent-kernel/SKILL.md](../skills/agent-kernel/SKILL.md)、[apps/hud/](../apps/hud/)、[ci-and-release.yml](../.github/workflows/ci-and-release.yml)）
  - 固定端口 `17420`/`17421`、`/manifest.json`、`/icon.svg`、`/api/summary`、多项目注册 `projects.json`、Windows 路径/扩展名兼容、全链路 EN/ZH 切换与系统通知、2MB 三平台托盘悬浮窗伴侣 `agent-kernel-hud`、三平台 CI/发布工作流。
- [x] **v0.5c · Apple HIG / Magpie 风格控制台、Google A2UI v1.0 与演化提案引擎**（[src/live_ui.rs](../src/live_ui.rs)、[src/telemetry.rs](../src/telemetry.rs)、[README.md](../README.md)）
  - 自适应浅/深色 Apple macOS HIG 视觉体系、`tablist` 无障碍分段导航、原生 `switch`/`progress`、标准 `GET /api/a2ui/surface` + 零 `innerHTML` 渲染器、`evolve-propose` 生成 `EVOLUTION_PLAN.md`（与 UI「进化」页）、中英双语 GitHub 主页与 About 简介。
- [x] **Milestone 0.5 (`v0.6.0-alpha`) · 硬闸门、实时控盘、Diff 预算与互链治理底座**（[BUG-014](./BUGLOG.md#bug-014) / [BUG-015](./BUGLOG.md#bug-015) / [REQ-031](./REQUIREMENTS.md#req-031) / [REQ-032](./REQUIREMENTS.md#req-032) / [REQ-033](./REQUIREMENTS.md#req-033)）
  - [x] **T-00a · 物理阻塞式 Gate 1 与实时控制闭环**（[src/scheduler.rs](../src/scheduler.rs)、[src/main.rs](../src/main.rs)、[src/live_ui.rs](../src/live_ui.rs)、[SKILL.md](../skills/agent-kernel/SKILL.md)）：`RuntimeControlSource` 接入调度器实时消费 `pause`/`resume`/`cancel`/`inject_note`/`approve_gate`/`reject_gate`；移除硬编码 `intent = Approved`，未签批前物理拦截编码切片并输出 `.agent-kernel/review/<task_id>/GATE_BRIEF.md`；新增 `approve-gate`、`reject-gate`、`--resume-task`、`--wait-for-approval` 与 Mission Control 顶部 `Approval Gate` 审批卡 + `17421` 审查目录只读预览。
  - [x] **T-00b · SemanticReview 48 KiB Diff 预算与临时分支自动清理**（[src/cloud_bridge.rs](../src/cloud_bridge.rs)、[src/git_workspace.rs](../src/git_workspace.rs)、[src/main.rs](../src/main.rs)）：前置 `git diff --stat` + `MAX_REVIEW_DIFF_BYTES = 48 KiB` UTF-8 安全截断；新增 `GitWorkspaceManager::prune_kernel_slice_branches`（清 `kernel/*`，永不误删 `main`/`ak/*`），接入任务收尾与 `doctor --fix`。
  - [x] **T-00c · 交互范式定型与五类文档双向互链治理**（[AGENTS.md](../AGENTS.md)、[interaction-paradigm-decision.md](./research/interaction-paradigm-decision.md)、[BUGLOG.md](./BUGLOG.md)、[REQUIREMENTS.md](./REQUIREMENTS.md)）：完成 TaroBird vs Grok Bot 对比裁决，锁定「宿主对话 + ~2MB 原生 `agent-kernel-hud` 导演审批伴侣」并确立双向互链守则。
  - [x] **T-00d · 可读 `.md` 自动导出与 `cutkernel` 存量清理**（[src/main.rs](../src/main.rs)、`tests/v05_upgrade_quota_and_security.rs`）：自动导出任务产出的 `docs/**/*.md` 与 `INDEX.md` 至 `.agent-kernel/review/<task_id>/`；导出 `cutkernel` 分支 `ak/task-bdae027c` 调研文档并清空历史残余 `kernel/*` 分支。

### A2. 部分完成项（`[~]` —— 剩余部分已在 Section B 完整拆解）

- [~] **`REQ-008` · 证据驱动进化引擎**
  - 已完成 `[x]`：`<20KB` 脱敏飞行黑匣子 + `bundle-report` + `evolve-analyze` + `evolve-propose` 提案导出与 UI 展示 + 可选 `--apply-swarm` 生成隔离分支 `ak/<task_id>`。
  - 故意保留人类把关 `[ ]`：严禁绕过人类签收将自举补丁直接合入 `main`。
- [~] **`REQ-020` · 意图参考锚点与 Gate 0 / Gate 1**
  - 已完成 `[x]`：`--must-have`、`--ref-image`、`--anti-pattern` CLI 参数解析并注入目标提示词，且 **Gate 1（`intent` 物理停机 + `GATE_BRIEF.md`）已在 `T-00a` / `REQ-031` 落地**。
  - 未完成 `[ ]`：无头浏览器实机截图与 `--ref-image` 并排对比校准视觉（见下方 `T-04` 与 `T-06`）。

---

## Section B · 未完成待开发全量清单（含原子子任务拆分）

### Milestone 0 · 真实项目实战验证与遥测采样（当前正在进行 · 方案 B）

- [ ] **T-00 · 真实项目实测与一线摩擦收集**
  - [ ] **T-00.1** 在 [cutkernel](../../cutkernel) 或新项目中运行 `doctor --fix`、`ui` / `agent-kernel-hud` 与 `run-swarm` 完成 3～5 个真实需求；
  - [ ] **T-00.2** 跑完后执行 `agent-kernel evolve-propose --repo <项目>` 回收 `EVOLUTION_PLAN.md` 与摩擦统计；
  - [ ] **T-00.3** 根据实测暴露出的 Top 瓶颈（例如断网、模型黑盒、视觉偏离或额度消耗）微调下方 `T-01 ~ T-12` 执行顺序。

---

### Milestone 1 · `v0.6a` 核心可靠性与透明化止损（已交付 ✅）

> 已彻底解决 [BUG-012](./BUGLOG.md#bug-012)（断网直接崩断与假心跳）与 [BUG-013](./BUGLOG.md#bug-013)（调用模型型号黑盒），新增 `tests/v06_network_and_model_visibility.rs` 全绿验证。

- [x] **T-01 · 断网错误分类 `NetworkOffline` 与消除假心跳**（[REQ-026](./REQUIREMENTS.md#req-026) / [BUG-012](./BUGLOG.md#bug-012)）
  - [x] **T-01.1** 在 `src/worker.rs` 扩展 `AdapterOutcome::NetworkOffline` 及 JSONL `"event":"network_error"` 解析；
  - [x] **T-01.2** 在 5 个外置适配器捕获 DNS 失败、`ECONNRESET`、`ETIMEDOUT`、`URLError` 等网络错误统一上报 `network_error`（退出码 `3`）；
  - [x] **T-01.3** 将 `codex_adapter.sh` / `agy_adapter.sh` / `gemini_cli_adapter.sh` 盲发心跳改为绑定 `$TMP_OUT` + `$TMP_ERR` 真实 I/O 字节增长；
  - [x] **T-01.4** 在 `src/router.rs` 锁定三条不变量：**断网绝不标黑/冷却槽位、绝不计入 `max_handoffs`、立即结算退还预扣额度**。

- [x] **T-02 · 短断网自动等待探活与 `DirtyWip` 现场保护**（[REQ-026](./REQUIREMENTS.md#req-026)）
  - [x] **T-02.1** 新增 `TaskStage::WaitingNetwork` 及 `--offline-wait-secs` 参数（默认 `900`）；
  - [x] **T-02.2** 收到 `NetworkOffline` 后立刻将 Worktree 改动安全快照至 `refs/agent-kernel/wip/...`；
  - [x] **T-02.3** 实现指数退避探活（`initial_ms` 起翻倍至 `30s` 上限），可响应取消信号；
  - [x] **T-02.4** 网络恢复后固定沿用原 `slot_id` 续跑以保留 Prompt Cache。

- [x] **T-03 · 长断网持久化挂起与 `agent-kernel resume`**（[REQ-026](./REQUIREMENTS.md#req-026)）
  - [x] **T-03.1** 超时落盘 `SuspensionRecord(PauseReason::NetworkOffline)` 并返回 `KernelError::NetworkOffline`；
  - [x] **T-03.2** 新增 `agent-kernel resume --repo <path> --task <task_id>` CLI 命令；
  - [x] **T-03.3** `resume` 读取 SQLite `valid_candidates` 并通过 `filter_incomplete_subtasks` **跳过已完成兄弟切片（0 重复消耗）**；
  - [x] **T-03.4** 补齐断网自愈与超时挂起/`resume` 集成测试并跑通。

- [x] **T-03b · 全链路模型型号与思考档位透明化**（[REQ-030](./REQUIREMENTS.md#req-030) / [BUG-013](./BUGLOG.md#bug-013)）
  - [x] **T-03b.1** 在 `providers.example.toml`、`SlotConfigEntry`、`RoleRoutingPolicy` 与 CLI（`--model` / `--reasoning-effort`）支持显式指定与按角色覆盖；
  - [x] **T-03b.2** 更新 `codex_adapter.sh`（`-m` / `-c model_reasoning_effort`）、`agy_adapter.sh`（`--model` / `--effort`）及 Gemini/OpenAI 适配器；
  - [x] **T-03b.3** 在 `agent-kernel detect` / `doctor` 增加 `agy models` 与 `~/.codex/config.toml` 默认模型探测展示；
  - [x] **T-03b.4** 通过 `ResolvedModelInfo` 打通 `LiveSubtaskState`、`agent-kernel watch`、Mission Control 泳道、`HANDOFF.md`、`AUDIT_REPORT.md` 与 `flight-*.json`。

---

### Milestone 2 · `v0.6b` 防盲跑与省额度核心防线（P0 · 方案 A 核心）

> 彻底解决 [BUG-011](./BUGLOG.md#bug-011)（7 轮 0.95 分但画面完全跑偏）与 [BUG-010](./BUGLOG.md#bug-010)（后期微观细节反复重跑烧光周额度）。

- [ ] **T-04 · `Visual Reality Critic` 无头真机视觉验收与防自嗨封顶**（[REQ-021](./REQUIREMENTS.md#req-021) / [BUG-011](./BUGLOG.md#bug-011)）
  - **涉及文件**：`src/verifier.rs`、`policies/reviewer.md`、`src/swarm_runner.rs`、`tests/`
  - [ ] **T-04.1** 实现本机无头浏览器驱动，独立验收阶段自动加载 `17421` 合成树产物并收集 Console Error / Uncaught Exception；
  - [ ] **T-04.2** 自动截取桌面端（`1440×900`）与窄屏端（`420×844`）真实屏幕截图至 `.agent-kernel/reports/screenshots/`；
  - [ ] **T-04.3** 将实机截图连同 `--ref-image` 并排送入异构多模态视觉审查，核验屏占比、真实素材播放与 Anti-Mock 禁止项；
  - [ ] **T-04.4** 重构 `policies/reviewer.md` 权重为 `50% 产品真实体验与视觉基准 / 30% 端到端主路径 / 20% 内部 Schema`，前 50% 不达标时总分强制锁死 `<= 0.50`，并新增「CSS 假占位必拦截」回归测试。

- [ ] **T-05 · `--contract-first` 前置共享契约锁与 `P0/P1/P2` 边际刹车**（[REQ-014](./REQUIREMENTS.md#req-014) / [REQ-015](./REQUIREMENTS.md#req-015) / [BUG-010](./BUGLOG.md#bug-010)）
  - **涉及文件**：`src/domain.rs`、`src/swarm_runner.rs`、`src/verifier.rs`、`policies/reviewer.md`
  - [ ] **T-05.1** 定义带版本号的 `ContractSnapshot` 持久化对象与前置轻量 `contract-seed` 阶段，多切片并行动手前冻结命名规范、哈希格式、时间模型与 Error Code；
  - [ ] **T-05.2** `SemanticReview` 严格拆分为 `p0_blocking`、`p1_functional`、`p2_polish` 三级清单，并将「必交验收项（must-haves）」与严重度解耦——缺必交功能标为 `部分完成` 而非虚假绿灯；
  - [ ] **T-05.3** 实现边际收敛控制器（Convergence Governor）：`P0 = 0` 且硬测试全绿、得分增幅 `Δscore` 进入收益递减区时自动刹车挂起，询问人类直接签收或追加 1 轮精修；
  - [ ] **T-05.4** 增加单测校验 `P2` 不阻断放行、`P0` 必拦以及边际刹车触发逻辑。

- [ ] **T-06 · 依赖感知渐进锁定门禁 `Gate 0 / Lock 0–3`**（[REQ-020](./REQUIREMENTS.md#req-020) / [REQ-022](./REQUIREMENTS.md#req-022)）
  - **涉及文件**：`src/store/sqlite.rs`、`src/swarm_runner.rs`、`src/main.rs`、`tests/`
  - [ ] **T-06.1** **Lock 0（`IntentLock`）**：开跑前生成半页纸结构化决策卡（目标类型：真运行软件 vs 概念原型、`--ref-image`、`--fixture`、3 条 Anti-Patterns），锁定后不可隐式改义；
  - [ ] **T-06.2** **Lock 1（`VisualLock`）**：有 UI 任务第 1 轮强制停手进行 A/B 极简视觉骨架真机截图微迭代校对；**严格按依赖设闸——等人类签收视觉期间，纯后端接口、媒体解码、测试夹具继续并行不阻塞**；
  - [ ] **T-06.3** **Lock 2（`SkeletonLock`）**：优先交付并实测第 1 条真实端到端可运行垂直切片（真实素材与状态变更，拒绝假播放/假按钮）；
  - [ ] **T-06.4** **Lock 3（防退化棘轮）**：释放全量并发并启用 Visual Regression 基准图对比 + Anti-Mock 门禁；补全 3 个基准测试：无 UI 任务直通、等视觉签收时后端不阻塞、静态假播放截图很像仍被拒绝。

---

### Milestone 3 · `Agent Kernel Studio` 多角色工作台与精准协作（已转向落地 ✅）

> 采纳用户真实使用反馈并吸收 Grok Bot 核心交互精华，已彻底废弃空泛的“运维看板”，实装为 **左选项目与角色 Bot · 中直接对话/传图/@接力 · 右真实活画面预览 & 文档浏览器**（[REQ-027](./REQUIREMENTS.md#req-027)）。

- [x] **T-07 · 独立轻量桌面程序 `Agent Kernel Studio` 落地**（[src/studio.rs](../src/studio.rs)、[src/live_ui.rs](../src/live_ui.rs)、[apps/hud/src/main.rs](../apps/hud/src/main.rs)、[tests/v06_studio_role_bots.rs](../tests/v06_studio_role_bots.rs)）
  - [x] 内置 `调研官 / 架构师 / 设计师 / 工程师 / 验收官` 5 个 Role Bots 与自定义 CRUD（`.agent-kernel/bots.json`），支持绑定账号/模型/思考档位；
  - [x] 支持单聊与群聊 `@角色` 按序接力，背后复用 `FailoverExecutor` 自动跨账号容灾，自动附带参考截图并在写权限回合前留 `checkpoint_sha` 支持一键撤销；
  - [x] `17421` 预览服务安全开放同源 Studio 内嵌与活工作区 HTML/图片直读，`agent-kernel-hud` 启动直接打开 `1280×840` 独立桌面窗并保留托盘驻留。

- [x] **T-08 · 只读行级 `DiffViewer`、`[file:line]` 精准批注与待发纠偏队列**（[REQ-027](./REQUIREMENTS.md#req-027)）
  - **涉及文件**：`src/live_ui.rs`、`src/store/sqlite.rs`、`apps/studio-web/`
  - [x] **T-08.1** 新增只读 `GET /api/diff` 接口，按 `base_sha..HEAD` 返回文件增删行数与 Hunk（严格路径防穿越 + 只读零写权，`v07_phase2_runtime_memory_skills_steer.rs` 已验证）；
  - [x] **T-08.2** 右栏点开改动文件即内联展示 Hunk，点击代码行写批注后自动生成 `[file:path#Lxx] <你的要求>` 送入 Composer / Pending Queue；
  - [x] **T-08.3** 将待发纠偏指令从实时事件流中拆分为独立的 Pending Queue，支持发出前编辑、撤回与 Steer；
  - [x] **T-08.4** 前端强制 `.stream-row` 零入场动画与深浅双色文本对比度校验，保障高吞吐不掉帧。

- [ ] **T-09 · SSE 增量事件流与 Capability 能力协商**（[REQ-028](./REQUIREMENTS.md#req-028)）
  - **涉及文件**：`src/live_ui.rs`
  - [x] **T-09.1** 实现 `GET /api/events/stream`（Server-Sent Events），`events.jsonl` 追加一行即实时增量推送前端并支持断线保活（`v07_phase2_runtime_memory_skills_steer.rs` 已验证）；
  - [ ] **T-09.2** `/api/state` 声明显式 Capability 标签，保持老客户端与 HUD 的前向/后向安全兼容。

---

### Milestone 3.5 · `v0.7-studio` 四层共享上下文架构与 React Studio 重构（方案 1 · 一步步推进）

> 采纳三方对比决策（[openmausbot-synthesis.md](./research/openmausbot-synthesis.md) · [PLAN-001](../.studio/plans/PLAN-001-studio-next-architecture.md) · [NOTICE](../NOTICE)）：坚守 Rust 微内核与 2MB 原生 WebView 壳，按四阶段稳步落地 `Plans / Docs / Designs / Tasks / Skills / Memories` 六大共享上下文及下一代界面。

- [x] **T-15 · Phase 1：六大共享上下文 `.studio/` 规范与互链文档底座**（[REQ-034](./REQUIREMENTS.md#req-034)）
  - [x] 建立 [openmausbot-synthesis.md](./research/openmausbot-synthesis.md) 与根目录 [NOTICE](../NOTICE)（明确 `OpenMausBot` Apache-2.0 合规边界、`enterprise/` 排除及 `tarobird` AGPL 零源码引入）；
  - [x] 建立 `.studio/` 六大支柱完整基线：[plans/PLAN-001](../.studio/plans/PLAN-001-studio-next-architecture.md)、[docs/INDEX & Roster](../.studio/docs/INDEX.md)、[designs/DES-001](../.studio/designs/DES-001-studio-ui-spec.md)、[tasks/BOARD.md](../.studio/tasks/BOARD.md)、[skills/REGISTRY.md](../.studio/skills/REGISTRY.md)、[memories/PROJECT_MEMORY.md & JOURNAL.md](../.studio/memories/PROJECT_MEMORY.md)；
  - [x] 全量链接可达性与零密钥扫描通过。

- [x] **T-16 · Phase 2：Rust 统一 `Assignment` 运行时、`Steer/Queue` 与记忆/技能引擎**（[REQ-034](./REQUIREMENTS.md#req-034) / [REQ-035](./REQUIREMENTS.md#req-035) · [v07_phase2_runtime_memory_skills_steer.rs](../tests/v07_phase2_runtime_memory_skills_steer.rs)）
  - **涉及文件**：`src/runtime.rs`、`src/steer.rs`、`src/memory.rs`、`src/skills_pkg.rs`、`migrations/*/004_v07_studio_runtime.sql`、`src/live_ui.rs`
  - [x] **T-16.1** 落地 `assignments` + `assignment_events` 状态机（`work|consult|notify`、`waiting` 自动唤醒、重启转 `paused`、`MAX_DEPTH = 1` 与 Coordinator 白名单放行）；
  - [x] **T-16.2** 落地 `Steer vs Queue` 三态协议（`Steered|Refused|Indeterminate`）与独立 Pending Queue，不杀进程向运行中回合插话；
  - [x] **T-16.3** 落地项目级 `.studio/memories/` 主题索引召回、`until YYYY-MM-DD` 过期自动隐藏与归档、写入前 `redactSecrets` 脱敏、Prompt 注入围栏与 `JOURNAL.md` 1-Click Undo；
  - [x] **T-16.4** 落地单 `.md` 技能与便携团队包解析，强制 `imports land staged/disabled` 人工启用门禁与脱敏导出（并开放完整 `/api/studio/*` + `/api/diff` + `/api/events/stream` 后端接口）。

- [x] **T-17 · Phase 3：`apps/studio-web` React 19 Studio 与行级 Diff 精调**（[REQ-036](./REQUIREMENTS.md#req-036) / [DES-001](../.studio/designs/DES-001-studio-ui-spec.md)）
  - **涉及文件**：`apps/studio-web/`、`src/live_ui.rs`、`apps/hud/src/main.rs`
  - [x] **T-17.1** 基于 OpenMausBot（Apache-2.0，保留 [NOTICE](../NOTICE) 声明）构建轻量化 React 19 + Vite + Tailwind CSS v4 单文件 UI（零 Node 运行时依赖），整合 `Simple / Advanced` 双模式与极简状态点；
  - [x] **T-17.2** 落地左栏 `Team Room + Coordinators + 6 大 Shared Context`、中栏专用资产编辑器 & 15% `<A2uiCardRenderer />` 动态卡 & `Steer/Queue` 输入区、右栏 `17421` 预览（含参考图并排对照）与只读行级 `DiffViewer`（点击代码行直注入 `[file:line]`）；
  - [x] **T-17.3** 打通 SSE 增量推流、零入场动画与无障碍语义（`dark-mode`/`tabs`/`dialog`），单文件编译嵌入 `agent-kernel` 并在真实 `agent-kernel-hud` 桌面窗与 Chromium 下验证通过。

- [ ] **T-18 · Phase 4：端到端实战验证与可移植团队包生态**（[PLAN-001](../.studio/plans/PLAN-001-studio-next-architecture.md)）
  - [ ] **T-18.1** 在真实项目跑通「`pm` 调研 → `design` 原型参考图对照 → `eng` 多 Worktree 并行编码 → `critic` 异构实机验收」全流程；
  - [ ] **T-18.2** 验证 `.studio/` 单 `.md` 团队/技能包导出至干净仓库一键导入复现（零密钥、零私有记忆泄漏）。

---

### Milestone 4 · `v0.7` 原生探针加固、经验棘轮与移动审批（P1 / P2）

- [ ] **T-10 · Codex JSON-RPC / Antigravity ACP 探针加固与防串号**（[REQ-028](./REQUIREMENTS.md#req-028)）
  - **涉及文件**：`src/quota_sync.rs`、`adapters/codex_adapter.sh`、`adapters/agy_adapter.sh`
  - [ ] **T-10.1** 为额度探针引入切号前后账号作用域签名比对，防止多账号切换瞬间写入脏配额；
  - [ ] **T-10.2** 强制锁定「额度探针超时或取消绝不杀停正在工作的共享 Worker」隔离边界；
  - [ ] **T-10.3** 持久化 Codex `thread_id` 与 Antigravity `conversation_id` 至 checkpoint，为断网/跨轮会话热续接提供凭据。

- [ ] **T-11 · 可插拔 0-Token 确定性验证包 `Executable Verifier Packs`**（[REQ-016](./REQUIREMENTS.md#req-016)）
  - **涉及文件**：`src/verifier.rs`、内置验证器包目录
  - [ ] **T-11.1** 定义验证器插件目录发现机制与标准退出码/JSON 契约；
  - [ ] **T-11.2** 沉淀首批 0-Token 毫秒级检查包（JSON Schema `oneOf(number, integer)` 重叠检测、DOM 根事件冒泡扫描、`Cargo/Node/Python` 静态快检），在调用大模型审查前先做确定性拦截。

- [ ] **T-12 · 轻量 PWA `--bind-lan` 手机扫码审批与只读 DAG 拓扑图**（[REQ-029](./REQUIREMENTS.md#req-029)）
  - **涉及文件**：`src/live_ui.rs`、`src/main.rs`
  - [ ] **T-12.1** 显式启动 `--bind-lan`（仅主动传入才放开 `127.0.0.1`），生成一次性强随机 Bearer Token + 终端二维码供手机浏览器/PWA 扫码接收决策卡与签收 `ak/<task_id>`；
  - [ ] **T-12.2** 控制台增加只读 Swarm/DAG 依赖拓扑视图，直观展示 `investigate → 并行切片 → Combiner → Verifier` 实时连线状态（拒绝做成自由画板）。

---

### Milestone 5 · `v1.0+` 长期开放标准与可验交付证明（远期演进）

- [ ] **T-13 · `WorkspaceProvider` 多模态内容寻址工作区抽象**（[REQ-017](./REQUIREMENTS.md#req-017)）
  - [ ] **T-13.1** 将 Git Worktree 逻辑抽象为通用 `WorkspaceProvider` trait，核心仅依赖 Content Digest + Diff + 证据；
  - [ ] **T-13.2** 扩展支持 `jj`、容器快照、数据库分支以及 CAD/PCB/视频等多模态工程资产。

- [ ] **T-14 · 开放协议 `AKP v1` 与带人类审批签名的 `Proof Bundle`**（[REQ-018](./REQUIREMENTS.md#req-018) / [REQ-019](./REQUIREMENTS.md#req-019)）
  - [ ] **T-14.1** 固化 6 个版本化的厂商无关开放协议对象（`IntentRev`、`ContractSnapshot`、`CandidateRef`、`EvidenceAttestation`、`EffectIntent`、`FlightTrace`）；
  - [ ] **T-14.2** 每次通过门禁的 `ak/<task_id>` 自动打包含原话哈希、基线/候选哈希、独立检查器输出与人类审批签名的不可篡改 `Proof Bundle`。
