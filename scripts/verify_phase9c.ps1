# Phase 9C (UE-Style Plugin Registry) + Phase 9B+ (On-Demand DX12 PNG Capture via CLI & MCP) E2E Verification
$ErrorActionPreference = "Stop"

$env:CARGO_HOME  = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH        = "D:\Projects\.rust\cargo\bin;$env:PATH"

$repo = Split-Path -Parent $PSScriptRoot
Set-Location $repo

Write-Host "[1/5] Workspace (incl. plugin_registry + png_capture + updated mcp_core/cli) & Editor unit tests..." -ForegroundColor Cyan
$wsOut = cargo test --workspace 2>&1
$wsOut | Write-Host
if ($LASTEXITCODE -ne 0) { throw "workspace cargo test failed" }
if (($wsOut | Out-String) -match "warning:") { throw "workspace test produced compiler warnings" }

$edOut = cargo test --manifest-path editor/Cargo.toml 2>&1
$edOut | Write-Host
if ($LASTEXITCODE -ne 0) { throw "editor cargo test failed" }
if (($edOut | Out-String) -match "warning:") { throw "editor test produced compiler warnings" }

Write-Host "[2/5] Verify SDK DLL SVH invariance..." -ForegroundColor Cyan
cargo build --workspace
if ($LASTEXITCODE -ne 0) { throw "workspace build failed" }
$sdkBefore  = (Get-FileHash target\debug\engine_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
$rsdkBefore = (Get-FileHash target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
cargo build -p engine_host
if ($LASTEXITCODE -ne 0) { throw "engine_host build failed" }
$sdkAfter  = (Get-FileHash target\debug\engine_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
$rsdkAfter = (Get-FileHash target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
if ($sdkBefore -ne $sdkAfter -or $rsdkBefore -ne $rsdkAfter) {
    throw "SDK SVH DRIFT: sdk $sdkBefore->$sdkAfter rsdk $rsdkBefore->$rsdkAfter"
}
Write-Host "    OK: engine_sdk.dll ($sdkAfter) & engine_render_sdk.dll ($rsdkAfter) SVH invariant." -ForegroundColor Green

$sysroot = (rustc --print sysroot).Trim()
$runPath = "$repo\target\debug;$repo\target\debug\deps;$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$env:PATH"
$tmpDir = "D:\Projects\.tmp\phase9c_e2e"
if (Test-Path $tmpDir) { Remove-Item -Recurse -Force $tmpDir }
New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null

$oldPath = $env:PATH
$env:PATH = $runPath
try {
    Write-Host "[3/5] Verify Phase 9C UE-Style Plugin CLI (list / validate / info)..." -ForegroundColor Cyan
    $plist = (& "$repo\target\debug\engine_host.exe" cli --json plugin list --dir "$repo\plugins" | Out-String).Trim() | ConvertFrom-Json
    if (-not $plist.ok -or $plist.data.count -lt 5) { throw "Expected >=5 plugins, got: $($plist | ConvertTo-Json -Compress)" }
    $order = $plist.data.load_order
    if ($order[0] -ne "plugin_render" -or $order[1] -ne "plugin_logic") {
        throw "Unexpected default topological load order: $($order -join ',')"
    }
    $pval = (& "$repo\target\debug\engine_host.exe" cli --json plugin validate --dir "$repo\plugins" | Out-String).Trim() | ConvertFrom-Json
    if (-not $pval.ok -or -not $pval.data.valid) { throw "plugin validate failed" }
    $pinfo = (& "$repo\target\debug\engine_host.exe" cli --json plugin info plugin_spatial_audio --dir "$repo\plugins" | Out-String).Trim() | ConvertFrom-Json
    if (-not $pinfo.ok -or $pinfo.data.loading_phase -ne "PostDefault") { throw "plugin info mismatch" }
    Write-Host "    OK: 5 UE-style *.plugin.ron manifests discovered & validated (default load order: $($order -join ' -> '))." -ForegroundColor Green

    Write-Host "[4/5] Verify Phase 9B+ Headless DX12 CLI capture + Live MCP viewport_capture & engine_list_plugins..." -ForegroundColor Cyan
    $cliPng = Join-Path $tmpDir "cli_starter_demo.png"
    $capRaw = (& "$repo\target\debug\engine_host.exe" cli --json capture --out "$cliPng" --template starter_demo --width 640 --height 360 --ticks 6 | Out-String).Trim()
    $capLine = ($capRaw -split "`r?`n" | Where-Object { $_.Trim().StartsWith("{") } | Select-Object -Last 1)
    $capJson = $capLine | ConvertFrom-Json
    if (-not $capJson.ok -or $capJson.data.dx12_val_errs -ne 0 -or $capJson.data.vram_creation_count -ne 1) {
        throw "CLI capture failed or DX12 validation error: $capLine"
    }
    if (-not (Test-Path $cliPng) -or (Get-Item $cliPng).Length -lt 50000) {
        throw "CLI PNG missing or too small: $cliPng"
    }
    $sig = [IO.File]::ReadAllBytes($cliPng)[0..7]
    if (($sig -join ',') -ne '137,80,78,71,13,10,26,10') { throw "Invalid PNG signature in $cliPng" }
    Write-Host "    OK: CLI DX12 capture 640x360 PNG ($($capJson.data.bytes) B, dx12_val_errs=0, vram_creation_count=1)." -ForegroundColor Green

    # Live MCP stdio <-> DX12 Named Pipe BRP: test 10 tools incl. viewport_capture & engine_list_plugins
    $pipeName = "\\.\pipe\rust_engine_mcp_9c_$([guid]::NewGuid().ToString('N').Substring(0,8))"
    $mcpCapDir = Join-Path $repo "captures"
    $mcpShotRel = "captures/_verify_mcp_9c.png"
    $mcpShotAbs = Join-Path $repo $mcpShotRel
    if (Test-Path $mcpShotAbs) { Remove-Item -Force $mcpShotAbs }

    $hostProc = Start-Process -FilePath "$repo\target\debug\engine_host.exe" `
        -ArgumentList @("--render", "--dx12-validation", "--size", "640x360", "--pipe", $pipeName) `
        -WorkingDirectory $repo -PassThru -WindowStyle Hidden
    try {
        Start-Sleep -Milliseconds 1200
        $mcpReqs = @(
            '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}',
            '{"jsonrpc":"2.0","id":2,"method":"tools/list"}',
            '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"engine_list_plugins","arguments":{}}}',
            '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"scene_spawn_entity","arguments":{"name":"McpCaptureCube","kind":"cube","pos":[0.0,0.6,0.0]}}}',
            '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"viewport_capture","arguments":{"rel_path":"captures/_verify_mcp_9c.png"}}}',
            '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"viewport_capture","arguments":{"rel_path":"../escape.png"}}}',
            '{"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"engine_get_profiler_stats","arguments":{}}}'
        ) -join "`n"

        $mcpOut = $mcpReqs | & "$repo\target\debug\engine_host.exe" mcp serve --project-root "$repo" --pipe "$pipeName" 2>&1
        $lines = @($mcpOut | Where-Object { $_ -and $_.ToString().Trim().StartsWith("{") })
        if ($lines.Count -lt 7) { throw "Expected 7 MCP responses, got $($lines.Count): $($mcpOut | Out-String)" }

        $rList = $lines[1] | ConvertFrom-Json
        if ($rList.result.tools.Count -ne 10) { throw "Expected 10 MCP tools, got $($rList.result.tools.Count)" }

        $rPlg = $lines[2] | ConvertFrom-Json
        $plgPayload = $rPlg.result.content[0].text | ConvertFrom-Json
        if ($plgPayload.count -lt 5) { throw "MCP engine_list_plugins expected >=5 plugins, got $($plgPayload.count)" }

        $rCap = $lines[4] | ConvertFrom-Json
        if ($rCap.result.isError) { throw "MCP viewport_capture returned error: $($rCap.result.content[0].text)" }
        $capPayload = $rCap.result.content[0].text | ConvertFrom-Json
        if (-not $capPayload.captured -or $capPayload.width -ne 640 -or $capPayload.height -ne 360) {
            throw "MCP viewport_capture payload invalid: $($rCap.result.content[0].text)"
        }
        if (-not (Test-Path $mcpShotAbs)) { throw "MCP captured PNG not found on disk" }

        $rEsc = $lines[5] | ConvertFrom-Json
        if (-not $rEsc.result.isError) { throw "MCP viewport_capture failed to reject ../escape.png" }

        $rProf = $lines[6] | ConvertFrom-Json
        $prof = $rProf.result.content[0].text | ConvertFrom-Json
        if ($prof.dx12_validation_errors -ne 0 -or $prof.vram_creation_count -ne 1) {
            throw "Live DX12 validation/VRAM gate failed after capture: $($rProf.result.content[0].text)"
        }
        Write-Host "    OK: Live MCP 10 tools + engine_list_plugins(5) + viewport_capture 640x360 ($($capPayload.bytes) B, dx12_val_errs=0, vram_creation_count=1) + ../escape.png rejected." -ForegroundColor Green
    } finally {
        if ($hostProc -and -not $hostProc.HasExited) { Stop-Process -Id $hostProc.Id -Force }
        if (Test-Path $mcpShotAbs) { Remove-Item -Force $mcpShotAbs }
        if ((Test-Path $mcpCapDir) -and ((Get-ChildItem $mcpCapDir).Count -eq 0)) { Remove-Item -Force $mcpCapDir }
    }
} finally {
    $env:PATH = $oldPath
    if (Test-Path $tmpDir) { Remove-Item -Recurse -Force $tmpDir }
}

Write-Host "[5/5] ADR-005 Static Release regression + static plugin CLI smoke..." -ForegroundColor Cyan
& 'C:\Program Files\PowerShell\7\pwsh.exe' -NoProfile -File "$repo\scripts\verify_phase3c_static.ps1"
if ($LASTEXITCODE -ne 0) { throw "verify_phase3c_static failed" }

$staticPlg = (& "$repo\target\release\engine_host.exe" cli --json plugin validate --dir "$repo\plugins" | Out-String).Trim() | ConvertFrom-Json
if (-not $staticPlg.ok -or $staticPlg.data.count -lt 5) { throw "static engine_host plugin validate failed" }

Write-Host "=== PHASE 9C (UE PLUGIN REGISTRY) + 9B+ (DX12 PNG CAPTURE CLI/MCP) ALL GATES PASS ===" -ForegroundColor Green
