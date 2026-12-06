use crate::telnet::{take_valid_utf8, TelnetEmitFn};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use futures_util::{SinkExt, StreamExt};
use rsa::{pkcs8::DecodePublicKey, Pkcs1v15Encrypt, RsaPublicKey};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, oneshot};
use tokio::time::{sleep_until, timeout, Instant};
use tokio_tungstenite::{connect_async, tungstenite::Message};
use url::Url;

const WEB_PUBLIC_KEY_PEM: &str = "-----BEGIN PUBLIC KEY-----
MIGfMA0GCSqGSIb3DQEBAQUAA4GNADCBiQKBgQDVYssUsJygcfeDVNpiEzRToyK+
Vif2Re/xvYDuJqOyS0GGewWYNNgQDpDHNTs5C+jU4Aqz7spWILEE/pe8Wic1Gb6I
DphcYY7Jk+GV3eQb+fthBHZnnVh26v2i9SV6nG7Hkeplv9kzbGEzbNa2v5A/PuxZ
r2tMWEt1exuYHhmW+wIDAQAB
-----END PUBLIC KEY-----
";

#[derive(Debug, Clone)]
pub struct WebLoginSession {
    pub address: String,
    pub username: String,
    pub token: String,
    pub tenant_id: Option<Value>,
}

pub fn normalize_web_address(value: &str) -> Result<String, String> {
    let mut address = value.trim().to_string();
    if address.is_empty() {
        return Err("请填写 Web 服务地址，例如 http://192.168.20.7:9002".to_string());
    }
    if !address.contains("://") {
        address = format!("http://{address}");
    }
    let mut url = Url::parse(&address)
        .map_err(|_| "Web 服务地址格式无效，请使用 http://主机:端口".to_string())?;
    let scheme = url.scheme();
    if (scheme != "http" && scheme != "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Web 服务地址须为 HTTP(S) 地址，不能包含账号信息".to_string());
    }
    url.set_fragment(None);
    url.set_query(None);
    Ok(url.as_str().trim_end_matches('/').to_string())
}

pub fn normalize_web_input(text: &str) -> String {
    if text == "\x03" {
        return text.to_string();
    }
    let mut command = text.trim_end_matches(['\r', '\n']).trim().to_string();
    if !command.is_empty() {
        let first = command
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if !matches!(first.as_str(), "send" | "help" | "history" | "quit") {
            command = format!("send {command}");
        }
    }
    format!("{command}\r\n")
}

fn md5_hex(input: &str) -> String {
    format!("{:x}", md5::compute(input.as_bytes()))
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn http_client() -> Result<reqwest::Client, String> {
    use std::sync::OnceLock;
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .pool_max_idle_per_host(16)
                .danger_accept_invalid_certs(true)
                .build()
                .map_err(|e| format!("创建 HTTP 客户端失败: {e}"))
        })
        .clone()
}

