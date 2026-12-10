# AGENTS.md · `agent-kernel` 工程协作与文档互链规范

> 本文件作为仓库级结构化治理协议，约束所有参与 `agent-kernel` 开发的本地/云端 Agent 与人类协作者。每次发现新问题、提出新需求或落地新功能，必须遵守本文件定义的**「独立专责 + 双向互链」文档同步机制（[REQ-033](./docs/REQUIREMENTS.md#req-033)）**。

---

## 1. 五类核心文档的分工边界与互链矩阵

每份 `.md` 文档保持**独立、清晰、单责**，不得把所有内容混杂在一个巨型文件里；同时通过显式 ID（`BUG-xxx` / `REQ-xxx` / `T-xxx`）与 Markdown 相对路径形成可追溯闭环：

| 文档 | 唯一职责 | 必须链接的对象 | 禁止堆砌的内容 |
|---|---|---|---|
| [docs/BUGLOG.md](./docs/BUGLOG.md) | 实测故障台账：发现时间、复现证据、根因剖析、状态（`Open`/`Fixed`） | 关联的 `REQ-xxx` 与验收测试/提交 | 长篇交互选型论证、未拆解的远期愿望 |
| [docs/REQUIREMENTS.md](./docs/REQUIREMENTS.md) | 规格与契约真相：详细能力需求（`REQ-xxx`）、协议字段、验收标准与状态 | 引发该需求的 `BUG-xxx`、调研依据与 `ROADMAP_CHECKLIST.md` | 具体排期顺序与微调吐槽 |
| [docs/ROADMAP_CHECKLIST.md](./docs/ROADMAP_CHECKLIST.md) | 唯一全量排期与进度清单：`[x]`/`[~]`/`[ ]`、原子子任务 `T-xxx`、涉及文件与验收里程碑 | 对应的 `REQ-xxx`、`BUG-xxx` 与调研决策文件 | 大段背景分析与重复规范正文 |
| [docs/research/](./docs/research/) | 外部架构对比、UX 范式评估、取舍裁决记录（如 `openmausbot-synthesis.md`、`tarobird-deep-dive.md`、`interaction-paradigm-decision.md`） | 落地承接的 `REQ-xxx` 与 `T-xxx` | 已过期且未标状态的历史草稿 |
| [.studio/](./.studio/README.md) | 项目级六大共享上下文工作区（`Plans / Docs / Designs / Tasks / Skills / Memories`）：供 Teammates、Coordinators 与并行 Agent 共读共写 | 关联 [docs/REQUIREMENTS.md](./docs/REQUIREMENTS.md)、[docs/ROADMAP_CHECKLIST.md](./docs/ROADMAP_CHECKLIST.md) 与 [NOTICE](./NOTICE) | 禁止存明文 API Key/Token/私密聊天归档 |
| [skills/agent-kernel/SKILL.md](./skills/agent-kernel/SKILL.md) | 宿主 Agent（Codex / Antigravity / Claude Code）接入守则、强制闸门流程与 CLI 调用规范 | CLI 真实参数、`approve-gate`/`reject-gate`/`--resume-task` | 跳过人类闸门的快捷绕过建议 |

### 强制同步规则（No Orphan Issue Rule）
1. **发现即双写**：凡在实战中暴露出结构性缺陷或新需求，必须同时在 [docs/BUGLOG.md](./docs/BUGLOG.md)（若为 Bug）、[docs/REQUIREMENTS.md](./docs/REQUIREMENTS.md)（补入或更新 `REQ-xxx`）与 [docs/ROADMAP_CHECKLIST.md](./docs/ROADMAP_CHECKLIST.md)（挂入对应 Milestone 与 `T-xxx`）三处留痕并互链。
2. **闭环即同更**：任何提交关闭一个 `BUG-xxx` 或完成一个 `REQ-xxx` 时，必须在同一提交中将 `BUGLOG.md` 标为 `Fixed`、`REQUIREMENTS.md` 标为 `Done`、`ROADMAP_CHECKLIST.md` 勾选为 `[x]`，并写出真实可复现的测试名称。
3. **产物可读出口**：所有多切片运行或审查产出的 `.md` 研究/设计文档，必须同时导出可读副本到目标仓库的 `.agent-kernel/review/<task_id>/` 目录（严禁只留在未合并的 Git 分支树内让人类靠 `git show` 挖掘）。

---

## 2. 开发、测试与硬闸门铁律

1. **Gate 1 物理拦截不可绕过**：在 `run-swarm` / `run-live` 中，`intent` 闸门默认锁定为 `Pending`。未经人类通过 `agent-kernel approve-gate` 或 Mission Control UI（`Approval Gate` 卡片）批准，`SwarmScheduler` 物理禁止派发 `Implement`、`RacePrototype` 与 `SemanticReview` 切片。禁止在新需求或 UI/架构任务中默认注入 `--auto-approve-intent`。
2. **验证顺序**：改动 Rust 源码后提交前必须全部通过：
   ```bash
   sh -n adapters/*.sh
   cargo fmt --check
   cargo clippy --all-targets -- -D warnings
   cargo clippy --manifest-path apps/hud/Cargo.toml --all-targets -- -D warnings
   cargo test
   ```
3. **临时分支卫生**：临时并行切片分支 `kernel/<task_id>/*` 必须在任务收尾与 `doctor --fix` 时自动清理；交付分支 `ak/<task_id>`（或 `ak/<task_id>-wip`）与 `main` 严禁误删。
4. **许可证与第三方来源合规**：本仓库采用 PolyForm Noncommercial 1.0.0 + 商业双许可，不得在自动化重构中删除或篡改 `LICENSE`、`COMMERCIAL_LICENSE.md` 与 `NOTICE`。摘取 `OpenMausBot` 核心 Apache-2.0 代码时，必须严格排除 `enterprise/` 与商标吉祥物并在派生文件保留原声明与修改说明；**严禁复制或移植任何 `tarobird`（AGPL-3.0-only）源码**（[openmausbot-synthesis.md](./docs/research/openmausbot-synthesis.md)）。
