use crate::settings::AppConfig;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use regex::Regex;
use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::{self, HashAlg, PrivateKeyWithHashAlg, PublicKey};
use russh::ChannelMsg;
use russh_sftp::client::SftpSession;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tauri::AppHandle;
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tokio::sync::oneshot;
use tokio::time::timeout;

pub type ProgressFn = Arc<dyn Fn(String) + Send + Sync>;

pub struct SshHandler {
    pub identity: String,
    pub role: String,
    pub cancel: Arc<AtomicBool>,
    pub app: AppHandle,
    pub config: Arc<Mutex<AppConfig>>,
    pub config_path: PathBuf,
    pub report: ProgressFn,
    pub on_close: Arc<dyn Fn() + Send + Sync>,
    pub connected_flag: Arc<AtomicBool>,
}

impl client::Handler for SshHandler {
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
        let known = {
            let cfg = self.config.lock().unwrap();
            cfg.hosts.get(&self.identity).cloned()
        };
        if known.as_deref() == Some(fp_hex.as_str()) {
            return Ok(!self.cancel.load(Ordering::Relaxed));
        }

        let changed = known.is_some();
        let display = |hex_str: &str| -> String {
            let bytes = hex::decode(hex_str).unwrap_or_default();
            format!("SHA256:{}", B64.encode(bytes).trim_end_matches('='))
        };

        if changed {
            (self.report)(format!(
                "{}指纹冲突 · {} · 等待确认清除旧指纹",
                self.role, self.identity
            ));
        }

        let title = if changed {
            format!("{}指纹冲突", self.role)
        } else {
            format!("首次连接：确认{}指纹", self.role)
        };
        let detail = if let Some(ref old_fp) = known {
            format!(
                "{}\n\n已保存的旧指纹：\n{}\n\n服务器的新指纹：\n{}\n\n服务器重装或隧道目标切换可能导致指纹变化，也可能是连接到了其他服务器。请核对新指纹；确认后自动清除该连接的旧记录、保存新指纹并继续连接。",
                self.identity,
                display(old_fp),
                display(&fp_hex)
            )
        } else {
            format!(
                "{}\n\n服务器指纹：\n{}\n\n请与服务器管理员提供的指纹核对。",
                self.identity,
                display(&fp_hex)
            )
        };

        let confirm_label = if changed {
            "清除旧指纹并连接"
        } else {
            "信任并连接"
        };

        let (tx, rx) = oneshot::channel::<bool>();
        self.app
            .dialog()
            .message(detail)
            .title(title)
            .kind(if changed {
                MessageDialogKind::Warning
            } else {
                MessageDialogKind::Info
            })
            .buttons(MessageDialogButtons::OkCancelCustom(
                confirm_label.to_string(),
                "取消".to_string(),
            ))
            .show(move |accepted| {
                let _ = tx.send(accepted);
            });

        let accepted = rx.await.unwrap_or(false);
        if !accepted || self.cancel.load(Ordering::Relaxed) {
            return Ok(false);
        }

        let save_res = {
            let mut cfg = self.config.lock().unwrap();
            cfg.hosts.insert(self.identity.clone(), fp_hex.clone());
            cfg.save(&self.config_path)
        };
        if save_res.is_err() {
            let mut cfg = self.config.lock().unwrap();
            if cfg.hosts.get(&self.identity).map(String::as_str) == Some(fp_hex.as_str()) {
                if let Some(old) = known {
                    cfg.hosts.insert(self.identity.clone(), old);
                } else {
                    cfg.hosts.remove(&self.identity);
                }
            }
            return Ok(false);
        }
        if changed && !self.cancel.load(Ordering::Relaxed) {
            (self.report)(format!(
                "{}旧指纹已清除 · 正在连接 {}",
                self.role, self.identity
            ));
        }
        Ok(!self.cancel.load(Ordering::Relaxed))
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

pub struct SshSessionHandle {
    pub telnet_files: bool,
    pub client: Arc<Handle<SshHandler>>,
    pub jump: Option<Arc<Handle<SshHandler>>>,
    pub sftp: Arc<SftpSession>,
    pub identity: String,
    pub target_host: String,
    pub target_port: u16,
    pub jump_host: Option<String>,
    pub jump_port: Option<u16>,
    pub connected_flag: Arc<AtomicBool>,
    pub jump_connected_flag: Option<Arc<AtomicBool>>,
}

impl SshSessionHandle {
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

    pub async fn release_jump_port(&self, report: ProgressFn) -> Result<Value, String> {
        let host_lower = self.target_host.trim().to_ascii_lowercase();
        let loopback = matches!(
            host_lower.as_str(),
            "localhost" | "127.0.0.1" | "::1" | "[::1]"
        );
        let tunneled = self.jump.is_some() && loopback;
        if tunneled && Some(self.target_port) == self.jump_port {
            return Err("目标端口与跳板机 SSH 登录端口相同，无法释放".to_string());
        }
        (report)("正在停止设备上的持久或手动反向 SSH 隧道…".to_string());
        let worker_res = stop_reverse_ssh_worker(
            &self.client,
            if tunneled { Some(self.target_port) } else { None },
            if tunneled { self.jump_host.as_deref() } else { None },
            if tunneled { self.jump_port } else { None },
            tunneled,
            Arc::clone(&report),
        )
        .await;

        let mut result_released = false;
        let mut result_message = "SSH 连接已断开".to_string();
        let mut release_err: Option<String> = None;

        if tunneled {
            (report)(format!("正在释放跳板机 localhost:{} 监听端口…", self.target_port));
            if let Some(ref jump) = self.jump {
                match release_jump_port_exec(jump, self.target_port).await {
                    Ok((rel, msg)) => {
                        result_released = rel;
                        result_message = msg;
                    }
                    Err(e) => {
                        release_err = Some(e);
                    }
                }
            }
        }

        let worker_err = worker_res.as_ref().err().cloned();
        if worker_err.is_some() || release_err.is_some() {
            let mut parts = Vec::new();
            if let Some(we) = worker_err {
                parts.push(format!("设备反向 SSH 清理失败：{we}"));
            }
            if let Some(re) = release_err {
                parts.push(format!("跳板机端口释放失败：{re}"));
            }
            return Err(parts.join("；"));
        }

        if let Ok(status) = worker_res {
            if status.stopped {
                let prefix = if status.verification_pending {
                    "已停止持久隧道的重连进程，隧道关闭后无法核验其余进程；"
                } else {
                    "已停止匹配的持久或手动反向 SSH 隧道；"
                };
                result_message = format!("{prefix}{result_message}");
            } else if status.stop_requested {
                result_message = format!(
                    "已提交反向 SSH 停止请求，隧道关闭后无法核验设备进程；{result_message}"
                );
            }
        }

        Ok(json!({
            "released": result_released,
            "message": result_message,
        }))
    }
}

fn ssh_client_config() -> Arc<client::Config> {
    let mut cfg = client::Config::default();
    cfg.keepalive_interval = Some(Duration::from_secs(15));
    cfg.keepalive_max = 3;
    cfg.inactivity_timeout = None;
    Arc::new(cfg)
}

async fn authenticate_handle(
    handle: &mut Handle<SshHandler>,
    value: &Value,
    role: &str,
    port: u16,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("连接已取消".to_string());
    }
    let host = value.get("host").and_then(|v| v.as_str()).unwrap_or("");
    let username = value.get("username").and_then(|v| v.as_str()).unwrap_or("");
    let auth = value
        .get("auth")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("password");

