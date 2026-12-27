use std::collections::{HashMap, HashSet, VecDeque};

use engine_ipc::{
    EntitySummary, FieldValueDto, ReflectedComponentDto, ReflectedFieldDto, SceneHierarchySnapshot,
};
use engine_render_sdk::{
    CameraState, DynamicRenderInstance, MAX_POINT_LIGHTS, PointLightData, SceneRenderParams,
};
use engine_sdk::bevy_reflect::serde::TypedReflectSerializer;
use engine_sdk::bevy_reflect::{PartialReflect, ReflectMut, ReflectRef, TypeRegistry};
use engine_sdk::glam::{EulerRot, Quat, Vec3};
use engine_sdk::{
    AudioEmitter3D, Collider3D, Entity, MaterialPbr, MeshRendererInfo, NameLabel, ParentEntity,
    PointLight3D, ReflectComponent, RigidBody3D, SkeletalAnimator, Transform3D, World,
    register_core_sdk_types, ron,
};

use crate::picking::{camera_ray_from_uv, intersect_ray_obb};
use crate::scene_io::{
    AudioEmitterRecord, ColliderRecord, MaterialPbrRecord, PREFAB_FILE_VERSION, PointLightRecord,
    PrefabFile, RigidBodyRecord, SCENE_FILE_VERSION, SceneEntityRecord, SceneFile, TransformRecord,
};

const MAX_LOG_LINES: usize = 64;

pub struct SceneBridge {
    pub core_registry: TypeRegistry,
    pub featured_entities: Vec<(Entity, &'static str)>,
    pub selected_entity: Entity,
    pub debug_overlay_enabled: bool,
    pub exposure: f32,
    pub bloom_intensity: f32,
    pub vignette_strength: f32,
    pub fog_density: f32,
    pub fxaa_enabled: bool,
    pub ibl_intensity: f32,
    pub hdr_env_loaded: bool,
    logs: VecDeque<String>,
    cached_snapshot: SceneHierarchySnapshot,
    pub dirty: bool,
    frames_since_refresh: u32,
}

impl SceneBridge {
    pub fn new(featured_entities: Vec<(Entity, &'static str)>, selected_entity: Entity) -> Self {
        let mut core_registry = TypeRegistry::default();
        register_core_sdk_types(&mut core_registry);

        Self {
            core_registry,
            featured_entities,
            selected_entity,
            debug_overlay_enabled: true,
            exposure: 1.0,
            bloom_intensity: 0.18,
            vignette_strength: 0.15,
            fog_density: 0.012,
            fxaa_enabled: true,
            ibl_intensity: 1.0,
            hdr_env_loaded: false,
            logs: VecDeque::with_capacity(MAX_LOG_LINES),
            cached_snapshot: SceneHierarchySnapshot::default(),
            dirty: true,
            frames_since_refresh: 0,
        }
    }

    pub fn set_post_process(
        &mut self,
        exposure: f32,
        bloom_intensity: f32,
        vignette_strength: f32,
        fog_density: f32,
    ) -> Result<(), String> {
        if !exposure.is_finite()
            || !bloom_intensity.is_finite()
            || !vignette_strength.is_finite()
            || !fog_density.is_finite()
        {
            return Err("non-finite post-process parameter rejected".to_string());
        }
        self.exposure = exposure.clamp(0.1, 4.0);
        self.bloom_intensity = bloom_intensity.clamp(0.0, 2.0);
        self.vignette_strength = vignette_strength.clamp(0.0, 1.0);
        self.fog_density = fog_density.clamp(0.0, 0.5);
        self.push_log(format!(
            "PostProcess exposure={:.2} bloom={:.2} vignette={:.2} fog={:.3}",
            self.exposure, self.bloom_intensity, self.vignette_strength, self.fog_density
        ));
        self.dirty = true;
        Ok(())
    }

    pub fn set_fxaa(&mut self, enabled: bool) {
        self.fxaa_enabled = enabled;
        self.push_log(format!("FXAA {}", if enabled { "ON" } else { "OFF" }));
        self.dirty = true;
    }

    pub fn set_ibl_intensity(&mut self, intensity: f32) -> Result<(), String> {
        if !intensity.is_finite() {
            return Err("non-finite ibl_intensity rejected".to_string());
        }
        self.ibl_intensity = intensity.clamp(0.0, 4.0);
        self.push_log(format!("IBL intensity={:.2}", self.ibl_intensity));
        self.dirty = true;
        Ok(())
    }

    pub fn add_component_by_kind(
        &mut self,
        world: &mut World,
        entity_bits: u64,
        kind: &str,
    ) -> Result<&'static str, String> {
        let Some(entity) = Entity::try_from_bits(entity_bits) else {
            return Err(format!("invalid entity_bits: {entity_bits}"));
        };
        if world.get_entity(entity).is_err() {
            return Err("entity not found".to_string());
        }
        let canonical = match kind.trim() {
            "MaterialPbr" => {
                if world.get::<MaterialPbr>(entity).is_none() {
                    world.entity_mut(entity).insert(MaterialPbr::default());
                }
                "MaterialPbr"
            }
            "PointLight3D" => {
                if world.get::<PointLight3D>(entity).is_none() {
                    world.entity_mut(entity).insert(PointLight3D::default());
                }
                "PointLight3D"
            }
            "RigidBody3D" => {
                if world.get::<RigidBody3D>(entity).is_none() {
                    world.entity_mut(entity).insert(RigidBody3D::default());
                }
                "RigidBody3D"
            }
            "AudioEmitter3D" => {
                if world.get::<AudioEmitter3D>(entity).is_none() {
                    world.entity_mut(entity).insert(AudioEmitter3D::default());
                }
                "AudioEmitter3D"
            }
            "ParentEntity" => {
                if world.get::<ParentEntity>(entity).is_none() {
                    world.entity_mut(entity).insert(ParentEntity::default());
                }
                "ParentEntity"
            }
            "SkeletalAnimator" => {
                if world.get::<SkeletalAnimator>(entity).is_none() {
                    world.entity_mut(entity).insert(SkeletalAnimator::default());
                }
                "SkeletalAnimator"
            }
            "Collider3D" => {
                if world.get::<Collider3D>(entity).is_none() {
                    world.entity_mut(entity).insert(Collider3D::default());
                }
                "Collider3D"
            }
            other => return Err(format!("unsupported component kind: {other}")),
        };
        self.push_log(format!("Added component {canonical}"));
        self.dirty = true;
        Ok(canonical)
    }

    pub fn remove_component_by_kind(
        &mut self,
        world: &mut World,
        entity_bits: u64,
        kind: &str,
    ) -> Result<&'static str, String> {
        let Some(entity) = Entity::try_from_bits(entity_bits) else {
            return Err(format!("invalid entity_bits: {entity_bits}"));
        };
        if world.get_entity(entity).is_err() {
            return Err("entity not found".to_string());
        }
        let canonical = match kind.trim() {
            "MaterialPbr" => {
                world.entity_mut(entity).remove::<MaterialPbr>();
                "MaterialPbr"
            }
            "PointLight3D" => {
                world.entity_mut(entity).remove::<PointLight3D>();
                "PointLight3D"
            }
            "RigidBody3D" => {
                world.entity_mut(entity).remove::<RigidBody3D>();
                "RigidBody3D"
            }
            "AudioEmitter3D" => {
                world.entity_mut(entity).remove::<AudioEmitter3D>();
                "AudioEmitter3D"
            }
            "ParentEntity" => {
                world.entity_mut(entity).remove::<ParentEntity>();
                "ParentEntity"
            }
            "SkeletalAnimator" => {
                world.entity_mut(entity).remove::<SkeletalAnimator>();
                "SkeletalAnimator"
            }
            "Collider3D" => {
                world.entity_mut(entity).remove::<Collider3D>();
                "Collider3D"
            }
            other => return Err(format!("unsupported removable component kind: {other}")),
        };
        self.push_log(format!("Removed component {canonical}"));
        self.dirty = true;
        Ok(canonical)
    }

    pub fn push_log(&mut self, msg: impl Into<String>) {
        let s: String = msg.into();
        let capped = if s.chars().count() > 512 {
            s.chars().take(512).collect()
        } else {
            s
        };
        if self.logs.len() >= MAX_LOG_LINES {
            self.logs.pop_front();
        }
        self.logs.push_back(capped);
        self.dirty = true;
    }

