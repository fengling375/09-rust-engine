#![allow(dead_code)]

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LocaleId {
    ZhCn,
    EnUs,
    Custom(String),
}

impl LocaleId {
    pub fn code(&self) -> &str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
            Self::Custom(s) => s.as_str(),
        }
    }

    pub fn from_code(raw: &str) -> Self {
        let trimmed = raw.trim();
        let norm = trimmed.to_ascii_lowercase().replace('_', "-");
        match norm.as_str() {
            "zh" | "zh-cn" => Self::ZhCn,
            "en" | "en-us" => Self::EnUs,
            "" => Self::ZhCn,
            _ => Self::Custom(trimmed.to_string()),
        }
    }

    pub fn display_label(&self) -> &str {
        match self {
            Self::ZhCn => "中文",
            Self::EnUs => "EN",
            Self::Custom(s) => s.as_str(),
        }
    }

    pub fn toggled(&self) -> Self {
        match self {
            Self::ZhCn => Self::EnUs,
            Self::EnUs | Self::Custom(_) => Self::ZhCn,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MsgKey {
    HubBadge, HubOpenExisting, HubQuickEmpty, HubRecentTitle, HubSavedCount,
    HubNoRecentTitle, HubNoRecentDesc, HubCreateTitle, HubCreateSubtitle,
    HubProjectNameLabel, HubLocationLabel, HubBrowse, HubManifestPreview,
    HubFooterTag, HubCreateBtn,
    TplEmptyTitle, TplEmptyBadge, TplEmptyDesc,
    TplStarterTitle, TplStarterBadge, TplStarterDesc,
    TplPhysicsTitle, TplPhysicsBadge, TplPhysicsDesc,
    MenuFile, MenuEdit, MenuCreate, MenuWindow, MenuBuild, MenuHelp,
    UnsavedSession, BackToHub,
    BtnSave, BtnUndo, BtnRedo, BtnPlaceActors, BtnAddCube,
    BtnPlay, BtnStop, BtnPause, BtnResume, BtnStep,
    BtnReloadLogic, BtnReloadRender, HotReloadReady, Connecting,
    VpWaitingSurface, VpPersp, VpTop, VpFront, VpRight, VpLit, VpGrid,
    VpWorld, VpFocus, ToolSelect, ToolMove, ToolRotate, ToolScale, AxisLabel,
    PlaceActorsTitle, ClickToSpawn, CatShapes, CatLights, CatCameraAudio,
    ActorCube, ActorSphere, ActorGround, ActorPointLight, ActorSun, ActorCamera, ActorAudio,
    OutlinerTitle, OutlinerDup, OutlinerDel, OutlinerSceneCount,
    TabAll, TabScene, TabSim, OutlinerEmpty, OutlinerBgSim,
    DetailsTitle, DetailsNone, DetailsReset, DetailsNoComponents, AddComponentTitle,
    PostProcessTitle, PpExposure, PpBloom, PpVignette, PpFog, PpIbl, PpFxaa,
    StateOn, StateOff, AnimTitle, AnimJoints, AnimClip, AnimPlaying, AnimPaused,
    TabAssets, TabConsole, TabProfiler, TabPlugins,
    WatchOn, WatchOff, WatchSummary, WatchHealthy, WatchError,
    BtnReload, BtnLoad, BtnToggle,
    StatusConnected, StatusPaused, StatusReconnecting,
    StatusEntities, StatusVram, StatusFooterTag,
    FrameTimeTitle, FramePeak, WaitingSamples, ConsoleWaiting, AssetsEmpty,
}

pub const ALL_KEYS: &[MsgKey] = &[
    MsgKey::HubBadge, MsgKey::HubOpenExisting, MsgKey::HubQuickEmpty, MsgKey::HubRecentTitle, MsgKey::HubSavedCount,
    MsgKey::HubNoRecentTitle, MsgKey::HubNoRecentDesc, MsgKey::HubCreateTitle, MsgKey::HubCreateSubtitle,
    MsgKey::HubProjectNameLabel, MsgKey::HubLocationLabel, MsgKey::HubBrowse, MsgKey::HubManifestPreview,
    MsgKey::HubFooterTag, MsgKey::HubCreateBtn,
    MsgKey::TplEmptyTitle, MsgKey::TplEmptyBadge, MsgKey::TplEmptyDesc,
    MsgKey::TplStarterTitle, MsgKey::TplStarterBadge, MsgKey::TplStarterDesc,
    MsgKey::TplPhysicsTitle, MsgKey::TplPhysicsBadge, MsgKey::TplPhysicsDesc,
    MsgKey::MenuFile, MsgKey::MenuEdit, MsgKey::MenuCreate, MsgKey::MenuWindow, MsgKey::MenuBuild, MsgKey::MenuHelp,
    MsgKey::UnsavedSession, MsgKey::BackToHub,
    MsgKey::BtnSave, MsgKey::BtnUndo, MsgKey::BtnRedo, MsgKey::BtnPlaceActors, MsgKey::BtnAddCube,
    MsgKey::BtnPlay, MsgKey::BtnStop, MsgKey::BtnPause, MsgKey::BtnResume, MsgKey::BtnStep,
    MsgKey::BtnReloadLogic, MsgKey::BtnReloadRender, MsgKey::HotReloadReady, MsgKey::Connecting,
    MsgKey::VpWaitingSurface, MsgKey::VpPersp, MsgKey::VpTop, MsgKey::VpFront, MsgKey::VpRight, MsgKey::VpLit, MsgKey::VpGrid,
    MsgKey::VpWorld, MsgKey::VpFocus, MsgKey::ToolSelect, MsgKey::ToolMove, MsgKey::ToolRotate, MsgKey::ToolScale, MsgKey::AxisLabel,
    MsgKey::PlaceActorsTitle, MsgKey::ClickToSpawn, MsgKey::CatShapes, MsgKey::CatLights, MsgKey::CatCameraAudio,
    MsgKey::ActorCube, MsgKey::ActorSphere, MsgKey::ActorGround, MsgKey::ActorPointLight, MsgKey::ActorSun, MsgKey::ActorCamera, MsgKey::ActorAudio,
    MsgKey::OutlinerTitle, MsgKey::OutlinerDup, MsgKey::OutlinerDel, MsgKey::OutlinerSceneCount,
    MsgKey::TabAll, MsgKey::TabScene, MsgKey::TabSim, MsgKey::OutlinerEmpty, MsgKey::OutlinerBgSim,
    MsgKey::DetailsTitle, MsgKey::DetailsNone, MsgKey::DetailsReset, MsgKey::DetailsNoComponents, MsgKey::AddComponentTitle,
    MsgKey::PostProcessTitle, MsgKey::PpExposure, MsgKey::PpBloom, MsgKey::PpVignette, MsgKey::PpFog, MsgKey::PpIbl, MsgKey::PpFxaa,
    MsgKey::StateOn, MsgKey::StateOff, MsgKey::AnimTitle, MsgKey::AnimJoints, MsgKey::AnimClip, MsgKey::AnimPlaying, MsgKey::AnimPaused,
    MsgKey::TabAssets, MsgKey::TabConsole, MsgKey::TabProfiler, MsgKey::TabPlugins,
    MsgKey::WatchOn, MsgKey::WatchOff, MsgKey::WatchSummary, MsgKey::WatchHealthy, MsgKey::WatchError,
    MsgKey::BtnReload, MsgKey::BtnLoad, MsgKey::BtnToggle,
    MsgKey::StatusConnected, MsgKey::StatusPaused, MsgKey::StatusReconnecting,
    MsgKey::StatusEntities, MsgKey::StatusVram, MsgKey::StatusFooterTag,
    MsgKey::FrameTimeTitle, MsgKey::FramePeak, MsgKey::WaitingSamples, MsgKey::ConsoleWaiting, MsgKey::AssetsEmpty,
];

impl MsgKey {
    pub fn as_id(self) -> &'static str {
        match self {
            Self::HubBadge => "HubBadge", Self::HubOpenExisting => "HubOpenExisting",
            Self::HubQuickEmpty => "HubQuickEmpty", Self::HubRecentTitle => "HubRecentTitle",
            Self::HubSavedCount => "HubSavedCount", Self::HubNoRecentTitle => "HubNoRecentTitle",
            Self::HubNoRecentDesc => "HubNoRecentDesc", Self::HubCreateTitle => "HubCreateTitle",
            Self::HubCreateSubtitle => "HubCreateSubtitle", Self::HubProjectNameLabel => "HubProjectNameLabel",
            Self::HubLocationLabel => "HubLocationLabel", Self::HubBrowse => "HubBrowse",
            Self::HubManifestPreview => "HubManifestPreview", Self::HubFooterTag => "HubFooterTag",
            Self::HubCreateBtn => "HubCreateBtn", Self::TplEmptyTitle => "TplEmptyTitle",
            Self::TplEmptyBadge => "TplEmptyBadge", Self::TplEmptyDesc => "TplEmptyDesc",
            Self::TplStarterTitle => "TplStarterTitle", Self::TplStarterBadge => "TplStarterBadge",
            Self::TplStarterDesc => "TplStarterDesc", Self::TplPhysicsTitle => "TplPhysicsTitle",
            Self::TplPhysicsBadge => "TplPhysicsBadge", Self::TplPhysicsDesc => "TplPhysicsDesc",
            Self::MenuFile => "MenuFile", Self::MenuEdit => "MenuEdit", Self::MenuCreate => "MenuCreate",
            Self::MenuWindow => "MenuWindow", Self::MenuBuild => "MenuBuild", Self::MenuHelp => "MenuHelp",
            Self::UnsavedSession => "UnsavedSession", Self::BackToHub => "BackToHub",
            Self::BtnSave => "BtnSave", Self::BtnUndo => "BtnUndo", Self::BtnRedo => "BtnRedo",
            Self::BtnPlaceActors => "BtnPlaceActors", Self::BtnAddCube => "BtnAddCube",
            Self::BtnPlay => "BtnPlay", Self::BtnStop => "BtnStop", Self::BtnPause => "BtnPause",
            Self::BtnResume => "BtnResume", Self::BtnStep => "BtnStep",
            Self::BtnReloadLogic => "BtnReloadLogic", Self::BtnReloadRender => "BtnReloadRender",
            Self::HotReloadReady => "HotReloadReady", Self::Connecting => "Connecting",
            Self::VpWaitingSurface => "VpWaitingSurface", Self::VpPersp => "VpPersp", Self::VpTop => "VpTop",
            Self::VpFront => "VpFront", Self::VpRight => "VpRight", Self::VpLit => "VpLit", Self::VpGrid => "VpGrid",
            Self::VpWorld => "VpWorld", Self::VpFocus => "VpFocus", Self::ToolSelect => "ToolSelect",
            Self::ToolMove => "ToolMove", Self::ToolRotate => "ToolRotate", Self::ToolScale => "ToolScale",
            Self::AxisLabel => "AxisLabel", Self::PlaceActorsTitle => "PlaceActorsTitle",
            Self::ClickToSpawn => "ClickToSpawn", Self::CatShapes => "CatShapes", Self::CatLights => "CatLights",
            Self::CatCameraAudio => "CatCameraAudio", Self::ActorCube => "ActorCube",
            Self::ActorSphere => "ActorSphere", Self::ActorGround => "ActorGround",
            Self::ActorPointLight => "ActorPointLight", Self::ActorSun => "ActorSun",
            Self::ActorCamera => "ActorCamera", Self::ActorAudio => "ActorAudio",
            Self::OutlinerTitle => "OutlinerTitle", Self::OutlinerDup => "OutlinerDup",
            Self::OutlinerDel => "OutlinerDel", Self::OutlinerSceneCount => "OutlinerSceneCount",
            Self::TabAll => "TabAll", Self::TabScene => "TabScene", Self::TabSim => "TabSim",
            Self::OutlinerEmpty => "OutlinerEmpty", Self::OutlinerBgSim => "OutlinerBgSim",
            Self::DetailsTitle => "DetailsTitle", Self::DetailsNone => "DetailsNone",
            Self::DetailsReset => "DetailsReset", Self::DetailsNoComponents => "DetailsNoComponents",
            Self::AddComponentTitle => "AddComponentTitle", Self::PostProcessTitle => "PostProcessTitle",
            Self::PpExposure => "PpExposure", Self::PpBloom => "PpBloom", Self::PpVignette => "PpVignette",
            Self::PpFog => "PpFog", Self::PpIbl => "PpIbl", Self::PpFxaa => "PpFxaa",
            Self::StateOn => "StateOn", Self::StateOff => "StateOff", Self::AnimTitle => "AnimTitle",
            Self::AnimJoints => "AnimJoints", Self::AnimClip => "AnimClip", Self::AnimPlaying => "AnimPlaying",
            Self::AnimPaused => "AnimPaused", Self::TabAssets => "TabAssets", Self::TabConsole => "TabConsole",
            Self::TabProfiler => "TabProfiler", Self::TabPlugins => "TabPlugins", Self::WatchOn => "WatchOn",
            Self::WatchOff => "WatchOff", Self::WatchSummary => "WatchSummary",
            Self::WatchHealthy => "WatchHealthy", Self::WatchError => "WatchError",
            Self::BtnReload => "BtnReload", Self::BtnLoad => "BtnLoad", Self::BtnToggle => "BtnToggle",
            Self::StatusConnected => "StatusConnected", Self::StatusPaused => "StatusPaused",
            Self::StatusReconnecting => "StatusReconnecting", Self::StatusEntities => "StatusEntities",
            Self::StatusVram => "StatusVram", Self::StatusFooterTag => "StatusFooterTag",
            Self::FrameTimeTitle => "FrameTimeTitle", Self::FramePeak => "FramePeak",
            Self::WaitingSamples => "WaitingSamples", Self::ConsoleWaiting => "ConsoleWaiting",
            Self::AssetsEmpty => "AssetsEmpty",
        }
    }
}

pub fn format_template(template: &str, args: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('}') {
            let name = &after[..end];
            if let Some((_, val)) = args.iter().find(|(k, _)| *k == name) {
                out.push_str(val);
            } else {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
            rest = &after[end + 1..];
        } else {
            out.push('{');
            out.push_str(after);
            return out;
        }
    }
    out.push_str(rest);
    out
}

const ZH: &[(MsgKey, &str)] = &[
    (MsgKey::HubBadge, "项目中心"), (MsgKey::HubOpenExisting, "打开现有项目"),
    (MsgKey::HubQuickEmpty, "快速创建空项目"), (MsgKey::HubRecentTitle, "最近项目"),
    (MsgKey::HubSavedCount, "已保存 {count} 个项目"), (MsgKey::HubNoRecentTitle, "暂无最近项目"),
    (MsgKey::HubNoRecentDesc, "创建或打开项目后会显示在这里"),
    (MsgKey::HubCreateTitle, "创建新项目"), (MsgKey::HubCreateSubtitle, "选择模板并配置项目位置"),
    (MsgKey::HubProjectNameLabel, "项目名称"), (MsgKey::HubLocationLabel, "保存位置"),
    (MsgKey::HubBrowse, "浏览…"), (MsgKey::HubManifestPreview, "清单预览"),
    (MsgKey::HubFooterTag, "09 引擎编辑器"), (MsgKey::HubCreateBtn, "创建项目"),
    (MsgKey::TplEmptyTitle, "空项目"), (MsgKey::TplEmptyBadge, "基础"),
    (MsgKey::TplEmptyDesc, "从零开始搭建场景"),
    (MsgKey::TplStarterTitle, "入门模板"), (MsgKey::TplStarterBadge, "推荐"),
    (MsgKey::TplStarterDesc, "包含基础几何体与光照"),
    (MsgKey::TplPhysicsTitle, "物理沙盒"), (MsgKey::TplPhysicsBadge, "物理"),
    (MsgKey::TplPhysicsDesc, "预置刚体与碰撞演示"),
    (MsgKey::MenuFile, "文件"), (MsgKey::MenuEdit, "编辑"), (MsgKey::MenuCreate, "创建"),
    (MsgKey::MenuWindow, "窗口"), (MsgKey::MenuBuild, "构建"), (MsgKey::MenuHelp, "帮助"),
    (MsgKey::UnsavedSession, "未保存会话"), (MsgKey::BackToHub, "返回项目中心"),
    (MsgKey::BtnSave, "保存"), (MsgKey::BtnUndo, "撤销"), (MsgKey::BtnRedo, "重做"),
    (MsgKey::BtnPlaceActors, "放置对象"), (MsgKey::BtnAddCube, "添加立方体"),
    (MsgKey::BtnPlay, "运行"), (MsgKey::BtnStop, "停止"), (MsgKey::BtnPause, "暂停"),
    (MsgKey::BtnResume, "继续"), (MsgKey::BtnStep, "单步"),
    (MsgKey::BtnReloadLogic, "重载逻辑"), (MsgKey::BtnReloadRender, "重载渲染"),
    (MsgKey::HotReloadReady, "热重载就绪"), (MsgKey::Connecting, "连接中…"),
    (MsgKey::VpWaitingSurface, "等待渲染表面…"), (MsgKey::VpPersp, "透视"),
    (MsgKey::VpTop, "顶视"), (MsgKey::VpFront, "前视"), (MsgKey::VpRight, "右视"),
    (MsgKey::VpLit, "光照"), (MsgKey::VpGrid, "网格"), (MsgKey::VpWorld, "世界"),
    (MsgKey::VpFocus, "聚焦"), (MsgKey::ToolSelect, "选择"), (MsgKey::ToolMove, "移动"),
    (MsgKey::ToolRotate, "旋转"), (MsgKey::ToolScale, "缩放"), (MsgKey::AxisLabel, "轴"),
    (MsgKey::PlaceActorsTitle, "放置对象"), (MsgKey::ClickToSpawn, "点击放置到场景"),
    (MsgKey::CatShapes, "几何体"), (MsgKey::CatLights, "灯光"), (MsgKey::CatCameraAudio, "相机与音频"),
    (MsgKey::ActorCube, "立方体"), (MsgKey::ActorSphere, "球体"), (MsgKey::ActorGround, "地面"),
    (MsgKey::ActorPointLight, "点光源"), (MsgKey::ActorSun, "平行光"),
    (MsgKey::ActorCamera, "相机"), (MsgKey::ActorAudio, "音频源"),
    (MsgKey::OutlinerTitle, "大纲"), (MsgKey::OutlinerDup, "复制"), (MsgKey::OutlinerDel, "删除"),
    (MsgKey::OutlinerSceneCount, "{count} 个对象"), (MsgKey::TabAll, "全部"),
    (MsgKey::TabScene, "场景"), (MsgKey::TabSim, "仿真"), (MsgKey::OutlinerEmpty, "场景为空"),
    (MsgKey::OutlinerBgSim, "后台仿真中"),
    (MsgKey::DetailsTitle, "细节"), (MsgKey::DetailsNone, "未选中对象"),
    (MsgKey::DetailsReset, "重置"), (MsgKey::DetailsNoComponents, "无组件"),
    (MsgKey::AddComponentTitle, "添加组件"), (MsgKey::PostProcessTitle, "后处理"),
    (MsgKey::PpExposure, "曝光"), (MsgKey::PpBloom, "泛光"), (MsgKey::PpVignette, "暗角"),
    (MsgKey::PpFog, "雾效"), (MsgKey::PpIbl, "环境光照"), (MsgKey::PpFxaa, "FXAA 抗锯齿"),
    (MsgKey::StateOn, "开"), (MsgKey::StateOff, "关"), (MsgKey::AnimTitle, "动画"),
    (MsgKey::AnimJoints, "骨骼"), (MsgKey::AnimClip, "片段"), (MsgKey::AnimPlaying, "播放中"),
    (MsgKey::AnimPaused, "已暂停"),
    (MsgKey::TabAssets, "资源"), (MsgKey::TabConsole, "控制台"), (MsgKey::TabProfiler, "性能分析"),
    (MsgKey::TabPlugins, "插件"), (MsgKey::WatchOn, "监视开启"), (MsgKey::WatchOff, "监视关闭"),
    (MsgKey::WatchSummary, "监视摘要"), (MsgKey::WatchHealthy, "正常"), (MsgKey::WatchError, "错误"),
    (MsgKey::BtnReload, "重载"), (MsgKey::BtnLoad, "加载"), (MsgKey::BtnToggle, "切换"),
    (MsgKey::StatusConnected, "已连接"), (MsgKey::StatusPaused, "已暂停"),
    (MsgKey::StatusReconnecting, "重连中"), (MsgKey::StatusEntities, "实体：{count}"),
    (MsgKey::StatusVram, "显存：{vram}"), (MsgKey::StatusFooterTag, "09 编辑器"),
    (MsgKey::FrameTimeTitle, "帧时间"), (MsgKey::FramePeak, "峰值"),
    (MsgKey::WaitingSamples, "等待采样…"), (MsgKey::ConsoleWaiting, "等待日志输出…"),
    (MsgKey::AssetsEmpty, "暂无资源"),
];

const EN: &[(MsgKey, &str)] = &[
    (MsgKey::HubBadge, "PROJECT HUB"), (MsgKey::HubOpenExisting, "Open Existing Project"),
    (MsgKey::HubQuickEmpty, "Quick Empty Project"), (MsgKey::HubRecentTitle, "Recent Projects"),
    (MsgKey::HubSavedCount, "{count} saved projects"), (MsgKey::HubNoRecentTitle, "No Recent Projects"),
    (MsgKey::HubNoRecentDesc, "Projects you create or open appear here"),
    (MsgKey::HubCreateTitle, "Create New Project"), (MsgKey::HubCreateSubtitle, "Pick a template and location"),
    (MsgKey::HubProjectNameLabel, "Project Name"), (MsgKey::HubLocationLabel, "Location"),
    (MsgKey::HubBrowse, "Browse…"), (MsgKey::HubManifestPreview, "Manifest Preview"),
    (MsgKey::HubFooterTag, "09 Engine Editor"), (MsgKey::HubCreateBtn, "Create Project"),
    (MsgKey::TplEmptyTitle, "Empty"), (MsgKey::TplEmptyBadge, "Basic"),
    (MsgKey::TplEmptyDesc, "Build a scene from scratch"),
    (MsgKey::TplStarterTitle, "Starter"), (MsgKey::TplStarterBadge, "Recommended"),
    (MsgKey::TplStarterDesc, "Basic shapes and lighting included"),
    (MsgKey::TplPhysicsTitle, "Physics Sandbox"), (MsgKey::TplPhysicsBadge, "Physics"),
    (MsgKey::TplPhysicsDesc, "Rigid body and collision demo"),
    (MsgKey::MenuFile, "File"), (MsgKey::MenuEdit, "Edit"), (MsgKey::MenuCreate, "Create"),
    (MsgKey::MenuWindow, "Window"), (MsgKey::MenuBuild, "Build"), (MsgKey::MenuHelp, "Help"),
    (MsgKey::UnsavedSession, "Unsaved Session"), (MsgKey::BackToHub, "Back to Hub"),
    (MsgKey::BtnSave, "Save"), (MsgKey::BtnUndo, "Undo"), (MsgKey::BtnRedo, "Redo"),
    (MsgKey::BtnPlaceActors, "Place Actors"), (MsgKey::BtnAddCube, "Add Cube"),
    (MsgKey::BtnPlay, "Play"), (MsgKey::BtnStop, "Stop"), (MsgKey::BtnPause, "Pause"),
    (MsgKey::BtnResume, "Resume"), (MsgKey::BtnStep, "Step"),
    (MsgKey::BtnReloadLogic, "Reload Logic"), (MsgKey::BtnReloadRender, "Reload Render"),
    (MsgKey::HotReloadReady, "Hot Reload Ready"), (MsgKey::Connecting, "Connecting…"),
    (MsgKey::VpWaitingSurface, "Waiting for surface…"), (MsgKey::VpPersp, "Persp"),
    (MsgKey::VpTop, "Top"), (MsgKey::VpFront, "Front"), (MsgKey::VpRight, "Right"),
    (MsgKey::VpLit, "Lit"), (MsgKey::VpGrid, "Grid"), (MsgKey::VpWorld, "World"),
    (MsgKey::VpFocus, "Focus"), (MsgKey::ToolSelect, "Select"), (MsgKey::ToolMove, "Move"),
    (MsgKey::ToolRotate, "Rotate"), (MsgKey::ToolScale, "Scale"), (MsgKey::AxisLabel, "Axis"),
    (MsgKey::PlaceActorsTitle, "Place Actors"), (MsgKey::ClickToSpawn, "Click to spawn in scene"),
    (MsgKey::CatShapes, "Shapes"), (MsgKey::CatLights, "Lights"), (MsgKey::CatCameraAudio, "Camera & Audio"),
    (MsgKey::ActorCube, "Cube"), (MsgKey::ActorSphere, "Sphere"), (MsgKey::ActorGround, "Ground"),
    (MsgKey::ActorPointLight, "Point Light"), (MsgKey::ActorSun, "Sun Light"),
    (MsgKey::ActorCamera, "Camera"), (MsgKey::ActorAudio, "Audio Source"),
    (MsgKey::OutlinerTitle, "Outliner"), (MsgKey::OutlinerDup, "Duplicate"), (MsgKey::OutlinerDel, "Delete"),
    (MsgKey::OutlinerSceneCount, "{count} actors"), (MsgKey::TabAll, "All"),
    (MsgKey::TabScene, "Scene"), (MsgKey::TabSim, "Sim"), (MsgKey::OutlinerEmpty, "Scene is empty"),
    (MsgKey::OutlinerBgSim, "Simulating in background"),
    (MsgKey::DetailsTitle, "Details"), (MsgKey::DetailsNone, "No actor selected"),
    (MsgKey::DetailsReset, "Reset"), (MsgKey::DetailsNoComponents, "No components"),
    (MsgKey::AddComponentTitle, "Add Component"), (MsgKey::PostProcessTitle, "Post Process"),
    (MsgKey::PpExposure, "Exposure"), (MsgKey::PpBloom, "Bloom"), (MsgKey::PpVignette, "Vignette"),
    (MsgKey::PpFog, "Fog"), (MsgKey::PpIbl, "IBL"), (MsgKey::PpFxaa, "FXAA"),
    (MsgKey::StateOn, "ON"), (MsgKey::StateOff, "OFF"), (MsgKey::AnimTitle, "Animation"),
    (MsgKey::AnimJoints, "Joints"), (MsgKey::AnimClip, "Clip"), (MsgKey::AnimPlaying, "Playing"),
    (MsgKey::AnimPaused, "Paused"),
    (MsgKey::TabAssets, "Assets"), (MsgKey::TabConsole, "Console"), (MsgKey::TabProfiler, "Profiler"),
    (MsgKey::TabPlugins, "Plugins"), (MsgKey::WatchOn, "Watch On"), (MsgKey::WatchOff, "Watch Off"),
    (MsgKey::WatchSummary, "Watch Summary"), (MsgKey::WatchHealthy, "Healthy"), (MsgKey::WatchError, "Error"),
    (MsgKey::BtnReload, "Reload"), (MsgKey::BtnLoad, "Load"), (MsgKey::BtnToggle, "Toggle"),
    (MsgKey::StatusConnected, "Connected"), (MsgKey::StatusPaused, "Paused"),
    (MsgKey::StatusReconnecting, "Reconnecting"), (MsgKey::StatusEntities, "Entities: {count}"),
    (MsgKey::StatusVram, "VRAM: {vram}"), (MsgKey::StatusFooterTag, "09 Editor"),
    (MsgKey::FrameTimeTitle, "Frame Time"), (MsgKey::FramePeak, "Peak"),
    (MsgKey::WaitingSamples, "Waiting for samples…"), (MsgKey::ConsoleWaiting, "Waiting for logs…"),
    (MsgKey::AssetsEmpty, "No assets yet"),
];

fn builtin_text(locale: &LocaleId, key: MsgKey) -> Option<&'static str> {
    let table = match locale {
        LocaleId::EnUs => EN,
        _ => ZH,
    };
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => { out.push('\\'); out.push(other); }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn parse_ron_line(line: &str) -> Option<(String, String)> {
    let mut s = line.trim();
    if s.is_empty() || s.starts_with('#') || s.starts_with("//") {
        return None;
    }
    while let Some(stripped) = s.strip_prefix(['(', '{', '"']) {
        s = stripped.trim_start();
    }
    let colon = s.find(':')?;
    let key_raw = s[..colon].trim().trim_matches('"');
    if key_raw.is_empty() {
        return None;
    }
    let after_colon = s[colon + 1..].trim_start();
    let val_start = after_colon.strip_prefix('"')?;
    let mut value_raw = String::new();
    let mut escaped = false;
    for ch in val_start.chars() {
        if escaped {
            value_raw.push('\\');
            value_raw.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else if ch == '"' {
            return Some((key_raw.to_string(), unescape(&value_raw)));
        } else {
            value_raw.push(ch);
        }
    }
    None
}

pub struct I18nCatalog {
    pub active: LocaleId,
    pub overrides: HashMap<String, HashMap<String, String>>,
}

impl I18nCatalog {
    pub fn new(locale: LocaleId) -> Self {
        Self { active: locale, overrides: HashMap::new() }
    }

    pub fn active_locale(&self) -> &LocaleId {
        &self.active
    }

    pub fn set_locale(&mut self, locale: LocaleId) {
        self.active = locale;
    }

    pub fn toggle_zh_en(&mut self) -> &LocaleId {
        self.active = self.active.toggled();
        &self.active
    }

    pub fn load_ron_overlay(&mut self, locale_code: &str, ron_text: &str) -> usize {
        let map = self.overrides.entry(LocaleId::from_code(locale_code).code().to_string()).or_default();
        let mut count = 0;
        for line in ron_text.lines() {
            let trimmed = line.trim();
            if trimmed == "(" || trimmed == ")" || trimmed == "{" || trimmed == "}" || trimmed == ");" || trimmed == ")," {
                continue;
            }
            let clean = trimmed.trim_end_matches(',').trim_end_matches(')').trim_end_matches(',');
            if let Some((k, v)) = parse_ron_line(clean) {
                map.insert(k, v);
                count += 1;
            }
        }
        count
    }

    pub fn load_external_locales_dir(&mut self, dir: &Path) -> usize {
        let mut total = 0;
        if let Ok(entries) = fs::read_dir(dir) {
            let mut paths: Vec<PathBuf> = entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|ext| ext == "ron"))
                .collect();
            paths.sort();
            for path in paths {
                if let (Some(stem), Ok(text)) = (path.file_stem().and_then(|s| s.to_str()), fs::read_to_string(&path)) {
                    total += self.load_ron_overlay(stem, &text);
                }
            }
        }
        total
    }

    pub fn text(&self, key: MsgKey) -> String {
        if let Some(map) = self.overrides.get(self.active.code()) {
            if let Some(val) = map.get(key.as_id()) {
                return val.clone();
            }
        }
        builtin_text(&self.active, key)
            .or_else(|| builtin_text(&LocaleId::ZhCn, key))
            .unwrap_or_else(|| key.as_id())
            .to_string()
    }

    pub fn format(&self, key: MsgKey, args: &[(&str, &str)]) -> String {
        format_template(&self.text(key), args)
    }
}