    let mut interactive_hint = String::new();
    let ok = match auth {
        "key" => {
            let key_path = value.get("keyPath").and_then(|v| v.as_str()).unwrap_or("");
            if key_path.is_empty() {
                return Err(format!("{role}未选择私钥文件"));
            }
            let passphrase = value
                .get("passphrase")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let key = keys::load_secret_key(key_path, passphrase)
                .map_err(|e| format!("{role}私钥加载失败：{e}"))?;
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
            return Err(format!(
                "{role}当前纯 Rust 版本请改用私钥文件或密码认证（暂未启用外部 SSH Agent 代理）"
            ));
        }
        "password" => {
            let password = value
                .get("password")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if password.is_empty() {
                return Err(format!(
                    "{role}未填写密码，请输入本次密码或保存密码后重新选择配置"
                ));
            }
            let res = handle
                .authenticate_password(username, password)
                .await
                .map_err(|e| format!("{role}密码认证请求失败：{e}"))?;
            if matches!(res, AuthResult::Success) {
                true
            } else {
                // Fallback to keyboard-interactive (single non-echo password prompt only)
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
                                    interactive_hint = "服务器要求额外交互认证或验证码，当前不能自动回答；请核对终端使用的认证方式".to_string();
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
        _ => return Err(format!("{role}认证方式无效")),
    };

    if !ok {
        let method = match auth {
            "key" => "私钥",
            "agent" => "SSH Agent",
            _ => "密码",
        };
        let hint = if interactive_hint.is_empty() {
            "请检查账号、密码/私钥，以及服务器允许的认证方式"
        } else {
            &interactive_hint
        };
        return Err(format!(
            "{role}认证失败（{username}@{host}:{port}，{method}）。{hint}"
        ));
    }
    Ok(())
}

pub async fn connect_session(
    profile: &Value,
    app: AppHandle,
    config: Arc<Mutex<AppConfig>>,
    config_path: PathBuf,
    cancel: Arc<AtomicBool>,
    report: ProgressFn,
    on_close: Arc<dyn Fn() + Send + Sync>,
) -> Result<SshSessionHandle, String> {
    let host = profile
        .get("host")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let username = profile
        .get("username")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let port_val = profile
        .get("port")
        .and_then(|v| v.as_u64())
        .unwrap_or(22);
    if host.is_empty() || username.is_empty() {
        return Err("目标机器主机和用户名不能为空".to_string());
    }
    if !(1..=65535).contains(&port_val) {
        return Err("目标机器端口无效".to_string());
    }
    let port = port_val as u16;
    let target_address = format!("{host}:{port}");

    let jump_enabled = profile
        .get("jump")
        .and_then(|j| j.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mut jump_handle_opt: Option<Arc<Handle<SshHandler>>> = None;
    let mut jump_flag_opt: Option<Arc<AtomicBool>> = None;
    let mut jump_host_opt: Option<String> = None;
    let mut jump_port_opt: Option<u16> = None;

    let identity = if jump_enabled {
        let j = profile.get("jump").unwrap();
        let jh = j.get("host").and_then(|v| v.as_str()).unwrap_or("").trim();
        let ju = j.get("username").and_then(|v| v.as_str()).unwrap_or("").trim();
        let jp = j.get("port").and_then(|v| v.as_u64()).unwrap_or(22);
        if jh.is_empty() || ju.is_empty() {
            return Err("跳板机主机和用户名不能为空".to_string());
        }
        if !(1..=65535).contains(&jp) {
            return Err("跳板机端口无效".to_string());
        }
        jump_host_opt = Some(jh.to_string());
        jump_port_opt = Some(jp as u16);
        format!("via {ju}@{jh}:{jp} → {target_address}")
    } else {
        target_address.clone()
    };

    let target_handle = if jump_enabled {
        let j = profile.get("jump").unwrap();
        let jh = jump_host_opt.clone().unwrap();
        let jp = jump_port_opt.unwrap();
        let jump_id = format!("{jh}:{jp}");
        (report)(format!("正在连接跳板机 · {jump_id}"));
        let j_flag = Arc::new(AtomicBool::new(false));
        let j_handler = SshHandler {
            identity: jump_id.clone(),
            role: "跳板机".to_string(),
            cancel: Arc::clone(&cancel),
            app: app.clone(),
            config: Arc::clone(&config),
            config_path: config_path.clone(),
            report: Arc::clone(&report),
            on_close: Arc::new(|| {}),
            connected_flag: Arc::clone(&j_flag),
        };
        let mut j_handle = timeout(
            Duration::from_secs(20),
            client::connect(ssh_client_config(), (jh.as_str(), jp), j_handler),
        )
        .await
        .map_err(|_| "跳板机连接超时，请检查地址和端口".to_string())?
        .map_err(|e| format!("跳板机连接失败：{e}"))?;

        authenticate_handle(&mut j_handle, j, "跳板机", jp, &cancel).await?;
        if cancel.load(Ordering::Relaxed) {
            let _ = j_handle
                .disconnect(russh::Disconnect::ByApplication, "", "en")
                .await;
            return Err("连接已取消".to_string());
        }
        j_flag.store(true, Ordering::SeqCst);

        (report)(format!("正在转发至目标 · {target_address}"));
        let forward_channel = timeout(
            Duration::from_secs(20),
            j_handle.channel_open_direct_tcpip(&host, port as u32, "127.0.0.1", 0),
        )
        .await
        .map_err(|_| "跳板机转发超时，请检查地址、隧道端口和 SSH 权限".to_string())?
        .map_err(|e| {
            format!("跳板机转发失败：{e}。请检查目标地址、反向隧道端口和 SSH 转发权限")
        })?;

        let t_flag = Arc::new(AtomicBool::new(false));
        let t_handler = SshHandler {
            identity: identity.clone(),
            role: "目标机器".to_string(),
            cancel: Arc::clone(&cancel),
            app: app.clone(),
            config: Arc::clone(&config),
            config_path: config_path.clone(),
            report: Arc::clone(&report),
            on_close: Arc::clone(&on_close),
            connected_flag: Arc::clone(&t_flag),
        };
        (report)(format!("正在连接目标机器 · {identity}"));
        let mut t_handle = timeout(
            Duration::from_secs(20),
            client::connect_stream(ssh_client_config(), forward_channel.into_stream(), t_handler),
        )
        .await
        .map_err(|_| "目标机器连接超时".to_string())?
        .map_err(|e| format!("目标机器连接失败：{e}"))?;

        authenticate_handle(&mut t_handle, profile, "目标机器", port, &cancel).await?;
        t_flag.store(true, Ordering::SeqCst);
        jump_handle_opt = Some(Arc::new(j_handle));
        jump_flag_opt = Some(j_flag);
        (t_handle, t_flag)
    } else {
        (report)(format!("正在连接目标机器 · {identity}"));
        let t_flag = Arc::new(AtomicBool::new(false));
        let t_handler = SshHandler {
            identity: identity.clone(),
            role: "目标机器".to_string(),
            cancel: Arc::clone(&cancel),
            app: app.clone(),
            config: Arc::clone(&config),
            config_path: config_path.clone(),
            report: Arc::clone(&report),
            on_close: Arc::clone(&on_close),
            connected_flag: Arc::clone(&t_flag),
        };
        let mut t_handle = timeout(
            Duration::from_secs(20),
            client::connect(ssh_client_config(), (host.as_str(), port), t_handler),
        )
        .await
        .map_err(|_| "目标机器连接超时，请检查地址和端口".to_string())?
        .map_err(|e| format!("目标机器连接失败：{e}"))?;

        authenticate_handle(&mut t_handle, profile, "目标机器", port, &cancel).await?;
        t_flag.store(true, Ordering::SeqCst);
        (t_handle, t_flag)
    };

    let (client_handle, connected_flag) = target_handle;
    if cancel.load(Ordering::Relaxed) {
        connected_flag.store(false, Ordering::SeqCst);
        let _ = client_handle
            .disconnect(russh::Disconnect::ByApplication, "", "en")
            .await;
        if let Some(ref j) = jump_handle_opt {
            let _ = j.disconnect(russh::Disconnect::ByApplication, "", "en").await;
        }
        return Err("连接已取消".to_string());
    }

    let sftp_channel = timeout(Duration::from_secs(20), client_handle.channel_open_session())
        .await
        .map_err(|_| "目标机器 SFTP 超时，请检查地址、隧道端口和 SSH 权限".to_string())?
        .map_err(|e| format!("目标机器 SFTP 不可用：{e}"))?;
    timeout(
        Duration::from_secs(20),
        sftp_channel.request_subsystem(true, "sftp"),
    )
    .await
    .map_err(|_| "目标机器 SFTP 子系统请求超时".to_string())?
    .map_err(|e| format!("目标机器 SFTP 不可用：{e}"))?;
    let sftp = timeout(
        Duration::from_secs(20),
        SftpSession::new(sftp_channel.into_stream()),
    )
    .await
    .map_err(|_| "目标机器 SFTP 初始化超时".to_string())?
    .map_err(|e| format!("目标机器 SFTP 不可用：{e}"))?;

    Ok(SshSessionHandle {
        telnet_files: false,
        client: Arc::new(client_handle),
        jump: jump_handle_opt,
        sftp: Arc::new(sftp),
        identity,
        target_host: host,
        target_port: port,
        jump_host: jump_host_opt,
        jump_port: jump_port_opt,
        connected_flag,
        jump_connected_flag: jump_flag_opt,
    })
}

pub async fn exec_command(
    handle: &Handle<SshHandler>,
    command: &str,
    cancel: Option<&AtomicBool>,
) -> Result<(u32, String, String), String> {
    let mut channel = handle
        .channel_open_session()
        .await
        .map_err(|e| format!("无法打开 SSH 命令通道：{e}"))?;
    channel
        .exec(true, command)
        .await
        .map_err(|e| format!("无法执行远程命令：{e}"))?;

    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut exit_code: u32 = 0;

    loop {
        if let Some(flag) = cancel {
            if flag.load(Ordering::Relaxed) {
                let _ = channel.close().await;
                return Err("操作已取消".to_string());
            }
        }
        match timeout(Duration::from_millis(200), channel.wait()).await {
            Ok(Some(msg)) => match msg {
                ChannelMsg::Data { data } => {
                    if stdout.len() < 65536 {
                        stdout.extend_from_slice(data.as_ref());
                    }
                }
                ChannelMsg::ExtendedData { data, ext } => {
                    if ext == 1 && stderr.len() < 16384 {
                        stderr.extend_from_slice(data.as_ref());
                    }
                }
                ChannelMsg::ExitStatus { exit_status } => {
                    exit_code = exit_status;
                }
                ChannelMsg::Close => break,
                _ => {}
            },
            Ok(None) => break,
            Err(_) => continue,
        }
    }

    Ok((
        exit_code,
        String::from_utf8_lossy(&stdout).into_owned(),
        String::from_utf8_lossy(&stderr).into_owned(),
    ))
}

// --- Jump port release (exact port of jump-port.cjs) ---

fn build_jump_port_release_command(port: u16) -> String {
    let script = r#"
port=PORT_TO_RELEASE
fail() { printf '%s\n' "$*" >&2; exit 1; }
for tool in awk readlink tr od sleep ls; do
  command -v "$tool" >/dev/null 2>&1 || fail "释放跳板机端口需要 Linux 工具：$tool"
done
[ -r /proc/net/tcp ] || fail '无法读取 /proc/net/tcp，不能安全确认跳板机端口归属'
[ ! -e /proc/net/tcp6 ] || [ -r /proc/net/tcp6 ] || fail '无法读取 IPv6 监听信息，不能安全确认端口归属'
byte_order=$(printf '\001\000' | od -An -tu2 | tr -d '[:space:]')
case "$byte_order" in
  1) loop4=0100007F; loop6=00000000000000000000000001000000 ;;
  256) loop4=7F000001; loop6=00000000000000000000000000000001 ;;
  *) fail '无法判断跳板机字节序，不能安全检查监听地址' ;;
esac
port_hex=$(printf '%04X' "$port")
listeners() {
  awk 'FNR > 1 && $4 == "0A" { split($2, a, ":"); print $10 ":" a[2] ":" a[1] }' /proc/net/tcp /proc/net/tcp6 2>/dev/null
}
target_inodes() {
  listeners | awk -F: -v p="$port_hex" -v a="$loop4" -v b="$loop6" '$2 == p && ($3 == a || $3 == b) { print $1 }'
}
non_loopback=$(listeners | awk -F: -v p="$port_hex" -v a="$loop4" -v b="$loop6" '$2 == p && $3 != a && $3 != b { print $1 }')
[ -z "$non_loopback" ] || fail "端口 $port 存在非 localhost 监听，拒绝结束该服务"
inodes=$(target_inodes | tr '\n' ' ')
[ -n "$inodes" ] || { printf 'JUMP_PORT_ABSENT\n'; exit 0; }
protected=' '
ancestor=$$
while [ "$ancestor" -gt 1 ] 2>/dev/null; do
  case "$protected" in *" $ancestor "*) break ;; esac
  protected="$protected$ancestor "
  ancestor=$(awk '/^PPid:/ { print $2 }' "/proc/$ancestor/status" 2>/dev/null)
