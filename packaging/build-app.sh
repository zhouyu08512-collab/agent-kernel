#!/usr/bin/env bash
# Security invariant: assembles the app only inside the output folder; never writes /Applications, never creates a certificate, never claims product PASS.
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
OUT_DIR="${1:-$TARGET_DIR/app}"
PROFILE="${STUDIO_APP_PROFILE:-release}"
APP="$OUT_DIR/AK Studio Next.app"
IDENTITY="${STUDIO_SIGN_IDENTITY:--}"

case "$OUT_DIR" in
  /Applications|/Applications/*|/System/Applications|/System/Applications/*)
    echo "ERROR: refusing to build under a system Applications directory: $OUT_DIR" >&2
    exit 1
    ;;
esac

# Security invariant: "local" creates a certificate in its own keychain on first use, so it runs only after the user has agreed to it.
if [ "$IDENTITY" = "local" ] && [ "${STUDIO_SIGN_LOCAL_CONSENT:-}" != "yes" ]; then
  echo "ERROR: local signing creates a certificate on this Mac; set STUDIO_SIGN_LOCAL_CONSENT=yes only after the user agrees" >&2
  exit 1
fi

cd "$REPO_ROOT"
COMMIT="$(git rev-parse HEAD)"
DIRTY=false
if [ -n "$(git status --porcelain)" ]; then
  DIRTY=true
  # RATIONALE: a signed candidate must match a commit exactly, or nobody can check what was signed.
  if [ "$IDENTITY" != "-" ]; then
    echo "ERROR: uncommitted changes; refusing to sign a candidate that matches no commit" >&2
    exit 1
  fi
fi
VERSION="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
BUILD="$(git rev-list --count HEAD)"

if [ ! -d "$REPO_ROOT/apps/studio-web/node_modules" ]; then
  echo "ERROR: run npm ci in apps/studio-web first" >&2
  exit 1
fi
WEB="$REPO_ROOT/apps/studio-web"
# RATIONALE: "if-stale" lets the rehearsal reuse a dist that is newer than every web source; the default always rebuilds.
if [ "${STUDIO_APP_WEB_BUILD:-always}" = "if-stale" ] && [ -f "$WEB/dist/index.html" ] \
  && [ -z "$(find "$WEB/src" "$WEB/index.html" "$WEB/package.json" "$WEB/package-lock.json" "$WEB/vite.config.ts" "$WEB/tsconfig.json" -newer "$WEB/dist/index.html" -print -quit)" ]; then
  echo "web dist is current; not rebuilding"
else
  (cd "$WEB" && npm run --silent build)
fi
case "$PROFILE" in
  release) cargo build --release --bin studio-desktop --bin studio-server --bin studio-hyperdive ;;
  debug) cargo build --bin studio-desktop --bin studio-server --bin studio-hyperdive ;;
  *) echo "ERROR: STUDIO_APP_PROFILE must be release or debug" >&2; exit 2 ;;
esac

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/web"
cp "$REPO_ROOT/packaging/studio-desktop/StudioAK.icns" "$APP/Contents/Resources/StudioAK.icns"
for bin in studio-desktop studio-server studio-hyperdive; do
  cp "$TARGET_DIR/$PROFILE/$bin" "$APP/Contents/MacOS/$bin"
done
# RATIONALE: helpers are built into target/<profile>/app-helpers and copied in, so STUDIO_APP_HELPER_BUILD=if-stale can reuse them across builds.
HELPERS="$TARGET_DIR/$PROFILE/app-helpers"
HELPER_MODE="${STUDIO_APP_HELPER_BUILD:-always}"
STUDIO_HELPER_BUILD="$HELPER_MODE" "$REPO_ROOT/packaging/build-websnap.sh" "$HELPERS"
cp "$HELPERS/studio-websnap" "$APP/Contents/MacOS/studio-websnap"
cp -R "$REPO_ROOT/apps/studio-web/dist/." "$APP/Contents/Resources/web/"
if [ -x "$REPO_ROOT/packaging/build-capsule.sh" ]; then
  mkdir -p "$APP/Contents/Helpers"
  env -u STUDIO_SIGN_IDENTITY STUDIO_HELPER_BUILD="$HELPER_MODE" "$REPO_ROOT/packaging/build-capsule.sh" "$HELPERS"
  cp -R "$HELPERS/HyperDive.app" "$APP/Contents/Helpers/HyperDive.app"
fi

PLIST="$APP/Contents/Info.plist"
cp "$REPO_ROOT/packaging/studio-desktop/Info.plist" "$PLIST"
for info in "$PLIST" "$APP/Contents/Helpers/"*.app/Contents/Info.plist; do
  [ -f "$info" ] || continue
  plutil -replace CFBundleShortVersionString -string "$VERSION" "$info"
  plutil -replace CFBundleVersion -string "$BUILD" "$info"
  plutil -insert AKReviewCommit -string "$COMMIT" "$info"
  plutil -insert AKReviewDirty -bool "$DIRTY" "$info"
  plutil -lint "$info" >/dev/null
done

"$REPO_ROOT/packaging/check-app-contents.sh" "$APP"

# OS-INVARIANT: sign from the inside out; a later change to any inner file breaks the outer seal.
# OS-INVARIANT: an app keeps the identifier written in its own Info.plist; a bare program is given one here.
sign() {
  local target="$1" ident="$2" rights="${3:-}"
  if [ "$IDENTITY" = "local" ]; then
    [ -n "$ident" ] || ident="$(plutil -extract CFBundleIdentifier raw "$target/Contents/Info.plist")"
    env -u STUDIO_SIGN_IDENTITY "$REPO_ROOT/packaging/sign-stable-local.sh" "$target" "$ident"
    return
  fi
  local args=(--force --sign "$IDENTITY")
  [ -n "$ident" ] && args+=(--identifier "$ident")
  if [ "$IDENTITY" != "-" ]; then
    args+=(--options runtime --timestamp=none)
    [ -n "$rights" ] && args+=(--entitlements "$rights")
  fi
  codesign "${args[@]}" "$target"
}
BASE="com.agentkernel.studio.next"
if [ -d "$APP/Contents/Helpers" ]; then
  for helper in "$APP/Contents/Helpers/"*.app; do
    [ -d "$helper" ] && sign "$helper" ""
  done
fi
sign "$APP/Contents/MacOS/studio-server" "$BASE.server"
sign "$APP/Contents/MacOS/studio-hyperdive" "$BASE.hyperdive"
sign "$APP/Contents/MacOS/studio-websnap" "$BASE.websnap"
# OS-INVARIANT: with the hardened runtime, the microphone stays blocked unless the main app carries this entitlement.
sign "$APP" "" "$REPO_ROOT/packaging/studio-desktop/entitlements.plist"
codesign --verify --deep --strict "$APP"

echo "APP_READY=$APP"
echo "version=$VERSION build=$BUILD commit=$COMMIT dirty=$DIRTY identity=$IDENTITY"
if [ "$IDENTITY" = "-" ]; then
  echo "NOTE: ad-hoc signature. macOS forgets the granted permissions after every rebuild until a certificate is chosen."
fi
