//! Hot-pluggable UE-style Pure-Rust Behavior Tree & AI Decision Graph plugin (`L1`, cdylib + rlib).
//!
//! Strictly Zero-Lua: strongly typed composable behavior trees (`Selector`, `Sequence`, `Inverter`,
//! `Cooldown`, `Wait`, Blackboard predicates/mutators, `MoveTo` -> `NavAgent3D`, `EmitSound` ->
//! `PlaySoundMessage`) with per-agent blackboard and deterministic `on_unload` cleanup.

use std::collections::HashMap;
use std::sync::Mutex;

use engine_sdk::*;

const FIXED_DT: f32 = 1.0 / 60.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtStatus {
    Success,
    Failure,
    Running,
}

impl BtStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "Success",
            Self::Failure => "Failure",
            Self::Running => "Running",
        }
    }
}

#[derive(Debug, Clone)]
pub enum BtNode {
    Sequence(Vec<BtNode>),
    Selector(Vec<BtNode>),
    Inverter(Box<BtNode>),
    Cooldown {
        id: String,
        secs: f32,
        child: Box<BtNode>,
    },
    CheckFloatLess {
        key: String,
        threshold: f32,
    },
    CheckFloatGreater {
        key: String,
        threshold: f32,
    },
    CheckBool {
        key: String,
        expected: bool,
    },
    SetBool {
        key: String,
        value: bool,
    },
    SetFloat {
        key: String,
        value: f32,
    },
    MoveTo {
        label: String,
        target: [f32; 3],
    },
    EmitSound {
        label: String,
        clip: String,
        volume: f32,
    },
    Wait {
        id: String,
        secs: f32,
    },
}

#[derive(Debug, Clone, Default)]
pub struct Blackboard {
    pub floats: HashMap<String, f32>,
    pub bools: HashMap<String, bool>,
    pub cooldown_ready_at: HashMap<String, f32>,
    pub wait_started_at: HashMap<String, f32>,
}

#[derive(Debug, Default)]
pub struct BtExecOutputs {
    pub move_target: Option<[f32; 3]>,
    pub sounds: Vec<(String, f32)>,
    pub last_action: String,
}

pub fn eval_bt(
    node: &BtNode,
    bb: &mut Blackboard,
    elapsed_secs: f32,
    out: &mut BtExecOutputs,
) -> BtStatus {
    match node {
        BtNode::Sequence(children) => {
            for child in children {
                match eval_bt(child, bb, elapsed_secs, out) {
                    BtStatus::Success => continue,
                    other => return other,
                }
            }
            BtStatus::Success
        }
        BtNode::Selector(children) => {
            for child in children {
                match eval_bt(child, bb, elapsed_secs, out) {
                    BtStatus::Failure => continue,
                    other => return other,
                }
            }
            BtStatus::Failure
        }
        BtNode::Inverter(child) => match eval_bt(child, bb, elapsed_secs, out) {
            BtStatus::Success => BtStatus::Failure,
            BtStatus::Failure => BtStatus::Success,
            BtStatus::Running => BtStatus::Running,
        },
        BtNode::Cooldown { id, secs, child } => {
            let ready_at = bb.cooldown_ready_at.get(id).copied().unwrap_or(f32::NEG_INFINITY);
            if elapsed_secs < ready_at {
                return BtStatus::Failure;
            }
            let st = eval_bt(child, bb, elapsed_secs, out);
            if st == BtStatus::Success {
                bb.cooldown_ready_at.insert(id.clone(), elapsed_secs + secs.max(0.0));
            }
            st
        }
        BtNode::CheckFloatLess { key, threshold } => {
            let v = bb.floats.get(key).copied().unwrap_or(f32::INFINITY);
            if v < *threshold {
                BtStatus::Success
            } else {
                BtStatus::Failure
            }
        }
        BtNode::CheckFloatGreater { key, threshold } => {
            let v = bb.floats.get(key).copied().unwrap_or(f32::NEG_INFINITY);
            if v > *threshold {
                BtStatus::Success
            } else {
                BtStatus::Failure
            }
        }
        BtNode::CheckBool { key, expected } => {
            let v = bb.bools.get(key).copied().unwrap_or(false);
            if v == *expected {
                BtStatus::Success
            } else {
                BtStatus::Failure
            }
        }
        BtNode::SetBool { key, value } => {
            bb.bools.insert(key.clone(), *value);
            BtStatus::Success
        }
        BtNode::SetFloat { key, value } => {
            if value.is_finite() {
                bb.floats.insert(key.clone(), *value);
            }
            BtStatus::Success
        }
        BtNode::MoveTo { label, target } => {
            out.move_target = Some(*target);
            out.last_action = label.clone();
            BtStatus::Success
        }
        BtNode::EmitSound { label, clip, volume } => {
            out.sounds.push((clip.clone(), volume.clamp(0.0, 1.0)));
            out.last_action = label.clone();
            BtStatus::Success
        }
        BtNode::Wait { id, secs } => {
            let start = *bb.wait_started_at.entry(id.clone()).or_insert(elapsed_secs);
            if elapsed_secs - start >= secs.max(0.0) {
                bb.wait_started_at.remove(id);
                BtStatus::Success
            } else {
                BtStatus::Running
            }
        }
    }
}

