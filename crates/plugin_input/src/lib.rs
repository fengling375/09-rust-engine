//! Hot-pluggable UE-style Enhanced Input plugin (`L1`, cdylib + rlib for ADR-005 static-link).
//!
//! Features:
//! - Priority `InputContextStack` (e.g. `UI(100) > Combat(50) > Exploration(0)`): higher-priority
//!   contexts shadow overlapping keys/buttons cleanly without leaking input underneath.
//! - Configurable deadzone clamping & axis scaling (supports keyboard binary + gamepad analog).
//! - Frame-accurate edge detection (`pressed`, `just_pressed`, `just_released`, `hold_secs`).
//! - Strictly plugin-local context registry cleared deterministically in `on_unload`.

use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use engine_sdk::*;

const FIXED_DT: f32 = 1.0 / 60.0;
const PRESS_THRESHOLD: f32 = 0.25;

#[derive(Debug, Clone, PartialEq)]
pub struct InputBinding {
    pub action: String,
    pub key_or_button: String,
    pub scale: f32,
    pub deadzone: f32,
}

impl InputBinding {
    pub fn apply_deadzone(&self, raw: f32) -> f32 {
        if !raw.is_finite() {
            return 0.0;
        }
        let dz = self.deadzone.clamp(0.0, 0.95);
        let mag = raw.abs();
        if mag <= dz {
            0.0
        } else {
            let remapped = ((mag - dz) / (1.0 - dz)).clamp(0.0, 1.0);
            remapped.copysign(raw) * self.scale
        }
    }
}

#[derive(Debug, Clone)]
pub struct InputContext {
    pub name: String,
    pub priority: i32,
    pub bindings: Vec<InputBinding>,
}

#[derive(Debug, Default)]
pub struct InputContextStack {
    /// Keyed by `(priority, name)` so iteration in reverse visits highest priority first.
    contexts: BTreeMap<(i32, String), Vec<InputBinding>>,
}

impl InputContextStack {
    pub fn with_defaults() -> Self {
        let mut stack = Self::default();
        stack.push_context(
            "Exploration",
            0,
            vec![
                InputBinding {
                    action: "MoveForward".into(),
                    key_or_button: "W".into(),
                    scale: 1.0,
                    deadzone: 0.1,
                },
                InputBinding {
                    action: "MoveForward".into(),
                    key_or_button: "S".into(),
                    scale: -1.0,
                    deadzone: 0.1,
                },
                InputBinding {
                    action: "MoveRight".into(),
                    key_or_button: "D".into(),
                    scale: 1.0,
                    deadzone: 0.1,
                },
                InputBinding {
                    action: "MoveRight".into(),
                    key_or_button: "A".into(),
                    scale: -1.0,
                    deadzone: 0.1,
                },
                InputBinding {
                    action: "Jump".into(),
                    key_or_button: "Space".into(),
                    scale: 1.0,
                    deadzone: 0.1,
                },
                InputBinding {
                    action: "MoveForward".into(),
                    key_or_button: "GamepadLeftY".into(),
                    scale: 1.0,
                    deadzone: 0.2,
                },
            ],
        );
        stack
    }

    pub fn push_context(&mut self, name: impl Into<String>, priority: i32, bindings: Vec<InputBinding>) {
        let name = name.into();
        self.contexts.retain(|(_, n), _| n != &name);
        self.contexts.insert((priority, name), bindings);
    }

    pub fn push_named_preset(&mut self, name: &str) {
        match name {
            "UI" | "ui" => self.push_context(
                "UI",
                100,
                vec![
                    InputBinding {
                        action: "UiNavigateUp".into(),
                        key_or_button: "W".into(),
                        scale: 1.0,
                        deadzone: 0.1,
                    },
                    InputBinding {
                        action: "UiNavigateDown".into(),
                        key_or_button: "S".into(),
                        scale: 1.0,
                        deadzone: 0.1,
                    },
                    InputBinding {
                        action: "UiConfirm".into(),
                        key_or_button: "Space".into(),
                        scale: 1.0,
                        deadzone: 0.1,
                    },
                ],
            ),
            "Combat" | "combat" => self.push_context(
                "Combat",
                50,
                vec![
                    InputBinding {
                        action: "AttackPrimary".into(),
                        key_or_button: "MouseLeft".into(),
                        scale: 1.0,
                        deadzone: 0.05,
                    },
                    InputBinding {
                        action: "Dodge".into(),
                        key_or_button: "Space".into(),
                        scale: 1.0,
                        deadzone: 0.1,
                    },
                ],
            ),
            other => self.push_context(other, 10, Vec::new()),
        }
    }

    pub fn remove_context(&mut self, name: &str) -> bool {
        let before = self.contexts.len();
        self.contexts.retain(|(_, n), _| n != name);
        self.contexts.len() < before
    }

    pub fn top_context_name(&self) -> String {
        self.contexts
            .keys()
            .next_back()
            .map(|(_, n)| n.clone())
            .unwrap_or_else(|| "NONE".to_string())
    }