done
socket_links() {
  for socket_fd in "$1"/*; do
    readlink "$socket_fd" 2>/dev/null || :
  done
}
owners=' '
found=' '
for directory in /proc/[0-9]*/fd; do
  [ -d "$directory" ] || continue
  pid=${directory#/proc/}; pid=${pid%/fd}
  sockets=$(LC_ALL=C ls -l "$directory" 2>/dev/null | awk '$(NF-1) == "->" && $NF ~ /^socket:\[[0-9]+\]$/ { print $NF }')
  for socket in $sockets; do
    case "$socket" in 'socket:['*']') inode=${socket#socket:[}; inode=${inode%]} ;; *) continue ;; esac
    case " $inodes " in *" $inode "*)
      case "$owners" in *" $pid "*) ;; *) owners="$owners$pid " ;; esac
      found="$found$inode "
    ;; esac
  done
done
for inode in $inodes; do
  case "$found" in *" $inode "*) ;; *) fail "无法确认端口 $port 的进程归属；请使用有权限的跳板机账号手动释放" ;; esac
done
identity() { awk '{ sub(/^.*\) /, ""); print $20 }' "/proc/$1/stat" 2>/dev/null; }
check_owner() {
  pid=$1
  [ "$pid" -gt 1 ] || fail '拒绝结束系统进程'
  case "$protected" in *" $pid "*) fail "端口 $port 属于当前跳板机连接，拒绝结束当前 SSH 会话" ;; esac
  executable=$(readlink "/proc/$pid/exe" 2>/dev/null) || fail "无权验证进程 $pid；未释放端口 $port"
  case "${executable##*/}" in sshd|sshd-session) ;; *) fail "端口 $port 属于非 SSH 服务（进程 $pid），未执行终止" ;; esac
  title=$(tr '\000' ' ' < "/proc/$pid/cmdline" 2>/dev/null) || fail "无法读取 SSH 进程 $pid 的会话信息"
  case "$title" in 'sshd: '*|'sshd-session: '*) ;; *) fail "无法确认进程 $pid 是独立 SSH 会话，拒绝结束 SSH 主服务" ;; esac
  set -- $title
  [ "$#" -eq 2 ] || fail "无法确认进程 $pid 是独立 SSH 会话，拒绝结束 SSH 主服务"
  case "$2" in -*|*'['*|*']'*) fail "进程 $pid 不是可释放的 SSH 会话" ;; *@*) ;; */*) fail "拒绝结束 SSH 主服务 $pid" ;; esac
  all_listeners=$(listeners)
  owns_target=no
  sockets=$(socket_links "/proc/$pid/fd")
  for socket in $sockets; do
    case "$socket" in 'socket:['*']') inode=${socket#socket:[}; inode=${inode%]} ;; *) continue ;; esac
    records=$(printf '%s\n' "$all_listeners" | awk -F: -v i="$inode" '$1 == i')
    [ -n "$records" ] || continue
    for record in $records; do
      case "$record" in "$inode:$port_hex:$loop4"|"$inode:$port_hex:$loop6") owns_target=yes ;; *) fail "SSH 会话 $pid 还监听其他地址或端口，拒绝中断该会话；请手动释放端口 $port" ;; esac
    done
  done
  [ "$owns_target" = yes ] || fail "端口 $port 的进程归属已变化，请重试"
}
identities=''
for pid in $owners; do
  check_owner "$pid"
  started=$(identity "$pid")
  [ -n "$started" ] || fail "无法验证 SSH 进程 $pid 的启动时间"
  identities="$identities $pid:$started"
done
for entry in $identities; do
  pid=${entry%:*}; started=${entry#*:}
  [ "$(identity "$pid")" = "$started" ] || fail 'SSH 进程已变化，已停止释放操作，请重试'
  check_owner "$pid"
done
for entry in $identities; do
  pid=${entry%:*}; started=${entry#*:}
  [ "$(identity "$pid")" = "$started" ] || fail 'SSH 进程已变化，已停止释放操作，请重试'
  kill -TERM "$pid" 2>/dev/null || fail "无权结束 SSH 会话 $pid，端口 $port 未释放"
done
attempt=0
while [ "$attempt" -lt 10 ]; do
  [ -n "$(target_inodes)" ] || { printf 'JUMP_PORT_RELEASED\n'; exit 0; }
  sleep 0.2
  attempt=$((attempt + 1))
done
fail "已请求结束反向 SSH 会话，但端口 $port 仍在监听；未强制终止，请在跳板机检查"
"#;
    let body = script
        .replace("PORT_TO_RELEASE", &port.to_string())
        .replace('\'', "'\\''");
    format!("sh -c '{body}'")
}

async fn release_jump_port_exec(
    jump: &Handle<SshHandler>,
    target_port: u16,
) -> Result<(bool, String), String> {
    let command = build_jump_port_release_command(target_port);
    let (code, stdout, stderr) = timeout(
        Duration::from_secs(8),
        exec_command(jump, &command, None),
    )
    .await
    .map_err(|_| "释放跳板机反向隧道端口超时（8 秒）；请在跳板机检查端口状态".to_string())??;

    if code != 0 {
        let err = stderr.trim();
        return Err(if err.is_empty() {
            format!("跳板机端口释放失败（退出码 {code}）")
        } else {
            err.to_string()
        });
    }
    if stdout.lines().any(|l| l.trim() == "JUMP_PORT_RELEASED") {
        return Ok((
            true,
            format!("已释放跳板机 localhost:{target_port}，设备再次连接前需重建反向 SSH 隧道"),
        ));
    }
    if stdout.lines().any(|l| l.trim() == "JUMP_PORT_ABSENT") {
        return Ok((
            false,
            format!("跳板机 localhost:{target_port} 已无监听，端口无需释放"),
        ));
    }
    Err("跳板机未返回有效端口检查结果，无法确认反向隧道已释放".to_string())
}

// --- Reverse SSH worker cleanup (exact port of reverse-ssh-worker.cjs + reverse-ssh-parse.cjs + reverse-cleanup-exec.cjs) ---

struct ReverseCleanupOutcome {
    stopped: bool,
    stop_requested: bool,
    verification_pending: bool,
}

const REVERSE_SSH_PARSER_SCRIPT: &str = r#"
ssh_forward() (
  ssh_forward_awk() {
  LC_ALL=C awk -v byte_input="$1" '
    BEGIN { if (!byte_input) RS = "\0" }
    byte_input {
      for (byte_index = 1; byte_index <= NF; byte_index++) {
        if ($byte_index + 0 == 0) { args[++argc] = argument; argument = "" }
        else argument = argument sprintf("%c", $byte_index)
      }
      next
    }
    { args[++argc] = $0 }
    function port_ok(value) {
      return value ~ /^[0-9]+$/ && value + 0 >= 1 && value + 0 <= 65535
    }
    function forward_ok(value, fields, count, offset) {
      gsub(/\[::1\]/, "localhost", value)
      count = split(value, fields, ":")
      offset = 0
      if (count == 4) {
        if (fields[1] != "localhost" && fields[1] != "127.0.0.1") return 0
        offset = 1
      } else if (count != 3) return 0
      if (!port_ok(fields[1 + offset]) || !port_ok(fields[3 + offset])) return 0
      if (fields[2 + offset] != "localhost" && fields[2 + offset] != "127.0.0.1") return 0
      if (fields[3 + offset] + 0 != 22) return 0
      forward_port = fields[1 + offset] + 0
      return 1
    }
    function option_ok(value, key, setting) {
      sub(/^[ \t]+/, "", value)
      key = value
      sub(/[= \t].*$/, "", key)
      setting = substr(value, length(key) + 1)
      sub(/^[ \t]*=?[ \t]*/, "", setting)
      key = tolower(key)
      if (setting == "") return 0
      if (key == "port") {
        if (!port_ok(setting)) return 0
        if (!port_set) { ssh_port = setting + 0; port_set = 1 }
        return 1
      }
      if (key == "sessiontype") {
        if (tolower(setting) != "none") return 0
        no_session = 1
        return 1
      }
      if (key == "requesttty") return tolower(setting) == "no"
      if (key == "user") {
        if (setting !~ /^[A-Za-z0-9_.-]+$/) return 0
        if (login == "") login = setting
        return 1
      }
      return key ~ /^(batchmode|connecttimeout|connectionattempts|stricthostkeychecking|userknownhostsfile|globalknownhostsfile|loglevel|exitonforwardfailure|serveraliveinterval|serveralivecountmax|tcpkeepalive|compression|compressionlevel|identityfile|identitiesonly|identityagent|passwordauthentication|pubkeyauthentication|preferredauthentications|kbdinteractiveauthentication|challengeresponseauthentication|numberofpasswordprompts|hostkeyalgorithms|pubkeyacceptedalgorithms|ciphers|macs|kexalgorithms|addkeystoagent|fingerprinthash|checkhostip|visualhostkey|hashknownhosts|updatehostkeys|verifyhostkeydns|ipqos|rekeylimit|user|forkafterauthentication)$/
    }
    function parse(    i, arg, flags, j, flag, value, destination, pieces, n) {
      if (argc < 2 || args[1] !~ /(^|\/)ssh$/) return 0
      ssh_port = 22
      for (i = 2; i <= argc; i++) {
        arg = args[i]
        if (arg == "" || arg == "--" || arg == "-") return 0
        if (substr(arg, 1, 1) != "-") {
          if (destination != "") return 0
          destination = arg
          n = split(destination, pieces, "@")
          if (n > 2 || (n == 2 && pieces[1] !~ /^[A-Za-z0-9_.-]+$/)) return 0
          if (n == 2 && login == "") login = pieces[1]
          destination = pieces[n]
          if (destination == "") return 0
          continue
        }
        flags = substr(arg, 2)
        for (j = 1; j <= length(flags); j++) {
          flag = substr(flags, j, 1)
          if (flag == "N") { no_session = 1; continue }
          if (index("1246ACfgKknqTvXxYy", flag)) continue
          if (index("RpoiblcEmB", flag)) {
            value = substr(flags, j + 1)
            if (value == "") {
              i++
              if (i > argc) return 0
              value = args[i]
            }
            if (value == "") return 0
            if (flag == "R") {
              if (++forwards != 1 || !forward_ok(value)) return 0
            } else if (flag == "p") {
              if (!port_ok(value)) return 0
              if (!port_set) { ssh_port = value + 0; port_set = 1 }
            } else if (flag == "l") {
              if (value !~ /^[A-Za-z0-9_.-]+$/) return 0
              if (login == "") login = value
            } else if (flag == "o" && !option_ok(value)) return 0
            break
          }
          return 0
        }
      }
      if (!no_session || forwards != 1 || destination == "") return 0
      if (destination == "" || destination ~ /^-/ || destination !~ /^[][A-Za-z0-9_.:-]+$/) return 0
      printf "%d %s %d %s\n", forward_port, destination, ssh_port, (login == "" ? "-" : login)
      return 1
    }
    END { if (!parse()) exit 1 }
  '
  }
  if LC_ALL=C awk 'BEGIN { exit(length("\0") == 1 ? 0 : 1) }' < /dev/null; then
    ssh_forward_awk 0 < "$1"
  else
    LC_ALL=C od -An -v -t u1 < "$1" | ssh_forward_awk 1
  fi
)
"#;

