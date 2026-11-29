use crate::settings::posix_join;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

#[derive(Debug, Clone)]
pub struct RemoteStat {
    pub size: u64,
    pub mtime: u32,
    pub is_file: bool,
    pub is_dir: bool,
    pub is_symlink: bool,
}

impl From<FileAttributes> for RemoteStat {
    fn from(a: FileAttributes) -> Self {
        Self {
            size: a.size.unwrap_or(0),
            mtime: a.mtime.unwrap_or(0),
            is_file: a.is_regular(),
            is_dir: a.is_dir(),
            is_symlink: a.is_symlink(),
        }
    }
}

pub async fn sftp_realpath(sftp: &SftpSession, path: &str) -> Result<String, String> {
    sftp.canonicalize(path)
        .await
        .map_err(|e| format!("无法解析远程路径 {path}: {e}"))
}

pub async fn sftp_stat(sftp: &SftpSession, path: &str) -> Result<RemoteStat, String> {
    let attrs = sftp
        .metadata(path)
        .await
        .map_err(|e| format!("无法读取远程文件属性 {path}: {e}"))?;
    Ok(RemoteStat::from(attrs))
}

pub async fn sftp_lstat(sftp: &SftpSession, path: &str) -> Result<Option<RemoteStat>, String> {
    match sftp.symlink_metadata(path).await {
        Ok(attrs) => Ok(Some(RemoteStat::from(attrs))),
        Err(err) => {
            let msg = err.to_string();
            if msg.contains("NoSuchFile")
                || msg.contains("No such file")
                || msg.contains("ENOENT")
            {
                Ok(None)
            } else {
                Err(format!("无法读取远程路径 {path}: {err}"))
            }
        }
    }
}

pub async fn sftp_list_dir(sftp: &SftpSession, directory: &str) -> Result<Value, String> {
    let target = if directory.is_empty() { "." } else { directory };
    let resolved = sftp_realpath(sftp, target).await?;
    let dir = sftp
        .read_dir(&resolved)
        .await
        .map_err(|e| format!("无法读取远程目录 {resolved}: {e}"))?;
    let mut entries: Vec<(bool, String, u64, u32)> = Vec::new();
    for entry in dir {
        let name = entry.file_name();
        if name == "." || name == ".." {
            continue;
        }
        let meta = entry.metadata();
        let is_dir = meta.is_dir();
        entries.push((
            is_dir,
            name,
            meta.size.unwrap_or(0),
            meta.mtime.unwrap_or(0),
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
        "path": resolved,
        "entries": json_entries,
    }))
}

pub async fn read_remote_range(
    sftp: &SftpSession,
    remote_path: &str,
    start: u64,
    end: u64,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    if end <= start {
        return Ok(Vec::new());
    }
    let mut file = sftp
        .open(remote_path)
        .await
        .map_err(|e| format!("无法打开远程文件 {remote_path}: {e}"))?;
    if start > 0 {
        file.seek(SeekFrom::Start(start))
            .await
            .map_err(|e| format!("定位远程文件失败: {e}"))?;
    }
    let total = (end - start) as usize;
    let mut out = Vec::with_capacity(total.min(1024 * 1024));
    let mut buf = vec![0u8; 256 * 1024];
    let mut remaining = total;
    while remaining > 0 {
        if cancel.load(Ordering::Relaxed) {
            return Err("操作已取消".to_string());
        }
        let to_read = remaining.min(buf.len());
        let n = file
            .read(&mut buf[..to_read])
            .await
            .map_err(|e| format!("读取远程文件失败: {e}"))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        remaining -= n;
    }
    Ok(out)
}

