use crate::settings::{create_session_log_file, strip_vt_and_control};
use crate::ssh_client::SshHandler;
use crate::telnet::take_valid_utf8;
use chrono::{DateTime, Local};
use russh::client::Handle;
use russh::ChannelMsg;
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::timeout;

enum TermCmd {
    Data(Vec<u8>),
    Resize(u32, u32),
    Close,
}

struct ActiveShell {
    id: u64,
    tx: mpsc::UnboundedSender<TermCmd>,
    abort_handle: tokio::task::AbortHandle,
}

#[derive(Clone)]
struct OutputState {
    root: PathBuf,
    target: String,
    started: DateTime<Local>,
    file: Option<PathBuf>,
}

pub struct SshTerminalManager {
    active: Arc<Mutex<Option<ActiveShell>>>,
    output: Arc<Mutex<Option<OutputState>>>,
    log_lock: Arc<tokio::sync::Mutex<()>>,
    seq: AtomicU64,
    emit: Arc<dyn Fn(Value) + Send + Sync>,
    on_log_file: Arc<dyn Fn(String) + Send + Sync>,
    get_log_mode: Arc<dyn Fn() -> String + Send + Sync>,
}

impl SshTerminalManager {
    pub fn new(
        emit: Arc<dyn Fn(Value) + Send + Sync>,
        on_log_file: Arc<dyn Fn(String) + Send + Sync>,
        get_log_mode: Arc<dyn Fn() -> String + Send + Sync>,
    ) -> Self {
        Self {
            active: Arc::new(Mutex::new(None)),
            output: Arc::new(Mutex::new(None)),
            log_lock: Arc::new(tokio::sync::Mutex::new(())),
            seq: AtomicU64::new(1),
            emit,
            on_log_file,
            get_log_mode,
        }
    }

    fn validate_size(cols: u32, rows: u32) -> Result<(u32, u32), String> {
        if !(1..=1000).contains(&cols) || !(1..=1000).contains(&rows) {
            return Err("终端尺寸无效".to_string());
        }
        Ok((cols, rows))
    }

    pub fn close(&self) {
        let prev = self.active.lock().unwrap().take();
        if let Some(shell) = prev {
            let _ = shell.tx.send(TermCmd::Close);
            shell.abort_handle.abort();
            (self.emit)(json!({
                "type": "ssh-terminal-status",
                "message": "已断开",
            }));
        }
    }

