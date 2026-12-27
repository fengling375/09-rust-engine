#Requires -Version 7.0
<#
.SYNOPSIS
    Phase 3C static release verification (ADR-005).
.DESCRIPTION
    Builds engine_host with `static-plugins` in release mode (thin LTO, CGU=1, panic=abort),
    verifies zero dynamic imports on engine_sdk / engine_render_sdk / std-* / plugin_*.dll,
    and runs headless `--script` smoke test (tick 10, status, quit) without rustlib on PATH.
#>
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$targetRelease = Join-Path $repoRoot "target\release"
$exePath = Join-Path $targetRelease "engine_host.exe"

$env:CARGO_HOME = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH = "D:\Projects\.rust\cargo\bin;$env:PATH"
$lld = "D:/Projects/.rust/rustup/toolchains/stable-x86_64-pc-windows-msvc/lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe"
$env:RUSTFLAGS = "-C prefer-dynamic=no -C linker=$lld -C linker-flavor=lld-link"

Write-Host "[1/4] cargo build --release -p engine_host --features static-plugins ..."
Push-Location $repoRoot
try {
    & cargo build --release -p engine_host --features static-plugins
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
} finally {
    Pop-Location
}

if (-not (Test-Path -LiteralPath $exePath)) { throw "Missing release binary: $exePath" }
$sizeMb = [Math]::Round((Get-Item $exePath).Length / 1MB, 2)
Write-Host "    Built $exePath ($sizeMb MB)"

Write-Host "[2/4] dumpbin /dependents ..."
$dumpbin = Get-Command dumpbin.exe -ErrorAction SilentlyContinue
$knownDumpbin = "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC\14.44.35207\bin\Hostx64\x64\dumpbin.exe"
if (-not $dumpbin -and (Test-Path -LiteralPath $knownDumpbin)) {
    $dumpbin = $knownDumpbin
}
if (-not $dumpbin) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path -LiteralPath $vswhere) {
        $vs = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if ($vs) {
            $candidates = Get-ChildItem (Join-Path $vs "VC\Tools\MSVC") -Directory -ErrorAction SilentlyContinue |
                Sort-Object Name -Descending
            foreach ($c in $candidates) {
                $p = Join-Path $c.FullName "bin\Hostx64\x64\dumpbin.exe"
                if (Test-Path -LiteralPath $p) { $dumpbin = $p; break }
            }
        }
    }
}
if (-not $dumpbin) { throw "dumpbin.exe not found." }
$dumpbinPath = if ($dumpbin -is [string]) { $dumpbin } else { $dumpbin.Source }

$depText = (& $dumpbinPath /dependents $exePath) -join "`n"
if ($LASTEXITCODE -ne 0) { throw "dumpbin failed with exit code $LASTEXITCODE" }

$forbidden = @(
    "engine_sdk.dll",
    "engine_render_sdk.dll",
    "plugin_logic.dll",
    "plugin_physics.dll",
    "plugin_render.dll",
    "plugin_mock_audio.dll",
    "plugin_spatial_audio.dll"
)
$hits = @()
foreach ($dll in $forbidden) {
    if ($depText -match [regex]::Escape($dll)) { $hits += $dll }
}
$stdHits = @()
foreach ($line in ($depText -split "`r?`n")) {
    if ($line -match 'std-[0-9a-f]+\.dll') { $stdHits += $line.Trim() }
}
if ($hits.Count -gt 0 -or $stdHits.Count -gt 0) {
    Write-Host "Forbidden imports found: $($hits -join ', ') $($stdHits -join ', ')"
    throw "engine_host.exe is not statically linked."
}
Write-Host "    OK: zero engine_sdk / engine_render_sdk / std-* / plugin_*.dll imports."

Write-Host "[3/4] running engine_host.exe --script (clean PATH, no rustlib) ..."
$savedPath = $env:PATH
try {
    $env:PATH = "$env:SystemRoot\System32;$env:SystemRoot;$targetRelease"
    $script = "load_template physics_playground`ntoggle_physics`ntoggle_spatial_audio`ntick 90`nstatus`nquit`n"
    $out = $script | & $exePath --script 2>&1
    $exitCode = $LASTEXITCODE
} finally {
    $env:PATH = $savedPath
}
$outText = ($out | Out-String)
Write-Host "----- engine_host output -----"
Write-Host $outText
Write-Host "------------------------------"

if ($exitCode -ne 0) { throw "engine_host.exe --script exited with $exitCode" }

Write-Host "[4/4] asserting tick, static physics bounces & spatial audio ..."
if ($outText -match '\[STATUS\]\s+tick\s*=\s*(\d+)') {
    $tick = [int]$Matches[1]
    if ($tick -lt 90) { throw "tick=$tick (expected >= 90)" }
    Write-Host "    OK: tick=$tick"
} else {
    throw "No 'tick=<n>' line in engine_host output."
}
if ($outText -match 'physics=plugin_physics\s+phys_steps=(\d+)\s+phys_bounces=(\d+)') {
    $steps = [int]$Matches[1]
    $bounces = [int]$Matches[2]
    if ($steps -lt 90 -or $bounces -lt 1) {
        throw "Static physics check failed: steps=$steps, bounces=$bounces"
    }
    Write-Host "    OK: static physics steps=$steps, bounces=$bounces"
} else {
    throw "No static physics metrics in [STATUS] line."
}
if ($outText -match 'spatial_audio=plugin_spatial_audio\s+spatial_frames=(\d+)') {
    $sframes = [int]$Matches[1]
    if ($sframes -lt 72000) {
        throw "Static spatial audio check failed: spatial_frames=$sframes (expected >= 72000)"
    }
    Write-Host "    OK: static spatial_audio frames=$sframes"
} else {
    throw "No static spatial_audio metrics in [STATUS] line."
}

Write-Host "Phase 3C static verification PASSED."
exit 0
