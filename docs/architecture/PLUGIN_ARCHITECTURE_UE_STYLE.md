# UE 风格模块化插件架构规范（`09-rust-engine` · Phase 9C）

> **核心原则**：核心引擎保持极致精简、稳定 ABI 与 SVH 零漂移；渲染、物理、音频、AI 寻路、粒子、联机、地形、过场动画与开发诊断工具全部按 **Unreal Engine `*.uplugin` 范式** 以 `*.plugin.ron` 插件形态解耦管理。

---

## 1. 分层边界：Core Engine vs UE 风格插件

| 层级 | 模块 | 归属 | 说明 |
| --- | --- | --- | --- |
| **L0 宿主** | `engine_host` | **Core** | Frame Safe Point、窗口/无头主循环、版本化 `.dll`+`.pdb` 镜像热重载、`PluginRegistry`、CLI/MCP 入口、DXGI 共享环 |
| **L0.5a 基础 SDK** | `engine_sdk` (`dylib`+`rlib`) | **Core** | 唯一 `System` 全局分配器、`bevy_ecs`/`bevy_tasks`/`bevy_reflect 0.20.1`、`HotSystem`/`EngineSet`、`SDK_ID` ABI 校验、核心基础组件 |
| **L0.5b 渲染 SDK** | `engine_render_sdk` (`dylib`+`rlib`) | **Core** | `wgpu 31` DX12 + `SlotMap` 持久显存池（`creation_count == 1`）、`SharedSurfaceRing`、`RenderPluginVTable` |
| **控制面协议** | `engine_ipc` | **Core** | 无状态跨进程 JSON-Line BRP 协议（Named Pipe），服务于编辑器与 MCP Server |
| **L1/L2 引擎与业务插件** | `plugins/<id>/<id>.plugin.ron` | **Plugin** | 所有可选渲染器、物理、音频、玩法逻辑、粒子、AI、联机、地形、工具面板、测试探针 |

### 强制架构红线

1. **禁止引入 Lua**：所有游戏逻辑与扩展均使用纯 Rust 热重载插件或纯 Rust + `.ron` 数据驱动节点图。
2. **双态编译零外部 DLL（ADR-005）**：开发期编为 `cdylib` 走版本化 `.dll`/`.pdb` 热重载；Release 启用 `--features static-plugins` 时所有内置插件切换为 `rlib`（通过 `static-link` feature 屏蔽 `#[unsafe(no_mangle)]` 防重名）静态打入单体 `engine_host.exe`，保持 **0 外部 DLL**。
3. **L0.5 SDK 绝对洁净（SVH 不变性）**：任何具体插件的第三方 crate（如 `rapier3d`、`cpal`、未来寻路/网络库）严禁泄漏进 `engine_sdk` 或 `engine_render_sdk`，保证单编任意插件时 `engine_sdk.dll` / `engine_render_sdk.dll` SVH 哈希 100% 不变。
4. **插件私有资源卸载归属**：含非核心类型或独立线程的资源（如 `cpal::Stream`、`rapier3d` 物理世界）由插件私有持有，在 `on_unload` 内确定性 `stop -> drop -> join`，严禁残留指向已卸载 DLL 代码段的析构器或回调指针。

---

## 2. `*.plugin.ron` 清单契约（对标 UE5 `*.uplugin`）

每个插件位于 `plugins/<plugin_id>/<plugin_id>.plugin.ron`（或工程目录下的 `<project>/plugins/`），由纯 `std` 模块 [`crates/engine_host/src/plugin_registry.rs`](../../crates/engine_host/src/plugin_registry.rs) 自动发现与校验：

```ron
(
    schema_version: 1,
    id: "plugin_spatial_audio",
    display_name: "Spatial 3D Audio & 5-Bus Mixer",
    version: "0.7.0",
    category: Runtime,              // Runtime | Editor | Developer | ContentOnly
    loading_phase: PostDefault,     // EarliestPossible -> PreDefault -> Default -> PostDefault -> PostEngineInit
    enabled_by_default: false,
    can_contain_content: true,
    hot_reloadable: true,
    abi_version: 1,
    dylib_stem: Some("plugin_spatial_audio"), // ContentOnly 必须为 None
    dependencies: [
        (id: "plugin_physics", optional: true),
    ],
    author: "09-rust-engine",
    description: "48kHz stereo cpal WASAPI 3D spatial audio and 5-bus mixer.",
)
```

