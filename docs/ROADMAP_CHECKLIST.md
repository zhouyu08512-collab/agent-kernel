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
| **已交付基线 (`v0.1 → v0.6.0-alpha`)** | 下方 **Section A** 全量项（含 **`Milestone 0.5`**） | 微内核调度、物理硬闸门、`consume_control_commands` 实时控盘、Diff 48KiB 防爆、残枝自动清理与双端控制台 | **`[x]` 已完成（30/30 测试全绿）** |
| **方案 B（当前正在执行）** | **Milestone 0 (`T-00`)** | 在 `cutkernel` 等真实项目跑真实需求并用 `evolve-propose` 收集实测数据（已清理残枝并导出 `ak/task-bdae027c` 文档） | **`[~]` 进行中** |
| **方案 A（最推荐主线）** | **Milestone 1–2 + 3(`T-07`) (`T-01 ~ T-07`)** | 断网自愈 & 模型透明 + 无头真机视觉验收 + 契约锁 & 边际刹车 + 4 类 A2UI 决策收件箱卡 | **`[ ]` 待真实实测后启动** |
| **方案 C（交互手感优先）** | **Milestone 3 (`T-07 ~ T-09`)** | 三栏轻工作台（左状态墙 / 中决策流 / 右 `Workspace Rail`）+ 行级 Diff 批注 + SSE 增量流 | **`[ ]` 可按需提前执行** |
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

### Milestone 1 · `v0.6a` 核心可靠性与透明化止损（P0 · 方案 A 首站）

