//! Hot-pluggable physics plugin (`L1`, cdylib + rlib for ADR-005 static-link) backed by `rapier3d`.
//! Drafted via `agent-cast` (`Kimi-K3.2-Flash`), audited & ABI-aligned by Orchestrator.
//!
//! All Rapier-owned state lives in this plugin's own static `PHYSICS_STATE` and is
//! fully dropped in `on_unload`, so unloading the dynamic library never leaves
//! plugin-owned types inside the Host `World`.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use engine_sdk::*;
use rapier3d::prelude::*;

const FIXED_DT: f32 = 1.0 / 60.0;
const BOUNCE_COOLDOWN_TICKS: u32 = 4;

struct RapierWorldState {
    pipeline: PhysicsPipeline,
    islands: IslandManager,
    broad_phase: DefaultBroadPhase,
    narrow_phase: NarrowPhase,
    impulse_joints: ImpulseJointSet,
    multibody_joints: MultibodyJointSet,
    soft_bodies: SoftBodySet,
    ccd_solver: CCDSolver,
    bodies: RigidBodySet,
    colliders: ColliderSet,
    handles: HashMap<u64, RigidBodyHandle>,
    last_synced_pos: HashMap<u64, [f32; 3]>,
    prev_vy: HashMap<u64, f32>,
    bounce_cooldown: HashMap<u64, u32>,
    ground_handle: Option<ColliderHandle>,
    ground_floor_y: f32,
}

impl Default for RapierWorldState {
    fn default() -> Self {
        Self {
            pipeline: PhysicsPipeline::new(),
            islands: IslandManager::new(),
            broad_phase: DefaultBroadPhase::new(),
            narrow_phase: NarrowPhase::new(),
            impulse_joints: ImpulseJointSet::new(),
            multibody_joints: MultibodyJointSet::new(),
            soft_bodies: SoftBodySet::new(),
            ccd_solver: CCDSolver::new(),
            bodies: RigidBodySet::new(),
            colliders: ColliderSet::new(),
            handles: HashMap::new(),
            last_synced_pos: HashMap::new(),
            prev_vy: HashMap::new(),
            bounce_cooldown: HashMap::new(),
            ground_handle: None,
            ground_floor_y: 0.0,
        }
    }
}

impl RapierWorldState {
    fn ensure_ground(&mut self, floor_y: f32) {
        if self.ground_handle.is_some() && (self.ground_floor_y - floor_y).abs() < 1e-4 {
            return;
        }
        if let Some(old) = self.ground_handle.take() {
            self.colliders.remove(
                old,
                &mut self.islands,
                &mut self.bodies,
                &mut self.soft_bodies,
                true,
            );
        }
        // Half-extent along Y is 0.5, so center at floor_y - 0.5 places top surface at floor_y.
        let ground = ColliderBuilder::cuboid(50.0, 0.5, 50.0)
            .translation(Vector::new(0.0, floor_y - 0.5, 0.0))
            .restitution(0.9)
            .restitution_combine_rule(CoefficientCombineRule::Max)
            .build();
        self.ground_handle = Some(self.colliders.insert(ground));
        self.ground_floor_y = floor_y;
    }

    fn remove_stale_bodies(&mut self, active_keys: &HashSet<u64>) {
        let stale: Vec<u64> = self
            .handles
            .keys()
            .copied()
            .filter(|k| !active_keys.contains(k))
            .collect();
        for key in stale {
            if let Some(handle) = self.handles.remove(&key) {
                self.bodies.remove(
                    handle,
                    &mut self.islands,
                    &mut self.colliders,
                    &mut self.impulse_joints,
                    &mut self.multibody_joints,
                    &mut self.soft_bodies,
                    true,
                );
            }
            self.last_synced_pos.remove(&key);
            self.prev_vy.remove(&key);
            self.bounce_cooldown.remove(&key);
        }
    }
}

static PHYSICS_STATE: Mutex<Option<RapierWorldState>> = Mutex::new(None);