fn build_stop_worker_command(
    port: Option<u16>,
    host: Option<&str>,
    ssh_port: Option<u16>,
    tunneled: bool,
) -> Result<String, String> {
    if let Some(h) = host {
        if !h
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'[' | b']' | b'_' | b'-'))
        {
            return Err("跳板机地址无效".to_string());
        }
    }
    let template = r#"
expected_port=EXPECTED_PORT
expected_host=EXPECTED_HOST
expected_ssh_port=EXPECTED_SSH_PORT
use_session=USE_SESSION
fail() { printf '%s\n' "$*" >&2; exit 1; }
PARSER_SCRIPT_HERE
printf 'REVERSE_CLEANUP_DISCOVERING\n'
for tool in awk tr readlink sleep od; do
  command -v "$tool" >/dev/null 2>&1 || fail "停止 reverse-ssh-worker 需要 Linux 工具：$tool"
done
[ -d /proc/1 ] || fail '无法检查设备进程，未停止 reverse-ssh-worker'
identity() { awk '{ sub(/^.*\) /, ""); print $20 }' "/proc/$1/stat" 2>/dev/null; }
alive() {
  [ "$(identity "$1")" = "$2" ] || return 1
  state=$(awk '/^State:/ { print $2 }' "/proc/$1/status" 2>/dev/null)
  [ -n "$state" ] && [ "$state" != Z ] && [ "$state" != X ]
}
matches_candidate() {
  [ -z "$expected_port" ] || [ "$candidate_port" = "$expected_port" ] || return 1
  [ "$ignore_destination" = yes ] && return 0
  if [ -n "$expected_user" ] && [ "$candidate_user" != "$expected_user" ]; then
    [ "$candidate_kind" = worker ] && [ "$candidate_user" = - ] || return 1
  fi
  [ -z "$expected_host" ] || [ "$candidate_host" = "$expected_host" ] || return 1
  [ -z "$expected_ssh_port" ] || [ "$candidate_ssh_port" = "$expected_ssh_port" ] || return 1
}
worker() {
  checked_worker_pid=$1
  executable=$(readlink "/proc/$1/exe" 2>/dev/null) || return 1
  case "$executable" in */sh|*/ash|*/dash|*/bash|*/busybox|*/reverse-ssh-worker) ;; *) return 1 ;; esac
  arguments=$(tr '\000' ' ' 2>/dev/null < "/proc/$1/cmdline") || return 1
  set -f
  set -- $arguments
  set +f
  case "$1" in
    /usr/local/sbin/reverse-ssh-worker) shift ;;
    */sh|sh|*/ash|ash|*/dash|dash|*/bash|bash) [ "$2" = /usr/local/sbin/reverse-ssh-worker ] || return 1; shift 2 ;;
    *) return 1 ;;
  esac
  [ "$#" -eq 3 ] || return 1
  case "$1:$3" in *[!0-9:]*|:*|*:) return 1 ;; esac
  worker_forward_port=$1; worker_destination=$2; worker_destination_port=$3
  worker_accounts=$(
    for account_child in $(child_pids "$checked_worker_pid"); do
      account_parent=$(awk '/^PPid:/ { print $2 }' "/proc/$account_child/status" 2>/dev/null)
      [ "$account_parent" = "$checked_worker_pid" ] || continue
      account_executable=$(readlink "/proc/$account_child/exe" 2>/dev/null)
      case "$account_executable" in */ssh) ;; *) continue ;; esac
      account_forward=$(ssh_forward "/proc/$account_child/cmdline" 2>/dev/null) || continue
      set -f
      set -- $account_forward
      set +f
      [ "$#" -eq 4 ] && [ "$4" != - ] && printf '%s\n' "$4"
    done | awk '!seen[$0]++'
  )
  set -f
  set -- $worker_accounts
  set +f
  if [ "$#" -eq 0 ]; then candidate_user=-
  elif [ "$#" -eq 1 ]; then candidate_user=$1
  else candidate_user='!multiple'; fi
  candidate_kind=worker
  candidate_port=$worker_forward_port; candidate_host=$worker_destination; candidate_ssh_port=$worker_destination_port
  matches_candidate
}
forward() {
  forward_executable=$(readlink "/proc/$1/exe" 2>/dev/null) || return 1
  case "$forward_executable" in */ssh) ;; *) return 1 ;; esac
  forward_value=$(ssh_forward "/proc/$1/cmdline" 2>/dev/null) || return 1
  forward_links=$(socket_links "/proc/$1/fd")
  forward_listeners=$(local_listener_inodes) || return 1
  for forward_link in $forward_links; do
    case "$forward_link" in 'socket:['*']') forward_inode=${forward_link#socket:[}; forward_inode=${forward_inode%]} ;; *) continue ;; esac
    case " $forward_listeners " in *" $forward_inode "*) return 1 ;; esac
  done
  set -f
  set -- $forward_value
  set +f
  [ "$#" -eq 4 ] || return 1
  candidate_kind=forward
  candidate_port=$1; candidate_host=$2; candidate_ssh_port=$3; candidate_user=$4
  matches_candidate
}
find_targets() {
  for target_directory in /proc/[0-9]*; do
    target_pid=${target_directory#/proc/}
    target_executable=$(readlink "$target_directory/exe" 2>/dev/null) || continue
    case "$target_executable" in
      */ssh) forward "$target_pid" || continue; target_kind=forward ;;
      */sh|*/ash|*/dash|*/bash|*/busybox|*/reverse-ssh-worker) worker "$target_pid" || continue; target_kind=worker ;;
      *) continue ;;
    esac
    target_started=$(identity "$target_pid")
    [ -n "$target_started" ] && printf '%s %s %s %s %s %s %s\n' "$target_kind" "$target_pid" "$candidate_port" "$candidate_host" "$candidate_ssh_port" "$candidate_user" "$target_started"
  done
}
session_title() {
  set -f
  set -- $1
  set +f
  [ "$1" = 'sshd:' ] || return 1
  if [ "$#" -eq 2 ]; then
    case "$2" in -*|/*) return 1 ;; *@*) return 0 ;; esac
  elif [ "$#" -eq 3 ] && [ "$3" = '[priv]' ]; then
    case "$2" in -*|*/*) return 1 ;; *) return 0 ;; esac
  fi
  return 1
}
socket_links() {
  for socket_fd in "$1"/*; do
    readlink "$socket_fd" 2>/dev/null || :
  done
}
local_listener_inodes() {
  [ -r /proc/net/tcp ] && [ -r /proc/net/unix ] || return 1
  [ ! -e /proc/net/tcp6 ] || [ -r /proc/net/tcp6 ] || return 1
  {
    awk 'FNR > 1 && $4 == "0A" && $10 != 0 { print $10 }' /proc/net/tcp /proc/net/tcp6 2>/dev/null
    awk 'FNR > 1 && $4 == "00010000" && $7 != 0 { print $7 }' /proc/net/unix 2>/dev/null
  } | tr '\n' ' '
}
session_peers() {
  peer_ancestor=$$
  session_count=0
  while [ "$peer_ancestor" -gt 1 ] 2>/dev/null; do
    peer_executable=$(readlink "/proc/$peer_ancestor/exe" 2>/dev/null)
    case "$peer_executable" in
      */sshd|*/sshd-session)
        case "$peer_executable" in
          */sshd)
            peer_title=$(tr '\000' ' ' 2>/dev/null < "/proc/$peer_ancestor/cmdline")
            session_title "$peer_title" || break
          ;;
        esac
        peer_started=$(identity "$peer_ancestor")
        peer_links=$(socket_links "/proc/$peer_ancestor/fd")
        [ -n "$peer_started" ] && [ "$(identity "$peer_ancestor")" = "$peer_started" ] || return 1
        for peer_link in $peer_links; do
          case "$peer_link" in 'socket:['*']') peer_inode=${peer_link#socket:[}; peer_inode=${peer_inode%]} ;; *) continue ;; esac
          printf '%s\n' "$socket_records" | awk -v i="$peer_inode" '$2 == i && i != 0 { print $1 " " $4 " " $3 }'
        done
        session_count=$((session_count + 1))
        [ "$session_count" -lt 2 ] || break
      ;;
    esac
    peer_ancestor=$(awk '/^PPid:/ { print $2 }' "/proc/$peer_ancestor/status" 2>/dev/null)
  done
}
child_pids() {
  if [ -r "/proc/$1/task/$1/children" ]; then
    direct_children=''
    IFS= read -r direct_children < "/proc/$1/task/$1/children" || :
    printf '%s\n' "$direct_children"
  else
    awk -v wanted="$1" 'BEGIN {
      for (i=1; i<ARGC; i++) {
        file=ARGV[i]
        while ((getline line < file) > 0) {
          if (line ~ /^PPid:/) {
            split(line, fields)
            if (fields[2] == wanted) {
              pid=file; sub(/^\/proc\//, "", pid); sub(/\/status$/, "", pid); print pid
            }
            break
          }
        }
        close(file)
      }
      exit
    }' /proc/[0-9]*/status 2>/dev/null
  fi
}
pid_carries_session() {
  carrier_child=$1
  carrier_directory=/proc/$carrier_child
  carrier_executable=$(readlink "$carrier_directory/exe" 2>/dev/null)
  case "$carrier_executable" in */ssh) ;; *) return 1 ;; esac
  carrier_started=$(identity "$carrier_child")
  carrier_links=$(socket_links "$carrier_directory/fd")
  [ -n "$carrier_started" ] && [ "$(identity "$carrier_child")" = "$carrier_started" ] || return 1
  for carrier_link in $carrier_links; do
    case "$carrier_link" in 'socket:['*']') carrier_inode=${carrier_link#socket:[}; carrier_inode=${carrier_inode%]} ;; *) continue ;; esac
    carrier_records=$(printf '%s\n' "$socket_records" | awk -v i="$carrier_inode" '$2 == i && i != 0 { print $1 " " $3 " " $4 }')
    [ -n "$carrier_records" ] || continue
    if printf '%s\n' "$carrier_records" | awk -v peers="$ssh_peers" 'BEGIN { count=split(peers, p, "\n"); for(i=1;i<=count;i++) known[p[i]]=1 } $0 in known { found=1 } END { exit !found }'; then return 0; fi
  done
  return 1
}
carries_session() {
  for worker_child in $(child_pids "$1"); do
    worker_parent=$(awk '/^PPid:/ { print $2 }' "/proc/$worker_child/status" 2>/dev/null)
    [ "$worker_parent" = "$1" ] || continue
    pid_carries_session "$worker_child" && return 0
  done
  return 1
}
if [ "$use_session" = yes ] && [ -n "$expected_port" ]; then ignore_destination=yes; fi
targets=$(find_targets)
if [ -z "$targets" ]; then
  if [ -n "$expected_port" ] && [ "$use_session" != yes ]; then
    ignore_destination=yes
    alternatives=$(find_targets)
    [ -z "$alternatives" ] || fail '存在相同反向端口但目的地址或 SSH 端口不匹配的隧道，未执行停止'
  fi
  printf 'REVERSE_WORKER_ABSENT\n'; exit 0
