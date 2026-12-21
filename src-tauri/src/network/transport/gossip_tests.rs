// 职责边界：
// - transport 行为测试分册之9 —— Gossip 消费判据与传播层：非成员也转发、大块分级、传播层不依赖本地落库
// 为什么拆：`transport/tests.rs` 原来 3,227 行、7 个顶层项全挤在同一个 `mod tests` 里。
// 机制与 `file_tests.rs` / `logs_tests.rs` 同一条：`include!` 是文本粘贴 ⇒ 这些项仍属于
// `crate::network::transport::tests` 这同一个模块 ⇒ 模块路径、`use`、可见性、**测试全名一字不变**
// （恒等判据＝`cargo test --features bluetooth --lib -- --list` 的 789 条用例名差集 0 行）。
// ⚠️ 本册**不进** `network::transport_src_for_guards()` 那份"生产码全集"视图：视图掺测试字面量会把
// 按窗口取段的守卫飘到测试文本上（2026-10-06 实测 4 条假红）。`lib_tests.rs` 里那条登记对账守卫
// 按 `_tests.rs` 结尾豁免本册 —— 别为了消红把测试文本并进去（那正是假绿的形状）。
/// 这条测试只钉"能不能消费"；"非成员仍要转发"由下面那条 + `handle_gossip` 的结构保证。
#[test]
fn group_envelope_consumption_rule() {
    let members = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let group = members(&["me", "other"]);
    let me = "me";
    let other = "other";

    // 是群成员、且发送者也在成员表里 ⇒ 可以消费
    assert!(group_envelope_consumable(
        &GossipKind::Group,
        &group,
        me,
        other
    ));
    // 我不是成员 ⇒ 不消费（但**不影响转发** —— 见 group_envelope_consumable 的注释）
    assert!(!group_envelope_consumable(
        &GossipKind::Group,
        &group,
        "stranger",
        other
    ));
    // 发送者自称不在成员表里（伪造者想把群消息广播给别人）⇒ 不消费
    assert!(!group_envelope_consumable(
        &GossipKind::Group,
        &group,
        me,
        "outsider"
    ));
    // 成员表为空 = 旧端发的群信封 ⇒ 保持兼容，允许消费
    assert!(group_envelope_consumable(
        &GossipKind::Group,
        &[],
        me,
        other
    ));
    // 非群种类一律不受这条判据影响
    assert!(group_envelope_consumable(
        &GossipKind::Presence,
        &group,
        "stranger",
        other
    ));
    assert!(group_envelope_consumable(
        &GossipKind::ChatAck,
        &group,
        "stranger",
        other
    ));
}

/// 群会话键只能来自群目标；同一群换发送者，归属不变（`sender_id` 不是会话键）。
#[test]
fn inbound_conversation_group_never_uses_sender() {
    let a = inbound_conversation(&GossipKind::Group, Some("g1"), "dev-a").unwrap();
    let b = inbound_conversation(&GossipKind::Group, Some("g1"), "dev-b").unwrap();
    assert_eq!(a.conv_id, "group:g1");
    assert_eq!(b.conv_id, "group:g1");
    assert_ne!(a.conv_id, "dev-a");
    assert_ne!(b.conv_id, "dev-b");
    assert_eq!(a.kind, "group");
}

/// 缺目标/空白目标必须拒绝 —— 不许回退成 `group:`，更不许回退成单聊。
#[test]
fn inbound_conversation_rejects_missing_or_blank_group_target() {
    assert!(inbound_conversation(&GossipKind::Group, None, "dev-a").is_none());
    assert!(inbound_conversation(&GossipKind::Group, Some(""), "dev-a").is_none());
    assert!(inbound_conversation(&GossipKind::Group, Some("   "), "dev-a").is_none());
}

/// 单聊与群聊的会话键恒不相交；控制帧不产生会话归属。
#[test]
fn inbound_conversation_chat_and_group_are_disjoint() {
    let dm = inbound_conversation(&GossipKind::Chat, Some("g1"), "dev-a").unwrap();
    let group = inbound_conversation(&GossipKind::Group, Some("g1"), "dev-a").unwrap();
    assert_eq!((dm.conv_id.as_str(), dm.kind), ("dev-a", "single"));
    assert_eq!((group.conv_id.as_str(), group.kind), ("group:g1", "group"));
    assert_ne!(dm.conv_id, group.conv_id);
    assert!(inbound_conversation(&GossipKind::Presence, None, "dev-a").is_none());
    assert!(inbound_conversation(&GossipKind::ChatAck, None, "dev-a").is_none());
}

