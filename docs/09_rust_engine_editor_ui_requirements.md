# 09-rust-engine 编辑器 UI 与项目工作流需求文档

## 1. 文档目标与设计定位

本需求文档仅定义 **09-rust-engine** 桌面端 3D 引擎编辑器的界面结构、交互流程与功能需求，供 UI/UX 原型设计与界面搭建（Stitch / Antigravity）直接使用。

* **风格定位**：以 **Unreal Engine 5** 深色专业工业风为主基调，结合 **Godot 4** 轻量化工程管理体验与 **Unity 6** 直观的组件检视交互。
* **视觉层级**：深灰多层级背景区分画布、停靠面板与卡片容器；高饱和度主强调色仅用于选中态、主操作按钮与运行状态提示；数值与坐标统一采用等宽字体并配以 X（红）/ Y（绿）/ Z（蓝）轴色标。
* **适配范围**：Windows 桌面端，主设计基准为 `1920x1080`，向下兼容 `1280x720`，各停靠面板支持拖拽调节尺寸与折叠。
* **明确红线**：界面、模板与组件体系中**不包含任何 Lua 脚本相关入口或概念**。

## 2. 核心页面与用户流程

软件启动后不再直接进入内置测试场景，而是遵循完整的桌面端工程生命周期：

1. **Project Hub（项目启动中心）**：安装完成后首次启动及日常打开引擎的默认入口，负责管理最近项目、打开已有项目与发起新建项目。
2. **New Project（新建项目向导）**：选择项目模板、设置项目名称与本地保存路径，默认选中 **Empty 3D（空项目）**。
3. **Level Editor（3D 关卡编辑器主界面）**：打开或创建项目后进入的核心工作台，支持从零搭建场景、编辑实体组件、管理资产与实时运行预览。
4. **Package Game（导出游戏弹窗）**：从编辑器内一键配置并导出独立可运行的桌面游戏包。

## 3. Project Hub 与新建/打开项目需求

### 3.1 启动器整体结构

* **顶部栏**：引擎名称与图标、当前版本号、主标签切换（`Recent Projects` / `New Project`）、右侧设置入口。
* **核心操作入口**：无论列表是否为空，顶部或首屏均提供明显的 `Create New Project` 主按钮与 `Open Existing Project` 次按钮。

### 3.2 最近项目视图（Recent Projects）

* **检索与排序**：提供项目名称搜索框与排序下拉菜单（最近打开 / 名称排序）。
* **项目卡片/列表项**：每条记录展示项目预览缩略图（无截图时显示默认占位图）、项目名称、本地路径、引擎版本、最后修改时间。
* **单项操作**：双击直接打开；右侧或悬停提供 `Open`、`Reveal in Explorer`、`Remove from List` 操作按钮。
* **首次安装空状态**：当无历史项目时，居中展示引导插画/图标、简短说明文字，以及 `Create New Project` 和 `Open Existing Project` 两个行动按钮。

### 3.3 新建项目视图（New Project）

* **左侧/上方模板选择区**：卡片网格展示内置模板，每张卡片含示意图、模板名与一句话说明：
  * **Empty 3D（默认选中）**：空白 3D 世界，仅包含天空盒、无限参考网格与编辑器视角相机，**不包含任何默认测试方块或演示物体**。
  * **Starter Demo（可选）**：包含基础方向光、示例几何体与 glTF 模型的演示项目。
  * **Physics Playground（可选）**：包含地面碰撞体与刚体示例的物理测试项目。
* **右侧/底部项目配置区**：
  * `Project Name` 文本输入框（实时校验非法字符与重名提示）。
  * `Location` 路径输入框 + `Browse...` 文件夹选择按钮。
  * 最终生成路径预览（如 `D:\Projects\MyGame\project.ron`）。
  * 底部操作按钮：`Create Project`（主按钮）、`Cancel`（次按钮）。

### 3.4 打开已有项目（Open Existing Project）

* 触发系统文件/目录选择器，定位包含 `project.ron` 项目清单文件的目录。
* 校验通过后加入最近项目列表并进入 Level Editor；清单缺失或损坏时弹出明确错误提示条。

## 4. Level Editor 主界面布局与模块需求

主界面采用标准 5 区停靠布局（顶部栏 + 左侧创建栏 + 中央 3D 视口 + 右侧大纲/检视器 + 底部资产/日志抽屉），以及最底部状态栏。

