use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectTemplate {
    Empty3D,
    StarterDemo,
    PhysicsPlayground,
}

impl ProjectTemplate {
    pub fn id(self) -> &'static str {
        match self {
            Self::Empty3D => "empty_3d",
            Self::StarterDemo => "starter_demo",
            Self::PhysicsPlayground => "physics_playground",
        }
    }

    pub fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "starter_demo" | "starter" => Self::StarterDemo,
            "physics_playground" | "physics" => Self::PhysicsPlayground,
            _ => Self::Empty3D,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Empty3D => "Empty 3D",
            Self::StarterDemo => "Starter Demo",
            Self::PhysicsPlayground => "Physics Playground",
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Self::Empty3D => "0 DEMO CUBES",
            Self::StarterDemo => "LIT SCENE",
            Self::PhysicsPlayground => "RAPIER3D",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Empty3D => {
                "Clean lit sky, directional sun, and y=0 ground grid with zero demo cubes."
            }
            Self::StarterDemo => {
                "Lit 3D starter scene with Hero Cube, Orbit Orb, Directional Sun, and ground grid."
            }
            Self::PhysicsPlayground => {
                "Three dynamic rigid-body cubes over a lit floor ready for Play-in-Editor physics."
            }
        }
    }

    pub const ALL: [Self; 3] = [Self::Empty3D, Self::StarterDemo, Self::PhysicsPlayground];
}

#[derive(Debug, Clone)]
pub struct ProjectManifest {
    pub name: String,
    pub engine_version: String,
    pub template: ProjectTemplate,
    pub default_scene: String,
}

impl ProjectManifest {
    pub fn new(name: impl Into<String>, template: ProjectTemplate) -> Self {
        Self {
            name: name.into(),
            engine_version: "0.7.0".to_string(),
            template,
            default_scene: "scenes/main.ron".to_string(),
        }
    }

    pub fn to_ron_string(&self) -> String {
        let escaped_name = self.name.replace('"', "\\\"");
        let escaped_scene = self.default_scene.replace('"', "\\\"");
        format!(
            "(\n    name: \"{escaped_name}\",\n    engine_version: \"{}\",\n    template: \"{}\",\n    default_scene: \"{escaped_scene}\",\n)\n",
            self.engine_version,
            self.template.id()
        )
    }

    pub fn parse_ron(text: &str) -> Option<Self> {
        let extract = |key: &str| -> Option<String> {
            let needle = format!("{key}:");
            let idx = text.find(&needle)?;
            let after = text[idx + needle.len()..].trim_start();
            let after = after.strip_prefix('"')?;
            let end = after.find('"')?;
            Some(after[..end].to_string())
        };
        let name = extract("name")?;
        let engine_version = extract("engine_version").unwrap_or_else(|| "0.7.0".to_string());
        let template = extract("template")
            .map(|t| ProjectTemplate::from_id(&t))
            .unwrap_or(ProjectTemplate::Empty3D);
        let default_scene =
            extract("default_scene").unwrap_or_else(|| "scenes/main.ron".to_string());
        Some(Self {
            name,
            engine_version,
            template,
            default_scene,
        })
    }
}

#[derive(Debug, Clone)]
pub struct ActiveProject {
    pub name: String,
    pub root_dir: PathBuf,
    pub scene_path: PathBuf,
    pub template: ProjectTemplate,
}

impl ActiveProject {
    pub fn display_scene_rel(&self) -> String {
        self.scene_path
            .strip_prefix(&self.root_dir)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| self.scene_path.to_string_lossy().to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentProjectEntry {
    pub name: String,
    pub path: String,
    pub template_id: String,
    pub last_opened_unix: u64,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct RecentProjectsStore {
    pub entries: Vec<RecentProjectEntry>,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn recent_store_path() -> PathBuf {
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local_app_data)
            .join("09-rust-engine")
            .join("recent_projects.json")
    } else {
        std::env::temp_dir()
            .join("09-rust-engine")
            .join("recent_projects.json")
    }
}

pub fn default_projects_dir() -> String {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        // If running inside workspace target/release, default to workspace/projects
        if let Some(root) = dir.parent().and_then(|p| p.parent()).and_then(|p| p.parent())
            && root.join("Cargo.toml").exists()
        {
            return root.join("projects").to_string_lossy().to_string();
        }
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        return PathBuf::from(profile)
            .join("Documents")
            .join("09-rust-engine-projects")
            .to_string_lossy()
            .to_string();
    }
    "D:\\Projects\\09-rust-engine-projects".to_string()
}

impl RecentProjectsStore {
    pub fn load() -> Self {
        let path = recent_store_path();
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self) {
        let path = recent_store_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(&path, json);
        }
    }

