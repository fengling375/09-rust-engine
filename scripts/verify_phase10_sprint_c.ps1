# Phase 10 Sprint C Verification: UE-Style plugin_input (Enhanced Input Context Stack) + Anim State Machine / BlendSpace1D / Two-Bone IK
$ErrorActionPreference = "Stop"

$env:CARGO_HOME  = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH        = "D:\Projects\.rust\cargo\bin;$env:PATH"

$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

Write-Host "[1/4] Workspace (incl. plugin_input 6 + animation +2) & Editor unit tests (0 warnings)..." -ForegroundColor Cyan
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
cargo build -p plugin_input
if ($LASTEXITCODE -ne 0) { throw "plugin_input build failed" }
$sdkAfter  = (Get-FileHash target\debug\engine_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
$rsdkAfter = (Get-FileHash target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
if ($sdkBefore -ne $sdkAfter -or $rsdkBefore -ne $rsdkAfter) {
    throw "SDK SVH DRIFT: sdk $sdkBefore->$sdkAfter rsdk $rsdkBefore->$rsdkAfter"
}
Write-Host "    OK: engine_sdk.dll ($sdkAfter) & engine_render_sdk.dll ($rsdkAfter) SVH invariant." -ForegroundColor Green

Write-Host "[3/4] Verify 6 UE-style plugin manifests + live hot-pluggable plugin_input context shadowing..." -ForegroundColor Cyan
$sysroot = (rustc --print sysroot).Trim()
$runPath = "$repo\target\debug;$repo\target\debug\deps;$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$env:PATH"
$oldPath = $env:PATH
$env:PATH = $runPath
try {
    $plist = (& "$repo\target\debug\engine_host.exe" cli --json plugin list --dir "$repo\plugins" | Out-String).Trim() | ConvertFrom-Json
    if (-not $plist.ok -or $plist.data.count -lt 6) {
        throw "Expected >=6 UE plugins (incl. plugin_input), got $($plist.data.count)"
    }
    $pinfo = (& "$repo\target\debug\engine_host.exe" cli --json plugin info plugin_input --dir "$repo\plugins" | Out-String).Trim() | ConvertFrom-Json
    if (-not $pinfo.ok -or $pinfo.data.loading_phase -ne "PreDefault") {
        throw "plugin_input manifest info mismatch"
    }

    $cmds = @(
        "toggle_input",
        "input_key W 1.0",
        "tick 1",
        "input_status",
        "input_ctx push UI",
        "tick 1",
        "input_status",
        "input_ctx pop UI",
        "tick 1",
        "input_status",
        "toggle_input",
        "tick 2",
        "quit"
    ) -join "`n"
    $inLog = $cmds | & "$repo\target\debug\engine_host.exe" --script 2>&1 | Out-String
    Write-Host $inLog
    if ($LASTEXITCODE -ne 0) { throw "engine_host plugin_input script failed" }

    $lines = @($inLog -split "`r?`n" | Where-Object { $_ -match '^\[INPUT_STATUS\]' })
    if ($lines.Count -lt 3) { throw "Expected 3 [INPUT_STATUS] lines, got $($lines.Count)" }
    if ($lines[0] -notmatch 'ctx=Exploration' -or $lines[0] -notmatch 'MoveForward=1\.00\(p=true') {
        throw "Expected MoveForward in Exploration, got: $($lines[0])"
    }
    if ($lines[1] -notmatch 'ctx=UI' -or $lines[1] -notmatch 'UiNavigateUp=1\.00\(p=true' -or $lines[1] -match 'MoveForward=1\.00\(p=true') {
        throw "Expected UI context to shadow MoveForward with UiNavigateUp, got: $($lines[1])"
    }
    if ($lines[2] -notmatch 'ctx=Exploration' -or $lines[2] -notmatch 'MoveForward=1\.00\(p=true') {
        throw "Expected Exploration restored after popping UI, got: $($lines[2])"
    }
    if ($inLog -notmatch '\[plugin_input\] Unloaded cleanly') {
        throw "Expected clean plugin_input unload"
    }
    Write-Host "    OK: 6 UE plugins validated; live plugin_input Exploration -> UI shadow -> Exploration restore + clean unload PASS." -ForegroundColor Green
} finally {
    $env:PATH = $oldPath
}

Write-Host "[4/4] ADR-005 Static Release regression (with static plugin_input linked, 0 external DLLs)..." -ForegroundColor Cyan
& 'C:\Program Files\PowerShell\7\pwsh.exe' -NoProfile -File "$repo\scripts\verify_phase3c_static.ps1"
if ($LASTEXITCODE -ne 0) { throw "verify_phase3c_static failed" }

Write-Host "=== PHASE 10 SPRINT C (UE PLUGIN_INPUT + ANIM STATE MACHINE / BLENDSPACE / TWO-BONE IK) ALL GATES PASS ===" -ForegroundColor Green
