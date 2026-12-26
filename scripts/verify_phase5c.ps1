$ErrorActionPreference = "Stop"

$env:CARGO_HOME = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH = "$env:CARGO_HOME\bin;$env:PATH"

$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

function Assert-True($cond, $msg) {
    if (-not $cond) { throw "ASSERT FAILED: $msg" }
    Write-Host "  [PASS] $msg" -ForegroundColor Green
}

Write-Host "=== [Phase 5C] 1/5 Build workspace & standalone editor_gpui (0 warnings) ===" -ForegroundColor Cyan
Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
$wsOut = cargo build --workspace 2>&1
Assert-True ($LASTEXITCODE -eq 0) "workspace build succeeded"
Assert-True (-not (($wsOut | Out-String) -match "(?m)^warning:")) "workspace build 0 warnings"
$edOut = cargo build --manifest-path editor/Cargo.toml 2>&1
Assert-True ($LASTEXITCODE -eq 0) "editor_gpui build succeeded"
Assert-True (-not (($edOut | Out-String) -match "(?m)^warning:")) "editor_gpui build 0 warnings"

Write-Host "`n=== [Phase 5C] 2/5 Unit tests (hdr_loader, plugin_render CSM, editor assets_panel) ===" -ForegroundColor Cyan
cargo test -p engine_host hdr_loader::tests
Assert-True ($LASTEXITCODE -eq 0) "engine_host hdr_loader::tests passed"
cargo test -p plugin_render
Assert-True ($LASTEXITCODE -eq 0) "plugin_render tests passed"
cargo test --manifest-path editor/Cargo.toml assets_panel::tests
Assert-True ($LASTEXITCODE -eq 0) "editor assets_panel::tests passed"

Write-Host "`n=== [Phase 5C] 3/5 SVH SHA256 invariance check ===" -ForegroundColor Cyan
$sdkHash1 = (Get-FileHash "$root\target\debug\engine_sdk.dll" -Algorithm SHA256).Hash
$rsdkHash1 = (Get-FileHash "$root\target\debug\engine_render_sdk.dll" -Algorithm SHA256).Hash
cargo build -p plugin_render -p plugin_logic
Assert-True ($LASTEXITCODE -eq 0) "plugin-only rebuild succeeded"
$sdkHash2 = (Get-FileHash "$root\target\debug\engine_sdk.dll" -Algorithm SHA256).Hash
$rsdkHash2 = (Get-FileHash "$root\target\debug\engine_render_sdk.dll" -Algorithm SHA256).Hash
Assert-True ($sdkHash1 -eq $sdkHash2) "engine_sdk.dll SHA256 invariant ($($sdkHash2.Substring(0,12)))"
Assert-True ($rsdkHash1 -eq $rsdkHash2) "engine_render_sdk.dll SHA256 invariant ($($rsdkHash2.Substring(0,12)))"

Write-Host "`n=== [Phase 5C] 4/5 Live DX12 Hardware Verification (3-Cascade CSM + HDR IBL + Hot-Reload) ===" -ForegroundColor Cyan
$sysroot = (rustc --print sysroot).Trim()
$env:PATH = "$sysroot\lib\rustlib\x86_64-pc-windows-msvc\lib;$sysroot\bin;$root\target\debug;$root\target\debug\deps;" + $env:PATH

$cmds = @(
    "tick 8",
    "render_status",
    "load_hdr_env assets/env/studio_sky.hdr",
    "tick 8",
    "render_status",
    "set_ibl 1.65",
    "tick 6",
    "render_status",
    "resize 1600 900",
    "tick 6",
    "render_status",
    "reload_render",
    "tick 8",
    "render_status",
    "quit"
) -join "`n"

$out = $cmds | & "$root\target\debug\engine_host.exe" --render --dx12-validation --script 2>&1
$exitCode = $LASTEXITCODE
$out | ForEach-Object { Write-Host "  $_" }
Assert-True ($exitCode -eq 0) "engine_host exited cleanly (code $exitCode)"

Write-Host "`n=== [Phase 5C] 5/5 Assertions ===" -ForegroundColor Cyan
$joined = ($out | Out-String)
Assert-True ($joined -match '\[OK\] load_hdr_env path=assets/env/studio_sky\.hdr') "HDR environment loaded"
Assert-True ($joined -match '\[OK\] set_ibl intensity=1\.65') "IBL intensity updated to 1.65"

$renderLines = @($out | Where-Object { $_ -match '^\[RENDER_STATUS\]' })
Assert-True ($renderLines.Count -ge 5) "Captured 5 [RENDER_STATUS] lines"
foreach ($rl in $renderLines) {
    Assert-True ($rl -match 'dx12_val_errs=0\b') "DX12 validation errors = 0"
    Assert-True ($rl -match 'vram_creation_count=1\b') "VRAM creation count = 1"
    Assert-True ($rl -match 'csm_cascades=3\b') "3-cascade CSM active"
}
Assert-True ($renderLines[0] -match 'hdr_env=off ibl=1\.00\b') "Initial state hdr_env=off ibl=1.00"
Assert-True ($renderLines[1] -match 'textures=3\b.*hdr_env=on ibl=1\.00\b') "HDR env loaded (textures=3, hdr_env=on)"
Assert-True ($renderLines[2] -match 'hdr_env=on ibl=1\.65\b') "IBL intensity 1.65 reflected in telemetry"
Assert-True ($renderLines[3] -match 'size=1600x900\b.*gen=2\b.*hdr_env=on ibl=1\.65\b') "Resize 1600x900 preserved HDR env"
Assert-True ($renderLines[4] -match 'render_reloads=1\b.*csm_cascades=3 hdr_env=on ibl=1\.65\b') "CSM + HDR IBL survived live render hot-reload"
Assert-True (Test-Path "$root\assets\env\studio_sky.hdr") "Procedural studio_sky.hdr generated on disk"

Write-Host "`n[RESULT] Phase 5C Verification: ALL PASS" -ForegroundColor Green
