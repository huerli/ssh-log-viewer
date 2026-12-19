use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const STRIDE: usize = 512;
pub const MAX_LINE_BYTES: usize = 1024 * 1024;
const DISPLAY_CHAR_LIMIT: usize = 12_000;
const MATCH_TEXT_LIMIT: usize = 800;
const MAX_MATCHES: usize = 10_000;
const MAX_FILTER_POSITIONS: usize = 1_000_000;

#[derive(Debug, Clone)]
pub struct LogIndex {
    pub size: u64,
    pub lines: usize,
    pub checkpoints: Vec<u64>,
    pub stride: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogRow {
    pub line: usize,
    pub offset: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<usize>,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_truncated: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchMatch {
    pub line: usize,
    pub text: String,
    pub offset: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub export_path: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SearchOptions {
    pub regex: bool,
    pub case_sensitive: bool,
    pub collect_positions: bool,
}

#[derive(Debug, Clone)]
pub struct SearchOutput {
    pub matches: Vec<SearchMatch>,
    pub count: usize,
    pub capped: bool,
    pub truncated_lines: usize,
    pub positions: Option<Vec<(usize, u64)>>,
}

pub fn build_index<F>(
    file: &Path,
    cancel: &AtomicBool,
    mut on_progress: F,
) -> Result<LogIndex, String>
where
    F: FnMut(u64, u64),
{
    let mut f = File::open(file).map_err(|e| format!("无法打开文件: {e}"))?;
    let size = f.metadata().map_err(|e| format!("无法读取文件信息: {e}"))?.len();
    let mut checkpoints = vec![0u64];
    let mut buf = vec![0u8; 1024 * 1024];
    let mut offset = 0u64;
    let mut lines = 0usize;
    let mut last_newline = true;
    let mut last_progress = Instant::now();

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("操作已取消".to_string());
        }
        let n = f.read(&mut buf).map_err(|e| format!("读取文件失败: {e}"))?;
        if n == 0 {
            break;
        }
        let chunk = &buf[..n];
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'\n' {
                lines += 1;
                if lines % STRIDE == 0 {
                    checkpoints.push(offset + i as u64 + 1);
                }
            }
        }
        offset += n as u64;
        last_newline = chunk[n - 1] == b'\n';
        if last_progress.elapsed() >= Duration::from_millis(150) {
            on_progress(offset, size);
            last_progress = Instant::now();
        }
    }
    if size > 0 && !last_newline {
        lines += 1;
    }
    Ok(LogIndex {
        size,
        lines,
        checkpoints,
        stride: STRIDE,
    })
}

fn slice_chars(s: &str, max_chars: usize) -> (String, bool) {
    let mut count = 0usize;
    for (idx, _) in s.char_indices() {
        if count == max_chars {
            return (s[..idx].to_string(), true);
        }
        count += 1;
    }
    (s.to_string(), false)
}

fn decode_line_bytes(bytes: &[u8]) -> String {
    let trimmed = if bytes.last() == Some(&b'\r') {
        &bytes[..bytes.len() - 1]
    } else {
        bytes
    };
    String::from_utf8_lossy(trimmed).into_owned()
}

