# PoC Verification Roadmap & Pass Gates (Windows-First)

Execute PoCs strictly in order before building full engine features. Each gate must pass objectively before moving on.

## Phase 1: PoC-A — Headless Multi-Threaded Core, Hot-Reload, Plugin Toggle & AI/IDE Debugging

- **Scope**: 4-crate Workspace (`engine_host`, `engine_sdk`, `plugin_logic`, `plugin_mock_audio`) on Windows (`x86_64-pc-windows-msvc`).
- **Pass Gates**:
  1. **Allocator & ABI Safety**: `prefer-dynamic=yes` + `panic = "unwind"` enabled; `engine_sdk` holds sole `std::alloc::System`; hot plugins do not export `__rust_alloc`; `SDK_ID` mismatch is 100% intercepted before `on_load`; cross-FFI `panic!()` is caught by `catch_unwind` without killing `engine_host`.
  2. **Runtime Plugin Toggle**: Default boot runs headless with only `plugin_logic` (zero audio overhead). Runtime command loads/unloads `plugin_mock_audio.dll` cleanly at Frame Safe Point; `PlaySoundEvent` clears safely when audio is disabled.
  3. **Hot-Reload Stability**: 20–50 consecutive shadow-copied reloads of `plugin_logic.dll` with 10,000 entities executing in parallel (`par_iter_mut`) with zero crashes and preserved `Position`/`TickCount` state. Incremental build + reload `< 2 s`.
  4. **IDE / AI Breakpoint Debugging**: JetBrains RustRover / VS Code CodeLLDB attaches to `engine_host.exe` and hits breakpoints inside `plugin_logic/src/lib.rs` reliably.
  5. **Struct Schema Evolution (PoC-A2 extension)**: Add a field to a dynamic component (e.g., `Health { hp }` -> `Health { hp, shield }`), trigger Full Swap via `bevy_reflect` + RON/MessagePack; verify `Position` survives zero-copy in place, `hp` is preserved, `shield` initializes to default, and schema diff warning prints.

## Phase 2: PoC-B — Dual-Process Native GPU Zero-Copy Viewport into GPUI

- **Scope**: Add `plugin_render.dll` (loaded by `engine_host`, rendering a rotating 3D mesh via `wgpu` DX12) + standalone `editor_gpui` process (`zed-industries/gpui` 0.3.0 + `longbridge/gpui-kit`).
- **Cross-Process Transport (Windows v1, Portable Abstraction)**:
  - Define a platform-neutral `SharedSurfaceRing` trait in `engine_sdk` (implemented via Windows `DXGI Shared Handle` + `ID3D12Fence`/keyed mutex for v1; future impls: macOS `IOSurface`, Linux `DMA-BUF`).
  - Pass shared handle + `ExternalSlotDescriptor` (width, height, generation ID) over Windows Named Pipe IPC.
- **Pass Gates**:
  1. **Zero-Copy Frame Rate**: 1080p/1440p at 120 FPS (or monitor refresh cap) with zero GPU->CPU readback; Taffy layout, Dock panels, dropdown/context menus, and tooltips maintain correct Z-order and clipping.
  2. **Resize Stability**: 30 seconds of continuous viewport drag-resizing with zero black frames, zero DX12/Vulkan validation errors, and zero Device Lost (stretch previous frame texture while engine thread asynchronously reallocates next generation slot).
  3. **Render Pass & Shader Hot-Reload (VRAM Persistence)**: Host owns ~256 MB texture/mesh `wgpu::Buffer` pool in `SlotMap`. Modify `plugin_render.dll` draw logic and WGSL shader; hot-swap completes `< 2 s`, GPU resource creation count stays strictly `1` (zero VRAM reload, zero disk re-IO).
  4. **Process & Hot-Reload Isolation**:
     - Hot-reload `plugin_render.dll` or restart `engine_host` -> `editor_gpui` stays alive and auto-reconnects.
     - Hot-reload `editor_gpui` panel via `subsecond` (`< 500 ms`) -> `engine_host` simulation and VRAM remain untouched.
     - Pause `engine_host` on an IDE/AI breakpoint -> `editor_gpui` remains responsive and displays the last rendered frame.
  5. **Viewport Input**: Merge `gpui#236` fix; holding WASD + right-click camera look + left-click selection achieves 100% response with zero swallowed clicks.

## Windows-Specific Engineering Gotchas Checklist

- **DLL Search Path (`0xc0000135`)**: Direct binary execution outside `cargo run` fails unless `PATH` includes `target/debug/deps` and `$(rustc --print sysroot)/bin` (where `std-*.dll` resides).
- **DLL File Locking**: Always copy `target/debug/<plugin>.dll` to `target/hot_shadow/<plugin>_v<N>.dll` before `Library::new`.
- **PDB File Locking During Live Debug**: MSVC debuggers lock the `.pdb` file of loaded DLLs, blocking `cargo build` from overwriting it. For PoC-A, detach or finish breakpoint check before rebuilding; for production dev tooling, pass `/PDBALTPATH` or versioned PDB flags per build.
- **Unloading Order**: Always drop `Schedule` (and any trait objects/closures) **before** calling `drop(Library)` / `FreeLibrary` at the Frame Safe Point.
