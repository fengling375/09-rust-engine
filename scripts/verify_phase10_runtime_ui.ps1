# Phase 10 Sprint C Final P0 Verification: UE-Style plugin_runtime_ui (Runtime In-Game HUD & Canvas UI)
$ErrorActionPreference = "Stop"

$env:CARGO_HOME  = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH        = "D:\Projects\.rust\cargo\bin;$env:PATH"

$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

Write-Host "[1/4] Workspace (incl. plugin_runtime_ui 5 tests) & Editor unit tests (0 warnings)..." -ForegroundColor Cyan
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
cargo build -p plugin_runtime_ui
if ($LASTEXITCODE -ne 0) { throw "plugin_runtime_ui build failed" }
$sdkAfter  = (Get-FileHash target\debug\engine_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
$rsdkAfter = (Get-FileHash target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
if ($sdkBefore -ne $sdkAfter -or $rsdkBefore -ne $rsdkAfter) {
    throw "SDK SVH DRIFT: sdk $sdkBefore->$sdkAfter rsdk $rsdkBefore->$rsdkAfter"
}
Write-Host "    OK: engine_sdk.dll ($sdkAfter) & engine_render_sdk.dll ($rsdkAfter) SVH invariant." -ForegroundColor Green

Write-Host "[3/4] Verify 7 UE-style plugin manifests + live plugin_runtime_ui HUD layout & focus cycling..." -ForegroundColor Cyan
$sysroot = (rustc --print sysroot).Trim()
$runPath = "$repo\target\debug;$repo\target\debug\deps;$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$env:PATH"
$oldPath = $env:PATH
$env:PATH = $runPath
try {
    $plist = (& "$repo\target\debug\engine_host.exe" cli --json plugin list --dir "$repo\plugins" | Out-String).Trim() | ConvertFrom-Json
    if (-not $plist.ok -or $plist.data.count -lt 7) {
        throw "Expected >=7 UE plugins (incl. plugin_runtime_ui), got $($plist.data.count)"
    }
    $pval = (& "$repo\target\debug\engine_host.exe" cli --json plugin validate --dir "$repo\plugins" | Out-String).Trim() | ConvertFrom-Json
    if (-not $pval.ok -or -not $pval.data.valid) { throw "7-plugin manifest validation failed" }

    $cmds = @(
        "toggle_runtime_ui",
        "hud_demo",
        "tick 1",
        "hud_status",
        "hud_nav 1",
        "tick 1",
        "hud_status",
        "toggle_runtime_ui",
        "tick 2",
        "quit"
    ) -join "`n"
    $uiLog = $cmds | & "$repo\target\debug\engine_host.exe" --script 2>&1 | Out-String
    Write-Host $uiLog
    if ($LASTEXITCODE -ne 0) { throw "engine_host plugin_runtime_ui script failed" }

    $lines = @($uiLog -split "`r?`n" | Where-Object { $_ -match '^\[HUD_STATUS\]' })
    if ($lines.Count -lt 2) { throw "Expected 2 [HUD_STATUS] lines, got $($lines.Count)" }
    if ($lines[0] -notmatch 'quads=9' -or $lines[0] -notmatch 'focus=btn_resume') {
        throw "Expected 9 HUD quads & focus=btn_resume, got: $($lines[0])"
    }
    if ($lines[1] -notmatch 'quads=9' -or $lines[1] -notmatch 'focus=btn_quit') {
        throw "Expected focus=btn_quit after hud_nav 1, got: $($lines[1])"
    }
    if ($uiLog -notmatch '\[plugin_runtime_ui\] Unloaded cleanly') {
        throw "Expected clean plugin_runtime_ui unload"
    }
    Write-Host "    OK: 7 UE plugins validated; live Runtime HUD 9 quads + focus btn_resume->btn_quit + clean unload PASS." -ForegroundColor Green
} finally {
    $env:PATH = $oldPath
}

Write-Host "[4/4] ADR-005 Static Release regression (all 7 plugins statically linked, 0 external DLLs)..." -ForegroundColor Cyan
& 'C:\Program Files\PowerShell\7\pwsh.exe' -NoProfile -File "$repo\scripts\verify_phase3c_static.ps1"
if ($LASTEXITCODE -ne 0) { throw "verify_phase3c_static failed" }

Write-Host "=== PHASE 10 SPRINT C FINAL P0 (UE PLUGIN_RUNTIME_UI — ALL P0 MAINLINE COMPLETE) PASS ===" -ForegroundColor Green
