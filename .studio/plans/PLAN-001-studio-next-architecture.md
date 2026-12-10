---
id: PLAN-001
title: Agent Kernel Next · 四层共享上下文架构与混合重构蓝图（方案 1）
status: active
owners: [pm, architect, eng]
related_reqs: [REQ-034, REQ-035, REQ-036]
related_tasks: [T-15, T-16, T-17, T-18]
updated_at: 2026-12-10
---

# `PLAN-001`：`Agent Kernel Next` 总体架构与分阶段演进方案（方案 1）

> **关联调研**：[openmausbot-synthesis.md](../../docs/research/openmausbot-synthesis.md) · **交互规范**：[DES-001](../designs/DES-001-studio-ui-spec.md) · **任务看板**：[BOARD.md](../tasks/BOARD.md)

---

## 一、核心设计目标

整合 `OpenMausBot`（Apache-2.0）、`TaroBird`（仅净室借鉴思想）与 `Grok Bot` 的各自优势，基于 `agent-kernel` 现有 Rust 多账号容灾与工程验收内核，落地一套 **“Teammates → Coordinators → Parallel Agents → 6 大 Shared Context”** 四层多智能体协同工作室：

1. **超越 Grok Bot 的单厂商云锁死**：本地统筹用户已有的 Codex / Antigravity / Claude Code / Gemini / Grok 订阅与 API 槽位，支持 5h/Weekly 真实余量感知、缓存亲和调度、同梯队容灾与断网自愈；
2. **超越 OpenMausBot 的单 Bot 记忆孤岛与 Electron 重包袱**：用项目级 `.studio/` 六大共享上下文取代单 Bot 私有目录；用轻量 `apps/studio-web`（React 19 + Vite + Tailwind）+ 2MB 原生 WebView 桌面壳（`agent-kernel-hud`）取代 11,900 文件 Electron；
3. **超越无护栏聊天室的代码失控**：轻量讨论/原型直接快跑 + Git Undo，重代码改动自动进入独立 **Git Worktree 并行执行 → `Combiner` 合并 → 防作弊检查 → 参考图实机对照 → 异构 `Critic` 审查**。

---

## 二、四层系统架构图

```mermaid
flowchart TB
    subgraph Teammates["Layer 1 · Teammates（人类协作者 / 角色视角）"]
        PM_H["PM / 决策者"]
        DES_H["Designer / 视觉把关"]
        ENG_H["Engineer / 架构把关"]
    end

    subgraph Coordinators["Layer 2 · Coordinators（领域总控 · 可自定义 · 允许横向协同 & 多跳拆单）"]
        C_PM["PM Coordinator<br/>需求澄清 · 调研 · 路线规划"]
        C_DES["Design Coordinator<br/>视觉风格 · 交互原型 · 截图对比"]
        C_ENG["Eng Coordinator<br/>契约冻结 · Worktree 编码 · 联调"]
        C_CRI["Critic Coordinator<br/>独立异构审查 · 实机行为验收"]
        C_PM <-->|consult / handoff| C_DES
        C_DES <-->|spec & preview sync| C_ENG
        C_ENG <-->|evidence & findings| C_CRI
    end

    subgraph Runtime["Layer 3 · Rust 内核调度与并行 Agents（统一 Assignment 运行时）"]
        RT["Assignment Engine<br/>(queued / running / waiting / needs_input / review / done)"]
        STEER["Steer vs Queue<br/>(Enter 排队 · 双击直插不杀进程)"]
        MEM_ENG["Memory & Skill Engine<br/>(FTS 召回 · TTL · redactSecrets · Staged 审批)"]
        KERN["已有高可靠底座<br/>(多账号 QuotaLedger · 断网自愈 · Worktree Combiner · Anti-Gaming)"]
    end

    subgraph Context["Layer 4 · Shared Context（.studio/ 单一项目真相源 · Git 版本化）"]
        P["Plans<br/>PLAN-001.."]
        D["Docs<br/>INDEX / Roster / BUG / REQ"]
        DE["Designs<br/>UI Spec / 参考图 / 实机截图"]
        T["Tasks<br/>BOARD / Assignments / Diff"]
        S["Skills<br/>Staged / Active .md 技能包"]
        M["Memories<br/>PROJECT_MEMORY / Topics / Journal"]
    end

    PM_H --> C_PM
    DES_H --> C_DES
    ENG_H --> C_ENG
    C_PM & C_DES & C_ENG & C_CRI --> RT
    RT <--> STEER & MEM_ENG & KERN
    KERN <--> P & D & DE & T & S & M
```

