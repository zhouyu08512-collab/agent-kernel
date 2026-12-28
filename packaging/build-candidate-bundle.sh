#!/usr/bin/env bash
# Security invariant: stages candidate bundle into isolated output dir only; never writes /Applications or claims product PASS.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
OUT_DIR="${1:-$TARGET_DIR/candidate-bundle}"
SIGN_ID="${STUDIO_SIGN_IDENTITY:-unsigned-staging}"

case "$OUT_DIR" in
  /Applications|/Applications/*|/System/Applications|/System/Applications/*)
    echo "ERROR: refusing to stage bundle under system Applications directory: $OUT_DIR" >&2
    exit 1
    ;;
esac

cd "$REPO_ROOT"
# RATIONALE: the candidate is exactly the app build-app.sh produces (it also signs it when STUDIO_SIGN_IDENTITY is set), so there is one layout only.
APP_DIR="$(mktemp -d -t studio-next-candidate-app.XXXXXX)"
trap 'rm -rf "$APP_DIR"' EXIT
"$REPO_ROOT/packaging/build-app.sh" "$APP_DIR"
cargo build -q --bin studio-release-exec

"$TARGET_DIR/debug/studio-release-exec" package-bundle \
  "$APP_DIR/AK Studio Next.app" \
  "$OUT_DIR" \
  "$SIGN_ID"

"$TARGET_DIR/debug/studio-release-exec" inspect-signing "$OUT_DIR/AK Studio Next.app"
echo "CANDIDATE_BUNDLE_READY=$OUT_DIR (product_verdict=UNVERIFIED, release_auth=CONDITIONS_NOT_MET)"
