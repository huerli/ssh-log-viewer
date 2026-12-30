//! Log Viewer Android mobile backend.
//! Reuses the pure-Rust log, SFTP, archive, SQLite, PCAP, Telnet and Web Telnet
//! engines from the desktop crate without desktop-only dialogs or serial drivers.
#[allow(dead_code, unused_imports)]
#[path = "../../../src-tauri/src/archive.rs"]
mod archive;
#[allow(dead_code, unused_imports)]
#[path = "../../../src-tauri/src/log_core.rs"]
mod log_core;
#[allow(dead_code, unused_imports)]
#[path = "../../../src-tauri/src/pcap.rs"]
mod pcap;
#[allow(dead_code, unused_imports)]
#[path = "../../../src-tauri/src/sftp_ops.rs"]
mod sftp_ops;
#[allow(dead_code, unused_imports)]
#[path = "../../../src-tauri/src/sqlite_reader.rs"]
mod sqlite_reader;
#[allow(dead_code, unused_imports)]
#[path = "../../../src-tauri/src/telnet.rs"]
mod telnet;
#[allow(dead_code, unused_imports)]
#[path = "../../../src-tauri/src/web_telnet.rs"]
mod web_telnet;

mod settings;
mod ssh_mobile;
mod update;

use archive::{extract_archive, extract_local_archive, gunzip_to_file};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use chrono::Local;
use log_core::{build_index, read_filtered_page, read_page, search_file, LogIndex, SearchOptions};
use pcap::{is_capture_file, load_capture, CaptureData};
use serde_json::{json, Value};
use settings::{
    filename_pattern, posix_basename, posix_join, sanitize_filename, strip_vt_and_control,
};
use sftp_ops::{download_remote_to_file, sftp_list_dir, sftp_realpath, sftp_stat};
use sqlite_reader::{is_sqlite_file, read_sqlite};
use ssh_mobile::{connect_ssh_mobile, HostKeyHub, SshConnectConfig, SshMobileSession, SshShellSession};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, State};
use telnet::TelnetClient;
use web_telnet::{get_telnet_token, normalize_web_address, search_devices, web_login, WebLoginSession, WebTelnetClient};

const MAX_OPEN_DOCS: usize = 12;
const MAX_TERMINALS: usize = 8;
const MAX_LOCAL_UPLOAD_BYTES: usize = 64 * 1024 * 1024;
const MAX_TERM_CAPTURE_CHARS: usize = 1_500_000;

struct FilterState {
    token: String,
    positions: Arc<Vec<(usize, u64)>>,
}

struct MobileDocument {
    id: String,
    name: String,
    kind: String, // "log" | "pcap" | "sqlite"
    file: PathBuf,
    temp_owned: bool,
    remote_path: Option<String>,
    remote_origin: Option<String>,
    size: u64,
    index: Option<Arc<LogIndex>>,
    filter: Option<FilterState>,
    capture: Option<CaptureData>,
    cancel: Arc<AtomicBool>,
    follow_abort: Option<tokio::task::AbortHandle>,
}

impl MobileDocument {
    fn summary(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "kind": self.kind,
            "remote": self.remote_path.is_some(),
            "remotePath": self.remote_path,
            "origin": self.remote_origin,
            "size": self.size,
            "lines": self.index.as_ref().map(|i| i.lines).unwrap_or(0),
            "packetCount": self.capture.as_ref().map(|c| c.summary.packet_count),
            "following": self.follow_abort.is_some(),
        })
    }

    fn teardown(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        if let Some(h) = self.follow_abort.take() {
            h.abort();
        }
        self.index = None;
        self.filter = None;
        self.capture = None;
        if self.temp_owned {
            let _ = fs::remove_file(&self.file);
        }
    }
}

enum TermDriver {
    Ssh(SshShellSession),
    Telnet(TelnetClient),
    Web(WebTelnetClient),
}

struct MobileTerminal {
    protocol: String,
    title: String,
    driver: TermDriver,
    buffer: Arc<Mutex<String>>,
}

impl MobileTerminal {
    fn close(&self) {
        match &self.driver {
            TermDriver::Ssh(s) => s.close(),
            TermDriver::Telnet(t) => t.close(),
            TermDriver::Web(w) => w.close(),
        }
    }
}

struct MobileState {
    ssh: Mutex<Option<Arc<SshMobileSession>>>,
    ssh_cancel: Mutex<Option<Arc<AtomicBool>>>,
    host_keys: Arc<HostKeyHub>,
    known_hosts: Arc<Mutex<HashMap<String, String>>>,
    docs: Mutex<HashMap<String, Arc<Mutex<MobileDocument>>>>,
    terminals: Mutex<HashMap<String, Arc<MobileTerminal>>>,
    web_logins: Mutex<HashMap<String, WebLoginSession>>,
    search_cancel: Mutex<Option<Arc<AtomicBool>>>,
}

impl Default for MobileState {
    fn default() -> Self {
        Self {
            ssh: Mutex::new(None),
            ssh_cancel: Mutex::new(None),
            host_keys: Arc::new(HostKeyHub::default()),
            known_hosts: Arc::new(Mutex::new(HashMap::new())),
            docs: Mutex::new(HashMap::new()),
            terminals: Mutex::new(HashMap::new()),
            web_logins: Mutex::new(HashMap::new()),
            search_cancel: Mutex::new(None),
        }
    }
}

