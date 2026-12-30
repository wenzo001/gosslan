//! Migration 专项测试 — 覆盖 S24 规格的 9 个场景。
//!
//! 这些测试直接操作 PRAGMA user_version 和 SQLite 底层，验证：
//!   1. 全新库 → 直接标 DB_VERSION
//!   2. 旧库 user_version=0（有业务表）→ Legacy 检测 + 完整 Migration
//!   3. 旧库从 v1 → 逐版本升到 v6
//!   4. Identity（device_id/密钥）跨 Migration 保留
//!   5. 消息数据跨 Migration 保留
//!   6. 重复启动 → 不重复执行 Migration
//!   7. Migration 成功执行 → 原数据完好 + 新增列存在
//!   8. old_version > DB_VERSION → 拒绝降级（且必须是**带类型**的 InitError::Downgrade）
//!      8b. 拒绝降级**不建任何表** —— 降级判定必须早于 execute_batch(SCHEMA)
//!      8c. 降级文案必须可读可行动（两个版本号 + "数据未被修改" + 该升级）。
//!
//!      非降级错误**没有这份文案可拿** —— `downgrade_message` 只服务降级那一种，
//!      所以"把降级文案套到文件损坏上"这件事在类型上就不成立，不需要测试去禁。
//!   9. Legacy user_version=0 + 空表 → 当作全新库
//!  10. 0-B 索引一族：热查询必须真的走索引（判据是 EXPLAIN 计划，不是"索引存在"）、
//!      新库首启即有（`is_fresh` 跳过迁移 ⇒ 只写在 MIGRATIONS 的索引新库没有）、
//!      老库靠 SCHEMA 自愈（**纯加索引不该写迁移**，两处都写=双份）、
//!      被取代的冗余索引走迁移删掉（且 `outbox.msg_id` 唯一性必须还在）、
//!      热表索引数量封顶（写放大的确定性代理，不用计时断言）。

use rusqlite::{params, Connection, OpenFlags};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use super::{
    apply_todo_tags, ensure_post_schema_shape, get_setting, init, init_with_notices,
    last_migration, list_todo_tag_candidates, run_migrations, set_setting, user_version, InitError,
    DB_VERSION, GROUP_ORPHAN_RETRY_KEY, MIGRATIONS, SCHEMA, TODO_TAG_POOL_RETENTION_DAYS,
};

/// 每个测试创建一个独立临时 DB 文件，避免跨测试污染。
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_db_path() -> PathBuf {
    let mut p = env::temp_dir();
    let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    p.push(format!("gosslan-migration-test-{pid}-{unique}.db"));
    // 清理可能的残留。**备份也要清**：macOS 会复用 PID，而文件名只有 pid+计数器 ⇒
    // 上一次同 PID 的进程若死在 cleanup 之前，这里就会看见它留下的 `.pre-v…` 备份，
    // 「v{from} 必须恰好一份备份」那条判据于是偶发假红（2026-10-25 实测撞过一次）。
    cleanup_db_and_backups(&p);
    p
}

fn read_user_version(conn: &Connection) -> u32 {
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// S24-TEST 1：全新数据库
// ---------------------------------------------------------------------------

#[test]
fn migration_fresh_db_gets_latest_version() {
    let path = temp_db_path();
    let conn = init(&path).expect("init fresh db");

    assert_eq!(
        read_user_version(&conn),
        DB_VERSION,
        "全新库应该直接标到 DB_VERSION={}",
        DB_VERSION
    );

    // 核心表应该都存在
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();

    for required in &[
        "settings",
        "friends",
        "conversations",
        "messages",
        "groups",
        "group_members",
        "outbox",
        "group_outbox",
        "file_transfers",
        "file_outbox",
        "group_files",
        "favorites",
    ] {
        assert!(
            tables.contains(&required.to_string()),
            "全新库缺少必需表 '{}'，实际表: {:?}",
            required,
            tables
        );
    }
}

// ---------------------------------------------------------------------------
// S24-TEST 2：Legacy user_version=0 但有完整旧 Schema
// ---------------------------------------------------------------------------

#[test]
fn migration_legacy_user_version_0_with_tables_runs_all_steps() {
    let path = temp_db_path();
    let conn = Connection::open(&path).unwrap();

    // 手动建 v1 Schema（没有 seq/pinned/scope 等后续列），user_version=0
    conn.execute_batch(
        "CREATE TABLE friends (device_id TEXT PRIMARY KEY, nickname TEXT NOT NULL, added_at INTEGER NOT NULL);
         CREATE TABLE conversations (id TEXT PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, unread INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, msg_id TEXT UNIQUE NOT NULL, conv_id TEXT NOT NULL, sender_id TEXT NOT NULL, receiver_id TEXT NOT NULL, kind TEXT NOT NULL, content TEXT NOT NULL, ts INTEGER NOT NULL);
         CREATE TABLE outbox (id INTEGER PRIMARY KEY AUTOINCREMENT, msg_id TEXT NOT NULL, peer_id TEXT NOT NULL, payload TEXT NOT NULL, created_at INTEGER NOT NULL);
         PRAGMA user_version = 0;",
    )
    .unwrap();

    // 验证 pre-table-count 检测
    let table_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(table_count > 0, "应该检测到有旧表");

    // 关闭再走正式 init 流程
    drop(conn);
    let conn = init(&path).expect("init legacy db");

    assert_eq!(
        read_user_version(&conn),
        DB_VERSION,
        "Legacy 库应该跑完所有 Migration 到 v{}",
        DB_VERSION
    );

    // v1→v2: friends 应该有 x25519_pubkey / ed25519_pubkey
    let has_x = super::column_exists(&conn, "friends", "x25519_pubkey").unwrap();
    let has_y = super::column_exists(&conn, "friends", "ed25519_pubkey").unwrap();
    assert!(has_x && has_y, "v1→v2 应该加了公钥列");

    // v2→v3: messages 应该有 seq
    assert!(
        super::column_exists(&conn, "messages", "seq").unwrap(),
        "v2→v3 应该加了 seq 列"
    );

    // v3→v4: conversations 应该有 pinned
    assert!(
        super::column_exists(&conn, "conversations", "pinned").unwrap(),
        "v3→v4 应该加了 pinned 列"
    );
}

// ---------------------------------------------------------------------------
// S24-TEST 3：多版本升级（v1 → v6 全链路）
// ---------------------------------------------------------------------------

#[test]
fn migration_v1_to_v6_full_chain() {
    let path = temp_db_path();

    // 用 Connection::open 建 v1 Schema 但 user_version=1
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE friends (device_id TEXT PRIMARY KEY, nickname TEXT NOT NULL, added_at INTEGER NOT NULL);
             CREATE TABLE conversations (id TEXT PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, unread INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, msg_id TEXT UNIQUE NOT NULL, conv_id TEXT NOT NULL, sender_id TEXT NOT NULL, receiver_id TEXT NOT NULL, kind TEXT NOT NULL, content TEXT NOT NULL, ts INTEGER NOT NULL);
             CREATE TABLE outbox (id INTEGER PRIMARY KEY AUTOINCREMENT, msg_id TEXT NOT NULL, peer_id TEXT NOT NULL, payload TEXT NOT NULL, created_at INTEGER NOT NULL);
             PRAGMA user_version = 1;",
        )
        .unwrap();
    }

    let conn = init(&path).expect("init v1 db");
    assert_eq!(read_user_version(&conn), DB_VERSION);

    // 逐版本验证所有列都存在
    assert!(super::column_exists(&conn, "friends", "x25519_pubkey").unwrap());
    assert!(super::column_exists(&conn, "friends", "ed25519_pubkey").unwrap());
    assert!(super::column_exists(&conn, "messages", "seq").unwrap());
    assert!(super::column_exists(&conn, "conversations", "pinned").unwrap());
    assert!(super::column_exists(&conn, "group_files", "scope").unwrap_or(true));
    // group_files 可能不存在于这个最小 Schema
}

// ---------------------------------------------------------------------------
// S24-TEST 4：Identity 保留
// ---------------------------------------------------------------------------

#[test]
fn migration_preserves_identity_data() {
    let path = temp_db_path();

    // 建一个有 identity（存 settings 里）的旧库
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE friends (device_id TEXT PRIMARY KEY, nickname TEXT NOT NULL, added_at INTEGER NOT NULL);
             PRAGMA user_version = 0;",
        )
        .unwrap();

        // 模拟 identity 数据（实际代码存在 settings 里）
        conn.execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2)",
            params!("device_id", "test-device-abc123"),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2)",
            params!(
                "x25519_secret",
                "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            ),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO settings(key, value) VALUES (?1, ?2)",
            params!(
                "ed25519_secret",
                "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            ),
        )
        .unwrap();
    }

    let conn = init(&path).expect("init legacy identity db");

    // Identity 必须完整保留
    let device_id: String = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'device_id'",
            [],
            |r| r.get(0),
        )
        .expect("device_id 应该还在");
    assert_eq!(device_id, "test-device-abc123");

    let x25519: String = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'x25519_secret'",
            [],
            |r| r.get(0),
        )
        .expect("x25519_secret 应该还在");
    assert!(x25519.starts_with("01234567"));

    let ed25519: String = conn
        .query_row(
            "SELECT value FROM settings WHERE key = 'ed25519_secret'",
            [],
            |r| r.get(0),
        )
        .expect("ed25519_secret 应该还在");
    assert!(ed25519.starts_with("01234567"));

    assert_eq!(read_user_version(&conn), DB_VERSION);
}

// ---------------------------------------------------------------------------
// S24-TEST 5：消息数据保留
// ---------------------------------------------------------------------------

#[test]
fn migration_preserves_message_data() {
    let path = temp_db_path();

    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE friends (device_id TEXT PRIMARY KEY, nickname TEXT NOT NULL, added_at INTEGER NOT NULL);
             CREATE TABLE conversations (id TEXT PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, unread INTEGER NOT NULL DEFAULT 0);
             CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, msg_id TEXT UNIQUE NOT NULL, conv_id TEXT NOT NULL, sender_id TEXT NOT NULL, receiver_id TEXT NOT NULL, kind TEXT NOT NULL, content TEXT NOT NULL, ts INTEGER NOT NULL);
             CREATE TABLE outbox (id INTEGER PRIMARY KEY AUTOINCREMENT, msg_id TEXT NOT NULL, peer_id TEXT NOT NULL, payload TEXT NOT NULL, created_at INTEGER NOT NULL);
             PRAGMA user_version = 0;",
        )
        .unwrap();

        // 插入 3 条消息
        for (i, content) in ["hello", "world", "test message"].iter().enumerate() {
            conn.execute(
                "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts)
                 VALUES (?1, ?2, ?3, ?4, 'text', ?5, ?6)",
                params!(
                    format!("msg-{i}"),
                    "conv-1",
                    "sender-A",
                    "receiver-B",
                    content,
                    1700000000 + i as i64,
                ),
            )
            .unwrap();
        }

        // 插入 outbox 数据
        conn.execute(
            "INSERT INTO outbox(msg_id, peer_id, payload, created_at) VALUES ('outbox-msg-1', 'peer-X', '{}', 1700000000)",
            [],
        )
        .unwrap();
    }

    let conn = init(&path).expect("init legacy with messages");

    // 消息数量不变
    let msg_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
        .unwrap();
    assert_eq!(msg_count, 3, "3 条消息应该全部保留");

    // 消息内容不变
    let content: String = conn
        .query_row(
            "SELECT content FROM messages WHERE msg_id = 'msg-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(content, "world");

    // outbox 数据保留
    let ob_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ob_count, 1, "outbox 数据应该保留");

    // v2→v3 seq 应该被回填（seq > 0）
    let seq: i64 = conn
        .query_row("SELECT seq FROM messages WHERE msg_id = 'msg-2'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(seq > 0, "v2→v3 应该回填 seq");
}

// ---------------------------------------------------------------------------
// S24-TEST 6：重复启动不重复执行 Migration
// ---------------------------------------------------------------------------

#[test]
fn migration_double_start_does_not_reapply() {
    let path = temp_db_path();

    // 第一次启动
    let conn = init(&path).expect("first init");
    assert_eq!(read_user_version(&conn), DB_VERSION);
    drop(conn);

    // 第二次启动 — Migration 不应该再跑
    let conn = init(&path).expect("second init");
    assert_eq!(
        read_user_version(&conn),
        DB_VERSION,
        "第二次启动 user_version 应该保持不变"
    );

    // 第三次
    let conn = init(&path).expect("third init");
    assert_eq!(read_user_version(&conn), DB_VERSION);
}

// ---------------------------------------------------------------------------
// S24-TEST 7：Migration 成功执行后数据完好 + 新增列存在
// ---------------------------------------------------------------------------

#[test]
fn migration_success_preserves_data_and_adds_columns() {
    let path = temp_db_path();

    // 建 v1 Schema + user_version=1
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE friends (device_id TEXT PRIMARY KEY, nickname TEXT NOT NULL, added_at INTEGER NOT NULL);
             PRAGMA user_version = 1;",
        )
        .unwrap();
        // 这条用例只判"正常跑成功之后原数据完好"，不判回滚 ——
        // 回滚那一格由 `a_failing_migration_step_rolls_back_completely_and_never_advances_the_version` 负责。

        conn.execute(
            "INSERT INTO friends(device_id, nickname, added_at) VALUES ('f1', 'test', 0)",
            [],
        )
        .unwrap();
    }

    // column_exists 守卫让这一步极难自然失败，所以这里只验证：
    // 正常跑成功后 user_version 更新、且 friends 里的数据完好。
    // ⚠️ 函数名里的 success 是"正常路径"的意思，不是"验证过失败路径"。
    let conn = init(&path).expect("init should succeed");
    assert_eq!(read_user_version(&conn), DB_VERSION);

    // 原数据完好
    let n: String = conn
        .query_row(
            "SELECT nickname FROM friends WHERE device_id = 'f1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, "test");

    // v1→v2 新增列也存在
    assert!(super::column_exists(&conn, "friends", "x25519_pubkey").unwrap());
}

// ---------------------------------------------------------------------------
// S24-TEST 8：old_version > DB_VERSION 拒绝降级
// ---------------------------------------------------------------------------

#[test]
fn migration_refuses_downgrade() {
    let path = temp_db_path();

    // 建库后手动把 user_version 设得比 DB_VERSION 大
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE friends (device_id TEXT PRIMARY KEY, nickname TEXT NOT NULL, added_at INTEGER NOT NULL);
             PRAGMA user_version = 99;",
        )
        .unwrap();
    }

    // init 应该返回**带类型的**降级错误（调用方按类型分支，不许按错误字符串猜）
    let err = init(&path).expect_err("user_version=99 > DB_VERSION 应该拒绝打开，实际 Ok");
    assert!(
        matches!(err, InitError::Downgrade { current } if current == 99),
        "必须是 InitError::Downgrade{{current:99}}，实际 {err:?}"
    );

    // 确认数据库没被修改
    let conn = Connection::open(&path).unwrap();
    assert_eq!(
        read_user_version(&conn),
        99,
        "拒绝降级后 user_version 不应被篡改"
    );

    // 原数据完好
    drop(conn);
}

// ---------------------------------------------------------------------------
// S24-TEST 8b：拒绝降级**一个字节都不许写**（"数据未被修改"这句提示的可验证版本）
// ---------------------------------------------------------------------------

/// 这条才是真正拦住"检测写晚了"的那一条。
///
/// `init()` 里降级判定**必须早于** `execute_batch(SCHEMA)`：那句看着只是
/// `CREATE TABLE IF NOT EXISTS`（对已有表无害），但它确实写文件，而且一旦先跑，
/// `downgrade_message()` 里"迁移在写入任何数据之前就已中止"就成了谎话 —— 用户据此
/// 判断"我可以放心装新版本"，所以这句话必须是事实而不是安慰。
#[test]
fn downgrade_refusal_writes_nothing() {
    let path = temp_db_path();
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA user_version = 99;").unwrap();
    }
    assert!(init(&path).is_err(), "v99 数据必须被拒绝");

    let conn = Connection::open(&path).unwrap();
    let tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        tables, 0,
        "拒绝降级时不许建任何表（本机 schema 一旦写进新库，那份数据就回不去了）"
    );
}

// ---------------------------------------------------------------------------
// S24-TEST 8c：降级提示必须可读且可行动（AI_RULES：拒绝必须给解释，不能只是一个错误）
// ---------------------------------------------------------------------------