### 依赖解析与生命周期规则

1. **拓扑排序与加载阶段**：`PluginRegistry::resolve_load_order()` 使用 Kahn 拓扑排序 + `(LoadingPhase, id)` 最小堆确定性决胜：
   - 依赖边严格优先（若 `Default` 插件依赖 `PostDefault` 插件，仍先加载被依赖项）；
   - 检测缺失必需依赖（`MissingDependency`）与依赖环（`CyclicDependency`）；
   - `optional: true` 依赖未安装或未启用时不阻断加载，但若同时启用仍强制先于依赖方加载。
2. **启停保护**：
   - `set_enabled(id, true)`：自动校验并传递启用所有未启用的必需依赖；
   - `set_enabled(id, false)`：若存在已启用插件对其有必需依赖，直接拒绝并返回 `DependentStillEnabled`。
3. **CLI 与 MCP 统一接入**：
   - CLI：`engine_host cli plugin list|validate|info [--dir plugins] [--json]`
   - MCP：`engine_list_plugins` 工具返回完整插件目录与拓扑 `load_order`，供外部 AI 决策。

---

## 3. 核心 vs 插件决策矩阵（后续功能归位指南）

| 能力域 | 归类 | 推荐插件 ID / 阶段 | 理由 |
| --- | :---: | --- | --- |
| ECS 调度、热重载帧安全点、资产监听、CLI/MCP 宿主 | **Core (L0/L0.5)** | 内置 | 全引擎共享底层骨架，不可拆分 |
| DX12 HDR PBR 渲染器 | **Runtime Plugin** | `plugin_render` (`PreDefault`) | 支持无头服务器零渲染开销与 `41ms` 渲染热重载 |
| 刚体物理与射线检测 | **Runtime Plugin** | `plugin_physics` (`Default`) | 隔离 `rapier3d`，非物理工具/服务端可关闭 |
| 3D 空间音频与 5 总线混音 | **Runtime Plugin** | `plugin_spatial_audio` (`PostDefault`) | 隔离 `cpal` WASAPI 线程与编解码 |
| GPU Compute 粒子与拖尾 | **Runtime Plugin** | `plugin_gpu_particles` (`PostDefault`) | 依赖 `plugin_render`，按项目品类启用 |
| NavMesh 导航网格与寻路 | **Runtime Plugin** | `plugin_navmesh` (`Default`) | 纯 Rust 寻路计算，隔离多边形构建依赖 |
| 纯 Rust+RON 行为树 / 状态机节点图 | **Runtime + Editor** | `plugin_behavior_graph` (`Default`) | 替代 Lua 的数据驱动玩法编排 |
| 地形系统 + 植被实例化 | **Runtime + Editor** | `plugin_terrain` (`Default`) | 依赖 `plugin_render` + `plugin_physics`（可选） |
| 角色控制器 / IK / 混合树 | **Runtime Plugin** | `plugin_character_anim` (`Default`) | 扩展骨骼动画到动作游戏级 |
| 联机同步 / 无头 Dedicated Server | **Runtime Plugin** | `plugin_netcode` (`PreDefault`) | 独立网络栈，单机零开销 |
| 过场动画 Sequencer | **Editor + Runtime** | `plugin_sequencer` (`PostDefault`) | 曲线轨道与镜头编排 |
| 资产烘焙与 `.pak` VFS 打包器 | **Developer Plugin / CLI** | `plugin_asset_cooker` | 发布期资产压缩、纹理转码与虚拟文件系统 |
| 性能热点捕获 / 内存探针 / Mock 探针 | **Developer Plugin** | `plugin_mock_audio`, `plugin_gpu_profiler` | 仅开发/CI 启用，不进入最终发行包 |
| 材质包 / 示例场景模板 | **ContentOnly Plugin** | `content_starter_pack` | `dylib_stem: None`，零代码纯资产扩展 |
