# Phase 10 / Sprint B Verification: .pak Asset Cooker & VFS + AssetHandle<T> + Rapier3D Character Controller & Collision Events
$ErrorActionPreference = "Stop"

$env:CARGO_HOME  = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH        = "D:\Projects\.rust\cargo\bin;$env:PATH"

$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

Write-Host "[1/4] Workspace (incl. pak_vfs 4 + plugin_physics 4) & Editor unit tests (0 warnings)..." -ForegroundColor Cyan
$wsOut = cargo test --workspace 2>&1
$wsOut | Write-Host
if ($LASTEXITCODE -ne 0) { throw "workspace cargo test failed" }
if (($wsOut | Out-String) -match "warning:") { throw "workspace test produced compiler warnings" }

$edOut = cargo test --manifest-path editor/Cargo.toml 2>&1
$edOut | Write-Host
if ($LASTEXITCODE -ne 0) { throw "editor cargo test failed" }
if (($edOut | Out-String) -match "warning:") { throw "editor test produced compiler warnings" }

Write-Host "[2/4] Verify SDK DLL SVH invariance across workspace vs single-plugin rebuild..." -ForegroundColor Cyan
cargo build --workspace
if ($LASTEXITCODE -ne 0) { throw "workspace build failed" }
$sdkBefore  = (Get-FileHash target\debug\engine_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
$rsdkBefore = (Get-FileHash target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
cargo build -p plugin_physics
if ($LASTEXITCODE -ne 0) { throw "plugin_physics build failed" }
$sdkAfter  = (Get-FileHash target\debug\engine_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
$rsdkAfter = (Get-FileHash target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
if ($sdkBefore -ne $sdkAfter -or $rsdkBefore -ne $rsdkAfter) {
    throw "SDK SVH DRIFT: sdk $sdkBefore->$sdkAfter rsdk $rsdkBefore->$rsdkAfter"
}
Write-Host "    OK: engine_sdk.dll ($sdkAfter) & engine_render_sdk.dll ($rsdkAfter) SVH invariant." -ForegroundColor Green

Write-Host "[3/4] Live CLI pak pack / inspect / verify + bit-flip tamper detection..." -ForegroundColor Cyan
$sysroot = (rustc --print sysroot).Trim()
$runPath = "$repo\target\debug;$repo\target\debug\deps;$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$env:PATH"
$tmpDir = "D:\Projects\.tmp\phase10_pak_e2e"
if (Test-Path $tmpDir) { Remove-Item -Recurse -Force $tmpDir }
New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null
$pakOut = Join-Path $tmpDir "assets_cooked.pak"

$oldPath = $env:PATH
$env:PATH = $runPath
try {
    $pack = (& "$repo\target\debug\engine_host.exe" cli --json pak pack "$repo\assets" --out "$pakOut" | Out-String).Trim() | ConvertFrom-Json
    if (-not $pack.ok -or $pack.data.entry_count -lt 3) { throw "pak pack failed: $($pack | ConvertTo-Json -Compress)" }
    $insp = (& "$repo\target\debug\engine_host.exe" cli --json pak inspect "$pakOut" | Out-String).Trim() | ConvertFrom-Json
    if (-not $insp.ok -or $insp.data.entry_count -ne $pack.data.entry_count) { throw "pak inspect mismatch" }
    $ver = (& "$repo\target\debug\engine_host.exe" cli --json pak verify "$pakOut" | Out-String).Trim() | ConvertFrom-Json
    if (-not $ver.ok -or -not $ver.data.valid -or $ver.data.corrupt_count -ne 0) { throw "pak verify failed" }

    # Flip 1 bit inside payload and confirm tamper detection rejects with exit code 2
    $bytes = [IO.File]::ReadAllBytes($pakOut)
    $bytes[24] = $bytes[24] -bxor 0x01
    [IO.File]::WriteAllBytes($pakOut, $bytes)
    $tamperOut = (& "$repo\target\debug\engine_host.exe" cli --json pak verify "$pakOut" | Out-String).Trim()
    $tamperExit = $LASTEXITCODE
    $tamperJson = $tamperOut | ConvertFrom-Json
    if ($tamperExit -ne 2 -or $tamperJson.ok -or $tamperJson.data.corrupt_count -lt 1) {
        throw "Expected tamper exit 2 & corrupt_count>=1, got exit=$tamperExit out=$tamperOut"
    }
    Write-Host "    OK: Cooked $($pack.data.entry_count) assets ($($pack.data.total_bytes) B), verified 0 corrupt, 1-bit flip caught (exit=2)." -ForegroundColor Green
} finally {
    $env:PATH = $oldPath
    if (Test-Path $tmpDir) { Remove-Item -Recurse -Force $tmpDir }
}

Write-Host "[4/4] ADR-005 Static Release regression + static pak CLI smoke..." -ForegroundColor Cyan
& 'C:\Program Files\PowerShell\7\pwsh.exe' -NoProfile -File "$repo\scripts\verify_phase3c_static.ps1"
if ($LASTEXITCODE -ne 0) { throw "verify_phase3c_static failed" }

$staticPak = "D:\Projects\.tmp\static_smoke.pak"
$sp = (& "$repo\target\release\engine_host.exe" cli --json pak pack "$repo\assets" --out "$staticPak" | Out-String).Trim() | ConvertFrom-Json
$sv = (& "$repo\target\release\engine_host.exe" cli --json pak verify "$staticPak" | Out-String).Trim() | ConvertFrom-Json
Remove-Item -Force -ErrorAction SilentlyContinue $staticPak
if (-not $sp.ok -or -not $sv.ok -or -not $sv.data.valid) { throw "static engine_host pak smoke failed" }

Write-Host "=== PHASE 10 SPRINT B (PAK VFS + ASSET HANDLE + CHARACTER CONTROLLER + COLLISION EVENTS) ALL GATES PASS ===" -ForegroundColor Green