    pub fn snapshot(&self) -> &SceneHierarchySnapshot {
        &self.cached_snapshot
    }

    pub fn set_selected(&mut self, entity_bits: u64, world: &World) {
        let Some(entity) = Entity::try_from_bits(entity_bits) else {
            self.push_log(format!("Ignored invalid entity_bits: {entity_bits}"));
            return;
        };
        if world.get_entity(entity).is_ok() {
            self.selected_entity = entity;
            self.dirty = true;
        }
    }

    pub fn set_entity_visible(&mut self, world: &mut World, entity_bits: u64, visible: bool) {
        let Some(entity) = Entity::try_from_bits(entity_bits) else {
            self.push_log(format!("Ignored invalid entity_bits: {entity_bits}"));
            return;
        };
        if let Some(mut tf) = world.get_mut::<Transform3D>(entity) {
            tf.visible = visible;
            let label = world
                .get::<NameLabel>(entity)
                .map(|n| n.0.clone())
                .unwrap_or_else(|| format!("Entity_{}", entity.index_u32()));
            self.push_log(format!("Set {label}.visible = {visible}"));
            self.dirty = true;
        }
    }

    pub fn reset_hero_transform(&mut self, world: &mut World) {
        let target = self.selected_entity;
        let kind = self
            .featured_entities
            .iter()
            .find(|(e, _)| *e == target)
            .map(|(_, k)| *k);
        let default_tf = match kind {
            Some("camera") => Transform3D {
                translation: [0.0, 1.55, 4.6],
                rotation_deg: [-16.0, 0.0, 0.0],
                scale: [1.0, 1.0, 1.0],
                visible: true,
            },
            Some("light") => Transform3D {
                translation: [4.0, 8.0, 5.0],
                rotation_deg: [-45.0, 35.0, 0.0],
                scale: [1.0, 1.0, 1.0],
                visible: true,
            },
            Some("grid") => Transform3D {
                translation: [0.0, -1.05, 0.0],
                rotation_deg: [0.0, 0.0, 0.0],
                scale: [1.0, 1.0, 1.0],
                visible: true,
            },
            Some("audio") => Transform3D {
                translation: [-2.0, 0.5, 1.0],
                rotation_deg: [0.0, 0.0, 0.0],
                scale: [1.0, 1.0, 1.0],
                visible: true,
            },
            Some("orb") => Transform3D {
                translation: [2.15, 0.95, -0.35],
                rotation_deg: [0.0, 0.0, 0.0],
                scale: [0.72, 0.72, 0.72],
                visible: true,
            },
            _ => Transform3D::default(),
        };
        if let Some(mut rb) = world.get_mut::<RigidBody3D>(target) {
            rb.velocity = [0.0, 0.0, 0.0];
        }
        if let Some(mut tf) = world.get_mut::<Transform3D>(target) {
            *tf = default_tf;
            let label = world
                .get::<NameLabel>(target)
                .map(|n| n.0.clone())
                .unwrap_or_else(|| format!("Entity_{}", target.index_u32()));
            self.push_log(format!("Reset {label} Transform3D to default"));
            self.dirty = true;
        }
    }

    pub fn set_component_field(
        &mut self,
        world: &mut World,
        entity_bits: u64,
        type_path: &str,
        field_name: &str,
        mut value: FieldValueDto,
        logic_registry: Option<&TypeRegistry>,
    ) -> Result<(), String> {
        let entity = Entity::try_from_bits(entity_bits)
            .ok_or_else(|| format!("invalid entity_bits: {entity_bits}"))?;
        if field_name == "scale"
            && let FieldValueDto::Vec3(ref mut v) = value
        {
            if !v.iter().all(|c| c.is_finite()) {
                return Err("non-finite scale value rejected".to_string());
            }
            for c in v.iter_mut() {
                *c = (*c).max(0.05);
            }
        }
        if type_path.ends_with("MaterialPbr") {
            match (&mut value, field_name) {
                (FieldValueDto::Vec3(v), "base_color") => {
                    if !v.iter().all(|c| c.is_finite()) {
                        return Err("non-finite base_color rejected".to_string());
                    }
                    for c in v.iter_mut() {
                        *c = (*c).clamp(0.0, 1.0);
                    }
                }
                (FieldValueDto::F32(v), "metallic" | "roughness") => {
                    if !v.is_finite() {
                        return Err(format!("non-finite {field_name} rejected"));
                    }
                    *v = (*v).clamp(0.0, 1.0);
                }
                _ => {}
            }
        }
        if type_path.ends_with("PointLight3D") {
            match (&mut value, field_name) {
                (FieldValueDto::Vec3(v), "color") => {
                    if !v.iter().all(|c| c.is_finite()) {
                        return Err("non-finite color rejected".to_string());
                    }
                    for c in v.iter_mut() {
                        *c = (*c).clamp(0.0, 1.0);
                    }
                }
                (FieldValueDto::F32(v), "intensity") => {
                    if !v.is_finite() {
                        return Err("non-finite intensity rejected".to_string());
                    }
                    *v = (*v).clamp(0.0, 100.0);
                }
                (FieldValueDto::F32(v), "range") => {
                    if !v.is_finite() {
                        return Err("non-finite range rejected".to_string());
                    }
                    *v = (*v).clamp(0.1, 200.0);
                }
                _ => {}
            }
        }
        let Some(reflect_comp) = self
            .core_registry
            .get_with_type_path(type_path)
            .and_then(|r| r.data::<ReflectComponent>().cloned())
            .or_else(|| {
                logic_registry
                    .and_then(|reg| reg.get_with_type_path(type_path))
                    .and_then(|r| r.data::<ReflectComponent>().cloned())
            })
        else {
            return Err(format!("component type not found in registries: {type_path}"));
        };

        let Ok(mut entity_mut) = world.get_entity_mut(entity) else {
            return Err(format!("entity {entity_bits} does not exist"));
        };

        let Some(mut reflected) = reflect_comp.reflect_mut(&mut entity_mut) else {
            return Err(format!("entity {entity_bits} missing component {type_path}"));
        };

        let apply_res = match reflected.reflect_mut() {
            ReflectMut::Struct(s) => match s.field_mut(field_name) {
                Some(field) => apply_field_value(field, &value),
                None => Err(format!("unknown struct field '{field_name}' on {type_path}")),
            },
            ReflectMut::TupleStruct(ts) => {
                let idx = field_name
                    .parse::<usize>()
                    .map_err(|_| format!("invalid tuple field index '{field_name}'"))?;
                match ts.field_mut(idx) {
                    Some(field) => apply_field_value(field, &value),
                    None => Err(format!("tuple field index {idx} out of range on {type_path}")),
                }
            }
            _ => Err(format!("component {type_path} is not a struct/tuple-struct")),
        };

        apply_res?;
        self.push_log(format!("Set {type_path}.{field_name} = {}", summarize_dto(&value)));
        self.dirty = true;
        Ok(())
    }

    pub fn maybe_refresh(
        &mut self,
        world: &World,
        total_entities: usize,
        logic_registry: Option<&TypeRegistry>,
    ) {
        self.frames_since_refresh += 1;
        if !self.dirty && self.frames_since_refresh < 10 {
            return;
        }
        self.force_refresh(world, total_entities, logic_registry);
    }

    pub fn force_refresh(
        &mut self,
        world: &World,
        total_entities: usize,
        logic_registry: Option<&TypeRegistry>,
    ) {
        self.dirty = false;
        self.frames_since_refresh = 0;

        let featured_entities = self
            .featured_entities
            .iter()
            .map(|&(entity, kind)| {
                let name = world
                    .get::<NameLabel>(entity)
                    .map(|l| l.0.clone())
                    .unwrap_or_else(|| format!("SimEntity_{:04}", entity.index_u32()));
                let visible = world
                    .get::<Transform3D>(entity)
                    .map(|t| t.visible)
                    .unwrap_or(true);
                let parent_name = world
                    .get::<ParentEntity>(entity)
                    .map(|p| p.parent_name.trim().to_string())
                    .filter(|s| !s.is_empty());
                EntitySummary {
                    entity_bits: entity.to_bits(),
                    name,
                    kind: kind.to_string(),
                    visible,
                    parent_name,
                }
            })
            .collect();

        let mut selected_components = Vec::new();
        if let Ok(entity_ref) = world.get_entity(self.selected_entity) {
            collect_components_from_registry(
                entity_ref,
                &self.core_registry,
                false,
                &mut selected_components,
            );
            if let Some(dyn_reg) = logic_registry {
                collect_components_from_registry(
                    entity_ref,
                    dyn_reg,
                    true,
                    &mut selected_components,
                );
            }
        }

        selected_components.sort_by_key(|c| {
            let prio = match c.short_name.as_str() {
                "Transform3D" => 0,
                "MeshRendererInfo" => 1,
                "MaterialPbr" => 2,
                "PointLight3D" => 3,
                "ParentEntity" => 4,
                "RigidBody3D" => 5,
                "Collider3D" => 6,
                "NameLabel" => 7,
                "Health" => 7,
                "Position" => 8,
                "Velocity" => 9,
                _ => if c.is_dynamic_plugin { 10 } else { 11 },
            };
            (prio, c.short_name.clone())
        });

        self.cached_snapshot = SceneHierarchySnapshot {
            total_entities,
            featured_entities,
            selected_entity_bits: self.selected_entity.to_bits(),
            selected_components,
            recent_logs: self.logs.iter().cloned().collect(),
        };
    }

