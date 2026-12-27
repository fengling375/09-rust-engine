//! Hot-pluggable 3D spatial audio DSP mixer + real-time `cpal` output plugin (`L1`, cdylib + rlib).
//! Drafted via `agent-cast` (`deepseek-v4.1-flash-1214`), audited & ABI-aligned by Orchestrator.
//!
//! All audio voices, ring buffer, and `!Send` WASAPI `cpal::Stream` thread stay strictly
//! plugin-local and are joined/dropped inside `on_unload` before `FreeLibrary`.

mod audio_assets;

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use audio_assets::{
    AtomicBusBank, AudioBusKind, AudioBusParams, AudioClipCache, ClipVoice, mix_bus_voices,
};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, StreamConfig};
use engine_sdk::*;

const SAMPLE_RATE: u32 = 48_000;
const MIX_FRAMES_PER_TICK: usize = 800; // 1/60s at 48 kHz
const MAX_BUFFER_SAMPLES: usize = 48_000 * 2; // 1s stereo i16 cap for WAV export
const AUDIO_RING_CAP: usize = 9_600; // 100ms interleaved stereo f32 cap for live output

const LISTENER_POS: [f32; 3] = [0.0, 1.55, 4.6];
const MAX_VOICES: usize = 16;
const VOICE_FRAMES: u32 = 12_000; // 0.25s

#[derive(Debug, Clone)]
struct ActiveVoice {
    freq_hz: f32,
    phase: f32,
    remaining_frames: u32,
    total_frames: u32,
    gain: f32,
    left_g: f32,
    right_g: f32,
    atten: f32,
}

struct AudioOutputHandle {
    stop: Arc<AtomicBool>,
    device_active: Arc<AtomicBool>,
    frames_played: Arc<AtomicU64>,
    join: Option<JoinHandle<()>>,
}

// Kept plugin-local (NOT registered as World resources) so DLL unload never leaves
// a dangling TypeId / ComponentDescriptor / drop vtable inside Host's `World`.
static MIXER_VOICES: Mutex<Vec<ActiveVoice>> = Mutex::new(Vec::new());
static CLIP_VOICES: Mutex<Vec<ClipVoice>> = Mutex::new(Vec::new());
static CLIP_CACHE: Mutex<Option<AudioClipCache>> = Mutex::new(None);
static BUS_BANK: LazyLock<AtomicBusBank> = LazyLock::new(AtomicBusBank::new);
static AUDIO_RING: Mutex<VecDeque<f32>> = Mutex::new(VecDeque::new());
static AUDIO_THREAD: Mutex<Option<AudioOutputHandle>> = Mutex::new(None);

fn reset_bus_bank() {
    for bus in [
        AudioBusKind::Master,
        AudioBusKind::Bgm,
        AudioBusKind::Sfx,
        AudioBusKind::Ui,
        AudioBusKind::Voice,
    ] {
        BUS_BANK.set(bus, AudioBusParams::default());
    }
}

fn handle_bus_control_command(cmd: &str) -> bool {
    let Some(rest) = cmd.strip_prefix("bus:") else {
        return false;
    };
    let mut parts = rest.splitn(2, ':');
    let (Some(bus_name), Some(kv)) = (parts.next(), parts.next()) else {
        return true;
    };
    let Some(bus) = AudioBusKind::from_str_name(bus_name) else {
        return true;
    };
    let mut params = BUS_BANK.get(bus);
    if let Some((key, val)) = kv.split_once('=') {
        match key {
            "gain" => {
                if let Ok(db) = val.parse::<f32>() {
                    params.gain_db = db;
                }
            }
            "mute" => {
                params.muted = matches!(val, "1" | "true" | "on");
            }
            "solo" => {
                params.solo = matches!(val, "1" | "true" | "on");
            }
            _ => {}
        }
        BUS_BANK.set(bus, params);
    }
    true
}

