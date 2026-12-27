use std::sync::mpsc::Sender;

use engine_ipc::{EditorRequest, FieldValueDto, ReflectedComponentDto, ReflectedFieldDto};
use gpui::{
    AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, rgb,
};

use crate::i18n::{I18nCatalog, MsgKey};
use crate::ipc_client::IpcSnapshot;
use crate::theme;

/// Hot-reloadable reflected component inspector panel (compatible with GPUI `hot-reload` / `subsecond`).
/// Uses `AnyElement` type erasure at panel boundary to avoid monomorphization bloat.
pub fn render_inspector_panel(
    snap: &IpcSnapshot,
    i18n: &I18nCatalog,
    tx: &Sender<EditorRequest>,
) -> AnyElement {
    #[cfg(feature = "hot-reload")]
    return gpui::subsecond::call(|| render_inspector_panel_inner(snap, i18n, tx));

    #[cfg(not(feature = "hot-reload"))]
    render_inspector_panel_inner(snap, i18n, tx)
}

fn render_inspector_panel_inner(
    snap: &IpcSnapshot,
    i18n: &I18nCatalog,
    tx: &Sender<EditorRequest>,
) -> AnyElement {
    let selected_bits = snap.scene.selected_entity_bits;
    let selected_name = snap
        .scene
        .featured_entities
        .iter()
        .find(|e| e.entity_bits == selected_bits)
        .map(|e| e.name.clone())
        .unwrap_or_else(|| i18n.text(MsgKey::DetailsNone));

    let tx_reset = tx.clone();

    let mut scroll = div()
        .id("inspector_scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col();

    if snap.scene.selected_components.is_empty() {
        scroll = scroll.child(
            div()
                .p(px(10.0))
                .text_size(px(11.0))
                .text_color(rgb(theme::TEXT_DIM))
                .child(i18n.text(MsgKey::DetailsNoComponents)),
        );
    } else {
        for (c_idx, comp) in snap.scene.selected_components.iter().enumerate() {
            scroll = scroll.child(render_component_section(c_idx, selected_bits, comp, tx));
        }
    }
    if selected_bits != 0 {
        scroll = scroll.child(render_add_component_strip(selected_bits, i18n, tx));
    }
    scroll = scroll.child(render_post_process_section(snap, i18n, tx));
    scroll = scroll.child(render_animation_section(snap, i18n, tx));

    div()
        .w_full()
        .flex_1()
        .min_h_0()
        .bg(rgb(theme::BG_PANEL))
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
                .gap(px(6.0))
                .border_b_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .min_w_0()
                        .overflow_hidden()
                        .child(
                            div()
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme::TEXT_MUTED))
                                .whitespace_nowrap()
                                .child(i18n.text(MsgKey::DetailsTitle)),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme::TEXT_PRIMARY))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(selected_name),
                        ),
                )
                .child(
                    div()
                        .id("btn_reset_hero")
                        .px(px(6.0))
                        .h(px(18.0))
                        .flex()
                        .items_center()
                        .rounded(px(3.0))
                        .bg(rgb(theme::BG_INPUT))
                        .border_1()
                        .border_color(rgb(theme::BORDER_HAIRLINE))
                        .text_size(px(10.0))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                        .cursor_pointer()
                        .whitespace_nowrap()
                        .on_click(move |_, _, _| {
                            let _ = tx_reset.send(EditorRequest::ResetHeroTransform);
                        })
                        .child(i18n.text(MsgKey::DetailsReset)),
                ),
        )
        .child(scroll)
        .into_any_element()
}

