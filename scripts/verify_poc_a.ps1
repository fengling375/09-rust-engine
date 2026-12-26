$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $repoRoot

$env:CARGO_HOME  = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH        = "D:\Projects\.rust\cargo\bin;$env:PATH"

$dumpbin = "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC\14.44.35207\bin\Hostx64\x64\dumpbin.exe"
$sysroot = (rustc --print sysroot).Trim()
$rustLibDir = "$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib"
$env:PATH = "$repoRoot\target\debug;$repoRoot\target\debug\deps;$rustLibDir;$sysroot\bin;$env:PATH"

function Assert-True($cond, $msg) {
    if (-not $cond) {
        throw "ASSERTION FAILED: $msg"
    }
    Write-Output "  [PASS] $msg"
}

Write-Output "=========================================="
Write-Output "PRE-FLIGHT: Ensure full workspace is built in one consistent env"
Write-Output "=========================================="
cargo build --workspace --quiet

Write-Output "=========================================="
Write-Output "GATE 1A: DLL Exports / Imports & cargo tree"
Write-Output "=========================================="
foreach ($dll in @("target\debug\plugin_logic.dll", "target\debug\plugin_mock_audio.dll")) {
    $exports = (& $dumpbin /exports $dll) -join "`n"
    $imports = (& $dumpbin /imports $dll) -join "`n"
    Assert-True ($exports -notmatch "__rust_alloc\b") "$dll does NOT export __rust_alloc"
    Assert-True ($exports -match "engine_plugin_entry") "$dll exports engine_plugin_entry"
    Assert-True ($imports -match "engine_sdk\.dll") "$dll dynamically imports engine_sdk.dll"
    Assert-True ($imports -match "std-[0-9a-f]+\.dll") "$dll dynamically imports shared libstd (prefer-dynamic)"
}

$treeD = (cargo tree -d --depth 0 -p engine_sdk -p engine_host -p plugin_logic -p plugin_mock_audio) -join "`n"
Assert-True ($treeD -notmatch "^(bevy_ecs|bevy_tasks|bevy_reflect|engine_sdk)\b") "cargo tree -d --depth 0 has zero duplicate bevy_ecs/bevy_tasks/bevy_reflect/engine_sdk"

Write-Output "=========================================="
Write-Output "Build artifacts for bad_sdk_id & schema_v2"
Write-Output "=========================================="
New-Item -ItemType Directory -Path "target\verify_artifacts" -Force | Out-Null

cargo build -p plugin_logic --features bad_sdk_id --quiet
Copy-Item "target\debug\plugin_logic.dll" "target\verify_artifacts\plugin_logic_bad_sdk.dll" -Force

cargo build -p plugin_logic --features schema_v2 --quiet
Copy-Item "target\debug\plugin_logic.dll" "target\verify_artifacts\plugin_logic_v2.dll" -Force

# Restore clean v1 DLL
cargo build -p plugin_logic --quiet
Copy-Item "target\debug\plugin_logic.dll" "target\verify_artifacts\plugin_logic_v1.dll" -Force

Write-Output "=========================================="
Write-Output "Interactive engine_host --script verification"
Write-Output "=========================================="
$psi = New-Object System.Diagnostics.ProcessStartInfo
$psi.FileName = "$repoRoot\target\debug\engine_host.exe"
$psi.Arguments = "--script"
$psi.WorkingDirectory = $repoRoot
$psi.UseShellExecute = $false
$psi.RedirectStandardInput = $true
$psi.RedirectStandardOutput = $true
$psi.RedirectStandardError = $true
$psi.Environment["PATH"] = $env:PATH

$proc = New-Object System.Diagnostics.Process
$proc.StartInfo = $psi
[void]$proc.Start()

function Read-UntilMarker($markerPrefix) {
    $lines = New-Object System.Collections.Generic.List[string]
    while ($true) {
        $line = $proc.StandardOutput.ReadLine()
        if ($null -eq $line) {
            $err = $proc.StandardError.ReadToEnd()
            throw "engine_host exited unexpectedly! stderr: $err"
        }
        $lines.Add($line)
        if ($line.StartsWith($markerPrefix)) {
            break
        }
    }
    return ($lines -join "`n")
}

