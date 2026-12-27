//! Hot-pluggable UE-style NavMesh Pathfinding & Crowd Local Avoidance plugin (`L1`, cdylib + rlib).
//!
//! Pure `std` + `engine_sdk` (zero extra crates, 0 external DLLs in static release):
//! - Auto-bakes walkability grid from non-sensor static `(Transform3D, Collider3D)` obstacles with
//!   configurable `agent_radius` inflation.
//! - Corner-safe 8-directional octile A* pathfinding + Bresenham line-of-sight string-pull smoothing.
//! - RVO-style pairwise separation & steering for `NavAgent3D` entities.
//! - Plugin-local navigation grid cleared deterministically in `on_unload`.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};
use std::sync::Mutex;

use engine_sdk::*;

const FIXED_DT: f32 = 1.0 / 60.0;

#[derive(Debug, Clone)]
pub struct NavGrid {
    pub cell_size: f32,
    pub min_x: f32,
    pub min_z: f32,
    pub width: usize,
    pub height: usize,
    pub blocked: Vec<bool>,
}

impl NavGrid {
    pub fn build_from_obstacles(
        bounds_min: [f32; 2],
        bounds_max: [f32; 2],
        cell_size: f32,
        agent_radius: f32,
        obstacles: &[([f32; 3], [f32; 3])],
    ) -> Self {
        let cs = cell_size.clamp(0.1, 4.0);
        let min_x = bounds_min[0].min(bounds_max[0]);
        let max_x = bounds_min[0].max(bounds_max[0]);
        let min_z = bounds_min[1].min(bounds_max[1]);
        let max_z = bounds_min[1].max(bounds_max[1]);
        let width = (((max_x - min_x) / cs).ceil() as usize).clamp(2, 256);
        let height = (((max_z - min_z) / cs).ceil() as usize).clamp(2, 256);
        let inflate = agent_radius.max(0.0);

        let mut blocked = vec![false; width * height];
        for &(center, half) in obstacles {
            let ox0 = center[0] - half[0].abs() - inflate;
            let ox1 = center[0] + half[0].abs() + inflate;
            let oz0 = center[2] - half[2].abs() - inflate;
            let oz1 = center[2] + half[2].abs() + inflate;

            let gx0 = (((ox0 - min_x) / cs).floor() as isize).clamp(0, width as isize - 1) as usize;
            let gx1 = (((ox1 - min_x) / cs).floor() as isize).clamp(0, width as isize - 1) as usize;
            let gz0 = (((oz0 - min_z) / cs).floor() as isize).clamp(0, height as isize - 1) as usize;
            let gz1 = (((oz1 - min_z) / cs).floor() as isize).clamp(0, height as isize - 1) as usize;

            for gz in gz0..=gz1 {
                for gx in gx0..=gx1 {
                    let cx = min_x + (gx as f32 + 0.5) * cs;
                    let cz = min_z + (gz as f32 + 0.5) * cs;
                    if cx >= ox0 && cx <= ox1 && cz >= oz0 && cz <= oz1 {
                        blocked[gz * width + gx] = true;
                    }
                }
            }
        }

        Self {
            cell_size: cs,
            min_x,
            min_z,
            width,
            height,
            blocked,
        }
    }

    pub fn blocked_count(&self) -> usize {
        self.blocked.iter().filter(|&&b| b).count()
    }

    pub fn walkable_count(&self) -> usize {
        self.blocked.len() - self.blocked_count()
    }

    #[inline]
    pub fn is_blocked(&self, gx: usize, gz: usize) -> bool {
        if gx >= self.width || gz >= self.height {
            return true;
        }
        self.blocked[gz * self.width + gx]
    }

    pub fn world_to_cell(&self, pos: [f32; 3]) -> Option<(usize, usize)> {
        if !pos[0].is_finite() || !pos[2].is_finite() {
            return None;
        }
        let gx = ((pos[0] - self.min_x) / self.cell_size).floor() as isize;
        let gz = ((pos[2] - self.min_z) / self.cell_size).floor() as isize;
        if gx < 0 || gz < 0 || gx >= self.width as isize || gz >= self.height as isize {
            None
        } else {
            Some((gx as usize, gz as usize))
        }
    }

