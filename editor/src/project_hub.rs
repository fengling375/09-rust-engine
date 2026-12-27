use gpui::{
    AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, rgb,
};

use crate::i18n::{I18nCatalog, MsgKey};
use crate::project_manifest::{ProjectManifest, ProjectTemplate, RecentProjectsStore};
use crate::theme;

#[derive(Debug, Clone)]
pub enum HubAction {
    SelectTemplate(ProjectTemplate),
    OpenRecent(String),
    RemoveRecent(String),
    BrowseLocation,
    OpenExistingDialog,
    CreateProject,
    QuickLaunchEmpty,
    SetPresetName(String),
    ToggleLocale,
}

pub struct ProjectHubState {
    pub recent: RecentProjectsStore,
    pub selected_template: ProjectTemplate,
    pub project_name: String,
    pub project_location: String,
    pub error_message: Option<String>,
}

impl ProjectHubState {
    pub fn new() -> Self {
        Self {
            recent: RecentProjectsStore::load(),
            selected_template: ProjectTemplate::Empty3D,
            project_name: "NewSceneProject".to_string(),
            project_location: crate::project_manifest::default_projects_dir(),
            error_message: None,
        }
    }

    pub fn preview_manifest(&self) -> ProjectManifest {
        let name = crate::project_manifest::sanitize_project_name(&self.project_name);
        ProjectManifest::new(name, self.selected_template)
    }
}