    pub fn record(&mut self, project: &ActiveProject) {
        let path_str = project.root_dir.to_string_lossy().to_string();
        self.entries
            .retain(|e| !e.path.eq_ignore_ascii_case(&path_str));
        self.entries.insert(
            0,
            RecentProjectEntry {
                name: project.name.clone(),
                path: path_str,
                template_id: project.template.id().to_string(),
                last_opened_unix: unix_now(),
            },
        );
        self.entries.truncate(16);
        self.save();
    }

    pub fn remove(&mut self, path: &str) {
        self.entries.retain(|e| !e.path.eq_ignore_ascii_case(path));
        self.save();
    }
}

pub fn sanitize_project_name(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-' || *c == ' ')
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "MyRustProject".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn create_project_on_disk(
    parent_dir: &str,
    raw_name: &str,
    template: ProjectTemplate,
) -> Result<ActiveProject, String> {
    let name = sanitize_project_name(raw_name);
    let parent = PathBuf::from(parent_dir.trim());
    if parent_dir.trim().is_empty() {
        return Err("Project location cannot be empty.".to_string());
    }
    let root_dir = parent.join(&name);
    let scenes_dir = root_dir.join("scenes");
    let assets_dir = root_dir.join("assets");
    fs::create_dir_all(&scenes_dir)
        .map_err(|e| format!("Failed to create project directory: {e}"))?;
    fs::create_dir_all(&assets_dir)
        .map_err(|e| format!("Failed to create assets directory: {e}"))?;

    let manifest = ProjectManifest::new(name.clone(), template);
    let manifest_path = root_dir.join("project.ron");
    fs::write(&manifest_path, manifest.to_ron_string())
        .map_err(|e| format!("Failed to write project.ron: {e}"))?;

    let scene_path = root_dir.join(&manifest.default_scene);
    Ok(ActiveProject {
        name,
        root_dir,
        scene_path,
        template,
    })
}

pub fn open_existing_project(path: &Path) -> Result<ActiveProject, String> {
    if !path.exists() {
        return Err(format!("Project folder does not exist: {}", path.display()));
    }
    let root_dir = if path.is_file() {
        path.parent().unwrap_or(path).to_path_buf()
    } else {
        path.to_path_buf()
    };
    let manifest_path = root_dir.join("project.ron");
    if manifest_path.exists() {
        let raw = fs::read_to_string(&manifest_path)
            .map_err(|e| format!("Failed to read project.ron: {e}"))?;
        if let Some(m) = ProjectManifest::parse_ron(&raw) {
            let scene_path = root_dir.join(&m.default_scene);
            return Ok(ActiveProject {
                name: m.name,
                root_dir,
                scene_path,
                template: m.template,
            });
        }
    }
    let fallback_name = root_dir
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "UntitledProject".to_string());
    let scene_path = root_dir.join("scenes").join("main.ron");
    Ok(ActiveProject {
        name: fallback_name,
        root_dir,
        scene_path,
        template: ProjectTemplate::Empty3D,
    })
}

/// Opens a native Windows folder picker dialog without requiring extra crates.
pub fn pick_folder_native(initial_dir: &str) -> Option<String> {
    let escaped = initial_dir.replace('\'', "''");
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms; \
         $dlg = New-Object System.Windows.Forms.FolderBrowserDialog; \
         $dlg.Description = 'Select Project Folder'; \
         $dlg.UseDescriptionForTitle = $true; \
         if (Test-Path '{escaped}') {{ $dlg.SelectedPath = '{escaped}' }}; \
         if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{ \
             [Console]::Out.Write($dlg.SelectedPath) \
         }}"
    );
    let mut cmd = std::process::Command::new("powershell");
    cmd.args(["-NoProfile", "-STA", "-Command", &script]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let picked = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if picked.is_empty() {
        None
    } else {
        Some(picked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_manifest_ron_roundtrip() {
        let m = ProjectManifest::new("TestArena", ProjectTemplate::Empty3D);
        let ron = m.to_ron_string();
        let parsed = ProjectManifest::parse_ron(&ron).expect("parse ron");
        assert_eq!(parsed.name, "TestArena");
        assert_eq!(parsed.template, ProjectTemplate::Empty3D);
        assert_eq!(parsed.default_scene, "scenes/main.ron");
    }

    #[test]
    fn create_and_reopen_project_on_disk() {
        let tmp = std::env::temp_dir().join("rust_engine_proj_test_07");
        let _ = fs::remove_dir_all(&tmp);
        let proj = create_project_on_disk(
            tmp.to_str().unwrap(),
            "Arena01",
            ProjectTemplate::StarterDemo,
        )
        .expect("create project");
        assert!(proj.root_dir.join("project.ron").exists());
        let reopened = open_existing_project(&proj.root_dir).expect("reopen");
        assert_eq!(reopened.name, "Arena01");
        assert_eq!(reopened.template, ProjectTemplate::StarterDemo);
        let _ = fs::remove_dir_all(&tmp);
    }
}
