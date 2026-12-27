# Phase 8B / 8C 工程规格：编辑器多选布局与外部音频资产混音

适用范围：`09-rust-engine` 双进程架构（无头/DX12 `engine_host` + 独立静态编译 `editor_gpui 0.3.0`）。
依赖基线：`bevy_ecs` / `bevy_reflect 0.20.1`、`wgpu 31.0.1`、`cpal 0.18.2`；静态发布产物 **0 外部 DLL**，严格遵守零脚本引擎约束。
对应纯 Rust API 契约文件：`phase8bc_editor_audio_api.rs`（仅使用 `std`，可独立 `rustc` 检查）。

---

## 1. Phase 8B — 编辑器多选、框选与布局持久化

### 1.1 `SelectionSet` 数据模型与选择契约

编辑器侧维护 `SelectionSet`（通过 BRP 同步到 `engine_host` 的选择状态或直接映射实体位）：

- **字段**：`primary: Option<u64>`（主选中实体，对应位索引）、`secondary: BTreeSet<u64>`（次选中实体位，保证唯一且遍历顺序稳定）。不变量：`primary` 绝不出现在 `secondary` 中，`primary == None` 时 `secondary` 必为空。
- **点选修饰键映射**：
  | 输入 | `SelectionMode` | 行为 |
  |---|---|---|
  | 左键单击实体（无修饰键） | `Replace` | 清空旧集，目标成为唯一 `primary`；点空白处清空选择 |
  | `Shift` + 左键 / `Ctrl` + 左键（未选中项） | `Add` / `Toggle` | `Shift` 追加进 `secondary` 不改变 `primary`；`Ctrl` 执行切换 |
  | `Ctrl` + 左键（已选中项） | `Toggle` | 若点中 `primary`：移除它并弹出最小 `secondary` 位为新主选中；若点中次选中：仅移除该项 |
  | `Ctrl` + 左键（未选中项且已有选择） | `Toggle` | 目标成为新 `primary`，旧 `primary` 移入 `secondary`（选择总数 +1）；空集时直接成为 `primary` |
  | `Ctrl`+`A` | 全选可见层实体（受对象类型过滤器约束），首个为 `primary` | |

- **框选（Marquee Frustum Select）契约**：
  1. 拖拽起点与当前指针位置转换为视口 UV（左上角 `(0,0)`，右下角 `(1,1)`），经 `MarqueeRectUv::from_corners` 规范化并钳制到 `[0,1]`。
  2. 当 `area() < 1e-5`（拖拽像素距离 < 4px）时视为点击而非框选，走 `SelectionMode` 点选路径。
  3. 相机视锥通过逆视图投影矩阵求出；将候选实体的世界包围盒（AABB/OBB 8 角点）投影到 NDC 再映射到 UV：
     - 默认模式（从左向右拖）：包围盒全部 8 个投影点都在框内才算命中（包裹语义）；
     - `Alt` 或反向（从右向左拖）模式：任一角点或盒中心在框内即命中（相交语义）。
  4. 遮挡过滤：可选开启深度预检（在 `engine_host` 侧查询射线/深度缓冲，editor 不读回整帧像素）。遮挡检查在 `engine_host` 内完成并只回传命中的实体位列表。
  5. 合并规则：`Replace` 先清空再并入；`Add` 保留既有 `primary` 并把未选中的命中项按位索引升序并入 `secondary`；空集合并入时首个命中项成为 `primary`。

### 1.2 多实体变换枢轴（Pivot）

`TransformPivot` 支持两种模式（快捷键 `.` 在 BoundingCenter 与 PrimaryEntity 间切换，状态显示在视口工具条）：

- `BoundingCenter`（默认）：枢轴为所有选中实体世界包围盒中心的均值中心；旋转/缩放矩阵以该点为不动点计算：
  `world_new_i = T(pivot) * R * S * T(-pivot) * world_old_i`（平移时所有实体共享同一 `delta`）。
- `PrimaryEntity`：枢轴为 `primary` 实体原点；旋转/缩放围绕主实体原点进行，主实体自身旋转/缩放保持局部预期，其余选中实体围绕主实体公转并跟随自转（相对偏移向量旋转，局部朝向同步乘 `R`）。
- 非有限浮点或缩放轴进入 `(0.001, 1000.0]` 之外时拒绝该次变换提交。

### 1.3 合并的多实体 Undo/Redo 命令批处理

- 单次拖拽（从 gizmo `drag_started` 到 `drag_released`）或一次框选属性修改生成 **一个** `CommandBatch`：
  - 拖拽开始时快照所有受影响实体位的变换（`EntityId -> GlobalTransform/LocalTransform` 初值），拖拽中每帧只更新 BRP 预览（`editor_set_transform_preview`，不写入 Undo 栈）；
  - `drag_released` 时对比初末值，仅把有实际变化的实体写入 `TransformBatchCommand { entries: Vec<(EntityId, OldTrs, NewTrs)>, pivot: TransformPivot, op_kind: MultiTransformOpKind }`。