pub fn read_page(file: &Path, index: &LogIndex, start: usize, count: usize) -> Result<Vec<LogRow>, String> {
    if index.lines == 0 {
        return Ok(Vec::new());
    }
    let start = start.min(index.lines.saturating_sub(1));
    let count = count.clamp(1, 500);
    let block = start / index.stride;
    let mut line = block * index.stride;
    let start_offset = *index.checkpoints.get(block).unwrap_or(&0);

    let mut f = File::open(file).map_err(|e| format!("无法打开文件: {e}"))?;
    f.seek(SeekFrom::Start(start_offset))
        .map_err(|e| format!("定位文件失败: {e}"))?;

    let mut rows = Vec::with_capacity(count);
    let mut buf = vec![0u8; 256 * 1024];
    let mut line_buf: Vec<u8> = Vec::new();
    let mut line_total = 0usize;
    let mut line_offset = start_offset;

    loop {
        let n = f.read(&mut buf).map_err(|e| format!("读取文件失败: {e}"))?;
        if n == 0 {
            if line_total > 0 {
                if line >= start {
                    let full_text = decode_line_bytes(&line_buf);
                    let (display, display_truncated) = slice_chars(&full_text, DISPLAY_CHAR_LIMIT);
                    rows.push(LogRow {
                        line,
                        offset: line_offset,
                        position: None,
                        text: display,
                        truncated: Some(line_total > MAX_LINE_BYTES),
                        display_truncated: Some(display_truncated),
                    });
                }
            }
            break;
        }
        let chunk = &buf[..n];
        let mut from = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'\n' {
                let part = &chunk[from..i];
                line_total += part.len();
                if line_buf.len() < MAX_LINE_BYTES {
                    let keep = part.len().min(MAX_LINE_BYTES - line_buf.len());
                    line_buf.extend_from_slice(&part[..keep]);
                }
                if line >= start {
                    let full_text = decode_line_bytes(&line_buf);
                    let (display, display_truncated) = slice_chars(&full_text, DISPLAY_CHAR_LIMIT);
                    rows.push(LogRow {
                        line,
                        offset: line_offset,
                        position: None,
                        text: display,
                        truncated: Some(line_total > MAX_LINE_BYTES),
                        display_truncated: Some(display_truncated),
                    });
                    if rows.len() >= count {
                        return Ok(rows);
                    }
                }
                line += 1;
                line_offset += line_total as u64 + 1;
                line_buf.clear();
                line_total = 0;
                from = i + 1;
            }
        }
        let tail = &chunk[from..];
        line_total += tail.len();
        if line_buf.len() < MAX_LINE_BYTES {
            let keep = tail.len().min(MAX_LINE_BYTES - line_buf.len());
            line_buf.extend_from_slice(&tail[..keep]);
        }
    }

    Ok(rows)
}

pub fn read_filtered_page(
    file: &Path,
    positions: &[(usize, u64)],
    start: usize,
    count: usize,
) -> Result<Vec<LogRow>, String> {
    let total = positions.len();
    if total == 0 {
        return Ok(Vec::new());
    }
    let start = start.min(total.saturating_sub(1));
    let count = count.clamp(1, 500);
    let file = File::open(file).map_err(|e| format!("无法打开文件: {e}"))?;
    // A UTF-8 character can occupy four bytes. Read at most a display line.
    let byte_limit = DISPLAY_CHAR_LIMIT * 4;
    let mut reader = BufReader::with_capacity(byte_limit, file);
    let mut reader_offset = 0;
    let mut line_buf = Vec::new();
    let mut rows = Vec::with_capacity(count);
    let end = total.min(start + count);

    for (pos, &(line, offset)) in positions[start..end].iter().enumerate() {
        let position = start + pos;
        match offset.checked_sub(reader_offset) {
            Some(skip) if skip <= reader.buffer().len() as u64 => reader.consume(skip as usize),
            _ => {
                reader
                    .seek(SeekFrom::Start(offset))
                    .map_err(|e| format!("定位文件失败: {e}"))?;
            }
        }
        line_buf.clear();
        let bytes = reader
            .by_ref()
            .take(byte_limit as u64)
            .read_until(b'\n', &mut line_buf)
            .map_err(|e| format!("读取文件失败: {e}"))?;
        reader_offset = offset + bytes as u64;
        let newline = line_buf.last() == Some(&b'\n');
        if newline {
            line_buf.pop();
        }
        let text = decode_line_bytes(&line_buf);
        let (display, char_trunc) = slice_chars(&text, DISPLAY_CHAR_LIMIT);
        let display_truncated = char_trunc || (!newline && bytes == byte_limit);
        rows.push(LogRow {
            line,
            offset,
            position: Some(position),
            text: display,
            truncated: None,
            display_truncated: Some(display_truncated),
        });
    }
    Ok(rows)
}

struct LiteralMatcher {
    needles: Vec<String>,
    case_sensitive: bool,
}

impl LiteralMatcher {
    fn new(query: &str, case_sensitive: bool, wildcard: bool) -> Self {
        let q = if case_sensitive {
            query.to_string()
        } else {
            query.to_lowercase()
        };
        let needles = if wildcard {
            q.split('*')
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect()
        } else {
            vec![q]
        };
        Self {
            needles,
            case_sensitive,
        }
    }

