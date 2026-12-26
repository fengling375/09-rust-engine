$ErrorActionPreference = "Stop"
$repoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $repoRoot

$env:CARGO_HOME  = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH        = "D:\Projects\.rust\cargo\bin;$env:PATH"

$sysroot = (rustc --print sysroot).Trim()
$enginePath = "$repoRoot\target\debug;$repoRoot\target\debug\deps;$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$env:PATH"

function Assert-True($cond, $msg) {
    if (-not $cond) { throw "ASSERTION FAILED: $msg" }
    Write-Output "  [PASS] $msg"
}

function Start-EngineHost([string]$extraArgs) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = "$repoRoot\target\debug\engine_host.exe"
    $psi.Arguments = $extraArgs
    $psi.WorkingDirectory = $repoRoot
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.Environment["PATH"] = $enginePath
    return [System.Diagnostics.Process]::Start($psi)
}

function Stop-EngineHost($proc) {
    if ($null -eq $proc) { return "" }
    try {
        if (-not $proc.HasExited) {
            $proc.StandardInput.WriteLine("s")
            $proc.StandardInput.WriteLine("q")
            $proc.StandardInput.Flush()
            if (-not $proc.WaitForExit(5000)) { $proc.Kill() }
        }
        return $proc.StandardOutput.ReadToEnd()
    } catch {
        try { if (-not $proc.HasExited) { $proc.Kill() } } catch {}
        return ""
    }
}

function Start-Editor([string]$extraArgs) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = "$repoRoot\editor\target\debug\editor_gpui.exe"
    $psi.Arguments = $extraArgs
    $psi.WorkingDirectory = "$repoRoot\editor"
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    # Notice: NO rustlib PATH hack — proves standalone static editor binary!
    return [System.Diagnostics.Process]::Start($psi)
}

function Parse-Metric([string]$text, [string]$key) {
    $m = [regex]::Match($text, "(?:^|\s)$key=([^\s]+)")
    if (-not $m.Success) { throw "Missing metric '$key' in: $text" }
    return $m.Groups[1].Value
}

Add-Type @"
using System;
using System.Runtime.InteropServices;
public class WinInputProbe {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hWnd, out RECT r);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hWnd, uint Msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hWnd, IntPtr hWndInsertAfter, int X, int Y, int cx, int cy, uint uFlags);
}
"@

