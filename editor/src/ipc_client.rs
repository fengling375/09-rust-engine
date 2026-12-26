use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use engine_ipc::{
    DEFAULT_PIPE_NAME, EditorRequest, EngineResponse, EngineTelemetry, ExternalSlotDescriptor,
    SceneHierarchySnapshot,
};

#[derive(Debug, Clone, Default)]
pub struct IpcSnapshot {
    pub connected: bool,
    pub reconnections: u64,
    pub last_frame: Option<ExternalSlotDescriptor>,
    pub telemetry: EngineTelemetry,
    pub scene: SceneHierarchySnapshot,
}

pub struct IpcClient {
    state: Arc<Mutex<Arc<IpcSnapshot>>>,
    epoch: Instant,
    last_rx_ms: Arc<AtomicU64>,
    tx: Sender<EditorRequest>,
    stop: Arc<AtomicBool>,
}

impl Drop for IpcClient {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl IpcClient {
    pub fn connect(pipe_name: Option<String>) -> Self {
        let pipe = pipe_name.unwrap_or_else(|| DEFAULT_PIPE_NAME.to_string());
        let state = Arc::new(Mutex::new(Arc::new(IpcSnapshot::default())));
        let epoch = Instant::now();
        let last_rx_ms = Arc::new(AtomicU64::new(u64::MAX));
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx): (Sender<EditorRequest>, Receiver<EditorRequest>) = mpsc::channel();

        let state_bg = Arc::clone(&state);
        let last_rx_bg = Arc::clone(&last_rx_ms);
        let stop_bg = Arc::clone(&stop);

        thread::Builder::new()
            .name("editor_ipc_client".into())
            .spawn(move || {
                let mut had_connected_once = false;
                let mut local = IpcSnapshot::default();
                while !stop_bg.load(Ordering::Relaxed) {
                    let file = match OpenOptions::new().read(true).write(true).open(&pipe) {
                        Ok(f) => f,
                        Err(_) => {
                            if local.connected {
                                local.connected = false;
                                if let Ok(mut g) = state_bg.lock() {
                                    *g = Arc::new(local.clone());
                                }
                            }
                            thread::sleep(Duration::from_millis(80));
                            continue;
                        }
                    };

                    let Ok(mut writer) = file.try_clone() else {
                        thread::sleep(Duration::from_millis(80));
                        continue;
                    };
                    let mut reader = BufReader::new(file);

                    local.connected = true;
                    if had_connected_once {
                        local.reconnections += 1;
                    }
                    if let Ok(mut g) = state_bg.lock() {
                        *g = Arc::new(local.clone());
                    }
                    had_connected_once = true;

                    // Drop stale commands queued while disconnected so reconnect never replays old input/edits.
                    while rx.try_recv().is_ok() {}
                    let mut line = String::new();
                    const MAX_RESP_LINE_BYTES: u64 = 524_288;
                    while !stop_bg.load(Ordering::Relaxed) {
                        // Drain all pending UI/input/resize requests first; if none, send GetState.
                        let mut batch = Vec::new();
                        while let Ok(req) = rx.try_recv() {
                            batch.push(req);
                        }
                        if batch.is_empty() {
                            batch.push(EditorRequest::GetState);
                        }

                        let mut broken = false;
                        for req in batch {
                            let Ok(payload) = serde_json::to_string(&req) else {
                                continue;
                            };
                            if writeln!(writer, "{payload}").is_err() || writer.flush().is_err() {
                                broken = true;
                                break;
                            }

                            line.clear();
                            match (&mut reader).take(MAX_RESP_LINE_BYTES).read_line(&mut line) {
                                Ok(0) | Err(_) => {
                                    broken = true;
                                    break;
                                }
                                Ok(_) => {
                                    if line.len() as u64 >= MAX_RESP_LINE_BYTES && !line.ends_with('\n') {
                                        broken = true;
                                        break;
                                    }
                                    if let Ok(EngineResponse::State {
                                        frame,
                                        telemetry,
                                        scene,
                                    }) = serde_json::from_str::<EngineResponse>(line.trim())
                                    {
                                        last_rx_bg.store(
                                            epoch.elapsed().as_millis() as u64,
                                            Ordering::Relaxed,
                                        );
                                        local.connected = true;
                                        if let Some(f) = frame {
                                            local.last_frame = Some(f);
                                        }
                                        local.telemetry = telemetry;
                                        local.scene = scene;
                                        if let Ok(mut g) = state_bg.lock() {
                                            *g = Arc::new(local.clone());
                                        }
                                    }
                                }
                            }
                        }

                        if broken {
                            local.connected = false;
                            if let Ok(mut g) = state_bg.lock() {
                                *g = Arc::new(local.clone());
                            }
                            break;
                        }

                        // ~240 Hz poll ceiling keeps 120 FPS viewport fresh without spinning CPU.
                        thread::sleep(Duration::from_millis(4));
                    }
                }
            })
            .expect("failed to spawn editor IPC client thread");

        Self {
            state,
            epoch,
            last_rx_ms,
            tx,
            stop,
        }
    }

    pub fn send(&self, req: EditorRequest) {
        let _ = self.tx.send(req);
    }

    pub fn sender(&self) -> Sender<EditorRequest> {
        self.tx.clone()
    }

    pub fn snapshot(&self) -> Arc<IpcSnapshot> {
        self.state.lock().map(|g| Arc::clone(&g)).unwrap_or_default()
    }

    pub fn ms_since_last_update(&self) -> u64 {
        let last = self.last_rx_ms.load(Ordering::Relaxed);
        if last == u64::MAX {
            0
        } else {
            (self.epoch.elapsed().as_millis() as u64).saturating_sub(last)
        }
    }
}