    fn matches_str(&self, text: &str) -> bool {
        if self.needles.is_empty() {
            return true;
        }
        let haystack = if self.case_sensitive {
            std::borrow::Cow::Borrowed(text)
        } else {
            std::borrow::Cow::Owned(text.to_lowercase())
        };
        let mut from = 0usize;
        for needle in &self.needles {
            if let Some(pos) = haystack[from..].find(needle.as_str()) {
                from += pos + needle.len();
            } else {
                return false;
            }
        }
        true
    }
}

pub fn compile_search_regex(query: &str, case_sensitive: bool) -> Result<Regex, String> {
    RegexBuilder::new(query)
        .case_insensitive(!case_sensitive)
        .build()
        .map_err(|e| format!("正则表达式无效: {e}"))
}

pub fn search_file<F>(
    file: &Path,
    query: &str,
    options: &SearchOptions,
    cancel: &AtomicBool,
    timeout: Option<Duration>,
    mut on_progress: F,
) -> Result<SearchOutput, String>
where
    F: FnMut(Value),
{
    if query.is_empty() || query.chars().count() > 2048 {
        return Err("搜索内容不能为空且不得超过 2048 个字符".to_string());
    }
    let regex = if options.regex {
        Some(compile_search_regex(query, options.case_sensitive)?)
    } else {
        None
    };
    let literal = if !options.regex {
        Some(LiteralMatcher::new(
            query,
            options.case_sensitive,
            !options.collect_positions && query.contains('*'),
        ))
    } else {
        None
    };

    let mut f = File::open(file).map_err(|e| format!("无法打开文件: {e}"))?;
    let size = f.metadata().map_err(|e| format!("无法读取文件信息: {e}"))?.len();
    let started = Instant::now();
    let mut last_progress = Instant::now();

    let mut matches: Vec<SearchMatch> = Vec::new();
    let mut positions: Option<Vec<(usize, u64)>> = if options.collect_positions {
        Some(Vec::with_capacity(1024))
    } else {
        None
    };
    let mut sent_matches = 0usize;
    let mut line = 0usize;
    let mut count = 0usize;
    let mut truncated_lines = 0usize;
    let mut last_bytes = 0u64;

    let mut buf = vec![0u8; 256 * 1024];
    let mut line_buf: Vec<u8> = Vec::new();
    let mut line_total = 0usize;
    let mut line_offset = 0u64;
    let mut line_matched_streaming = false;
    let mut carry = String::new();
    let mut needle_idx = 0usize;

    let process_streaming_literal = |part: &[u8],
                                         matched: &mut bool,
                                         carry: &mut String,
                                         needle_idx: &mut usize| {
        if let Some(ref lit) = literal {
            if lit.needles.is_empty() {
                *matched = true;
                return;
            }
            if *matched {
                return;
            }
            let raw = String::from_utf8_lossy(part);
            let piece = if lit.case_sensitive {
                raw.into_owned()
            } else {
                raw.to_lowercase()
            };
            let segment = if carry.is_empty() {
                piece
            } else {
                format!("{carry}{piece}")
            };
            let mut from = 0usize;
            while *needle_idx < lit.needles.len() {
                let needle = &lit.needles[*needle_idx];
                if let Some(at) = segment[from..].find(needle.as_str()) {
                    from += at + needle.len();
                    *needle_idx += 1;
                } else {
                    let keep_chars = needle.chars().count().saturating_sub(1);
                    if keep_chars > 0 {
                        let tail = &segment[from..];
                        let total_chars = tail.chars().count();
                        if total_chars > keep_chars {
                            let skip = total_chars - keep_chars;
                            if let Some((byte_idx, _)) = tail.char_indices().nth(skip) {
                                *carry = tail[byte_idx..].to_string();
                            } else {
                                carry.clear();
                            }
                        } else {
                            *carry = tail.to_string();
                        }
                    } else {
                        carry.clear();
                    }
                    return;
                }
            }
            *matched = true;
            carry.clear();
        }
    };

    let mut emit_progress = |bytes: u64,
                             matches: &[SearchMatch],
                             sent_matches: &mut usize,
                             count: usize,
                             truncated_lines: usize,
                             last_progress: &mut Instant| {
        let mut payload = json!({
            "bytes": bytes,
            "size": size,
            "count": count,
            "truncatedLines": truncated_lines,
            "capped": count > matches.len(),
        });
        if !options.collect_positions {
            let delta = &matches[*sent_matches..];
            *sent_matches = matches.len();
            payload["matches"] = json!(delta);
        }
        on_progress(payload);
        *last_progress = Instant::now();
    };

    let mut finish_line = |line_buf: &mut Vec<u8>,
                           line_total: &mut usize,
                           line_offset: &mut u64,
                           line_matched_streaming: &mut bool,
                           carry: &mut String,
                           needle_idx: &mut usize,
                           line: &mut usize,
                           count: &mut usize,
                           truncated_lines: &mut usize,
                           last_bytes: &mut u64,
                           matches: &mut Vec<SearchMatch>,
                           positions: &mut Option<Vec<(usize, u64)>>,
                           sent_matches: &mut usize,
                           last_progress: &mut Instant| {
        let truncated = *line_total > MAX_LINE_BYTES;
        let text = decode_line_bytes(line_buf);
        let matched = if let Some(ref re) = regex {
            if truncated {
                *truncated_lines += 1;
            }
            re.is_match(&text)
        } else if truncated {
            *line_matched_streaming
        } else if let Some(ref lit) = literal {
            lit.matches_str(&text)
        } else {
            false
        };

        if matched {
            *count += 1;
            if let Some(ref mut pos_vec) = positions {
                if pos_vec.len() < MAX_FILTER_POSITIONS {
                    pos_vec.push((*line, *line_offset));
                }
            }
            if matches.len() < MAX_MATCHES {
                let (snippet, _) = slice_chars(&text, MATCH_TEXT_LIMIT);
                matches.push(SearchMatch {
                    line: *line,
                    text: snippet,
                    offset: *line_offset,
                    file: None,
                    source: None,
                    export_path: None,
                });
            }
        }
        *last_bytes = *line_offset;
        *line += 1;
        *line_offset += *line_total as u64 + 1;
        line_buf.clear();
        *line_total = 0;
        *line_matched_streaming = false;
        carry.clear();
        *needle_idx = 0;

        if (matches.len() == 1 && *sent_matches == 0 && !options.collect_positions)
            || last_progress.elapsed() >= Duration::from_millis(100)
        {
            emit_progress(
                *last_bytes,
                matches,
                sent_matches,
                *count,
                *truncated_lines,
                last_progress,
            );
        }
    };

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("搜索已取消".to_string());
        }
        if let Some(limit) = timeout {
            if started.elapsed() >= limit {
                return Err("搜索超时（30 秒），请缩小搜索范围或优化表达式".to_string());
            }
        }
        let n = f.read(&mut buf).map_err(|e| format!("读取文件失败: {e}"))?;
        if n == 0 {
            if line_total > 0 {
                finish_line(
                    &mut line_buf,
                    &mut line_total,
                    &mut line_offset,
                    &mut line_matched_streaming,
                    &mut carry,
                    &mut needle_idx,
                    &mut line,
                    &mut count,
                    &mut truncated_lines,
                    &mut last_bytes,
                    &mut matches,
                    &mut positions,
                    &mut sent_matches,
                    &mut last_progress,
                );
            }
            break;
        }
        let chunk = &buf[..n];
        let mut from = 0usize;
        for (i, &b) in chunk.iter().enumerate() {
            if b == b'\n' {
                let part = &chunk[from..i];
                line_total += part.len();
                if line_buf.len() < MAX_LINE_BYTES {
                    let keep = part.len().min(MAX_LINE_BYTES - line_buf.len());
                    line_buf.extend_from_slice(&part[..keep]);
                }
                if line_total > MAX_LINE_BYTES && literal.is_some() {
                    process_streaming_literal(
                        part,
                        &mut line_matched_streaming,
                        &mut carry,
                        &mut needle_idx,
                    );
                }
                finish_line(
                    &mut line_buf,
                    &mut line_total,
                    &mut line_offset,
                    &mut line_matched_streaming,
                    &mut carry,
                    &mut needle_idx,
                    &mut line,
                    &mut count,
                    &mut truncated_lines,
                    &mut last_bytes,
                    &mut matches,
                    &mut positions,
                    &mut sent_matches,
                    &mut last_progress,
                );
                from = i + 1;
            }
        }
        let tail = &chunk[from..];
        if !tail.is_empty() {
            let was_under = line_total <= MAX_LINE_BYTES;
            line_total += tail.len();
            if line_buf.len() < MAX_LINE_BYTES {
                let keep = tail.len().min(MAX_LINE_BYTES - line_buf.len());
                line_buf.extend_from_slice(&tail[..keep]);
            }
            if line_total > MAX_LINE_BYTES && literal.is_some() {
                if was_under {
                    process_streaming_literal(
                        &line_buf,
                        &mut line_matched_streaming,
                        &mut carry,
                        &mut needle_idx,
                    );
                }
                process_streaming_literal(
                    tail,
                    &mut line_matched_streaming,
                    &mut carry,
                    &mut needle_idx,
                );
            }
        }
    }

    if (!options.collect_positions && sent_matches < matches.len()) || last_bytes < size {
        emit_progress(
            size,
            &matches,
            &mut sent_matches,
            count,
            truncated_lines,
            &mut last_progress,
        );
    }

    Ok(SearchOutput {
        capped: count > matches.len(),
        matches,
        count,
        truncated_lines,
        positions,
    })
}

