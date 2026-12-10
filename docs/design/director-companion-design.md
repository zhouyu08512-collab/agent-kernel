# `Agent Kernel Director` 独立轻量伴侣端 v1 设计方案（待人类审批）

> **关联需求**：[REQ-027](../REQUIREMENTS.md#req-027)、[REQ-031](../REQUIREMENTS.md#req-031)、[REQ-033](../REQUIREMENTS.md#req-033)  
> **架构依据**：[interaction-paradigm-decision.md](../research/interaction-paradigm-decision.md) · [tarobird-deep-dive.md](../research/tarobird-deep-dive.md)  
> **可点交互预览原型**：请直接用浏览器打开 [director-companion-preview.html](./director-companion-preview.html)（离线单文件、零依赖、支持 `Popover / 三栏控制台` 切换、`4 类决策卡` 实操、行级 Diff 批注、`中文 / EN` 与 `浅色 / 深色` 切换）

---

## 一、定位与设计原则（Design Philosophy）

1. **为什么不做“新聊天室”或重型 Electron 桌面端？**  
   - **对话与代码编辑留在 Codex / Antigravity / Claude Code**，用户不需要更换日常编码工具；  
   - **独立原生伴侣（基于现有 [`apps/hud`](../../apps/hud/)：`Rust + tao + tray-icon + wry`，约 2–4 MB 原生系统托盘/菜单栏应用，跨 macOS / Windows / Linux）** 只负责三件宿主 LLM 上下文绝对不能自决的事：
     1. **人类主权闸门（Human Sovereignty Gates）**：物理签批 `Approve Gate` / `Reject`（独立进程 + `X-Kernel-Control-Token` 鉴权，防宿主 Prompt Injection 越权放行）；
     2. **跨项目 / 跨平台全景（Cross-Repo & Cross-Vendor Overview）**：一处掌握 Codex、Antigravity、Gemini 的真实 5 小时 / 每周余量、实际运行模型型号（`gpt-5.3-codex (high)` / `gemini-4-neon-high (xhigh)`）与等待中仓库；
     3. **10 秒导演收件箱（Exception-First 10s Decision Inbox）**：平时完全静默，仅在 4 类高价值时刻把一张标准 Google A2UI 决策卡推到眼前，10 秒完成拍板或行级精准纠偏。

2. **设计美学标准**  
   - **Apple macOS Sequoia HIG**：极净玻璃质感栏位、分组内嵌卡片、`light-dark()` 自适应浅色/深色（跟随系统且支持手动覆盖）、高对比状态色（绿色就绪 / 琥珀色待确认 / 红色阻断）；
   - **高信息密度零骚扰**：事件行**零入场动画**，绝不炫技掉帧；等待中的纠偏指令独立于只读事件流存放，避免“发出前被新日志冲走”。

---

## 二、三种渐进呈现形态（Three Progressive Disclosure Modes）

| 形态 | 触发时机 | 窗口与交互 | 目标耗时 |
|---|---|---|---|
| **1. 静默状态胶囊（Tray Pill）** | 日常后台自治跑任务期间 | 系统菜单栏 / 托盘仅显示单行极简状态：`AK · 3 切片 · 62%`（待拍板时亮起琥珀点 + 一次原生 OS 通知），零弹窗打扰工作 | `0s`（背景感知） |
| **2. 10 秒决策浮窗（Decision Popover）** | 点击托盘图标 / 快捷键 `⌥⇧K` / 点击系统通知 | 从菜单栏下拉紧致浮窗（约 `420×560`），顶部只置顶当前仓库最紧急的一张决策卡 + 一键 `Approve Gate` / `Reject` / `打开隔离预览` / `展开完整控制台 ↗` | `~10s`（快速拍板） |
| **3. 可展开三栏导演控制台（Expanded Director Window）** | 需要看代码差异、多项目切换、对比参考图或精准纠偏时 | 展开为 `1120×720` 标准 macOS 三栏布局：**左栏项目状态墙** · **中栏决策收件箱 + 子任务模型泳道 + 独立纠偏队列** · **右栏 `Workspace Rail`（额度 + 改动文件 `+N/-M` + 内联只读 Diff 批注）** | 按需深度检视 |

---

## 三、三栏控制台与 4 类核心决策卡详细结构

### 1. 左栏：多仓库状态墙（Repo Status Wall）
- 自动读取 `~/.config/agent-kernel/projects.json`，按优先级分为三组（无需人工切目录）：
  - **待拍板 (`Needs Decision`)**：带琥珀角标（显示 pending gate 数量）；
  - **运行中 (`Running`)**：显示活跃切片数与当前阶段（如 `3/4 slices · WaitingNetwork`）；
  - **已交付 / 空闲 (`Delivered / Idle`)**：显示最近交接分支 `ak/<task_id>` 与审查评分。

### 2. 中栏：10 秒决策收件箱 + 实时执行泳道 + 独立纠偏队列
1. **置顶单一主角：4 类 Google A2UI 决策卡**（随任务真实阶段切换，同一时刻不堆多卡轰炸）：
   - **Gate 1 · Intent & Research Brief 卡**：Phase-1 `Investigate` / `AmbiguityHunter` 跑完、编码切片物理暂停前弹出；展示原始需求、必交清单与调研摘要要点，直接链接至 `.agent-kernel/review/<task_id>/GATE_BRIEF.md`（通过 `17421` 隔离只读打开），人类点击 **批准放行编码 (Approve Gate)** 或 **打回修订 (Reject，原生模态弹窗输入反馈)**。
   - **Gate 0 · Visual Reference vs 实机截图并排卡**：涉及 UI 改动时左右并排展示「用户参考图 `--ref-image`」与「`17421` 无头浏览器实机截图」，一键 `方向正确，继续并行` 或单句纠偏。
   - **NetworkOffline / Breaker 熔断卡**：断网等待超时、触发 `max_handoffs` 或防作弊拦截时出现，展示已保存 `DirtyWip` 引用（`refs/agent-kernel/wip/...`），提供明确二选一动作（例如 `网络恢复，继续 Resume (跳过已完成切片)` 或 `放弃当前轮`）。
   - **Proof Sign-Off · 最终交付证据签收卡**：`Combiner + Verifier + SemanticReview` 全部通过后弹出，逐项列出 `P0/P1/P2` 发现、测试命令退出码、变更行数与审阅评分，一键 `签收合入 main` 或 `仅保留 ak/<task_id>`。
2. **并发子任务泳道（Subtask Swimlanes）**：每个切片明确展示 **槽位 + 真实落地模型 + 思考档位 + Token**（例如 `codex-local · gpt-5.3-codex (high)` / `antigravity-local · gemini-4-neon-high (xhigh)`），拒绝黑盒。
3. **独立待发纠偏指令队列（Pending Steering Queue）** + **零动画实时事件流**：与事件流物理分开输入框，在右侧点击代码行生成的 `[file:path#Lxx] ...` 会先进入待发队列，可补充、删改后再一次点 `发送至运行中调度器 (inject_note)`。

### 3. 右栏：`Workspace Rail`（额度透视 + 行级只读 `DiffViewer`）
- **实时双窗口额度**：直接同步 `codex` rollout `rate_limits` 与 `agy usage` 的 5 小时 / 每周余量及重置倒计时。
- **改动文件列表 + 内联只读 `DiffViewer`**：按 `+N / -M` 列出本轮候选变更文件；点击文件在右栏内联展开 unified diff（严格只读、绝不越权改工作区），点击任意代码行即弹出轻量化内联批注框，确认后自动装配标准格式 `[file:src/live_ui.rs#L118] 改为遵守 light-dark 令牌` 加入中栏待发队列。

---

## 四、双端口安全与通信契约（对接现有微内核，零破坏升级）

- 现有二进制 `agent-kernel ui`（`17420` 鉴权控制面 + `17421` CSP 隔离只读预览面）**保留作为内核服务**；
- `agent-kernel-hud` 作为轻量原生外壳进程（不写 sqlite、不读凭证文件），仅通过现有本地 HTTP + 规划中的 `Milestone 3` 扩展接口交互：
  - 已有：`GET /api/summary`、`GET /api/state`、`GET /api/a2ui/surface`、`POST /api/control`、`POST /api/switch_repo`；
  - 审批通过后将在 `Milestone 3`（`T-07 ~ T-09`）补齐：`GET /api/diff`（只读行级 hunk）与 `GET /api/events/stream`（SSE 增量事件流，替代 2.5s 轮询）。

---

## 五、人类审批确认清单（Approval Checklist）

请先在浏览器打开交互原型 [director-companion-preview.html](./director-companion-preview.html) 体验切换「**Popover 极简浮窗 / 三栏导演控制台**」、「**4 类决策卡**」、「**右栏行级 Diff 点选批注**」及「**双语 / 深浅模式**」，确认以下 4 项是否符合你的最终心意：

- [ ] **1. 形态定位**：确认采用「系统托盘胶囊 + 一键呼出 10 秒决策 Popover + 可展开 3 栏导演控制台（保持对话与改代码留在 Codex / Antigravity）」；
- [ ] **2. 4 类决策卡**：确认以 `Gate 1 Intent / Gate 0 Visual / Breaker & Network / Proof Sign-Off` 四类聚焦卡片替代任何聊天气泡或 12 窗监控墙；
- [ ] **3. 右栏只读 Diff 精准批注**：确认通过点击 Diff 行生成 `[file:path#Lxx]` 指令送入待发队列与调度器 `inject_note` 闭环；
- [ ] **4. 启动落地范围**：审批通过后，立即将其作为 `Milestone 3`（`T-07 ~ T-09`）实装进 `apps/hud/src/main.rs` 与 `src/live_ui.rs`（`GET /api/diff` + SSE + 原生弹窗快捷审批）。
