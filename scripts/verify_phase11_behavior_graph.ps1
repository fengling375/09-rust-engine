# Phase 11 Sprint D-2 Verification: UE-Style plugin_behavior_graph (Zero-Lua AI Behavior Tree)
$ErrorActionPreference = "Stop"

$env:CARGO_HOME  = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH        = "D:\Projects\.rust\cargo\bin;$env:PATH"

$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

Write-Host "[1/4] Workspace (incl. plugin_behavior_graph 4 tests) & Editor unit tests (0 warnings)..." -ForegroundColor Cyan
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
cargo build -p plugin_behavior_graph
if ($LASTEXITCODE -ne 0) { throw "plugin_behavior_graph build failed" }
$sdkAfter  = (Get-FileHash target\debug\engine_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
$rsdkAfter = (Get-FileHash target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
if ($sdkBefore -ne $sdkAfter -or $rsdkBefore -ne $rsdkAfter) {
    throw "SDK SVH DRIFT: sdk $sdkBefore->$sdkAfter rsdk $rsdkBefore->$rsdkAfter"
}
Write-Host "    OK: engine_sdk.dll ($sdkAfter) & engine_render_sdk.dll ($rsdkAfter) SVH invariant." -ForegroundColor Green

Write-Host "[3/4] Verify 9 UE-style plugin manifests + live Patrol -> Chase AI transition & sound trigger..." -ForegroundColor Cyan
$sysroot = (rustc --print sysroot).Trim()
$runPath = "$repo\target\debug;$repo\target\debug\deps;$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$env:PATH"
$oldPath = $env:PATH
$env:PATH = $runPath
try {
    $plist = (& "$repo\target\debug\engine_host.exe" cli --json plugin list --dir "$repo\plugins" | Out-String).Trim() | ConvertFrom-Json
    if (-not $plist.ok -or $plist.data.count -lt 9) {
        throw "Expected 9 UE plugins (incl. plugin_behavior_graph), got $($plist.data.count)"
    }
    $pval = (& "$repo\target\debug\engine_host.exe" cli --json plugin validate --dir "$repo\plugins" | Out-String).Trim() | ConvertFrom-Json
    if (-not $pval.ok -or -not $pval.data.valid) { throw "9-plugin manifest validation failed" }

    $cmds = @(
        "toggle_behavior_graph",
        "bt_spawn_guard",
        "bt_float player_dist 12.0",
        "tick 1",
        "bt_status",
        "bt_float player_dist 3.0",
        "tick 2",
        "bt_status",
        "toggle_behavior_graph",
        "tick 2",
        "quit"
    ) -join "`n"
    $btLog = $cmds | & "$repo\target\debug\engine_host.exe" --script 2>&1 | Out-String
    Write-Host $btLog
    if ($LASTEXITCODE -ne 0) { throw "engine_host plugin_behavior_graph script failed" }

    $lines = @($btLog -split "`r?`n" | Where-Object { $_ -match '^\[BT_STATUS\]' })
    if ($lines.Count -lt 2) { throw "Expected 2 [BT_STATUS] lines, got $($lines.Count)" }
    if ($lines[0] -notmatch 'action=Patrol' -or $lines[0] -notmatch 'sounds=0') {
        throw "Expected Patrol with 0 sounds, got: $($lines[0])"
    }
    if ($lines[1] -notmatch 'action=ChasePlayer' -or $lines[1] -notmatch 'nav_target=\(2\.0,0\.0,1\.5\)' -or $lines[1] -notmatch 'sounds=1') {
        throw "Expected ChasePlayer + nav_target=(2.0,0.0,1.5) + cooldown-gated sounds=1, got: $($lines[1])"
    }
    if ($btLog -notmatch '\[plugin_behavior_graph\] Unloaded cleanly') {
        throw "Expected clean plugin_behavior_graph unload"
    }
    Write-Host "    OK: 9 UE plugins validated; live Patrol -> ChasePlayer (nav_target + cooldown alert sound) + clean unload PASS." -ForegroundColor Green
} finally {
    $env:PATH = $oldPath
}

Write-Host "[4/4] ADR-005 Static Release regression (all 9 plugins statically linked, 0 external DLLs)..." -ForegroundColor Cyan
& 'C:\Program Files\PowerShell\7\pwsh.exe' -NoProfile -File "$repo\scripts\verify_phase3c_static.ps1"
if ($LASTEXITCODE -ne 0) { throw "verify_phase3c_static failed" }

Write-Host "=== PHASE 11 SPRINT D-2 (UE PLUGIN_BEHAVIOR_GRAPH — ZERO-LUA AI TREE) ALL GATES PASS ===" -ForegroundColor Green
