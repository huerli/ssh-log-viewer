use flate2::read::GzDecoder;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const MAX_EXTRACT_BYTES: u64 = 1024 * 1024 * 1024;
pub const MAX_EXTRACT_FILES: usize = 20_000;

#[derive(Debug, Clone)]
pub struct ExtractResult {
    pub destination: PathBuf,
    pub files: usize,
    pub bytes: u64,
    pub paths: Vec<String>,
}

pub fn safe_path(root: &Path, name: &str) -> Result<PathBuf, String> {
    if name.is_empty()
        || name.contains('\\')
        || name.starts_with('/')
        || (name.len() >= 2 && name.as_bytes()[0].is_ascii_alphabetic() && name.as_bytes()[1] == b':')
    {
        return Err(format!("归档路径不安全: {name}"));
    }
    let rel = Path::new(name);
    let mut normalized = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(p) => normalized.push(p),
            Component::CurDir => {}
            _ => return Err(format!("归档路径不安全: {name}")),
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(format!("归档路径不安全: {name}"));
    }
    let root_abs = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let target = root_abs.join(&normalized);
    if !target.starts_with(&root_abs) || target == root_abs {
        return Err(format!("归档路径不安全: {name}"));
    }
    Ok(target)
}

fn copy_limited<R: Read, F: FnMut(u64, usize)>(
    reader: &mut R,
    target: &Path,
    bytes: &mut u64,
    files: usize,
    cancel: &AtomicBool,
    last_progress: &mut Instant,
    on_progress: &mut F,
) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建解压目录失败: {e}"))?;
    }
    let mut out = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(target)
        .map_err(|e| format!("创建解压文件失败: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(target, fs::Permissions::from_mode(0o600));
    }
    let mut buf = [0u8; 65536];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("操作已取消".to_string());
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("解压读取失败: {e}"))?;
        if n == 0 {
            break;
        }
        *bytes = bytes.saturating_add(n as u64);
        if *bytes > MAX_EXTRACT_BYTES {
            return Err("解压内容超过 1GB 限制".to_string());
        }
        out.write_all(&buf[..n])
            .map_err(|e| format!("解压写入失败: {e}"))?;
        if last_progress.elapsed() >= Duration::from_millis(150) {
            on_progress(*bytes, files);
            *last_progress = Instant::now();
        }
    }
    on_progress(*bytes, files);
    Ok(())
}