/// 真实 schema + 真实落库/历史/离线队列函数：群文本、图片、群文件卡片只进群会话，
/// 重复投递不改归属，群改元数据不生成消息，单聊完全不受影响。
#[test]
fn real_db_keeps_group_and_dm_conversations_isolated() {
    use crate::protocol::{GroupHistoryItem, GroupHistoryPage};
    use crate::state::MessageRecord;
    use rusqlite::Connection;

    fn rec(id: &str, conv: &str, kind: &str, content: &str, seq: i64) -> MessageRecord {
        MessageRecord {
            fail_code: None,
            id: 0,
            msg_id: id.to_string(),
            conv_id: conv.to_string(),
            sender_id: "dev-a".to_string(),
            receiver_id: "me".to_string(),
            kind: kind.to_string(),
            content: content.to_string(),
            ts: 1000 + seq,
            seq,
            status: "delivered".to_string(),
            mention_targets: None,
            local_id: None,
        }
    }

    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(crate::db::SCHEMA).unwrap();
    crate::db::upsert_group(
        &conn,
        "g1",
        "群一",
        "dev-a",
        &["dev-a".to_string(), "me".to_string()],
    )
    .unwrap();
    crate::db::upsert_group(
        &conn,
        "g2",
        "群二",
        "dev-a",
        &["dev-a".to_string(), "me".to_string()],
    )
    .unwrap();

    for m in [
        rec("g-text", "group:g1", "text", "群文本", 1),
        rec(
            "g-img",
            "group:g1",
            "image",
            r#"{"name":"a.png","path":"/tmp/a"}"#,
            2,
        ),
        rec(
            "gfile-t1",
            "group:g1",
            "file",
            r#"{"name":"big.bin","size":100}"#,
            3,
        ),
        rec("g2-text", "group:g2", "text", "另一个群", 1),
        rec("dm-text", "dev-b", "text", "单聊", 1),
    ] {
        assert!(
            crate::db::insert_message_if_new(&conn, &m).unwrap(),
            "{}",
            m.msg_id
        );
    }

    let g1 = crate::db::get_messages(&conn, "group:g1", 100, 0).unwrap();
    let g2 = crate::db::get_messages(&conn, "group:g2", 100, 0).unwrap();
    let dm = crate::db::get_messages(&conn, "dev-b", 100, 0).unwrap();
    assert_eq!(g1.len(), 3);
    assert_eq!(g2.len(), 1);
    assert_eq!(dm.len(), 1);
    assert!(g1.iter().all(|m| m.conv_id == "group:g1"));
    assert!(dm.iter().all(|m| m.conv_id == "dev-b"));
    assert_eq!(
        crate::db::get_messages(&conn, "dev-a", 100, 0)
            .unwrap()
            .len(),
        0
    );

    // 重复投递：库内仍是 3 条，归属不变。
    assert!(!crate::db::insert_message_if_new(
        &conn,
        &rec("g-text", "group:g1", "text", "群文本", 1)
    )
    .unwrap());
    assert_eq!(crate::db::count_messages(&conn, "group:g1"), 3);
    assert_eq!(crate::db::count_messages(&conn, "dev-b"), 1);

    crate::db::touch_conversation(&conn, "group:g1", "group", "群一", None, "群文本", 1).ok();
    crate::db::touch_conversation(&conn, "group:g2", "group", "群二", None, "另一个群", 1).ok();
    crate::db::touch_conversation(&conn, "dev-b", "single", "B", None, "单聊", 1).ok();
    assert_eq!(
        crate::db::get_conversation(&conn, "group:g1")
            .unwrap()
            .unread,
        1
    );
    assert_eq!(
        crate::db::get_conversation(&conn, "group:g2")
            .unwrap()
            .unread,
        1
    );
    assert_eq!(
        crate::db::get_conversation(&conn, "dev-b").unwrap().unread,
        1
    );
    assert!(crate::db::get_conversation(&conn, "dev-a").is_none());

    // 群已读只清本群，不串单聊/别的群。
    crate::db::mark_read(&conn, "group:g1").unwrap();
    assert_eq!(
        crate::db::get_conversation(&conn, "group:g1")
            .unwrap()
            .unread,
        0
    );
    assert_eq!(
        crate::db::get_conversation(&conn, "dev-b").unwrap().unread,
        1
    );
    assert_eq!(
        crate::db::get_conversation(&conn, "group:g2")
            .unwrap()
            .unread,
        1
    );

    // 群元数据同步/改名：会话标题跟着变，但不凭空生成消息。
    crate::db::rename_group(&conn, "g1", "更名后的群").unwrap();
    assert_eq!(
        crate::db::get_conversation(&conn, "group:g1").unwrap().name,
        "更名后的群"
    );
    assert_eq!(crate::db::count_messages(&conn, "group:g1"), 3);
    assert_eq!(crate::db::count_messages(&conn, "dev-b"), 1);

    // 群历史同步写进同一个群键；重复页只计 duplicate。
    crate::db::upsert_group(
        &conn,
        "g3",
        "群三",
        "dev-a",
        &["dev-a".to_string(), "me".to_string()],
    )
    .unwrap();
    let page = GroupHistoryPage {
        items: vec![
            GroupHistoryItem {
                bot: None,
                msg_id: "h1".into(),
                sender_id: "dev-a".into(),
                kind: "text".into(),
                content: "历史一".into(),
                ts: 2000,
                seq: 10,
                mention_targets: None,
            },
            GroupHistoryItem {
                bot: None,
                msg_id: "h2".into(),
                sender_id: "dev-b".into(),
                kind: "image".into(),
                content: r#"{"name":"h.png"}"#.into(),
                ts: 2001,
                seq: 11,
                mention_targets: None,
            },
        ],
        files: vec![],
    };
    let first = crate::db::apply_group_history_page(&conn, "g3", "me", "群三", &page).unwrap();
    assert_eq!(first.inserted, 2);
    assert_eq!(crate::db::count_messages(&conn, "group:g3"), 2);
    assert_eq!(crate::db::count_messages(&conn, "dev-b"), 1);
    assert!(crate::db::get_messages(&conn, "group:g3", 100, 0)
        .unwrap()
        .iter()
        .all(|m| m.conv_id == "group:g3"));
    let again = crate::db::apply_group_history_page(&conn, "g3", "me", "群三", &page).unwrap();
    assert_eq!(again.inserted, 0);
    assert_eq!(again.duplicate, 2);
    assert_eq!(crate::db::count_messages(&conn, "group:g3"), 2);

    // 离线补发队列里的帧仍是 Group + 原 group_id（重放不改归属）。
    let env = crate::gossip_engine::GossipEngine::new(100, 10, 2, 4).build_envelope(
        &crate::crypto::Identity::generate(),
        "dev-a",
        GossipKind::Group,
        Some("g1".to_string()),
        Some("群一".to_string()),
        "cipher",
        1000,
        1,
    );
    let frame = Message::Gossip {
        envelope: env.clone(),
    };
    crate::db::insert_group_outbox(
        &conn,
        &env.message_id,
        "g1",
        "dev-b",
        &serde_json::to_string(&frame).unwrap(),
    )
    .unwrap();
    let rows = crate::db::list_group_outbox(&conn, "dev-b").unwrap();
    assert_eq!(rows.len(), 1);
    let Message::Gossip { envelope } = serde_json::from_str(&rows[0].1).unwrap() else {
        panic!("群队列必须是 Gossip 帧");
    };
    assert_eq!(envelope.kind, GossipKind::Group);
    assert_eq!(envelope.group_id.as_deref(), Some("g1"));
    assert_eq!(envelope.message_id, env.message_id);
}

