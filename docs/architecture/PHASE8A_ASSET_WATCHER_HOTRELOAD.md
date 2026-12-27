# Phase 8A：资产目录文件监听与自动热重载（Asset Watcher & Hot-Reload）规范

- 适用版本：`09-rust-engine` Phase 8A（Rust Edition 2024，`x86_64-pc-windows-msvc`）
- 进程拓扑：双进程 `engine_host`（渲染 / ECS / 资产持有方）+ `editor_gpui`（编辑器前端，经 IPC/BRP 交互）
- 核心依赖约束：`bevy_ecs` / `bevy_reflect 0.20.1`、`wgpu 31.0.1`（DX12 后端）、单一 `GpuResourcePool`（`creation_count == 1`）
- API 契约配套文件：`phase8a_asset_watcher_api.rs`（纯 `std`、可独立 `rustc --crate-type lib` 编译）

---

## 1. 硬性架构红线（Must Obey）

1. **零 SDK 依赖膨胀（SVH 不变性）**
   - `notify`（及其 Windows `ReadDirectoryChangesW` 后端依赖）**只允许出现在 `engine_host`**。
   - `engine_sdk`、`engine_render_sdk` 的 `Cargo.toml` 与传递依赖树严禁新增 `notify` 或任何 OS watcher crate。
   - 文件监听回调、去抖、路径校验全部留在 `engine_host` 进程内；SDK 对 Phase 8A 无感知，保证两个 SDK DLL 的 SVH（源码/编译哈希）100% 不变。
2. **宿主 VRAM Pool 不变量**
   - `.glb` / `.ktx2` / `.hdr` 热重载必须走「CPU 侧解码与校验 → GPU 暂存资源写入/替换 → `GpuResourcePool` 原地槽位更新」。
   - 严禁调用 `GpuResourcePool::new`、重建显存堆、或销毁池后新建池；全流程 `vram_creation_count == 1`、池自身 `creation_count == 1` 保持不变。
3. **Shader 热重载不破坏 ABI / 不崩编辑器**
   - 监听 `crates/plugin_render/src/*.wgsl`，触发去抖后的 shader 模块重编译与渲染管线原地替换（或插件内安全点 rebuild）。
   - `RenderPluginVTable` 布局与函数指针 ABI 完全不变；新 shader 编译失败时保留旧管线继续渲染，`engine_host` 不 panic，`editor_gpui` 不崩溃、不断连。
4. **遥测字段仅尾部追加（Tail-Append Only）**
   - 新增 `EngineTelemetry` 字段只能追加在现有结构体尾部，并全部带 `#[serde(default)]`，严禁插入中部或修改既有字段类型/顺序。
   - `[STATUS]` / `[RENDER_STATUS]` 文本行的新字段同样只追加在行尾，不改动已有 token 顺序。
5. **零 Lua**：Phase 8A 不引入、不挂载任何 Lua 脚本钩子；重载完成后的通知只走 BRP 遥测广播与 `recent_logs`。

---

## 2. 总体架构与数据流

`notify` 回调线程只做事件落盘入队（无锁/短锁 channel），不做解码与 GPU 操作；所有重载统一在 `engine_host` 主循环的 **Frame Safe Point**（当前帧命令已提交、渲染资源无并发读写窗口）串行执行。