- 连续无拖拽的同帧操作通过 250ms 合并窗口 + 相同操作类型 + 相同实体位集合做合并（coalescing）；撤销栈深度上限 256 批。
- `Undo`/`Redo` 单批原子提交：一次 BRP `EditorRequest::ApplyTransformBatch` 批量下发，失败时回滚本地栈顶指针并弹出通知，保证 editor 与 host 状态一致。

### 1.4 `EditorLayoutConfig` 布局持久化

- **路径**：Windows 下为 `%LOCALAPPDATA%\09-rust-engine\layout.ron`（通过 `std::env::var_os("LOCALAPPDATA")` 解析，缺失时回退到当前用户配置目录；目录不存在时 `create_dir_all`）。
- **持久化字段**（RON 序列化）：
  - `schema_version: u32`（当前 `1`）；
  - 面板尺寸：`left_panel_width`、`right_panel_width`、`bottom_panel_height`（加载后 `sanitized()` 分别钳制到 `[160,960]`、`[200,1080]`、`[80,800]`，NaN 回退默认值 `280/340/220`）；
  - 折叠标志：`left_collapsed`、`right_collapsed`、`bottom_collapsed`；
  - 最近打开：`last_project_path: Option<String>`、`last_scene_path: Option<String>`（启动时检查路径仍存在，不存在则忽略并回退欢迎页，不报错阻断）；
  - `keybindings: KeyBindingMap`：动作名 -> 按键字符串（如 `"editor.save_scene": "Ctrl+S"`）。自定义按键与内置默认按键冲突时：自定义优先，并记录冲突提示供设置页展示。
- **写入时机**：面板拖拽结束（debounce 500ms）、快捷键编辑确认、正常退出 `on_exit`。写入采用 `layout.ron.tmp` + `rename` 原子替换，防止断电半写。
- **Schema 版本与优雅回退**：
  - 文件不存在、`LOCALAPPDATA` 不可读、RON 解析失败、`schema_version > LAYOUT_SCHEMA_VERSION` 或不支持的旧版本：一律捕获 `LayoutError`，记录 warn 日志，使用 `EditorLayoutConfig::default()` 继续启动，绝不 panic；
  - 旧版本若声明了迁移器（如 v0->v1 重命名字段）则先迁移再 `sanitized()`，迁移失败同样回退默认值；
  - 回退后不立即覆盖原损坏文件（保留到首次用户主动修改布局或退出时再原子写入，便于排障）。

---

## 2. Phase 8C — 外部 WAV/OGG 音频资产与混音总线

### 2.1 音频资产缓存与 PCM 标准化

- **格式**：支持外部 `.wav`（PCM 8/16/24/32 整型及 IEEE float 32）与 `.ogg`（Vorbis）资产。
- **解码契约**（`AudioAssetDecoder`）：在非实时加载线程中完成解封装、Vorbis 解码、重采样（线性或 sinc，目标 48,000 Hz）与声道映射（单声道复制为 L/R，多声道下混到立体声），输出：
  - `AudioClipMeta { id: AudioClipId, format, sample_rate: 48000, channels: 2, frame_count }`；
  - 交错 `Vec<f32>` 立体声 PCM，长度恰为 `2 * frame_count`，样本归一化在 `[-1.0, 1.0]` 附近（整型转换除以 `2^(bits-1)`，浮点输入做峰值软限幅或裁剪保护）。
- **缓存结构**：`AudioClipId(u64)` 单调分配不重用（或代际句柄防 ABA）；解码后 PCM 放入驻留 `Arc<[f32]>` 帧表（只读共享给实时回调）。对超大背景音乐可挂载分段 PCM 环形预读缓存（解码线程向 SPSC 无锁环形缓冲预填块，实时回调只 pop 已就绪帧，欠载时静音而非阻塞）。资产缓存索引键为规范化资产路径哈希，卸载前检查活动语音引用计数（>0 返回 `AudioError::ClipInUse`）。

### 2.2 零锁竞争（Zero-Lock-Contention）音频回调策略