fn cache_dir(app: &AppHandle, sub: &str) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|_| "无法访问应用缓存目录".to_string())?
        .join(sub);
    fs::create_dir_all(&dir).map_err(|e| format!("创建缓存目录失败: {e}"))?;
    Ok(dir)
}

fn known_hosts_path(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|_| "无法访问应用数据目录".to_string())?;
    fs::create_dir_all(&dir).map_err(|e| format!("创建数据目录失败: {e}"))?;
    Ok(dir.join("known_hosts.json"))
}

fn is_archive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".zip")
        || lower.ends_with(".tgz")
        || lower.ends_with(".tar")
        || lower.ends_with(".tar.gz")
}

fn is_single_gz(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".gz") && !lower.ends_with(".tar.gz")
}

fn is_sqlite_ext(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let base = lower.strip_suffix(".gz").unwrap_or(&lower);
    base.ends_with(".sqlite")
        || base.ends_with(".sqlite3")
        || base.ends_with(".db")
        || base.ends_with(".db3")
        || base.ends_with(".s3db")
}

fn is_pcap_ext(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let base = lower.strip_suffix(".gz").unwrap_or(&lower);
    base.ends_with(".pcap") || base.ends_with(".pcapng") || base.ends_with(".cap")
}

fn emit_event(app: &AppHandle, payload: Value) {
    let _ = app.emit("lv-event", payload);
}

fn append_term_buffer(buf: &Arc<Mutex<String>>, chunk: &str) {
    let cleaned = strip_vt_and_control(chunk);
    if cleaned.is_empty() {
        return;
    }
    if let Ok(mut guard) = buf.lock() {
        guard.push_str(&cleaned);
        if guard.len() > MAX_TERM_CAPTURE_CHARS {
            let cut = guard.len() - MAX_TERM_CAPTURE_CHARS;
            let boundary = guard.ceil_char_boundary(cut);
            guard.drain(..boundary);
        }
    }
}

fn load_document_sync(
    id: String,
    name: String,
    file: PathBuf,
    temp_owned: bool,
    remote_path: Option<String>,
    remote_origin: Option<String>,
    cancel: Arc<AtomicBool>,
) -> Result<MobileDocument, String> {
    let size = fs::metadata(&file)
        .map_err(|e| format!("无法读取文件大小: {e}"))?
        .len();
    if is_pcap_ext(&name) || is_capture_file(&file) {
        let capture = load_capture(&file)?;
        return Ok(MobileDocument {
            id,
            name,
            kind: "pcap".to_string(),
            file,
            temp_owned,
            remote_path,
            remote_origin,
            size,
            index: None,
            filter: None,
            capture: Some(capture),
            cancel,
            follow_abort: None,
        });
    }
    if is_sqlite_ext(&name) || is_sqlite_file(&file) {
        return Ok(MobileDocument {
            id,
            name,
            kind: "sqlite".to_string(),
            file,
            temp_owned,
            remote_path,
            remote_origin,
            size,
            index: None,
            filter: None,
            capture: None,
            cancel,
            follow_abort: None,
        });
    }
    let idx = build_index(&file, &cancel, |_, _| {})?;
    Ok(MobileDocument {
        id,
        name,
        kind: "log".to_string(),
        file,
        temp_owned,
        remote_path,
        remote_origin,
        size: idx.size,
        index: Some(Arc::new(idx)),
        filter: None,
        capture: None,
        cancel,
        follow_abort: None,
    })
}

fn register_doc(state: &MobileState, doc: MobileDocument) -> Result<Value, String> {
    let summary = doc.summary();
    let id = doc.id.clone();
    let mut map = state.docs.lock().map_err(|_| "文档状态不可用")?;
    if map.len() >= MAX_OPEN_DOCS {
        return Err(format!("最多同时打开 {MAX_OPEN_DOCS} 个文档，请先关闭其他文档"));
    }
    map.insert(id, Arc::new(Mutex::new(doc)));
    Ok(summary)
}

#[tauri::command]
async fn ssh_connect(
    app: AppHandle,
    state: State<'_, MobileState>,
    config: SshConnectConfig,
) -> Result<Value, String> {
    // Cancel previous in-flight connect attempt and disconnect old session
    if let Some(prev_cancel) = state.ssh_cancel.lock().unwrap().take() {
        prev_cancel.store(true, Ordering::Relaxed);
    }
    state.host_keys.cancel_all();
    let old = state.ssh.lock().unwrap().take();
    if let Some(sess) = old {
        sess.close_all().await;
    }

    let cancel = Arc::new(AtomicBool::new(false));
    *state.ssh_cancel.lock().unwrap() = Some(Arc::clone(&cancel));

    let kh_path = known_hosts_path(&app)?;
    let app_emit = app.clone();
    let emit: ssh_mobile::EmitFn = Arc::new(move |val| emit_event(&app_emit, val));
    let app_close = app.clone();
    let on_close = Arc::new(move || {
        emit_event(
            &app_close,
            json!({ "type": "ssh-disconnected", "message": "SSH 连接已断开" }),
        );
    });

    let session = connect_ssh_mobile(
        &config,
        Arc::clone(&state.known_hosts),
        kh_path,
        Arc::clone(&state.host_keys),
        Arc::clone(&cancel),
        emit,
        on_close,
    )
    .await?;

    let home = sftp_realpath(&session.sftp, ".")
        .await
        .unwrap_or_else(|_| "/".to_string());
    let name = session.name.clone();
    let host = session.host.clone();
    let port = session.port;
    *state.ssh.lock().unwrap() = Some(Arc::new(session));

    Ok(json!({
        "name": name,
        "host": host,
        "port": port,
        "home": home,
    }))
}