pub fn editor_prefs_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("09-rust-engine").join("editor_prefs.ron")
}

pub fn load_saved_locale() -> LocaleId {
    let Ok(text) = fs::read_to_string(editor_prefs_path()) else {
        return LocaleId::ZhCn;
    };
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("locale:") {
            if let Some(val) = rest.trim().strip_prefix('"').and_then(|s| s.split('"').next()) {
                if !val.is_empty() {
                    return LocaleId::from_code(val);
                }
            }
        }
    }
    LocaleId::ZhCn
}

pub fn save_locale_pref(locale: &LocaleId) -> Result<(), String> {
    let path = editor_prefs_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create prefs dir failed: {e}"))?;
    }
    let tmp = path.with_extension("ron.tmp");
    let content = format!("(\n    locale: \"{}\",\n)\n", locale.code());
    fs::write(&tmp, content).map_err(|e| format!("write temp prefs failed: {e}"))?;
    if let Err(first_err) = fs::rename(&tmp, &path) {
        if path.exists() {
            fs::remove_file(&path).map_err(|e| format!("replace prefs failed: {e}"))?;
            fs::rename(&tmp, &path).map_err(|e| format!("rename prefs failed: {e}"))?;
        } else {
            return Err(format!("rename prefs failed: {first_err}"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_zh_and_en_cover_all_keys_non_empty() {
        assert_eq!(ALL_KEYS.len(), 123);
        for &key in ALL_KEYS {
            assert!(!key.as_id().is_empty());
            assert!(builtin_text(&LocaleId::ZhCn, key).is_some_and(|s| !s.trim().is_empty()), "missing zh {key:?}");
            assert!(builtin_text(&LocaleId::EnUs, key).is_some_and(|s| !s.trim().is_empty()), "missing en {key:?}");
        }
    }

    #[test]
    fn toggle_switches_zh_and_en_and_changes_output() {
        let mut cat = I18nCatalog::new(LocaleId::ZhCn);
        let zh = cat.text(MsgKey::MenuFile);
        assert_eq!(cat.toggle_zh_en(), &LocaleId::EnUs);
        let en = cat.text(MsgKey::MenuFile);
        assert_ne!(zh, en);
        assert_eq!(en, "File");
        assert_eq!(cat.toggle_zh_en(), &LocaleId::ZhCn);
    }

    #[test]
    fn ron_overlay_overrides_key_and_falls_back_gracefully() {
        let mut cat = I18nCatalog::new(LocaleId::EnUs);
        let n = cat.load_ron_overlay("en-US", "# comment\n(\n  \"MenuFile\": \"Custom File\", // inline\n  BtnSave: \"Save It\",\n)\n");
        assert_eq!(n, 2);
        assert_eq!(cat.text(MsgKey::MenuFile), "Custom File");
        assert_eq!(cat.text(MsgKey::BtnSave), "Save It");
        assert_eq!(cat.text(MsgKey::BtnUndo), "Undo");
        cat.set_locale(LocaleId::Custom("fr-FR".into()));
        assert_eq!(cat.text(MsgKey::MenuFile), "文件");
    }

    #[test]
    fn format_template_replaces_known_and_preserves_unknown() {
        let out = format_template("{a} + {b} = {missing} and {broken", &[("a", "1"), ("b", "2")]);
        assert_eq!(out, "1 + 2 = {missing} and {broken");
    }

    #[test]
    fn locale_pref_roundtrip_and_corrupt_fallback() {
        let path = editor_prefs_path();
        let backup = fs::read(&path).ok();
        save_locale_pref(&LocaleId::EnUs).unwrap();
        assert_eq!(load_saved_locale(), LocaleId::EnUs);
        fs::write(&path, "not valid ron !!!").unwrap();
        assert_eq!(load_saved_locale(), LocaleId::ZhCn);
        match backup {
            Some(bytes) => { fs::write(&path, bytes).unwrap(); }
            None => { let _ = fs::remove_file(&path); }
        }
    }
}
