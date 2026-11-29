use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::Read;
use std::path::Path;

const MAX_BYTES: u64 = 256 * 1024 * 1024;
const MAX_PACKETS: usize = 1_000_000;
const DETAIL_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureIssue {
    pub code: String,
    pub label: String,
    pub severity: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub related_packet: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturePacketRow {
    pub number: usize,
    pub time: Option<f64>,
    pub relative_time: Option<f64>,
    pub delta_time: Option<f64>,
    pub source: String,
    pub destination: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destination_port: Option<u16>,
    pub protocol: String,
    pub length: u32,
    pub captured_length: u32,
    pub info: String,
    pub issues: Vec<CaptureIssue>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureAnalysisSummary {
    pub total: usize,
    pub errors: usize,
    pub warnings: usize,
    pub counts: HashMap<String, usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureSummary {
    pub format: String,
    pub byte_order: String,
    pub time_resolution: String,
    pub link_types: Vec<String>,
    pub packet_count: usize,
    pub captured_bytes: u64,
    pub wire_bytes: u64,
    pub start_time: Option<f64>,
    pub end_time: Option<f64>,
    pub duration: f64,
    pub protocols: HashMap<String, usize>,
    pub warnings: Vec<String>,
    pub analysis: CaptureAnalysisSummary,
}

#[derive(Debug, Clone)]
struct TcpMeta {
    sequence: u32,
    acknowledgment: u32,
    flags: u8,
    window: u16,
    payload_length: usize,
}

#[derive(Debug, Clone)]
struct StoredPacket {
    offset: usize,
    link_type: u32,
    flow_scope: String,
    row: CapturePacketRow,
    tcp: Option<TcpMeta>,
}

#[derive(Debug, Clone)]
struct CachedQuery {
    key: String,
    indices: Vec<usize>,
}

pub struct CaptureData {
    buffer: Vec<u8>,
    packets: Vec<StoredPacket>,
    pub summary: CaptureSummary,
    cache: Option<CachedQuery>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LayerField {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PacketLayer {
    pub name: String,
    pub fields: Vec<LayerField>,
}

fn issue_def(code: &str) -> Option<(&'static str, &'static str)> {
    match code {
        "truncated" => Some(("捕获截断", "warning")),
        "malformed" => Some(("报文格式异常", "error")),
        "tcp-reset" => Some(("TCP 连接重置", "warning")),
        "tcp-zero-window" => Some(("TCP 零窗口", "warning")),
        "tcp-retransmission" => Some(("疑似 TCP 重传", "warning")),
        "tcp-duplicate-ack" => Some(("疑似 TCP 重复确认", "warning")),
        "tcp-out-of-order" => Some(("疑似 TCP 乱序", "warning")),
        "tcp-sequence-gap" => Some(("疑似 TCP 序号缺口", "warning")),
        "icmp-error" => Some(("ICMP 错误报告", "error")),
        "dns-error" => Some(("DNS 错误响应", "error")),
        _ => None,
    }
}

fn add_issue(row: &mut CapturePacketRow, code: &str, message: String, related: Option<usize>) {
    if row.issues.iter().any(|i| i.code == code) {
        return;
    }
    if let Some((label, severity)) = issue_def(code) {
        row.issues.push(CaptureIssue {
            code: code.to_string(),
            label: label.to_string(),
            severity: severity.to_string(),
            message,
            related_packet: related,
        });
    }
}

fn link_name(lt: u32) -> String {
    match lt {
        0 => "NULL".to_string(),
        1 => "Ethernet".to_string(),
        101 => "Raw IP".to_string(),
        108 => "Loopback".to_string(),
        113 => "Linux cooked".to_string(),
        228 => "IPv4".to_string(),
        229 => "IPv6".to_string(),
        276 => "Linux cooked v2".to_string(),
        _ => format!("LINKTYPE_{lt}"),
    }
}

fn align4(size: usize) -> usize {
    (size + 3) & !3
}

fn fail(msg: &str) -> String {
    format!("抓包文件无效：{msg}")
}

fn read_u16(buf: &[u8], off: usize, little: bool) -> u16 {
    let b = [buf[off], buf[off + 1]];
    if little {
        u16::from_le_bytes(b)
    } else {
        u16::from_be_bytes(b)
    }
}

fn read_u32(buf: &[u8], off: usize, little: bool) -> u32 {
    let b = [buf[off], buf[off + 1], buf[off + 2], buf[off + 3]];
    if little {
        u32::from_le_bytes(b)
    } else {
        u32::from_be_bytes(b)
    }
}

fn read_i64(buf: &[u8], off: usize, little: bool) -> i64 {
    let b = [
        buf[off],
        buf[off + 1],
        buf[off + 2],
        buf[off + 3],
        buf[off + 4],
        buf[off + 5],
        buf[off + 6],
        buf[off + 7],
    ];
    if little {
        i64::from_le_bytes(b)
    } else {
        i64::from_be_bytes(b)
    }
}

pub fn is_capture_file(file: &Path) -> bool {
    let Ok(mut f) = File::open(file) else {
        return false;
    };
    let mut head = [0u8; 4];
    if f.read_exact(&mut head).is_err() {
        return false;
    }
    matches!(
        head,
        [0xa1, 0xb2, 0xc3, 0xd4]
            | [0xd4, 0xc3, 0xb2, 0xa1]
            | [0xa1, 0xb2, 0x3c, 0x4d]
            | [0x4d, 0x3c, 0xb2, 0xa1]
            | [0x0a, 0x0d, 0x0d, 0x0a]
    )
}

pub fn load_capture(file: &Path) -> Result<CaptureData, String> {
    let mut f = File::open(file).map_err(|e| fail(&e.to_string()))?;
    let meta = f.metadata().map_err(|e| fail(&e.to_string()))?;
    if !meta.is_file() {
        return Err(fail("请选择普通文件"));
    }
    if meta.len() > MAX_BYTES {
        return Err(fail("文件超过 256 MiB 限制"));
    }
    let expected_len = meta.len() as usize;
    let mut buffer = vec![0u8; expected_len];
    f.read_exact(&mut buffer)
        .map_err(|_| fail("读取时文件已截断"))?;
    let mut extra = [0u8; 1];
    if f.read(&mut extra).unwrap_or(0) > 0 {
        return Err(fail("读取时文件大小已改变，请重新打开"));
    }
    if buffer.len() < 4 {
        return Err(fail("文件头不完整"));
    }

    let mut summary = CaptureSummary {
        format: String::new(),
        byte_order: String::new(),
        time_resolution: String::new(),
        link_types: Vec::new(),
        packet_count: 0,
        captured_bytes: 0,
        wire_bytes: 0,
        start_time: None,
        end_time: None,
        duration: 0.0,
        protocols: HashMap::new(),
        warnings: Vec::new(),
        analysis: CaptureAnalysisSummary {
            total: 0,
            errors: 0,
            warnings: 0,
            counts: HashMap::new(),
        },
    };
    let mut packets: Vec<StoredPacket> = Vec::new();

    let warn = |summary: &mut CaptureSummary, msg: &str| {
        if summary.warnings.len() < 32 && !summary.warnings.iter().any(|w| w == msg) {
            summary.warnings.push(msg.to_string());
        }
    };

    let add_pkt = |packets: &mut Vec<StoredPacket>,
                   summary: &mut CaptureSummary,
                   offset: usize,
                   captured_length: u32,
                   length: u32,
                   mut time: Option<f64>,
                   link_type: u32,
                   flow_scope: String|
     -> Result<(), String> {
        if packets.len() >= MAX_PACKETS {
            return Err(fail("数据包超过 1,000,000 条限制"));
        }
        if captured_length > length {
            warn(summary, "部分数据包捕获长度大于原始长度");
        }
        if captured_length < length {
            warn(summary, "包含被截短捕获的数据包；仅解析已捕获字节");
        }
        if let Some(t) = time {
            if !t.is_finite() || t.abs() > 8_640_000_000_000.0 {
                warn(summary, "部分时间戳超出可显示的日期范围，已标记为不可用");
                time = None;
            }
        }
        let slice = &buffer[offset..offset + captured_length as usize];
        let (mut row, _layers, tcp) = decode_packet(slice, link_type);
        row.number = packets.len() + 1;
        row.time = time;
        row.length = length;
        row.captured_length = captured_length;
        if captured_length < length {
            add_issue(
                &mut row,
                "truncated",
                format!("仅捕获 {captured_length} / {length} 字节，缺失部分不可解析。"),
                None,
            );
        }
        if captured_length > length {
            add_issue(
                &mut row,
                "malformed",
                "捕获长度大于文件记录的原始报文长度。".to_string(),
                None,
            );
        }
        summary.captured_bytes += captured_length as u64;
        summary.wire_bytes += length as u64;
        *summary.protocols.entry(row.protocol.clone()).or_insert(0) += 1;
        let ln = link_name(link_type);
        if !summary.link_types.contains(&ln) {
            summary.link_types.push(ln);
        }
        if let Some(t) = time {
            summary.start_time = Some(match summary.start_time {
                Some(s) => s.min(t),
                None => t,
            });
            summary.end_time = Some(match summary.end_time {
                Some(e) => e.max(t),
                None => t,
            });
        }
        packets.push(StoredPacket {
            offset,
            link_type,
            flow_scope,
            row,
            tcp,
        });
        Ok(())
    };

    let magic = [buffer[0], buffer[1], buffer[2], buffer[3]];
    let pcap_cfg = match magic {
        [0xa1, 0xb2, 0xc3, 0xd4] => Some((false, 1e6f64, "microseconds")),
        [0xd4, 0xc3, 0xb2, 0xa1] => Some((true, 1e6f64, "microseconds")),
        [0xa1, 0xb2, 0x3c, 0x4d] => Some((false, 1e9f64, "nanoseconds")),
        [0x4d, 0x3c, 0xb2, 0xa1] => Some((true, 1e9f64, "nanoseconds")),
        _ => None,
    };

    if let Some((little, scale, res_name)) = pcap_cfg {
        if buffer.len() < 24 {
            return Err(fail("PCAP 文件头不完整"));
        }
        if read_u16(&buffer, 4, little) != 2 || read_u16(&buffer, 6, little) != 4 {
            return Err(fail("不支持的 PCAP 版本（需要 2.4）"));
        }
        summary.format = "PCAP".to_string();
        summary.byte_order = if little {
            "little-endian".to_string()
        } else {
            "big-endian".to_string()
        };
        summary.time_resolution = res_name.to_string();
        let snap_len = read_u32(&buffer, 16, little);
        let link_type = read_u32(&buffer, 20, little) & 0xffff;
        summary.link_types.push(link_name(link_type));
        let mut offset = 24usize;
        while offset < buffer.len() {
            if buffer.len() - offset < 16 {
                return Err(fail(&format!("偏移 {offset} 的数据包头不完整")));
            }
            let seconds = read_u32(&buffer, offset, little) as f64;
            let fraction = read_u32(&buffer, offset + 4, little) as f64;
            let captured_length = read_u32(&buffer, offset + 8, little);
            let length = read_u32(&buffer, offset + 12, little);
            if fraction >= scale {
                return Err(fail(&format!(
                    "数据包 {} 的时间戳小数超出范围",
                    packets.len() + 1
                )));
            }
            if snap_len > 0 && captured_length > snap_len {
                warn(&mut summary, "部分数据包长度超过文件声明的快照长度");
            }
            offset += 16;
            if (captured_length as usize) > buffer.len() - offset {
                return Err(fail(&format!("数据包 {} 的内容不完整", packets.len() + 1)));
            }
            add_pkt(
                &mut packets,
                &mut summary,
                offset,
                captured_length,
                length,
                Some(seconds + fraction / scale),
                link_type,
                "pcap".to_string(),
            )?;
            offset += captured_length as usize;
        }
    } else if magic == [0x0a, 0x0d, 0x0d, 0x0a] {
        summary.format = "PCAPNG".to_string();
        struct Iface {
            link_type: u32,
            snap_len: u32,
            resolution: f64,
            resolution_name: String,
            time_offset: f64,
        }
        let mut offset = 0usize;
        let mut little_opt: Option<bool> = None;
        let mut interfaces: Vec<Iface> = Vec::new();
        let mut sections = 0usize;
        let mut orders: HashSet<&'static str> = HashSet::new();
        let mut resolutions: HashSet<String> = HashSet::new();

        while offset < buffer.len() {
            if buffer.len() - offset < 12 {
                return Err(fail(&format!("偏移 {offset} 的 PCAPNG 块头不完整")));
            }
            let is_section = &buffer[offset..offset + 4] == &[0x0a, 0x0d, 0x0d, 0x0a];
            if is_section {
                let bom = &buffer[offset + 8..offset + 12];
                let little = match bom {
                    [0x1a, 0x2b, 0x3c, 0x4d] => false,
                    [0x4d, 0x3c, 0x2b, 0x1a] => true,
                    _ => return Err(fail("PCAPNG 字节序标记无效")),
                };
                little_opt = Some(little);
                orders.insert(if little { "little-endian" } else { "big-endian" });
            }
            let little = little_opt.ok_or_else(|| fail("PCAPNG 缺少节头"))?;
            let block_type = read_u32(&buffer, offset, little);
            let block_size = read_u32(&buffer, offset + 4, little) as usize;
            if block_size < 12 || block_size % 4 != 0 || block_size > buffer.len() - offset {
                return Err(fail(&format!(
                    "偏移 {offset} 的 PCAPNG 块长度无效或内容不完整"
                )));
            }
            if read_u32(&buffer, offset + block_size - 4, little) as usize != block_size {
                return Err(fail(&format!("偏移 {offset} 的 PCAPNG 块首尾长度不一致")));
            }
            let end = offset + block_size - 4;
            if is_section {
                if block_size < 28 {
                    return Err(fail("PCAPNG 节头不完整"));
                }
                if read_u16(&buffer, offset + 12, little) != 1
                    || read_u16(&buffer, offset + 14, little) != 0
                {
                    return Err(fail("不支持的 PCAPNG 版本（需要 1.0）"));
                }
                interfaces.clear();
                sections += 1;
                parse_pcapng_options(&buffer, offset + 24, end, little, |_, _| Ok(()))?;
            } else if block_type == 1 {
                if block_size < 20 {
                    return Err(fail("PCAPNG 接口块不完整"));
                }
                let mut iface = Iface {
                    link_type: read_u16(&buffer, offset + 8, little) as u32,
                    snap_len: read_u32(&buffer, offset + 12, little),
                    resolution: 1e-6,
                    resolution_name: "microseconds".to_string(),
                    time_offset: 0.0,
                };
                parse_pcapng_options(&buffer, offset + 16, end, little, |code, val_off_len| {
                    let (voff, vlen) = val_off_len;
                    if code == 9 {
                        if vlen != 1 {
                            return Err(fail("PCAPNG 时间分辨率选项长度无效"));
                        }
                        let b = buffer[voff];
                        let exp = (b & 127) as i32;
                        let base = if (b & 128) != 0 { 2.0f64 } else { 10.0f64 };
                        iface.resolution = base.powi(-exp);
                        iface.resolution_name = if b == 6 {
                            "microseconds".to_string()
                        } else if b == 9 {
                            "nanoseconds".to_string()
                        } else {
                            format!("{}^{} seconds", if (b & 128) != 0 { 2 } else { 10 }, -exp)
                        };
                    } else if code == 14 {
                        if vlen != 8 {
                            return Err(fail("PCAPNG 时间偏移选项长度无效"));
                        }
                        iface.time_offset = read_i64(&buffer, voff, little) as f64;
                    }
                    Ok(())
                })?;
                resolutions.insert(iface.resolution_name.clone());
                let ln = link_name(iface.link_type);
                if !summary.link_types.contains(&ln) {
                    summary.link_types.push(ln);
                }
                interfaces.push(iface);
            } else if block_type == 6 {
                if block_size < 32 {
                    return Err(fail("PCAPNG 增强数据包块不完整"));
                }
                let iface_idx = read_u32(&buffer, offset + 8, little) as usize;
                let iface = interfaces
                    .get(iface_idx)
                    .ok_or_else(|| fail("PCAPNG 数据包引用了不存在的接口"))?;
                let captured_length = read_u32(&buffer, offset + 20, little);
                let length = read_u32(&buffer, offset + 24, little);
                if align4(captured_length as usize) > end.saturating_sub(offset + 28) {
                    return Err(fail("PCAPNG 数据包内容不完整"));
                }
                let hi = read_u32(&buffer, offset + 12, little) as u64;
                let lo = read_u32(&buffer, offset + 16, little) as u64;
                let ticks = (hi << 32) | lo;
                let time = (ticks as f64) * iface.resolution + iface.time_offset;
                if !time.is_finite() {
                    return Err(fail("PCAPNG 时间戳超出范围"));
                }
                if iface.snap_len > 0 && captured_length > iface.snap_len {
                    warn(&mut summary, "部分数据包长度超过接口声明的快照长度");
                }
                add_pkt(
                    &mut packets,
                    &mut summary,
                    offset + 28,
                    captured_length,
                    length,
                    Some(time),
                    iface.link_type,
                    format!("{sections}:{iface_idx}"),
                )?;
                let opt_start = offset + 28 + align4(captured_length as usize);
                parse_pcapng_options(&buffer, opt_start, end, little, |_, _| Ok(()))?;
            } else if block_type == 3 {
                if block_size < 16 {
                    return Err(fail("PCAPNG 简单数据包块不完整"));
                }
                let iface = interfaces
                    .first()
                    .ok_or_else(|| fail("PCAPNG 简单数据包缺少接口"))?;
                let length = read_u32(&buffer, offset + 8, little);
                let captured_length = if iface.snap_len > 0 {
                    length.min(iface.snap_len)
                } else {
                    length
                };
                if align4(captured_length as usize) != block_size - 16 {
                    return Err(fail("PCAPNG 简单数据包内容长度无效"));
                }
                add_pkt(
                    &mut packets,
                    &mut summary,
                    offset + 12,
                    captured_length,
                    length,
                    None,
                    iface.link_type,
                    format!("{sections}:0"),
                )?;
                warn(&mut summary, "简单数据包块没有时间戳");
            } else if block_type == 2 {
                warn(&mut summary, "跳过旧版 PCAPNG Packet Block（类型 2）");
            }
            offset += block_size;
        }
        if sections == 0 {
            return Err(fail("PCAPNG 缺少节头"));
        }
        summary.byte_order = if orders.len() == 1 {
            orders.into_iter().next().unwrap().to_string()
        } else {
            "mixed".to_string()
        };
        summary.time_resolution = if resolutions.len() == 1 {
            resolutions.into_iter().next().unwrap()
        } else if !resolutions.is_empty() {
            "mixed".to_string()
        } else {
            "unknown".to_string()
        };
    } else {
        return Err(fail("不支持的文件标记（需要 PCAP 或 PCAPNG）"));
    }

    summary.packet_count = packets.len();
    summary.duration = match (summary.start_time, summary.end_time) {
        (Some(s), Some(e)) => e - s,
        _ => 0.0,
    };
    let time_origin = packets.iter().find_map(|p| p.row.time);
    let mut prev_time: Option<f64> = None;
    for pkt in &mut packets {
        pkt.row.relative_time = match (pkt.row.time, time_origin) {
            (Some(t), Some(orig)) => Some(t - orig),
            _ => None,
        };
        pkt.row.delta_time = match (pkt.row.time, prev_time) {
            (Some(t), Some(prev)) => Some(t - prev),
            _ => None,
        };
        prev_time = pkt.row.time;
    }

    analyze_capture(&mut packets, &mut summary);

    Ok(CaptureData {
        buffer,
        packets,
        summary,
        cache: None,
    })
}

fn parse_pcapng_options<F>(
    buffer: &[u8],
    start: usize,
    end: usize,
    little: bool,
    mut visit: F,
) -> Result<(), String>
where
    F: FnMut(u16, (usize, usize)) -> Result<(), String>,
{
    let mut offset = start;
    while offset < end {
        if end - offset < 4 {
            return Err(fail("PCAPNG 选项头不完整"));
        }
        let code = read_u16(buffer, offset, little);
        let size = read_u16(buffer, offset + 2, little) as usize;
        offset += 4;
        if code == 0 {
            if size != 0 {
                return Err(fail("PCAPNG 选项结束标记无效"));
            }
            return Ok(());
        }
        if align4(size) > end - offset {
            return Err(fail("PCAPNG 选项内容不完整"));
        }
        visit(code, (offset, size))?;
        offset += align4(size);
    }
    Ok(())
}

fn fmt_mac(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn fmt_ipv4(bytes: &[u8]) -> String {
    format!("{}.{}.{}.{}", bytes[0], bytes[1], bytes[2], bytes[3])
}

fn fmt_ipv6(bytes: &[u8]) -> String {
    let mut groups = Vec::with_capacity(8);
    for i in (0..16).step_by(2) {
        let val = u16::from_be_bytes([bytes[i], bytes[i + 1]]);
        groups.push(format!("{val:x}"));
    }
    let mut best_start: Option<usize> = None;
    let mut best_len = 1usize;
    let mut i = 0usize;
    while i < 8 {
        if groups[i] != "0" {
            i += 1;
            continue;
        }
        let mut end = i + 1;
        while end < 8 && groups[end] == "0" {
            end += 1;
        }
        if end - i > best_len {
            best_start = Some(i);
            best_len = end - i;
        }
        i = end;
    }
    match best_start {
        None => groups.join(":"),
        Some(s) => format!("{}::{}", groups[..s].join(":"), groups[s + best_len..].join(":")),
    }
}

fn push_layer(layers: &mut Vec<PacketLayer>, name: &str, fields: Vec<(&str, String)>) {
    layers.push(PacketLayer {
        name: name.to_string(),
        fields: fields
            .into_iter()
            .map(|(k, v)| LayerField {
                name: k.to_string(),
                value: v,
            })
            .collect(),
    });
}

fn decode_packet(data: &[u8], link_type: u32) -> (CapturePacketRow, Vec<PacketLayer>, Option<TcpMeta>) {
    let mut row = CapturePacketRow {
        number: 0,
        time: None,
        relative_time: None,
        delta_time: None,
        source: String::new(),
        destination: String::new(),
        source_port: None,
        destination_port: None,
        protocol: "RAW".to_string(),
        length: 0,
        captured_length: 0,
        info: String::new(),
        issues: Vec::new(),
    };
    let mut layers: Vec<PacketLayer> = Vec::new();
    let mut tcp: Option<TcpMeta> = None;

    let mark_short = |row: &mut CapturePacketRow, name: &str, invalid: bool| {
        if !row.info.is_empty() {
            row.info.push_str("; ");
        }
        row.info.push_str(&format!(
            "{name} header {}",
            if invalid { "invalid" } else { "truncated" }
        ));
        add_issue(
            row,
            if invalid { "malformed" } else { "truncated" },
            if invalid {
                format!("{name} 首部字段或长度无效。")
            } else {
                format!("{name} 首部不完整，无法继续解析。")
            },
            None,
        );
    };

    let mut offset = 0usize;
    let mut ether_type: Option<u16> = None;

    if link_type == 1 {
        if data.len() < 14 {
            mark_short(&mut row, "Ethernet", false);
            return (row, layers, None);
        }
        row.destination = fmt_mac(&data[0..6]);
        row.source = fmt_mac(&data[6..12]);
        let mut et = u16::from_be_bytes([data[12], data[13]]);
        offset = 14;
        push_layer(
            &mut layers,
            "Ethernet",
            vec![
                ("Source", row.source.clone()),
                ("Destination", row.destination.clone()),
                ("EtherType", format!("0x{et:04x}")),
            ],
        );
        let mut tags = 0usize;
        while matches!(et, 0x8100 | 0x88a8 | 0x9100) {
            if data.len() < offset + 4 {
                mark_short(&mut row, "VLAN", false);
                return (row, layers, None);
            }
            tags += 1;
            if tags > 8 {
                row.info = "VLAN nesting exceeds decoder limit".to_string();
                return (row, layers, None);
            }
            let tci = u16::from_be_bytes([data[offset], data[offset + 1]]);
            push_layer(
                &mut layers,
                "802.1Q VLAN",
                vec![
                    ("ID", (tci & 4095).to_string()),
                    ("Priority", (tci >> 13).to_string()),
                    ("Drop eligible", ((tci & 0x1000) != 0).to_string()),
                ],
            );
            et = u16::from_be_bytes([data[offset + 2], data[offset + 3]]);
            offset += 4;
        }
        ether_type = Some(et);
    } else if link_type == 113 || link_type == 276 {
        offset = if link_type == 113 { 16 } else { 20 };
        if data.len() < offset {
            mark_short(&mut row, "Linux cooked", false);
            return (row, layers, None);
        }
        let p_off = if link_type == 113 { 14 } else { 0 };
        let et = u16::from_be_bytes([data[p_off], data[p_off + 1]]);
        ether_type = Some(et);
        push_layer(
            &mut layers,
            &link_name(link_type),
            vec![("Protocol", format!("0x{et:x}"))],
        );
    } else if link_type == 101 || link_type == 228 || link_type == 229 {
        ether_type = if link_type == 228 {
            Some(0x0800)
        } else if link_type == 229 {
            Some(0x86dd)
        } else if !data.is_empty() && (data[0] >> 4) == 4 {
            Some(0x0800)
        } else if !data.is_empty() && (data[0] >> 4) == 6 {
            Some(0x86dd)
        } else {
            None
        };
    } else if link_type == 0 || link_type == 108 {
        if data.len() < 4 {
            mark_short(&mut row, "Loopback", false);
            return (row, layers, None);
        }
        let family = if link_type == 108 {
            u32::from_be_bytes([data[0], data[1], data[2], data[3]])
        } else {
            let le = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
            if matches!(le, 2 | 10 | 24 | 28 | 30) {
                le
            } else {
                u32::from_be_bytes([data[0], data[1], data[2], data[3]])
            }
        };
        ether_type = if family == 2 {
            Some(0x0800)
        } else if matches!(family, 10 | 24 | 28 | 30) {
            Some(0x86dd)
        } else {
            None
        };
        offset = 4;
        push_layer(&mut layers, "Loopback", vec![("Family", family.to_string())]);
    }

    let mut transport: u8;
    let mut end = data.len();
    let declared_end: usize;

    match ether_type {
        Some(0x0806) => {
            row.protocol = "ARP".to_string();
            if data.len() < offset + 8 {
                mark_short(&mut row, "ARP", false);
                return (row, layers, None);
            }
            let hw = u16::from_be_bytes([data[offset], data[offset + 1]]);
            let proto = u16::from_be_bytes([data[offset + 2], data[offset + 3]]);
            let hlen = data[offset + 4] as usize;
            let plen = data[offset + 5] as usize;
            let op = u16::from_be_bytes([data[offset + 6], data[offset + 7]]);
            if data.len() < offset + 8 + 2 * (hlen + plen) {
                mark_short(&mut row, "ARP", false);
                return (row, layers, None);
            }
            let mut cursor = offset + 8;
            let sender_mac = fmt_mac(&data[cursor..cursor + hlen]);
            cursor += hlen;
            let sender_ip = if proto == 0x0800 && plen == 4 {
                fmt_ipv4(&data[cursor..cursor + plen])
            } else {
                hex::encode(&data[cursor..cursor + plen])
            };
            cursor += plen;
            let target_mac = fmt_mac(&data[cursor..cursor + hlen]);
            cursor += hlen;
            let target_ip = if proto == 0x0800 && plen == 4 {
                fmt_ipv4(&data[cursor..cursor + plen])
            } else {
                hex::encode(&data[cursor..cursor + plen])
            };
            row.source = sender_ip.clone();
            row.destination = target_ip.clone();
            row.info = match op {
                1 => format!("Who has {target_ip}? Tell {sender_ip}"),
                2 => format!("{sender_ip} is at {sender_mac}"),
                _ => format!("ARP operation {op}"),
            };
            push_layer(
                &mut layers,
                "ARP",
                vec![
                    ("Hardware type", hw.to_string()),
                    ("Protocol type", format!("0x{proto:x}")),
                    ("Operation", op.to_string()),
                    ("Sender MAC", sender_mac),
                    ("Sender IP", sender_ip),
                    ("Target MAC", target_mac),
                    ("Target IP", target_ip),
                ],
            );
            return (row, layers, None);
        }
        Some(0x0800) => {
            row.protocol = "IPv4".to_string();
            if data.len() < offset + 20 {
                mark_short(&mut row, "IPv4", false);
                return (row, layers, None);
            }
            if (data[offset] >> 4) != 4 {
                mark_short(&mut row, "IPv4", true);
                return (row, layers, None);
            }
            let header = ((data[offset] & 15) as usize) * 4;
            let length = u16::from_be_bytes([data[offset + 2], data[offset + 3]]) as usize;
            if header < 20 || length < header {
                mark_short(&mut row, "IPv4", true);
                return (row, layers, None);
            }
            if data.len() < offset + header {
                mark_short(&mut row, "IPv4", false);
                return (row, layers, None);
            }
            declared_end = offset + length;
            if declared_end > data.len() {
                add_issue(
                    &mut row,
                    "truncated",
                    "IPv4 声明长度超过已捕获字节，内容被截断。".to_string(),
                    None,
                );
            }
            row.source = fmt_ipv4(&data[offset + 12..offset + 16]);
            row.destination = fmt_ipv4(&data[offset + 16..offset + 20]);
            transport = data[offset + 9];
            let frag = u16::from_be_bytes([data[offset + 6], data[offset + 7]]);
            let frag_off = (frag & 8191) * 8;
            let fragmented = (frag & 0x3fff) != 0;
            push_layer(
                &mut layers,
                "IPv4",
                vec![
                    ("Source", row.source.clone()),
                    ("Destination", row.destination.clone()),
                    ("Header length", header.to_string()),
                    ("Total length", length.to_string()),
                    ("Protocol", transport.to_string()),
                    ("TTL", data[offset + 8].to_string()),
                    ("Fragment offset", frag_off.to_string()),
                    ("More fragments", ((frag & 0x2000) != 0).to_string()),
                ],
            );
            if fragmented {
                row.info = format!(
                    "IPv4 fragment, offset {frag_off}{}",
                    if (frag & 0x2000) != 0 {
                        ", more fragments"
                    } else {
                        ""
                    }
                );
                return (row, layers, None);
            }
            end = end.min(offset + length);
            offset += header;
        }
        Some(0x86dd) => {
            row.protocol = "IPv6".to_string();
            if data.len() < offset + 40 {
                mark_short(&mut row, "IPv6", false);
                return (row, layers, None);
            }
            if (data[offset] >> 4) != 6 {
                mark_short(&mut row, "IPv6", true);
                return (row, layers, None);
            }
            let length = u16::from_be_bytes([data[offset + 4], data[offset + 5]]) as usize;
            transport = data[offset + 6];
            row.source = fmt_ipv6(&data[offset + 8..offset + 24]);
            row.destination = fmt_ipv6(&data[offset + 24..offset + 40]);
            push_layer(
                &mut layers,
                "IPv6",
                vec![
                    ("Source", row.source.clone()),
                    ("Destination", row.destination.clone()),
                    ("Payload length", length.to_string()),
                    ("Next header", transport.to_string()),
                    ("Hop limit", data[offset + 7].to_string()),
                ],
            );
            if length == 0 && data.len() > offset + 40 && transport == 0 {
                row.info = "Possible IPv6 jumbo payload (not decoded)".to_string();
                return (row, layers, None);
            }
            declared_end = offset + 40 + length;
            if declared_end > data.len() {
                add_issue(
                    &mut row,
                    "truncated",
                    "IPv6 声明长度超过已捕获字节，内容被截断。".to_string(),
                    None,
                );
            }
            end = end.min(declared_end);
            offset += 40;
            let mut ext_count = 0usize;
            while matches!(transport, 0 | 43 | 44 | 51 | 60) {
                ext_count += 1;
                if ext_count > 16 {
                    row.info = "IPv6 extension nesting exceeds decoder limit".to_string();
                    return (row, layers, None);
                }
                if end < offset + 2 {
                    mark_short(&mut row, "IPv6 extension", false);
                    return (row, layers, None);
                }
                let next = data[offset];
                let size = if transport == 44 {
                    8
                } else if transport == 51 {
                    (data[offset + 1] as usize + 2) * 4
                } else {
                    (data[offset + 1] as usize + 1) * 8
                };
                if end < offset + size {
                    mark_short(&mut row, "IPv6 extension", false);
                    return (row, layers, None);
                }
                if transport == 44 {
                    let frag = u16::from_be_bytes([data[offset + 2], data[offset + 3]]);
                    let ident = u32::from_be_bytes([
                        data[offset + 4],
                        data[offset + 5],
                        data[offset + 6],
                        data[offset + 7],
                    ]);
                    push_layer(
                        &mut layers,
                        "IPv6 Fragment",
                        vec![
                            ("Fragment offset", (frag & 0xfff8).to_string()),
                            ("More fragments", ((frag & 1) != 0).to_string()),
                            ("Identification", ident.to_string()),
                        ],
                    );
                    if (frag & 0xfff9) != 0 {
                        row.info = format!("IPv6 fragment, offset {}", frag & 0xfff8);
                        return (row, layers, None);
                    }
                } else {
                    push_layer(
                        &mut layers,
                        "IPv6 extension",
                        vec![
                            ("Type", transport.to_string()),
                            ("Length", size.to_string()),
                            ("Next header", next.to_string()),
                        ],
                    );
                }
                transport = next;
                offset += size;
            }
        }
        other => {
            row.info = match other {
                None => format!("Undecoded {}", link_name(link_type)),
                Some(et) => format!("EtherType 0x{et:04x}"),
            };
            push_layer(
                &mut layers,
                "Raw data",
                vec![
                    ("Link type", link_name(link_type)),
                    ("Bytes", data.len().to_string()),
                ],
            );
            return (row, layers, None);
        }
    }

    if transport == 6 {
        row.protocol = "TCP".to_string();
        if declared_end < offset + 20 {
            mark_short(&mut row, "TCP", true);
            return (row, layers, None);
        }
        if end < offset + 20 {
            mark_short(&mut row, "TCP", false);
            return (row, layers, None);
        }
        let sp = u16::from_be_bytes([data[offset], data[offset + 1]]);
        let dp = u16::from_be_bytes([data[offset + 2], data[offset + 3]]);
        row.source_port = Some(sp);
        row.destination_port = Some(dp);
        let size = ((data[offset + 12] >> 4) as usize) * 4;
        if size < 20 || declared_end < offset + size {
            mark_short(&mut row, "TCP", true);
            return (row, layers, None);
        }
        if end < offset + size {
            mark_short(&mut row, "TCP", false);
            return (row, layers, None);
        }
        let seq = u32::from_be_bytes([
            data[offset + 4],
            data[offset + 5],
            data[offset + 6],
            data[offset + 7],
        ]);
        let ack = u32::from_be_bytes([
            data[offset + 8],
            data[offset + 9],
            data[offset + 10],
            data[offset + 11],
        ]);
        let flags = data[offset + 13];
        let window = u16::from_be_bytes([data[offset + 14], data[offset + 15]]);
        let flag_names = ["FIN", "SYN", "RST", "PSH", "ACK", "URG", "ECE", "CWR"]
            .iter()
            .enumerate()
            .filter(|(i, _)| (flags & (1 << i)) != 0)
            .map(|(_, n)| *n)
            .collect::<Vec<_>>()
            .join(", ");
        let payload = &data[offset + size..end];
        row.info = format!("{sp} → {dp} [{flag_names}] Seq={seq} Ack={ack} Len={}", payload.len());
        push_layer(
            &mut layers,
            "TCP",
            vec![
                ("Source port", sp.to_string()),
                ("Destination port", dp.to_string()),
                ("Sequence", seq.to_string()),
                ("Acknowledgment", ack.to_string()),
                ("Header length", size.to_string()),
                ("Flags", flag_names),
                ("Window", window.to_string()),
                ("Payload bytes", payload.len().to_string()),
            ],
        );
        tcp = Some(TcpMeta {
            sequence: seq,
            acknowledgment: ack,
            flags,
            window,
            payload_length: declared_end.saturating_sub(offset + size),
        });
        decode_application(payload, &mut row, &mut layers, true);
    } else if transport == 17 {
        row.protocol = "UDP".to_string();
        if declared_end < offset + 8 {
            mark_short(&mut row, "UDP", true);
            return (row, layers, None);
        }
        if end < offset + 8 {
            mark_short(&mut row, "UDP", false);
            return (row, layers, None);
        }
        let sp = u16::from_be_bytes([data[offset], data[offset + 1]]);
        let dp = u16::from_be_bytes([data[offset + 2], data[offset + 3]]);
        row.source_port = Some(sp);
        row.destination_port = Some(dp);
        let length = u16::from_be_bytes([data[offset + 4], data[offset + 5]]) as usize;
        if length < 8 || offset + length > declared_end {
            mark_short(&mut row, "UDP", true);
            return (row, layers, None);
        }
        if offset + length > end {
            add_issue(
                &mut row,
                "truncated",
                "UDP 声明长度超过已捕获字节，内容被截断。".to_string(),
                None,
            );
        }
        let payload = &data[offset + 8..end.min(offset + length)];
        row.info = format!("{sp} → {dp} Len={}", payload.len());
        push_layer(
            &mut layers,
            "UDP",
            vec![
                ("Source port", sp.to_string()),
                ("Destination port", dp.to_string()),
                ("Length", length.to_string()),
                ("Payload bytes", payload.len().to_string()),
            ],
        );
        decode_application(payload, &mut row, &mut layers, false);
    } else if transport == 1 || transport == 58 {
        row.protocol = if transport == 1 { "ICMP" } else { "ICMPv6" }.to_string();
        if end < offset + 4 {
            let p = row.protocol.clone();
            mark_short(&mut row, &p, false);
            return (row, layers, None);
        }
        let itype = data[offset];
        let code = data[offset + 1];
        let label = if transport == 1 {
            match itype {
                0 => Some("Echo reply"),
                3 => Some("Destination unreachable"),
                5 => Some("Redirect"),
                8 => Some("Echo request"),
                11 => Some("Time exceeded"),
                _ => None,
            }
        } else {
            match itype {
                1 => Some("Destination unreachable"),
                2 => Some("Packet too big"),
                3 => Some("Time exceeded"),
                128 => Some("Echo request"),
                129 => Some("Echo reply"),
                133 => Some("Router solicitation"),
                134 => Some("Router advertisement"),
                135 => Some("Neighbor solicitation"),
                136 => Some("Neighbor advertisement"),
                _ => None,
            }
        };
        let desc = label
            .map(String::from)
            .unwrap_or_else(|| format!("Type {itype}"));
        row.info = format!("{desc} (code {code})");
        let is_err = if transport == 1 {
            matches!(itype, 3 | 4 | 11 | 12)
        } else {
            (1..=4).contains(&itype)
        };
        if is_err {
            let proto = row.protocol.clone();
            let zh_desc = label
                .map(String::from)
                .unwrap_or_else(|| format!("类型 {itype}"));
            add_issue(
                &mut row,
                "icmp-error",
                format!("{proto} 报告 {zh_desc}（代码 {code}）；这是控制报文报告的错误，需结合原始通信分析。"),
                None,
            );
        }
        push_layer(
            &mut layers,
            &row.protocol,
            vec![
                ("Type", itype.to_string()),
                ("Code", code.to_string()),
                ("Description", label.unwrap_or("Unknown").to_string()),
            ],
        );
    } else {
        let suffix = match transport {
            50 => " (ESP encrypted)",
            59 => " (No next header)",
            _ => "",
        };
        row.info = format!("IP protocol {transport}{suffix}");
    }

    (row, layers, tcp)
}

fn decode_application(
    payload: &[u8],
    row: &mut CapturePacketRow,
    layers: &mut Vec<PacketLayer>,
    is_tcp: bool,
) {
    if row.source_port == Some(53) || row.destination_port == Some(53) {
        let dns = if is_tcp {
            if payload.len() >= 2 {
                let len = u16::from_be_bytes([payload[0], payload[1]]) as usize;
                let end = payload.len().min(len + 2);
                &payload[2..end]
            } else {
                &[]
            }
        } else {
            payload
        };
        if dns.len() >= 12 {
            let txid = u16::from_be_bytes([dns[0], dns[1]]);
            let flags = u16::from_be_bytes([dns[2], dns[3]]);
            let questions = u16::from_be_bytes([dns[4], dns[5]]);
            let answers = u16::from_be_bytes([dns[6], dns[7]]);
            let qname = parse_dns_name(dns, 12);
            row.protocol = "DNS".to_string();
            let rcode = flags & 15;
            if (flags & 0x8000) != 0 && rcode != 0 {
                let rname = match rcode {
                    1 => "格式错误",
                    2 => "服务器失败",
                    3 => "域名不存在",
                    4 => "不支持的请求",
                    5 => "拒绝查询",
                    _ => "错误响应",
                };
                add_issue(
                    row,
                    "dns-error",
                    format!("DNS 响应 RCODE={rcode}（{rname}）；域名不存在等响应也可能是正常查询结果。"),
                    None,
                );
            }
            let kind = if (flags & 0x8000) != 0 {
                "Response"
            } else {
                "Query"
            };
            let qpart = if qname.is_empty() {
                String::new()
            } else {
                format!(" {qname}")
            };
            let rpart = if rcode != 0 {
                format!(" RCODE={rcode}")
            } else {
                String::new()
            };
            row.info = format!("{kind} 0x{txid:04x}{qpart}{rpart}");
            push_layer(
                layers,
                "DNS",
                vec![
                    ("Transaction ID", format!("0x{txid:04x}")),
                    ("Response", ((flags & 0x8000) != 0).to_string()),
                    ("Questions", questions.to_string()),
                    ("Answers", answers.to_string()),
                    (
                        "Question name",
                        if qname.is_empty() {
                            "(unavailable)".to_string()
                        } else {
                            qname
                        },
                    ),
                ],
            );
            return;
        }
    }
    if !is_tcp || payload.is_empty() {
        return;
    }
    let prefix_len = payload.len().min(512);
    let first_line_bytes = payload[..prefix_len]
        .split(|&b| b == b'\r' || b == b'\n')
        .next()
        .unwrap_or(&[]);
    let first_line: String = first_line_bytes.iter().map(|&b| b as char).collect();
    let is_http_req = [
        "GET ", "HEAD ", "POST ", "PUT ", "DELETE ", "CONNECT ", "OPTIONS ", "TRACE ", "PATCH ",
    ]
    .iter()
    .any(|m| first_line.starts_with(m))
        && (first_line.ends_with(" HTTP/1.0") || first_line.ends_with(" HTTP/1.1"));
    let is_http_resp = (first_line.starts_with("HTTP/1.0 ") || first_line.starts_with("HTTP/1.1 "))
        && first_line.len() >= 12
        && first_line.as_bytes()[9..12]
            .iter()
            .all(|b| b.is_ascii_digit());
    if is_http_req || is_http_resp {
        row.protocol = "HTTP".to_string();
        row.info = first_line
            .chars()
            .map(|c| {
                let u = c as u32;
                if u <= 0x1f || (0x7f..=0x9f).contains(&u) {
                    '.'
                } else {
                    c
                }
            })
            .collect();
        push_layer(layers, "HTTP", vec![("Start line", row.info.clone())]);
    } else if payload.len() >= 5
        && (20..=24).contains(&payload[0])
        && payload[1] == 3
        && payload[2] <= 4
    {
        let cname = match payload[0] {
            20 => "Change cipher spec",
            21 => "Alert",
            22 => "Handshake",
            23 => "Application data",
            24 => "Heartbeat",
            _ => "Unknown",
        };
        let rlen = u16::from_be_bytes([payload[3], payload[4]]);
        let ver = u16::from_be_bytes([payload[1], payload[2]]);
        row.protocol = "TLS".to_string();
        row.info = format!("TLS {cname}, record length {rlen}");
        push_layer(
            layers,
            "TLS record",
            vec![
                ("Content type", cname.to_string()),
                ("Legacy version", format!("0x{ver:x}")),
                ("Record length", rlen.to_string()),
                (
                    "Note",
                    "Record header only; no decryption or reassembly".to_string(),
                ),
            ],
        );
    }
}

fn parse_dns_name(data: &[u8], start: usize) -> String {
    let mut offset = start;
    let mut labels: Vec<String> = Vec::new();
    let mut seen: HashSet<usize> = HashSet::new();
    let mut bytes = 0usize;
    while offset < data.len() && seen.len() < 128 && bytes <= 255 {
        if !seen.insert(offset) {
            return String::new();
        }
        let size = data[offset] as usize;
        offset += 1;
        if size == 0 {
            return if labels.is_empty() {
                ".".to_string()
            } else {
                labels.join(".")
            };
        }
        if (size & 0xc0) == 0xc0 {
            if offset >= data.len() {
                return String::new();
            }
            offset = ((size & 0x3f) << 8) | (data[offset] as usize);
            continue;
        }
        if size > 63 || offset + size > data.len() {
            return String::new();
        }
        let lbl: String = data[offset..offset + size]
            .iter()
            .map(|&b| {
                let c = b as char;
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '*' | '-') {
                    c
                } else {
                    '.'
                }
            })
            .collect();
        labels.push(lbl);
        bytes += size + 1;
        offset += size;
    }
    String::new()
}

// --- TCP analysis (pcap-analysis.cjs port) ---

#[derive(Clone)]
struct SeqRange {
    start: i64,
    end: i64,
    number: usize,
}

#[derive(Clone)]
struct LastSeg {
    pure_ack: bool,
    sequence: u32,
    acknowledgment: u32,
    window: u16,
    maintenance: bool,
}

#[derive(Default, Clone)]
struct DirState {
    top: Option<i64>,
    ranges: VecDeque<SeqRange>,
    syn: Option<u32>,
    last: Option<LastSeg>,
    last_packet: Option<usize>,
    data_serial: u64,
    last_ack_peer_serial: u64,
    window: Option<u16>,
    fin: bool,
}

#[derive(Default)]
struct FlowState {
    directions: [DirState; 2],
    closed: bool,
}

fn unwrap_seq(raw: u32, reference: i64) -> i64 {
    let diff = raw.wrapping_sub(reference as u32) as i32;
    reference + diff as i64
}

fn analyze_capture(packets: &mut [StoredPacket], summary: &mut CaptureSummary) {
    let mut flows: HashMap<String, FlowState> = HashMap::new();
    let mut flow_order: VecDeque<String> = VecDeque::new();

    for pkt in packets.iter_mut() {
        let Some(ref tcp) = pkt.tcp else {
            continue;
        };
        let ep0 = serde_json::to_string(&json!([pkt.row.source, pkt.row.source_port])).unwrap();
        let ep1 =
            serde_json::to_string(&json!([pkt.row.destination, pkt.row.destination_port])).unwrap();
        let forward = ep0 < ep1;
        let key = if forward {
            format!("{}|{}|{}", pkt.flow_scope, ep0, ep1)
        } else {
            format!("{}|{}|{}", pkt.flow_scope, ep1, ep0)
        };
        let idx = if forward { 0usize } else { 1usize };

        if !flows.contains_key(&key) {
            flows.insert(key.clone(), FlowState::default());
            flow_order.push_back(key.clone());
            if flows.len() > 100_000 {
                if let Some(old) = flow_order.pop_front() {
                    flows.remove(&old);
                }
            }
        }
        let flow = flows.get_mut(&key).unwrap();
        let syn = (tcp.flags & 2) != 0;
        let ack = (tcp.flags & 16) != 0;
        let rst = (tcp.flags & 4) != 0;
        let fin = (tcp.flags & 1) != 0;

        if flow.closed
            || (syn
                && flow.directions[idx].top.is_some()
                && flow.directions[idx].syn != Some(tcp.sequence))
        {
            *flow = FlowState::default();
        }

        let (state, peer) = if idx == 0 {
            let (left, right) = flow.directions.split_at_mut(1);
            (&mut left[0], &right[0])
        } else {
            let (left, right) = flow.directions.split_at_mut(1);
            (&mut right[0], &left[0])
        };

        let sequence = match state.top {
            None => tcp.sequence as i64,
            Some(top) => unwrap_seq(tcp.sequence, top),
        };
        let length = (tcp.payload_length + usize::from(syn) + usize::from(fin)) as i64;
        let end = sequence + length;
        let pure_ack = ack && !syn && !fin && !rst && tcp.payload_length == 0;
        let keepalive = !syn
            && !fin
            && !rst
            && tcp.payload_length <= 1
            && state.top.is_some_and(|top| sequence == top - 1);
        let probe = !syn
            && !fin
            && !rst
            && tcp.payload_length == 1
            && peer.window == Some(0)
            && state
                .top
                .is_some_and(|top| sequence == top || sequence == top - 1);
        let peer_maintenance = peer.last.as_ref().is_some_and(|l| l.maintenance);

        if rst {
            add_issue(
                &mut pkt.row,
                "tcp-reset",
                "该报文设置 RST，连接被重置；也可能是关闭端口、主动中止或正常拒绝连接。".to_string(),
                None,
            );
        }
        if tcp.window == 0 && !syn && !fin && !rst {
            add_issue(
                &mut pkt.row,
                "tcp-zero-window",
                "接收端通告窗口为 0，要求对端暂停发送；可能是接收缓冲区或应用处理暂时受限。".to_string(),
                None,
            );
        }
        if !rst && !keepalive && !probe && length > 0 {
            if let Some(top) = state.top {
                if sequence > top {
                    add_issue(
                        &mut pkt.row,
                        "tcp-sequence-gap",
                        format!(
                            "相同方向的序号比已观察到的下一序号超前 {} 字节；可能存在抓包遗漏、乱序或网络丢包，不能据此确认网络丢包。",
                            sequence - top
                        ),
                        state.last_packet,
                    );
                } else if sequence < top {
                    if let Some(overlap) = state
                        .ranges
                        .iter()
                        .find(|r| sequence < r.end && end > r.start)
                    {
                        add_issue(
                            &mut pkt.row,
                            "tcp-retransmission",
                            "该序号区间与先前捕获的报文重叠，疑似重传；重复抓包、镜像或乱序也可能产生相同现象。".to_string(),
                            Some(overlap.number),
                        );
                    } else {
                        add_issue(
                            &mut pkt.row,
                            "tcp-out-of-order",
                            "该序号早于已观察到的最高序号且未与保留的已见区间重叠，疑似迟到的乱序报文；也可能是重传或抓包遗漏。".to_string(),
                            state.last_packet,
                        );
                    }
                }
            }
        }
        if pure_ack
            && tcp.window > 0
            && !keepalive
            && !peer_maintenance
            && state.last.as_ref().is_some_and(|l| {
                l.pure_ack
                    && l.sequence == tcp.sequence
                    && l.acknowledgment == tcp.acknowledgment
                    && l.window == tcp.window
            })
            && peer.top.is_some_and(|ptop| {
                peer.data_serial > state.last_ack_peer_serial
                    && unwrap_seq(tcp.acknowledgment, ptop) < ptop
            })
        {
            add_issue(
                &mut pkt.row,
                "tcp-duplicate-ack",
                "ACK、序号和窗口未变化，且对向新观察到的数据仍未被此 ACK 确认，疑似重复确认；可能与乱序、重传或抓包遗漏有关。".to_string(),
                state.last_packet,
            );
        }

        if state.top.is_none() {
            state.top = Some(sequence);
        }
        if !keepalive && !probe && !rst && length > 0 {
            state.ranges.push_back(SeqRange {
                start: sequence,
                end,
                number: pkt.row.number,
            });
            if state.ranges.len() > 256 {
                state.ranges.pop_front();
            }
            if let Some(top) = state.top {
                state.top = Some(top.max(end));
            }
            if tcp.payload_length > 0 {
                state.data_serial += 1;
            }
        }
        if syn {
            state.syn = Some(tcp.sequence);
        }
        if fin {
            state.fin = true;
        }
        state.window = Some(tcp.window);
        state.last = Some(LastSeg {
            pure_ack,
            sequence: tcp.sequence,
            acknowledgment: tcp.acknowledgment,
            window: tcp.window,
            maintenance: keepalive || probe,
        });
        if ack {
            state.last_ack_peer_serial = peer.data_serial;
        }
        state.last_packet = Some(pkt.row.number);
        let peer_fin = peer.fin;
        let state_fin = state.fin;
        flow.closed = rst || (state_fin && peer_fin);
    }

    let mut analysis = CaptureAnalysisSummary {
        total: 0,
        errors: 0,
        warnings: 0,
        counts: HashMap::new(),
    };
    for pkt in packets.iter() {
        if pkt.row.issues.is_empty() {
            continue;
        }
        analysis.total += 1;
        if pkt.row.issues.iter().any(|i| i.severity == "error") {
            analysis.errors += 1;
        }
        if pkt.row.issues.iter().any(|i| i.severity == "warning") {
            analysis.warnings += 1;
        }
        for issue in &pkt.row.issues {
            *analysis.counts.entry(issue.code.clone()).or_insert(0) += 1;
        }
    }
    summary.analysis = analysis;
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack.windows(needle.len()).any(|w| w == needle)
}

impl CaptureData {
    pub fn query(&mut self, options: &Value) -> Result<Value, String> {
        if !options.is_object() && !options.is_null() {
            return Err("无效的抓包查询参数".to_string());
        }
        let offset = options
            .get("offset")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as usize;
        let limit = options
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(100) as usize;
        let protocol = options
            .get("protocol")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let query = options
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let issue = options
            .get("issue")
            .and_then(|v| v.as_str())
            .unwrap_or("");

        if offset > MAX_PACKETS {
            return Err("无效分页位置".to_string());
        }
        if !(1..=10_000).contains(&limit) {
            return Err("每页数据包数量必须为 1–10000".to_string());
        }
        if protocol.chars().count() > 64 || query.chars().count() > 2048 {
            return Err("搜索内容不得超过 2048 字符，协议不得超过 64 字符".to_string());
        }
        if !issue.is_empty()
            && !matches!(issue, "any" | "error" | "warning")
            && issue_def(issue).is_none()
        {
            return Err("无效异常筛选条件".to_string());
        }

        let term = query.to_lowercase();
        let wanted = protocol.to_uppercase();
        enum Mode {
            Metadata(String),
            Ascii(String),
            Hex(Vec<u8>),
        }
        let mode = if let Some(rest) = term.strip_prefix("ascii:") {
            Mode::Ascii(rest.to_string())
        } else if let Some(rest) = term.strip_prefix("hex:") {
            let cleaned: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
            if cleaned.is_empty()
                || cleaned.len() % 2 != 0
                || !cleaned.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(
                    "十六进制搜索需要完整的字节对，例如 hex:de ad be ef".to_string()
                );
            }
            let bytes = hex::decode(&cleaned)
                .map_err(|_| "十六进制搜索需要完整的字节对，例如 hex:de ad be ef".to_string())?;
            Mode::Hex(bytes)
        } else {
            Mode::Metadata(term.clone())
        };

        let key = serde_json::to_string(&json!([wanted, term, issue])).unwrap();
        let need_rebuild = self.cache.as_ref().map(|c| c.key != key).unwrap_or(true);
        if need_rebuild {
            let mut indices = Vec::new();
            for (idx, pkt) in self.packets.iter().enumerate() {
                let row = &pkt.row;
                if !wanted.is_empty() && row.protocol.to_uppercase() != wanted {
                    continue;
                }
                if !issue.is_empty() {
                    let ok = if issue == "any" {
                        !row.issues.is_empty()
                    } else {
                        row.issues
                            .iter()
                            .any(|it| it.severity == issue || it.code == issue)
                    };
                    if !ok {
                        continue;
                    }
                }
                if !query.is_empty() {
                    match &mode {
                        Mode::Metadata(needle) => {
                            let issues_text = row
                                .issues
                                .iter()
                                .map(|i| format!("{} {} {}", i.code, i.label, i.message))
                                .collect::<Vec<_>>()
                                .join(" ");
                            let combined = format!(
                                "{} {} {} {:?} {:?} {} {} {} {} {}",
                                row.number,
                                row.source,
                                row.destination,
                                row.source_port,
                                row.destination_port,
                                row.protocol,
                                row.length,
                                row.captured_length,
                                row.info,
                                issues_text
                            )
                            .to_lowercase();
                            if !combined.contains(needle.as_str()) {
                                continue;
                            }
                        }
                        Mode::Ascii(needle) => {
                            let slice = &self.buffer
                                [pkt.offset..pkt.offset + row.captured_length as usize];
                            let latin1: String =
                                slice.iter().map(|&b| (b as char).to_ascii_lowercase()).collect();
                            if !latin1.contains(needle.as_str()) {
                                continue;
                            }
                        }
                        Mode::Hex(needle) => {
                            let slice = &self.buffer
                                [pkt.offset..pkt.offset + row.captured_length as usize];
                            if !find_subslice(slice, needle) {
                                continue;
                            }
                        }
                    }
                }
                indices.push(idx);
            }
            self.cache = Some(CachedQuery { key, indices });
        }

        let indices = &self.cache.as_ref().unwrap().indices;
        let total = indices.len();
        let end = total.min(offset + limit);
        let rows: Vec<&CapturePacketRow> = if offset < total {
            indices[offset..end]
                .iter()
                .map(|&i| &self.packets[i].row)
                .collect()
        } else {
            Vec::new()
        };
        Ok(json!({
            "summary": self.summary,
            "rows": rows,
            "total": total,
            "offset": offset,
            "hasMore": offset + rows.len() < total,
        }))
    }

    pub fn detail(&self, number: usize) -> Result<Value, String> {
        if number < 1 || number > self.packets.len() {
            return Err("无效数据包编号".to_string());
        }
        let pkt = &self.packets[number - 1];
        let full = &self.buffer[pkt.offset..pkt.offset + pkt.row.captured_length as usize];
        let data = &full[..full.len().min(DETAIL_BYTES)];
        let ascii_str = |bytes: &[u8]| -> String {
            bytes
                .iter()
                .map(|&b| if (32..=126).contains(&b) { b as char } else { '.' })
                .collect()
        };
        let mut lines = Vec::new();
        for (idx, chunk) in data.chunks(16).enumerate() {
            let off = idx * 16;
            let hex_part = chunk
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<Vec<_>>()
                .join(" ");
            lines.push(format!(
                "{off:08x}  {hex_part:<47}  |{}|",
                ascii_str(chunk)
            ));
        }
        let (_, decoded_layers, _) = decode_packet(full, pkt.link_type);
        let mut layers = vec![PacketLayer {
            name: "Frame".to_string(),
            fields: vec![
                LayerField {
                    name: "Number".to_string(),
                    value: number.to_string(),
                },
                LayerField {
                    name: "Link type".to_string(),
                    value: link_name(pkt.link_type),
                },
                LayerField {
                    name: "Captured length".to_string(),
                    value: pkt.row.captured_length.to_string(),
                },
                LayerField {
                    name: "Original length".to_string(),
                    value: pkt.row.length.to_string(),
                },
                LayerField {
                    name: "Timestamp (seconds)".to_string(),
                    value: pkt
                        .row
                        .time
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| "Unavailable".to_string()),
                },
            ],
        }];
        layers.extend(decoded_layers);
        if !pkt.row.issues.is_empty() {
            layers.push(PacketLayer {
                name: "Analysis".to_string(),
                fields: pkt
                    .row
                    .issues
                    .iter()
                    .map(|issue| LayerField {
                        name: issue.label.clone(),
                        value: format!(
                            "{}{}",
                            issue.message,
                            issue
                                .related_packet
                                .map(|n| format!("（关联报文 #{n}）"))
                                .unwrap_or_default()
                        ),
                    })
                    .collect(),
            });
        }

        Ok(json!({
            "packet": pkt.row,
            "layers": layers,
            "hex": lines.join("\n"),
            "ascii": ascii_str(data),
            "truncated": full.len() > DETAIL_BYTES,
        }))
    }
}