### 4.1 顶部菜单栏（Top Menu Bar）

| 菜单项 | 核心子项需求 |
| :--- | :--- |
| **File** | New Empty Level、Open Level、Save (`Ctrl+S`)、Save As、Switch Project（返回 Project Hub）、Exit |
| **Edit** | Undo (`Ctrl+Z`)、Redo (`Ctrl+Y`)、Cut、Copy、Paste、Duplicate (`Ctrl+D`)、Delete、Project Settings |
| **Create** | Empty Node、Cube、Sphere、Plane、Cylinder、Capsule、Directional Light、Point Light、Spot Light、Camera |
| **Window** | 勾选控制 Place Actors / World Outliner / Details / Content Browser / Output Log 显隐、Reset Layout |
| **Build** | Package Game（打开导出游戏弹窗） |
| **Help** | Keyboard Shortcuts、About |

菜单栏最右侧常驻显示：`当前项目名 / 当前关卡名`，存在未保存修改时在关卡名旁显示 `*` 脏状态标记。

### 4.2 主工具栏（Main Toolbar）

* **左侧快捷组**：保存图标按钮、Undo / Redo 按钮、快速添加实体下拉按钮（`+ Add`）。
* **中央运行控制组**：**Play**（运行当前关卡）、**Pause**（暂停）、**Stop**（停止并还原编辑态）、**Step**（单帧步进）。进入运行态时，工具栏或视口边缘给出高亮视觉反馈以区分编辑态。
* **右侧状态组**：`Package` 快捷按钮、热重载状态指示灯、简要性能状态入口。

### 4.3 左侧面板：Place Actors（实体放置面板）

* 支持折叠/展开，避免窄屏占用过多视口面积。
* 顶部配备搜索过滤框与分类标签（`Basic`、`Shapes`、`Lights`、`Camera`、`Volumes`）。
* 列表项含图标与名称，支持**点击直接生成在视口原点/焦点处**或**拖拽放入 3D 视口**：
  * 基础与几何体：Empty Node、Cube、Sphere、Plane、Cylinder、Capsule。
  * 光源与相机：Directional Light、Point Light、Spot Light、Camera。

### 4.4 中央区域：3D Viewport（实时渲染视口）

* **左上角浮层工具栏**：
  * 视角切换下拉：`Perspective`、`Top`、`Bottom`、`Front`、`Left`、`Right`。
  * 着色模式下拉：`Lit`（光照）、`Wireframe`（线框）、`Unlit`（无光照）。
* **右上角浮层工具栏**：
  * 变换工具切换组：Select (`Q`)、Translate (`W`)、Rotate (`E`)、Scale (`R`)。
  * 坐标系切换：`World` / `Local`。
  * 吸附控制组：位置网格吸附开关 + 步进值下拉、旋转角度吸附开关 + 角度下拉、缩放吸附开关。
  * 相机控制：相机漫游速度滑块、`Focus Selected (F)` 聚焦按钮。
* **视口角标浮层**：
  * 右上/右下角显示 3D 方向坐标轴指示器（Axis Gizmo）。
  * 左下角显示轻量实时性能浮标（FPS、帧耗时 ms）。
* **空场景表现**：新建 Empty 3D 项目时，视口仅呈现天空、无限参考地网与相机视角，保持干净无干扰。

### 4.5 右侧上部：World Outliner（场景大纲）

* **顶部工具条**：实体名称搜索框、`+` 快捷新增实体按钮、过滤/展开全部按钮。
* **层级树列表**：
  * 支持父子嵌套展开/折叠，以及拖拽重排父子层级（Reparent）。
  * 支持单选与 `Ctrl` / `Shift` 多选。
  * 行内快捷操作：双击或 `F2` 原地重命名、右侧眼睛图标切换显示/隐藏、锁图标切换防误选锁定。
  * 右键上下文菜单：Rename、Duplicate、Delete、Create Empty Child、Focus in Viewport。
* **空状态**：空场景时显示“当前关卡暂无实体，可从左侧 Place Actors 或右键添加”。

### 4.6 右侧下部：Details / Inspector（属性检视器）

