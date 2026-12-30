use crate::settings::{create_session_log_file, strip_vt_and_control};
use chrono::{DateTime, Local};
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

struct Output {
    root: PathBuf,
    target: String,
    started: DateTime<Local>,
    file: Option<PathBuf>,
}

/// A Telnet or serial session creates its file on the first recordable output.
/// Keep the last file available for saving after a disconnect, until the next session.
pub struct SessionLog {
    protocol: &'static str,
    output: Mutex<Option<Output>>,
    emit: Arc<dyn Fn(Value) + Send + Sync>,
    on_file: Arc<dyn Fn(String) + Send + Sync>,
}

impl SessionLog {
    pub fn new(
        protocol: &'static str,
        emit: Arc<dyn Fn(Value) + Send + Sync>,
        on_file: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Self {
        Self {
            protocol,
            output: Mutex::new(None),
            emit,
            on_file,
        }
    }

    pub fn start(&self, root: PathBuf, target: String) {
        *self.output.lock().unwrap() = Some(Output {
            root,
            target,
            started: Local::now(),
            file: None,
        });
    }

    pub fn record(&self, mode: &str, text: &str) {
        if mode == "none" {
            return;
        }
        let printable;
        let data = if mode == "all" {
            text
        } else {
            printable = strip_vt_and_control(text);
            printable.as_str()
        };
        if data.is_empty() {
            return;
        }
        match self.append(data) {
            Ok(None) => {}
            Ok(Some(path)) => {
                let file = path.to_string_lossy().into_owned();
                (self.on_file)(file.clone());
                (self.emit)(json!({"type":format!("{}-log-file",self.protocol), "file":file}));
            }
            Err(e) => (self.emit)(json!({
                "type":format!("{}-log-error", self.protocol),
                "message": format!("日志写入失败：{e}"),
            })),
        }
    }

    fn append(&self, text: &str) -> Result<Option<PathBuf>, String> {
        let mut guard = self.output.lock().unwrap();
        let Some(out) = guard.as_mut() else {
            return Ok(None);
        };
        if let Some(path) = &out.file {
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .and_then(|mut f| f.write_all(text.as_bytes()))
                .map_err(|e| e.to_string())?;
            return Ok(None);
        }
        let file =
            create_session_log_file(&out.root, self.protocol, &out.target, out.started, text)?;
        out.file = Some(file.clone());
        Ok(Some(file))
    }

    pub fn apply(&self, append: bool) -> Result<Option<String>, String> {
        let guard = self.output.lock().unwrap();
        let Some(path) = guard.as_ref().and_then(|out| out.file.as_ref()) else {
            return Ok(None);
        };
        if !append {
            fs::write(path, "").map_err(|e| format!("清空日志失败：{e}"))?;
        }
        Ok(Some(path.to_string_lossy().into_owned()))
    }

    pub fn current(&self) -> Option<(PathBuf, String)> {
        let guard = self.output.lock().unwrap();
        let out = guard.as_ref()?;
        Some((out.file.clone()?, out.target.clone()))
    }
}