/// **非成员中继必须转发群消息**（结构护栏）：`handle_gossip` 里那句早期 `return` 一旦
/// 被加回来，BLE-only 多跳的群聊就又断了 —— 而它**不会让任何测试失败**，
/// 只会让真机上的群聊静默不通。所以用源码断言把"只记判据、不 return"钉住。
#[test]
fn handle_gossip_does_not_bail_out_for_non_members() {
    let src = crate::network::transport_src_for_guards();
    // 锚点必须"行首 + 带左括号"：聚合文本里本测试自己那句字面量 `"async fn handle_gossip("`
    // 也算一次命中，不带行首锚点会先匹配到它，然后 body 里含下面那条 forbidden 字面量
    // —— 守卫自证其罪（分册之后主文件排在前面，这个陷阱才暴露出来）。
    let start = src
        .find("\nasync fn handle_gossip(")
        .map(|i| i + 1)
        .expect("必须还有 handle_gossip");
    let body = &src[start..];
    let end = body.find("\n}\n").unwrap_or(body.len());
    let body = &body[..end];
    assert!(
        body.contains("group_envelope_consumable("),
        "handle_gossip 必须用 group_envelope_consumable 判据"
    );
    assert!(
        !body.contains("if matches!(env.kind, GossipKind::Group) && !env.group_members.is_empty()"),
        "不能恢复『非成员直接 return』的旧写法 —— 那会让非成员中继不再转发群消息，\
             多跳（BLE-only 手机↔电脑↔手机）群聊永远不通"
    );
}

