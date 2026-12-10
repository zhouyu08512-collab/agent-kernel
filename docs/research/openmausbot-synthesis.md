# 三方架构融合调研裁决：`OpenMausBot` + `TaroBird` + `Grok Bot` → `Agent Kernel Next`（方案 1）

> **调研基准**：`milind-soni/OpenMausBot`（`main` 分支，v0.1.201，31.6k Stars，TypeScript / React 19 / Electron / Node 24，11,903 个文件；核心 **Apache-2.0**，`enterprise/` 为独立商业协议）、`cloveric/tarobird`（`v1.9.0`，**AGPL-3.0-only**，仅净室借鉴思想）、`Grok Bot`（xAI 云主机工作流）。
>
> **关联规格与排期**：[REQ-034](../REQUIREMENTS.md#req-034) · [REQ-035](../REQUIREMENTS.md#req-035) · [REQ-036](../REQUIREMENTS.md#req-036) · [ROADMAP Milestone 3.5](../ROADMAP_CHECKLIST.md) · [PLAN-001](../../.studio/plans/PLAN-001-studio-next-architecture.md) · [tarobird-deep-dive.md](./tarobird-deep-dive.md)

---

## 一、开源协议与版权合规红线（必须严格执行）

`agent-kernel` 采用 **[PolyForm Noncommercial 1.0.0](../../LICENSE) + [商业双许可](../../COMMERCIAL_LICENSE.md)**（开源免费用于非商业用途，商业使用需获得授权）。基于三方开源协议差异，工程借鉴规则永久锁定如下：

| 来源仓库 | 协议 | 允许的行动边界 | 禁止事项 |
|---|---|---|---|
| `milind-soni/OpenMausBot` | 核心 `Apache-2.0`；`enterprise/` 闭源 | 可**合法摘取、修改与整合**核心 OSS 目录（`src/`、`server/`、`docs/` 等）的前端组件、设计 Token 与算法结构 | **严禁触碰 `enterprise/`**；必须在 [NOTICE](../../NOTICE) 与派生文件头部保留原 Apache-2.0 声明及修改说明；**严禁复用 OpenMausBot / MausBot 商标与吉祥物形象** |
| `cloveric/tarobird` | `AGPL-3.0-only` | **仅限净室研究（Clean-Room Study）**——借鉴三栏空间布局、行级 Diff 批注、状态分组侧栏、探针防杀进程等工程思路 | **严禁复制、粘贴或移植任何源码**（防止触发 AGPL 传染导致商业双许可失效） |
| `FoundationAgents/MetaGPT` | `MIT` | 保留结构化契约交接思想 | 不直接引入 Python 运行时代码 |

---

## 二、核心决策：方案 1（「自研 Rust 微内核 + 摘取 OpenMausBot Apache-2.0 React Studio 前端 + 2MB 原生 WebView 壳」）

在对比「从零继续手写裸 HTML 字符串」与「全量 Fork `OpenMausBot`（11,903 文件 Electron 巨无霸）」后，正式采纳 **方案 1**：

1. **保留自研 Rust 微内核作为无可替代的工程防线**（[Cargo.toml](../../Cargo.toml)）：
   - 继承已跑通 35 项测试的核心能力：多账号/多厂商（Codex / Antigravity / Claude Code / Gemini CLI）5h & Weekly 真实额度探测与 `QuotaLedger` 原子预扣、缓存亲和路由、`max_handoffs` 防雪崩、`NetworkOffline` 断网自愈、Git Worktree 并行编码隔离、`Combiner` 合并验证、`anti_gaming` 测试防作弊与异构 `SemanticReview`。
2. **向 Rust 内核移植 `OpenMausBot` 最值钱的四套核心运行时机制（[PLAN-001](../../.studio/plans/PLAN-001-studio-next-architecture.md)）**：
   - **统一 `Assignment` 作业契约**（参考 OpenMausBot `docs/runtime-contract.md`）：1:1 对话、群聊 `@点名`、Coordinator 拆单、定时任务统一写入 SQLite `assignments` 树 + 不可变 `assignment_events`；支持 `work / consult / notify` 三种模式；槽位忙时进入 `waiting` 队列自动唤醒而非直接失败；`MAX_DEPTH = 1` 默认防递归，仅显式标记为 `Coordinator` 的角色可向下展开多层并行 Agent。
   - **项目级 Markdown 记忆层**（参考 OpenMausBot `docs/memory.md` & `docs/plans/2026-09-25-memory-layer.md`）：纯 Markdown + YAML frontmatter + SQLite FTS 自动召回 + `until YYYY-MM-DD` 过期自动归档 + 写入前 `redactSecrets` 密钥脱敏 + Prompt 防注入围栏 + `JOURNAL.md` 每次写入一键 Undo。
   - **不杀进程 `Steer vs Queue` 交互契约**（参考 OpenMausBot `docs/specs/steer-vs-queue.md`）：Bot 运行中按 `Enter` 零延迟加入待发队列；双击 `Enter` 或点击 **Steer** 通过协议层把纠正指令注入运行中回合（`steered | refused | indeterminate` 三态处理），禁止对运行中 Worker 随意 `SIGTERM`。
   - **单 `.md` 技能与团队包审批生命周期**（参考 OpenMausBot `server/skills.ts` & `package-export.ts`）：Agent 自学或外部导入的 Skill 默认停留在 `staged / disabled` 状态，需人类在卡片点击启用；导出团队包时强制剔除密钥、聊天记录、私有记忆与绝对路径。
3. **新建轻量化 `apps/studio-web`（React 19 + Vite + Tailwind），外科手术式摘取 OpenMausBot UI 精华，融入 TaroBird Clean-Room 理念与四层共享上下文图**：
   - 甩掉 OpenMausBot 中 `Electron`、`Boat 云 VM`、`Composio 商业代理`、`TTS 语音`、`吉祥物动画` 等 ~80% 重资产；
   - 合法复用/改造其成熟的 `DESIGN.md` 视觉规范、深浅双色 Token、`Simple / Advanced` 不重排双模式、流式 Markdown & 折叠工具卡片、内联审批卡、`⌘⇧K` 旁路追问与命令面板；
   - 融入 TaroBird 净室理念：右栏常驻上下文抽屉（`Live Preview 17421` + 参考图并排对照 + 只读 `Files & Line-Diff` 行级 `[file:line]` 批注直注入 `Queue/Steer`）以及极简呼吸点状态指示（`Running / Needs Review / Idle`），彻底消除红点徽标噪音；
   - 构建产物直接内嵌/伺服于 `agent-kernel` 单体二进制，继续由 `~2MB` 跨平台原生桌面壳 `agent-kernel-hud` 加载（零 Electron 包袱，全平台通用）。

---

## 三、对齐四层工作区模型，超越 Grok Bot 的三大护城河

对应用户目标架构图（`Teammates → Coordinators → Agents → Shared Context`）：

1. **突破单厂商云锁死**：Grok Bot 绑定 xAI 云主机与单一生态；我们本地优先统筹用户已有的 Codex / Antigravity / Claude Code / Gemini / Grok 订阅与 API 槽位，额度枯竭自动同梯队无缝接力。
2. **项目级 6 大共享上下文取代单 Bot 孤岛**：OpenMausBot 的记忆和工作目录按单 Bot 割裂；我们将 **`Plans / Docs / Designs / Tasks / Skills / Memories`** 全部提升到项目根级 [`.studio/`](../../.studio/README.md) 真相源，由 `PM / Design / Eng / Critic` 等多个 Coordinator 与所有并行 Agent 共同读写并由 Git 版本化追踪。
3. **双轨运行保障软件工程交付质量**：调研/原型/讨论支持在共享区秒级轻量对话与 1-Click Git Undo；多文件重代码改动自动进独立 Git Worktree 并行执行，经过 `Combiner` 合入检查 + 无头浏览器真实截图对照参考图 + 异构 `Critic` 审查后交付。

---

## 四、实施顺序（严禁一步大泥球）

- **Phase 1（本轮完成）**：建立互联互通的 `.studio/` 六大共享上下文体系与治理互链（[`.studio/README.md`](../../.studio/README.md) → [`.studio/plans/`](../../.studio/plans/PLAN-001-studio-next-architecture.md) / [`.studio/docs/`](../../.studio/docs/INDEX.md) / [`.studio/designs/`](../../.studio/designs/DES-001-studio-ui-spec.md) / [`.studio/tasks/`](../../.studio/tasks/BOARD.md) / [`.studio/skills/`](../../.studio/skills/REGISTRY.md) / [`.studio/memories/`](../../.studio/memories/PROJECT_MEMORY.md)）。
- **Phase 2（下一步 Rust 内核）**：落地 `src/runtime.rs`（`Assignment` 状态机）、`src/steer.rs`（`Steer vs Queue`）、`src/memory.rs`（Markdown/FTS/TTL/Undo）与 `src/skills_pkg.rs`（Staged Skill/Team 包）（见 [ROADMAP `T-16`](../ROADMAP_CHECKLIST.md)）。
- **Phase 3（React Studio 前端）**：搭建 `apps/studio-web` 并对接 `17420/17421` 与 `agent-kernel-hud`（见 [ROADMAP `T-17`](../ROADMAP_CHECKLIST.md)）。
- **Phase 4（端到端实战闭环）**：真实项目全链路跑通与单 `.md` 团队包互导验证（见 [ROADMAP `T-18`](../ROADMAP_CHECKLIST.md)）。