#[tauri::command]
fn ssh_respond_host_key(
    state: State<'_, MobileState>,
    request_id: String,
    accepted: bool,
) -> bool {
    state.host_keys.respond(&request_id, accepted)
}

#[tauri::command]
async fn ssh_disconnect(app: AppHandle, state: State<'_, MobileState>) -> Result<(), String> {
    if let Some(c) = state.ssh_cancel.lock().unwrap().take() {
        c.store(true, Ordering::Relaxed);
    }
    state.host_keys.cancel_all();
    // Stop follow tasks on remote docs
    if let Ok(docs) = state.docs.lock() {
        for doc_arc in docs.values() {
            if let Ok(mut doc) = doc_arc.lock() {
                if doc.remote_path.is_some() {
                    if let Some(h) = doc.follow_abort.take() {
                        h.abort();
                    }
                }
            }
        }
    }
    // Close active SSH terminals
    let ssh_terms: Vec<Arc<MobileTerminal>> = {
        let mut terms = state.terminals.lock().unwrap();
        let ids: Vec<String> = terms
            .iter()
            .filter(|(_, t)| t.protocol == "ssh")
            .map(|(k, _)| k.clone())
            .collect();
        ids.into_iter().filter_map(|id| terms.remove(&id)).collect()
    };
    for t in ssh_terms {
        t.close();
    }
    let prev = state.ssh.lock().unwrap().take();
    if let Some(sess) = prev {
        sess.close_all().await;
    }
    emit_event(&app, json!({ "type": "ssh-disconnected", "message": "已断开" }));
    Ok(())
}

#[tauri::command]
async fn sftp_list(state: State<'_, MobileState>, directory: String) -> Result<Value, String> {
    let sess = state
        .ssh
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "请先连接 SSH 节点".to_string())?;
    sftp_list_dir(&sess.sftp, &directory).await
}

#[tauri::command]
async fn doc_open_remote(
    app: AppHandle,
    state: State<'_, MobileState>,
    remote_path: String,
) -> Result<Value, String> {
    let sess = state
        .ssh
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "请先连接 SSH 节点".to_string())?;
    let name = posix_basename(&remote_path);
    if is_archive_name(&name) {
        return Err("归档文件请点击「解压」后查看其中的文件".to_string());
    }
    let stat = sftp_stat(&sess.sftp, &remote_path).await?;
    if !stat.is_file {
        return Err("请选择普通文件".to_string());
    }

    let doc_id = uuid::Uuid::new_v4().to_string();
    let docs_root = cache_dir(&app, "lv-docs")?;
    let gzip = is_single_gz(&name);
    let safe_name = sanitize_filename(&name);
    let dl_path = docs_root.join(format!("{doc_id}_{safe_name}"));
    let cancel = Arc::new(AtomicBool::new(false));
    let app_prog = app.clone();
    let name_prog = name.clone();
    let total = stat.size;

    download_remote_to_file(
        &sess.sftp,
        &remote_path,
        0,
        total,
        &dl_path,
        false,
        &cancel,
        |done, _| {
            emit_event(
                &app_prog,
                json!({
                    "type": "doc-progress",
                    "name": name_prog,
                    "bytes": done,
                    "size": total,
                }),
            );
        },
    )
    .await?;

    let final_path = if gzip {
        let unpacked = docs_root.join(format!("{doc_id}.unpacked"));
        let dl_clone = dl_path.clone();
        let unp_clone = unpacked.clone();
        let c_clone = Arc::clone(&cancel);
        tokio::task::spawn_blocking(move || gunzip_to_file(&dl_clone, &unp_clone, &c_clone))
            .await
            .map_err(|e| e.to_string())??;
        let _ = fs::remove_file(&dl_path);
        unpacked
    } else {
        dl_path
    };

    let origin = Some(sess.name.clone());
    let rpath = Some(remote_path);
    let doc = tokio::task::spawn_blocking(move || {
        load_document_sync(doc_id, name, final_path, true, rpath, origin, cancel)
    })
    .await
    .map_err(|e| e.to_string())??;

    register_doc(state.inner(), doc)
}

#[tauri::command]
async fn doc_extract_remote(
    app: AppHandle,
    state: State<'_, MobileState>,
    remote_path: String,
) -> Result<Value, String> {
    let sess = state
        .ssh
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "请先连接 SSH 节点".to_string())?;
    let name = posix_basename(&remote_path);
    let stat = sftp_stat(&sess.sftp, &remote_path).await?;
    if !stat.is_file {
        return Err("请选择有效的归档文件".to_string());
    }
    let tmp_root = cache_dir(&app, "lv-tmp")?;
    let ext_root = cache_dir(&app, "lv-extracted")?;
    let stamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
    let safe = sanitize_filename(&name);
    let archive_file = tmp_root.join(format!("{stamp}_{safe}"));
    let cancel = Arc::new(AtomicBool::new(false));
    let app_prog = app.clone();
    let name_prog = name.clone();
    let total = stat.size;

    download_remote_to_file(
        &sess.sftp,
        &remote_path,
        0,
        total,
        &archive_file,
        false,
        &cancel,
        |done, _| {
            emit_event(
                &app_prog,
                json!({
                    "type": "doc-progress",
                    "name": name_prog,
                    "bytes": done,
                    "size": total,
                }),
            );
        },
    )
    .await?;

    let dest = ext_root.join(format!("{}_{}", stamp, sanitize_filename(name.trim_end_matches(".tar.gz").trim_end_matches(".zip").trim_end_matches(".tgz").trim_end_matches(".tar"))));
    let src_clone = archive_file.clone();
    let dest_clone = dest.clone();
    let name_clone = name.clone();
    let c_clone = Arc::clone(&cancel);
    let result = tokio::task::spawn_blocking(move || {
        if is_single_gz(&name_clone) {
            fs::create_dir_all(&dest_clone).map_err(|e| e.to_string())?;
            let out_name = name_clone
                .strip_suffix(".gz")
                .or_else(|| name_clone.strip_suffix(".GZ"))
                .unwrap_or(&name_clone);
            let out_file = dest_clone.join(sanitize_filename(out_name));
            gunzip_to_file(&src_clone, &out_file, &c_clone)?;
            Ok(vec![out_file.to_string_lossy().into_owned()])
        } else {
            let res = extract_archive(
                &src_clone,
                &dest_clone,
                &c_clone,
                |_, _| {},
                Some(&name_clone),
                true,
            )?;
            Ok::<Vec<String>, String>(res.paths)
        }
    })
    .await
    .map_err(|e| e.to_string())??;
    let _ = fs::remove_file(&archive_file);

    Ok(json!({
        "archive": name,
        "paths": result,
    }))
}

