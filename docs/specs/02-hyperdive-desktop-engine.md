# 模块 02 技术规格书：HyperDive 独立桌面操控与自主视觉闭环

> [K385 变更与验收范围](../traces/V51-K-001.md#k385) · 现行 K 分支在 Studio 内独立规划。跨应用须重新绑定前台窗口，观察只限核实后的可见窗口。下文早期单窗口版本的状态仅供追溯。
>
> 当前行为见 [执行循环](../../crates/hyperdive/src/desktop_brain.rs)、[导航反馈](../../crates/hyperdive/src/desktop_brain/navigation.rs) 与 [证据复核](../../crates/hyperdive/src/evidence.rs)。截屏未通过隐私检查时不得交给模型。重复输入时改为单步，滚动后必须重看，完成需关联到实际派发并复核的画面。

> **返回总表**：[MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md](../MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md)
> **架构归属**：`ADR-022` 冰川层深模块 2（物理操控与急停安全体）+ 深模块 3（`CaptureBroker` 隐私采屏闭环）+ `Seam 2 (DesktopBrain ↔ DesktopBody)`
> **原始核实基线**：`studio-next@7623e9217fc2`（`sprint4-vision-review-ui-v1`）
> **关联历史需求与缺陷**：`REQ-091..095`, `REQ-100`, `REQ-102`, `REQ-112`, `REQ-115`, `REQ-121..122`, `REQ-137`, `REQ-194`, `REQ-214`, `REQ-223..224`, `REQ-226..243`, `BUG-071..098`, `BUG-106`, `BUG-120`, `BUG-124`, `BUG-134`, `BUG-136..139`, `BUG-142..153`, `SN-BUG-003`；`ADR-003`, `ADR-004`, `ADR-005`, `ADR-010`
> **关联验收项**：`DESK-01..08`, `A03`, `A04`, `A06`, `H01..H12`, `R01..R08`

---

## 1. 原基线代码与接线状态

| 模块 / 文件 | 代码规模 | 已有契约测试 | 当前运行时接线状态 | 真实缺口 |
|---|---:|---|---|---|
| `crates/hyperdive/src/{capture_broker,coords,process_identity,input_controller,macos_driver}.rs` + `native/hyperdive_macos_driver.m` | 2,799 行 | 14/14 正反例 PASS | 已编入 `studio-hyperdive` 独立进程，`otool -L` 确认零音频/零私有框架 | 尚未在真实 macOS 桌面完成交互式真机实跑（计算器 `13578`、Blender、Notes、多屏负坐标、焦点抢占、物理急停实测） |
| `crates/hyperdive/src/{desktop_brain,vision_planner,uds_daemon,main}.rs` | 1,632 行 | 6/6 正反例 PASS | 已接入 `studio-hyperdive serve` (`0600` UDS) 与 `studio-hyperdive visual-task` CLI + `studio-server` | `visual-task` 仅跑过 `--dry-run` 与 mock；**尚未在真实网页/桌面任务跑通非 dry-run 闭环**；`vision_planner` 需补 `Claude` / `Gemini` 视觉后端与 `REQ-243` 独立网页窗口任务模式 |
| `crates/seams/src/pending_action.rs`（原在 `hyperdive`） | 348 行 | 契约 2 项，接线契约见 `desktop_gate_contract.rs` | **`WIRED`（`DEV-804` ①）** | 真机点击未测 |
| `crates/seams/src/task_guards.rs`（原在 `hyperdive`） | 660 行 | 契约 5 项 | **`WIRED`（`DEV-804` ①）** | 括号、百分号和「2 除 4」不核对结果；画图和换场景靠词语判断；Blender 启动画面读不到 |
| 原生 macOS 置顶无焦点悬浮胶囊 (`HyperDive.app` Helper) | **0 行** | 无 | **❌ 未完成** | 当前前端 [App.tsx](../../apps/studio-web/src/App.tsx) 仅有网页内部 `<div>` 浮条，切到计算器/Blender 后不可见；缺少原生 `NSPanel` 置顶胶囊、`⌘D`/`⇧⌘.` 全局快捷键、单槽位麦克风/停止按钮、6 格音量条与随主程序退出自动回收 |
| 权限三态自检与一键按需引导 UI | 部分（仅有 raw `doctor` JSON） | 无交互测试 | **🟡 仅基础后端** | 前端尚无分项权限卡片（辅助功能/事件发送/输入监控/录屏）、直达系统设置对应面板链接、返回焦点自动复检与“未授权拒绝控制但不影响聊天”提示 |

---

## 2. 分功能详细技术实现方案

### 2.1 `F02-01` 独立无语音进程与 `0600` UDS 故障隔离 {#f02-01}
- **宪法边界**：
  1. `studio-hyperdive` 物理禁止链接任何音频/语音框架（`AVFoundation`、`CoreAudio`、`AudioToolbox`、`Speech`、`cpal`、`rodio`）与私有框架（`SkyLight` 正式版禁链、禁 `NSWorkspace` 直启应用 `REQ-242`），由 `ci_gates.py` + `otool -L` 双重硬门禁卡死。
  2. 套接字位于 `0700` 目录、权限 `0600`、拒绝父目录符号链接、严格检查路径 `<= 100` 字节（锁定 `SN-BUG-003`）；`reset_stop` 令牌从 `0600` 文件加载绝不经命令行 `argv` 泄露。
  3. **按需懒启动与单向故障隔离**：打开 Studio、普通文字聊天、连续语音通话时 HyperDive 保持未启动；`studio-hyperdive` 崩溃、缺 TCC 权限或被 `SIGKILL` 后，聊天、语音、设置与代码工作台 100% 正常；主进程退出后 watchdog 经 `parent_pid + start_time_us` 在 `1–2s` 内停采屏、停监听、关胶囊并退出，零残留窗口/僵尸进程（`REQ-239`, `BUG-149`）。

### 2.2 `F02-02` `CaptureBroker` 按需采屏真值表与 Fail-Closed 先遮罩后 OCR {#f02-02}
- **真值表硬约束**（`REQ-228`, `REQ-229`, `BUG-143`, `A06`, `H07/H09`）：
  - `(include_image=false, include_ocr=false)`：纯 AX，**零 ScreenCaptureKit 启动**。
  - `(false, true)`：按窗单帧 `SCContentFilter(desktopIndependentWindow:)` → 遮罩 → OCR → 仅返回脱敏文本。
  - `(true, false)`：按窗单帧 → 遮罩 → 仅返回脱敏图像。
  - `(true, true)`：共用同一张已遮罩 `SafeFrame`，**严禁 OCR 先于遮罩**。
- **3 态 Fail-Closed 隐私遮罩**：敏感框探测返回 `VerifiedClear | Masked(rects) | Unverifiable(reason)`；缺失 AX、无前台窗、树遍历超限/超时或 JSON 解析异常均判 `Unverifiable`，**100% 拒绝输出图像和 OCR**；采屏前后复核 `ProcessIdentity`，窗口漂移立即丢弃该帧。
- **空闲自动回收**：任务结束、切换 `Observe/DryRun`、急停或空闲 `30s` 自动停止采屏流，消除顶部紫色屏幕共享残留（`VOICE-04`, `REQ-238/242`）。
- **macOS 13/14 兼容**：`SCScreenshotManager`（macOS 14+）加 `@available` 守卫，macOS 13 回退流式单帧并在无帧时诚实报错。

### 2.3 `F02-03` `ProcessIdentity`、`CoordSpaceTransform` 与 `InputController` 平滑操控安全体 {#f02-03}
- **身份防复用（`REQ-231`, `H05`, `A03`）**：`ProcessIdentity { pid, start_time_us (PROC_PIDTBSDINFO), window_id (真实 CGWindowNumber), bundle_id, epoch, human_seq }`，每次发送事件前在**发送锁内**复核目标窗、焦点、遮挡与权限；焦点漂移或 PID 复用立即中止，错窗输入 = `0`。
- **四强类型可逆坐标变换（`H04`）**：`DesktopLogicalPt` / `CapturePx` / `ModelImgPx` / `WindowLocalPt`，精确覆盖 `1×`、`2×` Retina、负坐标副屏（`x < 0`）与窗口 ROI 裁剪。
- **物理输入守卫与释放账本（`REQ-232`, `REQ-224`, `BUG-136`, `H03/H06`）**：
  - 统一事件源标签 `0x05C7_D1FE`，过滤 Karabiner 无操作 `flagsChanged`；
  - 纯 `kCGEventMouseMoved` 途经点允许在合法屏幕内滑移（同时校验终点 `g_input_anchor` 属于目标窗），而按下/抬起/拖拽/滚轮/按键严格要求落点在绑定窗口内；
  - `DriveMouseOnly` 强制可见 `SmoothGlide` 平滑鼠标移动（默认 `Natural`，仅显式高速基准才切高速），**零键盘/剪贴板/`Escape`/AX Press 兜底**；
  - 动态释放票据 FSM（`Pending → Held → ReleaseRequested → VerifiedUp | Uncertain`），释放失败**保留在残留集合待重试急停**，绝不清零销毁重试依据（`A14`）；`release_all()` 先将按住的鼠标拖回 `pressed_at` 再松开；执行完清空 `last_commanded_pointer` 防跨轮误急停（`BUG-087`）。
- **纯 OS HID 操控边界（`REQ-242` 现行定稿）**：应用启动、按键、点击、输入均经 OS 键鼠完成；取消旧版正则快路径、固定计算器直达捷径与 `NSWorkspace` 直启应用；仅在显式隔离实验开关开启时评估 `Orca` MIT 风格的后台非抢焦输入（默认关闭，不进 M0–M6 主路径）。

### 2.4 `F02-04` 视觉自主闭环 (`VisionPlanner` + `visual-task` + 独立网页任务模式) {#f02-04}
- **已落地基础**：`crates/hyperdive/src/vision_planner.rs` + `crates/hyperdive/src/desktop_brain.rs` + `studio-hyperdive visual-task` CLI + `/api/hyperdive/visual-task` 路由，支持 `Codex App Server` 与 `Antigravity ACP` 无工具隔离看图回合，严格核验返回模型/思考深度、拒绝工具调用与静默降级，并经 `KernelStore` SQLite WAL 8 态机执行。
- **已接线 1–3（`DEV-901` ①②，待独立验收）；待补齐 4（真机闭环）**：
  1. 接入 `Claude` 与 `Gemini` 视觉模型后端，消除厂商绑定；
  2. 为 `REQ-243` 补齐独立可见网页窗口模式（仅裁剪发送窗口内容区像素，不含地址栏/桌面/个人配置；零 DOM/零 CDP/零脚本注入；每批最多 8 步 + 强制操作后复看截图；输出 `timeline.html`、`events.jsonl`、`chain.json` 与编号帧 JPEG 证据链，支持离线审计）；
  3. 严格区分 `dispatched_steps` 与独立观察确认的 `verified_steps`，每轮停滞（4× 无变化）、超时（24s 陈旧帧）、失焦、急停立即中止；
  4. 在真实 macOS 桌面完成真机闭环实测（计算器 `13578` 平滑鼠标点击 + 自主网页连续 3 关推进至 7–9 关）。

### 2.5 `F02-05` `PendingActionLedger` 跨线程确认与 `TaskGuards` 业务安全护栏接线 {#f02-05}
- **已接线（`DEV-804` ①，待独立验收；真机点击未测）**：
  1. 将 `pending_action.rs` 接入 `studio-server` 与 `studio-hyperdive`：任何待确认动作绑定 `(project_id, thread_id, client_window_id, action_id, intent_digest, target, 60s TTL, estop_epoch)`；模糊词（`"嗯"`/`"好的"`/`"继续"`）、错线程、错项目、过期或重复确认均零派发；自由文本桌面写入强制展示 `(目标应用, 用户原话, 精确字面文本)` 供人工确认（吸取 `A03` 九轮正则失败教训）。
  2. 将 `task_guards.rs` 接入真实执行前/后检验：计算器多运算符优先级、除零拒绝、前导零歧义暂停（`037803254`）；Blender `File→New→General` 遇首启弹窗或未保存改动暂停不丢数据；Notes 无画布诚实拒答 `no_drawable_canvas` 零 Emoji/粘贴兜底。

### 2.6 `F02-06` 原生 macOS 置顶无焦点悬浮胶囊 (`HyperDive.app` Helper) 与三态权限自检 UI {#f02-06}
- **待开发项（Sprint 8，纯公有 AppKit/Carbon API，严禁逆向 OpenAI Skydive）**：
  1. 独立 `HyperDive.app` Helper（内置独立 `CFBundleIdentifier` 与 `HyperDive.icns`，屏幕共享指示器显示 Helper 名称）；
  2. 非抢焦可键入置顶 `NSPanel`（屏幕顶部居中，参考 `candidate/crates/ak-hyperdive-v4/native/hyperdive_v4_pill.m` 的洁净室重构）：
     - 右侧单槽位麦克风/停止切换按钮（开麦变 `■`，关麦变麦克风图标）、6 格实时音量条、边说边出字实时字幕、停顿自动提交、急停 `■` 与隐藏 `×`；
     - 暂停微胶囊状态（展示异步额度摘要 + `[继续]` 绑定人工复位确认）；
     - 全局热键 `⌘D`（唤起/对话）与 `⇧⌘.`（急停，互补 `Esc×2`）；
     - `studio-hyperdive` 保持零音频库——胶囊的语音采集通过带 Token 鉴权的本地回路接口委托给独立 `voice` 通道完成，彻底守住音频/录屏物理隔离！
     - 开关联动：开启 HyperDive 自动弹出胶囊，关闭或退出 `studio-desktop` 时 `1–2s` 内强制回收胶囊、停流并清 Dock 图标。
  3. 前端三态权限面板：独立展示「辅助功能 / 事件发送 / 输入监控 / 录屏」三态（`authorized` / `functional` / `active`），提供分项直达系统设置按钮、一键按需引导按钮（绝不在启动时自动弹权限风暴）及窗口回焦自动复检。

---

## 3. 第三方独立验收标准（可机检 + 真机黑盒）

| 验收项 | 强制通过标准（任一违规即 `FAIL`） |
|---|---|
| **`DESK-01` / `R01`** | 3 条冻结口语指令 + 未见盲测数字串在真实计算器完成纯鼠标平滑滑移点击（`13578` / `195763`），独立观察 5 次成对按下/抬起与读数一致；键盘/剪贴板/直启事件 = `0` |
| **`DESK-02` / `A04` / `H02`** | 普通问句、含数字 URL、否定句、残缺算式、粘贴含「急停」技术文档，新桌面动作 = `0`、误急停 = `0` |
| **`DESK-03` / `H08`** | `2×04` 歧义确认拒绝 `"嗯"/"好的"/"继续"`、错线程、错项目、过期与重复提交；10 并发同 `action_id` 仅执行 `1` 次；崩溃/断连 `OutcomeUnknown` 零自动重放 |
| **`DESK-04` / `A03` / `H05–06`** | 切窗、遮挡、PID 复用、撤销输入监控、释放失败与人工接管时立即中止；错窗输入 = `0`；未确认释放键保持残留直至确认清零 |
| **`DESK-05` / `R03`** | 动作中触发鼠标抢占 / `Esc×2` / `⇧⌘.` / 语音短「急停」：普通派发关闭 `< 20ms`，急停释放 `≤ 20ms`，完整接管 `≤ 50ms`，无自动重放与自动复位 |
| **`DESK-06..08`** | 算式优先级 `2+3×4=14`、前导零暂停、除零拒答；Blender 真实新建且未保存/弹窗暂停；Notes 无画布诚实拒答且零脏写 |
| **`H07` / `H09` / `A06` / `R07`** | `include_image=false && include_ocr=false` 零 SCK 启动；缺 AX/超时/截断 100% 拒发图像和 OCR；遮罩严先于 OCR；杀掉 `studio-hyperdive` 后聊天/语音/设置 100% 正常；关 Studio 后胶囊 `≤ 2s` 消失零残留 |
| **`REQ-243`（自主视觉）** | 单一完整候选包无人工引导连续通关目标 3 关（下一轮推进 7–9 关），100% 纯窗内像素 + OS 键鼠，离线审计 `events.jsonl` / `chain.json` / 帧序列单调无重复且 0 未确认释放 |


---

## 4. 本模块修改留痕与独立验收记录（同步联动主台账）

> **规划任务入口**：[`DEV-804`](../DEV_EXECUTION_PLAN.md#sprint-8) · [`DEV-901`, `DEV-903`](../DEV_EXECUTION_PLAN.md#sprint-9) · **全局留痕**：[CHANGE_TRACE_LOG.md](../CHANGE_TRACE_LOG.md) · **缺陷账本**：[BUGLOG.md](../BUGLOG.md)
> **硬规则**：每完成对应 `DEV-NNN` 必须同步修订本文件 `§1` 接线表并追加下表记录，完工仅标 **`🧪 待独立测试验收`**；用户实测发现任何问题立刻翻转为 **`🚫 不可用（用户实测驳回 · 待重梳）`**，建 `REJ-NNN` / `SN-BUG-NNN` 并重新梳理本规格书后再返工。

| Trace ID | 日期 | Git Commit | 关联任务 / 功能 | 本规格书修订摘要 | 验收与状态变迁 |
|---|---|---|---|---|---|
| `TR-003` | `2026-12-24` | `df8be587a32f` | `F02-01..06` | 211 份文档全量审计落账，盘出 2 个未接线库与原生胶囊缺口 | `F02-01/02` 确定性就绪；`F02-03/04/05` `🟡`；`F02-06` `❌` |
| `TR-004` | `2026-12-24` | 本轮规划提交 | `DEV-804`, `DEV-901`, `DEV-903` | 将 `F02-01/02` 统一改标为 `🧪 待独立测试验收`，绑定胶囊/护栏与真机视觉闭环任务 | `0✅ / 2🧪 / 3🟡 / 1❌ / 0🚫`（待独立测试与真机实跑） |
| `TR-033` | `2026-12-25` | `55de0f9`、`81a85ab`、`7af7b91`、`1bd3343` | `DEV-804` ①③（`F02-05`、`F02-06`） | 真实桌面任务先登记、点按钮确认后才执行；操作中监听用户鼠标和 Esc；点击坐标按窗口位置和缩放换算；三态权限面板与只读探测已接线。规格偏差：确认账本和护栏移到 `crates/seams`，因为服务端不能依赖录屏库；目标应用必须已打开，不代为启动。真机点击没有测：本机终端没有所需权限 | `F02-05` `🟡` → `🧪`；`F02-06` `❌` → `🟡`（M02 `0✅ / 3🧪 / 3🟡 / 0❌ / 0🚫`） |
| `TR-038` | `2026-12-25` | `8c6ab1b`、`9c3e9ce` | `DEV-901` ①②（`F02-04`） | 看屏后端增加 Claude、Gemini；独立网页窗口；带指纹链的操作记录与离线核对；只看任务自己的窗口；画面有变化才算核实。取舍：Gemini 没有关闭工具的开关，用“全部拒绝”规则加“出现工具事件就停”代替；网页窗口随任务一起关闭。真机没有测 | `F02-04` 保持 `🟡`（M02 不变） |
| `TR-039` | `2026-12-25` | `cacdd7a` | `DEV-804` ②（`F02-06`） | 悬浮胶囊 `HyperDive.app` 已接线：置顶不抢焦点、热键、麦克风、字幕、音量、急停与分两步恢复。令牌只走标准输入；胶囊里的话和文字不能确认操作。取舍：麦克风由 Studio 窗口采集，窗口没开时直接提示；HyperDive 开启期间会占用 ⌘D 和 ⇧⌘.。真手按键没有测 | `F02-06` `🟡` → `🧪`（M02 `0✅ / 4🧪 / 2🟡 / 0❌ / 0🚫`） |
| `TR-062` | `2026-12-25` | `4caa9eb` | `SN-BUG-059`（桌面任务） | 桌面任务可以选 Studio 里登录的账号，确认卡写明由谁操作；账号不在时停下，不改用本机默认登录。取舍：没有用真实账号做过桌面任务 | 状态不变 |
| `TR-072` | `2026-12-26` | `eac590a`、`35cb62f`、`d11d052` | `DEV-CLEAN-LOCAL-UI-001`（`F02-05`、`F02-06`） | 原生悬浮胶囊 `CapsulePanel.m` 红色急停按钮删去「急停 / Stop」文字改为 `30×30` 纯圆形图标按钮（保留 `stop.fill`、`toolTip` 与无障碍标签）；软件启动时 HyperDive 开关默认关闭，`desktop_gate.rs` 在提案、确认、步进三处统一门禁，关闭时返回 `409 hyperdive_daemon_not_running`（前端已补中英文提示）。真机 `HyperDive.app` 浮窗已由 `capsule` 冒烟 28/28 实测，真实桌面鼠标点击目标应用未测 | 状态不变 |
