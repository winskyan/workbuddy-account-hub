//! 跨账号「复制跟随」（v0.7.27）
//!
//! 语义（本人明确要求）：复制不是转移——源账号的数据一行不动，目标账号拿到一份
//! 带新 id 的独立副本，两个号互不影响。复制范围：
//!   - sessions 行（全列）、session_usage、spaces（分组）、
//!   - automations（定时任务，owner=目标账号）、automation_runtime_state、
//!   - 完整对话正文：projects/<enc-cwd>/<sid>.jsonl（含工具调用）、
//!     <sid>.acp-session.json、<sid>.file-rollback.ndjson、<sid>/tool-results/、
//!     file-history/<sid>/、artifact-index/<sid>.json、space-history/conversations/<sid>.json
//!
//! 去重（本人要求「自动去重」）：hub_copy_map 记录 origin_id → 各账号的 copy_id。
//! 来回切换 A→B→A→B 时，目标账号若已持有该 origin 的副本（或本身就是原始 owner），
//! 直接跳过，不会越滚越多。
//!
//! 所有写操作前先整库备份；db 路径与 WorkBuddy home 均可注入，测试只跑临时目录。

use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use rusqlite::{params, Connection};

const MAP_TABLE: &str = "hub_copy_map";

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn ts_tag() -> String {
    // 与 lib.rs chrono_now 同风格，本地独立实现避免跨模块私有依赖
    let secs = now_ms() / 1000;
    // YYYYMMDD-HHMMSS 用 UTC 近似即可（仅用于备份文件名去重）
    let s = secs;
    let days = s.div_euclid(86400);
    let rem = s.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!("{:04}{:02}{:02}-{:02}{:02}{:02}", y, m, d, rem / 3600, (rem % 3600) / 60, rem % 60)
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    // Howard Hinnant 的 civil_from_days 算法
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m, d)
}

fn db_has_table(conn: &Connection, table: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
        [table],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

fn table_columns(conn: &Connection, table: &str) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|e| format!("读取 {table} 列失败: {e}"))?;
    let cols: Vec<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(|e| format!("解析 {table} 列失败: {e}"))?
        .filter_map(|r| r.ok())
        .collect();
    if cols.is_empty() {
        return Err(format!("{table} 表不存在或无列"));
    }
    Ok(cols)
}

fn ensure_map(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS {MAP_TABLE} (
            kind TEXT NOT NULL,
            origin_id TEXT NOT NULL,
            copy_id TEXT NOT NULL,
            from_uid TEXT NOT NULL,
            to_uid TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            PRIMARY KEY (kind, origin_id, to_uid)
         );
         CREATE INDEX IF NOT EXISTS idx_hub_copy_map_copy ON {MAP_TABLE}(kind, copy_id);"
    ))
    .map_err(|e| format!("创建复制去重表失败: {e}"))
}

/// 追溯一行副本的原始 id（防止副本被再次当作源复制出去）。链式最多追 8 层。
fn origin_of(conn: &Connection, kind: &str, id: &str) -> String {
    let mut cur = id.to_string();
    for _ in 0..8 {
        let next: Option<String> = conn
            .query_row(
                &format!("SELECT origin_id FROM {MAP_TABLE} WHERE kind=?1 AND copy_id=?2 LIMIT 1"),
                params![kind, cur],
                |r| r.get(0),
            )
            .ok();
        match next {
            Some(o) if o != cur => cur = o,
            _ => break,
        }
    }
    cur
}

