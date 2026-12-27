//! Phase 9A（跨平台零拷贝 `SharedSurfaceRing`）与 Phase 9B（MCP -> BRP 桥接）API 契约。
//!
//! 仅依赖 `std`，可独立通过 `rustc --edition 2024 --crate-type lib` 检查。

use std::fmt;
use std::path::{Component, Path};

/// 跨平台原生 GPU 可共享表面句柄（严禁 CPU 回读像素缓冲）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformSurfaceHandle {
    /// Windows：DX12 堆/资源导出的 DXGI 共享句柄名与 NT 句柄值，供 DX11 打开。
    WindowsDxgi {
        /// 共享对象名称（`OpenSharedResourceByName` 使用的名称）。
        shared_handle_name: String,
        /// 原生 NT 句柄数值表示（仅作不透明的平台句柄位模式传递）。
        nt_handle_value: u64,
        /// 目标共享资源的 fence 初始完成值。
        fence_value: u64,
    },
    /// macOS：基于 `IOSurface`  backing 的 Metal 纹理标识。
    MacOsIoSurface {
        /// `IOSurfaceGetID` 返回的 32 位 ID。
        io_surface_id: u32,
        /// 表面像素宽度。
        width: u32,
        /// 表面像素高度。
        height: u32,
    },
    /// Linux：Vulkan `VK_KHR_external_memory_fd` 导出的 DMA-BUF fd 与 DRM 修饰符。
    LinuxDmaBuf {
        /// `dup` 后的 DMA-BUF 文件描述符（接收方负责关闭其副本）。
        dma_buf_fd: i32,
        /// DRM fourcc 像素格式（如 `DRM_FORMAT_ARGB8888`）。
        fourcc: u32,
        /// DRM format modifier（线性或显式平铺布局标识）。
        modifier: u64,
    },
}

/// 跨进程/跨 API 外部同步原语（GPU 时间线同步，而非 CPU 阻塞等待）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExternalSyncPrimitive {
    /// Windows：`ID3D12Fence` 共享句柄与期望信号值（DX11 侧通过 keyed mutex / fence 查询配合）。
    WindowsD3D12Fence {
        /// 共享 fence 的 NT 句柄数值表示。
        shared_fence_handle: u64,
        /// 写完成信号值。
        signal_value: u64,
    },
    /// macOS：`MTLSharedEvent` 句柄与信号值。
    MacOsMtlSharedEvent {
        /// 共享事件句柄标识。
        shared_event_handle: u64,
        /// 目标信号值。
        signal_value: u64,
    },
    /// Linux：由外部信号量导出的 `sync_file` fd 或 `VK_KHR_external_semaphore_fd` fd。
    LinuxSyncFileFd {
        /// `sync_file` fd（>= 0 有效，-1 表示无附加 fence）。
        sync_file_fd: i32,
        /// 二进制外部信号量 fd（可选）。
        semaphore_fd: Option<i32>,
    },
}

/// 环形队列单个槽位的跨平台帧描述符。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrossPlatformFrameDescriptor {
    /// 槽位序号 `0..ring_capacity`。
    pub slot_index: u32,
    /// 单调递增帧序号。
    pub frame_index: u64,
    /// 渲染宽度（像素）。
    pub width: u32,
    /// 渲染高度（像素）。
    pub height: u32,
    /// 原生 GPU 共享句柄。
    pub surface: PlatformSurfaceHandle,
    /// 生产者“渲染完成、可读”同步原语。
    pub render_complete_sync: ExternalSyncPrimitive,
    /// 消费者“读取完成、可复用”同步原语（首帧尚未消费时为 `None`）。
    pub consume_complete_sync: Option<ExternalSyncPrimitive>,
}

/// `SharedSurfaceRing` 跨平台生产者/消费者契约。
///
/// 安全与零拷贝约束：
/// - 任何方法都不得把像素拷贝到 CPU 内存；
/// - 槽位只有在消费者信号完成后才能被重新 acquire；
/// - 句柄/fd 的所有权转移与 `dup`/`CloseHandle` 责任由后端实现显式管理。
pub trait CrossPlatformSurfaceRing {
    /// 环形缓冲槽位数（典型为 3）。
    fn capacity(&self) -> usize;

