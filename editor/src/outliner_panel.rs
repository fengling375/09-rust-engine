use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::mpsc::Sender;

use engine_ipc::EditorRequest;
use gpui::{
    AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, rgb,
};

use crate::i18n::{I18nCatalog, MsgKey};
use crate::ipc_client::IpcSnapshot;
use crate::theme;
use crate::workspace_state::{SelectionMode, SelectionSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutlinerFilter {
    All,
    Scene,
    Sim,
}

fn kind_badge(kind: &str) -> (&'static str, u32) {
    match kind {
        "mesh" | "orb" => ("MESH", theme::ACCENT_STEEL),
        "camera" => ("CAM", theme::STATUS_OK),
        "light" => ("SUN", theme::STATUS_WARN),
        "point_light" => ("PLT", theme::STATUS_WARN),
        "grid" => ("GRID", theme::TEXT_MUTED),
        "audio" => ("SND", 0xA882D6),
        _ => ("SIM", theme::TEXT_DIM),
    }
}

fn hierarchy_depth(entities: &[engine_ipc::EntitySummary], start_parent: Option<&str>) -> usize {
    let mut depth = 0usize;
    let mut cur = start_parent;
    while let Some(pname) = cur {
        if depth >= 4 || pname.is_empty() {
            break;
        }
        depth += 1;
        cur = entities
            .iter()
            .find(|e| e.name == pname)
            .and_then(|e| e.parent_name.as_deref());
    }
    depth
}

pub fn render_outliner_panel(
    snap: &IpcSnapshot,
    filter_cell: &Rc<Cell<OutlinerFilter>>,
    selection: &Rc<RefCell<SelectionSet>>,
    i18n: &I18nCatalog,
    tx: &Sender<EditorRequest>,
) -> AnyElement {
    let active_filter = filter_cell.get();
    let total = if snap.scene.total_entities > 0 {
        snap.scene.total_entities
    } else {
        snap.telemetry.entity_count
    };

    let tab = |id: &'static str, label: String, target: OutlinerFilter| {
        let is_active = active_filter == target;
        let fc = Rc::clone(filter_cell);
        div()
            .id(id)
            .px(px(8.0))
            .h(px(20.0))
            .flex()
            .items_center()
            .rounded(px(3.0))
            .bg(rgb(if is_active {
                theme::ACCENT_TINT_BG
            } else {
                theme::BG_INPUT
            }))
            .border_1()
            .border_color(rgb(if is_active {
                theme::ACCENT_STEEL
            } else {
                theme::BORDER_HAIRLINE
            }))
            .text_color(rgb(if is_active {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_MUTED
            }))
            .text_size(px(10.0))
            .font_weight(FontWeight::MEDIUM)
            .cursor_pointer()
            .whitespace_nowrap()
            .hover(|s| s.bg(rgb(theme::BG_HOVER)))
            .on_click(move |_, _, _| {
                fc.set(target);
            })
            .child(label)
    };

    let mut rows_col = div()
        .id("outliner_rows")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col();

    let selected_bits = snap.scene.selected_entity_bits;
    let sel_snapshot = selection.borrow().clone();
    let multi_sel_count = sel_snapshot.len();
    let mut shown = 0usize;

    for (idx, ent) in snap.scene.featured_entities.iter().enumerate() {
        let passes = match active_filter {
            OutlinerFilter::All => true,
            OutlinerFilter::Scene => ent.kind != "sim",
            OutlinerFilter::Sim => ent.kind == "sim",
        };
        if !passes {
            continue;
        }
        shown += 1;

        let is_primary =
            sel_snapshot.primary == Some(ent.entity_bits) || ent.entity_bits == selected_bits;
        let is_secondary = !is_primary && sel_snapshot.contains(ent.entity_bits);
        let (tag, tag_color) = kind_badge(&ent.kind);
        let bits = ent.entity_bits;
        let vis = ent.visible;
        let tx_select = tx.clone();
        let tx_vis = tx.clone();
        let sel_click = Rc::clone(selection);
        let row_bg = if is_primary {
            theme::ACCENT_TINT_BG
        } else if is_secondary {
            0x232a36
        } else {
            theme::BG_PANEL
        };
        let left_bar = if is_primary {
            theme::ACCENT_STEEL
        } else if is_secondary {
            0x6b8eb8
        } else {
            theme::BG_PANEL
        };

        let depth = hierarchy_depth(&snap.scene.featured_entities, ent.parent_name.as_deref());
        let left_pad = 6.0 + (depth as f32) * 12.0;
        let display_name = if depth > 0 {
            format!("└ {}", ent.name)
        } else {
            ent.name.clone()
        };
        let row = div()
            .id(SharedString::from(format!("outliner_row_{idx}")))
            .h(px(22.0))
            .w_full()
            .pl(px(left_pad))
            .pr(px(6.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.0))
            .bg(rgb(row_bg))
            .border_l_2()
            .border_color(rgb(left_bar))
            .hover(|s| s.bg(rgb(theme::BG_HOVER)))
            .cursor_pointer()
            .on_click(move |ev, _, _| {
                let mods = ev.modifiers();
                let mode = if mods.control {
                    SelectionMode::Toggle
                } else if mods.shift {
                    SelectionMode::Add
                } else {
                    SelectionMode::Replace
                };
                let next_primary = sel_click.borrow_mut().apply(bits, mode);
                if let Some(p) = next_primary {
                    let _ = tx_select.send(EditorRequest::SelectEntity { entity_bits: p });
                }
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .w(px(30.0))
                            .font_family(theme::MONO_FONT)
                            .text_size(px(9.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(tag_color))
                            .whitespace_nowrap()
                            .child(tag),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(if vis {
                                theme::TEXT_PRIMARY
                            } else {
                                theme::TEXT_DIM
                            }))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(display_name),
                    ),
            )
            .child(
                div()
                    .id(SharedString::from(format!("outliner_vis_{idx}")))
                    .w(px(22.0))
                    .h(px(16.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(3.0))
                    .bg(rgb(if vis {
                        theme::BG_INPUT
                    } else {
                        theme::BG_CANVAS
                    }))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .font_family(theme::MONO_FONT)
                    .text_size(px(9.0))
                    .text_color(rgb(if vis {
                        theme::TEXT_MUTED
                    } else {
                        theme::TEXT_DIM
                    }))
                    .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        let _ = tx_vis.send(EditorRequest::SetEntityVisible {
                            entity_bits: bits,
                            visible: !vis,
                        });
                        cx.stop_propagation();
                    })
                    .child(if vis { "V" } else { "H" }),
            );

        rows_col = rows_col.child(row);
    }

    if shown == 0 {
        rows_col = rows_col.child(
            div()
                .px(px(10.0))
                .py(px(8.0))
                .text_size(px(11.0))
                .text_color(rgb(theme::TEXT_DIM))
                .child(i18n.text(MsgKey::OutlinerEmpty)),
        );
    }

    let bg_sim_count = total.saturating_sub(snap.scene.featured_entities.len());

    div()
        .w_full()
        .h(px(228.0))
        .bg(rgb(theme::BG_PANEL))
        .border_b_1()
        .border_color(rgb(theme::BORDER_HAIRLINE))
        .flex()
        .flex_col()
        .font_family(theme::UI_FONT)
        .child(
            div()
                .h(px(28.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT_MUTED))
                        .whitespace_nowrap()
                        .child(i18n.text(MsgKey::OutlinerTitle)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child({
                            let tx_dup = tx.clone();
                            div()
                                .id("outliner_btn_dup")
                                .px(px(5.0))
                                .h(px(17.0))
                                .flex()
                                .items_center()
                                .rounded(px(3.0))
                                .bg(rgb(theme::BG_INPUT))
                                .border_1()
                                .border_color(rgb(theme::BORDER_HAIRLINE))
                                .text_size(px(9.0))
                                .text_color(rgb(theme::TEXT_MUTED))
                                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                                .cursor_pointer()
                                .on_click(move |_, _, _| {
                                    if selected_bits != 0 {
                                        let _ = tx_dup.send(EditorRequest::DuplicateEntity {
                                            entity_bits: selected_bits,
                                        });
                                    }
                                })
                                .child(i18n.text(MsgKey::OutlinerDup))
                        })
                        .child({
                            let tx_del = tx.clone();
                            let sel_del = Rc::clone(selection);
                            div()
                                .id("outliner_btn_del")
                                .px(px(5.0))
                                .h(px(17.0))
                                .flex()
                                .items_center()
                                .rounded(px(3.0))
                                .bg(rgb(theme::BG_INPUT))
                                .border_1()
                                .border_color(rgb(theme::BORDER_HAIRLINE))
                                .text_size(px(9.0))
                                .text_color(rgb(theme::STATUS_WARN))
                                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                                .cursor_pointer()
                                .on_click(move |_, _, _| {
                                    let targets: Vec<u64> = sel_del.borrow().iter().collect();
                                    if !targets.is_empty() {
                                        for target in targets {
                                            let _ = tx_del.send(EditorRequest::DespawnEntity {
                                                entity_bits: target,
                                            });
                                        }
                                        sel_del.borrow_mut().clear();
                                    } else if selected_bits != 0 {
                                        let _ = tx_del.send(EditorRequest::DespawnEntity {
                                            entity_bits: selected_bits,
                                        });
                                    }
                                })
                                .child(if multi_sel_count > 1 {
                                    format!("{} ({multi_sel_count})", i18n.text(MsgKey::OutlinerDel))
                                } else {
                                    i18n.text(MsgKey::OutlinerDel)
                                })
                        })
                        .child(
                            div()
                                .px(px(5.0))
                                .py(px(1.0))
                                .rounded(px(3.0))
                                .bg(rgb(theme::BG_INPUT))
                                .border_1()
                        .border_color(rgb(theme::BORDER_HAIRLINE))
                        .font_family(theme::MONO_FONT)
                        .text_size(px(9.0))
                        .text_color(rgb(theme::TEXT_MUTED))
                                .whitespace_nowrap()
                                .child(i18n.format(
                                    MsgKey::OutlinerSceneCount,
                                    &[("count", &total.to_string())],
                                )),
                        ),
                ),
        )
        .child(
            div()
                .h(px(28.0))
                .px(px(6.0))
                .flex()
                .items_center()
                .gap(px(4.0))
                .border_b_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .child(tab("out_tab_all", i18n.text(MsgKey::TabAll), OutlinerFilter::All))
                .child(tab("out_tab_scene", i18n.text(MsgKey::TabScene), OutlinerFilter::Scene))
                .child(tab("out_tab_sim", i18n.text(MsgKey::TabSim), OutlinerFilter::Sim)),
        )
        .child(rows_col)
        .child(
            div()
                .h(px(22.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .border_t_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .font_family(theme::MONO_FONT)
                .text_size(px(9.0))
                .text_color(rgb(theme::TEXT_DIM))
                .whitespace_nowrap()
                .overflow_hidden()
                .child(format!("+{bg_sim_count} {}", i18n.text(MsgKey::OutlinerBgSim))),
        )
        .into_any_element()
}
