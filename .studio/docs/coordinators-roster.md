---
id: DOC-ROSTER
title: 四大 Coordinator 编制、横向协同与双轨执行守则
status: active
owners: [pm, design, eng, critic]
related_reqs: [REQ-034]
updated_at: 2026-12-10
---

# Coordinators 编制与多 Agent 协同规则

> **对应架构层级**：`Layer 1 (Teammates) → Layer 2 (Coordinators) → Layer 3 (Parallel Agents) → Layer 4 (.studio/ Shared Context)`。  
> 所有 Coordinator 均可在 `.agent-kernel/bots.json`（及后续 Studio 设置面板）自由增删改提示词、首选账号槽位与思考档位。

---

## 一、默认四大 Coordinator 编制

| ID | 名称 | 核心职责 | 允许读写支柱 | `can_delegate` | 首选路由偏好 |
|---|---|---|---|---|---|
| `pm` | **PM Coordinator（产品与调研总控）** | 澄清开发者意图、竞品调研、撰写/更新 `Plans` / `Docs` / `Tasks`、汇总团队进度、生成发布清单 | `Plans`, `Docs`, `Tasks`, `Memories`（只读 `Designs`/`Skills`） | `true` | 高推理长上下文槽位 |
| `design` | **Design Coordinator（设计与原型总控）** | 视觉 Token 体系、布局结构、可交互 HTML 原型、对照人类上传参考图与实机截图走查 | `Designs`, `Docs`, `Memories`（输出交互原型供预览） | `true` | 视觉/前端强项槽位 |
| `eng` | **Eng Coordinator（工程与架构总控）** | 接口契约冻结、将复杂功能拆分为并行 `Assignments`、拉起隔离 Git Worktree、组织自测与合入 | 全代码库（受双轨约束）、`Plans`, `Tasks`, `Memories` | `true` | 强编程/长上下文槽位（同梯队缓存亲和） |
| `critic` | **Critic Coordinator（独立异构验收官）** | 站在独立视角核对需求原话、执行测试与参考图比对、给出 P0/P1/P2 分级结论与可验交付证据 | 全仓**只读** + `.agent-kernel/review/` + `Tasks` findings | `false`（禁止二次套娃） | **强制异构（`avoid_same_vendor_as` 主实现者）** |

---

## 二、Coordinator 横向协同与层级防雪崩协议

1. **三种跨 Coordinator 通信语义（统一写入 `assignments`）**：
   - `consult`：**只读咨询**，受访 Coordinator 在隔离上下文回答问题，**禁止改文件或触发副作用**（例如 `Eng` 向 `Design` 确认某个暗黑模式 Token 的精确对比度）；
   - `handoff`：**任务交接**，附带目标产物路径、前置检查与期望验收标准（例如 `PM` 确认需求后通过 Gate 1 交接给 `Eng` 启动编码）；
   - `notify`：**单向广播**，仅写入目标话题或 Shared Context 变更提醒，不等待回执。
2. **深度限制（`MAX_DEPTH = 1` 默认值，来自 OpenMausBot 实证防线）**：
   - 普通被派发的 Worker Agent **无权限再次派发下级 Agent**（`depth >= 2` 物理拒绝），从结构上杜绝“无限套娃自转烧光周限额”；
   - 仅显式标记 `can_delegate: true` 的 Coordinator 可以按任务依赖并行拆出 `depth = 1` 子作业，且同时受 **任务总 Token 预算 + `max_handoffs`** 硬约束。
3. **群聊 Auto 智能路由**：
   - 在项目总群（Team Room）中若 `@点名`（如 `@Design @Eng`），严格按点名列表顺序或依赖执行；
   - 若不点名直接提问，支持开启 **Auto 轻量路由器**：数百毫秒内依据提问语义分派给最匹配的 Coordinator；超时或低置信度时安全回退至 `PM Coordinator`（永不阻塞用户发言）。

---

## 三、双轨执行安全边界（流畅对话与严谨代码的兼得之道）

| 任务类型 | 自动归入轨道 | 工作区权限 | 安全与恢复机制 |
|---|---|---|---|
| **讨论、调研、改写 `.studio/` 文档、单文件视觉原型初探** | **轨道 A · 轻量共享轨** | 在共享项目工作区直接读写（受禁写文件白名单保护） | 每次执行前自动记录 Git **`checkpoint_sha`**，UI 提供 **1-Click Undo**；不建重 Worktree 保持秒级对话手感 |
| **多模块源码开发、接口重构、并行功能切片、修复复杂 Bug** | **轨道 B · 并行隔离轨** | 强制经过 Gate 1 审批，拆分为独立 **Git Worktree** 并行执行 | `Combiner` 合成组合树 → `Anti-Gaming` 测试防作弊检查 → 本地实测 → 无头浏览器截图对照参考图 → 异构 `Critic` 审核 → 输出 `ak/<task_id>` 待人签收 |
