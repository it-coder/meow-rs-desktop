$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Sidecar = Join-Path $Root "meow-rs\target\debug\meow.exe"

if (-not (Test-Path $Sidecar)) {
    Write-Host "Building meow sidecar (debug)..."
    Push-Location "$Root\meow-rs"
    try {
        cargo build -p meow-app --bin meow
        if ($LASTEXITCODE -ne 0) { throw "meow sidecar debug build failed" }
    } finally {
        Pop-Location
    }
}

$env:MEOW_DESKTOP_CORE_BIN = $Sidecar
Push-Location $Root
try {
    cargo run -p meow-desktop -- @args
} finally {
    Pop-Location
}
