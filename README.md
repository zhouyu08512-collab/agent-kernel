**English** | [简体中文](./README.zh-CN.md)

# `agent-kernel` — Zero-Ceiling Critical-Path Swarm Microkernel (v0.5b)

> Full architecture specification, design rationale, privilege boundaries, dual-layer `.md` standards, and evolution roadmap: [ARCHITECTURE.md](./ARCHITECTURE.md).
>
> Living requirements ledger and bug/postmortem tracker: [docs/REQUIREMENTS.md](./docs/REQUIREMENTS.md) & [docs/BUGLOG.md](./docs/BUGLOG.md).

## Licensing

- **Free for Personal / Academic / Noncommercial Use**: Source code is licensed under the **[PolyForm Noncommercial License 1.0.0](./LICENSE)** (free for individual study, academic research, teaching, and noncommercial self-hosted use).
- **Commercial Use Requires Prior Authorization**: Any commercial product, for-profit team/company engineering workflow, client delivery, or paid SaaS/hosted service requires a separate written commercial license — see [COMMERCIAL_LICENSE.md](./COMMERCIAL_LICENSE.md).

---

`agent-kernel` is a razor-thin Rust orchestration microkernel built for AI coding agents: it leaves **unbounded parallel exploration and multi-provider compute** to external agents (Codex, Antigravity, Claude Code, Gemini CLI), while locking **lease fencing, spec/baseline cascading invalidation, combined-tree independent verification & anti-gaming gates, Git CAS landing, idempotent external effects, cross-provider quota routing with cascade-drain circuit breakers, and cloud-brain/local-hands bridging** inside a strongly typed kernel and transactional store.

## Core Capabilities (v0.1 → v0.5b)

1. **Zero-Ceiling Parallel DAG Scheduler & Live Multi-Session Dispatch (`src/scheduler.rs`, `src/swarm_runner.rs`, `src/fact_bus.rs`)**
   - `agent-kernel run-swarm` wires `SwarmScheduler::run_dag` directly to real provider CLI slots with no cap on ready concurrent workers, preempting/pruning stale branches in real time via `FactBus`.
   - External JSONL adapter wrappers (`adapters/`) with isolated process groups (`setsid` + `killpg` + `ESRCH` verification + configurable `>=180s` watchdog) and strict environment credential scrubbing (`env_clear()`).

2. **Portable Cross-Platform Setup (`src/setup.rs`)**
   - `agent-kernel setup` probes installed tools (`codex`, `agy`, `gemini`, `claude`, `GEMINI_API_KEY`) and extracts adapters, role policies, universal `SKILL.md`, and `providers.toml` into `~/.config/agent-kernel/` (or `%APPDATA%\agent-kernel` on Windows / `$AGENT_KERNEL_HOME`).

3. **Atomic Protocol, Combined-Tree Verification & Anti-Gaming Gates (`src/domain.rs`, `src/git_workspace.rs`, `src/verifier.rs`)**
   - `lease_epoch` fencing, `spec_rev`/`base_sha` cascading invalidation, `Combiner` merge trees verified by `anti-gaming-diff-gate` (blocking out-of-scope edits, test tampering, and skip tags), real test commands, and heterogeneous `SemanticReview` delivering branches `ak/<task_id>` or `fast_forward_cas`.

4. **Multi-Provider Quota Router & Cascade Protection (`src/quota.rs`, `src/router.rs`, `src/cloud_bridge.rs`)**
   - `QuotaLedger` (SQLite WAL `BEGIN IMMEDIATE` / PostgreSQL `FOR UPDATE` + heartbeat lease renewal + P0 reserve gating), `CapabilityRouter` (`HardFilter` + `CacheAffinity` + `SameVendorPenalty`), `max_handoffs` circuit breaker, `<=20s` in-place backoff, and lock-safe `DirtyWip` snapshots on `refs/agent-kernel/wip/...`.

5. **Minimal Dual-Layer `.md` Standard & DB Source of Truth (`src/scaffold.rs`, `policies/`)**
   - `agent-kernel init-project` scaffolds 4 lean static project files (`AGENTS.md`, `docs/repository-map.md`, `contracts/`, `.agent-kernel/roles/`); dynamic state lives in SQLite/Postgres, and `HANDOFF.md` + `AUDIT_REPORT.md` export directly from verified DB facts.

6. **Bilingual EN/ZH Mission Control PWA, Universal Skill & Cross-Platform Tray HUD (`v0.5b`)**
   - **Fixed Dual-Origin Isolation**: `agent-kernel ui` defaults to `http://127.0.0.1:17420/` (Authenticated Mission Control + PWA `manifest.json` + instant `中文 / EN` toggle + multi-project switcher + 5h/Weekly quota bars) and `http://127.0.0.1:17421/` (Strict CSP Read-Only Artifact Preview), responsive from `380px` narrow side panes to desktop browsers.
   - **Universal Agent Skill**: `agent-kernel setup` automatically installs bilingual [skills/agent-kernel/SKILL.md](./skills/agent-kernel/SKILL.md) to `~/.config/agent-kernel/skills/agent-kernel/SKILL.md` and `~/.agents/skills/agent-kernel/SKILL.md` for Codex, Antigravity, and Claude Code discovery.
   - **Optional 3-OS Tray Companion `agent-kernel-hud` (`apps/hud/`)**: Decoupled crate (`tao + wry + tray-icon`) keeping headless Linux servers GUI-free while giving macOS Menu Bar, Windows System Tray, and Linux AppIndicator users a floating `460×740` WebView, isolated preview launcher, and localized OS notifications (`AGENT_KERNEL_LANG=zh|en` or OS locale).

