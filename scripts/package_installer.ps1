# Package 09-rust-engine Windows Installer (.exe) via pure-Rust zero-DLL self-extractor
$ErrorActionPreference = "Stop"
$env:CARGO_HOME = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$root = "D:\Projects\GameProject\09-rust-engine"
Set-Location $root

$lld = "D:/Projects/.rust/rustup/toolchains/stable-x86_64-pc-windows-msvc/lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe"
$env:RUSTFLAGS = "-C prefer-dynamic=no -C linker=$lld -C linker-flavor=lld-link"

Write-Host "=== [1/4] Build ADR-005 Static Release engine_host.exe ===" -ForegroundColor Cyan
& "$env:CARGO_HOME\bin\cargo.exe" build --release -j 4 -p engine_host --features static-plugins
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "=== [2/4] Build Static Release editor_gpui.exe (zero std-*.dll) ===" -ForegroundColor Cyan
& "$env:CARGO_HOME\bin\cargo.exe" build --release -j 4 --manifest-path editor\Cargo.toml
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

Write-Host "=== [3/4] Build Standalone Pure-Rust Win32 GUI Installer (.exe) ===" -ForegroundColor Cyan
New-Item -ItemType Directory -Force -Path "$root\dist" | Out-Null
& "$env:CARGO_HOME\bin\cargo.exe" build --release -j 4 --manifest-path packaging\installer\Cargo.toml
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$installer = "$root\dist\09-rust-engine-setup-v0.6.0.exe"
Copy-Item -Force "$root\packaging\installer\target\release\engine_installer.exe" $installer

$sizeMb = [math]::Round((Get-Item $installer).Length / 1MB, 2)
Write-Host "=== [4/4] Installer Ready: $installer ($sizeMb MB) ===" -ForegroundColor Green
