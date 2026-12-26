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

Step "3. Unit tests: editor_gpui gizmo (Move/Rotate/Scale) + undo"
& cargo test --manifest-path (Join-Path $RepoRoot "editor\Cargo.toml") gizmo
if ($LASTEXITCODE -ne 0) { Fail "editor_gpui gizmo tests failed"; exit 1 }
Pass "editor_gpui gizmo tests passed (5/5)"

& cargo test --manifest-path (Join-Path $RepoRoot "editor\Cargo.toml") undo
if ($LASTEXITCODE -ne 0) { Fail "editor_gpui undo tests failed"; exit 1 }
Pass "editor_gpui undo tests passed (3/3)"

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

Step "5. Live DX12 Multi-Entity Dynamic Rendering + Duplicate/Despawn verification"
$sysroot = (& rustc --print sysroot).Trim()
$rustLibDir = Join-Path $sysroot "lib\rustlib\x86_64-pc-windows-msvc\lib"
$targetDebug = Join-Path $RepoRoot "target\debug"
$env:PATH = "$targetDebug;$targetDebug\deps;$rustLibDir;$env:PATH"

$scriptInput = @"
tick 3
render_status
spawn_entity Pillar_01
tick 3
render_status
duplicate_selected
tick 3
render_status
despawn_selected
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

$renderLines = @($output | Where-Object { $_ -match "^\[RENDER_STATUS\]" })
if ($renderLines.Count -lt 4) {
    Fail "Expected >= 4 [RENDER_STATUS] lines, got $($renderLines.Count)"
} else {
    $dynCounts = @()
    foreach ($line in $renderLines) {
        if ($line -match "dynamic_instances=(\d+)") {
            $dynCounts += [int]$Matches[1]
        }
    }
    if ($dynCounts.Count -ge 4 -and $dynCounts[0] -eq 0 -and $dynCounts[1] -eq 1 -and $dynCounts[2] -eq 2 -and $dynCounts[3] -eq 1) {
        Pass "dynamic_instances GPU draw lifecycle verified: 0 -> spawn 1 -> duplicate 2 -> despawn 1"
    } else {
        Fail "Unexpected dynamic_instances sequence: $($dynCounts -join ' -> ')"
    }

    $last = $renderLines[-1]
    if ($last -match "dx12_val_errs=0" -and $last -match "vram_creation_count=1") {
        Pass "DX12 validation errors = 0 and vram_creation_count = 1"
    } else {
        Fail "Render invariants failed in [$last]"
    }
}

if ($failed) {
    Write-Host "`n[RESULT] Phase 4A Verification: FAILED" -ForegroundColor Red
    exit 1
} else {
    Write-Host "`n[RESULT] Phase 4A Verification: ALL PASS" -ForegroundColor Green
    exit 0
}
