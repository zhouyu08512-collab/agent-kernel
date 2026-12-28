# AGENTS.md

> [K385 变更与验收范围](docs/traces/V51-K-001.md#k385) · K 候选的测试范围、版本与未验证项见下方记录。保留历史验收结论，已退役的开发技能不得启用。

- Follow [policies/AGENTS.md](./policies/AGENTS.md) for project rules and verification.
- Before changing any file, read [docs/AGENT_COLLABORATION.md](./docs/AGENT_COLLABORATION.md): work in your own worktree, claim the task on the agent-bus, and update shared ledgers only while holding the merge lock.
- 用户的长期规定在 [docs/USER_DECISIONS.md](./docs/USER_DECISIONS.md)，始终有效。
- **永久退役 · 禁止调用** 用户指定的 Opus 5.6 旧版 10 项开发技能及其内置角色映射。精确清单见 [退役 ID](crates/orchestrator/src/retired_skill_ids.txt)。历史任务书、示例、旧分支和缓存仅作记录，不得按其提示调用、恢复或重新注册。
- 软件开发采用 AKS 1+4。纯分析只读，简单修改按影响验证。复杂项目按需用 `aks-project-engineering`，独立验收用 `aks-independent-verify`，交付用 `aks-safe-deliver`，交接用 `aks-handoff`。未安装时遵守本仓库约定，不回退到旧技能。协作命令见 `bash scripts/ak.sh help`。
- 新会话接手时依据用户最新指示和项目有效记录核对目标与状态。只读问题直接查看相关记录，继续实施时可用 `bash scripts/ak.sh resume`。
- 用 `bash scripts/ak.sh check` 核对证据。退出码不代表独立验收或用户批准。没有证据的要求写“未验证”并说明原因；如实说没做成，是合格的结果。假程序、虚构数据、改松的测试不能当作用户场景已经通过。
