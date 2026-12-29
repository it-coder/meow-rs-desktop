param()

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot

if (-not (Test-Path "$Root\dist\meow-desktop.exe") -or -not (Test-Path "$Root\dist\meow.exe")) {
    throw "Build the release binaries first with scripts\build-release.ps1"
}

$Version = (Select-String -Path "$Root\Cargo.toml" -Pattern '^version = "([^"]+)"').Matches[0].Groups[1].Value
$Arch = switch ($env:PROCESSOR_ARCHITECTURE) {
    "ARM64" { "arm64" }
    default { "x64" }
}
$Name = "meow-desktop-$Version-windows-$Arch"
$Stage = Join-Path "$Root\dist" $Name

if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force -Path "$Stage\geodata", "$Stage\licenses" | Out-Null
Copy-Item "$Root\dist\meow-desktop.exe" "$Stage\meow-desktop.exe"
Copy-Item "$Root\dist\meow.exe" "$Stage\meow.exe"
foreach ($file in "Country.mmdb", "GeoLite2-ASN.mmdb", "geosite.dat") {
    $source = Join-Path "$Root\assets\geodata" $file
    if (Test-Path $source) { Copy-Item $source "$Stage\geodata\$file" }
}
Get-ChildItem "$Root\assets\licenses" -File -ErrorAction SilentlyContinue |
    Copy-Item -Destination "$Stage\licenses"
Copy-Item "$Root\THIRD_PARTY_NOTICES.md" "$Stage\THIRD_PARTY_NOTICES.md"
Copy-Item "$Root\assets\AppIcon.png" "$Stage\meow-desktop.png"

$Zip = Join-Path "$Root\dist" "$Name.zip"
if (Test-Path $Zip) { Remove-Item -Force $Zip }
Compress-Archive -Path "$Stage\*" -DestinationPath $Zip
Remove-Item -Recurse -Force $Stage
Write-Host "Packaged: $Zip"
Write-Host "Run: extract $Name.zip and start meow-desktop.exe"