#[test]
fn downgrade_message_says_who_is_old_and_what_to_do() {
    let msg = InitError::downgrade_message(DB_VERSION + 7);
    // ① 两个版本号都要在场 —— 只说"版本不支持"用户没法判断该装哪个版本
    assert!(msg.contains(&(DB_VERSION + 7).to_string()), "{msg}");
    assert!(msg.contains(&DB_VERSION.to_string()), "{msg}");
    // ② 说清数据没动 + 该干什么
    assert!(msg.contains("没有被修改"), "必须承诺数据未被改动：{msg}");
    assert!(msg.contains("升级"), "必须给出可行动作（升级）：{msg}");
    // ③ 老文案是英文 + 靠 rusqlite 变体名传出，用户读不懂；确认它不再回来
    assert!(
        !msg.contains("refusing to open"),
        "不该把内部报错当用户文案：{msg}"
    );
    assert!(!msg.contains("InvalidParameterName"), "{msg}");
    // ④ 不许出现裸 JSON / 结构体 Debug 输出（同一类"把内部形态露给用户"的问题）
    assert!(!msg.contains('{'), "文案里不该有未替换的占位符：{msg}");
}

// ---------------------------------------------------------------------------
// 0-B：热查询索引。**判据是查询计划，不是"索引存在"** —— 索引建了但查询用不上
// 等于没建（列序不对时 SQLite 会照常 SELECT 出一个全表扫）。
// 五条查询都是抄自生产语句本体，改了生产 SQL 的 WHERE/ORDER BY 这里必须红。
// ---------------------------------------------------------------------------

/// 跑 EXPLAIN QUERY PLAN，把每一行的 detail 拼成一段文本返回。
///
/// 参数个数必须与 SQL 一致：rusqlite 对"多绑"是**报错**而不是忽略，
/// 少写一个占位符就会让这条用例红在错误的原因上（真跑过一次才写下的注释）。
fn query_plan(conn: &Connection, sql: &str, n_params: usize) -> String {
    let nulls: Vec<rusqlite::types::Value> = vec![rusqlite::types::Value::Null; n_params];
    let refs: Vec<&dyn rusqlite::ToSql> = nulls.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
    let mut out = String::new();
    let mut rows = stmt
        .query_map(refs.as_slice(), |r| r.get::<_, String>(3))
        .unwrap();
    while let Some(Ok(detail)) = rows.next() {
        out.push_str(&detail);
        out.push('\n');
    }
    out
}

/// 这五条热查询必须走索引（0-B1 四条 + 0-B2 的会话时间线）。
#[test]
fn hot_queries_use_their_indexes() {
    let path = temp_db_path();
    let conn = init(&path).expect("init fresh db");

    // 每条：(生产 SQL 本体, 绑参个数, 期望出现在计划里的索引名)
    let cases: &[(&str, usize, &str)] = &[
        // db/recalls.rs `is_recalled` —— 在**每条群收件路径**上跑（gossip.rs）
        (
            "SELECT 1 FROM group_recalled_messages WHERE msg_id = ?1",
            1,
            "idx_group_recalled_msg",
        ),
        // db/file_transfer.rs `list_transfers` —— 传输面板首屏。DB-03 之后它分两腿，
        // 每腿一条索引：未完成那条必须命中部分索引（否则只增的历史表要整扫才能捞几行）；
        // 终态那条靠 created_at 索引按序扫、凑够 N 条即停。
        (
            "SELECT id FROM file_transfers WHERE status IN ('pending','active')",
            0,
            "idx_file_transfers_open",
        ),
        (
            "SELECT id FROM file_transfers \
             WHERE status NOT IN ('pending','active') ORDER BY created_at DESC LIMIT ?1",
            1,
            "idx_file_transfers_created",
        ),
        // content/store.rs `list_resumable_for_peer` —— 每次建链
        (
            "SELECT cid FROM content_transfers \
             WHERE peer_id=?1 AND status IN ('queued','active','incomplete') \
             ORDER BY updated_at ASC",
            1,
            "idx_content_transfers_peer",
        ),
        // db/file_offline.rs `list_pending_file_outbox` —— 每次建链 / 心跳
        (
            "SELECT transfer_id FROM file_outbox \
             WHERE peer_id = ?1 AND status = 'pending' AND next_attempt_at <= ?2 AND attempts < ?3 \
             ORDER BY created_at, id",
            3,
            "idx_file_outbox_peer_due",
        ),
        // db/messages.rs `get_messages` —— **最热的读**：打开任意会话
        (
            "SELECT id FROM messages WHERE conv_id = ?1 ORDER BY seq ASC, id ASC LIMIT ?2 OFFSET ?3",
            3,
            "idx_messages_conv_seq",
        ),
        // db/group_files.rs `list_group_file_acks` —— 清扫器**每个 tick** 都跑
        // （群文件 ACK 账本重放；没有待重放行时也要走索引，不能全表扫）
        (
            "SELECT transfer_id FROM group_file_acks ORDER BY received_at ASC LIMIT ?1",
            1,
            "idx_group_file_acks_received",
        ),
    ];

    for (sql, n, index) in cases {
        let plan = query_plan(&conn, sql, *n);
        assert!(
            plan.contains(index),
            "查询没走 {index}：计划是\n{plan}SQL: {sql}"
        );
    }
}

/// DB-03：传输台账快照的**生产 SQL** 必须两条腿都走索引。
///
/// `hot_queries_use_their_indexes` 钉的是"索引存在且能被这两条谓词命中"，这里钉的是
/// **真实那条查询**（`LIST_TRANSFERS_SQL`）在真实库上的计划 —— 中间隔着一层 CTE + JOIN
/// + CASE，谁也不能保证规划器仍按那两腿走。SQL 只取同一份常量，测试里不另抄。
#[test]
fn transfer_snapshot_plan_uses_both_indexes() {
    let path = temp_db_path();
    let conn = init(&path).expect("init fresh db");

    let plan = query_plan(&conn, crate::db::LIST_TRANSFERS_SQL, 3);
    assert!(
        plan.contains("idx_file_transfers_open"),
        "未完成那腿没走部分索引，计划是\n{plan}"
    );
    assert!(
        plan.contains("idx_file_transfers_created"),
        "终态那腿没走 created_at 索引，计划是\n{plan}"
    );
}

/// **新库首启就必须有这些索引**（判据：只跑一次 `init`，不借任何迁移的历史）。
/// 这条为什么值得单独钉：`idx_messages_conv_seq` / `idx_outbox_msg_id` 今天**只存在于迁移里**，
/// 新库却照样有 —— 原因是 `is_fresh` 那支**永远为假**（`pre_table_count` 在
/// `execute_batch(SCHEMA)` 之后才数表，新库此时已有 19 张表 ⇒ 走的是 else 分支，
/// 迁移链在空库上被整条重放了一遍）。也就是说"新库不缺索引"这件事现在靠的是一个
/// 没人打算依赖的巧合，而不是靠 SCHEMA。0-B 起：4 条新索引全部归 SCHEMA（新老库都靠它补齐），
/// 只有 `idx_messages_conv_seq` 留在迁移里 —— 原因见下面那条 `must_not_live_in_schema`。
#[test]
fn fresh_db_has_every_hot_query_index() {
    let path = temp_db_path();
    let conn = init(&path).expect("init fresh db");

    let have: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='index' AND name LIKE 'idx_%'")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect();

    for want in &[
        "idx_group_recalled_msg",
        "idx_file_transfers_created",
        "idx_file_transfers_open",
        "idx_content_transfers_peer",
        "idx_file_outbox_peer_due",
        "idx_messages_conv_seq",
        // 群投递台账的部分索引（2026-10-25，家在 `ensure_post_schema_shape`）。
        "idx_group_outbox_pending",
    ] {
        assert!(
            have.iter().any(|h| h == want),
            "新库缺索引 {want}，实际: {have:?}"
        );
    }
}

/// **`SCHEMA` 是"形状"的唯一事实源**：版本已经是最新的库少了索引也会被补回来。
///
/// 为什么用 `user_version = DB_VERSION` 而不是退回上一档：那样 `run_migrations` 一进来就
/// `return Ok(())`，"索引回来了"这件事**只可能是 SCHEMA 干的**。
/// `init()` 里 `execute_batch(SCHEMA)` 在版本分支**之前**，每次启动都跑，而 SCHEMA 全是
/// `IF NOT EXISTS` ⇒ 纯加索引**不需要**迁移步骤（再加一遍就是两处都写，0-B 验收第 ④ 条要的
/// 正是"每个对象只有一个家"）。
#[test]
fn schema_alone_repairs_a_current_database() {
    let path = temp_db_path();
    {
        let conn = init(&path).expect("first init");
        // 模拟"这些索引还没有"的库，但版本**保持最新** ⇒ 迁移不会跑。
        // 不含 `idx_messages_conv_seq`：它建在迁移 v2→v3 **加的列**上，只能留在迁移里
        // （见下面 `index_on_a_migration_added_column_must_not_live_in_schema`）。
        for doomed in [
            "idx_group_recalled_msg",
            "idx_file_transfers_created",
            "idx_file_transfers_open",
            "idx_content_transfers_peer",
            "idx_file_outbox_peer_due",
        ] {
            conn.execute(&format!("DROP INDEX IF EXISTS {doomed}"), [])
                .unwrap();
        }
        assert_eq!(read_user_version(&conn), DB_VERSION);
    }

    let conn = init(&path).expect("re-init");
    assert_eq!(read_user_version(&conn), DB_VERSION);
    for want in [
        "idx_group_recalled_msg",
        "idx_file_transfers_created",
        "idx_file_transfers_open",
        "idx_content_transfers_peer",
        "idx_file_outbox_peer_due",
    ] {
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name = ?1",
                params![want],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "只靠 SCHEMA 就该把 {want} 补齐");
    }
}

/// **索引建在"迁移后加的列"上时只能留在迁移里 —— 写进 SCHEMA 会把老库锁死。**
///
/// 这条是 0-B 过程中真撞出来的：把 `idx_messages_conv_seq` 并进 SCHEMA 之后，
/// 三个"老库升级"用例全红 —— `init()` 先跑 `execute_batch(SCHEMA)`、**后**跑迁移，
/// 而 `messages.seq` 是 v2→v3 才 ADD 的列 ⇒ 老库上那句 `CREATE INDEX ... (conv_id, seq)`
/// 报 `no such column: seq`，整个 `init` 失败 = **用户打不开自己的数据库**。
/// "形状集中在 SCHEMA"是个好规矩，但它的边界是"列必须已经存在"，越界就是数据不可用。
#[test]
fn index_on_a_migration_added_column_must_not_live_in_schema() {
    let path = temp_db_path();
    {
        let conn = Connection::open(&path).unwrap();
        // v1 形状的 messages：**没有 seq 列**
        conn.execute_batch(
            "CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, msg_id TEXT UNIQUE NOT NULL, conv_id TEXT NOT NULL, sender_id TEXT NOT NULL, receiver_id TEXT NOT NULL, kind TEXT NOT NULL, content TEXT NOT NULL, ts INTEGER NOT NULL);
             PRAGMA user_version = 2;",
        )
        .unwrap();
    }

    // 必须开得起来（这条在任何断言之前 —— 开不起来本身就是那次回归的形态）
    let conn = init(&path).expect("没有 seq 列的老库必须能升级到最新并打开");

    assert!(
        super::column_exists(&conn, "messages", "seq").unwrap(),
        "v2→v3 应该补上 seq 列"
    );
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name = 'idx_messages_conv_seq'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1, "补列之后索引必须跟上（顺序反了就是这条红）");
}

/// **SCHEMA 表达不了的才走迁移**：删掉两条被取代的冗余索引。
///
/// - `idx_outbox_msg_id`（迁移 v5→v6 建的唯一索引）与 `outbox.msg_id` 的**内联 UNIQUE**
///   是同一件事的两份 ⇒ 热表上白多一份写放大。
/// - `idx_file_outbox_peer(peer_id, status)` 被 `(peer_id, status, next_attempt_at)` 完全覆盖。
///
/// "删"是迁移的正当职责（`CREATE INDEX IF NOT EXISTS` 删不掉任何东西），
/// 而 `outbox.msg_id` 的唯一性必须由内联约束继续守住 —— 所以下面顺带证明它还在生效。
#[test]
fn superseded_indexes_are_dropped_and_uniquity_survives() {
    /// 删这两条索引的那一步自己的 `from`。
    ///
    /// 为什么不是 `DB_VERSION - 1`：那个写法把"我要重放的那一步"和"链上最后一步"绑死了。
    /// v9→v10 一进来，`DB_VERSION - 1` 就变成 9 ⇒ 只重放 v9→v10，这一步**根本没跑**，
    /// 于是这条用例只剩"SCHEMA 不许把删掉的东西造回来"那半截（它本来就会绿）。
    const INDEX_DROP_STEP: u32 = 8;

    // 前置自证：被钉的那一步必须还在链上。挪走/改名时报红，而不是静默跳过。
    assert!(
        super::MIGRATIONS
            .iter()
            .any(|m| m.from == INDEX_DROP_STEP && m.to == INDEX_DROP_STEP + 1),
        "这条用例重放的是 v{INDEX_DROP_STEP}→v{}，可迁移链里已经没有这一步了",
        INDEX_DROP_STEP + 1
    );

    let path = temp_db_path();
    {
        let conn = init(&path).expect("first init");
        // 造出"老库历史上确实建过这两条"的形状，再把版本退回这一步之前
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_outbox_msg_id ON outbox(msg_id);
             CREATE INDEX IF NOT EXISTS idx_file_outbox_peer ON file_outbox(peer_id, status);",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", INDEX_DROP_STEP)
            .unwrap();
    }

    let conn = init(&path).expect("re-init");
    assert_eq!(read_user_version(&conn), DB_VERSION, "迁移跑完必须落到最新");
    for gone in ["idx_outbox_msg_id", "idx_file_outbox_peer"] {
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name = ?1",
                params![gone],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 0, "{gone} 应被迁移删掉（它已被取代）");
    }

    // 再启一次：删掉的东西**不许被 SCHEMA 造回来**（否则每次启动都"建了又删"，
    // 而"删"这件事再也不是幂等的）。这条要求 SCHEMA 里根本不再出现这两个名字。
    drop(conn);
    let conn = init(&path).expect("third init");
    for gone in ["idx_outbox_msg_id", "idx_file_outbox_peer"] {
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name = ?1",
                params![gone],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(
            n, 0,
            "{gone} 在第二次启动又出现了 ⇒ SCHEMA 与迁移在互相打架"
        );
    }

    // 删索引不等于删约束：内联 UNIQUE 必须仍然挡重复
    conn.execute(
        "INSERT INTO outbox(msg_id, peer_id, payload, created_at) VALUES ('m-dup','p','{}',1)",
        [],
    )
    .unwrap();
    let dup = conn.execute(
        "INSERT INTO outbox(msg_id, peer_id, payload, created_at) VALUES ('m-dup','p','{}',2)",
        [],
    );
    assert!(
        dup.is_err(),
        "outbox.msg_id 的内联 UNIQUE 必须还生效（否则这次删除真的丢了约束）"
    );
}

