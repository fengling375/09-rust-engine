# PoC-A Concrete Scaffold Blueprint (Windows `x86_64-pc-windows-msvc`)

## 1. Workspace Layout

```text
rust_engine_poc/
├── .cargo/config.toml
├── Cargo.toml
└── crates/
    ├── engine_sdk/         # crate-type = ["dylib"]  (L0.5 shared SDK)
    ├── engine_host/        # bin                     (L0 headless host)
    ├── plugin_logic/       # crate-type = ["cdylib"] (L2 hot-reloadable logic)
    └── plugin_mock_audio/  # crate-type = ["cdylib"] (L1 toggleable audio plugin)
```

## 2. Config Files

### `.cargo/config.toml`
```toml
[build]
rustflags = ["-C", "prefer-dynamic=yes"]

[target.x86_64-pc-windows-msvc]
# Optional faster linker if installed:
# linker = "lld-link.exe"
```

### Root `Cargo.toml`
```toml
[workspace]
resolver = "2"
members = [
    "crates/engine_sdk",
    "crates/engine_host",
    "crates/plugin_logic",
    "crates/plugin_mock_audio",
]

[workspace.dependencies]
bevy_ecs = "0.15"
libloading = "0.8"

[profile.dev]
panic = "unwind"
debug = "line-tables-only"
```

### `crates/engine_sdk/Cargo.toml`
```toml
[package]
name = "engine_sdk"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["dylib"]

[dependencies]
bevy_ecs = { workspace = true }
```

### `crates/plugin_logic/Cargo.toml` & `crates/plugin_mock_audio/Cargo.toml`
```toml
[package]
name = "plugin_logic" # or "plugin_mock_audio"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
engine_sdk = { path = "../engine_sdk" }
```

### `crates/engine_host/Cargo.toml`
```toml
[package]
name = "engine_host"
version = "0.1.0"
edition = "2021"

[dependencies]
engine_sdk = { path = "../engine_sdk" }
libloading = { workspace = true }
```

## 3. Core Source Specifications

### `crates/engine_sdk/src/lib.rs`
```rust
use std::alloc::System;

#[global_allocator]
static GLOBAL: System = System;

pub use bevy_ecs;
pub use bevy_ecs::prelude::*;

pub const SDK_ID: &str = "engine_sdk_v0.1.0";

#[derive(Component, Debug, Clone, Copy)]
pub struct Position { pub x: f32, pub y: f32 }

#[derive(Component, Debug, Clone, Copy)]
pub struct Velocity { pub dx: f32, pub dy: f32 }

#[derive(Resource, Default, Debug)]
pub struct TickCount(pub u64);

#[derive(Event, Debug, Clone)]
pub struct PlaySoundEvent { pub clip_name: String, pub volume: f32 }

#[repr(C)]
pub struct PluginVTable {
    pub sdk_id: extern "C" fn() -> &'static str,
    pub name: extern "C" fn() -> &'static str,
    pub on_load: extern "C" fn(&mut World),
    pub register_systems: extern "C" fn(&mut Schedule),
    pub on_unload: extern "C" fn(&mut World),
}

pub type PluginEntryFn = unsafe extern "C" fn() -> PluginVTable;
```

### `crates/plugin_logic/src/lib.rs`
```rust
use engine_sdk::*;

fn move_system(mut query: Query<(&mut Position, &Velocity)>, tick: Res<TickCount>) {
    query.par_iter_mut().for_each(|(mut pos, vel)| {
        pos.x += vel.dx;
        pos.y += vel.dy;
    });
    if tick.0 % 60 == 0 {
        println!("[plugin_logic v1] tick={} thread={:?}", tick.0, std::thread::current().id());
    }
}

fn trigger_sound_system(tick: Res<TickCount>, mut events: EventWriter<PlaySoundEvent>) {
    if tick.0 > 0 && tick.0 % 120 == 0 {
        events.send(PlaySoundEvent { clip_name: "sword_clash.wav".into(), volume: 0.8 });
    }
}

extern "C" fn sdk_id() -> &'static str { SDK_ID }
extern "C" fn name() -> &'static str { "plugin_logic" }
extern "C" fn on_load(_world: &mut World) { println!("[plugin_logic] loaded"); }
extern "C" fn register_systems(schedule: &mut Schedule) {
    schedule.add_systems((move_system, trigger_sound_system));
}
extern "C" fn on_unload(_world: &mut World) { println!("[plugin_logic] unloaded"); }

#[no_mangle]
pub unsafe extern "C" fn engine_plugin_entry() -> PluginVTable {
    PluginVTable { sdk_id, name, on_load, register_systems, on_unload }
}
```

### `crates/plugin_mock_audio/src/lib.rs`
```rust
use engine_sdk::*;

fn consume_audio_system(mut events: EventReader<PlaySoundEvent>) {
    for ev in events.read() {
        println!("[plugin_mock_audio] Playing '{}' (vol={}) on thread={:?}",
            ev.clip_name, ev.volume, std::thread::current().id());
    }
}

extern "C" fn sdk_id() -> &'static str { SDK_ID }
extern "C" fn name() -> &'static str { "plugin_mock_audio" }
extern "C" fn on_load(_world: &mut World) { println!("[plugin_mock_audio] ENABLED"); }
extern "C" fn register_systems(schedule: &mut Schedule) {
    schedule.add_systems(consume_audio_system);
}
extern "C" fn on_unload(_world: &mut World) { println!("[plugin_mock_audio] DISABLED"); }

#[no_mangle]
pub unsafe extern "C" fn engine_plugin_entry() -> PluginVTable {
    PluginVTable { sdk_id, name, on_load, register_systems, on_unload }
}
```

### `crates/engine_host/src/main.rs`
- Spawns 10,000 `(Position, Velocity)` entities.
- Boots headless with `plugin_logic` only.
- Uses `target/hot_shadow/<name>_v<N>.dll` shadow copy + `SDK_ID` check.
- Runs `schedule.run(&mut world)` inside `catch_unwind`, calls `Events::<PlaySoundEvent>::update()`.
- Processes `r` (reload `plugin_logic`), `a` (toggle `plugin_mock_audio`), `q` (quit) strictly at Frame Safe Point after resetting `schedule = Schedule::default()`.

## 4. Verification Commands (PowerShell)
```powershell
cargo build --workspace
cargo run -p engine_host
# In second terminal after editing plugin_logic:
cargo build -p plugin_logic
```