fn already_recorded(conn: &Connection, kind: &str, origin: &str, to_uid: &str) -> bool {
    conn.query_row(
        &format!("SELECT COUNT(*) FROM {MAP_TABLE} WHERE kind=?1 AND origin_id=?2 AND to_uid=?3"),
        params![kind, origin, to_uid],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

fn owns_original(conn: &Connection, kind: &str, origin: &str, to_uid: &str) -> bool {
    let (table, owner_col) = match kind {
        "session" => ("sessions", "user_id"),
        "automation" => ("automations", "owner_user_id"),
        _ => return false,
    };
    if !db_has_table(conn, table) {
        return false;
    }
    conn.query_row(
        &format!("SELECT COUNT(*) FROM {table} WHERE id=?1 AND {owner_col}=?2"),
        params![origin, to_uid],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

fn record_copy(conn: &Connection, kind: &str, origin: &str, copy_id: &str, from_uid: &str, to_uid: &str) -> Result<(), String> {
    conn.execute(
        &format!("INSERT OR REPLACE INTO {MAP_TABLE}(kind,origin_id,copy_id,from_uid,to_uid,created_at) VALUES(?1,?2,?3,?4,?5,?6)"),
        params![kind, origin, copy_id, from_uid, to_uid, now_ms()],
    )
    .map_err(|e| format!("记录复制映射失败: {e}"))?;
    Ok(())
}

fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// 整行复制：读源行全列 → 用覆盖列替换 id / owner / space_id → 插入新行。
fn clone_row(
    conn: &Connection,
    table: &str,
    cols: &[String],
    src_id: &str,
    overrides: &[(&str, rusqlite::types::Value)],
) -> Result<(), String> {
    use rusqlite::types::Value;
    let sql = format!("SELECT {} FROM {table} WHERE id=?1", cols.join(", "));
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("读取源行失败: {e}"))?;
    let row = stmt
        .query_map([src_id], |r| {
            (0..cols.len())
                .map(|i| r.get_ref(i).map(|v| v.into()))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(|e| format!("查询源行失败: {e}"))?
        .next()
        .ok_or_else(|| format!("源行 {src_id} 不存在"))?
        .map_err(|e| format!("读取源行值失败: {e}"))?;
    drop(stmt);

    let mut values: Vec<Value> = row;
    for (name, val) in overrides {
        if let Some(pos) = cols.iter().position(|c| c == name) {
            values[pos] = val.clone();
        }
    }
    let placeholders = vec!["?"; cols.len()].join(", ");
    let sql = format!("INSERT INTO {table} ({}) VALUES ({})", cols.join(", "), placeholders);
    let mut stmt = conn.prepare(&sql).map_err(|e| format!("准备插入失败: {e}"))?;
    stmt.execute(rusqlite::params_from_iter(values.iter()))
        .map_err(|e| format!("插入副本失败: {e}"))?;
    Ok(())
}

/// 找到某会话 id 对应的所有正文文件（跨 projects 子目录扫描，避免编码规则猜测）。
fn session_files(wb_home: &Path, sid: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let projects = wb_home.join("projects");
    if let Ok(rd) = std::fs::read_dir(&projects) {
        for d in rd.flatten() {
            if !d.path().is_dir() { continue; }
            for name in [
                format!("{sid}.jsonl"),
                format!("{sid}.acp-session.json"),
                format!("{sid}.file-rollback.ndjson"),
            ] {
                let p = d.path().join(&name);
                if p.exists() { out.push(p); }
            }
            let dir = d.path().join(sid); // tool-results/ 所在目录
            if dir.is_dir() { out.push(dir); }
        }
    }
    for p in [
        wb_home.join("artifact-index").join(format!("{sid}.json")),
        wb_home.join("space-history").join("conversations").join(format!("{sid}.json")),
        wb_home.join("file-history").join(sid),
    ] {
        if p.exists() { out.push(p); }
    }
    out
}

fn rewrite_copy(src: &Path, dst: &Path, old: &str, new: &str) -> std::io::Result<()> {
    let text = std::fs::read_to_string(src)?;
    let replaced = text.replace(old, new);
    std::fs::write(dst, replaced)
}

fn copy_tree_rewrite(src: &Path, dst: &Path, old: &str, new: &str) -> std::io::Result<usize> {
    let mut n = 0usize;
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let from = e.path();
        let name = e.file_name().to_string_lossy().replace(old, new);
        let to = dst.join(name);
        if from.is_dir() {
            n += copy_tree_rewrite(&from, &to, old, new)?;
        } else {
            // 文本类做 id 重写；二进制（图片等）直接复制
            let is_text = matches!(
                from.extension().and_then(|s| s.to_str()),
                Some("json") | Some("jsonl") | Some("ndjson") | Some("txt") | Some("md")
            );
            if is_text && rewrite_copy(&from, &to, old, new).is_ok() {
                n += 1;
            } else {
                std::fs::copy(&from, &to)?;
                n += 1;
            }
        }
    }
    Ok(n)
}

/// 复制一个账号的会话+正文+分组+任务到另一个账号（源不动）。返回统计。
pub fn copy_account_data_in_db(
    db: &Path,
    wb_home: &Path,
    from_uid: &str,
    to_uid: &str,
) -> Result<Value, String> {
    if from_uid == to_uid || from_uid.is_empty() || to_uid.is_empty() {
        return Ok(json!({ "ok": true, "noop": true, "sessions": 0, "bodies": 0, "automations": 0, "spaces": 0 }));
    }
    if !db.exists() {
        return Ok(json!({ "ok": true, "noop": true, "reason": "no_workbuddy_db", "sessions": 0, "bodies": 0, "automations": 0, "spaces": 0 }));
    }

    // 动库前整库备份（失败即中止，没备份不留后悔药）
    let backup = db.with_extension(format!("follow-backup.{}", ts_tag()));
    std::fs::copy(db, &backup).map_err(|e| format!("备份 workbuddy.db 失败（已中止）: {e}"))?;

    let conn = Connection::open(db).map_err(|e| format!("打开 workbuddy.db 失败: {e}"))?;
    let _ = conn.execute("PRAGMA busy_timeout=8000", []);
    ensure_map(&conn)?;

    if !db_has_table(&conn, "sessions") {
        return Ok(json!({ "ok": true, "noop": true, "reason": "no_sessions_table", "sessions": 0, "bodies": 0, "automations": 0, "spaces": 0 }));
    }

    let sess_cols = table_columns(&conn, "sessions")?;
    let auto_cols = if db_has_table(&conn, "automations") {
        table_columns(&conn, "automations").ok()
    } else { None };
    let has_spaces = db_has_table(&conn, "spaces");
    let space_cols = if has_spaces { table_columns(&conn, "spaces").ok() } else { None };
    let has_usage = db_has_table(&conn, "session_usage");
    let has_rt = db_has_table(&conn, "automation_runtime_state");

    // ── 1) 分组：源账号的活跃分组复制到目标（按目标同名去重），建立 old→new 映射 ──
    let mut space_map: HashMap<String, String> = HashMap::new();
    let mut spaces_copied = 0i64;
    if let (true, Some(cols)) = (has_spaces, &space_cols) {
        let names: Vec<(String, String)> = conn
            .prepare(
                "SELECT id, COALESCE(name,'') FROM spaces WHERE user_id=?1 AND (deleted_at IS NULL OR deleted_at=-1)",
            )
            .ok()
            .and_then(|mut st| {
                st.query_map([from_uid], |r| Ok((r.get(0)?, r.get(1)?)))
                    .ok()
                    .map(|it| it.filter_map(|x| x.ok()).collect())
            })
            .unwrap_or_default();
        for (old_id, name) in names {
            let origin = origin_of(&conn, "space", &old_id);
            // 目标已有同名活跃分组 → 复用其 id（会话指过去即可）
            let existing: Option<String> = conn
                .query_row(
                    "SELECT id FROM spaces WHERE user_id=?1 AND COALESCE(name,'')=?2 AND (deleted_at IS NULL OR deleted_at=-1) LIMIT 1",
                    params![to_uid, name],
                    |r| r.get(0),
                )
                .ok();
            if let Some(id) = existing {
                space_map.insert(old_id, id);
                continue;
            }
            if already_recorded(&conn, "space", &origin, to_uid) {
                let mapped: Option<String> = conn
                    .query_row(
                        &format!("SELECT copy_id FROM {MAP_TABLE} WHERE kind='space' AND origin_id=?1 AND to_uid=?2"),
                        params![origin, to_uid], |r| r.get(0),
                    ).ok();
                if let Some(id) = mapped { space_map.insert(old_id, id); }
                continue;
            }
            let new_sid = new_id();
            match clone_row(&conn, "spaces", cols, &old_id, &[
                ("id", rusqlite::types::Value::Text(new_sid.clone())),
                ("user_id", rusqlite::types::Value::Text(to_uid.to_string())),
            ]) {
                Ok(_) => {
                    record_copy(&conn, "space", &origin, &new_sid, from_uid, to_uid)?;
                    space_map.insert(old_id, new_sid);
                    spaces_copied += 1;
                }
                Err(e) => {
                    // 分组复制失败不致命（正文/会话更重要）
                    let _ = e;
                }
            }
        }
    }

    // ── 2) 定时任务：源账号任务复制到目标（按目标同名去重，owner=目标）──
    let mut automations_copied = 0i64;
    let mut automations_skipped = 0i64;
    if let Some(cols) = &auto_cols {
        let names: Vec<String> = {
            let mut st = conn.prepare("SELECT COALESCE(name,'') FROM automations WHERE owner_user_id=?1 AND deleted_at IS NULL")
                .map_err(|e| format!("读取源任务失败: {e}"))?;
            st.query_map([from_uid], |r| r.get::<_, String>(0))
                .map(|it| it.filter_map(|x| x.ok()).collect())
                .unwrap_or_default()
        };
        for name in names {
            let src_id: Option<String> = conn
                .query_row(
                    "SELECT id FROM automations WHERE owner_user_id=?1 AND COALESCE(name,'')=?2 AND deleted_at IS NULL LIMIT 1",
                    params![from_uid, name], |r| r.get(0),
                ).ok();
            let Some(src_id) = src_id else { continue };
            let dup = conn
                .query_row(
                    "SELECT COUNT(*) FROM automations WHERE owner_user_id=?1 AND COALESCE(name,'')=?2 AND deleted_at IS NULL",
                    params![to_uid, name], |r| r.get::<_, i64>(0),
                )
                .unwrap_or(0) > 0;
            if dup {
                automations_skipped += 1;
                continue;
            }
            let new_aid = new_id();
            clone_row(&conn, "automations", cols, &src_id, &[
                ("id", rusqlite::types::Value::Text(new_aid.clone())),
                ("owner_user_id", rusqlite::types::Value::Text(to_uid.to_string())),
            ])?;
            // runtime state 一并复制，避免调度状态错乱；running 强制清零防止误并发
            if has_rt && db_has_table(&conn, "automation_runtime_state") {
                if let Ok(rt_cols) = table_columns(&conn, "automation_runtime_state") {
                    let rt_row: Option<Vec<rusqlite::types::Value>> = conn
                        .query_row(
                            &format!("SELECT {} FROM automation_runtime_state WHERE automation_id=?1 LIMIT 1", rt_cols.join(", ")),
                            [&src_id],
                            |r| (0..rt_cols.len()).map(|i| r.get_ref(i).map(|v| v.into())).collect(),
                        )
                        .ok();
                    if let Some(mut vals) = rt_row {
                        if let Some(p) = rt_cols.iter().position(|c| c == "automation_id") {
                            vals[p] = rusqlite::types::Value::Text(new_aid.clone());
                        }
                        if let Some(p) = rt_cols.iter().position(|c| c == "running") {
                            vals[p] = rusqlite::types::Value::Integer(0);
                        }
                        let ph = vec!["?"; rt_cols.len()].join(", ");
                        let sql = format!("INSERT OR REPLACE INTO automation_runtime_state ({}) VALUES ({})", rt_cols.join(", "), ph);
                        let _ = conn.execute(&sql, rusqlite::params_from_iter(vals.iter()));
                    }
                }
            }
            record_copy(&conn, "automation", &origin_of(&conn, "automation", &src_id), &new_aid, from_uid, to_uid)?;
            automations_copied += 1;
        }
    }

    // ── 3) 会话 + 正文：源账号会话复制到目标，去重后逐条复制正文文件 ──
    let src_sessions: Vec<(String, Option<String>)> = {
        let mut st = conn.prepare("SELECT id, space_id FROM sessions WHERE user_id=?1")
            .map_err(|e| format!("读取源会话失败: {e}"))?;
        st.query_map([from_uid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)))
            .map(|it| it.filter_map(|x| x.ok()).collect())
            .unwrap_or_default()
    };

    let mut sessions_copied = 0i64;
    let mut sessions_skipped = 0i64;
    let mut bodies_copied = 0i64;
    for (old_sid, old_space) in src_sessions {
        let origin = origin_of(&conn, "session", &old_sid);
        if owns_original(&conn, "session", &origin, to_uid)
            || already_recorded(&conn, "session", &origin, to_uid)
        {
            sessions_skipped += 1;
            continue;
        }
        let new_sid = new_id();
        let mut overrides: Vec<(&str, rusqlite::types::Value)> = vec![
            ("id", rusqlite::types::Value::Text(new_sid.clone())),
            ("user_id", rusqlite::types::Value::Text(to_uid.to_string())),
        ];
        if let Some(old_sp) = &old_space {
            if let Some(new_sp) = space_map.get(old_sp) {
                overrides.push(("space_id", rusqlite::types::Value::Text(new_sp.clone())));
            }
        }
        clone_row(&conn, "sessions", &sess_cols, &old_sid, &overrides)?;
        record_copy(&conn, "session", &origin, &new_sid, from_uid, to_uid)?;
        sessions_copied += 1;

        // usage 跟随
        if has_usage && db_has_table(&conn, "session_usage") {
            if let Ok(ucols) = table_columns(&conn, "session_usage") {
                let row: Option<Vec<rusqlite::types::Value>> = conn
                    .query_row(
                        &format!("SELECT {} FROM session_usage WHERE session_id=?1 LIMIT 1", ucols.join(", ")),
                        [&old_sid],
                        |r| (0..ucols.len()).map(|i| r.get_ref(i).map(|v| v.into())).collect(),
                    )
                    .ok();
                if let Some(mut vals) = row {
                    if let Some(p) = ucols.iter().position(|c| c == "session_id") {
                        vals[p] = rusqlite::types::Value::Text(new_sid.clone());
                    }
                    let ph = vec!["?"; ucols.len()].join(", ");
                    let sql = format!("INSERT OR REPLACE INTO session_usage ({}) VALUES ({})", ucols.join(", "), ph);
                    let _ = conn.execute(&sql, rusqlite::params_from_iter(vals.iter()));
                }
            }
        }

        // 完整正文文件复制（含 id 重写）
        for src in session_files(wb_home, &old_sid) {
            let name = src.file_name().and_then(|s| s.to_str()).unwrap_or("");
            let new_name = name.replace(&old_sid, &new_sid);
            let dst = src.with_file_name(&new_name);
            if dst.exists() { continue; }
            let res = if src.is_dir() {
                copy_tree_rewrite(&src, &dst, &old_sid, &new_sid)
            } else {
                rewrite_copy(&src, &dst, &old_sid, &new_sid).map(|_| 1)
            };
            if let Ok(n) = res {
                bodies_copied += n as i64;
            }
        }
    }

    Ok(json!({
        "ok": true,
        "sessions": sessions_copied,
        "skipped_sessions": sessions_skipped,
        "bodies": bodies_copied,
        "spaces": spaces_copied,
        "automations": automations_copied,
        "skipped_automations": automations_skipped,
        "backup": backup.to_string_lossy(),
    }))
}

/// 自动路径版本（供切换链路调用）。
pub fn copy_account_data_auto(from_uid: &str, to_uid: &str) -> Result<Value, String> {
    let db = crate::workbuddy_db_path_pub()
        .ok_or_else(|| "未找到 workbuddy.db".to_string())?;
    copy_account_data_in_db(&db, &crate::workbuddy_home(), from_uid, to_uid)
}

/// 账号键版本（供手动「复制会话」按钮调用），key 可能是 `<uid>@<eid>`，取纯 uid。
pub fn copy_account_data_by_key(from_key: &str, to_key: &str) -> Result<Value, String> {
    let (from, _) = crate::parse_key(from_key);
    let (to, _) = crate::parse_key(to_key);
    copy_account_data_auto(from, to)
}
