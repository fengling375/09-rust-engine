use serde::{Deserialize, Serialize};

pub const DEFAULT_PIPE_NAME: &str = r"\\.\pipe\rust_engine_poc_b_v1";

pub const KEY_W: u32 = 1 << 0;
pub const KEY_A: u32 = 1 << 1;
pub const KEY_S: u32 = 1 << 2;
pub const KEY_D: u32 = 1 << 3;

/// Platform-neutral descriptor for one slot of the zero-copy cross-process shared GPU texture ring.
/// On Windows v1, `texture_handle_name` and `fence_handle_name` are NT shared object names
/// created by DX12 `CreateSharedHandle` and opened in `editor_gpui` by DX11 `OpenSharedResourceByName`
/// / `OpenSharedFence`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ExternalSlotDescriptor {
    pub pid: u32,
    pub generation: u64,
    pub slot_index: u32,
    pub width: u32,
    pub height: u32,
    pub texture_handle_name: String,
    pub texture_handle_raw: u64,
    pub fence_handle_name: String,
    pub fence_handle_raw: u64,
    pub fence_value: u64,
    pub frame_seq: u64,
    pub render_version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EngineTelemetry {
    pub tick: u64,
    pub fps: f32,
    pub entity_count: usize,
    pub worker_threads: usize,
    pub vram_pool_bytes: u64,
    pub vram_creation_count: u64,
    pub render_reloads: u64,
    pub logic_reloads: u64,
    pub camera_yaw: f32,
    pub camera_pitch: f32,
    pub camera_pos: [f32; 3],
    pub left_clicks_received: u64,
    pub active_keys_mask: u32,
    pub dx12_validation_errors: u64,
    pub paused: bool,
    #[serde(default)]
    pub is_playing: bool,
    #[serde(default)]
    pub avg_frame_ms: f32,
    #[serde(default)]
    pub p95_frame_ms: f32,
    #[serde(default)]
    pub p99_frame_ms: f32,
    #[serde(default)]
    pub sim_ms: f32,
    #[serde(default)]
    pub render_ms: f32,
    #[serde(default)]
    pub exposure: f32,
    #[serde(default)]
    pub bloom_intensity: f32,
    #[serde(default)]
    pub vignette_strength: f32,
    #[serde(default)]
    pub fog_density: f32,
    #[serde(default)]
    pub frame_time_history_ms: Vec<f32>,
    #[serde(default = "default_true")]
    pub fxaa_enabled: bool,
    #[serde(default = "default_ibl_intensity")]
    pub ibl_intensity: f32,
    #[serde(default)]
    pub hdr_env_loaded: bool,
    #[serde(default)]
    pub active_anim_clip: String,
    #[serde(default)]
    pub anim_playing: bool,
    #[serde(default)]
    pub anim_joints: u32,
    #[serde(default)]
    pub anim_clips: Vec<String>,
    #[serde(default)]
    pub active_colliders: u32,
    #[serde(default)]
    pub last_raycast_hit: String,
    #[serde(default)]
    pub asset_watch_enabled: bool,
    #[serde(default)]
    pub watched_asset_count: u64,
    #[serde(default)]
    pub asset_reloads: u64,
    #[serde(default)]
    pub last_asset_reload_error: String,
}

fn default_true() -> bool {
    true
}

fn default_ibl_intensity() -> f32 {
    1.0
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct EntitySummary {
    pub entity_bits: u64,
    pub name: String,
    pub kind: String,
    pub visible: bool,
    #[serde(default)]
    pub parent_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum FieldValueDto {
    Bool(bool),
    F32(f32),
    I64(i64),
    U64(u64),
    Vec3([f32; 3]),
    Text(String),
    Ron(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReflectedFieldDto {
    pub name: String,
    pub value: FieldValueDto,
    pub read_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReflectedComponentDto {
    pub type_path: String,
    pub short_name: String,
    pub is_dynamic_plugin: bool,
    pub fields: Vec<ReflectedFieldDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SceneHierarchySnapshot {
    pub total_entities: usize,
    pub featured_entities: Vec<EntitySummary>,
    pub selected_entity_bits: u64,
    pub selected_components: Vec<ReflectedComponentDto>,
    pub recent_logs: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum EditorRequest {
    Ping,
    GetState,
    ResizeViewport {
        width: u32,
        height: u32,
    },
    ReloadPlugin {
        plugin: String,
    },
    TogglePlugin {
        plugin: String,
    },
    ViewportInput {
        keys_mask: u32,
        yaw_delta: f32,
        pitch_delta: f32,
        left_click: Option<[f32; 2]>,
    },
    SetPaused {
        paused: bool,
    },
    SelectEntity {
        entity_bits: u64,
    },
    SetEntityVisible {
        entity_bits: u64,
        visible: bool,
    },
    SetComponentField {
        entity_bits: u64,
        type_path: String,
        field_name: String,
        value: FieldValueDto,
    },
    StepSingleFrame,
    ResetHeroTransform,
    SpawnEntity {
        name: String,
        kind: String,
        translation: [f32; 3],
    },
    DespawnEntity {
        entity_bits: u64,
    },
    DuplicateEntity {
        entity_bits: u64,
    },
    SaveScene {
        path: String,
    },
    LoadScene {
        path: String,
    },
    CameraControl {
        orbit_yaw: f32,
        orbit_pitch: f32,
        pan_right: f32,
        pan_up: f32,
        zoom_delta: f32,
    },
    LoadGlbAsset {
        path: String,
    },
    LoadKtx2Pair {
        albedo_path: String,
        mr_path: String,
    },
    SetParent {
        entity_bits: u64,
        parent_name: String,
    },
    SetDebugOverlay {
        enabled: bool,
    },
    SetPlayMode {
        playing: bool,
    },
    SavePrefab {
        entity_bits: u64,
        path: String,
    },
    InstantiatePrefab {
        path: String,
        offset: [f32; 3],
    },
    SetPostProcess {
        exposure: f32,
        bloom_intensity: f32,
        vignette_strength: f32,
        fog_density: f32,
    },
    SetFxaa {
        enabled: bool,
    },
    AddComponent {
        entity_bits: u64,
        component_kind: String,
    },
    RemoveComponent {
        entity_bits: u64,
        component_kind: String,
    },
    SetIblIntensity {
        intensity: f32,
    },
    LoadHdrEnv {
        path: String,
    },
    LoadRiggedGlb {
        path: String,
    },
    PlayAnimation {
        clip: String,
        blend_secs: f32,
    },
    SetAnimPlaying {
        playing: bool,
    },
    SetAnimSpeed {
        speed: f32,
    },
    PhysicsRaycast {
        origin: [f32; 3],
        direction: [f32; 3],
        max_toi: f32,
        layer_mask: u32,
        include_sensors: bool,
    },
    LoadTemplateScene {
        template: String,
    },
    FocusSelected,
    SetCameraPreset {
        preset: String,
    },
    SetGizmoActiveAxis {
        axis: u32,
    },
    SetAssetWatchEnabled {
        enabled: bool,
    },
    ForceReloadAsset {
        relative_path: String,
    },
    CaptureViewport {
        path: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", content = "data")]
pub enum EngineResponse {
    State {
        frame: Option<ExternalSlotDescriptor>,
        telemetry: EngineTelemetry,
        #[serde(default)]
        scene: SceneHierarchySnapshot,
    },
    Ack {
        ok: bool,
        message: String,
    },
}
