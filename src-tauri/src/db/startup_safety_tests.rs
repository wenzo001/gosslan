// 职责边界：启动安全边界（2026-10-20 P0）——孤儿 sending 恢复、启动数据计数、可恢复备份探测。
// 本册由 db.rs 末尾的 `#[cfg(test)] mod startup_safety_tests;` 直接声明（不是 include!），
// 所以这里的 `use super::*` 指的就是 db 模块。
use super::*;

fn db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn
}

fn insert_msg(conn: &Connection, msg_id: &str, status: &str) {
    conn.execute(
            "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status)
             VALUES(?1, 'peer', 'me', 'peer', 'text', 'x', 1, 1, ?2)",
            params![msg_id, status],
        )
        .unwrap();
}

fn status(conn: &Connection, msg_id: &str) -> String {
    conn.query_row(
        "SELECT status FROM messages WHERE msg_id = ?1",
        params![msg_id],
        |r| r.get(0),
    )
    .unwrap()
}

fn count(conn: &Connection, sql: &str) -> i64 {
    conn.query_row(sql, [], |r| r.get(0)).unwrap()
}

#[test]
fn a_failing_ddl_batch_leaves_no_half_schema_behind() {
    let conn = Connection::open_in_memory().unwrap();
    // 第一句是合法 DDL（本该建出 half_applied），第二句语法错误 ⇒ 整批必须回滚。
    // 这正是 DB-01 的注入点：旧实现两句分开跑时，这一段会留下 half_applied。
    let ddl = "CREATE TABLE half_applied(x INTEGER);\nCREATE TABLE oops (";
    let err = apply_base_schema_atomically(&conn, ddl, None).unwrap_err();
    assert_eq!(
        err.code(),
        "SCHEMA_MIGRATE_FAILED",
        "DDL 事务失败必须可定位到错误码：{err}"
    );
    assert!(
        err.to_string().contains("基础 schema"),
        "错误串要指出是哪一段 DDL 失败：{err}"
    );
    let tables: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        tables, 0,
        "DDL 事务失败后一张业务表都不许留下（留下 half_applied 就是 DB-01 的半迁移状态）"
    );
}

/// DB-01 的正面半边：两个 DDL 段落地后都在，且内容层那张表也随事务一起提交。
#[test]
fn the_base_schema_and_the_content_schema_land_together() {
    let conn = Connection::open_in_memory().unwrap();
    apply_base_schema_atomically(&conn, SCHEMA, None).unwrap();
    let has = |name: &str| -> bool {
        conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            params![name],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            > 0
    };
    assert!(has("messages"), "基础 schema 必须建出业务表");
    assert!(
        has("content_transfers"),
        "内容层 schema 必须与基础 schema 同批提交（分层不变，事务只有一个）"
    );
}

/// 全新库的 `user_version` 必须和建表在**同一个事务**里（审计 DB-01 复审）。
///
/// 旧写法在 DDL 事务提交之后单独 `pragma_update`：崩在两者之间会留下
/// "表齐全、version=0" 的库，下次启动按老库处理、重放整条迁移链。
#[test]
fn fresh_version_is_written_inside_the_ddl_transaction() {
    let conn = Connection::open_in_memory().unwrap();
    apply_base_schema_atomically(&conn, SCHEMA, Some(DB_VERSION)).unwrap();
    let v: u32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, DB_VERSION, "成功路径：版本与表一起落地");

    let conn = Connection::open_in_memory().unwrap();
    let ddl = "CREATE TABLE half_applied(x INTEGER);\nCREATE TABLE oops (";
    assert!(
        apply_base_schema_atomically(&conn, ddl, Some(DB_VERSION)).is_err(),
        "中途失败的 DDL 必须回传错误"
    );
    let v: u32 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(v, 0, "DDL 回滚时版本号也必须回滚（否则就是半迁移状态）");
}

