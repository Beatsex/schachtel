# Build the Windows x64 Inno Setup installer for schachtel.
# Usage (from a Developer PowerShell for VS 2022, or CI):
#   powershell -ExecutionPolicy Bypass -File scripts\build_windows_installer.ps1
#   powershell -ExecutionPolicy Bypass -File scripts\build_windows_installer.ps1 -SkipBuild
param([switch]$SkipBuild)
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

if (-not $SkipBuild) {
    & "$PSScriptRoot\wrap_clap.ps1"
    if ($LASTEXITCODE -ne 0) { throw "wrap_clap.ps1 failed" }

    cargo build -p schachtel-plugin --release --bin schachtel-standalone
    if ($LASTEXITCODE -ne 0) { throw "standalone build failed" }

    cargo build -p schachtel-import --release --bin schachtel-import
    if ($LASTEXITCODE -ne 0) { throw "schachtel-import build failed" }
}

# Verify required artifacts exist before invoking Inno Setup.
$required = @(
    "target\bundled\schachtel.clap",
    "target\bundled\schachtel.vst3",
    "target\release\schachtel-standalone.exe",
    "target\release\schachtel-import.exe",
    "LICENSE",
    "installer\windows\THIRD_PARTY_NOTICES.txt"
)
foreach ($item in $required) {
    if (-not (Test-Path $item)) {
        throw "Missing build artifact required for installer: $item"
    }
}

# Read workspace version from Cargo.toml.
$cargoToml = Get-Content -Raw "Cargo.toml"
$verMatch = [regex]::Match($cargoToml, '(?m)^version\s*=\s*"([^"]+)"')
$version = if ($verMatch.Success) { $verMatch.Groups[1].Value } else { "0.1.0" }

# Locate Inno Setup 6 compiler (ISCC.exe).
$iscc = Get-Command iscc.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
if (-not $iscc) {
    $candidates = @(
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "${env:ProgramFiles}\Inno Setup 6\ISCC.exe"
    )
    $iscc = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
}
if (-not $iscc) {
    throw "Inno Setup 6 (ISCC.exe) not found. Install it via 'winget install JRSoftware.InnoSetup' or 'choco install innosetup'."
}

New-Item -ItemType Directory -Force "target\installer" | Out-Null
& $iscc "/DAppVersion=$version" "installer\windows\schachtel.iss"
if ($LASTEXITCODE -ne 0) { throw "ISCC failed (exit code $LASTEXITCODE)" }

$exe = "target\installer\schachtel-setup-$version-x86_64.exe"
if (-not (Test-Path $exe)) { throw "Expected installer not found: $exe" }
$hash = (Get-FileHash -Algorithm SHA256 $exe).Hash.ToLowerInvariant()
Write-Host "Built installer: $exe"
Write-Host "SHA256: $hash"
