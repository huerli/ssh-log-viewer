//! Read-only migrator for legacy Electron (Chromium) Local Storage LevelDB files.
//! Extracts Telnet nodes, command presets, and UI preferences once on upgrade to Tauri v2.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

const SSTABLE_MAGIC: u64 = 0xdb47_7524_8b80_fb57;

fn read_varint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut result = 0u64;
    let mut shift = 0u32;
    while *pos < data.len() && shift < 64 {
        let b = data[*pos];
        *pos += 1;
        result |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Some(result);
        }
        shift += 7;
    }
    None
}

fn snappy_decompress(input: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 0;
    let expected_len = read_varint(input, &mut pos)? as usize;
    if expected_len > 32 * 1024 * 1024 {
        return None;
    }
    let mut out = Vec::with_capacity(expected_len);
    while pos < input.len() {
        let tag = input[pos];
        pos += 1;
        match tag & 0x03 {
            0 => {
                let len = match tag >> 2 {
                    n @ 0..=59 => (n as usize) + 1,
                    60 => {
                        let v = *input.get(pos)? as usize;
                        pos += 1;
                        v + 1
                    }
                    61 => {
                        let v = u16::from_le_bytes(input.get(pos..pos + 2)?.try_into().ok()?) as usize;
                        pos += 2;
                        v + 1
                    }
                    62 => {
                        let b = input.get(pos..pos + 3)?;
                        pos += 3;
                        (b[0] as usize | ((b[1] as usize) << 8) | ((b[2] as usize) << 16)) + 1
                    }
                    63 => {
                        let v = u32::from_le_bytes(input.get(pos..pos + 4)?.try_into().ok()?) as usize;
                        pos += 4;
                        v + 1
                    }
                    _ => return None,
                };
                out.extend_from_slice(input.get(pos..pos + len)?);
                pos += len;
            }
            1 => {
                let len = (((tag >> 2) & 0x07) as usize) + 4;
                let offset = ((((tag >> 5) & 0x07) as usize) << 8) | (*input.get(pos)? as usize);
                pos += 1;
                copy_backref(&mut out, offset, len)?;
            }
            2 => {
                let len = ((tag >> 2) as usize) + 1;
                let offset = u16::from_le_bytes(input.get(pos..pos + 2)?.try_into().ok()?) as usize;
                pos += 2;
                copy_backref(&mut out, offset, len)?;
            }
            3 => {
                let len = ((tag >> 2) as usize) + 1;
                let offset = u32::from_le_bytes(input.get(pos..pos + 4)?.try_into().ok()?) as usize;
                pos += 4;
                copy_backref(&mut out, offset, len)?;
            }
            _ => unreachable!(),
        }
    }
    if out.len() == expected_len {
        Some(out)
    } else {
        None
    }
}

fn copy_backref(out: &mut Vec<u8>, offset: usize, len: usize) -> Option<()> {
    if offset == 0 || offset > out.len() {
        return None;
    }
    for _ in 0..len {
        let b = out[out.len() - offset];
        out.push(b);
    }
    Some(())
}

fn read_sstable_block(file: &[u8], offset: usize, size: usize) -> Option<Vec<u8>> {
    let raw = file.get(offset..offset.checked_add(size)?)?;
    let comp_type = *file.get(offset + size)?;
    match comp_type {
        0 => Some(raw.to_vec()),
        1 => snappy_decompress(raw),
        _ => None,
    }
}

fn iter_sstable_block_entries(block: &[u8], mut cb: impl FnMut(&[u8], &[u8])) {
    if block.len() < 4 {
        return;
    }
    let num_restarts = u32::from_le_bytes(block[block.len() - 4..].try_into().unwrap()) as usize;
    let limit = match block.len().checked_sub(4 + num_restarts.saturating_mul(4)) {
        Some(l) => l,
        None => return,
    };
    let mut pos = 0usize;
    let mut prev_key: Vec<u8> = Vec::new();
    while pos < limit {
        let Some(shared) = read_varint(block, &mut pos).map(|v| v as usize) else {
            break;
        };
        let Some(non_shared) = read_varint(block, &mut pos).map(|v| v as usize) else {
            break;
        };
        let Some(val_len) = read_varint(block, &mut pos).map(|v| v as usize) else {
            break;
        };
        if shared > prev_key.len() || pos + non_shared + val_len > limit {
            break;
        }
        let mut key = prev_key[..shared].to_vec();
        key.extend_from_slice(&block[pos..pos + non_shared]);
        pos += non_shared;
        let val = &block[pos..pos + val_len];
        pos += val_len;
        cb(&key, val);
        prev_key = key;
    }
}

fn parse_ls_key(user_key: &[u8]) -> Option<String> {
    if !user_key.starts_with(b"_") {
        return None;
    }
    let sep = user_key.iter().position(|&b| b == 0)?;
    let rest = user_key.get(sep + 1..)?;
    let (&enc, payload) = rest.split_first()?;
    match enc {
        1 => std::str::from_utf8(payload).ok().map(|s| s.to_string()),
        0 => decode_utf16le(payload),
        _ => None,
    }
}

fn decode_ls_value(val: &[u8]) -> Option<String> {
    let (&enc, payload) = val.split_first()?;
    match enc {
        1 => Some(
            std::str::from_utf8(payload)
                .map(|s| s.to_string())
                .unwrap_or_else(|_| payload.iter().map(|&b| b as char).collect()),
        ),
        0 => decode_utf16le(payload),
        _ => None,
    }
}

fn decode_utf16le(bytes: &[u8]) -> Option<String> {
    if bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16(&units).ok()
}

