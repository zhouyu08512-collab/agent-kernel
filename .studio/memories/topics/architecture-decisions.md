---
id: MEM-TOPIC-ARCH
title: 架构与协议决策沉淀
description: 记录 Agent Kernel Next（方案 1）的核心架构裁决、四层协作模型、双轨安全机制与许可证边界
aliases: [arch, scheme-1, assignment, dual-track, license]
updated_at: 2026-12-10
---

# Topic · 架构与协议决策沉淀

1. **为什么选方案 1 而非全量 Fork OpenMausBot**：
   - OpenMausBot 全仓 11,903 个文件包含 Electron、Node 24、云桌面 VM、语音、吉祥物与企业版鉴权等大量冗余；
   - 其底层状态以“单 Bot 私有目录”为中心，且路线图自身明确尚未实现跨厂商多账号真实额度路由与客观验收；
   - `agent-kernel` 已有经过 35 项测试验证的 Rust 多账号配额、断网自愈、Worktree 并行隔离与异构验收底座，只抽取 OpenMausBot（Apache-2.0）前端组件与核心作业/记忆/技能/Steer 协议思想性价比最高。
2. **双轨执行平衡“对话快感”与“工程可靠性”**：
   - 讨论/调研/文档/单文件原型走轻量共享轨 + Pre-turn `checkpoint_sha` 1-Click Undo；
   - 多模块代码更改走 Git Worktree 并行隔离 + `Combiner` + `Anti-Gaming` + 异构 `Critic`。
3. **防雪崩并发治理**：
   - 统一 `Assignment` 运行时支持 `busy -> waiting` 唤醒；
   - 默认 `MAX_DEPTH = 1`，仅顶层 Coordinator 可展开子作业并受预算熔断器约束。
