# Phase 9 架构与 PoC 评估规格：跨平台零拷贝共享表面与编辑器 AI 场景构建（BRP -> MCP）

适用范围：`09-rust-engine` 双进程架构：`engine_host`（渲染/GPU 生产者）与独立静态 `editor_gpui 0.3.0`（编辑器消费者，嵌入 Viewport 表面）；以及外部 AI 客户端通过 MCP 构建场景的闭环。
对应纯 Rust API 契约文件：`phase9_platform_mcp_api.rs`（仅 `std`）。

---

## 1. Phase 9A — 跨平台零拷贝 `SharedSurfaceRing` 后端抽象

### 1.1 设计目标与不变量

- `SharedSurfaceRing`（典型 3 槽环形队列）让 `engine_host` 用 `wgpu 31.0.1`（底层 DX12 / Metal / Vulkan）渲染场景纹理后，以 **GPU 原生句柄共享** 的方式交给 `editor_gpui` 合成显示。
- **严禁 CPU 回读**：任何路径都不得把渲染结果拷贝到 CPU 内存（如 `RenderImage` 像素回读、`map_async` 读回 `Vec<u8>` 再上传）作为常规帧传输路径；截图证据功能（`viewport_capture_evidence`）是显式低频例外，走独立捕获通道而非共享环主路径。
- 所有跨边界句柄以 `CrossPlatformFrameDescriptor`（含 `PlatformSurfaceHandle` + `ExternalSyncPrimitive`）经控制 IPC（Named Pipe / Unix Domain Socket）传递；大像素数据零拷贝留在显存/统一内存 GPU 资源中。
- 槽位状态机：`Free -> Writing -> ReadyToRead -> Reading -> Free`。只有 `consume_complete_sync` 在 GPU 时间线上完成后，生产者才可重新 acquire 该槽位覆写。

### 1.2 三平台句柄共享与同步契约对照表

