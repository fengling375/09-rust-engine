//! Phase 8A Asset Directory File Watcher & Automatic Hot-Reload API contract.
//!
//! Self-contained Rust 2024 contract (`std` only). The OS watcher (`notify`) lives
//! exclusively inside `engine_host` behind [`AssetWatcherBackend`]; neither
//! `engine_sdk` nor `engine_render_sdk` may depend on it, keeping SDK DLL SVH
//! hashes invariant. All GPU replacement happens in-place inside the single
//! `GpuResourcePool` (`creation_count == 1`) at a frame safe point.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Monotonic asset identifier assigned by `AssetRegistry`.
pub type AssetId = u64;

/// Canonical classification of hot-reloadable assets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AssetKind {
    /// `.glb` scene/mesh model; reloads meshes/materials in place.
    Glb,
    /// `.ktx2` compressed texture (albedo / metallic-roughness pair heuristic).
    Ktx2,
    /// `.hdr` RGBE environment map for IBL.
    Hdr,
    /// `.wgsl` render-plugin shader source (in-place shader reload or rebuild).
    Wgsl,
    /// `.ron` or `.prefab.ron` data asset (editor notification only; never overwrites dirty scene).
    Ron,
}

impl AssetKind {
    /// Classifies a path by extension/name. `.prefab.ron` maps to `AssetKind::Ron`.
    pub fn from_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?.to_ascii_lowercase();
        if name.ends_with(".prefab.ron") || name.ends_with(".ron") {
            return Some(Self::Ron);
        }
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "glb" => Some(Self::Glb),
            "ktx2" => Some(Self::Ktx2),
            "hdr" => Some(Self::Hdr),
            "wgsl" => Some(Self::Wgsl),
            _ => None,
        }
    }

    /// Stable wire name used in telemetry and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Glb => "glb",
            Self::Ktx2 => "ktx2",
            Self::Hdr => "hdr",
            Self::Wgsl => "wgsl",
            Self::Ron => "ron",
        }
    }

    /// Whether this kind mutates GPU resources or triggers a shader reload.
    pub const fn is_gpu_backed(self) -> bool {
        matches!(self, Self::Glb | Self::Ktx2 | Self::Hdr | Self::Wgsl)
    }
}

/// Configuration for the host-resident asset watcher.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetWatchConfig {
    /// Master switch (`EditorRequest::SetAssetWatchEnabled`). Default `true`.
    pub enabled: bool,
    /// Root directory watched recursively (must be canonicalized inside asset root).
    pub watch_root: PathBuf,
    /// Quiet window used by [`DebounceCoalescer`] to merge bursts. Default 120 ms.
    pub debounce_window: Duration,
    /// Backoff schedule for partial writes / Windows sharing violations. Default 30/60/120 ms.
    pub retry_backoffs: Vec<Duration>,
    /// Watch `crates/plugin_render/src/*.wgsl` and reload/rebuild render shaders.
    pub watch_shaders: bool,
}

impl Default for AssetWatchConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            watch_root: PathBuf::from("assets"),
            debounce_window: Duration::from_millis(120),
            retry_backoffs: vec![
                Duration::from_millis(30),
                Duration::from_millis(60),
                Duration::from_millis(120),
            ],
            watch_shaders: true,
        }
    }
}

impl AssetWatchConfig {
    /// Returns true if `candidate` resolves to a path inside `allowed_root` with no `..` escape.
    /// Symlinks must be canonicalized by the caller before invoking this lexical check.
    pub fn is_path_allowed(allowed_root: &Path, candidate: &Path) -> bool {
        if candidate.components().any(|c| matches!(c, Component::ParentDir)) {
            return false;
        }
        candidate.starts_with(allowed_root)
    }
}

