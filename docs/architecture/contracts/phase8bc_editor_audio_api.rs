//! Phase 8B（编辑器多选、框选与布局持久化）与 Phase 8C（外部音频资产与混音总线）API 契约。
//!
//! 本文件仅声明契约与轻量值语义，不绑定外部 crate，可直接通过
//! `rustc --edition 2024 --crate-type lib` 独立检查。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

/// 当前布局文件 schema 版本号。
pub const LAYOUT_SCHEMA_VERSION: u32 = 1;
/// 音频引擎内部标准化采样率（Hz）。
pub const AUDIO_SAMPLE_RATE_HZ: u32 = 48_000;
/// 音频引擎内部标准化声道数（立体声）。
pub const AUDIO_CHANNELS: u16 = 2;

/// 多选模式下对用户点选意图的解释方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionMode {
    /// 清空既有选择并仅选中新目标（无修饰键）。
    Replace,
    /// 追加到选择集，不取消已选实体（Ctrl 点击未选中项或框选追加）。
    Add,
    /// 切换目标选中状态：已选则移除，未选则加入（Ctrl / Shift 切换语义）。
    Toggle,
}

/// 编辑器选择集合：一个主选中实体加若干次选中实体。
///
/// 实体以位索引 `u64` 标识；`primary` 用于属性检查器焦点、轴向 gizmo 锚点与
/// “以主实体为枢轴”的变换。集合内所有实体位保证唯一且有序遍历。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SelectionSet {
    /// 主选中实体；为空集合时为 `None`。
    pub primary: Option<u64>,
    /// 次选中实体位（不包含 `primary`）。
    pub secondary: BTreeSet<u64>,
}

impl SelectionSet {
    /// 创建空选择集。
    pub fn new() -> Self {
        Self::default()
    }

    /// 按给定模式将单个实体应用到选择集，返回应用后的主选中实体。
    pub fn apply(&mut self, entity: u64, mode: SelectionMode) -> Option<u64> {
        match mode {
            SelectionMode::Replace => {
                self.clear();
                self.primary = Some(entity);
            }
            SelectionMode::Add => {
                if self.primary.is_none() {
                    self.primary = Some(entity);
                } else if self.primary != Some(entity) {
                    self.secondary.insert(entity);
                }
            }
            SelectionMode::Toggle => {
                if self.primary == Some(entity) {
                    self.primary = self.secondary.pop_first();
                } else if self.secondary.remove(&entity) {
                    // 已从次选中移除，主选中保持不变。
                } else {
                    if let Some(old_primary) = self.primary.replace(entity) {
                        self.secondary.insert(old_primary);
                    }
                    self.secondary.remove(&entity);
                }
            }
        }
        self.primary
    }

    /// 清空主选中与全部次选中。
    pub fn clear(&mut self) {
        self.primary = None;
        self.secondary.clear();
    }

    /// 判断实体是否处于选中状态。
    pub fn contains(&self, entity: u64) -> bool {
        self.primary == Some(entity) || self.secondary.contains(&entity)
    }

    /// 选中实体总数（含主选中）。
    pub fn len(&self) -> usize {
        self.primary.map_or(0, |_| 1) + self.secondary.len()
    }

    /// 是否未选中任何实体。
    pub fn is_empty(&self) -> bool {
        self.primary.is_none()
    }

    /// 按确定顺序遍历所有选中实体（主选中优先）。
    pub fn iter(&self) -> impl Iterator<Item = u64> + '_ {
        self.primary.into_iter().chain(self.secondary.iter().copied())
    }

    /// 将框选命中的实体并入选择集：空集时首个命中项成为主选中，其余进入次选中。
    pub fn extend_from_marquee<I: IntoIterator<Item = u64>>(&mut self, hits: I, mode: SelectionMode) {
        if mode == SelectionMode::Replace {
            self.clear();
        }
        for entity in hits {
            if !self.contains(entity) {
                self.apply(entity, SelectionMode::Add);
            }
        }
    }
}

