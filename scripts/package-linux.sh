#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [ ! -x "$ROOT/dist/meow-desktop" ] || [ ! -x "$ROOT/dist/meow" ]; then
    echo "Build the release binaries first with scripts/build-release.sh" >&2
    exit 1
fi

VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "$ROOT/Cargo.toml")"
ARCH="$(uname -m)"
NAME="meow-desktop-${VERSION}-linux-${ARCH}"
STAGE="$ROOT/dist/$NAME"

rm -rf "$STAGE"
mkdir -p "$STAGE/geodata" "$STAGE/licenses"
install -m 755 "$ROOT/dist/meow-desktop" "$STAGE/meow-desktop"
install -m 755 "$ROOT/dist/meow" "$STAGE/meow"
for name in Country.mmdb GeoLite2-ASN.mmdb geosite.dat; do
    if [ -f "$ROOT/assets/geodata/$name" ]; then
        install -m 644 "$ROOT/assets/geodata/$name" "$STAGE/geodata/$name"
    fi
done
cp "$ROOT"/assets/licenses/* "$STAGE/licenses/" 2>/dev/null || true
install -m 644 "$ROOT/THIRD_PARTY_NOTICES.md" "$STAGE/THIRD_PARTY_NOTICES.md"
install -m 644 "$ROOT/assets/AppIcon.png" "$STAGE/meow-desktop.png"

cat > "$STAGE/io.meow.desktop.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Meow Desktop
Comment=Native desktop proxy powered by meow-rs
Exec=meow-desktop
Icon=meow-desktop
Terminal=false
Categories=Network;Utility;
StartupNotify=true
StartupWMClass=io.meow.desktop
DESKTOP

tar -czf "$ROOT/dist/${NAME}.tar.gz" -C "$ROOT/dist" "$NAME"
echo "Packaged: $ROOT/dist/${NAME}.tar.gz"
echo "Run: tar -xzf ${NAME}.tar.gz && cd ${NAME} && ./meow-desktop"
