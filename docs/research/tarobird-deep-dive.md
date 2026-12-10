# `cloveric/tarobird` 深度架构与交互拆解报告（Clean-Room 研究）

> **调研基准**：`cloveric/tarobird`（`main` 分支，版本 `1.9.0`，554 Stars，TypeScript，共 **5,648 个文件**，开源协议 `AGPL-3.0-only`）。
>
> **合规与工程边界声明**：`tarobird` 采用 **AGPL-3.0-only** 协议；本文档仅做**净室架构思想、交互范式与工程得失分析**，严禁向 `agent-kernel` 复制或移植其源码，所有后续采用均须在 Rust / `agent-kernel` 自身体系内从零独立实现。

---

## 一、项目定位与代码规模概览（Overview & Scale）

`tarobird`（原名 TaroBot / TaroCub Client）是一个**自托管、类似即时通讯软件（IM）的 Agentic Development Environment（ADE）**。它的核心产品哲学是：**把每个命令行编程 Agent（Codex、Claude Code、Antigravity、Kimi、DeepSeek、Pi、oh-my-pi）包装成一个可以随时对话、拉群、连线协作、并在手机上续接的「聊天联系人 / Bot」**。

| 模块目录 | 文件数 | 核心职责 |
|---|---:|---|
| `client/src` | 1,029 | React 19 + Vite 8 主前端（会话流、Workspace Rail、ADHD 多窗格、Team work 画布、行级 Diff 审阅、设计对比度/虚拟滚动 UI） |
| `docs/client` | 803 | 特性设计文档、版本预检（preflight）、设计走查证据、性能实测与协议边界说明 |
| `client/e2e` | 759 | Playwright 端到端回归（Chromium + WebKit 性能/内存/渲染验证） |
| `client/electron` & `client/src-tauri` | 144 / 140 | Electron 45 桌面主壳（含内嵌浏览器、UDP/RTC 远程控屏、安全 Fuses/ASAR）及遗留/参考 Tauri 2 壳 |
| `src/client-protocol` | 135 | 全套前后端 **Zod** 强校验契约与 Capability 能力常量（`engine-quota.ts`、`run-changes.ts`、`stream.ts`、`teamwork*.ts`、`steering.ts` 等） |
| `client/android` & `client/ios` | 124 / 54 | Capacitor 8 包装的原生移动客户端（生物识别锁、防截屏、APNs/FCM 推送、扫码配对） |
| `src/hub` | 114 | 单宿主中心 Hub 服务（HTTP/WS、SQLite Schema v1–v29、512 MiB 分块附件、设备配对、审计、托管路由与更新） |
| `src/runtime` | 96 | 桥接回合池、定时任务（Cron）、会话管理、限流队列、语音云转写、审计事件与流式解码 |
| `src/codex` | 95 | **7 大引擎原生 CLI 适配器**、真实账户额度读取、ACP/JSON-RPC/Stream-JSON 解析与进程树清理 |
| `src/core` | 87 | 引擎工厂 `engine-factory.ts`、消息标准化、权限作用域、Bot-to-Bot 投递与去重、卡片渲染 |
| `src/host-cli` & `src/state` & `src/gateway` | 49 / 47 / 45 | 无头主机守护 CLI（`tarobot` / `tarobird`）、本地配置/会话存储、Gateway 编排控制 |
| `src/relay` & `src/bus` | 28 / 11 | 自托管/多租户 TLS SNI 中继隧道池、UDP 屏幕加速、早期 `Agent Bus` DAG 调度器 |

---

## 二、完整技术框架拆解（Full Technical Architecture）

### 2.1 系统整体拓扑

