# AGENTS.md (`studio-next` Minimal Root Instructions)

> [K385 变更与验收范围](../docs/traces/V51-K-001.md#k385) · K 版验证按用户指定范围执行。局部验证只说明受测路径，独立验收和正式发布仍须分别记录。

- Verify before commit: `./scripts/verify.sh` (runs formatting, clippy `-D warnings`, `git_probe` worktree/ZERO-RUN tests, `E1-E8` CI gates, and read-only `studio-next-acceptance` checks).
- North Star (`#0`): help users turn ideas into verified reality with minimal trial-and-error and rework, leveraging verified human methods and advancing AI while preserving user sovereignty.
- Conflict order: Human authorization > Verified facts & counterexamples > Judgeable small preview > Resource cost.
- Stop and ask human (with 2 concrete options) when an action is irreversible, crosses an approval boundary, or has user-visible ambiguity not settled by code/tests.
- Minimal necessary comments (`ADR-023`): keep only third-party license/modification headers, `SAFETY:`/`FFI:` preconditions, `CONCURRENCY:`/`CRASH-RECOVERY:`/`OS-INVARIANT:` constraints, or non-obvious `RATIONALE:`; express behavior through strong types and executed positive/negative contract tests.
- Never claim `PASS` without independent observed evidence (`UNVERIFIED` when unobserved). Formal release follows Option A 5-gate verification only.

## AKS · 旧开发技能永久退役

所有角色均禁止调用、注入、重新注册或从历史档案恢复用户指定的 Opus 5.6 旧开发技能及内置映射。以 `crates/orchestrator/src/retired_skill_ids.txt` 为准。旧指令与日志仅供审计。新流程见 `docs/SKILLS_CHEATSHEET.md`。不得自动扩大角色权限。
