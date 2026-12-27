use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use engine_ipc::EditorRequest;
use gpui::{
    AnyElement, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px, rgb,
};

use std::path::Path;

use crate::assets_panel::{AssetKind, scan_project_assets};
use crate::i18n::{I18nCatalog, MsgKey};
use crate::ipc_client::IpcSnapshot;
use crate::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BottomTab {
    Console,
    Profiler,
    Plugins,
    Assets,
}

#[allow(clippy::too_many_arguments)]
pub fn render_bottom_area(
    snap: &IpcSnapshot,
    ms_since_update: u64,
    tab_cell: &Rc<Cell<BottomTab>>,
    editor_fps: f32,
    frames_drawn: u64,
    resize_events: u64,
    local_clicks: u64,
    i18n: &I18nCatalog,
    tx: &Sender<EditorRequest>,
) -> AnyElement {
    let active_tab = tab_cell.get();
    let t = &snap.telemetry;
    let frame = snap.last_frame.as_ref();

    let tab_btn = |id: &'static str, label: String, target: BottomTab| {
        let is_active = active_tab == target;
        let tc = Rc::clone(tab_cell);
        div()
            .id(id)
            .h_full()
            .px(px(10.0))
            .flex()
            .items_center()
            .border_b_2()
            .border_color(rgb(if is_active {
                theme::ACCENT_STEEL
            } else {
                theme::BG_PANEL
            }))
            .text_size(px(11.0))
            .font_weight(if is_active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(rgb(if is_active {
                theme::TEXT_PRIMARY
            } else {
                theme::TEXT_MUTED
            }))
            .hover(|s| s.text_color(rgb(theme::TEXT_PRIMARY)))
            .cursor_pointer()
            .whitespace_nowrap()
            .on_click(move |_, _, _| {
                tc.set(target);
            })
            .child(label)
    };

    let tab_content: AnyElement = match active_tab {
        BottomTab::Console => {
            let mut list = div()
                .id("bottom_console_scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(10.0))
                .py(px(8.0))
                .flex()
                .flex_col()
                .gap(px(4.0));

            if snap.scene.recent_logs.is_empty() {
                list = list.child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.0))
                        .line_height(px(16.0))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(i18n.text(MsgKey::ConsoleWaiting)),
                );
            } else {
                for line in snap.scene.recent_logs.iter().rev() {
                    let color = if line.contains("panic") || line.contains("failed") {
                        theme::STATUS_ERR
                    } else if line.contains("Reload") || line.contains("Full-Swap") {
                        theme::ACCENT_STEEL
                    } else {
                        theme::TEXT_MUTED
                    };
                    list = list.child(
                        div()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(11.0))
                            .line_height(px(16.0))
                            .flex_shrink_0()
                            .text_color(rgb(color))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .child(line.clone()),
                    );
                }
            }
            list.into_any_element()
        }
        BottomTab::Profiler => {
            let res_text = frame
                .map(|f| format!("{}x{} (gen #{})", f.width, f.height, f.generation))
                .unwrap_or_else(|| "waiting...".to_string());
            let seq_text = frame
                .map(|f| format!("#{} (fence {})", f.frame_seq, f.fence_value))
                .unwrap_or_else(|| "-".to_string());
            let mut keys = String::new();
            if t.active_keys_mask & engine_ipc::KEY_W != 0 {
                keys.push('W');
            }
            if t.active_keys_mask & engine_ipc::KEY_A != 0 {
                keys.push('A');
            }
            if t.active_keys_mask & engine_ipc::KEY_S != 0 {
                keys.push('S');
            }
            if t.active_keys_mask & engine_ipc::KEY_D != 0 {
                keys.push('D');
            }
            if keys.is_empty() {
                keys.push_str("none");
            }

            let stat = |k: &'static str, v: String| {
                div()
                    .h(px(20.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(k),
                    )
                    .child(
                        div()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(11.0))
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .whitespace_nowrap()
                            .child(v),
                    )
            };

            div()
                .flex_1()
                .min_h_0()
                .px(px(12.0))
                .py(px(6.0))
                .flex()
                .gap(px(24.0))
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(stat("编辑器帧率", format!("{editor_fps:.1} ({frames_drawn}帧)")))
                        .child(stat("引擎帧率", format!("{:.1} (均值 {:.2} / P95 {:.2} ms)", t.fps, t.avg_frame_ms, t.p95_frame_ms)))
                        .child(stat("仿真 / 渲染", format!("{:.2} / {:.2} ms (P99 {:.2})", t.sim_ms, t.render_ms, t.p99_frame_ms)))
                        .child(stat("共享表面", res_text))
                        .child(stat("帧序 / 围栏", seq_text))
                        .child(stat("缩放同步", format!("{resize_events}"))),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(stat(
                            "显存池",
                            format!(
                                "{} MB (创建={})",
                                t.vram_pool_bytes / (1024 * 1024),
                                t.vram_creation_count
                            ),
                        ))
                        .child(stat("DX12 验证错误", format!("{}", t.dx12_validation_errors)))
                        .child(stat(
                            "实体 / 线程",
                            format!("{} / {}", t.entity_count, t.worker_threads),
                        ))
                        .child(stat(
                            "左键点击",
                            format!("界面={local_clicks} / 引擎={}", t.left_clicks_received),
                        ))
                        .child(stat(
                            "相机 / 按键",
                            format!(
                                "({:.1},{:.1},{:.1}) [{keys}]",
                                t.camera_pos[0], t.camera_pos[1], t.camera_pos[2]
                            ),
                        )),
                )
                .child(render_frame_sparkline(&t.frame_time_history_ms))
                .into_any_element()
        }
        BottomTab::Plugins => {
            let shader = frame
                .map(|f| f.render_version.clone())
                .unwrap_or_else(|| "none".to_string());

            let plugin_row =
                |id: &'static str, name: &'static str, tier: &'static str, info: String, btn_label: &'static str, req: EditorRequest| {
                    let tx_p = tx.clone();
                    div()
                        .h(px(28.0))
                        .px(px(10.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(rgb(theme::BORDER_HAIRLINE))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .w(px(56.0))
                                        .font_family(theme::MONO_FONT)
                                        .text_size(px(10.0))
                                        .text_color(rgb(theme::ACCENT_STEEL))
                                        .child(tier),
                                )
                                .child(
                                    div()
                                        .w(px(140.0))
                                        .font_family(theme::MONO_FONT)
                                        .text_size(px(11.0))
                                        .text_color(rgb(theme::TEXT_PRIMARY))
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .font_family(theme::MONO_FONT)
                                        .text_size(px(11.0))
                                        .text_color(rgb(theme::TEXT_MUTED))
                                        .child(info),
                                ),
                        )
                        .child(
                            div()
                                .id(SharedString::from(id))
                                .px(px(8.0))
                                .h(px(20.0))
                                .flex()
                                .items_center()
                                .rounded(px(3.0))
                                .bg(rgb(theme::BG_INPUT))
                                .border_1()
                                .border_color(rgb(theme::BORDER_HAIRLINE))
                                .text_size(px(10.0))
                                .text_color(rgb(theme::TEXT_PRIMARY))
                                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                                .cursor_pointer()
                                .on_click(move |_, _, _| {
                                    let _ = tx_p.send(req.clone());
                                })
                                .child(btn_label),
                        )
                };

            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(plugin_row(
                    "plug_reload_logic",
                    "plugin_logic.dll",
                    "L2 HOT",
                    format!("重载次数={} (RON 反射热迁移)", t.logic_reloads),
                    "重载",
                    EditorRequest::ReloadPlugin {
                        plugin: "plugin_logic".into(),
                    },
                ))
                .child(plugin_row(
                    "plug_reload_render",
                    "plugin_render.dll",
                    "L1 HOT",
                    format!("着色器={shader} 重载={}", t.render_reloads),
                    "重载",
                    EditorRequest::ReloadPlugin {
                        plugin: "plugin_render".into(),
                    },
                ))
                .child(plugin_row(
                    "plug_toggle_audio",
                    "plugin_mock_audio.dll",
                    "L1 OPT",
                    "可选模拟音频工作线程".to_string(),
                    "开关",
                    EditorRequest::TogglePlugin {
                        plugin: "plugin_mock_audio".into(),
                    },
                ))
                .into_any_element()
        }
        BottomTab::Assets => {
            let assets = scan_project_assets(Path::new("."));
            let watch_on = t.asset_watch_enabled;
            let tx_watch = tx.clone();
            let mut list = div()
                .id("bottom_assets_scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(10.0))
                .py(px(6.0))
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .h(px(24.0))
                        .px(px(8.0))
                        .mb(px(2.0))
                        .rounded(px(3.0))
                        .bg(rgb(theme::BG_CANVAS))
                        .border_1()
                        .border_color(rgb(theme::BORDER_HAIRLINE))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id("btn_asset_watch_toggle")
                                        .px(px(7.0))
                                        .h(px(18.0))
                                        .flex()
                                        .items_center()
                                        .rounded(px(3.0))
                                        .bg(rgb(if watch_on {
                                            theme::ACCENT_TINT_BG
                                        } else {
                                            theme::BG_INPUT
                                        }))
                                        .border_1()
                                        .border_color(rgb(if watch_on {
                                            theme::ACCENT_STEEL
                                        } else {
                                            theme::BORDER_HAIRLINE
                                        }))
                                        .text_size(px(10.0))
                                        .text_color(rgb(if watch_on {
                                            theme::ACCENT_STEEL
                                        } else {
                                            theme::TEXT_MUTED
                                        }))
                                        .cursor_pointer()
                                        .on_click(move |_, _, _| {
                                            let _ = tx_watch.send(
                                                EditorRequest::SetAssetWatchEnabled {
                                                    enabled: !watch_on,
                                                },
                                            );
                                        })
                                        .child(if watch_on {
                                            i18n.text(MsgKey::WatchOn)
                                        } else {
                                            i18n.text(MsgKey::WatchOff)
                                        }),
                                )
                                .child(
                                    div()
                                        .font_family(theme::MONO_FONT)
                                        .text_size(px(10.0))
                                        .text_color(rgb(theme::TEXT_MUTED))
                                        .child(format!(
                                            "{}: {} / {}",
                                            i18n.text(MsgKey::WatchSummary),
                                            t.watched_asset_count,
                                            t.asset_reloads
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .font_family(theme::MONO_FONT)
                                .text_size(px(10.0))
                                .text_color(rgb(if t.last_asset_reload_error.is_empty() {
                                    theme::STATUS_OK
                                } else {
                                    theme::STATUS_ERR
                                }))
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(if t.last_asset_reload_error.is_empty() {
                                    i18n.text(MsgKey::WatchHealthy)
                                } else {
                                    format!(
                                        "{}: {}",
                                        i18n.text(MsgKey::WatchError),
                                        t.last_asset_reload_error
                                    )
                                }),
                        ),
                );

            if assets.is_empty() {
                list = list.child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(11.0))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(i18n.text(MsgKey::AssetsEmpty)),
                );
            } else {
                for (idx, asset) in assets.into_iter().enumerate() {
                    let tx_a = tx.clone();
                    let tx_r = tx.clone();
                    let badge = asset.kind.badge();
                    let rel = asset.rel_path.clone();
                    let rel_reload = rel.clone();
                    let size_kb = (asset.size_bytes as f64) / 1024.0;
                    let req = match asset.kind {
                        AssetKind::SceneRon => EditorRequest::LoadScene { path: rel.clone() },
                        AssetKind::Prefab => EditorRequest::InstantiatePrefab {
                            path: rel.clone(),
                            offset: [1.5, 0.0, 0.0],
                        },
                        AssetKind::Glb => EditorRequest::LoadGlbAsset { path: rel.clone() },
                        AssetKind::Ktx2 => EditorRequest::LoadKtx2Pair {
                            albedo_path: rel.clone(),
                            mr_path: rel.clone(),
                        },
                        AssetKind::HdrEnv => EditorRequest::LoadHdrEnv { path: rel.clone() },
                    };
                    list = list.child(
                        div()
                            .h(px(24.0))
                            .px(px(8.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .border_b_1()
                            .border_color(rgb(theme::BORDER_HAIRLINE))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .w(px(38.0))
                                            .font_family(theme::MONO_FONT)
                                            .text_size(px(10.0))
                                            .text_color(rgb(theme::ACCENT_STEEL))
                                            .child(badge),
                                    )
                                    .child(
                                        div()
                                            .font_family(theme::MONO_FONT)
                                            .text_size(px(11.0))
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .child(asset.rel_path),
                                    )
                                    .child(
                                        div()
                                            .font_family(theme::MONO_FONT)
                                            .text_size(px(10.0))
                                            .text_color(rgb(theme::TEXT_DIM))
                                            .child(format!("{size_kb:.1} KB")),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("asset_reload_{idx}")))
                                            .px(px(7.0))
                                            .h(px(18.0))
                                            .flex()
                                            .items_center()
                                            .rounded(px(3.0))
                                            .bg(rgb(theme::BG_INPUT))
                                            .border_1()
                                            .border_color(rgb(theme::BORDER_HAIRLINE))
                                            .text_size(px(10.0))
                                            .text_color(rgb(theme::ACCENT_STEEL))
                                            .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                                            .cursor_pointer()
                                            .on_click(move |_, _, _| {
                                                let _ = tx_r.send(
                                                    EditorRequest::ForceReloadAsset {
                                                        relative_path: rel_reload.clone(),
                                                    },
                                                );
                                            })
                                            .child(i18n.text(MsgKey::BtnReload)),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("asset_load_{idx}")))
                                            .px(px(8.0))
                                            .h(px(18.0))
                                            .flex()
                                            .items_center()
                                            .rounded(px(3.0))
                                            .bg(rgb(theme::BG_INPUT))
                                            .border_1()
                                            .border_color(rgb(theme::BORDER_HAIRLINE))
                                            .text_size(px(10.0))
                                            .text_color(rgb(theme::TEXT_PRIMARY))
                                            .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                                            .cursor_pointer()
                                            .on_click(move |_, _, _| {
                                                let _ = tx_a.send(req.clone());
                                            })
                                            .child(i18n.text(MsgKey::BtnLoad)),
                                    ),
                            ),
                    );
                }
            }
            list.into_any_element()
        }
    };

    let (conn_label, conn_color) = if snap.connected {
        if ms_since_update > 400 {
            (i18n.text(MsgKey::StatusPaused), theme::STATUS_WARN)
        } else {
            (i18n.text(MsgKey::StatusConnected), theme::STATUS_OK)
        }
    } else {
        (i18n.text(MsgKey::StatusReconnecting), theme::STATUS_ERR)
    };
    let pid_text = frame
        .map(|f| format!("PID {}", f.pid))
        .unwrap_or_else(|| "PID -".to_string());
    let shader_text = frame
        .map(|f| f.render_version.as_str())
        .unwrap_or("none");
    let vram_mb = t.vram_pool_bytes / (1024 * 1024);

    let drawer = div()
        .h(px(152.0))
        .w_full()
        .bg(rgb(theme::BG_PANEL))
        .border_t_1()
        .border_color(rgb(theme::BORDER_HAIRLINE))
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(26.0))
                .w_full()
                .px(px(6.0))
                .border_b_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(tab_btn("bot_tab_assets", i18n.text(MsgKey::TabAssets), BottomTab::Assets))
                .child(tab_btn("bot_tab_console", i18n.text(MsgKey::TabConsole), BottomTab::Console))
                .child(tab_btn("bot_tab_profiler", i18n.text(MsgKey::TabProfiler), BottomTab::Profiler))
                .child(tab_btn("bot_tab_plugins", i18n.text(MsgKey::TabPlugins), BottomTab::Plugins)),
        )
        .child(tab_content);

    let footer = div()
        .h(px(24.0))
        .w_full()
        .px(px(10.0))
        .bg(rgb(theme::BG_FOOTER))
        .border_t_1()
        .border_color(rgb(theme::BORDER_HAIRLINE))
        .flex()
        .items_center()
        .justify_between()
        .overflow_hidden()
        .font_family(theme::MONO_FONT)
        .text_size(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .whitespace_nowrap()
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded(px(3.0))
                                .bg(rgb(conn_color)),
                        )
                        .child(div().text_color(rgb(conn_color)).child(conn_label)),
                )
                .child(div().text_color(rgb(theme::TEXT_MUTED)).child(pid_text))
                .child(
                    div()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(i18n.format(
                            MsgKey::StatusEntities,
                            &[("count", &t.entity_count.to_string())],
                        )),
                )
                .child(
                    div()
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child(i18n.format(
                            MsgKey::StatusVram,
                            &[("vram", &format!("{vram_mb} MB (creates={})", t.vram_creation_count))],
                        )),
                )
                .child(
                    div()
                        .text_color(rgb(theme::ACCENT_STEEL))
                        .child(shader_text.to_string()),
                ),
        )
        .child(
            div()
                .text_color(rgb(theme::TEXT_DIM))
                .whitespace_nowrap()
                .child(format!(
                    "{} v0.7.0 • GPUI 0.3.0 • DX12",
                    i18n.text(MsgKey::StatusFooterTag)
                )),
        );

    div()
        .w_full()
        .flex()
        .flex_col()
        .font_family(theme::UI_FONT)
        .child(drawer)
        .child(footer)
        .into_any_element()
}

