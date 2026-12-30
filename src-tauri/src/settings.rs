use aes_gcm::{
    aead::{Aead, KeyInit},
    Aes256Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use chrono::{DateTime, Datelike, Local, Timelike};
use rand::RngCore;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use tokio::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Directories {
    pub download: String,
    pub extract: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogFont {
    pub family: String,
    pub size: i64,
}

impl Default for LogFont {
    fn default() -> Self {
        Self {
            family: "Cascadia Code".to_string(),
            size: 12,
        }
    }
}

pub fn validate_log_font(value: &Value) -> Result<LogFont, String> {
    let family = value
        .get("family")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if family.is_empty()
        || family.chars().count() > 100
        || family.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f)
    {
        return Err("请输入 1–100 字符的字体名称".to_string());
    }
    let size = value
        .get("size")
        .and_then(|v| v.as_i64())
        .ok_or_else(|| "字号须为 10–32 的整数".to_string())?;
    if !(10..=32).contains(&size) {
        return Err("字号须为 10–32 的整数".to_string());
    }
    Ok(LogFont { family, size })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalCopy {
    pub owner: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    pub remote: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalExtraction {
    pub source: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    #[serde(default)]
    pub profiles: Vec<Value>,
    #[serde(default)]
    pub jump_profiles: Vec<Value>,
    #[serde(default)]
    pub hosts: HashMap<String, String>,
    #[serde(default)]
    pub bookmarks: HashMap<String, Vec<Value>>,
    #[serde(default = "default_theme")]
    pub theme: String,
    #[serde(default)]
    pub log_font: LogFont,
    #[serde(default = "default_log_mode")]
    pub ssh_log_mode: String,
    #[serde(default = "default_log_mode")]
    pub telnet_log_mode: String,
    #[serde(default = "default_log_mode")]
    pub serial_log_mode: String,
    #[serde(default)]
    pub ssh_enabled: bool,
    #[serde(default = "default_true")]
    pub telnet_enabled: bool,
    #[serde(default = "default_true")]
    pub serial_enabled: bool,
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
    #[serde(default)]
    pub search_history: Vec<String>,
    #[serde(default)]
    pub last_profile_name: String,
    #[serde(default)]
    pub last_jump_name: String,
    #[serde(default = "default_directories")]
    pub directories: Directories,
    #[serde(default)]
    pub local_copies: Vec<LocalCopy>,
    #[serde(default)]
    pub local_extractions: Vec<LocalExtraction>,
    #[serde(default)]
    pub last_local_paths: Vec<String>,
}

fn default_theme() -> String {
    "midnight".to_string()
}

fn default_log_mode() -> String {
    "printable".to_string()
}

fn default_true() -> bool {
    true
}

pub fn default_downloads_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
        .unwrap_or_else(std::env::temp_dir)
}

pub fn default_directories() -> Directories {
    let downloads = default_downloads_dir();
    let previous = downloads.join("SSH Log Viewer");
    let base = if previous.is_dir() { previous } else { downloads.join("Log Viewer") };
    Directories {
        download: base.join("downloads").to_string_lossy().into_owned(),
        extract: base.join("extracted").to_string_lossy().into_owned(),
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            profiles: Vec::new(),
            jump_profiles: Vec::new(),
            hosts: HashMap::new(),
            bookmarks: HashMap::new(),
            theme: default_theme(),
            log_font: LogFont::default(),
            ssh_log_mode: default_log_mode(),
            telnet_log_mode: default_log_mode(),
            serial_log_mode: default_log_mode(),
            ssh_enabled: false,
            telnet_enabled: true,
            serial_enabled: true,
            auto_check_updates: true,
            search_history: Vec::new(),
            last_profile_name: String::new(),
            last_jump_name: String::new(),
            directories: default_directories(),
            local_copies: Vec::new(),
            local_extractions: Vec::new(),
            last_local_paths: Vec::new(),
        }
    }
}

impl AppConfig {
    pub fn load_or_default(path: &Path) -> (Self, bool) {
        let mut cfg = match fs::read_to_string(path) {
            Ok(content) => serde_json::from_str::<AppConfig>(&content).unwrap_or_default(),
            Err(_) => AppConfig::default(),
        };
        if cfg.directories.download.is_empty() || cfg.directories.extract.is_empty() {
            let defaults = default_directories();
            if cfg.directories.download.is_empty() {
                cfg.directories.download = defaults.download;
            }
            if cfg.directories.extract.is_empty() {
                cfg.directories.extract = defaults.extract;
            }
        }
        if validate_log_font(&json!({ "family": cfg.log_font.family, "size": cfg.log_font.size }))
            .is_err()
        {
            cfg.log_font = LogFont::default();
        }
        cfg.last_local_paths.retain(|p| Path::new(p).exists());

        let mut migrated = false;
        let mut existing_jump_names: Vec<String> = cfg
            .jump_profiles
            .iter()
            .filter_map(|v| v.get("name").and_then(|n| n.as_str()).map(String::from))
            .collect();

        for profile in &mut cfg.profiles {
            let has_jump_name = profile
                .get("jumpName")
                .and_then(|v| v.as_str())
                .map(|s| !s.is_empty())
                .unwrap_or(false);
            let jump_host = profile
                .get("jump")
                .and_then(|j| j.get("host"))
                .and_then(|h| h.as_str())
                .unwrap_or("");
            if !jump_host.is_empty() && !has_jump_name {
                let pname = profile
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("SSH");
                let base = format!("{pname} 跳板机");
                let mut name = base.clone();
                let mut suffix = 2u32;
                while existing_jump_names.contains(&name) {
                    name = format!("{base} {suffix}");
                    suffix += 1;
                }
                if let Some(mut jump_obj) = profile.get("jump").cloned() {
                    if let Some(map) = jump_obj.as_object_mut() {
                        map.insert("name".to_string(), json!(name));
                        map.insert("enabled".to_string(), json!(true));
                    }
                    cfg.jump_profiles.push(jump_obj);
                    existing_jump_names.push(name.clone());
                    if let Some(pmap) = profile.as_object_mut() {
                        pmap.insert("jumpName".to_string(), json!(name));
                    }
                    migrated = true;
                }
            }
        }
        (cfg, migrated)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("无法创建配置目录: {e}"))?;
        }
        let tmp = path.with_extension("json.tmp");
        let content =
            serde_json::to_string_pretty(self).map_err(|e| format!("序列化配置失败: {e}"))?;
        fs::write(&tmp, content).map_err(|e| format!("写入配置失败: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, path).map_err(|e| format!("保存配置失败: {e}"))?;
        Ok(())
    }
}

pub struct CredentialStore {
    directory: PathBuf,
    file: PathBuf,
    lock: Mutex<()>,
}

impl CredentialStore {
    pub fn new(directory: PathBuf) -> Self {
        let file = directory.join("credentials.json");
        Self {
            directory,
            file,
            lock: Mutex::new(()),
        }
    }

    fn load_entries(&self) -> Result<HashMap<String, Value>, String> {
        match fs::read_to_string(&self.file) {
            Ok(text) => serde_json::from_str(&text).map_err(|_| "无法读取已保存密码".to_string()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(HashMap::new()),
            Err(_) => Err("无法读取已保存密码".to_string()),
        }
    }

    fn load_or_create_key(&self) -> Result<[u8; 32], String> {
        let key_path = self.directory.join("credentials.key");
        if let Ok(bytes) = fs::read(&key_path) {
            if bytes.len() == 32 {
                let mut key = [0u8; 32];
                key.copy_from_slice(&bytes);
                return Ok(key);
            }
        }
        fs::create_dir_all(&self.directory).map_err(|e| format!("无法创建凭据目录: {e}"))?;
        let mut key = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut key);
        fs::write(&key_path, &key).map_err(|e| format!("无法写入凭据密钥: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600));
        }
        Ok(key)
    }

    fn encrypt_value(&self, password: &str) -> Result<Value, String> {
        let key = self.load_or_create_key()?;
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| "凭据密钥无效")?;
        let mut iv = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut iv);
        let nonce = Nonce::from_slice(&iv);
        let mut sealed = cipher
            .encrypt(nonce, password.as_bytes())
            .map_err(|_| "加密密码失败")?;
        if sealed.len() < 16 {
            return Err("加密密码失败".to_string());
        }
        let tag_start = sealed.len() - 16;
        let tag = sealed.split_off(tag_start);
        Ok(json!({
            "mode": "local",
            "iv": B64.encode(iv),
            "tag": B64.encode(tag),
            "ciphertext": B64.encode(sealed),
        }))
    }

    fn save_entries(&self, entries: &HashMap<String, Value>) -> Result<(), String> {
        fs::create_dir_all(&self.directory).map_err(|e| format!("无法创建凭据目录: {e}"))?;
        let tmp = self.file.with_extension("json.tmp");
        let content =
            serde_json::to_string(entries).map_err(|e| format!("序列化凭据失败: {e}"))?;
        fs::write(&tmp, content).map_err(|e| format!("写入凭据失败: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &self.file).map_err(|e| format!("保存凭据失败: {e}"))?;
        Ok(())
    }

    pub fn migrate_legacy_credentials(&self, legacy_file: &Path) -> usize {
        if self.file.exists() || !legacy_file.is_file() {
            return 0;
        }
        let Ok(text) = fs::read_to_string(legacy_file) else {
            return 0;
        };
        let Ok(raw_entries) = serde_json::from_str::<HashMap<String, Value>>(&text) else {
            return 0;
        };
        let mut migrated = HashMap::new();
        for (id, entry) in raw_entries {
            let mode = entry.get("mode").and_then(|v| v.as_str()).unwrap_or("");
            if mode == "system" {
                let ct_b64 = entry
                    .get("ciphertext")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if let Ok(raw) = B64.decode(ct_b64) {
                    if let Some(plain) = decrypt_electron_safe_storage(&raw) {
                        if let Ok(reencrypted) = self.encrypt_value(&plain) {
                            migrated.insert(id, reencrypted);
                        }
                    }
                }
            }
        }
        let count = migrated.len();
        if count > 0 {
            let _ = self.save_entries(&migrated);
        }
        count
    }

    pub async fn get(&self, id: &str) -> Result<String, String> {
        let _guard = self.lock.lock().await;
        let mut entries = self.load_entries()?;
        let Some(entry) = entries.get(id).cloned() else {
            return Ok(String::new());
        };
        let mode = entry.get("mode").and_then(|v| v.as_str()).unwrap_or("");
        if mode == "system" {
            let ct_b64 = entry
                .get("ciphertext")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let raw = B64
                .decode(ct_b64)
                .map_err(|_| "已保存密码无法解密，请重新输入并保存")?;
            let plain = decrypt_electron_safe_storage(&raw)
                .ok_or_else(|| "已保存密码无法解密，请重新输入并保存".to_string())?;
            if let Ok(upgraded) = self.encrypt_value(&plain) {
                entries.insert(id.to_string(), upgraded);
                let _ = self.save_entries(&entries);
            }
            return Ok(plain);
        }
        if mode != "local" {
            return Err("已保存密码无法解密，请重新输入并保存".to_string());
        }
        let key = self.load_or_create_key()?;
        let cipher = Aes256Gcm::new_from_slice(&key)
            .map_err(|_| "已保存密码无法解密，请重新输入并保存")?;
        let iv_b64 = entry.get("iv").and_then(|v| v.as_str()).unwrap_or("");
        let tag_b64 = entry.get("tag").and_then(|v| v.as_str()).unwrap_or("");
        let ct_b64 = entry
            .get("ciphertext")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let iv = B64
            .decode(iv_b64)
            .map_err(|_| "已保存密码无法解密，请重新输入并保存")?;
        let tag = B64
            .decode(tag_b64)
            .map_err(|_| "已保存密码无法解密，请重新输入并保存")?;
        let mut ct = B64
            .decode(ct_b64)
            .map_err(|_| "已保存密码无法解密，请重新输入并保存")?;
        if iv.len() != 12 || tag.len() != 16 {
            return Err("已保存密码无法解密，请重新输入并保存".to_string());
        }
        ct.extend_from_slice(&tag);
        let plaintext = cipher
            .decrypt(Nonce::from_slice(&iv), ct.as_slice())
            .map_err(|_| "已保存密码无法解密，请重新输入并保存")?;
        String::from_utf8(plaintext).map_err(|_| "已保存密码无法解密，请重新输入并保存".to_string())
    }

    pub(crate) async fn commit_node_changes<T>(
        &self,
        config: &std::sync::Mutex<AppConfig>,
        path: &Path,
        changes: crate::profile_nodes::PasswordChanges,
        update: impl FnOnce(&mut AppConfig) -> T,
    ) -> Result<T, String> {
        let _guard = self.lock.lock().await;
        let mut current = config.lock().unwrap();
        let mut next = current.clone();
        let result = update(&mut next);
        if changes.additions.is_empty() && changes.removals.is_empty() {
            next.save(path)?;
            *current = next;
            return Ok(result);
        }

        // A config always points at usable passwords, including between the two file renames.
        let original = self.load_entries()?;
        let mut entries = original.clone();
        let added = !changes.additions.is_empty();
        for (id, password) in changes.additions {
            entries.insert(id, self.encrypt_value(&password)?);
        }
        if added {
            self.save_entries(&entries)?;
        }
        if let Err(error) = next.save(path) {
            if added {
                self.save_entries(&original).map_err(|e| format!("{error}；清理新凭据失败：{e}"))?;
            }
            return Err(error);
        }
        let mut retired = false;
        for id in changes.removals {
            retired |= entries.remove(&id).is_some();
        }
        if retired {
            if let Err(error) = self.save_entries(&entries) {
                if let Err(rollback) = current.save(path) {
                    *current = next;
                    return Err(format!("节点配置已保存，但清理旧凭据失败：{error}；恢复原配置失败：{rollback}"));
                }
                if added {
                    self.save_entries(&original).map_err(|e| format!("{error}；清理新凭据失败：{e}"))?;
                }
                return Err(error);
            }
        }
        *current = next;
        Ok(result)
    }

    pub async fn set(&self, id: &str, password: Option<&str>) -> Result<(), String> {
        let _guard = self.lock.lock().await;
        let mut entries = self.load_entries()?;
        match password {
            None => {
                entries.remove(id);
            }
            Some(pw) => {
                entries.insert(id.to_string(), self.encrypt_value(pw)?);
            }
        }
        self.save_entries(&entries)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn decrypt_chromium_aes128_cbc(ciphertext: &[u8], password: &[u8], iterations: u32) -> Option<String> {
    use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
    type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

    if ciphertext.is_empty() || ciphertext.len() % 16 != 0 {
        return None;
    }
    let mut key = [0u8; 16];
    pbkdf2::pbkdf2::<hmac::Hmac<sha1::Sha1>>(password, b"saltysalt", iterations, &mut key).ok()?;
    let iv = [0x20u8; 16];
    let mut buf = ciphertext.to_vec();
    let plain = Aes128CbcDec::new(&key.into(), &iv.into())
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .ok()?;
    String::from_utf8(plain.to_vec()).ok()
}

#[cfg(target_os = "linux")]
fn linux_safe_storage_secrets() -> &'static Vec<String> {
    use std::process::Command;
    use std::sync::OnceLock;
    static SECRETS: OnceLock<Vec<String>> = OnceLock::new();
    SECRETS.get_or_init(|| {
        let mut out = Vec::new();
        let mut tool_paths: Vec<PathBuf> = vec![PathBuf::from("secret-tool")];
        if let Some(home) = dirs::home_dir() {
            let local = home.join(".local/bin/secret-tool");
            if local.is_file() {
                tool_paths.push(local);
            }
        }
        let tool = tool_paths
            .into_iter()
            .find(|p| {
                Command::new(p)
                    .arg("--help")
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok()
            });
        let Some(tool) = tool else {
            return out;
        };
        for app in ["ssh-log-viewer", "SSH Log Viewer", "chromium", "chrome"] {
            if let Ok(res) = Command::new(&tool)
                .args([
                    "lookup",
                    "xdg:schema",
                    "chrome_libsecret_os_crypt_password_v2",
                    "application",
                    app,
                ])
                .output()
            {
                if res.status.success() {
                    let s = String::from_utf8_lossy(&res.stdout)
                        .trim_end_matches(['\r', '\n'])
                        .to_string();
                    if !s.is_empty() && !out.contains(&s) {
                        out.push(s);
                    }
                }
            }
        }
        out
    })
}

#[cfg(target_os = "linux")]
fn decrypt_electron_safe_storage(raw: &[u8]) -> Option<String> {
    if let Some(ct) = raw.strip_prefix(b"v11") {
        for secret in linux_safe_storage_secrets() {
            if let Some(plain) = decrypt_chromium_aes128_cbc(ct, secret.as_bytes(), 1) {
                return Some(plain);
            }
        }
        return None;
    }
    if let Some(ct) = raw.strip_prefix(b"v10") {
        return decrypt_chromium_aes128_cbc(ct, b"peanuts", 1);
    }
    None
}

#[cfg(target_os = "macos")]
fn macos_safe_storage_secrets() -> &'static Vec<String> {
    use std::process::Command;
    use std::sync::OnceLock;
    static SECRETS: OnceLock<Vec<String>> = OnceLock::new();
    SECRETS.get_or_init(|| {
        let mut out = Vec::new();
        for service in [
            "ssh-log-viewer Safe Storage",
            "SSH Log Viewer Safe Storage",
            "Chromium Safe Storage",
            "Chrome Safe Storage",
        ] {
            if let Ok(res) = Command::new("/usr/bin/security")
                .args(["find-generic-password", "-w", "-s", service])
                .output()
            {
                if res.status.success() {
                    let s = String::from_utf8_lossy(&res.stdout)
                        .trim_end_matches(['\r', '\n'])
                        .to_string();
                    if !s.is_empty() && !out.contains(&s) {
                        out.push(s);
                    }
                }
            }
        }
        out
    })
}

#[cfg(target_os = "macos")]
fn decrypt_electron_safe_storage(raw: &[u8]) -> Option<String> {
    let ct = raw.strip_prefix(b"v10")?;
    for secret in macos_safe_storage_secrets() {
        if let Some(plain) = decrypt_chromium_aes128_cbc(ct, secret.as_bytes(), 1003) {
            return Some(plain);
        }
    }
    None
}

#[cfg(target_os = "windows")]
fn decrypt_electron_safe_storage(raw: &[u8]) -> Option<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{CryptUnprotectData, CRYPT_INTEGER_BLOB};

    if raw.is_empty() {
        return None;
    }
    let mut in_buf = raw.to_vec();
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: in_buf.len() as u32,
        pbData: in_buf.as_mut_ptr(),
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            0,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pbData.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize) }
        .to_vec();
    unsafe {
        LocalFree(out_blob.pbData as _);
    }
    String::from_utf8(bytes).ok()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn decrypt_electron_safe_storage(_raw: &[u8]) -> Option<String> {
    None
}