/// 每条写路径上的表不得长出**第二份**被取代的索引 —— 写放大在这里是可数的。
///
/// 为什么钉数量而不是钉耗时：计时断言在 CI 上必然飘（同一台机器差几倍很常见），
/// 而"这张表上现在有几个索引"是耗时的确定性代理。真要量性能是另一次单独测（结论进 CHANGELOG）。
#[test]
fn hot_tables_carry_exactly_the_intended_indexes() {
    let path = temp_db_path();
    let conn = init(&path).expect("init fresh db");

    let count = |table: &str| -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND tbl_name = ?1 \
             AND name LIKE 'idx_%'",
            params![table],
            |r| r.get(0),
        )
        .unwrap()
    };
    // 期望值 = 这次定下来的形状。要加第三个索引的人必须先回答"写路径受不受得起"。
    //
    // `messages` 的第三个索引 `idx_messages_conv_kind(conv_id, kind)` 是这么回答的
    // （2026-09-26 实测，A/B 换序各跑一轮 ⇒ 不是缓存热度的差别；结论进 CHANGELOG）：
    //   写：20 000 行逐条插入 1 043/1 032ms → 1 264/1 224ms ⇒ **每条消息 +约 10µs**，
    //       库文件 3 682 304 → 4 112 384 字节（+21.5 B/行）。消息到达率是人手级 ⇒ 付得起。
    //   读：会话列表刷新要为**每个会话**跑那条 `kind IN ('todo','todo_update')` 的取数，
    //       而它排在全局那把 `Mutex<Connection>` 后面。20 000 行的热会话上 4.6ms → 1.5ms（3.1 倍），
    //       计划从 `idx_messages_conv (conv_id=?)`（扫光该会话所有行再回表判 kind）
    //       变成命中 `idx_messages_conv_kind (conv_id=? AND kind=?)`。
    //
    // `file_transfers` 的第二个索引是**部分索引** `idx_file_transfers_open`
    // `(created_at DESC) WHERE status IN ('pending','active')`（DB-03，2026-10-24 实测）：
    //   写：20 000 条 `upsert_transfer`（1% 在途 + 99% 终态）275ms → 315ms ⇒ **每条 +约 2µs**；
    //       而且终态行根本不进这棵 B 树 —— 它只随"同时在传的条数"增长（个位数），不随历史增长。
    //   读：`list_transfers` 原来那条无 WHERE 的全表读被拆成两腿，未完成那条从
    //       "整扫只增历史表"变成 `SEARCH file_transfers USING INDEX idx_file_transfers_open`
    //       （判据：`hot_queries_use_their_indexes`）。
    for (table, want) in [
        ("group_recalled_messages", 1),
        // P1-09：清理引用检查新增 path 索引。file_transfers 是只增历史表，多这一条
        // 会随历史行数增长；换来回收/预览不再逐附件扫 5 万条消息，写放大约为
        // "每次传输完成/进度更新多维护一棵 path B 树"，由回收安全性收益抵消。
        ("file_transfers", 3),
        ("content_transfers", 3),
        ("file_outbox", 3),
        ("outbox", 2),
        // `messages` 的五条：conv_seq / conv_kind / conv（历史）+ local_id 唯一索引
        // （DB v13→v14：列表 key 的持久本地身份；重复 key 会让两行互相覆盖测量/DOM）
        // + `idx_messages_sending(ts) WHERE status='sending'`（2026-10-28 审计 P2 #21）。
        // 第五条的写放大回答：**部分索引**只收 sending 那一小撮（正常态个位数到几十行），
        // 终态行根本不进这棵 B 树 ⇒ 与"同时在途条数"成正比、不随历史增长；
        // 换来 `runtime_counts` 从"持锁全表扫 10 万行"变成索引范围扫。
        // 第六个 `idx_messages_media_path` 是清理引用检查的表达式索引：按附件逐一
        // 扫 5 万条消息（1.2s/项）→ 命中索引；写放大与消息到达率同级（人手级）。
        ("messages", 6),
        // `group_outbox` 的四个：`peer_id` / `group_id` / `created_at` 三条老索引 +
        // `idx_group_outbox_pending(created_at) WHERE status='pending'`（2026-10-25 台账索引）。
        // 后者是**部分索引**：墓碑（delivered/cancelled/failed）根本不进这棵 B 树 ⇒
        // 写放大只随"同时在队列里的条数"增长，不随历史增长（与 `idx_file_transfers_open` 同型）。
        ("group_outbox", 4),
    ] {
        assert_eq!(
            count(table),
            want,
            "{table} 上的显式索引数不是 {want} —— 多一个就是热写路径多一份写放大"
        );
    }
}

// ---------------------------------------------------------------------------
// S24-TEST 9：Legacy user_version=0 + 空表 → 当作全新库
// ---------------------------------------------------------------------------

#[test]
fn migration_zero_version_with_zero_tables_is_fresh() {
    let path = temp_db_path();

    // 空库，user_version=0
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA user_version = 0;").unwrap();
    }

    let conn = init(&path).expect("init empty db");
    assert_eq!(
        read_user_version(&conn),
        DB_VERSION,
        "user_version=0 + 零表 = 全新库，直接标 DB_VERSION"
    );
}

// ---------------------------------------------------------------------------
// S24-TEST 11：「只跑 SCHEMA」与「SCHEMA + 整条迁移链」必须长出同一个形状
// ---------------------------------------------------------------------------

/// sqlite_master 的全形状指纹（type + name + sql），排除 SQLite 自己的内部对象。
fn shape(conn: &Connection) -> Vec<(String, String, String)> {
    let mut st = conn
        .prepare(
            "SELECT type, name, COALESCE(sql, '') FROM sqlite_master \
             WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
        )
        .unwrap();
    st.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(|x| x.unwrap())
        .collect()
}

/// `init()` 的 fresh 分支设计上是「标 DB_VERSION、不重放迁移」，可今天 `is_fresh` **恒为假**
/// （数表发生在 `execute_batch(SCHEMA)` 之后 ⇒ 新库也 19 张）⇒ 全新库实际是**靠重放整条迁移链**
/// 才拿到只写在 `MIGRATIONS` 里的那几样东西。
///
/// 修法不是"把索引塞进 SCHEMA"（老库那一刻还没有 `seq` 列，塞进去 `init()` 直接失败），
/// 而是给两条分支共用一个 `ensure_post_schema_shape` —— 于是这条测试的左半边就是
/// "fresh 分支实际会经过的全部写"，右半边是"今天新库的重放结果"，两者必须逐字节相等。
/// 它红过一次是真的抓到了东西：当时的差集恰好一项 `index idx_messages_conv_seq`。
#[test]
fn fresh_schema_alone_has_exactly_the_migrated_shape() {
    let schema_only = Connection::open_in_memory().unwrap();
    schema_only.execute_batch(SCHEMA).unwrap();
    crate::content::store::ensure_schema(&schema_only).unwrap();
    ensure_post_schema_shape(&schema_only).unwrap();

    let with_migrations = Connection::open_in_memory().unwrap();
    with_migrations.execute_batch(SCHEMA).unwrap();
    crate::content::store::ensure_schema(&with_migrations).unwrap();
    // current = 0 ⇒ 与今天新库实际走的那条路一字不差
    run_migrations(&with_migrations, 0).unwrap();

    let only_migrated: Vec<_> = shape(&with_migrations)
        .into_iter()
        .filter(|x| !shape(&schema_only).contains(x))
        .collect();
    assert!(
        only_migrated.is_empty(),
        "有 {} 项形状**只有迁移链会给**（新库今天靠重放拿到）：{:?}\
         ⇒ 想让 fresh 分支真的跳过迁移，必须先把它们挪进两条路都会经过的地方",
        only_migrated.len(),
        only_migrated
            .iter()
            .map(|(ty, name, _)| format!("{ty} {name}"))
            .collect::<Vec<_>>()
    );
}

/// `pre_table_count` 必须在 `execute_batch(SCHEMA)` **之前**。
///
/// 这是 `is_fresh` 唯一的有效条件：SCHEMA 会建出全部 19 张表，只要这句数表跑到 SCHEMA
/// 后面去，`is_fresh` 就**恒为假** —— 全新库于是重放整条迁移链（假日志、v7 的两条
/// "跳过一条语句"告警、先建 `idx_outbox_msg_id` 再在 v8→v9 删掉它），而这份代价在
/// 形状上完全看不出来（迁移都是幂等的），所以只有源码顺序能钉住它。
/// 判据只取 `init()` 的函数体，避免被本文件与 SCHEMA 注释里的同名文本干扰。
#[test]
fn tables_are_counted_before_the_schema_is_applied() {
    let src = include_str!("../db.rs");
    let body = {
        let at = src
            .find("pub fn init(")
            .expect("init() 的签名变了？本测试的切片锚点失效");
        let tail = &src[at..];
        let end = tail
            .find("\ninclude!(\"db/settings.rs\")")
            .expect("init() 之后应当还有分册登记行；找不到说明切片终点锚点失效");
        &tail[..end]
    };
    // ⚠️ 锚点必须带 `conn.` / `&conn` 与 `?;`：`init()` 顶上那段降级注释里也**提到了**
    // `execute_batch(SCHEMA)`（不带前缀），只找 `execute_batch(SCHEMA)` 会先撞上注释、
    // 于是这条守卫红在错误的理由上 —— 实测过。
    // （DB-01 之后 SCHEMA 的应用点收进了一个 DDL 事务，锚点改成那句话；
    //  判据要守的仍是"数表发生在应用 SCHEMA 之前"，只是应用点换了名字。）
    let counted = body
        .find("let pre_table_count")
        .expect("init() 里必须数一次表（is_fresh 的条件之一）");
    let applied = body
        .find("apply_base_schema_atomically(&conn, SCHEMA, is_fresh.then_some(DB_VERSION))?;")
        .expect("init() 必须应用 SCHEMA");
    assert_eq!(
        body.matches(
            "apply_base_schema_atomically(&conn, SCHEMA, is_fresh.then_some(DB_VERSION))?;"
        )
        .count(),
        1,
        "SCHEMA 只准应用一次；两次说明锚点已经不能唯一定位这条守卫要判的语句"
    );
    assert!(
        counted < applied,
        "数表（第 {counted} 字符）发生在应用 SCHEMA（第 {applied} 字符）之后 ⇒ is_fresh 恒为假 ⇒ 全新库重放整条迁移链"
    );
}

// ---------------------------------------------------------------------------
// #60：v6→v7 的孤儿清理**只准清掉真孤儿**。
//
// v7 的 `orphan_group` 谓词写的是 `id NOT IN (SELECT id FROM groups)`，但
// `group_outbox` / `file_outbox` 的 `id` 是 `INTEGER PRIMARY KEY AUTOINCREMENT`
// （行号），`groups.id` 是 TEXT 群 id ⇒ 两个域根本不相交。"保守口径"因此不是保守，
// 而是**每次有库从 v6 升到 v7 就清空这两张表的群行**（用户什么都没删）。
// 同一个迁移里 `orphan_conv`（messages / group_recalled_messages 用的那条）是对的
// —— 它比的是 `conv_id`。所以这条判据要同时钉住两面：在册的必须活、真孤儿必须死，
// 缺一面都挡不住"整表不删"这种反向退化。
// ---------------------------------------------------------------------------

#[test]
fn v7_orphan_cleanup_keeps_live_group_rows_and_drops_true_orphans() {
    let path = temp_db_path();
    let conn = init(&path).expect("init fresh db");

    conn.execute_batch(
        "INSERT INTO groups(id, name, creator, created_at) VALUES ('g-live','在册群','me',1);
         INSERT INTO conversations(id, kind, name) VALUES ('group:g-live','group','在册群');
         INSERT INTO group_outbox(msg_id, group_id, peer_id, payload, created_at)
             VALUES ('m-live','g-live','peer-1','{}',1);
         INSERT INTO file_outbox(transfer_id, peer_id, group_id, local_path, name, size,
                                 status, attempts, next_attempt_at, created_at)
             VALUES ('t-live','peer-1','g-live','/tmp/live','live',1,'pending',0,1,1);
         INSERT INTO group_reads VALUES ('g-live','me',1),('g-gone','me',1);
         INSERT INTO pending_group_reads VALUES ('g-live','peer-1',1),('g-gone','peer-1',1);
         INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts)
             VALUES ('x-live','group:g-live','peer-1','me','text','hi',1);
         -- 1:1 待发行（group_id 为 NULL）：v7 只清群行，这一行必须一个字节都不动
         INSERT INTO file_outbox(transfer_id, peer_id, group_id, local_path, name, size,
                                 status, attempts, next_attempt_at, created_at)
             VALUES ('t-1to1','peer-1',NULL,'/tmp/one','one',1,'pending',0,1,1);

         -- 真孤儿：群已不在册、会话也不在（delete_group 之前那版留下的历史）
         INSERT INTO group_outbox(msg_id, group_id, peer_id, payload, created_at)
             VALUES ('m-dead','g-gone','peer-1','{}',1);
         INSERT INTO file_outbox(transfer_id, peer_id, group_id, local_path, name, size,
                                 status, attempts, next_attempt_at, created_at)
             VALUES ('t-dead','peer-1','g-gone','/tmp/dead','dead',1,'pending',0,1,1);
         INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts)
             VALUES ('x-dead','group:g-gone','peer-1','me','text','bye',1);",
    )
    .unwrap();

    // 退回 v6，重放真实的 6→DB_VERSION 升级路径。
    conn.execute_batch("PRAGMA user_version = 6;").unwrap();
    run_migrations(&conn, 6).expect("v6→v7 迁移本身不许报错");

    let count = |sql: &str| -> i64 {
        conn.query_row(sql, [], |r| r.get(0))
            .unwrap_or_else(|e| panic!("{sql} 查不动：{e}"))
    };

    // ① 在册群的三行都必须还在。
    assert_eq!(
        count("SELECT COUNT(*) FROM group_outbox WHERE msg_id='m-live'"),
        1,
        "在册群（groups 有行、会话也在）的待投递消息被 v7 清掉了 ⇒ 孤儿谓词锚错了列"
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM file_outbox WHERE transfer_id='t-live'"),
        1,
        "在册群的群文件待发行被 v7 清掉了 ⇒ 用户升级后群文件静默不再补发"
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM messages WHERE msg_id='x-live'"),
        1,
        "在册群的历史消息被 v7 清掉了（这条走的是 orphan_conv，本来应该是对的）"
    );
    // 这两张表**没有 `id` 列**，谓词用 `id` 会让语句直接报错、被 `if let Err` 吞掉
    // ⇒ 清理从来没发生过（而且日志里只有 eprintln，没人看）。断言它们活着，
    // 才把"静默失败"这一半也钉住。
    assert_eq!(
        count("SELECT COUNT(*) FROM group_reads WHERE group_id='g-live'"),
        1,
        "在册群的已读位被删（或这张表的清理语句根本没跑通）"
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM pending_group_reads WHERE group_id='g-live'"),
        1,
        "在册群的待发已读回执被删（这张表同样没有 id 列）"
    );
    // 1:1 待发行（group_id IS NULL）不属于这次清理的范围。
    assert_eq!(
        count("SELECT COUNT(*) FROM file_outbox WHERE transfer_id='t-1to1'"),
        1,
        "v7 只该清群文件行，把 1:1 待发行也带走是扩大伤害"
    );

    // ② 真孤儿必须清干净（否则①可以靠"整表不删"混过去）。
    assert_eq!(
        count("SELECT COUNT(*) FROM group_outbox WHERE group_id='g-gone'"),
        0,
        "真孤儿没被清 ⇒ 这条用例的另一半失效"
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM file_outbox WHERE group_id='g-gone'"),
        0,
        "真孤儿没被清 ⇒ 这条用例的另一半失效"
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM messages WHERE conv_id='group:g-gone'"),
        0,
        "真孤儿历史没被清"
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM group_reads WHERE group_id='g-gone'"),
        0,
        "真孤儿的已读位没被清"
    );
    // `list_pending_group_reads` 只按 peer_id 查（db/read_receipts.rs），所以这张表
    // 留下的孤儿行会在对端每次上线时被重新捞出来 —— 它是活着的幽灵，不是死数据。
    assert_eq!(
        count("SELECT COUNT(*) FROM pending_group_reads WHERE group_id='g-gone'"),
        0,
        "真孤儿的待发群已读回执没被清 ⇒ 对端每次上线都会被重新投递一次"
    );
}

// ---------------------------------------------------------------------------
// #59：**迁移中途失败**。§9「数据生命周期」点名的是"部分失败"，而这条判据真正要
// 钉住的是三件事 —— ① 失败必须**上抛**（不能让调用方以为升好了）；
// ② `user_version` 必须**还停在升级前**（否则下次启动直接跳过这一步，留下
//    "版本号说升到 v3 但 seq 列不存在"的半吊子库，那比崩掉更坏）；
// ③ 这一步已经写下去的东西必须**整步回滚**，包括 `ALTER TABLE` 那句 DDL。
// SQLite 的 DDL 是事务性的，所以"步骤事务真的包住了整步"是可验证的，不是愿望。
//
// 为什么注入点选 v2→v3 里那句 seq 回填：它是**逐行 UPDATE**，而
// `BEFORE UPDATE` 行触发器只在"确有行要被改"时才触发 ⇒
// 只要 `run_migrations` 返回 Err，就**同时证明了注入点真的在写数据**
// （上一轮我在 `outbox` 上装 `BEFORE DELETE` 触发器之所以是空的，正是因为
// `outbox.msg_id` 的内联 UNIQUE 让那句清重复变成零行语句 —— 那条教训换成的判据）。
// ⚠️ 不走 `init()`：`init()` 会先 `execute_batch(SCHEMA)`，而 `ensure_post_schema_shape`
// 要在 messages 上建 `idx_messages_conv_seq(conv_id, seq)` —— 没有 seq 的老库那一刻
// 就会失败（这正是 `index_on_a_migration_added_column_must_not_live_in_schema` 的成因），
// 于是判据会红在错误的原因上。这里照生产状态直接摆一张"没有 seq 的 messages"。
// ---------------------------------------------------------------------------