    /// 生产者申请一个可写槽位；无空闲槽位时返回 `None`（由上层决定跳帧或等待 GPU fence）。
    fn acquire_write_slot(&mut self) -> Option<u32>;

    /// 生产者完成该槽位 GPU 写入并发布帧描述符。
    fn present_slot(&mut self, slot_index: u32, frame_index: u64) -> Result<(), SurfaceRingError>;

    /// 获取当前已发布且未被消费的最旧帧描述符（消费者侧调用）。
    fn peek_readable_frame(&self) -> Option<&CrossPlatformFrameDescriptor>;

    /// 消费者确认完成读取并释放槽位（携带消费完成同步值）。
    fn release_consumed_slot(&mut self, slot_index: u32) -> Result<(), SurfaceRingError>;
}

/// 共享表面环操作错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SurfaceRingError {
    /// 槽位索引越界或当前状态不允许该操作。
    InvalidSlotState(u32),
    /// 平台句柄导入失败。
    ImportFailed(String),
    /// 后端不支持所请求的跨 API 同步方式。
    UnsupportedSync(String),
}

impl fmt::Display for SurfaceRingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSlotState(s) => write!(f, "invalid slot state at index {s}"),
            Self::ImportFailed(msg) => write!(f, "external surface import failed: {msg}"),
            Self::UnsupportedSync(msg) => write!(f, "unsupported external sync: {msg}"),
        }
    }
}

impl std::error::Error for SurfaceRingError {}

/// 位置、旋转、缩放允许的最大绝对值安全边界。
pub const MAX_TRANSFORM_MAGNITUDE: f32 = 1_000_000.0;
/// 视口捕获允许的最小边长。
pub const MIN_CAPTURE_DIMENSION: u32 = 16;
/// 视口捕获允许的最大边长。
pub const MAX_CAPTURE_DIMENSION: u32 = 3840;
/// 单次视口捕获允许的最大超时（毫秒）。
pub const MAX_CAPTURE_TIMEOUT_MS: u64 = 15_000;

/// 检查数组浮点是否全部有限。
fn all_finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite())
}

/// 校验相对证据落盘路径：禁止绝对路径、盘符、根目录与 `..` 逃逸。
pub fn validate_jailed_relative_path(path: &str) -> Result<(), McpToolError> {
    if path.trim().is_empty() || path.contains('\0') {
        return Err(McpToolError::PathJailViolation("path is empty or contains NUL".into()));
    }
    let p = Path::new(path);
    for comp in p.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            _ => {
                return Err(McpToolError::PathJailViolation(format!(
                    "path segment not allowed in jail: {path}"
                )));
            }
        }
    }
    Ok(())
}

/// MCP 工具调用错误（桥接层映射为 JSON-RPC error / MCP `isError` 结果）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpToolError {
    /// 参数缺失或类型/取值非法（指明具体字段）。
    InvalidParams(String),
    /// 数值非有限（NaN/Inf）。
    NonFiniteValue(String),
    /// 路径超出工程沙箱（jail）。
    PathJailViolation(String),
    /// 触发令牌桶或并发频率限制。
    RateLimited {
        /// 建议重试等待毫秒数。
        retry_after_ms: u64,
    },
    /// Named Pipe BRP 通道不可用或已断开。
    BridgeUnavailable(String),
    /// 等待 BRP 响应超时。
    Timeout,
    /// BRP `EditorRequest` 执行返回业务错误。
    EngineRejected(String),
}

impl fmt::Display for McpToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidParams(msg) => write!(f, "invalid params: {msg}"),
            Self::NonFiniteValue(field) => write!(f, "non-finite numeric value in field: {field}"),
            Self::PathJailViolation(msg) => write!(f, "path jail violation: {msg}"),
            Self::RateLimited { retry_after_ms } => {
                write!(f, "rate limited, retry after {retry_after_ms} ms")
            }
            Self::BridgeUnavailable(msg) => write!(f, "BRP bridge unavailable: {msg}"),
            Self::Timeout => write!(f, "BRP request timed out"),
            Self::EngineRejected(msg) => write!(f, "engine rejected request: {msg}"),
        }
    }
}

impl std::error::Error for McpToolError {}

