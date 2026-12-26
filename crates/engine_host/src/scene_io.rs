//! Scene `.ron` serialization & deserialization for `engine_host`.
//! Uses `engine_sdk::ron` + workspace `serde` (zero extra external dependencies).

use std::fs;
use std::path::Path;

use engine_sdk::ron;
use serde::{Deserialize, Serialize};

pub const SCENE_FILE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransformRecord {
    pub translation: [f32; 3],
    pub rotation_deg: [f32; 3],
    pub scale: [f32; 3],
    pub visible: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RigidBodyRecord {
    pub velocity: [f32; 3],
    pub gravity: f32,
    pub restitution: f32,
    pub floor_y: f32,
    pub radius: f32,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioEmitterRecord {
    pub clip: String,
    pub gain: f32,
    pub max_distance: f32,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaterialPbrRecord {
    pub base_color: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PointLightRecord {
    pub color: [f32; 3],
    pub intensity: f32,
    pub range: f32,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColliderRecord {
    pub shape: String,
    pub half_extents: [f32; 3],
    pub collision_layer: u32,
    pub collision_mask: u32,
    pub is_sensor: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneEntityRecord {
    pub name: String,
    pub kind: String,
    pub transform: Option<TransformRecord>,
    pub rigid_body: Option<RigidBodyRecord>,
    pub audio_emitter: Option<AudioEmitterRecord>,
    #[serde(default)]
    pub material: Option<MaterialPbrRecord>,
    #[serde(default)]
    pub mesh_asset: Option<String>,
    #[serde(default)]
    pub point_light: Option<PointLightRecord>,
    #[serde(default)]
    pub parent_name: Option<String>,
    #[serde(default)]
    pub collider: Option<ColliderRecord>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneFile {
    pub version: u32,
    pub entities: Vec<SceneEntityRecord>,
}

pub const PREFAB_FILE_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrefabFile {
    pub version: u32,
    pub root_name: String,
    pub entities: Vec<SceneEntityRecord>,
}

fn validate_vec3(v: [f32; 3], label: &str) -> Result<(), String> {
    if !v.iter().all(|c| c.is_finite()) {
        return Err(format!("non-finite float in {label}"));
    }
    Ok(())
}

fn validate_scene(scene: &SceneFile) -> Result<(), String> {
    if scene.version != SCENE_FILE_VERSION {
        return Err(format!(
            "unsupported scene version: {} (expected {})",
            scene.version, SCENE_FILE_VERSION
        ));
    }
    for ent in &scene.entities {
        if let Some(ref tf) = ent.transform {
            validate_vec3(tf.translation, "transform.translation")?;
            validate_vec3(tf.rotation_deg, "transform.rotation_deg")?;
            validate_vec3(tf.scale, "transform.scale")?;
        }
        if let Some(ref rb) = ent.rigid_body {
            validate_vec3(rb.velocity, "rigid_body.velocity")?;
            if !rb.gravity.is_finite()
                || !rb.restitution.is_finite()
                || !rb.floor_y.is_finite()
                || !rb.radius.is_finite()
            {
                return Err("non-finite float in rigid_body".to_string());
            }
        }
        if let Some(ref ae) = ent.audio_emitter {
            if !ae.gain.is_finite() || !ae.max_distance.is_finite() {
                return Err("non-finite float in audio_emitter".to_string());
            }
        }
        if let Some(ref mat) = ent.material {
            validate_vec3(mat.base_color, "material.base_color")?;
            if !mat.metallic.is_finite() || !mat.roughness.is_finite() {
                return Err("non-finite float in material".to_string());
            }
        }
        if let Some(ref pl) = ent.point_light {
            validate_vec3(pl.color, "point_light.color")?;
            if !pl.intensity.is_finite() || !pl.range.is_finite() {
                return Err("non-finite float in point_light".to_string());
            }
        }
        if let Some(ref col) = ent.collider {
            validate_vec3(col.half_extents, "collider.half_extents")?;
        }
    }
    Ok(())
}

pub fn serialize_scene_ron(scene: &SceneFile) -> Result<String, String> {
    validate_scene(scene)?;
    ron::ser::to_string_pretty(scene, ron::ser::PrettyConfig::default())
        .map_err(|e| format!("failed to serialize scene RON: {e}"))
}

pub fn deserialize_scene_ron(text: &str) -> Result<SceneFile, String> {
    let scene: SceneFile =
        ron::from_str(text).map_err(|e| format!("failed to parse scene RON: {e}"))?;
    validate_scene(&scene)?;
    Ok(scene)
}

pub fn save_scene_file(path: &Path, scene: &SceneFile) -> Result<usize, String> {
    let text = serialize_scene_ron(scene)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create dir {}: {e}", parent.display()))?;
    }
    fs::write(path, text.as_bytes())
        .map_err(|e| format!("failed to write scene {}: {e}", path.display()))?;
    Ok(text.len())
}

pub fn load_scene_file(path: &Path) -> Result<SceneFile, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("failed to read scene {}: {e}", path.display()))?;
    deserialize_scene_ron(&text)
}

fn validate_prefab(prefab: &PrefabFile) -> Result<(), String> {
    if prefab.version != PREFAB_FILE_VERSION {
        return Err(format!(
            "unsupported prefab version: {} (expected {})",
            prefab.version, PREFAB_FILE_VERSION
        ));
    }
    if prefab.entities.is_empty() {
        return Err("prefab contains no entities".to_string());
    }
    let wrapper = SceneFile {
        version: SCENE_FILE_VERSION,
        entities: prefab.entities.clone(),
    };
    validate_scene(&wrapper)
}

pub fn save_prefab_file(path: &Path, prefab: &PrefabFile) -> Result<usize, String> {
    validate_prefab(prefab)?;
    let text = ron::ser::to_string_pretty(prefab, ron::ser::PrettyConfig::default())
        .map_err(|e| format!("failed to serialize prefab RON: {e}"))?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create dir {}: {e}", parent.display()))?;
    }
    fs::write(path, text.as_bytes())
        .map_err(|e| format!("failed to write prefab {}: {e}", path.display()))?;
    Ok(text.len())
}

pub fn load_prefab_file(path: &Path) -> Result<PrefabFile, String> {
    let text = fs::read_to_string(path)
        .map_err(|e| format!("failed to read prefab {}: {e}", path.display()))?;
    let prefab: PrefabFile =
        ron::from_str(&text).map_err(|e| format!("failed to parse prefab RON: {e}"))?;
    validate_prefab(&prefab)?;
    Ok(prefab)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn sample_scene() -> SceneFile {
        SceneFile {
            version: SCENE_FILE_VERSION,
            entities: vec![
                SceneEntityRecord {
                    name: "HeroCube_01".to_string(),
                    kind: "mesh".to_string(),
                    transform: Some(TransformRecord {
                        translation: [1.25, 0.5, -0.75],
                        rotation_deg: [0.0, 45.0, 0.0],
                        scale: [1.0, 1.0, 1.0],
                        visible: true,
                    }),
                    rigid_body: None,
                    audio_emitter: None,
                    material: Some(MaterialPbrRecord {
                        base_color: [0.25, 0.85, 0.45],
                        metallic: 0.4,
                        roughness: 0.25,
                    }),
                    mesh_asset: Some("builtin://cube_unit".to_string()),
                    point_light: None,
                    parent_name: None,
                    collider: Some(ColliderRecord {
                        shape: "box".to_string(),
                        half_extents: [0.5, 0.5, 0.5],
                        collision_layer: 0xFFFF_FFFF,
                        collision_mask: 0xFFFF_FFFF,
                        is_sensor: false,
                    }),
                },
                SceneEntityRecord {
                    name: "GltfOrb_01".to_string(),
                    kind: "orb".to_string(),
                    transform: Some(TransformRecord {
                        translation: [2.15, 0.95, -0.35],
                        rotation_deg: [0.0, 0.0, 0.0],
                        scale: [0.72, 0.72, 0.72],
                        visible: true,
                    }),
                    rigid_body: Some(RigidBodyRecord {
                        velocity: [0.0, -1.2, 0.0],
                        gravity: -9.81,
                        restitution: 0.85,
                        floor_y: -1.05,
                        radius: 0.72,
                        enabled: true,
                    }),
                    audio_emitter: Some(AudioEmitterRecord {
                        clip: "physics_bounce".to_string(),
                        gain: 0.85,
                        max_distance: 20.0,
                        active: true,
                    }),
                    material: Some(MaterialPbrRecord {
                        base_color: [0.88, 0.56, 0.24],
                        metallic: 0.55,
                        roughness: 0.26,
                    }),
                    mesh_asset: Some("assets/meshes/pbr_icosphere.glb".to_string()),
                    point_light: None,
                    parent_name: Some("HeroCube_01".to_string()),
                    collider: None,
                },
                SceneEntityRecord {
                    name: "PointLight_01".to_string(),
                    kind: "point_light".to_string(),
                    transform: Some(TransformRecord {
                        translation: [-1.5, 2.2, 1.5],
                        rotation_deg: [0.0, 0.0, 0.0],
                        scale: [1.0, 1.0, 1.0],
                        visible: true,
                    }),
                    rigid_body: None,
                    audio_emitter: None,
                    material: None,
                    mesh_asset: None,
                    point_light: Some(PointLightRecord {
                        color: [1.0, 0.75, 0.4],
                        intensity: 8.0,
                        range: 10.0,
                        enabled: true,
                    }),
                    parent_name: None,
                    collider: None,
                },
            ],
        }
    }

    #[test]
    fn roundtrip_scene_ron_and_file() {
        let scene = sample_scene();
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "rust_engine_scene_io_test_{}_{}.ron",
            std::process::id(),
            nonce
        ));

        let bytes = save_scene_file(&path, &scene).unwrap();
        assert!(bytes > 64);
        let loaded = load_scene_file(&path).unwrap();
        assert_eq!(loaded, scene);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn roundtrip_prefab_ron_and_file() {
        let scene = sample_scene();
        let prefab = PrefabFile {
            version: PREFAB_FILE_VERSION,
            root_name: "HeroCube_01".to_string(),
            entities: scene.entities[0..2].to_vec(),
        };
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "rust_engine_prefab_io_test_{}_{}.prefab.ron",
            std::process::id(),
            nonce
        ));
        let bytes = save_prefab_file(&path, &prefab).unwrap();
        assert!(bytes > 64);
        let loaded = load_prefab_file(&path).unwrap();
        assert_eq!(loaded, prefab);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn loads_v1_ron_without_material_or_mesh_asset_fields() {
        let legacy_ron = r#"(
            version: 1,
            entities: [
                (
                    name: "LegacyCube",
                    kind: "mesh",
                    transform: Some((
                        translation: (0.0, 0.0, 0.0),
                        rotation_deg: (0.0, 45.0, 0.0),
                        scale: (1.0, 1.0, 1.0),
                        visible: true,
                    )),
                    rigid_body: None,
                    audio_emitter: None,
                ),
            ],
        )"#;
        let loaded = deserialize_scene_ron(legacy_ron).unwrap();
        assert_eq!(loaded.entities.len(), 1);
        assert_eq!(loaded.entities[0].material, None);
        assert_eq!(loaded.entities[0].mesh_asset, None);
    }

    #[test]
    fn rejects_unsupported_scene_version() {
        let mut scene = sample_scene();
        scene.version = 99;
        assert!(serialize_scene_ron(&scene).is_err());

        let ron_text = serialize_scene_ron(&sample_scene())
            .unwrap()
            .replacen("version: 1", "version: 99", 1);
        assert!(deserialize_scene_ron(&ron_text).is_err());
    }

    #[test]
    fn rejects_non_finite_transform_values() {
        let mut scene = sample_scene();
        scene.entities[0].transform.as_mut().unwrap().translation[0] = f32::NAN;
        assert!(serialize_scene_ron(&scene).is_err());

        let mut scene_inf = sample_scene();
        scene_inf.entities[0].transform.as_mut().unwrap().scale[1] = f32::INFINITY;
        assert!(serialize_scene_ron(&scene_inf).is_err());
    }
}
