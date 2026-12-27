use std::sync::mpsc::Sender;

use engine_ipc::EditorRequest;
use gpui::{
    AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, rgb,
};

use crate::i18n::{I18nCatalog, MsgKey};
use crate::theme;

struct ActorTemplate {
    id: &'static str,
    label_key: MsgKey,
    spawn_name: &'static str,
    kind: &'static str,
    tag: &'static str,
    tag_color: u32,
    spawn_pos: [f32; 3],
}

const BASIC_ACTORS: &[ActorTemplate] = &[
    ActorTemplate {
        id: "place_cube",
        label_key: MsgKey::ActorCube,
        spawn_name: "Cube",
        kind: "mesh",
        tag: "MESH",
        tag_color: theme::ACCENT_STEEL,
        spawn_pos: [0.0, 0.5, 0.0],
    },
    ActorTemplate {
        id: "place_sphere",
        label_key: MsgKey::ActorSphere,
        spawn_name: "Sphere",
        kind: "orb",
        tag: "ORB",
        tag_color: theme::ACCENT_STEEL,
        spawn_pos: [0.0, 0.75, 0.0],
    },
    ActorTemplate {
        id: "place_ground",
        label_key: MsgKey::ActorGround,
        spawn_name: "GroundGrid",
        kind: "grid",
        tag: "GRID",
        tag_color: theme::TEXT_MUTED,
        spawn_pos: [0.0, 0.0, 0.0],
    },
];

const LIGHT_ACTORS: &[ActorTemplate] = &[
    ActorTemplate {
        id: "place_point_light",
        label_key: MsgKey::ActorPointLight,
        spawn_name: "PointLight",
        kind: "point_light",
        tag: "PLT",
        tag_color: theme::STATUS_WARN,
        spawn_pos: [0.0, 2.5, 0.0],
    },
    ActorTemplate {
        id: "place_dir_light",
        label_key: MsgKey::ActorSun,
        spawn_name: "DirectionalSun",
        kind: "light",
        tag: "SUN",
        tag_color: theme::STATUS_WARN,
        spawn_pos: [0.0, 4.0, 0.0],
    },
];

const MEDIA_ACTORS: &[ActorTemplate] = &[
    ActorTemplate {
        id: "place_camera",
        label_key: MsgKey::ActorCamera,
        spawn_name: "CameraActor",
        kind: "camera",
        tag: "CAM",
        tag_color: theme::STATUS_OK,
        spawn_pos: [3.0, 2.0, 4.0],
    },
    ActorTemplate {
        id: "place_audio",
        label_key: MsgKey::ActorAudio,
        spawn_name: "AudioEmitter",
        kind: "audio",
        tag: "SND",
        tag_color: 0xA882D6,
        spawn_pos: [0.0, 1.0, 0.0],
    },
];

fn render_category(
    title: String,
    items: &'static [ActorTemplate],
    i18n: &I18nCatalog,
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
                                .child(i18n.text(item.label_key)),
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

pub fn render_place_actors_panel(
    i18n: &I18nCatalog,
    tx: &Sender<EditorRequest>,
) -> AnyElement {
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
                        .child(i18n.text(MsgKey::PlaceActorsTitle)),
                )
                .child(
                    div()
                        .text_size(px(9.0))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(i18n.text(MsgKey::ClickToSpawn)),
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
                .child(render_category(
                    i18n.text(MsgKey::CatShapes),
                    BASIC_ACTORS,
                    i18n,
                    tx,
                ))
                .child(render_category(
                    i18n.text(MsgKey::CatLights),
                    LIGHT_ACTORS,
                    i18n,
                    tx,
                ))
                .child(render_category(
                    i18n.text(MsgKey::CatCameraAudio),
                    MEDIA_ACTORS,
                    i18n,
                    tx,
                )),
        )
        .into_any_element()
}
