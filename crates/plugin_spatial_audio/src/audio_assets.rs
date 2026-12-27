#![allow(dead_code)]
//! Phase 8C: pure-std external WAV decoder, 48 kHz stereo standardizer,
//! lock-free 5-bus mixer hierarchy and refcount-guarded clip cache.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};

/// Engine-standard sample rate (Hz).
pub const AUDIO_SAMPLE_RATE_HZ: u32 = 48_000;
/// Engine-standard channel count (stereo).
pub const AUDIO_CHANNELS: u16 = 2;

/// Mixer bus identifiers: `Master -> {Bgm, Sfx, Ui, Voice}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AudioBusKind {
    Master,
    Bgm,
    Sfx,
    Ui,
    Voice,
}

impl AudioBusKind {
    pub fn from_str_name(name: &str) -> Option<Self> {
        let trimmed = name.trim();
        if trimmed.eq_ignore_ascii_case("master") {
            Some(Self::Master)
        } else if trimmed.eq_ignore_ascii_case("bgm") {
            Some(Self::Bgm)
        } else if trimmed.eq_ignore_ascii_case("sfx") {
            Some(Self::Sfx)
        } else if trimmed.eq_ignore_ascii_case("ui") {
            Some(Self::Ui)
        } else if trimmed.eq_ignore_ascii_case("voice") {
            Some(Self::Voice)
        } else {
            None
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Master => 0,
            Self::Bgm => 1,
            Self::Sfx => 2,
            Self::Ui => 3,
            Self::Voice => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Master => "Master",
            Self::Bgm => "BGM",
            Self::Sfx => "SFX",
            Self::Ui => "UI",
            Self::Voice => "Voice",
        }
    }
}

const SUB_BUSES: [AudioBusKind; 4] = [
    AudioBusKind::Bgm,
    AudioBusKind::Sfx,
    AudioBusKind::Ui,
    AudioBusKind::Voice,
];

/// Per-bus gain/mute/solo parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioBusParams {
    pub gain_db: f32,
    pub muted: bool,
    pub solo: bool,
}

impl Default for AudioBusParams {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            muted: false,
            solo: false,
        }
    }
}

impl AudioBusParams {
    pub fn linear_gain(&self) -> f32 {
        if !self.gain_db.is_finite() || self.gain_db <= -80.0 {
            0.0
        } else {
            10f32.powf(self.gain_db.clamp(-80.0, 12.0) / 20.0)
        }
    }
}

const FLAG_MUTED: u8 = 1 << 0;
const FLAG_SOLO: u8 = 1 << 1;

#[derive(Debug)]
struct AtomicBusSlot {
    gain_bits: AtomicU32,
    flags: AtomicU8,
}

impl AtomicBusSlot {
    fn new(params: AudioBusParams) -> Self {
        let slot = Self {
            gain_bits: AtomicU32::new(0),
            flags: AtomicU8::new(0),
        };
        slot.store(params);
        slot
    }

    fn store(&self, params: AudioBusParams) {
        self.gain_bits.store(params.gain_db.to_bits(), Ordering::Relaxed);
        let mut flags = 0u8;
        if params.muted {
            flags |= FLAG_MUTED;
        }
        if params.solo {
            flags |= FLAG_SOLO;
        }
        self.flags.store(flags, Ordering::Release);
    }

    fn load(&self) -> AudioBusParams {
        let flags = self.flags.load(Ordering::Acquire);
        let gain_db = f32::from_bits(self.gain_bits.load(Ordering::Relaxed));
        AudioBusParams {
            gain_db,
            muted: flags & FLAG_MUTED != 0,
            solo: flags & FLAG_SOLO != 0,
        }
    }
}

/// Lock-free bus parameter bank read directly from audio callbacks.
#[derive(Debug)]
pub struct AtomicBusBank {
    slots: [AtomicBusSlot; 5],
}

impl Default for AtomicBusBank {
    fn default() -> Self {
        Self::new()
    }
}

impl AtomicBusBank {
    pub fn new() -> Self {
        Self {
            slots: std::array::from_fn(|_| AtomicBusSlot::new(AudioBusParams::default())),
        }
    }

    pub fn set(&self, bus: AudioBusKind, params: AudioBusParams) {
        self.slots[bus.index()].store(params);
    }

    pub fn get(&self, bus: AudioBusKind) -> AudioBusParams {
        self.slots[bus.index()].load()
    }

