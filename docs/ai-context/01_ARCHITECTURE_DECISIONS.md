# Architecture Decision Records (ADRs)

All decisions below are **LOCKED** as of 2026-12-25.

## ADR-001: Dual-Process Decoupled Architecture (Headless Engine + Optional GPUI Editor)

- **Decision**: Split runtime into two OS processes:
  1. `engine_host` (headless-first engine process running multi-threaded ECS, physics, audio, and optional offscreen `wgpu` rendering).
  2. `editor_gpui` (optional desktop GPUI process attaching to `engine_host` on demand for viewport presentation, inspection, and user-extensible editor plugins).
- **Communication Channels**:
  - **Data Plane**: OS-native cross-process zero-copy GPU shared texture ring (Windows `DXGI Shared Handle` v1; abstract for macOS `IOSurface`, Linux `DMA-BUF`).
  - **Control Plane**: Lightweight local IPC (Windows Named Pipe / Unix Domain Socket) using a `bevy_remote` (BRP)-inspired protocol for entity/component queries, frame stepping, plugin toggle/reload commands, and viewport resize sync.
- **Consequences**:
  - Daily headless dev has zero GPUI memory overhead and zero window-system dependency.
  - Engine panics or restarts never crash the editor window.
  - Editor UI hot-reload never invalidates engine VRAM or world state.
  - Native debugger attachment to `engine_host` pauses simulation without freezing `editor_gpui`.

## ADR-002: Bevy Integration Scope — Option B (ECS/Tasks/Reflect Kernel + Self-Owned `wgpu`)

- **Decision**: Depend on `bevy_ecs`, `bevy_tasks`, `bevy_reflect`, and `glam` as the multi-threaded simulation kernel. Do **NOT** depend on `bevy_render`, `bevy_pbr`, `bevy_sprite`, `bevy_app`, or `bevy_winit`.
- **Self-Owned Layers**:
  - Minimal fixed-timestep host loop & Frame Safe Point barrier.
  - `wgpu` + `wgpu-hal` rendering device, cross-process shared texture ring, and hot-reloadable Render Pass orchestration (inspired by Bevy's `Extract -> Prepare -> Queue -> Render` pattern).
  - Generational handle resource pool (`SlotMap`) designed for AAA-scale Asset Streaming and explicit VRAM budgeting.
- **Third-Party Crate Reuse**: `wgpu`, `gltf`, `image`, `ktx2`, `rapier`/`avian` (physics), `kira` (audio), `libloading`.

## ADR-003: Dual-Mode Hot-Reloading & Four-Layer Boundary

- **Decision**:
  - **Engine & Game Logic (`engine_host`)**: Single shared SDK dylib (`engine_sdk`, built with `RUSTFLAGS="-C prefer-dynamic=yes"`) + C-ABI plugin dylibs (`cdylib`) + reflection-based **Full Swap** (serialize dynamic components by field name -> drop schedules -> unload old dylib -> load shadow-copied new dylib -> deserialize with schema migration warnings). Expected reload latency: 1–2 seconds.
  - **Editor UI (`editor_gpui`)**: Independent hot-reload using GPUI native `hot-reload` (`subsecond`, `<500 ms`) or editor plugin dylibs.
- **Four-Layer Architecture**:
  - `L0` (`engine_host` bin, never hot-reloaded): OS IPC, `wgpu::Device`/`Queue`, shared texture ring, generational GPU `SlotMap` pool, persistent ECS `World`, plugin loader & Frame Safe Point.
  - `L0.5` (`engine_sdk` dylib, rarely recompiled): Sole `#[global_allocator]` (`std::alloc::System`), `bevy_ecs`/`bevy_tasks`/`bevy_reflect` re-exports, `tokio`/`tracing` singletons, stable core types (`Transform`, `Camera`, `MeshHandle`), `SDK_ID` contract.
  - `L1` (hot-reloadable engine subsystem dylibs): `plugin_render`, `plugin_audio`, `plugin_physics`, etc.
  - `L2` (hot-reloadable game logic dylib): `plugin_logic` (ECS systems, AI, combat, dynamic components).
- **Frame Safe Point**: Because `bevy_ecs` executes systems concurrently across worker threads, dylib unload/reload is strictly gated at a frame-end synchronization barrier after all worker threads finish and GPU work is fenced. Host drops the active `Schedule` before calling `FreeLibrary`/`dlclose` to eliminate dangling function pointers.

## ADR-004: Toggleable Plugin Subsystems (Compile-Time + Runtime)

- **Decision**: Rendering, audio, physics, input, and networking are implemented as independent plugins supporting two-level toggling:
  1. **Compile-time**: Cargo features (e.g., `--no-default-features` for dedicated servers or headless CI benchmarks).
  2. **Runtime**: Dynamic dylib attach/detach at the Frame Safe Point via IPC or CLI commands.
- **Decoupling Rule**: Plugins never link against each other's symbols. All cross-plugin communication uses `engine_sdk` ECS components and double-buffered `Events<T>`. If `plugin_audio` is unloaded, `PlaySoundEvent` is simply cleared each frame without affecting `plugin_logic`.

## ADR-005: Dev Hot-Reload vs. Production Patching Separation

- **Decision**: Dev hot-reload is strictly a development-time workflow. Shipped/packaged games link `engine_host`, `engine_sdk`, subsystem plugins, and `game_logic` **statically** (dual Cargo profile, inspired by Fyrox 1.0) with full LTO for maximum AAA runtime performance. Post-release game patching/DLC/UGC is owned by each individual game (e.g., asset paks, scripting, or optional Wasm Component Model sandboxing).

## ADR-006: AI & IDE Breakpoint Debugging Compatibility

- **Decision**: Keep `engine_host` on standard dylib loading (never enable `--hot-patch` binary patching on `engine_host` during debugging) with `panic = "unwind"` and `debug = "line-tables-only"` (or full debuginfo when inspecting locals).
- **Windows Toolchain Notes**:
  - Launch via `cargo run` or inject `target/debug/deps` and `$(rustc --print sysroot)/bin` into `PATH` to avoid `0xc0000135` (`STATUS_DLL_NOT_FOUND`).
  - Active debuggers lock original `.pdb` files on Windows MSVC; for live rebuild while attached, use `/PDBALTPATH` or versioned PDB naming in production tooling.