fi
if [ "$use_session" = yes ] && [ -n "$expected_port" ]; then
  socket_records=$(awk 'FNR > 1 && $4 == "01" && $10 != 0 { print FILENAME " " $10 " " $2 " " $3 }' /proc/net/tcp /proc/net/tcp6 2>/dev/null)
  ssh_peers=$(session_peers)
  [ -n "$ssh_peers" ] || fail '无法读取当前 SSH 会话的 TCP 归属，未停止反向隧道'
  proofs=$(
    while read -r kind pid p h sp account started; do
      alive "$pid" "$started" || continue
      if [ "$kind" = worker ]; then carries_session "$pid" || continue
      else pid_carries_session "$pid" || continue; fi
      printf '%s %s %s %s\n' "$p" "$h" "$sp" "$account"
    done <<__TARGETS__
$targets
__TARGETS__
  )
  [ -n "$proofs" ] || fail '同端口隧道未承载当前 SSH 会话，未停止任何进程'
else
  proofs=$(printf '%s\n' "$targets" | awk '{ print $3 " " $4 " " $5 " " $6 }')
fi
groups=$(printf '%s\n' "$proofs" | awk '!seen[$1 " " $2 " " $3]++ { print $1 " " $2 " " $3 }')
set -f
set -- $groups
set +f
[ "$#" -eq 3 ] || fail '找到多个反向隧道目的地址或转发端口，无法唯一确认；未停止任何进程'
expected_port=$1; expected_host=$2; expected_ssh_port=$3
accounts=$(printf '%s\n' "$proofs" | awk '$4 != "-" && !seen[$4]++ { print $4 }')
set -f
set -- $accounts
set +f
[ "$#" -le 1 ] || fail '当前隧道涉及多个 SSH 账号，未停止任何进程'
[ "$accounts" != '!multiple' ] || fail '持久 worker 涉及多个 SSH 账号，未停止任何进程'
selected_user=${1:--}
ignore_destination=no
expected_user=$selected_user
selected=$(printf '%s\n' "$targets" | awk -v p="$expected_port" -v h="$expected_host" -v sp="$expected_ssh_port" -v u="$selected_user" '$3 == p && $4 == h && $5 == sp && ($6 == u || ($1 == "worker" && $6 == "-"))')
[ -n "$selected" ] || fail '隧道进程已发生变化，未执行停止'
protected=' '
ancestor=$$
while [ "$ancestor" -gt 1 ] 2>/dev/null; do
  protected="$protected$ancestor "
  ancestor=$(awk '/^PPid:/ { print $2 }' "/proc/$ancestor/status" 2>/dev/null)