pub fn render_project_hub<F>(
    state: &ProjectHubState,
    i18n: &I18nCatalog,
    on_action: F,
) -> AnyElement
where
    F: Fn(HubAction) + Clone + 'static,
{
    let header = div()
        .h(px(52.0))
        .w_full()
        .bg(rgb(theme::BG_PANEL))
        .border_b_1()
        .border_color(rgb(theme::BORDER_HAIRLINE))
        .px(px(24.0))
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .w(px(26.0))
                        .h(px(26.0))
                        .rounded(px(5.0))
                        .bg(rgb(theme::ACCENT_STEEL))
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(0xFFFFFF))
                        .child("09"),
                )
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT_PRIMARY))
                        .child("09-rust-engine"),
                )
                .child(
                    div()
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .bg(rgb(theme::ACCENT_TINT_BG))
                        .border_1()
                        .border_color(rgb(theme::ACCENT_STEEL))
                        .font_family(theme::MONO_FONT)
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::ACCENT_STEEL))
                        .child(format!("v0.7.0 · {}", i18n.text(MsgKey::HubBadge))),
                ),
        )
        .child({
            let cb_open = on_action.clone();
            let cb_quick = on_action.clone();
            let cb_lang = on_action.clone();
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id("hub_toggle_locale")
                        .h(px(30.0))
                        .px(px(10.0))
                        .rounded(px(5.0))
                        .bg(rgb(theme::ACCENT_TINT_BG))
                        .border_1()
                        .border_color(rgb(theme::ACCENT_STEEL))
                        .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                        .flex()
                        .items_center()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::ACCENT_STEEL))
                        .cursor_pointer()
                        .on_click(move |_, _, _| cb_lang(HubAction::ToggleLocale))
                        .child(format!("🌐 {}", i18n.active_locale().display_label())),
                )
                .child(
                    div()
                        .id("hub_open_existing")
                        .h(px(30.0))
                        .px(px(12.0))
                        .rounded(px(5.0))
                        .bg(rgb(theme::BG_INPUT))
                        .border_1()
                        .border_color(rgb(theme::BORDER_HAIRLINE))
                        .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                        .flex()
                        .items_center()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme::TEXT_PRIMARY))
                        .cursor_pointer()
                        .on_click(move |_, _, _| cb_open(HubAction::OpenExistingDialog))
                        .child(i18n.text(MsgKey::HubOpenExisting)),
                )
                .child(
                    div()
                        .id("hub_quick_empty")
                        .h(px(30.0))
                        .px(px(12.0))
                        .rounded(px(5.0))
                        .bg(rgb(theme::BG_INPUT))
                        .border_1()
                        .border_color(rgb(theme::BORDER_HAIRLINE))
                        .hover(|s| {
                            s.bg(rgb(theme::BG_HOVER))
                                .border_color(rgb(theme::ACCENT_STEEL))
                        })
                        .flex()
                        .items_center()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme::TEXT_MUTED))
                        .cursor_pointer()
                        .on_click(move |_, _, _| cb_quick(HubAction::QuickLaunchEmpty))
                        .child(i18n.text(MsgKey::HubQuickEmpty)),
                )
        });

    let mut recent_list = div()
        .id("hub_recent_scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(8.0));

    if state.recent.entries.is_empty() {
        recent_list = recent_list.child(
            div()
                .p(px(18.0))
                .rounded(px(6.0))
                .bg(rgb(theme::BG_CANVAS))
                .border_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgb(theme::TEXT_PRIMARY))
                        .child(i18n.text(MsgKey::HubNoRecentTitle)),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(i18n.text(MsgKey::HubNoRecentDesc)),
                ),
        );
    } else {
        for (idx, entry) in state.recent.entries.iter().enumerate() {
            let open_path = entry.path.clone();
            let remove_path = entry.path.clone();
            let cb_open = on_action.clone();
            let cb_remove = on_action.clone();
            let tpl = ProjectTemplate::from_id(&entry.template_id);
            let exists = std::path::Path::new(&entry.path).exists();

            recent_list = recent_list.child(
                div()
                    .id(SharedString::from(format!("hub_recent_{idx}")))
                    .p(px(12.0))
                    .rounded(px(6.0))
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
                    .gap(px(10.0))
                    .cursor_pointer()
                    .on_click(move |_, _, _| cb_open(HubAction::OpenRecent(open_path.clone())))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .min_w_0()
                            .overflow_hidden()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(rgb(if exists {
                                                theme::TEXT_PRIMARY
                                            } else {
                                                theme::TEXT_DIM
                                            }))
                                            .child(entry.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .py(px(1.0))
                                            .rounded(px(3.0))
                                            .bg(rgb(theme::ACCENT_TINT_BG))
                                            .font_family(theme::MONO_FONT)
                                            .text_size(px(9.0))
                                            .text_color(rgb(theme::ACCENT_STEEL))
                                            .child(tpl.title()),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(theme::MONO_FONT)
                                    .text_size(px(10.0))
                                    .text_color(rgb(theme::TEXT_DIM))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .child(entry.path.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("hub_recent_del_{idx}")))
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(px(4.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(12.0))
                            .text_color(rgb(theme::TEXT_DIM))
                            .hover(|s| {
                                s.bg(rgb(theme::BG_PANEL))
                                    .text_color(rgb(theme::STATUS_ERR))
                            })
                            .on_click(move |_, _, _| {
                                cb_remove(HubAction::RemoveRecent(remove_path.clone()))
                            })
                            .child("×"),
                    ),
            );
        }
    }

    let left_col = div()
        .w(px(420.0))
        .h_full()
        .bg(rgb(theme::BG_PANEL))
        .border_r_1()
        .border_color(rgb(theme::BORDER_HAIRLINE))
        .p(px(20.0))
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(i18n.text(MsgKey::HubRecentTitle)),
                )
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(10.0))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(i18n.format(
                            MsgKey::HubSavedCount,
                            &[("count", &state.recent.entries.len().to_string())],
                        )),
                ),
        )
        .child(recent_list);

    let mut template_row = div().w_full().flex().flex_row().gap(px(12.0));
    for tpl in ProjectTemplate::ALL {
        let selected = state.selected_template == tpl;
        let cb = on_action.clone();
        let (title_k, badge_k, desc_k) = match tpl {
            ProjectTemplate::Empty3D => (
                MsgKey::TplEmptyTitle,
                MsgKey::TplEmptyBadge,
                MsgKey::TplEmptyDesc,
            ),
            ProjectTemplate::StarterDemo => (
                MsgKey::TplStarterTitle,
                MsgKey::TplStarterBadge,
                MsgKey::TplStarterDesc,
            ),
            ProjectTemplate::PhysicsPlayground => (
                MsgKey::TplPhysicsTitle,
                MsgKey::TplPhysicsBadge,
                MsgKey::TplPhysicsDesc,
            ),
        };
        template_row = template_row.child(
            div()
                .id(SharedString::from(format!("hub_tpl_{}", tpl.id())))
                .flex_1()
                .min_w_0()
                .p(px(14.0))
                .rounded(px(6.0))
                .bg(rgb(if selected {
                    theme::ACCENT_TINT_BG
                } else {
                    theme::BG_PANEL
                }))
                .border_1()
                .border_color(rgb(if selected {
                    theme::ACCENT_STEEL
                } else {
                    theme::BORDER_HAIRLINE
                }))
                .hover(|s| s.border_color(rgb(theme::ACCENT_STEEL)))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .cursor_pointer()
                .on_click(move |_, _, _| cb(HubAction::SelectTemplate(tpl)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme::TEXT_PRIMARY))
                                .child(i18n.text(title_k)),
                        )
                        .child(
                            div()
                                .px(px(6.0))
                                .py(px(2.0))
                                .rounded(px(3.0))
                                .bg(rgb(if selected {
                                    theme::ACCENT_STEEL
                                } else {
                                    theme::BG_INPUT
                                }))
                                .font_family(theme::MONO_FONT)
                                .text_size(px(9.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(if selected {
                                    0xFFFFFF
                                } else {
                                    theme::TEXT_MUTED
                                }))
                                .whitespace_nowrap()
                                .child(i18n.text(badge_k)),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(i18n.text(desc_k)),
                ),
        );
    }

    let manifest_preview = state.preview_manifest().to_ron_string();

    let preset_chip = |id: &'static str, name: &'static str| {
        let cb = on_action.clone();
        div()
            .id(id)
            .px(px(8.0))
            .h(px(22.0))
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
            .text_size(px(10.0))
            .text_color(rgb(theme::TEXT_MUTED))
            .cursor_pointer()
            .on_click(move |_, _, _| cb(HubAction::SetPresetName(name.to_string())))
            .child(name)
    };

    let mut right_col = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .bg(rgb(theme::BG_CANVAS))
        .p(px(24.0))
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT_PRIMARY))
                        .child(i18n.text(MsgKey::HubCreateTitle)),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(i18n.text(MsgKey::HubCreateSubtitle)),
                ),
        )
        .child(template_row)
        .child(
            div()
                .p(px(16.0))
                .rounded(px(6.0))
                .bg(rgb(theme::BG_PANEL))
                .border_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(theme::TEXT_MUTED))
                                        .child(i18n.text(MsgKey::HubProjectNameLabel)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .child(preset_chip("preset_empty", "EmptyWorld"))
                                        .child(preset_chip("preset_sandbox", "ActionSandbox"))
                                        .child(preset_chip("preset_proto", "Level01")),
                                ),
                        )
                        .child(
                            div()
                                .h(px(34.0))
                                .px(px(10.0))
                                .rounded(px(4.0))
                                .bg(rgb(theme::BG_INPUT))
                                .border_1()
                                .border_color(rgb(theme::ACCENT_STEEL))
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .font_family(theme::MONO_FONT)
                                        .text_size(px(13.0))
                                        .text_color(rgb(theme::TEXT_PRIMARY))
                                        .child(format!("{}_", state.project_name)),
                                )
                                .child(
                                    div()
                                        .font_family(theme::MONO_FONT)
                                        .text_size(px(10.0))
                                        .text_color(rgb(theme::TEXT_DIM))
                                        .child("project.ron"),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(rgb(theme::TEXT_MUTED))
                                .child(i18n.text(MsgKey::HubLocationLabel)),
                        )
                        .child({
                            let cb_browse = on_action.clone();
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .h(px(32.0))
                                        .px(px(10.0))
                                        .rounded(px(4.0))
                                        .bg(rgb(theme::BG_INPUT))
                                        .border_1()
                                        .border_color(rgb(theme::BORDER_HAIRLINE))
                                        .flex()
                                        .items_center()
                                        .overflow_hidden()
                                        .font_family(theme::MONO_FONT)
                                        .text_size(px(11.0))
                                        .text_color(rgb(theme::TEXT_MUTED))
                                        .whitespace_nowrap()
                                        .child(state.project_location.clone()),
                                )
                                .child(
                                    div()
                                        .id("hub_browse_loc")
                                        .h(px(32.0))
                                        .px(px(12.0))
                                        .rounded(px(4.0))
                                        .bg(rgb(theme::BG_INPUT))
                                        .border_1()
                                        .border_color(rgb(theme::BORDER_HAIRLINE))
                                        .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                                        .flex()
                                        .items_center()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(theme::TEXT_PRIMARY))
                                        .cursor_pointer()
                                        .on_click(move |_, _, _| cb_browse(HubAction::BrowseLocation))
                                        .child(i18n.text(MsgKey::HubBrowse)),
                                )
                        }),
                ),
        )
        .child(
            div()
                .p(px(12.0))
                .rounded(px(6.0))
                .bg(rgb(theme::BG_FOOTER))
                .border_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(i18n.text(MsgKey::HubManifestPreview)),
                )
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(manifest_preview),
                ),
        );

    if let Some(ref err) = state.error_message {
        right_col = right_col.child(
            div()
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(4.0))
                .bg(rgb(0x2D1B1E))
                .border_1()
                .border_color(rgb(theme::STATUS_ERR))
                .text_size(px(11.0))
                .text_color(rgb(theme::STATUS_ERR))
                .child(err.clone()),
        );
    }

    right_col = right_col
        .child(div().flex_1())
        .child({
            let cb_create = on_action.clone();
            div()
                .w_full()
                .pt(px(12.0))
                .border_t_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(10.0))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(i18n.text(MsgKey::HubFooterTag)),
                )
                .child(
                    div()
                        .id("hub_create_project")
                        .h(px(36.0))
                        .px(px(20.0))
                        .rounded(px(5.0))
                        .bg(rgb(theme::ACCENT_STEEL))
                        .hover(|s| s.bg(rgb(0x5A99D8)))
                        .flex()
                        .items_center()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(0xFFFFFF))
                        .cursor_pointer()
                        .on_click(move |_, _, _| cb_create(HubAction::CreateProject))
                        .child(i18n.text(MsgKey::HubCreateBtn)),
                )
        });

    div()
        .size_full()
        .bg(rgb(theme::BG_CANVAS))
        .font_family(theme::UI_FONT)
        .flex()
        .flex_col()
        .child(header)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_row()
                .child(left_col)
                .child(right_col),
        )
        .into_any_element()
}
