//! Shared path helpers, VT stripping, and known-host fingerprint storage for Android.
use regex::Regex;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

pub fn posix_join(base: &str, name: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    if trimmed.is_empty() {
        format!("/{}", name.trim_start_matches('/'))
    } else {
        format!("{trimmed}/{}", name.trim_start_matches('/'))
    }
}

pub fn posix_basename(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_string();
    }
    trimmed
        .rsplit('/')
        .next()
        .unwrap_or(trimmed)
        .to_string()
}

pub fn sanitize_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len().min(120));
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') || ch as u32 >= 0x4E00 {
            out.push(ch);
        } else {
            out.push('_');
        }
        if out.len() >= 120 {
            break;
        }
    }
    let trimmed = out.trim_matches(['.', '_', ' ']);
    if trimmed.is_empty() {
        "file".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn filename_pattern(pattern: &str) -> Result<Regex, String> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() || trimmed == "*" {
        return Regex::new(".*").map_err(|e| e.to_string());
    }
    let mut out = String::from("(?i)^");
    for ch in trimmed.chars() {
        match ch {
            '*' => out.push_str(".*"),
            '?' => out.push('.'),
            c => out.push_str(&regex::escape(&c.to_string())),
        }
    }
    out.push('$');
    Regex::new(&out).map_err(|e| format!("文件名过滤模式无效: {e}"))
}

pub fn strip_vt_and_control(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ('@'..='~').contains(&ch) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(ch) = chars.next() {
                        if ch == '\x07' {
                            break;
                        }
                        if ch == '\x1b' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        if c == '\r' || c == '\n' || c == '\t' || (!c.is_control()) {
            out.push(c);
        }
    }
    out
}

pub fn load_known_hosts(path: &Path) -> HashMap<String, String> {
    let Ok(raw) = fs::read_to_string(path) else {
        return HashMap::new();
    };
    serde_json::from_str::<HashMap<String, String>>(&raw).unwrap_or_default()
}

pub fn save_known_hosts(path: &Path, hosts: &HashMap<String, String>) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建配置目录失败: {e}"))?;
    }
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    let data = serde_json::to_string_pretty(hosts).map_err(|e| e.to_string())?;
    fs::write(&tmp, data).map_err(|e| format!("写入主机指纹失败: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| format!("保存主机指纹失败: {e}"))?;
    Ok(())
}