| 维度 | Windows（DX12 -> DX11 / DXGI） | macOS（Metal `IOSurface`） | Linux（Vulkan DMA-BUF） |
|---|---|---|---|
| 共享介质与后端类型 | `PlatformSurfaceHandle::WindowsDxgi`：`wgpu` DX12 纹理创建时设 `D3D12_HEAP_FLAG_SHARED` + `D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET`（或中间共享桥接资源），调用 `CreateSharedHandle` 生成带名称的 NT 句柄 | `PlatformSurfaceHandle::MacOsIoSurface`：用 `IOSurfaceCreate` 属性字典（宽高、`kCVPixelFormatType_32BGRA`）创建 `IOSurfaceRef`，通过 Metal 纹理描述符 `texture2DDescriptorWithIOSurface:` 绑定或导出共享纹理 | `PlatformSurfaceHandle::LinuxDmaBuf`：创建 `VkImage` 时挂 `VkExternalMemoryImageCreateInfo`（`VK_EXTERNAL_MEMORY_HANDLE_TYPE_DMA_BUF_BIT_EXT`），`vkGetMemoryFdKHR` 导出 DMA-BUF fd，携带 DRM fourcc（`ARGB8888`）与 `modifier`（`VK_KHR_image_drm_format_modifier` 查询） |
| 接收端导入方式 | `editor_gpui` 侧 DX11（或 GPUI 的 DirectComposition 表面）通过 `IDXGIDevice1::OpenSharedResourceByName`（或 `OpenSharedResource` + 句柄复制 `DuplicateHandle` 跨进程）打开为 `ID3D11Texture2D`，作为 GPUI 渲染纹理输入 | GPUI 合成层（Metal 后端 / CoreAnimation `CAMetalLayer`）通过 `IOSurfaceLookup(io_surface_id)` 在本进程打开 `IOSurfaceRef` 并包装为 `MTLTexture`（跨进程通过 `IOSurfaceID` 查找全局 IOSurface 对象，注意 mach port 生命周期） | 导入方 `vkCreateImage` 带 `VkExternalMemoryImageCreateInfo`（`DMA_BUF_BIT_EXT`）+ `VkImportMemoryFdInfoKHR`（对 fd 先 `dup()`，所有权归导入方一次导入使用）+ `VkImageDrmFormatModifierExplicitCreateInfoEXT` 匹配队列族外部内存属性 |
| GPU 同步原语 | `ExternalSyncPrimitive::WindowsD3D12Fence`：`engine_host` 在命令队列末尾 `Signal(shared_fence, fence_value)`；DX11 侧使用 `ID3D11Device5::OpenSharedFence` + `ID3D11Fence` 或 DXGI 共享资源 keyed mutex / fence 查询确认 `GetCompletedValue() >= fence_value`；消费完成后更新消费 fence | `ExternalSyncPrimitive::MacOsMtlSharedEvent`：`MTLSharedEvent`（通过 mach port / 进程共享句柄传递）由 `engine_host` 在 command buffer `encodeSignalEvent:value:` 编码信号；GPUI 消费端 `encodeWaitForEvent:value:` 后再合成；消费完成再信号一个回传值 | `ExternalSyncPrimitive::LinuxSyncFileFd`：`VK_KHR_external_semaphore_fd` 导出二进制 semaphore fd，或 `VK_KHR_timeline_semaphore` 导出后转 `sync_file` fd（`VkExportFenceCreateInfo` / `sync_file` 合并 fence）；消费者将 fd 导入 `vkImportSemaphoreFdKHR` 或提交时 `VkImportFenceFdInfoKHR` 等待 GPU 信号量 |
| 同步语义（CPU vs GPU） | GPU 时间线 fence：CPU 侧仅非阻塞 `GetCompletedValue` 轮询（绝不在 UI 线程 `WaitForSingleObject(INFINITE)` 卡死主线程），未就绪则本帧复用上一帧或跳过 | GPU 事件时间线值：Metal 命令缓冲内部编码等待，CPU 提交非阻塞；`notifyListener` 回调只做计数通知 | 内核 fence fd 可轮询（`poll`）与 GPU 队列导入等待；严禁在 UI 主线程做 `vkQueueWaitIdle` 同步阻塞 |
| 句柄 / fd 生命周期责任 | 跨进程通过 `DuplicateHandle`（`DUPLICATE_SAME_ACCESS`）复制 NT 句柄进 editor 进程；关闭时双方各自 `CloseHandle`，禁止裸值跨进程直接用 | `IOSurfaceID` 全局可查找，查找所得 `IOSurfaceRef` 需 `CFRelease`；`MTLSharedEvent` 引用释放由各自 `MTLCommandQueue` 生命周期管理 | 每次跨进程传输使用 Unix domain socket `SCM_RIGHTS` 传递 fd（或预 `dup`），接收方导入后按 Vulkan 规范在合适时机 `close(fd)`（`vkImportMemoryFdKHR` 成功即接管传入 fd 所有权），严禁 fd 泄漏 |

### 1.3 PoC 评估准则与回退策略

- PoC 目标：1920x1080 下 3 槽 `SharedSurfaceRing` 连续运行 10 分钟，`engine_host` 渲染帧率与 GPUI 合成帧率互不阻塞，显存增量稳定在预分配槽位内，零 CPU 像素拷贝。
- 回退条件：若某平台驱动不支持所需外部内存句柄类型/修饰符组合（如 Vulkan `DMA_BUF` 与 `wgpu` 纹理格式不兼容），允许显式声明为实验性降级（独立 `wgpu` 离屏渲染目标共享或软件桥接仅限非默认调试开关，且必须在配置中显式开启并打印警告），绝不静默退回主路径 CPU readback。

### 1.4 GPUI Surface Compositor 集成检查清单（分 OS）

**Windows**
- [ ] 确认 GPUI 窗口底层使用 DirectComposition / Direct3D11 交换链；将打开后的 `ID3D11Texture2D` 桥接为 GPUI 可采样的 `ShaderResourceView`（或包装为自定义 `Image` 源）。
- [ ] 跨进程 NT 句柄名含 PID + 世代随机后缀，避免多开实例串名；使用完毕后 `CloseHandle`。
- [ ] 每帧合成前非阻塞检查 `ID3D11Fence` 完成值或 keyed mutex 获取状态；窗口缩放时按新尺寸重建环并安全排空旧槽位。
- [ ] 核对颜色空间与 alpha：渲染输出 `R8G8B8A8Unorm`（或 `B8G8R8A8Unorm`）与 GPUI swapchain sRGB/线性采样匹配，预乘 alpha 标志一致。