    pub fn scene_render_params(
        &self,
        world: &World,
        _paused: bool,
        _turntable_angle: f32,
        _extra_mesh_id: u32,
    ) -> SceneRenderParams {
        let mut params = SceneRenderParams::default();
        // All mesh/orb entities render uniformly through collect_dynamic_instances.
        params.hero_visible = false;
        params.extra_visible = false;

        if let Some(&(sun, _)) = self
            .featured_entities
            .iter()
            .find(|(_, kind)| *kind == "light")
            && let Some(tf) = world.get::<Transform3D>(sun)
        {
            let rot = Quat::from_euler(
                EulerRot::YXZ,
                tf.rotation_deg[1].to_radians(),
                tf.rotation_deg[0].to_radians(),
                tf.rotation_deg[2].to_radians(),
            );
            let fwd = rot * Vec3::NEG_Z;
            params.sun_direction_forward = fwd.to_array();
            params.sun_visible = tf.visible;
        }
        if let Some(&(grid, _)) = self
            .featured_entities
            .iter()
            .find(|(_, kind)| *kind == "grid")
            && let Some(tf) = world.get::<Transform3D>(grid)
        {
            params.grid_translation = tf.translation;
            params.grid_scale = tf.scale;
            params.grid_visible = tf.visible;
        }
        params.debug_overlay_enabled = self.debug_overlay_enabled;
        if self.selected_entity != Entity::PLACEHOLDER
            && let Some((w_pos, w_rot, w_scale, w_vis)) =
                self.resolve_world_trs(world, self.selected_entity)
        {
            let selected_kind = self
                .featured_entities
                .iter()
                .find(|(e, _)| *e == self.selected_entity)
                .map(|(_, k)| *k)
                .unwrap_or("mesh");
            params.gizmo_visible = w_vis && selected_kind != "grid";
            params.gizmo_origin = w_pos.to_array();
            params.selected_box_visible =
                w_vis && (selected_kind == "mesh" || selected_kind == "orb");
            params.selected_box_center = w_pos.to_array();
            params.selected_box_rotation_rad = [
                w_rot[0].to_radians(),
                w_rot[1].to_radians(),
                w_rot[2].to_radians(),
            ];
            params.selected_box_scale = w_scale.to_array();
        }
        params.exposure = self.exposure;
        params.bloom_intensity = self.bloom_intensity;
        params.vignette_strength = self.vignette_strength;
        params.fog_density = self.fog_density;
        params.fxaa_enabled = self.fxaa_enabled;
        params.ibl_intensity = self.ibl_intensity;
        params.env_hdr_active = self.hdr_env_loaded;
        params.turntable_offset_rad = 0.0;
        params
    }

    pub fn selected_world_position(&self, world: &World) -> Option<Vec3> {
        if self.selected_entity == Entity::PLACEHOLDER {
            return None;
        }
        self.resolve_world_trs(world, self.selected_entity)
            .map(|(p, _, _, _)| p)
    }

    pub fn load_template_scene(&mut self, world: &mut World, template: &str) {
        for (ent, _) in self.featured_entities.drain(..) {
            if world.get_entity(ent).is_ok() {
                let _ = world.despawn(ent);
            }
        }

        let cam = world
            .spawn((
                NameLabel("MainCamera".into()),
                Transform3D {
                    translation: [4.8, 3.4, 6.4],
                    rotation_deg: [-20.0, -36.8, 0.0],
                    scale: [1.0, 1.0, 1.0],
                    visible: true,
                },
            ))
            .id();
        let sun = world
            .spawn((
                NameLabel("DirectionalSun".into()),
                Transform3D {
                    translation: [4.0, 8.0, 5.0],
                    rotation_deg: [-42.0, 32.0, 0.0],
                    scale: [1.0, 1.0, 1.0],
                    visible: true,
                },
            ))
            .id();
        let grid = world
            .spawn((
                NameLabel("GroundGrid".into()),
                Transform3D {
                    translation: [0.0, 0.0, 0.0],
                    rotation_deg: [0.0, 0.0, 0.0],
                    scale: [1.0, 1.0, 1.0],
                    visible: true,
                },
            ))
            .id();
        self.featured_entities.push((cam, "camera"));
        self.featured_entities.push((sun, "light"));
        self.featured_entities.push((grid, "grid"));
        self.selected_entity = Entity::PLACEHOLDER;

        match template {
            "starter_demo" => {
                let cube = world
                    .spawn((
                        NameLabel("StarterCube_01".into()),
                        Transform3D {
                            translation: [0.0, 1.0, 0.0],
                            rotation_deg: [0.0, 0.0, 0.0],
                            scale: [1.0, 1.0, 1.0],
                            visible: true,
                        },
                        MeshRendererInfo::default(),
                        MaterialPbr {
                            base_color: [0.76, 0.79, 0.84],
                            metallic: 0.18,
                            roughness: 0.36,
                        },
                    ))
                    .id();
                let orb = world
                    .spawn((
                        NameLabel("StarterOrb_01".into()),
                        Transform3D {
                            translation: [2.4, 0.72, -0.4],
                            rotation_deg: [0.0, 0.0, 0.0],
                            scale: [0.72, 0.72, 0.72],
                            visible: true,
                        },
                        MeshRendererInfo {
                            mesh_asset: "assets/meshes/pbr_icosphere.glb".into(),
                            shader_path: "shaders/pbr_lit.wgsl".into(),
                            cast_shadows: true,
                        },
                        MaterialPbr {
                            base_color: [0.88, 0.56, 0.24],
                            metallic: 0.55,
                            roughness: 0.26,
                        },
                    ))
                    .id();
                let light = world
                    .spawn((
                        NameLabel("WarmPointLight".into()),
                        Transform3D {
                            translation: [-2.2, 2.4, 1.8],
                            rotation_deg: [0.0, 0.0, 0.0],
                            scale: [1.0, 1.0, 1.0],
                            visible: true,
                        },
                        PointLight3D {
                            color: [1.0, 0.86, 0.68],
                            intensity: 4.5,
                            range: 12.0,
                            enabled: true,
                        },
                    ))
                    .id();
                self.featured_entities.push((cube, "mesh"));
                self.featured_entities.push((orb, "orb"));
                self.featured_entities.push((light, "point_light"));
                self.selected_entity = cube;
            }
            "physics_playground" => {
                for idx in 0..3 {
                    let y = 1.0 + (idx as f32) * 2.15;
                    let cube = world
                        .spawn((
                            NameLabel(format!("PhysicsBox_{:02}", idx + 1)),
                            Transform3D {
                                translation: [(idx as f32) * 0.25 - 0.25, y, 0.0],
                                rotation_deg: [0.0, (idx as f32) * 15.0, 0.0],
                                scale: [0.9, 0.9, 0.9],
                                visible: true,
                            },
                            MeshRendererInfo::default(),
                            MaterialPbr {
                                base_color: [0.34 + (idx as f32) * 0.22, 0.64, 0.88 - (idx as f32) * 0.2],
                                metallic: 0.20,
                                roughness: 0.35,
                            },
                            RigidBody3D::default(),
                            Collider3D::default(),
                        ))
                        .id();
                    self.featured_entities.push((cube, "mesh"));
                    if idx == 0 {
                        self.selected_entity = cube;
                    }
                }
            }
            _ => {
                // "empty_3d": Clean lit sky + sun + ground grid (0 demo cubes)
            }
        }
        self.push_log(format!("Loaded template scene: {template}"));
        self.dirty = true;
    }

