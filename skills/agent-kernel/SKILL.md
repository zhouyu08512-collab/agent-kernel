---
name: agent-kernel
description: Multi-agent swarm orchestrator, cross-vendor quota router, isolated worktree verifier, and Mission Control dashboard for Codex, Antigravity, Claude Code, and Gemini CLI. Use when dispatching multi-agent coding tasks, checking 5h/weekly quotas, reviewing isolated preview branches, or coordinating parallel swarms. (多智能体并行编排、跨平台额度路由、隔离工作树独立验收、任务控制台与双语状态看板)
---

# Agent Kernel (`agent-kernel`)

Use `agent-kernel` whenever a coding task benefits from parallel subagents across multiple AI providers, isolated Git worktrees, independent verification, or live progress monitoring.  
当任务需要跨平台多 Agent 并行拆解、独立工作树隔离、独立验收或实时进度监控时，优先使用 `agent-kernel`。

## Mandatory Human-Gate Discipline / 强制人工闸门铁律

1. **NEVER pass `--auto-approve-intent` on new features, UI/UX design, or architecture changes.**  
   在任何新功能、UI/UX 设计或架构重构任务中，**严禁私自附加 `--auto-approve-intent` 跳过 Gate 1 人类确认**。  
   (`--auto-approve-intent` is reserved strictly for deterministic CI tests or trivial pre-approved automation.)
2. **Present the readable brief BEFORE coding runs.**  
   By default, `run-swarm` / `run-live` executes Phase 1 (`Investigate` / `AmbiguityHunter`) and physically stops before any `Implement` / `RacePrototype` worktree starts, generating `.agent-kernel/review/<task_id>/GATE_BRIEF.md` and sending an OS notification + Mission Control `Approval Gate` banner.  
   默认运行时，系统先完成调研并在生成编码工作树前**物理停机**，产出 `.agent-kernel/review/<task_id>/GATE_BRIEF.md`。请先向用户展示简报摘要并等待人类批复，再继续编码切片。
3. **Docs & cross-link governance (`AGENTS.md`).**  
   Whenever working in `agent-kernel` (or any repo with `BUGLOG.md` / `REQUIREMENTS.md` / `ROADMAP_CHECKLIST.md`), keep all issues, requirements, and checklist items synchronized with bidirectional links.

## Core Commands / 核心命令 (macOS / Linux / Windows)

1. **Preflight, orphan cleanup & live quota sync / 预检、残枝清理与真实额度同步**:
   ```bash
   agent-kernel doctor --repo <repo_path> --fix
   ```
   - Checks installed CLIs (`git`, `agy`, `codex`, `claude`, `gemini`), auth profiles, stale worktrees, orphan `kernel/*` branches, and live 5h/Weekly quota headroom.
   - 检测本机 CLI、登录目录、残留工作树与无主 `kernel/*` 临时切片分支（绝不删 `main` 与 `ak/*`），同步真实 5小时/每周配额；老版本 SQLite 会先备份 `.bak-v04-*` 后自动无感升级。

2. **Launch Mission Control + Isolated Artifact Preview / 启动双语控制台与只读预览**:
   ```bash
   agent-kernel ui --repo <repo_path>
   ```
   - **Mission Control / 任务控制台 (Authenticated)**: `http://127.0.0.1:17420/` (includes top **Approval Gate** card, `中文 / EN` toggle, A2UI v1.0 surface & PWA install)
   - **Artifact Preview / 隔离产物只读预览 (Isolated CSP)**: `http://127.0.0.1:17421/` (safely serves both `ak/<task_id>` artifacts and `.agent-kernel/review/<task_id>/` briefs & exported `.md` docs)
   - Also available via the cross-platform lightweight companion `agent-kernel-hud` (macOS Menu Bar / Windows Tray / Linux AppIndicator).

3. **Run a gated multi-agent swarm / 启动带真实硬闸门的并行编排**:
   ```bash
   # Step A: Research + generate GATE_BRIEF.md, then physically pause before coding slices
   agent-kernel run-swarm --repo <repo_path> --goal "<goal>" --must-have "<req>" --ref-image <path>

   # Step B (after human reviews GATE_BRIEF.md): Approve Gate 1 via CLI or Mission Control UI, then resume
   agent-kernel approve-gate --repo <repo_path> --task-id <task_id> --gate intent
   agent-kernel run-swarm --repo <repo_path> --resume-task <task_id> --goal "<goal>"

   # Or reject with feedback:
   agent-kernel reject-gate --repo <repo_path> --task-id <task_id> --gate intent --note "<revision>"
   ```
   - Supports `--wait-for-approval` when running interactively alongside Mission Control UI (`http://127.0.0.1:17420/`).
   - After Combiner finishes, readable `.md` review files are automatically exported to `.agent-kernel/review/<task_id>/` and temporary `kernel/<task_id>/*` branches are pruned.

4. **Live terminal watcher / 终端实时盯盘**:
   ```bash
   agent-kernel watch --repo <repo_path>
   ```

5. **Live swarm control / 运行中人工干预与纠偏**:
   ```bash
   agent-kernel control --repo <repo_path> --task-id <id> --action <pause|resume|cancel|inject_note|approve_gate|reject_gate|accept_current> --note "<text>"
   ```
