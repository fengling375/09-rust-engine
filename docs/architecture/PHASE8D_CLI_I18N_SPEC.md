# Phase 8D / 8E 工程规范：引擎原生 CLI 与多语言国际化（i18n）

> 适用对象：`09-rust-engine`（`engine_host`、`editor_gpui`、独立薄二进制 `09-engine` / `engine_mcp_bridge`）。  
> 技术基线：Rust 2024、`bevy_ecs` / `bevy_reflect 0.20.1`、`wgpu 31.0.1`（DX12）、`editor_gpui 0.3.0`、静态发布零外部 DLL、`MIT + NO CLAUDE (MITNC-1.0)`。  
> 边界原则：CLI 参数解析器与语言包逻辑只允许位于 `engine_host`、`editor_gpui` 或独立薄二进制 crate；`engine_sdk` 与 `engine_render_sdk` 不新增任何 CLI 解析或语言包 crate 依赖。契约参考文件 `phase8d_cli_i18n_api.rs` 只使用 `std`。

---

# Part 1：Phase 8D —— 引擎原生 CLI 工具链

## 1.1 入口与进程模型

统一命令入口为 `09-engine`（薄二进制包装器），等价转发到 `engine_host cli`：

```text
09-engine [全局参数] <子命令> [子命令参数]
engine_host cli [全局参数] <子命令> [子命令参数]
```

- `09-engine` 只负责定位同目录或开发 target 目录下的 `engine_host.exe` 并透传参数、标准输出/错误与退出码；`mcp serve` 按第 1.6 节转入 `engine_mcp_bridge`。
- 默认 Headless：除 `mcp serve` 常驻服务外，所有命令执行完毕后退出，不打开编辑器窗口，不依赖 GPU 呈现交换链（`capture` 使用离屏渲染目标）。
- 所有文件路径在**进入引擎/执行层边界**时完成规范化与路径沙箱（path-jail）检查；进入同进程内部后不再重复做对抗性防御。

## 1.2 命令树与参数表

全局参数（位置不限，可放在子命令前或后）：

| 参数 | 默认值 | 说明 |
|---|---|---|
| `--json` | 关闭（人类可读文本） | 标准输出仅输出单个 JSON envelope；日志与诊断走标准错误 |
| `--lang <zh-CN\|en-US>` | `zh-CN` | 指定文本帮助、非 `--json` 提示与结构化 `error.message` 的语言 |

退出码统一为：`0` 成功、`2` 用法/参数/校验错误、`3` 引擎或运行时错误、`4` 文件 IO/权限错误。

