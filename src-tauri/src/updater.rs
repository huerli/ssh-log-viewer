use chrono::Utc;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use tauri::{AppHandle, Emitter};
use toolbox_updater::{InstallOutcome, UpdaterConfig};

pub const UPDATER_CONFIG: UpdaterConfig = UpdaterConfig {
    slug: "ssh-log-viewer",
    asset_prefix: "ssh-log-viewer",
    release_api: "https://64.81.112.231:9443/ssh-log-viewer/latest.json",
    release_root: "https://64.81.112.231:9443/ssh-log-viewer/releases",
    repo_releases_url: "https://github.com/huerli/ssh-log-viewer/releases",
    windows_ext: "msi",
    linux_ext: "deb",
    macos_ext: "dmg",
};

fn platform_name() -> &'static str {
    match std::env::consts::OS {
        "windows" => "win32",
        "macos" => "darwin",
        "linux" => "linux",
        other => other,
    }
}

fn arch_name() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" | "amd64" => "x64",
        "aarch64" | "arm64" => "arm64",
        other => other,
    }
}

#[derive(Debug, Clone)]
pub struct UpdateSnapshot {
    pub status: String,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub name: Option<String>,
    pub notes: Option<String>,
    pub notes_html: Option<String>,
    pub published_at: Option<String>,
    pub release_url: Option<String>,
    pub asset_name: Option<String>,
    pub size: Option<u64>,
    pub downloaded_bytes: u64,
    pub progress: f64,
    pub phase: Option<String>,
    pub speed_bps: Option<u64>,
    pub chunks_done: Option<u64>,
    pub chunks_total: Option<u64>,
    pub concurrency: Option<u64>,
    pub resumed: bool,
    pub retrying: bool,
    pub attempt: Option<u64>,
    pub max_attempts: Option<u64>,
    pub retry_reason: Option<String>,
    pub cached: bool,
    pub installer_path: Option<String>,
    pub error: Option<String>,
    pub checked_at: Option<String>,
    pub supported: bool,
    pub is_packaged: bool,
}

impl UpdateSnapshot {
    pub fn new(current_version: String) -> Self {
        Self {
            status: "idle".to_string(),
            current_version,
            latest_version: None,
            name: None,
            notes: None,
            notes_html: None,
            published_at: None,
            release_url: Some(UPDATER_CONFIG.repo_releases_url.to_string()),
            asset_name: None,
            size: None,
            downloaded_bytes: 0,
            progress: 0.0,
            phase: None,
            speed_bps: None,
            chunks_done: None,
            chunks_total: None,
            concurrency: None,
            resumed: false,
            retrying: false,
            attempt: None,
            max_attempts: None,
            retry_reason: None,
            cached: false,
            installer_path: None,
            error: None,
            checked_at: None,
            supported: false,
            is_packaged: !cfg!(debug_assertions),
        }
    }

    fn clear_progress_telemetry(&mut self) {
        self.phase = None;
        self.speed_bps = None;
        self.chunks_done = None;
        self.chunks_total = None;
        self.concurrency = None;
        self.resumed = false;
        self.retrying = false;
        self.attempt = None;
        self.max_attempts = None;
        self.retry_reason = None;
    }

