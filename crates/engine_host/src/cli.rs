//! Phase 8D: Headless Native CLI (`engine_host cli <subcommand> ...`).
//!
//! Zero external dependencies (`std::*` only), deterministic exit codes (`0/2/3/4`),
//! machine-readable `--json` envelope, and bilingual (`zh-CN` / `en-US`) help output.

use std::env;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::pak_vfs::{PakArchive, cook_directory_to_pak};
use crate::plugin_registry::PluginRegistry;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum CliExitCode {
    Ok = 0,
    UsageOrValidation = 2,
    RuntimeError = 3,
    IoError = 4,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliGlobalFlags {
    pub json: bool,
    pub lang: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Help,
    ProjectNew {
        name: String,
        template: String,
        dir: PathBuf,
    },
    ProjectInfo {
        dir: PathBuf,
    },
    SceneValidate {
        path: PathBuf,
    },
    SceneInspect {
        path: PathBuf,
    },
    AssetCheck {
        dir: PathBuf,
    },
    Doctor {
        project_dir: PathBuf,
    },
    PluginList {
        dir: PathBuf,
    },
    PluginValidate {
        dir: PathBuf,
    },
    PluginInfo {
        id: String,
        dir: PathBuf,
    },
    Capture {
        out: PathBuf,
        template: String,
        width: u32,
        height: u32,
        ticks: u32,
    },
    PakPack {
        src_dir: PathBuf,
        out_pak: PathBuf,
    },
    PakInspect {
        pak_path: PathBuf,
    },
    PakVerify {
        pak_path: PathBuf,
    },
    McpServe {
        project_root: PathBuf,
        pipe_name: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliInvocation {
    pub flags: CliGlobalFlags,
    pub command: CliCommand,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliResult {
    pub exit_code: CliExitCode,
    pub command_name: &'static str,
    pub ok: bool,
    pub summary: String,
    pub data_json: String,
    pub error: Option<String>,
}

impl CliResult {
    pub fn ok(command_name: &'static str, summary: impl Into<String>, data_json: String) -> Self {
        Self {
            exit_code: CliExitCode::Ok,
            command_name,
            ok: true,
            summary: summary.into(),
            data_json,
            error: None,
        }
    }

    pub fn err(
        command_name: &'static str,
        exit_code: CliExitCode,
        error: impl Into<String>,
    ) -> Self {
        let msg = error.into();
        Self {
            exit_code,
            command_name,
            ok: false,
            summary: msg.clone(),
            data_json: "{}".to_string(),
            error: Some(msg),
        }
    }
}

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 4);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn format_cli_result(res: &CliResult, json: bool) -> String {
    if json {
        let err_json = match &res.error {
            Some(e) => format!("\"{}\"", json_escape(e)),
            None => "null".to_string(),
        };
        format!(
            "{{\"ok\":{},\"code\":{},\"command\":\"{}\",\"summary\":\"{}\",\"data\":{},\"error\":{}}}",
            res.ok,
            res.exit_code as i32,
            json_escape(res.command_name),
            json_escape(&res.summary),
            res.data_json,
            err_json
        )
    } else if res.ok {
        format!("[OK] {}: {}", res.command_name, res.summary)
    } else {
        format!(
            "[ERR code={}] {}: {}",
            res.exit_code as i32,
            res.command_name,
            res.error.as_deref().unwrap_or(&res.summary)
        )
    }
}

fn validate_project_name(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.len() > 96 {
        return Err("project name must be 1..=96 chars".to_string());
    }
    if trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
    {
        return Err(format!("invalid project name '{trimmed}'"));
    }
    for comp in Path::new(trimmed).components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err(format!("invalid path component in project name '{trimmed}'"));
        }
    }
    Ok(())
}

pub fn parse_cli_args(args: &[String]) -> Result<CliInvocation, CliResult> {
    let mut json = false;
    let mut lang = "zh-CN".to_string();
    let mut rest: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                json = true;
                i += 1;
            }
            "--lang" => {
                let Some(val) = args.get(i + 1) else {
                    return Err(CliResult::err(
                        "cli",
                        CliExitCode::UsageOrValidation,
                        "--lang requires a locale code (zh-CN | en-US)",
                    ));
                };
                lang = val.clone();
                i += 2;
            }
            other => {
                rest.push(other.to_string());
                i += 1;
            }
        }
    }

    let flags = CliGlobalFlags { json, lang };
    if rest.is_empty() || matches!(rest[0].as_str(), "help" | "-h" | "--help") {
        return Ok(CliInvocation {
            flags,
            command: CliCommand::Help,
        });
    }

    let sub = rest[0].as_str();
    match sub {
        "project" => {
            let Some(action) = rest.get(1).map(String::as_str) else {
                return Err(CliResult::err(
                    "project",
                    CliExitCode::UsageOrValidation,
                    "expected subcommand: project <new|info>",
                ));
            };
            match action {
                "new" => {
                    let Some(name) = rest.get(2).cloned() else {
                        return Err(CliResult::err(
                            "project.new",
                            CliExitCode::UsageOrValidation,
                            "usage: project new <name> [--template <empty_3d|starter_demo|physics_playground>] [--dir <path>]",
                        ));
                    };
                    if let Err(e) = validate_project_name(&name) {
                        return Err(CliResult::err(
                            "project.new",
                            CliExitCode::UsageOrValidation,
                            e,
                        ));
                    }
                    let mut template = "empty_3d".to_string();
                    let mut dir = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                    let mut j = 3;
                    while j < rest.len() {
                        match rest[j].as_str() {
                            "--template" => {
                                let Some(v) = rest.get(j + 1) else {
                                    return Err(CliResult::err(
                                        "project.new",
                                        CliExitCode::UsageOrValidation,
                                        "--template requires a value",
                                    ));
                                };
                                template = v.clone();
                                j += 2;
                            }
                            "--dir" => {
                                let Some(v) = rest.get(j + 1) else {
                                    return Err(CliResult::err(
                                        "project.new",
                                        CliExitCode::UsageOrValidation,
                                        "--dir requires a path",
                                    ));
                                };
                                dir = PathBuf::from(v);
                                j += 2;
                            }
                            other => {
                                return Err(CliResult::err(
                                    "project.new",
                                    CliExitCode::UsageOrValidation,
                                    format!("unknown flag '{other}'"),
                                ));
                            }
                        }
                    }
                    if !matches!(
                        template.as_str(),
                        "empty_3d" | "starter_demo" | "physics_playground"
                    ) {
                        return Err(CliResult::err(
                            "project.new",
                            CliExitCode::UsageOrValidation,
                            format!(
                                "invalid template '{template}'; expected empty_3d | starter_demo | physics_playground"
                            ),
                        ));
                    }
                    Ok(CliInvocation {
                        flags,
                        command: CliCommand::ProjectNew {
                            name,
                            template,
                            dir,
                        },
                    })
                }
                "info" => {
                    let dir = rest
                        .get(2)
                        .map(PathBuf::from)
                        .unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
                    Ok(CliInvocation {
                        flags,
                        command: CliCommand::ProjectInfo { dir },
                    })
                }
                other => Err(CliResult::err(
                    "project",
                    CliExitCode::UsageOrValidation,
                    format!("unknown project subcommand '{other}'"),
                )),
            }
        }
        "scene" => {
            let Some(action) = rest.get(1).map(String::as_str) else {
                return Err(CliResult::err(
                    "scene",
                    CliExitCode::UsageOrValidation,
                    "expected subcommand: scene <validate|inspect> <path.ron>",
                ));
            };
            let Some(path) = rest.get(2).map(PathBuf::from) else {
                return Err(CliResult::err(
                    "scene",
                    CliExitCode::UsageOrValidation,
                    format!("scene {action} requires <path.ron>"),
                ));
            };
            match action {
                "validate" => Ok(CliInvocation {
                    flags,
                    command: CliCommand::SceneValidate { path },
                }),
                "inspect" => Ok(CliInvocation {
                    flags,
                    command: CliCommand::SceneInspect { path },
                }),
                other => Err(CliResult::err(
                    "scene",
                    CliExitCode::UsageOrValidation,
                    format!("unknown scene subcommand '{other}'"),
                )),
            }
        }
        "asset" => {
            let Some(action) = rest.get(1).map(String::as_str) else {
                return Err(CliResult::err(
                    "asset",
                    CliExitCode::UsageOrValidation,
                    "expected subcommand: asset check <dir>",
                ));
            };
            match action {
                "check" => {
                    let dir = rest
                        .get(2)
                        .map(PathBuf::from)
                        .unwrap_or_else(|| PathBuf::from("assets"));
                    Ok(CliInvocation {
                        flags,
                        command: CliCommand::AssetCheck { dir },
                    })
                }
                other => Err(CliResult::err(
                    "asset",
                    CliExitCode::UsageOrValidation,
                    format!("unknown asset subcommand '{other}'"),
                )),
            }
        }
        "doctor" => {
            let mut project_dir = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let mut j = 1;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--dir" => {
                        let Some(v) = rest.get(j + 1) else {
                            return Err(CliResult::err(
                                "doctor",
                                CliExitCode::UsageOrValidation,
                                "--dir requires a path",
                            ));
                        };
                        project_dir = PathBuf::from(v);
                        j += 2;
                    }
                    other => {
                        return Err(CliResult::err(
                            "doctor",
                            CliExitCode::UsageOrValidation,
                            format!("unknown doctor flag '{other}'"),
                        ));
                    }
                }
            }
            Ok(CliInvocation {
                flags,
                command: CliCommand::Doctor { project_dir },
            })
        }
        "plugin" => {
            let Some(action) = rest.get(1).map(String::as_str) else {
                return Err(CliResult::err(
                    "plugin",
                    CliExitCode::UsageOrValidation,
                    "expected subcommand: plugin <list|validate|info>",
                ));
            };
            let parse_dir_flag = |start: usize| -> Result<PathBuf, CliResult> {
                let mut dir = PathBuf::from("plugins");
                let mut j = start;
                while j < rest.len() {
                    match rest[j].as_str() {
                        "--dir" => {
                            let Some(v) = rest.get(j + 1) else {
                                return Err(CliResult::err(
                                    "plugin",
                                    CliExitCode::UsageOrValidation,
                                    "--dir requires a path",
                                ));
                            };
                            dir = PathBuf::from(v);
                            j += 2;
                        }
                        other => {
                            return Err(CliResult::err(
                                "plugin",
                                CliExitCode::UsageOrValidation,
                                format!("unknown plugin flag '{other}'"),
                            ));
                        }
                    }
                }
                Ok(dir)
            };
            match action {
                "list" => Ok(CliInvocation {
                    flags,
                    command: CliCommand::PluginList {
                        dir: parse_dir_flag(2)?,
                    },
                }),
                "validate" => Ok(CliInvocation {
                    flags,
                    command: CliCommand::PluginValidate {
                        dir: parse_dir_flag(2)?,
                    },
                }),
                "info" => {
                    let Some(id) = rest.get(2).cloned() else {
                        return Err(CliResult::err(
                            "plugin.info",
                            CliExitCode::UsageOrValidation,
                            "usage: plugin info <plugin_id> [--dir <plugins_dir>]",
                        ));
                    };
                    Ok(CliInvocation {
                        flags,
                        command: CliCommand::PluginInfo {
                            id,
                            dir: parse_dir_flag(3)?,
                        },
                    })
                }
                other => Err(CliResult::err(
                    "plugin",
                    CliExitCode::UsageOrValidation,
                    format!("unknown plugin subcommand '{other}'"),
                )),
            }
        }
        "capture" => {
            let mut out = PathBuf::from("captures/viewport.png");
            let mut template = "starter_demo".to_string();
            let mut width = 1280u32;
            let mut height = 720u32;
            let mut ticks = 8u32;
            let mut j = 1;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--out" => {
                        let Some(v) = rest.get(j + 1) else {
                            return Err(CliResult::err(
                                "capture",
                                CliExitCode::UsageOrValidation,
                                "--out requires a PNG path",
                            ));
                        };
                        out = PathBuf::from(v);
                        j += 2;
                    }
                    "--template" => {
                        let Some(v) = rest.get(j + 1) else {
                            return Err(CliResult::err(
                                "capture",
                                CliExitCode::UsageOrValidation,
                                "--template requires a template id",
                            ));
                        };
                        template = v.clone();
                        j += 2;
                    }
                    "--width" => {
                        let Some(v) = rest.get(j + 1).and_then(|s| s.parse::<u32>().ok()) else {
                            return Err(CliResult::err(
                                "capture",
                                CliExitCode::UsageOrValidation,
                                "--width requires an integer 64..=4096",
                            ));
                        };
                        width = v.clamp(64, 4096);
                        j += 2;
                    }
                    "--height" => {
                        let Some(v) = rest.get(j + 1).and_then(|s| s.parse::<u32>().ok()) else {
                            return Err(CliResult::err(
                                "capture",
                                CliExitCode::UsageOrValidation,
                                "--height requires an integer 64..=4096",
                            ));
                        };
                        height = v.clamp(64, 4096);
                        j += 2;
                    }
                    "--ticks" => {
                        let Some(v) = rest.get(j + 1).and_then(|s| s.parse::<u32>().ok()) else {
                            return Err(CliResult::err(
                                "capture",
                                CliExitCode::UsageOrValidation,
                                "--ticks requires a non-negative integer",
                            ));
                        };
                        ticks = v.clamp(1, 600);
                        j += 2;
                    }
                    other => {
                        return Err(CliResult::err(
                            "capture",
                            CliExitCode::UsageOrValidation,
                            format!("unknown capture flag '{other}'"),
                        ));
                    }
                }
            }
            if !matches!(
                template.as_str(),
                "empty_3d" | "starter_demo" | "physics_playground"
            ) {
                return Err(CliResult::err(
                    "capture",
                    CliExitCode::UsageOrValidation,
                    format!("invalid template '{template}'"),
                ));
            }
            Ok(CliInvocation {
                flags,
                command: CliCommand::Capture {
                    out,
                    template,
                    width,
                    height,
                    ticks,
                },
            })
        }
        "pak" => {
            let Some(action) = rest.get(1).map(String::as_str) else {
                return Err(CliResult::err(
                    "pak",
                    CliExitCode::UsageOrValidation,
                    "expected subcommand: pak <pack|inspect|verify>",
                ));
            };
            match action {
                "pack" => {
                    let Some(src_dir) = rest.get(2).map(PathBuf::from) else {
                        return Err(CliResult::err(
                            "pak.pack",
                            CliExitCode::UsageOrValidation,
                            "usage: pak pack <src_dir> --out <archive.pak>",
                        ));
                    };
                    let mut out_pak = PathBuf::from("dist/assets.pak");
                    let mut j = 3;
                    while j < rest.len() {
                        match rest[j].as_str() {
                            "--out" => {
                                let Some(v) = rest.get(j + 1) else {
                                    return Err(CliResult::err(
                                        "pak.pack",
                                        CliExitCode::UsageOrValidation,
                                        "--out requires a .pak output path",
                                    ));
                                };
                                out_pak = PathBuf::from(v);
                                j += 2;
                            }
                            other => {
                                return Err(CliResult::err(
                                    "pak.pack",
                                    CliExitCode::UsageOrValidation,
                                    format!("unknown pak pack flag '{other}'"),
                                ));
                            }
                        }
                    }
                    Ok(CliInvocation {
                        flags,
                        command: CliCommand::PakPack { src_dir, out_pak },
                    })
                }
                "inspect" => {
                    let Some(pak_path) = rest.get(2).map(PathBuf::from) else {
                        return Err(CliResult::err(
                            "pak.inspect",
                            CliExitCode::UsageOrValidation,
                            "usage: pak inspect <archive.pak>",
                        ));
                    };
                    Ok(CliInvocation {
                        flags,
                        command: CliCommand::PakInspect { pak_path },
                    })
                }
                "verify" => {
                    let Some(pak_path) = rest.get(2).map(PathBuf::from) else {
                        return Err(CliResult::err(
                            "pak.verify",
                            CliExitCode::UsageOrValidation,
                            "usage: pak verify <archive.pak>",
                        ));
                    };
                    Ok(CliInvocation {
                        flags,
                        command: CliCommand::PakVerify { pak_path },
                    })
                }
                other => Err(CliResult::err(
                    "pak",
                    CliExitCode::UsageOrValidation,
                    format!("unknown pak subcommand '{other}'"),
                )),
            }
        }
        "mcp" => {
            let mut j = 1;
            if rest.get(1).map(String::as_str) == Some("serve") {
                j = 2;
            }
            let mut project_root = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            let mut pipe_name = None;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--project-root" => {
                        let Some(v) = rest.get(j + 1) else {
                            return Err(CliResult::err(
                                "mcp.serve",
                                CliExitCode::UsageOrValidation,
                                "--project-root requires a path",
                            ));
                        };
                        project_root = PathBuf::from(v);
                        j += 2;
                    }
                    "--pipe" => {
                        let Some(v) = rest.get(j + 1) else {
                            return Err(CliResult::err(
                                "mcp.serve",
                                CliExitCode::UsageOrValidation,
                                "--pipe requires a pipe name",
                            ));
                        };
                        pipe_name = Some(v.clone());
                        j += 2;
                    }
                    other => {
                        return Err(CliResult::err(
                            "mcp.serve",
                            CliExitCode::UsageOrValidation,
                            format!("unknown mcp flag '{other}'"),
                        ));
                    }
                }
            }
            Ok(CliInvocation {
                flags,
                command: CliCommand::McpServe {
                    project_root,
                    pipe_name,
                },
            })
        }
        other => Err(CliResult::err(
            "cli",
            CliExitCode::UsageOrValidation,
            format!("unknown command '{other}' (run `engine_host cli help`)"),
        )),
    }
}