| 命令 | 必填位置参数 | 选项 | 行为与成功 `data` 示例 | 常见失败码 |
|---|---|---|---|---|
| `project new <name> --template <empty_3d\|starter_demo\|physics_playground> --dir <path>` | `name`（单段安全名称，不含 `/`、`\`，非 `.`/`..`） | `--template` 必填；`--dir` 必填（目标父目录或项目父目录，按落地约定固定为“在 `<dir>/<name>` 创建”） | 从内置模板生成项目清单、目录骨架与初始场景，不覆盖已有非空目录。`data`: `{"project_dir":"...","template":"empty_3d","files_created":12}` | 名称/模板非法或目录非空：`2`；写盘拒绝：`4` |
| `project info <dir>` | `dir` | 无 | 读取项目清单，返回引擎版本兼容性与资源统计。`data`: `{"name":"Demo","engine_version":"0.9.0","scene_count":2,"asset_count":38}` | 缺清单/解析失败：`2`（清单格式非法）或 `4`（不可读）；项目不存在：`2` |
| `scene validate <scene.ron>` | `scene.ron` | 无 | 解析场景 RON、校验实体/组件引用、资源路径与 schema；不写文件。`data`: `{"valid":true,"entities":64,"warnings":[]}` | 语法/schema/引用校验失败：`2`；文件不可读：`4` |
| `scene inspect <scene.ron>` | `scene.ron` | 无 | 只读摘要与层级信息。`data`: `{"entities":64,"roots":3,"components":{"Transform":64,"MeshRenderer":20}}` | 解析失败：`2`；IO：`4` |
| `asset check <assets_dir>` | `assets_dir` | 无 | 扫描资源目录，检查扩展名/导入元数据/哈希与缺失依赖。`data`: `{"checked":128,"ok":126,"errors":[{"path":"...","reason":"..."}]}` | 发现资源错误时 `ok=false` 且退出 `2`（若全部有效则 `0`）；目录不可读：`4` |
| `asset reload <relative_path> --pipe <name>` | `relative_path`（必须是相对路径，禁止盘符/根路径/`..`） | `--pipe` 必填，非空且不含 `..` | 通过指定本机 IPC pipe 通知运行中的 `engine_host` 热重载资源。`data`: `{"reloaded":"textures/a.png","pipe":"...","elapsed_ms":4}` | 路径越界/参数非法：`2`；pipe 不存在或引擎拒绝：`3`；IPC 读写系统错误：`4` |
| `capture <scene.ron> --out <png> --width <W> --height <H>` | `scene.ron` | `--out`、`--width`、`--height` 均必填；W/H 为 `1..=8192` 整数 | Headless DX12 离屏渲染：加载场景 → 创建离屏纹理 → 渲染至少 1 帧并完成 readback → 编码 PNG 原子落盘。`data`: `{"out":"shot.png","width":1280,"height":720,"adapter":"...","non_black_pixels":123456,"sha256":"..."}` | 尺寸/场景校验失败：`2`；无 DX12 适配器/设备创建或渲染失败：`3`；PNG 写盘失败：`4` |
| `mcp serve --project-root <dir> [--pipe <name>]` | `--project-root` 必填 | `--pipe` 可选；缺省由项目哈希派生确定性 pipe 名 | 统一入口启动 Phase 9B `engine_mcp_bridge`，并将 `--project-root` 作为 MCP 文件/资源工具路径沙箱根。`--json` 在就绪时向 stdout 输出一行就绪 envelope 后保持服务，或按 bridge 协议走 JSON-RPC 帧（二者由 `--pipe` 模式区分并在帮助中固定说明） | 根目录非法：`2`；bridge 启动失败：`3`；pipe 绑定权限失败：`4` |
| `doctor` | 无 | 无 | 输出环境体检报告；关键检查失败时 `ok=false` 并返回对应类别退出码（参数 2、运行时/DX12 3、配置目录 IO 4）。 | 见下方检查项 |

`doctor` 固定检查项（`data.checks` 数组每项含 `id`、`ok`、`severity`、`detail`）：
1. `dx12_adapter`：枚举 DX12 适配器、驱动版本与 Feature Level（无可用 DX12 → 退出码 `3`）。
2. `msvc_sdk`：MSVC 工具链与 Windows SDK 版本/库路径可探测（缺失 → `3`，并给出修复提示）。
3. `static_release_zero_dll`：检查发布产物导入表，确认核心系统 DLL 之外无第三方动态库依赖（发现多余依赖 → `3`）。
4. `locale_packs`：内置 `zh-CN`、`en-US` 键 100% 对齐；扫描项目/用户 `locales/*.ron` 的语法与键值类型（外部语言包损坏记录 `warning`，不阻断启动；内置表损坏视为引擎错误 `3`）。

## 1.3 `--json` 结构化输出 Envelope

所有支持 `--json` 的命令在 stdout 只输出一个紧凑 JSON 对象（`mcp serve` 长驻协议除外，见上表）：

```json
{"ok":true,"code":0,"command":"scene.validate","data":{"valid":true,"entities":64},"error":null}
```

失败示例：

```json
{"ok":false,"code":2,"command":"asset.reload","data":null,"error":"路径越界（path-jail）：../secret.ron"}
```

契约约束：
- 字段固定为 `ok: bool`、`code: i32`、`command: string`、`data: object|null`（也可为原始 JSON 值）、`error: string|null`；`ok == (code == 0)`。
- 人类日志、wgpu 诊断与 tracing 输出一律写 stderr，禁止污染 stdout 的 JSON。
- 参数解析失败发生在 `CliCommand` 构造前时，`command` 填可判定的最佳名称（如 `"parse"`）。
- `error` 文本按 `--lang` 本地化；`data` 字段名与枚举值保持英文稳定标识，方便 CI/AI 解析。
- `phase8d_cli_i18n_api.rs` 中 `CliEnvelope::to_json` 提供零依赖序列化，`CliExitCode` 固定上述四个判别值。

## 1.4 路径沙箱（Path-Jail）规则

1. 命令声明了根目录时（`mcp serve --project-root`、项目内 `asset reload` 的项目资产根），相对路径 `canonicalize`（目标尚不存在时 canonicalize 最近已存在祖先再拼接规范化文件名）后必须以根目录 canonical path 为前缀。
2. 拒绝 Windows 盘符前缀、UNC 前缀、根路径 `\`、以及任何 `..` 组件；拒绝通过符号链接/reparse point 跳出根目录。
3. 显式接收外部工程目录的命令（`project info <dir>`、`capture` 输入/输出路径）只在指定项目根或调用者显式授予的根内执行写操作；`capture` 输出默认限定在当前工程 `captures/` 或显式 `--out` 父目录已存在且非系统保护目录。
4. pipe 名仅允许 `[A-Za-z0-9_.-]`，禁止路径分隔符与 `..`。

## 1.5 执行层职责划分

- `engine_host::cli`：实现 `CliExecutorApi`，接收已解析的 `CliInvocation`，按“受理参数与路径沙箱校验 → 执行无头任务/发送 IPC → 落盘与 envelope 结算”三阶段执行。
- 各命令处理函数返回 `(CliExitCode, data_json, error_message)`；`main` 只负责把结果渲染成文本或 `CliEnvelope::to_json()` 并以 `std::process::exit(code)` 退出。
- 错误归类顺序：先解析参数（`2`），再打开/写入文件（IO 错误 `4`），再进入渲染设备、ECS 场景运行或 IPC 对端业务处理（引擎错误 `3`）。文件内容 RON 格式错误属于参数/输入校验错误（`2`），权限不足或磁盘读写失败属于 `4`。

## 1.6 Phase 9B MCP 联动

`09-engine mcp serve --project-root <dir> [--pipe <name>]` 是 Phase 9B `engine_mcp_bridge` 的唯一推荐启动方式：
- 固定传递 `--project-root` 作为 bridge 的根目录沙箱，MCP 工具内部的场景/资源相对路径不得越界。
- 若指定 `--pipe`，bridge 与编辑器/`engine_host` 控制通道使用同一 pipe 命名空间约定，但连接名加后缀隔离（例如 `<pipe>.mcp` 与 `<pipe>.ctl`），避免与 `asset reload --pipe` 抢占同一端点。
- bridge 不可执行文件缺失返回退出码 `3`，并输出明确构建命令提示。

## 1.7 `scripts/verify_phase8d_cli.ps1` 验收矩阵

验收脚本在临时目录 `%TEMP%\phase8d_cli_verify_<pid>` 下运行，结束后仅清理该自建临时目录；每行记录 `Name | Command | ExpectedExit | JsonAssert | ActualExit | Pass`。

| ID | 测试命令（前缀 `09-engine`，默认加 `--json`） | 预期退出码 | JSON / 副作用断言 |
|---|---|---|---|
| CLI-01 | `doctor` | `0` 或环境真实码 | stdout 可被 `ConvertFrom-Json` 解析；含 4 个固定 `checks`；`code` 等于进程退出码 |
| CLI-02 | `project new Demo --template empty_3d --dir <tmp>` | `0` | `<tmp>\Demo` 清单存在；`data.files_created > 0` |
| CLI-03 | `project new Demo --template bad --dir <tmp>` | `2` | `ok=false`、`code=2`、`error` 非空；stdout 单行 JSON |
| CLI-04 | `project info <tmp>\Demo` | `0` | `data.name == "Demo"` |
| CLI-05 | `project info <不存在目录>` | `2`（或不可读场景 `4`） | 脚本分别准备“不存在/格式坏”（断言 `2`）与“ACL 拒绝”（断言 `4`）用例 |
| CLI-06 | `scene validate <有效.ron>` / `<语法坏.ron>` | `0` / `2` | 有效时 `data.valid=true`；损坏时 `ok=false` 且无 panic 文本 |
| CLI-07 | `scene inspect <有效.ron>` | `0` | `data.entities >= 1` |
| CLI-08 | `asset check <assets>`（全好 / 放坏引用各一次） | `0` / `2` | 坏引用用例 `data.errors.Count >= 1` |
| CLI-09 | `asset reload ../escape.ron --pipe test` | `2` | `error` 含 path-jail 提示，未触碰根外文件 |
| CLI-10 | `asset reload textures/a.png --pipe <不存在 pipe>` | `3` | 对端不可达归引擎/运行时错误；另造 ACL pipe 权限拒绝用例断言 `4` |
| CLI-11 | `capture <场景> --out shot.png --width 640 --height 360`（在无窗口会话运行） | `0`（无 DX12 机器记录环境跳过） | PNG 文件头有效、尺寸 640×360、`non_black_pixels > 0`；脚本校验非纯黑证据 |
| CLI-12 | `mcp serve --project-root <不存在>` | `2` | 启动前完成根校验，不残留子进程 |
| CLI-13 | `mcp serve --project-root <tmp>\Demo --pipe <name>` | 常驻后受控终止 | 就绪事件/`--pipe` 可连接；bridge 子进程树在脚本结束时全部回收 |
| CLI-14 | 任意失败命令不加 `--json` | 与加 `--json` 相同 | 文本模式退出码与 `--json` 完全一致；`--lang en-US` 时错误文案切换为英文 |

脚本末尾要求：`$failed.Count -eq 0` 才 `exit 0`，否则 `exit 1`；禁止用环境跳过掩盖参数/JSON 契约失败（仅 CLI-11 的物理 GPU 缺失允许显式标注 `SKIPPED_NO_DX12`）。

---

# Part 2：Phase 8E —— 编辑器与引擎多语言国际化（i18n）

## 2.1 语言包分层架构

1. **内置静态表（编译期嵌入，零运行时 IO 依赖）**
   - `zh-CN`：默认语言，完整覆盖全部 `MsgKey`。
   - `en-US`：内置第二语言，完整覆盖全部 `MsgKey`。
   - 两张表以纯 Rust 静态键值对构造进 `I18nBundle`（见参考契约 `I18nCatalog::with_builtin_locales()`），启动无需读取磁盘。
2. **外部叠加语言包（可选覆盖）**
   - 搜索顺序（后者不覆盖前者已加载的内置安全底表，只叠加同 locale 的外部包）：
     1. `<exe_dir>/locales/<lang>.ron`（随安装/发布分发的语言包）
     2. `<project_root>/locales/<lang>.ron`（项目自定义术语覆盖）
     3. `%LOCALAPPDATA%\09-rust-engine\locales\<lang>.ron`（用户级覆盖）
   - 例如 `locales/ja-JP.ron`：
     ```ron
     (
         locale: "ja-JP",
         entries: {
             "menu.file": "ファイル",
             "project_hub.new": "新規プロジェクト",
         },
     )
     ```
   - `<lang>` 标签仅允许 `[A-Za-z]{2,8}(-[A-Za-z0-9]{2,8})*`；拒绝路径分隔符与 `..`，防路径穿越。
   - 外部包使用 RON 反序列化为 `(locale: String, entries: BTreeMap<String, String>)`：未知键忽略并记录 warning（前向兼容）；空字符串或纯空白值视为无效覆盖并跳过；语法错误则整包拒载、保留上一份有效表并发出 `ErrorLocalePack` 非阻断提示。

## 2.2 Fallback 链（永不 panic、永不留白）

严格查找顺序：

```text
active_locale（外部 Custom 查 overlay，内置查对应静态表）
  -> zh-CN（内置简中表）
  -> en-US（内置英文表）
  -> MsgKey::as_id()（例如 "menu.file"）
```

- 任一阶段取得 `None` 或 `value.trim().is_empty()` 都视为未命中，继续向下回退。
- 最后兜底返回静态 ID，保证返回值永不为空字符串，UI 不会因缺翻译而崩溃或出现不可点击空白控件。
- `Custom("ja-JP")` 即使语言包文件缺失或损坏，也能无感回退到 `zh-CN`，不阻断编辑器与 `engine_host` 启动。

## 2.3 参数化插值

模板占位符语法为 `{name}`、`{count}`、`{ms}` 等 `{key}` 形式：
- `format_template(template, args)` 只替换 `args` 中存在的非空键；重复键取最后一次传入值。
- **缺失参数保留原占位符**：例如模板 `"加载 {count} 个资源（{dir}）"` 只传 `count=5` 时输出 `"加载 5 个资源（{dir}）"`，便于排查漏传并避免误导性空白。
- 未闭合 `{` 原样保留；空占位符 `{}` 原样保留；替换值本身若含 `{x}` 不做二次展开（防止值注入模板语法）。
- 参数值在进入模板前以字符串传入；渲染层不需要对参数值做转义（GPUI 文本组件按纯文本绘制）。

## 2.4 `editor_gpui` 运行时热切换与持久化

### 切换链路

```text
顶部菜单「语言 / Language」
  -> 选择 zh-CN / en-US / 已发现的外部语言（如 ja-JP）
  -> EditorRequest::SetLocale(LocaleId)（在 editor_gpui 内部 UI 状态循环中消费）
  -> I18nProviderApi::set_locale(locale)（仅替换 active locale 值/原子 Arc 指针）
  -> 持久化保存偏好（异步或失败仅提示，不回滚本次切换）
  -> cx.refresh_windows() / 标记所有文本视图 dirty，立即重绘
```

- 菜单标题固定使用双语自描述项 `"语言 / Language"`（在 `MenuLanguage` 键中两种内置表都保持该自描述文本），保证用户切到不认识的界面语言后仍能找到入口。
- **不重启 `engine_host`**：语言切换只发生在编辑器表现层与本地消息格式化层；不销毁 `EditorSession`、不重启 host 进程、不重建 `wgpu::Device` / `Queue` / swapchain、不释放或重传 VRAM 中的网格与纹理资源。
- 场景实体名、资源路径、用户输入文本属于**数据**，不随语言切换翻译；只有 `MsgKey` 对应的 UI 标签、按钮、菜单、工具提示和框架错误文案重译。
- 若未来需要将框架错误文案透传到运行中的 `engine_host` 日志流，`SetLocale` 可携带 locale tag 通知 host 的本地化日志 formatter；host 侧也只改查表指针，不重建 ECS World 或渲染上下文。

### 与持久化及 CLI 对齐

- 持久化路径：`%LOCALAPPDATA%\09-rust-engine\editor_prefs.ron`（环境变量缺失时回退到用户目录下 `.09-rust-engine/editor_prefs.ron` 或仅内存偏好并提示）。
- 写入采用临时文件 `editor_prefs.ron.tmp` + flush + rename 原子替换；实现 `LocalePreferenceStoreApi`。
- 偏好文件示例（保持向后兼容字段，未知字段忽略）：
  ```ron
  (locale: "zh-CN",)
  ```
- 启动读取优先级：命令行显式 `--lang zh-CN|en-US` > `editor_prefs.ron` 中合法 `locale` > 默认 `zh-CN`。
- `EditorRequest` 增加变体 `SetLocale(LocaleId)`（或在 `editor_gpui` 自有请求枚举中同名定义，契约类型与 `phase8d_cli_i18n_api.rs` 对齐）：
  - `SetLocale(LocaleId)`：只接受合法非空 tag；`Custom` 语言包不存在时仍可设置，靠 fallback 链保证文案可读。
- CLI 侧 `09-engine ... --lang zh-CN|en-US` 与编辑器共用 `MsgKey::CliHelp*` 和 `Error*` 键；`--lang` 仅影响当次 CLI 进程输出，**不覆盖** GUI 的 `editor_prefs.ron`，避免 CI 调用改变用户编辑器偏好。

## 2.5 CJK 字体与渲染约束

- `editor_gpui` 字体回退链必须包含中文无衬线字体（Windows 优先 `Microsoft YaHei UI` / `Microsoft YaHei`，其次系统字体回退），拉丁字体缺 CJK 字形时由回退链补齐，禁止出现 tofu（`□`）或乱码。
- 语言切换重绘时复用既有字体 atlas 与 `wgpu` 纹理分配器；新字形光栅化只追加 atlas 页，不做设备级重建。
- 外部 `.ron` 与内置源码统一 UTF-8（无 BOM 或兼容剥离 BOM）；读取时拒绝非 UTF-8 字节并走 fallback。

## 2.6 `scripts/verify_phase8e_i18n.ps1` 验收矩阵

| ID | 验证项 | 方法 | 通过标准 |
|---|---|---|---|
| I18N-01 | `zh-CN` / `en-US` 100% 键覆盖 | 运行契约单测 `builtin_zh_cn_and_en_us_have_100_percent_key_coverage`，并用反射/测试导出全部 `MsgKey::ALL` 与两张静态表键集合比对 | 两个集合差集均为空；所有值 `Trim()` 后非空 |
| I18N-02 | Fallback 完整链 | 单测构造缺键、空串、`Custom("ja-JP")` 缺包三种目录 | 严格按 `active -> zh-CN -> en-US -> MsgKey::as_id()` 命中；任一调用非空、不 panic |
| I18N-03 | 插值安全性 | 调 `format_template`：全参数、缺 `count`、空键、未闭合 `{`、参数值含 `{name}` | 已知键替换、缺失键原样保留、不二次展开、不 panic |
| I18N-04 | 外部 RON overlay 与沙箱 | 临时目录写入合法 `ja-JP.ron`（覆盖 `menu.file` 为 `ファイル`）与故意语法损坏的 `ko-KR.ron`，外加 `../evil.ron` 路径请求 | 合法日文键命中、其余键回退中文；损坏包拒载且旧表仍可用；路径穿越被拒绝且根外无读写 |
| I18N-05 | 热切换不重启 host、不丢 VRAM | 启动编辑器+host，记录 host PID、`wgpu::Device` 实例标识与场景纹理句柄/计数；连续切换 `zh-CN -> en-US -> zh-CN -> ja-JP` 各 10 次 | host PID 不变、Device 标识不变、纹理计数不减少、进程 RSS 不呈单调无界增长、UI 文本当帧或下一帧更新 |
| I18N-06 | 持久化与优先级 | 通过菜单切到 `en-US` 关闭重开编辑器；再以 `--lang zh-CN` 启动一次 CLI | 重开 GUI 为 `en-US`（读 `editor_prefs.ron`）；CLI `--lang zh-CN` 输出中文且不改写 `editor_prefs.ron` |
| I18N-07 | CLI 与 `EditorRequest::SetLocale` 对齐 | 发送 `SetLocale(EnUs)` 请求并执行 `--lang en-US` 的 CLI 错误用例 | 编辑器菜单变英文；CLI `error` 为英文、`code=2`，两者引用同一 `MsgKey` 源 |
| I18N-08 | 零乱码 CJK 字体验证 | 截取 `zh-CN` 与 `ja-JP`（`ファイル`）菜单栏截图，检查渲染日志中的 glyph missing / tofu 计数，并与英文基线图对比非空像素区域 | 截图人工/像素复核无 `□` 连排与乱码；glyph missing 计数为 0；字体 atlas 无设备重建日志 |

PowerShell 脚本执行纪律：使用 `pwsh` 运行；通过 `$LASTEXITCODE` 断言退出码而非只看文本；临时语言包只写到测试自建目录；所有断言通过输出汇总并 `exit 0`，任一失败 `exit 1`。

---

## 附：纯 `std` 契约文件与实现落地对应

`phase8d_cli_i18n_api.rs` 已给出以下可直接复制进 workspace 的契约：
- CLI：`CliExitCode`、`OutputFormat`、`ProjectTemplate`、`CliCommand`、`CliGlobalFlags`、`CliInvocation`、`CliEnvelope`、`CliParseError`、`CliExecutorApi`、`parse_cli_args`。
- i18n：`LocaleId`、`MsgKey`（`MsgKey::ALL` 与 `as_id()`）、`I18nBundle`、`I18nCatalog`、`I18nProviderApi`、`LocalePreferenceStoreApi`、`format_template`。
- 契约自测：`rustc --edition 2024 --test -D warnings phase8d_cli_i18n_api.rs` 编译，生成的测试可执行文件运行全部契约单测后删除二进制，不往仓库遗留构建产物。
