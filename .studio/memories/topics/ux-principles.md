---
id: MEM-TOPIC-UX
title: 交互设计与反退化原则沉淀
description: 记录 Calm-by-default、Simple/Advanced 双模式、不打断 Steer/Queue 与反“监控面板”教训
aliases: [ux, ui, calm, steer, diff, anti-mockup]
updated_at: 2026-12-10
---

# Topic · 交互设计与反退化原则沉淀

1. **反“监控面板/空壳演示页”历史教训**：
   - 早期静态预览页把底层管道状态（`task_id`、`GATE_BRIEF`、`inject_note`）和红点角标直接堆在首屏，让工作室看起来像枯燥的 DevOps 报警器，已被用户明确否决；
   - 新一代 Studio 必须以**「人机协作、创作原型、真实验收产物」**为中心，日常安静克制，只在需要决策或审阅时呈现结构化动作。
2. **Simple vs Advanced 不重排布局**：
   - `Simple` 默认隐藏 Token 账本与底层机器参数；
   - 切到 `Advanced` 时仅在相同三栏结构内原地展开真实模型、5h/Weekly 额度与命中上下文。
3. **交互性能与不杀进程原则**：
   - 流式行严禁入场动画，保证万行日志不掉帧；
   - Bot 运行时按 Enter 零延迟排队，双击 Enter 或点 Steer 协议插话，绝不粗暴 `killpg` 断思考。