    pub fn effective_linear_gain(&self, sub_bus: AudioBusKind) -> f32 {
        let master = self.get(AudioBusKind::Master);
        if master.muted {
            return 0.0;
        }
        if sub_bus == AudioBusKind::Master {
            return master.linear_gain();
        }
        let sub = self.get(sub_bus);
        if sub.muted {
            return 0.0;
        }
        let any_solo = SUB_BUSES.iter().any(|&b| self.get(b).solo);
        if any_solo && !sub.solo {
            return 0.0;
        }
        sub.linear_gain() * master.linear_gain()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AudioClipId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioClipFormat {
    Wav,
    OggVorbis,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioClipMeta {
    pub id: AudioClipId,
    pub format: AudioClipFormat,
    pub sample_rate: u32,
    pub channels: u16,
    pub frame_count: u64,
}

impl AudioClipMeta {
    pub fn duration_seconds(&self) -> f64 {
        self.frame_count as f64 / f64::from(AUDIO_SAMPLE_RATE_HZ)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioError {
    UnknownClip(AudioClipId),
    ClipInUse(AudioClipId),
    Decode(String),
    Stream(String),
    NotShutdown,
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownClip(id) => write!(f, "unknown audio clip {}", id.0),
            Self::ClipInUse(id) => write!(f, "audio clip {} is still in use", id.0),
            Self::Decode(msg) => write!(f, "audio decode error: {msg}"),
            Self::Stream(msg) => write!(f, "audio stream error: {msg}"),
            Self::NotShutdown => write!(f, "audio subsystem not shut down cleanly"),
        }
    }
}

impl std::error::Error for AudioError {}

fn decode_err(msg: impl Into<String>) -> AudioError {
    AudioError::Decode(msg.into())
}

struct WavFmt {
    format_tag: u16,
    channels: u16,
    sample_rate: u32,
    block_align: usize,
    bits_per_sample: u16,
}

fn read_u16_le(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

fn read_u32_le(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn decode_sample(bytes: &[u8], format_tag: u16, bits_per_sample: u16) -> f32 {
    let raw = match (format_tag, bits_per_sample) {
        (1, 8) => return (f32::from(bytes[0]) - 128.0) / 128.0,
        (1, 16) => f64::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32_768.0,
        (1, 24) => {
            let mut v = i32::from(bytes[0]) | (i32::from(bytes[1]) << 8) | (i32::from(bytes[2]) << 16);
            if v & 0x80_0000 != 0 {
                v |= !0xFF_FFFF;
            }
            f64::from(v) / 8_388_608.0
        }
        (1, 32) => f64::from(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
            / 2_147_483_648.0,
        (3, 32) => {
            let v = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
            return if v.is_finite() { v } else { 0.0 };
        }
        _ => 0.0,
    };
    raw as f32
}

fn downmix_frame(frame: &[f32]) -> (f32, f32) {
    match frame.len() {
        1 => (frame[0], frame[0]),
        2 => (frame[0], frame[1]),
        _ => {
            let mut left = 0.0f32;
            let mut right = 0.0f32;
            let mut n_left = 0u32;
            let mut n_right = 0u32;
            for (i, &s) in frame.iter().enumerate() {
                if i % 2 == 0 {
                    left += s;
                    n_left += 1;
                } else {
                    right += s;
                    n_right += 1;
                }
            }
            (left / n_left.max(1) as f32, right / n_right.max(1) as f32)
        }
    }
}

fn resample_stereo_to_48k(src: &[f32], src_rate: u32) -> Vec<f32> {
    if src_rate == AUDIO_SAMPLE_RATE_HZ {
        return src.to_vec();
    }
    let src_frames = src.len() / 2;
    if src_frames == 0 {
        return Vec::new();
    }
    let out_frames =
        ((src_frames as u64) * u64::from(AUDIO_SAMPLE_RATE_HZ) / u64::from(src_rate)) as usize;
    let mut out = Vec::with_capacity(out_frames * 2);
    for i in 0..out_frames {
        let pos = (i as f64) * f64::from(src_rate) / f64::from(AUDIO_SAMPLE_RATE_HZ);
        let idx0 = (pos.floor() as usize).min(src_frames - 1);
        let idx1 = (idx0 + 1).min(src_frames - 1);
        let frac = (pos - idx0 as f64) as f32;
        for ch in 0..2 {
            let s0 = src[idx0 * 2 + ch];
            let s1 = src[idx1 * 2 + ch];
            out.push((s0 + (s1 - s0) * frac).clamp(-1.0, 1.0));
        }
    }
    out
}

pub fn decode_wav_to_48k_stereo(bytes: &[u8]) -> Result<(AudioClipMeta, Vec<f32>), AudioError> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(decode_err("missing RIFF/WAVE header"));
    }

    let mut offset = 12usize;
    let mut fmt_info: Option<WavFmt> = None;
    let mut data_chunk: Option<&[u8]> = None;

    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = read_u32_le(&bytes[offset + 4..offset + 8]) as usize;
        let start = offset + 8;
        let end = start
            .checked_add(size)
            .ok_or_else(|| decode_err("chunk size overflow"))?;
        if end > bytes.len() {
            return Err(decode_err(format!(
                "truncated chunk {:?} (declared {size} bytes)",
                String::from_utf8_lossy(id)
            )));
        }
        let payload = &bytes[start..end];
        match id {
            b"fmt " => {
                if payload.len() < 16 {
                    return Err(decode_err("fmt chunk smaller than 16 bytes"));
                }
                let format_tag = read_u16_le(&payload[0..2]);
                let channels = read_u16_le(&payload[2..4]);
                let sample_rate = read_u32_le(&payload[4..8]);
                let block_align = usize::from(read_u16_le(&payload[12..14]));
                let bits_per_sample = read_u16_le(&payload[14..16]);
                fmt_info = Some(WavFmt {
                    format_tag,
                    channels,
                    sample_rate,
                    block_align,
                    bits_per_sample,
                });
            }
            b"data" => {
                data_chunk = Some(payload);
                break;
            }
            _ => {}
        }
        offset = end + (size & 1);
    }

    let fmt = fmt_info.ok_or_else(|| decode_err("missing fmt chunk"))?;
    let data = data_chunk.ok_or_else(|| decode_err("missing data chunk"))?;

    let bytes_per_sample = usize::from(fmt.bits_per_sample / 8);
    let supported = match fmt.format_tag {
        1 => matches!(fmt.bits_per_sample, 8 | 16 | 24 | 32),
        3 => fmt.bits_per_sample == 32,
        other => return Err(decode_err(format!("unsupported WAV format tag {other}"))),
    };
    if !supported || fmt.channels == 0 || fmt.sample_rate == 0 {
        return Err(decode_err(format!(
            "invalid WAV format: tag={}, channels={}, sample_rate={}, bits={}",
            fmt.format_tag, fmt.channels, fmt.sample_rate, fmt.bits_per_sample
        )));
    }

    let expected_align = usize::from(fmt.channels) * bytes_per_sample;
    if fmt.block_align != expected_align || fmt.block_align == 0 {
        return Err(decode_err(format!(
            "invalid block align {} (expected {expected_align})",
            fmt.block_align
        )));
    }
    if data.len() < fmt.block_align || data.len() % fmt.block_align != 0 {
        return Err(decode_err("empty or non-frame-aligned WAV data chunk"));
    }

    let src_frames = data.len() / fmt.block_align;
    let mut stereo = Vec::with_capacity(src_frames * 2);
    let mut frame_buf = vec![0.0f32; usize::from(fmt.channels)];
    for frame_idx in 0..src_frames {
        let base = frame_idx * fmt.block_align;
        for (ch, slot) in frame_buf.iter_mut().enumerate() {
            let s = base + ch * bytes_per_sample;
            *slot = decode_sample(&data[s..s + bytes_per_sample], fmt.format_tag, fmt.bits_per_sample);
        }
        let (l, r) = downmix_frame(&frame_buf);
        stereo.push(l.clamp(-1.0, 1.0));
        stereo.push(r.clamp(-1.0, 1.0));
    }

    let pcm = resample_stereo_to_48k(&stereo, fmt.sample_rate);
    let frame_count = (pcm.len() / 2) as u64;
    if frame_count == 0 {
        return Err(decode_err("decoded WAV produced zero frames"));
    }
    let meta = AudioClipMeta {
        id: AudioClipId(0),
        format: AudioClipFormat::Wav,
        sample_rate: AUDIO_SAMPLE_RATE_HZ,
        channels: AUDIO_CHANNELS,
        frame_count,
    };
    Ok((meta, pcm))
}

pub fn decode_audio_bytes(
    format: AudioClipFormat,
    bytes: &[u8],
) -> Result<(AudioClipMeta, Vec<f32>), AudioError> {
    match format {
        AudioClipFormat::Wav => decode_wav_to_48k_stereo(bytes),
        AudioClipFormat::OggVorbis => {
            if bytes.len() < 27 || &bytes[0..4] != b"OggS" {
                return Err(decode_err("invalid or truncated OGG stream header"));
            }
            Err(decode_err(
                "OGG Vorbis container verified; pure-std Vorbis codebook decoder pending optional codec feature",
            ))
        }
    }
}

pub fn encode_wav_pcm16_for_test(
    sample_rate: u32,
    channels: u16,
    interleaved_f32: &[f32],
) -> Vec<u8> {
    let mut pcm_bytes = Vec::with_capacity(interleaved_f32.len() * 2);
    for &s in interleaved_f32 {
        let v = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
        let q = (v * 32767.0).round() as i16;
        pcm_bytes.extend_from_slice(&q.to_le_bytes());
    }
    let byte_rate = sample_rate * u32::from(channels) * 2;
    let block_align = channels * 2;
    let data_len = pcm_bytes.len() as u32;

    let mut out = Vec::with_capacity(44 + pcm_bytes.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(&pcm_bytes);
    out
}

#[derive(Debug, Clone)]
pub struct CachedAudioClip {
    pub meta: AudioClipMeta,
    pub pcm: Arc<[f32]>,
    pub active_refs: usize,
}

#[derive(Debug)]
pub struct AudioClipCache {
    next_id: u64,
    clips: HashMap<AudioClipId, CachedAudioClip>,
}

impl Default for AudioClipCache {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioClipCache {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            clips: HashMap::new(),
        }
    }

    pub fn register_pcm(&mut self, mut meta: AudioClipMeta, pcm: Vec<f32>) -> AudioClipId {
        let id = AudioClipId(self.next_id);
        self.next_id = self.next_id.saturating_add(1);
        meta.id = id;
        self.clips.insert(
            id,
            CachedAudioClip {
                meta,
                pcm: Arc::from(pcm.into_boxed_slice()),
                active_refs: 0,
            },
        );
        id
    }

    pub fn load_from_bytes(
        &mut self,
        format: AudioClipFormat,
        bytes: &[u8],
    ) -> Result<AudioClipId, AudioError> {
        let (meta, pcm) = decode_audio_bytes(format, bytes)?;
        Ok(self.register_pcm(meta, pcm))
    }

    pub fn load_from_file(&mut self, path: &Path) -> Result<AudioClipId, AudioError> {
        let format = match path.extension().and_then(|ext| ext.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("ogg") => AudioClipFormat::OggVorbis,
            _ => AudioClipFormat::Wav,
        };
        let bytes = std::fs::read(path).map_err(|e| {
            AudioError::Stream(format!("failed to read audio file {}: {e}", path.display()))
        })?;
        self.load_from_bytes(format, &bytes)
    }

    pub fn acquire(&mut self, id: AudioClipId) -> Result<Arc<[f32]>, AudioError> {
        let entry = self
            .clips
            .get_mut(&id)
            .ok_or(AudioError::UnknownClip(id))?;
        entry.active_refs += 1;
        Ok(Arc::clone(&entry.pcm))
    }

    pub fn release(&mut self, id: AudioClipId) {
        if let Some(entry) = self.clips.get_mut(&id) {
            entry.active_refs = entry.active_refs.saturating_sub(1);
        }
    }

    pub fn unload(&mut self, id: AudioClipId) -> Result<(), AudioError> {
        match self.clips.get(&id) {
            None => Err(AudioError::UnknownClip(id)),
            Some(entry) if entry.active_refs > 0 => Err(AudioError::ClipInUse(id)),
            Some(_) => {
                self.clips.remove(&id);
                Ok(())
            }
        }
    }

    pub fn len(&self) -> usize {
        self.clips.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clips.is_empty()
    }

    pub fn clear_all(&mut self) {
        self.clips.clear();
    }
}

#[derive(Debug, Clone)]
pub struct ClipVoice {
    pub clip_id: AudioClipId,
    pub pcm: Arc<[f32]>,
    pub bus: AudioBusKind,
    pub gain_linear: f32,
    pub pan: f32,
    pub cursor_frame: usize,
    pub looping: bool,
    pub active: bool,
}

pub fn mix_bus_voices(
    voices: &mut [ClipVoice],
    buses: &AtomicBusBank,
    out_interleaved: &mut [f32],
) {
    let out_frames = out_interleaved.len() / 2;
    for voice in voices.iter_mut() {
        if !voice.active {
            continue;
        }
        let total_frames = voice.pcm.len() / 2;
        if total_frames == 0 {
            voice.active = false;
            continue;
        }
        let bus_gain = buses.effective_linear_gain(voice.bus) * voice.gain_linear;
        let pan = voice.pan.clamp(-1.0, 1.0);
        let left_scale = bus_gain * if pan > 0.0 { 1.0 - pan } else { 1.0 };
        let right_scale = bus_gain * if pan < 0.0 { 1.0 + pan } else { 1.0 };

        for i in 0..out_frames {
            if !voice.active {
                break;
            }
            if voice.cursor_frame >= total_frames {
                if voice.looping {
                    voice.cursor_frame %= total_frames;
                } else {
                    voice.active = false;
                    break;
                }
            }
            let src = voice.cursor_frame * 2;
            out_interleaved[2 * i] += voice.pcm[src] * left_scale;
            out_interleaved[2 * i + 1] += voice.pcm[src + 1] * right_scale;
            voice.cursor_frame += 1;
        }
    }

    for sample in out_interleaved.iter_mut() {
        if !sample.is_finite() {
            *sample = 0.0;
        } else {
            *sample = sample.clamp(-1.0, 1.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_wav(
        format_tag: u16,
        channels: u16,
        sample_rate: u32,
        bits: u16,
        data: &[u8],
    ) -> Vec<u8> {
        let block_align = channels * (bits / 8);
        let byte_rate = sample_rate * u32::from(block_align);
        let mut out = Vec::new();
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
        out.extend_from_slice(b"WAVE");
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&format_tag.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&byte_rate.to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&bits.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn bus_kind_names_indices_and_labels() {
        assert_eq!(AudioBusKind::from_str_name("Master"), Some(AudioBusKind::Master));
        assert_eq!(AudioBusKind::from_str_name("bgm"), Some(AudioBusKind::Bgm));
        assert_eq!(AudioBusKind::from_str_name("SFX"), Some(AudioBusKind::Sfx));
        assert_eq!(AudioBusKind::from_str_name("ui"), Some(AudioBusKind::Ui));
        assert_eq!(AudioBusKind::from_str_name(" Voice "), Some(AudioBusKind::Voice));
        assert_eq!(AudioBusKind::from_str_name("unknown"), None);
        let all = [
            AudioBusKind::Master,
            AudioBusKind::Bgm,
            AudioBusKind::Sfx,
            AudioBusKind::Ui,
            AudioBusKind::Voice,
        ];
        for (i, b) in all.into_iter().enumerate() {
            assert_eq!(b.index(), i);
            assert!(!b.label().is_empty());
        }
    }

    #[test]
    fn wav_44k_mono_16_resamples_to_48k_stereo() {
        let rate = 44_100u32;
        let frames = rate as usize; // 1 second
        let mut mono = Vec::with_capacity(frames);
        for i in 0..frames {
            let t = i as f32 / rate as f32;
            let s = (t * 440.0 * std::f32::consts::TAU).sin() * 0.5;
            mono.push(s);
        }
        let bytes = encode_wav_pcm16_for_test(rate, 1, &mono);
        let (meta, pcm) = decode_wav_to_48k_stereo(&bytes).expect("valid wav");
        assert_eq!(meta.id, AudioClipId(0));
        assert_eq!(meta.format, AudioClipFormat::Wav);
        assert_eq!(meta.sample_rate, 48_000);
        assert_eq!(meta.channels, 2);
        assert_eq!(meta.frame_count as usize, 48_000);
        assert_eq!(pcm.len(), 2 * meta.frame_count as usize);
        assert!((meta.duration_seconds() - 1.0).abs() < 0.005);
        for frame in pcm.chunks_exact(2) {
            assert!((frame[0] - frame[1]).abs() < 1e-6, "mono duplicates L/R");
            assert!(frame[0] >= -1.0 && frame[0] <= 1.0);
        }
    }

    #[test]
    fn wav_48k_stereo_24bit_and_float32_exact_roundtrip() {
        let src = [0.25f32, -0.5, 0.125, -0.125, 0.75, -0.75];

        let mut data24 = Vec::new();
        for &s in &src {
            let v = (s * 8_388_608.0).round() as i32;
            data24.extend_from_slice(&v.to_le_bytes()[0..3]);
        }
        let (meta24, pcm24) =
            decode_wav_to_48k_stereo(&build_wav(1, 2, 48_000, 24, &data24)).expect("24-bit wav");
        assert_eq!(meta24.frame_count, 3);
        assert_eq!(pcm24.len(), 6);
        for (a, b) in src.iter().zip(pcm24.iter()) {
            assert!((a - b).abs() < 1e-6, "24-bit roundtrip {a} vs {b}");
        }

        let mut dataf = Vec::new();
        for &s in &src {
            dataf.extend_from_slice(&s.to_le_bytes());
        }
        let (metaf, pcmf) =
            decode_wav_to_48k_stereo(&build_wav(3, 2, 48_000, 32, &dataf)).expect("float wav");
        assert_eq!(metaf.frame_count, 3);
        for (a, b) in src.iter().zip(pcmf.iter()) {
            assert!((a - b).abs() < 1e-7, "f32 roundtrip {a} vs {b}");
        }

        // 32-bit signed PCM and multi-channel downmix coverage.
        let mut data32 = Vec::new();
        for ch in 0..4 {
            let v = if ch % 2 == 0 { 0.5 } else { -0.5 };
            data32.extend_from_slice(&((v * 2_147_483_648.0) as i32).to_le_bytes());
        }
        let (meta32, pcm32) =
            decode_wav_to_48k_stereo(&build_wav(1, 4, 48_000, 32, &data32)).expect("32-bit 4ch wav");
        assert_eq!(meta32.frame_count, 1);
        assert!((pcm32[0] - 0.5).abs() < 1e-5 && (pcm32[1] + 0.5).abs() < 1e-5);

        // 8-bit unsigned coverage with LIST chunk skipped (odd size + padding).
        let mut with_list = build_wav(1, 1, 48_000, 8, &[128, 255, 0, 128]);
        // Insert LIST chunk before data chunk (offset 12).
        let mut with_extra = Vec::new();
        with_extra.extend_from_slice(&with_list[..12]);
        with_extra.extend_from_slice(b"LIST");
        with_extra.extend_from_slice(&5u32.to_le_bytes());
        with_extra.extend_from_slice(b"INFOx");
        with_extra.push(0); // pad byte
        with_extra.extend_from_slice(&with_list[12..]);
        let (meta8, pcm8) = decode_wav_to_48k_stereo(&with_extra).expect("8-bit wav with LIST");
        assert_eq!(meta8.frame_count, 4);
        assert!((pcm8[0]).abs() < 1e-5);
        assert!(pcm8[2] > 0.98);
        with_list.clear();
    }

    #[test]
    fn reject_corrupt_truncated_wav_and_ogg() {
        assert!(matches!(
            decode_wav_to_48k_stereo(b"garbage bytes"),
            Err(AudioError::Decode(_))
        ));
        assert!(matches!(
            decode_wav_to_48k_stereo(b"RIFF\x04\x00\x00\x00NOPE"),
            Err(AudioError::Decode(_))
        ));

        let stereo_samples = (0..10).flat_map(|_| [0.1f32, -0.1]).collect::<Vec<_>>();
        let valid = encode_wav_pcm16_for_test(48_000, 2, &stereo_samples);
        assert!(matches!(
            decode_wav_to_48k_stereo(&valid[..valid.len() - 3]),
            Err(AudioError::Decode(_))
        ));
        assert!(matches!(
            decode_wav_to_48k_stereo(&valid[..20]),
            Err(AudioError::Decode(_))
        ));
        assert!(matches!(
            decode_wav_to_48k_stereo(&encode_wav_pcm16_for_test(48_000, 2, &[])),
            Err(AudioError::Decode(_))
        ));
        assert!(matches!(
            decode_wav_to_48k_stereo(&encode_wav_pcm16_for_test(0, 2, &[0.0, 0.0])),
            Err(AudioError::Decode(_))
        ));
        assert!(matches!(
            decode_wav_to_48k_stereo(&encode_wav_pcm16_for_test(48_000, 0, &[0.0, 0.0])),
            Err(AudioError::Decode(_))
        ));
        let unsupported = build_wav(6, 1, 48_000, 8, &[128, 128]);
        assert!(matches!(
            decode_wav_to_48k_stereo(&unsupported),
            Err(AudioError::Decode(_))
        ));

        assert!(matches!(
            decode_audio_bytes(AudioClipFormat::OggVorbis, b"OggS"),
            Err(AudioError::Decode(_))
        ));
        let mut ogg = vec![0u8; 28];
        ogg[0..4].copy_from_slice(b"OggS");
        match decode_audio_bytes(AudioClipFormat::OggVorbis, &ogg) {
            Err(e @ AudioError::Decode(_)) => {
                assert_eq!(
                    e.to_string(),
                    "audio decode error: OGG Vorbis container verified; pure-std Vorbis codebook decoder pending optional codec feature"
                );
            }
            other => panic!("expected OGG pending Decode error, got {other:?}"),
        }
        assert!(matches!(
            decode_audio_bytes(AudioClipFormat::OggVorbis, b"not an ogg stream at all"),
            Err(AudioError::Decode(_))
        ));

        let err = AudioError::UnknownClip(AudioClipId(9));
        let _: &dyn std::error::Error = &err;
        assert!(AudioError::Stream("x".into()).to_string().contains('x'));
        assert!(!AudioError::NotShutdown.to_string().is_empty());
    }

    #[test]
    fn atomic_bus_gain_db_and_non_finite() {
        let half = AudioBusParams {
            gain_db: -6.02,
            muted: false,
            solo: false,
        };
        assert!((half.linear_gain() - 0.5).abs() / 0.5 < 0.03);
        assert_eq!(
            AudioBusParams {
                gain_db: f32::NAN,
                ..half
            }
            .linear_gain(),
            0.0
        );
        assert_eq!(
            AudioBusParams {
                gain_db: f32::INFINITY,
                ..half
            }
            .linear_gain(),
            0.0
        );
        assert_eq!(
            AudioBusParams {
                gain_db: -80.0,
                ..half
            }
            .linear_gain(),
            0.0
        );
        assert_eq!(AudioBusParams::default().linear_gain(), 1.0);
        assert_eq!(
            AudioBusParams {
                gain_db: 24.0,
                ..half
            }
            .linear_gain(),
            10f32.powf(12.0 / 20.0)
        );

        let bank = AtomicBusBank::new();
        bank.set(AudioBusKind::Bgm, half);
        assert!((bank.get(AudioBusKind::Bgm).gain_db - (-6.02)).abs() < 1e-6);
        bank.set(AudioBusKind::Master, AudioBusParams { gain_db: -6.0, ..half });
        assert!((bank.effective_linear_gain(AudioBusKind::Bgm) - 0.25).abs() < 0.01);
        assert!((bank.effective_linear_gain(AudioBusKind::Master) - 0.501).abs() < 0.01);
    }

    #[test]
    fn atomic_bus_full_mute_solo_matrix() {
        let bank = AtomicBusBank::default();
        bank.set(AudioBusKind::Bgm, AudioBusParams { solo: true, ..Default::default() });
        assert!(bank.effective_linear_gain(AudioBusKind::Bgm) > 0.99);
        assert_eq!(bank.effective_linear_gain(AudioBusKind::Sfx), 0.0);
        assert_eq!(bank.effective_linear_gain(AudioBusKind::Ui), 0.0);
        assert_eq!(bank.effective_linear_gain(AudioBusKind::Voice), 0.0);

        bank.set(
            AudioBusKind::Bgm,
            AudioBusParams { muted: true, solo: false, ..Default::default() },
        );
        bank.set(AudioBusKind::Voice, AudioBusParams { solo: true, ..Default::default() });
        assert_eq!(bank.effective_linear_gain(AudioBusKind::Bgm), 0.0);
        assert_eq!(bank.effective_linear_gain(AudioBusKind::Sfx), 0.0);
        assert!(bank.effective_linear_gain(AudioBusKind::Voice) > 0.99);

        bank.set(AudioBusKind::Master, AudioBusParams { muted: true, ..Default::default() });
        for b in [AudioBusKind::Master, AudioBusKind::Bgm, AudioBusKind::Sfx, AudioBusKind::Ui, AudioBusKind::Voice] {
            assert_eq!(bank.effective_linear_gain(b), 0.0);
        }
    }

    #[test]
    fn clip_cache_refcount_guard_and_loading() {
        let mut cache = AudioClipCache::new();
        assert!(cache.is_empty());
        let meta = AudioClipMeta {
            id: AudioClipId(0),
            format: AudioClipFormat::Wav,
            sample_rate: 48_000,
            channels: 2,
            frame_count: 2,
        };
        let id = cache.register_pcm(meta, vec![0.5, 0.5, 0.25, -0.25]);
        assert_eq!(id, AudioClipId(1));
        assert_eq!(cache.len(), 1);
        let pcm = cache.acquire(id).expect("acquire");
        assert_eq!(pcm.len(), 4);
        assert_eq!(cache.unload(id), Err(AudioError::ClipInUse(id)));
        cache.release(id);
        cache.release(id); // saturating_sub
        assert_eq!(cache.unload(id), Ok(()));
        assert_eq!(cache.unload(id), Err(AudioError::UnknownClip(id)));
        assert_eq!(cache.acquire(id), Err(AudioError::UnknownClip(id)));

        let wav = encode_wav_pcm16_for_test(48_000, 1, &[0.5, -0.5, 0.25, -0.25]);
        let loaded_id = cache
            .load_from_bytes(AudioClipFormat::Wav, &wav)
            .expect("load from bytes");
        assert_ne!(loaded_id, id);
        assert_eq!(cache.len(), 1);

        let path = std::env::temp_dir().join(format!("phase8c_audio_test_{}.wav", std::process::id()));
        std::fs::write(&path, &wav).expect("write temp wav");
        let file_id = cache.load_from_file(&path).expect("load from file");
        std::fs::remove_file(&path).ok();
        assert_eq!(cache.len(), 2);
        cache.unload(file_id).expect("unload file clip");
        cache.clear_all();
        assert_eq!(cache.len(), 0);
        assert!(cache.is_empty());
    }

    #[test]
    fn mix_bus_voices_gain_solo_cursor_and_stop() {
        let buses = AtomicBusBank::new();
        buses.set(
            AudioBusKind::Bgm,
            AudioBusParams { gain_db: -6.02, ..Default::default() },
        );
        let bgm_pcm: Arc<[f32]> = Arc::from(vec![0.8f32, 0.8, 0.8, 0.8, 0.8, 0.8, 0.8, 0.8]);
        let sfx_pcm: Arc<[f32]> = Arc::from(vec![0.4f32, 0.4, 0.4, 0.4]);

        let mut voices = vec![
            ClipVoice {
                clip_id: AudioClipId(1),
                pcm: bgm_pcm,
                bus: AudioBusKind::Bgm,
                gain_linear: 1.0,
                pan: 0.0,
                cursor_frame: 0,
                looping: false,
                active: true,
            },
            ClipVoice {
                clip_id: AudioClipId(2),
                pcm: sfx_pcm,
                bus: AudioBusKind::Sfx,
                gain_linear: 1.0,
                pan: 0.0,
                cursor_frame: 0,
                looping: false,
                active: true,
            },
        ];
        let mut out = vec![0.0f32; 8];
        mix_bus_voices(&mut voices, &buses, &mut out);
        // Both audible at default unity: BGM ~0.4, SFX 0.4 for first 2 frames, BGM only afterwards.
        assert!((out[0] - (0.8 * 10f32.powf(-6.02 / 20.0) + 0.4)).abs() < 1e-3);
        assert!(!voices[1].active, "non-looping 2-frame SFX stops cleanly");
        assert!(voices[0].active);
        assert_eq!(voices[0].cursor_frame, 4);
        assert_eq!(voices[1].cursor_frame, 2);
        for s in &out {
            assert!((-1.0..=1.0).contains(s));
        }

        // Solo BGM with -6 dB mutes SFX.
        buses.set(
            AudioBusKind::Bgm,
            AudioBusParams { gain_db: -6.02, solo: true, ..Default::default() },
        );
        voices[0].cursor_frame = 0;
        voices[0].active = true;
        voices[1].cursor_frame = 0;
        voices[1].active = true;
        out.fill(0.0);
        mix_bus_voices(&mut voices, &buses, &mut out);
        assert!((out[0] - 0.4).abs() < 0.01, "only BGM at -6 dB audible, got {}", out[0]);

        // Looping voice wraps around instead of stopping.
        voices[0].looping = true;
        voices[0].cursor_frame = 3;
        out.fill(0.0);
        mix_bus_voices(&mut voices[0..1], &buses, &mut out[..2]);
        assert!(voices[0].active);
        assert_eq!(voices[0].cursor_frame, 4);
        mix_bus_voices(&mut voices[0..1], &buses, &mut out[..2]);
        assert!(voices[0].active);
        assert_eq!(voices[0].cursor_frame, 1);

        // Output soft-clamps to [-1, 1] when multiple loud voices sum.
        let loud_pcm: Arc<[f32]> = Arc::from(vec![1.0f32; 8]);
        let mut loud_voices = (0..4)
            .map(|i| ClipVoice {
                clip_id: AudioClipId(10 + i),
                pcm: Arc::clone(&loud_pcm),
                bus: AudioBusKind::Ui,
                gain_linear: 1.0,
                pan: 0.0,
                cursor_frame: 0,
                looping: false,
                active: true,
            })
            .collect::<Vec<_>>();
        buses.set(AudioBusKind::Bgm, AudioBusParams::default());
        buses.set(AudioBusKind::Ui, AudioBusParams::default());
        out.fill(0.0);
        mix_bus_voices(&mut loud_voices, &buses, &mut out);
        assert!(out.iter().all(|&s| s == 1.0));
    }
}
