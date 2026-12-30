pub mod archive;
pub mod legacy_storage;
pub mod log_core;
pub mod pcap;
mod profile_nodes;
mod serial;
mod session_log;
pub mod settings;
pub mod sftp_ops;
pub mod sqlite_reader;
pub mod ssh_client;
pub mod state;
pub mod telnet;
pub mod terminal;
pub mod updater;
pub mod web_telnet;

use crate::archive::{extract_archive, extract_local_archive, gunzip_to_file};
use crate::log_core::{
    build_index, compile_search_regex, read_filtered_page, read_full_line, read_page, search_file,
    write_search_export, SearchOptions,
};
use crate::pcap::{is_capture_file, load_capture};
use crate::profile_nodes::{credential_key, previous_node, save_node, PasswordChanges};
use crate::settings::{
    archive_owner, credential_id, default_downloads_dir, download_path, extraction_path,
    filename_pattern, posix_basename, posix_dirname, posix_join, posix_normalize, source_identity,
    telnet_log_target_direct, telnet_log_target_web, terminal_log_target, validate_log_font,
    web_password_id, LocalCopy, LocalExtraction,
};
use crate::sftp_ops::{
    download_remote_to_file, read_remote_range, sftp_list_dir, sftp_realpath, sftp_stat,
    snapshot_command, source_changed, upload_files,
};
use crate::sqlite_reader::{is_sqlite_file, read_sqlite};
use crate::ssh_client::{connect_session, exec_command, ProgressFn};
use crate::state::{AppState, ConnectionOrigin, DocumentFilter, OpenDocument, SessionRuntime};
use crate::updater::open_in_os;
use crate::web_telnet::{get_telnet_token, normalize_web_address, search_devices, web_login};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use chrono::{Local, Utc};
use russh_sftp::client::SftpSession;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::{DialogExt, FilePath, MessageDialogButtons, MessageDialogKind};
use tokio::sync::oneshot;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

fn arg_str(args: &[Value], idx: usize) -> String {
    args.get(idx)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn arg_opt_str(args: &[Value], idx: usize) -> Option<String> {
    args.get(idx)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
}

fn arg_bool(args: &[Value], idx: usize, default: bool) -> bool {
    args.get(idx).and_then(|v| v.as_bool()).unwrap_or(default)
}

fn arg_u64(args: &[Value], idx: usize, default: u64) -> u64 {
    args.get(idx)
        .and_then(|v| v.as_u64().or_else(|| v.as_i64().map(|i| i.max(0) as u64)))
        .unwrap_or(default)
}

fn file_path_to_string(fp: FilePath) -> String {
    match fp {
        FilePath::Path(p) => p.to_string_lossy().into_owned(),
        FilePath::Url(u) => u
            .to_file_path()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| u.to_string()),
    }
}

async fn pick_single_file(
    app: &AppHandle,
    title: &str,
    filters: &[(&str, &[&str])],
) -> Option<String> {
    let mut builder = app.dialog().file().set_title(title);
    for (name, exts) in filters {
        builder = builder.add_filter(*name, exts);
    }
    let (tx, rx) = oneshot::channel();
    builder.pick_file(move |res| {
        let _ = tx.send(res.map(file_path_to_string));
    });
    rx.await.ok().flatten()
}

async fn pick_multiple_files(app: &AppHandle, title: &str) -> Option<Vec<String>> {
    let (tx, rx) = oneshot::channel();
    app.dialog().file().set_title(title).pick_files(move |res| {
        let _ = tx.send(res.map(|list| list.into_iter().map(file_path_to_string).collect()));
    });
    rx.await.ok().flatten()
}

async fn pick_folder(app: &AppHandle, title: &str, default_dir: Option<&str>) -> Option<String> {
    let mut builder = app.dialog().file().set_title(title);
    if let Some(dir) = default_dir {
        let p = PathBuf::from(dir);
        if p.exists() {
            builder = builder.set_directory(p);
        }
    }
    let (tx, rx) = oneshot::channel();
    builder.pick_folder(move |res| {
        let _ = tx.send(res.map(file_path_to_string));
    });
    rx.await.ok().flatten()
}

async fn pick_save_file(
    app: &AppHandle,
    title: &str,
    default_dir: &Path,
    default_name: &str,
    filters: &[(&str, &[&str])],
) -> Option<String> {
    let mut builder = app
        .dialog()
        .file()
        .set_title(title)
        .set_file_name(default_name);
    if default_dir.exists() {
        builder = builder.set_directory(default_dir);
    }
    for (name, exts) in filters {
        builder = builder.add_filter(*name, exts);
    }
    let (tx, rx) = oneshot::channel();
    builder.save_file(move |res| {
        let _ = tx.send(res.map(file_path_to_string));
    });
    rx.await.ok().flatten()
}

async fn confirm_dialog(app: &AppHandle, title: &str, detail: &str, ok_label: &str) -> bool {
    let (tx, rx) = oneshot::channel();
    app.dialog()
        .message(detail)
        .title(title)
        .kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom(
            ok_label.to_string(),
            "取消".to_string(),
        ))
        .show(move |accepted| {
            let _ = tx.send(accepted);
        });
    rx.await.unwrap_or(false)
}

fn is_archive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".zip")
        || lower.ends_with(".tgz")
        || lower.ends_with(".tar")
        || lower.ends_with(".tar.gz")
}

fn is_extractable_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".gz")
        || lower.ends_with(".zip")
        || lower.ends_with(".tgz")
        || lower.ends_with(".tar")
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

fn sort_extracted_paths(paths: &mut [String]) {
    paths.sort_by(|a, b| {
        let a_log = a.to_ascii_lowercase().ends_with(".log")
            || a.to_ascii_lowercase().ends_with(".txt");
        let b_log = b.to_ascii_lowercase().ends_with(".log")
            || b.to_ascii_lowercase().ends_with(".txt");
        b_log.cmp(&a_log).then_with(|| a.cmp(b))
    });
}

fn sha256_file_prefix(path: &Path, len: usize) -> Result<String, String> {
    if len == 0 {
        return Ok(String::new());
    }
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; len];
    let n = f.read(&mut buf).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    h.update(&buf[..n]);
    Ok(hex::encode(h.finalize()))
}

async fn sha256_remote_prefix(
    sftp: &SftpSession,
    remote: &str,
    len: usize,
    cancel: &AtomicBool,
) -> Result<String, String> {
    if len == 0 {
        return Ok(String::new());
    }
    let bytes = read_remote_range(sftp, remote, 0, len as u64, cancel).await?;
    let mut h = Sha256::new();
    h.update(&bytes);
    Ok(hex::encode(h.finalize()))
}

fn doc_summary(state: &AppState, session: &SessionRuntime, doc: &OpenDocument) -> Value {
    let cfg = state.config.lock().unwrap();
    let copy_origin = cfg
        .local_copies
        .iter()
        .find(|item| item.paths.iter().any(|p| p == &doc.name))
        .and_then(|item| item.origin.clone().or_else(|| Some(item.owner.clone())));
    let archive = cfg
        .local_extractions
        .iter()
        .find(|item| item.paths.iter().any(|p| p == &doc.name))
        .map(|item| item.source.clone());
    let origin = if doc.remote.is_some() {
        doc.origin.clone().or_else(|| {
            session
                .connection_origin
                .lock()
                .unwrap()
                .as_ref()
                .map(|o| o.label.clone())
        })
    } else {
        copy_origin
    };
    let bookmarks = cfg
        .bookmarks
        .get(&doc.bookmark_key)
        .cloned()
        .unwrap_or_default();
    let ready = doc.index.is_some() || doc.sqlite_ready || doc.capture_ready;
    let lines = doc.index.as_ref().map(|i| i.lines).unwrap_or(0);
    let packet_count = doc.capture_data.as_ref().map(|c| c.summary.packet_count);

    let mut map = Map::new();
    map.insert("id".into(), json!(doc.id));
    map.insert("name".into(), json!(doc.name));
    if let Some(o) = origin {
        map.insert("origin".into(), json!(o));
    }
    if let Some(a) = archive {
        map.insert("archive".into(), json!(a));
    }
    map.insert("remote".into(), json!(doc.remote.is_some()));
    map.insert("compressed".into(), json!(doc.gzip));
    map.insert("size".into(), json!(doc.size));
    if let Some(ref k) = doc.document_kind {
        map.insert("documentKind".into(), json!(k));
    }
    map.insert("ready".into(), json!(ready));
    if let Some(pc) = packet_count {
        map.insert("packetCount".into(), json!(pc));
    }
    map.insert("lines".into(), json!(lines));
    map.insert("bookmarkKey".into(), json!(doc.bookmark_key));
    map.insert("bookmarks".into(), json!(bookmarks));
    Value::Object(map)
}

fn authorized_local_path(session: &SessionRuntime, file: &str) -> Result<(PathBuf, PathBuf), String> {
    let resolved = fs::canonicalize(file).map_err(|e| format!("无法访问本地路径: {e}"))?;
    let roots = session.local_roots.lock().unwrap();
    let root = roots
        .iter()
        .find(|r| resolved.starts_with(r))
        .cloned()
        .ok_or_else(|| "请先通过“打开本地文件/文件夹”选择该目录".to_string())?;
    Ok((resolved, root))
}

fn list_local_directory(session: &SessionRuntime, directory: &str) -> Result<Value, String> {
    let (resolved, root) = authorized_local_path(session, directory)?;
    let rd = fs::read_dir(&resolved).map_err(|e| format!("无法读取本地目录: {e}"))?;
    let mut entries: Vec<(bool, String, u64, f64)> = Vec::new();
    for item in rd.flatten() {
        let Ok(ft) = item.file_type() else { continue };
        if !ft.is_file() && !ft.is_dir() {
            continue;
        }
        let p = item.path();
        let Ok(meta) = fs::metadata(&p) else { continue };
        if ft.is_file() {
            session
                .extracted_files
                .lock()
                .unwrap()
                .insert(p.to_string_lossy().into_owned());
        }
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        entries.push((
            ft.is_dir(),
            item.file_name().to_string_lossy().into_owned(),
            meta.len(),
            mtime,
        ));
    }
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let json_entries: Vec<Value> = entries
        .into_iter()
        .map(|(directory, name, size, mtime)| {
            json!({
                "name": name,
                "directory": directory,
                "size": size,
                "mtime": mtime,
            })
        })
        .collect();
    Ok(json!({
        "path": resolved.to_string_lossy(),
        "root": root.to_string_lossy(),
        "entries": json_entries,
    }))
}

fn remember_local(
    state: &AppState,
    app: &AppHandle,
    session: &SessionRuntime,
    remote: Option<&str>,
    paths: &[String],
    owner: Option<&str>,
) -> Result<(), String> {
    {
        let mut ext = session.extracted_files.lock().unwrap();
        for f in paths {
            ext.insert(f.clone());
        }
    }
    {
        let mut cfg = state.config.lock().unwrap();
        if let Some(remote_path) = remote {
            let owner_str = owner
                .map(String::from)
                .unwrap_or_else(|| session.connection_name.lock().unwrap().clone());
            let origin = session
                .connection_origin
                .lock()
                .unwrap()
                .as_ref()
                .filter(|o| o.owner == owner_str)
                .map(|o| o.label.clone())
                .or_else(|| Some(owner_str.clone()));
            cfg.local_copies
                .retain(|item| !(item.owner == owner_str && item.remote == remote_path));
            cfg.local_copies.push(LocalCopy {
                owner: owner_str,
                origin,
                remote: remote_path.to_string(),
                paths: paths.to_vec(),
            });
        }
        cfg.last_local_paths = paths.to_vec();
        cfg.save(&state.config_path)?;
    }
    state.emit_session(app, &session.id, json!({ "type": "local-files-changed" }));
    Ok(())
}

fn register_local_extraction(state: &AppState, source: &str, paths: &[String]) {
    let mut cfg = state.config.lock().unwrap();
    cfg.local_extractions
        .retain(|item| !item.paths.iter().any(|p| paths.contains(p)));
    cfg.local_extractions.push(LocalExtraction {
        source: source.to_string(),
        paths: paths.to_vec(),
    });
    if cfg.local_extractions.len() > 1000 {
        let excess = cfg.local_extractions.len() - 1000;
        cfg.local_extractions.drain(0..excess);
    }
}

