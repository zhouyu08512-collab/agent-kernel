---
id: SKILLS-REGISTRY
title: 可移植技能库与安全审批生命周期（Shared Skills）
status: active
owners: [pm, eng, critic]
related_reqs: [REQ-035]
updated_at: 2026-12-10
---

# Shared Context · `Skills` 注册表与安全审批协议

> **核心安全原则（借鉴 OpenMausBot `server/skills.ts` & `package-export.ts`）**：  
> 1. **默认禁用入库（Imports Land Staged/Disabled）**：无论是从外部 GitHub URL / 本地文件导入的团队技能包，还是 Agent 在任务完成后总结沉淀的“新学技能”，入库时状态一律强制设为 `staged` 或 `disabled`，**未经人类读过并点击启用，绝不会注入任何 Coordinator 的 Prompt**；  
> 2. **脱敏分享（Sanitized Export）**：将团队配置（Coordinators + Skills + Playbooks）分享给其他人或开源发布时，导出包永远剥离 `.studio/memories/`、聊天历史、API 密钥、账号 Token 指针与本机绝对路径。

---

## 一、技能与团队包清单

| Skill ID | 文件 | 名称 | 当前状态 | 适用 Coordinator | 用途说明 |
|---|---|---|---|---|---|
| `SKL-001` | [coordinator-handoff.md](./coordinator-handoff.md) | 跨领域 Coordinator 结构化交接规范 | `active` | 全部 Coordinator | 规范 `consult / handoff / notify` 三种横向协作的数据包格式与禁止越权边界 |
| `SKL-002` | [visual-reality-check.md](./visual-reality-check.md) | 实机渲染截图与参考基准对比检查 | `staged` | `design`, `critic` | 约束有 UI 任务在宣称完成前必须执行真机截图对比参考图，并拦截静态假页面与零交互元素 |

---

## 二、可移植单 `.md` 技能文件格式标准

每个文件放在 `.studio/skills/<slug>.md`，头部携带标准 YAML Frontmatter，下方用普通人类与大模型皆可读懂的 Markdown 正文编写步骤与禁忌：

```yaml
---
id: SKL-xxx
slug: example-skill
title: 技能名称
version: 1.0.0
status: staged          # staged | active | disabled
applies_to: [eng]     # 允许注入的 Coordinator 列表
requires_tools: []    # 所需前置工具声明（用于能力校验）
secret_free: true     # 导出与入库校验标记
---
```