fn build_output_stream(
    device: &cpal::Device,
    config: StreamConfig,
    fmt: SampleFormat,
    channels: usize,
    frames_played: Arc<AtomicU64>,
) -> Result<Option<cpal::Stream>, String> {
    let err_fn = |e| eprintln!("[plugin_spatial_audio] WARN: cpal stream error: {e}");
    let ch = channels.max(1);

    match fmt {
        SampleFormat::F32 => {
            let fp = frames_played;
            let s = device.build_output_stream(
                config,
                move |out: &mut [f32], _| {
                    let mut ring_guard = AUDIO_RING.try_lock().ok();
                    let mut frames = 0u64;
                    for frame in out.chunks_mut(ch) {
                        let (l, r) = if let Some(ref mut ring) = ring_guard {
                            (
                                ring.pop_front().unwrap_or(0.0),
                                ring.pop_front().unwrap_or(0.0),
                            )
                        } else {
                            (0.0, 0.0)
                        };
                        if ch == 1 {
                            frame[0] = 0.5 * (l + r);
                        } else {
                            frame[0] = l;
                            frame[1] = r;
                            for extra in frame.iter_mut().skip(2) {
                                *extra = 0.0;
                            }
                        }
                        frames += 1;
                    }
                    fp.fetch_add(frames, Ordering::Relaxed);
                },
                err_fn,
                None,
            ).map_err(|e| e.to_string())?;
            Ok(Some(s))
        }
        SampleFormat::I16 => {
            let fp = frames_played;
            let s = device.build_output_stream(
                config,
                move |out: &mut [i16], _| {
                    let mut ring_guard = AUDIO_RING.try_lock().ok();
                    let mut frames = 0u64;
                    for frame in out.chunks_mut(ch) {
                        let (l, r) = if let Some(ref mut ring) = ring_guard {
                            (
                                ring.pop_front().unwrap_or(0.0),
                                ring.pop_front().unwrap_or(0.0),
                            )
                        } else {
                            (0.0, 0.0)
                        };
                        if ch == 1 {
                            frame[0] = ((0.5 * (l + r)) * 32767.0) as i16;
                        } else {
                            frame[0] = (l * 32767.0) as i16;
                            frame[1] = (r * 32767.0) as i16;
                            for extra in frame.iter_mut().skip(2) {
                                *extra = 0;
                            }
                        }
                        frames += 1;
                    }
                    fp.fetch_add(frames, Ordering::Relaxed);
                },
                err_fn,
                None,
            ).map_err(|e| e.to_string())?;
            Ok(Some(s))
        }
        SampleFormat::U16 => {
            let fp = frames_played;
            let s = device.build_output_stream(
                config,
                move |out: &mut [u16], _| {
                    let mut ring_guard = AUDIO_RING.try_lock().ok();
                    let mut frames = 0u64;
                    let enc = |v: f32| -> u16 {
                        ((v.clamp(-1.0, 1.0) * 0.5 + 0.5) * u16::MAX as f32) as u16
                    };
                    for frame in out.chunks_mut(ch) {
                        let (l, r) = if let Some(ref mut ring) = ring_guard {
                            (
                                ring.pop_front().unwrap_or(0.0),
                                ring.pop_front().unwrap_or(0.0),
                            )
                        } else {
                            (0.0, 0.0)
                        };
                        if ch == 1 {
                            frame[0] = enc(0.5 * (l + r));
                        } else {
                            frame[0] = enc(l);
                            frame[1] = enc(r);
                            for extra in frame.iter_mut().skip(2) {
                                *extra = 32_768;
                            }
                        }
                        frames += 1;
                    }
                    fp.fetch_add(frames, Ordering::Relaxed);
                },
                err_fn,
                None,
            ).map_err(|e| e.to_string())?;
            Ok(Some(s))
        }
        other => {
            eprintln!("[plugin_spatial_audio] WARN: unsupported cpal format {other:?}; DSP-only");
            Ok(None)
        }
    }
}

