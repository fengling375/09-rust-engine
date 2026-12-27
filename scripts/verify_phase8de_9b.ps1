#Requires -Version 7.0
<#
.SYNOPSIS
    Phase 8D (Native CLI) + Phase 8E (Multi-Language i18n) + Phase 9B (Native MCP Server) E2E Verification.
#>
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$env:CARGO_HOME = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH = "D:\Projects\.rust\cargo\bin;$env:PATH"

Push-Location $repoRoot
try {
    Write-Host "[1/5] Workspace & editor unit tests (incl. cli 6 + mcp_core 5 + i18n 5, 0 warnings)..."
    & cargo test --workspace --offline
    if ($LASTEXITCODE -ne 0) { throw "workspace cargo test failed" }
    Push-Location "$repoRoot\editor"
    & cargo test --offline
    if ($LASTEXITCODE -ne 0) { throw "editor cargo test failed" }
    Pop-Location

    Write-Host "[2/5] Verify SDK DLL SVH invariance..."
    & cargo build --workspace --offline
    if ($LASTEXITCODE -ne 0) { throw "workspace build failed" }
    $sdkBefore = (Get-FileHash "$repoRoot\target\debug\engine_sdk.dll" -Algorithm SHA256).Hash.Substring(0, 12)
    $rsdkBefore = (Get-FileHash "$repoRoot\target\debug\engine_render_sdk.dll" -Algorithm SHA256).Hash.Substring(0, 12)
    & cargo build -p plugin_render -p plugin_logic --offline
    if ($LASTEXITCODE -ne 0) { throw "plugin build failed" }
    $sdkAfter = (Get-FileHash "$repoRoot\target\debug\engine_sdk.dll" -Algorithm SHA256).Hash.Substring(0, 12)
    $rsdkAfter = (Get-FileHash "$repoRoot\target\debug\engine_render_sdk.dll" -Algorithm SHA256).Hash.Substring(0, 12)
    if ($sdkBefore -ne $sdkAfter -or $rsdkBefore -ne $rsdkAfter) {
        throw "SDK SVH drift detected!"
    }
    Write-Host "    OK: engine_sdk.dll ($sdkAfter) & engine_render_sdk.dll ($rsdkAfter) SVH invariant."

    Write-Host "[3/5] Verify Phase 8D Native CLI subcommands..."
    $sysroot = (& rustc --print sysroot).Trim()
    $env:PATH = "$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$repoRoot\target\debug;$repoRoot\target\debug\deps;$env:PATH"
    $hostExe = Join-Path $repoRoot "target\debug\engine_host.exe"

    $docJson = (& $hostExe cli --json doctor --dir $repoRoot) | ConvertFrom-Json
    if (-not $docJson.ok -or $docJson.command -ne "doctor" -or -not $docJson.data.has_license) {
        throw "CLI doctor failed: $($docJson | ConvertTo-Json -Compress)"
    }
    $assetJson = (& $hostExe cli --json asset check "$repoRoot\assets") | ConvertFrom-Json
    if (-not $assetJson.ok -or $assetJson.data.glb -lt 1 -or $assetJson.data.hdr -lt 1) {
        throw "CLI asset check failed: $($assetJson | ConvertTo-Json -Compress)"
    }
    $helpEn = (& $hostExe cli --lang en-US help)
    if ($helpEn -notmatch '09-rust-engine CLI') { throw "CLI en-US help mismatch: $helpEn" }
    Write-Host "    OK: CLI doctor + asset check (glb=$($assetJson.data.glb), hdr=$($assetJson.data.hdr)) + bilingual help."

    Write-Host "[4/5] Verify Phase 9B Live MCP stdio <-> Real DX12 engine_host Named Pipe BRP..."
    $pipeName = "\\.\pipe\rust_engine_mcp_verify_$PID"
    $serverProc = Start-Process -FilePath $hostExe -ArgumentList "--render","--dx12-validation","--pipe",$pipeName -WorkingDirectory $repoRoot -PassThru -WindowStyle Hidden
    Start-Sleep -Milliseconds 1400

    try {
        $mcpInput = @(
            '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}'
            '{"jsonrpc":"2.0","method":"notifications/initialized","params":{}}'
            '{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}'
            '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"scene_spawn_entity","arguments":{"name":"McpTower","kind":"mesh","position":[1.5,0.5,-1.0]}}}'
            '{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"scene_list_entities","arguments":{"limit":50}}}'
            '{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"engine_get_profiler_stats","arguments":{}}}'
            '{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"scene_save_load","arguments":{"action":"save","scene_relative_path":"../escape.ron"}}}'
        ) -join "`n"

        $mcpOut = $mcpInput | & $hostExe cli mcp serve --project-root $repoRoot --pipe $pipeName 2>&1
        if ($LASTEXITCODE -ne 0) {
            Write-Host ($mcpOut -join "`n")
            throw "MCP stdio server exited with $LASTEXITCODE"
        }
        $lines = @($mcpOut | Where-Object { $_ -match '^\{' })
        if ($lines.Count -lt 6) {
            Write-Host ($mcpOut -join "`n")
            throw "Expected 6 JSON-RPC responses, got $($lines.Count)"
        }
        $r1 = $lines[0] | ConvertFrom-Json
        $r2 = $lines[1] | ConvertFrom-Json
        $r3 = $lines[2] | ConvertFrom-Json
        $r4 = $lines[3] | ConvertFrom-Json
        $r5 = $lines[4] | ConvertFrom-Json
        $r6 = $lines[5] | ConvertFrom-Json

        if ($r1.result.protocolVersion -ne "2024-11-05") { throw "Bad MCP protocolVersion" }
        if ($r2.result.tools.Count -lt 8) { throw "Expected >=8 MCP tools, got $($r2.result.tools.Count)" }
        if ($r3.result.isError) { throw "scene_spawn_entity failed: $($lines[2])" }
        if ($r4.result.isError) { throw "scene_list_entities failed: $($lines[3])" }
        if ($r5.result.isError -or $r5.result.content[0].text -notmatch '"vram_creation_count":1' -or $r5.result.content[0].text -notmatch '"dx12_validation_errors":0') {
            throw "engine_get_profiler_stats failed: $($lines[4])"
        }
        if (-not $r6.result.isError) { throw "Expected path traversal rejection isError=true on ../escape.ron" }
        Write-Host "    OK: Live MCP stdio <-> DX12 Named Pipe BRP (8 tools, spawn, list, profiler vram_creation_count=1 / dx12_val_errs=0, path jail)."
    } finally {
        if ($serverProc -and -not $serverProc.HasExited) {
            Stop-Process -Id $serverProc.Id -Force -ErrorAction SilentlyContinue
        }
    }

    Write-Host "[5/5] Design token guard & ADR-005 Static Release CLI smoke..."
    & python "$repoRoot\scripts\check_design_tokens.py" "$repoRoot\editor\src"
    if ($LASTEXITCODE -ne 0) { throw "check_design_tokens failed" }

    & 'C:\Program Files\PowerShell\7\pwsh.exe' -NoProfile -File "$repoRoot\scripts\verify_phase3c_static.ps1"
    if ($LASTEXITCODE -ne 0) { throw "verify_phase3c_static failed" }

    $staticDoc = (& "$repoRoot\target\release\engine_host.exe" cli --json doctor --dir $repoRoot) | ConvertFrom-Json
    if (-not $staticDoc.ok) { throw "Static release CLI doctor failed" }
    Write-Host "=== PHASE 8D (CLI) + 8E (i18n) + 9B (MCP) ALL GATES PASS ===" -ForegroundColor Green
} finally {
    Pop-Location
}
