#![allow(dead_code)]
//! UE5-inspired modular plugin descriptor, discovery, dependency resolver, and lifecycle registry.
//! Pure `std` only.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

pub const PLUGIN_MANIFEST_SCHEMA_VERSION: u32 = 1;
pub const SUPPORTED_PLUGIN_ABI_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PluginCategory {
    Runtime,
    Editor,
    Developer,
    ContentOnly,
}

impl PluginCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Runtime => "Runtime",
            Self::Editor => "Editor",
            Self::Developer => "Developer",
            Self::ContentOnly => "ContentOnly",
        }
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        match s {
            "Runtime" | "runtime" => Some(Self::Runtime),
            "Editor" | "editor" => Some(Self::Editor),
            "Developer" | "developer" => Some(Self::Developer),
            "ContentOnly" | "content_only" | "contentonly" => Some(Self::ContentOnly),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LoadingPhase {
    EarliestPossible,
    PreDefault,
    Default,
    PostDefault,
    PostEngineInit,
}

impl LoadingPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::EarliestPossible => "EarliestPossible",
            Self::PreDefault => "PreDefault",
            Self::Default => "Default",
            Self::PostDefault => "PostDefault",
            Self::PostEngineInit => "PostEngineInit",
        }
    }

    pub fn from_str_name(s: &str) -> Option<Self> {
        match s {
            "EarliestPossible" | "earliest_possible" => Some(Self::EarliestPossible),
            "PreDefault" | "pre_default" => Some(Self::PreDefault),
            "Default" | "default" => Some(Self::Default),
            "PostDefault" | "post_default" => Some(Self::PostDefault),
            "PostEngineInit" | "post_engine_init" => Some(Self::PostEngineInit),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginDependency {
    pub id: String,
    pub optional: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginManifest {
    pub schema_version: u32,
    pub id: String,
    pub display_name: String,
    pub version: String,
    pub category: PluginCategory,
    pub loading_phase: LoadingPhase,
    pub enabled_by_default: bool,
    pub can_contain_content: bool,
    pub hot_reloadable: bool,
    pub abi_version: u32,
    pub dylib_stem: Option<String>,
    pub dependencies: Vec<PluginDependency>,
    pub author: String,
    pub description: String,
}

impl PluginManifest {
    pub fn validate(&self) -> Result<(), PluginRegistryError> {
        if self.schema_version != PLUGIN_MANIFEST_SCHEMA_VERSION {
            return Err(PluginRegistryError::UnsupportedSchema(self.schema_version));
        }
        if self.id.is_empty()
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        {
            return Err(PluginRegistryError::Validation(format!(
                "invalid plugin id '{}': expected non-empty [a-z0-9_-]+",
                self.id
            )));
        }
        if self.display_name.trim().is_empty() {
            return Err(PluginRegistryError::Validation(format!(
                "plugin '{}' has an empty display_name",
                self.id
            )));
        }
        if self.version.trim().is_empty()
            || !self
                .version
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit())
        {
            return Err(PluginRegistryError::Validation(format!(
                "plugin '{}' has invalid version '{}' (expected semver-like)",
                self.id, self.version
            )));
        }
        if self.abi_version != SUPPORTED_PLUGIN_ABI_VERSION {
            return Err(PluginRegistryError::AbiMismatch {
                plugin: self.id.clone(),
                expected: SUPPORTED_PLUGIN_ABI_VERSION,
                found: self.abi_version,
            });
        }
        if self.category == PluginCategory::ContentOnly && self.dylib_stem.is_some() {
            return Err(PluginRegistryError::Validation(format!(
                "ContentOnly plugin '{}' must not specify dylib_stem",
                self.id
            )));
        }
        if self
            .dylib_stem
            .as_deref()
            .is_some_and(|stem| stem.trim().is_empty())
        {
            return Err(PluginRegistryError::Validation(format!(
                "plugin '{}' has an empty dylib_stem",
                self.id
            )));
        }
        let mut seen = BTreeSet::new();
        for dep in &self.dependencies {
            if dep.id == self.id {
                return Err(PluginRegistryError::Validation(format!(
                    "plugin '{}' must not depend on itself",
                    self.id
                )));
            }
            if !seen.insert(dep.id.as_str()) {
                return Err(PluginRegistryError::Validation(format!(
                    "plugin '{}' has duplicate dependency '{}'",
                    self.id, dep.id
                )));
            }
        }
        Ok(())
    }

    pub fn to_ron_string(&self) -> String {
        fn esc(s: &str) -> String {
            let mut out = String::new();
            for c in s.chars() {
                match c {
                    '\\' => out.push_str("\\\\"),
                    '"' => out.push_str("\\\""),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if (c as u32) < 0x20 => {
                        out.push_str(&format!("\\u{{{:x}}}", c as u32));
                    }
                    c => out.push(c),
                }
            }
            out
        }

        let mut s = String::new();
        s.push_str("// Plugin manifest (*.plugin.ron) generated by plugin_registry\n(\n");
        s.push_str(&format!("    schema_version: {},\n", self.schema_version));
        s.push_str(&format!("    id: \"{}\",\n", esc(&self.id)));
        s.push_str(&format!("    display_name: \"{}\",\n", esc(&self.display_name)));
        s.push_str(&format!("    version: \"{}\",\n", esc(&self.version)));
        s.push_str(&format!("    category: {},\n", self.category.as_str()));
        s.push_str(&format!("    loading_phase: {},\n", self.loading_phase.as_str()));
        s.push_str(&format!(
            "    enabled_by_default: {},\n    can_contain_content: {},\n    hot_reloadable: {},\n",
            self.enabled_by_default, self.can_contain_content, self.hot_reloadable
        ));
        s.push_str(&format!("    abi_version: {},\n", self.abi_version));
        match &self.dylib_stem {
            Some(stem) => s.push_str(&format!("    dylib_stem: Some(\"{}\"),\n", esc(stem))),
            None => s.push_str("    dylib_stem: None,\n"),
        }
        s.push_str("    dependencies: [\n");
        for dep in &self.dependencies {
            s.push_str(&format!(
                "        (id: \"{}\", optional: {}),\n",
                esc(&dep.id),
                dep.optional
            ));
        }
        s.push_str("    ],\n");
        s.push_str(&format!("    author: \"{}\",\n", esc(&self.author)));
        s.push_str(&format!("    description: \"{}\",\n", esc(&self.description)));
        s.push_str(")\n");
        s
    }

    pub fn from_ron_str(raw: &str) -> Result<Self, PluginRegistryError> {
        let mut p = RonParser::new(raw);
        p.skip_ws_comments();
        p.expect_char('(')?;

        let mut schema_version = None;
        let mut id = None;
        let mut display_name = None;
        let mut version = None;
        let mut category = None;
        let mut loading_phase = None;
        let mut enabled_by_default = None;
        let mut can_contain_content = None;
        let mut hot_reloadable = None;
        let mut abi_version = None;
        let mut dylib_stem = None;
        let mut dependencies = None;
        let mut author = None;
        let mut description = None;

        loop {
            p.skip_ws_comments();
            if p.consume_char(')') {
                break;
            }
            let field = p.parse_ident()?;
            p.skip_ws_comments();
            p.expect_char(':')?;
            p.skip_ws_comments();
            macro_rules! set_once {
                ($slot:expr, $val:expr, $name:expr) => {{
                    if $slot.is_some() {
                        return Err(PluginRegistryError::Parse(format!(
                            "duplicate field '{}'",
                            $name
                        )));
                    }
                    $slot = Some($val);
                }};
            }
            match field.as_str() {
                "schema_version" => set_once!(schema_version, p.parse_u32()?, field),
                "id" => set_once!(id, p.parse_string()?, field),
                "display_name" => set_once!(display_name, p.parse_string()?, field),
                "version" => set_once!(version, p.parse_string()?, field),
                "category" => {
                    let name = p.parse_ident()?;
                    let cat = PluginCategory::from_str_name(&name).ok_or_else(|| {
                        PluginRegistryError::Parse(format!("unknown category '{name}'"))
                    })?;
                    set_once!(category, cat, field);
                }
                "loading_phase" => {
                    let name = p.parse_ident()?;
                    let phase = LoadingPhase::from_str_name(&name).ok_or_else(|| {
                        PluginRegistryError::Parse(format!("unknown loading_phase '{name}'"))
                    })?;
                    set_once!(loading_phase, phase, field);
                }
                "enabled_by_default" => set_once!(enabled_by_default, p.parse_bool()?, field),
                "can_contain_content" => set_once!(can_contain_content, p.parse_bool()?, field),
                "hot_reloadable" => set_once!(hot_reloadable, p.parse_bool()?, field),
                "abi_version" => set_once!(abi_version, p.parse_u32()?, field),
                "dylib_stem" => {
                    let val = if p.peek() == Some('N') {
                        p.expect_ident("None")?;
                        None
                    } else {
                        p.expect_ident("Some")?;
                        p.skip_ws_comments();
                        p.expect_char('(')?;
                        p.skip_ws_comments();
                        let inner = p.parse_string()?;
                        p.skip_ws_comments();
                        p.expect_char(')')?;
                        Some(inner)
                    };
                    if dylib_stem.is_some() {
                        return Err(PluginRegistryError::Parse(
                            "duplicate field 'dylib_stem'".into(),
                        ));
                    }
                    dylib_stem = Some(match val {
                        Some(s) => DylibSeen::Some(s),
                        None => DylibSeen::None,
                    });
                }
                "dependencies" => {
                    p.expect_char('[')?;
                    let mut deps = Vec::new();
                    loop {
                        p.skip_ws_comments();
                        if p.consume_char(']') {
                            break;
                        }
                        p.expect_char('(')?;
                        p.skip_ws_comments();
                        let mut dep_id = None;
                        let mut dep_opt = None;
                        loop {
                            p.skip_ws_comments();
                            if p.consume_char(')') {
                                break;
                            }
                            let dfield = p.parse_ident()?;
                            p.skip_ws_comments();
                            p.expect_char(':')?;
                            p.skip_ws_comments();
                            match dfield.as_str() {
                                "id" => dep_id = Some(p.parse_string()?),
                                "optional" => dep_opt = Some(p.parse_bool()?),
                                other => {
                                    return Err(PluginRegistryError::Parse(format!(
                                        "unknown dependency field '{other}'"
                                    )));
                                }
                            }
                            p.skip_ws_comments();
                            p.consume_char(',');
                        }
                        deps.push(PluginDependency {
                            id: dep_id.ok_or_else(|| {
                                PluginRegistryError::Parse("dependency missing 'id'".into())
                            })?,
                            optional: dep_opt.ok_or_else(|| {
                                PluginRegistryError::Parse(
                                    "dependency missing 'optional'".into(),
                                )
                            })?,
                        });
                        p.skip_ws_comments();
                        p.consume_char(',');
                    }
                    if dependencies.is_some() {
                        return Err(PluginRegistryError::Parse(
                            "duplicate field 'dependencies'".into(),
                        ));
                    }
                    dependencies = Some(deps);
                }
                "author" => set_once!(author, p.parse_string()?, field),
                "description" => set_once!(description, p.parse_string()?, field),
                other => {
                    return Err(PluginRegistryError::Parse(format!(
                        "unknown manifest field '{other}'"
                    )));
                }
            }
            p.skip_ws_comments();
            if !p.consume_char(',') {
                p.expect_char(')')?;
                break;
            }
        }
        p.skip_ws_comments();
        if p.pos != p.chars.len() {
            return Err(PluginRegistryError::Parse(
                "trailing characters after manifest tuple".into(),
            ));
        }

        fn req<T>(v: Option<T>, name: &str) -> Result<T, PluginRegistryError> {
            v.ok_or_else(|| PluginRegistryError::Parse(format!("missing field '{name}'")))
        }

        Ok(Self {
            schema_version: req(schema_version, "schema_version")?,
            id: req(id, "id")?,
            display_name: req(display_name, "display_name")?,
            version: req(version, "version")?,
            category: req(category, "category")?,
            loading_phase: req(loading_phase, "loading_phase")?,
            enabled_by_default: req(enabled_by_default, "enabled_by_default")?,
            can_contain_content: req(can_contain_content, "can_contain_content")?,
            hot_reloadable: req(hot_reloadable, "hot_reloadable")?,
            abi_version: req(abi_version, "abi_version")?,
            dylib_stem: match req(dylib_stem, "dylib_stem")? {
                DylibSeen::None => None,
                DylibSeen::Some(s) => Some(s),
            },
            dependencies: req(dependencies, "dependencies")?,
            author: req(author, "author")?,
            description: req(description, "description")?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DylibSeen {
    None,
    Some(String),
}

struct RonParser {
    chars: Vec<char>,
    pos: usize,
}

impl RonParser {
    fn new(raw: &str) -> Self {
        Self {
            chars: raw.chars().collect(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip_ws_comments(&mut self) {
        while let Some(c) = self.peek() {
            if c.is_whitespace() {
                self.pos += 1;
            } else if c == '/' && self.chars.get(self.pos + 1) == Some(&'/') {
                self.pos += 2;
                while let Some(ch) = self.peek() {
                    self.pos += 1;
                    if ch == '\n' {
                        break;
                    }
                }
            } else {
                break;
            }
        }
    }

    fn consume_char(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_char(&mut self, expected: char) -> Result<(), PluginRegistryError> {
        if self.consume_char(expected) {
            Ok(())
        } else {
            Err(PluginRegistryError::Parse(format!(
                "expected '{expected}' at position {} (found {:?})",
                self.pos,
                self.peek()
            )))
        }
    }

    fn parse_ident(&mut self) -> Result<String, PluginRegistryError> {
        self.skip_ws_comments();
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_alphanumeric() || c == '_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(PluginRegistryError::Parse(format!(
                "expected identifier at position {}",
                self.pos
            )));
        }
        Ok(self.chars[start..self.pos].iter().collect())
    }

    fn expect_ident(&mut self, expected: &str) -> Result<(), PluginRegistryError> {
        let got = self.parse_ident()?;
        if got == expected {
            Ok(())
        } else {
            Err(PluginRegistryError::Parse(format!(
                "expected '{expected}', found '{got}'"
            )))
        }
    }

    fn parse_bool(&mut self) -> Result<bool, PluginRegistryError> {
        let ident = self.parse_ident()?;
        match ident.as_str() {
            "true" => Ok(true),
            "false" => Ok(false),
            _ => Err(PluginRegistryError::Parse(format!(
                "expected boolean, found '{ident}'"
            ))),
        }
    }

    fn parse_u32(&mut self) -> Result<u32, PluginRegistryError> {
        self.skip_ws_comments();
        let start = self.pos;
        while let Some(c) = self.peek() {
            if c.is_ascii_digit() {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(PluginRegistryError::Parse(format!(
                "expected u32 at position {}",
                self.pos
            )));
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        text.parse::<u32>()
            .map_err(|e| PluginRegistryError::Parse(format!("invalid u32 '{text}': {e}")))
    }

    fn parse_string(&mut self) -> Result<String, PluginRegistryError> {
        self.skip_ws_comments();
        self.expect_char('"')?;
        let mut out = String::new();
        loop {
            let c = self.peek().ok_or_else(|| {
                PluginRegistryError::Parse("unterminated string literal".into())
            })?;
            self.pos += 1;
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let esc = self.peek().ok_or_else(|| {
                        PluginRegistryError::Parse("unterminated escape sequence".into())
                    })?;
                    self.pos += 1;
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        '0' => out.push('\0'),
                        'u' => {
                            self.expect_char('{')?;
                            let start = self.pos;
                            while let Some(ch) = self.peek() {
                                if ch == '}' {
                                    break;
                                }
                                self.pos += 1;
                            }
                            let hex: String =
                                self.chars[start..self.pos].iter().collect();
                            self.expect_char('}')?;
                            let code = u32::from_str_radix(&hex, 16).map_err(|_| {
                                PluginRegistryError::Parse(format!(
                                    "invalid unicode escape '{hex}'"
                                ))
                            })?;
                            let ch = char::from_u32(code).ok_or_else(|| {
                                PluginRegistryError::Parse(format!(
                                    "invalid unicode scalar '{hex}'"
                                ))
                            })?;
                            out.push(ch);
                        }
                        other => {
                            return Err(PluginRegistryError::Parse(format!(
                                "unsupported escape '\\{other}'"
                            )));
                        }
                    }
                }
                ch => out.push(ch),
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginRuntimeState {
    Unloaded,
    Loaded,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredPlugin {
    pub manifest: PluginManifest,
    pub manifest_path: Option<PathBuf>,
    pub enabled: bool,
    pub state: PluginRuntimeState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginRegistryError {
    Io(String),
    Parse(String),
    Validation(String),
    DuplicatePlugin(String),
    UnknownPlugin(String),
    MissingDependency { plugin: String, dependency: String },
    CyclicDependency(Vec<String>),
    DependentStillEnabled { plugin: String, dependents: Vec<String> },
    UnsupportedSchema(u32),
    AbiMismatch {
        plugin: String,
        expected: u32,
        found: u32,
    },
}

impl fmt::Display for PluginRegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(msg) => write!(f, "I/O error: {msg}"),
            Self::Parse(msg) => write!(f, "parse error: {msg}"),
            Self::Validation(msg) => write!(f, "validation error: {msg}"),
            Self::DuplicatePlugin(id) => write!(f, "duplicate plugin '{id}'"),
            Self::UnknownPlugin(id) => write!(f, "unknown plugin '{id}'"),
            Self::MissingDependency { plugin, dependency } => {
                write!(f, "plugin '{plugin}' is missing required dependency '{dependency}'")
            }
            Self::CyclicDependency(cycle) => {
                write!(f, "cyclic plugin dependency involving: {}", cycle.join(" -> "))
            }
            Self::DependentStillEnabled { plugin, dependents } => {
                write!(
                    f,
                    "cannot disable plugin '{plugin}'; enabled dependents still require it: {}",
                    dependents.join(", ")
                )
            }
            Self::UnsupportedSchema(v) => write!(f, "unsupported plugin schema version {v}"),
            Self::AbiMismatch {
                plugin,
                expected,
                found,
            } => write!(
                f,
                "plugin '{plugin}' ABI mismatch: expected {expected}, found {found}"
            ),
        }
    }
}

impl std::error::Error for PluginRegistryError {}

#[derive(Debug, Default)]
pub struct PluginRegistry {
    plugins: BTreeMap<String, RegisteredPlugin>,
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(
        &mut self,
        manifest: PluginManifest,
        manifest_path: Option<PathBuf>,
    ) -> Result<(), PluginRegistryError> {
        manifest.validate()?;
        if self.plugins.contains_key(&manifest.id) {
            return Err(PluginRegistryError::DuplicatePlugin(manifest.id));
        }
        let enabled = manifest.enabled_by_default;
        self.plugins.insert(
            manifest.id.clone(),
            RegisteredPlugin {
                manifest,
                manifest_path,
                enabled,
                state: PluginRuntimeState::Unloaded,
            },
        );
        Ok(())
    }

    pub fn discover_dir(&mut self, root: &Path) -> Result<Vec<String>, PluginRegistryError> {
        fn is_ignored_dir(name: &str) -> bool {
            matches!(name, "target" | ".git" | "node_modules")
        }

        fn walk(
            dir: &Path,
            depth: usize,
            out: &mut Vec<PathBuf>,
        ) -> Result<(), PluginRegistryError> {
            if depth > 3 {
                return Ok(());
            }
            let entries = fs::read_dir(dir).map_err(|e| {
                PluginRegistryError::Io(format!("reading '{}': {e}", dir.display()))
            })?;
            for entry in entries {
                let entry = entry.map_err(|e| PluginRegistryError::Io(e.to_string()))?;
                let path = entry.path();
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                let file_type = entry
                    .file_type()
                    .map_err(|e| PluginRegistryError::Io(e.to_string()))?;
                if file_type.is_dir() {
                    if !is_ignored_dir(&name_str) {
                        walk(&path, depth + 1, out)?;
                    }
                } else if file_type.is_file()
                    && name_str.ends_with(".plugin.ron")
                    && !name_str.starts_with('.')
                {
                    out.push(path);
                }
            }
            Ok(())
        }

        let mut paths = Vec::new();
        walk(root, 0, &mut paths)?;
        paths.sort();

        let mut registered = Vec::new();
        for path in paths {
            let raw = fs::read_to_string(&path).map_err(|e| {
                PluginRegistryError::Io(format!("reading '{}': {e}", path.display()))
            })?;
            let manifest = PluginManifest::from_ron_str(&raw).map_err(|e| {
                PluginRegistryError::Parse(format!("{}: {e}", path.display()))
            })?;
            let id = manifest.id.clone();
            self.register(manifest, Some(path))?;
            registered.push(id);
        }
        Ok(registered)
    }

    pub fn get(&self, id: &str) -> Option<&RegisteredPlugin> {
        self.plugins.get(id)
    }

    pub fn list(&self) -> Vec<&RegisteredPlugin> {
        let mut list: Vec<_> = self.plugins.values().collect();
        list.sort_by(|a, b| {
            (a.manifest.loading_phase, &a.manifest.id)
                .cmp(&(b.manifest.loading_phase, &b.manifest.id))
        });
        list
    }

    pub fn set_enabled(
        &mut self,
        id: &str,
        enabled: bool,
    ) -> Result<Vec<String>, PluginRegistryError> {
        if !self.plugins.contains_key(id) {
            return Err(PluginRegistryError::UnknownPlugin(id.to_string()));
        }

        if enabled {
            let mut to_enable = BTreeSet::new();
            let mut stack = vec![id.to_string()];
            while let Some(current) = stack.pop() {
                let entry = self
                    .plugins
                    .get(&current)
                    .ok_or_else(|| PluginRegistryError::UnknownPlugin(current.clone()))?;
                for dep in &entry.manifest.dependencies {
                    if dep.optional {
                        continue;
                    }
                    let dep_entry = self.plugins.get(&dep.id).ok_or_else(|| {
                        PluginRegistryError::MissingDependency {
                            plugin: current.clone(),
                            dependency: dep.id.clone(),
                        }
                    })?;
                    if !dep_entry.enabled {
                        to_enable.insert(dep.id.clone());
                        if !to_enable.contains(&current) {
                            stack.push(dep.id.clone());
                        }
                    }
                }
                if !entry.enabled {
                    to_enable.insert(current);
                }
            }
            // Also traverse from newly queued disabled nodes whose deps were already pushed.
            // The stack walk above visits every required dependency of every visited node;
            // ensure transitive closure is complete by iterating until stable.
            loop {
                let snapshot: Vec<String> = to_enable.iter().cloned().collect();
                let before = to_enable.len();
                for node in snapshot {
                    for dep in &self.plugins[&node].manifest.dependencies {
                        if dep.optional {
                            continue;
                        }
                        let dep_entry = self.plugins.get(&dep.id).ok_or_else(|| {
                            PluginRegistryError::MissingDependency {
                                plugin: node.clone(),
                                dependency: dep.id.clone(),
                            }
                        })?;
                        if !dep_entry.enabled {
                            to_enable.insert(dep.id.clone());
                        }
                    }
                }
                if to_enable.len() == before {
                    break;
                }
            }

            for plugin_id in &to_enable {
                if let Some(p) = self.plugins.get_mut(plugin_id) {
                    p.enabled = true;
                }
            }
            Ok(to_enable.into_iter().collect())
        } else {
            let mut dependents: Vec<String> = self
                .plugins
                .values()
                .filter(|p| {
                    p.enabled
                        && p.manifest
                            .dependencies
                            .iter()
                            .any(|d| !d.optional && d.id == id)
                })
                .map(|p| p.manifest.id.clone())
                .collect();
            dependents.sort();
            if !dependents.is_empty() {
                return Err(PluginRegistryError::DependentStillEnabled {
                    plugin: id.to_string(),
                    dependents,
                });
            }
            if let Some(p) = self.plugins.get_mut(id) {
                p.enabled = false;
            }
            Ok(Vec::new())
        }
    }

    pub fn set_runtime_state(
        &mut self,
        id: &str,
        state: PluginRuntimeState,
    ) -> Result<(), PluginRegistryError> {
        match self.plugins.get_mut(id) {
            Some(p) => {
                p.state = state;
                Ok(())
            }
            None => Err(PluginRegistryError::UnknownPlugin(id.to_string())),
        }
    }

    pub fn resolve_load_order(&self) -> Result<Vec<String>, PluginRegistryError> {
        let enabled: BTreeSet<&String> = self
            .plugins
            .values()
            .filter(|p| p.enabled)
            .map(|p| &p.manifest.id)
            .collect();

        let mut indegree: BTreeMap<String, usize> =
            enabled.iter().map(|id| ((*id).clone(), 0)).collect();
        let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();

        for id in &enabled {
            let manifest = &self.plugins[*id].manifest;
            for dep in &manifest.dependencies {
                if dep.optional {
                    if enabled.contains(&dep.id) {
                        *indegree.get_mut(&manifest.id).unwrap() += 1;
                        dependents
                            .entry(dep.id.clone())
                            .or_default()
                            .push(manifest.id.clone());
                    }
                } else {
                    let dep_entry = self.plugins.get(&dep.id);
                    match dep_entry {
                        Some(e) if e.enabled => {
                            *indegree.get_mut(&manifest.id).unwrap() += 1;
                            dependents
                                .entry(dep.id.clone())
                                .or_default()
                                .push(manifest.id.clone());
                        }
                        _ => {
                            return Err(PluginRegistryError::MissingDependency {
                                plugin: manifest.id.clone(),
                                dependency: dep.id.clone(),
                            });
                        }
                    }
                }
            }
        }

        let mut heap: BinaryHeap<Reverse<(LoadingPhase, String)>> = BinaryHeap::new();
        for id in &enabled {
            if indegree[*id] == 0 {
                let phase = self.plugins[*id].manifest.loading_phase;
                heap.push(Reverse((phase, (*id).clone())));
            }
        }

        let mut order = Vec::with_capacity(enabled.len());
        while let Some(Reverse((_, current))) = heap.pop() {
            if let Some(deps) = dependents.get(&current) {
                for d in deps {
                    if let Some(deg) = indegree.get_mut(d) {
                        *deg -= 1;
                        if *deg == 0 {
                            let phase = self.plugins[d.as_str()].manifest.loading_phase;
                            heap.push(Reverse((phase, d.clone())));
                        }
                    }
                }
            }
            order.push(current);
        }

        if order.len() != enabled.len() {
            let remaining: Vec<String> = indegree
                .into_iter()
                .filter(|(_, deg)| *deg > 0)
                .map(|(id, _)| id)
                .collect();
            return Err(PluginRegistryError::CyclicDependency(remaining));
        }

        Ok(order)
    }

    pub fn to_json_summary(&self) -> String {
        fn jstr(s: &str) -> String {
            let mut out = String::from("\"");
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    '\u{08}' => out.push_str("\\b"),
                    '\u{0c}' => out.push_str("\\f"),
                    c if (c as u32) < 0x20 => {
                        out.push_str(&format!("\\u{:04x}", c as u32));
                    }
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }

        let items: Vec<String> = self
            .list()
            .into_iter()
            .map(|p| {
                let m = &p.manifest;
                let state_str = match &p.state {
                    PluginRuntimeState::Unloaded => jstr("Unloaded"),
                    PluginRuntimeState::Loaded => jstr("Loaded"),
                    PluginRuntimeState::Failed(msg) => jstr(&format!("Failed({msg})")),
                };
                let dylib = match &m.dylib_stem {
                    Some(stem) => jstr(stem),
                    None => "null".to_string(),
                };
                let deps: Vec<String> = m
                    .dependencies
                    .iter()
                    .map(|d| {
                        format!(
                            "{{\"id\":{},\"optional\":{}}}",
                            jstr(&d.id),
                            d.optional
                        )
                    })
                    .collect();
                format!(
                    "{{\"id\":{},\"display_name\":{},\"version\":{},\"category\":{},\"loading_phase\":{},\"enabled\":{},\"hot_reloadable\":{},\"state\":{},\"dylib_stem\":{},\"dependencies\":[{}]}}",
                    jstr(&m.id),
                    jstr(&m.display_name),
                    jstr(&m.version),
                    jstr(m.category.as_str()),
                    jstr(m.loading_phase.as_str()),
                    p.enabled,
                    m.hot_reloadable,
                    state_str,
                    dylib,
                    deps.join(",")
                )
            })
            .collect();
        format!("[{}]", items.join(","))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn base_manifest(id: &str) -> PluginManifest {
        PluginManifest {
            schema_version: PLUGIN_MANIFEST_SCHEMA_VERSION,
            id: id.to_string(),
            display_name: format!("Plugin {id}"),
            version: "1.2.3".to_string(),
            category: PluginCategory::Runtime,
            loading_phase: LoadingPhase::Default,
            enabled_by_default: true,
            can_contain_content: false,
            hot_reloadable: true,
            abi_version: SUPPORTED_PLUGIN_ABI_VERSION,
            dylib_stem: Some(format!("plugin_{id}")),
            dependencies: Vec::new(),
            author: "Tester".to_string(),
            description: "Test plugin".to_string(),
        }
    }

    fn dep(id: &str, optional: bool) -> PluginDependency {
        PluginDependency {
            id: id.to_string(),
            optional,
        }
    }

    #[test]
    fn ron_roundtrip_escaping_comments_and_deps() {
        let mut m = base_manifest("physics_core");
        m.display_name = "Physics \"Core\"\n\tLine2 \\ slash \u{4f60}\u{597d}".to_string();
        m.description = "Uses // not a comment inside string".to_string();
        m.dependencies = vec![dep("math", false), dep("audio", true)];
        let ron = m.to_ron_string();
        let commented = format!("// leading comment\n{ron}// trailing comment\n");
        let parsed = PluginManifest::from_ron_str(&commented).unwrap();
        assert_eq!(parsed, m);
    }

    #[test]
    fn ron_roundtrip_content_only_and_inline_comments() {
        let mut m = base_manifest("content_pack");
        m.category = PluginCategory::ContentOnly;
        m.dylib_stem = None;
        m.can_contain_content = true;
        m.hot_reloadable = false;
        m.loading_phase = LoadingPhase::PostEngineInit;
        let ron = m.to_ron_string().replace(
            "schema_version: 1,",
            "schema_version: 1, // schema version\n",
        );
        let parsed = PluginManifest::from_ron_str(&ron).unwrap();
        assert_eq!(parsed, m);
        assert_eq!(parsed.dylib_stem, None);
        assert_eq!(
            PluginCategory::from_str_name(parsed.category.as_str()),
            Some(PluginCategory::ContentOnly)
        );
        assert_eq!(
            LoadingPhase::from_str_name(parsed.loading_phase.as_str()),
            Some(LoadingPhase::PostEngineInit)
        );
    }

    #[test]
    fn validation_rejects_bad_schema_abi_and_fields() {
        let mut m = base_manifest("bad");
        m.schema_version = 2;
        assert_eq!(
            m.validate(),
            Err(PluginRegistryError::UnsupportedSchema(2))
        );

        let mut m = base_manifest("bad");
        m.abi_version = 99;
        assert!(matches!(
            m.validate(),
            Err(PluginRegistryError::AbiMismatch { found: 99, expected: 1, .. })
        ));

        for bad_id in ["", "Upper", "has space", "bad.id", "插件"] {
            let mut m = base_manifest("ok");
            m.id = bad_id.to_string();
            assert!(matches!(
                m.validate(),
                Err(PluginRegistryError::Validation(_))
            ));
        }

        let mut m = base_manifest("selfy");
        m.dependencies.push(dep("selfy", false));
        assert!(m.validate().is_err());

        let mut m = base_manifest("dupdep");
        m.dependencies = vec![dep("x", false), dep("x", true)];
        assert!(m.validate().is_err());

        let mut m = base_manifest("c_only");
        m.category = PluginCategory::ContentOnly;
        m.dylib_stem = Some("lib_c_only".into());
        assert!(m.validate().is_err());

        let mut m = base_manifest("empty_v");
        m.version = String::new();
        assert!(m.validate().is_err());
        m.version = "1.0.0".into();
        m.display_name = "  ".into();
        assert!(m.validate().is_err());
    }

    #[test]
    fn load_order_respects_phases_and_cross_phase_deps() {
        let mut r = PluginRegistry::new();
        let mut a = base_manifest("a_early");
        a.loading_phase = LoadingPhase::EarliestPossible;
        let mut b = base_manifest("b_default");
        b.loading_phase = LoadingPhase::Default;
        b.dependencies = vec![dep("z_post", false)];
        let mut z = base_manifest("z_post");
        z.loading_phase = LoadingPhase::PostDefault;
        r.register(a, None).unwrap();
        r.register(b, None).unwrap();
        r.register(z, None).unwrap();

        let order = r.resolve_load_order().unwrap();
        assert_eq!(
            order,
            vec!["a_early".to_string(), "z_post".to_string(), "b_default".to_string()]
        );

        // Chain c -> b -> a where c is EarliestPossible.
        let mut r2 = PluginRegistry::new();
        let mut a2 = base_manifest("aa");
        a2.loading_phase = LoadingPhase::PostEngineInit;
        a2.dependencies = vec![dep("bb", false)];
        let mut b2 = base_manifest("bb");
        b2.loading_phase = LoadingPhase::PreDefault;
        b2.dependencies = vec![dep("cc", false)];
        let mut c2 = base_manifest("cc");
        c2.loading_phase = LoadingPhase::PostEngineInit;
        r2.register(a2, None).unwrap();
        r2.register(b2, None).unwrap();
        r2.register(c2, None).unwrap();
        assert_eq!(r2.resolve_load_order().unwrap(), vec!["cc", "bb", "aa"]);
    }

    #[test]
    fn cycle_detection_reports_cyclic_dependency() {
        let mut r = PluginRegistry::new();
        let mut a = base_manifest("a");
        a.dependencies = vec![dep("b", false)];
        let mut b = base_manifest("b");
        b.dependencies = vec![dep("a", false)];
        r.register(a, None).unwrap();
        r.register(b, None).unwrap();
        match r.resolve_load_order() {
            Err(PluginRegistryError::CyclicDependency(ids)) => {
                assert_eq!(ids, vec!["a".to_string(), "b".to_string()]);
            }
            other => panic!("expected CyclicDependency, got {other:?}"),
        }
    }

    #[test]
    fn optional_deps_missing_disabled_and_enabled_order() {
        let mut r = PluginRegistry::new();
        let mut main = base_manifest("main");
        main.dependencies = vec![dep("opt_missing", true), dep("opt_off", true), dep("opt_on", true)];
        let mut opt_off = base_manifest("opt_off");
        opt_off.enabled_by_default = false;
        let opt_on = base_manifest("opt_on");
        r.register(main, None).unwrap();
        r.register(opt_off, None).unwrap();
        r.register(opt_on, None).unwrap();

        let order = r.resolve_load_order().unwrap();
        assert!(!order.contains(&"opt_off".to_string()));
        assert!(!order.contains(&"opt_missing".to_string()));
        let pos_on = order.iter().position(|x| x == "opt_on").unwrap();
        let pos_main = order.iter().position(|x| x == "main").unwrap();
        assert!(pos_on < pos_main);
    }

    #[test]
    fn set_enabled_transitive_and_disable_rejection() {
        let mut r = PluginRegistry::new();
        let mut a = base_manifest("a");
        a.enabled_by_default = false;
        a.dependencies = vec![dep("b", false)];
        let mut b = base_manifest("b");
        b.enabled_by_default = false;
        b.dependencies = vec![dep("c", false)];
        let mut c = base_manifest("c");
        c.enabled_by_default = false;
        r.register(a, None).unwrap();
        r.register(b, None).unwrap();
        r.register(c, None).unwrap();

        let mut enabled = r.set_enabled("a", true).unwrap();
        enabled.sort();
        assert_eq!(enabled, vec!["a", "b", "c"]);
        assert!(r.get("a").unwrap().enabled);
        assert!(r.get("b").unwrap().enabled);
        assert!(r.get("c").unwrap().enabled);

        match r.set_enabled("b", false) {
            Err(PluginRegistryError::DependentStillEnabled { plugin, dependents }) => {
                assert_eq!(plugin, "b");
                assert_eq!(dependents, vec!["a"]);
            }
            other => panic!("expected DependentStillEnabled, got {other:?}"),
        }
        // Disabling leaf c fails due to b, disabling a then c works.
        assert!(r.set_enabled("c", false).is_err());
        r.set_enabled("a", false).unwrap();
        r.set_enabled("b", false).unwrap();
        assert!(!r.get("b").unwrap().enabled);
    }

    #[test]
    fn discover_dir_nested_ignores_and_deterministic_sort() {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let unique = format!(
            "plugin_reg_test_{}_{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let root = std::env::temp_dir().join(unique);
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("plugins/p1")).unwrap();
        fs::create_dir_all(root.join("plugins/p2")).unwrap();
        fs::create_dir_all(root.join("target/nested")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();

        let mut m_a = base_manifest("alpha");
        m_a.enabled_by_default = false;
        let m_b = base_manifest("beta");
        fs::write(
            root.join("plugins/p2/beta.plugin.ron"),
            m_b.to_ron_string(),
        )
        .unwrap();
        fs::write(
            root.join("plugins/p1/alpha.plugin.ron"),
            m_a.to_ron_string(),
        )
        .unwrap();
        fs::write(
            root.join("target/nested/gamma.plugin.ron"),
            base_manifest("gamma").to_ron_string(),
        )
        .unwrap();
        fs::write(
            root.join(".git/delta.plugin.ron"),
            base_manifest("delta").to_ron_string(),
        )
        .unwrap();
        fs::write(root.join("plugins/p1/ignored.uplugin"), "{}").unwrap();

        let mut r = PluginRegistry::new();
        let ids = r.discover_dir(&root).unwrap();
        assert_eq!(ids, vec!["alpha".to_string(), "beta".to_string()]);
        assert!(r.get("gamma").is_none());
        assert!(r.get("delta").is_none());
        assert_eq!(
            r.get("alpha").unwrap().manifest_path.as_deref(),
            Some(root.join("plugins/p1/alpha.plugin.ron").as_path())
        );
        assert!(!r.get("alpha").unwrap().enabled);

        // Re-discovering into the same registry reports DuplicatePlugin; fresh registry is deterministic.
        let mut r2 = PluginRegistry::new();
        assert_eq!(r2.discover_dir(&root).unwrap(), ids);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn json_summary_well_formed_and_metadata() {
        let mut r = PluginRegistry::new();
        let mut m = base_manifest("json_plug");
        m.display_name = "Json \"Quoted\"\nName".into();
        m.dependencies = vec![dep("other", true)];
        m.category = PluginCategory::ContentOnly;
        m.dylib_stem = None;
        r.register(m, None).unwrap();
        r.set_runtime_state("json_plug", PluginRuntimeState::Loaded).unwrap();

        let json = r.to_json_summary();
        assert!(json.starts_with('[') && json.ends_with(']'));
        for key in [
            "\"id\":\"json_plug\"",
            "\"version\":\"1.2.3\"",
            "\"category\":\"ContentOnly\"",
            "\"loading_phase\":\"Default\"",
            "\"enabled\":true",
            "\"hot_reloadable\":true",
            "\"state\":\"Loaded\"",
            "\"dylib_stem\":null",
            "\"dependencies\":[{\"id\":\"other\",\"optional\":true}]",
            "\\\"Quoted\\\"\\nName",
        ] {
            assert!(json.contains(key), "missing {key} in {json}");
        }

        // Brute balance check outside strings for well-formedness sanity.
        let mut depth = 0i32;
        let mut in_str = false;
        let mut escaped = false;
        for c in json.chars() {
            if in_str {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    in_str = false;
                }
            } else {
                match c {
                    '"' => in_str = true,
                    '{' | '[' => depth += 1,
                    '}' | ']' => depth -= 1,
                    _ => {}
                }
                assert!(depth >= 0);
            }
        }
        assert_eq!(depth, 0);
        assert!(!in_str);
    }

    #[test]
    fn registry_errors_duplicate_unknown_missing_dep_and_error_display() {
        let mut r = PluginRegistry::new();
        r.register(base_manifest("one"), None).unwrap();
        assert_eq!(
            r.register(base_manifest("one"), None),
            Err(PluginRegistryError::DuplicatePlugin("one".into()))
        );
        assert_eq!(
            r.set_enabled("ghost", true),
            Err(PluginRegistryError::UnknownPlugin("ghost".into()))
        );
        assert_eq!(
            r.set_runtime_state("ghost", PluginRuntimeState::Loaded),
            Err(PluginRegistryError::UnknownPlugin("ghost".into()))
        );

        let mut dep_m = base_manifest("needy");
        dep_m.dependencies = vec![dep("absent", false)];
        r.register(dep_m, None).unwrap();
        assert_eq!(
            r.resolve_load_order(),
            Err(PluginRegistryError::MissingDependency {
                plugin: "needy".into(),
                dependency: "absent".into()
            })
        );
        assert!(PluginRegistryError::DuplicatePlugin("x".into()).to_string().contains('x'));

        let err: Box<dyn std::error::Error> =
            Box::new(PluginRegistryError::UnsupportedSchema(9));
        assert!(err.to_string().contains('9'));
    }

    #[test]
    fn list_sorted_by_phase_and_id() {
        let mut r = PluginRegistry::new();
        let mut z = base_manifest("zz");
        z.loading_phase = LoadingPhase::EarliestPossible;
        let mut a = base_manifest("aa");
        a.loading_phase = LoadingPhase::EarliestPossible;
        r.register(z, None).unwrap();
        r.register(a, None).unwrap();
        let list = r.list();
        assert_eq!(list[0].manifest.id, "aa");
        assert_eq!(list[1].manifest.id, "zz");
    }
}
