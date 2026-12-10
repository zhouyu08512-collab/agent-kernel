# 交互范式与独立客户端架构裁决：TaroBird vs Grok Bot vs `agent-kernel`

> **关联需求**：[REQ-027](../REQUIREMENTS.md#req-027)、[REQ-031](../REQUIREMENTS.md#req-031)、[REQ-033](../REQUIREMENTS.md#req-033)  
> **前置深读**：[tarobird-deep-dive.md](./tarobird-deep-dive.md)  
> **关联任务**：[ROADMAP_CHECKLIST.md · Milestone 0.5 / Milestone 3](../ROADMAP_CHECKLIST.md)

---

## 一、核心结论（Executive Decision）

1. **最好的交互形态不是“重造微信聊天室”，而是「宿主继续对话 + 独立 10 秒导演收件箱（Director Approval & Decision Inbox）+ 实时隔离预览」**。
2. **必须做独立轻量程序，但不是重型 Electron 全能工作台**——应当做深 **原生超轻伴侣程序（`agent-kernel-hud` 演进为 2–5MB Director Companion Console）+ 异源双端口本地控制台（`17420`/`17421`）**，将「聊需求与改小代码」留在 Codex / Antigravity / Claude Code 里，而把「跨厂商并发总控、物理审批闸门、实机预览对照与异常处置」放在独立于宿主 LLM 权限边界之外的 OS 进程中。

---

## 二、三大方案第一性原理对比：TaroBird vs Grok Bot vs `agent-kernel`

| 维度 | **TaroBird** (`v1.9.0`, `AGPL-3.0-only`) | **Grok Bot** (xAI) | **`agent-kernel` 最优融合方案（`v0.6+`）** |
|---|---|---|---|
| **核心隐喻** | **IM 微信群聊工作台**：521 个 IPC 频道、12 格分屏「ADHD 监控墙」、Canvas 白板、手势触控、飞书/Telegram 远程Bot | **持久虚拟电脑里的 Bot 团队 + HITL 硬闸门**：每个账户一台持久 Firecracker 云主机，多个命名 Bot 共享同一桌面/浏览器登录态与 Cookie，但各自独立屏幕；右栏实时计算机画面（Live Preview）+ 敏感/关键操作暂停等人工批 | **宿主对话零迁移 + 独立导演审批伴侣（Director Console + Inbox）**：平时仅在菜单栏/托盘极简一行状态；只在关键决策帧弹出结构化 A2UI 决策卡（Gate 1 意图/调研brief、Gate 2 视觉对照、熔断处置、最终交付证据签收） |
| **人类认知负荷** | **极高**：12 窗同屏聊天强迫人类当全职监工与 Code Reviewer | **低–中**：人类只在关键操作/分歧时介入批复，其余后台自治，随时可切进 Live Computer 看进展 | **最低（10 秒决策制）**：平时静默自治，重要闸门前**物理停机**不烧钱，人类仅用 10 秒看 `GATE_BRIEF.md` / 参考图 vs 实机截图并排对比后点击放行或注入纠偏 |
| **宿主生命周期安全** | Electron 单体强绑定；AI 对话与工程操作混在同一界面里，易让主对话模型代理批复 | 云 VM + 服务端 Gate 隔离在 Bot 模型上下文之外，Bot 越不过人为停止线 | **物理进程 + Browser Origin 双重隔离**：`17420` 控制台带 `X-Kernel-Control-Token` + Same-Origin 校验，`17421` 产物预览零 API 路由；Coding Worker 与宿主 LLM 无法自行伪造 `approve-gate` |
| **跨平台多模型真实瓶颈** | 本质是包装多路本机进程，缺少跨厂商 Quota/Cache 调度与物理停机闸门，容易多窗同时烧穿周限额 | 单一 xAI 生态（Grok），不统筹本机 Codex / Antigravity / Gemini CLI / Claude Code 的各自 5h 与 Weekly 配额 | **统筹所有本机 CLI 槽位**：真实探测 `codex` rollout `rate_limits` 与 `agy usage`，按 Cache Affinity 与同梯队防雪崩路由，且严格区分只读 Phase-1 探测与需要人工放行的 Phase-2 编程切片 |
| **工程维护成本** | **5,648 个文件、Electron+原生桌面双栈、12+ 大型外包模块**（维护重度脱节风险高） | 依赖重型云端 Firecracker 虚拟化集群（个人开源与离线开发无法照搬） | **单一 Rust 微内核 + ~2MB 原生系统托盘/HUD**（macOS / Windows / Linux 零浏览器运行时负担，随系统开机常驻） |

---

## 三、逐项裁决：从 TaroBird 与 Grok Bot 各取什么、坚决舍弃什么？

### 1. 从 Grok Bot 吸收的核心精华
- **物理阻塞式 Human-in-the-Loop Gate（`Approve Gate` / `Reject`）**：绝不允许只靠系统提示词“口头请求人类确认”。必须在内核调度器状态机里用物理阻塞实现：**Gate 1 (`intent`) 未签批前，`Implement` / `RacePrototype` 切片禁止生成 worktree 与进程**（对应落地：[REQ-031](../REQUIREMENTS.md#req-031)）。
- **右侧/同屏 Live Preview（所见即所得停机检视）**：不靠分数自嗨（`score=0.95`），必须让人类第一眼看到 Phase-1 `GATE_BRIEF.md`、参考图与无头浏览器真实渲染页面或可点击交互原型（[REQ-021](../REQUIREMENTS.md#req-021) + [REQ-022](../REQUIREMENTS.md#req-022)）。
- **共享持久状态与只读审查隔离**：多 Agent 共享任务上下文、已验证证据与环境资产（通过 `HandoffBundle` + PostgreSQL/SQLite 状态库），但只读侦察、独立验收与写权限各自隔离。

### 2. 从 TaroBird 吸收的高杠杆 UX（净室借鉴，禁止引入 AGPL 代码）
- **三栏紧凑工作区信息架构**（不做聊天室，只做左仓库分组 / 中决策与事件流 / 右常驻文件变更 + 行级 Diff 审阅栏）（[REQ-027](../REQUIREMENTS.md#req-027)）。
- **行级只读 `DiffViewer` 直转精准 `inject_note`**：点击变更文件行直接附带 `[file:path#Lxx-Lyy]` 注入正在运行的调度器（现已通过 `SwarmScheduler::poll_controls` 真实消费 `consume_control_commands` 打通底层通道）。
- **SSE 增量流替代 2.5s 全量轮询 + 探针绝不杀活 Worker 的安全护栏**（[REQ-028](../REQUIREMENTS.md#req-028)）。

### 3. 坚决舍弃的反模式
- ❌ **不做重型 Electron 全能 IM 聊天端**：Codex App、Antigravity IDE 与终端已经把代码编辑与对话做得足够好，再造一个聊天套壳只会强迫用户迁移习惯。
- ❌ **不做 12 格同屏监控墙（ADHD Wall）与 Freeform 白板**：人类注意力不是消费在同时盯 12 个流式文本框上，而应集中在 **关键闸门的 10 秒拍板**。
- ❌ **不把 `.md` 调研产物锁死在 Git 分支树里**：人类审计不需要学会敲 `git show <sha>:docs/...`，必须自动导出可读文件到 `.agent-kernel/review/<task_id>/` 并在 Preview / HUD 一键打开。

---

## 四、是否有必要做独立程序？—— 明确结论：**有必要，而且形态已锁定为“2MB 极简原生伴侣程序（Director Companion）”**

原因如下（非 UI 偏好问题，而是**权限与控制面安全边界问题**）：
1. **Codex / Antigravity 宿主会话会结束、断连或被提示词注入污染**：真正批准放行（`approve-gate`）、强制中止失控并发（`cancel`）、热注入纠偏指令（`inject_note`）的权力，绝不能和写代码的 LLM 跑在同一个可被 Prompt Injection 挟持的终端上下文里。
2. **跨宿主统一入口**：用户可能同时开着 Codex、Antigravity 与多个 Terminal 项目；独立原生程序（菜单栏/托盘图标 + 置顶浮窗 + 快捷键呼出内置审批卡片）能在一个统一地方聚合所有项目的 Pending Gate 与真实 5h/Weekly 额度。
3. **演进路径（不推翻重来）**：
   - **当前阶段（v0.6.0-alpha）**：CLI 硬闸门 (`approve-gate` / `--resume-task`) + `17420/17421` 物理隔离 Web 控制台（顶部置顶 `Approval Gate` 审批卡）+ OS 原生系统通知 + `agent-kernel-hud` 托盘伴侣；
   - **下一阶段（v0.6c，[REQ-027](../REQUIREMENTS.md#req-027) / `Milestone 3`）**：将 `agent-kernel-hud` 升级为直连 `/api/state` 与 `/api/control` 的**原生弹窗式 10 秒决策收件箱**（收到 Gate Pending 时点击系统通知或托盘直接 1-Click 查看 `GATE_BRIEF.md` / 参考图 vs 实机截图并点 `Approve Gate` / `Reject`，日常零存在感）。
