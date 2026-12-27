#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assets_panel;
mod bottom_panel;
mod gizmo;
mod hot_panel;
mod i18n;
mod ipc_client;
mod outliner_panel;
mod place_actors_panel;
mod project_hub;
mod project_manifest;
mod theme;
mod undo;
mod workspace_state;

use std::cell::{Cell, RefCell};
use std::env;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use bottom_panel::BottomTab;
use engine_ipc::{EditorRequest, FieldValueDto, KEY_A, KEY_D, KEY_S, KEY_W};
use gizmo::{
    GizmoAxis, GizmoDragState, compute_drag_rotation_deg, compute_drag_scale,
    compute_drag_translation, gizmo_world_length, hit_test_gizmo_axis, orientation_gizmo_axes,
};
use gpui::{
    App, AppContext, Bounds, Context, ExternalSharedTexture, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ObjectFit, ParentElement, PathBuilder, Pixels, Point, Render,
    ScrollDelta, ScrollEvent, SharedString, StatefulInteractiveElement, Styled, Window, WindowBounds,
    WindowOptions, canvas, div, px, rgb, rgba, size, surface,
};
use i18n::{I18nCatalog, LocaleId, MsgKey};
use ipc_client::IpcClient;
use outliner_panel::OutlinerFilter;
use project_hub::{HubAction, ProjectHubState};
use project_manifest::{
    ActiveProject, ProjectTemplate, create_project_on_disk, open_existing_project,
    pick_folder_native,
};
use undo::{UndoEntry, UndoStack};
use workspace_state::{
    EditorLayoutConfig, SelectionSet, TransformPivot, default_layout_path, load_or_default,
    save_layout_atomic,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AppMode {
    ProjectHub,
    LevelEditor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GizmoTool {
    Select,
    Move,
    Rotate,
    Scale,
}

impl GizmoTool {
    fn label(self, i18n: &I18nCatalog) -> String {
        match self {
            Self::Select => i18n.text(MsgKey::ToolSelect),
            Self::Move => i18n.text(MsgKey::ToolMove),
            Self::Rotate => i18n.text(MsgKey::ToolRotate),
            Self::Scale => i18n.text(MsgKey::ToolScale),
        }
    }
}

struct EditorCli {
    pipe_name: Option<String>,
    auto_verify_secs: Option<f32>,
    stress_resize_secs: Option<f32>,
    auto_host: bool,
    open_project: Option<String>,
    template: Option<String>,
    mode: Option<String>,
    lang: Option<String>,
    spawn_cube: bool,
    width: f32,
    height: f32,
}

impl EditorCli {
    fn parse() -> Self {
        let args: Vec<String> = env::args().collect();
        let arg_val = |flag: &str| {
            args.windows(2)
                .find(|w| w[0] == flag)
                .map(|w| w[1].clone())
        };
        let pipe_name = arg_val("--pipe");
        let auto_verify_secs = arg_val("--auto-verify").and_then(|v| v.parse::<f32>().ok());
        let stress_resize_secs = arg_val("--stress-resize").and_then(|v| v.parse::<f32>().ok());
        let auto_host = args.iter().any(|a| a == "--auto-host");
        let open_project = arg_val("--open-project");
        let template = arg_val("--template");
        let mode = arg_val("--mode");
        let lang = arg_val("--lang");
        let spawn_cube = args.iter().any(|a| a == "--spawn-cube");
        let width = arg_val("--width")
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(1440.0);
        let height = arg_val("--height")
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(900.0);

        Self {
            pipe_name,
            auto_verify_secs,
            stress_resize_secs,
            auto_host,
            open_project,
            template,
            mode,
            lang,
            spawn_cube,
            width,
            height,
        }
    }
}

struct HostChildGuard(Option<std::process::Child>);

impl Drop for HostChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn spawn_packaged_engine_host() -> HostChildGuard {
    let Ok(exe_path) = env::current_exe() else {
        return HostChildGuard(None);
    };
    let Some(exe_dir) = exe_path.parent() else {
        return HostChildGuard(None);
    };
    let _ = env::set_current_dir(exe_dir);
    let host_exe = exe_dir.join("engine_host.exe");
    if !host_exe.exists() {
        return HostChildGuard(None);
    }
    let mut cmd = std::process::Command::new(&host_exe);
    cmd.args(["--render", "--physics"])
        .current_dir(exe_dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    match cmd.spawn() {
        Ok(child) => {
            std::thread::sleep(Duration::from_millis(250));
            HostChildGuard(Some(child))
        }
        Err(err) => {
            eprintln!("[editor_gpui] Failed to spawn sibling engine_host.exe: {err}");
            HostChildGuard(None)
        }
    }
}

struct EditorViewportApp {
    ipc: IpcClient,
    focus_handle: FocusHandle,
    mode: AppMode,
    i18n: I18nCatalog,
    hub: ProjectHubState,
    pending_hub_actions: Rc<RefCell<Vec<HubAction>>>,
    active_project: Option<ActiveProject>,
    show_place_actors: bool,
    layout_cfg: EditorLayoutConfig,
    layout_path: PathBuf,
    selection: Rc<RefCell<SelectionSet>>,
    pivot_mode: TransformPivot,
    camera_preset: &'static str,
    viewport_bounds: Rc<Cell<Bounds<Pixels>>>,
    last_sent_size: (u32, u32),
    resize_events: u64,
    keys_mask: u32,
    rmb_dragging: bool,
    mmb_dragging: bool,
    alt_orbit_dragging: bool,
    gizmo_drag: GizmoDragState,
    drag_entity_bits: u64,
    drag_last_translation: [f32; 3],
    undo_stack: UndoStack,
    spawn_counter: u32,
    last_mouse_pos: Option<Point<Pixels>>,
    local_clicks: u64,
    debug_overlay: bool,
    active_tool: GizmoTool,
    outliner_filter: Rc<Cell<OutlinerFilter>>,
    bottom_tab: Rc<Cell<BottomTab>>,
    started_at: Instant,
    steady_start_at: Option<Instant>,
    steady_start_frames: u64,
    last_frame_at: Instant,
    smoothed_fps: f32,
    frames_drawn: u64,
    unique_engine_frames: u64,
    last_seen_frame_seq: u64,
    generations_seen: u64,
    last_seen_gen: u64,
    zero_frame_draws_after_first: u64,
    auto_verify_secs: Option<f32>,
    stress_resize_secs: Option<f32>,
    last_stress_resize_at: Instant,
    stress_step: usize,
    pending_spawn_cube: bool,
}

impl EditorViewportApp {
    fn new(cli: &EditorCli, cx: &mut Context<Self>) -> Self {
        let now = Instant::now();
        let ipc = IpcClient::connect(cli.pipe_name.clone());
        let mut hub = ProjectHubState::new();
        let mut active_project = None;

        let initial_mode = if let Some(ref m) = cli.mode {
            if m.eq_ignore_ascii_case("editor") {
                AppMode::LevelEditor
            } else {
                AppMode::ProjectHub
            }
        } else if cli.open_project.is_some()
            || cli.template.is_some()
            || cli.auto_verify_secs.is_some()
            || cli.stress_resize_secs.is_some()
            || cli.spawn_cube
        {
            AppMode::LevelEditor
        } else {
            AppMode::ProjectHub
        };

        if let Some(ref proj_path) = cli.open_project {
            if let Ok(proj) = open_existing_project(&PathBuf::from(proj_path)) {
                hub.recent.record(&proj);
                if proj.scene_path.exists() {
                    ipc.send(EditorRequest::LoadScene {
                        path: proj.scene_path.to_string_lossy().to_string(),
                    });
                } else {
                    ipc.send(EditorRequest::LoadTemplateScene {
                        template: proj.template.id().to_string(),
                    });
                }
                active_project = Some(proj);
            }
        } else if let Some(ref tpl_id) = cli.template {
            let tpl = ProjectTemplate::from_id(tpl_id);
            ipc.send(EditorRequest::LoadTemplateScene {
                template: tpl.id().to_string(),
            });
        }

        let mut i18n = I18nCatalog::new(
            cli.lang
                .as_deref()
                .map(LocaleId::from_code)
                .unwrap_or_else(i18n::load_saved_locale),
        );
        let _ = i18n.load_external_locales_dir(std::path::Path::new("locales"));
        let layout_path = default_layout_path();
        let (layout_cfg, layout_warn) = load_or_default(&layout_path);
        if let Some(warn) = layout_warn {
            eprintln!("[editor_gpui] WARN: {warn}");
        }
        let show_place_actors = !layout_cfg.left_collapsed;

        Self {
            ipc,
            focus_handle: cx.focus_handle(),
            mode: initial_mode,
            i18n,
            hub,
            pending_hub_actions: Rc::new(RefCell::new(Vec::new())),
            active_project,
            show_place_actors,
            layout_cfg,
            layout_path,
            selection: Rc::new(RefCell::new(SelectionSet::new())),
            pivot_mode: TransformPivot::BoundingCenter,
            camera_preset: "perspective",
            viewport_bounds: Rc::new(Cell::new(Bounds::default())),
            last_sent_size: (0, 0),
            resize_events: 0,
            keys_mask: 0,
            rmb_dragging: false,
            mmb_dragging: false,
            alt_orbit_dragging: false,
            gizmo_drag: GizmoDragState::default(),
            drag_entity_bits: 0,
            drag_last_translation: [0.0, 0.0, 0.0],
            undo_stack: UndoStack::default(),
            spawn_counter: 0,
            last_mouse_pos: None,
            local_clicks: 0,
            debug_overlay: true,
            active_tool: GizmoTool::Move,
            outliner_filter: Rc::new(Cell::new(OutlinerFilter::All)),
            bottom_tab: Rc::new(Cell::new(BottomTab::Assets)),
            started_at: now,
            steady_start_at: None,
            steady_start_frames: 0,
            last_frame_at: now,
            smoothed_fps: 0.0,
            frames_drawn: 0,
            unique_engine_frames: 0,
            last_seen_frame_seq: 0,
            generations_seen: 0,
            last_seen_gen: 0,
            zero_frame_draws_after_first: 0,
            auto_verify_secs: cli.auto_verify_secs,
            stress_resize_secs: cli.stress_resize_secs,
            last_stress_resize_at: now,
            stress_step: 0,
            pending_spawn_cube: cli.spawn_cube,
        }
    }

    fn enter_project(&mut self, proj: ActiveProject) {
        self.hub.recent.record(&proj);
        if proj.scene_path.exists() {
            self.ipc.send(EditorRequest::LoadScene {
                path: proj.scene_path.to_string_lossy().to_string(),
            });
        } else {
            self.ipc.send(EditorRequest::LoadTemplateScene {
                template: proj.template.id().to_string(),
            });
        }
        self.active_project = Some(proj);
        self.hub.error_message = None;
        self.mode = AppMode::LevelEditor;
        self.last_sent_size = (0, 0);
    }

    fn drain_hub_actions(&mut self) {
        let actions: Vec<HubAction> = self.pending_hub_actions.borrow_mut().drain(..).collect();
        for action in actions {
            match action {
                HubAction::SelectTemplate(tpl) => {
                    self.hub.selected_template = tpl;
                    self.hub.error_message = None;
                }
                HubAction::SetPresetName(name) => {
                    self.hub.project_name = name;
                    self.hub.error_message = None;
                }
                HubAction::BrowseLocation => {
                    if let Some(dir) = pick_folder_native(&self.hub.project_location) {
                        self.hub.project_location = dir;
                    }
                }
                HubAction::OpenExistingDialog => {
                    if let Some(dir) = pick_folder_native(&self.hub.project_location) {
                        match open_existing_project(&PathBuf::from(&dir)) {
                            Ok(proj) => self.enter_project(proj),
                            Err(err) => self.hub.error_message = Some(err),
                        }
                    }
                }
                HubAction::OpenRecent(path) => {
                    match open_existing_project(&PathBuf::from(&path)) {
                        Ok(proj) => self.enter_project(proj),
                        Err(err) => self.hub.error_message = Some(err),
                    }
                }
                HubAction::RemoveRecent(path) => {
                    self.hub.recent.remove(&path);
                }
                HubAction::CreateProject => {
                    match create_project_on_disk(
                        &self.hub.project_location,
                        &self.hub.project_name,
                        self.hub.selected_template,
                    ) {
                        Ok(proj) => {
                            let scene_path = proj.scene_path.to_string_lossy().to_string();
                            self.enter_project(proj);
                            // Persist initial scene manifest right after loading template.
                            self.ipc.send(EditorRequest::SaveScene { path: scene_path });
                        }
                        Err(err) => self.hub.error_message = Some(err),
                    }
                }
                HubAction::QuickLaunchEmpty => {
                    self.ipc.send(EditorRequest::LoadTemplateScene {
                        template: ProjectTemplate::Empty3D.id().to_string(),
                    });
                    self.active_project = None;
                    self.mode = AppMode::LevelEditor;
                    self.last_sent_size = (0, 0);
                }
                HubAction::ToggleLocale => {
                    let next = self.i18n.toggle_zh_en().clone();
                    let _ = i18n::save_locale_pref(&next);
                }
            }
        }
    }

    fn current_scene_save_path(&self) -> String {
        self.active_project
            .as_ref()
            .map(|p| p.scene_path.to_string_lossy().to_string())
            .unwrap_or_else(|| "assets/scene_saved.ron".to_string())
    }

    fn key_bit(key: &str) -> u32 {
        match key {
            "w" | "W" => KEY_W,
            "a" | "A" => KEY_A,
            "s" | "S" => KEY_S,
            "d" | "D" => KEY_D,
            _ => 0,
        }
    }

    fn send_input(&self, yaw_delta: f32, pitch_delta: f32, left_click: Option<[f32; 2]>) {
        self.ipc.send(EditorRequest::ViewportInput {
            keys_mask: self.keys_mask,
            yaw_delta,
            pitch_delta,
            left_click,
        });
    }

    fn persist_layout(&self) {
        let _ = save_layout_atomic(&self.layout_path, &self.layout_cfg);
    }

    fn perform_undo(&mut self) {
        if let Some(batch) = self.undo_stack.undo_batch() {
            for req in batch.to_undo_requests() {
                self.ipc.send(req);
            }
        }
    }

    fn perform_redo(&mut self) {
        if let Some(batch) = self.undo_stack.redo_batch() {
            for req in batch.to_redo_requests() {
                self.ipc.send(req);
            }
        }
    }

    fn on_hub_key_down(
        &mut self,
        ev: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = ev.keystroke.key.as_str();
        if key == "backspace" {
            self.hub.project_name.pop();
            cx.stop_propagation();
            return;
        }
        if key == "enter" {
            self.pending_hub_actions
                .borrow_mut()
                .push(HubAction::CreateProject);
            cx.stop_propagation();
            return;
        }
        if !ev.keystroke.modifiers.control && !ev.keystroke.modifiers.alt {
            if let Some(ref ch) = ev.keystroke.key_char {
                for c in ch.chars() {
                    if (c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == ' ')
                        && self.hub.project_name.len() < 40
                    {
                        self.hub.project_name.push(c);
                    }
                }
                cx.stop_propagation();
            }
        }
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if ev.is_held {
            return;
        }
        if ev.keystroke.modifiers.control {
            if ev.keystroke.key.eq_ignore_ascii_case("z") {
                self.perform_undo();
                cx.stop_propagation();
                return;
            }
            if ev.keystroke.key.eq_ignore_ascii_case("y") {
                self.perform_redo();
                cx.stop_propagation();
                return;
            }
            if ev.keystroke.key.eq_ignore_ascii_case("s") {
                let path = self.current_scene_save_path();
                self.layout_cfg.last_scene_path = Some(path.clone());
                self.persist_layout();
                self.ipc.send(EditorRequest::SaveScene { path });
                cx.stop_propagation();
                return;
            }
            if ev.keystroke.key.eq_ignore_ascii_case("a") {
                let snap = self.ipc.snapshot();
                let filter = self.outliner_filter.get();
                let ids: Vec<u64> = snap
                    .scene
                    .featured_entities
                    .iter()
                    .filter(|e| match filter {
                        OutlinerFilter::All => true,
                        OutlinerFilter::Scene => e.kind != "sim",
                        OutlinerFilter::Sim => e.kind == "sim",
                    })
                    .map(|e| e.entity_bits)
                    .collect();
                self.selection.borrow_mut().select_all(ids);
                if let Some(p) = self.selection.borrow().primary {
                    self.ipc.send(EditorRequest::SelectEntity { entity_bits: p });
                }
                cx.stop_propagation();
                return;
            }
        }

        // When RMB is NOT held, Q/W/E/R switch gizmo tools, '.' toggles pivot, and F focuses.
        if !self.rmb_dragging {
            match ev.keystroke.key.to_ascii_lowercase().as_str() {
                "q" => {
                    self.active_tool = GizmoTool::Select;
                    cx.stop_propagation();
                    return;
                }
                "w" => {
                    self.active_tool = GizmoTool::Move;
                    cx.stop_propagation();
                    return;
                }
                "e" => {
                    self.active_tool = GizmoTool::Rotate;
                    cx.stop_propagation();
                    return;
                }
                "r" => {
                    self.active_tool = GizmoTool::Scale;
                    cx.stop_propagation();
                    return;
                }
                "." | "period" => {
                    self.pivot_mode = self.pivot_mode.toggle();
                    cx.stop_propagation();
                    return;
                }
                "f" => {
                    self.ipc.send(EditorRequest::FocusSelected);
                    cx.stop_propagation();
                    return;
                }
                "delete" | "backspace" => {
                    let targets: Vec<u64> = self.selection.borrow().iter().collect();
                    if !targets.is_empty() {
                        for bits in targets {
                            self.ipc
                                .send(EditorRequest::DespawnEntity { entity_bits: bits });
                        }
                        self.selection.borrow_mut().clear();
                    } else {
                        let bits = self.ipc.snapshot().scene.selected_entity_bits;
                        if bits != 0 {
                            self.ipc
                                .send(EditorRequest::DespawnEntity { entity_bits: bits });
                        }
                    }
                    cx.stop_propagation();
                    return;
                }
                _ => {}
            }
        }

        let bit = Self::key_bit(ev.keystroke.key.as_str());
        if bit != 0 {
            self.keys_mask |= bit;
            self.send_input(0.0, 0.0, None);
            cx.stop_propagation();
        }
    }

    fn on_key_up(&mut self, ev: &KeyUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let bit = Self::key_bit(ev.keystroke.key.as_str());
        if bit != 0 {
            self.keys_mask &= !bit;
            self.send_input(0.0, 0.0, None);
            cx.stop_propagation();
        }
    }

    fn selected_entity_transform(
        snap: &ipc_client::IpcSnapshot,
    ) -> Option<(u64, [f32; 3], [f32; 3], [f32; 3])> {
        let entity_bits = snap.scene.selected_entity_bits;
        if entity_bits == 0 {
            return None;
        }
        for comp in &snap.scene.selected_components {
            if comp.type_path == "engine_sdk::Transform3D" || comp.short_name == "Transform3D" {
                let mut translation = [0.0, 0.0, 0.0];
                let mut rotation_deg = [0.0, 0.0, 0.0];
                let mut scale = [1.0, 1.0, 1.0];
                let mut found = false;
                for field in &comp.fields {
                    if let FieldValueDto::Vec3(v) = field.value {
                        match field.name.as_str() {
                            "translation" => {
                                translation = v;
                                found = true;
                            }
                            "rotation_deg" => rotation_deg = v,
                            "scale" => scale = v,
                            _ => {}
                        }
                    }
                }
                if found {
                    return Some((entity_bits, translation, rotation_deg, scale));
                }
            }
        }
        None
    }

    fn axis_to_u32(axis: GizmoAxis) -> u32 {
        match axis {
            GizmoAxis::X => 1,
            GizmoAxis::Y => 2,
            GizmoAxis::Z => 3,
            GizmoAxis::None => 0,
        }
    }

    fn on_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        match ev.button {
            MouseButton::Right => {
                self.rmb_dragging = true;
                self.last_mouse_pos = Some(ev.position);
            }
            MouseButton::Middle => {
                self.mmb_dragging = true;
                self.last_mouse_pos = Some(ev.position);
            }
            MouseButton::Left => {
                if ev.modifiers.alt {
                    self.alt_orbit_dragging = true;
                    self.last_mouse_pos = Some(ev.position);
                    return;
                }
                let b = self.viewport_bounds.get();
                let bw = f32::from(b.size.width).max(1.0);
                let bh = f32::from(b.size.height).max(1.0);
                let u = ((f32::from(ev.position.x) - f32::from(b.origin.x)) / bw).clamp(0.0, 1.0);
                let v = ((f32::from(ev.position.y) - f32::from(b.origin.y)) / bh).clamp(0.0, 1.0);
                let aspect = bw / bh;

                if matches!(
                    self.active_tool,
                    GizmoTool::Move | GizmoTool::Rotate | GizmoTool::Scale
                ) {
                    let snap = self.ipc.snapshot();
                    if let Some((entity_bits, origin, rot_deg, scale)) =
                        Self::selected_entity_transform(&snap)
                    {
                        let axis_len = gizmo_world_length(origin, snap.telemetry.camera_pos);
                        let axis = hit_test_gizmo_axis(
                            [u, v],
                            origin,
                            snap.telemetry.camera_pos,
                            snap.telemetry.camera_yaw,
                            snap.telemetry.camera_pitch,
                            aspect,
                            axis_len,
                        );
                        if axis != GizmoAxis::None {
                            let start_val = match self.active_tool {
                                GizmoTool::Rotate => rot_deg,
                                GizmoTool::Scale => scale,
                                _ => origin,
                            };
                            self.gizmo_drag = GizmoDragState {
                                active_axis: axis,
                                dragging: true,
                                drag_start_uv: [u, v],
                                start_translation: start_val,
                            };
                            self.drag_entity_bits = entity_bits;
                            self.drag_last_translation = start_val;
                            self.ipc.send(EditorRequest::SetGizmoActiveAxis {
                                axis: Self::axis_to_u32(axis),
                            });
                            return;
                        }
                    }
                }

                self.local_clicks += 1;
                self.send_input(0.0, 0.0, Some([u, v]));
            }
            _ => {}
        }
    }

    fn on_mouse_up(&mut self, ev: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        match ev.button {
            MouseButton::Right => {
                self.rmb_dragging = false;
                self.last_mouse_pos = None;
            }
            MouseButton::Middle => {
                self.mmb_dragging = false;
                self.last_mouse_pos = None;
            }
            MouseButton::Left => {
                if self.alt_orbit_dragging {
                    self.alt_orbit_dragging = false;
                    self.last_mouse_pos = None;
                    return;
                }
                if self.gizmo_drag.dragging && self.drag_entity_bits != 0 {
                    let start = self.gizmo_drag.start_translation;
                    let end = self.drag_last_translation;
                    let dist_sq = (end[0] - start[0]).powi(2)
                        + (end[1] - start[1]).powi(2)
                        + (end[2] - start[2]).powi(2);
                    if dist_sq > 1e-6 {
                        let field_name = match self.active_tool {
                            GizmoTool::Rotate => "rotation_deg",
                            GizmoTool::Scale => "scale",
                            _ => "translation",
                        };
                        self.undo_stack.push(UndoEntry {
                            label: format!(
                                "{} {}",
                                self.active_tool.label(&self.i18n),
                                self.gizmo_drag.active_axis.label()
                            ),
                            entity_bits: self.drag_entity_bits,
                            type_path: "engine_sdk::Transform3D".to_string(),
                            field_name: field_name.to_string(),
                            before: FieldValueDto::Vec3(start),
                            after: FieldValueDto::Vec3(end),
                        });
                    }
                    self.ipc
                        .send(EditorRequest::SetGizmoActiveAxis { axis: 0 });
                }
                self.gizmo_drag.dragging = false;
                self.gizmo_drag.active_axis = GizmoAxis::None;
                self.drag_entity_bits = 0;
            }
            _ => {}
        }
    }

    fn on_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        if self.gizmo_drag.dragging && self.gizmo_drag.active_axis != GizmoAxis::None {
            let b = self.viewport_bounds.get();
            let bw = f32::from(b.size.width).max(1.0);
            let bh = f32::from(b.size.height).max(1.0);
            let u = ((f32::from(ev.position.x) - f32::from(b.origin.x)) / bw).clamp(0.0, 1.0);
            let v = ((f32::from(ev.position.y) - f32::from(b.origin.y)) / bh).clamp(0.0, 1.0);
            let aspect = bw / bh;
            let snap = self.ipc.snapshot();
            if let Some((entity_bits, origin, _, _)) = Self::selected_entity_transform(&snap) {
                let (field_name, new_val) = match self.active_tool {
                    GizmoTool::Rotate => (
                        "rotation_deg",
                        compute_drag_rotation_deg(
                            self.gizmo_drag.active_axis,
                            self.gizmo_drag.drag_start_uv,
                            [u, v],
                            self.gizmo_drag.start_translation,
                            origin,
                            snap.telemetry.camera_pos,
                            snap.telemetry.camera_yaw,
                            snap.telemetry.camera_pitch,
                            aspect,
                        ),
                    ),
                    GizmoTool::Scale => (
                        "scale",
                        compute_drag_scale(
                            self.gizmo_drag.active_axis,
                            self.gizmo_drag.drag_start_uv,
                            [u, v],
                            self.gizmo_drag.start_translation,
                            origin,
                            snap.telemetry.camera_pos,
                            snap.telemetry.camera_yaw,
                            snap.telemetry.camera_pitch,
                            aspect,
                        ),
                    ),
                    _ => (
                        "translation",
                        compute_drag_translation(
                            self.gizmo_drag.active_axis,
                            self.gizmo_drag.drag_start_uv,
                            [u, v],
                            self.gizmo_drag.start_translation,
                            snap.telemetry.camera_pos,
                            snap.telemetry.camera_yaw,
                            snap.telemetry.camera_pitch,
                            aspect,
                        ),
                    ),
                };
                self.drag_last_translation = new_val;
                self.ipc.send(EditorRequest::SetComponentField {
                    entity_bits,
                    type_path: "engine_sdk::Transform3D".to_string(),
                    field_name: field_name.to_string(),
                    value: FieldValueDto::Vec3(new_val),
                });
            }
            return;
        }
        if self.alt_orbit_dragging {
            if let Some(prev) = self.last_mouse_pos {
                let dx = f32::from(ev.position.x) - f32::from(prev.x);
                let dy = f32::from(ev.position.y) - f32::from(prev.y);
                self.ipc.send(EditorRequest::CameraControl {
                    orbit_yaw: dx * 0.008,
                    orbit_pitch: -dy * 0.008,
                    pan_right: 0.0,
                    pan_up: 0.0,
                    zoom_delta: 0.0,
                });
            }
            self.last_mouse_pos = Some(ev.position);
            return;
        }
        if self.mmb_dragging {
            if let Some(prev) = self.last_mouse_pos {
                let dx = f32::from(ev.position.x) - f32::from(prev.x);
                let dy = f32::from(ev.position.y) - f32::from(prev.y);
                self.ipc.send(EditorRequest::CameraControl {
                    orbit_yaw: 0.0,
                    orbit_pitch: 0.0,
                    pan_right: -dx * 0.012,
                    pan_up: dy * 0.012,
                    zoom_delta: 0.0,
                });
            }
            self.last_mouse_pos = Some(ev.position);
            return;
        }
        if self.rmb_dragging {
            if let Some(prev) = self.last_mouse_pos {
                let dx = f32::from(ev.position.x) - f32::from(prev.x);
                let dy = f32::from(ev.position.y) - f32::from(prev.y);
                self.send_input(dx * 0.006, -dy * 0.006, None);
            }
            self.last_mouse_pos = Some(ev.position);
        }
    }

    fn on_scroll_wheel(
        &mut self,
        ev: &ScrollEvent,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        let dy = match ev.delta {
            ScrollDelta::Lines(p) => p.y * 0.45,
            ScrollDelta::Pixels(p) => f32::from(p.y) * 0.015,
        };
        if dy.abs() > 1e-4 {
            self.ipc.send(EditorRequest::CameraControl {
                orbit_yaw: 0.0,
                orbit_pitch: 0.0,
                pan_right: 0.0,
                pan_up: 0.0,
                zoom_delta: dy,
            });
        }
    }
}

impl Render for EditorViewportApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drain_hub_actions();

        let now = Instant::now();
        let dt = now
            .duration_since(self.last_frame_at)
            .as_secs_f32()
            .clamp(0.0002, 0.2);
        self.last_frame_at = now;
        self.frames_drawn += 1;
        if self.steady_start_at.is_none() && self.unique_engine_frames >= 10 {
            self.steady_start_at = Some(now);
            self.steady_start_frames = self.frames_drawn;
        }
        let inst_fps = 1.0 / dt;
        self.smoothed_fps = if self.frames_drawn <= 2 {
            inst_fps
        } else {
            self.smoothed_fps * 0.90 + inst_fps * 0.10
        };

        let snap = self.ipc.snapshot();
        if let Some(ref f) = snap.last_frame {
            if f.frame_seq != self.last_seen_frame_seq {
                self.last_seen_frame_seq = f.frame_seq;
                self.unique_engine_frames += 1;
            }
            if f.generation != self.last_seen_gen {
                self.last_seen_gen = f.generation;
                self.generations_seen += 1;
            }
        } else if self.unique_engine_frames > 0 {
            self.zero_frame_draws_after_first += 1;
        }

        if self.pending_spawn_cube && snap.connected && self.unique_engine_frames >= 3 {
            self.pending_spawn_cube = false;
            self.ipc.send(EditorRequest::SpawnEntity {
                name: "TestCube_01".to_string(),
                kind: "mesh".to_string(),
                translation: [0.0, 0.6, 0.0],
            });
        }

        // Request continuous animation frames for smooth 120 FPS+ presentation.
        window.request_animation_frame();

        if self.mode == AppMode::ProjectHub {
            let queue = Rc::clone(&self.pending_hub_actions);
            let hub_view = project_hub::render_project_hub(&self.hub, &self.i18n, move |act| {
                queue.borrow_mut().push(act);
            });
            return div()
                .id("project_hub_root")
                .size_full()
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(Self::on_hub_key_down))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        window.focus(&this.focus_handle, cx);
                    }),
                )
                .child(hub_view);
        }

        // Sync viewport physical pixel dimensions to engine_host when layout changes.
        let scale = window.scale_factor();
        let vb = self.viewport_bounds.get();
        let phys_w = (f32::from(vb.size.width) * scale).round().max(0.0) as u32;
        let phys_h = (f32::from(vb.size.height) * scale).round().max(0.0) as u32;
        if self.stress_resize_secs.is_none()
            && phys_w >= 64
            && phys_h >= 64
            && (phys_w, phys_h) != self.last_sent_size
        {
            self.last_sent_size = (phys_w, phys_h);
            self.resize_events += 1;
            self.ipc.send(EditorRequest::ResizeViewport {
                width: phys_w,
                height: phys_h,
            });
        }

        // Automated verification / resize stress modes
        if let Some(stress_secs) = self.stress_resize_secs {
            let elapsed = self.started_at.elapsed().as_secs_f32();
            if self.last_stress_resize_at.elapsed() >= Duration::from_millis(80) {
                self.last_stress_resize_at = now;
                let sizes = [
                    (1920, 1080),
                    (1600, 900),
                    (1280, 720),
                    (1024, 640),
                    (1440, 810),
                    (2560, 1440),
                    (1366, 768),
                    (1920, 1080),
                ];
                let (rw, rh) = sizes[self.stress_step % sizes.len()];
                self.stress_step += 1;
                self.resize_events += 1;
                self.ipc
                    .send(EditorRequest::ResizeViewport { width: rw, height: rh });
            }
            if elapsed >= stress_secs {
                let avg_fps = (self.frames_drawn as f32) / elapsed.max(0.1);
                let steady_fps = self
                    .steady_start_at
                    .map(|t| {
                        (self.frames_drawn.saturating_sub(self.steady_start_frames) as f32)
                            / t.elapsed().as_secs_f32().max(0.05)
                    })
                    .unwrap_or(avg_fps);
                println!(
                    "[EDITOR_VERIFY] mode=stress_resize secs={elapsed:.2} frames={} avg_editor_fps={avg_fps:.1} steady_fps={steady_fps:.1} unique_engine_frames={} generations_seen={} resizes_sent={} black_frames={} dx12_val_errs={} vram_mb={} vram_creates={} reconnects={} ui_clicks={} eng_clicks={} shader={}",
                    self.frames_drawn,
                    self.unique_engine_frames,
                    self.generations_seen,
                    self.resize_events,
                    self.zero_frame_draws_after_first,
                    snap.telemetry.dx12_validation_errors,
                    snap.telemetry.vram_pool_bytes / (1024 * 1024),
                    snap.telemetry.vram_creation_count,
                    snap.reconnections,
                    self.local_clicks,
                    snap.telemetry.left_clicks_received,
                    snap.last_frame
                        .as_ref()
                        .map(|f| f.render_version.as_str())
                        .unwrap_or("none")
                );
                let _ = std::io::Write::flush(&mut std::io::stdout());
                cx.quit();
            }
        } else if let Some(verify_secs) = self.auto_verify_secs {
            let elapsed = self.started_at.elapsed().as_secs_f32();
            if elapsed >= verify_secs {
                let avg_fps = (self.frames_drawn as f32) / elapsed.max(0.1);
                let steady_fps = self
                    .steady_start_at
                    .map(|t| {
                        (self.frames_drawn.saturating_sub(self.steady_start_frames) as f32)
                            / t.elapsed().as_secs_f32().max(0.05)
                    })
                    .unwrap_or(avg_fps);
                println!(
                    "[EDITOR_VERIFY] mode=auto_verify secs={elapsed:.2} frames={} avg_editor_fps={avg_fps:.1} steady_fps={steady_fps:.1} unique_engine_frames={} generations_seen={} resizes_sent={} black_frames={} dx12_val_errs={} vram_mb={} vram_creates={} reconnects={} ui_clicks={} eng_clicks={} shader={}",
                    self.frames_drawn,
                    self.unique_engine_frames,
                    self.generations_seen,
                    self.resize_events,
                    self.zero_frame_draws_after_first,
                    snap.telemetry.dx12_validation_errors,
                    snap.telemetry.vram_pool_bytes / (1024 * 1024),
                    snap.telemetry.vram_creation_count,
                    snap.reconnections,
                    self.local_clicks,
                    snap.telemetry.left_clicks_received,
                    snap.last_frame
                        .as_ref()
                        .map(|f| f.render_version.as_str())
                        .unwrap_or("none")
                );
                let _ = std::io::Write::flush(&mut std::io::stdout());
                cx.quit();
            }
        }

        let shared_surface_el = snap.last_frame.as_ref().map(|f| {
            let ext = ExternalSharedTexture {
                pid: f.pid,
                generation: f.generation,
                texture_name: SharedString::from(f.texture_handle_name.clone()),
                texture_handle_raw: f.texture_handle_raw,
                fence_name: SharedString::from(f.fence_handle_name.clone()),
                fence_handle_raw: f.fence_handle_raw,
                fence_value: f.fence_value,
                width: f.width,
                height: f.height,
            };
            surface(ext).object_fit(ObjectFit::Fill).size_full()
        });

        let bounds_cell = Rc::clone(&self.viewport_bounds);
        let bounds_probe = canvas(
            move |bounds, _window, _cx| {
                bounds_cell.set(bounds);
            },
            |_, _, _, _| {},
        )
        .size_full()
        .absolute()
        .top_0()
        .left_0();

        let action_btn = |id: &'static str, label: String, primary: bool| {
            div()
                .id(id)
                .h(px(22.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .rounded(px(4.0))
                .bg(rgb(if primary {
                    theme::ACCENT_STEEL
                } else {
                    theme::BG_INPUT
                }))
                .border_1()
                .border_color(rgb(if primary {
                    theme::ACCENT_STEEL
                } else {
                    theme::BORDER_HAIRLINE
                }))
                .hover(|s| {
                    s.bg(rgb(if primary {
                        theme::ACCENT_STEEL
                    } else {
                        theme::BG_HOVER
                    }))
                })
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgb(if primary {
                    0xFFFFFF
                } else {
                    theme::TEXT_PRIMARY
                }))
                .whitespace_nowrap()
                .cursor_pointer()
                .child(label)
        };

        let divider = || {
            div()
                .w(px(1.0))
                .h(px(16.0))
                .bg(rgb(theme::BORDER_HAIRLINE))
                .mx(px(2.0))
        };

        let project_title = self
            .active_project
            .as_ref()
            .map(|p| format!("{} — {}", p.name, p.display_scene_rel()))
            .unwrap_or_else(|| self.i18n.text(MsgKey::UnsavedSession));

        // Top Menu Bar (aligned with 02_level_editor)
        let menu_item = |label: String| {
            div()
                .px(px(7.0))
                .h(px(20.0))
                .rounded(px(3.0))
                .flex()
                .items_center()
                .text_size(px(11.0))
                .text_color(rgb(theme::TEXT_MUTED))
                .hover(|s| {
                    s.bg(rgb(theme::BG_HOVER))
                        .text_color(rgb(theme::TEXT_PRIMARY))
                })
                .cursor_pointer()
                .child(label)
        };

        let menu_bar = div()
            .h(px(26.0))
            .w_full()
            .bg(rgb(theme::BG_FOOTER))
            .border_b_1()
            .border_color(rgb(theme::BORDER_HAIRLINE))
            .px(px(10.0))
            .flex()
            .items_center()
            .justify_between()
            .font_family(theme::UI_FONT)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .w(px(16.0))
                            .h(px(16.0))
                            .rounded(px(3.0))
                            .bg(rgb(theme::ACCENT_STEEL))
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(9.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(rgb(0xFFFFFF))
                            .mr(px(4.0))
                            .child("09"),
                    )
                    .child(menu_item(self.i18n.text(MsgKey::MenuFile)))
                    .child(menu_item(self.i18n.text(MsgKey::MenuEdit)))
                    .child(menu_item(self.i18n.text(MsgKey::MenuCreate)))
                    .child(menu_item(self.i18n.text(MsgKey::MenuWindow)))
                    .child(menu_item(self.i18n.text(MsgKey::MenuBuild)))
                    .child(menu_item(self.i18n.text(MsgKey::MenuHelp))),
            )
            .child(
                div()
                    .font_family(theme::MONO_FONT)
                    .text_size(px(10.0))
                    .text_color(rgb(theme::TEXT_MUTED))
                    .child(project_title),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("menu_toggle_locale")
                            .px(px(7.0))
                            .h(px(18.0))
                            .rounded(px(3.0))
                            .bg(rgb(theme::ACCENT_TINT_BG))
                            .border_1()
                            .border_color(rgb(theme::ACCENT_STEEL))
                            .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                            .flex()
                            .items_center()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(10.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme::ACCENT_STEEL))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, _| {
                                let next = this.i18n.toggle_zh_en().clone();
                                let _ = i18n::save_locale_pref(&next);
                            }))
                            .child(format!("🌐 {}", self.i18n.active_locale().display_label())),
                    )
                    .child(
                        div()
                            .id("menu_back_to_hub")
                            .px(px(8.0))
                            .h(px(18.0))
                            .rounded(px(3.0))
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
                            .text_color(rgb(theme::TEXT_PRIMARY))
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, _| {
                                this.hub.recent = project_manifest::RecentProjectsStore::load();
                                this.mode = AppMode::ProjectHub;
                            }))
                            .child(format!("← {}", self.i18n.text(MsgKey::BackToHub))),
                    ),
            );

        // Main Toolbar (aligned with 02_level_editor)
        let paused = snap.telemetry.paused;
        let is_playing = snap.telemetry.is_playing;
        let toolbar = div()
            .h(px(34.0))
            .w_full()
            .bg(rgb(theme::BG_CANVAS))
            .border_b_1()
            .border_color(rgb(theme::BORDER_HAIRLINE))
            .px(px(10.0))
            .flex()
            .items_center()
            .gap(px(5.0))
            .overflow_hidden()
            .whitespace_nowrap()
            .font_family(theme::UI_FONT)
            .child(
                action_btn("btn_save_scene", self.i18n.text(MsgKey::BtnSave), false).on_click(cx.listener(|this, _, _, _| {
                    let path = this.current_scene_save_path();
                    this.ipc.send(EditorRequest::SaveScene { path });
                })),
            )
            .child(
                action_btn("btn_undo", self.i18n.text(MsgKey::BtnUndo), self.undo_stack.can_undo()).on_click(cx.listener(
                    |this, _, _, _| {
                        this.perform_undo();
                    },
                )),
            )
            .child(
                action_btn("btn_redo", self.i18n.text(MsgKey::BtnRedo), self.undo_stack.can_redo()).on_click(cx.listener(
                    |this, _, _, _| {
                        this.perform_redo();
                    },
                )),
            )
            .child(divider())
            .child(
                action_btn("btn_toggle_place", self.i18n.text(MsgKey::BtnPlaceActors), self.show_place_actors).on_click(
                    cx.listener(|this, _, _, _| {
                        this.show_place_actors = !this.show_place_actors;
                        this.layout_cfg.left_collapsed = !this.show_place_actors;
                        this.persist_layout();
                    }),
                ),
            )
            .child(
                action_btn("btn_spawn_cube", format!("+ {}", self.i18n.text(MsgKey::ActorCube)), false).on_click(cx.listener(|this, _, _, _| {
                    this.spawn_counter += 1;
                    let n = this.spawn_counter;
                    this.ipc.send(EditorRequest::SpawnEntity {
                        name: format!("Cube_{n:02}"),
                        kind: "mesh".to_string(),
                        translation: [((n as f32) - 1.0) * 1.4, 0.5, 0.0],
                    });
                })),
            )
            .child(div().flex_1())
            // Center Transport Controls (Play PIE / Pause / Step)
            .child(
                action_btn(
                    "btn_play_mode",
                    if is_playing {
                        format!("■ {}", self.i18n.text(MsgKey::BtnStop))
                    } else {
                        format!("▶ {}", self.i18n.text(MsgKey::BtnPlay))
                    },
                    is_playing,
                )
                .on_click(cx.listener(|this, _, _, _| {
                    let currently_playing = this.ipc.snapshot().telemetry.is_playing;
                    this.ipc.send(EditorRequest::SetPlayMode {
                        playing: !currently_playing,
                    });
                })),
            )
            .child(
                action_btn(
                    "btn_play_pause",
                    if paused {
                        self.i18n.text(MsgKey::BtnResume)
                    } else {
                        self.i18n.text(MsgKey::BtnPause)
                    },
                    paused,
                )
                .on_click(cx.listener(|this, _, _, _| {
                    let next = !this.ipc.snapshot().telemetry.paused;
                    this.ipc.send(EditorRequest::SetPaused { paused: next });
                })),
            )
            .child(
                action_btn("btn_step", self.i18n.text(MsgKey::BtnStep), false).on_click(cx.listener(|this, _, _, _| {
                    this.ipc.send(EditorRequest::StepSingleFrame);
                })),
            )
            .child(div().flex_1())
            // Right Engine / Hot-Reload Controls
            .child(
                action_btn("btn_reload_logic", self.i18n.text(MsgKey::BtnReloadLogic), false).on_click(cx.listener(
                    |this, _, _, _| {
                        this.ipc.send(EditorRequest::ReloadPlugin {
                            plugin: "plugin_logic".into(),
                        });
                    },
                )),
            )
            .child(
                action_btn("btn_reload_render", self.i18n.text(MsgKey::BtnReloadRender), false).on_click(cx.listener(
                    |this, _, _, _| {
                        this.ipc.send(EditorRequest::ReloadPlugin {
                            plugin: "plugin_render".into(),
                        });
                    },
                )),
            )
            .child(
                div()
                    .h(px(22.0))
                    .px(px(8.0))
                    .rounded(px(4.0))
                    .bg(rgb(theme::BG_PANEL))
                    .border_1()
                    .border_color(rgb(theme::BORDER_HAIRLINE))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded(px(3.0))
                            .bg(rgb(if snap.connected {
                                theme::STATUS_OK
                            } else {
                                theme::STATUS_WARN
                            })),
                    )
                    .child(
                        div()
                            .font_family(theme::MONO_FONT)
                            .text_size(px(10.0))
                            .text_color(rgb(theme::TEXT_MUTED))
                            .child(if snap.connected {
                                self.i18n.text(MsgKey::HotReloadReady)
                            } else {
                                self.i18n.text(MsgKey::Connecting)
                            }),
                    ),
            );

        // Central 3D Viewport
        let mut viewport = div()
            .id("viewport_3d")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll(cx.listener(Self::on_scroll_wheel))
            .flex_1()
            .min_w_0()
            .h_full()
            .relative()
            .overflow_hidden()
            .bg(rgb(theme::BG_CANVAS))
            .child(bounds_probe);

        if let Some(surf) = shared_surface_el {
            viewport = viewport.child(surf);
        } else {
            viewport = viewport.child(
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(rgb(theme::TEXT_DIM))
                    .child(self.i18n.text(MsgKey::VpWaitingSurface)),
            );
        }

        // Viewport Top-Left Floating Bar: Camera Presets + Lit + Grid
        let preset_btn = |id: &'static str, label: String, preset_key: &'static str| {
            let active = self.camera_preset == preset_key;
            div()
                .id(id)
                .h(px(20.0))
                .px(px(6.0))
                .rounded(px(3.0))
                .bg(rgb(if active {
                    theme::ACCENT_STEEL
                } else {
                    theme::BG_INPUT
                }))
                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                .flex()
                .items_center()
                .font_family(theme::MONO_FONT)
                .text_size(px(10.0))
                .text_color(rgb(if active { 0xFFFFFF } else { theme::TEXT_MUTED }))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, _| {
                    this.camera_preset = preset_key;
                    this.ipc.send(EditorRequest::SetCameraPreset {
                        preset: preset_key.to_string(),
                    });
                }))
                .child(label)
        };

        viewport = viewport.child(
            div()
                .absolute()
                .top(px(8.0))
                .left(px(8.0))
                .p(px(3.0))
                .flex()
                .items_center()
                .gap(px(3.0))
                .rounded(px(5.0))
                .bg(rgba(0x141518cc))
                .border_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .child(preset_btn("vp_cam_persp", self.i18n.text(MsgKey::VpPersp), "perspective"))
                .child(preset_btn("vp_cam_top", self.i18n.text(MsgKey::VpTop), "top"))
                .child(preset_btn("vp_cam_front", self.i18n.text(MsgKey::VpFront), "front"))
                .child(preset_btn("vp_cam_right", self.i18n.text(MsgKey::VpRight), "right"))
                .child(
                    div()
                        .h(px(20.0))
                        .px(px(6.0))
                        .rounded(px(3.0))
                        .bg(rgb(theme::BG_PANEL))
                        .flex()
                        .items_center()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(10.0))
                        .text_color(rgb(theme::STATUS_OK))
                        .child(self.i18n.text(MsgKey::VpLit)),
                )
                .child(
                    div()
                        .id("vp_toggle_dbg")
                        .h(px(20.0))
                        .px(px(6.0))
                        .rounded(px(3.0))
                        .bg(rgb(if self.debug_overlay {
                            theme::ACCENT_TINT_BG
                        } else {
                            theme::BG_INPUT
                        }))
                        .flex()
                        .items_center()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(10.0))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, _| {
                            this.debug_overlay = !this.debug_overlay;
                            this.ipc.send(EditorRequest::SetDebugOverlay {
                                enabled: this.debug_overlay,
                            });
                        }))
                        .child(self.i18n.text(MsgKey::VpGrid)),
                ),
        );

        // Viewport Top-Right Floating Bar: Q/W/E/R Tools + Focus + Live XYZ Orientation Triad
        let vp_tool_btn = |id: &'static str, short: &'static str, tool: GizmoTool| {
            let active = self.active_tool == tool;
            div()
                .id(id)
                .h(px(20.0))
                .px(px(7.0))
                .rounded(px(3.0))
                .bg(rgb(if active {
                    theme::ACCENT_STEEL
                } else {
                    theme::BG_INPUT
                }))
                .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                .flex()
                .items_center()
                .font_family(theme::MONO_FONT)
                .text_size(px(10.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(if active { 0xFFFFFF } else { theme::TEXT_MUTED }))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, _| {
                    this.active_tool = tool;
                }))
                .child(short)
        };

        viewport = viewport.child(
            div()
                .absolute()
                .top(px(8.0))
                .right(px(8.0))
                .p(px(3.0))
                .flex()
                .items_center()
                .gap(px(3.0))
                .rounded(px(5.0))
                .bg(rgba(0x141518cc))
                .border_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .child(vp_tool_btn("vp_tool_q", "Q", GizmoTool::Select))
                .child(vp_tool_btn("vp_tool_w", "W", GizmoTool::Move))
                .child(vp_tool_btn("vp_tool_e", "E", GizmoTool::Rotate))
                .child(vp_tool_btn("vp_tool_r", "R", GizmoTool::Scale))
                .child(
                    div()
                        .id("vp_pivot_btn")
                        .h(px(20.0))
                        .px(px(6.0))
                        .rounded(px(3.0))
                        .bg(rgb(theme::BG_PANEL))
                        .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                        .flex()
                        .items_center()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(10.0))
                        .text_color(rgb(theme::TEXT_MUTED))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, _| {
                            this.pivot_mode = this.pivot_mode.toggle();
                        }))
                        .child({
                            let is_en = matches!(self.i18n.active_locale(), LocaleId::EnUs);
                            let p_lbl = match (self.pivot_mode, is_en) {
                                (TransformPivot::BoundingCenter, true) => "Center",
                                (TransformPivot::BoundingCenter, false) => "中心",
                                (TransformPivot::PrimaryEntity, true) => "Primary",
                                (TransformPivot::PrimaryEntity, false) => "主实体",
                            };
                            let sel_n = self.selection.borrow().len();
                            if sel_n > 1 {
                                format!("{}·{p_lbl} ({sel_n})", self.i18n.text(MsgKey::VpWorld))
                            } else {
                                format!("{}·{p_lbl}", self.i18n.text(MsgKey::VpWorld))
                            }
                        }),
                )
                .child(
                    div()
                        .id("vp_focus_btn")
                        .h(px(20.0))
                        .px(px(6.0))
                        .rounded(px(3.0))
                        .bg(rgb(theme::BG_INPUT))
                        .hover(|s| s.bg(rgb(theme::BG_HOVER)))
                        .flex()
                        .items_center()
                        .font_family(theme::MONO_FONT)
                        .text_size(px(10.0))
                        .text_color(rgb(theme::TEXT_PRIMARY))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, _| {
                            this.ipc.send(EditorRequest::FocusSelected);
                        }))
                        .child(format!("{} (F)", self.i18n.text(MsgKey::VpFocus))),
                ),
        );

        // Live Corner XYZ Orientation Gizmo (projected dynamically from camera yaw/pitch)
        // `orientation_gizmo_axes` already returns axes sorted back-to-front (largest depth_z first).
        let triad_axes =
            orientation_gizmo_axes(snap.telemetry.camera_yaw, snap.telemetry.camera_pitch);
        let triad_stems_canvas = canvas(
            |_bounds, _window, _cx| (),
            move |bounds, _state, window, _cx| {
                let cx = bounds.origin.x + px(38.0);
                let cy = bounds.origin.y + px(38.0);
                let center = Point { x: cx, y: cy };
                // Faint opposite-direction negative stubs for immediate 3D perspective depth
                for (axis, sx, sy, _depth) in triad_axes {
                    let neg_col = match axis {
                        GizmoAxis::X => rgba(0xD9534F55),
                        GizmoAxis::Y => rgba(0x5CB85C55),
                        GizmoAxis::Z => rgba(0x4A88C755),
                        GizmoAxis::None => continue,
                    };
                    let mut pb = PathBuilder::stroke(px(1.5));
                    pb.move_to(center);
                    pb.line_to(Point {
                        x: cx - px(sx * 14.0),
                        y: cy - px(sy * 14.0),
                    });
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, neg_col);
                    }
                }
                // Crisp solid positive-axis stems drawn back-to-front
                for (axis, sx, sy, _depth) in triad_axes {
                    let col = match axis {
                        GizmoAxis::X => rgb(theme::AXIS_X),
                        GizmoAxis::Y => rgb(theme::AXIS_Y),
                        GizmoAxis::Z => rgb(theme::AXIS_Z),
                        GizmoAxis::None => continue,
                    };
                    let mut pb = PathBuilder::stroke(px(2.4));
                    pb.move_to(center);
                    pb.line_to(Point {
                        x: cx + px(sx * 24.0),
                        y: cy + px(sy * 24.0),
                    });
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, col);
                    }
                }
            },
        )
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w(px(76.0))
        .h(px(76.0));

        let mut triad_box = div()
            .absolute()
            .top(px(40.0))
            .right(px(10.0))
            .w(px(76.0))
            .h(px(76.0))
            .rounded(px(38.0))
            .bg(rgba(0x141518d8))
            .border_1()
            .border_color(rgb(theme::BORDER_HAIRLINE))
            .child(triad_stems_canvas)
            .child(
                div()
                    .absolute()
                    .left(px(35.0))
                    .top(px(35.0))
                    .w(px(6.0))
                    .h(px(6.0))
                    .rounded(px(3.0))
                    .bg(rgb(theme::TEXT_PRIMARY)),
            );
        for (axis, sx, sy, _depth) in triad_axes {
            let (lbl, col) = match axis {
                GizmoAxis::X => ("X", theme::AXIS_X),
                GizmoAxis::Y => ("Y", theme::AXIS_Y),
                GizmoAxis::Z => ("Z", theme::AXIS_Z),
                GizmoAxis::None => continue,
            };
            let cx_px = 38.0 + sx * 24.0 - 8.0;
            let cy_px = 38.0 + sy * 24.0 - 8.0;
            triad_box = triad_box.child(
                div()
                    .absolute()
                    .left(px(cx_px))
                    .top(px(cy_px))
                    .w(px(16.0))
                    .h(px(16.0))
                    .rounded(px(8.0))
                    .bg(rgb(col))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(theme::MONO_FONT)
                    .text_size(px(9.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(0xFFFFFF))
                    .child(lbl),
            );
        }
        viewport = viewport.child(triad_box);

        // Bottom-left Telemetry Pill
        let vp_dims = snap
            .last_frame
            .as_ref()
            .map(|f| format!("{}x{}", f.width, f.height))
            .unwrap_or_else(|| format!("{phys_w}x{phys_h}"));
        let frame_ms = if self.smoothed_fps > 0.1 {
            1000.0 / self.smoothed_fps
        } else {
            0.0
        };
        let status_label = if self.gizmo_drag.dragging {
            format!(
                "{:.0} FPS ({frame_ms:.1} ms) • {vp_dims} • {} [{} {}]",
                self.smoothed_fps,
                self.active_tool.label(&self.i18n),
                self.i18n.text(MsgKey::AxisLabel),
                self.gizmo_drag.active_axis.label()
            )
        } else {
            format!(
                "{:.0} FPS ({frame_ms:.1} ms) • {vp_dims} • {}",
                self.smoothed_fps,
                self.active_tool.label(&self.i18n)
            )
        };
        viewport = viewport.child(
            div()
                .absolute()
                .bottom(px(8.0))
                .left(px(8.0))
                .h(px(22.0))
                .px(px(8.0))
                .flex()
                .items_center()
                .rounded(px(4.0))
                .bg(rgba(0x141518cc))
                .border_1()
                .border_color(rgb(theme::BORDER_HAIRLINE))
                .font_family(theme::MONO_FONT)
                .text_size(px(10.0))
                .text_color(rgb(theme::TEXT_MUTED))
                .whitespace_nowrap()
                .child(status_label),
        );

        let host_sel = if snap.scene.selected_entity_bits != 0 {
            Some(snap.scene.selected_entity_bits)
        } else {
            None
        };
        self.selection.borrow_mut().sync_from_host_primary(host_sel);

        let tx = self.ipc.sender();
        let outliner = outliner_panel::render_outliner_panel(
            &snap,
            &self.outliner_filter,
            &self.selection,
            &self.i18n,
            &tx,
        );
        let inspector = hot_panel::render_inspector_panel(&snap, &self.i18n, &tx);
        let bottom = bottom_panel::render_bottom_area(
            &snap,
            self.ipc.ms_since_last_update(),
            &self.bottom_tab,
            self.smoothed_fps,
            self.frames_drawn,
            self.resize_events,
            self.local_clicks,
            &self.i18n,
            &tx,
        );

        let right_dock = div()
            .w(px(self.layout_cfg.right_panel_width))
            .h_full()
            .bg(rgb(theme::BG_PANEL))
            .border_l_1()
            .border_color(rgb(theme::BORDER_HAIRLINE))
            .flex()
            .flex_col()
            .child(outliner)
            .child(inspector);

        let mut workspace_row = div().flex_1().w_full().min_h_0().flex().flex_row();
        if self.show_place_actors {
            workspace_row = workspace_row
                .child(place_actors_panel::render_place_actors_panel(&self.i18n, &tx));
        }
        workspace_row = workspace_row.child(viewport).child(right_dock);

        div()
            .id("level_editor_root")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(theme::BG_CANVAS))
            .child(menu_bar)
            .child(toolbar)
            .child(workspace_row)
            .child(bottom)
    }
}

fn main() {
    let cli = EditorCli::parse();
    let _host_guard = if cli.auto_host {
        spawn_packaged_engine_host()
    } else {
        HostChildGuard(None)
    };
    gpui_platform::application().run(move |cx: &mut App| {
        gpui_component::init(cx);
        let bounds = Bounds::centered(None, size(px(cli.width), px(cli.height)), cx);
        let open_task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            move |_window, cx| cx.new(|cx| EditorViewportApp::new(&cli, cx)),
        );
        cx.spawn(async move |cx| match open_task.await {
            Ok(_) => {
                println!("[editor_gpui] Window opened successfully");
                let _ = std::io::Write::flush(&mut std::io::stdout());
            }
            Err(err) => {
                eprintln!("[editor_gpui] FAILED to open window: {err:?}");
                let _ = cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
}