/// 视口归一化 UV 坐标下的框选矩形（左上角原点，值域 `[0, 1]`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarqueeRectUv {
    /// 左边界 UV。
    pub min_x: f32,
    /// 上边界 UV。
    pub min_y: f32,
    /// 右边界 UV。
    pub max_x: f32,
    /// 下边界 UV。
    pub max_y: f32,
}

impl MarqueeRectUv {
    /// 由任意两个拖拽端点构造并规范化顺序；非有限输入返回 `None`。
    pub fn from_corners(x0: f32, y0: f32, x1: f32, y1: f32) -> Option<Self> {
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            return None;
        }
        Some(Self {
            min_x: x0.min(x1).clamp(0.0, 1.0),
            min_y: y0.min(y1).clamp(0.0, 1.0),
            max_x: x0.max(x1).clamp(0.0, 1.0),
            max_y: y0.max(y1).clamp(0.0, 1.0),
        })
    }

    /// 框选面积（UV 平方单位）。
    pub fn area(&self) -> f32 {
        (self.max_x - self.min_x) * (self.max_y - self.min_y)
    }

    /// 判断一个投影到 UV 空间的点是否落在框内（含边界）。
    pub fn contains_point(&self, u: f32, v: f32) -> bool {
        u >= self.min_x && u <= self.max_x && v >= self.min_y && v <= self.max_y
    }
}

/// 多实体变换枢轴策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransformPivot {
    /// 所有选中实体世界包围盒中心。
    BoundingCenter,
    /// 主选中实体原点。
    PrimaryEntity,
}

/// 一次作用于多选集合的变换操作。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MultiTransformOp {
    /// 世界空间平移偏移。
    Translate {
        /// 位移向量（米）。
        delta: [f32; 3],
    },
    /// 绕指定枢轴与轴旋转。
    Rotate {
        /// 单位旋转轴。
        axis: [f32; 3],
        /// 旋转角（弧度）。
        angle_rad: f32,
    },
    /// 绕枢轴的非均匀缩放倍率。
    Scale {
        /// 各轴缩放倍率。
        factor: [f32; 3],
    },
}

/// 快捷键映射表：动作名（如 `"editor.focus_selection"`）到按键序列（如 `"F"`、`"Ctrl+S"`）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KeyBindingMap {
    /// 动作到按键字符串的映射。
    pub bindings: BTreeMap<String, String>,
}

impl KeyBindingMap {
    /// 绑定或覆盖某动作的快捷键；空动作名或空按键序列返回 `false`。
    pub fn bind(&mut self, action: impl Into<String>, chord: impl Into<String>) -> bool {
        let action = action.into();
        let chord = chord.into();
        if action.trim().is_empty() || chord.trim().is_empty() {
            return false;
        }
        self.bindings.insert(action, chord);
        true
    }

    /// 查询动作对应的快捷键。
    pub fn chord_for(&self, action: &str) -> Option<&str> {
        self.bindings.get(action).map(String::as_str)
    }

    /// 移除某动作的自定义绑定，返回是否存在旧绑定。
    pub fn unbind(&mut self, action: &str) -> bool {
        self.bindings.remove(action).is_some()
    }
}

/// 编辑器布局持久化配置，对应 `%LOCALAPPDATA%\09-rust-engine\layout.ron`。
#[derive(Debug, Clone, PartialEq)]
pub struct EditorLayoutConfig {
    /// schema 版本号，加载时必须与支持的版本匹配或触发回退。
    pub schema_version: u32,
    /// 左侧面板宽度（逻辑像素）。
    pub left_panel_width: f32,
    /// 右侧属性面板宽度（逻辑像素）。
    pub right_panel_width: f32,
    /// 底部控制台/资产面板高度（逻辑像素）。
    pub bottom_panel_height: f32,
    /// 左侧面板是否折叠。
    pub left_collapsed: bool,
    /// 右侧属性面板是否折叠。
    pub right_collapsed: bool,
    /// 底部面板是否折叠。
    pub bottom_collapsed: bool,
    /// 上次打开的工程目录路径。
    pub last_project_path: Option<String>,
    /// 上次打开的场景文件路径。
    pub last_scene_path: Option<String>,
    /// 自定义快捷键表。
    pub keybindings: KeyBindingMap,
}