    pub fn to_json(&self, auto_check: bool) -> Value {
        let mut map = serde_json::Map::new();
        map.insert("status".into(), json!(self.status));
        map.insert("currentVersion".into(), json!(self.current_version));
        if let Some(ref v) = self.latest_version {
            map.insert("latestVersion".into(), json!(v));
        }
        if let Some(ref v) = self.name {
            map.insert("name".into(), json!(v));
        }
        if let Some(ref v) = self.notes {
            map.insert("notes".into(), json!(v));
        }
        if let Some(ref v) = self.notes_html {
            map.insert("notesHtml".into(), json!(v));
        }
        if let Some(ref v) = self.published_at {
            map.insert("publishedAt".into(), json!(v));
        }
        if let Some(ref v) = self.release_url {
            map.insert("releaseUrl".into(), json!(v));
        }
        if let Some(ref v) = self.asset_name {
            map.insert("assetName".into(), json!(v));
        }
        if let Some(v) = self.size {
            map.insert("size".into(), json!(v));
        }
        map.insert("downloadedBytes".into(), json!(self.downloaded_bytes));
        map.insert("progress".into(), json!(self.progress));
        if let Some(ref v) = self.phase {
            map.insert("phase".into(), json!(v));
        }
        if let Some(v) = self.speed_bps {
            map.insert("speedBps".into(), json!(v));
        }
        if let Some(v) = self.chunks_done {
            map.insert("chunksDone".into(), json!(v));
        }
        if let Some(v) = self.chunks_total {
            map.insert("chunksTotal".into(), json!(v));
        }
        if let Some(v) = self.concurrency {
            map.insert("concurrency".into(), json!(v));
        }
        map.insert("resumed".into(), json!(self.resumed));
        map.insert("retrying".into(), json!(self.retrying));
        if let Some(v) = self.attempt {
            map.insert("attempt".into(), json!(v));
        }
        if let Some(v) = self.max_attempts {
            map.insert("maxAttempts".into(), json!(v));
        }
        if let Some(ref v) = self.retry_reason {
            map.insert("retryReason".into(), json!(v));
        }
        map.insert("cached".into(), json!(self.cached));
        if let Some(ref v) = self.installer_path {
            map.insert("installerPath".into(), json!(v));
        }
        if let Some(ref v) = self.error {
            map.insert("error".into(), json!(v));
        }
        if let Some(ref v) = self.checked_at {
            map.insert("checkedAt".into(), json!(v));
        }
        map.insert("supported".into(), json!(self.supported));
        map.insert("isPackaged".into(), json!(self.is_packaged));
        map.insert("platform".into(), json!(platform_name()));
        map.insert("arch".into(), json!(arch_name()));
        map.insert("autoCheck".into(), json!(auto_check));
        Value::Object(map)
    }
}

pub struct UpdaterManager {
    snapshot: Arc<Mutex<UpdateSnapshot>>,
    cache_dir: PathBuf,
    cancel_flag: Arc<AtomicBool>,
    auto_check: Arc<AtomicBool>,
}

impl UpdaterManager {
    pub fn new(current_version: String, cache_dir: PathBuf, auto_check: bool) -> Self {
        Self {
            snapshot: Arc::new(Mutex::new(UpdateSnapshot::new(current_version))),
            cache_dir,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            auto_check: Arc::new(AtomicBool::new(auto_check)),
        }
    }

    pub fn set_auto_check(&self, enabled: bool) {
        self.auto_check.store(enabled, Ordering::Relaxed);
    }

    pub fn auto_check(&self) -> bool {
        self.auto_check.load(Ordering::Relaxed)
    }

    pub fn state_json(&self) -> Value {
        let snap = self.snapshot.lock().unwrap();
        snap.to_json(self.auto_check())
    }

    fn emit_state(&self, app: &AppHandle) {
        let update = self.state_json();
        let _ = app.emit("viewer-event", json!({ "type": "update-state", "update": update }));
    }

    pub async fn check(&self, app: &AppHandle) -> Value {
        {
            let mut snap = self.snapshot.lock().unwrap();
            if matches!(snap.status.as_str(), "checking" | "downloading" | "installing" | "ready") {
                return snap.to_json(self.auto_check());
            }
            snap.status = "checking".to_string();
            snap.error = None;
            snap.installer_path = None;
            snap.downloaded_bytes = 0;
            snap.progress = 0.0;
            snap.cached = false;
            snap.clear_progress_telemetry();
        }
        self.cancel_flag.store(false, Ordering::Relaxed);
        self.emit_state(app);

        let current_version = self.snapshot.lock().unwrap().current_version.clone();
        let cancel = Arc::clone(&self.cancel_flag);
        let res = tokio::task::spawn_blocking(move || {
            toolbox_updater::check_update(&UPDATER_CONFIG, &current_version, &|| {
                if cancel.load(Ordering::Relaxed) {
                    Err("更新操作已取消".to_string())
                } else {
                    Ok(())
                }
            })
        })
        .await;

        let now_iso = Utc::now().to_rfc3339();
        {
            let mut snap = self.snapshot.lock().unwrap();
            match res {
                Ok(Ok(info)) => {
                    let status = info["status"].as_str().unwrap_or("up-to-date");
                    snap.latest_version = info["latest_version"].as_str().map(String::from);
                    snap.name = snap.latest_version.clone();
                    snap.notes = info["notes"].as_str().map(String::from);
                    snap.notes_html = info["notes_html"].as_str().map(String::from);
                    snap.published_at = info["published_at"].as_str().map(String::from);
                    snap.release_url = info["release_url"].as_str().map(String::from);
                    snap.asset_name = info["asset"].as_str().map(String::from);
                    snap.supported = info["supported"].as_bool().unwrap_or(false);
                    snap.checked_at = Some(now_iso);
                    snap.status = match status {
                        "available" => "available".to_string(),
                        "up-to-date" | "no_release" => "up-to-date".to_string(),
                        _ => "up-to-date".to_string(),
                    };
                    if snap.status == "available" && !snap.supported {
                        snap.error = Some(
                            "此版本没有适用于当前平台的安装包，请前往发布页面手动下载。"
                                .to_string(),
                        );
                    } else {
                        snap.error = None;
                    }
                }
                Ok(Err(err)) => {
                    if err.contains("已取消") {
                        snap.status = "idle".to_string();
                        snap.error = None;
                    } else {
                        snap.status = "error".to_string();
                        snap.error = Some(err);
                        snap.checked_at = Some(now_iso);
                    }
                }
                Err(err) => {
                    snap.status = "error".to_string();
                    snap.error = Some(format!("检查更新失败: {err}"));
                    snap.checked_at = Some(now_iso);
                }
            }
        }
        self.emit_state(app);
        self.state_json()
    }

