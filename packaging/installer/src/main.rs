#![windows_subsystem = "windows"]

use std::env;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const APP_NAME: &str = "09 Rust Engine";
const APP_ID: &str = "09-rust-engine";
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const MB_OK: u32 = 0x0000_0000;
const MB_OKCANCEL: u32 = 0x0000_0001;
const MB_YESNO: u32 = 0x0000_0004;
const MB_ICONERROR: u32 = 0x0000_0010;
const MB_ICONQUESTION: u32 = 0x0000_0020;
const MB_ICONINFORMATION: u32 = 0x0000_0040;
const IDOK: i32 = 1;
const IDYES: i32 = 6;

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBoxW(hwnd: *mut core::ffi::c_void, text: *const u16, caption: *const u16, utype: u32) -> i32;
}

static PAYLOAD_ENGINE_HOST: &[u8] = include_bytes!("../../../target/release/engine_host.exe");
static PAYLOAD_EDITOR_GPUI: &[u8] = include_bytes!("../../../editor/target/release/editor_gpui.exe");
static PAYLOAD_README: &[u8] = include_bytes!("../../../README.md");
static PAYLOAD_ICOSPHERE_GLB: &[u8] = include_bytes!("../../../assets/meshes/pbr_icosphere.glb");
static PAYLOAD_RIGGED_GLB: &[u8] = include_bytes!("../../../assets/meshes/rigged_beacon.glb");
static PAYLOAD_STUDIO_HDR: &[u8] = include_bytes!("../../../assets/env/studio_sky.hdr");

fn to_wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn msg_box(title: &str, body: &str, flags: u32) -> i32 {
    let t = to_wide(title);
    let b = to_wide(body);
    unsafe { MessageBoxW(core::ptr::null_mut(), b.as_ptr(), t.as_ptr(), flags) }
}

fn default_install_dir() -> PathBuf {
    if let Ok(local_app_data) = env::var("LOCALAPPDATA") {
        PathBuf::from(local_app_data).join("Programs").join(APP_ID)
    } else if let Ok(user_profile) = env::var("USERPROFILE") {
        PathBuf::from(user_profile).join(APP_ID)
    } else {
        PathBuf::from(r"C:\09-rust-engine")
    }
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建目录 {}: {e}", parent.display()))?;
    }
    fs::write(path, bytes).map_err(|e| format!("无法写入文件 {}: {e}", path.display()))
}

fn create_shortcuts(install_dir: &Path) {
    let dir_str = install_dir.to_string_lossy().replace('\'', "''");
    let ps_script = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $dir = '{dir_str}'; \
         $desk = [Environment]::GetFolderPath('Desktop'); \
         $sc1 = $ws.CreateShortcut((Join-Path $desk '09 Rust Engine.lnk')); \
         $sc1.TargetPath = (Join-Path $dir 'editor_gpui.exe'); \
         $sc1.Arguments = '--auto-host'; \
         $sc1.WorkingDirectory = $dir; \
         $sc1.Description = '09 Rust Engine v{APP_VERSION} Workstation Editor'; \
         $sc1.Save(); \
         $sm = Join-Path ([Environment]::GetFolderPath('Programs')) '09 Rust Engine'; \
         New-Item -ItemType Directory -Force -Path $sm | Out-Null; \
         $sc2 = $ws.CreateShortcut((Join-Path $sm '09 Rust Engine.lnk')); \
         $sc2.TargetPath = (Join-Path $dir 'editor_gpui.exe'); \
         $sc2.Arguments = '--auto-host'; \
         $sc2.WorkingDirectory = $dir; \
         $sc2.Save(); \
         $sc3 = $ws.CreateShortcut((Join-Path $sm '09 Rust Engine (Headless CLI).lnk')); \
         $sc3.TargetPath = (Join-Path $dir 'engine_host.exe'); \
         $sc3.WorkingDirectory = $dir; \
         $sc3.Save();"
    );
    let _ = Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-Command", &ps_script])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .status();
}

fn install_all(install_dir: &Path) -> Result<(), String> {
    write_file(&install_dir.join("engine_host.exe"), PAYLOAD_ENGINE_HOST)?;
    write_file(&install_dir.join("editor_gpui.exe"), PAYLOAD_EDITOR_GPUI)?;
    write_file(&install_dir.join("README.md"), PAYLOAD_README)?;
    write_file(
        &install_dir.join("assets").join("meshes").join("pbr_icosphere.glb"),
        PAYLOAD_ICOSPHERE_GLB,
    )?;
    write_file(
        &install_dir.join("assets").join("meshes").join("rigged_beacon.glb"),
        PAYLOAD_RIGGED_GLB,
    )?;
    write_file(
        &install_dir.join("assets").join("env").join("studio_sky.hdr"),
        PAYLOAD_STUDIO_HDR,
    )?;
    fs::create_dir_all(install_dir.join("scenes"))
        .map_err(|e| format!("无法创建 scenes 目录: {e}"))?;

    let uninstall_cmd = format!(
        "@echo off\r\n\
         echo Uninstalling {APP_NAME} v{APP_VERSION}...\r\n\
         del /q \"%USERPROFILE%\\Desktop\\09 Rust Engine.lnk\" 2>nul\r\n\
         rmdir /s /q \"%APPDATA%\\Microsoft\\Windows\\Start Menu\\Programs\\09 Rust Engine\" 2>nul\r\n\
         echo Shortcuts removed. You can now delete this folder: %~dp0\r\n\
         pause\r\n"
    );
    write_file(&install_dir.join("Uninstall.cmd"), uninstall_cmd.as_bytes())?;

    create_shortcuts(install_dir);
    Ok(())
}

fn main() {
    let install_dir = default_install_dir();
    let title = format!("{APP_NAME} v{APP_VERSION} 安装向导");

    let welcome = format!(
        "欢迎安装 {APP_NAME} v{APP_VERSION}（10 大 UE 插件完整里程碑版）\n\n\
         包含组件：\n\
         • engine_host.exe（ADR-005 静态单体引擎，内嵌 10 大 UE 插件，0 外部 DLL）\n\
         • editor_gpui.exe（双进程 DX12→DX11 零拷贝多语言工作站编辑器）\n\
         • 示例资产（glTF 静态/骨骼蒙皮网格 + Studio HDR 环境贴图）\n\n\
         安装路径：\n{}\n\n\
         将自动创建桌面与开始菜单快捷方式。\n点击「确定」开始安装，点击「取消」退出。",
        install_dir.display()
    );

    if msg_box(&title, &welcome, MB_OKCANCEL | MB_ICONINFORMATION) != IDOK {
        return;
    }

    if let Err(err) = install_all(&install_dir) {
        let err_msg = format!(
            "安装失败：{err}\n\n如果旧版本正在运行，请先关闭 09 Rust Engine 编辑器后重试。"
        );
        msg_box(&title, &err_msg, MB_OK | MB_ICONERROR);
        return;
    }

    let done_msg = format!(
        "{APP_NAME} v{APP_VERSION} 安装完成！\n\n\
         安装目录：{}\n\
         已创建桌面快捷方式：09 Rust Engine\n\n\
         是否立即启动 {APP_NAME} 编辑器？",
        install_dir.display()
    );

    if msg_box(&title, &done_msg, MB_YESNO | MB_ICONQUESTION) == IDYES {
        let editor_exe = install_dir.join("editor_gpui.exe");
        let _ = Command::new(editor_exe)
            .arg("--auto-host")
            .current_dir(&install_dir)
            .spawn();
    }
}