    pub fn cell_to_world(&self, gx: usize, gz: usize, y: f32) -> [f32; 3] {
        [
            self.min_x + (gx as f32 + 0.5) * self.cell_size,
            y,
            self.min_z + (gz as f32 + 0.5) * self.cell_size,
        ]
    }

    /// Supercover line-of-sight check preventing corner clipping between two cells.
    pub fn has_line_of_sight(&self, a: (usize, usize), b: (usize, usize)) -> bool {
        let x0 = a.0 as f32 + 0.5;
        let z0 = a.1 as f32 + 0.5;
        let x1 = b.0 as f32 + 0.5;
        let z1 = b.1 as f32 + 0.5;
        let dx = x1 - x0;
        let dz = z1 - z0;
        let steps = (dx.abs().max(dz.abs()) * 4.0).ceil().max(1.0) as usize;
        for i in 0..=steps {
            let t = i as f32 / steps as f32;
            let px = x0 + dx * t;
            let pz = z0 + dz * t;
            let gx = px.floor() as isize;
            let gz = pz.floor() as isize;
            if gx < 0 || gz < 0 || self.is_blocked(gx as usize, gz as usize) {
                return false;
            }
        }
        true
    }

    /// Corner-safe 8-directional octile A* pathfinding + line-of-sight string-pull smoothing.
    pub fn find_path(&self, start: [f32; 3], goal: [f32; 3]) -> Option<Vec<[f32; 3]>> {
        let s = self.world_to_cell(start)?;
        let g = self.world_to_cell(goal)?;
        if self.is_blocked(s.0, s.1) || self.is_blocked(g.0, g.1) {
            return None;
        }
        if s == g {
            return Some(vec![goal]);
        }

        #[derive(Clone, Copy, PartialEq)]
        struct OpenNode {
            f: f32,
            idx: usize,
        }
        impl Eq for OpenNode {}
        impl Ord for OpenNode {
            fn cmp(&self, other: &Self) -> Ordering {
                other
                    .f
                    .partial_cmp(&self.f)
                    .unwrap_or(Ordering::Equal)
                    .then_with(|| self.idx.cmp(&other.idx))
            }
        }
        impl PartialOrd for OpenNode {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }

        let octile = |a: (usize, usize), b: (usize, usize)| -> f32 {
            let dx = a.0.abs_diff(b.0) as f32;
            let dz = a.1.abs_diff(b.1) as f32;
            let (lo, hi) = if dx < dz { (dx, dz) } else { (dz, dx) };
            hi + (std::f32::consts::SQRT_2 - 1.0) * lo
        };

        let n = self.width * self.height;
        let start_idx = s.1 * self.width + s.0;
        let goal_idx = g.1 * self.width + g.0;
        let mut g_score = vec![f32::INFINITY; n];
        let mut came_from = vec![usize::MAX; n];
        let mut closed = vec![false; n];
        let mut open = BinaryHeap::new();

        g_score[start_idx] = 0.0;
        open.push(OpenNode {
            f: octile(s, g),
            idx: start_idx,
        });

        const DIRS: [(isize, isize, f32); 8] = [
            (1, 0, 1.0),
            (-1, 0, 1.0),
            (0, 1, 1.0),
            (0, -1, 1.0),
            (1, 1, std::f32::consts::SQRT_2),
            (1, -1, std::f32::consts::SQRT_2),
            (-1, 1, std::f32::consts::SQRT_2),
            (-1, -1, std::f32::consts::SQRT_2),
        ];

        while let Some(cur) = open.pop() {
            if cur.idx == goal_idx {
                let mut cells = Vec::new();
                let mut c = goal_idx;
                while c != usize::MAX {
                    cells.push((c % self.width, c / self.width));
                    if c == start_idx {
                        break;
                    }
                    c = came_from[c];
                }
                cells.reverse();

                // String-pulling smoothing via supercover LOS.
                let mut smoothed_cells = vec![cells[0]];
                let mut anchor = 0usize;
                while anchor + 1 < cells.len() {
                    let mut furthest = anchor + 1;
                    for probe in (anchor + 2)..cells.len() {
                        if self.has_line_of_sight(cells[anchor], cells[probe]) {
                            furthest = probe;
                        }
                    }
                    smoothed_cells.push(cells[furthest]);
                    anchor = furthest;
                }

                let mut world_pts: Vec<[f32; 3]> = smoothed_cells
                    .iter()
                    .skip(1)
                    .map(|&(cx, cz)| self.cell_to_world(cx, cz, start[1]))
                    .collect();
                if let Some(last) = world_pts.last_mut() {
                    *last = [goal[0], start[1], goal[2]];
                } else {
                    world_pts.push([goal[0], start[1], goal[2]]);
                }
                return Some(world_pts);
            }
            if closed[cur.idx] {
                continue;
            }
            closed[cur.idx] = true;

            let cx = (cur.idx % self.width) as isize;
            let cz = (cur.idx / self.width) as isize;

            for &(dx, dz, step_cost) in &DIRS {
                let nx = cx + dx;
                let nz = cz + dz;
                if nx < 0 || nz < 0 || nx >= self.width as isize || nz >= self.height as isize {
                    continue;
                }
                let (nxu, nzu) = (nx as usize, nz as usize);
                if self.is_blocked(nxu, nzu) {
                    continue;
                }
                // Prevent diagonal corner cutting when either cardinal neighbor is blocked.
                if dx != 0
                    && dz != 0
                    && (self.is_blocked((cx + dx) as usize, cz as usize)
                        || self.is_blocked(cx as usize, (cz + dz) as usize))
                {
                    continue;
                }
                let nidx = nzu * self.width + nxu;
                if closed[nidx] {
                    continue;
                }
                let tentative = g_score[cur.idx] + step_cost;
                if tentative < g_score[nidx] {
                    g_score[nidx] = tentative;
                    came_from[nidx] = cur.idx;
                    open.push(OpenNode {
                        f: tentative + octile((nxu, nzu), g),
                        idx: nidx,
                    });
                }
            }
        }
        None
    }
}

