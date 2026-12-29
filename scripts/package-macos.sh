#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
APP="$ROOT/dist/Meow Desktop.app"
VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "$ROOT/Cargo.toml")"
BUNDLE_VERSION="$(printf '%s' "$VERSION" | sed -E 's/[^0-9.].*$//')"
if [ -z "$BUNDLE_VERSION" ] || [ "$BUNDLE_VERSION" = "." ]; then
    BUNDLE_VERSION="1"
fi

if [ ! -x "$ROOT/dist/meow-desktop" ] || [ ! -x "$ROOT/dist/meow" ]; then
    echo "Build the release binaries first with scripts/build-release.sh" >&2
    exit 1
fi

rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
install -m 755 "$ROOT/dist/meow-desktop" "$APP/Contents/MacOS/meow-desktop"
install -m 755 "$ROOT/dist/meow" "$APP/Contents/MacOS/meow"
install -m 644 "$ROOT/assets/AppIcon.icns" "$APP/Contents/Resources/AppIcon.icns"
mkdir -p "$APP/Contents/Resources/geodata" "$APP/Contents/Resources/licenses"
for name in Country.mmdb GeoLite2-ASN.mmdb geosite.dat; do
    if [ -f "$ROOT/assets/geodata/$name" ]; then
        install -m 644 "$ROOT/assets/geodata/$name" "$APP/Contents/Resources/geodata/$name"
    fi
done
cp "$ROOT"/assets/licenses/* "$APP/Contents/Resources/licenses/" 2>/dev/null || true
install -m 644 "$ROOT/THIRD_PARTY_NOTICES.md" "$APP/Contents/Resources/THIRD_PARTY_NOTICES.md"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>Meow Desktop</string>
    <key>CFBundleDisplayName</key>
    <string>Meow Desktop</string>
    <key>CFBundleIdentifier</key>
    <string>io.meow.desktop</string>
    <key>CFBundleExecutable</key>
    <string>meow-desktop</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleVersion</key>
    <string>${BUNDLE_VERSION}</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>LSMinimumSystemVersion</key>
    <string>15.0</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.utilities</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSPrincipalClass</key>
    <string>NSApplication</string>
</dict>
</plist>
PLIST

plutil -lint "$APP/Contents/Info.plist" >/dev/null

# Local ad-hoc signing is sufficient for a locally built bundle. Replace it
# with Developer ID signing and notarization in a release pipeline.
if command -v codesign >/dev/null 2>&1; then
    codesign --force --sign - "$APP/Contents/MacOS/meow" >/dev/null 2>&1 || true
    codesign --force --sign - "$APP/Contents/MacOS/meow-desktop" >/dev/null 2>&1 || true
    codesign --force --sign - "$APP" >/dev/null 2>&1 || true
fi

DESKTOP_ARCHS="$(lipo -archs "$APP/Contents/MacOS/meow-desktop" | xargs)"
MEOW_ARCHS="$(lipo -archs "$APP/Contents/MacOS/meow" | xargs)"
if [ "$DESKTOP_ARCHS" != "$MEOW_ARCHS" ]; then
    echo "Architecture mismatch: desktop=[$DESKTOP_ARCHS], meow=[$MEOW_ARCHS]." >&2
    echo "Build both for the same host/target, or use scripts/build-macos-universal.sh." >&2
    exit 1
fi
case "$DESKTOP_ARCHS" in
    *arm64*x86_64*|*x86_64*arm64*) ARCH_LABEL="universal" ;;
    *arm64*) ARCH_LABEL="arm64" ;;
    *x86_64*) ARCH_LABEL="x64" ;;
    *) ARCH_LABEL="$(printf '%s' "$DESKTOP_ARCHS" | tr ' ' '-')" ;;
esac

ZIP="$ROOT/dist/meow-desktop-${VERSION}-macos-${ARCH_LABEL}.zip"
rm -f "$ZIP"
ditto -c -k --sequesterRsrc --keepParent "$APP" "$ZIP"

echo "Bundled: $APP"
echo "Architectures: $DESKTOP_ARCHS"
echo "Archive: $ZIP"
