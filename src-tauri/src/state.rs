use crate::log_core::LogIndex;
use crate::pcap::CaptureData;
use crate::settings::{
    create_session_log_file, strip_vt_and_control, AppConfig, CredentialStore,
};
use crate::ssh_client::SshSessionHandle;
use crate::telnet::TelnetClient;
use crate::terminal::SshTerminalManager;
use crate::updater::UpdaterManager;
use crate::web_telnet::{WebLoginSession, WebTelnetClient};
use chrono::{DateTime, Local, Utc};
use russh_sftp::client::SftpSession;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc, Mutex,
};
use tauri::{AppHandle, Emitter};

#[derive(Debug, Clone)]
pub struct ConnectionOrigin {
    pub tag: String,
    pub label: String,
    pub host: String,
    pub owner: String,
}

#[derive(Debug, Clone)]
pub struct DocumentFilter {
    pub token: String,
    pub positions: Arc<Vec<(usize, u64)>>,
}

pub struct OpenDocument {
    pub id: String,
    pub name: String,
    pub file: PathBuf,
    pub remote: Option<String>,
    pub remote_sftp: Option<Arc<SftpSession>>,
    pub remote_session_id: Option<String>,
    pub origin: Option<String>,
    pub gzip: bool,
    pub size: u64,
    pub source_size: u64,
    pub mtime: f64,
    pub prefix_length: usize,
    pub prefix_hash: String,
    pub bookmark_key: String,
    pub document_kind: Option<String>,
    pub index: Option<Arc<LogIndex>>,
    pub filter: Option<DocumentFilter>,
    pub sqlite_ready: bool,
    pub capture_ready: bool,
    pub capture_data: Option<CaptureData>,
    pub cancel: Arc<AtomicBool>,
    pub search_cancel: Option<Arc<AtomicBool>>,
}

impl OpenDocument {
    pub fn cleanup_cache(&self, cache_root: &std::path::Path) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(ref sc) = self.search_cancel {
            sc.store(true, Ordering::Relaxed);
        }
        if self.remote.is_some() || self.gzip {
            let _ = fs::remove_file(&self.file);
            let _ = fs::remove_file(cache_root.join(format!("{}.gz", self.id)));
        }
    }
}

#[derive(Clone)]
pub struct TelnetOutputState {
    pub root: PathBuf,
    pub target: String,
    pub started: DateTime<Local>,
    pub file: Option<PathBuf>,
}

pub struct SessionRuntime {
    pub id: String,
    pub closing: AtomicBool,
    pub ssh: Mutex<Option<Arc<SshSessionHandle>>>,
    pub ssh_attempt_cancel: Mutex<Option<Arc<AtomicBool>>>,
    pub connection_name: Mutex<String>,
    pub connection_host: Mutex<String>,
    pub connection_origin: Mutex<Option<ConnectionOrigin>>,
    pub document: Mutex<Option<Arc<Mutex<OpenDocument>>>>,
    pub batch_search_cancel: Mutex<Option<Arc<AtomicBool>>>,
    pub tasks: Mutex<HashMap<String, Arc<AtomicBool>>>,
    pub extracted_files: Arc<Mutex<HashSet<String>>>,
    pub local_roots: Mutex<HashSet<PathBuf>>,
    pub follow_abort: Mutex<Option<tokio::task::AbortHandle>>,
    pub follow_busy: Arc<AtomicBool>,
    pub terminal_mode: Mutex<String>,
    pub terminal_gen: AtomicU64,
    pub ssh_terminal: Arc<SshTerminalManager>,
    pub telnet: Arc<TelnetClient>,
    pub web_telnet: Arc<WebTelnetClient>,
    pub web_telnet_active: AtomicBool,
    pub web_login_session: Mutex<Option<WebLoginSession>>,
    pub telnet_output: Arc<Mutex<Option<TelnetOutputState>>>,
    pub telnet_log_lock: Arc<tokio::sync::Mutex<()>>,
    pub telnet_conn_ctx: Arc<Mutex<String>>,
}

impl SessionRuntime {
    pub fn new(
        id: String,
        app: AppHandle,
        config: Arc<Mutex<AppConfig>>,
        logs_dir: PathBuf,
    ) -> Arc<Self> {
        let extracted_files = Arc::new(Mutex::new(HashSet::new()));
        {
            let cfg = config.lock().unwrap();
            let mut set = extracted_files.lock().unwrap();
            for item in &cfg.local_copies {
                for f in &item.paths {
                    set.insert(f.clone());
                }
            }
            for item in &cfg.local_extractions {
                for f in &item.paths {
                    set.insert(f.clone());
                }
            }
            for f in &cfg.last_local_paths {
                set.insert(f.clone());
            }
        }

        let telnet_output: Arc<Mutex<Option<TelnetOutputState>>> = Arc::new(Mutex::new(None));
        let telnet_log_lock = Arc::new(tokio::sync::Mutex::new(()));
        let telnet_conn_ctx = Arc::new(Mutex::new(String::new()));

        let sid_ssh = id.clone();
        let app_ssh = app.clone();
        let ssh_emit = Arc::new(move |mut payload: Value| {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert("sessionId".to_string(), json!(sid_ssh));
            }
            let _ = app_ssh.emit("viewer-event", payload);
        });