    pub fn featured_count(&self) -> usize {
        self.featured_entities.len()
    }

    pub fn selected_entity_name(&self, world: &World) -> String {
        world
            .get::<NameLabel>(self.selected_entity)
            .map(|n| n.0.clone())
            .unwrap_or_else(|| format!("Entity_{}", self.selected_entity.index_u32()))
    }

    pub fn find_featured_by_name(&self, world: &World, target_name: &str) -> Option<Entity> {
        self.featured_entities.iter().find_map(|&(e, _)| {
            let name = world
                .get::<NameLabel>(e)
                .map(|n| n.0.as_str())
                .unwrap_or("");
            if name == target_name { Some(e) } else { None }
        })
    }

    pub fn parented_entities_count(&self, world: &World) -> usize {
        self.featured_entities
            .iter()
            .filter(|&&(e, _)| {
                world
                    .get::<ParentEntity>(e)
                    .is_some_and(|p| !p.parent_name.trim().is_empty())
            })
            .count()
    }

    /// Composes parent -> child Transform3D chain up to depth 16 with cycle protection.
    pub fn resolve_world_trs(&self, world: &World, entity: Entity) -> Option<(Vec3, [f32; 3], Vec3, bool)> {
        let mut chain: Vec<Entity> = Vec::with_capacity(4);
        let mut cur = entity;
        for _ in 0..16 {
            if chain.contains(&cur) {
                break;
            }
            chain.push(cur);
            let Some(parent) = world.get::<ParentEntity>(cur) else {
                break;
            };
            let pname = parent.parent_name.trim();
            if pname.is_empty() {
                break;
            }
            let Some(next) = self.find_featured_by_name(world, pname) else {
                break;
            };
            cur = next;
        }
        chain.reverse();
        let mut world_pos = Vec3::ZERO;
        let mut world_rot = Quat::IDENTITY;
        let mut world_scale = Vec3::ONE;
        let mut world_vis = true;
        let mut has_any = false;
        for e in chain {
            let Some(tf) = world.get::<Transform3D>(e) else {
                continue;
            };
            let local_pos = Vec3::from_array(tf.translation);
            let local_rot = Quat::from_euler(
                EulerRot::YXZ,
                tf.rotation_deg[1].to_radians(),
                tf.rotation_deg[0].to_radians(),
                tf.rotation_deg[2].to_radians(),
            );
            let local_scale = Vec3::from_array(tf.scale);
            if !has_any {
                world_pos = local_pos;
                world_rot = local_rot;
                world_scale = local_scale;
                world_vis = tf.visible;
                has_any = true;
            } else {
                world_pos += world_rot * (local_pos * world_scale);
                world_rot = (world_rot * local_rot).normalize();
                world_scale *= local_scale;
                world_vis = world_vis && tf.visible;
            }
        }
        if !has_any {
            return None;
        }
        let (y, x, z) = world_rot.to_euler(EulerRot::YXZ);
        Some((world_pos, [x.to_degrees(), y.to_degrees(), z.to_degrees()], world_scale, world_vis))
    }

    pub fn set_parent_by_name(
        &mut self,
        world: &mut World,
        child: Entity,
        parent_name: String,
    ) -> Result<(), String> {
        let trimmed = parent_name.trim().to_string();
        if trimmed.is_empty() {
            world.entity_mut(child).remove::<ParentEntity>();
            self.push_log("Cleared parent relationship".to_string());
            self.dirty = true;
            return Ok(());
        }
        let Some(parent_ent) = self.find_featured_by_name(world, &trimmed) else {
            return Err(format!("parent entity '{trimmed}' not found"));
        };
        if parent_ent == child {
            return Err("cycle detected: entity cannot parent to itself".to_string());
        }
        let mut walker = parent_ent;
        for _ in 0..16 {
            let Some(p) = world.get::<ParentEntity>(walker) else {
                break;
            };
            let Some(next) = self.find_featured_by_name(world, p.parent_name.trim()) else {
                break;
            };
            if next == child {
                return Err(format!("cycle detected: '{trimmed}' is a descendant of child"));
            }
            walker = next;
        }
        world.entity_mut(child).insert(ParentEntity { parent_name: trimmed.clone() });
        self.push_log(format!("Parented entity to '{trimmed}'"));
        self.dirty = true;
        Ok(())
    }

    pub fn pick_entity_at_uv(
        &mut self,
        world: &World,
        cam: &CameraState,
        aspect: f32,
        uv: [f32; 2],
    ) -> Option<(Entity, String)> {
        let ray = camera_ray_from_uv(cam.position, cam.yaw, cam.pitch, aspect, uv);
        let mut best: Option<(Entity, f32)> = None;
        for &(entity, kind) in &self.featured_entities {
            if kind != "mesh" && kind != "orb" {
                continue;
            }
            let Some((w_pos, w_rot, w_scale, w_vis)) = self.resolve_world_trs(world, entity) else {
                continue;
            };
            if !w_vis {
                continue;
            }
            if let Some(t) = intersect_ray_obb(
                ray,
                w_pos.to_array(),
                w_rot,
                w_scale.to_array(),
                engine_render_sdk::glam::Vec3::ONE,
            ) && best.is_none_or(|(_, bt)| t < bt)
            {
                best = Some((entity, t));
            }
        }
        let (hit_entity, _) = best?;
        self.selected_entity = hit_entity;
        let name = world
            .get::<NameLabel>(hit_entity)
            .map(|n| n.0.clone())
            .unwrap_or_else(|| format!("Entity_{}", hit_entity.index_u32()));
        self.push_log(format!("Picked '{name}' at uv=({:.2}, {:.2})", uv[0], uv[1]));
        self.dirty = true;
        Some((hit_entity, name))
    }

    pub fn collect_dynamic_instances(
        &self,
        world: &World,
        default_glb_mesh_id: u32,
    ) -> Vec<DynamicRenderInstance> {
        const PALETTE: [[f32; 3]; 5] = [
            [0.32, 0.72, 0.96],
            [0.95, 0.62, 0.24],
            [0.38, 0.86, 0.54],
            [0.86, 0.42, 0.72],
            [0.84, 0.82, 0.36],
        ];
        let mut out = Vec::new();
        for (idx, &(entity, kind)) in self.featured_entities.iter().enumerate() {
            if kind != "mesh" && kind != "orb" {
                continue;
            }
            let Some((w_pos, w_rot, w_scale, w_vis)) = self.resolve_world_trs(world, entity) else {
                continue;
            };
            if !w_vis {
                continue;
            }
            let mesh_info = world.get::<MeshRendererInfo>(entity);
            let cast_shadows = mesh_info.map(|m| m.cast_shadows).unwrap_or(true);
            let mesh_id = resolve_dynamic_mesh_id(
                kind,
                mesh_info.map(|m| m.mesh_asset.as_str()),
                default_glb_mesh_id,
            );
            let (base_color, metallic, roughness) = if let Some(mat) = world.get::<MaterialPbr>(entity) {
                (mat.base_color, mat.metallic, mat.roughness)
            } else {
                (PALETTE[idx % PALETTE.len()], 0.25, 0.36)
            };
            out.push(DynamicRenderInstance {
                mesh_id,
                translation: w_pos.to_array(),
                rotation_rad: [
                    w_rot[0].to_radians(),
                    w_rot[1].to_radians(),
                    w_rot[2].to_radians(),
                ],
                scale: w_scale.to_array(),
                base_color,
                metallic,
                roughness,
                cast_shadows,
            });
        }
        out
    }

    pub fn collect_point_lights(&self, world: &World) -> Vec<PointLightData> {
        let mut out = Vec::new();
        for &(entity, _) in &self.featured_entities {
            if out.len() >= MAX_POINT_LIGHTS {
                break;
            }
            let Some(light) = world.get::<PointLight3D>(entity) else {
                continue;
            };
            if !light.enabled || light.intensity <= 0.0 {
                continue;
            }
            let Some((w_pos, _, _, w_vis)) = self.resolve_world_trs(world, entity) else {
                continue;
            };
            if !w_vis {
                continue;
            }
            out.push(PointLightData {
                position: w_pos.to_array(),
                range: light.range.clamp(0.1, 200.0),
                color: [
                    light.color[0].clamp(0.0, 1.0),
                    light.color[1].clamp(0.0, 1.0),
                    light.color[2].clamp(0.0, 1.0),
                ],
                intensity: light.intensity.clamp(0.0, 100.0),
            });
        }
        out
    }