/// B3-F1：迁移步骤**读不到 schema 时必须中止**，不许当成「跳过」让版本号照常前进。
///
/// 制造的是**真的**读失败，不是注入桩：`pragma_table_info` 是省略 schema 的虚拟表，
/// 一张同名真实表会把它遮住 ⇒ `SELECT … FROM pragma_table_info('friends')` 直接
/// "is not a function"（2026-10-30 用 sqlite3 实测）。被测的 `column_exists` 走的
/// 就是它平时那条 SQL —— 于是这条用例覆盖的是真路径，而不是一个测试专用开关。
#[test]
fn a_migration_step_aborts_instead_of_advancing_when_the_schema_probe_fails() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE friends (device_id TEXT PRIMARY KEY, nickname TEXT NOT NULL, added_at INTEGER NOT NULL);
         PRAGMA user_version = 1;
         CREATE TABLE pragma_table_info(bogus TEXT);",
    )
    .unwrap();
    let err = run_migrations(&conn, 1)
        .expect_err("读不到 schema 必须中止，而不是 skip 之后照样推进版本号");
    assert!(
        last_migration().is_some(),
        "迁到一半的事实要留痕（BOOT_DB_STATE 会读它）：{err}"
    );
    assert_eq!(
        user_version(&conn).unwrap(),
        1,
        "版本号不许前进 —— 前进就等于这一步永远不会再重跑，列永久缺失"
    );
    assert!(
        conn.prepare("SELECT x25519_pubkey FROM friends").is_err(),
        "列没加上却说成功 = 半迁移状态"
    );
}

/// 上一条的**正控**：没有遮蔽时 v1→v2 照常建列、且重复执行幂等
/// （证明上面那条不是"这一步永远报错"）。
#[test]
fn the_first_migration_adds_its_columns_when_the_probe_works() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE friends (device_id TEXT PRIMARY KEY, nickname TEXT NOT NULL, added_at INTEGER NOT NULL);
         PRAGMA user_version = 1;",
    )
    .unwrap();
    (MIGRATIONS[0].run)(&conn).expect("正常库上 v1→v2 必须成功");
    conn.prepare("SELECT x25519_pubkey, ed25519_pubkey FROM friends")
        .expect("两列都该在");
    assert_eq!(
        user_version(&conn).unwrap(),
        1,
        "步骤自己不写版本号（runner 写）—— 它是事务的一部分"
    );
    (MIGRATIONS[0].run)(&conn).expect("重复执行必须幂等（不然第二步启动就报 duplicate column）");
}

/// 形状：「先问再改」必须走 `ensure_column`，两种吞失败的写法不许回来。
///
/// 计数是**精确清单**，不是阈值：每新增一处合法调用都要同步把它加进这里（v15→v16 的
/// `message_render.lang` 就是一次这样的搬迁），这样"悄悄绕过 helper 自己手写问列"才会红。
#[test]
fn every_early_migration_column_check_goes_through_ensure_column() {
    let src = include_str!("../db.rs");
    let prod = &src[..src.find("#[cfg(test)]").unwrap_or(src.len())];
    assert_eq!(
        prod.matches("ensure_column(").count(),
        12,
        "一处定义 + 十一处调用（v1→v2 / v2→v3 / v3→v4 / v4→v5 / v15→v16 / v17→v18 三列 / v18→v19 / v20→v21 两列）"
    );
    for bad in [
        "skip {col}",
        "skip: {e}",
        "let _ = tx.execute(",
        r#"column_exists(&conn, "messages", "status").unwrap_or(false)"#,
    ] {
        assert!(
            !prod.contains(bad),
            "把「读不到 schema」吞掉的老写法又回来了：{bad}"
        );
    }
}

/// B3-F1 第二半：迁移的**事实**要进启动留痕（迁移发生在 logger 就绪之前，
/// 那几行 `eprintln!` 在打包版里没人读得到）。
#[test]
fn boot_state_line_carries_user_version_and_the_migration_range() {
    let state = include_str!("../state.rs");
    assert!(
        state.contains("user_version={} migrated={}"),
        "BOOT_DB_STATE 必须带上「现在停在哪一版」与「这一轮从哪版迁到哪版」"
    );
    assert!(
        state.contains("db::user_version(&conn)") && state.contains("db::last_migration()"),
        "那两个读数必须真的来自 db 的唯一入口"
    );
}

#[test]
fn a_failing_migration_step_rolls_back_completely_and_never_advances_the_version() {
    let path = temp_db_path();
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE friends (device_id TEXT PRIMARY KEY, nickname TEXT NOT NULL, added_at INTEGER NOT NULL);
         CREATE TABLE conversations (id TEXT PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, unread INTEGER NOT NULL DEFAULT 0);
         CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, msg_id TEXT UNIQUE NOT NULL, conv_id TEXT NOT NULL, sender_id TEXT NOT NULL, receiver_id TEXT NOT NULL, kind TEXT NOT NULL, content TEXT NOT NULL, ts INTEGER NOT NULL);
         CREATE TABLE outbox (id INTEGER PRIMARY KEY AUTOINCREMENT, msg_id TEXT NOT NULL UNIQUE, peer_id TEXT NOT NULL, payload TEXT NOT NULL, created_at INTEGER NOT NULL);
         INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts)
             VALUES ('m-1','conv-1','A','B','text','one',1700000001),
                    ('m-2','conv-1','A','B','text','two',1700000002),
                    ('m-3','conv-1','A','B','text','three',1700000003);
         PRAGMA user_version = 2;",
    )
    .unwrap();
    // 注入源：这条 trigger 是测试自己装的，报错文本里必须能认出它，
    // 否则分不清"是注入挡住的"还是"迁移自己有别的问题"。
    conn.execute_batch(
        "CREATE TRIGGER inject_refuse_msg_update BEFORE UPDATE ON messages
         FOR EACH ROW BEGIN SELECT RAISE(ABORT, '注入：本用例不许改 messages'); END;",
    )
    .unwrap();

    let err = run_migrations(&conn, 2)
        .expect_err("v2→v3 的 seq 回填被注入挡住了，run_migrations 却返回了 Ok ⇒ 失败被吞");
    assert!(
        err.to_string().contains("注入：本用例不许改 messages"),
        "报错必须来自这条注入 trigger，实际：{err}"
    );

    // ② 版本号一步都没前进。
    assert_eq!(
        read_user_version(&conn),
        2,
        "失败后 user_version 必须还停在 2 —— 前进一步就等于让下次启动跳过这一步"
    );
    // ③ 同一步里的 DDL 也必须一起回滚。
    assert!(
        !super::column_exists(&conn, "messages", "seq").unwrap(),
        "seq 列还在 ⇒ 步骤事务没包住 ALTER，库里会留下「版本说升过、列却缺」的半吊子形状"
    );
    // ① 原有数据一个字节都没动。
    let (n, content): (i64, String) = conn
        .query_row(
            "SELECT COUNT(*), (SELECT content FROM messages WHERE msg_id='m-2') FROM messages",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(n, 3, "失败的迁移不许吃掉任何一行消息");
    assert_eq!(content, "two");

    // ④ 恢复路径：拆掉注入源，同一条命令必须能从头把这一步跑完 ——
    // 真实场景里"注入"就是磁盘/锁/权限抖动，下次启动会重放，所以重放必须可达。
    conn.execute_batch("DROP TRIGGER inject_refuse_msg_update;")
        .unwrap();
    run_migrations(&conn, 2).expect("拆掉注入后重放必须成功（版本号停在 2 就是为了这一刻）");
    assert_eq!(read_user_version(&conn), DB_VERSION);
    assert!(
        super::column_exists(&conn, "messages", "seq").unwrap(),
        "重放之后 seq 必须补上"
    );
    let seq: i64 = conn
        .query_row("SELECT seq FROM messages WHERE msg_id='m-3'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(seq > 0, "重放之后 seq 必须真的被回填，实际 {seq}");
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        3,
        "重放不许改消息条数"
    );
}

// ---------------------------------------------------------------------------
// #61：已经跨过"坏掉的 v7"的老库，那批真孤儿回执永远没人清
// ---------------------------------------------------------------------------

/// v7 的谓词在 2026-09-26 之前是错的（锚 `id` 而非 `group_id` ⇒ 该删的没删、还报错被吞）。
/// 修好之后**只对新升级的库生效**：已经停在 `user_version >= 7` 的库不会重跑 v7，
/// 于是那批"群早就不在册、待发已读回执还活着"的行留在库里 —— 每次对端上线都会
/// 给一个已经不是群成员的设备发一条 `GroupReadReceipt`（说"我在某个我不在的群里读到哪了"）。
/// 用户 2026-09-26 拍板＝加一次清理（v9→v10 重跑同一条**双锚**谓词，幂等）。
#[test]
fn v10_sweeps_orphan_pending_reads_in_dbs_that_already_passed_the_broken_v7() {
    let path = temp_db_path();
    let conn = init(&path).expect("init fresh db");

    conn.execute_batch(
        "INSERT INTO groups(id, name, creator, created_at)
             VALUES ('g-live','在册群','me',1), ('g-noconv','会话被删但群还在册','me',1);
         INSERT INTO conversations(id, kind, name) VALUES ('group:g-live','group','在册群');
         INSERT INTO pending_group_reads(group_id, peer_id, last_read_ts)
             VALUES ('g-live','peer-1',1), ('g-noconv','peer-1',2), ('g-gone','peer-1',3);",
    )
    .unwrap();

    // 模拟"已经跑过 v7（那还是坏版本）"的老库：版本号停在 9，只重放 v9→DB_VERSION。
    conn.execute_batch("PRAGMA user_version = 9;").unwrap();
    run_migrations(&conn, 9).expect("v9 之后的迁移不许报错");

    let count = |sql: &str| -> i64 {
        conn.query_row(sql, [], |r| r.get(0))
            .unwrap_or_else(|e| panic!("{sql} 查不动：{e}"))
    };
    assert_eq!(
        count("SELECT COUNT(*) FROM pending_group_reads WHERE group_id='g-gone'"),
        0,
        "真孤儿（群不在册、会话也不在）的待发回执还在 ⇒ 老库每次对端上线都会发一条没人该收到的已读回执"
    );
    // 反向：两条**都该活着**。少一个锚就删在册群的数据是事故（#60 的教训）。
    assert_eq!(
        count("SELECT COUNT(*) FROM pending_group_reads WHERE group_id='g-live'"),
        1,
        "在册群（两个锚都在）的回执被清掉了 ⇒ 扩大伤害"
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM pending_group_reads WHERE group_id='g-noconv'"),
        1,
        "用户删掉群会话是合法操作（群仍在册）⇒ 双锚谓词必须让它活着"
    );
    assert_eq!(read_user_version(&conn), DB_VERSION);
}

// ---------------------------------------------------------------------------
// #122 第二段：@ 的**落点**必须活过一次重启。
//
// 第一段只做到"线上带落点"⇒ 落点跟 `mention_ids` 同待遇不落库，重启读历史又退回按昵称判
// （群里同名两个人重新互相点亮）。这一格只能靠加一列来收，所以判据要钉死三件事：
// ① 老库升级后确实有这一列、且**既有行的字节一个都不动**（§8 存储不变量）；
// ② 老行读回来是 `NULL` = "不知道" ⇒ 呈现层继续按昵称兜底；
//    写成 `'[]'` 就变成"权威地说谁都没 @"，那是把缺数据读成权威结论（INV-P24 的反面）；
// ③ 损坏的 JSON 同样判成"不知道"，不许 panic、也不许当成空落点。
// ---------------------------------------------------------------------------

fn column_names(conn: &Connection) -> Vec<String> {
    let mut stmt = conn.prepare("PRAGMA table_info(messages)").unwrap();
    stmt.query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect()
}

#[test]
fn v10_to_v11_adds_mention_targets_column_without_touching_existing_rows() {
    // 先确认"新装用户"这条路有这一列（SCHEMA 那份）
    let fresh = Connection::open_in_memory().unwrap();
    fresh.execute_batch(SCHEMA).unwrap();
    assert!(
        column_names(&fresh).iter().any(|c| c == "mention_targets"),
        "新库（只走 SCHEMA）就该有这一列 —— 缺了它 ⇒ 全新安装的用户永远没有落点"
    );

    // 再造"升级前的库"。**不用 `ALTER … DROP COLUMN` 去拆**：
    // 拿真实 SCHEMA 那份拆一次，SQLite 在重建表定义时报 "incomplete input"（实测），
    // 而这里要的从来不是"能拆"，是"有一张长成 v10 那样的表"。
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn.execute_batch(
        "DROP TABLE messages;
         CREATE TABLE messages (
             id          INTEGER PRIMARY KEY AUTOINCREMENT,
             msg_id      TEXT UNIQUE NOT NULL,
             conv_id     TEXT NOT NULL,
             sender_id   TEXT NOT NULL,
             receiver_id TEXT NOT NULL,
             kind        TEXT NOT NULL,
             content     TEXT NOT NULL,
             ts          INTEGER NOT NULL,
             seq         INTEGER NOT NULL DEFAULT 0,
             status      TEXT NOT NULL DEFAULT 'sent'
         );",
    )
    .unwrap();
    // ★ 这份手抄的 v10 形状会不会漂？——由这条断言管：它必须**正好**等于新 SCHEMA 去掉那一列。
    //   以后谁给 `messages` 加/删列而忘了回来改这里，这条当场红（不是等到迁移在真机上炸）。
    let mut want = column_names(&fresh);
    // v10 早于这三列：mention_targets 是 v11 加的、local_id 是 v14 加的、fail_code 是 v15 加的。
    want.retain(|c| c != "mention_targets" && c != "local_id" && c != "fail_code");
    assert_eq!(
        column_names(&conn),
        want,
        "本用例手抄的 v10 形状 ≠ 新 SCHEMA 去掉 v11/v14/v15 三列 ⇒ SCHEMA 改过了，这里要一起改"
    );

    conn.execute_batch(
        "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status)
         VALUES ('m-old','c1','peer-1','me','text','@张三 早',7,1,'sent');",
    )
    .unwrap();

    conn.execute_batch("PRAGMA user_version = 10;").unwrap();
    run_migrations(&conn, 10).expect("v10→v11 迁移本身不许报错");

    assert!(
        column_names(&conn)
            .iter()
            .any(|c| c == "mention_targets"),
        "迁移没给 messages 加上 mention_targets ⇒ 重启后历史仍只能按昵称判（#122 第二段要收的就是这一格）"
    );
    let raw: Option<String> = conn
        .query_row(
            "SELECT mention_targets FROM messages WHERE msg_id='m-old'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        raw.is_none(),
        "老行的落点必须是 NULL（=不知道），实际 {raw:?} \
         ⇒ 空串或 '[]' 都会被读成「这条一个人都没 @」，那是把缺数据当权威结论"
    );
    let content: String = conn
        .query_row(
            "SELECT content FROM messages WHERE msg_id='m-old'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        content, "@张三 早",
        "加一列不许动到既有行的任何一个字节（§8：@ 的那串文本是存储不变量）"
    );
    assert_eq!(read_user_version(&conn), DB_VERSION);
}

// ---------------------------------------------------------------------------
// B1：用户取消必须活过一次重启。
//
// "取消不许被晚到的 attempt 改回 active"这件事，光在 `upsert_transfer` 里加 WHERE 条件
// 只挡住了**新库**：已经在用的库里 `file_transfers` 根本没有这一列，那条 SQL 会以
// "no such column" 报错 —— 而它的调用点有 39 个（进度、终态、启动复位全在里面），
// 报错就是"每一次传输写都失败"。所以这一列只能由迁移补，判据要钉三件事：
// ① 新装（只走 SCHEMA）就有这一列；
// ② 老库升级后既有行的 status/progress 一个字节都不动，新列读回来是 0；
// ③ 0 = "没有被用户取消" ⇒ 老的自动失败行仍能被下一轮 attempt 复活（断点续传不许被打死）。
// ---------------------------------------------------------------------------

