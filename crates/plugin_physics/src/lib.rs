//! Hot-pluggable physics plugin (`L1`, cdylib + rlib for ADR-005 static-link) backed by `rapier3d`.
//!
//! Phase 6B:
//! - Multi-collider shapes (`sphere`, `box`, `capsule`, `trimesh`) via reflected `Collider3D`
//! - Collision layer/mask filtering (`InteractionGroups`) & trigger sensors (`is_sensor`)
//! - Unified physics raycast API via `PhysicsRaycastQueue` (Rapier3D `QueryPipeline`)
//!
//! All Rapier-owned state lives in this plugin's own static `PHYSICS_STATE` and is
//! fully dropped in `on_unload`, so unloading the dynamic library never leaves
//! plugin-owned types inside the Host `World`.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use engine_sdk::*;
use rapier3d::control::{CharacterAutostep, CharacterLength, KinematicCharacterController};
use rapier3d::prelude::*;

struct PhysicsEventCollector {
    events: Mutex<Vec<PhysicsCollisionEvent>>,
}

impl PhysicsEventCollector {
    fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
        }
    }

    fn drain(&self) -> Vec<PhysicsCollisionEvent> {
        let mut g = self.events.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut *g)
    }
}

impl EventHandler for PhysicsEventCollector {
    fn handle_collision_event(
        &self,
        _bodies: &RigidBodySet,
        colliders: &ColliderSet,
        event: CollisionEvent,
        contact_pair: Option<&ContactPair>,
    ) {
        let (h1, h2, started, is_sensor) = match event {
            CollisionEvent::Started(a, b, flags) => {
                (a, b, true, flags.contains(CollisionEventFlags::SENSOR))
            }
            CollisionEvent::Stopped(a, b, flags) => {
                (a, b, false, flags.contains(CollisionEventFlags::SENSOR))
            }
        };
        let entity_a = colliders.get(h1).map(|c| c.user_data as u64).unwrap_or(0);
        let entity_b = colliders.get(h2).map(|c| c.user_data as u64).unwrap_or(0);
        let kind = match (started, is_sensor) {
            (true, false) => 0,
            (false, false) => 1,
            (true, true) => 2,
            (false, true) => 3,
        };
        let contact_normal = contact_pair
            .and_then(|cp| cp.manifolds().first())
            .map(|m| [m.local_n1.x, m.local_n1.y, m.local_n1.z])
            .unwrap_or([0.0, 1.0, 0.0]);
        if let Ok(mut g) = self.events.lock() {
            g.push(PhysicsCollisionEvent {
                entity_a,
                entity_b,
                kind,
                contact_normal,
            });
        }
    }

    fn handle_contact_force_event(
        &self,
        _dt: Real,
        _bodies: &RigidBodySet,
        _colliders: &ColliderSet,
        _contact_pair: &ContactPair,
        _total_force_magnitude: Real,
    ) {
    }

    fn handle_soft_body_tear_event(&self, _soft_bodies: &SoftBodySet, _event: &SoftBodyTearEvent) {}
}

const FIXED_DT: f32 = 1.0 / 60.0;
const BOUNCE_COOLDOWN_TICKS: u32 = 4;

#[derive(Debug, Clone, PartialEq)]
struct ColliderSpec {
    shape: String,
    half_extents: [f32; 3],
    collision_layer: u32,
    collision_mask: u32,
    is_sensor: bool,
    restitution: f32,
}

impl ColliderSpec {
    fn from_components(rb: Option<&RigidBody3D>, col: Option<&Collider3D>) -> Self {
        let restitution = rb.map(|r| r.restitution.clamp(0.0, 0.98)).unwrap_or(0.5);
        if let Some(c) = col {
            Self {
                shape: c.shape.trim().to_ascii_lowercase(),
                half_extents: [
                    c.half_extents[0].max(0.05),
                    c.half_extents[1].max(0.05),
                    c.half_extents[2].max(0.05),
                ],
                collision_layer: c.collision_layer,
                collision_mask: c.collision_mask,
                is_sensor: c.is_sensor,
                restitution,
            }
        } else {
            let radius = rb.map(|r| r.radius.max(0.05)).unwrap_or(0.5);
            Self {
                shape: "sphere".to_string(),
                half_extents: [radius, radius, radius],
                collision_layer: 0xFFFF_FFFF,
                collision_mask: 0xFFFF_FFFF,
                is_sensor: false,
                restitution,
            }
        }
    }
}

