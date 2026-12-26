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

    Write-Host "`n=== 3. Unit tests: hierarchy parenting + scene_io + picking ===" -ForegroundColor Cyan
    cargo test -p engine_host scene_bridge::tests -- --nocapture
    Assert-True ($LASTEXITCODE -eq 0) "engine_host scene_bridge hierarchy tests passed"

    cargo test -p engine_host scene_io::tests -- --nocapture
    Assert-True ($LASTEXITCODE -eq 0) "engine_host scene_io tests passed"

    cargo test -p engine_host picking::tests -- --nocapture
    Assert-True ($LASTEXITCODE -eq 0) "engine_host picking tests passed"

    Write-Host "`n=== 4. SVH invariance check (engine_sdk.dll & engine_render_sdk.dll) ===" -ForegroundColor Cyan
    $sdkHashBefore = (Get-FileHash "$root\target\debug\engine_sdk.dll" -Algorithm SHA256).Hash
    $rsdkHashBefore = (Get-FileHash "$root\target\debug\engine_render_sdk.dll" -Algorithm SHA256).Hash
    cargo build -p plugin_render -p plugin_logic
    Assert-True ($LASTEXITCODE -eq 0) "plugin_render + plugin_logic single-package build succeeded"
    $sdkHashAfter = (Get-FileHash "$root\target\debug\engine_sdk.dll" -Algorithm SHA256).Hash
    $rsdkHashAfter = (Get-FileHash "$root\target\debug\engine_render_sdk.dll" -Algorithm SHA256).Hash
    Assert-True ($sdkHashBefore -eq $sdkHashAfter) "engine_sdk.dll SHA256 invariant ($($sdkHashAfter.Substring(0,12)))"
    Assert-True ($rsdkHashBefore -eq $rsdkHashAfter) "engine_render_sdk.dll SHA256 invariant ($($rsdkHashAfter.Substring(0,12)))"

    Write-Host "`n=== 5. Live DX12 Procedural Skybox + IBL + Hierarchy Parenting + Debug Overlay ===" -ForegroundColor Cyan
    $sysroot = (rustc --print sysroot).Trim()
    $env:PATH = "$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$root\target\debug;$root\target\debug\deps;" + $env:PATH

    $scenePath = "$root\target\phase4d_test_scene.ron"
    if (Test-Path $scenePath) { Remove-Item $scenePath -Force }

    $cmds = @(
        "tick 3",
        "status",
        "render_status",
        "spawn_light SkyLamp_01",
        "set_parent SkyLamp_01 HeroCube_01",
        "set_parent HeroCube_01 SkyLamp_01",
        "tick 3",
        "status",
        "render_status",
        "toggle_debug_overlay off",
        "tick 3",
        "render_status",
        "toggle_debug_overlay on",
        "save_scene $scenePath",
        "set_parent SkyLamp_01 NONE",
        "status",
        "load_scene $scenePath",
        "tick 3",
        "status",
        "render_status",
        "quit"
    ) -join "`n"

    $out = $cmds | & "$root\target\debug\engine_host.exe" --render --dx12-validation --script 2>&1
    $exitCode = $LASTEXITCODE
    $out | ForEach-Object { Write-Host "  $_" }
    Assert-True ($exitCode -eq 0) "engine_host exited cleanly (code $exitCode)"

    $joined = ($out | Out-String)
    Assert-True ($joined -match '\[OK\] set_parent child=SkyLamp_01 parent=HeroCube_01') "Hierarchy parenting SkyLamp_01 -> HeroCube_01 succeeded"
    Assert-True ($joined -match '\[ERR\] set_parent:.*cycle') "Circular parent cycle rejected safely"
    Assert-True ($joined -match '\[OK\] toggle_debug_overlay enabled=false') "Debug wireframe overlay toggled off cleanly"
    Assert-True ($joined -match '\[OK\] toggle_debug_overlay enabled=true') "Debug wireframe overlay toggled back on cleanly"

    $statusLines = @($out | Where-Object { $_ -match '^\[STATUS\]' })
    Assert-True ($statusLines.Count -ge 4) "Captured at least 4 [STATUS] lines"
    $parentCounts = @($statusLines | ForEach-Object {
        if ($_ -match 'parented_entities=(\d+)') { [int]$Matches[1] } else { -1 }
    })
    Assert-True ($parentCounts[0] -eq 0 -and $parentCounts[1] -eq 1 -and $parentCounts[2] -eq 0 -and $parentCounts[3] -eq 1) "Parenting lifecycle verified: 0 -> set_parent 1 -> unparent 0 -> reload 1 (got: $($parentCounts -join ' -> '))"

    $renderLines = @($out | Where-Object { $_ -match '^\[RENDER_STATUS\]' })
    Assert-True ($renderLines.Count -ge 4) "Captured at least 4 [RENDER_STATUS] lines"
    Assert-True (($renderLines[0] -match 'skybox=on') -and ($renderLines[0] -match 'debug_overlay=on')) "Initial skybox=on & debug_overlay=on verified"
    Assert-True ($renderLines[2] -match 'debug_overlay=off') "Runtime debug_overlay=off verified"
    Assert-True (($renderLines[3] -match 'debug_overlay=on') -and ($renderLines[3] -match 'point_lights=1')) "Restored debug_overlay=on & point_lights=1 verified"
    Assert-True ($joined -match 'dx12_val_errs=0' -and $joined -match 'vram_creation_count=1') "DX12 validation errors = 0 and vram_creation_count = 1"

    Assert-True (Test-Path $scenePath) "Saved scene .ron exists at $scenePath"
    $ronText = Get-Content $scenePath -Raw
    Assert-True (($ronText -match 'parent_name: Some\("HeroCube_01"\)') -and ($ronText -match 'SkyLamp_01')) "Scene .ron persisted ParentEntity (HeroCube_01) for SkyLamp_01 ($($ronText.Length) bytes)"
    Remove-Item $scenePath -Force

    Write-Host "`n[RESULT] Phase 4D Verification: ALL PASS" -ForegroundColor Green
}
finally {
    Pop-Location
}