    pub fn duplicate_scene_entity(
        &mut self,
        world: &mut World,
        entity_bits: u64,
    ) -> Result<Entity, String> {
        let entity = Entity::try_from_bits(entity_bits)
            .ok_or_else(|| format!("invalid entity_bits: {entity_bits}"))?;
        let src_kind = self
            .featured_entities
            .iter()
            .find(|(e, _)| *e == entity)
            .map(|(_, k)| *k)
            .unwrap_or("mesh");
        let base_name = world
            .get::<NameLabel>(entity)
            .map(|n| n.0.clone())
            .unwrap_or_else(|| format!("Entity_{}", entity.index_u32()));
        let new_name = format!("{base_name}_Copy");
        let mut tf = world
            .get::<Transform3D>(entity)
            .copied()
            .unwrap_or_default();
        let src_mesh = world.get::<MeshRendererInfo>(entity).cloned();
        let src_mat = world.get::<MaterialPbr>(entity).copied();
        let src_light = world.get::<PointLight3D>(entity).copied();
        tf.translation[0] += 0.85;
        let new_ent = self.spawn_scene_entity(
            world,
            new_name,
            src_kind.to_string(),
            tf.translation,
        )?;
        if let Some(mut dst_tf) = world.get_mut::<Transform3D>(new_ent) {
            dst_tf.rotation_deg = tf.rotation_deg;
            dst_tf.scale = tf.scale;
            dst_tf.visible = tf.visible;
        }
        if let Some(mesh) = src_mesh
            && let Some(mut dst_mesh) = world.get_mut::<MeshRendererInfo>(new_ent)
        {
            *dst_mesh = mesh;
        }
        if let Some(mat) = src_mat
            && let Some(mut dst_mat) = world.get_mut::<MaterialPbr>(new_ent)
        {
            *dst_mat = mat;
        }
        if let Some(light) = src_light {
            if let Some(mut dst_light) = world.get_mut::<PointLight3D>(new_ent) {
                *dst_light = light;
            } else {
                world.entity_mut(new_ent).insert(light);
            }
        }
        Ok(new_ent)
    }

