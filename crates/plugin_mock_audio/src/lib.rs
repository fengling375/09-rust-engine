use engine_sdk::*;

fn consume_audio_system(
    mut messages: MessageReader<PlaySoundMessage>,
    mut metrics: ResMut<AudioMetrics>,
) {
    for msg in messages.read() {
        metrics.played_count += 1;
        println!(
            "[plugin_mock_audio] Playing '{}' (vol={:.1}, total={}) on thread={:?}",
            msg.clip_name,
            msg.volume,
            metrics.played_count,
            std::thread::current().id()
        );
    }
}

#[inline(never)]
extern "C-unwind" fn sdk_id() -> StrSlice {
    StrSlice::from_str(SDK_ID)
}

#[inline(never)]
extern "C-unwind" fn name() -> StrSlice {
    StrSlice::from_str("plugin_mock_audio")
}

#[inline(never)]
extern "C-unwind" fn vtable_probe(nonce: u64) -> u64 {
    default_vtable_probe(nonce)
}

#[inline(never)]
extern "C-unwind" fn register_types(_registry: &mut bevy_reflect::TypeRegistry) {}

#[inline(never)]
extern "C-unwind" fn on_load(_world: &mut World) {
    println!("[plugin_mock_audio] ENABLED");
}

#[inline(never)]
extern "C-unwind" fn register_systems(schedule: &mut Schedule) {
    schedule.add_systems(hot_system(consume_audio_system).in_set(EngineSet::PostUpdate));
}

#[inline(never)]
extern "C-unwind" fn on_unload(_world: &mut World) {
    println!("[plugin_mock_audio] DISABLED");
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
