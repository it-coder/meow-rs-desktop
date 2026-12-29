#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SIDECAR="${MEOW_DESKTOP_CORE_BIN:-$ROOT/meow-rs/target/debug/meow}"

if [ ! -x "$SIDECAR" ]; then
    echo "Building meow sidecar (debug)…"
    (cd "$ROOT/meow-rs" && cargo build -p meow-app --bin meow)
fi

export MEOW_DESKTOP_CORE_BIN="$SIDECAR"
cd "$ROOT"
exec cargo run -p meow-desktop -- "$@"
