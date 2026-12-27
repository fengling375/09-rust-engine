# `dsh` 自主开发交接指南与 `v0.8.0` 后路线图

> 放置位置：`09-rust-engine/docs/architecture/DSH_HANDOFF_GUIDE.md`  
> 适用前提：`09-rust-engine` 已完成 `v0.8.0` 收口。本文供后续直接用 `dsh` 在本机继续开发使用；所有路径相对仓库根 `D:\Projects\GameProject\09-rust-engine`（若实际仓库位置不同，以 `Cargo.toml` 所在目录为 `<repo>`）。

## 1. `v0.8.0` 里程碑基线快照

### 1.1 已交付能力基线

- **10 个 UE 风格模块化插件**：开发态为版本化 `.dll + .pdb` 热重载，ADR-005 发布态全部静态链接进 `engine_host.exe`。
- **渲染与视口**：10-Pass HDR PBR 渲染，DX12 渲染 → DXGI 共享表面 → DX11/GPUI 零拷贝视口；实时视口禁止 CPU 像素回读。
- **宿主与工具链**：原生 CLI（`engine_host cli ...`、`--json`、`--lang`）、stdio MCP **10 个工具**（含 `engine_list_plugins`、`viewport_capture`、`engine_get_profiler_stats` 等）、`zh-CN` / `en-US` 双语言热切换。
- **资产与发布**：纯 `std` `.pak` VFS 与 `AssetHandle<T>`；ADR-005 静态单体发布，0 业务/运行时外部 DLL（仅系统 DLL）。

### 1.2 10 大插件清单与加载阶段

描述文件统一放在 `plugins/<id>/<id>.plugin.ron`，由 `crates/engine_host/src/plugin_registry.rs` 自动发现。合法 `loading_phase` 顺序为：
`EarliestPossible → PreDefault → Default → PostDefault → PostEngineInit`。
实际加载顺序由 `resolve_load_order()` 用 **Kahn 拓扑排序 + `(LoadingPhase, id)` 最小堆决胜**：依赖边优先于阶段名（例如依赖方在 `Default`、被依赖方在 `PostDefault`，被依赖方仍先加载）；`optional: true` 未启用不阻塞，但同时启用时仍先于依赖方加载。

| # | 插件 ID | 职责 | `loading_phase` | 默认启用 | 关键依赖 / 备注 |
| :--: | --- | --- | --- | :--: | --- |
| 1 | `plugin_render` | DX12 HDR PBR 渲染器（使用 `RenderPluginVTable`） | `PreDefault` | 是 | 渲染插件走独立 `load_render_plugin_from_path` / `static_render_vtable()` |
| 2 | `plugin_input` | Enhanced Input 上下文、动作映射、死区与优先级栈 | `PreDefault` | 否 | 被 `plugin_runtime_ui` 可选依赖 |
| 3 | `plugin_netcode` | 联机状态同步 / 无头 Dedicated Server | `PreDefault` | 否 | 收口时应具备独立清单；不进入单机默认路径 |
| 4 | `plugin_logic` | 16-worker ECS 玩法逻辑、热重载与 RON 反射迁移 | `Default` | 是 | 核心玩法逻辑，纯 Rust |
| 5 | `plugin_physics` | Rapier3D 刚体、碰撞体、传感器与射线 | `Default` | 否 | 物理依赖只在插件 crate 内，不进 SDK |
| 6 | `plugin_navmesh` | 可行走网格烘焙、8 向 A*、拉绳与 RVO 避障 | `Default` | 否 | `plugin_physics`（optional） |
| 7 | `plugin_behavior_graph` | 纯 Rust + RON 行为树（Selector/Sequence 等） | `Default` | 否 | `plugin_navmesh`、`plugin_spatial_audio`（均 optional）；严禁 Lua |
| 8 | `plugin_spatial_audio` | 48kHz WASAPI 空间音频与 Master/BGM/SFX/UI/Voice 5 总线 | `PostDefault` | 否 | `plugin_physics`（optional） |
| 9 | `plugin_runtime_ui` | 游戏内 HUD、锚点布局、焦点导航 | `PostDefault` | 否 | `plugin_input`（optional） |
| 10 | `plugin_mock_audio` | 无设备确定性音频探针（CI / 热插拔验证） | `PostEngineInit` | 否 | Developer 类，不进最终发行体验 |

> **收口核对**：阶段以各 `*.plugin.ron` 的 `loading_phase` 和 `plugin_registry.rs` 源码为准，表中 `plugin_netcode` 阶段对齐架构矩阵（`PreDefault`）。收口工作树必须能通过 `engine_host cli --json plugin validate --dir plugins` 且数量为 **10**；如果某分支仍只有 9 份清单，说明 `v0.8.0` 第 10 插件尚未合入，先补齐再宣称基线完成。部分旧 `verify_*.ps1` 硬编码断言 `count -ne 9` 或 `-ne 10`，新增插件时必须同步更新，不能改断言绕过失败。

### 1.3 引擎核心子系统地图

| 子系统 | 形态 / 位置 | 职责与边界 |
| --- | --- | --- |
| `engine_sdk` | `dylib` + `rlib`；`crates/engine_sdk` | L0.5a 基础 SDK：唯一 `System` 全局分配器、`bevy_ecs` / `bevy_tasks` / `bevy_reflect`、`HotSystem` / `EngineSet`、`PluginVTable`、`SDK_ID` 与 ABI canary 校验、核心组件。 |
| `engine_render_sdk` | `dylib` + `rlib`；`crates/engine_render_sdk` | L0.5b 渲染 SDK：`wgpu` DX12、持久显存池（`SlotMap`，`creation_count == 1`）、`SharedSurfaceRing`、`RenderPluginVTable`。**禁止依赖具体业务插件或把 `rapier3d`/`cpal` 等泄漏进来。** |
| `engine_ipc` | `crates/engine_ipc` | 控制面协议：无状态跨进程 JSON-Line / BRP（Named Pipe），连接宿主、编辑器与 MCP，不承担渲染像素回传。 |
| `engine_host` | `crates/engine_host` | L0 宿主：Frame Safe Point、主循环/Headless、`PluginRegistry`、影子目录热重载、CLI、MCP、`.pak` VFS、i18n、PNG `capture`（仅按需）。`src/static_plugins.rs` 与 `src/main.rs` 管理静态链接分派。 |
| `editor` | 独立 Cargo 工程（`editor_gpui`，被根 workspace `exclude`） | GPUI 编辑器：Outliner、Inspector、内容浏览器、视口与布局持久化；经 DXGI/DX11 零拷贝消费共享表面，经 IPC 控制宿主。测试必须单独 `--manifest-path editor/Cargo.toml`。 |