fn spawn_audio_thread() {
    let mut guard = AUDIO_THREAD.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_some() {
        return;
    }

    let headless = std::env::var("ENGINE_AUDIO_HEADLESS")
        .map(|v| v == "1")
        .unwrap_or(false);
    let stop = Arc::new(AtomicBool::new(false));
    let device_active = Arc::new(AtomicBool::new(false));
    let frames_played = Arc::new(AtomicU64::new(0));

    let stop_t = stop.clone();
    let active_t = device_active.clone();
    let frames_t = frames_played.clone();

    let join = std::thread::Builder::new()
        .name("plugin_spatial_audio_cpal".into())
        .spawn(move || {
            if headless {
                while !stop_t.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                return;
            }

            let host = cpal::default_host();
            let stream = host.default_output_device().and_then(|device| {
                match device.default_output_config() {
                    Ok(cfg) => {
                        let ch = cfg.channels() as usize;
                        let fmt = cfg.sample_format();
                        let sc: StreamConfig = cfg.into();
                        match build_output_stream(&device, sc, fmt, ch, frames_t.clone()) {
                            Ok(s) => s,
                            Err(e) => {
                                eprintln!(
                                    "[plugin_spatial_audio] WARN: stream build failed: {e}; DSP-only"
                                );
                                None
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!(
                            "[plugin_spatial_audio] WARN: default_output_config failed: {e}; DSP-only"
                        );
                        None
                    }
                }
            });

            if let Some(ref s) = stream {
                if let Err(e) = s.play() {
                    eprintln!("[plugin_spatial_audio] WARN: stream.play() failed: {e}");
                } else {
                    active_t.store(true, Ordering::Release);
                }
            }

            while !stop_t.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(20));
            }
            // Drop stream on the owning WASAPI thread before exiting.
            drop(stream);
            active_t.store(false, Ordering::Release);
        });

    if let Ok(handle) = join {
        *guard = Some(AudioOutputHandle {
            stop,
            device_active,
            frames_played,
            join: Some(handle),
        });
    }
}

fn stop_audio_thread() {
    let handle = AUDIO_THREAD
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take();
    if let Some(mut h) = handle {
        h.stop.store(true, Ordering::Release);
        if let Some(j) = h.join.take() {
            let _ = j.join();
        }
    }
}