/// `file_transfers` 的列名（上面那个 `column_names` 是按 `messages` 写死的）。
fn transfer_column_names(conn: &Connection) -> Vec<String> {
    let mut stmt = conn.prepare("PRAGMA table_info(file_transfers)").unwrap();
    stmt.query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .filter_map(|r| r.ok())
        .collect()
}

#[test]
fn v17_to_v18_adds_sticker_columns_to_a_real_v17_shape() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE file_transfers (id TEXT PRIMARY KEY);
         CREATE TABLE file_outbox (transfer_id TEXT PRIMARY KEY);
         CREATE TABLE group_files (transfer_id TEXT PRIMARY KEY);
         PRAGMA user_version = 17;",
    )
    .unwrap();
    run_migrations(&conn, 17).expect("v17→v18 必须成功");
    for table in ["file_transfers", "file_outbox", "group_files"] {
        let sql = format!("PRAGMA table_info({table})");
        let mut stmt = conn.prepare(&sql).unwrap();
        let columns: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect();
        assert!(
            columns.iter().any(|c| c == "sticker"),
            "{table} 缺 sticker 列"
        );
    }
}

#[test]
fn v11_to_v12_adds_cancel_terminal_without_touching_existing_rows() {
    // ① 新装用户：SCHEMA 那份就该有这一列
    let fresh = Connection::open_in_memory().unwrap();
    fresh.execute_batch(SCHEMA).unwrap();
    assert!(
        transfer_column_names(&fresh)
            .iter()
            .any(|c| c == "cancel_terminal"),
        "新库（只走 SCHEMA）就该有 cancel_terminal —— 缺了它，全新安装的用户取消完、重启后又会被写回发送中"
    );

    // ② 造"升级前的库"：手抄一份 v11 形状（与上面那条 v10 用例同一招），
    //    并用"新 SCHEMA 去掉这一列"现算的期望值钉住它没漂。
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn.execute_batch(
        "DROP TABLE file_transfers;
         CREATE TABLE file_transfers (
             id         TEXT PRIMARY KEY,
             peer_id    TEXT NOT NULL,
             name       TEXT NOT NULL,
             size       INTEGER NOT NULL,
             direction  TEXT NOT NULL,
             status     TEXT NOT NULL,
             path       TEXT,
             progress   REAL NOT NULL DEFAULT 0,
             created_at INTEGER NOT NULL
         );",
    )
    .unwrap();
    let mut want = transfer_column_names(&fresh);
    want.retain(|c| c != "cancel_terminal" && c != "sticker");
    assert_eq!(
        transfer_column_names(&conn),
        want,
        "本用例手抄的 v11 形状 ≠ 新 SCHEMA 去掉 cancel_terminal/sticker ⇒ SCHEMA 改过了，这里要一起改"
    );

    // 既有行：一条自动失败（必须还能续传）、一条已完成（终态不许被动）
    conn.execute_batch(
        "INSERT INTO file_transfers(id, peer_id, name, size, direction, status, path, progress, created_at)
         VALUES ('t-fail','p1','a.bin',100,'receive','failed','/d/a.bin',0.4,10),
                ('t-done','p1','b.bin',200,'send','done',NULL,1.0,11);",
    )
    .unwrap();

    conn.execute_batch("PRAGMA user_version = 11;").unwrap();
    run_migrations(&conn, 11).expect("v11→v12 迁移本身不许报错");

    assert!(
        transfer_column_names(&conn)
            .iter()
            .any(|c| c == "cancel_terminal"),
        "迁移没给 file_transfers 补上 cancel_terminal ⇒ `upsert_transfer` 那条 WHERE 在老库上直接报错，所有传输写全废"
    );
    let rows: Vec<(String, String, f64, i64)> = {
        let mut stmt = conn
            .prepare("SELECT id, status, progress, cancel_terminal FROM file_transfers ORDER BY id")
            .unwrap();
        stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, f64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .unwrap()
        .filter_map(|r| r.ok())
        .collect()
    };
    assert_eq!(
        rows,
        vec![
            ("t-done".to_string(), "done".to_string(), 1.0, 0),
            ("t-fail".to_string(), "failed".to_string(), 0.4, 0),
        ],
        "补列不许改动既有行的 status/progress；老行墓碑一律 0（=没有被用户取消）"
    );
    assert_eq!(read_user_version(&conn), DB_VERSION);
}

/// 迁移重跑必须幂等：`ALTER … ADD COLUMN` 撞到已有列会直接 Err，而迁移报错 = 启动被拒 =
/// 用户打不开应用。这一条钉"列已经在的库再走一遍那一步不许报错"——刻意走 `run_migrations`
/// 那个真入口（而不是直接调那一步的闭包），因为"重复启动"在现实里就是走这条。
#[test]
fn v11_to_v12_is_idempotent_when_the_column_already_exists() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn.execute_batch("PRAGMA user_version = 11;").unwrap();
    run_migrations(&conn, 11).expect("第一次 v11→v12 必须成功");
    // 把版本号按回 11 再走一遍：列已存在，那一步必须靠"先数一遍再决定加不加"扛住
    conn.execute_batch("PRAGMA user_version = 11;").unwrap();
    run_migrations(&conn, 11).expect("重复执行不许报错（ALTER 撞已有列 = 启动被拒 = 应用打不开）");
    assert_eq!(read_user_version(&conn), DB_VERSION);
}

/// v12 → v13：`group_outbox` 加**成员级投递台账**的 `status` 列 + 部分索引。
///
/// 为什么这一列必须迁移而不能只留在 SCHEMA：`ALTER TABLE` 是"加列"这件事的唯一表达。
/// 老库的 `group_outbox` 没有它，而新代码的每一条 SQL 都会读写它（`list_group_outbox`
/// 按 pending 过滤、Ack 条件置 delivered、取消置 cancelled）⇒ 缺列 = 补发/取消/清扫全报错。
///
/// 语义边界（不许回填猜测）：默认值 `pending` 只对**迁移后仍在队列里的行**成立 ——
/// 那些行确实还没被 Ack（旧实现在 Ack 时直接删行）。历史已送达的行早在旧版本就消失了，
/// 无法、也不许根据其它表反推重建。
#[test]
fn v12_to_v13_adds_group_outbox_status_and_partial_index() {
    // ① 新装用户：SCHEMA 那份就该有这一列（且默认 pending）。
    let fresh = Connection::open_in_memory().unwrap();
    fresh.execute_batch(SCHEMA).unwrap();
    super::ensure_post_schema_shape(&fresh).unwrap();
    assert!(
        super::column_exists(&fresh, "group_outbox", "status").unwrap(),
        "新库（SCHEMA）必须带 group_outbox.status"
    );
    let ddl: String = fresh
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='group_outbox'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        ddl.contains("status     TEXT NOT NULL DEFAULT 'pending'"),
        "默认值必须是 pending：老行迁移后若默认 delivered/cancelled 会凭空造出结论"
    );

    // ② 造 v12 形状（没有 status 列），塞两行在队列里的消息。
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn.execute_batch(
        "DROP TABLE group_outbox;
         CREATE TABLE group_outbox (
             id         INTEGER PRIMARY KEY AUTOINCREMENT,
             msg_id     TEXT NOT NULL,
             group_id   TEXT NOT NULL,
             peer_id    TEXT NOT NULL,
             payload    TEXT NOT NULL,
             created_at INTEGER NOT NULL,
             UNIQUE(msg_id, peer_id)
         );
         INSERT INTO group_outbox(msg_id, group_id, peer_id, payload, created_at)
         VALUES ('gm-a','g1','b','{}',10), ('gm-a','g1','c','{}',10);",
    )
    .unwrap();
    conn.execute_batch("PRAGMA user_version = 12;").unwrap();
    run_migrations(&conn, 12).expect("v12→v13 迁移本身不许报错");

    assert!(
        super::column_exists(&conn, "group_outbox", "status").unwrap(),
        "迁移没补 status ⇒ 新代码的每条台账 SQL 都会报 no such column"
    );
    let rows: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare("SELECT peer_id, status FROM group_outbox ORDER BY peer_id")
            .unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .filter_map(|r| r.ok())
            .collect()
    };
    assert_eq!(
        rows,
        vec![
            ("b".to_string(), "pending".to_string()),
            ("c".to_string(), "pending".to_string()),
        ],
        "迁移后的在队列行只能是 pending（它们确实还没被 Ack）"
    );
    let idx: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_group_outbox_pending'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        idx, 1,
        "部分索引必须随迁移一起建出来（否则补发扫描回到全表）"
    );
    assert_eq!(read_user_version(&conn), DB_VERSION);
}

/// 迁移重跑幂等：`status` 已在的库再走一遍 v12→v13 不许报错。
#[test]
fn v12_to_v13_is_idempotent_when_the_column_already_exists() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn.execute_batch("PRAGMA user_version = 12;").unwrap();
    run_migrations(&conn, 12).expect("第一次 v12→v13 必须成功");
    conn.execute_batch("PRAGMA user_version = 12;").unwrap();
    run_migrations(&conn, 12).expect("重复执行不许报错（ALTER 撞已有列 = 启动被拒 = 应用打不开）");
    assert_eq!(read_user_version(&conn), DB_VERSION);
}

/// 写入 → 读回的三态保真。**刻意走两条读路径**（`get_message_record` 与 `get_latest_messages`）：
/// 只改一条 = 前端某条路上落点无声消失。
#[test]
fn mention_targets_keep_all_three_states_through_write_then_read() {
    use crate::protocol::MentionTarget;
    use crate::state::MessageRecord;

    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    ensure_post_schema_shape(&conn).unwrap();

    let mk = |msg_id: &str, mention_targets: Option<Vec<MentionTarget>>| MessageRecord {
        fail_code: None,
        id: 0,
        msg_id: msg_id.to_string(),
        conv_id: "c1".to_string(),
        sender_id: "peer-1".to_string(),
        receiver_id: "me".to_string(),
        kind: "text".to_string(),
        content: "@张三 @张三 @李四".to_string(),
        ts: 1,
        seq: 1,
        status: "sent".to_string(),
        mention_targets,
        local_id: None,
    };
    // ① 不知道（NULL）② 权威地说"没有落点"（Some(vec![])）③ 两个同名的人各有自己的 n
    super::insert_message_if_new(&conn, &mk("m-none", None)).unwrap();
    super::insert_message_if_new(&conn, &mk("m-empty", Some(vec![]))).unwrap();
    super::insert_message_if_new(
        &conn,
        &mk(
            "m-two",
            Some(vec![
                MentionTarget {
                    id: "id-a".into(),
                    name: "张三".into(),
                    n: 1,
                },
                MentionTarget {
                    id: "id-b".into(),
                    name: "张三".into(),
                    n: 2,
                },
            ]),
        ),
    )
    .unwrap();

    let none = super::get_message_record(&conn, "m-none")
        .expect("m-none 读不回来")
        .mention_targets;
    assert!(
        none.is_none(),
        "NULL 必须读成 None（不知道）⇒ 呈现层继续按昵称兜底；实际 {none:?}"
    );
    let empty = super::get_message_record(&conn, "m-empty")
        .expect("m-empty 读不回来")
        .mention_targets;
    assert!(
        matches!(&empty, Some(v) if v.is_empty()),
        "显式空数组要读成 Some([])（发送方权威地说「这些段落都不是你」），不许塌成 None；实际 {empty:?}"
    );
    let want = Some(vec![("id-a".to_string(), 1u32), ("id-b".to_string(), 2)]);
    let pairs = |v: &Option<Vec<MentionTarget>>| {
        v.as_ref()
            .map(|t| t.iter().map(|x| (x.id.clone(), x.n)).collect::<Vec<_>>())
    };
    assert_eq!(
        pairs(
            &super::get_message_record(&conn, "m-two")
                .expect("m-two 读不回来")
                .mention_targets
        ),
        want,
        "同名两个人的落点必须各自保住自己的 id 与「第几次出现」—— 这正是 #122 要分开的东西"
    );
    let listed = super::get_latest_messages(&conn, "c1", 10)
        .unwrap()
        .into_iter()
        .find(|r| r.msg_id == "m-two")
        .expect("get_latest_messages 里找不到那条");
    assert_eq!(
        pairs(&listed.mention_targets),
        want,
        "两条读路径给的答案不一致 ⇒ 其中一条漏了这列"
    );
}

/// 库里那一列被写成坏 JSON（手工改库 / 半成品写入）时，读路径必须整份判成"不知道"。
#[test]
fn corrupted_mention_targets_column_reads_as_unknown_not_empty() {
    let path = temp_db_path();
    let conn = init(&path).expect("init fresh db");
    conn.execute_batch(
        "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status, mention_targets)
         VALUES ('m-junk','c1','peer-1','me','text','@张三 早',1,1,'sent','{这不是 JSON'),
                ('m-half','c1','peer-1','me','text','@张三 早',2,2,'sent','[{\"id\":\"a\",\"name\":\"张三\"}]');",
    )
    .expect("写入坏值（这两行是给读路径准备的，不许在写入侧就被挡掉）");

    for id in ["m-junk", "m-half"] {
        let rec = super::get_message_record(&conn, id).unwrap_or_else(|| panic!("{id} 读不回来"));
        assert!(
            rec.mention_targets.is_none(),
            "{id} 的落点读成了 {:?} ⇒ 半截/损坏必须整份判成「不知道」；\
             当成空落点会把「按昵称兜底」变成「权威地说谁都没 @」，比原缺陷更糟",
            rec.mention_targets
        );
        assert_eq!(
            rec.content, "@张三 早",
            "{id}：坏落点不许连累正文（§8 字节不变量）"
        );
    }
}

// ---------------------------------------------------------------------------
// 2026-10-19 数据安全：迁移前一致性快照 + busy_timeout
// ---------------------------------------------------------------------------

fn count_tables(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        [],
        |r| r.get(0),
    )
    .unwrap()
}

fn backup_paths(path: &Path) -> Vec<PathBuf> {
    let dir = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let prefix = format!("{stem}.pre-v");
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&prefix))
        })
        .collect()
}

fn assert_backup_is_snapshot(path: &Path, version: u32, tables: i64) {
    let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .expect("备份必须能只读打开");
    let integrity: String = c
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .expect("备份 integrity_check");
    assert_eq!(integrity, "ok", "备份必须通过 integrity_check");
    assert_eq!(read_user_version(&c), version, "备份必须停在迁移前版本");
    assert_eq!(count_tables(&c), tables, "备份必须保留迁移前的业务表数量");
}

fn cleanup_db_and_backups(path: &Path) {
    for p in backup_paths(path) {
        let _ = fs::remove_file(p);
    }
    let _ = fs::remove_file(path);
    let _ = fs::remove_file(path.with_extension("db-wal"));
    let _ = fs::remove_file(path.with_extension("db-shm"));
}

#[test]
fn pre_migration_backup_is_a_verified_snapshot_with_the_same_rows() {
    let path = temp_db_path();
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE probe (id INTEGER PRIMARY KEY, v TEXT NOT NULL);
         INSERT INTO probe(v) VALUES ('keep-me');
         PRAGMA user_version = 3;",
    )
    .unwrap();
    let tables = count_tables(&conn);

    super::backup_before_migration(&conn, &path, 3, tables).expect("备份应成功");

    let backups = backup_paths(&path);
    assert_eq!(backups.len(), 1, "恰好一份备份");
    assert_backup_is_snapshot(&backups[0], 3, tables);
    let kept: String = Connection::open(&backups[0])
        .unwrap()
        .query_row("SELECT v FROM probe", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, "keep-me", "备份必须包含迁移前的真实数据行");
    drop(conn);
    cleanup_db_and_backups(&path);
}