fn build_unit_box_trimesh(hx: f32, hy: f32, hz: f32) -> (Vec<Vector>, Vec<[u32; 3]>) {
    let verts = vec![
        Vector::new(-hx, -hy, -hz),
        Vector::new(hx, -hy, -hz),
        Vector::new(hx, hy, -hz),
        Vector::new(-hx, hy, -hz),
        Vector::new(-hx, -hy, hz),
        Vector::new(hx, -hy, hz),
        Vector::new(hx, hy, hz),
        Vector::new(-hx, hy, hz),
    ];
    let indices = vec![
        // -Z
        [0, 2, 1],
        [0, 3, 2],
        // +Z
        [4, 5, 6],
        [4, 6, 7],
        // -X
        [0, 4, 7],
        [0, 7, 3],
        // +X
        [1, 2, 6],
        [1, 6, 5],
        // -Y
        [0, 1, 5],
        [0, 5, 4],
        // +Y
        [3, 7, 6],
        [3, 6, 2],
    ];
    (verts, indices)
}

fn build_rapier_collider(spec: &ColliderSpec, user_data: u128) -> Collider {
    let builder = match spec.shape.as_str() {
        "box" | "cuboid" => {
            ColliderBuilder::cuboid(spec.half_extents[0], spec.half_extents[1], spec.half_extents[2])
        }
        "capsule" => {
            ColliderBuilder::capsule_y(spec.half_extents[0], spec.half_extents[1])
        }
        "trimesh" => {
            let (verts, indices) =
                build_unit_box_trimesh(spec.half_extents[0], spec.half_extents[1], spec.half_extents[2]);
            ColliderBuilder::trimesh(verts, indices)
                .unwrap_or_else(|_| ColliderBuilder::cuboid(spec.half_extents[0], spec.half_extents[1], spec.half_extents[2]))
        }
        _ => ColliderBuilder::ball(spec.half_extents[0]),
    };

    let groups = InteractionGroups::new(
        Group::from_bits_truncate(spec.collision_layer),
        Group::from_bits_truncate(spec.collision_mask),
        InteractionTestMode::And,
    );

    builder
        .restitution(spec.restitution)
        .restitution_combine_rule(CoefficientCombineRule::Max)
        .collision_groups(groups)
        .sensor(spec.is_sensor)
        .active_events(ActiveEvents::COLLISION_EVENTS)
        .user_data(user_data)
        .build()
}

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
    collider_handles: HashMap<u64, ColliderHandle>,
    collider_specs: HashMap<u64, ColliderSpec>,
    entity_names: HashMap<u64, String>,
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
            collider_handles: HashMap::new(),
            collider_specs: HashMap::new(),
            entity_names: HashMap::new(),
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
            .active_events(ActiveEvents::COLLISION_EVENTS)
            .user_data(0)
            .build();
        self.ground_handle = Some(self.colliders.insert(ground));
        self.ground_floor_y = floor_y;
    }

    fn remove_stale_entities(&mut self, active_keys: &HashSet<u64>) {
        let stale: Vec<u64> = self
            .collider_handles
            .keys()
            .copied()
            .filter(|k| !active_keys.contains(k))
            .collect();
        for key in stale {
            if let Some(body_h) = self.handles.remove(&key) {
                self.bodies.remove(
                    body_h,
                    &mut self.islands,
                    &mut self.colliders,
                    &mut self.impulse_joints,
                    &mut self.multibody_joints,
                    &mut self.soft_bodies,
                    true,
                );
                self.collider_handles.remove(&key);
            } else if let Some(col_h) = self.collider_handles.remove(&key) {
                self.colliders.remove(
                    col_h,
                    &mut self.islands,
                    &mut self.bodies,
                    &mut self.soft_bodies,
                    true,
                );
            }
            self.collider_specs.remove(&key);
            self.entity_names.remove(&key);
            self.last_synced_pos.remove(&key);
            self.prev_vy.remove(&key);
            self.bounce_cooldown.remove(&key);
        }
    }

    fn replace_entity_collider(&mut self, key: u64, pos: [f32; 3], spec: ColliderSpec) {
        if let Some(old_col) = self.collider_handles.remove(&key) {
            self.colliders.remove(
                old_col,
                &mut self.islands,
                &mut self.bodies,
                &mut self.soft_bodies,
                true,
            );
        }
        let mut col = build_rapier_collider(&spec, key as u128);
        let col_h = if let Some(&body_h) = self.handles.get(&key) {
            self.colliders
                .insert_with_parent(col, body_h, &mut self.bodies)
        } else {
            col.set_translation(Vector::new(pos[0], pos[1], pos[2]));
            self.colliders.insert(col)
        };
        self.collider_handles.insert(key, col_h);
        self.collider_specs.insert(key, spec);
    }

    fn cast_ray(&self, req: &PhysicsRaycastRequest) -> PhysicsRaycastHit {
        let dir_v = Vector::new(req.direction[0], req.direction[1], req.direction[2]);
        let dir_len = dir_v.length();
        if !dir_len.is_finite() || dir_len < 1e-6 {
            return PhysicsRaycastHit {
                request_id: req.id,
                hit: false,
                entity_bits: 0,
                entity_name: "NONE".to_string(),
                shape: "none".to_string(),
                toi: 0.0,
                point: [0.0; 3],
                normal: [0.0, 1.0, 0.0],
            };
        }
        let dir_norm = dir_v / dir_len;
        let ray = Ray::new(
            Vector::new(req.origin[0], req.origin[1], req.origin[2]),
            dir_norm,
        );
        let mut filter = QueryFilter::default().groups(InteractionGroups::new(
            Group::ALL,
            Group::from_bits_truncate(req.layer_mask),
            InteractionTestMode::And,
        ));
        if !req.include_sensors {
            filter = filter.exclude_sensors();
        }
        let query_pipeline = self.broad_phase.as_query_pipeline(
            self.narrow_phase.query_dispatcher(),
            &self.bodies,
            &self.colliders,
            filter,
        );

        if let Some((col_h, intersection)) =
            query_pipeline.cast_ray_and_get_normal(&ray, req.max_toi.max(0.01), true)
        {
            let toi = intersection.time_of_impact;
            let hit_pt = ray.point_at(toi);
            let n = intersection.normal;
            let user_bits = self
                .colliders
                .get(col_h)
                .map(|c| c.user_data as u64)
                .unwrap_or(0);
            let entity_name = if user_bits == 0 {
                "GroundPlane".to_string()
            } else {
                self.entity_names
                    .get(&user_bits)
                    .cloned()
                    .unwrap_or_else(|| format!("Entity_{user_bits}"))
            };
            let shape = if user_bits == 0 {
                "box".to_string()
            } else {
                self.collider_specs
                    .get(&user_bits)
                    .map(|s| s.shape.clone())
                    .unwrap_or_else(|| "sphere".to_string())
            };
            PhysicsRaycastHit {
                request_id: req.id,
                hit: true,
                entity_bits: user_bits,
                entity_name,
                shape,
                toi,
                point: [hit_pt.x, hit_pt.y, hit_pt.z],
                normal: [n.x, n.y, n.z],
            }
        } else {
            PhysicsRaycastHit {
                request_id: req.id,
                hit: false,
                entity_bits: 0,
                entity_name: "NONE".to_string(),
                shape: "none".to_string(),
                toi: 0.0,
                point: [0.0; 3],
                normal: [0.0, 1.0, 0.0],
            }
        }
    }
}

