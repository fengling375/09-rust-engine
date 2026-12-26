use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;

use engine_ipc::{
    DEFAULT_PIPE_NAME, EditorRequest, EngineResponse, EngineTelemetry, ExternalSlotDescriptor,
    SceneHierarchySnapshot,
};
use windows::Win32::Foundation::{ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::core::HSTRING;

#[derive(Debug, Default, Clone)]
pub struct PublishedIpcState {
    pub frame: Option<ExternalSlotDescriptor>,
    pub telemetry: EngineTelemetry,
    pub scene: SceneHierarchySnapshot,
}

pub struct IpcServerHandle {
    pub shared_state: Arc<Mutex<PublishedIpcState>>,
    stop_flag: Arc<AtomicBool>,
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
    }
}

pub fn start_ipc_server(
    pipe_name: Option<String>,
    req_tx: Sender<EditorRequest>,
) -> IpcServerHandle {
    let pipe_name = pipe_name.unwrap_or_else(|| DEFAULT_PIPE_NAME.to_string());
    let shared_state = Arc::new(Mutex::new(PublishedIpcState::default()));
    let shared_clone = Arc::clone(&shared_state);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop_flag);

    thread::Builder::new()
        .name("engine_ipc_pipe".into())
        .spawn(move || {
            let h_name = HSTRING::from(&pipe_name);
            println!("[engine_ipc] Named Pipe server listening on {pipe_name}");

            while !stop_clone.load(Ordering::Relaxed) {
                let handle = unsafe {
                    CreateNamedPipeW(
                        &h_name,
                        PIPE_ACCESS_DUPLEX,
                        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                        PIPE_UNLIMITED_INSTANCES,
                        65536,
                        65536,
                        0,
                        None,
                    )
                };

                if handle == INVALID_HANDLE_VALUE {
                    thread::sleep(std::time::Duration::from_millis(100));
                    continue;
                }

                let connected = unsafe { ConnectNamedPipe(handle, None) };
                if connected.is_err() {
                    let err = unsafe { GetLastError() };
                    if err != ERROR_PIPE_CONNECTED {
                        let _ = unsafe { windows::Win32::Foundation::CloseHandle(handle) };
                        thread::sleep(std::time::Duration::from_millis(50));
                        continue;
                    }
                }

                println!("[engine_ipc] Editor client connected");
                let file = unsafe { File::from_raw_handle(handle.0 as RawHandle) };
                let Ok(mut writer) = file.try_clone() else {
                    continue;
                };
                let mut reader = BufReader::new(file);
                let mut line = String::new();

                const MAX_PIPE_LINE_BYTES: u64 = 262_144;
                loop {
                    line.clear();
                    match (&mut reader).take(MAX_PIPE_LINE_BYTES).read_line(&mut line) {
                        Ok(0) | Err(_) => {
                            println!("[engine_ipc] Editor client disconnected (ready to re-accept)");
                            break;
                        }
                        Ok(_) => {
                            if line.len() as u64 >= MAX_PIPE_LINE_BYTES && !line.ends_with('\n') {
                                eprintln!("[engine_ipc] Oversized IPC line (>256 KB), disconnecting client");
                                break;
                            }
                            let trimmed = line.trim();
                            if trimmed.is_empty() {
                                continue;
                            }
                            let resp = match serde_json::from_str::<EditorRequest>(trimmed) {
                                Ok(EditorRequest::Ping) => EngineResponse::Ack {
                                    ok: true,
                                    message: "pong".to_string(),
                                },
                                Ok(EditorRequest::GetState) => {
                                    let snap = shared_clone
                                        .lock()
                                        .map(|g| g.clone())
                                        .unwrap_or_default();
                                    EngineResponse::State {
                                        frame: snap.frame,
                                        telemetry: snap.telemetry,
                                        scene: snap.scene,
                                    }
                                }
                                Ok(other_req) => {
                                    let _ = req_tx.send(other_req);
                                    EngineResponse::Ack {
                                        ok: true,
                                        message: "queued".to_string(),
                                    }
                                }
                                Err(e) => EngineResponse::Ack {
                                    ok: false,
                                    message: format!("invalid IPC JSON: {e}"),
                                },
                            };

                            if let Ok(json) = serde_json::to_string(&resp)
                                && (writeln!(writer, "{json}").is_err() || writer.flush().is_err())
                            {
                                break;
                            }
                        }
                    }
                }

                unsafe {
                    let _ = DisconnectNamedPipe(handle);
                }
            }
        })
        .expect("failed to spawn IPC pipe thread");

    IpcServerHandle {
        shared_state,
        stop_flag,
    }
}