fn render_component_section(
    c_idx: usize,
    entity_bits: u64,
    comp: &ReflectedComponentDto,
    tx: &Sender<EditorRequest>,
) -> AnyElement {
    let badge_text = if comp.is_dynamic_plugin {
        "L2 HOT"
    } else {
        "L0.5 SDK"
    };
    let badge_bg = if comp.is_dynamic_plugin {
        theme::ACCENT_TINT_BG
    } else {
        theme::BG_INPUT
    };
    let badge_fg = if comp.is_dynamic_plugin {
        theme::ACCENT_STEEL
    } else {
        theme::TEXT_MUTED
    };

    let mut body = div()
        .px(px(8.0))
        .py(px(6.0))
        .flex()
        .flex_col()
        .gap(px(4.0));

    for (f_idx, field) in comp.fields.iter().enumerate() {
        body = body.child(render_field_row(
            c_idx,
            f_idx,
            entity_bits,
            &comp.type_path,
            field,
            tx,
        ));
    }

    div()
        .w_full()
        .flex()
        .flex_col()
        .border_b_1()
        .border_color(rgb(theme::BORDER_HAIRLINE))
        .child(
            div()
                .h(px(24.0))
                .px(px(8.0))
                .bg(rgb(theme::BG_CANVAS))
                .border_b_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT_PRIMARY))
                        .whitespace_nowrap()
                        .child(comp.short_name.clone()),
                )
                .child({
                    let mut right = div().flex().items_center().gap(px(4.0)).child(
                        div()
                            .px(px(5.0))
                            .h(px(16.0))
                            .flex()
                            .items_center()
                            .rounded(px(3.0))
                            .bg(rgb(badge_bg))
                            .border_1()
                            .border_color(rgb(if comp.is_dynamic_plugin {
                                theme::ACCENT_STEEL
                            } else {
                                theme::BORDER_HAIRLINE
                            }))
                            .font_family(theme::MONO_FONT)
                            .text_size(px(9.0))
                            .text_color(rgb(badge_fg))
                            .whitespace_nowrap()
                            .child(badge_text),
                    );
                    if is_removable_component(&comp.short_name) {
                        let tx_rm = tx.clone();
                        let kind_rm = comp.short_name.clone();
                        right = right.child(
                            div()
                                .id(SharedString::from(format!("rm_comp_{c_idx}")))
                                .w(px(16.0))
                                .h(px(16.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(3.0))
                                .bg(rgb(theme::BG_INPUT))
                                .border_1()
                                .border_color(rgb(theme::BORDER_HAIRLINE))
                                .font_family(theme::MONO_FONT)
                                .text_size(px(10.0))
                                .text_color(rgb(theme::TEXT_MUTED))
                                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                                .cursor_pointer()
                                .on_click(move |_, _, _| {
                                    let _ = tx_rm.send(EditorRequest::RemoveComponent {
                                        entity_bits,
                                        component_kind: kind_rm.clone(),
                                    });
                                })
                                .child("x"),
                        );
                    }
                    right
                }),
        )
        .child(body)
        .into_any_element()
}

