#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

if [ "$(uname -s)" != "Darwin" ]; then
    echo "Universal macOS builds require a macOS host with Xcode Command Line Tools." >&2
    exit 1
fi
if ! command -v lipo >/dev/null 2>&1; then
    echo "lipo not found (install Xcode Command Line Tools)." >&2
    exit 1
fi

TARGETS=(aarch64-apple-darwin x86_64-apple-darwin)

# Both slices must be installed for the active Rust toolchain. On Apple
# Silicon `x86_64-apple-darwin` is the extra target; on Intel Macs it is
# `aarch64-apple-darwin`.
if [ "${MEOW_DESKTOP_SKIP_RUSTUP_CHECK:-0}" != "1" ] && command -v rustup >/dev/null 2>&1; then
    MISSING=()
    INSTALLED="$(rustup target list --installed 2>/dev/null || true)"
    for target in "${TARGETS[@]}"; do
        if ! printf '%s\n' "$INSTALLED" | grep -qx "$target"; then
            MISSING+=("$target")
        fi
    done
    if [ "${#MISSING[@]}" -gt 0 ]; then
        echo "Missing Rust target(s): ${MISSING[*]}" >&2
        echo "Install them first: rustup target add ${MISSING[*]}" >&2
        exit 1
    fi
fi

for target in "${TARGETS[@]}"; do
    echo "==> Building meow sidecar for $target"
    (cd "$ROOT/meow-rs" && cargo build --release --locked --target "$target" -p meow-app --bin meow)
    echo "==> Building Meow Desktop for $target"
    (cd "$ROOT" && cargo build --release --locked --target "$target" -p meow-desktop)
done

UNIVERSAL_DIR="$ROOT/target/universal/release"
mkdir -p "$UNIVERSAL_DIR"

lipo -create \
    "$ROOT/target/aarch64-apple-darwin/release/meow-desktop" \
    "$ROOT/target/x86_64-apple-darwin/release/meow-desktop" \
    -output "$UNIVERSAL_DIR/meow-desktop"
lipo -create \
    "$ROOT/meow-rs/target/aarch64-apple-darwin/release/meow" \
    "$ROOT/meow-rs/target/x86_64-apple-darwin/release/meow" \
    -output "$UNIVERSAL_DIR/meow"

mkdir -p "$ROOT/dist/geodata" "$ROOT/dist/licenses"
install -m 755 "$UNIVERSAL_DIR/meow-desktop" "$ROOT/dist/meow-desktop"
install -m 755 "$UNIVERSAL_DIR/meow" "$ROOT/dist/meow"
for name in Country.mmdb GeoLite2-ASN.mmdb geosite.dat; do
    if [ -f "$ROOT/assets/geodata/$name" ]; then
        install -m 644 "$ROOT/assets/geodata/$name" "$ROOT/dist/geodata/$name"
    fi
done
cp "$ROOT"/assets/licenses/* "$ROOT/dist/licenses/" 2>/dev/null || true
install -m 644 "$ROOT/THIRD_PARTY_NOTICES.md" "$ROOT/dist/THIRD_PARTY_NOTICES.md"
install -m 644 "$ROOT/assets/AppIcon.png" "$ROOT/dist/meow-desktop.png"

echo "==> Universal binary architectures"
lipo -archs "$ROOT/dist/meow"
lipo -archs "$ROOT/dist/meow-desktop"

"$ROOT/scripts/package-macos.sh"