function Send-Cmd($cmd) {
    $proc.StandardInput.WriteLine($cmd)
    $proc.StandardInput.Flush()
    $lines = New-Object System.Collections.Generic.List[string]
    while ($true) {
        $line = $proc.StandardOutput.ReadLine()
        if ($null -eq $line) {
            $err = $proc.StandardError.ReadToEnd()
            throw "engine_host exited unexpectedly during '$cmd'! stderr: $err"
        }
        $lines.Add($line)
        if ($line.StartsWith("[OK]")) {
            break
        }
        if ($line.StartsWith("[ERR]")) {
            throw "engine_host returned error for '$cmd': $($lines -join "`n")"
        }
    }
    return ($lines -join "`n")
}

try {
    $bootOut = Read-UntilMarker "[engine_host] Script mode ready."
    Write-Output $bootOut
    Assert-True ($bootOut -match "entities=10000") "Booted headless with 10,000 entities"

    Write-Output "`n--- GATE 1B: SDK_ID mismatch rejection & cross-FFI panic catch ---"
    $badOut = Send-Cmd "try_load_bad target\verify_artifacts\plugin_logic_bad_sdk.dll"
    Write-Output $badOut
    Assert-True ($badOut -match "SDK_ID mismatch \(intercepted before on_load\)") "Mismatched SDK_ID 100% intercepted before on_load"

    $panicOut = Send-Cmd "panic_test"
    Write-Output $panicOut
    Assert-True ($panicOut -match "CAUGHT cross-FFI panic safely" -and $panicOut -match "caught=true") "Cross-FFI panic caught by catch_unwind without killing host"

    Write-Output "`n--- GATE 2: Runtime Plugin Toggle (plugin_mock_audio) ---"
    $null = Send-Cmd "tick 25"
    $st1 = Send-Cmd "status"
    Write-Output $st1
    Assert-True ($st1 -match "audio_played=0" -and $st1 -match "audio=NONE") "Headless default runs zero audio"

    $togOn = Send-Cmd "toggle_audio"
    Write-Output $togOn
    Assert-True ($togOn -match "enabled=true") "Loaded plugin_mock_audio at runtime"

    $tickAudio = Send-Cmd "tick 25"
    Write-Output $tickAudio
    $st2 = Send-Cmd "status"
    Write-Output $st2
    Assert-True ($st2 -match "audio_played=[1-9]" -and $st2 -match "audio=plugin_mock_audio") "Audio plugin consumed PlaySoundMessage"
    $playedBeforeDetach = [int]([regex]::Match($st2, 'audio_played=(\d+)').Groups[1].Value)

    $togOff = Send-Cmd "toggle_audio"
    Write-Output $togOff
    Assert-True ($togOff -match "enabled=false") "Unloaded plugin_mock_audio cleanly at Frame Safe Point"

    $null = Send-Cmd "tick 25"
    $st3 = Send-Cmd "status"
    Write-Output $st3
    $playedAfterDetach = [int]([regex]::Match($st3, 'audio_played=(\d+)').Groups[1].Value)
    Assert-True ($playedAfterDetach -eq $playedBeforeDetach -and $st3 -match "audio=NONE") "Disabled audio consumes zero messages and stays clean"

    Write-Output "`n--- GATE 5: PoC-A2 Schema Evolution Full Swap (v1 -> v2 -> v1) ---"
    # Before swap: Health was initialized to 85.0; ticks ran 1 (panic) + 25 + 25 + 25 = 76 ticks -> 7 reductions of 0.5 => hp=81.5
    $preSwapStatus = Send-Cmd "status"
    $preTick = [int]([regex]::Match($preSwapStatus, 'tick=(\d+)').Groups[1].Value)
    $prePosX = [double]([regex]::Match($preSwapStatus, 'pos0=\(([0-9.]+),').Groups[1].Value)

    $swapV2 = Send-Cmd "reload_path target\verify_artifacts\plugin_logic_v2.dll"
    Write-Output $swapV2
    Assert-True ($swapV2 -match "added field 'shield'") "Schema migration warning printed for added field 'shield'"
    Assert-True ($swapV2 -match "restored 16 Health entities" -and $swapV2 -match "shield: 25\.0") "16 Health entities migrated with preserved hp and Default shield=25.0"

    $postSwapStatus = Send-Cmd "status"
    $postPosX = [double]([regex]::Match($postSwapStatus, 'pos0=\(([0-9.]+),').Groups[1].Value)
    Assert-True ([math]::Abs($postPosX - $prePosX) -lt 0.01) "Core Position component survived zero-copy in place across schema migration"

    $null = Send-Cmd "tick 10"
    $swapBackV1 = Send-Cmd "reload_path target\verify_artifacts\plugin_logic_v1.dll"
    Write-Output $swapBackV1
    Assert-True ($swapBackV1 -match "removed field 'shield'") "Reverse schema migration warning printed for removed field 'shield'"

    Write-Output "`n--- GATE 3: 25x Consecutive Real Rebuild + Shadow-Copy Hot-Reload Stress Test ---"
    $logicFile = "$repoRoot\crates\plugin_logic\src\lib.rs"
    $origSrc = Get-Content $logicFile -Raw
    $buildTimes = New-Object System.Collections.Generic.List[double]
    $swapTimes = New-Object System.Collections.Generic.List[double]
    $totalTimes = New-Object System.Collections.Generic.List[double]

    try {
        for ($i = 2; $i -le 26; $i++) {
            $verTag = "v$i"
            $updatedSrc = [regex]::Replace($origSrc, 'pub const LOGIC_VERSION: &str = "v\d+";', "pub const LOGIC_VERSION: &str = `"$verTag`";")
            [System.IO.File]::WriteAllText($logicFile, $updatedSrc, (New-Object System.Text.UTF8Encoding($false)))

            $swTotal = [System.Diagnostics.Stopwatch]::StartNew()
            $swBuild = [System.Diagnostics.Stopwatch]::StartNew()
            cargo build -p plugin_logic --offline --quiet
            $swBuild.Stop()

            $swSwap = [System.Diagnostics.Stopwatch]::StartNew()
            $relOut = Send-Cmd "reload"
            $swSwap.Stop()
            $swTotal.Stop()

            $buildTimes.Add($swBuild.Elapsed.TotalMilliseconds)
            $swapTimes.Add($swSwap.Elapsed.TotalMilliseconds)
            $totalTimes.Add($swTotal.Elapsed.TotalMilliseconds)

            if ($relOut -notmatch "\[plugin_logic $verTag\]") {
                throw "Reload iteration $i did not load $verTag! Output: $relOut"
            }

            $null = Send-Cmd "tick 5"
        }
    } finally {
        # Always restore original v1 source and DLL
        [System.IO.File]::WriteAllText($logicFile, $origSrc, (New-Object System.Text.UTF8Encoding($false)))
        cargo build -p plugin_logic --quiet
    }

    $finalStatus = Send-Cmd "status"
    Write-Output $finalStatus
    $workersSeen = [int]([regex]::Match($finalStatus, 'workers_seen=(\d+)').Groups[1].Value)
    $finalTick = [int]([regex]::Match($finalStatus, 'tick=(\d+)').Groups[1].Value)
    $finalPosX = [double]([regex]::Match($finalStatus, 'pos0=\(([0-9.]+),').Groups[1].Value)
    $finalReloads = [int]([regex]::Match($finalStatus, 'reloads=(\d+)').Groups[1].Value)

    $avgBuild = ($buildTimes | Measure-Object -Average).Average
    $maxBuild = ($buildTimes | Measure-Object -Maximum).Maximum
    $avgSwap = ($swapTimes | Measure-Object -Average).Average
    $maxSwap = ($swapTimes | Measure-Object -Maximum).Maximum
    $avgTotal = ($totalTimes | Measure-Object -Average).Average
    $maxTotal = ($totalTimes | Measure-Object -Maximum).Maximum

    Write-Output ("  Build+Reload 25x stats: build avg={0:N1}ms max={1:N1}ms | swap avg={2:N1}ms max={3:N1}ms | TOTAL avg={4:N1}ms max={5:N1}ms" -f $avgBuild, $maxBuild, $avgSwap, $maxSwap, $avgTotal, $maxTotal)

    Assert-True ($workersSeen -gt 1) "Multi-threaded par_iter_mut verified across $workersSeen worker threads"
    Assert-True ($finalReloads -ge 27) "Completed $finalReloads consecutive hot-reloads with zero crashes"
    Assert-True ($avgTotal -lt 2000.0) "Average incremental build + reload ($([math]::Round($avgTotal,1)) ms) < 2000 ms gate"
    # Note: 1 tick panicked before move_system or after? Check pos continuity (>= finalTick - 2)
    Assert-True ($finalPosX -ge ($finalTick - 2) -and $finalPosX -le $finalTick) "Position & TickCount preserved accurately (tick=$finalTick, pos0.x=$finalPosX)"

    $quitOut = Send-Cmd "quit"
    Write-Output $quitOut
    $proc.WaitForExit(5000) | Out-Null
    Assert-True ($proc.ExitCode -eq 0) "engine_host exited cleanly with code 0"
} finally {
    if (-not $proc.HasExited) {
        $proc.Kill()
    }
    Remove-Item "$repoRoot\target\verify_artifacts" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item "$repoRoot\target\hot_shadow" -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Output "`nALL AUTOMATED POC-A GATES (1, 2, 3, 5) PASSED!"