- `cpal` 输出回调（目标缓冲周期 256–1024 帧，48kHz 立体声）内 **严禁**：`Mutex`/`RwLock` 加锁、堆分配/释放大块内存、文件/网络 I/O、脚本调用、日志格式化阻塞、解码运算。
- 控制面 -> 音频线程通信：
  - 播放/停止语音命令：定容 **SPSC 无锁环形队列**（如容量 1024 槽的预分配命令槽），UI 侧 `try_push` 失败时合并增益更新或延后到下一帧，不阻塞音频线程；
  - 总线参数（gain、mute、solo）与监听者位姿：使用 **原子快照 / SeqLock（奇偶序列号无锁读写）** 或 `AtomicU32`（按位存 f32）数组，回调每周期读一次一致性快照；
  - 活动语音表：回调线程本地私有固定容量数组（如最大 256 并发语音），每语音仅持有 `Arc<[f32]>`（只递增/递减原子引用计数，注意选用支持原子引用计数且无锁析构延迟到非实时回收队列的封装，或槽位代际索引避免在回调内析构 `Arc`：语音结束时把槽位索引推回“待回收 SPSC 队列”，由非实时回收线程 drop `Arc`）。
- 混音求和后在回调末尾写入 cpal 输出缓冲，并做软限幅（`tanh` 或硬限幅 `[-1, 1]`）防削波。

### 2.3 `AudioBus` 层级与 Mute/Solo/Gain dB 控制

固定总线路由树：

```text
Master
 ├── BGM    (背景音乐)
 ├── SFX    (游戏/场景音效)
 ├── UI     (编辑器与界面提示音)
 └── Voice  (角色语音/对白)
```

- 每条总线参数 `AudioBusParams { gain_db: f32, muted: bool, solo: bool }`：`gain_db` 范围 `[-80.0, 12.0]`，线性增益 `g = 10^(gain_db/20)`（`<= -80 dB` 直接为 `0.0`），参数变化以 5ms 增益斜坡平滑避免爆音（click）。
- **Mute/Solo 有效增益矩阵**（针对子总线 `b`）：
  1. `b.muted == true` -> 该子总线输出为 0（不再向下传声）；
  2. 若任意子总线 `solo == true`：未 `solo` 的子总线有效输出衰减为 0（即便其 `gain_db` 非零）；被 `solo` 且未 `muted` 的子总线正常发声；
  3. 无任何子总线 `solo` 时，未静音子总线按自身 `gain_db` 发声；
  4. 最终样本再乘 `Master` 的 `gain_db` 线性值，且若 `Master.muted` 则最终输出全 0（`Master.solo` 无特殊效果）。
- 编辑器的试听（Audition）默认路由到 `AudioBusKind::Sfx`（可选 UI 音效走 `Ui`），3D 空间化请求携带 `position` 时按距离衰减（如反距离平方或线性 rolloff，最大距离默认 50m）与立体声 pan 计算。

### 2.4 `on_unload` 确定性停止与线程回收契约（插件所有权安全）

音频插件（或宿主内嵌音频模块）私有持有 `cpal::Stream`、SPSC 队列、解码/流式工作线程句柄 `JoinHandle` 与缓存所有权，严格遵守：

1. `AudioMixerApi::on_unload(&mut self)` **第一优先级**：原子置位 `shutting_down` 标志 -> 调用 `stream.pause()` -> `drop(stream)`（确保 cpal 回调线程已退出且不再访问任何代码段/静态表）。若 cpal 后端回调在独立线程执行，必须确认 `drop(stream)` 在 Windows WASAPI 下完成回调同步（cpal 的 `Stream` drop 会停流并 join 内部回调线程）。
2. 向解码/流式工作线程发送退出指令（队列关闭或退出原子标志），对所有私有 `JoinHandle` 执行 `join()` 并处理 panic（记录日志但继续后续清理）；若有自定义混音工作线程，同样在此 `join`。
3. 清空活动语音回收队列与 PCM 缓存（在回调与线程全部退出后安全 drop 所有 `Arc<[f32]>`），关闭共享句柄与文件句柄。
4. `on_unload` 幂等：第二次调用直接返回 `Ok(())`。宿主在 `FreeLibrary`（卸载动态库）前必须断言 `on_unload` 返回 `Ok` 且所有 `JoinHandle` 已完成；绝不跨卸载边界遗留指向插件代码地址的回调指针。

---

## 3. 验收测试矩阵

### 3.1 `verify_phase8b.ps1` 验收矩阵