try {
    Write-Output "=========================================="
    Write-Output "PRE-FLIGHT: Build engine & standalone editor_gpui"
    Write-Output "=========================================="
    cargo build --workspace --quiet
    Push-Location "$repoRoot\editor"
    cargo build --quiet
    Pop-Location
    $dumpbin = "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Tools\MSVC\14.44.35207\bin\Hostx64\x64\dumpbin.exe"
    $edDeps = (& $dumpbin /dependents "$repoRoot\editor\target\debug\editor_gpui.exe") -join "`n"
    Assert-True ($edDeps -notmatch "std-[0-9a-f]+\.dll") "Built standalone static editor_gpui.exe (zero std-*.dll dep)"

    Write-Output "`n=========================================="
    Write-Output "GATE 1 + GATE 5: 1080p Zero-Copy FPS, Z-Order & Simultaneous WASD+LMB Input"
    Write-Output "=========================================="
    $eng1 = Start-EngineHost "--render --dx12-validation --size 1920x1080 --fps 0"
    Start-Sleep -Milliseconds 1200
    $ed1 = Start-Editor "--auto-verify 5.0 --width 1920 --height 1080"

    # Wait for window handle, then inject real Win32 WM_KEYDOWN (initial + auto-repeat bit 30) + 10 LMB clicks in viewport
    $hwnd = [IntPtr]::Zero
    for ($i = 0; $i -lt 30; $i++) {
        Start-Sleep -Milliseconds 100
        $ed1.Refresh()
        if ($ed1.MainWindowHandle -ne [IntPtr]::Zero) { $hwnd = $ed1.MainWindowHandle; break }
    }
    Assert-True ($hwnd -ne [IntPtr]::Zero) "editor_gpui opened live native HWND=$hwnd without std-*.dll PATH hack"
    [void][WinInputProbe]::SetWindowPos($hwnd, [IntPtr](-1), 0, 0, 0, 0, 0x0043)

    Start-Sleep -Milliseconds 800
    $rect = New-Object WinInputProbe+RECT
    [void][WinInputProbe]::GetClientRect($hwnd, [ref]$rect)
    $vx = [int](($rect.Right - $rect.Left) * 0.65)
    $vy = [int](($rect.Bottom - $rect.Top) * 0.55)
    $lparamClick = [IntPtr](($vy -shl 16) -bor ($vx -band 0xFFFF))

    # WM_KEYDOWN=0x0100, WM_KEYUP=0x0101, WM_LBUTTONDOWN=0x0201, WM_LBUTTONUP=0x0202, VK_W=0x57
    # First click focuses viewport, then hold W with OS auto-repeat (bit 30 = 0x40000000) interleaved with 10 LMB clicks
    [void][WinInputProbe]::PostMessageW($hwnd, 0x0100, [IntPtr]0x57, [IntPtr]0x00110001)
    for ($c = 1; $c -le 10; $c++) {
        # Auto-repeat keydown (is_held = true)
        [void][WinInputProbe]::PostMessageW($hwnd, 0x0100, [IntPtr]0x57, [IntPtr]0x40110001)
        Start-Sleep -Milliseconds 35
        [void][WinInputProbe]::PostMessageW($hwnd, 0x0201, [IntPtr]1, $lparamClick)
        Start-Sleep -Milliseconds 25
        [void][WinInputProbe]::PostMessageW($hwnd, 0x0202, [IntPtr]0, $lparamClick)
        Start-Sleep -Milliseconds 40
    }
    [void][WinInputProbe]::PostMessageW($hwnd, 0x0101, [IntPtr]0x57, [IntPtr]0xC0110001)

    $ed1.WaitForExit(10000) | Out-Null
    $ed1Out = $ed1.StandardOutput.ReadToEnd()
    Write-Output $ed1Out
    $null = Stop-EngineHost $eng1

    $fps1 = [double](Parse-Metric $ed1Out "steady_fps")
    $avgFps1 = [double](Parse-Metric $ed1Out "avg_editor_fps")
    $uFrames1 = [int](Parse-Metric $ed1Out "unique_engine_frames")
    $black1 = [int](Parse-Metric $ed1Out "black_frames")
    $dxErr1 = [int](Parse-Metric $ed1Out "dx12_val_errs")
    $uiClicks = [int](Parse-Metric $ed1Out "ui_clicks")
    $engClicks = [int](Parse-Metric $ed1Out "eng_clicks")

    $refreshHz = (Get-CimInstance Win32_VideoController | Where-Object { $_.CurrentRefreshRate -gt 0 } | Measure-Object -Property CurrentRefreshRate -Maximum).Maximum
    if (-not $refreshHz) { $refreshHz = 120 }
    $fpsGate = [Math]::Min(120.0, [double]$refreshHz) * 0.95
    Assert-True ($fps1 -ge $fpsGate) "Gate 1: 1080p zero-copy steady FPS = $fps1 (avg=$avgFps1, display=${refreshHz}Hz, gate>=${fpsGate})"
    Assert-True ($uFrames1 -ge 150) "Gate 1: Composited $uFrames1 unique DX12->DX11 zero-copy frames"
    Assert-True ($black1 -eq 0) "Gate 1: Zero black frames"
    Assert-True ($dxErr1 -eq 0) "Gate 1: Zero DX12 validation layer errors"
    Assert-True ($uiClicks -eq 10 -and $engClicks -eq 10) "Gate 5: Simultaneous WASD auto-repeat + 10 LMB clicks -> 100% delivered (ui=$uiClicks, eng=$engClicks)"

    Write-Output "`n=========================================="
    Write-Output "GATE 2: 30-Second Continuous Resize Stability (DX12 Validation ON)"
    Write-Output "=========================================="
    $eng2 = Start-EngineHost "--render --dx12-validation --size 1280x720 --fps 0"
    Start-Sleep -Milliseconds 1200
    $ed2 = Start-Editor "--stress-resize 30.0 --width 1280 --height 760"
    $ed2.WaitForExit(45000) | Out-Null
    $ed2Out = $ed2.StandardOutput.ReadToEnd()
    Write-Output $ed2Out
    $null = Stop-EngineHost $eng2

    $gens2 = [int](Parse-Metric $ed2Out "generations_seen")
    $black2 = [int](Parse-Metric $ed2Out "black_frames")
    $dxErr2 = [int](Parse-Metric $ed2Out "dx12_val_errs")
    $fps2 = [double](Parse-Metric $ed2Out "avg_editor_fps")

    Assert-True ($gens2 -ge 100) "Gate 2: Survived $gens2 shared-surface generation reallocations over 30s (avg $fps2 FPS)"
    Assert-True ($black2 -eq 0) "Gate 2: Zero black frames across 30s continuous resize"
    Assert-True ($dxErr2 -eq 0) "Gate 2: Zero DX12 validation errors across 30s continuous resize"

    Write-Output "`n=========================================="
    Write-Output "GATE 3 + GATE 4: Live Shader Hot-Reload (VRAM Persistence) & Process Restart Auto-Reconnect"
    Write-Output "=========================================="
    $eng3 = Start-EngineHost "--render --dx12-validation --size 1280x720 --fps 120"
    Start-Sleep -Milliseconds 1200
    $ed3 = Start-Editor "--auto-verify 10.0 --width 1280 --height 760"
    Start-Sleep -Milliseconds 1500

    # Gate 3: Live rebuild plugin_render with shader_v2 and hot-swap while BOTH processes run!
    $swShader = [System.Diagnostics.Stopwatch]::StartNew()
    cargo build -p plugin_render --features shader_v2 --quiet
    $eng3.StandardInput.WriteLine("x")
    $eng3.StandardInput.Flush()
    $swShader.Stop()
    Write-Output ("  Measured plugin_render shader_v2 build + trigger: {0:N1} ms" -f $swShader.Elapsed.TotalMilliseconds)
    Start-Sleep -Milliseconds 1500

    # Gate 4A: Kill engine_host mid-flight while editor_gpui stays alive, then restart a fresh engine_host!
    Assert-True (-not $ed3.HasExited) "Gate 4: editor_gpui survived plugin_render hot-reload"
    $null = Stop-EngineHost $eng3
    Start-Sleep -Milliseconds 600
    Assert-True (-not $ed3.HasExited) "Gate 4: editor_gpui stayed alive after engine_host terminated"

    $eng3b = Start-EngineHost "--render --dx12-validation --size 1280x720 --fps 120"
    $ed3.WaitForExit(15000) | Out-Null
    $ed3Out = $ed3.StandardOutput.ReadToEnd()
    Write-Output $ed3Out
    $null = Stop-EngineHost $eng3b

    # Restore default render_v1 plugin build
    cargo build -p plugin_render --quiet

    $shader3 = Parse-Metric $ed3Out "shader"
    $vramMb3 = [int](Parse-Metric $ed3Out "vram_mb")
    $vramCreates3 = [int](Parse-Metric $ed3Out "vram_creates")
    $reconnects3 = [int](Parse-Metric $ed3Out "reconnects")
    $dxErr3 = [int](Parse-Metric $ed3Out "dx12_val_errs")

    Assert-True ($swShader.Elapsed.TotalMilliseconds -lt 2500.0) "Gate 3: Shader rebuild+hot-swap fast ($([math]::Round($swShader.Elapsed.TotalMilliseconds,1)) ms)"
    Assert-True ($shader3 -eq "render_v2") "Gate 3: Live editor_gpui observed hot-reloaded shader='$shader3'"
    Assert-True ($vramMb3 -eq 256 -and $vramCreates3 -eq 1) "Gate 3: Host 256 MB VRAM pool untouched (vram_mb=$vramMb3, creation_count=$vramCreates3)"
    Assert-True ($reconnects3 -ge 1) "Gate 4: editor_gpui auto-reconnected after engine_host restart (reconnects=$reconnects3)"
    Assert-True ($dxErr3 -eq 0) "Gate 3/4: Zero DX12 validation errors across reload & restart"

    Write-Output "`n=========================================="
    Write-Output "GATE 4B: Verify editor_gpui native hot-reload (subsecond) compiles independently"
    Write-Output "=========================================="
    Push-Location "$repoRoot\editor"
    cargo check --features hot-reload --quiet
    $hrExit = $LASTEXITCODE
    Pop-Location
    Assert-True ($hrExit -eq 0) "Gate 4: editor_gpui --features hot-reload (gpui subsecond) compiles cleanly"

    Write-Output "`nALL POC-B GATES (1, 2, 3, 4, 5) PASSED!"
} finally {
    Get-Process editor_gpui,engine_host -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Remove-Item "$repoRoot\target\hot_shadow" -Recurse -Force -ErrorAction SilentlyContinue
    Remove-Item "D:\Projects\.tmp\poc_b_v1.png" -Force -ErrorAction SilentlyContinue
}