* **头部信息区**：实体启用开关复选框、实体名称可编辑输入框、实体类型/标签徽章。
* **可折叠组件卡片列表**：
  * **Transform**：Position / Rotation / Scale 三行三列（X/Y/Z 轴色标），必须支持**点击后直接键盘输入精确数值**、鼠标按住标签左右拖拽微调，以及单行重置为默认值按钮。
  * **Mesh / Material**：网格资产选择槽、基础颜色选择器（Color Picker）、Metallic / Roughness 滑块。
  * **Light**：光源类型、颜色选择器、强度（Intensity）、阴影开关与范围参数。
  * **Physics（RigidBody / Collider）**：刚体类型（Dynamic / Static / Kinematic）、质量、碰撞体形状（Box / Sphere / Capsule）、Sensor 触发器开关、碰撞层设置。
  * **Animator / Audio**：当前动画状态机与片段选择、音频资产槽与音量/循环开关。
* **底部组件管理**：醒目的 **`+ Add Component`** 按钮，点击弹出带搜索框的组件选择菜单；每个非 Transform 组件卡片右上角提供 `...` 菜单支持 `Reset` 与 `Remove Component`。
* **空态与多选态**：未选中实体时显示提示语；多选实体时显示共有属性或提示“已选中 N 个实体”。

### 4.7 底部抽屉：Content Browser & Output Log

采用多标签页抽屉结构，支持折叠至仅剩底部标签条以最大化视口。

* **Content Browser 标签页**：
  * **顶部工具条**：`+ Add`（新建文件夹/空场景/材质）、`Import`（导入外部 `.glb/.gltf/.png/.wav` 等资产到当前项目 `assets/`）、`Save All`、面包屑路径栏、类型过滤下拉（All / Scenes / Models / Textures / Audio / Materials）、资产搜索框、缩略图大小滑块。
  * **左侧目录树**：展示项目根目录结构（`assets/`、`scenes/` 等），支持右键新建文件夹、重命名、删除、在资源管理器中打开。
  * **右侧资产网格**：卡片式展示文件图标/缩略图、文件名与类型色条；支持双击场景文件打开关卡、拖拽模型/材质到 3D 视口或 Inspector 槽位。
* **Output Log 标签页**：
  * 级别筛选复选框（Info / Warning / Error）、关键字搜索框、`Clear` 按钮、`Auto-scroll` 开关、等宽字体时间戳日志列表。

### 4.8 底部状态栏（Status Bar）

* 左侧：当前项目路径简写、当前操作提示或保存状态反馈（如 `Saved` / `Unsaved changes`）。
* 右侧：当前选中实体数、场景总实体数、渲染引擎连接状态指示。

## 5. Package Game（导出游戏弹窗）需求

点击 `Build -> Package Game` 或工具栏 `Package` 按钮时弹出模态窗口：

* **配置项**：输出目录选择（含 `Browse...`）、目标可执行文件名、入口启动场景下拉选择、构建配置（默认 Release）。
* **执行与反馈**：点击 `Build` 后切换为进度条与阶段日志展示；完成后展示成功状态与 `Open Output Folder` 按钮，失败时展示可复制的错误详情。

## 6. 核心快捷键与异常交互状态

### 6.1 必备快捷键

| 快捷键 | 功能 |
| :--- | :--- |
| `Q` / `W` / `E` / `R` | 视口切换 Select / Translate / Rotate / Scale 工具 |
| `F` | 视口相机聚焦到当前选中实体 |
| `F2` | 重命名 Outliner 或 Content Browser 中的选中项 |
| `Delete` | 删除当前选中实体或资产（带二次确认保护） |
| `Ctrl+S` | 保存当前关卡 |
| `Ctrl+Z` / `Ctrl+Y` | 撤销 / 重做 |
| `Ctrl+D` | 复制当前选中实体 |
| `Ctrl+N` | 新建空白关卡 |

### 6.2 关键边界状态与反馈

* **未保存离开保护**：执行 `Switch Project`、`Open Level`、`New Empty Level` 或关闭窗口时，若存在未保存修改，弹出三选一确认框（`Save` / `Don't Save` / `Cancel`）。
* **资产导入校验**：导入不支持的文件格式或重名文件时，弹出 Toast 提示或覆盖确认框。
* **渲染后端状态异常**：当独立渲染进程断开或热重载进行中时，在视口遮罩层或状态栏给出非侵入式状态提示，不阻断菜单操作。