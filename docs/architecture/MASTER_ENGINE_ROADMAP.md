# `09-rust-engine` 全景功能规划与优先级总路线图（Master Engine Roadmap）

> **编制原则**：重要且具架构杠杆的核心底座优先实施；品类相关或锦上添花的能力优先设计为 **UE 风格独立插件（`*.plugin.ron`）**，按 **P0 → P3** 分级排入路线图，严守「零 Lua、实机零回读视口、静态零 DLL、SDK SVH 零漂移」四条铁律。

---

## 一、已完成基线快照（Phase 1 → Phase 9C）

- **L0/L0.5 核心骨架**：16 线程 `bevy_ecs` 无头主机、单分配器 `engine_sdk.dll` + `engine_render_sdk.dll`（SVH 100% 不变）、`extern "C-unwind"` Panic 隔离、版本化 `.dll`/`.pdb` 源码断点热重载、`bevy_reflect` + RON 字段迁移。
- **渲染与视觉**：10-Pass 离屏 `Rgba16Float` HDR Cook-Torrance GGX PBR、`2048²×3` CSM 级联阴影、3 级 Multi-Mip Bloom、FXAA 3.11、Radiance `.hdr` IBL 天空盒、8 盏动态点光源、glTF 2.0 GPU LBS 64 骨骼蒙皮与交叉混合动画。
- **物理与音频**：`rapier3d 0.36` 刚体/Box/Capsule/TriMesh/Sensor/层掩码射线检测；`cpal 0.18` WASAPI 3D 音频 + 纯 `std` WAV（PCM 8/16/24/32 + f32）48 kHz 重采样 + 无锁 5 总线（`Master/BGM/SFX/UI/Voice`）混音。
- **编辑器与工作流**：独立静态 `editor_gpui 0.3.0`（DX12→DX11 零拷贝 200 FPS）、Project Hub、全中文/英文双语（i18n + `.ron` 扩展包）、Outliner 多选/枢轴/批量 Undo、原子 `layout.ron` 持久化、实体 3D Gizmo、PIE 快照回滚、`.prefab.ron`、资产目录自动监听热重载。
- **自动化与 AI 原生闭环**：原生无头 CLI（`project`/`scene`/`asset`/`plugin`/`capture`/`doctor`/`mcp`）、原生 MCP Server（10 个工具含 `viewport_capture` 无头 DX12 PNG 截图与 `engine_list_plugins`）、UE 风格 `*.plugin.ron` 注册表与拓扑依赖解析、`MITNC-1.0` 许可证、ADR-005 静态单体零 DLL 发布。

---

## 二、全景待开发功能清单（按 10 大领域 · 标注 Core vs Plugin 与优先级）

### 领域 1：插件生态、资产管线与工程基建

| 编号 | 功能项 | 优先级 | 形态 | 关键能力与验收标准 |
| :---: | --- | :---: | :---: | --- |
| **F-01** | **资产烘焙与 `.pak` 虚拟文件系统（Asset Cooker & Pak VFS）** | **P0** | Core VFS + Developer Plugin | 将 `.glb`/`.ktx2`/`.hdr`/`.wav`/`.ron` 烘焙为单一索引 `.pak`（含哈希校验、按需内存映射与发行版资产加密/压缩），消除散文件分发 |
| **F-02** | **编辑器内置插件管理器面板（Plugins Browser UI）** | **P1** | Editor UI | 读取 `PluginRegistry` 列表，可视化展示分类/依赖/加载阶段，支持勾选启停、依赖联动提示与一键热重载 |
| **F-03** | **崩溃转储与诊断包（Crash Minidump + Repro Bundle）** | **P1** | Developer Plugin | 捕获未处理异常生成轻量 `.dmp` + 最近 120 帧遥测 + 场景状态摘要，便于玩家/CI 快速定位 |
| **F-04** | **统一异步任务与流式 I/O 资产句柄系统（`AssetHandle<T>`）** | **P0** | Core (L0.5) | 替代路径字符串直传，支持引用计数、后台线程解码、占位资源回退与显存预算淘汰（LRU） |

### 领域 2：渲染管线进阶（Phase 10）

