mod animation;
mod asset_watcher;
mod cli;
mod dxgi_ring;
mod gltf_loader;
mod hdr_loader;
mod ipc_server;
mod ktx2_loader;
mod mcp_bridge;
mod mcp_core;
mod pak_vfs;
mod picking;
mod plugin_registry;
mod png_capture;
mod profiler;
mod scene_bridge;
mod scene_io;
#[cfg(feature = "static-plugins")]
mod static_plugins;

use std::env;
use std::ffi::c_void;
use std::fs;
use std::io::{self, BufRead, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use animation::AnimationPlayer;
use asset_watcher::{AssetWatchEvent, AssetWatcher, WatchedAssetKind};
use dxgi_ring::{Dx12GpuContext, DxgiSharedSurfaceRing, create_dx12_gpu_context};
use engine_ipc::{EditorRequest, EngineTelemetry, ExternalSlotDescriptor};
use engine_sdk::bevy_reflect::TypeRegistry;
use engine_sdk::bevy_tasks::{ComputeTaskPool, TaskPoolBuilder};
use engine_sdk::full_swap::{
    WorldDynamicSnapshot, capture_and_remove_dynamic_components, restore_dynamic_components,
};
use engine_render_sdk::wgpu;
use engine_render_sdk::{
    CameraState, GpuResourcePool, RENDER_COLOR_FORMAT, RenderFrameContext, RenderPluginVTable,
    SharedSurfaceRing,
};
#[cfg(not(feature = "static-plugins"))]
use engine_render_sdk::RenderPluginEntryFn;
use engine_sdk::*;
use ipc_server::{IpcServerHandle, PublishedIpcState, start_ipc_server};
use libloading::Library;
#[cfg(not(feature = "static-plugins"))]
use libloading::Symbol;
use profiler::FrameProfiler;
use scene_bridge::SceneBridge;

const ENTITY_COUNT: usize = 10_000;
const PROBE_NONCE: u64 = 0x1122_3344_5566_7788;

struct LoadedPlugin {
    name: String,
    shadow_dir: PathBuf,
    vtable: PluginVTable,
    type_registry: TypeRegistry,
    #[allow(dead_code)]
    _library: Option<Library>,
}

impl Drop for LoadedPlugin {
    fn drop(&mut self) {
        self.type_registry = TypeRegistry::default();
    }
}

struct LoadedRenderPlugin {
    name: String,
    render_version: String,
    shadow_dir: PathBuf,
    vtable: RenderPluginVTable,
    state_ptr: *mut c_void,
    #[allow(dead_code)]
    _library: Option<Library>,
}

impl Drop for LoadedRenderPlugin {
    fn drop(&mut self) {
        if !self.state_ptr.is_null() {
            let ptr = self.state_ptr;
            self.state_ptr = std::ptr::null_mut();
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (self.vtable.destroy_state)(ptr);
            }));
        }
    }
}

struct RenderRuntime {
    gpu: Dx12GpuContext,
    /// Persistent ~256 MB VRAM resource pool owned strictly by Host (creation_count == 1).
    gpu_pool: GpuResourcePool,
    surface_ring: Box<dyn SharedSurfaceRing>,
    plugin: Option<LoadedRenderPlugin>,
    default_glb_mesh_id: u32,
    render_reloads: u64,
}

struct EngineHost {
    world: World,
    schedule: Schedule,
    sample_entity: Entity,
    scene_bridge: SceneBridge,
    logic_plugin: Option<LoadedPlugin>,
    pending_logic_snapshot: Option<WorldDynamicSnapshot>,
    physics_plugin: Option<LoadedPlugin>,
    input_plugin: Option<LoadedPlugin>,
    runtime_ui_plugin: Option<LoadedPlugin>,
    navmesh_plugin: Option<LoadedPlugin>,
    behavior_graph_plugin: Option<LoadedPlugin>,
    netcode_plugin: Option<LoadedPlugin>,
    audio_plugin: Option<LoadedPlugin>,
    spatial_audio_plugin: Option<LoadedPlugin>,
    render_runtime: Option<RenderRuntime>,
    ipc_server: Option<IpcServerHandle>,
    ipc_rx: Option<Receiver<EditorRequest>>,
    target_dir: PathBuf,
    #[cfg_attr(feature = "static-plugins", allow(dead_code))]
    shadow_dir: PathBuf,
    #[cfg_attr(feature = "static-plugins", allow(dead_code))]
    shadow_seq: u64,
    reload_count: u64,
    start_instant: Instant,
    last_frame_instant: Instant,
    smoothed_fps: f32,
    paused: bool,
    is_playing: bool,
    pie_snapshot: Option<scene_io::SceneFile>,
    profiler: FrameProfiler,
    anim_player: AnimationPlayer,
    asset_watcher: AssetWatcher,
    asset_reloads: u64,
    last_asset_reload_error: String,
    pending_capture_path: Option<PathBuf>,
    last_capture_bytes: usize,
    dx12_validation: bool,
    initial_size: (u32, u32),
}

fn new_base_type_registry() -> TypeRegistry {
    let mut reg = TypeRegistry::default();
    reg.register::<bool>();
    reg.register::<i32>();
    reg.register::<i64>();
    reg.register::<u32>();
    reg.register::<u64>();
    reg.register::<f32>();
    reg.register::<f64>();
    reg.register::<String>();
    reg
}

fn plugin_dll_filename(base_name: &str) -> String {
    #[cfg(target_os = "windows")]
    {
        format!("{base_name}.dll")
    }
    #[cfg(target_os = "macos")]
    {
        format!("lib{base_name}.dylib")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        format!("lib{base_name}.so")
    }
}

impl EngineHost {
    fn new(dx12_validation: bool, initial_size: (u32, u32)) -> Self {
        ComputeTaskPool::get_or_init(|| {
            TaskPoolBuilder::new()
                .thread_name("engine_worker".into())
                .build()
        });

        let exe_path = env::current_exe().expect("failed to locate engine_host executable");
        let target_dir = exe_path
            .parent()
            .expect("executable has no parent dir")
            .to_path_buf();
        let shadow_dir = target_dir
            .parent()
            .unwrap_or(&target_dir)
            .join("hot_shadow");
        fs::create_dir_all(&shadow_dir).expect("failed to create hot_shadow directory");

        let mut world = World::new();
        world.insert_resource(TickCount(0));
        world.insert_resource(Messages::<PlaySoundMessage>::default());
        world.insert_resource(AudioMetrics::default());
        world.insert_resource(PhysicsMetrics::default());
        world.insert_resource(PhysicsRaycastQueue::default());
        world.insert_resource(PhysicsCollisionQueue::default());
        world.insert_resource(EnhancedInputState::default());
        world.insert_resource(RuntimeHudState {
            viewport_size: [initial_size.0, initial_size.1],
            ..Default::default()
        });
        world.insert_resource(NavMeshState::default());
        world.insert_resource(BehaviorGraphMetrics::default());
        world.insert_resource(NetcodeMetrics::default());
        world.insert_resource(SpatialAudioTelemetry::default());
        world.insert_resource(SpatialAudioBuffer::default());
        world.insert_resource(PanicTrigger::default());
        world.insert_resource(WorkerThreadStats::default());
        world.insert_resource(CameraState::default());

        let mut sample_entity = Entity::PLACEHOLDER;
        let mut featured_entities = Vec::with_capacity(8);
        for i in 0..ENTITY_COUNT {
            let e = world
                .spawn((
                    Position {
                        x: i as f32,
                        y: (i as f32) * 0.5,
                    },
                    Velocity { dx: 1.0, dy: 0.5 },
                ))
                .id();
            match i {
                0 => {
                    sample_entity = e;
                    world.entity_mut(e).insert((
                        NameLabel("MainCamera".into()),
                        Transform3D {
                            translation: [4.8, 3.4, 6.4],
                            rotation_deg: [-20.0, -36.8, 0.0],
                            scale: [1.0, 1.0, 1.0],
                            visible: true,
                        },
                    ));
                    featured_entities.push((e, "camera"));
                }
                1 => {
                    world.entity_mut(e).insert((
                        NameLabel("DirectionalSun".into()),
                        Transform3D {
                            translation: [4.0, 8.0, 5.0],
                            rotation_deg: [-42.0, 32.0, 0.0],
                            scale: [1.0, 1.0, 1.0],
                            visible: true,
                        },
                    ));
                    featured_entities.push((e, "light"));
                }
                2 => {
                    world.entity_mut(e).insert((
                        NameLabel("GroundGrid".into()),
                        Transform3D {
                            translation: [0.0, 0.0, 0.0],
                            rotation_deg: [0.0, 0.0, 0.0],
                            scale: [1.0, 1.0, 1.0],
                            visible: true,
                        },
                    ));
                    featured_entities.push((e, "grid"));
                }
                _ => {}
            }
        }

        let mut scene_bridge = SceneBridge::new(featured_entities, sample_entity);
        scene_bridge.push_log(format!(
            "Booted headless: entities={ENTITY_COUNT}, workers={}",
            ComputeTaskPool::get().thread_num()
        ));

        println!(
            "[engine_host] Booted headless: entities={ENTITY_COUNT}, worker_threads={}, SDK_ID={SDK_ID}",
            ComputeTaskPool::get().thread_num()
        );

        let now = Instant::now();
        let project_root = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let asset_watcher = AssetWatcher::new(
            project_root,
            vec![PathBuf::from("assets"), PathBuf::from("scenes")],
            Some(PathBuf::from("crates").join("plugin_render").join("src")),
            Duration::from_millis(120),
        );
        Self {
            world,
            schedule: Schedule::default(),
            sample_entity,
            scene_bridge,
            logic_plugin: None,
            pending_logic_snapshot: None,
            physics_plugin: None,
            input_plugin: None,
            runtime_ui_plugin: None,
            navmesh_plugin: None,
            behavior_graph_plugin: None,
            netcode_plugin: None,
            audio_plugin: None,
            spatial_audio_plugin: None,
            render_runtime: None,
            ipc_server: None,
            ipc_rx: None,
            target_dir,
            shadow_dir,
            shadow_seq: 0,
            reload_count: 0,
            start_instant: now,
            last_frame_instant: now,
            smoothed_fps: 0.0,
            paused: false,
            is_playing: false,
            pie_snapshot: None,
            profiler: FrameProfiler::default(),
            anim_player: AnimationPlayer::default(),
            asset_watcher,
            asset_reloads: 0,
            last_asset_reload_error: String::new(),
            pending_capture_path: None,
            last_capture_bytes: 0,
            dx12_validation,
            initial_size,
        }
    }

    fn enable_ipc(&mut self, pipe_name: Option<String>) {
        if self.ipc_server.is_none() {
            let (tx, rx) = mpsc::channel();
            self.ipc_server = Some(start_ipc_server(pipe_name, tx));
            self.ipc_rx = Some(rx);
        }
    }

    fn default_plugin_path(&self, base_name: &str) -> PathBuf {
        self.target_dir.join(plugin_dll_filename(base_name))
    }

    #[cfg(not(feature = "static-plugins"))]
    fn stage_shadow_dir(&mut self, source_path: &Path, label: &str) -> Result<(PathBuf, PathBuf), String> {
        if !source_path.exists() {
            return Err(format!("plugin file does not exist: {}", source_path.display()));
        }

        self.shadow_seq += 1;
        let version_dir = self.shadow_dir.join(format!("{label}_v{}", self.shadow_seq));
        fs::create_dir_all(&version_dir)
            .map_err(|e| format!("failed to create shadow dir {}: {e}", version_dir.display()))?;
        let file_name = source_path
            .file_name()
            .ok_or_else(|| format!("invalid plugin filename: {}", source_path.display()))?;
        let shadow_path = version_dir.join(file_name);
        fs::copy(source_path, &shadow_path).map_err(|e| {
            format!(
                "shadow copy failed ({} -> {}): {e}",
                source_path.display(),
                shadow_path.display()
            )
        })?;

        let source_pdb = source_path.with_extension("pdb");
        if source_pdb.exists()
            && let Some(pdb_name) = source_pdb.file_name()
        {
            let _ = fs::copy(&source_pdb, version_dir.join(pdb_name));
        }

        Ok((version_dir, shadow_path))
    }

    fn load_plugin_from_path(
        &mut self,
        source_path: &Path,
        label: &str,
        snapshot: Option<&WorldDynamicSnapshot>,
    ) -> Result<LoadedPlugin, String> {
        #[cfg(feature = "static-plugins")]
        let (version_dir, library, vtable) = {
            let _ = source_path;
            let vt = match label {
                "plugin_logic" => static_plugins::logic_vtable(),
                "plugin_physics" => static_plugins::physics_vtable(),
                "plugin_input" => static_plugins::input_vtable(),
                "plugin_runtime_ui" => static_plugins::runtime_ui_vtable(),
                "plugin_navmesh" => static_plugins::navmesh_vtable(),
                "plugin_behavior_graph" => static_plugins::behavior_graph_vtable(),
                "plugin_netcode" => static_plugins::netcode_vtable(),
                "plugin_mock_audio" => static_plugins::mock_audio_vtable(),
                "plugin_spatial_audio" => static_plugins::spatial_audio_vtable(),
                other => return Err(format!("unknown static plugin: {other}")),
            };
            (PathBuf::new(), None, vt)
        };

        #[cfg(not(feature = "static-plugins"))]
        let (version_dir, library, vtable) = {
            let (version_dir, shadow_path) = self.stage_shadow_dir(source_path, label)?;

            let library = unsafe { Library::new(&shadow_path) }.map_err(|e| {
                let _ = fs::remove_dir_all(&version_dir);
                format!("Library::new({}) failed: {e}", shadow_path.display())
            })?;

            let vtable = unsafe {
                let entry: Symbol<PluginEntryFn> = library
                    .get(b"engine_plugin_entry\0")
                    .map_err(|e| format!("missing symbol 'engine_plugin_entry': {e}"))?;
                entry()
            };
            (version_dir, Some(library), vtable)
        };

        if vtable.abi_version != PLUGIN_ABI_VERSION {
            drop(library);
            let _ = fs::remove_dir_all(&version_dir);
            return Err(format!(
                "ABI version mismatch: host={PLUGIN_ABI_VERSION}, plugin={}",
                vtable.abi_version
            ));
        }

        if vtable.abi_canary != PLUGIN_ABI_CANARY {
            drop(library);
            let _ = fs::remove_dir_all(&version_dir);
            return Err(format!(
                "ABI canary mismatch: expected=0x{PLUGIN_ABI_CANARY:016x}, got=0x{:016x}",
                vtable.abi_canary
            ));
        }

        let probe_res = panic::catch_unwind(AssertUnwindSafe(|| (vtable.vtable_probe)(PROBE_NONCE)));
        let expected_probe = default_vtable_probe(PROBE_NONCE);
        match probe_res {
            Ok(val) if val == expected_probe => {}
            Ok(val) => {
                drop(library);
                let _ = fs::remove_dir_all(&version_dir);
                return Err(format!(
                    "Vtable probe mismatch: expected=0x{expected_probe:016x}, got=0x{val:016x}"
                ));
            }
            Err(_) => {
                drop(library);
                let _ = fs::remove_dir_all(&version_dir);
                return Err("Vtable probe panicked".to_string());
            }
        }

        let plugin_sdk_id = unsafe { (vtable.sdk_id)().as_str().to_owned() };
        if plugin_sdk_id != SDK_ID {
            drop(library);
            let _ = fs::remove_dir_all(&version_dir);
            return Err(format!(
                "SDK_ID mismatch (intercepted before on_load): host='{SDK_ID}', plugin='{plugin_sdk_id}'"
            ));
        }

        let plugin_name = unsafe { (vtable.name)().as_str().to_owned() };

        let mut type_registry = new_base_type_registry();
        if panic::catch_unwind(AssertUnwindSafe(|| {
            (vtable.register_types)(&mut type_registry);
        }))
        .is_err()
        {
            drop(type_registry);
            drop(library);
            let _ = fs::remove_dir_all(&version_dir);
            return Err(format!("plugin '{plugin_name}' panicked during register_types"));
        }

        if let Some(snap) = snapshot {
            let report = restore_dynamic_components(&mut self.world, &type_registry, snap);
            let msg = format!(
                "Full-Swap restore: migrated={}, added={:?}, removed={:?}",
                report.migrated_components, report.added_fields, report.removed_fields
            );
            println!(
                "[engine_host] Full-Swap restore complete: migrated={}, added_fields={:?}, removed_fields={:?}, dropped_types={:?}",
                report.migrated_components,
                report.added_fields,
                report.removed_fields,
                report.dropped_types
            );
            self.scene_bridge.push_log(msg);
        }

        if panic::catch_unwind(AssertUnwindSafe(|| {
            (vtable.on_load)(&mut self.world);
        }))
        .is_err()
        {
            drop(type_registry);
            drop(library);
            let _ = fs::remove_dir_all(&version_dir);
            return Err(format!("plugin '{plugin_name}' panicked during on_load"));
        }

        Ok(LoadedPlugin {
            name: plugin_name,
            shadow_dir: version_dir,
            vtable,
            type_registry,
            _library: library,
        })
    }