    pub async fn download(&self, app: &AppHandle) -> Value {
        let requested_version = {
            let mut snap = self.snapshot.lock().unwrap();
            if matches!(snap.status.as_str(), "checking" | "downloading" | "installing") {
                return snap.to_json(self.auto_check());
            }
            let Some(ver) = snap.latest_version.clone() else {
                snap.status = "error".to_string();
                snap.error = Some("请先检查并选择受支持的新版本".to_string());
                return snap.to_json(self.auto_check());
            };
            snap.status = "downloading".to_string();
            snap.error = None;
            snap.installer_path = None;
            snap.downloaded_bytes = 0;
            snap.progress = 0.0;
            snap.cached = false;
            snap.clear_progress_telemetry();
            snap.phase = Some("metadata".to_string());
            ver
        };
        self.cancel_flag.store(false, Ordering::Relaxed);
        self.emit_state(app);

        let cache_dir = self.cache_dir.clone();
        let cancel = Arc::clone(&self.cancel_flag);
        let snap_ref = Arc::clone(&self.snapshot);
        let auto_ref = Arc::clone(&self.auto_check);
        let app_clone = app.clone();

        let res = tokio::task::spawn_blocking(move || {
            toolbox_updater::download_update(
                &UPDATER_CONFIG,
                &cache_dir,
                &requested_version,
                &|| {
                    if cancel.load(Ordering::Relaxed) {
                        Err("更新操作已取消".to_string())
                    } else {
                        Ok(())
                    }
                },
                &|progress| {
                    let current = progress["current"].as_u64().unwrap_or(0);
                    let total = progress["total"].as_u64().unwrap_or(0);
                    let pct = progress["percent"].as_f64().unwrap_or(0.0);
                    let update_json = {
                        let mut s = snap_ref.lock().unwrap();
                        s.downloaded_bytes = current;
                        if total > 0 {
                            s.size = Some(total);
                        }
                        s.progress = pct;
                        s.phase = progress["phase"].as_str().map(String::from);
                        s.speed_bps = progress["speed_bps"].as_u64();
                        s.chunks_done = progress["chunks_done"].as_u64();
                        s.chunks_total = progress["chunks_total"].as_u64();
                        s.concurrency = progress["concurrency"].as_u64();
                        s.resumed = progress["resumed"].as_bool().unwrap_or(false);
                        s.retrying = progress["retrying"].as_bool().unwrap_or(false);
                        s.attempt = progress["attempt"].as_u64();
                        s.max_attempts = progress["max_attempts"].as_u64();
                        s.retry_reason = progress["reason"].as_str().map(String::from);
                        s.to_json(auto_ref.load(Ordering::Relaxed))
                    };
                    let _ = app_clone.emit(
                        "viewer-event",
                        json!({ "type": "update-state", "update": update_json }),
                    );
                },
            )
        })
        .await;

        {
            let mut snap = self.snapshot.lock().unwrap();
            snap.clear_progress_telemetry();
            match res {
                Ok(Ok(info)) => {
                    snap.status = "ready".to_string();
                    snap.installer_path = info["installer_path"].as_str().map(String::from);
                    snap.cached = info["cached"].as_bool().unwrap_or(false);
                    if let Some(sz) = info["size"].as_u64() {
                        snap.size = Some(sz);
                        snap.downloaded_bytes = sz;
                    }
                    snap.progress = 100.0;
                    snap.error = None;
                }
                Ok(Err(err)) => {
                    if err.contains("已取消") {
                        snap.status = "available".to_string();
                        snap.error = None;
                        snap.downloaded_bytes = 0;
                        snap.progress = 0.0;
                        snap.installer_path = None;
                    } else {
                        snap.status = "error".to_string();
                        snap.error = Some(err);
                        snap.installer_path = None;
                    }
                }
                Err(err) => {
                    snap.status = "error".to_string();
                    snap.error = Some(format!("下载更新失败: {err}"));
                    snap.installer_path = None;
                }
            }
        }
        self.emit_state(app);
        self.state_json()
    }

