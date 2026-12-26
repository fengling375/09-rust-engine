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

Step "3. Unit tests: engine_host ktx2_loader + editor_gpui gizmo"
& cargo test -p engine_host ktx2_loader
if ($LASTEXITCODE -ne 0) { Fail "engine_host ktx2_loader tests failed"; exit 1 }
Pass "engine_host ktx2_loader tests passed"

& cargo test --manifest-path (Join-Path $RepoRoot "editor\Cargo.toml") gizmo
if ($LASTEXITCODE -ne 0) { Fail "editor_gpui gizmo tests failed"; exit 1 }
Pass "editor_gpui gizmo tests passed"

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

Step "5. Live DX12 render + KTX2 hot-swap + plugin_render hot-reload + 3D Gizmo validation"
$sysroot = (& rustc --print sysroot).Trim()
$rustLibDir = Join-Path $sysroot "lib\rustlib\x86_64-pc-windows-msvc\lib"
$targetDebug = Join-Path $RepoRoot "target\debug"
$env:PATH = "$targetDebug;$targetDebug\deps;$rustLibDir;$env:PATH"

$albedoKtx2 = Join-Path $RepoRoot "assets\wave4b_albedo.ktx2"
$mrKtx2     = Join-Path $RepoRoot "assets\wave4b_mr.ktx2"
Remove-Item -Force -ErrorAction SilentlyContinue $albedoKtx2, $mrKtx2

$scriptInput = @"
tick 5
render_status
load_pbr_ktx2 $albedoKtx2 $mrKtx2
tick 5
render_status
reload_render
tick 5
render_status
quit
"@

$hostExe = Join-Path $targetDebug "engine_host.exe"
$env:ENGINE_AUDIO_HEADLESS = "1"
$output = ($scriptInput | & $hostExe --render --dx12-validation --script 2>&1)
$exitCode = $LASTEXITCODE
$output | ForEach-Object { Write-Host "  $_" }

if ($exitCode -ne 0) {
    Fail "engine_host exited with code $exitCode"
} else {
    Pass "engine_host exited cleanly (code 0)"
}

$outText = ($output -join "`n")

if (Test-Path $albedoKtx2) { Pass "Generated $albedoKtx2" } else { Fail "Missing $albedoKtx2" }
if (Test-Path $mrKtx2)     { Pass "Generated $mrKtx2" }     else { Fail "Missing $mrKtx2" }

if ($outText -match "\[OK\] load_pbr_ktx2") {
    Pass "load_pbr_ktx2 succeeded"
} else {
    Fail "load_pbr_ktx2 did not report [OK]"
}

$renderLines = @($output | Where-Object { $_ -match "^\[RENDER_STATUS\]" })
if ($renderLines.Count -lt 3) {
    Fail "Expected >= 3 [RENDER_STATUS] lines, got $($renderLines.Count)"
} else {
    $before = $renderLines[0]
    $afterLoad = $renderLines[1]
    $afterReload = $renderLines[-1]

    if ($before -match "ktx2_textures=0" -and $afterLoad -match "ktx2_textures=2" -and $afterReload -match "ktx2_textures=2") {
        Pass "ktx2_textures transitioned 0 -> 2 and persisted across reload_render"
    } else {
        Fail "Unexpected ktx2_textures progression: before=[$before] afterLoad=[$afterLoad] afterReload=[$afterReload]"
    }

    if ($afterReload -match "vram_creation_count=1") {
        Pass "vram_creation_count=1 preserved across KTX2 swap and reload_render"
    } else {
        Fail "vram_creation_count != 1 in [$afterReload]"
    }

    if ($afterReload -match "dx12_val_errs=0") {
        Pass "dx12_val_errs=0 (zero DX12 validation errors with KTX2 + 3D Gizmo pass)"
    } else {
        Fail "DX12 validation errors detected in [$afterReload]"
    }

    if ($afterReload -match "render_reloads=1") {
        Pass "render_reloads=1 confirmed"
    } else {
        Fail "render_reloads != 1 in [$afterReload]"
    }
}

Remove-Item -Force -ErrorAction SilentlyContinue $albedoKtx2, $mrKtx2

if ($failed) {
    Write-Host "`n[RESULT] Phase 3E Wave 4B Verification: FAILED" -ForegroundColor Red
    exit 1
} else {
    Write-Host "`n[RESULT] Phase 3E Wave 4B Verification: ALL PASS" -ForegroundColor Green
    exit 0
}
