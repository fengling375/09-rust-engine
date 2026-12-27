//! Hot-pluggable UE-style Runtime In-Game HUD / Canvas UI plugin (`L1`, cdylib + rlib).
//!
//! Independent of the desktop `editor_gpui` process: computes responsive anchor-based
//! pixel quads (`Panel`, `ProgressBar`, `Crosshair`, `Label`, `Button`), sorts stably by
//! `z_order`, and supports gamepad/keyboard focus cycling when `plugin_input` is active.

use std::sync::atomic::{AtomicBool, Ordering};

use engine_sdk::*;

static UI_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Resolve a widget's pixel-space rectangle `[x, y, w, h]` for any viewport size.
pub fn resolve_anchor_rect(
    anchor: HudAnchor,
    offset_px: [f32; 2],
    size_px: [f32; 2],
    viewport_w: f32,
    viewport_h: f32,
) -> [f32; 4] {
    let vw = viewport_w.max(1.0);
    let vh = viewport_h.max(1.0);
    let w = if size_px[0].is_finite() { size_px[0].max(0.0) } else { 0.0 };
    let h = if size_px[1].is_finite() { size_px[1].max(0.0) } else { 0.0 };
    let ox = if offset_px[0].is_finite() { offset_px[0] } else { 0.0 };
    let oy = if offset_px[1].is_finite() { offset_px[1] } else { 0.0 };

    let (ax, ay) = match anchor {
        HudAnchor::TopLeft => (0.0, 0.0),
        HudAnchor::TopCenter => ((vw - w) * 0.5, 0.0),
        HudAnchor::TopRight => (vw - w, 0.0),
        HudAnchor::Center => ((vw - w) * 0.5, (vh - h) * 0.5),
        HudAnchor::BottomLeft => (0.0, vh - h),
        HudAnchor::BottomCenter => ((vw - w) * 0.5, vh - h),
        HudAnchor::BottomRight => (vw - w, vh - h),
    };
    [ax + ox, ay + oy, w, h]
}

fn runtime_ui_layout_system(
    mut hud: ResMut<RuntimeHudState>,
    input_opt: Option<Res<EnhancedInputState>>,
) {
    if !UI_ACTIVE.load(Ordering::Acquire) {
        return;
    }

    // 1. Collect focus navigation delta from EnhancedInputState (if plugin_input active) + manual delta.
    let mut nav_delta = hud.focus_nav_delta;
    hud.focus_nav_delta = 0;
    if let Some(input) = input_opt {
        if input.actions.get("UiNavigateDown").is_some_and(|a| a.just_pressed) {
            nav_delta += 1;
        }
        if input.actions.get("UiNavigateUp").is_some_and(|a| a.just_pressed) {
            nav_delta -= 1;
        }
    }

    let button_indices: Vec<usize> = hud
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| n.visible && matches!(n.kind, HudWidgetKind::Button { .. }))
        .map(|(i, _)| i)
        .collect();

    if !button_indices.is_empty() {
        let len = button_indices.len() as isize;
        let cur = (hud.focused_button_index as isize).rem_euclid(len);
        let next = (cur + nav_delta as isize).rem_euclid(len) as usize;
        hud.focused_button_index = next;
        let focused_node_idx = button_indices[next];
        hud.focused_button_id = hud.nodes[focused_node_idx].id.clone();

        for (i, node) in hud.nodes.iter_mut().enumerate() {
            if let HudWidgetKind::Button { ref mut focused, .. } = node.kind {
                *focused = i == focused_node_idx;
            }
        }
    } else {
        hud.focused_button_index = 0;
        hud.focused_button_id.clear();
    }

    // 2. Resolve visible widgets into sorted pixel-space draw quads.
    let vw = hud.viewport_size[0].max(1) as f32;
    let vh = hud.viewport_size[1].max(1) as f32;
    let mut quads = Vec::with_capacity(hud.nodes.len() * 2);

    for node in &hud.nodes {
        if !node.visible {
            continue;
        }
        let rect = resolve_anchor_rect(node.anchor, node.offset_px, node.size_px, vw, vh);
        match &node.kind {
            HudWidgetKind::Panel => {
                quads.push(HudDrawQuad {
                    node_id: node.id.clone(),
                    rect_px: rect,
                    rgba: node.bg_rgba,
                    z_order: node.z_order,
                    text: None,
                });
            }
            HudWidgetKind::ProgressBar { ratio, fill_rgba } => {
                let r = if ratio.is_finite() {
                    ratio.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                quads.push(HudDrawQuad {
                    node_id: format!("{}_bg", node.id),
                    rect_px: rect,
                    rgba: node.bg_rgba,
                    z_order: node.z_order,
                    text: None,
                });
                quads.push(HudDrawQuad {
                    node_id: format!("{}_fill", node.id),
                    rect_px: [rect[0], rect[1], rect[2] * r, rect[3]],
                    rgba: *fill_rgba,
                    z_order: node.z_order + 1,
                    text: None,
                });
            }
            HudWidgetKind::Crosshair { gap_px, arm_px } => {
                let cx = rect[0] + rect[2] * 0.5;
                let cy = rect[1] + rect[3] * 0.5;
                let gap = gap_px.max(1.0);
                let arm = arm_px.max(2.0);
                let thick = 2.0;
                let arms = [
                    ("left", [cx - gap - arm, cy - thick * 0.5, arm, thick]),
                    ("right", [cx + gap, cy - thick * 0.5, arm, thick]),
                    ("top", [cx - thick * 0.5, cy - gap - arm, thick, arm]),
                    ("bottom", [cx - thick * 0.5, cy + gap, thick, arm]),
                ];
                for (dir, r) in arms {
                    quads.push(HudDrawQuad {
                        node_id: format!("{}_{dir}", node.id),
                        rect_px: r,
                        rgba: node.bg_rgba,
                        z_order: node.z_order,
                        text: None,
                    });
                }
            }
            HudWidgetKind::Label { text } => {
                quads.push(HudDrawQuad {
                    node_id: node.id.clone(),
                    rect_px: rect,
                    rgba: node.bg_rgba,
                    z_order: node.z_order,
                    text: Some(text.clone()),
                });
            }
            HudWidgetKind::Button { label, focused } => {
                let color = if *focused {
                    [0.29, 0.53, 0.78, 0.95] // accent steel highlight
                } else {
                    node.bg_rgba
                };
                quads.push(HudDrawQuad {
                    node_id: node.id.clone(),
                    rect_px: rect,
                    rgba: color,
                    z_order: node.z_order,
                    text: Some(label.clone()),
                });
            }
        }
    }

    quads.sort_by_key(|q| q.z_order);
    hud.draw_quads = quads;
    hud.layout_passes += 1;
}