/// Normalized event emitted by [`AssetWatcherBackend`] after debounce coalescing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetChangeEvent {
    /// Optional pre-registered id (None when a brand-new file appears on disk).
    pub asset_id: Option<AssetId>,
    /// Path relative to the configured asset root (forward-slash normalized recommended).
    pub relative_path: PathBuf,
    /// Detected asset class; constructor guarantees `Some` via [`AssetChangeEvent::new`].
    pub kind: AssetKind,
    /// Last modification timestamp observed when the debounce window closed.
    pub modified_at: SystemTime,
    /// Monotonic sequence number assigned by the host watcher thread.
    pub sequence: u64,
}

impl AssetChangeEvent {
    /// Builds an event, rejecting unsupported extensions and path traversal.
    ///
    /// Preconditions: `relative_path` is relative to the asset root.
    /// Postconditions: on `Ok`, `relative_path` has no `ParentDir` components and `kind` matches.
    pub fn new(
        asset_id: Option<AssetId>,
        relative_path: PathBuf,
        modified_at: SystemTime,
        sequence: u64,
    ) -> Result<Self, AssetReloadError> {
        if relative_path.is_absolute()
            || relative_path
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(AssetReloadError::PathTraversal(relative_path));
        }
        let kind = AssetKind::from_path(&relative_path)
            .ok_or_else(|| AssetReloadError::UnsupportedExtension(relative_path.clone()))?;
        Ok(Self {
            asset_id,
            relative_path,
            kind,
            modified_at,
            sequence,
        })
    }
}

/// Structured reload failure, surfaced through `last_asset_reload_error` and `recent_logs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetReloadError {
    /// Path attempted to escape the asset root (`..`, absolute path, symlink escape).
    PathTraversal(PathBuf),
    /// Extension is not part of the Phase 8A supported set.
    UnsupportedExtension(PathBuf),
    /// File still locked or partially written after all retry backoffs elapsed.
    IoRetryExhausted { path: PathBuf, attempts: u32, detail: String },
    /// Validation failed before any GPU upload; old GPU state remains intact.
    ValidationFailed { path: PathBuf, reason: String },
    /// Shader reload/rebuild failed without breaking `RenderPluginVTable` ABI.
    ShaderReloadFailed { path: PathBuf, reason: String },
    /// `.ron` / `.prefab.ron` observed; editor notified and dirty scene left untouched.
    DirtySceneProtected { path: PathBuf },
    /// Asset is not registered and cannot be auto-registered.
    UnknownAsset(PathBuf),
}

impl fmt::Display for AssetReloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PathTraversal(p) => write!(f, "path traversal rejected: {}", p.display()),
            Self::UnsupportedExtension(p) => write!(f, "unsupported asset extension: {}", p.display()),
            Self::IoRetryExhausted { path, attempts, detail } => write!(
                f,
                "I/O retry exhausted after {attempts} attempts for {}: {detail}",
                path.display()
            ),
            Self::ValidationFailed { path, reason } => {
                write!(f, "asset validation failed for {}: {reason}", path.display())
            }
            Self::ShaderReloadFailed { path, reason } => {
                write!(f, "shader reload failed for {}: {reason}", path.display())
            }
            Self::DirtySceneProtected { path } => {
                write!(f, "dirty scene protected, editor notified: {}", path.display())
            }
            Self::UnknownAsset(p) => write!(f, "unknown asset: {}", p.display()),
        }
    }
}

impl std::error::Error for AssetReloadError {}

/// Outcome of processing one coalesced reload request at a Frame Safe Point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetReloadOutcome {
    /// GPU resource updated in-place or shader swapped; `vram_creation_count` unchanged.
    ReloadedInPlace { asset_id: AssetId, kind: AssetKind },
    /// Newly discovered file registered (only non-scene-mutating kinds; no pool recreation).
    Registered { asset_id: AssetId, kind: AssetKind },
    /// `.ron` / `.prefab.ron` change delivered to editor; no scene overwrite performed.
    EditorNotifiedOnly { path: PathBuf },
    /// Validation or I/O failed cleanly; prior GPU asset remains bound.
    RolledBack { error: AssetReloadError },
}

