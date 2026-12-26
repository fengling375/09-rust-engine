use engine_sdk::*;
use bevy_reflect::Reflect;

pub const LOGIC_VERSION: &str = "v1";

#[cfg(not(feature = "schema_v2"))]
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Health {
    pub hp: f32,
}

#[cfg(not(feature = "schema_v2"))]
impl Default for Health {
    fn default() -> Self {
        Self { hp: 100.0 }
    }
}

#[cfg(feature = "schema_v2")]
#[derive(Component, Reflect, Debug, Clone)]
#[reflect(Component, Default)]
pub struct Health {
    pub hp: f32,
    pub shield: f32,
}

#[cfg(feature = "schema_v2")]
impl Default for Health {
    fn default() -> Self {
        Self {
            hp: 100.0,
            shield: 25.0,
        }
    }
}

fn move_system(
    mut query: Query<(Entity, &mut Position, &Velocity)>,
    tick: Res<TickCount>,
    worker_stats: Res<WorkerThreadStats>,
) {
    query.par_iter_mut().for_each(|(entity, mut pos, vel)| {
        pos.x += vel.dx;
        pos.y += vel.dy;
        if entity.index_u32().is_multiple_of(512) {
            worker_stats.record_current_thread();
        }
    });
    worker_stats.record_current_thread();

    if tick.0.is_multiple_of(60) {
        println!(
            "[plugin_logic {LOGIC_VERSION}] tick={} thread={:?}",
            tick.0,
            std::thread::current().id()
        );
    }
}

fn health_tick_system(mut query: Query<&mut Health>, tick: Res<TickCount>) {
    if tick.0 > 0 && tick.0.is_multiple_of(10) {
        for mut h in &mut query {
            if h.hp > 10.0 {
                h.hp -= 0.5;
            }
        }
    }
}

fn trigger_sound_system(tick: Res<TickCount>, mut messages: MessageWriter<PlaySoundMessage>) {
    if tick.0 > 0 && tick.0.is_multiple_of(20) {
        messages.write(PlaySoundMessage {
            clip_name: format!("sword_clash_{LOGIC_VERSION}.wav"),
            volume: 0.8,
        });
    }
}

fn panic_probe_system(mut trigger: ResMut<PanicTrigger>) {
    if trigger.armed {
        trigger.armed = false;
        panic!("intentional cross-FFI panic from plugin_logic ({LOGIC_VERSION})");
    }
}

#[inline(never)]
extern "C-unwind" fn sdk_id() -> StrSlice {
    #[cfg(feature = "bad_sdk_id")]
    {
        StrSlice::from_str("engine_sdk_MISMATCHED_FAKE_ID")
    }
    #[cfg(not(feature = "bad_sdk_id"))]
    {
        StrSlice::from_str(SDK_ID)
    }
}

#[inline(never)]
extern "C-unwind" fn name() -> StrSlice {
    StrSlice::from_str("plugin_logic")
}

#[inline(never)]
extern "C-unwind" fn vtable_probe(nonce: u64) -> u64 {
    default_vtable_probe(nonce)
}

#[inline(never)]
extern "C-unwind" fn register_types(registry: &mut bevy_reflect::TypeRegistry) {
    registry.register::<Health>();
}

#[inline(never)]
extern "C-unwind" fn on_load(world: &mut World) {
    let existing_count = {
        let mut q = world.query::<&Health>();
        q.iter(world).count()
    };

    if existing_count == 0 {
        let mut sample_entities: Vec<Entity> = {
            let mut q = world.query_filtered::<Entity, With<Transform3D>>();
            q.iter(world).take(16).collect()
        };
        if sample_entities.len() < 16 {
            let mut q = world.query_filtered::<Entity, With<Position>>();
            for e in q.iter(world) {
                if sample_entities.len() >= 16 {
                    break;
                }
                if !sample_entities.contains(&e) {
                    sample_entities.push(e);
                }
            }
        }
        for entity in sample_entities {
            if let Ok(mut e) = world.get_entity_mut(entity) {
                #[cfg(not(feature = "schema_v2"))]
                e.insert(Health { hp: 85.0 });
                #[cfg(feature = "schema_v2")]
                e.insert(Health {
                    hp: 85.0,
                    shield: 25.0,
                });
            }
        }
        println!("[plugin_logic {LOGIC_VERSION}] loaded (initialized 16 Health entities)");
    } else {
        let first_health = {
            let mut q = world.query::<&Health>();
            q.iter(world).next().cloned()
        };
        println!(
            "[plugin_logic {LOGIC_VERSION}] loaded (restored {existing_count} Health entities, sample={first_health:?})"
        );
    }
}

#[inline(never)]
extern "C-unwind" fn register_systems(schedule: &mut Schedule) {
    schedule.add_systems(
        (
            hot_system(move_system),
            hot_system(health_tick_system),
            hot_system(trigger_sound_system),
            hot_system(panic_probe_system),
        )
            .in_set(EngineSet::Update),
    );
}

#[inline(never)]
extern "C-unwind" fn on_unload(_world: &mut World) {
    println!("[plugin_logic {LOGIC_VERSION}] unloaded");
}

pub fn static_vtable() -> PluginVTable {
    PluginVTable {
        abi_version: PLUGIN_ABI_VERSION,
        abi_canary: PLUGIN_ABI_CANARY,
        sdk_id,
        name,
        vtable_probe,
        register_types,
        on_load,
        register_systems,
        on_unload,
    }
}

#[cfg_attr(not(feature = "static-link"), unsafe(no_mangle))]
pub unsafe extern "C-unwind" fn engine_plugin_entry() -> PluginVTable {
    static_vtable()
}
