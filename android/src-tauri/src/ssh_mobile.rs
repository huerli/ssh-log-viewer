//! Android SSH / Jump-host / SFTP / PTY shell client built on pure-Rust russh.
//! Host key verification is delegated to the mobile UI Bottom Sheet via events.
use crate::settings::{load_known_hosts, save_known_hosts};
use crate::telnet::take_valid_utf8;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use regex::Regex;
use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::{self, HashAlg, PrivateKeyWithHashAlg, PublicKey};
use russh::ChannelMsg;
use russh_sftp::client::SftpSession;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;

pub type EmitFn = Arc<dyn Fn(Value) + Send + Sync>;

#[derive(Default)]
pub struct HostKeyHub {
    pending: Mutex<HashMap<String, oneshot::Sender<bool>>>,
}

impl HostKeyHub {
    pub fn register(&self, id: String, tx: oneshot::Sender<bool>) {
        if let Ok(mut map) = self.pending.lock() {
            map.insert(id, tx);
        }
    }

    pub fn respond(&self, id: &str, accepted: bool) -> bool {
        let tx = self.pending.lock().ok().and_then(|mut m| m.remove(id));
        if let Some(tx) = tx {
            let _ = tx.send(accepted);
            true
        } else {
            false
        }
    }

    pub fn remove(&self, id: &str) {
        if let Ok(mut map) = self.pending.lock() {
            map.remove(id);
        }
    }

    pub fn cancel_all(&self) {
        if let Ok(mut map) = self.pending.lock() {
            for (_, tx) in map.drain() {
                let _ = tx.send(false);
            }
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JumpConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default = "default_auth")]
    pub auth: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub key_pem: String,
    #[serde(default)]
    pub passphrase: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshConnectConfig {
    #[serde(default)]
    pub name: String,
    pub host: String,
    #[serde(default = "default_ssh_port")]
    pub port: u16,
    pub username: String,
    #[serde(default = "default_auth")]
    pub auth: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub key_pem: String,
    #[serde(default)]
    pub passphrase: String,
    #[serde(default)]
    pub jump: Option<JumpConfig>,
}

fn default_ssh_port() -> u16 {
    22
}

fn default_auth() -> String {
    "password".to_string()
}

pub struct MobileSshHandler {
    pub identity: String,
    pub role: String,
    pub cancel: Arc<AtomicBool>,
    pub known_hosts: Arc<Mutex<HashMap<String, String>>>,
    pub known_hosts_path: PathBuf,
    pub hub: Arc<HostKeyHub>,
    pub emit: EmitFn,
    pub connected_flag: Arc<AtomicBool>,
    pub on_close: Arc<dyn Fn() + Send + Sync>,
}

impl client::Handler for MobileSshHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKey,
    ) -> Result<bool, Self::Error> {
        if self.cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }
        let fp = server_public_key.fingerprint(HashAlg::Sha256);
        let fp_hex = hex::encode(fp.as_bytes());
        let known = self
            .known_hosts
            .lock()
            .ok()
            .and_then(|m| m.get(&self.identity).cloned());
        if known.as_deref() == Some(fp_hex.as_str()) {
            return Ok(!self.cancel.load(Ordering::Relaxed));
        }

        let display = |hex_str: &str| -> String {
            let bytes = hex::decode(hex_str).unwrap_or_default();
            format!("SHA256:{}", B64.encode(bytes).trim_end_matches('='))
        };

        let request_id = uuid::Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel::<bool>();
        self.hub.register(request_id.clone(), tx);

        (self.emit)(json!({
            "type": "host-key-verify",
            "requestId": request_id,
            "identity": self.identity,
            "role": self.role,
            "changed": known.is_some(),
            "fingerprint": display(&fp_hex),
            "oldFingerprint": known.as_deref().map(display),
        }));

        let accepted = match timeout(Duration::from_secs(90), rx).await {
            Ok(Ok(val)) => val,
            _ => {
                self.hub.remove(&request_id);
                false
            }
        };

        if !accepted || self.cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }

        if let Ok(mut map) = self.known_hosts.lock() {
            map.insert(self.identity.clone(), fp_hex);
            let _ = save_known_hosts(&self.known_hosts_path, &map);
        }
        Ok(true)
    }

    async fn disconnected(
        &mut self,
        _reason: client::DisconnectReason<Self::Error>,
    ) -> Result<(), Self::Error> {
        if self.connected_flag.swap(false, Ordering::SeqCst) {
            (self.on_close)();
        }
        Ok(())
    }
}