    fn load_render_plugin_from_path(
        &mut self,
        source_path: &Path,
        device: &wgpu::Device,
    ) -> Result<LoadedRenderPlugin, String> {
        #[cfg(feature = "static-plugins")]
        let (version_dir, library, vtable) = {
            let _ = source_path;
            (PathBuf::new(), None, static_plugins::render_vtable())
        };

        #[cfg(not(feature = "static-plugins"))]
        let (version_dir, library, vtable) = {
            let (version_dir, shadow_path) = self.stage_shadow_dir(source_path, "plugin_render")?;

            let library = unsafe { Library::new(&shadow_path) }.map_err(|e| {
                let _ = fs::remove_dir_all(&version_dir);
                format!("Library::new({}) failed: {e}", shadow_path.display())
            })?;

            let vtable = unsafe {
                let entry: Symbol<RenderPluginEntryFn> = library
                    .get(b"engine_render_plugin_entry\0")
                    .map_err(|e| format!("missing symbol 'engine_render_plugin_entry': {e}"))?;
                entry()
            };
            (version_dir, Some(library), vtable)
        };

        let (expected_ver, expected_canary) = RenderPluginVTable::expected_abi();
        if vtable.abi_version != expected_ver || vtable.abi_canary != expected_canary {
            drop(library);
            let _ = fs::remove_dir_all(&version_dir);
            return Err("render plugin ABI mismatch".to_string());
        }

        let probe_ok = panic::catch_unwind(AssertUnwindSafe(|| (vtable.vtable_probe)(PROBE_NONCE)))
            .map(|v| v == default_vtable_probe(PROBE_NONCE))
            .unwrap_or(false);
        if !probe_ok {
            drop(library);
            let _ = fs::remove_dir_all(&version_dir);
            return Err("render plugin vtable probe failed".to_string());
        }

        let plugin_sdk_id = unsafe { (vtable.sdk_id)().as_str().to_owned() };
        if plugin_sdk_id != SDK_ID {
            drop(library);
            let _ = fs::remove_dir_all(&version_dir);
            return Err(format!(
                "render plugin SDK_ID mismatch: host='{SDK_ID}', plugin='{plugin_sdk_id}'"
            ));
        }

        let plugin_name = unsafe { (vtable.name)().as_str().to_owned() };
        let render_version = unsafe { (vtable.render_version)().as_str().to_owned() };

        let state_ptr = match panic::catch_unwind(AssertUnwindSafe(|| {
            (vtable.create_state)(device, RENDER_COLOR_FORMAT)
        })) {
            Ok(ptr) if !ptr.is_null() => ptr,
            _ => {
                drop(library);
                let _ = fs::remove_dir_all(&version_dir);
                return Err("render plugin create_state failed or panicked".to_string());
            }
        };

        Ok(LoadedRenderPlugin {
            name: plugin_name,
            render_version,
            shadow_dir: version_dir,
            vtable,
            state_ptr,
            _library: library,
        })
    }

    fn ensure_render_runtime(&mut self) -> Result<(), String> {
        if self.render_runtime.is_some() {
            return Ok(());
        }

        let gpu = create_dx12_gpu_context(self.dx12_validation)?;
        let mut gpu_pool = GpuResourcePool::new(&gpu.device, &gpu.queue);
        let default_glb_mesh_id = match Self::load_default_glb_into_pool(&gpu.device, &mut gpu_pool) {
            Ok(id) => id,
            Err(e) => {
                eprintln!("[engine_host] Warning: default GLB mesh load failed: {e}");
                self.scene_bridge.push_log(format!("Default GLB load failed: {e}"));
                0
            }
        };
        let ring = DxgiSharedSurfaceRing::new(&gpu.device, self.initial_size.0, self.initial_size.1)?;

        println!(
            "[engine_host] DX12 GPU initialized: adapter='{}', validation={}, vram_pool={} MB (creation_count={}, uploaded_meshes={}), ring={}x{}",
            gpu.adapter_name,
            gpu.validation_enabled,
            gpu_pool.total_vram_bytes() / (1024 * 1024),
            gpu_pool.creation_count(),
            gpu_pool.uploaded_mesh_count(),
            self.initial_size.0,
            self.initial_size.1
        );

        let plugin_path = self.default_plugin_path("plugin_render");
        let plugin = self.load_render_plugin_from_path(&plugin_path, &gpu.device)?;

        self.render_runtime = Some(RenderRuntime {
            gpu,
            gpu_pool,
            surface_ring: Box::new(ring),
            plugin: Some(plugin),
            default_glb_mesh_id,
            render_reloads: 0,
        });
        self.asset_watcher.set_enabled(true);
        Ok(())
    }