#[tauri::command]
async fn doc_open_local_base64(
    app: AppHandle,
    state: State<'_, MobileState>,
    name: String,
    data_base64: String,
) -> Result<Value, String> {
    let bytes = B64
        .decode(data_base64.trim())
        .map_err(|_| "文件内容解码失败".to_string())?;
    if bytes.len() > MAX_LOCAL_UPLOAD_BYTES {
        return Err("单次导入本机文件不能超过 64 MB".to_string());
    }
    let root = cache_dir(&app, "lv-local")?;
    let safe = sanitize_filename(&name);
    let stamp = Local::now().format("%H%M%S").to_string();
    let target = root.join(format!("{stamp}_{safe}"));
    fs::write(&target, &bytes).map_err(|e| format!("保存本机文件失败: {e}"))?;

    if is_archive_name(&name) {
        let ext_root = cache_dir(&app, "lv-extracted")?;
        let cancel = Arc::new(AtomicBool::new(false));
        let t_clone = target.clone();
        let res = tokio::task::spawn_blocking(move || {
            extract_local_archive(&t_clone, &ext_root, &cancel, |_, _| {})
        })
        .await
        .map_err(|e| e.to_string())??;
        return Ok(json!({
            "extracted": true,
            "archive": name,
            "paths": res.paths,
        }));
    }

    let doc_id = uuid::Uuid::new_v4().to_string();
    let final_path = if is_single_gz(&name) {
        let unpacked = root.join(format!("{doc_id}.unpacked"));
        let cancel = Arc::new(AtomicBool::new(false));
        let t_clone = target.clone();
        let u_clone = unpacked.clone();
        tokio::task::spawn_blocking(move || gunzip_to_file(&t_clone, &u_clone, &cancel))
            .await
            .map_err(|e| e.to_string())??;
        unpacked
    } else {
        target
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let doc = tokio::task::spawn_blocking(move || {
        load_document_sync(
            doc_id,
            name,
            final_path,
            false,
            None,
            Some("本机导入".to_string()),
            cancel,
        )
    })
    .await
    .map_err(|e| e.to_string())??;
    register_doc(state.inner(), doc)
}

fn collect_files_recursive(dir: &Path, out: &mut Vec<Value>, limit: usize) {
    if out.len() >= limit {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        if out.len() >= limit {
            break;
        }
        let p = entry.path();
        if p.is_dir() {
            collect_files_recursive(&p, out, limit);
        } else if p.is_file() {
            let Ok(meta) = fs::metadata(&p) else {
                continue;
            };
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            out.push(json!({
                "path": p.to_string_lossy(),
                "name": entry.file_name().to_string_lossy(),
                "size": meta.len(),
                "mtime": mtime,
            }));
        }
    }
}

#[tauri::command]
fn doc_list_cached(app: AppHandle) -> Result<Vec<Value>, String> {
    let mut items = Vec::new();
    for sub in ["lv-local", "lv-extracted", "lv-term-logs"] {
        if let Ok(dir) = cache_dir(&app, sub) {
            collect_files_recursive(&dir, &mut items, 200);
        }
    }
    items.sort_by(|a, b| {
        b.get("mtime")
            .and_then(|v| v.as_u64())
            .cmp(&a.get("mtime").and_then(|v| v.as_u64()))
    });
    Ok(items)
}

#[tauri::command]
async fn doc_open_cached(
    app: AppHandle,
    state: State<'_, MobileState>,
    path: String,
) -> Result<Value, String> {
    let candidate = PathBuf::from(&path)
        .canonicalize()
        .map_err(|_| "文件不存在或已清理".to_string())?;
    let base = app
        .path()
        .app_cache_dir()
        .map_err(|_| "无法访问缓存目录".to_string())?
        .canonicalize()
        .map_err(|_| "无法校验缓存路径".to_string())?;
    if !candidate.starts_with(&base) || !candidate.is_file() {
        return Err("仅允许打开应用缓存内的本地文件".to_string());
    }
    let name = candidate
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let doc_id = uuid::Uuid::new_v4().to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    let doc = tokio::task::spawn_blocking(move || {
        load_document_sync(
            doc_id,
            name,
            candidate,
            false,
            None,
            Some("本机缓存".to_string()),
            cancel,
        )
    })
    .await
    .map_err(|e| e.to_string())??;
    register_doc(state.inner(), doc)
}

#[tauri::command]
fn doc_clear_cache(app: AppHandle, state: State<'_, MobileState>) -> Result<u64, String> {
    // Close all open documents first so no file handles remain open
    if let Ok(mut docs) = state.docs.lock() {
        for (_, doc_arc) in docs.drain() {
            if let Ok(mut d) = doc_arc.lock() {
                d.teardown();
            }
        }
    }
    let mut freed = 0u64;
    for sub in ["lv-docs", "lv-tmp", "lv-local", "lv-extracted", "lv-term-logs"] {
        if let Ok(dir) = cache_dir(&app, sub) {
            if let Ok(rd) = fs::read_dir(&dir) {
                for entry in rd.flatten() {
                    let p = entry.path();
                    if let Ok(meta) = fs::metadata(&p) {
                        freed = freed.saturating_add(meta.len());
                    }
                    if p.is_dir() {
                        let _ = fs::remove_dir_all(&p);
                    } else {
                        let _ = fs::remove_file(&p);
                    }
                }
            }
        }
    }
    Ok(freed)
}

#[tauri::command]
fn doc_page(
    state: State<'_, MobileState>,
    id: String,
    start: usize,
    count: usize,
    filter_token: Option<String>,
) -> Result<Value, String> {
    let doc_arc = state
        .docs
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| "文档已关闭".to_string())?;
    let doc = doc_arc.lock().unwrap();
    let count = count.clamp(1, 500);
    if let Some(tok) = filter_token.filter(|s| !s.is_empty()) {
        if let Some(ref flt) = doc.filter {
            if flt.token == tok {
                let rows = read_filtered_page(&doc.file, &flt.positions, start, count)?;
                return Ok(json!({ "rows": rows, "total": flt.positions.len() }));
            }
        }
    }
    let idx = doc
        .index
        .as_ref()
        .ok_or_else(|| "当前文档不是文本日志".to_string())?;
    let rows = read_page(&doc.file, idx, start, count)?;
    Ok(json!({ "rows": rows, "total": idx.lines }))
}

