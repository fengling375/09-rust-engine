#![allow(dead_code)]
//! Phase 10A / Sprint B: Pure-`std` `.pak` Asset Cooker, Layered Virtual File System (`AssetVfs`),
//! and Generational `AssetHandle<T>` + LRU Byte-Budget Store.
//!
//! Binary `.pak` layout (`09RPAK01` v1):
//! - Header (24 bytes): `magic[8]` | `version: u32 LE` | `entry_count: u32 LE` | `toc_offset: u64 LE`
//! - Data section: concatenated raw asset bytes (stored, compression=0)
//! - TOC at `toc_offset`: `entry_count` records of:
//!   `path_len: u32 LE` | `utf8_path` | `offset: u64 LE` | `size: u64 LE` | `fnv1a64: u64 LE` | `compression: u8`
//!
//! Zero external crates, zero `unsafe`, strict path-traversal jail, atomic writes.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

pub const PAK_MAGIC: [u8; 8] = *b"09RPAK01";
pub const PAK_FORMAT_VERSION: u32 = 1;
const HEADER_SIZE: u64 = 24;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PakEntry {
    pub virtual_path: String,
    pub offset: u64,
    pub size: u64,
    pub content_hash: u64,
    pub compression: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PakCookSummary {
    pub archive_path: PathBuf,
    pub entry_count: usize,
    pub payload_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PakVerifyReport {
    pub entry_count: usize,
    pub verified_bytes: u64,
    pub corrupt_entries: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VfsError {
    NotFound(String),
    CorruptHeader(String),
    HashMismatch {
        path: String,
        expected: u64,
        actual: u64,
    },
    PathTraversal(String),
    Io(String),
}

impl fmt::Display for VfsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(p) => write!(f, "vfs asset not found: {p}"),
            Self::CorruptHeader(m) => write!(f, "corrupt pak header: {m}"),
            Self::HashMismatch {
                path,
                expected,
                actual,
            } => write!(
                f,
                "pak integrity mismatch for '{path}': expected {expected:#018x}, got {actual:#018x}"
            ),
            Self::PathTraversal(p) => write!(f, "vfs path traversal rejected: {p}"),
            Self::Io(m) => write!(f, "vfs io error: {m}"),
        }
    }
}

impl std::error::Error for VfsError {}