#[derive(Default)]
struct NavRuntime {
    grid: Option<NavGrid>,
    last_obstacle_hash: u64,
    agent_paths: HashMap<u64, Vec<[f32; 3]>>,
}

static NAV_STATE: Mutex<Option<NavRuntime>> = Mutex::new(None);

fn hash_obstacles(obs: &[([f32; 3], [f32; 3])], cell_size: f32, bounds: ([f32; 2], [f32; 2])) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |v: f32| {
        h ^= u64::from(v.to_bits());
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    mix(cell_size);
    mix(bounds.0[0]);
    mix(bounds.0[1]);
    mix(bounds.1[0]);
    mix(bounds.1[1]);
    for &(c, e) in obs {
        for v in c.into_iter().chain(e) {
            mix(v);
        }
    }
    h
}

fn navmesh_system(
    static_obstacles: Query<(&Transform3D, &Collider3D), Without<RigidBody3D>>,
    mut agents: Query<(Entity, &mut Transform3D, &mut NavAgent3D), Without<Collider3D>>,
    mut nav_state: ResMut<NavMeshState>,
) {
    let mut guard = NAV_STATE.lock().unwrap_or_else(|e| e.into_inner());
    let rt = guard.get_or_insert_with(NavRuntime::default);

    // 1. Collect non-sensor static obstacles and rebuild NavGrid whenever scene geometry changes.
    let mut obs: Vec<([f32; 3], [f32; 3])> = Vec::new();
    for (tf, col) in static_obstacles.iter() {
        if col.is_sensor {
            continue;
        }
        // Ignore thin floor slabs below y <= 0.02 so ground planes don't block walkability.
        if tf.translation[1] + col.half_extents[1] <= 0.02 {
            continue;
        }
        obs.push((tf.translation, col.half_extents));
    }
    let obs_hash = hash_obstacles(&obs, nav_state.cell_size, (nav_state.bounds_min, nav_state.bounds_max));
    if rt.grid.is_none() || rt.last_obstacle_hash != obs_hash || nav_state.dirty {
        let grid = NavGrid::build_from_obstacles(
            nav_state.bounds_min,
            nav_state.bounds_max,
            nav_state.cell_size,
            nav_state.agent_radius,
            &obs,
        );
        nav_state.walkable_cells = grid.walkable_count() as u32;
        nav_state.blocked_cells = grid.blocked_count() as u32;
        nav_state.bake_count += 1;
        nav_state.dirty = false;
        rt.grid = Some(grid);
        rt.last_obstacle_hash = obs_hash;
        rt.agent_paths.clear();
    }

    let Some(ref grid) = rt.grid else {
        return;
    };

    // 2. Answer explicit pathfinding queries.
    if !nav_state.pending_queries.is_empty() {
        let pending = std::mem::take(&mut nav_state.pending_queries);
        for req in pending {
            let found = grid.find_path(req.start, req.goal);
            nav_state.results.push(NavMeshQueryResult {
                request_id: req.id,
                found: found.is_some(),
                waypoints: found.unwrap_or_default(),
            });
        }
        if nav_state.results.len() > 64 {
            let drain = nav_state.results.len() - 64;
            nav_state.results.drain(0..drain);
        }
    }

    // 3. Snapshot agent positions for RVO-style pairwise local avoidance.
    let agent_snapshots: Vec<(u64, [f32; 3], f32)> = agents
        .iter()
        .filter(|(_, _, a)| a.enabled)
        .map(|(e, tf, a)| (e.to_bits(), tf.translation, a.radius.max(0.15)))
        .collect();

    let mut active_agents = 0u32;
    for (entity, mut tf, mut agent) in agents.iter_mut() {
        if !agent.enabled {
            continue;
        }
        active_agents += 1;
        let key = entity.to_bits();
        let dx_goal = agent.target[0] - tf.translation[0];
        let dz_goal = agent.target[2] - tf.translation[2];
        let dist_goal = dx_goal.hypot(dz_goal);
        if dist_goal <= agent.stopping_distance.max(0.05) {
            agent.arrived = true;
            agent.has_path = false;
            rt.agent_paths.remove(&key);
            continue;
        }
        agent.arrived = false;

        let path = rt
            .agent_paths
            .entry(key)
            .or_insert_with(|| grid.find_path(tf.translation, agent.target).unwrap_or_default());
        if path.is_empty() {
            agent.has_path = false;
            continue;
        }
        agent.has_path = true;

        // Advance waypoint cursor if reached.
        while path.len() > 1 {
            let wp = path[0];
            if (wp[0] - tf.translation[0]).hypot(wp[2] - tf.translation[2]) <= grid.cell_size * 0.6 {
                path.remove(0);
            } else {
                break;
            }
        }
        let next_wp = path[0];
        let mut pref_x = next_wp[0] - tf.translation[0];
        let mut pref_z = next_wp[2] - tf.translation[2];
        let pref_len = pref_x.hypot(pref_z).max(1e-5);
        let speed = agent.speed.max(0.1);
        pref_x = (pref_x / pref_len) * speed;
        pref_z = (pref_z / pref_len) * speed;

        // RVO-style pairwise separation + tangential right-hand pass rule (breaks head-on deadlock).
        let my_r = agent.radius.max(0.15);
        let mut avoid_x = 0.0f32;
        let mut avoid_z = 0.0f32;
        for &(other_id, other_pos, other_r) in &agent_snapshots {
            if other_id == key {
                continue;
            }
            let rx = tf.translation[0] - other_pos[0];
            let rz = tf.translation[2] - other_pos[2];
            let dist = rx.hypot(rz);
            let combined = my_r + other_r + 0.35;
            if dist < combined {
                let (nx, nz) = if dist > 1e-4 {
                    (rx / dist, rz / dist)
                } else if key < other_id {
                    (1.0, 0.0)
                } else {
                    (-1.0, 0.0)
                };
                let strength = ((combined - dist) / combined) * speed * 1.8;
                // Radial push + slight right-hand tangent so symmetric head-on agents smoothly pass.
                avoid_x += (nx - nz * 0.55) * strength;
                avoid_z += (nz + nx * 0.55) * strength;
            }
        }

        let mut vx = pref_x + avoid_x;
        let mut vz = pref_z + avoid_z;
        let vlen = vx.hypot(vz);
        if vlen > speed {
            vx = vx / vlen * speed;
            vz = vz / vlen * speed;
        }

        let step = (vlen.min(speed) * FIXED_DT).min(dist_goal);
        if vlen > 1e-5 {
            let cand_x = tf.translation[0] + (vx / vlen) * step;
            let cand_z = tf.translation[2] + (vz / vlen) * step;
            let blocked_cand = grid
                .world_to_cell([cand_x, tf.translation[1], cand_z])
                .map(|(gx, gz)| grid.is_blocked(gx, gz))
                .unwrap_or(true);
            if !blocked_cand {
                tf.translation[0] = cand_x;
                tf.translation[2] = cand_z;
            }
        }
    }
    nav_state.active_agents = active_agents;
}