---

## Quick Start (macOS / Linux / Windows)

```bash
# 1. Clone and install the headless-safe kernel CLI
git clone https://github.com/zhouyu08512-collab/agent-kernel.git
cd agent-kernel
cargo install --path .

# 2. (Optional desktop companion) Install the cross-platform tray HUD
# Linux prerequisites: libwebkit2gtk-4.1-dev libayatana-appindicator3-dev libxdo-dev pkg-config
cargo install --path apps/hud

# 3. Initialize adapters, policies, universal SKILL.md, and provider slots
agent-kernel setup
# Optional: inspect detected CLIs via `agent-kernel detect` (use `--force` to refresh assets)
```

### Initialize a Target Repository (New or Existing)

```bash
cd /path/to/your-project

cat <<'EOF' >> .gitignore
.agent-kernel/kernel.db*
.agent-kernel/worktrees/
.agent-kernel/logs/
.agent-kernel/reports/
EOF

agent-kernel init-project --repo .
git add -A && git commit -m "chore: init agent-kernel"
```

---

## Live Execution Modes: `run-live` & `run-swarm`

### Mode 1: Single-Slice Implementation + Heterogeneous Review (`run-live`)

```bash
agent-kernel run-live \
  --repo /path/to/your-project \
  --goal "Fix CSV export so it exports all filtered rows instead of the current page only" \
  --impl-slot codex-local \
  --review-slot antigravity-local \
  --test-cmd "pytest" \
  --scope src/export/
```

> Swap `--impl-slot` and `--review-slot` freely; omit `--test-cmd` to auto-detect `Cargo.toml`, `package.json`, `go.mod`, or `pyproject.toml`.

### Mode 2: Unbounded Multi-Session Parallel Swarm (`run-swarm`)

Use `--slice` flags (or `--plan swarm.json`) to dispatch parallel worktrees across healthy provider slots, execute independent verification on the combined tree, and ship `ak/<task_id>`:

```bash
agent-kernel run-swarm \
  --repo /path/to/your-project \
  --goal "Refactor API endpoint and add matching frontend client + docs" \
  --slice "api:Implement new backend/api.py endpoint cleanly; modify backend/api.py only" \
  --slice "client:Add frontend/client.ts integration; modify frontend/client.ts only" \
  --include-ambiguity \
  --test-cmd "npm test" \
  --scope backend/api.py --scope frontend/client.ts
```

Or define a full DAG with `--plan plan.json`:

```json
{
  "subtasks": [
    { "id": "investigate", "kind": "investigate", "description": "Inspect existing filter parameters", "needs_worktree": false },
    { "id": "fix-api", "kind": "implement", "description": "Export full filtered dataset", "depends_on": ["investigate"], "needs_worktree": true, "slot": "codex-local" },
    { "id": "add-ui", "kind": "implement", "description": "Update export button state", "depends_on": ["investigate"], "needs_worktree": true, "slot": "antigravity-local" }
  ]
}
```

---

## Multi-Session Client Workflow & Observability

- **Drive from Any Client Session**: Invoke `agent-kernel` from Codex, Antigravity, or Claude Code directly or via the auto-installed `SKILL.md`.
- **Conflict-Free Concurrent Sessions**: Multiple sessions targeting the same repo safely coordinate through isolated Git worktrees and SQLite WAL `BEGIN IMMEDIATE` quota reservations.
- **Full Auditability & Controls**:
  - Delivery branches `ak/<task_id>` (or `ak/<task_id>-wip` on gate rejection) with full `HANDOFF.md`, `AUDIT_REPORT.md`, and `<20KB` redacted telemetry bundles (`agent-kernel bundle-report`).
  - Live progress via `agent-kernel watch --repo <repo>`, bilingual Mission Control (`17420`), read-only CSP Preview (`17421`), and `agent-kernel-hud` tray controls (`Pause` / `Resume` / `Inject Note` / `Accept Current`).
  - Real 5h & Weekly quota sync via `agy usage` and Codex rollout `rate_limits` (`agent-kernel doctor --fix` or `agent-kernel quota --sync`).

## Common Commands & Verification

```bash
# Detect local tools / run preflight & seamless DB upgrade
cargo run -- detect
agent-kernel doctor --repo /path/to/your-project --fix

# Sync and inspect live 5h & Weekly provider headroom
agent-kernel quota --db sqlite:///path/to/your-project/.agent-kernel/kernel.db --sync

# Live terminal watcher & bilingual dual-port Mission Control + Preview
agent-kernel watch --repo /path/to/your-project
agent-kernel ui --repo /path/to/your-project

# Redacted <20KB flight bundle & historical friction clustering
agent-kernel bundle-report --repo /path/to/your-project
agent-kernel evolve-analyze --dir /path/to/your-project/.agent-kernel/telemetry

# Run with locked acceptance anchors & visual references
agent-kernel run-swarm --repo /path/to/your-project --goal "..." --must-have "End-to-end flow works" --ref-image ./ref.png

# Run built-in DAG + fault-injection demo & full test suite
cargo run -- demo
cargo test -- --nocapture
```
