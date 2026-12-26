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

Step "3. Unit tests: engine_host scene_io + editor_gpui undo"
& cargo test -p engine_host scene_io
if ($LASTEXITCODE -ne 0) { Fail "engine_host scene_io tests failed"; exit 1 }
Pass "engine_host scene_io tests passed"

& cargo test --manifest-path (Join-Path $RepoRoot "editor\Cargo.toml") undo
if ($LASTEXITCODE -ne 0) { Fail "editor_gpui undo tests failed"; exit 1 }
Pass "editor_gpui undo tests passed"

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

Step "5. Live DX12 Scene Save/Load (.ron) + Runtime Spawn/Despawn verification"
$sysroot = (& rustc --print sysroot).Trim()
$rustLibDir = Join-Path $sysroot "lib\rustlib\x86_64-pc-windows-msvc\lib"
$targetDebug = Join-Path $RepoRoot "target\debug"
$env:PATH = "$targetDebug;$targetDebug\deps;$rustLibDir;$env:PATH"

$sceneRon = Join-Path $RepoRoot "assets\phase3f_verify_scene.ron"
Remove-Item -Force -ErrorAction SilentlyContinue $sceneRon

$scriptInput = @"
tick 3
status
spawn_entity Crate_Phase3F
tick 2
status
save_scene $sceneRon
despawn_selected
tick 2
status
load_scene $sceneRon
tick 2
status
render_status
quit
"@

$hostExe = Join-Path $targetDebug "engine_host.exe"
$env:ENGINE_AUDIO_HEADLESS = "1"
$output = ($scriptInput | & $hostExe --render --dx12-validation --script 2>&1)
$exitCode = $LASTEXITCODE
$output | ForEach-Object { Write-Host "  $_" }

if ($exitCode -ne 0) { Fail "engine_host exited with code $exitCode" } else { Pass "engine_host exited cleanly (code 0)" }

$outText = ($output -join "`n")

if (Test-Path $sceneRon) {
    $ronBody = Get-Content -Raw $sceneRon
    if ($ronBody -match "HeroCube_01" -and $ronBody -match "Crate_Phase3F") {
        Pass "Saved RON scene contains HeroCube_01 and spawned Crate_Phase3F"
    } else {
        Fail "Saved RON scene missing expected entities"
    }
} else {
    Fail "Missing saved scene file: $sceneRon"
}

$statusLines = @($output | Where-Object { $_ -match "^\[STATUS\]" })
if ($statusLines.Count -lt 4) {
    Fail "Expected >= 4 [STATUS] lines, got $($statusLines.Count)"
} else {
    $counts = @()
    foreach ($line in $statusLines) {
        if ($line -match "featured_entities=(\d+)") {
            $counts += [int]$Matches[1]
        }
    }
    if ($counts.Count -ge 4 -and $counts[1] -eq ($counts[0] + 1) -and $counts[2] -eq $counts[0] -and $counts[3] -eq ($counts[0] + 1)) {
        Pass "featured_entities lifecycle verified: $($counts[0]) -> spawn $($counts[1]) -> despawn $($counts[2]) -> load_scene $($counts[3])"
    } else {
        Fail "Unexpected featured_entities sequence: $($counts -join ' -> ')"
    }
}

$renderLines = @($output | Where-Object { $_ -match "^\[RENDER_STATUS\]" })
if ($renderLines.Count -ge 1 -and $renderLines[-1] -match "dx12_val_errs=0" -and $renderLines[-1] -match "vram_creation_count=1") {
    Pass "DX12 validation errors = 0 and vram_creation_count = 1"
} else {
    Fail "Render status check failed: $($renderLines[-1])"
}

Remove-Item -Force -ErrorAction SilentlyContinue $sceneRon

if ($failed) {
    Write-Host "`n[RESULT] Phase 3F Verification: FAILED" -ForegroundColor Red
    exit 1
} else {
    Write-Host "`n[RESULT] Phase 3F Verification: ALL PASS" -ForegroundColor Green
    exit 0
}
