//! 定时任务「每账号一份、切到谁启用谁」（v0.7.30）
//!
//! 用户要求：闲鱼 / 公众号 / 100（5 个时段）/ 102 四类任务，每个账号各一份、内容一致；
//! 切换到哪个账号，就启用（ACTIVE）那个账号的那份任务，其余账号全部暂停（PAUSED 且
//! next_run_at 置空，避免切回时误触发过期时间）。
//!
//! 本模块负责：
//!   1. `next_run_from_rrule`：按 rrule（FREQ=WEEKLY/DAILY/HOURLY + BYDAY/BYHOUR/BYMINUTE
//!      + 多行 EXDATE）计算下一次触发时间（本地时区）。暂停过的任务重新启用时用它补一个
//!      未来的 next_run_at —— 客户端调度器只排 next_run_at 非空的任务。
//!   2. `activate_account_automations`：切换账号后调用——暂停所有其他账号的任务、
//!      把目标账号同名重复的历史副本合并成一份（软删多余行、改写会话标签与复制映射），
//!      再把目标账号的任务全部置 ACTIVE 并补齐 next_run_at。

use chrono::{Datelike, Duration, Local, NaiveDate, NaiveDateTime, TimeZone, Timelike, Utc, Weekday};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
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

fn path_key(p: &str) -> String {
    p.trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase()
}

