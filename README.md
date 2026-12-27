# 09-rust-engine

[![License: MITNC-1.0](https://img.shields.io/badge/License-MIT%20%2B%20NO%20CLAUDE%20(MITNC--1.0)-d9534f.svg)](LICENSE)

> **🚧 状态：积极研发中（Active Development / WIP）**  
> 本仓库目前处于持续迭代阶段，架构与 API 仍在演进中。当前已公开的代码均通过 Windows x64 真机 DX12 验证层与自动化回归测试。

一款面向高性能与极速迭代体验的自研多线程 **Rust 3D 游戏引擎**：**Headless 优先 · 双进程零拷贝视口 · 单 SDK `dylib` 热重载 · 极简静态单体发布**。

![Editor Live Workstation](docs/design/editor_phase3d_wave3_live.png)

---

## 核心特色

- **双进程完全解耦 + GPU 零拷贝视口**：无头引擎进程 `engine_host` 与独立静态链接的桌面编辑器 `editor_gpui`（`gpui 0.3.0`）通过 Windows **DXGI 共享纹理三缓冲 + 共享 `ID3D12Fence`** 实现 DX12 → DX11 零 CPU 回读直出，并通过 Named Pipe JSON-Line（BRP 风格）通信。引擎崩溃或热重启时编辑器自动重连，编辑器热重载不丢失引擎状态与显存。
- **全 Rust 热重载 + 保留源码级断点调试**：基于 `L0.5` 双层共享 SDK（`engine_sdk.dll` + `engine_render_sdk.dll`）实现唯一全局分配器与 `Full Swap` 动态库替换；通过版本化目录同步镜像 `.dll` + `.pdb`，热重载后的游戏逻辑与渲染插件仍可直接命中 LLDB/CodeLLDB 源码行断点，且支持 `bevy_reflect` + RON 字段热迁移与 `extern "C-unwind"` 跨 FFI Panic 安全隔离。
- **Headless 优先 & 极简静态单体发布（ADR-005）**：渲染、物理、空间音频均为运行期可热插拔子系统，无头模式零图形/音频开销；Release 模式启用 `--features static-plugins` + Thin-LTO，可将整个引擎（含 `bevy_ecs` + `wgpu` + `rapier3d` + `cpal`）编译为 **`8.31 MiB`（8,718,336 B）** 单体 `engine_host.exe`，零外部 DLL 依赖。
- **10-Pass 离屏 HDR PBR 渲染管线**：基于自研 `wgpu 31` DX12 渲染管线，包含 `2048×2048`×3 级联 CSM 方向光阴影（3×3 PCF）、线性 `Rgba16Float` HDR Cook-Torrance GGX PBR（支持 8 盏动态点光源、程序化天空盒、Fresnel 半球 IBL 与 Radiance `.hdr` 环境贴图）、3 级 Bloom 降/升采样帐篷滤波金字塔、FXAA 3.11、ACES Filmic 色调映射 + Vignette + 指数雾，以及无泛光清晰 SDR 编辑器线框与 3D Gizmo 叠加层。
- **现代 DCC 风格桌面工作站编辑器**：内置 Outliner 层级树、实时反射 Inspector（含 `POST-PROCESSING (HDR)` 交互调参）、Assets 资产浏览器、Move/Rotate/Scale 3D Gizmo、视口射线拾取、128 步 Undo/Redo、`.ron` 场景与 `.prefab.ron` 预制体序列化、Play-in-Editor (PIE) 快照精准回滚，以及 120 帧滚动性能分析器与 48 帧火焰柱状图。

---

## 真机实测基线（Windows x64 · RTX 3070 · DX12 验证层开启）

| 维度 | 实测数据 | 说明 |
| --- | --- | --- |
| **1080p 零拷贝视口帧率** | **200.0 FPS** | DX12 → DX11 零 CPU 回读，30s 连续缩放 254 次重建 0 黑帧 |
| **渲染插件热重载** | **41.66 ms** | Host `SlotMap` 持久显存池 `creation_count = 1`，后处理与纹理零丢失 |
| **游戏逻辑热重载** | **1.17 s ~ 1.46 s** | 16 线程 10,000 实体并行更新，27 次连续真实重编重载 0 崩溃 |
| **静态单体发布包体积** | **9.31 MB** | `v0.8.0` `--features static-plugins` Thin-LTO（静态内嵌全部 10 个 UE 插件），`dumpbin` 验证 0 外部 DLL 依赖 |
| **DX12 验证层错误** | **0** | 全程开启 `D3D12SDKLayers.dll` 校验（含无头 PNG 截图） |
| **测试与编译质量** | **135 / 135 通过 · 0 warnings** | 全工作区（105）+ 独立编辑器（30）+ 架构契约测试（30）+ 静态 Release 均零警告 |

---

## 架构总览

```mermaid
flowchart LR
    subgraph EngineProc["引擎进程 (engine_host · L0)"]
        SDK["L0.5a engine_sdk.dll<br/>bevy_ecs / bevy_tasks / bevy_reflect"]
        RSDK["L0.5b engine_render_sdk.dll<br/>wgpu 31 (DX12) / SlotMap 显存池"]
        PLogic["L2 plugin_logic (热重载)"]
        PRender["L1 plugin_render (10-Pass HDR)"]
        PPhys["L1 plugin_physics (rapier3d)"]
        PAudio["L1 plugin_spatial_audio (cpal WASAPI)"]
        SDK --> PLogic & PPhys & PAudio
        RSDK --> PRender
    end

    subgraph EditorProc["独立编辑器进程 (editor_gpui · 静态链接)"]
        UI["GPUI 0.3.0 工作站 UI<br/>Outliner / Inspector / Profiler / Assets"]
        VP["DX11 零拷贝视口<br/>OpenSharedResourceByName + Fence"]
    end

    PRender -- "DXGI Shared Handle (零拷贝)" --> VP
    EngineProc <-- "Named Pipe JSON-Line (BRP IPC)" --> EditorProc
```

---

## Workspace 结构

- **核心引擎 Workspace（根 `Cargo.toml`，Rust Edition 2024）**：
  - `crates/engine_ipc`：跨进程无状态控制面协议（Named Pipe JSON-Line，含 BRP 反射读写、PIE、预制体、后处理与性能遥测）
  - `crates/engine_sdk`（`L0.5a` `dylib`/`rlib`）：唯一 `System` 全局分配器、`bevy_ecs`/`bevy_tasks`/`bevy_reflect 0.20.1` 重导出、`HotSystem`/`EngineSet`、`SDK_ID` ABI 校验、核心反射组件（`Transform3D`、`MaterialPbr`、`PointLight3D`、`ParentEntity`、`RigidBody3D`、`AudioEmitter3D`）与 `full_swap` 字段迁移
  - `crates/engine_render_sdk`（`L0.5b` `dylib`/`rlib`）：`wgpu 31.0.1`（DX12 + WGSL）、`glam 0.34`、`SlotMap` 持久显存池、`SharedSurfaceRing` 抽象、`RenderPluginVTable`
  - `crates/engine_host`（`L0` `bin`）：无头主机、Frame Safe Point、版本化 `.dll`+`.pdb` 镜像加载器、DX12 共享表面环、零依赖 `.glb`/`.ktx2` 加载器、`.ron` 场景/预制体序列化、3D 射线拾取、120 帧 `FrameProfiler`、静态发布桥接
  - `crates/plugin_render`（`L1` `cdylib`/`rlib`）：10-Pass 离屏 HDR PBR + 级联阴影 + 3 级 Bloom + FXAA + ACES + 天空盒 + 调试线框与 3D Gizmo
  - `crates/plugin_physics`（`L1` `cdylib`/`rlib`）：`rapier3d 0.36.1` 真实刚体物理插件
  - `crates/plugin_spatial_audio`（`L1` `cdylib`/`rlib`）：`cpal 0.18.2` 48 kHz 立体声 WASAPI 空间音频与 5 总线 WAV 混音插件
  - `crates/plugin_input` / `crates/plugin_runtime_ui` / `crates/plugin_navmesh` / `crates/plugin_behavior_graph` / `crates/plugin_netcode`（UE 风格 `L1` `cdylib`/`rlib` + `plugins/*/*.plugin.ron`）：增强输入栈、7 点锚点 Runtime HUD、NavMesh 寻路与 RVO 避障、纯 Rust 零 Lua 行为树 AI、无头 Dedicated Server 状态同步插件
  - `crates/plugin_logic` / `crates/plugin_mock_audio`：热重载游戏逻辑与可开关模拟音频插件
- **独立编辑器 Workspace（`editor/`，显式 `-C prefer-dynamic=no` 静态链接）**：
  - `editor/patches/{gpui, gpui_renderer_d3d11}`：基于官方 `0.3.0` 的最小 2-crate 补丁（补齐 Windows DX11 `draw_surfaces` 零拷贝与 `#236` 修复）
  - `editor/src/`：四区 DCC 工作站界面（Outliner、Inspector、Assets 浏览器、Profiler 48 帧柱状图、Gizmo 交互、128 步 Undo/Redo）
- **文档与自动化验收**：
  - `docs/DESIGN.md` & `docs/design/`：工作站设计规范与真机截图
  - `docs/architecture/`：Phase 8A–9B 冻结工程规格与独立可编译 Rust 2024 API 契约（资产热重载、多选布局、音频总线、跨平台零拷贝、BRP→MCP 闭环）
  - `docs/ai-context/` & `docs/research/`：已归档架构决策（ADR-001 ~ ADR-006）与早期热重载实测笔记
  - `docs/review/`：**人工审核中心** — 把待验收截图与设计稿并排展示，直接勾选通过/需修改并写意见；结果保存在本地 `review-results.json`，不提交 Git（用法见 [`docs/review/README.md`](docs/review/README.md)）
  - `scripts/verify_*.ps1`：覆盖 PoC-A、PoC-B 及 Phase 3B ~ Phase 7D 的端到端自动化验收脚本

---

## 快速开始（Windows x64）

> **环境要求**：Windows 10/11 x64、MSVC Build Tools、Rust 工具链（`rust-toolchain.toml`）与 `rust-lld`（如本地路径不同，可调整 `.cargo/config.toml` 中的 `linker` 配置）。

```powershell
# 1. 编译核心引擎 Workspace 与独立 GPUI 编辑器
cargo build --workspace
Push-Location .\editor; cargo build; Pop-Location

# 2. 双进程交互运行（终端 A 启动带 DX12 零拷贝渲染的引擎，终端 B 启动编辑器）
cargo run -p engine_host -- --render --dx12-validation
.\editor\target\debug\editor_gpui.exe

# 3. 编译极简静态单体 Release（零外部 DLL 依赖）
cargo build --release -p engine_host --features static-plugins

# 4. 运行核心端到端自动化验收（示例）
pwsh -NoProfile -File .\scripts\verify_phase5a.ps1
pwsh -NoProfile -File .\scripts\verify_phase3c_static.ps1
```

---

## 工程避坑记录（Windows MSVC + Bevy 0.20 + wgpu 31 + GPUI 0.3）

1. **避免 `SYSTEM_SET_INTERNER` 悬垂 vtable**：插件系统统一经 `engine_sdk::hot_system(...)` 注册，防止 `SystemTypeSet<F>` 在 DLL 卸载后残留悬垂指针。
2. **跨 FFI `panic!()` 必须使用 `extern "C-unwind"`**：`extern "C"` 会直接 `abort`，导致主机 `catch_unwind` 无法拦截插件异常。
3. **版本化目录镜像 `.pdb`**：按 `target/hot_shadow/<plugin>_v<N>/<plugin>.{dll,pdb}` 镜像后，LLDB/CodeLLDB 可直接命中热重载 DLL 源码断点，且不会锁死 `target/debug/*.pdb`。
4. **Windows PE 65,535 导出上限与 `L0.5` 拆分**：拆分 `engine_sdk`（ECS/Reflect）与 `engine_render_sdk`（仅启用 `wgpu` DX12 + WGSL），并在 Workspace 根统一传递特性，确保单编插件时两个 SDK DLL 的 SVH 哈希 100% 不变。
5. **独立子 Workspace 覆写 `-C prefer-dynamic=no`**：`editor/.cargo/config.toml` 显式关闭动态链接，确保编辑器完全独立于引擎进程，并兼容 `subsecond` UI 热重载。
6. **插件卸载资源归属**：物理世界与音频混音器等含插件私有类型/线程的状态保留在插件内部并在 `on_unload` 显式清理与 `join`，避免 Host `World` 在卸载后调用失效析构函数。

---

## 研发路线概览（进行中）

- [x] **Phase 1–2**：无头多线程 ECS 热重载（PoC-A）与双进程零拷贝 DX12→DX11 GPUI 视口（PoC-B）
- [x] **Phase 3A–3F**：DCC 工作站、ADR-005 静态单体发布、GGX PBR、2048² 软阴影、Rapier3D 物理、cpal WASAPI 空间音频、`.glb`/`.ktx2` 加载、3D Gizmo、`.ron` 场景序列化与 Undo/Redo
- [x] **Phase 4A–4F**：多实体动态实例化、视口射线拾取、8 盏动态点光源、资产浏览器、天空盒 IBL、父子层级、PIE 快照回滚、`.prefab.ron` 预制体、120 帧 Profiler
- [x] **Phase 5A–5C**：10-Pass 离屏 `Rgba16Float` HDR 后处理管线（3 级 Bloom 金字塔 + FXAA 3.11）、3 级联 CSM 方向光阴影、Radiance `.hdr` 环境贴图与 IBL
- [x] **Phase 6A–6C**：glTF 2.0 骨骼蒙皮与 GPU LBS 动画状态机、Rapier3D 多碰撞体/层级掩码/传感器/射线检测、纯 Rust Win32 GUI 自解压安装包（`v0.6.0`）
- [x] **Phase 7（`v0.7.0` 已完成）**：Project Hub 启动项目流（`Empty 3D` 默认 0 演示方块 + 光照天空与网格）、全中文 UE5 风格 Level Editor 布局、实体 3D 三轴 Gizmo（8 边圆柱 + 12 边圆锥，清深度自遮挡）、`1.03x` 外包选择线框与右上角带连线 XYZ 方位球（48/48 单测、静态 Release 与多模态视觉 QA 3/3 PASS）
- [x] **Phase 8A–8E（全部已完成）**：零依赖资产目录监听自动热重载（8A）、编辑器多选/框选数学/枢轴切换/合并 Undo 批与原子 `layout.ron` 持久化（8B）、纯 `std` 外部 WAV 解码与 5 总线无锁音频混音（8C）、引擎原生无头 CLI（8D：`project/scene/asset/doctor/mcp` + `--json`）、编辑器多语言 i18n（8E：`zh-CN`/`en-US` 123 键 100% 覆盖 + `locales/*.ron` + 顶栏一键热切换）；**88/88 单测 0 告警**、SVH 100% 不变、静态单文件 **`8.71 MB`** 零 DLL PASS
- [x] **Phase 9B+ / 9C（已完成）**：引擎原生 MCP Server 升级至 **10 工具**（新增按需无头 DX12 PNG 截图 `viewport_capture` 与 `engine_list_plugins`）+ CLI `capture` / `plugin list|validate|info` + UE 风格模块化插件架构（`plugins/*/*.plugin.ron` 注册表 + Kahn 拓扑依赖）；**102/102 单测 0 告警**、静态单文件 **`8.85 MB`** 零 DLL PASS
- [x] **Phase 10 Sprint B（已完成）**：纯 `std` `.pak` 资产烘焙器 & 分层 VFS（`09RPAK01` + FNV-1a 校验 + `cli pak pack|inspect|verify`）+ 代际 `AssetHandle<T>` LRU 缓存 + Rapier3D 运动学角色控制器（自动登台阶/坡度/滑墙）与碰撞/触发器事件队列；**108/108 单测 0 告警**、SVH 100% 不变、静态单文件 **`8.94 MB`** 零 DLL PASS
- [x] **Phase 10 Sprint C（全部 P0 完成）**：新建 UE 风格 `plugin_input`（优先级遮蔽上下文栈 + 死区 + 边沿检测）与 `plugin_runtime_ui`（7 点锚点 Runtime HUD、血条/准星/按钮焦点导航，7 份 UE 插件清单）+ 纯 Rust 动画状态机 / `BlendSpace1D` / 解析式 Two-Bone IK；**121/121 单测 0 告警**、静态单文件 **`9.04 MB`** 零 DLL PASS
- [x] **Phase 11 Sprint D（`v0.8.0` 阶段收口 · 10 大 UE 插件完备）**：新建第 8/9/10 个 UE 风格插件 `plugin_navmesh`（碰撞体自动烘焙 + 防切角 8 向 A* + LOS 平滑 + RVO 避障）、`plugin_behavior_graph`（纯 Rust 零 Lua 行为树 + 黑板 + 冷却）与 `plugin_netcode`（`09NT` 二进制编解码 + 快照插值 + 预测纠偏 + UDP loopback 同步；10 份 UE 插件清单）+ [`DSH_HANDOFF_GUIDE.md`](docs/architecture/DSH_HANDOFF_GUIDE.md) 自主交接包与 Sprint D/E 冻结契约；**135/135 单测 + 30/30 契约测试 0 告警**、静态单文件 **`9.31 MB`** 零 DLL + `editor_gpui.exe` **`18.68 MB`** 打包载荷就绪 PASS
- [ ] **Phase 11 Sprint D 剩余 P1 & Sprint E（后续由 `dsh` 按交接指南推进）**：Clustered Forward+/GTAO/Normal+Emissive/TAA、OGG 流式混响、编辑器插件浏览器/调音台 UI、`plugin_gpu_particles`、跨平台零拷贝（Phase 9A）等（详见 [`docs/architecture/DSH_HANDOFF_GUIDE.md`](docs/architecture/DSH_HANDOFF_GUIDE.md) 与 [`MASTER_ENGINE_ROADMAP.md`](docs/architecture/MASTER_ENGINE_ROADMAP.md)）

---

## 许可证（License）

本项目原创源码、着色器、脚本与文档采用 **[MIT + NO CLAUDE License (MITNC-1.0)](LICENSE)**（`SPDX-License-Identifier: LicenseRef-MITNC-1.0`）：

- 除协议第 2 条定义的受限主体（Anthropic, PBC 及其关联实体、爬虫与 Claude 系列模型）外，其余个人与商业主体均可享有标准 MIT 级别的免费使用、修改、分发与商用权限；同时明确依据欧盟 DSM 指令第 4(3) 条对受限主体保留全部文本与数据挖掘（TDM）权利。
- **说明**：因包含针对特定主体的排除条款，MITNC-1.0 属于 **Source-Available（源码可用）** 协议，而非 OSI 认证的标准开源协议。
- 仓库内包含的第三方补丁目录（如 `editor/patches/gpui` 与 `editor/patches/gpui_renderer_d3d11`，Apache-2.0，Zed Industries）及其他 Cargo 依赖继续遵循各自上游原始许可证，详见 **[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)**。