pub fn credential_id(profile: &Value) -> String {
    let host = profile.get("host").and_then(|v| v.as_str()).unwrap_or("");
    let name = profile
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(host);
    let port = profile
        .get("port")
        .and_then(|v| v.as_u64())
        .filter(|p| *p > 0)
        .unwrap_or(22);
    let username = profile
        .get("username")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let auth = profile.get("auth").and_then(|v| v.as_str()).unwrap_or("");
    let mut identity: Vec<Value> = vec![
        json!(name),
        json!(host),
        json!(port),
        json!(username),
        json!(auth),
    ];
    if let Some(jump) = profile.get("jump") {
        if jump.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false) {
            let jhost = jump.get("host").and_then(|v| v.as_str()).unwrap_or("");
            let jport = jump
                .get("port")
                .and_then(|v| v.as_u64())
                .filter(|p| *p > 0)
                .unwrap_or(22);
            let juser = jump.get("username").and_then(|v| v.as_str()).unwrap_or("");
            identity.push(json!(jhost));
            identity.push(json!(jport));
            identity.push(json!(juser));
        }
    }
    let serialized = serde_json::to_string(&identity).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(serialized.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn web_password_id(normalized_address: &str, username: &str) -> String {
    let serialized = serde_json::to_string(&json!([normalized_address, username.trim()]))
        .unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(serialized.as_bytes());
    format!("web-telnet-{}", hex::encode(hasher.finalize()))
}

// --- source-names.cjs equivalents ---

pub fn clean_name(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if matches!(
            ch,
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\x00'..='\x1f' | '\x7f'
        ) {
            out.push('-');
            in_space = false;
        } else if ch.is_whitespace() {
            if !in_space {
                out.push('_');
                in_space = true;
            }
        } else {
            out.push(ch);
            in_space = false;
        }
    }
    let trimmed = out.trim_end_matches(['.', ' ']).to_string();
    if trimmed.is_empty() {
        "device".to_string()
    } else {
        trimmed
    }
}

