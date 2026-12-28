#!/usr/bin/env bash
# Security invariant: voice models, their Python environment, secrets and user data live outside the app; a package that contains any of them is refused.
set -euo pipefail

APP="${1:?usage: check-app-contents.sh <App.app>}"
LARGEST_MB="${STUDIO_LARGEST_APP_FILE_MB:-100}"
if [ ! -d "$APP/Contents" ]; then
  echo "ERROR: not an app: $APP" >&2
  exit 2
fi

FOUND="$(find "$APP" \( \
  -iname '*.safetensors' -o -iname '*.gguf' -o -iname '*.ggml' -o -iname '*.onnx' -o -iname '*.pt' -o -iname '*.pth' \
  -o -iname '*.ckpt' -o -iname '*.npz' -o -iname '*.mlmodel' -o -iname '*.mlmodelc' -o -iname '*.mlpackage' -o -iname '*.tflite' \
  -o -iname '.venv' -o -iname 'venv' -o -iname 'site-packages' -o -iname '__pycache__' -o -iname '*.pyc' -o -iname 'pyvenv.cfg' \
  -o -iname 'node_modules' -o -iname '.git' -o -iname '.env' -o -iname '.env.*' -o -iname '*.pem' -o -iname '*.p12' -o -iname 'auth.json' \
  -o -iname '*.sqlite' -o -iname '*.sqlite-*' -o -iname '*.db' \
  -o \( -type f -size +"$((LARGEST_MB * 2048))" \) \
  -o \( -type l -lname '/*' \) \
  \) -print)"
if [ -n "$FOUND" ]; then
  echo "ERROR: these must not be inside the app:" >&2
  echo "$FOUND" >&2
  exit 1
fi
echo "APP_CONTENTS_OK=$APP"