pub struct SshMobileSession {
    pub name: String,
    pub host: String,
    pub port: u16,
    pub client: Arc<Handle<MobileSshHandler>>,
    pub jump: Option<Arc<Handle<MobileSshHandler>>>,
    pub sftp: Arc<SftpSession>,
    pub connected_flag: Arc<AtomicBool>,
    pub jump_connected_flag: Option<Arc<AtomicBool>>,
}

impl SshMobileSession {
    pub async fn close_all(&self) {
        self.connected_flag.store(false, Ordering::SeqCst);
        if let Some(ref jf) = self.jump_connected_flag {
            jf.store(false, Ordering::SeqCst);
        }
        let _ = self.sftp.close().await;
        let _ = self
            .client
            .disconnect(russh::Disconnect::ByApplication, "", "en")
            .await;
        if let Some(ref jump) = self.jump {
            let _ = jump
                .disconnect(russh::Disconnect::ByApplication, "", "en")
                .await;
        }
    }
}

fn make_client_config() -> Arc<client::Config> {
    let mut cfg = client::Config::default();
    cfg.keepalive_interval = Some(Duration::from_secs(15));
    cfg.keepalive_max = 3;
    cfg.inactivity_timeout = None;
    Arc::new(cfg)
}

async fn authenticate(
    handle: &mut Handle<MobileSshHandler>,
    host: &str,
    port: u16,
    username: &str,
    auth: &str,
    password: &str,
    key_pem: &str,
    passphrase: &str,
    role: &str,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("连接已取消".to_string());
    }
    let ok = match auth {
        "key" => {
            if key_pem.trim().is_empty() {
                return Err(format!("{role}未提供私钥内容"));
            }
            let pass = if passphrase.is_empty() {
                None
            } else {
                Some(passphrase)
            };
            let key = keys::decode_secret_key(key_pem, pass)
                .map_err(|e| format!("{role}私钥解析失败：{e}"))?;
            let hash_alg = handle
                .best_supported_rsa_hash()
                .await
                .map_err(|e| format!("{role}协商密钥算法失败：{e}"))?
                .flatten();
            let res = handle
                .authenticate_publickey(
                    username,
                    PrivateKeyWithHashAlg::new(Arc::new(key), hash_alg),
                )
                .await
                .map_err(|e| format!("{role}私钥认证失败：{e}"))?;
            matches!(res, AuthResult::Success)
        }
        "agent" => {
            return Err(format!("{role}移动端暂不支持 SSH Agent，请改用密码或私钥认证"));
        }
        _ => {
            if password.is_empty() {
                return Err(format!("{role}未填写密码"));
            }
            let res = handle
                .authenticate_password(username, password)
                .await
                .map_err(|e| format!("{role}密码认证失败：{e}"))?;
            if matches!(res, AuthResult::Success) {
                true
            } else {
                let pass_re = Regex::new(r"(?i)(password|密码|口令)").unwrap();
                let otp_re =
                    Regex::new(r"(?i)(otp|code|token|验证码|动态|verification|one.time)").unwrap();
                let mut ki_ok = false;
                if let Ok(mut resp) = handle
                    .authenticate_keyboard_interactive_start(username, None)
                    .await
                {
                    for _ in 0..4 {
                        match resp {
                            KeyboardInteractiveAuthResponse::Success => {
                                ki_ok = true;
                                break;
                            }
                            KeyboardInteractiveAuthResponse::Failure { .. } => break,
                            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                                if prompts.is_empty() {
                                    match handle
                                        .authenticate_keyboard_interactive_respond(Vec::new())
                                        .await
                                    {
                                        Ok(next) => resp = next,
                                        Err(_) => break,
                                    }
                                } else if prompts.len() == 1
                                    && !prompts[0].echo
                                    && pass_re.is_match(&prompts[0].prompt)
                                    && !otp_re.is_match(&prompts[0].prompt)
                                {
                                    match handle
                                        .authenticate_keyboard_interactive_respond(vec![
                                            password.to_string(),
                                        ])
                                        .await
                                    {
                                        Ok(next) => resp = next,
                                        Err(_) => break,
                                    }
                                } else {
                                    let _ = handle
                                        .authenticate_keyboard_interactive_respond(vec![
                                            String::new();
                                            prompts.len()
                                        ])
                                        .await;
                                    break;
                                }
                            }
                        }
                    }
                }
                ki_ok
            }
        }
    };

    if !ok {
        return Err(format!(
            "{role}认证失败（{username}@{host}:{port}），请检查账号、密码或私钥"
        ));
    }
    Ok(())
}

