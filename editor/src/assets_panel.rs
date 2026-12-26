//! Zero-dependency project asset browser scanner for `editor_gpui`.
//! Discovers `.glb`, `.gltf`, `.ktx2`, `.hdr`, and `.ron` assets under `assets/` and `scenes/`.

use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AssetKind {
    SceneRon,
    Prefab,
    Glb,
    Ktx2,
    HdrEnv,
}

impl AssetKind {
    pub fn badge(self) -> &'static str {
        match self {
            Self::SceneRon => "RON",
            Self::Prefab => "PFB",
            Self::Glb => "GLB",
            Self::Ktx2 => "KTX2",
            Self::HdrEnv => "HDR",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssetEntry {
    pub name: String,
    pub rel_path: String,
    pub kind: AssetKind,
    pub size_bytes: u64,
}

fn classify_extension(path: &Path) -> Option<AssetKind> {
    let fname = path.file_name()?.to_str()?.to_ascii_lowercase();
    if fname.ends_with(".prefab.ron") {
        return Some(AssetKind::Prefab);
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "ron" => Some(AssetKind::SceneRon),
        "glb" | "gltf" => Some(AssetKind::Glb),
        "ktx2" => Some(AssetKind::Ktx2),
        "hdr" => Some(AssetKind::HdrEnv),
        _ => None,
    }
}

fn scan_dir_recursive(root: &Path, dir: &Path, depth: usize, out: &mut Vec<AssetEntry>) {
    if depth > 4 {
        return;
    }
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.is_dir() {
            scan_dir_recursive(root, &path, depth + 1, out);
        } else if let Some(kind) = classify_extension(&path) {
            let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
            let name = path
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let rel_path = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(AssetEntry {
                name,
                rel_path,
                kind,
                size_bytes,
            });
        }
    }
}

pub fn scan_project_assets(root: &Path) -> Vec<AssetEntry> {
    let mut out = Vec::new();
    for sub in ["assets", "scenes"] {
        let dir = root.join(sub);
        if dir.is_dir() {
            scan_dir_recursive(root, &dir, 0, &mut out);
        }
    }
    out.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.rel_path.cmp(&b.rel_path)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn scans_glb_ktx2_and_ron_and_ignores_unrelated_files() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "rust_engine_assets_panel_test_{}_{}",
            std::process::id(),
            nonce
        ));
        fs::create_dir_all(root.join("assets/meshes")).unwrap();
        fs::create_dir_all(root.join("assets/textures")).unwrap();
        fs::create_dir_all(root.join("assets/env")).unwrap();
        fs::create_dir_all(root.join("scenes")).unwrap();

        fs::write(root.join("assets/meshes/hero.glb"), b"glTF").unwrap();
        fs::write(root.join("assets/textures/albedo.ktx2"), b"KTX2").unwrap();
        fs::write(root.join("assets/env/studio.hdr"), b"#?RADIANCE").unwrap();
        fs::write(root.join("scenes/demo.ron"), b"(version: 1)").unwrap();
        fs::write(root.join("assets/notes.txt"), b"ignore me").unwrap();

        let entries = scan_project_assets(&root);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].kind, AssetKind::SceneRon);
        assert_eq!(entries[0].rel_path, "scenes/demo.ron");
        assert_eq!(entries[3].kind, AssetKind::HdrEnv);
        assert_eq!(entries[3].kind.badge(), "HDR");
        assert_eq!(entries[1].kind, AssetKind::Glb);
        assert_eq!(entries[1].rel_path, "assets/meshes/hero.glb");
        assert_eq!(entries[2].kind, AssetKind::Ktx2);
        assert_eq!(entries[2].rel_path, "assets/textures/albedo.ktx2");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn empty_or_missing_root_returns_empty_list() {
        let missing = std::env::temp_dir().join("rust_engine_nonexistent_assets_dir_xyz");
        assert!(scan_project_assets(&missing).is_empty());
    }
}