#[test]
fn init_backs_up_an_old_version_before_migrating_and_keeps_the_rows() {
    let path = temp_db_path();
    let conn = init(&path).expect("fresh db");
    conn.execute(
        "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status)
         VALUES ('m-keep','c1','A','B','text','保留我',1,1,'sent')",
        [],
    )
    .unwrap();
    let tables = count_tables(&conn);
    drop(conn);
    // 同一形状上把版本拨回旧版：只测迁移前保护/重放，不伪造历史 schema。
    let raw = Connection::open(&path).unwrap();
    raw.pragma_update(None, "user_version", 2).unwrap();
    drop(raw);

    let conn = init(&path).expect("旧版本应被备份后迁移");
    assert_eq!(read_user_version(&conn), DB_VERSION);
    let backups = backup_paths(&path);
    assert_eq!(backups.len(), 1, "需要迁移的库必须先留一份备份");
    assert_backup_is_snapshot(&backups[0], 2, tables);
    let kept: String = conn
        .query_row(
            "SELECT content FROM messages WHERE msg_id='m-keep'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, "保留我", "迁移后原有消息必须一字节不变");
    drop(conn);
    cleanup_db_and_backups(&path);
}

#[test]
fn fresh_or_already_current_db_creates_no_backup() {
    let path = temp_db_path();
    let conn = init(&path).expect("fresh db");
    assert!(backup_paths(&path).is_empty(), "全新库不应备份");
    drop(conn);
    let conn = init(&path).expect("reopen current db");
    assert!(backup_paths(&path).is_empty(), "已是最新版本的库不应备份");
    drop(conn);
    cleanup_db_and_backups(&path);
}

#[test]
fn downgrade_refusal_creates_no_backup_and_writes_nothing() {
    let path = temp_db_path();
    let conn = init(&path).expect("fresh db");
    drop(conn);
    let raw = Connection::open(&path).unwrap();
    raw.pragma_update(None, "user_version", DB_VERSION + 1)
        .unwrap();
    drop(raw);

    let err = init(&path).expect_err("未来版本必须拒绝打开");
    assert!(
        matches!(err, InitError::Downgrade { .. }),
        "必须是带类型的 Downgrade，实际 {err:?}"
    );
    assert!(
        backup_paths(&path).is_empty(),
        "降级判定在任何写入/备份之前 ⇒ 不应产生备份文件"
    );
    cleanup_db_and_backups(&path);
}

#[test]
fn init_sets_a_bounded_busy_timeout() {
    let path = temp_db_path();
    let conn = init(&path).expect("fresh db");
    let ms: i64 = conn
        .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        ms, 5_000,
        "连接必须有 5s 的有界等待，而不是立即 SQLITE_BUSY"
    );
    drop(conn);
    cleanup_db_and_backups(&path);
}

