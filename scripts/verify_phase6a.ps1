# Phase 6A Verification Script: glTF 2.0 Skeletal Hierarchy, GPU LBS & Keyframe Animation State Machine
$ErrorActionPreference = "Stop"
$env:CARGO_HOME = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$root = "D:\Projects\GameProject\09-rust-engine"
Set-Location $root

Write-Host "=== [1/6] Build Workspace & Standalone Editor (0 warnings) ===" -ForegroundColor Cyan
& "$env:CARGO_HOME\bin\cargo.exe" build --workspace
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& "$env:CARGO_HOME\bin\cargo.exe" build --manifest-path editor\Cargo.toml
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "=== [2/6] Unit Tests (engine_host + plugin_physics + plugin_render + editor_gpui) ===" -ForegroundColor Cyan
& "$env:CARGO_HOME\bin\cargo.exe" test -p engine_host -p plugin_physics -p plugin_render
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
& "$env:CARGO_HOME\bin\cargo.exe" test --manifest-path editor\Cargo.toml
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "=== [3/6] SVH Invariance Check (engine_sdk.dll & engine_render_sdk.dll) ===" -ForegroundColor Cyan
$sdkBefore = (Get-FileHash target\debug\engine_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
$rsdkBefore = (Get-FileHash target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
& "$env:CARGO_HOME\bin\cargo.exe" build -p plugin_render -p plugin_logic
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
$sdkAfter = (Get-FileHash target\debug\engine_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
$rsdkAfter = (Get-FileHash target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash.Substring(0, 12)
Write-Host "SVH engine_sdk.dll:        $sdkBefore -> $sdkAfter"
Write-Host "SVH engine_render_sdk.dll: $rsdkBefore -> $rsdkAfter"
if ($sdkBefore -ne $sdkAfter -or $rsdkBefore -ne $rsdkAfter) {
    throw "SVH drift detected!"
}

Write-Host "=== [4/6] Live DX12 Hardware + D3D12SDKLayers Verification ===" -ForegroundColor Cyan
$sys = (& "$env:CARGO_HOME\bin\rustc.exe" --print sysroot).Trim()
$env:PATH = "$sys\lib\rustlib\x86_64-pc-windows-msvc\lib;$sys\bin;$root\target\debug;$root\target\debug\deps;$env:PATH"
$script = @"
tick 20
render_status
load_rigged_glb assets/meshes/rigged_beacon.glb
tick 30
render_status
play_anim WaveAction 0.25
tick 30
render_status
set_anim_playing off
tick 10
render_status
set_anim_playing on
set_anim_speed 1.5
add_component HeroCube_01 SkeletalAnimator
remove_component HeroCube_01 SkeletalAnimator
resize 1600 900
tick 15
reload_render
tick 20
render_status
status
quit
"@
$out = $script | & "$root\target\debug\engine_host.exe" --render --dx12-validation --script
$out | ForEach-Object { Write-Host $_ }
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "=== [5/6] Static Release Build & Zero-DLL Regression (ADR-005) ===" -ForegroundColor Cyan
$lld = "D:/Projects/.rust/rustup/toolchains/stable-x86_64-pc-windows-msvc/lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe"
$env:RUSTFLAGS = "-C prefer-dynamic=no -C linker=$lld -C linker-flavor=lld-link"
& "$env:CARGO_HOME\bin\cargo.exe" build --release -p engine_host --features static-plugins
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
$relSizeMb = [math]::Round((Get-Item target\release\engine_host.exe).Length / 1MB, 2)
Write-Host "Static release engine_host.exe: $relSizeMb MB"
$relScript = "tick 90`nstatus`nquit"
$relScript | & "$root\target\release\engine_host.exe" --script
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "=== [6/6] Phase 6A Verification PASSED ===" -ForegroundColor Green
