//! Zero-dependency MCP (2024-11-05) stdio JSON-RPC server core.

use std::io::{BufRead, Write};
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum JsonVal {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<JsonVal>),
    Obj(Vec<(String, JsonVal)>),
}

impl JsonVal {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            JsonVal::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JsonVal::Num(n) if n.is_finite() => Some(*n),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            JsonVal::Num(n) if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 && *n <= u64::MAX as f64 => {
                Some(*n as u64)
            }
            _ => None,
        }
    }

    #[allow(dead_code)]
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JsonVal::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_arr(&self) -> Option<&[JsonVal]> {
        match self {
            JsonVal::Arr(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&JsonVal> {
        match self {
            JsonVal::Obj(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn to_json_string(&self) -> String {
        match self {
            JsonVal::Null => "null".to_string(),
            JsonVal::Bool(b) => b.to_string(),
            JsonVal::Num(n) => {
                if !n.is_finite() {
                    "null".to_string()
                } else if *n == 0.0 {
                    "0".to_string()
                } else if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
                    format!("{n:.0}")
                } else {
                    format!("{n}")
                }
            }
            JsonVal::Str(s) => escape_json_string(s),
            JsonVal::Arr(items) => {
                let inner: Vec<String> = items.iter().map(JsonVal::to_json_string).collect();
                format!("[{}]", inner.join(","))
            }
            JsonVal::Obj(entries) => {
                let inner: Vec<String> = entries
                    .iter()
                    .map(|(k, v)| format!("{}:{}", escape_json_string(k), v.to_json_string()))
                    .collect();
                format!("{{{}}}", inner.join(","))
            }
        }
    }
}

fn escape_json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonVal, String> {
        if depth > 128 {
            return Err("JSON nesting depth exceeded".to_string());
        }
        self.skip_ws();
        let b = *self.bytes.get(self.pos).ok_or("unexpected end of JSON")?;
        match b {
            b'n' => self.parse_lit(b"null", JsonVal::Null),
            b't' => self.parse_lit(b"true", JsonVal::Bool(true)),
            b'f' => self.parse_lit(b"false", JsonVal::Bool(false)),
            b'"' => self.parse_string().map(JsonVal::Str),
            b'[' => {
                self.pos += 1;
                let mut arr = Vec::new();
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(JsonVal::Arr(arr));
                }
                loop {
                    arr.push(self.parse_value(depth + 1)?);
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(JsonVal::Arr(arr));
                        }
                        _ => return Err("expected ',' or ']' in array".to_string()),
                    }
                }
            }
            b'{' => {
                self.pos += 1;
                let mut obj = Vec::new();
                self.skip_ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(JsonVal::Obj(obj));
                }
                loop {
                    self.skip_ws();
                    if self.peek() != Some(b'"') {
                        return Err("expected string key in object".to_string());
                    }
                    let key = self.parse_string()?;
                    self.skip_ws();
                    if self.peek() != Some(b':') {
                        return Err("expected ':' after object key".to_string());
                    }
                    self.pos += 1;
                    let val = self.parse_value(depth + 1)?;
                    obj.push((key, val));
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(JsonVal::Obj(obj));
                        }
                        _ => return Err("expected ',' or '}' in object".to_string()),
                    }
                }
            }
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(format!("unexpected byte '{}' at {}", b as char, self.pos)),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn parse_lit(&mut self, lit: &[u8], val: JsonVal) -> Result<JsonVal, String> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(format!("invalid literal at {}", self.pos))
        }
    }

    fn parse_hex4(&mut self) -> Result<u32, String> {
        let slice = self.bytes.get(self.pos..self.pos + 4).ok_or("truncated \\u escape")?;
        let mut v = 0u32;
        for &b in slice {
            let d = (b as char).to_digit(16).ok_or("invalid hex digit in \\u escape")?;
            v = v * 16 + d;
        }
        self.pos += 4;
        Ok(v)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = *self.bytes.get(self.pos).ok_or("truncated escape")?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let first = self.parse_hex4()?;
                            let code = if (0xD800..=0xDBFF).contains(&first) {
                                if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                    return Err("missing low surrogate".to_string());
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err("invalid low surrogate".to_string());
                                }
                                0x10000 + ((first - 0xD800) << 10) + (low - 0xDC00)
                            } else {
                                first
                            };
                            out.push(char::from_u32(code).ok_or("invalid unicode escape")?);
                        }
                        _ => return Err("invalid string escape".to_string()),
                    }
                }
                c if c < 0x20 => return Err("unescaped control char in string".to_string()),
                c if c.is_ascii() => out.push(c as char),
                _ => {
                    let start = self.pos - 1;
                    let width = match b {
                        0xC2..=0xDF => 2,
                        0xE0..=0xEF => 3,
                        0xF0..=0xF4 => 4,
                        _ => return Err("invalid UTF-8 in string".to_string()),
                    };
                    let s = std::str::from_utf8(self.bytes.get(start..start + width).ok_or("truncated UTF-8")?)
                        .map_err(|_| "invalid UTF-8 sequence".to_string())?;
                    out.push_str(s);
                    self.pos = start + width;
                }
            }
        }
        Err("unterminated string".to_string())
    }

    fn parse_number(&mut self) -> Result<JsonVal, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err("invalid number integer part".to_string()),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            let frac_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == frac_start {
                return Err("missing digits after decimal point".to_string());
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == exp_start {
                return Err("missing exponent digits".to_string());
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|e| e.to_string())?;
        let n: f64 = text.parse().map_err(|e| format!("invalid number: {e}"))?;
        if !n.is_finite() {
            return Err("number out of range".to_string());
        }
        Ok(JsonVal::Num(n))
    }
}