/// `scene_spawn_entity` 工具参数。
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnActorArgs {
    /// 实体显示名称（非空，最大 128 字符）。
    pub name: String,
    /// 可选工程内网格资产相对路径。
    pub mesh_asset: Option<String>,
    /// 初始世界坐标 `[x, y, z]`。
    pub position: [f32; 3],
    /// 欧拉角（度）`[pitch, yaw, roll]`。
    pub rotation_deg: [f32; 3],
    /// 缩放 `[sx, sy, sz]`（每轴范围 `(0.001, 1000.0]`）。
    pub scale: [f32; 3],
    /// 可选父实体 ID。
    pub parent_id: Option<u64>,
}

impl SpawnActorArgs {
    /// 边界校验：名称、有限浮点、缩放范围与资产路径 jail。
    pub fn validate(&self) -> Result<(), McpToolError> {
        let trimmed = self.name.trim();
        if trimmed.is_empty() || trimmed.chars().count() > 128 {
            return Err(McpToolError::InvalidParams("name length must be 1..=128".into()));
        }
        for (field, arr) in [
            ("position", self.position),
            ("rotation_deg", self.rotation_deg),
            ("scale", self.scale),
        ] {
            if !all_finite(&arr) {
                return Err(McpToolError::NonFiniteValue(field.into()));
            }
            if arr.iter().any(|v| v.abs() > MAX_TRANSFORM_MAGNITUDE) && field != "scale" {
                return Err(McpToolError::InvalidParams(format!("{field} exceeds magnitude limit")));
            }
        }
        if self.scale.iter().any(|s| *s <= 0.001 || *s > 1000.0) {
            return Err(McpToolError::InvalidParams("scale axis out of range (0.001, 1000]".into()));
        }
        if let Some(asset) = &self.mesh_asset {
            validate_jailed_relative_path(asset)?;
        }
        Ok(())
    }
}

/// `scene_set_material` 工具的材质补丁参数（`None` 字段不修改）。
#[derive(Debug, Clone, PartialEq)]
pub struct MaterialPatchArgs {
    /// 目标实体 ID。
    pub entity_id: u64,
    /// 基础颜色线性 RGBA（每通道 `[0.0, 1.0]`）。
    pub base_color: Option<[f32; 4]>,
    /// 金属度 `[0.0, 1.0]`。
    pub metallic: Option<f32>,
    /// 粗糙度 `[0.0, 1.0]`。
    pub roughness: Option<f32>,
    /// 自发光 RGB 强度（非负有限，单通道上限 100.0）。
    pub emissive: Option<[f32; 3]>,
}

impl MaterialPatchArgs {
    /// 校验所有提供的通道有限且处于合法物理范围。
    pub fn validate(&self) -> Result<(), McpToolError> {
        if let Some(c) = self.base_color {
            if !all_finite(&c) {
                return Err(McpToolError::NonFiniteValue("base_color".into()));
            }
            if c.iter().any(|v| !(0.0..=1.0).contains(v)) {
                return Err(McpToolError::InvalidParams("base_color channels must be in [0,1]".into()));
            }
        }
        for (field, value) in [("metallic", self.metallic), ("roughness", self.roughness)] {
            if let Some(v) = value {
                if !v.is_finite() {
                    return Err(McpToolError::NonFiniteValue(field.into()));
                }
                if !(0.0..=1.0).contains(&v) {
                    return Err(McpToolError::InvalidParams(format!("{field} must be in [0,1]")));
                }
            }
        }
        if let Some(e) = self.emissive {
            if !all_finite(&e) {
                return Err(McpToolError::NonFiniteValue("emissive".into()));
            }
            if e.iter().any(|v| !(0.0..=100.0).contains(v)) {
                return Err(McpToolError::InvalidParams("emissive channels must be in [0,100]".into()));
            }
        }
        Ok(())
    }
}

/// `viewport_capture_evidence` 工具参数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewportCaptureArgs {
    /// 捕获宽度（像素）。
    pub width: u32,
    /// 捕获高度（像素）。
    pub height: u32,
    /// 相对工程证据目录的落盘路径（如 `"evidence/shot_001.png"`）。
    pub output_relative_path: String,
    /// 捕获超时时间（毫秒）。
    pub timeout_ms: u64,
}

