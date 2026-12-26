#Requires -Version 7.0
<#
.SYNOPSIS
    Phase 3B verification script for the Rust engine and standalone editor.

.DESCRIPTION
    Expected location: <repoRoot>\scripts\verify_phase3b.ps1
    Run with PowerShell 7 (pwsh -NoProfile -File scripts\verify_phase3b.ps1).
#>

$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $repoRoot

# D-drive Rust toolchain environment
$env:CARGO_HOME  = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH        = "D:\Projects\.rust\cargo\bin;$env:PATH"

$sysroot = (rustc --print sysroot).Trim()
$enginePath = "$repoRoot\target\debug;$repoRoot\target\debug\deps;$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$env:PATH"

function Invoke-NativeChecked {
    param(
        [string]$FilePath,
        [string[]]$Arguments,
        [string]$StepName
    )
    Write-Host "==> $StepName" -ForegroundColor Cyan
    & $FilePath @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$StepName failed with exit code $LASTEXITCODE ($FilePath $($Arguments -join ' '))"
    }
}

function Invoke-EngineIpc {
    param(
        [System.IO.StreamWriter]$Writer,
        [System.IO.StreamReader]$Reader,
        [hashtable]$Request,
        [int]$TimeoutSeconds = 15
    )
    $json = $Request | ConvertTo-Json -Depth 20 -Compress
    $Writer.WriteLine($json)
    $Writer.Flush()

    $line = $Reader.ReadLineAsync().WaitAsync([TimeSpan]::FromSeconds($TimeoutSeconds)).GetAwaiter().GetResult()
    if ($null -eq $line) {
        throw "Named pipe closed unexpectedly while waiting for '$($Request.method)' response."
    }
    return ($line | ConvertFrom-Json -Depth 30)
}

function Get-SelectedField {
    param($State, [string]$ShortName, [string]$FieldName)
    $comp = @($State.data.scene.selected_components | Where-Object { $_.short_name -eq $ShortName }) | Select-Object -First 1
    if ($null -eq $comp) { return $null }
    $fld = @($comp.fields | Where-Object { $_.name -eq $FieldName }) | Select-Object -First 1
    if ($null -eq $fld) { return $null }
    return $fld.value
}

# ---------------------------------------------------------------------------
# 1. Build engine workspace and standalone editor
# ---------------------------------------------------------------------------
Invoke-NativeChecked "cargo" @("build", "--workspace", "--quiet") "Build engine workspace"
Push-Location "$repoRoot\editor"
try {
    Invoke-NativeChecked "cargo" @("build", "--quiet") "Build standalone editor"
} finally {
    Pop-Location
}

# Verify editor_gpui.exe has no std-*.dll dependency via dumpbin if available
$dumpbin = "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC\14.44.35207\bin\Hostx64\x64\dumpbin.exe"
$editorExeCandidates = @(
    "$repoRoot\editor\target\debug\editor_gpui.exe",
    "$repoRoot\target\debug\editor_gpui.exe"
)
$editorExeForDeps = $editorExeCandidates | Where-Object { Test-Path $_ } | Select-Object -First 1

