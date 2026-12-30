//! APKs use a separate release index under /ssh-log-viewer/android/.
//! No server login, caller-provided URL, or caller-provided path enters the update flow.
use serde_json::Value;
use std::{
    fs,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tauri::{ipc::Channel, AppHandle, Manager, State};
use toolbox_updater::{check_update, download_update, parse_version, UpdaterConfig};

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const CONFIG: UpdaterConfig = UpdaterConfig {
    slug: "ssh-log-viewer-android",
    asset_prefix: "ssh-log-viewer",
    release_api: "https://64.81.112.231:9443/ssh-log-viewer/android/latest.json",
    release_root: "https://64.81.112.231:9443/ssh-log-viewer/android/releases",
    repo_releases_url: "https://64.81.112.231:9443/ssh-log-viewer/android",
    windows_ext: "",
    linux_ext: "",
    macos_ext: "",
};

#[derive(Clone, Default)]
pub struct Updates(Arc<Mutex<Option<(u32, Arc<AtomicBool>)>>>);

struct Job {
    owner: Updates,
    cancelled: Arc<AtomicBool>,
}

impl Job {
    fn begin(state: &Updates, id: u32) -> Result<Self, String> {
        let mut slot = state.0.lock().map_err(|_| "更新服务暂时不可用")?;
        if slot.is_some() {
            return Err("正在处理上一次更新，请稍后重试".into());
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        *slot = Some((id, cancelled.clone()));
        Ok(Self {
            owner: state.clone(),
            cancelled,
        })
    }

    fn check(&self) -> Result<(), String> {
        if self.cancelled.load(Ordering::Relaxed) {
            Err("已取消更新".into())
        } else {
            Ok(())
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.owner.0.lock() {
            *slot = None;
        }
    }
}

#[tauri::command]
pub fn cancel_mobile_update(state: State<'_, Updates>, id: u32) {
    if let Ok(slot) = state.0.lock() {
        if let Some((active, flag)) = slot.as_ref() {
            if *active == id {
                flag.store(true, Ordering::Relaxed);
            }
        }
    }
}

fn prune(root: &Path, keep: Option<&str>) {
    if let Ok(entries) = fs::read_dir(root) {
        for file in entries.flatten() {
            let name = file.file_name();
            let name = name.to_string_lossy();
            if keep != Some(name.as_ref())
                && parse_version(&name).is_ok()
                && file.file_type().is_ok_and(|t| t.is_dir())
            {
                let _ = fs::remove_dir_all(file.path());
            }
        }
    }
}

#[tauri::command]
pub async fn mobile_update(
    app: AppHandle,
    state: State<'_, Updates>,
    id: u32,
    version: Option<String>,
    progress: Channel<Value>,
) -> Result<Value, String> {
    let job = Job::begin(state.inner(), id)?;
    let root = app
        .path()
        .app_cache_dir()
        .map_err(|_| "无法访问应用缓存")?
        .join("lv-updates");
    tauri::async_runtime::spawn_blocking(move || {
        let cancel = || job.check();
        let Some(version) = version else {
            let result = check_update(&CONFIG, CURRENT, &cancel)?;
            cancel()?;
            if result["supported"] != true {
                return Err("暂时没有适用于安卓的安装包".into());
            }
            let keep = result["latest_version"]
                .as_str()
                .filter(|_| result["status"] == "available");
            prune(&root, keep);
            return Ok(result);
        };
        let requested = parse_version(&version)?;
        if requested.to_string() != version
            || !requested.pre.is_empty()
            || !requested.build.is_empty()
            || requested <= parse_version(CURRENT)?
        {
            return Err("仅可安装更高版本的安卓正式构建".into());
        }
        let result = download_update(&CONFIG, &root, &version, &cancel, &|v| {
            if progress.send(v).is_err() {
                job.cancelled.store(true, Ordering::Relaxed);
            }
        })?;
        cancel()?;
        Ok(serde_json::json!({"version": version, "size": result["size"]}))
    })
    .await
    .map_err(|_| "更新任务中断，请重试".to_string())?
}