    pub async fn open(
        &self,
        client: Arc<Handle<SshHandler>>,
        root: PathBuf,
        target: String,
        cols: u32,
        rows: u32,
    ) -> Result<bool, String> {
        let (cols, rows) = Self::validate_size(cols, rows)?;
        self.close();

        let id = self.seq.fetch_add(1, Ordering::Relaxed);
        let session_output = OutputState {
            root,
            target,
            started: Local::now(),
            file: None,
        };
        *self.output.lock().unwrap() = Some(session_output);

        let mut channel = timeout(Duration::from_secs(20), client.channel_open_session())
            .await
            .map_err(|_| {
                (self.emit)(json!({
                    "type": "ssh-terminal-status",
                    "message": "SSH 命令终端连接超时，请重试",
                }));
                "SSH 命令终端连接超时，请重试".to_string()
            })?
            .map_err(|e| {
                let msg = format!("SSH 命令终端连接失败：{e}");
                (self.emit)(json!({ "type": "ssh-terminal-status", "message": msg }));
                msg
            })?;

        timeout(
            Duration::from_secs(20),
            channel.request_pty(false, "xterm-256color", cols, rows, 0, 0, &[]),
        )
        .await
        .map_err(|_| "SSH 命令终端连接超时，请重试".to_string())?
        .map_err(|e| {
            let msg = format!("SSH 命令终端连接失败：{e}");
            (self.emit)(json!({ "type": "ssh-terminal-status", "message": msg }));
            msg
        })?;

        timeout(Duration::from_secs(20), channel.request_shell(false))
            .await
            .map_err(|_| "SSH 命令终端连接超时，请重试".to_string())?
            .map_err(|e| {
                let msg = format!("SSH 命令终端连接失败：{e}");
                (self.emit)(json!({ "type": "ssh-terminal-status", "message": msg }));
                msg
            })?;

        let (tx, mut rx) = mpsc::unbounded_channel::<TermCmd>();
        let active_ref = Arc::clone(&self.active);
        let output_ref = Arc::clone(&self.output);
        let log_lock = Arc::clone(&self.log_lock);
        let emit_ref = Arc::clone(&self.emit);
        let on_log_file = Arc::clone(&self.on_log_file);
        let get_log_mode = Arc::clone(&self.get_log_mode);

        let handle = tokio::spawn(async move {
            let mut pending_utf8: Vec<u8> = Vec::new();
            loop {
                tokio::select! {
                    cmd = rx.recv() => {
                        match cmd {
                            Some(TermCmd::Data(bytes)) => {
                                if channel.data(bytes.as_slice()).await.is_err() {
                                    break;
                                }
                            }
                            Some(TermCmd::Resize(c, r)) => {
                                let _ = channel.window_change(c, r, 0, 0).await;
                            }
                            Some(TermCmd::Close) | None => {
                                let _ = channel.close().await;
                                break;
                            }
                        }
                    }
                    incoming = channel.wait() => {
                        let Some(msg) = incoming else {
                            break;
                        };
                        let bytes_opt = match msg {
                            ChannelMsg::Data { data } => Some(data.as_ref().to_vec()),
                            ChannelMsg::ExtendedData { data, .. } => Some(data.as_ref().to_vec()),
                            ChannelMsg::Close | ChannelMsg::Eof => break,
                            _ => None,
                        };
                        if let Some(bytes) = bytes_opt {
                            let is_current = active_ref
                                .lock()
                                .unwrap()
                                .as_ref()
                                .map(|a| a.id == id)
                                .unwrap_or(false);
                            if !is_current {
                                break;
                            }
                            pending_utf8.extend_from_slice(&bytes);
                            let text = take_valid_utf8(&mut pending_utf8);
                            if text.is_empty() {
                                continue;
                            }
                            emit_ref(json!({
                                "type": "ssh-terminal-data",
                                "message": text,
                            }));
                            let mode = get_log_mode();
                            if mode == "none" {
                                continue;
                            }
                            let recorded = if mode == "printable" {
                                strip_vt_and_control(&text)
                            } else {
                                text
                            };
                            if recorded.is_empty() {
                                continue;
                            }
                            let _guard = log_lock.lock().await;
                            let current_out = output_ref.lock().unwrap().clone();
                            if let Some(mut out_state) = current_out {
                                if let Some(ref existing_file) = out_state.file {
                                    let append_res = OpenOptions::new()
                                        .create(true)
                                        .append(true)
                                        .open(existing_file)
                                        .and_then(|mut f| f.write_all(recorded.as_bytes()));
                                    if let Err(e) = append_res {
                                        emit_ref(json!({
                                            "type": "ssh-terminal-log-error",
                                            "message": format!("SSH 终端日志失败：{e}"),
                                        }));
                                    }
                                } else {
                                    match create_session_log_file(
                                        &out_state.root,
                                        "ssh",
                                        &out_state.target,
                                        out_state.started,
                                        &recorded,
                                    ) {
                                        Ok(path) => {
                                            let path_str = path.to_string_lossy().into_owned();
                                            out_state.file = Some(path);
                                            if let Some(ref mut stored) = *output_ref.lock().unwrap() {
                                                if stored.started == out_state.started {
                                                    stored.file = out_state.file.clone();
                                                }
                                            }
                                            on_log_file(path_str.clone());
                                            if get_log_mode() != "none" {
                                                emit_ref(json!({
                                                    "type": "ssh-terminal-log-file",
                                                    "file": path_str,
                                                }));
                                            }
                                        }
                                        Err(e) => {
                                            emit_ref(json!({
                                                "type": "ssh-terminal-log-error",
                                                "message": format!("SSH 终端日志失败：{e}"),
                                            }));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let mut guard = active_ref.lock().unwrap();
            if guard.as_ref().map(|a| a.id == id).unwrap_or(false) {
                *guard = None;
                drop(guard);
                emit_ref(json!({
                    "type": "ssh-terminal-status",
                    "message": "已断开",
                }));
            }
        });

        *self.active.lock().unwrap() = Some(ActiveShell {
            id,
            tx,
            abort_handle: handle.abort_handle(),
        });
        (self.emit)(json!({
            "type": "ssh-terminal-status",
            "message": "已连接",
        }));
        Ok(true)
    }

    pub fn write(&self, text: &str) -> Result<(), String> {
        if text.chars().count() > 65536 {
            return Err("输入过长".to_string());
        }
        let guard = self.active.lock().unwrap();
        let Some(ref shell) = *guard else {
            return Err("SSH 命令终端未连接".to_string());
        };
        shell
            .tx
            .send(TermCmd::Data(text.as_bytes().to_vec()))
            .map_err(|_| "SSH 命令终端未连接".to_string())
    }

    pub fn resize(&self, cols: u32, rows: u32) -> Result<(), String> {
        let (cols, rows) = Self::validate_size(cols, rows)?;
        if let Some(ref shell) = *self.active.lock().unwrap() {
            let _ = shell.tx.send(TermCmd::Resize(cols, rows));
        }
        Ok(())
    }

    pub fn output_file(&self) -> Option<String> {
        self.output
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|o| o.file.as_ref())
            .map(|p| p.to_string_lossy().into_owned())
    }

    pub fn output_target(&self) -> String {
        self.output
            .lock()
            .unwrap()
            .as_ref()
            .map(|o| o.target.clone())
            .unwrap_or_default()
    }

    pub async fn overwrite(&self) -> Result<(), String> {
        let _guard = self.log_lock.lock().await;
        let file_opt = self
            .output
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|o| o.file.clone());
        if let Some(file) = file_opt {
            fs::write(&file, "").map_err(|e| format!("清空 SSH 终端日志失败: {e}"))?;
        }
        Ok(())
    }

    pub async fn copy_output(&self, destination: &Path) -> Result<(), String> {
        let _guard = self.log_lock.lock().await;
        let file = self
            .output
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|o| o.file.clone())
            .ok_or_else(|| "尚无 SSH 命令终端会话输出".to_string())?;
        fs::copy(&file, destination).map_err(|e| format!("保存 SSH 终端输出失败: {e}"))?;
        Ok(())
    }

    pub async fn drain(&self) {
        let _guard = self.log_lock.lock().await;
    }
}
