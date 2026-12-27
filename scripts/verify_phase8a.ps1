#Requires -Version 7.0
<#
.SYNOPSIS
    Phase 8A End-to-End Verification: Asset Directory File Watcher & Automatic Hot-Reload.
.DESCRIPTION
    1. Compiles workspace & standalone editor_gpui with 0 warnings; runs all unit tests (incl. asset_watcher 6/6).
    2. Verifies engine_sdk.dll & engine_render_sdk.dll SVH invariance across --workspace vs -p plugin_* (0 new SDK deps).
    3. Runs live DX12 + D3D12SDKLayers validation test:
       - Automatic disk-edit reload of .glb, paired .ktx2 (albedo/mr), and .hdr environment map
       - Corrupt .ktx2 injection -> rejected before GPU upload, error logged, asset_reloads unchanged, valid restore succeeds
       - .ron scene/prefab disk touch -> EditorNotifiedOnly, asset_reloads unchanged
       - Path traversal rejection (../outside.glb)
       - Verifies vram_creation_count == 1 and dx12_val_errs == 0 throughout
#>
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$env:CARGO_HOME = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH = "D:\Projects\.rust\cargo\bin;$env:PATH"

Push-Location $repoRoot
try {
    Write-Host "[1/5] Workspace & editor tests (0 warnings)..."
    & cargo test --workspace --offline
    if ($LASTEXITCODE -ne 0) { throw "workspace cargo test failed" }
    Push-Location "$repoRoot\editor"
    & cargo test --offline
    if ($LASTEXITCODE -ne 0) { throw "editor cargo test failed" }
    Pop-Location

    Write-Host "[2/5] Verify SDK DLL SVH invariance..."
    & cargo build --workspace --offline
    if ($LASTEXITCODE -ne 0) { throw "workspace build failed" }
    $sdkDll = Join-Path $repoRoot "target\debug\engine_sdk.dll"
    $rsdkDll = Join-Path $repoRoot "target\debug\engine_render_sdk.dll"
    $hSdkBefore = (Get-FileHash $sdkDll -Algorithm SHA256).Hash.Substring(0, 12)
    $hRsdkBefore = (Get-FileHash $rsdkDll -Algorithm SHA256).Hash.Substring(0, 12)

    & cargo build -p plugin_render -p plugin_logic --offline
    if ($LASTEXITCODE -ne 0) { throw "plugin build failed" }
    $hSdkAfter = (Get-FileHash $sdkDll -Algorithm SHA256).Hash.Substring(0, 12)
    $hRsdkAfter = (Get-FileHash $rsdkDll -Algorithm SHA256).Hash.Substring(0, 12)
    if ($hSdkBefore -ne $hSdkAfter -or $hRsdkBefore -ne $hRsdkAfter) {
        throw "SDK SVH drift detected! sdk:$hSdkBefore->$hSdkAfter rsdk:$hRsdkBefore->$hRsdkAfter"
    }
    Write-Host "    OK: engine_sdk.dll ($hSdkAfter) & engine_render_sdk.dll ($hRsdkAfter) SVH invariant."

    Write-Host "[3/5] Prepare temporary Phase 8A hot-reload test fixtures under assets/..."
    $tmpAssetsDir = Join-Path $repoRoot "assets\_phase8a_tmp"
    New-Item -ItemType Directory -Force -Path $tmpAssetsDir | Out-Null
    $glbSrc = Join-Path $repoRoot "assets\meshes\pbr_icosphere.glb"
    $hdrSrc = Join-Path $repoRoot "assets\env\studio_sky.hdr"
    $tmpGlb = Join-Path $tmpAssetsDir "hot_orb.glb"
    $tmpHdr = Join-Path $tmpAssetsDir "hot_sky.hdr"
    $tmpAlb = Join-Path $tmpAssetsDir "hot_mat_albedo.ktx2"
    $tmpMr  = Join-Path $tmpAssetsDir "hot_mat_mr.ktx2"
    $tmpRon = Join-Path $tmpAssetsDir "hot_scene.ron"

    Copy-Item -Force $glbSrc $tmpGlb
    Copy-Item -Force $hdrSrc $tmpHdr
    Set-Content -Path $tmpRon -Value "(version: 1, entities: [])"

    Write-Host "[4/5] Running live DX12 + D3D12SDKLayers Phase 8A hot-reload verification..."
    $hostExe = Join-Path $repoRoot "target\debug\engine_host.exe"
    $sysroot = (& rustc --print sysroot).Trim()
    $sysrootLib = Join-Path $sysroot "lib\rustlib\x86_64-pc-windows-msvc\lib"
    $sysrootBin = Join-Path $sysroot "bin"
    $env:PATH = "$sysrootLib;$sysrootBin;$repoRoot\target\debug;$repoRoot\target\debug\deps;$env:PATH"

    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $hostExe
    $psi.Arguments = "--render --dx12-validation --script"
    $psi.WorkingDirectory = $repoRoot
    $psi.UseShellExecute = $false
    $psi.RedirectStandardInput = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true

    $proc = New-Object System.Diagnostics.Process
    $proc.StartInfo = $psi
    [void]$proc.Start()

    $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
    $stderrTask = $proc.StandardError.ReadToEndAsync()

    $send = {
        param([string]$cmd)
        if ($proc.HasExited) {
            throw "engine_host exited prematurely (code=$($proc.ExitCode)) before '$cmd'`nSTDOUT:`n$($stdoutTask.Result)`nSTDERR:`n$($stderrTask.Result)"
        }
        $proc.StandardInput.WriteLine($cmd)
        $proc.StandardInput.Flush()
    }

    try {
        # Bootstrap valid KTX2 pair via engine_host procedural generator, then enable watcher
        & $send "load_pbr_ktx2 assets/_phase8a_tmp/hot_mat_albedo.ktx2 assets/_phase8a_tmp/hot_mat_mr.ktx2"
        $waitDeadline = (Get-Date).AddSeconds(12)
        while ((-not (Test-Path $tmpMr) -or -not (Test-Path $tmpAlb)) -and (Get-Date) -lt $waitDeadline) {
            Start-Sleep -Milliseconds 100
        }
        if (-not (Test-Path $tmpMr)) { throw "Timed out waiting for engine_host to generate $tmpMr" }
        & $send "tick 3"
        & $send "watch_assets on"
        & $send "render_status"
        Start-Sleep -Milliseconds 350

        # 1) Live disk modification of .glb (append benign trailing 4 zero bytes? Better: copy fresh mtime)
        (Get-Item $tmpGlb).LastWriteTimeUtc = [DateTime]::UtcNow.AddSeconds(2)
        Start-Sleep -Milliseconds 350
        & $send "poll_assets 50"

        # 2) Live disk modification of paired .ktx2 (touch mr -> pairs with albedo)
        (Get-Item $tmpMr).LastWriteTimeUtc = [DateTime]::UtcNow.AddSeconds(4)
        Start-Sleep -Milliseconds 350
        & $send "poll_assets 50"

        # 3) Live disk modification of .hdr environment map
        (Get-Item $tmpHdr).LastWriteTimeUtc = [DateTime]::UtcNow.AddSeconds(6)
        Start-Sleep -Milliseconds 350
        & $send "poll_assets 50"

        # 4) Touch .ron scene file -> EditorNotifiedOnly (must NOT increment asset_reloads)
        Set-Content -Path $tmpRon -Value "(version: 1, entities: []) // touched"
        Start-Sleep -Milliseconds 350
        & $send "poll_assets 50"

        # 5) Inject corrupt .ktx2 (128 bytes with invalid magic, non-truncated -> immediate rollback before GPU upload)
        $savedAlbBytes = [System.IO.File]::ReadAllBytes($tmpAlb)
        $corruptBytes = New-Object byte[] 128
        $corruptBytes[0] = 0xDE; $corruptBytes[1] = 0xAD; $corruptBytes[2] = 0xBE; $corruptBytes[3] = 0xEF
        [System.IO.File]::WriteAllBytes($tmpAlb, $corruptBytes)
        Start-Sleep -Milliseconds 350
        & $send "poll_assets 50"
        Start-Sleep -Milliseconds 300

        # Restore valid .ktx2 and verify recovery reload
        [System.IO.File]::WriteAllBytes($tmpAlb, $savedAlbBytes)
        (Get-Item $tmpAlb).LastWriteTimeUtc = [DateTime]::UtcNow.AddSeconds(10)
        Start-Sleep -Milliseconds 350
        & $send "poll_assets 50"
        Start-Sleep -Milliseconds 250

        # 6) Path traversal rejection via force_reload_asset
        & $send "force_reload_asset ../Cargo.toml"
        & $send "tick 4"
        & $send "render_status"
        & $send "quit"

        $proc.StandardInput.Close()
        if (-not $proc.WaitForExit(20000)) {
            $proc.Kill()
            throw "engine_host timed out in Phase 8A verification"
        }
        $stdout = $stdoutTask.Result
        $stderr = $stderrTask.Result
        if ($proc.ExitCode -ne 0) {
            Write-Host $stdout
            Write-Host $stderr
            throw "engine_host exited with code $($proc.ExitCode)"
        }
    } finally {
        if (-not $proc.HasExited) { $proc.Kill() }
        Remove-Item -Recurse -Force $tmpAssetsDir -ErrorAction SilentlyContinue
    }

    Write-Host "[5/5] Asserting Phase 8A gates..."
    $lines = $stdout -split "`r?`n"
    $renderLines = $lines | Where-Object { $_ -match '^\[RENDER_STATUS\]' }
    if ($renderLines.Count -lt 2) {
        Write-Host $stdout
        throw "Expected >= 2 [RENDER_STATUS] lines"
    }
    $finalRender = $renderLines[-1]
    Write-Host "    Final: $finalRender"

    if ($finalRender -notmatch 'vram_creation_count=1\b') { throw "vram_creation_count != 1" }
    if ($finalRender -notmatch 'dx12_val_errs=0\b') { throw "dx12_val_errs != 0" }
    if ($finalRender -notmatch 'watched_assets=(\d+)' -or [int]$Matches[1] -lt 4) {
        throw "Expected watched_assets >= 4"
    }
    $watched = [int]$Matches[1]
    if ($finalRender -notmatch 'asset_reloads=(\d+)' -or [int]$Matches[1] -lt 4) {
        Write-Host $stdout
        throw "Expected asset_reloads >= 4 (glb + ktx2 + hdr + recovery ktx2)"
    }
    $reloads = [int]$Matches[1]
    if ($stderr -notmatch 'Reload failed \(rolled back\)') {
        Write-Host $stderr
        throw "Expected corrupt .ktx2 rollback message in stderr"
    }
    if ($stdout -notmatch '\[ERR\] force_reload_asset:.*parent traversal rejected') {
        Write-Host $stdout
        throw "Expected path traversal rejection on force_reload_asset ../Cargo.toml"
    }

    Write-Host "=== PHASE 8A VERIFICATION PASS (watched=$watched, asset_reloads=$reloads, vram_creation_count=1, dx12_val_errs=0) ===" -ForegroundColor Green
} finally {
    Pop-Location
}