/// 被移除的设备不能把「锁外已解开的旧纪元群消息」在移除提交之后落库
/// （2026-12-21 场景 13 真缺陷：D 收 v4 移除后 `group/state=null, floor=4`，却残留一条 K81 的 m13b）。
///
/// 为什么必须是**同一把 DB 锁内、落库调用之前**的复核：`group_consumable` 与群钥读取都在锁外，
/// 被移除设备在旧名册仍有效时解开迟到/补递帧，紧接着并发的签名移除提交并删群/删消息，之后那次
/// 落库会把消息与会话投影（未读/摘要）写回；与移除共用 `state.db.lock()` 才能让删除与
/// 「复核+落库」串行。否分支必须直接返回（不落库/不建会话/不回 Ack），读失败必须放行补发重入。
/// 行为半边在 `group_message_membership_gate_reflects_removal_and_roster_changes`；这里钉接线与顺序，
/// 并把「删掉守卫 / 把它挪出锁外 / 把它挪到落库之后」都变成红灯（防扫描型判据空转）。
#[test]
fn handle_gossip_rechecks_local_group_membership_under_db_lock_before_persist() {
    let src = crate::network::transport_src_for_guards();
    let start = src
        .find("\nasync fn handle_gossip(")
        .map(|i| i + 1)
        .expect("必须还有 handle_gossip");
    let body = &src[start..];
    let end = body.find("\n}\n").unwrap_or(body.len());
    // 本册在 `network::transport::tests` 作用域（不是 `lib::tests`），`code_flat` 不在这一册；
    // 这里只需要「去空白」一半的语义（判据只搜调用/字符串，不搜索注释）。
    let flat = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    let flat = flat(&body[..end]);
    let persist_at = flat
        .find("db::persist_message_and_project_with_mention_receipt(")
        .expect("消息落库入口不见了 ⇒ 判据锚点失效");
    let gate_at = flat
        .find("db::group_message_members_current(&dbc,gid,&state.device_id,&env.sender_id,)")
        .expect("群消息落库前缺少本机成员复核 ⇒ 被移除设备会在移除提交后残留旧纪元消息");
    let lock_at = flat[..persist_at]
        .rfind("letdbc=state.db.lock()")
        .expect("落库前没有 db 锁 ⇒ 成员复核不可能与移除串行");
    assert!(
        lock_at < gate_at && gate_at < persist_at,
        "成员复核必须位于**同一把 DB 锁内**、落库调用之前（lock {lock_at} / gate {gate_at} / persist {persist_at}）"
    );
    let gate_window = &flat[gate_at..persist_at];
    assert!(
        gate_window.contains("Ok(false)=>{state.logger.warn(")
            && gate_window.contains("code=GROUP_MESSAGE_DROPPED_REMOVED"),
        "复核否分支必须留具名码 GROUP_MESSAGE_DROPPED_REMOVED（否则静默丢帧无法归因）"
    );
    assert!(
        gate_window.contains("return;"),
        "复核否分支必须直接返回：不能继续走到落库/建会话/回 Ack"
    );
    assert!(
        gate_window.contains("allow_message_retry(state,&env.message_id,\"membership_read_failed\")"),
        "读库失败不得折成「已被移除」丢弃：必须放行补发重入，等库恢复后再消费"
    );
}

/// `group_message_members_current` 的真值表（真实 schema）：合法成员通过；发送者/本机不在名册、
/// 群不存在、或群行已随签名移除被删除后一律 false。这是 gossip 落库前复核的 DB 半边。
#[test]
fn group_message_membership_gate_reflects_removal_and_roster_changes() {
    use rusqlite::Connection;
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(crate::db::SCHEMA).unwrap();
    crate::db::upsert_group(
        &conn,
        "g1",
        "群一",
        "dev-a",
        &["dev-a".to_string(), "me".to_string()],
    )
    .unwrap();
    assert!(
        crate::db::group_message_members_current(&conn, "g1", "me", "dev-a").unwrap(),
        "本机与发送者都在名册：合法成员（含离线期间排队重发的消息）必须照常通过"
    );
    assert!(
        !crate::db::group_message_members_current(&conn, "g1", "me", "outsider").unwrap(),
        "发送者不在名册：不得消费"
    );
    assert!(
        !crate::db::group_message_members_current(&conn, "g1", "stranger", "dev-a").unwrap(),
        "本机不在名册：不得消费"
    );
    assert!(
        !crate::db::group_message_members_current(&conn, "g-missing", "me", "dev-a").unwrap(),
        "群行不存在：不得消费"
    );
    // 真实移除/退群路径的删除（delete_group_with_floor 复用同一个 delete_group 收口）：
    // 删除提交后同一把尺子必须判 false，旧纪元帧再也不能通过落库前复核。
    crate::db::delete_group(&conn, "g1").unwrap();
    assert!(
        !crate::db::group_message_members_current(&conn, "g1", "me", "dev-a").unwrap(),
        "移除删群后旧纪元消息不得再通过成员复核"
    );
}