#[tauri::command]
async fn doc_search(
    state: State<'_, MobileState>,
    id: String,
    query: String,
    regex: bool,
    case_sensitive: bool,
    filter_mode: bool,
) -> Result<Value, String> {
    if let Some(prev) = state.search_cancel.lock().unwrap().take() {
        prev.store(true, Ordering::Relaxed);
    }
    let cancel = Arc::new(AtomicBool::new(false));
    *state.search_cancel.lock().unwrap() = Some(Arc::clone(&cancel));

    let doc_arc = state
        .docs
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| "文档已关闭".to_string())?;
    let file = doc_arc.lock().unwrap().file.clone();
    let q_clone = query.clone();
    let c_clone = Arc::clone(&cancel);

    let out = tokio::task::spawn_blocking(move || {
        search_file(
            &file,
            &q_clone,
            &SearchOptions {
                regex,
                case_sensitive,
                collect_positions: filter_mode,
            },
            &c_clone,
            Some(Duration::from_secs(30)),
            |_| {},
        )
    })
    .await
    .map_err(|e| e.to_string())??;

    let filter_token = if filter_mode {
        let positions = Arc::new(out.positions.unwrap_or_default());
        let token = uuid::Uuid::new_v4().to_string();
        if let Ok(mut doc) = doc_arc.lock() {
            doc.filter = Some(FilterState {
                token: token.clone(),
                positions: Arc::clone(&positions),
            });
        }
        Some((token, positions.len()))
    } else {
        None
    };

    Ok(json!({
        "matches": out.matches.into_iter().take(500).collect::<Vec<_>>(),
        "count": out.count,
        "capped": out.capped,
        "filterToken": filter_token.as_ref().map(|(t, _)| t),
        "filterCount": filter_token.as_ref().map(|(_, n)| *n),
    }))
}

#[tauri::command]
fn doc_clear_filter(state: State<'_, MobileState>, id: String) {
    if let Some(doc_arc) = state.docs.lock().unwrap().get(&id).cloned() {
        if let Ok(mut d) = doc_arc.lock() {
            d.filter = None;
        }
    }
}

