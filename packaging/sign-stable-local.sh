#!/usr/bin/env bash
# OS-INVARIANT: stable local code signing prevents macOS TCC from dropping permissions on rebuild; never mutates /Applications or System Trust Store silently.
set -euo pipefail

if [ "$#" -lt 1 ]; then
  echo "Usage: $0 <staged-target-path> [bundle-identifier]" >&2
  exit 2
fi

TARGET="$1"
IDENT="${2:-com.agentkernel.studio.next}"

case "$TARGET" in
  /Applications|/Applications/*|/System/Applications|/System/Applications/*)
    echo "ERROR: refusing to sign in-place under system Applications directory: $TARGET" >&2
    exit 1
    ;;
esac

if [ ! -e "$TARGET" ]; then
  echo "ERROR: missing signing target: $TARGET" >&2
  exit 1
fi

if [ -n "${STUDIO_SIGN_IDENTITY:-}" ]; then
  codesign --force --options runtime --timestamp=none \
    --identifier "$IDENT" \
    --sign "$STUDIO_SIGN_IDENTITY" \
    "$TARGET"
  codesign --verify --deep --strict "$TARGET"
  echo "Signed with STUDIO_SIGN_IDENTITY=$STUDIO_SIGN_IDENTITY (identifier=$IDENT)."
  exit 0
fi

CERT_NAME="Studio Next Local Signing"
SIGN_DIR="${STUDIO_SIGN_DIR:-$HOME/.config/studio-next/signing}"
KC="$SIGN_DIR/studio-next-codesign.keychain-db"
PW_FILE="$SIGN_DIR/keychain.pass"
CERT_PEM="$SIGN_DIR/studio-next-codesign.crt.pem"

if [ ! -f "$KC" ] || [ ! -f "$PW_FILE" ] || [ ! -f "$CERT_PEM" ]; then
  command -v openssl >/dev/null 2>&1 || { echo "ERROR: openssl is required" >&2; exit 1; }
  mkdir -p "$SIGN_DIR"
  chmod 700 "$SIGN_DIR"
  WORK="$(mktemp -d)"
  trap 'rm -rf "$WORK"' EXIT
  PASS="$(openssl rand -hex 24)"
  umask 077
  printf '%s' "$PASS" > "$PW_FILE"
  cat > "$WORK/openssl.cnf" <<EOF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no

[dn]
CN = $CERT_NAME

[ext]
basicConstraints = critical, CA:FALSE
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
EOF
  openssl req -x509 -newkey rsa:2048 -nodes -days 3650 \
    -config "$WORK/openssl.cnf" -keyout "$WORK/key.pem" -out "$CERT_PEM" 2>/dev/null
  openssl pkcs12 -export -legacy -inkey "$WORK/key.pem" -in "$CERT_PEM" \
    -name "$CERT_NAME" -out "$WORK/id.p12" -passout "file:$PW_FILE" 2>/dev/null || \
  openssl pkcs12 -export -inkey "$WORK/key.pem" -in "$CERT_PEM" \
    -name "$CERT_NAME" -out "$WORK/id.p12" -passout "file:$PW_FILE" \
    -certpbe PBE-SHA1-3DES -keypbe PBE-SHA1-3DES -macalg sha1 2>/dev/null

  OLD_KCS="$(security list-keychains -d user | sed -E 's/^[[:space:]]*"(.*)"$/\1/')"
  security create-keychain -p "$PASS" "$KC"
  security set-keychain-settings "$KC"
  security unlock-keychain -p "$PASS" "$KC"
  security import "$WORK/id.p12" -k "$KC" -P "$PASS" -T /usr/bin/codesign -T /usr/bin/security >/dev/null
  security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$PASS" "$KC" >/dev/null
  chmod 600 "$KC" "$PW_FILE" "$CERT_PEM"
  if [ -n "$OLD_KCS" ]; then
    # RATIONALE: restore user keychain search list to avoid polluting login defaults.
    security list-keychains -d user -s $OLD_KCS
  fi
fi

SHA1="$(openssl x509 -in "$CERT_PEM" -noout -fingerprint -sha1 | sed 's/.*=//; s/://g' | tr '[:upper:]' '[:lower:]')"
PASS="$(cat "$PW_FILE")"
security unlock-keychain -p "$PASS" "$KC"

codesign --force --timestamp=none \
  --keychain "$KC" \
  --sign "$CERT_NAME" \
  --identifier "$IDENT" \
  "-r=designated => identifier \"$IDENT\" and certificate leaf = H\"$SHA1\"" \
  "$TARGET"

codesign --verify --deep --strict "$TARGET"
echo "Signed with local stable cert ($CERT_NAME, leaf=$SHA1, identifier=$IDENT)."
echo "NOTE: Local self-signed certs remain StableSelfSignedUntrusted until explicitly trusted by the user or replaced with an Apple Developer ID."
