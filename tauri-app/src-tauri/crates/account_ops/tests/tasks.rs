//! 定时任务「每账号一份、切到谁启用谁」（v0.7.30）
//!
//! 全部跑在临时 db 上，绝不触碰真实 ~/.workbuddy/workbuddy.db。
//! 覆盖：
//!   1. rrule 下次运行时间计算（WEEKLY/DAILY/HOURLY + EXDATE 排除）
//!   2. 切到某账号：其任务全部 ACTIVE（含同名重复合并），其他账号的任务 PAUSED
//!   3. 重复任务合并：同名只留一份、内容以保留行为准、会话标签与复制映射归并
//!   4. space_id 按 cwd 回填目标账号同路径工程

use account_ops::{activate_account_automations, next_run_from_rrule};
use chrono::{Datelike, Local, TimeZone, Timelike};
use rusqlite::Connection;
use std::path::PathBuf;

const A: &str = "uid-aaaa";
const B: &str = "uid-bbbb";

struct Env {
    dir: PathBuf,
    db: PathBuf,
    conn: Connection,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn setup(tag: &str) -> Env {
    let dir = std::env::temp_dir().join(format!("hub-tasks-{}-{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("workbuddy.db");
    let c = Connection::open(&db).unwrap();
    c.execute_batch(
        "CREATE TABLE spaces (
            id TEXT PRIMARY KEY, name TEXT, user_id TEXT,
            primary_folder_path TEXT, create_folder_path TEXT, deleted_at INTEGER
        );
        CREATE TABLE sessions (
            id TEXT PRIMARY KEY, user_id TEXT, session_settings TEXT
        );
        CREATE TABLE automations (
            id TEXT PRIMARY KEY, name TEXT, prompt TEXT, rrule TEXT,
            status TEXT, owner_user_id TEXT, space_id TEXT, cwds TEXT,
            next_run_at INTEGER, updated_at INTEGER, created_at INTEGER,
            deleted_at INTEGER
        );
        CREATE TABLE automation_runtime_state (
            automation_id TEXT PRIMARY KEY, last_run_at INTEGER, running INTEGER
        );
        CREATE TABLE hub_copy_map (
            kind TEXT NOT NULL, origin_id TEXT NOT NULL, copy_id TEXT NOT NULL,
            from_uid TEXT NOT NULL, to_uid TEXT NOT NULL, created_at INTEGER NOT NULL,
            PRIMARY KEY (kind, origin_id, to_uid)
        );",
    )
    .unwrap();
    // 目标账号 B：两个活跃工程（E:/AI-Team 与 E:/AI-Team-Gateway）
    c.execute_batch(&format!(
        "INSERT INTO spaces (id,name,user_id,primary_folder_path,create_folder_path,deleted_at) VALUES
            ('sp-b1','AI-Team','{B}','E:/AI-Team','C:/tmp/sp',-1),
            ('sp-b2','AI-Team-Gateway','{B}','E:/AI-Team-Gateway','C:/tmp/sp2',-1);"
    ))
    .unwrap();
    Env { dir, db, conn: c }
}

fn count(conn: &Connection, sql: &str, p: &[&dyn rusqlite::ToSql]) -> i64 {
    conn.query_row(sql, p, |r| r.get::<_, i64>(0)).unwrap()
}

fn insert_auto(
    env: &Env,
    id: &str,
    owner: &str,
    name: &str,
    status: &str,
    space: Option<&str>,
    cwds: &str,
    updated: i64,
    nr: Option<i64>,
) {
    env.conn
        .execute(
            "INSERT INTO automations (id,name,prompt,rrule,status,owner_user_id,space_id,cwds,next_run_at,updated_at,created_at,deleted_at)
             VALUES (?1,?2,'prompt','FREQ=DAILY;BYHOUR=7;BYMINUTE=0',?3,?4,?5,?6,?7,?8,100,NULL)",
            rusqlite::params![id, name, status, owner, space, cwds, nr, updated],
        )
        .unwrap();
}

// ---------- rrule 计算 ----------

#[test]
fn rrule_weekly_multiple_hours_picks_next_future() {
    // 2026-12-18 是周五；本地时间 21:00:00
    let now = Local.with_ymd_and_hms(2026, 12, 18, 21, 0, 0).unwrap().timestamp_millis();
    let rr = "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR;BYHOUR=10,13;BYMINUTE=0";
    let next = next_run_from_rrule(rr, now).unwrap();
    let dt = Local.timestamp_millis_opt(next).unwrap();
    assert_eq!(dt.weekday(), chrono::Weekday::Mon);
    assert_eq!((dt.hour(), dt.minute()), (10, 0));
    assert!(next > now);
    // 周一下午 13:00 之前，结果应为周一 10:00（之后会命中 13:00 吗？for d 循环先找到最早）
    let now2 = Local.with_ymd_and_hms(2026, 12, 21, 9, 0, 0).unwrap().timestamp_millis();
    let n2 = next_run_from_rrule(rr, now2).unwrap();
    let d2 = Local.timestamp_millis_opt(n2).unwrap();
    assert_eq!((d2.hour(), d2.minute()), (10, 0));
}

#[test]
fn rrule_daily_and_hourly() {
    let now = Local.with_ymd_and_hms(2026, 12, 18, 7, 30, 0).unwrap().timestamp_millis();
    let n = next_run_from_rrule("FREQ=DAILY;BYHOUR=7;BYMINUTE=0", now).unwrap();
    assert_eq!(Local.timestamp_millis_opt(n).unwrap().day(), 19);

    let now2 = Local.with_ymd_and_hms(2026, 12, 18, 21, 12, 30).unwrap().timestamp_millis();
    let n2 = next_run_from_rrule("FREQ=HOURLY;INTERVAL=1;BYMINUTE=0,30", now2).unwrap();
    let d2 = Local.timestamp_millis_opt(n2).unwrap();
    assert_eq!((d2.hour(), d2.minute()), (21, 30));
}

#[test]
fn rrule_exdate_is_skipped() {
    let now = Local.with_ymd_and_hms(2026, 12, 18, 7, 30, 0).unwrap().timestamp_millis();
    // 计算「下一个 07:00」对应的 UTC 时间，把它列为 EXDATE
    let n0 = next_run_from_rrule("FREQ=DAILY;BYHOUR=7;BYMINUTE=0", now).unwrap();
    let d0 = Local.timestamp_millis_opt(n0).unwrap();
    let ex = d0.with_nanosecond(0).unwrap().naive_utc().format("%Y%m%dT%H%M%SZ").to_string();
    let rr = format!("FREQ=DAILY;BYHOUR=7;BYMINUTE=0\nEXDATE:{ex}");
    let n = next_run_from_rrule(&rr, now).unwrap();
    assert_eq!(n - n0, 24 * 3600 * 1000, "EXDATE 当天应被跳过，顺延一天");
}

// ---------- activate_account_automations ----------

#[test]
fn switching_activates_target_and_pauses_others() {
    let env = setup("switch");
    let fut = now_ms() + 3_600_000;
    // B 名下 2 条；A 名下 2 条（原 ACTIVE）
    insert_auto(&env, "b100", B, "100 盘中巡检 · 10:00", "PAUSED", None, r#"["E:/AI-Team"]"#, 10, None);
    insert_auto(&env, "b102", B, "102 每小时复评", "PAUSED", None, r#"["E:/AI-Team"]"#, 10, None);
    insert_auto(&env, "a100", A, "100 盘中巡检 · 10:00", "ACTIVE", None, r#"["E:/AI-Team"]"#, 10, Some(fut));
    insert_auto(&env, "a102", A, "102 每小时复评", "ACTIVE", None, r#"["E:/AI-Team"]"#, 10, Some(fut));

    // 给 B 的 b100 预置一个未来 next_run_at（应保留不重算）
    env.conn
        .execute("UPDATE automations SET next_run_at=?1 WHERE id='b100'", [fut])
        .unwrap();

    let r = activate_account_automations(&env.db, B).unwrap();
    assert_eq!(r["ok"], true);
    assert_eq!(r["activated"].as_i64(), Some(2), "B 的 2 条任务应全部启用");
    assert_eq!(r["paused_others"].as_i64(), Some(2), "A 的 2 条任务应全部暂停");
    assert_eq!(r["space_bound"].as_i64(), Some(2), "space_id 为空应按 cwd 回填到 E:/AI-Team 工程");

    // 验证 B 全 ACTIVE 且 next_run_at > now
    assert_eq!(
        count(&env.conn, "SELECT COUNT(*) FROM automations WHERE owner_user_id=?1 AND status='ACTIVE'", &[&B]),
        2
    );
    assert_eq!(
        count(&env.conn, "SELECT COUNT(*) FROM automations WHERE owner_user_id=?1 AND next_run_at > ?2", &[&B, &now_ms()]),
        2,
        "B 的两条任务都要有未来的 next_run_at"
    );
    // b100 预置的未来值应保留
    let nr: Option<i64> = env
        .conn
        .query_row("SELECT next_run_at FROM automations WHERE id='b100'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(nr, Some(fut));
    // B 的 space_id 全部指向 E:/AI-Team 工程 sp-b1
    assert_eq!(
        count(&env.conn, "SELECT COUNT(*) FROM automations WHERE owner_user_id=?1 AND space_id='sp-b1'", &[&B]),
        2
    );

    // 验证 A 全 PAUSED 且 next_run_at 被清空
    assert_eq!(
        count(&env.conn, "SELECT COUNT(*) FROM automations WHERE owner_user_id=?1 AND status='PAUSED' AND next_run_at IS NULL", &[&A]),
        2
    );

    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn duplicate_automations_are_merged_and_session_tags_rewritten() {
    let env = setup("dedup");
    // B 名下有 2 份同名「闲鱼」：旧 x-dup（无工程、更早更新）与新 x-keep（有工程、更新）
    insert_auto(&env, "x-keep", B, "闲鱼发布", "PAUSED", Some("sp-b1"), r#"["E:/AI-Team"]"#, 500, None);
    insert_auto(&env, "x-dup", B, "闲鱼发布", "PAUSED", None, r#"["E:/AI-Team"]"#, 100, None);
    env.conn
        .execute("INSERT INTO sessions (id,user_id,session_settings) VALUES ('s1',?1,'{\"automationId\":\"x-dup\"}')", [B])
        .unwrap();
    env.conn
        .execute(
            "INSERT INTO hub_copy_map (kind,origin_id,copy_id,from_uid,to_uid,created_at) VALUES ('automation','orig','x-dup',?1,?2,1)",
            rusqlite::params![A, B],
        )
        .unwrap();
    env.conn
        .execute("INSERT INTO automation_runtime_state VALUES ('x-dup',1,0)", [])
        .unwrap();

    let r = activate_account_automations(&env.db, B).unwrap();
    assert_eq!(r["deduped"].as_i64(), Some(1), "应合并 1 条同名重复");
    assert_eq!(r["activated"].as_i64(), Some(1), "只保留 1 条有效任务并启用");

    // 保留者是有工程且最近更新的 x-keep
    assert_eq!(
        count(&env.conn, "SELECT COUNT(*) FROM automations WHERE owner_user_id=?1 AND deleted_at IS NULL", &[&B]),
        1
    );
    let keeper_id: String = env
        .conn
        .query_row("SELECT id FROM automations WHERE owner_user_id=?1 AND deleted_at IS NULL", [B], |r| r.get(0))
        .unwrap();
    assert_eq!(keeper_id, "x-keep");
    // 重复行已软删
    assert_eq!(
        count(&env.conn, "SELECT COUNT(*) FROM automations WHERE id='x-dup' AND deleted_at IS NOT NULL", &[]),
        1
    );
    // 会话标签、复制映射归并到 keeper，重复行 runtime 删除
    let ss: String = env
        .conn
        .query_row("SELECT session_settings FROM sessions WHERE id='s1'", [], |r| r.get(0))
        .unwrap();
    assert!(ss.contains("x-keep"), "会话标签应改写为 keeper: {ss}");
    assert!(!ss.contains("x-dup"), "会话标签不应再引用被合并行: {ss}");
    let cm: String = env
        .conn
        .query_row("SELECT copy_id FROM hub_copy_map WHERE kind='automation' AND origin_id='orig'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(cm, "x-keep", "复制映射应指向 keeper");
    assert_eq!(
        count(&env.conn, "SELECT COUNT(*) FROM automation_runtime_state WHERE automation_id='x-dup'", &[]),
        0
    );

    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn no_automations_table_is_skipped_not_error() {
    let dir = std::env::temp_dir().join(format!("hub-tasks-empty-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = dir.join("workbuddy.db");
    let _ = Connection::open(&db).unwrap();
    let r = activate_account_automations(&db, B).unwrap();
    assert_eq!(r["ok"], true);
    assert_eq!(r["skipped"], true);
    let _ = std::fs::remove_dir_all(&dir);
}
