# `09-rust-engine` 架构规格、UE 风格插件蓝图与 Rust API 契约索引（Phase 8 – Phase 10+）

> 本目录沉淀 Phase 8A ~ Phase 10+ 的冻结工程规格、UE 风格模块化插件架构、全景引擎功能规划，以及纯 Rust 2024 API 契约（零外部依赖、独立 `rustc --edition 2024 --test -D warnings` 0 告警通过）。  
> **设计目的**：重要底座优先推进，非核心或品类相关功能以 UE 风格插件形态规划并冻结契约，让后续会话或低成本派单模型（`dsh` via `agent-cast`）无需重复探索即可逐项落地。

---

## 文档与契约总览

| 阶段 | 规格文档 | 纯 Rust 2024 API 契约（独立可编译） | 核心不变量 |
| :--- | :--- | :--- | :--- |
| **Phase 8A（下一站 · P0）** | [PHASE8A_ASSET_WATCHER_HOTRELOAD.md](PHASE8A_ASSET_WATCHER_HOTRELOAD.md) | [contracts/phase8a_asset_watcher_api.rs](contracts/phase8a_asset_watcher_api.rs) | OS 监听仅放 `engine_host`（不污染 `engine_sdk` SVH）；`GpuResourcePool::creation_count == 1`；`[STATUS]` 仅尾追加 |
| **Phase 8B（近期候选）** | [PHASE8BC_EDITOR_AUDIO_SPEC.md](PHASE8BC_EDITOR_AUDIO_SPEC.md) | [contracts/phase8bc_editor_audio_api.rs](contracts/phase8bc_editor_audio_api.rs) | `SelectionSet` 主次选中不变量；多实体合并 Undo 批；`layout.ron` 原子写与损坏优雅回退 |
| **Phase 8C（近期候选）** | [PHASE8BC_EDITOR_AUDIO_SPEC.md](PHASE8BC_EDITOR_AUDIO_SPEC.md) | [contracts/phase8bc_editor_audio_api.rs](contracts/phase8bc_editor_audio_api.rs) | 48 kHz 立体声零锁竞争音频回调；Master→BGM/SFX/UI/Voice Mute-Solo 矩阵；`on_unload` 确定性 `join` 防崩溃 |
| **Phase 8D（主线 P0 · CLI）** | [PHASE8D_CLI_I18N_SPEC.md](PHASE8D_CLI_I18N_SPEC.md) | [contracts/phase8d_cli_i18n_api.rs](contracts/phase8d_cli_i18n_api.rs) | 无头自动化 CLI（`project`/`scene`/`asset`/`capture`/`mcp serve`/`doctor`）、`--json` 统一信封与确定性退出码（0/2/3/4） |
| **Phase 8E（主线 P0 · 多语言）** | [PHASE8D_CLI_I18N_SPEC.md](PHASE8D_CLI_I18N_SPEC.md) | [contracts/phase8d_cli_i18n_api.rs](contracts/phase8d_cli_i18n_api.rs) | 内置 `zh-CN`/`en-US` 100% 键覆盖 + 外部 `.ron` 语言包扩展 + 无重启热切换与安全插值回退链 |
| **Phase 9A（前瞻调研）** | [PHASE9_CROSSPLATFORM_MCP_SPEC.md](PHASE9_CROSSPLATFORM_MCP_SPEC.md) | [contracts/phase9_platform_mcp_api.rs](contracts/phase9_platform_mcp_api.rs) | 严禁 CPU 回读（`RenderImage`）；Windows DXGI / macOS `IOSurface` / Linux `DMA-BUF` 零拷贝句柄与 GPU 时间线同步 |
| **Phase 9B / 9B+（已完成 · MCP + DX12 截图）** | [PHASE9_CROSSPLATFORM_MCP_SPEC.md](PHASE9_CROSSPLATFORM_MCP_SPEC.md) | [contracts/phase9_platform_mcp_api.rs](contracts/phase9_platform_mcp_api.rs) | 10 个标准 MCP 工具（含 `viewport_capture` 按需 DX12 PNG 截图与 `engine_list_plugins`）；路径 jail + 有限浮点边界 |
| **Phase 9C（已完成 · UE 风格插件系统）** | [PLUGIN_ARCHITECTURE_UE_STYLE.md](PLUGIN_ARCHITECTURE_UE_STYLE.md) | [`crates/engine_host/src/plugin_registry.rs`](../../crates/engine_host/src/plugin_registry.rs) | `*.plugin.ron` 清单、`PluginCategory`/`LoadingPhase`、Kahn 拓扑排序与依赖启停保护、双态 `cdylib`+`rlib` 零 DLL |
| **Phase 10+（全景总路线图 & Sprint B 契约）** | [MASTER_ENGINE_ROADMAP.md](MASTER_ENGINE_ROADMAP.md) | [contracts/phase10_pak_asset_character_api.rs](contracts/phase10_pak_asset_character_api.rs) | `.pak` VFS 与资产烘焙、泛型代际 `AssetHandle<T>`、运动学角色控制器/碰撞事件、增强型输入上下文栈与 10 大领域 30+ 插件规划 |
| **Phase 11 / `v0.8.0`（`dsh` 自主交接指南 & Sprint D/E 冻结契约）** | [DSH_HANDOFF_GUIDE.md](DSH_HANDOFF_GUIDE.md) | [contracts/phase11_render_audio_ui_api.rs](contracts/phase11_render_audio_ui_api.rs) | 10 大 UE 插件基线、6 条架构红线、第 11+ 插件 7 步清单、5 份即拷即用 `dsh` 任务单；Render/Audio/Editor UI P1 冻结契约（7/7 单测 0 告警，全目录共 30/30 契约单测） |

---

## 独立契约编译与单测校验

每个 `.rs` 契约文件仅依赖 `std`，可直接用本机 `rustc` 校验语法、类型与契约测试：

```powershell
$env:CARGO_HOME  = "D:\Projects\.rust\cargo"
$env:RUSTUP_HOME = "D:\Projects\.rust\rustup"
$env:PATH        = "D:\Projects\.rust\cargo\bin;$env:PATH"

foreach ($f in Get-ChildItem "docs\architecture\contracts\*.rs") {
    $out = Join-Path $env:TEMP ($f.BaseName + "_test.exe")
    rustc --edition 2024 --test -D warnings $f.FullName -o $out
    & $out
    Remove-Item -Force $out
}
```

> 通用架构红线继续以 [`docs/ai-context/00_AI_INDEX.md`](../ai-context/00_AI_INDEX.md) 为准（严格零 Lua、双进程零拷贝、ADR-005 静态单体 0 外部 DLL）。
