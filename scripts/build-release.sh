#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
EXE=""
case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*) EXE=".exe" ;;
esac

if [ "$(uname -s)" = "Darwin" ] && [ "${MEOW_DESKTOP_MACOS_UNIVERSAL:-0}" = "1" ]; then
    exec "$ROOT/scripts/build-macos-universal.sh"
fi

echo "==> Building meow sidecar (release)"
(cd "$ROOT/meow-rs" && cargo build --release --locked -p meow-app --bin meow)

echo "==> Building Meow Desktop (release)"
(cd "$ROOT" && cargo build --release --locked -p meow-desktop)

mkdir -p "$ROOT/dist"
install -m 755 "$ROOT/target/release/meow-desktop$EXE" "$ROOT/dist/meow-desktop$EXE"
install -m 755 "$ROOT/meow-rs/target/release/meow$EXE" "$ROOT/dist/meow$EXE"
mkdir -p "$ROOT/dist/geodata" "$ROOT/dist/licenses"
for name in Country.mmdb GeoLite2-ASN.mmdb geosite.dat; do
    if [ -f "$ROOT/assets/geodata/$name" ]; then
        install -m 644 "$ROOT/assets/geodata/$name" "$ROOT/dist/geodata/$name"
    fi
done
cp "$ROOT"/assets/licenses/* "$ROOT/dist/licenses/" 2>/dev/null || true
install -m 644 "$ROOT/THIRD_PARTY_NOTICES.md" "$ROOT/dist/THIRD_PARTY_NOTICES.md"
install -m 644 "$ROOT/assets/AppIcon.png" "$ROOT/dist/meow-desktop.png"

case "$(uname -s)" in
    Darwin)
        "$ROOT/scripts/package-macos.sh"
        ;;
    Linux)
        "$ROOT/scripts/package-linux.sh"
        ;;
    MINGW*|MSYS*|CYGWIN*)
        if command -v powershell.exe >/dev/null 2>&1; then
            powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$ROOT/scripts/package-windows.ps1"
        elif command -v pwsh >/dev/null 2>&1; then
            pwsh -NoProfile -File "$ROOT/scripts/package-windows.ps1"
        else
            echo "PowerShell not found; Windows binaries and geodata are in $ROOT/dist (not zipped)."
        fi
        ;;
esac

echo "Done. Binaries are in $ROOT/dist"
