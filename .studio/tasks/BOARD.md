---
id: TASKS-BOARD
title: 统一 Assignment 生命周期规范与全局任务看板
status: active
owners: [pm, eng]
related_reqs: [REQ-034, REQ-035, REQ-036]
updated_at: 2026-12-10
---

# Shared Context · `Tasks`（统一 `Assignment` 运行时与推进看板）

> **权威总排期表**：完整原子子任务台账与历史里程碑同步维护在 [ROADMAP_CHECKLIST.md](../../docs/ROADMAP_CHECKLIST.md)；本看板作为 `.studio/` 内部按四层模型运转的实时作业与状态视图。

---

## 一、统一 `Assignment` 状态机与调度约束（Phase 2 落地准则）

借鉴 OpenMausBot `docs/runtime-contract.md` 与 `2026-08-31-07-delegation-task-board.md`，未来所有来源的任务（1对1对话、Team Room `@点名`、Coordinator 自动拆单、定时任务）统一使用同一种 `Assignment` 记录：

```text
queued ──admit──> running ──end──> completed | failed | cancelled (不可逆终态)
                    │  ├── 依赖槽位/成员正忙 ──> waiting ──空闲唤醒──> running
                    │  └── 需人类拍板 (Gate / Skill / 歧义) ──> needs_input ──审批通过──> running
                    └── 进程异常重启时处于未完成态 ──> paused (等待人工 Resume，绝不失控重跑)
```

### 三条核心铁律
1. **终态不可逆（Terminal Means Terminal）**：一旦进入 `completed / failed / cancelled`，绝不允许原地改回 `running`；如需重做必须新建子 `Assignment`（带 `parent_id`）保留完整血缘。
2. **忙则等待，绝不盲失败**：依赖槽位达并发上限或目标 Coordinator 正在处理前一个回合时，记录停在 `waiting` 并订阅唤醒事件，空闲立刻无缝继续，**不消耗 `max_handoffs` 重试次数**。
3. **默认 `depth <= 1` 零无限套娃**：普通执行 Agent 不可继续派生下游；仅 [coordinators-roster.md](../docs/coordinators-roster.md) 标为 `can_delegate: true` 的 Coordinator 可以按 DAG 拆单，且受项目与任务总预算双熔断控制。

---

## 二、当前演进看板（`PLAN-001` Phase 1–4 同步状态）

| Task ID | 所属阶段 | 负责人 | 状态 | 核心交付与验收证据 | 关联文档 |
|---|---|---|---|---|---|
| `T-15` | Phase 1 | `pm` + `architect` | **Done ✅** | 建立 `.studio/` 六大共享上下文目录与互联文档、`openmausbot-synthesis.md`、`NOTICE`、更新 `AGENTS.md` / `REQUIREMENTS.md` / `ROADMAP_CHECKLIST.md`；全部链接与密钥体检零问题 | [PLAN-001](../plans/PLAN-001-studio-next-architecture.md) · [ROADMAP `T-15`](../../docs/ROADMAP_CHECKLIST.md) |
| `T-16` | Phase 2 | `eng` + `critic` | **Done ✅** | Rust 侧已落地并验通 `src/runtime.rs`（`Assignment` 树与唤醒队列）、`src/steer.rs`（`Steer vs Queue` 三态协议）、`src/memory.rs`（主题索引/TTL/`redactSecrets`/Journal Undo）、`src/skills_pkg.rs`（Staged Skill & 脱敏 Team 包）、`004` 迁移与 `/api/studio/*` + `/api/diff` + `/api/events/stream` SSE；全套 **40/40** 测试通过 | [PLAN-001](../plans/PLAN-001-studio-next-architecture.md) · [REQ-034 / REQ-035](../../docs/REQUIREMENTS.md) |
| `T-17` | Phase 3 | `design` + `eng` | **Done ✅** | 已落地轻量 React 19 + Vite + Tailwind CSS v4 `apps/studio-web/` 单文件构建并内嵌至 `src/live_ui.rs` 与 `agent-kernel-hud`，集成 `Simple/Advanced` 双模式、6 大共享上下文视图、15% `<A2uiCardRenderer />`、`Steer/Queue`、行级 Diff 批注、17421 参考图对照与 SSE 推流 | [DES-001](../designs/DES-001-studio-ui-spec.md) · [REQ-036](../../docs/REQUIREMENTS.md) |
| `T-18` | Phase 4 | 全团队（`pm/design/eng/critic`） | **Next（下一阶段）** | 在真实项目上跑通完整“需求→原型参考图校对→多 Worktree 编码→异构真实验收”闭环，并验证单 `.md` 团队/技能包导出与干净仓库复现 | [openmausbot-synthesis.md](../../docs/research/openmausbot-synthesis.md) |