fn spatial_mix_system(
    mut messages: MessageReader<PlaySoundMessage>,
    emitters: Query<(&Transform3D, &AudioEmitter3D)>,
    mut telemetry: ResMut<SpatialAudioTelemetry>,
    mut buffer: ResMut<SpatialAudioBuffer>,
) {
    let Ok(mut voices) = MIXER_VOICES.lock() else {
        return;
    };
    let mut source = ([-2.0_f32, 0.5, 1.0], 0.85_f32, 20.0_f32);
    for (transform, emitter) in emitters.iter() {
        if emitter.active {
            source = (
                transform.translation,
                emitter.gain,
                emitter.max_distance.max(1e-3),
            );
            break;
        }
    }
    let (pos, emitter_gain, max_dist) = source;

    let dx = pos[0] - LISTENER_POS[0];
    let dy = pos[1] - LISTENER_POS[1];
    let dz = pos[2] - LISTENER_POS[2];
    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
    let atten = if dist >= max_dist {
        0.0
    } else {
        (1.0 / (1.0 + dist * 0.25)).clamp(0.0, 1.0)
    };

    let pan = (dx / 6.0).clamp(-1.0, 1.0);
    let left_g = ((1.0 - pan) * 0.5).sqrt();
    let right_g = ((1.0 + pan) * 0.5).sqrt();

    let Ok(mut clip_voices) = CLIP_VOICES.lock() else {
        return;
    };
    let Ok(mut clip_cache_guard) = CLIP_CACHE.lock() else {
        return;
    };
    let clip_cache = clip_cache_guard.get_or_insert_with(AudioClipCache::new);

    for msg in messages.read() {
        if handle_bus_control_command(&msg.clip_name) {
            continue;
        }
        if let Some(wav_path) = msg.clip_name.strip_prefix("load_wav:") {
            match clip_cache.load_from_file(Path::new(wav_path.trim())) {
                Ok(id) => println!("[plugin_spatial_audio] Loaded external WAV clip id={}", id.0),
                Err(e) => eprintln!("[plugin_spatial_audio] WARN: load_wav failed: {e}"),
            }
            continue;
        }
        if let Some(rest) = msg.clip_name.strip_prefix("play_wav:") {
            if let Some((bus_str, path_str)) = rest.split_once(':') {
                let bus = AudioBusKind::from_str_name(bus_str).unwrap_or(AudioBusKind::Sfx);
                match clip_cache.load_from_file(Path::new(path_str.trim())) {
                    Ok(id) => {
                        if let Ok(pcm) = clip_cache.acquire(id) {
                            if clip_voices.len() >= MAX_VOICES {
                                let dropped = clip_voices.remove(0);
                                clip_cache.release(dropped.clip_id);
                            }
                            clip_voices.push(ClipVoice {
                                clip_id: id,
                                pcm,
                                bus,
                                gain_linear: msg.volume.clamp(0.0, 2.0),
                                pan: 0.0,
                                cursor_frame: 0,
                                looping: false,
                                active: true,
                            });
                            telemetry.voices_triggered += 1;
                        }
                    }
                    Err(e) => eprintln!("[plugin_spatial_audio] WARN: play_wav failed: {e}"),
                }
            }
            continue;
        }
        let freq_hz = if msg.clip_name == "physics_bounce" {
            220.0
        } else {
            440.0
        };
        if voices.len() >= MAX_VOICES {
            voices.remove(0);
        }
        voices.push(ActiveVoice {
            freq_hz,
            phase: 0.0,
            remaining_frames: VOICE_FRAMES,
            total_frames: VOICE_FRAMES,
            gain: (msg.volume * emitter_gain).clamp(0.0, 1.0),
            left_g,
            right_g,
            atten,
        });
        telemetry.voices_triggered += 1;
    }

    let mut peak: f32 = 0.0;
    let phase_inc_scale = std::f32::consts::TAU / SAMPLE_RATE as f32;
    let sfx_bus_gain = BUS_BANK.effective_linear_gain(AudioBusKind::Sfx);
    let mut tick_mix = [0.0_f32; MIX_FRAMES_PER_TICK * 2];

    for frame in 0..MIX_FRAMES_PER_TICK {
        let mut left = 0.0_f32;
        let mut right = 0.0_f32;

        for v in voices.iter_mut() {
            if v.remaining_frames == 0 {
                continue;
            }
            let env = (v.remaining_frames as f32 / v.total_frames as f32).powf(1.5);
            let s = (v.phase.sin() + 0.35 * (2.0 * v.phase).sin())
                * env
                * v.gain
                * v.atten
                * sfx_bus_gain;
            left += s * v.left_g;
            right += s * v.right_g;

            v.phase += v.freq_hz * phase_inc_scale;
            if v.phase > std::f32::consts::TAU {
                v.phase -= std::f32::consts::TAU;
            }
            v.remaining_frames -= 1;
        }
        tick_mix[frame * 2] = left;
        tick_mix[frame * 2 + 1] = right;
    }

    mix_bus_voices(&mut clip_voices, &BUS_BANK, &mut tick_mix);

    let mut ring_guard = AUDIO_RING.lock().ok();
    for frame in 0..MIX_FRAMES_PER_TICK {
        let l = tick_mix[frame * 2].clamp(-1.0, 1.0);
        let r = tick_mix[frame * 2 + 1].clamp(-1.0, 1.0);
        peak = peak.max(l.abs()).max(r.abs());

        if let Some(ref mut ring) = ring_guard {
            ring.push_back(l);
            ring.push_back(r);
        }
        buffer.pcm_i16.push((l * 32767.0) as i16);
        buffer.pcm_i16.push((r * 32767.0) as i16);
    }

    if let Some(ref mut ring) = ring_guard {
        while ring.len() > AUDIO_RING_CAP {
            ring.pop_front();
        }
    }
    drop(ring_guard);

    if buffer.pcm_i16.len() > MAX_BUFFER_SAMPLES {
        let excess = buffer.pcm_i16.len() - MAX_BUFFER_SAMPLES;
        buffer.pcm_i16.drain(0..excess);
    }

    voices.retain(|v| v.remaining_frames > 0);
    clip_voices.retain(|v| {
        if !v.active {
            clip_cache.release(v.clip_id);
            false
        } else {
            true
        }
    });

    let peak_db = if peak > 1e-5 {
        20.0 * peak.log10()
    } else {
        -96.0
    };
    let (dev_active, dev_frames) = AUDIO_THREAD
        .lock()
        .ok()
        .and_then(|g| {
            g.as_ref().map(|h| {
                (
                    h.device_active.load(Ordering::Acquire),
                    h.frames_played.load(Ordering::Relaxed),
                )
            })
        })
        .unwrap_or((false, 0));

    telemetry.mixed_frames += MIX_FRAMES_PER_TICK as u64;
    telemetry.active_voices = (voices.len() + clip_voices.len()) as u32;
    telemetry.last_peak_db = peak_db;
    telemetry.spatial_attenuation = atten;
    telemetry.device_active = dev_active;
    telemetry.device_frames_played = dev_frames;
}

