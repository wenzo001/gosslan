// 职责边界：
// - transport 行为测试分册之11 —— 待发群密钥登记表 + 群成员变动后的重发与文案判据
// 为什么拆：`transport/tests.rs` 原来 3,227 行、6 个顶层项全挤在同一个 `mod tests` 里。
// 机制与 `file_tests.rs` / `logs_tests.rs` 同一条：`include!` 是文本粘贴 ⇒ 这些项仍属于
// `crate::network::transport::tests` 这同一个模块 ⇒ 模块路径、`use`、可见性、**测试全名一字不变**
// （恒等判据＝`cargo test --features bluetooth --lib -- --list` 的 789 条用例名差集 0 行）。
// ⚠️ 本册**不进** `network::transport_src_for_guards()` 那份"生产码全集"视图：视图掺测试字面量会把
// 按窗口取段的守卫飘到测试文本上（2026-10-06 实测 4 条假红）。`lib_tests.rs` 里那条登记对账守卫
// 按 `_tests.rs` 结尾豁免本册 —— 别为了消红把测试文本并进去（那正是假绿的形状）。
    #[test]
    fn group_state_v2_retry_is_peer_scoped_and_mixed_hello_suppresses_fanout() {
        let proof = |id| crate::e2ee_v2::sign_member_v2(
            &crypto::Identity::generate(), id, crate::e2ee_v2::MEMBER_V2_VERSION, 0,
        );
        let members = [proof("me"), proof("one"), proof("two"), proof("offline")];
        let mut known = HashMap::new();
        for member in &members[1..3] {
            known.insert(member.device_id.clone(), crate::state::PeerVersion {
                group_state_key: Some(member.ed25519_pubkey.clone()),
                ..Default::default()
            });
        }
        let targets = |known: &HashMap<String, crate::state::PeerVersion>, peer: Option<&str>| group_state_targets(&members, "me", known, peer)
            .into_iter().map(|(id, _)| id).collect::<Vec<_>>();
        assert_eq!(targets(&known, None), ["one", "two"]);
        assert_eq!(targets(&known, Some("two")), ["two"]);
        assert!(targets(&known, Some("outsider")).is_empty());
        known.get_mut("two").unwrap().group_state_key = None;
        assert!(targets(&known, Some("one")).is_empty());
        known.get_mut("two").unwrap().group_state_key = Some("wrong-key".into());
        assert!(targets(&known, None).is_empty());
    }

    /// 「该给谁重发群密钥」的判据（2026-09-24 RC2：链路抖动后 GroupKey 永不重发）。
    #[test]
    fn group_ids_containing_picks_only_actual_members() {
        let groups = vec![
            crate::state::Group {
                id: "g2".into(),
                name: "b".into(),
                creator: "me".into(),
                members: vec!["me".into(), "p1".into()],
                admins: vec![],
                history_status: None,
            },
            crate::state::Group {
                id: "g1".into(),
                name: "a".into(),
                creator: "me".into(),
                members: vec!["me".into(), "p2".into()],
                admins: vec![],
                history_status: None,
            },
        ];
        // 只含"成员里有他"的那几个，且**顺序稳定**（登记进 HashSet 后靠它保证重试次序可预期）
        assert_eq!(group_ids_containing(&groups, "p1"), vec!["g2".to_string()]);
        assert_eq!(group_ids_containing(&groups, "p2"), vec!["g1".to_string()]);
        // 我自己在每个群里 ⇒ 拿到全部（排序后）
        assert_eq!(
            group_ids_containing(&groups, "me"),
            vec!["g1".to_string(), "g2".to_string()]
        );
        // 陌生人 ⇒ 空，调用方据此完全不碰 pending 表
        assert!(group_ids_containing(&groups, "nobody").is_empty());
    }

    /// **好友同意回执补发策略**：窗口 + 次数 + 间隔三条边界。
    ///
    /// 真机（2026-09-13）：Android 点了「接受」、Android 侧好友已出现，但 Mac 端状态一直
    /// 没同步 —— 那一帧在 BLE 链路抖动时静默丢了且**永不重发**。修法是"有界补发"，
    /// 而"窗口 + 次数 + 间隔"这种策略最容易写反（写反的后果是要么永不补发、要么疯狂打扰
    /// 对端），所以在这里用真值表钉死。
    #[test]
    fn friend_accept_flush_is_bounded_and_spaced() {
        let now = 1_000_000_i64;
        let (max, interval, window) = (3u32, 5_000i64, 120_000i64);

        // 没有登记 ⇒ 什么都不做
        assert_eq!(
            friend_accept_flush_decision(None, now, max, interval, window),
            FriendAcceptFlush::Nothing
        );
        // 刚登记（last=0）⇒ 立刻补发第 1 次
        assert_eq!(
            friend_accept_flush_decision(Some((now, 0, 0)), now, max, interval, window),
            FriendAcceptFlush::Flush(1)
        );
        // 刚发过（距上次不足间隔）⇒ 等下一次心跳，不打扰
        assert_eq!(
            friend_accept_flush_decision(
                Some((now - 10_000, 1, now - 1_000)),
                now,
                max,
                interval,
                window
            ),
            FriendAcceptFlush::Nothing
        );
        // 距上次够了 ⇒ 继续补发（第 2 次）
        assert_eq!(
            friend_accept_flush_decision(
                Some((now - 10_000, 1, now - 5_000)),
                now,
                max,
                interval,
                window
            ),
            FriendAcceptFlush::Flush(2)
        );
        // 次数用尽 ⇒ 收尾
        assert_eq!(
            friend_accept_flush_decision(
                Some((now - 10_000, 3, now - 60_000)),
                now,
                max,
                interval,
                window
            ),
            FriendAcceptFlush::GiveUp
        );
        // 窗口用尽（哪怕一次都没发出去）⇒ 收尾，并让调用方留一条 warn
        assert_eq!(
            friend_accept_flush_decision(
                Some((now - 121_000, 1, now - 60_000)),
                now,
                max,
                interval,
                window
            ),
            FriendAcceptFlush::GiveUp
        );
    }

    // ---- 好友申请到达：通知只按"第一次握着这条申请"决定 ----
    //
    // 真机（2026-10-14 用户反馈）：正常聊天时「群内加好友」会**连续弹出很多条**通知。
    // 根因不在网络层重复投递本身 —— 申请没有回执，发送方每次建链和每轮心跳都会补发一份
    // **新 message_id** 的信封（那是保住「离线补发」承诺所必需的）—— 根因在接收端把
    // `pending_requests.insert(..)` 的返回值丢掉了：结构上看不见"这条我已经握着了"，
    // 于是每份补发都算一次新申请、各弹一条通知。帧 id 判不住重复，所以幂等只能判在这里。
    #[test]
    fn friend_request_arrival_notifies_only_the_first_time() {
        // 第一次握着这条申请 ⇒ 该通知
        assert_eq!(
            friend_request_arrival_decision(true),
            FriendRequestArrival::Notify
        );
        // 已经握着（补发到达）⇒ 只做静默刷新，不通知（只换一个输入的反向对照）
        assert_eq!(
            friend_request_arrival_decision(false),
            FriendRequestArrival::SilentRefresh
        );
    }

    /// **待发好友申请的补发必须有间隔，不能每轮心跳发一次**（与上一条通知门控是同一个
    /// 真机缺陷的两半：接收端不再刷屏，发送端也不该每 5 秒向整个群洪泛一份新 `message_id`）。
    ///
    /// 与 `friend_accept_flush_is_bounded_and_spaced` 的关键差别：**没有次数上限、没有放弃窗口**。
    /// 同意回执是"我这边的动作已做完"，补 3 次足够；而申请是**等对方做人**，对方可能几天后才看到，
    /// 所以这里只受"最小间隔"约束 —— 收成有上限就等于偷偷废掉「离线补发」那条承诺（INV-P04）。
    #[test]
    fn pending_friend_request_reflush_is_spaced_not_per_heartbeat() {
        let now = 1_000_000_i64;
        let min_interval = 30_000_i64;
        // 没有登记 ⇒ 什么都不做
        assert_eq!(
            friend_request_flush_decision(None, now, min_interval),
            FriendRequestFlush::Nothing
        );
        // 刚登记、一次都没补发过（last=0）⇒ 立刻补发（建链补发就是这条登记的本职）
        assert_eq!(
            friend_request_flush_decision(Some((now - 1_000, 0)), now, min_interval),
            FriendRequestFlush::Flush
        );
        // 距上次补发只过了一轮心跳（5s）⇒ 不发。这一格就是「连续多条弹窗」的流量来源。
        assert_eq!(
            friend_request_flush_decision(Some((now - 60_000, now - 5_000)), now, min_interval),
            FriendRequestFlush::Nothing
        );
        // 间隔够了 ⇒ 继续补发
        assert_eq!(
            friend_request_flush_decision(Some((now - 60_000, now - 30_000)), now, min_interval),
            FriendRequestFlush::Flush
        );
        // 一天前登记的，仍然补发（不设放弃窗口 —— 与 accept 那条必须不同）
        assert_eq!(
            friend_request_flush_decision(
                Some((now - 86_400_000, now - 31_000)),
                now,
                min_interval
            ),
            FriendRequestFlush::Flush
        );
    }

    // ---- 群成员变更：接收端的分支选择 ----
    //
    // 真实事故（2026-09-12 用户反馈）：群主移人后，**其余成员**的成员表不变小、
    // 也没有任何提示。根因是接收端 `handle_group_member_removed` 开头就
    // `if to != 本机 { return }` —— 压根没有「别人被移出」这个分支。
    // 下面把三分支的选择（纯函数）用真值表钉住。

    #[test]
    fn member_removed_action_full_truth_table() {
        use MemberRemovedAction::*;
        // 发起方不是群主/管理员 → 一律忽略（防成员互踢），与 `to` 是谁无关
        assert_eq!(member_removed_action(false, false, false, false), Ignore);
        assert_eq!(member_removed_action(false, false, true, false), Ignore);
        // 本机自己发起的 → 忽略（本地已处理，含群主自己的系统消息）
        assert_eq!(member_removed_action(true, true, false, false), Ignore);
        assert_eq!(member_removed_action(true, true, true, false), Ignore);
        assert_eq!(member_removed_action(true, false, false, false), Ignore);
        assert_eq!(member_removed_action(true, false, true, false), Ignore);
        // 群主/管理员发起 + 被移出者是别人 → **同步成员表**（本次补齐的分支，
        // 这条断言正是对「其余成员不能 Ignore」的回归钉子）
        assert_eq!(member_removed_action(false, true, false, false), RemoveOther);
        // 群主/管理员发起 + 被移出者是我 → 清理本地群
        assert_eq!(member_removed_action(false, true, true, false), RemoveSelf);
        // 管理员 feature：目标是群主 → 一律忽略（管理员不能移除群主，接收侧兜底）
        assert_eq!(member_removed_action(false, true, false, true), Ignore);
        assert_eq!(member_removed_action(false, true, true, true), Ignore);
    }

    // ---- 拨号决策（M2 双向建链 + P1-2 镜像重复连接修正）----

    /// 链路未建立时（announce 先于 ensure_link）群密钥发送失败，
    /// 必须登记到 pending，否则后续 is_new/key_changed 不再触发 → 永久丢密钥。
    #[test]
    fn redistribute_failure_registers_pending() {
        let mut pending: HashMap<String, HashSet<String>> = HashMap::new();

        // 模拟 announce → upsert_peer → redistribute_group_keys → try_send 失败（无 link）
        // 失败分支必须调用 mark_pending_group_key（见 transport.rs::redistribute_group_keys）
        mark_pending_group_key(&mut pending, "peer-b", "g-1");
        mark_pending_group_key(&mut pending, "peer-b", "g-2");
        // 同 (peer, group) 重复登记应幂等
        mark_pending_group_key(&mut pending, "peer-b", "g-1");

        let ids = pending_group_key_ids(&pending, "peer-b");
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&"g-1".to_string()));
        assert!(ids.contains(&"g-2".to_string()));
    }

    /// 链路就绪后 flush_pending_group_keys 成功 → 必须清除登记项，
    /// 否则 pending 永远不被消费（不增长、不泄漏、达成"成功即清"）。
    #[test]
    fn flush_success_clears_pending() {
        let mut pending: HashMap<String, HashSet<String>> = HashMap::new();
        mark_pending_group_key(&mut pending, "peer-b", "g-1");
        mark_pending_group_key(&mut pending, "peer-b", "g-2");
        mark_pending_group_key(&mut pending, "peer-c", "g-1");

        // 模拟 flush_pending_group_keys：peer-b 已建链、两条都发送成功
        let result: Result<(), GroupKeySendErr> = Ok(());
        assert!(!should_retain_pending_group_key(&result));
        for gid in ["g-1", "g-2"] {
            clear_pending_group_key(&mut pending, "peer-b", gid);
        }

        // peer-b 的登记应被清空（键一并移除，避免无意义增长）
        assert!(pending_group_key_ids(&pending, "peer-b").is_empty());
        assert!(!pending.contains_key("peer-b"));
        // peer-c 不受影响
        assert_eq!(
            pending_group_key_ids(&pending, "peer-c"),
            vec!["g-1".to_string()]
        );
    }

    /// 链路仍未就绪（NoLink）或非可重试原因（Fatal）的判定：
    /// NoLink 必须保留登记项等待下一次 flush；Fatal / Ok 必须清除。
    /// `DbUnreadable`（2026-11-02，读库失败不再折成 `Fatal`）与 NoLink 同档：必须保留。
    #[test]
    fn flush_failure_retains_or_clears_pending_correctly() {
        // 仍无链路 → 保留
        assert!(should_retain_pending_group_key(&Err(
            GroupKeySendErr::NoLink
        )));
        // 非可重试 → 清除
        assert!(!should_retain_pending_group_key(&Err(
            GroupKeySendErr::Fatal
        )));
        assert!(!should_retain_pending_group_key(&Ok(())));
        // 本机读不到群列表 → 保留（"读不到"不等于"这个群不存在"）
        assert!(should_retain_pending_group_key(&Err(
            GroupKeySendErr::DbUnreadable
        )));

        // 验证 flush 逻辑：NoLink 分支不调用 clear，pending 保持
        let mut pending: HashMap<String, HashSet<String>> = HashMap::new();
        mark_pending_group_key(&mut pending, "peer-b", "g-1");
        let result: Result<(), GroupKeySendErr> = Err(GroupKeySendErr::NoLink);
        if should_retain_pending_group_key(&result) {
            // 故意不调用 clear_pending_group_key：等待下一次 flush
        } else {
            clear_pending_group_key(&mut pending, "peer-b", "g-1");
        }
        assert_eq!(
            pending_group_key_ids(&pending, "peer-b"),
            vec!["g-1".to_string()]
        );

        // 下一轮 flush：Fatal 分支必须清除（重试无意义：缺公钥 / 非成员 / 无密钥）
        clear_pending_group_key(&mut pending, "peer-b", "g-1");
        let result: Result<(), GroupKeySendErr> = Err(GroupKeySendErr::Fatal);
        if !should_retain_pending_group_key(&result) {
            clear_pending_group_key(&mut pending, "peer-b", "g-1");
        }
        assert!(pending_group_key_ids(&pending, "peer-b").is_empty());
    }

    /// 心跳的群钥复送是**按 peer、有界**的：已成功入队但未确认的群钥只被取走一次
    /// （排序后复送一轮），新 Hello 重建 `PeerVersion` 即清空；复送失败（NoLink /
    /// DbUnreadable）必须并回 `pending_group_keys` 继续补发，成功则不再入队。
    /// 反证：若 `take_unconfirmed_group_keys` 不清空（或 Hello 不重置），稳态心跳就会
    /// 退化成每轮全量重发；若失败不并回 pending，丢帧/断链后群钥会永久缺席。
    #[test]
    fn unconfirmed_group_key_retry_is_bounded_per_peer_and_reset_by_hello() {
        let mut versions: HashMap<String, crate::state::PeerVersion> = HashMap::new();
        versions.insert("peer-b".into(), Default::default());
        versions.insert("peer-c".into(), Default::default());
        mark_unconfirmed_group_key_in(&mut versions, "peer-b", "g2");
        mark_unconfirmed_group_key_in(&mut versions, "peer-b", "g1");
        mark_unconfirmed_group_key_in(&mut versions, "peer-b", "g1"); // 幂等
        mark_unconfirmed_group_key_in(&mut versions, "peer-c", "g1");
        mark_unconfirmed_group_key_in(&mut versions, "unknown", "g1");
        assert_eq!(
            take_unconfirmed_group_keys(&mut versions, "peer-b"),
            vec!["g1".to_string(), "g2".to_string()]
        );
        assert!(
            take_unconfirmed_group_keys(&mut versions, "peer-b").is_empty(),
            "一轮心跳只复送一次，不得无限重发"
        );
        assert_eq!(
            take_unconfirmed_group_keys(&mut versions, "peer-c"),
            vec!["g1".to_string()]
        );
        assert!(
            !versions.contains_key("unknown"),
            "没有本次 Hello 的 peer 不得被凭空建出 PeerVersion"
        );

        // 新 Hello 重建 PeerVersion ⇒ 旧待复送集合清空（整份同步重新开始）。
        versions.insert("peer-b".into(), Default::default());
        assert!(take_unconfirmed_group_keys(&mut versions, "peer-b").is_empty());

        // 复送失败（无链路 / 读库失败）必须并回 pending，由后续 flush 继续补发。
        for result in [
            Err(GroupKeySendErr::NoLink),
            Err(GroupKeySendErr::DbUnreadable),
        ] {
            let mut pending: HashMap<String, HashSet<String>> = HashMap::new();
            if should_retain_pending_group_key(&result) {
                mark_pending_group_key(&mut pending, "peer-b", "g1");
            }
            assert_eq!(
                pending_group_key_ids(&pending, "peer-b"),
                vec!["g1".to_string()]
            );
        }
        // 复送成功 ⇒ 不再入 pending（下一轮心跳不再重复）。
        let mut pending: HashMap<String, HashSet<String>> = HashMap::new();
        let result: Result<(), GroupKeySendErr> = Ok(());
        if should_retain_pending_group_key(&result) {
            mark_pending_group_key(&mut pending, "peer-b", "g1");
        }
        assert!(pending_group_key_ids(&pending, "peer-b").is_empty());
    }

    // ---------- 群成员公钥解析（peers 优先、friends 回落） ----------

    // ---------- 显示名判据（与前端 utils/memberName.ts 同一顺序、同一兜底） ----------
    //
    // ⚠️ 别把这一族和上面那条「公钥 peers 优先」混为一谈：公钥要的是**最新那一份**，
    // 名字要的是**跟随远端昵称**。两个方向相反，合成一个口径会一边对一边错。
    //
    // 旧实现返回 `device_id` 原文，而群系统消息是**落库**的 ⇒ 一串 `gosslan-xxxx` 永久留在时间线里。
    #[test]
    fn display_name_prefers_stored_remote_nickname_over_live_report() {
        // 好友表保存的远端昵称与在线自报是两份远端读数；前者优先，避免显示面来回切换。
        let friend = |nickname: Option<&str>, peer: Option<&str>| {
            pick_member_display_name("gosslan-abcdef12", "me", "", nickname, peer, None, true)
        };
        assert_eq!(friend(Some("阿强"), Some("Q")), "阿强");
        // 只换这一个输入：好友昵称缺席时才轮到对方自报（反向对照，防止把优先级写反）。
        assert_eq!(friend(None, Some("Q")), "Q");
        assert_eq!(friend(Some(""), Some("Q")), "Q");
    }

    #[test]
    fn display_name_never_returns_raw_device_id() {
        // 三格来源全查不到 ⇒ 只能是「未知成员 + 后四位」，不许出现整串 id。
        let id = "gosslan-abcdef12";
        let zh = pick_member_display_name(id, "me", "", None, None, None, true);
        assert_eq!(zh, "未知成员 ef12");
        assert!(!zh.contains(id), "兜底不许带上完整设备标识: {zh}");
        assert_eq!(
            pick_member_display_name(id, "me", "", None, None, None, false),
            "Unknown member ef12"
        );
    }

    #[test]
    fn display_name_treats_blank_source_as_absent() {
        // 空格昵称不该把兜底吃掉（旧代码 `is_empty()` 只挡空串，且请求名那一支完全不判空
        // ⇒「」加入了群聊）。三格全空白必须落到「未知成员」。
        let r = pick_member_display_name(
            "gosslan-abcdef12",
            "me",
            "",
            Some("   "),
            Some("\t"),
            Some(" "),
            true,
        );
        assert_eq!(r, "未知成员 ef12");
        // 反证：只把好友昵称换成真名字，就必须用好友昵称（证明上面那格不是恒落兜底）。
        assert_eq!(
            pick_member_display_name("gosslan-abcdef12", "me", "", Some("阿强"), Some("\t"), None, true),
            "阿强"
        );
    }

    #[test]
    fn display_name_self_branch_and_empty_id() {
        assert_eq!(
            pick_member_display_name("me", "me", "我本人", Some("x"), Some("y"), None, true),
            "我本人"
        );
        // 昵称还没写进内存（极早期）：中英两份兜底，与 `self_display_name` 同口径。
        assert_eq!(pick_member_display_name("me", "me", "  ", None, None, None, true), "我");
        assert_eq!(pick_member_display_name("me", "me", "", None, None, None, false), "Me");
        // 空 id = "没有这个人"，返回空串（调用方靠这一点区分，前端 resolveMemberName 同一格）。
        assert_eq!(pick_member_display_name("", "me", "", None, None, None, true), "");
    }

    #[test]
    fn member_id_tail_shape_and_oversize_id() {
        assert_eq!(member_id_tail("abcdef"), "cdef");
        // 不足位数原样（不许把 "ab" 截成别的形状）。
        assert_eq!(member_id_tail("ab"), "ab");
        assert_eq!(member_id_tail("abcd"), "abcd");
        // 按码点数而不是按字节切：非 ASCII 输入不许 panic，也不许落在码点中间
        // （这一支的全部意义是"任何输入都弄不坏界面"；字节切片会在多字节处直接崩）。
        assert_eq!(member_id_tail("张三李四王"), "三李四王");
        assert_eq!(member_id_tail(""), "");
    }

    /// 签名 v2 转让的「群主已变更」提示判据：首建/同状态重放/普通资料更新都不该播报，
    /// 只有已存在群且 creator 真的换人才播报（接线与顺序见 `lib_delivery_shape_tests` 的
    /// `signed_group_state_v2_transfer_restores_creator_notice_and_recall_replay`）。
    #[test]
    fn signed_v2_creator_change_notice_only_for_existing_group_with_new_owner() {
        // 首次锚定/建群：没有旧群主，不能凭空插一条「群主已变更」。
        assert!(!signed_state_creator_changed(None, "owner-b"));
        // 同一状态重放，或普通资料/成员更新（creator 未变）：不重复提示。
        assert!(!signed_state_creator_changed(Some("owner-a"), "owner-a"));
        assert!(!signed_state_creator_changed(Some("owner-b"), "owner-b"));
        // 真正的群主转让：旧 creator 与新状态 creator 不同才提示并重放待处理撤回。
        assert!(signed_state_creator_changed(Some("owner-a"), "owner-b"));
    }

    /// 群主变更提示的**稳定事件身份**（回归：四节点 e2e 第 11 步暴露的重复提示）：
    /// - 每个真正换人的签名状态版本得到一条事件 `(version, new_creator)`；
    /// - 迟到的成员沿 `transfers` 链追平 A→B→C 时两跳都保留（不被压成最后一条）；
    /// - 早于本机已接受版本的旧转让证明不重播；普通改名/成员更新（creator 未变）为空；
    /// - `owner_changed_notice_msg_id` 对同一事件跨端稳定，对两次不同转让（哪怕新群主
    ///   相同）必不相同 —— 否则历史同步要么复制多份、要么把两次真转让静默合并成一条。
    #[test]
    fn signed_v2_owner_change_events_follow_transfer_versions() {
        use crate::e2ee_v2::{
            sign_group_state, sign_member_v2, GroupStateEnvelopeV2, GroupStateV2, MEMBER_V2_VERSION,
        };
        let signer = crypto::Identity::generate();
        let env = |version: u64, creator: &str, issuer: &str| {
            sign_group_state(
                &signer,
                issuer,
                GroupStateV2 {
                    group_id: "g".to_string(),
                    state_version: version,
                    key_epoch: 0,
                    name: "G".to_string(),
                    creator: creator.to_string(),
                    admins: vec![],
                    members: vec!["owner".to_string()],
                    v2_members: vec![sign_member_v2(&signer, "owner", MEMBER_V2_VERSION, 0)],
                    key_wraps: vec![],
                    clock: 1,
                                    invite_batches: Default::default(),
                                    removals: Default::default(),
                },
            )
        };
        let events = |prior_creator: &str,
                      prior_version: u64,
                      transfers: &[GroupStateEnvelopeV2],
                      candidate: &GroupStateEnvelopeV2| {
            signed_state_owner_change_events(prior_creator, prior_version, transfers, candidate)
                .into_iter()
                .map(|(v, c)| (v, c.as_str().to_string()))
                .collect::<Vec<_>>()
        };
        let ev = |items: &[(u64, &str)]| {
            items
                .iter()
                .map(|(v, c)| (*v, c.to_string()))
                .collect::<Vec<_>>()
        };
        let t1 = env(2, "B", "A");
        let t2 = env(4, "C", "B");
        let renamed_by_c = env(5, "C", "C");

        // 直接收到转让：一条，事件版本 = 转让那一版（候选版本）。
        assert_eq!(events("A", 1, &[], &t1), ev(&[(2, "B")]));
        // 迟到成员沿 [T1, T2] 追平到 C 改名后的当前版：两跳都补，版本来自各自转让状态
        // （不是候选的 5，否则不同节点对同一事件会算出不同 id）。
        assert_eq!(
            events("A", 1, &[t1.clone(), t2.clone()], &renamed_by_c),
            ev(&[(2, "B"), (4, "C")])
        );
        // transfers 乱序也按版本升序给出事件。
        assert_eq!(
            events("A", 1, &[t2.clone(), t1.clone()], &renamed_by_c),
            ev(&[(2, "B"), (4, "C")])
        );
        // 本机已到 C（v5）：旧的 T1/T2 证明早于本机进度，普通续签不重播历史转让。
        assert_eq!(
            events("C", 5, &[t1.clone(), t2.clone()], &env(6, "C", "C")),
            ev(&[])
        );
        // 普通改名/资料更新（creator 未变）不产生事件。
        assert_eq!(
            events("B", 3, std::slice::from_ref(&t1), &env(4, "B", "B")),
            ev(&[])
        );
        // 无旧群（bootstrap）不产生事件；真正的 A→B 需要 prior_creator 不同。
        assert_eq!(events("A", 0, &[], &env(1, "A", "A")), ev(&[]));

        // 同一事件跨端稳定；不同版本（哪怕都转给 B）必须是不同 id，不得互相覆盖。
        let id = |v: u64, c: &str| owner_changed_notice_msg_id("g", v, c);
        assert_eq!(id(2, "B"), id(2, "B"));
        assert_ne!(
            id(2, "B"),
            id(4, "B"),
            "两次真正的转让（都转给 B）必须是两条独立提示"
        );
        assert_ne!(id(2, "B"), id(2, "C"), "同一版本不可能换两个群主；id 仍自描述区分");
        assert_ne!(
            owner_changed_notice_msg_id("g1", 2, "B"),
            owner_changed_notice_msg_id("g2", 2, "B")
        );
        assert!(id(2, "B").starts_with("sys-"), "仍走系统消息 `sys-` 命名族");
    }

    /// 被移除者的签名状态通知必须发「当前已落库的最新封套 + 更早的群主转让链」，且：
    /// - 只发本机签发的封套（接收端绑定 sender == issuer，不能代新群主发）；
    /// - 当前名册若已重新包含该 peer，就不能再把旧的“移除状态”发给他。
    #[test]
    fn removed_peer_group_state_message_targets_departed_member_with_transfer_history() {
        use crate::e2ee_v2::{
            sign_group_state, sign_member_v2, GroupKeyWrapV2, GroupStateV2, MEMBER_V2_VERSION,
        };
        let owner = crypto::Identity::generate();
        let peer = crypto::Identity::generate();
        let state = |version: u64| GroupStateV2 {
            group_id: "g".to_string(),
            state_version: version,
            key_epoch: 2,
            name: "G".to_string(),
            creator: "owner".to_string(),
            admins: vec![],
            members: vec!["owner".to_string()],
            v2_members: vec![sign_member_v2(&owner, "owner", MEMBER_V2_VERSION, 0)],
            key_wraps: vec![],
            clock: 1,
                    invite_batches: Default::default(),
                    removals: Default::default(),
        };
        let envelope = sign_group_state(&owner, "owner", state(4));
        let old_transfer = sign_group_state(&owner, "owner", state(3));
        let future_transfer = sign_group_state(&owner, "owner", state(5));
        let transfers = vec![old_transfer.clone(), future_transfer];
        let msg = removed_peer_group_state_message(&envelope, &transfers, "owner", "peer")
            .expect("本机签发且名册不含 peer 时必须构造移除通知");
        let Message::GroupStateV2 {
            envelope: got,
            transfers: history,
        } = msg
        else {
            panic!("应构造 GroupStateV2 移除通知");
        };
        assert_eq!(got, envelope, "必须原样发送已落库的最新封套");
        assert_eq!(
            history,
            vec![old_transfer],
            "只带版本早于当前封套的转让链，不发送更高版本或当前封套本身"
        );

        // 状态已重新包含 peer：对方已被加回，不能把旧的移除状态当通知发出去。
        let mut rejoin = state(6);
        rejoin.members.push("peer".to_string());
        rejoin
            .v2_members
            .push(sign_member_v2(&peer, "peer", MEMBER_V2_VERSION, 0));
        rejoin.key_wraps.push(GroupKeyWrapV2 {
            member_id: "peer".to_string(),
            sealed_key: "wrap-peer".to_string(),
        });
        let rejoin_env = sign_group_state(&owner, "owner", rejoin);
        assert!(
            removed_peer_group_state_message(&rejoin_env, &transfers, "owner", "peer").is_none()
        );

        // 非本机签发（sender != issuer）：不能代另一个群主发他的状态。
        let other_owner = crypto::Identity::generate();
        let foreign = sign_group_state(&other_owner, "other-owner", state(4));
        assert!(removed_peer_group_state_message(&foreign, &transfers, "owner", "peer").is_none());
    }

    /// 非签发者转发者必须是「候选名册里的当前成员」且本次 Hello 绑定的公钥等于状态里
    /// 该成员的 v2 自证公钥；签发者本人、未绑定/错绑 Hello 公钥、名册外的人一律不算。
    #[test]
    fn group_state_forwarder_is_member_and_hello_key_bound() {
        use crate::e2ee_v2::{
            sign_group_state, sign_member_v2, GroupStateV2, MEMBER_V2_VERSION,
        };
        let owner = crypto::Identity::generate();
        let member = crypto::Identity::generate();
        let outsider = crypto::Identity::generate();
        let state = GroupStateV2 {
            group_id: "g".to_string(),
            state_version: 2,
            key_epoch: 0,
            name: "G".to_string(),
            creator: "owner".to_string(),
            admins: vec![],
            members: vec!["owner".to_string(), "member".to_string()],
            v2_members: vec![
                sign_member_v2(&owner, "owner", MEMBER_V2_VERSION, 0),
                sign_member_v2(&member, "member", MEMBER_V2_VERSION, 0),
            ],
            key_wraps: vec![],
            clock: 1,
                    invite_batches: Default::default(),
                    removals: Default::default(),
        };
        let envelope = sign_group_state(&owner, "owner", state);
        let member_key = member.ed25519_public_b64();
        let owner_key = owner.ed25519_public_b64();
        let outsider_key = outsider.ed25519_public_b64();
        assert!(
            group_state_forwarder_bound(&envelope, "member", Some(&member_key)),
            "当前成员 + 与自证一致的 Hello 公钥才可转发"
        );
        assert!(!group_state_forwarder_bound(&envelope, "member", None), "没有本次 Hello 绑定不能转发");
        assert!(
            !group_state_forwarder_bound(&envelope, "member", Some(&owner_key)),
            "Hello 公钥与状态里该成员的自证公钥不一致必须拒绝"
        );
        assert!(
            !group_state_forwarder_bound(&envelope, "outsider", Some(&outsider_key)),
            "不在候选签名名册里的 peer 不能转发"
        );
        assert!(
            !group_state_forwarder_bound(&envelope, "owner", Some(&owner_key)),
            "签发者本人走直连路径，不得被当成转发者"
        );
    }

    /// 签名移除提示只报「旧名册有、新名册没有」的成员（去重、保序）；首次锚定/仅改名/加人不提示。
    #[test]
    fn signed_v2_removed_members_lists_only_prior_members_missing_from_next_state() {
        let prior = vec![
            "owner".to_string(),
            "a".to_string(),
            "b".to_string(),
            "a".to_string(),
        ];
        let next = vec!["owner".to_string(), "c".to_string()];
        assert_eq!(
            signed_state_removed_members(Some(&prior), &next),
            vec!["a".to_string(), "b".to_string()],
            "只提示被移除者，不能把新加入的 c 或仍在群里的 owner 算进去"
        );
        assert!(
            signed_state_removed_members(None, &next).is_empty(),
            "首次锚定没有旧名册，不得凭空提示有人被移出"
        );
        assert!(
            signed_state_removed_members(Some(&prior), &prior).is_empty(),
            "同状态重放或仅改名/加人时不得提示移除"
        );
        assert_eq!(
            signed_state_removed_members(Some(&prior), &[]).len(),
            3,
            "异常空名册也不 panic；按旧名册去重报告"
        );
    }

    /// 审计发现 #4：接收端只在 `apply_direct_group_state_v2` 返回 `Ok(true)`（本次提交）
    /// 或 `Ok(false)`（同一状态幂等命中）后回 `GroupStateAck`；任何 `Err`（校验失败、
    /// 持久化失败、瞬时读库/应用失败）都不得确认，发送端必须保留 pending 重试。
    #[test]
    fn group_state_ack_is_only_for_ok_true_or_idempotent_ok_false() {
        assert_eq!(
            group_state_ack_version_for_apply(&Ok(true), 7),
            Some(7),
            "本次提交成功后回 ACK，版本取实际接受的候选版本"
        );
        assert_eq!(
            group_state_ack_version_for_apply(&Ok(false), 7),
            Some(7),
            "同一状态幂等命中（ACK 丢失后的重投）也必须回 ACK 收尾"
        );
        assert_eq!(
            group_state_ack_version_for_apply(&Err("transient DB read failure".into()), 7),
            None,
            "瞬时 apply 失败不得回 ACK（否则发送端误清 pending 后永久落后）"
        );
        assert_eq!(
            group_state_ack_version_for_apply(&Err("rejected state".into()), 7),
            None,
            "被拒绝的状态不得确认"
        );
    }

    /// 2026-12-28 审查：离线成员跨过「退群→重邀→再移除」时本地 gk-invite 仍是旧批次；
    /// 确定性提示 id 必须取已接受签名状态 removals 的权威批次，才能与在线端和历史同步
    /// 合并成同一条，既不重复“移除”也不吞掉此前的“退群”提示。
    #[test]
    fn departure_notice_batch_prefers_signed_removal_batch_over_stale_local_ledger() {
        assert_eq!(
            departure_notice_batch(Some(&(1, 4)), Some(0)),
            Some(1),
            "离线端本地账本仍为 0 时，必须用签名状态 removals 的批次 1"
        );
        assert_eq!(
            departure_notice_batch(None, Some(2)),
            Some(2),
            "旧版/无 removals 元数据时保留本地账本回退"
        );
        assert_eq!(departure_notice_batch(None, None), None);
        // A missing schema is a read error, never evidence of a legacy group.
        let broken = rusqlite::Connection::open_in_memory().unwrap();
        assert!(departure_notice_id_with_conn(&broken, "g", "peer").is_err());
    }