**macOS**
- [ ] GPUI Metal layer 可直接使用 `MTLTexture`（由 `IOSurface` 创建）；确认 `IOSurface` 像素格式为 `BGRA8` 且 `bytesPerRow` 满足对齐要求。
- [ ] `IOSurfaceLookup` 结果与创建的 `MTLTexture` 均正确持有/释放（ARC / retain-release 平衡），避免内存泄漏或悬垂引用。
- [ ] 在 GPUI `draw` pass 的 `MTLCommandEncoder` 中先 `waitForEvent` 再采样共享纹理；消费完成后编码 `signalEvent` 回传生产者。
- [ ] 处理 Retina 缩放（`backingScaleFactor`）：共享纹理尺寸按物理像素分配，GPUI 布局尺寸按逻辑点转换。

**Linux**
- [ ] 确认 GPUI 渲染后端为 Vulkan（或 wgpu/GL 互操作），且目标 GPU 与 `engine_host` 为同一物理设备（比较 PCI bus ID / `VkPhysicalDeviceIDProperties`），避免跨显卡 DMA-BUF 不可用。
- [ ] 通过 `SCM_RIGHTS` 接收 DMA-BUF fd 与 `sync_file` fd，并在导入完成后关闭本进程多余 fd 副本；用 `close_range` / RAII `OwnedFd` 包装防泄漏。
- [ ] 校验 DRM fourcc + modifier 双方完全一致（优先使用显式 modifier 协商流程，不使用 `DRM_FORMAT_MOD_INVALID` 猜测布局）。
- [ ] Wayland 下合成不阻塞：外部纹理导入 `zwp_linux_dmabuf_v1` 或由 GPUI 内部 Vulkan 采样合成二选一并验证呈现时序。

---

## 2. Phase 9B — 编辑器原生 AI 场景构建（BRP -> MCP 闭环）

### 2.1 架构：`engine_mcp_bridge` 轻量本地 MCP 服务器

目标：AI 客户端（IDE / Agent）通过标准 MCP（Model Context Protocol）工具调用驱动编辑器场景搭建，**不修改 `engine_sdk` / `engine_ipc`** 中既有 BRP 协议定义与结构体。

```text
外部 AI 客户端 (MCP Host)
    │  JSON-RPC 2.0 over stdio（本地 MCP Server，无网络暴露）或本机回环 HTTP(SSE) 可选
    ▼
engine_mcp_bridge（独立轻量进程，std + JSON 解析最小自包含/静态依赖）
    │ 1. 参数校验（JSON Schema + 有限浮点 + 路径 jail + 速率限制）
    │ 2. 翻译为既有 BRP EditorRequest（复用 engine_ipc 既有序列化枚举/结构体，不改其定义）
    ▼  Windows Named Pipe（\\.\pipe\09-rust-engine-brp-<project_hash>）请求-响应帧
engine_host / editor_gpui 内既有 BRP Server
    │ 执行 ECS 操作（Spawn/InsertBundle/SetTransform/LoadScene...）
    ▼
返回 EditorResponse（成功负载或结构化错误） -> bridge 封装为 MCP tools/call 结果
```

- **进程与生命周期**：`engine_mcp_bridge` 以 MCP stdio 模式按需由 AI 客户端拉起；启动参数仅接收 `--project-root <abs_path>` 与可选 `--pipe-name`。若 BRP Named Pipe 暂不可连接，工具调用返回 `McpToolError::BridgeUnavailable`（MCP `isError: true`），不崩溃。
- **不触碰 `engine_sdk` / `engine_ipc`**：bridge 作为独立 crate 仅只读依赖 `engine_ipc`（只读引用其既有 `EditorRequest` / `EditorResponse` 类型与 Named Pipe 编解码函数），或通过 JSON/serde 序列化既有类型构造请求；绝不向 `engine_sdk` 或 `engine_ipc` 破坏性地新增耦合状态。若某个 MCP 工具需要组合多个 BRP 请求（如 `scene_set_material` = 查询材质句柄 + 设置 uniform 参数），由 bridge 在本地拆分为多次既有 `EditorRequest` 调用并保持幂等/顺序执行。
- **会话与幂等**：单次有状态流程限定为 3 阶段：**受理校验（Schema + jail + 限流） -> 执行（Named Pipe BRP 请求/响应，超时控制） -> 结算返回（结构化 JSON 摘要或 `McpToolError`）**。

### 2.2 MCP Tool 目录与 JSON Schema