    pub fn spawn_scene_entity(
        &mut self,
        world: &mut World,
        name: String,
        kind: String,
        translation: [f32; 3],
    ) -> Result<Entity, String> {
        const SPAWN_PALETTE: [[f32; 3]; 5] = [
            [0.32, 0.72, 0.96],
            [0.95, 0.62, 0.24],
            [0.38, 0.86, 0.54],
            [0.86, 0.42, 0.72],
            [0.84, 0.82, 0.36],
        ];
        if !translation.iter().all(|c| c.is_finite()) {
            return Err("non-finite translation rejected".to_string());
        }
        let kind_static: &'static str = match kind.as_str() {
            "point_light" => "point_light",
            "light" => "light",
            "camera" => "camera",
            "grid" => "grid",
            "orb" => "orb",
            _ => "mesh",
        };
        let entity = if kind_static == "point_light" {
            world
                .spawn((
                    NameLabel(name.clone()),
                    Transform3D {
                        translation,
                        rotation_deg: [0.0, 0.0, 0.0],
                        scale: [1.0, 1.0, 1.0],
                        visible: true,
                    },
                    PointLight3D::default(),
                ))
                .id()
        } else {
            let mesh_asset = if kind_static == "orb" {
                "assets/meshes/pbr_icosphere.glb".to_string()
            } else {
                "ProceduralCube".to_string()
            };
            let mat = if kind_static == "orb" {
                MaterialPbr {
                    base_color: [0.88, 0.56, 0.24],
                    metallic: 0.55,
                    roughness: 0.26,
                }
            } else {
                MaterialPbr {
                    base_color: SPAWN_PALETTE[self.featured_entities.len() % SPAWN_PALETTE.len()],
                    metallic: 0.25,
                    roughness: 0.36,
                }
            };
            world
                .spawn((
                    NameLabel(name.clone()),
                    Transform3D {
                        translation,
                        rotation_deg: [0.0, 0.0, 0.0],
                        scale: [1.0, 1.0, 1.0],
                        visible: true,
                    },
                    MeshRendererInfo {
                        mesh_asset,
                        shader_path: "crates/plugin_render/src/pbr_lit.wgsl".to_string(),
                        cast_shadows: true,
                    },
                    mat,
                ))
                .id()
        };
        self.featured_entities.push((entity, kind_static));
        self.selected_entity = entity;
        self.push_log(format!("Spawned entity '{name}' ({kind_static})"));
        self.dirty = true;
        Ok(entity)
    }

    pub fn despawn_scene_entity(
        &mut self,
        world: &mut World,
        entity_bits: u64,
    ) -> Result<String, String> {
        let entity = Entity::try_from_bits(entity_bits)
            .ok_or_else(|| format!("invalid entity_bits: {entity_bits}"))?;
        if self.featured_entities.len() <= 1 {
            return Err("cannot despawn the last remaining featured entity".to_string());
        }
        let pos = self
            .featured_entities
            .iter()
            .position(|(e, _)| *e == entity)
            .ok_or_else(|| format!("entity {entity_bits} is not a featured scene entity"))?;
        let name = world
            .get::<NameLabel>(entity)
            .map(|n| n.0.clone())
            .unwrap_or_else(|| format!("Entity_{}", entity.index_u32()));
        self.featured_entities.remove(pos);
        let _ = world.despawn(entity);
        if self.selected_entity == entity {
            self.selected_entity = self.featured_entities[0].0;
        }
        self.push_log(format!("Despawned entity '{name}'"));
        self.dirty = true;
        Ok(name)
    }

    pub fn capture_scene_file(&self, world: &World) -> SceneFile {
        let mut entities = Vec::with_capacity(self.featured_entities.len());
        for &(entity, kind) in &self.featured_entities {
            let name = world
                .get::<NameLabel>(entity)
                .map(|n| n.0.clone())
                .unwrap_or_else(|| format!("Entity_{}", entity.index_u32()));
            let transform = world.get::<Transform3D>(entity).map(|tf| TransformRecord {
                translation: tf.translation,
                rotation_deg: tf.rotation_deg,
                scale: tf.scale,
                visible: tf.visible,
            });
            let rigid_body = world.get::<RigidBody3D>(entity).map(|rb| RigidBodyRecord {
                velocity: rb.velocity,
                gravity: rb.gravity,
                restitution: rb.restitution,
                floor_y: rb.floor_y,
                radius: rb.radius,
                enabled: rb.enabled,
            });
            let audio_emitter = world.get::<AudioEmitter3D>(entity).map(|ae| AudioEmitterRecord {
                clip: ae.clip.clone(),
                gain: ae.gain,
                max_distance: ae.max_distance,
                active: ae.active,
            });
            let material = world.get::<MaterialPbr>(entity).map(|m| MaterialPbrRecord {
                base_color: m.base_color,
                metallic: m.metallic,
                roughness: m.roughness,
            });
            let mesh_asset = world
                .get::<MeshRendererInfo>(entity)
                .map(|m| m.mesh_asset.clone());
            let point_light = world.get::<PointLight3D>(entity).map(|pl| PointLightRecord {
                color: pl.color,
                intensity: pl.intensity,
                range: pl.range,
                enabled: pl.enabled,
            });
            let parent_name = world
                .get::<ParentEntity>(entity)
                .map(|p| p.parent_name.trim().to_string())
                .filter(|s| !s.is_empty());
            let collider = world.get::<Collider3D>(entity).map(|c| ColliderRecord {
                shape: c.shape.clone(),
                half_extents: c.half_extents,
                collision_layer: c.collision_layer,
                collision_mask: c.collision_mask,
                is_sensor: c.is_sensor,
            });
            entities.push(SceneEntityRecord {
                name,
                kind: kind.to_string(),
                transform,
                rigid_body,
                audio_emitter,
                material,
                mesh_asset,
                point_light,
                parent_name,
                collider,
            });
        }
        SceneFile {
            version: SCENE_FILE_VERSION,
            entities,
        }
    }

    pub fn apply_scene_file(&mut self, world: &mut World, scene: &SceneFile) -> usize {
        let mut applied = 0usize;
        for rec in &scene.entities {
            let existing = self.featured_entities.iter().find_map(|&(e, _)| {
                let name = world
                    .get::<NameLabel>(e)
                    .map(|n| n.0.clone())
                    .unwrap_or_else(|| format!("Entity_{}", e.index_u32()));
                if name == rec.name { Some(e) } else { None }
            });
            let target = if let Some(e) = existing {
                e
            } else {
                let trans = rec
                    .transform
                    .as_ref()
                    .map(|t| t.translation)
                    .unwrap_or([0.0, 0.0, 0.0]);
                match self.spawn_scene_entity(world, rec.name.clone(), rec.kind.clone(), trans) {
                    Ok(e) => e,
                    Err(_) => continue,
                }
            };
            if let Some(ref tr) = rec.transform
                && let Some(mut tf) = world.get_mut::<Transform3D>(target)
            {
                tf.translation = tr.translation;
                tf.rotation_deg = tr.rotation_deg;
                tf.scale = [tr.scale[0].max(0.05), tr.scale[1].max(0.05), tr.scale[2].max(0.05)];
                tf.visible = tr.visible;
            }
            if let Some(ref rbr) = rec.rigid_body
                && let Some(mut rb) = world.get_mut::<RigidBody3D>(target)
            {
                rb.velocity = rbr.velocity;
                rb.gravity = rbr.gravity;
                rb.restitution = rbr.restitution;
                rb.floor_y = rbr.floor_y;
                rb.radius = rbr.radius;
                rb.enabled = rbr.enabled;
            }
            if let Some(ref aer) = rec.audio_emitter
                && let Some(mut ae) = world.get_mut::<AudioEmitter3D>(target)
            {
                ae.clip = aer.clip.clone();
                ae.gain = aer.gain;
                ae.max_distance = aer.max_distance;
                ae.active = aer.active;
            }
            if let Some(ref mr) = rec.material {
                let mat = MaterialPbr {
                    base_color: [
                        mr.base_color[0].clamp(0.0, 1.0),
                        mr.base_color[1].clamp(0.0, 1.0),
                        mr.base_color[2].clamp(0.0, 1.0),
                    ],
                    metallic: mr.metallic.clamp(0.0, 1.0),
                    roughness: mr.roughness.clamp(0.0, 1.0),
                };
                if let Some(mut dst) = world.get_mut::<MaterialPbr>(target) {
                    *dst = mat;
                } else {
                    world.entity_mut(target).insert(mat);
                }
            }
            if let Some(ref asset) = rec.mesh_asset
                && let Some(mut mesh) = world.get_mut::<MeshRendererInfo>(target)
            {
                mesh.mesh_asset = asset.clone();
            }
            if let Some(ref plr) = rec.point_light {
                let pl = PointLight3D {
                    color: [
                        plr.color[0].clamp(0.0, 1.0),
                        plr.color[1].clamp(0.0, 1.0),
                        plr.color[2].clamp(0.0, 1.0),
                    ],
                    intensity: plr.intensity.clamp(0.0, 100.0),
                    range: plr.range.clamp(0.1, 200.0),
                    enabled: plr.enabled,
                };
                if let Some(mut dst) = world.get_mut::<PointLight3D>(target) {
                    *dst = pl;
                } else {
                    world.entity_mut(target).insert(pl);
                }
            }
            if let Some(ref cr) = rec.collider {
                let col = Collider3D {
                    shape: cr.shape.clone(),
                    half_extents: [
                        cr.half_extents[0].max(0.05),
                        cr.half_extents[1].max(0.05),
                        cr.half_extents[2].max(0.05),
                    ],
                    collision_layer: cr.collision_layer,
                    collision_mask: cr.collision_mask,
                    is_sensor: cr.is_sensor,
                };
                if let Some(mut dst) = world.get_mut::<Collider3D>(target) {
                    *dst = col;
                } else {
                    world.entity_mut(target).insert(col);
                }
            }
            if let Some(ref pname) = rec.parent_name
                && !pname.trim().is_empty()
            {
                world.entity_mut(target).insert(ParentEntity {
                    parent_name: pname.trim().to_string(),
                });
            } else {
                world.entity_mut(target).remove::<ParentEntity>();
            }
            applied += 1;
        }
        self.push_log(format!("Loaded scene ({applied} entities restored)"));
        self.dirty = true;
        applied
    }

    /// Restores exact pre-PIE scene state by despawning runtime-created entities and restoring saved ones.
    pub fn restore_scene_exact(&mut self, world: &mut World, scene: &SceneFile) -> usize {
        let expected_names: HashSet<&str> = scene.entities.iter().map(|e| e.name.as_str()).collect();
        let mut to_remove = Vec::new();
        for &(entity, _) in &self.featured_entities {
            let name = world
                .get::<NameLabel>(entity)
                .map(|n| n.0.clone())
                .unwrap_or_else(|| format!("Entity_{}", entity.index_u32()));
            if !expected_names.contains(name.as_str()) {
                to_remove.push(entity);
            }
        }
        for ent in to_remove {
            if self.featured_entities.len() <= 1 {
                break;
            }
            if let Some(pos) = self.featured_entities.iter().position(|(e, _)| *e == ent) {
                self.featured_entities.remove(pos);
                let _ = world.despawn(ent);
            }
        }
        if !self.featured_entities.iter().any(|(e, _)| *e == self.selected_entity)
            && let Some(&(first, _)) = self.featured_entities.first()
        {
            self.selected_entity = first;
        }
        self.apply_scene_file(world, scene)
    }

    /// Captures a root entity and all of its recursive children into a reusable PrefabFile.
    pub fn capture_prefab(&self, world: &World, root: Entity) -> Result<PrefabFile, String> {
        let root_name = world
            .get::<NameLabel>(root)
            .map(|n| n.0.clone())
            .ok_or_else(|| "selected entity has no NameLabel".to_string())?;
        let full_scene = self.capture_scene_file(world);
        let by_name: HashMap<String, SceneEntityRecord> = full_scene
            .entities
            .into_iter()
            .map(|rec| (rec.name.clone(), rec))
            .collect();
        let Some(mut root_rec) = by_name.get(&root_name).cloned() else {
            return Err(format!("root entity '{root_name}' not found in featured scene"));
        };
        root_rec.parent_name = None;

        let mut ordered = vec![root_rec];
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(root_name.clone());

        let mut queue: VecDeque<String> = VecDeque::new();
        queue.push_back(root_name.clone());
        while let Some(cur_parent) = queue.pop_front() {
            for &(ent, _) in &self.featured_entities {
                let Some(name) = world.get::<NameLabel>(ent).map(|n| n.0.as_str()) else {
                    continue;
                };
                if visited.contains(name) {
                    continue;
                }
                let matches_parent = world
                    .get::<ParentEntity>(ent)
                    .is_some_and(|p| p.parent_name.trim() == cur_parent);
                if matches_parent && let Some(rec) = by_name.get(name).cloned() {
                    visited.insert(rec.name.clone());
                    queue.push_back(rec.name.clone());
                    ordered.push(rec);
                }
            }
        }

        Ok(PrefabFile {
            version: PREFAB_FILE_VERSION,
            root_name,
            entities: ordered,
        })
    }

    /// Instantiates a PrefabFile at `offset`, assigning unique names and remapping child parent links.
    pub fn instantiate_prefab(
        &mut self,
        world: &mut World,
        prefab: &PrefabFile,
        offset: [f32; 3],
    ) -> Result<Vec<Entity>, String> {
        if !offset.iter().all(|c| c.is_finite()) {
            return Err("non-finite prefab offset rejected".to_string());
        }
        if prefab.entities.is_empty() {
            return Err("prefab contains no entities".to_string());
        }
        let mut used_names: HashSet<String> = self
            .featured_entities
            .iter()
            .filter_map(|&(e, _)| world.get::<NameLabel>(e).map(|n| n.0.clone()))
            .collect();

        let mut name_map: HashMap<String, String> = HashMap::new();
        for rec in &prefab.entities {
            let mut candidate = rec.name.clone();
            if used_names.contains(&candidate) {
                let mut suffix = 1u32;
                loop {
                    let try_name = format!("{}_Inst{suffix}", rec.name);
                    if !used_names.contains(&try_name) {
                        candidate = try_name;
                        break;
                    }
                    suffix += 1;
                }
            }
            used_names.insert(candidate.clone());
            name_map.insert(rec.name.clone(), candidate);
        }

        let mut spawned = Vec::with_capacity(prefab.entities.len());
        for (idx, rec) in prefab.entities.iter().enumerate() {
            let new_name = name_map
                .get(&rec.name)
                .cloned()
                .unwrap_or_else(|| rec.name.clone());
            let mut trans = rec
                .transform
                .as_ref()
                .map(|t| t.translation)
                .unwrap_or([0.0, 0.0, 0.0]);
            if idx == 0 || rec.parent_name.is_none() {
                trans[0] += offset[0];
                trans[1] += offset[1];
                trans[2] += offset[2];
            }
            let ent = self.spawn_scene_entity(world, new_name, rec.kind.clone(), trans)?;
            if let Some(ref tr) = rec.transform
                && let Some(mut tf) = world.get_mut::<Transform3D>(ent)
            {
                tf.translation = trans;
                tf.rotation_deg = tr.rotation_deg;
                tf.scale = [tr.scale[0].max(0.05), tr.scale[1].max(0.05), tr.scale[2].max(0.05)];
                tf.visible = tr.visible;
            }
            if let Some(ref rbr) = rec.rigid_body {
                world.entity_mut(ent).insert(RigidBody3D {
                    velocity: rbr.velocity,
                    gravity: rbr.gravity,
                    restitution: rbr.restitution,
                    floor_y: rbr.floor_y,
                    radius: rbr.radius,
                    enabled: rbr.enabled,
                });
            }
            if let Some(ref aer) = rec.audio_emitter {
                world.entity_mut(ent).insert(AudioEmitter3D {
                    clip: aer.clip.clone(),
                    gain: aer.gain,
                    max_distance: aer.max_distance,
                    active: aer.active,
                });
            }
            if let Some(ref mr) = rec.material {
                let mat = MaterialPbr {
                    base_color: [
                        mr.base_color[0].clamp(0.0, 1.0),
                        mr.base_color[1].clamp(0.0, 1.0),
                        mr.base_color[2].clamp(0.0, 1.0),
                    ],
                    metallic: mr.metallic.clamp(0.0, 1.0),
                    roughness: mr.roughness.clamp(0.0, 1.0),
                };
                world.entity_mut(ent).insert(mat);
            }
            if let Some(ref asset) = rec.mesh_asset
                && let Some(mut mesh) = world.get_mut::<MeshRendererInfo>(ent)
            {
                mesh.mesh_asset = asset.clone();
            }
            if let Some(ref plr) = rec.point_light {
                world.entity_mut(ent).insert(PointLight3D {
                    color: [
                        plr.color[0].clamp(0.0, 1.0),
                        plr.color[1].clamp(0.0, 1.0),
                        plr.color[2].clamp(0.0, 1.0),
                    ],
                    intensity: plr.intensity.clamp(0.0, 100.0),
                    range: plr.range.clamp(0.1, 200.0),
                    enabled: plr.enabled,
                });
            }
            if let Some(ref cr) = rec.collider {
                world.entity_mut(ent).insert(Collider3D {
                    shape: cr.shape.clone(),
                    half_extents: [
                        cr.half_extents[0].max(0.05),
                        cr.half_extents[1].max(0.05),
                        cr.half_extents[2].max(0.05),
                    ],
                    collision_layer: cr.collision_layer,
                    collision_mask: cr.collision_mask,
                    is_sensor: cr.is_sensor,
                });
            }
            if let Some(ref old_parent) = rec.parent_name {
                let mapped_parent = name_map
                    .get(old_parent.trim())
                    .cloned()
                    .unwrap_or_else(|| old_parent.trim().to_string());
                if !mapped_parent.is_empty() {
                    world.entity_mut(ent).insert(ParentEntity {
                        parent_name: mapped_parent,
                    });
                }
            }
            spawned.push(ent);
        }
        if let Some(&root_ent) = spawned.first() {
            self.selected_entity = root_ent;
        }
        self.push_log(format!(
            "Instantiated prefab '{}' ({} entities)",
            prefab.root_name,
            spawned.len()
        ));
        self.dirty = true;
        Ok(spawned)
    }
}