pub async fn download_remote_to_file<F>(
    sftp: &SftpSession,
    remote_path: &str,
    start: u64,
    end: u64,
    destination: &Path,
    append: bool,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<u64, String>
where
    F: FnMut(u64, u64),
{
    let mut remote = sftp
        .open(remote_path)
        .await
        .map_err(|e| format!("无法打开远程文件 {remote_path}: {e}"))?;
    if start > 0 {
        remote
            .seek(SeekFrom::Start(start))
            .await
            .map_err(|e| format!("定位远程文件失败: {e}"))?;
    }
    let mut local = if append {
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(destination)
            .map_err(|e| format!("无法打开本地缓存文件: {e}"))?
    } else {
        OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(destination)
            .map_err(|e| format!("无法创建本地文件: {e}"))?
    };
    #[cfg(unix)]
    if !append {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(destination, fs::Permissions::from_mode(0o600));
    }

    let expected = end.saturating_sub(start);
    let mut copied = 0u64;
    let mut buf = vec![0u8; 256 * 1024];
    let mut last_progress = Instant::now();

    while copied < expected {
        if cancel.load(Ordering::Relaxed) {
            return Err("操作已取消".to_string());
        }
        let to_read = ((expected - copied) as usize).min(buf.len());
        let n = remote
            .read(&mut buf[..to_read])
            .await
            .map_err(|e| format!("下载读取失败: {e}"))?;
        if n == 0 {
            break;
        }
        local
            .write_all(&buf[..n])
            .map_err(|e| format!("写入本地文件失败: {e}"))?;
        copied += n as u64;
        if last_progress.elapsed() >= Duration::from_millis(150) {
            on_progress(copied, expected);
            last_progress = Instant::now();
        }
    }
    local.flush().map_err(|e| format!("刷新本地文件失败: {e}"))?;
    on_progress(copied, expected);
    Ok(copied)
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub fn snapshot_command(file: &str, destination: &str, size: u64) -> String {
    let raw = shell_quote(&format!("{destination}.raw"));
    let trap_cmd = shell_quote(&format!("rm -f -- {raw}"));
    format!(
        "umask 077; set -C; trap {trap_cmd} EXIT; head -c {size} < {} > {raw} && test \"$(wc -c < {raw})\" -eq {size} && gzip -c < {raw} > {}",
        shell_quote(file),
        shell_quote(destination)
    )
}

pub fn source_changed(before: &RemoteStat, after: &RemoteStat, allow_append: bool) -> bool {
    if allow_append {
        after.size < before.size || (after.size == before.size && after.mtime != before.mtime)
    } else {
        after.size != before.size || after.mtime != before.mtime
    }
}

// --- SFTP recursive upload (exact port of sftp-upload.cjs) ---

struct UploadEntry {
    local: PathBuf,
    relative: String,
    is_dir: bool,
    size: u64,
    error: Option<String>,
}

fn collect_upload_entries(
    local: &Path,
    relative: &str,
    entries: &mut Vec<UploadEntry>,
    total_size: &mut u64,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("操作已取消".to_string());
    }
    match fs::symlink_metadata(local) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                entries.push(UploadEntry {
                    local: local.to_path_buf(),
                    relative: relative.to_string(),
                    is_dir: false,
                    size: 0,
                    error: Some("不支持上传符号链接".to_string()),
                });
                return Ok(());
            }
            if !meta.is_file() && !meta.is_dir() {
                entries.push(UploadEntry {
                    local: local.to_path_buf(),
                    relative: relative.to_string(),
                    is_dir: false,
                    size: 0,
                    error: Some("仅支持上传普通文件和目录".to_string()),
                });
                return Ok(());
            }
            if meta.is_file() {
                let sz = meta.len();
                *total_size += sz;
                entries.push(UploadEntry {
                    local: local.to_path_buf(),
                    relative: relative.to_string(),
                    is_dir: false,
                    size: sz,
                    error: None,
                });
            } else {
                entries.push(UploadEntry {
                    local: local.to_path_buf(),
                    relative: relative.to_string(),
                    is_dir: true,
                    size: 0,
                    error: None,
                });
                let mut child_names: Vec<String> = match fs::read_dir(local) {
                    Ok(rd) => rd
                        .filter_map(|e| e.ok())
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect(),
                    Err(err) => {
                        entries.last_mut().unwrap().error = Some(err.to_string());
                        return Ok(());
                    }
                };
                child_names.sort();
                for name in child_names {
                    let child_local = local.join(&name);
                    let child_rel = posix_join(relative, &name);
                    collect_upload_entries(&child_local, &child_rel, entries, total_size, cancel)?;
                }
            }
            Ok(())
        }
        Err(err) => {
            entries.push(UploadEntry {
                local: local.to_path_buf(),
                relative: relative.to_string(),
                is_dir: false,
                size: 0,
                error: Some(err.to_string()),
            });
            Ok(())
        }
    }
}