#[tauri::command]
async fn doc_follow(
    app: AppHandle,
    state: State<'_, MobileState>,
    id: String,
    enabled: bool,
) -> Result<bool, String> {
    let doc_arc = state
        .docs
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| "文档已关闭".to_string())?;

    {
        let mut doc = doc_arc.lock().unwrap();
        if let Some(h) = doc.follow_abort.take() {
            h.abort();
        }
        if !enabled {
            return Ok(false);
        }
        if doc.remote_path.is_none() || doc.kind != "log" {
            return Err("仅支持对远程文本日志开启实时跟踪".to_string());
        }
    }

    let sess = state
        .ssh
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "SSH 未连接，无法开启实时跟踪".to_string())?;

    let (remote_path, local_file, cancel) = {
        let doc = doc_arc.lock().unwrap();
        (
            doc.remote_path.clone().unwrap(),
            doc.file.clone(),
            Arc::clone(&doc.cancel),
        )
    };
    let doc_weak = Arc::downgrade(&doc_arc);
    let doc_id = id.clone();
    let app_loop = app.clone();

    let handle = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(2));
        loop {
            ticker.tick().await;
            let Some(doc_ref) = doc_weak.upgrade() else {
                break;
            };
            if cancel.load(Ordering::Relaxed) || !sess.connected_flag.load(Ordering::Relaxed) {
                break;
            }
            let current_size = fs::metadata(&local_file).map(|m| m.len()).unwrap_or(0);
            let Ok(stat) = sftp_stat(&sess.sftp, &remote_path).await else {
                continue;
            };
            if stat.size <= current_size {
                continue;
            }
            let end = stat.size.min(current_size.saturating_add(4 * 1024 * 1024));
            let Ok(chunk) =
                sftp_ops::read_remote_range(&sess.sftp, &remote_path, current_size, end, &cancel)
                    .await
            else {
                continue;
            };
            if chunk.is_empty() {
                continue;
            }
            let write_ok = OpenOptions::new()
                .append(true)
                .open(&local_file)
                .and_then(|mut f| f.write_all(&chunk));
            if write_ok.is_err() {
                continue;
            }
            let lf = local_file.clone();
            let c_clone = Arc::clone(&cancel);
            if let Ok(Ok(new_idx)) =
                tokio::task::spawn_blocking(move || build_index(&lf, &c_clone, |_, _| {})).await
            {
                let lines = new_idx.lines;
                let size = new_idx.size;
                if let Ok(mut d) = doc_ref.lock() {
                    d.size = size;
                    d.index = Some(Arc::new(new_idx));
                }
                emit_event(
                    &app_loop,
                    json!({
                        "type": "doc-updated",
                        "id": doc_id,
                        "lines": lines,
                        "size": size,
                    }),
                );
            }
        }
    });

    if let Ok(mut doc) = doc_arc.lock() {
        doc.follow_abort = Some(handle.abort_handle());
    }
    Ok(true)
}

#[tauri::command]
fn doc_sqlite_read(
    state: State<'_, MobileState>,
    id: String,
    table: Option<String>,
    offset: Option<i64>,
    search: Option<Value>,
) -> Result<Value, String> {
    let doc_arc = state
        .docs
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| "文档已关闭".to_string())?;
    let file = doc_arc.lock().unwrap().file.clone();
    read_sqlite(&file, table.as_deref(), offset.unwrap_or(0), search.as_ref())
}

#[tauri::command]
fn doc_pcap_read(
    state: State<'_, MobileState>,
    id: String,
    options: Option<Value>,
) -> Result<Value, String> {
    let doc_arc = state
        .docs
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| "文档已关闭".to_string())?;
    let mut doc = doc_arc.lock().unwrap();
    let cap = doc
        .capture
        .as_mut()
        .ok_or_else(|| "当前文档不是抓包文件".to_string())?;
    cap.query(&options.unwrap_or_else(|| json!({})))
}

#[tauri::command]
fn doc_pcap_detail(
    state: State<'_, MobileState>,
    id: String,
    number: usize,
) -> Result<Value, String> {
    let doc_arc = state
        .docs
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| "文档已关闭".to_string())?;
    let doc = doc_arc.lock().unwrap();
    let cap = doc
        .capture
        .as_ref()
        .ok_or_else(|| "当前文档不是抓包文件".to_string())?;
    cap.detail(number)
}

#[tauri::command]
fn doc_close(state: State<'_, MobileState>, id: String) {
    let removed = state.docs.lock().unwrap().remove(&id);
    if let Some(doc_arc) = removed {
        if let Ok(mut d) = doc_arc.lock() {
            d.teardown();
        }
    }
}

#[tauri::command]
fn doc_close_all(state: State<'_, MobileState>) {
    let mut map = state.docs.lock().unwrap();
    for (_, doc_arc) in map.drain() {
        if let Ok(mut d) = doc_arc.lock() {
            d.teardown();
        }
    }
}

#[tauri::command]
async fn sftp_search_files(
    state: State<'_, MobileState>,
    directory: String,
    pattern: String,
    query: String,
    regex: bool,
    case_sensitive: bool,
) -> Result<Value, String> {
    let sess = state
        .ssh
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "请先连接 SSH 节点".to_string())?;
    let pat = filename_pattern(&pattern)?;
    let listing = sftp_list_dir(&sess.sftp, &directory).await?;
    let dir_path = listing["path"].as_str().unwrap_or(&directory).to_string();
    let entries = listing["entries"].as_array().cloned().unwrap_or_default();
    let mut matches = Vec::new();
    let mut searched = 0usize;
    let cancel = Arc::new(AtomicBool::new(false));
    let tmp = std::env::temp_dir();

    for entry in entries.into_iter().take(40) {
        if entry["directory"].as_bool().unwrap_or(false) {
            continue;
        }
        let name = entry["name"].as_str().unwrap_or("");
        let size = entry["size"].as_u64().unwrap_or(0);
        if !pat.is_match(name) || size == 0 || size > 12 * 1024 * 1024 || is_archive_name(name) {
            continue;
        }
        let full = posix_join(&dir_path, name);
        let scratch = tmp.join(format!("lv-s-{}.tmp", uuid::Uuid::new_v4()));
        if download_remote_to_file(&sess.sftp, &full, 0, size, &scratch, false, &cancel, |_, _| {})
            .await
            .is_ok()
        {
            searched += 1;
            let q = query.clone();
            let sc = scratch.clone();
            let c_clone = Arc::clone(&cancel);
            if let Ok(Ok(res)) = tokio::task::spawn_blocking(move || {
                search_file(
                    &sc,
                    &q,
                    &SearchOptions {
                        regex,
                        case_sensitive,
                        collect_positions: false,
                    },
                    &c_clone,
                    Some(Duration::from_secs(20)),
                    |_| {},
                )
            })
            .await
            {
                for m in res.matches.into_iter().take(25) {
                    matches.push(json!({
                        "file": full,
                        "name": name,
                        "line": m.line,
                        "text": m.text,
                    }));
                }
            }
            let _ = fs::remove_file(&scratch);
        }
        if matches.len() >= 200 {
            break;
        }
    }

    Ok(json!({
        "searchedFiles": searched,
        "matches": matches,
    }))
}