fn render_field_row(
    c_idx: usize,
    f_idx: usize,
    entity_bits: u64,
    type_path: &str,
    field: &ReflectedFieldDto,
    tx: &Sender<EditorRequest>,
) -> AnyElement {
    match &field.value {
        FieldValueDto::Vec3(vec) => {
            let step = if field.name == "rotation_deg" {
                15.0_f32
            } else {
                0.25_f32
            };
            let axes = [("X", theme::AXIS_X), ("Y", theme::AXIS_Y), ("Z", theme::AXIS_Z)];
            let mut row = div().flex().gap(px(3.0)).w_full();

            for (a_idx, (axis_label, axis_color)) in axes.iter().enumerate() {
                let mut dec_val = *vec;
                dec_val[a_idx] -= step;
                let mut inc_val = *vec;
                inc_val[a_idx] += step;

                let tx_dec = tx.clone();
                let tx_inc = tx.clone();
                let tp_dec = type_path.to_string();
                let tp_inc = type_path.to_string();
                let fn_dec = field.name.clone();
                let fn_inc = field.name.clone();

                let cell = div()
                    .flex_1()
                    .min_w_0()
                    .h(px(20.0))
                    .bg(rgb(theme::BG_INPUT))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .rounded(px(3.0))
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().w(px(2.0)).h_full().bg(rgb(*axis_color)))
                    .child(
                        div()
                            .id(SharedString::from(format!("v3_d_{c_idx}_{f_idx}_{a_idx}")))
                            .w(px(14.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(10.0))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                            .cursor_pointer()
                            .on_click(move |_, _, _| {
                                let _ = tx_dec.send(EditorRequest::SetComponentField {
                                    entity_bits,
                                    type_path: tp_dec.clone(),
                                    field_name: fn_dec.clone(),
                                    value: FieldValueDto::Vec3(dec_val),
                                });
                            })
                            .child("-"),
                    )
                    .child(
                        div()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(10.0))
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(format!("{axis_label}:{:.2}", vec[a_idx])),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("v3_i_{c_idx}_{f_idx}_{a_idx}")))
                            .w(px(14.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(10.0))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                            .cursor_pointer()
                            .on_click(move |_, _, _| {
                                let _ = tx_inc.send(EditorRequest::SetComponentField {
                                    entity_bits,
                                    type_path: tp_inc.clone(),
                                    field_name: fn_inc.clone(),
                                    value: FieldValueDto::Vec3(inc_val),
                                });
                            })
                            .child("+"),
                    );

                row = row.child(cell);
            }

            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .whitespace_nowrap()
                        .child(field.name.clone()),
                )
                .child(row)
                .into_any_element()
        }
        FieldValueDto::F32(v) => {
            let step = if field.name == "hp" || field.name == "shield" {
                5.0_f32
            } else {
                0.5_f32
            };
            let dec = *v - step;
            let inc = *v + step;
            let tx_dec = tx.clone();
            let tx_inc = tx.clone();
            let tp_dec = type_path.to_string();
            let tp_inc = type_path.to_string();
            let fn_dec = field.name.clone();
            let fn_inc = field.name.clone();

            div()
                .h(px(22.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(field.name.clone()),
                )
                .child(
                    div()
                        .h(px(20.0))
                        .bg(rgb(theme::BG_INPUT))
                        .border_1()
                        .border_color(rgb(theme::BORDER_HAIRLINE))
                        .rounded(px(3.0))
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .id(SharedString::from(format!("f32_d_{c_idx}_{f_idx}")))
                                .w(px(20.0))
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(theme::MONO_FONT)
                                .text_size(px(11.0))
                                .text_color(rgb(theme::TEXT_MUTED))
                                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                                .cursor_pointer()
                                .on_click(move |_, _, _| {
                                    let _ = tx_dec.send(EditorRequest::SetComponentField {
                                        entity_bits,
                                        type_path: tp_dec.clone(),
                                        field_name: fn_dec.clone(),
                                        value: FieldValueDto::F32(dec),
                                    });
                                })
                                .child("-"),
                        )
                        .child(
                            div()
                                .min_w(px(54.0))
                                .px(px(6.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(theme::MONO_FONT)
                                .text_size(px(11.0))
                                .text_color(rgb(theme::TEXT_PRIMARY))
                                .whitespace_nowrap()
                                .child(format!("{v:.1}")),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("f32_i_{c_idx}_{f_idx}")))
                                .w(px(20.0))
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(theme::MONO_FONT)
                                .text_size(px(11.0))
                                .text_color(rgb(theme::TEXT_MUTED))
                                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                                .cursor_pointer()
                                .on_click(move |_, _, _| {
                                    let _ = tx_inc.send(EditorRequest::SetComponentField {
                                        entity_bits,
                                        type_path: tp_inc.clone(),
                                        field_name: fn_inc.clone(),
                                        value: FieldValueDto::F32(inc),
                                    });
                                })
                                .child("+"),
                        ),
                )
                .into_any_element()
        }
        FieldValueDto::Bool(b) => {
            let next = !*b;
            let tx_b = tx.clone();
            let tp_b = type_path.to_string();
            let fn_b = field.name.clone();

            div()
                .h(px(22.0))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .whitespace_nowrap()
                        .child(field.name.clone()),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("bool_{c_idx}_{f_idx}")))
                        .w(px(14.0))
                        .h(px(14.0))
                        .rounded(px(3.0))
                        .bg(rgb(if *b {
                            theme::ACCENT_STEEL
                        } else {
                            theme::BG_INPUT
                        }))
                        .border_1()
                        .border_color(rgb(if *b {
                            theme::ACCENT_STEEL
                        } else {
                            theme::BORDER_HAIRLINE
                        }))
                        .cursor_pointer()
                        .on_click(move |_, _, _| {
                            let _ = tx_b.send(EditorRequest::SetComponentField {
                                entity_bits,
                                type_path: tp_b.clone(),
                                field_name: fn_b.clone(),
                                value: FieldValueDto::Bool(next),
                            });
                        }),
                )
                .into_any_element()
        }
        FieldValueDto::Text(s) => readonly_row(&field.name, s.clone()),
        FieldValueDto::Ron(s) => readonly_row(&field.name, s.clone()),
        FieldValueDto::I64(n) => readonly_row(&field.name, n.to_string()),
        FieldValueDto::U64(n) => readonly_row(&field.name, n.to_string()),
    }
}