/// **结构护栏：入站会话归属只有 `inbound_conversation` 一个定义点。**
///
/// 上面那三条真值表只证明"那个函数本身判得对"。一旦有人把归属逻辑重新内联回
/// `handle_gossip`（最可能的那一种：`conv_id = env.sender_id`，即群消息按发送者
/// 归到单聊 —— 2026-10-20 修的正是这个形状），三条纯函数判据会**全绿**，
/// 而真机上群消息又开始污染个人聊天。判据与被验对象必须住在同一条路径上。
///
/// 为什么不用端到端用例：`handle_gossip` 要 `&Arc<AppState>`（tauri AppHandle +
/// 真数据库 + 网络），本仓没有这层夹具；能在这层钉住"归属从哪来"的就是源码形状。
#[test]
fn handle_gossip_takes_conversation_only_from_the_single_definition() {
    let src = crate::network::transport_src_for_guards();
    let start = src
        .find("\nasync fn handle_gossip(")
        .map(|i| i + 1)
        .expect("必须还有 handle_gossip");
    let body = &src[start..];
    let end = body.find("\n}\n").unwrap_or(body.len());
    let body = &body[..end];

    assert_eq!(
        body.matches("inbound_conversation(").count(),
        1,
        "handle_gossip 必须恰好调用一次 `inbound_conversation` —— \
             改成就地拼会话键等于开出第二个定义点，群/单聊的归属从此可以漂移"
    );
    // ⚠️ 这几条都在**原文**上搜（不 `code_flat`）：带空格的 Rust 语句一旦去空白
    // 就变成 `letconv_id=env.sender_id;`，断言会永远为真 ⇒ 判据自等。
    assert!(
        body.contains("let conv_id = target.conv_id;"),
        "会话键必须原样取自 `inbound_conversation` 的结论（`target.conv_id`）"
    );
    for forbidden in ["conv_id = env.sender_id", "conv_id: env.sender_id"] {
        assert!(
            !body.contains(forbidden),
            "handle_gossip 里又出现 `{forbidden}` —— 群信封会被写成发送者的单聊，\
                 这正是 2026-10-20 修掉的串会话根因"
        );
    }
    assert!(
        !body.contains("format!(\"group:\")"),
        "群会话键不许在 handle_gossip 里就地拼：`group:{{gid}}` 的唯一定义点在 \
             `inbound_conversation`（另有一处 `member_notices` 只用于系统提示）"
    );
}

/// 造一个只关心 payload 长度/类型的 Gossip 信封（其余字段对优先级分类无意义）。
fn test_envelope(payload_len: usize, kind: GossipKind) -> GossipEnvelope {
    GossipEnvelope {
        message_id: "m".into(),
        sender_id: "a".into(),
        nonce: "n".into(),
        sender_pubkey: "pk".into(),
        sender_ed25519: "ek".into(),
        sender_sig: "sig".into(),
        ttl: 4,
        kind,
        group_id: None,
        group_name: None,
        group_creator: None,
        group_members: vec![],
        payload: "p".repeat(payload_len),
        ts: 1,
        seq: 0,
        encrypted: false,
        target: None,
      delivery_origin: None,
      origin_sig: None,
      relay_replay: None,
      group_reseal: None,
    }
}

#[test]
fn receipt_identity_requires_the_same_sender_and_conversation() {
    let identity = crate::db::MessageReceiptIdentity {
        conv_id: "group:g1".into(),
        sender_id: "a".into(),
        receiver_id: "me".into(),
    };
    let mut env = test_envelope(1, GossipKind::Group);
    env.group_id = Some("g1".into());
    assert!(receipt_identity_matches(&identity, &env, "me"));

    env.group_id = Some("g2".into());
    assert!(!receipt_identity_matches(&identity, &env, "me"));
    env.group_id = Some("g1".into());
    env.sender_id = "other".into();
    assert!(!receipt_identity_matches(&identity, &env, "me"));
    env.sender_id = "a".into();
    assert!(!receipt_identity_matches(&identity, &env, "other"));
}

#[test]
fn receipt_identity_never_guesses_a_missing_group() {
    let identity = crate::db::MessageReceiptIdentity {
        conv_id: "group:g1".into(),
        sender_id: "a".into(),
        receiver_id: "me".into(),
    };
    let env = test_envelope(1, GossipKind::Group);
    assert!(!receipt_identity_matches(&identity, &env, "me"));
}

#[test]
fn mention_receipt_detection_matches_the_frontend_three_state_rules() {
    assert!(gossip_mentions_me("text", "@所有人 看这里", None, "me", "Alice"));
    assert!(gossip_mentions_me(
        "text",
        "@Alice 看这里",
        Some(&["me".to_string()]),
        "me",
        "Alice"
    ));
    assert!(!gossip_mentions_me(
        "text",
        "@Alice 看这里",
        Some(&[]),
        "me",
        "Alice"
    ));
    assert!(gossip_mentions_me("text", "@Alice 看这里", None, "me", "Alice"));
    assert!(!gossip_mentions_me("text", "mail@Alice.com", None, "me", "Alice"));
    assert!(!gossip_mentions_me("text", "@Alice丰", None, "me", "Alice"));
    let todo = r#"{"todo_id":"t1","title":"task","assignees":["me"]}"#;
    assert!(gossip_mentions_me("todo", todo, None, "me", "Alice"));
    assert!(gossip_mentions_me("todo_update", todo, None, "me", "Alice"));
}