```mermaid
flowchart TB
    subgraph Clients["多端交互壳（Client Shells · React 19 + Vite 8 + IndexedDB）"]
        Desk["Desktop App (Electron 45 · 桌面主端 + 浏览器/白板/控屏)"]
        Mob["Mobile Apps (Capacitor 8 · iOS / Android)"]
        Web["Web / PWA Client (受信任 HTTPS Origin)"]
    end

    subgraph Transport["传输与零缓存中继层（src/relay）"]
        Direct["LAN HTTPS / Tailscale (原生端 TLS 证书指纹钉扎 + @noble/curves 配对)"]
        Relay["Managed / Self-hosted TLS Relay Pool (SNI 路由 · tarocub-relay-control-v4 · UDP Screen Boost)"]
    end

    subgraph HostHub["单宿主 Hub 中心（Node.js >= 22.12 · src/hub + src/state + src/runtime）"]
        HubSrv["Hub HTTP/WS Server (KeepAlive 65s · TCP_NODELAY · Push Receipts)"]
        DB["HubDatabase (SQLite3 Schema v1-v29 · 事件历史 · 审计日志)"]
        Queue["Attachment Library (512 MiB 分块上传) + Croner + 排队/纠偏/权限控制"]
    end

    subgraph Protocol["强类型协议与流式层（src/client-protocol · 135 Zod Schemas）"]
        Caps["Capability Negotiation (功能逐项协商 · 向后兼容老端)"]
        Delta["Delta Streaming (stream.ts · 仅索引增量补丁 + 版本单调防乱序)"]
    end

    subgraph Engines["7 大原生引擎适配器（src/codex · 子进程隔离 + 进程树清理）"]
        Codex["Codex CLI (CodexAppServerAdapter · JSON-RPC account/rateLimits/read)"]
        AGY["Antigravity CLI (AntigravityAcpAdapter @agentclientprotocol/sdk + local-server quota + swarm)"]
        Claude["Claude Code (ClaudeStreamAdapter + 独立 Permission MCP Server Hook)"]
        Others["Kimi ACP · DeepSeek Harness · Pi RPC · oh-my-pi rpc-ui"]
    end

    Desk & Mob & Web <-->|WS + HTTPS| Direct & Relay
    Direct & Relay <--> HubSrv
    HubSrv <--> Protocol
    Protocol <--> HostHub
    HubSrv --> Codex & AGY & Claude & Others
```

### 2.2 协议层与增量流传输（`src/client-protocol`）

1. **细粒度 Capability 协商代替版本号一刀切**
   - 几乎每个产品能力都在 `src/client-protocol/*.ts` 声明独立常量与 Zod 严格校验（`.strict()`）：例如 `runs.changes.v1`、`engines.quota.v1` + `engines.quota.currency.v1`、`steering.workbench.v1`、`teamwork.v1`、`conversation.history.v1`。
   - **兼容策略精妙**：如 `engine-quota.ts` 规定老客户端不传 `?balances=currency` 时只下发 `credits` 枚举，确保新旧端混用时**永远不会因新增字段引发 Zod 解析崩溃**。
2. **仅索引增量补丁流（`src/client-protocol/stream.ts`）**
   - 面对 5,000 行超长流式回复 + 表格 + 公式，直接全量推送整条消息会压垮移动端与 WebSocket。
   - `messageDelta(previous, next)` 自动比较快照差异，仅发出 4 种受限增量 op：`appendText`、`replaceCardExtra`、`replaceBlock`、`replaceElement`。
   - 路径强制为数字索引数组（`elementPath`，最大深度 32），禁止任意对象键路径，既防止原型链/属性注入，又依靠 `baseVersion -> version` 严格递增丢弃乱序包。一旦增量字节数大于全量消息本身，自动退回整包覆盖。

### 2.3 原生引擎适配、Swarm 状态映射与真实额度证明