    fn load_default_glb_into_pool(
        device: &wgpu::Device,
        gpu_pool: &mut GpuResourcePool,
    ) -> Result<u32, String> {
        let glb_rel = PathBuf::from("assets").join("meshes").join("pbr_icosphere.glb");
        if !glb_rel.exists() {
            if let Some(parent) = glb_rel.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
            }
            let bytes = gltf_loader::build_icosphere_glb_bytes(2);
            fs::write(&glb_rel, bytes)
                .map_err(|e| format!("failed to write {}: {e}", glb_rel.display()))?;
        }
        let mesh = gltf_loader::load_glb_file(&glb_rel)?;
        let id = gpu_pool.insert_mesh_buffers(
            device,
            &mesh.name,
            &mesh.vertices,
            &mesh.indices,
            mesh.base_color,
            mesh.metallic,
            mesh.roughness,
        );
        Ok(id)
    }

    fn load_glb_into_runtime(&mut self, path: &Path) -> Result<u32, String> {
        let rt = self
            .render_runtime
            .as_mut()
            .ok_or_else(|| "render runtime is not initialized".to_string())?;
        let mesh = gltf_loader::load_glb_file(path)?;
        let id = rt.gpu_pool.insert_mesh_buffers(
            &rt.gpu.device,
            &mesh.name,
            &mesh.vertices,
            &mesh.indices,
            mesh.base_color,
            mesh.metallic,
            mesh.roughness,
        );
        rt.default_glb_mesh_id = id;
        let msg = format!(
            "Loaded GLB '{}' (id={id}, verts={}, tris={}, vram_creates={})",
            mesh.name,
            mesh.vertices.len(),
            mesh.indices.len() / 3,
            rt.gpu_pool.creation_count()
        );
        println!("[engine_host] {msg}");
        self.scene_bridge.push_log(msg);
        Ok(id)
    }

    fn load_rigged_glb_into_runtime(&mut self, path: &Path) -> Result<(u32, usize, usize), String> {
        if !path.exists()
            && path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("rigged_beacon.glb"))
        {
            gltf_loader::write_procedural_rigged_glb(path)?;
        }
        let rigged = gltf_loader::load_rigged_glb_file(path)?;
        let rt = self
            .render_runtime
            .as_mut()
            .ok_or_else(|| "render runtime is not initialized".to_string())?;
        let id = if rigged.mesh.is_skinned {
            rt.gpu_pool.insert_skinned_mesh_buffers(
                &rt.gpu.device,
                &rigged.mesh.name,
                &rigged.mesh.vertices,
                &rigged.mesh.indices,
                rigged.mesh.base_color,
                rigged.mesh.metallic,
                rigged.mesh.roughness,
            )
        } else {
            rt.gpu_pool.insert_mesh_buffers(
                &rt.gpu.device,
                &rigged.mesh.name,
                &rigged.mesh.vertices,
                &rigged.mesh.indices,
                rigged.mesh.base_color,
                rigged.mesh.metallic,
                rigged.mesh.roughness,
            )
        };
        rt.default_glb_mesh_id = id;
        let vram_creates = rt.gpu_pool.creation_count();
        let clip_count = rigged.clips.len();
        let joint_count = rigged.skeleton.as_ref().map(|s| s.joints.len()).unwrap_or(0);
        if let Some(skel) = rigged.skeleton {
            self.anim_player.load_rig(skel, rigged.clips);
        }
        let msg = format!(
            "Loaded Rigged GLB '{}' (id={id}, joints={joint_count}, clips={clip_count}, vram_creates={vram_creates})",
            rigged.mesh.name
        );
        println!("[engine_host] {msg}");
        self.scene_bridge.push_log(msg);
        Ok((id, joint_count, clip_count))
    }

    fn reload_render_from(&mut self, source_path: &Path) -> Result<Duration, String> {
        let t0 = Instant::now();
        if self.render_runtime.is_none() {
            return Err("render runtime is not initialized".to_string());
        }

        // Fence GPU before destroying old render pipeline & unloading DLL.
        let device_clone = {
            let rt = self.render_runtime.as_mut().unwrap();
            let _ = rt.gpu.device.poll(wgpu::PollType::wait_indefinitely());
            if let Some(old) = rt.plugin.take() {
                let old_dir = old.shadow_dir.clone();
                drop(old);
                let _ = fs::remove_dir_all(old_dir);
            }
            rt.gpu.device.clone()
        };

        // Load new plugin_render.dll WITHOUT touching Host's 256 MB `gpu_pool`!
        let new_plugin = self.load_render_plugin_from_path(source_path, &device_clone)?;
        let rt = self.render_runtime.as_mut().unwrap();
        let ver = new_plugin.render_version.clone();
        let vram_count = rt.gpu_pool.creation_count();
        rt.plugin = Some(new_plugin);
        rt.render_reloads += 1;
        let reloads = rt.render_reloads;

        let elapsed = t0.elapsed();
        let msg = format!(
            "Reload #{reloads} plugin_render ({ver}) in {:.2} ms (vram_creates={vram_count})",
            elapsed.as_secs_f64() * 1000.0
        );
        println!(
            "[engine_host] Reload #{reloads} of plugin_render ({ver}) succeeded in {:.2} ms (vram_creation_count={vram_count})",
            elapsed.as_secs_f64() * 1000.0
        );
        self.scene_bridge.push_log(msg);
        Ok(elapsed)
    }

    fn toggle_render(&mut self) -> Result<bool, String> {
        if self.render_runtime.is_none() {
            self.ensure_render_runtime()?;
            return Ok(true);
        }
        let has_plugin = self
            .render_runtime
            .as_ref()
            .and_then(|rt| rt.plugin.as_ref())
            .is_some();
        if has_plugin {
            let rt = self.render_runtime.as_mut().unwrap();
            let _ = rt.gpu.device.poll(wgpu::PollType::wait_indefinitely());
            if let Some(old) = rt.plugin.take() {
                let old_dir = old.shadow_dir.clone();
                drop(old);
                let _ = fs::remove_dir_all(old_dir);
            }
            println!("[engine_host] Render plugin detached (VRAM pool preserved)");
            self.scene_bridge
                .push_log("Render plugin detached (VRAM pool preserved)");
            Ok(false)
        } else {
            let path = self.default_plugin_path("plugin_render");
            let dev = self.render_runtime.as_ref().unwrap().gpu.device.clone();
            let loaded = self.load_render_plugin_from_path(&path, &dev)?;
            self.render_runtime.as_mut().unwrap().plugin = Some(loaded);
            println!("[engine_host] Render plugin re-attached");
            self.scene_bridge.push_log("Render plugin re-attached");
            Ok(true)
        }
    }

    fn resize_viewport(&mut self, width: u32, height: u32) -> Result<(), String> {
        if let Some(ref mut rt) = self.render_runtime {
            rt.surface_ring.resize(&rt.gpu.device, width, height)?;
        } else {
            self.initial_size = (width.clamp(16, 4096), height.clamp(16, 4096));
        }
        Ok(())
    }

    fn rebuild_schedule(&mut self) {
        self.schedule = Schedule::default();
        if let Some(ref p) = self.input_plugin {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (p.vtable.register_systems)(&mut self.schedule);
            }));
        }
        if let Some(ref p) = self.logic_plugin {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (p.vtable.register_systems)(&mut self.schedule);
            }));
        }
        if let Some(ref p) = self.physics_plugin {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (p.vtable.register_systems)(&mut self.schedule);
            }));
        }
        if let Some(ref p) = self.navmesh_plugin {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (p.vtable.register_systems)(&mut self.schedule);
            }));
        }
        if let Some(ref p) = self.behavior_graph_plugin {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (p.vtable.register_systems)(&mut self.schedule);
            }));
        }
        if let Some(ref p) = self.netcode_plugin {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (p.vtable.register_systems)(&mut self.schedule);
            }));
        }
        if let Some(ref p) = self.audio_plugin {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (p.vtable.register_systems)(&mut self.schedule);
            }));
        }
        if let Some(ref p) = self.spatial_audio_plugin {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (p.vtable.register_systems)(&mut self.schedule);
            }));
        }
        if let Some(ref p) = self.runtime_ui_plugin {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (p.vtable.register_systems)(&mut self.schedule);
            }));
        }
    }

    fn toggle_input(&mut self) -> Result<bool, String> {
        if let Some(old) = self.behavior_graph_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.navmesh_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.runtime_ui_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.input_plugin.take() {
            self.schedule = Schedule::default();
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
            self.rebuild_schedule();
            println!("[engine_host] Input plugin detached");
            self.scene_bridge.push_log("Input plugin detached");
            Ok(false)
        } else {
            let path = self.default_plugin_path("plugin_input");
            let loaded = self.load_plugin_from_path(&path, "plugin_input", None)?;
            self.input_plugin = Some(loaded);
            self.rebuild_schedule();
            println!("[engine_host] Input plugin attached at runtime");
            self.scene_bridge.push_log("Input plugin attached");
            Ok(true)
        }
    }

    fn toggle_behavior_graph(&mut self) -> Result<bool, String> {
        if let Some(old) = self.behavior_graph_plugin.take() {
            self.schedule = Schedule::default();
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
            self.rebuild_schedule();
            println!("[engine_host] Behavior graph plugin detached");
            self.scene_bridge.push_log("Behavior graph plugin detached");
            Ok(false)
        } else {
            let path = self.default_plugin_path("plugin_behavior_graph");
            let loaded = self.load_plugin_from_path(&path, "plugin_behavior_graph", None)?;
            self.behavior_graph_plugin = Some(loaded);
            self.rebuild_schedule();
            println!("[engine_host] Behavior graph plugin attached at runtime");
            self.scene_bridge.push_log("Behavior graph plugin attached");
            Ok(true)
        }
    }

    fn toggle_netcode(&mut self) -> Result<bool, String> {
        if let Some(old) = self.netcode_plugin.take() {
            self.schedule = Schedule::default();
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
            self.rebuild_schedule();
            println!("[engine_host] Netcode plugin detached");
            self.scene_bridge.push_log("Netcode plugin detached");
            Ok(false)
        } else {
            let path = self.default_plugin_path("plugin_netcode");
            let loaded = self.load_plugin_from_path(&path, "plugin_netcode", None)?;
            self.netcode_plugin = Some(loaded);
            self.rebuild_schedule();
            println!("[engine_host] Netcode plugin attached at runtime");
            self.scene_bridge.push_log("Netcode plugin attached");
            Ok(true)
        }
    }

    fn toggle_navmesh(&mut self) -> Result<bool, String> {
        if let Some(old) = self.behavior_graph_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.navmesh_plugin.take() {
            self.schedule = Schedule::default();
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
            self.rebuild_schedule();
            println!("[engine_host] NavMesh plugin detached");
            self.scene_bridge.push_log("NavMesh plugin detached");
            Ok(false)
        } else {
            let path = self.default_plugin_path("plugin_navmesh");
            let loaded = self.load_plugin_from_path(&path, "plugin_navmesh", None)?;
            self.navmesh_plugin = Some(loaded);
            self.rebuild_schedule();
            println!("[engine_host] NavMesh plugin attached at runtime");
            self.scene_bridge.push_log("NavMesh plugin attached");
            Ok(true)
        }
    }

    fn toggle_runtime_ui(&mut self) -> Result<bool, String> {
        if let Some(old) = self.behavior_graph_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.navmesh_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.runtime_ui_plugin.take() {
            self.schedule = Schedule::default();
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
            self.rebuild_schedule();
            println!("[engine_host] Runtime UI plugin detached");
            self.scene_bridge.push_log("Runtime UI plugin detached");
            Ok(false)
        } else {
            let path = self.default_plugin_path("plugin_runtime_ui");
            let loaded = self.load_plugin_from_path(&path, "plugin_runtime_ui", None)?;
            self.runtime_ui_plugin = Some(loaded);
            self.rebuild_schedule();
            println!("[engine_host] Runtime UI plugin attached at runtime");
            self.scene_bridge.push_log("Runtime UI plugin attached");
            Ok(true)
        }
    }

    fn toggle_spatial_audio(&mut self) -> Result<bool, String> {
        if let Some(old) = self.spatial_audio_plugin.take() {
            self.schedule = Schedule::default();
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
            self.rebuild_schedule();
            println!("[engine_host] Spatial audio plugin detached");
            self.scene_bridge.push_log("Spatial audio plugin detached");
            Ok(false)
        } else {
            let path = self.default_plugin_path("plugin_spatial_audio");
            let loaded = self.load_plugin_from_path(&path, "plugin_spatial_audio", None)?;
            self.spatial_audio_plugin = Some(loaded);
            self.rebuild_schedule();
            println!("[engine_host] Spatial audio plugin attached at runtime");
            self.scene_bridge.push_log("Spatial audio plugin attached");
            Ok(true)
        }
    }

    fn export_audio_wav(&self, path: &Path) -> Result<usize, String> {
        let buf = self.world.resource::<SpatialAudioBuffer>();
        let sample_rate = buf.sample_rate;
        let channels = buf.channels;
        let bits_per_sample: u16 = 16;
        let data_bytes = (buf.pcm_i16.len() * 2) as u32;
        let byte_rate = sample_rate * (channels as u32) * (bits_per_sample as u32 / 8);
        let block_align = channels * (bits_per_sample / 8);

        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
        }

        let mut wav = Vec::with_capacity(44 + data_bytes as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        wav.extend_from_slice(b"WAVE");
        wav.extend_from_slice(b"fmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&channels.to_le_bytes());
        wav.extend_from_slice(&sample_rate.to_le_bytes());
        wav.extend_from_slice(&byte_rate.to_le_bytes());
        wav.extend_from_slice(&block_align.to_le_bytes());
        wav.extend_from_slice(&bits_per_sample.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&data_bytes.to_le_bytes());
        for &s in &buf.pcm_i16 {
            wav.extend_from_slice(&s.to_le_bytes());
        }
        fs::write(path, &wav)
            .map_err(|e| format!("failed to write WAV {}: {e}", path.display()))?;
        Ok(wav.len())
    }

    fn toggle_physics(&mut self) -> Result<bool, String> {
        if let Some(old) = self.behavior_graph_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.navmesh_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.runtime_ui_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.input_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.physics_plugin.take() {
            self.schedule = Schedule::default();
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
            self.rebuild_schedule();
            println!("[engine_host] Physics plugin detached");
            self.scene_bridge.push_log("Physics plugin detached");
            Ok(false)
        } else {
            let path = self.default_plugin_path("plugin_physics");
            let loaded = self.load_plugin_from_path(&path, "plugin_physics", None)?;
            self.physics_plugin = Some(loaded);
            self.rebuild_schedule();
            println!("[engine_host] Physics plugin attached at runtime");
            self.scene_bridge.push_log("Physics plugin attached");
            Ok(true)
        }
    }

    fn reload_physics(&mut self) -> Result<Duration, String> {
        let t0 = Instant::now();
        if let Some(old) = self.behavior_graph_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.navmesh_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.runtime_ui_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.input_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.physics_plugin.take() {
            self.schedule = Schedule::default();
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        let path = self.default_plugin_path("plugin_physics");
        let loaded = match self.load_plugin_from_path(&path, "plugin_physics", None) {
            Ok(p) => p,
            Err(e) => {
                self.rebuild_schedule();
                self.scene_bridge.push_log(format!("Reload plugin_physics failed: {e}"));
                return Err(e);
            }
        };
        self.physics_plugin = Some(loaded);
        self.rebuild_schedule();
        let elapsed = t0.elapsed();
        let msg = format!("Reloaded plugin_physics in {:.2} ms", elapsed.as_secs_f64() * 1000.0);
        println!("[engine_host] {msg}");
        self.scene_bridge.push_log(msg);
        Ok(elapsed)
    }

    fn load_initial_logic(&mut self) -> Result<(), String> {
        let path = self.default_plugin_path("plugin_logic");
        let plugin = self.load_plugin_from_path(&path, "plugin_logic", None)?;
        self.scene_bridge
            .push_log(format!("Loaded initial plugin '{}'", plugin.name));
        self.logic_plugin = Some(plugin);
        self.rebuild_schedule();
        let dyn_reg = self.logic_plugin.as_ref().map(|p| &p.type_registry);
        self.scene_bridge
            .force_refresh(&self.world, ENTITY_COUNT, dyn_reg);
        Ok(())
    }

    fn reload_logic_from(&mut self, source_path: &Path) -> Result<Duration, String> {
        let t0 = Instant::now();

        let snapshot = if let Some(ref old) = self.logic_plugin {
            let snap = capture_and_remove_dynamic_components(&mut self.world, &old.type_registry);
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            Some(snap)
        } else {
            self.pending_logic_snapshot.take()
        };

        self.schedule = Schedule::default();

        if let Some(old) = self.logic_plugin.take() {
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }

        let loaded = match self.load_plugin_from_path(source_path, "plugin_logic", snapshot.as_ref()) {
            Ok(p) => p,
            Err(e) => {
                // Keep captured dynamic components and rebuild surviving plugins (e.g. audio).
                self.pending_logic_snapshot = snapshot;
                self.rebuild_schedule();
                self.scene_bridge
                    .push_log(format!("Reload plugin_logic failed: {e}"));
                return Err(e);
            }
        };
        self.logic_plugin = Some(loaded);
        self.rebuild_schedule();
        self.reload_count += 1;

        let elapsed = t0.elapsed();
        let msg = format!(
            "Reload #{} plugin_logic in {:.2} ms",
            self.reload_count,
            elapsed.as_secs_f64() * 1000.0
        );
        println!(
            "[engine_host] Reload #{} of plugin_logic succeeded in {:.2} ms",
            self.reload_count,
            elapsed.as_secs_f64() * 1000.0
        );
        self.scene_bridge.push_log(msg);
        Ok(elapsed)
    }

    fn toggle_audio(&mut self) -> Result<bool, String> {
        if let Some(old) = self.audio_plugin.take() {
            self.schedule = Schedule::default();
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
            self.rebuild_schedule();
            println!("[engine_host] Audio plugin detached (headless zero-audio mode)");
            self.scene_bridge.push_log("Audio plugin detached");
            Ok(false)
        } else {
            let path = self.default_plugin_path("plugin_mock_audio");
            let loaded = self.load_plugin_from_path(&path, "plugin_mock_audio", None)?;
            self.audio_plugin = Some(loaded);
            self.rebuild_schedule();
            println!("[engine_host] Audio plugin attached at runtime");
            self.scene_bridge.push_log("Audio plugin attached");
            Ok(true)
        }
    }

    fn step_render_frame(&mut self) {
        let Some(ref mut rt) = self.render_runtime else {
            return;
        };
        let Some(ref plugin) = rt.plugin else {
            return;
        };

        let (width, height) = rt.surface_ring.size();
        let tick = self.world.resource::<TickCount>().0;
        let elapsed_secs = self.start_instant.elapsed().as_secs_f32();
        let camera = self.world.resource::<CameraState>().clone();
        let extra_mesh_id = rt.default_glb_mesh_id;
        let scene_params = self.scene_bridge.scene_render_params(
            &self.world,
            self.paused,
            camera.rotation_angle,
            extra_mesh_id,
        );
        let dynamic_instances = self
            .scene_bridge
            .collect_dynamic_instances(&self.world, extra_mesh_id);
        let point_lights = self.scene_bridge.collect_point_lights(&self.world);

        let (tex, color_view, depth_view, _slot_idx) = rt.surface_ring.acquire_next_slot();
        let mut encoder = rt
            .gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("engine_host_frame_encoder"),
            });

        let mut ctx = RenderFrameContext {
            device: &rt.gpu.device,
            queue: &rt.gpu.queue,
            encoder: &mut encoder,
            color_view,
            depth_view,
            color_format: RENDER_COLOR_FORMAT,
            width,
            height,
            gpu_pool: &rt.gpu_pool,
            camera: &camera,
            scene_params,
            dynamic_instances: &dynamic_instances,
            point_lights: &point_lights,
            skin_matrices: self.anim_player.skin_matrices(),
            tick,
            elapsed_secs,
        };

        let render_ok = panic::catch_unwind(AssertUnwindSafe(|| {
            (plugin.vtable.render_frame)(plugin.state_ptr, &mut ctx);
        }));
        if render_ok.is_err() {
            eprintln!("[engine_host] CAUGHT panic inside plugin_render::render_frame");
            self.scene_bridge
                .push_log("CAUGHT panic in plugin_render::render_frame");
            return;
        }

        let capture_job = self.pending_capture_path.take().map(|out_path| {
            let (staging, padded_bpr) = png_capture::enqueue_texture_readback(
                &rt.gpu.device,
                &mut encoder,
                tex,
                width,
                height,
            );
            (out_path, staging, padded_bpr)
        });

        // Transition shared DX12 render target back to D3D12_RESOURCE_STATE_COMMON (`PRESENT`)
        // before handing off to cross-process DX11 consumer.
        encoder.transition_resources(
            std::iter::empty(),
            std::iter::once(wgpu::wgt::TextureTransition {
                texture: tex,
                selector: None,
                state: wgpu::wgt::TextureUses::PRESENT,
            }),
        );

        rt.gpu.queue.submit(Some(encoder.finish()));

        if let Some((out_path, staging, padded_bpr)) = capture_job {
            match png_capture::finalize_readback_to_png(
                &rt.gpu.device,
                staging,
                width,
                height,
                padded_bpr,
                &out_path,
            ) {
                Ok(bytes) => {
                    self.last_capture_bytes = bytes;
                    self.scene_bridge.push_log(format!(
                        "[capture] Saved {width}x{height} PNG ({bytes} B) -> {}",
                        out_path.display()
                    ));
                }
                Err(e) => {
                    self.last_capture_bytes = 0;
                    eprintln!("[engine_host] viewport capture error: {e}");
                    self.scene_bridge
                        .push_log(format!("[capture] failed: {e}"));
                }
            }
        }

        if let Err(e) = rt
            .surface_ring
            .signal_after_submit(&rt.gpu.device, &plugin.render_version)
        {
            eprintln!("[engine_host] Shared fence signal error: {e}");
        }
    }

    fn publish_ipc_state(&self) {
        let Some(ref ipc) = self.ipc_server else {
            return;
        };
        let tick = self.world.resource::<TickCount>().0;
        let cam = self.world.resource::<CameraState>();
        let (frame, vram_bytes, vram_count, render_reloads, val_errs) =
            if let Some(ref rt) = self.render_runtime {
                (
                    rt.surface_ring.latest_descriptor(),
                    rt.gpu_pool.total_vram_bytes(),
                    rt.gpu_pool.creation_count(),
                    rt.render_reloads,
                    rt.surface_ring.validation_error_count(&rt.gpu.device),
                )
            } else {
                (None, 0, 0, 0, 0)
            };

        let prof = self.profiler.stats();
        let telemetry = EngineTelemetry {
            tick,
            fps: self.smoothed_fps,
            entity_count: ENTITY_COUNT,
            worker_threads: ComputeTaskPool::get().thread_num(),
            vram_pool_bytes: vram_bytes,
            vram_creation_count: vram_count,
            render_reloads,
            logic_reloads: self.reload_count,
            camera_yaw: cam.yaw,
            camera_pitch: cam.pitch,
            camera_pos: cam.position.to_array(),
            left_clicks_received: cam.left_clicks_received,
            active_keys_mask: cam.active_keys_mask,
            dx12_validation_errors: val_errs,
            paused: self.paused,
            is_playing: self.is_playing,
            avg_frame_ms: prof.avg_frame_ms,
            p95_frame_ms: prof.p95_frame_ms,
            p99_frame_ms: prof.p99_frame_ms,
            sim_ms: prof.last_sim_ms,
            render_ms: prof.last_render_ms,
            exposure: self.scene_bridge.exposure,
            bloom_intensity: self.scene_bridge.bloom_intensity,
            vignette_strength: self.scene_bridge.vignette_strength,
            fog_density: self.scene_bridge.fog_density,
            frame_time_history_ms: self.profiler.recent_samples(48),
            fxaa_enabled: self.scene_bridge.fxaa_enabled,
            ibl_intensity: self.scene_bridge.ibl_intensity,
            hdr_env_loaded: self.scene_bridge.hdr_env_loaded,
            active_anim_clip: self.anim_player.active_clip_name().to_string(),
            anim_playing: self.anim_player.playing,
            anim_joints: self.anim_player.joint_count() as u32,
            anim_clips: self.anim_player.clip_names(),
            active_colliders: self.world.resource::<PhysicsMetrics>().active_colliders,
            last_raycast_hit: self
                .world
                .resource::<PhysicsRaycastQueue>()
                .results
                .last()
                .map(|h| {
                    if h.hit {
                        format!("{} ({}) @{:.2}", h.entity_name, h.shape, h.toi)
                    } else {
                        "MISS".to_string()
                    }
                })
                .unwrap_or_else(|| "NONE".to_string()),
            asset_watch_enabled: self.asset_watcher.is_enabled(),
            watched_asset_count: self.asset_watcher.watched_count(),
            asset_reloads: self.asset_reloads,
            last_asset_reload_error: self.last_asset_reload_error.clone(),
        };

        if let Ok(mut guard) = ipc.shared_state.lock() {
            *guard = PublishedIpcState {
                frame,
                telemetry,
                scene: self.scene_bridge.snapshot().clone(),
            };
        }
    }

    fn drain_ipc_requests(&mut self) {
        let mut pending = Vec::new();
        if let Some(ref rx) = self.ipc_rx {
            while let Ok(req) = rx.try_recv() {
                pending.push(req);
            }
        }

        let had_requests = !pending.is_empty();
        // Coalesce rapid ResizeViewport requests during continuous drag-resize so we allocate once per frame.
        let mut latest_resize: Option<(u32, u32)> = None;
        for req in pending {
            match req {
                EditorRequest::ResizeViewport { width, height } => {
                    latest_resize = Some((width, height));
                }
                EditorRequest::ReloadPlugin { plugin } => match plugin.as_str() {
                    "plugin_render" => {
                        let path = self.default_plugin_path("plugin_render");
                        if let Err(e) = self.reload_render_from(&path) {
                            eprintln!("[engine_host] IPC reload plugin_render failed: {e}");
                            self.scene_bridge
                                .push_log(format!("Reload plugin_render failed: {e}"));
                        }
                    }
                    "plugin_logic" => {
                        let path = self.default_plugin_path("plugin_logic");
                        if let Err(e) = self.reload_logic_from(&path) {
                            eprintln!("[engine_host] IPC reload plugin_logic failed: {e}");
                        }
                    }
                    other => {
                        eprintln!("[engine_host] IPC unknown reload target: {other}");
                        self.scene_bridge
                            .push_log(format!("Unknown reload target: {other}"));
                    }
                },
                EditorRequest::TogglePlugin { plugin } => match plugin.as_str() {
                    "plugin_mock_audio" => {
                        if let Err(e) = self.toggle_audio() {
                            eprintln!("[engine_host] IPC toggle audio failed: {e}");
                            self.scene_bridge
                                .push_log(format!("Toggle audio failed: {e}"));
                        }
                    }
                    "plugin_render" => {
                        if let Err(e) = self.toggle_render() {
                            eprintln!("[engine_host] IPC toggle render failed: {e}");
                            self.scene_bridge
                                .push_log(format!("Toggle render failed: {e}"));
                        }
                    }
                    other => {
                        eprintln!("[engine_host] IPC unknown toggle target: {other}");
                        self.scene_bridge
                            .push_log(format!("Unknown toggle target: {other}"));
                    }
                },
                EditorRequest::ViewportInput {
                    keys_mask,
                    yaw_delta,
                    pitch_delta,
                    left_click,
                } => {
                    let cam_snapshot = {
                        let mut cam = self.world.resource_mut::<CameraState>();
                        cam.active_keys_mask = keys_mask;
                        cam.yaw += yaw_delta;
                        cam.pitch = (cam.pitch + pitch_delta).clamp(-1.45, 1.45);
                        if let Some(uv) = left_click {
                            cam.left_clicks_received += 1;
                            cam.last_click_uv = uv;
                        }
                        cam.clone()
                    };
                    if let Some(uv) = left_click {
                        let (w, h) = self
                            .render_runtime
                            .as_ref()
                            .map(|rt| rt.surface_ring.size())
                            .unwrap_or(self.initial_size);
                        let aspect = (w.max(1) as f32) / (h.max(1) as f32);
                        let _ = self.scene_bridge.pick_entity_at_uv(
                            &self.world,
                            &cam_snapshot,
                            aspect,
                            uv,
                        );
                    }
                }
                EditorRequest::SetPaused { paused } => {
                    self.paused = paused;
                    self.scene_bridge
                        .push_log(if paused { "Simulation paused" } else { "Simulation resumed" });
                }
                EditorRequest::SelectEntity { entity_bits } => {
                    self.scene_bridge.set_selected(entity_bits, &self.world);
                }
                EditorRequest::SetEntityVisible {
                    entity_bits,
                    visible,
                } => {
                    self.scene_bridge
                        .set_entity_visible(&mut self.world, entity_bits, visible);
                }
                EditorRequest::SetComponentField {
                    entity_bits,
                    type_path,
                    field_name,
                    value,
                } => {
                    let dyn_reg = self.logic_plugin.as_ref().map(|p| &p.type_registry);
                    if let Err(e) = self.scene_bridge.set_component_field(
                        &mut self.world,
                        entity_bits,
                        &type_path,
                        &field_name,
                        value,
                        dyn_reg,
                    ) {
                        eprintln!("[engine_host] SetComponentField error: {e}");
                        self.scene_bridge.push_log(format!("Field edit failed: {e}"));
                    }
                }
                EditorRequest::StepSingleFrame => {
                    self.paused = true;
                    self.run_one_sim_tick(1.0 / 60.0);
                    self.scene_bridge.push_log(format!(
                        "Stepped single frame (tick={})",
                        self.world.resource::<TickCount>().0
                    ));
                }
                EditorRequest::ResetHeroTransform => {
                    self.scene_bridge.reset_hero_transform(&mut self.world);
                }
                EditorRequest::SpawnEntity {
                    name,
                    kind,
                    translation,
                } => {
                    if let Err(e) = self.scene_bridge.spawn_scene_entity(
                        &mut self.world,
                        name,
                        kind,
                        translation,
                    ) {
                        eprintln!("[engine_host] SpawnEntity error: {e}");
                        self.scene_bridge.push_log(format!("SpawnEntity failed: {e}"));
                    }
                }
                EditorRequest::DespawnEntity { entity_bits } => {
                    if let Err(e) = self
                        .scene_bridge
                        .despawn_scene_entity(&mut self.world, entity_bits)
                    {
                        eprintln!("[engine_host] DespawnEntity error: {e}");
                        self.scene_bridge
                            .push_log(format!("DespawnEntity failed: {e}"));
                    }
                }
                EditorRequest::DuplicateEntity { entity_bits } => {
                    if let Err(e) = self
                        .scene_bridge
                        .duplicate_scene_entity(&mut self.world, entity_bits)
                    {
                        eprintln!("[engine_host] DuplicateEntity error: {e}");
                        self.scene_bridge
                            .push_log(format!("DuplicateEntity failed: {e}"));
                    }
                }
                EditorRequest::SaveScene { path } => {
                    let scene = self.scene_bridge.capture_scene_file(&self.world);
                    match scene_io::save_scene_file(Path::new(&path), &scene) {
                        Ok(bytes) => self.scene_bridge.push_log(format!(
                            "Saved scene ({} entities, {bytes} bytes) -> {path}",
                            scene.entities.len()
                        )),
                        Err(e) => {
                            eprintln!("[engine_host] SaveScene error: {e}");
                            self.scene_bridge.push_log(format!("SaveScene failed: {e}"));
                        }
                    }
                }
                EditorRequest::LoadScene { path } => match scene_io::load_scene_file(Path::new(&path)) {
                    Ok(scene) => {
                        let _ = self.scene_bridge.apply_scene_file(&mut self.world, &scene);
                    }
                    Err(e) => {
                        eprintln!("[engine_host] LoadScene error: {e}");
                        self.scene_bridge.push_log(format!("LoadScene failed: {e}"));
                    }
                },
                EditorRequest::CameraControl {
                    orbit_yaw,
                    orbit_pitch,
                    pan_right,
                    pan_up,
                    zoom_delta,
                } => {
                    self.world
                        .resource_mut::<CameraState>()
                        .apply_orbit_pan_zoom(orbit_yaw, orbit_pitch, pan_right, pan_up, zoom_delta);
                }
                EditorRequest::LoadGlbAsset { path } => {
                    if let Err(e) = self.load_glb_into_runtime(Path::new(&path)) {
                        eprintln!("[engine_host] LoadGlbAsset error: {e}");
                        self.scene_bridge.push_log(format!("LoadGlbAsset failed: {e}"));
                    }
                }
                EditorRequest::LoadKtx2Pair {
                    albedo_path,
                    mr_path,
                } => {
                    if let Err(e) = self
                        .load_pbr_ktx2_into_runtime(Path::new(&albedo_path), Path::new(&mr_path))
                    {
                        eprintln!("[engine_host] LoadKtx2Pair error: {e}");
                        self.scene_bridge.push_log(format!("LoadKtx2Pair failed: {e}"));
                    }
                }
                EditorRequest::SetParent {
                    entity_bits,
                    parent_name,
                } => {
                    if let Some(child) = Entity::try_from_bits(entity_bits)
                        && let Err(e) = self.scene_bridge.set_parent_by_name(&mut self.world, child, parent_name)
                    {
                        eprintln!("[engine_host] SetParent error: {e}");
                        self.scene_bridge.push_log(format!("SetParent failed: {e}"));
                    }
                }
                EditorRequest::SetDebugOverlay { enabled } => {
                    self.scene_bridge.debug_overlay_enabled = enabled;
                    self.scene_bridge
                        .push_log(format!("Debug wireframe overlay = {}", if enabled { "on" } else { "off" }));
                }
                EditorRequest::SetPlayMode { playing } => {
                    let _ = self.set_play_mode(playing);
                }
                EditorRequest::SavePrefab { entity_bits, path } => {
                    let target = Entity::try_from_bits(entity_bits)
                        .unwrap_or(self.scene_bridge.selected_entity);
                    match self.scene_bridge.capture_prefab(&self.world, target) {
                        Ok(prefab) => match scene_io::save_prefab_file(Path::new(&path), &prefab) {
                            Ok(bytes) => self.scene_bridge.push_log(format!(
                                "Saved prefab '{}' ({} entities, {bytes} B) -> {path}",
                                prefab.root_name,
                                prefab.entities.len()
                            )),
                            Err(e) => {
                                eprintln!("[engine_host] SavePrefab write error: {e}");
                                self.scene_bridge.push_log(format!("SavePrefab failed: {e}"));
                            }
                        },
                        Err(e) => {
                            eprintln!("[engine_host] SavePrefab capture error: {e}");
                            self.scene_bridge.push_log(format!("SavePrefab failed: {e}"));
                        }
                    }
                }
                EditorRequest::InstantiatePrefab { path, offset } => {
                    match scene_io::load_prefab_file(Path::new(&path)) {
                        Ok(prefab) => {
                            if let Err(e) = self.scene_bridge.instantiate_prefab(&mut self.world, &prefab, offset) {
                                eprintln!("[engine_host] InstantiatePrefab error: {e}");
                                self.scene_bridge.push_log(format!("InstantiatePrefab failed: {e}"));
                            }
                        }
                        Err(e) => {
                            eprintln!("[engine_host] InstantiatePrefab load error: {e}");
                            self.scene_bridge.push_log(format!("InstantiatePrefab failed: {e}"));
                        }
                    }
                }
                EditorRequest::SetPostProcess {
                    exposure,
                    bloom_intensity,
                    vignette_strength,
                    fog_density,
                } => {
                    if let Err(e) = self.scene_bridge.set_post_process(
                        exposure,
                        bloom_intensity,
                        vignette_strength,
                        fog_density,
                    ) {
                        eprintln!("[engine_host] SetPostProcess error: {e}");
                        self.scene_bridge.push_log(format!("SetPostProcess failed: {e}"));
                    }
                }
                EditorRequest::SetFxaa { enabled } => {
                    self.scene_bridge.set_fxaa(enabled);
                }
                EditorRequest::AddComponent {
                    entity_bits,
                    component_kind,
                } => {
                    if let Err(e) = self.scene_bridge.add_component_by_kind(
                        &mut self.world,
                        entity_bits,
                        &component_kind,
                    ) {
                        eprintln!("[engine_host] AddComponent error: {e}");
                        self.scene_bridge.push_log(format!("AddComponent failed: {e}"));
                    }
                }
                EditorRequest::RemoveComponent {
                    entity_bits,
                    component_kind,
                } => {
                    if let Err(e) = self.scene_bridge.remove_component_by_kind(
                        &mut self.world,
                        entity_bits,
                        &component_kind,
                    ) {
                        eprintln!("[engine_host] RemoveComponent error: {e}");
                        self.scene_bridge.push_log(format!("RemoveComponent failed: {e}"));
                    }
                }
                EditorRequest::SetIblIntensity { intensity } => {
                    if let Err(e) = self.scene_bridge.set_ibl_intensity(intensity) {
                        eprintln!("[engine_host] SetIblIntensity error: {e}");
                        self.scene_bridge.push_log(format!("SetIblIntensity failed: {e}"));
                    }
                }
                EditorRequest::LoadHdrEnv { path } => {
                    if let Err(e) = self.load_hdr_env_into_runtime(Path::new(&path)) {
                        eprintln!("[engine_host] LoadHdrEnv error: {e}");
                        self.scene_bridge.push_log(format!("LoadHdrEnv failed: {e}"));
                    }
                }
                EditorRequest::LoadRiggedGlb { path } => {
                    if let Err(e) = self.load_rigged_glb_into_runtime(Path::new(&path)) {
                        eprintln!("[engine_host] LoadRiggedGlb error: {e}");
                        self.scene_bridge.push_log(format!("LoadRiggedGlb failed: {e}"));
                    }
                }
                EditorRequest::PlayAnimation { clip, blend_secs } => {
                    match self.anim_player.play_clip(&clip, blend_secs) {
                        Ok(name) => self.scene_bridge.push_log(format!("PlayAnimation clip={name} blend={blend_secs:.2}s")),
                        Err(e) => {
                            eprintln!("[engine_host] PlayAnimation error: {e}");
                            self.scene_bridge.push_log(format!("PlayAnimation failed: {e}"));
                        }
                    }
                }
                EditorRequest::SetAnimPlaying { playing } => {
                    self.anim_player.playing = playing;
                    self.scene_bridge.push_log(format!("Anim playing={playing}"));
                }
                EditorRequest::SetAnimSpeed { speed } => {
                    if let Err(e) = self.anim_player.set_speed(speed) {
                        eprintln!("[engine_host] SetAnimSpeed error: {e}");
                    }
                }
                EditorRequest::PhysicsRaycast {
                    origin,
                    direction,
                    max_toi,
                    layer_mask,
                    include_sensors,
                } => {
                    let id = self.world.resource_mut::<PhysicsRaycastQueue>().push_request(
                        origin,
                        direction,
                        max_toi,
                        layer_mask,
                        include_sensors,
                    );
                    self.scene_bridge
                        .push_log(format!("Queued physics raycast #{id}"));
                }
                EditorRequest::LoadTemplateScene { template } => {
                    self.scene_bridge.load_template_scene(&mut self.world, &template);
                    *self.world.resource_mut::<CameraState>() = CameraState::default();
                }
                EditorRequest::FocusSelected => {
                    let target = self
                        .scene_bridge
                        .selected_world_position(&self.world)
                        .unwrap_or(engine_render_sdk::glam::Vec3::new(0.0, 0.5, 0.0));
                    self.world
                        .resource_mut::<CameraState>()
                        .focus_on(target, 5.5);
                    self.scene_bridge
                        .push_log(format!("Focused camera on ({:.1}, {:.1}, {:.1})", target.x, target.y, target.z));
                }
                EditorRequest::SetCameraPreset { preset } => {
                    self.world
                        .resource_mut::<CameraState>()
                        .apply_preset(&preset);
                    self.scene_bridge
                        .push_log(format!("Camera preset: {preset}"));
                }
                EditorRequest::SetGizmoActiveAxis { .. } => {}
                EditorRequest::SetAssetWatchEnabled { enabled } => {
                    self.asset_watcher.set_enabled(enabled);
                    self.scene_bridge.push_log(format!(
                        "[asset_watcher] Watching {} (tracked={})",
                        if enabled { "enabled" } else { "disabled" },
                        self.asset_watcher.watched_count()
                    ));
                }
                EditorRequest::ForceReloadAsset { relative_path } => {
                    if let Err(e) = self.asset_watcher.enqueue_force_reload(Path::new(&relative_path)) {
                        self.last_asset_reload_error = e.clone();
                        self.scene_bridge
                            .push_log(format!("[asset_watcher] ForceReloadAsset rejected: {e}"));
                    }
                }
                EditorRequest::CaptureViewport { path } => {
                    self.pending_capture_path = Some(PathBuf::from(path));
                }
                EditorRequest::Ping | EditorRequest::GetState => {}
            }
        }

        if let Some((w, h)) = latest_resize
            && let Err(e) = self.resize_viewport(w, h)
        {
            eprintln!("[engine_host] Resize viewport({w}x{h}) error: {e}");
            self.scene_bridge
                .push_log(format!("Resize viewport({w}x{h}) failed: {e}"));
        }

        if had_requests {
            self.publish_ipc_state();
        }
    }

    fn run_one_sim_tick(&mut self, dt: f32) -> bool {
        let mut survived = true;
        let run_result = panic::catch_unwind(AssertUnwindSafe(|| {
            self.schedule.run(&mut self.world);
        }));

        if let Err(payload) = run_result {
            survived = false;
            let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                (*s).to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                "<non-string panic payload>".to_string()
            };
            println!("[engine_host] CAUGHT cross-FFI panic safely (host still alive): {msg}");
            self.scene_bridge
                .push_log(format!("CAUGHT panic: {msg}"));
        }

        self.anim_player.step(dt);
        self.world.resource_mut::<CameraState>().step(dt);
        self.world
            .resource_mut::<Messages<PlaySoundMessage>>()
            .update();
        self.world.resource_mut::<TickCount>().0 += 1;
        survived
    }

    fn set_play_mode(&mut self, playing: bool) -> usize {
        if playing {
            if !self.is_playing {
                self.pie_snapshot = Some(self.scene_bridge.capture_scene_file(&self.world));
                self.is_playing = true;
                self.paused = false;
                self.scene_bridge.push_log("Entered Play-in-Editor (PIE) mode");
            }
            self.scene_bridge.featured_count()
        } else {
            self.is_playing = false;
            if let Some(snap) = self.pie_snapshot.take() {
                let restored = self.scene_bridge.restore_scene_exact(&mut self.world, &snap);
                self.scene_bridge
                    .push_log(format!("Exited PIE mode (restored {restored} entities)"));
                restored
            } else {
                self.scene_bridge.featured_count()
            }
        }
    }

    fn step_frame(&mut self) -> bool {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_frame_instant)
            .as_secs_f32()
            .clamp(0.0005, 0.1);
        self.last_frame_instant = now;
        let inst_fps = 1.0 / dt;
        self.smoothed_fps = if self.smoothed_fps <= 0.1 {
            inst_fps
        } else {
            self.smoothed_fps * 0.92 + inst_fps * 0.08
        };

        let t_sim = Instant::now();
        let survived = if !self.paused {
            self.run_one_sim_tick(dt)
        } else {
            true
        };
        let sim_ms = t_sim.elapsed().as_secs_f32() * 1000.0;

        let t_render = Instant::now();
        self.step_render_frame();
        let render_ms = t_render.elapsed().as_secs_f32() * 1000.0;

        self.process_asset_hot_reloads();

        let total_ms = now.elapsed().as_secs_f32() * 1000.0;
        self.profiler.record(sim_ms, render_ms, total_ms);

        let dyn_reg = self.logic_plugin.as_ref().map(|p| &p.type_registry);
        self.scene_bridge
            .maybe_refresh(&self.world, ENTITY_COUNT, dyn_reg);
        self.publish_ipc_state();
        survived
    }

    fn print_status(&self) {
        let tick = self.world.resource::<TickCount>().0;
        let pos = self
            .world
            .get::<Position>(self.sample_entity)
            .copied()
            .unwrap_or(Position { x: -1.0, y: -1.0 });
        let audio_played = self.world.resource::<AudioMetrics>().played_count;
        let pending_audio_msgs = self
            .world
            .resource::<Messages<PlaySoundMessage>>()
            .len();
        let workers = self
            .world
            .resource::<WorkerThreadStats>()
            .unique_thread_count();
        let logic_name = self
            .logic_plugin
            .as_ref()
            .map(|p| p.name.as_str())
            .unwrap_or("NONE");
        let audio_name = self
            .audio_plugin
            .as_ref()
            .map(|p| p.name.as_str())
            .unwrap_or("NONE");
        let physics_name = self
            .physics_plugin
            .as_ref()
            .map(|p| p.name.as_str())
            .unwrap_or("NONE");
        let phys = self.world.resource::<PhysicsMetrics>();
        let spatial_name = self
            .spatial_audio_plugin
            .as_ref()
            .map(|p| p.name.as_str())
            .unwrap_or("NONE");
        let sp_tel = self.world.resource::<SpatialAudioTelemetry>();

        let selected_name = self.scene_bridge.selected_entity_name(&self.world);
        let parented_count = self.scene_bridge.parented_entities_count(&self.world);
        let play_str = if self.is_playing { "play" } else { "edit" };
        println!(
            "[STATUS] tick={tick} pos0=({:.1},{:.1}) reloads={} workers_seen={} audio_played={} audio_buf_len={} logic={} audio={} physics={physics_name} phys_steps={} phys_bounces={} spatial_audio={spatial_name} spatial_frames={} spatial_voices={} spatial_db={:.1} spatial_dev={} spatial_dev_frames={} featured_entities={} selected={selected_name} parented_entities={parented_count} play_mode={play_str} colliders={} raycast_hits={}",
            pos.x,
            pos.y,
            self.reload_count,
            workers,
            audio_played,
            pending_audio_msgs,
            logic_name,
            audio_name,
            phys.steps,
            phys.bounces,
            sp_tel.mixed_frames,
            sp_tel.voices_triggered,
            sp_tel.last_peak_db,
            if sp_tel.device_active { "on" } else { "off" },
            sp_tel.device_frames_played,
            self.scene_bridge.featured_count(),
            phys.active_colliders,
            phys.raycast_hits
        );
    }

    fn print_render_status(&self) {
        if let Some(ref rt) = self.render_runtime {
            let desc = rt
                .surface_ring
                .latest_descriptor()
                .unwrap_or_else(ExternalSlotDescriptor::default);
            let val_errs = rt.surface_ring.validation_error_count(&rt.gpu.device);
            let render_name = rt
                .plugin
                .as_ref()
                .map(|p| p.name.as_str())
                .unwrap_or("NONE");
            let sm = rt.gpu_pool.shadow_map_size();
            let dyn_insts = self
                .scene_bridge
                .collect_dynamic_instances(&self.world, rt.default_glb_mesh_id);
            let dyn_count = dyn_insts.len();
            let dyn_glb_count = dyn_insts.iter().filter(|i| i.mesh_id != 0).count();
            let pl_count = self.scene_bridge.collect_point_lights(&self.world).len();
            let dbg_flag = if self.scene_bridge.debug_overlay_enabled { "on" } else { "off" };
            let fxaa_flag = if self.scene_bridge.fxaa_enabled { "on" } else { "off" };
            let hdr_env_flag = if rt.gpu_pool.hdr_env_loaded() { "on" } else { "off" };
            let anim_playing_flag = if self.anim_player.playing { "on" } else { "off" };
            let prof = self.profiler.stats();
            println!(
                "[RENDER_STATUS] plugin={render_name} version={} gen={} frame_seq={} size={}x{} tex={} fence={} fence_val={} vram_mb={} vram_creation_count={} render_reloads={} dx12_val_errs={val_errs} fps={:.1} uploaded_meshes={} shadow_map={sm}x{sm} textures={} ktx2_textures={} dynamic_instances={dyn_count} dynamic_glb_instances={dyn_glb_count} point_lights={pl_count} skybox=on debug_overlay={dbg_flag} exposure={:.2} fog={:.3} p95_ms={:.2} hdr_post=on fxaa={fxaa_flag} bloom_mips=3 csm_cascades={} hdr_env={hdr_env_flag} ibl={:.2} skinned_joints={} anim_clip={} anim_playing={anim_playing_flag} watched_assets={} asset_reloads={}",
                desc.render_version,
                desc.generation,
                desc.frame_seq,
                desc.width,
                desc.height,
                desc.texture_handle_name,
                desc.fence_handle_name,
                desc.fence_value,
                rt.gpu_pool.total_vram_bytes() / (1024 * 1024),
                rt.gpu_pool.creation_count(),
                rt.render_reloads,
                self.smoothed_fps,
                rt.gpu_pool.uploaded_mesh_count(),
                rt.gpu_pool.texture_count(),
                rt.gpu_pool.ktx2_texture_count(),
                self.scene_bridge.exposure,
                self.scene_bridge.fog_density,
                prof.p95_frame_ms,
                engine_render_sdk::CSM_CASCADES,
                self.scene_bridge.ibl_intensity,
                self.anim_player.joint_count(),
                self.anim_player.active_clip_name(),
                self.asset_watcher.watched_count(),
                self.asset_reloads
            );
        } else {
            println!("[RENDER_STATUS] disabled");
        }
    }

    fn load_pbr_ktx2_into_runtime(
        &mut self,
        albedo_path: &Path,
        mr_path: &Path,
    ) -> Result<(u32, u32), String> {
        let Some(ref mut rt) = self.render_runtime else {
            return Err("render runtime is disabled".to_string());
        };
        if !albedo_path.exists() || !mr_path.exists() {
            ktx2_loader::write_procedural_pbr_ktx2_pair(albedo_path, mr_path, 64)?;
        }
        let albedo = ktx2_loader::load_ktx2_file(albedo_path)?;
        let mr = ktx2_loader::load_ktx2_file(mr_path)?;
        rt.gpu_pool.replace_material_textures(
            &rt.gpu.device,
            &rt.gpu.queue,
            albedo.width,
            albedo.height,
            &albedo.rgba8,
            albedo.color_space == ktx2_loader::Ktx2ColorSpace::Srgb,
            mr.width,
            mr.height,
            &mr.rgba8,
        );
        self.scene_bridge.push_log(format!(
            "Loaded KTX2 PBR pair ({}x{})",
            albedo.width, albedo.height
        ));
        Ok((albedo.width, albedo.height))
    }

    fn load_hdr_env_into_runtime(&mut self, path: &Path) -> Result<(u32, u32), String> {
        let Some(ref mut rt) = self.render_runtime else {
            return Err("render runtime is disabled".to_string());
        };
        if !path.exists() {
            hdr_loader::write_procedural_studio_hdr(path, 256, 128)?;
        }
        let decoded = hdr_loader::load_hdr_file(path)?;
        rt.gpu_pool.replace_env_hdr_texture(
            &rt.gpu.device,
            &rt.gpu.queue,
            decoded.width,
            decoded.height,
            &decoded.rgba16f_bytes,
        );
        self.scene_bridge.hdr_env_loaded = true;
        self.scene_bridge.dirty = true;
        self.scene_bridge.push_log(format!(
            "Loaded HDR env '{}' ({}x{})",
            path.display(),
            decoded.width,
            decoded.height
        ));
        Ok((decoded.width, decoded.height))
    }

    fn process_asset_hot_reloads(&mut self) {
        let events = self.asset_watcher.poll_ready_events(4);
        for event in events {
            match self.apply_hot_asset_event(&event) {
                Ok(true) => {
                    self.asset_reloads += 1;
                    self.last_asset_reload_error.clear();
                    let msg = format!(
                        "[asset_watcher] Reloaded {} ({}, total={})",
                        event.relative_path.display(),
                        event.kind.as_str(),
                        self.asset_reloads
                    );
                    println!("[engine_host] {msg}");
                    self.scene_bridge.push_log(msg);
                }
                Ok(false) => {}
                Err(err) => {
                    let rel = event.relative_path.display().to_string();
                    match self.asset_watcher.schedule_retry(event, &err) {
                        Ok(delay) => {
                            self.scene_bridge.push_log(format!(
                                "[asset_watcher] Transient IO error on {rel}, retry in {}ms",
                                delay.as_millis()
                            ));
                        }
                        Err(_) => {
                            let msg = format!("{rel}: {err}");
                            self.last_asset_reload_error = msg.clone();
                            eprintln!("[engine_host] [asset_watcher] Reload failed (rolled back): {msg}");
                            self.scene_bridge.push_log(format!(
                                "[asset_watcher] Reload failed (rolled back): {msg}"
                            ));
                        }
                    }
                }
            }
        }
    }

    fn apply_hot_asset_event(&mut self, event: &AssetWatchEvent) -> Result<bool, String> {
        match event.kind {
            WatchedAssetKind::Glb => {
                if !event.abs_path.exists() {
                    return Err("glb file missing on disk".to_string());
                }
                let is_rigged = event
                    .relative_path
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .contains("rigged");
                if is_rigged {
                    self.load_rigged_glb_into_runtime(&event.abs_path)?;
                } else {
                    self.load_glb_into_runtime(&event.abs_path)?;
                }
                Ok(true)
            }
            WatchedAssetKind::Ktx2 => {
                if !event.abs_path.exists() {
                    return Err("ktx2 file missing on disk".to_string());
                }
                let (cand_albedo, cand_mr) = asset_watcher::resolve_ktx2_pair(&event.abs_path);
                let albedo = if cand_albedo.is_file() {
                    cand_albedo
                } else {
                    event.abs_path.clone()
                };
                let mr = if cand_mr.is_file() {
                    cand_mr
                } else {
                    event.abs_path.clone()
                };
                self.load_pbr_ktx2_into_runtime(&albedo, &mr)?;
                Ok(true)
            }
            WatchedAssetKind::Hdr => {
                if !event.abs_path.exists() {
                    return Err("hdr file missing on disk".to_string());
                }
                self.load_hdr_env_into_runtime(&event.abs_path)?;
                Ok(true)
            }
            WatchedAssetKind::Wgsl => {
                if self.render_runtime.is_none() {
                    return Ok(false);
                }
                #[cfg(feature = "static-plugins")]
                {
                    self.scene_bridge.push_log(format!(
                        "[asset_watcher] WGSL '{}' changed (static-plugins build; dylib reload skipped)",
                        event.relative_path.display()
                    ));
                    return Ok(false);
                }
                #[cfg(not(feature = "static-plugins"))]
                {
                    let plugin_path = self.default_plugin_path("plugin_render");
                    self.reload_render_from(&plugin_path)?;
                    Ok(true)
                }
            }
            WatchedAssetKind::SceneOrPrefabRon => {
                self.scene_bridge.push_log(format!(
                    "[asset_watcher] Disk change detected for {} (EditorNotifiedOnly; dirty scene preserved)",
                    event.relative_path.display()
                ));
                Ok(false)
            }
        }
    }

    fn shutdown(&mut self) {
        self.asset_watcher.set_enabled(false);
        self.ipc_server = None;
        self.schedule = Schedule::default();

        if let Some(mut rt) = self.render_runtime.take() {
            let _ = rt.gpu.device.poll(wgpu::PollType::wait_indefinitely());
            if let Some(old) = rt.plugin.take() {
                let old_dir = old.shadow_dir.clone();
                drop(old);
                let _ = fs::remove_dir_all(old_dir);
            }
        }

        if let Some(old) = self.behavior_graph_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.netcode_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.navmesh_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.runtime_ui_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.input_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.physics_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.spatial_audio_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.audio_plugin.take() {
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        if let Some(old) = self.logic_plugin.take() {
            let _ = capture_and_remove_dynamic_components(&mut self.world, &old.type_registry);
            let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                (old.vtable.on_unload)(&mut self.world);
            }));
            let old_shadow = old.shadow_dir.clone();
            drop(old);
            let _ = fs::remove_dir_all(old_shadow);
        }
        println!("[engine_host] Clean shutdown complete.");
    }
}