impl Default for EditorLayoutConfig {
    fn default() -> Self {
        Self {
            schema_version: LAYOUT_SCHEMA_VERSION,
            left_panel_width: 280.0,
            right_panel_width: 340.0,
            bottom_panel_height: 220.0,
            left_collapsed: false,
            right_collapsed: false,
            bottom_collapsed: false,
            last_project_path: None,
            last_scene_path: None,
            keybindings: KeyBindingMap::default(),
        }
    }
}

impl EditorLayoutConfig {
    /// 对越界或 NaN 尺寸做钳制归一化，保证恢复布局后窗口可用。
    pub fn sanitized(mut self) -> Self {
        if !self.left_panel_width.is_finite() {
            self.left_panel_width = 280.0;
        }
        if !self.right_panel_width.is_finite() {
            self.right_panel_width = 340.0;
        }
        if !self.bottom_panel_height.is_finite() {
            self.bottom_panel_height = 220.0;
        }
        self.left_panel_width = self.left_panel_width.clamp(160.0, 960.0);
        self.right_panel_width = self.right_panel_width.clamp(200.0, 1080.0);
        self.bottom_panel_height = self.bottom_panel_height.clamp(80.0, 800.0);
        self.schema_version = LAYOUT_SCHEMA_VERSION;
        self
    }
}

/// 布局读写失败原因。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LayoutError {
    /// 文件不存在。
    NotFound,
    /// I/O 错误描述。
    Io(String),
    /// RON 语法或字段解析失败。
    Parse(String),
    /// schema 版本不受支持（由上层决定回退默认配置或迁移）。
    UnsupportedSchema(u32),
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => write!(f, "layout file not found"),
            Self::Io(msg) => write!(f, "layout io error: {msg}"),
            Self::Parse(msg) => write!(f, "layout parse error: {msg}"),
            Self::UnsupportedSchema(v) => write!(f, "unsupported layout schema version {v}"),
        }
    }
}

impl std::error::Error for LayoutError {}

/// 布局持久化契约：实现方负责原子写入（临时文件 + 替换）与损坏回退。
pub trait LayoutPersistenceApi {
    /// 返回默认布局文件路径（Windows 下为 `%LOCALAPPDATA%\09-rust-engine\layout.ron`）。
    fn default_layout_path(&self) -> PathBuf;

    /// 从指定路径加载布局；schema 不符返回 `LayoutError::UnsupportedSchema`。
    fn load_layout(&self, path: &Path) -> Result<EditorLayoutConfig, LayoutError>;

    /// 原子保存布局到指定路径。
    fn save_layout(&self, path: &Path, config: &EditorLayoutConfig) -> Result<(), LayoutError>;

    /// 加载布局并在任何错误时优雅回退到 `EditorLayoutConfig::default()`。
    fn load_or_default(&self, path: &Path) -> EditorLayoutConfig {
        self.load_layout(path)
            .map(EditorLayoutConfig::sanitized)
            .unwrap_or_default()
    }
}

/// 混音总线标识，固定层级为 `Master -> {BGM, SFX, UI, Voice}`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum AudioBusKind {
    /// 主输出总线。
    Master,
    /// 背景音乐总线。
    Bgm,
    /// 音效总线。
    Sfx,
    /// 界面音效总线。
    Ui,
    /// 语音/对白总线。
    Voice,
}

/// 单条总线的增益、静音与独奏参数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioBusParams {
    /// 增益（dB），合法范围 `[-80.0, 12.0]`；`-80.0` 视为近似静音。
    pub gain_db: f32,
    /// 是否静音（优先级高于独奏以外的通路计算，遵循 mute/solo 矩阵）。
    pub muted: bool,
    /// 是否开启独奏标记；任一非 Master 总线 solo 时其余未 solo 子总线被衰减。
    pub solo: bool,
}

impl Default for AudioBusParams {
    fn default() -> Self {
        Self {
            gain_db: 0.0,
            muted: false,
            solo: false,
        }
    }
}