    /// Evaluate all raw key/axis readings respecting context priority shadowing:
    /// once a higher-priority context claims a `key_or_button`, lower contexts do not receive it.
    pub fn evaluate(&self, raw_axes: &HashMap<String, f32>) -> HashMap<String, f32> {
        let mut claimed_keys: HashMap<&str, i32> = HashMap::new();
        let mut action_vals: HashMap<String, f32> = HashMap::new();

        for ((priority, _), bindings) in self.contexts.iter().rev() {
            for b in bindings {
                // Allow multiple bindings on the same key at the SAME priority, shadow lower priorities.
                if let Some(&claimer_prio) = claimed_keys.get(b.key_or_button.as_str())
                    && claimer_prio > *priority
                {
                    continue;
                }
                claimed_keys.insert(b.key_or_button.as_str(), *priority);
                let raw = raw_axes.get(&b.key_or_button).copied().unwrap_or(0.0);
                let contrib = b.apply_deadzone(raw);
                let entry = action_vals.entry(b.action.clone()).or_insert(0.0);
                *entry = (*entry + contrib).clamp(-1.0, 1.0);
            }
        }
        action_vals
    }
}

static INPUT_STACK: Mutex<Option<InputContextStack>> = Mutex::new(None);

fn enhanced_input_system(mut state: ResMut<EnhancedInputState>) {
    let mut guard = INPUT_STACK.lock().unwrap_or_else(|e| e.into_inner());
    let stack = guard.get_or_insert_with(InputContextStack::with_defaults);

    if !state.pending_context_cmds.is_empty() {
        let cmds = std::mem::take(&mut state.pending_context_cmds);
        for cmd in cmds {
            if let Some(name) = cmd.strip_prefix("push:") {
                stack.push_named_preset(name.trim());
            } else if let Some(name) = cmd.strip_prefix("pop:") {
                stack.remove_context(name.trim());
            }
        }
    }

    let evaluated = stack.evaluate(&state.raw_axes);
    let mut next_actions: HashMap<String, InputActionValue> = HashMap::new();

    for (action, axis_val) in evaluated {
        let prev = state.actions.get(&action).copied().unwrap_or_default();
        let pressed = axis_val.abs() >= PRESS_THRESHOLD;
        let just_pressed = pressed && !prev.pressed;
        let just_released = !pressed && prev.pressed;
        let hold_secs = if pressed {
            prev.hold_secs + FIXED_DT
        } else {
            0.0
        };
        next_actions.insert(
            action,
            InputActionValue {
                axis_value: axis_val,
                pressed,
                just_pressed,
                just_released,
                hold_secs,
            },
        );
    }

    // Preserve just_released for actions that vanished when a context popped.
    for (old_action, prev) in &state.actions {
        if !next_actions.contains_key(old_action) && prev.pressed {
            next_actions.insert(
                old_action.clone(),
                InputActionValue {
                    axis_value: 0.0,
                    pressed: false,
                    just_pressed: false,
                    just_released: true,
                    hold_secs: 0.0,
                },
            );
        }
    }

    state.actions = next_actions;
    state.active_context = stack.top_context_name();
    state.ticks_processed += 1;
}

#[inline(never)]
extern "C-unwind" fn sdk_id() -> StrSlice {
    StrSlice::from_str(SDK_ID)
}

#[inline(never)]
extern "C-unwind" fn name() -> StrSlice {
    StrSlice::from_str("plugin_input")
}

#[inline(never)]
extern "C-unwind" fn vtable_probe(nonce: u64) -> u64 {
    default_vtable_probe(nonce)
}

#[inline(never)]
extern "C-unwind" fn register_types(_registry: &mut bevy_reflect::TypeRegistry) {}

#[inline(never)]
extern "C-unwind" fn on_load(_world: &mut World) {
    *INPUT_STACK.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(InputContextStack::with_defaults());
    println!("[plugin_input] Loaded Enhanced Input context stack (Exploration default)");
}

#[inline(never)]
extern "C-unwind" fn register_systems(schedule: &mut Schedule) {
    schedule.add_systems(hot_system(enhanced_input_system).in_set(EngineSet::PreUpdate));
}

