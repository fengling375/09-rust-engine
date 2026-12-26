# Deep Research Technical Synthesis (Baseline: Dec 2026)

Source: Deep Research report (`share.gemini.google/bP3Tj7YxWDSi`, data cut-off Dec 2026).

## 1. Rust Hot-Reloading Mechanisms Comparison

| Dimension | Dioxus `subsecond` | `bevy_hotpatching_experiments` | Single-SDK Dylib + Full Swap (`libloading`) | Wasm Component Model (`wasmtime` + WIT) |
| :--- | :--- | :--- | :--- | :--- |
| **Mechanism** | ThinLink intercepts link phase, dynamic deps, ASM diff + Jump Table | Built on `subsecond`, `#[hot]` macro + `SimpleSubsecondPlugin` (0.2.0 adds `HotPatchMigrate`) | Split mutable modules into `cdylib` crates + CRC32 + shadow copy + `dlopen`/Full Swap | Compile Rust to `wasm32-wasip2/p3`, Canonical ABI + Cranelift JIT |
| **Status (2026.12)** | Active / experimental (`0.7.10`; GPUI integrated `#65738` in Oct 2026; `0.8` plans workspace support) | Community transitional (`0.2.0` Sep 2026; `dexterous_developer` archived) | Battle-tested in dev (`Fyrox 1.0`, `Kooch#733`, `Rutis`, `Truce Audio`) | Mature (`WASI 0.2` stable, `wasm32-wasip3` Rust 1.100 Tier 2) |
| **Latency** | `<500 ms` (M4: 130 ms; leaf views: 150–350 ms) | ~500 ms | 1–2 s (`truce.audio` ~2 s, `rune` <1.2 s; `kooch#733` 792 MB `.so` swap itself ~38 ms) | Rust->Wasm + Cranelift JIT (no standard game hot-reload benchmark) |
| **Cross-Platform** | Broadest, but Win MSVC hits `rust-lld` missing `.lib` & long path bugs | Same as `subsecond`; tied to `dx serve --hot-patch` + Nightly/Cranelift | Desktop 3-OS ready with glue (Win shadow copy; macOS rename for `dyld` + ad-hoc `codesign`) | Best sandboxing; ideal for 3rd-party Mods |
| **Debugger (LLDB/GDB)** | Poor (`--hotpatch` breaks symbols/breakpoints) | Inherits `subsecond` breakpoint breakage | Good on Linux/macOS; Win PDB works (watch PDB file lock) | Medium (DWARF mapped, split across host/guest) |
| **Engine-Level Fit** | Unsuitable (tip binary crate only; unsafe struct layout migration) | Unsuitable (`#[hot]` degrades to exclusive serial; nested component UB) | **ONLY validated native path for multi-crate engine + struct evolution** | Unsuitable for engine core (no zero-copy `&mut World` or `wgpu` handles) |

### Compile-Speed Acceleration Flags (Dev Profile)
- `-Zthreads=8`, `-Zshare-generics=y`, `-Cdebuginfo=line-tables-only`
- Fast linkers: Linux `mold 2.42+` / `wild`, macOS `ld_prime`, Windows `lld-link`
- `rustc_codegen_cranelift` (~10–15% faster than LLVM; combined flags cut incremental rebuilds by 30–45%)

## 2. Four Low-Level Rust Dylib Landmines & Verified Mitigations

1. **No Stable ABI & Struct Layout Drift**:
   - Reject `abi_stable`. Use same-compiler toolchain pin (`rust-toolchain.toml`) + L1 `SDK_ID` hash (`build.rs`) + L2 SHA-256 & ABI Canary on load.
   - Use **Full Swap** for evolving dynamic components: serialize by field name (RON / MessagePack) -> destroy old instances -> reload dylib -> deserialize with default values & schema diff warning.
2. **Cross-Dylib `TypeId` & Reflection Mismatch**:
   - Dual-track identity: core shared types (`Transform`, `Camera`, `MeshHandle`) live exclusively in `engine_sdk` dylib; enforce single version via `cargo tree -d` in CI.
   - Hot-layer private gameplay components use stable fully-qualified module paths or UUIDs + `ReflectValue`.
3. **Global Statics, TLS Splitting & Allocator Crashes**:
   - Enforce `RUSTFLAGS="-C prefer-dynamic=yes"` globally so all crates share one `libstd`.
   - Define the sole `#[global_allocator]` in `engine_sdk` using `std::alloc::System` (**never `jemalloc`** on Linux with `prefer-dynamic` due to `rustc#100781` / `#114518`). Verify via `nm` that hot plugins do not export `__rust_alloc`.
   - Consolidate `tokio` and `tracing` singletons inside `engine_sdk`.
   - Optional dev safety valve (per `truce.audio`/`rutis`): skip `dlclose` on macOS if TLS destructor segfaults occur; set `panic = "unwind"` globally and wrap FFI calls with `catch_unwind`.
4. **Dangling Trait Object Vtables & Inlining**:
   - Host must never retain `&'static str`, closures, or `Box<dyn Trait>` across reloads.
   - Destroy old trait instances / schedules before unloading; rebuild via unified factory.
   - Annotate boundary methods with `#[inline(never)]` and run a Vtable Probe on load.