pub async fn web_login(
    address: &str,
    username: &str,
    password: &str,
) -> Result<WebLoginSession, String> {
    let base = normalize_web_address(address)?;
    let user = username.trim();
    let pass = password.trim();
    if user.is_empty() || pass.is_empty() {
        return Err("请输入 Web 用户名和密码".to_string());
    }
    let normalized_password =
        if pass.len() == 32 && pass.bytes().all(|b| b.is_ascii_hexdigit()) {
            pass.to_ascii_lowercase()
        } else {
            md5_hex(pass)
        };
    let mut url =
        Url::parse(&format!("{base}/auth/login")).map_err(|_| "服务地址无效".to_string())?;
    url.query_pairs_mut()
        .append_pair("username", user)
        .append_pair("password", &normalized_password);
    let t = unix_secs();
    let signature = md5_hex(&t.to_string());

    let client = http_client()?;
    let resp = client
        .post(url)
        .header("Content-Type", "application/json")
        .header("appCode", "teee")
        .header("Signature", signature)
        .json(&json!({ "t": t }))
        .send()
        .await
        .map_err(|_| "Web 登录请求失败，请检查服务地址与网络".to_string())?;

    if !resp.status().is_success() {
        return Err(format!("Web 登录 HTTP {}", resp.status().as_u16()));
    }
    let data: Value = resp
        .json()
        .await
        .map_err(|_| "Web 登录响应格式无效".to_string())?;
    let code = data.get("code").and_then(|v| v.as_i64()).unwrap_or(-1);
    let token = data
        .get("token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if code != 0 || token.is_empty() {
        let raw_msg = data
            .get("msg")
            .or_else(|| data.get("message"))
            .and_then(|v| v.as_str())
            .unwrap_or("服务器未返回登录令牌")
            .replace(['\r', '\n'], " ");
        let msg: String = raw_msg.chars().take(200).collect();
        let masked = msg
            .replace(password, "[已隐藏]")
            .replace(&normalized_password, "[已隐藏]");
        return Err(format!("Web 登录失败（code={code}）：{masked}"));
    }
    let tenant_id = data
        .get("data")
        .and_then(|d| d.get("tenantId"))
        .filter(|v| !v.is_null())
        .cloned();
    Ok(WebLoginSession {
        address: base,
        username: user.to_string(),
        token,
        tenant_id,
    })
}

pub async fn get_telnet_token(address: &str, login: &WebLoginSession) -> Result<String, String> {
    let base = normalize_web_address(address)?;
    let t = unix_secs().to_string();
    let mut url = Url::parse(&format!("{base}/common/ws/genTelnetWsAuthToken"))
        .map_err(|_| "服务地址无效".to_string())?;
    url.query_pairs_mut().append_pair("t", &t);
    let signature = md5_hex(&format!("/ws/genTelnetWsAuthToken?t={t}"));

    let client = http_client()?;
    let mut req = client
        .get(url)
        .header("Authorization", format!("Bearer {}", login.token))
        .header("appCode", "teee")
        .header("Signature", signature);
    if let Some(ref tid) = login.tenant_id {
        let tid_str = match tid {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        req = req.header("tenant_id", tid_str);
    }
    let resp = req
        .send()
        .await
        .map_err(|_| "获取 TELNET 专用令牌失败，请检查网络".to_string())?;
    if !resp.status().is_success() {
        return Err(format!("获取 TELNET 专用令牌 HTTP {}", resp.status().as_u16()));
    }
    let result: Value = resp
        .json()
        .await
        .map_err(|_| "获取 TELNET 专用令牌失败，请重新登录".to_string())?;
    if result.get("code").and_then(|v| v.as_i64()) != Some(0) {
        return Err("获取 TELNET 专用令牌失败，请重新登录".to_string());
    }
    let token = result
        .get("data")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "获取 TELNET 专用令牌失败，请重新登录".to_string())?;
    Ok(token)
}

async fn web_get_json(
    client: &reqwest::Client,
    base: &str,
    login: &WebLoginSession,
    path: &str,
    params: &[(&str, String)],
    label: &str,
) -> Result<Value, String> {
    let mut url =
        Url::parse(&format!("{base}{path}")).map_err(|_| format!("{label}地址无效"))?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("t", &unix_secs().to_string());
        for (k, v) in params {
            pairs.append_pair(k, v);
        }
    }
    let stripped_path = path
        .strip_prefix("/common")
        .or_else(|| path.strip_prefix("/jdf"))
        .unwrap_or(path);
    let query_part = url.query().map(|q| format!("?{q}")).unwrap_or_default();
    let signature = md5_hex(&format!("{stripped_path}{query_part}"));

    let mut req = client
        .get(url)
        .header("Authorization", format!("Bearer {}", login.token))
        .header("appCode", "teee")
        .header("Signature", signature);
    if let Some(ref tid) = login.tenant_id {
        let tid_str = match tid {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        req = req.header("tenant_id", tid_str);
    }
    let resp = req
        .send()
        .await
        .map_err(|_| format!("{label}请求失败"))?;
    if !resp.status().is_success() {
        return Err(format!("{label} HTTP {}", resp.status().as_u16()));
    }
    let result: Value = resp.json().await.map_err(|_| format!("{label}响应格式无效"))?;
    if result.get("code").and_then(|v| v.as_i64()) != Some(0) {
        return Err(format!("{label}失败，请重新登录"));
    }
    Ok(result.get("data").cloned().unwrap_or(Value::Null))
}

