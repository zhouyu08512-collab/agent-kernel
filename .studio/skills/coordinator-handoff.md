---
id: SKL-001
slug: coordinator-handoff
title: 跨 Coordinator 结构化交接与只读咨询规范
version: 1.0.0
status: active
applies_to: [pm, design, eng, critic]
requires_tools: []
secret_free: true
---

# `SKL-001`：跨领域 Coordinator 协同交接守则

## 触发场景
当任意 Coordinator（如 `pm`、`design`、`eng`、`critic`）需要请求另一个领域的专业判断、移交明确产出或同步关键状态变更时遵守本规范。

## 执行协议
1. **先分清动作类型**：
   - 仅需对方给出判断、架构意见或规范核对，但不需要改代码 → 使用 **`consult`**（只读隔离模式，禁止副作用）；
   - 需要对方基于你已固化的契约或原型产出真实交付物 → 使用 **`handoff`**（必须列出输入文件引用、允许改动范围、验收证据要求）；
   - 仅同步已发生事实（例如视觉 Token 已更新） → 使用 **`notify`**。
2. **禁止层层失真转述**：所有 `handoff` 必须保留用户原始需求引用与核心约束，不允许只传一句模糊总结。
3. **守住深度上限**：除已配置 `can_delegate: true` 的顶层 Coordinator 外，任何单步子 Worker 不得再次向外发起多跳任务委托；遇到超出当前轨道权限的重代码修改，自动转交轨道 B（Git Worktree 隔离工作区）。
4. **失败与阻断显式上报**：若发现前置契约矛盾或关键信息缺失，禁止猜想补齐——立即暂停并返回具体冲突点给发起方或交由人类 Teammate 拍板。