if (Test-Path $dumpbin) {
    if (-not $editorExeForDeps) {
        throw "editor_gpui.exe not found for dumpbin dependency check."
    }
    $deps = & $dumpbin /dependents $editorExeForDeps 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "dumpbin failed with exit code $LASTEXITCODE on $editorExeForDeps`n$deps"
    }
    $stdDllMatches = @($deps | Select-String -Pattern 'std-[^\s]*\.dll' -AllMatches)
    if ($stdDllMatches.Count -gt 0) {
        throw "editor_gpui.exe depends on std-*.dll (forbidden):`n$($stdDllMatches.Line -join "`n")"
    }
    Write-Host "[OK] dumpbin confirms zero std-*.dll dependencies in $editorExeForDeps" -ForegroundColor Green
} else {
    Write-Host "[NOTE] dumpbin.exe not found at $dumpbin; skipping std-*.dll dependency check." -ForegroundColor Yellow
}

# Optional design token check alongside this script
$tokensScript = Join-Path $PSScriptRoot "check_design_tokens.py"
if (Test-Path $tokensScript) {
    Invoke-NativeChecked "python" @($tokensScript, "$repoRoot\editor\src") "Design token check"
} else {
    Write-Host "[NOTE] check_design_tokens.py not found alongside script ($PSScriptRoot); skipping token check." -ForegroundColor Yellow
}

# ---------------------------------------------------------------------------
# 2. SVH invariance check
# ---------------------------------------------------------------------------
$sdkDll = "$repoRoot\target\debug\engine_sdk.dll"
$renderSdkDll = "$repoRoot\target\debug\engine_render_sdk.dll"
foreach ($dll in @($sdkDll, $renderSdkDll)) {
    if (-not (Test-Path $dll)) { throw "Expected SDK DLL missing: $dll" }
}
$sdkTimeBefore = (Get-Item $sdkDll).LastWriteTimeUtc
$renderSdkTimeBefore = (Get-Item $renderSdkDll).LastWriteTimeUtc

try {
    Invoke-NativeChecked "cargo" @("build", "-p", "plugin_logic", "--features", "schema_v2", "--quiet") "Build plugin_logic with schema_v2"
    Invoke-NativeChecked "cargo" @("build", "-p", "plugin_render", "--features", "shader_v2", "--quiet") "Build plugin_render with shader_v2"

    $sdkTimeAfter = (Get-Item $sdkDll).LastWriteTimeUtc
    $renderSdkTimeAfter = (Get-Item $renderSdkDll).LastWriteTimeUtc
    if ($sdkTimeAfter -ne $sdkTimeBefore) {
        throw "SVH invariance violated: engine_sdk.dll LastWriteTimeUtc changed ($sdkTimeBefore -> $sdkTimeAfter)"
    }
    if ($renderSdkTimeAfter -ne $renderSdkTimeBefore) {
        throw "SVH invariance violated: engine_render_sdk.dll LastWriteTimeUtc changed ($renderSdkTimeBefore -> $renderSdkTimeAfter)"
    }
    Write-Host "[OK] SVH invariance: engine_sdk.dll and engine_render_sdk.dll timestamps unchanged" -ForegroundColor Green
} finally {
    Invoke-NativeChecked "cargo" @("build", "-p", "plugin_logic", "--quiet") "Restore default plugin_logic"
    Invoke-NativeChecked "cargo" @("build", "-p", "plugin_render", "--quiet") "Restore default plugin_render"
}

# ---------------------------------------------------------------------------
# 3. Named Pipe BRP reflection & mutation checks, then 4. Live window capture
# ---------------------------------------------------------------------------
$hostProc = $null
$edProc = $null
$pipe = $null
$pipeReader = $null
$pipeWriter = $null
$hostOutTask = $null
$hostErrTask = $null
$edOutTask = $null
$edErrTask = $null

try {
    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = "$repoRoot\target\debug\engine_host.exe"
    $psi.Arguments = '--render --dx12-validation --size 1920x1080 --fps 120 --pipe \\.\pipe\rust_engine_phase3b_test'
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.Environment["PATH"] = $enginePath

    $hostProc = [System.Diagnostics.Process]::Start($psi)
    # Drain redirected pipes asynchronously so engine_host never blocks on full buffers
    $hostOutTask = $hostProc.StandardOutput.ReadToEndAsync()
    $hostErrTask = $hostProc.StandardError.ReadToEndAsync()

    try {
        $pipe = [System.IO.Pipes.NamedPipeClientStream]::new(
            ".",
            "rust_engine_phase3b_test",
            [System.IO.Pipes.PipeDirection]::InOut,
            [System.IO.Pipes.PipeOptions]::None
        )
        try {
            $pipe.Connect(10000)
        } catch {
            if ($hostProc.HasExited) {
                $errText = $hostErrTask.GetAwaiter().GetResult()
                throw "engine_host.exe exited early (code $($hostProc.ExitCode)) before pipe connection. stderr:`n$errText"
            }
            throw
        }

        $utf8NoBom = [System.Text.UTF8Encoding]::new($false)
        $pipeWriter = [System.IO.StreamWriter]::new($pipe, $utf8NoBom)
        $pipeWriter.AutoFlush = $true
        $pipeWriter.NewLine = "`n"
        $pipeReader = [System.IO.StreamReader]::new($pipe, $utf8NoBom)

        # Wait until scene snapshot has 10000 entities and featured_entities populated
        $state = $null
        $sceneReady = $false
        for ($i = 0; $i -lt 20; $i++) {
            $state = Invoke-EngineIpc $pipeWriter $pipeReader @{ method = "GetState" }
            $scene = $state.data.scene
            if ($null -ne $scene -and $scene.total_entities -eq 10000 -and @($scene.featured_entities).Count -gt 0) {
                $sceneReady = $true
                break
            }
            Start-Sleep -Milliseconds 100
        }
        if (-not $sceneReady) {
            throw "Scene snapshot never reached total_entities == 10000 with featured_entities populated. Last scene: $($state.data.scene | ConvertTo-Json -Depth 5 -Compress)"
        }
        Write-Host "[OK] Scene snapshot: total_entities = $($state.data.scene.total_entities)" -ForegroundColor Green

        # Verify HeroCube_01 and GroundGrid_01 in featured_entities
        $featured = @($state.data.scene.featured_entities)
        $heroEntry = $featured | Where-Object { $_.name -eq 'HeroCube_01' } | Select-Object -First 1
        $gridEntry = $featured | Where-Object { $_.name -eq 'GroundGrid_01' } | Select-Object -First 1
        if ($null -eq $heroEntry) { throw "featured_entities does not contain 'HeroCube_01': $($featured.name -join ', ')" }
        if ($null -eq $gridEntry) { throw "featured_entities does not contain 'GroundGrid_01': $($featured.name -join ', ')" }
        $heroBits = $heroEntry.entity_bits

        # Ensure HeroCube_01 is selected and Transform3D + Health are present
        $hasHeroComponents = $false
        for ($i = 0; $i -lt 20; $i++) {
            $comps = @($state.data.scene.selected_components)
            $names = @($comps | ForEach-Object { $_.short_name })
            if ($state.data.scene.selected_entity_bits -eq $heroBits -and ($names -contains 'Transform3D') -and ($names -contains 'Health')) {
                $hasHeroComponents = $true
                break
            }
            $null = Invoke-EngineIpc $pipeWriter $pipeReader @{ method = "SelectEntity"; params = @{ entity_bits = $heroBits } }
            Start-Sleep -Milliseconds 100
            $state = Invoke-EngineIpc $pipeWriter $pipeReader @{ method = "GetState" }
        }
        if (-not $hasHeroComponents) {
            throw "HeroCube_01 selected_components missing Transform3D or Health: $(($state.data.scene.selected_components | ForEach-Object { $_.short_name }) -join ', ')"
        }
        Write-Host "[OK] HeroCube_01 ($heroBits) selected with Transform3D and Health components" -ForegroundColor Green

        # Mutate Transform3D.translation
        $targetVec = @(1.25, 0.5, -0.75)
        $null = Invoke-EngineIpc $pipeWriter $pipeReader @{
            method = "SetComponentField"
            params = @{
                entity_bits = $heroBits
                type_path   = "engine_sdk::Transform3D"
                field_name  = "translation"
                value       = @{ Vec3 = $targetVec }
            }
        }
        $vecOk = $false
        for ($i = 0; $i -lt 20; $i++) {
            $state = Invoke-EngineIpc $pipeWriter $pipeReader @{ method = "GetState" }
            $val = Get-SelectedField $state "Transform3D" "translation"
            if ($null -ne $val -and $null -ne $val.Vec3 -and @($val.Vec3).Count -eq 3) {
                $arr = @($val.Vec3)
                if ([Math]::Abs([double]$arr[0] - $targetVec[0]) -le 0.001 -and
                    [Math]::Abs([double]$arr[1] - $targetVec[1]) -le 0.001 -and
                    [Math]::Abs([double]$arr[2] - $targetVec[2]) -le 0.001) {
                    $vecOk = $true
                    break
                }
            }
            Start-Sleep -Milliseconds 100
        }
        if (-not $vecOk) {
            throw "Transform3D.translation did not become [1.25, 0.5, -0.75]; actual: $($val | ConvertTo-Json -Compress)"
        }
        $logsText = @($state.data.scene.recent_logs) -join "`n"
        if ($logsText -notmatch 'Transform3D' -and $logsText -notmatch 'translation') {
            throw "Mutation succeeded but recent_logs does not mention Transform3D/translation. Logs: $logsText"
        }
        Write-Host "[OK] Transform3D.translation mutated to [1.25, 0.5, -0.75] and logged" -ForegroundColor Green

        # Pause simulation
        $null = Invoke-EngineIpc $pipeWriter $pipeReader @{ method = "SetPaused"; params = @{ paused = $true } }
        Start-Sleep -Milliseconds 100
        $state = Invoke-EngineIpc $pipeWriter $pipeReader @{ method = "GetState" }
        if ($state.data.telemetry.paused -ne $true) {
            throw "Expected telemetry.paused == true after SetPaused(true), got $($state.data.telemetry.paused)"
        }
        Write-Host "[OK] Simulation paused (telemetry.paused = true)" -ForegroundColor Green

        # Mutate plugin_logic::Health.hp while paused
        $null = Invoke-EngineIpc $pipeWriter $pipeReader @{
            method = "SetComponentField"
            params = @{
                entity_bits = $heroBits
                type_path   = "plugin_logic::Health"
                field_name  = "hp"
                value       = @{ F32 = 42.0 }
            }
        }
        $hpOk = $false
        $actualHp = $null
        for ($i = 0; $i -lt 20; $i++) {
            $state = Invoke-EngineIpc $pipeWriter $pipeReader @{ method = "GetState" }
            $val = Get-SelectedField $state "Health" "hp"
            if ($null -ne $val) {
                $actualHp = if ($null -ne $val.PSObject.Properties['F32']) { [double]$val.F32 } else { [double]$val }
                if ([Math]::Abs($actualHp - 42.0) -le 0.01) {
                    $hpOk = $true
                    break
                }
            }
            Start-Sleep -Milliseconds 100
        }
        if (-not $hpOk) {
            throw "Health.hp did not become 42.0 (tolerance 0.01); actual: $actualHp"
        }
        Write-Host "[OK] Health.hp mutated to 42.0" -ForegroundColor Green

        # Toggle SetEntityVisible false then true
        foreach ($vis in @($false, $true)) {
            $null = Invoke-EngineIpc $pipeWriter $pipeReader @{
                method = "SetEntityVisible"
                params = @{ entity_bits = $heroBits; visible = $vis }
            }
            $visOk = $false
            for ($i = 0; $i -lt 20; $i++) {
                $state = Invoke-EngineIpc $pipeWriter $pipeReader @{ method = "GetState" }
                $entry = @($state.data.scene.featured_entities | Where-Object { $_.name -eq 'HeroCube_01' }) | Select-Object -First 1
                if ($null -ne $entry -and $entry.visible -eq $vis) {
                    $visOk = $true
                    break
                }
                Start-Sleep -Milliseconds 100
            }
            if (-not $visOk) {
                throw "SetEntityVisible($vis) failed; HeroCube_01 visible = $($entry.visible)"
            }
        }
        Write-Host "[OK] SetEntityVisible toggled false and restored true for HeroCube_01" -ForegroundColor Green

        # StepSingleFrame advances telemetry.tick by exactly 1 while paused
        $state = Invoke-EngineIpc $pipeWriter $pipeReader @{ method = "GetState" }
        $tickBefore = $state.data.telemetry.tick
        $null = Invoke-EngineIpc $pipeWriter $pipeReader @{ method = "StepSingleFrame" }
        Start-Sleep -Milliseconds 120
        $state = Invoke-EngineIpc $pipeWriter $pipeReader @{ method = "GetState" }
        $tickAfter = $state.data.telemetry.tick
        if ($tickAfter -ne ($tickBefore + 1)) {
            throw "StepSingleFrame expected telemetry.tick == $($tickBefore + 1), got $tickAfter"
        }
        Write-Host "[OK] StepSingleFrame advanced tick $tickBefore -> $tickAfter" -ForegroundColor Green

        # Resume & reset Hero transform
        $null = Invoke-EngineIpc $pipeWriter $pipeReader @{ method = "ResetHeroTransform" }
        $null = Invoke-EngineIpc $pipeWriter $pipeReader @{ method = "SetPaused"; params = @{ paused = $false } }
        Write-Host "[OK] ResetHeroTransform and SetPaused(false) sent" -ForegroundColor Green
    } finally {
        if ($null -ne $pipeWriter) { try { $pipeWriter.Dispose() } catch {} }
        if ($null -ne $pipeReader) { try { $pipeReader.Dispose() } catch {} }
        if ($null -ne $pipe) { try { $pipe.Dispose() } catch {} }
        $pipeWriter = $null
        $pipeReader = $null
        $pipe = $null
    }

    # -----------------------------------------------------------------------
    # 4. Live window capture of editor_gpui.exe (no rustlib PATH hack)
    # -----------------------------------------------------------------------
    $edPsi = [System.Diagnostics.ProcessStartInfo]::new()
    $edPsi.FileName = "$repoRoot\editor\target\debug\editor_gpui.exe"
    $edPsi.Arguments = '--pipe \\.\pipe\rust_engine_phase3b_test --width 1920 --height 1080'
    $edPsi.WorkingDirectory = "$repoRoot\editor"
    $edPsi.UseShellExecute = $false
    $edPsi.RedirectStandardOutput = $true
    $edPsi.RedirectStandardError = $true

    $edProc = [System.Diagnostics.Process]::Start($edPsi)
    $edOutTask = $edProc.StandardOutput.ReadToEndAsync()
    $edErrTask = $edProc.StandardError.ReadToEndAsync()

    $hwndDeadline = (Get-Date).AddSeconds(5)
    while ((Get-Date) -lt $hwndDeadline) {
        if ($edProc.HasExited) {
            $errText = $edErrTask.GetAwaiter().GetResult()
            throw "editor_gpui.exe exited early (code $($edProc.ExitCode)) before opening a window. stderr:`n$errText"
        }
        $edProc.Refresh()
        if ($edProc.MainWindowHandle -ne [IntPtr]::Zero) { break }
        Start-Sleep -Milliseconds 100
    }
    $edProc.Refresh()
    if ($edProc.MainWindowHandle -eq [IntPtr]::Zero) {
        throw "editor_gpui.exe did not obtain a non-zero MainWindowHandle within 5s."
    }

    Start-Sleep -Milliseconds 2200

    if (-not ([System.Management.Automation.PSTypeName]'Win32WindowCapture').Type) {
        Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;

public static class Win32WindowCapture
{
    public const int SW_RESTORE = 9;
    public const uint PW_RENDERFULLCONTENT = 2;
    public static readonly IntPtr HWND_TOPMOST = new IntPtr(-1);
    public const uint SWP_NOMOVE = 0x0002;
    public const uint SWP_NOSIZE = 0x0001;
    public const uint SWP_SHOWWINDOW = 0x0040;

    [StructLayout(LayoutKind.Sequential)]
    public struct RECT
    {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    [DllImport("user32.dll")]
    public static extern bool SetForegroundWindow(IntPtr hWnd);

    [DllImport("user32.dll")]
    public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);

    [DllImport("user32.dll")]
    public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);

    [DllImport("user32.dll")]
    public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);

    [DllImport("user32.dll")]
    public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdcBlt, uint nFlags);
}
"@
    }
    Add-Type -AssemblyName System.Drawing

    $hwnd = $edProc.MainWindowHandle
    $null = [Win32WindowCapture]::ShowWindow($hwnd, [Win32WindowCapture]::SW_RESTORE)
    $null = [Win32WindowCapture]::SetWindowPos($hwnd, [Win32WindowCapture]::HWND_TOPMOST, 0, 0, 0, 0,
        [Win32WindowCapture]::SWP_NOMOVE -bor [Win32WindowCapture]::SWP_NOSIZE -bor [Win32WindowCapture]::SWP_SHOWWINDOW)
    $null = [Win32WindowCapture]::SetForegroundWindow($hwnd)
    Start-Sleep -Milliseconds 350

    $rect = New-Object Win32WindowCapture+RECT
    if (-not [Win32WindowCapture]::GetWindowRect($hwnd, [ref]$rect)) {
        throw "GetWindowRect failed for editor_gpui.exe window handle $hwnd"
    }
    $width = $rect.Right - $rect.Left
    $height = $rect.Bottom - $rect.Top
    if ($width -le 0 -or $height -le 0) {
        throw "Invalid editor window dimensions: ${width}x${height}"
    }

    $captureDir = "D:\Projects\.tmp"
    if (-not (Test-Path $captureDir)) {
        New-Item -ItemType Directory -Path $captureDir -Force | Out-Null
    }
    $pngPath = Join-Path $captureDir "editor_phase3b_live.png"

    $bmp = [System.Drawing.Bitmap]::new($width, $height)
    $graphics = [System.Drawing.Graphics]::FromImage($bmp)
    $captureMethod = "PrintWindow"
    try {
        $hdc = $graphics.GetHdc()
        try {
            $pwOk = [Win32WindowCapture]::PrintWindow($hwnd, $hdc, [Win32WindowCapture]::PW_RENDERFULLCONTENT)
        } finally {
            $graphics.ReleaseHdc($hdc)
        }
        if (-not $pwOk) {
            $captureMethod = "CopyFromScreen"
            $graphics.CopyFromScreen($rect.Left, $rect.Top, 0, 0, $bmp.Size)
        }
        $bmp.Save($pngPath, [System.Drawing.Imaging.ImageFormat]::Png)
    } finally {
        $graphics.Dispose()
        $bmp.Dispose()
    }

    if (-not (Test-Path $pngPath)) {
        throw "Expected screenshot was not created: $pngPath"
    }
    $pngSize = (Get-Item $pngPath).Length
    if ($pngSize -le 10KB) {
        throw "Screenshot $pngPath is too small ($pngSize bytes <= 10 KB)."
    }
    Write-Host "[OK] Live window capture ($captureMethod) saved to $pngPath ($pngSize bytes, ${width}x${height})" -ForegroundColor Green
    Write-Host "`nALL PHASE 3B VERIFICATION CHECKS PASSED" -ForegroundColor Green
} finally {
    # Stop only the processes launched by this script
    if ($null -ne $hostProc) {
        try {
            if (-not $hostProc.HasExited) {
                $hostProc.StandardInput.WriteLine("q")
                $hostProc.StandardInput.Flush()
            }
        } catch {}
    }
    foreach ($p in @($edProc, $hostProc)) {
        if ($null -ne $p) {
            try {
                if (-not $p.HasExited) { $null = $p.CloseMainWindow() }
            } catch {}
        }
    }
    $stopDeadline = (Get-Date).AddSeconds(3)
    foreach ($p in @($edProc, $hostProc)) {
        if ($null -ne $p) {
            try {
                if (-not $p.HasExited) {
                    $waitMs = [int][Math]::Max(0, ($stopDeadline - (Get-Date)).TotalMilliseconds)
                    if (-not $p.WaitForExit($waitMs)) {
                        Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue
                    }
                }
            } catch {}
        }
    }

    $hotShadow = Join-Path $repoRoot "target\hot_shadow"
    if (Test-Path $hotShadow) {
        try { Remove-Item -Path $hotShadow -Recurse -Force -ErrorAction SilentlyContinue } catch {}
    }
}
