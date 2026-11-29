use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{timeout, Duration};

pub type TelnetEmitFn = Arc<dyn Fn(serde_json::Value) + Send + Sync>;

struct ActiveTelnet {
    id: u64,
    tx: mpsc::UnboundedSender<Vec<u8>>,
    abort_handle: tokio::task::AbortHandle,
}

pub struct TelnetClient {
    active: Arc<Mutex<Option<ActiveTelnet>>>,
    seq: AtomicU64,
    emit: TelnetEmitFn,
}

impl TelnetClient {
    pub fn new(emit: TelnetEmitFn) -> Self {
        Self {
            active: Arc::new(Mutex::new(None)),
            seq: AtomicU64::new(1),
            emit,
        }
    }

    pub fn close(&self) {
        let prev = self.active.lock().unwrap().take();
        if let Some(conn) = prev {
            conn.abort_handle.abort();
        }
    }

    pub fn write(&self, text: &str) -> Result<(), String> {
        if text.chars().count() > 65536 {
            return Err("输入过长".to_string());
        }
        let guard = self.active.lock().unwrap();
        let Some(ref conn) = *guard else {
            return Err("Telnet 未连接".to_string());
        };
        let raw = text.as_bytes();
        let mut escaped = Vec::with_capacity(raw.len());
        for &b in raw {
            escaped.push(b);
            if b == 255 {
                escaped.push(255);
            }
        }
        conn.tx
            .send(escaped)
            .map_err(|_| "Telnet 未连接".to_string())
    }

    pub async fn connect(&self, host: &str, port: u16) -> Result<(), String> {
        let host = host.trim();
        if host.is_empty() || port == 0 {
            return Err("Telnet 地址或端口无效".to_string());
        }
        self.close();
        let id = self.seq.fetch_add(1, Ordering::Relaxed);
        let addr = format!("{host}:{port}");
        let stream = timeout(Duration::from_secs(15), TcpStream::connect(&addr))
            .await
            .map_err(|_| "Telnet 连接超时".to_string())?
            .map_err(|e| format!("Telnet 连接失败：{e}"))?;

        let (mut reader, mut writer) = stream.into_split();
        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let tx_iac = tx.clone();

        let active_ref = Arc::clone(&self.active);
        let emit_ref = Arc::clone(&self.emit);

        let handle = tokio::spawn(async move {
            let write_task = tokio::spawn(async move {
                while let Some(data) = rx.recv().await {
                    if writer.write_all(&data).await.is_err() {
                        break;
                    }
                }
            });

            let mut buf = [0u8; 4096];
            let mut state: u8 = 0;
            let mut command: u8 = 0;
            let mut pending_utf8: Vec<u8> = Vec::new();

            loop {
                match reader.read(&mut buf).await {
                    Ok(0) => break,
                    Ok(n) => {
                        let mut clean = Vec::with_capacity(n);
                        for &byte in &buf[..n] {
                            match state {
                                0 => {
                                    if byte == 255 {
                                        state = 1;
                                    } else {
                                        clean.push(byte);
                                    }
                                }
                                1 => {
                                    if byte == 255 {
                                        clean.push(255);
                                        state = 0;
                                    } else if byte == 250 {
                                        state = 3;
                                    } else if matches!(byte, 251..=254) {
                                        command = byte;
                                        state = 2;
                                    } else {
                                        state = 0;
                                    }
                                }
                                2 => {
                                    if command == 253 {
                                        let _ = tx_iac.send(vec![255, 252, byte]);
                                    } else if command == 251 {
                                        let _ = tx_iac.send(vec![255, 254, byte]);
                                    }
                                    state = 0;
                                }
                                3 => {
                                    if byte == 255 {
                                        state = 4;
                                    }
                                }
                                4 => {
                                    state = if byte == 240 { 0 } else { 3 };
                                }
                                _ => state = 0,
                            }
                        }
                        if !clean.is_empty() {
                            let is_current = active_ref
                                .lock()
                                .unwrap()
                                .as_ref()
                                .map(|a| a.id == id)
                                .unwrap_or(false);
                            if !is_current {
                                break;
                            }
                            pending_utf8.extend_from_slice(&clean);
                            let decoded = take_valid_utf8(&mut pending_utf8);
                            if !decoded.is_empty() {
                                emit_ref(serde_json::json!({
                                    "type": "telnet-data",
                                    "message": decoded,
                                }));
                            }
                        }
                    }
                    Err(err) => {
                        let is_current = active_ref
                            .lock()
                            .unwrap()
                            .as_ref()
                            .map(|a| a.id == id)
                            .unwrap_or(false);
                        if is_current {
                            emit_ref(serde_json::json!({
                                "type": "telnet-status",
                                "message": err.to_string(),
                            }));
                        }
                        break;
                    }
                }
            }

            write_task.abort();
            let mut guard = active_ref.lock().unwrap();
            if guard.as_ref().map(|a| a.id == id).unwrap_or(false) {
                *guard = None;
                drop(guard);
                emit_ref(serde_json::json!({
                    "type": "telnet-status",
                    "message": "已断开",
                }));
            }
        });

        *self.active.lock().unwrap() = Some(ActiveTelnet {
            id,
            tx,
            abort_handle: handle.abort_handle(),
        });
        (self.emit)(serde_json::json!({
            "type": "telnet-status",
            "message": "已连接",
        }));
        Ok(())
    }
}

pub fn take_valid_utf8(buf: &mut Vec<u8>) -> String {
    if buf.is_empty() {
        return String::new();
    }
    match std::str::from_utf8(buf) {
        Ok(s) => {
            let out = s.to_string();
            buf.clear();
            out
        }
        Err(err) => {
            let valid_up_to = err.valid_up_to();
            if let Some(error_len) = err.error_len() {
                // Invalid byte sequence: emit valid prefix + replacement char and advance
                let mut out = String::from_utf8_lossy(&buf[..valid_up_to]).into_owned();
                out.push('\u{FFFD}');
                buf.drain(..valid_up_to + error_len);
                out.push_str(&take_valid_utf8(buf));
                out
            } else {
                // Incomplete multi-byte UTF-8 sequence at the end; hold trailing bytes
                let out = String::from_utf8_lossy(&buf[..valid_up_to]).into_owned();
                buf.drain(..valid_up_to);
                out
            }
        }
    }
}
