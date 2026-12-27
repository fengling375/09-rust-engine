# Phase 11 Sprint D-3 Verification: UE-Style plugin_netcode (10th Plugin, v0.8.0 Milestone Closure)
$ErrorActionPreference = "Stop"

$env:CARGO_HOME  = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH        = "D:\Projects\.rust\cargo\bin;$env:PATH"

$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

Write-Host "[1/5] Workspace (incl. plugin_netcode 5 tests) & Editor unit tests (0 warnings)..." -ForegroundColor Cyan
$wsOut = cargo test --workspace 2>&1
$wsOut | Write-Host
if ($LASTEXITCODE -ne 0) { throw "workspace cargo test failed" }
if (($wsOut | Out-String) -match "warning:") { throw "workspace test produced compiler warnings" }

$edOut = cargo test --manifest-path editor/Cargo.toml 2>&1
$edOut | Write-Host
if ($LASTEXITCODE -ne 0) { throw "editor cargo test failed" }
if (($edOut | Out-String) -match "warning:") { throw "editor test produced compiler warnings" }

Write-Host "[2/5] Verify SDK DLL SVH invariance across workspace vs single-plugin rebuild..." -ForegroundColor Cyan
cargo build --workspace
if ($LASTEXITCODE -ne 0) { throw "workspace build failed" }
$sdkBefore  = (Get-FileHash target\debug\engine_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
$rsdkBefore = (Get-FileHash target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
cargo build -p plugin_netcode
if ($LASTEXITCODE -ne 0) { throw "plugin_netcode build failed" }
$sdkAfter  = (Get-FileHash target\debug\engine_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
$rsdkAfter = (Get-FileHash target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
if ($sdkBefore -ne $sdkAfter -or $rsdkBefore -ne $rsdkAfter) {
    throw "SDK SVH DRIFT: sdk $sdkBefore->$sdkAfter rsdk $rsdkBefore->$rsdkAfter"
}
Write-Host "    OK: engine_sdk.dll ($sdkAfter) & engine_render_sdk.dll ($rsdkAfter) SVH invariant." -ForegroundColor Green

Write-Host "[3/5] Verify 10 UE-style plugin manifests + live Dedicated Server replication & unload..." -ForegroundColor Cyan
$sysroot = (rustc --print sysroot).Trim()
$runPath = "$repo\target\debug;$repo\target\debug\deps;$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$env:PATH"
$oldPath = $env:PATH
$env:PATH = $runPath
try {
    $plist = (& "$repo\target\debug\engine_host.exe" cli --json plugin list --dir "$repo\plugins" | Out-String).Trim() | ConvertFrom-Json
    if (-not $plist.ok -or $plist.data.count -lt 10) {
        throw "Expected >= 10 UE plugins (incl. plugin_netcode), got $($plist.data.count)"
    }
    $pval = (& "$repo\target\debug\engine_host.exe" cli --json plugin validate --dir "$repo\plugins" | Out-String).Trim() | ConvertFrom-Json
    if (-not $pval.ok -or -not $pval.data.valid) { throw "10-plugin manifest validation failed" }

    $cmds = @(
        "toggle_netcode",
        "net_spawn_pair",
        "net_input 10 1.0 0.5",
        "tick 1",
        "net_status",
        "net_input 11 1.0 0.0",
        "tick 1",
        "net_status",
        "toggle_netcode",
        "tick 2",
        "quit"
    ) -join "`n"
    $netLog = $cmds | & "$repo\target\debug\engine_host.exe" --script 2>&1 | Out-String
    Write-Host $netLog
    if ($LASTEXITCODE -ne 0) { throw "engine_host plugin_netcode script failed" }

    $lines = @($netLog -split "`r?`n" | Where-Object { $_ -match '^\[NET_STATUS\]' })
    if ($lines.Count -lt 2) { throw "Expected 2 [NET_STATUS] lines, got $($lines.Count)" }
    if ($lines[0] -notmatch 'entities=2' -or $lines[0] -notmatch 'ack=10' -or $lines[0] -notmatch 'srv=\(1\.10,0\.00,2\.05\)') {
        throw "Unexpected tick 1 netcode status: $($lines[0])"
    }
    if ($lines[1] -notmatch 'ack=11' -or $lines[1] -notmatch 'srv=\(1\.20,0\.00,2\.05\)' -or $lines[1] -notmatch 'proxy=\(1\.10,0\.00,2\.05\)') {
        throw "Unexpected tick 2 netcode status: $($lines[1])"
    }
    if ($netLog -notmatch '\[plugin_netcode\] Unloaded cleanly') {
        throw "Expected clean plugin_netcode unload"
    }
    Write-Host "    OK: 10 UE plugins validated; live Dedicated Server replication + proxy interpolation + clean unload PASS." -ForegroundColor Green
} finally {
    $env:PATH = $oldPath
}

Write-Host "[4/5] ADR-005 Static Release regression (all 10 plugins statically linked, 0 external DLLs)..." -ForegroundColor Cyan
& 'C:\Program Files\PowerShell\7\pwsh.exe' -NoProfile -File "$repo\scripts\verify_phase3c_static.ps1"
if ($LASTEXITCODE -ne 0) { throw "verify_phase3c_static failed" }

Write-Host "[5/5] Verify v0.8.0 Editor Static Release & Installer crate compile check (0 warnings; does NOT emit final .exe installer)..." -ForegroundColor Cyan
$lld = "D:/Projects/.rust/rustup/toolchains/stable-x86_64-pc-windows-msvc/lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe"
$env:RUSTFLAGS = "-C prefer-dynamic=no -C linker=$lld -C linker-flavor=lld-link"
$edRel = cargo build --release -j 4 --manifest-path editor\Cargo.toml 2>&1
$edRel | Write-Host
if ($LASTEXITCODE -ne 0) { throw "editor static release build failed" }
if (($edRel | Out-String) -match "warning:") { throw "editor static release produced compiler warnings" }
$instChk = cargo check --release --manifest-path packaging\installer\Cargo.toml 2>&1
$instChk | Write-Host
if ($LASTEXITCODE -ne 0) { throw "packaging/installer cargo check failed" }
if (($instChk | Out-String) -match "warning:") { throw "packaging/installer produced compiler warnings" }

$hostMb = [math]::Round((Get-Item target\release\engine_host.exe).Length / 1MB, 2)
$edMb   = [math]::Round((Get-Item editor\target\release\editor_gpui.exe).Length / 1MB, 2)
Write-Host "    OK: Packaging payloads ready — engine_host.exe ($hostMb MB, 0 DLL) + editor_gpui.exe ($edMb MB) + installer crate check PASS." -ForegroundColor Green
Write-Host "=== PHASE 11 SPRINT D-3 (v0.8.0 · 10 UE PLUGINS · PACKAGING READY) ALL GATES PASS ===" -ForegroundColor Green
