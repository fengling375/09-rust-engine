$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $RepoRoot

$env:CARGO_HOME  = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH        = "D:\Projects\.rust\cargo\bin;$env:PATH"

$failed = $false
function Pass($msg) { Write-Host "[PASS] $msg" -ForegroundColor Green }
function Fail($msg) { Write-Host "[FAIL] $msg" -ForegroundColor Red; $script:failed = $true }
function Step($msg) { Write-Host "`n=== $msg ===" -ForegroundColor Cyan }

Step "1. Build workspace (engine_host + plugins)"
& cargo build --workspace
if ($LASTEXITCODE -ne 0) { Fail "cargo build --workspace failed"; exit 1 }
Pass "cargo build --workspace succeeded"

Step "2. Build standalone editor_gpui"
& cargo build --manifest-path (Join-Path $RepoRoot "editor\Cargo.toml")
if ($LASTEXITCODE -ne 0) { Fail "cargo build editor_gpui failed"; exit 1 }
Pass "cargo build editor_gpui succeeded"

Step "3. Unit tests: editor_gpui assets_panel (2/2) + engine_host scene_io (4/4) & picking (4/4)"
& cargo test --manifest-path (Join-Path $RepoRoot "editor\Cargo.toml") assets_panel
if ($LASTEXITCODE -ne 0) { Fail "editor_gpui assets_panel tests failed"; exit 1 }
Pass "editor_gpui assets_panel tests passed"

& cargo test -p engine_host scene_io
if ($LASTEXITCODE -ne 0) { Fail "engine_host scene_io tests failed"; exit 1 }
Pass "engine_host scene_io tests passed"

& cargo test -p engine_host picking
if ($LASTEXITCODE -ne 0) { Fail "engine_host picking tests failed"; exit 1 }
Pass "engine_host picking tests passed"

Step "4. SVH invariance check (engine_sdk.dll & engine_render_sdk.dll)"
$sdkDll = Join-Path $RepoRoot "target\debug\deps\engine_sdk.dll"
$renderSdkDll = Join-Path $RepoRoot "target\debug\deps\engine_render_sdk.dll"
if (-not (Test-Path $sdkDll)) { $sdkDll = Join-Path $RepoRoot "target\debug\engine_sdk.dll" }
if (-not (Test-Path $renderSdkDll)) { $renderSdkDll = Join-Path $RepoRoot "target\debug\engine_render_sdk.dll" }

$sdkHash1 = (Get-FileHash -Algorithm SHA256 $sdkDll).Hash
$renderHash1 = (Get-FileHash -Algorithm SHA256 $renderSdkDll).Hash

& cargo build -p plugin_render
if ($LASTEXITCODE -ne 0) { Fail "cargo build -p plugin_render failed"; exit 1 }

$sdkHash2 = (Get-FileHash -Algorithm SHA256 $sdkDll).Hash
$renderHash2 = (Get-FileHash -Algorithm SHA256 $renderSdkDll).Hash

if ($sdkHash1 -eq $sdkHash2) {
    Pass "engine_sdk.dll SHA256 invariant ($($sdkHash1.Substring(0,12)))"
} else {
    Fail "engine_sdk.dll SHA256 changed: $sdkHash1 vs $sdkHash2"
}
if ($renderHash1 -eq $renderHash2) {
    Pass "engine_render_sdk.dll SHA256 invariant ($($renderHash1.Substring(0,12)))"
} else {
    Fail "engine_render_sdk.dll SHA256 changed: $renderHash1 vs $renderHash2"
}

Step "5. Live DX12 Multi-Light PBR (PointLight3D) + Camera Orbit/Pan/Zoom + Scene Persistence"
$sysroot = (& rustc --print sysroot).Trim()
$rustLibDir = Join-Path $sysroot "lib\rustlib\x86_64-pc-windows-msvc\lib"
$targetDebug = Join-Path $RepoRoot "target\debug"
$env:PATH = "$targetDebug;$targetDebug\deps;$rustLibDir;$env:PATH"

$tmpRon = Join-Path $env:TEMP "phase4c_scene_verify.ron"
if (Test-Path $tmpRon) { Remove-Item -Force $tmpRon }

$scriptInput = @"
tick 3
render_status
spawn_light WarmLamp_01
tick 3
set_point_light 1.0 0.72 0.35 12.0 10.0
render_status
duplicate_selected
tick 3
render_status
camera_control 0.35 -0.10 0.40 0.20 0.50
tick 3
save_scene $tmpRon
load_scene $tmpRon
tick 3
render_status
quit
"@

$hostExe = Join-Path $targetDebug "engine_host.exe"
$env:ENGINE_AUDIO_HEADLESS = "1"
$output = ($scriptInput | & $hostExe --render --dx12-validation --script 2>&1)
$exitCode = $LASTEXITCODE
$output | ForEach-Object { Write-Host "  $_" }

if ($exitCode -ne 0) { Fail "engine_host exited with code $exitCode" } else { Pass "engine_host exited cleanly (code 0)" }

$joined = ($output -join "`n")

if ($joined -match "\[OK\] set_point_light rgb=\(1\.00,0\.72,0\.35\) intensity=12\.00 range=10\.00") {
    Pass "Reflected PointLight3D edit succeeded"
} else {
    Fail "Reflected PointLight3D edit did not succeed"
}

if ($joined -match "\[OK\] camera_control pos=\(") {
    Pass "Camera Orbit/Pan/Zoom control executed cleanly"
} else {
    Fail "Camera Orbit/Pan/Zoom control failed"
}

$renderLines = @($output | Where-Object { $_ -match "^\[RENDER_STATUS\]" })
if ($renderLines.Count -lt 4) {
    Fail "Expected >= 4 [RENDER_STATUS] lines, got $($renderLines.Count)"
} else {
    $plCounts = @()
    foreach ($line in $renderLines) {
        if ($line -match "point_lights=(\d+)") {
            $plCounts += [int]$Matches[1]
        }
    }
    if ($plCounts.Count -ge 4 -and $plCounts[0] -eq 0 -and $plCounts[1] -eq 1 -and $plCounts[2] -eq 2 -and $plCounts[3] -eq 2) {
        Pass "Dynamic PointLight3D GPU lifecycle verified: 0 -> spawn_light 1 -> duplicate 2 -> reload 2"
    } else {
        Fail "Unexpected point_lights sequence: $($plCounts -join ' -> ')"
    }

    $last = $renderLines[-1]
    if ($last -match "dx12_val_errs=0" -and $last -match "vram_creation_count=1") {
        Pass "DX12 validation errors = 0 and vram_creation_count = 1"
    } else {
        Fail "Render invariants failed in [$last]"
    }
}

if (Test-Path $tmpRon) {
    $ronContent = Get-Content -Raw $tmpRon
    if ($ronContent -match "point_light:" -and $ronContent -match "WarmLamp_01_Copy") {
        Pass "Scene .ron persisted PointLight3D + WarmLamp_01_Copy ($((Get-Item $tmpRon).Length) bytes)"
    } else {
        Fail "Scene .ron missing expected point_light / WarmLamp_01_Copy fields"
    }
    Remove-Item -Force $tmpRon
} else {
    Fail "Scene .ron file was not written"
}

if ($failed) {
    Write-Host "`n[RESULT] Phase 4C Verification: FAILED" -ForegroundColor Red
    exit 1
} else {
    Write-Host "`n[RESULT] Phase 4C Verification: ALL PASS" -ForegroundColor Green
    exit 0
}