1. **不做统一抽象而覆盖引擎特性，坚持「原生 CLI 协议直连」**：
   - **Codex**：通过 `CodexAppServerAdapter` 与 `codex-account-quota.ts` 走 JSON-RPC，读取 `account/read` 与 `account/rateLimits/read`，对 `-32603` 底层拒斥按前缀正则精确区分 `401 login_required` 与 `429 rate_limited`，避免把通用错误误判为封号。
   - **Antigravity (`agy`)**：同时维护 `antigravity-acp-adapter.ts`（基于 `@agentclientprotocol/sdk`）、`antigravity-local-server.ts`（探测本地服务真实配额）与 `antigravity-swarm.ts`（直接追踪 Antigravity brain 目录的 Swarm 看板与成员状态）。
   - **Claude Code**：走 stream-json 输出并用 `claude-permission-mcp-server.ts` 桥接工具审批与中断恢复（`claude-turn-recovery.ts`）。
   - **Pi / oh-my-pi (`omp`)**：用专用 RPC 协议挂载 `steer` / `follow_up` / `aside` 队列。
2. **作用域可证且取消安全的额度读取（`codex-account-quota.ts` / `antigravity-account-quota.ts`）**：
   - 查询额度前先捕获账号指纹/环境作用域（`captureScope` + `proveQuotaAccount`），查询结束若发现期间发生了切号或目录变更，结果立即作废，彻底防止**账号切换瞬间的脏配额串号**；
   - 明确约束：**取消或超时额度探针绝不允许杀掉正在对话的工作进程**（独立子进程组 `killProcessTree` + `AdapterQuotaCache`）。

### 2.4 Hub 状态持久化、安全模型与跨机协同网络

1. **Hub 状态与大文件传输**：
   - 单个物理主机只运行一个 Hub 进程（持有目录锁，防多 Hub 踩坏 SQLite）；数据库维护 1–29 版 Schema，附带完整事件历史、审计流水、Cron 调度（`croner`）及附件分块上传（`src/hub/attachments.ts` 将临时分块置于每附件串行锁之外，客户端默认 3 并发分块 + WebCrypto SHA-256 校验 + 瞬断串行回退，单文件支持到 512 MiB）。
2. **传输安全与隐私门禁**：
   - **未做应用层端到端加密（E2EE）**，而是依赖原生 TLS + 设备配对公钥（`@noble/curves` + `@peculiar/x509`）+ 8 位配对码审批；VPS Relay 只按 TLS SNI 盲转发流量，不在云端缓存任何聊天记录或文件。
   - **工程内建隐私红线**：在 Git 仓库级通过 `.gitleaks.toml`、`check-upload-privacy.mjs` 和 `.privacy-reviewed-media.json` 强制检查提交作者邮箱、本机用户名路径、密钥与截图 OCR，防止开发者隐私随代码/截图泄漏。
3. **跨机 Bot 协同规则（`bot-messages.ts` / `teamwork`）**：
   - 明确遵循「**传消息与文件拷贝，绝不自动合并跨机工作区**」；
   - 每条跨机消息必须经过接收方有向授权 `(sourceHost, sourceBot) -> targetBot`（支持 3 跳上限、幂等 `--request-id`、`tarobot messages wait` 超时可安全重等、入队事务内再次校验权限）。

### 2.5 前端性能工程与 `design-qa.md` 设计体系

1. **核心技术栈**：React 19 + Vite 8 + `@tanstack/react-virtual`（虚拟列表）+ `react-markdown` / `rehype-katex` / `DOMPurify` + `idb`（客户端 IndexedDB 离线队列 & 缓存）。
2. **实测级 UX 性能标尺（`design-qa.md`）**：
   - 字体与视觉基线：暖瓷阅读底面（Sand Light）+ 石灰侧栏 + 按稳定 Bot ID 哈希分配低饱和头像色相，并强制富文本/徽章对比度 `>= 4.5:1`（浅色渐变最亮点文本对比度实测 `5.04–6.50:1`）。
   - **性能硬规矩**：流式吐字与虚拟滚动行**严禁使用入场动画**（动画时长实测 `0s`，`prefers-reduced-motion` 下退化为 `none`）；Chromium 下 5,000 行流含 10 表格 + 10 公式实测 P95 帧耗时 `16.7ms`（max `33.4ms`）、零长任务。
   - 移动端（320px/390px）所有可点控件强制 `>= 44px` 热区、单入口 Bottom Sheet、弹窗关闭精确归还焦点到触发按钮。
   - 插件采用 **QuickJS WASM 沙箱**运行第三方逻辑并校验 SHA-256 与声明的域名白名单，隔离外部凭证。