所有工具通过 MCP `tools/list` 暴露，`inputSchema` 遵循 JSON Schema draft-07 子集（`type/properties/required/additionalProperties/items/enum/minimum/maximum`）。所有 float 字段在解析后额外用 Rust `is_finite()` 拒绝 NaN/Infinity（JSON 字面本身不含 NaN，但需防表达式/超范围指数溢出）。

1. **`scene_list_entities`** — 分页列出当前场景实体。
   ```json
   {"type":"object","additionalProperties":false,"properties":{
     "cursor":{"type":"integer","minimum":0},
     "limit":{"type":"integer","minimum":1,"maximum":200,"default":50},
     "name_filter":{"type":"string","maxLength":128}
   }}
   ```
2. **`scene_inspect_entity`** — 查询指定实体组件与变换/材质摘要。
   ```json
   {"type":"object","additionalProperties":false,"required":["entity_id"],"properties":{
     "entity_id":{"type":"integer","minimum":0}
   }}
   ```
3. **`scene_spawn_entity`** — 在场景中生成实体（映射 `SpawnActorArgs`）。
   ```json
   {"type":"object","additionalProperties":false,"required":["name"],"properties":{
     "name":{"type":"string","minLength":1,"maxLength":128},
     "mesh_asset":{"type":"string","maxLength":512,"description":"工程内相对路径 .glb/.obj/.mesh"},
     "position":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3,"default":[0,0,0]},
     "rotation_deg":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3,"default":[0,0,0]},
     "scale":{"type":"array","items":{"type":"number","exclusiveMinimum":0.001,"maximum":1000},"minItems":3,"maxItems":3,"default":[1,1,1]},
     "parent_id":{"type":"integer","minimum":0}
   }}
   ```
4. **`scene_set_transform`** — 修改实体位置/旋转/缩放（未给字段保持不变）。
   ```json
   {"type":"object","additionalProperties":false,"required":["entity_id"],"properties":{
     "entity_id":{"type":"integer","minimum":0},
     "position":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},
     "rotation_deg":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},
     "scale":{"type":"array","items":{"type":"number","exclusiveMinimum":0.001,"maximum":1000},"minItems":3,"maxItems":3}
   }}
   ```
5. **`scene_set_material`** — 修改实体材质参数补丁（映射 `MaterialPatchArgs`）。
   ```json
   {"type":"object","additionalProperties":false,"required":["entity_id"],"properties":{
     "entity_id":{"type":"integer","minimum":0},
     "base_color":{"type":"array","items":{"type":"number","minimum":0,"maximum":1},"minItems":4,"maxItems":4},
     "metallic":{"type":"number","minimum":0,"maximum":1},
     "roughness":{"type":"number","minimum":0,"maximum":1},
     "emissive":{"type":"array","items":{"type":"number","minimum":0,"maximum":100},"minItems":3,"maxItems":3}
   }}
   ```
6. **`scene_set_lighting`** — 调整场景光照与环境光（主光方向欧拉角、颜色、强度、环境光亮度）。
   ```json
   {"type":"object","additionalProperties":false,"properties":{
     "sun_rotation_deg":{"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3},
     "sun_color":{"type":"array","items":{"type":"number","minimum":0,"maximum":1},"minItems":3,"maxItems":3},
     "sun_intensity_lux":{"type":"number","minimum":0,"maximum":200000},
     "ambient_intensity":{"type":"number","minimum":0,"maximum":10}
   }}
   ```
7. **`scene_save_load`** — 保存或加载场景（仅允许工程 `scenes/` 目录下 `.ron` 文件）。
   ```json
   {"type":"object","additionalProperties":false,"required":["action","scene_relative_path"],"properties":{
     "action":{"type":"string","enum":["save","load"]},
     "scene_relative_path":{"type":"string","pattern":"^scenes/[A-Za-z0-9_/-]+\\.ron$","maxLength":256}
   }}
   ```
8. **`viewport_capture_evidence`** — 捕获视口证据截图（映射 `ViewportCaptureArgs` / `ViewportCaptureResult`）。
   ```json
   {"type":"object","additionalProperties":false,"required":["width","height","output_relative_path"],"properties":{
     "width":{"type":"integer","minimum":16,"maximum":3840},
     "height":{"type":"integer","minimum":16,"maximum":3840},
     "output_relative_path":{"type":"string","pattern":"^evidence/[A-Za-z0-9_/-]+\\.png$","maxLength":256},
     "timeout_ms":{"type":"integer","minimum":1,"maximum":15000,"default":5000}
   }}
   ```