| 编号 | 功能项 | 优先级 | 形态 | 关键能力与验收标准 |
| :---: | --- | :---: | :---: | --- |
| **R-01** | **Clustered Forward+ 多光源（256+ 点/聚光灯）与聚光灯阴影** | **P1** | `plugin_render` | 突破当前 8 点光源上限，Compute 视锥分簇剔除 + Spot/Point Shadow Atlas |
| **R-02** | **屏幕空间环境光遮蔽（GTAO / SSAO）与法线/粗糙度贴图完善** | **P1** | `plugin_render` | 补齐切线空间 Normal Map、Emissive 自发光通道与半分辨率双边滤波 GTAO |
| **R-03** | **TAA 时间抗锯齿 + 运动矢量 + FSR / 动态分辨率缩放** | **P1** | `plugin_render` | 消除高光闪烁与细线锯齿，为复杂场景稳定 120+ FPS |
| **R-04** | **GPU Compute 粒子与拖尾特效插件** | **P2** | `plugin_gpu_particles` | 10 万级 GPU Compute 模拟发射器、碰撞体反弹、软粒子深度淡出与 `.ron` 特效预设 |
| **R-05** | **材质节点图（Material / Shader Graph → WGSL 编译）** | **P2** | `plugin_material_graph` | 可视化 PBR 材质编辑，纯 Rust 编译为 WGSL 并联动 `asset_watcher` 毫秒热重载 |
| **R-06** | **Bindless 纹理数组、GPU-Driven Multi-Draw Indirect 与 Meshlet** | **P3** | `plugin_render` (Next) | 面向 AAA 级大场景万级 DrawCall 吞吐与 GPU 视锥/遮挡剔除 |
| **R-07** | **实时全局光照（DDGI / 烘焙 Lightmap / 反射探针）** | **P3** | `plugin_gi` | 漫反射探针体 + 局部 Box-Projected 反射探针 |

### 领域 3：物理与角色动力学

| 编号 | 功能项 | 优先级 | 形态 | 关键能力与验收标准 |
| :---: | --- | :---: | :---: | --- |
| **P-01** | **运动学角色控制器（Kinematic Character Controller）** | **P0** | `plugin_physics` | 坡度限制、自动上台阶、贴地吸附、防穿透滑墙与移动平台跟随（3D 游戏刚需） |
| **P-02** | **关节约束（Joints）与布娃娃（Ragdoll）** | **P1** | `plugin_physics` | 固定/铰链/球窝/弹簧关节，死亡瞬间从骨骼动画无缝切换至物理布娃娃 |
| **P-03** | **碰撞事件回调队列与触发器体积（Trigger Events）** | **P0** | `plugin_physics` | `CollisionStarted/Stopped` ECS 消息，直接驱动音效、拾取与关卡机关 |
| **P-04** | **布料与软体模拟（XPBD Cloth）** | **P3** | `plugin_cloth` | 披风/旗帜/软体挂饰的轻量 GPU/多线程 XPBD 插件 |

### 领域 4：骨骼动画与角色表现

| 编号 | 功能项 | 优先级 | 形态 | 关键能力与验收标准 |
| :---: | --- | :---: | :---: | --- |
| **A-01** | **动画状态机与 1D/2D 混合空间（Blend Space）** | **P0** | `plugin_character_anim` | 待机/走/跑/跳按速度与方向连续混合、层遮罩（上半身攻击+下半身奔跑）与动画事件通知 |
| **A-02** | **逆向运动学（Two-Bone IK / FABRIK / LookAt）与 Root Motion** | **P1** | `plugin_character_anim` | 脚部贴合斜坡地形、头部注视目标与根骨骼位移同步到角色控制器 |
| **A-03** | **Morph Targets（BlendShapes）表情与形变动画** | **P2** | `plugin_render` + 动画 | glTF Morph Target 权重驱动面部表情与受击形变 |

### 领域 5：输入系统与游戏玩法架构（严守零 Lua）

| 编号 | 功能项 | 优先级 | 形态 | 关键能力与验收标准 |
| :---: | --- | :---: | :---: | --- |
| **G-01** | **增强型输入映射系统（Enhanced Input）** | **P0** | `plugin_input` | 键鼠 + 手柄（XInput/RawInput）、Action/Axis 抽象、输入上下文栈（UI/探索/战斗）、连按/蓄力/死区 |
| **G-02** | **游戏内运行时 UI 框架（Runtime HUD / Canvas）** | **P0** | `plugin_runtime_ui` | 独立于编辑器的轻量游戏内 UI（血条、准星、菜单、多语言文本渲染、锚点自适应） |
| **G-03** | **纯 Rust + RON 可视化行为树 / 状态机节点图** | **P2** | `plugin_behavior_graph` | 严禁 Lua；以纯 Rust 强类型节点 + `.ron` 资产驱动 AI 决策与关卡事件编排 |
| **G-04** | **Gameplay Tag 与技能/属性框架（GAS 风格）** | **P2** | `plugin_gameplay_abilities` | 层级标签、Buff/Modifier 数值栈、冷却与消耗，面向 RPG/肉鸽/动作游戏 |

### 领域 6：AI 导航与关卡大世界

| 编号 | 功能项 | 优先级 | 形态 | 关键能力与验收标准 |
| :---: | --- | :---: | :---: | --- |
| **W-01** | **NavMesh 导航网格烘焙、A* 寻路与避障（RVO）** | **P1** | `plugin_navmesh` | 从场景静态碰撞体烘焙导航网格，支持多代理动态避障与离网跳跃链接 |
| **W-02** | **地形系统（Heightmap / Splatmap）与植被 GPU 实例化** | **P2** | `plugin_terrain` | CDLOD 地形分块、多图层混合笔刷、草地/树木 GPU 实例化与风场摆动 |
| **W-03** | **子关卡（Sub-Level）与开放世界区块流式加载（World Partition / HLOD）** | **P3** | `plugin_world_streaming` | 按相机空间网格异步加卸载实体区块，配合显存池预算控制 |

