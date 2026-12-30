use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};
use tokio::time::{sleep_until, timeout, Duration, Instant};

pub type TelnetEmitFn = Arc<dyn Fn(serde_json::Value) + Send + Sync>;

struct KeepaliveConfig {
    interval: Duration,
    payload: Vec<u8>,
    display: String,
}

enum TelnetCommand {
    Raw(Vec<u8>),
    UserInput(Vec<u8>),
    SetKeepalive(Option<KeepaliveConfig>, oneshot::Sender<()>),
}

fn escape_telnet_bytes(text: &str) -> Vec<u8> {
    let raw = text.as_bytes();
    let mut escaped = Vec::with_capacity(raw.len());
    for &b in raw {
        escaped.push(b);
        if b == 255 {
            escaped.push(255);
        }
    }
    escaped
}

struct ActiveTelnet {
    id: u64,
    tx: mpsc::UnboundedSender<TelnetCommand>,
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
        conn.tx
            .send(TelnetCommand::UserInput(escape_telnet_bytes(text)))
            .map_err(|_| "Telnet 未连接".to_string())
    }

    pub async fn set_keepalive(
        &self,
        enabled: bool,
        interval_secs: u64,
        payload: String,
        display: String,
    ) -> Result<(), String> {
        let config = if enabled {
            if !(5..=3600).contains(&interval_secs) {
                return Err("空闲保活间隔需在 5 至 3600 秒之间".to_string());
            }
            if payload.is_empty() {
                return Err("空闲保活发送内容无效".to_string());
            }
            if payload.len() > 4096 {
                return Err("空闲保活发送内容不能超过 4096 字节".to_string());
            }
            Some(KeepaliveConfig {
                interval: Duration::from_secs(interval_secs),
                payload: escape_telnet_bytes(&payload),
                display,
            })
        } else {
            None
        };
        let (ack, applied) = oneshot::channel();
        {
            let guard = self.active.lock().unwrap();
            let Some(ref conn) = *guard else {
                return if enabled {
                    Err("Telnet 未连接".to_string())
                } else {
                    Ok(())
                };
            };
            if conn.tx.send(TelnetCommand::SetKeepalive(config, ack)).is_err() {
                return if enabled {
                    Err("Telnet 未连接".to_string())
                } else {
                    Ok(())
                };
            }
        }
        match applied.await {
            Ok(()) => Ok(()),
            Err(_) => {
                if enabled {
                    Err("Telnet 未连接".to_string())
                } else {
                    Ok(())
                }
            }
        }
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
        let (tx, mut rx) = mpsc::unbounded_channel::<TelnetCommand>();
        let tx_iac = tx.clone();

        let active_ref = Arc::clone(&self.active);
        let emit_ref = Arc::clone(&self.emit);
        let emit_write = Arc::clone(&self.emit);

        let handle = tokio::spawn(async move {
            let write_task = tokio::spawn(async move {
                let mut keepalive: Option<KeepaliveConfig> = None;
                let mut next_keepalive: Option<Instant> = None;
                loop {
                    tokio::select! {
                        cmd = rx.recv() => match cmd {
                            Some(TelnetCommand::Raw(data)) => {
                                if writer.write_all(&data).await.is_err() {
                                    break;
                                }
                            }
                            Some(TelnetCommand::UserInput(data)) => {
                                if let Some(ref cfg) = keepalive {
                                    next_keepalive = Some(Instant::now() + cfg.interval);
                                }
                                if writer.write_all(&data).await.is_err() {
                                    break;
                                }
                                if let Some(ref cfg) = keepalive {
                                    next_keepalive = Some(Instant::now() + cfg.interval);
                                }
                            }
                            Some(TelnetCommand::SetKeepalive(cfg, ack)) => {
                                next_keepalive = cfg.as_ref().map(|c| Instant::now() + c.interval);
                                keepalive = cfg;
                                let _ = ack.send(());
                            }
                            None => break,
                        },
                        _ = async {
                            match next_keepalive {
                                Some(deadline) => sleep_until(deadline).await,
                                None => std::future::pending().await,
                            }
                        } => {
                            if let Some(ref cfg) = keepalive {
                                if writer.write_all(&cfg.payload).await.is_err() {
                                    break;
                                }
                                next_keepalive = Some(Instant::now() + cfg.interval);
                                emit_write(serde_json::json!({
                                    "type": "telnet-keepalive-sent",
                                    "message": cfg.display,
                                }));
                            } else {
                                next_keepalive = None;
                            }
                        }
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
                                        let _ = tx_iac.send(TelnetCommand::Raw(vec![255, 252, byte]));
                                    } else if command == 251 {
                                        let _ = tx_iac.send(TelnetCommand::Raw(vec![255, 254, byte]));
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
