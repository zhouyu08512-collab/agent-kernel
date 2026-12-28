#!/usr/bin/env bash
# Security invariant: compiles one helper into the given directory only; it links no screen capture framework and needs no permission.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT_DIR="${1:?usage: build-websnap.sh <output_dir>}"

case "$OUT_DIR" in
  /Applications|/Applications/*|/System/*)
    echo "ERROR: refusing to build under a system directory: $OUT_DIR" >&2
    exit 1
    ;;
esac
mkdir -p "$OUT_DIR"
SRC="$REPO_ROOT/apps/web-snapshot/native/main.m"
# RATIONALE: "if-stale" reuses a helper that is newer than its source and this script; the default always compiles.
if [ "${STUDIO_HELPER_BUILD:-always}" = "if-stale" ] && [ -x "$OUT_DIR/studio-websnap" ] \
  && [ -z "$(find "$SRC" "${BASH_SOURCE[0]}" -newer "$OUT_DIR/studio-websnap" -print -quit)" ]; then
  echo "WEBSNAP_READY=$OUT_DIR/studio-websnap (reused)"
  exit 0
fi
clang -O2 -Wall -Wextra -Wno-unused-parameter -Werror -fobjc-arc -mmacosx-version-min=13.0 \
  "$REPO_ROOT/apps/web-snapshot/native/main.m" -o "$OUT_DIR/studio-websnap" \
  -framework AppKit -framework WebKit -framework Foundation
if otool -L "$OUT_DIR/studio-websnap" | grep -Ei '(ScreenCaptureKit|SkyLight|AVFoundation)'; then
  echo "ERROR: the snapshot helper linked a forbidden framework" >&2
  exit 1
fi
echo "WEBSNAP_READY=$OUT_DIR/studio-websnap"
