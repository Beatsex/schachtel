# Build schachtel.clap, then schachtel.vst3 with clap-wrapper (Windows).
# Needs: Rust, Visual Studio 2022 Build Tools (C++), CMake >= 3.21 (ships with VS), git.
# Usage (from a "Developer PowerShell for VS 2022"):
#   powershell -ExecutionPolicy Bypass -File scripts\wrap_clap.ps1            # build
#   powershell -ExecutionPolicy Bypass -File scripts\wrap_clap.ps1 -Install   # build + install (run as admin)
param([switch]$Install)
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

cargo xtask bundle schachtel-plugin --release
if ($LASTEXITCODE -ne 0) { throw "cargo xtask bundle failed" }
# Configure fetches clap-wrapper and its SDKs from GitHub; retry a failed download.
for ($attempt = 1; $attempt -le 3; $attempt++) {
    cmake -S wrapper -B target\wrapper
    if ($LASTEXITCODE -eq 0) { break }
    if ($attempt -eq 3) { throw "cmake configure failed" }
    Write-Warning "cmake configure failed (attempt $attempt), retrying in 15 s"
    Start-Sleep -Seconds 15
}
cmake --build target\wrapper --config Release --parallel
if ($LASTEXITCODE -ne 0) { throw "cmake build failed" }

$out = "target\bundled"
$vst3 = Get-ChildItem -Path target\wrapper -Recurse -Filter "schachtel.vst3" | Select-Object -First 1
if (-not $vst3) { throw "schachtel.vst3 not found under target\wrapper" }
Remove-Item -Recurse -Force "$out\schachtel.vst3" -ErrorAction SilentlyContinue
Copy-Item -Recurse $vst3.FullName "$out\"
Write-Host "Built: $out\schachtel.clap, $out\schachtel.vst3"

if ($Install) {
    $common = [Environment]::GetFolderPath("CommonProgramFiles")
    New-Item -ItemType Directory -Force "$common\CLAP", "$common\VST3" | Out-Null
    Copy-Item -Force "$out\schachtel.clap" "$common\CLAP\"
    Remove-Item -Recurse -Force "$common\VST3\schachtel.vst3" -ErrorAction SilentlyContinue
    Copy-Item -Recurse "$out\schachtel.vst3" "$common\VST3\"
    Write-Host "Installed into $common\CLAP and $common\VST3"
}
