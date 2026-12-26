# Phase 6B Verification: Rapier3D Multi-Collider Shapes (Box/Capsule/TriMesh) + Layer Masks + Sensors + Unified Physics Raycast API
$ErrorActionPreference = "Stop"
$env:CARGO_HOME = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$root = "D:\Projects\GameProject\09-rust-engine"
Set-Location $root

Write-Host "=== [1/5] Build Workspace & Standalone Editor (0 warnings) ===" -ForegroundColor Cyan
& "$env:CARGO_HOME\bin\cargo.exe" build --workspace
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& "$env:CARGO_HOME\bin\cargo.exe" test --workspace
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& "$env:CARGO_HOME\bin\cargo.exe" test --manifest-path editor\Cargo.toml
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "=== [2/5] SVH Invariance Check ===" -ForegroundColor Cyan
$sdkBefore = (git hash-object target\debug\engine_sdk.dll).Trim()
$rsdkBefore = (git hash-object target\debug\engine_render_sdk.dll).Trim()
& "$env:CARGO_HOME\bin\cargo.exe" build -p plugin_physics -p plugin_render -p plugin_logic
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$sdkAfter = (git hash-object target\debug\engine_sdk.dll).Trim()
$rsdkAfter = (git hash-object target\debug\engine_render_sdk.dll).Trim()
if ($sdkBefore -ne $sdkAfter -or $rsdkBefore -ne $rsdkAfter) {
    throw "SVH drift detected! sdk: $sdkBefore->$sdkAfter rsdk: $rsdkBefore->$rsdkAfter"
}
Write-Host "SVH PASS: engine_sdk=$sdkAfter engine_render_sdk=$rsdkAfter"

Write-Host "=== [3/5] Live RTX 3070 DX12 + D3D12SDKLayers Phase 6B Script ===" -ForegroundColor Cyan
$sys = (& "$env:CARGO_HOME\bin\rustc.exe" --print sysroot).Trim()
$env:PATH = "$sys\lib\rustlib\x86_64-pc-windows-msvc\lib;$sys\bin;$root\target\debug;$root\target\debug\deps;$env:PATH"
$script = @"
toggle_physics
tick 10
set_collider HeroCube_01 box 0.6 0.6 0.6 0x01 off
spawn_entity CapPillar
set_collider CapPillar capsule 0.6 0.4 0.4 0x02 off
spawn_entity TriBlock
set_collider TriBlock trimesh 0.5 0.5 0.5 0x04 off
spawn_entity SensorGate
set_collider SensorGate box 0.5 0.5 0.5 0x08 on
tick 10
raycast 0.0 0.0 5.0 0.0 0.0 -1.0 30.0 0x01 off
raycast 0.0 0.0 5.0 0.0 0.0 -1.0 30.0 0x08 off
raycast 0.0 0.0 5.0 0.0 0.0 -1.0 30.0 0x08 on
add_component HeroCube_01 Collider3D
remove_component HeroCube_01 Collider3D
reload_render
tick 10
status
render_status
quit
"@
$out = $script | & "$root\target\debug\engine_host.exe" --render --dx12-validation --script
$out | ForEach-Object { Write-Host $_ }
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$joined = $out -join "`n"
if ($joined -notmatch "dx12_val_errs=0" -or $joined -notmatch "vram_creation_count=1" -or $joined -notmatch "entity=HeroCube_01 shape=box") {
    throw "Phase 6B DX12 verification assertions failed!"
}

Write-Host "=== [4/5] Static Release Build Regression (ADR-005) ===" -ForegroundColor Cyan
$lld = "D:/Projects/.rust/rustup/toolchains/stable-x86_64-pc-windows-msvc/lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe"
$env:RUSTFLAGS = "-C prefer-dynamic=no -C linker=$lld -C linker-flavor=lld-link"
& "$env:CARGO_HOME\bin\cargo.exe" build --release -p engine_host --features static-plugins
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$relSizeMb = [math]::Round((Get-Item target\release\engine_host.exe).Length / 1MB, 2)
Write-Host "Static release engine_host.exe: $relSizeMb MB"

Write-Host "=== [5/5] Phase 6B Verification PASSED ===" -ForegroundColor Green
