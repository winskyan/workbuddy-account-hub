//! 跨账号「复制跟随」（v0.7.27；v0.7.29 修复任务状态/工程归属/会话标签；v0.7.30 单一工程+任务去重同步）
//!
//! 语义（本人明确要求）：复制不是转移——源账号的数据一行不动，目标账号拿到一份
//! 带新 id 的独立副本，两个号互不影响。复制范围：
//!   - sessions 行（全列）、session_usage、spaces（分组 + space_folders + space_library_folders）、
//!   - automations（定时任务，owner=目标账号）、automation_runtime_state、
//!   - 完整对话正文：projects/<enc-cwd>/<sid>.jsonl（含工具调用）、
//!     <sid>.acp-session.json、<sid>.file-rollback.ndjson、<sid>/tool-results/、
//!     file-history/<sid>/、artifact-index/<sid>.json、space-history/conversations/<sid>.json
//!
//! v0.7.29 修复（实测 5.13.2 切号后「任务全关闭」「任务在工程外面」）：
//!   1. 定时任务源行同名多条历史记录时，旧实现 `LIMIT 1` 取到的是 PAUSED 旧行 →
//!      副本全 PAUSED、`next_run_at=NULL`，客户端调度器根本不排它。现在按
//!      ACTIVE > 有 next_run_at > 最近更新 选源行，已存在的副本也会按源状态
//!      「只升不降」同步（ACTIVE + 补 next_run_at）。
//!   2. 任务 `space_id` 复制时全为 NULL，且一次性回填门控 `migration_meta` 已跑过 →
//!      客户端侧栏把任务归到工程外。现在复制后按 `cwds[0]` 回填目标账号同路径工程。
//!   3. 复制分组只克隆 spaces 行，未复制 `space_folders`（客户端 listFolders 按
//!      space_id 内联查询，缺行 = 工程目录路由缺失）；同名复用也不比较路径。
//!      现在精确按「同名 + 同路径」复用，并补复制 space_folders / space_library_folders。
//!   4. 会话 `session_settings.conversationTags.automationId`（及 subRunId 前缀）
//!      仍是源账号 automation id → 客户端按 automationId 聚合时找不到目标副本。
//!      现在用 automation old→new 映射（无映射时按任务名回退）重写。
//!   5. 目标账号名下若有会话仍指向「别人账号的工程」(`space_id` 不属于自己)，
//!      客户端工程列表只查自己的 spaces → 这些会话落到工程外。现在复制尾部做归位：
//!      按源工程同名/同路径找到目标账号自己的工程后重定向。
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

