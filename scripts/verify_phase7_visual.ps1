$ErrorActionPreference = "Stop"
$root = "D:\Projects\GameProject\09-rust-engine"
$outDir = "$root\docs\qa_v07"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null

$hostExe = "$root\target\release\engine_host.exe"
$editorExe = "$root\editor\target\release\editor_gpui.exe"

Add-Type -AssemblyName System.Drawing
Add-Type -AssemblyName System.Windows.Forms
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class WinCap {
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }

    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr hdcBlt, uint nFlags);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
}
"@
[WinCap]::SetProcessDPIAware() | Out-Null

function Capture-ProcessWindow($proc, $outPath, $waitMs) {
    $deadline = (Get-Date).AddSeconds(12)
    $hwnd = [IntPtr]::Zero
    while ((Get-Date) -lt $deadline) {
        $proc.Refresh()
        if ($proc.MainWindowHandle -ne [IntPtr]::Zero) {
            $hwnd = $proc.MainWindowHandle
            break
        }
        Start-Sleep -Milliseconds 150
    }
    if ($hwnd -eq [IntPtr]::Zero) {
        throw "Failed to find MainWindowHandle for PID $($proc.Id)"
    }
    [WinCap]::ShowWindow($hwnd, 9) | Out-Null
    Start-Sleep -Milliseconds $waitMs

    $rect = New-Object WinCap+RECT
    [WinCap]::GetWindowRect($hwnd, [ref]$rect) | Out-Null
    $w = [Math]::Max(1, $rect.Right - $rect.Left)
    $h = [Math]::Max(1, $rect.Bottom - $rect.Top)

    $bmp = New-Object System.Drawing.Bitmap($w, $h)
    $gfx = [System.Drawing.Graphics]::FromImage($bmp)
    $hdc = $gfx.GetHdc()
    # PrintWindow(PW_RENDERFULLCONTENT) works for DWM-composited GPUI here, but TRUE alone does not prove usable pixels.
    $ok = [WinCap]::PrintWindow($hwnd, $hdc, 2)
    $gfx.ReleaseHdc($hdc)
    $bmp.Save($outPath, [System.Drawing.Imaging.ImageFormat]::Png)
    # Reject blank/near-white captures (e.g. stale desktop frames) instead of silently accepting bad QA evidence.
    $sum = 0.0; $sumSq = 0.0; $n = 0
    for ($sy = 0; $sy -lt $h; $sy += 16) {
        for ($sx = 0; $sx -lt $w; $sx += 16) {
            $c = $bmp.GetPixel($sx, $sy)
            $l = 0.2126 * $c.R + 0.7152 * $c.G + 0.0722 * $c.B
            $sum += $l; $sumSq += $l * $l; $n++
        }
    }
    $mean = $sum / $n
    $sd = [Math]::Sqrt([Math]::Max(0.0, $sumSq / $n - $mean * $mean))
    $gfx.Dispose()
    $bmp.Dispose()
    Write-Host "[QA] Saved $outPath (${w}x${h}, PrintWindow=$ok, meanL=$([Math]::Round($mean,1)), sdL=$([Math]::Round($sd,1)))"
    if (-not $ok -or $n -lt 100 -or $mean -lt 5.0 -or $mean -gt 180.0 -or $sd -lt 5.0) {
        throw "Unusable capture at $outPath (PrintWindow=$ok, meanL=$mean, sdL=$sd); refocus window and rerun."
    }
}

Get-Process -Name "engine_host","editor_gpui" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
Start-Sleep -Milliseconds 300

$hostProc = Start-Process -FilePath $hostExe -ArgumentList "--render","--physics" -WorkingDirectory $root -PassThru -WindowStyle Hidden
Start-Sleep -Milliseconds 1200

try {
    $p1 = Start-Process -FilePath $editorExe -ArgumentList "--mode","hub","--width","1440","--height","900" -WorkingDirectory $root -PassThru
    Capture-ProcessWindow $p1 "$outDir\qa_01_project_hub.png" 2200
    Stop-Process -Id $p1.Id -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 400

    $p2 = Start-Process -FilePath $editorExe -ArgumentList "--mode","editor","--template","empty_3d","--width","1440","--height","900" -WorkingDirectory $root -PassThru
    Capture-ProcessWindow $p2 "$outDir\qa_02_level_editor_empty.png" 3200
    Stop-Process -Id $p2.Id -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 400

    $p3 = Start-Process -FilePath $editorExe -ArgumentList "--mode","editor","--template","empty_3d","--spawn-cube","--width","1440","--height","900" -WorkingDirectory $root -PassThru
    Capture-ProcessWindow $p3 "$outDir\qa_03_gizmo_cube.png" 3200
    Stop-Process -Id $p3.Id -Force -ErrorAction SilentlyContinue
    Start-Sleep -Milliseconds 400
}
finally {
    Get-Process -Name "editor_gpui" -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    if ($hostProc -and !$hostProc.HasExited) {
        Stop-Process -Id $hostProc.Id -Force -ErrorAction SilentlyContinue
    }
}
Write-Host "[QA] PrintWindow capture complete."
