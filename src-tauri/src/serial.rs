use encoding_rs::UTF_8;
use serde::Deserialize;
use serde_json::{json, Value};
use serialport::{DataBits, FlowControl, Parity, SerialPort, SerialPortType, StopBits};
use std::io;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, SyncSender, TrySendError},
    Arc, Mutex,
};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

type Emit = Arc<dyn Fn(Value) + Send + Sync>;
const IO_SLICE: Duration = Duration::from_millis(10);
const CANCELLED: &str = "串口连接已取消";
const DISCONNECTED: &str = "串口未连接";

#[derive(Deserialize)]
pub struct SerialNode {
    name: String,
    port: String,
    baud: u32,
    bits: u8,
    parity: String,
    stop: u8,
    flow: String,
    end: String,
}

// Metadata-only enumeration. Keep serialport `default-features = false` in Cargo.toml
// so Linux uses /sys/class/tty (not libudev's serial8250 open() probe) and active
// serial handles are never touched or disconnected by re-enumeration.
fn devices() -> Result<Vec<serialport::SerialPortInfo>, String> {
    let mut ports = serialport::available_ports().map_err(|e| format!("枚举串口失败：{e}"))?;
    #[cfg(unix)]
    ports.retain(|p| {
        use std::os::unix::fs::FileTypeExt;
        let path = Path::new(&p.port_name);
        #[cfg(target_os = "linux")]
        if let Some(line) = p.port_name.strip_prefix("/dev/ttyS") {
            // The 8250 driver publishes unused UART slots too. Inspect them without
            // opening the line (probing by opening could change modem control pins).
            if line.bytes().all(|c| c.is_ascii_digit())
                && std::fs::read_to_string(format!("/sys/class/tty/ttyS{line}/type"))
                    .is_ok_and(|kind| kind.trim() == "0")
            {
                return false;
            }
        }
        path.starts_with("/dev")
            && path
                .symlink_metadata()
                .is_ok_and(|m| m.file_type().is_char_device())
    });
    ports.sort_by(|a, b| {
        let usb =
            |p: &serialport::SerialPortInfo| matches!(p.port_type, SerialPortType::UsbPort(_));
        usb(b)
            .cmp(&usb(a))
            .then_with(|| a.port_name.cmp(&b.port_name))
    });
    ports.dedup_by(|a, b| a.port_name == b.port_name);
    Ok(ports)
}

pub fn list_ports() -> Result<Value, String> {
    let mut items = Vec::new();
    for port in devices()? {
        let description = match port.port_type {
            SerialPortType::UsbPort(info) => {
                let mut label = format!(
                    "{} {:04X}:{:04X}",
                    info.product.as_deref().unwrap_or("USB"),
                    info.vid,
                    info.pid
                );
                if let Some(serial) = info.serial_number.filter(|s| !s.is_empty()) {
                    label.push_str(&format!(" · {serial}"));
                }
                label
            }
            SerialPortType::BluetoothPort => "蓝牙串口".to_string(),
            SerialPortType::PciPort => "PCI 串口".to_string(),
            SerialPortType::Unknown => String::new(),
        };
        items.push(json!({"path": port.port_name, "description": description}));
    }
    Ok(Value::Array(items))
}

