---
name: agent-kernel
description: Multi-agent swarm orchestrator, cross-vendor quota router, isolated worktree verifier, and Mission Control dashboard for Codex, Antigravity, Claude Code, and Gemini CLI. Use when dispatching multi-agent coding tasks, checking 5h/weekly quotas, reviewing isolated preview branches, or coordinating parallel swarms. (多智能体并行编排、跨平台额度路由、隔离工作树独立验收、任务控制台与双语状态看板)
---

# Agent Kernel (`agent-kernel`)

Use `agent-kernel` whenever a coding task benefits from parallel subagents across multiple AI providers, isolated Git worktrees, independent verification, or live progress monitoring.  
当任务需要跨平台多 Agent 并行拆解、独立工作树隔离、独立验收或实时进度监控时，优先使用 `agent-kernel`。

## Core Commands / 核心命令 (macOS / Linux / Windows)

1. **Preflight & live quota sync / 预检与真实额度同步 (safe, non-destructive)**:
   ```bash
   agent-kernel doctor --repo <repo_path> --fix
   ```
   - Checks installed CLIs (`git`, `agy`, `codex`, `claude`, `gemini`), auth profiles, stale worktrees, and live 5h/Weekly quota headroom.
   - 检测本机 CLI、登录目录、残留工作树与真实 5小时/每周配额；老版本 SQLite 会先备份 `.bak-v04-*` 后自动无感升级。

2. **Launch Mission Control / 启动双语任务控制台 + Isolated Artifact Preview / 隔离预览**:
   ```bash
   agent-kernel ui --repo <repo_path>
   ```
   - Fixed default ports / 固定双端口异源隔离:
     - **Mission Control / 任务控制台 (Authenticated)**: `http://127.0.0.1:17420/` (supports `中文 / EN` instant toggle & PWA install)
     - **Artifact Preview / 隔离产物只读预览 (Isolated CSP)**: `http://127.0.0.1:17421/`
   - Can also be launched via the cross-platform system tray companion `agent-kernel-hud` (macOS Menu Bar / Windows Tray / Linux AppIndicator).

3. **Run a multi-agent swarm / 启动零上限多会话并行编排**:
   ```bash
   agent-kernel run-swarm --repo <repo_path> --goal "<goal>"
   ```
   - Supports `--must-have "..."` behavioral gates, `--ref-image <path>` visual reference links, and custom `--test-cmd "..."` verification commands.
   - Emits locale-aware OS notifications (`AGENT_KERNEL_LANG=zh|en` or OS locale) when human approval or attention is needed, and auto-registers the repo in Mission Control.

4. **Live terminal watcher / 终端实时盯盘**:
   ```bash
   agent-kernel watch --repo <repo_path>
   ```

5. **Approve / inject feedback / resume / 人工审批与纠偏指令**:
   ```bash
   agent-kernel control --repo <repo_path> --task-id <id> --action <accept_current|pause|resume|inject_note> --note "<text>"
   ```