pub fn fnv1a_64(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    let mut hash = OFFSET_BASIS;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// Normalize and jail a virtual asset path inside the VFS namespace.
pub fn normalize_virtual_path(raw: &str) -> Result<String, VfsError> {
    let norm = raw.trim().replace('\\', "/");
    if norm.is_empty()
        || norm.starts_with('/')
        || norm.contains(':')
        || norm.contains('\0')
        || norm.split('/').any(|s| s == ".." || s.is_empty() || s == ".")
    {
        return Err(VfsError::PathTraversal(raw.to_string()));
    }
    Ok(norm)
}

fn collect_cook_files(root: &Path, cur: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), VfsError> {
    let rd = fs::read_dir(cur).map_err(|e| VfsError::Io(format!("read_dir {}: {e}", cur.display())))?;
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for path in entries {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if matches!(name, ".git" | "target" | "node_modules") || name.ends_with(".tmp") {
            continue;
        }
        if path.is_dir() {
            collect_cook_files(root, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(root)
                .map_err(|e| VfsError::Io(e.to_string()))?;
            let virt = normalize_virtual_path(&rel.to_string_lossy())?;
            out.push((virt, path));
        }
    }
    Ok(())
}

/// Cook a directory tree into a deterministic, integrity-hashed `.pak` archive atomically.
pub fn cook_directory_to_pak(src_dir: &Path, out_pak: &Path) -> Result<PakCookSummary, VfsError> {
    if !src_dir.is_dir() {
        return Err(VfsError::Io(format!(
            "source directory does not exist: {}",
            src_dir.display()
        )));
    }
    let mut files = Vec::new();
    collect_cook_files(src_dir, src_dir, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));

    if let Some(parent) = out_pak.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| VfsError::Io(e.to_string()))?;
    }
    let fname = out_pak
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "archive.pak".to_string());
    let tmp_path = out_pak.with_file_name(format!("{fname}.tmp"));

    let res = (|| -> Result<PakCookSummary, VfsError> {
        let mut f = File::create(&tmp_path).map_err(|e| VfsError::Io(e.to_string()))?;
        // Write placeholder header; finalized after TOC offset is known.
        f.write_all(&[0u8; HEADER_SIZE as usize])
            .map_err(|e| VfsError::Io(e.to_string()))?;

        let mut cursor = HEADER_SIZE;
        let mut entries = Vec::with_capacity(files.len());
        let mut payload_bytes = 0u64;

        for (virt, disk_path) in &files {
            let data = fs::read(disk_path)
                .map_err(|e| VfsError::Io(format!("read {}: {e}", disk_path.display())))?;
            let hash = fnv1a_64(&data);
            let size = data.len() as u64;
            f.write_all(&data)
                .map_err(|e| VfsError::Io(e.to_string()))?;
            entries.push(PakEntry {
                virtual_path: virt.clone(),
                offset: cursor,
                size,
                content_hash: hash,
                compression: 0,
            });
            cursor = cursor.checked_add(size).ok_or_else(|| {
                VfsError::CorruptHeader("pak payload exceeded u64 bounds".to_string())
            })?;
            payload_bytes += size;
        }

        let toc_offset = cursor;
        let mut toc_buf = Vec::new();
        for e in &entries {
            let pb = e.virtual_path.as_bytes();
            toc_buf.extend_from_slice(&(pb.len() as u32).to_le_bytes());
            toc_buf.extend_from_slice(pb);
            toc_buf.extend_from_slice(&e.offset.to_le_bytes());
            toc_buf.extend_from_slice(&e.size.to_le_bytes());
            toc_buf.extend_from_slice(&e.content_hash.to_le_bytes());
            toc_buf.push(e.compression);
        }
        f.write_all(&toc_buf)
            .map_err(|e| VfsError::Io(e.to_string()))?;
        let total_bytes = toc_offset + toc_buf.len() as u64;

        f.seek(SeekFrom::Start(0))
            .map_err(|e| VfsError::Io(e.to_string()))?;
        let mut hdr = [0u8; HEADER_SIZE as usize];
        hdr[0..8].copy_from_slice(&PAK_MAGIC);
        hdr[8..12].copy_from_slice(&PAK_FORMAT_VERSION.to_le_bytes());
        hdr[12..16].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        hdr[16..24].copy_from_slice(&toc_offset.to_le_bytes());
        f.write_all(&hdr).map_err(|e| VfsError::Io(e.to_string()))?;
        f.sync_all().map_err(|e| VfsError::Io(e.to_string()))?;
        drop(f);

        fs::rename(&tmp_path, out_pak).map_err(|e| VfsError::Io(e.to_string()))?;
        Ok(PakCookSummary {
            archive_path: out_pak.to_path_buf(),
            entry_count: entries.len(),
            payload_bytes,
            total_bytes,
        })
    })();

    if res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    res
}

#[derive(Debug, Clone)]
pub struct PakArchive {
    path: PathBuf,
    file_len: u64,
    entries: BTreeMap<String, PakEntry>,
}

