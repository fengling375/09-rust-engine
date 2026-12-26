# AI Context Index: In-House Multi-Threaded Rust Game Engine

> **Audience**: Autonomous coding agents, architecture assistants, and IDE AI tools (JetBrains AI, Cursor, Claude Code, Gemini CLI, VS Code Copilot).
> **Status**: Architecture Locked (2026-12-25) — Ready for Windows PoC-A Execution.
> **Primary Language**: Rust (engine core, hot-reloadable subsystems, game logic, editor).

## 1. Mission & Non-Negotiable Constraints

- **Target Class**: AAA-capable, natively multi-threaded, low-memory Rust game engine.
- **Development Mode**: **Headless-first** daily development. Desktop editor (GPUI) is optional, attachable on demand, used primarily for native GPU viewport display and user-extensible plugins.
- **Process Model**: **Dual-process decoupled** (`engine_host` headless process + optional `editor_gpui` process). Minimal IPC; zero-copy native GPU texture sharing.
- **Hot-Reload Isolation**:
  - Engine/game logic hot-reloads in `engine_host` without restarting or crashing `editor_gpui`.
  - Editor UI/plugins hot-reload in `editor_gpui` without touching `engine_host` state or VRAM.
  - Production/shipped game patching is out of scope for engine dev hot-reload; release builds compile statically with full LTO.
- **Bevy Scope (Option B)**: Reuse `bevy_ecs`, `bevy_tasks`, `bevy_reflect` as the multi-threaded ECS/task/reflection kernel. Do **NOT** depend on `bevy_render`, `bevy_pbr`, or `bevy_winit`. Own the host loop, `wgpu`/`wgpu-hal` renderer, and streaming asset pool.
- **Modular Subsystems**: Rendering, audio, physics, input, and networking are **toggleable plugins** (compile-time Cargo features AND runtime dynamic dylib load/unload) communicating strictly via shared ECS components/events in `engine_sdk`.
- **Debugging Requirement**: Must support native source-level breakpoint debugging via IDE/AI tools (JetBrains RustRover/CLion, VS Code CodeLLDB, DAP/LLDB). Never enable binary hot-patching (`subsecond --hot-patch`) on `engine_host` during debugging sessions.
- **Platform Priority**: Windows (`x86_64-pc-windows-msvc`) first for v1 PoC, with clean trait abstractions for macOS and Linux.

## 2. File Reading Order for AI Agents

| File | Format | Purpose | When to Read |
| :--- | :--- | :--- | :--- |
| `00_AI_INDEX.md` | Markdown | Master constraints, guardrails, and file routing | Always read first |
| `context.json` | JSON | Machine-readable schema of constraints, repos, dead-ends, PoC gates | Automated scripts / structured ingestion |
| `01_ARCHITECTURE_DECISIONS.md` | Markdown | Formal ADRs (ADR-001 through ADR-006) with rationale & trade-offs | Before proposing any design or crate changes |
| `02_DEEP_RESEARCH_SYNTHESIS.md` | Markdown | Verified Dec 2026 Deep Research data: hot-reload benchmarks, GPUI 0.3.0, PRs, dead-ends | When implementing hot-reload, GPUI interop, or choosing crates |
| `03_POC_ROADMAP_AND_GATES.md` | Markdown | Pass/Fail gates for PoC-A, PoC-B, and PoC-1..5 + Windows MSVC gotchas | Before writing or verifying PoC code |
| `04_POC_A_BLUEPRINT.md` | Markdown | Concrete 4-crate Workspace scaffold, Cargo configs, FFI vtable, shadow-copy host | Immediately when scaffolding PoC-A |

## 3. Hard Guardrails (DO NOT SUGGEST OR IMPLEMENT)

1. **DO NOT** use `abi_stable` or `stabby` for internal dev hot-reload (use same-compiler `SDK_ID` hash + reflection Full Swap).
2. **DO NOT** use Dioxus `subsecond` or `bevy_hotpatching_experiments` as the primary multi-crate engine hot-reload mechanism (tip-crate limitation, breaks LLDB breakpoints, unsafe on persisted struct layout changes).
3. **DO NOT** pull in `bevy_render` or `bevy_pbr` (blocks cross-process DXGI shared texture control, blocks render-pass dylib hot-reload, bloats incremental compile time).
4. **DO NOT** use `RenderImage` / CPU readback (`img()` / `paint_image()`) for the 3D editor viewport (measured 39-46 fps @ 1080p, 16-25 fps @ 4K).
5. **DO NOT** combine `jemalloc` with `-C prefer-dynamic=yes` on Linux (known `rustc#100781` / `#114518` crash); use `std::alloc::System` in `engine_sdk`.
6. **DO NOT** couple plugins directly to each other's dylib symbols; all cross-plugin contracts live in `engine_sdk` as ECS components/events.
7. **DO NOT** suggest Wasm Component Model for core engine subsystems or high-frequency `&mut World` / `wgpu` access (reserve Wasm strictly for optional player UGC/Mods).
