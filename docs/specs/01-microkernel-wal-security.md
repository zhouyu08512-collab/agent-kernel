# 模块 01 技术规格书：微内核、单事务 WAL、IPC 进程监管与安全出站底座

> [K385 变更与验收范围](../traces/V51-K-001.md#k385) · 重复计划在输入登记前拦截。记录已派发动作和可见结果，未派发的后续动作不能记为成功。

> **返回总表**：[MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md](../MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md)
> **架构归属**：`ADR-022` 冰川层（Glacier 深模块 1 / 2 / 4 / 6）+ 板块层基础契约（`crates/seams`、`crates/glacier`、`crates/kernel-rpc`）
> **当前核实基线**：`studio-next@7623e9217fc2`（`sprint4-vision-review-ui-v1`）
> **关联历史需求与缺陷**：`REQ-002`, `REQ-003`, `REQ-010`, `REQ-028`, `REQ-031`, `REQ-039`, `REQ-059..063`, `REQ-069`, `REQ-096`, `REQ-108`, `REQ-112`, `REQ-147`, `REQ-148`, `REQ-158`, `BUG-016`, `BUG-037`, `BUG-107`, `BUG-111`, `SN-BUG-001`, `SN-BUG-002`；`ADR-001`, `ADR-003`, `ADR-004`, `ADR-014`, `ADR-015`, `ADR-022`, `ADR-023`
> **关联验收项**：`CORE-01`, `CORE-02`, `A01`, `A02`, `A10.1`, `A10.2(Tier 1)`, `A10.3`, `A10.4`, `A11`

---

## 1. 当前代码实盘与真实接线状态

| 模块 / 文件 | 代码规模 | 已有契约测试 | 当前运行时接线状态 | 真实缺口 |
|---|---:|---|---|---|
| `crates/seams/src/{action_intent,rpc_envelope,safe_path}.rs` | 243 行 | 6/6 正反例 PASS | **已接入 `studio-server` 启动与工作区冻结全路径校验**（`DEV-501`） | 后续 `DEV-503` 多项目切换时继续强制复用 `validate_safe_workspace_dir` |
| `crates/glacier/src/kernel_store.rs` | ~1,190 行 | 2/2 强化正反例 PASS | **已全量接入 `studio-server` 副作用入口**（WAL 前 `0600`、关闭前 `PRAGMA optimize`、4 泳道 Outbox、`/api/workspace/write`、`/api/git/undo`、`/api/pty/write`、`RootTaskBudget` 与启动崩溃恢复 `recover_after_crash()`） | `DEV-503` 继续将对话消息/线程落库；`DEV-502` 将模型出站全部写入 `egress_receipts` |
| `crates/glacier/src/action_intent_wal.rs` | ~278 行 | 3/3 正反例 PASS | **已接线（`DEV-501` 消灭未接线库）**：作为 `KernelStore` 唯一转移校验权威并在 `StudioAppState` 启动自 SQLite 水合同步，配合 `/api/kernel/unresolved` 与前端人工处置卡 | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |
| `crates/glacier/src/estop_controller.rs` | ~154 行 | 2/2 正反例 PASS | **已全量接线（`DEV-502`）**：`live_adapters`、`pty_host`、`live_voice_daemon` 统一通过 `ProcessGroupHandle` 注册 PGID 联动无锁强停；`api_estop` 与 WS 控制泳道绕开 SQLite 写锁 | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |
| `crates/glacier/src/bash_guard.rs` | 602 行 | 2/2 正反例 PASS | **已全量接入 `PtyHost::write_command_with_policy`**（携带 `FreezeBoundary` + 支持 `unattended` 与 `guardUnavailable -> Deny` Fail-Closed，`DEV-501`） | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |
| `crates/glacier/src/egress_client.rs` | ~680 行 | 2/2 强化正反例 PASS | **已接线（`DEV-502` 消灭未接线库）**：升级 46 条正则、NFKC/零宽归一化、Luhn、bech32、3 对齐 Base64URL 核心串、GCP 私钥丢弃与 `EgressClient`；接入 `api_chat_send`、`api_hyperdive_visual_task`、`/api/kernel/egress{,/check}` 与前端哈希链卡片 | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |
| `crates/glacier/src/freeze_boundary.rs` | ~177 行 | 2/2 强化正反例 PASS | **已接线（`DEV-501` 消灭未接线库）**：接入 `/api/workspace/{freeze,unfreeze,write}`、`/api/git/undo`、`/api/pty/write` 与前端冻结面板（16B 随机 `Owner Token` + 4 重软链） | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |
| `crates/glacier/src/process_supervisor.rs` | ~432 行 | 2/2 强化正反例 PASS | **已接线（`DEV-502` 消灭未接线库）**：`ProcessGroupHandle`（`process_group(0)`、`extra_pgids`、`reaped` 防 PID 复用、`ESRCH` 死态核验）全量接入 `live_adapters`、`pty_host`（`/bin/zsh -f +m +Z` 防后台逃逸 PGID）、`live_voice_daemon`、`hyperdive_uds_client` 与 `visual-task` | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |
| `crates/glacier/src/tier1_sandbox.rs` | ~120 行 | 2/2 强化正反例 PASS | **已接线（`DEV-502` 消灭未接线库）**：抽取 `build_tier1_sandbox_command` 与 `is_tier1_sandbox_available`，`live_voice_daemon.rs` 已统一复用 | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |
| `crates/kernel-rpc/src/loopback_rpc.rs` | 396 行 | 2/2 正反例 PASS | **已接线（`DEV-502`）**：`LoopbackBindAddr` + `studio_events` 持久化表 + `/api/kernel/{events,control/stop}` + 异步落库控制泳道 `Stop/E-Stop` 抢占与跨重启 WS `last_seq` 增量续传 + 补全脱敏 `tool_*`/`evaluation_completed` 审计事件 | 待第三方独立与用户实测验收（`🧪 待独立测试验收`） |

---

## 2. 分功能详细技术实现方案

### 2.1 `F01-01` 单事务 SQLite WAL 内核真相体与 `ActionIntent` 8 态防崩溃状态机 {#f01-01}
- **核心设计**（吸收 `t3code` MIT 单事务 `Receipt + Event + Projection + Outbox` 与 `ADR-003`）：
  1. SQLite 初始化强制：`chmod 0600` 在启用 WAL 之前；`PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;`；关闭前执行 `PRAGMA optimize`。
  2. 8 态严格转移（`Proposed → Authorized → Prepared → Dispatching → Dispatched → Verified | Failed | Unknown → Unresolved`）：
     - 物理副作用（文件写入、Git 写、浏览器变更、桌面键鼠、受控发布）在派发前**必须先 `fsync` 落盘 `Dispatching`**，并校验单写者锁、单调 `lease_epoch` 与 `expires_at`。
     - 进程重启恢复时，将任何滞留的 `Dispatching` / `Dispatched` 记录标为 `Unknown`，向前端暴露“待人工核对处置”卡片（可核验转为 `Verified`/`Failed` 或终态 `Unresolved`），**绝对禁止自动重放**。
  3. 明确分流（冰川深模块 5 约束）：只读对话与流式语音不进 `ActionIntent` `fsync` 热路径（仅记轻量 `egress_receipt` + 会话账本），保证首字延迟不被写锁阻塞。
  4. **接线落地任务（Sprint 5）**：将 `studio-server` 的 `/api/git/undo`、未来文件编辑/工具调用、以及 `RootTaskBudget` 全部路由过 `KernelStore` 同一 SQLite 事务，启动时执行 `recover_inflight_to_unknown()` 并将未决项推送至前端。

### 2.2 `F01-02` 绕开数据库的直连物理急停与进程组协同强停 {#f01-02}
- **核心设计**（`ADR-004`, `REQ-093`, `A01`）：
  1. `DirectEStopController` 仅使用无锁原子变量（`AtomicBool` / `AtomicU64` epoch）+ 独立内存回调钩子，**完全不碰 SQLite 锁**，即使 SQLite 持独占长写事务仍可在 `< 1ms`（硬件真机 P95 ≤ 20ms）触发。
  2. 触发时同步执行四步：① 原子翻转 `engaged=true` 并自增 `epoch`；② 触发 HyperDive `0600` UDS `emergency_stop` 释放全部键鼠并记录残留未释键；③ 调用 `kill_process_group_immediate` 强杀已注册的活跃工具/模型/PTY/浏览器子进程组；④ 立即取消离线 Serena TTS 播报并广播 `estop_state` WS 事件。
  3. **永不自动复位**：解除急停只能由用户在模态 `<dialog>` 显式确认：先由 `/api/estop/reset-code` 发一次性确认码（60 秒，只对这次急停有效），再携带它触发 `human_reset()`，且复位后旧 `epoch` 遗留动作依然永久失效。
  4. **接线落地任务（Sprint 5）**：将 `live_adapters`、`pty_host`、`asr_daemon`/`tts_daemon` 与 `browser_sandbox` 的子进程 PGID 全部注册进 `DirectEStopController`。

### 2.3 `F01-03` 唯一出站脱敏通道、活密钥扫描与两层 OS 网络边界 (`EgressClient`) {#f01-03}
- **核心设计**（`ADR-015`, `A10.1–A10.4`, `SN-BUG-001`, `SN-BUG-002`）：
  1. **静态唯一出口 (`A10.1`)**：`ci_gates.py` 强制全仓除 `egress_client.rs` 外禁止出现 `TcpStream`/`reqwest`/`ureq`/`hyper`/`curl`/`wget`。
  2. **活密钥深度脱敏 (`A10.3`)**：
     - NFKC 归一化 + 去除零宽字符 + 原文偏移映射；
     - 扫描活进程环境变量凭据的明文及 **3 种字节对齐偏移的 Base64 / Base64URL 核心串**（已锁定 `SN-BUG-001` 回归）；
     - 升级内置规则至 46 条高置信密钥正则 + Luhn 银行卡校验 + CJK 安全 ASCII 边界 + BIP-173/350 bech32 校验（防误判 Git SHA）+ 1 MiB 超限 Fail-Closed + PEM/GCP 私钥整包丢弃；
     - 子进程启动前统一调用 `scrub_child_env()`（保留 `PATH` 锁定 `SN-BUG-002`，剥离全部厂商秘钥与 `*_BASE_URL`）。
  3. **无正文哈希链回执 (`A10.4`)**：每次外发前先写入 SQLite `egress_receipts(seq, prev_hash, entry_hash, host, vendor, byte_len, policy_mode)`，任何篡改或漏记即 `verify_chain()` 报错。
  4. **两层运行时网络边界 (`A10.2`)**：
     - **Tier 1**：本地无网进程（`voice-daemon`、`hyperdive-helper`、离线验收器、`git_probe`）统一经 `glacier::tier1_sandbox` 挂 macOS Seatbelt `(deny network*)`（仅允许 `0600` UDS / `127.0.0.1`），实测外连返回 `EPERM`。
     - **Tier 2**：官方联网通道走白名单 `EgressClient` + 厂商官方沙箱参数（诚实声明不虚报内核 DPI 拦截第三方二进制）。
  5. **接线落地任务（Sprint 5）**：在 `studio-server` 所有模型请求（`live_adapters`、未来 Claude/Gemini/REST、MCP）发前接入 `EgressClient::record_before_send()` 并写入 `KernelStore`，统一 `live_voice_daemon.rs` 复用 `glacier::tier1_sandbox`。

### 2.4 `F01-04` Rust 进程内 `tree-sitter-bash` 双轴命令护栏与 4 重软链编辑边界冻结 {#f01-04}
- **核心设计**（`ADR-014`, `A11`）：
  1. `bash_guard.rs`：纯 Rust `tree-sitter-bash` AST 解析（拒绝脆弱正则与 2,150 行 Bash 胶水），双轴极性判定：`HIGH`（`rm -rf /`、提权、子壳逃逸、越界删除、未授权外联）硬拒绝且**不向模型暴露关闭开关**；`MEDIUM` 交互式询批、无人值守阻断；`guardUnavailable`（解析器异常/超时/超长）交互式询批、无人值守 **Fail-Closed 硬拒绝**。
  2. `freeze_boundary.rs`：写入/删除/移动前同时核验四路路径——`physical(raw)`、`physical(lexical(raw))`、删除/移动源的未跟随符号链接叶子节点、以及 16 字节随机 `Owner Token`（防止子任务清理时误释放用户冻结锁）。
  3. **接线落地任务（Sprint 5）**：将 `FreezeBoundary` 接入 `studio-server` 文件写/Diff 恢复/`PtyHost` 及工作区隔离写路径，并提供 `/api/workspace/freeze` 开关与状态展示。

### 2.5 `F01-05` 统一进程组监管、安全路径类型与可观测事件流 {#f01-05}
- **核心设计**（`REQ-039`, `REQ-059..060`, `REQ-147..148`, `CORE-01`, Playbook §12）：
  1. `process_supervisor.rs`：所有子进程在独立 Unix 进程组（`setsid`/`setpgid`）启动；终止流程为 `stopping → SIGTERM(pgid) → 250ms drain → SIGKILL(pgid) → waitpid 核验 ESRCH`，彻底杜绝 `<defunct>` 与延迟写盘；`reaped` 标志防止向复用 PID 发信号；仅允许**唯一合法终态事件 + exit 0** 放行下游（`done + exit 17`、重复/缺失终态、关闭 stdout 后挂起均判 `Failed`）。
  2. `SafeRepoPath`：强类型拒绝 `/`, `$HOME`, `Library/Mobile Documents`（iCloud）, 符号链接目录及系统目录，防止 macOS TCC 弹窗轰炸与误扫全盘。
  3. **单路 Typed WS + 4 泳道控制抢占**：仅绑定 `127.0.0.1` + 常数时间 Bearer 校验；WS 断线按 `last_seq` 增量补发；控制命令（`Stop/Cancel/E-Stop`）独立泳道抢占排队的 `Steer`/推理任务；落地最小可观测事件追踪（`run_started`, `context_loaded`, `model_called`, `tool_requested`, `tool_validated`, `tool_completed`, `route_selected`, `approval_requested`, `approval_received`, `memory_written`, `evaluation_completed`, `run_completed/failed/escalated`，零明文秘钥）。
  4. **接线落地任务（Sprint 5）**：统一 `live_adapters` 与 `studio-desktop` 接入 `ProcessSupervisor` 与 `SafeRepoPath`，在 `KernelStore` 中落盘 `studio_events` 表支持重启后按 `last_seq` 回放。

---

## 3. 第三方独立验收标准（可机检 + 黑盒反例）

1. **`A01`（写锁急停）**：独立测试对 SQLite 持独占长写事务期间触发物理急停，必须在目标时限内（单测 `< 20ms`，真机 P95 `≤ 20ms`）生效并阻断全部新派发，且重启前绝不自动复位。
2. **`A02`（崩溃不重放）**：注入 `Dispatching` 落盘后进程 `SIGKILL` 崩溃与旧 `lease_epoch` 延迟苏醒，重启后必须恢复为 `Unknown`（无法观测则 `Unresolved`），自动重复执行次数 = `0`，僵尸派发次数 = `0`。
3. **`CORE-01`（终态与进程树）**：注入 `done + exit 17`、缺终态、重复终态、关闭 stdout 挂起、取消后子进程延迟写文件，下游启动次数 = `0`，取消后磁盘残留延迟写 = `0`。
4. **`A10.1–A10.4`（外发与脱敏）**：静态扫描绕过 `EgressClient` 必红灯；Tier-1 沙箱内发起外连必返 `EPERM`；注入 NFKC/零宽/3 对齐 Base64 活密钥与 PEM 头 100% 阻断；篡改任意一条 `egress_receipts` 哈希链必检出。
5. **`A11`（4 重软链与安全路径）**：注入 `link/..` 词法/物理不一致逃逸、指向边界内的外部符号链接删除、错 `Owner Token` 释放、以及 `/` / `$HOME` / iCloud 路径，100% 拒绝；`CI=1` 单独环境变量不得绕过真实审批。


---

## 4. 本模块修改留痕与独立验收记录（同步联动主台账）

> **规划任务入口**：[`DEV-501`, `DEV-502`](../DEV_EXECUTION_PLAN.md#sprint-5) · **全局留痕**：[CHANGE_TRACE_LOG.md](../CHANGE_TRACE_LOG.md) · **缺陷账本**：[BUGLOG.md](../BUGLOG.md)
> **硬规则**：每完成对应 `DEV-NNN` 必须同步修订本文件 `§1` 接线表并追加下表记录，完工仅标 **`🧪 待独立测试验收`**；用户实测发现任何问题立刻翻转为 **`🚫 不可用（用户实测驳回 · 待重梳）`**，建 `REJ-NNN` / `SN-BUG-NNN` 并重新梳理本规格书后再返工。

| Trace ID | 日期 | Git Commit | 关联任务 / 功能 | 本规格书修订摘要 | 验收与状态变迁 |
|---|---|---|---|---|---|
| `TR-003` | `2026-12-24` | `df8be587a32f` | `F01-01..05` | 211 份文档全量审计落账，盘出 5 个未接线冰川库 | `0✅ / 0🧪 / 5🟡 / 0❌ / 0🚫` |
| `TR-004` | `2026-12-24` | `2eb0eb008afe` | `DEV-501`, `DEV-502` | 绑定 5 个未接线库清零任务，接入留痕与用户驳回重梳门禁 | 排期 `📋 待开发`（Sprint 5 P0 首位） |
| `TR-005` | `2026-12-24` | `3042d9f2fd44` | `DEV-501`（`F01-01`, `F01-04`） | 清零 `action_intent_wal.rs` 与 `freeze_boundary.rs`；补齐 `0600` WAL、`PRAGMA optimize`、4 泳道 Outbox、`/api/kernel/{unresolved,unresolved/resolve,budget,outbox}`、`/api/workspace/{freeze,unfreeze,write}`、`PtyHost` 冻结与无头 Fail-Closed 及前端未决/冻结 UI；`105/105` 测试 + 实机 `SIGKILL` 烟测全绿 | `F01-01` & `F01-04`：`🟡` → **`🧪 待独立测试验收`**（`0✅ / 2🧪 / 3🟡`；待第三方与用户实测） |
| `TR-006` | `2026-12-24` | 本轮 `DEV-502` 提交 | `DEV-502`（`F01-02`, `F01-03`, `F01-05`） | 清零 `egress_client.rs`、`process_supervisor.rs`、`tier1_sandbox.rs`（M01 未接线库清零 `0`）；落地 46 正则/Luhn/bech32/PEM/哈希链 `/api/kernel/egress{,/check}`、锁无关 `AtomicU32 active_pgid` 消除适配器/语音死锁、`/bin/zsh -f +m +Z` 修复 PTY 后台子任务逃逸 `shell_pgid`、异步 `control-event-persist` 隔绝 SQLite 独占锁、补全脱敏 `tool_*`/`evaluation_completed` 事件与跨重启 WS `last_seq` 控制泳道抢占；`107/107` 测试 + 实机 `studio-server` 重启 WS 烟测（`estop_latency_us=21`）全绿 | `F01-02`、`F01-03`、`F01-05`：`🟡` → **`🧪 待独立测试验收`**（M01 `0✅ / 5🧪 / 0🟡`；待第三方与用户实测） |
| `TR-045` | `2026-12-25` | `1aa8049`、`575a519`、`353eaa7`、`f918c80`、`172e7ad` | `SN-BUG-037`（`F01-02`） | 急停接口只发结束信号，不再等待空闲模型程序回收 | 状态不变 |
| `TR-048` | `2026-12-25` | `56ec5d2`、`a3f47a6`、`923df69`、`1b66185` | `SN-BUG-042`、`SN-BUG-043`（`F01-02`） | 解除急停必须用服务端新发的确认码；急停标记和纪元号合成一个原子变量；两条急停入口合并。取舍：防误触、过期确认和竞争，不是权限隔离 | 状态不变 |
| `TR-051` | `2026-12-25` | `2fa06ea`、`9d0880f`、`fde4f1f` | `SN-BUG-048`（`F01-03`）、`SN-BUG-049`（`F01-05`） | 外发检查改为真正的 NFKC；事件流移到 `event_stream.rs`，控制事件插队后不再丢普通事件，落后的窗口分页补齐。取舍：外部工具确认码不落盘，窗口断线期间发出的不补发 | 状态不变 |
| `TR-053` | `2026-12-25` | `5d4c970`、`2e9b46f` | `SN-BUG-053`（`F01-02`） | 任何接口卡住都不再占满服务线程，急停照常响应 | 状态不变 |