fn record_kv(
    out: &mut HashMap<String, (u64, Option<String>)>,
    user_key: &[u8],
    seq: u64,
    is_put: bool,
    val: &[u8],
) {
    let Some(name) = parse_ls_key(user_key) else {
        return;
    };
    if name.is_empty() || name.starts_with("legacy-electron-storage-migrated") {
        return;
    }
    if let Some((prev_seq, _)) = out.get(&name) {
        if *prev_seq > seq {
            return;
        }
    }
    if is_put {
        if let Some(decoded) = decode_ls_value(val) {
            out.insert(name, (seq, Some(decoded)));
        }
    } else {
        out.insert(name, (seq, None));
    }
}

fn read_ldb_file(path: &Path, out: &mut HashMap<String, (u64, Option<String>)>) {
    let Ok(file) = fs::read(path) else {
        return;
    };
    if file.len() < 48 {
        return;
    }
    let footer = &file[file.len() - 48..];
    let magic = u64::from_le_bytes(footer[40..48].try_into().unwrap());
    if magic != SSTABLE_MAGIC {
        return;
    }
    let mut pos = 0;
    let _meta_off = read_varint(footer, &mut pos);
    let _meta_sz = read_varint(footer, &mut pos);
    let (Some(idx_off), Some(idx_sz)) = (read_varint(footer, &mut pos), read_varint(footer, &mut pos))
    else {
        return;
    };
    let Some(index_block) = read_sstable_block(&file, idx_off as usize, idx_sz as usize) else {
        return;
    };
    let mut handles: Vec<(usize, usize)> = Vec::new();
    iter_sstable_block_entries(&index_block, |_k, v| {
        let mut vp = 0;
        if let (Some(off), Some(sz)) = (read_varint(v, &mut vp), read_varint(v, &mut vp)) {
            handles.push((off as usize, sz as usize));
        }
    });
    for (off, sz) in handles {
        let Some(data_block) = read_sstable_block(&file, off, sz) else {
            continue;
        };
        iter_sstable_block_entries(&data_block, |ikey, val| {
            if ikey.len() < 8 {
                return;
            }
            let user_key = &ikey[..ikey.len() - 8];
            let tag = u64::from_le_bytes(ikey[ikey.len() - 8..].try_into().unwrap());
            let vtype = (tag & 0xff) as u8;
            let seq = tag >> 8;
            if vtype == 1 || vtype == 0 {
                record_kv(out, user_key, seq, vtype == 1, val);
            }
        });
    }
}

fn read_wal_file(path: &Path, out: &mut HashMap<String, (u64, Option<String>)>) {
    let Ok(data) = fs::read(path) else {
        return;
    };
    const BLOCK_SIZE: usize = 32768;
    let mut block_start = 0usize;
    let mut current: Vec<u8> = Vec::new();
    let mut in_fragment = false;

    while block_start < data.len() {
        let block_end = (block_start + BLOCK_SIZE).min(data.len());
        let mut pos = block_start;
        while pos + 7 <= block_end {
            let len = u16::from_le_bytes([data[pos + 4], data[pos + 5]]) as usize;
            let rtype = data[pos + 6];
            pos += 7;
            if rtype == 0 || pos + len > block_end {
                break;
            }
            let payload = &data[pos..pos + len];
            pos += len;
            match rtype {
                1 => {
                    parse_write_batch(payload, out);
                    in_fragment = false;
                    current.clear();
                }
                2 => {
                    current.clear();
                    current.extend_from_slice(payload);
                    in_fragment = true;
                }
                3 if in_fragment => current.extend_from_slice(payload),
                4 if in_fragment => {
                    current.extend_from_slice(payload);
                    parse_write_batch(&current, out);
                    in_fragment = false;
                    current.clear();
                }
                _ => {
                    in_fragment = false;
                    current.clear();
                }
            }
        }
        block_start += BLOCK_SIZE;
    }
}

fn parse_write_batch(batch: &[u8], out: &mut HashMap<String, (u64, Option<String>)>) {
    if batch.len() < 12 {
        return;
    }
    let mut seq = u64::from_le_bytes(batch[0..8].try_into().unwrap());
    let mut pos = 12usize;
    while pos < batch.len() {
        let vtype = batch[pos];
        pos += 1;
        let Some(klen) = read_varint(batch, &mut pos).map(|v| v as usize) else {
            break;
        };
        let Some(key) = batch.get(pos..pos + klen) else {
            break;
        };
        pos += klen;
        if vtype == 1 {
            let Some(vlen) = read_varint(batch, &mut pos).map(|v| v as usize) else {
                break;
            };
            let Some(val) = batch.get(pos..pos + vlen) else {
                break;
            };
            pos += vlen;
            record_kv(out, key, seq, true, val);
        } else if vtype == 0 {
            record_kv(out, key, seq, false, &[]);
        } else {
            break;
        }
        seq = seq.saturating_add(1);
    }
}

pub fn read_legacy_local_storage(legacy_dirs: &[std::path::PathBuf]) -> HashMap<String, String> {
    let mut merged: HashMap<String, (u64, Option<String>)> = HashMap::new();
    for dir in legacy_dirs {
        let ldb_dir = dir.join("Local Storage").join("leveldb");
        let Ok(entries) = fs::read_dir(&ldb_dir) else {
            continue;
        };
        let mut files: Vec<std::path::PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                matches!(
                    p.extension().and_then(|s| s.to_str()),
                    Some("ldb") | Some("log")
                )
            })
            .collect();
        files.sort();
        for path in files {
            match path.extension().and_then(|s| s.to_str()) {
                Some("ldb") => read_ldb_file(&path, &mut merged),
                Some("log") => read_wal_file(&path, &mut merged),
                _ => {}
            }
        }
        if !merged.is_empty() {
            break;
        }
    }
    merged
        .into_iter()
        .filter_map(|(k, (_, v))| v.map(|val| (k, val)))
        .collect()
}
