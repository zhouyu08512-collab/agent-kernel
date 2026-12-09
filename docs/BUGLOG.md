# `agent-kernel` 故障与经验台账（Bug & Incident Ledger）

> 本台账专门沉淀本系统在真实环境与社区反馈中遇到的实际 Bug、根因、实测证据与永久防复发措施。凡已标为 `Fixed` 的条目，必须配有自动化验证或契约约束防止回归。

---

## 一、待解决缺陷（Open — 纳入 v0.5 优先修复）

### BUG-004：`codex-local` / `antigravity-local` 本地估算额度与官方真实剩余额度严重失真（缺重置时间与周限额）
- **状态**：`Open` → **计划于 v0.5a 彻底修复（最高优先级）**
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
- **状态**：`Open` → **计划于 v0.5a 修复（REQ-010）**
- **发现时间**：2026-12-09
- **根因分析**：`run_live_multi_platform` 与 `run_swarm_live` 启动时采用 `if store.get_slot(&slot.slot_id).await.is_err() { store.upsert_slot(slot).await?; }`，只要 DB 里已有槽位记录，用户后续调大配额或修改 `max_concurrency`、`adapter_args` 均不会生效。
- **永久解决方案**：实现配额与配置参数的热同步更新（更新配额上限、并发数、适配器参数与能力标签），同时严格保留实测窗口用量与真实水位状态；并在飞行黑匣子中记录 `CONFIG_DB_DRIFT`。

---

### BUG-006：`SemanticReview` 拒绝或门禁失败时直接退出码 1，未自动保存 `HANDOFF.md` / `AUDIT_REPORT.md` 与 `ak/<task_id>-wip` 分支
- **状态**：`Open` → **计划于 v0.5a 修复（REQ-011）**
- **发现时间**：2026-12-09（`task-c3de12f9` 实测发现）
- **根因分析**：`run_swarm_live` 与 `run_live_multi_platform` 在 `anyhow::ensure!(gate.passed, ...)` 处直接提前返回错误，导致后续导出报告与打分支代码未执行，大量高质量中间产出停留在 `.agent-kernel/worktrees/*-combine/` 中。
- **永久解决方案**：门禁失败前强制保存隔离分支 `ak/<task_id>-wip`、导出 `HANDOFF.md` + `AUDIT_REPORT.md` + `flight-<task_id>.json`，再按结果决定进入有界修复轮或返回非零状态。

---

### BUG-007：多切片长任务执行期间过程不透明，宿主 UI 仅显示 `Working` 导致无法区分正常思考、排队背压还是技术故障
- **状态**：`Open` → **计划于 v0.5a 修复（REQ-009）**
- **发现时间**：2026-12-09（实战多轮运行反馈）
- **永久解决方案**：引入结构化实时事件流 `live/<task_id>.events.jsonl`、终端看板 `agent-kernel watch`、内嵌本地 Web 控制台 `agent-kernel ui`，以及 `pause` / `inject-note` / `accept-current` 协同控制命令。

---

### BUG-008：`t=0` 多切片并发未先冻结跨切片共享契约，易造成 Schema / 命名 / 哈希标准漂移
- **状态**：`Open` → **计划于 v0.5b / v0.6 修复（REQ-011 / REQ-015）**
- **发现时间**：2026-12-09（`task-c3de12f9` 实测：`ir-schema` 使用 `blake3` + `snake_case` + `{num, den}`，`agent-abi` 使用 `sha256` + `camelCase` + 字符串时间，导致首轮被异构 `SemanticReview` 打回，并多耗费数轮对齐修复）
- **永久解决方案**：增加 `--contract-first` 模式与共享契约黑板，先跑轻量 `contract-seed` 冻结共享命名与边界契约，再释放并行切片；并将此类跨切片不兼容统一记入摩擦码 `CROSS_SLICE_SCHEMA_DRIFT`。

---

### BUG-009：迭代过程只显示抽象评分（如 `0.48 → 0.72 → 0.80`），缺乏人类可读产物摘要与前端/设计稿即时预览
- **状态**：`Open` → **计划于 v0.5a 修复（高优先级，REQ-013）**
- **发现时间**：2026-12-09（真实多轮实战反馈）
- **实测证据**：连续运行 5 轮已产出 3,261 行 `design/prototype/index.html` 与多份架构/UX 设计稿，但用户全程只能看见分数推进，既不知道每轮具体改变了什么，也无法点击打开当前前端原型或设计图预览，存在极高的“方向跑偏盲跑”风险。
- **永久解决方案（REQ-013）**：每轮自动生成人类可读的「本轮增量摘要（Round Digest）」，并在检测到合成树含 HTML/前端原型/图片/设计文档时由 `agent-kernel ui` 自动提供本地静态预览路由与直达链接，让用户在第 1 轮即可直接上手预览并决定是否纠偏或签收。

---

### BUG-010：缺少 P0/P1/P2 严重度分级与边际收敛刹车，导致后期为少数微观建议反复自动重跑整轮 Swarm 烧穿周限额
- **状态**：`Open` → **计划于 v0.5a 修复（高优先级，REQ-014）**
- **发现时间**：2026-12-09（实战第 3→4→5→6 轮收口过程实测，Codex 周限额被压至仅剩 `7%`）
- **根因分析**：现行 `SemanticReview` 只有布尔放行判断，缺少严重度分级与边际收益判断，模型会在核心架构与测试早已绿灯后，继续为少数边界建议或风格修辞自动发起整轮重跑。
- **永久解决方案（REQ-014）**：实施 `P0 / P1 / P2` 分级（`P2` 默认不阻断放行）与收敛控制器，在 `P0 = 0` 且进入边际收益递减区时自动停手并请求人类拍板。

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