async fn resolve_named_jump(state: &AppState, mut profile: Value) -> Result<Value, String> {
    let jump_name = profile
        .get("jumpName")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if jump_name.is_empty() {
        return Ok(profile);
    }
    let saved = {
        let cfg = state.config.lock().unwrap();
        cfg.jump_profiles
            .iter()
            .find(|item| item.get("name").and_then(|v| v.as_str()) == Some(jump_name.as_str()))
            .cloned()
    };
    let Some(mut saved_jump) = saved else {
        let enabled = profile
            .get("jump")
            .and_then(|j| j.get("enabled"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if enabled {
            return Err("已保存的跳板机不存在，请重新选择".to_string());
        }
        return Ok(profile);
    };
    let current = profile.get("jump").cloned();
    let enabled = current
        .as_ref()
        .and_then(|c| c.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let same_endpoint = current.as_ref().is_some_and(|c| {
        c.get("host").and_then(|v| v.as_str()) == saved_jump.get("host").and_then(|v| v.as_str())
            && c.get("port").and_then(|v| v.as_u64()).unwrap_or(22)
                == saved_jump.get("port").and_then(|v| v.as_u64()).unwrap_or(22)
            && c.get("username").and_then(|v| v.as_str())
                == saved_jump.get("username").and_then(|v| v.as_str())
            && c.get("auth").and_then(|v| v.as_str())
                == saved_jump.get("auth").and_then(|v| v.as_str())
    });
    let entered_pw = if same_endpoint {
        current
            .as_ref()
            .and_then(|c| c.get("password"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
    } else {
        None
    };
    let password = if let Some(ep) = entered_pw {
        ep
    } else if saved_jump
        .get("hasPassword")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        let id = credential_key(&saved_jump, Some(format!("saved-jump:{jump_name}")));
        state.credentials.get(&id).await?
    } else {
        String::new()
    };
    let passphrase = current
        .as_ref()
        .and_then(|c| c.get("passphrase"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    if let Some(map) = saved_jump.as_object_mut() {
        map.insert("enabled".into(), json!(enabled));
        map.insert("password".into(), json!(password));
        map.insert("passphrase".into(), json!(passphrase));
    }
    if let Some(pmap) = profile.as_object_mut() {
        pmap.insert("jump".into(), saved_jump);
    }
    Ok(profile)
}

async fn disconnect_session(
    state: &AppState,
    app: &AppHandle,
    session: &SessionRuntime,
    release_port: bool,
) -> Result<Option<Value>, String> {
    session.ssh_terminal.close();
    if let Some(c) = session.batch_search_cancel.lock().unwrap().take() {
        c.store(true, Ordering::Relaxed);
    }
    session.close_document(&state.cache_root);
    {
        let tasks = session.tasks.lock().unwrap();
        for c in tasks.values() {
            c.store(true, Ordering::Relaxed);
        }
    }
    if let Some(attempt) = session.ssh_attempt_cancel.lock().unwrap().take() {
        attempt.store(true, Ordering::Relaxed);
    }
    let prev = session.ssh.lock().unwrap().take();
    *session.connection_host.lock().unwrap() = String::new();

    if let Some(handle) = prev {
        // A Telnet file browser borrows the SSH route, never the reverse tunnel itself.
        if release_port && !handle.telnet_files {
            let sid = session.id.clone();
            let app_clone = app.clone();
            let report: ProgressFn = Arc::new(move |msg| {
                let _ = app_clone.emit(
                    "viewer-event",
                    json!({ "type": "connection-progress", "message": msg, "sessionId": sid }),
                );
            });
            let res = handle.release_jump_port(report).await;
            handle.close_all().await;
            return res.map(Some);
        }
        handle.close_all().await;
    }
    Ok(None)
}

async fn index_document_bg(
    state: Arc<AppState>,
    app: AppHandle,
    session: Arc<SessionRuntime>,
    doc_arc: Arc<Mutex<OpenDocument>>,
) {
    let (doc_id, doc_file, doc_name, initial_kind, cancel) = {
        let d = doc_arc.lock().unwrap();
        (
            d.id.clone(),
            d.file.clone(),
            d.name.clone(),
            d.document_kind.clone(),
            Arc::clone(&d.cancel),
        )
    };

    let is_still_current = || {
        session
            .document
            .lock()
            .unwrap()
            .as_ref()
            .map(|cur| Arc::ptr_eq(cur, &doc_arc))
            .unwrap_or(false)
    };

    if initial_kind.as_deref() == Some("pcap") || is_capture_file(&doc_file) {
        let file_clone = doc_file.clone();
        let loaded = tokio::task::spawn_blocking(move || load_capture(&file_clone)).await;
        if !is_still_current() || cancel.load(Ordering::Relaxed) {
            return;
        }
        match loaded {
            Ok(Ok(capture)) => {
                let size = fs::metadata(&doc_file).map(|m| m.len()).unwrap_or(0);
                let payload = {
                    let mut d = doc_arc.lock().unwrap();
                    d.document_kind = Some("pcap".to_string());
                    d.capture_ready = true;
                    d.capture_data = Some(capture);
                    d.size = size;
                    let mut s = doc_summary(&state, &session, &d);
                    if let Some(m) = s.as_object_mut() {
                        m.insert("type".into(), json!("ready"));
                    }
                    s
                };
                state.emit_session(&app, &session.id, payload);
            }
            Ok(Err(err)) => {
                state.emit_session(
                    &app,
                    &session.id,
                    json!({ "type": "document-error", "id": doc_id, "error": err }),
                );
            }
            Err(err) => {
                state.emit_session(
                    &app,
                    &session.id,
                    json!({ "type": "document-error", "id": doc_id, "error": err.to_string() }),
                );
            }
        }
        return;
    }

    if is_sqlite_file(&doc_file) || is_sqlite_ext(&doc_name) {
        if !is_still_current() || cancel.load(Ordering::Relaxed) {
            return;
        }
        let size = fs::metadata(&doc_file).map(|m| m.len()).unwrap_or(0);
        let payload = {
            let mut d = doc_arc.lock().unwrap();
            d.document_kind = Some("sqlite".to_string());
            d.sqlite_ready = true;
            d.size = size;
            let mut s = doc_summary(&state, &session, &d);
            if let Some(m) = s.as_object_mut() {
                m.insert("type".into(), json!("ready"));
            }
            s
        };
        state.emit_session(&app, &session.id, payload);
        return;
    }

    let file_clone = doc_file.clone();
    let cancel_clone = Arc::clone(&cancel);
    let app_prog = app.clone();
    let sid_prog = session.id.clone();
    let did_prog = doc_id.clone();
    let idx_res = tokio::task::spawn_blocking(move || {
        build_index(&file_clone, &cancel_clone, |bytes, size| {
            let _ = app_prog.emit(
                "viewer-event",
                json!({
                    "type": "index-progress",
                    "id": did_prog,
                    "bytes": bytes,
                    "size": size,
                    "sessionId": sid_prog,
                }),
            );
        })
    })
    .await;

    if !is_still_current() || cancel.load(Ordering::Relaxed) {
        return;
    }

    match idx_res {
        Ok(Ok(index)) => {
            let payload = {
                let mut d = doc_arc.lock().unwrap();
                d.size = index.size;
                d.index = Some(Arc::new(index));
                let mut s = doc_summary(&state, &session, &d);
                if let Some(m) = s.as_object_mut() {
                    m.insert("type".into(), json!("ready"));
                }
                s
            };
            state.emit_session(&app, &session.id, payload);
        }
        Ok(Err(err)) => {
            state.emit_session(
                &app,
                &session.id,
                json!({ "type": "document-error", "id": doc_id, "error": err }),
            );
        }
        Err(err) => {
            state.emit_session(
                &app,
                &session.id,
                json!({ "type": "document-error", "id": doc_id, "error": err.to_string() }),
            );
        }
    }
}

async fn open_file(
    state: Arc<AppState>,
    app: AppHandle,
    session: Arc<SessionRuntime>,
    remote_path: Option<String>,
    local_path: Option<PathBuf>,
    remote_source_session: Option<Arc<SessionRuntime>>,
) -> Result<Value, String> {
    session.close_document(&state.cache_root);
    let is_remote = remote_path.is_some();
    let source = match (&remote_path, &local_path) {
        (Some(r), _) => r.clone(),
        (None, Some(l)) => l.to_string_lossy().into_owned(),
        (None, None) => return Err("未指定文件".to_string()),
    };

    if is_archive_name(&source) {
        return Err("请使用“解压”按钮处理归档，然后打开其中的日志".to_string());
    }
    let gzip = is_single_gz(&source);

    let (remote_sftp, remote_origin, remote_conn_name, remote_sid) = if is_remote {
        let src_rt = remote_source_session.as_ref().unwrap_or(&session);
        let ssh_opt = src_rt.ssh.lock().unwrap().clone();
        let sftp = if let Some(h) = ssh_opt {
            h.sftp.clone()
        } else {
            src_rt
                .document
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|d| d.lock().unwrap().remote_sftp.clone())
                .ok_or_else(|| "请先连接 SSH".to_string())?
        };
        let orig = src_rt
            .connection_origin
            .lock()
            .unwrap()
            .as_ref()
            .map(|o| o.label.clone());
        let cname = src_rt.connection_name.lock().unwrap().clone();
        (Some(sftp), orig, cname, Some(src_rt.id.clone()))
    } else {
        (None, None, String::new(), None)
    };

    let (size, mtime) = if let Some(ref sftp) = remote_sftp {
        let attrs = sftp_stat(sftp, &source).await?;
        if !attrs.is_file {
            return Err("请选择普通文件".to_string());
        }
        (attrs.size, attrs.mtime as f64)
    } else {
        let p = local_path.as_ref().unwrap();
        let meta = fs::metadata(p).map_err(|e| format!("无法读取本地文件: {e}"))?;
        if !meta.is_file() {
            return Err("请选择普通文件".to_string());
        }
        let mt = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs_f64() * 1000.0)
            .unwrap_or(0.0);
        (meta.len(), mt)
    };

    let doc_id = uuid::Uuid::new_v4().to_string();
    let doc_file = if is_remote || gzip {
        state.cache_root.join(format!("{doc_id}.log"))
    } else {
        local_path.clone().unwrap()
    };
    let doc_kind = if is_pcap_ext(&source)
        || (!is_remote && !gzip && is_capture_file(local_path.as_ref().unwrap()))
    {
        Some("pcap".to_string())
    } else {
        None
    };

    if session.closing.load(Ordering::Relaxed) {
        return Err("日志标签页已关闭".to_string());
    }

    let prefix_len = (size as usize).min(256);
    let cancel = Arc::new(AtomicBool::new(false));
    let prefix_hash = if !gzip && prefix_len > 0 {
        if let Some(ref sftp) = remote_sftp {
            sha256_remote_prefix(sftp, &source, prefix_len, &cancel).await?
        } else {
            sha256_file_prefix(local_path.as_ref().unwrap(), prefix_len)?
        }
    } else {
        String::new()
    };

    let mut preview: Vec<String> = Vec::new();
    if !gzip && size > 0 && doc_kind.as_deref() != Some("pcap") {
        let preview_end = size.min(256 * 1024);
        let mut raw = if let Some(ref sftp) = remote_sftp {
            read_remote_range(sftp, &source, 0, preview_end, &cancel).await?
        } else {
            let mut f = File::open(local_path.as_ref().unwrap())
                .map_err(|e| format!("无法读取本地文件: {e}"))?;
            let mut buf = vec![0u8; preview_end as usize];
            let n = f.read(&mut buf).map_err(|e| format!("读取预览失败: {e}"))?;
            buf.truncate(n);
            buf
        };
        if preview_end < size {
            if let Some(pos) = raw.iter().rposition(|&b| b == b'\n') {
                raw.truncate(pos + 1);
            } else {
                raw.clear();
            }
        }
        let text = String::from_utf8_lossy(&raw);
        let mut lines: Vec<String> = text
            .split('\n')
            .map(|l| l.trim_end_matches('\r').to_string())
            .collect();
        if lines.last().map(String::is_empty).unwrap_or(false) {
            lines.pop();
        }
        lines.truncate(2000);
        preview = lines;
    }

    let bookmark_key = format!(
        "{}:{source}:{size}:{mtime}",
        if is_remote {
            remote_conn_name.as_str()
        } else {
            "local"
        }
    );

    let doc = OpenDocument {
        id: doc_id.clone(),
        name: source.clone(),
        file: doc_file.clone(),
        remote: remote_path.clone(),
        remote_sftp: remote_sftp.clone(),
        remote_session_id: remote_sid,
        origin: remote_origin,
        gzip,
        size,
        source_size: size,
        mtime,
        prefix_length: prefix_len,
        prefix_hash,
        bookmark_key,
        document_kind: doc_kind,
        index: None,
        filter: None,
        sqlite_ready: false,
        capture_ready: false,
        capture_data: None,
        cancel: Arc::clone(&cancel),
        search_cancel: None,
    };

    let mut ret = doc_summary(&state, &session, &doc);
    if let Some(m) = ret.as_object_mut() {
        m.insert("preview".into(), json!(preview));
    }

    let doc_arc = Arc::new(Mutex::new(doc));
    *session.document.lock().unwrap() = Some(Arc::clone(&doc_arc));

    // Spawn background cache + gunzip + index
    let state_bg = Arc::clone(&state);
    let app_bg = app.clone();
    let session_bg = Arc::clone(&session);
    let doc_bg = Arc::clone(&doc_arc);
    let local_src = local_path.clone();

    tokio::spawn(async move {
        let work: Result<(), String> = async {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            if is_remote || gzip {
                let raw_file = if gzip {
                    state_bg.cache_root.join(format!("{doc_id}.gz"))
                } else {
                    doc_file.clone()
                };
                if let Some(ref sftp) = remote_sftp {
                    let app_p = app_bg.clone();
                    let sid_p = session_bg.id.clone();
                    let did_p = doc_id.clone();
                    download_remote_to_file(
                        sftp,
                        &source,
                        0,
                        size,
                        &raw_file,
                        false,
                        &cancel,
                        |bytes, total| {
                            let _ = app_p.emit(
                                "viewer-event",
                                json!({
                                    "type": "cache-progress",
                                    "id": did_p,
                                    "bytes": bytes,
                                    "size": total,
                                    "sessionId": sid_p,
                                }),
                            );
                        },
                    )
                    .await?;
                } else if let Some(ref lp) = local_src {
                    fs::copy(lp, &raw_file).map_err(|e| format!("复制缓存失败: {e}"))?;
                }

                if gzip {
                    let raw_c = raw_file.clone();
                    let dst_c = doc_file.clone();
                    let cancel_c = Arc::clone(&cancel);
                    let gunzip_res =
                        tokio::task::spawn_blocking(move || gunzip_to_file(&raw_c, &dst_c, &cancel_c))
                            .await
                            .map_err(|e| e.to_string())?;
                    let _ = fs::remove_file(&raw_file);
                    gunzip_res?;
                }

                if let Some(ref sftp) = remote_sftp {
                    let now = sftp_stat(sftp, &source).await?;
                    if now.size < size || (now.size == size && (now.mtime as f64) != mtime) {
                        return Err("缓存过程中远程文件被修改，请重新打开".to_string());
                    }
                }
            }
            index_document_bg(
                Arc::clone(&state_bg),
                app_bg.clone(),
                Arc::clone(&session_bg),
                Arc::clone(&doc_bg),
            )
            .await;
            Ok(())
        }
        .await;

        if let Err(err) = work {
            let still = session_bg
                .document
                .lock()
                .unwrap()
                .as_ref()
                .map(|c| Arc::ptr_eq(c, &doc_bg))
                .unwrap_or(false);
            if still && !cancel.load(Ordering::Relaxed) {
                state_bg.emit_session(
                    &app_bg,
                    &session_bg.id,
                    json!({ "type": "document-error", "id": doc_id, "error": err }),
                );
            }
        }
    });

    Ok(ret)
}

async fn download_into(
    state: &AppState,
    app: &AppHandle,
    session: &SessionRuntime,
    remote_file: &str,
    download_root: &Path,
    cancel: &AtomicBool,
    mut report: impl FnMut(Value),
) -> Result<Value, String> {
    let ssh = session
        .ssh
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "请先连接 SSH".to_string())?;
    let owner = session.connection_name.lock().unwrap().clone();
    let origin = session
        .connection_origin
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "请先连接 SSH".to_string())?;

    let attrs = sftp_stat(&ssh.sftp, remote_file).await?;
    let compressed_source = is_extractable_name(remote_file);
    let archive_suffix = if compressed_source { "" } else { ".gz" };
    let now = Local::now();
    let mut destination = download_path(
        download_root,
        &origin.host,
        &format!("{remote_file}{archive_suffix}"),
        now,
        "",
    );
    let folder = destination
        .parent()
        .ok_or_else(|| "下载路径无效".to_string())?;
    fs::create_dir_all(folder).map_err(|e| format!("创建下载目录失败: {e}"))?;

    let temporary = folder.join(format!(".part-{}", uuid::Uuid::new_v4()));
    let remote_archive = if compressed_source {
        None
    } else {
        Some(format!("/tmp/ssh-log-viewer-{}.gz", uuid::Uuid::new_v4()))
    };

    let prefix_len = (attrs.size as usize).min(65536);
    let work: Result<Value, String> = (async {
        let before_prefix = if remote_archive.is_some() {
            Some(sha256_remote_prefix(&ssh.sftp, remote_file, prefix_len, cancel).await?)
        } else {
            None
        };
        if let Some(ref rarch) = remote_archive {
            report(json!({ "phase": "远程压缩", "bytes": 0 }));
            let cmd = snapshot_command(remote_file, rarch, attrs.size);
            let (code, _out, err) = exec_command(&ssh.client, &cmd, Some(cancel)).await?;
            if code != 0 {
                return Err(format!("远程压缩失败：{}", err.trim()));
            }
        }
        let source = remote_archive.as_deref().unwrap_or(remote_file);
        let transfer_attrs = sftp_stat(&ssh.sftp, source).await?;
        let copied = download_remote_to_file(
            &ssh.sftp,
            source,
            0,
            transfer_attrs.size,
            &temporary,
            false,
            cancel,
            |bytes, size| {
                report(json!({ "phase": "下载", "bytes": bytes, "size": size }));
            },
        )
        .await?;
        let after = sftp_stat(&ssh.sftp, remote_file).await?;
        if cancel.load(Ordering::Relaxed) {
            return Err("操作已取消".to_string());
        }
        if copied != transfer_attrs.size || source_changed(&attrs, &after, !compressed_source) {
            return Err("远程文件被截断或覆盖，请重新下载".to_string());
        }
        if let Some(ref expected_fp) = before_prefix {
            let after_fp =
                sha256_remote_prefix(&ssh.sftp, remote_file, prefix_len, cancel).await?;
            if &after_fp != expected_fp {
                return Err("远程文件开头已改变，可能发生日志轮转，请重新下载".to_string());
            }
        }

        if destination.exists() {
            let suffix = &uuid::Uuid::new_v4().to_string()[..8];
            destination = download_path(
                download_root,
                &origin.host,
                &format!("{remote_file}{archive_suffix}"),
                now,
                suffix,
            );
        }
        fs::copy(&temporary, &destination).map_err(|e| format!("保存下载文件失败: {e}"))?;
        let dst_str = destination.to_string_lossy().into_owned();
        let final_size = fs::metadata(&destination).map(|m| m.len()).unwrap_or(copied);
        remember_local(
            state,
            app,
            session,
            Some(remote_file),
            std::slice::from_ref(&dst_str),
            Some(&owner),
        )?;
        Ok(json!({
            "destination": dst_str,
            "bytes": final_size,
            "origin": origin.label,
        }))
    })
    .await;

    let _ = fs::remove_file(&temporary);
    if let Some(ref rarch) = remote_archive {
        let _ = ssh.sftp.remove_file(rarch).await;
    }
    work
}

async fn run_task<F, Fut>(
    state: Arc<AppState>,
    app: AppHandle,
    session: Arc<SessionRuntime>,
    kind: &str,
    origin: Option<String>,
    work: F,
) -> Result<Value, String>
where
    F: FnOnce(Arc<AtomicBool>, Arc<dyn Fn(Value) + Send + Sync>) -> Fut,
    Fut: std::future::Future<Output = Result<Value, String>>,
{
    let task_id = uuid::Uuid::new_v4().to_string();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut tasks = session.tasks.lock().unwrap();
        if !tasks.is_empty() {
            return Err("已有文件传输或解压任务，请等待完成或取消".to_string());
        }
        tasks.insert(task_id.clone(), Arc::clone(&cancel));
    }

    let mut start_ev = json!({
        "type": "task",
        "id": task_id,
        "kind": kind,
        "state": "running",
    });
    if let Some(ref o) = origin {
        start_ev["origin"] = json!(o);
    }
    state.emit_session(&app, &session.id, start_ev);

    let app_p = app.clone();
    let sid_p = session.id.clone();
    let tid_p = task_id.clone();
    let kind_p = kind.to_string();
    let report: Arc<dyn Fn(Value) + Send + Sync> = Arc::new(move |data: Value| {
        let mut ev = json!({
            "type": "task",
            "id": tid_p,
            "kind": kind_p,
            "state": "running",
            "sessionId": sid_p,
        });
        if let (Some(dst), Some(src)) = (ev.as_object_mut(), data.as_object()) {
            for (k, v) in src {
                dst.insert(k.clone(), v.clone());
            }
        }
        let _ = app_p.emit("viewer-event", ev);
    });

    let res = work(Arc::clone(&cancel), report).await;
    session.tasks.lock().unwrap().remove(&task_id);

    match res {
        Ok(val) => {
            let final_state = if cancel.load(Ordering::Relaxed) {
                "cancelled"
            } else {
                "done"
            };
            let mut ev = json!({
                "type": "task",
                "id": task_id,
                "kind": kind,
                "state": final_state,
            });
            if let (Some(dst), Some(src)) = (ev.as_object_mut(), val.as_object()) {
                for (k, v) in src {
                    dst.insert(k.clone(), v.clone());
                }
            }
            state.emit_session(&app, &session.id, ev);
            Ok(val)
        }
        Err(err) => {
            let final_state = if cancel.load(Ordering::Relaxed) {
                "cancelled"
            } else {
                "error"
            };
            state.emit_session(
                &app,
                &session.id,
                json!({
                    "type": "task",
                    "id": task_id,
                    "kind": kind,
                    "state": final_state,
                    "error": err,
                }),
            );
            Err(err)
        }
    }
}

fn prioritize_open_file(
    state: &AppState,
    session: &SessionRuntime,
    files: &mut Vec<String>,
    remote: bool,
) {
    let doc_info = session.document.lock().unwrap().as_ref().map(|d| {
        let guard = d.lock().unwrap();
        (guard.name.clone(), guard.remote.is_some())
    });
    let Some((doc_name, doc_is_remote)) = doc_info else {
        return;
    };
    let current = if remote && !doc_is_remote {
        let owner = session.connection_name.lock().unwrap().clone();
        let cfg = state.config.lock().unwrap();
        cfg.local_copies
            .iter()
            .find(|item| item.owner == owner && item.paths.iter().any(|p| p == &doc_name))
            .map(|item| item.remote.clone())
    } else if !remote && doc_is_remote {
        None
    } else {
        Some(doc_name)
    };
    let Some(target) = current else { return };
    let norm = |p: &str| {
        if remote {
            posix_normalize(p)
        } else {
            fs::canonicalize(p)
                .map(|pb| pb.to_string_lossy().into_owned())
                .unwrap_or_else(|_| p.to_string())
        }
    };
    let target_norm = norm(&target);
    if let Some(pos) = files.iter().position(|f| norm(f) == target_norm) {
        if pos > 0 {
            let item = files.remove(pos);
            files.insert(0, item);
        }
    }
}

async fn search_extracted_impl(
    state: &AppState,
    app: &AppHandle,
    session: &SessionRuntime,
    paths: Vec<String>,
    query: String,
    options: &Value,
    request_id: String,
) -> Result<Value, String> {
    if paths.is_empty() || paths.len() > 20_000 {
        return Err("请选择本次已下载解压的文件".to_string());
    }
    {
        let allowed = session.extracted_files.lock().unwrap();
        if paths.iter().any(|p| !allowed.contains(p)) {
            return Err("请选择本次已下载解压的文件".to_string());
        }
    }
    if query.is_empty() || query.chars().count() > 2048 {
        return Err("搜索内容不能为空且不得超过 2048 字符".to_string());
    }
    let is_regex = options
        .get("regex")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let case_sensitive = options
        .get("caseSensitive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if is_regex {
        compile_search_regex(&query, case_sensitive)?;
    }

    if let Some(doc_arc) = session.document.lock().unwrap().as_ref() {
        if let Some(sc) = doc_arc.lock().unwrap().search_cancel.take() {
            sc.store(true, Ordering::Relaxed);
        }
    }
    if let Some(prev) = session.batch_search_cancel.lock().unwrap().take() {
        prev.store(true, Ordering::Relaxed);
    }
    let cancel = Arc::new(AtomicBool::new(false));
    *session.batch_search_cancel.lock().unwrap() = Some(Arc::clone(&cancel));

    let mut seen = HashSet::new();
    let mut files: Vec<String> = paths
        .into_iter()
        .filter(|p| seen.insert(p.clone()))
        .collect();
    prioritize_open_file(state, session, &mut files, false);

    let total_files = files.len();
    let mut all_matches: Vec<Value> = Vec::new();
    let mut total_count = 0usize;
    let mut truncated_lines = 0usize;
    let mut searched_files = 0usize;
    let mut errors: Vec<String> = Vec::new();

    for (idx, file) in files.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("搜索已取消".to_string());
        }
        let temp_log = state
            .cache_root
            .join(format!("{}-local-search.log", uuid::Uuid::new_v4()));
        let base_name = Path::new(file)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(file)
            .to_string();
        let match_start = all_matches.len();

        let step_res: Result<(), String> = async {
            if is_archive_name(file) {
                return Err("请先解压本地归档再搜索".to_string());
            }
            let searchable = if file.to_ascii_lowercase().ends_with(".gz") {
                let src = PathBuf::from(file);
                let dst = temp_log.clone();
                let c = Arc::clone(&cancel);
                tokio::task::spawn_blocking(move || gunzip_to_file(&src, &dst, &c))
                    .await
                    .map_err(|e| e.to_string())??;
                temp_log.clone()
            } else {
                PathBuf::from(file)
            };

            let q_clone = query.clone();
            let opts = SearchOptions {
                regex: is_regex,
                case_sensitive,
                collect_positions: false,
            };
            let c_clone = Arc::clone(&cancel);
            let app_p = app.clone();
            let sid_p = session.id.clone();
            let req_p = request_id.clone();
            let fname_p = base_name.clone();
            let full_file = file.clone();
            let base_count = total_count;
            let base_trunc = truncated_lines;
            let base_matches = all_matches.len();
            let s_files = searched_files;

            let found = tokio::task::spawn_blocking(move || {
                search_file(
                    &searchable,
                    &q_clone,
                    &opts,
                    &c_clone,
                    Some(Duration::from_secs(30)),
                    |progress| {
                        let raw_delta = progress
                            .get("matches")
                            .and_then(|v| v.as_array())
                            .cloned()
                            .unwrap_or_default();
                        let delta: Vec<Value> = raw_delta
                            .into_iter()
                            .map(|mut m| {
                                if let Some(o) = m.as_object_mut() {
                                    o.insert("file".into(), json!(full_file));
                                    o.insert("source".into(), json!("local"));
                                }
                                m
                            })
                            .collect();
                        let cur_cnt = progress.get("count").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
                        let cur_tr = progress
                            .get("truncatedLines")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0) as usize;
                        let _ = app_p.emit(
                            "viewer-event",
                            json!({
                                "type": "batch-search-progress",
                                "requestId": req_p,
                                "source": "local",
                                "file": fname_p,
                                "fileIndex": idx + 1,
                                "files": total_files,
                                "bytes": progress.get("bytes"),
                                "size": progress.get("size"),
                                "sessionId": sid_p,
                                "result": {
                                    "matches": delta,
                                    "count": base_count + cur_cnt,
                                    "capped": base_count + cur_cnt > base_matches + 10000,
                                    "truncatedLines": base_trunc + cur_tr,
                                    "files": total_files,
                                    "searchedFiles": s_files,
                                    "source": "local",
                                }
                            }),
                        );
                    },
                )
            })
            .await
            .map_err(|e| e.to_string())??;

            if cancel.load(Ordering::Relaxed) {
                return Err("搜索已取消".to_string());
            }
            for m in found.matches {
                if all_matches.len() >= 10_000 {
                    break;
                }
                let mut val = serde_json::to_value(m).unwrap();
                if let Some(o) = val.as_object_mut() {
                    o.insert("file".into(), json!(file));
                    o.insert("source".into(), json!("local"));
                }
                all_matches.push(val);
            }
            total_count += found.count;
            truncated_lines += found.truncated_lines;
            searched_files += 1;

            state.emit_session(
                app,
                &session.id,
                json!({
                    "type": "batch-search-progress",
                    "requestId": request_id,
                    "source": "local",
                    "file": base_name,
                    "fileIndex": idx + 1,
                    "files": total_files,
                    "result": {
                        "matches": [],
                        "count": total_count,
                        "capped": total_count > all_matches.len(),
                        "truncatedLines": truncated_lines,
                        "files": total_files,
                        "searchedFiles": searched_files,
                        "errors": errors,
                        "source": "local",
                    }
                }),
            );
            Ok(())
        }
        .await;

        let _ = fs::remove_file(&temp_log);
        if let Err(err) = step_res {
            if cancel.load(Ordering::Relaxed) {
                return Err("搜索已取消".to_string());
            }
            all_matches.truncate(match_start);
            errors.push(format!("{base_name}: {err}"));
        }
    }

    Ok(json!({
        "matches": all_matches,
        "count": total_count,
        "capped": total_count > all_matches.len(),
        "truncatedLines": truncated_lines,
        "files": total_files,
        "searchedFiles": searched_files,
        "errors": errors,
        "source": "local",
        "paths": files,
    }))
}