// === Terminal Sessions ===

#[tauri::command]
async fn term_open_ssh(
    app: AppHandle,
    state: State<'_, MobileState>,
    title: Option<String>,
    cols: u32,
    rows: u32,
) -> Result<Value, String> {
    let sess = state
        .ssh
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "请先连接 SSH 节点".to_string())?;
    {
        if state.terminals.lock().unwrap().len() >= MAX_TERMINALS {
            return Err(format!("最多同时打开 {MAX_TERMINALS} 个终端会话"));
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    let label = title
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("SSH·{}", sess.name));
    let buffer = Arc::new(Mutex::new(String::new()));
    let buf_ref = Arc::clone(&buffer);
    let app_ref = app.clone();
    let id_ref = id.clone();

    let emit: ssh_mobile::EmitFn = Arc::new(move |mut val| {
        if val["type"] == "term-data" {
            if let Some(msg) = val["message"].as_str() {
                append_term_buffer(&buf_ref, msg);
            }
        }
        if let Some(map) = val.as_object_mut() {
            map.insert("termId".into(), json!(id_ref));
        }
        emit_event(&app_ref, val);
    });

    let shell = SshShellSession::open(Arc::clone(&sess.client), cols, rows, emit).await?;
    let term = Arc::new(MobileTerminal {
        protocol: "ssh".to_string(),
        title: label.clone(),
        driver: TermDriver::Ssh(shell),
        buffer,
    });
    state.terminals.lock().unwrap().insert(id.clone(), term);
    Ok(json!({ "id": id, "protocol": "ssh", "title": label }))
}

#[tauri::command]
async fn term_open_telnet(
    app: AppHandle,
    state: State<'_, MobileState>,
    host: String,
    port: u16,
    title: Option<String>,
) -> Result<Value, String> {
    if state.terminals.lock().unwrap().len() >= MAX_TERMINALS {
        return Err(format!("最多同时打开 {MAX_TERMINALS} 个终端会话"));
    }
    let id = uuid::Uuid::new_v4().to_string();
    let label = title
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("Telnet·{host}:{port}"));
    let buffer = Arc::new(Mutex::new(String::new()));
    let buf_ref = Arc::clone(&buffer);
    let app_ref = app.clone();
    let id_ref = id.clone();

    let emit: telnet::TelnetEmitFn = Arc::new(move |val| {
        let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let msg = val.get("message").and_then(|v| v.as_str()).unwrap_or("");
        if kind == "telnet-data" {
            append_term_buffer(&buf_ref, msg);
            emit_event(
                &app_ref,
                json!({ "type": "term-data", "termId": id_ref, "message": msg }),
            );
        } else if kind == "telnet-status" {
            let online = msg == "已连接";
            emit_event(
                &app_ref,
                json!({ "type": "term-status", "termId": id_ref, "online": online, "message": msg }),
            );
        }
    });

    let client = TelnetClient::new(emit);
    client.connect(&host, port).await?;
    let term = Arc::new(MobileTerminal {
        protocol: "telnet".to_string(),
        title: label.clone(),
        driver: TermDriver::Telnet(client),
        buffer,
    });
    state.terminals.lock().unwrap().insert(id.clone(), term);
    Ok(json!({ "id": id, "protocol": "telnet", "title": label }))
}

#[tauri::command]
async fn web_telnet_login_cmd(
    state: State<'_, MobileState>,
    address: String,
    username: String,
    password: String,
) -> Result<Value, String> {
    let base = normalize_web_address(&address)?;
    let session = web_login(&base, &username, &password).await?;
    let tenant = session.tenant_id.clone();
    state.web_logins.lock().unwrap().insert(base.clone(), session);
    Ok(json!({ "address": base, "tenantId": tenant }))
}

#[tauri::command]
async fn web_telnet_search_devices_cmd(
    state: State<'_, MobileState>,
    address: String,
    keyword: String,
) -> Result<Vec<Value>, String> {
    let base = normalize_web_address(&address)?;
    let login = state
        .web_logins
        .lock()
        .unwrap()
        .get(&base)
        .cloned()
        .ok_or_else(|| "请先登录该 Web Telnet 节点".to_string())?;
    search_devices(&base, &login, &keyword).await
}