pub fn parse_json(input: &str) -> Result<JsonVal, String> {
    let mut p = Parser { bytes: input.as_bytes(), pos: 0 };
    let val = p.parse_value(0)?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(format!("trailing characters at byte {}", p.pos));
    }
    Ok(val)
}

fn obj(pairs: Vec<(&str, JsonVal)>) -> JsonVal {
    JsonVal::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn strv(s: &str) -> JsonVal {
    JsonVal::Str(s.to_string())
}

fn req_obj(pairs: Vec<(&str, JsonVal)>, required: &[&str]) -> JsonVal {
    obj(vec![
        ("type", strv("object")),
        ("properties", obj(pairs)),
        ("required", JsonVal::Arr(required.iter().map(|s| strv(s)).collect())),
    ])
}

pub fn validate_jailed_path(
    project_root: &Path,
    rel: &str,
    allowed_prefix: Option<&str>,
) -> Result<PathBuf, String> {
    if rel.is_empty() || rel.trim().is_empty() {
        return Err("path must not be empty".to_string());
    }
    if rel.contains('\0') {
        return Err("path must not contain NUL".to_string());
    }
    let normalized = rel.replace('\\', "/");
    if normalized.starts_with('/') || normalized.contains(':') {
        return Err(format!("path must be relative without drive prefix: {rel}"));
    }
    if Path::new(rel).is_absolute()
        || rel.split(['/', '\\']).any(|seg| seg == "..")
        || Path::new(rel).components().any(|c| matches!(c, Component::ParentDir | Component::Prefix(_)))
    {
        return Err(format!("path traversal rejected: {rel}"));
    }
    if let Some(prefix) = allowed_prefix {
        if !normalized.starts_with(&prefix.replace('\\', "/")) {
            return Err(format!("path must start with '{prefix}': {rel}"));
        }
    }

    let root_canon = project_root
        .canonicalize()
        .map_err(|e| format!("cannot canonicalize project_root {}: {e}", project_root.display()))?;
    let candidate = project_root.join(rel);
    if candidate.exists() {
        let canon = candidate.canonicalize().map_err(|e| format!("cannot canonicalize target: {e}"))?;
        if !canon.starts_with(&root_canon) {
            return Err("canonicalized target escapes project root".to_string());
        }
        return Ok(canon);
    }

    let mut ancestor = candidate.parent();
    while let Some(dir) = ancestor {
        if dir.exists() {
            let canon = dir.canonicalize().map_err(|e| format!("cannot canonicalize parent: {e}"))?;
            if !canon.starts_with(&root_canon) {
                return Err("target parent escapes project root".to_string());
            }
            break;
        }
        ancestor = dir.parent();
    }
    Ok(candidate)
}

pub fn validate_finite_vec3(v: [f64; 3], field: &str, max_abs: f64) -> Result<[f32; 3], String> {
    for c in v {
        if !c.is_finite() || c.abs() > max_abs {
            return Err(format!("{field} components must be finite and within ±{max_abs}"));
        }
    }
    Ok([v[0] as f32, v[1] as f32, v[2] as f32])
}

pub fn validate_scale_vec3(v: [f64; 3]) -> Result<[f32; 3], String> {
    for c in v {
        if !c.is_finite() || c <= 0.001 || c > 1000.0 {
            return Err("scale components must be finite and in (0.001, 1000.0]".to_string());
        }
    }
    Ok([v[0] as f32, v[1] as f32, v[2] as f32])
}

pub fn validate_unit_rgb(v: [f64; 3], field: &str) -> Result<[f32; 3], String> {
    for c in v {
        if !c.is_finite() || !(0.0..=1.0).contains(&c) {
            return Err(format!("{field} components must be in [0.0, 1.0]"));
        }
    }
    Ok([v[0] as f32, v[1] as f32, v[2] as f32])
}

pub trait McpEngineBackend {
    fn list_entities(&mut self, limit: usize, name_filter: Option<&str>) -> Result<JsonVal, String>;
    fn inspect_entity(&mut self, entity_bits: u64) -> Result<JsonVal, String>;
    fn spawn_entity(&mut self, name: &str, kind: &str, pos: [f32; 3]) -> Result<JsonVal, String>;
    fn set_transform(
        &mut self,
        entity_bits: u64,
        pos: Option<[f32; 3]>,
        rot_deg: Option<[f32; 3]>,
        scale: Option<[f32; 3]>,
    ) -> Result<JsonVal, String>;
    fn set_material(
        &mut self,
        entity_bits: u64,
        base_color: Option<[f32; 3]>,
        metallic: Option<f32>,
        roughness: Option<f32>,
    ) -> Result<JsonVal, String>;
    fn set_post_process(&mut self, exposure: f32, bloom: f32, vignette: f32, fog: f32) -> Result<JsonVal, String>;
    fn scene_save_load(&mut self, action: &str, rel_path: &str) -> Result<JsonVal, String>;
    fn get_profiler_stats(&mut self) -> Result<JsonVal, String>;
    fn viewport_capture(&mut self, rel_path: &str) -> Result<JsonVal, String>;
    fn list_plugins(&mut self) -> Result<JsonVal, String>;
}

pub struct McpServerConfig {
    pub project_root: PathBuf,
    pub server_name: String,
    pub server_version: String,
}

fn vec3_schema() -> JsonVal {
    obj(vec![
        ("type", strv("array")),
        ("items", obj(vec![("type", strv("number"))])),
        ("minItems", JsonVal::Num(3.0)),
        ("maxItems", JsonVal::Num(3.0)),
    ])
}

fn unit_schema() -> JsonVal {
    obj(vec![
        ("type", strv("number")),
        ("minimum", JsonVal::Num(0.0)),
        ("maximum", JsonVal::Num(1.0)),
    ])
}

fn entity_prop() -> JsonVal {
    obj(vec![("type", strv("integer")), ("minimum", JsonVal::Num(0.0))])
}

pub fn mcp_tools_catalog_json() -> JsonVal {
    let tool = |name: &str, desc: &str, schema: JsonVal| {
        obj(vec![("name", strv(name)), ("description", strv(desc)), ("inputSchema", schema)])
    };
    JsonVal::Arr(vec![
        tool(
            "scene_list_entities",
            "List scene entities with optional limit and name substring filter.",
            req_obj(
                vec![
                    ("limit", obj(vec![("type", strv("integer")), ("minimum", JsonVal::Num(1.0)), ("maximum", JsonVal::Num(200.0))])),
                    ("name_filter", obj(vec![("type", strv("string"))])),
                ],
                &[],
            ),
        ),
        tool(
            "scene_inspect_entity",
            "Inspect a single entity by its 64-bit handle.",
            req_obj(vec![("entity_bits", entity_prop())], &["entity_bits"]),
        ),
        tool(
            "scene_spawn_entity",
            "Spawn an entity (cube, sphere, point_light, camera, empty) at a position.",
            req_obj(
                vec![
                    ("name", obj(vec![("type", strv("string"))])),
                    ("kind", obj(vec![("type", strv("string"))])),
                    ("pos", vec3_schema()),
                ],
                &["name"],
            ),
        ),
        tool(
            "scene_set_transform",
            "Update entity position, Euler rotation (degrees), and/or scale.",
            req_obj(
                vec![
                    ("entity_bits", entity_prop()),
                    ("pos", vec3_schema()),
                    ("rot_deg", vec3_schema()),
                    ("scale", vec3_schema()),
                ],
                &["entity_bits"],
            ),
        ),
        tool(
            "scene_set_material",
            "Set PBR base_color RGB [0,1], metallic, and roughness.",
            req_obj(
                vec![
                    ("entity_bits", entity_prop()),
                    ("base_color", vec3_schema()),
                    ("metallic", unit_schema()),
                    ("roughness", unit_schema()),
                ],
                &["entity_bits"],
            ),
        ),
        tool(
            "scene_set_post_process",
            "Set post-processing exposure, bloom, vignette, and fog.",
            req_obj(
                vec![
                    ("exposure", obj(vec![("type", strv("number"))])),
                    ("bloom", unit_schema()),
                    ("vignette", unit_schema()),
                    ("fog", unit_schema()),
                ],
                &[],
            ),
        ),
        tool(
            "scene_save_load",
            "Save or load a scene file under scenes/ relative to project root.",
            req_obj(
                vec![
                    ("action", obj(vec![("type", strv("string")), ("enum", JsonVal::Arr(vec![strv("save"), strv("load")]))])),
                    ("rel_path", obj(vec![("type", strv("string"))])),
                ],
                &["action", "rel_path"],
            ),
        ),
        tool(
            "engine_get_profiler_stats",
            "Read frame time, FPS, draw call and memory profiler counters.",
            req_obj(vec![], &[]),
        ),
        tool(
            "viewport_capture",
            "Capture the live DX12 viewport on demand to a PNG file under captures/ relative to project root.",
            req_obj(
                vec![("rel_path", obj(vec![("type", strv("string"))]))],
                &["rel_path"],
            ),
        ),
        tool(
            "engine_list_plugins",
            "Discover UE-style *.plugin.ron manifests and return plugin metadata + topological load order.",
            req_obj(vec![], &[]),
        ),
    ])
}

fn get_vec3(args: &JsonVal, key: &str) -> Result<Option<[f64; 3]>, String> {
    match args.get(key) {
        None | Some(JsonVal::Null) => Ok(None),
        Some(v) => {
            let arr = v.as_arr().ok_or_else(|| format!("{key} must be a 3-element array"))?;
            if arr.len() != 3 {
                return Err(format!("{key} must have exactly 3 components"));
            }
            let mut out = [0.0; 3];
            for (i, item) in arr.iter().enumerate() {
                out[i] = item.as_f64().ok_or_else(|| format!("{key}[{i}] must be a finite number"))?;
            }
            Ok(Some(out))
        }
    }
}

fn get_u64(args: &JsonVal, key: &str) -> Result<u64, String> {
    args.get(key)
        .and_then(JsonVal::as_u64)
        .ok_or_else(|| format!("{key} must be a non-negative integer"))
}

fn get_unit_opt(args: &JsonVal, key: &str) -> Result<Option<f32>, String> {
    match args.get(key) {
        None | Some(JsonVal::Null) => Ok(None),
        Some(v) => {
            let n = v.as_f64().ok_or_else(|| format!("{key} must be a number"))?;
            if !(0.0..=1.0).contains(&n) {
                return Err(format!("{key} must be in [0.0, 1.0]"));
            }
            Ok(Some(n as f32))
        }
    }
}

fn mcp_text_result(payload: &JsonVal, is_error: bool) -> JsonVal {
    obj(vec![
        (
            "content",
            JsonVal::Arr(vec![obj(vec![("type", strv("text")), ("text", strv(&payload.to_json_string()))])]),
        ),
        ("isError", JsonVal::Bool(is_error)),
    ])
}

fn execute_tool<B: McpEngineBackend>(
    name: &str,
    args: &JsonVal,
    cfg: &McpServerConfig,
    backend: &mut B,
) -> Result<JsonVal, String> {
    match name {
        "scene_list_entities" => {
            let limit = args
                .get("limit")
                .and_then(JsonVal::as_u64)
                .unwrap_or(50)
                .clamp(1, 200) as usize;
            let filter = args.get("name_filter").and_then(JsonVal::as_str);
            backend.list_entities(limit, filter)
        }
        "scene_inspect_entity" => backend.inspect_entity(get_u64(args, "entity_bits")?),
        "scene_spawn_entity" => {
            let ent_name = args.get("name").and_then(JsonVal::as_str).ok_or("name is required")?;
            if ent_name.trim().is_empty() {
                return Err("name must not be empty".to_string());
            }
            let kind = args.get("kind").and_then(JsonVal::as_str).unwrap_or("cube");
            let pos = validate_finite_vec3(get_vec3(args, "pos")?.unwrap_or([0.0; 3]), "pos", 1_000_000.0)?;
            backend.spawn_entity(ent_name, kind, pos)
        }
        "scene_set_transform" => {
            let bits = get_u64(args, "entity_bits")?;
            let pos = get_vec3(args, "pos")?
                .map(|v| validate_finite_vec3(v, "pos", 1_000_000.0))
                .transpose()?;
            let rot = get_vec3(args, "rot_deg")?
                .map(|v| validate_finite_vec3(v, "rot_deg", 1_000_000.0))
                .transpose()?;
            let scale = get_vec3(args, "scale")?.map(validate_scale_vec3).transpose()?;
            backend.set_transform(bits, pos, rot, scale)
        }
        "scene_set_material" => {
            let bits = get_u64(args, "entity_bits")?;
            let color = get_vec3(args, "base_color")?
                .map(|v| validate_unit_rgb(v, "base_color"))
                .transpose()?;
            backend.set_material(bits, color, get_unit_opt(args, "metallic")?, get_unit_opt(args, "roughness")?)
        }
        "scene_set_post_process" => {
            let exposure = args.get("exposure").and_then(JsonVal::as_f64).unwrap_or(0.0);
            if !exposure.is_finite() || exposure.abs() > 20.0 {
                return Err("exposure must be finite within [-20, 20]".to_string());
            }
            let bloom = get_unit_opt(args, "bloom")?.unwrap_or(0.0);
            let vignette = get_unit_opt(args, "vignette")?.unwrap_or(0.0);
            let fog = get_unit_opt(args, "fog")?.unwrap_or(0.0);
            backend.set_post_process(exposure as f32, bloom, vignette, fog)
        }
        "scene_save_load" => {
            let action = args.get("action").and_then(JsonVal::as_str).ok_or("action is required")?;
            if action != "save" && action != "load" {
                return Err(format!("action must be 'save' or 'load', got '{action}'"));
            }
            let rel = args.get("rel_path").and_then(JsonVal::as_str).ok_or("rel_path is required")?;
            let jailed = validate_jailed_path(&cfg.project_root, rel, Some("scenes/"))?;
            let clean_rel = jailed
                .strip_prefix(&cfg.project_root)
                .unwrap_or(&jailed)
                .to_string_lossy()
                .replace('\\', "/");
            backend.scene_save_load(action, &clean_rel)
        }
        "engine_get_profiler_stats" => backend.get_profiler_stats(),
        "viewport_capture" => {
            let rel = args.get("rel_path").and_then(JsonVal::as_str).ok_or("rel_path is required")?;
            if !rel.to_ascii_lowercase().ends_with(".png") {
                return Err("viewport_capture rel_path must end with .png".to_string());
            }
            let jailed = validate_jailed_path(&cfg.project_root, rel, Some("captures/"))?;
            let clean_rel = jailed
                .strip_prefix(&cfg.project_root)
                .unwrap_or(&jailed)
                .to_string_lossy()
                .replace('\\', "/");
            backend.viewport_capture(&clean_rel)
        }
        "engine_list_plugins" => backend.list_plugins(),
        other => return Err(format!("unknown tool '{other}'")),
    }
}

fn rpc_response(id: JsonVal, result: JsonVal) -> String {
    obj(vec![("jsonrpc", strv("2.0")), ("id", id), ("result", result)]).to_json_string()
}

fn rpc_error(id: JsonVal, code: i64, message: &str) -> String {
    obj(vec![
        ("jsonrpc", strv("2.0")),
        ("id", id),
        ("error", obj(vec![("code", JsonVal::Num(code as f64)), ("message", strv(message))])),
    ])
    .to_json_string()
}

pub fn handle_jsonrpc_line<B: McpEngineBackend>(
    line: &str,
    cfg: &McpServerConfig,
    backend: &mut B,
) -> Option<String> {
    if line.trim().is_empty() {
        return None;
    }
    let req = match parse_json(line) {
        Ok(v) => v,
        Err(e) => return Some(rpc_error(JsonVal::Null, -32700, &format!("Parse error: {e}"))),
    };
    if !matches!(req, JsonVal::Obj(_)) {
        return Some(rpc_error(JsonVal::Null, -32600, "Invalid Request: expected JSON object"));
    }
    let id = req.get("id").cloned().unwrap_or(JsonVal::Null);
    let method = match req.get("method").and_then(JsonVal::as_str) {
        Some(m) => m,
        None => return Some(rpc_error(id, -32600, "Invalid Request: missing method")),
    };
    if method.starts_with("notifications/") {
        return None;
    }
    let params = req.get("params");
    match method {
        "initialize" => Some(rpc_response(
            id,
            obj(vec![
                ("protocolVersion", strv("2024-11-05")),
                ("capabilities", obj(vec![("tools", obj(vec![]))])),
                (
                    "serverInfo",
                    obj(vec![
                        ("name", strv(&cfg.server_name)),
                        ("version", strv(&cfg.server_version)),
                    ]),
                ),
            ]),
        )),
        "ping" => Some(rpc_response(id, obj(vec![]))),
        "tools/list" => Some(rpc_response(id, obj(vec![("tools", mcp_tools_catalog_json())]))),
        "tools/call" => {
            let empty = obj(vec![]);
            let p = params.unwrap_or(&empty);
            let name = match p.get("name").and_then(JsonVal::as_str) {
                Some(n) => n,
                None => return Some(rpc_response(id, mcp_text_result(&strv("missing params.name"), true))),
            };
            let empty_args = obj(vec![]);
            let args = p.get("arguments").unwrap_or(&empty_args);
            let result = execute_tool(name, args, cfg, backend);
            Some(match result {
                Ok(val) => rpc_response(id, mcp_text_result(&val, false)),
                Err(e) => rpc_response(id, mcp_text_result(&strv(&e), true)),
            })
        }
        other => Some(rpc_error(id, -32601, &format!("Method not found: {other}"))),
    }
}

pub fn run_stdio_loop<R: BufRead, W: Write, B: McpEngineBackend>(
    reader: R,
    writer: &mut W,
    cfg: &McpServerConfig,
    backend: &mut B,
) -> Result<usize, String> {
    let mut handled = 0usize;
    for line_res in reader.lines() {
        let line = line_res.map_err(|e| format!("stdin read error: {e}"))?;
        if line.trim().is_empty() {
            continue;
        }
        if let Some(resp) = handle_jsonrpc_line(&line, cfg, backend) {
            writer
                .write_all(resp.as_bytes())
                .and_then(|_| writer.write_all(b"\n"))
                .and_then(|_| writer.flush())
                .map_err(|e| format!("stdout write/flush error: {e}"))?;
            handled += 1;
        }
    }
    Ok(handled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Cursor;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct MockBackend {
        spawned: Vec<(String, String, [f32; 3])>,
        transforms: usize,
        saves: Vec<(String, String)>,
    }

    impl MockBackend {
        fn new() -> Self {
            Self { spawned: Vec::new(), transforms: 0, saves: Vec::new() }
        }
    }

    impl McpEngineBackend for MockBackend {
        fn list_entities(&mut self, limit: usize, name_filter: Option<&str>) -> Result<JsonVal, String> {
            Ok(obj(vec![
                ("limit", JsonVal::Num(limit as f64)),
                ("filter", name_filter.map(strv).unwrap_or(JsonVal::Null)),
            ]))
        }
        fn inspect_entity(&mut self, entity_bits: u64) -> Result<JsonVal, String> {
            Ok(obj(vec![("entity_bits", JsonVal::Num(entity_bits as f64))]))
        }
        fn spawn_entity(&mut self, name: &str, kind: &str, pos: [f32; 3]) -> Result<JsonVal, String> {
            self.spawned.push((name.to_string(), kind.to_string(), pos));
            Ok(obj(vec![("entity_bits", JsonVal::Num(42.0))]))
        }
        fn set_transform(
            &mut self,
            _entity_bits: u64,
            _pos: Option<[f32; 3]>,
            _rot_deg: Option<[f32; 3]>,
            scale: Option<[f32; 3]>,
        ) -> Result<JsonVal, String> {
            self.transforms += 1;
            Ok(obj(vec![("scale_x", JsonVal::Num(scale.unwrap_or([1.0; 3])[0] as f64))]))
        }
        fn set_material(
            &mut self,
            _entity_bits: u64,
            base_color: Option<[f32; 3]>,
            _metallic: Option<f32>,
            _roughness: Option<f32>,
        ) -> Result<JsonVal, String> {
            Ok(obj(vec![("r", JsonVal::Num(base_color.unwrap_or([0.0; 3])[0] as f64))]))
        }
        fn set_post_process(&mut self, exposure: f32, bloom: f32, vignette: f32, fog: f32) -> Result<JsonVal, String> {
            Ok(obj(vec![("sum", JsonVal::Num((exposure + bloom + vignette + fog) as f64))]))
        }
        fn scene_save_load(&mut self, action: &str, rel_path: &str) -> Result<JsonVal, String> {
            self.saves.push((action.to_string(), rel_path.to_string()));
            Ok(obj(vec![("ok", JsonVal::Bool(true))]))
        }
        fn get_profiler_stats(&mut self) -> Result<JsonVal, String> {
            Ok(obj(vec![("fps", JsonVal::Num(60.0))]))
        }
        fn viewport_capture(&mut self, rel_path: &str) -> Result<JsonVal, String> {
            Ok(obj(vec![
                ("captured", JsonVal::Bool(true)),
                ("rel_path", strv(rel_path)),
            ]))
        }
        fn list_plugins(&mut self) -> Result<JsonVal, String> {
            Ok(obj(vec![("count", JsonVal::Num(5.0))]))
        }
    }

    fn temp_root() -> PathBuf {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("mcp_core_test_{}_{}", std::process::id(), nanos));
        fs::create_dir_all(dir.join("scenes")).unwrap();
        dir
    }

    fn cfg_for(root: &Path) -> McpServerConfig {
        McpServerConfig {
            project_root: root.to_path_buf(),
            server_name: "cast-engine".to_string(),
            server_version: "0.9.0".to_string(),
        }
    }

    fn response_value(line: &str, backend: &mut MockBackend, cfg: &McpServerConfig) -> JsonVal {
        let out = handle_jsonrpc_line(line, cfg, backend).expect("expected JSON-RPC response");
        parse_json(&out).unwrap()
    }

    #[test]
    fn json_parser_roundtrips_nested_objects_escapes_and_numbers() {
        let src = r#"{"name":"a\"b\\c\nd\te\r","arr":[true,false,null,-12.5e2,0.25],"u":"\u0041\u4f60","neg":-0.5}"#;
        let v = parse_json(src).unwrap();
        assert_eq!(v.get("name").unwrap().as_str(), Some("a\"b\\c\nd\te\r"));
        assert_eq!(v.get("u").unwrap().as_str(), Some("A你"));
        assert_eq!(v.get("neg").unwrap().as_f64(), Some(-0.5));
        let arr = v.get("arr").unwrap().as_arr().unwrap();
        assert_eq!(arr.len(), 5);
        assert_eq!(arr[3].as_f64(), Some(-1250.0));
        assert_eq!(arr[4].as_bool(), None);
        assert_eq!(arr[0].as_bool(), Some(true));
        assert_eq!(arr[2], JsonVal::Null);
        let encoded = v.to_json_string();
        assert_eq!(parse_json(&encoded).unwrap(), v);
        assert!(parse_json("{\"a\":1,}").is_err());
    }

    #[test]
    fn initialize_and_tools_list_return_all_8_tools() {
        let root = temp_root();
        let cfg = cfg_for(&root);
        let mut backend = MockBackend::new();
        let init = response_value(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
            &mut backend,
            &cfg,
        );
        assert_eq!(init.get("result").unwrap().get("protocolVersion").unwrap().as_str(), Some("2024-11-05"));
        assert!(handle_jsonrpc_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#, &cfg, &mut backend).is_none());

        let list = response_value(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#, &mut backend, &cfg);
        let tools = list.get("result").unwrap().get("tools").unwrap().as_arr().unwrap();
        assert_eq!(tools.len(), 10);
        assert_eq!(tools[0].get("name").unwrap().as_str(), Some("scene_list_entities"));
        assert_eq!(tools[7].get("name").unwrap().as_str(), Some("engine_get_profiler_stats"));
        assert_eq!(tools[8].get("name").unwrap().as_str(), Some("viewport_capture"));
        assert_eq!(tools[9].get("name").unwrap().as_str(), Some("engine_list_plugins"));

        let unknown = response_value(r#"{"jsonrpc":"2.0","id":3,"method":"bogus"}"#, &mut backend, &cfg);
        assert_eq!(unknown.get("error").unwrap().get("code").unwrap().as_f64(), Some(-32601.0));
        let bad = handle_jsonrpc_line("{not json", &cfg, &mut backend).unwrap();
        assert_eq!(parse_json(&bad).unwrap().get("error").unwrap().get("code").unwrap().as_f64(), Some(-32700.0));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn tools_call_spawns_and_mutates_via_mock_backend() {
        let root = temp_root();
        let cfg = cfg_for(&root);
        let mut backend = MockBackend::new();
        let spawn = response_value(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"scene_spawn_entity","arguments":{"name":"Box1","kind":"cube","pos":[1,2,3]}}}"#,
            &mut backend,
            &cfg,
        );
        let res = spawn.get("result").unwrap();
        assert_eq!(res.get("isError").unwrap().as_bool(), Some(false));
        let text = res.get("content").unwrap().as_arr().unwrap()[0].get("text").unwrap().as_str().unwrap();
        assert_eq!(parse_json(text).unwrap().get("entity_bits").unwrap().as_u64(), Some(42));
        assert_eq!(backend.spawned.len(), 1);

        let mut_resp = response_value(
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"scene_set_transform","arguments":{"entity_bits":42,"scale":[2,2,2]}}}"#,
            &mut backend,
            &cfg,
        );
        assert_eq!(mut_resp.get("result").unwrap().get("isError").unwrap().as_bool(), Some(false));
        assert_eq!(backend.transforms, 1);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn tools_call_rejects_path_traversal_and_out_of_range_scale_with_is_error() {
        let root = temp_root();
        let cfg = cfg_for(&root);
        let mut backend = MockBackend::new();
        for rel in ["../secret.json", "scenes/../../x.json", "C:/tmp/x.json", "other/x.json", "/abs.json"] {
            assert!(validate_jailed_path(&root, rel, Some("scenes/")).is_err(), "should reject {rel}");
            let line = format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"scene_save_load","arguments":{{"action":"load","rel_path":"{rel}"}}}}}}"#
            );
            let resp = response_value(&line, &mut backend, &cfg);
            assert_eq!(resp.get("result").unwrap().get("isError").unwrap().as_bool(), Some(true), "{rel}");
        }
        assert!(validate_jailed_path(&root, "scenes/level01.json", Some("scenes/")).is_ok());

        let bad_cap = response_value(
            r#"{"jsonrpc":"2.0","id":9,"method":"tools/call","params":{"name":"viewport_capture","arguments":{"rel_path":"../evil.png"}}}"#,
            &mut backend,
            &cfg,
        );
        assert_eq!(bad_cap.get("result").unwrap().get("isError").unwrap().as_bool(), Some(true));
        let ok_cap = response_value(
            r#"{"jsonrpc":"2.0","id":10,"method":"tools/call","params":{"name":"viewport_capture","arguments":{"rel_path":"captures/shot.png"}}}"#,
            &mut backend,
            &cfg,
        );
        assert_eq!(ok_cap.get("result").unwrap().get("isError").unwrap().as_bool(), Some(false));

        for scale in [[0.0, 1.0, 1.0], [0.001, 1.0, 1.0], [1001.0, 1.0, 1.0]] {
            let line = format!(
                r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"scene_set_transform","arguments":{{"entity_bits":1,"scale":[{},{},{}]}}}}}}"#,
                scale[0], scale[1], scale[2]
            );
            let resp = response_value(&line, &mut backend, &cfg);
            assert_eq!(resp.get("result").unwrap().get("isError").unwrap().as_bool(), Some(true));
        }
        assert_eq!(backend.transforms, 0);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn stdio_loop_handles_notifications_and_batch_requests() {
        let root = temp_root();
        let cfg = cfg_for(&root);
        let mut backend = MockBackend::new();
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"engine_noop_test\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"engine_get_profiler_stats\"}}\n"
        );
        let mut out = Vec::new();
        let count = run_stdio_loop(Cursor::new(input.as_bytes()), &mut out, &cfg, &mut backend).unwrap();
        assert_eq!(count, 4);
        let lines: Vec<&str> = std::str::from_utf8(&out).unwrap().lines().collect();
        assert_eq!(lines.len(), 4);
        assert_eq!(parse_json(lines[1]).unwrap().get("result"), Some(&obj(vec![])));
        assert_eq!(parse_json(lines[2]).unwrap().get("error").unwrap().get("code").unwrap().as_f64(), Some(-32601.0));
        let _ = fs::remove_dir_all(&root);
    }
}