#[inline(never)]
extern "C-unwind" fn sdk_id() -> StrSlice {
    StrSlice::from_str(SDK_ID)
}

#[inline(never)]
extern "C-unwind" fn name() -> StrSlice {
    StrSlice::from_str("plugin_runtime_ui")
}

#[inline(never)]
extern "C-unwind" fn vtable_probe(nonce: u64) -> u64 {
    default_vtable_probe(nonce)
}

#[inline(never)]
extern "C-unwind" fn register_types(_registry: &mut bevy_reflect::TypeRegistry) {}

#[inline(never)]
extern "C-unwind" fn on_load(_world: &mut World) {
    UI_ACTIVE.store(true, Ordering::Release);
    println!("[plugin_runtime_ui] Loaded Runtime HUD / Canvas layout engine");
}

#[inline(never)]
extern "C-unwind" fn register_systems(schedule: &mut Schedule) {
    schedule.add_systems(hot_system(runtime_ui_layout_system).in_set(EngineSet::PostUpdate));
}

#[inline(never)]
extern "C-unwind" fn on_unload(world: &mut World) {
    UI_ACTIVE.store(false, Ordering::Release);
    if let Some(mut hud) = world.get_resource_mut::<RuntimeHudState>() {
        hud.draw_quads.clear();
    }
    println!("[plugin_runtime_ui] Unloaded cleanly");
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
    fn anchor_solver_positions_corners_and_center_accurately() {
        let tl = resolve_anchor_rect(HudAnchor::TopLeft, [16.0, 12.0], [200.0, 24.0], 1920.0, 1080.0);
        assert_eq!(tl, [16.0, 12.0, 200.0, 24.0]);
        let br = resolve_anchor_rect(HudAnchor::BottomRight, [-20.0, -20.0], [100.0, 40.0], 1280.0, 720.0);
        assert_eq!(br, [1160.0, 660.0, 100.0, 40.0]);
        let ctr = resolve_anchor_rect(HudAnchor::Center, [0.0, 0.0], [40.0, 40.0], 1280.0, 720.0);
        assert_eq!(ctr, [620.0, 340.0, 40.0, 40.0]);
    }

    #[test]
    fn progress_bar_clamps_ratio_and_emits_bg_and_fill() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut world = World::new();
        let mut hud = RuntimeHudState::default();
        hud.viewport_size = [1280, 720];
        hud.nodes.push(HudNode {
            id: "hp_bar".into(),
            anchor: HudAnchor::TopLeft,
            offset_px: [20.0, 20.0],
            size_px: [200.0, 18.0],
            bg_rgba: [0.1, 0.1, 0.1, 0.8],
            z_order: 5,
            visible: true,
            kind: HudWidgetKind::ProgressBar {
                ratio: 0.65,
                fill_rgba: [0.2, 0.8, 0.3, 1.0],
            },
        });
        hud.nodes.push(HudNode {
            id: "nan_bar".into(),
            anchor: HudAnchor::TopLeft,
            offset_px: [20.0, 50.0],
            size_px: [100.0, 10.0],
            bg_rgba: [0.1, 0.1, 0.1, 0.8],
            z_order: 5,
            visible: true,
            kind: HudWidgetKind::ProgressBar {
                ratio: f32::NAN,
                fill_rgba: [1.0, 0.0, 0.0, 1.0],
            },
        });
        world.insert_resource(hud);
        on_load(&mut world);
        let mut schedule = Schedule::default();
        register_systems(&mut schedule);
        schedule.run(&mut world);

        let quads = &world.resource::<RuntimeHudState>().draw_quads;
        let fill = quads.iter().find(|q| q.node_id == "hp_bar_fill").unwrap();
        assert!((fill.rect_px[2] - 130.0).abs() < 1e-4);
        let nan_fill = quads.iter().find(|q| q.node_id == "nan_bar_fill").unwrap();
        assert_eq!(nan_fill.rect_px[2], 0.0);
        on_unload(&mut world);
    }

    #[test]
    fn crosshair_emits_four_symmetric_reticle_arms() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut world = World::new();
        let mut hud = RuntimeHudState::default();
        hud.viewport_size = [1000, 800];
        hud.nodes.push(HudNode {
            id: "reticle".into(),
            anchor: HudAnchor::Center,
            offset_px: [0.0, 0.0],
            size_px: [0.0, 0.0],
            bg_rgba: [1.0, 1.0, 1.0, 0.9],
            z_order: 20,
            visible: true,
            kind: HudWidgetKind::Crosshair {
                gap_px: 4.0,
                arm_px: 10.0,
            },
        });
        world.insert_resource(hud);
        on_load(&mut world);
        let mut schedule = Schedule::default();
        register_systems(&mut schedule);
        schedule.run(&mut world);

        let quads = &world.resource::<RuntimeHudState>().draw_quads;
        assert_eq!(quads.len(), 4);
        assert!(quads.iter().any(|q| q.node_id == "reticle_left" && (q.rect_px[0] - 486.0).abs() < 1e-4));
        assert!(quads.iter().any(|q| q.node_id == "reticle_right" && (q.rect_px[0] - 504.0).abs() < 1e-4));
        on_unload(&mut world);
    }

    #[test]
    fn z_order_sorting_and_visibility_culling() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut world = World::new();
        let mut hud = RuntimeHudState::default();
        hud.nodes.push(HudNode {
            id: "front".into(),
            anchor: HudAnchor::TopLeft,
            offset_px: [0.0, 0.0],
            size_px: [10.0, 10.0],
            bg_rgba: [1.0; 4],
            z_order: 50,
            visible: true,
            kind: HudWidgetKind::Panel,
        });
        hud.nodes.push(HudNode {
            id: "hidden".into(),
            anchor: HudAnchor::TopLeft,
            offset_px: [0.0, 0.0],
            size_px: [10.0, 10.0],
            bg_rgba: [1.0; 4],
            z_order: 1,
            visible: false,
            kind: HudWidgetKind::Panel,
        });
        hud.nodes.push(HudNode {
            id: "back".into(),
            anchor: HudAnchor::TopLeft,
            offset_px: [0.0, 0.0],
            size_px: [10.0, 10.0],
            bg_rgba: [1.0; 4],
            z_order: 10,
            visible: true,
            kind: HudWidgetKind::Panel,
        });
        world.insert_resource(hud);
        on_load(&mut world);
        let mut schedule = Schedule::default();
        register_systems(&mut schedule);
        schedule.run(&mut world);

        let ids: Vec<&str> = world
            .resource::<RuntimeHudState>()
            .draw_quads
            .iter()
            .map(|q| q.node_id.as_str())
            .collect();
        assert_eq!(ids, vec!["back", "front"]);
        on_unload(&mut world);
    }

    #[test]
    fn input_navigation_cycles_button_focus_and_highlights() {
        let _g = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut world = World::new();
        let mut hud = RuntimeHudState::default();
        for (id, label) in [("btn_play", "继续游戏"), ("btn_opts", "设置"), ("btn_quit", "退出")] {
            hud.nodes.push(HudNode {
                id: id.into(),
                anchor: HudAnchor::Center,
                offset_px: [0.0, 0.0],
                size_px: [180.0, 36.0],
                bg_rgba: [0.15, 0.16, 0.18, 0.9],
                z_order: 10,
                visible: true,
                kind: HudWidgetKind::Button {
                    label: label.into(),
                    focused: false,
                },
            });
        }
        world.insert_resource(hud);
        let mut input = EnhancedInputState::default();
        input.actions.insert(
            "UiNavigateDown".into(),
            InputActionValue {
                axis_value: 1.0,
                pressed: true,
                just_pressed: true,
                just_released: false,
                hold_secs: 0.016,
            },
        );
        world.insert_resource(input);

        on_load(&mut world);
        let mut schedule = Schedule::default();
        register_systems(&mut schedule);
        schedule.run(&mut world);
        assert_eq!(world.resource::<RuntimeHudState>().focused_button_id, "btn_opts");

        // Navigate down twice more -> wraps from btn_quit back to btn_play
        schedule.run(&mut world);
        assert_eq!(world.resource::<RuntimeHudState>().focused_button_id, "btn_quit");
        schedule.run(&mut world);
        assert_eq!(world.resource::<RuntimeHudState>().focused_button_id, "btn_play");

        on_unload(&mut world);
        assert!(world.resource::<RuntimeHudState>().draw_quads.is_empty());
    }
}