impl SerialNode {
    fn builder(&self) -> Result<serialport::SerialPortBuilder, String> {
        if self.name.trim().is_empty()
            || self.name.chars().count() > 200
            || self.name.chars().any(char::is_control)
        {
            return Err("串口节点名称无效".into());
        }
        if self.port.is_empty() || self.port.len() > 1024 || !(1..=4_000_000).contains(&self.baud) {
            return Err("串口或波特率无效".into());
        }
        if !matches!(self.end.as_str(), "CRLF" | "LF" | "CR" | "NONE") {
            return Err("串口换行符无效".into());
        }
        let bits = match self.bits {
            5 => DataBits::Five,
            6 => DataBits::Six,
            7 => DataBits::Seven,
            8 => DataBits::Eight,
            _ => return Err("串口数据位无效".into()),
        };
        let parity = match self.parity.as_str() {
            "N" => Parity::None,
            "E" => Parity::Even,
            "O" => Parity::Odd,
            _ => return Err("串口校验位无效".into()),
        };
        let stop = match self.stop {
            1 => StopBits::One,
            2 => StopBits::Two,
            _ => return Err("串口停止位无效".into()),
        };
        let flow = match self.flow.as_str() {
            "none" => FlowControl::None,
            "hardware" => FlowControl::Hardware,
            "software" => FlowControl::Software,
            _ => return Err("串口流控无效".into()),
        };
        Ok(serialport::new(&self.port, self.baud)
            .data_bits(bits)
            .stop_bits(stop)
            .parity(parity)
            .flow_control(flow)
            .timeout(IO_SLICE))
    }
}

fn open_port(
    path: &str,
    builder: serialport::SerialPortBuilder,
    cancel: &AtomicBool,
) -> Result<Box<dyn SerialPort>, String> {
    // Recheck at open time. Saved nodes are untrusted and devices may have been removed.
    if !devices()?.iter().any(|p| p.port_name == path) {
        return Err(format!("未找到串口 {path}，请检查设备并刷新端口列表"));
    }
    if cancel.load(Ordering::Acquire) {
        return Err(CANCELLED.into());
    }
    let port = builder
        .open_native()
        .map_err(|e| format!("打开串口 {path} 失败，请检查端口占用、访问权限和串口参数：{e}"))?;
    #[cfg(unix)]
    {
        use nix::fcntl::{fcntl, FcntlArg, OFlag};
        use std::os::fd::AsRawFd;
        // poll's timeout does not cover a blocking write after partial buffer space opens.
        let fd = port.as_raw_fd();
        let flags = fcntl(fd, FcntlArg::F_GETFL).map_err(|e| e.to_string())?;
        fcntl(
            fd,
            FcntlArg::F_SETFL(OFlag::from_bits_retain(flags) | OFlag::O_NONBLOCK),
        )
        .map_err(|e| format!("设置串口非阻塞模式失败：{e}"))?;
    }
    Ok(Box::new(port))
}

struct KeepaliveConfig {
    interval: Duration,
    payload: String,
}

enum SerialCommand {
    Write {
        text: String,
        result: oneshot::Sender<Result<(), String>>,
    },
    SetKeepalive {
        config: Option<KeepaliveConfig>,
        result: oneshot::Sender<Result<(), String>>,
    },
}

struct PendingWrite {
    text: String,
    result: Option<oneshot::Sender<Result<(), String>>>,
}

struct Worker {
    tx: SyncSender<SerialCommand>,
    stop: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

pub struct SerialClient {
    emit: Emit,
    lifecycle: tokio::sync::Mutex<()>,
    worker: Mutex<Option<Worker>>,
}

impl SerialClient {
    pub fn new(emit: Emit) -> Self {
        Self {
            emit,
            lifecycle: tokio::sync::Mutex::new(()),
            worker: Mutex::new(None),
        }
    }

    pub fn shutdown(&self) {
        if let Some(worker) = self.worker.lock().unwrap().as_ref() {
            worker.stop.store(true, Ordering::Release);
        }
    }

    async fn stop_worker(&self) -> bool {
        let previous = self.worker.lock().unwrap().take();
        if let Some(mut worker) = previous {
            worker.stop.store(true, Ordering::Release);
            // If still queued, never open the device. A running blocking task
            // cooperatively exits on its next I/O slice.
            worker.task.abort();
            let _ = (&mut worker.task).await;
            return true;
        }
        false
    }

    pub async fn close(&self) {
        let _guard = self.lifecycle.lock().await;
        if self.stop_worker().await {
            (self.emit)(json!({"type":"serial-status", "message":"已断开"}));
        }
    }