fn step_rigid_bodies_system(
    mut query: Query<(Entity, &mut Transform3D, &mut RigidBody3D)>,
    mut metrics: ResMut<PhysicsMetrics>,
    mut sound_writer: MessageWriter<PlaySoundMessage>,
) {
    let mut guard = PHYSICS_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(RapierWorldState::default);

    let mut active: u32 = 0;
    let mut gravity_y = -9.81_f32;
    let mut tracked_this_tick: HashSet<u64> = HashSet::new();

    for (entity, tf, rb) in query.iter() {
        if !rb.enabled {
            continue;
        }
        active += 1;
        if active == 1 {
            gravity_y = if rb.gravity > 0.0 {
                -rb.gravity
            } else {
                rb.gravity
            };
        }
        state.ensure_ground(rb.floor_y);

        let key = entity.to_bits();
        tracked_this_tick.insert(key);

        if !state.handles.contains_key(&key) {
            let body = RigidBodyBuilder::dynamic()
                .translation(Vector::new(
                    tf.translation[0],
                    tf.translation[1],
                    tf.translation[2],
                ))
                .linvel(Vector::new(rb.velocity[0], rb.velocity[1], rb.velocity[2]))
                .ccd_enabled(true)
                .build();
            let handle = state.bodies.insert(body);
            let collider = ColliderBuilder::ball(rb.radius.max(0.05))
                .restitution(rb.restitution.clamp(0.0, 0.98))
                .restitution_combine_rule(CoefficientCombineRule::Max)
                .build();
            state
                .colliders
                .insert_with_parent(collider, handle, &mut state.bodies);
            state.handles.insert(key, handle);
            state.last_synced_pos.insert(key, tf.translation);
            state.prev_vy.insert(key, rb.velocity[1]);
        }

        let handle = state.handles[&key];
        let last = state
            .last_synced_pos
            .get(&key)
            .copied()
            .unwrap_or(tf.translation);
        let dx = tf.translation[0] - last[0];
        let dy = tf.translation[1] - last[1];
        let dz = tf.translation[2] - last[2];
        if (dx * dx + dy * dy + dz * dz).sqrt() > 0.25 {
            if let Some(body) = state.bodies.get_mut(handle) {
                body.set_translation(
                    Vector::new(tf.translation[0], tf.translation[1], tf.translation[2]),
                    true,
                );
                body.set_linvel(
                    Vector::new(rb.velocity[0], rb.velocity[1], rb.velocity[2]),
                    true,
                );
            }
        }

        if let Some(body) = state.bodies.get(handle) {
            state.prev_vy.insert(key, body.linvel().y);
        } else {
            state.prev_vy.insert(key, rb.velocity[1]);
        }
    }

    state.remove_stale_bodies(&tracked_this_tick);

    let params = IntegrationParameters {
        dt: FIXED_DT,
        ..Default::default()
    };
    let gravity = Vector::new(0.0, gravity_y, 0.0);
    state.pipeline.step(
        gravity,
        &params,
        &mut state.islands,
        &mut state.broad_phase,
        &mut state.narrow_phase,
        &mut state.bodies,
        &mut state.colliders,
        &mut state.impulse_joints,
        &mut state.multibody_joints,
        &mut state.soft_bodies,
        &mut state.ccd_solver,
        &(),
        &(),
    );

    for (entity, mut tf, mut rb) in query.iter_mut() {
        if !rb.enabled {
            continue;
        }
        let key = entity.to_bits();
        let Some(&handle) = state.handles.get(&key) else {
            continue;
        };
        let Some(body) = state.bodies.get(handle) else {
            continue;
        };

        let pos = body.translation();
        let vel = body.linvel();
        tf.translation = [pos.x, pos.y, pos.z];
        rb.velocity = [vel.x, vel.y, vel.z];
        state.last_synced_pos.insert(key, tf.translation);

        let prev_vy = state.prev_vy.get(&key).copied().unwrap_or(0.0);
        let cooldown = state.bounce_cooldown.get(&key).copied().unwrap_or(0);
        if cooldown > 0 {
            state.bounce_cooldown.insert(key, cooldown - 1);
        } else if prev_vy < -0.15 && vel.y > 0.05 {
            metrics.bounces += 1;
            state.bounce_cooldown.insert(key, BOUNCE_COOLDOWN_TICKS);
            sound_writer.write(PlaySoundMessage {
                clip_name: "physics_bounce".to_string(),
                volume: 0.7,
            });
        }
    }

    metrics.steps += 1;
    metrics.active_bodies = active;
}