impl AudioBusParams {
    /// 将 dB 转换为线性幅度系数（`10^(dB/20)`），非有限值返回 `0.0`。
    pub fn linear_gain(&self) -> f32 {
        if !self.gain_db.is_finite() || self.gain_db <= -80.0 {
            0.0
        } else {
            10f32.powf(self.gain_db.clamp(-80.0, 12.0) / 20.0)
        }
    }
}

/// 已加载音频剪辑的稳定句柄 ID。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AudioClipId(pub u64);

/// 外部音频容器格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioClipFormat {
    /// WAV（PCM / IEEE float，解码后统一转 f32）。
    Wav,
    /// OGG Vorbis 压缩音频。
    OggVorbis,
}

/// 解码标准化后的音频元数据：固定 48kHz、双声道、交错 f32 PCM。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioClipMeta {
    /// 剪辑 ID。
    pub id: AudioClipId,
    /// 原始容器格式。
    pub format: AudioClipFormat,
    /// 标准化采样率（恒为 `AUDIO_SAMPLE_RATE_HZ`）。
    pub sample_rate: u32,
    /// 标准化声道数（恒为 `AUDIO_CHANNELS`）。
    pub channels: u16,
    /// 立体声帧数（1 帧 = 左右各 1 个 f32 样本）。
    pub frame_count: u64,
}

impl AudioClipMeta {
    /// 剪辑时长（秒）。
    pub fn duration_seconds(&self) -> f64 {
        self.frame_count as f64 / f64::from(AUDIO_SAMPLE_RATE_HZ)
    }
}

/// 播放请求参数。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioPlayRequest {
    /// 要播放的剪辑句柄。
    pub clip_id: AudioClipId,
    /// 目标子总线（不可直接路由到隐式总线，通常为 `Bgm`/`Sfx`/`Ui`/`Voice`）。
    pub bus: AudioBusKind,
    /// 单语音附加增益（dB）。
    pub gain_db: f32,
    /// 是否循环播放。
    pub looping: bool,
    /// 可选世界坐标位置，用于 3D 空间化衰减与声像。
    pub position: Option<[f32; 3]>,
}

/// 音频子系统错误类型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioError {
    /// 剪辑句柄不存在或已被卸载。
    UnknownClip(AudioClipId),
    /// 剪辑仍被活动语音引用，无法卸载。
    ClipInUse(AudioClipId),
    /// 解码失败原因。
    Decode(String),
    /// 音频输出流错误。
    Stream(String),
    /// 音频线程或流未按契约在 `on_unload` 中完成停止与回收。
    NotShutdown,
}

impl fmt::Display for AudioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownClip(id) => write!(f, "unknown audio clip {}", id.0),
            Self::ClipInUse(id) => write!(f, "audio clip {} is still in use", id.0),
            Self::Decode(msg) => write!(f, "audio decode error: {msg}"),
            Self::Stream(msg) => write!(f, "audio stream error: {msg}"),
            Self::NotShutdown => write!(f, "audio subsystem not shut down cleanly"),
        }
    }
}

impl std::error::Error for AudioError {}

/// 音频资产解码契约：将 WAV / OGG 字节解码并重采样/混音为 48kHz 立体声 f32 PCM。
///
/// 输出交错样本长度必须为 `2 * frame_count`，采样值归一化在 `[-1.0, 1.0]` 附近。
/// 解码工作必须在非实时线程完成，严禁在 cpal 回调中解码或分配大内存。
pub trait AudioAssetDecoder {
    /// 解码完整文件字节并返回元数据与交错立体声 PCM。
    fn decode_to_pcm_48k_stereo(
        &self,
        format: AudioClipFormat,
        encoded_bytes: &[u8],
    ) -> Result<(AudioClipMeta, Vec<f32>), AudioError>;
}