fn resolve_dynamic_mesh_id(
    kind: &str,
    mesh_asset: Option<&str>,
    default_glb_mesh_id: u32,
) -> u32 {
    if let Some(asset) = mesh_asset {
        if let Some(rest) = asset.strip_prefix("mesh:") {
            return rest.trim().parse::<u32>().unwrap_or(0);
        }
        let lower = asset.to_ascii_lowercase();
        if lower.ends_with(".glb")
            || lower.ends_with(".gltf")
            || lower.contains("icosphere")
            || lower.contains("gltforb")
        {
            return default_glb_mesh_id;
        }
    }
    if kind == "orb" {
        return default_glb_mesh_id;
    }
    0
}

fn collect_components_from_registry(
    entity_ref: engine_sdk::bevy_ecs::world::EntityRef<'_>,
    registry: &TypeRegistry,
    is_dynamic_plugin: bool,
    out: &mut Vec<ReflectedComponentDto>,
) {
    for reg in registry.iter() {
        let Some(reflect_comp) = reg.data::<ReflectComponent>() else {
            continue;
        };
        let Some(reflected) = reflect_comp.reflect(entity_ref) else {
            continue;
        };

        let type_path = reg.type_info().type_path().to_string();
        let short_name = reg.type_info().type_path_table().short_path().to_string();
        let mut fields = Vec::new();

        match reflected.reflect_ref() {
            ReflectRef::Struct(s) => {
                for idx in 0..s.field_len() {
                    if let (Some(name), Some(val)) = (s.name_at(idx), s.field_at(idx)) {
                        let value = reflect_field_value(val, registry);
                        let read_only = matches!(value, FieldValueDto::Ron(_));
                        fields.push(ReflectedFieldDto {
                            name: name.to_string(),
                            value,
                            read_only,
                        });
                    }
                }
            }
            ReflectRef::TupleStruct(ts) => {
                for idx in 0..ts.field_len() {
                    if let Some(val) = ts.field(idx) {
                        let value = reflect_field_value(val, registry);
                        let read_only = matches!(value, FieldValueDto::Ron(_));
                        fields.push(ReflectedFieldDto {
                            name: idx.to_string(),
                            value,
                            read_only,
                        });
                    }
                }
            }
            _ => {
                let ron = ron::to_string(&TypedReflectSerializer::new(
                    reflected.as_partial_reflect(),
                    registry,
                ))
                .unwrap_or_else(|_| "<unserializable>".to_string());
                fields.push(ReflectedFieldDto {
                    name: "value".to_string(),
                    value: FieldValueDto::Ron(ron),
                    read_only: true,
                });
            }
        }

        out.push(ReflectedComponentDto {
            type_path,
            short_name,
            is_dynamic_plugin,
            fields,
        });
    }
}

fn reflect_field_value(val: &dyn PartialReflect, registry: &TypeRegistry) -> FieldValueDto {
    if let Some(r) = val.try_as_reflect() {
        if let Some(v) = r.downcast_ref::<bool>() {
            return FieldValueDto::Bool(*v);
        }
        if let Some(v) = r.downcast_ref::<f32>() {
            return FieldValueDto::F32(*v);
        }
        if let Some(v) = r.downcast_ref::<i32>() {
            return FieldValueDto::I64(*v as i64);
        }
        if let Some(v) = r.downcast_ref::<i64>() {
            return FieldValueDto::I64(*v);
        }
        if let Some(v) = r.downcast_ref::<u32>() {
            return FieldValueDto::U64(*v as u64);
        }
        if let Some(v) = r.downcast_ref::<u64>() {
            return FieldValueDto::U64(*v);
        }
        if let Some(v) = r.downcast_ref::<[f32; 3]>() {
            return FieldValueDto::Vec3(*v);
        }
        if let Some(v) = r.downcast_ref::<String>() {
            return FieldValueDto::Text(v.clone());
        }
    }
    let ron = ron::to_string(&TypedReflectSerializer::new(val, registry))
        .unwrap_or_else(|_| "<ron-error>".to_string());
    FieldValueDto::Ron(ron)
}