/// Built-in UE-style guard AI graph:
/// - If `player_dist < 6.0`: emit alert sound (with 2s cooldown) and chase `[2.0, 0.0, 1.5]`.
/// - Otherwise: patrol toward `[-3.0, 0.0, 0.0]`.
pub fn builtin_patrol_and_chase_tree() -> BtNode {
    BtNode::Selector(vec![
        BtNode::Sequence(vec![
            BtNode::CheckFloatLess {
                key: "player_dist".into(),
                threshold: 6.0,
            },
            BtNode::Selector(vec![
                BtNode::Cooldown {
                    id: "alert_cd".into(),
                    secs: 2.0,
                    child: Box::new(BtNode::EmitSound {
                        label: "AlertSound".into(),
                        clip: "ai_alert".into(),
                        volume: 0.8,
                    }),
                },
                BtNode::SetBool {
                    key: "alerted".into(),
                    value: true,
                },
            ]),
            BtNode::MoveTo {
                label: "ChasePlayer".into(),
                target: [2.0, 0.0, 1.5],
            },
        ]),
        BtNode::MoveTo {
            label: "Patrol".into(),
            target: [-3.0, 0.0, 0.0],
        },
    ])
}

struct BehaviorRuntime {
    elapsed_secs: f32,
    graphs: HashMap<String, BtNode>,
    blackboards: HashMap<u64, Blackboard>,
}

impl Default for BehaviorRuntime {
    fn default() -> Self {
        let mut graphs = HashMap::new();
        graphs.insert("patrol_and_chase".to_string(), builtin_patrol_and_chase_tree());
        Self {
            elapsed_secs: 0.0,
            graphs,
            blackboards: HashMap::new(),
        }
    }
}

static BT_RUNTIME: Mutex<Option<BehaviorRuntime>> = Mutex::new(None);

fn behavior_graph_system(
    mut agents: Query<(Entity, &mut BehaviorTreeAgent, Option<&mut NavAgent3D>)>,
    mut bt_metrics: ResMut<BehaviorGraphMetrics>,
    mut sound_writer: MessageWriter<PlaySoundMessage>,
) {
    let mut guard = BT_RUNTIME.lock().unwrap_or_else(|e| e.into_inner());
    let rt = guard.get_or_insert_with(BehaviorRuntime::default);
    rt.elapsed_secs += FIXED_DT;
    let now = rt.elapsed_secs;

    let mut active_agents = 0u32;
    for (entity, mut agent, mut nav_opt) in agents.iter_mut() {
        if !agent.enabled {
            continue;
        }
        active_agents += 1;
        let Some(tree) = rt.graphs.get(&agent.graph_name).cloned() else {
            agent.last_status = "MissingGraph".to_string();
            continue;
        };
        let bb = rt.blackboards.entry(entity.to_bits()).or_default();
        for (k, &v) in &bt_metrics.global_floats {
            bb.floats.insert(k.clone(), v);
        }
        for (k, &v) in &bt_metrics.global_bools {
            bb.bools.insert(k.clone(), v);
        }

        let mut out = BtExecOutputs::default();
        let status = eval_bt(&tree, bb, now, &mut out);
        agent.last_status = status.as_str().to_string();
        if !out.last_action.is_empty() {
            agent.last_action = out.last_action;
            bt_metrics.actions_fired += 1;
        }
        agent.ticks_executed += 1;

        if let Some(target) = out.move_target
            && let Some(ref mut nav) = nav_opt
        {
            nav.target = target;
            nav.arrived = false;
        }
        for (clip, volume) in out.sounds {
            sound_writer.write(PlaySoundMessage {
                clip_name: clip,
                volume,
            });
            bt_metrics.sounds_emitted += 1;
        }
    }
    bt_metrics.active_agents = active_agents;
    bt_metrics.total_ticks += 1;
}

#[inline(never)]
extern "C-unwind" fn sdk_id() -> StrSlice {
    StrSlice::from_str(SDK_ID)
}

#[inline(never)]
extern "C-unwind" fn name() -> StrSlice {
    StrSlice::from_str("plugin_behavior_graph")
}

#[inline(never)]
extern "C-unwind" fn vtable_probe(nonce: u64) -> u64 {
    default_vtable_probe(nonce)
}

#[inline(never)]
extern "C-unwind" fn register_types(_registry: &mut bevy_reflect::TypeRegistry) {}

#[inline(never)]
extern "C-unwind" fn on_load(_world: &mut World) {
    *BT_RUNTIME.lock().unwrap_or_else(|e| e.into_inner()) = Some(BehaviorRuntime::default());
    println!("[plugin_behavior_graph] Loaded pure-Rust Behavior Tree engine (Zero Lua)");
}