done
frozen=''
resume_workers() {
  for frozen_entry in $frozen; do
    frozen_pid=${frozen_entry%:*}; frozen_started=${frozen_entry#*:}
    alive "$frozen_pid" "$frozen_started" && kill -CONT "$frozen_pid" 2>/dev/null
  done
  :
}
trap 'resume_workers' 0
trap 'exit 1' HUP INT TERM
worker_records=''
ssh_records=''
while read -r kind pid p h sp account started; do
  [ "$pid" -gt 1 ] || fail '拒绝停止系统进程'
  case "$protected" in *" $pid "*) fail '隧道进程属于当前执行会话的祖先，未执行终止' ;; esac
  alive "$pid" "$started" || fail '隧道进程身份已发生变化，未执行终止'
  if [ "$kind" = worker ]; then
    worker "$pid" || fail 'worker 参数已发生变化，未执行终止'
    frozen="$frozen $pid:$started"
    kill -STOP "$pid" 2>/dev/null || fail '无权暂停 reverse-ssh-worker'
    worker_records="$worker_records $pid:$started"
    for child in $(child_pids "$pid"); do
      parent=$(awk '/^PPid:/ { print $2 }' "/proc/$child/status" 2>/dev/null)
      [ "$parent" = "$pid" ] || continue
      executable=$(readlink "/proc/$child/exe" 2>/dev/null)
      case "$executable" in */ssh) ;; *) continue ;; esac
      child_started=$(identity "$child")
      [ -n "$child_started" ] && ssh_records="$ssh_records $child:$child_started:child"
    done
  else
    forward "$pid" || fail '手动反向 SSH 的参数已发生变化，未执行终止'
    ssh_records="$ssh_records $pid:$started:forward"
  fi