9. **`engine_get_profiler_stats`** — 查询引擎帧率、CPU/GPU 耗时、draw call、三角形数与实体数。
   ```json
   {"type":"object","additionalProperties":false,"properties":{}}
   ```

### 2.3 安全边界与限流规则

- **路径 jail**：所有传入相对路径（`mesh_asset`、`scene_relative_path`、`output_relative_path`）先经 `validate_jailed_relative_path` 拒绝绝对路径、盘符、`RootDir`、任何 `ParentDir`（`..`）与 NUL；再拼接到 `--project-root` 后用 `canonicalize`（目标不存在时 `canonicalize` 最近已存在祖先目录并校验前缀）做二次前缀比对，防符号链接逃逸。落盘目录严格限定在 `scenes/`（场景）与 `evidence/`（截图）子目录内。绝不执行外部 shell 命令。
- **有限浮点与幅度钳制**：所有坐标/角度绝对值上限 `MAX_TRANSFORM_MAGNITUDE = 1,000,000`（建议编辑器实际推荐区间 `[-10000, 10000]`，超 1e6 直接拒绝）；`scale` 限定 `(0.001, 1000]`；材质通道限定 `[0,1]`、`emissive` 限定 `[0,100]`；光照强度 `sun_intensity_lux` 上限 200,000。非有限浮点返回 `McpToolError::NonFiniteValue(field)`。
- **实体与上下文边界**：`scene_list_entities` `limit` 硬上限 200，返回摘要字段精简（id、name、transform 位置），详情由 `scene_inspect_entity` 单查；单次 `tools/call` 最大输入 JSON 64KB；实体名长度 <= 128 字符。
- **速率限制与并发**：
  - 每工具令牌桶：默认普通场景修改工具 30 req/s（突发 60），`viewport_capture_evidence` 1 req/s（突发 2），`engine_get_profiler_stats` 10 req/s；超限立即返回 `McpToolError::RateLimited { retry_after_ms }`，不排队堆积。
  - 同一 bridge 实例对 BRP Named Pipe 串行发送请求（单请求超时默认 5s，捕获截图按 `timeout_ms`），在途请求数上限 4（超出直接拒绝而非无限排队），防失控 AI 循环打爆渲染主线程。
  - 破坏性保护：`scene_save_load` 的 `load` 会替换当前未保存场景，要求请求显式携带 `"confirm_unsaved_discard": true` 可选扩展字段或在响应中先返回未保存警告（bridge 侧状态标记 dirty 跟踪）；`save` 覆盖已存在场景文件前先在工程内生成 `.bak` 备份。

### 2.4 端到端 AI 场景构建闭环工作流

1. **连接与勘察**：AI 客户端 `initialize` + `tools/list` -> 调用 `scene_list_entities(limit=100)` 与 `engine_get_profiler_stats()` 获取当前场景基底和性能预算。
2. **规划与生成**：AI 按场景设计分批调用 `scene_spawn_entity`（如地面、建筑块、树木，合理设置 `parent_id` 形成层级）与 `scene_set_lighting`（主光方向、环境光）。bridge 校验参数后逐条翻译为 BRP `EditorRequest` 发送 Named Pipe，收集新分配的实体 ID。
3. **材质与变换微调**：对返回的实体 ID 调用 `scene_set_transform`（摆位对齐）与 `scene_set_material`（调整色彩、粗糙度、金属度）。每次工具响应返回简洁 JSON 确认（新状态或具体字段错误），AI 据此修正非法参数。
4. **保存场景**：调用 `scene_save_load {"action":"save","scene_relative_path":"scenes/ai_courtyard.ron"}`，在工程内持久化场景（自动生成 `.bak`）。
5. **视觉验证（Evidence）**：调用 `viewport_capture_evidence`（如 1280x720，输出 `evidence/step5_courtyard.png`）。`engine_host` 在指定帧完成离屏渲染并写出 PNG（低频捕获路径，与零拷贝 `SharedSurfaceRing` 主路径解耦），bridge 返回相对路径、帧号与字节数；AI 客户端读取图像检查构图、穿模、光照过曝。
6. **迭代与性能复核**：若截图发现问题（如物体漂浮、光照过暗），AI 再次执行步骤 3 修正并重新截图；最后调用 `engine_get_profiler_stats` 确认 draw call / 帧耗时在预算内，完成闭环。
