# Phase 11 Sprint D Verification: UE-Style plugin_navmesh (A* Pathfinding + LOS Smoothing + RVO Crowd Avoidance)
$ErrorActionPreference = "Stop"

$env:CARGO_HOME  = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH        = "D:\Projects\.rust\cargo\bin;$env:PATH"

$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

Write-Host "[1/4] Workspace (incl. plugin_navmesh 5 tests) & Editor unit tests (0 warnings)..." -ForegroundColor Cyan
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
cargo build -p plugin_navmesh
if ($LASTEXITCODE -ne 0) { throw "plugin_navmesh build failed" }
$sdkAfter  = (Get-FileHash target\debug\engine_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
$rsdkAfter = (Get-FileHash target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
if ($sdkBefore -ne $sdkAfter -or $rsdkBefore -ne $rsdkAfter) {
    throw "SDK SVH DRIFT: sdk $sdkBefore->$sdkAfter rsdk $rsdkBefore->$rsdkAfter"
}
Write-Host "    OK: engine_sdk.dll ($sdkAfter) & engine_render_sdk.dll ($rsdkAfter) SVH invariant." -ForegroundColor Green

Write-Host "[3/4] Verify 8 UE-style plugin manifests + live plugin_navmesh A* wall detour..." -ForegroundColor Cyan
$sysroot = (rustc --print sysroot).Trim()
$runPath = "$repo\target\debug;$repo\target\debug\deps;$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$env:PATH"
$oldPath = $env:PATH
$env:PATH = $runPath
try {
    $plist = (& "$repo\target\debug\engine_host.exe" cli --json plugin list --dir "$repo\plugins" | Out-String).Trim() | ConvertFrom-Json
    if (-not $plist.ok -or $plist.data.count -lt 8) {
        throw "Expected >=8 UE plugins (incl. plugin_navmesh), got $($plist.data.count)"
    }
    $pval = (& "$repo\target\debug\engine_host.exe" cli --json plugin validate --dir "$repo\plugins" | Out-String).Trim() | ConvertFrom-Json
    if (-not $pval.ok -or -not $pval.data.valid) { throw "8-plugin manifest validation failed" }

    $cmds = @(
        "toggle_navmesh",
        "nav_wall_demo",
        "nav_query -4.0 0.0 0.0 4.0 0.0 0.0",
        "tick 1",
        "nav_status",
        "toggle_navmesh",
        "tick 2",
        "quit"
    ) -join "`n"
    $navLog = $cmds | & "$repo\target\debug\engine_host.exe" --script 2>&1 | Out-String
    Write-Host $navLog
    if ($LASTEXITCODE -ne 0) { throw "engine_host plugin_navmesh script failed" }

    $line = ($navLog -split "`r?`n" | Where-Object { $_ -match '^\[NAV_STATUS\]' } | Select-Object -Last 1)
    if (-not $line) { throw "Missing [NAV_STATUS] line" }
    if ($line -notmatch 'found=true' -or $line -notmatch 'blocked=(\d+)' -or [int]$Matches[1] -lt 10) {
        throw "Expected baked wall + valid detour path, got: $line"
    }
    if ($line -notmatch 'max_abs_z=(\d+\.\d+)' -or [double]$Matches[1] -lt 2.5) {
        throw "Expected smoothed detour around wall (max_abs_z>=2.5), got: $line"
    }
    if ($navLog -notmatch '\[plugin_navmesh\] Unloaded cleanly') {
        throw "Expected clean plugin_navmesh unload"
    }
    Write-Host "    OK: 8 UE plugins validated; live NavMesh wall bake + A* detour ($line) + clean unload PASS." -ForegroundColor Green
} finally {
    $env:PATH = $oldPath
}

Write-Host "[4/4] ADR-005 Static Release regression (all 8 plugins statically linked, 0 external DLLs)..." -ForegroundColor Cyan
& 'C:\Program Files\PowerShell\7\pwsh.exe' -NoProfile -File "$repo\scripts\verify_phase3c_static.ps1"
if ($LASTEXITCODE -ne 0) { throw "verify_phase3c_static failed" }

Write-Host "=== PHASE 11 SPRINT D (UE PLUGIN_NAVMESH — A* + LOS SMOOTHING + RVO AVOIDANCE) ALL GATES PASS ===" -ForegroundColor Green
