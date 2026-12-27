use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

const POLL_INTERVAL: Duration = Duration::from_millis(80);
const MAX_RETRIES: u8 = 3;
const BACKOFF_MS: [u64; 3] = [30, 60, 120];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WatchedAssetKind {
    Glb,
    Ktx2,
    Hdr,
    Wgsl,
    SceneOrPrefabRon,
}

impl WatchedAssetKind {
    pub fn from_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?.to_ascii_lowercase();
        if name.ends_with(".tmp") || name.ends_with(".bak") || name.ends_with('~') || name.starts_with('~') {
            return None;
        }
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "glb" => Some(Self::Glb),
            "ktx2" => Some(Self::Ktx2),
            "hdr" => Some(Self::Hdr),
            "wgsl" => Some(Self::Wgsl),
            "ron" => Some(Self::SceneOrPrefabRon),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Glb => "glb",
            Self::Ktx2 => "ktx2",
            Self::Hdr => "hdr",
            Self::Wgsl => "wgsl",
            Self::SceneOrPrefabRon => "ron",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetWatchEvent {
    pub relative_path: PathBuf,
    pub abs_path: PathBuf,
    pub kind: WatchedAssetKind,
    pub forced: bool,
    pub attempt: u8,
}

pub fn validate_relative_path(path: &Path) -> Result<PathBuf, String> {
    if path.as_os_str().is_empty() {
        return Err("relative path is empty".to_string());
    }
    if path.is_absolute() {
        return Err(format!("path must be relative: {}", path.display()));
    }
    if path.to_string_lossy().contains('\0') {
        return Err("path contains NUL byte".to_string());
    }
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir => return Err(format!("parent traversal rejected: {}", path.display())),
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!("root/prefix rejected: {}", path.display()));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(format!("path has no normal components: {}", path.display()));
    }
    Ok(clean)
}

pub fn resolve_ktx2_pair(changed_path: &Path) -> (PathBuf, PathBuf) {
    let stem = match changed_path.file_stem().and_then(|s| s.to_str()) {
        Some(s) => s,
        None => return (changed_path.to_path_buf(), changed_path.to_path_buf()),
    };
    let lower = stem.to_ascii_lowercase();
    let parent = changed_path.parent().unwrap_or_else(|| Path::new(""));

    const MR_SUFFIXES: [&str; 5] = ["_metallic_roughness", "_metallic-roughness", "_metallicroughness", "_mr", "_orm"];
    const ALBEDO_SUFFIXES: [&str; 4] = ["_basecolor", "_albedo", "_color", "_bc"];

    for suffix in MR_SUFFIXES {
        if let Some(base) = lower.strip_suffix(suffix).map(|b| &stem[..b.len()]) {
            let candidates = ["albedo", "basecolor", "color", "bc"];
            for tag in candidates {
                let cand = parent.join(format!("{base}_{tag}.ktx2"));
                if cand.is_file() {
                    return (cand, changed_path.to_path_buf());
                }
            }
            if !base.is_empty() && base != stem {
                return (parent.join(format!("{base}_albedo.ktx2")), changed_path.to_path_buf());
            }
            return (changed_path.to_path_buf(), changed_path.to_path_buf());
        }
    }

    for suffix in ALBEDO_SUFFIXES {
        if let Some(base) = lower.strip_suffix(suffix).map(|b| &stem[..b.len()]) {
            let candidates = ["mr", "metallicroughness", "metallic_roughness", "orm"];
            for tag in candidates {
                let cand = parent.join(format!("{base}_{tag}.ktx2"));
                if cand.is_file() {
                    return (changed_path.to_path_buf(), cand);
                }
            }
            if !base.is_empty() && base != stem {
                return (changed_path.to_path_buf(), parent.join(format!("{base}_mr.ktx2")));
            }
            return (changed_path.to_path_buf(), changed_path.to_path_buf());
        }
    }

    (changed_path.to_path_buf(), changed_path.to_path_buf())
}