impl ViewportCaptureArgs {
    /// 校验分辨率上限、超时上限与路径 jail。
    pub fn validate(&self) -> Result<(), McpToolError> {
        if !(MIN_CAPTURE_DIMENSION..=MAX_CAPTURE_DIMENSION).contains(&self.width)
            || !(MIN_CAPTURE_DIMENSION..=MAX_CAPTURE_DIMENSION).contains(&self.height)
        {
            return Err(McpToolError::InvalidParams(format!(
                "capture dimensions must be within {MIN_CAPTURE_DIMENSION}..={MAX_CAPTURE_DIMENSION}"
            )));
        }
        if self.timeout_ms == 0 || self.timeout_ms > MAX_CAPTURE_TIMEOUT_MS {
            return Err(McpToolError::InvalidParams(format!(
                "timeout_ms must be in 1..={MAX_CAPTURE_TIMEOUT_MS}"
            )));
        }
        validate_jailed_relative_path(&self.output_relative_path)
    }
}

/// `viewport_capture_evidence` 工具成功返回结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewportCaptureResult {
    /// 相对工程根目录的已保存截图路径。
    pub relative_path: String,
    /// 实际捕获宽度。
    pub width: u32,
    /// 实际捕获高度。
    pub height: u32,
    /// 捕获对应的引擎帧序号。
    pub captured_frame_index: u64,
    /// 写入文件字节数。
    pub byte_size: u64,
}

/// `engine_mcp_bridge` 对 MCP 工具层的统一桥接契约。
///
/// 实现方职责：参数边界校验 -> 速率限制检查 -> 翻译为既有 Named Pipe BRP
/// `EditorRequest` -> 限时等待响应 -> 序列化为工具 JSON 文本。
/// 本契约不修改 `engine_sdk` 中的 BRP 协议定义。
pub trait McpSceneBridgeApi {
    /// 列出场景实体（分页游标与上限，防止大场景撑爆 LLM 上下文）。
    fn scene_list_entities(
        &self,
        cursor: Option<u64>,
        limit: u32,
        name_filter: Option<&str>,
    ) -> Result<String, McpToolError>;

    /// 查询单个实体详情（组件列表、变换、材质摘要）。
    fn scene_inspect_entity(&self, entity_id: u64) -> Result<String, McpToolError>;

    /// 生成实体并返回新实体 ID 的 JSON 摘要。
    fn scene_spawn_entity(&self, args: &SpawnActorArgs) -> Result<String, McpToolError>;

    /// 设置实体世界变换（三组三分量向量，参数 `Option` 表示保持不变）。
    fn scene_set_transform(
        &self,
        entity_id: u64,
        position: Option<[f32; 3]>,
        rotation_deg: Option<[f32; 3]>,
        scale: Option<[f32; 3]>,
    ) -> Result<String, McpToolError>;

    /// 应用材质补丁。
    fn scene_set_material(&self, args: &MaterialPatchArgs) -> Result<String, McpToolError>;

    /// 设置场景光照参数（主光方向、颜色、强度与环境光 JSON 描述，内部做边界钳制）。
    fn scene_set_lighting(&self, lighting_patch_json: &str) -> Result<String, McpToolError>;

    /// 保存或加载场景（`save` 为 `true` 时保存，否则加载；路径须在工程沙箱内）。
    fn scene_save_load(&self, save: bool, scene_relative_path: &str) -> Result<String, McpToolError>;

    /// 触发视口离屏捕获并写入受 jail 约束的证据目录。
    fn viewport_capture_evidence(
        &self,
        args: &ViewportCaptureArgs,
    ) -> Result<ViewportCaptureResult, McpToolError>;

    /// 获取引擎性能分析统计（帧耗时、draw call、三角形数、内存等 JSON）。
    fn engine_get_profiler_stats(&self) -> Result<String, McpToolError>;
}

#[cfg(test)]
mod contract_tests {
    use super::*;

    #[test]
    fn surface_handle_and_descriptor_are_platform_tagged() {
        let desc = CrossPlatformFrameDescriptor {
            slot_index: 0,
            frame_index: 7,
            width: 1920,
            height: 1080,
            surface: PlatformSurfaceHandle::LinuxDmaBuf {
                dma_buf_fd: 42,
                fourcc: 0x34325241,
                modifier: 0,
            },
            render_complete_sync: ExternalSyncPrimitive::LinuxSyncFileFd {
                sync_file_fd: 43,
                semaphore_fd: None,
            },
            consume_complete_sync: None,
        };
        assert_eq!(desc.slot_index, 0);
        assert_eq!(desc.frame_index, 7);
    }