```text
┌──────────────────────────── engine_host ────────────────────────────┐
│ [OS Watcher Thread] (notify / ReadDirectoryChangesW, notify 仅在此)  │
│        │ RawFsEvent { path, Create/Modify/Remove/Rename, ts }        │
│        ▼ crossbeam/std mpsc (non-blocking send)                      │
│ [DebounceCoalescer] 120ms 静默窗口按路径合并 (save-temp-rename 归并)   │
│        │ 到期批量产出 AssetChangeEvent (路径排序, 单调 sequence)       │
│        ▼                                                             │
│ [Frame Safe Point Queue] 主循环帧边界 drain (单帧预算上限防卡顿)       │
│        │                                                             │
│        ├─ 1. 路径安全校验 (拒绝 .. / 越界 symlink)                     │
│        ├─ 2. 读盘 + 重试退避 (30ms → 60ms → 120ms, 应对占用/半写入)     │
│        ├─ 3. CPU 解码与完整性校验 (GLB chunk / KTX2 header / HDR RGBE) │
│        │      └─ 失败 → 直接拒绝, 保留旧 GPU 资源, 记 last_error      │
│        ▼                                                             │
│ [AssetRegistry & GpuResourcePool In-Place Swap]                      │
│        │ 原地替换贴图/网格/IBL 槽位或 WGSL 管线; creation_count==1    │
│        │ 失败回滚 → 继续绑定旧句柄; .ron → 仅发编辑器通知              │
│        ▼                                                             │
│ [BRP Telemetry Broadcast + recent_logs]                              │
│        │ EngineTelemetry 尾部新字段 + [RENDER_STATUS] 尾部追加        │
└────────┼────────────────────────────────────────────────────────────┘
         ▼ IPC / BRP
   ┌──────────────┐
   │ editor_gpui  │  显示 asset_reloads、错误 toast (读 recent_logs)；自身不加载 notify
   └──────────────┘
```

等价的模块边界约束：
- `AssetWatcherBackend`：`engine_host` 内部实现（封装 `notify::RecommendedWatcher`），`start/stop/poll_raw_events` 幂等安全。
- `DebounceCoalescer`：纯 Rust 无 OS 依赖，默认 120ms 窗口；同一路径在窗口内的多次事件合并为一次，flush 时按路径字典序输出保证确定性。
- `AssetReloadHandler`：只在 Frame Safe Point 被调用，实现「先校验、后原地换、失败可回滚」。

---

## 3. 支持的资产类型与重载策略

| 类型 / 扩展名 | 监听范围与识别规则 | 重载策略 | 失败回滚与副作用 |
| --- | --- | --- | --- |
| `.glb` | 资产根目录递归（`*.glb`） | 解析 GLB magic/version/chunk 长度与 JSON/BIN 边界；CPU 侧构建 mesh/材质描述；Frame Safe Point 原地更新 `GpuResourcePool` 对应 buffer/texture 槽位并刷新 `AssetRegistry` 记录。若重载改变网格拓扑，保留材质绑定关系并递增 `asset_reloads`。 | 解析/校验失败或显存分配失败 → 旧 mesh/材质继续生效；`asset_reload_failures` 计数、写入 `last_asset_reload_error` 和 `recent_logs`。 |
| `.ktx2` | 资产根目录 `*.ktx2` | **albedo / mr 配对启发式**：文件名去掉 `_albedo`/`_basecolor`/`_color`/`_bc` 后缀（或 `_mr`/`_metallicroughness`/`_metallic-roughness`/`_orm` 后缀）得到 `stem`；若同目录存在同 `stem` 的另一配对纹理且其中一个变更，合并触发同组材质的纹理对刷新，避免半更新状态。采用原地覆写 texture view/绑定槽位。 | 校验 supercompression/level 尺寸与 format 支持性后再上传；失败保持旧纹理不变，记录错误日志。 |
| `.hdr` | 资产根目录 `*.hdr` | RGBE 解码并检查宽高、非零像素和有限值（无 NaN/Inf 溢出）；重新生成 IBL prefiltered env / BRDF 输入（原地更新环境贴图槽位，不重建 `GpuResourcePool`）。 | 解码失败或尺寸非法 → 继续用旧 IBL 环境，写入 `recent_logs` 供编辑器 toast。 |
| `.wgsl` | `crates/plugin_render/src/*.wgsl`（可由 `watch_shaders` 关闭） | 去抖后触发 `plugin_render` shader 模块重编译与管线原地替换（或触发既有安全点的插件内部 rebuild）；`RenderPluginVTable` ABI 完全不动。 | `wgpu` naga 编译/pipeline 创建错误 → 保留上一版可用 shader module 与 pipeline，打日志并把错误写入 `last_asset_reload_error`；不 panic、不影响 `editor_gpui`。 |
| `.ron` / `.prefab.ron` | 资产根目录 `*.ron` 与 `*.prefab.ron` | **仅发送编辑器通知**（BRP 通知 / `recent_logs` 提示该 prefab/ron 已在磁盘变更），返回 `AssetReloadOutcome::EditorNotifiedOnly`。若编辑器场景 `scene_dirty == true`，绝不自动覆盖当前场景状态。 | 永不在 host 侧静默覆盖脏场景；重载不增加 `asset_reloads`（仅计 watched 与日志通知），由用户在编辑器显式确认后走既有加载流程。 |