/// Cumulative counters mirrored into tail-appended `EngineTelemetry` fields.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AssetReloadStats {
    /// Number of paths currently watched (reported as `watched_asset_count`).
    pub watched_asset_count: u64,
    /// Successful in-place reloads/registrations (reported as `asset_reloads`).
    pub asset_reloads: u64,
    /// Failed attempts, rolled back before GPU mutation or restored cleanly.
    pub asset_reload_failures: u64,
    /// Last error message for tail-appended `last_asset_reload_error` (`""` when none).
    pub last_asset_reload_error: String,
}

impl AssetReloadStats {
    /// Records an outcome, updating counters and last error message deterministically.
    pub fn record(&mut self, outcome: &AssetReloadOutcome) {
        match outcome {
            AssetReloadOutcome::ReloadedInPlace { .. } | AssetReloadOutcome::Registered { .. } => {
                self.asset_reloads += 1;
            }
            AssetReloadOutcome::EditorNotifiedOnly { .. } => {}
            AssetReloadOutcome::RolledBack { error } => {
                self.asset_reload_failures += 1;
                self.last_asset_reload_error = error.to_string();
            }
        }
    }
}

/// Registry-side bookkeeping for one watched asset.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetMetadataRecord {
    pub asset_id: AssetId,
    pub relative_path: PathBuf,
    pub kind: AssetKind,
    /// Fingerprint of last successfully committed bytes (e.g. FNV-1a or size+mtime hash).
    pub content_fingerprint: u64,
    pub last_modified: SystemTime,
    /// Set while scene edits are unsaved; blocks `.ron` / `.prefab.ron` silent overwrite.
    pub scene_dirty: bool,
}

/// OS-level watcher abstraction implemented inside `engine_host` only (wraps `notify`).
///
/// Implementor contract: events are pushed from the OS callback thread into an internal
/// channel; callers drain on the main/host loop. No GPU or ECS access occurs here.
pub trait AssetWatcherBackend {
    /// Starts watching `config.watch_root` (and shader dir if enabled). Idempotent enable.
    fn start(&mut self, config: &AssetWatchConfig) -> Result<(), String>;
    /// Stops OS watches and drops queued raw notifications.
    fn stop(&mut self);
    /// Whether the OS watcher is currently running.
    fn is_running(&self) -> bool;
    /// Non-blocking drain of raw filesystem events observed since last poll.
    fn poll_raw_events(&mut self) -> Vec<RawFsEvent>;
}

/// Raw OS event kind before debounce filtering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawFsEventKind {
    Create,
    Modify,
    Remove,
    Rename,
}

/// Unfiltered event emitted by the OS watcher thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawFsEvent {
    pub path: PathBuf,
    pub kind: RawFsEventKind,
    pub observed_at: SystemTime,
}

/// Pure-Rust debounce & coalescing stage (120 ms quiet window per path).
///
/// Merges bursts (e.g. editor save-temp-rename sequences) into a single
/// [`AssetChangeEvent`] per path per quiet window, ordered deterministically by path.
#[derive(Debug, Default)]
pub struct DebounceCoalescer {
    window: Duration,
    pending: BTreeMap<PathBuf, PendingEntry>,
}

#[derive(Debug, Clone)]
struct PendingEntry {
    first_seen: SystemTime,
    last_seen: SystemTime,
    kind_hint: Option<RawFsEventKind>,
}

impl DebounceCoalescer {
    /// Creates a coalescer with a non-zero quiet window (defaults to 120 ms if zero passed).
    pub fn new(window: Duration) -> Self {
        Self {
            window: if window.is_zero() { Duration::from_millis(120) } else { window },
            pending: BTreeMap::new(),
        }
    }

    /// Quiet window duration configured for this coalescer.
    pub fn window(&self) -> Duration {
        self.window
    }

