use std::sync::mpsc::Sender;

use engine_ipc::EditorRequest;
use gpui::{
    AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, rgb,
};

use crate::theme;

struct ActorTemplate {
    id: &'static str,
    label: &'static str,
    spawn_name: &'static str,
    kind: &'static str,
    tag: &'static str,
    tag_color: u32,
    spawn_pos: [f32; 3],
}

const BASIC_ACTORS: &[ActorTemplate] = &[
    ActorTemplate {
        id: "place_cube",
        label: "立方体",
        spawn_name: "Cube",
        kind: "mesh",
        tag: "网格",
        tag_color: theme::ACCENT_STEEL,
        spawn_pos: [0.0, 0.5, 0.0],
    },
    ActorTemplate {
        id: "place_sphere",
        label: "球体",
        spawn_name: "Sphere",
        kind: "orb",
        tag: "球体",
        tag_color: theme::ACCENT_STEEL,
        spawn_pos: [0.0, 0.75, 0.0],
    },
    ActorTemplate {
        id: "place_ground",
        label: "参考地网",
        spawn_name: "GroundGrid",
        kind: "grid",
        tag: "地网",
        tag_color: theme::TEXT_MUTED,
        spawn_pos: [0.0, 0.0, 0.0],
    },
];

const LIGHT_ACTORS: &[ActorTemplate] = &[
    ActorTemplate {
        id: "place_point_light",
        label: "点光源",
        spawn_name: "PointLight",
        kind: "point_light",
        tag: "点光",
        tag_color: theme::STATUS_WARN,
        spawn_pos: [0.0, 2.5, 0.0],
    },
    ActorTemplate {
        id: "place_dir_light",
        label: "方向太阳光",
        spawn_name: "DirectionalSun",
        kind: "light",
        tag: "日光",
        tag_color: theme::STATUS_WARN,
        spawn_pos: [0.0, 4.0, 0.0],
    },
];

const MEDIA_ACTORS: &[ActorTemplate] = &[
    ActorTemplate {
        id: "place_camera",
        label: "相机对象",
        spawn_name: "CameraActor",
        kind: "camera",
        tag: "相机",
        tag_color: theme::STATUS_OK,
        spawn_pos: [3.0, 2.0, 4.0],
    },
    ActorTemplate {
        id: "place_audio",
        label: "音频发射器",
        spawn_name: "AudioEmitter",
        kind: "audio",
        tag: "音频",
        tag_color: 0xA882D6,
        spawn_pos: [0.0, 1.0, 0.0],
    },
];

fn render_category(
    title: &'static str,
    items: &'static [ActorTemplate],
    tx: &Sender<EditorRequest>,
) -> AnyElement {
    let mut section = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .pb(px(8.0))
        .child(
            div()
                .px(px(8.0))
                .py(px(4.0))
                .text_size(px(9.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(theme::TEXT_DIM))
                .child(title),
        );

    for item in items {
        let tx_spawn = tx.clone();
        let spawn_name = item.spawn_name;
        let kind = item.kind;
        let pos = item.spawn_pos;
        section = section.child(
            div()
                .id(SharedString::from(item.id))
                .h(px(26.0))
                .mx(px(6.0))
                .px(px(8.0))
                .rounded(px(4.0))
                .bg(rgb(theme::BG_INPUT))
                .border_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .hover(|s| {
                    s.bg(rgb(theme::BG_HOVER))
                        .border_color(rgb(theme::ACCENT_STEEL))
                })
                .flex()
                .items_center()
                .justify_between()
                .cursor_pointer()
                .on_click(move |_, _, _| {
                    let _ = tx_spawn.send(EditorRequest::SpawnEntity {
                        name: spawn_name.to_string(),
                        kind: kind.to_string(),
                        translation: pos,
                    });
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .w(px(30.0))
                                .font_family(theme::UI_FONT)
                                .text_size(px(9.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(item.tag_color))
                                .child(item.tag),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(rgb(theme::TEXT_PRIMARY))
                                .child(item.label),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child("+"),
                ),
        );
    }

    section.into_any_element()
}

pub fn render_place_actors_panel(tx: &Sender<EditorRequest>) -> AnyElement {
    div()
        .w(px(204.0))
        .h_full()
        .bg(rgb(theme::BG_PANEL))
        .border_r_1()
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
                        .child("放置对象"),
                )
                .child(
                    div()
                        .text_size(px(9.0))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child("点击生成"),
                ),
        )
        .child(
            div()
                .id("place_actors_scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .py(px(6.0))
                .flex()
                .flex_col()
                .child(render_category("基础几何体", BASIC_ACTORS, tx))
                .child(render_category("光源", LIGHT_ACTORS, tx))
                .child(render_category("相机与音频", MEDIA_ACTORS, tx)),
        )
        .into_any_element()
}