pub fn fit_bytes(text: &str, max_bytes: usize) -> String {
    let mut result = String::new();
    for ch in text.chars() {
        if result.len() + ch.len_utf8() > max_bytes {
            break;
        }
        result.push(ch);
    }
    result
}

#[derive(Debug, Clone)]
pub struct SourceIdentity {
    pub tag: String,
    pub label: String,
}

pub fn source_identity(profile: &Value) -> SourceIdentity {
    let username = profile
        .get("username")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let host = profile.get("host").and_then(|v| v.as_str()).unwrap_or("");
    let port = profile
        .get("port")
        .and_then(|v| v.as_u64())
        .filter(|p| *p > 0)
        .unwrap_or(22);
    let name = profile.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let endpoint = format!("{username}@{host}_{port}");
    let jump_enabled = profile
        .get("jump")
        .and_then(|j| j.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let (via, via_label) = if jump_enabled {
        let j = profile.get("jump").unwrap();
        let ju = j.get("username").and_then(|v| v.as_str()).unwrap_or("");
        let jh = j.get("host").and_then(|v| v.as_str()).unwrap_or("");
        let jp = j
            .get("port")
            .and_then(|v| v.as_u64())
            .filter(|p| *p > 0)
            .unwrap_or(22);
        (
            format!("--via-{ju}@{jh}_{jp}"),
            format!("（经 {ju}@{jh}:{jp}）"),
        )
    } else {
        (String::new(), String::new())
    };
    let label_prefix = if !name.is_empty() && name != host {
        format!("{name}--")
    } else {
        String::new()
    };
    let raw = format!("{label_prefix}{endpoint}{via}");
    let mut tag = clean_name(&raw);
    if tag.len() > 96 {
        let mut h = Sha256::new();
        h.update(raw.as_bytes());
        let digest = hex::encode(h.finalize());
        tag = format!("{}--{}", fit_bytes(&tag, 85), &digest[..8]);
    }
    let display_prefix = if !label_prefix.is_empty() {
        format!("{name} · ")
    } else {
        String::new()
    };
    let label = format!("{display_prefix}{username}@{host}:{port}{via_label}");
    SourceIdentity { tag, label }
}

pub fn terminal_log_target(value: &str) -> String {
    let original = value.trim();
    let mut tag = clean_name(original);
    let lower = tag.to_ascii_lowercase();
    let reserved = tag == "."
        || tag == ".."
        || ["con", "prn", "aux", "nul"].iter().any(|r| {
            lower == *r || lower.starts_with(&format!("{r}."))
        })
        || (1..=9).any(|n| {
            let com = format!("com{n}");
            let lpt = format!("lpt{n}");
            lower == com
                || lower.starts_with(&format!("{com}."))
                || lower == lpt
                || lower.starts_with(&format!("{lpt}."))
        });
    if reserved {
        tag = format!("_{tag}");
    }
    if tag.len() > 160 {
        let mut h = Sha256::new();
        h.update(original.as_bytes());
        let digest = hex::encode(h.finalize());
        tag = format!("{}--{}", fit_bytes(&tag, 148), &digest[..10]);
    }
    tag
}

pub fn telnet_log_target_direct(host: &str, port: u16, name: &str) -> String {
    let prefix = if !name.is_empty() {
        format!("{name}--")
    } else {
        String::new()
    };
    terminal_log_target(&format!("{prefix}{host}_{port}"))
}

pub fn telnet_log_target_web(device: &str, address: &str, name: &str, device_name: &str) -> String {
    let dn = if !device_name.is_empty() {
        format!("{device_name}--")
    } else {
        String::new()
    };
    let nm = if !name.is_empty() {
        format!("{name}--")
    } else {
        String::new()
    };
    terminal_log_target(&format!("{dn}设备-{device}--{nm}{address}"))
}

pub fn archive_owner(profile: &Value) -> String {
    let jump_enabled = profile
        .get("jump")
        .and_then(|j| j.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if !jump_enabled {
        return profile
            .get("host")
            .and_then(|v| v.as_str())
            .unwrap_or("device")
            .to_string();
    }
    if let Some(jn) = profile
        .get("jumpName")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        return jn.to_string();
    }
    if let Some(jn) = profile
        .get("jump")
        .and_then(|j| j.get("name"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        return jn.to_string();
    }
    profile
        .get("jump")
        .and_then(|j| j.get("host"))
        .and_then(|v| v.as_str())
        .unwrap_or("jump")
        .to_string()
}

pub fn posix_basename(p: &str) -> &str {
    let trimmed = p.trim_end_matches('/');
    match trimmed.rsplit_once('/') {
        Some((_, base)) => base,
        None => trimmed,
    }
}

pub fn posix_dirname(p: &str) -> &str {
    let trimmed = p.trim_end_matches('/');
    match trimmed.rsplit_once('/') {
        Some(("", _)) => "/",
        Some((dir, _)) => dir,
        None => ".",
    }
}

pub fn posix_join(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else {
        format!("{}/{}", dir.trim_end_matches('/'), name.trim_start_matches('/'))
    }
}

pub fn posix_normalize(p: &str) -> String {
    let abs = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if !parts.is_empty() && *parts.last().unwrap() != ".." {
                parts.pop();
            } else if !abs {
                parts.push("..");
            }
        } else {
            parts.push(seg);
        }
    }
    let joined = parts.join("/");
    if abs {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

fn split_extension(name: &str) -> (&str, &str) {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".tar.gz") && name.len() > 7 {
        return (&name[..name.len() - 7], &name[name.len() - 7..]);
    }
    if let Some(dot) = name.rfind('.') {
        if dot > 0 {
            return (&name[..dot], &name[dot..]);
        }
    }
    (name, "")
}

pub fn download_path(
    root: &Path,
    host: &str,
    remote: &str,
    date: DateTime<Local>,
    suffix: &str,
) -> PathBuf {
    let hour = format!(
        "{:04}-{:02}-{:02}_{:02}",
        date.year(),
        date.month(),
        date.day(),
        date.hour()
    );
    let dir_base = posix_basename(posix_dirname(remote));
    let folder = fit_bytes(
        &clean_name(if dir_base.is_empty() { "root" } else { dir_base }),
        240,
    );
    let original = clean_name(posix_basename(remote));
    let (raw_stem, ext) = split_extension(&original);
    let stem = fit_bytes(raw_stem, 255usize.saturating_sub(ext.len() + 9));
    let address = fit_bytes(&clean_name(host), 240);
    let addr_seg = if address == "." || address == ".." {
        "device"
    } else {
        &address
    };
    let folder_seg = if folder == "." || folder == ".." {
        "root"
    } else {
        &folder
    };
    let filename = if suffix.is_empty() {
        format!("{stem}{ext}")
    } else {
        format!("{stem}-{suffix}{ext}")
    };
    root.join(addr_seg).join(folder_seg).join(hour).join(filename)
}

pub fn extraction_path(root: &Path, host: &str, remote: &str, date: DateTime<Local>) -> PathBuf {
    let archive = download_path(root, host, remote, date, "");
    let base = archive
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("archive");
    let lower = base.to_ascii_lowercase();
    let stripped = if lower.ends_with(".tar.gz") {
        &base[..base.len() - 7]
    } else if lower.ends_with(".tgz") || lower.ends_with(".zip") || lower.ends_with(".tar") {
        &base[..base.len() - 4]
    } else if lower.ends_with(".gz") {
        &base[..base.len() - 3]
    } else {
        base
    };
    let folder = fit_bytes(stripped, 240);
    let folder_name = if folder.is_empty() || folder == "." || folder == ".." {
        "archive"
    } else {
        &folder
    };
    archive
        .parent()
        .unwrap_or(root)
        .join(folder_name)
}

pub fn filename_pattern(pattern: &str) -> Result<Regex, String> {
    if pattern.chars().count() > 256
        || pattern.contains('/')
        || pattern.contains('\\')
        || pattern.contains('\r')
        || pattern.contains('\n')
    {
        return Err("请输入不含路径、最多 256 字符的文件名匹配模式".to_string());
    }
    let has_ext = Regex::new(r"(?i)\.[a-z][a-z0-9_-]*$").unwrap();
    let effective = if !pattern.is_empty()
        && !pattern.ends_with('*')
        && !pattern.ends_with('?')
        && !has_ext.is_match(pattern)
    {
        format!("*{pattern}*")
    } else {
        pattern.to_string()
    };
    let mut re = String::from("^");
    for ch in effective.chars() {
        match ch {
            '*' => re.push_str(".*"),
            '?' => re.push('.'),
            _ => re.push_str(&regex::escape(&ch.to_string())),
        }
    }
    re.push('$');
    Regex::new(&re).map_err(|e| format!("文件名匹配模式无效: {e}"))
}

pub fn strip_vt_and_control(text: &str) -> String {
    // Strip ANSI CSI / OSC / ESC sequences then non-printable control chars (except \t, \n, \r)
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    while let Some(nc) = chars.next() {
                        if ('@'..='~').contains(&nc) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(nc) = chars.next() {
                        if nc == '\x07' {
                            break;
                        }
                        if nc == '\x1b' && chars.peek() == Some(&'\\') {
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
        let code = c as u32;
        if (code <= 0x08)
            || code == 0x0b
            || code == 0x0c
            || (0x0e..=0x1f).contains(&code)
            || code == 0x7f
        {
            continue;
        }
        out.push(c);
    }
    out
}

pub fn create_session_log_file(
    root: &Path,
    subdir: &str,
    target: &str,
    now: DateTime<Local>,
    text: &str,
) -> Result<PathBuf, String> {
    let date = format!("{:04}-{:02}-{:02}", now.year(), now.month(), now.day());
    let host = terminal_log_target(target);
    let folder = root.join(subdir).join(date).join(host);
    fs::create_dir_all(&folder).map_err(|e| format!("无法创建日志目录: {e}"))?;
    let time = format!("{:02}-{:02}-{:02}", now.hour(), now.minute(), now.second());
    let file = folder.join(format!("{time}-{}.log", uuid::Uuid::new_v4()));
    fs::write(&file, text).map_err(|e| format!("无法写入日志文件: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&file, fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}