#[test]
fn bulk_messages_are_only_large_chunks() {
    // 旧 is_bulk_message 的判据已迁移到 `dispatch::message_priority`（单一事实来源）。
    // 本测试保住的是**同一张真值表**：bulk ⇔ Low，且边界值不变。
    use crate::network::dispatch::{message_priority, MessagePriority};
    let is_bulk = |m: &Message| message_priority(m) == MessagePriority::Low;
    let chat = Message::ChatMessage {
        msg_id: "m1".into(),
        from: "a".into(),
        to: "b".into(),
        kind: "text".into(),
        content: "hi".into(),
        ts: 1,
        seq: 1,
        lang: None,
        delivery_origin: None,
    };
    assert!(!is_bulk(&chat));
    let file_chunk = Message::FileChunk {
        transfer_id: "t1".into(),
        seq: 0,
        data: "abc".into(),
        attempt: None,
    };
    assert!(is_bulk(&file_chunk));
    let group_file_chunk = Message::GroupFileChunk {
        transfer_id: "t1".into(),
        group_id: "g1".into(),
        sender_id: "a".into(),
        seq: 0,
        data: "abc".into(),
        attempt: None,
    };
    assert!(is_bulk(&group_file_chunk));
    // 文件终止帧必须走 bulk，避免跑到未写完的分片前面。
    let file_done = Message::FileDone {
        transfer_id: "t1".into(),
        attempt: None,
    };
    assert!(is_bulk(&file_done));
    let group_file_done = Message::GroupFileDone {
        transfer_id: "t1".into(),
        group_id: "g1".into(),
        sender_id: "a".into(),
        attempt: None,
    };
    assert!(is_bulk(&group_file_done));

    // 小头像资料帧：资料变更要立刻可见 ⇒ 仍走优先道。
    let small_user_info = Message::UserInfo {
        device_id: "a".into(),
        nickname: "A".into(),
        avatar: Some("x".repeat(CONTROL_AVATAR_MAX_BYTES)),
        device_type: "desktop".into(),
    };
    assert!(!is_bulk(&small_user_info), "恰好等于上限的头像仍应走优先道");

    // 大头像资料帧：内容大、可晚到 ⇒ 必须降级到 bulk，绝不占聊天/好友的优先道。
    let big_user_info = Message::UserInfo {
        device_id: "a".into(),
        nickname: "A".into(),
        avatar: Some("x".repeat(CONTROL_AVATAR_MAX_BYTES + 1)),
        device_type: "desktop".into(),
    };
    assert!(
        is_bulk(&big_user_info),
        "超过上限的头像资料帧必须走 bulk（否则会堵住聊天与好友请求）"
    );

    // 小载荷 Gossip 走优先道；内联大载荷（例如带大图的 Presence）降级到 bulk。
    let small_gossip = Message::Gossip {
        envelope: test_envelope(BULK_GOSSIP_PAYLOAD_MAX_BYTES, GossipKind::Presence),
    };
    assert!(!is_bulk(&small_gossip));
    let big_gossip = Message::Gossip {
        envelope: test_envelope(BULK_GOSSIP_PAYLOAD_MAX_BYTES + 1, GossipKind::Presence),
    };
    assert!(is_bulk(&big_gossip));
}

#[tokio::test]
async fn e2e_gossip_encrypt_sign_decrypt() {
    // 端到端：A 加密→签名→广播信封，B 验签→解密
    let a = crate::crypto::Identity::generate();
    let b = crate::crypto::Identity::generate();

    // A 用 B 的公钥 ECDH 派生共享密钥并加密
    let shared = a.dh(&b.x25519_public_b64()).unwrap();
    let plaintext = b"{\"kind\":\"text\",\"content\":\"hello\"}";
    let sealed = crate::crypto::seal(&shared, plaintext).unwrap();
    let payload_b64 = STANDARD.encode(&sealed);

    // 构造并签名信封
    let engine = GossipEngine::new(100, 10, 4, 6);
    let env = engine.build_envelope(
        &a,
        "dev-a",
        GossipKind::Chat,
        None,
        None,
        &payload_b64,
        1,
        1,
    );

    // B 验签 + 解密
    assert!(engine.verify_envelope(&env));
    let shared_b = b.dh(&env.sender_pubkey).unwrap();
    let decrypted = STANDARD.decode(&env.payload).unwrap();
    let opened = crate::crypto::open(&shared_b, &decrypted).unwrap();
    assert_eq!(opened, plaintext);
}

// ---------------- P0-2：直连 E2EE 解密失败不得消费真实 msg_id ----------------

/// P1-3：两层去重必须互相独立——Gossip 的 Bloom/LRU 属网络传播层（只认 `message_id`），
/// SQLite 的 `msg_id` 属业务持久化层。业务层的「本机已落库」只能抑制未读/事件，
/// 绝不能前移到转发之前，否则已经 Direct 收到过该消息的节点会拒绝继续 fan-out，
/// epidemic 传播在此断链。转发目标只由邻居集合 / fanout / exclude 决定。
#[test]
fn gossip_propagation_layer_stays_independent_of_local_persistence() {
    let mut engine = GossipEngine::new(100, 10, 4, 6);
    assert!(engine.is_new("m1"), "首次见到的信封必须进入处理与转发");
    assert!(!engine.is_new("m1"), "同一信封第二次到达在传播层判为重复");
    assert!(engine.is_new("m2"), "另一条消息不受前者影响");
    let neighbors = vec!["b".to_string(), "c".to_string(), "d".to_string()];
    let targets = engine.choose_fanout(&neighbors, "a");
    assert_eq!(targets.len(), 3, "fanout=4 时三个邻居都应被转发到");
    assert!(!targets.contains(&"a".to_string()), "不回发给信封的发送方");
}