pub async fn connect_ssh_mobile(
    cfg: &SshConnectConfig,
    known_hosts: Arc<Mutex<HashMap<String, String>>>,
    known_hosts_path: PathBuf,
    hub: Arc<HostKeyHub>,
    cancel: Arc<AtomicBool>,
    emit: EmitFn,
    on_close: Arc<dyn Fn() + Send + Sync>,
) -> Result<SshMobileSession, String> {
    let host = cfg.host.trim();
    let username = cfg.username.trim();
    if host.is_empty() || username.is_empty() || cfg.port == 0 {
        return Err("请填写完整的 SSH 主机、端口与用户名".to_string());
    }

    // Reload known hosts from disk once if empty
    if let Ok(mut map) = known_hosts.lock() {
        if map.is_empty() {
            *map = load_known_hosts(&known_hosts_path);
        }
    }

    let mut jump_handle: Option<Arc<Handle<MobileSshHandler>>> = None;
    let mut jump_flag: Option<Arc<AtomicBool>> = None;

    let connected_flag = Arc::new(AtomicBool::new(true));

    let mut target_handle = if let Some(jump) = cfg.jump.as_ref().filter(|j| j.enabled) {
        let jhost = jump.host.trim();
        let juser = jump.username.trim();
        if jhost.is_empty() || juser.is_empty() || jump.port == 0 {
            return Err("跳板机配置不完整，请核对主机、端口和用户名".to_string());
        }
        (emit)(json!({
            "type": "connection-progress",
            "message": format!("正在连接跳板机 {jhost}:{}…", jump.port),
        }));
        let jf = Arc::new(AtomicBool::new(true));
        let jhandler = MobileSshHandler {
            identity: format!("{jhost}:{}", jump.port),
            role: "跳板机".to_string(),
            cancel: Arc::clone(&cancel),
            known_hosts: Arc::clone(&known_hosts),
            known_hosts_path: known_hosts_path.clone(),
            hub: Arc::clone(&hub),
            emit: Arc::clone(&emit),
            connected_flag: Arc::clone(&jf),
            on_close: Arc::clone(&on_close),
        };
        let mut jh = timeout(
            Duration::from_secs(20),
            client::connect(make_client_config(), (jhost, jump.port), jhandler),
        )
        .await
        .map_err(|_| format!("连接跳板机 {jhost}:{} 超时", jump.port))?
        .map_err(|e| format!("连接跳板机失败：{e}"))?;

        authenticate(
            &mut jh,
            jhost,
            jump.port,
            juser,
            &jump.auth,
            &jump.password,
            &jump.key_pem,
            &jump.passphrase,
            "跳板机",
            &cancel,
        )
        .await?;

        (emit)(json!({
            "type": "connection-progress",
            "message": format!("跳板机已就绪，正在转发至 {host}:{}…", cfg.port),
        }));

        let channel = timeout(
            Duration::from_secs(20),
            jh.channel_open_direct_tcpip(host, cfg.port as u32, "127.0.0.1", 0),
        )
        .await
        .map_err(|_| "跳板机转发连接目标超时".to_string())?
        .map_err(|e| format!("跳板机转发失败：{e}"))?;

        let thandler = MobileSshHandler {
            identity: format!("{jhost}:{}->{host}:{}", jump.port, cfg.port),
            role: "目标主机".to_string(),
            cancel: Arc::clone(&cancel),
            known_hosts: Arc::clone(&known_hosts),
            known_hosts_path: known_hosts_path.clone(),
            hub: Arc::clone(&hub),
            emit: Arc::clone(&emit),
            connected_flag: Arc::clone(&connected_flag),
            on_close: Arc::clone(&on_close),
        };
        let th = timeout(
            Duration::from_secs(20),
            client::connect_stream(make_client_config(), channel.into_stream(), thandler),
        )
        .await
        .map_err(|_| format!("通过跳板机连接 {host}:{} 超时", cfg.port))?
        .map_err(|e| format!("通过跳板机连接目标主机失败：{e}"))?;

        jump_handle = Some(Arc::new(jh));
        jump_flag = Some(jf);
        th
    } else {
        (emit)(json!({
            "type": "connection-progress",
            "message": format!("正在连接 {host}:{}…", cfg.port),
        }));
        let thandler = MobileSshHandler {
            identity: format!("{host}:{}", cfg.port),
            role: "目标主机".to_string(),
            cancel: Arc::clone(&cancel),
            known_hosts: Arc::clone(&known_hosts),
            known_hosts_path: known_hosts_path.clone(),
            hub: Arc::clone(&hub),
            emit: Arc::clone(&emit),
            connected_flag: Arc::clone(&connected_flag),
            on_close: Arc::clone(&on_close),
        };
        timeout(
            Duration::from_secs(20),
            client::connect(make_client_config(), (host, cfg.port), thandler),
        )
        .await
        .map_err(|_| format!("连接 {host}:{} 超时", cfg.port))?
        .map_err(|e| format!("连接 SSH 失败：{e}"))?
    };

    if let Err(err) = authenticate(
        &mut target_handle,
        host,
        cfg.port,
        username,
        &cfg.auth,
        &cfg.password,
        &cfg.key_pem,
        &cfg.passphrase,
        "目标主机",
        &cancel,
    )
    .await
    {
        let _ = target_handle
            .disconnect(russh::Disconnect::ByApplication, "", "en")
            .await;
        if let Some(ref jh) = jump_handle {
            let _ = jh
                .disconnect(russh::Disconnect::ByApplication, "", "en")
                .await;
        }
        return Err(err);
    }

    (emit)(json!({
        "type": "connection-progress",
        "message": "正在初始化 SFTP 子系统…",
    }));

    let sftp_channel = timeout(Duration::from_secs(15), target_handle.channel_open_session())
        .await
        .map_err(|_| "打开 SFTP 会话超时".to_string())?
        .map_err(|e| format!("打开 SFTP 会话失败：{e}"))?;
    timeout(Duration::from_secs(15), sftp_channel.request_subsystem(true, "sftp"))
        .await
        .map_err(|_| "请求 SFTP 子系统超时".to_string())?
        .map_err(|e| format!("请求 SFTP 子系统失败：{e}"))?;
    let sftp = timeout(Duration::from_secs(15), SftpSession::new(sftp_channel.into_stream()))
        .await
        .map_err(|_| "初始化 SFTP 超时".to_string())?
        .map_err(|e| format!("初始化 SFTP 失败：{e}"))?;

    let display_name = if cfg.name.trim().is_empty() {
        format!("{username}@{host}")
    } else {
        cfg.name.trim().to_string()
    };

    Ok(SshMobileSession {
        name: display_name,
        host: host.to_string(),
        port: cfg.port,
        client: Arc::new(target_handle),
        jump: jump_handle,
        sftp: Arc::new(sftp),
        connected_flag,
        jump_connected_flag: jump_flag,
    })
}