#[tauri::command]
async fn term_open_web_telnet(
    app: AppHandle,
    state: State<'_, MobileState>,
    address: String,
    device: String,
    title: Option<String>,
) -> Result<Value, String> {
    if state.terminals.lock().unwrap().len() >= MAX_TERMINALS {
        return Err(format!("最多同时打开 {MAX_TERMINALS} 个终端会话"));
    }
    let base = normalize_web_address(&address)?;
    let login = state
        .web_logins
        .lock()
        .unwrap()
        .get(&base)
        .cloned()
        .ok_or_else(|| "请先登录该 Web Telnet 节点".to_string())?;
    let token = get_telnet_token(&base, &login).await?;

    let id = uuid::Uuid::new_v4().to_string();
    let label = title
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("Web·{device}"));
    let buffer = Arc::new(Mutex::new(String::new()));
    let buf_ref = Arc::clone(&buffer);
    let app_ref = app.clone();
    let id_ref = id.clone();

    let emit: telnet::TelnetEmitFn = Arc::new(move |val| {
        let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
        let msg = val.get("message").and_then(|v| v.as_str()).unwrap_or("");
        if kind == "telnet-data" {
            append_term_buffer(&buf_ref, msg);
            emit_event(
                &app_ref,
                json!({ "type": "term-data", "termId": id_ref, "message": msg }),
            );
        } else if kind == "telnet-status" {
            let online = msg == "已连接";
            emit_event(
                &app_ref,
                json!({
                    "type": "term-status",
                    "termId": id_ref,
                    "online": online,
                    "message": msg,
                    "connectionId": val.get("connectionId"),
                }),
            );
        } else if kind == "telnet-connection-log" || kind == "web-telnet-periodic-sent" {
            emit_event(
                &app_ref,
                json!({ "type": "term-notice", "termId": id_ref, "message": msg }),
            );
        }
    });

    let client = WebTelnetClient::new(emit);
    client.connect(&base, &device, &token).await?;
    let term = Arc::new(MobileTerminal {
        protocol: "web".to_string(),
        title: label.clone(),
        driver: TermDriver::Web(client),
        buffer,
    });
    state.terminals.lock().unwrap().insert(id.clone(), term);
    Ok(json!({ "id": id, "protocol": "web", "title": label }))
}

#[tauri::command]
fn term_write(state: State<'_, MobileState>, id: String, text: String) -> Result<(), String> {
    let term = state
        .terminals
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| "终端会话不存在或已关闭".to_string())?;
    match &term.driver {
        TermDriver::Ssh(s) => s.write(&text),
        TermDriver::Telnet(t) => t.write(&text),
        TermDriver::Web(w) => w.write(&text),
    }
}

#[tauri::command]
fn term_resize(state: State<'_, MobileState>, id: String, cols: u32, rows: u32) {
    if let Some(term) = state.terminals.lock().unwrap().get(&id).cloned() {
        if let TermDriver::Ssh(s) = &term.driver {
            s.resize(cols, rows);
        }
    }
}

#[tauri::command]
async fn term_set_keepalive(
    state: State<'_, MobileState>,
    id: String,
    enabled: bool,
    interval_secs: u64,
    payload: String,
) -> Result<(), String> {
    let term = state
        .terminals
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| "终端会话不存在".to_string())?;
    match &term.driver {
        TermDriver::Telnet(t) => {
            t.set_keepalive(enabled, interval_secs, payload.clone(), payload)
                .await
        }
        _ => Err("仅直连 Telnet 支持空闲保活配置".to_string()),
    }
}

#[tauri::command]
async fn term_set_web_periodic(
    state: State<'_, MobileState>,
    id: String,
    enabled: bool,
    connection_id: String,
) -> Result<(), String> {
    let term = state
        .terminals
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| "终端会话不存在".to_string())?;
    match &term.driver {
        TermDriver::Web(w) => w.set_periodic_send(enabled, &connection_id).await,
        _ => Err("仅 Web Telnet 支持 40 秒定时发送".to_string()),
    }
}

#[tauri::command]
fn term_save_output(
    app: AppHandle,
    state: State<'_, MobileState>,
    id: String,
) -> Result<Value, String> {
    let term = state
        .terminals
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .ok_or_else(|| "终端会话不存在".to_string())?;
    let content = term.buffer.lock().unwrap().clone();
    let dir = cache_dir(&app, "lv-term-logs")?;
    let stamp = Local::now().format("%Y%m%d_%H%M%S").to_string();
    let fname = format!("{}_{}.log", sanitize_filename(&term.title), stamp);
    let path = dir.join(&fname);
    let mut f = File::create(&path).map_err(|e| format!("保存终端日志失败: {e}"))?;
    f.write_all(content.as_bytes())
        .map_err(|e| format!("写入终端日志失败: {e}"))?;
    Ok(json!({
        "name": fname,
        "path": path.to_string_lossy(),
        "bytes": content.len(),
    }))
}

#[tauri::command]
fn term_close(state: State<'_, MobileState>, id: String) {
    if let Some(term) = state.terminals.lock().unwrap().remove(&id) {
        term.close();
    }
}

#[tauri::command]
fn term_close_all(state: State<'_, MobileState>) {
    let mut map = state.terminals.lock().unwrap();
    for (_, term) in map.drain() {
        term.close();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(MobileState::default())
        .manage(update::Updates::default())
        .invoke_handler(tauri::generate_handler![
            ssh_connect,
            ssh_respond_host_key,
            ssh_disconnect,
            sftp_list,
            sftp_search_files,
            doc_open_remote,
            doc_extract_remote,
            doc_open_local_base64,
            doc_list_cached,
            doc_open_cached,
            doc_clear_cache,
            doc_page,
            doc_search,
            doc_clear_filter,
            doc_follow,
            doc_sqlite_read,
            doc_pcap_read,
            doc_pcap_detail,
            doc_close,
            doc_close_all,
            term_open_ssh,
            term_open_telnet,
            web_telnet_login_cmd,
            web_telnet_search_devices_cmd,
            term_open_web_telnet,
            term_write,
            term_resize,
            term_set_keepalive,
            term_set_web_periodic,
            term_save_output,
            term_close,
            term_close_all,
            update::mobile_update,
            update::cancel_mobile_update,
        ])
        .run(tauri::generate_context!())
        .expect("failed to start LogViewerMobile");
}
