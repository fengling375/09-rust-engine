#Requires -Version 7.0
# Audited from agent-cast DeepSeek Fast draft (`verify_phase3c_wave2.ps1`).
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    $env:CARGO_HOME = "D:\Projects\.rust\cargo"
    $env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
    $env:PATH = "D:\Projects\.rust\cargo\bin;$env:PATH"

    function Fail([string]$msg) { throw "[FAIL] $msg" }

    # --- Check 1: workspace build + gltf_loader unit tests ---
    Write-Host "[CHECK 1] cargo build --workspace"
    cargo build --workspace
    if ($LASTEXITCODE -ne 0) { Fail "cargo build --workspace exited $LASTEXITCODE" }
    Write-Host "[CHECK 1] cargo test -p engine_host gltf_loader"
    cargo test -p engine_host gltf_loader
    if ($LASTEXITCODE -ne 0) { Fail "cargo test -p engine_host gltf_loader exited $LASTEXITCODE" }

    # --- Check 2: dumpbin checks on plugin_physics.dll ---
    Write-Host "[CHECK 2] locate dumpbin.exe"
    $dumpbin = $null
    $onPath = Get-Command dumpbin.exe -ErrorAction SilentlyContinue
    if ($onPath) {
        $dumpbin = $onPath.Source
    }
    if (-not $dumpbin) {
        $known = "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC\14.44.35207\bin\Hostx64\x64\dumpbin.exe"
        if (Test-Path -LiteralPath $known) { $dumpbin = $known }
    }
    if (-not $dumpbin) {
        $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
        if (Test-Path -LiteralPath $vswhere) {
            $vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
            if ($vsPath) {
                $cand = Get-ChildItem -Path (Join-Path $vsPath "VC\Tools\MSVC") -Filter dumpbin.exe -Recurse -ErrorAction SilentlyContinue |
                    Where-Object { $_.FullName -match 'Hostx64\\x64\\dumpbin\.exe$' } |
                    Sort-Object FullName -Descending | Select-Object -First 1
                if ($cand) { $dumpbin = $cand.FullName }
            }
        }
    }
    if (-not $dumpbin) { Fail "dumpbin.exe not found" }
    Write-Host "  dumpbin: $dumpbin"

    $physicsDll = Join-Path $repoRoot "target\debug\plugin_physics.dll"
    if (-not (Test-Path -LiteralPath $physicsDll)) { Fail "missing $physicsDll" }

    $exports = & $dumpbin /exports $physicsDll
    if ($LASTEXITCODE -ne 0) { Fail "dumpbin /exports failed" }
    $rustAllocExports = @($exports | Select-String -Pattern '__rust_alloc' -SimpleMatch)
    if ($rustAllocExports.Count -ne 0) {
        Fail "plugin_physics.dll exports __rust_alloc ($($rustAllocExports.Count) match(es))"
    }

    $dependents = & $dumpbin /dependents $physicsDll
    if ($LASTEXITCODE -ne 0) { Fail "dumpbin /dependents failed" }
    $depText = ($dependents -join "`n")
    if ($depText -notmatch '(?im)^\s*engine_sdk\.dll\s*$') { Fail "plugin_physics.dll does not import engine_sdk.dll" }
    if ($depText -notmatch '(?im)^\s*std-[^\s]+\.dll\s*$') { Fail "plugin_physics.dll does not import std-*.dll" }
    Write-Host "[PASS] plugin_physics.dll: 0 __rust_alloc exports, imports engine_sdk.dll + std-*.dll"

    # --- Check 3: engine_sdk / engine_render_sdk hashes unchanged after plugin builds ---
    Write-Host "[CHECK 3] SDK DLL hash stability"
    $sdkDll = Join-Path $repoRoot "target\debug\engine_sdk.dll"
    $renderSdkDll = Join-Path $repoRoot "target\debug\engine_render_sdk.dll"
    foreach ($p in @($sdkDll, $renderSdkDll)) {
        if (-not (Test-Path -LiteralPath $p)) { Fail "missing $p" }
    }
    $h1 = (Get-FileHash -Algorithm SHA256 $sdkDll).Hash
    $h2 = (Get-FileHash -Algorithm SHA256 $renderSdkDll).Hash

    cargo build -p plugin_logic
    if ($LASTEXITCODE -ne 0) { Fail "cargo build -p plugin_logic exited $LASTEXITCODE" }
    cargo build -p plugin_physics
    if ($LASTEXITCODE -ne 0) { Fail "cargo build -p plugin_physics exited $LASTEXITCODE" }

    $h1b = (Get-FileHash -Algorithm SHA256 $sdkDll).Hash
    $h2b = (Get-FileHash -Algorithm SHA256 $renderSdkDll).Hash
    if ($h1 -ne $h1b) { Fail "engine_sdk.dll hash changed: $h1 -> $h1b" }
    if ($h2 -ne $h2b) { Fail "engine_render_sdk.dll hash changed: $h2 -> $h2b" }
    Write-Host "[PASS] engine_sdk.dll and engine_render_sdk.dll hashes unchanged"

    # --- Check 4: engine_host scripted run (DX12 + glTF + hot-pluggable physics) ---
    Write-Host "[CHECK 4] engine_host scripted run"
    $hostExe = Join-Path $repoRoot "target\debug\engine_host.exe"
    if (-not (Test-Path -LiteralPath $hostExe)) { Fail "missing $hostExe" }

    $sysroot = (& rustc --print sysroot).Trim()
    $sysrootLib = Join-Path $sysroot "lib\rustlib\x86_64-pc-windows-msvc\lib"
    $oldPath = $env:PATH
    $env:PATH = "$sysrootLib;$oldPath"
    $script = @(
        "render_status",
        "toggle_audio",
        "toggle_physics",
        "tick 120",
        "status",
        "toggle_physics",
        "tick 15",
        "status",
        "load_glb assets/meshes/pbr_icosphere.glb",
        "render_status",
        "quit"
    ) -join "`n"
    try {
        $output = $script | & $hostExe --render --dx12-validation --script 2>&1 | ForEach-Object { "$_" }
    } finally {
        $env:PATH = $oldPath
    }
    $hostExit = $LASTEXITCODE
    $output | ForEach-Object { Write-Host "  | $_" }
    if ($hostExit -ne 0) { Fail "engine_host exited $hostExit" }

    $glbPath = Join-Path $repoRoot "assets\meshes\pbr_icosphere.glb"
    if (-not (Test-Path -LiteralPath $glbPath)) { Fail "missing generated GLB fixture: $glbPath" }

    function Get-Kv([string]$line) {
        $kv = @{}
        foreach ($m in [regex]::Matches($line, '(\w+)=(\S+)')) {
            $kv[$m.Groups[1].Value] = $m.Groups[2].Value
        }
        return $kv
    }

    $renderLines = @($output | Where-Object { $_ -match '\[RENDER_STATUS\]' })
    $statusLines = @($output | Where-Object { $_ -match '\[STATUS\]' })
    if ($renderLines.Count -lt 2) { Fail "expected >= 2 [RENDER_STATUS] lines, got $($renderLines.Count)" }
    if ($statusLines.Count -lt 2) { Fail "expected >= 2 [STATUS] lines, got $($statusLines.Count)" }

    $r1 = Get-Kv $renderLines[0]
    foreach ($k in @("uploaded_meshes", "vram_creation_count", "dx12_val_errs")) {
        if (-not $r1.ContainsKey($k)) { Fail "first [RENDER_STATUS] missing $k" }
    }
    if ($r1["uploaded_meshes"] -ne "1") { Fail "first [RENDER_STATUS] uploaded_meshes=$($r1['uploaded_meshes']) != 1" }
    if ($r1["vram_creation_count"] -ne "1") { Fail "first [RENDER_STATUS] vram_creation_count=$($r1['vram_creation_count']) != 1" }
    if ($r1["dx12_val_errs"] -ne "0") { Fail "first [RENDER_STATUS] dx12_val_errs=$($r1['dx12_val_errs']) != 0" }

    $s1 = Get-Kv $statusLines[0]
    foreach ($k in @("physics", "phys_steps", "phys_bounces", "audio_played")) {
        if (-not $s1.ContainsKey($k)) { Fail "first [STATUS] missing $k" }
    }
    if ($s1["physics"] -ne "plugin_physics") { Fail "first [STATUS] physics=$($s1['physics']) != plugin_physics" }
    if ([int64]$s1["phys_steps"] -lt 120) { Fail "first [STATUS] phys_steps=$($s1['phys_steps']) < 120" }
    if ([int64]$s1["phys_bounces"] -lt 1) { Fail "first [STATUS] phys_bounces=$($s1['phys_bounces']) < 1" }
    if ([int64]$s1["audio_played"] -lt 1) { Fail "first [STATUS] audio_played=$($s1['audio_played']) < 1" }

    $s2 = Get-Kv $statusLines[1]
    if (-not $s2.ContainsKey("physics")) { Fail "second [STATUS] missing physics" }
    if (-not $s2.ContainsKey("phys_steps")) { Fail "second [STATUS] missing phys_steps" }
    if ($s2["physics"] -ne "NONE") { Fail "second [STATUS] physics=$($s2['physics']) != NONE" }
    if ([int64]$s2["phys_steps"] -ne [int64]$s1["phys_steps"]) {
        Fail "second [STATUS] phys_steps=$($s2['phys_steps']) != first ($($s1['phys_steps']))"
    }

    $r2 = Get-Kv $renderLines[1]
    foreach ($k in @("uploaded_meshes", "vram_creation_count", "dx12_val_errs")) {
        if (-not $r2.ContainsKey($k)) { Fail "second [RENDER_STATUS] missing $k" }
    }
    if ($r2["uploaded_meshes"] -ne "2") { Fail "second [RENDER_STATUS] uploaded_meshes=$($r2['uploaded_meshes']) != 2" }
    if ($r2["vram_creation_count"] -ne "1") { Fail "second [RENDER_STATUS] vram_creation_count=$($r2['vram_creation_count']) != 1" }
    if ($r2["dx12_val_errs"] -ne "0") { Fail "second [RENDER_STATUS] dx12_val_errs=$($r2['dx12_val_errs']) != 0" }

    Write-Host "[PASS] engine_host: physics attaches/detaches cleanly, bounces play audio, GLB uploads with vram_creation_count=1"
    Write-Host "[PASS] verify_phase3c_wave2: all checks passed"
    exit 0
} finally {
    Pop-Location
}
