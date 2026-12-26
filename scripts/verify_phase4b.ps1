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

Step "3. Unit tests: engine_host picking (4/4) + scene_io (4/4)"
& cargo test -p engine_host picking
if ($LASTEXITCODE -ne 0) { Fail "engine_host picking tests failed"; exit 1 }
Pass "engine_host picking tests passed"

& cargo test -p engine_host scene_io
if ($LASTEXITCODE -ne 0) { Fail "engine_host scene_io tests failed"; exit 1 }
Pass "engine_host scene_io tests passed"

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

Step "5. Live DX12 Ray-Picking + Reflected MaterialPbr + Dynamic GLB Instancing"
$sysroot = (& rustc --print sysroot).Trim()
$rustLibDir = Join-Path $sysroot "lib\rustlib\x86_64-pc-windows-msvc\lib"
$targetDebug = Join-Path $RepoRoot "target\debug"
$env:PATH = "$targetDebug;$targetDebug\deps;$rustLibDir;$env:PATH"

$tmpRon = Join-Path $env:TEMP "phase4b_scene_verify.ron"
if (Test-Path $tmpRon) { Remove-Item -Force $tmpRon }

$scriptInput = @"
tick 3
status
render_status
spawn_orb Orb_02
tick 3
set_material 0.15 0.90 0.70 0.80 0.18
render_status
duplicate_selected
tick 3
render_status
save_scene $tmpRon
pick_uv 0.5 0.5
status
pick_uv 0.02 0.02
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

if ($joined -match "\[OK\] set_material rgb=\(0\.15,0\.90,0\.70\) metallic=0\.80 roughness=0\.18") {
    Pass "Reflected MaterialPbr edit succeeded"
} else {
    Fail "Reflected MaterialPbr edit did not succeed"
}

if ($joined -match "\[OK\] pick_uv hit=HeroCube_01") {
    Pass "3D Ray-Picking center UV (0.5, 0.5) hit HeroCube_01"
} else {
    Fail "3D Ray-Picking center UV did not hit HeroCube_01"
}

if ($joined -match "\[OK\] pick_uv hit=NONE") {
    Pass "3D Ray-Picking sky corner UV (0.02, 0.02) missed cleanly (NONE)"
} else {
    Fail "3D Ray-Picking sky corner UV did not return NONE"
}

$renderLines = @($output | Where-Object { $_ -match "^\[RENDER_STATUS\]" })
if ($renderLines.Count -lt 4) {
    Fail "Expected >= 4 [RENDER_STATUS] lines, got $($renderLines.Count)"
} else {
    $dynGlb = @()
    foreach ($line in $renderLines) {
        if ($line -match "dynamic_glb_instances=(\d+)") {
            $dynGlb += [int]$Matches[1]
        }
    }
    if ($dynGlb.Count -ge 4 -and $dynGlb[0] -eq 0 -and $dynGlb[1] -eq 1 -and $dynGlb[2] -eq 2 -and $dynGlb[3] -eq 2) {
        Pass "Dynamic GLB instancing lifecycle verified: 0 -> spawn_orb 1 -> duplicate 2 -> reload 2"
    } else {
        Fail "Unexpected dynamic_glb_instances sequence: $($dynGlb -join ' -> ')"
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
    if ($ronContent -match "material:" -and $ronContent -match "mesh_asset:" -and $ronContent -match "Orb_02_Copy") {
        Pass "Scene .ron persisted MaterialPbr + mesh_asset + duplicated Orb_02_Copy ($((Get-Item $tmpRon).Length) bytes)"
    } else {
        Fail "Scene .ron missing expected MaterialPbr/mesh_asset/Orb_02_Copy fields"
    }
    Remove-Item -Force $tmpRon
} else {
    Fail "Scene .ron file was not written"
}

if ($failed) {
    Write-Host "`n[RESULT] Phase 4B Verification: FAILED" -ForegroundColor Red
    exit 1
} else {
    Write-Host "`n[RESULT] Phase 4B Verification: ALL PASS" -ForegroundColor Green
    exit 0
}
