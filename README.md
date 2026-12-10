**English + 简体中文** | [完整中文文档 (README.zh-CN.md)](./README.zh-CN.md)

# `agent-kernel` — Zero-Ceiling Critical-Path Swarm Microkernel (v0.5c)

**零上限关键路径多 Agent 编排微内核（跨平台额度路由 · 隔离工作树验收 · Apple HIG / Magpie 风格 + Google A2UI v1.0 双语控制台）**

> Architecture & Design / 技术架构与设计决策：[ARCHITECTURE.md](./ARCHITECTURE.md)
>
> Requirements & Bug Postmortems / 需求台账与防复发记录：[docs/REQUIREMENTS.md](./docs/REQUIREMENTS.md) · [docs/BUGLOG.md](./docs/BUGLOG.md)

---

## Licensing / 开源与商业授权协议

- **Free for Personal, Academic & Noncommercial Use / 个人·学术·非商业免费**：Licensed under the **[PolyForm Noncommercial License 1.0.0](./LICENSE)** (free to clone, modify, self-host, and use for personal learning, academic research, and noncommercial projects).
- **Commercial License Required / 商业项目需提前获取授权**：Any for-profit engineering workflow, client delivery, or commercial SaaS/product requires prior written commercial authorization — see [COMMERCIAL_LICENSE.md](./COMMERCIAL_LICENSE.md).

---

## What It Solves / 它解决什么问题

- **English**: `agent-kernel` is a razor-thin Rust orchestration microkernel for multi-agent coding tools (**Codex**, **Antigravity**, **Claude Code**, **Gemini CLI**). It leaves unbounded parallel exploration to external agents while enforcing lease fencing, `spec_rev`/`base_sha` cascading invalidation, combined-tree verification (`anti-gaming-diff-gate` + real tests + heterogeneous `SemanticReview`), idempotent external effects, and real 5h/weekly quota routing across accounts.
- **简体中文**：`agent-kernel` 是一个用 Rust 编写的轻量级多 Agent 编排微内核：把**无上限并行探索与多平台算力**完全还给外部模型（Codex / Antigravity / Claude Code / Gemini CLI），把**租约 Fencing、需求/基线级联失效、组合树独立验收与防作弊门禁、真实 5小时/每周官方额度路由与防雪崩熔断、以及可视化协同**锁死在强类型内核与数据库真值里。

---

## Core Capabilities (v0.1 → v0.5c) / 核心能力总览

1. **Zero-Ceiling Parallel DAG & Live Multi-Session Dispatch (`src/scheduler.rs`, `src/swarm_runner.rs`)**
   - Unbounded concurrent subagent dispatch across healthy CLI/API slots with `FactBus` live preemption, isolated process groups (`setsid`/`killpg`), and credential scrubbing (`env_clear()`).
   - 依赖就绪子任务零上限并发拉起，支持 `FactBus` 实时剪枝、独立进程组清理与环境密钥严格剥离。

2. **Apple HIG / Magpie-Style Mission Control + Google A2UI v1.0 (`src/live_ui.rs`, `apps/hud/`)**
   - `agent-kernel ui` serves **Mission Control (`http://127.0.0.1:17420/`)** and **Read-Only Isolated Preview (`http://127.0.0.1:17421/`)** with strict dual-origin token/CSP isolation and adaptive Light/Dark macOS Sequoia HIG chrome.
   - Implements a native **Google A2UI v1.0** declarative surface endpoint (`GET /api/a2ui/surface`) rendered safely without raw HTML injection, plus PWA `manifest.json`, instant `中文 / EN` toggle, and cross-platform tray companion **`agent-kernel-hud`** (macOS Menu Bar / Windows Tray / Linux AppIndicator).
   - 采用类似 Magpie 的 Apple HIG 分组卡片与分段导航栏设计，内置 Google A2UI v1.0 声明式 UI 协议渲染器、PWA 支持、一键中英切换与三平台托盘悬浮窗伴侣 `agent-kernel-hud`。

