# Rust 游戏引擎内核 + GPUI 编辑器技术调研总结

> 调研与实测时间：2026-12-23｜测试环境：Windows (`x86_64-pc-windows-msvc`) / `rustc 1.98.0`

## 一、核心选型结论（低维护 + 改造已有轮子 + 纯 Rust 热重载）

1. **引擎内核轮子**：锁定稳定大版本的 **`Bevy`（`0.20.x`）**
   - 直接复用 ECS、反射（`bevy_reflect`）、渲染、资产热监听（`file_watcher`）和内置远程协议（`bevy_remote` / BRP）。
   - 需要定制的部分通过 `Plugin` 局部替换或扩展，避免从零维护底层设施。
2. **编辑器 UI 与窗口形态**：**官方 `gpui 0.3` + `gpui-kit 1.1`（`gpui-component`）+ Bevy 双窗工作台（BRP 联动）**
   - **进程 A（编辑器）**：纯官方 crates.io 包，零 fork、零源码魔改，负责 Dock 工作台、Scene Outliner、反射 Inspector、虚拟大表/控制台等高密度面板。
   - **进程 B（引擎视口）**：原生 Bevy 独立窗口，100% 无损支持 3D 漫游锁鼠标与 Gizmo；通过 Bevy 内置 **BRP（JSON-RPC）** 实时通信。
   - **核心优势**：零 Windows DX11 ↔ `wgpu` 纹理互操作维护成本；引擎崩溃/重启不丢编辑器状态；待未来 Zed 官方合入 `ExternalCompositor` 后可平滑演进为单窗内嵌。
   - **备选对比**：
     - `wgpui 0.4`（单窗内嵌 `WgpuSurface`）：社区独立分支，配套组件滞后（0.8.1）且与官方 GPUI 不兼容；强行接入 Bevy 渲染器还需改造底层 `wgpu::Device` 共享，维护成本高。
     - `bevy_egui 0.43` + `egui_dock`（单窗一体）：若硬性要求单屏一体窗且零分支维护，直接退选此方案。
3. **纯 Rust 热重载分工**
   - **游戏玩法逻辑（推荐主力）**：**`hot-lib-reloader 0.8.2`**（独立 `dylib` 子 crate）+ Rust 内置 `rust-lld.exe`
     - 零第三方 CLI 依赖、原生支持多 crate Workspace、不挑 Bevy 版本、Release 模式可切回静态零开销。
   - **GPUI 编辑器界面自身热重载**：开启 **`gpui 0.3` 原生 `hot-reload` feature（`Subsecond`）**（UI 正好位于顶层 tip crate，避开其不支持多 crate 的短板）。
   - **结构体变更 / 内核改造兜底**：开启 `bevy/dynamic_linking` + `rust-lld.exe`（1~3 秒重编引擎子进程，GPUI 编辑器不关并自动重连 BRP）+ Bevy 原生 `file_watcher`（Shader/资产/场景毫秒热更）。
   - **远期沙盒/Mod 扩展**：纯 Rust 编译至 **Wasm Component（`Wasmtime 52` + WIT）**，可彻底隔离崩溃并规避 ABI/`TypeId` 问题。

---

## 二、本机 Windows 实测数据与避坑备忘

### 实测耗时对比（同进程不重启、状态 100% 保留）

| 方案 | 增量重编耗时 | 内存热切耗时 | 实测验证结果 |
| :--- | :--- | :--- | :--- |
| **`hot-lib-reloader 0.8.2` + MSVC `link.exe`** | `633.6 ms` | `39.19 ms` | 连续热切成功 |
| **`hot-lib-reloader 0.8.2` + 内置 `rust-lld.exe`** | **`477.7 ms`** | **`8.55 ~ 10.43 ms`** | 同一进程连续 `v1→v2→v3→v4` 通过 |
| **`Subsecond 0.7.10` + `dx 0.7.12`** | `910 ~ 1308 ms`（端到端 `1004 ~ 1499 ms`） | **`0.51 ~ 0.72 ms`** | 同一进程连续 `v1→v2→v3` 通过 |

### Windows 实战暗坑清单

1. **内置 `rust-lld` 正确配置**：不要指向 `gcc-ld/lld-link.exe`（会报 `unknown argument '-flavor'`）；应指向 `<sysroot>/lib/rustlib/x86_64-pc-windows-msvc/bin/rust-lld.exe` 并加 `rustflags = ["-C", "linker-flavor=lld-link"]`。
2. **`hot-lib-reloader` Workspace 路径**：需在 `#[hot_module(...)]` 显式指定 `lib_dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/debug")`。
3. **`Subsecond` 四大限制**：
   - 仅热补丁最顶层 `main.rs` 所在 tip crate，改 Workspace 子 crate 不生效；
   - 与 `.cargo/config.toml` 自定义 `linker-flavor=lld-link` 冲突（`dx` 需自行接管链接器）；
   - 热补丁代码内访问 tip crate 的 `static` 全局变量会读到初始副本（0），状态必须通过参数显式传入；
   - 需把 `subsecond::call` 直接包在被修改的函数体内部（或显式使用 `HotFn`）。
4. **本机 `wasm32` target 说明**：当前 `rustc 1.98.0` 清单锁定在清华镜像旧归档（2026-08-20）导致拉取 `wasm32` target 404；后续启用 Wasmtime 路线前执行一次 `rustup update` 即可。
