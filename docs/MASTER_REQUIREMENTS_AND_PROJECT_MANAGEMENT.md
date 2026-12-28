# AK Studio (`studio-next`) 总需求开发项目管理表（全量盘点 · 诚实状态 · 可跳转技术规格）

> [K385 变更与验收范围](traces/V51-K-001.md#k385) · V51-K-001 要求在完整 Studio 内一次提交，模型按可见结果跨来源比较。用户让行后重看，双 Esc 急停。操作必须来自真实键鼠。阶段结果、完整任务和发布资格分别判断。

> **`#0` 不可变最高使命**：**「让每个人都能以尽可能少的资源（尽可能少的试错、沟通和返工），借助人类共同积累的智慧和持续进步的 AI，把自己的想法变成现实，并始终拥有决定自己未来的权利。」**（三大自由：**用得起 · 换得走 · 拒绝得了**）
> **基线代码版本**：`studio-next@7623e9217fc2`（`sprint4-vision-review-ui-v1`，13 个 Rust Crate + 2 个 App，49 个公开模块，103/103 确定性契约测试，15/15 CI 门禁自测，12/12 真值仓自测）
> **配套执行与留痕文档**：
> - **详细任务规划表（Sprint 5–9 · 25 个竖切任务全拆解）**：[DEV_EXECUTION_PLAN.md](./DEV_EXECUTION_PLAN.md)
> - **永久修改留痕与驳回审计台账**：[CHANGE_TRACE_LOG.md](./CHANGE_TRACE_LOG.md)
> - **缺陷与用户驳回反例账本**：[BUGLOG.md](./BUGLOG.md)
> **更新时间**：`2026-12-24`
> **三类独立诚实判定**：
> - **验收工具**（`../studio-next-acceptance@56a5cbb67d5a`）：`PASS（M0-B 12/12 自测通过，待独立 D 复核）`
> - **候选产品**（`studio-next`）：**`UNVERIFIED`**（产品交互缺口、受信签名缺失与真机 Tier-3 实测未执行）
> - **发布授权（方案 A）**：**`CONDITIONS_NOT_MET`**（严格禁止覆盖 `/Applications/`）
> **四条硬治理铁律（零偷懒 · 零自吹 · 必留痕 · 测出问题即标不可用并重梳）**：
> 1. **改一处、修全套**：每完成一个 `DEV-NNN` 开发切片，必须同步修订本总表、对应 `docs/specs/NN-*.md`、[DEV_EXECUTION_PLAN.md](./DEV_EXECUTION_PLAN.md) 与 [CHANGE_TRACE_LOG.md](./CHANGE_TRACE_LOG.md)（涉及缺陷须同步写 [BUGLOG.md](./BUGLOG.md)）。
> 2. **完工只标待验收，绝不自签通过**：开发方完成代码、运行时接线、UI/CLI 闭环、正反例契约测试与本地烟测后，最高只能标为 **`🧪 待独立测试验收`**；**`✅ 独立验收通过`** 仅能由异构第三方独立测试 + 用户实测通过后签发（当前 **`0 / 50`**）。
> 3. **每一次修改强制留痕**：每次代码/文档变动必须追加 `TR-NNN` 留痕记录至 [CHANGE_TRACE_LOG.md](./CHANGE_TRACE_LOG.md) 及对应模块规格书 `§4`，绑定时间、Commit SHA、功能 ID、变更文件、验证结果与状态跃迁。
> 4. **用户实测驳回即翻红重梳**：即使文档与开发已标完成（`🧪 待独立测试验收` 甚至曾标通过），**只要用户或独立测试实测发现任何问题，必须立刻标记为 `🚫 不可用（用户实测驳回 · 待重梳）`**，建 `REJ-NNN` 留痕与 `SN-BUG-NNN` 复现反例，强制重新梳理并修订对应技术规格书 `docs/specs/NN-*.md`，派生返工任务补齐永久回归测试后，方可重新提交 `🧪 待独立测试验收`。

---

## 一、211 份历史与现行 `.md` 文档 100% 实读覆盖账本（零跳过 · 零抽样）

本总表严格建立在对全部 5 个根目录共 **211 份 `.md` 文件（22,036 行）** 100% 从第 1 行读到 EOF，并与 `studio-next@7623e9217fc2` 全部源码和路由逐项核对的基础上：

| 根目录 | 实盘 `.md` 文件数 | 实读覆盖 | 涵盖核心内容 |
|---|---:|---|---|
| **Artifact 架构与深度审计目录** | 12 份（2,864 行） | **12/12 (100%)** | `STUDIO_MASTER_HUB`、`ultimate_ai_studio_architecture`、`PROJECT_PLAN_AND_DISPOSITION`、`M0_A_BASELINE_FREEZE`、9 开源仓深审（`NOCA/freefall/MiniSkydive/TaroBird/T3Code/Orca/Hindsight/harness2/gstack`）、`grok-build-design-spec-v2`、`studio-3-schemes`、`prose_to_code_ablation`、`agent-architecture-playbook`（904 行） |
| **`studio-next` 新仓文档** | 5 份（155 行） | **5/5 (100%)** | `STUDIO_MASTER_HUB`、`TIER3_ACCEPTANCE_HANDOFF`、`BUGLOG`、`THIRD_PARTY_LICENSES`、`policies/AGENTS.md` |
| **`studio-next-acceptance` 真值仓** | 0 份 | **0/0 (N/A)** | 纯 Python 冻结规则与 12 组反例自测套件 |
| **`agent-kernel` 冻结旧仓（只读）** | 82 份（7,360 行） | **82/82 (100%)** | `REQ-001..097`、`BUG-001..114`、`ROADMAP_CHECKLIST`（37 未勾）、`DES-001`、`PLAN-001/002/003`、`acceptance-matrix`（27 项）、`acceptance-probes-20261222`、`session-prompts`、6 份调研、HyperDive 3.0 M0–RC3.1 全交付与回滚文档、`.agent-kernel/review/**` |
| **`candidate` 冻结旧仓（只读）** | 112 份（11,657 行） | **112/112 (100%)** | `REQ-001..244`（1,991 行，含 147 项独有 `REQ-098..244`）、`ROADMAP_CHECKLIST`（1,405 行，含 175 未勾与 `T-80..222`）、`BUGLOG`（1,792 行，含 40 项独有 `BUG-115..154`）、`bot-routing-architecture.md`、`HYPERDIVE_ACCEPTANCE`、`CURRENT`、`STUDIO_CORE`、`.agent-kernel/review/**` 全部 66 份 `RC5-I1..I11` 实机复现与修复全记录 |
| **合计** | **211 份（22,036 行）** | **211/211 (100%)** | **双仓冲突消歧**：`agent-kernel` 与 `candidate` 在 `BUG-113/114`、`REQ-097`、`T-81` 存在同号异义，本表及独立规格书已按来源完整保留且互不覆盖 |

---

## 二、诚实状态标尺与优先级定义（绝不拿库单测冒充产品完工）

每项功能均标注**总状态** + **四维状态签 `[库/运/UI/机]`**：
- **四维含义**：`库` = Rust 底层库与正反例契约测试；`运` = 已真正接入 `studio-server` / `studio-hyperdive` / `studio-desktop` 运行时；`UI` = 前端/原生壳交互可用；`机` = 异构第三方独立真机黑盒验收通过（`✓` 通过 · `◐` 部分 · `✗` 未做 · `—` 不适用）。
- **总状态标签（6 态严格流转，绝不拿库单测冒充完工、绝不自签通过）**：
  - `✅ 独立验收通过`（`INDEPENDENTLY_ACCEPTED`）：**唯一真正完工态**——仅在第三方独立黑盒测试（`C/D/E`）+ 用户实测全部通过后签发（当前 **`0 / 50`**）。
  - `🧪 待独立测试验收`（`PENDING_INDEPENDENT_ACCEPTANCE`）：开发方已完成库层、运行时接线、前端/CLI 闭环、正反例契约测试与文档同步修订，**已挂起等待独立第三方测试与用户实测**（开发方最高只能推进到此态）。
  - `🟡 部分完成（仅库层未接线）`：底层 Rust 库与单测已过，但**尚未接入 `studio-server` / `studio-hyperdive` / `studio-desktop`**（严禁当作已交付功能）。
  - `🟡 部分完成（仅骨架/有缺口）`：已跑通最小路径，但存在明确硬伤或未实现核心子能力（如硬编码 `Low`、内存存对话、网页内 `<div>` 非系统浮窗、手动按停非免提 VAD）。
  - `❌ 未完成`：代码尚未实现。
  - `🚫 不可用（用户实测驳回 · 待重梳）`（`USER_TEST_REJECTED`）：**文档已标完成/待验收但用户或独立测试实测出问题时强制立即翻转的状态**；同步写入 [BUGLOG.md](./BUGLOG.md) 与 [CHANGE_TRACE_LOG.md](./CHANGE_TRACE_LOG.md)，强制重新梳理并修订对应技术规格书，建返工任务修复并补永久回归测试后才能重回 `🧪 待独立测试验收`。
  - `⏸️ 延后（Deferred）`：按架构决议显式冻结至核心闭环过关或实证对照胜出后实施。
- **优先级定义**：
  - **`P0`**（生命线/阻塞项）：安全、崩溃恢复、防静默降级、持久化不丢数据、零关键词写闸门、独立验收防作弊。
  - **`P1`**（核心可用产品闭环）：日常真正顺手可用的核心工作台、多厂商/多账号、免提连续语音、原生悬浮胶囊与自主视觉真机闭环。
  - **`P2`**（完整旗舰体验）：Grok Build v2 完整视觉与全屏设置、APFS 工作树、独立浏览器、右侧实时预览、跨厂商 Arena、双语与桌面壳打磨。
  - **`P3`**（长期延后演进）：Stage 2A/2B 自适应调度、Phase 2 本地向量语义检索、离线 `harness2`/RSI、Win/Linux 原生打包。

---

## 三、十大模块全景速览与技术规格快速跳转

| 模块编号 | 模块名称 | 最高优先级 | 模块完成实况（共 50 项：`✅通 / 🧪待验 / 🟡半 / ❌未 / 🚫驳 / ⏸️延`） | 未接线库模块数 | 规划任务 ID（[任务总表](./DEV_EXECUTION_PLAN.md)） | 独立详细技术实现文档（点击直达） |
|---|---|---|---:|---:|---|---|
| **M01** | 微内核、单事务 WAL、IPC 进程监管与安全出站底座 | `P0` | `0✅ / 5🧪 / 0🟡 / 0❌ / 0🚫 / 0⏸️` | 0 | `DEV-501(🧪)`, `DEV-502(🧪)` | [01-microkernel-wal-security.md](./specs/01-microkernel-wal-security.md) |
| **M02** | HyperDive 4.0 独立桌面操控与自主视觉闭环 | `P0` | `0✅ / 4🧪 / 2🟡 / 0❌ / 0🚫 / 0⏸️` | 0 | `DEV-804`, `DEV-901(🟡)`, `DEV-903` | [02-hyperdive-desktop-engine.md](./specs/02-hyperdive-desktop-engine.md) |
| **M03** | 统一模型网关、多账号隔离槽、真实回执与异步额度体系 | `P0` | `0✅ / 5🧪 / 0🟡 / 0❌ / 0🚫 / 0⏸️` | 0 | `DEV-601..604(🧪)` | [03-model-gateway-accounts-quota.md](./specs/03-model-gateway-accounts-quota.md) |
| **M04** | 离线连续语音引擎（Qwen3-ASR + Serena TTS） | `P1` | `0✅ / 5🧪 / 0🟡 / 0❌ / 0🚫 / 0⏸️` | 0 | `DEV-801(🧪)`, `DEV-802(🧪)`, `DEV-803(🧪)` | [04-offline-voice-pipeline.md](./specs/04-offline-voice-pipeline.md) |
| **M05** | 「搭档」通用总控、零关键词显式路由、持久化会话与多角色编排 | `P0` | `0✅ / 5🧪 / 0🟡 / 0❌ / 0🚫 / 0⏸️` | 0 | `DEV-503..505(🧪)`, `DEV-701(🧪)`, `DEV-702(🧪)` | [05-partner-orchestrator-sessions.md](./specs/05-partner-orchestrator-sessions.md) |
| **M06** | 开发工作台（Git 工作树/撤销、PTY、跨厂商盲审、独立浏览器、MCP） | `P1` | `0✅ / 6🧪 / 0🟡 / 0❌ / 0🚫 / 0⏸️` | 0 | `DEV-703(🧪)`, `DEV-704(🧪)` | [06-workbench-git-pty-review-browser.md](./specs/06-workbench-git-pty-review-browser.md) |
| **M07** | 权限隔离双层记忆与一键开放导出（换得走） | `P1` | `0✅ / 4🧪 / 0🟡 / 0❌ / 0🚫 / 1⏸️` | 0 | `DEV-705(🧪)`（`F07-05` 延后） | [07-memory-portability.md](./specs/07-memory-portability.md) |
| **M08** | Grok Build v2 前端工作台与原生 WRY 桌面壳 | `P1` | `0✅ / 5🧪 / 0🟡 / 0❌ / 0🚫 / 0⏸️` | 0 | `DEV-706(🧪)`, `DEV-707(🧪)`, `DEV-805(🧪)` | [08-studio-ui-desktop-shell.md](./specs/08-studio-ui-desktop-shell.md) |
| **M09** | 跨厂商盲测竞技场（Arena）、效率实证对照与离线演进 | `P2` | `0✅ / 2🧪 / 0🟡 / 0❌ / 0🚫 / 2⏸️` | 0 | `DEV-708(🧪)`（`F09-03/04` 延后） | [09-arena-evals-ablation.md](./specs/09-arena-evals-ablation.md) |
| **M10** | 六职责独立验收体系、原子取证门禁与授权方案 A 受控发布 | `P0` | `0✅ / 3🧪 / 1🟡 / 0❌ / 0🚫 / 0⏸️` | 0 | `DEV-706(E1)`, `DEV-902(🟡)`, `DEV-903` | [10-governance-acceptance-release.md](./specs/10-governance-acceptance-release.md) |
| **全项目汇总** | **10 大模块 · 50 项功能（不含已淘汰清单）** | — | **`0✅ / 44🧪 / 3🟡 / 0❌ / 0🚫 / 3⏸️`** | **0 个库未接线（已清零 12/12）** | **25 个竖切任务（Sprint 5–9）** | **当前真机独立验收通过 = `0 / 50`，候选产品诚实标 `UNVERIFIED`** |

*(精确机械核对：`0✅ + 44🧪 + 3🟡 + 0❌ + 0🚫 + 3⏸️ = 50` 项，12 个未接线库已全部接线，每项均直链至对应独立技术实现文档章节。)*

---

## 四、总需求开发项目管理总表（全 10 模块 · 50 项功能逐一落账）

### 模块 01 · 微内核、单事务 WAL、IPC 进程监管与安全出站底座（[查看完整技术规格](./specs/01-microkernel-wal-security.md)）

| 功能 ID | 功能名称 | 优先级 | 真实状态 `[库/运/UI/机]` | 核心功能介绍（含来源 REQ/ADR/BUG） | 第三方独立验收标准（正反例与硬红线） | 详细技术实现 |
|---|---|---|---|---|---|---|
| **`F01-01`** | 单事务 SQLite WAL 内核与 `ActionIntent` 8 态防崩溃状态机 | `P0` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 单事务写入 `Receipt + Event + ActionIntent(8态) + 4泳道Outbox`；WAL 前 `0600` 与关闭前 `PRAGMA optimize`；副作用派发前先 `fsync` 落盘 `Dispatching` + 单写者 `lease_epoch` 校验；崩溃恢复为 `Unknown` 移交前端人工处置零自动重放（`REQ-002/003/010`, `ADR-003`） | **`A02` / `CORE-02`**：`Dispatching` 后 `SIGKILL` 崩溃重启恢复 `Unknown`/`Unresolved`，重复执行 = `0`；过期/旧 `lease_epoch` 僵尸派发 = `0`；10 并发同 `action_id` 执行 = `1` | [M01 §2.1](./specs/01-microkernel-wal-security.md#f01-01) |
| **`F01-02`** | 绕开数据库的直连物理急停与进程组协同强停 | `P0` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 无锁原子急停绕开 SQLite 独占写锁直连硬件与子进程组强停（HyperDive 释键 + 模型/PTY/浏览器/语音强停 + 立即停播），永不自动复位（`REQ-093/112`, `ADR-004`） | **`A01` / `DESK-05`**：SQLite 持独占长写事务期间触发急停，单测 `<20ms` / 真机 P95 `≤20ms` 阻断派发；无人工确认令牌无法复位；复位后旧 `epoch` 动作永不复活 | [M01 §2.2](./specs/01-microkernel-wal-security.md#f01-02) |
| **`F01-03`** | 唯一出站脱敏通道（`EgressClient`）与两层 OS 网络边界 | `P0` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 全仓唯一受控外发口；NFKC/零宽/3 对齐 Base64 活密钥扫描 + 46 正则/Luhn/bech32 + 1MiB Fail-Closed + PEM 整包丢弃 + 哈希链 `egress_receipts` + Tier-1 断网 Seatbelt / Tier-2 白名单（`ADR-015`, `SN-BUG-001/002`） | **`A10.1–A10.4`**：绕过 `EgressClient` 静态扫描 100% 红灯；Tier-1 沙箱外连必返 `EPERM`；3 偏移 Base64 活密钥与 PEM 100% 阻断；篡改哈希链 100% 检出 | [M01 §2.3](./specs/01-microkernel-wal-security.md#f01-03) |
| **`F01-04`** | Rust 进程内 `tree-sitter-bash` 双轴护栏与 4 重软链编辑冻结 | `P0` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | AST 解析命令双轴极性（`HIGH` 硬拒不暴露开关 / `MEDIUM` 询批 / `guardUnavailable` 无人值守硬拒）+ 4 重软链路径冻结 + 16B 随机 `Owner Token`，全量接入 `workspace/freeze`、`workspace/write`、`git/undo`、`pty/write` 与前端冻结面板（`ADR-014`） | **`A11`**：`rm -rf /`、子壳逃逸、解析器故障无人值守 100% 硬拒；`link/..` 词法物理不一致、删除外部软链与错 Owner 释放 100% 拦截 | [M01 §2.4](./specs/01-microkernel-wal-security.md#f01-04) |
| **`F01-05`** | 进程组监管（`ProcessSupervisor`）、`SafeRepoPath` 与 4 泳道 WS 可观测流 | `P0` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | `setsid`/`killpg` 强杀并核验 `ESRCH`（防 `<defunct>` 和复用 PID）；强类型拒绝 `/`/`$HOME`/iCloud；`127.0.0.1` + Bearer + `last_seq` 增量续传 + 控制泳道 `Stop` 抢占 `Steer`（`REQ-028/039/059..060`, `Playbook §12`） | **`CORE-01` / `E5`**：`done + exit 17`、重复/缺终态、关闭 stdout 挂起、取消后延迟写均判败且下游启动 = `0`；`/`/`$HOME`/iCloud 100% 拒收；非回环地址拒绝绑定 | [M01 §2.5](./specs/01-microkernel-wal-security.md#f01-05) |

---

### 模块 02 · HyperDive 4.0 独立桌面操控与自主视觉闭环（[查看完整技术规格](./specs/02-hyperdive-desktop-engine.md)）

| 功能 ID | 功能名称 | 优先级 | 真实状态 `[库/运/UI/机]` | 核心功能介绍（含来源 REQ/ADR/BUG） | 第三方独立验收标准（正反例与硬红线） | 详细技术实现 |
|---|---|---|---|---|---|---|
| **`F02-01`** | 独立无语音 `studio-hyperdive` 进程与 `0600` UDS 故障隔离 | `P0` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 独立进程零音频/零私 API，经 `0700`/`0600` UDS 通信，防超 100B 路径与父目录软链；崩溃/缺权零影响聊天/语音/设置；主进程退出 `1–2s` 内必回收（`REQ-230/239`, `BUG-144/149`, `SN-BUG-003`） | **`A06` / `R07` / `H09`**：`otool -L` 音频与私有框架链接 = `0`；杀掉 `studio-hyperdive` 后聊天/语音/设置 100% 正常；关 Studio 后 `≤2s` 零残留进程与窗口 | [M02 §2.1](./specs/02-hyperdive-desktop-engine.md#f02-01) |
| **`F02-02`** | `CaptureBroker` 按需采屏真值表与 Fail-Closed 先遮罩后 OCR | `P0` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 严格按 `(include_image, include_ocr)` 真值表按需单帧采窗；3 态敏感区探测（`verified_clear`/`masked`/`unverifiable`）；先像素遮罩后 OCR；30s 空闲与切模式即停流（`REQ-228/229`, `BUG-143`） | **`H07` / `H09` / `VOICE-04`**：`(false, false)` 采屏启动 = `0`；缺 AX/超时/截断输出未遮罩帧与 OCR = `0`；采屏前后窗口漂移丢弃该帧；空闲 30s 实测流停止 | [M02 §2.2](./specs/02-hyperdive-desktop-engine.md#f02-02) |
| **`F02-03`** | `ProcessIdentity`、四强类型坐标变换与 `InputController` 平滑操控 | `P0` | `🟡 部分完成（待真机实跑）` `[✓/✓/◐/✗]` | `p_starttime` 防 PID 复用 + 真实 `CGWindowID`；1×/2×/负坐标副屏仿射坐标；发送锁内复核焦点；`SmoothGlide` 鼠标滑移零键盘/剪贴板兜底；`0x05C7_D1FE` 动态释放票据保留未释键（`REQ-100/224/231/232/242`, `BUG-136`） | **`DESK-01/04/05` / `A03` / `H03–H06` / `R01/R03`**：切窗/遮挡/PID 复用错窗输入 = `0`；计算器纯鼠标平滑点击 `13578` 零键盘事件；`kCGEventMouseMoved` 屏内放行、越界/失焦硬拒；急停释放失败留残留可重试 | [M02 §2.3](./specs/02-hyperdive-desktop-engine.md#f02-03) |
| **`F02-04`** | WAL 视觉自主闭环（`VisionPlanner` + `visual-task` + 独立网页任务） | `P1` | `🟡 部分完成（四种后端、独立网页窗口与操作记录已接线；缺真机闭环）` `[✓/✓/◐/✗]` | 官方无工具 `Codex/ACP/Claude/Gemini` 看脱敏截图经 SQLite WAL 自主决策执行与操作后复查；`REQ-243` 独立可见网页窗口零 DOM/CDP 纯像素连续通关（`REQ-243`, `BUG-153`） | **`REQ-243` / `T-221`**：单一完整包无人工引导连续通关目标 3 关（推进 7–9 关），100% 窗内像素 + OS 键鼠，离线审计 `events.jsonl`/`chain.json`/帧序列单调无重复且 0 未确认释放 | [M02 §2.4](./specs/02-hyperdive-desktop-engine.md#f02-04) |
| **`F02-05`** | `PendingActionLedger` 跨线程确认与 `TaskGuards` 业务护栏接线 | `P0` | `🧪 待独立测试验收（真机点击未测）` `[✓/✓/◐/✗]` | 跨线程/跨项目/60s 过期/单次消费待确认账本（自由文本桌面写入强制人工确认防 `A03` 误写）；计算器多运算符/前导零/除零、Blender 未保存/弹窗暂停、Notes 无画布诚实拒答（`REQ-098/242`, `DESK-03/06/07/08`） | **`DESK-03/06/07/08` / `H08`**：模糊词 `"嗯"/"好的"`、错线程、过期确认均零派发；`2+3×4=14`、前导零暂停、除零拒答；Blender 未保存不丢；Notes 无画布 0 脏写 | [M02 §2.5](./specs/02-hyperdive-desktop-engine.md#f02-05) |
| **`F02-06`** | 原生 macOS 置顶无焦点悬浮胶囊（`HyperDive.app`）与三态权限引导 UI | `P1` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 纯公有 AppKit 独立 Helper（非抢焦 `NSPanel` 置顶胶囊、`⌘D`/`⇧⌘.` 热键、单槽位麦克风/停止切换、6 格音量条、实时字幕、开关联动显隐与退出必回收）+ 权限三态（`authorized`/`functional`/`active`）分项引导（`REQ-214/227/234/236/238/239`, `BUG-124/139/146..149`） | **`REQ-234/238/239`**：切到计算器/Blender 胶囊保持桌面置顶不抢焦点；麦克风单槽位状态准确；关 Studio `≤2s` 消失零残留；缺权明确指项且不阻塞普通聊天；零私 API / 零逆向 | [M02 §2.6](./specs/02-hyperdive-desktop-engine.md#f02-06) |

---

### 模块 03 · 统一模型网关、多账号隔离槽、真实回执与异步额度体系（[查看完整技术规格](./specs/03-model-gateway-accounts-quota.md)）

| 功能 ID | 功能名称 | 优先级 | 真实状态 `[库/运/UI/机]` | 核心功能介绍（含来源 REQ/ADR/BUG） | 第三方独立验收标准（正反例与硬红线） | 详细技术实现 |
|---|---|---|---|---|---|---|
| **`F03-01`** | 统一 `ModelRuntime` 网关、三档费用策略与协议合规红线 | `P0` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 所有厂商经统一 `ModelGateway` 调度，前置校验 `BillingPolicy`（默认 `SubscriptionOnly` / 赠额 / 显式付费 API）与 `EgressClient`；严禁凭据刮取与私有配额接口（`ADR-002`, `REQ-218`, `H10`） | **`H10` / `A10.2(Tier 2)` / `E3`**：`SubscriptionOnly` 下 100% 拒绝付费 API 与非白名单主机；代码与行为零 Keychain/`auth.json`/私有端点调用 | [M03 §2.1](./specs/03-model-gateway-accounts-quota.md#f03-01) |
| **`F03-02`** | 全厂商官方协议持久流式适配器矩阵（Codex / ACP / Claude / Gemini / REST） | `P1` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | Codex 单账号单进程 + 跨重启 `thread/resume` + 75% `thread/compact/start` + 发后 EOF 零重放；通用 ACP（`agy`/`gemini`，`session/load`/`session/set_model`/`session/cancel`）；**Claude Code 双向 `stream-json --permission-prompt-tool stdio`（Fail-Closed 拒 `control_request`）**；隔离流式 `custom_api`（`openai_compat`/`anthropic`/`gemini_api` SSE，`0600` 独立 Key、防 URL 伪造与 CRLF 注入、`SubscriptionOnly` 硬拒）（`REQ-042/088/218/219/222`, `BUG-130`） | **`REQ-218/219/222`**：发后断连零自动重放；重启后 `thread/resume` 成功续接上下文；所有厂商支持流式 `text_delta` 喂首句 TTS；`custom_api` Key `0600` 独立存放 | [M03 §2.2](./specs/03-model-gateway-accounts-quota.md#f03-02) |
| **`F03-03`** | 图形化多账号隔离槽、一键官方登录、`model/list` 与思考深度全链路透传 | `P1` | `🧪 待独立测试验收（Gemini 只能在终端登录；真实账号未测）` `[✓/✓/✓/✗]` | 3 端严格凭据目录隔离（`CODEX_HOME` + 根表 `file` 存储 `0600`、`AGY_PROFILE` + 独立 `HOME`/`GIT_CONFIG_GLOBAL`、`CLAUDE_CONFIG_DIR`、`GEMINI_CONFIG_DIR`、`custom_api` `0600` `api_key`）；洁净首启 0 账号、被动浏览 0 外部 CLI 调用；`GET/POST/DELETE /api/accounts`、官方登录（browser/device_code/terminal）与显式 `model/list`/`session/new`；**全量移除 `ReasoningEffort::Low` 硬编码**，全链路透传 `low/medium/high/max` 并硬禁 `persistent` 与无人值守 `max`（`REQ-030/087/089/140/150`, `BUG-053/121`） | **`VOICE-05` / `REQ-140/150`**：洁净首启 0 账号、被动浏览设置页外部 CLI 调用 = `0`；显式切换账号/模型/思考深度 100% 透传至子进程；无人值守 `persistent` 100% 拒绝 | [M03 §2.3](./specs/03-model-gateway-accounts-quota.md#f03-03) |
| **`F03-04`** | 协议能力感知的轮次级真实回执核验与终态/用量守恒 | `P0` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 区分锁定/请求/实证三字段；缺失标「模型未确认」禁回填请求或槽位名；同轮任一 `rejected/aborted` 永久污染终态；核验 `cache<=input`、流内与终态用量一致（`REQ-157/170/172/183/208/220/225`, `BUG-115/132/141`） | **`B03` / `C01` / `C05`**：先 `turn.rejected` 后 `turn.completed` 必判败；流内 `55+44` 终态 `5+4` 必拒并留已知成本；返回冲突模型/账号 100% 硬拦截 | [M03 §2.4](./specs/03-model-gateway-accounts-quota.md#f03-04) |
| **`F03-05`** | 异步防串号额度账本、`REQ-054` 失败归因与无限普通会话 | `P1` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 后台单飞 TTL（180s）/退避（600s）异步刷额度（对话热路径 `0ms` 阻塞）+ 3 信号隔离与身份指纹三明治防串号 + 3 级 `/api/quota`（Antigravity 双池 / Codex 5h & Weekly）+ 显式槽位 `StrictWait` 禁静默换号；`REQ-054` 失败归因（断网/缺依赖不降级不耗交接、自动升级默认关）；普通对话不继承工程 `RootTaskBudget` 硬上限（`REQ-007/026/054/160/217/218`, `BUG-126/127`, `ADR-019`） | **`B01` / `REQ-217/218`**：异步额度刷新同步阻塞 = `0ms`；跨号信号 100% 拒收；指定号耗尽暂停报错、静默切号 = `0`；普通会话连发高用量不中断，工程任务超预算即停 | [M03 §2.5](./specs/03-model-gateway-accounts-quota.md#f03-05) |

---

### 模块 04 · 离线连续语音引擎（Qwen3-ASR + Serena TTS）（[查看完整技术规格](./specs/04-offline-voice-pipeline.md)）

| 功能 ID | 功能名称 | 优先级 | 真实状态 `[库/运/UI/机]` | 核心功能介绍（含来源 REQ/ADR/BUG） | 第三方独立验收标准（正反例与硬红线） | 详细技术实现 |
|---|---|---|---|---|---|---|
| **`F04-01`** | 严格本地无网语音沙箱、零系统听写与外置资产保护 | `P0` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | Tier-1 Seatbelt 断网沙箱运行外部 `Qwen3-ASR` + `Serena`（不入主包）；零 Apple Speech/Siri/录屏依赖；核验 Serena 原声纹 SHA-256（`ad2e6138...`），缺本地模型清晰报错零云端回退（`REQ-178/197/215/242`, `BUG-122`, `ADR-006`） | **`VOICE-01` / `A06` / `A07(RC5)`**：拔网线/沙箱出网字节 = `0`；移除本地模型云端回退 = `0`；篡改 Serena 声纹 100% 拦截；主包不含权重与 `.venv`；录屏启动 = `0` | [M04 §2.1](./specs/04-offline-voice-pipeline.md#f04-01) |
| **`F04-02`** | 分阶段冷启动超时、按需预热 Serena 与 GPU→CPU 容灾 | `P1` | `🧪 待独立测试验收（真实显存耗尽未测）` `[✓/✓/✓/✗]` | 拆分协议 5s / 加载 30s / 首推 15s / 稳态 5s / TTS 45s 计时；进入连续语音异步预热 Serena（启动与听写不预热）；MLX/GPU 崩溃自动切 CPU 无损重放 PCM 缓冲，每 16 次清 Metal 缓存（`REQ-164/180/216/221`, `BUG-085/125`） | **`REQ-164/216/221`**：被动查状态启动 Python = `0`；首句冷加载期间不截断用户首句话；注入 GPU OOM 自动切 CPU 完整产出同一转写 | [M04 §2.2](./specs/04-offline-voice-pipeline.md#f04-02) |
| **`F04-03`** | 免提连续语音：VAD 自动切句、边说边出字实时转写与旋转段保护 | `P1` | `🧪 待独立测试验收（真人麦克风与桌面壳录音未测）` `[✓/✓/✓/✗]` | AudioWorklet 1.0s 环形预录 + 6 格音量条 + VAD 停顿自动切段 + 边说边出字无损流式上屏（预览零动作、终稿优先防 `asr_busy` 丢稿）+ 旋转段故障不断联 + 纯语气词/短噪声过滤 + 无麦提示 6s 自动消散（`REQ-117/118/181/237/238/241/242`, `BUG-125/133/147/151/152`） | **`VOICE-02` / `VOICE-03` / `REQ-241/242`**：说话中实时上屏且预览触发动作 = `0`；短噪声/`"嗯"`/回声提交 = `0`；单段失败后已确认下一段保持监听且失败段零重发；切项目/线程零串话 | [M04 §2.3](./specs/04-offline-voice-pipeline.md#f04-03) |
| **`F04-04`** | 首句极速流式播报、朗读层脱敏过滤与 `≤200ms` 精准打断 | `P1` | `🧪 待独立测试验收（机器高负载时朗读会断音；真人麦克风与扬声器未测）` `[✓/✓/✓/✗]` | 首句 `>=8` 字安全标点快吐 + `0.4s`/`0.65s` 流间隔 + `240ms` 预缓冲全文无缝串播；聊天保留 Markdown/表格/链接、朗读层自动剥离；禁朗读派单套话；插话 `≤200ms` 停播清空旧队且不进文字待发队列（`REQ-213/221/223`, `BUG-123/135`） | **`VOICE-02` / `R06` / `REQ-213/221/223`**：长回复从首句无缝播完至尾句（`underruns=0`）；Markdown 表格/URL 朗读剥离；插话实测停播 `≤200ms`，旧音频残留播放 = `0`，文字待发队列新增 = `0` | [M04 §2.4](./specs/04-offline-voice-pipeline.md#f04-04) |
| **`F04-05`** | `voice-check loopback` 静音闭环自检与多厂商统一语音会话 | `P2` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | Serena 静音合成固定句 → 16kHz PCM → 走真实生产 ASR 停止链路断言匹配（不代替真人麦实测）；语音与文字共享持久化会话与任意已选官方厂商流式输出（`REQ-179/197`, `R08`） | **`REQ-179/197` / `R08`**：`voice-check loopback` 零扬声器/零麦克风 I/O 下精确匹配文本且子进程洁净退出；切换 Codex/ACP/Claude 语音对话无需重启语音守护进程 | [M04 §2.5](./specs/04-offline-voice-pipeline.md#f04-05) |

---

### 模块 05 · 「搭档」通用总控、零关键词显式路由、持久化会话与多角色编排（[查看完整技术规格](./specs/05-partner-orchestrator-sessions.md)）

| 功能 ID | 功能名称 | 优先级 | 真实状态 `[库/运/UI/机]` | 核心功能介绍（含来源 REQ/ADR/BUG） | 第三方独立验收标准（正反例与硬红线） | 详细技术实现 |
|---|---|---|---|---|---|---|
| **`F05-01`** | 「搭档」(`partner`) 通用总控与四项独立高命中前置辅助 | `P0` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 默认通用总控，保留旧项目自定义；四项可独立勾选/关闭方式（推荐专业工作流 / 转换专业需求 / 引导提问 / 按原话执行）；三态分离（偏好/决定/执行）与中途改向级联失效；禁代批、禁改验收（`ADR-024`, `REQ-070..075/078`） | **`ADR-024` / `REQ-070/071`**：关闭全部建议按原话执行 0 降级；静音后重启/换模型不重放旧提议；中途改向自动作废旧审批；`can_self_approve=false` / `can_override_verifier=false` 硬锁 | [M05 §2.1](./specs/05-partner-orchestrator-sessions.md#f05-01) |
| **`F05-02`** | 零关键词确定性群聊路由、会话所有权与写权限闸门（`REQ-244`） | `P0` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 彻底废除关键词猜角色；严格 4 级确定性路由 `Direct > Explicit > Owner > TeamDefault(只读)`；线程持久化 `active_bot_id` & `write_granted`；未授权可写角强制 `plan` 只读；末行 `<<handoff>>` 确认卡绝不自动执行；5 模式群聊含真盲审 `independent` + `botSource` 降权（`REQ-244`, `BUG-154`, `T-222`, `ADR-010`） | **`R1–R8` / `A05` / `DESK-02`**：架构师聊「设计」不切设计师；40 条含关键词消息全留只读 `TeamDefault` 且路由 LLM = `0`；未点交接卡零文件写入；盲审验收官输入 0 工程师结论；加 5 步独立真机截图验收 | [M05 §2.2](./specs/05-partner-orchestrator-sessions.md#f05-02) |
| **`F05-03`** | SQLite 持久化多项目/多话题会话、Stop/Cancel 与 Queue/Steer | `P0` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 把 `unified_session` 与消息/线程/队列全量落入 SQLite；支持多项目切换、多话题 Threads、编辑/重生成/分叉、只读旁路追问 `⌘⇧K`；生成中 `Stop/Cancel`（`stopping→cancelled|stop_unknown`）与不杀进程 `Queue/Steer`（`REQ-036/041/043/098/153/169`；切项目后副作用目录错位 `SN-BUG-010` 已由 `DEV-FIX-001` 修复） | **`CORE-01` / `VOICE-03` / `REQ-041/153`**：重启 `studio-desktop` 全部项目/线程/消息/队列 100% 恢复；切项目/线程旧响应丢弃；点击 `Stop` 立即中止且 0 延迟写；队列恢复不重跑 LLM | [M05 §2.3](./specs/05-partner-orchestrator-sessions.md#f05-03) |
| **`F05-04`** | 自定义 Bot CRUD、渐进权限 `Plan/Ask/Auto` HITL 审批与技能/方法包治理 | `P1` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 自定义创建/编辑/删除 Bot（3D 形象/指令/模型）；`Plan / Ask / Auto` 渐进权限 + 交互式工具 HITL 审批卡（拒批零写入）；`MethodPackV1` 与 `.studio/skills/` `staged` 全文审批 + `ADR-013` 4 项静态账单校验（`REQ-035/044/046/135`, `ADR-013/024`） | **`GATE-01` / `A12` / `REQ-044/135`**：自定义 Bot 不可自批/越权；`Ask` 模式拒批/过期/错线程审批写入 = `0`；死技能、错角色 ID、超 UTF-8 字节/Token 上限 100% CI 阻断 | [M05 §2.4](./specs/05-partner-orchestrator-sessions.md#f05-04) |
| **`F05-05`** | 3 级自主循环控制、反回退 Checkpoint 与实时思考/工具时间轴 | `P1` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 接入 `handoff_and_loop.rs`：软提醒（含 19.4× 缓存失效观测）→ 连续 `>=2` 次同失败签名暂停与 `<150` 行清洁轮换 → 强停（无人值守 45m 上限）；反回退 Checkpoint（`Reversals` + `HEAD` 漂移强制 `Verify first`）；实时流式思考/工具时间轴 UI（`REQ-040/048`, `ADR-012/018`） | **`ADR-012/018` / `A05`**：注入连续 2 次同失败签名必停；`git HEAD` 变更后旧 Checkpoint 强制降级 `Verify first`；时间轴实时流式展示真实步骤与耗时 | [M05 §2.5](./specs/05-partner-orchestrator-sessions.md#f05-05) |

---

### 模块 06 · 开发工作台（Git 工作树/隔离撤销、持久化 PTY、跨厂商盲审、独立浏览器与 MCP）（[查看完整技术规格](./specs/06-workbench-git-pty-review-browser.md)）

| 功能 ID | 功能名称 | 优先级 | 真实状态 `[库/运/UI/机]` | 核心功能介绍（含来源 REQ/ADR/BUG） | 第三方独立验收标准（正反例与硬红线） | 详细技术实现 |
|---|---|---|---|---|---|---|
| **`F06-01`** | `GIT_QUARANTINE_PATH` 隔离检查点、并发编辑保护与对话先行撤销 | `P1` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 私有临时索引隔离捕获检查点、先回滚对话再恢复跟踪文件、保留未跟踪文件、拒绝外来 `index.lock`、防二次消费；补齐单文件 `stage-0 blob OID` 撤回（防并发编辑覆盖）与 Diff 行批注回送（`REQ-041/045/079/130/131`, `SN-BUG-004`, `SN-BUG-006..010` 已由 `DEV-FIX-001` 修复） | **`CORE-03` / `C07` / `C08`**：并发改文件后撤回必被拒并保新编辑；未跟踪保留率 100%；外来 `index.lock` 删数 = `0`；二次撤销返回 `409`；行批注锚点丢失显式报 `anchor_missing` | [M06 §2.1](./specs/06-workbench-git-pty-review-browser.md#f06-01) |
| **`F06-02`** | APFS `clonefile` 秒级 CoW 工作树与裸沙箱 `merge-tree` 冲突预检 | `P2` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | macOS `clonefile` 秒级零拷贝工作树 + 8 线程修补 `.git/index` + `planned` 路径重叠拦截 + 禁用 `.gitattributes` 裸沙箱 `git merge-tree --write-tree` 冲突预检 UI；严禁对脏目录 `rm -rf`（`REQ-061/130`, `ADR-017`） | **`C07` / `ADR-017`**：冲突分支预检 100% 检出冲突行且不污染活 `.git/index`；并发重叠路径注册返回冲突错误；工作树清理不误删未跟踪脏工作 | [M06 §2.2](./specs/06-workbench-git-pty-review-browser.md#f06-02) |
| **`F06-03`** | 持久化终端 `PtyHost`（BashGuard + WS 实时流式 + ANSI 渲染） | `P1` | `🧪 待独立测试验收（热重启不断连仅有库层骨架）` `[✓/✓/✓/✗]` | 持久化交互式 PTY 内置 `tree-sitter-bash` 403 硬守卫；升级为 WS 实时推流、窗口 `resize` 联动与轻量 ANSI / `libghostty-vt` 渲染及热重启不断连（`ADR-014`） | **`A11` / `CORE-03`**：正常命令交互读写实时无卡顿；高危破坏命令 100% 返 `403` 零执行；退出后 PTY 子进程组 0 残留 | [M06 §2.3](./specs/06-workbench-git-pty-review-browser.md#f06-03) |
| **`F06-04`** | 跨厂商全量 HEAD 结构化代码审查引擎（`±2` 行防幻觉 + 删导出守卫） | `P1` | `🧪 待独立测试验收（自动触发默认关闭，由用户打开）` `[✓/✓/✓/✗]` | `<=100` 生产行单通内联，大型/安全改动强制跨厂商全量 HEAD 盲审；每条阻断项核验磁盘 `±2` 行原文、单调收敛与 AST 删导出守卫；非空 `Blocker` 硬锁 `verdict=fail`（`REQ-032`, `ADR-016`, `E7`） | **`ADR-016` / `E7`**：幻觉引用 100% 剔除；同厂商复核返 `409`；删公开导出阻断窄 Diff 复审；非单调收敛报错；带 `Blocker` 无法签 `pass` | [M06 §2.4](./specs/06-workbench-git-pty-review-browser.md#f06-04) |
| **`F06-05`** | 按需独立 Profile 浏览器（`$B` ARIA `@eN` + 有头 `handoff`）与 L0–L3 视觉验收 | `P2` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 隔离无账号 Profile 浏览器 + 零 DOM 污染 ARIA `@eN` + 能力分级令牌 + 哨兵转义 + 有头 `handoff()` 人工接管登录 + L0–L3 渐进视觉与纯 Rust RGBA 差分；永久严禁窃取个人 Cookie/Keychain/DPAPI（`REQ-021/084`, `ADR-021`, `BUG-112`） | **`CORE-05` / `F13`**：个人 Chrome/Safari/Keychain 读写 = `0`；越权令牌、跨标签与系统弹窗盲点 100% 阻断；退出后 0 孤儿浏览器进程；无真实 Chrome 不得伪过 E2E | [M06 §2.5](./specs/06-workbench-git-pty-review-browser.md#f06-05) |
| **`F06-06`** | 安全 MCP 网关（权限封顶禁写 `Veto/Confirmed` + 凭据剥离代理） | `P2` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | MCP 服务端写记忆硬封顶 `Evidence/Hypothesis`（堵死 `mcp.rs:654` 提权）、容错剥离幻觉字段、补 `ToolAnnotations`；上游 MCP 代理全量过 `EgressClient`、剥离 OAuth 令牌、高危操作强制带外人工确认（`Hindsight`/`t3code` 审计） | **`A05` / `A10`**：MCP 客户端尝试写入 `Veto`/`Confirmed` 100% 被降级为人工待审或拒绝；模型上下文零上游 OAuth 令牌泄露；高危 MCP 调用缺带外确认执行 = `0` | [M06 §2.6](./specs/06-workbench-git-pty-review-browser.md#f06-06) |

---

### 模块 07 · 权限隔离双层记忆与一键开放导出（换得走）（[查看完整技术规格](./specs/07-memory-portability.md)）

| 功能 ID | 功能名称 | 优先级 | 真实状态 `[库/运/UI/机]` | 核心功能介绍（含来源 REQ/ADR/BUG） | 第三方独立验收标准（正反例与硬红线） | 详细技术实现 |
|---|---|---|---|---|---|---|
| **`F07-01`** | Phase 1 权限隔离 SQLite FTS5 + CJK 增量记忆核（可删正文与审计分离） | `P1` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 增量 FTS5 + CJK 二元分词（禁全表删建）、`HARD VETO` 硬排除、每仓信任三态、跨仓 `trusted` 白名单、10 行 `OwnerCard`、`supersedes`/TTL、物理擦除正文+FTS+缓存仅留脱敏 `deletion_audit`（`REQ-035/046/072/081/086/101`, `ADR-011`） | **`A07` / `C09`**：撤回/删除/否决后重建索引或换模型召回率 = `0%`、FTS 行数 = `0`；`deny` 仓零读写、`read_only` 仓拒写；超 10 行 Owner 卡拒收；活密钥写入 100% 脱敏 | [M07 §2.1](./specs/07-memory-portability.md#f07-01) |
| **`F07-02`** | 6 条实证 Coding-Agent 记忆自动注入与 `.studio/memory-pages/` `0444` 镜像 | `P1` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 对话前按权限与「独立视角/关闭个性化」开关自动召回注入（合成用户段保 KV-Cache、不列标题、压缩后重注、隐匿 RRF）+ 进程内实时同步 `0444` 只读 Markdown 镜像供外部 CLI 读取（`REQ-072/081`, `Hindsight` 审计） | **`REQ-072/081` / `A07`**：关闭个性化后个人偏好注入 = `0%` 且项目硬约束 100% 保留；压缩后下轮重注硬红线；镜像文件全 `0444` 只读且无秘密泄露 | [M07 §2.2](./specs/07-memory-portability.md#f07-02) |
| **`F07-03`** | 一键开放导出与跨项目离线导入（`export-portable`，换得走） | `P1` | `🧪 待独立测试验收（导入只核对摘要，无签名）` `[✓/✓/✓/✗]` | 导出人与机器双可读开放包（`manifest.json` 全 SHA-256 + 决策/事实/方法包，默认 0 秘钥/0 聊天/0 本机路径，`0444`）+ 三类独立同意范围 + 断网跨项目一键导入验签（`REQ-075`, `T-55`, `ADR-024`） | **`REQ-075` / `T-55`**：篡改包内任一字节导入 100% 拒收；含 `AGPL`/秘钥导出 100% 阻断；断网脱钩原厂商后在项目 2 完整复原决策与方法 | [M07 §2.3](./specs/07-memory-portability.md#f07-03) |
| **`F07-04`** | 记忆地图 HiDPI Canvas 2D 可视化与召回溯源调试器 | `P2` | `🧪 待独立测试验收（6,000 边性能未测）` `[✓/✓/✓/✗]` | 列表/时间线/Canvas 2D 关系图三视图 + 召回溯源面板（展示命中来源与忽略原因）+ 仓信任/Owner 卡/删除审计/独立视角开关 UI（`REQ-086`, `Hindsight` 审计） | 6,000 边内交互不卡顿；展示每条命中来源与忽略原因；一键「存为 `Hard Veto` / 物理删除」实时生效 | [M07 §2.4](./specs/07-memory-portability.md#f07-04) |
| **`F07-05`** | Phase 2 本地 CPU ONNX 向量/重排与异步结构化整合 | `P3` | `⏸️ 延后（Deferred）` `[✗/✗/✗/✗]` | 仅在 `<$25` Stage-0 烟测与冻结评测集实证净胜 Phase 1 超越 `k=1` 噪声地板后，经 `Seam 4` 接入 Rust `ort` CPU ONNX；永久禁 `pg0`/PyTorch MPS/CC BY-NC `jina-mlx`（`ADR-011` v2.4） | **`F14`**：未通过 Stage-0 实证前不得默认启用；冻结集 Trap-First 裁判 0 容忍被否决事实复活；零 `pg0`/`torch`/`jina-mlx` 依赖 | [M07 §2.5](./specs/07-memory-portability.md#f07-05) |

---

### 模块 08 · Grok Build v2 前端工作台与原生 WRY 桌面壳（[查看完整技术规格](./specs/08-studio-ui-desktop-shell.md)）

| 功能 ID | 功能名称 | 优先级 | 真实状态 `[库/运/UI/机]` | 核心功能介绍（含来源 REQ/ADR/BUG） | 第三方独立验收标准（正反例与硬红线） | 详细技术实现 |
|---|---|---|---|---|---|---|
| **`F08-01`** | Grok Build v2 视觉规范、零原生 `<select>` 与 3D Canvas `Lumicore` 头像 | `P2` | `🧪 待独立测试验收（桌面壳内显示未测）` `[✓/✓/✓/✗]` | 无外边距 3 栏 + 14 组纯黑/纯白 Token + 6 级离散字阶 + 全量 Portal `CustomSelect` + 统一 `6px` 连续渐变 `QuotaBar` + 100% `24×24` SVG 零 Emoji + 120fps 分栏拖拽 + 3D `Lumicore` 头像引擎（0 任务休眠防 `BUG-119` 卡顿）（`DES-001`, `REQ-037/052/088/089/114/132/162`） | **`E1` / `BUG-119`**：AST 静态检 0 原生 `<select>`、0 非法字阶、0 Hooks 违序；切页横向偏移 = `0.00px`；0 任务静止与隐藏页 8s 内 Canvas `clearRect` = `0`、网络轮询 = `0` | [M08 §2.1](./specs/08-studio-ui-desktop-shell.md#f08-01) |
| **`F08-02`** | 旗舰聊天舞台：Markdown/多模态、实时思考时间轴、左置 3 级选型与 `/` 命令 | `P1` | `🧪 待独立测试验收（⌘F 只搜当前话题，没有跨话题搜索）` `[✓/✓/✓/✗]` | `MarkdownView`（高亮/KaTeX/Mermaid/链接预览）+ 图片多模态拖拽 + 折叠思考/工具时间轴 + 诚实名牌（`账号·实证模型·深度`）+ 编辑/复制/重生成/分叉 + 左侧圆点导航 + 左置「发送给」+ 3 级模型/深度选型 + `/`/`@` 补全 + 虚拟列表（`REQ-040/042/045/048/052/088`, `BUG-097`） | 流式消息行 `0s` 入场动画；中文输入法回车不误发；缺模型回执必显「模型未确认」禁显槽位名；多模态图片正确透传至上游协议 | [M08 §2.2](./specs/08-studio-ui-desktop-shell.md#f08-02) |
| **`F08-03`** | 4 组 10 页全屏设置、`.studio/` 7 支柱项目中心与中英双语切换 | `P2` | `🧪 待独立测试验收（自动选模型只用虚构数据测过，真实排行榜要用户的密钥；服务端回复在英文界面仍是中文）` `[✓/✓/✓/✗]` | 4 组 10 页全屏开放发丝线设置页（应用/账号与额度/模型与编程/运行与诊断，含 Bot 96px 3D 舞台）+ `.studio/` 7 支柱项目中心（规则/任务/计划/设计/文档/技能/记忆）+ 全链路 ZH/EN 双语切换（`REQ-024/034/050/051/088/089/163`） | **`REQ-163` / `REQ-024`**：原生 `<dialog>` 焦点陷阱完好，内层下拉先响应 `Esc`，关模态焦点回原触发器；切 10 页 0 崩溃 0 横向跳动；中英切换无截断无残码 | [M08 §2.3](./specs/08-studio-ui-desktop-shell.md#f08-03) |
| **`F08-04`** | 右侧实时产物预览（`17421` CSP 隔离）、点选批注与 Split Diff | `P2` | `🧪 待独立测试验收（只在 Chrome 测过，桌面壳未测）` `[✓/✓/✓/✗]` | 独立只读端口 `17421` 严格 CSP（`connect-src 'none'`）实时产物预览（预览/源码/视口切换/DOM 点选批注 `<!-- ak-roi -->`/控制台日志）+ Diff `Unified/Split` 切换与行批注（`REQ-013/027/045/050`） | `17421` 页面无法访问控制 Token 或 `/api/*`；HTML/SVG/图片/Markdown 产物第 1 轮即可实时预览；Diff 点选行批注精准绑定路径与行号 | [M08 §2.4](./specs/08-studio-ui-desktop-shell.md#f08-04) |
| **`F08-05`** | 原生 `studio-desktop` 壳加固（单实例/选目录/脱敏日志/退避重启/通知） | `P1` | `🧪 待独立测试验收（真实窗口、菜单和选目录对话框未在屏幕上检查）` `[✓/✓/◐/✗]` | `~3MB` 轻壳补齐：单实例唤醒锁、`rfd` OS 原生选目录切换项目、后端脱敏轮转日志 `sidecar-studio.log`（`0700`/`0600`）、`reaped` 防复用 PID、300s 内最多 3 次退避自愈 + 握手校验 + 故障横幅重试按钮、3 端系统通知（`REQ-047/108/147/148/226`, `BUG-140`） | **`H11` / `R04` / `R05` / `SHIP-02`**：连续运行 `600s` 切页 0 僵尸 0 `Load failed`；`SIGKILL` 自有 `studio-server` 后日志落盘、自动恢复且零重放；绝不借用或误杀外部实例；`Cmd+Q` 100% 回收子进程树 | [M08 §2.5](./specs/08-studio-ui-desktop-shell.md#f08-05) |

---

### 模块 09 · 跨厂商盲测竞技场（Arena）、效率实证对照与离线演进（[查看完整技术规格](./specs/09-arena-evals-ablation.md)）

| 功能 ID | 功能名称 | 优先级 | 真实状态 `[库/运/UI/机]` | 核心功能介绍（含来源 REQ/ADR/BUG） | 第三方独立验收标准（正反例与硬红线） | 详细技术实现 |
|---|---|---|---|---|---|---|
| **`F09-01`** | 跨厂商并发盲测竞技场（`concurrent_arena` 接线 + UI） | `P2` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 2–4 个异构模型在 APFS 隔离工作树并发同题竞技，磁盘全证据 + 防污染绊线 + `None != 0` 裁判聚合 + `k=1` 噪声标注 + 非破坏性 `apply_arena_winner`（`REQ-085`, `CORE-04`, `ADR-020`） | **`CORE-04` / `A12`**：默认并行高压连续 3 轮通过（30s 超时 + 真实重叠时间），跨工作树污染 = `0`；裁判崩溃记 `UNVERIFIED/None` 绝不计 `0` 或 `PASS` | [M09 §2.1](./specs/09-arena-evals-ablation.md#f09-01) |
| **`F09-02`** | 同条件效率对照与「搭档」5 项实效账本（`REQ-076` / `T-29.3` / `T-56.2`） | `P2` | `🧪 待独立测试验收` `[✓/✓/✓/✗]` | 持久化 `efficiency_trials`，合并活跃人工分钟，失败保留分母，0 交付报「本组未交付」，缺测报 `unknown`，三路消融“删步骤”测试并在真实外部项目跑通成对对照（`REQ-076..079`, `T-29.3/56.2/57.2`, `ADR-024`） | **`REQ-076`**：混合成功/超时/取消/缺账单/模拟/重复回调，失败留分母、重复结算 = `1`、模拟与真实隔离、0 交付不报 `0`；简单任务对照组无明显拖慢 | [M09 §2.2](./specs/09-arena-evals-ablation.md#f09-02) |
| **`F09-03`** | `studio-next` 独立保留任务盲态文本消融（`A/B/C` + 删除测试） | `P3` | `⏸️ 延后（待真实保留任务就绪）` `[—/—/—/✗]` | 固定 `E1–E8` 门禁下对 A（全量）/ B（仅领域）/ C（仅 ~1.15KB 最小根指令）跑 3×3 隔离盲态消融，异构裁判评双盲 diff 与压测结果，重复失败转代码门禁而非散文（`ADR-023`, `prose_to_code_ablation` v2.5） | 剥离分支/SHA/自述；审计 transcript 区分真实读取与死挂载；统计置信不足先扩样不草率删；`>=2` 次复现缺陷必转 lint/test | [M09 §2.3](./specs/09-arena-evals-ablation.md#f09-03) |
| **`F09-04`** | Stage 2A/2B 自适应调度、离线 `harness2` 与可逆 RSI（Batch C/D） | `P3` | `⏸️ 延后（Post-Tier-3 冻结）` `[✗/✗/✗/✗]` | `REQ-057/058` 外部+本地 `K/(K+N)` 衰减融合与 UCB 低风险试用、`REQ-074` 默认关闭可逆 RSI、离线 `harness2` `INV`/`DOM` 演进、`REQ-080/082/083` 后台批量签收与脚本化沉淀（严格冻结至 Batch A/B 实证后） | 候选举凡尝试改裁判/权限/预算/保留集 100% 物理拒绝；仅限离线运行绝不进日常回合；无净收益自动停用回退 | [M09 §2.4](./specs/09-arena-evals-ablation.md#f09-04) |

---

### 模块 10 · 六职责独立验收体系、原子取证门禁与授权方案 A 受控发布（[查看完整技术规格](./specs/10-governance-acceptance-release.md)）

| 功能 ID | 功能名称 | 优先级 | 真实状态 `[库/运/UI/机]` | 核心功能介绍（含来源 REQ/ADR/BUG） | 第三方独立验收标准（正反例与硬红线） | 详细技术实现 |
|---|---|---|---|---|---|---|
| **`F10-01`** | 六项治理职责（`A/M/B/C/D/E`）物理隔离与三类独立判定体系 | `P0` | `🧪 待独立测试验收（待独立 D 复核）` `[✓/✓/—/✗]` | 物理隔离独立验收仓 `../studio-next-acceptance`（`56a5cbb67d5a`）；分别独立输出验收工具 / 候选产品 / 发布授权三类结论，`FAIL > UNVERIFIED > PASS`；3 档风险触发组合（`PLAN-003`, `REQ-097`, `ADR-007/009`） | **`GATE-01/02`**：`B` 身份篡改规则/证据/触发发布 100% 拒绝；184 证据异常 + 288 方案 A 组合仅 1 组合放行；总纲 4 层校验 + 21/21 故障注入全拦截 | [M10 §2.1](./specs/10-governance-acceptance-release.md#f10-01) |
| **`F10-02`** | 反漏检原子取证测试器（`git_probe`）与 `E1–E8` 自动化代码门禁 | `P0` | `🧪 待独立测试验收（E1 已由 DEV-706 补齐，植入自测 28 项）` `[✓/✓/—/—]` | `O_NOFOLLOW` 测试前后树指纹防 TOCTOU、`tests_ran==0 → ZERO-RUN`、逐文件 `sh -n`、禁 `bool` 充 `int`、禁覆盖首败、4 摘要 `Hermetic` 复用边界、`E2–E8` 15 项植入自测（`BUG-105/113`, `ADR-017/023`） | **`GATE-03/04/05` / `A11/A12`**：未知/空/忽略套件非零退出；测试中途改文件判 `STALE`；15/15 植入反例（含 AGPL/CC BY-NC/Keychain/`CI=1`/`--skip-verify`/冗余注释/缺反例契约/音频录屏交叉）100% 红灯 | [M10 §2.2](./specs/10-governance-acceptance-release.md#f10-02) |
| **`F10-03`** | 固定本地受信代码签名与跨版本 macOS TCC 保活打包 | `P0` | `🟡 部分完成（完整应用包可构建并启动；已用本地证书签名；用户确认换到另一个构建后授权仍在；带权限的真实操作未测）` `[✓/◐/◐/✗]` | 绝不静默改系统信任库；由用户选 Apple Developer ID 或专用持久化本地签名证书，由内而外统一签主包、`studio-server`、`studio-hyperdive` 与 `HyperDive.app` Helper，动态同步版本号与 commit（`REQ-235`, `BUG-145`） | **`R02` / `SHIP-01/02`**：两个不同内容构建连续覆盖安装后，辅助功能/录屏/输入监控/事件发送 4 项 TCC 100% 保持可用免重授；无源码洁净环境拉起验证通过 | [M10 §2.3](./specs/10-governance-acceptance-release.md#f10-03) |
| **`F10-04`** | 授权方案 A 五项硬前提、受控安装与 6 场景原子回滚执行器 | `P0` | `🧪 待独立测试验收（隔离演练通过，待 DEV-903 实机 Tier-3）` `[✓/✓/—/✗]` | `studio-release-exec` 代码硬锁方案 A 五项前提 + 7 项 `ArtifactBundleHashes` 四联核验；安装前 `⌘Q` 优雅退出 + 备份三清单；断电/启动失败/迁移失败 100% 自动回滚（`ADR-007`, `REQ-010/097/114`, `SHIP-03`） | **`GATE-06` / `SHIP-03` / `A08/A09`**：任换单组件旧证据 100% 失效；`UNVERIFIED`/`FAIL` 对 `/Applications/` 写入 = `0`；6 场景隔离回滚演练（含中途断电、启动失败、迁移失败、幂等重放）100% 恢复旧版 | [M10 §2.4](./specs/10-governance-acceptance-release.md#f10-04) |

---

## 五、显式淘汰、被替代与永久禁止清单（防旧坑复活）

| 条目 / 来源 | 最终裁决 | 原因与替代去向 |
|---|---|---|
| 旧 HyperDive v1–v3 引擎（3.6 万行）、正则/同音词桌面路由（`A03/A08` 旧语法 `T-87/95/104/107/108/120/135/155/170/180/191/218`）、固定计算器快路径、`NSWorkspace` 直启应用、常驻 1 FPS 共享、单句自动关麦 | **🚫 淘汰 / 被替代** | 已被 `REQ-242`、`REQ-243`、`ADR-010` 与 `studio-next` HyperDive 4.0 WAL 视觉自主闭环彻底替代 |
| 关键词/子串群聊角色路由（`resolve_mentioned_bots*`、`coordinators-roster.md:346`、`gstack` 1,462L 技能路由） | **🚫 永久淘汰** | 导致 `BUG-154` 写权限越权与大量误路由，由 `F05-02`（`REQ-244` 零关键词会话所有权 + 显式交接）替代 |
| `Studio Core` vs `Full` 双发行版拆分（`edition.rs`、`apps/studio-core`、`T-123/129/136/145/152/168`） | **🚫 淘汰** | 唯一完整版 `studio-next`，通过物理进程与 `ADR-022` 边界隔离故障，不再维护两套应用 |
| 主包内嵌语音权重与 Python `.venv`（5.18 GB 膨胀，`T-151`）& Apple 听写云回退 | **🚫 淘汰** | 永久外置语音模型与 `.venv`（`REQ-215/242`），本地模式零 Apple Speech/Siri 依赖 |
| `--bind-lan` 局域网手机扫码审批（`REQ-029`）、Electron 壳、`pg0` + Python + PyTorch 内嵌、PyTorch MPS、112MB 本地 ONNX 注入分类器、旧 Magpie 5 标签页（`REQ-025`） | **🚫 永久淘汰** | 攻击面过大 / 内存膨胀泄漏 / 低精度误报 / 已被 Grok Build v2 取代 |
| `tarobird`（`AGPL-3.0`）源码复制、`jina-mlx`（`CC BY-NC-4.0`）、OpenMausBot `enterprise/`、刮取 Keychain/DPAPI/`auth.json`/`state.vscdb`/浏览器 Cookie/私有配额端点、伪造第一方 UA、未授权 `*_BASE_URL` 劫持、逆向 OpenAI Skydive（REA）、无人值守 `persistent` 深度、`CI=1` 单独绕审批、`--skip-verify` 安装 | **🚫 宪法永久禁止** | 由 `scripts/ci_gates.py`（`E2/E3/E5/F1..F15`）与 `studio-next-acceptance` 代码硬拦截 |

---

## 六、实干补齐路线图、修改留痕与用户驳回重梳闭环（完整 25 任务见 [DEV_EXECUTION_PLAN.md](./DEV_EXECUTION_PLAN.md)）

> **铁律**：每完成一个 `DEV-NNN` 竖切任务，必须同步修订本总表 + 对应 `docs/specs/NN-*.md` + [DEV_EXECUTION_PLAN.md](./DEV_EXECUTION_PLAN.md) + [CHANGE_TRACE_LOG.md](./CHANGE_TRACE_LOG.md) 并标记为 **`🧪 待独立测试验收`**；只要用户或独立验收官实测出任何问题，**立刻翻转标记为 `🚫 不可用（用户实测驳回 · 待重梳）`**，建 `REJ-NNN` 留痕与 `SN-BUG-NNN` 缺陷反例，强制重新梳理规格书并派生返工任务 `DEV-FIX-NNN`，修复加测后方可重回 `🧪 待独立测试验收`。

| 阶段 | 详细任务拆解（点击跳任务总表） | 目标纳入的功能 ID | 硬验收出口（不达标不进下一阶段） |
|---|---|---|---|
| **Sprint 5 · P0 底座真接线与持久化会话** | [`DEV-501..505`](./DEV_EXECUTION_PLAN.md#sprint-5)（5 任务） | `F01-01..05`（消灭 5 个未接线冰川库）、`F05-01..03`（`partner` 四方式、`REQ-244` 零关键词路由 + 写闸门 + 末行交接卡 + `independent` 真盲审、SQLite 多项目/多话题持久化 + `Stop/Cancel` + `Queue/Steer`） | 重启对话 100% 不丢；`R1–R8` 全绿；`egress_receipts` 真实落库；`FreezeBoundary` 与 `ProcessSupervisor` 实跑生效；`studio-server` 0 内存孤岛消息；全部标 `🧪 待独立测试验收` |
| **Sprint 6 · 全厂商官方网关、多账号槽与额度** | [`DEV-601..604`](./DEV_EXECUTION_PLAN.md#sprint-6)（4 任务） | `F03-01..05`（`ModelGateway` 统一调度、`Claude stream-json` / `Gemini CLI` / 隔离 `custom_api`、多账号隔离仓 + `model/list` + 删除 `effort: Low` 硬编码 + 异步防串号额度 + `C01/C05` 守恒） | 4 厂商流式通道实跑；洁净首启 0 账号 0 外部 CLI 调用；异步额度 0ms 阻塞对话；`B01/B03/C01/C05` 反例全拦截；全部标 `🧪 待独立测试验收` |
| **Sprint 7 · 搭档协作完备、工作台、记忆注入与旗舰 UI** | [`DEV-701..708`](./DEV_EXECUTION_PLAN.md#sprint-7)（8 任务） | `F05-04..05`（自定义 Bot、HITL 审批、循环控制、Checkpoint、思考时间轴）、`F06-01..06`（单文件撤回/行批注、APFS CoW、`PtyHost` WS 推流、自动跨厂商全量 HEAD 盲审、独立 Profile 浏览器、安全 MCP）、`F07-01..04`（6 规则自动注入、`0444` 实时镜像、离线导入、记忆地图 UI）、`F08-01..04`（Grok Build v2、零 `<select>`、`Lumicore` 3D 休眠、`MarkdownView`/多模态、10 页全屏设置、7 支柱项目中心、`17421` 实时预览、双语）、`F09-01..02`（Arena + 效率账本 UI）、`F10-02`（`E1` AST 门禁） | 前端全量通过 `E1` AST（0 原生 `<select>`、6 级字阶、0 Hooks 违序、0px 切页偏移）；`BUG-119` 空闲 0 重绘 0 轮询；跨厂商自动盲审、独立浏览器、Arena 与记忆注入端到端闭环；全部标 `🧪 待独立测试验收` |
| **Sprint 8 · 免提连续语音 + 原生悬浮胶囊 + 桌面壳加固** | [`DEV-801..805`](./DEV_EXECUTION_PLAN.md#sprint-8)（5 任务） | `F04-01..05`（Serena 声纹 SHA-256、分阶段超时、预热 Serena、GPU→CPU 容灾、VAD 免提连续语音、边说边出字实时上屏、全文逐句播报、`voice-check loopback`）、`F02-05..06`（`PendingAction`/`TaskGuards` 接线 + 独立 `HyperDive.app` 原生置顶无焦点悬浮胶囊 + 三态权限引导）、`F08-05`（`studio-desktop` 单实例/选目录/脱敏日志/退避自愈/通知） | 边说边出字实时转写且预览零动作；全文无缝 Serena 流式播报 + `≤200ms` 打断；切计算器/Blender 悬浮胶囊系统级置顶且关 Studio `≤2s` 回收；`SIGKILL` 后端自动恢复 0 僵尸；全部标 `🧪 待独立测试验收` |
| **Sprint 9 · 真机闭环打穿、受信签名与 Tier-3 移交** | [`DEV-901..903`](./DEV_EXECUTION_PLAN.md#sprint-9)（3 任务） | `F02-03..04`（Claude/Gemini 视觉扩展、真实计算器 `13578` 平滑鼠标 + `REQ-243` 独立网页窗口连续 3 关通关）、`F10-01/03/04`（用户选定受信签名证书、两构建覆盖保活 TCC `R02`、全量 39 主项/46 检查点移交异构 `C/D/E`） | 由独立异构 `C/D/E` 会话与用户实测完成全部真机黑盒取证与四联核验，满足方案 A 五项硬前提后才允许升级为 `✅ 独立验收通过` 并受控安装至 `/Applications/` |