fn compact_tail_text(value: &str, max_chars: usize) -> String {
    let count = value.chars().count();
    if count <= max_chars {
        return value.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let tail: String = value.chars().skip(count.saturating_sub(keep)).collect();
    format!("…{tail}")
}

fn readonly_row(label: &str, value: String) -> AnyElement {
    let display_val = compact_tail_text(&value, 24);
    div()
        .h(px(20.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .child(
            div()
                .text_size(px(11.0))
                .text_color(rgb(theme::TEXT_MUTED))
                .whitespace_nowrap()
                .child(label.to_string()),
        )
        .child(
            div()
                .max_w(px(176.0))
                .px(px(6.0))
                .h(px(18.0))
                .flex()
                .items_center()
                .rounded(px(3.0))
                .bg(rgb(theme::BG_INPUT))
                .border_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .font_family(theme::MONO_FONT)
                .text_size(px(10.0))
                .text_color(rgb(theme::TEXT_PRIMARY))
                .whitespace_nowrap()
                .overflow_hidden()
                .child(display_val),
        )
        .into_any_element()
}

fn is_removable_component(short_name: &str) -> bool {
    matches!(
        short_name,
        "MaterialPbr"
            | "PointLight3D"
            | "RigidBody3D"
            | "Collider3D"
            | "AudioEmitter3D"
            | "ParentEntity"
            | "SkeletalAnimator"
    )
}

fn render_add_component_strip(
    entity_bits: u64,
    i18n: &I18nCatalog,
    tx: &Sender<EditorRequest>,
) -> AnyElement {
    const ADDABLE: [(&str, &str); 7] = [
        ("+材质", "MaterialPbr"),
        ("+点光", "PointLight3D"),
        ("+刚体", "RigidBody3D"),
        ("+碰撞", "Collider3D"),
        ("+音频", "AudioEmitter3D"),
        ("+父级", "ParentEntity"),
        ("+动画", "SkeletalAnimator"),
    ];
    let mut row = div().flex().flex_wrap().gap(px(4.0));
    for (idx, (label, kind)) in ADDABLE.iter().enumerate() {
        let tx_add = tx.clone();
        let kind_str = (*kind).to_string();
        row = row.child(
            div()
                .id(SharedString::from(format!("add_comp_{idx}")))
                .px(px(5.0))
                .h(px(18.0))
                .flex()
                .items_center()
                .rounded(px(3.0))
                .bg(rgb(theme::BG_INPUT))
                .border_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .font_family(theme::UI_FONT)
                .text_size(px(9.0))
                .text_color(rgb(theme::TEXT_MUTED))
                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                .cursor_pointer()
                .on_click(move |_, _, _| {
                    let _ = tx_add.send(EditorRequest::AddComponent {
                        entity_bits,
                        component_kind: kind_str.clone(),
                    });
                })
                .child(*label),
        );
    }
    div()
        .px(px(8.0))
        .py(px(6.0))
        .border_b_1()
        .border_color(rgb(theme::BORDER_HAIRLINE))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_size(px(9.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme::TEXT_DIM))
                .child(i18n.text(MsgKey::AddComponentTitle)),
        )
        .child(row)
        .into_any_element()
}

fn render_post_process_section(
    snap: &IpcSnapshot,
    i18n: &I18nCatalog,
    tx: &Sender<EditorRequest>,
) -> AnyElement {
    let t = &snap.telemetry;
    let exposure = if t.exposure > 0.01 { t.exposure } else { 1.0 };
    let bloom = t.bloom_intensity;
    let vignette = t.vignette_strength;
    let fog = t.fog_density;
    let fxaa_on = t.fxaa_enabled;
    let ibl = if t.ibl_intensity > 0.0 || t.hdr_env_loaded { t.ibl_intensity } else { 1.0 };
    let hdr_env_on = t.hdr_env_loaded;

    let make_row = |id_prefix: &'static str,
                    label: String,
                    val: f32,
                    dec_req: EditorRequest,
                    inc_req: EditorRequest,
                    prec: usize| {
        let tx_d = tx.clone();
        let tx_i = tx.clone();
        let fmt_val = if prec == 3 {
            format!("{val:.3}")
        } else {
            format!("{val:.2}")
        };
        div()
            .h(px(22.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .whitespace_nowrap()
                    .child(label),
            )
            .child(
                div()
                    .h(px(20.0))
                    .bg(rgb(theme::BG_INPUT))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .rounded(px(3.0))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .id(SharedString::from(format!("pp_d_{id_prefix}")))
                            .w(px(20.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(11.0))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                            .cursor_pointer()
                            .on_click(move |_, _, _| {
                                let _ = tx_d.send(dec_req.clone());
                            })
                            .child("-"),
                    )
                    .child(
                        div()
                            .min_w(px(54.0))
                            .px(px(6.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(11.0))
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .whitespace_nowrap()
                            .child(fmt_val),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("pp_i_{id_prefix}")))
                            .w(px(20.0))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(11.0))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                            .cursor_pointer()
                            .on_click(move |_, _, _| {
                                let _ = tx_i.send(inc_req.clone());
                            })
                            .child("+"),
                    ),
            )
    };

    let tx_rst = tx.clone();
    div()
        .border_b_1()
        .border_color(rgb(theme::BORDER_HAIRLINE))
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(24.0))
                .px(px(8.0))
                .bg(rgb(theme::BG_HOVER))
                .border_b_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT_PRIMARY))
                        .child(i18n.text(MsgKey::PostProcessTitle)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .px(px(4.0))
                                .rounded(px(2.0))
                                .bg(rgb(theme::ACCENT_TINT_BG))
                                .font_family(theme::MONO_FONT)
                                .text_size(px(9.0))
                                .text_color(rgb(theme::ACCENT_STEEL))
                                .child(if hdr_env_on { "HDR+IBL" } else { "HDR" }),
                        )
                        .child(
                            div()
                                .id("btn_pp_reset")
                                .px(px(4.0))
                                .rounded(px(2.0))
                                .bg(rgb(theme::BG_INPUT))
                                .text_size(px(9.0))
                                .text_color(rgb(theme::TEXT_MUTED))
                                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                                .cursor_pointer()
                                .on_click(move |_, _, _| {
                                    let _ = tx_rst.send(EditorRequest::SetPostProcess {
                                        exposure: 1.0,
                                        bloom_intensity: 0.18,
                                        vignette_strength: 0.15,
                                        fog_density: 0.012,
                                    });
                                })
                                .child(i18n.text(MsgKey::DetailsReset)),
                        ),
                ),
        )
        .child(
            div()
                .px(px(8.0))
                .py(px(6.0))
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(make_row(
                    "exp",
                    i18n.text(MsgKey::PpExposure),
                    exposure,
                    EditorRequest::SetPostProcess {
                        exposure: (exposure - 0.1).clamp(0.1, 4.0),
                        bloom_intensity: bloom,
                        vignette_strength: vignette,
                        fog_density: fog,
                    },
                    EditorRequest::SetPostProcess {
                        exposure: (exposure + 0.1).clamp(0.1, 4.0),
                        bloom_intensity: bloom,
                        vignette_strength: vignette,
                        fog_density: fog,
                    },
                    2,
                ))
                .child(make_row(
                    "blm",
                    i18n.text(MsgKey::PpBloom),
                    bloom,
                    EditorRequest::SetPostProcess {
                        exposure,
                        bloom_intensity: (bloom - 0.05).clamp(0.0, 2.0),
                        vignette_strength: vignette,
                        fog_density: fog,
                    },
                    EditorRequest::SetPostProcess {
                        exposure,
                        bloom_intensity: (bloom + 0.05).clamp(0.0, 2.0),
                        vignette_strength: vignette,
                        fog_density: fog,
                    },
                    2,
                ))
                .child(make_row(
                    "vig",
                    i18n.text(MsgKey::PpVignette),
                    vignette,
                    EditorRequest::SetPostProcess {
                        exposure,
                        bloom_intensity: bloom,
                        vignette_strength: (vignette - 0.05).clamp(0.0, 1.0),
                        fog_density: fog,
                    },
                    EditorRequest::SetPostProcess {
                        exposure,
                        bloom_intensity: bloom,
                        vignette_strength: (vignette + 0.05).clamp(0.0, 1.0),
                        fog_density: fog,
                    },
                    2,
                ))
                .child(make_row(
                    "fog",
                    i18n.text(MsgKey::PpFog),
                    fog,
                    EditorRequest::SetPostProcess {
                        exposure,
                        bloom_intensity: bloom,
                        vignette_strength: vignette,
                        fog_density: (fog - 0.005).clamp(0.0, 0.5),
                    },
                    EditorRequest::SetPostProcess {
                        exposure,
                        bloom_intensity: bloom,
                        vignette_strength: vignette,
                        fog_density: (fog + 0.005).clamp(0.0, 0.5),
                    },
                    3,
                ))
                .child(make_row(
                    "ibl",
                    i18n.text(MsgKey::PpIbl),
                    ibl,
                    EditorRequest::SetIblIntensity {
                        intensity: (ibl - 0.15).clamp(0.0, 4.0),
                    },
                    EditorRequest::SetIblIntensity {
                        intensity: (ibl + 0.15).clamp(0.0, 4.0),
                    },
                    2,
                ))
                .child({
                    let tx_fxaa = tx.clone();
                    let next_fxaa = !fxaa_on;
                    div()
                        .h(px(22.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(rgb(theme::TEXT_MUTED))
                                .child(i18n.text(MsgKey::PpFxaa)),
                        )
                        .child(
                            div()
                                .id("btn_pp_fxaa")
                                .px(px(8.0))
                                .h(px(18.0))
                                .flex()
                                .items_center()
                                .rounded(px(3.0))
                                .bg(rgb(if fxaa_on {
                                    theme::ACCENT_TINT_BG
                                } else {
                                    theme::BG_INPUT
                                }))
                                .border_1()
                                .border_color(rgb(if fxaa_on {
                                    theme::ACCENT_STEEL
                                } else {
                                    theme::BORDER_HAIRLINE
                                }))
                                .font_family(theme::MONO_FONT)
                                .text_size(px(10.0))
                                .text_color(rgb(if fxaa_on {
                                    theme::ACCENT_STEEL
                                } else {
                                    theme::TEXT_MUTED
                                }))
                                .cursor_pointer()
                                .on_click(move |_, _, _| {
                                    let _ = tx_fxaa.send(EditorRequest::SetFxaa { enabled: next_fxaa });
                                })
                                .child(if fxaa_on {
                                    i18n.text(MsgKey::StateOn)
                                } else {
                                    i18n.text(MsgKey::StateOff)
                                }),
                        )
                }),
        )
        .into_any_element()
}