pub fn is_retryable_io_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    [
        "os error 32",
        "os error 33",
        "being used by another process",
        "sharing violation",
        "truncated",
        "empty",
        "unexpected eof",
        "permission denied",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

type Signature = (u64, Option<SystemTime>);
type RawEvent = (PathBuf, PathBuf, WatchedAssetKind, Instant);

struct PendingDebounce {
    event: AssetWatchEvent,
    due: Instant,
}

struct PendingRetry {
    event: AssetWatchEvent,
    due: Instant,
}

pub struct AssetWatcher {
    project_root: PathBuf,
    assets_dirs: Vec<PathBuf>,
    shaders_dir: Option<PathBuf>,
    debounce: Duration,
    enabled: bool,
    stop_flag: Option<Arc<AtomicBool>>,
    handle: Option<JoinHandle<()>>,
    watched_count: Arc<AtomicU64>,
    rx: Option<mpsc::Receiver<RawEvent>>,
    debounce_map: BTreeMap<PathBuf, PendingDebounce>,
    retries: BTreeMap<PathBuf, PendingRetry>,
    forced: BTreeMap<PathBuf, AssetWatchEvent>,
}

impl AssetWatcher {
    pub fn new(
        project_root: PathBuf,
        assets_dirs: Vec<PathBuf>,
        shaders_dir: Option<PathBuf>,
        debounce: Duration,
    ) -> Self {
        Self {
            project_root,
            assets_dirs,
            shaders_dir,
            debounce,
            enabled: false,
            stop_flag: None,
            handle: None,
            watched_count: Arc::new(AtomicU64::new(0)),
            rx: None,
            debounce_map: BTreeMap::new(),
            retries: BTreeMap::new(),
            forced: BTreeMap::new(),
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if enabled == self.enabled {
            return;
        }
        if enabled {
            self.debounce_map.clear();
            self.retries.clear();
            self.forced.clear();

            let roots = self.scan_roots();
            let baseline = scan_snapshot(&roots);
            self.watched_count.store(baseline.len() as u64, Ordering::Relaxed);

            let (tx, rx) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_thread = Arc::clone(&stop);
            let count_thread = Arc::clone(&self.watched_count);
            let project_root = self.project_root.clone();

            let handle = thread::spawn(move || {
                let mut known = baseline;
                while !stop_thread.load(Ordering::Relaxed) {
                    let current = scan_snapshot(&roots);
                    count_thread.store(current.len() as u64, Ordering::Relaxed);
                    for (abs, sig) in &current {
                        if known.get(abs) == Some(sig) {
                            continue;
                        }
                        let rel = abs
                            .strip_prefix(&project_root)
                            .map(Path::to_path_buf)
                            .unwrap_or_else(|_| abs.clone());
                        if let Some(kind) = WatchedAssetKind::from_path(&rel) {
                            if tx.send((rel, abs.clone(), kind, Instant::now())).is_err() {
                                return;
                            }
                        }
                    }
                    known = current;
                    thread::sleep(POLL_INTERVAL);
                }
            });

            self.rx = Some(rx);
            self.stop_flag = Some(stop);
            self.handle = Some(handle);
            self.enabled = true;
        } else {
            if let Some(stop) = self.stop_flag.take() {
                stop.store(true, Ordering::Relaxed);
            }
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
            self.rx = None;
            self.debounce_map.clear();
            self.retries.clear();
            self.forced.clear();
            self.enabled = false;
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn watched_count(&self) -> u64 {
        self.watched_count.load(Ordering::Relaxed)
    }

    pub fn enqueue_force_reload(&mut self, relative_path: &Path) -> Result<(), String> {
        let rel = validate_relative_path(relative_path)?;
        let kind = WatchedAssetKind::from_path(&rel)
            .ok_or_else(|| format!("unsupported asset extension: {}", rel.display()))?;
        let abs = self.project_root.join(&rel);
        if abs.exists() {
            let canon_abs = fs::canonicalize(&abs).map_err(|e| format!("canonicalize failed: {e}"))?;
            let canon_root = fs::canonicalize(&self.project_root)
                .map_err(|e| format!("canonicalize project root failed: {e}"))?;
            if !canon_abs.starts_with(&canon_root) {
                return Err(format!("path escapes project root: {}", rel.display()));
            }
        }
        let event = AssetWatchEvent {
            relative_path: rel.clone(),
            abs_path: abs,
            kind,
            forced: true,
            attempt: 0,
        };
        self.forced.insert(rel, event);
        Ok(())
    }

    pub fn schedule_retry(&mut self, event: AssetWatchEvent, error: &str) -> Result<Duration, String> {
        if event.attempt >= MAX_RETRIES {
            return Err(format!("max retries ({MAX_RETRIES}) exhausted"));
        }
        if !is_retryable_io_error(error) {
            return Err(format!("non-retryable io error: {error}"));
        }
        let delay = Duration::from_millis(BACKOFF_MS[event.attempt as usize]);
        let next = AssetWatchEvent {
            attempt: event.attempt + 1,
            ..event
        };
        self.retries.insert(
            next.relative_path.clone(),
            PendingRetry {
                event: next,
                due: Instant::now() + delay,
            },
        );
        Ok(delay)
    }

    pub fn poll_ready_events(&mut self, max_batch: usize) -> Vec<AssetWatchEvent> {
        let mut raw = Vec::new();
        if let Some(rx) = &self.rx {
            while let Ok(msg) = rx.try_recv() {
                raw.push(msg);
            }
        }
        for (rel, abs, kind, at) in raw {
            let event = AssetWatchEvent {
                relative_path: rel.clone(),
                abs_path: abs,
                kind,
                forced: false,
                attempt: 0,
            };
            self.debounce_map
                .entry(rel)
                .and_modify(|p| {
                    p.event = event.clone();
                    p.due = at + self.debounce;
                })
                .or_insert(PendingDebounce {
                    event,
                    due: at + self.debounce,
                });
        }

        let now = Instant::now();
        let due_debounce: Vec<PathBuf> = self
            .debounce_map
            .iter()
            .filter(|(_, p)| p.due <= now)
            .map(|(k, _)| k.clone())
            .collect();
        let due_retry: Vec<PathBuf> = self
            .retries
            .iter()
            .filter(|(_, p)| p.due <= now)
            .map(|(k, _)| k.clone())
            .collect();

        let mut merged: BTreeMap<PathBuf, AssetWatchEvent> = BTreeMap::new();
        for key in &due_debounce {
            if let Some(p) = self.debounce_map.get(key) {
                merged.insert(key.clone(), p.event.clone());
            }
        }
        for key in &due_retry {
            if let Some(p) = self.retries.get(key) {
                merged.insert(key.clone(), p.event.clone());
            }
        }
        for (key, ev) in &self.forced {
            merged.insert(key.clone(), ev.clone());
        }

        let mut out = Vec::new();
        for (key, event) in merged.into_iter().take(max_batch) {
            self.debounce_map.remove(&key);
            self.retries.remove(&key);
            self.forced.remove(&key);
            out.push(event);
        }
        out
    }

    fn scan_roots(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = self
            .assets_dirs
            .iter()
            .map(|d| if d.is_absolute() { d.clone() } else { self.project_root.join(d) })
            .collect();
        if let Some(sh) = &self.shaders_dir {
            roots.push(if sh.is_absolute() { sh.clone() } else { self.project_root.join(sh) });
        }
        roots
    }
}

impl Drop for AssetWatcher {
    fn drop(&mut self) {
        self.set_enabled(false);
    }
}

fn scan_snapshot(roots: &[PathBuf]) -> HashMap<PathBuf, Signature> {
    let mut map = HashMap::new();
    for root in roots {
        scan_dir(root, &mut map);
    }
    map
}

fn scan_dir(dir: &Path, map: &mut HashMap<PathBuf, Signature>) {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let ft = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if ft.is_dir() {
            scan_dir(&path, map);
        } else if ft.is_file() && WatchedAssetKind::from_path(&path).is_some() {
            if let Ok(meta) = entry.metadata() {
                map.insert(path, (meta.len(), meta.modified().ok()));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime as StdSystemTime;

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = StdSystemTime::now()
            .duration_since(StdSystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("asset_watcher_{tag}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    fn make_event(root: &Path, rel: &str, attempt: u8) -> AssetWatchEvent {
        AssetWatchEvent {
            relative_path: PathBuf::from(rel),
            abs_path: root.join(rel),
            kind: WatchedAssetKind::Glb,
            forced: false,
            attempt,
        }
    }

    #[test]
    fn classifies_supported_extensions_and_ignores_temp_files() {
        assert_eq!(WatchedAssetKind::from_path(Path::new("a/model.GLB")), Some(WatchedAssetKind::Glb));
        assert_eq!(WatchedAssetKind::from_path(Path::new("a/tex.KTX2")), Some(WatchedAssetKind::Ktx2));
        assert_eq!(WatchedAssetKind::from_path(Path::new("a/sky.Hdr")), Some(WatchedAssetKind::Hdr));
        assert_eq!(WatchedAssetKind::from_path(Path::new("shaders/light.wgsl")), Some(WatchedAssetKind::Wgsl));
        assert_eq!(WatchedAssetKind::from_path(Path::new("scenes/s.ron")), Some(WatchedAssetKind::SceneOrPrefabRon));
        assert_eq!(WatchedAssetKind::Glb.as_str(), "glb");
        assert_eq!(WatchedAssetKind::Ktx2.as_str(), "ktx2");
        assert_eq!(WatchedAssetKind::Hdr.as_str(), "hdr");
        assert_eq!(WatchedAssetKind::Wgsl.as_str(), "wgsl");
        assert_eq!(WatchedAssetKind::SceneOrPrefabRon.as_str(), "ron");

        assert_eq!(WatchedAssetKind::from_path(Path::new("a.glb.tmp")), None);
        assert_eq!(WatchedAssetKind::from_path(Path::new("a.glb.bak")), None);
        assert_eq!(WatchedAssetKind::from_path(Path::new("a.glb~")), None);
        assert_eq!(WatchedAssetKind::from_path(Path::new("a.txt")), None);
        assert_eq!(WatchedAssetKind::from_path(Path::new("noext")), None);
    }

    #[test]
    fn rejects_path_traversal_and_absolute_paths() {
        assert!(validate_relative_path(Path::new("")).is_err());
        assert!(validate_relative_path(Path::new("../secret.glb")).is_err());
        assert!(validate_relative_path(Path::new("assets/../../secret.glb")).is_err());
        assert!(validate_relative_path(Path::new("./")).is_err());
        assert!(validate_relative_path(Path::new("bad\0name.glb")).is_err());
        if cfg!(windows) {
            assert!(validate_relative_path(Path::new("C:\\temp\\a.glb")).is_err());
        } else {
            assert!(validate_relative_path(Path::new("/tmp/a.glb")).is_err());
        }
        assert!(validate_relative_path(Path::new("./assets//sub/../x.glb")).is_err());
        assert_eq!(
            validate_relative_path(Path::new("./assets/nested/./model.glb")).unwrap(),
            PathBuf::from("assets/nested/model.glb")
        );
    }

    #[test]
    fn pairs_ktx2_albedo_and_mr_siblings() {
        let root = temp_root("pair");
        let albedo = root.join("hero_albedo.ktx2");
        let mr = root.join("hero_mr.ktx2");
        fs::write(&albedo, b"albedo").unwrap();
        fs::write(&mr, b"mr").unwrap();

        assert_eq!(resolve_ktx2_pair(&mr), (albedo.clone(), mr.clone()));
        assert_eq!(resolve_ktx2_pair(&albedo), (albedo.clone(), mr.clone()));

        let basecolor = root.join("stone_basecolor.ktx2");
        let orm = root.join("stone_orm.ktx2");
        fs::write(&basecolor, b"bc").unwrap();
        fs::write(&orm, b"orm").unwrap();
        assert_eq!(resolve_ktx2_pair(&orm), (basecolor, orm));

        let missing = root.join("crate_color.ktx2");
        assert_eq!(
            resolve_ktx2_pair(&missing),
            (missing.clone(), root.join("crate_mr.ktx2"))
        );
        let plain = root.join("skybox.ktx2");
        assert_eq!(resolve_ktx2_pair(&plain), (plain.clone(), plain));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn retry_schedule_uses_30_60_120ms_then_exhausts() {
        let root = temp_root("retry");
        let mut watcher = AssetWatcher::new(root.clone(), vec![root.join("assets")], None, Duration::from_millis(120));

        for (attempt, expected_ms) in [(0u8, 30u64), (1, 60), (2, 120)] {
            let ev = make_event(&root, "assets/m.glb", attempt);
            let delay = watcher.schedule_retry(ev, "os error 32: being used by another process").unwrap();
            assert_eq!(delay, Duration::from_millis(expected_ms));
            let pending = watcher.retries.get(Path::new("assets/m.glb")).unwrap();
            assert_eq!(pending.event.attempt, attempt + 1);
            assert_eq!(pending.event.relative_path, PathBuf::from("assets/m.glb"));
        }

        assert!(watcher.schedule_retry(make_event(&root, "assets/m.glb", 3), "os error 32").is_err());
        assert!(watcher.schedule_retry(make_event(&root, "assets/m.glb", 0), "invalid data format").is_err());
        assert!(is_retryable_io_error("Unexpected EOF while reading"));
        assert!(is_retryable_io_error("Permission denied"));
        assert!(!is_retryable_io_error("corrupt magic header"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn force_reload_validates_and_bypasses_debounce() {
        let root = temp_root("force");
        let assets = root.join("assets");
        fs::create_dir_all(&assets).unwrap();
        let glb = assets.join("cube.glb");
        fs::write(&glb, b"glTF").unwrap();

        let mut watcher = AssetWatcher::new(root.clone(), vec![assets], None, Duration::from_millis(120));
        assert!(watcher.enqueue_force_reload(Path::new("../outside.glb")).is_err());
        assert!(watcher.enqueue_force_reload(Path::new("assets/readme.txt")).is_err());
        watcher.enqueue_force_reload(Path::new("./assets/cube.glb")).unwrap();

        let events = watcher.poll_ready_events(16);
        assert_eq!(events.len(), 1);
        assert!(events[0].forced);
        assert_eq!(events[0].relative_path, PathBuf::from("assets/cube.glb"));
        assert_eq!(events[0].kind, WatchedAssetKind::Glb);
        assert!(watcher.poll_ready_events(16).is_empty());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn live_watcher_detects_modified_asset_after_debounce_and_joins_on_drop() {
        let root = temp_root("live");
        let assets = root.join("assets");
        fs::create_dir_all(&assets).unwrap();
        let model = assets.join("hero.glb");
        fs::write(&model, b"glTF-v1").unwrap();

        let mut watcher = AssetWatcher::new(
            root.clone(),
            vec![assets.clone()],
            None,
            Duration::from_millis(120),
        );
        watcher.set_enabled(true);
        watcher.set_enabled(true);
        assert!(watcher.is_enabled());
        assert_eq!(watcher.watched_count(), 1);

        thread::sleep(Duration::from_millis(220));
        assert!(watcher.poll_ready_events(16).is_empty(), "baseline must not emit startup events");

        fs::write(&model, b"glTF-v2-with-larger-payload").unwrap();
        let start = Instant::now();
        let mut found = None;
        while start.elapsed() < Duration::from_secs(5) {
            let events = watcher.poll_ready_events(16);
            if let Some(ev) = events.into_iter().find(|e| e.relative_path.ends_with("hero.glb")) {
                found = Some(ev);
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        let ev = found.expect("expected modified asset event");
        assert_eq!(ev.relative_path, PathBuf::from("assets/hero.glb"));
        assert_eq!(ev.kind, WatchedAssetKind::Glb);
        assert!(!ev.forced);

        watcher.set_enabled(false);
        watcher.set_enabled(false);
        assert!(!watcher.is_enabled());
        drop(watcher);

        let _ = fs::remove_dir_all(&root);
    }
}
