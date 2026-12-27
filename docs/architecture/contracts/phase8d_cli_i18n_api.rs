//! Phase 8D CLI and Phase 8E i18n pure-std API contracts.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(i32)]
pub enum CliExitCode {
    Ok = 0,
    Usage = 2,
    Engine = 3,
    Io = 4,
}

impl CliExitCode {
    pub const fn code(self) -> i32 {
        self as i32
    }

    pub const fn is_success(self) -> bool {
        matches!(self, Self::Ok)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputFormat {
    #[default]
    Text,
    Json,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocaleId {
    ZhCn,
    EnUs,
    Custom(String),
}

impl LocaleId {
    pub fn from_tag(tag: &str) -> Self {
        match tag {
            "zh-CN" => Self::ZhCn,
            "en-US" => Self::EnUs,
            other => Self::Custom(other.to_owned()),
        }
    }

    pub fn as_tag(&self) -> &str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
            Self::Custom(tag) => tag.as_str(),
        }
    }

    fn parse_cli(value: &str) -> Result<Self, CliParseError> {
        match value {
            "zh-CN" => Ok(Self::ZhCn),
            "en-US" => Ok(Self::EnUs),
            _ => Err(CliParseError::InvalidValue {
                field: "--lang".to_owned(),
                value: value.to_owned(),
                expected: "zh-CN or en-US".to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectTemplate {
    Empty3d,
    StarterDemo,
    PhysicsPlayground,
}

impl ProjectTemplate {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Empty3d => "empty_3d",
            Self::StarterDemo => "starter_demo",
            Self::PhysicsPlayground => "physics_playground",
        }
    }

    fn parse(value: &str) -> Result<Self, CliParseError> {
        match value {
            "empty_3d" => Ok(Self::Empty3d),
            "starter_demo" => Ok(Self::StarterDemo),
            "physics_playground" => Ok(Self::PhysicsPlayground),
            _ => Err(CliParseError::InvalidValue {
                field: "--template".to_owned(),
                value: value.to_owned(),
                expected: "empty_3d, starter_demo, or physics_playground".to_owned(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    ProjectNew {
        name: String,
        template: ProjectTemplate,
        dir: PathBuf,
    },
    ProjectInfo {
        dir: PathBuf,
    },
    SceneValidate {
        scene: PathBuf,
    },
    SceneInspect {
        scene: PathBuf,
    },
    AssetCheck {
        assets_dir: PathBuf,
    },
    AssetReload {
        relative_path: PathBuf,
        pipe: String,
    },
    Capture {
        scene: PathBuf,
        out: PathBuf,
        width: u32,
        height: u32,
    },
    McpServe {
        project_root: PathBuf,
        pipe: Option<String>,
    },
    Doctor,
}

impl CliCommand {
    pub const fn name(&self) -> &'static str {
        match self {
            Self::ProjectNew { .. } => "project.new",
            Self::ProjectInfo { .. } => "project.info",
            Self::SceneValidate { .. } => "scene.validate",
            Self::SceneInspect { .. } => "scene.inspect",
            Self::AssetCheck { .. } => "asset.check",
            Self::AssetReload { .. } => "asset.reload",
            Self::Capture { .. } => "capture",
            Self::McpServe { .. } => "mcp.serve",
            Self::Doctor => "doctor",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliGlobalFlags {
    pub format: OutputFormat,
    pub lang: LocaleId,
}

impl Default for CliGlobalFlags {
    fn default() -> Self {
        Self {
            format: OutputFormat::Text,
            lang: LocaleId::ZhCn,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliInvocation {
    pub global: CliGlobalFlags,
    pub command: CliCommand,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliParseError {
    MissingCommand,
    UnknownCommand(String),
    MissingArgument(&'static str),
    InvalidValue {
        field: String,
        value: String,
        expected: String,
    },
    UnexpectedArgument(String),
    PathJailViolation(String),
}

impl CliParseError {
    pub const fn exit_code(&self) -> CliExitCode {
        CliExitCode::Usage
    }
}

impl fmt::Display for CliParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingCommand => write!(f, "missing subcommand"),
            Self::UnknownCommand(cmd) => write!(f, "unknown subcommand: {cmd}"),
            Self::MissingArgument(arg) => write!(f, "missing required argument: {arg}"),
            Self::InvalidValue {
                field,
                value,
                expected,
            } => write!(f, "invalid {field} value '{value}'; expected {expected}"),
            Self::UnexpectedArgument(arg) => write!(f, "unexpected argument: {arg}"),
            Self::PathJailViolation(path) => {
                write!(f, "path escapes allowed root (path-jail): {path}")
            }
        }
    }
}

impl std::error::Error for CliParseError {}

fn is_relative_jail_safe(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path.components().all(|component| {
            matches!(component, Component::Normal(_) | Component::CurDir)
        })
}

fn require_jail_relative(value: &str, field: &str) -> Result<PathBuf, CliParseError> {
    let path = PathBuf::from(value);
    if !is_relative_jail_safe(&path) {
        return Err(CliParseError::PathJailViolation(format!("{field}={value}")));
    }
    Ok(path)
}

fn require_nonempty(value: &str, field: &'static str) -> Result<String, CliParseError> {
    if value.trim().is_empty() || value.starts_with("--") {
        return Err(CliParseError::MissingArgument(field));
    }
    Ok(value.to_owned())
}

fn require_project_name(value: &str) -> Result<String, CliParseError> {
    let name = require_nonempty(value, "<name>")?;
    if name == "." || name == ".." || name.contains('/') || name.contains('\\') {
        return Err(CliParseError::InvalidValue {
            field: "<name>".to_owned(),
            value: name,
            expected: "a single path-safe project name".to_owned(),
        });
    }
    Ok(name)
}

fn require_path(value: &str, field: &'static str) -> Result<PathBuf, CliParseError> {
    require_nonempty(value, field).map(PathBuf::from)
}

fn parse_options(
    args: &[&str],
    allowed: &[&str],
) -> Result<BTreeMap<String, String>, CliParseError> {
    let mut options = BTreeMap::new();
    let mut index = 0;
    while index < args.len() {
        let flag = args[index];
        if !allowed.contains(&flag) {
            return Err(CliParseError::UnexpectedArgument(flag.to_owned()));
        }
        let value = args
            .get(index + 1)
            .ok_or(CliParseError::MissingArgument("option value"))?;
        let value = require_nonempty(value, "option value")?;
        if options.insert(flag.to_owned(), value).is_some() {
            return Err(CliParseError::UnexpectedArgument(format!(
                "duplicate option {flag}"
            )));
        }
        index += 2;
    }
    Ok(options)
}

fn required_option(
    options: &mut BTreeMap<String, String>,
    flag: &'static str,
) -> Result<String, CliParseError> {
    options
        .remove(flag)
        .ok_or(CliParseError::MissingArgument(flag))
}

fn parse_dimension(value: &str, flag: &str) -> Result<u32, CliParseError> {
    let parsed = value.parse::<u32>().map_err(|_| CliParseError::InvalidValue {
        field: flag.to_owned(),
        value: value.to_owned(),
        expected: "positive integer (1..=8192)".to_owned(),
    })?;
    if !(1..=8192).contains(&parsed) {
        return Err(CliParseError::InvalidValue {
            field: flag.to_owned(),
            value: value.to_owned(),
            expected: "positive integer (1..=8192)".to_owned(),
        });
    }
    Ok(parsed)
}

fn positional<'a>(args: &[&'a str], index: usize, label: &'static str) -> Result<&'a str, CliParseError> {
    args.get(index)
        .copied()
        .filter(|value| !value.starts_with("--"))
        .ok_or(CliParseError::MissingArgument(label))
}

pub fn parse_cli_args(args: &[&str]) -> Result<CliInvocation, CliParseError> {
    let mut global = CliGlobalFlags::default();
    let mut rest = Vec::with_capacity(args.len());
    let mut index = 0;
    while index < args.len() {
        match args[index] {
            "--json" => {
                global.format = OutputFormat::Json;
                index += 1;
            }
            "--lang" => {
                let tag = args.get(index + 1).ok_or(CliParseError::MissingArgument("--lang"))?;
                global.lang = LocaleId::parse_cli(tag)?;
                index += 2;
            }
            token => {
                rest.push(token);
                index += 1;
            }
        }
    }

    let group = *rest.first().ok_or(CliParseError::MissingCommand)?;
    let command = match group {
        "project" => {
            let action = *rest.get(1).ok_or(CliParseError::MissingCommand)?;
            let tail = &rest[2..];
            match action {
                "new" => {
                    let name = require_project_name(positional(tail, 0, "<name>")?)?;
                    let mut opts = parse_options(tail.get(1..).unwrap_or(&[]), &["--template", "--dir"])?;
                    let template_value = required_option(&mut opts, "--template")?;
                    let dir_value = required_option(&mut opts, "--dir")?;
                    CliCommand::ProjectNew {
                        name,
                        template: ProjectTemplate::parse(&template_value)?,
                        dir: require_path(&dir_value, "--dir")?,
                    }
                }
                "info" => {
                    let dir = require_path(positional(tail, 0, "<dir>")?, "<dir>")?;
                    if tail.len() != 1 {
                        return Err(CliParseError::UnexpectedArgument(tail[1].to_owned()));
                    }
                    CliCommand::ProjectInfo { dir }
                }
                _ => return Err(CliParseError::UnknownCommand(format!("project {action}"))),
            }
        }
        "scene" => {
            let action = *rest.get(1).ok_or(CliParseError::MissingCommand)?;
            let tail = &rest[2..];
            let scene = require_path(positional(tail, 0, "<scene.ron>")?, "<scene.ron>")?;
            if tail.len() != 1 {
                return Err(CliParseError::UnexpectedArgument(tail[1].to_owned()));
            }
            match action {
                "validate" => CliCommand::SceneValidate { scene },
                "inspect" => CliCommand::SceneInspect { scene },
                _ => return Err(CliParseError::UnknownCommand(format!("scene {action}"))),
            }
        }
        "asset" => {
            let action = *rest.get(1).ok_or(CliParseError::MissingCommand)?;
            let tail = &rest[2..];
            match action {
                "check" => {
                    let assets_dir = require_path(positional(tail, 0, "<assets_dir>")?, "<assets_dir>")?;
                    if tail.len() != 1 {
                        return Err(CliParseError::UnexpectedArgument(tail[1].to_owned()));
                    }
                    CliCommand::AssetCheck { assets_dir }
                }
                "reload" => {
                    let rel = positional(tail, 0, "<relative_path>")?;
                    let relative_path = require_jail_relative(rel, "<relative_path>")?;
                    let mut opts = parse_options(tail.get(1..).unwrap_or(&[]), &["--pipe"])?;
                    let pipe = required_option(&mut opts, "--pipe")?;
                    if pipe.trim().is_empty() || pipe.contains("..") {
                        return Err(CliParseError::InvalidValue {
                            field: "--pipe".to_owned(),
                            value: pipe,
                            expected: "non-empty pipe name without traversal segments".to_owned(),
                        });
                    }
                    CliCommand::AssetReload {
                        relative_path,
                        pipe,
                    }
                }
                _ => return Err(CliParseError::UnknownCommand(format!("asset {action}"))),
            }
        }
        "capture" => {
            let scene = require_path(positional(&rest, 1, "<scene.ron>")?, "<scene.ron>")?;
            let mut opts = parse_options(&rest[2..], &["--out", "--width", "--height"])?;
            let out_value = required_option(&mut opts, "--out")?;
            let width_value = required_option(&mut opts, "--width")?;
            let height_value = required_option(&mut opts, "--height")?;
            CliCommand::Capture {
                scene,
                out: require_path(&out_value, "--out")?,
                width: parse_dimension(&width_value, "--width")?,
                height: parse_dimension(&height_value, "--height")?,
            }
        }
        "mcp" => {
            let action = *rest.get(1).ok_or(CliParseError::MissingCommand)?;
            if action != "serve" {
                return Err(CliParseError::UnknownCommand(format!("mcp {action}")));
            }
            let mut opts = parse_options(&rest[2..], &["--project-root", "--pipe"])?;
            let root = required_option(&mut opts, "--project-root")?;
            let pipe = opts.remove("--pipe");
            if pipe.as_deref().is_some_and(|p| p.trim().is_empty() || p.contains("..")) {
                return Err(CliParseError::InvalidValue {
                    field: "--pipe".to_owned(),
                    value: pipe.unwrap_or_default(),
                    expected: "non-empty pipe name without traversal segments".to_owned(),
                });
            }
            CliCommand::McpServe {
                project_root: require_path(&root, "--project-root")?,
                pipe,
            }
        }
        "doctor" => {
            if rest.len() != 1 {
                return Err(CliParseError::UnexpectedArgument(rest[1].to_owned()));
            }
            CliCommand::Doctor
        }
        other => return Err(CliParseError::UnknownCommand(other.to_owned())),
    };

    Ok(CliInvocation { global, command })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliEnvelope {
    pub ok: bool,
    pub code: i32,
    pub command: String,
    /// Pre-encoded JSON value for `data`; `None` serializes as JSON null.
    pub data: Option<String>,
    pub error: Option<String>,
}

impl CliEnvelope {
    pub fn success(command: impl Into<String>, data_json: impl Into<String>) -> Self {
        Self {
            ok: true,
            code: CliExitCode::Ok.code(),
            command: command.into(),
            data: Some(data_json.into()),
            error: None,
        }
    }

    pub fn failure(
        command: impl Into<String>,
        exit: CliExitCode,
        error: impl Into<String>,
    ) -> Self {
        debug_assert_ne!(exit, CliExitCode::Ok);
        Self {
            ok: false,
            code: exit.code(),
            command: command.into(),
            data: None,
            error: Some(error.into()),
        }
    }

    pub fn to_json(&self) -> String {
        let data = self.data.as_deref().unwrap_or("null");
        let error = self
            .error
            .as_deref()
            .map(|message| format!("\"{}\"", json_escape(message)))
            .unwrap_or_else(|| "null".to_owned());
        format!(
            "{{\"ok\":{},\"code\":{},\"command\":\"{}\",\"data\":{data},\"error\":{error}}}",
            self.ok,
            self.code,
            json_escape(&self.command)
        )
    }
}

fn json_escape(input: &str) -> String {
    let mut escaped = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '\n' => escaped.push_str("\\n"),
            '\r' => escaped.push_str("\\r"),
            '\t' => escaped.push_str("\\t"),
            ch if ch.is_control() => {
                use std::fmt::Write;
                let _ = write!(escaped, "\\u{:04x}", u32::from(ch));
            }
            ch => escaped.push(ch),
        }
    }
    escaped
}

pub trait CliExecutorApi {
    fn execute(&self, invocation: &CliInvocation) -> CliEnvelope;
}

macro_rules! define_msg_keys {
    ($($variant:ident => $id:literal),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum MsgKey {
            $($variant),+
        }

        impl MsgKey {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];

            pub const fn as_id(self) -> &'static str {
                match self {
                    $(Self::$variant => $id),+
                }
            }
        }
    };
}

define_msg_keys! {
    ProjectHubTitle => "project_hub.title",
    ProjectHubNew => "project_hub.new",
    ProjectHubOpen => "project_hub.open",
    ProjectHubRecent => "project_hub.recent",
    ProjectHubEmpty => "project_hub.empty",
    ProjectHubTemplateEmpty3d => "project_hub.template.empty_3d",
    ProjectHubTemplateStarterDemo => "project_hub.template.starter_demo",
    ProjectHubTemplatePhysicsPlayground => "project_hub.template.physics_playground",
    MenuFile => "menu.file",
    MenuEdit => "menu.edit",
    MenuView => "menu.view",
    MenuWindow => "menu.window",
    MenuHelp => "menu.help",
    MenuLanguage => "menu.language",
    ToolbarPlay => "toolbar.play",
    ToolbarPause => "toolbar.pause",
    ToolbarStop => "toolbar.stop",
    ToolbarSave => "toolbar.save",
    ToolbarUndo => "toolbar.undo",
    ToolbarRedo => "toolbar.redo",
    ViewportSelect => "viewport.select",
    ViewportMove => "viewport.move",
    ViewportRotate => "viewport.rotate",
    ViewportScale => "viewport.scale",
    ViewportPerspective => "viewport.perspective",
    ViewportFps => "viewport.fps",
    OutlinerTitle => "outliner.title",
    OutlinerSearch => "outliner.search",
    OutlinerAddEntity => "outliner.add_entity",
    OutlinerRename => "outliner.rename",
    DetailsTitle => "details.title",
    DetailsTransform => "details.transform",
    DetailsPosition => "details.position",
    DetailsRotation => "details.rotation",
    DetailsScale => "details.scale",
    DetailsAddComponent => "details.add_component",
    DetailsNoSelection => "details.no_selection",
    ContentBrowserTitle => "content_browser.title",
    ContentBrowserImport => "content_browser.import",
    ContentBrowserRefresh => "content_browser.refresh",
    ContentBrowserSearch => "content_browser.search",
    ContentBrowserEmpty => "content_browser.empty",
    ErrorProjectNotFound => "error.project_not_found",
    ErrorSceneInvalid => "error.scene_invalid",
    ErrorAssetMissing => "error.asset_missing",
    ErrorRenderDevice => "error.render_device",
    ErrorIo => "error.io",
    ErrorLocalePack => "error.locale_pack",
    CliHelpSummary => "cli.help.summary",
    CliHelpUsage => "cli.help.usage",
    CliHelpJson => "cli.help.json",
    CliHelpLang => "cli.help.lang",
    CliHelpExitCodes => "cli.help.exit_codes",
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct I18nBundle {
    pub locale: LocaleId,
    entries: BTreeMap<String, String>,
}

impl I18nBundle {
    pub fn new(locale: LocaleId) -> Self {
        Self {
            locale,
            entries: BTreeMap::new(),
        }
    }

    pub fn from_pairs(locale: LocaleId, pairs: &[(&str, &str)]) -> Self {
        let mut bundle = Self::new(locale);
        for (key, value) in pairs {
            bundle.insert_id(*key, *value);
        }
        bundle
    }

    pub fn insert(&mut self, key: MsgKey, value: impl Into<String>) {
        self.insert_id(key.as_id(), value);
    }

    pub fn insert_id(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.entries.insert(key.into(), value.into());
    }

    pub fn remove(&mut self, key: MsgKey) -> Option<String> {
        self.entries.remove(key.as_id())
    }

    pub fn get_id(&self, id: &str) -> Option<&str> {
        self.entries.get(id).map(String::as_str).filter(|s| !s.trim().is_empty())
    }

    pub fn get(&self, key: MsgKey) -> Option<&str> {
        self.get_id(key.as_id())
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn builtin_zh_pairs() -> Vec<(&'static str, &'static str)> {
    use MsgKey::*;
    let entries: &[(MsgKey, &str)] = &[
        (ProjectHubTitle, "项目中心"), (ProjectHubNew, "新建项目"), (ProjectHubOpen, "打开项目"),
        (ProjectHubRecent, "最近项目"), (ProjectHubEmpty, "暂无项目，请新建或打开项目"),
        (ProjectHubTemplateEmpty3d, "空 3D 模板"), (ProjectHubTemplateStarterDemo, "入门示例"),
        (ProjectHubTemplatePhysicsPlayground, "物理实验场"), (MenuFile, "文件"), (MenuEdit, "编辑"),
        (MenuView, "视图"), (MenuWindow, "窗口"), (MenuHelp, "帮助"), (MenuLanguage, "语言 / Language"),
        (ToolbarPlay, "运行"), (ToolbarPause, "暂停"), (ToolbarStop, "停止"), (ToolbarSave, "保存"),
        (ToolbarUndo, "撤销"), (ToolbarRedo, "重做"), (ViewportSelect, "选择"), (ViewportMove, "移动"),
        (ViewportRotate, "旋转"), (ViewportScale, "缩放"), (ViewportPerspective, "透视视图"),
        (ViewportFps, "{ms} 毫秒 ({count} 帧)"), (OutlinerTitle, "大纲"), (OutlinerSearch, "搜索实体"),
        (OutlinerAddEntity, "添加实体"), (OutlinerRename, "重命名"), (DetailsTitle, "细节"),
        (DetailsTransform, "变换"), (DetailsPosition, "位置"), (DetailsRotation, "旋转"),
        (DetailsScale, "缩放"), (DetailsAddComponent, "添加组件"), (DetailsNoSelection, "未选择实体"),
        (ContentBrowserTitle, "内容浏览器"), (ContentBrowserImport, "导入资源"),
        (ContentBrowserRefresh, "刷新"), (ContentBrowserSearch, "搜索资源"),
        (ContentBrowserEmpty, "目录为空"), (ErrorProjectNotFound, "找不到项目：{name}"),
        (ErrorSceneInvalid, "场景校验失败：{name}"), (ErrorAssetMissing, "资源缺失：{name}"),
        (ErrorRenderDevice, "图形设备错误：{name}"), (ErrorIo, "文件读写失败：{name}"),
        (ErrorLocalePack, "语言包加载失败：{name}"), (CliHelpSummary, "09-engine 原生命令行工具"),
        (CliHelpUsage, "用法：09-engine <命令> [--json] [--lang zh-CN|en-US]"),
        (CliHelpJson, "--json 输出机器可读 JSON"), (CliHelpLang, "设置界面与消息语言"),
        (CliHelpExitCodes, "退出码：0 成功，2 参数错误，3 引擎错误，4 IO 错误"),
    ];
    entries.iter().map(|(k, v)| (k.as_id(), *v)).collect()
}

fn builtin_en_pairs() -> Vec<(&'static str, &'static str)> {
    use MsgKey::*;
    let entries: &[(MsgKey, &str)] = &[
        (ProjectHubTitle, "Project Hub"), (ProjectHubNew, "New Project"), (ProjectHubOpen, "Open Project"),
        (ProjectHubRecent, "Recent Projects"), (ProjectHubEmpty, "No projects yet. Create or open one."),
        (ProjectHubTemplateEmpty3d, "Empty 3D"), (ProjectHubTemplateStarterDemo, "Starter Demo"),
        (ProjectHubTemplatePhysicsPlayground, "Physics Playground"), (MenuFile, "File"), (MenuEdit, "Edit"),
        (MenuView, "View"), (MenuWindow, "Window"), (MenuHelp, "Help"), (MenuLanguage, "语言 / Language"),
        (ToolbarPlay, "Play"), (ToolbarPause, "Pause"), (ToolbarStop, "Stop"), (ToolbarSave, "Save"),
        (ToolbarUndo, "Undo"), (ToolbarRedo, "Redo"), (ViewportSelect, "Select"), (ViewportMove, "Move"),
        (ViewportRotate, "Rotate"), (ViewportScale, "Scale"), (ViewportPerspective, "Perspective"),
        (ViewportFps, "{ms} ms ({count} frames)"), (OutlinerTitle, "Outliner"), (OutlinerSearch, "Search entities"),
        (OutlinerAddEntity, "Add Entity"), (OutlinerRename, "Rename"), (DetailsTitle, "Details"),
        (DetailsTransform, "Transform"), (DetailsPosition, "Position"), (DetailsRotation, "Rotation"),
        (DetailsScale, "Scale"), (DetailsAddComponent, "Add Component"), (DetailsNoSelection, "No entity selected"),
        (ContentBrowserTitle, "Content Browser"), (ContentBrowserImport, "Import Asset"),
        (ContentBrowserRefresh, "Refresh"), (ContentBrowserSearch, "Search assets"),
        (ContentBrowserEmpty, "Directory is empty"), (ErrorProjectNotFound, "Project not found: {name}"),
        (ErrorSceneInvalid, "Scene validation failed: {name}"), (ErrorAssetMissing, "Missing asset: {name}"),
        (ErrorRenderDevice, "Graphics device error: {name}"), (ErrorIo, "File I/O failed: {name}"),
        (ErrorLocalePack, "Locale pack load failed: {name}"), (CliHelpSummary, "09-engine native CLI"),
        (CliHelpUsage, "Usage: 09-engine <command> [--json] [--lang zh-CN|en-US]"),
        (CliHelpJson, "--json emits machine-readable JSON"), (CliHelpLang, "Set UI and message language"),
        (CliHelpExitCodes, "Exit codes: 0 OK, 2 usage, 3 engine, 4 IO"),
    ];
    entries.iter().map(|(k, v)| (k.as_id(), *v)).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct I18nCatalog {
    active: LocaleId,
    zh_cn: I18nBundle,
    en_us: I18nBundle,
    overlays: BTreeMap<String, I18nBundle>,
}

impl I18nCatalog {
    pub fn new(zh_cn: I18nBundle, en_us: I18nBundle) -> Self {
        Self {
            active: LocaleId::ZhCn,
            zh_cn,
            en_us,
            overlays: BTreeMap::new(),
        }
    }

    pub fn with_builtin_locales() -> Self {
        Self::new(
            I18nBundle::from_pairs(LocaleId::ZhCn, &builtin_zh_pairs()),
            I18nBundle::from_pairs(LocaleId::EnUs, &builtin_en_pairs()),
        )
    }

    pub fn active_locale(&self) -> &LocaleId {
        &self.active
    }

    pub fn set_active_locale(&mut self, locale: LocaleId) {
        self.active = locale;
    }

    pub fn insert_overlay(&mut self, bundle: I18nBundle) {
        self.overlays.insert(bundle.locale.as_tag().to_owned(), bundle);
    }

    pub fn bundle_mut(&mut self, locale: &LocaleId) -> Option<&mut I18nBundle> {
        match locale {
            LocaleId::ZhCn => Some(&mut self.zh_cn),
            LocaleId::EnUs => Some(&mut self.en_us),
            LocaleId::Custom(tag) => self.overlays.get_mut(tag),
        }
    }

    fn active_bundle(&self) -> Option<&I18nBundle> {
        match &self.active {
            LocaleId::ZhCn => Some(&self.zh_cn),
            LocaleId::EnUs => Some(&self.en_us),
            LocaleId::Custom(tag) => self.overlays.get(tag),
        }
    }

    pub fn text(&self, key: MsgKey) -> &str {
        self.active_bundle()
            .and_then(|b| b.get(key))
            .or_else(|| self.zh_cn.get(key))
            .or_else(|| self.en_us.get(key))
            .unwrap_or_else(|| key.as_id())
    }

    pub fn translate(&self, key: MsgKey, args: &[(&str, &str)]) -> String {
        format_template(self.text(key), args)
    }
}

impl Default for I18nCatalog {
    fn default() -> Self {
        Self::with_builtin_locales()
    }
}

pub trait I18nProviderApi {
    fn active_locale(&self) -> LocaleId;
    fn set_locale(&mut self, locale: LocaleId);
    fn translate(&self, key: MsgKey, args: &[(&str, &str)]) -> String;
}

impl I18nProviderApi for I18nCatalog {
    fn active_locale(&self) -> LocaleId {
        self.active.clone()
    }

    fn set_locale(&mut self, locale: LocaleId) {
        self.set_active_locale(locale);
    }

    fn translate(&self, key: MsgKey, args: &[(&str, &str)]) -> String {
        I18nCatalog::translate(self, key, args)
    }
}

pub trait LocalePreferenceStoreApi {
    fn load_locale(&self) -> io::Result<Option<LocaleId>>;
    fn save_locale(&self, locale: &LocaleId) -> io::Result<()>;
}

pub fn format_template(template: &str, args: &[(&str, &str)]) -> String {
    let lookup: BTreeMap<&str, &str> = args.iter().copied().collect();
    let mut result = String::with_capacity(template.len());
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '{' {
            result.push(ch);
            continue;
        }
        let mut key = String::new();
        let mut closed = false;
        while let Some(inner) = chars.next() {
            if inner == '}' {
                closed = true;
                break;
            }
            key.push(inner);
        }
        if closed {
            if let Some(value) = lookup.get(key.as_str()).filter(|_| !key.is_empty()) {
                result.push_str(value);
            } else {
                result.push('{');
                result.push_str(&key);
                result.push('}');
            }
        } else {
            result.push('{');
            result.push_str(&key);
        }
    }
    result
}

#[cfg(test)]
mod contract_tests {
    use super::*;

    #[test]
    fn cli_parses_all_subcommands_and_global_flags() {
        let invocation = parse_cli_args(&[
            "--json",
            "project",
            "new",
            "Demo",
            "--template",
            "physics_playground",
            "--dir",
            "D:/work",
            "--lang",
            "en-US",
        ])
        .expect("valid project new");
        assert_eq!(invocation.global.format, OutputFormat::Json);
        assert_eq!(invocation.global.lang, LocaleId::EnUs);
        assert!(matches!(
            invocation.command,
            CliCommand::ProjectNew {
                template: ProjectTemplate::PhysicsPlayground,
                ..
            }
        ));

        let cases: &[(&[&str], &str)] = &[
            (&["project", "info", "D:/work"], "project.info"),
            (&["scene", "validate", "a.ron"], "scene.validate"),
            (&["scene", "inspect", "a.ron"], "scene.inspect"),
            (&["asset", "check", "assets"], "asset.check"),
            (&["asset", "reload", "textures/a.png", "--pipe", "p1"], "asset.reload"),
            (&["capture", "a.ron", "--out", "shot.png", "--width", "1280", "--height", "720"], "capture"),
            (&["mcp", "serve", "--project-root", ".", "--pipe", "mcp1"], "mcp.serve"),
            (&["doctor"], "doctor"),
        ];
        for (args, expected_name) in cases {
            let parsed = parse_cli_args(args).expect("valid command case");
            assert_eq!(parsed.command.name(), *expected_name);
            assert_eq!(parsed.global.lang, LocaleId::ZhCn);
        }
    }

    #[test]
    fn cli_validation_errors_map_to_usage_exit_code_2() {
        let bad_cases: &[&[&str]] = &[
            &[],
            &["unknown"],
            &["project", "new", "Bad/Name", "--template", "empty_3d", "--dir", "."],
            &["project", "new", "Demo", "--template", "bad_tpl", "--dir", "."],
            &["project", "new", "Demo", "--dir", "."],
            &["asset", "reload", "../secret.ron", "--pipe", "p"],
            &["asset", "reload", "C:/abs/a.ron", "--pipe", "p"],
            &["capture", "a.ron", "--out", "x.png", "--width", "0", "--height", "720"],
            &["doctor", "--lang", "fr-FR"],
        ];
        for args in bad_cases {
            let err = parse_cli_args(args).expect_err("invalid args must fail");
            assert_eq!(err.exit_code(), CliExitCode::Usage);
            assert_eq!(err.exit_code().code(), 2);
        }
    }

    #[test]
    fn exit_code_and_envelope_contract_is_deterministic() {
        assert_eq!(CliExitCode::Ok.code(), 0);
        assert_eq!(CliExitCode::Engine.code(), 3);
        assert_eq!(CliExitCode::Io.code(), 4);
        assert!(CliExitCode::Ok.is_success());
        assert!(!CliExitCode::Usage.is_success());
        let ok = CliEnvelope::success("doctor", "{\"dx12\":true}");
        assert_eq!(ok.to_json(), "{\"ok\":true,\"code\":0,\"command\":\"doctor\",\"data\":{\"dx12\":true},\"error\":null}");
        let err = CliEnvelope::failure("scene.validate", CliExitCode::Engine, "bad \"scene\"\nline");
        assert!(err.to_json().contains("\"code\":3"));
        assert!(err.to_json().contains("bad \\\"scene\\\"\\nline"));
    }

    #[test]
    fn builtin_zh_cn_and_en_us_have_100_percent_key_coverage() {
        let catalog = I18nCatalog::with_builtin_locales();
        for &key in MsgKey::ALL {
            assert!(catalog.zh_cn.get(key).is_some(), "missing zh-CN {}", key.as_id());
            assert!(catalog.en_us.get(key).is_some(), "missing en-US {}", key.as_id());
        }
        assert_eq!(catalog.zh_cn.len(), MsgKey::ALL.len());
        assert_eq!(catalog.en_us.len(), MsgKey::ALL.len());
    }

    #[test]
    fn fallback_chain_never_panics_or_returns_blank_text() {
        let mut catalog = I18nCatalog::default();
        catalog.set_active_locale(LocaleId::Custom("ja-JP".to_owned()));
        // Missing custom overlay falls back to zh-CN.
        assert_eq!(catalog.text(MsgKey::MenuFile), "文件");

        let mut ja = I18nBundle::new(LocaleId::Custom("ja-JP".to_owned()));
        ja.insert(MsgKey::MenuFile, "ファイル");
        ja.insert(MsgKey::MenuEdit, "   ");
        catalog.insert_overlay(ja);
        assert_eq!(catalog.text(MsgKey::MenuFile), "ファイル");
        // Blank overlay value also falls through to zh-CN.
        assert_eq!(catalog.text(MsgKey::MenuEdit), "编辑");

        let zh = I18nBundle::new(LocaleId::ZhCn);
        let mut en = I18nBundle::new(LocaleId::EnUs);
        en.insert(MsgKey::MenuView, "View EN");
        let fallback = I18nCatalog::new(zh, en);
        assert_eq!(fallback.text(MsgKey::MenuView), "View EN");
        assert_eq!(fallback.text(MsgKey::MenuFile), "menu.file");
    }

    #[test]
    fn interpolation_replaces_known_args_and_preserves_missing_args() {
        let formatted = format_template(
            "项目 {name} 加载 {count} 个资源，耗时 {ms} ms；缺失 {missing}",
            &[("name", "太空站"), ("count", "42"), ("ms", "16.6")],
        );
        assert_eq!(formatted, "项目 太空站 加载 42 个资源，耗时 16.6 ms；缺失 {missing}");
        assert_eq!(format_template("unclosed {name and {}", &[("name", "x")]), "unclosed {name and {}");
        assert_eq!(format_template("{}{name}", &[("", "bad"), ("name", "ok")]), "{}ok");
    }

    #[test]
    fn locale_preference_trait_is_implementable_and_hot_switch_is_atomic() {
        struct MemoryPrefs(std::cell::RefCell<Option<LocaleId>>);
        impl LocalePreferenceStoreApi for MemoryPrefs {
            fn load_locale(&self) -> io::Result<Option<LocaleId>> {
                Ok(self.0.borrow().clone())
            }
            fn save_locale(&self, locale: &LocaleId) -> io::Result<()> {
                *self.0.borrow_mut() = Some(locale.clone());
                Ok(())
            }
        }
        let prefs = MemoryPrefs(std::cell::RefCell::new(None));
        prefs.save_locale(&LocaleId::EnUs).expect("save locale");
        let loaded = prefs.load_locale().expect("load locale").expect("stored locale");
        let mut catalog = I18nCatalog::default();
        catalog.set_locale(loaded);
        assert_eq!(catalog.active_locale(), &LocaleId::EnUs);
        assert_eq!(catalog.text(MsgKey::MenuFile), "File");
    }
}
