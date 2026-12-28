#!/usr/bin/env bash
# Security invariant: builds HyperDive.app into the given directory only; never writes /Applications, never registers or launches the app.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SRC="$REPO_ROOT/apps/hyperdive-capsule"
OUT_DIR="${1:?usage: build-capsule.sh <output_dir> [--check] [--icon]}"
SIGN_ID="${STUDIO_SIGN_IDENTITY:--}"
MODE="${2:-app}"

case "$OUT_DIR" in
  /Applications|/Applications/*|/System/*)
    echo "ERROR: refusing to build under a system directory: $OUT_DIR" >&2
    exit 1
    ;;
esac
mkdir -p "$OUT_DIR"

compile() {
  clang -O2 -Wall -Wextra -Werror -fobjc-arc -mmacosx-version-min=13.0 \
    -I "$SRC/native" "$@" -framework AppKit -framework Carbon -framework Foundation
}

SHARED=(
  "$SRC/native/CapsuleModel.m"
  "$SRC/native/CapsulePanel.m"
  "$SRC/native/CapsuleController.m"
  "$SRC/native/CapsulePointer.m"
  "$SRC/native/CapsuleLink.m"
  "$SRC/native/CapsuleLife.m"
  "$SRC/native/CapsuleHotKeys.m"
)

if [ "$MODE" = "--icon" ]; then
  # Keep the original Studio artwork intact. Scale only the approved transparent B press pose.
  cp "$REPO_ROOT/packaging/studio-desktop/StudioAK.icns" "$OUT_DIR/StudioAK.icns"
  icons="$OUT_DIR/HyperDive.iconset"
  mkdir -p "$icons"
  for side in 16 32 128 256 512; do
    for density in 1 2; do
      suffix=""
      if [ "$density" = 2 ]; then suffix="@2x"; fi
      size=$((side * density))
      printf -v file 'icon_%sx%s%s.png' "$side" "$side" "$suffix"
      /usr/bin/sips -z "$size" "$size" "$SRC/resources/HyperDive-B-press.png" --out "$icons/$file" >/dev/null
    done
  done
  /usr/bin/iconutil -c icns "$icons" -o "$OUT_DIR/HyperDive.icns"
  exit 0
fi

if [ "$MODE" = "--check" ]; then
  compile "${SHARED[@]}" "$SRC/tests/capsule_check.m" -o "$OUT_DIR/capsule-check"
  exit 0
fi

APP="$OUT_DIR/HyperDive.app"
# RATIONALE: "if-stale" reuses an app that is newer than every capsule source and this script; the default always compiles.
if [ "${STUDIO_HELPER_BUILD:-always}" = "if-stale" ] && [ -x "$APP/Contents/MacOS/HyperDive" ] \
  && cmp -s "$SRC/resources/HyperDive.icns" "$APP/Contents/Resources/HyperDive.icns" \
  && [ -z "$(find "$SRC/native" "$SRC/resources" "${BASH_SOURCE[0]}" -newer "$APP/Contents/MacOS/HyperDive" -print -quit)" ]; then
  echo "CAPSULE_READY=$APP (reused)"
  exit 0
fi
STAGE="$(mktemp -d "$OUT_DIR/.capsule.XXXXXX")"
trap 'rm -rf "$STAGE"' EXIT
mkdir -p "$STAGE/HyperDive.app/Contents/MacOS" "$STAGE/HyperDive.app/Contents/Resources"
cp "$SRC/resources/Info.plist" "$STAGE/HyperDive.app/Contents/Info.plist"
cp "$SRC/resources/HyperDive.icns" "$STAGE/HyperDive.app/Contents/Resources/HyperDive.icns"
compile "${SHARED[@]}" "$SRC/native/main.m" -o "$STAGE/HyperDive.app/Contents/MacOS/HyperDive"
if otool -L "$STAGE/HyperDive.app/Contents/MacOS/HyperDive" | grep -Ei '(AVFoundation|AVFAudio|CoreAudio|AudioToolbox|Speech|ScreenCaptureKit|SkyLight)'; then
  echo "ERROR: the capsule linked a forbidden audio, capture or private framework" >&2
  exit 1
fi
codesign --force --sign "$SIGN_ID" "$STAGE/HyperDive.app" 2>/dev/null
rm -rf "$APP"
mv "$STAGE/HyperDive.app" "$APP"
echo "CAPSULE_READY=$APP"