    pub async fn connect(
        &self,
        node: SerialNode,
        prepare: impl FnOnce(String) -> Result<(), String>,
    ) -> Result<(), String> {
        let builder = node.builder()?;
        let ready = {
            let _guard = self.lifecycle.lock().await;
            self.stop_worker().await;
            let mut worker = self.worker.lock().unwrap();
            let port_name = Path::new(&node.port)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&node.port);
            prepare(format!("{}--{port_name}", node.name.trim()))?;
            let (tx, rx) = mpsc::sync_channel(32);
            let (started, ready) = oneshot::channel();
            let stop = Arc::new(AtomicBool::new(false));
            let cancel = Arc::clone(&stop);
            let emit = Arc::clone(&self.emit);
            let task = tokio::task::spawn_blocking(move || {
                let mut port = match open_port(&node.port, builder, &cancel) {
                    Ok(port) => port,
                    Err(e) => {
                        let _ = started.send(Err(e));
                        return;
                    }
                };
                if cancel.load(Ordering::Acquire) || started.is_closed() {
                    let _ = started.send(Err(CANCELLED.into()));
                    return;
                }
                emit(json!({"type":"serial-status","message":"已连接"}));
                if started.send(Ok(())).is_err() {
                    emit(json!({"type":"serial-status","message":"已断开"}));
                    return;
                }
                let result = pump(port.as_mut(), rx, &cancel, &emit);
                drop(port);
                if let Err(e) = result {
                    if !cancel.load(Ordering::Acquire) {
                        emit(
                            json!({"type":"serial-status","message":format!("串口 {} 已断开，请检查设备后重新连接：{e}",node.port)}),
                        );
                    }
                }
            });
            *worker = Some(Worker { tx, stop, task });
            ready
        };
        ready.await.map_err(|_| CANCELLED.to_string())?
    }

    pub async fn write(&self, text: String) -> Result<(), String> {
        if text.len() > 65_536 {
            return Err("单次串口输入不能超过 65536 字节".into());
        }
        let (result, done) = oneshot::channel();
        {
            let active = self.worker.lock().unwrap();
            let worker = active.as_ref().ok_or(DISCONNECTED)?;
            worker
                .tx
                .try_send(SerialCommand::Write { text, result })
                .map_err(|e| match e {
                    TrySendError::Full(_) => "串口发送队列已满，请稍后重试",
                    TrySendError::Disconnected(_) => DISCONNECTED,
                })?;
        }
        done.await.map_err(|_| DISCONNECTED.to_string())?
    }

    pub async fn set_keepalive(
        &self,
        enabled: bool,
        interval_secs: u64,
        payload: String,
    ) -> Result<(), String> {
        let config = if enabled {
            if !(5..=3600).contains(&interval_secs) {
                return Err("空闲保活间隔需在 5 至 3600 秒之间".into());
            }
            if payload.is_empty() {
                return Err("空闲保活发送内容无效".into());
            }
            if payload.len() > 4096 {
                return Err("空闲保活发送内容不能超过 4096 字节".into());
            }
            Some(KeepaliveConfig {
                interval: Duration::from_secs(interval_secs),
                payload,
            })
        } else {
            None
        };
        let (result, done) = oneshot::channel();
        {
            let active = self.worker.lock().unwrap();
            let Some(worker) = active.as_ref() else {
                return if enabled { Err(DISCONNECTED.into()) } else { Ok(()) };
            };
            worker
                .tx
                .try_send(SerialCommand::SetKeepalive { config, result })
                .map_err(|e| match e {
                    TrySendError::Full(_) => "串口发送队列已满，请稍后重试",
                    TrySendError::Disconnected(_) => DISCONNECTED,
                })?;
        }
        match done.await {
            Ok(res) => res,
            Err(_) => if enabled { Err(DISCONNECTED.into()) } else { Ok(()) },
        }
    }
}