---

## 4. 边界情况、并发写入与失败回滚

### 4.1 半写入（Partial Write）与 Windows 共享冲突（Sharing Violation）
- Windows 上外部编辑器/DCC 导出工具常以独占写模式打开 `.glb`/`.ktx2`/`.hdr`，`notify` 在文件关闭前就会发出 `Modify` 事件。
- 读取文件若遇到 `ERROR_SHARING_VIOLATION`（OS error 32）、`ERROR_LOCK_VIOLATION`（33）或长度/magic 不完整：
  1. 按指数退避序列 **30ms → 60ms → 120ms**（共 3 次重试，对应 `AssetWatchConfig::retry_backoffs`）延后到后续帧 Safe Point 重试，**绝不阻塞主渲染线程 sleep**（记录 `retry_after: Instant` 到期再读）。
  2. 重试期间若收到该路径新事件，重置/合并当前退避计数，以最新文件状态为准。
  3. 三次退避后仍失败：返回 `AssetReloadError::IoRetryExhausted { path, attempts: 3, detail }`，旧 GPU 资源原样保留，错误写入 `last_asset_reload_error` 并追加进 `recent_logs`（编辑器据此弹非模态 error toast）。

### 4.2 损坏资产校验（上传前拦截）
- 所有解析、尺寸校验（纹理宽高上限、buffer 对齐、非有限浮点检查）在 CPU staging 完成；**未通过校验绝不调用 `wgpu` 写接口，也不释放旧 GPU 槽位**。
- 校验失败返回 `AssetReloadError::ValidationFailed`（或 `ShaderReloadFailed`），结果映射为 `AssetReloadOutcome::RolledBack { error }`，`asset_reloads` 不增加，旧资产继续渲染。

### 4.3 路径穿越与越界防护（Path Traversal）
- `AssetChangeEvent::new` 拒绝任何带 `Component::ParentDir`（`..`）或绝对路径形式的 `relative_path`。
- 文件读取前对目标路径与配置的 `watch_root` 做 `canonicalize()`（文件存在时）并校验 `starts_with(canonical_root)`；对符号链接/junction 逃逸同样拒绝，返回 `AssetReloadError::PathTraversal`。
- 仅处理白名单扩展名（`.glb/.ktx2/.hdr/.wgsl/.ron`），临时文件（`.tmp`、`.~lock`、编辑器交换文件）直接过滤。

### 4.4 其他边界
- **重命名/原子保存**：识别 `Remove + Create` 或 `Rename` 序列，去抖后按目标路径当成一次变更；目标文件暂时不存在时若处于删除态，不销毁正在被引用的 GPU 资源，仅记录日志（避免引用悬空）。
- **监听关闭/重开**：`SetAssetWatchEnabled(false)` 停止 `AssetWatcherBackend` 并清空 `DebounceCoalescer` 未决队列；再次开启时重新扫描注册 watched 计数，不补放关闭期间的过期事件。

---

## 5. 精确 IPC 与遥测增量契约

### 5.1 `EditorRequest` 新增变体（追加在枚举尾部）

```rust
// EditorRequest 既有变体保持不变，以下仅追加在末尾：
#[serde(rename = "SetAssetWatchEnabled")]
SetAssetWatchEnabled { enabled: bool },

#[serde(rename = "ForceReloadAsset")]
ForceReloadAsset {
    /// 相对资产根目录的路径；服务端仍执行同样的防穿越与白名单校验。
    relative_path: std::path::PathBuf,
},
```

- `SetAssetWatchEnabled { enabled }`：开关 host 内 `AssetWatcherBackend`；`engine_host` 回执确认并更新当前状态。
- `ForceReloadAsset { relative_path }`：跳过等待 120ms 去抖窗口，直接将该路径作为一个 `AssetChangeEvent` 投入 Frame Safe Point 队列，走完全相同的校验/重试/回滚路径（幂等可重入）。用于编辑器「手动刷新资产」按钮或验证脚本确定性触发。