#[inline(never)]
extern "C-unwind" fn register_systems(schedule: &mut Schedule) {
    schedule.add_systems(hot_system(behavior_graph_system).in_set(EngineSet::Update));
}

#[inline(never)]
extern "C-unwind" fn on_unload(_world: &mut World) {
    let taken = BT_RUNTIME.lock().unwrap_or_else(|e| e.into_inner()).take();
    drop(taken);
    println!("[plugin_behavior_graph] Unloaded cleanly");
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
    fn sequence_selector_and_inverter_semantics() {
        let mut bb = Blackboard::default();
        bb.bools.insert("armed".into(), false);
        let tree = BtNode::Sequence(vec![
            BtNode::Inverter(Box::new(BtNode::CheckBool {
                key: "armed".into(),
                expected: true,
            })),
            BtNode::SetBool {
                key: "armed".into(),
                value: true,
            },
        ]);
        let mut out = BtExecOutputs::default();
        assert_eq!(eval_bt(&tree, &mut bb, 0.0, &mut out), BtStatus::Success);
        assert_eq!(bb.bools["armed"], true);
        // Second run: armed is now true -> Inverter returns Failure -> Sequence fails
        assert_eq!(eval_bt(&tree, &mut bb, 0.1, &mut out), BtStatus::Failure);
    }

    #[test]
    fn cooldown_blocks_reentry_until_duration_passes() {
        let mut bb = Blackboard::default();
        let node = BtNode::Cooldown {
            id: "bark".into(),
            secs: 2.0,
            child: Box::new(BtNode::EmitSound {
                label: "Bark".into(),
                clip: "bark".into(),
                volume: 0.9,
            }),
        };
        let mut out = BtExecOutputs::default();
        assert_eq!(eval_bt(&node, &mut bb, 1.0, &mut out), BtStatus::Success);
        assert_eq!(out.sounds.len(), 1);
        assert_eq!(eval_bt(&node, &mut bb, 2.5, &mut out), BtStatus::Failure);
        assert_eq!(out.sounds.len(), 1);
        assert_eq!(eval_bt(&node, &mut bb, 3.1, &mut out), BtStatus::Success);
        assert_eq!(out.sounds.len(), 2);
    }

    #[test]
    fn wait_node_returns_running_then_success() {
        let mut bb = Blackboard::default();
        let node = BtNode::Wait {
            id: "pause".into(),
            secs: 0.5,
        };
        let mut out = BtExecOutputs::default();
        assert_eq!(eval_bt(&node, &mut bb, 1.0, &mut out), BtStatus::Running);
        assert_eq!(eval_bt(&node, &mut bb, 1.3, &mut out), BtStatus::Running);
        assert_eq!(eval_bt(&node, &mut bb, 1.6, &mut out), BtStatus::Success);
    }

    #[test]
    fn ecs_guard_switches_patrol_to_chase_and_drives_nav_agent_and_audio() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut world = World::new();
        let mut metrics = BehaviorGraphMetrics::default();
        metrics.global_floats.insert("player_dist".into(), 12.0);
        world.insert_resource(metrics);
        world.insert_resource(bevy_ecs::message::Messages::<PlaySoundMessage>::default());

        let guard = world
            .spawn((
                BehaviorTreeAgent {
                    graph_name: "patrol_and_chase".into(),
                    ..Default::default()
                },
                NavAgent3D::default(),
            ))
            .id();

        on_load(&mut world);
        let mut schedule = Schedule::default();
        register_systems(&mut schedule);

        // Far away -> Patrol
        schedule.run(&mut world);
        assert_eq!(world.get::<BehaviorTreeAgent>(guard).unwrap().last_action, "Patrol");
        assert_eq!(world.get::<NavAgent3D>(guard).unwrap().target, [-3.0, 0.0, 0.0]);
        assert_eq!(world.resource::<BehaviorGraphMetrics>().sounds_emitted, 0);

        // Player enters range (< 6.0) -> AlertSound + ChasePlayer
        world
            .resource_mut::<BehaviorGraphMetrics>()
            .global_floats
            .insert("player_dist".into(), 3.2);
        schedule.run(&mut world);
        assert_eq!(
            world.get::<BehaviorTreeAgent>(guard).unwrap().last_action,
            "ChasePlayer"
        );
        assert_eq!(world.get::<NavAgent3D>(guard).unwrap().target, [2.0, 0.0, 1.5]);
        assert_eq!(world.resource::<BehaviorGraphMetrics>().sounds_emitted, 1);

        // Immediate next tick within 2s cooldown -> still ChasePlayer, no duplicate alert sound
        schedule.run(&mut world);
        assert_eq!(world.resource::<BehaviorGraphMetrics>().sounds_emitted, 1);

        on_unload(&mut world);
        assert!(BT_RUNTIME.lock().unwrap().is_none());
    }
}