fn render_animation_section(
    snap: &IpcSnapshot,
    i18n: &I18nCatalog,
    tx: &Sender<EditorRequest>,
) -> AnyElement {
    let t = &snap.telemetry;
    let joints = t.anim_joints;
    let active_clip = if t.active_anim_clip.is_empty() {
        "none"
    } else {
        t.active_anim_clip.as_str()
    };
    let playing = t.anim_playing;
    let tx_toggle = tx.clone();
    let next_playing = !playing;
    let mut clips_row = div().flex().flex_wrap().gap(px(4.0));
    for (idx, clip) in t.anim_clips.iter().enumerate() {
        let tx_clip = tx.clone();
        let clip_name = clip.clone();
        let is_active = clip == active_clip;
        clips_row = clips_row.child(
            div()
                .id(SharedString::from(format!("anim_clip_{idx}")))
                .px(px(6.0))
                .h(px(18.0))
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
                .font_family(theme::MONO_FONT)
                .text_size(px(9.0))
                .text_color(rgb(if is_active {
                    theme::ACCENT_STEEL
                } else {
                    theme::TEXT_MUTED
                }))
                .cursor_pointer()
                .on_click(move |_, _, _| {
                    let _ = tx_clip.send(EditorRequest::PlayAnimation {
                        clip: clip_name.clone(),
                        blend_secs: 0.25,
                    });
                })
                .child(clip.clone()),
        );
    }
    div()
        .border_b_1()
        .border_color(rgb(theme::BORDER_HAIRLINE))
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(24.0))
                .px(px(8.0))
                .bg(rgb(theme::BG_HOVER))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(i18n.text(MsgKey::AnimTitle)),
                )
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(9.0))
                        .text_color(rgb(if joints > 0 {
                            theme::ACCENT_STEEL
                        } else {
                            theme::TEXT_DIM
                        }))
                        .child(format!("{joints} {}", i18n.text(MsgKey::AnimJoints))),
                ),
        )
        .child(
            div()
                .px(px(8.0))
                .py(px(6.0))
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .h(px(20.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(rgb(theme::TEXT_MUTED))
                                .child(format!("{}: {active_clip}", i18n.text(MsgKey::AnimClip))),
                        )
                        .child(
                            div()
                                .id("btn_anim_play_toggle")
                                .px(px(8.0))
                                .h(px(18.0))
                                .flex()
                                .items_center()
                                .rounded(px(3.0))
                                .bg(rgb(if playing {
                                    theme::ACCENT_TINT_BG
                                } else {
                                    theme::BG_INPUT
                                }))
                                .border_1()
                                .border_color(rgb(if playing {
                                    theme::ACCENT_STEEL
                                } else {
                                    theme::BORDER_HAIRLINE
                                }))
                                .font_family(theme::MONO_FONT)
                                .text_size(px(9.0))
                                .text_color(rgb(if playing {
                                    theme::ACCENT_STEEL
                                } else {
                                    theme::TEXT_MUTED
                                }))
                                .cursor_pointer()
                                .on_click(move |_, _, _| {
                                    let _ = tx_toggle.send(EditorRequest::SetAnimPlaying {
                                        playing: next_playing,
                                    });
                                })
                                .child(if playing {
                                    i18n.text(MsgKey::AnimPlaying)
                                } else {
                                    i18n.text(MsgKey::AnimPaused)
                                }),
                        ),
                )
                .child(clips_row),
        )
        .into_any_element()
}