enum ShellCmd {
    Data(Vec<u8>),
    Resize(u32, u32),
    Close,
}

pub struct SshShellSession {
    tx: mpsc::UnboundedSender<ShellCmd>,
    abort_handle: tokio::task::AbortHandle,
}

impl SshShellSession {
    pub async fn open(
        client: Arc<Handle<MobileSshHandler>>,
        cols: u32,
        rows: u32,
        emit: EmitFn,
    ) -> Result<Self, String> {
        let cols = cols.clamp(20, 400);
        let rows = rows.clamp(5, 200);
        let mut channel = timeout(Duration::from_secs(20), client.channel_open_session())
            .await
            .map_err(|_| "打开 SSH 终端会话超时".to_string())?
            .map_err(|e| format!("打开 SSH 终端会话失败：{e}"))?;
        timeout(
            Duration::from_secs(15),
            channel.request_pty(true, "xterm-256color", cols, rows, 0, 0, &[]),
        )
        .await
        .map_err(|_| "申请 PTY 终端超时".to_string())?
        .map_err(|e| format!("申请 PTY 终端失败：{e}"))?;
        timeout(Duration::from_secs(15), channel.request_shell(true))
            .await
            .map_err(|_| "启动交互式 Shell 超时".to_string())?
            .map_err(|e| format!("启动交互式 Shell 失败：{e}"))?;

        let (tx, mut rx) = mpsc::unbounded_channel::<ShellCmd>();
        let emit_loop = Arc::clone(&emit);
        let handle = tokio::spawn(async move {
            let mut pending_utf8: Vec<u8> = Vec::new();
            loop {
                tokio::select! {
                    cmd = rx.recv() => {
                        match cmd {
                            Some(ShellCmd::Data(bytes)) => {
                                if channel.data(&bytes[..]).await.is_err() {
                                    break;
                                }
                            }
                            Some(ShellCmd::Resize(c, r)) => {
                                let _ = channel.window_change(c, r, 0, 0).await;
                            }
                            Some(ShellCmd::Close) | None => {
                                let _ = channel.eof().await;
                                let _ = channel.close().await;
                                break;
                            }
                        }
                    }
                    msg = channel.wait() => {
                        match msg {
                            Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                                pending_utf8.extend_from_slice(&data);
                                let decoded = take_valid_utf8(&mut pending_utf8);
                                if !decoded.is_empty() {
                                    (emit_loop)(json!({ "type": "term-data", "message": decoded }));
                                }
                            }
                            Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => {
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }
            (emit_loop)(json!({ "type": "term-status", "online": false, "message": "SSH 终端已断开" }));
        });

        Ok(Self {
            tx,
            abort_handle: handle.abort_handle(),
        })
    }

    pub fn write(&self, text: &str) -> Result<(), String> {
        if text.len() > 65536 {
            return Err("输入内容过长".to_string());
        }
        self.tx
            .send(ShellCmd::Data(text.as_bytes().to_vec()))
            .map_err(|_| "SSH 终端已断开".to_string())
    }

    pub fn resize(&self, cols: u32, rows: u32) {
        let _ = self
            .tx
            .send(ShellCmd::Resize(cols.clamp(20, 400), rows.clamp(5, 200)));
    }

    pub fn close(&self) {
        let _ = self.tx.send(ShellCmd::Close);
        self.abort_handle.abort();
    }
}