/// 启动恢复只碰「sending 且两张 outbox 表都没有行」的孤儿。
/// 有队列行的（还能补发）、以及其他终态的，一个都不许改。
#[test]
fn orphan_sending_is_recovered_but_queued_and_terminal_rows_are_untouched() {
    let conn = db();
    insert_msg(&conn, "orphan", "sending");
    insert_msg(&conn, "queued", "sending");
    insert_msg(&conn, "group-queued", "sending");
    insert_msg(&conn, "delivered", "delivered");
    insert_msg(&conn, "failed", "failed");
    // 文件管线：1:1 与群文件都以 sending 起步，但由 file_transfers / group_files
    // 管状态，从不写这两张 outbox 表 ⇒ 启动恢复**不许**把它们判死。
    insert_msg(&conn, "file-transfer-1", "sending");
    insert_msg(&conn, "gfile-transfer-2", "sending");
    conn.execute(
        "INSERT INTO outbox(msg_id, peer_id, payload, created_at) VALUES('queued','peer','{}',1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO group_outbox(msg_id, group_id, peer_id, payload, created_at)
             VALUES('group-queued','g','peer','{}',1)",
        [],
    )
    .unwrap();

    assert_eq!(recover_orphan_sending_messages(&conn).unwrap(), 1);
    assert_eq!(
        status(&conn, "orphan"),
        "failed",
        "无队列行的 sending 必须落终态"
    );
    assert_eq!(
        status(&conn, "queued"),
        "sending",
        "有单聊队列行 ⇒ 还能补发，不许判死"
    );
    assert_eq!(
        status(&conn, "group-queued"),
        "sending",
        "有群队列行 ⇒ 同上"
    );
    assert_eq!(status(&conn, "delivered"), "delivered");
    assert_eq!(status(&conn, "failed"), "failed");
    assert_eq!(
        status(&conn, "file-transfer-1"),
        "sending",
        "1:1 文件由 file_outbox/file_transfers 管状态，孤儿恢复不许误判"
    );
    assert_eq!(
        status(&conn, "gfile-transfer-2"),
        "sending",
        "群文件由 group_files 管状态，孤儿恢复不许误判（发送与接收两侧都以 sending 起步）"
    );
    // 幂等：第二次没有可改的行
    assert_eq!(recover_orphan_sending_messages(&conn).unwrap(), 0);
    // ★ 原因必须落库（DB v14→v15）：这类失败**只有本机知道**，对方从没收到过任何东西。
    //   不写码就等于"重启之后连本机也不记得这条为什么红了"。
    let code = |msg: &str| -> Option<String> {
        conn.query_row(
            "SELECT fail_code FROM messages WHERE msg_id = ?1",
            rusqlite::params![msg],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        code("orphan").as_deref(),
        Some(crate::error_codes::SEND_ORPHAN_AT_START),
        "孤儿恢复要把原因一起写进去，界面才说得出为什么"
    );
    assert_eq!(
        code("failed"),
        None,
        "这一次没碰的那条（本来就是 failed）不许凭空长出一个它没有的原因"
    );
}

#[test]
fn boot_presence_ignores_settings_and_detects_each_business_table() {
    fn has_data(conn: &Connection) -> bool {
        let (messages, friends, conversations, groups) = boot_data_presence(conn).unwrap();
        messages || friends || conversations || groups
    }
    let conn = db();
    assert_eq!(
        boot_data_presence(&conn).unwrap(),
        (false, false, false, false)
    );
    conn.execute(
        "INSERT INTO settings(key, value) VALUES('device_id','d')",
        [],
    )
    .unwrap();
    assert!(!has_data(&conn), "只有 settings 默认键时仍可能是首次安装");
    insert_msg(&conn, "m", "sent");
    assert_eq!(
        boot_data_presence(&conn).unwrap(),
        (true, false, false, false)
    );
    conn.execute(
        "INSERT INTO friends(device_id,nickname,added_at) VALUES('f','好友',1)",
        [],
    )
    .unwrap();
    assert_eq!(
        boot_data_presence(&conn).unwrap(),
        (true, true, false, false)
    );
    conn.execute(
        "INSERT INTO conversations(id,kind,name) VALUES('c','single','会话')",
        [],
    )
    .unwrap();
    assert_eq!(
        boot_data_presence(&conn).unwrap(),
        (true, true, true, false)
    );
    conn.execute(
        "INSERT INTO groups(id,name,creator,created_at) VALUES('g','群','me',1)",
        [],
    )
    .unwrap();
    assert_eq!(boot_data_presence(&conn).unwrap(), (true, true, true, true));
}

#[test]
fn boot_presence_fails_closed_when_any_table_probe_is_denied() {
    for blocked in ["messages", "friends", "conversations", "groups"] {
        let conn = db();
        conn.execute(&format!("DROP TABLE {blocked}"), []).unwrap();
        assert!(
            boot_data_presence(&conn).is_err(),
            "{blocked} 探测失败不许折叠成 false"
        );
    }
}

#[test]
fn boot_presence_sql_cannot_regress_to_counts_or_constant_true_probes() {
    let src = include_str!("../db.rs");
    let body = src
        .split("pub fn boot_data_presence")
        .nth(1)
        .unwrap()
        .split("\n}\n")
        .next()
        .unwrap();
    assert!(!body.contains("COUNT(*)"), "启动存在性探测退回全表 COUNT");
    for table in ["messages", "friends", "conversations", "groups"] {
        assert!(
            body.contains(&format!("EXISTS(SELECT 1 FROM {table} LIMIT 1)")),
            "{table} 必须是真存在性探针"
        );
    }
    let mut without_exists = body.to_string();
    for table in ["messages", "friends", "conversations", "groups"] {
        without_exists =
            without_exists.replace(&format!("EXISTS(SELECT 1 FROM {table} LIMIT 1)"), "");
    }
    assert!(
        !without_exists.contains("SELECT 1"),
        "恒真 SELECT 1 会让空库假装有数据"
    );
}

#[test]
fn backup_detection_picks_the_newest_migration_backup_and_ignores_the_main_db() {
    let dir = std::env::temp_dir().join(format!(
        "gosslan-backup-scan-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let main = dir.join("gosslan.db");
    let old = dir.join("gosslan.pre-v9-to-v10-1-100.db");
    let new = dir.join("gosslan.pre-v10-to-v11-2-200.db");
    let unrelated = dir.join("other.pre-v1-to-v2-3-300.db");
    for p in [&main, &old, &new, &unrelated] {
        std::fs::write(p, b"x").unwrap();
    }
    let stamp = |p: &Path, secs: u64| {
        let f = std::fs::File::options().write(true).open(p).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
            .unwrap();
    };
    stamp(&main, 500);
    stamp(&old, 1_000);
    stamp(&new, 2_000);
    stamp(&unrelated, 3_000);
    assert_eq!(
        find_recovery_backup(&main).as_deref(),
        Some(new.as_path()),
        "必须取本库最新的迁移备份，且不得把其它库的备份当成本库的"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 新库必须真的进 WAL，且**不该**报耐久性降级。
///
/// 这条同时钉住「读回校验真的在跑」：两个 PRAGMA 以前是 `.ok()` 吞错，改成读回比对之后，
/// 正常路径必须一声不响（否则每次启动都刷一条假告警），异常路径才 push 告警。
#[test]
fn fresh_database_lands_in_wal_without_a_degraded_notice() {
    let dir = std::env::temp_dir().join(format!("gosslan-wal-{}-{}", std::process::id(), now_ms()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("t.db");
    let (conn, notices) = init_with_notices(&path).unwrap();
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        mode.to_ascii_lowercase(),
        "wal",
        "新库没进 WAL ⇒ DELETE 日志 + synchronous=NORMAL 是可能损坏的组合"
    );
    assert!(
        notices
            .iter()
            .all(|n| !n.contains("DB_DURABILITY_DEGRADED")),
        "正常路径不该报降级：{notices:?}"
    );
    drop(conn);
    let _ = std::fs::remove_dir_all(&dir);
}

// ───────────────────────── 状态机 / 事务边界（审计 P1 #4 #5 #6）─────────────────────────

/// #5：迟到写不许撤销用户的取消，也不许把已判失败的行推回 `sent`。
#[test]
fn late_status_writes_cannot_undo_hard_terminal_states() {
    let conn = db();
    for (i, terminal) in ["cancelled", "partial_cancelled", "failed"]
        .iter()
        .enumerate()
    {
        let id = format!("m-{i}");
        insert_msg(&conn, &id, terminal);
        let rows = set_message_status(&conn, &id, "sent").unwrap();
        assert_eq!(rows, 0, "{terminal} 必须挡住迟到写");
        assert_eq!(status(&conn, &id), *terminal, "{terminal} 不得被改写");
    }
    // 合法路径：sending 仍可推进（重发链先 requeue 到 sending）。
    insert_msg(&conn, "m2", "sending");
    assert_eq!(set_message_status(&conn, "m2", "sent").unwrap(), 1);
}

/// #5 的配套（群补发）：取消过的群消息被合法复活时，队列行与 messages 必须一起回到
/// 可推进状态 —— 否则 `set_message_status("sent")` 会被新的守卫挡成 0 行。
#[test]
fn quarantine_only_fails_last_corrupt_recipient_and_preserves_new_payload() {
    let conn = db();
    insert_msg(&conn, "broken", "sent");
    for peer in ["a", "b"] {
        insert_group_outbox(&conn, "broken", "G", peer, "bad").unwrap();
        let id = list_group_outbox(&conn, peer).unwrap()[0].0;
        quarantine_group_outbox(&conn, id, "stale").unwrap();
        assert_eq!(list_group_outbox(&conn, peer).unwrap().len(), 1);
    }
    for peer in ["a", "b"] {
        let id = list_group_outbox(&conn, peer).unwrap()[0].0;
        quarantine_group_outbox(&conn, id, "bad").unwrap();
        assert_eq!(
            status(&conn, "broken"),
            if peer == "a" { "sent" } else { "failed" }
        );
    }
}

#[test]
fn group_resend_flips_cancelled_message_back_to_sending_in_the_same_tx() {
    let conn = db();
    insert_msg(&conn, "g1", "cancelled");
    conn.execute(
        "INSERT INTO group_outbox(msg_id, group_id, peer_id, payload, created_at, status)
         VALUES('g1', 'G', 'peer-b', '{}', 1, 'cancelled')",
        [],
    )
    .unwrap();
    let flipped = resend_cancelled_group_rows(&conn, "g1", 2).unwrap();
    assert_eq!(flipped, 1);
    assert_eq!(status(&conn, "g1"), "sending", "复活后必须可被 sent 推进");
    let row_status: String = conn
        .query_row(
            "SELECT status FROM group_outbox WHERE msg_id = 'g1'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(row_status, "pending");
    assert_eq!(set_message_status(&conn, "g1", "sent").unwrap(), 1);
}

/// #6：置 failed 与删队列行同一事务 —— 删行失败必须整体回滚，不能留下
/// 「界面已判失败、队列行还在（还会被补发）」。
#[test]
fn expired_finalize_is_atomic_when_outbox_delete_fails() {
    let conn = db();
    insert_msg(&conn, "m1", "sending");
    conn.execute(
        "INSERT INTO outbox(msg_id, peer_id, payload, created_at) VALUES('m1', 'peer', '{}', 1)",
        [],
    )
    .unwrap();
    conn.execute_batch(
        "CREATE TRIGGER block_outbox_delete BEFORE DELETE ON outbox
         BEGIN SELECT RAISE(ABORT, 'x'); END;",
    )
    .unwrap();
    assert!(
        finalize_expired_message(&conn, "m1", false, crate::error_codes::SEND_RETRY_EXPIRED)
            .is_err(),
        "删行失败必须报错"
    );
    assert_eq!(status(&conn, "m1"), "sending", "状态必须随事务回滚");
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1,
        "队列行必须还在（下一 tick 重试）"
    );

    conn.execute_batch("DROP TRIGGER block_outbox_delete;")
        .unwrap();
    finalize_expired_message(&conn, "m1", false, crate::error_codes::SEND_RETRY_EXPIRED).unwrap();
    assert_eq!(status(&conn, "m1"), "failed");
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

/// #4：`rename_group` 两笔写同一事务 —— 第二笔失败时群表也不许改。
#[test]
fn rename_group_rolls_back_when_conversation_update_fails() {
    let conn = db();
    conn.execute(
        "INSERT INTO groups(id, name, creator, created_at) VALUES('g1', '旧名', 'me', 1)",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO conversations(id, kind, name, unread, updated_at) VALUES('group:g1', 'group', '旧名', 0, 1)",
        [],
    )
    .unwrap();
    conn.execute_batch(
        "CREATE TRIGGER block_conv_rename BEFORE UPDATE ON conversations
         BEGIN SELECT RAISE(ABORT, 'x'); END;",
    )
    .unwrap();
    assert!(rename_group(&conn, "g1", "新名").is_err());
    let name: String = conn
        .query_row("SELECT name FROM groups WHERE id = 'g1'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(name, "旧名", "会话行写失败时群表必须回滚");
}

/// #4：`upsert_group` 成员表半写必须整体回滚。
#[test]
fn upsert_group_rolls_back_when_member_insert_fails() {
    let conn = db();
    conn.execute_batch(
        "CREATE TRIGGER block_member BEFORE INSERT ON group_members
         BEGIN SELECT RAISE(ABORT, 'x'); END;",
    )
    .unwrap();
    let members = vec!["me".to_string(), "peer".to_string()];
    assert!(upsert_group(&conn, "g1", "群", "me", &members).is_err());
    let n: i64 = conn
        .query_row("SELECT COUNT(*) FROM groups WHERE id = 'g1'", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(n, 0, "成员写失败时群行也不许留下");
}

#[test]
fn offline_reseal_survives_two_rotations_and_preserves_gossip_identity() {
    use crate::protocol::{GossipKind, Message};
    use base64::{engine::general_purpose::STANDARD, Engine};
    let conn = db();
    let identity = crate::crypto::Identity::generate();
    let engine = crate::gossip_engine::GossipEngine::new(100, 10, 2, 3);
    let members = vec!["owner".into(), "me".into(), "other".into()];
    let install = |key: u8| {
        apply_group_key_snapshot(
            &conn,
            "g1",
            "owner",
            None,
            "me",
            "me-key",
            "group",
            &members,
            &[],
            9,
            true,
            Some(&STANDARD.encode([key; 32])),
            Some(&crate::protocol::GroupKeyGrant {
                invitation: 0,
                key_epoch: key.into(),
                creator: "owner".into(),
                sig: String::new(),
            }),
        )
        .unwrap()
    };
    install(1);
    let plain = b"offline message";
    let ciphertext = STANDARD.encode(crate::crypto::seal_symmetric(&[1; 32], plain).unwrap());
    let mut env = engine.build_envelope(
        &identity,
        "me",
        GossipKind::Group,
        Some("g1".into()),
        None,
        &ciphertext,
        10,
        3,
    );
    env.group_members.clone_from(&members);
    env.sender_sig = identity.sign_b64(&env.signing_bytes());
    let id = env.message_id.clone();
    let row = serde_json::to_string(&Message::Gossip { envelope: env }).unwrap();
    for peer in ["owner", "other"] {
        insert_group_outbox(&conn, &id, "g1", peer, &row).unwrap();
    }
    install(2);
    install(3);
    let row = &list_group_outbox(&conn, "owner").unwrap()[0].1;
    assert!(!row.contains("offline message"));
    assert_eq!(*row, list_group_outbox(&conn, "other").unwrap()[0].1);
    let Message::Gossip { mut envelope } = serde_json::from_str(row).unwrap() else {
        panic!()
    };
    assert!(engine.verify_envelope(&envelope));
    assert_eq!(envelope.message_id, id);
    assert_eq!(envelope.payload, ciphertext);
    assert!(envelope.open_group_reseal(&[3; 32]).is_none());
    assert!(!envelope.sign_group_reseal(&crate::crypto::Identity::generate()));
    assert!(envelope.sign_group_reseal(&identity));
    assert_eq!(envelope.open_group_reseal(&[3; 32]).unwrap(), plain);
    assert!(envelope.open_group_reseal(&[2; 32]).is_none());
    envelope.group_id = Some("other".into());
    assert!(envelope.open_group_reseal(&[3; 32]).is_none());
    assert_eq!(
        group_outbox_row_status(&conn, &id, "owner")
            .unwrap()
            .as_deref(),
        Some("pending")
    );
}

#[test]
fn signed_group_key_rejects_skipped_epochs_conflicts_and_non_owner_bootstrap() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let conn = db();
    let members = vec!["owner".into(), "me".into(), "peer".into()];
    let send = |sender: &str, key: u8, key_epoch| {
        let proof = crate::protocol::GroupKeyGrant {
            invitation: 1,
            key_epoch,
            creator: "owner".into(),
            sig: String::new(),
        };
        apply_group_key_snapshot(
            &conn,
            "g",
            sender,
            None,
            "me",
            "me-key",
            "group",
            &members,
            &[],
            1,
            true,
            Some(&STANDARD.encode([key; 32])),
            Some(&proof),
        )
        .unwrap()
        .applied
    };
    assert!(!send("peer", 1, 1));
    assert!(send("owner", 1, 1));
    assert!(send("owner", 3, 3));
    assert!(!send("owner", 2, 2));
    assert!(!send("owner", 4, 3));
    assert!(send("owner", 3, 3));
    assert_eq!(
        get_setting(&conn, "gk:g").unwrap(),
        STANDARD.encode([3; 32])
    );
}

#[test]
fn stale_owner_group_key_grant_cannot_roll_back_a_signed_v2_key() {
    use crate::e2ee_v2::{
        sign_group_state, sign_member_v2, GroupKeyWrapV2, GroupStateV2, MEMBER_V2_VERSION,
    };
    use base64::{engine::general_purpose::STANDARD, Engine};
    let conn = db();
    let owner = crate::crypto::Identity::generate();
    let me = crate::crypto::Identity::generate();
    let peer = crate::crypto::Identity::generate();
    let members: Vec<String> = ["owner", "me", "peer"]
        .into_iter()
        .map(str::to_string)
        .collect();
    create_group(&conn, "g", "group", "owner", &members).unwrap();

    let k3 = [3u8; 32];
    let wrap = |member: &str, public: &str| {
        let aad =
            serde_json::to_vec(&("gosslan/v2/group-key-wrap", "g", 3u64, "owner", member)).unwrap();
        GroupKeyWrapV2 {
            member_id: member.to_string(),
            sealed_key: crate::crypto::wrap_group_v2(public, &aad, &k3).unwrap(),
        }
    };
    let state = GroupStateV2 {
        group_id: "g".into(),
        state_version: 1,
        key_epoch: 3,
        name: "group".into(),
        creator: "owner".into(),
        admins: vec![],
        members: members.clone(),
        v2_members: vec![
            sign_member_v2(&owner, "owner", MEMBER_V2_VERSION, 0),
            sign_member_v2(&me, "me", MEMBER_V2_VERSION, 0),
            sign_member_v2(&peer, "peer", MEMBER_V2_VERSION, 0),
        ],
        key_wraps: vec![
            wrap("owner", &owner.x25519_public_b64()),
            wrap("me", &me.x25519_public_b64()),
            wrap("peer", &peer.x25519_public_b64()),
        ],
        clock: 10,
        invite_batches: Default::default(),
        removals: Default::default(),
    };
    let envelope = sign_group_state(&owner, "owner", state);
    let installed = std::cell::Cell::new(None);
    assert_eq!(
        apply_direct_group_state_v2(&conn, &envelope, &[], None, "me", &me, |key| {
            installed.set(Some(key))
        }),
        Ok(true)
    );
    assert_eq!(installed.get(), Some(k3), "签名 v2 状态必须安装 K3");
    for member in ["owner", "peer"] {
        let proof = envelope
            .state
            .v2_members
            .iter()
            .find(|a| a.device_id == member)
            .unwrap_or_else(|| panic!("missing fixture proof for {member}"));
        set_peer_v2_attestation(&conn, member, proof).unwrap();
    }
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true),
        "补齐对端自证后夹具必须是完整 v2 群，才能验证 e75 旧主 grant 防护在 v2 激活时仍生效"
    );
    let key = || get_setting(&conn, "gk:g").unwrap();
    let epoch = || group_key_epoch(&conn, "g").unwrap();
    assert_eq!(key(), STANDARD.encode(k3));
    assert_eq!(epoch(), 3);

    let send = |value: u8, key_epoch: u64, invitation: u64| {
        let proof = crate::protocol::GroupKeyGrant {
            invitation,
            key_epoch,
            creator: "owner".into(),
            sig: String::new(),
        };
        apply_group_key_snapshot(
            &conn,
            "g",
            "owner",
            Some(&owner.ed25519_public_b64()),
            "me",
            &me.ed25519_public_b64(),
            "group",
            &members,
            &[],
            10,
            true,
            Some(&STANDARD.encode([value; 32])),
            Some(&proof),
        )
        .unwrap()
        .applied
    };

    // 迟到的群主旧钥（K2/epoch2）不得回退已由 v2 K3/epoch3 安装的密钥。
    assert!(!send(2, 2, 1));
    assert_eq!(key(), STANDARD.encode(k3));
    assert_eq!(epoch(), 3);
    // 同 epoch 换钥同样是冲突，不能进入 install 并把 gk-epoch 推高到 4。
    assert!(!send(2, 3, 1));
    assert_eq!(key(), STANDARD.encode(k3));
    assert_eq!(epoch(), 3);
    // 同钥同 epoch 重发是幂等确认，仍须接受。
    assert!(send(3, 3, 1));
    assert_eq!(key(), STANDARD.encode(k3));
    assert_eq!(epoch(), 3);
    // 真正更新的群主密钥（K4/epoch4）仍可继续推进。
    assert!(send(4, 4, 2));
    assert_eq!(key(), STANDARD.encode([4u8; 32]));
    assert_eq!(epoch(), 4);
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(false),
        "legacy owner grant 把 gk-epoch 推到 4 后已与签名状态 epoch 3 不一致 ⇒ 保护能力不完整"
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true),
        "epoch 漂移只影响实际保护能力；管理权威仍在已接受的签名状态，不得回退 legacy"
    );
    // 推进后旧 epoch grant 仍被拒绝，密钥与 epoch 保持不变。
    assert!(!send(3, 3, 3));
    assert_eq!(key(), STANDARD.encode([4u8; 32]));
    assert_eq!(epoch(), 4);
}

#[test]
fn departure_blocks_stale_key_and_roster_but_accepts_owner_reinvite() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let conn = db();
    let members = vec!["owner".into(), "me".into(), "peer".into()];
    let send = |from: &str, value: u8, invitation: Option<u64>| {
        apply_group_key_snapshot(
            &conn,
            "g1",
            from,
            None,
            "me",
            "me-key",
            "group",
            &members,
            &[],
            9,
            true,
            Some(&STANDARD.encode([value; 32])),
            invitation
                .map(|invitation| crate::protocol::GroupKeyGrant {
                    invitation,
                    key_epoch: value.into(),
                    creator: "owner".into(),
                    sig: String::new(),
                })
                .as_ref(),
        )
        .unwrap()
        .applied
    };
    assert!(send("owner", 1, Some(3)));
    delete_group(&conn, "g1").unwrap();
    assert!(get_setting(&conn, "gk:g1").is_none());
    assert!(!send("owner", 1, Some(3)));
    assert!(!send("owner", 2, Some(3)));
    assert!(!send("owner", 2, None));
    assert!(!send("peer", 2, Some(4)));
    assert!(
        !apply_group_gossip_snapshot(
            &conn, "g1", "owner", "owner", "old", &members, true, "me", "me-key"
        )
        .unwrap()
        .applied
    );
    assert!(get_group(&conn, "g1").is_none());
    assert!(send("owner", 2, Some(4)));
    assert!(!send("owner", 1, Some(5)));
    assert_eq!(
        get_setting(&conn, "gk:g1").unwrap(),
        STANDARD.encode([2; 32])
    );
    delete_group(&conn, "g1").unwrap();
    let token = legacy_invitation_token(&conn, "g1", "owner", "group", &STANDARD.encode([3; 32]))
        .unwrap()
        .unwrap();
    set_setting(&conn, "gk-allow:g1", &token).unwrap();
    assert!(!send("peer", 3, None));
    assert!(!send("owner", 4, None));
    assert!(send("owner", 3, None));
    assert!(get_setting(&conn, "gk-allow:g1").is_none());
    assert!(departed_owner(&conn, "g1").unwrap().is_none());
}

#[test]
fn removed_file_sender_cannot_resume_after_rejoining() {
    let conn = db();
    create_group(
        &conn,
        "g",
        "group",
        "owner",
        &["owner".into(), "peer".into()],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO group_files(transfer_id,group_id,sender_id,name,size,sha256,status,created_at)
                  VALUES('in','g','peer','x',8,'x','sending',1)",
        [],
    )
    .unwrap();
    insert_group_file_recipient(&conn, "in", "owner").unwrap();
    set_setting(&conn, "gfk:in", "wrapped").unwrap();
    remove_group_member(&conn, "g", "peer").unwrap();
    add_group_member(&conn, "g", "peer").unwrap();
    assert!(is_group_file_cancelled(&conn, "in"));
    assert!(is_group_file_recipient_cancelled(&conn, "in", "owner"));
    assert_eq!(get_setting(&conn, "gfk:in"), None);
}

#[test]
fn removed_file_recipient_stays_cancelled_after_rejoining() {
    let conn = db();
    let members = vec!["owner".into(), "peer".into()];
    create_group(&conn, "g", "group", "owner", &members).unwrap();
    for id in ["pending", "sending", "completed"] {
        conn.execute("INSERT INTO group_files(transfer_id,group_id,sender_id,name,size,sha256,status,created_at)
                      VALUES(?1,'g','owner','x',8,'x','sending',1)", [id]).unwrap();
        insert_group_file_recipient(&conn, id, "peer").unwrap();
        update_group_file_recipient(&conn, id, "peer", id, 0.0).unwrap();
    }
    replace_group_members(&conn, "g", &["owner".into()]).unwrap();
    add_group_member(&conn, "g", "peer").unwrap();
    for id in ["pending", "sending"] {
        assert!(is_group_file_recipient_cancelled(&conn, id, "peer"));
        assert_eq!(get_group_file(&conn, id).unwrap().status, "completed");
    }
    assert!(!is_group_file_recipient_cancelled(
        &conn,
        "completed",
        "peer"
    ));
    assert!(list_pending_group_files_for_recipient(&conn, "peer")
        .unwrap()
        .is_empty());
}

#[test]
fn group_key_snapshot_rewraps_files_atomically_and_isolates_corrupt_rows() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let conn = db();
    let members = vec!["owner".to_string(), "me".to_string()];
    let install = |key: u8| {
        apply_group_key_snapshot(
            &conn,
            "g1",
            "owner",
            None,
            "me",
            "me-key",
            "group",
            &members,
            &[],
            9,
            true,
            Some(&STANDARD.encode([key; 32])),
            None,
        )
    };
    install(1).unwrap();
    let sealed = STANDARD.encode(crate::crypto::seal_symmetric(&[1; 32], &[7; 32]).unwrap());
    for (id, gid) in [("ok", "g1"), ("broken", "g1"), ("other", "g2")] {
        conn.execute(
            "INSERT INTO group_files(transfer_id,group_id,sender_id,name,size,sha256,status,created_at,scope)
             VALUES(?1,?2,'me','x',8,'x','pending',1,'chat')", params![id, gid],
        ).unwrap();
        set_setting(
            &conn,
            &format!("gfk:{id}"),
            if id == "broken" { "!" } else { &sealed },
        )
        .unwrap();
    }
    conn.execute_batch(
        "CREATE TRIGGER fail_gk BEFORE INSERT ON settings WHEN NEW.key='gk:g1'
                        BEGIN SELECT RAISE(ABORT,'key write failed'); END;",
    )
    .unwrap();
    assert!(install(2).is_err());
    assert_eq!(get_setting(&conn, "gfk:ok").unwrap(), sealed);
    conn.execute_batch("DROP TRIGGER fail_gk").unwrap();
    conn.execute_batch("UPDATE settings SET value=x'ff' WHERE key='gfk:broken'")
        .unwrap();
    install(2).unwrap();
    set_setting(&conn, "gfk:broken", "!").unwrap();
    let read = || get_setting(&conn, "gfk:ok").unwrap();
    let wrapped = read();
    assert_ne!(wrapped, sealed);
    install(2).unwrap();
    assert_eq!(read(), wrapped);
    install(3).unwrap();
    assert_eq!(
        group_delivery_current(&conn, "g1", "me", "owner", &[3; 32]).unwrap(),
        Some(true)
    );
    assert_eq!(
        group_delivery_current(&conn, "g1", "me", "owner", &[1; 32]).unwrap(),
        Some(false)
    );
    let data = STANDARD.decode(read()).unwrap();
    assert_eq!(
        crate::crypto::open_symmetric(&[3; 32], &data).unwrap(),
        [7; 32]
    );
    assert!(crate::crypto::open_symmetric(&[1; 32], &data).is_none());
    assert_eq!(get_setting(&conn, "gfk:other").unwrap(), sealed);
    assert_eq!(get_setting(&conn, "gfk:broken").unwrap(), "!");
    remove_group_member(&conn, "g1", "me").unwrap();
    assert_eq!(
        group_delivery_current(&conn, "g1", "me", "owner", &[3; 32]).unwrap(),
        None
    );
    assert_eq!(
        group_delivery_current(&conn, "g1", "owner", "me", &[3; 32]).unwrap(),
        None
    );
    assert_eq!(get_setting(&conn, "gfk:ok"), None);
    assert_eq!(get_setting(&conn, "gfk:broken"), None);
}

#[test]
fn group_key_snapshot_rolls_back_every_write_and_the_clock() {
    let conn = db();
    conn.execute_batch(
        "CREATE TRIGGER block_admins BEFORE INSERT ON group_admins
         BEGIN SELECT RAISE(ABORT, 'simulated admin write failure'); END;",
    )
    .unwrap();
    let members = vec!["owner".to_string(), "me".to_string(), "admin".to_string()];
    let admins = vec!["admin".to_string()];
    assert!(apply_group_key_snapshot(
        &conn,
        "g1",
        "owner",
        None,
        "me",
        "me-key",
        "群名",
        &members,
        &admins,
        9,
        true,
        Some("new-key"),
        None,
    )
    .is_err());
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM groups"), 0);
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM group_members"), 0);
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM group_admins"), 0);
    assert_eq!(get_clock(&conn, "group:g1"), 0);
    assert_eq!(get_setting(&conn, "gk:g1"), None);

    conn.execute_batch("DROP TRIGGER block_admins;").unwrap();
    let outcome = apply_group_key_snapshot(
        &conn,
        "g1",
        "owner",
        None,
        "me",
        "me-key",
        "群名",
        &members,
        &admins,
        9,
        true,
        Some("new-key"),
        None,
    )
    .unwrap();
    assert!(outcome.applied && outcome.first_membership);
    assert_eq!(get_clock(&conn, "group:g1"), 9);
    assert_eq!(get_group(&conn, "g1").unwrap().admins, admins);
    assert_eq!(get_setting(&conn, "gk:g1").as_deref(), Some("new-key"));
}

#[test]
fn group_key_snapshot_rolls_back_persisted_key_when_clock_write_fails() {
    let conn = db();
    conn.execute_batch(
        "CREATE TRIGGER block_clock BEFORE INSERT ON conversation_clocks
         BEGIN SELECT RAISE(ABORT, 'simulated clock write failure'); END;",
    )
    .unwrap();
    let members = vec!["owner".to_string(), "me".to_string()];
    assert!(apply_group_key_snapshot(
        &conn,
        "g1",
        "owner",
        None,
        "me",
        "me-key",
        "群名",
        &members,
        &[],
        9,
        true,
        Some("new-key"),
        None,
    )
    .is_err());
    assert_eq!(get_setting(&conn, "gk:g1"), None);
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM groups"), 0);
    assert_eq!(get_clock(&conn, "group:g1"), 0);
}

#[test]
fn group_key_snapshot_rechecks_authority_inside_the_transaction() {
    let conn = db();
    create_group(&conn, "g1", "旧名", "owner", &["owner".into(), "me".into()]).unwrap();
    let before = get_group(&conn, "g1").unwrap();
    let outcome = apply_group_key_snapshot(
        &conn,
        "g1",
        "stranger",
        None,
        "me",
        "me-key",
        "伪造名",
        &["stranger".into(), "me".into()],
        &[],
        99,
        true,
        Some("forged-key"),
        None,
    )
    .unwrap();
    assert!(!outcome.applied);
    assert_eq!(get_setting(&conn, "gk:g1"), None);
    let after = get_group(&conn, "g1").unwrap();
    assert_eq!(after.name, before.name);
    assert_eq!(after.creator, before.creator);
    assert_eq!(after.members, before.members);
    assert_eq!(after.admins, before.admins);
    assert_eq!(get_clock(&conn, "group:g1"), 0);
}

#[test]
fn admin_group_key_snapshot_cannot_remove_the_owner() {
    let conn = db();
    create_group(
        &conn,
        "g1",
        "旧名",
        "owner",
        &["owner".into(), "me".into(), "admin".into()],
    )
    .unwrap();
    add_group_admin(&conn, "g1", "admin").unwrap();
    let before = get_group(&conn, "g1").unwrap();
    let outcome = apply_group_key_snapshot(
        &conn,
        "g1",
        "admin",
        None,
        "me",
        "me-key",
        "伪造名",
        &["admin".into(), "me".into()],
        &[],
        99,
        true,
        Some("forged-key"),
        None,
    )
    .unwrap();
    assert!(!outcome.applied);
    assert_eq!(get_setting(&conn, "gk:g1"), None);
    let after = get_group(&conn, "g1").unwrap();
    assert_eq!(after.name, before.name);
    assert_eq!(after.creator, before.creator);
    assert_eq!(after.members, before.members);
    assert_eq!(after.admins, before.admins);
    assert_eq!(get_clock(&conn, "group:g1"), 0);

    let gossip = apply_group_gossip_snapshot(
        &conn,
        "g1",
        "admin",
        "owner",
        "伪造名",
        &["admin".into(), "me".into()],
        true,
        "me",
        "me-key",
    )
    .unwrap();
    assert!(!gossip.applied, "Gossip 权威成员表同样不许管理员移除群主");
    assert_eq!(get_group(&conn, "g1").unwrap().members, before.members);

    let raced = apply_group_gossip_snapshot(
        &conn,
        "g1",
        "admin",
        "owner",
        "伪造名",
        &["admin".into(), "me".into()],
        false,
        "me",
        "me-key",
    )
    .unwrap();
    assert!(
        !raced.applied,
        "事务内升为管理员后，旧 authoritative_members=false 不得绕过群主保留"
    );
    assert_eq!(get_group(&conn, "g1").unwrap().members, before.members);
}

#[test]
fn admin_group_snapshots_cannot_rename_the_group() {
    let conn = db();
    create_group(
        &conn,
        "g1",
        "旧名",
        "owner",
        &["owner".into(), "me".into(), "admin".into()],
    )
    .unwrap();
    add_group_admin(&conn, "g1", "admin").unwrap();
    let members = vec!["owner".to_string(), "me".to_string(), "admin".to_string()];
    let key = apply_group_key_snapshot(
        &conn,
        "g1",
        "admin",
        None,
        "me",
        "me-key",
        "伪造名",
        &members,
        &[],
        99,
        true,
        Some("rotated-key"),
        None,
    )
    .unwrap();
    assert!(key.applied, "管理员仍可轮换群密钥同步成员快照");
    assert_eq!(get_group(&conn, "g1").unwrap().name, "旧名");
    assert_eq!(get_setting(&conn, "gk:g1").as_deref(), Some("rotated-key"));

    let gossip = apply_group_gossip_snapshot(
        &conn,
        "g1",
        "admin",
        "owner",
        "伪造名",
        &members,
        true,
        "me",
        "me-key",
    )
    .unwrap();
    assert!(gossip.applied, "管理员仍可同步群成员快照");
    assert_eq!(get_group(&conn, "g1").unwrap().name, "旧名");
}

/// 整群仍完整处于 v2 时，旧版 `GroupKey` 快照不再拥有写权限：无 grant 的群主快照必须
/// 整笔拒绝（名册/群名/时钟都不动），带 grant 的群主快照保留既有 v2 守卫（群钥/成员
/// 照常同步，但群名不得覆盖签名值）；旧版群消息信封快照同样整笔拒绝（成员表/群名/
/// creator 都不得注入）。没有 v2 状态或混合/降级群回退 legacy，旧通道照常生效。
///
/// 触发路径不止 `rename_group_in_tx`：`upsert_group_in_tx` 对 owner 也会写 name 与
/// 成员表，所以行为断言必须同时看 `groups.name`、`conversations.name`、成员表与时钟。
#[test]
fn legacy_group_key_snapshot_cannot_overwrite_a_signed_group_name() {
    use crate::e2ee_v2::{
        sign_group_state, sign_member_v2, GroupKeyWrapV2, GroupStateV2, MEMBER_V2_VERSION,
    };
    use base64::{engine::general_purpose::STANDARD, Engine};
    let conn = db();
    let owner = crate::crypto::Identity::generate();
    let me = crate::crypto::Identity::generate();
    let members: Vec<String> = ["owner", "me"].into_iter().map(str::to_string).collect();
    let name = |group_id: &str| get_group(&conn, group_id).unwrap().name;
    let title = |group_id: &str| -> String {
        conn.query_row(
            "SELECT name FROM conversations WHERE id = ?1",
            [format!("group:{group_id}")],
            |r| r.get(0),
        )
        .unwrap()
    };

    // ① 先建 legacy 群并接受一份群主签名的 v2 状态（群名 = "签名群名"，K3/epoch3）。
    create_group(&conn, "g", "旧名", "owner", &members).unwrap();
    conn.execute(
        "INSERT INTO conversations(id, kind, name, unread, updated_at) VALUES('group:g', 'group', '旧名', 0, 1)",
        [],
    )
    .unwrap();
    let k3 = [3u8; 32];
    let wrap = |member: &str, public: &str| {
        let aad =
            serde_json::to_vec(&("gosslan/v2/group-key-wrap", "g", 3u64, "owner", member)).unwrap();
        GroupKeyWrapV2 {
            member_id: member.to_string(),
            sealed_key: crate::crypto::wrap_group_v2(public, &aad, &k3).unwrap(),
        }
    };
    let state = GroupStateV2 {
        group_id: "g".into(),
        state_version: 1,
        key_epoch: 3,
        name: "签名群名".into(),
        creator: "owner".into(),
        admins: vec![],
        members: members.clone(),
        v2_members: vec![
            sign_member_v2(&owner, "owner", MEMBER_V2_VERSION, 0),
            sign_member_v2(&me, "me", MEMBER_V2_VERSION, 0),
        ],
        key_wraps: vec![
            wrap("owner", &owner.x25519_public_b64()),
            wrap("me", &me.x25519_public_b64()),
        ],
        clock: 10,
        invite_batches: Default::default(),
        removals: Default::default(),
    };
    let envelope = sign_group_state(&owner, "owner", state);
    assert_eq!(
        apply_direct_group_state_v2(&conn, &envelope, &[], None, "me", &me, |_| {}),
        Ok(true)
    );
    let owner_proof = envelope
        .state
        .v2_members
        .iter()
        .find(|a| a.device_id == "owner")
        .expect("owner proof")
        .clone();
    set_peer_v2_attestation(&conn, "owner", &owner_proof).unwrap();
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true),
        "夹具必须是完整的 v2 群，否则这里验证不到 v2 群名保护"
    );
    assert_eq!(name("g"), "签名群名");
    assert_eq!(title("g"), "签名群名");
    let valid_state = get_setting(&conn, "gsv2:g").unwrap();
    let clock_before = get_clock(&conn, "group:g");
    let roster_before = get_group(&conn, "g").unwrap().members;
    let admins_before = get_group(&conn, "g").unwrap().admins;
    let creator_before = get_group(&conn, "g").unwrap().creator;
    let with_newcomer: Vec<String> = ["owner", "me", "newcomer"]
        .into_iter()
        .map(str::to_string)
        .collect();

    let legacy_snapshot = |display_name: &str, grant: Option<&crate::protocol::GroupKeyGrant>| {
        apply_group_key_snapshot(
            &conn,
            "g",
            "owner",
            Some(&owner.ed25519_public_b64()),
            "me",
            &me.ed25519_public_b64(),
            display_name,
            &members,
            &[],
            11,
            true,
            Some(&STANDARD.encode(k3)),
            grant,
        )
    };

    // ② 签名状态损坏/读失败：整笔 legacy 快照按 fail closed 拒绝，不写群名也不动其他状态。
    set_setting(&conn, "gsv2:g", "{").unwrap();
    assert!(
        legacy_snapshot("损坏后回退名", None).is_err(),
        "gsv2 读失败必须报错（fail closed），不得当成「没有签名状态」继续改名"
    );
    assert_eq!(name("g"), "签名群名");
    assert_eq!(title("g"), "签名群名");
    assert_eq!(get_setting(&conn, "gk:g").unwrap(), STANDARD.encode(k3));
    assert_eq!(
        get_clock(&conn, "group:g"),
        clock_before,
        "失败的 legacy 快照不得推进群时钟"
    );
    set_setting(&conn, "gsv2:g", &valid_state).unwrap();

    // ②b v2 激活 + 无 grant 的群主快照：整笔拒绝。旧端/延迟重发的 owner 快照不得再借
    //     GroupKey 改成员表、群名或推进时钟（修复前只挡群名，legacy roster/clock 仍可写）。
    let active_grantless = legacy_snapshot("旧版回退名", None).unwrap();
    assert!(
        !active_grantless.applied,
        "整群仍完整处于 v2 时，无 grant 的 legacy GroupKey 快照必须整笔拒绝"
    );
    assert!(
        !active_grantless.first_membership,
        "已知群被拒的快照不得被误报成首次入群"
    );
    let active_grantless_with_newcomer = apply_group_key_snapshot(
        &conn,
        "g",
        "owner",
        Some(&owner.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "旧版回退名",
        &with_newcomer,
        &admins_before,
        11,
        true,
        Some(&STANDARD.encode(k3)),
        None,
    )
    .unwrap();
    assert!(
        !active_grantless_with_newcomer.applied,
        "v2 激活时无 grant 的群主快照不得加入 newcomer"
    );
    assert_eq!(
        get_group(&conn, "g").unwrap().members,
        roster_before,
        "v2 激活时无 grant 的快照不得改成员表"
    );
    assert_eq!(
        name("g"),
        "签名群名",
        "无 grant 的 legacy 快照不得改签名群名"
    );
    assert_eq!(
        title("g"),
        "签名群名",
        "无 grant 的 legacy 快照不得改会话标题"
    );
    assert_eq!(get_setting(&conn, "gk:g").unwrap(), STANDARD.encode(k3));
    assert_eq!(
        get_clock(&conn, "group:g"),
        clock_before,
        "被拒的无 grant 快照不得推进群时钟"
    );
    assert_eq!(get_setting(&conn, "gsv2:g").unwrap(), valid_state);

    // ③ 延迟的群主 legacy GroupKey 快照：群钥更新照常生效，但群名/会话标题保持签名值。
    let grant = crate::protocol::GroupKeyGrant {
        invitation: 1,
        key_epoch: 3,
        creator: "owner".into(),
        sig: String::new(),
    };
    let outcome = legacy_snapshot("旧版回退名", Some(&grant)).unwrap();
    assert!(
        outcome.applied,
        "只拦群名覆盖：legacy 群钥/成员同步仍须照常应用"
    );
    assert_eq!(
        name("g"),
        "签名群名",
        "已接受 v2 状态后，legacy 快照不得覆盖 groups.name"
    );
    assert_eq!(
        title("g"),
        "签名群名",
        "会话标题也不得被 legacy 快照改回旧名"
    );
    assert_eq!(get_setting(&conn, "gk:g").unwrap(), STANDARD.encode(k3));
    assert_eq!(get_clock(&conn, "group:g"), 11);

    // ③b 延迟的 legacy 群消息信封（成员表/group_name/creator）走 gossip 快照：v2 激活时
    //     整笔拒绝，成员表、群名、creator、管理员与群时钟都不得改动。
    let gossip = apply_group_gossip_snapshot(
        &conn,
        "g",
        "owner",
        "admin",
        "群消息旧名",
        &with_newcomer,
        true,
        "me",
        &me.ed25519_public_b64(),
    )
    .unwrap();
    assert!(
        !gossip.applied,
        "v2 激活时 legacy 群消息信封快照必须整笔拒绝（不得注入名册/改名/改 creator）"
    );
    assert!(
        !gossip.first_membership,
        "已知群被拒的群消息快照不得被误报成首次入群"
    );
    assert_eq!(
        get_group(&conn, "g").unwrap().members,
        roster_before,
        "v2 激活时群消息信封不得注入成员表"
    );
    assert_eq!(get_group(&conn, "g").unwrap().admins, admins_before);
    assert_eq!(
        get_group(&conn, "g").unwrap().creator,
        creator_before,
        "v2 激活时群消息信封不得改 creator"
    );
    assert_eq!(
        name("g"),
        "签名群名",
        "v2 激活时 legacy 群消息信封里的 group_name 不得覆盖 groups.name"
    );
    assert_eq!(
        title("g"),
        "签名群名",
        "v2 激活时 legacy 群消息也不得改会话标题"
    );
    assert_eq!(get_clock(&conn, "group:g"), 11);
    assert_eq!(get_setting(&conn, "gsv2:g").unwrap(), valid_state);

    // ④ 对照：没有签名 v2 状态的旧群，legacy 群主快照改名行为保持不变。
    create_group(&conn, "legacy", "旧名", "owner", &members).unwrap();
    conn.execute(
        "INSERT INTO conversations(id, kind, name, unread, updated_at) VALUES('group:legacy', 'group', '旧名', 0, 1)",
        [],
    )
    .unwrap();
    let outcome = apply_group_key_snapshot(
        &conn,
        "legacy",
        "owner",
        Some(&owner.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "旧版新名",
        &members,
        &[],
        12,
        true,
        Some(&STANDARD.encode([4u8; 32])),
        None,
    )
    .unwrap();
    assert!(outcome.applied, "无 v2 状态的群仍走 legacy 改名");
    assert_eq!(name("legacy"), "旧版新名");
    assert_eq!(title("legacy"), "旧版新名");
    // 无 v2 状态的群消息信封也仍按 legacy 规则生效（群主可改 groups.name；会话标题不同步）。
    let legacy_gossip = apply_group_gossip_snapshot(
        &conn,
        "legacy",
        "owner",
        "owner",
        "旧版群消息名",
        &members,
        false,
        "me",
        &me.ed25519_public_b64(),
    )
    .unwrap();
    assert!(
        legacy_gossip.applied,
        "无 v2 状态的群仍走 legacy 群消息快照"
    );
    assert_eq!(name("legacy"), "旧版群消息名");
    assert_eq!(title("legacy"), "旧版新名");
}

/// 旧版改名通道的纯门控真值表：入参是已接受签名状态的治理权威（`group_v2_authority`），
/// 不是实际保护能力（`group_v2_active`）。只有真 legacy 群（无签名状态）才允许旧版改名；
/// 有签名权威时即使缺群钥/缺自证/名册漂移也必须挡住旧通道。
#[test]
fn legacy_group_rename_is_blocked_by_v2_authority_not_protection_capability() {
    assert!(
        legacy_group_rename_allowed(false),
        "从未接受签名状态的真 legacy 群必须保持原有 legacy 改名行为"
    );
    assert!(
        !legacy_group_rename_allowed(true),
        "有已接受签名状态（治理权威）时，legacy 改名必须被拒（否则旧管理员可借保护能力不完整夺权）"
    );
}

/// 整群仍完整处于 v2 时，管理员签发的 legacy `GroupKeyGrant` 不得再改群：
/// 即使只重发同一把群钥（原 epoch 检查对同钥重发会放行）、即使发送者仍在本机管理员
/// 名单里，也不能加成员/改群名。群主本人的 grant 仍正常生效；没有 `gsv2:` 的旧群
/// 仍保持管理员签发 grant 的 v1 行为。
///
/// 命令层的 `signed_state_blocks_non_owner` 也在这份真实库上一起验：v2 管理员被挡、
/// 群主放行、本地 creator 与签名状态 creator 分叉时按 legacy 回退、读坏 `gsv2:` 报错。
#[test]
fn signed_v2_group_rejects_admin_key_grant_but_allows_owner_and_legacy_admin() {
    use crate::e2ee_v2::{
        sign_group_state, sign_member_v2, GroupKeyWrapV2, GroupStateV2, MEMBER_V2_VERSION,
    };
    use base64::{engine::general_purpose::STANDARD, Engine};
    let conn = db();
    let owner = crate::crypto::Identity::generate();
    let me = crate::crypto::Identity::generate();
    let admin = crate::crypto::Identity::generate();
    let peer = crate::crypto::Identity::generate();
    let wrong_owner = crate::crypto::Identity::generate();
    let members: Vec<String> = ["owner", "me", "admin", "peer"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let admins: Vec<String> = vec!["admin".to_string()];
    create_group(&conn, "g", "旧名", "owner", &members).unwrap();
    add_group_admin(&conn, "g", "admin").unwrap();
    conn.execute(
        "INSERT INTO conversations(id, kind, name, unread, updated_at) VALUES('group:g', 'group', '旧名', 0, 1)",
        [],
    )
    .unwrap();

    // ① 先接受一份群主签名的 v2 状态（群名 = "签名群名"，K3/epoch3，admin 在管理员名单里）。
    let k3 = [3u8; 32];
    let wrap = |member: &str, public: &str| {
        let aad =
            serde_json::to_vec(&("gosslan/v2/group-key-wrap", "g", 3u64, "owner", member)).unwrap();
        GroupKeyWrapV2 {
            member_id: member.to_string(),
            sealed_key: crate::crypto::wrap_group_v2(public, &aad, &k3).unwrap(),
        }
    };
    let state = GroupStateV2 {
        group_id: "g".into(),
        state_version: 1,
        key_epoch: 3,
        name: "签名群名".into(),
        creator: "owner".into(),
        admins: admins.clone(),
        members: members.clone(),
        v2_members: vec![
            sign_member_v2(&owner, "owner", MEMBER_V2_VERSION, 0),
            sign_member_v2(&me, "me", MEMBER_V2_VERSION, 0),
            sign_member_v2(&admin, "admin", MEMBER_V2_VERSION, 0),
            sign_member_v2(&peer, "peer", MEMBER_V2_VERSION, 0),
        ],
        key_wraps: vec![
            wrap("owner", &owner.x25519_public_b64()),
            wrap("me", &me.x25519_public_b64()),
            wrap("admin", &admin.x25519_public_b64()),
            wrap("peer", &peer.x25519_public_b64()),
        ],
        clock: 10,
        invite_batches: Default::default(),
        removals: Default::default(),
    };
    let envelope = sign_group_state(&owner, "owner", state);
    assert_eq!(
        apply_direct_group_state_v2(&conn, &envelope, &[], None, "me", &me, |_| {}),
        Ok(true)
    );
    for proof in &envelope.state.v2_members {
        set_peer_v2_attestation(&conn, &proof.device_id, proof).unwrap();
    }
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true),
        "夹具必须是完整 v2 群（全员对端证明齐全），否则无法验证 v2 owner-only 门控"
    );
    let group_name = || get_group(&conn, "g").unwrap().name;
    let conv_title = || -> String {
        conn.query_row(
            "SELECT name FROM conversations WHERE id = 'group:g'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let roster = || get_group(&conn, "g").unwrap().members;
    let same_roster = |expected: &[String]| {
        let mut actual = roster();
        let mut expected = expected.to_vec();
        actual.sort();
        expected.sort();
        actual == expected
    };
    let key = || get_setting(&conn, "gk:g").unwrap();
    let epoch = || group_key_epoch(&conn, "g").unwrap();
    assert_eq!(group_name(), "签名群名");
    assert_eq!(conv_title(), "签名群名");
    assert_eq!(key(), STANDARD.encode(k3));
    assert_eq!(epoch(), 3);
    let valid_state = get_setting(&conn, "gsv2:g").unwrap();
    let clock_before = get_clock(&conn, "group:g");

    // ② 命令层门控 helper：v2 群管理员被挡、群主放行；本地 creator 与签名 creator 分叉
    //    ⇒ 保护能力不完整，但管理权威仍在签名状态：调用者必须同时是签名 creator 与本地
    //    creator，本地漂移出来的「假群主」不得被放行；读坏状态仍 fail closed。
    assert!(
        crate::commands::signed_state_blocks_non_owner(
            &conn,
            "g",
            "admin",
            &admin.ed25519_public_b64(),
            "owner"
        )
        .unwrap(),
        "v2 群管理员必须被命令层 owner-only 门控挡住（管理员只是数据）"
    );
    assert!(
        !crate::commands::signed_state_blocks_non_owner(
            &conn,
            "g",
            "owner",
            &owner.ed25519_public_b64(),
            "owner"
        )
        .unwrap(),
        "v2 群主本人必须放行"
    );
    assert!(
        crate::commands::signed_state_blocks_non_owner(
            &conn,
            "g",
            "owner",
            &owner.ed25519_public_b64(),
            "admin"
        )
        .unwrap(),
        "本地 creator 不是调用者时不得放行（即便调用者是签名状态里的群主）"
    );
    assert!(
        crate::commands::signed_state_blocks_non_owner(
            &conn,
            "g",
            "owner",
            &wrong_owner.ed25519_public_b64(),
            "owner"
        )
        .is_err(),
        "设备 id 仍是 creator、但当前 Ed25519 已不等于状态 creator 自证：管理门控必须 fail closed"
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "admin", &admin.ed25519_public_b64()),
        Ok(true),
        "未换身份的成员本机自证仍吻合 ⇒ 治理权威仍在签名状态（不因群主换钥而否认整群 v2）"
    );
    set_group_creator(&conn, "g", "admin").unwrap();
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(false),
        "本地 groups.creator 与签名状态 creator 分叉 ⇒ 实际保护能力不完整"
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true),
        "creator 漂移不改变管理权威：仍归签名状态的 creator"
    );
    assert!(
        crate::commands::signed_state_blocks_non_owner(
            &conn,
            "g",
            "admin",
            &admin.ed25519_public_b64(),
            "admin"
        )
        .unwrap(),
        "本地 creator 漂移出来的管理员/假群主不得借 legacy 回退取得管理权"
    );
    set_group_creator(&conn, "g", "owner").unwrap();
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true)
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true)
    );
    set_setting(&conn, "gsv2:g", "{").unwrap();
    assert!(
        crate::commands::signed_state_blocks_non_owner(
            &conn,
            "g",
            "owner",
            &owner.ed25519_public_b64(),
            "owner"
        )
        .is_err(),
        "命令层读到损坏 gsv2 必须 Err（fail closed），不得当成 legacy 放行"
    );
    assert!(group_v2_authority(&conn, "g", "me", &me.ed25519_public_b64()).is_err());
    set_setting(&conn, "gsv2:g", &valid_state).unwrap();

    // ③ 管理员重发同钥 K3/epoch3，试图加 newcomer 并改名：必须整笔拒绝、零写入。
    //    （修复前 current_key == Some(key) ⇒ epoch 检查与非群主 guard 都被跳过，会被接受。）
    let with_newcomer: Vec<String> = ["owner", "me", "admin", "peer", "newcomer"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let admin_grant = crate::protocol::GroupKeyGrant {
        invitation: 1,
        key_epoch: 3,
        creator: "owner".into(),
        sig: String::new(),
    };
    let outcome = apply_group_key_snapshot(
        &conn,
        "g",
        "admin",
        Some(&admin.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "管理员改名",
        &with_newcomer,
        &admins,
        99,
        true,
        Some(&STANDARD.encode(k3)),
        Some(&admin_grant),
    )
    .unwrap();
    assert!(
        !outcome.applied,
        "v2 状态已接受后，管理员签发的 legacy GroupKeyGrant 不得应用（即使群钥没变）"
    );
    assert!(
        same_roster(&members),
        "管理员 grant 不得加入 newcomer 或改成员表：{:?}",
        roster()
    );
    assert_eq!(group_name(), "签名群名", "管理员 grant 不得改签名群名");
    assert_eq!(conv_title(), "签名群名", "管理员 grant 不得改会话标题");
    assert_eq!(key(), STANDARD.encode(k3), "管理员 grant 不得改群钥");
    assert_eq!(epoch(), 3, "管理员 grant 不得推进或回退 epoch");
    assert_eq!(
        get_setting(&conn, "gk-seen:1:gadmin"),
        None,
        "被拒的管理员 grant 不得先写 gk-seen 再回滚（必须零写入）"
    );
    assert_eq!(
        get_setting(&conn, "gk-observed:1:gadmin"),
        None,
        "被拒的管理员 grant 不得先写 gk-observed 再回滚（必须零写入）"
    );
    assert_eq!(
        get_clock(&conn, "group:g"),
        clock_before,
        "被拒的管理员 grant 不得推进群时钟"
    );
    assert_eq!(get_setting(&conn, "gsv2:g").unwrap(), valid_state);

    // 管理员改用更高 epoch/新钥同样不得在 v2 群改群。
    let admin_new_key_grant = crate::protocol::GroupKeyGrant {
        invitation: 2,
        key_epoch: 4,
        creator: "owner".into(),
        sig: String::new(),
    };
    let outcome = apply_group_key_snapshot(
        &conn,
        "g",
        "admin",
        Some(&admin.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "管理员新钥改名",
        &with_newcomer,
        &admins,
        100,
        true,
        Some(&STANDARD.encode([4u8; 32])),
        Some(&admin_new_key_grant),
    )
    .unwrap();
    assert!(!outcome.applied);
    assert!(
        same_roster(&members),
        "管理员新钥 grant 也不得改成员表：{:?}",
        roster()
    );
    assert_eq!(group_name(), "签名群名");
    assert_eq!(key(), STANDARD.encode(k3));
    assert_eq!(epoch(), 3);
    assert_eq!(get_clock(&conn, "group:g"), clock_before);

    // ④ 群主本人 grant（K3/epoch3、同钥重发）仍可加人；群名保持签名值。
    let owner_grant = crate::protocol::GroupKeyGrant {
        invitation: 1,
        key_epoch: 3,
        creator: "owner".into(),
        sig: String::new(),
    };
    let outcome = apply_group_key_snapshot(
        &conn,
        "g",
        "owner",
        Some(&owner.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "群主旧版名",
        &with_newcomer,
        &admins,
        101,
        true,
        Some(&STANDARD.encode(k3)),
        Some(&owner_grant),
    )
    .unwrap();
    assert!(
        outcome.applied,
        "v2 群主本人的 grant 必须照常生效（owner flow 不变）"
    );
    assert!(
        !roster().iter().any(|m| m == "newcomer"),
        "已有签名状态时，群主 grant 只能恢复密钥，不能加入 newcomer"
    );
    assert_eq!(
        group_name(),
        "签名群名",
        "群主 legacy grant 也不得改签名群名"
    );
    assert_eq!(key(), STANDARD.encode(k3));
    assert_eq!(epoch(), 3);
    assert_eq!(get_clock(&conn, "group:g"), 101);

    // ④b 设备 id 仍是旧 creator、但当前 Ed25519 已换的群主发来的 legacy grant：即使
    //     能解开当前群钥、creator 字段也仍写 "owner"，也必须整笔拒绝、零写入。
    let wrong_owner_grant = crate::protocol::GroupKeyGrant {
        invitation: 2,
        key_epoch: 4,
        creator: "owner".into(),
        sig: String::new(),
    };
    let outcome = apply_group_key_snapshot(
        &conn,
        "g",
        "owner",
        Some(&wrong_owner.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "换身份群主改名",
        &with_newcomer,
        &admins,
        102,
        true,
        Some(&STANDARD.encode([7u8; 32])),
        Some(&wrong_owner_grant),
    )
    .unwrap();
    assert!(
        !outcome.applied,
        "设备 id 仍是 creator 但当前 Ed25519 不等于状态 creator 自证：legacy grant 必须整笔拒绝"
    );
    assert_eq!(
        key(),
        STANDARD.encode(k3),
        "新身份 owner 不得替换已安装群钥"
    );
    assert_eq!(epoch(), 3, "新身份 owner 不得推进 epoch");
    assert_eq!(
        get_clock(&conn, "group:g"),
        101,
        "被拒的新身份 owner grant 不得推进群时钟"
    );
    assert_eq!(
        get_setting(&conn, "gk-seen:1:gowner").as_deref(),
        Some("1"),
        "被拒的新身份 owner grant 不得改写邀请号"
    );

    // ⑤ 对照：没有 `gsv2:` 的 legacy 群，管理员 grant（换钥 K2/epoch2 并加人）仍按 v1 生效。
    let legacy_members: Vec<String> = ["owner", "me", "admin"]
        .into_iter()
        .map(str::to_string)
        .collect();
    create_group(&conn, "legacy", "旧名", "owner", &legacy_members).unwrap();
    add_group_admin(&conn, "legacy", "admin").unwrap();
    let owner_first = crate::protocol::GroupKeyGrant {
        invitation: 1,
        key_epoch: 1,
        creator: "owner".into(),
        sig: String::new(),
    };
    assert!(
        apply_group_key_snapshot(
            &conn,
            "legacy",
            "owner",
            Some(&owner.ed25519_public_b64()),
            "me",
            &me.ed25519_public_b64(),
            "旧名",
            &legacy_members,
            &admins,
            1,
            true,
            Some(&STANDARD.encode([1u8; 32])),
            Some(&owner_first),
        )
        .unwrap()
        .applied
    );
    assert!(
        !crate::commands::signed_state_blocks_non_owner(
            &conn,
            "legacy",
            "admin",
            &admin.ed25519_public_b64(),
            "owner"
        )
        .unwrap(),
        "无 gsv2 的 legacy 群不归 v2 owner-only 门控管（管理员仍由 v1 manager 判定）"
    );
    let legacy_next: Vec<String> = ["owner", "me", "admin", "newcomer"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let admin_grant_legacy = crate::protocol::GroupKeyGrant {
        invitation: 2,
        key_epoch: 2,
        creator: "owner".into(),
        sig: String::new(),
    };
    let outcome = apply_group_key_snapshot(
        &conn,
        "legacy",
        "admin",
        Some(&admin.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "旧名",
        &legacy_next,
        &admins,
        2,
        true,
        Some(&STANDARD.encode([2u8; 32])),
        Some(&admin_grant_legacy),
    )
    .unwrap();
    assert!(
        outcome.applied,
        "没有签名 v2 状态的 legacy 群仍允许管理员签发 grant（v1 行为不变）"
    );
    assert!(
        get_group(&conn, "legacy")
            .unwrap()
            .members
            .iter()
            .any(|m| m == "newcomer"),
        "legacy 管理员 grant 应能加成员"
    );
    assert_eq!(
        get_setting(&conn, "gk:legacy").unwrap(),
        STANDARD.encode([2u8; 32])
    );
    assert_eq!(group_key_epoch(&conn, "legacy").unwrap(), 2);
}

/// 已接受签名状态的治理权威与保护能力解耦：完整 v2 时管理员 grant / 无 grant 快照 /
/// 旧改名 / 群消息信封都被拒；一旦缺对端自证或当前群钥，`group_v2_active` 变为 false
/// （保护级别 unknown），但 `group_v2_authority` 仍为 true —— 管理权仍只归签名状态的
/// creator，旧管理员不得借「保护能力不完整」回退 legacy 扩权，旧改名/旧快照/群消息信封
/// 也不能再把群资料改回旧值或注入名册。只有从未接受签名状态的真 legacy 群保留旧行为。
#[test]
fn signed_state_authority_blocks_legacy_admin_and_rename_when_protection_incomplete() {
    use crate::e2ee_v2::{
        sign_group_state, sign_member_v2, GroupKeyWrapV2, GroupStateV2, MEMBER_V2_VERSION,
    };
    use base64::{engine::general_purpose::STANDARD, Engine};
    let conn = db();
    let owner = crate::crypto::Identity::generate();
    let me = crate::crypto::Identity::generate();
    let admin = crate::crypto::Identity::generate();
    let peer = crate::crypto::Identity::generate();
    let members: Vec<String> = ["owner", "me", "admin", "peer"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let admins = vec!["admin".to_string()];
    create_group(&conn, "g", "旧名", "owner", &members).unwrap();
    add_group_admin(&conn, "g", "admin").unwrap();
    conn.execute(
        "INSERT INTO conversations(id, kind, name, unread, updated_at) VALUES('group:g', 'group', '旧名', 0, 1)",
        [],
    )
    .unwrap();

    // ① 完整 v2 夹具：key_epoch = 1、真实 K1 封装（apply_direct 安装 gk:g 与 gk-epoch:g）、
    //    全员对端自证落库 ⇒ active 与 authority 同时为真。
    let k1 = [5u8; 32];
    let wrap = |member: &str, public: &str| {
        let aad =
            serde_json::to_vec(&("gosslan/v2/group-key-wrap", "g", 1u64, "owner", member)).unwrap();
        GroupKeyWrapV2 {
            member_id: member.to_string(),
            sealed_key: crate::crypto::wrap_group_v2(public, &aad, &k1).unwrap(),
        }
    };
    let envelope = sign_group_state(
        &owner,
        "owner",
        GroupStateV2 {
            group_id: "g".into(),
            state_version: 1,
            key_epoch: 1,
            name: "签名群名".into(),
            creator: "owner".into(),
            admins: admins.clone(),
            members: members.clone(),
            v2_members: vec![
                sign_member_v2(&owner, "owner", MEMBER_V2_VERSION, 0),
                sign_member_v2(&me, "me", MEMBER_V2_VERSION, 0),
                sign_member_v2(&admin, "admin", MEMBER_V2_VERSION, 0),
                sign_member_v2(&peer, "peer", MEMBER_V2_VERSION, 0),
            ],
            key_wraps: vec![
                wrap("owner", &owner.x25519_public_b64()),
                wrap("me", &me.x25519_public_b64()),
                wrap("admin", &admin.x25519_public_b64()),
                wrap("peer", &peer.x25519_public_b64()),
            ],
            clock: 10,
            invite_batches: Default::default(),
            removals: Default::default(),
        },
    );
    assert_eq!(
        apply_direct_group_state_v2(&conn, &envelope, &[], None, "me", &me, |_| {}),
        Ok(true)
    );
    for proof in &envelope.state.v2_members {
        set_peer_v2_attestation(&conn, &proof.device_id, proof).unwrap();
    }
    let name = || get_group(&conn, "g").unwrap().name;
    let title = || -> String {
        conn.query_row(
            "SELECT name FROM conversations WHERE id = 'group:g'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let roster = || get_group(&conn, "g").unwrap().members;
    let has_newcomer = || roster().iter().any(|m| m == "newcomer");
    let valid_state = get_setting(&conn, "gsv2:g").unwrap();
    let clock_before = get_clock(&conn, "group:g");
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true)
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true)
    );
    assert_eq!(name(), "签名群名");
    assert_eq!(title(), "签名群名");
    assert_eq!(get_setting(&conn, "gk:g").unwrap(), STANDARD.encode(k1));
    assert_eq!(group_key_epoch(&conn, "g").unwrap(), 1);
    assert_eq!(
        clock_before, 0,
        "签名状态接受本身不推进群时钟（旧快照才 observe_clock）"
    );

    let with_newcomer: Vec<String> = ["owner", "me", "admin", "peer", "newcomer"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let admin_grant = crate::protocol::GroupKeyGrant {
        invitation: 1,
        key_epoch: 1,
        creator: "owner".into(),
        sig: String::new(),
    };
    let owner_grant = crate::protocol::GroupKeyGrant {
        invitation: 2,
        key_epoch: 1,
        creator: "owner".into(),
        sig: String::new(),
    };
    let reject_admin_grant = |label: &str| {
        let outcome = apply_group_key_snapshot(
            &conn,
            "g",
            "admin",
            Some(&admin.ed25519_public_b64()),
            "me",
            &me.ed25519_public_b64(),
            "管理员改名",
            &with_newcomer,
            &admins,
            12,
            true,
            Some(&STANDARD.encode(k1)),
            Some(&admin_grant),
        )
        .unwrap();
        assert!(!outcome.applied, "{label}：管理员 legacy grant 不得应用");
    };

    // ② 完整 v2：管理员命令门控被挡、群主放行；旧改名/无 grant 快照/群消息/管理员 grant 全拒。
    assert!(crate::commands::signed_state_blocks_non_owner(
        &conn,
        "g",
        "admin",
        &admin.ed25519_public_b64(),
        "owner"
    )
    .unwrap());
    assert!(!crate::commands::signed_state_blocks_non_owner(
        &conn,
        "g",
        "owner",
        &owner.ed25519_public_b64(),
        "owner"
    )
    .unwrap());
    assert!(!legacy_group_rename_allowed(true));
    let grantless = apply_group_key_snapshot(
        &conn,
        "g",
        "owner",
        Some(&owner.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "旧版回退名",
        &with_newcomer,
        &admins,
        11,
        true,
        None,
        None,
    )
    .unwrap();
    assert!(!grantless.applied);
    assert!(!grantless.first_membership);
    let gossip = apply_group_gossip_snapshot(
        &conn,
        "g",
        "owner",
        "owner",
        "群消息旧名",
        &with_newcomer,
        true,
        "me",
        &me.ed25519_public_b64(),
    )
    .unwrap();
    assert!(!gossip.applied);
    reject_admin_grant("完整 v2");
    assert!(!has_newcomer());
    assert_eq!(name(), "签名群名");
    assert_eq!(title(), "签名群名");
    assert_eq!(get_clock(&conn, "group:g"), clock_before);
    assert_eq!(get_setting(&conn, "gsv2:g").unwrap(), valid_state);

    // ③ 缺 peer 对端自证 ⇒ 保护能力不完整（active=false），但治理权威仍归签名状态。
    clear_peer_v2_attestation(&conn, "peer").unwrap();
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(false)
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true)
    );
    assert!(
        crate::commands::signed_state_blocks_non_owner(
            &conn,
            "g",
            "admin",
            &admin.ed25519_public_b64(),
            "owner"
        )
        .unwrap(),
        "混合/降级时管理员仍必须被 owner-only 门控挡住"
    );
    assert!(!crate::commands::signed_state_blocks_non_owner(
        &conn,
        "g",
        "owner",
        &owner.ed25519_public_b64(),
        "owner"
    )
    .unwrap());
    assert!(!legacy_group_rename_allowed(true));
    let degraded_grantless = apply_group_key_snapshot(
        &conn,
        "g",
        "owner",
        Some(&owner.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "缺证明回退名",
        &with_newcomer,
        &admins,
        13,
        true,
        None,
        None,
    )
    .unwrap();
    assert!(
        !degraded_grantless.applied,
        "缺对端自证时无 grant 旧快照仍必须整笔拒绝（不得回退 legacy）"
    );
    let degraded_gossip = apply_group_gossip_snapshot(
        &conn,
        "g",
        "owner",
        "owner",
        "缺证明群消息名",
        &with_newcomer,
        true,
        "me",
        &me.ed25519_public_b64(),
    )
    .unwrap();
    assert!(
        !degraded_gossip.applied,
        "缺对端自证时旧群消息信封仍必须整笔拒绝"
    );
    reject_admin_grant("缺对端自证");
    let mut expected_members = members.clone();
    expected_members.sort();
    let mut actual_members = roster();
    actual_members.sort();
    assert_eq!(
        actual_members, expected_members,
        "缺证明时管理员 grant/旧快照都不得注入 newcomer"
    );
    assert_eq!(name(), "签名群名");
    assert_eq!(title(), "签名群名");
    assert_eq!(get_clock(&conn, "group:g"), clock_before);
    assert_eq!(get_setting(&conn, "gsv2:g").unwrap(), valid_state);

    // ④ 群主本人 legacy grant 仍可走 owner-only 管理（群名由签名权威保持不变）。
    let owner_outcome = apply_group_key_snapshot(
        &conn,
        "g",
        "owner",
        Some(&owner.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "群主旧版名",
        &with_newcomer,
        &admins,
        14,
        true,
        Some(&STANDARD.encode(k1)),
        Some(&owner_grant),
    )
    .unwrap();
    assert!(
        owner_outcome.applied,
        "签名权威的群主本人 grant 是 owner-only 管理路径，仍可生效"
    );
    assert!(!has_newcomer(), "保护不完整时也不得由 grant 加入 newcomer");
    assert_eq!(name(), "签名群名", "群主 legacy grant 也不得覆盖签名群名");
    assert_eq!(title(), "签名群名");
    assert_eq!(get_setting(&conn, "gsv2:g").unwrap(), valid_state);
    let now_members = roster();

    // ⑤ 缺当前群钥（场景 20 失钥现场）同样只降保护能力、不降管理权威：
    //    管理员 grant / 无 grant 快照 / 旧改名 / 群消息仍全部被挡。
    conn.execute("DELETE FROM settings WHERE key = 'gk:g'", [])
        .unwrap();
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(false)
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true)
    );
    let keyless_grant = apply_group_key_snapshot(
        &conn,
        "g",
        "admin",
        Some(&admin.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "失钥管理员改名",
        &with_newcomer,
        &admins,
        15,
        true,
        Some(&STANDARD.encode(k1)),
        Some(&admin_grant),
    )
    .unwrap();
    assert!(
        !keyless_grant.applied,
        "缺当前群钥时管理员 grant 仍不得应用"
    );
    let keyless_grantless = apply_group_key_snapshot(
        &conn,
        "g",
        "owner",
        Some(&owner.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "失钥回退名",
        &with_newcomer,
        &admins,
        16,
        true,
        None,
        None,
    )
    .unwrap();
    assert!(
        !keyless_grantless.applied,
        "缺当前群钥时无 grant 旧快照仍不得应用"
    );
    let keyless_gossip = apply_group_gossip_snapshot(
        &conn,
        "g",
        "owner",
        "owner",
        "失钥群消息名",
        &with_newcomer,
        true,
        "me",
        &me.ed25519_public_b64(),
    )
    .unwrap();
    assert!(
        !keyless_gossip.applied,
        "缺当前群钥时旧群消息信封仍不得应用"
    );
    assert_eq!(roster(), now_members);
    assert_eq!(name(), "签名群名");
    assert_eq!(title(), "签名群名");
    assert_eq!(get_clock(&conn, "group:g"), 14);
    assert_eq!(get_setting(&conn, "gsv2:g").unwrap(), valid_state);

    // ⑥ 群名/roster 漂移（即使把群钥装回来）也不回退 legacy。
    set_setting(&conn, "gk:g", &STANDARD.encode(k1)).unwrap();
    rename_group(&conn, "g", "本地漂移名").unwrap();
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(false)
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true)
    );
    let drifted_grant = apply_group_key_snapshot(
        &conn,
        "g",
        "admin",
        Some(&admin.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "漂移管理员改名",
        &now_members,
        &admins,
        17,
        true,
        Some(&STANDARD.encode(k1)),
        Some(&admin_grant),
    )
    .unwrap();
    assert!(
        !drifted_grant.applied,
        "群名漂移时管理员 grant 也不得借 legacy 回退生效"
    );
    assert_eq!(name(), "本地漂移名");
    assert_eq!(title(), "本地漂移名");

    // ⑦ 对照：从未接受签名状态的真 legacy 群仍按旧规则允许管理员 grant 与旧改名。
    let legacy_members: Vec<String> = ["owner", "me", "admin"]
        .into_iter()
        .map(str::to_string)
        .collect();
    create_group(&conn, "legacy", "旧名", "owner", &legacy_members).unwrap();
    add_group_admin(&conn, "legacy", "admin").unwrap();
    assert_eq!(
        group_v2_authority(&conn, "legacy", "me", &me.ed25519_public_b64()),
        Ok(false)
    );
    assert_eq!(
        group_v2_active(&conn, "legacy", "me", &me.ed25519_public_b64()),
        Ok(false)
    );
    assert!(legacy_group_rename_allowed(false));
    let legacy_next: Vec<String> = ["owner", "me", "admin", "newcomer"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let legacy_admin_grant = crate::protocol::GroupKeyGrant {
        invitation: 1,
        key_epoch: 2,
        creator: "owner".into(),
        sig: String::new(),
    };
    let legacy_outcome = apply_group_key_snapshot(
        &conn,
        "legacy",
        "admin",
        Some(&admin.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "旧名",
        &legacy_next,
        &admins,
        18,
        true,
        Some(&STANDARD.encode([2u8; 32])),
        Some(&legacy_admin_grant),
    )
    .unwrap();
    assert!(legacy_outcome.applied, "真 legacy 群仍允许管理员签发 grant");
    assert!(get_group(&conn, "legacy")
        .unwrap()
        .members
        .iter()
        .any(|m| m == "newcomer"));
    assert_eq!(group_key_epoch(&conn, "legacy").unwrap(), 2);
}

/// 旧版无 grant 的 `GroupKey` 快照与群消息信封在**有签名治理权威**时必须整笔拒绝：
/// 保护能力不完整（缺对端自证、缺当前群钥、群名/名册漂移）都不回退 legacy；读坏 `gsv2:`
/// 两条通道都 Err 回滚。只有从未接受签名状态的真 legacy 群才按旧规则应用这两条旧通道。
#[test]
fn signed_state_authority_rejects_grantless_snapshot_and_gossip_when_protection_incomplete() {
    use crate::e2ee_v2::{
        sign_group_state, sign_member_v2, GroupKeyWrapV2, GroupStateV2, MEMBER_V2_VERSION,
    };
    use base64::{engine::general_purpose::STANDARD, Engine};
    let conn = db();
    let owner = crate::crypto::Identity::generate();
    let me = crate::crypto::Identity::generate();
    let peer = crate::crypto::Identity::generate();
    let members: Vec<String> = ["owner", "me", "peer"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let admins = vec!["peer".to_string()];
    create_group(&conn, "g", "旧名", "owner", &members).unwrap();
    add_group_admin(&conn, "g", "peer").unwrap();
    conn.execute(
        "INSERT INTO conversations(id, kind, name, unread, updated_at) VALUES('group:g', 'group', '旧名', 0, 1)",
        [],
    )
    .unwrap();

    // 完整 v2 夹具：epoch 1 + 真实 K1 封装（安装 gk/epoch）+ 全员自证。
    let k1 = [6u8; 32];
    let wrap = |member: &str, public: &str| {
        let aad =
            serde_json::to_vec(&("gosslan/v2/group-key-wrap", "g", 1u64, "owner", member)).unwrap();
        GroupKeyWrapV2 {
            member_id: member.to_string(),
            sealed_key: crate::crypto::wrap_group_v2(public, &aad, &k1).unwrap(),
        }
    };
    let envelope = sign_group_state(
        &owner,
        "owner",
        GroupStateV2 {
            group_id: "g".into(),
            state_version: 1,
            key_epoch: 1,
            name: "签名群名".into(),
            creator: "owner".into(),
            admins: admins.clone(),
            members: members.clone(),
            v2_members: vec![
                sign_member_v2(&owner, "owner", MEMBER_V2_VERSION, 0),
                sign_member_v2(&me, "me", MEMBER_V2_VERSION, 0),
                sign_member_v2(&peer, "peer", MEMBER_V2_VERSION, 0),
            ],
            key_wraps: vec![
                wrap("owner", &owner.x25519_public_b64()),
                wrap("me", &me.x25519_public_b64()),
                wrap("peer", &peer.x25519_public_b64()),
            ],
            clock: 10,
            invite_batches: Default::default(),
            removals: Default::default(),
        },
    );
    assert_eq!(
        apply_direct_group_state_v2(&conn, &envelope, &[], None, "me", &me, |_| {}),
        Ok(true)
    );
    for proof in &envelope.state.v2_members {
        set_peer_v2_attestation(&conn, &proof.device_id, proof).unwrap();
    }
    let name = || get_group(&conn, "g").unwrap().name;
    let title = || -> String {
        conn.query_row(
            "SELECT name FROM conversations WHERE id = 'group:g'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    let roster = || get_group(&conn, "g").unwrap().members;
    let valid_state = get_setting(&conn, "gsv2:g").unwrap();
    let with_newcomer: Vec<String> = ["owner", "me", "peer", "newcomer"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let mut with_newcomer_sorted = with_newcomer.clone();
    with_newcomer_sorted.sort();
    let roster_before = roster();
    let clock_before = get_clock(&conn, "group:g");
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true)
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true)
    );
    assert_eq!(name(), "签名群名");
    assert_eq!(title(), "签名群名");

    let grantless_snapshot = || {
        apply_group_key_snapshot(
            &conn,
            "g",
            "owner",
            Some(&owner.ed25519_public_b64()),
            "me",
            &me.ed25519_public_b64(),
            "旧版回退名",
            &with_newcomer,
            &admins,
            11,
            true,
            None,
            None,
        )
    };
    let legacy_gossip = || {
        apply_group_gossip_snapshot(
            &conn,
            "g",
            "owner",
            "owner",
            "群消息旧名",
            &with_newcomer,
            true,
            "me",
            &me.ed25519_public_b64(),
        )
    };

    // ① 完整 v2：无 grant 的 owner GroupKey 快照与群消息信封都被整笔拒绝（零写入）。
    let snapshot = grantless_snapshot().unwrap();
    assert!(
        !snapshot.applied,
        "完整 v2 时无 grant 的 owner 快照必须拒绝"
    );
    assert!(!snapshot.first_membership);
    let gossip = legacy_gossip().unwrap();
    assert!(!gossip.applied, "完整 v2 时群消息信封必须整笔拒绝");
    assert!(!gossip.first_membership);
    assert_eq!(roster(), roster_before);
    assert_eq!(name(), "签名群名");
    assert_eq!(title(), "签名群名");
    assert_eq!(get_clock(&conn, "group:g"), clock_before);
    assert_eq!(get_setting(&conn, "gsv2:g").unwrap(), valid_state);

    // ② 读坏 gsv2：两条旧通道都必须 Err 让事务回滚（fail closed），不得当成 legacy 放行。
    set_setting(&conn, "gsv2:g", "{").unwrap();
    assert!(
        grantless_snapshot().is_err(),
        "无 grant 快照读到损坏 gsv2 必须 Err 回滚"
    );
    assert!(
        legacy_gossip().is_err(),
        "群消息信封读到损坏 gsv2 必须 Err 回滚"
    );
    assert!(group_v2_authority(&conn, "g", "me", &me.ed25519_public_b64()).is_err());
    assert_eq!(roster(), roster_before);
    assert_eq!(name(), "签名群名");
    assert_eq!(title(), "签名群名");
    assert_eq!(get_clock(&conn, "group:g"), clock_before);
    set_setting(&conn, "gsv2:g", &valid_state).unwrap();

    // ③ 缺一份对端自证 ⇒ 保护能力不完整（active=false），但治理权威仍在：两条旧通道仍整笔拒绝。
    clear_peer_v2_attestation(&conn, "peer").unwrap();
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(false)
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true)
    );
    assert!(!grantless_snapshot().unwrap().applied);
    assert!(!legacy_gossip().unwrap().applied);
    assert_eq!(roster(), roster_before);
    assert_eq!(name(), "签名群名");
    assert_eq!(title(), "签名群名");
    assert_eq!(get_clock(&conn, "group:g"), clock_before);
    assert_eq!(get_setting(&conn, "gsv2:g").unwrap(), valid_state);

    // ④ 缺当前群钥（场景 20 失钥现场）同样不回退 legacy：两条旧通道仍整笔拒绝。
    conn.execute("DELETE FROM settings WHERE key = 'gk:g'", [])
        .unwrap();
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(false)
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true)
    );
    assert!(!grantless_snapshot().unwrap().applied);
    assert!(!legacy_gossip().unwrap().applied);
    assert_eq!(roster(), roster_before);
    assert_eq!(name(), "签名群名");
    assert_eq!(title(), "签名群名");
    assert_eq!(get_clock(&conn, "group:g"), clock_before);
    assert_eq!(get_setting(&conn, "gsv2:g").unwrap(), valid_state);

    // ⑤ 群名漂移也不回退 legacy（恢复证明与群钥后只做本地改名，使 state.name != group.name）。
    set_peer_v2_attestation(
        &conn,
        "peer",
        envelope
            .state
            .v2_members
            .iter()
            .find(|a| a.device_id == "peer")
            .unwrap(),
    )
    .unwrap();
    set_setting(&conn, "gk:g", &STANDARD.encode(k1)).unwrap();
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true)
    );
    rename_group(&conn, "g", "本地漂移名").unwrap();
    assert_eq!(
        group_v2_active(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(false)
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "me", &me.ed25519_public_b64()),
        Ok(true)
    );
    assert!(!grantless_snapshot().unwrap().applied);
    assert!(!legacy_gossip().unwrap().applied);
    assert_eq!(roster(), roster_before);
    assert_eq!(name(), "本地漂移名");
    assert_eq!(title(), "本地漂移名");

    // ⑥ 对照：从未接受签名状态的真 legacy 群仍按旧规则应用无 grant 快照与群消息信封。
    let legacy_members: Vec<String> = ["owner", "me", "peer"]
        .into_iter()
        .map(str::to_string)
        .collect();
    create_group(&conn, "legacy", "旧名", "owner", &legacy_members).unwrap();
    add_group_admin(&conn, "legacy", "peer").unwrap();
    conn.execute(
        "INSERT INTO conversations(id, kind, name, unread, updated_at) VALUES('group:legacy', 'group', '旧名', 0, 1)",
        [],
    )
    .unwrap();
    assert_eq!(
        group_v2_authority(&conn, "legacy", "me", &me.ed25519_public_b64()),
        Ok(false)
    );
    let legacy_snapshot = apply_group_key_snapshot(
        &conn,
        "legacy",
        "owner",
        Some(&owner.ed25519_public_b64()),
        "me",
        &me.ed25519_public_b64(),
        "旧版新名",
        &with_newcomer,
        &admins,
        12,
        true,
        Some(&STANDARD.encode([8u8; 32])),
        None,
    )
    .unwrap();
    assert!(
        legacy_snapshot.applied,
        "真 legacy 群仍按旧规则应用无 grant 快照"
    );
    assert_eq!(get_group(&conn, "legacy").unwrap().name, "旧版新名");
    let mut legacy_roster = get_group(&conn, "legacy").unwrap().members;
    legacy_roster.sort();
    assert_eq!(legacy_roster, with_newcomer_sorted);
    let legacy_gossip_out = apply_group_gossip_snapshot(
        &conn,
        "legacy",
        "owner",
        "owner",
        "群消息旧名",
        &with_newcomer,
        false,
        "me",
        &me.ed25519_public_b64(),
    )
    .unwrap();
    assert!(
        legacy_gossip_out.applied,
        "真 legacy 群仍按旧规则应用群消息信封"
    );
    assert_eq!(get_group(&conn, "legacy").unwrap().name, "群消息旧名");
}

/// 已接受签名 v2 状态后，转让群主必须带齐当前每个成员的 v2 自证：
/// 缺一份时 `sign_group_transfer_v2` 必须 Err，调用方按 `?` 回滚事务，`groups.creator`
/// 保持旧群主，已接受的签名状态与转让链都不变；否则会出现「creator 已改、签名状态仍写着
/// 旧主」的死局（新主签不出下一版、旧主也重发不了）。
///
/// 从未接受过 v2 状态的 legacy 群仍允许无自证时的旧版转让；成员证明齐全的 v2 转让照常成功；
/// 读坏 `gsv2:` 必须报错（fail closed），不能当成「没有签名状态」回落 legacy。
///
/// 注意：即使保护能力不完整（缺自证、缺当前群钥或 epoch 不匹配），只要仍有已接受的签名
/// 状态，转让就仍要求补齐所有当前成员的证明；本轮有意不放宽此规则。
#[test]
fn v2_transfer_refuses_missing_member_proof_and_keeps_creator() {
    use crate::e2ee_v2::{sign_group_state, sign_member_v2, GroupStateV2, MEMBER_V2_VERSION};
    let conn = db();
    let owner = crate::crypto::Identity::generate();
    let successor = crate::crypto::Identity::generate();
    let other = crate::crypto::Identity::generate();
    let members: Vec<String> = ["owner", "successor", "other"]
        .into_iter()
        .map(str::to_string)
        .collect();
    create_group(&conn, "g", "旧名", "owner", &members).unwrap();
    add_group_admin(&conn, "g", "successor").unwrap();

    let owner_proof = sign_member_v2(&owner, "owner", MEMBER_V2_VERSION, 0);
    let successor_proof = sign_member_v2(&successor, "successor", MEMBER_V2_VERSION, 0);
    let other_proof = sign_member_v2(&other, "other", MEMBER_V2_VERSION, 0);
    let signed = sign_group_state(
        &owner,
        "owner",
        GroupStateV2 {
            group_id: "g".into(),
            state_version: 1,
            key_epoch: 0,
            name: "签名群名".into(),
            creator: "owner".into(),
            admins: vec!["successor".into()],
            members: members.clone(),
            v2_members: vec![owner_proof, successor_proof.clone(), other_proof.clone()],
            key_wraps: Vec::new(),
            clock: 10,
            invite_batches: Default::default(),
            removals: Default::default(),
        },
    );
    assert_eq!(
        apply_direct_group_state_v2(&conn, &signed, &[], None, "owner", &owner, |_| {}),
        Ok(true)
    );
    set_setting(&conn, "gk-epoch:g", "0").unwrap();
    let accepted_raw = get_setting(&conn, "gsv2:g").unwrap();
    let creator = || get_group(&conn, "g").unwrap().creator;
    let stored = || get_group_state_v2(&conn, "g").unwrap().unwrap();
    let transfer_chain = || group_transfers_v2(&conn, "g").unwrap();
    // 与命令层相同顺序：签发成功才 set_group_creator + commit；Err 时 `?` 让事务回滚。
    let transfer = || -> Result<(), String> {
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        sign_group_transfer_v2(&tx, "g", "owner", &owner, "successor")?;
        set_group_creator(&tx, "g", "successor").map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())
    };

    // ① 当前成员 other 缺 v2 自证（目标 successor 已有）：必须 Err，creator/状态/转让链零变化。
    set_peer_v2_attestation(&conn, "successor", &successor_proof).unwrap();
    assert_eq!(
        group_v2_active(&conn, "g", "owner", &owner.ed25519_public_b64()),
        Ok(false),
        "other 缺自证 ⇒ 实际保护能力不完整"
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "owner", &owner.ed25519_public_b64()),
        Ok(true),
        "缺自证只降保护能力；管理权威仍在已接受签名状态，转让规则不得回退 legacy"
    );
    assert_eq!(
        transfer().unwrap_err(),
        "cannot transfer: incomplete v2 member proofs",
        "缺当前成员 v2 自证时不得静默退回 legacy"
    );
    assert_eq!(
        creator(),
        "owner",
        "转让被拒后 groups.creator 必须保持旧群主"
    );
    assert_eq!(stored(), signed, "被拒的转让不得改动已接受的签名状态");
    assert!(transfer_chain().is_empty(), "被拒的转让不得留下转让证明");
    assert_eq!(
        get_setting(&conn, "gsv2:g").unwrap(),
        accepted_raw,
        "被拒的转让不得回写 gsv2"
    );

    // ② 目标新群主本人也缺自证：同样拒绝（不能只检查非目标成员）。
    clear_peer_v2_attestation(&conn, "successor").unwrap();
    set_peer_v2_attestation(&conn, "other", &other_proof).unwrap();
    assert_eq!(
        group_v2_active(&conn, "g", "owner", &owner.ed25519_public_b64()),
        Ok(false)
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "owner", &owner.ed25519_public_b64()),
        Ok(true)
    );
    assert_eq!(
        transfer().unwrap_err(),
        "cannot transfer: incomplete v2 member proofs"
    );
    assert_eq!(creator(), "owner");
    assert_eq!(stored(), signed);
    assert!(transfer_chain().is_empty());

    // ③ 读坏 gsv2 必须把严格读取错误传出来，不能当作「没有签名状态」回落 legacy 转让。
    set_peer_v2_attestation(&conn, "successor", &successor_proof).unwrap();
    set_setting(&conn, "gsv2:g", "{").unwrap();
    let err = transfer().unwrap_err();
    assert!(
        err.contains("corrupt v2 group state JSON"),
        "读坏已存 gsv2 必须传播解析错误（fail closed），不得回落 legacy：{err}"
    );
    assert_eq!(creator(), "owner", "读坏状态被拒后 creator 不得变化");
    set_setting(&conn, "gsv2:g", &accepted_raw).unwrap();

    // ④ 成员自证齐全：签名状态治理下的转让照常成功，签名状态交给新群主且管理员已移除。
    //    本夹具是 epoch 0（从未安装群钥）⇒ 保护能力仍未就绪（active=false），但治理权威
    //    已由旧群主签出的转让状态交给 successor。
    assert_eq!(
        group_v2_active(&conn, "g", "owner", &owner.ed25519_public_b64()),
        Ok(false),
        "epoch 0 且没有当前群钥 ⇒ 不是完整的 v2 实际保护能力"
    );
    assert_eq!(
        group_v2_authority(&conn, "g", "owner", &owner.ed25519_public_b64()),
        Ok(true),
        "补齐证明后仍由已接受签名状态治理（与保护能力无关）"
    );
    assert_eq!(transfer(), Ok(()));
    assert_eq!(creator(), "successor");
    assert_eq!(
        group_v2_active(&conn, "g", "owner", &owner.ed25519_public_b64()),
        Ok(false)
    );
    assert_eq!(
        group_v2_authority_state(&conn, "g", "owner", &owner.ed25519_public_b64()),
        Ok(Some(("successor".to_string(), 0))),
        "转让后的管理权归签名状态里的新 creator"
    );
    let after = stored();
    assert_eq!(after.issuer, "owner", "转让仍由旧群主签发");
    assert_eq!(after.state.creator, "successor");
    assert!(after.state.admins.is_empty(), "新群主不应留在管理员名单里");
    assert!(after.state.state_version > signed.state.state_version);
    assert_eq!(
        transfer_chain(),
        vec![after.clone()],
        "成功转让应留下本次交接证明"
    );

    // ⑤ 对照：没有 gsv2 的 legacy 群（成员也没有任何已存自证）仍能走旧版转让。
    let legacy_members: Vec<String> = ["legacy-owner", "legacy-successor"]
        .into_iter()
        .map(str::to_string)
        .collect();
    create_group(&conn, "legacy", "旧群", "legacy-owner", &legacy_members).unwrap();
    let legacy_tx = conn.unchecked_transaction().unwrap();
    sign_group_transfer_v2(
        &legacy_tx,
        "legacy",
        "legacy-owner",
        &owner,
        "legacy-successor",
    )
    .expect("无 gsv2 的 legacy 群必须保留旧版转让回退");
    set_group_creator(&legacy_tx, "legacy", "legacy-successor").unwrap();
    legacy_tx.commit().unwrap();
    assert_eq!(
        get_group(&conn, "legacy").unwrap().creator,
        "legacy-successor"
    );
    assert_eq!(
        get_group_state_v2(&conn, "legacy"),
        Ok(None),
        "缺成员自证的 legacy 转让不得伪造签名状态"
    );
}

/// 命令层与存储层共用的纯门控真值表：入参是已接受签名状态的治理权威
/// （`group_v2_authority`），不是实际保护能力。只有真 legacy 群（无签名状态）才继续按
/// legacy manager 放行；有签名权威时非群主（管理员/成员）一律拒绝。
#[test]
fn signed_group_change_is_owner_only_under_v2_authority() {
    assert!(
        signed_group_change_allowed(false, false),
        "真 legacy 群（无签名状态）：管理员仍按既有 manager 权限放行"
    );
    assert!(signed_group_change_allowed(false, true));
    assert!(
        signed_group_change_allowed(true, true),
        "签名权威群主本人的治理流程不受影响"
    );
    assert!(
        !signed_group_change_allowed(true, false),
        "有签名治理权威时管理员（及其它非群主）不得再改群（管理员只是数据）"
    );
}

#[test]
fn gossip_first_membership_keeps_the_declared_creator() {
    let conn = db();
    let members = vec!["owner".to_string(), "me".to_string(), "member".to_string()];
    let outcome = apply_group_gossip_snapshot(
        &conn, "g1", "member", "owner", "群名", &members, false, "me", "me-key",
    )
    .unwrap();
    assert!(outcome.applied);
    let group = get_group(&conn, "g1").unwrap();
    assert_eq!(group.creator, "owner");
    assert_eq!(group.name, "群名");
}

/// 非管理员不能把陌生人加进已知群的成员表。
///
/// 已知群 + 发送者不是管理者时，Gossip 快照仍算合法消息（`applied` 只表示消息继续处理），
/// 但不得写成员表 —— 旧实现即便 `authoritative_members=false` 也会走 `INSERT OR IGNORE`
/// 把 `stranger` 加进来。
#[test]
fn gossip_non_manager_cannot_grow_a_known_groups_member_list() {
    let conn = db();
    let members = vec!["owner".to_string(), "me".to_string(), "member".to_string()];
    create_group(&conn, "g1", "群名", "owner", &members).unwrap();
    let before = get_group(&conn, "g1").unwrap();
    let outcome = apply_group_gossip_snapshot(
        &conn,
        "g1",
        "member",
        "owner",
        "群名",
        &[
            "owner".into(),
            "me".into(),
            "member".into(),
            "stranger".into(),
        ],
        false,
        "me",
        "me-key",
    )
    .unwrap();
    assert!(outcome.applied, "合法 Gossip 消息仍要继续处理");
    let after = get_group(&conn, "g1").unwrap();
    assert_eq!(
        after.members, before.members,
        "非管理员不得改变已知群的成员表"
    );
    assert!(
        !after.members.iter().any(|m| m == "stranger"),
        "陌生人不许被加进已知群：{:?}",
        after.members
    );
}

#[test]
fn gossip_group_snapshot_is_atomic_for_members_and_group_row() {
    let conn = db();
    conn.execute_batch(
        "CREATE TRIGGER block_member_delete BEFORE DELETE ON group_members
         BEGIN SELECT RAISE(ABORT, 'simulated member replace failure'); END;",
    )
    .unwrap();
    let members = vec!["owner".to_string(), "me".to_string()];
    assert!(apply_group_gossip_snapshot(
        &conn, "g1", "owner", "owner", "群名", &members, true, "me", "me-key"
    )
    .is_err());
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM groups"), 0);
    assert_eq!(count(&conn, "SELECT COUNT(*) FROM group_members"), 0);
}

/// 审计 P2 #24：`foreign_keys` 不能只写 `.ok()` —— 读回实际值并让失败进启动通知。
#[test]
fn fresh_database_really_has_foreign_keys_on_and_reports_no_degradation() {
    // 本册不依赖 `migration_tests` 的私有 helper：自己造一份临时路径（同形）。
    let path = std::env::temp_dir().join(format!(
        "gosslan-fk-on-{}-{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let (_conn, notices) = init_with_notices(&path).expect("init fresh db");
    assert!(
        !notices.iter().any(|n| n.contains("DB_FOREIGN_KEYS_OFF")),
        "新库上 foreign_keys 必须真的开着：{notices:?}"
    );
}

// ───────────────────────── 启动期一致性快照（只读） ─────────────────────────

fn insert_conversation(conn: &Connection, id: &str, last_ts: Option<i64>, unread: i64) {
    conn.execute(
        "INSERT INTO conversations(id, kind, name, last_ts, unread, updated_at)
         VALUES(?1, 'single', ?1, ?2, ?3, ?2)",
        params![id, last_ts, unread],
    )
    .unwrap();
}

fn insert_message(
    conn: &Connection,
    msg_id: &str,
    conv_id: &str,
    sender: &str,
    kind: &str,
    ts: i64,
    seq: i64,
) {
    conn.execute(
        "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status)
         VALUES(?1, ?2, ?3, 'me', ?4, 'x', ?5, ?6, 'delivered')",
        params![msg_id, conv_id, sender, kind, ts, seq],
    )
    .unwrap();
}

/// 整表快照：只读校验前后必须逐字节相同（用 `Debug` 保留 NULL 与类型的区别）。
fn table_snapshot(conn: &Connection, table: &str) -> Vec<String> {
    let mut stmt = conn
        .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
        .unwrap();
    let cols = stmt.column_count();
    let mut rows = stmt.query([]).unwrap();
    let mut out = Vec::new();
    while let Some(row) = rows.next().unwrap() {
        let mut vals = Vec::with_capacity(cols);
        for i in 0..cols {
            vals.push(format!("{:?}", row.get_ref(i).unwrap()));
        }
        out.push(vals.join(","));
    }
    out
}

/// 构造几类偏差后：报告必须准确，且 conversations / messages 一行都不许变。
#[test]
fn conversation_consistency_reports_drift_without_touching_rows() {
    let conn = db();
    // 正常：末条 ts 与存储一致；未读 1 小于来信 2（用户已读掉一条）—— 不是偏差。
    insert_conversation(&conn, "ok", Some(300), 1);
    insert_message(&conn, "ok-1", "ok", "peer", "text", 100, 1);
    insert_message(&conn, "ok-2", "ok", "peer", "text", 300, 2);
    // 摘要落后真实末条 500ms。
    insert_conversation(&conn, "stale", Some(100), 0);
    insert_message(&conn, "stale-1", "stale", "peer", "text", 600, 1);
    // 未读 5，但只有 1 条来信能解释 ⇒ 多 4 条。
    insert_conversation(&conn, "unread", Some(800), 5);
    insert_message(&conn, "unread-1", "unread", "peer", "text", 800, 1);
    // 只有自己发的消息，未读应为 0 ⇒ 多 2 条。
    insert_conversation(&conn, "self", Some(900), 2);
    insert_message(&conn, "self-1", "self", "me", "text", 900, 1);
    // 静默事件 / 系统提示不顶会话、不计未读 ⇒ 不应进入上限或末条。
    insert_conversation(&conn, "silent", None, 0);
    insert_message(&conn, "silent-1", "silent", "peer", "reaction", 1000, 1);
    insert_message(&conn, "system-1", "silent", "peer", "system", 1100, 2);

    let convs_before = table_snapshot(&conn, "conversations");
    let msgs_before = table_snapshot(&conn, "messages");

    let report = conversation_consistency(&conn, "me").unwrap();
    assert_eq!(report.checked, 5);
    assert_eq!(
        report.last_ts_drift_conversations, 1,
        "只有 stale 的摘要落后"
    );
    assert_eq!(report.last_ts_max_drift_ms, 500);
    assert_eq!(
        report.unread_drift_conversations, 2,
        "unread 多 4 条、self 多 2 条；静默/系统不产生来信上限"
    );
    assert_eq!(report.unread_max_drift, 4);
    assert_eq!(
        report.drift_conversations, 3,
        "stale + unread + self；ok 与 silent 不算"
    );

    assert_eq!(
        table_snapshot(&conn, "conversations"),
        convs_before,
        "只读校验不许改动 conversations 任何一行"
    );
    assert_eq!(
        table_snapshot(&conn, "messages"),
        msgs_before,
        "只读校验不许改动 messages 任何一行"
    );
    // 再跑一次读数一致（纯函数式；没有隐藏的"跑一次就顺手修了"）。
    assert_eq!(
        conversation_consistency(&conn, "me").unwrap(),
        report,
        "同一份数据上的两次读数必须一致"
    );
}

/// 容忍 Touch 的毫秒级时钟前置；但只有一侧存在仍是偏差（没有可比毫秒差）。
#[test]
fn conversation_consistency_tolerates_touch_skew_but_flags_one_sided_state() {
    let conn = db();
    // Touch 用 now_ms 写 last_ts，可比消息自身的 ts 晚几毫秒。
    insert_conversation(&conn, "skew", Some(102), 0);
    insert_message(&conn, "skew-1", "skew", "peer", "text", 100, 1);
    // 有摘要、但没有任何可当末条的消息（只剩静默事件）。
    insert_conversation(&conn, "orphan-ts", Some(500), 0);
    insert_message(&conn, "orphan-1", "orphan-ts", "peer", "reaction", 600, 1);
    // 有可当末条的消息、摘要却是空。
    insert_conversation(&conn, "missing-ts", None, 0);
    insert_message(&conn, "missing-1", "missing-ts", "peer", "text", 700, 1);

    let report = conversation_consistency(&conn, "me").unwrap();
    assert_eq!(report.checked, 3);
    assert_eq!(
        report.last_ts_drift_conversations, 2,
        "几毫秒的 Touch 前置属于正常；两侧只有一侧存在才要报"
    );
    assert_eq!(
        report.last_ts_max_drift_ms, 0,
        "缺一侧的会话没有可比的时间差，只计入条数"
    );
    assert_eq!(report.unread_drift_conversations, 0);
}

/// 秒级 Touch 偏差（慢库持锁/写盘）不记漂移；但"落后"仍是 0 容差、
/// 超前超过 10s 仍要报——证明放宽的是未来方向的上限，不是把判据关掉。
#[test]
fn conversation_consistency_tolerates_seconds_scale_touch_skew() {
    let conn = db();
    // Touch 比消息 ts 晚 3 秒：慢库写盘/持锁的正常抖动，不记漂移。
    insert_conversation(&conn, "skew-3s", Some(4_000), 0);
    insert_message(&conn, "skew-3s-1", "skew-3s", "peer", "text", 1_000, 1);
    // 超前 11 秒：超出 10s 容忍度，仍按摘要凭空指向未来报漂移。
    insert_conversation(&conn, "future-11s", Some(12_000), 0);
    insert_message(
        &conn,
        "future-11s-1",
        "future-11s",
        "peer",
        "text",
        1_000,
        1,
    );
    // 落后 1ms：摘要没跟上就是漂移，未来方向的容差不适用于这一侧。
    insert_conversation(&conn, "behind-1ms", Some(999), 0);
    insert_message(
        &conn,
        "behind-1ms-1",
        "behind-1ms",
        "peer",
        "text",
        1_000,
        1,
    );

    let convs_before = table_snapshot(&conn, "conversations");
    let msgs_before = table_snapshot(&conn, "messages");

    let report = conversation_consistency(&conn, "me").unwrap();
    assert_eq!(report.checked, 3);
    assert_eq!(
        report.last_ts_drift_conversations, 2,
        "3s 的 Touch 前置属于慢库正常抖动；11s 超前与 1ms 落后仍要报"
    );
    assert_eq!(report.last_ts_max_drift_ms, 11_000);
    assert_eq!(report.unread_drift_conversations, 0);
    assert_eq!(report.drift_conversations, 2);

    assert_eq!(
        table_snapshot(&conn, "conversations"),
        convs_before,
        "只读校验不许改动 conversations 任何一行"
    );
    assert_eq!(
        table_snapshot(&conn, "messages"),
        msgs_before,
        "只读校验不许改动 messages 任何一行"
    );
}

/// 反例自证：实现里一旦出现写库调用，这条就红（只读承诺不靠口头）。
#[test]
fn conversation_consistency_source_has_no_write_statements() {
    let src = include_str!("conversation_consistency.rs");
    for verb in ["UPDATE ", "INSERT ", "DELETE ", "CREATE ", "DROP "] {
        assert!(
            !src.contains(verb),
            "启动期一致性校验只许读，源码里出现了写语句：{verb}"
        );
    }
    assert!(
        !src.contains("conn.execute"),
        "启动期一致性校验只许 prepare/query，不许执行写库"
    );
}

/// 读到的偏差必须真的进那条已有诊断行；删掉任一字段这句话就红。
#[test]
fn boot_line_carries_the_consistency_snapshot_fields() {
    let state = include_str!("../state.rs");
    for field in [
        "conv_check_convs=",
        "conv_check_drift=",
        "conv_check_last_ts_drift=",
        "conv_check_last_ts_max_ms=",
        "conv_check_unread_drift=",
        "conv_check_unread_max=",
    ] {
        assert!(
            state.contains(field),
            "BOOT_DB_STATE 必须带一致性读数：{field}"
        );
    }
    assert!(
        state.contains("db::conversation_consistency(&conn"),
        "读数必须来自 db 的唯一只读实现"
    );
}

/// **WAL 没开成之后的措辞真值表**（§4.0bb 缺口⑤）。
///
/// 原先那一格是 `pragma_update(..FULL).ok()` + 一句「已把 synchronous 提到 FULL」——
/// 设不上时那句通知就是假的，而掉电损坏风险正好落在这里。现在措辞由**读回值**决定：
///   · 读回 2（FULL）⇒ 才允许说"已提到 FULL"；
///   · 其它任何值 ⇒ 必须说"没能提上去、掉电可能损坏"，且不许出现"已提到 FULL"这几个字。
#[test]
fn durability_notice_follows_the_read_back_value() {
    let raised = durability_after_wal_failure("delete", 2).expect("降级分支必有通知");
    assert!(
        raised.contains("code=DB_DURABILITY_DEGRADED")
            && raised.contains("已把 synchronous 提到 FULL"),
        "真到了 FULL 才许这么说：{raised}"
    );
    // 3 = EXTRA 比 FULL 更耐久 ⇒ 也该算「已提上去」（review 指出 `== 2` 会把它误报成失败）。
    let extra = durability_after_wal_failure("delete", 3).expect("降级分支必有通知");
    assert!(
        extra.contains("code=DB_DURABILITY_DEGRADED") && extra.contains("EXTRA"),
        "读回 3=EXTRA 必须算已提上去：{extra}"
    );
    // 读回失败（-1）**不等于**「没提上去」：既不能说假话，也不能凭空断言失败。
    let unknown = durability_after_wal_failure("delete", -1).expect("降级分支必有通知");
    assert!(
        unknown.contains("code=DB_DURABILITY_UNKNOWN")
            && !unknown.contains("没能把 synchronous 提上去"),
        "读不回时不许断言「没提上去」：{unknown}"
    );
    for now in [0, 1] {
        let n = durability_after_wal_failure("delete", now).expect("降级分支必有通知");
        assert!(
            n.contains("code=DB_DURABILITY_NOT_RAISED"),
            "读回 {now} 时必须是 NOT_RAISED：{n}"
        );
        assert!(
            !n.contains("已把 synchronous 提到"),
            "读回 {now} 时不许声称已经提上去了（那正是原来的假话）：{n}"
        );
        assert!(
            n.contains(&format!("synchronous={now}")),
            "通知里要带读回值，排障才知道当时是多少：{n}"
        );
    }
}

/// 保护级别命令的真实库三态（`commands::group_protection_level_blocking`）：
/// - 从未接受签名状态的真 legacy 群 ⇒ `"legacy"`；
/// - 有签名治理权威但当前保护能力不完整（缺当前群钥、缺对端自证、名册/群名/epoch 漂移）
///   ⇒ `"unknown"`，绝不报 `"v2"`（场景 20 失钥现场）；
/// - 签名状态、名册、群钥与当前 epoch、全员自证、当前群钥全部就绪 ⇒ `"v2"`；
/// - `gsv2:` 读坏 ⇒ `Err`（带 `GROUP_PROTECTION_LEVEL_READ_FAILED` 码），不能被说成
///   legacy 或 v2。
///
/// 用户可见的徽标（`GroupMemberPanel.vue`）拿到的就是这里的值；读失败时前端显示
/// 「保护级别未知」，既不冒充 v2，也不断言旧版。
#[test]
fn group_protection_level_reports_legacy_unknown_v2_and_surfaces_read_errors() {
    use crate::e2ee_v2::{
        sign_group_state, sign_member_v2, GroupKeyWrapV2, GroupStateV2, MEMBER_V2_VERSION,
    };
    use crate::error_codes::GROUP_PROTECTION_LEVEL_READ_FAILED;
    use base64::{engine::general_purpose::STANDARD, Engine};
    let conn = db();
    let owner = crate::crypto::Identity::generate();
    let me = crate::crypto::Identity::generate();
    let members: Vec<String> = ["owner", "me"].into_iter().map(str::to_string).collect();
    create_group(&conn, "g", "group", "owner", &members).unwrap();
    let level = || {
        crate::commands::group_protection_level_blocking(&conn, "g", "me", &me.ed25519_public_b64())
    };
    let authority = || group_v2_authority(&conn, "g", "me", &me.ed25519_public_b64());
    let active = || group_v2_active(&conn, "g", "me", &me.ed25519_public_b64());

    // ① 从未接受签名状态的真 legacy 群：只能报 legacy。
    assert_eq!(
        level(),
        Ok("legacy".to_string()),
        "没有 gsv2 的旧版群必须是 legacy"
    );
    assert_eq!(authority(), Ok(false));
    assert_eq!(
        crate::commands::group_protection_level_blocking(&conn, "missing", "me", "me-key"),
        Ok("legacy".to_string()),
        "未知群既无签名权威也无保护能力 ⇒ legacy（面板本身只在 group 存在时渲染）"
    );

    // ② 接受一份带真实群钥（epoch 1、K1、全员 key_wrap）的签名状态。
    //    apply_direct 安装 gk:g 与 gk-epoch:g ⇒ 群钥就绪，但还缺对端自证 ⇒ 保护能力不完整。
    let k1 = [9u8; 32];
    let wrap = |member: &str, public: &str| {
        let aad =
            serde_json::to_vec(&("gosslan/v2/group-key-wrap", "g", 1u64, "owner", member)).unwrap();
        GroupKeyWrapV2 {
            member_id: member.to_string(),
            sealed_key: crate::crypto::wrap_group_v2(public, &aad, &k1).unwrap(),
        }
    };
    let owner_proof = sign_member_v2(&owner, "owner", MEMBER_V2_VERSION, 0);
    let me_proof = sign_member_v2(&me, "me", MEMBER_V2_VERSION, 0);
    let signed = sign_group_state(
        &owner,
        "owner",
        GroupStateV2 {
            group_id: "g".into(),
            state_version: 1,
            key_epoch: 1,
            name: "group".into(),
            creator: "owner".into(),
            admins: vec![],
            members: members.clone(),
            v2_members: vec![owner_proof.clone(), me_proof],
            key_wraps: vec![
                wrap("owner", &owner.x25519_public_b64()),
                wrap("me", &me.x25519_public_b64()),
            ],
            clock: 10,
            invite_batches: Default::default(),
            removals: Default::default(),
        },
    );
    assert_eq!(
        apply_direct_group_state_v2(&conn, &signed, &[], None, "me", &me, |_| {}),
        Ok(true)
    );
    assert_eq!(get_setting(&conn, "gk:g"), Some(STANDARD.encode(k1)));
    assert_eq!(group_key_epoch(&conn, "g").unwrap(), 1);
    assert_eq!(authority(), Ok(true));
    assert_eq!(active(), Ok(false), "缺 owner 对端自证 ⇒ 保护能力不完整");
    assert_eq!(
        level(),
        Ok("unknown".to_string()),
        "有签名治理权威但缺对端自证 ⇒ unknown（既不是真 legacy，更不得报 v2）"
    );

    // ③ 补齐当前其他成员的 v2 自证后，全群才确认 v2。
    set_peer_v2_attestation(&conn, "owner", &owner_proof).unwrap();
    assert_eq!(active(), Ok(true));
    assert_eq!(
        level(),
        Ok("v2".to_string()),
        "全员证明、名册/epoch/当前群钥全吻合才报 v2"
    );

    // ④ 场景 20 严格缺口：缺当前群钥时绝不报 v2 —— 管理权威仍在，保护级别只能是 unknown。
    conn.execute("DELETE FROM settings WHERE key = 'gk:g'", [])
        .unwrap();
    assert_eq!(authority(), Ok(true));
    assert_eq!(active(), Ok(false));
    assert_eq!(
        level(),
        Ok("unknown".to_string()),
        "缺当前群钥时不得报 v2（场景 20）"
    );
    set_setting(&conn, "gk:g", "not-valid-base64-32-bytes").unwrap();
    assert_eq!(
        level(),
        Ok("unknown".to_string()),
        "当前群钥非法时不得报 v2"
    );
    set_setting(&conn, "gk:g", &STANDARD.encode([1u8; 16])).unwrap();
    assert_eq!(
        level(),
        Ok("unknown".to_string()),
        "当前群钥长度不对时不得报 v2"
    );
    set_setting(&conn, "gk:g", &STANDARD.encode(k1)).unwrap();
    assert_eq!(level(), Ok("v2".to_string()));
    // 当前群钥被标记退役 ⇒ 保护能力不完整。
    set_setting(
        &conn,
        &format!(
            "gk-retired:g:{}",
            crate::crypto::sha256_hex(STANDARD.encode(k1).as_bytes())
        ),
        "1",
    )
    .unwrap();
    assert_eq!(
        level(),
        Ok("unknown".to_string()),
        "当前群钥已退役时不得报 v2"
    );
    conn.execute("DELETE FROM settings WHERE key LIKE 'gk-retired:g:%'", [])
        .unwrap();
    assert_eq!(level(), Ok("v2".to_string()));

    // ⑤ 读坏已存状态 ⇒ 带码 Err：前端显示「未知」，既不退回 legacy、更不能报 v2。
    let good = get_setting(&conn, "gsv2:g").unwrap();
    set_setting(&conn, "gsv2:g", "{").unwrap();
    let err = level().expect_err("损坏的 gsv2 必须 Err（fail closed）");
    assert!(
        err.contains(&format!("code={GROUP_PROTECTION_LEVEL_READ_FAILED}")),
        "读取失败必须带 GROUP_PROTECTION_LEVEL_READ_FAILED 码：{err}"
    );
    assert_ne!(err, "v2");
    assert_ne!(err, "legacy");
    set_setting(&conn, "gsv2:g", &good).unwrap();
    assert_eq!(level(), Ok("v2".to_string()));

    // ⑥ 缺对端自证/群名漂移后不再报 v2，也不回落 legacy（仍是 unknown）。
    clear_peer_v2_attestation(&conn, "owner").unwrap();
    assert_eq!(
        level(),
        Ok("unknown".to_string()),
        "对端证明失效后只能报 unknown，不能继续 v2 或改口 legacy"
    );
    set_peer_v2_attestation(&conn, "owner", &owner_proof).unwrap();
    assert_eq!(level(), Ok("v2".to_string()));
    rename_group(&conn, "g", "漂移名").unwrap();
    assert_eq!(authority(), Ok(true));
    assert_eq!(active(), Ok(false));
    assert_eq!(
        level(),
        Ok("unknown".to_string()),
        "群名与签名状态漂移 ⇒ unknown"
    );
}