/// 音频混音器对外控制契约（编辑器/游戏线程调用，实时回调线程仅做无锁读取）。
///
/// 实现方必须满足：
/// 1. 控制面与音频回调之间通过无锁环形队列/原子参数传递命令与总线参数；
/// 2. `on_unload` 先停止 `cpal::Stream` 播放并 `drop`，再通知音频工作线程退出并 `join`，
///    确认句柄与缓冲释放后才允许宿主执行 `FreeLibrary`；
/// 3. `on_unload` 可重复调用且幂等。
pub trait AudioMixerApi {
    /// 注册解码后的 PCM 数据到缓存，返回分配的 `AudioClipId`（用于测试/离线导入）。
    fn register_pcm_clip(&mut self, meta: AudioClipMeta, interleaved_pcm: Vec<f32>)
        -> Result<AudioClipId, AudioError>;

    /// 从磁盘异步或同步导入 WAV/OGG 并放入 PCM 环形/驻留缓存。
    fn load_clip_from_bytes(
        &mut self,
        format: AudioClipFormat,
        encoded_bytes: &[u8],
    ) -> Result<AudioClipId, AudioError>;

    /// 卸载未被引用的剪辑；若仍被活动语音引用返回 `AudioError::ClipInUse`。
    fn unload_clip(&mut self, clip_id: AudioClipId) -> Result<(), AudioError>;

    /// 发起播放，返回语音句柄（用于后续停止）。
    fn play(&mut self, request: AudioPlayRequest) -> Result<u64, AudioError>;

    /// 停止指定语音句柄。
    fn stop_voice(&mut self, voice_handle: u64) -> Result<(), AudioError>;

    /// 设置某条总线参数（立即通过原子快照对回调生效）。
    fn set_bus_params(&mut self, bus: AudioBusKind, params: AudioBusParams);

    /// 读取某条总线当前参数。
    fn bus_params(&self, bus: AudioBusKind) -> AudioBusParams;

    /// 当前活动语音数量（诊断用）。
    fn active_voice_count(&self) -> usize;

    /// 停止输出流、回收所有语音、退出并 `join` 私有音频线程的确定性清理钩子。
    fn on_unload(&mut self) -> Result<(), AudioError>;
}

#[cfg(test)]
mod contract_tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn selection_replace_add_toggle_and_primary_invariants() {
        let mut sel = SelectionSet::new();
        sel.apply(10, SelectionMode::Replace);
        assert_eq!(sel.primary, Some(10));
        sel.apply(20, SelectionMode::Add);
        sel.apply(30, SelectionMode::Add);
        assert_eq!(sel.len(), 3);
        assert_eq!(sel.primary, Some(10));

        // Toggle 移除主选中后提升最早次选中。
        sel.apply(10, SelectionMode::Toggle);
        assert_eq!(sel.primary, Some(20));
        assert!(!sel.contains(10));
        assert_eq!(sel.len(), 2);

