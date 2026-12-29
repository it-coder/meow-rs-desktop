$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot

Write-Host "==> Building meow sidecar (release)"
Push-Location "$Root\meow-rs"
try {
    cargo build --release --locked -p meow-app --bin meow
    if ($LASTEXITCODE -ne 0) { throw "meow sidecar release build failed" }
} finally {
    Pop-Location
}

Write-Host "==> Building Meow Desktop (release)"
Push-Location $Root
try {
    cargo build --release --locked -p meow-desktop
    if ($LASTEXITCODE -ne 0) { throw "Meow Desktop release build failed" }
} finally {
    Pop-Location
}

New-Item -ItemType Directory -Force -Path "$Root\dist\geodata", "$Root\dist\licenses" | Out-Null
Copy-Item "$Root\target\release\meow-desktop.exe" "$Root\dist\meow-desktop.exe"
Copy-Item "$Root\meow-rs\target\release\meow.exe" "$Root\dist\meow.exe"
foreach ($file in "Country.mmdb", "GeoLite2-ASN.mmdb", "geosite.dat") {
    $source = Join-Path "$Root\assets\geodata" $file
    if (Test-Path $source) { Copy-Item $source "$Root\dist\geodata\$file" }
}
Get-ChildItem "$Root\assets\licenses" -File -ErrorAction SilentlyContinue |
    Copy-Item -Destination "$Root\dist\licenses"
Copy-Item "$Root\THIRD_PARTY_NOTICES.md" "$Root\dist\THIRD_PARTY_NOTICES.md"

& "$PSScriptRoot\package-windows.ps1"
Write-Host "Done. Binaries and archive are in $Root\dist"