impl PakArchive {
    pub fn open(path: &Path) -> Result<Self, VfsError> {
        let mut f = File::open(path)
            .map_err(|e| VfsError::Io(format!("open pak {}: {e}", path.display())))?;
        let file_len = f
            .metadata()
            .map_err(|e| VfsError::Io(e.to_string()))?
            .len();
        if file_len < HEADER_SIZE {
            return Err(VfsError::CorruptHeader(
                "pak file smaller than 24-byte header".to_string(),
            ));
        }

        let mut hdr = [0u8; HEADER_SIZE as usize];
        f.read_exact(&mut hdr)
            .map_err(|e| VfsError::Io(e.to_string()))?;
        if hdr[0..8] != PAK_MAGIC {
            return Err(VfsError::CorruptHeader("invalid 09RPAK01 magic".to_string()));
        }
        let version = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
        if version != PAK_FORMAT_VERSION {
            return Err(VfsError::CorruptHeader(format!(
                "unsupported pak version {version}"
            )));
        }
        let entry_count = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]) as usize;
        let toc_offset = u64::from_le_bytes([
            hdr[16], hdr[17], hdr[18], hdr[19], hdr[20], hdr[21], hdr[22], hdr[23],
        ]);
        if toc_offset < HEADER_SIZE || toc_offset > file_len {
            return Err(VfsError::CorruptHeader(format!(
                "invalid toc_offset {toc_offset} (file_len={file_len})"
            )));
        }

        f.seek(SeekFrom::Start(toc_offset))
            .map_err(|e| VfsError::Io(e.to_string()))?;
        let mut toc = Vec::with_capacity((file_len - toc_offset) as usize);
        f.read_to_end(&mut toc)
            .map_err(|e| VfsError::Io(e.to_string()))?;

        let mut pos = 0usize;
        let mut entries = BTreeMap::new();
        for _ in 0..entry_count {
            if pos + 4 > toc.len() {
                return Err(VfsError::CorruptHeader("truncated TOC path_len".to_string()));
            }
            let plen = u32::from_le_bytes([toc[pos], toc[pos + 1], toc[pos + 2], toc[pos + 3]]) as usize;
            pos += 4;
            if pos + plen + 25 > toc.len() {
                return Err(VfsError::CorruptHeader("truncated TOC entry".to_string()));
            }
            let raw_path = std::str::from_utf8(&toc[pos..pos + plen])
                .map_err(|_| VfsError::CorruptHeader("non-UTF8 virtual path in TOC".to_string()))?;
            let virtual_path = normalize_virtual_path(raw_path)?;
            pos += plen;

            let offset = u64::from_le_bytes(toc[pos..pos + 8].try_into().unwrap());
            pos += 8;
            let size = u64::from_le_bytes(toc[pos..pos + 8].try_into().unwrap());
            pos += 8;
            let content_hash = u64::from_le_bytes(toc[pos..pos + 8].try_into().unwrap());
            pos += 8;
            let compression = toc[pos];
            pos += 1;

            let end = offset
                .checked_add(size)
                .ok_or_else(|| VfsError::CorruptHeader("entry offset+size overflow".to_string()))?;
            if offset < HEADER_SIZE || end > toc_offset {
                return Err(VfsError::CorruptHeader(format!(
                    "entry '{virtual_path}' range [{offset}..{end}) outside payload"
                )));
            }
            if compression != 0 {
                return Err(VfsError::CorruptHeader(format!(
                    "unsupported compression tag {compression} for '{virtual_path}'"
                )));
            }
            entries.insert(
                virtual_path.clone(),
                PakEntry {
                    virtual_path,
                    offset,
                    size,
                    content_hash,
                    compression,
                },
            );
        }

        Ok(Self {
            path: path.to_path_buf(),
            file_len,
            entries,
        })
    }

    pub fn entries(&self) -> Vec<&PakEntry> {
        self.entries.values().collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn file_len(&self) -> u64 {
        self.file_len
    }

    pub fn contains(&self, virtual_path: &str) -> bool {
        normalize_virtual_path(virtual_path)
            .map(|p| self.entries.contains_key(&p))
            .unwrap_or(false)
    }

    pub fn read_bytes(&self, virtual_path: &str) -> Result<Vec<u8>, VfsError> {
        let norm = normalize_virtual_path(virtual_path)?;
        let entry = self
            .entries
            .get(&norm)
            .ok_or_else(|| VfsError::NotFound(norm.clone()))?;
        let mut f = File::open(&self.path).map_err(|e| VfsError::Io(e.to_string()))?;
        f.seek(SeekFrom::Start(entry.offset))
            .map_err(|e| VfsError::Io(e.to_string()))?;
        let mut buf = vec![0u8; entry.size as usize];
        f.read_exact(&mut buf)
            .map_err(|e| VfsError::Io(e.to_string()))?;
        let actual = fnv1a_64(&buf);
        if actual != entry.content_hash {
            return Err(VfsError::HashMismatch {
                path: norm,
                expected: entry.content_hash,
                actual,
            });
        }
        Ok(buf)
    }

    pub fn verify_all(&self) -> PakVerifyReport {
        let mut verified_bytes = 0u64;
        let mut corrupt_entries = Vec::new();
        for entry in self.entries.values() {
            match self.read_bytes(&entry.virtual_path) {
                Ok(data) => verified_bytes += data.len() as u64,
                Err(e) => corrupt_entries.push(format!("{}: {e}", entry.virtual_path)),
            }
        }
        PakVerifyReport {
            entry_count: self.entries.len(),
            verified_bytes,
            corrupt_entries,
        }
    }
}

/// Layered VFS: optional loose dev directory overrides mounted `.pak` archives (highest priority first).
#[derive(Debug, Default)]
pub struct LayeredAssetVfs {
    loose_root: Option<PathBuf>,
    paks: Vec<PakArchive>,
}

impl LayeredAssetVfs {
    pub fn new(loose_root: Option<PathBuf>) -> Self {
        Self {
            loose_root,
            paks: Vec::new(),
        }
    }

    pub fn mount_pak(&mut self, pak: PakArchive) {
        self.paks.push(pak);
    }

    pub fn contains(&self, virtual_path: &str) -> bool {
        let Ok(norm) = normalize_virtual_path(virtual_path) else {
            return false;
        };
        if let Some(ref root) = self.loose_root
            && root.join(&norm).is_file()
        {
            return true;
        }
        self.paks.iter().rev().any(|p| p.contains(&norm))
    }

