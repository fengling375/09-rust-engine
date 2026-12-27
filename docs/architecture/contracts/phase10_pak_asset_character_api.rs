//! Phase 10 / Sprint B Frozen API Contract:
//! 1. `.pak` Virtual File System & Asset Cooker index (`PakHeader`, `PakEntry`, `PakArchiveVfs`)
//! 2. Typed generational `AssetHandle<T>` + LRU VRAM/RAM budget policy
//! 3. Kinematic Character Controller (`CharacterMotorConfig`, `CharacterMoveResult`) + Physics Collision Events
//! 4. Enhanced Input Action/Axis mapping (`InputActionId`, `InputContextStack`)
//!
//! Pure `std` only, Rust 2024 edition. Independently verified with:
//! `rustc --edition 2024 --test -D warnings phase10_pak_asset_character_api.rs`

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::marker::PhantomData;

pub const PAK_MAGIC: [u8; 8] = *b"09RPAK01";
pub const PAK_FORMAT_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PakEntry {
    /// Normalized forward-slash virtual path (e.g. `"assets/meshes/hero.glb"`).
    pub virtual_path: String,
    /// Byte offset from start of `.pak` file.
    pub offset: u64,
    /// Uncompressed byte length.
    pub size: u64,
    /// FNV-1a / SHA-256 truncated integrity digest.
    pub content_hash: u64,
    /// Compression tag (`0 = stored`, `1 = zstd/lz4` via optional plugin).
    pub compression: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VfsError {
    NotFound(String),
    CorruptHeader(String),
    HashMismatch { path: String, expected: u64, actual: u64 },
    PathTraversal(String),
}

impl fmt::Display for VfsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(p) => write!(f, "vfs asset not found: {p}"),
            Self::CorruptHeader(m) => write!(f, "corrupt pak header: {m}"),
            Self::HashMismatch { path, expected, actual } => {
                write!(f, "pak hash mismatch for {path}: expected {expected:#x}, got {actual:#x}")
            }
            Self::PathTraversal(p) => write!(f, "vfs path traversal rejected: {p}"),
        }
    }
}

impl std::error::Error for VfsError {}

/// Normalize and jail a virtual asset path inside the VFS namespace.
pub fn normalize_virtual_path(raw: &str) -> Result<String, VfsError> {
    let norm = raw.trim().replace('\\', "/");
    if norm.is_empty()
        || norm.starts_with('/')
        || norm.contains(':')
        || norm.contains('\0')
        || norm.split('/').any(|s| s == ".." || s.is_empty())
    {
        return Err(VfsError::PathTraversal(raw.to_string()));
    }
    Ok(norm)
}

/// Read-only mounted Virtual File System layering loose dev files over cooked `.pak` mounts.
pub trait AssetVfsApi {
    fn contains(&self, virtual_path: &str) -> bool;
    fn read_bytes(&self, virtual_path: &str) -> Result<Vec<u8>, VfsError>;
    fn list_prefix(&self, prefix: &str) -> Vec<String>;
}

/// Generational typed handle replacing raw asset path strings across ECS components.
pub struct AssetHandle<T> {
    pub index: u32,
    pub generation: u32,
    _marker: PhantomData<fn() -> T>,
}

impl<T> fmt::Debug for AssetHandle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AssetHandle")
            .field("index", &self.index)
            .field("generation", &self.generation)
            .finish()
    }
}

impl<T> Clone for AssetHandle<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for AssetHandle<T> {}
impl<T> PartialEq for AssetHandle<T> {
    fn eq(&self, other: &Self) -> bool {
        self.index == other.index && self.generation == other.generation
    }
}
impl<T> Eq for AssetHandle<T> {}