    #[test]
    fn spawn_actor_validation_rejects_non_finite_and_bad_paths() {
        let ok = SpawnActorArgs {
            name: "DirectionalLight".into(),
            mesh_asset: Some("assets/meshes/cube.glb".into()),
            position: [0.0, 2.0, 0.0],
            rotation_deg: [0.0, 45.0, 0.0],
            scale: [1.0, 1.0, 1.0],
            parent_id: None,
        };
        assert!(ok.validate().is_ok());

        let nan_pos = SpawnActorArgs { position: [f32::NAN, 0.0, 0.0], ..ok.clone() };
        assert_eq!(nan_pos.validate(), Err(McpToolError::NonFiniteValue("position".into())));

        let escape = SpawnActorArgs { mesh_asset: Some("../outside.glb".into()), ..ok };
        assert!(matches!(escape.validate(), Err(McpToolError::PathJailViolation(_))));
    }

    #[test]
    fn material_and_capture_bounds_enforced() {
        let mat = MaterialPatchArgs {
            entity_id: 3,
            base_color: Some([1.0, 0.5, 0.2, 1.0]),
            metallic: Some(0.8),
            roughness: Some(0.2),
            emissive: None,
        };
        assert!(mat.validate().is_ok());
        assert!(MaterialPatchArgs { roughness: Some(1.5), ..mat }.validate().is_err());

        let cap = ViewportCaptureArgs {
            width: 1280,
            height: 720,
            output_relative_path: "evidence/frame.png".into(),
            timeout_ms: 3000,
        };
        assert!(cap.validate().is_ok());
        let bad_cap = ViewportCaptureArgs {
            width: 8000,
            output_relative_path: "C:/escape.png".into(),
            ..cap
        };
        assert!(bad_cap.validate().is_err());
        assert!(validate_jailed_relative_path("evidence/nested/ok.png").is_ok());
    }

    #[test]
    fn bridge_trait_mock_and_error_display() {
        struct MockBridge;
        impl McpSceneBridgeApi for MockBridge {
            fn scene_list_entities(&self, _c: Option<u64>, _l: u32, _f: Option<&str>) -> Result<String, McpToolError> {
                Ok("{\"entities\":[]}".into())
            }
            fn scene_inspect_entity(&self, _id: u64) -> Result<String, McpToolError> {
                Err(McpToolError::EngineRejected("entity not found".into()))
            }
            fn scene_spawn_entity(&self, args: &SpawnActorArgs) -> Result<String, McpToolError> {
                args.validate()?;
                Ok("{\"id\":1}".into())
            }
            fn scene_set_transform(&self, _id: u64, _p: Option<[f32; 3]>, _r: Option<[f32; 3]>, _s: Option<[f32; 3]>) -> Result<String, McpToolError> {
                Ok("{}".into())
            }
            fn scene_set_material(&self, args: &MaterialPatchArgs) -> Result<String, McpToolError> {
                args.validate()?;
                Ok("{}".into())
            }
            fn scene_set_lighting(&self, _j: &str) -> Result<String, McpToolError> { Ok("{}".into()) }
            fn scene_save_load(&self, save: bool, rel: &str) -> Result<String, McpToolError> {
                validate_jailed_relative_path(rel)?;
                Ok(if save { "saved" } else { "loaded" }.into())
            }
            fn viewport_capture_evidence(&self, args: &ViewportCaptureArgs) -> Result<ViewportCaptureResult, McpToolError> {
                args.validate()?;
                Ok(ViewportCaptureResult {
                    relative_path: args.output_relative_path.clone(),
                    width: args.width,
                    height: args.height,
                    captured_frame_index: 10,
                    byte_size: 1024,
                })
            }
            fn engine_get_profiler_stats(&self) -> Result<String, McpToolError> { Ok("{}".into()) }
        }
        let bridge = MockBridge;
        assert_eq!(bridge.scene_list_entities(None, 50, None).unwrap(), "{\"entities\":[]}");
        let err = bridge.scene_inspect_entity(999).unwrap_err();
        assert!(err.to_string().contains("entity not found"));
        assert_eq!(
            McpToolError::RateLimited { retry_after_ms: 250 }.to_string(),
            "rate limited, retry after 250 ms"
        );
    }
}
