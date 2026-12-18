// 职责边界：
// - `lib_tests.rs` 测试分册之8 —— 好友与身份：申请/自动接受/pending 排除、三条成为好友的路径各绑一次公钥
// 为什么拆：`src-tauri/src/lib_tests.rs` 原来 4,009 行、96 个顶层项挤在同一个 `mod tests` 里。
// 机制与 `network/transport/tests.rs` 那一刀同一条：`include!` 是文本粘贴 ⇒ 这些项仍属于
// `crate::lib_tests` 里那同一个 `mod tests` ⇒ 模块路径、`use`、可见性、**测试全名一字不变**
// （恒等判据＝`cargo test --features bluetooth --lib -- --list` 的 789 条用例名差集 0 行）。
// ⚠️ **本册必须与 `lib_tests.rs` 同级平铺**（不许挪进 `lib_tests/` 子目录）：册里到处是
// `include_str!("commands.rs")`、`include_str!("../gen/android/…")` 这类**相对本文件**的路径，
// 换目录会让它们整体偏移一位 —— 编译器会拒（不会静默），但那就不再是"逐字未变"的搬家，
// 恒等判据当场降级成"我读过觉得没变"。同目录先例：`protocol_tests.rs`。
// ⚠️ 册名以 `_tests.rs` 结尾也是被判据选定的：`transport_src_for_guards()` 那份"生产码全集"视图
// 只许装生产码，而登记对账守卫按 `_tests.rs` 后缀豁免测试分册（并进视图是最顺手却假绿的消红办法）。
    /// **好友申请必须"发出即登记、建链补发"**（用户真机："已发送"但对方什么都没收到）。
    ///
    /// 好友申请是**没有回执**的定向帧：链路正好在那一刻抖动（BLE 镜像互拨打断链路）时
    /// 它会静默丢失，而发送方界面依然显示「已发送，等待对方确认」。
    /// 现在：命令**先登记再发**；任何传输建链/Hello 补全时补发一次；
    /// 收到同意或拒绝（`forget_pending_request`）后清除 —— 所以不会无限重发。
    #[test]
    fn friend_request_survives_a_dropped_link() {
        let commands = all_commands_src();
        // ⚠️ 用**花括号配对切函数体**（`rust_fn_body`），不要写成 `&src[i..i + 1200]` 这种
        // 定长字节窗口：中文注释多，字节边界会落在码点中间 —— 实测过一次
        // `end byte index is not a char boundary` 直接把这条测试弄 panic（2026-10-14），
        // 而且窗口本身既可能截进下一个函数、也可能把要判的东西截在外面。
        let body = rust_fn_body(commands, "pub async fn send_friend_request(");
        assert!(
            !body.is_empty(),
            "函数体切出来是空 ⇒ 签名锚点没对上，这条判据在空转"
        );
        assert!(
            body.contains("pending_out_requests"),
            "命令必须**先登记**再发（丢了才知道要补发）"
        );
        assert!(
            body.contains("send_friend_request_via_link"),
            "发送逻辑要复用同一个实现（补发走的是同一条路径）"
        );
        let transport = crate::network::transport_src_for_guards();
        assert!(
            transport.contains("pub async fn flush_pending_friend_request("),
            "必须有补发入口"
        );
        assert!(
            transport.contains("flush_pending_friend_request(state, &device_id).await;"),
            "建链/Hello 补全时必须调用补发（所有传输的建链都会走到那里）"
        );
        let forget = rust_fn_body(&transport, "pub fn forget_pending_request(");
        assert!(
            forget.contains("pending_out_requests"),
            "收到同意/拒绝后必须清掉登记，否则会一直补发"
        );
        // 补发的**限频**必须真的接在那条纯函数判定上，并且成功后要记下本次时刻 ——
        // 内核写得再对，没人调 / 调了不记时刻，行为就等于没有（2026-10-14 真机：
        // 每轮心跳（5s）补发一份新 message_id 的信封 ⇒ 对端连续弹出很多条）。
        let flush = rust_fn_body(&transport, "pub async fn flush_pending_friend_request(");
        let flush_f = code_flat(&flush);
        assert!(
            flush_f.contains("friend_request_flush_decision(entry,now,MIN_INTERVAL_MS)"),
            "补发必须走 `friend_request_flush_decision` 那个判定（锁内只判定、不跨 await 持锁）"
        );
        assert!(
            flush_f.contains(".and_modify(|e|e.1=now)") && flush_f.contains("ifdecision==FriendRequestFlush::Nothing{return;}"),
            "发送成功后必须记下本次补发时刻，且 Nothing 时必须立刻返回 —— 少任一半都拦不住每轮心跳重发"
        );
        // 间隔的**数值**也要钉在用它的那处：行为判据传的是自变量，改这个常量它管不着，
        // 而改成 0 就等价于回到"每轮心跳补发一份"（那条真机缺陷的原始形状）。
        assert!(
            flush_f.contains("constMIN_INTERVAL_MS:i64=30_000;"),
            "补发最小间隔必须是 30s 这一档（心跳是 5s，间隔小于它就等于没限频）"
        );
    }

    /// **TST-04（审计）行为半：被拒申请必须连出站登记一起从库里清掉。**
    ///
    /// 真实缺陷：FriendReject 臂原先只清**入站**那一张 ⇒ `flush_pending_friend_request`
    /// 每次建链都把已被拒绝的申请再发一遍，对方的「新朋友」里那条永远删不掉。
    /// `forget_pending_request` 现在清内存两张表 + 库两处登记 —— 这里把库那半的行为
    /// 钉死（内存表的状态机由接线半的形状判据看）：写进去 → forget → 读不回。
    /// 重启也不许端回来：这两处登记的恢复源就是这两张库行。
    #[test]
    fn forgotten_friend_reject_clears_both_ledger_rows() {
        use crate::db;
        let conn = rusqlite::Connection::open_in_memory().expect("内存库");
        conn.execute_batch(db::SCHEMA).expect("建 schema");

        // 入站：对方发来的申请（FriendReject 到达时要清它）。
        let inbound = crate::state::PendingRequest {
            from: "peer-r".into(),
            from_nickname: "R".into(),
            from_avatar: None,
            ts: 1_700_000_000_000,
            request_id: 1_700_000_000_000,
        };
        db::put_friend_request(&conn, &inbound).expect("写入站");
        assert!(
            db::get_friend_request(&conn, "peer-r").unwrap().is_some(),
            "前置：入站申请必须真的进了库"
        );

        // 出站：我方发出去、正在等回执的登记（**漏清它就是反复重发的原始缺陷**）。
        let outbound = crate::db::OutgoingFriendRequest {
            peer: "peer-r".into(),
            first_at: 1_700_000_000_000,
            last_sent_at: 1_700_000_000_000,
            status: "waiting".into(),
            withdraw_confirmed: false,
            withdraw_attempts: 0,
            withdraw_last_at: 0,
        };
        db::put_outgoing_friend_request(&conn, &outbound).expect("写出站");
        assert!(
            db::get_outgoing_friend_request(&conn, "peer-r").unwrap().is_some(),
            "前置：出站登记必须真的进了库"
        );

        // forget 两处（与 forget_pending_request 的库半同款调用）。
        db::forget_friend_request(&conn, "peer-r").expect("清入站");
        db::forget_outgoing_friend_request(&conn, "peer-r").expect("清出站");
        assert!(
            db::get_friend_request(&conn, "peer-r").unwrap().is_none(),
            "入站申请还在库里 ⇒ 重启后新朋友里又冒出来"
        );
        assert!(
            db::get_outgoing_friend_request(&conn, "peer-r").unwrap().is_none(),
            "出站登记还在库里 ⇒ 每次建链 flush 都把被拒申请再发一遍（TST-04 原始缺陷形状）"
        );
    }

    /// **TST-04（审计）接线半：FriendReject 臂必须走 `forget_pending_request` 这个家**，
    /// 且不许在臂里手抄清表 —— 家里清几张表是那一份事实，臂里手抄正是"只清一张"
    /// 缺陷的原始形状。
    #[test]
    fn friend_reject_arm_forgets_via_the_single_home() {
        // ⚠️ 臂体住在 `transport/handle_identity.rs`（transport.rs:1647 include!），
        // **不在** `transport_src_for_guards()` 视图里 —— 那份全集刻意不并它
        // （视图纪律：漏登记是假绿，但也别为一条判据把共享视图变宽）。
        // 这里直接读分册本体切函数体。
        let identity = include_str!("network/transport/handle_identity.rs");
        let body = rust_fn_body(identity, "async fn handle_identity_and_friend_messages(");
        assert!(!body.is_empty(), "分册函数切不出来 ⇒ 锚点失效，判据在空转");
        let flat_body = code_flat(&body);
        // 臂体 = FriendReject 变体臂到下一个变体臂（FriendRemove）之间。
        let start = flat_body
            .find("Message::FriendReject{from,to}=>")
            .expect("FriendReject 臂不见了 ⇒ 判据锚点要跟着改");
        let end = flat_body[start..]
            .find("Message::FriendRemove")
            .expect("找不到下一个臂 ⇒ 臂体切分锚点要跟着改");
        let arm = &flat_body[start..start + end];
        assert!(
            arm.contains("forget_pending_request(state,&from)"),
            "FriendReject 臂必须走 forget_pending_request 这个家 —— 它一次清内存两张表 + \
             库两处登记；绕开家 = 回到只清一张的缺陷形状"
        );
        assert!(
            !arm.contains("pending_requests") && !arm.contains("pending_out_requests"),
            "臂里不许手抄清表（TST-04 的原始缺陷就是臂里只清了入站那张）"
        );
        // 事件也要发：前端「新朋友」列表靠它把那条申请摘掉。
        assert!(
            arm.contains("friend-rejected"),
            "FriendReject 臂必须 emit friend-rejected，否则前端列表不知道要摘"
        );
    }

    /// **每一条"同意好友"的路径都必须清掉那条申请**。
    ///
    /// 真实缺陷（用户 2026-09-12 真机实测）：双方互发过申请时，A 点了同意，B 的「新朋友」里
    /// 那条申请**还在** —— 直连路径（`Message::FriendAccept`）只加了好友、忘了清 pending，
    /// 而跨跳路径（`GossipKind::FriendAccept`）清了。同一件事两条路径行为不一致，
    /// 表现成"有时候会清、有时候不清"。这里把"两条路径都要清"钉死。
    #[test]
    fn every_friend_accept_path_forgets_the_pending_request() {
        let transport = crate::network::transport_src_for_guards();
        let transport_f = code_flat(&transport);
        // 2026-09-28 复审改的形状：原先两条链路各写一遍"清哪几张表 + 要不要通知"，
        // 而**直连那一条既漏了出站登记、也漏了去重门控** ⇒ 收成一个 `apply_friend_accept`。
        // 判据因此从"两处各数一遍调用"改成"两条链路都走这个家 + 这个家自己做那两件事"
        // —— 更严：少一条消费者当场红，家里少一件事也当场红。
        assert_eq!(
            transport_f.matches("apply_friend_accept(state,&from,").count(),
            2,
            "两条 FriendAccept 路径（直连 `Message::FriendAccept` + 跨跳 `GossipKind::FriendAccept`）\
             都必须走同一个家 —— 各写一遍正是这次抓到的缺陷形状"
        );
        let home = rust_fn_body(&transport, "pub(crate) fn apply_friend_accept(");
        let home_f = code_flat(&home);
        assert!(
            home_f.contains("forget_pending_request(state,from)"),
            "这个家必须清那条申请（入站与出站两张表都在 `forget_pending_request` 里）"
        );
        assert!(
            home_f.contains("ifwas_friend{") && home_f.contains("show_if_enabled(state"),
            "通知要由 `was_friend` 门控 —— 重复投递不许刷屏（直连那条原先没有这一格）"
        );
        let commands = all_commands_src();
        let commands_f = code_flat(commands);
        assert_eq!(
            commands_f
                .matches("forget_pending_request(s,peer_id)")
                .count(),
            1,
            "`respond_friend_request` 的同意路径也要走同一个助手（别各写一遍）"
        );
        let helper = rust_fn_body(&transport, "pub fn forget_pending_request(");
        assert!(
            helper.contains("remove(peer_id)"),
            "助手必须真的把内存态的 pending 删掉"
        );
    }

    /// **网络路径的「好友同意」必须先证明"我方求过"**（2026-10-29 全仓审计 SEC-01）。
    ///
    /// 纯函数真值表在 `handshake_tests.rs` 里；这一条钉的是**接线与顺序**——闸必须在写库之前、
    /// 必须查出站那张表。少任一半，`FriendAccept` 又会变成"对端自助获得本机信任"。
    #[test]
    fn network_friend_accept_must_prove_we_asked_first() {
        let transport = crate::network::transport_src_for_guards();
        let home = rust_fn_body(&transport, "pub(crate) fn apply_friend_accept(");
        let home_f = code_flat(&home);
        let gate = home_f
            .find("friend_accept_is_expected(was_friend,has_pending_out)")
            .expect("这个家必须先问那道闸（判据是纯函数 `friend_accept_is_expected`）");
        let write = home_f
            .find("db::add_friend(")
            .expect("找不到落库点 ⇒ 守卫会空转");
        assert!(gate < write, "闸必须在 `db::add_friend` **之前**（写在后面等于没闸）");
        assert!(
            home_f.contains("pending_out_requests"),
            "查的必须是**出站**那张表；`pending_requests` 是入站（别人求我），拿它判会把合法同意全拒掉"
        );
        assert!(
            home_f.contains("FRIEND_ACCEPT_UNSOLICITED"),
            "拒绝时要留具名痕迹（否则'合法同意被拒'无从排查）"
        );
        // Gossip 锚点与 Hello 绑定必须同一把尺子：旧的写法是就地读 peers 的两把钥匙。
        assert_eq!(
            transport.matches("verified_peer_anchor(peers.get(&env.sender_id))").count(),
            1,
            "Gossip 锚点必须走 `verified_peer_anchor`（只认验签过的条目）"
        );
        assert_eq!(
            transport
                .matches(".map(|p| (p.ed25519_pubkey.clone(), p.x25519_pubkey.clone()))")
                .count(),
            1,
            "读两把钥匙的写法只允许留在 `verified_peer_anchor` 这一处（它带着验签过滤）；\
             长回第二处 = 又有了一条不过滤的锚点（那正是 announce 公钥能当锚点的形状）"
        );
    }

    /// **同一条好友申请重复到达，不许刷屏似地弹系统通知**（用户 2026-10-14 真机：
    /// 「正常聊天时群内加好友会弹出很多个，连续多条加好友的弹窗也有问题」）。
    ///
    /// 机制（逐行核对过，不是猜）：发送方在**每次建链补全和每次心跳**都会
    /// `flush_pending_friend_request`（`handle_identity.rs` 的两个调用点；心跳周期
    /// `dial.rs` 的 `HEARTBEAT_INTERVAL_SECS = 5`）重发一条**新 message_id** 的信封
    /// （`send_friend_request_via_link` 每次都 `build_envelope`），所以接收方两层去重
    /// （mesh `on_receive` + `GossipEngine::is_new(message_id)`）**结构上看不见重复**；
    /// 而接收侧原先把 `pending_requests.insert(..)` 的返回值丢掉 ⇒ 每一份都当成新申请
    /// 各 emit 一次事件、各弹一条系统通知。
    ///
    /// 这与 2026-09-28 那次给 `FriendAccept` 修掉的是**同一个形状**（直连缺门控、跨跳有门控），
    /// 修法也照那一次：两条路径收成一个家，事件照发（前端幂等刷新），
    /// **通知只按"本机是不是第一次握着这条申请"决定**。
    #[test]
    fn every_friend_request_path_notifies_only_on_first_sighting() {
        let transport = crate::network::transport_src_for_guards();
        let transport_f = code_flat(&transport);
        assert_eq!(
            transport_f.matches("apply_friend_request(state,").count(),
            2,
            "两条 FriendRequest 路径（直连 `Message::FriendRequest` + 跨跳 `GossipKind::FriendRequest`）\
             必须走同一个家 —— 各写一遍正是这次抓到的缺陷形状"
        );
        // 家之外不许再有人自己发这份事件 / 自己弹这条通知（"两处各写一遍"就是漂移的开始）。
        assert_eq!(
            transport.matches("emit(\"friend-request\"").count(),
            1,
            "`friend-request` 事件的发送点必须只有一处（在那个家里）——\
             两处各 emit 意味着两处可以各弹各的通知"
        );
        assert_eq!(
            transport_f.matches("show_click_if_enabled(state").count(),
            1,
            "好友申请的系统通知只许有一个发起点（在那个家里）"
        );
        let home = rust_fn_body(&transport, "pub(crate) async fn apply_friend_request(");
        let home_f = code_flat(&home);
        assert!(
            home_f.contains("ifwas_pending{") && home_f.contains("show_click_if_enabled(state"),
            "通知必须由『第一次握着这条申请』门控 —— 重复投递不许刷屏"
        );
        assert!(
            home_f.contains("auto_accept_if_already_friend(state,"),
            "自动同意也在那个家里做（两条路径都必须先做，别各写一遍）"
        );
        assert!(
            home_f.contains("pending_requests.lock()") && home_f.contains(".insert("),
            "这个家必须真的读 insert 的返回值来判定是不是首次（丢掉返回值就是本缺陷的原形）"
        );
        // 门控的**输入**也要钉住：形状判据管得住"有没有那个 if"，管不住"参数有没有写反"。
        // 实测过一条假绿：把 `prior.is_none()` 改成 `prior.is_some()`（判反 ⇒ 首次不弹、
        // 重复才弹）时，纯函数那条行为判据和上面几条形状判据都不红。
        assert!(
            home_f.contains("friend_request_arrival_decision(prior.is_none())"),
            "门控的输入必须是 insert 的返回值（None = 本机第一次握着这条申请）"
        );
        assert!(
            !home_f.contains("friend_request_arrival_decision(true)")
                && !home_f.contains("friend_request_arrival_decision(false)"),
            "不许把首次判定硬编码成常量 —— 那等于拆掉门控却留着判据的名字"
        );
    }

    /// **"申请人已经是我的好友"时，这条申请必须被自动同意**（双方关系必须收敛）。
    ///
    /// 真实缺陷（用户 2026-09-12 真机实测）：B 的好友列表里已经有 A，而 A 是**重置过的账号**、
    /// 列表里没有 B。A 发申请 → 旧实现只在 B 侧插一条 pending，而 `get_pending_requests`
    /// 又会把「申请人已是好友」的条目过滤掉（那是为了修「已经是好友了、申请还挂着」）
    /// ⇒ **两边都看不到、谁也加不上**；用户只能先把 B 里的 A 删掉再加回来。
    ///
    /// 用户给的规则：既然 B 那边已经把 A 当好友，就等于 B 已经同意了 —— 直接走完整的同意路径。
    #[test]
    fn friend_request_from_existing_friend_auto_accepts() {
        let transport = crate::network::transport_src_for_guards();
        let helper = rust_fn_body(&transport, "async fn auto_accept_if_already_friend(");
        assert!(
            helper.contains("db::get_friend") && helper.contains("accept_friend_request"),
            "自动同意必须：① 真的判『他是不是已经是我的好友』；② 走**同一个** accept 实现（别各写一遍）"
        );
        let calls = transport
            .matches("auto_accept_if_already_friend(state, ")
            .count();
        assert_eq!(
            calls, 1,
            "自动同意必须**只有一处**发起点 —— 且那一处是 `apply_friend_request` 这个家。\n\
             2026-10-14 之前的形状是两条 FriendRequest 路径各调一遍（共 2 处），那正是\
             「通知/登记各写一遍」能各自漂移的原因；现在两条路径都进同一个家\
             （由 every_friend_request_path_notifies_only_on_first_sighting 钉两条都走进来），\
             家内部做这一次自动同意 ⇒ 少一条消费者会红在那条上，这一条只需钉「没有第二处」。"
        );
        let home = rust_fn_body(&transport, "pub(crate) async fn apply_friend_request(");
        assert!(
            home.contains("auto_accept_if_already_friend(state, "),
            "这一次自动同意必须在那个家里（别把它挪到某一条路径上，那又回到两种行为）"
        );
        let commands = all_commands_src();
        assert_eq!(
            commands
                .matches("pub(crate) async fn accept_friend_request(")
                .count(),
            1,
            "『同意好友』只能有一份实现：两套路径不一致正是『单边好友关系』这类缺陷的温床"
        );
    }

    /// **`get_pending_requests` 必须按好友关系过滤**（用户明确要求的兜底规则）。
    #[test]
    fn pending_requests_exclude_existing_friends() {
        let commands = all_commands_src();
        // 锚点只到 `fn 名字(`：这条命令现在是 `async fn` + spawn_blocking（审计 R-18），
        // 钉 `pub fn` 会在**换形状而语义没变**时红 —— 要守的是"列表必须按好友关系过滤"。
        let body = rust_fn_body(commands, "fn get_pending_requests(");
        // 钉**那一句**而不是"函数里出现过这个词"：同一函数里现在有两处调用
        // （上面清陈行的那条 filter + 这里真正决定返回值的 retain），只钉词根的话
        // 改坏 retain、filter 那处仍带着词根 ⇒ 判据恒绿（2026-11-02 tag 的护栏分片就是这么红的）。
        assert!(
            body.contains("map.retain(|_, req| is_actionable_request(req, &friend_ids));"),
            "列表必须按好友关系过滤 —— 否则「已经是好友了申请还挂着」只能靠每条路径都记得清"
        );
        assert!(
            body.contains("!is_actionable_request(req, &friend_ids)"),
            "库里的陈行也要按同一判据清掉（A4），否则它会一直占着内存表的格位"
        );
        let pred = rust_fn_body(commands, "pub(crate) fn is_actionable_request(");
        assert!(
            pred.contains("!friend_ids.contains"),
            "判据必须是「不是好友才算待处理」"
        );
    }

    /// 好友身份锚点的**绑定来源**必须问同一道闸（#32 第一片）。
    ///
    /// 后果链：`friends.ed25519_pubkey` 是 Hello 的验签锚点（INV-P21）与安全码的输入，
    /// 现在还是公网中继电路的准入判据（`list_bound_friend_identities` 只看它非空）；
    /// 而写入是 fill-only —— 首写者永久胜出。此前 `upsert_peer` 要求 `keys_verified`，
    /// 三条"成为好友"的路径读的却是**同一张 `peers` 表**且不过闸 ⇒ 一次伪造的 UDP announce
    /// 就能永久钉死锚点（E2EE 被击穿之外，还多了一条"我们主动跨公网给它建电路"）。
    ///
    /// 三件判据：① 三处都走同一个 helper（闸只有一份）；② 写钥匙的直调只许出现在
    /// "自己问过闸"的那几处；③ **验签通过的握手都要打标，且打标要排在 `upsert_peer` 之后**
    /// —— 漏一条或排错序就是"验过签却不标"，让收紧后的锚点永远补不上
    /// （4.25.7 那次修的就是这个：三条握手打标不够，第四条在 `handle_message` 的 Hello 分支）。
    #[test]
    fn friend_identity_anchor_has_one_binding_rule() {
        let src = crate::network::transport_src_for_guards();
        assert_eq!(
            src.matches("bind_friend_keys_on_accept(").count(),
            3,
            "helper 定义 1 + 三条成为好友的路径各 1 = 3（少一处就是有人又写了一遍绑定逻辑）。\
             2026-09-28：直连与跨跳那两条已收进 `apply_friend_accept` 一个家 ⇒ 视图里\
             从 4 降到 3（定义 1 + 这个家 1 + 第三条路 1）。这一格**只许因为又有人绕开家而变大**"
        );
        // 2026-10-21 P0-01：闸的读取从“函数内再锁 peers”改成“调用方在 db 锁外取快照”。
        // 语义没放松：快照读取仍只有一份实现，且三个写入前调用点全都必须经过它。
        assert_eq!(
            src.matches("fn capture(state: &AppState").count(),
            1,
            "peers 快照读取只许一份实现（原 `peer_keys_trusted` 的那道闸）"
        );
        assert_eq!(
            src.matches("FriendKeySnapshot::capture(state").count(),
            3,
            "取快照只许三个写入前调用点：upsert_peer / apply_friend_accept / maybe_update_friend。\
             这三处都必须在 **db 锁之外**取快照 —— 持 db 再求 peers 会与 gossip 的 peers→db 构成 ABBA"
        );
        // "哪一列能绑"这条判据只许一份定义、且只被 accept helper 用一次。
        // （不能用全文出现次数：新加的单测也会调用它，那会把计数骗成"重复定义"。）
        assert_eq!(
            src.matches("fn acceptable_friend_keys(").count(),
            1,
            "两列两套规矩的判据只许一处定义"
        );
        let helper = rust_fn_body(&src, "fn bind_friend_keys_on_accept(");
        assert_eq!(
            code_flat(&helper)
                .matches("acceptable_friend_keys(")
                .count(),
            1,
            "accept helper 必须把判据委托给那一份定义，而不是自己再算一遍"
        );
        assert!(
            code_flat(&helper).contains("keys.verified"),
            "accept helper 必须消费调用方在 db 锁外取好的快照（keys.verified），不得自己再去求 peers"
        );
        assert_eq!(
            src.matches("mark_peer_keys_verified(").count(),
            5,
            "1 处定义 + 四处打标：入站首帧 / 出站握手 / BLE 包装 / **Hello 落进 handle_message \
             时 upsert_peer 之后那一次**。最后这条才是全 transport 通用的锚点升级点，\
             删掉它 = 第一次连上的好友永远绑不上身份（安全码算不出、中继永不准入且无报错）"
        );
        // 顺序判据：打标必须在 `upsert_peer` **之后**。`mark_peer_keys_verified` 在
        // `peers` 条目不存在时是空操作，而 `upsert_peer` 新建条目恒标 `keys_verified: false`，
        // 所以"先 upsert 再 mark"是唯一成立的次序 —— 反过来写不会报错，只会静默绑不上。
        // 2026-10-07：Hello 臂随身份族搬进 transport/handle_identity.rs ⇒ 开窗锚点跟着搬家。
        // 不跟着改会怎样：下面两条 .expect 直接红（不是静默变弱），所以这条红是搬家自己报出来的。
        let hello_branch = rust_fn_body(&src, "async fn handle_identity_and_friend_messages(");
        let upsert_at = hello_branch
            .find("upsert_peer(")
            .expect("handle_message 的 Hello 分支必须经 upsert_peer 登记 peers");
        let mark_at = hello_branch
            .find("mark_peer_keys_verified(")
            .expect("handle_message 的 Hello 分支必须给验签通过的 Hello 打标");
        assert!(
            upsert_at < mark_at,
            "打标必须排在 upsert_peer 之后：条目还不存在时 mark 是空操作（见其 ⚠️ 注释）"
        );
        // 写 friends 钥匙的**生产**调用点全集：accept helper、`upsert_peer`（自带闸）、
        // Gossip 那处以"这一封能解密"为持有证明的补齐（只准绑 x25519）。
        // 刻意不用全文计数 —— 单测也会调它，那会把"测试多了"误判成"逻辑重复了"。
        assert!(
            code_flat(&helper).contains("db::update_friend_pubkeys(conn,friend_id,"),
            "accept helper 必须经唯一的写入函数落库，不许自己拼 SQL"
        );
        let upsert = rust_fn_body(&src, "fn upsert_peer(");
        assert_eq!(
            code_flat(&upsert)
                .matches("db::update_friend_pubkeys(")
                .count(),
            1,
            "`upsert_peer` 只许一处写钥匙"
        );
        assert!(
            code_flat(&upsert).contains("FriendKeySnapshot::capture(state,device_id).verified"),
            "`upsert_peer` 那道闸不许拆 —— 它和 accept helper 问的是同一个判据"
        );
        let gossip = code_flat(include_str!("network/transport/gossip.rs"));
        assert!(
            gossip.contains(
                "db::update_friend_pubkeys(&dbc,&env.sender_id,Some(&env.sender_pubkey),None)"
            ),
            "Gossip 那处补齐只准绑 x25519；哪天改成也写 ed25519，就等于给未验签的来源开锚点"
        );
    }

    /// **v2 成员能力证明的接线与次序**（2026-12-18 Task 3 review）：
    /// ① `handle_identity` 的 Hello 臂必须 `upsert_peer` → `mark_peer_keys_verified` →
    ///    `remember_peer_v2_attestation(..., &hello_e, v2_attestation.as_ref())`，且只调一次；
    /// ② helper 必须先过 `v2_attestation_matches_identity` 与 `v2_attestation_peer_binding_ok`，
    ///    再把 `set_peer_v2_attestation` 落到库。
    ///
    /// 为什么钉源码：顺序/传参是纯接线语义，而 `AppState` 单测造不出来 ⇒ 删掉 helper 调用或把
    /// 落库挪到闸之前，行为测试仍可能全绿（写库只是静默不发生），但 v2 证明会绕过身份或未验签
    /// peer 被持久化。每条 `.expect` 都是非空转锚点：锚点消失就 panic，而不是静默通过。
    #[test]
    fn v2_attestation_wiring_and_ordering_are_pinned() {
        let src = crate::network::transport_src_for_guards();

        // ① handle_identity 的 Hello 臂：先 upsert + 打标，再带着已验签的 &hello_e 调 helper。
        let hello = rust_fn_body(&src, "async fn handle_identity_and_friend_messages(");
        let hello_flat = code_flat(&hello);
        let upsert_at = hello_flat
            .find("upsert_peer(state,&device_id,")
            .expect("Hello 臂的 upsert_peer 锚点不见了 ⇒ 接线守卫要跟着改");
        let mark_at = hello_flat
            .find("mark_peer_keys_verified(state,&device_id,&hello_x,&hello_e)")
            .expect("Hello 臂的 mark_peer_keys_verified 锚点不见了 ⇒ 接线守卫要跟着改");
        let remember_at = hello_flat
            .find("remember_peer_v2_attestation(state,&device_id,&hello_e,v2_attestation.as_ref(),)")
            .expect("Hello 臂必须用 &hello_e 与 v2_attestation.as_ref() 调 remember_peer_v2_attestation ⇒ 锚点不见了");
        assert!(
            upsert_at < mark_at,
            "打标必须排在 upsert_peer 之后（否则条目不存在时 mark 是空操作）"
        );
        assert!(
            mark_at < remember_at,
            "v2 证明落库必须排在 mark_peer_keys_verified 之后：证明只能绑定到刚验签的身份"
        );
        assert_eq!(
            hello_flat.matches("remember_peer_v2_attestation(").count(),
            1,
            "Hello 臂只许有一个 v2 证明落库调用点（重复调用会绕过单一入口）"
        );

        // ② helper 内部：身份/自签闸 + 已验签 peer 绑定闸都必须在写库之前。
        let helper = rust_fn_body(&src, "fn remember_peer_v2_attestation(");
        let helper_flat = code_flat(&helper);
        let identity_at = helper_flat
            .find("v2_attestation_matches_identity(")
            .expect("helper 必须调用 v2_attestation_matches_identity（锚点不见了）");
        let peer_at = helper_flat
            .find("v2_attestation_peer_binding_ok(")
            .expect("helper 必须调用 v2_attestation_peer_binding_ok（锚点不见了）");
        let set_at = helper_flat
            .find("set_peer_v2_attestation(")
            .expect("helper 必须调用 set_peer_v2_attestation（锚点不见了）");
        assert!(
            identity_at < set_at,
            "v2_attestation_matches_identity 必须排在 set_peer_v2_attestation 之前"
        );
        assert!(
            peer_at < set_at,
            "v2_attestation_peer_binding_ok 必须排在 set_peer_v2_attestation 之前（未验签/冲突 key 不得落库）"
        );
    }

    /// 真机链路：对方重装后公钥变了 → 我们的身份表只补空、不覆盖（INV-P11）→
    /// 用户按提示删好友重新加，`friends` 表那行没了，但 `verify_hello` 还会回落到
    /// **内存 `peers` 表**里广播学来的旧公钥 ⇒ Hello 一直被硬拒 ⇒ 消息与好友申请都进不来，
    /// **只有重启**（内存清空）才回落到 TOFU。
    ///
    /// 判据：两条解除关系的路径（本地删好友 / 对方发来 FriendRemove）都必须调用
    /// `forget_peer_identity`；并且给用户的提示必须写出**可行动的下一步**
    /// （否则用户只能自己猜，或者干脆重启）。
    #[test]
    fn removing_a_friend_also_drops_the_in_memory_identity_binding() {
        let cmd = all_commands_src();
        let body = rust_fn_body(cmd, "pub async fn remove_friend(");
        assert!(
            body.contains("forget_peer_identity"),
            "`remove_friend` 必须调 `forget_peer_identity` —— 只删 friends 表那一行，\
             内存里的旧公钥会继续当信任根用（症状：删了好友重新加也没用，必须重启）"
        );
        let tr = crate::network::transport_src_for_guards();
        // 对方解除关系那条路径（Message::FriendRemove）同样要清。
        // ★ 窗口开在**处理体**上（2026-10-07 该臂随身份族搬进 transport/handle_identity.rs）：
        //   直接在全集视图里 find("Message::FriendRemove {") 会先撞上 handle_message 的那条分发臂
        //   （`m @ (… | Message::FriendRemove { .. })`），往后 1,500 字符里没有 forget_peer_identity
        //   ⇒ 判据会红得像是"分支被删了"。注意**不覆盖 tr**：本测试后面还要用全集视图找别的锚点。
        // 按**字符边界**取窗口：`&s[i..i + 1500]` 在含中文的源码里会被切进多字节字符
        // （2026-10-29 实测：往同文件前面加几行就把切点挪进 `发` 的字节里，测试直接 panic）。
        fn char_window(s: &str, start: usize, len: usize) -> &str {
            let end = (start + len).min(s.len());
            let end = (start..=end)
                .rev()
                .find(|i| s.is_char_boundary(*i))
                .unwrap_or(start);
            &s[start..end]
        }
        let fam_body = rust_fn_body(&tr, "async fn handle_identity_and_friend_messages(");
        let start = fam_body
            .find("Message::FriendRemove {")
            .expect("必须还有 FriendRemove 分支（本护栏锚点）");
        let tail = &fam_body[start..];
        // 取一个足够覆盖该分支的窗口（分支实现变了也不会假绿：下面断言的锚点就在分支里）
        let branch = char_window(tail, 0, 1500);
        assert!(
            branch.contains("forget_peer_identity"),
            "收到 FriendRemove（对方删了我）时也要解除身份绑定，与 `remove_friend` 对称"
        );
        // 提示必须可行动：说清"删掉好友重新添加"且"不用重启"
        let warn = tr
            .find("fn warn_key_conflict_once")
            .expect("必须还有密钥冲突提示（本护栏锚点）");
        let warn_body = char_window(&tr, warn, 2000);
        assert!(
            warn_body.contains("重新添加") && warn_body.contains("不用重启"),
            "密钥变化的安全提示必须写清可行动的下一步（重新添加 + 不用重启）—— \
             只写「建议当面核对」等于把用户扔在原地"
        );
    }

    /// 好友重装换身份（2026-10-12 用户真机：装新包后密钥变了，文件全发不出去，
    /// 只能删好友重加）：**只有「对方是好友 + 新私钥 Hello 自验签通过」才允许登记
    /// 一键换钥候选**。
    ///
    /// 安全底线：未签名的 UDP announce 冲突、或连自验签都过不了的伪造 Hello 绝不能给出
    /// 「同步新密钥」入口 —— 那等于任何同 device_id 的广播都能冒名顶替（E2EE 被击穿）。
    /// 同一对候选密钥只通知一次（对端会反复重连，不去重就把界面刷爆）。
    #[test]
    fn key_rotation_candidate_requires_friend_and_new_key_self_signature() {
        let tr = crate::network::transport_src_for_guards();
        // ① verify_hello：登记点之前必须先过两道闸 —— 绑定值不一致 + 用**新公钥**自验签。
        let vh = rust_fn_body(&tr, "pub(crate) fn verify_hello(");
        let at = vh
            .find("record_key_rotation_candidate(state, device_id, x25519_pubkey, ed25519_pubkey)")
            .expect("公钥不一致且自验签通过时必须登记换钥候选（聊天横幅的数据源）");
        let before = code_flat(&vh[..at]);
        assert!(
            before.contains("ifletSome(expected)=bound.as_deref()")
                && before.contains("ifexpected!=ed25519_pubkey"),
            "必须先判『绑定值与自报值不一致』：一致是正常握手，不许登记候选"
        );
        assert!(
            before.contains("crypto::verify_signature(ed25519_pubkey,&hello_signing_bytes("),
            "登记前必须用**新公钥**（不是绑定的旧公钥）验本次 Hello 的自签名"
        );
        // ② 登记函数：好友门 + 同候选去重 + 仅新候选通知前端。
        let rec = rust_fn_body(&tr, "pub(crate) fn record_key_rotation_candidate(");
        assert!(
            rec.contains("db::get_friend(&dbc, device_id).is_none()"),
            "非好友的密钥冲突不进聊天界面（陌生节点不许刷换钥横幅）"
        );
        assert!(
            rec.contains("c.x25519_pubkey == x25519_pubkey")
                && rec.contains("c.ed25519_pubkey == ed25519_pubkey"),
            "同一对候选密钥必须去重（对端重连/重发 Hello 都会再报，不拦就反复 emit 刷界面）"
        );
        assert!(
            rec.contains(r#"emit("friend-key-changed", device_id)"#),
            "出现新候选必须通知前端刷新横幅"
        );
        // ③ 未签名的 announce 冲突不许走这个入口：全 transport 视图里登记点只能有一处调用。
        assert_eq!(
            tr.matches("record_key_rotation_candidate(state").count(),
            1,
            "换钥候选只能由 verify_hello（签名 Hello 路径）登记；\
             warn_key_conflict_once 那条未签名 announce 路径调了它就是给伪造广播开一键换钥门"
        );
        // ④ 列表命令只返回**仍是好友**的候选（删好友后横幅必须立刻消失）。
        let cmd = all_commands_src();
        // 锚点只到 `fn 名字(`：这条现在已经是 `async fn` + spawn_blocking（审计 R-18），
        // 钉 `pub fn` 会在"换形状而语义没变"时红。要守的是下面那三条判据，不是签名写法。
        let get = rust_fn_body(cmd, "fn get_friend_key_rotations(");
        assert!(
            get.contains("db::get_friend(&dbc, &device_id)"),
            "候选列表必须按好友表现滤：删除好友后该候选不能再出现在聊天界面"
        );
    }

    /// 用户确认换钥（`sync_friend_keys`）：候选必须真的观察到、对方必须仍是好友、
    /// 只许走**覆盖式**写入，而且两条信任腿（friends 行 + 内存 peers 旧绑定）必须一起换，
    /// 否则下一次 Hello 仍按旧公钥硬拒（症状：点了同步还是发不出去）。
    ///
    /// 与只填空的 `update_friend_pubkeys` 刻意分开：自动覆盖会击穿 E2EE，覆盖只能由
    /// 「自验签通过的候选 + 用户显式确认」触发。
    #[test]
    fn sync_friend_keys_replaces_both_trust_legs_under_explicit_confirm() {
        let cmd = all_commands_src();
        let body = rust_fn_body(cmd, "pub async fn sync_friend_keys(");
        assert!(
            body.contains("没有观察到这位好友的新密钥"),
            "没有候选（没观察到自验签通过的新密钥）必须拒绝 —— 命令绝不接受前端自报的公钥"
        );
        assert!(
            body.contains("对方已经不是好友了"),
            "落库前必须复查好友关系：候选可能是删除好友前留下的陈旧条目"
        );
        let flat = code_flat(&body);
        assert!(
            flat.contains("db::replace_friend_pubkeys("),
            "必须走覆盖式写入（候选已通过新私钥自验签 + 用户显式确认）"
        );
        assert!(
            !flat.contains("db::update_friend_pubkeys("),
            "不许走只填空的 update_friend_pubkeys：旧值非空时它什么都不改，同步就是假的"
        );
        assert!(
            body.contains("forget_peer_identity(s, &peer_id)"),
            "必须同时忘掉内存 peers 里的旧公钥/冲突标记，否则下一次 Hello 仍按旧绑定硬拒"
        );
        assert!(
            body.contains("pending_key_rotations") && body.contains("map.remove(&peer_id)"),
            "同步成功后必须从候选表移除，防止横幅残留/重复落库"
        );
        assert!(
            body.contains(r#"emit("friend-keys-synced", &peer_id)"#),
            "同步成功必须通知前端收起横幅并刷新"
        );
        // db 层：覆盖与只填空是两个函数，COALESCE 语义不许被悄悄改掉。
        let db = include_str!("db/friends.rs");
        let rep = rust_fn_body(db, "pub fn replace_friend_pubkeys(");
        assert!(
            rep.contains("UPDATE friends SET x25519_pubkey = ?2, ed25519_pubkey = ?3"),
            "覆盖式 SQL 必须两把公钥都写"
        );
        let fill = rust_fn_body(db, "pub fn update_friend_pubkeys(");
        assert!(
            fill.contains("COALESCE(x25519_pubkey, ?2)") && fill.contains("COALESCE(ed25519_pubkey, ?3)"),
            "只填空的路径必须保持 COALESCE（绝不覆盖已有绑定）"
        );
    }

    /// 换钥候选必须随**两条解除关系路径**一起清掉：本地 `remove_friend` 命令、
    /// 以及收到对方发来的 `FriendRemove`（handle_identity 分支）。少清任何一条，
    /// 关系都没了聊天顶部还挂着换钥横幅。
    #[test]
    fn pending_key_rotation_cleared_on_both_friend_removal_paths() {
        let cmd = all_commands_src();
        let remove = rust_fn_body(cmd, "pub async fn remove_friend(");
        assert!(
            remove.contains("pending_key_rotations"),
            "本地删好友必须连带清掉换钥候选（关系解除，横幅无意义）"
        );
        let tr = crate::network::transport_src_for_guards();
        let fam = rust_fn_body(&tr, "async fn handle_identity_and_friend_messages(");
        let start = fam
            .find("Message::FriendRemove {")
            .expect("FriendRemove 分支必须还在（本护栏锚点）");
        // ⚠️ 按**字符**取窗口，不按字节：这段源码里全是中文注释，`start + 1500` 会落到
        // 某个多字节字符中间 ⇒ 直接 panic（"not a char boundary"），10-31 改注释时实测撞到。
        let branch: String = fam[start..].chars().take(1500).collect();
        assert!(
            code_flat(&branch).contains("pending_key_rotations"),
            "收到对方解除关系也要清候选，与 remove_friend 命令对称"
        );
    }

    #[test]
    fn identity_consumers_share_the_anchored_resolver() {
        let transport = crate::network::transport_src_for_guards();
        let group_key = rust_fn_body(&transport, "async fn handle_group_key(");
        assert!(group_key.contains("resolve_effective_x25519(state, &from)"));
        assert!(!group_key.contains("peers.get(&from)"), "群密钥收端不得绕过好友锚点");

        let pending = include_str!("network/transport/pending_keys.rs");
        assert!(pending.contains("resolve_effective_x25519(state, peer_id)"));
        assert!(!pending.contains("peers.get(peer_id)"), "待发群密钥不得绕过好友锚点");

        let commands = all_commands_src();
        let safety = rust_fn_body(commands, "pub async fn get_safety_number(");
        assert!(safety.contains("resolve_peer_identity_bundle("));
        assert!(!safety.contains("get_friend_x25519("), "安全码不得再拼混合身份束");

        for file in [
            include_str!("network/file/send.rs"),
            include_str!("network/file/relay_push.rs"),
            include_str!("network/transport/handle_file.rs"),
            include_str!("network/transport/relay_file.rs"),
        ] {
            assert!(file.contains("resolve_effective_x25519("), "文件链必须复用统一取钥");
        }
    }

    /// 待处理好友申请的**持久化接线**（审计 A4）。
    ///
    /// 这一族失败的形状是"逻辑全绿、功能为零"：`db::put_friend_request` 写对了，但没人调它 ⇒
    /// 申请照样只活在内存里，重启就没了，而整套单测一条都不红（同仓先例：新后台作业缺接线判据）。
    /// 所以这里钉的是**接线**：落库那一格只有 1 个调用点、清掉那一格只有 1 个调用点、
    /// 恢复那一格在 setup 里恰好被调 1 次，而**恢复不许带通知**。
    #[test]
    fn pending_friend_requests_are_written_forgotten_and_restored_exactly_once() {
        let transport = crate::network::transport_src_for_guards();
        // ① 入站那一臂：落库紧跟在内存登记之后（写库失败留痕，不许 `.ok()` 吞掉）。
        let home = rust_fn_body(&transport, "pub(crate) async fn apply_friend_request(");
        let home_f = code_flat(&home);
        assert_eq!(
            home_f.matches("db::put_friend_request(&dbc,&req)").count(),
            1,
            "申请必须落库，且调用点只有一处"
        );
        assert!(
            home_f.contains("log_write_failure(&state.logger,\"put_friend_request\",e)"),
            "落库失败必须留痕（这条路径原先只在内存里，重启即失）"
        );
        // ② 清掉那一格：内存与库必须在同一个家里一起清，否则重启把它端回来。
        let forget = rust_fn_body(&transport, "pub fn forget_pending_request(");
        let forget_f = code_flat(&forget);
        assert_eq!(
            forget_f.matches("db::forget_friend_request(&dbc,peer_id)").count(),
            1,
            "`forget_pending_request` 必须连带删库里那一行（三个调用点都走这个家）"
        );
        // ③ 恢复那一格：只填表 —— 带 emit 或带通知就是"重启又弹一遍"（用户明确禁止的那格）。
        let restore = rust_fn_body(&transport, "pub(crate) fn restore_pending_requests(");
        let restore_f = code_flat(&restore);
        assert!(
            restore_f.contains("db::list_friend_requests(&dbc)"),
            "恢复必须从库里读，不许只靠内存（A4 要的是真实持久化证据）"
        );
        assert!(!restore_f.contains("emit("), "恢复不许发事件：界面自己会拉一次列表");
        assert!(
            !restore_f.contains("show_if_enabled(") && !restore_f.contains("show_click_if_enabled("),
            "恢复不许弹系统通知（同一条申请重启一次弹一次是这次立案的症状）"
        );
        assert!(
            restore_f.contains("pending_friend_request_admitted("),
            "恢复也要过那张表的条数上限（载荷由不可信对端控制，STB-02）"
        );
        // ④ 接线：setup 里恰好调一次，且在 `app.manage` 之后（库已开、联网补发未开始）。
        let lib = include_str!("lib.rs");
        let lib_f = code_flat(lib);
        assert_eq!(
            lib_f
                .matches("crate::network::transport::restore_pending_requests(&state)")
                .count(),
            1,
            "恢复只允许一个调用点，而且必须真的被接上（少这一格整套功能就是零）"
        );
        let at_restore = lib_f
            .find("crate::network::transport::restore_pending_requests(&state)")
            .unwrap();
        let at_manage = lib_f.find("app.manage(state.clone())").unwrap();
        assert!(
            at_restore > at_manage,
            "恢复必须排在 `manage` 之后（`at_restore={at_restore} at_manage={at_manage}）"
        );
        // ⑤ 清除数据那一趟必须把这批键一起抹掉：内存 `clear()` 在同一处，两边不同步就是
        //   "刚清完，重启又冒出一排申请"。
        let cmd = all_commands_src();
        let cmd_f = code_flat(cmd);
        assert_eq!(
            cmd_f.matches("db::clear_friend_requests(&dbc)").count(),
            1,
            "`clear_all_data` 必须连带清掉待处理申请那一批 settings 键"
        );
        // ⑥ 正控：`is_actionable_request` 那条过滤也要把库里那一行删掉（否则那一行一直占格位）。
        let pending_fn = rust_fn_body(cmd, "fn get_pending_requests(");
        let pending_f = code_flat(&pending_fn);
        assert!(
            pending_f.contains("db::forget_friend_request(&dbc,id)"),
            "被好友关系过滤掉的申请必须连库里那一行一起删"
        );
    }

    /// 好友被同意后，**发起方**也必须有自己的会话行（审计 A10）。
    ///
    /// 原形状：同意方在自己的 `accept_friend_request` 里建，而发起方这条回执路径只加好友、
    /// 不建会话 ⇒ 同一件事两条路径行为不一致，发起方要点开聊天只能等对方先发消息。
    /// 这里钉的是"回执那一臂真的调了幂等的那把 `ensure_conversation`，而且失败留痕"。
    #[test]
    fn the_friend_accept_path_creates_the_conversation_on_the_initiating_side_too() {
        let transport = crate::network::transport_src_for_guards();
        let home = rust_fn_body(&transport, "pub(crate) fn apply_friend_accept(");
        let home_f = code_flat(&home);
        assert_eq!(
            home_f
                .matches("db::ensure_conversation(&dbc,from,\"single\",&name,None)")
                .count(),
            1,
            "回执这一臂必须建 1:1 会话行（`INSERT OR IGNORE` ⇒ 重复回执只有一行）"
        );
        assert!(
            home_f.contains("log_write_failure(&state.logger,\"ensure_conversation\",e)"),
            "建会话失败必须留痕，不许 `.ok()` 吞掉（吞掉就是「界面里根本没这个会话」而日志一字不记）"
        );
        // 两条 FriendAccept 路径仍然只有这一个家（判据与上一条测试同一口径，防止旁路又写一份）
        assert_eq!(
            code_flat(&transport)
                .matches("apply_friend_accept(state,&from,")
                .count(),
            2,
            "直连与跨跳两条都必须走这个家"
        );
    }

/// 好友同意链路的**失败**要留痕（F-FRN-001 的「有 warn 无码」+ F-FRN-003 的残余）。
///
/// 三处此前都是自由文本 warn，按码筛不出来：
/// ① 收到「已是好友」的申请后自动同意失败；② 同意回执补发次数/窗口用尽；③ 单次补发失败。
/// ② 正是 F-FRN-003 记的那个结局：本地放弃之后，**对方那条 pending 申请可能仍挂着** ——
/// 没有这一行，支持侧只能猜"对方为什么一直显示待通过"。
#[test]
fn friend_accept_failures_carry_named_codes() {
    let src = include_str!("network/transport/handshake.rs");
    for code in [
        "code=FRIEND_AUTO_ACCEPT_FAILED",
        "code=FRIEND_ACCEPT_RETRY_EXHAUSTED",
        "code=FRIEND_ACCEPT_RETRY_FAILED",
    ] {
        assert_eq!(src.matches(code).count(), 1, "{code} 的出现次数不是 1（留痕被删或重复）");
    }
    // 配对：码必须与它描述的那句在同一个 format!/warn 里（不能只把码写在别处注释里）
    assert!(src.contains("code=FRIEND_ACCEPT_RETRY_EXHAUSTED peer={peer_id} 好友同意回执补发结束"));
    assert!(src.contains("code=FRIEND_ACCEPT_RETRY_FAILED peer={peer_id} [FRIEND] 补发好友同意回执失败"));
}