---

## 三、分阶段核心模块规划

### Phase 1（当前阶段 · 已就绪）：六大共享上下文与互链治理体系
- 落地 `.studio/` 六大目录与规范文档；
- 建立根 `NOTICE` 与三方合规调研文档 [openmausbot-synthesis.md](../../docs/research/openmausbot-synthesis.md)；
- 同步更新 [AGENTS.md](../../AGENTS.md)、[REQUIREMENTS.md](../../docs/REQUIREMENTS.md)（新增 `REQ-034..036`）与 [ROADMAP_CHECKLIST.md](../../docs/ROADMAP_CHECKLIST.md)（新增 `Milestone 3.5`）。

### Phase 2（下一步 · Rust 核心模块扩展 `T-16`）
在 `agent-kernel/src/` 中保持现有 `scheduler.rs` / `quota_sync.rs` / `git_workspace.rs` / `verifier.rs` 不回归的前提下，新增或升级 4 个核心模块：
1. **`src/runtime.rs`（统一 `Assignment` 运行时）**：
   - 新增 SQLite 表 `assignments` 与不可变审计表 `assignment_events`（借鉴 OpenMausBot `docs/runtime-contract.md`）；
   - 实现 `work`（交付任务）、`consult`（只读咨询，不触发副作用）、`notify`（单向同步）三种 Coordinator 协同模式；
   - 实现 **Busy-Wait 自动唤醒**（目标 Coordinator 或账号池满时进入 `waiting`，前置完成立即恢复而非报错）及 **重启保护**（未完成 `running/waiting` 重启后转为 `paused` 等人类点 Resume）；
   - 默认 `MAX_DEPTH = 1` 防止无界递归，仅对 [coordinators-roster.md](../docs/coordinators-roster.md) 中 `can_delegate: true` 的 Coordinator 放开并受预算熔断保护。
2. **`src/steer.rs`（不杀进程 `Steer vs Queue` + Pending Queue）**：
   - 将等待指令从聊天记录剥离为可编辑/可重排的 `pending_queue`；
   - 定义三态响应 `Steered | Refused | Indeterminate`：优先通过引擎原生边界（如 Codex `turn/steer` / Claude mid-turn channel）注入纠偏，仅在明确未投递（`Refused`）时回退队列，禁止通过 `killpg` 粗暴杀停活跃对话来“纠偏”。
3. **`src/memory.rs`（项目级共享记忆层）**：
   - 解析与写回 `.studio/memories/PROJECT_MEMORY.md`、`.studio/memories/topics/*.md`（YAML frontmatter `title / description / aliases`）与 `JOURNAL.md`；
   - 建立 SQLite FTS 索引实现每轮自动精准召回（带注入防线围栏与字节上限）；
   - 实现 `until YYYY-MM-DD` 自动过期隐藏与归档、写入前 `redactSecrets` 自动打码，以及按 Journal 条目 **1-Click Undo**。
4. **`src/skills_pkg.rs`（可移植 Skill 与 Team 包管理）**：
   - 解析带 YAML frontmatter 的单 `.md` 技能文件（`.studio/skills/*.md`）；
   - 强制执行 **Import lands staged/disabled**（导入/自学习默认待审核，经人类 `Approve Skill` 后才会注入 Coordinator Prompt）；
   - 提供**脱敏团队包导出**：剔除密钥、对话历史、私有记忆、绝对路径与凭证指针。

### Phase 3（Frontend · `apps/studio-web` React 19 + Vite + Tailwind + HUD `T-17`）
- 按 [DES-001](../designs/DES-001-studio-ui-spec.md) 搭建独立前端工程 `apps/studio-web/`，摘取 OpenMausBot（Apache-2.0）核心组件并改造为六大共享上下文三栏工作台；
- `src/live_ui.rs` 提供 `/api/studio/context/*`、`/api/diff`（只读）、`/api/events/stream`（SSE 增量推流）、`/api/studio/steer` 与静态构建产物伺服（保留 `/console` 作为底层应急视图）；
- `apps/hud/src/main.rs` 继续作为 ~2MB 跨平台原生桌面壳承载 React Studio，同时保持托盘常驻与 OS 通知。

### Phase 4（端到端实战闭环与开源发布准备 `T-18`）
- 在 `cutkernel` 或全新全栈实战项目上端到端验证“PM 调研 → Design 原型对照参考图 → Eng 并行 Worktree 编码 → Critic 异构真实验收 → 行级 Diff 纠偏”完整闭环；
- 验证单 `.md` 团队配置包一键导出并在干净仓库复现。