## 3. GPUI Standalone Status & 3D Viewport Integration

- **Standalone Status**: Split into `zed-industries/gpui` (Apache-2.0) on **2026-12-09** (`gpui 0.3.0` + `gpui_platform`, docs at `gpui.rs`). Still pre-1.0 (no API/MSRV stability guarantee; may require `[patch.crates-io]`).
- **Editor Widgets**: Pair with `longbridge/gpui-kit` (`gpui-component`) for Dock, Tiles, virtualized lists/tables, and LSP/Tree-sitter code editor.
- **Performance**: Nov 2026 pipeline refactor cut GPU time by 47–81%. Use `AnyElement` type erasure at panel boundaries and split panel crates to curb monomorphization compile bloat.
- **Platform Backends (2026.12)**:
  - macOS: Native Metal + AppKit (`objc2`) + `CADisplayLink` (production)
  - Windows: Native DX11 + Win32 + DirectWrite (production)
  - Linux/FreeBSD: `wgpu` (Vulkan) + Wayland/X11 (production)
  - Web (WASM): `wgpu` (WebGPU/WebGL)
  - Mobile: iOS experimental (`gpui_ios`); Android none. **Conclusion**: Use GPUI for desktop editor only, NOT general cross-platform game runtime UI.

### Five 3D `wgpu` Viewport Integration Routes (Upstream `gpui#14` still open)

| Route | Reference Repo / PR | Zero-Copy | Fit for Dual-Process Architecture |
| :--- | :--- | :--- | :--- |
| **A: `WgpuExternalCompositor`** | `zed#60572` / PR `#60573` (`0xCarbon/zed`) + `MSIsunny/zed` | Yes (Win/macOS/Linux) | In-process primary (Linux shared `wgpu::Device`, macOS `wgpu-hal` `MTLDevice`, Win `D3D11On12`). +2186/-33 LOC, 216 tests passing, full Taffy Z-order/clipping. |
| **B: Unified `gpui_wgpu` Fork** | `chitin-dev/gpui-wgpu`, `muktidaya/wgpui`, `nestrilabs/wgpui` | Yes (same device) | Strong fallback if unifying on `wgpu` across platforms; fork maintenance overhead. |
| **C: OS Native Shared Handles** | `bite-gpui/gpui_interop`, `zed#64849`, `bokuweb/gpui-cef` | Win/Linux complete, macOS stub | **Directly maps to our Dual-Process model** (Win `DXGI Shared Handle`, macOS `IOSurface`, Linux `DMA-BUF`). Use double/triple-buffered texture ring + generation ID (`ExternalSlotDescriptor`) to prevent black frames on resize. |
| **D: Native Child Window** | GPUI `#67311`, `#67686` | Yes | macOS only; poor popup Z-order & dock clipping. Avoid. |
| **E: CPU Readback (`RenderImage`)** | Built-in `img()` / `paint_image()` | No | **Rejected**: 39–46 fps @ 1080p, 16–25 fps @ 4K. Static thumbnails only. |

### GPUI Input Fixes Required for 3D Viewport
- Merge `zed-industries/gpui#236` fix (ignore `is_held == true` keyboard auto-repeat modal switches), otherwise holding WASD swallows mouse clicks.
- Add Pointer Lock & gamepad handling inside viewport `FocusHandle` (reference `kael`'s `game_input` module), intercepting global shortcuts/IME and tracking raw key bitmaps without OS auto-repeat.

## 4. Reference Open-Source Repositories & Verified Dead-Ends

### High-Value References
- `arcships/rutis` (`design-dylib-sdk-2026-09-24.en.md`): Single-SDK dylib architecture, L1 `SDK_ID` + L2 SHA-256, `cargo tree -d` & `nm` CI checks.
- `lobinuxsoft/kooch` (PR `#733`): Full-Swap reflection hot-reload pipeline & zero-foreign-pointer host audit checklist.
- `truce.audio` (HotShell): CRC32 debounce, shadow copy versioning, macOS ad-hoc `codesign`, ABI Canary & Vtable probe.
- `FyroxEngine/Fyrox` (1.0): `game` + `game_dylib` + `engine_dylib` workspace layout, dual Cargo profile static release switch, `Visit` trait, `#[inline(never)]`.
- `bevyengine/bevy`: `bevy_ecs`, `bevy_tasks`, `bevy_reflect`, `bevy_remote` (BRP protocol), `bevy_render` conceptual `Extract -> Prepare -> Queue -> Render` split.
- GPUI ecosystem: `zed-industries/gpui`, `longbridge/gpui-kit`, `0xCarbon/zed` (`#60573`), `MSIsunny/zed`, `bite-gpui/gpui_interop`, `kael`.

### Verified Dead-Ends (Do Not Repeat)
1. Using `subsecond` or `bevy_hotpatching_experiments` alone for multi-crate engine hot-reload.
2. Using `abi_stable` / `stabby` for internal dev hot-reload.
3. Copying Fyrox's unsafe in-place object-graph patching semantics.
4. Copying Ambient's full-stack Wasm core engine (company shut down / discontinued).
5. Using deprecated forks like `gpui-ce` or `RenderImage` CPU readback for 3D viewports.
6. Combining `jemalloc` + `prefer-dynamic` on Linux.