> 修复本轮实测与审计发现的两大底座盲区：**断网直接崩断 ([BUG-012](./BUGLOG.md#bug-012))** 与 **调用模型型号黑盒 ([BUG-013](./BUGLOG.md#bug-013))**。

- [ ] **T-01 · 断网错误分类 `NetworkOffline` 与消除假心跳**（[REQ-026](./REQUIREMENTS.md#req-026) / [BUG-012](./BUGLOG.md#bug-012)）
  - **涉及文件**：`src/worker.rs`、`src/router.rs`、`adapters/*.sh`、`adapters/*.py`
  - [ ] **T-01.1** 在 `src/worker.rs` 扩展 `AdapterOutcome::NetworkOffline { message, usage, raw_log_path }` 及 JSONL `"event":"network_error"` 解析；
  - [ ] **T-01.2** 在 5 个外置适配器捕获 DNS 失败、`ECONNRESET`、`ETIMEDOUT`、TLS handshake 失败、`stream disconnected`，统一上报 `network_error`；
  - [ ] **T-01.3** 修复 `codex_adapter.sh` / `agy_adapter.sh` 每 15s 盲发假心跳循环，改为绑定子进程 stdout/stderr 真实 I/O 活跃时间（避免半开连接永久续命 Watchdog）；
  - [ ] **T-01.4** 在 `src/router.rs` 锁定三条不变量：**断网绝不标黑/冷却槽位、绝不计入 `max_handoffs`、立即结算退还当前预扣额度**，并补全单元测试。

- [ ] **T-02 · 短断网自动等待探活与 `DirtyWip` 现场保护**（[REQ-026](./REQUIREMENTS.md#req-026)）
  - **涉及文件**：`src/domain.rs`、`src/router.rs`、`src/live_ui.rs`
  - [ ] **T-02.1** 在 `src/domain.rs` 增加 `TaskStage::WaitingNetwork` 及 CLI 参数 `--offline-wait-secs`（默认例如 `900`）；
  - [ ] **T-02.2** 收到 `NetworkOffline` 后立刻将受影响 Worktree 未提交改动安全快照至 `refs/agent-kernel/wip/...`；
  - [ ] **T-02.3** 实现 `5s → 10s → 30s` 指数退避零 Token 轻量网络探活循环，同步推送状态至 Mission Control 与 `agent-kernel-hud` 提示「离线等待重连 · 进度已保存」；
  - [ ] **T-02.4** 网络恢复后优先沿用原 `slot_id` 带着已有 `wip_sha` 自动续跑，保住服务端 Prompt Cache。

- [ ] **T-03 · 长断网 / 休眠持久化挂起与 `agent-kernel resume`**（[REQ-026](./REQUIREMENTS.md#req-026)）
  - **涉及文件**：`src/store/sqlite.rs`、`src/swarm_runner.rs`、`src/main.rs`、`tests/`
  - [ ] **T-03.1** 超出 `--offline-wait-secs` 后落盘 `SuspensionRecord(PauseReason::NetworkOffline)` 并发送原生系统通知后安全退出；
  - [ ] **T-03.2** 新增 CLI 命令 `agent-kernel resume --repo <path> --task <task_id>`（并与控制台「继续 / Resume」按钮联动）；
  - [ ] **T-03.3** `resume` 从 SQLite 读取已有 `CandidateArtifact`，**跳过已完成兄弟切片（0 重复消耗）**，仅为未完成切片注入 `base_sha + wip_sha` 双视图以防半成品毒代码污染，再衔接 `Combiner → Verifier → SemanticReview`；
  - [ ] **T-03.4** 编写 3 切片并发中途断网故障注入集成测试并跑通验证。

- [ ] **T-03b · 全链路模型型号与思考档位透明化**（[REQ-030](./REQUIREMENTS.md#req-030) / [BUG-013](./BUGLOG.md#bug-013)）
  - **涉及文件**：`providers.example.toml`、`src/setup.rs`、`src/quota.rs`、`src/router.rs`、`src/worker.rs`、`adapters/codex_adapter.sh`、`adapters/agy_adapter.sh`、`src/live_ui.rs`、`src/telemetry.rs`、`src/scaffold.rs`
  - [ ] **T-03b.1** 在 `providers.toml` `[[slots]]`、[roles.*] 与 `run-live`/`run-swarm` CLI 增加可选 `model` 与 `reasoning_effort`；
  - [ ] **T-03b.2** 更新 `codex_adapter.sh` 透传 `-m <model>` 与 `-c model_reasoning_effort=<effort>`；更新 `agy_adapter.sh` 透传 `--model <model>` 与 `--effort <level>`；
  - [ ] **T-03b.3** 在 `detect` / `doctor` 增加 `agy models` 与 Codex 默认模型探测展示；
  - [ ] **T-03b.4** 适配器回传 `requested_model`、`actual_model` 与 `reasoning_effort`，强制显示在 Mission Control（`Agent` / `会话` 页）、终端 `watch`、`HANDOFF.md`、`AUDIT_REPORT.md` 与 `flight-*.json`。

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

### Milestone 3 · `v0.6c` 「静默执行 + 10 秒决策收件箱」与精准行级纠偏（P0 / P1 · 方案 A+C 融合）

> 明确**不做** 12 窗口聊天室（[tarobird-deep-dive.md](./research/tarobird-deep-dive.md) 反模式规避），而是在 Apple HIG + Google A2UI v1.0 上实施「平时静默，只在 4 类高价值时刻由人 10 秒拍板」。

- [ ] **T-07 · 10 秒决策收件箱（Decision Inbox）与 4 类标准 A2UI 决策卡**（[REQ-027](./REQUIREMENTS.md#req-027)）
  - **涉及文件**：`src/live_ui.rs`、`apps/hud/src/main.rs`
  - [ ] **T-07.1 · 平时静默态**：正常自治推进时不弹扰人窗口、不刷聊天气泡，菜单栏 HUD 与顶条只保留单行精简状态（例如 `AK · 3 切片运行中 · 74%`）；
  - [ ] **T-07.2 · A2UI 方向校准卡（Gate 0 Card）**：第 1 轮出图后在收件箱置顶左右并排呈现「你的 `--ref-image` vs 无头浏览器实机截图」，提供 `方向对，放行全速并行` 与单句纠偏输入；
  - [ ] **T-07.3 · A2UI 歧义拍板卡（Ambiguity Card）**：遇到影响结果且仓库无法判定的歧义时，仅展示两个可观察对比样例 `A / B` 一键选择；
  - [ ] **T-07.4 · A2UI 熔断告警卡（Breaker Card）**：仅当触发 `max_handoffs`、真实额度耗尽、防作弊拦截或断网超时时出现，只提供 2 个一键处置动作；
  - [ ] **T-07.5 · A2UI 证据签收卡（Proof Card）**：列出「必交清单逐项实测绿灯状态 + 实机截图/运行日志 + 变更行数 + 一键查看关键 Diff + 签收合入 `main` / 退回修改」；
  - [ ] **T-07.6 · 三栏轻量信息架构升级**：左栏跨项目状态分组墙（运行中 / 待拍板 / 已交付，点选即切仓库）+ 中栏决策收件箱与事件时间线 + 右栏常驻 `Workspace Rail`（5h/Weekly 余量 + 本轮改动文件与 `+N / -M` 统计）。

- [ ] **T-08 · 只读行级 `DiffViewer`、`[file:line]` 精准批注与待发纠偏队列**（[REQ-027](./REQUIREMENTS.md#req-027)）
  - **涉及文件**：`src/live_ui.rs`、`src/store/sqlite.rs`
  - [ ] **T-08.1** 新增只读 `GET /api/diff` 接口，按 `base_sha..delivery_sha` 返回文件增删行数与 Hunk（严格路径防穿越 + 只读零写权）；
  - [ ] **T-08.2** 右栏点开改动文件即内联展示 Hunk，点击代码行写批注后自动生成 `[file:path#Lxx-Lyy] <你的要求>` 送入 `POST /api/control` (`inject_note`)；
  - [ ] **T-08.3** 将待发纠偏指令从实时事件流中拆分为独立的待发队列，支持发出前编辑与撤回；
  - [ ] **T-08.4** 前端强制「流式事件行零入场动画」与深浅双色文本对比度校验，保障高吞吐不掉帧。

- [ ] **T-09 · SSE 增量事件流与 Capability 能力协商**（[REQ-028](./REQUIREMENTS.md#req-028)）
  - **涉及文件**：`src/live_ui.rs`
  - [ ] **T-09.1** 实现 `GET /api/events/stream`（Server-Sent Events），`events.jsonl` 追加一行即实时增量推送前端（替代 2.5s 全量轮询）并保留断线重连兜底；
  - [ ] **T-09.2** `/api/state` 声明显式 Capability 标签，保持老客户端与 HUD 的前向/后向安全兼容。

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
