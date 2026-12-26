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

    Write-Host "`n=== 3. Unit tests: scene_bridge (PIE/Prefab/Hierarchy 4/4) + scene_io (5/5) ===" -ForegroundColor Cyan
    cargo test -p engine_host scene_bridge::tests -- --nocapture
    Assert-True ($LASTEXITCODE -eq 0) "engine_host scene_bridge tests passed"

    cargo test -p engine_host scene_io::tests -- --nocapture
    Assert-True ($LASTEXITCODE -eq 0) "engine_host scene_io tests passed"

    Write-Host "`n=== 4. SVH invariance check (engine_sdk.dll & engine_render_sdk.dll) ===" -ForegroundColor Cyan
    $sdkHashBefore = (Get-FileHash "$root\target\debug\engine_sdk.dll" -Algorithm SHA256).Hash
    $rsdkHashBefore = (Get-FileHash "$root\target\debug\engine_render_sdk.dll" -Algorithm SHA256).Hash
    cargo build -p plugin_render -p plugin_logic
    Assert-True ($LASTEXITCODE -eq 0) "plugin_render + plugin_logic single-package build succeeded"
    $sdkHashAfter = (Get-FileHash "$root\target\debug\engine_sdk.dll" -Algorithm SHA256).Hash
    $rsdkHashAfter = (Get-FileHash "$root\target\debug\engine_render_sdk.dll" -Algorithm SHA256).Hash
    Assert-True ($sdkHashBefore -eq $sdkHashAfter) "engine_sdk.dll SHA256 invariant ($($sdkHashAfter.Substring(0,12)))"
    Assert-True ($rsdkHashBefore -eq $rsdkHashAfter) "engine_render_sdk.dll SHA256 invariant ($($rsdkHashAfter.Substring(0,12)))"

    Write-Host "`n=== 5. Live DX12 Play-in-Editor (PIE) Snapshot/Restore + Prefab (.prefab.ron) ===" -ForegroundColor Cyan
    $sysroot = (rustc --print sysroot).Trim()
    $env:PATH = "$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$root\target\debug;$root\target\debug\deps;" + $env:PATH

    $prefabPath = "$root\target\phase4e_lamp_rig.prefab.ron"
    if (Test-Path $prefabPath) { Remove-Item $prefabPath -Force }

    $cmds = @(
        "tick 3",
        "status",
        "play_mode start",
        "spawn_entity TempPlayBox",
        "tick 3",
        "status",
        "play_mode stop",
        "tick 2",
        "status",
        "spawn_light RigLamp_01",
        "set_parent RigLamp_01 HeroCube_01",
        "pick_uv 0.5 0.5",
        "save_prefab $prefabPath",
        "instantiate_prefab $prefabPath 2.5 0.0 0.0",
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
    Assert-True ($joined -match '\[OK\] play_mode state=play') "PIE start captured snapshot cleanly"
    Assert-True ($joined -match '\[OK\] play_mode state=edit restored=8') "PIE stop restored exact 8 pre-play entities"
    Assert-True ($joined -match '\[OK\] save_prefab root=HeroCube_01 entities=2') "Prefab saved root + child (2 entities)"
    Assert-True ($joined -match '\[OK\] instantiate_prefab spawned=2') "Prefab instantiated 2 entities with remapped parenting"

    $statusLines = @($out | Where-Object { $_ -match '^\[STATUS\]' })
    Assert-True ($statusLines.Count -ge 4) "Captured 4 [STATUS] lines"
    Assert-True ($statusLines[0] -match 'featured_entities=8.*play_mode=edit') "Initial edit mode with 8 entities"
    Assert-True ($statusLines[1] -match 'featured_entities=9.*play_mode=play') "Runtime play mode spawned TempPlayBox (9 entities)"
    Assert-True ($statusLines[2] -match 'featured_entities=8.*play_mode=edit') "PIE stop removed TempPlayBox back to 8 entities"
    Assert-True ($statusLines[3] -match 'featured_entities=11.*parented_entities=2') "Prefab instantiation produced 11 entities with 2 parented links"

    Assert-True ($joined -match 'dx12_val_errs=0' -and $joined -match 'vram_creation_count=1') "DX12 validation errors = 0 and vram_creation_count = 1"
    Assert-True (Test-Path $prefabPath) "Prefab file exists at $prefabPath"
    Remove-Item $prefabPath -Force

    Write-Host "`n[RESULT] Phase 4E Verification: ALL PASS" -ForegroundColor Green
}
finally {
    Pop-Location
}
