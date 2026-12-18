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
         );
         CREATE TABLE hub_copy_map (
            kind TEXT NOT NULL, origin_id TEXT NOT NULL, copy_id TEXT NOT NULL,
            from_uid TEXT NOT NULL, to_uid TEXT NOT NULL, created_at INTEGER NOT NULL,
            PRIMARY KEY (kind, origin_id, to_uid)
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

// ================= v0.7.29 回归测试：任务状态、工程归属、会话标签 =================
// 真实 5.13.2 库的 schema 比上面 setup() 更宽（automations 有 status/next_run_at/space_id/cwds，
// 还有 space_folders 表、sessions.session_settings JSON）。以下用「宽表」夹具复现
// 实测的三个缺陷：任务副本全是 PAUSED、副本工程没有 folder 行、后台会话仍挂源账号任务 id。

struct RichEnv {
    dir: PathBuf,
    db: PathBuf,
    home: PathBuf,
    conn: Connection,
}

fn setup_rich(tag: &str) -> RichEnv {
    let dir = std::env::temp_dir().join(format!("hub-follow-rich-{}-{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&dir);
    let db = dir.join("workbuddy.db");
    let home = dir.join("wbhome");
    std::fs::create_dir_all(&home).unwrap();
    let c = Connection::open(&db).unwrap();
    c.execute_batch(
        "CREATE TABLE sessions (
            id TEXT PRIMARY KEY, cwd TEXT, user_id TEXT, title TEXT,
            status TEXT, created_at INTEGER, space_id TEXT,
            is_background_automation INTEGER, session_settings TEXT
         );
         CREATE TABLE spaces (
            id TEXT PRIMARY KEY, name TEXT, user_id TEXT,
            primary_folder_path TEXT, create_folder_path TEXT, deleted_at INTEGER,
            status TEXT, last_activity_at INTEGER, primary_library_node_id TEXT
         );
         CREATE TABLE space_folders (
            space_id TEXT, path TEXT, sort_order INTEGER, type TEXT, display_name TEXT
         );
         CREATE TABLE automations (
            id TEXT PRIMARY KEY, name TEXT, prompt TEXT, status TEXT,
            owner_user_id TEXT, deleted_at INTEGER, space_id TEXT, cwds TEXT,
            rrule TEXT, next_run_at INTEGER, updated_at INTEGER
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
    // 源账号 d060 风格：
    //  - 工程 sp-A（E:/AI-Team）+ space_folders 一行
    //  - 任务名「任务1」有 3 条同名历史行：两条 PAUSED 旧行 + 一条 ACTIVE 行（带 next_run_at）
    //  - 任务名「任务2」只有一条 PAUSED
    //  - 1 条后台自动化会话，session_settings 里 automationId 指向 ACTIVE 那条
    // 目标账号 f0b 风格：自己已有一个同路径工程 sp-B（无 space_folders），
    //  - 1 条「外来」会话指向源账号的 sp-A（切号遗留）
    let active_a1 = "a1-active";
    let paused_a1 = "a1-paused";
    c.execute_batch(&format!(
        "INSERT INTO spaces (id,name,user_id,primary_folder_path,create_folder_path,deleted_at,status,last_activity_at) VALUES
            ('sp-A','AI-Team','{A}','E:/AI-Team','C:/wb/spaces/a',-1,'active',500),
            ('sp-B','AI-Team','{B}','E:/AI-Team','C:/wb/spaces/b',-1,'active',600);
         INSERT INTO space_folders (space_id,path,sort_order,type,display_name) VALUES
            ('sp-A','E:/AI-Team',0,'local',NULL);
         INSERT INTO automations (id,name,prompt,status,owner_user_id,deleted_at,space_id,cwds,rrule,next_run_at,updated_at) VALUES
            ('{paused_a1}','任务1','p1','PAUSED','{A}',NULL,NULL,'[\"E:/AI-Team\"]','FREQ=WEEKLY;BYHOUR=10',NULL,200),
            ('{active_a1}','任务1','p1','ACTIVE','{A}',NULL,NULL,'[\"E:/AI-Team\"]','FREQ=WEEKLY;BYHOUR=10',99000,100),
            ('a1-paused-2','任务1','p1','PAUSED','{A}',NULL,NULL,'[\"E:/AI-Team\"]','FREQ=WEEKLY;BYHOUR=10',NULL,300),
            ('a2','任务2','p2','PAUSED','{A}',NULL,NULL,'[\"E:/AI-Team\"]','FREQ=DAILY;BYHOUR=7',NULL,100);
         INSERT INTO sessions (id,cwd,user_id,title,status,created_at,space_id,is_background_automation,session_settings) VALUES
            ('s-auto','E:/AI-Team','{A}','自动化会话','completed',10,'sp-A',1,
             '{{\"conversationTags\":{{\"automationId\":\"{active_a1}\",\"subRunId\":\"{active_a1}:123:0\"}}}}'),
            ('s-plain','E:/AI-Team','{A}','普通会话','completed',20,'sp-A',0,NULL),
            ('s-foreign','E:/AI-Team','{B}','外来会话','completed',30,'sp-A',0,NULL);"
    ))
    .unwrap();
    RichEnv { dir, db, home, conn: c }
}

#[test]
fn automation_copy_picks_active_row_not_paused_duplicate() {
    let env = setup_rich("auto-active");
    let r = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();
    assert_eq!(r["automations"].as_i64(), Some(2), "两个任务名各复制一份");

    // 目标账号的「任务1」必须是 ACTIVE 且有 next_run_at（旧实现会挑到 PAUSED 旧行）
    let row: (String, Option<i64>, Option<String>) = env
        .conn
        .query_row(
            "SELECT status, next_run_at, space_id FROM automations WHERE owner_user_id=?1 AND name='任务1'",
            [B],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(row.0, "ACTIVE", "源侧有 ACTIVE 同名行时必须复制 ACTIVE 状态");
    assert_eq!(row.1, Some(99000), "next_run_at 要随源一起带过来，否则调度器不排它");
    // 任务 space_id 回填到目标自己的同路径工程 sp-B（不是源 sp-A，也不能是 NULL）
    assert_eq!(row.2.as_deref(), Some("sp-B"), "任务应归位到目标账号自己的同路径工程");

    // 目标「任务2」保持源状态 PAUSED，不能凭空调成 ACTIVE
    let st2: String = env
        .conn
        .query_row("SELECT status FROM automations WHERE owner_user_id=?1 AND name='任务2'", [B], |r| r.get(0))
        .unwrap();
    assert_eq!(st2, "PAUSED");

    // 再切一次（幂等）：不新增副本，且已 ACTIVE 的副本不会被改回 PAUSED
    let r2 = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();
    assert_eq!(r2["automations"].as_i64(), Some(0), "重复复制不应再加任务");
    let n: i64 = count(&env.conn, "SELECT COUNT(*) FROM automations WHERE owner_user_id=?1 AND name='任务1'", &[&B]);
    assert_eq!(n, 1, "同名任务在目标侧只应有一份");

    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn existing_paused_copy_is_reactivated_when_source_is_active() {
    // 复现本机 f0b13e51 的现状：副本已存在但当初复制成了 PAUSED（源侧旧行被选中）。
    let env = setup_rich("auto-fixup");
    // 先手工造一条 B 的 PAUSED 副本并登记映射（模拟旧版本拷贝结果）
    env.conn
        .execute_batch(
            "INSERT INTO automations (id,name,prompt,status,owner_user_id,deleted_at,space_id,cwds,rrule,next_run_at,updated_at) VALUES
                ('b-copy-1','任务1','p1','PAUSED','uid-bbbb',NULL,NULL,'[\"E:/AI-Team\"]','FREQ=WEEKLY;BYHOUR=10',NULL,50);
             INSERT INTO hub_copy_map (kind,origin_id,copy_id,from_uid,to_uid,created_at) VALUES
                ('automation','a1-active','b-copy-1','uid-aaaa','uid-bbbb',1);",
        )
        .unwrap();
    let r = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();
    assert_eq!(r["automations"].as_i64(), Some(1), "任务2 仍需新建；任务1 复用已有副本");
    assert_eq!(r["automations_updated"].as_i64(), Some(1), "已有 PAUSED 副本应按源 ACTIVE 状态升级");
    let row: (String, Option<i64>, Option<String>) = env
        .conn
        .query_row(
            "SELECT status, next_run_at, space_id FROM automations WHERE id='b-copy-1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(row.0, "ACTIVE");
    assert_eq!(row.1, Some(99000));
    assert_eq!(row.2.as_deref(), Some("sp-B"));
    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn space_folders_are_copied_for_same_path_reuse() {
    let env = setup_rich("folders");
    let r = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();
    // sp-A 与 sp-B 同名同路径 → 复用 sp-B，不新建工程
    assert_eq!(r["spaces"].as_i64(), Some(0), "同名同路径工程应复用，不重复造");
    let n: i64 = env
        .conn
        .query_row("SELECT COUNT(*) FROM space_folders WHERE space_id='sp-B'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 1, "目标账号复用的工程必须补上 space_folders 行（否则客户端工程目录路由缺失）");
    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn foreign_space_sessions_are_adopted_by_targets_own_space() {
    let env = setup_rich("adopt");
    let r = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();
    assert!(r["adopted_sessions"].as_i64().unwrap_or(0) >= 1, "应把外来会话归位到目标自己的工程");
    // 旧会话 s-foreign 不再指向源账号的 sp-A
    let sp: Option<String> = env
        .conn
        .query_row("SELECT space_id FROM sessions WHERE id='s-foreign'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(sp.as_deref(), Some("sp-B"), "指向别人工程的会话应重定向到目标同路径工程");
    // 新复制的普通会话也落在目标自己的工程上
    let new_sp: Option<String> = env
        .conn
        .query_row(
            "SELECT space_id FROM sessions WHERE user_id=?1 AND title='普通会话' AND id <> 's-plain'",
            [B],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(new_sp.as_deref(), Some("sp-B"));
    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn session_settings_automation_id_is_rewritten_to_target_copy() {
    let env = setup_rich("settings");
    let _ = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();
    // 找到目标账号里由 s-auto 复制出的那条后台会话
    let (sid, settings): (String, Option<String>) = env
        .conn
        .query_row(
            "SELECT id, session_settings FROM sessions WHERE user_id=?1 AND title='自动化会话' AND id <> 's-auto'",
            [B],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_ne!(sid, "s-auto");
    let raw = settings.expect("后台会话应保留 session_settings");
    // 目标账号的「任务1」副本 id
    let new_aid: String = env
        .conn
        .query_row("SELECT id FROM automations WHERE owner_user_id=?1 AND name='任务1'", [B], |r| r.get(0))
        .unwrap();
    assert!(raw.contains(&new_aid), "会话标签里的 automationId 应改写为目标账号的副本 id，实际: {raw}");
    assert!(!raw.contains("a1-active"), "不应再引用源账号任务 id: {raw}");
    assert!(raw.contains(&format!("{new_aid}:123:0")), "subRunId 前缀也应同步改写: {raw}");
    let _ = std::fs::remove_dir_all(&env.dir);
}

// ================= v0.7.30 回归测试：单一工程 + 任务内容同步去重 =================

#[test]
fn copied_sessions_all_land_in_single_target_space() {
    // 源账号有多个工程（sp-A / sp-A2），目标账号已有自己的工程 sp-B；
    // 复制后所有副本会话（含目标原先指向源工程的外来会话）都应归到目标唯一工程 sp-B。
    let env = setup_rich("unify-space");
    env.conn
        .execute_batch(&format!(
            "INSERT INTO spaces (id,name,user_id,primary_folder_path,create_folder_path,deleted_at,status,last_activity_at) VALUES
                ('sp-A2','AI-Team-2','{A}','E:/AI-Team-2','C:/wb/spaces/a2',-1,'active',400);
             INSERT INTO sessions (id,cwd,user_id,title,status,created_at,space_id,is_background_automation,session_settings) VALUES
                ('s-other','E:/AI-Team','{A}','第二工程会话','completed',40,'sp-A2',0,NULL);"
        ))
        .unwrap();
    let r = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();
    assert_eq!(r["unified_space"].as_str(), Some("sp-B"), "目标账号唯一工程应为已有工程 sp-B");

    // 目标账号所有会话的 space_id 必须是 sp-B（没有 NULL、没有指向源工程）
    let not_unified: i64 = count(
        &env.conn,
        "SELECT COUNT(*) FROM sessions WHERE user_id=?1 AND COALESCE(space_id,'')<>'sp-B'",
        &[&B],
    );
    assert_eq!(not_unified, 0, "所有会话必须归到同一个工程 sp-B");
    let total_b: i64 = count(&env.conn, "SELECT COUNT(*) FROM sessions WHERE user_id=?1", &[&B]);
    assert!(total_b >= 4, "B 应有自己的 + 3 条复制会话，实际 {total_b}");
    // 源会话仍指向各自源工程，未被改动
    let src_other: Option<String> = env
        .conn
        .query_row("SELECT space_id FROM sessions WHERE id='s-other'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(src_other.as_deref(), Some("sp-A2"));
    let _ = std::fs::remove_dir_all(&env.dir);
}

#[test]
fn duplicate_target_automations_are_collapsed_and_content_synced() {
    let env = setup_rich("auto-dedup");
    // 目标账号已有两份同名「任务1」（历史旧副本：一份旧 prompt、一份新 prompt），
    // 源侧最新「任务1」prompt 为 'p1-latest'、rrule 已更新。
    env.conn
        .execute(
            "UPDATE automations SET prompt='p1-latest', rrule='FREQ=DAILY;BYHOUR=9', updated_at=999 WHERE id='a1-active'",
            [],
        )
        .unwrap();
    env.conn
        .execute_batch(&format!(
            "INSERT INTO automations (id,name,prompt,status,owner_user_id,deleted_at,space_id,cwds,rrule,next_run_at,updated_at) VALUES
                ('b-old-1','任务1','p1-old','PAUSED','{B}',NULL,NULL,'[\"E:/AI-Team\"]','FREQ=WEEKLY;BYHOUR=10',NULL,10),
                ('b-old-2','任务1','p1-old2','PAUSED','{B}',NULL,'sp-B','[\"E:/AI-Team\"]','FREQ=WEEKLY;BYHOUR=10',NULL,20);"
        ))
        .unwrap();

    let r = copy_account_data_in_db(&env.db, &env.home, A, B).unwrap();
    assert!(r["automations_deduped"].as_i64().unwrap_or(0) >= 1, "同名重复任务应被合并");

    // B 名下「任务1」只剩一条有效行（保留有工程的 b-old-2），且 prompt/rrule 已同步到源最新
    let n: i64 = count(
        &env.conn,
        "SELECT COUNT(*) FROM automations WHERE owner_user_id=?1 AND name='任务1' AND deleted_at IS NULL",
        &[&B],
    );
    assert_eq!(n, 1, "同名任务每账号只保留一份");
    let row: (String, String, String) = env
        .conn
        .query_row(
            "SELECT id, prompt, rrule FROM automations WHERE owner_user_id=?1 AND name='任务1' AND deleted_at IS NULL",
            [B],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(row.0, "b-old-2", "应保留有工程且最近更新的那份");
    assert_eq!(row.1, "p1-latest", "任务内容（prompt）应与源最新版一致");
    assert_eq!(row.2, "FREQ=DAILY;BYHOUR=9", "rrule 也应随源同步");
    // 被合并的旧行已软删
    let dup_deleted: Option<i64> = env
        .conn
        .query_row("SELECT deleted_at FROM automations WHERE id='b-old-1'", [], |r| r.get(0))
        .unwrap();
    assert!(dup_deleted.is_some(), "重复行应软删而不是硬删");
    let _ = std::fs::remove_dir_all(&env.dir);
}