fn run_script_mode(host: &mut EngineHost) {
    println!("[engine_host] Script mode ready.");
    let _ = io::stdout().flush();

    let stdin = io::stdin();
    for line in stdin.lock().lines() {
        let Ok(raw) = line else {
            break;
        };
        let cmd = raw.trim();
        if cmd.is_empty() {
            continue;
        }
        let mut parts = cmd.splitn(2, ' ');
        let verb = parts.next().unwrap_or("");
        let arg = parts.next().map(str::trim).unwrap_or("");

        host.drain_ipc_requests();

        match verb {
            "tick" => {
                let n: u64 = arg.parse().unwrap_or(1);
                for _ in 0..n {
                    host.step_frame();
                }
                println!("[OK] tick {n}");
            }
            "status" => {
                host.print_status();
                println!("[OK] status");
            }
            "render_status" => {
                host.print_render_status();
                println!("[OK] render_status");
            }
            "reload" => {
                let path = host.default_plugin_path("plugin_logic");
                match host.reload_logic_from(&path) {
                    Ok(_) => println!("[OK] reload"),
                    Err(e) => println!("[ERR] reload: {e}"),
                }
            }
            "reload_path" => {
                let path = PathBuf::from(arg);
                match host.reload_logic_from(&path) {
                    Ok(_) => println!("[OK] reload_path"),
                    Err(e) => println!("[ERR] reload_path: {e}"),
                }
            }
            "reload_render" => {
                let path = host.default_plugin_path("plugin_render");
                match host.reload_render_from(&path) {
                    Ok(_) => println!("[OK] reload_render"),
                    Err(e) => println!("[ERR] reload_render: {e}"),
                }
            }
            "reload_render_path" => {
                let path = PathBuf::from(arg);
                match host.reload_render_from(&path) {
                    Ok(_) => println!("[OK] reload_render_path"),
                    Err(e) => println!("[ERR] reload_render_path: {e}"),
                }
            }
            "toggle_render" => match host.toggle_render() {
                Ok(enabled) => println!("[OK] toggle_render enabled={enabled}"),
                Err(e) => println!("[ERR] toggle_render: {e}"),
            },
            "resize" => {
                let dims: Vec<u32> = arg
                    .split_whitespace()
                    .filter_map(|s| s.parse::<u32>().ok())
                    .collect();
                if dims.len() == 2 {
                    match host.resize_viewport(dims[0], dims[1]) {
                        Ok(_) => println!("[OK] resize {}x{}", dims[0], dims[1]),
                        Err(e) => println!("[ERR] resize: {e}"),
                    }
                } else {
                    println!("[ERR] resize expects: resize <width> <height>");
                }
            }
            "try_load_bad" => {
                let path = PathBuf::from(arg);
                match host.load_plugin_from_path(&path, "bad_probe", None) {
                    Ok(_) => println!("[ERR] unexpected load success for bad plugin"),
                    Err(e) => println!("[OK] rejected bad plugin: {e}"),
                }
            }
            "toggle_audio" => match host.toggle_audio() {
                Ok(enabled) => println!("[OK] toggle_audio enabled={enabled}"),
                Err(e) => println!("[ERR] toggle_audio: {e}"),
            },
            "toggle_physics" => match host.toggle_physics() {
                Ok(enabled) => println!("[OK] toggle_physics enabled={enabled}"),
                Err(e) => println!("[ERR] toggle_physics: {e}"),
            },
            "toggle_input" => match host.toggle_input() {
                Ok(enabled) => println!("[OK] toggle_input enabled={enabled}"),
                Err(e) => println!("[ERR] toggle_input: {e}"),
            },
            "toggle_runtime_ui" => match host.toggle_runtime_ui() {
                Ok(enabled) => println!("[OK] toggle_runtime_ui enabled={enabled}"),
                Err(e) => println!("[ERR] toggle_runtime_ui: {e}"),
            },
            "toggle_navmesh" => match host.toggle_navmesh() {
                Ok(enabled) => println!("[OK] toggle_navmesh enabled={enabled}"),
                Err(e) => println!("[ERR] toggle_navmesh: {e}"),
            },
            "toggle_behavior_graph" => match host.toggle_behavior_graph() {
                Ok(enabled) => println!("[OK] toggle_behavior_graph enabled={enabled}"),
                Err(e) => println!("[ERR] toggle_behavior_graph: {e}"),
            },
            "bt_spawn_guard" => {
                host.world.spawn((
                    NameLabel("AiGuard_01".into()),
                    Transform3D::default(),
                    NavAgent3D::default(),
                    BehaviorTreeAgent {
                        graph_name: "patrol_and_chase".into(),
                        ..Default::default()
                    },
                ));
                println!("[OK] bt_spawn_guard spawned AiGuard_01");
            }
            "bt_float" => {
                let parts: Vec<&str> = arg.split_whitespace().collect();
                if parts.len() == 2
                    && let Ok(v) = parts[1].parse::<f32>()
                {
                    host.world
                        .resource_mut::<BehaviorGraphMetrics>()
                        .global_floats
                        .insert(parts[0].to_string(), v);
                    println!("[OK] bt_float {}={v}", parts[0]);
                } else {
                    println!("[ERR] bt_float expects: bt_float <key> <f32>");
                }
            }
            "bt_status" => {
                let m = host.world.resource::<BehaviorGraphMetrics>();
                let sounds = m.sounds_emitted;
                let active = m.active_agents;
                let ticks = m.total_ticks;
                let mut action = String::from("NONE");
                let mut target = [0.0f32; 3];
                let mut q = host.world.query::<(&BehaviorTreeAgent, &NavAgent3D)>();
                if let Some((bt, nav)) = q.iter(&host.world).next() {
                    action = bt.last_action.clone();
                    target = nav.target;
                }
                println!(
                    "[BT_STATUS] active={active} ticks={ticks} action={action} nav_target=({:.1},{:.1},{:.1}) sounds={sounds}",
                    target[0], target[1], target[2]
                );
            }
            "toggle_netcode" => match host.toggle_netcode() {
                Ok(enabled) => println!("[OK] toggle_netcode enabled={enabled}"),
                Err(e) => println!("[ERR] toggle_netcode: {e}"),
            },
            "net_spawn_pair" => {
                host.world.spawn((
                    NameLabel("NetServerPlayer".into()),
                    Transform3D {
                        translation: [1.0, 0.0, 2.0],
                        ..Default::default()
                    },
                    NetReplicated {
                        net_id: 1,
                        owner_client: 1,
                        authority: true,
                        last_ack_seq: 0,
                        interp_pos: [1.0, 0.0, 2.0],
                        interp_yaw: 0.0,
                    },
                ));
                host.world.spawn((
                    NameLabel("NetClientProxy".into()),
                    Transform3D {
                        translation: [50.0, 0.0, 50.0],
                        ..Default::default()
                    },
                    NetReplicated {
                        net_id: 2,
                        owner_client: 2,
                        authority: false,
                        last_ack_seq: 0,
                        interp_pos: [50.0, 0.0, 50.0],
                        interp_yaw: 0.0,
                    },
                ));
                println!("[OK] net_spawn_pair spawned server+proxy");
            }
            "net_input" => {
                let parts: Vec<&str> = arg.split_whitespace().collect();
                if parts.len() == 3
                    && let (Ok(seq), Ok(dx), Ok(dz)) = (
                        parts[0].parse::<u32>(),
                        parts[1].parse::<f32>(),
                        parts[2].parse::<f32>(),
                    )
                {
                    let mut m = host.world.resource_mut::<NetcodeMetrics>();
                    m.pending_input_seq = seq;
                    m.pending_input_move = [dx, dz];
                    println!("[OK] net_input seq={seq} move=({dx},{dz})");
                } else {
                    println!("[ERR] net_input expects: net_input <seq> <dx> <dz>");
                }
            }
            "net_status" => {
                let m = host.world.resource::<NetcodeMetrics>();
                let tick = m.server_tick;
                let entities = m.replicated_entities;
                let sent = m.packets_sent;
                let recv = m.packets_received;
                let port = m.udp_bound_port;
                let mut srv_pos = [0.0f32; 3];
                let mut proxy_pos = [0.0f32; 3];
                let mut ack = 0u32;
                let mut q = host.world.query::<(&Transform3D, &NetReplicated)>();
                for (tf, net) in q.iter(&host.world) {
                    if net.authority {
                        srv_pos = tf.translation;
                        ack = net.last_ack_seq;
                    } else {
                        proxy_pos = net.interp_pos;
                    }
                }
                println!(
                    "[NET_STATUS] tick={tick} entities={entities} sent={sent} recv={recv} ack={ack} udp_port={port} srv=({:.2},{:.2},{:.2}) proxy=({:.2},{:.2},{:.2})",
                    srv_pos[0], srv_pos[1], srv_pos[2], proxy_pos[0], proxy_pos[1], proxy_pos[2]
                );
            }
            "nav_wall_demo" => {
                host.world.spawn((
                    NameLabel("NavWall".into()),
                    Transform3D {
                        translation: [0.0, 1.0, 0.0],
                        ..Default::default()
                    },
                    Collider3D {
                        shape: "box".into(),
                        half_extents: [0.5, 1.0, 2.5],
                        ..Default::default()
                    },
                ));
                host.world.resource_mut::<NavMeshState>().dirty = true;
                println!("[OK] nav_wall_demo spawned NavWall");
            }
            "nav_query" => {
                let nums: Vec<f32> = arg
                    .split_whitespace()
                    .filter_map(|s| s.parse::<f32>().ok())
                    .collect();
                if nums.len() == 6 {
                    let id = host.world.resource_mut::<NavMeshState>().push_query(
                        [nums[0], nums[1], nums[2]],
                        [nums[3], nums[4], nums[5]],
                    );
                    println!("[OK] nav_query id={id}");
                } else {
                    println!("[ERR] nav_query expects: nav_query sx sy sz gx gy gz");
                }
            }
            "nav_status" => {
                let st = host.world.resource::<NavMeshState>();
                let last = st.results.last();
                let (found, wps, max_abs_z) = match last {
                    Some(r) => (
                        r.found,
                        r.waypoints.len(),
                        r.waypoints
                            .iter()
                            .map(|p| p[2].abs())
                            .fold(0.0f32, f32::max),
                    ),
                    None => (false, 0, 0.0),
                };
                println!(
                    "[NAV_STATUS] bakes={} walkable={} blocked={} found={} waypoints={} max_abs_z={:.2}",
                    st.bake_count, st.walkable_cells, st.blocked_cells, found, wps, max_abs_z
                );
            }
            "hud_demo" => {
                let mut hud = host.world.resource_mut::<RuntimeHudState>();
                hud.nodes = vec![
                    HudNode {
                        id: "hud_panel".into(),
                        anchor: HudAnchor::TopLeft,
                        offset_px: [16.0, 16.0],
                        size_px: [240.0, 56.0],
                        bg_rgba: [0.08, 0.09, 0.11, 0.78],
                        z_order: 1,
                        visible: true,
                        kind: HudWidgetKind::Panel,
                    },
                    HudNode {
                        id: "hp_bar".into(),
                        anchor: HudAnchor::TopLeft,
                        offset_px: [24.0, 32.0],
                        size_px: [224.0, 18.0],
                        bg_rgba: [0.16, 0.18, 0.22, 0.9],
                        z_order: 2,
                        visible: true,
                        kind: HudWidgetKind::ProgressBar {
                            ratio: 0.75,
                            fill_rgba: [0.22, 0.78, 0.42, 1.0],
                        },
                    },
                    HudNode {
                        id: "crosshair".into(),
                        anchor: HudAnchor::Center,
                        offset_px: [0.0, 0.0],
                        size_px: [0.0, 0.0],
                        bg_rgba: [1.0, 1.0, 1.0, 0.9],
                        z_order: 20,
                        visible: true,
                        kind: HudWidgetKind::Crosshair {
                            gap_px: 4.0,
                            arm_px: 8.0,
                        },
                    },
                    HudNode {
                        id: "btn_resume".into(),
                        anchor: HudAnchor::BottomCenter,
                        offset_px: [-96.0, -40.0],
                        size_px: [160.0, 32.0],
                        bg_rgba: [0.16, 0.17, 0.20, 0.9],
                        z_order: 10,
                        visible: true,
                        kind: HudWidgetKind::Button {
                            label: "继续游戏".into(),
                            focused: false,
                        },
                    },
                    HudNode {
                        id: "btn_quit".into(),
                        anchor: HudAnchor::BottomCenter,
                        offset_px: [96.0, -40.0],
                        size_px: [160.0, 32.0],
                        bg_rgba: [0.16, 0.17, 0.20, 0.9],
                        z_order: 10,
                        visible: true,
                        kind: HudWidgetKind::Button {
                            label: "退出".into(),
                            focused: false,
                        },
                    },
                ];
                println!("[OK] hud_demo nodes={}", hud.nodes.len());
            }
            "hud_nav" => {
                if let Ok(d) = arg.trim().parse::<i32>() {
                    host.world.resource_mut::<RuntimeHudState>().focus_nav_delta += d;
                    println!("[OK] hud_nav delta={d}");
                } else {
                    println!("[ERR] hud_nav expects integer delta");
                }
            }
            "hud_status" => {
                let hud = host.world.resource::<RuntimeHudState>();
                println!(
                    "[HUD_STATUS] passes={} nodes={} quads={} focus={}",
                    hud.layout_passes,
                    hud.nodes.len(),
                    hud.draw_quads.len(),
                    hud.focused_button_id
                );
            }
            "input_key" => {
                let parts: Vec<&str> = arg.split_whitespace().collect();
                if parts.len() == 2
                    && let Ok(val) = parts[1].parse::<f32>()
                {
                    host.world
                        .resource_mut::<EnhancedInputState>()
                        .raw_axes
                        .insert(parts[0].to_string(), val);
                    println!("[OK] input_key key={} val={val}", parts[0]);
                } else {
                    println!("[ERR] input_key expects: input_key <key> <float>");
                }
            }
            "input_ctx" => {
                let parts: Vec<&str> = arg.split_whitespace().collect();
                if parts.len() == 2 && matches!(parts[0], "push" | "pop") {
                    host.world
                        .resource_mut::<EnhancedInputState>()
                        .pending_context_cmds
                        .push(format!("{}:{}", parts[0], parts[1]));
                    println!("[OK] input_ctx {} {}", parts[0], parts[1]);
                } else {
                    println!("[ERR] input_ctx expects: input_ctx <push|pop> <name>");
                }
            }
            "input_status" => {
                let st = host.world.resource::<EnhancedInputState>();
                let mut pairs: Vec<String> = st
                    .actions
                    .iter()
                    .filter(|(_, v)| v.pressed || v.just_released)
                    .map(|(k, v)| format!("{k}={:.2}(p={},jp={},jr={})", v.axis_value, v.pressed, v.just_pressed, v.just_released))
                    .collect();
                pairs.sort();
                println!(
                    "[INPUT_STATUS] ctx={} ticks={} active=[{}]",
                    st.active_context,
                    st.ticks_processed,
                    pairs.join(",")
                );
            }
            "toggle_spatial_audio" => match host.toggle_spatial_audio() {
                Ok(enabled) => println!("[OK] toggle_spatial_audio enabled={enabled}"),
                Err(e) => println!("[ERR] toggle_spatial_audio: {e}"),
            },
            "export_audio_wav" => {
                let path = PathBuf::from(arg);
                match host.export_audio_wav(&path) {
                    Ok(bytes) => println!("[OK] export_audio_wav bytes={bytes}"),
                    Err(e) => println!("[ERR] export_audio_wav: {e}"),
                }
            }
            "capture_png" => {
                let path = PathBuf::from(arg);
                if host.render_runtime.is_none() {
                    println!("[ERR] capture_png requires render runtime (run toggle_render first)");
                } else {
                    host.last_capture_bytes = 0;
                    host.pending_capture_path = Some(path.clone());
                    host.step_render_frame();
                    if host.last_capture_bytes > 0 {
                        println!(
                            "[OK] capture_png bytes={} path={}",
                            host.last_capture_bytes,
                            path.display()
                        );
                    } else {
                        println!("[ERR] capture_png failed for {}", path.display());
                    }
                }
            }
            "audio_bus" => {
                let parts: Vec<&str> = arg.split_whitespace().collect();
                if parts.len() == 3 {
                    let clip_name = format!("bus:{}:{}={}", parts[0], parts[1], parts[2]);
                    host.world
                        .resource_mut::<Messages<PlaySoundMessage>>()
                        .write(PlaySoundMessage {
                            clip_name,
                            volume: 1.0,
                        });
                    println!("[OK] audio_bus bus={} {}={}", parts[0], parts[1], parts[2]);
                } else {
                    println!("[ERR] audio_bus expects: audio_bus <master|bgm|sfx|ui|voice> <gain|mute|solo> <val>");
                }
            }
            "play_wav" => {
                let mut parts = arg.splitn(2, ' ');
                if let (Some(bus), Some(path)) = (parts.next(), parts.next()) {
                    let clip_name = format!("play_wav:{}:{}", bus.trim(), path.trim());
                    host.world
                        .resource_mut::<Messages<PlaySoundMessage>>()
                        .write(PlaySoundMessage {
                            clip_name,
                            volume: 1.0,
                        });
                    println!("[OK] play_wav bus={} path={}", bus.trim(), path.trim());
                } else {
                    println!("[ERR] play_wav expects: play_wav <bgm|sfx|ui|voice> <path.wav>");
                }
            }
            "reload_physics" => match host.reload_physics() {
                Ok(_) => println!("[OK] reload_physics"),
                Err(e) => println!("[ERR] reload_physics: {e}"),
            },
            "load_glb" => {
                let path = PathBuf::from(arg);
                match host.load_glb_into_runtime(&path) {
                    Ok(id) => println!("[OK] load_glb id={id}"),
                    Err(e) => println!("[ERR] load_glb: {e}"),
                }
            }
            "load_pbr_ktx2" => {
                let paths: Vec<&str> = arg.split_whitespace().collect();
                if paths.len() == 2 {
                    let albedo_path = PathBuf::from(paths[0]);
                    let mr_path = PathBuf::from(paths[1]);
                    match host.load_pbr_ktx2_into_runtime(&albedo_path, &mr_path) {
                        Ok((w, h)) => println!("[OK] load_pbr_ktx2 size={w}x{h} ktx2_textures=2"),
                        Err(e) => println!("[ERR] load_pbr_ktx2: {e}"),
                    }
                } else {
                    println!("[ERR] load_pbr_ktx2 expects: load_pbr_ktx2 <albedo.ktx2> <mr.ktx2>");
                }
            }
            "save_scene" => {
                let path = PathBuf::from(arg);
                let scene = host.scene_bridge.capture_scene_file(&host.world);
                match scene_io::save_scene_file(&path, &scene) {
                    Ok(bytes) => println!(
                        "[OK] save_scene entities={} bytes={bytes}",
                        scene.entities.len()
                    ),
                    Err(e) => println!("[ERR] save_scene: {e}"),
                }
            }
            "load_scene" => {
                let path = PathBuf::from(arg);
                match scene_io::load_scene_file(&path) {
                    Ok(scene) => {
                        let count = host.scene_bridge.apply_scene_file(&mut host.world, &scene);
                        println!("[OK] load_scene entities={count}");
                    }
                    Err(e) => println!("[ERR] load_scene: {e}"),
                }
            }
            "spawn_entity" => {
                let name = if arg.is_empty() {
                    "SpawnedEntity".to_string()
                } else {
                    arg.to_string()
                };
                match host.scene_bridge.spawn_scene_entity(
                    &mut host.world,
                    name.clone(),
                    "mesh".to_string(),
                    [0.0, 0.5, 0.0],
                ) {
                    Ok(e) => println!(
                        "[OK] spawn_entity name={name} bits={} featured={}",
                        e.to_bits(),
                        host.scene_bridge.featured_count()
                    ),
                    Err(e) => println!("[ERR] spawn_entity: {e}"),
                }
            }
            "despawn_selected" => {
                let bits = host.scene_bridge.selected_entity.to_bits();
                match host.scene_bridge.despawn_scene_entity(&mut host.world, bits) {
                    Ok(name) => println!(
                        "[OK] despawn_selected name={name} featured={}",
                        host.scene_bridge.featured_count()
                    ),
                    Err(e) => println!("[ERR] despawn_selected: {e}"),
                }
            }
            "duplicate_selected" => {
                let bits = host.scene_bridge.selected_entity.to_bits();
                match host.scene_bridge.duplicate_scene_entity(&mut host.world, bits) {
                    Ok(e) => println!(
                        "[OK] duplicate_selected bits={} featured={}",
                        e.to_bits(),
                        host.scene_bridge.featured_count()
                    ),
                    Err(e) => println!("[ERR] duplicate_selected: {e}"),
                }
            }
            "spawn_orb" => {
                let name = if arg.is_empty() {
                    "SpawnedOrb".to_string()
                } else {
                    arg.to_string()
                };
                match host.scene_bridge.spawn_scene_entity(
                    &mut host.world,
                    name.clone(),
                    "orb".to_string(),
                    [-1.6, 0.45, -0.2],
                ) {
                    Ok(e) => println!(
                        "[OK] spawn_orb name={name} bits={} featured={}",
                        e.to_bits(),
                        host.scene_bridge.featured_count()
                    ),
                    Err(e) => println!("[ERR] spawn_orb: {e}"),
                }
            }
            "pick_uv" => {
                let nums: Vec<f32> = arg
                    .split_whitespace()
                    .filter_map(|s| s.parse::<f32>().ok())
                    .collect();
                if nums.len() == 2 {
                    let cam = host.world.resource::<CameraState>().clone();
                    let (w, h) = host
                        .render_runtime
                        .as_ref()
                        .map(|rt| rt.surface_ring.size())
                        .unwrap_or(host.initial_size);
                    let aspect = (w.max(1) as f32) / (h.max(1) as f32);
                    match host
                        .scene_bridge
                        .pick_entity_at_uv(&host.world, &cam, aspect, [nums[0], nums[1]])
                    {
                        Some((e, name)) => {
                            println!("[OK] pick_uv hit={name} bits={}", e.to_bits());
                        }
                        None => println!("[OK] pick_uv hit=NONE"),
                    }
                } else {
                    println!("[ERR] pick_uv expects: pick_uv <u> <v>");
                }
            }
            "set_material" => {
                let nums: Vec<f32> = arg
                    .split_whitespace()
                    .filter_map(|s| s.parse::<f32>().ok())
                    .collect();
                if nums.len() == 5 {
                    let bits = host.scene_bridge.selected_entity.to_bits();
                    let dyn_reg = host.logic_plugin.as_ref().map(|p| &p.type_registry);
                    let r1 = host.scene_bridge.set_component_field(
                        &mut host.world,
                        bits,
                        "engine_sdk::MaterialPbr",
                        "base_color",
                        engine_ipc::FieldValueDto::Vec3([nums[0], nums[1], nums[2]]),
                        dyn_reg,
                    );
                    let r2 = host.scene_bridge.set_component_field(
                        &mut host.world,
                        bits,
                        "engine_sdk::MaterialPbr",
                        "metallic",
                        engine_ipc::FieldValueDto::F32(nums[3]),
                        dyn_reg,
                    );
                    let r3 = host.scene_bridge.set_component_field(
                        &mut host.world,
                        bits,
                        "engine_sdk::MaterialPbr",
                        "roughness",
                        engine_ipc::FieldValueDto::F32(nums[4]),
                        dyn_reg,
                    );
                    match (r1, r2, r3) {
                        (Ok(()), Ok(()), Ok(())) => println!(
                            "[OK] set_material rgb=({:.2},{:.2},{:.2}) metallic={:.2} roughness={:.2}",
                            nums[0], nums[1], nums[2], nums[3], nums[4]
                        ),
                        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
                            println!("[ERR] set_material: {e}");
                        }
                    }
                } else {
                    println!("[ERR] set_material expects: set_material <r> <g> <b> <metallic> <roughness>");
                }
            }
            "spawn_light" => {
                let name = if arg.is_empty() {
                    "PointLight_01".to_string()
                } else {
                    arg.to_string()
                };
                match host.scene_bridge.spawn_scene_entity(
                    &mut host.world,
                    name.clone(),
                    "point_light".to_string(),
                    [-1.5, 2.0, 1.5],
                ) {
                    Ok(e) => println!(
                        "[OK] spawn_light name={name} bits={} featured={}",
                        e.to_bits(),
                        host.scene_bridge.featured_count()
                    ),
                    Err(e) => println!("[ERR] spawn_light: {e}"),
                }
            }
            "set_point_light" => {
                let nums: Vec<f32> = arg
                    .split_whitespace()
                    .filter_map(|s| s.parse::<f32>().ok())
                    .collect();
                if nums.len() == 5 {
                    let bits = host.scene_bridge.selected_entity.to_bits();
                    let dyn_reg = host.logic_plugin.as_ref().map(|p| &p.type_registry);
                    let r1 = host.scene_bridge.set_component_field(
                        &mut host.world,
                        bits,
                        "engine_sdk::PointLight3D",
                        "color",
                        engine_ipc::FieldValueDto::Vec3([nums[0], nums[1], nums[2]]),
                        dyn_reg,
                    );
                    let r2 = host.scene_bridge.set_component_field(
                        &mut host.world,
                        bits,
                        "engine_sdk::PointLight3D",
                        "intensity",
                        engine_ipc::FieldValueDto::F32(nums[3]),
                        dyn_reg,
                    );
                    let r3 = host.scene_bridge.set_component_field(
                        &mut host.world,
                        bits,
                        "engine_sdk::PointLight3D",
                        "range",
                        engine_ipc::FieldValueDto::F32(nums[4]),
                        dyn_reg,
                    );
                    match (r1, r2, r3) {
                        (Ok(()), Ok(()), Ok(())) => println!(
                            "[OK] set_point_light rgb=({:.2},{:.2},{:.2}) intensity={:.2} range={:.2}",
                            nums[0], nums[1], nums[2], nums[3], nums[4]
                        ),
                        (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
                            println!("[ERR] set_point_light: {e}");
                        }
                    }
                } else {
                    println!("[ERR] set_point_light expects: set_point_light <r> <g> <b> <intensity> <range>");
                }
            }
            "camera_control" => {
                let nums: Vec<f32> = arg
                    .split_whitespace()
                    .filter_map(|s| s.parse::<f32>().ok())
                    .collect();
                if nums.len() == 5 {
                    let mut cam = host.world.resource_mut::<CameraState>();
                    cam.apply_orbit_pan_zoom(nums[0], nums[1], nums[2], nums[3], nums[4]);
                    println!(
                        "[OK] camera_control pos=({:.2},{:.2},{:.2}) yaw={:.2} pitch={:.2}",
                        cam.position.x, cam.position.y, cam.position.z, cam.yaw, cam.pitch
                    );
                } else {
                    println!("[ERR] camera_control expects: camera_control <orbit_yaw> <orbit_pitch> <pan_r> <pan_u> <zoom>");
                }
            }
            "set_parent" => {
                let parts: Vec<&str> = arg.split_whitespace().collect();
                if parts.len() == 2 {
                    let child_name = parts[0];
                    let parent_name = if parts[1].eq_ignore_ascii_case("NONE") {
                        String::new()
                    } else {
                        parts[1].to_string()
                    };
                    if let Some(child_ent) = host.scene_bridge.find_featured_by_name(&host.world, child_name) {
                        match host.scene_bridge.set_parent_by_name(&mut host.world, child_ent, parent_name.clone()) {
                            Ok(()) => {
                                let world_pos = host
                                    .scene_bridge
                                    .resolve_world_trs(&host.world, child_ent)
                                    .map(|(p, _, _, _)| p)
                                    .unwrap_or_default();
                                println!(
                                    "[OK] set_parent child={child_name} parent={} world_pos=({:.2},{:.2},{:.2})",
                                    if parent_name.is_empty() { "NONE" } else { &parent_name },
                                    world_pos.x,
                                    world_pos.y,
                                    world_pos.z
                                );
                            }
                            Err(e) => println!("[ERR] set_parent: {e}"),
                        }
                    } else {
                        println!("[ERR] set_parent: child '{child_name}' not found");
                    }
                } else {
                    println!("[ERR] set_parent expects: set_parent <child_name> <parent_name|NONE>");
                }
            }
            "toggle_debug_overlay" => {
                let enabled = !arg.eq_ignore_ascii_case("off");
                host.scene_bridge.debug_overlay_enabled = enabled;
                println!("[OK] toggle_debug_overlay enabled={enabled}");
            }
            "play_mode" => {
                if arg.eq_ignore_ascii_case("start") {
                    let _ = host.set_play_mode(true);
                    println!("[OK] play_mode state=play");
                } else if arg.eq_ignore_ascii_case("stop") {
                    let restored = host.set_play_mode(false);
                    println!("[OK] play_mode state=edit restored={restored}");
                } else {
                    println!("[ERR] play_mode expects: play_mode <start|stop>");
                }
            }
            "save_prefab" => {
                let path = arg.trim();
                if path.is_empty() {
                    println!("[ERR] save_prefab expects: save_prefab <path>");
                } else {
                    let target = host.scene_bridge.selected_entity;
                    match host.scene_bridge.capture_prefab(&host.world, target) {
                        Ok(prefab) => match scene_io::save_prefab_file(Path::new(path), &prefab) {
                            Ok(bytes) => println!(
                                "[OK] save_prefab root={} entities={} bytes={bytes}",
                                prefab.root_name,
                                prefab.entities.len()
                            ),
                            Err(e) => println!("[ERR] save_prefab: {e}"),
                        },
                        Err(e) => println!("[ERR] save_prefab: {e}"),
                    }
                }
            }
            "instantiate_prefab" => {
                let parts: Vec<&str> = arg.split_whitespace().collect();
                if parts.len() == 4 {
                    let path = parts[0];
                    let offset = [
                        parts[1].parse::<f32>().unwrap_or(0.0),
                        parts[2].parse::<f32>().unwrap_or(0.0),
                        parts[3].parse::<f32>().unwrap_or(0.0),
                    ];
                    match scene_io::load_prefab_file(Path::new(path)) {
                        Ok(prefab) => match host.scene_bridge.instantiate_prefab(&mut host.world, &prefab, offset) {
                            Ok(spawned) => println!("[OK] instantiate_prefab spawned={}", spawned.len()),
                            Err(e) => println!("[ERR] instantiate_prefab: {e}"),
                        },
                        Err(e) => println!("[ERR] instantiate_prefab: {e}"),
                    }
                } else {
                    println!("[ERR] instantiate_prefab expects: instantiate_prefab <path> <ox> <oy> <oz>");
                }
            }
            "set_post_process" => {
                let nums: Vec<f32> = arg
                    .split_whitespace()
                    .filter_map(|s| s.parse::<f32>().ok())
                    .collect();
                if nums.len() == 4 {
                    match host.scene_bridge.set_post_process(nums[0], nums[1], nums[2], nums[3]) {
                        Ok(()) => println!(
                            "[OK] set_post_process exposure={:.2} bloom={:.2} vignette={:.2} fog={:.3}",
                            host.scene_bridge.exposure,
                            host.scene_bridge.bloom_intensity,
                            host.scene_bridge.vignette_strength,
                            host.scene_bridge.fog_density
                        ),
                        Err(e) => println!("[ERR] set_post_process: {e}"),
                    }
                } else {
                    println!("[ERR] set_post_process expects: set_post_process <exposure> <bloom> <vignette> <fog>");
                }
            }
            "set_fxaa" => {
                match arg.trim() {
                    "on" | "1" | "true" => {
                        host.scene_bridge.set_fxaa(true);
                        println!("[OK] set_fxaa enabled=on");
                    }
                    "off" | "0" | "false" => {
                        host.scene_bridge.set_fxaa(false);
                        println!("[OK] set_fxaa enabled=off");
                    }
                    _ => println!("[ERR] set_fxaa expects: set_fxaa <on|off>"),
                }
            }
            "add_component" => {
                let parts: Vec<&str> = arg.split_whitespace().collect();
                if parts.len() == 2 {
                    if let Some(ent) = host.scene_bridge.find_featured_by_name(&host.world, parts[0]) {
                        match host.scene_bridge.add_component_by_kind(&mut host.world, ent.to_bits(), parts[1]) {
                            Ok(kind) => println!("[OK] add_component entity={} kind={kind}", parts[0]),
                            Err(e) => println!("[ERR] add_component: {e}"),
                        }
                    } else {
                        println!("[ERR] add_component: entity '{}' not found", parts[0]);
                    }
                } else {
                    println!("[ERR] add_component expects: add_component <entity_name> <kind>");
                }
            }
            "remove_component" => {
                let parts: Vec<&str> = arg.split_whitespace().collect();
                if parts.len() == 2 {
                    if let Some(ent) = host.scene_bridge.find_featured_by_name(&host.world, parts[0]) {
                        match host.scene_bridge.remove_component_by_kind(&mut host.world, ent.to_bits(), parts[1]) {
                            Ok(kind) => println!("[OK] remove_component entity={} kind={kind}", parts[0]),
                            Err(e) => println!("[ERR] remove_component: {e}"),
                        }
                    } else {
                        println!("[ERR] remove_component: entity '{}' not found", parts[0]);
                    }
                } else {
                    println!("[ERR] remove_component expects: remove_component <entity_name> <kind>");
                }
            }
            "load_hdr_env" => {
                let path = arg.trim();
                if path.is_empty() {
                    println!("[ERR] load_hdr_env expects: load_hdr_env <path.hdr>");
                } else {
                    match host.load_hdr_env_into_runtime(Path::new(path)) {
                        Ok((w, h)) => println!("[OK] load_hdr_env path={path} size={w}x{h}"),
                        Err(e) => println!("[ERR] load_hdr_env: {e}"),
                    }
                }
            }
            "set_ibl" => {
                if let Ok(val) = arg.trim().parse::<f32>() {
                    match host.scene_bridge.set_ibl_intensity(val) {
                        Ok(()) => println!("[OK] set_ibl intensity={:.2}", host.scene_bridge.ibl_intensity),
                        Err(e) => println!("[ERR] set_ibl: {e}"),
                    }
                } else {
                    println!("[ERR] set_ibl expects: set_ibl <intensity>");
                }
            }
            "load_rigged_glb" => {
                let path = arg.trim();
                if path.is_empty() {
                    println!("[ERR] load_rigged_glb expects: load_rigged_glb <path.glb>");
                } else {
                    match host.load_rigged_glb_into_runtime(Path::new(path)) {
                        Ok((id, joints, clips)) => println!("[OK] load_rigged_glb id={id} joints={joints} clips={clips}"),
                        Err(e) => println!("[ERR] load_rigged_glb: {e}"),
                    }
                }
            }
            "play_anim" => {
                let parts: Vec<&str> = arg.split_whitespace().collect();
                if let Some(&clip) = parts.first() {
                    let blend = parts.get(1).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.25);
                    match host.anim_player.play_clip(clip, blend) {
                        Ok(name) => println!("[OK] play_anim clip={name} blend={blend:.2}"),
                        Err(e) => println!("[ERR] play_anim: {e}"),
                    }
                } else {
                    println!("[ERR] play_anim expects: play_anim <clip> [blend_secs]");
                }
            }
            "set_anim_playing" => match arg.trim() {
                "on" | "1" | "true" => {
                    host.anim_player.playing = true;
                    println!("[OK] set_anim_playing playing=on");
                }
                "off" | "0" | "false" => {
                    host.anim_player.playing = false;
                    println!("[OK] set_anim_playing playing=off");
                }
                _ => println!("[ERR] set_anim_playing expects: set_anim_playing <on|off>"),
            },
            "set_anim_speed" => {
                if let Ok(speed) = arg.trim().parse::<f32>() {
                    match host.anim_player.set_speed(speed) {
                        Ok(()) => println!("[OK] set_anim_speed speed={:.2}", host.anim_player.speed),
                        Err(e) => println!("[ERR] set_anim_speed: {e}"),
                    }
                } else {
                    println!("[ERR] set_anim_speed expects: set_anim_speed <speed>");
                }
            }
            "set_collider" => {
                let parts: Vec<&str> = arg.split_whitespace().collect();
                if parts.len() >= 5 {
                    let ent_name = parts[0];
                    let shape = parts[1].to_ascii_lowercase();
                    let hx = parts[2].parse::<f32>().unwrap_or(0.5).max(0.05);
                    let hy = parts[3].parse::<f32>().unwrap_or(0.5).max(0.05);
                    let hz = parts[4].parse::<f32>().unwrap_or(0.5).max(0.05);
                    let layer = parts
                        .get(5)
                        .and_then(|s| {
                            if let Some(hex) = s.strip_prefix("0x") {
                                u32::from_str_radix(hex, 16).ok()
                            } else {
                                s.parse::<u32>().ok()
                            }
                        })
                        .unwrap_or(0xFFFF_FFFF);
                    let is_sensor = parts
                        .get(6)
                        .is_some_and(|s| matches!(*s, "on" | "true" | "1" | "sensor"));
                    if let Some(ent) = host.scene_bridge.find_featured_by_name(&host.world, ent_name) {
                        host.world.entity_mut(ent).insert(Collider3D {
                            shape: shape.clone(),
                            half_extents: [hx, hy, hz],
                            collision_layer: layer,
                            collision_mask: 0xFFFF_FFFF,
                            is_sensor,
                        });
                        host.scene_bridge.dirty = true;
                        println!("[OK] set_collider entity={ent_name} shape={shape} ext=({hx:.2},{hy:.2},{hz:.2}) layer=0x{layer:x} sensor={is_sensor}");
                    } else {
                        println!("[ERR] set_collider: entity '{ent_name}' not found");
                    }
                } else {
                    println!("[ERR] set_collider expects: set_collider <entity> <sphere|box|capsule|trimesh> <hx> <hy> <hz> [layer] [sensor]");
                }
            }
            "raycast" => {
                let parts: Vec<&str> = arg.split_whitespace().collect();
                if parts.len() >= 6 {
                    let origin = [
                        parts[0].parse::<f32>().unwrap_or(0.0),
                        parts[1].parse::<f32>().unwrap_or(0.0),
                        parts[2].parse::<f32>().unwrap_or(0.0),
                    ];
                    let dir = [
                        parts[3].parse::<f32>().unwrap_or(0.0),
                        parts[4].parse::<f32>().unwrap_or(0.0),
                        parts[5].parse::<f32>().unwrap_or(-1.0),
                    ];
                    let max_toi = parts.get(6).and_then(|s| s.parse::<f32>().ok()).unwrap_or(50.0);
                    let layer_mask = parts
                        .get(7)
                        .and_then(|s| {
                            if let Some(hex) = s.strip_prefix("0x") {
                                u32::from_str_radix(hex, 16).ok()
                            } else {
                                s.parse::<u32>().ok()
                            }
                        })
                        .unwrap_or(0xFFFF_FFFF);
                    let include_sensors = parts
                        .get(8)
                        .is_some_and(|s| matches!(*s, "on" | "true" | "1" | "sensors"));
                    let req_id = host.world.resource_mut::<PhysicsRaycastQueue>().push_request(
                        origin,
                        dir,
                        max_toi,
                        layer_mask,
                        include_sensors,
                    );
                    let _ = host.step_frame();
                    if let Some(hit) = host
                        .world
                        .resource::<PhysicsRaycastQueue>()
                        .results
                        .iter()
                        .rev()
                        .find(|r| r.request_id == req_id)
                    {
                        println!(
                            "[RAYCAST] id={} hit={} entity={} shape={} toi={:.3} pt=({:.2},{:.2},{:.2}) n=({:.2},{:.2},{:.2})",
                            hit.request_id,
                            hit.hit,
                            hit.entity_name,
                            hit.shape,
                            hit.toi,
                            hit.point[0],
                            hit.point[1],
                            hit.point[2],
                            hit.normal[0],
                            hit.normal[1],
                            hit.normal[2]
                        );
                    } else {
                        println!("[RAYCAST] id={req_id} hit=false entity=NONE shape=none");
                    }
                } else {
                    println!("[ERR] raycast expects: raycast <ox> <oy> <oz> <dx> <dy> <dz> [max_toi] [layer_mask] [include_sensors]");
                }
            }
            "load_template" => {
                let tpl = arg.trim();
                if tpl.is_empty() {
                    println!("[ERR] load_template expects: load_template <empty_3d|starter_demo|physics_playground>");
                } else {
                    host.scene_bridge.load_template_scene(&mut host.world, tpl);
                    *host.world.resource_mut::<CameraState>() = CameraState::default();
                    println!("[OK] load_template template={tpl}");
                }
            }
            "watch_assets" => match arg.trim() {
                "on" | "1" | "true" => {
                    host.asset_watcher.set_enabled(true);
                    println!(
                        "[OK] watch_assets enabled=true watched={}",
                        host.asset_watcher.watched_count()
                    );
                }
                "off" | "0" | "false" => {
                    host.asset_watcher.set_enabled(false);
                    println!("[OK] watch_assets enabled=false watched=0");
                }
                _ => println!("[ERR] watch_assets expects: watch_assets <on|off>"),
            },
            "force_reload_asset" => {
                let rel = arg.trim();
                if rel.is_empty() {
                    println!("[ERR] force_reload_asset expects: force_reload_asset <relative_path>");
                } else {
                    match host.asset_watcher.enqueue_force_reload(Path::new(rel)) {
                        Ok(()) => {
                            host.process_asset_hot_reloads();
                            println!(
                                "[OK] force_reload_asset path={rel} asset_reloads={} last_err={}",
                                host.asset_reloads,
                                if host.last_asset_reload_error.is_empty() {
                                    "NONE"
                                } else {
                                    host.last_asset_reload_error.as_str()
                                }
                            );
                        }
                        Err(e) => println!("[ERR] force_reload_asset: {e}"),
                    }
                }
            }
            "poll_assets" => {
                let wait_ms = arg.trim().parse::<u64>().unwrap_or(0).min(2000);
                if wait_ms > 0 {
                    thread::sleep(Duration::from_millis(wait_ms));
                }
                host.process_asset_hot_reloads();
                println!(
                    "[OK] poll_assets watched={} asset_reloads={} last_err={}",
                    host.asset_watcher.watched_count(),
                    host.asset_reloads,
                    if host.last_asset_reload_error.is_empty() {
                        "NONE"
                    } else {
                        host.last_asset_reload_error.as_str()
                    }
                );
            }
            "panic_test" => {
                host.world.resource_mut::<PanicTrigger>().armed = true;
                let survived_no_panic = host.step_frame();
                println!("[OK] panic_test caught={}", !survived_no_panic);
            }
            "quit" | "q" => {
                println!("[OK] quit");
                let _ = io::stdout().flush();
                break;
            }
            other => {
                println!("[ERR] unknown command: {other}");
            }
        }
        let _ = io::stdout().flush();
    }
}