---

## 三、核心交互逻辑全拆解（9 大关键交互模式）

1. **三栏主布局：会话列表 + 聊天流 + 常驻 `ConversationWorkspace` 右侧工作区**
   - 右栏固定包含 3 个标签：**Overview**（主机、当前模型、剩余上下文、`engines.quota.v1` 账户余量、正在运行/排队/等待审批的任务）、**Bot Comms**（该会话调用/被调用的跨 Bot 消息记录与一键授权）、**Files**（本轮改动摘要 + 增删行数 + 聊天文件 + Workbench 产物）。用户无需跳出任务即可同时看见进度、成本与产物。
2. **`ConversationOverview` 全局状态墙**
   - 将所有会话（可跨数十个会话和多个主机）以头像瓷砖形式，**按状态自动分为 `Working` / `Done · unread` / `Idle` 三个实时分组**。Bot 一动瓷砖自动滑入 `Working`，产完结果跳进 `Done · unread`，彻底解决“多个任务在跑却不知道哪个需要我看”的盲区。
3. **`AdhdBoard` 多窗格并行工作台**
   - 桌面端允许把 2～12 个对话固定成 2～6 列同屏监控（支持自定义 11–16px 紧凑字号、展开单窗、互不打扰的独立草稿与输入框），且底层**零额外状态机**——每个窗格只是复用了原有聊天组件的挂载实例，关掉窗格也不中断后台任务。
4. **可审计的行级 Diff 审阅闭环（`run-changes.ts` + `DiffViewer.tsx` + `use-diff-review.ts`）**
   - `run-changes.ts` 为每次回合记录文件级 `revision`（64 位 Hex 摘要）及逐次 `operation` 增删统计，标出 `generated / protected / partial`。
   - `DiffViewer` 展示分栏或统一视图（`DiffCode.tsx`），人类直接在某行代码上添加 Review Comment。`use-diff-review.ts` 为每次本地编辑维护单调 `epoch` 和串行异步槽位（即使后台正在同步，迟到的读回也不会覆盖用户最新键入），最后连同代码摘录打包成一条 follow-up 直接回传给该 Bot。
5. **运行中排队与双向纠偏（`prompt-queue.ts` + `steering.ts`）**
   - 待发送指令存放在与聊天记录解耦的**Pending Queue** 中，桌面端支持拖拽调序、编辑、撤回，或针对 Claude / DeepSeek / `omp` 等支持回合中插话的引擎直接注入 `steer` / `follow_up` / `aside`。
6. **`Team work` 可视化跨主机协作画布（`client/src/teamwork/`）**
   - 从早期静态 `Agent Bus` 进化而来，采用 **“有序自由（Ordered Freedom）”** 布局：支持自由拖拽 + 磁吸对齐（`geometry.ts`）+ 四种一键整理（横向/纵向拓扑、环形圆桌、整理对齐）+ **卡片实测尺寸自适应 4 方向端口曲线避障**。
   - **4 种边语义**：`handoff`（串行）、`broadcast`（扇出并行）、`merge`（扇入聚合，支持 `all` 全部就绪或 `any` 先到先走）、`review_loop`（有界双向返工环，带最大轮次与审批提前退出，且保留上游已有输入免重复写作）。
   - **全局后台运行管理器（`runtime-manager.ts`）**：切换界面甚至关闭画布也不停止正在跑的手动运行或 `watch` 持久监听流；边线缺失跨机权限时**直接在画布内嵌勾选授权**，无需跳转设置页。
   - **自主 `AskUserQuestion` 策略**：工作流运行中遇到引擎提问卡片时，可选「按安全预设自动代答并写入审计清单供事后复核」或「暂停等待人工拍板」。
