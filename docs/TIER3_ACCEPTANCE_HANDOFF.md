# Tier-3 Independent Acceptance Handoff Packet (`A / M / B / C / D / E`)

> [K385 变更与验收范围](traces/V51-K-001.md#k385) · 交接对象为 K385 完整候选。检查主程序与胶囊的构建号、提交及签名。保留 K383 长沙实测失败结论。夹具或回放结果不可替代新包实测。

> **Builder Boundary Declaration**: Builder (`B`) completed deterministic workspace architecture, Rust contracts, isolated rollback rehearsal, and packaging/signing tooling through **M6 (`m6-release-executor-v1`)**. Builder **cannot** self-certify `product_verdict = PASS`, cannot modify `../studio-next-acceptance/`, and cannot touch `/Applications/`.

## 1. Current Three-Object Verdict State

| Object | Current Status | Basis |
|---|---|---|
| **Acceptance Oracle** (`../studio-next-acceptance` @ `56a5cbb67d5a`, tag `m0b-acceptance-v1`) | `M0-B self-tested (12/12 PASS; pending independent D review)` | `oracle_hash = 30e5e6c98d0343a8513da60cf06423367196299f1fd09cbe47b4fa2d04ab8273` |
| **Candidate Product** (`studio-next`, tag `m6-release-executor-v1`) | **`UNVERIFIED`** | Hermetic contracts (89/89 across 43 public modules) + CI gates (15/15) + isolated 6-scenario rollback rehearsal pass; real-machine Tier-3 GUI/voice/account/signed-bundle checks pending independent `C/D` |
| **Release Authorization (Option A 5-Gate)** | **`CONDITIONS_NOT_MET`** | Blocked until trusted signing, full 39/46 `C/D` evidence, 4-way SHA-256 match, independent `E` check, and valid release authorization are all satisfied |

## 2. Live Signing Blocker Observed on This Host

`security find-identity -v -p codesigning` currently reports **`0 valid identities found`**.

Before `C/D/E` can test a trusted signed candidate bundle (`SHIP-02`, `A08`, macOS TCC persistence across two rebuilds), the user must explicitly choose one signing identity path (scripts never mutate the System Trust Store silently):

1. **Apple Developer ID / Apple Development (Recommended)**:
   ```bash
   STUDIO_SIGN_IDENTITY="Developer ID Application: <Your Name>" \
     ./packaging/build-candidate-bundle.sh /tmp/studio-next-candidate-build1
   ```
2. **Dedicated Local Stable Keychain Certificate** (requires explicit user trust approval in macOS Keychain before `signature_trusted` can become `true`):
   ```bash
   ./packaging/sign-stable-local.sh <staged-binary-or-app> com.agentkernel.studio.next
   ./target/debug/studio-release-exec inspect-signing <staged-binary-or-app>
   ```

## 3. Verified Deterministic Baseline vs. Required Independent `C / D / E` Matrix

### 3.1 Deterministically Verified by `./scripts/verify.sh` (Hermetic Only)

- Formatting & zero-warning Clippy (`cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`)
- `git_probe.py` TOCTOU & `ZERO-RUN` guard (4/4 self-test + 89/89 pos/neg contracts across 43 public modules; 109 workspace files SHA-256 identical before/after)
- `ci_gates.py` static security/license/comment/Egress/shell-syntax checks (15/15 planted injections rejected, including `F15_skip_verify_flag_bypass`, `sh -n` on `scripts/*.sh` & `packaging/*.sh`)
- Mach-O `otool -L` audit confirming `studio-hyperdive` links strictly public non-audio frameworks (zero `AVFoundation`/`CoreAudio`/`AudioToolbox`/`Speech`/`SkyLight`)
- Isolated 6-scenario rollback rehearsal via `studio-release-exec rehearse-rollback` on the debug `AK Studio Next.app` built by `packaging/build-app.sh` (Option-A denied 0-write, clean install, reinstall of the same candidate, launch failure rollback, schema migration failure rollback, verified upgrade + idempotent duplicate replay — `system_applications_touched: false`); real power loss is covered by `crates/release` tests that SIGKILL the installer at every step

### 3.2 Explicitly `UNVERIFIED` — Must Be Executed Independently by `C`, `D`, and `E`

| Area | Checkpoints | Required Live Evidence (Independent `C` Capture + `D` Recalculation) |
|---|---|---|
| **HyperDive Live GUI & HID** | `DESK-01..08`, `A01`, `A02`, `A03` | Real Calculator smooth pointer clicks (`13578`), Blender File→New guard, Notes no-canvas denial, physical E-Stop latency under write lock (P95 ≤ 20ms), focus-loss/PID-reuse zero-leak abort |
| **Offline Voice & Unified Session** | `VOICE-01..05`, `A06` | Real microphone + offline `Qwen3-ASR` + `Serena` streaming TTS + ≤200ms barge-in, zero screen-capture startup during voice/chat, 30s idle capture teardown |
| **Live Multi-Vendor Model Accounts** | `VOICE-05`, `A10.2(Tier 2)` | Real `Codex AppServer` / `Antigravity ACP` / `Claude` / `Gemini` sessions confirming zero silent downgrade, verified turn receipts, and cross-account quota isolation |
| **Desktop Shell & Isolated Browser** | `CORE-03`, `CORE-05` | Full WRY + React 19 UI shell build, `pty-host`, and isolated-profile `$B` browser E2E with zero personal browser profile reads and clean exit |
| **Signed Candidate & Option-A Release** | `SHIP-01`, `SHIP-02`, `SHIP-03`, `A08`, `A09` | Two consecutive signed builds preserving macOS TCC, clean-environment launch from bundle path, independent `E` verification of all 7 `ArtifactBundleHashes` fields + `FourDigestKey`, and verified rollback anchor |

## 4. Independent Execution Commands (Strictly Read-Only to Frozen Baselines)

```bash
# 1. Verify frozen baselines remain untouched
git -C ../agent-kernel rev-parse --short HEAD          # expect 6e7d3ef
git -C ../studio-next-acceptance status --porcelain    # expect empty (HEAD 56a5cbb)

# 2. Run read-only independent oracle
python3 -B ../studio-next-acceptance/run_all_checks.py

# 3. Run full workspace + isolated rollback rehearsal
./scripts/verify.sh
```