### 领域 7：音频系统进阶

| 编号 | 功能项 | 优先级 | 形态 | 关键能力与验收标准 |
| :---: | --- | :---: | :---: | --- |
| **S-01** | **OGG Vorbis / Opus 压缩音频解码与大文件流式环形预读** | **P1** | `plugin_spatial_audio` | 降低 BGM 内存占用，避免整首长音乐常驻未压缩 PCM |
| **S-02** | **3D 混响区（Reverb Zones）、射线遮挡滤波与随机音轨容器** | **P2** | `plugin_spatial_audio` | 洞穴/室内空间混响、穿墙低通衰减、脚步声多样本随机变调 |

### 领域 8：网络联机与无头服务器

| 编号 | 功能项 | 优先级 | 形态 | 关键能力与验收标准 |
| :---: | --- | :---: | :---: | --- |
| **N-01** | **无头 Dedicated Server 与组件状态同步（Replication）插件** | **P2** | `plugin_netcode` | 充分发挥 `engine_host` 无头与 `8.7 MB` 极简优势，UDP 可靠/不可靠信道、实体复制、客户端预测与插值 |
| **N-02** | **确定性帧同步 / 回滚网络（GGPO 风格）** | **P3** | `plugin_rollback_net` | 面向格斗/动作双人联机，利用 ECS 状态快照实现低延迟回滚 |

### 领域 9：编辑器生产力与过场工具

| 编号 | 功能项 | 优先级 | 形态 | 关键能力与验收标准 |
| :---: | --- | :---: | :---: | --- |
| **E-01** | **视口拖拽框选可视化 + 网格/角度/顶点吸附（Snapping）** | **P1** | `editor_gpui` | 补齐 Phase 8B 框选 UI 叠加框、多实体联动拖拽与 `0.5m / 15°` 吸附开关 |
| **E-02** | **编辑器音频 5 总线调音台面板（Audio Mixer UI）** | **P2** | `editor_gpui` | `Master/BGM/SFX/UI/Voice` dB 推子、静音/独奏按钮与电平表，直连 Phase 8C 混音器 |
| **E-03** | **过场动画时间轴（Sequencer）与相机轨道插件** | **P2** | `plugin_sequencer` | 关键帧曲线编辑、多机位切换、音频与动画轨道同步播放 |
| **E-04** | **GPU Timestamp Pass 耗时分析器与显存预算视图** | **P1** | `plugin_gpu_profiler` | 在 Profiler 面板展示 10-Pass 每通道微秒耗时与每类显存占用明细 |

### 领域 10：跨平台后端（Phase 9A）

| 编号 | 功能项 | 优先级 | 形态 | 关键能力与验收标准 |
| :---: | --- | :---: | :---: | --- |
| **X-01** | **macOS 零拷贝后端（`IOSurface` + Metal）** | **P2** | Platform Backend | 实现 `SharedSurfaceRing` macOS 版本（规格已在 `PHASE9_CROSSPLATFORM_MCP_SPEC.md` 冻结） |
| **X-02** | **Linux 零拷贝后端（`DMA-BUF` + Vulkan）** | **P2** | Platform Backend | 实现 `SharedSurfaceRing` Linux 版本 + `drm` 同步原语 |
| **X-03** | **WebGPU / Android 移动端导出目标** | **P3** | Platform Export Plugin | 面向轻度 3D 与移动端验证导出 |

---

## 三、建议推进节奏（按 ROI 与架构杠杆排序）

1. **Sprint A（当前已完成）**：UE 风格 `*.plugin.ron` 插件系统 + MCP/CLI 无头 DX12 `viewport_capture` 闭环（10 个 MCP 工具）。
2. **Sprint B（下一步最硬核核心）**：`F-04` 异步 `AssetHandle<T>` + `F-01` `.pak` 资产烘焙 VFS + `P-01/P-03` 角色控制器与碰撞事件队列。
3. **Sprint C（可真正做完整 3D 游戏的最后一公里）**：`G-01` 增强型输入（键鼠+手柄）+ `G-02` 游戏内 Runtime HUD UI + `A-01` 动画状态机与混合空间。
4. **Sprint D（画面与开发体验跃升）**：`R-01/R-02` Clustered Forward+ / GTAO / Normal+Emissive + `E-01/F-02` 编辑器插件面板与吸附框选。
5. **Sprint E（按项目品类自由插拔 UE 风格插件）**：`W-01` NavMesh、`R-04` GPU 粒子、`N-01` Dedicated Server、`G-03` 纯 Rust 行为树、`X-01/02` 跨平台后端。
