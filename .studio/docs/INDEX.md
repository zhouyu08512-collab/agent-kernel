---
id: DOCS-INDEX
title: Shared Docs 总索引（工程真相源地图）
status: active
owners: [pm, eng]
updated_at: 2026-12-10
---

# Shared Context · `Docs` 总索引

> **原则**：**单一真相源，不写两份重复正文**。工程级需求、缺陷与排期继续沉淀在仓库根 `docs/`（遵循 [AGENTS.md](../../AGENTS.md)），`.studio/docs/` 负责把多角色协作编制与工程真相源串联成同一张地图。

---

## 一、团队协作与角色编制（`.studio/docs/`）
- [coordinators-roster.md](./coordinators-roster.md)：四大默认 Coordinator（`PM`、`Design`、`Eng`、`Critic`）的职责边界、横向协同协议、双轨执行守则与自定义规则。
- [Shared Context 总规范](../README.md)：`.studio/` 六大支柱结构与 ID 互链协议。

## 二、方案与视觉设计（`.studio/plans/` & `.studio/designs/`）
- [PLAN-001 · Agent Kernel Next 架构与 Phase 1–4 蓝图](../plans/PLAN-001-studio-next-architecture.md)
- [DES-001 · Studio UI/UX 交互与组件迁移规范](../designs/DES-001-studio-ui-spec.md)

## 三、任务、技能与项目记忆（`.studio/tasks/` & `skills/` & `memories/`）
- [BOARD.md](../tasks/BOARD.md)：统一 `Assignment` 运行时状态机说明与当前实时任务板。
- [skills/REGISTRY.md](../skills/REGISTRY.md)：技能清单、Staged 审批规则与可移植 `.md` 团队包协议。
- [memories/PROJECT_MEMORY.md](../memories/PROJECT_MEMORY.md)：项目常驻长期记忆（按日主题与 TTL 治理）及 [JOURNAL.md](../memories/JOURNAL.md) 撤回流水。

## 四、仓库级权威规格、Bug 账本与调研裁决（`../../docs/`）
- [ARCHITECTURE.md](../../ARCHITECTURE.md)：微内核底层模块结构与调度/容灾设计。
- [REQUIREMENTS.md](../../docs/REQUIREMENTS.md)：全量功能需求 `REQ-001 ~ REQ-036`。
- [BUGLOG.md](../../docs/BUGLOG.md)：实测故障台账 `BUG-001 ~ BUG-015`。
- [ROADMAP_CHECKLIST.md](../../docs/ROADMAP_CHECKLIST.md)：全量排期清单与里程碑勾选状态。
- [openmausbot-synthesis.md](../../docs/research/openmausbot-synthesis.md)：OpenMausBot + TaroBird + Grok Bot 三方融合与协议合规裁决（方案 1）。
- [tarobird-deep-dive.md](../../docs/research/tarobird-deep-dive.md)：TaroBird 净室架构拆解报告（AGPL 源码隔离声明）。
- [interaction-paradigm-decision.md](../../docs/research/interaction-paradigm-decision.md)：独立原生伴侣壳与权限隔离裁决。
- [NOTICE](../../NOTICE)：Apache-2.0 第三方声明与零 AGPL 洁净声明。
