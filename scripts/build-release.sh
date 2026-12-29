#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

echo "==> Building meow sidecar (release)"
(cd "$ROOT/meow-rs" && cargo build --release --locked -p meow-app --bin meow)

echo "==> Building Meow Desktop (release)"
(cd "$ROOT" && cargo build --release --locked -p meow-desktop)

mkdir -p "$ROOT/dist"
install -m 755 "$ROOT/target/release/meow-desktop" "$ROOT/dist/meow-desktop"
install -m 755 "$ROOT/meow-rs/target/release/meow" "$ROOT/dist/meow"
mkdir -p "$ROOT/dist/geodata" "$ROOT/dist/licenses"
for name in Country.mmdb GeoLite2-ASN.mmdb geosite.dat; do
    if [ -f "$ROOT/assets/geodata/$name" ]; then
        install -m 644 "$ROOT/assets/geodata/$name" "$ROOT/dist/geodata/$name"
    fi
done
cp "$ROOT"/assets/licenses/* "$ROOT/dist/licenses/" 2>/dev/null || true
install -m 644 "$ROOT/THIRD_PARTY_NOTICES.md" "$ROOT/dist/THIRD_PARTY_NOTICES.md"

if [ "$(uname -s)" = "Darwin" ]; then
    "$ROOT/scripts/package-macos.sh"
fi

echo "Done. Binaries are in $ROOT/dist"