#[inline(never)]
extern "C-unwind" fn on_unload(_world: &mut World) {
    let taken = INPUT_STACK.lock().unwrap_or_else(|e| e.into_inner()).take();
    drop(taken);
    println!("[plugin_input] Unloaded cleanly");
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
    fn deadzone_remaps_and_sanitizes_non_finite() {
        let b = InputBinding {
            action: "Move".into(),
            key_or_button: "StickY".into(),
            scale: 1.0,
            deadzone: 0.2,
        };
        assert_eq!(b.apply_deadzone(0.15), 0.0);
        assert_eq!(b.apply_deadzone(-0.2), 0.0);
        assert_eq!(b.apply_deadzone(f32::NAN), 0.0);
        assert!((b.apply_deadzone(0.6) - 0.5).abs() < 1e-5);
        assert!((b.apply_deadzone(-1.0) - (-1.0)).abs() < 1e-5);
    }

    #[test]
    fn higher_priority_ui_context_shadows_exploration_keys() {
        let mut stack = InputContextStack::with_defaults();
        let mut raw = HashMap::new();
        raw.insert("W".to_string(), 1.0);
        raw.insert("D".to_string(), 1.0);

        let base = stack.evaluate(&raw);
        assert!((base["MoveForward"] - 1.0).abs() < 1e-5);
        assert!((base["MoveRight"] - 1.0).abs() < 1e-5);

        stack.push_named_preset("UI");
        let ui = stack.evaluate(&raw);
        assert!((ui["UiNavigateUp"] - 1.0).abs() < 1e-5);
        assert!(
            !ui.contains_key("MoveForward") || ui["MoveForward"].abs() < 1e-5,
            "UI context must shadow W from Exploration"
        );
        // Unclaimed key D still passes through to Exploration
        assert!((ui["MoveRight"] - 1.0).abs() < 1e-5);

        assert!(stack.remove_context("UI"));
        let restored = stack.evaluate(&raw);
        assert!((restored["MoveForward"] - 1.0).abs() < 1e-5);
    }

    #[test]
    fn opposing_chord_axes_cancel_cleanly() {
        let stack = InputContextStack::with_defaults();
        let mut raw = HashMap::new();
        raw.insert("W".to_string(), 1.0);
        raw.insert("S".to_string(), 1.0);
        let out = stack.evaluate(&raw);
        assert!(out["MoveForward"].abs() < 1e-6);
    }

    #[test]
    fn ecs_system_tracks_just_pressed_hold_and_just_released() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut world = World::new();
        world.insert_resource(EnhancedInputState::default());
        on_load(&mut world);
        let mut schedule = Schedule::default();
        register_systems(&mut schedule);

        // Press Space -> just_pressed = true
        world.resource_mut::<EnhancedInputState>().raw_axes.insert("Space".into(), 1.0);
        schedule.run(&mut world);
        let jump1 = world.resource::<EnhancedInputState>().actions["Jump"];
        assert!(jump1.pressed && jump1.just_pressed && !jump1.just_released);
        assert!(jump1.hold_secs > 0.0);

        // Hold Space -> just_pressed = false, hold_secs grows
        schedule.run(&mut world);
        let jump2 = world.resource::<EnhancedInputState>().actions["Jump"];
        assert!(jump2.pressed && !jump2.just_pressed && jump2.hold_secs > jump1.hold_secs);

        // Release Space -> just_released = true
        world.resource_mut::<EnhancedInputState>().raw_axes.insert("Space".into(), 0.0);
        schedule.run(&mut world);
        let jump3 = world.resource::<EnhancedInputState>().actions["Jump"];
        assert!(!jump3.pressed && jump3.just_released && jump3.hold_secs == 0.0);

        on_unload(&mut world);
        assert!(INPUT_STACK.lock().unwrap().is_none());
    }

    #[test]
    fn runtime_context_commands_push_and_pop_cleanly() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut world = World::new();
        world.insert_resource(EnhancedInputState::default());
        on_load(&mut world);
        let mut schedule = Schedule::default();
        register_systems(&mut schedule);

        {
            let mut st = world.resource_mut::<EnhancedInputState>();
            st.raw_axes.insert("W".into(), 1.0);
            st.pending_context_cmds.push("push:UI".into());
        }
        schedule.run(&mut world);
        {
            let st = world.resource::<EnhancedInputState>();
            assert_eq!(st.active_context, "UI");
            assert!(st.actions["UiNavigateUp"].pressed);
            assert!(!st.actions.get("MoveForward").is_some_and(|v| v.pressed));
        }

        world.resource_mut::<EnhancedInputState>().pending_context_cmds.push("pop:UI".into());
        schedule.run(&mut world);
        {
            let st = world.resource::<EnhancedInputState>();
            assert_eq!(st.active_context, "Exploration");
            assert!(st.actions["MoveForward"].pressed);
            assert!(st.actions["UiNavigateUp"].just_released);
        }

        on_unload(&mut world);
    }

    #[test]
    fn gamepad_analog_deadzone_flows_through_ecs_system() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut world = World::new();
        world.insert_resource(EnhancedInputState::default());
        on_load(&mut world);
        let mut schedule = Schedule::default();
        register_systems(&mut schedule);

        world.resource_mut::<EnhancedInputState>().raw_axes.insert("GamepadLeftY".into(), 0.15);
        schedule.run(&mut world);
        assert_eq!(world.resource::<EnhancedInputState>().actions["MoveForward"].axis_value, 0.0);

        world.resource_mut::<EnhancedInputState>().raw_axes.insert("GamepadLeftY".into(), 0.6);
        schedule.run(&mut world);
        let val = world.resource::<EnhancedInputState>().actions["MoveForward"].axis_value;
        assert!((val - 0.5).abs() < 1e-5, "expected 0.5 after 0.2 deadzone, got {val}");

        on_unload(&mut world);
    }
}