fn run_interactive_mode(host: &mut EngineHost, target_fps: u32) {
    println!(
        "[engine_host] Interactive mode: [r] reload logic | [x] reload render | [v] toggle render | [a] toggle audio | [p] panic test | [s] status | [q] quit + Enter"
    );

    let (tx, rx) = mpsc::channel::<String>();
    thread::spawn(move || {
        let stdin = io::stdin();
        for line in stdin.lock().lines() {
            match line {
                Ok(cmd) => {
                    if tx.send(cmd.trim().to_string()).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let frame_budget = if target_fps > 0 {
        Some(Duration::from_secs_f64(1.0 / target_fps as f64))
    } else {
        None
    };

    loop {
        let frame_start = Instant::now();
        host.step_frame();
        host.drain_ipc_requests();

        while let Ok(cmd) = rx.try_recv() {
            match cmd.as_str() {
                "r" | "reload" => {
                    let path = host.default_plugin_path("plugin_logic");
                    if let Err(e) = host.reload_logic_from(&path) {
                        eprintln!("[engine_host] Reload logic failed: {e}");
                    }
                }
                "x" | "reload_render" => {
                    let path = host.default_plugin_path("plugin_render");
                    if let Err(e) = host.reload_render_from(&path) {
                        eprintln!("[engine_host] Reload render failed: {e}");
                    }
                }
                "v" | "toggle_render" => {
                    if let Err(e) = host.toggle_render() {
                        eprintln!("[engine_host] Toggle render failed: {e}");
                    }
                }
                "a" | "toggle_audio" => {
                    if let Err(e) = host.toggle_audio() {
                        eprintln!("[engine_host] Toggle audio failed: {e}");
                    }
                }
                "p" | "panic" => {
                    host.world.resource_mut::<PanicTrigger>().armed = true;
                }
                "s" | "status" => {
                    host.print_status();
                    host.print_render_status();
                }
                "q" | "quit" => return,
                "" => {}
                other => println!("[engine_host] Unknown command '{other}' (use r/x/v/a/p/s/q)"),
            }
        }

        if let Some(budget) = frame_budget {
            let elapsed = frame_start.elapsed();
            if elapsed < budget {
                thread::sleep(budget - elapsed);
            }
        }
    }
}

fn parse_size(raw: &str) -> Option<(u32, u32)> {
    let mut it = raw.split(['x', 'X']);
    let w = it.next()?.parse::<u32>().ok()?;
    let h = it.next()?.parse::<u32>().ok()?;
    Some((w.clamp(16, 4096), h.clamp(16, 4096)))
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if matches!(args.get(1).map(String::as_str), Some("cli") | Some("mcp")) {
        let slice = if args[1] == "cli" {
            &args[2..]
        } else {
            &args[1..]
        };
        let wants_json = slice.iter().any(|a| a == "--json");
        match cli::parse_cli_args(slice) {
            Ok(inv) => match inv.command {
                cli::CliCommand::McpServe {
                    project_root,
                    pipe_name,
                } => {
                    if let Err(e) = mcp_bridge::run_mcp_stdio_server(project_root, pipe_name) {
                        eprintln!("[engine_host mcp] error: {e}");
                        std::process::exit(cli::CliExitCode::RuntimeError as i32);
                    }
                    return;
                }
                cli::CliCommand::Capture {
                    out,
                    template,
                    width,
                    height,
                    ticks,
                } => {
                    let mut host = EngineHost::new(true, (width, height));
                    if let Err(e) = host.load_initial_logic() {
                        let res = cli::CliResult::err("capture", cli::CliExitCode::RuntimeError, e);
                        println!("{}", cli::format_cli_result(&res, inv.flags.json));
                        std::process::exit(res.exit_code as i32);
                    }
                    if let Err(e) = host.ensure_render_runtime() {
                        let res = cli::CliResult::err("capture", cli::CliExitCode::RuntimeError, e);
                        println!("{}", cli::format_cli_result(&res, inv.flags.json));
                        host.shutdown();
                        std::process::exit(res.exit_code as i32);
                    }
                    host.scene_bridge.load_template_scene(&mut host.world, &template);
                    for _ in 0..ticks {
                        let _ = host.run_one_sim_tick(1.0 / 60.0);
                        host.step_render_frame();
                    }
                    host.last_capture_bytes = 0;
                    host.pending_capture_path = Some(out.clone());
                    host.step_render_frame();
                    let bytes = host.last_capture_bytes;
                    let val_errs = host
                        .render_runtime
                        .as_ref()
                        .map(|rt| rt.surface_ring.validation_error_count(&rt.gpu.device))
                        .unwrap_or(0);
                    let vram_creates = host
                        .render_runtime
                        .as_ref()
                        .map(|rt| rt.gpu_pool.creation_count())
                        .unwrap_or(0);
                    host.shutdown();
                    let res = if bytes > 0 {
                        cli::CliResult::ok(
                            "capture",
                            format!("captured {width}x{height} PNG ({bytes} B, dx12_val_errs={val_errs}) -> {}", out.display()),
                            format!(
                                "{{\"path\":\"{}\",\"template\":\"{}\",\"width\":{width},\"height\":{height},\"bytes\":{bytes},\"dx12_val_errs\":{val_errs},\"vram_creation_count\":{vram_creates}}}",
                                cli::json_escape(&out.display().to_string()),
                                cli::json_escape(&template)
                            ),
                        )
                    } else {
                        cli::CliResult::err(
                            "capture",
                            cli::CliExitCode::RuntimeError,
                            format!("failed to capture viewport PNG to {}", out.display()),
                        )
                    };
                    println!("{}", cli::format_cli_result(&res, inv.flags.json));
                    std::process::exit(res.exit_code as i32);
                }
                _ => {
                    let res = cli::execute_standalone_command(&inv);
                    println!("{}", cli::format_cli_result(&res, inv.flags.json));
                    std::process::exit(res.exit_code as i32);
                }
            },
            Err(err_res) => {
                println!("{}", cli::format_cli_result(&err_res, wants_json));
                std::process::exit(err_res.exit_code as i32);
            }
        }
    }

    let script_mode = args.iter().any(|a| a == "--script");
    let enable_render = args.iter().any(|a| a == "--render");
    let enable_physics = args.iter().any(|a| a == "--physics");
    let enable_ipc = enable_render || args.iter().any(|a| a == "--ipc");
    let dx12_validation = args.iter().any(|a| a == "--dx12-validation")
        || env::var("ENGINE_DX12_VALIDATION").as_deref() == Ok("1");

    let initial_size = args
        .windows(2)
        .find(|w| w[0] == "--size")
        .and_then(|w| parse_size(&w[1]))
        .unwrap_or((1280, 720));

    let target_fps = args
        .windows(2)
        .find(|w| w[0] == "--fps")
        .and_then(|w| w[1].parse::<u32>().ok())
        .unwrap_or(if enable_render { 120 } else { 60 });

    let pipe_name = args
        .windows(2)
        .find(|w| w[0] == "--pipe")
        .map(|w| w[1].clone());

    let mut host = EngineHost::new(dx12_validation, initial_size);
    if let Err(e) = host.load_initial_logic() {
        eprintln!("[engine_host] Fatal: failed to load initial plugin_logic: {e}");
        std::process::exit(1);
    }

    if enable_physics {
        if let Err(e) = host.toggle_physics() {
            eprintln!("[engine_host] Warning: failed to attach plugin_physics: {e}");
        }
    }
    if enable_render {
        if let Err(e) = host.ensure_render_runtime() {
            eprintln!("[engine_host] Fatal: failed to initialize DX12 render runtime: {e}");
            std::process::exit(1);
        }
    }
    if enable_ipc {
        host.enable_ipc(pipe_name);
    }

    if script_mode {
        run_script_mode(&mut host);
    } else {
        run_interactive_mode(&mut host, target_fps);
    }

    host.shutdown();
}