3. **Real 5h/Weekly Quota Routing & Zero-Disruption Upgrades (`src/quota_sync.rs`, `src/store/sqlite.rs`)**
   - Syncs live upstream usage from `agy usage` and Codex rollout `rate_limits`, prevents cascade drain via `max_handoffs` & SQLite WAL `BEGIN IMMEDIATE` reservations, and backs up `.bak-v04-*` automatically before schema migrations.
   - 自动对齐 `agy usage` 与 Codex 官方 `rate_limits` 真实重置时间，老项目 SQLite 升级前自动备份、无感迁移。

4. **Flight Blackbox & Evidence-Driven Evolution (`src/telemetry.rs`)**
   - Every run writes `<20KB` scrubbed telemetry (`flight-<task_id>.json`). Run `agent-kernel evolve-analyze` or **`agent-kernel evolve-propose`** to export ranked root-cause hypotheses and remediation plans (`EVOLUTION_PLAN.md`), or inspect them directly in the UI `Evolve / 进化` tab.
   - 每次运行自动记录 `<20KB` 脱敏飞行黑匣子；通过 `evolve-propose` 或控制台「进化」页自动聚合并输出人类把关的系统演进提案（仅产隔离分支，不绕过人工签收）。

---

## Quick Start (macOS / Linux / Windows) / 快速安装与使用

```bash
# 1. Clone & install headless-safe Rust microkernel / 拉取源码并安装微内核 CLI
git clone https://github.com/zhouyu08512-collab/agent-kernel.git
cd agent-kernel
cargo install --path .

# 2. (Optional Desktop Tray HUD / 可选桌面托盘伴侣)
# Linux deps: libwebkit2gtk-4.1-dev libayatana-appindicator3-dev libxdo-dev pkg-config
cargo install --path apps/hud

# 3. Extract adapters, policies, universal SKILL.md & auto-detect slots
# 一次性初始化多平台适配器、双语 SKILL.md 与本机账号槽位
agent-kernel setup
```

### Start Working on Any Repo / 对任意现有或新项目使用

```bash
cd /path/to/your-project

# Ignore runtime artifacts / 在项目 .gitignore 忽略内核运行产物
cat <<'EOF' >> .gitignore
.agent-kernel/kernel.db*
.agent-kernel/worktrees/
.agent-kernel/logs/
.agent-kernel/reports/
EOF

# Scaffold lean static docs & commit clean baseline / 初始化极简规范并提交基线
agent-kernel init-project --repo .
git add -A && git commit -m "chore: init agent-kernel"
```

---

## Common Workflows & Commands / 常用工作流与命令

```bash
# 1. Preflight check, auto-upgrade DB & sync real 5h/Weekly quotas
#    预检 CLI、自动无感升级老库并同步官方 5h/每周真实余量
agent-kernel doctor --repo /path/to/your-project --fix

# 2. Launch native tray HUD (auto-starts 17420/17421 servers) or foreground UI
#    启动三平台系统托盘悬浮窗，或直接在前台打开 Mission Control + 隔离预览
agent-kernel-hud
agent-kernel ui --repo /path/to/your-project

# 3. Run single-slice cross-vendor workflow / 单切片实现 + 异构审查
agent-kernel run-live \
  --repo /path/to/your-project \
  --goal "Fix CSV export to include all filtered rows" \
  --impl-slot codex-local \
  --review-slot antigravity-local

# 4. Run zero-ceiling parallel Swarm / 零上限多切片并发编排
agent-kernel run-swarm \
  --repo /path/to/your-project \
  --goal "Refactor API and frontend integration" \
  --slice "api:Implement backend endpoint cleanly" \
  --slice "client:Connect frontend client to endpoint" \
  --must-have "End-to-end flow works without mock stubs" \
  --ref-image ./ref.png

# 5. Telemetry, evolution plan & tests / 遥测黑匣子、演化提案生成与测试验证
agent-kernel bundle-report --repo /path/to/your-project
agent-kernel evolve-propose --repo /path/to/your-project
cargo run -- demo
cargo test
```