    /// Number of distinct paths awaiting flush.
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Records a raw event. Duplicate creates/modifies on the same path coalesce.
    ///
    /// Preconditions: `event.path` may be absolute or root-relative; caller normalizes and
    /// validates containment before passing the flushed `AssetChangeEvent` downstream.
    /// Postconditions: `pending_len()` increases by at most 1; `last_seen` becomes monotonic max.
    pub fn push(&mut self, event: RawFsEvent) {
        let entry = self.pending.entry(event.path).or_insert(PendingEntry {
            first_seen: event.observed_at,
            last_seen: event.observed_at,
            kind_hint: Some(event.kind),
        });
        if event.observed_at > entry.last_seen {
            entry.last_seen = event.observed_at;
        }
        if matches!(event.kind, RawFsEventKind::Remove | RawFsEventKind::Rename) {
            entry.kind_hint = Some(event.kind);
        }
    }

    /// Flushes paths whose quiet window `[last_seen, now]` has fully elapsed.
    ///
    /// Preconditions: `now` comes from a monotonic-ish wall clock consistent with `push` timestamps.
    /// Postconditions: returned events have unique `relative_path`s, sorted ascending by path,
    /// and are removed from the internal pending map. Sequence numbers start at `next_sequence`
    /// and increment by 1. Paths failing `AssetChangeEvent::new` are skipped (never emitted).
    pub fn flush_ready(
        &mut self,
        now: SystemTime,
        next_sequence: &mut u64,
    ) -> Vec<AssetChangeEvent> {
        let ready_keys: Vec<PathBuf> = self
            .pending
            .iter()
            .filter(|(_, entry)| {
                now.duration_since(entry.last_seen)
                    .map(|elapsed| elapsed >= self.window)
                    .unwrap_or(false)
            })
            .map(|(path, _)| path.clone())
            .collect();

        let mut out = Vec::with_capacity(ready_keys.len());
        for key in ready_keys {
            if let Some(entry) = self.pending.remove(&key) {
                if let Ok(event) = AssetChangeEvent::new(None, key, entry.last_seen, *next_sequence) {
                    *next_sequence = next_sequence.saturating_add(1);
                    out.push(event);
                }
            }
        }
        out
    }

    /// Drops all pending entries (e.g. when watch is disabled).
    pub fn clear(&mut self) {
        self.pending.clear();
    }
}

/// Executes validated asset replacement at the host Frame Safe Point.
///
/// Implementor invariants:
/// - MUST decode & validate into CPU staging memory BEFORE touching `GpuResourcePool`.
/// - MUST reuse existing `GpuResourcePool` allocations/handles in place so that
///   `vram_creation_count` stays `1` and `creation_count` of the pool never changes.
/// - `.wgsl` reload MUST preserve `RenderPluginVTable` ABI and fall back to previous
///   shader module on pipeline creation failure without crashing `editor_gpui`.
/// - `.ron` / `.prefab.ron` MUST emit `EditorNotifiedOnly` when `scene_dirty == true`
///   (and by default always for scene assets; never silently overwrite dirty state).
pub trait AssetReloadHandler {
    /// Executes reload for a single debounced event.
    fn reload_at_safe_point(&mut self, event: &AssetChangeEvent) -> AssetReloadOutcome;

    /// Retries I/O on sharing violation using 30/60/120 ms exponential schedule.
    /// Default policy is documented by `AssetWatchConfig::default().retry_backoffs`.
    fn retry_schedule(&self) -> Vec<Duration> {
        AssetWatchConfig::default().retry_backoffs
    }
}

/// Minimal registry view needed by the watcher coordinator.
pub trait AssetRegistryApi {
    /// Looks up an existing record by path.
    fn find_by_path(&self, relative_path: &Path) -> Option<&AssetMetadataRecord>;
    /// Looks up an existing record by id.
    fn find_by_id(&self, asset_id: AssetId) -> Option<&AssetMetadataRecord>;
    /// Registers or refreshes metadata after a successful reload commit.
    fn upsert_metadata(&mut self, record: AssetMetadataRecord) -> AssetId;
    /// Current number of watched/registered asset records.
    fn watched_count(&self) -> u64;
}

#[cfg(test)]
mod contract_tests {
    use super::*;

