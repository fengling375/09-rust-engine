use std::collections::{BTreeMap, BTreeSet};

use bevy_ecs::prelude::*;
use bevy_reflect::{
    ReflectMut, ReflectRef, TypeInfo, TypeRegistry,
    serde::{ReflectDeserializer, ReflectSerializer, TypedReflectDeserializer, TypedReflectSerializer},
    std_traits::ReflectDefault,
};
use serde::de::DeserializeSeed;

#[derive(Debug, Clone)]
pub enum SerializedComponentData {
    StructFields(BTreeMap<String, String>),
    OpaqueRon(String),
}

#[derive(Debug, Clone)]
pub struct EntityComponentSnapshot {
    pub entity: Entity,
    pub data: SerializedComponentData,
}

#[derive(Debug, Clone, Default)]
pub struct WorldDynamicSnapshot {
    /// Keyed by stable reflected `type_path` (never by volatile cross-dylib `TypeId`).
    pub components_by_type_path: BTreeMap<String, Vec<EntityComponentSnapshot>>,
}

#[derive(Debug, Clone, Default)]
pub struct MigrationReport {
    pub migrated_components: usize,
    pub dropped_types: Vec<String>,
    pub added_fields: Vec<(String, String)>,
    pub removed_fields: Vec<(String, String)>,
    pub fallback_default_fields: Vec<(String, String, String)>,
}

/// Captures all dynamic components registered in `plugin_registry` by stable `type_path`
/// and field name (RON), then removes them from `world` so no old plugin Drop/vtable
/// remains alive before unloading the plugin DLL.
#[inline(never)]
pub fn capture_and_remove_dynamic_components(
    world: &mut World,
    plugin_registry: &TypeRegistry,
) -> WorldDynamicSnapshot {
    let mut snapshot = WorldDynamicSnapshot::default();

    let registered_components: Vec<(String, ReflectComponent)> = plugin_registry
        .iter()
        .filter_map(|reg| {
            let reflect_comp = reg.data::<ReflectComponent>()?.clone();
            Some((reg.type_info().type_path().to_string(), reflect_comp))
        })
        .collect();

    if registered_components.is_empty() {
        return snapshot;
    }

    let entities: Vec<Entity> = {
        let mut q = world.query::<Entity>();
        q.iter(world).collect()
    };

    for (type_path, reflect_comp) in registered_components {
        let mut entries = Vec::new();
        for &entity in &entities {
            let Ok(entity_ref) = world.get_entity(entity) else {
                continue;
            };
            let Some(reflected) = reflect_comp.reflect(entity_ref) else {
                continue;
            };

            let data = match reflected.reflect_ref() {
                ReflectRef::Struct(s) => {
                    let mut fields = BTreeMap::new();
                    for idx in 0..s.field_len() {
                        if let (Some(name), Some(val)) = (s.name_at(idx), s.field_at(idx)) {
                            let serializer = TypedReflectSerializer::new(val, plugin_registry);
                            match ron::to_string(&serializer) {
                                Ok(ron_text) => {
                                    fields.insert(name.to_string(), ron_text);
                                }
                                Err(err) => {
                                    eprintln!(
                                        "[full-swap] WARN: failed to serialize {type_path}.{name}: {err}"
                                    );
                                }
                            }
                        }
                    }
                    SerializedComponentData::StructFields(fields)
                }
                _ => {
                    let serializer = ReflectSerializer::new(reflected.as_partial_reflect(), plugin_registry);
                    match ron::to_string(&serializer) {
                        Ok(ron_text) => SerializedComponentData::OpaqueRon(ron_text),
                        Err(err) => {
                            eprintln!("[full-swap] WARN: failed to serialize {type_path}: {err}");
                            continue;
                        }
                    }
                }
            };

            entries.push(EntityComponentSnapshot { entity, data });
        }

        // Always strip old dynamic components before FreeLibrary so World drops nothing from an unloaded DLL.
        for entry in &entries {
            if let Ok(mut entity_mut) = world.get_entity_mut(entry.entity) {
                reflect_comp.remove(&mut entity_mut);
            }
        }

        if !entries.is_empty() {
            snapshot.components_by_type_path.insert(type_path, entries);
        }
    }

    snapshot
}