fn first_cwd(cwds_json: &str) -> Option<String> {
    let v: Value = serde_json::from_str(cwds_json).ok()?;
    v.as_array()
        .and_then(|a| a.first())
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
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

fn parse_exdate_token(tok: &str) -> Option<i64> {
    let t = tok.trim();
    let dt = chrono::NaiveDateTime::parse_from_str(t, "%Y%m%dT%H%M%SZ").ok()?;
    Some(Utc.from_utc_datetime(&dt).timestamp())
}

fn parse_weekday(s: &str) -> Option<Weekday> {
    match s.trim().to_uppercase().as_str() {
        "MO" => Some(Weekday::Mon),
        "TU" => Some(Weekday::Tue),
        "WE" => Some(Weekday::Wed),
        "TH" => Some(Weekday::Thu),
        "FR" => Some(Weekday::Fri),
        "SA" => Some(Weekday::Sat),
        "SU" => Some(Weekday::Sun),
        _ => None,
    }
}

fn accept_candidate(ndt: NaiveDateTime, ex: &HashSet<i64>, now_ms: i64) -> Option<i64> {
    let dt = Local.from_local_datetime(&ndt).earliest()?;
    let ms = dt.timestamp_millis();
    if ms <= now_ms {
        return None;
    }
    if ex.contains(&dt.timestamp()) {
        return None;
    }
    Some(ms)
}

/// 按 rrule 计算下一次触发时间（毫秒，本地时区）。
///
/// 支持：`FREQ=WEEKLY|DAILY|HOURLY`，`INTERVAL=n`（HOURLY 按整点间隔近似），
/// `BYDAY`、`BYHOUR`、`BYMINUTE`；后续行 `EXDATE:<UTC 基础格式逗号列表>` 会被跳过。
/// 无法解析或 400 天内无候选时返回 None（调用方需兜底）。
pub fn next_run_from_rrule(rrule: &str, now_ms: i64) -> Option<i64> {
    let mut ex: HashSet<i64> = HashSet::new();
    let mut base = String::new();
    for line in rrule.lines() {
        let l = line.trim();
        if l.is_empty() {
            continue;
        }
        if l.len() >= 7 && l[..7].eq_ignore_ascii_case("EXDATE:") {
            for tok in l[7..].split(',') {
                if let Some(ts) = parse_exdate_token(tok) {
                    ex.insert(ts);
                }
            }
        } else if base.is_empty() {
            base = l.to_string();
        }
    }
    if base.is_empty() {
        return None;
    }
    let mut freq = String::new();
    let mut interval: i64 = 1;
    let mut byday: Vec<Weekday> = Vec::new();
    let mut byhour: Vec<u32> = Vec::new();
    let mut byminute: Vec<u32> = Vec::new();
    for part in base.split(';') {
        let p = part.trim();
        let Some((k, v)) = p.split_once('=') else { continue };
        match k.trim().to_uppercase().as_str() {
            "FREQ" => freq = v.trim().to_uppercase(),
            "INTERVAL" => interval = v.trim().parse::<i64>().unwrap_or(1).max(1),
            "BYDAY" => {
                for d in v.split(',') {
                    if let Some(w) = parse_weekday(d) {
                        byday.push(w);
                    }
                }
            }
            "BYHOUR" => {
                byhour = v
                    .split(',')
                    .filter_map(|x| x.trim().parse::<u32>().ok())
                    .filter(|h| *h < 24)
                    .collect();
            }
            "BYMINUTE" => {
                byminute = v
                    .split(',')
                    .filter_map(|x| x.trim().parse::<u32>().ok())
                    .filter(|m| *m < 60)
                    .collect();
            }
            _ => {}
        }
    }
    if byminute.is_empty() {
        byminute.push(0);
    }
    byminute.sort_unstable();
    byminute.dedup();
    if byhour.is_empty() {
        let now_dt = Local.timestamp_millis_opt(now_ms).single()?;
        byhour.push(now_dt.hour());
    }
    byhour.sort_unstable();
    byhour.dedup();

    let now_dt = Local.timestamp_millis_opt(now_ms).single()?;
    let today: NaiveDate = now_dt.date_naive();

    match freq.as_str() {
        "HOURLY" => {
            let base_dt = Local.timestamp_millis_opt(now_ms).single()?;
            let mut cur = base_dt
                .with_second(0)?
                .with_nanosecond(0)?
                + Duration::minutes(1);
            let limit = cur + Duration::days(8);
            while cur <= limit {
                if byminute.contains(&cur.minute()) {
                    let hour_ok = interval <= 1 || (cur.timestamp() / 3600).rem_euclid(interval) == 0;
                    if hour_ok {
                        if let Some(ms) = accept_candidate(cur.naive_local(), &ex, now_ms) {
                            return Some(ms);
                        }
                    }
                }
                cur += Duration::minutes(1);
            }
            None
        }
        "DAILY" | "WEEKLY" => {
            for d in 0..=400i64 {
                let date = today + Duration::days(d);
                if freq == "WEEKLY" && !byday.is_empty() && !byday.contains(&date.weekday()) {
                    continue;
                }
                for h in &byhour {
                    for m in &byminute {
                        let Some(ndt) = date.and_hms_opt(*h, *m, 0) else { continue };
                        if let Some(ms) = accept_candidate(ndt, &ex, now_ms) {
                            return Some(ms);
                        }
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// 把重复任务行引用的会话标签 / 复制映射 / 运行时状态归并到保留行，然后软删重复行。
fn merge_duplicate_automation(conn: &Connection, uid: &str, dup: &str, keeper: &str, now: i64) -> bool {
    if db_has_table(conn, "sessions") {
        let _ = conn.execute(
            "UPDATE sessions SET session_settings = replace(session_settings, ?1, ?2) \
             WHERE user_id=?3 AND session_settings IS NOT NULL AND instr(session_settings, ?1) > 0",
            params![dup, keeper, uid],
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
    conn.execute(
        "UPDATE automations SET deleted_at=?1 WHERE id=?2 AND deleted_at IS NULL",
        params![now, dup],
    )
    .is_ok()
}

struct AutoRow {
    id: String,
    name: String,
    status: String,
    space_ok: bool,
    updated_at: i64,
    created_at: i64,
}

/// 切换账号后调用：启用目标账号的任务，暂停其他账号的任务。
///
/// 返回统计：`paused_others`（被暂停的其他账号行数）、`activated`（目标账号启用数）、
/// `deduped`（合并掉的同名重复副本数）、`space_bound`、`fallback_next_run`。
pub fn activate_account_automations(db: &Path, uid: &str) -> Result<Value, String> {
    if uid.is_empty() || !db.exists() {
        return Ok(json!({ "ok": true, "skipped": true, "reason": "no_db" }));
    }
    let conn = Connection::open(db).map_err(|e| format!("打开 workbuddy.db 失败: {e}"))?;
    let _ = conn.execute("PRAGMA busy_timeout=8000", []);
    if !db_has_table(&conn, "automations") {
        return Ok(json!({ "ok": true, "skipped": true, "reason": "no_automations_table" }));
    }
    let cols = table_columns(&conn, "automations")?;
    let has = |c: &str| cols.iter().any(|x| x == c);
    if !has("status") {
        return Ok(json!({ "ok": true, "skipped": true, "reason": "no_status_column" }));
    }
    let has_nr = has("next_run_at");
    let has_upd = has("updated_at");
    let has_space = has("space_id");
    let has_rrule = has("rrule");
    let now = now_ms();

    // 1) 其他账号：全部暂停，并清空 next_run_at（避免切回时按过期时间补跑）
    let paused_others = if has_nr && has_upd {
        conn.execute(
            "UPDATE automations SET status='PAUSED', next_run_at=NULL, updated_at=?2 \
             WHERE deleted_at IS NULL AND COALESCE(owner_user_id,'')<>?1 \
               AND (status IS NULL OR status<>'PAUSED' OR next_run_at IS NOT NULL)",
            params![uid, now],
        )
    } else if has_nr {
        conn.execute(
            "UPDATE automations SET status='PAUSED', next_run_at=NULL \
             WHERE deleted_at IS NULL AND COALESCE(owner_user_id,'')<>?1 \
               AND (status IS NULL OR status<>'PAUSED' OR next_run_at IS NOT NULL)",
            params![uid],
        )
    } else {
        conn.execute(
            "UPDATE automations SET status='PAUSED' \
             WHERE deleted_at IS NULL AND COALESCE(owner_user_id,'')<>?1 AND (status IS NULL OR status<>'PAUSED')",
            params![uid],
        )
    }
    .unwrap_or(0);

    // 2) 目标账号：按 name 归并重复副本（保留：有自有工程 > ACTIVE > 最近更新 > 最早创建）
    let has_crt = has("created_at");
    let rows: Vec<AutoRow> = {
        // 列存在性自适应：旧 fixture / 旧客户端可能没有 updated_at / created_at / space_id
        let sel_upd = if has_upd { "COALESCE(updated_at,0)" } else { "0" };
        let sel_crt = if has_crt { "COALESCE(created_at,0)" } else { "0" };
        let sel_sp = if has_space { "space_id" } else { "NULL" };
        let sql = format!(
            "SELECT id, COALESCE(name,''), COALESCE(status,''), {sel_upd}, {sel_crt}, {sel_sp} \
             FROM automations WHERE deleted_at IS NULL AND owner_user_id=?1"
        );
        let mut st = conn
            .prepare(&sql)
            .map_err(|e| format!("读取目标账号任务失败: {e}"))?;
        let mapped = st
            .query_map([uid], |r| {
                let upd: Option<i64> = r.get(3).ok().flatten();
                let crt: Option<i64> = r.get(4).ok().flatten();
                let sp: Option<String> = r.get(5).ok().flatten();
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    upd.unwrap_or(0),
                    crt.unwrap_or(0),
                    sp,
                ))
            })
            .map_err(|e| format!("查询目标账号任务失败: {e}"))?;
        let mut out = Vec::new();
        for x in mapped.flatten() {
            let (id, name, status, upd, crt, sp) = x;
            let space_ok = has_space
                && sp
                    .as_deref()
                    .map(|s| !s.is_empty() && active_space_exists(&conn, uid, s))
                    .unwrap_or(false);
            out.push(AutoRow {
                id,
                name,
                status,
                space_ok,
                updated_at: if has_upd { upd } else { 0 },
                created_at: crt,
            });
        }
        out
    };

    let mut groups: HashMap<String, Vec<AutoRow>> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for row in rows {
        if !groups.contains_key(&row.name) {
            order.push(row.name.clone());
        }
        groups.entry(row.name.clone()).or_default().push(row);
    }

    let mut keepers: Vec<AutoRow> = Vec::new();
    let mut deduped = 0i64;
    for name in &order {
        let Some(mut list) = groups.remove(name) else { continue };
        list.sort_by(|a, b| {
            let ka = (
                if a.space_ok { 0 } else { 1 },
                if a.status.eq_ignore_ascii_case("ACTIVE") { 0 } else { 1 },
                -a.updated_at,
                a.created_at,
            );
            let kb = (
                if b.space_ok { 0 } else { 1 },
                if b.status.eq_ignore_ascii_case("ACTIVE") { 0 } else { 1 },
                -b.updated_at,
                b.created_at,
            );
            ka.cmp(&kb)
        });
        let keeper = list.remove(0);
        for dup in list {
            if merge_duplicate_automation(&conn, uid, &dup.id, &keeper.id, now) {
                deduped += 1;
            }
        }
        keepers.push(keeper);
    }

    // 3) 目标账号任务工程归属：space_id 缺失/非本人工程时按 cwd 绑定到本人同路径工程
    let mut space_bound = 0i64;
    if has_space && has("cwds") && db_has_table(&conn, "spaces") {
        for k in &keepers {
            if k.space_ok {
                continue;
            }
            let cwds: Option<String> = conn
                .query_row("SELECT cwds FROM automations WHERE id=?1", [&k.id], |r| r.get(0))
                .ok()
                .flatten();
            let Some(want) = cwds
                .as_deref()
                .and_then(first_cwd)
                .map(|c| path_key(&c))
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let hit: Option<String> = conn
                .query_row(
                    "SELECT id FROM spaces WHERE user_id=?1 AND (deleted_at IS NULL OR deleted_at=-1) \
                       AND (lower(replace(trim(COALESCE(primary_folder_path,'')),'\\','/')) = ?2 \
                         OR lower(replace(trim(COALESCE(create_folder_path,'')),'\\','/')) = ?2) \
                     ORDER BY rowid LIMIT 1",
                    params![uid, want],
                    |r| r.get(0),
                )
                .ok();
            if let Some(sp) = hit {
                if conn
                    .execute("UPDATE automations SET space_id=?1 WHERE id=?2", params![sp, k.id])
                    .is_ok()
                {
                    space_bound += 1;
                }
            }
        }
    }

    // 4) 目标账号：全部启用并补齐 next_run_at
    let mut activated = 0i64;
    let mut fallback = 0i64;
    for k in &keepers {
        let cur_nr: Option<i64> = if has_nr {
            conn.query_row("SELECT next_run_at FROM automations WHERE id=?1", [&k.id], |r| {
                r.get::<_, Option<i64>>(0)
            })
            .ok()
            .flatten()
        } else {
            None
        };
        let mut nr = cur_nr.filter(|t| *t > now);
        if nr.is_none() && has_rrule {
            let rr: Option<String> = conn
                .query_row("SELECT rrule FROM automations WHERE id=?1", [&k.id], |r| r.get(0))
                .ok()
                .flatten();
            if let Some(r) = rr.as_deref() {
                nr = next_run_from_rrule(r, now);
            }
        }
        let final_nr = match nr {
            Some(t) => t,
            None => {
                fallback += 1;
                now + 300_000
            }
        };
        // 原 next_run_at 仍是未来值时保留（不改写调度器已排定的时间）；否则写入新算出的时间
        let keep_existing = cur_nr.filter(|t| *t > now);
        let res = if has_nr && has_upd {
            if keep_existing.is_some() {
                conn.execute(
                    "UPDATE automations SET status='ACTIVE', updated_at=?1 WHERE id=?2",
                    params![now, k.id],
                )
            } else {
                conn.execute(
                    "UPDATE automations SET status='ACTIVE', next_run_at=?1, updated_at=?2 WHERE id=?3",
                    params![final_nr, now, k.id],
                )
            }
        } else if has_nr {
            if keep_existing.is_some() {
                conn.execute("UPDATE automations SET status='ACTIVE' WHERE id=?1", params![k.id])
            } else {
                conn.execute(
                    "UPDATE automations SET status='ACTIVE', next_run_at=?1 WHERE id=?2",
                    params![final_nr, k.id],
                )
            }
        } else {
            conn.execute("UPDATE automations SET status='ACTIVE' WHERE id=?1", params![k.id])
        };
        if res.is_ok() {
            activated += 1;
        }
    }

    Ok(json!({
        "ok": true,
        "uid": uid,
        "activated": activated,
        "paused_others": paused_others,
        "deduped": deduped,
        "space_bound": space_bound,
        "fallback_next_run": fallback,
    }))
}