fn extract_ron_quoted(text: &str, key: &str) -> Option<String> {
    let needle = format!("{key}:");
    let idx = text.find(&needle)?;
    let after = text[idx + needle.len()..].trim_start();
    let after = after.strip_prefix('"')?;
    let end = after.find('"')?;
    Some(after[..end].to_string())
}

fn count_files_recursive(dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut n = 0usize;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            n += count_files_recursive(&p);
        } else if p.is_file() {
            n += 1;
        }
    }
    n
}

fn validate_asset_file(path: &Path) -> Result<&'static str, String> {
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let bytes = fs::read(path).map_err(|e| format!("read error: {e}"))?;
    match ext.as_str() {
        "glb" => {
            if bytes.len() < 12 || &bytes[0..4] != b"glTF" {
                return Err("invalid GLB magic or truncated header".to_string());
            }
            Ok("glb")
        }
        "ktx2" => {
            const KTX2_MAGIC: [u8; 12] = [
                0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A,
            ];
            if bytes.len() < 80 || bytes[0..12] != KTX2_MAGIC {
                return Err("invalid KTX2 v2.0 magic or truncated header".to_string());
            }
            Ok("ktx2")
        }
        "hdr" => {
            let head = String::from_utf8_lossy(&bytes[..bytes.len().min(32)]);
            if !(head.starts_with("#?RADIANCE") || head.starts_with("#?RGBE")) {
                return Err("invalid Radiance HDR magic".to_string());
            }
            Ok("hdr")
        }
        "ron" => {
            let text = std::str::from_utf8(&bytes).map_err(|_| "non-UTF8 RON file".to_string())?;
            if text.trim().is_empty() {
                return Err("empty RON file".to_string());
            }
            Ok("ron")
        }
        "wgsl" => {
            let text = std::str::from_utf8(&bytes).map_err(|_| "non-UTF8 WGSL file".to_string())?;
            if text.trim().is_empty() {
                return Err("empty WGSL file".to_string());
            }
            Ok("wgsl")
        }
        _ => Ok("other"),
    }
}

