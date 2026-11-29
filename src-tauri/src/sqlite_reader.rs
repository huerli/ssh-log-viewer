use rusqlite::{types::ValueRef, Connection, OpenFlags};
use serde_json::{json, Map, Value};
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

const SQLITE_HEADER: &[u8; 16] = b"SQLite format 3\0";

pub fn is_sqlite_file(file: &Path) -> bool {
    let Ok(mut f) = File::open(file) else {
        return false;
    };
    let mut head = [0u8; 16];
    if f.read_exact(&mut head).is_err() {
        return false;
    }
    &head == SQLITE_HEADER
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

pub fn read_sqlite(
    file: &Path,
    table: Option<&str>,
    offset: i64,
    search: Option<&Value>,
) -> Result<Value, String> {
    if !(0..=1_000_000_000).contains(&offset) {
        return Err("无效分页位置".to_string());
    }
    let conn = Connection::open_with_flags(
        file,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("无法打开 SQLite 数据库: {e}"))?;

    let _ = conn.busy_timeout(Duration::from_millis(1000));
    conn.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")
        .map_err(|e| format!("配置只读 SQLite 失败: {e}"))?;

    // Set up a 10-second interrupt watchdog
    let handle = conn.get_interrupt_handle();
    let done = Arc::new(AtomicBool::new(false));
    let done_clone = Arc::clone(&done);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(10));
        if !done_clone.load(Ordering::Relaxed) {
            handle.interrupt();
        }
    });

    let result = (|| -> Result<Value, String> {
        let mut stmt = conn
            .prepare(
                "SELECT name, type, sql FROM sqlite_schema WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .map_err(|e| map_sqlite_err(e))?;
        let tables: Vec<Value> = stmt
            .query_map([], |row| {
                let name: String = row.get(0)?;
                let kind: String = row.get(1)?;
                let sql: Option<String> = row.get(2)?;
                Ok(json!({ "name": name, "type": kind, "sql": sql }))
            })
            .map_err(map_sqlite_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_sqlite_err)?;

        let Some(table_name) = table else {
            return Ok(json!({ "tables": tables }));
        };
        if !tables
            .iter()
            .any(|t| t.get("name").and_then(|v| v.as_str()) == Some(table_name))
        {
            return Err("请选择数据库中的表或视图".to_string());
        }

        let mut col_stmt = conn
            .prepare("SELECT name, type, \"notnull\", dflt_value, pk FROM pragma_table_info(?)")
            .map_err(map_sqlite_err)?;
        let columns: Vec<Value> = col_stmt
            .query_map([table_name], |row| {
                let name: String = row.get(0)?;
                let col_type: String = row.get(1)?;
                let notnull: i64 = row.get(2)?;
                let dflt: Option<String> = row.get(3)?;
                let pk: i64 = row.get(4)?;
                Ok(json!({
                    "name": name,
                    "type": col_type,
                    "notnull": notnull,
                    "dflt_value": dflt,
                    "pk": pk,
                }))
            })
            .map_err(map_sqlite_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_sqlite_err)?;

        let mut field = "";
        let mut mode = "contains";
        let mut query = "";
        if let Some(s) = search {
            if !s.is_null() {
                if !s.is_object() {
                    return Err("搜索参数无效".to_string());
                }
                if let Some(q) = s.get("query") {
                    if !q.is_null() {
                        let qs = q
                            .as_str()
                            .ok_or_else(|| "搜索内容不得超过 2048 字符".to_string())?;
                        if qs.chars().count() > 2048 {
                            return Err("搜索内容不得超过 2048 字符".to_string());
                        }
                        query = qs;
                    }
                }
                if let Some(f) = s.get("field").and_then(|v| v.as_str()) {
                    field = f;
                }
                if let Some(m) = s.get("mode").and_then(|v| v.as_str()) {
                    if !m.is_empty() {
                        mode = m;
                    }
                }
            }
        }

        let col_names: Vec<String> = columns
            .iter()
            .filter_map(|c| c.get("name").and_then(|v| v.as_str()).map(String::from))
            .collect();
        if !field.is_empty() && !col_names.iter().any(|n| n == field) {
            return Err("无效搜索字段".to_string());
        }
        if mode != "contains" && mode != "exact" {
            return Err("无效搜索方式".to_string());
        }

        let target_fields: Vec<&String> = if !field.is_empty() {
            col_names.iter().filter(|n| n.as_str() == field).collect()
        } else {
            col_names.iter().collect()
        };

        let mut terms: Vec<String> = Vec::new();
        if !query.is_empty() {
            for cname in &target_fields {
                let qn = quote_ident(cname);
                let expr = format!(
                    "CASE WHEN typeof({qn}) = 'blob' THEN hex({qn}) ELSE CAST({qn} AS TEXT) END"
                );
                if mode == "exact" {
                    terms.push(format!("{expr} = ? COLLATE NOCASE"));
                } else {
                    terms.push(format!("instr(lower({expr}), lower(?)) > 0"));
                }
            }
        }
        let where_clause = if terms.is_empty() {
            String::new()
        } else {
            format!(" WHERE ({})", terms.join(" OR "))
        };
        let qtable = quote_ident(table_name);
        let query_params: Vec<&dyn rusqlite::ToSql> =
            (0..terms.len()).map(|_| &query as &dyn rusqlite::ToSql).collect();

        let total: i64 = conn
            .query_row(
                &format!("SELECT count(*) AS total FROM {qtable}{where_clause}"),
                query_params.as_slice(),
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;

        let mut data_params: Vec<&dyn rusqlite::ToSql> =
            (0..terms.len()).map(|_| &query as &dyn rusqlite::ToSql).collect();
        data_params.push(&offset);

        let mut data_stmt = conn
            .prepare(&format!(
                "SELECT * FROM {qtable}{where_clause} LIMIT 101 OFFSET ?"
            ))
            .map_err(map_sqlite_err)?;
        let out_col_names: Vec<String> = data_stmt
            .column_names()
            .into_iter()
            .map(String::from)
            .collect();

        let raw_rows: Vec<Value> = data_stmt
            .query_map(data_params.as_slice(), |row| {
                let mut obj = Map::new();
                for (idx, cname) in out_col_names.iter().enumerate() {
                    let val = match row.get_ref(idx)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(i) => Value::String(i.to_string()),
                        ValueRef::Real(r) => json!(r),
                        ValueRef::Text(t) => {
                            let s = String::from_utf8_lossy(t);
                            if s.chars().count() > 4096 {
                                let truncated: String = s.chars().take(4096).collect();
                                Value::String(format!("{truncated}… [显示截断]"))
                            } else {
                                Value::String(s.into_owned())
                            }
                        }
                        ValueRef::Blob(b) => {
                            let take = b.len().min(256);
                            let hex_str = hex::encode(&b[..take]);
                            let ellipsis = if b.len() > 256 { "…" } else { "" };
                            Value::String(format!("BLOB ({} B): {hex_str}{ellipsis}", b.len()))
                        }
                    };
                    obj.insert(cname.clone(), val);
                }
                Ok(Value::Object(obj))
            })
            .map_err(map_sqlite_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(map_sqlite_err)?;

        let has_more = raw_rows.len() > 100;
        let rows: Vec<Value> = raw_rows.into_iter().take(100).collect();

        Ok(json!({
            "tables": tables,
            "columns": columns,
            "rows": rows,
            "hasMore": has_more,
            "offset": offset,
            "total": total,
        }))
    })();

    done.store(true, Ordering::Relaxed);
    result
}

fn map_sqlite_err(err: rusqlite::Error) -> String {
    if matches!(
        err,
        rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error {
                code: rusqlite::ErrorCode::OperationInterrupted,
                ..
            },
            _
        )
    ) {
        "读取超过 10 秒，请选择较小的表或较前的页码".to_string()
    } else {
        format!("SQLite 读取失败: {err}")
    }
}
