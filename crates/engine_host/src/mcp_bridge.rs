//! Phase 9B: Named Pipe BRP Adapter implementing `mcp_core::McpEngineBackend`.
//!
//! Translates standard MCP JSON-RPC 2.0 tool calls into existing `engine_ipc::EditorRequest`
//! messages over Windows Named Pipe without touching `engine_sdk` or `engine_render_sdk`.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

use engine_ipc::{DEFAULT_PIPE_NAME, EditorRequest, EngineResponse, FieldValueDto};

use crate::mcp_core::{JsonVal, McpEngineBackend, McpServerConfig, parse_json, run_stdio_loop};
use crate::plugin_registry::PluginRegistry;

const MAX_RESP_BYTES: u64 = 524_288;

pub struct NamedPipeBrpBackend {
    project_root: PathBuf,
    pipe_name: String,
}

impl NamedPipeBrpBackend {
    pub fn new(project_root: PathBuf, pipe_name: Option<String>) -> Self {
        Self {
            project_root,
            pipe_name: pipe_name.unwrap_or_else(|| DEFAULT_PIPE_NAME.to_string()),
        }
    }

    fn send_brp(&self, req: &EditorRequest) -> Result<EngineResponse, String> {
        let mut last_err = None;
        let mut opened = None;
        for _ in 0..25 {
            match OpenOptions::new()
                .read(true)
                .write(true)
                .open(&self.pipe_name)
            {
                Ok(f) => {
                    opened = Some(f);
                    break;
                }
                Err(e) => {
                    let retryable = e.kind() == io::ErrorKind::NotFound
                        || e.raw_os_error() == Some(231); // ERROR_PIPE_BUSY
                    last_err = Some(e);
                    if !retryable {
                        break;
                    }
                    thread::sleep(Duration::from_millis(15));
                }
            }
        }
        let file = opened.ok_or_else(|| {
            format!(
                "engine_host BRP pipe '{}' unavailable: {}",
                self.pipe_name,
                last_err.map(|e| e.to_string()).unwrap_or_default()
            )
        })?;
        let mut writer = file
            .try_clone()
            .map_err(|e| format!("failed to clone pipe handle: {e}"))?;
        let mut reader = BufReader::new(file);

        let payload =
            serde_json::to_string(req).map_err(|e| format!("BRP serialize error: {e}"))?;
        writeln!(writer, "{payload}").map_err(|e| format!("BRP write error: {e}"))?;
        writer.flush().map_err(|e| format!("BRP flush error: {e}"))?;

        let mut line = String::new();
        let n = (&mut reader)
            .take(MAX_RESP_BYTES)
            .read_line(&mut line)
            .map_err(|e| format!("BRP read error: {e}"))?;
        if n == 0 {
            return Err("BRP pipe closed before response".to_string());
        }
        serde_json::from_str::<EngineResponse>(line.trim())
            .map_err(|e| format!("BRP response parse error: {e}"))
    }

    fn fetch_state(
        &self,
    ) -> Result<(engine_ipc::EngineTelemetry, engine_ipc::SceneHierarchySnapshot), String> {
        match self.send_brp(&EditorRequest::GetState)? {
            EngineResponse::State {
                telemetry, scene, ..
            } => Ok((telemetry, scene)),
            EngineResponse::Ack { ok, message } => {
                Err(format!("unexpected Ack({ok}): {message}"))
            }
        }
    }
}