fn scan_assets_for_check(
    dir: &Path,
    counts: &mut [usize; 5],
    invalid: &mut Vec<(String, String)>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        if p.is_dir() {
            scan_assets_for_check(&p, counts, invalid);
        } else if p.is_file() {
            match validate_asset_file(&p) {
                Ok("glb") => counts[0] += 1,
                Ok("ktx2") => counts[1] += 1,
                Ok("hdr") => counts[2] += 1,
                Ok("ron") => counts[3] += 1,
                Ok("wgsl") => counts[4] += 1,
                Ok(_) => {}
                Err(reason) => invalid.push((p.display().to_string(), reason)),
            }
        }
    }
}

pub fn execute_standalone_command(inv: &CliInvocation) -> CliResult {
    let is_en = inv.flags.lang.to_ascii_lowercase().starts_with("en");
    match &inv.command {
        CliCommand::Help => {
            let summary = if is_en {
                "09-rust-engine CLI: project <new|info> | scene <validate|inspect> | asset check | plugin <list|validate|info> | pak <pack|inspect|verify> | capture | doctor | mcp serve [--json] [--lang zh-CN|en-US]"
            } else {
                "09-rust-engine 原生 CLI：project <new|info> | scene <validate|inspect> | asset check | plugin <list|validate|info> | pak <pack|inspect|verify> | capture | doctor | mcp serve [--json] [--lang zh-CN|en-US]"
            };
            CliResult::ok(
                "help",
                summary,
                "{\"commands\":[\"project new\",\"project info\",\"scene validate\",\"scene inspect\",\"asset check\",\"plugin list\",\"plugin validate\",\"plugin info\",\"pak pack\",\"pak inspect\",\"pak verify\",\"capture\",\"doctor\",\"mcp serve\"]}".to_string(),
            )
        }
        CliCommand::ProjectNew {
            name,
            template,
            dir,
        } => {
            let root = dir.join(name);
            let manifest_path = root.join("project.ron");
            if manifest_path.exists() {
                return CliResult::err(
                    "project.new",
                    CliExitCode::IoError,
                    format!("project already exists at {}", manifest_path.display()),
                );
            }
            if let Err(e) = fs::create_dir_all(root.join("scenes"))
                .and_then(|_| fs::create_dir_all(root.join("assets")))
            {
                return CliResult::err(
                    "project.new",
                    CliExitCode::IoError,
                    format!("failed to create project dirs: {e}"),
                );
            }
            let manifest = format!(
                "(\n    name: \"{}\",\n    engine_version: \"0.7.0\",\n    template: \"{template}\",\n    default_scene: \"scenes/main.ron\",\n)\n",
                name.replace('"', "\\\"")
            );
            if let Err(e) = fs::write(&manifest_path, manifest) {
                return CliResult::err(
                    "project.new",
                    CliExitCode::IoError,
                    format!("failed to write project.ron: {e}"),
                );
            }
            let data = format!(
                "{{\"name\":\"{}\",\"template\":\"{}\",\"manifest\":\"{}\"}}",
                json_escape(name),
                json_escape(template),
                json_escape(&manifest_path.display().to_string())
            );
            CliResult::ok(
                "project.new",
                format!("Created project '{}' at {}", name, root.display()),
                data,
            )
        }
        CliCommand::ProjectInfo { dir } => {
            let manifest_path = dir.join("project.ron");
            let raw = match fs::read_to_string(&manifest_path) {
                Ok(r) => r,
                Err(e) => {
                    return CliResult::err(
                        "project.info",
                        CliExitCode::IoError,
                        format!("cannot read {}: {e}", manifest_path.display()),
                    );
                }
            };
            let name = extract_ron_quoted(&raw, "name").unwrap_or_else(|| "Unknown".to_string());
            let version =
                extract_ron_quoted(&raw, "engine_version").unwrap_or_else(|| "0.7.0".to_string());
            let template =
                extract_ron_quoted(&raw, "template").unwrap_or_else(|| "empty_3d".to_string());
            let default_scene = extract_ron_quoted(&raw, "default_scene")
                .unwrap_or_else(|| "scenes/main.ron".to_string());
            let scenes_count = count_files_recursive(&dir.join("scenes"));
            let assets_count = count_files_recursive(&dir.join("assets"));
            let data = format!(
                "{{\"name\":\"{}\",\"engine_version\":\"{}\",\"template\":\"{}\",\"default_scene\":\"{}\",\"scenes_files\":{},\"assets_files\":{}}}",
                json_escape(&name),
                json_escape(&version),
                json_escape(&template),
                json_escape(&default_scene),
                scenes_count,
                assets_count
            );
            CliResult::ok(
                "project.info",
                format!("{name} (v{version}, template={template}, assets={assets_count})"),
                data,
            )
        }
        CliCommand::SceneValidate { path } | CliCommand::SceneInspect { path } => {
            let cmd_name = if matches!(inv.command, CliCommand::SceneValidate { .. }) {
                "scene.validate"
            } else {
                "scene.inspect"
            };
            let raw = match fs::read_to_string(path) {
                Ok(r) => r,
                Err(e) => {
                    return CliResult::err(
                        cmd_name,
                        CliExitCode::IoError,
                        format!("cannot read {}: {e}", path.display()),
                    );
                }
            };
            if raw.trim().is_empty() || !raw.contains("version:") || !raw.contains("entities:") {
                return CliResult::err(
                    cmd_name,
                    CliExitCode::UsageOrValidation,
                    format!("invalid scene RON structure in {}", path.display()),
                );
            }
            for bad in ["NaN", "inf", "Infinity", "-inf"] {
                if raw.contains(bad) {
                    return CliResult::err(
                        cmd_name,
                        CliExitCode::UsageOrValidation,
                        format!("non-finite float token '{bad}' in {}", path.display()),
                    );
                }
            }
            let mut entity_names = Vec::new();
            for line in raw.lines() {
                if let Some(n) = extract_ron_quoted(line, "name") {
                    entity_names.push(n);
                }
            }
            let names_json = entity_names
                .iter()
                .map(|n| format!("\"{}\"", json_escape(n)))
                .collect::<Vec<_>>()
                .join(",");
            let data = format!(
                "{{\"path\":\"{}\",\"valid\":true,\"entity_count\":{},\"entities\":[{names_json}]}}",
                json_escape(&path.display().to_string()),
                entity_names.len()
            );
            CliResult::ok(
                cmd_name,
                format!("valid scene ({} entities): {}", entity_names.len(), path.display()),
                data,
            )
        }
        CliCommand::AssetCheck { dir } => {
            if !dir.is_dir() {
                return CliResult::err(
                    "asset.check",
                    CliExitCode::IoError,
                    format!("assets directory not found: {}", dir.display()),
                );
            }
            let mut counts = [0usize; 5];
            let mut invalid = Vec::new();
            scan_assets_for_check(dir, &mut counts, &mut invalid);
            let inv_json = invalid
                .iter()
                .map(|(p, r)| {
                    format!(
                        "{{\"path\":\"{}\",\"reason\":\"{}\"}}",
                        json_escape(p),
                        json_escape(r)
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            let data = format!(
                "{{\"glb\":{},\"ktx2\":{},\"hdr\":{},\"ron\":{},\"wgsl\":{},\"invalid_count\":{},\"invalid\":[{inv_json}]}}",
                counts[0],
                counts[1],
                counts[2],
                counts[3],
                counts[4],
                invalid.len()
            );
            if !invalid.is_empty() {
                return CliResult {
                    exit_code: CliExitCode::UsageOrValidation,
                    command_name: "asset.check",
                    ok: false,
                    summary: format!("{} invalid asset(s) detected", invalid.len()),
                    data_json: data,
                    error: Some(format!("{} invalid asset(s) in {}", invalid.len(), dir.display())),
                };
            }
            CliResult::ok(
                "asset.check",
                format!(
                    "all assets valid (glb={}, ktx2={}, hdr={}, ron={}, wgsl={})",
                    counts[0], counts[1], counts[2], counts[3], counts[4]
                ),
                data,
            )
        }
        CliCommand::Doctor { project_dir } => {
            let has_cargo = project_dir.join("Cargo.toml").is_file();
            let has_assets = project_dir.join("assets").is_dir();
            let has_license = project_dir.join("LICENSE").is_file();
            let has_d3d12_layers = Path::new(r"C:\Windows\System32\D3D12SDKLayers.dll").is_file();
            let data = format!(
                "{{\"os\":\"{}\",\"arch\":\"{}\",\"engine_version\":\"0.7.0\",\"project_dir\":\"{}\",\"has_cargo_toml\":{},\"has_assets_dir\":{},\"has_license\":{},\"has_dx12_validation_layer\":{}}}",
                env::consts::OS,
                env::consts::ARCH,
                json_escape(&project_dir.display().to_string()),
                has_cargo,
                has_assets,
                has_license,
                has_d3d12_layers
            );
            CliResult::ok(
                "doctor",
                format!(
                    "os={} arch={} cargo={} assets={} license={} dx12_layers={}",
                    env::consts::OS,
                    env::consts::ARCH,
                    has_cargo,
                    has_assets,
                    has_license,
                    has_d3d12_layers
                ),
                data,
            )
        }
        CliCommand::PluginList { dir } => {
            let mut reg = PluginRegistry::new();
            match reg.discover_dir(dir) {
                Ok(ids) => {
                    let order = reg.resolve_load_order().unwrap_or_default();
                    let order_json = order
                        .iter()
                        .map(|s| format!("\"{}\"", json_escape(s)))
                        .collect::<Vec<_>>()
                        .join(",");
                    let data = format!(
                        "{{\"dir\":\"{}\",\"count\":{},\"load_order\":[{order_json}],\"plugins\":{}}}",
                        json_escape(&dir.display().to_string()),
                        ids.len(),
                        reg.to_json_summary()
                    );
                    CliResult::ok(
                        "plugin.list",
                        format!("{} plugin(s) discovered in {} (enabled order: {:?})", ids.len(), dir.display(), order),
                        data,
                    )
                }
                Err(e) => CliResult::err("plugin.list", CliExitCode::IoError, e.to_string()),
            }
        }
        CliCommand::PluginValidate { dir } => {
            let mut reg = PluginRegistry::new();
            match reg.discover_dir(dir) {
                Ok(ids) => match reg.resolve_load_order() {
                    Ok(order) => {
                        let order_json = order
                            .iter()
                            .map(|s| format!("\"{}\"", json_escape(s)))
                            .collect::<Vec<_>>()
                            .join(",");
                        let data = format!(
                            "{{\"valid\":true,\"count\":{},\"load_order\":[{order_json}]}}",
                            ids.len()
                        );
                        CliResult::ok(
                            "plugin.validate",
                            format!("{} plugin manifest(s) valid; topological order resolved ({} enabled)", ids.len(), order.len()),
                            data,
                        )
                    }
                    Err(e) => CliResult::err(
                        "plugin.validate",
                        CliExitCode::UsageOrValidation,
                        e.to_string(),
                    ),
                },
                Err(e) => CliResult::err(
                    "plugin.validate",
                    CliExitCode::UsageOrValidation,
                    e.to_string(),
                ),
            }
        }
        CliCommand::PluginInfo { id, dir } => {
            let mut reg = PluginRegistry::new();
            if let Err(e) = reg.discover_dir(dir) {
                return CliResult::err("plugin.info", CliExitCode::IoError, e.to_string());
            }
            let Some(p) = reg.get(id) else {
                return CliResult::err(
                    "plugin.info",
                    CliExitCode::UsageOrValidation,
                    format!("plugin '{}' not found in {}", id, dir.display()),
                );
            };
            let m = &p.manifest;
            let data = format!(
                "{{\"id\":\"{}\",\"display_name\":\"{}\",\"version\":\"{}\",\"category\":\"{}\",\"loading_phase\":\"{}\",\"enabled_by_default\":{},\"hot_reloadable\":{},\"dylib_stem\":{}}}",
                json_escape(&m.id),
                json_escape(&m.display_name),
                json_escape(&m.version),
                m.category.as_str(),
                m.loading_phase.as_str(),
                m.enabled_by_default,
                m.hot_reloadable,
                match &m.dylib_stem {
                    Some(s) => format!("\"{}\"", json_escape(s)),
                    None => "null".to_string(),
                }
            );
            CliResult::ok(
                "plugin.info",
                format!("{} v{} [{} / {}]", m.display_name, m.version, m.category.as_str(), m.loading_phase.as_str()),
                data,
            )
        }
        CliCommand::PakPack { src_dir, out_pak } => match cook_directory_to_pak(src_dir, out_pak) {
            Ok(sum) => {
                let data = format!(
                    "{{\"archive\":\"{}\",\"entry_count\":{},\"payload_bytes\":{},\"total_bytes\":{}}}",
                    json_escape(&sum.archive_path.display().to_string()),
                    sum.entry_count,
                    sum.payload_bytes,
                    sum.total_bytes
                );
                CliResult::ok(
                    "pak.pack",
                    format!(
                        "packed {} file(s) ({} B) -> {}",
                        sum.entry_count,
                        sum.total_bytes,
                        sum.archive_path.display()
                    ),
                    data,
                )
            }
            Err(e) => CliResult::err("pak.pack", CliExitCode::IoError, e.to_string()),
        },
        CliCommand::PakInspect { pak_path } => match PakArchive::open(pak_path) {
            Ok(arc) => {
                let entries_json = arc
                    .entries()
                    .iter()
                    .map(|e| {
                        format!(
                            "{{\"path\":\"{}\",\"size\":{},\"hash\":\"{:#018x}\"}}",
                            json_escape(&e.virtual_path),
                            e.size,
                            e.content_hash
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",");
                let data = format!(
                    "{{\"archive\":\"{}\",\"entry_count\":{},\"total_bytes\":{},\"entries\":[{entries_json}]}}",
                    json_escape(&pak_path.display().to_string()),
                    arc.len(),
                    arc.file_len()
                );
                CliResult::ok(
                    "pak.inspect",
                    format!("{} entry(ies), {} B", arc.len(), arc.file_len()),
                    data,
                )
            }
            Err(e) => CliResult::err("pak.inspect", CliExitCode::IoError, e.to_string()),
        },
        CliCommand::PakVerify { pak_path } => match PakArchive::open(pak_path) {
            Ok(arc) => {
                let rep = arc.verify_all();
                let corrupt_json = rep
                    .corrupt_entries
                    .iter()
                    .map(|s| format!("\"{}\"", json_escape(s)))
                    .collect::<Vec<_>>()
                    .join(",");
                let data = format!(
                    "{{\"valid\":{},\"entry_count\":{},\"verified_bytes\":{},\"corrupt_count\":{},\"corrupt\":[{corrupt_json}]}}",
                    rep.corrupt_entries.is_empty(),
                    rep.entry_count,
                    rep.verified_bytes,
                    rep.corrupt_entries.len()
                );
                if rep.corrupt_entries.is_empty() {
                    CliResult::ok(
                        "pak.verify",
                        format!(
                            "verified {} entry(ies) ({} B) — 0 corrupt",
                            rep.entry_count, rep.verified_bytes
                        ),
                        data,
                    )
                } else {
                    CliResult {
                        exit_code: CliExitCode::UsageOrValidation,
                        command_name: "pak.verify",
                        ok: false,
                        summary: format!("{} corrupt entry(ies) detected", rep.corrupt_entries.len()),
                        data_json: data,
                        error: Some(format!("{} corrupt entry(ies)", rep.corrupt_entries.len())),
                    }
                }
            }
            Err(e) => CliResult::err("pak.verify", CliExitCode::UsageOrValidation, e.to_string()),
        },
        CliCommand::Capture { .. } => CliResult::err(
            "capture",
            CliExitCode::RuntimeError,
            "capture must be executed by engine_host GPU entrypoint",
        ),
        CliCommand::McpServe { .. } => CliResult::err(
            "mcp.serve",
            CliExitCode::RuntimeError,
            "mcp serve must be executed by the engine_host MCP bridge entrypoint",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn tmp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let p = env::temp_dir().join(format!("engine_cli_{tag}_{}_{nanos}", std::process::id()));
        fs::create_dir_all(&p).expect("create temp dir");
        p
    }

    fn s(arr: &[&str]) -> Vec<String> {
        arr.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn parses_all_subcommands_and_global_flags() {
        let inv = parse_cli_args(&s(&[
            "--json",
            "--lang",
            "en-US",
            "project",
            "new",
            "DemoGame",
            "--template",
            "physics_playground",
        ]))
        .expect("parse project new");
        assert!(inv.flags.json);
        assert_eq!(inv.flags.lang, "en-US");
        assert!(matches!(inv.command, CliCommand::ProjectNew { .. }));

        let mcp = parse_cli_args(&s(&["mcp", "serve", "--pipe", r"\\.\pipe\test"])).unwrap();
        assert!(matches!(
            mcp.command,
            CliCommand::McpServe {
                pipe_name: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn invalid_args_return_usage_exit_code_2_and_json_envelope() {
        let err = parse_cli_args(&s(&["project", "new", "../escape"])).unwrap_err();
        assert_eq!(err.exit_code, CliExitCode::UsageOrValidation);
        let js = format_cli_result(&err, true);
        assert!(js.contains("\"ok\":false"));
        assert!(js.contains("\"code\":2"));
    }

    #[test]
    fn project_new_and_info_roundtrip() {
        let base = tmp_dir("proj");
        let inv_new = parse_cli_args(&s(&[
            "project",
            "new",
            "SpaceLab",
            "--template",
            "starter_demo",
            "--dir",
            base.to_str().unwrap(),
        ]))
        .unwrap();
        let res_new = execute_standalone_command(&inv_new);
        assert!(res_new.ok);

        let proj_dir = base.join("SpaceLab");
        let inv_info = parse_cli_args(&s(&["project", "info", proj_dir.to_str().unwrap()])).unwrap();
        let res_info = execute_standalone_command(&inv_info);
        assert!(res_info.ok);
        assert!(res_info.data_json.contains("\"name\":\"SpaceLab\""));
        assert!(res_info.data_json.contains("\"template\":\"starter_demo\""));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn scene_validate_rejects_nan_and_inspects_entities() {
        let base = tmp_dir("scene");
        let ok_file = base.join("ok.ron");
        fs::write(
            &ok_file,
            "(version: 1, entities: [(name: \"HeroCube\", kind: \"mesh\")])",
        )
        .unwrap();
        let res = execute_standalone_command(
            &parse_cli_args(&s(&["scene", "inspect", ok_file.to_str().unwrap()])).unwrap(),
        );
        assert!(res.ok);
        assert!(res.data_json.contains("\"HeroCube\""));

        let bad_file = base.join("bad.ron");
        fs::write(&bad_file, "(version: 1, entities: [(x: NaN)])").unwrap();
        let res_bad = execute_standalone_command(
            &parse_cli_args(&s(&["scene", "validate", bad_file.to_str().unwrap()])).unwrap(),
        );
        assert!(!res_bad.ok);
        assert_eq!(res_bad.exit_code, CliExitCode::UsageOrValidation);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn asset_check_validates_headers_and_catches_corrupt() {
        let base = tmp_dir("assets");
        let mut glb = b"glTF".to_vec();
        glb.extend_from_slice(&[0u8; 16]);
        fs::write(base.join("mesh.glb"), glb).unwrap();
        fs::write(base.join("sky.hdr"), b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n").unwrap();
        let ok = execute_standalone_command(
            &parse_cli_args(&s(&["asset", "check", base.to_str().unwrap()])).unwrap(),
        );
        assert!(ok.ok);
        assert!(ok.data_json.contains("\"glb\":1"));
        assert!(ok.data_json.contains("\"hdr\":1"));

        fs::write(base.join("broken.ktx2"), b"BADMAGIC").unwrap();
        let bad = execute_standalone_command(
            &parse_cli_args(&s(&["asset", "check", base.to_str().unwrap()])).unwrap(),
        );
        assert!(!bad.ok);
        assert_eq!(bad.exit_code, CliExitCode::UsageOrValidation);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn doctor_outputs_structured_json() {
        let base = tmp_dir("doc");
        let res = execute_standalone_command(
            &parse_cli_args(&s(&["--json", "doctor", "--dir", base.to_str().unwrap()])).unwrap(),
        );
        assert!(res.ok);
        let out = format_cli_result(&res, true);
        assert!(out.contains("\"command\":\"doctor\""));
        assert!(out.contains("\"engine_version\":\"0.7.0\""));
        let _ = fs::remove_dir_all(&base);
    }
}