7. **多 Bot 群聊讨论模式（Group Discussion）**
   - 支持普通 `@点名`、并行各自独立作答、按序圆桌发言（Roundtable，带最大轮次及暂停/恢复/结束按钮）、以及第一轮独立互审；并支持在群内按「话题 Topics」隔离不同任务的上下文。
8. **Superagent / Chancellor 工单化派发模式**
   - 顶层 Bot 将大目标拆分成带追踪 ID 的子工单（Tickets），逐个分配给本地或跨机引擎执行再汇总汇报（注：Pi 因机制边界明确不参与 Superagent 自动拆单）。
9. **旁路对话（Side Conversations `⌘⇧K`）+ 内嵌 Workbench + 手机扫码无缝续接**
   - 临时追问（Side Conversation）使用原生旁路/临时上下文，关掉即销毁不污染主历史；Workbench 在右侧并排提供真实浏览器、Excalidraw 白板与 Vditor Markdown 笔记（人与 Bot 共享历史与 Undo）；离开电脑时手机扫码配对（LAN HTTPS / Tailscale / VPS Relay），同一会话、队列与审批直接在手机上继续。

---

## 四、`tarobird` vs `agent-kernel` 深度对比与取舍决策矩阵

| 对比维度 | `cloveric/tarobird` (`v1.9.0`) | `agent-kernel` (`v0.5c`) | 胜出方与原因 |
|---|---|---|---|
| **核心定位** | **IM 对话式多主机个人 AI 工作台（ADE）** | **零上限关键路径并行调度 & 验证微内核** | 各有所长：前者胜在人类协同体验，后者胜在工程交付防线 |
| **体积与部署成本** | 重型全栈（Node >=22.12 + Electron 45 + Capacitor 8 + iOS/Android），5,648 文件 | 极简 Rust 单体（10MB CLI + 2MB 可选 `wry` 托盘 HUD + 零依赖 PWA），可无头跑在任意服务器 | **`agent-kernel`** 轻 1~2 个数量级 |
| **代码合并正确性与防作弊** | 无强制 Git Worktree 合并门禁（跨机只拷文件不合分支，多数引擎默认 full access） | **强制 Git Worktree 隔离 + 组合树 `Combiner` + `anti-gaming-diff-gate` + `lease_epoch` + `spec_rev` 级联失效** | **`agent-kernel`**（护城河所在） |
| **多账号配额路由与熔断** | 单账号实时监控（展示最低余量并溯源，不做跨账号自动接力熔断） | **`QuotaLedger` WAL 原子预扣 + `max_handoffs` 防级联雪崩 + 同梯队/缓存亲和路由 + 真实 5h/Weekly 同步** | **`agent-kernel`**（多账号场景碾压） |
| **原生引擎接入深度** | **极深**：7 引擎原生协议直连（Codex RPC / AGY ACP+swarm / Claude stream+MCP / `omp` RPC 等），取消探针不杀 Worker | 外置 JSONL 包装脚本 + `agy usage` / Codex rollout 解析 | **`tarobird`**（协议实时性与过程事件更丰富） |
| **主控制台交互范式** | **三栏流（会话列表 + 对话/事件流 + Workspace Rail 右抽屉）** | Apple HIG 风格 5 个分段 Tab（需要切 Tab 看额度与产物） | **`tarobird`**（信息零跳转、一眼全览） |
| **代码改动审阅与纠偏** | **文件增删统计 + 行级 `DiffViewer` + 行评论直传回 Bot** | 仅看摘要文件链接，靠底部文本框手打 `inject_note` | **`tarobird`**（行级反馈命中率高得多） |
| **并发多任务可观测性** | **`Working / Done·unread / Idle` 状态墙 + ADHD 2~12 路同屏** | 单任务子任务泳道行 + 单仓库切换下拉框 | **`tarobird`**（多任务同时推进不失明） |
| **离线/远程/移动端接力** | iOS / Android 原生 App + Web + 多路 VPS 中继 | 仅本机 `127.0.0.1` + PWA 基础壳 + 桌面弹窗 | **`tarobird`**（移动连续性好） |
| **自我演化闭环** | 依赖人工设计走查与测试门禁，无黑匣子摩擦聚类提案引擎 | **内置 `<20KB` 脱敏飞行黑匣子 + `evolve-analyze` + `evolve-propose` 人类把关演化闭环** | **`agent-kernel`** |

