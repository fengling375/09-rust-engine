#Requires -Version 7.0
# Audited from agent-cast DeepSeek Fast draft (`verify_phase3e_wave4a.ps1`).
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

    Write-Host "`n=== Check 1: workspace build + rapier3d plugin_physics unit test ==="
    Invoke-CargoChecked @("build", "--workspace")
    Invoke-CargoChecked @("test", "-p", "plugin_physics")

    Write-Host "`n=== Check 2: dumpbin export/import audit of plugin_physics.dll & plugin_spatial_audio.dll ==="
    $dumpbin = $null
    $onPath = Get-Command dumpbin.exe -ErrorAction SilentlyContinue
    if ($onPath) { $dumpbin = $onPath.Source }
    if (-not $dumpbin) {
        $known = "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC\14.44.35207\bin\Hostx64\x64\dumpbin.exe"
        if (Test-Path -LiteralPath $known) { $dumpbin = $known }
    }
    if (-not $dumpbin) { throw "dumpbin.exe not found" }

    foreach ($dllName in @("plugin_physics.dll", "plugin_spatial_audio.dll")) {
        $dllPath = Join-Path $repoRoot "target\debug\$dllName"
        Assert-True (Test-Path -LiteralPath $dllPath) "$dllName exists"
        $exports = (& $dumpbin /nologo /exports $dllPath 2>&1) | Out-String
        Assert-True ($exports -notmatch "__rust_alloc") "$dllName /exports has 0 __rust_alloc"
        Assert-True ($exports -match "engine_plugin_entry") "$dllName exports engine_plugin_entry"
        $dependents = (& $dumpbin /nologo /dependents $dllPath 2>&1) | Out-String
        Assert-True ($dependents -match "engine_sdk\.dll") "$dllName imports engine_sdk.dll"
        Assert-True ($dependents -match "std-[0-9a-f]+\.dll") "$dllName imports std-*.dll"
    }

    Write-Host "`n=== Check 3: engine_sdk.dll / engine_render_sdk.dll hash stability across 4 plugins ==="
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

    Write-Host "`n=== Check 4: engine_host runtime rapier3d bounce + cpal spatial audio + clean detach ==="
    $sysroot = (& rustc --print sysroot).Trim()
    $rustLib = Join-Path $sysroot "lib\rustlib\x86_64-pc-windows-msvc\lib"
    $oldPath = $env:PATH
    $env:PATH = "$rustLib;$oldPath"

    $hostExe = Join-Path $repoRoot "target\debug\engine_host.exe"
    $wavPath = "D:\Projects\.tmp\wave4a_spatial_test.wav"
    if (Test-Path -LiteralPath $wavPath) { Remove-Item -LiteralPath $wavPath -Force }

    $scriptText = @(
        "toggle_physics",
        "toggle_spatial_audio",
        "tick 120",
        "status",
        "export_audio_wav $wavPath",
        "toggle_physics",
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
    Assert-True ($output -match "rapier3d") "plugin_physics loaded rapier3d"
    Assert-True ($output -match "cpal output") "plugin_spatial_audio loaded cpal output"

    $statusLines = @($output -split "`r?`n" | Where-Object { $_ -match "\[STATUS\]" })
    Assert-True ($statusLines.Count -ge 2) "[STATUS] lines present ($($statusLines.Count))"
    $s1 = $statusLines[0]
    $s2 = $statusLines[1]
    Assert-True ($s1 -match "physics=plugin_physics") "first STATUS physics=plugin_physics"
    Assert-True ($s1 -match "spatial_audio=plugin_spatial_audio") "first STATUS spatial_audio=plugin_spatial_audio"
    Assert-True ($s1 -match "spatial_dev=(on|off)") "first STATUS has spatial_dev=(on|off)"

    $bounces1 = if ($s1 -match "phys_bounces=(\d+)") { [int]$Matches[1] } else { 0 }
    $steps1 = if ($s1 -match "phys_steps=(\d+)") { [int]$Matches[1] } else { 0 }
    $frames1 = if ($s1 -match "spatial_frames=(\d+)") { [int]$Matches[1] } else { 0 }
    Assert-True ($bounces1 -ge 1) "first STATUS phys_bounces >= 1 (got $bounces1)"
    Assert-True ($steps1 -ge 120) "first STATUS phys_steps >= 120 (got $steps1)"
    Assert-True ($frames1 -ge 96000) "first STATUS spatial_frames >= 96000 (got $frames1)"

    Assert-True ($s2 -match "physics=NONE") "second STATUS physics=NONE"
    Assert-True ($s2 -match "spatial_audio=NONE") "second STATUS spatial_audio=NONE"
    $bounces2 = if ($s2 -match "phys_bounces=(\d+)") { [int]$Matches[1] } else { -1 }
    $steps2 = if ($s2 -match "phys_steps=(\d+)") { [int]$Matches[1] } else { -1 }
    $frames2 = if ($s2 -match "spatial_frames=(\d+)") { [int]$Matches[1] } else { -1 }
    Assert-True ($bounces2 -eq $bounces1) "phys_bounces frozen after detach ($bounces2 == $bounces1)"
    Assert-True ($steps2 -eq $steps1) "phys_steps frozen after detach ($steps2 == $steps1)"
    Assert-True ($frames2 -eq $frames1) "spatial_frames frozen after detach ($frames2 == $frames1)"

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

    Write-Host "`n[PASS] Phase 3E Wave 4A verification complete."
    exit 0
} finally {
    Pop-Location
}