pub fn normalize_sparkline_bars(samples: &[f32], max_height_px: f32) -> Vec<(f32, u32)> {
    let peak = samples
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold(16.67_f32, f32::max);
    samples
        .iter()
        .map(|&raw| {
            let ms = if raw.is_finite() && raw > 0.0 { raw } else { 0.0 };
            let h = ((ms / peak) * max_height_px).clamp(2.0, max_height_px);
            let color = if ms < 8.35 {
                theme::STATUS_OK
            } else if ms < 16.7 {
                theme::ACCENT_STEEL
            } else if ms < 33.4 {
                theme::STATUS_WARN
            } else {
                theme::STATUS_ERR
            };
            (h, color)
        })
        .collect()
}

fn render_frame_sparkline(samples: &[f32]) -> AnyElement {
    const MAX_H: f32 = 76.0;
    let peak = samples
        .iter()
        .copied()
        .filter(|v| v.is_finite() && *v > 0.0)
        .fold(16.67_f32, f32::max);
    let bars = normalize_sparkline_bars(samples, MAX_H);

    let mut graph = div()
        .h(px(MAX_H + 4.0))
        .w_full()
        .px(px(4.0))
        .py(px(2.0))
        .bg(rgb(theme::BG_INPUT))
        .border_1()
        .border_color(rgb(theme::BORDER_HAIRLINE))
        .rounded(px(3.0))
        .flex()
        .items_end()
        .gap(px(2.0));

    if bars.is_empty() {
        graph = graph.child(
            div()
                .text_size(px(10.0))
                .text_color(rgb(theme::TEXT_DIM))
                .child("等待帧耗时采样…"),
        );
    } else {
        for (h, col) in bars {
            graph = graph.child(
                div()
                    .flex_1()
                    .min_w(px(2.0))
                    .h(px(h))
                    .rounded(px(1.0))
                    .bg(rgb(col)),
            );
        }
    }

    div()
        .w(px(248.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme::TEXT_MUTED))
                        .child("帧耗时 (48帧)"),
                )
                .child(
                    div()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(10.0))
                        .text_color(rgb(theme::TEXT_DIM))
                        .child(format!("峰值 {peak:.1} ms")),
                ),
        )
        .child(graph)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparkline_normalizes_and_classifies_latency_bands() {
        let samples = [4.0, 12.0, 24.0, 40.0];
        let bars = normalize_sparkline_bars(&samples, 80.0);
        assert_eq!(bars.len(), 4);
        assert_eq!(bars[0].1, theme::STATUS_OK);
        assert_eq!(bars[1].1, theme::ACCENT_STEEL);
        assert_eq!(bars[2].1, theme::STATUS_WARN);
        assert_eq!(bars[3].1, theme::STATUS_ERR);
        assert!((bars[3].0 - 80.0).abs() < 1e-3);
        assert!(bars[0].0 < bars[1].0 && bars[1].0 < bars[2].0);
    }

    #[test]
    fn sparkline_sanitizes_nan_and_negative_samples() {
        let samples = [f32::NAN, -5.0, f32::INFINITY, 8.0];
        let bars = normalize_sparkline_bars(&samples, 60.0);
        assert_eq!(bars.len(), 4);
        for (h, _) in &bars {
            assert!(h.is_finite() && *h >= 2.0 && *h <= 60.0);
        }
    }
}