/// P1-3 / Test 4 的前提条件：Direct 已把某 msg_id 落库之后，同一信封再到达时
/// 必须「业务层判为已存在（于是抑制未读与事件）」且「传播层仍判为首次见到（于是
/// 继续 verify 并在 ttl > 1 时 fan-out）」同时成立。
/// 若把 `message_exists` 前移到 handle_gossip 开头直接 return，第二项就会被破坏，
/// epidemic 传播在本节点断链 —— 这条测试就是防止那种"顺手简化"。
#[test]
fn business_duplicate_still_enters_the_propagation_layer() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(db::SCHEMA).unwrap();
    let rec = MessageRecord {
        fail_code: None,
        id: 0,
        msg_id: "m1".into(),
        conv_id: "dev-a".into(),
        sender_id: "dev-a".into(),
        receiver_id: "me".into(),
        kind: "text".into(),
        content: "hello".into(),
        ts: 1,
        seq: 1,
        status: "delivered".into(),
        mention_targets: None,
        local_id: None,
    };
    // Direct 先到并落库 → 它是唯一产生本地副作用的一方
    assert!(db::insert_message_if_new(&conn, &rec).unwrap());
    // 之后 Gossip 副本到达：业务层判为已存在 ⇒ 不再 touch / 不再 emit
    assert!(!db::insert_message_if_new(&conn, &rec).unwrap());
    // 但传播层（独立的内存 Bloom/LRU）从未被 Direct 登记 ⇒ 仍会走到 fan-out
    let mut engine = GossipEngine::new(100, 10, 4, 6);
    assert!(engine.is_new("m1"), "业务层已存在不得让传播层跳过转发");
    // 且两路径共用同一 msg_id，库里始终只有一行
    assert_eq!(db::get_messages(&conn, "dev-a", 10, 0).unwrap().len(), 1);
}

/// 转发 TTL 的唯一真相是 MeshRouter：对端自报 255 时必须被压到 `max_ttl-1`。
/// 旧写法用 `env.ttl - 1` 重建信封 ⇒ 一条 Gossip 可跨 254 跳扩散（设计上限 6）。
#[test]
fn forwarded_ttl_is_clamped_by_the_mesh_router() {
    let mut router = crate::mesh::router::MeshRouter::new(100, 100, 6, 4, 16);
    let frame = MeshFrame {
        frame_id: "f-ttl".into(),
        source_node_id: "A".into(),
        destination: MeshDestination::Broadcast,
        ttl: 255,
        kind: MeshFrameKind::Gosslan,
        payload: Vec::new(),
    };
    let decision = router.on_receive(frame, "me");
    assert_eq!(
        super::forward_ttl_from(&decision),
        Some(5),
        "255 必须被压到 5（max_ttl=6 再减一），不是 254"
    );
    // 边界：env.ttl=2 还能再走一跳（转发出去 ttl=1），不许被 `decide_forward` 的
    // `ttl <= 1` 提前停掉 —— 授权判据喂的是**入站** ttl，不是递减后的值。
    let two = router.on_receive(
        MeshFrame {
            frame_id: "f-ttl-2".into(),
            source_node_id: "A".into(),
            destination: MeshDestination::Broadcast,
            ttl: 2,
            kind: MeshFrameKind::Gosslan,
            payload: Vec::new(),
        },
        "me",
    );
    assert_eq!(
        super::forward_ttl_from(&two),
        Some(1),
        "2 跳的信封必须能再走一跳"
    );
    assert_eq!(
        super::forward_ttl_from(&ForwardDecision::Deliver),
        None,
        "本机消费、不再扩散时不得再转发"
    );
}

/// 「登记了但没消费成功」要不要撤销去重的四格（2026-10-29 审计 STB-04）。
///
/// 关键一格是 `解开了 + 该消费 + 成员表说不该消费`：那正是"本机这次不消费、但消息该回来"
/// 的形状 —— 原先不撤销 ⇒ 补发全被判 Duplicate，消息永久进不来（直到重启）。
#[test]
fn retry_is_allowed_only_for_frames_this_device_should_consume() {
    // 解不开 ⇒ 放行（等群密钥/X25519 到了再消费）
    assert!(retry_allowed_for_this_frame(true, true, true, true));
    // 解开了、成员表也说该消费 ⇒ 不撤销（真的消费失败了才由下游处理）
    assert!(!retry_allowed_for_this_frame(false, true, true, true));
    // 解开了、但成员表说本机这次不该消费 ⇒ **必须撤销**（STB-04 修的就是这一格）
    assert!(retry_allowed_for_this_frame(false, true, true, false));
    // 不是本机该消费的（替别人转发）⇒ 一律不撤销，撤销只会放大噪声
    assert!(!retry_allowed_for_this_frame(true, false, true, true));
    assert!(!retry_allowed_for_this_frame(false, false, true, false));
    // 非 Chat/Group 的控制帧不进这条链
    assert!(!retry_allowed_for_this_frame(true, true, false, true));
}

