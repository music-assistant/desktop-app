#!/usr/bin/env bash
set -euo pipefail

ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
OUT="$ROOT/packaging/flatpak/cargo-sources.json"
LOCK="$ROOT/src-tauri/Cargo.lock"
GEN_DIR="${TMPDIR:-/tmp}/flatpak-builder-tools-cargo"
GEN="$GEN_DIR/cargo/flatpak-cargo-generator.py"
GEN_REV=9d86d336a39b9af38b86f114b6ce5820fe260f91
CHECK=0

usage() {
  echo "Usage: $0 [--check]" >&2
}

if [[ "${1:-}" == "--check" ]]; then
  CHECK=1
  shift
fi

if [[ $# -ne 0 ]]; then
  usage
  exit 2
fi

if [[ ! -f "$LOCK" ]]; then
  echo "Missing Cargo.lock: $LOCK" >&2
  exit 1
fi

if [[ ! -x "$GEN" ]] || [[ "$(git -C "$GEN_DIR" rev-parse HEAD 2>/dev/null)" != "$GEN_REV" ]]; then
  rm -rf "$GEN_DIR"
  git clone --filter=blob:none --no-checkout --sparse \
    https://github.com/flatpak/flatpak-builder-tools.git "$GEN_DIR"
  git -C "$GEN_DIR" sparse-checkout set cargo
  git -C "$GEN_DIR" checkout -q "$GEN_REV"
fi

VENV="$GEN_DIR/.venv"
PYTHON=python3
if python3 - <<'PY' >/dev/null 2>&1
import aiohttp, tomlkit, yaml
PY
then
  PYTHON=python3
elif [[ -x "$VENV/bin/python" ]] && "$VENV/bin/python" - <<'PY' >/dev/null 2>&1
import aiohttp, tomlkit, yaml
PY
then
  PYTHON="$VENV/bin/python"
else
  python3 -m venv "$VENV"
  "$VENV/bin/python" -m pip install -r "$ROOT/packaging/flatpak/requirements.txt"
  PYTHON="$VENV/bin/python"
fi

GEN_OUT="$OUT"
TMP_OUT=""
if [[ "$CHECK" -eq 1 ]]; then
  TMP_OUT=$(mktemp)
  trap 'rm -f "$TMP_OUT"' EXIT
  GEN_OUT="$TMP_OUT"
fi

"$PYTHON" "$GEN" "$LOCK" -o "$GEN_OUT"
# Keep the generated file compatible with the repository's end-of-file pre-commit hook.
python3 - "$GEN_OUT" <<'PY'
from pathlib import Path
import sys
path = Path(sys.argv[1])
data = path.read_bytes()
if data and not data.endswith(b"\n"):
    path.write_bytes(data + b"\n")
PY

if [[ "$CHECK" -eq 1 ]]; then
  if cmp -s "$OUT" "$GEN_OUT"; then
    echo "Flatpak Cargo sources are up to date"
  else
    echo "Flatpak Cargo sources are stale. Run packaging/flatpak/generate-cargo-sources.sh and commit packaging/flatpak/cargo-sources.json." >&2
    diff -u "$OUT" "$GEN_OUT" | sed -n '1,200p' >&2 || true
    exit 1
  fi
else
  echo "Wrote $OUT"
fi