### 1.4 本机固定编译/测试环境

- **必须使用 `pwsh`（PowerShell 7）**，禁止 `powershell.exe`（Windows PowerShell 5.1）。调用 `.ps1`：
  `& 'C:\Program Files\PowerShell\7\pwsh.exe' -NoProfile -File '<script.ps1>'`
- 每次新开 shell 先设置固定 Rust 工具链目录并优先使用其 `bin`（当前 shell 有效）：

```powershell
$env:CARGO_HOME  = 'D:\Projects\.rust\cargo'
$env:RUSTUP_HOME = 'D:\Projects\.rust\rustup'
$env:PATH        = "$env:CARGO_HOME\bin;$env:PATH"
Set-Location 'D:\Projects\GameProject\09-rust-engine'
```

- 仓库 `[workspace] edition = "2024"`、`resolver = "3"`。不要为跑测试修改全局机器环境或往 SDK 注入新依赖。

---

## 2. 不可违背的 6 条架构红线

1. **SDK SVH / 二进制哈希零漂移**  
   `engine_sdk.dll` 与 `engine_render_sdk.dll` 在 `cargo build --workspace` 后与随后单编任意插件（`cargo build -p plugin_<name>`）后必须 **100% 不变**（脚本用 SHA-256 比对，同时不得改变影响 rustc SVH 的 SDK 源码/依赖/编译特性）。新增第三方依赖只能放在具体插件 crate 内，并给 SDK 边界传纯数据/稳定 ABI 类型。验证前后记录：
   `Get-FileHash target\debug\engine_sdk.dll, target\debug\engine_render_sdk.dll -Algorithm SHA256`。

2. **实时视口零 CPU 回读 + 持久显存池 + 零校验错误**  
   实时编辑器视口只走 GPU 共享表面零拷贝，严禁 `map_async` 读回纹理或每帧转 PNG。**唯一例外**：用户/脚本显式调用的按需 CLI `capture` 或 MCP `viewport_capture`（且只在 `PRESENT` 前回读离屏帧）。所有渲染路径保持 `GpuResourcePool::creation_count == 1`（resize 走既有安全重建契约，稳态不得反复创建池资源）与 `dx12_val_errs == 0`。

3. **严格 Zero Lua**  
   玩法逻辑、行为树、动画状态机/混合树全部使用纯 Rust 与数据驱动 RON/资源描述。禁止引入 Lua 解释器、Lua 脚本资产或“先跑 Lua 后续再迁”的临时方案。

4. **FFI 与卸载所有权**  
   跨 DLL 函数指针/导出统一 `extern "C-unwind"`，panic 不得跨 ABI 边界 UB；导出符号用 Rust 2024 `#[unsafe(no_mangle)]` 并由 `static-link` feature 在非静态构建导出、静态构建屏蔽重复符号。插件私有状态、第三方对象、音频流和工作线程必须由插件私有持有，在 `on_unload` 中按 **停止回调/断输入 → `state.take()` → `drop` / `join`** 确定性释放；不得在 DLL 卸载后遗留析构器、回调指针或线程代码地址。

5. **ADR-005 静态单体发布零外部 DLL**  
   发布构建固定为：
   `cargo build --release -p engine_host --features static-plugins`
   产物 `target\release\engine_host.exe` 必须用 `dumpbin /dependents` 验证不含非系统 DLL（特别是 `engine_sdk.dll`、`engine_render_sdk.dll`、任何 `plugin_*.dll`、`libstd-*.dll`）。注意 `plugin_render` 在 `static_plugins.rs` 返回 `RenderPluginVTable`，与普通 `PluginVTable` 分派分开。