        // Toggle 未选中项使其成为新主选中，旧主选中并入次选中（总数 +1）。
        sel.apply(10, SelectionMode::Toggle);
        assert_eq!(sel.primary, Some(10));
        assert!(sel.contains(20));
        assert_eq!(sel.len(), 3);
        assert_eq!(sel.iter().count(), sel.len());
    }

    #[test]
    fn marquee_rect_normalizes_and_clamps() {
        let rect = MarqueeRectUv::from_corners(0.8, -0.5, 0.2, 1.4).expect("finite corners");
        assert_eq!((rect.min_x, rect.min_y, rect.max_x, rect.max_y), (0.2, 0.0, 0.8, 1.0));
        assert!(rect.contains_point(0.2, 0.5));
        assert!(!rect.contains_point(0.1, 0.5));
        assert!((rect.area() - 0.6).abs() < 1e-6);
        assert!(MarqueeRectUv::from_corners(f32::NAN, 0.0, 1.0, 1.0).is_none());
    }

    #[test]
    fn marquee_merge_and_layout_sanitize_and_keybindings() {
        let mut sel = SelectionSet::new();
        sel.apply(7, SelectionMode::Replace);
        sel.extend_from_marquee([7, 8, 9], SelectionMode::Add);
        assert_eq!(sel.len(), 3);
        assert_eq!(sel.primary, Some(7));

        let mut cfg = EditorLayoutConfig {
            left_panel_width: 10_000.0,
            right_panel_width: f32::NAN,
            bottom_panel_height: 1.0,
            ..EditorLayoutConfig::default()
        };
        cfg.keybindings.bind("editor.focus", "F");
        assert_eq!(cfg.keybindings.chord_for("editor.focus"), Some("F"));
        assert!(!cfg.keybindings.bind("", "Ctrl+X"));
        cfg = cfg.sanitized();
        assert_eq!(cfg.left_panel_width, 960.0);
        assert_eq!(cfg.right_panel_width, 340.0);
        assert_eq!(cfg.bottom_panel_height, 80.0);
        assert_eq!(cfg.schema_version, LAYOUT_SCHEMA_VERSION);
    }

    struct InMemoryLayoutStore {
        value: RefCell<Result<EditorLayoutConfig, LayoutError>>,
    }

    impl LayoutPersistenceApi for InMemoryLayoutStore {
        fn default_layout_path(&self) -> PathBuf {
            PathBuf::from("layout.ron")
        }

        fn load_layout(&self, _path: &Path) -> Result<EditorLayoutConfig, LayoutError> {
            self.value.borrow().clone()
        }

        fn save_layout(&self, _path: &Path, config: &EditorLayoutConfig) -> Result<(), LayoutError> {
            *self.value.borrow_mut() = Ok(config.clone());
            Ok(())
        }
    }

    #[test]
    fn layout_persistence_falls_back_on_error() {
        let broken = InMemoryLayoutStore {
            value: RefCell::new(Err(LayoutError::UnsupportedSchema(99))),
        };
        assert_eq!(broken.load_or_default(Path::new("layout.ron")), EditorLayoutConfig::default());
    }

    #[test]
    fn audio_params_clip_meta_and_mixer_unload_contract() {
        let params = AudioBusParams { gain_db: -6.0, muted: false, solo: false };
        assert!((params.linear_gain() - 0.501_187).abs() < 1e-4);
        assert_eq!(AudioBusParams { gain_db: f32::NAN, ..params }.linear_gain(), 0.0);

        let meta = AudioClipMeta {
            id: AudioClipId(1),
            format: AudioClipFormat::Wav,
            sample_rate: AUDIO_SAMPLE_RATE_HZ,
            channels: AUDIO_CHANNELS,
            frame_count: 48_000,
        };
        assert!((meta.duration_seconds() - 1.0).abs() < f64::EPSILON);

        struct MockMixer {
            bus: AudioBusParams,
            unloaded: bool,
        }
        impl AudioMixerApi for MockMixer {
            fn register_pcm_clip(&mut self, m: AudioClipMeta, _pcm: Vec<f32>) -> Result<AudioClipId, AudioError> {
                Ok(m.id)
            }
            fn load_clip_from_bytes(&mut self, _f: AudioClipFormat, _b: &[u8]) -> Result<AudioClipId, AudioError> {
                Ok(AudioClipId(1))
            }
            fn unload_clip(&mut self, id: AudioClipId) -> Result<(), AudioError> {
                if id == AudioClipId(1) { Ok(()) } else { Err(AudioError::UnknownClip(id)) }
            }
            fn play(&mut self, _r: AudioPlayRequest) -> Result<u64, AudioError> { Ok(42) }
            fn stop_voice(&mut self, _v: u64) -> Result<(), AudioError> { Ok(()) }
            fn set_bus_params(&mut self, _b: AudioBusKind, p: AudioBusParams) { self.bus = p; }
            fn bus_params(&self, _b: AudioBusKind) -> AudioBusParams { self.bus }
            fn active_voice_count(&self) -> usize { 0 }
            fn on_unload(&mut self) -> Result<(), AudioError> {
                self.unloaded = true;
                Ok(())
            }
        }
        let mut mixer = MockMixer { bus: AudioBusParams::default(), unloaded: false };
        mixer.set_bus_params(AudioBusKind::Sfx, params);
        assert_eq!(mixer.bus_params(AudioBusKind::Sfx), params);
        mixer.on_unload().expect("clean unload");
        assert!(mixer.unloaded);
    }
}