async fn ensure_remote_dir(
    sftp: &SftpSession,
    remote_dir: &str,
    relative: &str,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut current = remote_dir.to_string();
    for seg in relative.split('/').filter(|s| !s.is_empty()) {
        if cancel.load(Ordering::Relaxed) {
            return Err("操作已取消".to_string());
        }
        current = posix_join(&current, seg);
        let stats = match sftp_lstat(sftp, &current).await? {
            Some(st) => st,
            None => {
                if let Err(mkdir_err) = sftp.create_dir(&current).await {
                    match sftp_lstat(sftp, &current).await? {
                        Some(st) => st,
                        None => return Err(format!("创建远程目录失败: {mkdir_err}")),
                    }
                } else {
                    sftp_lstat(sftp, &current)
                        .await?
                        .ok_or_else(|| "创建远程目录后无法验证".to_string())?
                }
            }
        };
        if !stats.is_dir || stats.is_symlink {
            return Err("远程同名路径不是目录，已跳过".to_string());
        }
    }
    Ok(())
}

async fn upload_single_file<F>(
    sftp: &SftpSession,
    local: &Path,
    remote: &str,
    expected_size: u64,
    overwrite: bool,
    cancel: &AtomicBool,
    mut on_bytes: F,
) -> Result<u64, String>
where
    F: FnMut(u64),
{
    if cancel.load(Ordering::Relaxed) {
        return Err("操作已取消".to_string());
    }
    let existing = sftp_lstat(sftp, remote).await?;
    let existing_target = if let Some(target) = existing {
        if overwrite && !target.is_file {
            return Err("远程同名路径不是普通文件，已跳过".to_string());
        }
        if !overwrite {
            return Err("远程同名文件已存在，已跳过".to_string());
        }
        true
    } else {
        false
    };

    let flags = if overwrite && existing_target {
        OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::TRUNCATE
    } else {
        OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::EXCLUDE
    };

    let mut remote_file = sftp
        .open_with_flags(remote, flags)
        .await
        .map_err(|e| format!("无法创建远程文件 {remote}: {e}"))?;

    let copy_res: Result<u64, String> = (async {
        let mut src = File::open(local).map_err(|e| format!("无法读取本地文件: {e}"))?;
        let mut buf = vec![0u8; 65536];
        let mut written = 0u64;
        let mut last_report = Instant::now();
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("操作已取消".to_string());
            }
            let n = src
                .read(&mut buf)
                .map_err(|e| format!("读取本地文件失败: {e}"))?;
            if n == 0 {
                break;
            }
            remote_file
                .write_all(&buf[..n])
                .await
                .map_err(|e| format!("写入远程文件失败: {e}"))?;
            written += n as u64;
            if last_report.elapsed() >= Duration::from_millis(100) {
                on_bytes(written);
                last_report = Instant::now();
            }
        }
        remote_file
            .flush()
            .await
            .map_err(|e| format!("刷新远程文件失败: {e}"))?;
        remote_file
            .shutdown()
            .await
            .map_err(|e| format!("关闭远程文件失败: {e}"))?;
        if cancel.load(Ordering::Relaxed) {
            return Err("操作已取消".to_string());
        }
        if written != expected_size {
            return Err("本地文件在上传过程中改变，请重试".to_string());
        }
        on_bytes(written);
        Ok(written)
    })
    .await;

    if let Err(mut err) = copy_res {
        drop(remote_file);
        if !existing_target {
            if let Err(cleanup_err) = sftp.remove_file(remote).await {
                err.push_str(&format!(
                    "（无法清理未完成的远程文件 {remote}: {cleanup_err}）"
                ));
            }
        }
        return Err(err);
    }

    copy_res
}