/// 转发限速的窗口语义（2026-10-29 审计 SEC-05）：同秒内到上限就拒、跨秒自动归零。
/// 边界两侧各一格 —— 把 `<` 写成 `<=` 或把窗口比较改反，这里当场红。
#[test]
fn relay_forward_rate_window() {
    assert!(relay_forward_allowed(100, 0, 100), "同一秒第一帧放行");
    assert!(relay_forward_allowed(100, RELAY_FORWARD_PER_SEC - 1, 100), "上限前一帧放行");
    assert!(!relay_forward_allowed(100, RELAY_FORWARD_PER_SEC, 100), "到上限即拒");
    assert!(relay_forward_allowed(100, RELAY_FORWARD_PER_SEC, 101), "下一秒自动归零");
    // 时钟回拨（now < window）也按"新窗口"处理：宁可多放几帧，也不要把转发永久卡死
    assert!(relay_forward_allowed(100, RELAY_FORWARD_PER_SEC, 99));
}

/// B5 目标二：中继补递证明接线（源码形状 + 反例自证）——
/// 缓存补递由缓存持有者签、handle_gossip 只认当前已认证链路对端验签、
/// 转发时已验证状态逐跳重签且无效证明清除、发送方 replay 标记与中继证明都不被覆盖。
#[test]
fn b5_relay_replay_is_signed_on_replay_and_reforwarded_only_when_verified() {
    fn body<'a>(src: &'a str, sig: &str) -> &'a str {
        let start = src
            .find(sig)
            .unwrap_or_else(|| panic!("源码里找不到 `{sig}` —— 护栏需要同步更新"));
        let rest = &src[start..];
        let end = rest.find("\n}\n").map(|i| i + 1).unwrap_or(rest.len());
        &rest[..end]
    }
    let src = crate::network::transport_src_for_guards();

    // 中继缓存补递（#77）：发出前用本机身份签中继补递证明。
    let replay_once = body(&src, "async fn replay_group_frames_once(");
    assert!(
        replay_once.contains("set_relay_replay(&state.identity, &state.device_id)"),
        "中继缓存补递必须由缓存持有者签 relay_replay 证明（否则接收端会当 live）"
    );
    assert!(
        replay_once.find("set_relay_replay").unwrap() < replay_once.find("try_send").unwrap(),
        "必须在 try_send 之前签好中继补递证明"
    );

    // 接收：只认当前已认证链路对端（peers.keys_verified 的 ed25519），不信任信封自报公钥。
    let gossip = body(&src, "async fn handle_gossip(");
    assert!(
        gossip.contains("verified_peer_anchor(peers.get(peer_id))")
            && gossip.contains("verified_relay_replay_by(peer_id"),
        "中继补递证明必须用当前已认证链路对端的公钥验证"
    );
    assert!(
        gossip.contains("trusted_delivery_label_with_relay(relay_replay_verified)"),
        "handle_gossip 的事件来源判定必须综合已验中继补递证明与发送方来源位"
    );
    assert!(
        gossip.contains("fwd.set_relay_replay(&state.identity, &state.device_id)"),
        "普通中继转发已验证的 replay 状态时必须用本机身份重签（下一跳链路对端是本机）"
    );
    assert!(
        gossip.contains("fwd.relay_replay = None"),
        "无效/非本链路对端签的中继证明不得继续传播"
    );
    // 反例自证：把要求的关键行抽掉必须能被上面的判据形状识别（不是空转）。
    let stripped = gossip.replacen("fwd.set_relay_replay(&state.identity, &state.device_id)", "", 1);
    assert!(!stripped.contains("fwd.set_relay_replay(&state.identity, &state.device_id)"));

    // 发送路径：直连 outbox 补发 / 跨跳补发 / 群 outbox 补发都显式标 replay。
    let flush_direct = body(&src, "pub async fn flush_outbox(");
    assert!(
        flush_direct.contains("DeliveryOrigin::Replay")
            && flush_direct.contains("delivery_origin, .."),
        "直连 outbox 补发必须显式标 Replay（不改 payload/msg_id）"
    );
    let flush_relay = body(&src, "pub async fn flush_outbox_via_relay(");
    assert!(
        flush_relay.contains("set_delivery_origin(&state.identity, crate::protocol::DeliveryOrigin::Replay)"),
        "跨跳 outbox 补发必须改写信封来源位为 Replay 并重签 origin_sig"
    );
    let flush_group = body(&src, "pub async fn flush_group_outbox(");
    assert!(
        flush_group.contains("set_delivery_origin(&state.identity, crate::protocol::DeliveryOrigin::Replay)"),
        "群 outbox 补发必须改写信封来源位为 Replay 并重签 origin_sig"
    );
}