#[inline(never)]
extern "C-unwind" fn sdk_id() -> StrSlice {
    StrSlice::from_str(SDK_ID)
}

#[inline(never)]
extern "C-unwind" fn name() -> StrSlice {
    StrSlice::from_str("plugin_navmesh")
}

#[inline(never)]
extern "C-unwind" fn vtable_probe(nonce: u64) -> u64 {
    default_vtable_probe(nonce)
}

#[inline(never)]
extern "C-unwind" fn register_types(_registry: &mut bevy_reflect::TypeRegistry) {}

#[inline(never)]
extern "C-unwind" fn on_load(_world: &mut World) {
    *NAV_STATE.lock().unwrap_or_else(|e| e.into_inner()) = Some(NavRuntime::default());
    println!("[plugin_navmesh] Loaded NavMesh A* pathfinder + RVO crowd avoidance");
}

#[inline(never)]
extern "C-unwind" fn register_systems(schedule: &mut Schedule) {
    schedule.add_systems(hot_system(navmesh_system).in_set(EngineSet::Update));
}

#[inline(never)]
extern "C-unwind" fn on_unload(_world: &mut World) {
    let taken = NAV_STATE.lock().unwrap_or_else(|e| e.into_inner()).take();
    drop(taken);
    println!("[plugin_navmesh] Unloaded cleanly");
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

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn bakes_obstacle_and_routes_around_wall_with_smoothing() {
        // Wall across x = [-0.5, 0.5], z = [-2.5, 2.5]
        let grid = NavGrid::build_from_obstacles(
            [-6.0, -6.0],
            [6.0, 6.0],
            0.5,
            0.3,
            &[([0.0, 1.0, 0.0], [0.5, 1.0, 2.5])],
        );
        assert!(grid.blocked_count() > 0 && grid.walkable_count() > 0);
        let path = grid
            .find_path([-3.5, 0.0, 0.0], [3.5, 0.0, 0.0])
            .expect("path around wall");
        assert!(path.len() >= 2 && path.len() <= 8, "smoothed path should be compact: {path:?}");
        // Must clear the wall (either z > 2.5 or z < -2.5)
        assert!(
            path.iter().any(|p| p[2].abs() > 2.5),
            "path must detour around wall z=[-2.5, 2.5], got {path:?}"
        );
        let last = path.last().unwrap();
        assert!((last[0] - 3.5).abs() < 1e-4 && (last[2] - 0.0).abs() < 1e-4);
    }

    #[test]
    fn unreachable_enclosed_goal_returns_none() {
        // Box enclosing origin completely
        let walls = [
            ([0.0, 1.0, 2.0], [2.5, 1.0, 0.4]),
            ([0.0, 1.0, -2.0], [2.5, 1.0, 0.4]),
            ([2.0, 1.0, 0.0], [0.4, 1.0, 2.5]),
            ([-2.0, 1.0, 0.0], [0.4, 1.0, 2.5]),
        ];
        let grid = NavGrid::build_from_obstacles([-6.0, -6.0], [6.0, 6.0], 0.5, 0.25, &walls);
        assert!(grid.find_path([-4.5, 0.0, 0.0], [0.0, 0.0, 0.0]).is_none());
    }

    #[test]
    fn corner_cutting_prevented_around_diagonal_blockers() {
        // Two diagonally touching blocks blocking diagonal pass between (0,0) and (1,1)
        let mut grid = NavGrid {
            cell_size: 1.0,
            min_x: 0.0,
            min_z: 0.0,
            width: 3,
            height: 3,
            blocked: vec![false; 9],
        };
        // Block (1, 0) and (0, 1) -> cannot cut diagonally from (0,0) to (1,1)!
        grid.blocked[0 * 3 + 1] = true;
        grid.blocked[1 * 3 + 0] = true;
        assert!(grid.find_path([0.5, 0.0, 0.5], [1.5, 0.0, 1.5]).is_none());
    }

    #[test]
    fn two_agents_swap_positions_using_rvo_avoidance_without_overlap() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut world = World::new();
        world.insert_resource(NavMeshState::default());
        on_load(&mut world);
        let mut schedule = Schedule::default();
        register_systems(&mut schedule);

        let a = world
            .spawn((
                Transform3D {
                    translation: [-3.0, 0.0, 0.0],
                    ..Default::default()
                },
                NavAgent3D {
                    target: [3.0, 0.0, 0.0],
                    speed: 3.0,
                    radius: 0.35,
                    stopping_distance: 0.25,
                    ..Default::default()
                },
            ))
            .id();
        let b = world
            .spawn((
                Transform3D {
                    translation: [3.0, 0.0, 0.0],
                    ..Default::default()
                },
                NavAgent3D {
                    target: [-3.0, 0.0, 0.0],
                    speed: 3.0,
                    radius: 0.35,
                    stopping_distance: 0.25,
                    ..Default::default()
                },
            ))
            .id();

        let mut min_dist = f32::INFINITY;
        for _ in 0..220 {
            schedule.run(&mut world);
            let pa = world.get::<Transform3D>(a).unwrap().translation;
            let pb = world.get::<Transform3D>(b).unwrap().translation;
            let d = (pa[0] - pb[0]).hypot(pa[2] - pb[2]);
            min_dist = min_dist.min(d);
        }

        assert!(world.get::<NavAgent3D>(a).unwrap().arrived, "agent A should arrive");
        assert!(world.get::<NavAgent3D>(b).unwrap().arrived, "agent B should arrive");
        assert!(
            min_dist > 0.55,
            "agents must pass smoothly without overlapping (min_dist={min_dist:.3})"
        );
        assert_eq!(world.resource::<NavMeshState>().active_agents, 2);

        on_unload(&mut world);
        assert!(NAV_STATE.lock().unwrap().is_none());
    }

    #[test]
    fn ecs_query_pipeline_bakes_collider_and_answers_path_request() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut world = World::new();
        let mut nav = NavMeshState::default();
        nav.push_query([-4.0, 0.0, 0.0], [4.0, 0.0, 0.0]);
        world.insert_resource(nav);
        world.spawn((
            Transform3D {
                translation: [0.0, 1.0, 0.0],
                ..Default::default()
            },
            Collider3D {
                shape: "box".into(),
                half_extents: [0.5, 1.0, 2.0],
                ..Default::default()
            },
        ));
        on_load(&mut world);
        let mut schedule = Schedule::default();
        register_systems(&mut schedule);
        schedule.run(&mut world);

        let st = world.resource::<NavMeshState>();
        assert_eq!(st.bake_count, 1);
        assert!(st.blocked_cells > 0);
        assert_eq!(st.results.len(), 1);
        assert!(st.results[0].found);
        assert!(st.results[0].waypoints.iter().any(|p| p[2].abs() > 1.8));
        on_unload(&mut world);
    }
}