    #[test]
    fn asset_kind_classification_and_gpu_flag() {
        assert_eq!(AssetKind::from_path(Path::new("a/b/scene.GLB")), Some(AssetKind::Glb));
        assert_eq!(AssetKind::from_path(Path::new("tex/albedo.ktx2")), Some(AssetKind::Ktx2));
        assert_eq!(AssetKind::from_path(Path::new("env/sky.hdr")), Some(AssetKind::Hdr));
        assert_eq!(AssetKind::from_path(Path::new("src/pbr.wgsl")), Some(AssetKind::Wgsl));
        assert_eq!(AssetKind::from_path(Path::new("p/x.prefab.ron")), Some(AssetKind::Ron));
        assert_eq!(AssetKind::from_path(Path::new("readme.txt")), None);
        assert!(AssetKind::Wgsl.is_gpu_backed());
        assert!(!AssetKind::Ron.is_gpu_backed());
    }

    #[test]
    fn path_traversal_and_absolute_paths_rejected() {
        let now = SystemTime::UNIX_EPOCH;
        assert!(matches!(
            AssetChangeEvent::new(None, PathBuf::from("../secret.glb"), now, 1),
            Err(AssetReloadError::PathTraversal(_))
        ));
        assert!(!AssetWatchConfig::is_path_allowed(
            Path::new("D:/proj/assets"),
            Path::new("D:/proj/assets/../outside.glb")
        ));
        assert!(AssetWatchConfig::is_path_allowed(
            Path::new("D:/proj/assets"),
            Path::new("D:/proj/assets/models/a.glb")
        ));
    }

    #[test]
    fn debounce_coalesces_burst_and_preserves_order() {
        let t0 = SystemTime::UNIX_EPOCH;
        let mut c = DebounceCoalescer::new(Duration::from_millis(120));
        for i in 0..5 {
            c.push(RawFsEvent {
                path: PathBuf::from("b.glb"),
                kind: RawFsEventKind::Modify,
                observed_at: t0 + Duration::from_millis(i * 10),
            });
        }
        c.push(RawFsEvent {
            path: PathBuf::from("a.ktx2"),
            kind: RawFsEventKind::Create,
            observed_at: t0 + Duration::from_millis(20),
        });
        assert_eq!(c.pending_len(), 2);

        let mut seq = 10;
        // 40ms + 120ms quiet window not yet reached at t0+120ms (last_seen is t0+40).
        assert!(c.flush_ready(t0 + Duration::from_millis(120), &mut seq).is_empty());
        let flushed = c.flush_ready(t0 + Duration::from_millis(161), &mut seq);
        assert_eq!(flushed.len(), 2);
        assert_eq!(flushed[0].relative_path, PathBuf::from("a.ktx2"));
        assert_eq!(flushed[1].relative_path, PathBuf::from("b.glb"));
        assert_eq!(flushed[0].sequence, 10);
        assert_eq!(flushed[1].sequence, 11);
        assert_eq!(seq, 12);
        assert_eq!(c.pending_len(), 0);
    }

    #[test]
    fn stats_and_config_defaults_match_contract() {
        let cfg = AssetWatchConfig::default();
        assert!(cfg.enabled);
        assert_eq!(cfg.debounce_window, Duration::from_millis(120));
        assert_eq!(
            cfg.retry_backoffs,
            vec![
                Duration::from_millis(30),
                Duration::from_millis(60),
                Duration::from_millis(120)
            ]
        );

        let mut stats = AssetReloadStats::default();
        stats.record(&AssetReloadOutcome::ReloadedInPlace { asset_id: 1, kind: AssetKind::Glb });
        stats.record(&AssetReloadOutcome::EditorNotifiedOnly { path: PathBuf::from("s.ron") });
        stats.record(&AssetReloadOutcome::RolledBack {
            error: AssetReloadError::ValidationFailed {
                path: PathBuf::from("bad.ktx2"),
                reason: "bad magic".into(),
            },
        });
        assert_eq!(stats.asset_reloads, 1);
        assert_eq!(stats.asset_reload_failures, 1);
        assert!(stats.last_asset_reload_error.contains("bad magic"));
    }
}
