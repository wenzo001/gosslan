// 职责边界：`commands/favorites.rs` 里「清除数据」那张**表清单**的覆盖判据。
// 由 `favorites.rs` 末尾 `include!` 拼进 `commands` 模块 ⇒ 本文件的 mod 落在
// `commands::clear_data_gate_tests`（与同形的 `commands/files.rs` + `files_tests.rs` 一致）。
//
// 为什么必须有这一格（审计 B3-F2）：清单是**手写**的，而 schema 在 `db.rs` 里单独长 ——
// 新表一进来就会静默漏清。`group_file_acks` 与 `group_recalled_messages` 就是这么漏的，
// 后者还是一张**只增不减**的 G-Set（`db.rs` 的建表注释原话）⇒ 用户点完「清除数据」，
// 那两个群的账本还跟着这台设备走。
// 判据把两边都从源码现解析；只留一张**有产品口径**的保留名单（对话框里明说那两类不受影响）。
#[cfg(test)]
mod clear_data_gate_tests {
    /// schema 里所有 `CREATE TABLE IF NOT EXISTS <name>`（`db.rs` 是唯一建表处）。
    fn schema_tables(src: &str) -> Vec<String> {
        const NEEDLE: &str = "CREATE TABLE IF NOT EXISTS ";
        src.match_indices(NEEDLE)
            .map(|(i, _)| {
                src[i + NEEDLE.len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect::<String>()
            })
            .filter(|t| !t.is_empty())
            .collect()
    }

    /// 实现里那张清单：`for table in [ … ]` 之间带引号的表名（注释行跳过）。
    fn cleared_tables(src: &str) -> Vec<String> {
        const HEAD: &str = "for table in [";
        let start = src.find(HEAD).expect("清除清单的锚点不见了") + HEAD.len();
        let rest = &src[start..];
        let end = rest.find("] {").expect("清除清单没有收尾");
        rest[..end]
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .filter_map(|l| {
                let t = l.trim().strip_prefix('"')?;
                let name = t.split('"').next()?;
                let ok = !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_');
                ok.then(|| name.to_string())
            })
            .collect()
    }

    /// 按行清除的表（不整表删）：表名 + 那句 SQL 的锚点。少一句就等于整张表没清。
    const PARTIAL: [(&str, &str); 2] = [
        (
            "conversation_clocks",
            "DELETE FROM conversation_clocks WHERE conv_id LIKE 'group:%'",
        ),
        (
            "managed_copies",
            "UPDATE managed_copies SET retired=1",
        ),
    ];

    /// 既没被清除、也不在保留名单里的表（= 清完会残留的表）。
    fn residue(schema: &[String], cleared: &[String], keep: &[&str]) -> Vec<String> {
        let mut left: Vec<String> = schema
            .iter()
            .filter(|t| !keep.contains(&t.as_str()) && !cleared.contains(t))
            .filter(|t| !PARTIAL.iter().any(|(name, _)| name == t))
            .cloned()
            .collect();
        left.sort();
        left
    }

    /// 清除数据必须覆盖 schema 里每一张「聊天数据」表；只有明确保留的才算例外。
    #[test]
    fn clearing_chat_data_covers_every_table_in_the_schema() {
        // 分母是**两处建表点**：`db.rs` 的基础 schema + `content/store.rs` 的内容层
        // （后者与基础 schema 同事务建，但按 `db.rs` 数表时看不见 —— 发版前 review 抓到的
        // `content_transfers` 就是这么漏出清单的）。
        let cleared = cleared_tables(include_str!("favorites.rs"));
        let mut schema = schema_tables(include_str!("../db.rs"));
        let content_tables = schema_tables(include_str!("../content/store.rs"));
        assert!(
            !content_tables.is_empty(),
            "内容层 schema 里一张表都没解析到 ⇒ 提取器或建表形状变了"
        );
        schema.extend(content_tables);
        assert!(
            schema.len() >= 21,
            "只解析到 {} 张表 ⇒ 量具或 schema 形状变了：{schema:?}",
            schema.len()
        );
        // 下限只证明**量具没坏**（没有在空集上恒绿），刻意不卡在实测值上 ——
        // 卡到实测值的话，"清单里漏了一张表"会先报成"锚点变了"，把归因指错。
        assert!(
            cleared.len() >= 15,
            "清单只解析到 {} 张表 ⇒ 锚点变了：{cleared:?}",
            cleared.len()
        );

        // 保留名单是**产品口径**，不是"忘了清"：对话框写着「好友列表 / 设备身份与加密密钥 / 收藏」不受影响。
        // `favorites` 是 2026-10-31 审计 A3 加进来的那一格：收藏是用户显式存下来的内容，
        // 普通「清除数据」不再连带删它（连 `favorites_dir` 里那份副本一起留），
        // 要整份删必须走收藏面板自己的显式操作。
        const KEEP: [&str; 12] = [
            "friends", "settings", "favorites", "personal_records", "favorite_content_refs", "custom_stickers",
            "share_download_events", "share_archive_entries", "share_receipt_outbox", "share_event_tombstones",
            // 内部回收安全账本：隔离中的字节与文件身份不能被“清除数据”一起抹掉，
            // 否则重启后无法补完/还原；清除数据后的收集器会按引用处理受管副本。
            "managed_reclaim", "reclaim_quarantine",
        ];
        let left = residue(&schema, &cleared, &KEEP);
        assert_eq!(
            left,
            Vec::<String>::new(),
            "schema 里这些表既没被清除、也没登记为保留（点完「清除数据」它们还留在库里）：{left:?}"
        );

        // 清单里不许出现 schema 没有的表名：拼错的名字永远删不到行，而上面的覆盖会被假满足。
        let unknown: Vec<&String> = cleared.iter().filter(|t| !schema.contains(t)).collect();
        assert_eq!(
            unknown,
            Vec::<&String>::new(),
            "清单里有 schema 不存在的表名（拼错了？）：{unknown:?}"
        );

        // 正控：覆盖检测器必须会说「缺」—— 合成一张新表，必须被报出来（否则上面那条在空集上恒绿）。
        let mut with_new = schema.clone();
        with_new.push("some_new_table".to_string());
        assert_eq!(
            residue(&with_new, &cleared, &KEEP),
            vec!["some_new_table".to_string()],
            "新加一张表却没进清单时必须被这条判据抓住"
        );
        // 反控：保留名单真的在起作用（把它缩小到只剩 `friends`，其余保留表必须变成缺口，
        // 而不是被默认放过）。分母按当前口径现算：favorites 与 custom_stickers 都是显式保留。
        assert_eq!(
            residue(&schema, &cleared, &["friends"]),
            vec![
                "custom_stickers".to_string(),
                "favorite_content_refs".to_string(),
                "favorites".to_string(),
                "managed_reclaim".to_string(),
                "personal_records".to_string(),
                "reclaim_quarantine".to_string(),
                "settings".to_string(),
                "share_archive_entries".to_string(),
                "share_download_events".to_string(),
                "share_event_tombstones".to_string(),
                "share_receipt_outbox".to_string(),
            ]
        );

        // 按行清除的那几张：它的 SQL 必须真在（`PARTIAL` 只是声明，不在这句里就什么都没清）。
        let src = include_str!("favorites.rs");
        for (table, sql) in PARTIAL {
            assert!(
                src.contains(sql),
                "`{table}` 登记成按行清除，但源码里找不到那句 SQL ⇒ 群删了、它还在"
            );
        }
    }
}

#[cfg(test)]
mod favorite_attachment_tests {
    use super::indirect_cids;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    #[test]
    fn merge_and_card_cids_are_found_without_treating_text_as_attachment() {
        let merge = serde_json::json!({
            "title": "chat",
            "items": [
                {"kind":"image","content": serde_json::json!({"name":"a.png","sha256":A}).to_string()},
                {"kind":"file","content": serde_json::json!({"name":"b.pdf","sha256":B}).to_string()},
                {"kind":"text","content": serde_json::json!({"sha256":A}).to_string()},
            ]
        })
        .to_string();
        assert_eq!(indirect_cids("merge", &merge), vec![A.to_string(), B.to_string()]);

        let todo = serde_json::json!({
            "title":"t",
            "description": A,
            "images":[{"sha256":B,"name":"b.png"},{"not_sha":"x"}]
        })
        .to_string();
        assert_eq!(indirect_cids("todo", &todo), vec![B.to_string()]);
        assert!(indirect_cids("text", &todo).is_empty());
        assert!(indirect_cids("image", &merge).is_empty());
    }

