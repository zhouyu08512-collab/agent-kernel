#!/usr/bin/env bash
# Lean workspace verification & isolated rollback rehearsal.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
MODE="${1:---full}"
case "$MODE" in
  --full|--fast|--locale-only) ;;
  *)
    echo "ERROR: usage: scripts/verify.sh [--full|--fast|--locale-only]" >&2
    exit 2
    ;;
esac
cd "$REPO_ROOT"

TEST_LOG="$(mktemp -t studio-next-cargo-test.XXXXXX.log)"
REHEARSAL_DIR="$(mktemp -d -t studio-next-m6-rehearsal.XXXXXX)"
trap 'rm -f "$TEST_LOG"; rm -rf "$REHEARSAL_DIR"' EXIT

if [ "$MODE" = "--locale-only" ]; then
  echo "[1/2] git_probe.py -- cargo test --workspace"
  python3 -B scripts/git_probe.py --test-log "$TEST_LOG" -- cargo test --workspace

  echo "[2/2] ci_gates.py --verify-repo"
  python3 -B scripts/ci_gates.py --verify-repo --test-log "$TEST_LOG"

  echo "ALL STUDIO-NEXT LOCALE-ONLY CHECKS PASSED"
  exit 0
fi

echo "[1/6] cargo fmt --all -- --check"
cargo fmt --all -- --check

echo "[2/6] cargo clippy --workspace --all-targets -- -D warnings"
cargo clippy --workspace --all-targets -- -D warnings

echo "[3/6] git_probe.py -- cargo test --workspace"
python3 -B scripts/git_probe.py --test-log "$TEST_LOG" -- cargo test --workspace

echo "[4/6] ci_gates.py --verify-repo --self-test"
python3 -B scripts/ci_gates.py --verify-repo --test-log "$TEST_LOG" --self-test

echo "[5/6] CLI, HyperDive doctor, Desktop shell, Mach-O linkage & Web typecheck"
cargo build -q --bin studio-next --bin studio-hyperdive --bin studio-server --bin studio-desktop --bin studio-release-exec
cargo run -q --bin studio-next -- --version
cargo run -q --bin studio-next -- check-repo-path "$REPO_ROOT"
if cargo run -q --bin studio-next -- check-repo-path / >/dev/null 2>&1; then
  echo "ERROR: check-repo-path / must fail" >&2
  exit 1
fi
cargo run -q --bin studio-hyperdive -- doctor | grep -q '"voice_code_included": false'
cargo run -q --bin studio-hyperdive -- metal-probe | grep -q '"ok": true'
if otool -L "$TARGET_DIR/debug/studio-hyperdive" | grep -Ei '(AVFoundation|CoreAudio|AudioToolbox|Speech|SkyLight)'; then
  echo "ERROR: studio-hyperdive linked forbidden audio, private, or cloud-speech framework!" >&2
  exit 1
fi
if otool -L "$TARGET_DIR/debug/studio-server" | grep -Ei '(ScreenCaptureKit|SkyLight)'; then
  echo "ERROR: studio-server linked forbidden screen-capture or private framework!" >&2
  exit 1
fi
"$TARGET_DIR/debug/studio-desktop" --check-config | grep -q '"shell":"wry-native"'
if [ -d "$REPO_ROOT/apps/studio-web/node_modules" ]; then
  (cd "$REPO_ROOT/apps/studio-web" && npm run --silent typecheck)
fi
echo "Mach-O & WRY shell audit passed."

if [ "$MODE" = "--fast" ]; then
  echo "ALL STUDIO-NEXT FAST CHECKS PASSED"
  exit 0
fi

echo "[6/6] Isolated candidate bundle packaging, signing inspection & 6-scenario rollback rehearsal"
FREE_GB="$(df -g "$REHEARSAL_DIR" | awk 'NR==2 {print $4}')"
if [ "${FREE_GB:-0}" -lt 10 ]; then
  echo "ERROR: only ${FREE_GB:-0} GB free under $REHEARSAL_DIR; step 6 needs at least 10 GB" >&2
  exit 1
fi
if [ "$TARGET_DIR" != "$REPO_ROOT/target" ]; then
  TARGET_PARENT="$(dirname "$TARGET_DIR")"
  TARGET_FREE_GB="$(df -g "$TARGET_PARENT" | awk 'NR==2 {print $4}')"
  if [ "${TARGET_FREE_GB:-0}" -lt 10 ]; then
    echo "ERROR: only ${TARGET_FREE_GB:-0} GB free under $TARGET_PARENT; step 6 needs at least 10 GB" >&2
    exit 1
  fi
fi
STUDIO_APP_PROFILE=debug STUDIO_APP_WEB_BUILD=if-stale STUDIO_APP_HELPER_BUILD=if-stale \
  "$REPO_ROOT/packaging/build-app.sh" "$REHEARSAL_DIR/app" >/dev/null
"$TARGET_DIR/debug/studio-release-exec" package-bundle \
  "$REHEARSAL_DIR/app/AK Studio Next.app" \
  "$REHEARSAL_DIR/candidate_bundle" \
  "unsigned-rehearsal-bundle" >/dev/null
rm -rf "$REHEARSAL_DIR/app"
"$TARGET_DIR/debug/studio-release-exec" inspect-signing \
  "$REHEARSAL_DIR/candidate_bundle/AK Studio Next.app" | grep -q '"signature_trusted": false'
REHEARSAL_OUT="$("$TARGET_DIR/debug/studio-release-exec" rehearse-rollback \
  "$REHEARSAL_DIR/candidate_bundle" \
  "$REHEARSAL_DIR/work")"
rm -rf "$REHEARSAL_DIR/candidate_bundle" "$REHEARSAL_DIR/work"
printf '%s\n' "$REHEARSAL_OUT" | grep -q '"all_rehearsal_assertions_passed": true'
printf '%s\n' "$REHEARSAL_OUT" | grep -q '"system_applications_touched": false'
echo "Isolated rollback rehearsal passed (6 scenarios, 0 touches to /Applications)."

echo "ALL STUDIO-NEXT WORKSPACE & CI CHECKS PASSED"