pub fn extract_archive<F>(
    source: &Path,
    preferred_destination: &Path,
    cancel: &AtomicBool,
    mut on_progress: F,
    original_name: Option<&str>,
    unique: bool,
) -> Result<ExtractResult, String>
where
    F: FnMut(u64, usize),
{
    let mut destination = preferred_destination.to_path_buf();
    let mut idx = 1usize;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("操作已取消".to_string());
        }
        if idx > 1 {
            let base = preferred_destination.to_string_lossy();
            destination = PathBuf::from(format!("{base} ({idx})"));
        }
        match fs::create_dir(&destination) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&destination, fs::Permissions::from_mode(0o700));
                }
                break;
            }
            Err(e) if unique && e.kind() == std::io::ErrorKind::AlreadyExists => {
                idx += 1;
            }
            Err(e) => return Err(format!("创建解压目录失败: {e}")),
        }
    }

    let orig = original_name
        .map(String::from)
        .unwrap_or_else(|| {
            source
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("archive")
                .to_string()
        });
    let lower_source = source.to_string_lossy().to_ascii_lowercase();
    let mut bytes = 0u64;
    let mut files = 0usize;
    let mut paths: Vec<String> = Vec::new();
    let mut last_progress = Instant::now();

    let work: Result<(), String> = (|| {
        if lower_source.ends_with(".zip") {
            let file = File::open(source).map_err(|e| format!("打开 ZIP 失败: {e}"))?;
            let mut archive =
                zip::ZipArchive::new(file).map_err(|e| format!("解析 ZIP 失败: {e}"))?;
            for i in 0..archive.len() {
                if cancel.load(Ordering::Relaxed) {
                    return Err("操作已取消".to_string());
                }
                let mut entry = archive
                    .by_index(i)
                    .map_err(|e| format!("读取 ZIP 条目失败: {e}"))?;
                if let Some(mode) = entry.unix_mode() {
                    if (mode & 0xf000) == 0xa000 {
                        return Err("不允许解压符号链接".to_string());
                    }
                }
                let name = entry.name().to_string();
                let target = safe_path(&destination, &name)?;
                if entry.is_dir() || name.ends_with('/') {
                    fs::create_dir_all(&target).map_err(|e| format!("创建目录失败: {e}"))?;
                } else {
                    files += 1;
                    if files > MAX_EXTRACT_FILES {
                        return Err("归档文件数超过 20000".to_string());
                    }
                    copy_limited(
                        &mut entry,
                        &target,
                        &mut bytes,
                        files,
                        cancel,
                        &mut last_progress,
                        &mut on_progress,
                    )?;
                    paths.push(target.to_string_lossy().into_owned());
                }
            }
        } else if lower_source.ends_with(".tar.gz")
            || lower_source.ends_with(".tgz")
            || lower_source.ends_with(".tar")
        {
            let file = File::open(source).map_err(|e| format!("打开归档失败: {e}"))?;
            let reader: Box<dyn Read> = if lower_source.ends_with(".tar") {
                Box::new(file)
            } else {
                Box::new(GzDecoder::new(file))
            };
            let mut archive = tar::Archive::new(reader);
            let entries = archive
                .entries()
                .map_err(|e| format!("解析 TAR 归档失败: {e}"))?;
            for entry_res in entries {
                if cancel.load(Ordering::Relaxed) {
                    return Err("操作已取消".to_string());
                }
                let mut entry = entry_res.map_err(|e| format!("读取 TAR 条目失败: {e}"))?;
                let entry_type = entry.header().entry_type();
                let raw_path = entry
                    .path()
                    .map_err(|e| format!("读取 TAR 路径失败: {e}"))?
                    .to_string_lossy()
                    .replace('\\', "/");
                let cleaned = raw_path.trim_start_matches("./");
                if (cleaned.is_empty() || cleaned == ".") && entry_type.is_dir() {
                    continue;
                }
                if entry_type.is_dir() {
                    let target = safe_path(&destination, cleaned)?;
                    fs::create_dir_all(&target).map_err(|e| format!("创建目录失败: {e}"))?;
                } else if entry_type.is_file() {
                    files += 1;
                    if files > MAX_EXTRACT_FILES {
                        return Err("归档文件数超过 20000".to_string());
                    }
                    let target = safe_path(&destination, cleaned)?;
                    copy_limited(
                        &mut entry,
                        &target,
                        &mut bytes,
                        files,
                        cancel,
                        &mut last_progress,
                        &mut on_progress,
                    )?;
                    paths.push(target.to_string_lossy().into_owned());
                } else if entry_type.is_pax_global_extensions()
                    || entry_type.is_pax_local_extensions()
                    || entry_type.is_gnu_longname()
                    || entry_type.is_gnu_longlink()
                {
                    continue;
                } else {
                    return Err(format!("不支持的归档条目: {:?}", entry_type));
                }
            }
        } else if lower_source.ends_with(".gz") {
            let out_name = if orig.len() > 3 && orig.to_ascii_lowercase().ends_with(".gz") {
                &orig[..orig.len() - 3]
            } else {
                orig.as_str()
            };
            files += 1;
            let target = safe_path(&destination, out_name)?;
            let file = File::open(source).map_err(|e| format!("打开 GZ 文件失败: {e}"))?;
            let mut decoder = GzDecoder::new(file);
            copy_limited(
                &mut decoder,
                &target,
                &mut bytes,
                files,
                cancel,
                &mut last_progress,
                &mut on_progress,
            )?;
            paths.push(target.to_string_lossy().into_owned());
        } else {
            return Err("支持 .gz、.zip、.tar、.tar.gz、.tgz".to_string());
        }
        Ok(())
    })();

    if let Err(err) = work {
        let _ = fs::remove_dir_all(&destination);
        return Err(err);
    }

    Ok(ExtractResult {
        destination,
        files,
        bytes,
        paths,
    })
}

fn ensure_plain_dir(target: &Path) -> Result<(), String> {
    match fs::create_dir(target) {
        Ok(()) => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(target, fs::Permissions::from_mode(0o700));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("创建解压目录失败: {e}")),
    }
    let meta = fs::symlink_metadata(target).map_err(|e| format!("无法访问解压目录: {e}"))?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(format!("解压目标不是普通目录: {}", target.display()));
    }
    Ok(())
}

