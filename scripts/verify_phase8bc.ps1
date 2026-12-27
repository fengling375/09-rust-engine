# Phase 8B (Multi-Selection, Pivot & Layout Persistence) + Phase 8C (External WAV + 5-Bus Audio Mixer) E2E Verification
$ErrorActionPreference = "Stop"

$env:CARGO_HOME  = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH        = "D:\Projects\.rust\cargo\bin;$env:PATH"

$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

Write-Host "[1/4] Workspace (incl. plugin_spatial_audio 8 tests) & Editor (incl. workspace_state 9 + undo 4) unit tests..." -ForegroundColor Cyan
$wsOut = cargo test --workspace 2>&1
$wsOut | Write-Host
if ($LASTEXITCODE -ne 0) { throw "workspace cargo test failed" }
if (($wsOut | Out-String) -match "warning:") { throw "workspace test produced compiler warnings" }

$edOut = cargo test --manifest-path editor/Cargo.toml 2>&1
$edOut | Write-Host
if ($LASTEXITCODE -ne 0) { throw "editor cargo test failed" }
if (($edOut | Out-String) -match "warning:") { throw "editor test produced compiler warnings" }

Write-Host "[2/4] Verify SDK DLL SVH invariance..." -ForegroundColor Cyan
cargo build --workspace
if ($LASTEXITCODE -ne 0) { throw "workspace build failed" }
$sdkBefore  = (Get-FileHash target\debug\engine_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
$rsdkBefore = (Get-FileHash target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
cargo build -p plugin_spatial_audio
if ($LASTEXITCODE -ne 0) { throw "plugin_spatial_audio build failed" }
$sdkAfter  = (Get-FileHash target\debug\engine_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
$rsdkAfter = (Get-FileHash target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
if ($sdkBefore -ne $sdkAfter -or $rsdkBefore -ne $rsdkAfter) {
    throw "SDK SVH DRIFT: sdk $sdkBefore->$sdkAfter rsdk $rsdkBefore->$rsdkAfter"
}
Write-Host "    OK: engine_sdk.dll ($sdkAfter) & engine_render_sdk.dll ($rsdkAfter) SVH invariant." -ForegroundColor Green

Write-Host "[3/4] Live Phase 8C WAV external asset load + 5-bus Gain/Mute/Solo + clean plugin unload..." -ForegroundColor Cyan
$sysroot = (rustc --print sysroot).Trim()
$runPath = "$repo\target\debug;$repo\target\debug\deps;$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$env:PATH"
$tmpDir = "D:\Projects\.tmp\phase8bc_audio_e2e"
if (Test-Path $tmpDir) { Remove-Item -Recurse -Force $tmpDir }
New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null

# Synthesize a valid 44.1kHz mono 16-bit 0.5s 440Hz WAV fixture
$wavIn = Join-Path $tmpDir "tone_44k_mono.wav"
$sr = 44100
$frames = 22050
$dataBytes = New-Object byte[] ($frames * 2)
for ($i = 0; $i -lt $frames; $i++) {
    $s = [Math]::Sin(2.0 * [Math]::PI * 440.0 * $i / $sr) * 0.6
    $q = [int16]([Math]::Round($s * 32767.0))
    $b = [BitConverter]::GetBytes($q)
    $dataBytes[$i * 2] = $b[0]
    $dataBytes[$i * 2 + 1] = $b[1]
}
$ms = New-Object System.IO.MemoryStream
$bw = New-Object System.IO.BinaryWriter($ms)
$bw.Write([Text.Encoding]::ASCII.GetBytes("RIFF"))
$bw.Write([uint32](36 + $dataBytes.Length))
$bw.Write([Text.Encoding]::ASCII.GetBytes("WAVE"))
$bw.Write([Text.Encoding]::ASCII.GetBytes("fmt "))
$bw.Write([uint32]16)
$bw.Write([uint16]1)
$bw.Write([uint16]1)
$bw.Write([uint32]$sr)
$bw.Write([uint32]($sr * 2))
$bw.Write([uint16]2)
$bw.Write([uint16]16)
$bw.Write([Text.Encoding]::ASCII.GetBytes("data"))
$bw.Write([uint32]$dataBytes.Length)
$bw.Write($dataBytes)
$bw.Flush()
[IO.File]::WriteAllBytes($wavIn, $ms.ToArray())
$bw.Dispose()
$ms.Dispose()

$wavOut = Join-Path $tmpDir "mixed_out.wav"
$scriptCmds = @(
    "toggle_spatial_audio",
    "play_wav bgm $wavIn",
    "tick 6",
    "status",
    "export_audio_wav $wavOut",
    "audio_bus bgm gain -6.02",
    "tick 4",
    "status",
    "audio_bus master mute 1",
    "tick 4",
    "status",
    "toggle_spatial_audio",
    "tick 5",
    "quit"
) -join "`n"

$oldPath = $env:PATH
$oldHeadless = $env:ENGINE_AUDIO_HEADLESS
$env:PATH = $runPath
$env:ENGINE_AUDIO_HEADLESS = "1"
try {
    $audioLog = $scriptCmds | & "$repo\target\debug\engine_host.exe" --script 2>&1 | Out-String
} finally {
    $env:PATH = $oldPath
    if ($null -eq $oldHeadless) { Remove-Item Env:ENGINE_AUDIO_HEADLESS -ErrorAction SilentlyContinue } else { $env:ENGINE_AUDIO_HEADLESS = $oldHeadless }
}
Write-Host $audioLog
if ($LASTEXITCODE -ne 0) { throw "engine_host Phase 8C script failed" }

$statusLines = @($audioLog -split "`r?`n" | Where-Object { $_ -match '^\[STATUS\]' })
if ($statusLines.Count -lt 3) { throw "Expected 3 [STATUS] lines, got $($statusLines.Count)" }
if ($statusLines[0] -notmatch 'spatial_db=(-?\d+\.\d+)') { throw "Missing spatial_db in status 1" }
$dbAudible = [double]$Matches[1]
if ($dbAudible -lt -10.0) { throw "Expected audible external WAV (>-10 dB), got $dbAudible dB" }

if ($statusLines[1] -notmatch 'spatial_db=(-?\d+\.\d+)') { throw "Missing spatial_db in status 2" }
$dbAtten = [double]$Matches[1]
$dropDb = $dbAudible - $dbAtten
if ($dropDb -lt 5.5 -or $dropDb -gt 6.5) { throw "Expected ~6.02 dB BGM attenuation, got $dbAudible -> $dbAtten (drop $dropDb dB)" }

if ($statusLines[2] -notmatch 'spatial_db=(-?\d+\.\d+)') { throw "Missing spatial_db in status 3" }
$dbMuted = [double]$Matches[1]
if ($dbMuted -gt -90.0) { throw "Expected Master mute silence (< -90 dB), got $dbMuted dB" }

if (-not (Test-Path $wavOut) -or (Get-Item $wavOut).Length -lt 10000) {
    throw "Mixed WAV export missing or too small"
}
if ($audioLog -notmatch '\[plugin_spatial_audio\] Unloaded cleanly') {
    throw "Expected clean plugin_spatial_audio unload"
}
Write-Host "    OK: External 44.1kHz WAV resampled & mixed ($dbAudible dB -> -6dB BGM $dbAtten dB -> Master mute $dbMuted dB), clean unload." -ForegroundColor Green
Remove-Item -Recurse -Force $tmpDir

Write-Host "[4/4] Design token guard & ADR-005 Static Release regression..." -ForegroundColor Cyan
python "$repo\scripts\check_design_tokens.py" "$repo\editor\src"
if ($LASTEXITCODE -ne 0) { throw "check_design_tokens failed" }
& 'C:\Program Files\PowerShell\7\pwsh.exe' -NoProfile -File "$repo\scripts\verify_phase3c_static.ps1"
if ($LASTEXITCODE -ne 0) { throw "verify_phase3c_static failed" }

Write-Host "=== PHASE 8B (MULTI-SELECT & LAYOUT) + 8C (WAV & 5-BUS AUDIO) ALL GATES PASS ===" -ForegroundColor Green