fn retry(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
    )
}

// One owner per handle. Service both directions even when flow control stalls writes.
fn pump(
    port: &mut dyn SerialPort,
    rx: Receiver<SerialCommand>,
    stop: &AtomicBool,
    emit: &Emit,
) -> io::Result<()> {
    let mut buf = [0; 4096];
    let mut decoder = UTF_8.new_decoder_without_bom_handling();
    let mut text = String::new();
    let mut last_emit = Instant::now();
    let mut pending: Option<PendingWrite> = None;
    let mut offset = 0;
    let mut progress = Instant::now();
    let mut keepalive: Option<KeepaliveConfig> = None;
    let mut next_keepalive: Option<Instant> = None;
    let result = loop {
        if stop.load(Ordering::Acquire) {
            break Ok(());
        }
        while pending.is_none() {
            match rx.try_recv() {
                Ok(SerialCommand::SetKeepalive { config, result }) => {
                    next_keepalive = config.as_ref().map(|cfg| Instant::now() + cfg.interval);
                    keepalive = config;
                    let _ = result.send(Ok(()));
                }
                Ok(SerialCommand::Write { text, result }) => {
                    if let Some(ref cfg) = keepalive {
                        next_keepalive = Some(Instant::now() + cfg.interval);
                    }
                    pending = Some(PendingWrite {
                        text,
                        result: Some(result),
                    });
                    offset = 0;
                    progress = Instant::now();
                }
                Err(_) => break,
            }
        }
        if pending.is_none() && next_keepalive.is_some_and(|deadline| Instant::now() >= deadline) {
            if let Some(ref cfg) = keepalive {
                pending = Some(PendingWrite {
                    text: cfg.payload.clone(),
                    result: None,
                });
                offset = 0;
                progress = Instant::now();
                next_keepalive = Some(Instant::now() + cfg.interval);
            } else {
                next_keepalive = None;
            }
        }
        if let Some(req) = pending.as_ref() {
            if offset < req.text.len() {
                match port.write(&req.text.as_bytes()[offset..]) {
                    Ok(n) if n > 0 => {
                        offset += n;
                        progress = Instant::now();
                    }
                    Ok(_) => (),
                    Err(e) if retry(&e) => (),
                    Err(e) => break Err(e),
                }
            }
            if offset == req.text.len() {
                let done = pending.take().unwrap();
                if let Some(result) = done.result {
                    if let Some(ref cfg) = keepalive {
                        next_keepalive = Some(Instant::now() + cfg.interval);
                    }
                    let _ = result.send(Ok(()));
                }
            } else if progress.elapsed() > Duration::from_secs(2) {
                break Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "串口发送超时，请检查流控配置",
                ));
            }
        }
        match port.read(&mut buf) {
            Ok(0) => break Err(io::Error::new(io::ErrorKind::BrokenPipe, "设备已移除")),
            Ok(n) => {
                text.reserve(decoder.max_utf8_buffer_length(n).unwrap());
                let _ = decoder.decode_to_string(&buf[..n], &mut text, false);
            }
            Err(e) if retry(&e) => (),
            Err(e) => break Err(e),
        }
        // Batch short bursts without delaying interactive echo or growing the buffer unboundedly.
        if !text.is_empty() && (text.len() >= buf.len() || last_emit.elapsed() >= IO_SLICE) {
            emit(json!({"type":"serial-data","message":text}));
            text.clear();
            last_emit = Instant::now();
        }
    };
    if let (Some(req), Err(err)) = (pending, &result) {
        if let Some(tx) = req.result {
            let _ = tx.send(Err(format!("串口发送失败：{err}")));
        }
    }
    text.reserve(4);
    let _ = decoder.decode_to_string(&[], &mut text, true);
    if !text.is_empty() {
        emit(json!({"type":"serial-data","message":text}));
    }
    result
}