6. **临时文件、Git 与发布纪律**  
   临时脚本/日志/契约测试 exe 一律落 `D:\Projects\.tmp\`（稳定文件名就地覆盖），用完清理自己新建的文件；禁止把整仓或 `target` 复制进 `.tmp`。禁止 `git add` 任何 `.trellis/**` 及其生成的根 `.gitattributes`；未经用户明确确认禁止 `git commit` / `git push` / 发 MR。Agent 不擅自构建最终安装包或发布产物；安装包只在用户明确要求并手动触发时生成。

---

## 3. 新增第 11+ 个 UE 风格插件：7 步 Checklist

以 `plugin_<name>`（例如 `plugin_gpu_particles`）为例，按顺序执行：

- [ ] **1. 建插件 crate 骨架**  
  新建 `crates/plugin_<name>/Cargo.toml` 与 `crates/plugin_<name>/src/lib.rs`：  
  `version.workspace = true`、`edition.workspace = true`；`[lib] crate-type = ["cdylib", "rlib"]`；`[features] default = []`、`static-link = []`。实现对应 vtable（普通插件 `PluginVTable` + `extern "C-unwind"` 导出与 `static_vtable()`；若属于渲染插件则对齐 `plugin_render` 的 `RenderPluginVTable` / `static_render_vtable()`）、`abi_version`/`SDK_ID`/canary 校验与干净 `on_unload`。私有状态放 `Option<State>`，卸载时 `take()`。

- [ ] **2. 写 UE 描述文件**  
  新建 `plugins/plugin_<name>/plugin_<name>.plugin.ron`，字段对齐 schema 1：`id`、`category`（`Runtime` / `Editor` / `Developer` / `ContentOnly`）、`loading_phase`、`enabled_by_default`、`hot_reloadable`、`abi_version: 1`、`dylib_stem: Some("plugin_<name>")`（ContentOnly 才为 `None`）、`dependencies` 等。依赖只指向真实存在且阶段/拓扑合法的插件。

- [ ] **3. 接入根 `Cargo.toml`**  
  在 `[workspace].members` 加入 `"crates/plugin_<name>"`。不要把 `editor` 加进 workspace（它独立维护 lockfile 与 gpui patch）。

- [ ] **4. 接入 `crates/engine_host/Cargo.toml`**  
  在 `[dependencies]` 加 `plugin_<name> = { path = "../plugin_<name>", optional = true, default-features = false }`；在 `[features].static-plugins` 同时追加 `"dep:plugin_<name>"` 和 `"plugin_<name>/static-link"`。

- [ ] **5. 接入 `crates/engine_host/src/static_plugins.rs`**  
  添加 `#[cfg]`（如文件内统一由调用处控制）下的 `pub fn <name>_vtable() -> PluginVTable { plugin_<name>::static_vtable() }`（渲染插件对应 `RenderPluginVTable`），确认不会同时导出两套 `no_mangle` C 符号。

- [ ] **6. 接入 `crates/engine_host/src/main.rs` 所有静态分派点**  
  在 `load_plugin_from_path` 的 `#[cfg(feature = "static-plugins")] match label` 加 `"plugin_<name>" => static_plugins::<name>_vtable()`；渲染插件同步更新 `load_render_plugin_from_path` 的静态分支。检查插件加载/自动启动、IPC `TogglePlugin` / `ReloadPlugin`、脚本命令与 CLI 状态输出是否需要补 match 分支（全局搜 `"plugin_behavior_graph"` 或 `"plugin_navmesh"` 找齐位置）。

- [ ] **7. 新增 `scripts/verify_*.ps1` 并更新旧计数断言**  
  新建 `scripts/verify_<phase>_<name>.ps1`，参考 `verify_phase11_behavior_graph.ps1`，覆盖：工作区+editor 单测、`cargo build --workspace` 前后与单编插件后的双 SDK SHA-256 不变、`cli --json plugin list/validate` 清单数量与 `load_order`、功能脚本烟测与卸载日志、`verify_phase3c_static.ps1` 静态 0 DLL 回归。同步修正所有硬编码期望旧插件总数的 `verify_*.ps1`。脚本顶部设置 `CARGO_HOME`/`RUSTUP_HOME`/`PATH` 并在 `finally` 恢复 PATH。

---

## 4. 可直接复制投喂给 `dsh` 的下一阶段任务单

> 使用方法：确认仓库已处于干净且 `v0.8.0` 全门禁通过的基线，把对应代码块整段粘给在仓库根目录运行的 `dsh`。每个任务单都已写入边界与验收门禁；不要让多个任务同时改 `main.rs`、`static_plugins.rs` 或同一组 `verify_*.ps1`。

### 任务单 1：Sprint D 渲染画质升级（Normal + Emissive / GTAO / Forward+）

```text
你在 09-rust-engine 仓库根目录工作（Rust 2024，强制 pwsh 7；先设 CARGO_HOME=D:\Projects\.rust\cargo、RUSTUP_HOME=D:\Projects\.rust\rustup 并把 %CARGO_HOME%\bin 加到 PATH）。实现 Sprint D 渲染 P1：切线空间 Normal + Emissive 贴图、屏幕空间 GTAO、Clustered Forward+ 多光源。直接完成代码、测试和验证脚本，不要只写方案，不要 commit/push，不要改 .trellis/**。

先读：
- crates/plugin_render/（Cargo.toml、src/、WGSL shader 与 10-Pass 管线）
- crates/engine_render_sdk/（持久显存池、RenderPluginVTable、共享表面与 resize）
- docs/architecture/contracts/phase11_render_audio_ui_api.rs（MaterialTexturesV2、GtaoSettings、ClusterGridConfig 冻结契约；先跑 rustc --edition 2024 --test -D warnings 确认契约绿）
- scripts/verify_phase7_visual.ps1、scripts/verify_phase11_navmesh.ps1

实现要求：
1. MaterialTexturesV2：在现有 albedo/mr 材质纹理绑定之上增加 normal 与 emissive 可选槽位、emissive_strength、normal_scale；未绑定时走安全默认纹理/中性法线且不破坏旧材质 RON/场景兼容。补齐 TBN 切线空间法线解码（法线贴图需 tangent 或按屏幕空间导数无切线方案，明确选择与限制）与 emissive HDR 输出，接在 Bloom 前合理位置。
2. GTAO：实现屏幕空间 GTAO pass，参数走 sanitize 后的 GtaoSettings（radius/bias/intensity），使用深度（及法线，若成本可控）并做时空/邻域降噪或与现有 pass 融合的明确降噪；GTAO 输出正确调制环境光/漫反射间接项，不要错误压黑直接高光，不要显著破坏 Bloom/FXAA 顺序。Resize 必须复用既有池资源生命周期，不引起稳态显存池 creation_count 增长。
3. Clustered Forward+：用 Compute Shader 按 ClusterGridConfig 构建 frustum cluster 并做光源分箱（至少支持 256+ 点光/聚光逻辑容量，按项目现有灯光组件扩展），前向 PBR 采样读取本 cluster 光源列表。处理 cluster 构建 dispatch 与主 pass 之间的 GPU barrier/bind 同步；无灯或超容量截断有确定性规则与日志/统计字段。
4. 冻结 API：需要复用契约纯逻辑时，将纯 std 结构/算法迁入 crate 内合适模块并保留单测；不要给 engine_sdk 或 engine_render_sdk 增加第三方依赖或改动导出布局，除非证明非改不可且重新验证全插件 ABI。严格遵守 extern "C-unwind" 与 static-link 规则。

红线：实时视口禁止 CPU 回读；GpuResourcePool::creation_count == 1；dx12_val_errs == 0；strict Zero Lua；临时文件只放 D:\Projects\.tmp\ 并清理。新增光照/后处理参数若暴露给编辑器，补 zh-CN/en-US 文案且不破坏既有 10 个 MCP 工具契约。

验收与交付：
- cargo test --workspace；cargo test --manifest-path editor/Cargo.toml。
- 新增 scripts/verify_phase11_render_p1.ps1（用 pwsh 7 -NoProfile 运行）：覆盖双 SDK DLL SHA-256 在 cargo build --workspace 与 cargo build -p plugin_render 前后完全一致、Normal/Emissive/GTAO/Forward+ 单测与真机 DX12 场景烟测、多光源压力（>=256 逻辑灯）下 creation_count == 1 与 dx12_val_errs == 0。按需截图只用现有 CLI capture / MCP viewport_capture 并明确记录回读次数。
- 运行 ADR-005 静态构建与 dumpbin /dependents（或 verify_phase3c_static.ps1），确认静态编译特性下无 no_mangle 冲突、0 外部业务 DLL。
- 最后报告：改了哪些文件、新增 pass 顺序与纹理格式、测试/脚本通过数与失败数、性能（帧耗时/GPU 时间）实测数据、尚未验证项。未在真机跑过的指标不得写成 PASS。
```

### 任务单 2：Sprint D 音频升级（OGG 流式解码 + 3D 混响区）

```text
你在 09-rust-engine 仓库根目录工作（Rust 2024，强制 pwsh 7；先设 CARGO_HOME=D:\Projects\.rust\cargo、RUSTUP_HOME=D:\Projects\.rust\rustup 并把 CARGO_HOME/bin 加到 PATH）。实现 Sprint D 音频 P1：plugin_spatial_audio 的 OGG 流式解码与 3D 混响区 Reverb Zone。直接写代码、单测与验证脚本，不要 commit/push，不要改 .trellis/**。

先读：
- crates/plugin_spatial_audio/（lib.rs、audio_assets.rs、现有 cpal 48kHz 输出、lock-free Master/BGM/SFX/UI/Voice AtomicBusBank）
- plugins/plugin_spatial_audio/plugin_spatial_audio.plugin.ron
- docs/architecture/contracts/phase11_render_audio_ui_api.rs（ReverbPreset、ReverbZone3D、AudioStreamState、OggPageHeader 冻结契约）
- scripts/verify_phase8bc.ps1、scripts/verify_phase3c_static.ps1

实现要求：
1. OGG 流式解码：支持 Vorbis OGG 分页/segment lacing/包重组、流 serial 校验、granule position 进度与 End-of-Stream、loop/seek（若 seek 依赖预扫描索引则做有界索引缓存，说明策略）。解码在插件私有工作线程或受控任务中分块进行，音频回调线程严禁阻塞读盘、分配大内存或拿重锁；用有界 ring buffer / 预取队列衔接解码与混音，处理欠载、暂停、停止、串流结束和坏页报错（OggPageHeader 错误原因明确）。AudioStreamState 转换清晰，loop 重启或切歌重置 page_sequence/解码器状态正确。
2. 第三方依赖隔离：若选用纯 Rust Vorbis/OGG 解码 crate，只能加在 crates/plugin_spatial_audio/Cargo.toml（不得加进 engine_sdk、engine_render_sdk 或 engine_host 公共依赖树以保住 SDK SVH/哈希）；核实许可与纯 Rust 特性，不引入外部 ffmpeg/ogg 命令行进程或 Lua。若用纯 std 自研，必须有完整 RFC/Ogg 边界测试。
3. ReverbZone3D：纯 Rust 计算 listener 到 zone 的有符号平滑 wet 因子（inner 内为 wet_mix，outer 外为 0，中间 Hermite smoothstep；outer <= inner 退化为确定边界）。支持多个激活 zone 叠加/按优先级或距离混合并 clamp wet，映射到现有 5 总线之前的发送混响（Schröder/Freeverb 风格 comb+allpass 或同等低 CPU 算法，按 ReverbPreset Room/Hall/Cave/Outdoor 给不同 room size/damping/rt60 参数），湿声走固定或受控内部总线、不破坏 Master/BGM/SFX/UI/Voice 的 Mute/Solo/dB 语义。监听者位置来自引擎相机/音频 listener 消息，不跨 FFI 暴露第三方类型。
4. 资源与卸载：所有解码线程、channel、cpal::Stream 与混响状态由插件私有 Option<State> 持有，on_unload 中停止解码 → state.take() → drop → join，确保无残留线程访问已卸载 DLL 代码。保持 extern "C-unwind"、abi/canary/SDK_ID 校验与 static-link 兼容。

红线：strict Zero Lua；实时视口零 CPU 回读；creation_count == 1；dx12_val_errs == 0；engine_sdk.dll / engine_render_sdk.dll SHA-256 在 workspace build 与单编插件间不变；临时文件放 D:\Projects\.tmp\ 并清理。

验收与交付：
- 新增纯 std/确定性单测：OggPageHeader 合法/坏 magic/version/截断/跨 segment 包、流式多页解码 PCM 长度与通道采样率、坏页恢复或明确报错、AudioStreamState 转换、inner/mid/outer 衰减与多 zone 混合、5 总线不被旁路。
- cargo test --workspace；cargo test --manifest-path editor/Cargo.toml。
- 新建 scripts/verify_phase11_audio_p1.ps1（pwsh 7 -NoProfile 可跑），包含双 SDK SHA-256 不变、无头 plugin_mock_audio / 现有音频探针验证 OGG 播放位置推进、seek/loop 与 unload 干净日志（不依赖本机扬声器出声断言），以及 verify_phase3c_static.ps1 静态 0 DLL 验证。测试 OGG fixture 用小型程序生成或受控二进制内嵌在测试/仓库合理位置，禁止临时散落大文件。
- 最后报告改动文件、解码 crate/算法选择、缓冲与线程模型、测试通过/失败数、实测 CPU/欠载情况与未验证项（例如未做真人听感测试要明说）。
```

### 任务单 3：Sprint D 编辑器面板深化（Plugins Browser / 5 总线调音台 / 框选与网格吸附）

```text
你在 09-rust-engine 仓库根目录工作（Rust 2024，强制 pwsh 7；先设 CARGO_HOME=D:\Projects\.rust\cargo、RUSTUP_HOME=D:\Projects\.rust\rustup 并把 CARGO_HOME/bin 加到 PATH）。实现 Sprint D 编辑器 UI P1：Plugins Browser 可视化启停、5 总线调音台 UI、视口框选与网格吸附。直接实现并跑测试，不要 commit/push，不要改 .trellis/**。

先读：
- editor/Cargo.toml 与 editor/src/（现有面板布局、workspace_state.rs、undo.rs、i18n.rs、locales/*.ron、IPC client 与输入/框选数学）
- crates/engine_host/src/plugin_registry.rs、crates/engine_ipc/src/、crates/engine_host/src/main.rs（现有 plugin list/validate/info、TogglePlugin、音频 bus 消息与场景 picking/selection）
- crates/plugin_spatial_audio/（Master/BGM/SFX/UI/Voice 5 总线 AtomicBusBank dB/Mute/Solo 映射）
- docs/architecture/contracts/phase11_render_audio_ui_api.rs（SnapGridSettings、PluginBrowserFilter、AudioMixerStripUi 冻结契约）
- docs/progress-board/completed.md 中 Phase 8B（多选、框选数学、枢轴、layout.ron 持久化）记录——先核对已有能力，增量复用而非重写。

实现要求：
1. Plugins Browser 面板：列出 *.plugin.ron 的 id、display_name、version、category、loading_phase、enabled、依赖与热重载状态；支持搜索（大小写不敏感）、category 过滤、enabled_only 开关（语义对齐 PluginBrowserFilter::matches）。点击启用/禁用走 IPC 到 engine_host 的 PluginRegistry::set_enabled 规则，而不是直接删 DLL 或改内存布尔值；处理 DependentStillEnabled、MissingDependency、热重载中/失败等错误并在 UI 显示原因。列表刷新不得每帧全量重扫磁盘或卡顿 UI 线程。沿用 engine_list_plugins 或新增向后兼容 IPC 请求；不要减少现有 10 个 MCP 工具。
2. 5 总线调音台：固定绑定现有 5 个总线（以 plugin_spatial_audio 真实总线枚举/索引为准，与契约 MIXER_BUS_NAMES 顺序核对并统一），每通道显示名称、dB 推子/数值输入（范围与契约一致，非有限输入 clamp）、Mute、Solo 状态及可选峰值表。若显示实时峰值，走低频轻量共享原子电平值/IPC 轮询（如 10–20Hz），严禁从音频线程向 UI 每 sample 发消息或回读 GPU。所有调整通过既有 AtomicBusBank/IPC 生效；显示值与实际总线 dB 一致。
3. 视口框选 + 网格吸附：复用并补齐现有视口矩形框选数学（屏幕矩形与投影/包围盒判定一致，支持 Shift 加选、Ctrl 切换、Esc 取消；明确左到右包含、右到左相交或保持项目既定规则并在 UI 提示），接入 Outliner 多选高亮与 undo 事务边界（一次框选至多一条可撤销选择记录或遵循现有 undo 约定）。开启网格吸附后，移动 gizmo/Inspector 平移按 translate_step 量化，旋转按 rotate_deg_step 量化（角度不按位置步长），缩放按 scale_step 量化；吸附开关与步长持久化到 layout/workspace 配置且默认值与 SnapGridSettings 一致。吸附只作用于编辑器编辑增量或最终变换时保持一致，避免拖拽抖动和累计浮点漂移。
4. i18n 与视觉：所有新按钮、标签、错误、tooltip 加 zh-CN 和 en-US key，100% 同步 locales 与 i18n 单测；遵循现有面板风格，不堆叠无意义卡片或 pill。

红线：strict Zero Lua；实时编辑器视口严禁 CPU 回读（只允许显式 capture 在 PRESENT 前回读）；GpuResourcePool::creation_count == 1；dx12_val_errs == 0；不动 engine_sdk/engine_render_sdk ABI；临时文件放 D:\Projects\.tmp\ 并清理。

验收与交付：
- cargo test --workspace；cargo test --manifest-path editor/Cargo.toml（editor 独立于根 workspace，两个都要跑）。为 PluginBrowserFilter、AudioMixerStripUi 映射、5 总线消息往返、框选边界/多选修饰键、平移/旋转/缩放吸附精度与持久化写单测。
- 新建 scripts/verify_phase11_editor_ui_p1.ps1（pwsh 7 -NoProfile）：跑双端单测、双 SDK SHA-256 不变检查，并在可运行桌面会话下启动宿主+编辑器验证插件启停（含 DependentStillEnabled 拒绝路径）、5 总线 dB/Mute/Solo 同步、框选与吸附；无桌面/GPUI 交互条件时把纯逻辑与 IPC 集成标 PASS、把真机点击项明确列为“未验证”，不要伪造 UI 自动化结果。
- 如能获得真实编辑器窗口渲染截图（外部系统截图或窗口渲染证据，不是引擎视口 CPU 回读），检查排版无溢出、文字不重叠并说明检查方式。
- 最后报告改动文件、IPC 新增/复用消息、测试通过/失败数、真机交互与视觉验证情况、未验证项。
```

### 任务单 4：Sprint E 第 11 个 UE 插件 `plugin_gpu_particles`（Compute 粒子与拖尾）

```text
你在 09-rust-engine 仓库根目录工作（Rust 2024，强制 pwsh 7；先设 CARGO_HOME=D:\Projects\.rust\cargo、RUSTUP_HOME=D:\Projects\.rust\rustup 并把 CARGO_HOME/bin 加到 PATH）。按本仓库 UE 风格插件规范新增第 11 个插件 plugin_gpu_particles，实现 Compute Shader GPU 粒子与拖尾（ribbon trails）。直接完成 7 步接线、实现、测试与验收脚本，不要 commit/push，不要改 .trellis/**，严禁 Lua。

先读：
- docs/architecture/PLUGIN_ARCHITECTURE_UE_STYLE.md（加载阶段、*.plugin.ron、启停拓扑、决策矩阵）
- crates/plugin_render/ 与 crates/plugin_render/Cargo.toml（若需接入 HDR 场景渲染 pass / RenderPluginVTable，说明与普通 HotSystem 插件的组合方式）
- crates/plugin_navmesh/（最新普通插件 Cargo/lib/static-link/卸载范式）
- crates/engine_host/src/static_plugins.rs、crates/engine_host/src/main.rs（搜 plugin_navmesh / plugin_render 找全静态 match 分支）
- scripts/verify_phase11_navmesh.ps1、scripts/verify_phase11_behavior_graph.ps1、scripts/verify_phase3c_static.ps1

7 步清单必须全部完成：
1. crates/plugin_gpu_particles/{Cargo.toml, src/lib.rs}：crate-type = ["cdylib", "rlib"]，features default=[] / static-link=[]；实现完整 vtable、extern "C-unwind"、abi_version/SDK_ID/canary 校验、static_vtable（或适用渲染 vtable）以及私有 Option<State> 的 on_unload take/drop/join。
2. plugins/plugin_gpu_particles/plugin_gpu_particles.plugin.ron：category=Runtime，loading_phase 建议 PostDefault（或对齐渲染接入实际需要），dylib_stem=Some("plugin_gpu_particles")，hot_reloadable=true；如依赖渲染服务，用明确的 plugin_render 依赖声明并保证拓扑顺序。
3. 根 Cargo.toml：[workspace].members 加 crates/plugin_gpu_particles（不加入 editor）。
4. crates/engine_host/Cargo.toml：optional dependency（default-features=false），并在 static-plugins feature 同时加 dep:plugin_gpu_particles 与 plugin_gpu_particles/static-link。
5. crates/engine_host/src/static_plugins.rs：导出对应静态 vtable 构造函数，避免 cdylib/static-link 下 no_mangle 重名。
6. crates/engine_host/src/main.rs：补齐 load_plugin_from_path（或渲染插件对应的 load_render_plugin_from_path）静态 match，以及自动加载、IPC TogglePlugin/ReloadPlugin、脚本命令等所有需要识别的 match 分支；编辑器/MCP 现有列表和引擎 CLI plugin list|validate|info 能正确显示它。
7. scripts/verify_phase11_gpu_particles.ps1：覆盖清单总数从 10 更新到 11、拓扑 load_order、功能烟测、SDK 哈希不变与静态 0 DLL；全局搜索并更新所有硬编码断言旧插件数量（10 或更早数字）的 verify_*.ps1，不许把校验删掉。

功能要求：
1. GPU Compute 粒子：粒子 SoA/结构化存储 buffer（position、velocity、age、lifetime、size、color/seed 等），WGSL compute 做发射、积分（可选力场/重力/涡流）、寿命回收与确定性随机种子；支持 burst 与持续发射、容量上限与 ring/free-list 或紧凑派发策略。发射参数可在 .ron/组件中配置，不引入脚本语言。
2. 拖尾：基于粒子历史位置 ring buffer 或专用 trail emitter 在 compute/顶点生成阶段构建 camera-facing ribbon（处理首帧无历史、粒子重生截断 trail 防跨屏拉线、最小段间距与淡出宽度/alpha）；拖尾与粒子颜色走 HDR 管线且正确接入深度/透明混合顺序。
3. GPU 驱动与资源稳定：优先用 GPU indirect draw/dispatch 或固定最大容量 draw 避免每帧 CPU 读回存活粒子数；若开发诊断需要计数，仅保留显式按需诊断命令，不在实时视口路径 map_async 读回。Buffer 在初始化或明确的容量/resize 变更时经既有池/资源管理创建，稳态帧不得反复创建资源或触发 GpuResourcePool::creation_count 增长。Compute pass 到渲染 pass 的 barrier、bind group 与 frame safe point 清晰。
4. 启停与热重载：禁用插件时从渲染/ECS 调度干净移除并释放 GPU 引用（池语义内回收），重新启用可重建；热重载后不残留旧管线/线程/回调。提供脚本命令（例如 particle_spawn_burst、particle_trail_demo、particle_status 等确定性命令）用于无头逻辑断言和按需 capture 证据。
5. 文档：补充简短 docs/architecture/PLUGIN_GPU_PARTICLES.md（组件/命令/性能预算/静态模式限制），如面向用户文案需双语则同步 zh-CN/en-US。

验收与红线：
- 红线全守：engine_sdk.dll 与 engine_render_sdk.dll 在 cargo build --workspace 后与 cargo build -p plugin_gpu_particles 后 SHA-256 完全一致；实时视口零 CPU 回读；creation_count == 1；dx12_val_errs == 0；Zero Lua；extern "C-unwind" 与 on_unload 完整释放；临时文件只放 D:\Projects\.tmp\ 并清理。
- cargo test --workspace；cargo test --manifest-path editor/Cargo.toml；rustc 契约测试（若引用契约）加 -D warnings。
- 用 pwsh 7 运行 scripts/verify_phase11_gpu_particles.ps1 及最新既有 verify 脚本、verify_phase3c_static.ps1（或 cargo build --release -p engine_host --features static-plugins + dumpbin /dependents）。确认 CLI 校验 11 份插件清单有效且 ADR-005 二进制 dumpbin 仅系统 DLL。
- 按需用 CLI capture / MCP viewport_capture 生成一张包含粒子和连续拖尾的证据 PNG（仅此显式路径允许 PRESENT 前回读），检查非空像素/颜色方差或视觉证据，并记录回读次数为按需 1 次。
- 最后报告：7 步逐项核对、改动文件、渲染管线位置、GPU 容量与实测帧耗时、测试/脚本通过失败数、视觉证据路径与未验证项。
```

### 任务单 5：Phase 9A 跨平台零拷贝 PoC（macOS IOSurface / Linux DMA-BUF）

```text
你在 09-rust-engine 仓库工作（Rust 2024；Windows 本机命令强制 pwsh 7，macOS/Linux 目标验证在对应原生 shell 与真机执行）。实现 Phase 9A 跨平台零拷贝 PoC：让 SharedSurfaceRing 抽象支持 macOS IOSurface（Metal）与 Linux DMA-BUF（Vulkan）后端，保持 Windows DX12→DX11 零回归。直接完成抽象、cfg 后端、契约测试与目标机验证脚本/文档；不要 commit/push，不要改 .trellis/**，严禁伪造跨平台 PASS。

先读：
- docs/architecture/PHASE9_CROSSPLATFORM_MCP_SPEC.md（SharedSurfaceRing 规格、ExternalSyncPrimitive、句柄/fd 生命周期、回退条件）
- docs/architecture/contracts/phase9_platform_mcp_api.rs（已冻结跨平台契约，先跑 rustc --edition 2024 --test -D warnings）
- docs/architecture/contracts/phase11_render_audio_ui_api.rs（Sprint D 契约，如与你改动有交叉保持兼容）
- crates/engine_render_sdk/（SharedSurfaceRing、wgpu 31.0.1 / wgpu-hal 后端、SlotMap 显存池、Windows DXGI 共享与 fence 实现）
- crates/engine_ipc/、crates/engine_host/src/（视口帧描述传递、PRESENT 前按需 capture 边界）
- editor/（GPUI Metal / Vulkan 或 wgpu 互操作渲染路径与缩放/重建逻辑）

实现要求：
1. 平台抽象与槽位状态机：保持 SharedSurfaceRing（典型 3 槽）槽位状态 Free -> Writing -> ReadyToRead -> Reading -> Free 与 Windows 行为一致。所有跨进程/跨后端句柄继续封装在 CrossPlatformFrameDescriptor（PlatformSurfaceHandle + ExternalSyncPrimitive）中；wgpu 纹理格式、色彩空间（如 BGRA8/RGBA8 与 sRGB 语义）、row stride、尺寸与 rotation/resize 代际号显式编码并校验。业务上层不得直接 cfg 触摸裸平台句柄。
2. macOS IOSurface + Metal：用显式 cfg(target_os = "macos") 实现共享 IOSurface 创建/导出 ID 或 IOSurfaceRef、导入端 IOSurfaceLookup 并创建 MTLTexture；像素格式、bytesPerRow/对齐和 usage（shader read/write、render target）匹配。GPU 同步用可跨边界传递/等待的同步原语（如 MTLSharedEvent/MTLSharedEventListener 或 spec 定义的 ExternalSyncPrimitive 变体），消费者只在 GPU 信号完成后采样；CPU/UI 线程禁止阻塞 Wait。严格处理 retain/release 与对象生命周期，禁止泄露 IOSurface/MTLTexture/事件句柄。unsafe 仅允许封装在平台后端最小模块并写清 SAFETY 不变量（不要改纯 std 契约文件的 #![forbid(unsafe_code)]）。
3. Linux DMA-BUF + Vulkan：用 cfg(target_os = "linux") 实现导出 Vulkan external memory DMA-BUF fd 与 modifier/plane 元数据，跨进程通过 Unix domain socket SCM_RIGHTS 传递 fd（并同步传递必要的 sync_file/sync fence fd 或显式同步协议）；接收端验证文件描述符类型/尺寸后用 VK_EXT_external_memory_dma_buf 导入。导入完成后及时 close 本进程多余 fd 副本，接收队列消息或异常退出路径不泄 fd。Wayland 路径评估 zwp_linux_dmabuf_v1 或 GPUI 内部 Vulkan 外部纹理采样；先确认两端处于同一物理 GPU（比较 DRM render node / PCI / VkPhysicalDeviceID），不同设备时明确报 UnsupportedCrossDevice 并触发受控回退而不是画面花屏。
4. 同步、resize 与回退：生产端写完帧后 signal 时间线/fence，消费端非阻塞检查完成值，读取结束后归还槽位并 signal release fence，防止读写竞争与 GPU 覆写未读完帧。窗口 resize/最小化/设备丢失时停止发放旧槽位、非阻塞排空或按代际安全丢弃后重建环，旧纹理/fence/fd 在 GPU 完成后销毁。驱动不支持所需 external memory handle type/modifier 或跨进程 fd 传递失败时返回清晰错误码并走规格规定的回退路径（回退路径也要计数并标记 non_zero_copy=true，不能把回退宣称为零拷贝成功）。
5. 依赖与 ABI 隔离：平台 crate（objc2/metal、core-foundation、libc/ash/wgpu-hal 等如新增）仅放具体后端 crate 或 target-specific 依赖，不泄漏进 engine_sdk 公共 ABI；engine_render_sdk 变更必须维持 C-unwind vtable 布局兼容或显式版本迁移方案。严禁 Lua；Windows 实时视口与 macOS/Linux 实时路径都禁止 CPU 回读，只有显式 CLI capture / MCP viewport_capture 允许在 PRESENT 前回读。

验收与诚实报告原则：
- 纯逻辑层（PlatformSurfaceHandle / ExternalSyncPrimitive 新变体序列化、3 槽状态机、代际防旧帧、fd/句柄所有权模型 mock 测试）可在 Windows 本机跑：cargo test --workspace、cargo test --manifest-path editor/Cargo.toml，以及 rustc --edition 2024 --test -D warnings 契约测试；更新 docs 内契约若确需变更，必须说明 ABI 影响。
- 编写 scripts/verify_phase9a_macos.sh（或 .ps1 跨平台脚本）与 scripts/verify_phase9a_linux.sh，明确检查同物理 GPU、运行 >=10 分钟 1920x1080 3 槽 PoC：engine_host 渲染帧率与 GPUI 合成帧率稳定、零拷贝标志=true、non_zero_copy=0（回退测试单独记录）、GPU fence 同步无撕裂、resize 循环无句柄/fd/显存泄漏（macOS leaks/vmmap，Linux /proc/<pid>/fd 计数稳定）、SDK 哈希不变、creation_count == 1、dx12_val_errs（Windows 回归）为 0。
- 若当前环境只有 Windows，绝不声称 macOS/Linux PASS：Windows 回归实测结果照实写，macOS Metal 与 Linux Vulkan/Wayland 分别标记“未验证（缺目标 OS/真机执行）”，给出目标机一键命令和预期判据。
- 交付报告：改动文件、两端句柄与同步生命周期、fd/handle 泄漏防护、回退触发矩阵、本机通过测试数、目标机已验证或未验证状态及原因。
```

---

## 5. 验收与打包速查命令

### 5.1 全工作区 + 编辑器单测

根 workspace 与独立 `editor` 工程都要跑（单独跑 `cargo test --workspace` **不会**覆盖 `editor_gpui`）：

```powershell
$env:CARGO_HOME  = 'D:\Projects\.rust\cargo'
$env:RUSTUP_HOME = 'D:\Projects\.rust\rustup'
$env:PATH        = "$env:CARGO_HOME\bin;$env:PATH"

cargo test --workspace
if ($LASTEXITCODE -ne 0) { throw 'workspace tests failed' }
cargo test --manifest-path editor/Cargo.toml
if ($LASTEXITCODE -ne 0) { throw 'editor tests failed' }
```

### 5.2 最新 `verify_*.ps1` 与双 SDK 哈希门禁

- 收口后优先跑 Phase 11 最新脚本及本次任务新增的 `verify_phase11_*.ps1`（均用 PowerShell 7）：

```powershell
$pwsh = 'C:\Program Files\PowerShell\7\pwsh.exe'
foreach ($s in @(
    '.\scripts\verify_phase11_navmesh.ps1',
    '.\scripts\verify_phase11_behavior_graph.ps1',
    '.\scripts\verify_phase11_render_p1.ps1',      # 任务单 1 新建后运行
    '.\scripts\verify_phase11_audio_p1.ps1',       # 任务单 2 新建后运行
    '.\scripts\verify_phase11_editor_ui_p1.ps1',   # 任务单 3 新建后运行
    '.\scripts\verify_phase11_gpu_particles.ps1',  # 任务单 4 新建后运行
    '.\scripts\verify_phase3c_static.ps1'          # ADR-005 静态 + dumpbin /dependents
)) {
    if (Test-Path -LiteralPath $s) {
        & $pwsh -NoProfile -File $s
        if ($LASTEXITCODE -ne 0) { throw "$s failed ($LASTEXITCODE)" }
    }
}
```

> 脚本里若有精确插件数量断言（如 `-ne 9`、`-ne 10`），在确认清单数量变化属于本次需求后同步改期望值；不要为了过测试关闭拓扑或 validate 检查。

手动复查“双 SDK 在 workspace 构建 vs 单编插件间哈希 100% 不变”：

```powershell
cargo build --workspace
$h1 = (Get-FileHash .\target\debug\engine_sdk.dll -Algorithm SHA256).Hash
$r1 = (Get-FileHash .\target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash
cargo build -p plugin_gpu_particles   # 换成被测插件
$h2 = (Get-FileHash .\target\debug\engine_sdk.dll -Algorithm SHA256).Hash
$r2 = (Get-FileHash .\target\debug\engine_render_sdk.dll -Algorithm SHA256).Hash
if ($h1 -ne $h2 -or $r1 -ne $r2) { throw 'SDK DLL hash drift detected' }
```

### 5.3 契约单测（Rust 2024，`-D warnings`）

契约文件位于 `docs/architecture/contracts/*.rs`。可执行测试文件默认放进 `D:\Projects\.tmp\`，跑完删除：

```powershell
$out = 'D:\Projects\.tmp\phase11_render_audio_ui_api_tests.exe'
rustc --edition 2024 --test -D warnings `
    docs/architecture/contracts/phase11_render_audio_ui_api.rs `
    -o $out
if ($LASTEXITCODE -ne 0) { throw 'contract compile failed' }
& $out
$code = $LASTEXITCODE
Remove-Item -LiteralPath $out -Force -ErrorAction SilentlyContinue
if ($code -ne 0) { throw 'contract tests failed' }
```

其他契约（如 `phase9_platform_mcp_api.rs`）同样用 `rustc --edition 2024 --test -D warnings <file> -o D:\Projects\.tmp\<name>.exe` 编译运行并清理 exe。

### 5.4 ADR-005 手动构建与 `dumpbin /dependents`

```powershell
cargo build --release -p engine_host --features static-plugins
& dumpbin /dependents .\target\release\engine_host.exe
# 若 dumpbin 不在 PATH，直接用 verify_phase3c_static.ps1 自动查找 VS2022 BuildTools 中的 dumpbin.exe：
& 'C:\Program Files\PowerShell\7\pwsh.exe' -NoProfile -File .\scripts\verify_phase3c_static.ps1
```

预期：依赖表仅含系统 DLL（如 `KERNEL32.dll`、`ntdll.dll` 等系统导入项），没有 `engine_sdk.dll`、`engine_render_sdk.dll`、`plugin_*.dll` 或 Rust `std-*.dll`。

### 5.5 手动触发安装包打包（仅用户明确触发）

`scripts/package_installer.ps1` 内部会自行设置 Rust 环境、用 `rust-lld` 编译静态 `engine_host.exe` 与静态 `editor_gpui.exe`、编译自解压安装器，并在仓库 `dist\` 下生成 `09-rust-engine-setup-v0.8.0.exe`。Agent 平时不要代跑，交付前把命令交给用户手动触发：

```powershell
& 'C:\Program Files\PowerShell\7\pwsh.exe' -NoProfile -File .\scripts\package_installer.ps1
```

打包前确认：单测全绿、最新 `verify_*.ps1` 全 PASS、契约测试 `-D warnings` 0 告警、双 SDK 哈希不变、静态单体 `dumpbin /dependents` 无业务 DLL、仓库根无遗留临时测试二进制。
