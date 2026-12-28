# 模块 07 技术规格书：权限隔离双层记忆与一键开放导出（换得走）

> [K385 变更与验收范围](../traces/V51-K-001.md#k385) · 阶段记录只在本次任务中保留，保留起始证据和近期摘要。跨应用时清除动作历史，用户接管后重新观察。没有把屏幕摘录写入长期经验库。

> **返回总表**：[MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md](../MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md)
> **架构归属**：`ADR-022` `Seam 4 (MemoryStore ↔ MemoryRetriever)`（`crates/memory`）
> **当前核实基线**：`studio-next@7623e9217fc2`（`sprint4-vision-review-ui-v1`）
> **关联历史需求与缺陷**：`REQ-035`, `REQ-046`, `REQ-072`, `REQ-075`, `REQ-081`, `REQ-086`, `REQ-101`, `REQ-119`, `REQ-138`, `BUG-025`, `BUG-109`；`ADR-011`, `ADR-024`
> **关联验收项**：`A07`, `C09`, `T-52`, `T-55`, `T-61`

---

## 1. 当前代码实盘与真实接线状态

| 模块 / 文件 | 代码规模 | 已有契约测试 | 当前运行时接线状态 | 真实缺口 |
|---|---:|---|---|---|
| `crates/memory/src/memory_store.rs` | 453 行 | 2/2 正反例 PASS | 已接入 `studio-server`（`/api/memory/{search,add,unsay}`）与前端记忆栏；**`DEV-FIX-001`** 起跟随当前项目 | ① 检索出的记忆（`hard_vetoes`, `user_rules`, `matched_facts`）**尚未自动按 6 条实证规则注入到真实模型对话请求中**（目前仅能在侧栏查看/增删）；② 尚缺 `OwnerCard`（10 行红线卡）编辑 UI、每仓三态信任切换 UI、跨仓 `trusted` 白名单管理 UI、脱敏删除审计记录查看页；③ 尚缺 `.studio/memory-pages/` `0444` 自动实时只读镜像同步；④ 尚缺薄 `entities / claims / supersedes` 与双时态 `occurred_start / occurred_end` 展示 |
| `crates/memory/src/portable_export.rs` | 155 行 | 2/2 正反例 PASS | 已接入 `/api/memory/export` 与前端一键导出按钮 | 尚缺 **前端离线一键导入并校验（`POST /api/memory/import`）** 与跨两独立项目离线迁移闭环验证（`T-55`） |
| 记忆可视化、召回追踪调试与 Phase 2 语义检索 | **0 行** | 无 | 显式标为 **`Deferred`（Phase 2）** 或 P2 UI | 需先在 Phase 1 跑通真实对话注入与离线评测基线，再以 `<$25` Stage-0 烟测决定是否引入本地 CPU ONNX 向量/重排 |

---

## 2. 分功能详细技术实现方案

### 2.1 `F07-01` Phase 1 权限隔离 SQLite FTS5 + CJK 增量记忆核 {#f07-01}
- **已落地硬不变量（绝不退化）**：
  1. **零全表删建（修复旧 `src/memory.rs:559` 缺陷）**：增量同步 FTS5（含 CJK 二元分词），绝不在每次查询时执行 `DELETE FROM studio_memory_fts`。
  2. **分层确定性检索流水线（`ADR-011`）**：
     `用户规则 & HARD VETO 前置硬排除 → 仓信任三态 (read_write | read_only | deny) + 跨仓 trusted 白名单 + TTL 过期过滤 → SQLite FTS5 + 结构化事实 (entities/claims/supersedes) + <=10 行 OwnerCard → 按需语义检索 (Phase 2 Deferred)`。
  3. **可删正文与脱敏删除审计分离（`A07`, `ADR-011` v2.4）**：`unsay_or_delete()` 物理擦除正文行、FTS5 索引、摘要与缓存，仅在独立 `deletion_audit` 表记录脱敏元数据（`item_id, reason, deleted_at_ms, body_sha256`），保证被删/被撤回/被否决正文 **0% 复活**（即使重建索引或切换模型）。
  4. **写入防毒与脱敏**：全量走 46 规则 + Luhn + 活密钥脱敏 + `PROMPT_INJECTION_FENCE`；Write-Verify-Stamp + 毒项二分定位；拒绝任何来源为 `Hypothesis` 的自动推断覆盖用户明确 `UserRule` / `HardVeto`。

### 2.2 `F07-02` 6 条实证 Coding-Agent 记忆自动注入规则与 `.studio/memory-pages/` `0444` 镜像 {#f07-02}
- **待接线实现（Sprint 5–7，源自 `hindsight` 实证把召回率从 7.5% 提升至 85%）**：
  1. 在 `studio-server` 组装模型请求前，按当前 `workspace_id` 调用 `memory_store.recall()`（尊重用户“关闭个性化/独立视角”开关——关闭后仅保留项目显式硬约束与目标，彻底剥离个人习惯，`REQ-072`）；
  2. 严格遵守 **6 条实证提示规则**：
     - 绝不向模型列出全部记忆页面标题列表（防模型盲猜不调检索，仅告知条数与工具指引）；
     - 绝不注入空占位块；
     - 给出明确触发时机（修 Bug、写测试、建功能、提交前）；
     - 上下文压缩（`source: "compact"`）后自动重置注入态，下轮重新注入硬红线；
     - 动态召回记忆作为合成用户消息段注入（**不改写 system prompt 前缀**），保护 KV-Cache 命中率；
     - 绝不向模型暴露原始 RRF 分数（防误读为低相关度）。
  3. **进程内零守护只读镜像**：每次 `write_item` / `unsay_or_delete` / `supersede` 后，原子更新 `.studio/memory-pages/<kind>/<slug>.md` 与 `index.md` 并设权限 `0444`（只读），供外部官方 CLI 直接用 `rg`/文件读取零延迟访问，无需 FUSE 或后台服务。

### 2.3 `F07-03` 一键开放导出与跨项目离线导入（`export-portable`，三大自由之「换得走」） {#f07-03}
- **核心契约（`REQ-075`, `ADR-024`）**：
  1. 导出包同时面向人与机器可读（`manifest.json` 含全量文件 SHA-256 + `README.md` + 脱敏后的 `Active Decisions` / `Verified Facts` / `MethodPackV1` + 依赖清单 + 适用条件与许可），**默认 0 密钥、0 原始聊天记录、0 绝对本机路径、0 未经授权的私有内容**，镜像文件 `chmod 0444`；
  2. 区分三类独立同意范围：`PrivateLocalBackup` / `CrossPlatformPortable` / `PublicVoluntaryShare`；
  3. **待补齐（Sprint 7）**：新增 `POST /api/memory/import` 与前端导入向导，在断网环境下将项目 1 导出的开放包完整导入项目 2、核验 SHA-256、拒绝未知许可或被篡改包，且未验证方法包默认 `staged` 绝不自动执行。

### 2.4 `F07-04` 记忆地图交互升级与全链路溯源调试 UI（P2） {#f07-04}
- **待开发（Sprint 7 / P2）**：
  1. 在项目中心「记忆」支柱提供 3 视图（列表 / 时间线 / HiDPI Canvas 2D 关系图——替换旧版固定 `<svg viewBox="860 420">`，支持缩放/漫游/视口裁剪/悬停高亮边）；
  2. 提供「召回溯源调试器」（展示命中来源、忽略原因如 TTL 过期/仓信任拒绝/否决排除）与一键「存为 `Hard Veto` / 物理删除 / 独立视角开关」。

### 2.5 `F07-05` Phase 2 语义向量、重排与自动整合（明确 `Deferred`，受门禁约束） {#f07-05}
- **延后硬条件（`ADR-011` v2.4）**：
  - 永久禁止打包 `pg0`、Python+PyTorch、PyTorch MPS（Apple Silicon 20GB 泄漏）与 CC BY-NC-4.0 `jina-mlx`（`ci_gates.py` `F14` 硬拦截）；
  - 仅在 M5 后通过 `<$25` Stage-0 烟测与冻结评测集（`nDCG@k`、`MRR`、Reasoning-First + Trap-First 0 容忍裁判、真实跨机编码约束依从性），**实证净胜 Phase 1 并超过 `k=1` 噪声地板**后，才按需以 Rust `ort` 本地 CPU ONNX（`intfloat/multilingual-e5-small` + `flashrank` 关 mem arena）作为 `Seam 4` 第二适配器接入。

---

## 3. 第三方独立验收标准（可机检 + 黑盒反例）

| 验收项 | 强制通过标准 |
|---|---|
| **`A07`（撤回/否决/防复活）** | 写入记忆 → 执行 `unsay_or_delete` 或 `supersedes` 或 `HARD VETO` → 强制重建索引、重启、换模型后检索：被删/被否决正文召回率 = **`0%`**，FTS 表行数 = `0`，仅独立 `deletion_audit` 留脱敏审计 |
| **仓信任与跨仓隔离（`REQ-072/081`）** | `deny` 仓零读写；`read_only` 仓拒写；跨仓召回仅放行显式 `trusted` 白名单项；开启「独立视角/关闭个性化」后个人偏好 0% 注入而项目硬约束 100% 保留；TTL 过期自动剔除 |
| **`REQ-075`（开放导出与迁移）** | 导出包经离线篡改任一字节 → 导入 100% 拒收；注入含 `AGPL` 方法或活密钥 → 导出 100% 拒发；断网脱钩原模型厂商后导入至项目 2 完整复原决策与方法 |
| **`C09`（原子一致性）** | 并发写入、盘满/崩溃恢复与外部手动编辑后不损坏记忆库、不覆写用户手动修改 |
| **许可与依赖红线（`F14`）** | `Cargo.toml` 及打包产物中 `pg0` / `torch` / `jina-mlx` / `CC-BY-NC` 出现次数 = `0` |


---

## 4. 本模块修改留痕与独立验收记录（同步联动主台账）

> **规划任务入口**：[`DEV-705`](../DEV_EXECUTION_PLAN.md#sprint-7)（`F07-05` 延后门禁见总规划 `§五`） · **全局留痕**：[CHANGE_TRACE_LOG.md](../CHANGE_TRACE_LOG.md) · **缺陷账本**：[BUGLOG.md](../BUGLOG.md)
> **硬规则**：每完成对应 `DEV-NNN` 必须同步修订本文件 `§1` 接线表并追加下表记录，完工仅标 **`🧪 待独立测试验收`**；用户实测发现任何问题立刻翻转为 **`🚫 不可用（用户实测驳回 · 待重梳）`**，建 `REJ-NNN` / `SN-BUG-NNN` 并重新梳理本规格书后再返工。

| Trace ID | 日期 | Git Commit | 关联任务 / 功能 | 本规格书修订摘要 | 验收与状态变迁 |
|---|---|---|---|---|---|
| `TR-003` | `2026-12-24` | `df8be587a32f` | `F07-01..05` | 211 份文档全量审计落账，暴露 6 规则自动注入、镜像与离线导入缺口 | `F07-01` 内核就绪；`F07-02/03` `🟡`；`F07-04` `❌`；`F07-05` `⏸️` |
| `TR-004` | `2026-12-24` | 本轮规划提交 | `DEV-705` | 将 `F07-01` 改标为 `🧪 待独立测试验收`，绑定对话注入/0444镜像/离线导入/记忆地图至 Sprint 7 | `0✅ / 1🧪 / 2🟡 / 1❌ / 0🚫 / 1⏸️` |
| `TR-016` | `2026-12-24` | `87dd6282fc77` | `DEV-FIX-001`（`F07-01` / `SN-BUG-010`） | 记忆读写跟随当前项目；同名文件夹使用不同的仓库标识；新加入项目默认 `ReadWrite` 信任。已知缺口：`unsay` 只按条目 ID 删除，未见项目归属校验，留给 `DEV-705` | `F07-01` 保持 **`🧪 待独立测试验收`** |
| `TR-020` | `2026-12-25` | `ff8ca5f` | `DEV-705` | 对话前自动注入、`0444` 镜像、离线导入、记忆面板均已接线。已知缺口：中文按整段分词；导入只核对摘要，不能证明来源；关系图未测 6,000 边 | `0✅ / 4🧪 / 0🟡 / 0❌ / 0🚫 / 1⏸️` |
| `TR-026` | `2026-12-25` | `3c5339f` | `F07-01` 中文二元分词 | 中日韩文字按单字和相邻两字建索引；旧索引在打开时一次性重建，已删除的条目不会恢复。已知问题：可能误命中，例如“京都”命中“北京都市” | `F07-01` 保持 `🧪` |
| `TR-050` | `2026-12-25` | `6e4ac2c`、`fde4f1f` | `SN-BUG-046`、`SN-BUG-047`（`F07-01`、`F07-02`、`C09`） | 物理删除后各处不留原文；镜像同步中断不丢手改文件；补上并发、写满、崩溃的证据。取舍：清不掉硬盘旧块、系统快照、时间机器、已导出的包和聊天里的同一句话 | 状态不变 |