async fn fetch_terminal_devices(
    client: &reqwest::Client,
    base: &str,
    login: &WebLoginSession,
    filter_key: &str,
    filter_val: &str,
) -> Result<Vec<Value>, String> {
    let mut records = Vec::new();
    let mut page = 1u64;
    loop {
        let data = web_get_json(
            client,
            base,
            login,
            "/jdf/terminal-device/page",
            &[
                ("pageNum", page.to_string()),
                ("pageSize", "10".to_string()),
                (filter_key, filter_val.to_string()),
                ("matter", "false".to_string()),
            ],
            "设备搜索",
        )
        .await?;
        let page_records = data
            .get("records")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "设备列表格式无效".to_string())?;
        let count = page_records.len();
        records.extend(page_records.iter().cloned());
        let pages = data
            .get("pages")
            .and_then(|v| v.as_u64())
            .filter(|&p| p > 0)
            .unwrap_or_else(|| {
                let total = data.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
                total.div_ceil(10)
            });
        if count == 0 || (pages > 0 && page >= pages) || (pages == 0 && count < 10) {
            break;
        }
        page += 1;
    }
    Ok(records)
}

fn val_to_trimmed_string(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

pub async fn search_devices(
    address: &str,
    login: &WebLoginSession,
    keyword: &str,
) -> Result<Vec<Value>, String> {
    let query = keyword.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let base = normalize_web_address(address)?;
    let client = http_client()?;

    let encoded_query: String = url::form_urlencoded::byte_serialize(query.as_bytes()).collect();

    let by_device = async {
        let data = web_get_json(
            &client,
            &base,
            login,
            &format!("/common/device/match/{encoded_query}"),
            &[],
            "设备搜索",
        )
        .await?;
        let arr = data
            .as_array()
            .ok_or_else(|| "设备列表格式无效".to_string())?;
        let mut seen = HashSet::new();
        let mut numbers = Vec::new();
        for item in arr {
            let num = val_to_trimmed_string(item.get("value"));
            if !num.is_empty() && seen.insert(num.clone()) {
                numbers.push(num);
                if numbers.len() >= 50 {
                    break;
                }
            }
        }
        let loco_cache: Arc<tokio::sync::Mutex<HashMap<String, String>>> =
            Arc::new(tokio::sync::Mutex::new(HashMap::new()));
        let results: Vec<(usize, (String, String, bool))> = futures_util::stream::iter(
            numbers.into_iter().enumerate(),
        )
        .map(|(idx, num)| {
            let client = client.clone();
            let base = base.clone();
            let login = login.clone();
            let loco_cache = Arc::clone(&loco_cache);
            async move {
                let mut name = String::new();
                let mut online = false;
                if let Ok(records) =
                    fetch_terminal_devices(&client, &base, &login, "deviceNumber", &num).await
                {
                    if let Some(record) = records
                        .iter()
                        .find(|r| val_to_trimmed_string(r.get("deviceNumber")) == num)
                    {
                        online = record
                            .get("state")
                            .and_then(|v| {
                                v.as_i64()
                                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                            })
                            == Some(1);
                        name = val_to_trimmed_string(record.get("locoNumber"));
                        if name.is_empty() {
                            let bind_id = val_to_trimmed_string(record.get("bindId"));
                            if !bind_id.is_empty() && bind_id.parse::<i64>().unwrap_or(0) > 0 {
                                let cached = loco_cache.lock().await.get(&bind_id).cloned();
                                if let Some(c) = cached {
                                    name = c;
                                } else if let Ok(d) = web_get_json(
                                    &client,
                                    &base,
                                    &login,
                                    &format!("/jdf/locomotive/{bind_id}"),
                                    &[],
                                    "车号详情查询",
                                )
                                .await
                                {
                                    let ln = val_to_trimmed_string(d.get("locoNumber"));
                                    loco_cache.lock().await.insert(bind_id, ln.clone());
                                    name = ln;
                                }
                            }
                        }
                    }
                }
                (idx, (num, name, online))
            }
        })
        .buffer_unordered(12)
        .collect()
        .await;
        let mut results = results;
        results.sort_by_key(|(idx, _)| *idx);
        let matches: Vec<(String, String, bool)> =
            results.into_iter().map(|(_, item)| item).collect();
        Ok::<Vec<(String, String, bool)>, String>(matches)
    };

    let by_loco = async {
        let data = web_get_json(
            &client,
            &base,
            login,
            "/jdf/locomotive/allPage4queryForFaultReport",
            &[("locoNumber", query.to_string())],
            "车号搜索",
        )
        .await?;
        let locos = data
            .as_array()
            .or_else(|| data.get("records").and_then(|v| v.as_array()))
            .ok_or_else(|| "车号列表格式无效".to_string())?;
        let mut bindings: Vec<(String, String)> = Vec::new();
        let mut seen_bind = HashSet::new();
        for item in locos {
            let bind_id = val_to_trimmed_string(item.get("id").or_else(|| item.get("bindId")));
            if bind_id.is_empty() {
                return Err("车号列表缺少绑定 ID".to_string());
            }
            let name = val_to_trimmed_string(item.get("locoNumber"));
            if seen_bind.insert(bind_id.clone()) {
                bindings.push((bind_id, name));
            }
        }
        let fetched: Vec<Result<(usize, Vec<(String, String, bool)>), String>> =
            futures_util::stream::iter(bindings.into_iter().take(50).enumerate())
                .map(|(idx, (bind_id, loco_name))| {
                    let client = client.clone();
                    let base = base.clone();
                    let login = login.clone();
                    async move {
                        let records =
                            fetch_terminal_devices(&client, &base, &login, "bindId", &bind_id)
                                .await?;
                        let mut list = Vec::new();
                        for r in records {
                            let dev_num = val_to_trimmed_string(r.get("deviceNumber"));
                            if dev_num.is_empty() {
                                continue;
                            }
                            let online = r
                                .get("state")
                                .and_then(|v| {
                                    v.as_i64()
                                        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
                                })
                                == Some(1);
                            let name = if !loco_name.is_empty() {
                                loco_name.clone()
                            } else {
                                val_to_trimmed_string(r.get("locoNumber"))
                            };
                            list.push((dev_num, name, online));
                        }
                        Ok((idx, list))
                    }
                })
                .buffer_unordered(12)
                .collect()
                .await;
        let mut ordered = Vec::new();
        for item in fetched {
            ordered.push(item?);
        }
        ordered.sort_by_key(|(idx, _)| *idx);
        let matches: Vec<(String, String, bool)> = ordered
            .into_iter()
            .flat_map(|(_, list)| list)
            .collect();
        Ok::<Vec<(String, String, bool)>, String>(matches)
    };

    let (r1, r2) = tokio::join!(by_device, by_loco);
    let mut merged: Vec<(String, String, bool)> = Vec::new();
    let mut index_map: HashMap<String, usize> = HashMap::new();
    let mut first_err: Option<String> = None;

    for res in [r1, r2] {
        match res {
            Ok(items) => {
                for (num, name, online) in items {
                    if let Some(&idx) = index_map.get(&num) {
                        if !name.is_empty() {
                            merged[idx].1 = name;
                        }
                        merged[idx].2 = online;
                    } else {
                        index_map.insert(num.clone(), merged.len());
                        merged.push((num, name, online));
                    }
                }
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
    }

    if merged.is_empty() {
        if let Some(err) = first_err {
            return Err(err);
        }
    }

    Ok(merged
        .into_iter()
        .take(50)
        .map(|(number, name, online)| {
            json!({
                "number": number,
                "name": name,
                "online": online,
            })
        })
        .collect())
}

// --- Socket.IO v4 WebSocket client for Web Telnet ---

const PERIODIC_SEND_INTERVAL: Duration = Duration::from_secs(40);
const PERIODIC_COMMAND: &str = "net-link 7";

enum WebTelnetOutgoing {
    Input(String),
    SetPeriodicSend(bool, oneshot::Sender<()>),
}

struct ReadyTransport {
    connection_id: String,
    tx: mpsc::UnboundedSender<WebTelnetOutgoing>,
}

impl ReadyTransport {
    fn set_periodic_send(&self, enabled: bool) -> Result<oneshot::Receiver<()>, String> {
        let (ack, applied) = oneshot::channel();
        self.tx
            .send(WebTelnetOutgoing::SetPeriodicSend(enabled, ack))
            .map_err(|_| "Web Telnet 未连接".to_string())?;
        Ok(applied)
    }
}

struct ActiveWebTelnet {
    public_key: RsaPublicKey,
    id: u64,
    transport: Option<ReadyTransport>,
    periodic_available: bool,
    abort_handle: tokio::task::AbortHandle,
}

fn user_input_frame(public_key: &RsaPublicKey, text: &str) -> Result<String, String> {
    let normalized = normalize_web_input(text);
    let raw = normalized.as_bytes();
    if raw.len() > 117 {
        return Err("Web Telnet 单次输入最多 117 字节".to_string());
    }
    let encrypted = public_key
        .encrypt(&mut rand::thread_rng(), Pkcs1v15Encrypt, raw)
        .map_err(|e| format!("Web Telnet 加密失败: {e}"))?;
    Ok(format!(
        "42/telnet,{}",
        json!(["userInput", B64.encode(encrypted)])
    ))
}

pub struct WebTelnetClient {
    active: Arc<Mutex<Option<ActiveWebTelnet>>>,
    seq: AtomicU64,
    emit: TelnetEmitFn,
}

impl WebTelnetClient {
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
        let guard = self.active.lock().unwrap();
        let Some(ref conn) = *guard else {
            return Err("Web Telnet 未连接".to_string());
        };
        let transport = conn.transport.as_ref().ok_or("Web Telnet 未连接")?;
        let frame = user_input_frame(&conn.public_key, text)?;
        transport
            .tx
            .send(WebTelnetOutgoing::Input(frame))
            .map_err(|_| "Web Telnet 未连接".to_string())
    }

    pub async fn set_periodic_send(
        &self,
        enabled: bool,
        connection_id: &str,
    ) -> Result<(), String> {
        let applied = {
            let active = self.active.lock().unwrap();
            let transport = active
                .as_ref()
                .filter(|conn| !enabled || conn.periodic_available)
                .and_then(|conn| conn.transport.as_ref())
                .filter(|transport| transport.connection_id == connection_id)
                .ok_or("Web Telnet 连接已变更")?;
            transport.set_periodic_send(enabled)?
        };
        applied.await.map_err(|_| "Web Telnet 未连接".to_string())
    }

    pub fn set_periodic_send_available(&self, available: bool) {
        let mut active = self.active.lock().unwrap();
        if let Some(conn) = active.as_mut() {
            conn.periodic_available = available;
            if !available {
                if let Some(transport) = conn.transport.as_ref() {
                    let _ = transport.set_periodic_send(false);
                }
            }
        }
    }

    pub async fn connect(&self, address: &str, device: &str, token: &str) -> Result<(), String> {
        let base = normalize_web_address(address)?;
        let device = device.trim().to_string();
        let token = token.trim().to_string();
        if device.is_empty() || token.is_empty() {
            return Err("设备编号和 TELNET token 不能为空".to_string());
        }
        let public_key = RsaPublicKey::from_public_key_pem(WEB_PUBLIC_KEY_PEM)
            .map_err(|e| format!("Web Telnet 公钥解析失败: {e}"))?;
        self.close();

        let ws_base = if let Some(rest) = base.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = base.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            return Err("请输入有效的 HTTP(S) 服务地址".to_string());
        };
        let mut ws_url = Url::parse(&format!("{ws_base}/socket.io/"))
            .map_err(|_| "WebSocket 地址无效".to_string())?;
        ws_url
            .query_pairs_mut()
            .append_pair("EIO", "4")
            .append_pair("transport", "websocket")
            .append_pair("token", &token)
            .append_pair("devSno", &device);
        let ws_url_str = ws_url.to_string();

        let id = self.seq.fetch_add(1, Ordering::Relaxed);
        let task_key = public_key.clone();
        let active_ref = Arc::clone(&self.active);
        let emit_ref = Arc::clone(&self.emit);

        let (init_tx, init_rx) = oneshot::channel::<Result<(), String>>();
        let mut init_tx_opt = Some(init_tx);

        let run = async move {
            let mut attempts: u32 = 0;
            let mut pending_utf8: Vec<u8> = Vec::new();
            loop {
                let is_current = || {
                    active_ref
                        .lock()
                        .unwrap()
                        .as_ref()
                        .map(|a| a.id == id)
                        .unwrap_or(false)
                };

                let conn_result =
                    timeout(Duration::from_secs(10), connect_async(&ws_url_str)).await;
                let ws_stream = match conn_result {
                    Ok(Ok((stream, _))) => stream,
                    Ok(Err(err)) => {
                        if !is_current() {
                            break;
                        }
                        emit_ref(json!({
                            "type": "telnet-connection-log",
                            "message": format!("Socket.IO connect_error: {err}"),
                        }));
                        let delay_secs = (2u64 * (1u64 << attempts.min(4))).min(30);
                        attempts += 1;
                        emit_ref(json!({
                            "type": "telnet-status",
                            "message": format!("连接中断 · {delay_secs} 秒后自动重试（第 {attempts} 次）"),
                        }));
                        tokio::time::sleep(Duration::from_secs(delay_secs)).await;
                        continue;
                    }
                    Err(_) => {
                        if !is_current() {
                            break;
                        }
                        emit_ref(json!({
                            "type": "telnet-connection-log",
                            "message": "Socket.IO connect_error: timeout",
                        }));
                        let delay_secs = (2u64 * (1u64 << attempts.min(4))).min(30);
                        attempts += 1;
                        emit_ref(json!({
                            "type": "telnet-status",
                            "message": format!("连接中断 · {delay_secs} 秒后自动重试（第 {attempts} 次）"),
                        }));
                        tokio::time::sleep(Duration::from_secs(delay_secs)).await;
                        continue;
                    }
                };

                let (mut sink, mut stream) = ws_stream.split();
                let (tx, mut rx) = mpsc::unbounded_channel();
                let mut namespace_ready = false;
                let mut next_send = None;

                loop {
                    tokio::select! {
                        outgoing = rx.recv() => {
                            match outgoing {
                                Some(WebTelnetOutgoing::Input(frame)) => {
                                    if sink.send(Message::Text(frame.into())).await.is_err() {
                                        break;
                                    }
                                }
                                Some(WebTelnetOutgoing::SetPeriodicSend(enabled, ack)) => {
                                    if enabled {
                                        next_send.get_or_insert_with(|| Instant::now() + PERIODIC_SEND_INTERVAL);
                                    } else {
                                        next_send = None;
                                    }
                                    let _ = ack.send(());
                                }
                                None => return,
                            }
                        }
                        _ = async {
                            match next_send {
                                Some(deadline) => sleep_until(deadline).await,
                                None => std::future::pending().await,
                            }
                        } => {
                            let frame = match user_input_frame(&task_key, PERIODIC_COMMAND) {
                                Ok(frame) => frame,
                                Err(err) => {
                                    emit_ref(json!({ "type": "telnet-connection-log", "message": err }));
                                    break;
                                }
                            };
                            if sink.send(Message::Text(frame.into())).await.is_err() {
                                break;
                            }
                            next_send = Some(Instant::now() + PERIODIC_SEND_INTERVAL);
                            emit_ref(json!({ "type": "web-telnet-periodic-sent", "message": PERIODIC_COMMAND }));
                        }
                        incoming = stream.next() => {
                            let Some(msg_res) = incoming else {
                                break;
                            };
                            match msg_res {
                                Ok(Message::Text(text)) => {
                                    let s: &str = text.as_ref();
                                    if s.starts_with('0') {
                                        // Engine.IO open -> connect Socket.IO namespace /telnet
                                        if sink.send(Message::Text("40/telnet,".into())).await.is_err() {
                                            break;
                                        }
                                    } else if s == "2" {
                                        // Engine.IO ping -> pong
                                        if sink.send(Message::Text("3".into())).await.is_err() {
                                            break;
                                        }
                                    } else if s.starts_with("40/telnet") && !namespace_ready {
                                        let connection_id = uuid::Uuid::new_v4().to_string();
                                        {
                                            let mut active = active_ref.lock().unwrap();
                                            let Some(conn) = active.as_mut().filter(|conn| conn.id == id) else {
                                                return;
                                            };
                                            conn.transport = Some(ReadyTransport {
                                                connection_id: connection_id.clone(),
                                                tx: tx.clone(),
                                            });
                                        }
                                        namespace_ready = true;
                                        attempts = 0;
                                        emit_ref(json!({
                                            "type": "telnet-status",
                                            "message": "已连接",
                                            "connectionId": connection_id,
                                        }));
                                        if let Some(ch) = init_tx_opt.take() {
                                            let _ = ch.send(Ok(()));
                                        }
                                    } else if let Some(rest) = s.strip_prefix("42/telnet,") {
                                        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(rest) {
                                            if arr.first().and_then(|v| v.as_str()) == Some("echo") {
                                                if let Some(b64) = arr.get(1).and_then(|v| v.as_str()) {
                                                    if let Ok(bytes) = B64.decode(b64) {
                                                        pending_utf8.extend_from_slice(&bytes);
                                                        let decoded = take_valid_utf8(&mut pending_utf8);
                                                        if !decoded.is_empty() {
                                                            emit_ref(json!({
                                                                "type": "telnet-data",
                                                                "message": decoded,
                                                            }));
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    } else if s.starts_with("44/telnet") || s.starts_with("41/telnet") {
                                        emit_ref(json!({
                                            "type": "telnet-connection-log",
                                            "message": format!("Socket.IO disconnect: {s}"),
                                        }));
                                        break;
                                    }
                                }
                                Ok(Message::Ping(payload)) => {
                                    let _ = sink.send(Message::Pong(payload)).await;
                                }
                                Ok(Message::Close(_)) => break,
                                Err(err) => {
                                    emit_ref(json!({
                                        "type": "telnet-connection-log",
                                        "message": format!("Socket.IO error: {err}"),
                                    }));
                                    break;
                                }
                                _ => {}
                            }
                        }
                    }
                }

                drop(rx);
                {
                    let mut active = active_ref.lock().unwrap();
                    let Some(conn) = active.as_mut().filter(|conn| conn.id == id) else {
                        return;
                    };
                    conn.transport = None;
                }
                if namespace_ready {
                    emit_ref(json!({
                        "type": "telnet-connection-log",
                        "message": "Socket.IO disconnect: transport close",
                    }));
                }
                let delay_secs = (2u64 * (1u64 << attempts.min(4))).min(30);
                attempts += 1;
                emit_ref(json!({
                    "type": "telnet-status",
                    "message": format!("连接中断 · {delay_secs} 秒后自动重试（第 {attempts} 次）"),
                }));
                tokio::time::sleep(Duration::from_secs(delay_secs)).await;
            }
        };

        {
            let mut active = self.active.lock().unwrap();
            let handle = tokio::spawn(run);
            if let Some(previous) = active.replace(ActiveWebTelnet {
                public_key,
                id,
                transport: None,
                periodic_available: true,
                abort_handle: handle.abort_handle(),
            }) {
                previous.abort_handle.abort();
            }
        }

        init_rx
            .await
            .map_err(|_| "Web Telnet 连接已取消".to_string())?
    }
}
