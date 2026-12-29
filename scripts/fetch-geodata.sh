#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEST="$ROOT/assets/geodata"
BASE="https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest"

mkdir -p "$DEST"
fetch() {
    local remote="$1" local_name="$2"
    echo "==> $local_name"
    curl -fL --retry 6 --retry-delay 2 --retry-all-errors -C - \
        --connect-timeout 20 --max-time 900 \
        -o "$DEST/$local_name.part" "$BASE/$remote"
    mv "$DEST/$local_name.part" "$DEST/$local_name"
}

fetch country.mmdb Country.mmdb
fetch GeoLite2-ASN.mmdb GeoLite2-ASN.mmdb
fetch geosite.dat geosite.dat

shasum -a 256 "$DEST/Country.mmdb" "$DEST/GeoLite2-ASN.mmdb" "$DEST/geosite.dat"
