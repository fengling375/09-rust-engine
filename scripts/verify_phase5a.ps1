$ErrorActionPreference = "Stop"

$env:CARGO_HOME = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH = "D:\Projects\.rust\cargo\bin;" + $env:PATH

$root = Split-Path -Parent $PSScriptRoot
Push-Location $root

function Assert-True($cond, $msg) {
    if (-not $cond) {
        Write-Host "[FAIL] $msg" -ForegroundColor Red
        exit 1
    }
    Write-Host "[PASS] $msg" -ForegroundColor Green
}

try {
    Write-Host "`n=== 1. Build workspace (engine_host + plugins) ===" -ForegroundColor Cyan
    cargo build --workspace
    Assert-True ($LASTEXITCODE -eq 0) "cargo build --workspace succeeded"

    Write-Host "`n=== 2. Build standalone editor_gpui ===" -ForegroundColor Cyan
    Push-Location "$root\editor"
    cargo build
    $edExit = $LASTEXITCODE
    Pop-Location
    Assert-True ($edExit -eq 0) "cargo build editor_gpui succeeded"

    Write-Host "`n=== 3. Unit tests: plugin_render HDR + engine_host profiler + editor sparkline ===" -ForegroundColor Cyan
    cargo test -p plugin_render -- --nocapture
    Assert-True ($LASTEXITCODE -eq 0) "plugin_render HDR post-process unit tests passed"

    cargo test -p engine_host profiler::tests -- --nocapture
    Assert-True ($LASTEXITCODE -eq 0) "engine_host profiler tests passed"

    Push-Location "$root\editor"
    cargo test bottom_panel::tests -- --nocapture
    $edTestExit = $LASTEXITCODE
    Pop-Location
    Assert-True ($edTestExit -eq 0) "editor_gpui bottom_panel sparkline tests passed"

    Write-Host "`n=== 4. SVH invariance check (engine_sdk.dll & engine_render_sdk.dll) ===" -ForegroundColor Cyan
    $sdkHashBefore = (Get-FileHash "$root\target\debug\engine_sdk.dll" -Algorithm SHA256).Hash
    $rsdkHashBefore = (Get-FileHash "$root\target\debug\engine_render_sdk.dll" -Algorithm SHA256).Hash
    cargo build -p plugin_render -p plugin_logic
    Assert-True ($LASTEXITCODE -eq 0) "plugin_render + plugin_logic single-package build succeeded"
    $sdkHashAfter = (Get-FileHash "$root\target\debug\engine_sdk.dll" -Algorithm SHA256).Hash
    $rsdkHashAfter = (Get-FileHash "$root\target\debug\engine_render_sdk.dll" -Algorithm SHA256).Hash
    Assert-True ($sdkHashBefore -eq $sdkHashAfter) "engine_sdk.dll SHA256 invariant ($($sdkHashAfter.Substring(0,12)))"
    Assert-True ($rsdkHashBefore -eq $rsdkHashAfter) "engine_render_sdk.dll SHA256 invariant ($($rsdkHashAfter.Substring(0,12)))"

    Write-Host "`n=== 5. Live DX12 Multi-Pass HDR Post-Process + Separable Bloom + Viewport Resize + Hot-Reload ===" -ForegroundColor Cyan
    $sysroot = (rustc --print sysroot).Trim()
    $env:PATH = "$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$root\target\debug;$root\target\debug\deps;" + $env:PATH

    $cmds = @(
        "tick 5",
        "render_status",
        "set_post_process 1.45 0.55 0.30 0.035",
        "tick 5",
        "render_status",
        "resize 1600 900",
        "tick 5",
        "render_status",
        "reload_render",
        "tick 5",
        "render_status",
        "quit"
    ) -join "`n"

    $out = $cmds | & "$root\target\debug\engine_host.exe" --render --dx12-validation --script 2>&1
    $exitCode = $LASTEXITCODE
    $out | ForEach-Object { Write-Host "  $_" }
    Assert-True ($exitCode -eq 0) "engine_host exited cleanly (code $exitCode)"

    $joined = ($out | Out-String)
    Assert-True ($joined -match '\[OK\] set_post_process exposure=1\.45 bloom=0\.55 vignette=0\.30 fog=0\.035') "Live HDR post-process update succeeded"
    Assert-True ($joined -match '\[OK\] resize 1600x900') "Viewport resize to 1600x900 succeeded"

    $renderLines = @($out | Where-Object { $_ -match '^\[RENDER_STATUS\]' })
    Assert-True ($renderLines.Count -ge 4) "Captured 4 [RENDER_STATUS] lines"
    Assert-True ($renderLines[0] -match 'size=1280x720.*exposure=1\.00 fog=0\.012.*hdr_post=on') "Initial 1280x720 multi-pass HDR pipeline active"
    Assert-True ($renderLines[1] -match 'exposure=1\.45 fog=0\.035.*hdr_post=on') "Updated HDR post-process parameters verified"
    Assert-True ($renderLines[2] -match 'size=1600x900.*exposure=1\.45 fog=0\.035.*hdr_post=on') "Offscreen HDR & Bloom mip targets resized cleanly to 1600x900"
    Assert-True (($renderLines[3] -match 'render_reloads=1') -and ($renderLines[3] -match 'size=1600x900') -and ($renderLines[3] -match 'exposure=1\.45 fog=0\.035.*hdr_post=on')) "HDR post-process survived live render hot-reload"
    Assert-True ($joined -match 'dx12_val_errs=0' -and $joined -match 'vram_creation_count=1') "DX12 validation errors = 0 and vram_creation_count = 1"

    Write-Host "`n[RESULT] Phase 5A Verification: ALL PASS" -ForegroundColor Green
}
finally {
    Pop-Location
}