    pub fn read_bytes(&self, virtual_path: &str) -> Result<Vec<u8>, VfsError> {
        let norm = normalize_virtual_path(virtual_path)?;
        if let Some(ref root) = self.loose_root {
            let candidate = root.join(&norm);
            if candidate.is_file() {
                return fs::read(&candidate).map_err(|e| VfsError::Io(e.to_string()));
            }
        }
        for pak in self.paks.iter().rev() {
            if pak.contains(&norm) {
                return pak.read_bytes(&norm);
            }
        }
        Err(VfsError::NotFound(norm))
    }
}

/// Generational typed asset handle (`index` + `generation`) preventing stale ABA dereferences.
pub struct AssetHandle<T> {
    pub index: u32,
    pub generation: u32,
    _marker: PhantomData<fn() -> T>,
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
impl<T> fmt::Debug for AssetHandle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AssetHandle")
            .field("index", &self.index)
            .field("generation", &self.generation)
            .finish()
    }
}

struct AssetSlot<T> {
    generation: u32,
    value: Option<T>,
    byte_size: usize,
    last_used_tick: u64,
    key: Option<String>,
}

/// Generational typed asset store with byte-budget LRU eviction.
pub struct AssetStore<T> {
    slots: Vec<AssetSlot<T>>,
    free_list: Vec<u32>,
    by_key: HashMap<String, AssetHandle<T>>,
    resident_bytes: usize,
    budget_bytes: usize,
    clock: u64,
}

impl<T> AssetStore<T> {
    pub fn with_budget(budget_bytes: usize) -> Self {
        Self {
            slots: Vec::new(),
            free_list: Vec::new(),
            by_key: HashMap::new(),
            resident_bytes: 0,
            budget_bytes: budget_bytes.max(1),
            clock: 0,
        }
    }

    pub fn insert(&mut self, key: impl Into<String>, value: T, byte_size: usize) -> AssetHandle<T> {
        let key = key.into();
        if let Some(&existing) = self.by_key.get(&key) {
            self.remove(existing);
        }
        self.clock += 1;
        let handle = if let Some(idx) = self.free_list.pop() {
            let slot = &mut self.slots[idx as usize];
            slot.value = Some(value);
            slot.byte_size = byte_size;
            slot.last_used_tick = self.clock;
            slot.key = Some(key.clone());
            AssetHandle {
                index: idx,
                generation: slot.generation,
                _marker: PhantomData,
            }
        } else {
            let idx = self.slots.len() as u32;
            self.slots.push(AssetSlot {
                generation: 1,
                value: Some(value),
                byte_size,
                last_used_tick: self.clock,
                key: Some(key.clone()),
            });
            AssetHandle {
                index: idx,
                generation: 1,
                _marker: PhantomData,
            }
        };
        self.resident_bytes = self.resident_bytes.saturating_add(byte_size);
        self.by_key.insert(key, handle);
        self.evict_to_budget(Some(handle));
        handle
    }

    pub fn get(&mut self, handle: AssetHandle<T>) -> Option<&T> {
        let slot = self.slots.get_mut(handle.index as usize)?;
        if slot.generation != handle.generation || slot.value.is_none() {
            return None;
        }
        self.clock += 1;
        slot.last_used_tick = self.clock;
        slot.value.as_ref()
    }

    pub fn remove(&mut self, handle: AssetHandle<T>) -> Option<T> {
        let slot = self.slots.get_mut(handle.index as usize)?;
        if slot.generation != handle.generation {
            return None;
        }
        let val = slot.value.take()?;
        self.resident_bytes = self.resident_bytes.saturating_sub(slot.byte_size);
        slot.byte_size = 0;
        if let Some(k) = slot.key.take() {
            self.by_key.remove(&k);
        }
        slot.generation = slot.generation.wrapping_add(1).max(1);
        self.free_list.push(handle.index);
        Some(val)
    }

    pub fn resident_bytes(&self) -> usize {
        self.resident_bytes
    }