    pub fn cancel(&self, app: &AppHandle) -> Value {
        self.cancel_flag.store(true, Ordering::Relaxed);
        self.emit_state(app);
        self.state_json()
    }

    pub async fn install(&self, app: &AppHandle) -> Value {
        let (version, installer_path) = {
            let mut snap = self.snapshot.lock().unwrap();
            if matches!(snap.status.as_str(), "checking" | "downloading" | "installing") {
                return snap.to_json(self.auto_check());
            }
            let (Some(ver), Some(path)) = (snap.latest_version.clone(), snap.installer_path.clone())
            else {
                snap.status = "error".to_string();
                snap.error = Some("请先下载并校验更新安装包".to_string());
                return snap.to_json(self.auto_check());
            };
            snap.status = "installing".to_string();
            snap.error = None;
            (ver, PathBuf::from(path))
        };
        self.emit_state(app);

        let cache_dir = self.cache_dir.clone();
        let res = tokio::task::spawn_blocking(move || {
            toolbox_updater::verify_and_launch_update(
                &UPDATER_CONFIG,
                &cache_dir,
                &version,
                &installer_path,
            )
        })
        .await;

        match res {
            Ok(Ok(outcome)) => {
                let state = self.state_json();
                match outcome {
                    InstallOutcome::ExitApp => {
                        let app_exit = app.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                            app_exit.exit(0);
                        });
                    }
                    InstallOutcome::RestartApp => {
                        let app_restart = app.clone();
                        tokio::spawn(async move {
                            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                            app_restart.restart();
                        });
                    }
                }
                state
            }
            Ok(Err(err)) => {
                {
                    let mut snap = self.snapshot.lock().unwrap();
                    snap.status = "error".to_string();
                    snap.error = Some(format!("无法启动更新安装程序：{err}"));
                }
                self.emit_state(app);
                self.state_json()
            }
            Err(err) => {
                {
                    let mut snap = self.snapshot.lock().unwrap();
                    snap.status = "error".to_string();
                    snap.error = Some(format!("无法启动更新安装程序：{err}"));
                }
                self.emit_state(app);
                self.state_json()
            }
        }
    }

    pub fn open_release(&self, app: &AppHandle) -> Value {
        let url = {
            let snap = self.snapshot.lock().unwrap();
            snap.release_url
                .clone()
                .unwrap_or_else(|| UPDATER_CONFIG.repo_releases_url.to_string())
        };
        if let Err(err) = open_in_os(&url) {
            let mut snap = self.snapshot.lock().unwrap();
            snap.error = Some(format!("无法打开发布页面：{err}"));
        }
        self.emit_state(app);
        self.state_json()
    }

    pub fn reveal_installer(&self, app: &AppHandle) -> Value {
        let path_opt = self.snapshot.lock().unwrap().installer_path.clone();
        if let Some(p) = path_opt {
            if let Err(err) = reveal_in_os(&PathBuf::from(p)) {
                let mut snap = self.snapshot.lock().unwrap();
                snap.error = Some(format!("无法显示安装包：{err}"));
            }
        }
        self.emit_state(app);
        self.state_json()
    }
}

pub fn open_in_os(target: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", target])
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(target)
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    #[allow(unreachable_code)]
    Err("不支持的操作系统".to_string())
}

pub fn reveal_in_os(path: &std::path::Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .args(["-R"])
            .arg(path)
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    {
        let dir = path.parent().unwrap_or(path);
        std::process::Command::new("xdg-open")
            .arg(dir)
            .spawn()
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    #[allow(unreachable_code)]
    Err("不支持的操作系统".to_string())
}