const MAX_EXPORT_LINE_BYTES: usize = 16 * 1024 * 1024;

fn trim_incomplete_utf8_tail(bytes: &mut Vec<u8>) {
    let len = bytes.len();
    if len == 0 {
        return;
    }
    let mut start = len - 1;
    let floor = len.saturating_sub(4);
    while start > floor && (bytes[start] & 0xC0) == 0x80 {
        start -= 1;
    }
    if let Err(err) = std::str::from_utf8(&bytes[start..len]) {
        if err.error_len().is_none() {
            bytes.truncate(start + err.valid_up_to());
        }
    }
}

pub fn read_full_line(file: &Path, offset: u64) -> Result<String, String> {
    let mut f = File::open(file).map_err(|e| format!("无法打开原始日志: {e}"))?;
    f.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("无法定位日志行偏移: {e}"))?;
    let mut out = Vec::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut truncated = false;
    loop {
        let n = f.read(&mut buf).map_err(|e| format!("读取原始日志失败: {e}"))?;
        if n == 0 {
            break;
        }
        let slice = &buf[..n];
        if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
            let take = pos.min(MAX_EXPORT_LINE_BYTES.saturating_sub(out.len()));
            out.extend_from_slice(&slice[..take]);
            if take < pos {
                truncated = true;
            }
            break;
        }
        let remaining = MAX_EXPORT_LINE_BYTES.saturating_sub(out.len());
        if slice.len() > remaining {
            out.extend_from_slice(&slice[..remaining]);
            truncated = true;
            break;
        }
        out.extend_from_slice(slice);
    }
    if out.last() == Some(&b'\r') {
        out.pop();
    }
    if truncated {
        trim_incomplete_utf8_tail(&mut out);
    }
    let mut text = String::from_utf8_lossy(&out).into_owned();
    if truncated {
        text.push_str(" … [超长行超过 16 MiB，导出已截断]");
    }
    Ok(text)
}