#[inline(never)]
extern "C-unwind" fn sdk_id() -> StrSlice {
    StrSlice::from_str(SDK_ID)
}

#[inline(never)]
extern "C-unwind" fn name() -> StrSlice {
    StrSlice::from_str("plugin_spatial_audio")
}

#[inline(never)]
extern "C-unwind" fn vtable_probe(nonce: u64) -> u64 {
    default_vtable_probe(nonce)
}

#[inline(never)]
extern "C-unwind" fn register_types(_registry: &mut bevy_reflect::TypeRegistry) {}

#[inline(never)]
extern "C-unwind" fn on_load(_world: &mut World) {
    reset_bus_bank();
    if let Ok(mut v) = MIXER_VOICES.lock() {
        v.clear();
    }
    if let Ok(mut cv) = CLIP_VOICES.lock() {
        cv.clear();
    }
    if let Ok(mut cc) = CLIP_CACHE.lock() {
        *cc = Some(AudioClipCache::new());
    }
    if let Ok(mut r) = AUDIO_RING.lock() {
        r.clear();
    }
    spawn_audio_thread();
    println!(
        "[plugin_spatial_audio] Loaded 3D DSP + 5-bus WAV mixer + cpal output (sr={SAMPLE_RATE}Hz, frames/tick={MIX_FRAMES_PER_TICK})"
    );
}

#[inline(never)]
extern "C-unwind" fn register_systems(schedule: &mut Schedule) {
    schedule.add_systems(hot_system(spatial_mix_system).in_set(EngineSet::PostUpdate));
}

#[inline(never)]
extern "C-unwind" fn on_unload(_world: &mut World) {
    stop_audio_thread();
    if let Ok(mut v) = MIXER_VOICES.lock() {
        v.clear();
    }
    if let Ok(mut cv) = CLIP_VOICES.lock() {
        cv.clear();
    }
    if let Ok(mut cc) = CLIP_CACHE.lock() {
        if let Some(cache) = cc.as_mut() {
            cache.clear_all();
        }
        *cc = None;
    }
    if let Ok(mut r) = AUDIO_RING.lock() {
        r.clear();
    }
    reset_bus_bank();
    println!("[plugin_spatial_audio] Unloaded cleanly");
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
