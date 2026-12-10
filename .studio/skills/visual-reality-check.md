---
id: SKL-002
slug: visual-reality-check
title: 实机渲染截图与参考基准对比检查（Staged 示例）
version: 1.0.0
status: staged
applies_to: [design, critic]
requires_tools: [headless_browser]
secret_free: true
---

# `SKL-002`：UI 实机渲染与参考基准对比检查规范

> **状态说明**：本技能处于 **`staged`（待批准启用）** 状态，演示 [REGISTRY.md](./REGISTRY.md) 的安全入库原则——在 Phase 2/3 接入人类点击启用与无头浏览器工具前，不会自动污染现役 Coordinator Prompt。

## 检查清单
1. **真实渲染，绝不盲看源码打分**：禁止仅凭读取 HTML/React 源码打高分；必须实际启动孤立预览或无头浏览器加载页面。
2. **双视口与双主题检查**：至少抓取桌面宽屏与窄屏视图，核对明暗两套主题下主要文字对比度（`>= 4.5:1`）及交互热区不重叠、无横向溢出。
3. **行为真实性拦截**：若参考要求包含可交互控件（切换、拖拽、队列编辑、弹窗），必须真实点击并断言 DOM 状态变化，存在纯静态假按钮时立即判为失败并封顶评分（[REQ-021](../../docs/REQUIREMENTS.md)）。
4. **参考图并排举证**：将真实渲染截图导出至 `.agent-kernel/review/` 供人类在右栏直接对比拍板。