#[test]
fn every_supported_starting_version_replays_to_current_and_preserves_the_sentinel() {
    for from in 1..DB_VERSION {
        let path = temp_db_path();
        let conn = init(&path).expect("fresh db");
        conn.execute(
            "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status)
             VALUES ('m-sentinel','c1','A','B','text','跨版本保留',1,1,'sent')",
            [],
        )
        .unwrap();
        drop(conn);
        let raw = Connection::open(&path).unwrap();
        raw.pragma_update(None, "user_version", from).unwrap();
        drop(raw);

        let conn = init(&path).unwrap_or_else(|e| panic!("v{from} 应能迁移到 v{DB_VERSION}：{e}"));
        assert_eq!(read_user_version(&conn), DB_VERSION, "v{from} 的终态版本");
        let kept: String = conn
            .query_row(
                "SELECT content FROM messages WHERE msg_id='m-sentinel'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(kept, "跨版本保留", "v{from} 重放后哨兵消息必须还在");
        let backups = backup_paths(&path);
        assert_eq!(backups.len(), 1, "v{from} 需要迁移 ⇒ 必须有一份备份");
        assert_backup_is_snapshot(&backups[0], from, count_tables(&conn));
        drop(conn);
        cleanup_db_and_backups(&path);
    }
}

#[test]
fn a_corrupt_database_is_rejected_and_left_byte_for_byte_untouched() {
    let path = temp_db_path();
    let junk = b"this is not a sqlite database, do not replace it";
    fs::write(&path, junk).unwrap();

    let err = init(&path).expect_err("损坏文件必须拒绝，不能静默初始化成空库");
    assert!(
        matches!(err, InitError::Sqlite(_)),
        "损坏文件应是带类型的 Sqlite 错误，实际 {err:?}"
    );
    assert_eq!(
        fs::read(&path).unwrap(),
        junk,
        "拒绝打开时原文件必须一字节不变（不许被当成新库覆盖）"
    );
    assert!(backup_paths(&path).is_empty(), "损坏库不应产生备份");
    cleanup_db_and_backups(&path);
}

#[test]
fn a_backup_can_be_restored_and_migrated_again_without_losing_rows() {
    let path = temp_db_path();
    let conn = init(&path).expect("fresh db");
    conn.execute(
        "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status)
         VALUES ('m-restore','c1','A','B','text','可从备份恢复',1,1,'sent')",
        [],
    )
    .unwrap();
    drop(conn);
    let raw = Connection::open(&path).unwrap();
    raw.pragma_update(None, "user_version", 2).unwrap();
    drop(raw);
    let conn = init(&path).expect("备份并迁移");
    drop(conn);
    let backup = backup_paths(&path)
        .into_iter()
        .next()
        .expect("迁移前必须有备份");

    // 演练：把备份当作一份 4.x 数据恢复到另一个路径，读取 + 再迁移一次。
    let restored_path = path.with_file_name(format!(
        "{}-restored.db",
        path.file_stem().unwrap().to_string_lossy()
    ));
    fs::copy(&backup, &restored_path).unwrap();
    let restored = Connection::open(&restored_path).unwrap();
    assert_eq!(
        read_user_version(&restored),
        2,
        "恢复出来的必须是迁移前版本"
    );
    let kept: String = restored
        .query_row(
            "SELECT content FROM messages WHERE msg_id='m-restore'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, "可从备份恢复", "恢复出来的备份必须含原数据");
    drop(restored);

    let migrated = init(&restored_path).expect("恢复出的 4.x 数据应能再次迁移");
    assert_eq!(read_user_version(&migrated), DB_VERSION);
    let kept: String = migrated
        .query_row(
            "SELECT content FROM messages WHERE msg_id='m-restore'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept, "可从备份恢复", "再次迁移后数据必须还在");
    drop(migrated);
    cleanup_db_and_backups(&restored_path);
    cleanup_db_and_backups(&path);
}

#[test]
fn init_error_display_is_actionable_and_names_the_backup_file() {
    let d = InitError::Downgrade {
        current: DB_VERSION + 1,
    };
    let text = d.to_string();
    assert!(text.contains("DB user_version="), "{text}");
    assert!(text.contains("拒绝降级"), "{text}");

    let b = InitError::Backup {
        path: "/tmp/gosslan-backup.db".into(),
        reason: "disk full".into(),
    };
    let text = b.to_string();
    assert!(
        text.contains("/tmp/gosslan-backup.db") && text.contains("disk full"),
        "备份错误必须点名文件与原因：{text}"
    );
}

// ---------------------------------------------------------------------------
// 4.x 全实体语义保留：身份 / 好友 / 会话 / 消息 / 群 / 群成员 / 群文件 /
// 单聊与群聊离线队列 / 文件任务 / 文件队列 / 收藏 / 逻辑时钟 / 已读位置
// ---------------------------------------------------------------------------

/// 这条补的是"只验消息/身份"留下的盲区：从 v7（4.x 已有群与文件任务的时期）
/// 重放到 v11，逐实体断言关键字段与关联键原样保留，而不是只数行数。
///
/// v10 的群孤儿清理是这里最危险的步骤：它按 group_id + conv_id 双锚删群侧行，
/// 所以夹具同时建了 `groups` 行与 `group:<id>` 会话 —— 在册群的数据一条都不许少。
#[test]
fn every_4x_entity_survives_the_v7_to_current_replay_with_its_semantics() {
    let path = temp_db_path();
    let conn = init(&path).expect("fresh db");

    let secret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    conn.execute(
        "INSERT INTO settings(key, value) VALUES ('device_id','dev-local'),('x25519_secret',?1),('ed25519_secret',?1)",
        [secret],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO friends(device_id,nickname,avatar,x25519_pubkey,ed25519_pubkey,added_at)
         VALUES ('dev-friend','好友甲','a.png','x-pub','e-pub',1700000000)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO conversations(id,kind,name,unread,pinned,last_ts) VALUES
         ('dev-friend','single','好友甲',3,1,1700000100),
         ('group:g1','group','测试群',0,0,1700000200)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status)
         VALUES ('m-dm','dev-friend','dev-local','dev-friend','text','单聊正文',1700000100,1,'sent'),
                ('m-group','group:g1','dev-friend','dev-local','text','群聊正文',1700000200,2,'sent')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO groups(id,name,creator,created_at) VALUES ('g1','测试群','dev-local',1700000000)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO group_members(group_id,device_id) VALUES ('g1','dev-local'),('g1','dev-friend')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO group_reads(group_id,reader_id,last_read_ts) VALUES ('g1','dev-friend',1700000200)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO group_files(transfer_id,group_id,sender_id,name,size,sha256,status,created_at,scope,todo_id)
         VALUES ('gf-1','g1','dev-local','群文件.bin',4096,'aa11','completed',1700000300,'chat','')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO outbox(msg_id,peer_id,payload,created_at) VALUES ('m-dm','dev-friend','{\"type\":\"chat\"}',1700000100)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO group_outbox(msg_id,group_id,peer_id,payload,created_at)
         VALUES ('m-group','g1','dev-friend','{\"type\":\"group_chat\"}',1700000200)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO file_transfers(id,peer_id,name,size,direction,status,path,progress,created_at)
         VALUES ('ft-1','dev-friend','大文件.bin',1048576,'receive','done','/tmp/大文件.bin',1.0,1700000400)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO file_outbox(transfer_id,peer_id,group_id,local_path,name,size,status,attempts,next_attempt_at,created_at)
         VALUES ('fo-1','dev-friend',NULL,'/tmp/待发.bin','待发.bin',8192,'pending',2,1700000500,1700000400)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO favorites(id,msg_id,conv_id,sender_id,kind,content,ts,favorited_at,media_path,media_size)
         VALUES ('fav-1','m-dm','dev-friend','dev-friend','text','收藏正文',1700000100,1700000600,NULL,0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO conversation_clocks(conv_id,seq) VALUES ('group:g1',2)",
        [],
    )
    .unwrap();

    let before_tables = count_tables(&conn);
    conn.pragma_update(None, "user_version", 7).unwrap();
    drop(conn);

    let conn = init(&path).expect("v7 4.x 数据应能迁移到当前版本");
    assert_eq!(read_user_version(&conn), DB_VERSION);

    let scalar = |sql: &str| -> String {
        conn.query_row(sql, [], |r| r.get(0))
            .unwrap_or_else(|e| panic!("{sql} 读失败：{e}"))
    };
    assert_eq!(
        scalar("SELECT value FROM settings WHERE key='device_id'"),
        "dev-local"
    );
    assert_eq!(
        scalar("SELECT value FROM settings WHERE key='x25519_secret'"),
        secret
    );
    assert_eq!(
        scalar("SELECT nickname || '|' || x25519_pubkey || '|' || ed25519_pubkey FROM friends WHERE device_id='dev-friend'"),
        "好友甲|x-pub|e-pub"
    );
    assert_eq!(
        scalar("SELECT CAST(COUNT(*) AS TEXT) FROM conversations WHERE id IN ('dev-friend','group:g1')"),
        "2"
    );
    assert_eq!(
        scalar("SELECT content FROM messages WHERE msg_id='m-group'"),
        "群聊正文"
    );
    assert_eq!(
        scalar("SELECT name || '|' || creator FROM groups WHERE id='g1'"),
        "测试群|dev-local"
    );
    assert_eq!(
        scalar("SELECT CAST(COUNT(*) AS TEXT) FROM group_members WHERE group_id='g1'"),
        "2"
    );
    assert_eq!(
        scalar(
            "SELECT CAST(last_read_ts AS TEXT) FROM group_reads WHERE group_id='g1' AND reader_id='dev-friend'"
        ),
        "1700000200"
    );
    assert_eq!(
        scalar("SELECT name || '|' || sha256 || '|' || status FROM group_files WHERE transfer_id='gf-1'"),
        "群文件.bin|aa11|completed"
    );
    assert_eq!(
        scalar("SELECT payload FROM outbox WHERE msg_id='m-dm'"),
        "{\"type\":\"chat\"}"
    );
    assert_eq!(
        scalar("SELECT payload FROM group_outbox WHERE msg_id='m-group'"),
        "{\"type\":\"group_chat\"}"
    );
    assert_eq!(
        scalar("SELECT name || '|' || status || '|' || path FROM file_transfers WHERE id='ft-1'"),
        "大文件.bin|done|/tmp/大文件.bin"
    );
    assert_eq!(
        scalar("SELECT local_path || '|' || attempts FROM file_outbox WHERE transfer_id='fo-1'"),
        "/tmp/待发.bin|2"
    );
    assert_eq!(
        scalar("SELECT content FROM favorites WHERE id='fav-1'"),
        "收藏正文"
    );
    assert_eq!(
        scalar("SELECT CAST(seq AS TEXT) FROM conversation_clocks WHERE conv_id='group:g1'"),
        "2"
    );
    assert_eq!(scalar("PRAGMA integrity_check"), "ok");
    assert_eq!(
        conn.prepare("PRAGMA foreign_key_check")
            .unwrap()
            .query_map([], |_| Ok(()))
            .unwrap()
            .count(),
        0,
        "迁移后不应出现悬空外键"
    );

    let backups = backup_paths(&path);
    assert_eq!(backups.len(), 1, "v7→v11 必须先备份");
    assert_backup_is_snapshot(&backups[0], 7, before_tables);

    drop(conn);
    cleanup_db_and_backups(&path);
}

// ---------------------------------------------------------------------------
// 隐私：数据库、WAL/SHM 侧车与迁移备份都只允许属主读写（Unix）
// ---------------------------------------------------------------------------

/// 真实安装目录实测：`gosslan.db` 与 `-wal` 都是 `0644`，同机其他用户可读 ——
/// 而库里存着身份密钥与全部消息。启动时必须把主库、侧车与**新产生的备份**都收紧到
/// `0600`；备份是 `VACUUM INTO` 的完整副本，权限不能比原库宽。
#[cfg(unix)]
#[test]
fn init_tightens_database_sidecars_and_backup_to_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    let path = temp_db_path();
    let conn = init(&path).expect("fresh db");
    conn.execute("INSERT INTO settings(key,value) VALUES ('k','v')", [])
        .unwrap();
    // 显式造出“历史安装留下的 0644”，避免测试进程 umask=077 时平凡通过。
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    for suffix in ["-wal", "-shm"] {
        let p = PathBuf::from(format!("{}{}", path.display(), suffix));
        if p.exists() {
            fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
        }
    }
    // 强制走一次真实迁移，才会产生迁移前备份。
    conn.pragma_update(None, "user_version", 10).unwrap();
    drop(conn);

    let conn = init(&path).expect("v10 → v11");
    assert_eq!(mode(&path), 0o600, "主库必须收紧到 0600");
    for suffix in ["-wal", "-shm"] {
        let p = PathBuf::from(format!("{}{}", path.display(), suffix));
        if p.exists() {
            assert_eq!(mode(&p), 0o600, "{suffix} 侧车必须收紧到 0600");
        }
    }
    let backups = backup_paths(&path);
    assert_eq!(backups.len(), 1, "v10→v11 必须先备份");
    assert_eq!(
        mode(&backups[0]),
        0o600,
        "迁移备份是完整副本，权限不得比原库宽"
    );

    drop(conn);
    cleanup_db_and_backups(&path);
}

/// B6 之前（5.0.22–5.0.25）创建的迁移备份可能是 0644；启动时要补收紧。
/// 只认本库的 `<stem>.pre-v…-to-v….db`，同目录的其它 `.db` 不许误伤。
#[cfg(unix)]
#[test]
fn init_tightens_historical_backups_but_not_unrelated_files() {
    use std::os::unix::fs::PermissionsExt;

    fn mode(p: &Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    let path = temp_db_path();
    let dir = path.parent().unwrap().to_path_buf();
    let stem = path.file_stem().unwrap().to_string_lossy().to_string();
    let old_backup = dir.join(format!("{stem}.pre-v9-to-v10-1-2.db"));
    let unrelated = dir.join(format!("{stem}-notes.db"));
    fs::write(&old_backup, b"old backup").unwrap();
    fs::write(&unrelated, b"unrelated").unwrap();
    fs::set_permissions(&old_backup, fs::Permissions::from_mode(0o644)).unwrap();
    fs::set_permissions(&unrelated, fs::Permissions::from_mode(0o644)).unwrap();

    let conn = init(&path).expect("fresh db");
    assert_eq!(mode(&old_backup), 0o600, "历史迁移备份必须补收紧到 0600");
    assert_eq!(
        mode(&unrelated),
        0o644,
        "同目录其它文件不属于迁移备份，不许被改权限"
    );

    drop(conn);
    let _ = fs::remove_file(&old_backup);
    let _ = fs::remove_file(&unrelated);
    cleanup_db_and_backups(&path);
}

// ---------------------------------------------------------------------------
// 2026-10-24 审计 DB-02：迁移备份保留份数受控 + 统一清扫
// ---------------------------------------------------------------------------

/// 按 mtime 造新旧顺序：保留策略的判据就是"谁更旧"，不能只靠文件名猜。
fn set_mtime(p: &Path, secs: u64) {
    fs::OpenOptions::new()
        .write(true)
        .open(p)
        .unwrap()
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
        .unwrap();
}

/// 只保留最近 N 份，而且**删的必须是最旧的**。
///
/// 只数份数的断言不够：一个"删掉最新那份"的实现同样能数出 N 份，而那一份正是
/// `find_recovery_backup` 恢复时要用的一份 —— 删了它，恢复会安静地退回次新备份，
/// 数据没丢但排查方向被带偏，而且没人会发现。
#[test]
fn migration_backups_are_capped_to_the_newest_three() {
    let path = temp_db_path();
    let dir = path.parent().unwrap().to_path_buf();
    let stem = path.file_stem().unwrap().to_string_lossy().to_string();
    let total = super::MAX_MIGRATION_BACKUPS as u64 + 3;
    let mut made: Vec<PathBuf> = Vec::new();
    for i in 0..total {
        let p = dir.join(format!("{stem}.pre-v2-to-v{DB_VERSION}-1-{}.db", 1_000 + i));
        fs::write(&p, b"backup").unwrap();
        set_mtime(&p, 1_600_000_000 + i * 60);
        made.push(p);
    }

    let removed = super::sweep_old_backups(&path).expect("清扫应成功");
    assert_eq!(
        removed,
        made.len() - super::MAX_MIGRATION_BACKUPS,
        "超出保留份数的都必须删掉"
    );
    let left = backup_paths(&path);
    assert_eq!(
        left.len(),
        super::MAX_MIGRATION_BACKUPS,
        "保留份数必须受控：{left:?}"
    );
    for p in made.iter().take(made.len() - super::MAX_MIGRATION_BACKUPS) {
        assert!(!p.exists(), "最旧的备份必须被删：{}", p.display());
    }
    assert_eq!(
        super::find_recovery_backup(&path).as_deref(),
        made.last().map(PathBuf::as_path),
        "清扫后 find_recovery_backup 仍须选中最新那份（两处排序口径必须一致）"
    );
    cleanup_db_and_backups(&path);
}

/// 端到端：连续多轮"老库启动 ⇒ 迁前备份"，备份不能无限堆积，且每一轮之后
/// 都还留得下最新那份给恢复用。
#[test]
fn repeated_migrations_never_pile_up_backups() {
    let path = temp_db_path();
    drop(init(&path).expect("fresh db"));

    for round in 1..=super::MAX_MIGRATION_BACKUPS + 1 {
        let raw = Connection::open(&path).unwrap();
        raw.pragma_update(None, "user_version", 2).unwrap();
        drop(raw);
        drop(init(&path).expect("旧版本应被备份后迁移"));

        let backups = backup_paths(&path);
        assert!(
            backups.len() <= super::MAX_MIGRATION_BACKUPS,
            "第 {round} 轮之后备份 {} 份，超过上限 {}",
            backups.len(),
            super::MAX_MIGRATION_BACKUPS
        );
        let newest = super::find_recovery_backup(&path).expect("必须留着可恢复备份");
        assert!(
            newest.exists(),
            "恢复要用的那份不许被清扫删掉：{}",
            newest.display()
        );
    }
    assert_eq!(
        backup_paths(&path).len(),
        super::MAX_MIGRATION_BACKUPS,
        "跑满 N+1 轮后应正好停在上限"
    );
    cleanup_db_and_backups(&path);
}

/// 清扫失败必须带可检索的错误码（DB-02）。用**本测试独占的子目录**只读来制造删除失败：
/// 绝不能改共享 temp 目录的权限（同一进程里其它测试正往里写文件）。
#[cfg(unix)]
#[test]
fn a_failed_backup_sweep_reports_a_searchable_code() {
    use std::os::unix::fs::PermissionsExt;

    let root = std::env::temp_dir().join(format!(
        "gosslan-sweep-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&root).unwrap();
    let path = root.join("gosslan.db");
    for i in 0..super::MAX_MIGRATION_BACKUPS as u64 + 1 {
        let p = root.join(format!(
            "gosslan.pre-v2-to-v{DB_VERSION}-1-{}.db",
            2_000 + i
        ));
        fs::write(&p, b"backup").unwrap();
        set_mtime(&p, 1_600_000_000 + i * 60);
    }

    // r-x：能列目录、能 stat，但不能 unlink。
    fs::set_permissions(&root, fs::Permissions::from_mode(0o500)).unwrap();
    let result = super::sweep_old_backups(&path);
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();

    let err = result.expect_err("只读目录下删不掉过期备份，必须报错而不是静默");
    assert_eq!(
        err.code(),
        "BACKUP_SWEEP_FAILED",
        "清扫失败必须可检索：{err}"
    );
    assert!(
        backup_paths(&path).len() > super::MAX_MIGRATION_BACKUPS,
        "删除失败时过期备份确实还在（判据没有空转）"
    );

    for p in backup_paths(&path) {
        let _ = fs::remove_file(p);
    }
    let _ = fs::remove_dir_all(&root);
}

/// 清扫失败**不许拦人开机**（DB-02）：库和备份都还在，删不掉的只是旧副本。
/// 判据钉在唯一调用点的形状上 —— 写成 `sweep_old_backups(path)?` 就变成
/// "备份目录权限有问题 ⇒ 应用打不开"。
///
/// 复审（2026-10-24）：失败串不再 `eprintln!`（打包版 Windows 没有控制台 = 等于没写），
/// 改为排队进 `startup_notices`，由 `state.rs` 在 `Logger::new` 之后落盘。
#[test]
fn backup_sweep_failure_is_logged_not_propagated() {
    let src = include_str!("../db.rs");
    // 只留代码行：db.rs 的注释里也写着这个函数名。
    let code: String = src
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let call = "sweep_old_backups(path)";
    assert_eq!(
        code.matches(call).count(),
        1,
        "只许一个调用点（统一清扫）：清扫口径一旦散成多处，保留份数就没人负责"
    );
    let at = code.find(call).unwrap() + call.len();
    let window: String = code[at..].chars().take(320).collect();
    assert!(
        !window.trim_start().starts_with('?'),
        "清扫失败不许用 `?` 冒泡：备份目录权限问题会把应用拦在启动外"
    );
    assert!(
        window.contains("e.code()"),
        "清扫失败必须带可检索码（`BackupSweepError::code` = BACKUP_SWEEP_FAILED），否则备份堆积无从发现"
    );
    assert!(
        code.contains("\"BACKUP_SWEEP_FAILED\""),
        "错误码的字面量只许有一个家（`BackupSweepError::code`）"
    );
    assert!(
        window.contains("startup_notices"),
        "失败串必须排队给 logger（eprintln 在打包版 Windows 里等于没写）"
    );
    // 另一半：调用方必须真的把它写进日志，而不是收了不用。
    let state = include_str!("../state.rs");
    assert!(
        state.contains("db::init_with_notices"),
        "state.rs 必须用带诊断串的 init"
    );
    let at = state
        .find("for note in startup_notices")
        .expect("state.rs 必须在 logger 就绪后消费 startup_notices");
    let window: String = state[at..].chars().take(160).collect();
    assert!(
        window.contains("logger.warn"),
        "排队的诊断串必须真的写进 logger（收了不用等于没写）：{window}"
    );
}

// ---------------------------------------------------------------------------
// 真实数据副本演练（手动、#[ignore]）
// ---------------------------------------------------------------------------

/// 演练快照：表名 / 每表行数 / 索引清单（三样都必须跨迁移保持一致）。
#[cfg(unix)]
type DrillSnapshot = (Vec<String>, Vec<(String, i64)>, Vec<(String, String)>);

/// 用**真实安装库的只读副本**跑一次生产 `init`，逐表比对行数与关键字段聚合，
/// 并校验迁移前备份可用。它不是“真实 4.x schema”的替代品，但能证明真实数据
/// 体量/形状在当前迁移链下不丢行、不改关键字段。
///
/// 跑法：
/// ```text
/// cp/vacuum 一份副本 → sqlite3 copy.db 'PRAGMA user_version=10'
/// GOSSLAN_DRILL_DB=/tmp/.../copy.db \
///   cargo test --lib --features bluetooth real_data_copy_replays_migration \
///   -- --ignored --nocapture
/// ```
/// 副本与备份都在 `/tmp`，只读源库；跑完由执行者删除。
#[cfg(unix)]
#[ignore = "真实数据副本演练：显式设置 GOSSLAN_DRILL_DB 指向一份副本"]
#[test]
fn real_data_copy_replays_migration_without_losing_rows() {
    let path = std::env::var("GOSSLAN_DRILL_DB").expect("GOSSLAN_DRILL_DB 未设置");
    let path = PathBuf::from(path);
    assert!(path.exists(), "演练副本不存在：{}", path.display());

    let snapshot = |conn: &Connection| -> DrillSnapshot {
        let mut stmt = conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .unwrap();
        let tables: Vec<String> = stmt
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let mut counts = Vec::new();
        for t in &tables {
            let n: i64 = conn
                .query_row(
                    &format!("SELECT COUNT(*) FROM \"{}\"", t.replace('"', "\"\"")),
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            counts.push((t.clone(), n));
        }
        // 关键字段聚合：只比长度/时间/行数，不读正文、不落日志。
        let mut semantic = Vec::new();
        for (t, expr) in [
            (
                "messages",
                "COUNT(*) || ':' || COALESCE(SUM(LENGTH(content)),0) || ':' || COALESCE(SUM(ts),0)",
            ),
            (
                "friends",
                "COUNT(*) || ':' || COALESCE(SUM(LENGTH(device_id)),0) || ':' || COALESCE(SUM(added_at),0)",
            ),
            (
                "groups",
                "COUNT(*) || ':' || COALESCE(SUM(LENGTH(name)),0) || ':' || COALESCE(SUM(created_at),0)",
            ),
            (
                "settings",
                "COUNT(*) || ':' || COALESCE(SUM(LENGTH(key)),0) || ':' || COALESCE(SUM(LENGTH(value)),0)",
            ),
            (
                "file_transfers",
                "COUNT(*) || ':' || COALESCE(SUM(size),0) || ':' || COALESCE(SUM(created_at),0)",
            ),
        ] {
            let exists: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    [t],
                    |r| r.get(0),
                )
                .unwrap();
            if exists == 0 {
                continue;
            }
            let v: String = conn
                .query_row(&format!("SELECT {expr} FROM \"{t}\""), [], |r| r.get(0))
                .unwrap();
            semantic.push((t.to_string(), v));
        }
        (tables, counts, semantic)
    };

    let raw = Connection::open(&path).unwrap();
    assert_eq!(
        read_user_version(&raw),
        10,
        "演练前请把副本 user_version 置为 10"
    );
    let before = snapshot(&raw);
    drop(raw);

    let conn = init(&path).expect("真实数据副本必须能迁移");
    assert_eq!(read_user_version(&conn), DB_VERSION);
    let after = snapshot(&conn);
    assert_eq!(
        before, after,
        "表集合/逐表行数/关键字段聚合在迁移前后必须完全一致"
    );

    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap();
    assert_eq!(integrity, "ok");
    let backups = backup_paths(&path);
    assert_eq!(backups.len(), 1, "v10→v11 必须先产生一份备份");
    assert_backup_is_snapshot(&backups[0], 10, before.0.len() as i64);

    println!(
        "drill ok: tables={} total_rows={} backup={}",
        before.0.len(),
        before.1.iter().map(|(_, n)| n).sum::<i64>(),
        backups[0].display()
    );
    drop(conn);
}

// ---------------------------------------------------------------------------
// 真实 4.x v10 schema（原样取自 git 0b84f11^）→ 当前版本
// ---------------------------------------------------------------------------

/// 与 `every_4x_entity_survives...` 的区别：那条用的是**当前 SCHEMA 改版本号**，
/// 只能证明迁移步骤幂等；这条用的是 **v11 之前那个提交的原始 DDL**（夹具文件逐字来自
/// `git show 0b84f11^:src-tauri/src/db.rs`），能证明真实的 v10 表形状也能被当前
/// `init()` 接住，且 18 张历史表里的数据一条不少。
const V10_SCHEMA: &str = include_str!("../../../docs/architecture/fixtures/v10_schema.sql");

#[test]
fn a_real_v10_schema_migrates_with_every_entity_intact() {
    let path = temp_db_path();
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(V10_SCHEMA)
        .expect("v10 原始 DDL 必须能建库");
    assert!(
        !super::column_exists(&conn, "messages", "mention_targets").unwrap(),
        "v10 的 messages 不该有 v11 才加的 mention_targets"
    );
    assert_eq!(count_tables(&conn), 18, "v10 原始 SCHEMA 的表数");

    let secret = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    conn.execute(
        "INSERT INTO settings(key, value) VALUES ('device_id','dev-local'),('x25519_secret',?1),('ed25519_secret',?1)",
        [secret],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO friends(device_id,nickname,avatar,x25519_pubkey,ed25519_pubkey,added_at)
         VALUES ('dev-friend','好友甲','a.png','x-pub','e-pub',1700000000)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO conversations(id,kind,name,unread,pinned,last_ts) VALUES
         ('dev-friend','single','好友甲',3,1,1700000100),
         ('group:g1','group','测试群',0,0,1700000200)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status)
         VALUES ('m-v10','group:g1','dev-friend','dev-local','text','v10 正文',1700000200,2,'sent')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO groups(id,name,creator,created_at) VALUES ('g1','测试群','dev-local',1700000000)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO group_members(group_id,device_id) VALUES ('g1','dev-local'),('g1','dev-friend')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO group_reads(group_id,reader_id,last_read_ts) VALUES ('g1','dev-friend',1700000200)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO group_files(transfer_id,group_id,sender_id,name,size,sha256,status,created_at,scope,todo_id)
         VALUES ('gf-v10','g1','dev-local','群文件.bin',4096,'aa11','completed',1700000300,'chat','')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO outbox(msg_id,peer_id,payload,created_at) VALUES ('m-v10','dev-friend','{\"type\":\"chat\"}',1700000100)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO group_outbox(msg_id,group_id,peer_id,payload,created_at)
         VALUES ('m-v10','g1','dev-friend','{\"type\":\"group_chat\"}',1700000200)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO file_transfers(id,peer_id,name,size,direction,status,path,progress,created_at)
         VALUES ('ft-v10','dev-friend','大文件.bin',1048576,'receive','done','/tmp/大文件.bin',1.0,1700000400)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO file_outbox(transfer_id,peer_id,group_id,local_path,name,size,status,attempts,next_attempt_at,created_at)
         VALUES ('fo-v10','dev-friend',NULL,'/tmp/待发.bin','待发.bin',8192,'pending',2,1700000500,1700000400)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO favorites(id,msg_id,conv_id,sender_id,kind,content,ts,favorited_at,media_path,media_size)
         VALUES ('fav-v10','m-v10','group:g1','dev-friend','text','收藏正文',1700000100,1700000600,NULL,0)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO conversation_clocks(conv_id,seq) VALUES ('group:g1',2)",
        [],
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 10).unwrap();
    drop(conn);

    let conn = init(&path).expect("真实 v10 schema 必须能迁移到当前版本");
    assert_eq!(read_user_version(&conn), DB_VERSION);
    assert!(
        super::column_exists(&conn, "messages", "mention_targets").unwrap(),
        "v10→v11 必须补上 mention_targets"
    );

    let scalar = |sql: &str| -> String {
        conn.query_row(sql, [], |r| r.get(0))
            .unwrap_or_else(|e| panic!("{sql} 读失败：{e}"))
    };
    assert_eq!(
        scalar("SELECT value FROM settings WHERE key='device_id'"),
        "dev-local"
    );
    assert_eq!(
        scalar("SELECT value FROM settings WHERE key='x25519_secret'"),
        secret
    );
    assert_eq!(
        scalar("SELECT nickname || '|' || x25519_pubkey || '|' || ed25519_pubkey FROM friends WHERE device_id='dev-friend'"),
        "好友甲|x-pub|e-pub"
    );
    assert_eq!(
        scalar("SELECT content FROM messages WHERE msg_id='m-v10'"),
        "v10 正文"
    );
    assert_eq!(
        scalar("SELECT name || '|' || creator FROM groups WHERE id='g1'"),
        "测试群|dev-local"
    );
    assert_eq!(
        scalar("SELECT CAST(COUNT(*) AS TEXT) FROM group_members WHERE group_id='g1'"),
        "2"
    );
    assert_eq!(
        scalar("SELECT CAST(last_read_ts AS TEXT) FROM group_reads WHERE group_id='g1' AND reader_id='dev-friend'"),
        "1700000200"
    );
    assert_eq!(
        scalar("SELECT name || '|' || sha256 || '|' || status FROM group_files WHERE transfer_id='gf-v10'"),
        "群文件.bin|aa11|completed"
    );
    assert_eq!(
        scalar("SELECT payload FROM outbox WHERE msg_id='m-v10'"),
        "{\"type\":\"chat\"}"
    );
    assert_eq!(
        scalar("SELECT payload FROM group_outbox WHERE msg_id='m-v10'"),
        "{\"type\":\"group_chat\"}"
    );
    assert_eq!(
        scalar("SELECT name || '|' || status || '|' || path FROM file_transfers WHERE id='ft-v10'"),
        "大文件.bin|done|/tmp/大文件.bin"
    );
    assert_eq!(
        scalar("SELECT local_path || '|' || attempts FROM file_outbox WHERE transfer_id='fo-v10'"),
        "/tmp/待发.bin|2"
    );
    assert_eq!(
        scalar("SELECT content FROM favorites WHERE id='fav-v10'"),
        "收藏正文"
    );
    assert_eq!(scalar("PRAGMA integrity_check"), "ok");

    let backups = backup_paths(&path);
    assert_eq!(backups.len(), 1, "v10→v11 必须先备份");
    assert_backup_is_snapshot(&backups[0], 10, 18);

    drop(conn);
    cleanup_db_and_backups(&path);
}

#[test]
fn v13_to_v14_backfills_local_id_and_adds_unique_index() {
    // ① 新装用户：SCHEMA + post-schema 就该有列与唯一索引。
    let fresh = Connection::open_in_memory().unwrap();
    fresh.execute_batch(SCHEMA).unwrap();
    super::ensure_post_schema_shape(&fresh).unwrap();
    assert!(super::column_exists(&fresh, "messages", "local_id").unwrap());
    let n: i64 = fresh
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_messages_local_id'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(n, 1, "新库必须建 local_id 唯一索引");

    // ② 造 v13 形状（messages 还没有 local_id），塞两行老数据。
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn.execute_batch(
        "DROP TABLE messages;
         CREATE TABLE messages (
             id               INTEGER PRIMARY KEY AUTOINCREMENT,
             msg_id           TEXT UNIQUE NOT NULL,
             conv_id          TEXT NOT NULL,
             sender_id        TEXT NOT NULL,
             receiver_id      TEXT NOT NULL,
             kind             TEXT NOT NULL,
             content          TEXT NOT NULL,
             ts               INTEGER NOT NULL,
             seq              INTEGER NOT NULL DEFAULT 0,
             status           TEXT NOT NULL DEFAULT 'sent',
             mention_targets  TEXT
         );
         INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status)
         VALUES ('m1','c1','u1','u2','text','a',1,1,'sent'),
                ('m2','c1','u1','u2','text','b',2,2,'sent');",
    )
    .unwrap();
    conn.execute_batch("PRAGMA user_version = 13;").unwrap();
    run_migrations(&conn, 13).expect("v13→v14 迁移本身不许报错");

    assert!(
        super::column_exists(&conn, "messages", "local_id").unwrap(),
        "迁移没补 local_id ⇒ 新代码的列表 key 只能退回 msg_id，乐观气泡仍会换 key"
    );
    let rows: Vec<(String, String)> = conn
        .prepare("SELECT msg_id, local_id FROM messages ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(
        rows,
        vec![
            ("m1".to_string(), "m1".to_string()),
            ("m2".to_string(), "m2".to_string())
        ],
        "老行必须回填 msg_id（全局唯一、天然稳定）"
    );

    let dup = conn.execute(
        "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status, local_id)
         VALUES ('m3','c1','u1','u2','text','c',3,3,'sent','m1')",
        [],
    );
    assert!(
        dup.is_err(),
        "local_id 唯一索引必须拒绝重复 key（两行互相覆盖测量/DOM）"
    );
}

/// v14 → v15：`messages.fail_code`（失败原因码）。
///
/// 这一条的重点在**不回填**：v15 之前没有任何地方记过原因，回填只能靠猜
/// （"那条 failed 大概是重试耗尽"），而猜出来的码会被界面当成事实念给用户 ——
/// 那是比"说不清原因"更坏的结果。所以老行必须保持 NULL，NULL 的含义写进契约：
/// **这一格没记过原因**，不是"原因未知所以随便给一个"。
#[test]
fn v14_to_v15_adds_nullable_fail_code_without_backfilling() {
    // ① 新装用户：只走 SCHEMA 就该有这一列（且没有索引 —— 它只随行读回，从不按码查）。
    let fresh = Connection::open_in_memory().unwrap();
    fresh.execute_batch(SCHEMA).unwrap();
    super::ensure_post_schema_shape(&fresh).unwrap();
    assert!(
        super::column_exists(&fresh, "messages", "fail_code").unwrap(),
        "新库没有这一列 ⇒ 全新安装的用户永远说不清失败原因"
    );
    let idx: i64 = fresh
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND sql LIKE '%fail_code%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        idx, 0,
        "fail_code 不该有索引（与 mention_targets 同一待遇：加索引就是加写放大）"
    );

    // ② 造 v14 形状（有 local_id、没有 fail_code），三行老数据里**包含一行已经是 failed 的**。
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn.execute_batch(
        "DROP TABLE messages;
         CREATE TABLE messages (
             id               INTEGER PRIMARY KEY AUTOINCREMENT,
             msg_id           TEXT UNIQUE NOT NULL,
             conv_id          TEXT NOT NULL,
             sender_id        TEXT NOT NULL,
             receiver_id      TEXT NOT NULL,
             kind             TEXT NOT NULL,
             content          TEXT NOT NULL,
             ts               INTEGER NOT NULL,
             seq              INTEGER NOT NULL DEFAULT 0,
             status           TEXT NOT NULL DEFAULT 'sent',
             mention_targets  TEXT,
             local_id         TEXT
         );
         INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status, local_id)
         VALUES ('m1','c1','u1','u2','text','a',1,1,'failed','m1'),
                ('m2','c1','u1','u2','text','b',2,2,'sent','m2');",
    )
    .unwrap();
    conn.execute_batch("PRAGMA user_version = 14;").unwrap();
    run_migrations(&conn, 14).expect("v14→v15 迁移本身不许报错");
    assert_eq!(read_user_version(&conn), DB_VERSION, "版本号要推进到当前");

    let rows: Vec<(String, String, Option<String>)> = conn
        .prepare("SELECT msg_id, status, fail_code FROM messages ORDER BY id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    assert_eq!(
        rows,
        vec![
            ("m1".to_string(), "failed".to_string(), None),
            ("m2".to_string(), "sent".to_string(), None),
        ],
        "老行必须原样保留：状态不许被动，原因码也不许被猜出来填上"
    );

    // ③ 迁移之后新写的失败要能落码（列可用，不是只建了个空壳）。
    //    码用常量，不在这里手抄字面量 —— 手抄的那份与词表漂了没人发现。
    conn.execute(
        "UPDATE messages SET status = 'failed', fail_code = ?1 WHERE msg_id = 'm2'",
        rusqlite::params![crate::error_codes::SEND_RETRY_EXPIRED],
    )
    .unwrap();
    let after: Option<String> = conn
        .query_row(
            "SELECT fail_code FROM messages WHERE msg_id = 'm2'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        after.as_deref(),
        Some(crate::error_codes::SEND_RETRY_EXPIRED),
        "列建了但写不进去 = 空壳字段"
    );

    // ④ 幂等：列已存在时再跑一次不许报错（重放同版本的库、或 SCHEMA 先建过）。
    let again = Connection::open_in_memory().unwrap();
    again.execute_batch(SCHEMA).unwrap();
    again.execute_batch("PRAGMA user_version = 14;").unwrap();
    run_migrations(&again, 14).expect("列已经在 SCHEMA 里时，v14→v15 必须静默通过");
}

/// P2 #23：v7/v10 的孤儿清理是**尽力而为**（失败不拦启动），代价是 `user_version` 照常
/// 前进 ⇒ 失败的那几条语句永不重放。现在失败会记一笔欠账，下一次启动补跑；清干净后删账。
#[test]
fn pending_group_orphan_cleanup_is_retried_on_next_startup() {
    let path = temp_db_path();
    let conn = init(&path).expect("init fresh db");
    conn.execute(
        "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts) \
         VALUES('m-orphan','group:ghost','p1','me','text','x',1)",
        [],
    )
    .unwrap();
    // 模拟「上一轮迁移里那几条 DELETE 失败」：留下欠账键
    set_setting(&conn, GROUP_ORPHAN_RETRY_KEY, "1").unwrap();
    drop(conn);

    let (conn, notices) = init_with_notices(&path).expect("reopen");
    let left: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM messages WHERE msg_id = 'm-orphan'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(left, 0, "有欠账 ⇒ 下一次启动必须补跑清理");
    assert_eq!(
        get_setting(&conn, GROUP_ORPHAN_RETRY_KEY),
        None,
        "清干净后欠账要删掉，否则每次启动都白跑一遍"
    );
    assert!(
        notices.iter().any(|n| n.contains("孤儿清理")),
        "补跑成功要留启动通知（否则用户只看到日志里的 v7/v10 告警就永远不知道后来补上了）：{notices:?}"
    );
    drop(conn);
    cleanup_db_and_backups(&path);
}

// ---------------------------------------------------------------------------
// v16 → v17：群任务标签（关联表 + 候选池）
// ---------------------------------------------------------------------------

/// **反例自证 1**：同一个任务重复挂同一个标签必须被数据库拒掉。
///
/// 判据不是"表里有唯一索引定义"，而是真的插两次会红：把 `todo_task_tags` 的主键
/// `(todo_id, tag)` 去掉（例如误改成自增 id），下面 `second` 的 exec 就会成功，测试立即失败。
/// 同时验证 v16→v17 迁移会把历史消息里的 `tags` 回填进来（混合版本期间旧库可能已收到过）。
///
/// **反例自证 2（大小写）**：`["Bug", "bug", "UI"]` 必须按小写判等归成两条，且保留首次写法 `Bug`。
/// 把 `normalize_todo_tags` 里的 `to_lowercase()` 去掉，回填会变成 3 行关联 / 3 行候选，下面断言立即红。
#[test]
fn v16_to_v17_backfills_todo_tags_and_enforces_unique_constraint() {
    let path = temp_db_path();
    let conn = init(&path).expect("init fresh db");
    // 造一个"v16 的旧库"：清空标签表、写入一条带 tags 的 todo 消息，再把版本压回 16。
    conn.execute("DELETE FROM todo_task_tags", []).unwrap();
    conn.execute("DELETE FROM todo_tag_pool", []).unwrap();
    conn.execute(
        "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status) \
         VALUES(?1, ?2, ?3, ?4, 'todo', ?5, ?6, 1, 'sent')",
        params![
            "m-tags-1",
            "group:g-tags",
            "alice",
            "g-tags",
            r#"{"todo_id":"t-tags-1","title":"修登录","tags":["Bug","bug","UI"]}"#,
            1000i64
        ],
    )
    .unwrap();
    conn.execute("PRAGMA user_version = 16", []).unwrap();
    drop(conn);

    let conn = init(&path).expect("re-init v16 db");
    assert_eq!(
        read_user_version(&conn),
        DB_VERSION,
        "v16 旧库应升到当前 DB_VERSION"
    );
    // 回填：`bug` 与 `Bug` 按小写判等只留一行，关联 2 行、候选池 2 行，写法保留首次的 `Bug`。
    let assoc: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM todo_task_tags WHERE todo_id = 't-tags-1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        assoc, 2,
        "回填后应只有 Bug / UI 两行关联（大小写不敏感去重）"
    );
    let pool: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM todo_tag_pool WHERE group_id = 'g-tags'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(pool, 2, "候选池应回填两行（大小写不敏感去重）");
    let kept_case: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM todo_tag_pool WHERE group_id = 'g-tags' AND tag = 'Bug'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(kept_case, 1, "候选池保留首次输入时的原始大小写 `Bug`");

    // 唯一约束：同一 (todo_id, tag) 第二行必须被拒。
    let second = conn.execute(
        "INSERT INTO todo_task_tags(group_id, todo_id, tag, updated_at) VALUES('g-tags','t-tags-1','Bug',2000)",
        [],
    );
    assert!(
        second.is_err(),
        "同一个任务重复挂同一个标签必须被唯一约束拒掉（把主键去掉这条就会红）"
    );

    // 后输入的小写 `bug` 复用候选池里的 `Bug`：不新建 `bug` 行。
    apply_todo_tags(&conn, "g-tags", "t-tags-1", &["bug".to_string()], 3000).unwrap();
    let lower_rows: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM todo_tag_pool WHERE group_id = 'g-tags' AND tag = 'bug'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(lower_rows, 0, "`bug` 必须命中已有的 `Bug`，不新建重复候选");
    let assoc_after: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM todo_task_tags WHERE todo_id = 't-tags-1' AND tag = 'Bug'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(assoc_after, 1, "关联也按候选池的首次写法落库");
    drop(conn);
    cleanup_db_and_backups(&path);
}