| 编号 | 测试项 | 操作步骤 | 预期结果 / 断言 |
|---|---|---|---|
| 8B-01 | 静态构建与脚本策略检查 | 构建 release 产物，扫描源码禁止外部动态库依赖与禁用脚本关键字 | 构建退出码 0；`dumpbin /dependents` 无第三方 DLL；零命中禁用关键字 |
| 8B-02 | 点选模式切换 | 依次单击 E1（Replace）、Shift 点 E2（Add）、Ctrl 点 E3（Toggle 未选项）、Ctrl 点 E1（Toggle 次选项）、Ctrl 点 E3（Toggle 主选项）、点空白 | 选择集依次为 `p:E1,s:{}`、`p:E1,s:{E2}`、`p:E3,s:{E1,E2}`、`p:E3,s:{E2}`（从次选中移除 E1）、`p:E2,s:{}`（主选中提升最早次选中 E2）、`len==0`；全程满足 `primary` 不在 `secondary` |
| 8B-03 | 框选规范化与过滤 | 反向拖拽 `(0.8,0.6)->(0.2,0.2)` UV，分别测试左->右包裹、右->左相交、微拖拽 (<4px) | 矩形规范化为 `[0.2,0.2,0.8,0.6]`；包裹模式仅含全包围实体；相交模式含擦边实体；微拖拽走点选不触发框选 |
| 8B-04 | 多实体枢轴旋转 | 选中 3 实体，分别以 `BoundingCenter` 与 `PrimaryEntity` 绕 Y 轴转 90° | 旋转后各实体到对应枢轴距离不变；`PrimaryEntity` 模式下主实体位置保持不变 |
| 8B-05 | 合并 Undo/Redo 批处理 | 多选 5 实体连续拖拽 gizmo 2 秒（模拟 120 帧移动）后执行 1 次 Undo、1 次 Redo | 一次 Undo 全部 5 实体回到拖拽前初值；一次 Redo 全部回到末值；Undo 栈仅新增 1 个 `TransformBatchCommand` |
| 8B-06 | 布局保存与恢复 | 修改三栏宽度/折叠状态、设置 `last_project_path`、绑定 `"Ctrl+Shift+P"` 快捷键，重启编辑器 | `%LOCALAPPDATA%\09-rust-engine\layout.ron` 生成且 RON 字段完整；重启后尺寸、折叠、路径与快捷键完全一致 |
| 8B-07 | 损坏与版本回退 | 向 `layout.ron` 分别写入：半截乱码、`schema_version: 999`、宽度 `-500`/`NaN` 后启动 | 进程不崩溃、退出码 0；前两者回退默认布局并输出 warn；数值越界被钳制到合法区间；`load_or_default` 单测通过 |
| 8B-08 | 上次场景失效容错 | 将 `last_scene_path` 指向已删除文件后启动 | 忽略自动加载并停在空场景/欢迎页，无阻塞弹窗死循环 |

### 3.2 `verify_phase8c.ps1` 验收矩阵

| 编号 | 测试项 | 操作步骤 | 预期结果 / 断言 |
|---|---|---|---|
| 8C-01 | WAV/OGG 解码标准化 | 分别导入 44.1kHz 单声道 16-bit WAV、24-bit 立体声 WAV、OGG Vorbis | 解码退出码 0；`sample_rate==48000`、`channels==2`、PCM 长度 `==2*frame_count`、样本均在 `[-1,1]` 内且时长误差 < 5ms |
| 8C-02 | 非法与截断文件 | 导入改后缀的文本文件、截断一半字节的 `.ogg` | 返回 `AudioError::Decode`，不 panic、不污染缓存句柄表 |
| 8C-03 | 总线层级与 dB 增益 | 对 `Bgm` 设 `gain_db=-6.02`、播 1kHz 正弦测试音，测量 Master 输出 RMS | `AudioBusParams::linear_gain()` 接近 `0.5`；输出幅度较 `0 dB` 衰减约一半（误差 < 3%） |
| 8C-04 | Mute/Solo 矩阵 | 同时在 `BGM`/`SFX`/`Voice` 播放不同测试音：a) 仅 `BGM.solo=true`；b) 再加 `SFX.muted=true, Voice.solo=true`；c) `Master.muted=true` | a) 仅 BGM 可闻（频谱/通道信号验证）；b) BGM 与 SFX 均静音、仅 Voice 可闻；c) 输出缓冲全为 0 |
| 8C-05 | 零锁竞争与实时性能 | 在循环播放 16 路音效时于 UI 线程连续 1000 次 `set_bus_params`/`play` 压测 10 秒 | 音频回调无锁计数器为 0；无 underrun 爆音计数增长（或回调超时 < 2ms/周期）；UI 帧耗时无尖刺 |
| 8C-06 | 引用保护卸载 | 播放某剪辑期间调用 `unload_clip`，停止语音后再次调用 | 播放中返回 `ClipInUse`；停止后 `Ok(())` 且缓存释放 |
| 8C-07 | `on_unload` 确定性回收 | 触发播放与循环 BGM 后调用 `on_unload`，紧接着执行卸载动态库流程（测试构建下卸载插件 DLL） | `on_unload` 返回 `Ok(())`；私有工作线程 `JoinHandle` 全部 join；活动语音数归零；卸载后进程继续运行 5 秒无访问违规/崩溃，重复调用幂等 |
| 8C-08 | 静态发布零外部依赖 | 检查 release 可执行文件导入表 | 仅系统库导入，0 第三方音频编解码 DLL |
