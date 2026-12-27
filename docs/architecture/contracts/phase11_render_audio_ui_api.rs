//! Frozen pure-`std` Rust 2024 API contract for Sprint D P1.
//!
//! Validate with:
//! `rustc --edition 2024 --test -D warnings phase11_render_audio_ui_api.rs`

#![forbid(unsafe_code)]

pub type Vec3 = [f32; 3];
pub type Vec2 = [f32; 2];

fn clamp_finite(value: f32, fallback: f32, min: f32, max: f32) -> f32 {
    if value.is_nan() {
        fallback.clamp(min, max)
    } else {
        value.clamp(min, max)
    }
}

// ---------------------------------------------------------------------------
// Render P1
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialTexturesV2 {
    pub albedo_slot: Option<u32>,
    pub mr_slot: Option<u32>,
    pub normal_slot: Option<u32>,
    pub emissive_slot: Option<u32>,
    pub emissive_strength: f32,
    pub normal_scale: f32,
}

impl Default for MaterialTexturesV2 {
    fn default() -> Self {
        Self {
            albedo_slot: None,
            mr_slot: None,
            normal_slot: None,
            emissive_slot: None,
            emissive_strength: 0.0,
            normal_scale: 1.0,
        }
    }
}

impl MaterialTexturesV2 {
    pub const MAX_EMISSIVE_STRENGTH: f32 = 64.0;
    pub const MAX_NORMAL_SCALE: f32 = 4.0;

