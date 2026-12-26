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

    Write-Host "`n=== 3. Unit tests: plugin_render 3-mip Bloom + scene_bridge dynamic components ===" -ForegroundColor Cyan
    cargo test -p plugin_render -- --nocapture
    Assert-True ($LASTEXITCODE -eq 0) "plugin_render multi-mip Bloom pyramid unit tests passed"

    cargo test -p engine_host scene_bridge::tests -- --nocapture
    Assert-True ($LASTEXITCODE -eq 0) "engine_host scene_bridge tests (incl. add/remove components) passed"

    Write-Host "`n=== 4. SVH invariance check (engine_sdk.dll & engine_render_sdk.dll) ===" -ForegroundColor Cyan
    $sdkHashBefore = (Get-FileHash "$root\target\debug\engine_sdk.dll" -Algorithm SHA256).Hash
    $rsdkHashBefore = (Get-FileHash "$root\target\debug\engine_render_sdk.dll" -Algorithm SHA256).Hash
    cargo build -p plugin_render -p plugin_logic
    Assert-True ($LASTEXITCODE -eq 0) "plugin_render + plugin_logic single-package build succeeded"
    $sdkHashAfter = (Get-FileHash "$root\target\debug\engine_sdk.dll" -Algorithm SHA256).Hash
    $rsdkHashAfter = (Get-FileHash "$root\target\debug\engine_render_sdk.dll" -Algorithm SHA256).Hash
    Assert-True ($sdkHashBefore -eq $sdkHashAfter) "engine_sdk.dll SHA256 invariant ($($sdkHashAfter.Substring(0,12)))"
    Assert-True ($rsdkHashBefore -eq $rsdkHashAfter) "engine_render_sdk.dll SHA256 invariant ($($rsdkHashAfter.Substring(0,12)))"

    Write-Host "`n=== 5. Live DX12 3-Level Bloom Pyramid + FXAA Toggle + Runtime Add/Remove Component + Resize + Hot-Reload ===" -ForegroundColor Cyan
    $sysroot = (rustc --print sysroot).Trim()
    $env:PATH = "$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$root\target\debug;$root\target\debug\deps;" + $env:PATH

    $cmds = @(
        "tick 5",
        "render_status",
        "set_fxaa off",
        "add_component HeroCube_01 PointLight3D",
        "tick 5",
        "render_status",
        "set_fxaa on",
        "remove_component HeroCube_01 PointLight3D",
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
    Assert-True ($joined -match '\[OK\] set_fxaa enabled=off') "FXAA disabled cleanly"
    Assert-True ($joined -match '\[OK\] add_component entity=HeroCube_01 kind=PointLight3D') "Runtime AddComponent PointLight3D succeeded"
    Assert-True ($joined -match '\[OK\] set_fxaa enabled=on') "FXAA re-enabled cleanly"
    Assert-True ($joined -match '\[OK\] remove_component entity=HeroCube_01 kind=PointLight3D') "Runtime RemoveComponent PointLight3D succeeded"

    $renderLines = @($out | Where-Object { $_ -match '^\[RENDER_STATUS\]' })
    Assert-True ($renderLines.Count -ge 4) "Captured 4 [RENDER_STATUS] lines"
    Assert-True ($renderLines[0] -match 'point_lights=0.*hdr_post=on fxaa=on bloom_mips=3') "Initial 3-level Bloom pyramid + FXAA=on verified"
    Assert-True ($renderLines[1] -match 'point_lights=1.*hdr_post=on fxaa=off bloom_mips=3') "FXAA=off + dynamic PointLight3D (+1) verified"
    Assert-True ($renderLines[2] -match 'size=1600x900.*point_lights=0.*hdr_post=on fxaa=on bloom_mips=3') "Resize 1600x900 + RemoveComponent (point_lights=0) + FXAA=on verified"
    Assert-True (($renderLines[3] -match 'render_reloads=1') -and ($renderLines[3] -match 'size=1600x900') -and ($renderLines[3] -match 'hdr_post=on fxaa=on bloom_mips=3')) "3-level Bloom + FXAA survived live render hot-reload"
    Assert-True ($joined -match 'dx12_val_errs=0' -and $joined -match 'vram_creation_count=1') "DX12 validation errors = 0 and vram_creation_count = 1"

    Write-Host "`n[RESULT] Phase 5B Verification: ALL PASS" -ForegroundColor Green
}
finally {
    Pop-Location
}