    #[test]
    fn malformed_or_short_cid_values_are_ignored() {
        let bad = serde_json::json!({"sha256":"xyz","cid":A[..63].to_string()}).to_string();
        assert!(indirect_cids("todo", &bad).is_empty());
    }
}

// ---------------- 自聊历史补录：中断恢复 / 失败重试 / 删除不复活（P1-08） ----------------
//
// `archive_self_favorite` 依赖完整 AppState（复制附件、写托管索引），这里不构造 AppState，
// 而是直接驱动它依赖的同一组纯函数：`self_import_pending_ids`（候选筛选）、
// `self_import_cursor` / `self_import_failed`（持久化游标与失败名单）、`db::insert_favorite`
// （幂等落库）+ `db::delete_favorite`（墓碑）。判据是"重启/崩溃后重扫不会漏、不会重、
// 不会把本人删掉的记录复活"。
#[cfg(test)]
mod self_record_import_tests {
    use super::*;
    use crate::state::Favorite;
    use std::collections::HashSet;

    fn mem() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::SCHEMA).unwrap();
        conn
    }

    fn add_self_message(conn: &rusqlite::Connection, msg_id: &str, kind: &str, content: &str) -> i64 {
        conn.execute(
            "INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts)
             VALUES(?1,'me','me','me',?2,?3,1)",
            rusqlite::params![msg_id, kind, content],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    fn add_foreign_message(conn: &rusqlite::Connection, msg_id: &str, conv_id: &str, kind: &str) {
        conn.execute(
            "INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts)
             VALUES(?1,?2,'me','peer',?3,'x',1)",
            rusqlite::params![msg_id, conv_id, kind],
        )
        .unwrap();
    }

    /// 与 `archive_self_favorite` 的文本/代码路径同形：读源消息 → 写 favorites（幂等）。
    fn archive_self_text(conn: &rusqlite::Connection, msg_id: &str) -> bool {
        let source = crate::db::get_favorite_source(conn, msg_id)
            .unwrap()
            .expect("源消息应仍在");
        let f = Favorite {
            id: format!("fav-{msg_id}"),
            msg_id: msg_id.into(),
            conv_id: source.conv_id,
            sender_id: source.sender_id,
            kind: source.kind,
            content: source.content,
            ts: source.ts,
            favorited_at: source.ts,
            media_path: None,
            media_size: 0,
            origin: "self".into(),
            favorited: false,
            available: false,
        };
        crate::db::insert_favorite(conn, &f).unwrap()
    }

    fn pending(
        conn: &rusqlite::Connection,
        after: i64,
        limit: i64,
    ) -> Vec<(i64, String)> {
        self_import_pending_ids(conn, "me", after, i64::MAX, limit).unwrap()
    }

    fn favorite_msg_ids(conn: &rusqlite::Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT msg_id FROM favorites ORDER BY msg_id")
            .unwrap();
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        rows
    }

    /// 中断（崩溃在批次中途、游标未落盘）后重启：从旧游标重扫，已归档的不重复、
    /// 未归档的不跳过；逐批落游标直到清空。
    #[test]
    fn interrupted_backfill_resumes_from_cursor_without_duplicates_or_gaps() {
        let conn = mem();
        let mut msgs = Vec::new();
        for i in 0..7 {
            let m = format!("me-{i}");
            add_self_message(&conn, &m, if i == 3 { "code" } else { "text" }, &format!("给自己 {i}"));
            msgs.push(m);
        }
        // 非补录范围：别的会话、别人发的、静默类型 —— 都不该出现在候选里。
        add_foreign_message(&conn, "other-conv", "peer", "text");
        add_foreign_message(&conn, "self-system", "me", "system");
        add_foreign_message(&conn, "self-reaction", "me", "reaction");

        // 第 1 批（limit=3）：只来得及归档前 2 条就“崩溃”，第 3 条未归档、游标也未保存。
        let first = pending(&conn, 0, 3);
        assert_eq!(
            first.iter().map(|(_, m)| m.as_str()).collect::<Vec<_>>(),
            vec!["me-0", "me-1", "me-2"]
        );
        assert!(archive_self_text(&conn, &first[0].1));
        assert!(archive_self_text(&conn, &first[1].1));
        assert_eq!(self_import_cursor(&conn), 0, "崩溃前游标尚未落盘");
        assert!(self_import_failed(&conn).is_empty());

        // 重启后从旧游标 0 重扫：已归档的 me-0/me-1 不再出现（NOT EXISTS favorites），
        // 未归档的 me-2 是新的 —— 既不重复也不跳过。
        let resumed = pending(&conn, 0, 3);
        assert_eq!(
            resumed.iter().map(|(_, m)| m.as_str()).collect::<Vec<_>>(),
            vec!["me-2", "me-3", "me-4"]
        );

        // 继续按批处理并落游标，直到候选为空。
        let mut cursor = 0i64;
        let mut rounds = 0;
        loop {
            let batch = pending(&conn, cursor, 3);
            if batch.is_empty() {
                break;
            }
            for (row_id, msg_id) in &batch {
                archive_self_text(&conn, msg_id);
                cursor = *row_id;
            }
            crate::db::set_setting(&conn, SELF_IMPORT_CURSOR_KEY, &cursor.to_string()).unwrap();
            rounds += 1;
            assert!(rounds < 20, "游标没有前进，疑似死循环");
        }
        assert_eq!(self_import_cursor(&conn), 7, "游标停在最后一条自聊消息的本地行号");
        let imported = favorite_msg_ids(&conn);
        assert_eq!(imported.len(), 7, "7 条自聊消息各一条记录");
        assert_eq!(imported.iter().collect::<HashSet<_>>().len(), 7, "补录不得重复建条目");
        assert_eq!(
            imported,
            msgs.to_vec(),
            "只收本机自发自收的可收藏消息；别的会话/静默类型不得混入"
        );
        assert!(pending(&conn, 0, 50).is_empty());
    }

    /// 批内某条失败：不能阻塞同批其余条目；游标照常前进，失败项记入持久名单；
    /// 重启重试只补失败项，不重复已成功的。
    #[test]
    fn failed_items_are_persisted_and_retried_without_blocking_the_rest() {
        let conn = mem();
        for i in 0..7 {
            add_self_message(&conn, &format!("me-{i}"), "text", &format!("给自己 {i}"));
        }
        let mut cursor = 0i64;
        let mut failed: Vec<String> = Vec::new();

        // 第 1 批：me-1 归档失败（模拟磁盘满/附件未就绪），其余照常归档并推进游标。
        let batch = pending(&conn, cursor, 3);
        assert_eq!(batch.len(), 3);
        for (row_id, msg_id) in &batch {
            if msg_id == "me-1" {
                failed.push(msg_id.clone());
            } else {
                assert!(archive_self_text(&conn, msg_id));
            }
            cursor = *row_id;
        }
        crate::db::set_setting(&conn, SELF_IMPORT_CURSOR_KEY, &cursor.to_string()).unwrap();
        set_self_import_failed(&conn, &failed).unwrap();

        // 后续批次照常推进（失败项不阻塞后面）。
        loop {
            let batch = pending(&conn, cursor, 3);
            if batch.is_empty() {
                break;
            }
            for (row_id, msg_id) in &batch {
                assert!(archive_self_text(&conn, msg_id));
                cursor = *row_id;
            }
            crate::db::set_setting(&conn, SELF_IMPORT_CURSOR_KEY, &cursor.to_string()).unwrap();
        }
        assert_eq!(favorite_msg_ids(&conn).len(), 6, "除失败项外 6 条已收录");
        assert_eq!(self_import_failed(&conn), vec!["me-1".to_string()], "失败名单落盘");
        let left = pending(&conn, 0, 50);
        assert_eq!(
            left.iter().map(|(_, m)| m.as_str()).collect::<Vec<_>>(),
            vec!["me-1"],
            "已成功的不会因失败项重试而重扫，只有失败项仍在候选中"
        );

        // 重启后的重试：只补失败项，成功后清空失败名单。
        let mut still_failed: Vec<String> = Vec::new();
        for id in self_import_failed(&conn) {
            if !archive_self_text(&conn, &id) {
                still_failed.push(id);
            }
        }
        set_self_import_failed(&conn, &still_failed).unwrap();
        assert!(still_failed.is_empty(), "重试应全部成功");
        assert!(self_import_failed(&conn).is_empty());
        assert_eq!(favorite_msg_ids(&conn).len(), 7);
        assert!(pending(&conn, 0, 50).is_empty());

        // 失败名单 / 游标的坏值按安全缺省恢复，不中断补录。
        crate::db::set_setting(&conn, SELF_IMPORT_CURSOR_KEY, "not-a-number").unwrap();
        crate::db::set_setting(&conn, SELF_IMPORT_FAILED_KEY, "{bad json").unwrap();
        assert_eq!(self_import_cursor(&conn), 0);
        assert!(self_import_failed(&conn).is_empty());
    }

    /// 本人显式删除的记录（墓碑 removed=1）不得被重扫复活；删除后重新收藏是用户显式动作
    /// （走 add_favorite/insert_favorite 清墓碑），不由补录承担。
    #[test]
    fn removed_records_do_not_resurrect_on_rescan() {
        let conn = mem();
        add_self_message(&conn, "me-0", "text", "要删的");
        add_self_message(&conn, "me-1", "text", "保留的");
        assert!(archive_self_text(&conn, "me-0"));
        assert!(archive_self_text(&conn, "me-1"));
        let removed = crate::db::delete_favorite(&conn, "fav-me-0")
            .unwrap()
            .expect("应返回被删记录");
        assert_eq!(removed.msg_id, "me-0");

        // 重扫：me-0 不在候选中（墓碑排除），me-1 已有记录。
        assert!(pending(&conn, 0, 50).is_empty(), "已删除记录不得被补录重扫复活");
        // 再跑一整轮补录（等价于重启/再次打开面板）后仍只有 me-1。
        for (_, msg_id) in pending(&conn, 0, 50) {
            archive_self_text(&conn, &msg_id);
        }
        assert_eq!(favorite_msg_ids(&conn), vec!["me-1".to_string()]);
        let tombstone: i64 = conn
            .query_row(
                "SELECT removed FROM personal_records WHERE msg_id='me-0'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(tombstone, 1, "删除标记保留，防止下次扫描复活");

        // 对照（正控）：用户显式重新收藏同一条（insert_favorite 清墓碑）后，记录恢复且只有一条。
        assert!(archive_self_text(&conn, "me-0"), "显式重新收藏应能恢复记录");
        assert_eq!(
            favorite_msg_ids(&conn),
            vec!["me-0".to_string(), "me-1".to_string()]
        );
    }
}