pub async fn upload_files<F>(
    sftp: &SftpSession,
    local_files: &[String],
    remote_directory: &str,
    overwrite: bool,
    cancel: &AtomicBool,
    mut report: F,
) -> Result<Value, String>
where
    F: FnMut(Value),
{
    if local_files.is_empty()
        || local_files
            .iter()
            .any(|f| f.is_empty() || f.contains('\0'))
    {
        return Err("请选择要上传的本地文件".to_string());
    }
    if remote_directory.is_empty() || remote_directory.contains('\0') {
        return Err("请选择远程目标目录".to_string());
    }
    let dir_stat = sftp_lstat(sftp, remote_directory)
        .await?
        .ok_or_else(|| "远程目标目录不存在".to_string())?;
    if !dir_stat.is_dir {
        return Err("远程目标不是目录".to_string());
    }

    let mut entries: Vec<UploadEntry> = Vec::new();
    let mut total_size = 0u64;
    for local_str in local_files {
        let local = Path::new(local_str);
        let name = local
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty() && *s != "." && *s != "..")
            .ok_or_else(|| "不能上传文件系统根目录".to_string())?;
        if let Err(err) =
            collect_upload_entries(local, name, &mut entries, &mut total_size, cancel)
        {
            if cancel.load(Ordering::Relaxed) {
                return Ok(json!({
                    "completedFiles": 0,
                    "failedFiles": 0,
                    "errors": [],
                    "paths": [],
                    "bytes": 0,
                    "size": total_size,
                    "files": entries.len(),
                    "cancelled": true,
                }));
            }
            return Err(err);
        }
    }

    let total_files = entries.len();
    let mut completed_files = 0usize;
    let mut failed_files = 0usize;
    let mut errors: Vec<String> = Vec::new();
    let mut paths: Vec<String> = Vec::new();
    let mut bytes_done = 0u64;

    for (idx, entry) in entries.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let remote = posix_join(remote_directory, &entry.relative);
        let send_progress =
            |current_bytes: u64, bytes_acc: u64, done: usize, fail: usize, report: &mut F| {
                report(json!({
                    "phase": "上传",
                    "destination": remote_directory,
                    "bytes": bytes_acc + current_bytes,
                    "size": total_size,
                    "currentBytes": current_bytes,
                    "currentSize": entry.size,
                    "file": entry.relative,
                    "fileIndex": idx + 1,
                    "files": total_files,
                    "completedFiles": done,
                    "failedFiles": fail,
                }));
            };
        send_progress(0, bytes_done, completed_files, failed_files, &mut report);

        let cur_bytes_acc = bytes_done;
        let cur_done = completed_files;
        let cur_fail = failed_files;
        let step_res: Result<u64, String> = async {
            if let Some(ref e) = entry.error {
                return Err(e.clone());
            }
            let dir_rel = if entry.is_dir {
                entry.relative.as_str()
            } else {
                match entry.relative.rsplit_once('/') {
                    Some((parent, _)) => parent,
                    None => "",
                }
            };
            if !dir_rel.is_empty() {
                ensure_remote_dir(sftp, remote_directory, dir_rel, cancel).await?;
            }
            if !entry.is_dir {
                upload_single_file(
                    sftp,
                    &entry.local,
                    &remote,
                    entry.size,
                    overwrite,
                    cancel,
                    |cur| send_progress(cur, cur_bytes_acc, cur_done, cur_fail, &mut report),
                )
                .await
            } else {
                Ok(0)
            }
        }
        .await;

        match step_res {
            Ok(written) => {
                bytes_done += written;
                completed_files += 1;
                paths.push(remote);
            }
            Err(err) => {
                if cancel.load(Ordering::Relaxed) {
                    if err.contains("无法清理未完成的远程文件") {
                        errors.push(err);
                    }
                    break;
                }
                failed_files += 1;
                errors.push(format!("{}: {err}", entry.relative));
            }
        }
        send_progress(0, bytes_done, completed_files, failed_files, &mut report);
    }

    Ok(json!({
        "completedFiles": completed_files,
        "failedFiles": failed_files,
        "errors": errors,
        "paths": paths,
        "bytes": bytes_done,
        "size": total_size,
        "files": total_files,
        "cancelled": cancel.load(Ordering::Relaxed),
    }))
}