#[inline(never)]
extern "C-unwind" fn sdk_id() -> StrSlice {
    StrSlice::from_str(SDK_ID)
}

#[inline(never)]
extern "C-unwind" fn name() -> StrSlice {
    StrSlice::from_str("plugin_physics")
}

#[inline(never)]
extern "C-unwind" fn vtable_probe(nonce: u64) -> u64 {
    default_vtable_probe(nonce)
}

#[inline(never)]
extern "C-unwind" fn register_types(_registry: &mut bevy_reflect::TypeRegistry) {}

#[inline(never)]
extern "C-unwind" fn on_load(_world: &mut World) {
    *PHYSICS_STATE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    println!("[plugin_physics] Loaded (rapier3d fixed dt=1/60s)");
}

#[inline(never)]
extern "C-unwind" fn register_systems(schedule: &mut Schedule) {
    schedule.add_systems(hot_system(step_rigid_bodies_system).in_set(EngineSet::Update));
}

#[inline(never)]
extern "C-unwind" fn on_unload(_world: &mut World) {
    let taken = PHYSICS_STATE.lock().unwrap_or_else(|e| e.into_inner()).take();
    drop(taken);
    println!("[plugin_physics] Unloaded cleanly");
}

pub fn static_vtable() -> PluginVTable {
    PluginVTable {
        abi_version: PLUGIN_ABI_VERSION,
        abi_canary: PLUGIN_ABI_CANARY,
        sdk_id,
        name,
        vtable_probe,
        register_types,
        on_load,
        register_systems,
        on_unload,
    }
}

#[cfg_attr(not(feature = "static-link"), unsafe(no_mangle))]
pub unsafe extern "C-unwind" fn engine_plugin_entry() -> PluginVTable {
    static_vtable()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rapier_gravity_fall_bounce_and_unload_cleanup() {
        let mut world = World::new();
        world.insert_resource(PhysicsMetrics::default());
        world.insert_resource(bevy_ecs::message::Messages::<PlaySoundMessage>::default());

        on_load(&mut world);
        assert!(PHYSICS_STATE.lock().unwrap().is_none());

        let mut schedule = Schedule::default();
        register_systems(&mut schedule);

        let entity = world
            .spawn((
                Transform3D {
                    translation: [0.0, 2.0, 0.0],
                    rotation_deg: [0.0; 3],
                    scale: [1.0; 3],
                    visible: true,
                },
                RigidBody3D {
                    velocity: [0.0; 3],
                    gravity: -9.81,
                    restitution: 0.85,
                    floor_y: 0.0,
                    radius: 0.5,
                    enabled: true,
                },
            ))
            .id();

        for _ in 0..20 {
            schedule.run(&mut world);
        }
        let tf_mid = world.get::<Transform3D>(entity).unwrap();
        assert!(tf_mid.translation[1] < 2.0, "ball should fall under gravity");
        assert_eq!(world.resource::<PhysicsMetrics>().steps, 20);
        assert_eq!(world.resource::<PhysicsMetrics>().active_bodies, 1);

        for _ in 0..100 {
            schedule.run(&mut world);
        }
        let tf_end = world.get::<Transform3D>(entity).unwrap();
        assert!(
            tf_end.translation[1] >= 0.35,
            "ball should stay above floor, got {}",
            tf_end.translation[1]
        );
        let bounces = world.resource::<PhysicsMetrics>().bounces;
        assert!(bounces >= 1, "expected at least 1 bounce, got {bounces}");

        on_unload(&mut world);
        assert!(PHYSICS_STATE.lock().unwrap().is_none());
    }
}
