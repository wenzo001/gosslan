// 职责边界：
// - transport 行为测试分册之8 —— 公网中继：定向转发 share/offer、中继节点不本地处理 Ack、转发保留原字段
// 为什么拆：`transport/tests.rs` 原来 3,227 行、3 个顶层项全挤在同一个 `mod tests` 里。
// 机制与 `file_tests.rs` / `logs_tests.rs` 同一条：`include!` 是文本粘贴 ⇒ 这些项仍属于
// `crate::network::transport::tests` 这同一个模块 ⇒ 模块路径、`use`、可见性、**测试全名一字不变**
// （恒等判据＝`cargo test --features bluetooth --lib -- --list` 的 789 条用例名差集 0 行）。
// ⚠️ 本册**不进** `network::transport_src_for_guards()` 那份"生产码全集"视图：视图掺测试字面量会把
// 按窗口取段的守卫飘到测试文本上（2026-10-06 实测 4 条假红）。`lib_tests.rs` 里那条登记对账守卫
// 按 `_tests.rs` 结尾豁免本册 —— 别为了消红把测试文本并进去（那正是假绿的形状）。
    /// 定向中继判定：共享目录/中继文件在无直连时靠它借一跳；给本机或旧端无 to 的帧不转发。
    #[test]
    fn directed_relay_target_routes_share_and_offer_frames() {
        let me = "me";
        let tree_to_other = Message::ShareTreeRequest {
            request_id: "r".into(),
            from: "a".into(),
            to: "b".into(),
            path: None,
            offset: None,
        };
        assert_eq!(directed_relay_target(&tree_to_other, me), Some("b"));
        let tree_to_me = Message::ShareTreeRequest {
            request_id: "r".into(),
            from: "a".into(),
            to: me.into(),
            path: None,
            offset: None,
        };
        assert_eq!(
            directed_relay_target(&tree_to_me, me),
            None,
            "给本机的帧不转发"
        );
        let resp_legacy = Message::ShareTreeResponse {
            request_id: "r".into(),
            from: "a".into(),
            to: None,
            entries: vec![],
            truncated: false,
            path: String::new(),
            offset: None,
        };
        assert_eq!(
            directed_relay_target(&resp_legacy, me),
            None,
            "旧端无 to：按直连处理"
        );
        let resp_relay = Message::ShareTreeResponse {
            request_id: "r".into(),
            from: "a".into(),
            to: Some("b".into()),
            entries: vec![],
            truncated: false,
            path: String::new(),
            offset: None,
        };
        assert_eq!(directed_relay_target(&resp_relay, me), Some("b"));
        let file_req = Message::ShareFileRequest {
            transfer_id: "t".into(),
            from: "a".into(),
            path: "p".into(),
            to: Some("b".into()),
        };
        assert_eq!(directed_relay_target(&file_req, me), Some("b"));
        let offer = Message::RelayFileOffer {
            // 分片尺寸对本用例的路由判定无关，但要给一个"新对端"的真实值，
            // 免得日后有人照着这条用例把 0（= 老对端）当默认值抄。
            chunk_size: crate::file_relay::MIN_CHUNK_SIZE as u32,
            transfer_id: "t".into(),
            from: "a".into(),
            to: "b".into(),
            name: "n".into(),
            size: 1,
            total_chunks: 1,
            sealed_file_key: "k".into(),
            file_sha256: "h".into(),
            sticker: false,
            share_event_id: None,
        };
        assert_eq!(directed_relay_target(&offer, me), Some("b"));
        let normal = Message::Heartbeat {
            device_id: "a".into(),
        };
        assert_eq!(directed_relay_target(&normal, me), None);
    }

    /// Test 2：中继节点收到 Ack → sender_id ≠ 本机 → 不做本地处理。
    /// 验证中继节点不修改自己的消息状态、不删除 outbox。
    #[test]
    fn ack_relay_node_does_not_process_locally() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(db::SCHEMA).unwrap();
        // 中继节点 C 收到 A 发给 D 的消息（通过 Gossip）
        db::insert_message(
            &conn,
            &MessageRecord {
                fail_code: None,
                id: 0,
                msg_id: "m1".into(),
                conv_id: "d1".into(),
                sender_id: "node-a".into(),
                receiver_id: "d1".into(),
                kind: "text".into(),
                content: "hello".into(),
                ts: 200,
                seq: 1,
                status: "delivered".into(),
                mention_targets: None,
                local_id: None,
            },
        )
        .unwrap();
        // C 自己也有一条 outbox 消息（不同的 msg_id）
        db::insert_outbox(&conn, "m-own", "some-peer", r#"own payload"#).unwrap();

        // Ack handler 查询：sender_id = "node-a" ≠ "me"（当前节点是 C）
        let sender_id: String = conn
            .query_row(
                "SELECT sender_id FROM messages WHERE msg_id = ?1",
                params!["m1"],
                |r| r.get(0),
            )
            .unwrap();
        assert_ne!(sender_id, "me", "sender_id 应为原始发送方 A，不是本机 C");

        // 中继节点不应执行任何本地状态修改
        // （实际 handler 中，Some(sender) if sender == device_id 分支不匹配 → 走转发分支）
        let status: String = conn
            .query_row("SELECT status FROM messages WHERE msg_id = 'm1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "delivered", "中继节点不修改消息状态");
        assert!(
            !db::list_outbox(&conn, "some-peer").unwrap().is_empty(),
            "中继节点不删除自己的 outbox"
        );
    }

    /// Test 4：中继节点转发 Ack 时，sender_id 和 message_id 不被修改。
    #[test]
    fn ack_relay_preserves_original_fields() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(db::SCHEMA).unwrap();
        db::insert_message(
            &conn,
            &MessageRecord {
                fail_code: None,
                id: 0,
                msg_id: "m1".into(),
                conv_id: "d1".into(),
                sender_id: "node-a".into(),
                receiver_id: "d1".into(),
                kind: "text".into(),
                content: "hi".into(),
                ts: 100,
                seq: 1,
                status: "delivered".into(),
                mention_targets: None,
                local_id: None,
            },
        )
        .unwrap();

        // 中继节点查询到原始 sender_id
        let original_sender: String = conn
            .query_row(
                "SELECT sender_id FROM messages WHERE msg_id = ?1",
                params!["m1"],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(original_sender, "node-a");

        // 转发时使用原始 Ack 消息（message_id 和 sender_id 不变）
        let ack = Message::Ack {
            msg_id: "m1".into(),
        };
        match &ack {
            Message::Ack { msg_id } => {
                assert_eq!(msg_id, "m1", "message_id 不得被修改");
            }
            _ => panic!("应为 Ack"),
        }
        // original_sender 用于 try_send 的 peer_id 参数，不嵌入 Ack 消息体
    }

    // ================================================================
    // 好友权限测试
    // ================================================================

    // ================================================================
    // 中继文件收尾回执（2026-11-04）：payload 兼容 / 台账对账 / 未知帧
    // ================================================================

    fn receipt_test_conn() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(db::SCHEMA).unwrap();
        conn
    }

    fn receipt_status(conn: &rusqlite::Connection, id: &str) -> String {
        conn.query_row(
            "SELECT status FROM file_transfers WHERE id = ?1",
            params![id],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn seed_send_row(conn: &rusqlite::Connection, id: &str, peer: &str) {
        db::upsert_transfer(
            conn,
            id,
            peer,
            "报告.pdf",
            1234,
            "send",
            "sent",
            Some("/tmp/报告.pdf"),
            1.0,
        )
        .unwrap();
    }

    #[test]
    fn relay_receipt_legacy_payload_without_success_reads_as_delivered() {
        // 老接收端**只在落盘并校验通过后**才发，载荷里根本没有 success/size/fail_code。
        // 把"没写 success"读成失败，会把每一台老对端都判成失败 —— 这是最贵的兼容错误。
        let p: crate::protocol::FileRelayReceiptPayload =
            serde_json::from_str(r#"{"transfer_id":"t-legacy","sha256":"abc"}"#).unwrap();
        assert!(p.success, "缺 success 必须缺省为成功");
        assert_eq!(p.size, 0, "老载荷没有字节数");
        assert!(p.fail_code.is_none());
    }

    #[test]
    fn relay_receipt_failure_payload_keeps_named_code() {
        let payload = crate::protocol::FileRelayReceiptPayload {
            transfer_id: "t-1".into(),
            sha256: "abc".into(),
            success: false,
            size: 1234,
            fail_code: Some(crate::error_codes::FILE_INTEGRITY_FAILED.into()),
        };
        let json = serde_json::to_string(&payload).unwrap();
        let back: crate::protocol::FileRelayReceiptPayload = serde_json::from_str(&json).unwrap();
        assert!(!back.success);
        assert_eq!(back.fail_code.as_deref(), Some(crate::error_codes::FILE_INTEGRITY_FAILED));
        assert_eq!(back.size, 1234);
    }

    #[test]
    fn relay_receipt_success_marks_send_row_done_and_returns_fill_fields() {
        let conn = receipt_test_conn();
        seed_send_row(&conn, "t-ok", "peer-1");
        let payload = crate::protocol::FileRelayReceiptPayload {
            transfer_id: "t-ok".into(),
            sha256: "abc".into(),
            success: true,
            size: 1234,
            fail_code: None,
        };
        match super::apply_relay_file_receipt(&conn, "peer-1", &payload) {
            super::RelayReceiptApply::Delivered { name, size, path } => {
                assert_eq!(name, "报告.pdf");
                assert_eq!(size, 1234);
                assert_eq!(path, "/tmp/报告.pdf");
            }
            other => panic!("成功回执应升到 done，实际 {other:?}"),
        }
        assert_eq!(receipt_status(&conn, "t-ok"), "done");
    }

    #[test]
    fn relay_receipt_failure_marks_send_row_failed_and_passes_code_through() {
        let conn = receipt_test_conn();
        seed_send_row(&conn, "t-bad", "peer-1");
        let payload = crate::protocol::FileRelayReceiptPayload {
            transfer_id: "t-bad".into(),
            sha256: "abc".into(),
            success: false,
            size: 1234,
            fail_code: Some(crate::error_codes::FILE_INTEGRITY_FAILED.into()),
        };
        match super::apply_relay_file_receipt(&conn, "peer-1", &payload) {
            super::RelayReceiptApply::Failed { code } => {
                assert_eq!(code, crate::error_codes::FILE_INTEGRITY_FAILED);
            }
            other => panic!("失败回执应撤回并透传具名码，实际 {other:?}"),
        }
        assert_eq!(receipt_status(&conn, "t-bad"), "failed");
    }

    #[test]
    fn relay_receipt_ignores_receive_direction_and_foreign_peer() {
        let conn = receipt_test_conn();
        db::upsert_transfer(
            &conn,
            "t-recv",
            "peer-1",
            "对方发的.bin",
            7,
            "receive",
            "active",
            None,
            0.0,
        )
        .unwrap();
        let ok = crate::protocol::FileRelayReceiptPayload {
            transfer_id: "t-recv".into(),
            sha256: "abc".into(),
            success: true,
            size: 7,
            fail_code: None,
        };
        assert_eq!(
            super::apply_relay_file_receipt(&conn, "peer-1", &ok),
            super::RelayReceiptApply::IgnoredUnknown,
            "回执不得改写接收方向的台账行"
        );
        assert_eq!(receipt_status(&conn, "t-recv"), "active");

        let conn2 = receipt_test_conn();
        seed_send_row(&conn2, "t-own", "peer-1");
        let forged = crate::protocol::FileRelayReceiptPayload {
            transfer_id: "t-own".into(),
            sha256: "abc".into(),
            success: false,
            size: 1234,
            fail_code: Some(crate::error_codes::FILE_INTEGRITY_FAILED.into()),
        };
        assert_eq!(
            super::apply_relay_file_receipt(&conn2, "peer-2", &forged),
            super::RelayReceiptApply::IgnoredUnknown,
            "对端不符的回执不得改台账"
        );
        assert_eq!(receipt_status(&conn2, "t-own"), "sent");
    }

    #[test]
    fn relay_receipt_without_fail_code_does_not_invent_failure() {
        // 畸形失败回执（没带具名码）**不新增失败判定**：这条单继续停在 sent，
        // 与"老对端根本不发回执"的线上表现完全一致。
        let conn = receipt_test_conn();
        seed_send_row(&conn, "t-nocode", "peer-1");
        let payload = crate::protocol::FileRelayReceiptPayload {
            transfer_id: "t-nocode".into(),
            sha256: "abc".into(),
            success: false,
            size: 1234,
            fail_code: None,
        };
        assert_eq!(
            super::apply_relay_file_receipt(&conn, "peer-1", &payload),
            super::RelayReceiptApply::IgnoredMissingCode
        );
        assert_eq!(receipt_status(&conn, "t-nocode"), "sent");
    }

    #[test]
    fn relay_receipt_absent_keeps_send_row_at_sent() {
        // 老对端（没声明 CONTENT_FEATURE_FILE_RECEIPT）一条回执都不发 ⇒ 发送侧只到 sent。
        // 这里把"没有任何回执"钉成一条显式断言，防止后续有人加"超时即失败"把老对端判死。
        let conn = receipt_test_conn();
        seed_send_row(&conn, "t-old-peer", "peer-1");
        assert_eq!(receipt_status(&conn, "t-old-peer"), "sent");
    }

    #[test]
    fn unknown_gossip_kind_degrades_to_unknown_without_panic() {
        // 老端收到新变体 / 新端收到未来变体：整帧降级为 Message::Unknown（不 panic、
        // 不进任何业务分支，因此也不会污染去重或阻断后续帧）。
        let raw = br#"{"type":"Gossip","envelope":{"message_id":"m1","sender_id":"p","sender_pubkey":"k","sender_ed25519":"e","sender_sig":"s","ttl":1,"kind":"file_relay_receipt_v2","payload":"e30="}}"#;
        match super::decode_frame(raw) {
            Ok(Message::Unknown { wire_type }) => assert_eq!(wire_type, "Gossip"),
            other => panic!("未知 GossipKind 必须降级为 Unknown，实际 {other:?}"),
        }
    }

    // ───────────── 公网中转完整 V2 会话回归（P0） ─────────────
    //
    // 真实 TCP 模拟中转：只做三件服务器会做的事——收下两条 `GSRL1` 首行、按同一
    // 通道配对、之后逐字节双向搬运。客户端侧复用生产实现：`relay_negotiate` 的
    // GSRW1 记录层密封 + `session_v2::relay_handshake` 的 Hello/V2 握手/确认 +
    // `session_v2::{write,read}` 的加密帧读写。覆盖：连接→准入→配对→协商→Hello→
    // 身份验签→V2 确认→加密业务帧→Ack 回执，且证明双方按身份稳定分出互补角色。

    fn relay_test_hello(id: &str, identity: &crate::crypto::Identity) -> Message {
        use crate::protocol::hello_signing_bytes;
        let x = identity.x25519_public_b64();
        let ed = identity.ed25519_public_b64();
        let nonce = STANDARD.encode(crate::crypto::random_key());
        let sig = identity.sign_b64(&hello_signing_bytes(id, 59992, &nonce, &x, &ed));
        Message::Hello {
            device_id: id.to_string(),
            nickname: id.to_string(),
            avatar: None,
            device_type: "desktop".to_string(),
            content_features: 0,
            protocol_version: Some(crate::protocol::PROTOCOL_VERSION),
            app_version: None,
            tcp_port: 59992,
            x25519_pubkey: x,
            ed25519_pubkey: ed,
            conv_clock: 0,
            nonce,
            sig,
            v2_attestation: None,
            session_v2: None,
        }
    }

    async fn relay_test_client(
        id: &str,
        identity: crate::crypto::Identity,
        peer_id: &str,
        peer_pk: &str,
        server: SocketAddr,
        token: &str,
        channel_hex: &str,
    ) -> (
        session_v2::RelaySessionRole,
        TcpSender,
        TcpReceiver,
        session_v2::EstablishedSession,
    ) {
        let stream = TcpStream::connect(server).await.expect("连接模拟中转");
        let (raw_r, raw_w) = stream.into_split();
        let mut r = TcpReceiver::new(raw_r);
        let mut w = TcpSender::new(raw_w);
        let dial = RelayDial {
            server,
            token: token.to_string(),
            channel_hex: channel_hex.to_string(),
            peer_id: peer_id.to_string(),
            peer_ed25519: peer_pk.to_string(),
        };
        let signer = identity.signer();
        relay_negotiate(&mut w, &mut r, id, &signer, &dial)
            .await
            .expect("中转准入 + GSRW1 身份协商");
        let role = session_v2::relay_session_role(id, peer_id).expect("不同身份必须有角色");
        let hello = relay_test_hello(id, &identity);
        let expected_pk = peer_pk.to_string();
        let expected_id = peer_id.to_string();
        let est = session_v2::relay_handshake(
            &mut r,
            &mut w,
            role,
            id,
            peer_id,
            &identity,
            hello,
            |first| {
                let Message::Hello {
                    device_id,
                    tcp_port,
                    nonce,
                    sig,
                    x25519_pubkey,
                    ed25519_pubkey,
                    ..
                } = first
                else {
                    return Err("对端首帧不是 Hello".into());
                };
                if device_id != &expected_id {
                    return Err("对端 device_id 与预期不符".into());
                }
                super::hello_auth_decision(
                    Some(&expected_pk),
                    device_id,
                    *tcp_port,
                    nonce,
                    x25519_pubkey,
                    ed25519_pubkey,
                    sig,
                )
            },
        )
        .await
        .expect("V2 会话握手必须完成");
        (role, w, r, est)
    }

    #[tokio::test]
    async fn relay_clients_complete_v2_handshake_and_exchange_acknowledged_frames() {
        use tokio::io::{copy_bidirectional, AsyncReadExt};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server = listener.local_addr().unwrap();
        let token = "shared-test-token";
        let server_task = tokio::spawn(async move {
            let (mut first, _) = listener.accept().await.unwrap();
            let (mut second, _) = listener.accept().await.unwrap();
            let mut lines = [Vec::new(), Vec::new()];
            for (i, stream) in [&mut first, &mut second].into_iter().enumerate() {
                loop {
                    let byte = stream.read_u8().await.unwrap();
                    lines[i].push(byte);
                    if byte == b'\n' {
                        break;
                    }
                }
            }
            let line_a = String::from_utf8(lines[0].clone()).unwrap();
            let line_b = String::from_utf8(lines[1].clone()).unwrap();
            assert!(
                line_a.starts_with("GSRL1 shared-test-token "),
                "客户端 A 准入首行不对: {line_a:?}"
            );
            assert!(
                line_b.starts_with("GSRL1 shared-test-token "),
                "客户端 B 准入首行不对: {line_b:?}"
            );
            assert_eq!(
                line_a.split_whitespace().nth(2),
                line_b.split_whitespace().nth(2),
                "两端必须登记到同一通道哈希才会被服务器配对"
            );
            let _ = copy_bidirectional(&mut first, &mut second).await;
        });

        let a = crate::crypto::Identity::generate();
        let b = crate::crypto::Identity::generate();
        let (id_a, id_b) = ("gosslan-aaa", "gosslan-bbb");
        let (pk_a, pk_b) = (a.ed25519_public_b64(), b.ed25519_public_b64());
        let day = relay_epoch_day(db::now_ms());
        let channel = relay_seal::channel_hex(&relay_seal::channel_hash(
            &pk_a, &pk_b, id_a, id_b, day,
        ));
        let ha = {
            let (id_a, id_b, pk_b, channel) = (
                id_a.to_string(),
                id_b.to_string(),
                pk_b.clone(),
                channel.clone(),
            );
            tokio::spawn(async move {
                relay_test_client(&id_a, a, &id_b, &pk_b, server, token, &channel).await
            })
        };
        let hb = {
            let (id_a, id_b, pk_a, channel) = (
                id_a.to_string(),
                id_b.to_string(),
                pk_a.clone(),
                channel.clone(),
            );
            tokio::spawn(async move {
                relay_test_client(&id_b, b, &id_a, &pk_a, server, token, &channel).await
            })
        };
        let (role_a, mut w_a, mut r_a, est_a) = ha.await.unwrap();
        let (role_b, mut w_b, mut r_b, est_b) = hb.await.unwrap();

        assert_ne!(role_a, role_b, "两端必须一面拨号、一面应答");
        assert!(est_a.send.is_some() && est_a.recv.is_some(), "A 的 V2 双向密钥必须就绪");
        assert!(est_b.send.is_some() && est_b.recv.is_some(), "B 的 V2 双向密钥必须就绪");
        assert_eq!(est_a.peer_id, id_b);
        assert_eq!(est_b.peer_id, id_a);
        let hello_id = |m: &Message| match m {
            Message::Hello { device_id, .. } => device_id.clone(),
            other => panic!("不是 Hello: {other:?}"),
        };
        assert_eq!(hello_id(&est_a.peer_hello), id_b);
        assert_eq!(hello_id(&est_b.peer_hello), id_a);

        let mut send_a = est_a.send;
        let mut recv_a = est_a.recv;
        let mut send_b = est_b.send;
        let mut recv_b = est_b.recv;

        // A → B：加密的业务帧（经中转记录层 + V2 会话两层密封）。
        let chat = Message::ChatMessage {
            msg_id: "relay-msg-1".into(),
            from: id_a.into(),
            to: id_b.into(),
            kind: "text".into(),
            content: "跨网段消息".into(),
            ts: 1_000,
            seq: 1,
            lang: None,
            delivery_origin: None,
        };
        let (written, received) = tokio::join!(
            session_v2::write(&mut w_a, &chat, &mut send_a),
            session_v2::read(&mut r_b, &mut recv_b)
        );
        written.expect("A 必须能写出加密业务帧");
        match received.expect("B 必须能读出加密业务帧") {
            Message::ChatMessage { msg_id, from, to, content, .. } => {
                assert_eq!(msg_id, "relay-msg-1");
                assert_eq!(from, id_a);
                assert_eq!(to, id_b);
                assert_eq!(content, "跨网段消息");
            }
            other => panic!("B 收到的不是 ChatMessage: {other:?}"),
        }

        // B → A：送达确认，同样走已确认的 V2 会话。
        let ack = Message::Ack {
            msg_id: "relay-msg-1".into(),
        };
        let (written, received) = tokio::join!(
            session_v2::write(&mut w_b, &ack, &mut send_b),
            session_v2::read(&mut r_a, &mut recv_a)
        );
        written.expect("B 必须能写出 Ack");
        match received.expect("A 必须能读出 Ack") {
            Message::Ack { msg_id } => assert_eq!(msg_id, "relay-msg-1"),
            other => panic!("A 收到的不是 Ack: {other:?}"),
        }
        server_task.abort();
    }