pub fn write_search_export<F>(
    data: &Value,
    destination: &Path,
    mut read_line: F,
) -> Result<usize, String>
where
    F: FnMut(&Value) -> Result<String, String>,
{
    let raw_matches = data
        .get("matches")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "没有可导出的搜索结果".to_string())?;
    if raw_matches.is_empty() || raw_matches.len() > MAX_MATCHES {
        return Err("没有可导出的搜索结果".to_string());
    }
    let default_file = data.get("file").and_then(|v| v.as_str()).unwrap_or("");
    let mut matches: Vec<Value> = Vec::with_capacity(raw_matches.len());
    for m in raw_matches {
        let line = m
            .get("line")
            .and_then(|v| v.as_u64())
            .ok_or_else(|| "搜索结果格式无效".to_string())?;
        if m.get("text").and_then(|v| v.as_str()).is_none() {
            return Err("搜索结果格式无效".to_string());
        }
        let mut cloned = m.clone();
        if let Some(obj) = cloned.as_object_mut() {
            obj.insert("exportLine".to_string(), json!(line + 1));
        }
        matches.push(cloned);
    }
    matches.sort_by(|a, b| {
        let fa = a
            .get("file")
            .and_then(|v| v.as_str())
            .unwrap_or(default_file);
        let fb = b
            .get("file")
            .and_then(|v| v.as_str())
            .unwrap_or(default_file);
        let la = a.get("exportLine").and_then(|v| v.as_u64()).unwrap_or(0);
        let lb = b.get("exportLine").and_then(|v| v.as_u64()).unwrap_or(0);
        fa.cmp(fb).then_with(|| la.cmp(&lb))
    });

    let query = data.get("query").and_then(|v| v.as_str()).unwrap_or("");
    let regex_flag = data.get("regex").and_then(|v| v.as_bool()).unwrap_or(false);
    let case_sensitive = data
        .get("caseSensitive")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let total_matches = data
        .get("count")
        .and_then(|v| v.as_u64())
        .unwrap_or(matches.len() as u64);
    let partial = data
        .get("partial")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let capped = data
        .get("capped")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let note = "日志内容从原始文件重新读取为完整单行；不限制单行长度。";

    let ext = destination
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    let base = destination
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("export");
    let tmp = parent.join(format!(".{base}.{}.part", uuid::Uuid::new_v4()));

    let write_res = (|| -> Result<(), String> {
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)
            .map_err(|e| format!("无法创建导出临时文件: {e}"))?;
        let mut w = BufWriter::new(file);
        if ext == "json" {
            let header = json!({
                "query": query,
                "regex": regex_flag,
                "caseSensitive": case_sensitive,
                "totalMatches": total_matches,
                "exportedMatches": matches.len(),
                "partial": partial,
                "capped": capped,
                "note": note,
            });
            writeln!(w, "{{").map_err(|e| e.to_string())?;
            if let Some(map) = header.as_object() {
                for (k, v) in map {
                    writeln!(
                        w,
                        "  {}: {},",
                        serde_json::to_string(k).unwrap(),
                        serde_json::to_string(v).unwrap()
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            write!(w, "  \"matches\": [").map_err(|e| e.to_string())?;
            for (idx, m) in matches.iter().enumerate() {
                let line_num = m.get("exportLine").and_then(|v| v.as_u64()).unwrap_or(1);
                let text = read_line(m)?;
                if idx > 0 {
                    write!(w, ",").map_err(|e| e.to_string())?;
                }
                write!(
                    w,
                    "\n    {{\n      \"line\": {line_num},\n      \"text\": {}\n    }}",
                    serde_json::to_string(&text).unwrap()
                )
                .map_err(|e| e.to_string())?;
            }
            writeln!(w, "\n  ]\n}}").map_err(|e| e.to_string())?;
        } else if ext == "csv" {
            w.write_all("\u{FEFF}".as_bytes())
                .map_err(|e| e.to_string())?;
            w.write_all("\"行号\",\"日志内容\"\r\n".as_bytes())
                .map_err(|e| e.to_string())?;
            for m in &matches {
                let line_num = m.get("exportLine").and_then(|v| v.as_u64()).unwrap_or(1);
                let text = read_line(m)?.replace('"', "\"\"");
                write!(w, "\"{line_num}\",\"{text}\"\r\n").map_err(|e| e.to_string())?;
            }
        } else {
            writeln!(w, "搜索内容：{query}").map_err(|e| e.to_string())?;
            writeln!(
                w,
                "导出 {} 条 / 已匹配 {} 条{}{}",
                matches.len(),
                total_matches,
                if partial {
                    "（搜索尚未完成或已取消）"
                } else {
                    ""
                },
                if capped {
                    "（仅导出展示范围内的结果）"
                } else {
                    ""
                }
            )
            .map_err(|e| e.to_string())?;
            writeln!(w, "{note}\n").map_err(|e| e.to_string())?;
            for m in &matches {
                let line_num = m.get("exportLine").and_then(|v| v.as_u64()).unwrap_or(1);
                let text = read_line(m)?;
                writeln!(w, "[{line_num}] {text}").map_err(|e| e.to_string())?;
            }
        }
        w.flush().map_err(|e| e.to_string())?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    fs::rename(&tmp, destination).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("保存导出文件失败: {e}")
    })?;
    Ok(matches.len())
}