done <<__SELECTED__
$selected
__SELECTED__
if [ "$use_session" = yes ]; then
  still_proven=no
  while read -r kind pid p h sp account started; do
    alive "$pid" "$started" || continue
    if [ "$kind" = worker ]; then carries_session "$pid" && still_proven=yes
    else pid_carries_session "$pid" && still_proven=yes; fi
  done <<__SELECTED__
$selected
__SELECTED__
  [ "$still_proven" = yes ] || fail '当前 SSH 会话的隧道归属已变化，未执行终止'
fi
printf 'REVERSE_WORKER_STOP_REQUESTED\n'
(
  trap '' HUP INT TERM PIPE
  trap 'resume_workers' 0
  sleep 0.2
  for entry in $worker_records; do
    pid=${entry%:*}; started=${entry#*:}
    alive "$pid" "$started" && worker "$pid" || fail 'worker 身份已变化，停止中止'
    kill -TERM "$pid" 2>/dev/null || fail '无权停止 reverse-ssh-worker'
  done
  resume_workers
  for entry in $worker_records; do
    pid=${entry%:*}; started=${entry#*:}
    attempt=0
    while alive "$pid" "$started" && [ "$attempt" -lt 10 ]; do sleep 0.1; attempt=$((attempt + 1)); done
    alive "$pid" "$started" && fail 'reverse-ssh-worker 未响应停止信号；未强制终止'
  done
  frozen=''
  [ -z "$worker_records" ] || printf 'REVERSE_WORKER_PARENT_STOPPED\n'
  for entry in $ssh_records; do
    kind=${entry##*:}; rest=${entry%:*}; pid=${rest%:*}; started=${rest#*:}
    alive "$pid" "$started" || continue
    executable=$(readlink "/proc/$pid/exe" 2>/dev/null)
    case "$executable" in */ssh) ;; *) fail 'SSH 进程身份已变化，停止中止' ;; esac
    if [ "$kind" = forward ]; then
      forward "$pid" || fail '手动反向 SSH 参数已变化，停止中止'
      [ "$candidate_user" = "$selected_user" ] || fail '手动反向 SSH 账号已变化'
    fi
    kill -TERM "$pid" 2>/dev/null || fail '无权停止反向 SSH 客户端'
  done
  attempt=0
  while [ "$attempt" -lt 10 ]; do
    remaining=no
    for entry in $ssh_records; do
      rest=${entry%:*}; pid=${rest%:*}; started=${rest#*:}
      alive "$pid" "$started" && remaining=yes
    done
    [ "$remaining" = no ] && break
    sleep 0.1; attempt=$((attempt + 1))
  done
  [ "$remaining" = no ] || fail '反向 SSH 客户端未响应停止信号'
  sleep 0.3
  replacements=$(find_targets)
  [ -z "$replacements" ] || fail '反向隧道被设备守护服务重新拉起，请停止设备上的对应服务'
  printf 'REVERSE_WORKER_STOPPED\n'
) &
cleanup_pid=$!
frozen=''
wait "$cleanup_pid"
"#;
    let body = template
        .replace("PARSER_SCRIPT_HERE", REVERSE_SSH_PARSER_SCRIPT)
        .replace("USE_SESSION", if tunneled { "yes" } else { "no" })
        .replace(
            "EXPECTED_PORT",
            &port.map(|p| p.to_string()).unwrap_or_else(|| "''".to_string()),
        )
        .replace("EXPECTED_HOST", host.unwrap_or("''"))
        .replace(
            "EXPECTED_SSH_PORT",
            &ssh_port
                .map(|p| p.to_string())
                .unwrap_or_else(|| "''".to_string()),
        )
        .replace('\'', "'\\''");
    Ok(format!("sh -c '{body}'"))
}

async fn stop_reverse_ssh_worker(
    client: &Handle<SshHandler>,
    port: Option<u16>,
    host: Option<&str>,
    ssh_port: Option<u16>,
    tunneled: bool,
    report: ProgressFn,
) -> Result<ReverseCleanupOutcome, String> {
    let command = build_stop_worker_command(port, host, ssh_port, tunneled)?;
    (report)("正在设备上查找反向 SSH 进程".to_string());

    let mut channel = client
        .channel_open_session()
        .await
        .map_err(|e| format!("无法在设备上停止反向 SSH：{e}"))?;
    channel
        .exec(true, command)
        .await
        .map_err(|e| format!("无法在设备上停止反向 SSH：{e}"))?;

    let mut requested = false;
    let mut parent_stopped = false;
    let mut failed_exit = false;
    let mut errors = String::new();
    let mut partial_line = String::new();
    let mut output_bytes = 0usize;
    let mut deadline = tokio::time::Instant::now() + Duration::from_secs(20);

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            if tunneled && requested && !failed_exit && errors.trim().is_empty() {
                (report)("停止请求已确认，设备尚未返回最终结果，等待后续核验".to_string());
                return Ok(ReverseCleanupOutcome {
                    stopped: parent_stopped,
                    stop_requested: true,
                    verification_pending: true,
                });
            }
            let msg = errors.trim();
            return Err(if !msg.is_empty() {
                msg.to_string()
            } else {
                format!("停止反向 SSH 超时（{} 秒）", if requested { 6 } else { 20 })
            });
        }

        match timeout(remaining, channel.wait()).await {
            Ok(Some(msg)) => match msg {
                ChannelMsg::Data { data } => {
                    let bytes = data.as_ref();
                    output_bytes += bytes.len();
                    if output_bytes > 16384 {
                        return Err("停止反向 SSH 的输出异常（超过 16 KiB）".to_string());
                    }
                    partial_line.push_str(&String::from_utf8_lossy(bytes));
                    while let Some(pos) = partial_line.find('\n') {
                        let mut line = partial_line[..pos].to_string();
                        partial_line.drain(..=pos);
                        if line.ends_with('\r') {
                            line.pop();
                        }
                        if failed_exit {
                            continue;
                        }
                        if matches!(
                            line.as_str(),
                            "REVERSE_WORKER_STOP_REQUESTED"
                                | "REVERSE_SSH_STOP_REQUESTED"
                                | "REVERSE_WORKER_PARENT_STOPPED"
                        ) {
                            if !requested {
                                requested = true;
                                deadline =
                                    tokio::time::Instant::now() + Duration::from_secs(6);
                                (report)("已找到目标进程，正在请求停止反向 SSH".to_string());
                            }
                            if line == "REVERSE_WORKER_PARENT_STOPPED" && !parent_stopped {
                                parent_stopped = true;
                                (report)(
                                    "reverse-ssh-worker 已停止，正在结束反向 SSH 子进程"
                                        .to_string(),
                                );
                            }
                        } else if matches!(
                            line.as_str(),
                            "REVERSE_WORKER_STOPPED" | "REVERSE_SSH_STOPPED"
                        ) {
                            if !errors.trim().is_empty() {
                                return Err(errors.trim().to_string());
                            }
                            (report)("反向 SSH 已停止".to_string());
                            return Ok(ReverseCleanupOutcome {
                                stopped: true,
                                stop_requested: true,
                                verification_pending: false,
                            });
                        } else if matches!(
                            line.as_str(),
                            "REVERSE_WORKER_ABSENT" | "REVERSE_SSH_ABSENT"
                        ) {
                            if !errors.trim().is_empty() {
                                return Err(errors.trim().to_string());
                            }
                            (report)("未发现需要停止的反向 SSH 进程".to_string());
                            return Ok(ReverseCleanupOutcome {
                                stopped: false,
                                stop_requested: false,
                                verification_pending: false,
                            });
                        }
                    }
                }
                ChannelMsg::ExtendedData { data, ext } => {
                    if ext == 1 {
                        let bytes = data.as_ref();
                        output_bytes += bytes.len();
                        if output_bytes > 16384 {
                            return Err("停止反向 SSH 的输出异常（超过 16 KiB）".to_string());
                        }
                        errors.push_str(&String::from_utf8_lossy(bytes));
                    }
                }
                ChannelMsg::ExitStatus { exit_status } => {
                    if exit_status != 0 && !failed_exit {
                        failed_exit = true;
                        deadline = tokio::time::Instant::now() + Duration::from_millis(250);
                    }
                }
                ChannelMsg::Close => {
                    if failed_exit {
                        let err = errors.trim();
                        return Err(if err.is_empty() {
                            "停止反向 SSH 失败".to_string()
                        } else {
                            err.to_string()
                        });
                    }
                    if tunneled && requested && errors.trim().is_empty() {
                        (report)("停止请求已确认，反向连接已关闭，等待后续核验".to_string());
                        return Ok(ReverseCleanupOutcome {
                            stopped: parent_stopped,
                            stop_requested: true,
                            verification_pending: true,
                        });
                    }
                    let err = errors.trim();
                    return Err(if err.is_empty() {
                        "设备未返回有效的反向 SSH 停止结果".to_string()
                    } else {
                        err.to_string()
                    });
                }
                _ => {}
            },
            Ok(None) => {
                if tunneled && requested && !failed_exit && errors.trim().is_empty() {
                    (report)("停止请求已确认，反向连接已关闭，等待后续核验".to_string());
                    return Ok(ReverseCleanupOutcome {
                        stopped: parent_stopped,
                        stop_requested: true,
                        verification_pending: true,
                    });
                }
                let err = errors.trim();
                return Err(if err.is_empty() {
                    "设备连接提前关闭，无法确认反向 SSH 是否停止".to_string()
                } else {
                    err.to_string()
                });
            }
            Err(_) => continue,
        }
    }
}