/// Restores dynamic components into `world` using the newly loaded plugin's `TypeRegistry`,
/// migrating struct schemas by field name and reporting added/removed/incompatible fields.
#[inline(never)]
pub fn restore_dynamic_components(
    world: &mut World,
    new_registry: &TypeRegistry,
    snapshot: &WorldDynamicSnapshot,
) -> MigrationReport {
    let mut report = MigrationReport::default();

    for (type_path, entries) in &snapshot.components_by_type_path {
        let Some(registration) = new_registry.get_with_type_path(type_path) else {
            eprintln!(
                "[schema-migration] WARNING: component '{type_path}' no longer exists in reloaded plugin (dropping {} instances)",
                entries.len()
            );
            report.dropped_types.push(type_path.clone());
            continue;
        };

        let Some(reflect_comp) = registration.data::<ReflectComponent>().cloned() else {
            eprintln!(
                "[schema-migration] WARNING: '{type_path}' missing #[reflect(Component)], skipping restore"
            );
            continue;
        };

        // Report struct schema diff once per component type.
        if let TypeInfo::Struct(struct_info) = registration.type_info()
            && let Some(first) = entries.first()
            && let SerializedComponentData::StructFields(old_fields) = &first.data
        {
            let old_names: BTreeSet<&str> = old_fields.keys().map(String::as_str).collect();
            let new_names: BTreeSet<&str> = struct_info.field_names().iter().copied().collect();

            for &added in new_names.difference(&old_names) {
                println!(
                    "[schema-migration] WARNING: {type_path} added field '{added}' (initialized to Default)"
                );
                report
                    .added_fields
                    .push((type_path.clone(), added.to_string()));
            }
            for &removed in old_names.difference(&new_names) {
                println!(
                    "[schema-migration] WARNING: {type_path} removed field '{removed}' (dropped)"
                );
                report
                    .removed_fields
                    .push((type_path.clone(), removed.to_string()));
            }
        }

        let reflect_default = registration.data::<ReflectDefault>().cloned();
        let mut logged_fallback_fields: BTreeSet<String> = BTreeSet::new();

        for entry in entries {
            let Ok(mut entity_mut) = world.get_entity_mut(entry.entity) else {
                continue;
            };

            match &entry.data {
                SerializedComponentData::StructFields(old_fields) => {
                    let Some(ref default_data) = reflect_default else {
                        eprintln!(
                            "[schema-migration] WARNING: '{type_path}' missing #[reflect(Default)], cannot schema-migrate"
                        );
                        break;
                    };
                    let TypeInfo::Struct(struct_info) = registration.type_info() else {
                        eprintln!(
                            "[schema-migration] WARNING: '{type_path}' changed from Struct to non-Struct, inserting Default"
                        );
                        let new_val = default_data.default();
                        reflect_comp.insert(&mut entity_mut, new_val.as_partial_reflect(), new_registry);
                        report.migrated_components += 1;
                        continue;
                    };

                    let mut new_val = default_data.default();
                    if let ReflectMut::Struct(dst_struct) = new_val.reflect_mut() {
                        for field_info in struct_info.iter() {
                            let field_name = field_info.name();
                            let Some(raw_ron) = old_fields.get(field_name) else {
                                // Added field: keep ReflectDefault value.
                                continue;
                            };
                            let Some(field_reg) = new_registry.get(field_info.type_id()) else {
                                if logged_fallback_fields.insert(field_name.to_string()) {
                                    println!(
                                        "[schema-migration] WARNING: {type_path}.{field_name} type not in TypeRegistry (kept Default)"
                                    );
                                }
                                continue;
                            };

                            let mut de = match ron::Deserializer::from_str(raw_ron) {
                                Ok(d) => d,
                                Err(err) => {
                                    if logged_fallback_fields.insert(field_name.to_string()) {
                                        let reason = err.to_string();
                                        println!(
                                            "[schema-migration] WARNING: {type_path}.{field_name} RON parse error ({reason}), kept Default"
                                        );
                                        report.fallback_default_fields.push((
                                            type_path.clone(),
                                            field_name.to_string(),
                                            reason,
                                        ));
                                    }
                                    continue;
                                }
                            };

                            let seed = TypedReflectDeserializer::new(field_reg, new_registry);
                            match seed.deserialize(&mut de) {
                                Ok(field_val) => {
                                    if let Some(dst_field) = dst_struct.field_mut(field_name) {
                                        if let Err(err) = dst_field.try_apply(field_val.as_ref()) {
                                            if logged_fallback_fields.insert(field_name.to_string()) {
                                                let reason = format!("{err:?}");
                                                println!(
                                                    "[schema-migration] WARNING: {type_path}.{field_name} apply failed ({reason}), kept Default"
                                                );
                                                report.fallback_default_fields.push((
                                                    type_path.clone(),
                                                    field_name.to_string(),
                                                    reason,
                                                ));
                                            }
                                        }
                                    }
                                }
                                Err(err) => {
                                    if logged_fallback_fields.insert(field_name.to_string()) {
                                        let reason = err.to_string();
                                        println!(
                                            "[schema-migration] WARNING: {type_path}.{field_name} type changed ({reason}), kept Default"
                                        );
                                        report.fallback_default_fields.push((
                                            type_path.clone(),
                                            field_name.to_string(),
                                            reason,
                                        ));
                                    }
                                }
                            }
                        }
                    }

                    reflect_comp.insert(&mut entity_mut, new_val.as_partial_reflect(), new_registry);
                    report.migrated_components += 1;
                }
                SerializedComponentData::OpaqueRon(ron_text) => {
                    if let Ok(mut de) = ron::Deserializer::from_str(ron_text)
                        && let Ok(val) = ReflectDeserializer::new(new_registry).deserialize(&mut de)
                    {
                        reflect_comp.insert(&mut entity_mut, val.as_ref(), new_registry);
                        report.migrated_components += 1;
                    }
                }
            }
        }
    }

    report
}