static PHYSICS_STATE: Mutex<Option<RapierWorldState>> = Mutex::new(None);

fn step_rigid_bodies_system(
    mut dynamic_query: Query<(
        Entity,
        &mut Transform3D,
        &mut RigidBody3D,
        Option<&Collider3D>,
        Option<&NameLabel>,
    )>,
    static_collider_query: Query<
        (Entity, &Transform3D, &Collider3D, Option<&NameLabel>),
        (Without<RigidBody3D>, Without<CharacterController3D>),
    >,
    mut char_query: Query<
        (&mut Transform3D, &mut CharacterController3D),
        (Without<RigidBody3D>, Without<Collider3D>),
    >,
    mut metrics: ResMut<PhysicsMetrics>,
    mut raycast_queue: Option<ResMut<PhysicsRaycastQueue>>,
    mut collision_queue: Option<ResMut<PhysicsCollisionQueue>>,
    mut sound_writer: MessageWriter<PlaySoundMessage>,
) {
    let mut guard = PHYSICS_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(RapierWorldState::default);

    let mut active_bodies: u32 = 0;
    let mut gravity_y = -9.81_f32;
    let mut tracked_this_tick: HashSet<u64> = HashSet::new();

    // 1. Sync dynamic rigid bodies (with optional custom Collider3D).
    for (entity, tf, rb, col_opt, name_opt) in dynamic_query.iter() {
        if !rb.enabled {
            continue;
        }
        active_bodies += 1;
        if active_bodies == 1 {
            gravity_y = if rb.gravity > 0.0 {
                -rb.gravity
            } else {
                rb.gravity
            };
        }
        state.ensure_ground(rb.floor_y);

        let key = entity.to_bits();
        tracked_this_tick.insert(key);
        if let Some(n) = name_opt {
            state.entity_names.insert(key, n.0.clone());
        }
        let spec = ColliderSpec::from_components(Some(rb), col_opt);

        if !state.handles.contains_key(&key) {
            // If entity previously existed as a static collider, remove that standalone collider first.
            if let Some(old_col) = state.collider_handles.remove(&key) {
                state.colliders.remove(
                    old_col,
                    &mut state.islands,
                    &mut state.bodies,
                    &mut state.soft_bodies,
                    true,
                );
            }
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
            state.handles.insert(key, handle);
            state.replace_entity_collider(key, tf.translation, spec);
            state.last_synced_pos.insert(key, tf.translation);
            state.prev_vy.insert(key, rb.velocity[1]);
        } else if state.collider_specs.get(&key) != Some(&spec) {
            state.replace_entity_collider(key, tf.translation, spec);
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

    // 2. Sync static / sensor collider-only entities (no RigidBody3D).
    for (entity, tf, col, name_opt) in static_collider_query.iter() {
        let key = entity.to_bits();
        tracked_this_tick.insert(key);
        if let Some(n) = name_opt {
            state.entity_names.insert(key, n.0.clone());
        }
        // If entity previously had a dynamic body that was removed, clean up the body first.
        if let Some(old_body) = state.handles.remove(&key) {
            state.bodies.remove(
                old_body,
                &mut state.islands,
                &mut state.colliders,
                &mut state.impulse_joints,
                &mut state.multibody_joints,
                &mut state.soft_bodies,
                true,
            );
            state.collider_handles.remove(&key);
            state.collider_specs.remove(&key);
        }
        let spec = ColliderSpec::from_components(None, Some(col));
        if state.collider_specs.get(&key) != Some(&spec) || !state.collider_handles.contains_key(&key)
        {
            state.replace_entity_collider(key, tf.translation, spec);
        } else if let Some(&col_h) = state.collider_handles.get(&key)
            && let Some(c) = state.colliders.get_mut(col_h)
        {
            c.set_translation(Vector::new(
                tf.translation[0],
                tf.translation[1],
                tf.translation[2],
            ));
        }
    }

    state.remove_stale_entities(&tracked_this_tick);

    // 3. Step Rapier3D physics pipeline and collect collision/sensor events.
    let params = IntegrationParameters {
        dt: FIXED_DT,
        ..Default::default()
    };
    let gravity = Vector::new(0.0, gravity_y, 0.0);
    let collector = PhysicsEventCollector::new();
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
        &collector,
    );
    let collected = collector.drain();
    if !collected.is_empty() {
        metrics.collision_events += collected.len() as u64;
        if let Some(ref mut cq) = collision_queue {
            for ev in collected {
                cq.push_event(ev);
            }
        }
    }

    // 4. Write back dynamic transforms & emit bounce audio messages.
    for (entity, mut tf, mut rb, _, _) in dynamic_query.iter_mut() {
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

    // 4b. Step Kinematic Character Controllers (capsule sweep + auto-step + slope clamp + wall slide).
    let mut active_characters = 0u32;
    {
        let char_queries = state.broad_phase.as_query_pipeline(
            state.narrow_phase.query_dispatcher(),
            &state.bodies,
            &state.colliders,
            QueryFilter::default().exclude_sensors(),
        );
        for (mut tf, mut cc) in char_query.iter_mut() {
            if !cc.enabled {
                continue;
            }
            active_characters += 1;
            let desired = cc.desired_move;
            cc.desired_move = [0.0; 3];
            if !desired.iter().all(|v| v.is_finite()) {
                continue;
            }
            let shape = Capsule::new_y(
                cc.capsule_half_height.max(0.05),
                cc.capsule_radius.max(0.05),
            );
            let max_slope_rad = cc.max_slope_deg.clamp(1.0, 89.0).to_radians();
            let controller = KinematicCharacterController {
                offset: CharacterLength::Absolute(0.02),
                slide: true,
                autostep: if cc.step_height > 0.0 {
                    Some(CharacterAutostep {
                        max_height: CharacterLength::Absolute(cc.step_height),
                        min_width: CharacterLength::Absolute(0.15),
                        include_dynamic_bodies: false,
                    })
                } else {
                    None
                },
                max_slope_climb_angle: max_slope_rad,
                min_slope_slide_angle: max_slope_rad,
                snap_to_ground: if cc.snap_to_ground_dist > 0.0 {
                    Some(CharacterLength::Absolute(cc.snap_to_ground_dist))
                } else {
                    None
                },
                ..KinematicCharacterController::default()
            };
            let pose = Pose::from_translation(Vector::new(
                tf.translation[0],
                tf.translation[1],
                tf.translation[2],
            ));
            let movement = controller.move_shape(
                FIXED_DT,
                &char_queries,
                &shape,
                &pose,
                Vector::new(desired[0], desired[1], desired[2]),
                |_collision| {},
            );
            tf.translation[0] += movement.translation.x;
            tf.translation[1] += movement.translation.y;
            tf.translation[2] += movement.translation.z;
            cc.grounded = movement.grounded;
            cc.is_sliding_down_slope = movement.is_sliding_down_slope;
        }
    }

    // 5. Execute queued unified physics raycasts against the updated broad-phase.
    if let Some(ref mut queue) = raycast_queue
        && !queue.pending.is_empty()
    {
        let pending = std::mem::take(&mut queue.pending);
        for req in pending {
            let hit = state.cast_ray(&req);
            queue.total_queries += 1;
            if hit.hit {
                queue.total_hits += 1;
                metrics.raycast_hits += 1;
            }
            queue.results.push(hit);
        }
        if queue.results.len() > 64 {
            let drain = queue.results.len() - 64;
            queue.results.drain(0..drain);
        }
    }

    metrics.steps += 1;
    metrics.active_bodies = active_bodies;
    metrics.active_colliders = state.collider_handles.len() as u32;
    metrics.active_characters = active_characters;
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
    println!("[plugin_physics] Loaded (rapier3d fixed dt=1/60s, multi-collider + raycast)");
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
    use std::sync::Mutex;

    // Serialize unit tests since PHYSICS_STATE is a process-global static.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn rapier_gravity_fall_bounce_and_unload_cleanup() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut world = World::new();
        world.insert_resource(PhysicsMetrics::default());
        world.insert_resource(PhysicsRaycastQueue::default());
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

    #[test]
    fn multi_collider_shapes_and_layer_filtered_raycast() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut world = World::new();
        world.insert_resource(PhysicsMetrics::default());
        world.insert_resource(PhysicsRaycastQueue::default());
        world.insert_resource(bevy_ecs::message::Messages::<PlaySoundMessage>::default());

        on_load(&mut world);
        let mut schedule = Schedule::default();
        register_systems(&mut schedule);

        // Layer 1 (0x01): Box at x=0, z=0
        world.spawn((
            NameLabel("BoxWall".to_string()),
            Transform3D {
                translation: [0.0, 1.0, 0.0],
                ..Default::default()
            },
            Collider3D {
                shape: "box".to_string(),
                half_extents: [0.5, 0.5, 0.5],
                collision_layer: 0x01,
                collision_mask: 0xFFFF_FFFF,
                is_sensor: false,
            },
        ));
        // Layer 2 (0x02): Capsule at x=3, z=0
        world.spawn((
            NameLabel("CapsulePillar".to_string()),
            Transform3D {
                translation: [3.0, 1.0, 0.0],
                ..Default::default()
            },
            Collider3D {
                shape: "capsule".to_string(),
                half_extents: [0.6, 0.4, 0.0],
                collision_layer: 0x02,
                collision_mask: 0xFFFF_FFFF,
                is_sensor: false,
            },
        ));
        // Layer 4 (0x04): TriMesh at x=6, z=0
        world.spawn((
            NameLabel("TriMeshBlock".to_string()),
            Transform3D {
                translation: [6.0, 1.0, 0.0],
                ..Default::default()
            },
            Collider3D {
                shape: "trimesh".to_string(),
                half_extents: [0.5, 0.5, 0.5],
                collision_layer: 0x04,
                collision_mask: 0xFFFF_FFFF,
                is_sensor: false,
            },
        ));
        // Layer 8 (0x08): Trigger sensor at x=-3, z=0
        world.spawn((
            NameLabel("TriggerZone".to_string()),
            Transform3D {
                translation: [-3.0, 1.0, 0.0],
                ..Default::default()
            },
            Collider3D {
                shape: "box".to_string(),
                half_extents: [0.5, 0.5, 0.5],
                collision_layer: 0x08,
                collision_mask: 0xFFFF_FFFF,
                is_sensor: true,
            },
        ));

        // Step once to populate Rapier broad-phase.
        schedule.run(&mut world);
        assert_eq!(world.resource::<PhysicsMetrics>().active_colliders, 4);

        {
            let mut q = world.resource_mut::<PhysicsRaycastQueue>();
            // 1. Hit BoxWall on layer 0x01
            q.push_request([0.0, 1.0, 4.0], [0.0, 0.0, -1.0], 20.0, 0x01, false);
            // 2. Hit CapsulePillar on layer 0x02
            q.push_request([3.0, 1.0, 4.0], [0.0, 0.0, -1.0], 20.0, 0x02, false);
            // 3. Hit TriMeshBlock on layer 0x04
            q.push_request([6.0, 1.0, 4.0], [0.0, 0.0, -1.0], 20.0, 0x04, false);
            // 4. Exclude sensor -> miss TriggerZone
            q.push_request([-3.0, 1.0, 4.0], [0.0, 0.0, -1.0], 20.0, 0x08, false);
            // 5. Include sensor -> hit TriggerZone
            q.push_request([-3.0, 1.0, 4.0], [0.0, 0.0, -1.0], 20.0, 0x08, true);
            // 6. Wrong layer mask on BoxWall -> miss
            q.push_request([0.0, 1.0, 4.0], [0.0, 0.0, -1.0], 20.0, 0x02, false);
        }

        schedule.run(&mut world);
        let q = world.resource::<PhysicsRaycastQueue>();
        assert_eq!(q.results.len(), 6);
        assert!(q.results[0].hit && q.results[0].entity_name == "BoxWall" && q.results[0].shape == "box");
        assert!((q.results[0].toi - 3.5).abs() < 0.05);
        assert!(q.results[1].hit && q.results[1].entity_name == "CapsulePillar" && q.results[1].shape == "capsule");
        assert!(q.results[2].hit && q.results[2].entity_name == "TriMeshBlock" && q.results[2].shape == "trimesh");
        assert!(!q.results[3].hit, "sensor should be excluded when include_sensors=false");
        assert!(q.results[4].hit && q.results[4].entity_name == "TriggerZone");
        assert!(!q.results[5].hit, "layer mask 0x02 should not hit layer 0x01 box");
        assert_eq!(world.resource::<PhysicsMetrics>().raycast_hits, 4);

        on_unload(&mut world);
        assert!(PHYSICS_STATE.lock().unwrap().is_none());
    }

    #[test]
    fn kinematic_character_climbs_step_and_stops_at_wall() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut world = World::new();
        world.insert_resource(PhysicsMetrics::default());
        world.insert_resource(PhysicsRaycastQueue::default());
        world.insert_resource(PhysicsCollisionQueue::default());
        world.insert_resource(bevy_ecs::message::Messages::<PlaySoundMessage>::default());

        on_load(&mut world);
        let mut schedule = Schedule::default();
        register_systems(&mut schedule);

        // Floor slab at y = [-0.5, 0.0]
        world.spawn((
            NameLabel("Floor".into()),
            Transform3D {
                translation: [0.0, -0.5, 0.0],
                ..Default::default()
            },
            Collider3D {
                shape: "box".into(),
                half_extents: [20.0, 0.5, 20.0],
                ..Default::default()
            },
        ));
        // Climbable step: height 0.25 (top at y=0.25) extending continuously from x=1.0 to x=5.0
        world.spawn((
            NameLabel("LowStep".into()),
            Transform3D {
                translation: [3.0, 0.125, 0.0],
                ..Default::default()
            },
            Collider3D {
                shape: "box".into(),
                half_extents: [2.0, 0.125, 4.0],
                ..Default::default()
            },
        ));
        // High wall: height 2.5 at x in [4.0, 5.0]
        world.spawn((
            NameLabel("TallWall".into()),
            Transform3D {
                translation: [4.5, 1.25, 0.0],
                ..Default::default()
            },
            Collider3D {
                shape: "box".into(),
                half_extents: [0.5, 1.25, 4.0],
                ..Default::default()
            },
        ));

        // Character capsule (radius=0.35, half_height=0.55 => bottom at center_y - 0.90)
        let hero = world
            .spawn((
                NameLabel("Hero".into()),
                Transform3D {
                    translation: [0.0, 0.95, 0.0],
                    ..Default::default()
                },
                CharacterController3D {
                    step_height: 0.35,
                    snap_to_ground_dist: 0.25,
                    ..Default::default()
                },
            ))
            .id();

        // Populate broad-phase first
        schedule.run(&mut world);

        // Walk forward +X across the 0.25m step and into the wall
        for _ in 0..35 {
            world.get_mut::<CharacterController3D>(hero).unwrap().desired_move = [0.2, -0.15, 0.0];
            schedule.run(&mut world);
        }
        let tf = world.get::<Transform3D>(hero).unwrap();
        let cc = world.get::<CharacterController3D>(hero).unwrap();
        assert!(cc.grounded, "character should be grounded on step");
        assert!(
            tf.translation[1] > 1.10,
            "character should have auto-stepped onto y=0.25 platform, center_y={}",
            tf.translation[1]
        );
        assert!(
            tf.translation[0] > 2.0 && tf.translation[0] < 3.70,
            "character should climb step and stop before wall at x=4.0, got x={}",
            tf.translation[0]
        );
        assert_eq!(world.resource::<PhysicsMetrics>().active_characters, 1);

        on_unload(&mut world);
    }

    #[test]
    fn collision_and_sensor_events_emitted_to_queue() {
        let _guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut world = World::new();
        world.insert_resource(PhysicsMetrics::default());
        world.insert_resource(PhysicsRaycastQueue::default());
        world.insert_resource(PhysicsCollisionQueue::default());
        world.insert_resource(bevy_ecs::message::Messages::<PlaySoundMessage>::default());

        on_load(&mut world);
        let mut schedule = Schedule::default();
        register_systems(&mut schedule);

        // Sensor volume at y = 1.2 along the falling path
        world.spawn((
            NameLabel("GateSensor".into()),
            Transform3D {
                translation: [0.0, 1.2, 0.0],
                ..Default::default()
            },
            Collider3D {
                shape: "box".into(),
                half_extents: [1.0, 0.3, 1.0],
                is_sensor: true,
                ..Default::default()
            },
        ));
        // Falling sphere passing through sensor and hitting floor
        world.spawn((
            NameLabel("DropBall".into()),
            Transform3D {
                translation: [0.0, 2.5, 0.0],
                ..Default::default()
            },
            RigidBody3D {
                floor_y: 0.0,
                radius: 0.4,
                ..Default::default()
            },
        ));

        for _ in 0..60 {
            schedule.run(&mut world);
        }
        let cq = world.resource::<PhysicsCollisionQueue>();
        assert!(
            cq.total_sensor_events >= 1,
            "expected sensor enter event, got total={} sensor={}",
            cq.total_events,
            cq.total_sensor_events
        );
        assert!(
            cq.total_events > cq.total_sensor_events,
            "expected solid ground contact event alongside sensor event, got {:?}",
            cq.events
        );

        on_unload(&mut world);
    }
}