fn mapped_copy(conn: &Connection, kind: &str, origin: &str, to_uid: &str) -> Option<String> {
    conn.query_row(
        &format!("SELECT copy_id FROM {MAP_TABLE} WHERE kind=?1 AND origin_id=?2 AND to_uid=?3"),
        params![kind, origin, to_uid],
        |r| r.get(0),
    )
    .ok()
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

/// 路径归一化：去空白、统一 `/`、去尾斜杠、小写（Windows 路径大小写不敏感）。
fn path_key(p: &str) -> String {
    p.trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}

fn non_empty(p: Option<&str>) -> Option<String> {
    p.map(path_key).filter(|s| !s.is_empty())
}

fn active_space_exists(conn: &Connection, uid: &str, id: &str) -> bool {
    if !db_has_table(conn, "spaces") {
        return false;
    }
    conn.query_row(
        "SELECT COUNT(*) FROM spaces WHERE id=?1 AND user_id=?2 AND (deleted_at IS NULL OR deleted_at=-1)",
        params![id, uid],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

#[derive(Clone)]
struct SpaceRow {
    id: String,
    name: String,
    primary: Option<String>,
    create: Option<String>,
}

fn load_spaces(conn: &Connection, uid: Option<&str>) -> Vec<SpaceRow> {
    if !db_has_table(conn, "spaces") {
        return Vec::new();
    }
    let sql: &str = match uid {
        Some(_) => "SELECT id, COALESCE(name,''), primary_folder_path, create_folder_path FROM spaces WHERE user_id=?1 AND (deleted_at IS NULL OR deleted_at=-1) ORDER BY rowid",
        None => "SELECT id, COALESCE(name,''), primary_folder_path, create_folder_path FROM spaces WHERE (deleted_at IS NULL OR deleted_at=-1) ORDER BY rowid",
    };
    let Ok(st) = conn.prepare(sql) else { return Vec::new() };
    let mut st = st;
    let mapper = |r: &rusqlite::Row| -> rusqlite::Result<SpaceRow> {
        Ok(SpaceRow {
            id: r.get(0)?,
            name: r.get(1)?,
            primary: r.get(2)?,
            create: r.get(3)?,
        })
    };
    let rows: Vec<SpaceRow> = if let Some(u) = uid {
        st.query_map([u], mapper)
            .map(|it| it.filter_map(|x| x.ok()).collect())
            .unwrap_or_default()
    } else {
        st.query_map([], mapper)
            .map(|it| it.filter_map(|x| x.ok()).collect())
            .unwrap_or_default()
    };
    rows
}

/// 在目标账号自己的活跃工程里找「同名且同路径」的那个；路径不同则不误复用。
fn find_target_space(
    conn: &Connection,
    to_uid: &str,
    name: &str,
    primary: Option<&str>,
    create: Option<&str>,
) -> Option<String> {
    let rows: Vec<SpaceRow> = load_spaces(conn, Some(to_uid))
        .into_iter()
        .filter(|s| s.name == name)
        .collect();
    if rows.is_empty() {
        return None;
    }
    let want_p = non_empty(primary);
    let want_c = non_empty(create);
    // 1) 名称 + 主路径 + 创建路径都一致
    for s in &rows {
        if non_empty(s.primary.as_deref()) == want_p && non_empty(s.create.as_deref()) == want_c {
            return Some(s.id.clone());
        }
    }
    // 2) 主路径（或创建路径）指向同一个目录
    for s in &rows {
        let hp = non_empty(s.primary.as_deref());
        let hc = non_empty(s.create.as_deref());
        if want_p.is_some() && (hp == want_p || hc == want_p) {
            return Some(s.id.clone());
        }
        if want_c.is_some() && (hc == want_c || hp == want_c) {
            return Some(s.id.clone());
        }
    }
    // 3) 源工程没有任何路径信息：同名目标唯一时才复用，避免把不同工程混在一起
    if want_p.is_none() && want_c.is_none() {
        let pathless: Vec<&SpaceRow> = rows
            .iter()
            .filter(|s| non_empty(s.primary.as_deref()).is_none() && non_empty(s.create.as_deref()).is_none())
            .collect();
        if pathless.len() == 1 {
            return Some(pathless[0].id.clone());
        }
        if rows.len() == 1 {
            return Some(rows[0].id.clone());
        }
    }
    None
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

/// 把源分组（或源行）的 `space_folders` 复制到目标分组；目标已有则不重复。
fn ensure_space_folders(conn: &Connection, old_sid: &str, new_sid: &str) -> usize {
    if !db_has_table(conn, "space_folders") || old_sid == new_sid {
        return 0;
    }
    let has: i64 = conn
        .query_row("SELECT COUNT(*) FROM space_folders WHERE space_id=?1", [new_sid], |r| r.get(0))
        .unwrap_or(0);
    if has > 0 {
        return 0;
    }
    let Ok(cols) = table_columns(conn, "space_folders") else { return 0 };
    let sql = format!("SELECT {} FROM space_folders WHERE space_id=?1", cols.join(", "));
    let rows: Vec<Vec<rusqlite::types::Value>> = {
        let Ok(mut st) = conn.prepare(&sql) else { return 0 };
        let it = st.query_map([old_sid], |r| {
            (0..cols.len())
                .map(|i| r.get_ref(i).map(|v| v.into()))
                .collect::<Result<Vec<_>, _>>()
        });
        match it {
            Ok(it) => it.filter_map(|x| x.ok()).collect(),
            Err(_) => return 0,
        }
    };
    let mut n = 0usize;
    for mut vals in rows {
        if let Some(p) = cols.iter().position(|c| c == "space_id") {
            vals[p] = rusqlite::types::Value::Text(new_sid.to_string());
        }
        let ph = vec!["?"; cols.len()].join(", ");
        let ins = format!("INSERT OR IGNORE INTO space_folders ({}) VALUES ({})", cols.join(", "), ph);
        if conn.execute(&ins, rusqlite::params_from_iter(vals.iter())).is_ok() {
            n += 1;
        }
    }
    n
}

/// 复制 `space_library_folders`（云端库目录关联），`space_id`/`library_space_id` 按映射改写。
fn ensure_space_library_folders(
    conn: &Connection,
    old_sid: &str,
    new_sid: &str,
    space_map: &HashMap<String, String>,
) -> usize {
    if !db_has_table(conn, "space_library_folders") || old_sid == new_sid {
        return 0;
    }
    let has: i64 = conn
        .query_row("SELECT COUNT(*) FROM space_library_folders WHERE space_id=?1", [new_sid], |r| r.get(0))
        .unwrap_or(0);
    if has > 0 {
        return 0;
    }
    let Ok(cols) = table_columns(conn, "space_library_folders") else { return 0 };
    let sql = format!("SELECT {} FROM space_library_folders WHERE space_id=?1", cols.join(", "));
    let rows: Vec<Vec<rusqlite::types::Value>> = {
        let Ok(mut st) = conn.prepare(&sql) else { return 0 };
        let it = st.query_map([old_sid], |r| {
            (0..cols.len())
                .map(|i| r.get_ref(i).map(|v| v.into()))
                .collect::<Result<Vec<_>, _>>()
        });
        match it {
            Ok(it) => it.filter_map(|x| x.ok()).collect(),
            Err(_) => return 0,
        }
    };
    let mut n = 0usize;
    for mut vals in rows {
        if let Some(p) = cols.iter().position(|c| c == "space_id") {
            vals[p] = rusqlite::types::Value::Text(new_sid.to_string());
        }
        if let Some(p) = cols.iter().position(|c| c == "library_space_id") {
            if let rusqlite::types::Value::Text(old_lib) = &vals[p] {
                if let Some(new_lib) = space_map.get(old_lib) {
                    vals[p] = rusqlite::types::Value::Text(new_lib.clone());
                }
            }
        }
        let ph = vec!["?"; cols.len()].join(", ");
        let ins = format!(
            "INSERT OR IGNORE INTO space_library_folders ({}) VALUES ({})",
            cols.join(", "),
            ph
        );
        if conn.execute(&ins, rusqlite::params_from_iter(vals.iter())).is_ok() {
            n += 1;
        }
    }
    n
}

/// 选源侧同名任务的最优一行：ACTIVE 优先、有 next_run_at 优先、最近更新优先；
/// 排除「由复制产生的副本行」（copy 不应再被当作源）。v0.7.29 修复旧 `LIMIT 1` 取到 PAUSED 旧行。
fn pick_best_automation(conn: &Connection, from_uid: &str, name: &str, cols: &[String]) -> Option<String> {
    let has_status = cols.iter().any(|c| c == "status");
    let has_nr = cols.iter().any(|c| c == "next_run_at");
    let has_upd = cols.iter().any(|c| c == "updated_at");
    let sel = format!(
        "SELECT id, {}, {}, {} FROM automations \
         WHERE owner_user_id=?1 AND COALESCE(name,'')=?2 AND deleted_at IS NULL \
           AND id NOT IN (SELECT copy_id FROM {MAP_TABLE} WHERE kind='automation')",
        if has_status { "COALESCE(status,'')" } else { "''" },
        if has_nr { "next_run_at" } else { "NULL" },
        if has_upd { "updated_at" } else { "0" },
    );
    let Ok(mut st) = conn.prepare(&sel) else { return None };
    let rows: Vec<(String, String, Option<i64>, i64)> = st
        .query_map(params![from_uid, name], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get::<_, Option<i64>>(2).ok().flatten(),
                r.get::<_, Option<i64>>(3).ok().flatten().unwrap_or(0),
            ))
        })
        .ok()?
        .filter_map(|x| x.ok())
        .collect();
    rows.into_iter()
        .min_by_key(|(_, status, nr, upd)| {
            let s_rank = if status.eq_ignore_ascii_case("ACTIVE") { 0 } else { 1 };
            let n_rank = if nr.is_some() { 0 } else { 1 };
            (s_rank, n_rank, -upd)
        })
        .map(|x| x.0)
}

fn automation_exists(conn: &Connection, id: &str) -> bool {
    conn.query_row(
        "SELECT COUNT(*) FROM automations WHERE id=?1 AND deleted_at IS NULL",
        [id],
        |r| r.get::<_, i64>(0),
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

fn first_cwd(cwds_json: &str) -> Option<String> {
    let v: Value = serde_json::from_str(cwds_json).ok()?;
    v.as_array()
        .and_then(|a| a.first())
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
}

/// 任务 `space_id` 回填：缺失/指向非本人工程时，按 `cwds[0]` 匹配目标账号自己的同路径工程。
fn backfill_automation_space(conn: &Connection, aid: &str, to_uid: &str) -> bool {
    if !db_has_table(conn, "automations") || !db_has_table(conn, "spaces") {
        return false;
    }
    let Ok(cur) = conn.query_row("SELECT space_id FROM automations WHERE id=?1", [aid], |r| {
        r.get::<_, Option<String>>(0)
    }) else {
        return false;
    };
    if let Some(s) = cur.as_deref().filter(|s| !s.is_empty()) {
        if active_space_exists(conn, to_uid, s) {
            return false;
        }
    }
    let Ok(cwds) = conn.query_row("SELECT cwds FROM automations WHERE id=?1", [aid], |r| {
        r.get::<_, Option<String>>(0)
    }) else {
        return false;
    };
    let Some(cwd) = cwds.as_deref().and_then(first_cwd) else { return false };
    let want = path_key(&cwd);
    if want.is_empty() {
        return false;
    }
    let mine = load_spaces(conn, Some(to_uid));
    let hit = mine
        .iter()
        .find(|s| {
            non_empty(s.primary.as_deref()).as_deref() == Some(want.as_str())
                || non_empty(s.create.as_deref()).as_deref() == Some(want.as_str())
        })
        .or_else(|| if mine.len() == 1 { mine.first() } else { None });
    // 只有一个自有工程时才允许兜底；多工程且路径不匹配时不乱绑
    let Some(sp) = hit else { return false };
    if mine.len() > 1 && !(non_empty(sp.primary.as_deref()).as_deref() == Some(want.as_str())
        || non_empty(sp.create.as_deref()).as_deref() == Some(want.as_str()))
    {
        return false;
    }
    conn.execute(
        "UPDATE automations SET space_id=?1 WHERE id=?2",
        params![sp.id, aid],
    )
    .map(|n| n > 0)
    .unwrap_or(false)
}

/// 重写会话 `session_settings.conversationTags.automationId`（及 subRunId 前缀）为目标的副本 id。
fn remap_session_settings(
    conn: &Connection,
    raw: &str,
    automation_map: &HashMap<String, String>,
    name_map: &HashMap<String, String>,
) -> Option<String> {
    let mut v: Value = serde_json::from_str(raw).ok()?;
    let tags = v.get_mut("conversationTags")?.as_object_mut()?;
    let old = tags.get("automationId")?.as_str()?.to_string();
    let new = match automation_map.get(&old) {
        Some(n) => n.clone(),
        None => {
            // 源任务未入选（例如重复同名未选中的旧行）时，按任务名找目标副本
            let nm: Option<String> = conn
                .query_row("SELECT COALESCE(name,'') FROM automations WHERE id=?1", [&old], |r| r.get(0))
                .ok();
            nm.and_then(|n| name_map.get(&n).cloned())?
        }
    };
    if new == old {
        return None;
    }
    tags.insert("automationId".into(), Value::String(new.clone()));
    if let Some(sr) = tags.get("subRunId").and_then(|x| x.as_str()) {
        if let Some(rest) = sr.strip_prefix(&format!("{old}:")) {
            tags.insert("subRunId".into(), Value::String(format!("{new}:{rest}")));
        }
    }
    serde_json::to_string(&v).ok()
}

/// 归位：目标账号名下会话若仍指向「别人账号的工程」，按源工程同名/同路径找到
/// 目标自己的工程后重定向（客户端工程列表只认 `spaces.user_id = 当前 uid`）。
pub fn adopt_foreign_spaces(conn: &Connection, to_uid: &str) -> i64 {
    if !db_has_table(conn, "sessions") || !db_has_table(conn, "spaces") {
        return 0;
    }
    let mine = load_spaces(conn, Some(to_uid));
    if mine.is_empty() {
        return 0;
    }
    let all = load_spaces(conn, None);
    let by_id: HashMap<String, SpaceRow> = all.into_iter().map(|s| (s.id.clone(), s)).collect();
    let foreign: Vec<String> = {
        let sql = format!(
            "SELECT DISTINCT s.space_id FROM sessions s \
             WHERE s.user_id=?1 AND s.space_id IS NOT NULL AND s.space_id <> '' AND s.space_id <> '-1' \
               AND NOT EXISTS (SELECT 1 FROM spaces sp WHERE sp.id = s.space_id AND sp.user_id = ?1)"
        );
        match conn.prepare(&sql) {
            Ok(mut st) => match st.query_map([to_uid], |r| r.get::<_, String>(0)) {
                Ok(it) => it.filter_map(|x| x.ok()).collect(),
                Err(_) => return 0,
            },
            Err(_) => return 0,
        }
    };
    let mut total = 0i64;
    for fsp in foreign {
        let Some(src) = by_id.get(&fsp) else { continue };
        let target = find_target_space(conn, to_uid, &src.name, src.primary.as_deref(), src.create.as_deref())
            .or_else(|| if mine.len() == 1 { Some(mine[0].id.clone()) } else { None });
        let Some(t) = target else { continue };
        if t == fsp {
            continue;
        }
        let n = conn
            .execute(
                "UPDATE sessions SET space_id=?1 WHERE user_id=?2 AND space_id=?3",
                params![t, to_uid, fsp],
            )
            .unwrap_or(0);
        total += n as i64;
    }
    total
}

/// 目标侧同名重复任务行：会话标签/复制映射/运行时状态归并到保留行后软删（v0.7.30）。
fn merge_dup_automation(conn: &Connection, to_uid: &str, dup: &str, keeper: &str, name: &str, now: i64) -> bool {
    if db_has_table(conn, "sessions") {
        let _ = conn.execute(
            "UPDATE sessions SET session_settings = replace(session_settings, ?1, ?2) \
             WHERE user_id=?3 AND session_settings IS NOT NULL AND instr(session_settings, ?1) > 0",
            params![dup, keeper, to_uid],
        );
    }
    if db_has_table(conn, "hub_copy_map") {
        let _ = conn.execute(
            "UPDATE hub_copy_map SET copy_id=?1 WHERE kind='automation' AND copy_id=?2",
            params![keeper, dup],
        );
    }
    if db_has_table(conn, "automation_runtime_state") {
        let _ = conn.execute("DELETE FROM automation_runtime_state WHERE automation_id=?1", [dup]);
    }
    let _ = name;
    conn.execute(
        "UPDATE automations SET deleted_at=?1 WHERE id=?2 AND deleted_at IS NULL",
        params![now, dup],
    )
    .is_ok()
}

/// 把源任务的内容字段同步到目标副本（prompt/rrule/cwds/model 等），保证各账号同一任务内容一致。
fn sync_automation_content(conn: &Connection, keeper: &str, src: &str, content_cols: &[&str]) {
    if content_cols.is_empty() {
        return;
    }
    let cols: Vec<String> = content_cols.iter().map(|c| c.to_string()).collect();
    let sel = format!("SELECT {} FROM automations WHERE id=?1", cols.join(", "));
    let Ok(row) = conn.query_row(&sel, [src], |r| {
        (0..cols.len())
            .map(|i| r.get_ref(i).map(|v| v.into()))
            .collect::<Result<Vec<rusqlite::types::Value>, _>>()
    }) else {
        return;
    };
    // 只更新有差异的列，避免无谓写盘
    let cur = format!("SELECT {} FROM automations WHERE id=?1", cols.join(", "));
    let cur_row: Option<Vec<rusqlite::types::Value>> = conn
        .query_row(&cur, [keeper], |r| {
            (0..cols.len())
                .map(|i| r.get_ref(i).map(|v| v.into()))
                .collect::<Result<Vec<rusqlite::types::Value>, _>>()
        })
        .ok();
    if let Some(cur) = cur_row {
        let same = cur.len() == row.len()
            && cur.iter().zip(row.iter()).all(|(a, b)| {
                use rusqlite::types::Value;
                match (a, b) {
                    (Value::Null, Value::Null) => true,
                    (Value::Text(x), Value::Text(y)) => x == y,
                    (Value::Integer(x), Value::Integer(y)) => x == y,
                    (Value::Real(x), Value::Real(y)) => x == y,
                    (Value::Integer(x), Value::Real(y)) => (*x as f64) == *y,
                    (Value::Real(x), Value::Integer(y)) => *x == (*y as f64),
                    _ => false,
                }
            });
        if same {
            return;
        }
    }
    let sets = cols
        .iter()
        .map(|c| format!("{c}=?"))
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!("UPDATE automations SET {sets} WHERE id=?");
    let mut all: Vec<rusqlite::types::Value> = row;
    all.push(rusqlite::types::Value::Text(keeper.to_string()));
    let _ = conn.execute(&sql, rusqlite::params_from_iter(all.iter()));
}

/// 把目标账号名下「没有工程 / 指向别人工程」的会话统一归入一个目标自有工程（v0.7.30）。
/// unified 为复制阶段确定的单一工程；没有则取目标账号第一个活跃工程（仍没有则不动）。
fn unify_sessions_space(conn: &Connection, to_uid: &str, unified: Option<&str>) -> i64 {
    if !db_has_table(conn, "sessions") || !db_has_table(conn, "spaces") {
        return 0;
    }
    let target: Option<String> = unified
        .map(|s| s.to_string())
        .filter(|s| active_space_exists(conn, to_uid, s))
        .or_else(|| load_spaces(conn, Some(to_uid)).first().map(|s| s.id.clone()));
    let Some(t) = target else { return 0 };
    conn.execute(
        "UPDATE sessions SET space_id=?1 WHERE user_id=?2 AND ( \
            space_id IS NULL OR space_id = '' OR space_id = '-1' \
            OR NOT EXISTS (SELECT 1 FROM spaces sp WHERE sp.id = sessions.space_id AND sp.user_id = ?2) \
         )",
        params![t, to_uid],
    )
    .unwrap_or(0) as i64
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

    // ── 1) 分组：所有复制出的会话/任务统一归入目标账号的「单一工程」（v0.7.30）──
    // 本人要求：复制的聊天记录要带工程、并且都放在同一个工程里（不再按源分组各克隆一个）。
    // 目标账号已有匹配（同名/同路径）的活跃工程则复用，其次取目标已有任一活跃工程，
    // 都没有才克隆源侧「主工程」（被最多源会话引用的工程）作为目标账号的唯一工程。
    let mut space_map: HashMap<String, String> = HashMap::new();
    let mut spaces_copied = 0i64;
    let mut folders_copied = 0usize;
    let mut unified_space: Option<String> = None;
    if has_spaces {
        let src_spaces: Vec<SpaceRow> = load_spaces(&conn, Some(from_uid));
        // 主工程：源账号会话引用最多的活跃工程；没有会话引用则取第一个
        let mut usage: HashMap<String, i64> = HashMap::new();
        if db_has_table(&conn, "sessions") {
            if let Ok(mut st) = conn.prepare(
                "SELECT COALESCE(space_id,''), COUNT(*) FROM sessions WHERE user_id=?1 GROUP BY space_id",
            ) {
                if let Ok(it) = st.query_map([from_uid], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))) {
                    for (k, v) in it.flatten() {
                        usage.insert(k, v);
                    }
                }
            }
        }
        let primary: Option<SpaceRow> = src_spaces
            .iter()
            .max_by_key(|s| usage.get(&s.id).copied().unwrap_or(0))
            .cloned();
        if let Some(primary) = primary {
            // 1.1) 目标已有同名同路径（或同路径）的活跃工程 → 复用
            let mut unified: Option<String> = find_target_space(
                &conn,
                to_uid,
                &primary.name,
                primary.primary.as_deref(),
                primary.create.as_deref(),
            );
            if unified.is_none() {
                // 同路径但不同名也复用（都指向同一工作目录，本就是同一个工程）
                let wp = non_empty(primary.primary.as_deref());
                let wc = non_empty(primary.create.as_deref());
                if wp.is_some() || wc.is_some() {
                    for s in load_spaces(&conn, Some(to_uid)) {
                        let hp = non_empty(s.primary.as_deref());
                        let hc = non_empty(s.create.as_deref());
                        let hit = (wp.is_some() && (hp == wp || hc == wp))
                            || (wc.is_some() && (hc == wc || hp == wc));
                        if hit {
                            unified = Some(s.id);
                            break;
                        }
                    }
                }
            }
            if unified.is_none() {
                // 目标已有任意活跃工程 → 取第一个（单一工程）
                unified = load_spaces(&conn, Some(to_uid)).first().map(|s| s.id.clone());
            }
            if unified.is_none() {
                // 目标还没有任何工程 → 克隆主工程给目标账号
                if let Some(cols) = &space_cols {
                    let new_sid = new_id();
                    if clone_row(
                        &conn,
                        "spaces",
                        cols,
                        &primary.id,
                        &[
                            ("id", rusqlite::types::Value::Text(new_sid.clone())),
                            ("user_id", rusqlite::types::Value::Text(to_uid.to_string())),
                        ],
                    )
                    .is_ok()
                    {
                        let origin = origin_of(&conn, "space", &primary.id);
                        let _ = record_copy(&conn, "space", &origin, &new_sid, from_uid, to_uid);
                        spaces_copied += 1;
                        unified = Some(new_sid);
                    }
                }
            }
            if let Some(u) = unified {
                folders_copied += ensure_space_folders(&conn, &primary.id, &u);
                // 所有源分组 → 同一个目标工程
                for sp in &src_spaces {
                    space_map.insert(sp.id.clone(), u.clone());
                }
                for (old_id, new_id) in &space_map {
                    folders_copied += ensure_space_library_folders(&conn, old_id, new_id, &space_map);
                }
                unified_space = Some(u);
            }
        }
    }

    // ── 2) 定时任务：每账号每类各一份、内容与源保持同步（v0.7.30）──
    // 源侧同名多行只取最优一行；目标侧已有映射/同名行则复用并合并同名重复，同时把
    // prompt/rrule/cwds 等内容字段同步为源的最新版本（保证各账号同一任务内容一致）。
    let mut automations_copied = 0i64;
    let mut automations_skipped = 0i64;
    let mut automations_updated = 0i64;
    let mut automations_deduped = 0i64;
    // 源任务 id → 目标副本 id；源任务名 → 目标副本 id（供会话标签回写用）
    let mut automation_map: HashMap<String, String> = HashMap::new();
    let mut automation_name_map: HashMap<String, String> = HashMap::new();
    if let Some(cols) = &auto_cols {
        let names: Vec<String> = {
            let mut st = conn
                .prepare("SELECT DISTINCT COALESCE(name,'') FROM automations WHERE owner_user_id=?1 AND deleted_at IS NULL")
                .map_err(|e| format!("读取源任务失败: {e}"))?;
            st.query_map([from_uid], |r| r.get::<_, String>(0))
                .map(|it| it.filter_map(|x| x.ok()).collect())
                .unwrap_or_default()
        };
        let has_status_col = cols.iter().any(|c| c == "status");
        let has_nr_col = cols.iter().any(|c| c == "next_run_at");
        let has_space_col = cols.iter().any(|c| c == "space_id");
        let has_upd_col = cols.iter().any(|c| c == "updated_at");
        let has_crt_col = cols.iter().any(|c| c == "created_at");
        // 内容字段：复用/新建时都从源同步（任务内容各账号保持一致）
        let content_cols: Vec<&str> = [
            "prompt",
            "rrule",
            "cwds",
            "model_id",
            "schedule_type",
            "scheduled_at",
            "valid_from",
            "valid_until",
            "model_is_thinking",
            "skills_json",
            "permission_mode",
            "owner_status",
            "owner_source",
            "expert_id",
            "expert_marketplace",
            "connector_ids_json",
            "push_to_wechat",
            "push_to_wecom_bot",
            "wecom_bot_source",
            "context_window",
            "reasoning_effort",
            "workspace_scope",
            "plugin_ids_json",
        ]
        .into_iter()
        .filter(|c| cols.iter().any(|x| x == c))
        .collect();

        for name in names {
            let Some(src_id) = pick_best_automation(&conn, from_uid, &name, cols) else { continue };
            let origin = origin_of(&conn, "automation", &src_id);
            let src_status: Option<String> = if has_status_col {
                conn.query_row("SELECT status FROM automations WHERE id=?1", [&src_id], |r| r.get::<_, Option<String>>(0))
                    .ok()
                    .flatten()
            } else {
                None
            };
            let src_nr: Option<i64> = if has_nr_col {
                conn.query_row("SELECT next_run_at FROM automations WHERE id=?1", [&src_id], |r| r.get::<_, Option<i64>>(0))
                    .ok()
                    .flatten()
            } else {
                None
            };
            let src_active = src_status.as_deref().map(|s| s.eq_ignore_ascii_case("ACTIVE")).unwrap_or(false);

            // 2.0) 目标侧该 name 的所有有效行（排除源账号自己）
            let mut target_rows: Vec<(String, bool, i64, i64, bool)> = Vec::new();
            {
                // 列存在性自适应：旧 fixture / 旧客户端可能没有 status / updated_at / created_at / space_id
                let sel_status = if has_status_col { "COALESCE(status,'')" } else { "''" };
                let sel_upd = if has_upd_col { "COALESCE(updated_at,0)" } else { "0" };
                let sel_crt = if has_crt_col { "COALESCE(created_at,0)" } else { "0" };
                let sel_sp = if has_space_col { "space_id" } else { "NULL" };
                let sel = format!(
                    "SELECT id, {sel_status}, {sel_upd}, {sel_crt}, {sel_sp} \
                     FROM automations WHERE owner_user_id=?1 AND COALESCE(name,'')=?2 AND deleted_at IS NULL"
                );
                if let Ok(mut st) = conn.prepare(&sel) {
                    if let Ok(it) = st.query_map(params![to_uid, name], |r| {
                        let upd: Option<i64> = r.get(2).ok().flatten();
                        let crt: Option<i64> = r.get(3).ok().flatten();
                        let sp: Option<String> = r.get(4).ok().flatten();
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            upd.unwrap_or(0),
                            crt.unwrap_or(0),
                            sp,
                        ))
                    }) {
                        for (id, status, upd, crt, sp) in it.flatten() {
                            let space_ok = has_space_col
                                && sp.as_deref().map(|s| !s.is_empty() && active_space_exists(&conn, to_uid, s)).unwrap_or(false);
                            target_rows.push((id, status.eq_ignore_ascii_case("ACTIVE"), upd, crt, space_ok));
                        }
                    }
                }
            }
            let mapped = mapped_copy(&conn, "automation", &origin, to_uid).filter(|id| automation_exists(&conn, id));
            // 选出 keeper：映射命中优先，其次 有工程 > ACTIVE > 最近更新 > 最早创建
            let keeper_id: Option<String> = if let Some(m) = &mapped {
                if target_rows.iter().any(|r| &r.0 == m) { Some(m.clone()) } else { Some(m.clone()) }
            } else {
                target_rows
                    .iter()
                    .min_by_key(|(id, active, upd, crt, space_ok)| {
                        (if *space_ok { 0 } else { 1 }, if *active { 0 } else { 1 }, -*upd, *crt, id.clone())
                    })
                    .map(|r| r.0.clone())
            };

            if let Some(keeper) = keeper_id {
                // 2.1) 合并目标侧其余同名行（软删 + 改写会话标签/映射），保证每账号每类只有一份
                for (id, ..) in &target_rows {
                    if id == &keeper {
                        continue;
                    }
                    if merge_dup_automation(&conn, to_uid, id, &keeper, &name, now_ms()) {
                        automations_deduped += 1;
                    }
                }
                // 2.2) 内容同步：prompt/rrule/cwds/model 等以源最新版本为准
                sync_automation_content(&conn, &keeper, &src_id, &content_cols);
                // 2.3) 状态：源 ACTIVE → 副本只升不降（保留 v0.7.29 行为；切换后由
                //      activate_account_automations 统一按「当前账号」启用/暂停）
                if src_active {
                    let cur_status: Option<String> = conn
                        .query_row("SELECT status FROM automations WHERE id=?1", [&keeper], |r| r.get::<_, Option<String>>(0))
                        .ok()
                        .flatten();
                    if cur_status.as_deref().map(|s| !s.eq_ignore_ascii_case("ACTIVE")).unwrap_or(true) {
                        let ok = if has_upd_col {
                            conn.execute(
                                "UPDATE automations SET status='ACTIVE', next_run_at=COALESCE(next_run_at, ?1), updated_at=?2 WHERE id=?3",
                                params![src_nr, now_ms(), keeper],
                            )
                        } else if has_nr_col {
                            conn.execute(
                                "UPDATE automations SET status='ACTIVE', next_run_at=COALESCE(next_run_at, ?1) WHERE id=?2",
                                params![src_nr, keeper],
                            )
                        } else {
                            conn.execute("UPDATE automations SET status='ACTIVE' WHERE id=?1", params![keeper])
                        };
                        if ok.is_ok() {
                            automations_updated += 1;
                        }
                    } else if has_nr_col && src_nr.is_some() {
                        let _ = conn.execute(
                            "UPDATE automations SET next_run_at=COALESCE(next_run_at, ?1) WHERE id=?2",
                            params![src_nr, keeper],
                        );
                    }
                }
                if has_space_col {
                    if let Some(u) = &unified_space {
                        let _ = conn.execute("UPDATE automations SET space_id=?1 WHERE id=?2", params![u, keeper]);
                    } else {
                        backfill_automation_space(&conn, &keeper, to_uid);
                    }
                }
                if mapped.as_deref() != Some(keeper.as_str()) || !already_recorded(&conn, "automation", &origin, to_uid) {
                    let _ = record_copy(&conn, "automation", &origin, &keeper, from_uid, to_uid);
                }
                automation_map.insert(src_id.clone(), keeper.clone());
                automation_name_map.entry(name.clone()).or_insert(keeper);
                automations_skipped += 1;
                continue;
            }

            // 2.4) 目标没有该任务 → 新建副本（整行克隆：内容/状态原样），再回填工程归属
            let new_aid = new_id();
            clone_row(
                &conn,
                "automations",
                cols,
                &src_id,
                &[
                    ("id", rusqlite::types::Value::Text(new_aid.clone())),
                    ("owner_user_id", rusqlite::types::Value::Text(to_uid.to_string())),
                ],
            )?;
            if has_space_col {
                if let Some(u) = &unified_space {
                    let _ = conn.execute("UPDATE automations SET space_id=?1 WHERE id=?2", params![u, new_aid]);
                } else {
                    backfill_automation_space(&conn, &new_aid, to_uid);
                }
            }
            // 源为 ACTIVE 但 next_run_at 为空（历史脏数据）→ 记当前时间，调度器尽快接管
            if src_active && has_nr_col && src_nr.is_none() {
                let _ = conn.execute(
                    "UPDATE automations SET next_run_at=?1 WHERE id=?2 AND next_run_at IS NULL",
                    params![now_ms(), new_aid],
                );
            }
            // runtime state 一并复制，避免调度状态错乱；running 强制清零防止误并发
            if has_rt && db_has_table(&conn, "automation_runtime_state") {
                if let Ok(rt_cols) = table_columns(&conn, "automation_runtime_state") {
                    let rt_row: Option<Vec<rusqlite::types::Value>> = conn
                        .query_row(
                            &format!(
                                "SELECT {} FROM automation_runtime_state WHERE automation_id=?1 LIMIT 1",
                                rt_cols.join(", ")
                            ),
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
                        let sql = format!(
                            "INSERT OR REPLACE INTO automation_runtime_state ({}) VALUES ({})",
                            rt_cols.join(", "),
                            ph
                        );
                        let _ = conn.execute(&sql, rusqlite::params_from_iter(vals.iter()));
                    }
                }
            }
            record_copy(&conn, "automation", &origin, &new_aid, from_uid, to_uid)?;
            automation_map.insert(src_id.clone(), new_aid.clone());
            automation_name_map.entry(name.clone()).or_insert(new_aid);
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

    let has_settings_col = sess_cols.iter().any(|c| c == "session_settings");
    let mut sessions_copied = 0i64;
    let mut sessions_skipped = 0i64;
    let mut bodies_copied = 0i64;
    let mut settings_rewritten = 0i64;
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
        // 所有复制出的会话统一归入目标账号的同一个工程（unified）；源无工程时交由尾部归位
        if let Some(u) = &unified_space {
            overrides.push(("space_id", rusqlite::types::Value::Text(u.clone())));
        } else if let Some(old_sp) = &old_space {
            if let Some(new_sp) = space_map.get(old_sp) {
                overrides.push(("space_id", rusqlite::types::Value::Text(new_sp.clone())));
            }
        }
        // 会话设置里的自动化标签（conversationTags.automationId / subRunId）改写为目标任务副本
        if has_settings_col {
            let raw: Option<String> = conn
                .query_row("SELECT session_settings FROM sessions WHERE id=?1", [&old_sid], |r| r.get::<_, Option<String>>(0))
                .ok()
                .flatten();
            if let Some(raw) = raw {
                if let Some(fixed) = remap_session_settings(&conn, &raw, &automation_map, &automation_name_map) {
                    overrides.push(("session_settings", rusqlite::types::Value::Text(fixed)));
                    settings_rewritten += 1;
                }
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

    // ── 4) 归位：目标账号名下没有工程/指向别人工程的会话 → 全部归入同一个目标工程 ──
    let adopted_sessions = unify_sessions_space(&conn, to_uid, unified_space.as_deref());

    Ok(json!({
        "ok": true,
        "sessions": sessions_copied,
        "skipped_sessions": sessions_skipped,
        "bodies": bodies_copied,
        "spaces": spaces_copied,
        "space_folders": folders_copied,
        "automations": automations_copied,
        "automations_updated": automations_updated,
        "skipped_automations": automations_skipped,
        "automations_deduped": automations_deduped,
        "unified_space": unified_space,
        "settings_rewritten": settings_rewritten,
        "adopted_sessions": adopted_sessions,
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