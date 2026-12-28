# `studio-next` Repo-Committed Master Hub Anchor (v2.5 · M6 + Sprint 4)

> [K385 变更与验收范围](traces/V51-K-001.md#k385) · 当前 K 分支候选整合润方 Bot、重复操作恢复、跨页阶段记录及完成证据核验。下文各里程碑保留原基线。完整业务与独立验收待核。

> **`#0` Immutable North Star Mission**: 「让每个人都能以尽可能少的资源，借助人类共同积累的智慧和持续进步的 AI，把自己的想法变成现实，并始终拥有决定自己未来的权利。」
> **Three Freedoms**: 用得起 · 换得走 · 拒绝得了。
> **Three-Object Verdict Discipline**:
> - Acceptance Oracle (`../studio-next-acceptance` @ `56a5cbb67d5a`, tag `m0b-acceptance-v1`, `oracle_hash = 30e5e6c98d0343a8513da60cf06423367196299f1fd09cbe47b4fa2d04ab8273`): `M0-B self-tested (pending independent D review)`
> - Candidate Product (`studio-next`): **`UNVERIFIED`**
> - Release Authorization (Option A 5-gate): **`CONDITIONS_NOT_MET`** (strictly zero overwrite of `/Applications/`)

## 1. Repository Architecture (`ADR-022` Pace-Layered Semi-Coupled Deep Modules)

| Layer | Path | Responsibility | Seam Rule |
|---|---|---|---|
| **Seams (Slow)** | `crates/seams/` | Pure typed contracts (`SafeRepoPath`, `ActionIntent`, `PartnerAssistSelection`, `RoleId`, `RpcRequestEnvelope`, `DesktopMode`/`VisualDecision`) | Zero I/O, `#![forbid(unsafe_code)]`, additive evolution |
| **Glacier (Tight Deep Modules)** | `crates/glacier/` | Atomic crash-safe engines (`KernelStore` SQLite WAL, `ActionIntentWal`, `DirectEStopController`, `ProcessSupervisor`, `Tier1Sandbox`, `BashGuard` tree-sitter-bash, `EgressReceiptLedger`, `FreezeBoundary`) | Single-owner invariants + executed positive/negative contract tests; `unsafe` restricted strictly to `process_supervisor.rs` `killpg` |
| **HyperDive 4.0 (Seam 2 + Body + Native Driver)** | `crates/hyperdive/` | Voice-free desktop body, WAL-wired visual autonomy (`vision_planner` `StdioVisionPlanner` for tool-free `CodexAppServer` & `AntigravityAcp` + `studio-hyperdive visual-task` CLI), `coords`, `process_identity`, `capture_broker`, `input_controller`, `pending_action`, `task_guards`, `desktop_brain`, `0600` `uds_daemon`, public-framework ObjC `macos_driver` | Zero audio/private APIs enforced by `ci_gates.py` + Mach-O `otool -L` audit; `unsafe` restricted strictly to `process_identity.rs` & `macos_driver.rs`; interactive real-app GUI/HID acceptance (`DESK-01..08`) remains `UNVERIFIED` until independent `C/D` run |
| **Loopback RPC** | `crates/kernel-rpc/` | Strictly loopback (`127.0.0.1`) Axum JSON + WebSocket `last_seq` replay & out-of-band E-Stop | `#![forbid(unsafe_code)]`, Bearer auth, Fail-Closed schema validation |
| **Gateway & Unified Session (Seam 1 + Deep 5)** | `crates/gateway/` | Compliant account-pooled `ModelGateway`, verified turn receipts (zero silent downgrade), async cross-account-safe quota + `REQ-054` failure attribution, shared `UnifiedSessionProjection` (zero WAL blocking for readonly turns) | `#![forbid(unsafe_code)]`, zero screen-capture linkage enforced by `ci_gates.py`, Tier-2 allowlisted `EgressReceiptLedger` |
| **Voice Pipeline (Seam 3)** | `crates/voice/` | Strictly local offline `VoicePipeline` (GPU→CPU fallback, echo/noise/backchannel/duplicate guards, first-sentence Markdown-stripped TTS chunks, ≤200ms barge-in) | `#![forbid(unsafe_code)]`, physically forbidden from linking capture crates (`A06`) |
| **Partner & Orchestrator (Seam 5)** | `crates/orchestrator/` | Default generalist `partner` ("搭档") + 5 specialists + custom Bots, legacy roster upgrade, 4 independently selectable assist modes, `MethodPackV1`, 3-state separation & pivot invalidation, `DESK-02`/`A04` non-keyword safety, `A05` zero-escalation handoffs, 3-level loop control, anti-regression checkpoints, 5 efficiency metrics | `#![forbid(unsafe_code)]`, zero screen-capture linkage, zero self-approval or blind-verifier override |
| **Workbench (Seam 6)** | `crates/workbench/` | `GIT_QUARANTINE_PATH` undo (dialogue-first, untracked-preserving, foreign-lock guard), bare `git merge-tree --write-tree` preflight, concurrent lane overlap check, cross-vendor structured review (±2 line disk precision, monotonic convergence, deleted-export guard), isolated-profile browser (`@eN` ARIA, capability tokens, sentinel escaping, headed `handoff()`) | `#![forbid(unsafe_code)]`, zero personal browser profile or Cookie/Keychain/DPAPI scraping (`ci_gates.py` F13) |
| **Memory & Portability (Seam 4)** | `crates/memory/` | Permission-isolated SQLite FTS5 `MemoryStore` (per-repo 3-state trust `read_write`/`read_only`/`deny`, cross-repo trusted whitelist, 10-line `OwnerCard` cap, `supersedes` FTS removal, `HARD VETO` pre-exclusion, TTL expiration, physical body+FTS+cache wipe on `unsay_or_delete` into separate redacted `deletion_audit`) + `export_portable_bundle` (`0444` read-only mirror + offline SHA-256 verification) | `#![forbid(unsafe_code)]`, zero `pg0`/`torch`/CC BY-NC `jina-mlx` dependencies (`ci_gates.py` F14), zero cloud lock-in |
| **Concurrent Arena (`CORE-04` / `ADR-020`)** | `crates/arena/` | Multi-round barrier-synchronized overlapping parallel isolated worktrees, per-lane timeout/contamination tripwires, `aggregate_judge_outcomes` (`None != 0` judge crash → `Unverified`, `k=1` noise floor → `Unverified`) | `#![forbid(unsafe_code)]`, disk-first evidence isolation |
| **Controlled Release Executor (Seam 7)** | `crates/release/` & `packaging/` | Option-A 5-gate evaluator (`release_gate`), symlink-free SHA-256 candidate bundle verifier (`bundle_verifier`), atomic upgrade + 3-manifest rollback executor (`controlled_installer`), `studio-release-exec` binary, `packaging/{sign-stable-local,build-candidate-bundle}.sh`, and [TIER3_ACCEPTANCE_HANDOFF.md](./TIER3_ACCEPTANCE_HANDOFF.md) | `#![forbid(unsafe_code)]`, blocks `--skip-verify` (`ci_gates.py` F15) and `/Applications` writes unless all 5 Option-A gates pass; `product_verdict = UNVERIFIED` pending independent `C/D/E` |
| **Product Runtime & Native WRY Shell (Sprint 1–4)** | `crates/studio-server/`, `crates/workbench/src/pty_host.rs`, `apps/studio-web/`, `apps/studio-desktop/` | Token-streaming `CodexAppServer` & `Antigravity ACP` stdio adapters (`start_turn_streaming`), `IncrementalSentenceSplitter` pushing `chat_stream_delta` + `voice_sentence_ready` over WS before full turn completion (first-sentence Serena playback + instant barge-in), Tier-1 Seatbelt-sandboxed offline voice daemons (`mlx_audio` venv), `0600` UDS `HyperDiveUdsSupervisor` (`front_window`/`observe`/`execute_atomic`) + `/api/hyperdive/visual-task` WAL visual autonomy bridge, Git Diff / `GIT_QUARANTINE_PATH` dialogue-first checkpoint undo / Cross-Vendor `±2`-line Structured Review APIs & `<details>` accordion UI, persistent BashGuard `PtyHost`, zero-polling React 19 `apps/studio-web`, and `wry 0.58`/`tao 0.38` native `studio-desktop` | `#![forbid(unsafe_code)]`, HyperDive runs strictly as isolated OS process; real interactive GUI/mic/account/signing Tier-3 checks remain `UNVERIFIED` pending independent `C/D/E` |
| **CLI / Entrypoint** | `crates/studio-cli/` | Minimal offline entrypoint (`--version`, `check-repo-path`) | No audio/screen-capture/network linkage in M0-C |
| **Declarative Policies** | `policies/` | `roles.json` (`partner` + 5 specialists), `method_pack_schema.json`, minimal `AGENTS.md` | Machine-validated against `../studio-next-acceptance/src/harness_lint.py` |
| **Executable CI Gates** | `scripts/` | `git_probe.py` (`O_NOFOLLOW` TOCTOU + `ZERO-RUN`), `ci_gates.py` (`E2/E3/E6/E8` + `--self-test`), `verify.sh` | Zero `CI=1` approval bypass; oracle hash verified before loading lint |

## 2. Frozen Upstream Baselines (Read-Only, Never Mutated)

| Baseline | Location / Tag | Reference Digest |
|---|---|---|
| Legacy `agent-kernel` | `../agent-kernel` (`HEAD=6e7d3ef`, tag `usable-baseline-20261223` → `cced7198c024`, 374 files audited) | `e250b4756f5f76fc738a40c9f5ad450e77fd5356c512a16c76840b23a03b2c03` |
| Legacy `candidate` | `<legacy-candidate>` (`HEAD=f1c6ee4`, tag `usable-v0.7.29-d4-20261223` → `ab8fcc552631`, 351 files audited) | `3091b59a67b195a17615a367fbabebe355e24bff4349fb3cac41acbe6cea3e11` |
| Independent Acceptance Repo | `../studio-next-acceptance` (`HEAD=56a5cbb67d5a`, tag `m0b-acceptance-v1`) | `oracle_hash = 30e5e6c98d0343a8513da60cf06423367196299f1fd09cbe47b4fa2d04ab8273` |

## 3. Canonical Milestone Sequence (`ADR-008`)

`M0-A (Done)` → `M0-B (Self-tested, pending D)` → `M0-C (Done @ m0c-skeleton-v1)` → `M1 (Done @ m1-microkernel-v1)` → `M2/M2-B (Done @ m2-hyperdive-native-v1)` → `M3 (Done @ m3-gateway-voice-partner-v1)` → `M4 (Done @ m4-workbench-v1)` → `M5 (Done @ m5-memory-arena-v1)` → `M6 (Done @ m6-release-executor-v1)` → `Sprint 1 (Done @ sprint1-desktop-runtime-v1)` → `Sprint 2 (Done @ sprint2-voice-pty-hyperdive-v1)` → `Sprint 3 (Done @ sprint3-streaming-hyperdive-v1)` → **`Sprint 4 (Done @ sprint4-vision-review-ui-v1: Codex/ACP WAL VisionPlanner + visual-task CLI + Git Diff/Quarantine Undo/Cross-Vendor Review APIs & Web UI; trusted signing & Tier-3 independent C/D/E verification pending)`**

See [MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md](./MASTER_REQUIREMENTS_AND_PROJECT_MANAGEMENT.md) for the complete 10-module / 50-item requirements (`0✅ / 44🧪 待独立测试验收 / 3🟡 / 0❌ / 0🚫 / 3⏸️`, `DEV-501..505`, `DEV-601..604`, `DEV-701`, `DEV-702`, `DEV-703`, `DEV-705`, `DEV-801`, `DEV-802`, `DEV-803`, `DEV-805`, `DEV-FIX-001` & `DEV-FIX-002` (`SN-BUG-006..014`, `016..030` fixed, `SN-BUG-015`, `031` open) wired & pending independent acceptance, 0 unwired libs left, `DEV-704` and subsequent tasks handed off to Perplexity), independent third-party acceptance criteria, and links to all 10 dedicated technical specs (`docs/specs/01..10-*.md`), [DEV_EXECUTION_PLAN.md](./DEV_EXECUTION_PLAN.md) for the 25 vertical-slice Sprint 5–9 execution tasks (`DEV-501..903`), [CHANGE_TRACE_LOG.md](./CHANGE_TRACE_LOG.md) for the append-only change & user-rejection trace ledger (`TR-NNN` / `REJ-NNN`), and [BUGLOG.md](./BUGLOG.md) for all defects and user-rejected counterexamples permanently locked into regression tests.

## 4. Verification Entrypoint

Run `./scripts/verify.sh` before any commit:
1. `cargo fmt --check`
2. `cargo clippy --all-targets -- -D warnings`
3. `python3 -B scripts/git_probe.py --self-test` and `python3 -B scripts/git_probe.py --test-log <tmp> -- cargo test`
4. `python3 -B scripts/ci_gates.py --verify-repo --test-log <tmp> --self-test`
5. `python3 -B ../studio-next-acceptance/run_all_checks.py` (read-only oracle verification)