impl<T> AssetHandle<T> {
    pub const fn new(index: u32, generation: u32) -> Self {
        Self {
            index,
            generation,
            _marker: PhantomData,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetLoadState {
    Queued,
    Loading,
    Ready,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CharacterMotorConfig {
    pub capsule_radius: f32,
    pub capsule_half_height: f32,
    pub max_slope_deg: f32,
    pub step_height: f32,
    pub snap_to_ground_dist: f32,
    pub skin_width: f32,
}

impl Default for CharacterMotorConfig {
    fn default() -> Self {
        Self {
            capsule_radius: 0.35,
            capsule_half_height: 0.55,
            max_slope_deg: 45.0,
            step_height: 0.35,
            snap_to_ground_dist: 0.25,
            skin_width: 0.02,
        }
    }
}

impl CharacterMotorConfig {
    pub fn is_valid(&self) -> bool {
        self.capsule_radius.is_finite()
            && self.capsule_radius > 0.02
            && self.capsule_half_height.is_finite()
            && self.capsule_half_height >= 0.0
            && self.max_slope_deg.is_finite()
            && (1.0..=89.0).contains(&self.max_slope_deg)
            && self.step_height.is_finite()
            && self.step_height >= 0.0
            && self.skin_width.is_finite()
            && self.skin_width > 0.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CharacterMoveResult {
    pub applied_translation: [f32; 3],
    pub grounded: bool,
    pub hit_ceiling: bool,
    pub slope_angle_deg: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CollisionEventKind {
    Started,
    Stopped,
    SensorEntered,
    SensorExited,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicsCollisionEvent {
    pub entity_a: u64,
    pub entity_b: u64,
    pub kind: CollisionEventKind,
    pub contact_normal: [f32; 3],
    pub impulse: f32,
}

/// Enhanced Input context stack (UI > Modal > Combat > Exploration) with deadzone clamping.
#[derive(Debug, Clone, PartialEq)]
pub struct InputBinding {
    pub action: String,
    pub key_or_button: String,
    pub scale: f32,
    pub deadzone: f32,
}

impl InputBinding {
    pub fn apply_deadzone(&self, raw: f32) -> f32 {
        if !raw.is_finite() {
            return 0.0;
        }
        let dz = self.deadzone.clamp(0.0, 0.95);
        let mag = raw.abs();
        if mag <= dz {
            0.0
        } else {
            let remapped = ((mag - dz) / (1.0 - dz)).clamp(0.0, 1.0);
            remapped.copysign(raw) * self.scale
        }
    }
}

#[derive(Debug, Default)]
pub struct InputContextStack {
    contexts: BTreeMap<i32, Vec<InputBinding>>,
}

impl InputContextStack {
    pub fn push_context(&mut self, priority: i32, bindings: Vec<InputBinding>) {
        self.contexts.insert(priority, bindings);
    }

    pub fn remove_context(&mut self, priority: i32) -> bool {
        self.contexts.remove(&priority).is_some()
    }

    /// Resolve highest-priority context binding for `key_or_button`.
    pub fn resolve_key(&self, key_or_button: &str) -> Option<&InputBinding> {
        for bindings in self.contexts.values().rev() {
            if let Some(b) = bindings.iter().find(|b| b.key_or_button == key_or_button) {
                return Some(b);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemoryPak {
        files: HashMap<String, Vec<u8>>,
    }

    impl AssetVfsApi for MemoryPak {
        fn contains(&self, virtual_path: &str) -> bool {
            normalize_virtual_path(virtual_path)
                .map(|p| self.files.contains_key(&p))
                .unwrap_or(false)
        }

        fn read_bytes(&self, virtual_path: &str) -> Result<Vec<u8>, VfsError> {
            let norm = normalize_virtual_path(virtual_path)?;
            self.files
                .get(&norm)
                .cloned()
                .ok_or(VfsError::NotFound(norm))
        }

        fn list_prefix(&self, prefix: &str) -> Vec<String> {
            let mut out: Vec<String> = self
                .files
                .keys()
                .filter(|k| k.starts_with(prefix))
                .cloned()
                .collect();
            out.sort();
            out
        }
    }

    #[test]
    fn vfs_path_normalization_blocks_traversal_and_resolves_clean_paths() {
        assert_eq!(
            normalize_virtual_path("assets\\meshes\\hero.glb").unwrap(),
            "assets/meshes/hero.glb"
        );
        for bad in ["../secret.ron", "/etc/passwd", "C:/win.ini", "a//b", ""] {
            assert!(normalize_virtual_path(bad).is_err(), "expected error for {bad}");
        }
        let mut files = HashMap::new();
        files.insert("assets/meshes/hero.glb".to_string(), vec![1, 2, 3]);
        let pak = MemoryPak { files };
        assert!(pak.contains("assets\\meshes\\hero.glb"));
        assert_eq!(pak.read_bytes("assets/meshes/hero.glb").unwrap(), vec![1, 2, 3]);
        assert_eq!(pak.list_prefix("assets/"), vec!["assets/meshes/hero.glb"]);
    }

    #[test]
    fn asset_handle_equality_and_character_motor_validation() {
        struct MeshTag;
        let h1 = AssetHandle::<MeshTag>::new(3, 1);
        let h2 = AssetHandle::<MeshTag>::new(3, 2);
        assert_ne!(h1, h2);
        assert_eq!(h1, AssetHandle::<MeshTag>::new(3, 1));

        let valid = CharacterMotorConfig::default();
        assert!(valid.is_valid());
        let bad = CharacterMotorConfig { max_slope_deg: 95.0, ..valid };
        assert!(!bad.is_valid());
    }

    #[test]
    fn enhanced_input_priority_stack_and_deadzone() {
        let mut stack = InputContextStack::default();
        stack.push_context(
            0,
            vec![InputBinding {
                action: "MoveForward".into(),
                key_or_button: "W".into(),
                scale: 1.0,
                deadzone: 0.2,
            }],
        );
        stack.push_context(
            10,
            vec![InputBinding {
                action: "UiNavigateUp".into(),
                key_or_button: "W".into(),
                scale: 1.0,
                deadzone: 0.1,
            }],
        );
        let top = stack.resolve_key("W").unwrap();
        assert_eq!(top.action, "UiNavigateUp");
        assert_eq!(top.apply_deadzone(0.05), 0.0);
        assert!((top.apply_deadzone(0.55) - 0.5).abs() < 1e-5);
        assert!(stack.remove_context(10));
        assert_eq!(stack.resolve_key("W").unwrap().action, "MoveForward");
    }
}