        let extracted_ssh = Arc::clone(&extracted_files);
        let sid_ssh_log = id.clone();
        let app_ssh_log = app.clone();
        let ssh_on_log = Arc::new(move |file: String| {
            extracted_ssh.lock().unwrap().insert(file);
            let _ = app_ssh_log.emit(
                "viewer-event",
                json!({ "type": "local-files-changed", "sessionId": sid_ssh_log }),
            );
        });

        let cfg_ssh_mode = Arc::clone(&config);
        let ssh_get_mode = Arc::new(move || {
            let mode = cfg_ssh_mode.lock().unwrap().ssh_log_mode.clone();
            if mode.is_empty() {
                "printable".to_string()
            } else {
                mode
            }
        });

        let ssh_terminal = Arc::new(SshTerminalManager::new(ssh_emit, ssh_on_log, ssh_get_mode));

        let sid_tel = id.clone();
        let app_tel = app.clone();
        let cfg_tel = Arc::clone(&config);
        let out_tel = Arc::clone(&telnet_output);
        let extracted_tel = Arc::clone(&extracted_files);
        let ctx_tel = Arc::clone(&telnet_conn_ctx);
        let logs_dir_tel = logs_dir.clone();

        let telnet_emit = Arc::new(move |mut payload: Value| {
            let ev_type = payload
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let ev_msg = payload
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            if ev_type == "telnet-status" || ev_type == "telnet-connection-log" {
                let ctx = ctx_tel.lock().unwrap().clone();
                let fallback = if ev_type == "telnet-status" {
                    "状态未知"
                } else {
                    "连接诊断信息未知"
                };
                let body = if ev_msg.is_empty() { fallback } else { &ev_msg };
                let prefix = if ctx.is_empty() {
                    String::new()
                } else {
                    format!("[{ctx}] ")
                };
                let line = format!("{} {prefix}{body}\n", Utc::now().to_rfc3339());
                let _ = fs::create_dir_all(&logs_dir_tel);
                let log_file = logs_dir_tel.join("telnet-connection.log");
                if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&log_file) {
                    let _ = f.write_all(line.as_bytes());
                }
            }

            if ev_type == "telnet-data" {
                let mode = {
                    let m = cfg_tel.lock().unwrap().telnet_log_mode.clone();
                    if m.is_empty() {
                        "printable".to_string()
                    } else {
                        m
                    }
                };
                if mode != "none" {
                    let text = if mode == "printable" {
                        strip_vt_and_control(&ev_msg)
                    } else {
                        ev_msg.clone()
                    };
                    if !text.is_empty() {
                        let mut out_guard = out_tel.lock().unwrap();
                        if let Some(ref mut out_state) = *out_guard {
                            if let Some(ref existing) = out_state.file {
                                let res = OpenOptions::new()
                                    .create(true)
                                    .append(true)
                                    .open(existing)
                                    .and_then(|mut f| f.write_all(text.as_bytes()));
                                if let Err(err) = res {
                                    let _ = app_tel.emit(
                                        "viewer-event",
                                        json!({
                                            "type": "telnet-log-error",
                                            "message": format!("日志写入失败：{err}"),
                                            "sessionId": sid_tel,
                                        }),
                                    );
                                }
                            } else {
                                match create_session_log_file(
                                    &out_state.root,
                                    "telnet",
                                    &out_state.target,
                                    out_state.started,
                                    &text,
                                ) {
                                    Ok(file) => {
                                        let file_str = file.to_string_lossy().into_owned();
                                        out_state.file = Some(file);
                                        extracted_tel.lock().unwrap().insert(file_str.clone());
                                        let _ = app_tel.emit(
                                            "viewer-event",
                                            json!({
                                                "type": "local-files-changed",
                                                "sessionId": sid_tel,
                                            }),
                                        );
                                        let _ = app_tel.emit(
                                            "viewer-event",
                                            json!({
                                                "type": "telnet-log-file",
                                                "file": file_str,
                                                "sessionId": sid_tel,
                                            }),
                                        );
                                    }
                                    Err(err) => {
                                        let _ = app_tel.emit(
                                            "viewer-event",
                                            json!({
                                                "type": "telnet-log-error",
                                                "message": format!("日志写入失败：{err}"),
                                                "sessionId": sid_tel,
                                            }),
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if let Some(obj) = payload.as_object_mut() {
                obj.insert("sessionId".to_string(), json!(sid_tel));
            }
            let _ = app_tel.emit("viewer-event", payload);
        });

        let telnet = Arc::new(TelnetClient::new(telnet_emit.clone()));
        let web_telnet = Arc::new(WebTelnetClient::new(telnet_emit));

        Arc::new(Self {
            id,
            closing: AtomicBool::new(false),
            ssh: Mutex::new(None),
            ssh_attempt_cancel: Mutex::new(None),
            connection_name: Mutex::new(String::new()),
            connection_host: Mutex::new(String::new()),
            connection_origin: Mutex::new(None),
            document: Mutex::new(None),
            batch_search_cancel: Mutex::new(None),
            tasks: Mutex::new(HashMap::new()),
            extracted_files,
            local_roots: Mutex::new(HashSet::new()),
            follow_abort: Mutex::new(None),
            follow_busy: Arc::new(AtomicBool::new(false)),
            terminal_mode: Mutex::new("telnet".to_string()),
            terminal_gen: AtomicU64::new(0),
            ssh_terminal,
            telnet,
            web_telnet,
            web_telnet_active: AtomicBool::new(false),
            web_login_session: Mutex::new(None),
            telnet_output,
            telnet_log_lock,
            telnet_conn_ctx,
        })
    }

    pub fn stop_follow(&self) {
        if let Some(handle) = self.follow_abort.lock().unwrap().take() {
            handle.abort();
        }
    }

    pub fn close_document(&self, cache_root: &std::path::Path) {
        self.stop_follow();
        if let Some(doc_arc) = self.document.lock().unwrap().take() {
            let doc = doc_arc.lock().unwrap();
            doc.cleanup_cache(cache_root);
        }
    }

    pub fn cancel_terminal_pending(&self) -> u64 {
        self.terminal_gen.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn current_terminal_token(&self) -> u64 {
        self.terminal_gen.load(Ordering::SeqCst)
    }

    pub fn check_terminal_token(&self, token: u64) -> Result<(), String> {
        if self.terminal_gen.load(Ordering::SeqCst) != token {
            return Err("命令终端连接已取消".to_string());
        }
        Ok(())
    }
}

pub struct AppState {
    // On Linux the clipboard owner must stay alive to serve paste requests.
    clipboard: Mutex<Option<arboard::Clipboard>>,
    pub version: String,
    pub data_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub config_path: PathBuf,
    pub cache_root: PathBuf,
    pub config: Arc<Mutex<AppConfig>>,
    pub credentials: Arc<CredentialStore>,
    pub profile_edits: tokio::sync::Mutex<()>,
    pub updater: Arc<UpdaterManager>,
    pub sessions: Mutex<HashMap<String, Arc<SessionRuntime>>>,
}

impl AppState {
    pub fn new(version: String, data_dir: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(&data_dir).map_err(|e| format!("无法创建数据目录: {e}"))?;
        let logs_dir = data_dir.join("logs");
        let _ = fs::create_dir_all(&logs_dir);
        let config_path = data_dir.join("settings.json");
        let (cfg, migrated) = AppConfig::load_or_default(&config_path);
        if migrated {
            let _ = cfg.save(&config_path);
        }
        let auto_check = cfg.auto_check_updates;
        let cache_root = std::env::temp_dir().join(format!("ssh-log-viewer-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&cache_root).map_err(|e| format!("无法创建临时缓存目录: {e}"))?;

        let credentials = Arc::new(CredentialStore::new(data_dir.clone()));
        let updater = Arc::new(UpdaterManager::new(
            version.clone(),
            data_dir.join("updates"),
            auto_check,
        ));

        Ok(Self {
            clipboard: Mutex::new(None),
            version,
            data_dir,
            logs_dir,
            config_path,
            cache_root,
            config: Arc::new(Mutex::new(cfg)),
            credentials,
            profile_edits: tokio::sync::Mutex::new(()),
            updater,
            sessions: Mutex::new(HashMap::new()),
        })
    }

    pub fn with_clipboard<T>(
        &self,
        operation: impl FnOnce(&mut arboard::Clipboard) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut slot = self.clipboard.lock().map_err(|_| "无法访问剪贴板")?;
        let clipboard = match slot.as_mut() {
            Some(clipboard) => clipboard,
            None => {
                let clipboard = arboard::Clipboard::new().map_err(|e| format!("无法访问剪贴板: {e}"))?;
                slot.insert(clipboard)
            }
        };
        operation(clipboard)
    }

    pub fn validate_session_id(id: &str) -> Result<(), String> {
        if id.is_empty()
            || id.len() > 100
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err("会话标识无效".to_string());
        }
        Ok(())
    }

    pub fn get_or_create_session(
        &self,
        id: &str,
        app: &AppHandle,
    ) -> Result<Arc<SessionRuntime>, String> {
        Self::validate_session_id(id)?;
        let mut map = self.sessions.lock().unwrap();
        if let Some(existing) = map.get(id) {
            return Ok(Arc::clone(existing));
        }
        let rt = SessionRuntime::new(
            id.to_string(),
            app.clone(),
            Arc::clone(&self.config),
            self.logs_dir.clone(),
        );
        map.insert(id.to_string(), Arc::clone(&rt));
        Ok(rt)
    }

    pub fn get_session(&self, id: &str) -> Option<Arc<SessionRuntime>> {
        self.sessions.lock().unwrap().get(id).cloned()
    }

    pub fn emit_session(&self, app: &AppHandle, session_id: &str, mut payload: Value) {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("sessionId".to_string(), json!(session_id));
        }
        let _ = app.emit("viewer-event", payload);
    }

    pub fn save_config(&self) -> Result<(), String> {
        let cfg = self.config.lock().unwrap();
        cfg.save(&self.config_path)
    }
}