---

## 五、对 `agent-kernel` 最有帮助的取舍结论（Adopt / Adapt / Reject）

### A. 强烈建议吸收（High-Leverage Adopt — 零包袱且直接提升研发体验）

1. **三栏任务工作台重构（把现有机能无缝升维）**
   - 保留我们 `v0.5c` 已验证的 Apple macOS HIG 清爽视觉与 A2UI v1.0 安全性，仅重排信息架构：
     - **左栏（跨项目状态墙，借鉴 `ConversationOverview`）**：直接读取全局 `projects.json` 与各自 `.agent-kernel/live/current.json`，按 **运行中（Running）/ 待拍板（Needs Attention）/ 已交付（Delivered）** 分组展示，一点即切仓库与预览端。
     - **中栏（任务时间线 + A2UI 卡片 + 队列式纠偏）**：把子任务派发、Preempt 抢占、`Combiner` 合入结果、异构审查 P0/P1/P2 findings 与人工注入的 `inject_note` 按时间流纵向呈现；排队待发纠偏指令从聊天流解耦，支持待发前修改/取消。
     - **右栏（Workspace Rail 常驻抽屉）**：固定常驻当前选中仓库的 **5h / Weekly 真实余量进度条**、**本轮改动文件列表 + `+N / -M` 增删统计**，以及隔离预览直达按钮——彻底告别 Tab 来回切换。
2. **文件级 + 行级 Diff 审阅与 `file:line` 精准纠偏**
   - 在 `live_ui.rs` 后端增加只读 Git Diff API（参考 `run-changes.ts` 的作用域校验与 `revision` SHA 绑定思想，直接读取当前 `base_sha..delivery_sha` 的 Unified Diff Hunks 与增删统计，同样不暴露写权限）；
   - 前端右栏点击任意改动文件即可内联展开 Diff，点击代码行直接弹出批注框，提交后自动拼接 `[file:path#Lxx-Lyy] <你的要求>` 发送到现有的 `POST /api/control` (`action: inject_note`)，使人工纠偏从模糊口述变成**精准制导**。
3. **协议流优化：Capability 协商 + 增量流推送（SSE / WebSocket Delta）**
   - 用轻量 **SSE 或 WS 增量补丁**替换当前的 2.5s 全量轮询（`live/events.jsonl` 追加一行即推送一条增量事件），配合 UI 虚拟滚动或分页窗口（遵循流式行零动画规则），兼顾长任务实时感与零 CPU 空转。
4. **引擎适配器与配额读取升级（保持轻量，吸收协议精度）**
   - 继续坚持 `agent-kernel` 轻量外置 Wrapper 边界，但对核心主力引擎升级原生协议探针：
     - 为 Codex 增加 JSON-RPC `account/read` + `account/rateLimits/read` 快速通道与账号作用域校验（防止切号脏数据）；
     - 为 `antigravity` 增加 ACP 事件流适配与 Swarm 进度桥接，同时确保**额度探针超时/取消绝不误杀正在执行的子任务进程**。
5. **零 App 成本的移动端接力（复用现有 PWA + 可选 `--lan` / Tailscale 安全开关）**
   - `agent-kernel` **绝不开发 iOS/Android 原生端**；只需在 `agent-kernel ui` 增加显式启用参数（如 `--bind-lan` 配合强随机 Bearer Token + 一次性扫码 配对确认），即可让你出门后直接用手机浏览器/PWA 收到推送通知、看 Diff 改动、批复或拒绝 `ak/<task_id>`。