/// **反例自证 2**：从任务上移除标签只解除关联，**候选池不删**；
/// 超过 90 天没被任何任务"说"过的候选才在读取时被清掉。
///
/// 如果误把"解除关联"实现成 `DELETE FROM todo_tag_pool`，或者把保留期清成 0，
/// 下面两条断言会分别红。
#[test]
fn tag_pool_survives_unlink_and_cleans_only_stale_candidates() {
    let path = temp_db_path();
    let conn = init(&path).expect("init fresh db");
    let now = 1_700_000_000_000i64;
    let tags = vec!["长期".to_string(), "临时".to_string()];
    apply_todo_tags(&conn, "g1", "t1", &tags, now).unwrap();
    // 解除关联（空集合 = 明确清空），候选池应原样保留。
    apply_todo_tags(&conn, "g1", "t1", &[], now + 1).unwrap();
    let mut kept: Vec<String> = list_todo_tag_candidates(&conn, "g1", now + 2)
        .unwrap()
        .into_iter()
        .map(|c| c.tag)
        .collect();
    kept.sort_unstable();
    assert_eq!(
        kept,
        vec!["临时".to_string(), "长期".to_string()],
        "移除标签只解除关联，候选池必须还在"
    );

    // 把其中一个候选推到保留期之外 → 只剩最近那个。
    let stale = now - (TODO_TAG_POOL_RETENTION_DAYS + 1) * 24 * 60 * 60 * 1000;
    conn.execute(
        "UPDATE todo_tag_pool SET last_used_at = ?1 WHERE group_id = 'g1' AND tag = '临时'",
        params![stale],
    )
    .unwrap();
    let cleaned = list_todo_tag_candidates(&conn, "g1", now).unwrap();
    assert_eq!(
        cleaned.iter().map(|c| c.tag.as_str()).collect::<Vec<_>>(),
        vec!["长期"],
        "超过保留期的候选应在读取时被清理"
    );
    drop(conn);
    cleanup_db_and_backups(&path);
}