fn j_obj(pairs: Vec<(&str, JsonVal)>) -> JsonVal {
    JsonVal::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

impl McpEngineBackend for NamedPipeBrpBackend {
    fn list_entities(&mut self, limit: usize, name_filter: Option<&str>) -> Result<JsonVal, String> {
        let (_, scene) = self.fetch_state()?;
        let filter_lower = name_filter.map(|s| s.to_ascii_lowercase());
        let mut items = Vec::new();
        for ent in scene.featured_entities {
            if let Some(ref f) = filter_lower
                && !ent.name.to_ascii_lowercase().contains(f)
            {
                continue;
            }
            items.push(j_obj(vec![
                ("entity_bits", JsonVal::Num(ent.entity_bits as f64)),
                ("name", JsonVal::Str(ent.name)),
                ("kind", JsonVal::Str(ent.kind)),
                ("visible", JsonVal::Bool(ent.visible)),
            ]));
            if items.len() >= limit {
                break;
            }
        }
        Ok(j_obj(vec![
            ("total_entities", JsonVal::Num(scene.total_entities as f64)),
            ("count", JsonVal::Num(items.len() as f64)),
            ("entities", JsonVal::Arr(items)),
        ]))
    }

    fn inspect_entity(&mut self, entity_bits: u64) -> Result<JsonVal, String> {
        let _ = self.send_brp(&EditorRequest::SelectEntity { entity_bits })?;
        let (_, scene) = self.fetch_state()?;
        let comps: Vec<JsonVal> = scene
            .selected_components
            .into_iter()
            .map(|c| {
                let fields: Vec<JsonVal> = c
                    .fields
                    .into_iter()
                    .map(|f| {
                        let val_str = format!("{:?}", f.value);
                        j_obj(vec![
                            ("name", JsonVal::Str(f.name)),
                            ("value", JsonVal::Str(val_str)),
                            ("read_only", JsonVal::Bool(f.read_only)),
                        ])
                    })
                    .collect();
                j_obj(vec![
                    ("type_path", JsonVal::Str(c.type_path)),
                    ("short_name", JsonVal::Str(c.short_name)),
                    ("fields", JsonVal::Arr(fields)),
                ])
            })
            .collect();
        Ok(j_obj(vec![
            (
                "selected_entity_bits",
                JsonVal::Num(scene.selected_entity_bits as f64),
            ),
            ("components", JsonVal::Arr(comps)),
        ]))
    }

    fn spawn_entity(&mut self, name: &str, kind: &str, pos: [f32; 3]) -> Result<JsonVal, String> {
        let resp = self.send_brp(&EditorRequest::SpawnEntity {
            name: name.to_string(),
            kind: kind.to_string(),
            translation: pos,
        })?;
        Ok(j_obj(vec![
            ("spawned", JsonVal::Bool(true)),
            ("name", JsonVal::Str(name.to_string())),
            ("kind", JsonVal::Str(kind.to_string())),
            ("brp_response", JsonVal::Str(format!("{resp:?}"))),
        ]))
    }

    fn set_transform(
        &mut self,
        entity_bits: u64,
        pos: Option<[f32; 3]>,
        rot_deg: Option<[f32; 3]>,
        scale: Option<[f32; 3]>,
    ) -> Result<JsonVal, String> {
        let mut applied = 0usize;
        for (field, maybe_vec) in [
            ("translation", pos),
            ("rotation_deg", rot_deg),
            ("scale", scale),
        ] {
            if let Some(v) = maybe_vec {
                let _ = self.send_brp(&EditorRequest::SetComponentField {
                    entity_bits,
                    type_path: "engine_sdk::Transform3D".to_string(),
                    field_name: field.to_string(),
                    value: FieldValueDto::Vec3(v),
                })?;
                applied += 1;
            }
        }
        Ok(j_obj(vec![
            ("entity_bits", JsonVal::Num(entity_bits as f64)),
            ("fields_updated", JsonVal::Num(applied as f64)),
        ]))
    }

    fn set_material(
        &mut self,
        entity_bits: u64,
        base_color: Option<[f32; 3]>,
        metallic: Option<f32>,
        roughness: Option<f32>,
    ) -> Result<JsonVal, String> {
        let mut applied = 0usize;
        if let Some(rgb) = base_color {
            let _ = self.send_brp(&EditorRequest::SetComponentField {
                entity_bits,
                type_path: "engine_sdk::MaterialPbr".to_string(),
                field_name: "base_color".to_string(),
                value: FieldValueDto::Vec3(rgb),
            })?;
            applied += 1;
        }
        if let Some(m) = metallic {
            let _ = self.send_brp(&EditorRequest::SetComponentField {
                entity_bits,
                type_path: "engine_sdk::MaterialPbr".to_string(),
                field_name: "metallic".to_string(),
                value: FieldValueDto::F32(m),
            })?;
            applied += 1;
        }
        if let Some(r) = roughness {
            let _ = self.send_brp(&EditorRequest::SetComponentField {
                entity_bits,
                type_path: "engine_sdk::MaterialPbr".to_string(),
                field_name: "roughness".to_string(),
                value: FieldValueDto::F32(r),
            })?;
            applied += 1;
        }
        Ok(j_obj(vec![
            ("entity_bits", JsonVal::Num(entity_bits as f64)),
            ("fields_updated", JsonVal::Num(applied as f64)),
        ]))
    }

    fn set_post_process(
        &mut self,
        exposure: f32,
        bloom: f32,
        vignette: f32,
        fog: f32,
    ) -> Result<JsonVal, String> {
        let _ = self.send_brp(&EditorRequest::SetPostProcess {
            exposure,
            bloom_intensity: bloom,
            vignette_strength: vignette,
            fog_density: fog,
        })?;
        Ok(j_obj(vec![
            ("exposure", JsonVal::Num(exposure as f64)),
            ("bloom", JsonVal::Num(bloom as f64)),
            ("vignette", JsonVal::Num(vignette as f64)),
            ("fog", JsonVal::Num(fog as f64)),
        ]))
    }

    fn scene_save_load(&mut self, action: &str, rel_path: &str) -> Result<JsonVal, String> {
        let req = match action {
            "save" => EditorRequest::SaveScene {
                path: rel_path.to_string(),
            },
            "load" => EditorRequest::LoadScene {
                path: rel_path.to_string(),
            },
            other => return Err(format!("unsupported scene action '{other}'")),
        };
        let _ = self.send_brp(&req)?;
        Ok(j_obj(vec![
            ("action", JsonVal::Str(action.to_string())),
            ("path", JsonVal::Str(rel_path.to_string())),
        ]))
    }

    fn get_profiler_stats(&mut self) -> Result<JsonVal, String> {
        let (t, _) = self.fetch_state()?;
        Ok(j_obj(vec![
            ("tick", JsonVal::Num(t.tick as f64)),
            ("fps", JsonVal::Num(t.fps as f64)),
            ("avg_frame_ms", JsonVal::Num(t.avg_frame_ms as f64)),
            ("p95_frame_ms", JsonVal::Num(t.p95_frame_ms as f64)),
            ("sim_ms", JsonVal::Num(t.sim_ms as f64)),
            ("render_ms", JsonVal::Num(t.render_ms as f64)),
            ("vram_pool_bytes", JsonVal::Num(t.vram_pool_bytes as f64)),
            (
                "vram_creation_count",
                JsonVal::Num(t.vram_creation_count as f64),
            ),
            (
                "dx12_validation_errors",
                JsonVal::Num(t.dx12_validation_errors as f64),
            ),
            ("watched_asset_count", JsonVal::Num(t.watched_asset_count as f64)),
            ("asset_reloads", JsonVal::Num(t.asset_reloads as f64)),
        ]))
    }

    fn viewport_capture(&mut self, rel_path: &str) -> Result<JsonVal, String> {
        let full_path = self.project_root.join(rel_path);
        let _ = fs::remove_file(&full_path);
        let full_str = full_path.to_string_lossy().to_string();
        let _ = self.send_brp(&EditorRequest::CaptureViewport {
            path: full_str.clone(),
        })?;
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if let Ok(bytes) = fs::read(&full_path)
                && bytes.len() >= 32
                && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
            {
                let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
                let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
                return Ok(j_obj(vec![
                    ("captured", JsonVal::Bool(true)),
                    ("rel_path", JsonVal::Str(rel_path.to_string())),
                    ("full_path", JsonVal::Str(full_str)),
                    ("width", JsonVal::Num(width as f64)),
                    ("height", JsonVal::Num(height as f64)),
                    ("bytes", JsonVal::Num(bytes.len() as f64)),
                ]));
            }
            thread::sleep(Duration::from_millis(25));
        }
        Err(format!(
            "viewport_capture timed out waiting for PNG at {}",
            full_path.display()
        ))
    }

    fn list_plugins(&mut self) -> Result<JsonVal, String> {
        let plugins_dir = self.project_root.join("plugins");
        let mut reg = PluginRegistry::new();
        let ids = reg
            .discover_dir(&plugins_dir)
            .map_err(|e| format!("plugin discovery error: {e}"))?;
        let order = reg
            .resolve_load_order()
            .map_err(|e| format!("plugin dependency resolution error: {e}"))?;
        let plugins_val = parse_json(&reg.to_json_summary())
            .map_err(|e| format!("plugin json parse error: {e}"))?;
        Ok(j_obj(vec![
            ("count", JsonVal::Num(ids.len() as f64)),
            (
                "load_order",
                JsonVal::Arr(order.into_iter().map(JsonVal::Str).collect()),
            ),
            ("plugins", plugins_val),
        ]))
    }
}

pub fn run_mcp_stdio_server(
    project_root: PathBuf,
    pipe_name: Option<String>,
) -> Result<usize, String> {
    let cfg = McpServerConfig {
        project_root: project_root.clone(),
        server_name: "09-rust-engine-mcp".to_string(),
        server_version: env!("CARGO_PKG_VERSION").to_string(),
    };
    let mut backend = NamedPipeBrpBackend::new(project_root, pipe_name);
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    run_stdio_loop(stdin.lock(), &mut stdout, &cfg, &mut backend)
}