pub fn extract_local_archive<F>(
    source: &Path,
    root: &Path,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<ExtractResult, String>
where
    F: FnMut(u64, usize),
{
    let abs_source = source.canonicalize().unwrap_or_else(|_| source.to_path_buf());
    let group = abs_source
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("local");
    let destination = root.join(group);
    fs::create_dir_all(root).map_err(|e| format!("创建解压根目录失败: {e}"))?;
    ensure_plain_dir(&destination)?;

    let staging = root.join(format!(".local-extract-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&staging).map_err(|e| format!("创建暂存目录失败: {e}"))?;
    let unpacked = staging.join("content");
    let mut published: Vec<PathBuf> = Vec::new();

    let res = (|| -> Result<ExtractResult, String> {
        let result = extract_archive(source, &unpacked, cancel, on_progress, None, false)?;
        for file_str in &result.paths {
            if cancel.load(Ordering::Relaxed) {
                return Err("操作已取消".to_string());
            }
            let file_path = Path::new(file_str);
            let rel = file_path
                .strip_prefix(&unpacked)
                .map_err(|_| "解压路径计算失败".to_string())?;
            let mut parent = destination.clone();
            if let Some(rel_parent) = rel.parent() {
                for comp in rel_parent.components() {
                    if let Component::Normal(seg) = comp {
                        parent = parent.join(seg);
                        ensure_plain_dir(&parent)?;
                    }
                }
            }
            let original = file_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("file");
            let ext = file_path
                .extension()
                .and_then(|s| s.to_str())
                .map(|e| format!(".{e}"))
                .unwrap_or_default();
            let raw_stem = file_path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(original);
            let mut stem = raw_stem.to_string();
            while stem.len() + ext.len() > 240 {
                stem.pop();
            }
            let mut placed = None;
            for idx in 1..=10_000usize {
                if cancel.load(Ordering::Relaxed) {
                    return Err("操作已取消".to_string());
                }
                let candidate = if idx == 1 {
                    parent.join(original)
                } else {
                    parent.join(format!("{stem} ({idx}){ext}"))
                };
                if candidate.exists() {
                    continue;
                }
                match fs::hard_link(file_path, &candidate) {
                    Ok(()) => {
                        placed = Some(candidate);
                        break;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(_) => {
                        // Fallback when cross-device or hard_link unsupported
                        match OpenOptions::new()
                            .create_new(true)
                            .write(true)
                            .open(&candidate)
                        {
                            Ok(mut dst) => {
                                let mut src = File::open(file_path)
                                    .map_err(|e| format!("复制解压文件失败: {e}"))?;
                                std::io::copy(&mut src, &mut dst)
                                    .map_err(|e| format!("复制解压文件失败: {e}"))?;
                                placed = Some(candidate);
                                break;
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                            Err(e) => return Err(format!("写入解压文件失败: {e}")),
                        }
                    }
                }
            }
            let target = placed.ok_or_else(|| "同名文件过多，请更换解压目录".to_string())?;
            published.push(target);
        }
        Ok(ExtractResult {
            destination,
            files: result.files,
            bytes: result.bytes,
            paths: published
                .iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
        })
    })();

    let _ = fs::remove_dir_all(&staging);
    if res.is_err() {
        for p in &published {
            let _ = fs::remove_file(p);
        }
    }
    res
}

pub fn gunzip_to_file(
    source: &Path,
    destination: &Path,
    cancel: &AtomicBool,
) -> Result<u64, String> {
    let file = File::open(source).map_err(|e| format!("无法打开压缩文件: {e}"))?;
    let mut decoder = GzDecoder::new(file);
    let mut out = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(destination)
        .map_err(|e| format!("无法创建解压缓存文件: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(destination, fs::Permissions::from_mode(0o600));
    }
    let mut buf = [0u8; 65536];
    let mut total = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("操作已取消".to_string());
        }
        let n = decoder
            .read(&mut buf)
            .map_err(|e| format!("解压 GZ 失败: {e}"))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > MAX_EXTRACT_BYTES {
            return Err("解压内容超过 1GB 限制".to_string());
        }
        out.write_all(&buf[..n])
            .map_err(|e| format!("写入解压缓存失败: {e}"))?;
    }
    Ok(total)
}