### 5.2 `EngineTelemetry` 尾部追加字段（必须 `#[serde(default)]`）

```rust
// EngineTelemetry 尾部追加（serde 默认值保证旧版 editor_gpui 反序列化新版 JSON 忽略未知字段，
// 新版反序列化旧版 JSON 缺字段时使用 Default，双向向后兼容）：
#[serde(default)]
pub watched_asset_count: u64,          // 当前处于监听/注册状态的资产路径数

#[serde(default)]
pub asset_reloads: u64,                // 成功原地重载/注册提交次数（仅成功提交时 +1）

#[serde(default)]
pub last_asset_reload_error: String,   // 最近一次失败原因（供 toast / 日志展示），无错误时为 ""
```

说明：
- `asset_reloads` 语义对应契约中的成功提交次数；`EditorNotifiedOnly` 与 `RolledBack` **不递增** `asset_reloads`。
- 如需在内部统计失败次数，可保留内部 `asset_reload_failures` 计数，但不强制加入 `EngineTelemetry`，保持线上遥测面最小。
- `[STATUS]` / `[RENDER_STATUS]` 文本行若同步追加，格式只允许在行尾追加例如 ` watched_assets=<N> asset_reloads=<M>`（错误详情走 `recent_logs` 与 JSON 字段，避免破坏空格分隔 token 解析器）。

---

## 6. 验证门禁：`scripts/verify_phase8a.ps1`

脚本需以非零退出码表示任一阶段失败，各阶段输出 `[PASS]` / `[FAIL]` 摘要。

1. **单元与契约测试（Unit & Contract）**
   - 对 `phase8a_asset_watcher_api.rs` 执行 `rustc --edition 2024 --crate-type lib` 零警告编译，并以 `rustc --test` 运行 `contract_tests`（分类、防穿越、120ms 去抖归并与排序、统计默认值）。
   - `engine_host` 内部测试覆盖：albedo/mr 配对启发式、30/60/120ms 退避调度（注入模拟 sharing violation 读取器，不真实 sleep）、损坏 `.ktx2`/`.glb` 上传前拒绝、`.ron` 脏场景不覆盖。
2. **SDK SVH 不变性（SVH Invariance）**
   - 构建改动前后 `engine_sdk` 与 `engine_render_sdk` 的 release DLL，对比其 SVH（或既定源码+依赖锁哈希）。
   - 同时执行 `cargo tree -p engine_sdk` / `cargo tree -p engine_render_sdk` 断言输出不包含 `notify`；不一致则直接判 FAIL。
3. **实机热重载链路（Live Reload Gate）**
   - 启动 `engine_host`（`creation_count=1` 基线）并连接验证客户端，启用 `SetAssetWatchEnabled(true)`。
   - 分别修改一个已加载的 `.glb`、一对 `.ktx2`（albedo 或 mr）和一个 `.hdr`（可用 `ForceReloadAsset` 辅助兜底但必须先验证纯文件修改触发路径）：
     - 断言遥测 `asset_reloads` 单调递增（至少 +3）；
     - 断言 `watched_asset_count >= 3`；
     - 全程 `vram_creation_count == 1` 且池 `creation_count == 1`；
     - 全程 `dx12_val_errs == 0`（DX12 validation error 计数为 0）。
   - 注入一次损坏 `.ktx2`：断言 `last_asset_reload_error` 非空、`recent_logs` 出现对应错误、`asset_reloads` 不因失败而增加，随后恢复合法文件可继续成功重载。
   - 修改一个受监听 `.wgsl`（先注入语法错误再恢复正常）：断言 host 不退出、`RenderPluginVTable` ABI 校验通过、`editor_gpui` 保持存活无 panic。
4. **静态 Release 回归（Static Release Regression）**
   - 执行仓库既有静态检查 / release 构建与既有回归脚本（如 `cargo build --release --workspace` 与 Phase 1–7 的回归验证脚本）。
   - 确认 `engine_sdk` / `engine_render_sdk` 公共 API 未发生破坏性变更，`[STATUS]`/`[RENDER_STATUS]` 旧字段顺序保持不变（仅尾部新增）。
