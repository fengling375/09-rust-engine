#Requires -Version 7.0
# Audited from agent-cast DeepSeek Fast draft (`verify_phase3d_wave3.ps1`).
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
Push-Location $repoRoot
try {
    $env:CARGO_HOME = "D:\Projects\.rust\cargo"
    $env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
    $env:PATH = "D:\Projects\.rust\cargo\bin;$env:PATH"

    function Assert-True {
        param([bool]$Condition, [string]$Message)
        if (-not $Condition) { throw "ASSERTION FAILED: $Message" }
        Write-Host "  [OK] $Message"
    }

    function Invoke-CargoChecked {
        param([string[]]$CargoArgs)
        Write-Host ">> cargo $($CargoArgs -join ' ')"
        & cargo @CargoArgs
        if ($LASTEXITCODE -ne 0) { throw "cargo $($CargoArgs -join ' ') failed (exit $LASTEXITCODE)" }
    }

    Write-Host "`n=== Check 1: stale mesh cleanup, workspace build, gltf_loader ==="
    $staleMesh = Join-Path $repoRoot "assets\meshes\pbr_icosphere.glb"
    if (Test-Path -LiteralPath $staleMesh) {
        Remove-Item -LiteralPath $staleMesh -Force
        Write-Host "  removed stale $staleMesh"
    }
    Invoke-CargoChecked @("build", "--workspace")
    Invoke-CargoChecked @("test", "-p", "engine_host", "gltf_loader")

    Write-Host "`n=== Check 2: dumpbin export/import audit of plugin_spatial_audio.dll ==="
    $dumpbin = $null
    $onPath = Get-Command dumpbin.exe -ErrorAction SilentlyContinue
    if ($onPath) { $dumpbin = $onPath.Source }
    if (-not $dumpbin) {
        $known = "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC\14.44.35207\bin\Hostx64\x64\dumpbin.exe"
        if (Test-Path -LiteralPath $known) { $dumpbin = $known }
    }
    if (-not $dumpbin) {
        $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
        if (Test-Path -LiteralPath $vswhere) {
            $vsRoot = (& $vswhere -latest -products * -property installationPath).Trim()
            if ($vsRoot) {
                $found = Get-ChildItem -Path (Join-Path $vsRoot "VC\Tools\MSVC") -Directory -ErrorAction SilentlyContinue |
                    Sort-Object Name -Descending |
                    ForEach-Object { Join-Path $_.FullName "bin\Hostx64\x64\dumpbin.exe" } |
                    Where-Object { Test-Path -LiteralPath $_ } |
                    Select-Object -First 1
                if ($found) { $dumpbin = $found }
            }
        }
    }
    if (-not $dumpbin) { throw "dumpbin.exe not found" }

    $audioDll = Join-Path $repoRoot "target\debug\plugin_spatial_audio.dll"
    Assert-True (Test-Path -LiteralPath $audioDll) "plugin_spatial_audio.dll exists"
    $exports = (& $dumpbin /nologo /exports $audioDll 2>&1) | Out-String
    Assert-True ($exports -notmatch "__rust_alloc") "plugin_spatial_audio.dll /exports has 0 __rust_alloc"
    $dependents = (& $dumpbin /nologo /dependents $audioDll 2>&1) | Out-String
    Assert-True ($dependents -match "engine_sdk\.dll") "plugin_spatial_audio.dll imports engine_sdk.dll"
    Assert-True ($dependents -match "std-[0-9a-f]+\.dll") "plugin_spatial_audio.dll imports std-*.dll"

    Write-Host "`n=== Check 3: engine_sdk.dll / engine_render_sdk.dll hash stability ==="
    $sdkDll = Join-Path $repoRoot "target\debug\engine_sdk.dll"
    $renderSdkDll = Join-Path $repoRoot "target\debug\engine_render_sdk.dll"
    $hashBeforeSdk = (Get-FileHash -LiteralPath $sdkDll -Algorithm SHA256).Hash
    $hashBeforeRender = (Get-FileHash -LiteralPath $renderSdkDll -Algorithm SHA256).Hash
    foreach ($plugin in @("plugin_logic", "plugin_physics", "plugin_spatial_audio", "plugin_render")) {
        Invoke-CargoChecked @("build", "-p", $plugin)
    }
    $hashAfterSdk = (Get-FileHash -LiteralPath $sdkDll -Algorithm SHA256).Hash
    $hashAfterRender = (Get-FileHash -LiteralPath $renderSdkDll -Algorithm SHA256).Hash
    Assert-True ($hashAfterSdk -eq $hashBeforeSdk) "engine_sdk.dll hash unchanged after 4 plugin builds"
    Assert-True ($hashAfterRender -eq $hashBeforeRender) "engine_render_sdk.dll hash unchanged after 4 plugin builds"

    Write-Host "`n=== Check 4: engine_host runtime shadows + textures + spatial audio + WAV export ==="
    $sysroot = (& rustc --print sysroot).Trim()
    $rustLib = Join-Path $sysroot "lib\rustlib\x86_64-pc-windows-msvc\lib"
    $oldPath = $env:PATH
    $env:PATH = "$rustLib;$oldPath"

    $hostExe = Join-Path $repoRoot "target\debug\engine_host.exe"
    $wavPath = "D:\Projects\.tmp\wave3_spatial_test.wav"
    if (Test-Path -LiteralPath $wavPath) { Remove-Item -LiteralPath $wavPath -Force }

    $scriptText = @(
        "toggle_physics",
        "toggle_spatial_audio",
        "tick 120",
        "status",
        "render_status",
        "export_audio_wav $wavPath",
        "toggle_spatial_audio",
        "tick 15",
        "status",
        "quit"
    ) -join "`n"

    try {
        $output = ($scriptText | & $hostExe --render --dx12-validation --script 2>&1) | Out-String
        $exitCode = $LASTEXITCODE
    } finally {
        $env:PATH = $oldPath
    }
    Write-Host "--- engine_host output ---"
    Write-Host $output
    Write-Host "--- end output ---"
    Assert-True ($exitCode -eq 0) "engine_host exited 0 (got $exitCode)"

    $renderLine = ($output -split "`r?`n" | Where-Object { $_ -match "\[RENDER_STATUS\]" } | Select-Object -First 1)
    Assert-True ($null -ne $renderLine) "[RENDER_STATUS] line present"
    Assert-True ($renderLine -match "shadow_map=2048x2048") "[RENDER_STATUS] shadow_map=2048x2048"
    Assert-True ($renderLine -match "textures=2\b") "[RENDER_STATUS] textures=2"
    Assert-True ($renderLine -match "vram_creation_count=1\b") "[RENDER_STATUS] vram_creation_count=1"
    Assert-True ($renderLine -match "dx12_val_errs=0\b") "[RENDER_STATUS] dx12_val_errs=0"
    Assert-True ($renderLine -match "uploaded_meshes=1\b") "[RENDER_STATUS] uploaded_meshes=1"

    $statusLines = @($output -split "`r?`n" | Where-Object { $_ -match "\[STATUS\]" })
    Assert-True ($statusLines.Count -ge 2) "[STATUS] lines present ($($statusLines.Count))"
    $firstStatus = $statusLines[0]
    $secondStatus = $statusLines[1]
    Assert-True ($firstStatus -match "physics=plugin_physics") "first STATUS physics=plugin_physics"
    Assert-True ($firstStatus -match "spatial_audio=plugin_spatial_audio") "first STATUS spatial_audio=plugin_spatial_audio"
    $bounces = if ($firstStatus -match "phys_bounces=(\d+)") { [int]$Matches[1] } else { 0 }
    Assert-True ($bounces -ge 1) "first STATUS phys_bounces >= 1 (got $bounces)"
    $frames1 = if ($firstStatus -match "spatial_frames=(\d+)") { [int]$Matches[1] } else { 0 }
    Assert-True ($frames1 -ge 96000) "first STATUS spatial_frames >= 96000 (got $frames1)"

    Assert-True ($secondStatus -match "spatial_audio=NONE") "second STATUS spatial_audio=NONE"
    $frames2 = if ($secondStatus -match "spatial_frames=(\d+)") { [int]$Matches[1] } else { -1 }
    Assert-True ($frames2 -eq $frames1) "second STATUS spatial_frames frozen ($frames2 == $frames1)"

    Assert-True (Test-Path -LiteralPath $wavPath) "WAV file exists: $wavPath"
    $wavBytes = [System.IO.File]::ReadAllBytes($wavPath)
    Assert-True ($wavBytes.Length -gt 44) "WAV size > 44 bytes (got $($wavBytes.Length))"
    $riff = [System.Text.Encoding]::ASCII.GetString($wavBytes, 0, 4)
    $wave = [System.Text.Encoding]::ASCII.GetString($wavBytes, 8, 4)
    Assert-True ($riff -eq "RIFF" -and $wave -eq "WAVE") "WAV RIFF/WAVE header valid"
    $energy = 0.0
    for ($i = 44; $i + 1 -lt $wavBytes.Length; $i += 2) {
        $sample = [int16]([BitConverter]::ToInt16($wavBytes, $i))
        $energy += [double]$sample * [double]$sample
    }
    Assert-True ($energy -gt 0.0) "WAV PCM sample energy non-zero (energy=$energy)"
    Remove-Item -LiteralPath $wavPath -Force

    Write-Host "`n[PASS] Phase 3D Wave 3 verification complete."
    exit 0
} finally {
    Pop-Location
}