fn apply_field_value(field: &mut dyn PartialReflect, value: &FieldValueDto) -> Result<(), String> {
    let Some(r) = field.try_as_reflect_mut() else {
        return Err("field does not support full Reflect mutation".to_string());
    };
    match value {
        FieldValueDto::Bool(v) => {
            if let Some(dst) = r.downcast_mut::<bool>() {
                *dst = *v;
                Ok(())
            } else {
                Err("type mismatch: expected bool".to_string())
            }
        }
        FieldValueDto::F32(v) => {
            if let Some(dst) = r.downcast_mut::<f32>() {
                *dst = *v;
                Ok(())
            } else {
                Err("type mismatch: expected f32".to_string())
            }
        }
        FieldValueDto::I64(v) => {
            if let Some(dst) = r.downcast_mut::<i64>() {
                *dst = *v;
                Ok(())
            } else if let Some(dst) = r.downcast_mut::<i32>() {
                *dst = *v as i32;
                Ok(())
            } else {
                Err("type mismatch: expected i32/i64".to_string())
            }
        }
        FieldValueDto::U64(v) => {
            if let Some(dst) = r.downcast_mut::<u64>() {
                *dst = *v;
                Ok(())
            } else if let Some(dst) = r.downcast_mut::<u32>() {
                *dst = *v as u32;
                Ok(())
            } else {
                Err("type mismatch: expected u32/u64".to_string())
            }
        }
        FieldValueDto::Vec3(v) => {
            if let Some(dst) = r.downcast_mut::<[f32; 3]>() {
                *dst = *v;
                Ok(())
            } else {
                Err("type mismatch: expected [f32; 3]".to_string())
            }
        }
        FieldValueDto::Text(v) => {
            if let Some(dst) = r.downcast_mut::<String>() {
                *dst = v.clone();
                Ok(())
            } else {
                Err("type mismatch: expected String".to_string())
            }
        }
        FieldValueDto::Ron(_) => Err("RON fallback fields are read-only".to_string()),
    }
}

fn summarize_dto(value: &FieldValueDto) -> String {
    match value {
        FieldValueDto::Bool(v) => v.to_string(),
        FieldValueDto::F32(v) => format!("{v:.2}"),
        FieldValueDto::I64(v) => v.to_string(),
        FieldValueDto::U64(v) => v.to_string(),
        FieldValueDto::Vec3(v) => format!("[{:.2}, {:.2}, {:.2}]", v[0], v[1], v[2]),
        FieldValueDto::Text(v) => format!("\"{v}\""),
        FieldValueDto::Ron(v) => v.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hierarchy_parent_propagates_world_transform() {
        let mut world = World::new();
        let parent = world
            .spawn((
                NameLabel("ParentRoot".to_string()),
                Transform3D {
                    translation: [2.0, 1.0, 0.0],
                    rotation_deg: [0.0, 90.0, 0.0],
                    scale: [2.0, 2.0, 2.0],
                    visible: true,
                },
            ))
            .id();
        let child = world
            .spawn((
                NameLabel("ChildNode".to_string()),
                Transform3D {
                    translation: [1.0, 0.0, 0.0],
                    rotation_deg: [0.0, 0.0, 0.0],
                    scale: [0.5, 0.5, 0.5],
                    visible: true,
                },
            ))
            .id();
        let mut bridge = SceneBridge::new(vec![(parent, "mesh"), (child, "mesh")], parent);
        bridge
            .set_parent_by_name(&mut world, child, "ParentRoot".to_string())
            .unwrap();
        let (pos, _, scale, vis) = bridge.resolve_world_trs(&world, child).unwrap();
        assert!(vis);
        assert!((pos.x - 2.0).abs() < 1e-3, "expected x=2.0, got {}", pos.x);
        assert!((pos.y - 1.0).abs() < 1e-3, "expected y=1.0, got {}", pos.y);
        assert!((pos.z + 2.0).abs() < 1e-3, "expected z=-2.0, got {}", pos.z);
        assert!((scale.x - 1.0).abs() < 1e-3);
        assert_eq!(bridge.parented_entities_count(&world), 1);
    }

    #[test]
    fn hierarchy_rejects_circular_parenting() {
        let mut world = World::new();
        let a = world
            .spawn((NameLabel("NodeA".to_string()), Transform3D::default()))
            .id();
        let b = world
            .spawn((NameLabel("NodeB".to_string()), Transform3D::default()))
            .id();
        let mut bridge = SceneBridge::new(vec![(a, "mesh"), (b, "mesh")], a);
        assert!(bridge.set_parent_by_name(&mut world, a, "NodeA".to_string()).is_err());
        bridge
            .set_parent_by_name(&mut world, b, "NodeA".to_string())
            .unwrap();
        let cycle = bridge.set_parent_by_name(&mut world, a, "NodeB".to_string());
        assert!(cycle.is_err());
    }

    #[test]
    fn pie_snapshot_and_exact_restore_reverts_runtime_spawns_and_transforms() {
        let mut world = World::new();
        let hero = world
            .spawn((
                NameLabel("HeroCube_01".to_string()),
                Transform3D {
                    translation: [0.0, 0.0, 0.0],
                    rotation_deg: [0.0, 0.0, 0.0],
                    scale: [1.0, 1.0, 1.0],
                    visible: true,
                },
            ))
            .id();
        let mut bridge = SceneBridge::new(vec![(hero, "mesh")], hero);
        let snap = bridge.capture_scene_file(&world);

        world.get_mut::<Transform3D>(hero).unwrap().translation = [5.0, 2.0, -3.0];
        let _temp = bridge
            .spawn_scene_entity(&mut world, "TempPlayBox".to_string(), "mesh".to_string(), [1.0, 1.0, 1.0])
            .unwrap();
        assert_eq!(bridge.featured_count(), 2);

        let restored = bridge.restore_scene_exact(&mut world, &snap);
        assert_eq!(restored, 1);
        assert_eq!(bridge.featured_count(), 1);
        assert_eq!(world.get::<Transform3D>(hero).unwrap().translation, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn prefab_capture_and_instantiate_remaps_parent_hierarchy() {
        let mut world = World::new();
        let root = world
            .spawn((
                NameLabel("LampPost".to_string()),
                Transform3D {
                    translation: [1.0, 0.0, 0.0],
                    rotation_deg: [0.0, 0.0, 0.0],
                    scale: [1.0, 1.0, 1.0],
                    visible: true,
                },
            ))
            .id();
        let bulb = world
            .spawn((
                NameLabel("LampBulb".to_string()),
                Transform3D {
                    translation: [0.0, 2.0, 0.0],
                    rotation_deg: [0.0, 0.0, 0.0],
                    scale: [1.0, 1.0, 1.0],
                    visible: true,
                },
                PointLight3D::default(),
            ))
            .id();
        let mut bridge = SceneBridge::new(vec![(root, "mesh"), (bulb, "point_light")], root);
        bridge
            .set_parent_by_name(&mut world, bulb, "LampPost".to_string())
            .unwrap();

        let prefab = bridge.capture_prefab(&world, root).unwrap();
        assert_eq!(prefab.entities.len(), 2);
        let spawned = bridge.instantiate_prefab(&mut world, &prefab, [3.0, 0.0, 0.0]).unwrap();
        assert_eq!(spawned.len(), 2);
        assert_eq!(bridge.featured_count(), 4);
        assert_eq!(bridge.parented_entities_count(&world), 2);
        let (child_world_pos, _, _, _) = bridge.resolve_world_trs(&world, spawned[1]).unwrap();
        assert!((child_world_pos.x - 4.0).abs() < 1e-3);
        assert!((child_world_pos.y - 2.0).abs() < 1e-3);
    }

    #[test]
    fn add_and_remove_components_by_kind() {
        let mut world = World::new();
        let ent = world
            .spawn((NameLabel("TestBox".to_string()), Transform3D::default()))
            .id();
        let mut bridge = SceneBridge::new(vec![(ent, "mesh")], ent);
        let bits = ent.to_bits();

        assert!(world.get::<PointLight3D>(ent).is_none());
        bridge.add_component_by_kind(&mut world, bits, "PointLight3D").unwrap();
        assert!(world.get::<PointLight3D>(ent).is_some());
        assert_eq!(bridge.collect_point_lights(&world).len(), 1);

        bridge.add_component_by_kind(&mut world, bits, "RigidBody3D").unwrap();
        assert!(world.get::<RigidBody3D>(ent).is_some());

        bridge.remove_component_by_kind(&mut world, bits, "PointLight3D").unwrap();
        assert!(world.get::<PointLight3D>(ent).is_none());
        assert_eq!(bridge.collect_point_lights(&world).len(), 0);

        assert!(bridge.add_component_by_kind(&mut world, bits, "UnknownComp").is_err());
    }
}