    pub fn sanitize(&mut self) {
        self.emissive_strength = clamp_finite(
            self.emissive_strength,
            0.0,
            0.0,
            Self::MAX_EMISSIVE_STRENGTH,
        );
        self.normal_scale =
            clamp_finite(self.normal_scale, 1.0, 0.0, Self::MAX_NORMAL_SCALE);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClusterGridConfig {
    pub tile_size: u32,
    pub depth_slices: u32,
    pub viewport_width: u32,
    pub viewport_height: u32,
}

impl Default for ClusterGridConfig {
    fn default() -> Self {
        Self {
            tile_size: 64,
            depth_slices: 24,
            viewport_width: 1920,
            viewport_height: 1080,
        }
    }
}

impl ClusterGridConfig {
    pub fn tile_counts(&self) -> Option<(u32, u32)> {
        if self.tile_size == 0 || self.viewport_width == 0 || self.viewport_height == 0 {
            return None;
        }
        let tiles_x = self.viewport_width.div_ceil(self.tile_size);
        let tiles_y = self.viewport_height.div_ceil(self.tile_size);
        Some((tiles_x, tiles_y))
    }

    /// Maps NDC `[-1, 1]` and positive view-space depth `[near, far]` to
    /// `(tile_x, tile_y, depth_slice)`. NDC `+1` belongs to the last tile/slice;
    /// the boundary is handled explicitly to avoid an out-of-range index.
    pub fn compute_cluster_index(
        &self,
        ndc_xy: Vec2,
        view_z: f32,
        near: f32,
        far: f32,
    ) -> Option<(u32, u32, u32)> {
        if self.depth_slices == 0
            || !near.is_finite()
            || !far.is_finite()
            || !view_z.is_finite()
            || !ndc_xy[0].is_finite()
            || !ndc_xy[1].is_finite()
            || near <= 0.0
            || far <= near
            || view_z < near
            || view_z > far
            || ndc_xy.iter().any(|v| *v < -1.0 || *v > 1.0)
        {
            return None;
        }
        let (tiles_x, tiles_y) = self.tile_counts()?;
        let tx = (((ndc_xy[0] + 1.0) * 0.5) * tiles_x as f32)
            .floor()
            .min((tiles_x - 1) as f32) as u32;
        let ty = (((ndc_xy[1] + 1.0) * 0.5) * tiles_y as f32)
            .floor()
            .min((tiles_y - 1) as f32) as u32;
        let z_norm = (view_z - near) / (far - near);
        let z_slice = ((z_norm * self.depth_slices as f32).floor() as u32)
            .min(self.depth_slices - 1);
        Some((tx, ty, z_slice))
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GtaoSettings {
    pub radius: f32,
    pub bias: f32,
    pub intensity: f32,
}

impl Default for GtaoSettings {
    fn default() -> Self {
        Self {
            radius: 1.0,
            bias: 0.05,
            intensity: 1.0,
        }
    }
}

impl GtaoSettings {
    pub fn sanitize(&mut self) {
        self.radius = clamp_finite(self.radius, 1.0, 0.05, 20.0);
        self.bias = clamp_finite(self.bias, 0.05, 0.0, 0.5);
        self.intensity = clamp_finite(self.intensity, 1.0, 0.0, 4.0);
    }
}

// ---------------------------------------------------------------------------
// Audio P1
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReverbPreset {
    Room,
    Hall,
    Cave,
    Outdoor,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReverbZone3D {
    pub center: Vec3,
    pub inner_radius: f32,
    pub outer_radius: f32,
    pub wet_mix: f32,
    pub preset: ReverbPreset,
}

impl ReverbZone3D {
    /// Returns `wet_mix` inside `inner_radius`, `0` outside `outer_radius`,
    /// and a C1-smooth Hermite falloff (`3t^2 - 2t^3`) in between.
    pub fn compute_wet_factor(&self, listener_pos: Vec3) -> f32 {
        let max_wet = clamp_finite(self.wet_mix, 0.0, 0.0, 1.0);
        if listener_pos.iter().any(|v| !v.is_finite()) {
            return 0.0;
        }
        let dx = f64::from(listener_pos[0]) - f64::from(self.center[0]);
        let dy = f64::from(listener_pos[1]) - f64::from(self.center[1]);
        let dz = f64::from(listener_pos[2]) - f64::from(self.center[2]);
        if !dx.is_finite() || !dy.is_finite() || !dz.is_finite() {
            return 0.0;
        }
        let distance = (dx * dx + dy * dy + dz * dz).sqrt();
        let inner = if self.inner_radius.is_finite() {
            f64::from(self.inner_radius.max(0.0))
        } else {
            0.0
        };
        let outer = if self.outer_radius.is_finite() {
            f64::from(self.outer_radius.max(0.0))
        } else {
            inner
        };

        if outer <= inner {
            return if distance <= inner { max_wet } else { 0.0 };
        }
        if distance <= inner {
            return max_wet;
        }
        if distance >= outer {
            return 0.0;
        }
        let t = (outer - distance) / (outer - inner);
        let smooth = t * t * (3.0 - 2.0 * t);
        (max_wet as f64 * smooth) as f32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioStreamState {
    Stopped,
    Opening,
    Playing,
    Paused,
    Ended,
}

/// Ogg page header plus its segment lacing table (`OggS`, stream version 0).
/// `body_size` is the exact sum of segment lacing values; the full page payload
/// must be present in `bytes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OggPageHeader {
    pub version: u8,
    pub header_type: u8,
    pub granule_position: u64,
    pub stream_serial: u32,
    pub page_sequence: u32,
    pub segments: Vec<u8>,
    pub body_size: usize,
}

impl OggPageHeader {
    pub fn parse(bytes: &[u8]) -> Result<Self, &'static str> {
        const FIXED_LEN: usize = 27;
        if bytes.len() < FIXED_LEN {
            return Err("truncated Ogg page header");
        }
        if &bytes[0..4] != b"OggS" {
            return Err("invalid Ogg magic");
        }
        if bytes[4] != 0 {
            return Err("unsupported Ogg version");
        }
        let segment_count = usize::from(bytes[26]);
        let table_end = FIXED_LEN
            .checked_add(segment_count)
            .ok_or("segment table size overflow")?;
        if bytes.len() < table_end {
            return Err("truncated Ogg segment table");
        }
        let segments = bytes[FIXED_LEN..table_end].to_vec();
        let body_size: usize = segments.iter().map(|&s| usize::from(s)).sum();
        let page_end = table_end
            .checked_add(body_size)
            .ok_or("Ogg page size overflow")?;
        if bytes.len() < page_end {
            return Err("truncated Ogg page body");
        }

        let granule_position = u64::from_le_bytes(
            bytes[6..14]
                .try_into()
                .map_err(|_| "invalid granule position bytes")?,
        );
        let stream_serial = u32::from_le_bytes(
            bytes[14..18]
                .try_into()
                .map_err(|_| "invalid stream serial bytes")?,
        );
        let page_sequence = u32::from_le_bytes(
            bytes[18..22]
                .try_into()
                .map_err(|_| "invalid page sequence bytes")?,
        );

        Ok(Self {
            version: bytes[4],
            header_type: bytes[5],
            granule_position,
            stream_serial,
            page_sequence,
            segments,
            body_size,
        })
    }
}

// ---------------------------------------------------------------------------
// Editor UI P1
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapGridSettings {
    pub translate_step: f32,
    pub rotate_deg_step: f32,
    pub scale_step: f32,
}

impl Default for SnapGridSettings {
    fn default() -> Self {
        Self {
            translate_step: 0.25,
            rotate_deg_step: 15.0,
            scale_step: 0.1,
        }
    }
}

impl SnapGridSettings {
    fn snap_value(&self, value: f32, step: f32) -> f32 {
        if !value.is_finite() || !step.is_finite() || step <= 0.0 {
            return value;
        }
        let snapped = (value / step).round() * step;
        if snapped.is_finite() { snapped } else { value }
    }

    pub fn snap_vec3(&self, value: Vec3) -> Vec3 {
        [
            self.snap_value(value[0], self.translate_step),
            self.snap_value(value[1], self.translate_step),
            self.snap_value(value[2], self.translate_step),
        ]
    }

    pub fn snap_deg(&self, degrees: f32) -> f32 {
        self.snap_value(degrees, self.rotate_deg_step)
    }

    pub fn snap_scale(&self, scale: Vec3) -> Vec3 {
        [
            self.snap_value(scale[0], self.scale_step),
            self.snap_value(scale[1], self.scale_step),
            self.snap_value(scale[2], self.scale_step),
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PluginBrowserFilter {
    pub query: String,
    pub category: Option<String>,
    pub enabled_only: bool,
}

impl PluginBrowserFilter {
    pub fn matches(&self, name: &str, category: &str, enabled: bool) -> bool {
        if self.enabled_only && !enabled {
            return false;
        }
        let query = self.query.trim();
        if !query.is_empty() && !name.to_lowercase().contains(&query.to_lowercase()) {
            return false;
        }
        if let Some(filter_category) = &self.category {
            let filter_category = filter_category.trim();
            if !filter_category.is_empty() && !category.eq_ignore_ascii_case(filter_category) {
                return false;
            }
        }
        true
    }
}

pub const MIXER_BUS_NAMES: [&str; 5] = ["Master", "BGM", "SFX", "UI", "Voice"];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioMixerStripUi {
    pub bus_index: usize,
    pub bus_name: &'static str,
    pub volume_db: f32,
    pub muted: bool,
}

impl AudioMixerStripUi {
    pub const MIN_DB: f32 = -96.0;
    pub const MAX_DB: f32 = 6.0;

    pub fn for_bus(bus_index: usize, volume_db: f32) -> Result<Self, &'static str> {
        let bus_name = MIXER_BUS_NAMES
            .get(bus_index)
            .copied()
            .ok_or("mixer bus index out of range (expected 0..5)")?;
        Ok(Self {
            bus_index,
            bus_name,
            volume_db: Self::clamp_db(volume_db),
            muted: false,
        })
    }

    pub fn clamp_db(db: f32) -> f32 {
        if db.is_nan() {
            Self::MIN_DB
        } else {
            db.clamp(Self::MIN_DB, Self::MAX_DB)
        }
    }

    pub fn set_volume_db(&mut self, db: f32) {
        self.volume_db = Self::clamp_db(db);
    }

    pub fn effective_volume_db(&self) -> f32 {
        if self.muted { Self::MIN_DB } else { self.volume_db }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cluster_grid_index_maps_frustum_bounds_and_rejects_outside() {
        let grid = ClusterGridConfig {
            tile_size: 100,
            depth_slices: 4,
            viewport_width: 1000,
            viewport_height: 500,
        };
        assert_eq!(grid.tile_counts(), Some((10, 5)));
        assert_eq!(grid.compute_cluster_index([-1.0, -1.0], 1.0, 1.0, 101.0), Some((0, 0, 0)));
        assert_eq!(grid.compute_cluster_index([1.0, 1.0], 101.0, 1.0, 101.0), Some((9, 4, 3)));
        assert_eq!(grid.compute_cluster_index([0.0, 0.0], 26.0, 1.0, 101.0), Some((5, 2, 1)));
        assert_eq!(grid.compute_cluster_index([-1.01, 0.0], 10.0, 1.0, 101.0), None);
        assert_eq!(grid.compute_cluster_index([0.0, 1.01], 10.0, 1.0, 101.0), None);
        assert_eq!(grid.compute_cluster_index([0.0, 0.0], 0.5, 1.0, 101.0), None);
        assert_eq!(grid.compute_cluster_index([0.0, 0.0], 102.0, 1.0, 101.0), None);
        assert_eq!(grid.compute_cluster_index([f32::NAN, 0.0], 10.0, 1.0, 101.0), None);
        let invalid = ClusterGridConfig { tile_size: 0, ..grid };
        assert_eq!(invalid.compute_cluster_index([0.0, 0.0], 10.0, 1.0, 101.0), None);
    }

    #[test]
    fn gtao_and_material_v2_sanitize_nan_and_clamp_ranges() {
        let mut gtao = GtaoSettings {
            radius: f32::NAN,
            bias: 9.0,
            intensity: -2.0,
        };
        gtao.sanitize();
        assert_eq!(gtao.radius, GtaoSettings::default().radius);
        assert_eq!(gtao.bias, 0.5);
        assert_eq!(gtao.intensity, 0.0);
        gtao.radius = f32::INFINITY;
        gtao.sanitize();
        assert_eq!(gtao.radius, 20.0);

        let mut material = MaterialTexturesV2 {
            albedo_slot: Some(1),
            mr_slot: Some(2),
            normal_slot: Some(3),
            emissive_slot: Some(4),
            emissive_strength: f32::NAN,
            normal_scale: 99.0,
        };
        material.sanitize();
        assert_eq!(material.emissive_strength, 0.0);
        assert_eq!(material.normal_scale, MaterialTexturesV2::MAX_NORMAL_SCALE);
        assert_eq!(material.normal_slot, Some(3));
        material.emissive_strength = -4.0;
        material.normal_scale = f32::NAN;
        material.sanitize();
        assert_eq!(material.emissive_strength, 0.0);
        assert_eq!(material.normal_scale, 1.0);
    }

    #[test]
    fn reverb_zone_smooth_attenuation_inner_mid_outer() {
        let zone = ReverbZone3D {
            center: [10.0, 0.0, 0.0],
            inner_radius: 2.0,
            outer_radius: 6.0,
            wet_mix: 0.8,
            preset: ReverbPreset::Hall,
        };
        let at_center = zone.compute_wet_factor([10.0, 0.0, 0.0]);
        let at_inner = zone.compute_wet_factor([12.0, 0.0, 0.0]);
        let at_mid = zone.compute_wet_factor([14.0, 0.0, 0.0]);
        let at_outer = zone.compute_wet_factor([16.0, 0.0, 0.0]);
        let outside = zone.compute_wet_factor([30.0, 0.0, 0.0]);
        assert!((at_center - 0.8).abs() < 1e-6);
        assert!((at_inner - 0.8).abs() < 1e-6);
        assert!((at_mid - 0.4).abs() < 1e-6);
        assert_eq!(at_outer, 0.0);
        assert_eq!(outside, 0.0);

        let near_mid = zone.compute_wet_factor([13.9, 0.0, 0.0]);
        let far_mid = zone.compute_wet_factor([14.1, 0.0, 0.0]);
        assert!(near_mid > at_mid && far_mid < at_mid);
        assert_eq!(zone.compute_wet_factor([f32::NAN, 0.0, 0.0]), 0.0);

        let degenerate = ReverbZone3D { inner_radius: 3.0, outer_radius: 2.0, ..zone };
        assert_eq!(degenerate.compute_wet_factor([12.5, 0.0, 0.0]), 0.8);
        assert_eq!(degenerate.compute_wet_factor([13.5, 0.0, 0.0]), 0.0);
    }

    fn make_ogg_page() -> Vec<u8> {
        let segments = [4u8, 3u8];
        let body = [1u8, 2, 3, 4, 5, 6, 7];
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"OggS");
        bytes.push(0);
        bytes.push(0x02);
        bytes.extend_from_slice(&4096u64.to_le_bytes());
        bytes.extend_from_slice(&0x1122_3344u32.to_le_bytes());
        bytes.extend_from_slice(&7u32.to_le_bytes());
        bytes.extend_from_slice(&0xAABB_CCDDu32.to_le_bytes());
        bytes.push(segments.len() as u8);
        bytes.extend_from_slice(&segments);
        bytes.extend_from_slice(&body);
        bytes
    }

    #[test]
    fn ogg_page_header_parses_valid_and_rejects_bad_magic_or_truncation() {
        let page = make_ogg_page();
        let parsed = OggPageHeader::parse(&page).expect("valid Ogg page");
        assert_eq!(parsed.version, 0);
        assert_eq!(parsed.header_type, 0x02);
        assert_eq!(parsed.granule_position, 4096);
        assert_eq!(parsed.stream_serial, 0x1122_3344);
        assert_eq!(parsed.page_sequence, 7);
        assert_eq!(parsed.segments, vec![4, 3]);
        assert_eq!(parsed.body_size, 7);

        let mut bad_magic = page.clone();
        bad_magic[0] = b'X';
        assert!(OggPageHeader::parse(&bad_magic).is_err());
        let mut bad_version = page.clone();
        bad_version[4] = 1;
        assert!(OggPageHeader::parse(&bad_version).is_err());

        for len in [0, 4, 26, 27, 28] {
            assert!(OggPageHeader::parse(&page[..len]).is_err(), "length {len} must fail");
        }
        assert!(OggPageHeader::parse(&page[..page.len() - 1]).is_err());
    }

    #[test]
    fn snap_grid_quantizes_translation_and_rotation_accurately() {
        let snap = SnapGridSettings {
            translate_step: 0.25,
            rotate_deg_step: 15.0,
            scale_step: 0.1,
        };
        let snapped = snap.snap_vec3([0.62, -0.38, 1.12]);
        assert!((snapped[0] - 0.5).abs() < 1e-6);
        assert!((snapped[1] + 0.5).abs() < 1e-6);
        assert!((snapped[2] - 1.0).abs() < 1e-6);
        assert!((snap.snap_deg(37.0) - 30.0).abs() < 1e-6);
        assert!((snap.snap_deg(-38.0) + 45.0).abs() < 1e-6);
        let scaled = snap.snap_scale([1.06, 0.94, 2.0]);
        assert!((scaled[0] - 1.1).abs() < 1e-5);
        assert!((scaled[1] - 0.9).abs() < 1e-5);

        let disabled = SnapGridSettings { translate_step: 0.0, rotate_deg_step: f32::NAN, scale_step: 0.1 };
        assert_eq!(disabled.snap_vec3([0.62, 1.0, 2.0]), [0.62, 1.0, 2.0]);
        assert_eq!(disabled.snap_deg(37.0), 37.0);
    }

    #[test]
    fn plugin_browser_filter_matches_case_insensitive_and_enabled_only() {
        let filter = PluginBrowserFilter {
            query: "  NAVmesh ".to_string(),
            category: Some("runtime".to_string()),
            enabled_only: true,
        };
        assert!(filter.matches("plugin_NavMesh", "Runtime", true));
        assert!(!filter.matches("plugin_NavMesh", "Runtime", false));
        assert!(!filter.matches("plugin_Audio", "Runtime", true));
        assert!(!filter.matches("plugin_NavMesh", "Editor", true));

        let all_categories = PluginBrowserFilter { category: Some(String::new()), ..filter };
        assert!(all_categories.matches("Plugin_NAVMESH_Tools", "Developer", true));
        assert!(!all_categories.matches("Plugin_NAVMESH_Tools", "Developer", false));
    }

    #[test]
    fn mixer_strip_binds_five_buses_and_clamps_db() {
        for (index, expected_name) in MIXER_BUS_NAMES.iter().enumerate() {
            let strip = AudioMixerStripUi::for_bus(index, -6.0).unwrap();
            assert_eq!(strip.bus_name, *expected_name);
        }
        assert!(AudioMixerStripUi::for_bus(5, 0.0).is_err());
        let mut strip = AudioMixerStripUi::for_bus(2, 0.0).unwrap();
        strip.set_volume_db(20.0);
        assert_eq!(strip.volume_db, AudioMixerStripUi::MAX_DB);
        strip.set_volume_db(f32::NEG_INFINITY);
        assert_eq!(strip.volume_db, AudioMixerStripUi::MIN_DB);
        strip.set_volume_db(f32::NAN);
        assert_eq!(strip.volume_db, AudioMixerStripUi::MIN_DB);
        strip.set_volume_db(-3.5);
        strip.muted = true;
        assert_eq!(strip.effective_volume_db(), AudioMixerStripUi::MIN_DB);
    }
}
