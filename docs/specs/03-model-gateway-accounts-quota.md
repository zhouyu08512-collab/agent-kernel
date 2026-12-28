# 模块 03 技术规格书：统一模型网关、多账号隔离槽、真实回执与异步额度体系

> [K385 变更与验收范围](../traces/V51-K-001.md#k385) · 桌面模型选择、模型回执和推理档位分别核对。跨应用的有图轮次使用与动作结构一致的当前应用绑定。没有新增账号或模型切换。

> **返回总表**：[MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md](../MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md)
> **架构归属**：`ADR-022` `Seam 1 (ModelRuntime)` + 浪潮层多厂商适配 + 冰川层深模块 4（`EgressClient`）
> **当前核实基线**：`studio-next@7623e9217fc2`（`sprint4-vision-review-ui-v1`）
> **关联历史需求与缺陷**：`REQ-004`, `REQ-007`, `REQ-030`, `REQ-038`, `REQ-042`, `REQ-053`, `REQ-054`, `REQ-087..089`, `REQ-140`, `REQ-157..160`, `REQ-170`, `REQ-172`, `REQ-176..177`, `REQ-182..184`, `REQ-199`, `REQ-208`, `REQ-217..220`, `REQ-222`, `REQ-225`, `BUG-023`, `BUG-053`, `BUG-084`, `BUG-098`, `BUG-108`, `BUG-115`, `BUG-121`, `BUG-126..132`, `BUG-141`；`ADR-002`, `ADR-015`, `ADR-019`
> **关联验收项**：`VOICE-05`, `A10.2(Tier 2)`, `H10`, `R08`, `B01`, `B03`, `C01`, `C05`

---

## 1. 当前代码实盘与真实接线状态

| 模块 / 文件 | 代码规模 | 已有契约测试 | 当前运行时接线状态 | 真实缺口 |
|---|---:|---|---|---|
| `crates/gateway/src/model_gateway.rs` | ~510 行 | `gateway_and_session_contract.rs`（3/3 正反例含 `C01`/`C05`/`B03`/`H10`/Overlay）+ `studio_runtime_contract.rs`（2/2 正反例含重启持久化） | **已接线（`DEV-601`）**：`studio-server` 经 `ModelGateway<Arc<PersistentStdioModelAdapter>>` 的 `prepare_dispatch` / `finalize_verified_turn` 调度（流式 I/O 期间不持网关锁）；强制三档 `BillingPolicy`（默认 `subscription_only` 持久化在 `kernel_meta`）、`EgressClient` 与 `<=30` 行 `ab_tested` `ModelOverlay`；升级轮次级三字段 `TurnReceipt`、`C01` 终态污染铁律与 `C05` 用量守恒（失败保留 `known_usage`）；新增 `GET/POST /api/gateway/policy` 与 `POST /api/gateway/verify-receipt`；前端设置对话框新增全局费用策略选择并诚实展示「模型未确认」 | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |
| `crates/gateway/src/live_adapters.rs` | 1,201 行 | `live_adapters_contract.rs`（3/3 正反例，含 Codex `thread/resume` / 75% `thread/compact/start` / `turn/start` EOF 零重放计数==1、通用 ACP `agy`/`gemini` `session/load`、Claude `stream-json` Fail-Closed `control_request` 拒批与 `rate_limit_event`） | **已接线（`DEV-602` + `DEV-603`）**：`studio-server` 接入 `codex_app_server` / `antigravity_acp` / `gemini_cli` / `claude_stream_json` 持久流式适配器，支持 `extra_env` 注入隔离槽环境，经 `threads.upstream_session_json` 持久化跨重启续接 ID，未安装 CLI 或上游报错均诚实反馈零静默降级 | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |
| `crates/gateway/src/custom_api_adapter.rs` | 534 行 | `custom_api_adapter_contract.rs`（2/2 正反例：真实回环 HTTP SSE 三方言 + 同帧 `model`+`delta` 解析 + `0600` Key；`SubscriptionOnly`/非白名单主机/`0644`/软链/userinfo 伪造/主机不匹配/Key 换行拒收）+ `studio_runtime_contract.rs`（2/2 正反例） | **已接线（`DEV-602`）**：支持 `openai_compat` / `anthropic` / `gemini_api` 流式 SSE（`/usr/bin/curl --no-buffer -K -` 零 Key 入 argv/ps/env），`0700/0600` 独立 `api_key` 文件，前置 `validate_endpoint_matches_host` 与 SQLite `egress_receipts`；新增 `GET/POST /api/gateway/custom-api`（GET 与 SQLite 均脱敏）与前端 `#provider-select` 选项 | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |
| `crates/gateway/src/quota_and_attribution.rs` | 787 行 | `gateway_and_session_contract.rs`（4/4 正反例：单飞合并/180s TTL/600s 退避/3 信号隔离/3 级父子层级/`REQ-054`/三明治漂移/跨号/旧时间戳/`StrictWait`）+ `studio_runtime_contract.rs`（2/2 正反例） | **已接线（`DEV-604`）**：`studio-server` 接 `AsyncQuotaRegistry`、`GET /api/quota`、`POST /api/quota/{ingest,refresh}`、`POST /api/gateway/attribute-failure`，启动水化 `ordinary_chat_usage` 并绑定槽位稳定指纹（不含轮转 Token）；显式耗尽槽位返回 `429 strict_wait_quota_exhausted`（零静默切号/切模型）；普通对话无工程预算上限、工程任务严守 `RootTaskBudget`；前端设置页展示 3 级 `<progress>` 额度树与异步单飞刷新 | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |
| `crates/gateway/src/account_vault.rs` | 1,207 行 | `account_vault_contract.rs`（2/2 正反例：洁净首启 0 账号 0 CLI 调用、Codex `0600` `file` 存储、AGY macOS 独立 `slot.keychain-db` 建库/锁后解锁/隔离写入零污染宿主钥匙串、`agy login` 参数校验、Claude/CustomApi 隔离、mock `model/list` 与 ACP `session/new` 过滤 `persistent`、坏槽位/重复/非白名单/伪造 URL/`persistent`/无人值守 `max` 拒收）+ `studio_runtime_contract.rs`（2/2 正反例） | **已接线（`DEV-603` + `SN-BUG-005`）**：实现多账号隔离仓、`GET/POST/DELETE /api/accounts`、`POST /api/accounts/{slot_id}/{login,refresh-models}`、macOS 每槽独立 `slot.keychain-db`（消除 `"找不到用于储存 'antigravity-unified' 的钥匙串"` 弹窗）、左置 3 级选型器与设置页账号管理表单；**已全量移除 `studio_runtime.rs` 中全部 `ReasoningEffort::Low` 硬编码**（`grep` 确认 `0` 处残留），强制拒绝 `persistent` 与无人值守 `max` | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |

---

## 2. 分功能详细技术实现方案

### 2.1 `F03-01` 统一 `ModelRuntime` 网关、三档费用策略与协议合规红线 {#f03-01}
- **官方协议红线（零容忍，CI `E3` 硬拦截）**：
  - 严格分场景核对官方授权条件，不虚夸「绝对零封号」；
  - 永久严禁读取/劫持 `~/.codex/auth.json`、`~/.claude/.credentials.json`、Cursor `state.vscdb`、macOS Keychain `Safe Storage`、Chrome DPAPI，严禁调用未公开私有配额端点（`wham/usage`、`api/oauth/usage`、`cloudcode-pa`、本地 `lsof` Connect-RPC），严禁伪造第一方 `User-Agent`/`Originator` 或注入非白名单 `*_BASE_URL`。
- **三档全局费用策略（`BillingPolicy`）**：
  1. `SubscriptionOnly`（默认）：仅走厂商官方订阅通道，任何需额外计费的付费 API 直接阻断；
  2. `AllowFreeCredits`：仅在可确认无额外扣费条件下使用官方赠额；
  3. `AllowPaidApi`：仅在用户显式勾选开启并绑定预算上限后放行，绝不静默切换。
- **接线任务（Sprint 6）**：让 `studio-server` 全部聊天/语音/多角色请求统一经由 `ModelGateway` 调度，前置执行 `BillingPolicy` 检查、`EgressClient::record_before_send()` 与 `ModelOverlay` 校验。

### 2.2 `F03-02` 全厂商官方协议持久流式适配器矩阵 {#f03-02}
1. **`Codex App Server` 升级（已具基础，补齐持久与压缩）**：
   - 按 `(executable, CODEX_HOME, mcp_attached)` 单账号单进程复用，多路复用项目/线程/角色；
   - 线程持久化映射入 `KernelStore` SQLite（`ephemeral: false`），软件重启后优先 `thread/resume`，75% 上下文后台触发 `thread/compact/start`；
   - 一旦 `turn/start` 发出后断连/超时，**绝不自动重发或静默回退 CLI**；解析 `account/rateLimits/updated` 通知喂入异步额度账本。
2. **`Antigravity ACP` 升级（已具基础，补齐多账号与取消）**：
   - 官方 `agy acp` 单账号单进程复用；默认槽保留宿主 `$HOME`，隔离槽注入独立 `HOME` + `AGY_PROFILE`；实现 `session/load`、`session/set_model`（绝不静默换模型）与 `session/cancel`。
3. **`Claude Code CLI` 双向流式适配器（Sprint 6 新增，淘汰冷启动 shell）**：
   - 官方 `claude -p --input-format stream-json --output-format stream-json --permission-prompt-tool stdio`；支持进程复用、逐工具 HITL 交互审批、回合中打断/插话及官方 `rate_limit_event` 额度信号；隔离 `CLAUDE_CONFIG_DIR`。
4. **`Gemini CLI` & 通用声明式 ACP 驱动（Sprint 6 新增）**：
   - 将 `agy acp` 抽象为通用 ACP 底座，声明式接入 `gemini` CLI 与未来任何符合 ACP v1 的官方 Agent。
5. **官方流式 REST / 独立隔离 `custom_api` 适配器（Sprint 6 新增）**：
   - 支持显式配置 `openai_compat` / `anthropic` / `gemini_api` 流式 SSE（`text_delta` 首句即喂 Serena TTS），API Key 独立落盘 `<profile_dir>/api_key`（`chmod 0600`），绝不写入明文配置表或混入订阅通道，且严格受 `BillingPolicy::AllowPaidApi` 与 `EgressClient` 管控。

### 2.3 `F03-03` 图形化多账号隔离槽、一键官方登录与真实 `model/list` + 思考深度透传 {#f03-03}
- **多账号隔离仓（`crates/gateway/src/account_vault.rs`）**：
  - 3 端严格目录隔离：Codex（`CODEX_HOME` + 根表 `cli_auth_credentials_store = "file"` `0700/0600`，锁定 `BUG-053`）、Antigravity（独立 `HOME` + `AGY_PROFILE` + `GIT_CONFIG_GLOBAL`）、Claude（`CLAUDE_CONFIG_DIR`）、Custom API（独立 `api_key` `0600`）；
  - 首次洁净启动 **0 示例账号**（锁定 `REQ-150`/`BUG-121`），**被动启动/刷新/打开设置页触发 0 次外部厂商 CLI 调用**（`REQ-140`）；仅在用户主动点击登录/刷新时触发。
  - 提供 HTTP API：`GET/POST/DELETE /api/accounts`、`POST /api/accounts/:id/login`（官方浏览器/设备码/终端 3 模）、`POST /api/accounts/:id/refresh-models`（调用官方 `model/list` 发现同源模型与真实支持的思考档位）。
- **思考深度全链路透传（修复硬编码缺陷）**：
  - 删除 `studio_runtime.rs:768` 硬编码的 `ReasoningEffort::Low`；
  - `ChatSendBody` 与前端左置 3 级选型器（账号 → 模型 → 思考深度 `low | medium | high | max`）完整透传用户选择；无人值守后台工作者严格封顶 `high`，**永久禁止无人值守 `persistent` 思考深度**（防 24h 无上限扣费失控）。

### 2.4 `F03-04` 协议能力感知的轮次级真实回执核验与终态守恒 {#f03-04}
- **严格核验规则（`REQ-157`, `REQ-170`, `REQ-172`, `REQ-183`, `REQ-208`, `REQ-225`, `BUG-132`, `BUG-141`, `C01`, `B03`）**：
  1. 区分三个字段：**用户锁定模型** / **本轮请求模型** / **本轮上游实证回执模型**（思考深度同理）；
  2. 按适配器协议声明支持字段（API 通道全必填；订阅 CLI 通道允许协议不吐出字段留 `None` 并诚实显示 **「模型未确认」**，绝不用槽位名或请求参数回填）；
  3. 只要上游返回字段与锁定值矛盾、空字符串或 init/answer 帧自相矛盾，立即硬拦截（`mismatch_blocked`）；
  4. **终态污染铁律（`C01`）**：同轮内只要出现任何 `turn.rejected` / `turn.aborted` / 异常错误帧，即使后续再收到 `turn.completed` 也**永久判失败**；严格校验用量守恒（`cache <= input`、`reasoning <= output`、流内累加与终态汇总不得矛盾），失败/中止回合仍保留已产生的可计量成本。

### 2.5 `F03-05` 异步防串号额度账本、`REQ-054` 失败归因与无限普通会话 {#f03-05}
- **异步单飞额度（`REQ-007`, `REQ-038`, `REQ-218`, `BUG-127`）**：
  - 将 `quota_and_attribution.rs` 接入 `studio-server` 后台单飞调度（健康 180s TTL / 失败或未登录 600s 退避，对话同步热路径 0ms 阻塞）；
  - 3 信号隔离（推流事件 + 官方 CLI 显式刷新 + 本地保守估计）+ 身份指纹三明治核验（排除轮转 `access_token` 防串号），前端以 3 级父子层级展示 Antigravity 双池（`Gemini Models` / `Claude & GPT`）与 Codex 5h/Weekly 窗口；
  - 显式指定账号不可用/耗尽时执行 `StrictWait` 并清晰说明原因，**严禁静默切号或切模型**（`B01`, `REQ-160`）。
- **`REQ-054` 失败归因与锁版 Overlay（`ADR-019`）**：
  - 明确区分 `NetworkOffline` / 缺依赖 / 上游限流 / 推理能力不足（断网与缺依赖永不提档、不耗 `max_handoffs`）；
  - 自动弹性升级旗舰**默认关闭**，仅用户显式开启预算弹性开关后按可归因连续失败才建议/触发；
  - 从属式 Model Overlay 锁定精确模型版本 ID、`≤ 30` 行、经 A/B 实测有效才启用。
- **普通对话不限轮数（`REQ-217`, `BUG-126`）**：普通闲聊/问答不继承工程任务 Token 硬上限，保留真实成本统计；工程任务严格受 `RootTaskBudget` 约束。

---

## 3. 第三方独立验收标准（可机检 + 真机黑盒）

| 验收项 | 强制通过标准 |
|---|---|
| **`VOICE-05` / `B01` / `B03`** | 显式选择账号+模型+思考深度后，子进程参数、真实回执与 UI 展示三方一致；缺回执字段显示「待确认/模型未确认」绝不回填；指定槽位不可用时暂停报错，静默换槽/换模型次数 = `0` |
| **`C01` / `C05`** | 同轮先收 `turn.rejected`/`aborted` 再收 `turn.completed` 必判失败；流内 `55+44` 后终态报 `5+4` 必拒收并保留已知成本；超预算拦截零派发 |
| **`REQ-140` / `BUG-121`** | 洁净空配置启动后默认 0 账号，打开窗口、重连与查看设置页外部厂商 CLI 被动调用次数 = `0` |
| **`H10` / `A10.2(Tier 2)`** | `SubscriptionOnly` 策略下 100% 拦截付费 API 与未列白名单主机；所有外发在 `egress_receipts` 留链且零凭据/Keychain/`auth.json` 刮取 |
| **`REQ-218/219`（实机）** | 异步额度刷新对普通对话同步阻塞 = `0ms`；热聊连续对话与重启后 `thread/resume` 续接上下文成功（如记住锚点词），且发后断连零重复派发 |


---

## 4. 本模块修改留痕与独立验收记录（同步联动主台账）

> **规划任务入口**：[`DEV-601..604`](../DEV_EXECUTION_PLAN.md#sprint-6) · **全局留痕**：[CHANGE_TRACE_LOG.md](../CHANGE_TRACE_LOG.md) · **缺陷账本**：[BUGLOG.md](../BUGLOG.md)
> **硬规则**：每完成对应 `DEV-NNN` 必须同步修订本文件 `§1` 接线表并追加下表记录，完工仅标 **`🧪 待独立测试验收`**；用户实测发现任何问题立刻翻转为 **`🚫 不可用（用户实测驳回 · 待重梳）`**，建 `REJ-NNN` / `SN-BUG-NNN` 并重新梳理本规格书后再返工。

| Trace ID | 日期 | Git Commit | 关联任务 / 功能 | 本规格书修订摘要 | 验收与状态变迁 |
|---|---|---|---|---|---|
| `TR-003` | `2026-12-24` | `df8be587a32f` | `F03-01..05` | 211 份文档全量审计落账，暴露 `effort: Low` 硬编码、缺多账号槽与 Claude/Gemini/REST | `0✅ / 0🧪 / 4🟡 / 1❌ / 0🚫` |
| `TR-004` | `2026-12-24` | `2eb0eb008afe` | `DEV-601..604` | 拆解为 4 个 Sprint 6 竖切任务，绑定 `quota_and_attribution.rs` 接线与 `C01/C05/B01/B03` 独立验收 | 排期 `📋 待开发`（Sprint 6） |
| `TR-010` | `2026-12-24` | `f7b536e4d306` | `DEV-601`（`F03-01`, `F03-04`） | `crates/seams` 增补 `UsageTotals`、`TurnTerminalEvent`、`BillingPolicy::as_str/parse` 与 `TurnReceipt` 三字段/守恒字段；`model_gateway.rs` 与 `live_adapters.rs` 落地 `prepare_dispatch`/`finalize_verified_turn`、`C01` 终态污染铁律、`C05` 用量守恒与 `B03` init/answer 帧矛盾/空值拒收；`KernelStore` 持久化 `billing_policy` & `active_model_overlay`；`studio-server` 接入 `ModelGateway`、`/api/gateway/{policy,verify-receipt}`；前端设置页接入费用策略选择并显式标「模型未确认」；`122/122` 测试 + 实机烟测全绿 | `F03-01` & `F03-04`：`🟡` → **`🧪 待独立测试验收`**（M03 `0✅ / 2🧪 / 2🟡 / 1❌`；待第三方与用户实测） |
| `TR-011` | `2026-12-24` | `95ea7d78a4ed` | `DEV-602`（`F03-02`） | `live_adapters.rs`（1,189 行）升级 Codex `thread/resume` + 75% `thread/compact/start` + EOF 零重放、通用 ACP（`agy`/`gemini` + `session/load`）与 Claude Code `stream-json`（Fail-Closed 拒批 `control_request` + `rate_limit_event`）；新增 `custom_api_adapter.rs`（534 行）支持三方言流式 SSE（`curl -K -` 零 Key 入 argv、`0600` 独立 Key、防 URL userinfo 伪造/主机不匹配/CRLF 注入、`parse_sse_data_events` 同帧多事件解析）；`KernelStore` 增 `update_thread_upstream_session` 与 `custom_api_profile_json`；`studio-server` 接 `GET/POST /api/gateway/custom-api`、SQLite `egress_receipts` 前置校验与 `gemini_cli`/`claude_stream_json`/`custom_api` 分发；前端 `#provider-select` 增补三项；`127/127` 测试 + 实机烟测全绿 | `F03-02`：`🟡` → **`🧪 待独立测试验收`**（M03 `0✅ / 3🧪 / 1🟡 / 1❌`；待第三方与用户实测） |
| `TR-012` | `2026-12-24` | `7614b2dfe6e2` | `DEV-603`（`F03-03`） | `crates/seams` 增 `ReasoningEffort::as_str`、`ReasoningEffortError` 与 `parse_effort_for_context`；新增 `account_vault.rs`（1,010 行）实现洁净首启 0 账号 0 CLI 调用、5 端目录隔离（Codex 根表 `file` 存储 `0600`、AGY `HOME`+`AGY_PROFILE`+`GIT_CONFIG_GLOBAL`、Claude、Gemini、CustomApi `0600` Key）、官方登录规划/启动与显式 `model/list` + ACP `session/new`；`live_adapters.rs`（1,201 行）支持 `extra_env`；`studio_runtime.rs` 全量清零 `ReasoningEffort::Low` 硬编码（0 残留），接入 `/api/accounts` 五路由并校验 `account_slot`/`effort`/`unattended`（禁 `persistent` 与无人值守 `max`、缺槽返回 `404`）；前端 `store.ts`/`App.tsx`/`styles.css` 增左置 3 级选型器与设置页账号管理表单；`131/131` 测试 + 实机烟测全绿 | `F03-03`：`❌` → **`🧪 待独立测试验收`**（M03 `0✅ / 4🧪 / 1🟡 / 0❌`；待第三方与用户实测） |
| `TR-013` | `2026-12-24` | `570f628cc1a6` | `DEV-604`（`F03-05`） | 深化并接线 `quota_and_attribution.rs`（787 行）：单飞 180s TTL / 600s 退避、3 信号隔离、稳定身份指纹三明治核验、3 级父子额度层级（Antigravity 双池 / Codex 5h & Weekly）、`StrictWait`（`429` 零静默切号/切模型）与 `REQ-054` 失败归因；`KernelStore` 持久化 `ordinary_chat_usage`；`studio_runtime.rs` 接 `GET /api/quota`、`POST /api/quota/{ingest,refresh}`、`POST /api/gateway/attribute-failure`，解绑普通对话与工程 `RootTaskBudget`；前端设置页接 3 级原生 `<progress>` 额度树与 WS `quota_updated`；`135/135` 测试 + 实机烟测全绿 | `F03-05`：`🟡` → **`🧪 待独立测试验收`**（M03 `0✅ / 5🧪 / 0🟡 / 0❌`，未接线清零 `0`；Sprint 6 齐入 `🧪`） |
| `TR-014` | `2026-12-24` | `d429539aaaea` | `SN-BUG-005`（`F03-03` 强化） | 修复隔离 `HOME` 缺失 macOS 默认钥匙串导致弹窗 `"找不到用于储存 'antigravity-unified' 的钥匙串"`：为每个隔离 `Antigravity`/`Gemini` 槽位经 `/usr/bin/security -i` stdin 创建并自动解锁独立 `Library/Keychains/slot.keychain-db` + `com.apple.security.plist`（随机 `0600` 密码不入 argv/JSON，不触宿主钥匙串），同时修复 `agy auth login` → `agy login`（`--no-browser`）并在前端展示「独立钥匙串就绪」徽章 | `F03-03` 保持 `🧪 待独立测试验收`（计数不变 `0✅ / 21🧪 / 16🟡 / 10❌ / 0🚫 / 3⏸️`） |
| `TR-040` | `2026-12-25` | `f1222aa` | `F03-03` 复查 | 一键官方登录启动后约 500 毫秒就被结束，实际不可用，登记为 `SN-BUG-031` | `F03-03` `🧪` → `🟡`（M03 `0✅ / 4🧪 / 1🟡 / 0❌`） |
| `TR-042` | `2026-12-25` | `adb410d`、`1b3e85d`、`49e2f63` | `SN-BUG-031`、`SN-BUG-033`（`F03-03`、`F03-05`） | 官方登录改为有状态的会话，可取消、会超时、登录后再确认；余量改用厂商自己的查询，并认得真实限额消息，用完会返回 429。Claude 现在真正使用所选模型和思考深度。取舍：额度拦截从此生效，按模型判断；Gemini 只能在终端登录 | `F03-03` `🟡` → `🧪`（M03 `0✅ / 5🧪 / 0🟡 / 0❌`） |
| `TR-044` | `2026-12-25` | `a9f0d86`、`91a9555`、`172e7ad` | `SN-BUG-015`、`SN-BUG-035`、`SN-BUG-036`（`F03-01`、`F03-03`） | Antigravity 与 Gemini 通道由系统沙箱包住，仍为只读；选非默认模型不再被误判拒收；预填型号改为真实程序接受的型号。取舍：这两个通道里 MCP 工具不可用；存在系统钥匙串里的 Gemini API key 不可用；刷新后的登录不保存；读文件和联网不受限制 | 状态不变 |
| `TR-046` | `2026-12-25` | `2e4dfce`、`e16239f`、`17df1b3` | `SN-BUG-038`（`F03-05`） | 没有恢复时间的额度拦截 10 分钟后可再试一次。取舍：不自动重试，不换账号或模型 | 状态不变 |
| `TR-049` | `2026-12-25` | `e2ea0e3`、`fa23bf6`、`1b66185` | `SN-BUG-040`（`F03-01`） | Gemini 通道可按询问或自动模式改文件，由 Studio 检查并写入，沙箱没有放宽。取舍：不能运行命令、删除或移动文件；替换文件会丢扩展属性、断开硬链接。Antigravity 仍为只读 | 状态不变 |
| `TR-052` | `2026-12-25` | `9e346f1`、`2e9b46f` | `SN-BUG-040` 后续（`F03-01`） | Antigravity 可按询问或自动模式改文件：每个进程一个本机服务，只有两个写入工具，一次审批对应一次写入，沙箱没有放宽。取舍：模型用错工具时自动提醒一次，会多用一次用量；真实账号未测 | 状态不变 |
| `TR-053` | `2026-12-25` | `5d4c970`、`2e9b46f` | `SN-BUG-053`（`F03-03`） | 查询模型列表不再占着账号锁，最多等 60 秒。取舍：到时放弃本次查询，保留原列表，不自动重试 | 状态不变 |
| `TR-054` | `2026-12-25` | `bb9fd08`、`b9f29ea` | `SN-BUG-056`（`F03-02`） | Claude 端会话已不存在时提示重发，不再卡死话题。取舍：新会话不含旧前文，不自动补发 | 状态不变 |
| `TR-058` | `2026-12-25` | `b73a95b`、`4caa9eb` | `F08-03` 的数据部分 | `model_ranking.rs` 对应名称并计算三条规则，`schedule_runtime.rs` 取数和存密钥（0600，只经标准输入传给 curl，每天最多自动更新一次）。取舍：名称必须完全对上，对不上的模型不参与自动选择 | 状态不变 |
| `TR-066` | `2026-12-25` | `47e6645`、`87362bc` | `ACC-UX-001`（`F03-01`、`F03-02`） | 「账号与 API」页改版：点一下检测本机已登录的官方命令行工具并接入，四家都能复用本机登录，每家最多一个；账号可以改名、改接口和换密钥。只取状态命令里的邮箱和登录方式，其余输出丢弃。取舍：自定义 API 换主机必须重新填密钥；对本机默认账号重新登录会改掉终端里的登录；真实账号没测 | 状态不变 |
| `TR-070` | `2026-12-26` | `7040c0a`、`6f9338f`、`32a02f7`、`838c500` | `DEV-MODEL-AUTO-001`（`F03-01`、`F03-02`、`F03-03`） | `ReasoningEffort` 增量补齐 `XHigh`/`Ultra`（显式 `rename = "xhigh"`，无人值守仍封顶 `High`、禁 `persistent`）；`DiscoveredModelEntry` 增量加 `default_effort`/`effort_model_ids`；Codex 读真实默认档、ACP 按括号/安全后缀聚合变体（裸 `-max`/`-ultra` 不误拆）；自定义 API 支持留空模型 ID 并在有 `0600` 密钥时经 `curl -q -K -` stdin + 白名单 + 外发账本查询 OpenAI/Anthropic/Gemini `/models`；`schedule_runtime` 展开聚合模型时按档位取实际 wire `model_id`；`update_account` 在首次联网前改/清手动模型 ID 时清除旧残留。真实 `codex`（9 模型）与 `agy`（8 聚合模型）已测；真实付费远端 API 与未授权 Claude/Gemini 账号未测 | 状态不变 |
| `TR-072` | `2026-12-26` | `eac590a`、`35cb62f` | `DEV-CLEAN-LOCAL-UI-001`（`F03-01`、`F03-02`、`F03-03`） | 前后端彻底移除 `local_partner` 通道（后端拒收返回 `400 provider_unsupported`，0 账号默认 `auto` 返回 `409 no_model_configured`）；自定义 API 放行本机回环 `http://127.0.0.1` / `localhost` / `[::1]` 免密钥配置、自动拉取 `/models` 并豁免远程付费策略拦截（非环回 HTTP 与远程付费 API 策略保持不变）；`update_account` 将远程有密钥账号改到本机回环时自动删除旧 `api_key` 防泄露（落盘失败回滚）；`schedule_runtime::resolve_auto_route` 在无排行榜密钥时按真实余量择优调度且保证先释 `account_vault` 再锁 `quota_registry` 无死锁。真实本机 Ollama / LM Studio 进程未测 | 状态不变 |
| `TR-074` | `2026-12-26` | `a485904` | `DEV-FIX-LOCAL-SKILLS-001`（`F03-01`、`F03-02`、`F03-03`） | 旧话题与角色里残留的 `local_partner` 在 `readChoices`、`bindingOf` 与 `bot_binding.rs` 中被忽略，升级后不报错可照常发消息；本机回环自定义 API 两处 `curl` 加 `--noproxy *` 绕过系统代理；`resolve_auto_route` 改用 `model_remaining_percent` 按 `pool_covers_model` 过滤目标模型对应活动池。真实系统代理 + 真实 Ollama/LM Studio 未测 | 状态不变 |
