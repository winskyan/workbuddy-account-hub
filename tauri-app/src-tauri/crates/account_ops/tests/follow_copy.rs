//! 跨账号「复制跟随」引擎测试（v0.7.27）
//!
//! 全部跑在临时 db + 临时目录上，绝不触碰真实 ~/.workbuddy/workbuddy.db。
//! 覆盖本人明确的三项决定：
//!   1. 复制不是转移——源账号一行不动，两个号各留一份；
//!   2. 完整正文（含工具调用记录）复制且 id 重写；
//!   3. 自动去重——来回切换不滚雪球。
//! 以及定时任务每账号一份、owner 归自己、分组映射。

use account_ops::copy_account_data_in_db;
use rusqlite::Connection;
use std::path::PathBuf;

const A: &str = "uid-aaaa";
const B: &str = "uid-bbbb";

struct Env {
    dir: PathBuf,
    db: PathBuf,
    home: PathBuf,
    conn: Connection,
}

fn setup(tag: &str) -> Env {
    let dir = std::env::temp_dir().join(format!("hub-follow-{}-{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&dir);
    let db = dir.join("workbuddy.db");
    let home = dir.join("wbhome");
    std::fs::create_dir_all(&home).unwrap();
    let c = Connection::open(&db).unwrap();
    c.execute_batch(
        "CREATE TABLE sessions (
            id TEXT PRIMARY KEY, cwd TEXT, user_id TEXT, title TEXT,
            status TEXT, created_at INTEGER, space_id TEXT
         );
         CREATE TABLE session_usage (
            session_id TEXT PRIMARY KEY, used INTEGER, size INTEGER
         );
         CREATE TABLE spaces (
            id TEXT PRIMARY KEY, name TEXT, user_id TEXT,
            primary_folder_path TEXT, create_folder_path TEXT, deleted_at INTEGER
         );
         CREATE TABLE automations (
            id TEXT PRIMARY KEY, name TEXT, prompt TEXT, status TEXT,
            owner_user_id TEXT, deleted_at INTEGER
         );
         CREATE TABLE automation_runtime_state (
            automation_id TEXT PRIMARY KEY, last_run_at INTEGER, running INTEGER
         );",
    )
    .unwrap();
    // 源账号 2 条会话（其中一条带分组），1 分组，2 任务；目标账号 1 条自己的会话
    c.execute_batch(&format!(
        "INSERT INTO spaces (id,name,user_id,create_folder_path,deleted_at) VALUES
            ('sp-A','分组A','{A}','/w/a',-1);
         INSERT INTO sessions (id,cwd,user_id,title,status,created_at,space_id) VALUES
            ('s1','/w','{A}','会话A1','completed',100,'sp-A'),
            ('s2','/w','{A}','会话A2','completed',200,NULL),
            ('b1','/w','{B}','会话B1','completed',300,NULL);
         INSERT INTO session_usage (session_id,used,size) VALUES ('s1',10,100),('s2',20,200);
         INSERT INTO automations (id,name,prompt,status,owner_user_id,deleted_at) VALUES
            ('a1','任务1','做任务1','ACTIVE','{A}',NULL),
            ('a2','任务2','做任务2','PAUSED','{A}',NULL);
         INSERT INTO automation_runtime_state (automation_id,last_run_at,running) VALUES
            ('a1',999,1);"
    ))
    .unwrap();
    Env { dir, db, home, conn: c }
}

fn seed_body(env: &Env, sid: &str) -> PathBuf {
    let proj = env.home.join("projects").join("w");
    std::fs::create_dir_all(proj.join(sid).join("tool-results")).unwrap();
    // 正文里多次出现 sid（模拟真实 jsonl 的 sessionId 引用）
    let jsonl = format!(
        "{{\"id\":\"m1\",\"sessionId\":\"{sid}\",\"type\":\"message\",\"note\":\"{sid} again\"}}\n{{\"sessionId\":\"{sid}\"}}\n"
    );
    std::fs::write(proj.join(format!("{sid}.jsonl")), jsonl).unwrap();
    std::fs::write(
        proj.join(format!("{sid}.acp-session.json")),
        format!("{{\"acpSessionId\":\"{sid}\"}}"),
    )
    .unwrap();
    std::fs::write(
        proj.join(sid).join("tool-results").join("r.txt"),
        format!("result for {sid}"),
    )
    .unwrap();
    std::fs::create_dir_all(env.home.join("file-history").join(sid)).unwrap();
    std::fs::write(
        env.home.join("file-history").join(sid).join("h.txt"),
        format!("history {sid}"),
    )
    .unwrap();
    proj
}

fn count(conn: &Connection, sql: &str, p: &[&dyn rusqlite::ToSql]) -> i64 {
    conn.query_row(sql, p, |r| r.get::<_, i64>(0)).unwrap()
}

#[test]
fn copy_keeps_source_untouched_and_creates_independent_copies() {
    let env = setup("keep");
    seed_body(&env, "s1");
    seed_body(&env, "s2");

    let r = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();
    assert_eq!(r["sessions"].as_i64(), Some(2), "应复制 A 的 2 条会话");
    assert_eq!(r["bodies"].as_i64().unwrap_or(0) > 0, true, "应复制正文文件");

    // 源账号一行不动
    assert_eq!(count(&env.conn, "SELECT COUNT(*) FROM sessions WHERE user_id=?1", &[&A]), 2);
    assert_eq!(count(&env.conn, "SELECT COUNT(*) FROM automations WHERE owner_user_id=?1", &[&A]), 2);
    assert_eq!(count(&env.conn, "SELECT COUNT(*) FROM spaces WHERE user_id=?1", &[&A]), 1);
    // 目标账号拿到独立副本（含它原有 1 条，共 3 条会话、2 任务、1 分组）
    assert_eq!(count(&env.conn, "SELECT COUNT(*) FROM sessions WHERE user_id=?1", &[&B]), 3);
    assert_eq!(count(&env.conn, "SELECT COUNT(*) FROM automations WHERE owner_user_id=?1", &[&B]), 2);
    assert_eq!(count(&env.conn, "SELECT COUNT(*) FROM spaces WHERE user_id=?1", &[&B]), 1);

    // 副本使用新 id（B 下不能出现 s1/s2 原 id）
    let reused: i64 = count(
        &env.conn,
        "SELECT COUNT(*) FROM sessions WHERE user_id=?1 AND id IN ('s1','s2')",
        &[&B],
    );
    assert_eq!(reused, 0, "副本必须新建 id，不能复用源 id");

    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn automation_owner_is_target_and_runtime_running_reset() {
    let env = setup("auto");
    let _ = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();

    // B 的名下任务 owner 必须是 B 自己，且不是复用 a1/a2 的 id
    let bad: i64 = count(
        &env.conn,
        "SELECT COUNT(*) FROM automations WHERE owner_user_id=?1 AND id IN ('a1','a2')",
        &[&B],
    );
    assert_eq!(bad, 0);
    // running 状态被清零（防止两账号同时跑同一任务）
    let running: i64 = env
        .conn
        .query_row("SELECT COALESCE(SUM(running),0) FROM automation_runtime_state r JOIN automations a ON a.id=r.automation_id WHERE a.owner_user_id=?1", [B], |r| r.get(0))
        .unwrap();
    assert_eq!(running, 0, "副本任务的 running 必须为 0");

    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn body_files_get_new_ids_and_rewritten_content() {
    let env = setup("body");
    let proj = seed_body(&env, "s1");
    let _ = seed_body(&env, "s2");
    let r = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();
    assert!(r["bodies"].as_i64().unwrap_or(0) > 0);

    // 找到 B 名下由 s1 复制出的会话 id（title 相同、owner=B）
    let new_id: String = env
        .conn
        .query_row(
            "SELECT id FROM sessions WHERE user_id=?1 AND title='会话A1' LIMIT 1",
            [B],
            |r| r.get(0),
        )
        .unwrap();

    // 正文文件按新 id 命名
    assert!(proj.join(format!("{new_id}.jsonl")).exists(), "新 id 的 jsonl 应存在");
    assert!(proj.join(format!("{new_id}.acp-session.json")).exists());
    assert!(proj.join(&new_id).join("tool-results").join("r.txt").exists());
    assert!(env.home.join("file-history").join(&new_id).join("h.txt").exists());

    // 内容里的旧 id 被重写为新 id（不应再残留 s1）
    let body = std::fs::read_to_string(proj.join(format!("{new_id}.jsonl"))).unwrap();
    assert!(!body.contains("\"s1\""), "正文内旧 session id 应被重写: {body}");
    assert!(body.contains(&new_id), "正文内应含新 id");
    let acp = std::fs::read_to_string(proj.join(format!("{new_id}.acp-session.json"))).unwrap();
    assert!(acp.contains(&new_id) && !acp.contains("\"s1\""));
    let tool = std::fs::read_to_string(proj.join(&new_id).join("tool-results").join("r.txt")).unwrap();
    assert!(tool.contains(&new_id) && !tool.contains("s1"));

    // 源文件保持原样（未被改写）
    let orig = std::fs::read_to_string(proj.join("s1.jsonl")).unwrap();
    assert!(orig.contains("s1"), "源正文不能被改动");

    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn idempotent_round_trip_does_not_multiply() {
    let env = setup("idem");
    seed_body(&env, "s1");
    seed_body(&env, "s2");

    let r1 = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();
    assert_eq!(r1["sessions"].as_i64(), Some(2));
    // 第二次 A→B：目标已持副本，应全部跳过
    let r2 = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();
    assert_eq!(r2["sessions"].as_i64(), Some(0), "重复 A→B 不应再复制会话");
    assert_eq!(r2["skipped_sessions"].as_i64(), Some(2));
    assert_eq!(r2["automations"].as_i64(), Some(0), "重复复制不应再加任务");

    // B→A：A 是原始 owner，B 手里的副本来源就是 A，应全跳过，不产生副本的副本
    let r3 = copy_account_data_in_db(&env.db, &env.home, B, A).unwrap();
    let b_own = count(&env.conn, "SELECT COUNT(*) FROM sessions WHERE user_id=?1 AND id='b1'", &[&B]);
    assert_eq!(b_own, 1);
    // A 仍只有原 2 条（b1 会被复制过去一次，这是预期：B 原生会话给 A 一份）
    assert_eq!(r3["sessions"].as_i64(), Some(1), "B→A 只复制 B 原生会话，不回传 A 来源副本");
    assert_eq!(
        count(&env.conn, "SELECT COUNT(*) FROM sessions WHERE user_id=?1", &[&A]),
        3,
        "第一次往返后 A 应为 原2 + B原生1"
    );

    // 再 A→B：B 已持有 A 原件副本 + 自己的 b1，A 手里的 b1 副本来源是 B → 跳过
    let r4 = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();
    assert_eq!(r4["sessions"].as_i64(), Some(0), "第二次往返不应新增副本");

    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn spaces_mapped_and_same_uid_is_noop() {
    let env = setup("space");
    let r = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();
    assert_eq!(r["spaces"].as_i64(), Some(1));
    // B 的会话里，原先指向 sp-A 的副本会话应指向 B 名下的新分组，而非 sp-A
    let dangling: i64 = count(
        &env.conn,
        "SELECT COUNT(*) FROM sessions WHERE user_id=?1 AND space_id='sp-A'",
        &[&B],
    );
    assert_eq!(dangling, 0, "副本会话不应仍指向源账号分组 id");

    let noop = copy_account_data_in_db(&env.db, &env.home, A, A).unwrap();
    assert_eq!(noop["noop"].as_bool(), Some(true));

    let _ = std::fs::remove_dir_all(&env.dir);
}
