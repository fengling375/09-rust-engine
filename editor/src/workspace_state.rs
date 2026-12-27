#![allow(dead_code)]
//! Phase 8B: multi-selection, marquee frustum selection, multi-entity pivot transforms,
//! keybindings, and persistent editor layout config. Pure `std` only.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const LAYOUT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMode {
    Replace,
    Add,
    Toggle,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SelectionSet {
    pub primary: Option<u64>,
    pub secondary: BTreeSet<u64>,
}

impl SelectionSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn apply(&mut self, entity: u64, mode: SelectionMode) -> Option<u64> {
        match mode {
            SelectionMode::Replace => {
                self.clear();
                self.primary = Some(entity);
            }
            SelectionMode::Add => {
                if self.primary.is_none() {
                    self.primary = Some(entity);
                } else if self.primary != Some(entity) {
                    self.secondary.insert(entity);
                }
            }
            SelectionMode::Toggle => {
                if self.primary == Some(entity) {
                    self.primary = self.secondary.pop_first();
                } else if !self.secondary.remove(&entity) {
                    if let Some(old_primary) = self.primary.replace(entity) {
                        self.secondary.insert(old_primary);
                    }
                    self.secondary.remove(&entity);
                }
            }
        }
        self.debug_assert_invariants();
        self.primary
    }

    pub fn clear(&mut self) {
        self.primary = None;
        self.secondary.clear();
    }

    pub fn contains(&self, entity: u64) -> bool {
        self.primary == Some(entity) || self.secondary.contains(&entity)
    }

    pub fn len(&self) -> usize {
        usize::from(self.primary.is_some()) + self.secondary.len()
    }

    pub fn is_empty(&self) -> bool {
        self.primary.is_none()
    }

    pub fn iter(&self) -> impl Iterator<Item = u64> + '_ {
        self.primary.into_iter().chain(self.secondary.iter().copied())
    }

    pub fn extend_from_marquee<I: IntoIterator<Item = u64>>(&mut self, hits: I, mode: SelectionMode) {
        if mode == SelectionMode::Replace {
            self.clear();
        }
        for entity in hits {
            if !self.contains(entity) {
                self.apply(entity, SelectionMode::Add);
            }
        }
        self.debug_assert_invariants();
    }

    pub fn select_all<I: IntoIterator<Item = u64>>(&mut self, entities: I) {
        self.clear();
        for entity in entities {
            self.apply(entity, SelectionMode::Add);
        }
        self.debug_assert_invariants();
    }

    pub fn sync_from_host_primary(&mut self, host_selected: Option<u64>) {
        match host_selected {
            Some(b) if b != 0 => {
                if self.primary != Some(b) {
                    if self.secondary.remove(&b) {
                        if let Some(old) = self.primary.replace(b) {
                            self.secondary.insert(old);
                        }
                    } else {
                        self.apply(b, SelectionMode::Replace);
                    }
                }
            }
            _ => self.clear(),
        }
        self.debug_assert_invariants();
    }

    fn debug_assert_invariants(&self) {
        if self.primary.is_none() {
            debug_assert!(self.secondary.is_empty());
        }
        if let Some(p) = self.primary {
            debug_assert!(!self.secondary.contains(&p));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarqueeRectUv {
    pub min_x: f32,
    pub min_y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarqueeSelectRule {
    Enclose,
    Intersect,
}

impl MarqueeRectUv {
    pub fn from_corners(x0: f32, y0: f32, x1: f32, y1: f32) -> Option<Self> {
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            return None;
        }
        Some(Self {
            min_x: x0.min(x1).clamp(0.0, 1.0),
            min_y: y0.min(y1).clamp(0.0, 1.0),
            max_x: x0.max(x1).clamp(0.0, 1.0),
            max_y: y0.max(y1).clamp(0.0, 1.0),
        })
    }

    pub fn area(&self) -> f32 {
        (self.max_x - self.min_x).max(0.0) * (self.max_y - self.min_y).max(0.0)
    }

    pub fn is_click_drag(&self, viewport_w: f32, viewport_h: f32) -> bool {
        if !viewport_w.is_finite() || !viewport_h.is_finite() {
            return true;
        }
        let w = (self.max_x - self.min_x).abs() * viewport_w.max(0.0);
        let h = (self.max_y - self.min_y).abs() * viewport_h.max(0.0);
        w.hypot(h) < 4.0
    }

    pub fn contains_point(&self, u: f32, v: f32) -> bool {
        u >= self.min_x && u <= self.max_x && v >= self.min_y && v <= self.max_y
    }

    pub fn marquee_hits_projected_box(
        &self,
        projected_corners: &[Option<[f32; 2]>],
        center_uv: Option<[f32; 2]>,
        rule: MarqueeSelectRule,
    ) -> bool {
        match rule {
            MarqueeSelectRule::Enclose => {
                !projected_corners.is_empty()
                    && projected_corners.iter().all(|c| {
                        c.is_some_and(|p| p[0].is_finite() && p[1].is_finite() && self.contains_point(p[0], p[1]))
                    })
            }
            MarqueeSelectRule::Intersect => {
                projected_corners.iter().any(|c| {
                    c.is_some_and(|p| p[0].is_finite() && p[1].is_finite() && self.contains_point(p[0], p[1]))
                }) || center_uv.is_some_and(|c| c[0].is_finite() && c[1].is_finite() && self.contains_point(c[0], c[1]))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformPivot {
    BoundingCenter,
    PrimaryEntity,
}

impl TransformPivot {
    pub fn toggle(self) -> Self {
        match self {
            Self::BoundingCenter => Self::PrimaryEntity,
            Self::PrimaryEntity => Self::BoundingCenter,
        }
    }
}

pub fn compute_pivot(pivot: TransformPivot, primary_pos: [f32; 3], all_positions: &[[f32; 3]]) -> [f32; 3] {
    match pivot {
        TransformPivot::PrimaryEntity => primary_pos,
        TransformPivot::BoundingCenter => {
            let mut valid = all_positions.iter().filter(|p| p.iter().all(|v| v.is_finite()));
            let Some(first) = valid.next() else {
                return primary_pos;
            };
            let mut min = *first;
            let mut max = *first;
            for p in valid {
                for i in 0..3 {
                    min[i] = min[i].min(p[i]);
                    max[i] = max[i].max(p[i]);
                }
            }
            [
                (min[0] + max[0]) * 0.5,
                (min[1] + max[1]) * 0.5,
                (min[2] + max[2]) * 0.5,
            ]
        }
    }
}

fn finite3(v: &[f32; 3]) -> bool {
    v.iter().all(|c| c.is_finite())
}

pub fn apply_pivot_translation(
    positions: &[(u64, [f32; 3])],
    delta: [f32; 3],
) -> Option<Vec<(u64, [f32; 3])>> {
    if !finite3(&delta) {
        return None;
    }
    positions
        .iter()
        .map(|(id, p)| {
            if !finite3(p) {
                return None;
            }
            let out = [p[0] + delta[0], p[1] + delta[1], p[2] + delta[2]];
            finite3(&out).then_some((*id, out))
        })
        .collect()
}

pub fn apply_pivot_rotation_deg(
    entries: &[(u64, [f32; 3], [f32; 3])],
    pivot: [f32; 3],
    axis_idx: usize,
    delta_deg: f32,
) -> Option<Vec<(u64, [f32; 3], [f32; 3])>> {
    if axis_idx >= 3 || !delta_deg.is_finite() || !finite3(&pivot) {
        return None;
    }
    let rad = delta_deg.to_radians();
    let (s, c) = rad.sin_cos();
    entries
        .iter()
        .map(|(id, pos, rot)| {
            if !finite3(pos) || !finite3(rot) {
                return None;
            }
            let ox = pos[0] - pivot[0];
            let oy = pos[1] - pivot[1];
            let oz = pos[2] - pivot[2];
            let new_offset = match axis_idx {
                0 => [ox, oy * c - oz * s, oy * s + oz * c],
                1 => [ox * c + oz * s, oy, -ox * s + oz * c],
                _ => [ox * c - oy * s, ox * s + oy * c, oz],
            };
            let new_pos = [
                pivot[0] + new_offset[0],
                pivot[1] + new_offset[1],
                pivot[2] + new_offset[2],
            ];
            let mut new_rot = *rot;
            new_rot[axis_idx] += delta_deg;
            if !finite3(&new_pos) || !finite3(&new_rot) {
                return None;
            }
            Some((*id, new_pos, new_rot))
        })
        .collect()
}

pub fn apply_pivot_scale(
    entries: &[(u64, [f32; 3], [f32; 3])],
    pivot: [f32; 3],
    factor: [f32; 3],
) -> Option<Vec<(u64, [f32; 3], [f32; 3])>> {
    if !finite3(&pivot) || !finite3(&factor) || factor.iter().any(|f| *f <= 0.001 || *f > 1000.0) {
        return None;
    }
    entries
        .iter()
        .map(|(id, pos, scale)| {
            if !finite3(pos) || !finite3(scale) {
                return None;
            }
            let new_pos = [
                pivot[0] + (pos[0] - pivot[0]) * factor[0],
                pivot[1] + (pos[1] - pivot[1]) * factor[1],
                pivot[2] + (pos[2] - pivot[2]) * factor[2],
            ];
            let new_scale = [
                (scale[0] * factor[0]).clamp(0.05, 100.0),
                (scale[1] * factor[1]).clamp(0.05, 100.0),
                (scale[2] * factor[2]).clamp(0.05, 100.0),
            ];
            if !finite3(&new_pos) || !finite3(&new_scale) {
                return None;
            }
            Some((*id, new_pos, new_scale))
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyBindingMap {
    pub bindings: BTreeMap<String, String>,
}

impl KeyBindingMap {
    pub fn with_defaults() -> Self {
        let mut map = Self::default();
        for (action, chord) in [
            ("editor.undo", "Ctrl+Z"),
            ("editor.redo", "Ctrl+Y"),
            ("editor.save_scene", "Ctrl+S"),
            ("editor.select_all", "Ctrl+A"),
            ("editor.toggle_pivot", "."),
            ("editor.focus_selection", "F"),
            ("editor.tool_move", "W"),
            ("editor.tool_rotate", "E"),
            ("editor.tool_scale", "R"),
        ] {
            map.bind(action, chord);
        }
        map
    }

    pub fn bind(&mut self, action: impl Into<String>, chord: impl Into<String>) -> bool {
        let action = action.into();
        let chord = chord.into();
        if action.trim().is_empty() || chord.trim().is_empty() {
            return false;
        }
        self.bindings.insert(action, chord);
        true
    }

    pub fn chord_for(&self, action: &str) -> Option<&str> {
        self.bindings.get(action).map(String::as_str)
    }

    pub fn unbind(&mut self, action: &str) -> bool {
        self.bindings.remove(action).is_some()
    }

    pub fn conflicts(&self) -> Vec<(String, Vec<String>)> {
        let mut by_chord: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (action, chord) in &self.bindings {
            by_chord.entry(chord.as_str()).or_default().push(action.clone());
        }
        by_chord
            .into_iter()
            .filter(|(_, actions)| actions.len() > 1)
            .map(|(chord, actions)| (chord.to_owned(), actions))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EditorLayoutConfig {
    pub schema_version: u32,
    pub left_panel_width: f32,
    pub right_panel_width: f32,
    pub bottom_panel_height: f32,
    pub left_collapsed: bool,
    pub right_collapsed: bool,
    pub bottom_collapsed: bool,
    pub last_project_path: Option<String>,
    pub last_scene_path: Option<String>,
    pub keybindings: KeyBindingMap,
}

impl Default for EditorLayoutConfig {
    fn default() -> Self {
        Self {
            schema_version: LAYOUT_SCHEMA_VERSION,
            left_panel_width: 280.0,
            right_panel_width: 312.0,
            bottom_panel_height: 210.0,
            left_collapsed: false,
            right_collapsed: false,
            bottom_collapsed: false,
            last_project_path: None,
            last_scene_path: None,
            keybindings: KeyBindingMap::with_defaults(),
        }
    }
}

impl EditorLayoutConfig {
    pub fn sanitized(mut self) -> Self {
        if !self.left_panel_width.is_finite() {
            self.left_panel_width = 280.0;
        }
        if !self.right_panel_width.is_finite() {
            self.right_panel_width = 312.0;
        }
        if !self.bottom_panel_height.is_finite() {
            self.bottom_panel_height = 210.0;
        }
        self.left_panel_width = self.left_panel_width.clamp(160.0, 960.0);
        self.right_panel_width = self.right_panel_width.clamp(200.0, 1080.0);
        self.bottom_panel_height = self.bottom_panel_height.clamp(80.0, 800.0);
        self.schema_version = LAYOUT_SCHEMA_VERSION;
        self
    }

    pub fn to_ron_string(&self) -> String {
        let mut out = String::from("(\n");
        out.push_str(&format!("    schema_version: {},\n", self.schema_version));
        out.push_str(&format!("    left_panel_width: {:?},\n", self.left_panel_width));
        out.push_str(&format!("    right_panel_width: {:?},\n", self.right_panel_width));
        out.push_str(&format!("    bottom_panel_height: {:?},\n", self.bottom_panel_height));
        out.push_str(&format!("    left_collapsed: {},\n", self.left_collapsed));
        out.push_str(&format!("    right_collapsed: {},\n", self.right_collapsed));
        out.push_str(&format!("    bottom_collapsed: {},\n", self.bottom_collapsed));
        out.push_str(&format!("    last_project_path: {},\n", fmt_opt_string(&self.last_project_path)));
        out.push_str(&format!("    last_scene_path: {},\n", fmt_opt_string(&self.last_scene_path)));
        out.push_str("    keybindings: {\n");
        for (action, chord) in &self.keybindings.bindings {
            out.push_str(&format!("        {}: {},\n", escape_ron_string(action), escape_ron_string(chord)));
        }
        out.push_str("    },\n)\n");
        out
    }

    pub fn from_ron_str(raw: &str) -> Result<Self, LayoutError> {
        let tokens = tokenize_ron(raw).map_err(LayoutError::Parse)?;
        let mut p = RonParser { tokens, pos: 0 };
        p.expect_sym('(')?;
        let mut cfg = EditorLayoutConfig {
            keybindings: KeyBindingMap::default(),
            ..EditorLayoutConfig::default()
        };
        while !p.consume_sym(')') {
            let field = p.take_ident()?;
            p.expect_sym(':')?;
            match field.as_str() {
                "schema_version" => {
                    let v = p.take_u32()?;
                    if v != LAYOUT_SCHEMA_VERSION {
                        return Err(LayoutError::UnsupportedSchema(v));
                    }
                    cfg.schema_version = v;
                }
                "left_panel_width" => cfg.left_panel_width = p.take_f32()?,
                "right_panel_width" => cfg.right_panel_width = p.take_f32()?,
                "bottom_panel_height" => cfg.bottom_panel_height = p.take_f32()?,
                "left_collapsed" => cfg.left_collapsed = p.take_bool()?,
                "right_collapsed" => cfg.right_collapsed = p.take_bool()?,
                "bottom_collapsed" => cfg.bottom_collapsed = p.take_bool()?,
                "last_project_path" => cfg.last_project_path = p.take_opt_string()?,
                "last_scene_path" => cfg.last_scene_path = p.take_opt_string()?,
                "keybindings" => {
                    p.expect_sym('{')?;
                    let mut map = BTreeMap::new();
                    while !p.consume_sym('}') {
                        let k = p.take_string()?;
                        p.expect_sym(':')?;
                        let v = p.take_string()?;
                        map.insert(k, v);
                        p.consume_sym(',');
                    }
                    cfg.keybindings = KeyBindingMap { bindings: map };
                }
                other => return Err(LayoutError::Parse(format!("unknown field `{other}`"))),
            }
            p.consume_sym(',');
        }
        if p.pos != p.tokens.len() {
            return Err(LayoutError::Parse("trailing tokens after root tuple".into()));
        }
        Ok(cfg)
    }
}

fn fmt_opt_string(opt: &Option<String>) -> String {
    match opt {
        Some(s) => format!("Some({})", escape_ron_string(s)),
        None => "None".to_owned(),
    }
}

fn escape_ron_string(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError {
    NotFound,
    Io(String),
    Parse(String),
    UnsupportedSchema(u32),
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => write!(f, "layout file not found"),
            Self::Io(msg) => write!(f, "layout io error: {msg}"),
            Self::Parse(msg) => write!(f, "layout parse error: {msg}"),
            Self::UnsupportedSchema(v) => write!(f, "unsupported layout schema version {v}"),
        }
    }
}

impl std::error::Error for LayoutError {}

#[derive(Debug, Clone, PartialEq)]
enum RonToken {
    Ident(String),
    Str(String),
    Num(String),
    Sym(char),
}

fn tokenize_ron(raw: &str) -> Result<Vec<RonToken>, String> {
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0;
    let mut tokens = Vec::new();
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            i += 2;
            let mut closed = false;
            while i + 1 < chars.len() {
                if chars[i] == '*' && chars[i + 1] == '/' {
                    i += 2;
                    closed = true;
                    break;
                }
                i += 1;
            }
            if !closed {
                return Err("unterminated block comment".into());
            }
            continue;
        }
        if "():,{}".contains(c) {
            tokens.push(RonToken::Sym(c));
            i += 1;
            continue;
        }
        if c == '"' || c == 'r' && i + 1 < chars.len() && chars[i + 1] == '"' {
            if c == 'r' {
                i += 1;
            }
            i += 1; // opening quote
            let mut s = String::new();
            let mut closed = false;
            while i < chars.len() {
                let ch = chars[i];
                if ch == '"' {
                    i += 1;
                    closed = true;
                    break;
                }
                if ch == '\\' {
                    if c == 'r' {
                        s.push(ch);
                        i += 1;
                        continue;
                    }
                    i += 1;
                    if i >= chars.len() {
                        return Err("unterminated escape".into());
                    }
                    let esc = chars[i];
                    match esc {
                        'n' => s.push('\n'),
                        'r' => s.push('\r'),
                        't' => s.push('\t'),
                        '\\' => s.push('\\'),
                        '"' => s.push('"'),
                        '0' => s.push('\0'),
                        'u' => {
                            if i + 1 >= chars.len() || chars[i + 1] != '{' {
                                return Err("bad unicode escape".into());
                            }
                            i += 2;
                            let mut hex = String::new();
                            while i < chars.len() && chars[i] != '}' {
                                hex.push(chars[i]);
                                i += 1;
                            }
                            if i >= chars.len() {
                                return Err("unterminated unicode escape".into());
                            }
                            i += 1; // '}'
                            let code = u32::from_str_radix(&hex, 16).map_err(|_| "bad unicode hex")?;
                            let ch = char::from_u32(code).ok_or("invalid unicode codepoint")?;
                            s.push(ch);
                            continue;
                        }
                        _ => return Err(format!("unsupported escape `\\{esc}`")),
                    }
                    i += 1;
                } else {
                    s.push(ch);
                    i += 1;
                }
            }
            if !closed {
                return Err("unterminated string literal".into());
            }
            tokens.push(RonToken::Str(s));
            continue;
        }
        if c.is_ascii_digit() || c == '-' || c == '+' || c == '.' {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || ".+-_".contains(chars[i])) {
                i += 1;
            }
            tokens.push(RonToken::Num(chars[start..i].iter().collect::<String>().replace('_', "")));
            continue;
        }
        if c.is_alphabetic() || c == '_' {
            let start = i;
            i += 1;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            tokens.push(RonToken::Ident(chars[start..i].iter().collect()));
            continue;
        }
        return Err(format!("unexpected character `{c}`"));
    }
    Ok(tokens)
}

struct RonParser {
    tokens: Vec<RonToken>,
    pos: usize,
}

impl RonParser {
    fn peek(&self) -> Option<&RonToken> {
        self.tokens.get(self.pos)
    }

    fn consume_sym(&mut self, sym: char) -> bool {
        if self.peek() == Some(&RonToken::Sym(sym)) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_sym(&mut self, sym: char) -> Result<(), LayoutError> {
        if self.consume_sym(sym) {
            Ok(())
        } else {
            Err(LayoutError::Parse(format!("expected `{sym}` at token {}", self.pos)))
        }
    }

    fn take_ident(&mut self) -> Result<String, LayoutError> {
        match self.peek().cloned() {
            Some(RonToken::Ident(s)) => {
                self.pos += 1;
                Ok(s)
            }
            _ => Err(LayoutError::Parse(format!("expected identifier at token {}", self.pos))),
        }
    }

    fn take_string(&mut self) -> Result<String, LayoutError> {
        match self.peek().cloned() {
            Some(RonToken::Str(s)) => {
                self.pos += 1;
                Ok(s)
            }
            _ => Err(LayoutError::Parse(format!("expected string at token {}", self.pos))),
        }
    }

    fn take_opt_string(&mut self) -> Result<Option<String>, LayoutError> {
        match self.peek() {
            Some(RonToken::Ident(id)) if id == "None" => {
                self.pos += 1;
                Ok(None)
            }
            Some(RonToken::Ident(id)) if id == "Some" => {
                self.pos += 1;
                self.expect_sym('(')?;
                let s = self.take_string()?;
                self.expect_sym(')')?;
                Ok(Some(s))
            }
            Some(RonToken::Str(_)) => Ok(Some(self.take_string()?)),
            _ => Err(LayoutError::Parse(format!("expected None/Some(string) at token {}", self.pos))),
        }
    }

    fn take_u32(&mut self) -> Result<u32, LayoutError> {
        match self.peek().cloned() {
            Some(RonToken::Num(n)) => {
                self.pos += 1;
                n.parse::<u32>().map_err(|_| LayoutError::Parse(format!("invalid u32 `{n}`")))
            }
            _ => Err(LayoutError::Parse(format!("expected integer at token {}", self.pos))),
        }
    }

    fn take_f32(&mut self) -> Result<f32, LayoutError> {
        match self.peek().cloned() {
            Some(RonToken::Num(n)) => {
                self.pos += 1;
                n.parse::<f32>().map_err(|_| LayoutError::Parse(format!("invalid float `{n}`")))
            }
            Some(RonToken::Ident(id)) if id == "NaN" => {
                self.pos += 1;
                Ok(f32::NAN)
            }
            Some(RonToken::Ident(id)) if id == "inf" || id == "Infinity" => {
                self.pos += 1;
                Ok(f32::INFINITY)
            }
            _ => Err(LayoutError::Parse(format!("expected float at token {}", self.pos))),
        }
    }

    fn take_bool(&mut self) -> Result<bool, LayoutError> {
        match self.take_ident()?.as_str() {
            "true" => Ok(true),
            "false" => Ok(false),
            other => Err(LayoutError::Parse(format!("expected bool, got `{other}`"))),
        }
    }
}

pub fn default_layout_path() -> PathBuf {
    match std::env::var_os("LOCALAPPDATA") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join("09-rust-engine").join("layout.ron"),
        _ => PathBuf::from(".09-rust-engine").join("layout.ron"),
    }
}

pub fn load_layout(path: &Path) -> Result<EditorLayoutConfig, LayoutError> {
    let raw = fs::read_to_string(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            LayoutError::NotFound
        } else {
            LayoutError::Io(e.to_string())
        }
    })?;
    Ok(EditorLayoutConfig::from_ron_str(&raw)?.sanitized())
}

pub fn save_layout_atomic(path: &Path, config: &EditorLayoutConfig) -> Result<(), LayoutError> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| LayoutError::Io(e.to_string()))?;
    }
    let file_name = path.file_name().map_or_else(|| "layout.ron".into(), |n| n.to_string_lossy().into_owned());
    let tmp_path = path.with_file_name(format!("{file_name}.tmp"));
    let data = config.to_ron_string();
    let write_result = (|| {
        let mut f = fs::File::create(&tmp_path).map_err(|e| LayoutError::Io(e.to_string()))?;
        f.write_all(data.as_bytes()).map_err(|e| LayoutError::Io(e.to_string()))?;
        f.sync_all().map_err(|e| LayoutError::Io(e.to_string()))?;
        drop(f);
        fs::rename(&tmp_path, path).map_err(|e| LayoutError::Io(e.to_string()))
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_result
}

pub fn load_or_default(path: &Path) -> (EditorLayoutConfig, Option<String>) {
    match load_layout(path) {
        Ok(cfg) => (cfg.sanitized(), None),
        Err(LayoutError::NotFound) => (EditorLayoutConfig::default().sanitized(), None),
        Err(err) => (
            EditorLayoutConfig::default().sanitized(),
            Some(format!("failed to load layout from {}: {err}", path.display())),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn assert_sel_invariants(s: &SelectionSet) {
        if s.primary.is_none() {
            assert!(s.secondary.is_empty());
        }
        if let Some(p) = s.primary {
            assert!(!s.secondary.contains(&p));
        }
        assert_eq!(s.iter().count(), s.len());
    }

    #[test]
    fn selection_modes_promotion_and_invariants() {
        let mut s = SelectionSet::new();
        s.apply(10, SelectionMode::Replace);
        s.apply(20, SelectionMode::Add);
        s.apply(30, SelectionMode::Add);
        assert_eq!(s.primary, Some(10));
        assert_eq!(s.iter().collect::<Vec<_>>(), vec![10, 20, 30]);

        s.apply(10, SelectionMode::Toggle);
        assert_eq!(s.primary, Some(20));
        assert!(!s.contains(10));
        assert_sel_invariants(&s);

        s.apply(99, SelectionMode::Toggle);
        assert_eq!(s.primary, Some(99));
        assert!(s.secondary.contains(&20) && s.secondary.contains(&30));
        assert_sel_invariants(&s);

        s.apply(20, SelectionMode::Toggle);
        assert!(!s.contains(20));
        assert_eq!(s.primary, Some(99));
        assert_sel_invariants(&s);

        s.apply(99, SelectionMode::Replace);
        s.apply(99, SelectionMode::Toggle);
        assert!(s.is_empty() && s.secondary.is_empty());
    }

    #[test]
    fn selection_select_all_marquee_and_host_sync() {
        let mut s = SelectionSet::new();
        s.select_all([5, 3, 8, 3]);
        assert_eq!(s.primary, Some(5));
        assert_eq!(s.len(), 3);

        s.extend_from_marquee([8, 9, 10], SelectionMode::Add);
        assert_eq!(s.len(), 5);
        assert!(s.contains(9) && s.contains(10));
        s.extend_from_marquee([40, 50], SelectionMode::Replace);
        assert_eq!(s.iter().collect::<Vec<_>>(), vec![40, 50]);

        s.sync_from_host_primary(Some(40));
        assert_eq!(s.len(), 2);
        s.sync_from_host_primary(Some(77));
        assert_eq!(s.primary, Some(77));
        assert_eq!(s.len(), 1);
        s.sync_from_host_primary(Some(0));
        assert!(s.is_empty());
        s.apply(7, SelectionMode::Replace);
        s.sync_from_host_primary(None);
        assert!(s.is_empty());
        assert_sel_invariants(&s);
    }

    #[test]
    fn marquee_rect_rules_and_click_threshold() {
        let r = MarqueeRectUv::from_corners(1.4, 0.8, -0.2, 0.2).unwrap();
        assert_eq!((r.min_x, r.min_y, r.max_x, r.max_y), (0.0, 0.2, 1.0, 0.8));
        assert!(MarqueeRectUv::from_corners(f32::NAN, 0.0, 1.0, 1.0).is_none());
        assert!(MarqueeRectUv::from_corners(0.0, f32::INFINITY, 1.0, 1.0).is_none());
        assert!((r.area() - 0.6).abs() < 1e-6);

        let small = MarqueeRectUv::from_corners(0.1, 0.1, 0.102, 0.102).unwrap();
        assert!(small.is_click_drag(1000.0, 1000.0));
        assert!(!r.is_click_drag(1000.0, 1000.0));

        let corners = [Some([0.05, 0.25]), Some([0.5, 0.5]), None];
        assert!(!r.marquee_hits_projected_box(&corners, Some([0.5, 0.5]), MarqueeSelectRule::Enclose));
        assert!(r.marquee_hits_projected_box(&corners, Some([0.5, 0.5]), MarqueeSelectRule::Intersect));
        assert!(r.marquee_hits_projected_box(&[], Some([0.5, 0.5]), MarqueeSelectRule::Intersect));
        assert!(!r.marquee_hits_projected_box(&[], None, MarqueeSelectRule::Enclose));
        assert!(!r.marquee_hits_projected_box(&[], Some([0.95, 0.95]), MarqueeSelectRule::Intersect));

        let outer = MarqueeRectUv::from_corners(0.0, 0.0, 0.4, 0.4).unwrap();
        let outside = [Some([0.9, 0.9]), None];
        assert!(!outer.marquee_hits_projected_box(&outside, Some([0.9, 0.9]), MarqueeSelectRule::Intersect));
        assert!(outer.marquee_hits_projected_box(&outside, Some([0.2, 0.2]), MarqueeSelectRule::Intersect));
    }

    #[test]
    fn pivot_center_rotation_and_stationary_primary() {
        assert_eq!(TransformPivot::BoundingCenter.toggle(), TransformPivot::PrimaryEntity);
        assert_eq!(TransformPivot::PrimaryEntity.toggle(), TransformPivot::BoundingCenter);
        let pos_a = [2.0, 0.0, 0.0];
        let pos_b = [-2.0, 4.0, 0.0];
        let all = [pos_a, pos_b];
        let center = compute_pivot(TransformPivot::BoundingCenter, pos_a, &all);
        assert_eq!(center, [0.0, 2.0, 0.0]);
        assert_eq!(compute_pivot(TransformPivot::PrimaryEntity, pos_a, &all), pos_a);

        let entries = vec![(1, pos_a, [0.0; 3]), (2, pos_b, [0.0; 3])];
        let rotated = apply_pivot_rotation_deg(&entries, center, 1, 90.0).unwrap();
        for ((_, before, _), (_, after, rot)) in entries.iter().zip(rotated.iter()) {
            let d0 = ((before[0] - center[0]).powi(2) + (before[2] - center[2]).powi(2)).sqrt();
            let d1 = ((after[0] - center[0]).powi(2) + (after[2] - center[2]).powi(2)).sqrt();
            assert!((d0 - d1).abs() < 1e-5);
            assert!((rot[1] - 90.0).abs() < 1e-6);
        }

        let primary_rot = apply_pivot_rotation_deg(&entries, pos_a, 1, 90.0).unwrap();
        assert_eq!(primary_rot[0].1, pos_a);
        assert!(apply_pivot_rotation_deg(&entries, center, 3, 90.0).is_none());
        assert!(apply_pivot_rotation_deg(&entries, center, 1, f32::NAN).is_none());
    }

    #[test]
    fn pivot_translation_and_scale_validation() {
        let entries = vec![(1, [2.0, 2.0, 2.0], [1.0, 1.0, 1.0])];
        assert!(apply_pivot_translation(&[(1, [0.0; 3])], [f32::INFINITY, 0.0, 0.0]).is_none());
        let t = apply_pivot_translation(&[(1, [1.0, 2.0, 3.0])], [1.0, -1.0, 0.5]).unwrap();
        assert_eq!(t[0].1, [2.0, 1.0, 3.5]);

        assert!(apply_pivot_scale(&entries, [0.0; 3], [0.001, 1.0, 1.0]).is_none());
        assert!(apply_pivot_scale(&entries, [0.0; 3], [1000.1, 1.0, 1.0]).is_none());
        assert!(apply_pivot_scale(&entries, [0.0; 3], [f32::NAN, 1.0, 1.0]).is_none());
        let scaled = apply_pivot_scale(&entries, [1.0, 1.0, 1.0], [2.0, 0.5, 1000.0]).unwrap();
        assert_eq!(scaled[0].1, [3.0, 1.5, 1001.0]);
        assert_eq!(scaled[0].2, [2.0, 0.5, 100.0]);
    }

    #[test]
    fn keybindings_defaults_conflicts_and_unbind() {
        let mut kb = KeyBindingMap::with_defaults();
        assert_eq!(kb.chord_for("editor.undo"), Some("Ctrl+Z"));
        assert_eq!(kb.chord_for("editor.tool_scale"), Some("R"));
        assert!(kb.conflicts().is_empty());
        assert!(!kb.bind("  ", "X"));
        assert!(!kb.bind("editor.custom", "  "));
        assert!(kb.bind("editor.custom_undo", "Ctrl+Z"));
        let conflicts = kb.conflicts();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].0, "Ctrl+Z");
        assert_eq!(conflicts[0].1, vec!["editor.custom_undo".to_owned(), "editor.undo".to_owned()]);
        assert!(kb.unbind("editor.custom_undo"));
        assert!(!kb.unbind("editor.custom_undo"));
        assert!(kb.conflicts().is_empty());
    }

    #[test]
    fn ron_roundtrip_windows_paths_and_keybindings() {
        let mut cfg = EditorLayoutConfig {
            left_panel_width: 333.5,
            right_panel_width: 456.0,
            bottom_panel_height: 199.0,
            left_collapsed: true,
            bottom_collapsed: true,
            last_project_path: Some("D:\\Projects\\My \"Game\"".into()),
            last_scene_path: Some("D:\\Projects\\My \"Game\"\\scene.ron".into()),
            ..EditorLayoutConfig::default()
        };
        cfg.keybindings = KeyBindingMap::with_defaults();
        cfg.keybindings.bind("editor.custom", "Ctrl+Alt+Q");
        let ron = cfg.to_ron_string();
        let back = EditorLayoutConfig::from_ron_str(&ron).unwrap();
        assert_eq!(back, cfg);
        assert!(EditorLayoutConfig::from_ron_str("garbage {{{").is_err());
        assert_eq!(
            EditorLayoutConfig::from_ron_str("(schema_version: 999)"),
            Err(LayoutError::UnsupportedSchema(999))
        );
    }

    #[test]
    fn atomic_save_load_and_corrupt_fallback_untouched() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("ws_layout_test_{}_{}", std::process::id(), nanos));
        let path = dir.join("sub").join("layout.ron");
        let mut cfg = EditorLayoutConfig {
            last_scene_path: Some("C:\\game\\level1.ron".into()),
            ..EditorLayoutConfig::default()
        };
        cfg.keybindings.bind("editor.tool_move", "G");

        save_layout_atomic(&path, &cfg).unwrap();
        assert!(!path.with_file_name("layout.ron.tmp").exists());
        let loaded = load_layout(&path).unwrap();
        assert_eq!(loaded, cfg);

        fs::write(&path, "THIS IS NOT VALID RON (").unwrap();
        let before = fs::read(&path).unwrap();
        let (fallback, warn) = load_or_default(&path);
        assert_eq!(fallback, EditorLayoutConfig::default());
        assert!(warn.is_some());
        assert_eq!(fs::read(&path).unwrap(), before);

        fs::write(&path, "(schema_version: 999, left_panel_width: 300.0)").unwrap();
        assert_eq!(load_layout(&path), Err(LayoutError::UnsupportedSchema(999)));
        let (fallback2, warn2) = load_or_default(&path);
        assert_eq!(fallback2, EditorLayoutConfig::default());
        assert!(warn2.is_some());

        let (missing, warn_missing) = load_or_default(&dir.join("missing.ron"));
        assert_eq!(missing, EditorLayoutConfig::default());
        assert!(warn_missing.is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_nan_and_out_of_bounds_and_path() {
        let cfg = EditorLayoutConfig {
            schema_version: 99,
            left_panel_width: f32::NAN,
            right_panel_width: f32::INFINITY,
            bottom_panel_height: 5000.0,
            ..EditorLayoutConfig::default()
        }
        .sanitized();
        assert_eq!(cfg.left_panel_width, 280.0);
        assert_eq!(cfg.right_panel_width, 312.0);
        assert_eq!(cfg.bottom_panel_height, 800.0);
        assert_eq!(cfg.schema_version, LAYOUT_SCHEMA_VERSION);

        let p = default_layout_path();
        assert_eq!(p.file_name().unwrap(), "layout.ron");
    }
}