6. **引入 `design-qa.md` 级的客观质量基准线**
   - 在我们的回归测试中纳入两条硬检验：流式日志/事件行零入场动画（保障大吐字不卡顿）、深浅双色文本对比度达标与无横向溢出。

### B. 中期有选择借鉴（Selective Adapt — 放入 `v0.6 / v0.7` 规划）

1. **轻量可视化的 DAG / Swarm 编排视图（借鉴 `Team work` 的拓扑展示，不做通用白板）**
   - 在 UI 内新增「DAG 视图」用清晰的有向无环图可视化展示 `--plan plan.json` 或自动拆分的 `investigate -> parallel slices -> combiner -> verifier -> semantic_review` 依赖线与实时节点状态，并允许点选边或节点重试/查看对应 Worktree Diff，但不引入自由绘图、Excalidraw 或跨机盲传文件。
2. **2～4 路轻量切片同屏监控（轻量版 `AdhdBoard`）**
   - 当用户同时开启多个并行切片或同时驱动多个本地仓库时，允许可选开启 2×2 轻量分屏同时盯多个分支的实时日志和产物预览，不扩展到 12 窗格重度桌面工作区。

### C. 坚决拒绝引入（Explicit Reject — 守住 `agent-kernel` 核心竞争力）

1. **坚决不做 Electron 桌面端 & 原生 iOS/Android App**：一旦引入 Node + Electron + Capacitor，就会丧失 10MB 单二进制、秒级编译安装以及 Linux SSH 无头服务器免依赖运行的核心优势。
2. **坚决不放弃 Git Worktree 隔离与组合树独立验收**：绝对不能退化为“多个 Agent 在同一个主目录靠聊天协同、默认 full access 直接改文件”的模式。`Combiner`、`anti-gaming-diff-gate`、`spec_rev` 级联失效、以及不可逆外部副作用 `EffectBroker` 是 `agent-kernel` 区分于聊天壳产品的生命线。
3. **坚决不集成重型泛办公能力**：内嵌 Chromium 浏览器、Excalidraw 白板、Vditor 笔记编辑器、语音本地/云 ASR、远程桌面屏幕控制、第三方插件市场（QuickJS 沙箱）全部砍掉——这些应留在外部工具或 IDE 中，微内核只专注 **调度、隔离、配额、验证、人类把关** 这五件事。
4. **严格遵守开源协议与代码边界**：`tarobird` 为 `AGPL-3.0-only`，而 `agent-kernel` 采用 PolyForm Noncommercial + 商业双许可。所有上述借鉴**仅限于架构模式与交互理念**，任何一行代码都必须基于 `agent-kernel` 现有 Rust / 原生 HTML/JS 底座独立重写。

---

## 六、可落地的分阶段吸收路线图（建议优先级）

| 阶段 | 核心交付 | 预期用户收益 | 代码触点 |
|---|---|---|---|
| **Phase 1（投入产出比最高）** | **三栏任务工作台 + 行级 Diff 审阅与 `file:line` 批注直转 `inject_note` + 状态分组左栏** | 2 秒内看清多仓库任务状态、真实配额与每行代码改动，行级精准纠偏返工率骤降 | [src/live_ui.rs](file:///Users/zhou/Documents/AGYGemini_CodePrj/agent-kernel/src/live_ui.rs) |
| **Phase 2（实时性与稳定性）** | **SSE 事件增量流（替代 2.5s 轮询）+ Codex RPC / AGY ACP 原生适配 & 作用域防串号配额探针** | 超长任务输出零卡顿，多账号切换与额度探测实现毫秒级、零误杀对齐 | `src/live_ui.rs`、`src/quota_sync.rs`、`adapters/` |
| **Phase 3（按需扩展）** | **轻量 PWA `--bind-lan` 手机扫码审批/预览 + 只读 DAG 依赖拓扑可视化** | 离开电脑随时拍板 `ak/<task_id>`；`run-swarm` 并行切片依赖图一目了然 | `src/live_ui.rs`、`src/main.rs` |
