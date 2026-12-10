---
id: DES-001
title: Agent Kernel Studio Next · 融合三家精华的前端设计规范与组件改造清单
status: active
owners: [design, pm, eng]
related_reqs: [REQ-024, REQ-025, REQ-027, REQ-036]
related_plan: ../plans/PLAN-001-studio-next-architecture.md
updated_at: 2026-12-10
---

# `DES-001`：`Agent Kernel Studio` 下一代界面设计与组件复用规划

> **核心指导思想**：**Borrow the architecture and calm craft; keep zero bloat.**  
> 彻底告别早期像“后台监控大屏”的违和感（见 [BUG-009](../../docs/BUGLOG.md#bug-009) & [ux-principles](../memories/topics/ux-principles.md)），用 **React 19 + Vite + Tailwind (`apps/studio-web`) + 2MB 原生 WebView 壳 (`apps/hud`)**，融合 OpenMausBot（Apache-2.0）、TaroBird（Clean-Room UX）与 Grok Bot 三者之长。

---

## 一、必须锁死的六条界面设计宪法（吸收 OpenMausBot `DESIGN.md` + TaroBird 实测标尺）

1. **安静克制（Calm by default）**：常态画面保持干净安静，左栏禁止在顶部或群名旁堆积刺眼的红色未读计数角标；仅在对应角色/项目行尾用极简小圆点区分 `运行中(蓝色脉动)` / `有新结果待看(实心点)` / `待人工拍板(琥珀点)` / `空闲(无点)`。
2. **说人话（Plain words）**：界面直接展示 `"AI 模型"`、`"本地环境 / 隔离工作区"`、`"正在思考"`，把内部代号（`slot_id`、`lease_epoch`、`ak/task-xxx`）藏到 `Advanced` 透视视图。
3. **Simple / Advanced 双模式不重排布局**：默认以 **`Simple` 模式** 启动（纯粹像好用的多角色团队工作室）；点击顶栏切换 **`Advanced` 模式** 时，**三栏绝对位置一像素都不跳动**，只在原地展开模型精确型号（`gpt-5.3-codex · high`）、5h/Weekly 真实额度余量条、本轮命中的记忆片段与 Worktree 拓扑。
4. **只有三块固定空间**：永远只保留 **左栏（对话与六大共享上下文入口）** + **中栏（主对话 / 资产编辑器舞台）** + **右栏（上下文工作台 Rail）**，禁止随意新增第四栏或顶部杂乱按钮。
5. **流式渲染高性能与无障碍铁律**：
   - 流式对话输出行与实时事件行 **严禁使用 CSS 入场动画**（动画时长强制 `0s`，保障数千行流式吐字零掉帧）；
   - 严格保证深/浅两套皮肤文本对比度 `>= 4.5:1`，交互轮廓 `>= 3:1`；
   - `prefers-reduced-motion` 下所有非功能性微动效退化为 `none`，`<dialog>` 关闭精准将焦点归还触发按钮。
6. **物理同源隔离红线（延续已有安全设计）**：
   - 控制面（`17420`）伺服 React Studio UI 与写操作 API（受 `X-Kernel-Control-Token` + Same-Origin 校验保护）；
   - 预览面（`17421`）严格保持零控制 API、严格 `Content-Security-Policy`（仅允许 `frame-ancestors http://127.0.0.1:17420`），只负责实时渲染产物网页、设计图与上传图片。

---

## 二、三栏界面信息架构与场景联动规则

```text
┌────────────────────────────────────────────────────────────────────────────────────────┐
│ [项目: cutkernel ▾]   Simple | Advanced    [Codex 67% · AGY 74%]   [⌘K 命令] [中/EN]   │
├──────────────────┬───────────────────────────────────────┬─────────────────────────────┤
│ 左栏 (248px)      │ 中栏 (自适应主舞台)                    │ 右栏 · 上下文 Rail (380px+)  │
│                  │                                       │                             │
│ ▸ CHANNELS       │ [Header] Design 总控 · ⌘T新话题 ▾     │ [Preview] [Files & Diff]    │
│   # Team Room    │ ───────────────────────────────────── │ [Context]                   │
│   # 架构讨论      │ · 1对1 / 群聊消息流 (Markdown+工具卡) │                             │
│                  │ · 原位刷新的 Delegation 进度胶囊       │ ┌─────────────────────────┐ │
│ ▸ COORDINATORS   │ · 内联审批 / 歧义二选一 / Skill 启停卡  │ │  17421 Live Preview      │ │
│   ● PM 总控       │ · 或者：当点击左栏 Shared Context 时  │ │  [与参考图并排对照开关]   │ │
│   ● Design 总控 ◉ │   中栏无缝切换为对应的专用视图：       │ └─────────────────────────┘ │
│   ● Eng 总控      │   - Plans / Docs Markdown 编辑器      │                             │
│   ● Critic 验收   │   - Designs 画廊 & 截图对照面板        │ ── 本轮变更文件 (+N / -M) ── │
│   + 新建角色      │   - Tasks Assignment 状态看板         │  M src/live_ui.rs           │
│                  │   - Skills Staged/Active 审批开关列表  │    └─ 行级 Unified Diff     │
│ ▸ SHARED CONTEXT │   - Memories 检索 + TTL + 撤回日志     │       点击行 -> @Steer/Queue│
│   ◫ Plans        │                                       │                             │
│   ▤ Docs         │ ───────────────────────────────────── │ ── Advanced 模式附加透视 ─── │
│   ◈ Designs      │ [Pending Queue: 编辑/调序/点Steer插话] │ · 实际模型: gpt-5.3 (high)   │
│   ☑ Tasks        │ [拖入参考图 / 输入框 (@点名 / ⌘⇧K旁路)] │ · 命中记忆: 2条 · Skills: 1  │
│   ⚡ Skills       │                                       │ · Checkpoint: Undo 至回合前 │
│   ✦ Memories     │                                       │                             │
└──────────────────┴───────────────────────────────────────┴─────────────────────────────┘
```

### 高频核心交互规范
1. **左栏三段式直觉导航**：
   - `CHANNELS`：项目共享讨论房间（支持 `Auto` 智能分发路由或 `@角色` 点名接力）；
   - `COORDINATORS`：可自定义角色总控，支持按对话开启独立子话题（Threads）与 `⌘⇧K` 临时旁路追问（不污染主记录）；
   - `SHARED CONTEXT`：项目六大共享资产的一键入口——不再靠记住文件名去翻找文档。
2. **不打断的 `Queue & Steer`**：
   - 当某个 Coordinator 正在思考或执行子 Agent 时，在输入框按 `Enter` **零延迟进入 Pending Queue**（显示在输入框上方胶囊里，可随时点编辑、拖动重排或点删除）；
   - 若想立刻让运行中的 Agent 转向，在刚排队后快速**再按一次 Enter** 或点击胶囊上的 **Steer** 按钮，通过协议通道在安全边界注入指令，**绝不粗暴杀停进程丢掉已有思考上下文**。
3. **右栏上下文自适应切换 + 行级 Diff 精准制导**：
   - 与 `Design 总控` 对话或看 `Designs` 时，右栏自动切到 `Live Preview`（嵌入 `17421` 隔离实机画面，并提供一键 **「参考图 vs 实机预览」分屏滑块对比**）；
   - 与 `Eng 总控` / `Critic 验收` 对话时，右栏自动切到 `Files & Diff`，点开修改文件即可行内看 Diff，**点击任意代码行直接弹出批注框**，自动带上 `[file:path#Lxx] 意见` 插入 `Queue` 或 `Steer`。

---

## 三、`OpenMausBot`（Apache-2.0）组件外科手术式迁移矩阵

在 Phase 3 构建 `apps/studio-web/` 时，对上游组件执行以下明确清单（严禁整仓照搬 `enterprise/` 与臃肿模块）：

| 模块分类 | 摘取并改造（Apache-2.0 保留声明） | 全新自研 / 重写 | 明确舍弃 |
|---|---|---|---|
| **样式与视觉系统** | CSS 设计 Token、浅/深双肤色板、对比度检测脚本思路、Markdown + 代码高亮渲染器 | `.studio/` 专属六大上下文图标与双语排版（i18n `zh-CN / en`） | OpenMausBot / Supamaus 品牌、Mascot 表情动画 |
| **对话与控制组件** | 流式消息气泡与折叠工具条、Threads 切换逻辑、命令面板 `⌘K`、Simple/Advanced 模式钩子、Steer/Queue 队列胶囊 | Coordinator 原位进度胶囊（对接 Rust `Assignment` 树与并发切片） | 语音通话 UI（ElevenLabs/Fish）、WhatsApp/Slack 通道壳 |
| **审批、记忆与技能** | 内联审批/提问卡片样式、Memory 编辑 + Journal 撤回视图、Skill 导入确认卡 | `DiffViewer` + 行级 `[file:line]` 批注（纯净室自研）、参考图左右/滑块对照器、5h/Weekly 真实配额与模型档位透视卡 | Electron IPC 桥、Boat 云电脑控制面板、Composio 商业集市 |

---

## 五、85% 固定 React 外壳 + 15% A2UI v1.0 动态卡片切分边界

- **85% 主界面（直接 React 19 + Tailwind）**：左栏导航、消息流、Pending Queue & `Steer`、右栏 `17421` 预览与只读行级 `DiffViewer`、`⌘K` 命令面板等强交互固定结构。
- **15% 对话内动态交互卡（`<A2uiCardRenderer />` 复用 A2UI v1.0 白名单 JSON）**：Gate 1 放行卡、需求歧义二选一卡、Staged Skill 启用审批卡、熔断处置卡及未来任意新技能动态生成的表单/对照卡，均通过白名单组件渲染，兼具零注入安全性与未来免改前端扩展性。

---

## 四、验收标准（Phase 3 完成门槛）
- [ ] `apps/studio-web` 构建产物可由 `agent-kernel` 单二进制直接伺服（零运行时 Node.js 依赖）；
- [ ] `agent-kernel-hud` 独立桌面窗完整承载新版 Studio，`Simple` 与 `Advanced` 切换无布局跳动；
- [ ] 在 Chromium Playwright E2E 中实测通过：流式吐字零动画帧耗时正常、行级 Diff 批注正确送入 `Queue/Steer`、17421 预览严格阻止 `/api/*` 与控制令牌注入、`Shared Context` 六大模块全部可浏览/审批/撤回。