async fn dispatch_method(
    state: Arc<AppState>,
    app: AppHandle,
    session: Arc<SessionRuntime>,
    method: &str,
    args: Vec<Value>,
) -> Result<Value, String> {
    match method {
        // --- Update methods ---
        "updateState" => Ok(state.updater.state_json()),
        "checkForUpdates" => Ok(state.updater.check(&app).await),
        "downloadUpdate" => Ok(state.updater.download(&app).await),
        "cancelUpdate" => Ok(state.updater.cancel(&app)),
        "installUpdate" => Ok(state.updater.install(&app).await),
        "openUpdateRelease" => Ok(state.updater.open_release(&app)),
        "revealUpdateInstaller" => Ok(state.updater.reveal_installer(&app)),
        "saveUpdatePreferences" => {
            let enabled = args
                .first()
                .and_then(|v| v.as_bool())
                .ok_or_else(|| "自动更新检查选项无效".to_string())?;
            {
                let mut cfg = state.config.lock().unwrap();
                cfg.auto_check_updates = enabled;
                cfg.save(&state.config_path)?;
            }
            state.updater.set_auto_check(enabled);
            let update = state.updater.state_json();
            let _ = app.emit(
                "viewer-event",
                json!({ "type": "update-state", "update": update }),
            );
            Ok(update)
        }

        // --- Settings & Preferences ---
        "settings" => {
            let cfg = state.config.lock().unwrap();
            Ok(json!({
                "sshLogMode": if cfg.ssh_log_mode.is_empty() { "printable" } else { &cfg.ssh_log_mode },
                "telnetLogMode": if cfg.telnet_log_mode.is_empty() { "printable" } else { &cfg.telnet_log_mode },
                "serialLogMode": if cfg.serial_log_mode.is_empty() { "printable" } else { &cfg.serial_log_mode },
                "serialEnabled": cfg.serial_enabled,
                "sshEnabled": cfg.ssh_enabled,
                "telnetEnabled": cfg.telnet_enabled,
                "searchHistory": cfg.search_history,
                "profiles": cfg.profiles,
                "bookmarks": cfg.bookmarks,
                "theme": cfg.theme,
                "logFont": cfg.log_font,
                "version": state.version,
                "selectedProfile": cfg.last_profile_name,
                "directories": cfg.directories,
                "jumpProfiles": cfg.jump_profiles,
                "selectedJump": cfg.last_jump_name,
                "localPaths": cfg.last_local_paths,
            }))
        }
        "saveFeatureEnabled" => {
            let feature = arg_str(&args, 0);
            let enabled = arg_bool(&args, 1, false);
            {
                let mut cfg = state.config.lock().unwrap();
                match feature.as_str() {
                    "ssh" => cfg.ssh_enabled = enabled,
                    "telnet" => {
                        cfg.telnet_enabled = enabled;
                        session.web_telnet.set_periodic_send_available(enabled);
                    }
                    "serial" => cfg.serial_enabled = enabled,
                    _ => return Err("未知功能".to_string()),
                }
                cfg.save(&state.config_path)?;
            }
            if feature == "serial" && !enabled {
                let sessions: Vec<_> = state.sessions.lock().unwrap().values().cloned().collect();
                for item in &sessions {
                    item.serial.shutdown();
                }
                for item in &sessions {
                    item.serial.close().await;
                }
            }
            Ok(json!(enabled))
        }
        "saveTheme" => {
            let theme = arg_str(&args, 0);
            if !matches!(
                theme.as_str(),
                "midnight" | "light" | "forest" | "violet" | "graphite" | "amber" | "terracotta"
            ) {
                return Err("未知颜色主题".to_string());
            }
            let mut cfg = state.config.lock().unwrap();
            cfg.theme = theme.clone();
            cfg.save(&state.config_path)?;
            Ok(json!(theme))
        }
        "saveSearchHistory" => {
            let arr = args
                .first()
                .and_then(|v| v.as_array())
                .ok_or_else(|| "搜索历史格式无效".to_string())?;
            let mut seen = HashSet::new();
            let mut cleaned = Vec::new();
            for item in arr {
                if let Some(s) = item.as_str() {
                    if !s.trim().is_empty() && s.chars().count() <= 2048 && seen.insert(s.to_string()) {
                        cleaned.push(s.to_string());
                        if cleaned.len() >= 30 {
                            break;
                        }
                    }
                }
            }
            let mut cfg = state.config.lock().unwrap();
            cfg.search_history = cleaned.clone();
            cfg.save(&state.config_path)?;
            Ok(json!(cleaned))
        }
        "saveLogFont" => {
            let val = args.first().cloned().unwrap_or(Value::Null);
            let font = validate_log_font(&val)?;
            let mut cfg = state.config.lock().unwrap();
            cfg.log_font = font.clone();
            cfg.save(&state.config_path)?;
            Ok(serde_json::to_value(font).unwrap())
        }
        "saveBookmarks" => {
            let key = arg_str(&args, 0);
            let raw = args
                .get(1)
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let cleaned: Vec<Value> = raw
                .into_iter()
                .take(1000)
                .map(|b| {
                    let line = b.get("line").and_then(|v| v.as_u64()).unwrap_or(0);
                    let note: String = b
                        .get("note")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .chars()
                        .take(500)
                        .collect();
                    let raw_color = b.get("color").and_then(|v| v.as_str()).unwrap_or("#f59e0b");
                    let color = if raw_color.len() == 7
                        && raw_color.starts_with('#')
                        && raw_color[1..].bytes().all(|c| c.is_ascii_hexdigit())
                    {
                        raw_color
                    } else {
                        "#f59e0b"
                    };
                    json!({ "line": line, "note": note, "color": color })
                })
                .collect();
            let mut cfg = state.config.lock().unwrap();
            cfg.bookmarks.insert(key, cleaned);
            cfg.save(&state.config_path)?;
            Ok(Value::Null)
        }

        // --- Profiles & Jump Profiles ---
        "loadProfile" => {
            let _edit = state.profile_edits.lock().await;
            let name = arg_str(&args, 0);
            let profile = {
                let mut cfg = state.config.lock().unwrap();
                let found = cfg
                    .profiles
                    .iter()
                    .find(|p| p.get("name").and_then(|v| v.as_str()) == Some(name.as_str()))
                    .cloned()
                    .ok_or_else(|| "连接配置不存在".to_string())?;
                if arg_bool(&args, 1, true) {
                    cfg.last_profile_name = name;
                    cfg.save(&state.config_path)?;
                }
                found
            };
            let mut resolved = resolve_named_jump(&state, profile.clone()).await?;
            let has_pw = profile
                .get("hasPassword")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let pw = if has_pw {
                let cid = profile
                    .get("credentialId")
                    .and_then(|v| v.as_str())
                    .map(String::from)
                    .unwrap_or_else(|| credential_id(&profile));
                state.credentials.get(&cid).await?
            } else {
                String::new()
            };
            if let Some(m) = resolved.as_object_mut() {
                m.insert("password".into(), json!(pw));
            }
            let has_jump_name = profile
                .get("jumpName")
                .and_then(|v| v.as_str())
                .map(|s| !s.is_empty())
                .unwrap_or(false);
            if !has_jump_name {
                if let Some(jump) = profile.get("jump") {
                    let j_has_pw = jump
                        .get("hasPassword")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let jpw = if j_has_pw {
                        let owner = profile["name"].as_str().unwrap_or("");
                        let id = credential_key(jump, Some(format!("{owner}::jump")));
                        state.credentials.get(&id).await?
                    } else {
                        String::new()
                    };
                    if let Some(jm) = resolved.get_mut("jump").and_then(|v| v.as_object_mut()) {
                        jm.insert("password".into(), json!(jpw));
                    }
                }
            }
            Ok(resolved)
        }
        "saveProfile" => {
            let _edit = state.profile_edits.lock().await;
            let raw = args.first().cloned().unwrap_or(Value::Null);
            let host = raw["host"].as_str().unwrap_or("").to_string();
            let name = raw["name"].as_str().filter(|s| !s.is_empty()).unwrap_or(&host).to_string();
            let editing = args.get(1).and_then(Value::as_str);
            let previous = {
                let cfg = state.config.lock().unwrap();
                let previous = previous_node(&cfg.profiles, &name, editing)?;
                if let Some(jump) = raw["jumpName"].as_str().filter(|s| !s.is_empty()) {
                    if editing.is_some() && !cfg.jump_profiles.iter().any(|node| node["name"] == jump) {
                        return Err("关联的跳板机已被删除或改名，请重新选择".into());
                    }
                }
                previous
            };
            let profile = resolve_named_jump(&state, raw).await?;
            let port = profile
                .get("port")
                .and_then(|v| v.as_u64())
                .filter(|p| *p > 0)
                .unwrap_or(22);
            let username = profile
                .get("username")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let auth = profile
                .get("auth")
                .and_then(|v| v.as_str())
                .unwrap_or("password")
                .to_string();
            let key_path = profile
                .get("keyPath")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let remember_pw = profile
                .get("rememberPassword")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let jump_name = profile
                .get("jumpName")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from);

            let mut saved = json!({
                "name": name,
                "host": host,
                "port": port,
                "username": username,
                "auth": auth,
                "keyPath": key_path,
                "rememberPassword": remember_pw,
                "hasPassword": false,
            });
            if let Some(j) = profile.get("jump") {
                saved["jump"] = json!({
                    "name": j.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                    "enabled": j.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false),
                    "host": j.get("host").and_then(|v| v.as_str()).unwrap_or(""),
                    "port": j.get("port").and_then(|v| v.as_u64()).filter(|p| *p > 0).unwrap_or(22),
                    "username": j.get("username").and_then(|v| v.as_str()).unwrap_or(""),
                    "auth": j.get("auth").and_then(|v| v.as_str()).unwrap_or("password"),
                    "keyPath": j.get("keyPath").and_then(|v| v.as_str()).unwrap_or(""),
                    "rememberPassword": j.get("rememberPassword").and_then(|v| v.as_bool()).unwrap_or(false),
                    "hasPassword": false,
                });
            }
            if let Some(ref jn) = jump_name {
                saved["jumpName"] = json!(jn);
            }

            let mut passwords = PasswordChanges::default();
            passwords.configure(&mut saved, &profile, previous.as_ref(), None, true);
            let old_inline = previous.as_ref()
                .filter(|p| p["jumpName"].as_str().unwrap_or("").is_empty())
                .and_then(|p| p.get("jump"));
            let old_jump_name = previous.as_ref()
                .and_then(|p| p["name"].as_str())
                .map(|s| format!("{s}::jump"));
            if let Some(jump) = saved.get_mut("jump").filter(|_| jump_name.is_none()) {
                let enabled = jump["enabled"].as_bool().unwrap_or(false);
                passwords.configure(jump, &profile["jump"], old_inline, old_jump_name, enabled);
            } else {
                passwords.forget(old_inline, old_jump_name);
            }
            let profiles = save_node(
                &state.config, &state.config_path, &state.credentials,
                passwords, false, previous.as_ref(), saved,
            ).await?;
            Ok(json!(profiles))
        }
        "importServerAsJump" => {
            let _edit = state.profile_edits.lock().await;
            let name = arg_str(&args, 0);
            let saved = {
                let cfg = state.config.lock().unwrap();
                cfg.profiles
                    .iter()
                    .find(|p| p.get("name").and_then(|v| v.as_str()) == Some(name.as_str()))
                    .cloned()
                    .ok_or_else(|| "服务器配置不存在".to_string())?
            };
            let has_pw = saved
                .get("hasPassword")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let pw = if has_pw {
                let cid = saved
                    .get("credentialId")
                    .and_then(|v| v.as_str())
                    .map(String::from)
                    .unwrap_or_else(|| credential_id(&saved));
                state.credentials.get(&cid).await?
            } else {
                String::new()
            };
            Ok(json!({
                "name": saved["name"],
                "host": saved["host"],
                "port": saved["port"],
                "username": saved["username"],
                "auth": saved["auth"],
                "keyPath": saved.get("keyPath").and_then(|v| v.as_str()).unwrap_or(""),
                "enabled": true,
                "rememberPassword": saved.get("rememberPassword").and_then(|v| v.as_bool()).unwrap_or(false),
                "hasPassword": has_pw,
                "password": pw,
            }))
        }
        "loadJumpProfile" => {
            let _edit = state.profile_edits.lock().await;
            let name = arg_str(&args, 0);
            let mut saved = {
                let mut cfg = state.config.lock().unwrap();
                let found = cfg
                    .jump_profiles
                    .iter()
                    .find(|j| j.get("name").and_then(|v| v.as_str()) == Some(name.as_str()))
                    .cloned()
                    .ok_or_else(|| "跳板机配置不存在".to_string())?;
                if arg_bool(&args, 1, true) {
                    cfg.last_jump_name = name;
                    cfg.save(&state.config_path)?;
                }
                found
            };
            let pw = if saved
                .get("hasPassword")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                let owner = saved["name"].as_str().unwrap_or("");
                let id = credential_key(&saved, Some(format!("saved-jump:{owner}")));
                state.credentials.get(&id).await?
            } else {
                String::new()
            };
            saved["password"] = json!(pw);
            Ok(saved)
        }
        "saveJumpProfile" => {
            let _edit = state.profile_edits.lock().await;
            let value = args.first().cloned().unwrap_or(Value::Null);
            let name = value
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let host = value
                .get("host")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let username = value
                .get("username")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if name.is_empty() || host.is_empty() || username.is_empty() {
                return Err("跳板机名称、主机和用户名不能为空".to_string());
            }
            let port = value
                .get("port")
                .and_then(|v| v.as_u64())
                .unwrap_or(22);
            if !(1..=65535).contains(&port) {
                return Err("跳板机端口无效".to_string());
            }
            let auth = value
                .get("auth")
                .and_then(|v| v.as_str())
                .unwrap_or("password")
                .to_string();
            let key_path = value
                .get("keyPath")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let remember_pw = value
                .get("rememberPassword")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let mut saved = json!({
                "name": name,
                "host": host,
                "port": port,
                "username": username,
                "auth": auth,
                "keyPath": key_path,
                "enabled": true,
                "rememberPassword": remember_pw,
                "hasPassword": false,
            });
            let previous = {
                let cfg = state.config.lock().unwrap();
                previous_node(&cfg.jump_profiles, &name, args.get(1).and_then(Value::as_str))?
            };
            let old_name = previous.as_ref()
                .and_then(|p| p["name"].as_str())
                .map(|s| format!("saved-jump:{s}"));
            let mut passwords = PasswordChanges::default();
            passwords.configure(&mut saved, &value, previous.as_ref(), old_name, true);
            let jumps = save_node(
                &state.config, &state.config_path, &state.credentials,
                passwords, true, previous.as_ref(), saved,
            ).await?;
            Ok(json!(jumps))
        }
        "confirmTelnetNodeDelete" | "confirmSerialNodeDelete" => {
            let title = if method == "confirmSerialNodeDelete" { "删除串口节点" } else { "删除 Telnet 节点" };
            let name = arg_str(&args, 0);
            Ok(json!(confirm_dialog(&app, title, &format!("删除节点“{name}”？"), "删除").await))
        }
        "deleteProfile" => {
            let _edit = state.profile_edits.lock().await;
            let name = arg_str(&args, 0);
            let saved = {
                let cfg = state.config.lock().unwrap();
                cfg.profiles
                    .iter()
                    .find(|p| p.get("name").and_then(|v| v.as_str()) == Some(name.as_str()))
                    .cloned()
                    .ok_or_else(|| "连接配置不存在".to_string())?
            };
            let confirmed = confirm_dialog(
                &app,
                "删除连接配置",
                &format!("删除连接“{name}”？\n\n同时删除该连接保存的密码，当前已建立的连接不受影响。"),
                "删除",
            )
            .await;
            if !confirmed {
                return Ok(Value::Null);
            }
            let mut passwords = PasswordChanges::default();
            passwords.forget(Some(&saved), None);
            if saved["jumpName"].as_str().unwrap_or("").is_empty() {
                passwords.forget(saved.get("jump"), Some(format!("{name}::jump")));
            }
            let profiles = state.credentials.commit_node_changes(&state.config, &state.config_path, passwords, |cfg| {
                cfg.profiles
                    .retain(|p| p.get("name").and_then(|v| v.as_str()) != Some(name.as_str()));
                if cfg.last_profile_name == name {
                    cfg.last_profile_name.clear();
                }
                cfg.profiles.clone()
            }).await?;
            Ok(json!(profiles))
        }
        "deleteJumpProfile" => {
            let _edit = state.profile_edits.lock().await;
            let name = arg_str(&args, 0);
            let (saved, affected_count) = {
                let cfg = state.config.lock().unwrap();
                let found = cfg
                    .jump_profiles
                    .iter()
                    .find(|j| j.get("name").and_then(|v| v.as_str()) == Some(name.as_str()))
                    .cloned()
                    .ok_or_else(|| "跳板机配置不存在".to_string())?;
                let affected = cfg
                    .profiles
                    .iter()
                    .filter(|p| p.get("jumpName").and_then(|v| v.as_str()) == Some(name.as_str()))
                    .count();
                (found, affected)
            };
            let affected_note = if affected_count > 0 {
                format!("关联的 {affected_count} 个连接需重新配置跳板机后才能通过跳板机连接。")
            } else {
                String::new()
            };
            let confirmed = confirm_dialog(
                &app,
                "删除跳板机配置",
                &format!("删除跳板机“{name}”？\n\n同时删除该跳板机保存的密码。{affected_note}当前已建立的连接不受影响。"),
                "删除",
            )
            .await;
            if !confirmed {
                return Ok(Value::Null);
            }
            let mut passwords = PasswordChanges::default();
            passwords.forget(Some(&saved), Some(format!("saved-jump:{name}")));
            let (profiles, jump_profiles) = state.credentials.commit_node_changes(&state.config, &state.config_path, passwords, |cfg| {
                cfg.jump_profiles
                    .retain(|j| j.get("name").and_then(|v| v.as_str()) != Some(name.as_str()));
                for p in &mut cfg.profiles {
                    if p.get("jumpName").and_then(|v| v.as_str()) == Some(name.as_str()) {
                        let enabled = p
                            .get("jump")
                            .and_then(|j| j.get("enabled"))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        if let Some(m) = p.as_object_mut() {
                            m.remove("jumpName");
                            m.insert(
                                "jump".into(),
                                json!({
                                    "enabled": enabled,
                                    "host": "",
                                    "port": 22,
                                    "username": "",
                                    "auth": "password",
                                    "keyPath": "",
                                    "rememberPassword": true,
                                    "hasPassword": false,
                                }),
                            );
                        }
                    }
                }
                if cfg.last_jump_name == name {
                    cfg.last_jump_name.clear();
                }
                (cfg.profiles.clone(), cfg.jump_profiles.clone())
            }).await?;
            Ok(json!({ "profiles": profiles, "jumpProfiles": jump_profiles }))
        }

        // --- Dialogs, Clipboard, Folder, Export ---
        "chooseDirectory" => {
            let kind = arg_str(&args, 0);
            if kind != "download" && kind != "extract" {
                return Err("未知目录类型".to_string());
            }
            let current = {
                let cfg = state.config.lock().unwrap();
                if kind == "download" {
                    cfg.directories.download.clone()
                } else {
                    cfg.directories.extract.clone()
                }
            };
            let title = if kind == "download" {
                "选择默认下载目录"
            } else {
                "选择默认解压目录"
            };
            if let Some(chosen) = pick_folder(&app, title, Some(&current)).await {
                let mut cfg = state.config.lock().unwrap();
                if kind == "download" {
                    cfg.directories.download = chosen;
                } else {
                    cfg.directories.extract = chosen;
                }
                cfg.save(&state.config_path)?;
            }
            let dirs = state.config.lock().unwrap().directories.clone();
            Ok(serde_json::to_value(dirs).unwrap())
        }
        "chooseKey" => {
            let chosen = pick_single_file(&app, "选择 SSH 私钥", &[]).await;
            Ok(chosen.map(Value::String).unwrap_or(Value::Null))
        }
        "openFolder" => {
            let folder = arg_str(&args, 0);
            let resolved = fs::canonicalize(&folder).map_err(|e| format!("无法打开文件夹: {e}"))?;
            open_in_os(&resolved.to_string_lossy())?;
            Ok(Value::Null)
        }
        "readClipboardText" => {
            let text = state.with_clipboard(|cb| match cb.get_text() {
                Ok(text) => Ok(text),
                Err(arboard::Error::ContentNotAvailable) => Ok(String::new()),
                Err(e) => Err(format!("读取剪贴板失败: {e}")),
            })?;
            Ok(json!(text))
        }
        "copyText" => {
            let text = arg_str(&args, 0);
            if text.chars().count() > 1024 * 1024 {
                return Err("复制内容无效或过长".to_string());
            }
            state.with_clipboard(|cb| {
                cb.set_text(text).map_err(|e| format!("写入剪贴板失败: {e}"))
            })?;
            Ok(Value::Null)
        }
        "pasteClipboard" => Ok(Value::Null),
        "exportJsonConfig" => {
            let filename = arg_str(&args, 0);
            let content = arg_str(&args, 1);
            let valid_name = filename.ends_with(".json")
                && filename.len() > 5
                && filename[..filename.len() - 5]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
            if !valid_name || content.len() > 5 * 1024 * 1024 {
                return Err("导出配置无效或超过 5MB".to_string());
            }
            let _: Value =
                serde_json::from_str(&content).map_err(|_| "导出配置 JSON 格式无效".to_string())?;
            let Some(chosen) = pick_save_file(
                &app,
                "导出配置",
                &default_downloads_dir(),
                &filename,
                &[("JSON 配置", &["json"])],
            )
            .await
            else {
                return Ok(Value::Null);
            };
            fs::write(&chosen, content).map_err(|e| format!("保存导出配置失败: {e}"))?;
            Ok(json!({ "path": chosen }))
        }
        "exportSearchResults" => {
            let data = args.first().cloned().unwrap_or(Value::Null);
            let Some(chosen) = pick_save_file(
                &app,
                "导出搜索结果",
                &default_downloads_dir(),
                "搜索结果.txt",
                &[
                    ("文本日志", &["txt"]),
                    ("CSV 表格", &["csv"]),
                    ("JSON 数据", &["json"]),
                ],
            )
            .await
            else {
                return Ok(Value::Null);
            };
            let temp_dir = state
                .cache_root
                .join(format!("search-export-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&temp_dir).map_err(|e| e.to_string())?;
            let mut materialized: HashMap<String, PathBuf> = HashMap::new();
            let raw_matches = data
                .get("matches")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let data_source_local = data.get("source").and_then(|v| v.as_str()) == Some("local");
            let current_doc_info = session.document.lock().unwrap().as_ref().map(|d| {
                let g = d.lock().unwrap();
                (g.remote.clone(), g.index.is_some(), g.file.clone())
            });
            let ssh_opt = session.ssh.lock().unwrap().clone();
            let cancel_dummy = AtomicBool::new(false);

            let prep_res: Result<(), String> = async {
                for m in &raw_matches {
                    if let Some(ep) = m.get("exportPath").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                        materialized.entry(format!("cache:{ep}")).or_insert_with(|| PathBuf::from(ep));
                        continue;
                    }
                    let Some(src) = m.get("file").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) else {
                        let ln = m.get("line").and_then(|v| v.as_u64()).unwrap_or(0);
                        return Err(format!("无法定位第 {ln} 行的原始日志"));
                    };
                    let is_local = m.get("source").and_then(|v| v.as_str()) == Some("local") || data_source_local;
                    let key = format!("{}:{src}", if is_local { "local" } else { "remote" });
                    if materialized.contains_key(&key) {
                        continue;
                    }
                    if !is_local {
                        if let Some((Some(ref cr), true, ref cfile)) = current_doc_info {
                            if cr == src {
                                materialized.insert(key, cfile.clone());
                                continue;
                            }
                        }
                    }
                    let compressed = src.to_ascii_lowercase().ends_with(".gz");
                    if is_local && !compressed {
                        materialized.insert(key, PathBuf::from(src));
                        continue;
                    }
                    let dst = temp_dir.join(format!("{}.log", uuid::Uuid::new_v4()));
                    if !is_local {
                        let ssh = ssh_opt
                            .as_ref()
                            .ok_or_else(|| "SSH 连接已断开，无法导出完整原始日志".to_string())?;
                        let attrs = sftp_stat(&ssh.sftp, src).await?;
                        if compressed {
                            let gz = temp_dir.join(format!("{}.gz", uuid::Uuid::new_v4()));
                            download_remote_to_file(&ssh.sftp, src, 0, attrs.size, &gz, false, &cancel_dummy, |_, _| {}).await?;
                            gunzip_to_file(&gz, &dst, &cancel_dummy)?;
                            let _ = fs::remove_file(&gz);
                        } else {
                            download_remote_to_file(&ssh.sftp, src, 0, attrs.size, &dst, false, &cancel_dummy, |_, _| {}).await?;
                        }
                        let after = sftp_stat(&ssh.sftp, src).await?;
                        if after.size != attrs.size || after.mtime != attrs.mtime {
                            return Err("原始日志在导出过程中发生变化，请重新搜索后再导出".to_string());
                        }
                    } else {
                        gunzip_to_file(Path::new(src), &dst, &cancel_dummy)?;
                    }
                    materialized.insert(key, dst);
                }
                Ok(())
            }
            .await;

            if let Err(err) = prep_res {
                let _ = fs::remove_dir_all(&temp_dir);
                return Err(err);
            }

            let chosen_path = PathBuf::from(&chosen);
            let export_res = write_search_export(&data, &chosen_path, |m| {
                let offset = m.get("offset").and_then(|v| v.as_u64()).ok_or_else(|| {
                    let ln = m.get("line").and_then(|v| v.as_u64()).unwrap_or(0);
                    format!("无法定位第 {ln} 行的原始日志")
                })?;
                let key = if let Some(ep) = m.get("exportPath").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                    format!("cache:{ep}")
                } else {
                    let src = m.get("file").and_then(|v| v.as_str()).unwrap_or("");
                    let is_local = m.get("source").and_then(|v| v.as_str()) == Some("local") || data_source_local;
                    format!("{}:{src}", if is_local { "local" } else { "remote" })
                };
                let p = materialized
                    .get(&key)
                    .ok_or_else(|| "无法定位原始日志文件".to_string())?;
                read_full_line(p, offset)
            });
            let _ = fs::remove_dir_all(&temp_dir);
            let count = export_res?;
            Ok(json!({ "path": chosen, "count": count }))
        }
        "downloadedFiles" => {
            let (recorded_seed, dirs) = {
                let cfg = state.config.lock().unwrap();
                let mut set = HashSet::new();
                for item in &cfg.local_copies {
                    for p in &item.paths {
                        set.insert(p.clone());
                    }
                }
                for p in &cfg.last_local_paths {
                    set.insert(p.clone());
                }
                for item in &cfg.local_extractions {
                    for p in &item.paths {
                        set.insert(p.clone());
                    }
                }
                (
                    set,
                    vec![
                        PathBuf::from(&cfg.directories.download),
                        PathBuf::from(&cfg.directories.extract),
                    ],
                )
            };
            let mut recorded = recorded_seed;
            let mut stack = dirs;
            let mut visited = HashSet::new();
            while let Some(folder) = stack.pop() {
                if !visited.insert(folder.clone()) {
                    continue;
                }
                let Ok(rd) = fs::read_dir(&folder) else {
                    continue;
                };
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.contains(".part-") {
                        continue;
                    }
                    let p = entry.path();
                    if let Ok(ft) = entry.file_type() {
                        if ft.is_dir() {
                            stack.push(p);
                        } else if ft.is_file() {
                            recorded.insert(p.to_string_lossy().into_owned());
                        }
                    }
                }
            }
            let mut existing = Vec::new();
            {
                let mut ext = session.extracted_files.lock().unwrap();
                for file in recorded {
                    if fs::metadata(&file).map(|m| m.is_file()).unwrap_or(false) {
                        ext.insert(file.clone());
                        existing.push(file);
                    }
                }
            }
            existing.sort();
            Ok(json!(existing))
        }

        // --- SSH Connect / Disconnect / List ---
        "connect" => {
            let raw_profile = args.first().cloned().unwrap_or(Value::Null);
            let telnet_files = arg_str(&args, 1) == "telnet-files";
            let _ = disconnect_session(&state, &app, &session, false).await;
            let cancel = Arc::new(AtomicBool::new(false));
            *session.ssh_attempt_cancel.lock().unwrap() = Some(Arc::clone(&cancel));
            let profile = {
                let _edit = state.profile_edits.lock().await;
                resolve_named_jump(&state, raw_profile).await?
            };
            if session.closing.load(Ordering::SeqCst) || cancel.load(Ordering::Relaxed) {
                return Err("连接已取消".to_string());
            }

            let app_prog = app.clone();
            let sid_prog = session.id.clone();
            let report: ProgressFn = Arc::new(move |message| {
                let _ = app_prog.emit(
                    "viewer-event",
                    json!({ "type": "connection-progress", "message": message, "sessionId": sid_prog }),
                );
            });

            let state_close = Arc::clone(&state);
            let app_close = app.clone();
            let session_close = Arc::clone(&session);
            let close_cancel = Arc::clone(&cancel);
            let on_close: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                let st = Arc::clone(&state_close);
                let ap = app_close.clone();
                let se = Arc::clone(&session_close);
                let cancelled = Arc::clone(&close_cancel);
                tokio::spawn(async move {
                    if cancelled.load(Ordering::Relaxed) {
                        return;
                    }
                    let _ = disconnect_session(&st, &ap, &se, false).await;
                    st.emit_session(&ap, &se.id, json!({ "type": "disconnected" }));
                });
            });

            let handle_res = connect_session(
                &profile,
                app.clone(),
                Arc::clone(&state.config),
                state.config_path.clone(),
                Arc::clone(&cancel),
                report,
                on_close,
            )
            .await;

            match handle_res {
                Ok(mut handle) => {
                    handle.telnet_files = telnet_files;
                    if cancel.load(Ordering::Relaxed) {
                        handle.close_all().await;
                        return Err("连接已取消".to_string());
                    }
                    let handle = Arc::new(handle);
                    let username = profile.get("username").and_then(|v| v.as_str()).unwrap_or("");
                    let host = profile.get("host").and_then(|v| v.as_str()).unwrap_or("");
                    let conn_name = format!("{username}@{}", handle.identity);
                    let ident = source_identity(&profile);
                    let origin = ConnectionOrigin {
                        tag: ident.tag,
                        label: ident.label,
                        host: archive_owner(&profile),
                        owner: conn_name.clone(),
                    };
                    let home = match sftp_realpath(&handle.sftp, ".").await {
                        Ok(home) => home,
                        Err(err) => {
                            handle.close_all().await;
                            return Err(err);
                        }
                    };
                    let installed = {
                        let mut slot = session.ssh.lock().unwrap();
                        if cancel.load(Ordering::Relaxed) || session.closing.load(Ordering::SeqCst) {
                            false
                        } else {
                            *slot = Some(Arc::clone(&handle));
                            true
                        }
                    };
                    if !installed {
                        handle.close_all().await;
                        return Err("连接已取消".to_string());
                    }
                    *session.connection_name.lock().unwrap() = conn_name.clone();
                    *session.connection_host.lock().unwrap() = host.to_string();
                    *session.connection_origin.lock().unwrap() = Some(origin);
                    Ok(json!({ "name": conn_name, "home": home }))
                }
                Err(err) => {
                    if !cancel.load(Ordering::Relaxed) {
                        let _ = disconnect_session(&state, &app, &session, false).await;
                    }
                    Err(err)
                }
            }
        }
        "disconnect" => {
            if arg_str(&args, 0) == "telnet-files" {
                disconnect_session(&state, &app, &session, false).await?;
                return Ok(Value::Null);
            }
            match disconnect_session(&state, &app, &session, true).await {
                Ok(result) => {
                    let msg = result
                        .as_ref()
                        .and_then(|v| v.get("message"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("SSH 连接已断开")
                        .to_string();
                    state.emit_session(
                        &app,
                        &session.id,
                        json!({ "type": "disconnected", "message": msg }),
                    );
                    Ok(result.unwrap_or(Value::Null))
                }
                Err(err) => {
                    let full = format!("SSH 连接已断开；远端清理失败：{err}");
                    state.emit_session(
                        &app,
                        &session.id,
                        json!({ "type": "disconnected", "message": full }),
                    );
                    Err(full)
                }
            }
        }
        "list" => {
            let directory = arg_str(&args, 0);
            let ssh = session
                .ssh
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| "请先连接 SSH".to_string())?;
            sftp_list_dir(&ssh.sftp, &directory).await
        }

        // --- Local browsing & Document open ---
        "browseLocalSelection" => {
            let dir_str = arg_opt_str(&args, 0).unwrap_or_else(|| {
                dirs::home_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .to_string_lossy()
                    .into_owned()
            });
            let resolved = fs::canonicalize(&dir_str).map_err(|e| format!("无法访问目录: {e}"))?;
            let rd = fs::read_dir(&resolved).map_err(|e| format!("无法读取目录: {e}"))?;
            let mut entries: Vec<(bool, String, u64, f64)> = Vec::new();
            for item in rd.flatten() {
                let Ok(ft) = item.file_type() else { continue };
                if !ft.is_file() && !ft.is_dir() {
                    continue;
                }
                let Ok(meta) = fs::metadata(item.path()) else {
                    continue;
                };
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs_f64())
                    .unwrap_or(0.0);
                entries.push((
                    ft.is_dir(),
                    item.file_name().to_string_lossy().into_owned(),
                    meta.len(),
                    mtime,
                ));
            }
            entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let json_entries: Vec<Value> = entries
                .into_iter()
                .map(|(directory, name, size, mtime)| {
                    json!({ "name": name, "directory": directory, "size": size, "mtime": mtime })
                })
                .collect();
            let root = resolved
                .ancestors()
                .last()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| resolved.to_string_lossy().into_owned());
            Ok(json!({
                "path": resolved.to_string_lossy(),
                "root": root,
                "entries": json_entries,
            }))
        }
        "selectLocalPath" => {
            let file = arg_str(&args, 0);
            let resolved = fs::canonicalize(&file).map_err(|e| format!("无法访问本地路径: {e}"))?;
            let meta = fs::metadata(&resolved).map_err(|e| format!("无法读取本地路径: {e}"))?;
            if meta.is_dir() {
                session.local_roots.lock().unwrap().insert(resolved.clone());
                let listing = list_local_directory(&session, &resolved.to_string_lossy())?;
                return Ok(json!({ "kind": "folder", "listing": listing }));
            }
            if !meta.is_file() {
                return Err("请选择文件或文件夹".to_string());
            }
            let parent = resolved
                .parent()
                .ok_or_else(|| "无法获取文件父目录".to_string())?
                .to_path_buf();
            session.local_roots.lock().unwrap().insert(parent.clone());
            let listing = list_local_directory(&session, &parent.to_string_lossy())?;
            Ok(json!({
                "kind": "file",
                "path": resolved.to_string_lossy(),
                "listing": listing,
            }))
        }
        "chooseLocalFolder" => {
            let Some(chosen) = pick_folder(&app, "打开本地日志文件夹", None).await else {
                return Ok(Value::Null);
            };
            let root = fs::canonicalize(&chosen).map_err(|e| format!("无法访问目录: {e}"))?;
            session.local_roots.lock().unwrap().insert(root.clone());
            list_local_directory(&session, &root.to_string_lossy())
        }
        "listLocal" => {
            let dir = arg_str(&args, 0);
            list_local_directory(&session, &dir)
        }
        "openLocal" => {
            let Some(chosen) = pick_single_file(&app, "打开本地日志", &[]).await else {
                return Ok(Value::Null);
            };
            open_file(state, app, session, None, Some(PathBuf::from(chosen)), None).await
        }
        "openLocalFile" => {
            let file = arg_str(&args, 0);
            let (resolved, _) = authorized_local_path(&session, &file)?;
            open_file(state, app, session, None, Some(resolved), None).await
        }
        "openExtracted" => {
            let file = arg_str(&args, 0);
            if !session.extracted_files.lock().unwrap().contains(&file) {
                let source = args.get(1).and_then(Value::as_str).and_then(|id| state.get_session(id));
                if !source.is_some_and(|s| s.extracted_files.lock().unwrap().contains(&file)) {
                    return Err("请从已下载文件或解压结果中选择要打开的文件".to_string());
                }
            }
            let path = PathBuf::from(&file);
            let document = open_file(state, app, session.clone(), None, Some(path), None).await?;
            session.extracted_files.lock().unwrap().insert(file);
            Ok(document)
        }
        "openRemote" => {
            let file = arg_str(&args, 0);
            open_file(state, app, session, Some(file), None, None).await
        }
        "openRemoteFromSession" => {
            let file = arg_str(&args, 0);
            let source_id = arg_str(&args, 1);
            let src_rt = state
                .get_session(&source_id)
                .ok_or_else(|| "来源 SSH 会话已断开".to_string())?;
            if src_rt.closing.load(Ordering::Relaxed) {
                return Err("来源 SSH 会话已断开".to_string());
            }
            let has_sftp = src_rt.ssh.lock().unwrap().is_some()
                || src_rt
                    .document
                    .lock()
                    .unwrap()
                    .as_ref()
                    .and_then(|d| d.lock().unwrap().remote_sftp.clone())
                    .is_some();
            if !has_sftp {
                return Err("来源 SSH 会话已断开".to_string());
            }
            open_file(state, app, session, Some(file), None, Some(src_rt)).await
        }

        // --- Document Paging, Filtering, Searching, Following, Bytes ---
        "page" => {
            let id = arg_str(&args, 0);
            let start = arg_u64(&args, 1, 0) as usize;
            let count = arg_u64(&args, 2, 300) as usize;
            let filter_token = arg_opt_str(&args, 3);
            let doc_arc = session
                .document
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| "文件尚未就绪".to_string())?;
            let (file, index, filter_positions) = {
                let d = doc_arc.lock().unwrap();
                if d.id != id || d.index.is_none() {
                    return Err("文件尚未就绪".to_string());
                }
                let fp = if let Some(ref tok) = filter_token {
                    let f = d
                        .filter
                        .as_ref()
                        .filter(|f| &f.token == tok)
                        .ok_or_else(|| "筛选已失效，请重新筛选".to_string())?;
                    Some(f.positions.clone())
                } else {
                    None
                };
                (d.file.clone(), d.index.clone().unwrap(), fp)
            };
            let rows = tokio::task::spawn_blocking(move || {
                if let Some(pos) = filter_positions {
                    read_filtered_page(&file, &pos, start, count)
                } else {
                    read_page(&file, &index, start, count)
                }
            })
            .await
            .map_err(|e| e.to_string())??;
            Ok(serde_json::to_value(rows).unwrap())
        }
        "filter" => {
            let id = arg_str(&args, 0);
            let query = arg_str(&args, 1);
            let case_sensitive = arg_bool(&args, 2, false);
            let request_id = arg_str(&args, 3);
            if let Some(c) = session.batch_search_cancel.lock().unwrap().take() {
                c.store(true, Ordering::Relaxed);
            }
            session.stop_follow();
            let doc_arc = session
                .document
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| "请等待全文缓存完成".to_string())?;
            let cancel = Arc::new(AtomicBool::new(false));
            let file = {
                let mut d = doc_arc.lock().unwrap();
                if d.id != id || d.index.is_none() {
                    return Err("请等待全文缓存完成".to_string());
                }
                if let Some(prev) = d.search_cancel.take() {
                    prev.store(true, Ordering::Relaxed);
                }
                d.search_cancel = Some(Arc::clone(&cancel));
                d.file.clone()
            };
            let q_clone = query.clone();
            let c_clone = Arc::clone(&cancel);
            let app_p = app.clone();
            let sid_p = session.id.clone();
            let id_p = id.clone();
            let req_p = request_id.clone();
            let result = tokio::task::spawn_blocking(move || {
                search_file(
                    &file,
                    &q_clone,
                    &SearchOptions {
                        regex: false,
                        case_sensitive,
                        collect_positions: true,
                    },
                    &c_clone,
                    None,
                    |mut data| {
                        if let Some(o) = data.as_object_mut() {
                            o.insert("type".into(), json!("filter-progress"));
                            o.insert("id".into(), json!(id_p));
                            o.insert("requestId".into(), json!(req_p));
                            o.insert("sessionId".into(), json!(sid_p));
                        }
                        let _ = app_p.emit("viewer-event", data);
                    },
                )
            })
            .await
            .map_err(|e| e.to_string())??;

            if cancel.load(Ordering::Relaxed) {
                return Err("筛选已取消".to_string());
            }
            let positions = result.positions.unwrap_or_default();
            let pos_count = positions.len();
            let token = uuid::Uuid::new_v4().to_string();
            {
                let mut d = doc_arc.lock().unwrap();
                d.filter = Some(DocumentFilter {
                    token: token.clone(),
                    positions: Arc::new(positions),
                });
            }
            Ok(json!({
                "token": token,
                "count": pos_count,
                "total": result.count,
                "capped": result.count > pos_count,
                "query": query,
            }))
        }
        "clearFilter" => {
            let id = arg_str(&args, 0);
            if let Some(doc_arc) = session.document.lock().unwrap().as_ref() {
                let mut d = doc_arc.lock().unwrap();
                if d.id == id {
                    d.filter = None;
                }
            }
            Ok(Value::Null)
        }
        "search" => {
            let id = arg_str(&args, 0);
            let query = arg_str(&args, 1);
            let options = args.get(2).cloned().unwrap_or(json!({}));
            let request_id = arg_str(&args, 3);
            if let Some(c) = session.batch_search_cancel.lock().unwrap().take() {
                c.store(true, Ordering::Relaxed);
            }
            let doc_arc = session
                .document
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| "请等待全文缓存完成".to_string())?;
            let cancel = Arc::new(AtomicBool::new(false));
            let file = {
                let mut d = doc_arc.lock().unwrap();
                if d.id != id || d.index.is_none() {
                    return Err("请等待全文缓存完成".to_string());
                }
                if let Some(prev) = d.search_cancel.take() {
                    prev.store(true, Ordering::Relaxed);
                }
                d.search_cancel = Some(Arc::clone(&cancel));
                d.file.clone()
            };
            let is_regex = options
                .get("regex")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let case_sensitive = options
                .get("caseSensitive")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let file_str = file.to_string_lossy().into_owned();
            let file_str_prog = file_str.clone();
            let app_p = app.clone();
            let sid_p = session.id.clone();
            let id_p = id.clone();
            let req_p = request_id.clone();
            let c_clone = Arc::clone(&cancel);

            let out = tokio::task::spawn_blocking(move || {
                search_file(
                    &file,
                    &query,
                    &SearchOptions {
                        regex: is_regex,
                        case_sensitive,
                        collect_positions: false,
                    },
                    &c_clone,
                    Some(Duration::from_secs(30)),
                    |progress| {
                        let delta: Vec<Value> = progress
                            .get("matches")
                            .and_then(|v| v.as_array())
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .map(|mut m| {
                                if let Some(o) = m.as_object_mut() {
                                    o.insert("exportPath".into(), json!(file_str_prog));
                                }
                                m
                            })
                            .collect();
                        let _ = app_p.emit(
                            "viewer-event",
                            json!({
                                "type": "search-progress",
                                "id": id_p,
                                "requestId": req_p,
                                "bytes": progress.get("bytes"),
                                "size": progress.get("size"),
                                "count": progress.get("count"),
                                "sessionId": sid_p,
                                "result": {
                                    "matches": delta,
                                    "count": progress.get("count").and_then(|v| v.as_u64()).unwrap_or(0),
                                    "capped": progress.get("capped").and_then(|v| v.as_bool()).unwrap_or(false),
                                    "truncatedLines": progress.get("truncatedLines").and_then(|v| v.as_u64()).unwrap_or(0),
                                }
                            }),
                        );
                    },
                )
            })
            .await
            .map_err(|e| e.to_string())??;

            let matches_with_export: Vec<Value> = out
                .matches
                .into_iter()
                .map(|mut m| {
                    m.export_path = Some(file_str.clone());
                    serde_json::to_value(m).unwrap()
                })
                .collect();
            Ok(json!({
                "matches": matches_with_export,
                "count": out.count,
                "capped": out.capped,
                "truncatedLines": out.truncated_lines,
            }))
        }
        "cancelSearch" => {
            if let Some(c) = session.batch_search_cancel.lock().unwrap().take() {
                c.store(true, Ordering::Relaxed);
            }
            if let Some(doc_arc) = session.document.lock().unwrap().as_ref() {
                if let Some(c) = doc_arc.lock().unwrap().search_cancel.take() {
                    c.store(true, Ordering::Relaxed);
                }
            }
            Ok(Value::Null)
        }
        "searchExtracted" => {
            let paths: Vec<String> = args
                .first()
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let query = arg_str(&args, 1);
            let options = args.get(2).cloned().unwrap_or(json!({}));
            let request_id = arg_str(&args, 3);
            search_extracted_impl(&state, &app, &session, paths, query, &options, request_id).await
        }
        "searchLocalFiles" => {
            let directory = arg_str(&args, 0);
            let pattern = arg_opt_str(&args, 1).unwrap_or_else(|| "*".to_string());
            let query = arg_str(&args, 2);
            let options = args.get(3).cloned().unwrap_or(json!({}));
            let request_id = arg_str(&args, 4);
            if query.is_empty() || query.chars().count() > 2048 {
                return Err("搜索内容不能为空且不得超过 2048 字符".to_string());
            }
            if options.get("regex").and_then(|v| v.as_bool()).unwrap_or(false) {
                compile_search_regex(
                    &query,
                    options
                        .get("caseSensitive")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false),
                )?;
            }
            let matcher = filename_pattern(&pattern)?;
            let listing = list_local_directory(&session, &directory)?;
            let base = listing["path"].as_str().unwrap_or("");
            let files: Vec<String> = listing["entries"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|e| !e["directory"].as_bool().unwrap_or(false))
                .filter_map(|e| e["name"].as_str().map(String::from))
                .filter(|n| matcher.is_match(n))
                .map(|n| Path::new(base).join(n).to_string_lossy().into_owned())
                .collect();
            if files.is_empty() {
                return Ok(json!({
                    "matches": [],
                    "count": 0,
                    "capped": false,
                    "truncatedLines": 0,
                    "files": 0,
                    "searchedFiles": 0,
                    "errors": [],
                    "source": "local",
                    "paths": [],
                }));
            }
            search_extracted_impl(&state, &app, &session, files, query, &options, request_id).await
        }
        "searchFiles" => {
            let directory = arg_str(&args, 0);
            let pattern = arg_str(&args, 1);
            let query = arg_str(&args, 2);
            let options = args.get(3).cloned().unwrap_or(json!({}));
            let request_id = arg_str(&args, 4);
            let matcher = filename_pattern(&pattern)?;
            if pattern.is_empty() || query.is_empty() || query.chars().count() > 2048 {
                return Err("请填写文件名模式和搜索内容（最多 2048 字符）".to_string());
            }
            let is_regex = options
                .get("regex")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let case_sensitive = options
                .get("caseSensitive")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if is_regex {
                compile_search_regex(&query, case_sensitive)?;
            }

            // Check matching local copies first
            let folder_norm = posix_normalize(&directory).trim_end_matches('/').to_string();
            let folder_key = if folder_norm.is_empty() { "/" } else { &folder_norm };
            let local_paths: Vec<String> = {
                let owner = session.connection_name.lock().unwrap().clone();
                let cfg = state.config.lock().unwrap();
                let mut found = Vec::new();
                let mut seen = HashSet::new();
                for item in &cfg.local_copies {
                    if item.owner != owner {
                        continue;
                    }
                    let rem_norm = posix_normalize(&item.remote);
                    if posix_dirname(&rem_norm) == folder_key
                        && matcher.is_match(posix_basename(&rem_norm))
                    {
                        for p in &item.paths {
                            if fs::metadata(p).map(|m| m.is_file()).unwrap_or(false)
                                && seen.insert(p.clone())
                            {
                                found.push(p.clone());
                            }
                        }
                    }
                }
                found
            };
            if !local_paths.is_empty() {
                return search_extracted_impl(
                    &state,
                    &app,
                    &session,
                    local_paths,
                    query,
                    &options,
                    request_id,
                )
                .await;
            }

            if let Some(doc_arc) = session.document.lock().unwrap().as_ref() {
                if let Some(c) = doc_arc.lock().unwrap().search_cancel.take() {
                    c.store(true, Ordering::Relaxed);
                }
            }
            if let Some(prev) = session.batch_search_cancel.lock().unwrap().take() {
                prev.store(true, Ordering::Relaxed);
            }
            let cancel = Arc::new(AtomicBool::new(false));
            *session.batch_search_cancel.lock().unwrap() = Some(Arc::clone(&cancel));

            let ssh = session
                .ssh
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| "请先连接 SSH".to_string())?;
            let listing = sftp_list_dir(&ssh.sftp, &directory).await?;
            let folder = listing["path"].as_str().unwrap_or(&directory).to_string();
            let mut remote_files: Vec<String> = listing["entries"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|e| !e["directory"].as_bool().unwrap_or(false))
                .filter_map(|e| e["name"].as_str().map(String::from))
                .filter(|n| matcher.is_match(n))
                .map(|n| posix_join(&folder, &n))
                .collect();
            remote_files.sort();
            prioritize_open_file(&state, &session, &mut remote_files, true);

            let total_files = remote_files.len();
            let mut all_matches: Vec<Value> = Vec::new();
            let mut total_count = 0usize;
            let mut truncated_lines = 0usize;
            let mut searched_files = 0usize;
            let mut errors: Vec<String> = Vec::new();

            for (idx, remote) in remote_files.iter().enumerate() {
                if cancel.load(Ordering::Relaxed) {
                    return Err("搜索已取消".to_string());
                }
                let base_name = posix_basename(remote).to_string();
                let raw_path = state
                    .cache_root
                    .join(format!("{}-batch", uuid::Uuid::new_v4()));
                let unpacked_path = PathBuf::from(format!("{}.log", raw_path.to_string_lossy()));
                let match_start = all_matches.len();

                let step_res: Result<(), String> = async {
                    if is_archive_name(remote) {
                        return Err("请先解压归档；批量搜索支持普通日志和 .gz".to_string());
                    }
                    let attrs = sftp_stat(&ssh.sftp, remote).await?;
                    download_remote_to_file(
                        &ssh.sftp,
                        remote,
                        0,
                        attrs.size,
                        &raw_path,
                        false,
                        &cancel,
                        |bytes, sz| {
                            state.emit_session(
                                &app,
                                &session.id,
                                json!({
                                    "type": "batch-search-progress",
                                    "requestId": request_id,
                                    "file": base_name,
                                    "fileIndex": idx + 1,
                                    "files": total_files,
                                    "bytes": bytes,
                                    "size": sz,
                                }),
                            );
                        },
                    )
                    .await?;
                    let after = sftp_stat(&ssh.sftp, remote).await?;
                    if after.size != attrs.size || after.mtime != attrs.mtime {
                        return Err("下载时文件发生变化".to_string());
                    }
                    let searchable = if remote.to_ascii_lowercase().ends_with(".gz") {
                        let r = raw_path.clone();
                        let u = unpacked_path.clone();
                        let c = Arc::clone(&cancel);
                        tokio::task::spawn_blocking(move || gunzip_to_file(&r, &u, &c))
                            .await
                            .map_err(|e| e.to_string())??;
                        unpacked_path.clone()
                    } else {
                        raw_path.clone()
                    };
                    let q_clone = query.clone();
                    let c_clone = Arc::clone(&cancel);
                    let found = tokio::task::spawn_blocking(move || {
                        search_file(
                            &searchable,
                            &q_clone,
                            &SearchOptions {
                                regex: is_regex,
                                case_sensitive,
                                collect_positions: false,
                            },
                            &c_clone,
                            Some(Duration::from_secs(30)),
                            |_| {},
                        )
                    })
                    .await
                    .map_err(|e| e.to_string())??;

                    if cancel.load(Ordering::Relaxed) {
                        return Err("搜索已取消".to_string());
                    }
                    let mut delta_vals = Vec::new();
                    for m in found.matches {
                        if all_matches.len() >= 10_000 {
                            break;
                        }
                        let mut val = serde_json::to_value(m).unwrap();
                        if let Some(o) = val.as_object_mut() {
                            o.insert("file".into(), json!(remote));
                        }
                        delta_vals.push(val.clone());
                        all_matches.push(val);
                    }
                    total_count += found.count;
                    truncated_lines += found.truncated_lines;
                    searched_files += 1;
                    state.emit_session(
                        &app,
                        &session.id,
                        json!({
                            "type": "batch-search-progress",
                            "requestId": request_id,
                            "file": base_name,
                            "fileIndex": idx + 1,
                            "files": total_files,
                            "result": {
                                "matches": delta_vals,
                                "count": total_count,
                                "capped": total_count > all_matches.len(),
                                "truncatedLines": truncated_lines,
                                "files": total_files,
                                "searchedFiles": searched_files,
                                "errors": errors,
                            }
                        }),
                    );
                    Ok(())
                }
                .await;

                let _ = fs::remove_file(&raw_path);
                let _ = fs::remove_file(&unpacked_path);
                if let Err(err) = step_res {
                    if cancel.load(Ordering::Relaxed) {
                        return Err("搜索已取消".to_string());
                    }
                    all_matches.truncate(match_start);
                    errors.push(format!("{base_name}: {err}"));
                }
            }

            Ok(json!({
                "matches": all_matches,
                "count": total_count,
                "capped": total_count > all_matches.len(),
                "truncatedLines": truncated_lines,
                "files": total_files,
                "searchedFiles": searched_files,
                "errors": errors,
            }))
        }
        "follow" => {
            let enabled = arg_bool(&args, 0, false);
            session.stop_follow();
            if enabled {
                let doc_arc = session
                    .document
                    .lock()
                    .unwrap()
                    .clone()
                    .ok_or_else(|| "文件尚未就绪或是压缩文件".to_string())?;
                {
                    let d = doc_arc.lock().unwrap();
                    if d.index.is_none() || d.gzip {
                        return Err("文件尚未就绪或是压缩文件".to_string());
                    }
                    if d.filter.is_some() {
                        return Err("请先取消筛选再开启实时跟随".to_string());
                    }
                }
                let st = Arc::clone(&state);
                let ap = app.clone();
                let se = Arc::clone(&session);
                let handle = tokio::spawn(async move {
                    let mut interval = tokio::time::interval(Duration::from_millis(1500));
                    interval.tick().await;
                    loop {
                        interval.tick().await;
                        if se.follow_busy.swap(true, Ordering::SeqCst) {
                            continue;
                        }
                        let step = async {
                            let Some(cur_doc) = se.document.lock().unwrap().clone() else {
                                return;
                            };
                            let (doc_id, file, remote, remote_sftp, source_size, mtime, prefix_len, prefix_hash, cancel) = {
                                let d = cur_doc.lock().unwrap();
                                if d.index.is_none() || d.gzip {
                                    return;
                                }
                                (
                                    d.id.clone(),
                                    d.file.clone(),
                                    d.remote.clone(),
                                    d.remote_sftp.clone(),
                                    d.source_size,
                                    d.mtime,
                                    d.prefix_length,
                                    d.prefix_hash.clone(),
                                    Arc::clone(&d.cancel),
                                )
                            };
                            let (new_size, new_mtime, new_prefix) = if let Some(ref rpath) = remote {
                                let Some(sftp) = remote_sftp.or_else(|| {
                                    se.ssh.lock().unwrap().as_ref().map(|s| s.sftp.clone())
                                }) else {
                                    return;
                                };
                                let Ok(attrs) = sftp_stat(&sftp, rpath).await else {
                                    return;
                                };
                                let Ok(pf) =
                                    sha256_remote_prefix(&sftp, rpath, prefix_len, &cancel).await
                                else {
                                    return;
                                };
                                (attrs.size, attrs.mtime as f64, pf)
                            } else {
                                let Ok(meta) = fs::metadata(&file) else { return };
                                let mt = meta
                                    .modified()
                                    .ok()
                                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                    .map(|d| d.as_secs_f64() * 1000.0)
                                    .unwrap_or(0.0);
                                let Ok(pf) = sha256_file_prefix(&file, prefix_len) else {
                                    return;
                                };
                                (meta.len(), mt, pf)
                            };

                            if new_size < source_size
                                || (new_size == source_size && (new_mtime - mtime).abs() > 0.5)
                                || new_prefix != prefix_hash
                            {
                                se.stop_follow();
                                st.emit_session(
                                    &ap,
                                    &se.id,
                                    json!({ "type": "rotated", "id": doc_id }),
                                );
                                return;
                            }
                            if new_size == source_size {
                                return;
                            }
                            if let Some(ref rpath) = remote {
                                let sftp_opt = cur_doc
                                    .lock()
                                    .unwrap()
                                    .remote_sftp
                                    .clone()
                                    .or_else(|| {
                                        se.ssh.lock().unwrap().as_ref().map(|s| s.sftp.clone())
                                    });
                                if let Some(sftp) = sftp_opt {
                                    if let Err(err) = download_remote_to_file(
                                        &sftp,
                                        rpath,
                                        source_size,
                                        new_size,
                                        &file,
                                        true,
                                        &cancel,
                                        |_, _| {},
                                    )
                                    .await
                                    {
                                        se.stop_follow();
                                        st.emit_session(
                                            &ap,
                                            &se.id,
                                            json!({ "type": "document-error", "id": doc_id, "error": err }),
                                        );
                                        return;
                                    }
                                }
                            }
                            {
                                let mut d = cur_doc.lock().unwrap();
                                d.source_size = new_size;
                                d.mtime = new_mtime;
                            }
                            index_document_bg(Arc::clone(&st), ap.clone(), Arc::clone(&se), cur_doc)
                                .await;
                        };
                        step.await;
                        se.follow_busy.store(false, Ordering::SeqCst);
                    }
                });
                *session.follow_abort.lock().unwrap() = Some(handle.abort_handle());
            }
            Ok(json!(enabled))
        }
        "documentBytes" => {
            let id = arg_str(&args, 0);
            let doc_arc = session
                .document
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| "文件尚未就绪或已关闭".to_string())?;
            let file = {
                let d = doc_arc.lock().unwrap();
                if d.id != id || d.index.is_none() {
                    return Err("文件尚未就绪或已关闭".to_string());
                }
                d.file.clone()
            };
            const LIMIT: u64 = 16 * 1024 * 1024;
            let meta = fs::metadata(&file).map_err(|e| format!("无法读取文件: {e}"))?;
            if meta.len() > LIMIT {
                return Err("可靠传输 DB 文件超过 16 MiB".to_string());
            }
            let bytes = fs::read(&file).map_err(|e| format!("无法读取文件: {e}"))?;
            if bytes.len() as u64 > LIMIT {
                return Err("可靠传输 DB 文件超过 16 MiB".to_string());
            }
            Ok(json!(B64.encode(bytes)))
        }

        // --- SQLite & Capture (PCAP/PCAPNG) ---
        "sqliteRead" => {
            let id = arg_str(&args, 0);
            let table = args.get(1).and_then(|v| v.as_str()).map(String::from);
            let offset = args.get(2).and_then(|v| v.as_i64()).unwrap_or(0);
            let search = args.get(3).cloned();
            let doc_arc = session
                .document
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| "SQLite 文件尚未就绪或已关闭".to_string())?;
            let file = {
                let d = doc_arc.lock().unwrap();
                if d.id != id || !d.sqlite_ready {
                    return Err("SQLite 文件尚未就绪或已关闭".to_string());
                }
                d.file.clone()
            };
            tokio::task::spawn_blocking(move || {
                read_sqlite(&file, table.as_deref(), offset, search.as_ref())
            })
            .await
            .map_err(|e| e.to_string())?
        }
        "chooseCapture" => {
            let Some(chosen) = pick_single_file(
                &app,
                "打开抓包文件",
                &[
                    ("抓包文件", &["pcap", "pcapng", "cap", "gz"]),
                    ("所有文件", &["*"]),
                ],
            )
            .await
            else {
                return Ok(Value::Null);
            };
            let resolved = fs::canonicalize(&chosen).map_err(|e| format!("无法访问文件: {e}"))?;
            if let Some(parent) = resolved.parent() {
                session
                    .local_roots
                    .lock()
                    .unwrap()
                    .insert(parent.to_path_buf());
            }
            Ok(json!(resolved.to_string_lossy()))
        }
        "captureRead" => {
            let id = arg_str(&args, 0);
            let options = args.get(1).cloned().unwrap_or(json!({}));
            let doc_arc = session
                .document
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| "抓包文件尚未就绪或已关闭".to_string())?;
            let mut d = doc_arc.lock().unwrap();
            if d.id != id || !d.capture_ready {
                return Err("抓包文件尚未就绪或已关闭".to_string());
            }
            let cap = d
                .capture_data
                .as_mut()
                .ok_or_else(|| "抓包数据不可用".to_string())?;
            cap.query(&options)
        }
        "captureDetail" => {
            let id = arg_str(&args, 0);
            let number = arg_u64(&args, 1, 0) as usize;
            let doc_arc = session
                .document
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| "抓包文件尚未就绪或已关闭".to_string())?;
            let d = doc_arc.lock().unwrap();
            if d.id != id || !d.capture_ready {
                return Err("抓包文件尚未就绪或已关闭".to_string());
            }
            let cap = d
                .capture_data
                .as_ref()
                .ok_or_else(|| "抓包数据不可用".to_string())?;
            cap.detail(number)
        }

        // --- File Transfer, Batch Transfer, Extraction, Tasks ---
        "cancelTask" => {
            let id = arg_str(&args, 0);
            if let Some(c) = session.tasks.lock().unwrap().get(&id) {
                c.store(true, Ordering::Relaxed);
            }
            Ok(Value::Null)
        }
        "download" => {
            let remote_file = arg_str(&args, 0);
            let origin_label = session
                .connection_origin
                .lock()
                .unwrap()
                .as_ref()
                .map(|o| o.label.clone());
            let dl_dir = PathBuf::from(state.config.lock().unwrap().directories.download.clone());
            run_task(
                Arc::clone(&state),
                app.clone(),
                Arc::clone(&session),
                "下载",
                origin_label,
                |cancel, report| async move {
                    download_into(
                        &state,
                        &app,
                        &session,
                        &remote_file,
                        &dl_dir,
                        &cancel,
                        |p| report(p),
                    )
                    .await
                },
            )
            .await
        }
        "upload" => {
            let directory = arg_str(&args, 0);
            let dropped_files = args.get(1).and_then(|v| {
                if v.is_null() {
                    None
                } else {
                    Some(v.clone())
                }
            });
            let overwrite = arg_bool(&args, 2, false);
            let ssh = session
                .ssh
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| "请先连接 SSH".to_string())?;
            let origin_label = session
                .connection_origin
                .lock()
                .unwrap()
                .as_ref()
                .map(|o| o.label.clone());
            let target_dir = if directory.is_empty() { "." } else { &directory };
            let folder = sftp_realpath(&ssh.sftp, target_dir).await?;
            let attrs = sftp_stat(&ssh.sftp, &folder).await?;
            if !attrs.is_dir {
                return Err("上传目标必须是远程文件夹".to_string());
            }
            let files: Vec<String> = match dropped_files {
                Some(val) => {
                    let arr = val
                        .as_array()
                        .ok_or_else(|| "拖入文件路径无效".to_string())?;
                    if arr.is_empty() || arr.len() > 1000 {
                        return Err("拖入文件路径无效".to_string());
                    }
                    let mut out = Vec::with_capacity(arr.len());
                    for item in arr {
                        let s = item
                            .as_str()
                            .ok_or_else(|| "拖入文件路径无效".to_string())?;
                        if !Path::new(s).is_absolute() {
                            return Err("拖入文件路径无效".to_string());
                        }
                        out.push(s.to_string());
                    }
                    out
                }
                None => {
                    let Some(chosen) =
                        pick_multiple_files(&app, &format!("上传文件到 {folder}")).await
                    else {
                        return Ok(Value::Null);
                    };
                    if chosen.is_empty() {
                        return Ok(Value::Null);
                    }
                    chosen
                }
            };

            run_task(
                Arc::clone(&state),
                app.clone(),
                Arc::clone(&session),
                "上传",
                origin_label,
                |cancel, report| async move {
                    upload_files(&ssh.sftp, &files, &folder, overwrite, &cancel, |p| {
                        report(p)
                    })
                    .await
                },
            )
            .await
        }
        "batchTransfer" => {
            let directory = arg_str(&args, 0);
            let pattern = arg_str(&args, 1);
            let unpack = arg_bool(&args, 2, false);
            if pattern.is_empty() {
                return Err("请先填写文件名匹配模式".to_string());
            }
            let matcher = filename_pattern(&pattern)?;
            let ssh = session
                .ssh
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| "请先连接 SSH".to_string())?;
            let listing = sftp_list_dir(&ssh.sftp, &directory).await?;
            let folder = listing["path"].as_str().unwrap_or(&directory).to_string();
            let mut files: Vec<(String, u64)> = listing["entries"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|e| !e["directory"].as_bool().unwrap_or(false))
                .filter_map(|e| {
                    let n = e["name"].as_str()?.to_string();
                    let sz = e["size"].as_u64().unwrap_or(0);
                    if matcher.is_match(&n) {
                        Some((n, sz))
                    } else {
                        None
                    }
                })
                .collect();
            files.sort_by(|a, b| a.0.cmp(&b.0));
            if files.is_empty() {
                return Err("当前目录没有匹配的文件".to_string());
            }

            let dirs = state.config.lock().unwrap().directories.clone();
            let dl_folder = PathBuf::from(&dirs.download);
            let ext_folder = PathBuf::from(&dirs.extract);
            let owner = session.connection_name.lock().unwrap().clone();
            let origin = session
                .connection_origin
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| "请先连接 SSH".to_string())?;
            let kind = if unpack { "批量下载解压" } else { "批量下载" };

            run_task(
                Arc::clone(&state),
                app.clone(),
                Arc::clone(&session),
                kind,
                Some(origin.label.clone()),
                |cancel, report| async move {
                    let total_files = files.len();
                    let total_size: u64 = files.iter().map(|(_, s)| *s).sum();
                    let mut bytes_total = 0u64;
                    let mut completed = 0usize;
                    let mut downloaded_count = 0usize;
                    let mut failed = 0usize;
                    let mut errors: Vec<String> = Vec::new();
                    let mut paths: Vec<String> = Vec::new();

                    for (idx, (fname, _fsize)) in files.iter().enumerate() {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let remote_full = posix_join(&folder, fname);
                        let mut downloaded_dest: Option<String> = None;
                        let step: Result<(), String> = async {
                            let dl = download_into(
                                &state,
                                &app,
                                &session,
                                &remote_full,
                                &dl_folder,
                                &cancel,
                                |p| {
                                    report(json!({
                                        "bytes": bytes_total,
                                        "size": total_size,
                                        "file": fname,
                                        "fileIndex": idx + 1,
                                        "files": total_files,
                                        "completedFiles": completed,
                                        "failedFiles": failed,
                                        "phase": "下载",
                                        "currentBytes": p.get("bytes").and_then(|v| v.as_u64()).unwrap_or(0),
                                        "currentSize": p.get("size").and_then(|v| v.as_u64()).unwrap_or(0),
                                    }));
                                },
                            )
                            .await?;
                            let dest_str = dl["destination"].as_str().unwrap_or("").to_string();
                            let dl_bytes = dl["bytes"].as_u64().unwrap_or(0);
                            downloaded_dest = Some(dest_str.clone());
                            bytes_total += dl_bytes;
                            downloaded_count += 1;

                            if unpack && is_extractable_name(fname) {
                                let dest_dir = extraction_path(
                                    &ext_folder,
                                    &origin.host,
                                    &remote_full,
                                    Local::now(),
                                );
                                if let Some(parent) = dest_dir.parent() {
                                    fs::create_dir_all(parent)
                                        .map_err(|e| format!("创建解压目录失败: {e}"))?;
                                }
                                let src_p = PathBuf::from(&dest_str);
                                let dst_p = dest_dir.clone();
                                let orig_n = fname.clone();
                                let c_clone = Arc::clone(&cancel);
                                let r_clone = Arc::clone(&report);
                                let fn_c = fname.clone();
                                let ext_res = tokio::task::spawn_blocking(move || {
                                    extract_archive(
                                        &src_p,
                                        &dst_p,
                                        &c_clone,
                                        |cur_b, _| {
                                            r_clone(json!({
                                                "bytes": bytes_total,
                                                "size": total_size,
                                                "file": fn_c,
                                                "fileIndex": idx + 1,
                                                "files": total_files,
                                                "completedFiles": completed,
                                                "failedFiles": failed,
                                                "phase": "解压",
                                                "currentBytes": cur_b,
                                            }));
                                        },
                                        Some(&orig_n),
                                        true,
                                    )
                                })
                                .await
                                .map_err(|e| e.to_string())??;
                                remember_local(
                                    &state,
                                    &app,
                                    &session,
                                    Some(&remote_full),
                                    &ext_res.paths,
                                    Some(&owner),
                                )?;
                                for p in &ext_res.paths {
                                    session.extracted_files.lock().unwrap().insert(p.clone());
                                }
                                paths.extend(ext_res.paths);
                            } else {
                                session.extracted_files.lock().unwrap().insert(dest_str.clone());
                                paths.push(dest_str);
                            }
                            completed += 1;
                            Ok(())
                        }
                        .await;

                        if let Err(err) = step {
                            if cancel.load(Ordering::Relaxed) {
                                if let Some(d) = downloaded_dest {
                                    if !paths.contains(&d) {
                                        session.extracted_files.lock().unwrap().insert(d.clone());
                                        paths.push(d);
                                    }
                                }
                                break;
                            }
                            failed += 1;
                            errors.push(format!("{fname}: {err}"));
                        }
                        report(json!({
                            "bytes": bytes_total,
                            "size": total_size,
                            "file": fname,
                            "fileIndex": idx + 1,
                            "files": total_files,
                            "completedFiles": completed,
                            "failedFiles": failed,
                            "phase": "已处理",
                        }));
                    }

                    sort_extracted_paths(&mut paths);
                    {
                        let mut cfg = state.config.lock().unwrap();
                        cfg.last_local_paths = paths.clone();
                        let _ = cfg.save(&state.config_path);
                    }
                    let open_path = paths.first().cloned();
                    Ok(json!({
                        "destination": dirs.download,
                        "origin": origin.label,
                        "bytes": bytes_total,
                        "files": total_files,
                        "completedFiles": completed,
                        "downloadedFiles": downloaded_count,
                        "failedFiles": failed,
                        "errors": errors,
                        "paths": paths,
                        "cancelled": cancel.load(Ordering::Relaxed),
                        "error": errors.join("；"),
                        "openPath": open_path,
                    }))
                },
            )
            .await
        }
        "extractLocalMatches" => {
            let directory = arg_str(&args, 0);
            let pattern = arg_opt_str(&args, 1).unwrap_or_else(|| "*".to_string());
            let matcher = filename_pattern(&pattern)?;
            let listing = list_local_directory(&session, &directory)?;
            let base_dir = listing["path"].as_str().unwrap_or("").to_string();
            let files: Vec<String> = listing["entries"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|e| !e["directory"].as_bool().unwrap_or(false))
                .filter_map(|e| e["name"].as_str().map(String::from))
                .filter(|n| is_extractable_name(n) && matcher.is_match(n))
                .collect();
            if files.is_empty() {
                return Err(
                    "当前匹配结果中没有可解压的文件（支持 .gz、.zip、.tar、.tar.gz、.tgz）"
                        .to_string(),
                );
            }
            let extract_folder =
                PathBuf::from(state.config.lock().unwrap().directories.extract.clone());
            fs::create_dir_all(&extract_folder).map_err(|e| format!("创建解压目录失败: {e}"))?;

            run_task(
                Arc::clone(&state),
                app.clone(),
                Arc::clone(&session),
                "本地批量解压",
                None,
                |cancel, report| async move {
                    let total_files = files.len();
                    let mut destination = extract_folder.to_string_lossy().into_owned();
                    let mut completed = 0usize;
                    let mut failed = 0usize;
                    let mut errors: Vec<String> = Vec::new();
                    let mut paths: Vec<String> = Vec::new();
                    let mut bytes_total = 0u64;

                    for (idx, fname) in files.iter().enumerate() {
                        if cancel.load(Ordering::Relaxed) {
                            break;
                        }
                        let full = Path::new(&base_dir).join(fname);
                        let step: Result<(), String> = async {
                            let (source, _) =
                                authorized_local_path(&session, &full.to_string_lossy())?;
                            if !fs::metadata(&source).map(|m| m.is_file()).unwrap_or(false) {
                                return Err("请选择压缩文件".to_string());
                            }
                            let src_c = source.clone();
                            let root_c = extract_folder.clone();
                            let c_clone = Arc::clone(&cancel);
                            let r_clone = Arc::clone(&report);
                            let fn_c = fname.clone();
                            let ext_res = tokio::task::spawn_blocking(move || {
                                extract_local_archive(&src_c, &root_c, &c_clone, |cur_b, _| {
                                    r_clone(json!({
                                        "file": fn_c,
                                        "fileIndex": idx + 1,
                                        "files": total_files,
                                        "completedFiles": completed,
                                        "failedFiles": failed,
                                        "bytes": bytes_total,
                                        "phase": "解压",
                                        "currentBytes": cur_b,
                                    }));
                                })
                            })
                            .await
                            .map_err(|e| e.to_string())??;
                            destination = ext_res.destination.to_string_lossy().into_owned();
                            register_local_extraction(
                                &state,
                                &source.to_string_lossy(),
                                &ext_res.paths,
                            );
                            bytes_total += ext_res.bytes;
                            paths.extend(ext_res.paths);
                            completed += 1;
                            Ok(())
                        }
                        .await;
                        if let Err(err) = step {
                            if cancel.load(Ordering::Relaxed) {
                                break;
                            }
                            failed += 1;
                            errors.push(format!("{fname}: {err}"));
                        }
                    }

                    let _ = remember_local(&state, &app, &session, None, &paths, None);
                    let open_path = paths.first().cloned();
                    Ok(json!({
                        "destination": destination,
                        "files": total_files,
                        "completedFiles": completed,
                        "failedFiles": failed,
                        "errors": errors,
                        "paths": paths,
                        "bytes": bytes_total,
                        "cancelled": cancel.load(Ordering::Relaxed),
                        "error": errors.join("；"),
                        "openPath": open_path,
                    }))
                },
            )
            .await
        }
        "extract" => {
            let mut remote_file = arg_opt_str(&args, 0);
            let local_flag = arg_bool(&args, 1, false);
            let mut local_source: Option<PathBuf> = None;
            if local_flag {
                if let Some(rf) = remote_file.take() {
                    local_source = Some(authorized_local_path(&session, &rf)?.0);
                }
            }
            if local_source.is_none() && remote_file.is_none() {
                let Some(chosen) = pick_single_file(&app, "选择本地压缩日志", &[]).await else {
                    return Ok(Value::Null);
                };
                local_source = Some(PathBuf::from(chosen));
            }
            let extract_root =
                PathBuf::from(state.config.lock().unwrap().directories.extract.clone());
            fs::create_dir_all(&extract_root).map_err(|e| format!("创建解压目录失败: {e}"))?;
            let owner = session.connection_name.lock().unwrap().clone();
            let origin = session.connection_origin.lock().unwrap().clone();
            let task_origin = if remote_file.is_some() {
                origin.as_ref().map(|o| o.label.clone())
            } else {
                None
            };

            run_task(
                Arc::clone(&state),
                app.clone(),
                Arc::clone(&session),
                "解压",
                task_origin.clone(),
                |cancel, report| async move {
                    let mut temp_archive: Option<PathBuf> = None;
                    let archive_path = if let Some(ref rf) = remote_file {
                        let ssh = session
                            .ssh
                            .lock()
                            .unwrap()
                            .clone()
                            .ok_or_else(|| "请先连接 SSH".to_string())?;
                        let base = posix_basename(rf);
                        let tmp = state
                            .cache_root
                            .join(format!("{}-{base}", uuid::Uuid::new_v4()));
                        let attrs = sftp_stat(&ssh.sftp, rf).await?;
                        let r_clone = Arc::clone(&report);
                        let copied = download_remote_to_file(
                            &ssh.sftp,
                            rf,
                            0,
                            attrs.size,
                            &tmp,
                            false,
                            &cancel,
                            |bytes, size| {
                                r_clone(json!({ "bytes": bytes, "size": size }));
                            },
                        )
                        .await;
                        match copied {
                            Ok(bytes) => {
                                let after = sftp_stat(&ssh.sftp, rf).await?;
                                if bytes != attrs.size
                                    || after.size != attrs.size
                                    || after.mtime != attrs.mtime
                                {
                                    let _ = fs::remove_file(&tmp);
                                    return Err("远程归档在下载过程中改变，请重试".to_string());
                                }
                            }
                            Err(e) => {
                                let _ = fs::remove_file(&tmp);
                                return Err(e);
                            }
                        }
                        temp_archive = Some(tmp.clone());
                        tmp
                    } else {
                        local_source.clone().unwrap()
                    };

                    let res = if let Some(ref rf) = remote_file {
                        let host = origin
                            .as_ref()
                            .map(|o| o.host.as_str())
                            .unwrap_or("device");
                        let dest = extraction_path(&extract_root, host, rf, Local::now());
                        if let Some(parent) = dest.parent() {
                            fs::create_dir_all(parent)
                                .map_err(|e| format!("创建解压目录失败: {e}"))?;
                        }
                        let orig_name = posix_basename(rf).to_string();
                        let src_c = archive_path.clone();
                        let dst_c = dest.clone();
                        let c_clone = Arc::clone(&cancel);
                        let r_clone = Arc::clone(&report);
                        tokio::task::spawn_blocking(move || {
                            extract_archive(
                                &src_c,
                                &dst_c,
                                &c_clone,
                                |bytes, files| {
                                    r_clone(json!({ "bytes": bytes, "files": files }));
                                },
                                Some(&orig_name),
                                true,
                            )
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    } else {
                        let src_c = archive_path.clone();
                        let root_c = extract_root.clone();
                        let c_clone = Arc::clone(&cancel);
                        let r_clone = Arc::clone(&report);
                        tokio::task::spawn_blocking(move || {
                            extract_local_archive(&src_c, &root_c, &c_clone, |bytes, files| {
                                r_clone(json!({ "bytes": bytes, "files": files }));
                            })
                        })
                        .await
                        .map_err(|e| e.to_string())?
                    };

                    if let Some(tmp) = temp_archive {
                        let _ = fs::remove_file(tmp);
                    }
                    let mut ext = res?;
                    sort_extracted_paths(&mut ext.paths);
                    if remote_file.is_none() {
                        if let Some(ref ls) = local_source {
                            register_local_extraction(
                                &state,
                                &ls.to_string_lossy(),
                                &ext.paths,
                            );
                        }
                    }
                    remember_local(
                        &state,
                        &app,
                        &session,
                        remote_file.as_deref(),
                        &ext.paths,
                        Some(&owner),
                    )?;
                    let open_path = ext.paths.first().cloned();
                    Ok(json!({
                        "destination": ext.destination.to_string_lossy(),
                        "files": ext.files,
                        "bytes": ext.bytes,
                        "paths": ext.paths,
                        "origin": task_origin,
                        "openPath": open_path,
                    }))
                },
            )
            .await
        }

        // --- SSH Terminal ---
        "terminalMode" => {
            let mode = arg_str(&args, 0);
            if !matches!(mode.as_str(), "ssh" | "telnet" | "serial") {
                return Err("终端模式无效".to_string());
            }
            *session.terminal_mode.lock().unwrap() = mode.clone();
            Ok(json!(mode))
        }
        "sshTerminalOpen" => {
            let cols = arg_u64(&args, 0, 80) as u32;
            let rows = arg_u64(&args, 1, 24) as u32;
            *session.terminal_mode.lock().unwrap() = "ssh".to_string();
            let ssh = session
                .ssh
                .lock()
                .unwrap()
                .clone()
                .ok_or_else(|| "请先连接 SSH，再打开 SSH 命令终端".to_string())?;
            let root = PathBuf::from(state.config.lock().unwrap().directories.download.clone());
            let target = session
                .connection_origin
                .lock()
                .unwrap()
                .as_ref()
                .map(|o| o.tag.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    let h = session.connection_host.lock().unwrap().clone();
                    if h.is_empty() {
                        session.connection_name.lock().unwrap().clone()
                    } else {
                        h
                    }
                });
            let ok = session
                .ssh_terminal
                .open(ssh.client.clone(), root, target, cols, rows)
                .await?;
            Ok(json!(ok))
        }
        "sshTerminalWrite" => {
            let text = arg_str(&args, 0);
            session.ssh_terminal.write(&text)?;
            Ok(Value::Null)
        }
        "sshTerminalResize" => {
            let cols = arg_u64(&args, 0, 80) as u32;
            let rows = arg_u64(&args, 1, 24) as u32;
            session.ssh_terminal.resize(cols, rows)?;
            Ok(Value::Null)
        }
        "sshTerminalClose" => {
            session.ssh_terminal.close();
            Ok(Value::Null)
        }
        "confirmLogOverwrite" => Ok(json!(confirm_dialog(
            &app,
            "覆盖当前日志",
            "清空当前会话日志并覆盖写入？此操作无法撤销，其他日志文件不受影响。",
            "清空并覆盖",
        )
        .await)),
        "sshTerminalRecording" => {
            let mode = arg_str(&args, 0);
            let append = arg_bool(&args, 1, true);
            if !matches!(mode.as_str(), "none" | "printable" | "all") {
                return Err("日志类型无效".to_string());
            }
            {
                let mut cfg = state.config.lock().unwrap();
                cfg.ssh_log_mode = mode.clone();
                cfg.save(&state.config_path)?;
            }
            if mode != "none" && !append {
                session.ssh_terminal.overwrite().await?;
            }
            state.emit_session(&app, &session.id, json!({ "type": "local-files-changed" }));
            if mode == "none" {
                Ok(Value::Null)
            } else {
                Ok(session
                    .ssh_terminal
                    .output_file()
                    .map(Value::String)
                    .unwrap_or(Value::Null))
            }
        }
        "sshTerminalSaveOutput" => {
            session.ssh_terminal.drain().await;
            if session.ssh_terminal.output_file().is_none() {
                return Err("尚无 SSH 命令终端会话输出".to_string());
            }
            let host = terminal_log_target(&session.ssh_terminal.output_target());
            let ts = Utc::now()
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                .replace([':', '.'], "-");
            let Some(chosen) = pick_save_file(
                &app,
                "保存 SSH 终端输出",
                &default_downloads_dir(),
                &format!("ssh-{host}-{ts}.txt"),
                &[("文本日志", &["txt", "log"])],
            )
            .await
            else {
                return Ok(Value::Null);
            };
            session
                .ssh_terminal
                .copy_output(Path::new(&chosen))
                .await?;
            Ok(json!(chosen))
        }

        // --- Physical serial ports ---
        "serialPorts" => tokio::task::spawn_blocking(serial::list_ports)
            .await
            .map_err(|e| format!("枚举串口失败：{e}"))?,
        "serialConnect" => {
            let node = serde_json::from_value(args.into_iter().next().unwrap_or(Value::Null))
                .map_err(|_| "串口节点参数无效".to_string())?;
            *session.terminal_mode.lock().unwrap() = "serial".to_string();
            session.serial.connect(node, |target| {
                let cfg = state.config.lock().unwrap();
                if session.closing.load(Ordering::Acquire) || !cfg.serial_enabled {
                    return Err("串口功能已关闭".to_string());
                }
                session.serial_output.start(PathBuf::from(&cfg.directories.download), target);
                Ok(())
            }).await?;
            Ok(Value::Null)
        }
        "serialWrite" => {
            session.serial.write(arg_str(&args, 0)).await?;
            Ok(Value::Null)
        }
        "serialClose" => {
            session.serial.close().await;
            Ok(Value::Null)
        }
        "serialSetKeepalive" => {
            let enabled = args
                .first()
                .and_then(Value::as_bool)
                .ok_or("空闲保活开关无效")?;
            let interval_secs = arg_u64(&args, 1, 60);
            let payload = arg_str(&args, 2);
            session
                .serial
                .set_keepalive(enabled, interval_secs, payload)
                .await?;
            Ok(Value::Null)
        }

        // --- Direct Telnet & Web Telnet ---
        "telnetConnect" => {
            let host = arg_str(&args, 0);
            let port = arg_u64(&args, 1, 23);
            let name = arg_str(&args, 2);
            if port == 0 || port > 65535 {
                return Err("Telnet 地址或端口无效".to_string());
            }
            let token = session.cancel_terminal_pending();
            {
                let safe_host: String = host
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || matches!(c, '.' | '-') {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                *session.telnet_conn_ctx.lock().unwrap() = format!("direct {safe_host}:{port}");
            }
            session.web_telnet.close();
            session.web_telnet_active.store(false, Ordering::SeqCst);
            session.telnet.close();
            let dl_dir = PathBuf::from(state.config.lock().unwrap().directories.download.clone());
            session.check_terminal_token(token)?;
            session.telnet_output.start(dl_dir, telnet_log_target_direct(&host, port as u16, &name));
            session.telnet.connect(&host, port as u16).await?;
            session.check_terminal_token(token)?;
            Ok(json!(true))
        }
        "telnetWrite" => {
            let text = arg_str(&args, 0);
            if session.web_telnet_active.load(Ordering::SeqCst) {
                session.web_telnet.write(&text)?;
            } else {
                session.telnet.write(&text)?;
            }
            Ok(Value::Null)
        }
        "telnetClose" => {
            session.cancel_terminal_pending();
            session.telnet.close();
            session.web_telnet.close();
            state.emit_session(
                &app,
                &session.id,
                json!({ "type": "telnet-status", "message": "已断开" }),
            );
            Ok(Value::Null)
        }
        "telnetSetKeepalive" => {
            let enabled = args
                .first()
                .and_then(Value::as_bool)
                .ok_or("空闲保活开关无效")?;
            if enabled && session.web_telnet_active.load(Ordering::SeqCst) {
                return Err("Web Telnet 请使用界面定时发送选项".to_string());
            }
            let interval_secs = arg_u64(&args, 1, 60);
            let payload = arg_str(&args, 2);
            let display = arg_str(&args, 3);
            session
                .telnet
                .set_keepalive(enabled, interval_secs, payload, display)
                .await?;
            Ok(Value::Null)
        }
        "telnetRecording" | "serialRecording" => {
            let mode = arg_str(&args, 0);
            let append = arg_bool(&args, 1, true);
            if !matches!(mode.as_str(), "none" | "printable" | "all") {
                return Err("日志类型无效".to_string());
            }
            let output = {
                let mut cfg = state.config.lock().unwrap();
                let output = if method == "serialRecording" {
                    cfg.serial_log_mode = mode.clone();
                    &session.serial_output
                } else {
                    cfg.telnet_log_mode = mode.clone();
                    &session.telnet_output
                };
                cfg.save(&state.config_path)?;
                output
            };
            let file = if mode == "none" { None } else { output.apply(append)? };
            state.emit_session(&app, &session.id, json!({ "type": "local-files-changed" }));
            Ok(json!(file))
        }
        "telnetSaveOutput" | "serialSaveOutput" => {
            let (protocol, label, output) = if method == "serialSaveOutput" {
                ("serial", "串口", &session.serial_output)
            } else {
                ("telnet", "Telnet", &session.telnet_output)
            };
            let (file, target) = output.current().ok_or_else(|| format!("尚无 {label} 会话输出"))?;
            let ts = Utc::now()
                .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                .replace([':', '.'], "-");
            let Some(chosen) = pick_save_file(
                &app,
                &format!("保存 {label} 输出"),
                &default_downloads_dir(),
                &format!("{protocol}-{}-{ts}.txt", terminal_log_target(&target)),
                &[("文本日志", &["txt", "log"])],
            )
            .await
            else {
                return Ok(Value::Null);
            };
            let destination = chosen.clone();
            tokio::task::spawn_blocking(move || -> std::io::Result<()> {
                if Path::new(&destination).exists() && same_file::is_same_file(&file, &destination)? {
                    return Ok(());
                }
                let source = File::open(file)?;
                let length = source.metadata()?.len();
                std::io::copy(&mut source.take(length), &mut File::create(destination)?)?;
                Ok(())
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| format!("保存 {label} 输出失败：{e}"))?;
            Ok(json!(chosen))
        }
        "webTelnetPassword" => {
            let address = normalize_web_address(&arg_str(&args, 0))?;
            let username = arg_str(&args, 1);
            let password = arg_str(&args, 2);
            let remember = arg_bool(&args, 3, false);
            let id = web_password_id(&address, &username);
            if !remember {
                state.credentials.set(&id, None).await?;
                Ok(json!(false))
            } else if !password.is_empty() {
                state.credentials.set(&id, Some(&password)).await?;
                Ok(json!(true))
            } else {
                Ok(json!(!state.credentials.get(&id).await?.is_empty()))
            }
        }
        "webTelnetLogin" => {
            let address = normalize_web_address(&arg_str(&args, 0))?;
            let username = arg_str(&args, 1);
            let mut password = arg_str(&args, 2);
            if password.is_empty() {
                if let Some(existing) = session.web_login_session.lock().unwrap().as_ref() {
                    if existing.address == address && existing.username == username.trim() {
                        return Ok(json!({ "tenantId": existing.tenant_id }));
                    }
                }
                password = state
                    .credentials
                    .get(&web_password_id(&address, &username))
                    .await?;
            }
            *session.web_login_session.lock().unwrap() = None;
            let login = web_login(&address, &username, &password).await?;
            let tenant_id = login.tenant_id.clone();
            *session.web_login_session.lock().unwrap() = Some(login);
            Ok(json!({ "tenantId": tenant_id }))
        }
        "webTelnetSearchDevices" => {
            let address = normalize_web_address(&arg_str(&args, 0))?;
            let keyword = arg_str(&args, 1);
            let login = session
                .web_login_session
                .lock()
                .unwrap()
                .clone()
                .filter(|s| s.address == address)
                .ok_or_else(|| "请先登录当前 Web 服务".to_string())?;
            let results = search_devices(&address, &login, &keyword).await?;
            Ok(json!(results))
        }
        "webTelnetSetPeriodicSend" => {
            let enabled = args.first()
                .and_then(Value::as_bool)
                .ok_or("定时发送开关无效")?;
            let connection_id = arg_str(&args, 1);
            session.web_telnet
                .set_periodic_send(enabled, &connection_id)
                .await?;
            Ok(Value::Null)
        }
        "webTelnetConnect" => {
            let address = normalize_web_address(&arg_str(&args, 0))?;
            let device = arg_str(&args, 1);
            let mut token = arg_str(&args, 2);
            let identity = args.get(3).cloned().unwrap_or(json!({}));
            let attempt = session.cancel_terminal_pending();
            {
                let safe_dev: String = device
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || matches!(c, '.' | '-') {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                *session.telnet_conn_ctx.lock().unwrap() =
                    format!("web {address} device={safe_dev}");
            }
            session.telnet.close();
            session.web_telnet.close();
            session.web_telnet_active.store(true, Ordering::SeqCst);
            let dl_dir = PathBuf::from(state.config.lock().unwrap().directories.download.clone());
            let name = identity.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let dev_name = identity
                .get("deviceName")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            session.check_terminal_token(attempt)?;
            session.telnet_output.start(dl_dir, telnet_log_target_web(&device, &address, name, dev_name));
            if token.is_empty() {
                let login = session
                    .web_login_session
                    .lock()
                    .unwrap()
                    .clone()
                    .filter(|s| s.address == address)
                    .ok_or_else(|| "请先登录当前 Web 服务".to_string())?;
                token = get_telnet_token(&address, &login).await?;
            }
            session.check_terminal_token(attempt)?;
            session.web_telnet.connect(&address, &device, &token).await?;
            Ok(Value::Null)
        }

        _ => Err(format!("未知操作: {method}")),
    }
}

#[tauri::command]
async fn viewer_invoke(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    method: String,
    args: Vec<Value>,
) -> Result<Value, String> {
    let state = Arc::clone(state.inner());
    if method == "sessionInvoke" {
        let id = arg_str(&args, 0);
        let inner_method = arg_str(&args, 1);
        if inner_method == "sessionInvoke" || inner_method == "sessionClose" {
            return Err("会话操作无效".to_string());
        }
        let inner_args = args
            .get(2)
            .and_then(|v| v.as_array())
            .cloned()
            .ok_or_else(|| "会话操作无效".to_string())?;
        let session = state.get_or_create_session(&id, &app)?;
        if session.closing.load(Ordering::Relaxed) {
            return Err("会话正在关闭".to_string());
        }
        return dispatch_method(state, app, session, &inner_method, inner_args).await;
    }

    if method == "legacyLocalStorage" {
        let items = legacy_storage::read_legacy_local_storage(&legacy_electron_data_dirs());
        return Ok(json!(items));
    }

    if method == "legacyLocalStorage" {
        let map = legacy_storage::read_legacy_local_storage(&legacy_electron_data_dirs());
        return Ok(json!(map));
    }

    if method == "sessionClose" {
        let id = arg_str(&args, 0);
        if let Some(session) = state.get_session(&id) {
            session.closing.store(true, Ordering::SeqCst);
            session.serial.close().await;
            session.cancel_terminal_pending();
            session.telnet.close();
            session.web_telnet.close();
            let _ = disconnect_session(&state, &app, &session, true).await;
            session.ssh_terminal.drain().await;
            state.sessions.lock().unwrap().remove(&id);
        }
        return Ok(Value::Null);
    }

    let session = state.get_or_create_session("default", &app)?;
    dispatch_method(state, app, session, &method, args).await
}

fn legacy_electron_data_dirs() -> Vec<PathBuf> {
    let mut dirs_out = Vec::new();
    if let Some(cfg_dir) = dirs::config_dir() {
        dirs_out.push(cfg_dir.join("ssh-log-viewer"));
        dirs_out.push(cfg_dir.join("SSH Log Viewer"));
    }
    dirs_out
}

fn migrate_legacy_electron_settings(data_dir: &Path) {
    let target = data_dir.join("settings.json");
    if target.exists() {
        return;
    }
    for legacy_dir in legacy_electron_data_dirs() {
        let src = legacy_dir.join("settings.json");
        if src == target || !src.is_file() {
            continue;
        }
        if std::fs::create_dir_all(data_dir).is_ok() && std::fs::copy(&src, &target).is_ok() {
            break;
        }
    }
}

fn migrate_legacy_electron_credentials(data_dir: &Path, credentials: &settings::CredentialStore) {
    if data_dir.join("credentials.json").exists() {
        return;
    }
    for legacy_dir in legacy_electron_data_dirs() {
        let src = legacy_dir.join("credentials.json");
        if src == data_dir.join("credentials.json") || !src.is_file() {
            continue;
        }
        if credentials.migrate_legacy_credentials(&src) > 0 {
            break;
        }
    }
}

#[cfg(target_os = "linux")]
fn configure_linux_webkit() {
    // Prevent WebKitGTK 2.42+ on Linux/NVIDIA from crashing WebKitWebProcess
    // in the DMABUF renderer, which leaves the window stuck on the solid
    // `#101721` background color. Do NOT set WEBKIT_DISABLE_COMPOSITING_MODE=1,
    // as disabling compositing causes scroll-blit ghosting/overlap artifacts.
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
}

#[cfg(target_os = "linux")]
fn attach_linux_webkit_recovery(win: &tauri::WebviewWindow) {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::time::Instant;
    use webkit2gtk::{WebProcessTerminationReason, WebViewExt};

    let _ = win.with_webview(|webview| {
        let crashes: RefCell<VecDeque<Instant>> = RefCell::new(VecDeque::new());
        webview
            .inner()
            .connect_web_process_terminated(move |view, reason| {
                if matches!(reason, WebProcessTerminationReason::TerminatedByApi) {
                    return;
                }
                let now = Instant::now();
                let mut recent = crashes.borrow_mut();
                while recent
                    .front()
                    .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(30))
                {
                    recent.pop_front();
                }
                if recent.len() >= 3 {
                    eprintln!(
                        "[ssh-log-viewer] WebKitWebProcess terminated ({reason:?}) repeatedly; skipping auto-reload"
                    );
                    return;
                }
                recent.push_back(now);
                eprintln!(
                    "[ssh-log-viewer] WebKitWebProcess terminated ({reason:?}); reloading webview"
                );
                view.reload();
            });
    });
}

pub fn run() {
    #[cfg(target_os = "linux")]
    configure_linux_webkit();
    toolbox_updater::ensure_linux_desktop_icon(
        "ssh-log-viewer",
        "Log Viewer",
        include_bytes!("../icons/icon.png"),
    );
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            if let Some(win) = app.get_webview_window("main") {
                if let Some(icon) = app.default_window_icon() {
                    let _ = win.set_icon(icon.clone());
                }
                #[cfg(target_os = "linux")]
                attach_linux_webkit_recovery(&win);
            }
            let data_dir = if let Ok(custom) = std::env::var("VIEWER_DATA_DIR") {
                PathBuf::from(custom)
            } else {
                app.path()
                    .app_data_dir()
                    .unwrap_or_else(|_| {
                        dirs::data_dir()
                            .unwrap_or_else(std::env::temp_dir)
                            .join("ssh-log-viewer")
                    })
            };
            migrate_legacy_electron_settings(&data_dir);
            let state = Arc::new(
                AppState::new(APP_VERSION.to_string(), data_dir.clone())
                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?,
            );
            migrate_legacy_electron_credentials(&data_dir, &state.credentials);
            app.manage(Arc::clone(&state));

            // Schedule periodic auto-update checks (1.5s after launch, then every 6h)
            let updater = Arc::clone(&state.updater);
            let app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(Duration::from_millis(1500)).await;
                loop {
                    if updater.auto_check() {
                        let _ = updater.check(&app_handle).await;
                    }
                    tokio::time::sleep(Duration::from_secs(6 * 60 * 60)).await;
                }
            });
            Ok(())
        })
        .on_page_load(|webview, payload| {
            // A reloaded WebView no longer owns its old tabs. Release exclusive ports.
            if payload.event() == tauri::webview::PageLoadEvent::Started && webview.label() == "main" {
                if let Some(state) = webview.try_state::<Arc<AppState>>() {
                    state.sessions.lock().unwrap().retain(|_, session| {
                        if *session.terminal_mode.lock().unwrap() != "serial" {
                            return true;
                        }
                        // A dedicated tab's UUID will not be reused by the new page.
                        session.closing.store(true, Ordering::Release);
                        session.serial.shutdown();
                        session.close_document(&state.cache_root);
                        false
                    });
                }
            }
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::Destroyed = event {
                if let Some(state) = window.try_state::<Arc<AppState>>() {
                    for session in state.sessions.lock().unwrap().values() {
                        session.closing.store(true, Ordering::Release);
                        session.serial.shutdown();
                    }
                    let _ = fs::remove_dir_all(&state.cache_root);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![viewer_invoke])
        .run(tauri::generate_context!())
        .expect("error while running Log Viewer");
}
