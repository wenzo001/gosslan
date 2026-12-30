// 职责边界：
// - `lib_tests.rs` 测试分册之11 —— 投递形状：未知帧容忍、离线仍列出、群密钥先于群消息、发送成功后才落身份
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
    /// **INV-P24 第 1 条：未知帧类型必须降级，不得成为连接错误**（ADR-0007 落地①）。
    ///
    /// 为什么只能钉源码：这条的行为是"什么都没发生"—— 没有测试会因为**缺少**它而失败，
    /// 而它的缺失后果极重：新版本上线任何一种新帧，老设备不是少收一条消息，
    /// 而是**跟新设备连不上**（反序列化失败 → io::Error → reader 退出 → 重连再失败）。
    /// 同时**握手首帧不许降级**：未认证的连接没有"看不懂就放过"的理由。
    #[test]
    fn unknown_wire_frame_is_tolerated_after_auth() {
        let out = code_flat(include_str!("network/transport/outbound.rs"));
        assert!(
            out.contains("Err(e)ife.to_string().starts_with(\"unknownvariant\")"),
            "未知变体必须由 serde 自己的措辞识别（不维护第二份类型清单，清单会漂移）"
        );
        assert!(
            out.contains("Ok(Message::Unknown{wire_type:tag})"),
            "未知 type 必须降级成 Message::Unknown"
        );
        assert!(
            out.contains("fnread_frame") && out.contains("decode_frame(&buf)"),
            "数据面 read_frame 必须走 decode_frame，否则降级形同不存在"
        );
        let preauth = rust_fn_body(
            include_str!("network/transport/outbound.rs"),
            "async fn read_frame_preauth",
        );
        assert!(
            !preauth.contains("decode_frame"),
            "握手首帧不得降级：非 Hello / 看不懂的帧在认证前就该拒掉"
        );
        let agg = code_flat(&crate::network::transport_src_for_guards());
        assert!(
            agg.contains("Message::Unknown{wire_type}=>{"),
            "handle_message 必须有 Unknown 分支（忽略 + 节流日志），否则会退化成 panic 或误判"
        );
    }

    /// **老端收到撤回好友申请帧的实际行为**：丢弃这一帧，不断链、不重投。
    ///
    /// 这是上面那条源码判据的**行为证据**：用一帧"已知 type=gossip、嵌套 kind 不认识"
    /// 的原始字节跑真正的 `decode_frame`。老端的 `GossipKind` 就是缺这个变体，
    /// 解析会报 `unknown variant ...` ⇒ 被降级成 `Message::Unknown`，而不是 `Err`。
    #[test]
    fn an_old_client_drops_an_unknown_gossip_kind_instead_of_breaking_the_link() {
        let raw = br#"{"type":"gossip","envelope":{
            "message_id":"m1","sender_id":"peer-a","nonce":"n1",
            "sender_pubkey":"x25519-a","sender_ed25519":"ed-a","sender_sig":"sig",
            "ttl":3,"kind":"future_friend_kind",
            "payload":"","ts":1,"encrypted":false
        }}"#;
        let decoded = crate::network::transport::decode_frame(raw);
        match decoded {
            Ok(crate::protocol::Message::Unknown { wire_type }) => {
                assert_eq!(wire_type, "gossip", "外层 type 认得出，内层变体认不出");
            }
            Ok(other) => panic!("老端不该解析出已知变体：{other:?}"),
            Err(e) => panic!("老端收到未知 kind 不许变成连接错误（会拆链）：{e}"),
        }
    }

    /// **老端明确没声明撤回能力时，一条撤回帧都不许再补发**。
    ///
    /// 行为证据在上一条（老端收到会说 `Message::Unknown` 并丢弃）。这里钉住发送侧：
    /// `Some(false)` 分支必须先把 peer 移出补发队列再 `return`，不得落到
    /// `Some(true)` 的发送路径 —— 否则"老端丢帧"只会变成"我们无限重试它"。
    #[test]
    fn a_peer_that_never_advertised_withdraw_gets_no_replays() {
        let body = rust_fn_body(
            include_str!("network/transport/handshake.rs"),
            "pub async fn flush_pending_friend_withdraw(",
        );
        let flat = code_flat(&body);
        let unsupported = flat
            .find("Some(false)")
            .expect("必须区分『对端明确未声明』与『还没学到』");
        let supported = flat
            .find("Some(true)")
            .expect("必须有『能力位已声明』的发送分支");
        assert!(
            unsupported < supported,
            "不支持的分支必须先于发送分支（否则会先发出去再判）"
        );
        let stop = &flat[unsupported..supported];
        assert!(
            stop.contains("remove(peer_id)"),
            "停发时必须从补发队列移除，否则下一次 Hello 还会再来一遍"
        );
        assert!(
            stop.contains("return"),
            "停发分支必须直接返回，不得落到发送逻辑"
        );
        assert!(
            !stop.contains("send_friend_withdraw_via_link"),
            "对端没这一位时一条撤回帧都不发"
        );
    }

    /// **掉线的节点要留在发现列表里，但不能算"在线"**（两个坑必须同时躲开）。
    ///
    /// 2026-09-12 真机（用户 4.2.11，只开蓝牙）：**手机能看到 Mac（"已发现未建联"），
    /// Mac 里安卓什么都不显示**。根因是链路一断就把节点条目删了 —— BLE 上
    /// "连上 → 被对端按指定拨号方退让 → 断开"是常态，Mac 刚学到身份就被删，
    /// 「添加好友」列表里只闪一下，用户根本点不到。
    ///
    /// 反过来，如果只是"保留条目"而沿用旧的「在 peers 表里就算在线」判据，
    /// 就会把复核抓到过的那个 High 缺陷重新引入（一次"连过又掉线"的节点永久在线）。
    /// 所以两件事必须一起成立：**条目保留**（`mark_peer_offline` 不删 peer）+
    /// **在线看 last_seen 新鲜度**（`friend_is_online`）。
    #[test]
    fn offline_peer_stays_listed_but_is_not_online() {
        let transport = crate::network::transport_src_for_guards();
        let body = rust_fn_body(&transport, "pub(crate) async fn mark_peer_offline(");
        assert!(
            !body.contains("remove(device_id)"),
            "链路断了**不能**立刻删节点条目：BLE 上「连上→退让→断开」是常态，\
             删掉的话「添加好友」列表里对端只闪一下（真机症状）"
        );
        assert!(
            body.contains("clear_conv_link"),
            "链路快照必须立刻清掉 —— 否则聊天头部会一直显示「桥接 N」（用户实测过）"
        );

        let commands = all_commands_src();
        assert!(
            commands.contains("fn friend_is_online("),
            "在线判据必须是独立纯函数（可单测、可护栏）"
        );
        assert!(
            commands
                .contains("friend_is_online(last_seen, now, active_links.contains(&f.device_id))"),
            "get_friends 必须走 friend_is_online：**只看「在不在节点表里」会让刚掉线的节点\
             保持在线的假象**（就是那个 High 缺陷）"
        );
        assert!(
            !commands.contains("f.online = peers.contains_key(&f.device_id)"),
            "旧的 presence 判据不得复活（条目现在会被保留，presence 不再等价于在线）"
        );
    }

    /// **在途文件不能被当成"已被清理"**（用户 2026-09-14：群里收图时好时坏，点几次/
    /// 等一会儿/重发才出来）。
    ///
    /// 接收方在 FileDone 之前写的是 <transfer_id>.part，final 路径尚不存在。若
    /// resolve_media_path 直接报 Gone，前端会把"正在接收"的图片标成「已被清理」并缓存。
    #[test]
    fn in_flight_media_is_not_reported_as_deleted() {
        let commands = all_commands_src();
        let body = rust_fn_body(commands, "fn resolve_media_path(");
        assert!(
            body.contains("file_receivers")
                && body.contains("group_file_receivers")
                && body.contains("仍在接收"),
            "缺失的 final 文件必须先在途判定（file_receivers / group_file_receivers），在途报 Unknown 而不是 Gone"
        );
    }

    /// **链路徽标与在线状态必须"实时"**（用户 2026-09-14：两边全在局域网，却显示「已桥接」，
    /// 且好友在线状态不实时）。
    ///
    /// 两个必须同时成立的判据：
    /// 1. get_conv_link 有直连时按**此刻实际选路**返回 hop=0，不再回放"上一条消息"的快照；
    /// 2. peers-updated 要带上每个节点的活跃链路（link 字段），前端才能把"有链路但广播没收到"
    ///    的节点也算在线（与后端 friend_is_online 同口径）。
    #[test]
    fn link_badge_and_presence_are_live() {
        let commands = all_commands_src();
        let body = rust_fn_body(commands, "pub async fn get_conv_link(");
        assert!(
            body.contains("has_link") && body.contains("hop: 0"),
            "有直连时 get_conv_link 必须以实时链路 + hop=0 返回，不能回放消息快照"
        );
        let state = include_str!("state.rs");
        assert!(
            state.contains("p.link = best_link_kind(&kinds)"),
            "peers-updated 必须带上活跃链路（link 字段），否则前端判不出「有链路但广播缺席」的在线"
        );
    }

    /// 任务的两条写命令必须**只在发送成功之后**打一行带 `task=` 的日志（第二阶段 §29）。
    ///
    /// 为什么以前是零：现算过，`src-tauri/src/commands` 里 29 处 `logger.` 调用**无一与任务有关**，
    /// 全仓日志密度都堆在网络层（ble 51 / transport 47 / file 13）⇒ "任务没同步过去"只能靠比对
    /// 两侧的库来定位死在哪一段。判据取**顺序 + 内容 + 不泄漏**三件，不是"那串字面量在不在"：
    /// - 日志早于 `send_group_payload(` ⇒ 会记出一条其实没建成的任务（与"emit 必须由写库成功门控"同族）；
    /// - 少任一行的标记 ⇒ 任务链退回零可观测；
    /// - 格式串里出现 `{title}` 或 `description` ⇒ 用户内容进日志（同"token 值不得入日志"那一族约束）。
    #[test]
    fn todo_commands_log_identity_only_after_the_send_succeeded() {
        let commands = all_commands_src();
        for (head, marker) in [
            ("pub async fn send_group_todo(", "群任务已建 task="),
            ("pub async fn update_group_todo(", "群任务已改 task="),
        ] {
            let body = rust_fn_body(commands, head);
            let send = body.find("send_group_payload(").unwrap_or_else(|| {
                panic!("{head} 里找不到 send_group_payload ⇒ 形状变了，这条判据要跟着改")
            });
            let log = body.find(marker).unwrap_or_else(|| {
                panic!("{head} 没有打「{marker}」⇒ 任务生命周期又回到零日志（§29）")
            });
            assert!(
                send < log,
                "{head} 的日志早于发送：会记出一条其实没成功的任务"
            );
            let logged = &body[log..(log + 400).min(body.len())];
            // ⚠️ 这里查的是**真实泄漏形状**而不是字面量 `{title}`：非空转实测过，
            // 只查 `{title}` 时"把 payload.title 用 {} 铺进日志"这种坏法完全抓不到（退码仍 0），
            // 那条 clause 等于装饰。故三种写法都堵：字段访问 `.title`、行内捕获 `{title}`、描述字段。
            assert!(
                !logged.contains(".title")
                    && !logged.contains("{title}")
                    && !logged.contains("description"),
                "{head} 的任务日志把用户内容（标题/描述）铺进了日志行"
            );
        }
        // 内核自 emit 之后必须留一行痕迹：双实例 harness 没有任何入口让应用自己执行动作，
        // 所以「A 为什么看得见自己发的那条」只能靠这一行来判（否则永远是循环论证）。
        // 判据仍取顺序：痕迹早于 emit 就成了"还没通知就先记账"，与上面那条同族。
        let kernel = rust_fn_body(commands, "async fn send_group_payload(");
        let emit = kernel
            .find(r#"emit("message-received""#)
            .expect("群发送内核没有回送本机窗口 ⇒ #82 那格修复被移走了");
        let klog = kernel
            .find("群消息已回送本机窗口 msg=")
            .expect("群发送内核回送后没留痕 ⇒ harness 无法判「本端确实被通知」（§29）");
        assert!(
            emit < klog,
            "自 emit 的痕迹早于 emit 本身：会记出一条其实没通知出去的消息"
        );
    }

    /// 群密钥必须**先于**群消息补发；拨号建链 / Hello 整份重新登记共同群（2026-09-24 RC2），
    /// 心跳只复送一次「已入队未确认」与失败 pending 的群钥（§8.9 / 场景 24 禁全量重发）。
    ///
    /// 三个触发点顺序错任何一处，表现都一样：`handle_gossip` 在解密之前就把 msg_id 登进
    /// 去重表 ⇒ 密钥后到时那条群消息已经被"见过"挡掉，之后 group_outbox 重发多少次都
    /// 没有消费者（而且行还会在窗口到期时被删掉）。这条只能钉接线 —— 判据本身没有纯函数，
    /// 是三步调用的先后。
    #[test]
    fn group_keys_always_precede_group_messages() {
        let flat = code_flat(&crate::network::transport_src_for_guards());
        // 只数**调用**（`state,&xxx)` 这种实参形状）：函数定义那行 `state: &AppState` 也含同样的前缀，
        // 按前缀数会多数一次 ⇒ 判据必须是"调用点"的完整形状。
        let calls = flat
            .matches("requeue_group_keys_for_peer(state,&peer_id);")
            .count()
            + flat
                .matches("requeue_group_keys_for_peer(state,&device_id);")
                .count();
        assert_eq!(
            calls, 2,
            "两处整份同步触发点（拨号建链 / Hello）都要重新登记全部共同群；少一处 = 那条\\
             路径上链路抖动丢过的 GroupKey 可能永远不再发。心跳不得再调用它做全量登记"
        );
        let view = crate::network::transport_src_for_guards();
        let identity = rust_fn_body(&view, "async fn handle_identity_and_friend_messages(");
        let (hello, heartbeat) = identity
            .split_once("Message::Heartbeat {")
            .expect("Hello / Heartbeat 分界不见了");
        assert!(
            hello.contains("requeue_group_keys_for_peer(state, &device_id);"),
            "Hello 必须整份重新登记该 peer 的共同群（含离线 backlog）"
        );
        assert!(
            !heartbeat.contains("requeue_group_keys_for_peer("),
            "心跳路径出现 requeue_group_keys_for_peer ⇒ 每 5s 把每个共享群群钥全量重发，\\
             违反 §8.9（验收场景 24 严格断言必须为 0 帧）"
        );
        let retry_at = heartbeat
            .find("retry_unconfirmed_group_keys(")
            .expect("心跳缺有界复送：已入队未确认的群钥要在下一轮心跳复送一次（防瞬态丢帧）");
        let pending_at = heartbeat
            .find("flush_pending_group_keys(")
            .expect("心跳缺 pending 群钥补发：发送失败/离线 backlog 仍要在心跳重试");
        let states_at = heartbeat
            .find("retry_group_states_v2(")
            .expect("心跳缺等待群钥的群资料重试");
        let outbox_at = heartbeat
            .find("flush_group_outbox(")
            .expect("心跳缺群消息补发");
        assert!(
            retry_at < pending_at && pending_at < states_at && states_at < outbox_at,
            "心跳顺序必须是 有界复送 → pending 群钥 → 待群钥群资料 → 群消息（键先于消息）"
        );
        // 每一处 flush_group_outbox 之前必须已经有 flush_pending_group_keys（同一串里）
        let mut seen_ok = 0;
        for (i, _) in flat.match_indices("flush_group_outbox(state,") {
            // 按字节回退窗口会切进多字节字符里直接 panic ⇒ 必须先吸附到字符边界
            let raw = i.saturating_sub(220);
            let start = (raw..i).find(|&k| flat.is_char_boundary(k)).unwrap_or(i);
            let window = &flat[start..i];
            if window.contains("flush_pending_group_keys(state,") {
                seen_ok += 1;
            }
        }
        assert_eq!(
            seen_ok,
            flat.matches("flush_group_outbox(state,").count(),
            "有一处群消息补发排在群密钥之前 ⇒ 密钥没到的那条消息会被去重表永久挡掉"
        );
    }

    /// attempt epoch 的**接线**（2026-09-23 真机 600MB 根治，用户拍板选 B）。
    ///
    /// 判据本身有单测（`frame_is_current`、协议双向兼容），这里钉的是接线是否四处都在：
    /// ① 三帧都带上轮次；② 轮次来自持久化的 outbox.attempts 且必须门控；
    /// ③ 接收侧分片与完成帧都过判据；④ Offer 那两条接受路径都设定轮次。
    /// 为什么用源码守卫：要跑通"上一轮分片还压在链路队列里、新一轮已经开始"需要双链路夹具
    /// 加真实背压，本仓没有这种夹具；而接错任何一处的表现都是真机上那份大文件又死了。
    #[test]
    fn file_attempt_epoch_is_wired_on_both_sides() {
        // 视图读"一个家"`network::file_src_for_guards()`（2026-10-07 file.rs 按角色切成 include! 分册）：
            // 读单个文件只会看见主册 ⇒ 形状守卫对分册失明（假绿形状）。登记对账由 lib_source_view_tests 第四个用例钉两侧。
                    let file = &crate::network::file_src_for_guards();
        let tv = crate::network::transport_src_for_guards();
        // ① 三帧都必须带轮次（少一处 = 那一类帧逃过过滤，病根原样保留）
        let stream = code_flat(&rust_fn_body(file, "async fn stream_file("));
        assert!(
            stream.contains(
                "Message::FileChunk{transfer_id:transfer_id.to_string(),seq,data,attempt,}"
            ),
            "FileChunk 必须带 attempt"
        );
        assert!(
            stream.contains("Message::FileDone{transfer_id:transfer_id.to_string(),attempt,}"),
            "FileDone 必须带 attempt —— 陈旧完成帧会把这一轮刚开头的传输判成\"未完成\"并打死"
        );
        assert!(
            code_flat(&rust_fn_body(file, "async fn send_file_from_path_at_inner("))
                .contains("from_bytes:resume_from,attempt,sticker,"),
            "FileOffer 必须带 attempt（它是接收端设定当前轮次的唯一来源）"
        );
        // ② 轮次必须门控，且必须来自**持久化**的 attempts
        let gate = code_flat(&rust_fn_body(file, "fn send_attempt("));
        assert!(
            gate.contains("CONTENT_FEATURE_FILE_EPOCH==0{returnNone;}"),
            "不门控就等于对老端发新语义（违反 ADR-0007 / INV-P24：新帧新语义必须先按能力位门控）"
        );
        assert!(
            gate.contains("get_file_outbox_attempts("),
            "轮次必须取持久化的 outbox.attempts：进程内计数器重启后回到 1，会比接收端已存的轮次还小 ⇒              这份文件的每一轮都被自己判成陈旧（永久饿死）"
        );
        assert!(
            !gate.contains("static") && !gate.contains("AtomicU32"),
            "同上：绝不允许改用进程内计数器当轮次"
        );
        // ③ 接收侧两处过滤
        assert!(
            code_flat(&rust_fn_body(file, "pub fn write_chunk("))
                .contains("!frame_is_current(attempt,r.attempt)"),
            "write_chunk 必须先挡非当前轮次的分片，且必须排在 chunk_seq_decision 之前"
        );
        assert!(
            tv.contains("file::done_is_current(state, &transfer_id, attempt)"),
            "FileDone 必须在 finish_receive 摘走接收器之前判轮次（摘完就分不清\"陈旧\"与\"重复\")"
        );
        // ④ Offer 的两条接受路径都要设定轮次：漏一条 = 那条路径上接收器停在第 0 轮，
        //    于是**所有**新轮分片都被当陈旧丢掉 ⇒ 文件永远差一截且不报错。
        assert_eq!(
            tv.matches("file::note_offer_attempt(state, &transfer_id, attempt)")
                .count(),
            2,
            "幂等 accept 与新建/续建接收器两条路径各一次，少一次就是半边没接"
        );
    }

    /// 「和自己聊天」必须是**纯本地**路径（用户 2026-09-16 的功能）。
    ///
    /// 为什么必须守：自聊一旦走成网络路径，会同时破坏两条不变量 ——
    /// ① 自己的消息进 outbox 后**永远等不到 Ack**（没有对端），那一行会被每次心跳/建链的
    ///    `flush_outbox` 重发，"outbox 必然排空"直接失效；
    /// ② `target = 自己` 的 gossip 信封对本机（`handle_gossip` 里 `sender == 自己` 早退）
    ///    和别人（解不开）都是噪声。
    /// 这两条在界面上**都看不出来**（消息照样显示、列表照样刷新），只有库里悄悄长出一条
    /// 永不消失的 outbox 行 —— 属于只能靠护栏拦的那类退化。
    #[test]
    fn self_chat_stays_local() {
        let commands = all_commands_src();
        let body = rust_fn_body(commands, "fn insert_self_message(");
        assert!(
            !body.is_empty(),
            "找不到 insert_self_message（这条护栏会变成空转）"
        );
        // 2026-11-05：自聊的落库搬进 `persist_self_message`（与 1:1 共用显式语言那一步）。
        // 只查 `insert_self_message` 本体已经查不到真正的写库语句 ⇒ 必须同时查它调用的 helper，
        // 否则这条护栏会退化成"函数里没写 outbox 就行"的空转。
        assert!(
            body.contains("persist_self_message("),
            "自聊消息必须走 `persist_self_message`（纯本地落库，不进 outbox）"
        );
        let store = rust_fn_body(commands, "fn persist_self_message(");
        assert!(
            !store.is_empty(),
            "找不到 persist_self_message（这条护栏会变成空转）"
        );
        // 先查"不该有的"：注入成 `insert_message_and_outbox(` 时下面那条 contains 也会失败，
        // 但真正该说的是"你接回了网络路径"——所以把这条放在前面报。
        for (label, src) in [
            ("insert_self_message", body.as_ref()),
            ("persist_self_message", store.as_ref()),
        ] {
            for forbidden in [
                "insert_message_and_outbox(",
                "broadcast_gossip(",
                "try_send(",
                "crypto::seal(",
                "seal_symmetric(",
            ] {
                assert!(
                    !src.contains(forbidden),
                    "{label} 里不得出现 `{forbidden}`：消息不出本机、也不该进 outbox（详见该函数文档）"
                );
            }
        }
        assert!(
            store.contains("db::insert_message("),
            "自聊消息必须只落本地库（`db::insert_message`）"
        );
    }

    /// gossip / 不透明帧的转发候选必须来自**可达链路集**（2026-09-19 审计 P0#7）。
    ///
    /// 为什么必须守：`peers` 是知识集（Presence/announce 跨跳登记，异网段节点在里面
    /// 却没有链路）。历史版本 `choose_fanout` 的三个调用点都拿 `peers.keys()` 当候选，
    /// 跨网段时扇出全部拨向不可达节点、又被 `let _ =` 静默吞掉 —— 「节点互相帮转发」
    /// 在最需要它的场景无声失效。界面上**看不出任何异常**（本地收发一切正常），
    /// 只有跨网段压测才暴露，正是只能靠护栏钉死的那类退化。
    #[test]
    fn gossip_fanout_targets_reachable_links() {
        let transport = crate::network::transport_src_for_guards();
        assert!(
            !transport.contains("choose_fanout(&peers"),
            "转发候选不得再来自 peers（知识集）—— 用 reachable_neighbors（links 中有非空链路的邻居）"
        );
        // 定义 1 处 + 调用 3 处（gossip 广播分支 / 定向洪泛兜底 / OpaqueExternal）
        let uses = transport.matches("reachable_neighbors(").count();
        // 收成 ==：`>= 4` 只拦"少了一处"，拦不住"计数被测试文本垫上去"——视图里含内联测试段，
        // 一处生产调用点被删掉时，测试里那句同名字符串可以把计数补回 4（今天现算就是 4/4 全在生产侧）。
        assert_eq!(
            uses, 4,
            "reachable_neighbors 应为「定义 1 处 + 3 个转发调用点」，实际 {uses} 处\n\
             （多了=有新转发点没走可达集；少了=有转发点退回旧写法或被测试文本垫数）"
        );
    }

    /// 群发送内核必须**在写库成功之后、且不持 DB 锁**时把这条消息回送给本机窗口（#82）。
    ///
    /// 为什么要这条：群任务看板跑在独立窗口里、有自己的 store 实例，所以 `createTodo`
    /// 的乐观插入只落在任务窗那份 `messages` 上，主聊天窗完全不知情 ⇒ 用户自己发的任务
    /// 在自己的时间线上看不见（重进会话才看见）。同类的群发送（群文件/公告
    /// `commands/group_announcements.rs`）早就在写库后自 emit，缺的正是内核这一句。
    ///
    /// 判据刻意取**顺序 + 作用域**，不是"有没有那串字面量"：
    /// - emit 早于 `tx.commit()` ⇒ 会 emit 一条没落库的消息（本仓不变量明令禁止）；
    /// - emit 落在 `s.db.lock()` 的作用域里 ⇒ 持锁 emit（同样是既有不变量）。
    ///
    /// 这两条任一被破坏，下面的相对位置断言都会红。
    #[test]
    fn group_send_kernel_emits_to_own_windows_after_commit_outside_the_lock() {
        let commands = all_commands_src();
        let body = rust_fn_body(commands, "fn send_group_payload(");
        let lock = body
            .find("s.db.lock()")
            .expect("群发送内核应当有一段持锁写库，找不到 `s.db.lock()` 说明形状变了");
        let commit = body
            .find("tx.commit()")
            .expect("落库与入队必须在同一个事务里（`tx.commit()`）");
        assert!(lock < commit, "持锁段必须包住 commit，否则写入不是原子的");
        let emit = body
            .find(r#"emit("message-received""#)
            .expect("群发送内核没有把这条消息回送给本机窗口：别的窗口（群任务看板）自己发的东西，\
                     主聊天窗收不到 ⇒ 用户看不见自己刚发的任务卡片。\n\
                     对照 `commands/group_announcements.rs` 的同形写法：写库成功后 `let _ = s.app.emit(\"message-received\", &rec);`");
        assert!(
            commit < emit,
            "emit 必须晚于 commit：先通知再落库，前端会渲染出一条其实没存的记录"
        );
        assert!(
            body[commit..emit].contains("\n    }"),
            "emit 不能落在 `s.db.lock()` 的作用域内（持锁 emit 是既有不变量）—— 它必须在锁作用域闭合之后"
        );
    }

    /// #22（负责人 2026-10-10 拍板要的两半）：**群主改名的新群名已经到离线成员机器上了，
    /// 必须落到那一行已存在的会话；而这条同步永远不许凭空造出一行会话。**
    ///
    /// 为什么钉源码而不是只写 db 层测试：`db/groups.rs` 那三条正/反例判的是
    /// `rename_group` 这个函数自己**会不会**做对，而 #22 的缺陷恰好是"**没人调它**"——
    /// 群关系同步那条路（`handle_group_key`）当时只写 `groups`，会话标题留在旧名。
    /// 表现是两个用户都直接看得见的地方名字不一样，而任何一条"函数自身正确"的测试都发现不了。
    /// 同 `group_keys_always_precede_group_messages` 的理由：**这条判据本身是接线，不是纯函数**。
    ///
    /// 两半都要，缺一半就回到某个已知缺陷：
    /// · 少了 `db::rename_group` ⇒ #22 复发（离线成员上线仍是旧标题）；
    /// · 冒出 `ensure_conversation` ⇒ 用户清库重装后，仅凭群关系同步群聊就自己冒回聊天列表
    ///   （那条不变量原先**只有一句注释**守着，这一格把它提成了判据）。
    #[test]
    fn group_relation_sync_updates_existing_conversation_title_but_never_creates_one() {
        let body = code_flat(&rust_fn_body(
            include_str!("network/transport.rs"),
            "async fn handle_group_key",
        ));
        assert!(
            body.contains("db::apply_group_key_snapshot("),
            "群关系同步必须走单一快照事务，不能再拆成逐表写入"
        );
        let db_groups = include_str!("db/groups.rs");
        assert!(
            rust_fn_body(db_groups, "pub fn apply_group_key_snapshot(")
                .contains("rename_group_in_tx("),
            "群快照事务必须把当前群名落到已存在会话行"
        );
        assert!(
            !body.contains("ensure_conversation("),
            "群关系同步里出现了 ensure_conversation ⇒ 清库重装后群聊会凭空回到聊天列表\
             （关系同步 ≠ 聊天同步；conversation 只能由聊天活动驱动）。"
        );
    }

    /// 离线成员回来后发的第一条消息，不许排到当天更早的消息**前面**（负责人 2026-10-26 实报：
    /// 群聊时间分割线读作 15:34 → 12:13 → 12:57，那个人 5 天没上线且只从老版本升级来）。
    ///
    /// 机理：每会话逻辑时钟只在本机**观察到**的序号上前进（`observe_clock` 取 MAX），而排序权威是
    /// `seq`、显示时间是本地接收时间（ADR-0012 §2/§3）。成员离线 5 天 ⇒ 他的时钟停在离线前；
    /// 回来后第一条消息的 `seq` 低于群里当天已有的那些 ⇒ 在**所有对端**界面上落到当天更早的消息
    /// 前面，而它显示的时间是最新的。ADR-0012 §7 写的补救是"靠 `GroupKey.clock` 对齐"，而
    /// `Message::GroupKey` 每一帧确实都带 `clock`（`pending_keys::try_send_group_key`），建链/Hello
    /// 时**每个成员**都会重发一遍（`requeue_group_keys_for_peer`）—— 旧接收侧在"发送方不是群主"
    /// 那一支直接 return，这一格时钟从来没被消费掉。
    ///
    /// 为什么只能钉接线（同上一条 `group_relation_sync_…` 的理由）：`observe_clock` 自己的单调 MAX
    /// 早有 db 层单测，那条判的是**函数**；这里的缺陷形态是"函数都在、这一支里没有调用点"，
    /// 任何"函数自身正确"的测试都发现不了。
    #[test]
    fn group_key_from_non_creator_still_advances_the_conversation_clock() {
        let src =
            rust_fn_body(include_str!("network/transport.rs"), "async fn handle_group_key");
        // 整行注释先摘掉再压平：`code_flat` 不剥注释，而这一支的注释里正好写着 `observe_clock`
        // 这类词 —— 留着它们，"没有调用点"也能被注释喂成假绿（提取器会读判据自己的注释）。
        let code = src
            .lines()
            .map(str::trim_start)
            .filter(|l| !l.starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n");
        let body = code_flat(&code);
        let at = body
            .find("if!group.is_manager(&from){")
            .expect("非管理者早退那一支没了 ⇒ 先确认是不是把整道闸拆了（那是密钥注入的防线，不许拆）");
        // 只取这一支到 `return;` 为止：早退之后是群主/管理员专属路径，算不得"非管理者也会推进时钟"的证据。
        let branch = &body[at..];
        let end = branch.find("return;").unwrap_or(branch.len());
        let branch = &branch[..end];
        assert!(
            branch.contains(r#"db::observe_clock(&dbc,&format!("group:{group_id}"),clock)"#),
            "非群主发来的 GroupKey 携带的会话时钟没有被观察 ⇒ 离线成员回来后第一条消息会排到\
             当天更早的消息前面（2026-10-26 用户截图那一格）。这是 ADR-0012 §7 承诺的对齐通道。"
        );
        assert!(
            branch.contains("group.members.iter().any(|m|m==&from)"),
            "观察时钟也要先确认发送方在本机记录的成员表里：否则任何好友都能给任意 group_id 推时钟。"
        );
        // ★ 反向那一半：这一支**只**观察时钟。把群资料/密钥的写放宽给普通成员才是这条真正的
        //   危险面（恶意成员用他自己持有的密钥替换受害者的群密钥 ⇒ 读到受害者之后的群消息）。
        for forbidden in ["db::upsert_group(", "db::replace_group_members(", "state.group_keys"] {
            assert!(
                !branch.contains(forbidden),
                "非群主那一支里出现了 `{forbidden}` ⇒ 把群主专属的群资料/密钥写放宽给了普通成员，\
                 正是上方注释点名不能放宽的那条（密钥注入）。"
            );
        }
    }

    /// 强提醒第 2 阶段①：群 remind 帧**必须搭群消息内核**（⇒ 离线恢复），
    /// 且受众在出帧前按现读成员校验过 —— 空受众 / 目标消息不存在的帧不许出。
    ///
    /// 为什么这条只能钉接线：离线恢复没有任何"缺了就红"的纯函数测试 ——
    /// `send_group_payload` 内核把「messages 落库 + 每成员 group_outbox 行」放在
    /// 同一事务里，建链/Hello/心跳时 `flush_group_outbox` 补发、收到 GroupAck 删行。
    /// `send_group_remind` 只要绕过内核（比如自己 broadcast_gossip），
    /// 离线成员就永远收不到且没有任何测试会红。受众那两半同理：
    /// `partition_remind_actors` 的劈分自身有单测（protocol_tests），
    /// 但"出帧前调它 / good 为空必须拒"是这里独有的接线判据。
    #[test]
    fn group_remind_rides_delivery_kernel_with_validated_audience() {
        // 群 remind 复用已注册的 send_group_message（kind 臂），不新增命令：
        // 与 1:1 send_message 同形，也过「注册命令必须有门面调用」那条零容忍门禁。
        let cmds = all_commands_src();
        let body = code_flat(&rust_fn_body(cmds, "pub async fn send_group_message("));
        let partition = body
            .find("crate::protocol::partition_remind_actors(&p.actors,&known)")
            .expect("出帧前必须按现读成员快照劈分受众（已离群者不许进 actors）");
        let kernel = body
            .find("send_group_payload(s,&group_id,\"remind\",content,None")
            .expect(
                "群 remind 必须走 send_group_payload：那是离线恢复的唯一来源\
                 （同事务写 group_outbox，GroupAck 才删行）；绕过它 = 离线成员永远收不到",
            );
        assert!(
            partition < kernel,
            "受众劈分必须在出帧之前：先入队再校验会给已离群的人留下投递行"
        );
        assert!(
            body.contains("ifgood.is_empty()"),
            "没有有效受众时必须拒发，不许静默出一条没人该提醒的帧"
        );
        assert!(
            body.contains("db::get_message_record(&dbc,&p.target)")
                && body.contains("m.conv_id==format!(\"group:{group_id}\")"),
            "被提醒的原消息必须是本群时间线上真实存在的一行（防凭空/跨群提醒）"
        );
        assert!(
            body.contains("group.members.iter().any(|m|m==&s.device_id)"),
            "发送者必须仍在群中：成员身份在出帧前现读校验"
        );
    }

    /// 强提醒第 2 阶段②：用户层证据（`remind_ack`）与传输层证据（`GroupAck`）
    /// 必须严格分层。
    ///
    /// 传输层 GroupAck 臂（handle_group.rs）只删 group_outbox 行、emit
    /// group-message-acked —— 它不允许出现任何 remind 语义；用户「我知道了」
    /// 只能由 send_group_message 的 remind_ack 臂出 kind="remind_ack" 帧承载，
    /// 且该帧必须先过 parse（stage 白名单）、现读成员身份、target 确实是
    /// 本群一行 kind=="remind" 的记录。少任何一格都是"把传输成功当用户确认"
    /// （需求明写的禁令 / S3·S4 的分界）。
    #[test]
    fn group_remind_ack_is_user_layer_separate_from_transport_group_ack() {
        let cmds = all_commands_src();
        let body = code_flat(&rust_fn_body(cmds, "pub async fn send_group_message("));
        // stage 校验由 parse_remind_ack_payload 承载（alerted/confirmed 白名单，
        // 纯函数侧有单测）；接线层必须真的调它。
        let ack_parse = body
            .find("crate::protocol::parse_remind_ack_payload(&content)")
            .expect(
                "remind_ack 出帧前必须 parse：stage 只允许 alerted（接收端已触发提醒处理）\
                 / confirmed（用户点了我知道了）",
            );
        assert!(
            body.contains("if!group.members.iter().any(|m|m==&s.device_id)"),
            "出回执前必须现读成员身份：已离群者不能确认（R6）"
        );
        assert!(
            body.contains("m.conv_id==format!(\"group:{group_id}\")&&m.kind==\"remind\""),
            "回执必须指向本群一行真实的 remind 帧，防止凭空确认"
        );
        let kernel = body
            .find("send_group_payload(s,&group_id,\"remind_ack\",content,None")
            .expect("remind_ack 也必须走群内核（可靠投递 + 离线补发）");
        // 校验必须在出帧之前
        assert!(ack_parse < kernel, "必须先验回执再出帧");

        // 传输层 GroupAck 臂：只清 outbox（现在与状态推进同事务），不碰 remind 状态。
        let group = code_flat(include_str!("network/transport/handle_group.rs"));
        assert!(
            group.contains("Message::GroupAck{group_id,msg_id,from,}")
                && group.contains("db::ack_group_delivered(&dbc,&msg_id,&from)")
                && group.contains("\"group-message-acked\""),
            "GroupAck 臂的既有形状（事务收尾 + emit acked）找不到了"
        );
        assert!(
            !group.contains("remind"),
            "传输层 GroupAck 臂出现 remind 语义 ⇒ 把传输成功当作用户确认（S2 与 S4 被合并）"
        );
    }

    /// 强提醒第 2 阶段③：受众必须跟着群成员变化走（R6）。
    ///
    /// 现读的三处家，缺一处 R6 就开着：
    /// 1. 别人被移 / 主动退群：本地先 `delete_group_outbox_for_peer_in_group`
    ///    再 `remove_group_member` ⇒ 提醒**发出前**就排队的待补发行不会继续投给离群者；
    /// 2. 我本人被移出：删 group + 删 gk ⇒ 迟到的旧帧解不开（内核取不到 key），
    ///    出回执也会被"群不存在"挡下；
    /// 3. 回执出口的成员现读（见上一条）。
    #[test]
    fn remind_audience_follows_group_membership_removal() {
        let transport = code_flat(&crate::network::transport_src_for_guards());
        // 移人：先删该 peer 的待发群消息，再改成员表。
        let outbox_del = transport
            .find("db::delete_group_outbox_for_peer_in_group(&dbc,&group_id,&to)")
            .expect("移人处理必须清掉指向离群者的待补发 group_outbox（含在途的 remind 帧）");
        let member_del = transport
            .find("db::remove_group_member(&dbc,&group_id,&to)")
            .expect("成员表删除点");
        assert!(
            outbox_del < member_del,
            "必须先删 outbox 再改成员表，否则竞态里那一帧仍会被投出去"
        );
        // 主动退群：同一条规则。
        let left_outbox_del = transport
            .find("db::delete_group_outbox_for_peer_in_tx(&tx,&group_id,&from)")
            .expect("退群路径必须清掉指向离群者的待补发 group_outbox（含在途的 remind 帧）");
        let left_member_del = transport
            .find("db::remove_group_member(&tx,&group_id,&from)")
            .expect("退群路径的成员表删除点");
        assert!(
            left_outbox_del < left_member_del
                && transport[left_outbox_del..left_member_del].contains("?")
                && transport[left_member_del..].starts_with("db::remove_group_member(&tx,&group_id,&from)"),
            "退群路径也必须先停投待补发消息再移除成员（outbox {left_outbox_del} / member {left_member_del}）"
        );
        // 我本人被移出：群与群密钥都要清 —— 迟到帧不可解密 ⇒ 不会被提醒也不能确认。
        let delete_groups = include_str!("db/groups.rs");
        let delete_wrapper = code_flat(&rust_fn_body(delete_groups, "pub fn delete_group("));
        let delete_impl =
            code_flat(&rust_fn_body(delete_groups, "pub(crate) fn delete_group_with_floor("));
        assert!(
            transport.contains("db::delete_group(&dbc,&group_id)")
                && delete_wrapper.contains("delete_group_with_floor(conn,group_id,None)")
                && delete_impl.contains("DELETEFROMsettingsWHEREkey=?1\",[slot]")
                && delete_impl.contains("forget_group_state_v2(&tx,group_id)"),
            "自我移除必须同时删 group 行与 gk 设置（缺密钥，迟到的 remind 帧才打不开）"
        );
    }

    /// 强提醒第 3 阶段④：**1:1** 发送侧也要做目标真实性校验（与群内核同一条例）。
    ///
    /// 群路径在 `group_files.rs` 已校验；1:1 `send_message` 只 parse 不验真就会放行
    /// 指向"幽灵消息"的 remind —— 对方收到通知、点开定位不到。这条钉住发送侧：
    /// remind 的 target 必须是本会话真实一行；remind_ack 的 target 必须是真实 remind 行。
    #[test]
    fn direct_remind_validates_target_message_exists() {
        let cmds = all_commands_src();
        // 先 code_flat 压掉所有空白：cargo fmt 会把 match 臂 / 链式调用拆行，
        // 直接在原文上搜 `"remind"=>{` 这类无空格锚点必然假失败（本册既有条例）。
        let body = code_flat(&rust_fn_body(cmds, "pub async fn send_message("));
        assert!(
            body.contains("\"remind\"=>{")
                && body.contains("parse_remind_payload(&content)")
                && body.contains("db::get_message_record(&dbc,&p.target)")
                && body.contains("m.conv_id==friend_id"),
            "1:1 remind 出帧前必须现读消息表，确认 target 真实存在于本会话"
        );
        assert!(
            body.contains("\"remind_ack\"=>{")
                && body.contains("m.conv_id==friend_id&&m.kind==\"remind\""),
            "1:1 remind_ack 的 target 必须是本会话一行真实 remind（防止凭空确认）"
        );
        assert!(
            body.contains("\"要提醒的消息不存在\"")
                && body.contains("\"对应的强提醒不存在\""),
            "校验失败必须明确拒发（不能让幽灵提醒发出去）"
        );
    }

    /// 群消息的 `GroupAck` 臂必须**把 `messages.status` 一起推进**（INV-006/P15：状态的唯一真相源在库里）。
    ///
    /// 现场是用户 2026-10-12 那份库（只读现算，一个字节没写）：
    /// `group_outbox` 与 `outbox` 都是 **0 行**，而 **16 条群消息**（9 text、5 todo_update、
    /// 1 todo、1 reaction）的 `messages.status` 永远停在 `sent`；同一时段对端自己的已读标记
    /// `group_reads.last_read_ts` 落在这批消息**之后**（12:36:19.873 vs 最后一条 12:36:19）。
    /// ⇒ 队列行不是被清扫器删的（`finalize_expired_message` 判失败会同时把 status 写成 `failed`），
    ///   而是被 **GroupAck** 删的 ⇒ **对面真收到了**，缺的只是本机这一侧的终态写入。
    /// 后果：那条"已送达"只活在内存里（前端 `onMessageAcked` advance 一次），一重启就退回单勾
    /// ⇒ 用户读成"手机端收不到"。1:1 那一臂早就写 `db::set_message_status(..., "delivered")`，
    /// 群这一臂漏了同一次写 —— 下面那句阳性对照钉的就是"两臂口径必须一致"，
    /// 它同时保证本判据不会在"两边都没有"的世界里假绿。
    #[test]
    fn group_ack_advances_sender_message_status_like_dm_ack_does() {
        let dm = code_flat(include_str!("network/transport/handle_messaging.rs"));
        let group = code_flat(include_str!("network/transport/handle_group.rs"));
        // 2026-10-20：1:1 那边把"置 delivered + 删队列行"收进了同一个事务出口
        // `db::ack_delivered`（删行失败必须回滚状态）。判据跟着挪到新出口，
        // 并单独钉住那个出口**确实**写 delivered —— 不是放宽，是把对照指向更强的证据。
        assert!(
            dm.contains("db::ack_delivered(&dbc,&msg_id,peer_id)"),
            "1:1 Ack 臂必须走 `db::ack_delivered` 事务收尾（旧的两条独立写 + 吞错已删除）"
        );
        // SQL 字面量里的空格有意义，这里看**原文**而不是 `code_flat`（后者会把
        // `DELETE FROM outbox` 压成 `DELETEFROMoutbox`）。
        let ack_body = rust_fn_body(include_str!("db/messages.rs"), "pub fn ack_delivered(");
        assert!(
            ack_body.contains("SET status = 'delivered'") && ack_body.contains("DELETE FROM outbox"),
            "1:1 Ack 的事务出口必须真的把状态写成 delivered 并删 outbox 行"
        );
        assert!(
            group.contains("db::ack_group_delivered(&dbc,&msg_id,&from)"),
            "GroupAck 臂只删队列 + emit 前端事件 ⇒ 送达事实不落库（INV-006 被破），\
             重启后那批群消息永远显示未送达（真机 16 行 stuck at sent 就是这个形状）。\
             现在口径与 1:1 一致：走同一个事务出口 `db::ack_group_delivered`"
        );
        let ack_src = include_str!("db/group_offline_queue.rs");
        let group_ack_body = rust_fn_body(ack_src, "pub fn ack_group_delivered(");
        assert!(
            group_ack_body.contains("UPDATE group_outbox SET status = 'delivered'"),
            "群 Ack 必须以**台账**为准（2026-10-25）：行条件置 delivered（删行就再也回答不了\
             「谁没收到」，取消与补发都失去依据）"
        );
        // 2026-11-04（3B）：墓碑集合收进 `GROUP_ACK_TOMBSTONE_KEEP`，生成 SQL —— 判据同步
        // 搬锚点，语义没放宽：① 集合成员与顺序必须仍是这三项（生成结果与旧 SQL 逐字等价）；
        // ② 收尾函数必须真的用它生成 DELETE 的 NOT IN（反例自证：删掉这句 ⇒ 集合成了摆设，
        //    下面的行为测试也不会再被它约束）。
        assert!(
            ack_src.contains(
                "const GROUP_ACK_TOMBSTONE_KEEP: [&str; 3] = [\"cancelled\", \"partial_cancelled\", \"failed\"];"
            ),
            "已取消/已判失败的消息必须保留墓碑 —— 集合成员或顺序变了就红"
        );
        assert!(
            group_ack_body.contains("quote_statuses(&GROUP_ACK_TOMBSTONE_KEEP)"),
            "墓碑集合没被收尾函数真正使用 ⇒ 它只是摆设，墓碑口径又回到各写一套"
        );
    }

    /// R-10：`reader_loop` **之前**那次「回发 Hello」必须是**有界**的。
    ///
    /// 那一发发生在读循环起来之前，而 `high_tx.send(..).await` 本身没有期限：
    /// 控制队列满（writer 被 bulk 压住）或对端接受连接后不再读 ⇒ 整条连接永远到不了
    /// 读循环。界面上的表现不是"卡住"，而是**链路在表里、一个入站帧都没有**，
    /// 于是发送侧看到的是"消息投进队列就成功"、接收侧什么都没收到。
    ///
    /// 修法是把这一发包进与拨号侧同一个 `HANDSHAKE_TIMEOUT`；超时只丢这一次身份补发
    /// （对端的 identity 由下一次 Hello / announce 补），链路照常进读循环。
    #[test]
    fn hello_reply_before_reader_loop_is_bounded() {
        let flat = code_flat(&crate::network::transport_src_for_guards());
        assert!(
            flat.contains("build_signed_hello(&state,conv_clock)"),
            "锚点没找到（写法变了要同步这条判据）—— 否则它会静默空转"
        );
        assert!(
            flat.contains("timeout(HANDSHAKE_TIMEOUT,write_frame(&mutw,&reply))")
                && flat.contains("timeout(HANDSHAKE_TIMEOUT,session_v2::confirm("),
            "回发 Hello 必须包在 tokio::time::timeout 里：无界 send 会把连接楔死在握手补全这一步"
        );
    }

/// **STB-05：1:1 消息走两条线（直连 `ChatMessage` / 多跳 `GossipEnvelope`），
/// 但"什么样的 kind 要不要提醒"必须只有一份判据。**
///
/// 两条线的**线格式**不同是刻意的（直连帧 vs 可转发的信封，统一就得改协议，
/// 而老端还在网上）；风险在这条链的另一半：两侧各写一套 kind 判断，日后只改了
/// 其中一侧 ⇒ 同一条消息"直连来会提醒、多跳来不提醒"（或反过来），
/// 而这种不对称**没有任何行为用例会红**。
///
/// 判据 = 两侧都调同一个 `protocol::is_non_notifying_kind`，且这个谓词与它依赖的
/// `DM_LEGACY_KINDS` 清单在全仓只有一份定义（没有第二个家可以漂）。
#[test]
fn both_dm_paths_share_one_notification_kind_predicate() {
    for (path, src) in [
        ("handle_messaging.rs", include_str!("network/transport/handle_messaging.rs")),
        ("gossip.rs", include_str!("network/transport/gossip.rs")),
    ] {
        assert_eq!(
            src.matches("crate::protocol::is_non_notifying_kind(").count(),
            1,
            "{path} 必须恰好调一次共享谓词 —— 少一次说明这一侧改用自己那套（两侧会静默分叉）"
        );
    }
    let protocol = include_str!("protocol.rs");
    assert_eq!(
        protocol.matches("pub fn is_non_notifying_kind").count(),
        1,
        "共享谓词只能有一个定义"
    );
    // 冻结清单也只有一份：三份源码里**合计**只许出现一次这个字面清单 ——
    // 谁把它再抄一遍（哪怕抄进注释当"备忘"），就是第二个家。
    let list = "\"text\", \"code\", \"image\", \"file\", \"system\"";
    let copies: usize = [
        protocol,
        include_str!("network/transport/handle_messaging.rs"),
        include_str!("network/transport/gossip.rs"),
    ]
    .iter()
    .map(|src| src.matches(list).count())
    .sum();
    assert_eq!(
        copies, 1,
        "`DM_LEGACY_KINDS` 的清单被抄了 {copies} 份 ⇒ 两侧的 kind 口径从此可以各自漂"
    );
}

/// **STB-04 半格：1:1 收件路径的身份判定不许用会折叠读失败的读法。**
///
/// `db::get_friend` 把 `Err` 折成 `None`（"不是好友"，展示路径上没问题）。可收件路径拿它做
/// **权限判定**：读失败被读成"不是好友"就拒收 + `return`，而这条消息的 `msg_id` 已经进过
/// 去重表 ⇒ 之后每一次补发都被判 Duplicate，**永久进不来**（直到进程重启）。
///
/// 判据钉三件事：① 用 `get_friend_checked`（末尾没有 `&env.sender_id)` 的折叠读法出现）；
/// ② 读失败那一臂要 `allow_message_retry` 放行补发重入；③ 要留具名码（否则事后只看到
/// "消息没到"）。变异：换回 `get_friend`、或删掉撤销那一行，都必须红。
#[test]
fn dm_recipient_friend_check_keeps_read_errors_and_undoes_dedupe() {
    let src = include_str!("network/transport/gossip.rs");
    let body = rust_fn_body(src, "async fn handle_gossip(");
    assert!(
        body.contains("db::get_friend_checked(&dbc, &env.sender_id)"),
        "1:1 收件路径必须用 checked 读：折叠读会把一次读抖动读成「不是好友」"
    );
    // 两条权限判定（收件 / 中继转发授权）都不许用折叠读法：`get_friend` 把 Err 折成 None。
    assert!(
        !body.contains("db::get_friend(&dbc"),
        "`db::get_friend` 把 Err 折成 None —— handle_gossip 里的权限判定一律用 checked 读"
    );
    assert!(
        body.contains("code=GOSSIP_RELAY_AUTH_READ_FAILED"),
        "中继转发授权的读失败也要留具名码（失败关闭，但别让它表现为「中继莫名其妙不走」）"
    );
    assert!(
        body.contains("allow_message_retry(state, &env.message_id, \"friend_read_failed\")"),
        "读失败那一臂必须撤销去重：否则对方之后每一次补发都被判 Duplicate"
    );
    assert!(
        body.contains("code=GOSSIP_FRIEND_READ_FAILED"),
        "读失败要留具名码 —— 否则事后只能看到「消息没到」"
    );
}

/// 群密钥扇出：**跳过成员必须留痕**（闭环矩阵 F-GRP-003）。
///
/// 形状判据而不是行为判据：真跑一次扇出要 AppState + 真密钥，成本远高于这条守的东西。
/// 守的是比例 —— 两个扇出点各 3 个可失败臂（没有公钥 / DH 失败 / 密封失败），
/// 每个臂都必须写一行 `code=GROUP_KEY_MEMBER_SKIPPED` 且带 reason。
/// 删掉任一臂的留痕、或把 reason 合并成一句，这里立刻红。
#[test]
fn pending_recall_replay_is_wired_to_rejection_transfer_target_and_startup() {
    let src = crate::network::transport_src_for_guards();
    let gossip = rust_fn_body(&src, "async fn handle_gossip(");
    assert!(gossip.contains("db::enqueue_pending_group_recall("));
    assert!(gossip.contains("db::replay_pending_recall_for_message("));
    assert!(gossip.contains("replay_pending_recalls_for_group(state, &gid).await"));

    let membership = include_str!("network/transport/group_membership.rs");
    let transfer = rust_fn_body(membership, "async fn handle_group_creator_changed(");
    assert!(transfer.contains("replay_pending_recalls_for_group(state, &group_id).await"));

    let lib = include_str!("lib.rs");
    assert!(lib.contains("crate::db::list_pending_recall_groups("));
    assert_eq!(
        lib.matches("replay_pending_recalls_for_group(").count(),
        1,
        "启动重放必须恰好接一处"
    );
}

/// 退群换钥必须和「移人换钥」走**同一条路径**，但退群后**只有群主（创建者）**换钥
/// （E2EE v2 群权限 Plan 1 / Task 2）。
///
/// 两条入口各留一份换钥逻辑时，只修其中一条是最容易出现的形状：`group_remove_member`（踢人）
/// 与 `handle_group_member_left`（主动退群）漏掉任何一条，那条路径上的人还拿着旧密钥，
/// 换钥后的群消息照样能解开。这里钉**接线**（行为半边是纯函数真值表
/// `member_left_rotates_only_when_changed_and_local_is_creator`）：
/// - 退群处理必须先经 `member_left_should_rotate` 门控，再调共用助手 `rotate_group_key_for_remaining`；
/// - 退群换钥只认**创建者**：`g.creator == state.device_id` 的捕获必须在移除成员之前，且不得用 `is_manager`（管理员/普通成员收到通知不换钥，否则多把随机钥互相覆盖、拆散成员）；
/// - 换钥必须发生在把离开者从成员表移除**之后**（否则他仍在收钥名单里，换钥等于白换）；
/// - 移人命令也必须走同一个助手，不是自己再留一份换钥代码（显式移人仍允许管理员发起）。
///
/// 两处调用各自断言，`assert` 不会因为「两个都没写」而通过。
#[test]
fn member_left_and_member_removed_share_one_rotation_path() {
    let membership = include_str!("network/transport/group_membership.rs");
    let left = rust_fn_body(membership, "async fn handle_group_member_left(");
    let left_flat = code_flat(&left);
    let predicate = left.find("member_left_should_rotate(").unwrap_or_else(|| {
        panic!(
            "handle_group_member_left 没有调用 member_left_should_rotate ⇒ 退群换钥的门控没了（管理员也会换钥 / 群主不换钥）"
        )
    });
    let left_rotate = left.find("rotate_group_key_for_remaining(").unwrap_or_else(|| {
        panic!(
            "handle_group_member_left 没有调用 rotate_group_key_for_remaining ⇒ 群主收到退群通知后群密钥仍是旧的，退群者还能解开新消息"
        )
    });
    let left_remove = left
        .find("db::remove_group_member(")
        .expect("handle_group_member_left 不再移除成员表 ⇒ 本判据的成员变更锚点要跟着改");
    let creator_capture = left.find("g.creator == state.device_id").unwrap_or_else(|| {
        panic!(
            "handle_group_member_left 没有捕获 g.creator == state.device_id ⇒ 管理员收到退群通知也会换钥（各生成一把随机钥互相覆盖，把成员拆散）"
        )
    });
    assert!(
        creator_capture < left_remove,
        "handle_group_member_left 在移除成员之后才判定是否创建者（捕获 {creator_capture} / 移除 {left_remove}）⇒ 判据不可信"
    );
    assert!(
        !left.contains("is_manager("),
        "handle_group_member_left 又用 is_manager 决定退群换钥 ⇒ 管理员也会换钥；退群通知只许创建者换（显式移人命令才允许管理员）"
    );
    assert!(
        left_remove < left_rotate,
        "handle_group_member_left 先换钥后移除成员（移除 {left_remove} / 换钥 {left_rotate}）⇒ 退群者还在收钥名单里"
    );
    assert!(
        predicate < left_rotate,
        "handle_group_member_left 先把钥匙换了再判 member_left_should_rotate（判定 {predicate} / 换钥 {left_rotate}）⇒ 门控形同虚设"
    );
    let gate = left_flat
        .find("ifmember_left_should_rotate(changed,local_is_creator){")
        .expect("换钥必须由 `if member_left_should_rotate(changed, local_is_creator)` 直接门控");
    let rotate_flat = left_flat
        .find("rotate_group_key_for_remaining(")
        .expect("handle_group_member_left 缺 rotate_group_key_for_remaining 调用");
    let depth: i32 = left_flat[gate..rotate_flat]
        .chars()
        .map(|c| match c {
            '{' => 1,
            '}' => -1,
            _ => 0,
        })
        .sum();
    assert!(
        depth >= 1,
        "rotate_group_key_for_remaining 必须落在 member_left_should_rotate 的 if 块里（当前括号深度 {depth}）⇒ 判定结果没门控换钥"
    );

    let commands = include_str!("commands/groups.rs");
    let removed = rust_fn_body(commands, "pub async fn group_remove_member(");
    let removed_helper_call = removed
        .find("remove_member_and_mark_removal_pending_in_tx(")
        .unwrap_or_else(|| {
            panic!(
                "group_remove_member 没有调用原子移人事务助手 ⇒ 成员移除/换钥/移除 pending 可能被拆开提交"
            )
        });
    let removed_helper = rust_fn_body(
        commands,
        "pub(crate) fn remove_member_and_mark_removal_pending_in_tx(",
    );
    let removed_rotate = removed_helper
        .find("rotate_group_key_for_remaining(")
        .unwrap_or_else(|| {
        panic!(
            "group_remove_member 没有走共用换钥助手 ⇒ 移人与退群各有一份换钥逻辑（只修一条路会漏另一条）"
        )
    });
    let removed_member = removed_helper
        .find("db::remove_group_member(")
        .expect("group_remove_member 不再移除成员表 ⇒ 本判据的成员变更锚点要跟着改");
    let removed_commit = removed
        .find("tx.commit()")
        .expect("group_remove_member 缺少事务提交");
    assert!(
        removed_member < removed_rotate,
        "group_remove_member 先换钥后移除目标（移除 {removed_member} / 换钥 {removed_rotate}）⇒ 被移除者也收到新钥"
    );
    assert!(
        removed_helper_call < removed_commit,
        "原子移人事务助手必须在提交之前调用（helper {removed_helper_call} / commit {removed_commit}）"
    );
}

#[test]
fn group_snapshots_use_one_transaction_and_emit_only_after_success() {
    let src = crate::network::transport_src_for_guards();
    let key = rust_fn_body(&src, "async fn handle_group_key(");
    assert!(key.contains("db::apply_group_key_snapshot("));
    let db_lock_at = key.find("let dbc = state.db.lock").expect("GroupKey 快照必须持 DB 锁");
    let snapshot_at = key.find("db::apply_group_key_snapshot(").unwrap();
    let cache_at = key.find(".group_keys").expect("GroupKey 提交后必须回填内存");
    let match_at = key.find("match snapshot").expect("GroupKey 快照必须有结果分支");
    assert!(db_lock_at < snapshot_at && snapshot_at < cache_at && cache_at < match_at,
        "DB 提交与内存回填必须在同一次 DB 持锁内完成，避免并发换序");
    assert!(!key[..snapshot_at].contains("db::set_setting("), "gk: 不得绕开快照事务单独写");
    assert!(key.contains("Some(&STANDARD.encode(k))"), "密钥必须随 GroupKey 快照一起持久化");
    for forbidden in [
        "db::upsert_group(",
        "db::replace_group_members(",
        "db::replace_group_admins(",
        "db::rename_group(",
    ] {
        assert!(!key.contains(forbidden), "GroupKey 快照不得再拆成独立写：{forbidden}");
    }
    assert!(key.contains("Ok(outcome) if outcome.applied"));
    let emit_at = key
        .find("state.app.emit(\"groups-updated\"")
        .expect("快照成功后必须广播群更新");
    assert!(match_at < emit_at, "groups-updated 必须在快照结果判定之后才广播");

    let gossip = rust_fn_body(&src, "async fn handle_gossip(");
    assert!(gossip.contains("db::apply_group_gossip_snapshot("));
    assert!(!gossip.contains("db::upsert_group("));
    assert!(!gossip.contains("db::replace_group_members("));
    assert!(gossip.contains("Ok(outcome) if outcome.applied"));
}

/// 旧版改名/旧版快照通道由**已接受签名状态的治理权威**挡住（不是实际保护能力）。
///
/// 行为半边：
/// - `db::startup_safety_tests::signed_state_authority_blocks_legacy_admin_and_rename_when_protection_incomplete`
///   与 `signed_state_authority_rejects_grantless_snapshot_and_gossip_when_protection_incomplete`
///   真跑完整 v2 的拒绝、缺证明/缺钥/群名漂移时仍拒绝、真 legacy 群仍沿用旧行为；
/// - `legacy_group_rename_is_blocked_by_v2_authority_not_protection_capability` 钉纯门控真值表。
///
/// 这里钉接线与顺序（锚点缺失即 panic，防扫描型守卫空转）：
/// - `handle_group_rename` 先调 `db::group_v2_authority`（已接受签名状态 + 当前群存在；
///   不要求群钥/证明；读失败 fail closed），经 `db::legacy_group_rename_allowed` 门控后才允许
///   `db::rename_group(` 与 UI 广播；不得退回 `group_v2_active`（保护能力）或 `get_group_state_v2`；
/// - `apply_group_key_snapshot` 先严格判 `group_v2_authority_state`：有签名权威 + 无 grant 必须早退
///   `Ok(reject)`（零写入）；有签名权威 + grant 保留 v2-only 守卫，群名门控早于 upsert；
/// - `apply_group_gossip_snapshot` 先严格判 `group_v2_authority`：有权威必须整笔拒绝
///   （`applied: false`、零写入，不得只拦群名而放行名册/creator），早于 upsert 与成员写；
/// - 拒绝分支留具名码 `GROUP_LEGACY_RENAME_REJECTED`，区分「有签名权威」与「状态读取失败」。
#[test]
fn legacy_rename_paths_are_gated_by_v2_authority_not_protection_capability() {
    let membership = include_str!("network/transport/group_membership.rs");
    let rename = rust_fn_body(membership, "async fn handle_group_rename(");
    let read_at = rename
        .find("db::group_v2_authority(&dbc, &group_id, &state.device_id, &me_ed)")
        .expect("handle_group_rename 没有按已接受签名状态判断治理权威 ⇒ 缺群钥/缺证明的群会回退 legacy 或 v2 群仍可被旧帧覆盖");
    let gate_at = rename
        .find("db::legacy_group_rename_allowed(")
        .expect("handle_group_rename 没有调用 legacy_group_rename_allowed 门控");
    let write_at = rename
        .find("db::rename_group(")
        .expect("handle_group_rename 的改名锚点不见了 ⇒ 本判据需随实现更新");
    let emit_at = rename
        .find("state.app.emit(\"groups-updated\"")
        .expect("handle_group_rename 的 UI 广播锚点不见了");
    assert!(
        read_at < gate_at && gate_at < write_at && gate_at < emit_at,
        "治理权威判定/门控必须先于 legacy 改名与广播（read {read_at} / gate {gate_at} / write {write_at} / emit {emit_at}）"
    );
    let before_write = &rename[..write_at];
    assert!(
        before_write.contains("code=GROUP_LEGACY_RENAME_REJECTED"),
        "handle_group_rename 的拒绝分支必须留具名码 GROUP_LEGACY_RENAME_REJECTED"
    );
    assert!(
        before_write.contains("reason=state_read_error")
            && before_write.contains("reason=v2_authority"),
        "拒绝日志必须区分「有签名治理权威」与「状态读取失败」两种原因"
    );
    assert!(
        before_write.contains("Ok(authority) => authority"),
        "handle_group_rename 必须把 group_v2_authority 的 Ok(false) 交给 legacy manager 路径（不能被 Ok(true) 以外的分支吞掉）"
    );
    let err_at = before_write
        .find("Err(e) =>")
        .expect("handle_group_rename 判定治理权威失败那一臂不见了 ⇒ 状态损坏时可能继续改名");
    assert!(
        before_write[err_at..].contains("return;"),
        "group_v2_authority 读失败必须 fail closed 直接返回，不得落到改名"
    );
    assert!(
        !before_write.contains("group_v2_active("),
        "handle_group_rename 不得按实际保护能力判权 ⇒ 缺群钥/缺证明会回退 legacy 放过旧改名"
    );
    assert!(
        !before_write.contains("db::get_group_state_v2("),
        "handle_group_rename 不得退回按 gsv2 是否存在判定 ⇒ 缺证明/群名漂移的群会死挡或绕过"
    );

    let db_groups = include_str!("db/groups.rs");
    let snapshot = rust_fn_body(db_groups, "pub fn apply_group_key_snapshot(");
    let snapshot_flat = code_flat(&snapshot);
    let snap_authority_reject = "ifauthority_owner.is_some()&&grant.is_none(){returnOk(reject);}";
    let snap_reject_at = snapshot_flat
        .find(snap_authority_reject)
        .expect("apply_group_key_snapshot 没有在函数开头拒绝「有签名权威 + 无 grant」的旧快照 ⇒ 旧端仍可改名册/群名/时钟");
    let snap_read_flat_at = snapshot_flat
        .find("letv2_authority=group_v2_authority_state(&tx,group_id,receiver_id,receiver_ed25519).map_err(|_|rusqlite::Error::InvalidQuery)?")
        .expect("apply_group_key_snapshot 必须在写任何数据前严格判定治理权威（Err 回滚）");
    let snap_grant_start = snapshot_flat
        .find("ifletSome(proof)=grant{")
        .expect("apply_group_key_snapshot 的 grant 分支锚点不见了");
    let snap_first_write = snapshot_flat
        .find("set_setting(&tx,&slot,&stamp)?")
        .expect("apply_group_key_snapshot 的第一处写锚点不见了");
    assert!(
        snap_read_flat_at < snap_reject_at
            && snap_reject_at < snap_grant_start
            && snap_reject_at < snap_first_write,
        "无 grant 的整笔拒绝必须由开头的严格权威判定直接门控，且早于 grant 分支与任何写入（read {snap_read_flat_at} / reject {snap_reject_at} / grant {snap_grant_start} / write {snap_first_write}）"
    );
    assert!(
        snapshot_flat
            .matches("group_v2_authority_state(&tx,group_id,receiver_id,receiver_ed25519)")
            .count()
            == 1,
        "snapshot 不应再在多处重复按不同条件读治理权威（避免一条路径退回复核旧行为）"
    );
    assert!(
        !snapshot.contains("group_v2_active("),
        "apply_group_key_snapshot 不得按实际保护能力判权 ⇒ 缺群钥/缺证明会回退 legacy 放行旧快照"
    );
    let snap_gate_at = snapshot
        .find("legacy_group_rename_allowed(")
        .expect("apply_group_key_snapshot 没有复用 legacy 改名门控 ⇒ 延迟 legacy 快照仍可改回群名");
    let upsert_at = snapshot
        .find("upsert_group_in_tx(")
        .expect("apply_group_key_snapshot 的 upsert 锚点不见了");
    assert!(
        snap_gate_at < upsert_at,
        "群名门控必须早于 upsert_group_in_tx（gate {snap_gate_at} / upsert {upsert_at}）：它会给 owner 写 name"
    );
    let snap_read_at = snapshot[..snap_gate_at]
        .rfind("group_v2_authority_state(&tx, group_id, receiver_id, receiver_ed25519)")
        .expect("apply_group_key_snapshot 必须在 upsert 前按治理权威判群名门控");
    assert!(
        snapshot[snap_read_at..snap_gate_at].contains("map_err")
            && snapshot[snap_read_at..snap_gate_at].contains('?'),
        "治理权威判定出错必须让快照事务报错回滚（fail closed），不得当成 legacy"
    );

    // 同一不变量也在 legacy 群消息信封路径上：有签名权威时 roster/group_name/creator 都由
    // 签名状态说了算，群消息快照必须整笔拒绝（不能只拦 group_name 而放行 roster 写入）。
    let gossip = rust_fn_body(db_groups, "pub fn apply_group_gossip_snapshot(");
    let gossip_flat = code_flat(&gossip);
    let gossip_read_at = gossip_flat
        .find("letv2_authority=group_v2_authority(&tx,group_id,me,me_ed25519).map_err(|_|rusqlite::Error::InvalidQuery)?")
        .expect("apply_group_gossip_snapshot 必须在写任何数据前严格判定治理权威（Err 回滚）");
    let gossip_reject = "ifv2_authority{returnOk(GroupSnapshotOutcome{applied:false,first_membership});}";
    let gossip_reject_at = gossip_flat
        .find(gossip_reject)
        .expect("apply_group_gossip_snapshot 必须在有签名权威时整笔拒绝（applied:false + first_membership）");
    let gossip_upsert_at = gossip_flat
        .find("upsert_group_in_tx(")
        .expect("apply_group_gossip_snapshot 的 upsert 锚点不见了");
    let gossip_members_at = gossip_flat
        .find("replace_group_members_in_tx(")
        .expect("apply_group_gossip_snapshot 的成员表写锚点不见了");
    assert!(
        gossip_read_at < gossip_reject_at
            && gossip_reject_at < gossip_upsert_at
            && gossip_reject_at < gossip_members_at,
        "群消息的权威整笔拒绝必须早于 upsert 与成员表写（read {gossip_read_at} / reject {gossip_reject_at} / upsert {gossip_upsert_at} / members {gossip_members_at}）"
    );
    assert!(
        !gossip.contains("legacy_group_rename_allowed("),
        "apply_group_gossip_snapshot 不应再保留只拦群名的旧门控 ⇒ 有权威时群消息仍可注入名册/creator"
    );
    assert!(
        !gossip.contains("group_v2_active("),
        "apply_group_gossip_snapshot 不得按实际保护能力判权 ⇒ 缺群钥/缺证明会回退 legacy 放行群消息快照"
    );
}

/// 已接受签名 v2 状态存在时，群治理命令（改名 / 加人 / 移人）只允许签名状态里的 creator 本人；
/// 管理员只是数据，不能再借命令入口改群；只有从未接受签名状态的真 legacy 群回退 legacy manager。
/// 行为半边：
/// `signed_v2_group_rejects_admin_key_grant_but_allows_owner_and_legacy_admin`、
/// `signed_state_authority_blocks_legacy_admin_and_rename_when_protection_incomplete` 与
/// `signed_group_change_is_owner_only_under_v2_authority` 真跑 DB/命令 helper。
/// 这里钉命令层接线与顺序（锚点缺失即 panic，防扫描型守卫空转）：
/// - 三个 manager-capable 命令都必须在初读之后、本地写库/广播之前，**持锁重读群行**
///   并调用 `signed_state_blocks_non_owner`（它内部用 `group_v2_authority_state` 判断治理
///   权威，读失败 `?` 向上拒绝；`Ok(false)` 才回退真 legacy）；
/// - 越权分支必须复用既有 `GROUP_*_OWNER_ONLY` 码并 `return Err(coded(...))`，不能只打日志；
/// - `group_appoint_admin` / `group_remove_admin` 本来就是 creator-only，由既有
///   `group_management_authorization_is_checked_before_the_write` 守住，不在此重复。
#[test]
fn v2_group_governance_commands_recheck_owner_only_under_lock() {
    let commands = include_str!("commands/groups.rs");
    let cases: [(&str, &str, &str, &str, &[&str]); 3] = [
        (
            "pub async fn rename_group(",
            "GROUP_RENAME_OWNER_ONLY",
            "db::rename_group(",
            "db::get_group_checked(&dbc, &group_id)",
            &["Message::GroupRename", "publish_group_state_v2", "groups-updated"],
        ),
        (
            "pub async fn group_add_member(",
            "GROUP_ADD_MEMBER_OWNER_ONLY",
            "db::invite_group_member(",
            "db::get_group_checked(&dbc, &group_id)",
            &["resend_group_key_to", "send_group_payload", "groups-updated"],
        ),
        (
            "pub async fn group_remove_member(",
            "GROUP_REMOVE_OWNER_ONLY",
            // 成员移除/换钥/移除 pending 的原子写集收在事务助手里；调用点必须在判权之后、
            // 提交之前。助手内部的顺序与 pending 落盘另由 signed_group_state_v2_removal_path 守住。
            "remove_member_and_mark_removal_pending_in_tx(",
            "db::get_group_checked(&tx, &group_id)",
            &[
                "resend_group_key_to",
                "Message::GroupMemberRemoved",
                "insert_group_system_message",
                "groups-updated",
            ],
        ),
    ];
    for (sig, owner_code, write_anchor, reread_anchor, after_anchors) in cases {
        let body = rust_fn_body(commands, sig);
        let reread_at = body.find(reread_anchor).unwrap_or_else(|| {
            panic!(
                "{sig} 没有在初读之后持锁重读群行（缺 `{reread_anchor}`）⇒ 旧的 creator 可能放行 v2 管理员"
            )
        });
        let helper_at = body
            .find("signed_state_blocks_non_owner(")
            .unwrap_or_else(|| {
                panic!(
                    "{sig} 没有调用 signed_state_blocks_non_owner ⇒ 有签名权威群的管理员仍可改名/加人/移人"
                )
            });
        let code_at = body[helper_at..]
            .find(owner_code)
            .map(|i| helper_at + i)
            .unwrap_or_else(|| {
                panic!("{sig} 的 v2 越权拒绝必须复用既有 owner-only 码 {owner_code}")
            });
        let write_at = body.find(write_anchor).unwrap_or_else(|| {
            panic!("{sig} 的写锚点 `{write_anchor}` 不见了 ⇒ 本判据需随实现更新")
        });
        assert!(
            reread_at < helper_at && helper_at < code_at && code_at < write_at,
            "{sig}: 必须按「持锁重读群行 → 严格读治理权威判权 → owner-only 拒绝 → 本地写库」的顺序（重读 {reread_at} / 判权 {helper_at} / 拒绝 {code_at} / 写 {write_at}）"
        );
        assert!(
            body[..helper_at].contains("s.db.lock()"),
            "{sig}: v2 判权之前必须先拿到 DB 锁（否则重读与写之间仍有 TOCTOU 窗口）"
        );
        assert!(
            body[helper_at..code_at].contains("return Err(crate::error_codes::coded("),
            "{sig}: v2 越权必须 return Err(coded(...))，不得静默继续或只打日志"
        );
        for anchor in after_anchors {
            let at = body
                .find(anchor)
                .unwrap_or_else(|| panic!("{sig} 的写/广播锚点 `{anchor}` 不见了"));
            assert!(
                code_at < at,
                "{sig}: v2 越权拒绝必须早于 `{anchor}`（拒绝 {code_at} / 锚点 {at}）⇒ 不能先写库或先广播"
            );
        }
    }

    // 另外三条原本只靠 `groups.creator == 本机` 的「仅群主」管理命令（任命/撤销管理员、
    // 转让群主）也必须走同一身份感知门控：身份已换的旧群主（设备 id 仍是 creator）
    // 不得保留任命/撤职/转让能力。
    for sig in [
        "pub async fn group_appoint_admin(",
        "pub async fn group_remove_admin(",
        "pub async fn transfer_group_creator(",
    ] {
        let body = rust_fn_body(commands, sig);
        assert!(
            body.contains("signed_state_blocks_non_owner("),
            "{sig} 没有调用 signed_state_blocks_non_owner ⇒ 身份已换的旧群主仍可保留仅群主管理权"
        );
        assert!(
            body.contains("s.identity.ed25519_public_b64()"),
            "{sig} 没有把当前本地身份公钥传给治理门控"
        );
    }

    // helper 自己必须用 `group_v2_authority_state` 判断治理权威（读错 Err 向上，而非折成
    // legacy），并要求调用者同时是签名状态的 creator 与持锁重读的本地 creator。
    let helper = rust_fn_body(commands, "pub(crate) fn signed_state_blocks_non_owner(");
    let authority_at = helper
        .find("db::group_v2_authority_state(")
        .expect("signed_state_blocks_non_owner 没有判断已接受签名状态的治理权威");
    let authority_end = helper[authority_at..]
        .find(';')
        .map(|i| authority_at + i)
        .unwrap_or(helper.len());
    assert!(
        helper[authority_at..authority_end].contains("map_err")
            && helper[authority_at..authority_end].contains('?'),
        "命令层治理权威判定失败必须 Err（fail closed），不得折成 legacy 放行"
    );
    assert!(
        helper.contains("group_v2_authority_state(conn, group_id, me, me_ed25519)"),
        "命令层必须按已接受签名状态 + 当前本地身份自证判断治理权威（不要求当前群钥/对端自证）"
    );
    assert!(
        helper.contains("me_ed25519"),
        "命令层判权必须把当前本地 Ed25519 身份传给严格状态读取（身份换钥后 fail closed）"
    );
    assert!(
        helper.contains("signed_group_change_allowed("),
        "命令层必须复用 db::signed_group_change_allowed 纯门控（有权威时管理员不是管理者）"
    );
    assert!(
        helper.contains("current_creator") && helper.contains("signed_owner"),
        "命令层判权必须同时比对持锁重读的本地 creator 与签名状态的 creator"
    );
    assert!(
        code_flat(&helper).contains("owner==me"),
        "命令层判权必须要求调用者就是签名状态的 creator（本地 creator 漂移不得放行假群主）"
    );
    assert!(
        !helper.contains("db::group_v2_active("),
        "命令层判权不得按实际保护能力判定 ⇒ 缺群钥/缺证明会回退 legacy 放行管理员"
    );
    assert!(
        !helper.contains("get_group_state_v2("),
        "命令层不得退回按 gsv2 是否有效直接判定（应复用 authority_state 的严格读取）"
    );
}

/// 有签名治理权威时的存储层 grant/epoch 接线：
/// - `apply_group_key_snapshot` 在函数开头严格判 `group_v2_authority_state`：有权威 + 无 grant
///   必须早退 `Ok(reject)`（零写入）；grant 分支只有在有权威时才执行 owner==creator 限制与
///   签名 `key_epoch` 水位，真 legacy 群不得按签名状态抬水位（但 legacy `gk-epoch` 检查必须
///   保留），读错/fail closed 仍让事务回滚；
/// - e75 的 `sign_group_transfer_v2` 规则有意不随保护能力放宽：只要存在已接受状态，
///   缺任一当前成员证明就拒绝转让（混合/降级群转让必须补齐所有证明）。
#[test]
fn signed_state_authority_keeps_v2_grant_rules_even_when_protection_incomplete() {
    let db_groups = include_str!("db/groups.rs");
    let snapshot = rust_fn_body(db_groups, "pub fn apply_group_key_snapshot(");
    let snapshot_flat = code_flat(&snapshot);
    let early_authority_at = snapshot_flat
        .find("letv2_authority=group_v2_authority_state(&tx,group_id,receiver_id,receiver_ed25519).map_err(|_|rusqlite::Error::InvalidQuery)?")
        .expect("snapshot 没有在开头严格判定治理权威（读错必须 Err 回滚）");
    let early_reject = "ifauthority_owner.is_some()&&grant.is_none(){returnOk(reject);}";
    let early_reject_at = snapshot_flat
        .find(early_reject)
        .expect("snapshot 没有在开头拒绝「有签名权威 + 无 grant」的旧快照 ⇒ 旧端仍可改名册/群名/时钟");
    let grant_start = snapshot
        .find("if let Some(proof) = grant {")
        .expect("apply_group_key_snapshot 的 grant 分支锚点不见了");
    let grant_start_flat = snapshot_flat
        .find("ifletSome(proof)=grant{")
        .expect("apply_group_key_snapshot 的 grant 分支扁平锚点不见了");
    let first_write_flat = snapshot_flat
        .find("set_setting(&tx,&slot,&stamp)?")
        .expect("apply_group_key_snapshot 的第一处写锚点不见了");
    assert!(
        early_authority_at < early_reject_at
            && early_reject_at < grant_start_flat
            && early_reject_at < first_write_flat,
        "有权威 + 无 grant 的整笔拒绝必须早于 grant 分支与任何写入（read {early_authority_at} / reject {early_reject_at} / grant {grant_start_flat} / write {first_write_flat}）"
    );
    let grant_end = snapshot[grant_start..]
        .find("} else if left.is_some() || seen.is_some() {")
        .map(|i| grant_start + i)
        .expect("apply_group_key_snapshot 的 grant 分支结束锚点不见了");
    let grant = &snapshot[grant_start..grant_end];
    assert!(
        !grant.contains("group_v2_authority(")
            && !grant.contains("group_v2_active(")
            && !grant.contains("get_group_state_v2("),
        "grant 分支必须复用快照开头那一次严格权威判定（不得在分支里按保护能力/gsv2 存在与否重判）"
    );
    assert!(
        grant.contains("let creator = authority_owner"),
        "有签名权威时 grant 的 creator 必须取签名状态里的 creator，不能取本地 legacy 行"
    );
    assert!(
        grant.contains("if authority_owner.is_some() && sender_id != creator.as_str()"),
        "有签名权威时 owner-only 的 sender==creator 限制必须由 authority_owner 守卫（真 legacy 群管理员 grant 不得被死挡）"
    );
    assert!(
        grant.contains("group_v2_sender_allowed(")
            && grant.contains("sender_ed25519")
            && grant.contains("receiver_ed25519"),
        "有签名权威时 legacy GroupKeyGrant 还必须把发送者当前 Ed25519 钉到状态成员自证（设备 id 字符串相同不够）"
    );
    assert!(
        grant.contains("let v2_epoch = authority_epoch;"),
        "签名 epoch 水位必须在有治理权威时抬升；真 legacy 群必须为 0 以保留 legacy 行为"
    );
    assert!(
        grant.contains("proof.key_epoch < current_epoch")
            && grant.contains("proof.key_epoch == current_epoch && current_key.is_some()"),
        "legacy epoch/key 连续性检查必须保留（真 legacy 群仍由 gk-epoch 防旧钥/旧主回滚）"
    );
    assert!(
        !grant.contains("signed_group_change_allowed"),
        "grant 分支不得退回旧纯门控判定"
    );
    assert!(
        !snapshot.contains("group_v2_active("),
        "存储层旧通道门控不得按实际保护能力判定（缺群钥/缺证明会回退 legacy 放权）"
    );

    let state_src = include_str!("db/group_state_v2.rs");
    let transfer = rust_fn_body(state_src, "pub(crate) fn sign_group_transfer_v2(");
    assert!(
        transfer.contains("get_group_state_v2(tx, group_id)?"),
        "sign_group_transfer_v2 必须继续严格读取已接受状态"
    );
    assert!(
        transfer.contains("if accepted_v2_state.is_some()")
            && transfer.contains("cannot transfer: incomplete v2 member proofs"),
        "e75 规则必须保留：已有签名状态但缺成员证明时拒绝转让"
    );
    assert!(
        !transfer.contains("group_v2_active(") && !transfer.contains("group_v2_authority("),
        "e75 转让规则有意不随保护能力/权威门控放宽（只要存在已接受状态，转让必须补齐所有证明）"
    );
}

/// 旧版 `GroupCreatorChanged` 与一次性 `GroupMemberRemoved` 由已接受签名状态的治理权威挡住：
/// 有签名权威或状态读失败必须留具名码并直接返回（v2 群主转让/移除只认群主签名的 GroupStateV2）；
/// 只有从未接受签名状态的真 legacy 群才落旧规则。保护能力不完整（缺群钥/缺自证/漂移）不回退。
///
/// 行为半边：`db::startup_safety_tests::v2_transfer_refuses_missing_member_proof_and_keeps_creator`
/// 真跑签名转让；这里钉接线与顺序（锚点缺失即 panic，防扫描型守卫空转）：
/// - `handle_group_creator_changed` 必须在 `db::set_group_creator(` 之前严格调用
///   `db::group_v2_authority(&dbc, &group_id)`；`Ok(true)` 与 `Err` 都走具名拒绝码
///   `GROUP_LEGACY_CREATOR_CHANGE_REJECTED` 并 `return`，`Ok(false)` 才落到原有 legacy v1 判定；
/// - 签名 `GroupStateV2` 接收路径仍走 `db::apply_direct_group_state_v2`，其内部
///   `accept_group_state_v2` 仍负责 `set_group_creator`（含转让），不得被旧通道拒绝码挡住；
/// - `handle_group_member_removed` 同样按治理权威门控，拒绝早于删群/删成员写点；
/// - 主动退群 `handle_group_member_left` 仍走旧通道通知剩余成员/群主（不得被门控一并挡死）。
#[test]
fn legacy_creator_change_and_removal_are_rejected_under_v2_authority() {
    let membership = include_str!("network/transport/group_membership.rs");
    let creator = rust_fn_body(membership, "async fn handle_group_creator_changed(");
    let read_at = creator
        .find("db::group_v2_authority(&dbc, &group_id, &state.device_id, &me_ed)")
        .expect("handle_group_creator_changed 没有按已接受签名状态判断治理权威 ⇒ 缺群钥/缺证明的 v2 群仍可被旧转让帧改 creator");
    let write_at = creator
        .find("db::set_group_creator(")
        .expect("handle_group_creator_changed 的 legacy 写锚点不见了 ⇒ 本判据需随实现更新");
    assert!(
        read_at < write_at,
        "治理权威判定必须先于 legacy creator 写（read {read_at} / write {write_at}）"
    );
    let before_write = &creator[..write_at];
    assert!(
        before_write.contains("code=GROUP_LEGACY_CREATOR_CHANGE_REJECTED"),
        "旧版 creator 变更被拒必须留具名码 GROUP_LEGACY_CREATOR_CHANGE_REJECTED"
    );
    assert!(
        before_write.contains("reason=v2_authority")
            && before_write.contains("reason=state_read_error"),
        "拒绝日志必须区分「有签名治理权威」与「状态读取失败」两种原因"
    );
    let ok_false_at = before_write
        .find("Ok(false) => {}")
        .expect("Ok(false) 必须留给 legacy v1 路径（不能被权威判定吞掉）");
    let ok_true_at = before_write
        .find("Ok(true) =>")
        .expect("group_v2_authority 的 Ok(true) 拒绝臂不见了");
    let err_at = before_write
        .find("Err(e) =>")
        .expect("group_v2_authority 的 Err 拒绝臂不见了 ⇒ 状态损坏时可能继续改 creator");
    assert!(
        ok_false_at < ok_true_at && ok_true_at < err_at,
        "拒绝臂顺序应为 Ok(false) 放行 → Ok(true) 拒绝 → Err 拒绝"
    );
    assert!(
        before_write[ok_true_at..err_at].contains("return;")
            && before_write[err_at..].contains("return;"),
        "有签名权威与状态读失败都必须 fail closed 直接返回，不得落到 legacy creator 写"
    );
    assert!(
        before_write.contains("g.creator == from && g.members.contains(&to)"),
        "legacy v1 的「当前 creator 发起且新群主是成员」判定必须保留"
    );
    assert!(
        ok_false_at < write_at && ok_true_at < write_at && err_at < write_at,
        "三个分支都必须排在 legacy 写之前"
    );
    assert!(
        !before_write.contains("group_v2_active("),
        "handle_group_creator_changed 不得按实际保护能力判权 ⇒ 缺群钥/缺证明会回退 legacy 让旧主改 creator"
    );
    assert!(
        !before_write.contains("db::get_group_state_v2("),
        "handle_group_creator_changed 不得退回按 gsv2 是否存在判定 ⇒ 缺证明/群名漂移的群会死挡或绕过"
    );

    // 签名 v2 路径仍能改 creator：GroupStateV2 接收臂经 apply_direct_group_state_v2，
    // 其内部接受助手用 next.creator 落 groups.creator（转让靠签名状态推进，不走旧帧）。
    let arms = include_str!("network/transport/handle_group.rs");
    let group_arms = rust_fn_body(arms, "async fn handle_group_messages(");
    assert!(
        group_arms.contains("db::apply_direct_group_state_v2("),
        "GroupStateV2 接收臂必须仍走签名状态接受入口（转让改 creator 的正路）"
    );
    let state_src = include_str!("db/group_state_v2.rs");
    assert!(
        state_src.contains("set_group_creator(&tx, group_id, &next.creator)"),
        "签名 GroupStateV2 接受助手必须仍按签名状态写入 creator（含转让）"
    );
    assert!(
        !state_src.contains("GROUP_LEGACY_CREATOR_CHANGE_REJECTED"),
        "旧版 GroupCreatorChanged 的拒绝码不得进入签名状态接受路径"
    );

    // 签名移除流程已落地：显式移人的旧版一次性 GroupMemberRemoved 只在从未接受签名状态的
    // 真 legacy 群才可驱动删除/名册变更（设计 §6.5：旧 GroupMemberRemoved 只用于 v1）。
    // 有签名权威或状态读失败必须留具名码并 return，且门控早于删群/删成员写点。
    let removed = rust_fn_body(membership, "async fn handle_group_member_removed(");
    let removed_gate_at = removed
        .find("db::group_v2_authority(&dbc, &group_id, &state.device_id, &me_ed)")
        .expect("handle_group_member_removed 没有按已接受签名状态判断治理权威 ⇒ 缺群钥/缺证明的 v2 群仍可被旧移除帧删掉");
    let removed_reject_at = removed
        .find("code=GROUP_LEGACY_REMOVAL_REJECTED")
        .expect("旧版移除帧在有签名权威时被拒必须留具名码 GROUP_LEGACY_REMOVAL_REJECTED");
    let removed_delete_at = removed
        .find("db::delete_group(&dbc, &group_id)")
        .expect("handle_group_member_removed 的 RemoveSelf 删除锚点不见了 ⇒ 本判据需随实现更新");
    let removed_member_write_at = removed
        .find("db::remove_group_member(&dbc, &group_id, &to)")
        .expect("handle_group_member_removed 的 RemoveOther 写锚点不见了 ⇒ 本判据需随实现更新");
    let removed_gate = &removed[removed_gate_at..removed_delete_at];
    assert!(
        removed_gate_at < removed_reject_at
            && removed_reject_at < removed_delete_at
            && removed_reject_at < removed_member_write_at,
        "治理权威判定与拒绝必须早于删群/删成员写点（gate {removed_gate_at} / reject {removed_reject_at} / delete {removed_delete_at} / write {removed_member_write_at}）"
    );
    assert!(
        removed_gate.contains("reason=v2_authority")
            && removed_gate.contains("reason=state_read_error")
            && removed_gate.contains("return;"),
        "旧版移除帧被拒必须区分有签名权威 / 状态读取失败，并 fail closed 直接返回"
    );
    assert!(
        !removed.contains("group_v2_active("),
        "handle_group_member_removed 不得按实际保护能力判权 ⇒ 缺群钥/缺证明会回退 legacy 让旧移除帧删群"
    );
    // 主动退群在 v2 治理权威下不再接受无证明通知：handle_group_member_left 必须按已接受
    // 签名状态判权威并校验退群证明；真 legacy 群仍保留旧的无证明直接通道（见上方分支）。
    let left = rust_fn_body(membership, "async fn handle_group_member_left(");
    assert!(
        left.contains("db::group_v2_authority_state(")
            && left.contains("db::verify_group_member_leave_proof(")
            && left.contains("GROUP_MEMBER_LEFT_PROOF_REJECTED")
            && left.contains("reason=missing_proof")
            && !left.contains("group_v2_active("),
        "handle_group_member_left 必须按已接受签名状态（治理权威）校验退群证明；缺证明不得改成员表，也不得按实际保护能力回退 legacy"
    );
}

/// 已接受 v2 状态存在时，群消息消费前必须把发送者当前 Ed25519 钉到状态成员自证：
/// `handle_gossip` 在计算 `group_consumable` 时调用 `db::group_v2_sender_allowed(`，并在
/// `if !group_consumable { return; }` 之前完成；读状态/本地身份失败按不消费处理（fail closed）；
/// 真 legacy（无 gsv2）由 DB helper 返回合法，旧版静态成员表/好友锚点行为保持不变。
#[test]
fn group_message_admission_binds_sender_key_to_v2_state_proof() {
    let gossip_src = include_str!("network/transport/gossip.rs");
    let handle = rust_fn_body(gossip_src, "async fn handle_gossip(");
    let gate_at = handle
        .find("db::group_v2_sender_allowed(")
        .expect("handle_gossip 没有校验发送者当前 Ed25519 与已接受 v2 状态成员自证");
    let identity_gate_at = handle
        .find("let group_v2_identity_consumable =")
        .expect("handle_gossip 的发送者身份准入块锚点不见了");
    let consumable_at = handle
        .find("let group_consumable =")
        .expect("handle_gossip 的 group_consumable 锚点不见了");
    let consume_guard_at = handle
        .find("if !group_consumable {")
        .expect("handle_gossip 的消费守卫锚点不见了");
    assert!(
        identity_gate_at < gate_at && gate_at < consumable_at && consumable_at < consume_guard_at,
        "发送者身份绑定必须在 group_consumable 计算内、消费守卫之前（identity {identity_gate_at} / gate {gate_at} / consumable {consumable_at} / guard {consume_guard_at}）"
    );
    let gate_window = &handle[identity_gate_at..consumable_at];
    assert!(
        gate_window.contains("env.sender_ed25519")
            && gate_window.contains("state.identity.ed25519_public_b64()"),
        "发送者身份必须取已通过信任门/验签的 env.sender_ed25519，本地身份取当前 identity"
    );
    assert!(
        handle.contains("GROUP_ENVELOPE_V2_SENDER_MISMATCH")
            && handle.contains("GROUP_ENVELOPE_V2_IDENTITY_UNVERIFIABLE"),
        "发送者身份不符/本地身份不可校验必须留具名日志码"
    );
    let db_state = include_str!("db/group_state_v2.rs");
    let helper = rust_fn_body(db_state, "pub fn group_v2_sender_allowed(");
    assert!(
        helper.contains("member_ed25519_from_state(&envelope.state, sender_id)")
            && helper.contains("local_identity_matches_state(&envelope.state, me, me_ed25519)"),
        "发送者准入必须同时校验本地身份与发送者在状态里的已验签成员自证"
    );
    assert!(
        helper.contains("let Some(envelope) = get_group_state_v2(conn, group_id)? else")
            && helper.contains("return Ok(true);"),
        "无已接受 gsv2 状态（真 legacy）必须返回 Ok(true) 保持旧行为"
    );
}

/// 2026-12-28 审查：群文件控制面（Offer/Chunk/Done/Cancel/Resume/完成 ACK）与群历史
/// 请求/应答同样必须把链路对端当前 Ed25519 钉到已接受 v2 状态的成员自证。只凭
/// device_id 仍在静态名册会让换过公钥的旧设备继续注文件/读历史/伪造回执。
#[test]
fn group_file_and_history_control_admission_binds_sender_key_to_v2_state_proof() {
    let files = include_str!("network/transport/group_file.rs");
    let helper = rust_fn_body(files, "fn group_file_sender_identity_allowed(");
    assert!(
        helper.contains("db::group_v2_sender_allowed(")
            && helper.contains("state.identity.ed25519_public_b64()")
            && helper.contains("peer_key.unwrap_or_default()"),
        "群文件身份门必须同时核对当前本地身份、对端当前 Hello 公钥与签名状态成员自证"
    );
    for signature in [
        "pub(crate) async fn handle_group_file_cancel(",
        "async fn handle_group_file_resume(",
        "async fn handle_group_file_offer(",
        "async fn handle_group_file_done(",
        "async fn handle_group_file_complete_ack(",
        "async fn handle_group_file_chunk(",
    ] {
        let body = rust_fn_body(files, signature);
        assert!(
            body.contains("group_state_peer_key(")
                && body.contains("group_file_sender_identity_allowed("),
            "{signature} 缺少当前身份绑定门 ⇒ 换钥后的旧 device_id 仍可驱动群文件控制面"
        );
    }
    let history = include_str!("network/group_history.rs");
    for signature in [
        "pub fn handle_reply(",
        "pub async fn handle_request(",
    ] {
        let body = rust_fn_body(history, signature);
        assert!(
            body.contains("group_state_peer_key(")
                && body.contains("db::group_v2_sender_allowed("),
            "{signature} 缺少当前身份绑定门 ⇒ 换钥后的旧 device_id 仍可读/灌群历史"
        );
    }
}

/// 重连时的群历史补拉是群消息入库的第二条路径：历史页没有信封上的 Ed25519，对**当前成员**
/// 必须用本机保存的当前 Hello/friend 身份证据（v2att + friends.ed25519）核对该 sender 仍
/// 绑在已接受 v2 状态成员自证上；不符的行不落库，本地身份/状态读坏时整页 fail closed。
/// **非当前成员**（已退群/被移除的前成员或任意未知 sender_id）按设计 §6.4 的当前成员证词
/// 放行——只有 sender_id、没有 sender-origin proof，不得因不在当前名册静默丢掉历史行。
#[test]
fn group_history_page_admission_binds_sender_to_v2_state_proof() {
    let history = include_str!("network/group_history.rs");
    let page = rust_fn_body(history, "async fn try_one_page(");
    let gate_at = page
        .find("db::group_v2_history_sender_allowed(")
        .expect("群历史落库前没有校验 sender 当前身份与已接受 v2 状态成员自证");
    let apply_at = page
        .find("db::apply_group_history_page(")
        .expect("群历史落库锚点不见了");
    assert!(
        gate_at < apply_at,
        "历史发送者身份准入必须早于 apply_group_history_page（gate {gate_at} / apply {apply_at}）"
    );
    for marker in [
        "GROUP_HISTORY_V2_SENDER_MISMATCH",
        "GROUP_HISTORY_V2_IDENTITY_UNVERIFIABLE",
        "PageAttempt::DbFailure",
        "state.identity.ed25519_public_b64()",
    ] {
        assert!(
            page.contains(marker),
            "群历史身份准入缺少锚点 `{marker}`（失败必须留具名码并整页 fail closed）"
        );
    }
    let db_state = include_str!("db/group_state_v2.rs");
    let helper = rust_fn_body(db_state, "pub fn group_v2_history_sender_allowed(");
    assert!(
        helper.contains("get_peer_v2_attestation(conn, sender_id)")
            && helper.contains("get_friend_pubkeys_checked(conn, sender_id)")
            && helper.contains("member_ed25519_from_state(&envelope.state, sender_id)"),
        "历史发送者准入必须同时使用当前 v2att、friend ed25519 证据与状态成员自证"
    );
    assert!(
        helper.contains("Ok(anchors > 0)") || helper.contains("anchors > 0"),
        "缺失全部当前身份证据必须 fail closed（不得凭 sender_id 放行）"
    );
    // §6.4：非当前成员（状态里找不到唯一有效自证）必须走证词放行，而不是 Ok(false)；
    // 这段必须位于「当前成员换身份硬闸」（sender_id == me / anchors）之前。反例自证：
    // 把该分支改回 Ok(false) 会让 non_current 里出现 return Ok(false) / 找不到 Ok(true) ⇒ 红。
    let expected_at = helper
        .find("let Some(expected) = crate::e2ee_v2::member_ed25519_from_state(&envelope.state, sender_id)")
        .expect("历史发送者准入必须按当前状态自证区分「当前成员 / 非当前成员」");
    let self_at = helper[expected_at..]
        .find("if sender_id == me")
        .map(|i| expected_at + i)
        .expect("当前成员的 me 直通分支不见了");
    let non_current_branch = &helper[expected_at..self_at];
    assert!(
        non_current_branch.contains("return Ok(true);"),
        "非当前成员（前成员/未知 sender）必须按 §6.4 当前成员证词放行；拒绝会静默丢掉前成员历史"
    );
    assert!(
        !non_current_branch.contains("return Ok(false);"),
        "不得仅因发送者不在当前名册/缺当前证据就拒绝历史行（§6.4 没有 sender-origin proof）"
    );
    assert!(
        helper[self_at..].contains("return Ok(false);"),
        "当前成员身份证据不符仍必须是硬闸 Ok(false)（不得被证词规则放宽）"
    );
}

/// E2EE v2 群状态帧（2026-12-18 接线）：路由归群族、先绑直接发送方、只经存储接受助手落库、
/// 先核对本次 Hello 密钥；群表与快照由 DB 同事务更新，成功后在锁外广播。
///
/// 钉的是**顺序与形状**（行为半边是 `db::group_state_v2` 的现有接受/拒绝真值表 +
/// `dispatch_arms_and_volume_arms_agree` 的族臂逐一对应）。下面每条都有正控：能找到锚点
/// 才断言，找不到直接 panic，绝不让判据在空文本上恒绿。
#[test]
fn group_state_v2_receiver_binds_sender_accepts_only_through_store_and_emits_after_accept() {
    let view = crate::network::transport_src_for_guards();
    let transport = rust_fn_body(&view, "pub async fn handle_message(");
    let transport_flat = code_flat(&transport);
    assert!(
        !transport_flat.contains("Message::GroupStateV2{..}=>{}"),
        "顶层 transport 不许再安全忽略 GroupStateV2：那会把签名状态帧静默丢掉"
    );
    assert!(
        transport_flat.contains("|Message::GroupStateV2{..})=>handle_group_messages("),
        "GroupStateV2 必须归入 `handle_group_messages` 的群族分发臂（不是独立丢帧臂）"
    );

    let arms = include_str!("network/transport/handle_group.rs");
    let body = rust_fn_body(arms, "async fn handle_group_messages(");
    let arm_at = body
        .find("Message::GroupStateV2 {")
        .expect("handle_group 里没有 GroupStateV2 的处理臂 ⇒ 这一帧今天没人接");
    let catch_at = body.rfind("_ => {}").expect("catch-all 不见了 ⇒ 锚点失效");
    assert!(
        arm_at < catch_at,
        "处理臂排在 catch-all 之后就是死代码：症状与漏路由一样（状态更新静默失效）"
    );
    let arm = &body[arm_at..catch_at];

    // 发送方绑定（必须先于 DB 锁与接受调用）：
    // - 群主直连：`issuer == peer`，且本次 Hello 公钥 == issuer_ed25519；
    // - 成员转发：`peer != issuer`，但必须是候选名册成员且 Hello 公钥 == 该成员的 v2 自证公钥。
    //   转发者不是签发者，不能跳过「成员 + 公钥」绑定直接落库。
    let forwarded_at = arm
        .find("let forwarded = envelope.issuer != peer_id;")
        .expect("GroupStateV2 接收臂必须区分群主直连与非签发者转发");
    let key_at = arm
        .find("group_state_peer_key(state, peer_id)")
        .expect("必须比对当前已验签 Hello 的公钥");
    let forwarder_check_at = arm
        .find("group_state_forwarder_bound(&envelope, peer_id, peer_key.as_deref())")
        .expect("非签发者转发必须经成员/公钥绑定判据（不可仅凭 issuer != peer 放行）");
    let forwarder_reject_at = arm
        .find("code=GROUP_STATE_V2_FORWARDER_REJECTED")
        .expect("转发者未绑定到候选名册成员时必须留具名码 GROUP_STATE_V2_FORWARDER_REJECTED");
    let unbound_issuer_at = arm
        .find("code=GROUP_STATE_V2_UNBOUND_ISSUER")
        .expect("直连签发者 Hello 公钥不匹配必须留具名码 GROUP_STATE_V2_UNBOUND_ISSUER");
    let forwarder_at = arm
        .find("let forwarder = if forwarded {")
        .expect("必须把转发者身份显式传给 DB 接受入口（用于拒绝无锚点转发）");
    let lock_at = arm
        .find("let dbc = state.db.lock")
        .expect("GroupStateV2 接收臂必须显式持 DB 锁把接受调用包住");
    let accept_at = arm
        .find("db::apply_direct_group_state_v2(")
        .expect("GroupStateV2 必须经签名状态接受入口");
    assert!(
        key_at < forwarded_at
            && forwarded_at < forwarder_check_at
            && forwarder_check_at < forwarder_at
            && forwarder_at < lock_at
            && lock_at < accept_at,
        "发送方绑定顺序必须是 取 Hello 公钥 → 区分直连/转发 → 成员+公钥绑定 → forwarder → DB 锁 → accept（key {key_at} / forwarded {forwarded_at} / bound {forwarder_check_at} / forwarder {forwarder_at} / lock {lock_at} / accept {accept_at}）"
    );
    assert!(
        arm[key_at..forwarder_at].contains("envelope.issuer_ed25519"),
        "群主直连路径必须比对 Hello 公钥与 envelope.issuer_ed25519"
    );
    assert!(
        forwarder_reject_at < forwarder_at && unbound_issuer_at < forwarder_at,
        "两类发送方绑定失败都必须在构造 forwarder / 进入 DB 锁之前留痕并返回"
    );
    assert!(
        arm[..lock_at].contains("return;"),
        "发送方绑定失败那一支必须当场返回，不许落到 accept"
    );
    assert!(
        code_flat(&arm[accept_at..]).contains(
            "&dbc,&envelope,&transfers,forwarder,&state.device_id,&state.identity,"
        ),
        "apply_direct_group_state_v2 必须收到本次校验过的 forwarder（直连为 None、转发为 Some((peer, hello_key))）"
    );
    assert!(
        lock_at < accept_at,
        "accept 必须在 DB 锁块里执行，不能先调用再补锁"
    );

    // 成功后才广播；拒绝走具名 warn，且日志带群 / 发送方 / 原因。
    let emit_at = arm
        .find("state.app.emit(\"groups-updated\"")
        .expect("接受成功后必须广播 groups-updated");
    assert!(
        accept_at < emit_at,
        "groups-updated 必须在 accept 成功之后才广播（accept {accept_at} / emit {emit_at}）"
    );
    assert!(
        arm[accept_at..emit_at].contains("Ok(true)"),
        "只有提交新状态才能发事件，重复帧与拒绝均不刷新"
    );
    let rejected_at = arm
        .find("code=GROUP_STATE_V2_REJECTED")
        .expect("拒绝路径必须留具名码 GROUP_STATE_V2_REJECTED");
    assert!(
        accept_at < rejected_at,
        "拒绝日志必须来自 accept 的失败分支"
    );
    for field in ["group={}", "sender={peer_id}", "reason={reason}"] {
        assert!(
            arm.contains(field),
            "GROUP_STATE_V2_REJECTED 日志缺字段 `{field}` ⇒ 事后无法定位群/发送方/拒绝原因"
        );
    }

    // DB 锁块与接受调用必须是同步的；唯一允许的 await 是 `Ok(true)` 之后（锁外）的
    // 待重放撤回（`replay_pending_recalls_for_group`）。持锁块内不得出现 await。
    assert!(arm[accept_at..emit_at].contains("state.group_keys"));
    let store = rust_fn_body(all_db_src(), "pub(crate) fn apply_direct_group_state_v2(");
    assert!(store.find("accept_group_state_v2(conn, candidate, transfers, key, forwarder.is_some(), me)?").unwrap()
        < store.find("installed(raw)").unwrap());
    let match_at = arm
        .find("match accepted {")
        .expect("GroupStateV2 接收臂必须在 DB 锁块外按 apply 结果分支");
    assert!(
        lock_at < accept_at && accept_at < match_at,
        "DB 锁块必须先于 accept、accept 必须包在锁块内，并在锁外 match 结果"
    );
    assert!(
        !arm[..match_at].contains(".await"),
        "GroupStateV2 的 DB 锁块 / 接受调用里出现 await ⇒ 锁跨 await"
    );
    assert_eq!(
        arm.matches(".await").count(),
        2,
        "GroupStateV2 接收臂只允许两处 await：提交后锁外的待重放撤回 + 按 apply 结果回的 GroupStateAck；新增异步副作用需同步更新守卫"
    );
    let ack_send_at = arm
        .find("send_group_state_ack(")
        .expect("提交/幂等命中后必须回 GroupStateAck（发送端据此清 pending）");
    assert!(
        match_at < ack_send_at && arm[ack_send_at..].contains(".await"),
        "GroupStateAck 必须在 match accepted 之后、真正 await 发送（抢在提交前回 ACK 会让丢事务变成永久假确认）"
    );
    for forbidden in [
        "handle_group_key(",
        "db::set_group_state_v2(",
        "db::set_setting(",
        "db::upsert_group(",
        "db::replace_group_members(",
        "db::replace_group_admins(",
        "db::rename_group(",
        "db::delete_group(",
        "db::create_group(",
        "Message::Ack",
        "try_send(",
    ] {
        assert!(
            !arm.contains(forbidden),
            "GroupStateV2 接收臂不许出现 `{forbidden}`：禁止绕过原子接受入口或产生额外副作用"
        );
    }
}

/// 签名 v2 转让的 UX 副作用：active-v2 接收端拒绝旧版 `GroupCreatorChanged` 后，
/// 旧通道上的「群主已变更」系统消息与待重放撤回必须由签名 `GroupStateV2` 接收路径补上。
///
/// 行为半边：纯函数 `signed_state_creator_changed` 的真值表在
/// `network::transport::tests::signed_v2_creator_change_notice_only_for_existing_group_with_new_owner`；
/// 这里钉接线与顺序（锚点缺失即 panic，防扫描型守卫空转）：
/// - 接受前在同一把 DB 锁内用 `db::get_group_checked` 严格读旧群（区分「群不存在」与「读失败」）；
///   读失败留具名码 `GROUP_STATE_V2_PRIOR_READ_FAILED` 并按「无旧群」处理，**不得 return/? 阻断接受**；
/// - 只在 `Ok(true)` 分支内、且 `signed_state_creator_changed(旧 creator, 新 creator)` 为真时：
///   先 `insert_group_system_message`（文案用既有的
///   `group_creator_changed_text(state, &resolve_nickname(state, &envelope.state.creator))`），
///   再 `replay_pending_recalls_for_group(...).await`，最后 `groups-updated`；
/// - `Ok(false)`（同一状态重放）不插消息、不重放；DB 锁块在任何 await 之前结束；
/// - 发起方自己不会收到自己的签名状态，本机转让命令仍负责给发起方插提示（不依赖本路径）。
#[test]
fn signed_group_state_v2_transfer_restores_creator_notice_and_recall_replay() {
    let arms = include_str!("network/transport/handle_group.rs");
    let body = rust_fn_body(arms, "async fn handle_group_messages(");
    let arm_at = body
        .find("Message::GroupStateV2 {")
        .expect("handle_group 里没有 GroupStateV2 处理臂 ⇒ 无法补回群主变更的 UX 副作用");
    let catch_at = body.rfind("_ => {}").expect("catch-all 不见了 ⇒ 锚点失效");
    let arm = &body[arm_at..catch_at];
    let flat = code_flat(arm);

    let lock_at = flat
        .find("letdbc=state.db.lock")
        .expect("GroupStateV2 接收臂必须持 DB 锁读旧群并接受状态");
    let prior_at = flat
        .find("db::get_group_checked(&dbc,&envelope.state.group_id)")
        .expect("必须在接受前用 get_group_checked 严格读旧群（存在性 + creator）；折叠读法分不清读失败");
    let accept_at = flat
        .find("db::apply_direct_group_state_v2(")
        .expect("GroupStateV2 必须仍经 apply_direct_group_state_v2 原子接受");
    assert!(
        lock_at < prior_at && prior_at < accept_at,
        "旧群 creator 必须在同一把 DB 锁内、接受之前读取（lock {lock_at} / prior {prior_at} / accept {accept_at}）"
    );
    let read_window = &flat[prior_at..accept_at];
    assert!(
        read_window.contains("code=GROUP_STATE_V2_PRIOR_READ_FAILED"),
        "旧群读失败必须留具名码 GROUP_STATE_V2_PRIOR_READ_FAILED"
    );
    assert!(
        read_window.contains("Err(e)=>{") && read_window.contains("None"),
        "旧群读失败那一臂必须降级成「没有旧群」(None) ⇒ 不插提示"
    );
    assert!(
        !read_window.contains("return") && !read_window.contains("?"),
        "旧群只是 UX 读数：读失败不得 return/? 阻断一份有效签名状态的接受"
    );
    let match_at = flat
        .find("matchaccepted{")
        .expect("必须在 DB 锁块外 match apply 结果");
    assert!(accept_at < match_at, "match accepted 必须排在 accept 之后");
    assert!(
        !flat[..match_at].contains(".await"),
        "DB 锁块 / 接受调用里出现 await ⇒ 锁跨 await"
    );
    assert_eq!(
        flat.matches(".await").count(),
        2,
        "签名状态接收臂只允许两处 await：Ok(true) 锁外的待重放撤回 + 按 apply 结果回的 GroupStateAck"
    );
    let ack_send_at = flat
        .find("send_group_state_ack(")
        .expect("签名状态接收臂提交/幂等命中后必须回 GroupStateAck");
    assert!(
        match_at < ack_send_at && flat[ack_send_at..].contains(".await"),
        "GroupStateAck 必须在 match accepted 之后真正 await 发送"
    );

    let ok_true_at = flat
        .find("Ok(true)=>{")
        .expect("GroupStateV2 接受成功分支不见了");
    let ok_false_at = flat
        .find("Ok(false)=>{}")
        .expect("Ok(false) 分支必须显式保留：同一状态重放不发任何 UX 副作用");
    let rejected_at = flat
        .find("code=GROUP_STATE_V2_REJECTED")
        .expect("拒绝路径必须留 GROUP_STATE_V2_REJECTED");
    assert!(
        match_at < ok_true_at && ok_true_at < ok_false_at && ok_false_at < rejected_at,
        "接受结果分支顺序应为 Ok(true) → Ok(false) → Err 具名拒绝"
    );

    let helper_at = flat
        .find("signed_state_creator_changed(")
        .expect("签名状态路径必须经纯 helper 比较旧 creator 与新状态 creator");
    let events_at = flat
        .find("signed_state_owner_change_events(")
        .expect("群主变更提示必须从转让链算出每一次真实换人的稳定事件版本（不能只按候选版本）");
    let insert_at = flat
        .find("insert_group_owner_changed_notice(")
        .expect("群主变更时必须插入带确定性事件 id 的群内系统消息（锚点缺失则守卫不得空转）");
    let replay_at = flat
        .find("replay_pending_recalls_for_group(")
        .expect("群主变更后必须重放该群待处理撤回");
    let emit_anchor = "state.app.emit(\"groups-updated\",&envelope.state.group_id)";
    let emit_at = flat
        .find(emit_anchor)
        .expect("接受成功后必须广播 groups-updated");
    assert!(
        ok_true_at < helper_at
            && helper_at < events_at
            && events_at < insert_at
            && insert_at < replay_at
            && replay_at < emit_at
            && emit_at < ok_false_at,
        "UX 副作用必须全在 Ok(true) 分支内，顺序为 判定 creator 变更 → 算变更事件 → 按事件插提示 → 重放撤回 → groups-updated（helper {helper_at} / events {events_at} / insert {insert_at} / replay {replay_at} / emit {emit_at}）"
    );
    for (anchor, at, expected) in [
        ("insert_group_owner_changed_notice(", insert_at, 1usize),
        // 签名移除提示也必须使用确定性事件 ID；群主提示
        // 必须全部走带确定性事件 id 的入口，不得再退回随机 sys-<uuid>。
        ("insert_group_system_message_with_id(", insert_at + 1, 1),
        ("insert_group_system_message(", insert_at + 1, 0),
        ("replay_pending_recalls_for_group(", replay_at, 1),
        (emit_anchor, emit_at, 1),
    ] {
        assert_eq!(
            flat.matches(anchor).count(),
            expected,
            "GroupStateV2 接收臂的 `{anchor}` 数量应为 {expected}（首次 at {at}）：群主提示走确定性事件 id 入口 + 一处签名移除提示；不得在 Ok(false)/Err/普通更新路径重复插入、重放或广播"
        );
    }
    let helper_call = &flat[helper_at..events_at];
    assert!(
        helper_call.contains("prior.as_ref().map(|g|g.creator.as_str())")
            && helper_call.contains("&envelope.state.creator"),
        "helper 的参数必须是「旧群 creator（无旧群为 None）」与「envelope.state.creator」"
    );
    let events_call = &flat[events_at..insert_at];
    assert!(
        events_call.contains("prior_version")
            && events_call.contains("&transfers")
            && events_call.contains("&envelope")
            && events_call.contains("creator.as_str()"),
        "事件计算必须用「旧群主 + 本机已接受状态版本 + 本次转让证明链 + 候选状态」⇒ 只播本次新增的真实换人"
    );
    let insert_call = &flat[insert_at..replay_at];
    assert!(
        insert_call.contains("&envelope.state.group_id")
            && insert_call.contains("event_version")
            && insert_call.contains("&creator"),
        "每条事件提示必须带同一个 group_id + 该事件的 state_version + 新群主（稳定消息 id 的三要素）"
    );
    let replay_call = &flat[replay_at..emit_at];
    assert!(
        replay_call.contains("state,&envelope.state.group_id") && replay_call.contains(".await"),
        "重放必须针对同一个 group_id 且真正 await（replay_pending_recalls_for_group(...).await）"
    );
    // 已接受状态版本（prior_state_version）必须与旧群读数同一把 DB 锁内、接受之前读，
    // 读失败只留痕（具名码）并降级，不得阻断有效状态接受；否则事件版本会算错或丢失。
    let prior_version_read = flat
        .find("db::get_group_state_v2(&dbc,&envelope.state.group_id)")
        .expect("接受前必须在同一把 DB 锁内读本机已接受状态版本（否则会把旧转让证明重新播报）");
    assert!(
        prior_at < prior_version_read && prior_version_read < accept_at,
        "已接受状态版本读数必须与旧群读数同一窗口、接受之前（prior {prior_at} / version {prior_version_read} / accept {accept_at}）"
    );
    assert!(
        read_window.contains("code=GROUP_STATE_V2_PRIOR_STATE_READ_FAILED")
            && read_window.contains("prior_state_version"),
        "状态版本读失败必须留具名码 GROUP_STATE_V2_PRIOR_STATE_READ_FAILED 并降级（不得吞成别的原因）"
    );
    assert!(
        flat.contains("prior_state_version.unwrap_or_else(")
            || flat.contains("prior_state_version.unwrap_or("),
        "状态版本读失败时应退化到「只看候选」而不是重播旧链（保留 UX 提示）"
    );
    // review 第 1 条：active v2 拒收旧版一次性 GroupMemberRemoved 后，剩余成员的「被移出」提示
    // 必须由这份已验证的签名状态驱动（旧名册有、新名册没有），且在 groups-updated 之前落库。
    let removed_members_at = flat
        .find("signed_state_removed_members(")
        .expect("签名状态接受路径必须按新旧名册计算被移除成员（移除提示要基于有效确认）");
    let removed_text_at = flat
        .find("group_member_removed_text(")
        .expect("被签名状态移除的成员必须补一条「已被移出群聊」系统提示");
    let removed_insert_at = flat[..removed_text_at]
        .rfind("insert_group_system_message_with_id(")
        .expect("被移出提示必须使用确定的事件 ID");
    assert!(
        replay_at < removed_members_at
            && removed_members_at < removed_insert_at
            && removed_insert_at < removed_text_at
            && removed_text_at < emit_at,
        "移除提示必须在重放之后、groups-updated 之前，且顺序为 算移除成员 → 插系统消息 → 写文案（members {removed_members_at} / insert {removed_insert_at} / text {removed_text_at} / emit {emit_at}）"
    );
    let removed_notice_call = &flat[removed_members_at..emit_at];
    assert!(
        removed_notice_call.contains("prior.as_ref().map(|g|g.members.as_slice())")
            && removed_notice_call.contains("&envelope.state.members")
            && removed_notice_call.contains("departure_notice_id(state,&envelope.state.group_id,&removed)")
            && removed_notice_call.contains("resolve_nickname(state,&removed)"),
        "移除成员列表必须来自接受前读到的旧群名册与新签名名册；文案用 group_member_removed_text + resolve_nickname"
    );

    // 纯函数本体也必须真的在做 creator 比较（不能只留名字）：去掉比较即红。
    let notices = include_str!("network/transport/member_notices.rs");
    let helper = rust_fn_body(notices, "pub fn signed_state_creator_changed(");
    let helper_flat = code_flat(&helper);
    assert!(
        helper_flat.contains("prior_creator.is_some_and(|prior|prior!=next_creator)"),
        "signed_state_creator_changed 必须比较旧/新 creator，并把 None（无旧群）视为不提示"
    );
    let removed_helper = rust_fn_body(notices, "pub fn signed_state_removed_members(");
    let removed_helper_flat = code_flat(&removed_helper);
    assert!(
        removed_helper_flat.contains("letSome(prior)=prior_memberselse{returnVec::new();}")
            && removed_helper_flat.contains("!next_members.iter().any(|n|n==*m)"),
        "signed_state_removed_members 必须把无旧群视为空、只报告旧名册有而新名册没有的成员"
    );

    // 稳定事件身份三件套：只对真正换人的版本产事件（跳过旧证明）、id 由群+版本+新群主
    // 确定、文案仍走既有 group_creator_changed_text + resolve_nickname；缺任一即失去去重或文案。
    let owner_events = rust_fn_body(notices, "pub fn signed_state_owner_change_events(");
    let owner_events_flat = code_flat(&owner_events);
    assert!(
        owner_events_flat.contains("*version>prior_version")
            && owner_events_flat.contains("sort_by_key(")
            && owner_events_flat.contains("creator!=current")
            && owner_events_flat
                .contains("events.push((version,creator.to_string()))"),
        "signed_state_owner_change_events 必须过滤旧转让证明、按版本排序、只对真正换人的版本产事件（否则会重播历史或压掉第二次转让）"
    );
    let notice_id = rust_fn_body(notices, "pub fn owner_changed_notice_msg_id(");
    assert!(
        code_flat(&notice_id)
            .contains("sys-owner-changed:{group_id}:{event_version}:{creator}"),
        "群主变更消息 id 必须由 群 + 事件版本 + 新群主 确定（同一事件跨端稳定、两次转让不同）"
    );
    let owner_insert = rust_fn_body(notices, "pub fn insert_group_owner_changed_notice(");
    let owner_insert_flat = code_flat(&owner_insert);
    assert!(
        owner_insert_flat.contains("owner_changed_notice_msg_id(group_id,event_version,creator)")
            && owner_insert_flat.contains(
                "group_creator_changed_text(state,&resolve_nickname(state,creator))"
            )
            && owner_insert_flat.contains("insert_group_system_message_with_id("),
        "群主变更提示必须用确定性 id + 既有 group_creator_changed_text/resolve_nickname，并经带 id 的本地系统消息入口落库"
    );
    let with_id = rust_fn_body(notices, "pub fn insert_group_system_message_with_id(");
    assert!(
        code_flat(&with_id).contains(
            "insert_system_message_with_id(state,&format!(\"group:{group_id}\"),msg_id,text)"
        ),
        "带 id 的群系统消息入口必须把同一 msg_id 原样交给 insert_system_message_with_id"
    );
    // 已存在同一消息（历史同步先到 / 本地已插）时真实系统消息入口不得再推一次 UI 事件。
    let share = include_str!("commands/share.rs");
    let system_with_id = rust_fn_body(share, "pub fn insert_system_message_with_id(");
    let system_with_id_flat = code_flat(&system_with_id);
    assert!(
        system_with_id_flat.contains("db::insert_message_if_new(&dbc,&rec)")
            && system_with_id_flat.contains("if!inserted{return;}"),
        "insert_system_message_with_id 必须按 msg_id 幂等：重复（同 id、历史同步先到）不再 emit message-received"
    );

    // 发起方（旧群主）不会收到自己发出的签名状态（publish 的 recipient 排除 me），
    // 系统提示仍由本地命令落库：v2 群用本次签发转让状态版本生成确定性 id，legacy 群
    // 没有版本可依则保留既有随机 id 入口。这条不依赖签名接收路径，不能被本次改动破坏。
    let commands = include_str!("commands/groups.rs");
    let local = code_flat(&rust_fn_body(commands, "pub async fn transfer_group_creator("));
    let set_creator = local
        .find("db::set_group_creator(")
        .expect("本地转让命令缺 set_group_creator");
    let local_owner_insert = local
        .find("insert_group_owner_changed_notice(")
        .expect("发起方不会收到自己的 GroupStateV2：本地转让命令必须仍给发起方插入「群主已变更」系统消息");
    let local_fallback_insert = local
        .find("insert_group_system_message(")
        .expect("legacy 群（无签名状态版本）必须保留既有随机 id 的群主变更提示入口");
    assert!(
        set_creator < local_owner_insert && set_creator < local_fallback_insert,
        "本地群主变更提示必须发生在 creator 写入成功之后（v2 与 legacy 两条分支）"
    );
    let version_read = local
        .find("db::get_group_state_v2(&tx,&group_id)")
        .expect("本地转让必须从本次签发的转让状态读事件版本（否则各端 id 不一致）");
    assert!(
        local.find("db::sign_group_transfer_v2(").unwrap() < version_read
            && version_read < local.find("tx.commit()").expect("本地转让缺少事务提交"),
        "事件版本必须取自本次 sign_group_transfer_v2 落库、事务提交之前的转让状态"
    );
    let owner_branch = &local[local_owner_insert..local_fallback_insert];
    assert!(
        owner_branch.contains("s,&group_id,version,&new_creator"),
        "本地 v2 转让提示必须传 group_id + 转让事件版本 + 新群主（与接收端同一把确定性 id）"
    );
    let fallback_branch = &local[local_fallback_insert..];
    assert!(
        fallback_branch.contains("group_creator_changed_text(s,&name)"),
        "legacy 群主变更提示仍用既有 group_creator_changed_text 文案"
    );
}

/// 构建器保持纯函数；签名由 DB 内的群主入口统一执行，命令和重连都须真正使用它。
#[test]
fn group_state_v2_builder_is_pure_and_wired_to_owner_sync() {
    let e2ee = include_str!("e2ee_v2.rs");
    let body = rust_fn_body(e2ee, "pub fn build_owner_group_state_v2(");
    let body_flat = code_flat(&body);
    for required in [
        "verify_member_v2_attestation(",
        "sign_group_state(",
        "validate_group_state_v2(&envelope)",
        "accept_group_state_after(Some(local),&envelope)",
        "identity.ed25519_public_b64()!=creator_attestation.ed25519_pubkey",
        "checked_add(1)",
        "key_wraps:Vec::new()",
    ] {
        assert!(
            body_flat.contains(required),
            "build_owner_group_state_v2 缺少必需步骤 `{required}` ⇒ 构建器可能跳过验签/群主公钥绑定/本地续接/版本/空封装约束"
        );
    }
    for forbidden in [
        ".await",
        "db::",
        "try_send(",
        ".emit(",
        "state.db",
        "state.app",
        "state.logger",
        "state.group_keys",
    ] {
        assert!(
            !body.contains(forbidden),
            "build_owner_group_state_v2 必须是纯构建器，不许含 `{forbidden}`（不落库、不发送、不碰运行时状态）"
        );
    }

    let db = rust_fn_body(all_db_src(), "pub(crate) fn prepare_owner_group_state_v2(");
    for step in ["get_peer_v2_attestation(", "build_owner_group_state_v2(", "set_group_state_v2("] {
        assert!(code_flat(&db).contains(step), "群主同步缺少 {step}");
    }
    let view = crate::network::transport_src_for_guards();
    let publish = rust_fn_body(&view, "pub(crate) async fn publish_group_state_v2(");
    assert!(publish.contains("db::prepare_owner_group_state_v2("));
    assert!(publish.contains("Message::GroupStateV2"));
    let key_check = publish.find("pending_group_keys").expect("先判定该成员的群钥是否仍在待发");
    let send = publish.find("try_send(").unwrap();
    assert!(key_check < send && code_flat(&publish[key_check..send]).contains(".get(&id)"));
    assert!(code_flat(&publish[key_check..send]).contains(".contains(group_id)"));
    assert!(code_flat(&publish).contains("key_pending||try_send("), "待发群钥必须阻止提前投递快照");
    assert!(publish[send..].contains("pending_group_states.insert("), "钥匙待发或投递失败都必须登记快照重试");
    let identity = rust_fn_body(&view, "async fn handle_identity_and_friend_messages(");
    let (hello, heartbeat) = identity.split_once("Message::Heartbeat {").unwrap();
    assert!(hello.find("flush_pending_group_keys(").unwrap() < hello.find("sync_group_states_after_hello(").unwrap());
    assert!(!heartbeat.contains("requeue_group_keys_for_peer("), "心跳不得全量重登记群密钥");
    assert!(heartbeat.contains("retry_unconfirmed_group_keys("), "心跳只复送一次已入队未确认的群钥");
    assert!(heartbeat.contains("retry_group_states_v2("));
    assert!(!heartbeat.contains("sync_group_states_after_hello("));
    for function in ["pub async fn distribute_group_key(", "pub async fn rename_group(", "async fn resend_group_key_to(", "pub async fn transfer_group_creator("] {
        let command = rust_fn_body(all_commands_src(), function);
        assert!(command.contains("publish_group_state_v2("), "{function} 未接通签名群状态发送");
    }
}

/// 当前成员转发已接受群状态（离线恢复）：发送端只读已落库封套、不签发；接收端转发者必须
/// 是候选名册成员且本次 Hello 公钥绑定其 v2 自证；无本地锚点不接受转发首次交付。
/// 行为半边：`db::group_state_v2_tests::forwarded_group_state_requires_member_bound_sender_and_existing_anchor`
/// / `forwarded_group_state_still_requires_a_continuous_owner_transfer_chain` 与
/// `network::transport::tests::group_state_forwarder_is_member_and_hello_key_bound`。
#[test]
fn forwarded_group_state_is_non_signing_member_bound_and_anchor_gated() {
    let db_src = all_db_src();
    let forwardable = rust_fn_body(db_src, "pub(crate) fn forwardable_group_state_v2(");
    let forwardable_flat = code_flat(&forwardable);
    for required in [
        "get_group_checked(conn,group_id)",
        "!group.members.iter().any(|m|m==me)",
        "get_group_state_v2(conn,group_id)?",
        "!state.members.iter().any(|m|m==me)",
        "!state.v2_members.iter().any(|a|{a.device_id==me&&a.ed25519_pubkey==my_key&&a.version==crate::e2ee_v2::MEMBER_V2_VERSION})",
        "Ok(Some(envelope))",
    ] {
        assert!(
            forwardable_flat.contains(&code_flat(required)),
            "forwardable_group_state_v2 缺少 `{required}` ⇒ 可能把非成员/非当前名册或错钥的封套当可转发"
        );
    }
    for forbidden in [
        "sign_group_state(",
        "build_owner_group_state_v2(",
        "accept_group_state_after(",
        "set_group_state_v2(",
        "set_setting(",
        "remember_transfer_v2(",
        "unwrap_group_v2(",
        "install_group_key",
        "try_send(",
        ".emit(",
        ".await",
    ] {
        assert!(
            !forwardable_flat.contains(forbidden),
            "forwardable_group_state_v2 是只读转发入口，不许含 `{forbidden}`（成员绝不签发/改库/发帧）"
        );
    }

    let view = crate::network::transport_src_for_guards();
    let publish = rust_fn_body(&view, "pub(crate) async fn publish_group_state_v2(");
    let publish_flat = code_flat(&publish);
    let owner_at = publish_flat
        .find("letowner=db::prepare_owner_group_state_v2(")
        .expect("publish 必须仍先走群主签发/发布路径");
    let fallback_at = publish_flat
        .find("Ok(None)=>{db::forwardable_group_state_v2(")
        .expect("仅当群主路径返回 Ok(None) 时才允许读取已落库封套转发");
    assert!(
        owner_at < fallback_at,
        "群主签发路径必须先于成员转发回退（owner {owner_at} / fallback {fallback_at}）"
    );
    assert!(
        publish_flat.contains("code=GROUP_STATE_V2_FORWARDED"),
        "成员实际转发必须留具名码 GROUP_STATE_V2_FORWARDED"
    );

    let store = rust_fn_body(db_src, "pub(crate) fn apply_direct_group_state_v2(");
    let store_flat = code_flat(&store);
    for required in [
        "ifletSome((peer,peer_key))=forwarder{",
        "peer!=candidate.issuer",
        "state.members.iter().any(|m|m==peer)",
        "a.device_id==peer&&a.ed25519_pubkey==peer_key&&a.version==crate::e2ee_v2::MEMBER_V2_VERSION",
        "returnErr(\"forwarder is not a current member bound to the signed state\".into())",
        "accept_group_state_v2(conn,candidate,transfers,key,forwarder.is_some(),me)?",
    ] {
        assert!(
            store_flat.contains(&code_flat(required)),
            "apply_direct_group_state_v2 缺少 `{required}` ⇒ 转发者可能绕过成员/公钥绑定或锚点限制"
        );
    }
    let forward_check_at = store_flat
        .find("ifletSome((peer,peer_key))=forwarder{")
        .unwrap();
    let accept_call_at = store_flat
        .find("accept_group_state_v2(conn,candidate,transfers,key,forwarder.is_some(),me)?")
        .unwrap();
    assert!(
        forward_check_at < accept_call_at,
        "转发者的成员/公钥绑定必须先于任何接受调用与 DB 写入"
    );

    let accept = rust_fn_body_nth(db_src, "fn accept_group_state_v2(", 0);
    let accept_flat = code_flat(&accept);
    assert!(
        accept_flat.contains("forwarded:bool"),
        "accept_group_state_v2 必须显式接收 forwarded 标志（决定是否允许首次 bootstrap）"
    );
    let forwarded_gate_at = accept_flat
        .find("ifforwarded{")
        .expect("accept_group_state_v2 缺少无锚点转发拒绝门");
    let bootstrap_issuer_at = accept_flat
        .find("candidate.issuer!=candidate.state.creator")
        .expect("legacy bootstrap 的 issuer==creator 检查不见了");
    assert!(
        forwarded_gate_at < bootstrap_issuer_at,
        "无锚点转发拒绝必须发生在任何 legacy bootstrap 校验/写入之前（gate {forwarded_gate_at} / bootstrap {bootstrap_issuer_at}）"
    );
    assert!(
        accept_flat.contains("nolocalv2anchor"),
        "无锚点转发拒绝必须留下可辨认的 no local v2 anchor 原因"
    );

    let helper = rust_fn_body(&view, "fn group_state_forwarder_bound(");
    let helper_flat = code_flat(&helper);
    for required in [
        "ifforwarder==envelope.issuer{returnfalse;}",
        "letSome(key)=forwarder_keyelse{returnfalse;};",
        "state.members.iter().any(|m|m==forwarder)",
        "a.device_id==forwarder&&a.ed25519_pubkey==key&&a.version==crate::e2ee_v2::MEMBER_V2_VERSION",
    ] {
        assert!(
            helper_flat.contains(&code_flat(required)),
            "group_state_forwarder_bound 缺少 `{required}` ⇒ 转发者可能不比成员身份/Hello 公钥"
        );
    }

    let arms = include_str!("network/transport/handle_group.rs");
    let body = rust_fn_body(arms, "async fn handle_group_messages(");
    let arm_at = body
        .find("Message::GroupStateV2 {")
        .expect("handle_group 里没有 GroupStateV2 处理臂");
    let catch_at = body.rfind("_ => {}").expect("catch-all 不见了 ⇒ 锚点失效");
    let arm = &body[arm_at..catch_at];
    let arm_flat = code_flat(arm);
    for required in [
        "letforwarded=envelope.issuer!=peer_id;",
        "group_state_forwarder_bound(&envelope,peer_id,peer_key.as_deref())",
        "peer_key.as_deref()!=Some(&envelope.issuer_ed25519)",
        "code=GROUP_STATE_V2_FORWARDER_REJECTED",
        "code=GROUP_STATE_V2_UNBOUND_ISSUER",
        "letforwarder=ifforwarded{peer_key.as_deref().map(|key|(peer_id,key))}else{None};",
        "db::apply_direct_group_state_v2(&dbc,&envelope,&transfers,forwarder,&state.device_id,&state.identity,",
        "code=GROUP_STATE_V2_FORWARD_ACCEPTED",
        "ifremoving_self&&forwarder.is_none(){",
    ] {
        assert!(
            arm_flat.contains(&code_flat(required)),
            "GroupStateV2 接收臂缺少 `{required}` ⇒ 转发路径的发送方绑定/锚点门/移除限制不完整"
        );
    }
    let removal_at = arm_flat
        .find("db::apply_direct_group_state_v2_removal(")
        .expect("签名移除入口不见");
    let removal_gate_at = arm_flat
        .find("ifremoving_self&&forwarder.is_none(){")
        .expect("移除分支必须排除转发状态");
    assert!(
        removal_gate_at < removal_at,
        "转发状态不得进入移除删除分支（gate {removal_gate_at} / removal {removal_at}）"
    );
}

/// 被移除者的签名状态移除路径（设计 §6.5）：接收端按「普通接受失败且名册不含本机」走独立
/// 移除分支、锁外发事件；发送端把已落库的最新封套定向补发给被移除设备，失败持久化待发并在
/// 对方 Hello 时重投。行为半边见 `db::group_state_v2_tests::signed_removal_state_deletes_ghost_group_and_keeps_replay_markers`
/// / `removal_state_rejects_stale_non_owner_tampered_or_anchorless_frames_without_deleting_group`
/// / `removal_state_accepts_only_a_continuous_owner_transfer_chain` 与
/// `network::transport::tests::removed_peer_group_state_message_targets_departed_member_with_transfer_history`。
/// 这里钉接线、顺序与禁止项（锚点缺失即 panic，防扫描型守卫空转）：
/// - 普通 `apply_direct_group_state_v2` 保留；只有它失败且 `members` 不含本机时才调移除入口；
/// - 移除入口只在 DB 锁块内调用、锁块在 `match removal`/发事件前结束，移除分支不再 await；
/// - 接受后先清内存群钥、再发 `group-member-removed` + `groups-updated`（同既有 RemoveSelf）；
/// - DB 移除函数验签/验锚点/验授权/版本严格递增后才 `delete_group`，且不安装任何群钥/密钥封装；
/// - 发送端只发已落库封套（不新签），发送前写 `gsv2-left-pending:{peer}`；`try_send` 的 Ok
///   只是入队、不算送达确认（GroupStateV2 无回执帧），故保留到「重新入群/群已删/不再由本机
///   签发」等确认失效才清除；
/// - `group_remove_member` 的成员移除/换钥/`gsv2-left-pending:{peer}` 登记必须在同一个
///   `tx.commit()` 之内（pending 写失败要回滚移人与换钥）；提交后才发布新状态并定向补发；
///   Hello 重投前会先补齐发布，修复「提交后、发布前崩溃」留下的旧状态；
/// - `group_remove_member` 在新状态发布（`resend_group_key_to` 末尾的 publish）之后定向补发；
/// - Hello 在正常成员同步之后重投 pending；send guard 与 helper 的锚点逐条非空。
#[test]
fn signed_group_state_v2_removal_path_is_wired_lock_safe_and_retried_on_hello() {
    // ---- 接收端 handler ----
    let arms = include_str!("network/transport/handle_group.rs");
    let body = rust_fn_body(arms, "async fn handle_group_messages(");
    let arm_at = body
        .find("Message::GroupStateV2 {")
        .expect("handle_group 里没有 GroupStateV2 处理臂 ⇒ 无法核对移除分支");
    let catch_at = body.rfind("_ => {}").expect("catch-all 不见了 ⇒ 锚点失效");
    let arm = &body[arm_at..catch_at];
    let flat = code_flat(arm);
    let normal_at = flat
        .find("db::apply_direct_group_state_v2(")
        .expect("普通接受入口必须保留");
    let removing_self_at = flat
        .find("letremoving_self=!envelope.state.members.iter().any(|m|m==&state.device_id);")
        .expect("必须按「候选名册不含本机」显式进入移除分支");
    let removal_at = flat
        .find("db::apply_direct_group_state_v2_removal(")
        .expect("GroupStateV2 接收臂没有接上签名移除入口");
    let lock_at = flat[..removal_at]
        .rfind("letdbc=state.db.lock")
        .expect("移除入口必须在 DB 锁块内调用");
    let removal_match_at = flat[removal_at..]
        .find("matchremoval{")
        .map(|i| removal_at + i)
        .expect("移除结果必须在 DB 锁块外分支");
    let key_remove_at = flat
        .find(".remove(&envelope.state.group_id)")
        .expect("接受移除后必须清掉内存群钥");
    let emit_at = flat
        .find("emit_signed_self_removal(state,&envelope.state.group_id)")
        .expect("接受移除后必须像 RemoveSelf 一样通知前端");
    assert!(
        normal_at < removing_self_at && removing_self_at < removal_at,
        "普通 apply 必须保留，且只有「名册不含本机」的失败才走移除分支（normal {normal_at} / removing_self {removing_self_at} / removal {removal_at}）"
    );
    assert!(
        flat[removal_at..removal_match_at]
            .contains("db::apply_direct_group_state_v2_removal(&dbc,&envelope,&transfers,&state.device_id,)"),
        "移除分支必须复用同一份 envelope/transfers 与本机 device_id（发送方绑定已在该臂开头校验）"
    );
    assert!(
        lock_at < removal_at && removal_at < removal_match_at,
        "移除调用必须包在 DB 锁块内，并在锁外 match 结果"
    );
    // The inner file-list match also ends in "};". Anchor the actual lock return.
    let block_end = flat[removal_at..]
        .find("(removal,already_applied,files)};")
        .map(|i| removal_at + i)
        .expect("移除 DB 锁块缺少结束");
    assert!(flat[lock_at..removal_at].contains("db::list_group_files(&dbc,"));
    assert!(flat[removal_match_at..emit_at].contains("stop_revoked_group_files(state,&files,&state.device_id)"));
    assert!(
        block_end < removal_match_at,
        "移除 DB 锁块必须在 match removal / 发事件之前结束 ⇒ 锁不得跨 await/emit"
    );
    assert!(
        !flat[block_end..].contains("dbc"),
        "移除分支在 DB 锁块结束后不得再持有/使用 dbc"
    );
    assert!(
        removal_at < key_remove_at && key_remove_at < emit_at,
        "接受移除后必须先清内存群钥、再发事件（remove {key_remove_at} / emit {emit_at}）"
    );
    assert!(
        flat[removal_at..].contains("Ok(true)=>{")
            && flat[removal_at..].contains("Ok(false)=>{"),
        "移除分支必须保留 Ok(true)/Ok(false) 两臂；只有 Ok(true) 清群钥/发事件，Ok(false) 只可回 ACK、不重复副作用"
    );
    let removal_ack_at = flat[removal_at..]
        .find("send_group_state_ack(")
        .expect("移除成功/已删幂等确认后必须回 GroupStateAck（发送端据此清 gsv2-left-pending）");
    assert_eq!(
        flat[removal_at..].matches(".await").count(),
        1,
        "移除分支只允许最终的一处 await：锁外回 GroupStateAck；DB 锁块/事件/日志均不得 await"
    );
    assert!(
        flat[removal_at + removal_ack_at..].contains(".await"),
        "移除分支的 ACK 必须真正 await 发送"
    );
    assert!(
        !flat[lock_at..block_end].contains(".await"),
        "移除 DB 锁块内不得 await"
    );
    assert!(
        flat.contains("code=GROUP_STATE_V2_REMOVAL_REJECTED")
            && flat.contains("group={}")
            && flat.contains("sender={peer_id}")
            && flat.contains("reason={removal_reason}"),
        "移除拒绝必须留具名码 GROUP_STATE_V2_REMOVAL_REJECTED 并带群/发送方/原因"
    );
    for forbidden in ["db::delete_group(", "db::set_setting(", "db::set_group_state_v2(", "install_group_key"] {
        assert!(
            !arm.contains(forbidden),
            "GroupStateV2 接收臂不许直接 `{forbidden}`：删除只许经 DB 移除入口，且不得安装新钥"
        );
    }

    // 事件 helper 与既有 RemoveSelf 同形：两个事件、同步、先 removed 后 groups-updated。
    let notices = include_str!("network/transport/member_notices.rs");
    let emit = rust_fn_body(notices, "pub fn emit_signed_self_removal(");
    let emit_flat = code_flat(&emit);
    let removed_emit = emit_flat
        .find("state.app.emit(\"group-member-removed\",group_id)")
        .expect("签名移除必须发 group-member-removed（前端据此清会话/跳转）");
    let updated_emit = emit_flat
        .find("state.app.emit(\"groups-updated\",group_id)")
        .expect("签名移除必须发 groups-updated（群列表/详情同步刷新）");
    assert!(removed_emit < updated_emit, "事件顺序应与既有 RemoveSelf 一致");
    assert!(!emit.contains(".await"), "事件 helper 必须同步，锁外直接调用");

    // ---- DB 移除入口 ----
    let state_src = include_str!("db/group_state_v2.rs");
    let removal_db = rust_fn_body(state_src, "pub(crate) fn apply_direct_group_state_v2_removal(");
    let removal_db_flat = code_flat(&removal_db);
    for required in [
        "validate_group_state_v2(candidate)?",
        "state.members.iter().any(|m|m==me)",
        "missing local v2 group state anchor",
        "get_group_state_v2(conn,group_id)?",
        "missing local group",
        "accept_group_state_after(Some(anchor),candidate)",
        "issuer key does not match member proof",
        "delete_group_with_floor(conn,group_id,Some(state.state_version))",
        "Ok(true)",
    ] {
        assert!(
            removal_db_flat.contains(&code_flat(required)),
            "DB 移除入口缺少必需步骤 `{required}` ⇒ 校验/授权/删除可能被绕过"
        );
    }
    let validate_db_at = removal_db_flat.find("validate_group_state_v2(candidate)?").unwrap();
    let anchor_db_at = removal_db_flat.find("get_group_state_v2(conn,group_id)?").unwrap();
    let accept_db_at = removal_db_flat
        .find("accept_group_state_after(Some(anchor),candidate)")
        .unwrap();
    let delete_db_at = removal_db_flat
        .find("delete_group_with_floor(conn,group_id,Some(state.state_version))")
        .unwrap();
    assert!(
        validate_db_at < anchor_db_at && anchor_db_at < accept_db_at && accept_db_at < delete_db_at,
        "顺序必须是 验候选 → 验本地锚点 → 验签发权限/版本 → 删除（validate {validate_db_at} / anchor {anchor_db_at} / accept {accept_db_at} / delete {delete_db_at}）"
    );
    for forbidden in [
        "install_group_key",
        "unwrap_group_v2",
        "set_group_state_v2",
        "set_setting",
        "remember_transfer_v2",
        "try_send",
        ".emit(",
        ".await",
    ] {
        assert!(
            !removal_db_flat.contains(forbidden),
            "DB 移除入口不许出现 `{forbidden}`：只删除、不安装新钥/新状态、不发帧"
        );
    }
    for helper in [
        "pub(crate) fn pending_removal_state_groups(",
        "pub(crate) fn mark_pending_removal_state(",
        "pub(crate) fn clear_pending_removal_state(",
    ] {
        assert!(state_src.contains(helper), "缺少持久化待重投移除通知的 `{helper}`");
    }
    assert!(
        state_src.contains("gsv2-left-pending:{peer}"),
        "待重投移除通知必须使用持久化 settings 键 gsv2-left-pending:{{peer}}（不能只存内存）"
    );
    // review 第 4 条：被接受的移除状态版本必须进入 gsv2-floor（≥ 候选 state_version），
    // 不能只记旧锚点版本或 key_epoch。
    let groups_src = include_str!("db/groups.rs");
    let delete_impl =
        code_flat(&rust_fn_body(groups_src, "pub(crate) fn delete_group_with_floor("));
    assert!(
        delete_impl.contains("Some(floor)=removal_floor")
            && delete_impl.contains("floor>stored")
            && delete_impl.contains("set_setting(&tx,&key,&floor.to_string())"),
        "delete_group_with_floor 必须把已验证的移除状态 state_version 抬进 gsv2-floor（且只在比旧下限高时写）"
    );

    // ---- 发送端 helper ----
    let view = crate::network::transport_src_for_guards();
    let builder = rust_fn_body(&view, "fn removed_peer_group_state_message(");
    let builder_flat = code_flat(&builder);
    for required in [
        "envelope.issuer!=me",
        "envelope.state.members.iter().any(|m|m==peer)",
        "e.state.state_version<envelope.state.state_version",
        "Message::GroupStateV2",
    ] {
        assert!(
            builder_flat.contains(&code_flat(required)),
            "移除通知构造器缺少 `{required}` ⇒ 可能给重新入群者发旧移除状态或代他人签发"
        );
    }
    let publish =
        rust_fn_body(&view, "pub(crate) async fn publish_group_state_v2_to_removed_peer(");
    let publish_flat = code_flat(&publish);
    for required in [
        "db::get_group_state_v2(&dbc,group_id)",
        "db::group_transfers_v2(&dbc,group_id)",
        "group_state_peer_key(state,peer)",
        "removed_peer_group_state_message(&envelope,&transfers,&state.device_id,peer)",
        "try_send(state,peer,&msg).await",
        "mark_removal_pending(state,peer,group_id)",
        "clear_removal_pending(state,peer,group_id)",
        "GROUP_STATE_V2_REMOVAL_DEFERRED",
        "GROUP_STATE_V2_REMOVAL_PENDING_DROPPED",
    ] {
        assert!(
            publish_flat.contains(&code_flat(required)),
            "移除通知发送 helper 缺少 `{required}` ⇒ 发送/待发/清理链路不完整"
        );
    }
    for forbidden in [
        "prepare_owner_group_state_v2",
        "unwrap_group_v2",
        "install_group_key",
    ] {
        assert!(
            !publish_flat.contains(forbidden),
            "移除通知必须发已落库封套（不带新钥），不许出现 `{forbidden}`"
        );
    }
    let mark_helper = code_flat(&rust_fn_body(&view, "fn mark_removal_pending("));
    let clear_helper = code_flat(&rust_fn_body(&view, "fn clear_removal_pending("));
    assert!(
        mark_helper.contains("db::mark_pending_removal_state(&dbc,peer,group_id)")
            && clear_helper.contains("db::clear_pending_removal_state(&dbc,peer,group_id)"),
        "待发写/清 helper 必须走持久化 DB 函数（gsv2-left-pending），不能只改内存"
    );
    // review 第 1 条：try_send Ok 只是入队，不是「对方已删本地群」的确认（GroupStateV2 没有回执帧）。
    // pending 必须在发送前落盘并保留；只有确认失效（重新入群 / 群已删 / 不再由本机签发）才清除。
    let sent_at = publish_flat
        .find("try_send(state,peer,&msg).await")
        .expect("发送 helper 必须真正 try_send");
    let sent_window = &publish_flat[sent_at..];
    let ok_at = sent_window
        .find("Ok(())=>{")
        .expect("try_send 成功分支不见了");
    let err_at = sent_window
        .find("Err(e)=>{")
        .expect("try_send 失败分支不见了");
    assert!(
        ok_at < err_at,
        "try_send 结果分支顺序应为 Ok → Err（ok {ok_at} / err {err_at}）"
    );
    let ok_window = &sent_window[ok_at..err_at];
    assert!(
        !ok_window.contains("clear_removal_pending")
            && !ok_window.contains("db::clear_pending_removal_state")
            && ok_window.contains("pending=kept"),
        "try_send Ok 只代表入队，不得据此清掉 pending（必须保留到有确认失效证据；日志标明 pending=kept）"
    );
    let mark_before_send = publish_flat[..sent_at]
        .rfind("mark_removal_pending(state,peer,group_id)")
        .expect("发送前必须先持久化 pending，否则帧入队后链路断掉就成幽灵群");
    assert!(
        mark_before_send < sent_at,
        "pending 写入必须早于 try_send（mark {mark_before_send} / send {sent_at}）"
    );
    let deferred = publish_flat.split("ifenvelope.issuer!=state.device_id{").nth(1).unwrap().split("returnfalse;").next().unwrap();
    assert!(deferred.contains("reason=not_issuer") && !deferred.contains("clear_removal_pending("));
    for reason in ["reason=rejoined", "reason=group_missing"] {
        let at = publish_flat
            .find(reason)
            .unwrap_or_else(|| panic!("确认失效分支 `{reason}` 不见了"));
        assert!(
            publish_flat[..at].contains("clear_removal_pending(state,peer,group_id)"),
            "`{reason}` 是确认通知失效的分支：清除 pending 必须排在该日志之前"
        );
    }
    assert!(
        publish_flat.contains("GROUP_STATE_V2_REMOVAL_PENDING_DROPPED"),
        "失效分支必须留具名码 GROUP_STATE_V2_REMOVAL_PENDING_DROPPED"
    );

    // Hello 在正常成员同步之后重投 pending。
    let flush = rust_fn_body(&view, "async fn flush_pending_removal_states(");
    let flush_flat = code_flat(&flush);
    assert!(
        flush_flat.contains("db::pending_removal_state_groups(")
            && flush_flat
                .contains("publish_group_state_v2_to_removed_peer(state,&group_id,peer).await"),
        "flush_pending_removal_states 必须读持久化列表并重投"
    );
    let republish_at = flush_flat
        .find("publish_group_state_v2(state,&group_id,Some(peer)).await")
        .expect("Hello 重投前必须先补齐群主发布：提交后、发布前崩溃时 gsv2 还是含被移除者的旧版本");
    let removal_send_at = flush_flat
        .find("publish_group_state_v2_to_removed_peer(state,&group_id,peer).await")
        .expect("Hello 重投必须定向发送移除状态");
    assert!(
        republish_at < removal_send_at,
        "必须先按当前群行补齐发布、再定向重投移除状态（republish {republish_at} / send {removal_send_at}）⇒ 否则旧状态会被 stale 检查挡下，pending 永远投不出去"
    );
    let identity = rust_fn_body(&view, "async fn handle_identity_and_friend_messages(");
    let (hello, _) = identity
        .split_once("Message::Heartbeat {")
        .expect("Hello/Heartbeat 分界不见了");
    let proven_at = hello
        .find("if proven {")
        .expect("Hello 的 proven 门控不见了");
    let hello_proven = &hello[proven_at..];
    let sync_at = hello_proven
        .find("sync_group_states_after_hello(state, &device_id).await")
        .expect("Hello 缺正常成员状态同步");
    let flush_at = hello_proven
        .find("flush_pending_removal_states(state, &device_id).await")
        .expect("Hello 必须在 peer 重新连接时重投移除通知");
    assert!(
        sync_at < flush_at,
        "Hello 的重投必须排在正常成员状态同步之后（sync {sync_at} / flush {flush_at}）"
    );

    // 命令层：新状态发布之后（resend_group_key_to 末尾 publish）才定向补发，且仍保留旧控制帧。
    let commands = include_str!("commands/groups.rs");
    let resend = rust_fn_body(commands, "async fn resend_group_key_to(");
    assert!(
        resend.contains("publish_group_state_v2(s, group_id, None).await"),
        "resend_group_key_to 必须在末尾发布最新签名状态（group_remove_member 依赖它先落库）"
    );
    let remove = rust_fn_body(commands, "pub async fn group_remove_member(");
    let helper = rust_fn_body(
        commands,
        "pub(crate) fn remove_member_and_mark_removal_pending_in_tx(",
    );
    let helper_flat = code_flat(&helper);
    let outbox_del_at = helper_flat
        .find("db::delete_group_outbox_for_peer_in_tx(")
        .expect("移人事务必须先清掉指向被移除者的待发群消息");
    let member_del_at = helper_flat
        .find("db::remove_group_member(")
        .expect("移人事务缺少成员表删除");
    let rotate_at = helper_flat
        .find("rotate_group_key_for_remaining(")
        .expect("移人事务缺少群钥轮换");
    let mark_pending_at = helper_flat
        .find("db::mark_pending_removal_state(")
        .expect("移人事务缺少 gsv2-left-pending:{peer} 落盘");
    assert!(
        outbox_del_at < member_del_at
            && member_del_at < rotate_at
            && rotate_at < mark_pending_at,
        "移人事务顺序必须是 清 outbox → 移成员 → 换钥 → 登记移除 pending（outbox {outbox_del_at} / remove {member_del_at} / rotate {rotate_at} / pending {mark_pending_at}）"
    );
    let tx_at = remove
        .find("unchecked_transaction()")
        .expect("group_remove_member 必须开事务");
    let helper_call_at = remove
        .find("remove_member_and_mark_removal_pending_in_tx(")
        .expect("group_remove_member 必须调用原子移人事务助手");
    let commit_at = remove
        .find("tx.commit()")
        .expect("group_remove_member 必须提交移人事务");
    assert!(
        tx_at < helper_call_at && helper_call_at < commit_at,
        "成员移除/换钥/移除 pending 登记必须在 tx.commit() 之前完成（tx {tx_at} / helper {helper_call_at} / commit {commit_at}）"
    );
    assert!(
        code_flat(&remove[helper_call_at..commit_at]).contains(
            "remove_member_and_mark_removal_pending_in_tx(&tx,&group_id,&device_id)?;"
        ),
        "pending 落盘失败必须用 `?` 传播并阻止提交/后续发布，不能只记日志"
    );
    assert_eq!(
        remove.matches("remove_member_and_mark_removal_pending_in_tx(").count(),
        1,
        "group_remove_member 只允许一处原子移人事务调用"
    );
    let resend_at = remove
        .find("resend_group_key_to(s, &group_id, &remaining, key).await")
        .expect("group_remove_member 必须先给剩余成员发新钥/发布新状态");
    let to_removed_at = remove
        .find("publish_group_state_v2_to_removed_peer(s, &group_id, &device_id).await")
        .expect("group_remove_member 必须把当前签名状态定向补发给被移除设备");
    let legacy_at = remove
        .find("Message::GroupMemberRemoved")
        .expect("v1 的 GroupMemberRemoved 控制帧必须保留");
    assert!(
        commit_at < resend_at && resend_at < to_removed_at && to_removed_at < legacy_at,
        "顺序必须是 提交移人事务 → 剩余成员换钥/发布新状态 → 给被移除者补发签名状态 → v1 控制帧（commit {commit_at} / resend {resend_at} / removed {to_removed_at} / legacy {legacy_at}）"
    );
    assert_eq!(
        remove
            .matches("publish_group_state_v2_to_removed_peer(")
            .count(),
        1,
        "group_remove_member 只允许一处定向补发调用"
    );
}

#[test]
fn group_key_fanout_never_skips_a_member_silently() {
    let src = include_str!("commands/groups.rs");
    let sites = src.matches("resolve_effective_x25519(s,").count();
    assert_eq!(sites, 2, "扇出点数量变了（{sites}）⇒ 本判据的分母要跟着改");
    let codes = src.matches("code=GROUP_KEY_MEMBER_SKIPPED").count();
    assert_eq!(
        codes,
        sites * 3,
        "每个可失败臂都要留痕：实际 {codes} 处，期望 {}（静默 continue 会让成员「永远收不到群密钥」无记录）",
        sites * 3
    );
    for reason in ["reason=no_pubkey", "reason=dh_failed", "reason=seal_failed"] {
        assert_eq!(
            src.matches(reason).count(),
            sites,
            "{reason} 的臂数不对 ⇒ 跳过原因没法归因"
        );
    }
}

/// 群命令的**拒绝**必须留痕（越权 / 目标没了 / 状态不对）。
///
/// 界面只拿到一句中文；事后问「为什么这次点不动」时日志里得有一行能按 `code=` 筛的。
/// 守的是「配对的形状」：每个调用点都把 action 与 reason 两个**字面量**并排放进
/// `reject(s, &group_id, "action", "reason", …)` —— 因此这里可以逐对断言，
/// 而不是只断言"码出现过"。输入格式校验（空标题/超长）刻意不在这个族里。
#[test]
fn group_command_rejections_are_traced_not_silent() {
    let src = include_str!("commands/group_files.rs");
    // 只把空白折叠掉：外套 `coded(码, reject(...))` 后 rustfmt 会把参数拆成多行，
    // 但"每个调用点都把 action 与 reason 并排"这条形状判据没变。
    let flat: String = src.split_whitespace().collect();
    let calls = flat.matches("reject(s,").count();
    assert_eq!(calls, 9, "拒绝留痕的调用点数变了（{calls}）⇒ 本判据的分母要跟着改");
    for (action, reason) in [
        ("remind", "target_missing"),
        ("remind", "not_member"),
        ("remind_ack", "not_member"),
        ("remind_ack", "target_missing"),
        ("todo", "not_member"),
        ("todo_edit", "not_authorized"),
        ("todo_edit", "state_refused"),
        ("announcement", "not_owner"),
        ("announcement_delete", "not_owner"),
    ] {
        let needle = format!("\"{action}\",\"{reason}\"");
        assert!(
            flat.contains(&needle),
            "少了一格拒绝留痕：{needle}（{action}/{reason} 不再进日志 ⇒ 这一格又变回静默）"
        );
    }
}

/// 收藏 / 预览 / 清数据的**失败与拒绝**必须留痕（闭环矩阵「可诊断可追溯」）。
///
/// 守两层：① 调用点数（分母）＝13；② 每个 `reason` 字面量都必须出现在某个
/// `reject_favorite(` 调用里（同一句内，跨行也算）—— 只数"码出现过"会被别处的同名串骗过。
/// 纯输入校验（批量超上限、导出路径为空）刻意不在这个族里。
#[test]
fn favorite_failure_paths_are_traced_not_silent() {
    let src = include_str!("commands/favorites.rs");
    let calls = src.matches("reject_favorite(").count() - 1; // 扣掉 fn 定义
    assert_eq!(calls, 13, "留痕调用点数变了（{calls}）⇒ 本判据的分母要跟着改");
    let reasons = [
        ("add", "source_gone", 1),
        ("add", "copy_failed", 1),
        ("add", "attachment_incomplete", 1),
        ("add", "attachment_copy_failed", 1),
        ("preview", "file_gone", 1),
        ("preview", "too_large", 1),
        ("content_preview", "content_missing", 1),
        ("content_preview", "store_read_failed", 1),
        ("content_preview", "path_escape", 2),
        ("content_preview", "file_gone", 1),
        ("content_preview", "too_large", 1),
        ("clear_data", "partial_fs_error", 1),
    ];
    for (action, reason, want) in reasons {
        let got = src.matches(&format!("\"{reason}\"")).count();
        assert!(got >= want, "{action}/{reason} 的留痕不见了（{got} < {want}）");
        let paired = src
            .split("reject_favorite(")
            .skip(1)
            .any(|tail| {
                let head = tail.split(';').next().unwrap_or("");
                head.contains(&format!("\"{action}\"")) && head.contains(&format!("\"{reason}\""))
            });
        assert!(
            paired,
            "{action}/{reason} 没有并排出现在同一个 reject_favorite( … ) 里 ⇒ 配对断了"
        );
    }
}

/// 外链导入/清理与资料推送的失败要留痕（「可诊断可追溯」那两格）。
///
/// ① 外链：`code=LINK_ACTION_REJECTED action=… reason=…`，4 个出口
///    （`clean_export/outside_export` 是**安全信号**；`import` 的 HTTP 非 2xx 与两处超大中止）。
/// ② 资料推送：`PROFILE_PUSH_CLOSED` / `PROFILE_PUSH_TIMEOUT` —— 以前只有中文 warn、按码筛不到。
#[test]
fn link_and_profile_failures_carry_named_codes() {
    let links = include_str!("commands/external_links.rs");
    assert_eq!(
        links.matches("reject_link(").count(),
        5,
        "外链留痕调用点数变了（含定义应为 5）⇒ 分母要跟着改"
    );
    for (action, reason) in [("clean_export", "outside_export"), ("import", "http_status")] {
        let paired = links.split("reject_link(").skip(1).any(|tail| {
            let head = tail.split(';').next().unwrap_or("");
            head.contains(&format!("\"{action}\"")) && head.contains(&format!("\"{reason}\""))
        });
        assert!(paired, "{action}/{reason} 没有并排出现在同一个 reject_link( … ) 里");
    }
    assert_eq!(
        links.matches("\"too_large\"").count(),
        2,
        "超大中止应有两处（Content-Length 预检 + 流式累计）"
    );
    let sys = include_str!("commands/system.rs");
    for code in ["code=PROFILE_PUSH_CLOSED", "code=PROFILE_PUSH_TIMEOUT"] {
        assert_eq!(sys.matches(code).count(), 1, "{code} 的出现次数不是 1（留痕被删或重复）");
    }
}

/// 手机端选图转码 / 同意好友两条链的失败要留痕（「可诊断可追溯」那几格）。
///
/// ① HEIC 转码：Kotlin 返回 null 与 JNI 调用失败是两种不同的降级（前者"转不了但文件还在"，
///    后者"根本没跑通"），共用一句中文时排查分不开 ⇒ 两个码。
/// ② 同意好友：缺对端公钥那条**返回值**早有 `E2EE_PUBKEY_MISSING`（走 `coded()`），
///    但**日志**里没有码；这次把同一件事的两个通道都点名。回执发送失败另有一个
///    `FRIEND_ACCEPT_RESEND_QUEUED`（已登记待补发），与 handshake 的补发码成对。
/// ③ 同意/拒绝时申请已不在待处理表：`FRIEND_REQUEST_GONE`。
#[test]
fn mobile_picker_failures_carry_named_codes() {
    let src = include_str!("commands/mobile_picker.rs");
    for code in [
        "code=HEIC_TRANSCODE_NULL",
        "code=HEIC_TRANSCODE_FAILED",
        "code=FRIEND_ACCEPT_RESEND_QUEUED",
    ] {
        assert_eq!(src.matches(code).count(), 1, "{code} 的出现次数不是 1（留痕被删或重复）");
    }
    // 缺公钥那条复用已有常量，不新造字符串：申请/同意两个返回值出口 + 一个日志出口，
    // 再加撤回帧发送的返回值出口 ⇒ 常量共出现 4 次，且日志那句必须是 `code={}` 拼出来的。
    assert_eq!(
        src.matches("crate::error_codes::E2EE_PUBKEY_MISSING").count(),
        5,
        "缺公钥的常量出现次数变了（四个 coded 出口 + 一个日志出口 = 5）"
    );
    assert!(
        src.contains("code={} 同意好友但缺对端公钥"),
        "缺公钥的**日志**没有配码（返回值的码不能替代日志里的码）"
    );
}

/// F-MSG-060：消息页读失败必须是 `Err`，**不许**折叠成空列表。
///
/// 行为那半：库坏了（表都不在）时 `db::get_messages` 必须报错 —— 如果它返回 `Ok(vec![])`，
/// 界面看到的是「这个会话一条记录都没有」，用户会以为聊天记录全没了（B1-F7 的形状）。
/// 接线那半：命令层必须把错误包成 `消息页读取失败: …` 而不是 `.ok()` / `unwrap_or_default()`。
#[test]
fn broken_db_reading_messages_is_an_error_not_an_empty_page() {
    let conn = rusqlite::Connection::open_in_memory().expect("内存库");
    let got = crate::db::get_messages(&conn, "peer:nobody", 10, 0);
    assert!(
        got.is_err(),
        "表都不存在却返回 Ok ⇒ 这一页会被画成「一条记录都没有」：{got:?}"
    );
    let src = include_str!("commands/chat.rs");
    let body = src
        .split("pub async fn get_messages(")
        .nth(1)
        .expect("get_messages 不见了 ⇒ 判据的锚点要跟着改");
    let head = body.split("\n}\n").next().unwrap_or(body);
    assert!(
        head.contains("消息页读取失败"),
        "命令层没有把读失败包成具名错误 ⇒ 前端只能拿到空列表"
    );
    assert!(
        !head.contains("unwrap_or_default()"),
        "命令层把读失败折成了空列表（正是 B1-F7 要禁的形状）"
    );
}

/// B3-F2 / F-PST-004：「清除聊天数据」的清表清单**不许再手抄漂移**。
///
/// 清单与 schema 是两个事实源，中间原先没有任何判据：加一张表时没人会记得回来加一行
/// ⇒ 新账本表默认成为「清除数据清不掉的东西」（B3-F2 的原始读数就是 20 张表只清 15 张）。
/// 这里从两处 `CREATE TABLE` 现解析全部表名（`db.rs` + `content/store.rs` —— 后者建在
/// `content_transfers` 上，只数 `db.rs` 会看不见它），再与清表清单双向对账：
///   ① 每张表必须在「整表清 / 局部清 / 显式豁免」三者之一里，豁免必须带理由；
///   ② 清单里点名的表必须真的存在（反向：改名/删表后清单不许留幽灵）。
fn create_table_names(src: &str) -> Vec<String> {
    let mut out = Vec::new();
    for marker in ["CREATE TABLE IF NOT EXISTS ", "CREATE TABLE "] {
        let mut rest = src;
        while let Some(i) = rest.find(marker) {
            let after = &rest[i + marker.len()..];
            let name: String = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() && name != "IF" {
                out.push(name);
            }
            rest = after;
        }
    }
    out.sort();
    out.dedup();
    out
}

#[test]
fn clear_chat_data_covers_every_table_or_says_why_not() {
    let mut tables = create_table_names(include_str!("db.rs"));
    tables.extend(create_table_names(include_str!("content/store.rs")));
    tables.sort();
    tables.dedup();

    let fav = include_str!("commands/favorites.rs");
    let block = fav
        .split("for table in [")
        .nth(1)
        .expect("清表循环不见了 ⇒ 判据锚点要跟着改")
        .split(']')
        .next()
        .unwrap_or("");
    let mut cleared: Vec<String> = block
        .split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_string)
        .filter(|s| s.chars().all(|c| c.is_ascii_lowercase() || c == '_'))
        .collect();
    cleared.sort();
    cleared.dedup();

    // 局部清（`LIKE` 删前缀）与显式豁免（带理由）。豁免是**产品口径**，不是"忘了"。
    let partial = ["settings", "conversation_clocks", "managed_copies"];
    let exempt = [
        ("friends", "通讯录不是聊天数据：清聊天记录不该把好友删掉"),
        (
            "favorites",
            "用户 2026-10-31 决策：普通清理保留收藏；要删必须走独立、明确、有告知的操作（A3/F-CLR-01）",
        ),
        (
            "custom_stickers",
            "用户 2026-11-28 决策：清除聊天数据保留本机表情库；删除表情走表情面板的显式操作",
        ),
        (
            "share_download_events",
            "永久下载记录不随旧版清除聊天数据命令删除；只能手动删除或随社交账号数据清理",
        ),
        (
            "share_archive_entries",
            "永久下载记录的归档条目依赖事件账本，旧版清除聊天数据不删除",
        ),
        (
            "share_receipt_outbox",
            "未确认完成回执必须保留到有效终态 Ack 或用户放弃，旧版清除聊天数据不删除",
        ),
        (
            "share_event_tombstones",
            "迟到回执需要最小删除墓碑，旧版清除聊天数据不删除",
        ),
        (
            "personal_records",
            "个人记录是用户主动保存的独立内容（标题/编辑稿/删除墓碑），普通清除聊天数据保留收藏时也必须保留它；显式删除走记录入口",
        ),
        (
            "favorite_content_refs",
            "收藏间接附件（合并转发/任务卡图片）的独立副本索引，与 favorites 同生命周期；普通清除聊天数据不得删",
        ),
        (
            "managed_reclaim",
            "受管文件身份账本：隔离回收前的身份复核需要它，不能被清除数据抹掉导致无法安全回收",
        ),
        (
            "reclaim_quarantine",
            "可恢复隔离日志：隔离中的字节与引用还原依赖它，普通清除数据必须保留待回收器处理",
        ),
    ];
    for (t, why) in exempt {
        assert!(!why.trim().is_empty(), "豁免表 {t} 没写理由");
        assert!(tables.iter().any(|x| x == t), "豁免表 {t} 在 schema 里不存在（清单漂了）");
    }

    let uncovered: Vec<&str> = tables
        .iter()
        .map(String::as_str)
        .filter(|t| !cleared.iter().any(|c| c == t))
        .filter(|t| !partial.contains(t))
        .filter(|t| !exempt.iter().any(|(e, _)| e == t))
        .collect();
    assert!(
        uncovered.is_empty(),
        "这些表既不在清表清单里、也没有显式豁免 ⇒ 清除数据之后会留下无主残留：{uncovered:?}\n\
         （要么加进 `for table in [...]`，要么在 exempt 里写一句为什么不删）"
    );

    let ghosts: Vec<&str> = cleared
        .iter()
        .map(String::as_str)
        .filter(|t| !tables.iter().any(|x| x == t))
        .collect();
    assert!(ghosts.is_empty(), "清表清单里有 schema 中不存在的表（改名/删表后没同步）：{ghosts:?}");

    // `managed_copies` 不是整表清：收藏副本必须留着。清库末尾只把「找不到收藏归属」的
    // 残留标记为 retired，再交给 collect_retired_files 按零引用回收。锚点必须真的在源码里，
    // 否则 partial 只是声明、这些副本就会永远不回收。
    for (table, sql) in [
        (
            "conversation_clocks",
            "DELETE FROM conversation_clocks WHERE conv_id LIKE 'group:%'",
        ),
        (
            "managed_copies",
            "UPDATE managed_copies SET retired=1",
        ),
    ] {
        assert!(
            fav.contains(sql),
            "`{table}` 登记成按行处理，但源码里找不到对应 SQL ⇒ 它会成为清不掉的残留"
        );
    }
    // 反例自证：把 managed_copies 从 partial 拿掉，覆盖检测必须报它未完成。
    let without_managed: Vec<&str> = partial
        .iter()
        .copied()
        .filter(|t| *t != "managed_copies")
        .collect();
    let uncovered_without: Vec<&str> = tables
        .iter()
        .map(String::as_str)
        .filter(|t| !cleared.iter().any(|c| c == t))
        .filter(|t| !without_managed.contains(t))
        .filter(|t| !exempt.iter().any(|(e, _)| e == t))
        .collect();
    assert!(
        uncovered_without.contains(&"managed_copies"),
        "反例自证失败：去掉 managed_copies 的局部处理声明后，门禁仍没发现缺口"
    );
}

/// F-GRP-001：群管理的三条授权闸必须在**写之前**，且三条越权话术都得在。
///
/// 存储层的半边已有行为测试（`group_name_only_updates_for_the_recorded_creator`、
/// `set_group_creator_updates_creator_only`）；这里守的是**命令层**：谁能发起、什么时候拒绝。
/// 顺序断言不是形式主义 —— 检查挪到写之后，非群主照样能改，而界面只会看到"成功"。
#[test]
fn group_management_authorization_is_checked_before_the_write() {
    fn body<'a>(src: &'a str, sig: &str) -> &'a str {
        let tail = src
            .split(sig)
            .nth(1)
            .unwrap_or_else(|| panic!("{sig} 不见了 ⇒ 判据锚点要跟着改"));
        let end = tail.find("\n}\n").unwrap_or(tail.len());
        &tail[..end]
    }
    let src = include_str!("commands/groups.rs");
    for (sig, denial, write) in [
        (
            "pub async fn rename_group(",
            "只有群主或管理员可以修改群名称",
            "db::rename_group(",
        ),
        (
            "pub async fn group_add_member(",
            "只有群主或管理员可以添加成员",
            "db::invite_group_member(",
        ),
        (
            "pub async fn group_remove_member(",
            "只有群主或管理员可以移除成员",
            "remove_member_and_mark_removal_pending_in_tx(",
        ),
        (
            "pub async fn group_appoint_admin(",
            "只有群主可以任命管理员",
            "db::add_group_admin(",
        ),
        (
            "pub async fn group_remove_admin(",
            "只有群主可以撤销管理员",
            "db::remove_group_admin(",
        ),
        (
            "pub async fn transfer_group_creator(",
            "只有群创建者可以转让群主",
            "db::set_group_creator(",
        ),
        (
            "pub async fn leave_group(",
            "群主退群前请先转让群主",
            "db::delete_group(",
        ),
    ] {
        let b = body(src, sig);
        let d = b
            .find(denial)
            .unwrap_or_else(|| panic!("{sig} 的越权拒绝「{denial}」不见了"));
        let w = b
            .find(write)
            .unwrap_or_else(|| panic!("{sig} 的写调用 {write} 不见了"));
        assert!(
            d < w,
            "{sig}: 越权检查在写之后（检查 {d} / 写 {w}）⇒ 非群主也能改，而界面只看到成功"
        );
    }
    // 转让群主另有两道闸：不许转给自己、目标必须是成员
    let b = body(src, "pub async fn transfer_group_creator(");
    let w = b.find("db::set_group_creator(").unwrap();
    for denial in ["不能把群主转让给自己", "只能转让给群成员"] {
        let d = b.find(denial).unwrap_or_else(|| panic!("转让群主少了「{denial}」这道闸"));
        assert!(d < w, "「{denial}」必须在写库之前");
    }
    // 转让群主：签名 v2 转让必须用 `?` 传播失败，且发生在改 creator / commit / 广播之前。
    // 否则缺成员证明时 sign 静默 Ok(()) 或调用方吞错，都会让 creator 已改而签名状态仍归旧主。
    let sign = b
        .find("db::sign_group_transfer_v2(")
        .expect("转让群主必须先签发 v2 转让（缺失会让有签名状态的群退回静默旧转让）");
    let set_creator = b.find("db::set_group_creator(").unwrap();
    let commit = b.find("tx.commit()").expect("转让群主缺少事务提交");
    let broadcast = b
        .find("Message::GroupCreatorChanged")
        .expect("转让群主缺少 GroupCreatorChanged 广播");
    assert!(
        sign < set_creator && set_creator < commit && commit < broadcast,
        "转让顺序必须是 sign_group_transfer_v2 → set_group_creator → commit → 广播"
    );
    let sign_line = b[sign..].lines().next().unwrap();
    assert!(
        sign_line.trim_end().ends_with("?;"),
        "sign_group_transfer_v2 的错误必须用 `?` 在 set_group_creator/commit/广播之前传播：{sign_line}"
    );
}

/// F-GRP-007：群列表读失败也必须是 `Err`，不许折叠成空列表（与 F-MSG-060 同一条 B1-F7 口径）。
///
/// 行为半：库坏了（表都不在）时 `db::list_groups` 必须报错 —— `Ok(vec![])` 会被画成
/// 「你的群都不见了」。接线半：`get_groups` 必须包成 `群列表读取失败: …` 且体内不得
/// 出现 `unwrap_or_default()`。
#[test]
fn broken_db_reading_groups_is_an_error_not_an_empty_list() {
    let conn = rusqlite::Connection::open_in_memory().expect("内存库");
    let got = crate::db::list_groups(&conn);
    assert!(got.is_err(), "表都不存在却返回 Ok ⇒ 界面会画成「群全没了」：{got:?}");
    let src = include_str!("commands/groups.rs");
    let body = src
        .split("pub async fn get_groups(")
        .nth(1)
        .expect("get_groups 不见了 ⇒ 判据锚点要跟着改");
    let head = body.split("\n}\n").next().unwrap_or(body);
    assert!(head.contains("群列表读取失败"), "命令层没有把读失败包成具名错误");
    assert!(
        !head.contains("unwrap_or_default()"),
        "命令层把读失败折成了空列表（B1-F7 的形状）"
    );
}

/// F-FRN-004：删好友的**级联范围与顺序**都有判据。
///
/// 只删 `friends` 那一行会留下四种"看得见的错"：在途发送把 transfer 写回 active、
/// 文件补发队列继续推、内存 `peers` 里的旧公钥让"重新加好友"被硬拒（必须重启）、
/// 待发消息永远停在「发送中」而日志里没有一行。
/// 存储层的样式缓存另有行为测试（`removing_a_friend_forgets_its_chat_style`）。
#[test]
fn removing_a_friend_cancels_before_deleting_and_forgets_identity() {
    let src = include_str!("commands/friends.rs");
    let tail = src
        .split("pub async fn remove_friend(")
        .nth(1)
        .expect("remove_friend 不见了 ⇒ 判据锚点要跟着改");
    let body = tail.split("\n}\n").next().unwrap_or(tail);
    let cancel = body
        .find("cancel_send_transfers_for_peer")
        .expect("删好友前不取消在途发送 ⇒ 发送任务会把 transfer 写回 active");
    let del = body
        .find("db::remove_friend(")
        .expect("删好友的写调用不见了");
    assert!(
        cancel < del,
        "顺序反了：必须先取消在途发送（{cancel}），再删好友行（{del}）"
    );
    for (needle, why) in [
        ("db::delete_file_outbox_for_peer", "文件补发队列要一起清（否则下次建链把文件推给已删好友）"),
        ("db::forget_chat_peer_style", "样式缓存要按 device_id 摘掉（不留幽灵）"),
        ("db::fail_pending_messages_for_peer", "待发消息要落 failed（否则永远停在「发送中」）"),
        ("code=REMOVE_FRIEND_OUTBOX_FAILED", "队列清理失败必须留痕"),
        ("forget_peer_identity", "内存身份不解除 ⇒ 对方换过公钥时要重启才能重新加"),
    ] {
        assert!(body.contains(needle), "删好友少了「{needle}」这一步：{why}");
    }
}

/// F-MSG-004：重发的三步顺序是**先密封 → 再入队并置 sending → 再投递**。
///
/// 旧形状反过来（先 `set_message_status("sending")`，再判群聊/取钥/加密）：任一步失败都不回滚
/// ⇒ 状态永久卡 `sending`，而重发入口的守卫又把它挡死 ⇒ 这条消息**永远发不出去**，
/// outbox 也从未写入。这条判据钉的就是那个顺序，以及"加密之前不许出现 sending 的写"。
#[test]
fn resend_seals_before_it_enqueues_and_marks_sending() {
    let src = include_str!("commands/chat.rs");
    let tail = src
        .split("pub async fn resend_message(")
        .nth(1)
        .expect("resend_message 不见了 ⇒ 判据锚点要跟着改");
    let body = tail.split("\n}\n").next().unwrap_or(tail);
    let seal = body
        .find("crypto::seal(")
        .expect("重发不再密封 ⇒ 线上会是明文（接收端 `open_direct_content` 直接拒收）");
    let enqueue = body
        .find("requeue_message_for_resend(")
        .expect("重发的入队+置 sending 不见了");
    assert!(
        seal < enqueue,
        "顺序反了：必须先密封（{seal}）再入队并置 sending（{enqueue}）—— 反过来任一步失败都会把状态永久卡在 sending"
    );
    // 加密之前不许出现任何把状态写成 sending 的调用（旧 bug 的形状）
    let head = &body[..seal];
    assert!(
        !head.contains("\"sending\""),
        "密封之前就写了 sending ⇒ 又回到「失败后永久卡住、outbox 从未写入」的旧形状"
    );
}

/// F-GRP-003：建群是**一笔事务**，而"分发密钥"是另一件事 —— 建群成功不依赖分发。
///
/// 这条守的是"部分成功"的形状：群行 / 成员行 / 群密钥 / 会话行必须同进同退（少一样就会
/// 出现"有群没成员"或"有会话没群"），而校验（成员必须是好友）必须在事务**之前**；
/// 分发（`try_send` / `distribute_group_key`）不许出现在事务里 —— 网络 I/O 持着 db 锁
/// 会把整台机器的读命令一起卡住。
#[test]
fn create_group_commits_its_rows_together_and_keeps_io_out_of_the_transaction() {
    let src = include_str!("commands/groups.rs");
    let tail = src
        .split("pub fn create_group(")
        .nth(1)
        .expect("create_group 不见了 ⇒ 判据锚点要跟着改");
    let body = tail.split("\n}\n").next().unwrap_or(tail);
    for needle in [
        "INSERT INTO groups(",
        "INSERT OR IGNORE INTO group_members(",
        "INSERT INTO settings(",
        "INSERT OR IGNORE INTO conversations(",
    ] {
        assert!(body.contains(needle), "建群少了「{needle}」这一步：少一样就会留下半建成的群");
    }
    assert_eq!(
        body.matches("unchecked_transaction").count(),
        1,
        "建群必须**恰好一笔**事务（多开一笔就会有半可见的中间态）"
    );
    let tx = body.find("unchecked_transaction").unwrap();
    let commit = body.find("tx.commit()").expect("建群没有 commit");
    let validate = body
        .find("db::get_friend(")
        .expect("成员必须是好友这条校验不见了");
    assert!(
        validate < tx,
        "校验必须在事务之前（{validate} / {tx}）—— 进事务再发现不是好友，已经写进去的行要回滚，白白持锁"
    );
    let window = &body[tx..commit];
    for net in ["try_send(", "distribute_group_key(", ".await"] {
        assert!(
            !window.contains(net),
            "事务里出现了「{net}」⇒ 持着 db 锁做网络 I/O，全机的读命令都会被它堵住"
        );
    }
}

/// F-PLF-021 的网络启停那半：**先起/停网络，再落开关；最后广播且不回发发起窗口**。
///
/// 三条顺序都是真事故换来的：
/// ① 先落开关再起网络 ⇒ 起失败时库里已经写着"开了"，重启后界面显示开着而实际没起；
/// ② 广播不带 `Some(window.label())` ⇒ 发起窗口收到自己发的事件（回声）；
/// ③ 快照必须在起/停**之后**构建 —— 否则回给界面的还是旧状态。
#[test]
fn network_start_and_stop_persist_after_the_action_and_do_not_echo() {
    let src = include_str!("commands/network.rs");
    for (sig, call, flag) in [
        ("pub async fn start_network(", "network::start(", "set_lan_enabled(&dbc, true)"),
        ("pub async fn stop_network(", "network::stop(", "set_lan_enabled(&dbc, false)"),
    ] {
        let tail = src
            .split(sig)
            .nth(1)
            .unwrap_or_else(|| panic!("{sig} 不见了 ⇒ 判据锚点要跟着改"));
        let body = tail.split("\n}\n").next().unwrap_or(tail);
        let act = body.find(call).unwrap_or_else(|| panic!("{sig} 里没调 {call}"));
        let persist = body
            .find(flag)
            .unwrap_or_else(|| panic!("{sig} 没有落开关（{flag}）"));
        assert!(
            act < persist,
            "{sig}: 先落开关再起/停网络（{persist} < {act}）⇒ 动作失败时库里已经写着新状态"
        );
        let snap = body
            .find("build_runtime_snapshot(")
            .unwrap_or_else(|| panic!("{sig} 没有重建快照"));
        assert!(
            persist < snap,
            "{sig}: 快照在建/停之前构建 ⇒ 回给界面的还是旧状态"
        );
        let echo = body
            .find("notify_runtime_changed(snap.clone(), Some(window.label()))")
            .unwrap_or_else(|| panic!("{sig} 的广播没有排除发起窗口（回声）"));
        assert!(snap < echo, "{sig}: 广播必须在快照之后");
    }
}

/// 共享目录两条命令的拒绝与失败必须留痕（此前 `share.rs` 是 **0 个 `code=`** 的整族）。
///
/// 用户点「共享目录」打不开、或下载不了时，界面只拿到一句中文；日志里按码筛不到任何东西。
/// 这四条各对应一种真实结局：不是好友（两种动作各一）/ 对端没回目录树（超时）/ 没有可达的中继邻居
/// （下载请求**从未离开本机** —— 那正是 2026-09-23 审计 A1 的旧形状）。
#[test]
fn share_command_failures_carry_named_codes() {
    let src = include_str!("commands/share.rs");
    assert_eq!(
        src.matches("reject_share(").count(),
        5,
        "共享目录留痕调用点数变了（含定义应为 5）⇒ 分母要跟着改"
    );
    for (action, reason) in [
        ("tree", "not_friend"),
        ("tree", "timeout"),
        ("download", "not_friend"),
        ("download", "no_route"),
    ] {
        let paired = src.split("reject_share(").skip(1).any(|tail| {
            let head = tail.split(';').next().unwrap_or("");
            head.contains(&format!("\"{action}\"")) && head.contains(&format!("\"{reason}\""))
        });
        assert!(
            paired,
            "{action}/{reason} 没有并排出现在同一个 reject_share( … ) 里 ⇒ 这一格又变回静默"
        );
    }
}

/// F-PRE-004：任务中心「消息还没送到对端」那一行的读取，**读失败必须是 Err**。
///
/// 与 F-MSG-060 同一族：这条读折叠成空时，任务中心会画成「没有等待投递的消息」——
/// 用户以为都送到了，而真相是一次 IO 失败。行为半钉 DB 层、接线半钉命令体。
#[test]
fn broken_db_reading_pending_message_ops_is_an_error() {
    let conn = rusqlite::Connection::open_in_memory().expect("内存库");
    let got = crate::db::list_pending_message_operations(&conn, crate::db::MESSAGE_OPS_LIMIT);
    assert!(got.is_err(), "表都不存在却返回 Ok ⇒ 任务中心会画成「没有等待投递的消息」：{got:?}");
    let src = include_str!("commands/chat.rs");
    let body = src
        .split("pub async fn get_pending_message_operations(")
        .nth(1)
        .expect("get_pending_message_operations 不见了 ⇒ 判据锚点要跟着改");
    let head = body.split("\n}\n").next().unwrap_or(body);
    assert!(
        head.contains("list_pending_message_operations(&dbc"),
        "命令层不再调那条读（改了取数方式？先确认再改判据）"
    );
    assert!(
        !head.contains("unwrap_or_default()"),
        "命令层把读失败折成了空列表（F-PRE-004 / B1-F7 的形状）"
    );
}

/// 按需探测必须真的打出去（2026-11-04 跨网段 A 项）。
///
/// 判的是**调用形状**而不是运行时：routed 单播与中继 Presence 都只能在真链路上
/// 验证效果，但“搜索时到底发没发”可以在源码层钉死，避免以后改 `broadcast_probe`
/// 时把这两步顺手删掉。反例锚：周期 `broadcast()` 里不许混进定向探测（那会变成
/// 每 5/10 秒一次的常态轮询）。
#[test]
fn discovery_probe_targets_routed_endpoints_and_relay_circuits() {
    let discovery = include_str!("network/discovery.rs");
    let probe = rust_fn_body(discovery, "async fn broadcast_probe(");
    assert!(
        probe.contains("probe_udp_targets"),
        "broadcast_probe 不再向 routed 端点单播 who_has ⇒ 跨网段按需探测被删了"
    );
    assert!(
        probe.contains("ROUTED_ENDPOINTS_KEY"),
        "探测没读用户配置的 routed 端点（只发了子网广播）"
    );
    assert!(
        probe.contains("send_presence_probe_to_relays"),
        "探测不再向已建立的中继电路对端发定向 Presence"
    );

    let periodic = rust_fn_body(discovery, "async fn broadcast(");
    assert!(
        !periodic.contains("probe_udp_targets"),
        "周期广播混进了定向探测 ⇒ 低频按需会退化成常态轮询"
    );
}

/// 保护级别展示的口径（三态）：只有已接受签名权威存在且 `group_v2_active` 确认为 true
/// 才报 `"v2"`；有签名权威但保护能力不完整（缺当前群钥/缺自证/名册漂移等）⇒ `"unknown"`；
/// 从未接受签名状态 ⇒ `"legacy"`。读取或校验错误不得被折成任何确定级别 —— 命令体的 `Err`
/// 必须向上传播（真实库三态见 `db::startup_safety_tests` 的
/// `group_protection_level_reports_legacy_unknown_v2_and_surfaces_read_errors`）。
#[test]
fn group_protection_level_label_reports_legacy_unknown_v2() {
    assert_eq!(crate::commands::group_protection_level_label(false, false), "legacy");
    assert_eq!(crate::commands::group_protection_level_label(true, false), "unknown");
    assert_eq!(crate::commands::group_protection_level_label(true, true), "v2");
    assert_eq!(
        crate::commands::group_protection_level_label(false, true),
        "legacy",
        "没有签名权威时（正常不可能 active）也不得报 v2"
    );

    let groups = include_str!("commands/groups.rs");
    let blocking = rust_fn_body(groups, "pub(crate) fn group_protection_level_blocking(");
    let flat = code_flat(&blocking);
    let authority_at = flat
        .find("db::group_v2_authority(conn,group_id,me,me_ed25519).map_err(")
        .expect("保护级别必须复用 db::group_v2_authority 的严格判定（不能自己读 gsv2，或把读错当成 legacy）");
    let active_at = flat
        .find("db::group_v2_active(conn,group_id,me,me_ed25519).map_err(")
        .expect("保护级别必须复用 db::group_v2_active 的严格实际保护能力判定（缺当前群钥不得报 v2）");
    assert!(
        authority_at < active_at,
        "先判治理权威（区分 legacy/unknown），再判实际保护能力（v2）：authority {authority_at} / active {active_at}"
    );
    assert!(
        flat.contains("Ok(group_protection_level_label(v2_authority,v2_active).to_string())"),
        "两个判定的 Err 必须 `?` 原样向上，只有 Ok 结果才经过纯三态映射"
    );
    assert!(
        flat.contains("GROUP_PROTECTION_LEVEL_READ_FAILED"),
        "读取失败必须带错误码返回（前端才能识别为「未知」而不是某个级别）"
    );
    let cmd = rust_fn_body(groups, "pub async fn get_group_protection_level(");
    assert!(
        cmd.contains("db.lock()") && cmd.contains("group_protection_level_blocking("),
        "命令体必须持锁走同一个阻塞体（判定逻辑只有一份，测试与命令同源）"
    );
    assert!(
        cmd.contains("s.identity.ed25519_public_b64()")
            && blocking.contains("me_ed25519"),
        "命令体必须把当前本地身份公钥传给保护级别判定（身份不符 fail closed，不得假报 v2/legacy）"
    );
    let lib = include_str!("lib.rs");
    assert!(
        lib.contains("commands::get_group_protection_level,"),
        "命令没注册进 invoke_handler ⇒ 前端调用必然被拒"
    );
}

/// 审计 Critical #1（旧群主离线归来按陈旧名册重发 legacy GroupKeyGrant，把已主动退群
/// 成员重新写回剩余成员名册，群钥不轮换 ⇒ 退群者仍能解密）的源码接线守卫。
///
/// 行为半边：`db::group_state_v2_tests::stale_owner_grant_cannot_readd_departed_member_until_signed_state_and_reinvite`
/// 用真实 SQLite/签名状态/`apply_group_key_snapshot` 验证拒绝与合法重邀；e2e 场景 26 用
/// 真实四进程验证"退群者停机 + 旧群主回来 → 拒绝陈旧 grant、回告群主、轮换并收敛"。
/// 这里钉住每段接线不静默消失：
/// - 非群主收到真实 `GroupMemberLeft` 时，在同一事务内写 `gsv2-departed:{group}`（仅 v2 群，
///   在移除成员之后、轮换之前；群主路径不写）；
/// - `apply_group_key_snapshot` 在任何名册/settings 写入之前按 departed 记录整笔拒绝；
/// - `handle_group_key` 的未应用分支（先于 still_left/旧邀请逻辑）把持久化的退群者用既有
///   `GroupMemberLeft` 回告群主（限 sender 是群主）；
/// - 接收端 `handle_group_messages` 只允许「有签名 v2 治理权威 + 转告者是当前成员 +
///   被转告者是当前非群主成员」的转告，旧 legacy 群不开放；
/// - 群主签名状态接受成功时清除 departed 记录（合法重邀不被永久挡死），群删除时清残留。
#[test]
fn stale_owner_legacy_grant_rejects_departed_member_and_relays_leave_to_owner() {
    let state_src = include_str!("db/group_state_v2.rs");
    assert!(
        state_src.contains("gsv2-departed:{group_id}"),
        "主动退群记录必须落在既有 settings 键 gsv2-departed:{{group_id}}（不新增表/队列/协议）"
    );
    let record = rust_fn_body(state_src, "pub(crate) fn record_voluntary_departure(");
    assert!(
        record.contains("get_group_state_v2(conn, group_id)?.is_none()")
            && record.contains("mark_departed_member(conn, group_id, member)"),
        "只有已接受签名 v2 状态的群才记录主动退群；真 legacy 群必须 no-op"
    );
    let in_roster = rust_fn_body(state_src, "pub(crate) fn departed_members_in_roster(");
    assert!(
        in_roster.contains("roster.iter().any(|member| member == departed)"),
        "拒绝判据必须比对快照名册是否包含已登记退群者"
    );
    let reintroduced = rust_fn_body(state_src, "pub(crate) fn departed_members_reintroduced(");
    assert!(
        reintroduced.contains("!current")
            && reintroduced.contains("group.members.iter().any(|member| member == departed)"),
        "回告名单只取「名册里又将出现、但本机当前名册已无」的退群者"
    );

    let groups_src = include_str!("db/groups.rs");
    let snapshot = rust_fn_body(groups_src, "pub fn apply_group_key_snapshot(");
    let departed_gate = snapshot
        .find("departed_members_in_roster(&tx, group_id, members)")
        .expect("apply_group_key_snapshot 缺 departed 拒绝门 ⇒ 陈旧 owner grant 会把退群者写回名册");
    let first_member_write = snapshot
        .find("upsert_group_in_tx(&tx, group_id")
        .expect("apply_group_key_snapshot 的成员名册写锚点不见了");
    let first_setting_write = snapshot
        .find("set_setting(&tx,")
        .expect("apply_group_key_snapshot 的 settings 写锚点不见了");
    assert!(
        departed_gate < first_member_write && departed_gate < first_setting_write,
        "departed 拒绝必须早于任何名册/settings 写入（gate {departed_gate} / member {first_member_write} / setting {first_setting_write}）⇒ 否则被拒快照已先改 gk-seen 或名册"
    );
    assert!(
        snapshot.contains("departed_members_in_roster") && snapshot.contains(".map_err(|_| rusqlite::Error::InvalidQuery)?"),
        "departed 读取失败必须让事务 fail closed（不得折成空列表放行）"
    );
    let delete = rust_fn_body(groups_src, "fn delete_group_with_floor(");
    assert!(
        delete.contains("departed_members_key(group_id)"),
        "群删除（退群/被移除）必须清掉 departed 残留，避免同名重建后误拒正常快照"
    );

    let accept_v2 = rust_fn_body(
        state_src,
        "fn accept_group_state_v2(\n    conn: &Connection,\n    candidate: &GroupStateEnvelopeV2,\n    transfers: &[GroupStateEnvelopeV2],",
    );
    let set_state_at = accept_v2
        .find("set_group_state_v2(&tx, candidate)")
        .expect("accept_group_state_v2 的落库锚点不见了");
    let clear_at = accept_v2
        .find("clear_departed_members(&tx, group_id)")
        .expect("群主签名状态接受后必须清 departed 记录 ⇒ 否则合法重邀被永久挡死");
    let commit_at = accept_v2
        .rfind("tx.commit()")
        .expect("accept_group_state_v2 缺事务提交");
    assert!(
        set_state_at < clear_at && clear_at < commit_at,
        "清 departed 必须与签名状态同一事务、在 set 之后、commit 之前（set {set_state_at} / clear {clear_at} / commit {commit_at}）"
    );
    let signed_departed_gate = accept_v2
        .find("departed_members_in_roster(&tx, group_id, &candidate.state.members)")
        .expect("accept_group_state_v2 缺 departed 拒绝门 ⇒ 陈旧更高签名状态会重新引入退群者");
    let first_key_write = accept_v2
        .find("install_group_key_in_tx(&tx, group_id, &encoded)")
        .expect("accept_group_state_v2 的群钥写锚点不见了");
    let first_state_write = accept_v2
        .find("set_group_state_v2(&tx, candidate)")
        .expect("accept_group_state_v2 的签名状态写锚点不见了");
    assert!(
        signed_departed_gate < first_key_write
            && signed_departed_gate < first_state_write
            && signed_departed_gate < clear_at,
        "候选含已登记退群者必须在任何群钥/签名状态写入与清记录之前被拒（gate {signed_departed_gate} / key {first_key_write} / state {first_state_write} / clear {clear_at}）"
    );
    assert!(
        accept_v2.contains("failed to read departed members")
            && accept_v2.contains("rejected_reintroductions.is_empty()")
            && accept_v2.contains("candidate")
            && accept_v2.contains(".invite_batches")
            && accept_v2.contains("if signed_batch <= local_batch")
            && accept_v2.contains("state reintroduces departed member(s)"),
        "departed 读取失败必须 fail closed；候选重新引入退群者必须由签名 invite_batches 严格大于本机旧批次证明是退群后的合法重邀，否则返回明确原因且不继续写入"
    );

    let membership = include_str!("network/transport/group_membership.rs");
    let left = rust_fn_body(membership, "async fn handle_group_member_left(");
    let remove_at = left
        .find("db::remove_group_member(&tx, &group_id, &from)")
        .expect("handle_group_member_left 的成员移除锚点不见了");
    let record_at = left
        .find("db::record_voluntary_departure(&tx, &group_id, &from)")
        .expect("非群主收到真实 GroupMemberLeft 时必须持久化主动退群事实");
    let rotate_at = left
        .find("rotate_group_key_for_remaining(")
        .expect("handle_group_member_left 的换钥锚点不见了");
    assert!(
        remove_at < record_at && record_at < rotate_at,
        "departed 记录必须与成员移除同事务、且先于换钥判定（remove {remove_at} / record {record_at} / rotate {rotate_at}）"
    );
    assert!(
        code_flat(&left).contains("iflocal_is_creator{false}else{db::record_voluntary_departure(&tx,&group_id,&from)"),
        "只有非群主（管理员/普通成员）记录主动退群；群主自己移除成员/换钥路径不写"
    );
    assert!(
        left.contains("GROUP_DEPARTED_RECORDED"),
        "退群记录落盘后要留具名日志，e2e 才能证明是真实 handler 写的"
    );

    let view = crate::network::transport_src_for_guards();
    let key = rust_fn_body(&view, "async fn handle_group_key(");
    let report_at = key
        .find("db::departed_members_reintroduced(&dbc, &group_id, &all)")
        .expect("handle_group_key 必须读回持久化退群者并回告群主");
    let still_left_at = key
        .find("let still_left =")
        .expect("handle_group_key 的 still_left 锚点不见了");
    let snapshot_match_at = key
        .find("match snapshot")
        .expect("handle_group_key 的 match snapshot 锚点不见了");
    assert!(
        snapshot_match_at < report_at && report_at < still_left_at,
        "回告群主必须发生在快照拒绝之后、原有 still_left/旧邀请分支之前（match {snapshot_match_at} / report {report_at} / still_left {still_left_at}）"
    );
    let report_region = &key[report_at..still_left_at];
    assert!(
        report_region.contains("Message::GroupMemberLeft")
            && report_region.contains("from: departed.clone()")
            && report_region.contains("try_send(")
            && report_region.contains("GROUP_STALE_GRANT_REJECTED"),
        "拒绝陈旧 grant 后必须通过既有 GroupMemberLeft 帧把退群者回告群主并留具名日志"
    );
    assert!(
        key[..report_at].contains("sender_is_owner")
            && key[..report_at].contains("proof.creator == from")
            && key[..report_at].contains("group.creator == from"),
        "回告对象必须是该群的群主（sender 是已接受状态 creator），不得向管理员/普通成员回告"
    );

    let arms = include_str!("network/transport/handle_group.rs");
    let group_arms = rust_fn_body(arms, "async fn handle_group_messages(");
    let left_arm_at = group_arms
        .find("Message::GroupMemberLeft { group_id, from, proof } => {")
        .expect("handle_group_messages 的 GroupMemberLeft 分支必须解构 proof");
    let handler_call = "handle_group_member_left(state, group_id, from, peer_id, proof.as_ref()).await";
    let handler_call_at = group_arms[left_arm_at..]
        .find(handler_call)
        .expect("GroupMemberLeft 分支必须把 proof 与 TCP 对端 reporter 一起交给 handle_group_member_left");
    let arm_body = &group_arms[left_arm_at..left_arm_at + handler_call_at];
    assert!(
        !arm_body.contains("from != peer_id") && !arm_body.contains("relay_allowed"),
        "退群证明/转告授权不得只留在臂体里（必须与成员表/轮换写入在同一事务内校验）"
    );

    // 2026-12-25 发布阻塞项：v2 治理权威下每条退群（含转告）都必须带退群者本人签名的
    // 原始证明，由 DB 校验函数按已接受状态自证公钥/邀请批次/状态版本/幂等 event 校验；
    // 无证明/伪造证明/旧批次只留具名拒绝日志，绝不能改成员表或轮换群钥。
    let handler = rust_fn_body(membership, "async fn handle_group_member_left(");
    for required in [
        "db::group_v2_authority_state(&tx, &group_id, &state.device_id, &me_ed)",
        "db::verify_group_member_leave_proof(",
        "db::remove_group_member(&tx, &group_id, &from)",
        "db::remember_group_leave_proof(&tx, &group_id, proof)",
        "db::remember_group_leave_event(&tx, &group_id, &proof.event_id)",
        "GROUP_MEMBER_LEFT_PROOF_REJECTED",
        "GROUP_MEMBER_LEFT_PROOF_ACCEPTED",
        "GROUP_MEMBER_LEFT_DUPLICATE",
        "GROUP_MEMBER_LEFT_RELAY_ACCEPTED",
        "GROUP_MEMBER_LEFT_RELAY_REJECTED",
        "reason=missing_proof",
        "reason=legacy_group",
    ] {
        assert!(
            handler.contains(required),
            "handle_group_member_left 缺 `{required}` ⇒ 无证明/伪造证明/旧证明可能移除成员或转告绕过校验"
        );
    }
    let verify_at = handler
        .find("db::verify_group_member_leave_proof(")
        .expect("handle_group_member_left 缺退群证明校验调用");
    let remove_at = handler
        .find("db::remove_group_member(&tx, &group_id, &from)")
        .expect("handle_group_member_left 缺成员移除锚点");
    let rotate_at = handler
        .find("rotate_group_key_for_remaining(")
        .expect("handle_group_member_left 缺换钥锚点");
    let missing_proof_at = handler
        .find("reason=missing_proof")
        .expect("handle_group_member_left 缺无证明拒绝分支");
    assert!(
        missing_proof_at < remove_at && verify_at < remove_at && verify_at < rotate_at,
        "无证明/无效证明必须在成员移除与换钥之前被拒（missing {missing_proof_at} / verify {verify_at} / remove {remove_at} / rotate {rotate_at}）"
    );
}