    pub fn evict_to_budget(&mut self, protect: Option<AssetHandle<T>>) -> usize {
        let mut evicted = 0usize;
        while self.resident_bytes > self.budget_bytes {
            let victim = self
                .slots
                .iter()
                .enumerate()
                .filter_map(|(i, s)| {
                    s.value.as_ref()?;
                    let h = AssetHandle {
                        index: i as u32,
                        generation: s.generation,
                        _marker: PhantomData,
                    };
                    if protect == Some(h) {
                        None
                    } else {
                        Some((s.last_used_tick, h))
                    }
                })
                .min_by_key(|(tick, _)| *tick)
                .map(|(_, h)| h);
            let Some(h) = victim else {
                break;
            };
            self.remove(h);
            evicted += 1;
        }
        evicted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let d = std::env::temp_dir().join(format!("pak_vfs_{tag}_{}_{}", std::process::id(), nanos));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn pak_cook_open_read_and_verify_roundtrip() {
        let root = tmp_dir("roundtrip");
        let src = root.join("src");
        fs::create_dir_all(src.join("meshes")).unwrap();
        fs::create_dir_all(src.join("scenes")).unwrap();
        fs::write(src.join("meshes/cube.glb"), b"glTF_sample_payload_12345").unwrap();
        fs::write(src.join("scenes/main.ron"), b"(version: 1, entities: [])").unwrap();

        let pak_path = root.join("game.pak");
        let summary = cook_directory_to_pak(&src, &pak_path).expect("cook pak");
        assert_eq!(summary.entry_count, 2);
        assert!(summary.total_bytes > summary.payload_bytes);

        let archive = PakArchive::open(&pak_path).expect("open pak");
        assert_eq!(archive.len(), 2);
        assert_eq!(
            archive.read_bytes("meshes\\cube.glb").unwrap(),
            b"glTF_sample_payload_12345"
        );
        let report = archive.verify_all();
        assert_eq!(report.entry_count, 2);
        assert!(report.corrupt_entries.is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn pak_detects_single_byte_bit_flip_corruption() {
        let root = tmp_dir("corrupt");
        let src = root.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("shader.wgsl"), b"@fragment fn fs_main() {}").unwrap();

        let pak_path = root.join("corrupt.pak");
        cook_directory_to_pak(&src, &pak_path).unwrap();

        // Flip 1 bit inside payload right after the 24-byte header
        let mut raw = fs::read(&pak_path).unwrap();
        raw[HEADER_SIZE as usize] ^= 0x01;
        fs::write(&pak_path, &raw).unwrap();

        let archive = PakArchive::open(&pak_path).expect("header still valid");
        assert!(matches!(
            archive.read_bytes("shader.wgsl"),
            Err(VfsError::HashMismatch { .. })
        ));
        let report = archive.verify_all();
        assert_eq!(report.corrupt_entries.len(), 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn layered_vfs_loose_overrides_pak_and_blocks_traversal() {
        let root = tmp_dir("layered");
        let src = root.join("src");
        let loose = root.join("loose");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&loose).unwrap();
        fs::write(src.join("a.txt"), b"from_pak_a").unwrap();
        fs::write(src.join("b.txt"), b"from_pak_b").unwrap();
        fs::write(loose.join("a.txt"), b"from_loose_override").unwrap();

        let pak_path = root.join("base.pak");
        cook_directory_to_pak(&src, &pak_path).unwrap();

        let mut vfs = LayeredAssetVfs::new(Some(loose));
        vfs.mount_pak(PakArchive::open(&pak_path).unwrap());

        assert_eq!(vfs.read_bytes("a.txt").unwrap(), b"from_loose_override");
        assert_eq!(vfs.read_bytes("b.txt").unwrap(), b"from_pak_b");
        assert!(matches!(
            vfs.read_bytes("../secret.txt"),
            Err(VfsError::PathTraversal(_))
        ));
        assert!(matches!(
            vfs.read_bytes("C:/Windows/win.ini"),
            Err(VfsError::PathTraversal(_))
        ));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn asset_store_generational_safety_and_lru_eviction() {
        let mut store: AssetStore<Vec<u8>> = AssetStore::with_budget(100);
        let h1 = store.insert("tex_a", vec![1; 60], 60);
        let h2 = store.insert("tex_b", vec![2; 40], 40);
        assert_eq!(store.resident_bytes(), 100);
        // Touch h1 so h2 becomes LRU
        assert!(store.get(h1).is_some());
        // Insert h3 (50 B) -> must evict h2 (40 B) to stay <= 100 B? Wait: 60+50=110 > 100, so h2 evicted, then h1 evicted to fit budget!
        let h3 = store.insert("tex_c", vec![3; 30], 30);
        assert!(store.get(h2).is_none(), "LRU h2 should be evicted");
        assert!(store.get(h1).is_some(), "recently touched h1 should survive (60+30=90 <= 100)");
        assert!(store.get(h3).is_some());
        assert_eq!(store.resident_bytes(), 90);

        // Removing h1 bumps generation; reusing its slot must NOT validate stale h1
        assert!(store.remove(h1).is_some());
        let h4 = store.insert("tex_d", vec![4; 20], 20);
        assert_eq!(h4.index, h1.index);
        assert_ne!(h4.generation, h1.generation);
        assert!(store.get(h1).is_none(), "stale generational handle must fail");
        assert!(store.get(h4).is_some());
    }
}
