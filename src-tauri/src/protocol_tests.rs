// 职责边界：
// - protocol.rs 的行为测试（从主文件搬出来，`include!` 回同一模块 ⇒ 模块路径 protocol_tests::tests::* 一字不变）
// 为什么搬：主文件 2922 行里这一段占 1254 行（约 42%），生产码只 1668 行。
// 搬动机制与 db/favorites_tests.rs 同一条：include! 是文本粘贴 ⇒ 同一模块、同一 use、同一可见性，
// 编译器判等价，测试路径不变 ⇒ 测试清单基线也不该有任何差异。
#[cfg(test)]
mod tests {
    use super::*;

    /// **STB-05（审计 P3）：1:1 消息「直发 Gossip / 补发 ChatMessage」两条落库路径的
    /// kind 必须原样透传，不许任何一侧偷偷归一化。**
    ///
    /// 为什么钉：两条路径（`gossip.rs` 直发、`handle_messaging.rs` 补发）各自落一条
    /// MessageRecord —— 一侧做归一化/回落、另一侧透传，用户就会看到「同一条消息按到达
    /// 顺序决定类型」的显示差异（审计原文的病）。今天两边都是字符串透传（INV-P24：
    /// 未知 kind 原样入库由前端占位），这里把「透传」钉成判据：
    /// ① 两处 kind 字段都是线串原样 clone；② 两份生产码都不许调 `MsgKind::from_wire_str`
    /// —— 那是**发送侧词表**（未知一律回落 Text），出现在接收路径就是静默改写对端真值。
    #[test]
    fn one_on_one_kind_is_passthrough_on_both_record_paths() {
        let gossip = include_str!("network/transport/gossip.rs");
        let messaging = include_str!("network/transport/handle_messaging.rs");
        let flat = |src: &str| {
            src.chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
        };
        assert!(
            flat(gossip).contains("kind:kind.clone(),"),
            "gossip 直发路径的落库 kind 必须是线串原样（kind: kind.clone()）—— \
             归一化会让直发与补发两路出现按到达顺序决定的类型差异（STB-05）"
        );
        assert!(
            flat(messaging).contains("kind:kind_str.clone(),"),
            "ChatMessage 补发路径的落库 kind 必须是线串原样（kind: kind_str.clone()）—— \
             归一化会让两路出现按到达顺序决定的类型差异（STB-05）"
        );
        for (name, src) in [("gossip.rs", gossip), ("handle_messaging.rs", messaging)] {
            assert!(
                !src.contains("from_wire_str"),
                "{name} 的接收路径不许调 MsgKind::from_wire_str —— 那是发送侧词表，\
                 未知 kind 会被静默回落成 Text（INV-P24：接收侧透传真值，前端占位）"
            );
        }
    }

    /// 历史 video/audio 行在**读出口**归一为文件卡片；其余 kind 原样（数据不回写）。
    #[test]
    fn display_kind_maps_legacy_media_to_file() {
        assert_eq!(display_kind("video"), "file");
        assert_eq!(display_kind("audio"), "file");
        assert_eq!(display_kind("image"), "image");
        assert_eq!(display_kind("file"), "file");
        assert_eq!(display_kind("text"), "text");
        // code 有歧义（真代码块同为 kind=code），刻意不映射
        assert_eq!(display_kind("code"), "code");
    }

    // ---------------- 群消息明文里的 @ 名单（mention ids） ----------------
    // 三态是本组用例唯一要钉的东西：None=「这个键不存在」= 旧对端，接收端按昵称兜底；
    // Some(空)=「明确回答谁都没 @」= 不许兜底。合并成两态就会要么漏亮要么误亮。

    #[test]
    fn gossip_plaintext_without_mentions_keeps_the_two_key_shape() {
        let pt = gossip_plaintext("text", "hi", None);
        let v: serde_json::Value = serde_json::from_str(&pt).unwrap();
        assert_eq!(
            v.as_object().map(|m| m.len()),
            Some(2),
            "不该凭空多出 mentions 键"
        );
        let back = parse_gossip_plaintext(pt.as_bytes());
        assert_eq!(back.mentions, None);
        assert_eq!(back.kind, "text");
        assert_eq!(back.content, "hi");
    }

    #[test]
    fn gossip_plaintext_empty_mentions_is_an_explicit_answer_not_absence() {
        let pt = gossip_plaintext("text", "hi", Some(&[]));
        let v: serde_json::Value = serde_json::from_str(&pt).unwrap();
        assert_eq!(v.get("mentions"), Some(&serde_json::json!([])));
        let back = parse_gossip_plaintext(pt.as_bytes());
        assert_eq!(back.mentions, Some(vec![]));
    }

    #[test]
    fn gossip_plaintext_ids_survive_the_round_trip_in_order() {
        let ids = vec!["dev-b".to_string(), "dev-c".to_string()];
        let back = parse_gossip_plaintext(gossip_plaintext("text", "@周工", Some(&ids)).as_bytes());
        assert_eq!(back.mentions, Some(ids));
    }

    /// **载荷外壳可以加字段，正文一个字节都不许动** —— 存储不变量（INV-P24/§8）在
    /// 加密前那一环的落点：这里若做了 trim / 转义改写，对端解出来的 @ 就不是发出去的那个。
    #[test]
    fn gossip_plaintext_never_rewrites_content_bytes() {
        let raw = "  @周工 请看\t中文换行\n以及 emoji 😀  尾部空白  ";
        let back = parse_gossip_plaintext(gossip_plaintext("text", raw, None).as_bytes());
        assert_eq!(back.content, raw);
    }

    #[test]
    fn parse_gossip_plaintext_falls_back_to_lossy_text_for_non_json() {
        // 这是搬过来之前就有的行为（老版本发过纯文本），必须原样保住
        let back = parse_gossip_plaintext("随便一句话".as_bytes());
        assert_eq!(back.kind, "text");
        assert_eq!(back.content, "随便一句话");
        assert_eq!(back.mentions, None);
    }

    #[test]
    fn parse_gossip_plaintext_treats_a_wrong_shaped_mentions_as_absence() {
        // 键在但形状不对（对端实现不同 / 被改坏）⇒ 判成"不知道"，走昵称兜底，
        // 而不是判成"谁都没 @"把红点掐掉。
        let cases = [
            r#"{"kind":"text","content":"@周工","mentions":"dev-b"}"#,
            r#"{"kind":"text","content":"@周工","mentions":3}"#,
            r#"{"kind":"text","content":"@周工","mentions":null}"#,
            r#"{"kind":"text","content":"@周工","mentions":{"a":1}}"#,
        ];
        for c in cases {
            let back = parse_gossip_plaintext(c.as_bytes());
            assert_eq!(back.mentions, None, "错误形状必须判成缺失：{c}");
        }
    }

    #[test]
    fn parse_gossip_plaintext_sanitizes_an_otherwise_valid_list() {
        // 数组 ⇒ 权威。但元素仍要洗：非字符串丢掉、空串丢掉、重复压掉（顺序按首次出现）。
        let c = r#"{"kind":"text","content":"@周工","mentions":["a","",1,"b","a",true,"c"]}"#;
        let back = parse_gossip_plaintext(c.as_bytes());
        assert_eq!(
            back.mentions,
            Some(vec!["a".to_string(), "b".to_string(), "c".to_string()])
        );
    }

    #[test]
    fn parse_gossip_plaintext_caps_the_mention_list() {
        // 载荷是群密钥加密的，但"只有成员能发"不等于"成员可以为所欲为"：
        // 一条消息塞十万个 id 会把每一条消息的解析与前端判定都拖垮。
        let ids: Vec<String> = (0..(MAX_GOSSIP_MENTIONS + 50))
            .map(|i| format!("d{i}"))
            .collect();
        let joined = ids
            .iter()
            .map(|s| format!("\"{s}\""))
            .collect::<Vec<_>>()
            .join(",");
        let c = format!(r#"{{"kind":"text","content":"@x","mentions":[{joined}]}}"#);
        let back = parse_gossip_plaintext(c.as_bytes());
        assert_eq!(
            back.mentions.as_ref().map(|v| v.len()),
            Some(MAX_GOSSIP_MENTIONS)
        );
    }

    /// 出网前也要洗：`send_group_message` 是 IPC 公开面，任何调用方都能递进一份名单。
    #[test]
    fn gossip_plaintext_sanitizes_before_it_leaves_the_device() {
        let messy = vec![
            "a".to_string(),
            String::new(),
            "b".to_string(),
            "a".to_string(),
            "c".to_string(),
        ];
        let pt = gossip_plaintext("text", "@x", Some(&messy));
        let v: serde_json::Value = serde_json::from_str(&pt).unwrap();
        assert_eq!(v.get("mentions"), Some(&serde_json::json!(["a", "b", "c"])));
    }

    #[test]
    fn encode_decode_are_inverse_for_the_default_group_text_case() {
        // 环回一条：编码器写出的东西解码器必须原样读回来 —— 这条一旦红，
        // 说明某一侧改了键名或形状，而对端还蒙在鼓里。
        let ids = vec!["dev-x".to_string()];
        let pt = gossip_plaintext("text", "@小王 开会", Some(&ids));
        let back = parse_gossip_plaintext(pt.as_bytes());
        assert_eq!(back.kind, "text");
        assert_eq!(back.content, "@小王 开会");
        assert_eq!(back.mentions, Some(ids));
    }

    /// **未知 kind 的预览必须是占位文案，绝不能是载荷**（INV-P24 第 2 条）。
    ///
    /// 为什么值得单独钉：`preview_text` 的默认分支过去**无条件透传正文**，于是对端版本比
    /// 本机新时（或 4.22.1 之前写坏的 kind 形态），会话列表与系统通知会直接显示一串裸 JSON。
    /// 而它的行为是"少显示点东西"，没有任何测试会因为缺少它而失败。
    /// 三个对照分支同样重要：`text`/`system` 必须照旧透传（否则"全都塞进占位"也能让第一条
    /// 断言通过 = 空转），历史 `video` 行必须归一成 `[文件]`（把真实消息判成"不支持"同样是错）。
    #[test]
    fn preview_text_hides_payload_for_unknown_kind() {
        let payload = r#"{"question":"周五前交","options":["A","B"]}"#;
        assert_eq!(preview_text("sticker", payload), UNSUPPORTED_PREVIEW_LABEL);
        assert!(
            !preview_text("sticker", payload).contains('周'),
            "未知 kind 的预览不得外泄载荷内容"
        );
        // 对照 1：已知但没有专门分支的 kind ⇒ 正文本来就是给人看的，照旧截断
        assert_eq!(preview_text("text", "hello"), "hello");
        assert_eq!(preview_text("system", "X 加入了群聊"), "X 加入了群聊");
        // 对照 2：4.22.1 之前写坏的历史行 ⇒ 归一化成 [文件] + 原名，不是"不支持"
        // 2026-12-18：文件摘要必须带文件名（用户实报搜索里只剩「[文件]」看不到文件名）。
        assert_eq!(
            preview_text("video", r#"{"name":"a.mp4","path":"/x/a.mp4","size":1}"#),
            "[文件] a.mp4"
        );
    }

    /// 读库/展示侧（`preview_text`）必须清洗接收名，并把图片显示名带进摘要：
    /// 对端写进 `content.name` 的 bidi 覆盖/零宽/换行/超长不能进会话列表与系统通知；
    /// 超长按 **UTF-8 字节**截到 180 并保住扩展名；无 name 的 JSON 只留 `[图片]`/`[文件]`。
    #[test]
    fn preview_text_sanitizes_received_media_names_and_shows_image_names() {
        let malicious = format!("季度\u{202E}周报\u{200B}\n{}.png", "长".repeat(200));
        let content = serde_json::json!({ "name": malicious, "path": "/dl/x", "size": 1 }).to_string();
        let out = preview_text("file", &content);
        assert!(out.starts_with("[文件] "), "{out}");
        assert!(
            !out.contains('\u{202E}') && !out.contains('\u{200B}') && !out.contains('\n'),
            "bidi 覆盖/零宽/换行不得留在摘要里：{out:?}"
        );
        assert!(out.ends_with(".png"), "截断要保住扩展名：{out}");
        assert!(
            out.len() <= "[文件] ".len() + 180,
            "摘要里的显示名按 UTF-8 字节截断（不是字符）：{} 字节",
            out.len()
        );
        // 图片摘要与文件同口径：带显示名（旧写法只给 [图片]，搜索/聊天列表看不到图名）。
        let img = serde_json::json!({
            "name": "海边日落.png", "path": "/dl/a.png", "size": 9, "subtype": "image", "sticker": false
        })
        .to_string();
        assert_eq!(preview_text("image", &img), "[图片] 海边日落.png");
        let sticker = serde_json::json!({ "name": "cat.webp", "sticker": true }).to_string();
        assert_eq!(preview_text("image", &sticker), "[表情]", "表情不暴露文件名");
        // 无可用 name 的 JSON 不能回落原文；旧 data URL 等非 JSON 载荷仍按原口径。
        assert_eq!(
            preview_text("file", r#"{"path":"/x/secret.pdf","sha256":"deadbeef"}"#),
            "[文件]"
        );
        assert_eq!(
            preview_text("image", r#"{"name":"  \u202e ","path":"/x"}"#),
            "[图片]"
        );
    }

    /// `is_known_kind` 与 `kind_class` 的区别必须成立（前者能认出"未知"）。
    ///
    /// 只钉一条判据：`kind_class` 对未知值回落到 Bubble（设计上就看不出未知），
    /// 所以渲染层判"未知"必须走 `is_known_kind` —— 这条测试挡住有人把两者混用一个。
    #[test]
    fn only_is_known_kind_can_tell_unrecognized_apart() {
        assert!(!is_known_kind("sticker"), "表里没有的 kind 必须判为未知");
        assert_eq!(kind_class("sticker"), KindClass::Bubble, "回落仍是 Bubble");
        for (k, _) in WIRE_KINDS {
            assert!(is_known_kind(k), "{k} 在表里却判成未知");
        }
    }

    use crate::crypto::Identity;

    // ---------------- announce 自签名 ----------------

    /// 按线上形态构造一条自签名 announce。
    fn signed_announce(id: &Identity, device_id: &str, port: u16, nonce: &str) -> super::UdpPacket {
        let x = id.x25519_public_b64();
        let e = id.ed25519_public_b64();
        let sig = id.sign_b64(&super::announce_signing_bytes(
            device_id, port, nonce, &x, &e,
        ));
        super::UdpPacket {
            kind: "announce".to_string(),
            device_id: device_id.to_string(),
            nickname: "nick".to_string(),
            tcp_port: port,
            x25519_pubkey: Some(x),
            ed25519_pubkey: Some(e),
            nonce: nonce.to_string(),
            sig,
        }
    }

    #[test]
    fn announce_verified_when_self_signed() {
        let id = Identity::generate();
        let pkt = signed_announce(&id, "dev-a", 59992, "n1");
        assert_eq!(super::verify_announce(&pkt), super::AnnounceAuth::Verified);
    }

    /// 篡改任何**被签名覆盖**的字段都必须失败 —— 这是「防篡改」的全部内容。
    #[test]
    fn announce_rejects_tampering_on_every_signed_field() {
        let id = Identity::generate();
        let base = signed_announce(&id, "dev-a", 59992, "n1");

        let mut p = base.clone();
        p.device_id = "victim".to_string();
        assert!(
            matches!(super::verify_announce(&p), super::AnnounceAuth::Invalid(_)),
            "改 device_id"
        );

        let mut p = base.clone();
        p.tcp_port = 1;
        assert!(
            matches!(super::verify_announce(&p), super::AnnounceAuth::Invalid(_)),
            "改 tcp_port"
        );

        let mut p = base.clone();
        p.nonce = "n2".to_string();
        assert!(
            matches!(super::verify_announce(&p), super::AnnounceAuth::Invalid(_)),
            "改 nonce"
        );

        // 换成攻击者自己的公钥（想把绑定指向自己的密钥）
        let attacker = Identity::generate();
        let mut p = base.clone();
        p.ed25519_pubkey = Some(attacker.ed25519_public_b64());
        p.x25519_pubkey = Some(attacker.x25519_public_b64());
        assert!(
            matches!(super::verify_announce(&p), super::AnnounceAuth::Invalid(_)),
            "换公钥"
        );

        // nickname **不在**签名范围内（改名不该让签名失效），故意不测它
        let mut p = base.clone();
        p.nickname = "换个昵称".to_string();
        assert_eq!(
            super::verify_announce(&p),
            super::AnnounceAuth::Verified,
            "nickname 不参与签名"
        );
    }

    /// 用别人的公钥声称自己是对方：签名一定对不上（攻击者没有对方私钥）。
    #[test]
    fn announce_rejects_forged_signature_with_victim_pubkey() {
        let attacker = Identity::generate();
        let victim = Identity::generate();
        let vk = victim.ed25519_public_b64();
        let vx = victim.x25519_public_b64();
        // 攻击者用**自己的**私钥签，却声明受害者的公钥
        let sig = attacker.sign_b64(&super::announce_signing_bytes(
            "victim", 59992, "n1", &vx, &vk,
        ));
        let pkt = super::UdpPacket {
            kind: "announce".to_string(),
            device_id: "victim".to_string(),
            nickname: String::new(),
            tcp_port: 59992,
            x25519_pubkey: Some(vx),
            ed25519_pubkey: Some(vk),
            nonce: "n1".to_string(),
            sig,
        };
        assert!(matches!(
            super::verify_announce(&pkt),
            super::AnnounceAuth::Invalid(_)
        ));
    }

    /// 旧端不签名 → 放行（Legacy）。硬拒会让旧端在局域网内彻底不可见，
    /// 而 announce 本就不能用于身份绑定（公钥恒为 keys_verified=false），放行的风险可控。
    #[test]
    fn announce_without_signature_is_legacy_not_rejected() {
        let id = Identity::generate();
        let mut pkt = signed_announce(&id, "dev-a", 59992, "n1");
        pkt.sig = String::new();
        assert_eq!(super::verify_announce(&pkt), super::AnnounceAuth::Legacy);

        // who_has：不带公钥也不带签名，是正常形态
        let probe = super::UdpPacket {
            kind: "who_has".to_string(),
            device_id: "dev-a".to_string(),
            nickname: String::new(),
            tcp_port: 59992,
            x25519_pubkey: None,
            ed25519_pubkey: None,
            nonce: String::new(),
            sig: String::new(),
        };
        assert_eq!(super::verify_announce(&probe), super::AnnounceAuth::Legacy);
    }

    /// 带签名却缺 nonce / 缺公钥 → 无法防重放或无法验签，必须拒。
    #[test]
    fn announce_rejects_signed_but_incomplete_packets() {
        let id = Identity::generate();

        let mut p = signed_announce(&id, "dev-a", 59992, "n1");
        p.nonce = String::new();
        assert!(matches!(
            super::verify_announce(&p),
            super::AnnounceAuth::Invalid(_)
        ));

        let mut p = signed_announce(&id, "dev-a", 59992, "n1");
        p.x25519_pubkey = None;
        assert!(matches!(
            super::verify_announce(&p),
            super::AnnounceAuth::Invalid(_)
        ));

        let mut p = signed_announce(&id, "dev-a", 59992, "n1");
        p.ed25519_pubkey = Some(String::new());
        assert!(matches!(
            super::verify_announce(&p),
            super::AnnounceAuth::Invalid(_)
        ));
    }

    /// 签名材料对每个字段敏感（防止将来有人漏字段导致"改了也能过"）。
    #[test]
    fn announce_signing_bytes_sensitive_to_every_field() {
        let base = super::announce_signing_bytes("a", 1, "n", "x", "e");
        assert_ne!(base, super::announce_signing_bytes("b", 1, "n", "x", "e"));
        assert_ne!(base, super::announce_signing_bytes("a", 2, "n", "x", "e"));
        assert_ne!(base, super::announce_signing_bytes("a", 1, "m", "x", "e"));
        assert_ne!(base, super::announce_signing_bytes("a", 1, "n", "y", "e"));
        assert_ne!(base, super::announce_signing_bytes("a", 1, "n", "x", "f"));
        // 与 Hello 的材料必须不同域（前缀不同），否则一个协议的签名能拿到另一个用
        assert_ne!(
            base,
            super::hello_signing_bytes("a", 1, "n", "x", "e"),
            "announce 与 Hello 的签名材料必须域分离"
        );
    }

    /// 表情 token 的**形态**校验：挡畸形与超长，但**不判断表情是否存在**
    /// （目录的唯一来源是前端，后端再存一份就是第二个真相源）。
    #[test]
    fn emoji_token_shape_is_validated_but_not_the_catalogue() {
        assert!(super::is_valid_emoji_token("[赞]"));
        assert!(super::is_valid_emoji_token("[微笑]"));
        // 后端不认识的名字也必须放行 —— 前端加了新表情不该需要同时改后端
        assert!(super::is_valid_emoji_token("[后端不认识的表情]"));
        for bad in [
            "",
            "[",
            "]",
            "[]",
            "赞",
            "[赞",
            "赞]",
            "[[赞]]",
            "[赞][踩]",
            "[a\nb]",
        ] {
            assert!(!super::is_valid_emoji_token(bad), "{bad:?} 应被拒");
        }
        assert!(
            !super::is_valid_emoji_token(&format!("[{}]", "很".repeat(20))),
            "超长应被拒"
        );
    }

    /// 回应载荷的线上往返（发送端序列化 → 接收端反序列化）。
    #[test]
    fn reaction_payload_roundtrips() {
        let p = super::ReactionPayload {
            target: "msg-1".to_string(),
            emoji: "[赞]".to_string(),
            add: true,
        };
        let wire = serde_json::to_string(&p).unwrap();
        let back: super::ReactionPayload = serde_json::from_str(&wire).unwrap();
        assert_eq!(back.target, "msg-1");
        assert_eq!(back.emoji, "[赞]");
        assert!(back.add);
        // 与群消息 payload 同形（{"kind","content"} 里的 content 就是它）
        assert!(wire.contains("\"add\":true"));
    }

    /// Phase 8（ADR-0017）：不透明外部帧的边界校验 —— **畸形/超限只丢该帧，不断链**。
    #[test]
    fn opaque_external_validation_bounds() {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        let ok = STANDARD.encode(b"bitchat-packet");
        assert_eq!(
            super::validate_opaque_external("pkt-1", 3, &ok).unwrap(),
            b"bitchat-packet"
        );
        assert!(super::validate_opaque_external("pkt-1", 0, &ok).is_err());
        assert!(super::validate_opaque_external("pkt-1", super::MAX_OPAQUE_TTL + 1, &ok).is_err());
        assert!(super::validate_opaque_external("", 3, &ok).is_err());
        assert!(
            super::validate_opaque_external(&"x".repeat(super::MAX_OPAQUE_ID + 1), 3, &ok).is_err()
        );
        assert!(super::validate_opaque_external("bad id!", 3, &ok).is_err());
        assert!(super::validate_opaque_external("pkt-1", 3, "not base64!!").is_err());
        assert!(super::validate_opaque_external("pkt-1", 3, "").is_err());
        let huge = STANDARD.encode(vec![0u8; super::MAX_OPAQUE_PAYLOAD + 1]);
        assert!(super::validate_opaque_external("pkt-1", 3, &huge).is_err());
    }

    /// 线格式必须能原样往返（Gosslan 不解码载荷，只透传）。
    #[test]
    fn opaque_external_round_trips_through_wire_format() {
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        let payload = STANDARD.encode(vec![0u8, 1, 2, 250, 255]);
        let msg = super::Message::OpaqueExternal {
            id: "pkt-9".to_string(),
            ttl: 5,
            payload: payload.clone(),
        };
        let json = serde_json::to_vec(&msg).unwrap();
        let back: super::Message = serde_json::from_slice(&json).unwrap();
        match back {
            super::Message::OpaqueExternal {
                id,
                ttl,
                payload: p,
            } => {
                assert_eq!(id, "pkt-9");
                assert_eq!(ttl, 5);
                assert_eq!(p, payload);
            }
            other => panic!("往返后类型变了：{other:?}"),
        }
    }

    fn env() -> GossipEnvelope {
        GossipEnvelope {
            message_id: String::new(),
            sender_id: "dev-a".into(),
            nonce: "nonce-1".into(),
            sender_pubkey: "xk".into(),
            sender_ed25519: "ek".into(),
            sender_sig: "sig".into(),
            ttl: 6,
            kind: GossipKind::Chat,
            group_id: None,
            group_name: None,
            group_creator: None,
            group_members: Vec::new(),
            payload: "ciphertext".into(),
            ts: 123456,
            seq: 1,
            encrypted: true,
            target: None,
            delivery_origin: None,
            origin_sig: None,
            relay_replay: None,
            group_reseal: None,
        }
    }

    /// 好友申请（定向）信封：加密、签名、验签、解密、target 完整性。
    #[test]
    fn friend_request_envelope_encrypt_sign_decrypt_and_target_integrity() {
        use crate::crypto::Identity;
        use crate::gossip_engine::GossipEngine;
        use base64::{engine::general_purpose::STANDARD as B64, Engine as _};

        let a = Identity::generate();
        let c = Identity::generate();
        let engine = GossipEngine::new(100, 10, 4, 6);

        // A 构造 FriendRequest（target=C，用 C 的 X25519 公钥加密内容）
        let payload = r#"{"from_nickname":"Alice","from_avatar":null}"#;
        let shared = a.dh(&c.x25519_public_b64()).unwrap();
        let sealed = crate::crypto::seal(&shared, payload.as_bytes()).unwrap();
        let payload_b64 = B64.encode(&sealed);
        let mut env = engine.build_envelope(
            &a,
            "dev-a",
            GossipKind::FriendRequest,
            None,
            None,
            &payload_b64,
            123456,
            0,
        );
        env.target = Some("dev-c".into());
        env.sender_sig = a.sign_b64(&env.signing_bytes());

        // 验签通过（target 参与签名）
        assert!(engine.verify_envelope(&env));

        // C 用自己的私钥解开内容
        let shared2 = c.dh(&env.sender_pubkey).unwrap();
        let pt = crate::crypto::open(&shared2, &B64.decode(&env.payload).unwrap()).unwrap();
        assert_eq!(String::from_utf8(pt).unwrap(), payload);

        // 中间节点篡改 target → 验签失败（target 不可篡改）
        let mut tampered = env.clone();
        tampered.target = Some("dev-eve".into());
        assert!(!engine.verify_envelope(&tampered));

        // target 序列化：None 不写键，Some 写入
        let json_none = serde_json::to_string(&GossipEnvelope {
            target: None,
            ..env.clone()
        })
        .unwrap();
        assert!(
            !json_none.contains("target"),
            "None 不应写 target 键: {json_none}"
        );
        let json_some = serde_json::to_string(&env).unwrap();
        assert!(json_some.contains("dev-c"), "Some 应写 target: {json_some}");
    }

    /// ChatAck / ChatReadReceipt / FileRelayReceipt（定向、明文）信封：签名、验签、target 完整性、明文往返。
    #[test]
    fn chat_ack_and_read_receipt_plaintext_directed_envelope_integrity() {
        use crate::crypto::Identity;
        use crate::gossip_engine::GossipEngine;
        use base64::{engine::general_purpose::STANDARD as B64, Engine as _};

        let c = Identity::generate();
        let engine = GossipEngine::new(100, 10, 4, 6);

        // ChatAck：接收方 C 回给原始发送方 A，明文 { msg_id }
        let ack_payload = r#"{"msg_id":"deadbeef"}"#;
        let mut ack = engine.build_envelope(
            &c,
            "dev-c",
            GossipKind::ChatAck,
            None,
            None,
            &B64.encode(ack_payload.as_bytes()),
            123456,
            0,
        );
        ack.encrypted = false;
        ack.target = Some("dev-a".into());
        ack.sender_sig = c.sign_b64(&ack.signing_bytes());

        // 验签通过（target 参与签名）
        assert!(engine.verify_envelope(&ack));
        // 明文：直接 base64 解码即可得到原始 JSON，无需解密
        assert_eq!(B64.decode(&ack.payload).unwrap(), ack_payload.as_bytes());
        // 篡改 target → 验签失败
        let mut tampered = ack.clone();
        tampered.target = Some("dev-eve".into());
        assert!(!engine.verify_envelope(&tampered));

        // ChatReadReceipt：定向明文，payload 含 last_read_ts / last_read_msg_id
        let rr_payload = r#"{"last_read_ts":99,"last_read_msg_id":"m-1"}"#;
        let mut rr = engine.build_envelope(
            &c,
            "dev-c",
            GossipKind::ChatReadReceipt,
            None,
            None,
            &B64.encode(rr_payload.as_bytes()),
            123456,
            0,
        );
        rr.encrypted = false;
        rr.target = Some("dev-a".into());
        rr.sender_sig = c.sign_b64(&rr.signing_bytes());
        assert!(engine.verify_envelope(&rr));
        assert_eq!(B64.decode(&rr.payload).unwrap(), rr_payload.as_bytes());

        // FileRelayReceipt：中继文件收件回执，定向明文 { transfer_id, sha256 }
        let fr_payload = r#"{"transfer_id":"t-1","sha256":"abc"}"#;
        let mut fr = engine.build_envelope(
            &c,
            "dev-c",
            GossipKind::FileRelayReceipt,
            None,
            None,
            &B64.encode(fr_payload.as_bytes()),
            123456,
            0,
        );
        fr.encrypted = false;
        fr.target = Some("dev-a".into());
        fr.sender_sig = c.sign_b64(&fr.signing_bytes());
        assert!(engine.verify_envelope(&fr));
        assert_eq!(B64.decode(&fr.payload).unwrap(), fr_payload.as_bytes());
        // 能力位必须由本端声明：否则对端永远看不到门控 ⇒ 回执永不触发（静默空转）。
        assert_ne!(
            crate::protocol::content_features() & crate::protocol::CONTENT_FEATURE_FILE_RECEIPT,
            0,
            "本端没有声明 CONTENT_FEATURE_FILE_RECEIPT"
        );
    }

    /// 旧端的 `ShareTreeResponse` 没有 `truncated` 字段：必须按 `false` 解出来
    /// （审计 PERF-02 的前向兼容判据；整帧拒绝会让旧端与新端互相看不见共享目录）。
    #[test]
    fn share_tree_response_without_truncated_is_legacy_false() {
        let legacy = r#"{"type":"share_tree_response","request_id":"r","from":"a","entries":[]}"#;
        let back: Message = serde_json::from_str(legacy).unwrap();
        match back {
            Message::ShareTreeResponse {
                truncated, offset, ..
            } => {
                assert!(!truncated, "旧端没有截断能力 ⇒ 默认 false");
                assert_eq!(offset, None, "旧端没有分页能力 ⇒ offset 缺省 None");
            }
            _ => panic!("expect share_tree_response"),
        }
    }

    #[test]
    fn share_archive_zip_capability_is_distinct_and_fail_closed() {
        assert_ne!(
            content_features() & CONTENT_FEATURE_SHARE_ARCHIVE_ZIP,
            0,
            "新端必须声明 ZIP 能力，否则新端之间永远走不了归档"
        );
        assert_eq!(
            content_features() & CONTENT_FEATURE_SHARE_ARCHIVE,
            0,
            "新端不再支持 TAR v1，不能继续发布旧能力位"
        );
        assert_eq!(
            CONTENT_FEATURE_SHARE_ARCHIVE_ZIP & CONTENT_FEATURE_SHARE_ARCHIVE,
            0
        );
        assert!(super::share_archive_zip_supported(Some(
            CONTENT_FEATURE_SHARE_ARCHIVE_ZIP
        )));
        assert!(!super::share_archive_zip_supported(Some(
            CONTENT_FEATURE_SHARE_ARCHIVE
        )));
        assert!(
            !super::share_archive_zip_supported(None),
            "未知能力必须 fail closed"
        );
        let command = include_str!("commands/share_archive.rs");
        assert!(command.contains("if caps.is_none()"));
        assert!(command.contains("SHARE_ARCHIVE_CAPABILITY_UNKNOWN"));
        assert!(command.contains("share_archive_zip_supported(caps)"));
    }

    #[test]
    fn envelope_encrypted_flag_roundtrip() {
        // 显式 false 往返保持 false
        let mut e = env();
        e.encrypted = false;
        e.compute_message_id();
        let json = serde_json::to_string(&Message::Gossip {
            envelope: e.clone(),
        })
        .unwrap();
        let back: Message = serde_json::from_str(&json).unwrap();
        match back {
            Message::Gossip { envelope } => assert!(!envelope.encrypted),
            _ => panic!("expect gossip"),
        }

        // 未声明加密标志的旧信封直接拒绝，不再兼容旧协议。
        let legacy = r#"{"type":"gossip","envelope":{"message_id":"m","sender_id":"a","sender_pubkey":"x","sender_ed25519":"e","sender_sig":"s","ttl":6,"kind":"chat","group_id":null,"payload":"p","ts":1}}"#;
        assert!(serde_json::from_str::<Message>(legacy).is_err());
    }

    #[test]
    fn gossip_message_id_deterministic_and_sensitive_to_payload() {
        let mut e1 = env();
        e1.compute_message_id();
        let id1 = e1.message_id.clone();
        assert_eq!(id1.len(), 64); // SHA-256 hex

        let mut e2 = e1.clone();
        e2.compute_message_id();
        assert_eq!(id1, e2.message_id); // 同内容同 id

        e2.payload = "tampered".into();
        e2.compute_message_id();
        assert_ne!(id1, e2.message_id); // 篡改 payload → id 变化

        // 时间戳不参与消息身份：改变 ts 不应改变 message_id。
        let mut e3 = e1.clone();
        e3.ts = 999_999;
        e3.compute_message_id();
        assert_eq!(id1, e3.message_id);

        // nonce 参与消息身份：改变 nonce 必须改变 message_id。
        let mut e4 = e1.clone();
        e4.nonce = "nonce-2".into();
        e4.compute_message_id();
        assert_ne!(id1, e4.message_id);
    }

    #[test]
    fn message_json_roundtrip() {
        let mut e = env();
        e.compute_message_id();
        let msg = Message::Gossip {
            envelope: e.clone(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        let back: Message = serde_json::from_str(&json).unwrap();
        match back {
            Message::Gossip { envelope } => {
                assert_eq!(envelope.message_id, e.message_id);
                assert_eq!(envelope.sender_id, "dev-a");
            }
            _ => panic!("应还原为 Gossip 消息"),
        }
    }

    #[test]
    fn msg_kind_mapping() {
        assert_eq!(MsgKind::from_wire_str("code"), MsgKind::Code);
        assert_eq!(MsgKind::from_wire_str("unknown"), MsgKind::Text);
        assert_eq!(MsgKind::Code.as_str(), "code");
    }

    /// 诊断用的类型名必须与**线格式**一致（真机排查只认日志里这个词）。
    ///
    /// 为什么这条测试值得存在：BLE 握手失败时日志现在会写「对端首帧不是 Hello（收到 xxx）」，
    /// `xxx` 就是 `wire_kind()` 的输出。若哪天有人把它改成手写 match 又漏了变体，
    /// 这里会立刻红 —— 而不是等到真机上看着一个错误的类型名猜半天。
    #[test]
    fn wire_kind_matches_the_serde_tag() {
        let hello = Message::Hello {
            device_id: "dev-a".into(),
            nickname: "A".into(),
            avatar: None,
            device_type: "desktop".into(),
            content_features: super::content_features(),
            protocol_version: Some(super::PROTOCOL_VERSION),
            app_version: Some(super::current_app_version().to_string()),
            tcp_port: 59992,
            x25519_pubkey: "xk".into(),
            ed25519_pubkey: "ek".into(),
            conv_clock: 0,
            nonce: "n1".into(),
            sig: "sig".into(),
            session_v2: None,
            v2_attestation: None,
        };
        assert_eq!(hello.wire_kind(), "hello");
        // 与真实序列化结果的 `type` 字段逐字一致（不是"看起来差不多"）
        let v: serde_json::Value = serde_json::to_value(&hello).unwrap();
        assert_eq!(v["type"], serde_json::json!("hello"));

        assert_eq!(
            Message::Heartbeat {
                device_id: "dev-a".into()
            }
            .wire_kind(),
            "heartbeat"
        );
    }

    /// **serde 事实**：`Message` 是 `#[serde(tag = "type")]` 枚举，未知 `type` 在
    /// `from_slice` 这一层**就是硬错误**。
    ///
    /// ⚠️ 立场已变（ADR-0007 Accepted 2026-09-20 + INV-P24 第 1 条）：这个错误**不允许**
    /// 一路冒到 `reader_loop` —— 旧行为是 `read_frame` 返回 `InvalidData` ⇒ 断开整条连接，
    /// 于是新版本只要上线一种新帧，老设备就不是"少收一条"而是"跟这台设备连不上"，
    /// 还伴随重连-再拆的死循环。现在由 `network::transport::decode_frame` 在帧层降级成
    /// `Message::Unknown`（忽略 + 节流日志，链路保持），并由守卫
    /// `unknown_wire_frame_is_tolerated_after_auth` 钉住。
    ///
    /// 这条测试保留的理由：它钉的是 serde 层的既有事实（降级逻辑正是依赖
    /// "未知变体报 unknown variant"这个措辞来判别），并带一条**防空转对照**
    /// （已知变体必须能解析，否则"全都失败"也会让断言看起来通过）。
    #[test]
    fn unknown_message_type_is_a_hard_parse_error() {
        let unknown = br#"{"type":"some_future_kind","id":"x"}"#;
        assert!(
            serde_json::from_slice::<Message>(unknown).is_err(),
            "serde 层必须仍然报未知 type —— decode_frame 靠这个错误把未知帧降级，而不是当畸形帧"
        );
        // 对照：已知变体必须能解析（否则上面那条断言会因为"全都解析失败"而变成空转）。
        // `Heartbeat` 需要 `device_id`，这里给全字段。
        let known = br#"{"type":"heartbeat","device_id":"dev-a"}"#;
        assert!(
            serde_json::from_slice::<Message>(known).is_ok(),
            "对照用例必须能解析，否则上面的断言是空转（全都失败也算通过）"
        );
    }

    #[test]
    fn hello_signing_bytes_sensitive_to_every_field() {
        let base = hello_signing_bytes("dev-a", 59992, "n1", "xk", "ek");
        // 相同输入必须产出相同字节（签名可复现）
        assert_eq!(base, hello_signing_bytes("dev-a", 59992, "n1", "xk", "ek"));
        // 任一字段变化都必须改变签名材料：否则攻击者可平移字段伪造身份
        assert_ne!(base, hello_signing_bytes("dev-b", 59992, "n1", "xk", "ek"));
        assert_ne!(base, hello_signing_bytes("dev-a", 1, "n1", "xk", "ek"));
        assert_ne!(base, hello_signing_bytes("dev-a", 59992, "n2", "xk", "ek"));
        assert_ne!(base, hello_signing_bytes("dev-a", 59992, "n1", "xk2", "ek"));
        assert_ne!(base, hello_signing_bytes("dev-a", 59992, "n1", "xk", "ek2"));
        // 拼接歧义防护：把不同字段切成另一种组合不应撞车
        assert_ne!(
            hello_signing_bytes("ab", 1, "c", "d", "e"),
            hello_signing_bytes("a", 1, "bc", "d", "e")
        );
    }

    /// **已上线 Hello 的签名材料一个字节都不能变**：v2 能力证明只能是可选线字段，
    /// 绝不能塞进旧签名材料（否则老端验签失败）。固定元组把域前缀与五个字段的顺序/数量
    /// 钉死：改前缀、增删字段或调整顺序都会让这条立刻红。
    #[test]
    fn hello_signing_bytes_legacy_tuple_is_frozen() {
        assert_eq!(
            hello_signing_bytes("dev-a", 59992, "n1", "xk", "ek"),
            br#"["gosslan-hello-v1","dev-a",59992,"n1","xk","ek"]"#.to_vec(),
            "hello_signing_bytes 是旧端/新端共用的验签材料，不能因加可选 v2 字段而变化"
        );
    }

    #[test]
    fn hello_carries_nonce_and_sig_roundtrip() {
        let hello = Message::Hello {
            device_id: "dev-a".into(),
            nickname: "A".into(),
            avatar: None,
            device_type: "desktop".into(),
            content_features: super::content_features(),
            protocol_version: None,
            app_version: None,
            tcp_port: 59992,
            x25519_pubkey: "xk".into(),
            ed25519_pubkey: "ek".into(),
            conv_clock: 7,
            nonce: "n1".into(),
            sig: "sig".into(),
            session_v2: None,
            v2_attestation: None,
        };
        let json = serde_json::to_string(&hello).unwrap();
        match serde_json::from_str::<Message>(&json).unwrap() {
            Message::Hello { nonce, sig, .. } => {
                assert_eq!(nonce, "n1");
                assert_eq!(sig, "sig");
            }
            _ => panic!("expect hello"),
        }
        // 不带 nonce/sig 的旧 Hello 仍可解析（serde default），但会在验证层被拒
        let legacy = r#"{"type":"hello","device_id":"a","nickname":"A","avatar":null,"tcp_port":1,"x25519_pubkey":"x","ed25519_pubkey":"e","conv_clock":0}"#;
        match serde_json::from_str::<Message>(legacy).unwrap() {
            Message::Hello { nonce, sig, .. } => {
                assert!(nonce.is_empty() && sig.is_empty());
            }
            _ => panic!("expect hello"),
        }
    }

    /// device_type：序列化往返保持，旧 Hello 缺省为空串（旧端兼容，不参与签名）。
    #[test]
    fn hello_device_type_roundtrip_and_legacy_default() {
        let hello = Message::Hello {
            device_id: "a".into(),
            nickname: "A".into(),
            avatar: None,
            device_type: "mobile".into(),
            content_features: super::content_features(),
            protocol_version: None,
            app_version: None,
            tcp_port: 1,
            x25519_pubkey: "x".into(),
            ed25519_pubkey: "e".into(),
            conv_clock: 0,
            nonce: "n".into(),
            sig: "s".into(),
            session_v2: None,
            v2_attestation: None,
        };
        let json = serde_json::to_string(&hello).unwrap();
        match serde_json::from_str::<Message>(&json).unwrap() {
            Message::Hello { device_type, .. } => assert_eq!(device_type, "mobile"),
            _ => panic!("expect hello"),
        }
        // 旧 Hello（无 device_type 字段）→ 缺省空串
        let legacy = r#"{"type":"hello","device_id":"a","nickname":"A","avatar":null,"tcp_port":1,"x25519_pubkey":"x","ed25519_pubkey":"e","conv_clock":0}"#;
        match serde_json::from_str::<Message>(legacy).unwrap() {
            Message::Hello { device_type, .. } => assert!(device_type.is_empty()),
            _ => panic!("expect hello"),
        }
    }

    /// 版本声明（ADR-0007 决策 1）：新端往返保持，**老 Hello 缺省为 `None`**。
    ///
    /// 这一步的全部价值来自"加这两个字段不断老版本互通"，所以两个方向都要钉：
    /// - 老→新：缺字段的 Hello 必须照样解析（报错就是老设备**连不上**，不是"少个信息"）；
    /// - 新→老：我们多带的字段必须被忽略 —— 判据就是这里**没有** `deny_unknown_fields`，
    ///   一旦有人加上，"给帧加字段"这件事本身会变成一次破坏性变更。
    #[test]
    fn hello_version_fields_roundtrip_and_old_peer_declares_nothing() {
        let hello = Message::Hello {
            device_id: "a".into(),
            nickname: "A".into(),
            avatar: None,
            device_type: "desktop".into(),
            content_features: super::content_features(),
            protocol_version: Some(2),
            app_version: Some("9.9.9".into()),
            tcp_port: 1,
            x25519_pubkey: "x".into(),
            ed25519_pubkey: "e".into(),
            conv_clock: 0,
            nonce: "n".into(),
            sig: "s".into(),
            session_v2: None,
            v2_attestation: None,
        };
        let json = serde_json::to_string(&hello).unwrap();
        match serde_json::from_str::<Message>(&json).unwrap() {
            Message::Hello {
                protocol_version,
                app_version,
                ..
            } => {
                assert_eq!(protocol_version, Some(2));
                assert_eq!(app_version.as_deref(), Some("9.9.9"));
            }
            _ => panic!("expect hello"),
        }
        // 老端（4.22.27 之前）的 Hello：没有这两个字段 ⇒ 必须是 `None`。
        // 不能回落成 Some(1)：诊断面板要能区分"对方是没报版本的老版本"和"对方报了 1"。
        let legacy = r#"{"type":"hello","device_id":"a","nickname":"A","avatar":null,"tcp_port":1,"x25519_pubkey":"x","ed25519_pubkey":"e","conv_clock":0}"#;
        match serde_json::from_str::<Message>(legacy).unwrap() {
            Message::Hello {
                protocol_version,
                app_version,
                ..
            } => {
                assert_eq!(protocol_version, None);
                assert_eq!(app_version, None);
            }
            _ => panic!("expect hello"),
        }
        // 新→老：未知**字段**必须被忽略（这条断言就是"不许 deny_unknown_fields"的哨兵）。
        let newer = r#"{"type":"hello","device_id":"a","nickname":"A","avatar":null,"tcp_port":1,"x25519_pubkey":"x","ed25519_pubkey":"e","conv_clock":0,"protocol_version":9,"some_future_field":true}"#;
        assert!(
            serde_json::from_str::<Message>(newer).is_ok(),
            "Hello 遇到未知字段必须照单收下，否则加字段就等于破坏性变更"
        );
    }

    /// v2 成员能力证明是**可选**线字段：`Some` 原样往返且证明自签名有效；
    /// `None` 时整个字段不出现（老端看到的 JSON 与加字段前一致）；
    /// 缺字段的老 Hello 仍按 `serde(default)` 解析成 `None`。
    ///
    /// 同时钉住旧签名路径：签名只覆盖 `hello_signing_bytes` 的五元组，带着 `Some` 证明
    /// 往返后原签名仍须验过（证明不参与、也不破坏旧验签）。
    #[test]
    fn hello_v2_attestation_roundtrip_some_and_none() {
        let identity = Identity::generate();
        let attestation = crate::e2ee_v2::sign_member_v2(
            &identity,
            "dev-a",
            crate::e2ee_v2::MEMBER_V2_VERSION,
            0,
        );
        assert_eq!(attestation.device_id, "dev-a");
        assert_eq!(attestation.ed25519_pubkey, identity.ed25519_public_b64());
        assert_eq!(attestation.version, crate::e2ee_v2::MEMBER_V2_VERSION);
        assert_eq!(attestation.features, 0);
        assert!(
            crate::e2ee_v2::verify_member_v2_attestation(&attestation),
            "本机生成的 v2 能力证明必须通过校验"
        );
        assert!(crate::e2ee_v2::v2_attestation_matches_identity(
            &attestation,
            "dev-a",
            &identity.ed25519_public_b64()
        ));

        let x25519_pubkey = identity.x25519_public_b64();
        let ed25519_pubkey = identity.ed25519_public_b64();
        let sig = identity.sign_b64(&hello_signing_bytes(
            "dev-a",
            59992,
            "n1",
            &x25519_pubkey,
            &ed25519_pubkey,
        ));
        let make_hello =
            |v2_attestation: Option<crate::e2ee_v2::MemberV2Attestation>| Message::Hello {
                device_id: "dev-a".into(),
                nickname: "A".into(),
                avatar: None,
                device_type: "desktop".into(),
                content_features: super::content_features(),
                protocol_version: Some(super::PROTOCOL_VERSION),
                app_version: Some(super::current_app_version().to_string()),
                tcp_port: 59992,
                x25519_pubkey: x25519_pubkey.clone(),
                ed25519_pubkey: ed25519_pubkey.clone(),
                conv_clock: 7,
                nonce: "n1".into(),
                sig: sig.clone(),
                session_v2: None,
                v2_attestation,
            };
        let with_attestation = serde_json::to_value(make_hello(Some(attestation.clone()))).unwrap();
        assert_eq!(
            with_attestation["v2_attestation"],
            serde_json::to_value(&attestation).unwrap(),
            "Some(证明) 必须原样序列化进 Hello"
        );
        match serde_json::from_value::<Message>(with_attestation).unwrap() {
            Message::Hello {
                v2_attestation: Some(back),
                device_id,
                tcp_port,
                nonce,
                x25519_pubkey,
                ed25519_pubkey,
                sig,
                ..
            } => {
                assert_eq!(back, attestation);
                assert!(
                    crate::e2ee_v2::verify_member_v2_attestation(&back),
                    "反序列化回来的 v2 证明仍须通过校验"
                );
                assert!(
                    crate::crypto::verify_signature(
                        &ed25519_pubkey,
                        &hello_signing_bytes(
                            &device_id,
                            tcp_port,
                            &nonce,
                            &x25519_pubkey,
                            &ed25519_pubkey,
                        ),
                        &sig,
                    ),
                    "携带可选 v2 证明不得影响旧 Hello 签名的验证"
                );
            }
            _ => panic!("expect hello with v2_attestation"),
        }

        let without_attestation = serde_json::to_value(make_hello(None)).unwrap();
        assert!(
            without_attestation.get("v2_attestation").is_none(),
            "None 必须被 skip_serializing_if 省略：老端收到的 JSON 应与加字段前一致"
        );
        match serde_json::from_value::<Message>(without_attestation).unwrap() {
            Message::Hello {
                v2_attestation,
                nonce,
                sig: roundtrip_sig,
                ..
            } => {
                assert_eq!(v2_attestation, None);
                assert_eq!(nonce, "n1");
                assert_eq!(roundtrip_sig, sig, "旧字段必须原样往返");
            }
            _ => panic!("expect hello"),
        }

        // 旧端（或加字段之前的已持久帧）没有 v2_attestation：serde(default) ⇒ None。
        let legacy = r#"{"type":"hello","device_id":"a","nickname":"A","avatar":null,"tcp_port":1,"x25519_pubkey":"x","ed25519_pubkey":"e","conv_clock":0,"nonce":"n","sig":"s"}"#;
        match serde_json::from_str::<Message>(legacy).unwrap() {
            Message::Hello {
                v2_attestation,
                nonce,
                sig,
                ..
            } => {
                assert_eq!(v2_attestation, None);
                assert_eq!(nonce, "n");
                assert_eq!(sig, "s");
            }
            _ => panic!("expect hello"),
        }
    }

    /// **未知 kind 不得把整条 `chat_message` 带崩**（INV-P24 第 2 条）。
    ///
    /// 这条钉的是"`ChatMessage.kind` 为什么是 String 而不是 `MsgKind`"：只要它是枚举，
    /// `kind:"sticker"` 就会让 serde 报 `unknown variant`，而 `decode_frame` 分不清
    /// "未知**帧**类型"与"未知**嵌套枚举值**" ⇒ 整帧被降级成 `Message::Unknown` 丢弃
    /// ⇒ 消息根本进不了库，前端连「不支持的消息类型」都来不及显示，发送方永远等不到 Ack。
    /// 所以正确的判据是：**同一个未知值放在 kind 上必须还能解析，放在 type 上才该降级**。
    #[test]
    fn unknown_message_kind_still_decodes_as_a_chat_message() {
        let frame = br#"{"type":"chat_message","msg_id":"m1","from":"a","to":"b","kind":"sticker","content":"enc1:AAA","ts":1,"seq":1}"#;
        match serde_json::from_slice::<Message>(frame)
            .expect("未知 kind 必须仍能解析成 ChatMessage（否则整条消息会被静默丢弃）")
        {
            Message::ChatMessage { kind, msg_id, .. } => {
                assert_eq!(kind, "sticker", "kind 必须原样保留，不能回落成 text");
                assert_eq!(msg_id, "m1");
            }
            other => panic!("应还原为 ChatMessage，实得 {other:?}"),
        }
        // 对照（防空转）：未知值放在 **type** 上时仍是硬解析错误 —— 那才是
        // `decode_frame` 该降级成 Unknown 的场景（见 unknown_message_type_is_a_hard_parse_error）。
        assert!(serde_json::from_slice::<Message>(br#"{"type":"sticker"}"#).is_err());
    }

    /// 兼容判定的四种输入 —— `Some(PROTOCOL_VERSION)` 那条是**防空转的关键**：
    /// 写成 `>=` 就会在每个同版本好友上刷"对方版本较新"，而真网里同版本才是常态。
    #[test]
    fn peer_protocol_newer_only_when_declared_higher() {
        assert!(!peer_protocol_is_newer(None), "未声明 ≠ 更高（也 ≠ 更低）");
        assert!(
            !peer_protocol_is_newer(Some(PROTOCOL_VERSION)),
            "同版本必须判不高 —— 写成 >= 就会满屏误报"
        );
        assert!(!peer_protocol_is_newer(Some(0)), "0 也不猜成更高");
        assert!(peer_protocol_is_newer(Some(PROTOCOL_VERSION + 1)));
    }

    /// 发送侧门控的四种输入 —— 关键是 `0`（没交换过 Hello / 对端已离线）判**不许发**。
    /// 方向选"不知道就当不支持"是刻意的：宁可少发一条新类型，也不要让老对端整帧丢掉、
    /// 发送方还以为是网络问题。
    #[test]
    fn gated_kind_needs_the_peers_own_declaration() {
        assert!(
            kind_allowed_by_features("text", 0),
            "V1 词表内的 kind 对所有对端都安全，不该被门控挡住"
        );
        assert!(
            !kind_allowed_by_features("merge", 0),
            "对端没声明能力 ⇒ 不许发 merge"
        );
        assert!(kind_allowed_by_features("merge", CONTENT_FEATURE_MERGE));
        // 只认自己那一位：对方有别的 capability 不算数（防"位图非零就放行"这种糊法）
        assert!(
            !kind_allowed_by_features("merge", CONTENT_FEATURE_PULL),
            "按位判定，不是按非零判定"
        );
    }

    /// 门控挡下时的两句话必须分得开：**没条目**只是"不知道"，不该被说成"它版本旧"。
    ///
    /// 为什么单独立一条：`kind_allowed_by_features` 把"不知道"并进 0 是对的方向（宁可少发），
    /// 但那句"对方的 Gosslan 版本较旧"于是会在对方只是不在线时变成一次假指控 —— 用户照着
    /// 去催对方升级，而真正要做的只是等对方上线。**分开的只是解释，不是决策。**
    #[test]
    fn blocked_hint_distinguishes_unknown_from_declared_unsupported() {
        let unknown = kind_blocked_hint("merge", None);
        let declared = kind_blocked_hint("merge", Some(CONTENT_FEATURE_PULL));
        assert!(
            !unknown.contains("版本较旧"),
            "能力未知时不许断言对方版本旧：缺条目多半只是它此刻不在线"
        );
        assert!(
            unknown.contains("不在线") && unknown.contains("自动补发"),
            "未知那句要说清下一步：**先入队、等上线自动补发**（5.16.92 起不再让人去点一条不存在的失败气泡）"
        );
        assert_eq!(
            declared,
            kind_unsupported_hint("merge"),
            "对端自己声明过缺位时沿用原句，不许出现第二份文案"
        );
        assert!(
            !kind_allowed_by_features("merge", 0),
            "两种情况都得先挡下来：这里改的是说法，不是门控方向"
        );
    }

    /// 加了门控却忘了在 Hello 里声明 ⇒ 这种消息永远发不出去，而且是静默的。
    /// 这条测试盯的就是"门控表与广播的能力对不上"这个组合。
    #[test]
    fn every_gated_kind_is_advertised_by_us() {
        let ours = content_features();
        let mut gated = Vec::new();
        for (kind, _) in WIRE_KINDS {
            if let Some(bit) = kind_required_feature(kind) {
                assert_ne!(
                    ours & bit,
                    0,
                    "kind `{kind}` 要求能力位 {bit:#b}，但本机 Hello 没声明它 —— 门控会把我们自己的功能锁死"
                );
                gated.push(bit);
            }
        }
        assert!(
            gated.contains(&CONTENT_FEATURE_MERGE),
            "merge 必须仍在被门控之列：v4.20.0 及更早的 MsgKind 里没有这个变体"
        );
    }

    /// 1:1 侧还有一张自己的门控表：那条判据也必须"加了位就声明过"，否则功能被自己锁死。
    /// 上面那条只遍历 `kind_required_feature`，看不见 `dm_required_features` 新加的那一位。
    #[test]
    fn every_dm_gated_kind_is_advertised_by_us() {
        use crate::protocol::{content_features, dm_required_features, WIRE_KINDS};
        let ours = content_features();
        let mut bits = 0u32;
        for (kind, _) in WIRE_KINDS {
            let need = dm_required_features(kind);
            assert_eq!(
                need & !ours,
                0,
                "1:1 要求 kind `{kind}` 具备 {need:#b}，但本机 Hello 没全声明 ⇒ 这条消息谁都发不出去"
            );
            bits |= need;
        }
        assert!(
            bits & crate::protocol::CONTENT_FEATURE_FLEX_DM_KIND != 0,
            "分母里必须真的出现新那一位，否则这条判据是空转（说明 legacy 清单把一切都兜住了）"
        );
    }

    /// 1:1 门控的具体形状：老 kind 放行、新 kind 要声明、按位不按非零。
    ///
    /// 为什么值得单独立一条：这一位挡的不是"显示不好看"，而是**老对端整帧解析失败 +
    /// 读循环 `Err(_) => break` 断链**（见 commands/window.rs 的考古注释）。
    /// 判错方向的代价是用户以为网络坏了，而消息一条都没到。
    #[test]
    fn dm_gate_requires_flex_kind_for_new_kinds() {
        use crate::protocol::{
            dm_allowed_by_features, dm_required_features, CONTENT_FEATURE_FLEX_DM_KIND,
            CONTENT_FEATURE_MERGE, CONTENT_FEATURE_PULL,
        };
        assert_eq!(
            dm_required_features("text"),
            0,
            "V1 词表内的 kind 不该被 1:1 门控挡住"
        );
        assert!(
            dm_allowed_by_features("text", 0),
            "对端什么都没声明时，普通文本仍然要发得出去"
        );

        assert_eq!(
            dm_required_features("reaction"),
            CONTENT_FEATURE_FLEX_DM_KIND,
            "1:1 发回应必须等对端声明过「能吃任意 kind」"
        );
        assert!(
            !dm_allowed_by_features("reaction", 0),
            "没握过手 / 已离线 ⇒ 不许发"
        );
        assert!(
            !dm_allowed_by_features("reaction", CONTENT_FEATURE_PULL),
            "按位判定：只带 pull 位推不出解析方式，不许放行"
        );
        assert!(dm_allowed_by_features(
            "reaction",
            CONTENT_FEATURE_FLEX_DM_KIND
        ));

        // merge：自己的位 + 蕴含的那一位都要成立（两位不能互相顶）
        assert_eq!(
            dm_required_features("merge"),
            CONTENT_FEATURE_MERGE | CONTENT_FEATURE_FLEX_DM_KIND,
            "merge 不在冻结的 legacy 清单里 ⇒ 两位都要求"
        );
        assert!(
            !dm_allowed_by_features("merge", CONTENT_FEATURE_PULL | CONTENT_FEATURE_FLEX_DM_KIND),
            "没有 MERGE 位就不能发 merge，别的位置再满也不行"
        );
        assert!(
            dm_allowed_by_features("reaction", CONTENT_FEATURE_MERGE),
            "声明过 MERGE ⇒ 它的 kind 已按字符串解析，这一位蕴含 FLEX（否则今天的合并转发会挡死）"
        );
    }

    /// 「1:1 要门控」不许顺手变成「群也跟着报版本旧」—— 两处问的不是同一件事。
    ///
    /// 群 kind 住在群密钥载荷里、所有已发布版本按自由字符串解析 ⇒ 老成员只是渲染退化，
    /// 不丢帧。把 reaction 塞进群侧那张表，每次在群里回个表情都会对每个还没升级的成员
    /// 弹一句「版本较旧」，而那群人今天回应得好好的 —— 这句是假指控。
    #[test]
    fn dm_gate_does_not_reach_the_group_audience() {
        use crate::protocol::{kind_audience, kind_required_feature};
        assert!(
            kind_required_feature("reaction").is_none(),
            "reaction 不许进全局/群侧那张门控表：1:1 的要求由 dm_required_features 单独回答"
        );
        let members: Vec<String> = ["old", "me"].iter().map(|s| s.to_string()).collect();
        let (unsupported, unknown, gated) = kind_audience("reaction", |_| Some(0), &members, "me");
        assert!(
            !gated && unsupported.is_empty() && unknown == 0,
            "群受众对 reaction 必须报「不需要门控」，实际：{unsupported:?} / 未知 {unknown} / gated={gated}"
        );
    }

    /// 冻结清单：它每一项都必须真是老版枚举里的变体，且永远只许变小、不许新增。
    ///
    /// 为什么钉死内容而不是只钉"存在"：往这里加一项 = 宣称"老对端认得这个 kind"，
    /// 而这个宣称错了的后果是丢帧 + 断链，且只在对方版本恰好旧时才发生（最难复现的那种）。
    #[test]
    fn dm_legacy_kind_list_is_frozen() {
        use crate::protocol::{is_known_kind, DM_LEGACY_KINDS};
        assert_eq!(
            DM_LEGACY_KINDS,
            &["text", "code", "image", "file", "system"][..],
            "legacy 清单是 v4.22.34 之前那份枚举的词表，改动它 = 断言老端认得某个 kind"
        );
        for k in DM_LEGACY_KINDS {
            assert!(
                is_known_kind(k),
                "legacy 清单里的 {k} 不在 wire 词表里：两份清单已经漂了"
            );
        }
    }

    /// 回应载荷在发送侧就要挡住畸形 —— 发出去了折不出来，用户只看到"点了没反应"。
    #[test]
    fn reaction_payload_is_validated_before_sending() {
        use crate::protocol::parse_reaction_payload;
        let ok = parse_reaction_payload(r#"{ "target": "m1", "emoji": "[赞]", "add": true }"#);
        assert!(ok.is_ok(), "合法载荷不该被拒：{:?}", ok.err());
        let p = ok.unwrap();
        assert_eq!(p.target, "m1");
        assert!(p.add);

        for (label, body) in [
            ("不是 JSON", "not-json"),
            ("缺 target", r#"{ "emoji": "[赞]", "add": true }"#),
            (
                "target 是空白",
                r#"{ "target": "  ", "emoji": "[赞]", "add": true }"#,
            ),
            (
                "表情不是 [名字] 形态",
                r#"{ "target": "m1", "emoji": "赞", "add": true }"#,
            ),
        ] {
            let e = parse_reaction_payload(body);
            assert!(e.is_err(), "{label} 必须被当场拒掉，实际通过：{body}");
        }
    }

    /// 群受众统计必须**三态分开**：确知不支持 / 版本未知 / 支持。
    ///
    /// 为什么单独立一条：把"未知"并进"不支持"在 1:1 发送口是对的方向（宁可少发），
    /// 在群提示上是错的（离线成员是常态 ⇒ 提示永远在响 ⇒ 没人再看）。这条测试钉的就是
    /// 两个函数**不该共用一个默认值**。
    #[test]
    fn group_audience_keeps_unknown_apart_from_unsupported() {
        let members: Vec<String> = ["a", "b", "c", "me"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        // a 声明过但没有 merge 位；b 声明了 merge 位；c 从没交换过 Hello（未知）
        let features = |id: &str| match id {
            "a" => Some(CONTENT_FEATURE_PULL),
            "b" => Some(CONTENT_FEATURE_MERGE),
            "c" => None,
            _ => Some(content_features()),
        };
        let (unsupported, unknown, gated) = kind_audience("merge", features, &members, "me");
        assert!(gated, "merge 是受能力位约束的 kind");
        assert_eq!(unsupported, vec!["a".to_string()], "只数确知缺位的");
        assert_eq!(unknown, 1, "没交换过 Hello 的算未知，不算缺位");

        // 不受约束的 kind：一个都不该报，也不该弹提示
        let (u2, k2, g2) = kind_audience("text", features, &members, "me");
        assert!(!g2 && u2.is_empty() && k2 == 0, "text 对所有版本安全");

        // 只有未知、没有确知缺位 ⇒ 句子为空（宁可不说话，也不说一条永远在响的话）
        let only_unknown: Vec<String> = ["c".to_string()].into_iter().collect();
        let (u3, k3, _) = kind_audience("merge", features, &only_unknown, "me");
        assert!(u3.is_empty() && k3 == 1);
        assert_eq!(kind_audience_hint("merge", &[], only_unknown.len()), "");

        let hint = kind_audience_hint("merge", &["小李".to_string(), "阿强".to_string()], 3);
        assert!(
            hint.contains("小李") && hint.contains("阿强"),
            "要列得出是谁"
        );
        assert!(hint.contains("不会丢"), "必须说清只是渲染退化，不是丢消息");
        assert!(
            hint.contains("3 位成员") && hint.contains("版本未知"),
            "未知的另计，不冒充缺位"
        );
    }

    /// 缺位人数很多时不刷屏：列出前几个 + 「等 N 名成员」。
    #[test]
    fn audience_hint_collapses_long_name_lists() {
        let names: Vec<String> = (0..9).map(|i| format!("成员{i}")).collect();
        let hint = kind_audience_hint("merge", &names, 0);
        assert!(hint.contains("等 9 名成员"), "{hint}");
        assert!(
            hint.contains("成员0") && !hint.contains("成员8"),
            "只展示前几个"
        );
    }

    #[test]
    fn group_key_grant_binds_recipient_ciphertext_roster_and_invitation() {
        let owner = crate::crypto::Identity::generate();
        let legacy = serde_json::json!({
            "type":"group_key", "group_id":"g", "from":"a", "to":"b",
            "key":"sealed", "members":["a","b"], "group_name":"name", "admins":[], "clock":9
        });
        let msg: Message = serde_json::from_value(legacy.clone()).unwrap();
        assert!(serde_json::to_value(&msg).unwrap().get("grant").is_none());
        let proof = |invitation| crate::protocol::GroupKeyGrant {
            invitation,
            key_epoch: 2,
            creator: "a".into(),
            sig: String::new(),
        };
        let sig = owner.sign_b64(&msg.group_key_signing_bytes(&proof(3)).unwrap());
        for tampered in [
            crate::protocol::GroupKeyGrant {
                key_epoch: 3,
                ..proof(3)
            },
            crate::protocol::GroupKeyGrant {
                creator: "b".into(),
                ..proof(3)
            },
        ] {
            assert!(!crate::crypto::verify_signature(
                &owner.ed25519_public_b64(),
                &msg.group_key_signing_bytes(&tampered).unwrap(),
                &sig
            ));
        }
        let valid = |frame: &Message, n| {
            crate::crypto::verify_signature(
                &owner.ed25519_public_b64(),
                &frame.group_key_signing_bytes(&proof(n)).unwrap(),
                &sig,
            )
        };
        assert!(valid(&msg, 3));
        assert!(!valid(&msg, 4));
        for field in [
            "group_id",
            "from",
            "to",
            "key",
            "group_name",
            "admins",
            "members",
            "clock",
        ] {
            let mut value = legacy.clone();
            value[field] = match field {
                "members" | "admins" => serde_json::json!(["c"]),
                "clock" => serde_json::json!(10),
                _ => serde_json::json!("other"),
            };
            assert!(
                !valid(&serde_json::from_value(value).unwrap(), 3),
                "{field}"
            );
        }
    }

    #[test]
    fn group_lifecycle_messages_roundtrip() {
        let changed = Message::GroupCreatorChanged {
            group_id: "g1".into(),
            from: "old".into(),
            to: "new".into(),
        };
        let json = serde_json::to_string(&changed).unwrap();
        match serde_json::from_str::<Message>(&json).unwrap() {
            Message::GroupCreatorChanged { group_id, from, to } => {
                assert_eq!(
                    (group_id.as_str(), from.as_str(), to.as_str()),
                    ("g1", "old", "new")
                );
            }
            _ => panic!("expect group_creator_changed"),
        }

        let left = Message::GroupMemberLeft {
            group_id: "g1".into(),
            from: "dev-a".into(),
            proof: None,
        };
        let json = serde_json::to_string(&left).unwrap();
        assert!(
            !json.contains("proof"),
            "无证明的旧式帧必须逐字保持旧线格式（不出现 proof 键）: {json}"
        );
        match serde_json::from_str::<Message>(&json).unwrap() {
            Message::GroupMemberLeft {
                group_id,
                from,
                proof,
            } => {
                assert_eq!((group_id.as_str(), from.as_str()), ("g1", "dev-a"));
                assert!(proof.is_none());
            }
            _ => panic!("expect group_member_left"),
        }
        // 旧客户端发出的无 proof 帧（只有 group_id/from）必须仍可被本端解析为 proof=None。
        let old_json = r#"{"type":"group_member_left","group_id":"g1","from":"dev-a"}"#;
        match serde_json::from_str::<Message>(old_json).unwrap() {
            Message::GroupMemberLeft {
                group_id,
                from,
                proof,
            } => {
                assert_eq!((group_id.as_str(), from.as_str()), ("g1", "dev-a"));
                assert!(proof.is_none(), "旧帧缺 proof 字段必须按 None 处理");
            }
            _ => panic!("expect legacy group_member_left"),
        }
        // 带证明的新帧必须原样往返；旧客户端不认识的 proof 字段只是被忽略（不 deny_unknown_fields）。
        let identity = crate::crypto::Identity::generate();
        let proof = crate::e2ee_v2::sign_group_member_leave_v2(
            &identity,
            "dev-a",
            "g1",
            3,
            9,
            "leave-event-1",
        );
        let with_proof = Message::GroupMemberLeft {
            group_id: "g1".into(),
            from: "dev-a".into(),
            proof: Some(proof.clone()),
        };
        let proof_json = serde_json::to_string(&with_proof).unwrap();
        match serde_json::from_str::<Message>(&proof_json).unwrap() {
            Message::GroupMemberLeft {
                group_id,
                from,
                proof: got,
            } => {
                assert_eq!((group_id.as_str(), from.as_str()), ("g1", "dev-a"));
                assert_eq!(got, Some(proof));
            }
            _ => panic!("expect group_member_left with proof"),
        }
    }

    #[test]
    fn group_ack_and_file_complete_ack_roundtrip() {
        let group_ack = Message::GroupAck {
            group_id: "g1".into(),
            msg_id: "m1".into(),
            from: "dev-a".into(),
        };
        let json = serde_json::to_string(&group_ack).unwrap();
        match serde_json::from_str::<Message>(&json).unwrap() {
            Message::GroupAck {
                group_id,
                msg_id,
                from,
            } => {
                assert_eq!(group_id, "g1");
                assert_eq!(msg_id, "m1");
                assert_eq!(from, "dev-a");
            }
            _ => panic!("expect group_ack"),
        }

        let file_ack = Message::FileCompleteAck {
            transfer_id: "t1".into(),
            success: true,
        };
        let json = serde_json::to_string(&file_ack).unwrap();
        match serde_json::from_str::<Message>(&json).unwrap() {
            Message::FileCompleteAck {
                transfer_id,
                success,
            } => {
                assert_eq!(transfer_id, "t1");
                assert!(success);
            }
            _ => panic!("expect file_complete_ack"),
        }
    }

    /// E2EE v2 群状态帧的线格式与签名封套往返：`type`、`envelope` 包装字段与签名原样保留。
    ///
    /// 用真实的 `sign_member_v2` + `sign_group_state` 构造封套（不是手填假字段），
    /// 往返后必须仍能 `verify_group_state_envelope` / `validate_group_state_v2`。
    #[test]
    fn group_state_v2_signed_envelope_roundtrips_on_the_wire() {
        use crate::crypto::Identity;
        use crate::e2ee_v2::{
            sign_group_state, sign_member_v2, validate_group_state_v2, verify_group_state_envelope,
            GroupKeyWrapV2, GroupStateV2, MEMBER_V2_VERSION,
        };
        let owner = Identity::generate();
        let member = Identity::generate();
        let state = GroupStateV2 {
            group_id: "group-state-wire-1".into(),
            state_version: 1,
            key_epoch: 1,
            name: "Engineering".into(),
            creator: "owner-dev".into(),
            admins: vec![],
            members: vec!["owner-dev".into(), "member-dev".into()],
            v2_members: vec![
                sign_member_v2(&owner, "owner-dev", MEMBER_V2_VERSION, 0),
                sign_member_v2(&member, "member-dev", MEMBER_V2_VERSION, 0),
            ],
            key_wraps: vec![GroupKeyWrapV2 {
                member_id: "owner-dev".into(),
                sealed_key: "sealed-owner".into(),
            }],
            clock: 1_700_000_000_000,
                    invite_batches: Default::default(),
                    removals: Default::default(),
        };
        let envelope = sign_group_state(&owner, "owner-dev", state);
        assert!(verify_group_state_envelope(&envelope));
        assert_eq!(validate_group_state_v2(&envelope), Ok(()));
        let msg = Message::GroupStateV2 {
            envelope: envelope.clone(),
            transfers: vec![],
        };
        let value = serde_json::to_value(&msg).unwrap();
        assert!(value.get("transfers").is_none());
        assert_eq!(value["type"], serde_json::json!("group_state_v2"));
        assert_eq!(
            value["envelope"],
            serde_json::to_value(&envelope).unwrap(),
            "封套必须原样放在 `envelope` 包装字段下"
        );
        assert!(
            value.get("state").is_none(),
            "群状态只在 envelope.state 里，别摊平到帧顶层"
        );
        assert_eq!(msg.wire_kind(), "group_state_v2");

        let wire = serde_json::to_vec(&msg).unwrap();
        // 走真实帧解码入口（不是裸 serde）：已知的新类型不得被误降级成 Unknown。
        let decoded = crate::network::transport::decode_frame(&wire).unwrap();
        match decoded {
            Message::GroupStateV2 {
                envelope: back,
                transfers,
            } => {
                assert!(transfers.is_empty());
                assert_eq!(back, envelope, "全部封套字段必须逐字往返");
                assert!(verify_group_state_envelope(&back), "往返后签名仍须有效");
                assert_eq!(validate_group_state_v2(&back), Ok(()));
            }
            other => panic!("应还原为 GroupStateV2，实得 {other:?}"),
        }
    }

    /// 新增已知类型的同时，未来类型仍必须降级为 `Unknown`（不是把全部帧都吞成 Unknown 的假绿）。
    #[test]
    fn group_state_v2_is_known_but_future_wire_types_still_degrade_to_unknown() {
        use crate::crypto::Identity;
        use crate::e2ee_v2::{sign_group_state, sign_member_v2, GroupStateV2, MEMBER_V2_VERSION};
        let future = br#"{"type":"group_state_v3","envelope":{}}"#;
        match crate::network::transport::decode_frame(future) {
            Ok(Message::Unknown { wire_type }) => assert_eq!(wire_type, "group_state_v3"),
            other => panic!("未来类型仍须降级为 Message::Unknown，实得 {other:?}"),
        }
        // 对照：本任务新增的已知类型，经过同一个 decode_frame 必须正常解析。
        let owner = Identity::generate();
        let member = Identity::generate();
        let state = GroupStateV2 {
            group_id: "g1".into(),
            state_version: 1,
            key_epoch: 1,
            name: "G".into(),
            creator: "owner-dev".into(),
            admins: vec![],
            members: vec!["owner-dev".into(), "member-dev".into()],
            v2_members: vec![
                sign_member_v2(&owner, "owner-dev", MEMBER_V2_VERSION, 0),
                sign_member_v2(&member, "member-dev", MEMBER_V2_VERSION, 0),
            ],
            key_wraps: vec![],
            clock: 0,
                    invite_batches: Default::default(),
                    removals: Default::default(),
        };
        let envelope = sign_group_state(&owner, "owner-dev", state);
        let wire = serde_json::to_vec(&Message::GroupStateV2 {
            envelope,
            transfers: vec![],
        })
        .unwrap();
        match crate::network::transport::decode_frame(&wire) {
            Ok(Message::GroupStateV2 { .. }) => {}
            other => panic!("已知的 group_state_v2 必须被认出，实得 {other:?}"),
        }
    }

    /// `GroupStateAck` 的线格式往返：只携带 group/version/from，绝不夹带状态或密钥。
    /// 老端不认识 `type = "group_state_ack"` 时按既有未知帧路径降级为 `Message::Unknown`
    /// （下面同时钉住同一前缀的未来类型仍走 Unknown，而不是被新变体吞掉）。
    #[test]
    fn group_state_ack_roundtrips_and_is_additive_only() {
        let msg = Message::GroupStateAck {
            group_id: "g-ack-1".into(),
            state_version: 7,
            from: "member-dev".into(),
        };
        let value = serde_json::to_value(&msg).unwrap();
        assert_eq!(value["type"], serde_json::json!("group_state_ack"));
        assert_eq!(value["group_id"], serde_json::json!("g-ack-1"));
        assert_eq!(value["state_version"], serde_json::json!(7));
        assert_eq!(value["from"], serde_json::json!("member-dev"));
        assert_eq!(
            value.as_object().unwrap().len(),
            4,
            "ACK 只能有 type/group_id/state_version/from；不得夹带 envelope/密钥/名册"
        );
        assert_eq!(msg.wire_kind(), "group_state_ack");

        let wire = serde_json::to_vec(&msg).unwrap();
        match crate::network::transport::decode_frame(&wire).unwrap() {
            Message::GroupStateAck {
                group_id,
                state_version,
                from,
            } => {
                assert_eq!(group_id, "g-ack-1");
                assert_eq!(state_version, 7);
                assert_eq!(from, "member-dev");
            }
            other => panic!("应还原为 GroupStateAck，实得 {other:?}"),
        }
        // 老端读循环对不认识的 type 走同一条 Unknown 降级；未来同族类型不得被误认。
        match crate::network::transport::decode_frame(
            br#"{"type":"group_state_ack_v2","group_id":"g","state_version":1,"from":"x"}"#,
        ) {
            Ok(Message::Unknown { wire_type }) => assert_eq!(wire_type, "group_state_ack_v2"),
            other => panic!("未来同族类型仍须降级为 Unknown，实得 {other:?}"),
        }
    }

    /// `attempt` 必须是**双向都不破坏**的可选字段（2026-09-23 attempt epoch）。
    ///
    /// 两个方向分开钉，因为它们的失效模式完全不同：
    /// · 老端 → 新端：JSON 里根本没有这个键 ⇒ 解析必须成功（`serde(default)`）；
    /// · 新端 → 老端：本机没声明能力时**整个字段必须消失**（`skip_serializing_if`）⇒
    ///   字节层面与旧版本一致，不去赌老端的反序列化器容不容得下未知字段。
    #[test]
    fn file_frame_attempt_field_is_wire_compatible_both_ways() {
        let legacy_shape = Message::FileChunk {
            transfer_id: "t1".into(),
            seq: 3,
            data: "AA==".into(),
            attempt: None,
        };
        let json = serde_json::to_string(&legacy_shape).unwrap();
        assert!(
            !json.contains("attempt"),
            "不带轮次时字段必须整个消失，否则新端发出去的帧老端可能整帧解析失败：{json}"
        );
        // 上面这份 JSON 就是"老端发来的形状"，能读回来即证明向后兼容
        match serde_json::from_str::<Message>(&json).unwrap() {
            Message::FileChunk { seq, attempt, .. } => {
                assert_eq!(seq, 3);
                assert_eq!(
                    attempt, None,
                    "缺键必须读成 None（= 旧语义），不能读成第 0 轮"
                );
            }
            _ => panic!("expect file_chunk"),
        }
        // 带轮次时新字段必须原样往返
        let with_epoch = Message::FileDone {
            transfer_id: "t1".into(),
            attempt: Some(9),
        };
        let json2 = serde_json::to_string(&with_epoch).unwrap();
        assert!(json2.contains("\"attempt\":9"), "{json2}");
        match serde_json::from_str::<Message>(&json2).unwrap() {
            Message::FileDone { attempt, .. } => assert_eq!(attempt, Some(9)),
            _ => panic!("expect file_done"),
        }
    }

    /// `FileChunkAck`（分片级接收进度确认）：能力位必须声明且独占、线格式可往返、
    /// `attempt` 缺省/省略与 `FileChunk` 同一套向后兼容语义。
    ///
    /// 这条帧是 BLE 有界窗口与"按接收端确认等完成"的唯一进展信号；漏声明 = 对方永远
    /// 收不到确认（窗口永久卡住），撞 bit = 老端可能收到不认识的帧。
    #[test]
    fn file_chunk_ack_frame_is_advertised_distinct_and_round_trips() {
        use crate::protocol::{
            content_features, CONTENT_FEATURE_CREATOR_RECALL, CONTENT_FEATURE_FILE_CANCEL,
            CONTENT_FEATURE_FILE_CHUNK_PROGRESS, CONTENT_FEATURE_FILE_EPOCH,
            CONTENT_FEATURE_FILE_RECEIPT, CONTENT_FEATURE_FLEX_DM_KIND,
            CONTENT_FEATURE_FRIEND_WITHDRAW, CONTENT_FEATURE_GROUP_ADMINS,
            CONTENT_FEATURE_GROUP_FILE_RESUME, CONTENT_FEATURE_GROUP_HISTORY,
            CONTENT_FEATURE_MERGE, CONTENT_FEATURE_NUDGE, CONTENT_FEATURE_PULL,
            CONTENT_FEATURE_RENDER, CONTENT_FEATURE_SHARE_ARCHIVE,
            CONTENT_FEATURE_SHARE_ARCHIVE_ZIP,
        };
        assert_ne!(
            content_features() & CONTENT_FEATURE_FILE_CHUNK_PROGRESS,
            0,
            "声明了 FILE_CHUNK_PROGRESS 能力却没 advertise ⇒ 永远收不到 FileChunkAck"
        );
        let earlier = CONTENT_FEATURE_PULL
            | CONTENT_FEATURE_MERGE
            | CONTENT_FEATURE_FILE_EPOCH
            | CONTENT_FEATURE_FLEX_DM_KIND
            | CONTENT_FEATURE_GROUP_HISTORY
            | CONTENT_FEATURE_GROUP_FILE_RESUME
            | CONTENT_FEATURE_NUDGE
            | CONTENT_FEATURE_RENDER
            | CONTENT_FEATURE_FILE_CANCEL
            | CONTENT_FEATURE_CREATOR_RECALL
            | CONTENT_FEATURE_FRIEND_WITHDRAW
            | CONTENT_FEATURE_FILE_RECEIPT
            | CONTENT_FEATURE_GROUP_ADMINS
            | CONTENT_FEATURE_SHARE_ARCHIVE
            | CONTENT_FEATURE_SHARE_ARCHIVE_ZIP;
        assert_eq!(
            CONTENT_FEATURE_FILE_CHUNK_PROGRESS & earlier,
            0,
            "能力位撞车：FILE_CHUNK_PROGRESS 复用了已被占用的 bit"
        );
        let with_attempt = Message::FileChunkAck {
            transfer_id: "t-ack".into(),
            received: 8192,
            attempt: Some(3),
        };
        let json = serde_json::to_string(&with_attempt).unwrap();
        assert!(
            json.contains("\"type\":\"file_chunk_ack\""),
            "线上帧名必须是 snake_case file_chunk_ack：{json}"
        );
        assert!(json.contains("\"received\":8192"), "{json}");
        assert!(json.contains("\"attempt\":3"), "{json}");
        match serde_json::from_str::<Message>(&json).unwrap() {
            Message::FileChunkAck {
                transfer_id,
                received,
                attempt,
            } => {
                assert_eq!(transfer_id, "t-ack");
                assert_eq!(received, 8192);
                assert_eq!(attempt, Some(3));
            }
            other => panic!("往返后帧形状变了：{other:?}"),
        }
        // 老端/不带轮次的形状：缺 attempt 键必须解析成 None，而不是第 0 轮。
        let legacy: Message = serde_json::from_str(
            r#"{"type":"file_chunk_ack","transfer_id":"t-legacy","received":4}"#,
        )
        .expect("缺 attempt 键的 FileChunkAck 必须可解析");
        match legacy {
            Message::FileChunkAck {
                received, attempt, ..
            } => {
                assert_eq!(received, 4);
                assert_eq!(attempt, None);
            }
            other => panic!("legacy 形状解析错：{other:?}"),
        }
        let no_attempt = Message::FileChunkAck {
            transfer_id: "t-legacy".into(),
            received: 4,
            attempt: None,
        };
        let no_attempt_json = serde_json::to_string(&no_attempt).unwrap();
        assert!(
            !no_attempt_json.contains("attempt"),
            "不带轮次时必须整个字段消失（与 FileChunk.attempt 同一兼容口径）：{no_attempt_json}"
        );
    }

    /// 门控用了哪一位，`content_features()` 就必须声明哪一位。
    ///
    /// `every_gated_kind_is_advertised_by_us` 只管"按 kind 门控"的那批；`attempt` 是
    /// **按帧字段**门控、不落在 `kind_required_feature` 里，所以它必须在这里单独钉 ——
    /// 漏声明的表现是"epoch 静默不生效"，测试与真机都不容易第一时间看出来。
    #[test]
    fn file_epoch_feature_is_advertised() {
        assert_ne!(
            content_features() & CONTENT_FEATURE_FILE_EPOCH,
            0,
            "声明了 FILE_EPOCH 门控却没 advertise ⇒ 对端永远收不到 attempt"
        );
        assert_ne!(
            content_features() & CONTENT_FEATURE_NUDGE,
            0,
            "窗口抖动依赖 NUDGE 能力位；不 advertise 就会永远被自己挡下"
        );
        assert_eq!(
            CONTENT_FEATURE_NUDGE & CONTENT_FEATURE_FILE_EPOCH,
            0,
            "NUDGE 不能复用 FILE_EPOCH 的 bit"
        );
        assert_ne!(
            content_features() & CONTENT_FEATURE_RENDER,
            0,
            "渲染切换依赖 RENDER 能力位；不 advertise 会被门控锁死"
        );
        assert_eq!(
            CONTENT_FEATURE_RENDER & CONTENT_FEATURE_NUDGE,
            0,
            "RENDER 与 NUDGE 必须是两个独立 bit"
        );
        // 新位必须独占一个 bit（撞车的表现是"两个门控互相误开"，编译器不会报）
        assert_eq!(
            CONTENT_FEATURE_FILE_EPOCH & (CONTENT_FEATURE_PULL | CONTENT_FEATURE_MERGE),
            0,
            "能力位撞车：FILE_EPOCH 复用了已经被占用的 bit"
        );
    }

    /// `FileCancel` 那一帧的三条底线（B3）：位要声明、bit 不许撞、线格式要能往返。
    ///
    /// 为什么这三条各测一件事：漏声明 = 这条帧永远发不出去（功能为零而门禁全绿）；
    /// 撞了别人的 bit = 两个门控互相误开（编译器不报，只在现场表现为"老端收到了新帧"）；
    /// 往返写错 = 对端解不出来，而它收到的是 `Message::Unknown` ⇒ **取消静默失效**，
    /// 这一格最坏的形状就是"看起来发了"。
    #[test]
    fn file_cancel_frame_is_advertised_distinct_and_round_trips() {
        assert_ne!(
            content_features() & CONTENT_FEATURE_FILE_CANCEL,
            0,
            "声明了 FILE_CANCEL 门控却没 advertise ⇒ 取消永远通知不到对端，两边都静默"
        );
        // 新位必须独占一个 bit：撞车的表现是"两个门控互相误开"，编译器不会报
        assert_eq!(
            CONTENT_FEATURE_FILE_CANCEL
                & (CONTENT_FEATURE_PULL
                    | CONTENT_FEATURE_MERGE
                    | CONTENT_FEATURE_FILE_EPOCH
                    | CONTENT_FEATURE_FLEX_DM_KIND
                    | CONTENT_FEATURE_GROUP_HISTORY
                    | CONTENT_FEATURE_GROUP_FILE_RESUME
                    | CONTENT_FEATURE_NUDGE
                    | CONTENT_FEATURE_RENDER),
            0,
            "能力位撞车：FILE_CANCEL 复用了已经被占用的 bit"
        );
        let frame = Message::FileCancel {
            transfer_id: "t-1".into(),
            from: "dev-b".into(),
        };
        let json = serde_json::to_string(&frame).unwrap();
        // 线上 tag 是 **snake_case**（`Message` 顶上带 `rename_all`）：这一格钉的就是这个字面量 ——
        // 它是"对端认不认得"的唯一依据，改名/改大小写都会让老端把取消当成 Unknown，
        // 而老端收到 Unknown 是**安静忽略**（INV-P24 第 1 条），所以这种漂移在现场只表现为
        // "我取消了，对面还在发"，没有任何报错。
        assert!(
            json.contains("\"type\":\"file_cancel\""),
            "线上帧名漂了（期望 tag=file_cancel）：{json}"
        );
        let back: Message = serde_json::from_str(&json).unwrap();
        match back {
            Message::FileCancel { transfer_id, from } => {
                assert_eq!(transfer_id, "t-1");
                assert_eq!(from, "dev-b");
            }
            other => panic!("往返之后帧变了形状：{other:?}"),
        }
    }

    /// `GroupFileCancel` 的线格式（B3b）：tag 与字段名同样是"对端认不认得"的唯一依据。
    #[test]
    fn group_file_cancel_frame_round_trips() {
        let frame = Message::GroupFileCancel {
            transfer_id: "t-9".into(),
            group_id: "g-1".into(),
            recipient: "dev-b".into(),
            from: "dev-b".into(),
        };
        let json = serde_json::to_string(&frame).unwrap();
        assert!(
            json.contains("\"type\":\"group_file_cancel\""),
            "线上帧名漂了（期望 tag=group_file_cancel）：{json}"
        );
        match serde_json::from_str::<Message>(&json).unwrap() {
            Message::GroupFileCancel {
                transfer_id,
                group_id,
                recipient,
                from,
            } => {
                assert_eq!(transfer_id, "t-9");
                assert_eq!(group_id, "g-1");
                assert_eq!(recipient, "dev-b");
                assert_eq!(from, "dev-b");
            }
            other => panic!("往返之后帧变了形状：{other:?}"),
        }
    }

    // ---------------- #122：呈现层要能区分"同名的两个人" ----------------
    // 判定层早在 31eccbd 就绑了设备 id；剩下的这一半是**哪一段文字算谁**。
    // 用「第几次出现」而不是字符偏移：Rust 按字节、JS 按 UTF-16，偏移跨语言一定错
    // （一个 emoji 就能把两边的编号错开），而"@昵称 第 n 次出现"在两端数出来是同一个东西。
    #[test]
    fn build_mention_targets_numbers_repeated_names_in_text_order() {
        let content = "辛苦 @张三 和 @李四，@张三 记得归档";
        let ids = vec![
            "id-zs".to_string(),
            "id-ls".to_string(),
            "id-zs2".to_string(),
        ];
        let name_of = |id: &str| match id {
            "id-zs" | "id-zs2" => Some("张三".to_string()),
            "id-ls" => Some("李四".to_string()),
            _ => None,
        };
        let t = build_mention_targets(content, &ids, name_of);
        assert_eq!(t.len(), 3);
        assert_eq!((t[0].id.as_str(), t[0].n), ("id-zs", 1));
        assert_eq!((t[1].id.as_str(), t[1].n), ("id-ls", 1));
        // 同名第二个人拿到的是"第二次出现"，不是又指回第一次 ⇒ 这就是 #122 的正身
        assert_eq!((t[2].id.as_str(), t[2].n), ("id-zs2", 2));
        assert_eq!(t[2].name, "张三");
    }

    #[test]
    fn build_mention_targets_skips_unknown_ids_and_absent_names() {
        let content = "只有 @张三 在正文里";
        let ids = vec!["ghost".to_string(), "id-zs".to_string()];
        let t = build_mention_targets(content, &ids, |id| {
            (id == "id-zs").then_some("张三".to_string())
        });
        assert_eq!(t.len(), 1, "查不到昵称的 id 不该造出一个落点");
        assert_eq!(t[0].id, "id-zs");
        // 名字压根不在正文里 ⇒ 不分配 n（否则接收端会把 n=1 对到别的那段文字上）
        let t2 = build_mention_targets("正文里没有 at", &["id-zs".to_string()], |id| {
            (id == "id-zs").then_some("张三".to_string())
        });
        assert!(t2.is_empty());
    }

    #[test]
    fn gossip_plaintext_with_targets_roundtrips_and_old_shape_still_parses() {
        let targets = [MentionTarget {
            id: "id-zs".to_string(),
            name: "张三".to_string(),
            n: 1,
        }];
        let s = gossip_plaintext_with_targets(
            "text",
            "@张三 看一下",
            Some(&["id-zs".to_string()][..]),
            Some(&targets[..]),
            None,
            None,
        );
        let back = parse_gossip_plaintext(s.as_bytes());
        assert_eq!(back.mentions.as_deref(), Some(&["id-zs".to_string()][..]));
        assert_eq!(back.mention_targets.as_deref(), Some(&targets[..]));
        // 老形状（只有 mentions 数组、没有 mention_targets）⇒ 新字段是 None，呈现层退回按昵称
        let old = r#"{"kind":"text","content":"@张三","mentions":["id-zs"]}"#;
        let b2 = parse_gossip_plaintext(old.as_bytes());
        assert_eq!(b2.mentions.as_deref(), Some(&["id-zs".to_string()][..]));
        assert!(b2.mention_targets.is_none(), "缺键 = 不知道，不是空数组");
        // 三态不许压成两态：Some([]) 是"明确没 @ 任何人"，与 None 不同
        let none = r#"{"kind":"text","content":"hi","mentions":[]}"#;
        let b3 = parse_gossip_plaintext(none.as_bytes());
        assert_eq!(b3.mentions.as_deref(), Some(&[][..]));
        // 落点这个键**没带** ⇒ None（不是空数组）：呈现层按昵称兜底，但判定层仍吃上面那个 Some([])。
        // 显式写 `"mention_targets":[]` 才是"发送方权威地说：一个落点都没有"。
        assert!(b3.mention_targets.is_none(), "缺键 = 不知道");
        let b5 = parse_gossip_plaintext(
            r#"{"kind":"text","content":"hi","mentions":[],"mention_targets":[]}"#.as_bytes(),
        );
        assert_eq!(b5.mention_targets.as_deref(), Some(&[][..]));
        let b4 = parse_gossip_plaintext(r#"{"kind":"text","content":"hi"}"#.as_bytes());
        assert!(b4.mentions.is_none() && b4.mention_targets.is_none());
    }

    #[test]
    fn malformed_mention_targets_degrade_to_none_not_partial() {
        for raw in [
            r#"{"kind":"text","content":"@x","mentions":["a"],"mention_targets":"nope"}"#,
            r#"{"kind":"text","content":"@x","mentions":["a"],"mention_targets":[{"id":"a"}]}"#,
            r#"{"kind":"text","content":"@x","mentions":["a"],"mention_targets":[{"id":"","name":"x","n":1}]}"#,
            r#"{"kind":"text","content":"@x","mentions":["a"],"mention_targets":[{"id":"a","name":"x","n":0}]}"#,
        ] {
            let b = parse_gossip_plaintext(raw.as_bytes());
            assert!(
                b.mention_targets.is_none(),
                "半截/畸形落点必须整份判成不知道，而不是收下一半：{raw}"
            );
            assert_eq!(
                b.mentions.as_deref(),
                Some(&["a".to_string()][..]),
                "另一条腿不受牵连"
            );
        }
    }

    // ──────────────────────── 强提醒（第 1 阶段：身份 / 载荷 / 门控 / 受众）────────────────────────

    /// 发起载荷：缺 actors 时默认空名单（私聊语义）；target 空必须当场挡。
    #[test]
    fn remind_payload_parse_and_defaults() {
        let p = parse_remind_payload(r#"{"target":"m1"}"#).unwrap();
        assert_eq!(p.target, "m1");
        assert!(
            p.actors.is_empty(),
            "缺 actors 必须按空名单，不是缺字段报错"
        );

        let p = parse_remind_payload(r#"{"target":"m1","actors":["d2","d3"]}"#).unwrap();
        assert_eq!(p.actors, vec!["d2".to_string(), "d3".to_string()]);

        for bad in [
            r#"{}"#,
            r#"{"target":"  "}"#,
            r#"not json"#,
            r#"{"target":7}"#,
        ] {
            assert!(parse_remind_payload(bad).is_err(), "必须拒：{bad}");
        }
    }

    /// 「抖动」标记：`shake:true` 可解析；缺省 / 脏值按普通强提醒（false）；
    /// 且 **false 时序列化不出现 `shake` 键** —— 普通提醒（含群侧 Rust 自己造的那份）载荷逐字节不变。
    #[test]
    fn remind_payload_shake_flag_roundtrip() {
        let p = parse_remind_payload(r#"{"target":"m1","actors":[],"shake":true}"#).unwrap();
        assert!(p.shake, "shake:true 必须解析为 true");

        assert!(!parse_remind_payload(r#"{"target":"m1"}"#).unwrap().shake);
        assert!(
            parse_remind_payload(r#"{"target":"m1","shake":"yes"}"#).is_err(),
            "shake 非布尔必须拒（不静默吞成 true）"
        );

        let plain = serde_json::to_string(&RemindPayload {
            target: "m1".to_string(),
            actors: vec![],
            shake: false,
            nudge: false,
        })
        .unwrap();
        assert_eq!(
            plain, r#"{"target":"m1","actors":[]}"#,
            "普通提醒不许多出 shake 键"
        );

        let shook = serde_json::to_string(&RemindPayload {
            target: "m1".to_string(),
            actors: vec![],
            shake: true,
            nudge: false,
        })
        .unwrap();
        assert_eq!(shook, r#"{"target":"m1","actors":[],"shake":true}"#);
    }

    /// 确认载荷：stage 只收 alerted / confirmed 两档；target 空挡。
    #[test]
    fn remind_ack_payload_stage_is_validated() {
        let p = parse_remind_ack_payload(r#"{"target":"r1","stage":"confirmed"}"#).unwrap();
        assert_eq!(p.target, "r1");
        assert_eq!(p.stage, REMIND_STAGE_CONFIRMED);
        assert!(parse_remind_ack_payload(r#"{"target":"r1","stage":"alerted"}"#).is_ok());

        for bad in [
            r#"{"target":"r1"}"#,
            r#"{"target":"r1","stage":"done"}"#,
            r#"{"target":"","stage":"confirmed"}"#,
            r#"{"target":"r1","stage":3}"#,
        ] {
            assert!(parse_remind_ack_payload(bad).is_err(), "必须拒：{bad}");
        }
    }

    /// 发送词表：新变体的 as_str / from_wire_str 必须与线串一致。
    #[test]
    fn remind_msg_kind_mapping() {
        assert_eq!(MsgKind::Remind.as_str(), "remind");
        assert_eq!(MsgKind::RemindAck.as_str(), "remind_ack");
        assert_eq!(MsgKind::from_wire_str("remind"), MsgKind::Remind);
        assert_eq!(MsgKind::from_wire_str("remind_ack"), MsgKind::RemindAck);
    }

    /// 接收侧分类：两者都是 Silent —— 不进时间线、不计未读、不弹普通通知。
    #[test]
    fn remind_kinds_are_silent() {
        assert_eq!(kind_class_of("remind"), Some(KindClass::Silent));
        assert_eq!(kind_class_of("remind_ack"), Some(KindClass::Silent));
    }

    /// 1:1 门控：对端不声明能力位 ⇒ 不允许；声明 FLEX_DM_KIND ⇒ 放行。
    #[test]
    fn dm_gate_for_remind_kinds() {
        for k in ["remind", "remind_ack"] {
            assert_ne!(dm_required_features(k), 0, "{k} 必须受门控");
            assert!(!dm_allowed_by_features(k, 0), "零位图必须挡下 {k}");
            assert!(dm_allowed_by_features(k, CONTENT_FEATURE_FLEX_DM_KIND));
        }
    }

    /// 群受众校验：名单按"当前在册成员"劈成有效/无效两半，保持原顺序。
    #[test]
    fn remind_actor_partition_against_membership() {
        let actors = vec!["d1".to_string(), "ghost".to_string(), "d2".to_string()];
        let known: HashSet<String> = ["d1", "d2", "d3"].iter().map(|s| s.to_string()).collect();
        let (good, bad) = partition_remind_actors(&actors, &known);
        assert_eq!(good, vec!["d1", "d2"]);
        assert_eq!(bad, vec!["ghost"]);
    }

    /// P1-03 真续传 S1：新帧往返；旧端没有 `attempt` 的 Offer 必须继续可解析。
    #[test]
    fn group_file_resume_frame_and_attempt_compat() {
        let resume = Message::GroupFileResume {
            transfer_id: "t1".into(),
            group_id: "g1".into(),
            to_sender: "me".into(),
            received: 1234,
        };
        let json = serde_json::to_string(&resume).unwrap();
        assert!(
            json.contains("\"group_file_resume\""),
            "帧 tag 不对：{json}"
        );
        match serde_json::from_str::<Message>(&json).unwrap() {
            Message::GroupFileResume {
                transfer_id,
                group_id,
                to_sender,
                received,
            } => {
                assert_eq!(transfer_id, "t1");
                assert_eq!(group_id, "g1");
                assert_eq!(to_sender, "me");
                assert_eq!(received, 1234);
            }
            other => panic!("期望 GroupFileResume，实得 {other:?}"),
        }

        // 旧端发出的 Offer 没有 attempt 键 ⇒ 必须按 None 解析，不能拒收。
        let old_offer = serde_json::json!({
            "type": "group_file_offer",
            "transfer_id": "t1",
            "group_id": "g1",
            "sender_id": "peer",
            "name": "a.bin",
            "size": 10,
            "sha256": "x",
            "sealed_file_key": "k",
        });
        match serde_json::from_value::<Message>(old_offer).unwrap() {
            Message::GroupFileOffer { attempt, .. } => assert_eq!(attempt, None),
            other => panic!("期望 GroupFileOffer，实得 {other:?}"),
        }

        assert_ne!(
            content_features() & CONTENT_FEATURE_GROUP_FILE_RESUME,
            0,
            "本机必须声明群文件续传能力，否则对端永远不会等 GroupFileResume"
        );
    }

    #[test]
    fn sticker_flag_defaults_false_and_roundtrips_for_all_offers() {
        let legacy_file = serde_json::json!({
            "type": "file_offer", "transfer_id": "t", "from": "p", "name": "a.png",
            "size": 1, "sealed_file_key": "k", "file_sha256": "h"
        });
        match serde_json::from_value::<Message>(legacy_file).unwrap() {
            Message::FileOffer { sticker, .. } => assert!(!sticker),
            other => panic!("期望 FileOffer，实得 {other:?}"),
        }
        let legacy_relay = serde_json::json!({
            "type": "relay_file_offer", "transfer_id": "t", "from": "p", "to": "me",
            "name": "a.png", "size": 1, "total_chunks": 1, "chunk_size": 1,
            "sealed_file_key": "k", "file_sha256": "h"
        });
        match serde_json::from_value::<Message>(legacy_relay).unwrap() {
            Message::RelayFileOffer { sticker, .. } => assert!(!sticker),
            other => panic!("期望 RelayFileOffer，实得 {other:?}"),
        }
        let legacy_group = serde_json::json!({
            "type": "group_file_offer", "transfer_id": "t", "group_id": "g", "sender_id": "p",
            "name": "a.png", "size": 1, "sha256": "h", "sealed_file_key": "k"
        });
        match serde_json::from_value::<Message>(legacy_group).unwrap() {
            Message::GroupFileOffer { sticker, .. } => assert!(!sticker),
            other => panic!("期望 GroupFileOffer，实得 {other:?}"),
        }

        let offers = [
            Message::FileOffer {
                transfer_id: "t".into(),
                from: "p".into(),
                name: "a.png".into(),
                size: 1,
                sealed_file_key: "k".into(),
                file_sha256: "h".into(),
                from_seq: 0,
                from_bytes: 0,
                attempt: None,
                sticker: true,
                share_event_id: None,
            },
            Message::RelayFileOffer {
                transfer_id: "t".into(),
                from: "p".into(),
                to: "me".into(),
                name: "a.png".into(),
                size: 1,
                total_chunks: 1,
                chunk_size: 1,
                sealed_file_key: "k".into(),
                file_sha256: "h".into(),
                sticker: true,
                share_event_id: None,
            },
            Message::GroupFileOffer {
                transfer_id: "t".into(),
                group_id: "g".into(),
                sender_id: "p".into(),
                name: "a.png".into(),
                size: 1,
                sha256: "h".into(),
                sealed_file_key: "k".into(),
                scope: "chat".into(),
                todo_id: String::new(),
                attempt: None,
                sticker: true,
            },
        ];
        for offer in offers {
            let json = serde_json::to_string(&offer).unwrap();
            let back = serde_json::from_str::<Message>(&json).unwrap();
            match back {
                Message::FileOffer { sticker, .. }
                | Message::RelayFileOffer { sticker, .. }
                | Message::GroupFileOffer { sticker, .. } => assert!(sticker),
                other => panic!("期望文件 Offer，实得 {other:?}"),
            }
        }
    }

    #[test]
    fn recall_verdict_covers_author_conversation_and_window() {
        let now = 1_000_000;
        let author = RecallAuthority::Author;
        assert!(recall_verdict("me", "me", "text", "peer", "peer", now - 1, now, author).is_ok());
        assert!(
            recall_verdict("peer", "me", "text", "peer", "peer", now - 1, now, author).is_err(),
            "非作者必须拒绝"
        );
        assert!(
            recall_verdict("me", "me", "text", "other", "peer", now - 1, now, author).is_err(),
            "目标不属于该会话必须拒绝"
        );
        assert!(
            recall_verdict(
                "me",
                "me",
                "text",
                "peer",
                "peer",
                now - RECALL_WINDOW_MS,
                now,
                author
            )
            .is_ok(),
            "正好 5 分钟仍在窗口内"
        );
        assert!(
            recall_verdict(
                "me",
                "me",
                "text",
                "peer",
                "peer",
                now - RECALL_WINDOW_MS - 1,
                now,
                author
            )
            .is_err(),
            "超过 5 分钟必须拒绝"
        );
        assert!(
            recall_verdict("me", "me", "text", "peer", "peer", 0, now, author).is_ok(),
            "ts=0 的历史行只跳过时间判据，作者/会话仍是硬门槛"
        );
    }

    /// 撤回收**用户内容**：文本族 + 全部附件格式（2026-10-28 负责人口径：
    /// 「5 分钟内的消息必须能撤回，所有文件格式类型都要支持」）。
    ///
    /// 附件能撤回的**前提**是撤回前先把传输停掉（`cancel_transfer_for_recalled_message`）；
    /// 那条链若被拆掉，「气泡已撤回、字节照样在发」就回来了 —— 这是这条用例背后的真约束。
    /// 机器事件（pin / reaction / todo / announcement…）不是用户写的内容，仍然拒绝。
    #[test]
    fn recall_accepts_user_content_and_rejects_machine_events() {
        let now = 1_000_000;
        let author = RecallAuthority::Author;
        for kind in RECALLABLE_KINDS {
            assert!(
                recall_verdict("me", "me", kind, "peer", "peer", now - 1, now, author).is_ok(),
                "{kind} 是用户内容，必须能撤回"
            );
        }
        for kind in [
            "system",
            "pin",
            "reaction",
            "remind",
            "remind_ack",
            "todo",
            "todo_update",
            "announcement",
            "announcement_delete",
            "recall",
            "render",
        ] {
            let err = recall_verdict("me", "me", kind, "peer", "peer", now - 1, now, author)
                .expect_err("机器事件不支持撤回");
            assert!(
                err.contains("不支持撤回"),
                "拒绝文案要说明「不是用户内容」，实际：{err}"
            );
        }
        // 用切片比较而不是数组比较：数组比较在"加了一种"时是**编译错误**，
        // 于是变异注入得到的是编译红而不是断言红 —— 那种 Case 证明不了判据会失败。
        assert_eq!(
            RECALLABLE_KINDS.as_slice(),
            ["text", "code", "merge", "image", "file"].as_slice(),
            "白名单本身也是口径：改名/加一种都要同时改前端 src/utils/recall.ts"
        );
    }
    /// 群主特权那一档（负责人 2026-10-28：「群里群主可以随意撤回任何人的任何消息，不限制时间」）。
    /// 四条闸各自必须单独承重：作者、时限、类型分母、会话归属 —— 混在一起测就分不清
    /// 哪一条被拆掉了。
    #[test]
    fn recall_verdict_creator_branch_drops_author_and_window_only() {
        let now = 1_000_000;
        let owner = RecallAuthority::GroupCreator;
        assert!(
            recall_verdict(
                "peer",
                "me",
                "text",
                "group:g",
                "group:g",
                now - 10 * RECALL_WINDOW_MS,
                now,
                owner
            )
            .is_ok(),
            "群主档既不看作者也不看时间窗"
        );
        // 三张卡**不在分母里**（2026-10-28 review 抓到我把这条写成反的）：
        // 看板取数是 `messages WHERE kind IN (todo, todo_update)`、公告栏是
        // `kind IN (announcement, announcement_delete)`，库里没有独立的 todos / 公告表
        // ⇒ 撤掉那张卡 = 本体一起没了且不可恢复（墓碑是 G-Set），与负责人原话相反。
        for kind in ["announcement", "todo", "poll"] {
            let err = recall_verdict(
                "peer",
                "me",
                kind,
                "group:g",
                "group:g",
                now - 1,
                now,
                owner,
            )
            .expect_err("卡片没有独立真源，群主档也不许撤");
            assert!(
                err.contains("不在可撤的分母里"),
                "{kind} 的拒绝要说清真源，实际：{err}"
            );
        }
        // 静默行与系统提示不在分母里：撤它们要么会造成假同步（sys- id 各设备不同），
        // 要么会破坏墓碑集合。
        for kind in [
            "system",
            "pin",
            "reaction",
            "remind",
            "todo_update",
            "recall",
        ] {
            let err = recall_verdict(
                "peer",
                "me",
                kind,
                "group:g",
                "group:g",
                now - 1,
                now,
                owner,
            )
            .expect_err("静默行与系统提示不可撤");
            assert!(
                err.contains("不在可撤的分母里"),
                "{kind} 的拒绝要说出分母，实际：{err}"
            );
        }
        // 已撤回行：两档都拒，文案点名"墓碑"。
        for auth in [RecallAuthority::Author, RecallAuthority::GroupCreator] {
            let err = recall_verdict(
                "me",
                "me",
                "recalled",
                "group:g",
                "group:g",
                now - 1,
                now,
                auth,
            )
            .expect_err("已撤回行不能再次撤回");
            assert!(err.contains("墓碑"), "实际：{err}");
        }
        // 会话归属是两档共同的硬门槛。
        assert!(
            recall_verdict(
                "peer",
                "me",
                "text",
                "group:other",
                "group:g",
                now - 1,
                now,
                owner
            )
            .is_err(),
            "跨会话撤回必须拒绝 —— 这条洞只在群主特权出现后才致命"
        );
        // 两档**共用同一份分母**：群主档多的只有「不看作者、不看时限」两件事。
        // 曾有一份 `CREATOR_RECALLABLE_KINDS = 5 + 3 张卡`，它建立在「卡片有独立真源」这个
        // 假前提上（看板/公告栏的取数就是那批消息行）⇒ 删掉那份清单，顺带删掉
        // 「两处清单要互相对账」这一整类漂移。这里现读协议源钉它不再存在。
        let proto = include_str!("protocol.rs");
        assert!(
            !proto.contains("CREATOR_RECALLABLE_KINDS"),
            "协议里不该再有第二份可撤分母（撤卡 = 删本体，见上面的真源证据）"
        );
    }

    /// 接收侧授权矩阵（`gossip.rs` 用的就是这一份纯函数）。
    /// 它与发送端分开，是因为这里比的是**本机库里**那份 `groups.creator`：
    /// 发帧人自报"我是群主"不作数，而信封是 Ed25519 签的，`sender_id` 不可伪造。
    #[test]
    fn recall_receive_allowed_matrix() {
        assert!(
            recall_receive_allowed(
                Some(("me", "group:g", "text")),
                "me",
                "group:g",
                true,
                false,
                true
            ),
            "作者本人放行（今天的行为，不许因新判据而收窄）"
        );
        assert!(
            !recall_receive_allowed(
                Some(("x", "group:g", "text")),
                "me",
                "group:g",
                true,
                false,
                true
            ),
            "普通成员替别人撤回必须拒"
        );
        assert!(
            recall_receive_allowed(
                Some(("x", "group:g", "text")),
                "me",
                "group:g",
                true,
                true,
                true
            ),
            "本机记录里他是群主 ⇒ 放行"
        );
        assert!(
            !recall_receive_allowed(
                Some(("x", "group:g", "pin")),
                "me",
                "group:g",
                true,
                true,
                true
            ),
            "群主档不得借 recall 通道撤静默行"
        );
        // ★ 作者那一半同样要过分母（2026-10-28 review 抓到的第二个洞）：接收侧此前只判
        // "sender == 原作者"，而 `recalled` 是**可见**提示行 ⇒ 对自己发的 pin / recall / system
        // 行发一条撤回，会把静默行变成屏幕上多出来的一行并改掉会话预览。
        // 发送端 Author 档拦了、接收端不拦 = 老端或改过的前端可以绕过。
        for kind in [
            "pin",
            "reaction",
            "remind",
            "todo_update",
            "recall",
            "system",
            "todo",
        ] {
            assert!(
                !recall_receive_allowed(
                    Some(("me", "group:g", kind)),
                    "me",
                    "group:g",
                    true,
                    false,
                    true
                ),
                "作者本人也不该能撤 {kind}：它在分母之外，撤它的后果是凭空多一行可见提示"
            );
        }
        assert!(
            !recall_receive_allowed(
                Some(("x", "group:g", "recalled")),
                "me",
                "group:g",
                true,
                true,
                true
            ),
            "已撤回行不在分母里"
        );
        assert!(
            !recall_receive_allowed(
                Some(("me", "group:h", "text")),
                "me",
                "group:g",
                true,
                true,
                true
            ),
            "作者本人也不许跨会话撤回：conv_id 不同就是另一条会话的事"
        );
        assert!(
            !recall_receive_allowed(
                Some(("x", "group:h", "text")),
                "me",
                "group:g",
                true,
                true,
                true
            ),
            "跨会话对群主档同样必须拒（这条闸少了它，A 群群主能清 B 群别人的消息）"
        );
        // 目标还没落库：群按"发送者是成员"，单聊放行 —— 这是"先撤后到"的兜底，不能收紧。
        assert!(recall_receive_allowed(
            None, "me", "group:g", true, false, true
        ));
        assert!(!recall_receive_allowed(
            None, "me", "group:g", true, false, false
        ));
        assert!(recall_receive_allowed(
            None, "me", "peer-a", false, false, false
        ));
    }

    /// 群主撤回的能力位：声明它**只为了算那句提示**，不门控任何帧。
    #[test]
    fn creator_recall_bit_is_advertised_and_audience_keeps_two_states_apart() {
        assert_ne!(
            content_features() & CONTENT_FEATURE_CREATOR_RECALL,
            0,
            "本机必须声明认得群主撤回，否则别人算出来的提示会把我们算成旧版"
        );
        assert_eq!(
            kind_required_feature("recall"),
            None,
            "recall 不该进 kind 门控：帧本身所有版本都能解析，差别只在接收侧授权；\
             塞进门控会让每次撤回都弹一句『渲染退化』的错话"
        );

        let members: Vec<String> = ["a", "b", "c"].iter().map(|s| (*s).to_string()).collect();
        let (unsupported, unknown) = creator_recall_audience(
            |id| match id {
                "a" => Some(content_features()),
                "b" => Some(content_features() & !CONTENT_FEATURE_CREATOR_RECALL),
                _ => None,
            },
            &members,
            "me",
        );
        assert_eq!(
            unsupported,
            vec!["b".to_string()],
            "只有确知缺位的那位算 unsupported"
        );
        assert_eq!(
            unknown, 1,
            "离线 / 没交换过 Hello 的算 unknown，不许并进 unsupported"
        );

        let hint = creator_recall_hint(&["小李".to_string()], 3);
        assert!(
            hint.contains("不会消失") && hint.contains("另有 3 位"),
            "提示必须说清后果，实际：{hint}"
        );
        assert!(
            creator_recall_hint(&[], 0).is_empty(),
            "全员都认 ⇒ 一句都不该说"
        );
        let hint2 = creator_recall_hint(&[], 2);
        assert!(
            hint2.contains("版本未知") && !hint2.contains("版本较旧"),
            "只有 unknown 时不许编出『版本较旧』这句，实际：{hint2}"
        );
    }

    /// 撤回好友申请是一个**新增 GossipKind**，不是消息 `WIRE_KINDS` 里的一档：
    /// 老端在解析嵌套枚举时失败 ⇒ `decode_frame` 把它降级成 `Message::Unknown`（丢弃、不断链）。
    /// 本机必须声明能力位，发送侧才有依据门控。
    #[test]
    fn friend_withdraw_kinds_are_new_gossip_variants_and_the_bit_is_advertised() {
        assert_ne!(
            content_features() & CONTENT_FEATURE_FRIEND_WITHDRAW,
            0,
            "不声明这一位，发送侧永远学不到『可以发撤回帧』"
        );
        for (kind, wire) in [
            (GossipKind::FriendRequestWithdraw, "friend_request_withdraw"),
            (
                GossipKind::FriendRequestWithdrawAck,
                "friend_request_withdraw_ack",
            ),
        ] {
            assert_eq!(
                serde_json::to_string(&kind).unwrap(),
                format!("\"{wire}\""),
                "线格式必须固定，否则跨版本对不上"
            );
            assert_ne!(
                content_features() & CONTENT_FEATURE_FRIEND_WITHDRAW,
                0,
                "本机得先认识它，才可能处理"
            );
        }
        // 显式钉住：它**不是**消息 kind，别被塞进 WIRE_KINDS 当伪消息。
        assert!(
            !WIRE_KINDS
                .iter()
                .any(|(name, _)| *name == "friend_request_withdraw"),
            "撤回帧属于 GossipKind，不属于消息 WIRE_KINDS"
        );
    }

    // ---------------- 渲染切换 / 代码语言（lang） ----------------
    // 语义：None = 未指定（接收端按内容自动识别，旧行为）；Some = 发送方显式指定。

    #[test]
    fn normalize_render_lang_is_lenient_and_never_panics() {
        // trim + lowercase，允许 [a-z0-9+#._-]
        assert_eq!(
            normalize_render_lang(Some(" Rust ")).as_deref(),
            Some("rust")
        );
        assert_eq!(
            normalize_render_lang(Some("TypeScript")).as_deref(),
            Some("typescript")
        );
        assert_eq!(normalize_render_lang(Some("c++")).as_deref(), Some("c++"));
        assert_eq!(
            normalize_render_lang(Some("plaintext")).as_deref(),
            Some("plaintext")
        );
        // 空 / 缺省 ⇒ None
        assert_eq!(normalize_render_lang(None), None);
        assert_eq!(normalize_render_lang(Some("")), None);
        assert_eq!(normalize_render_lang(Some("   ")), None);
        // 非法字符 / 非 ASCII / 超长 ⇒ None（不 panic）
        assert_eq!(normalize_render_lang(Some("rust lang")), None);
        assert_eq!(normalize_render_lang(Some("中文")), None);
        assert_eq!(normalize_render_lang(Some("ru\nst")), None);
        // 首尾空白会被 trim 掉 ⇒ "rust\n" 归一成 rust（不是非法）
        assert_eq!(
            normalize_render_lang(Some("rust\n")).as_deref(),
            Some("rust")
        );
        assert_eq!(normalize_render_lang(Some(&"a".repeat(33))), None);
        // 边界：32 个字符合法
        let max = "a".repeat(32);
        assert_eq!(normalize_render_lang(Some(&max)), Some(max));
    }

    #[test]
    fn render_payload_lang_is_optional_and_normalized() {
        let p = parse_render_payload(r#"{"target":"m1","mode":"code"}"#).unwrap();
        assert!(p.lang.is_none(), "缺键 ⇒ None（旧载荷）");
        let p = parse_render_payload(r#"{"target":"m1","mode":"code","lang":"  RUST "}"#).unwrap();
        assert_eq!(p.lang.as_deref(), Some("rust"));
        // 非法 / null 都退化成 None，不得让整条 render 事件解析失败。
        let p = parse_render_payload(r#"{"target":"m1","mode":"code","lang":"a b"}"#).unwrap();
        assert!(p.lang.is_none());
        let p = parse_render_payload(r#"{"target":"m1","mode":"code","lang":null}"#).unwrap();
        assert!(p.lang.is_none());
        // None 不序列化：发出去的 JSON 与旧版本逐字节同形。
        let none = serde_json::to_string(&RenderPayload {
            target: "m1".to_string(),
            mode: "code".to_string(),
            lang: None,
        })
        .unwrap();
        assert!(!none.contains("\"lang\""));
        let some = serde_json::to_string(&RenderPayload {
            target: "m1".to_string(),
            mode: "code".to_string(),
            lang: Some("rust".to_string()),
        })
        .unwrap();
        assert!(some.contains("\"lang\":\"rust\""));
        assert_eq!(
            parse_render_payload(&some).unwrap().lang.as_deref(),
            Some("rust")
        );
    }

    #[test]
    fn gossip_plaintext_carries_lang_only_when_some() {
        let pt =
            gossip_plaintext_with_targets("code", "fn main(){}", None, None, Some("rust"), None);
        let v: serde_json::Value = serde_json::from_str(&pt).unwrap();
        assert_eq!(v["lang"], "rust");
        assert_eq!(
            parse_gossip_plaintext(pt.as_bytes()).lang.as_deref(),
            Some("rust")
        );

        // None ⇒ 键不存在（老语义：接收端按内容自动识别）。
        let old = gossip_plaintext("code", "fn main(){}", None);
        assert!(!old.contains("\"lang\""));
        assert!(parse_gossip_plaintext(old.as_bytes()).lang.is_none());

        // 对端写了个脏值：宽松归一化成 None，不 panic、不中断整条消息。
        let dirty = parse_gossip_plaintext(br#"{"kind":"code","content":"x","lang":" Ru st "}"#);
        assert!(dirty.lang.is_none());
        assert_eq!(dirty.kind, "code");
    }

    #[test]
    fn chat_message_lang_is_optional_and_backward_compatible() {
        // 旧载荷没有 lang ⇒ 解析成功且 lang=None。
        let old = r#"{"type":"chat_message","msg_id":"m","from":"a","to":"b","kind":"text","content":"hi","ts":1,"seq":1}"#;
        match serde_json::from_str::<Message>(old).expect("旧载荷必须仍可解析") {
            Message::ChatMessage { lang, .. } => assert!(lang.is_none()),
            other => panic!("旧载荷解析成了 {other:?}"),
        }
        // 新载荷带 lang 能被读回。
        let new = r#"{"type":"chat_message","msg_id":"m","from":"a","to":"b","kind":"code","content":"x","ts":1,"seq":1,"lang":"rust"}"#;
        match serde_json::from_str::<Message>(new).expect("新载荷必须可解析") {
            Message::ChatMessage { lang, .. } => assert_eq!(lang.as_deref(), Some("rust")),
            other => panic!("新载荷解析成了 {other:?}"),
        }
        // None 不序列化：线上帧与旧版本同形。
        let msg = Message::ChatMessage {
            msg_id: "m".into(),
            from: "a".into(),
            to: "b".into(),
            kind: "text".into(),
            content: "hi".into(),
            ts: 1,
            seq: 1,
            lang: None,
            delivery_origin: None,
        };
        assert!(!serde_json::to_string(&msg).unwrap().contains("\"lang\""));
    }

    /// 关联时间只认真实的 `YYYY-MM-DD` 日历日：闰年合法、02-30/13 月/带时分一律拒收。
    #[test]
    fn todo_related_on_accepts_real_calendar_days_only() {
        for ok in [
            "2026-11-04",
            "2024-02-29",
            "2000-02-29",
            "2026-12-31",
            "2026-01-01",
        ] {
            assert!(todo_related_on_is_valid(ok), "{ok} 应合法");
        }
        for bad in [
            "",
            "2026-2-4",
            "2026/11/04",
            "2026-11-04 00:00",
            "2026-11-04T00:00:00Z",
            "2023-02-29",
            "2026-02-30",
            "2026-13-01",
            "2026-00-10",
            "2026-11-00",
            "0000-01-01",
            "abcd-ef-gh",
        ] {
            assert!(!todo_related_on_is_valid(bad), "{bad} 应不合法");
        }
    }

    /// 旧库/旧载荷没有这一格时必须读成 `None`，不是报错 —— 这是"旧库升级后新字段为空"的契约。
    #[test]
    fn old_todo_payload_without_related_on_parses_to_none() {
        let old = r#"{"todo_id":"t","title":"x","assignees":["a"],"status":"todo","creator":"a","deleted":false,"description":"","images":[],"archived":false,"number":1,"priority":"normal","category":"task","custom_category":"","custom_icon":""}"#;
        let p: TodoPayload = serde_json::from_str(old).expect("旧载荷必须可解析");
        assert!(p.related_on.is_none());
    }

    /// ADR-0026：旧载荷没有责任模型五格时必须读成“旧版空值”，不是报错。
    ///
    /// 这是“旧任务不迁移、老客户端写回也不炸”的第一道契约：`serde(default)` 的缺省
    /// 在读取端只是“没说”，真正的沿用由 `latest_todo_def` / 前端 carry 负责。
    #[test]
    fn old_todo_payload_without_responsibility_fields_parses_to_legacy_defaults() {
        let old = r#"{"todo_id":"t","title":"x","assignees":["a"],"status":"todo","creator":"a","deleted":false,"description":"","images":[],"archived":false,"number":1,"priority":"normal","category":"task","custom_category":"","custom_icon":""}"#;
        let p: TodoPayload = serde_json::from_str(old).expect("旧载荷必须可解析");
        assert!(p.owner_id.is_none(), "旧载荷没有主负责人 ⇒ None");
        assert!(p.reviewer_ids.is_empty(), "旧载荷没有验收人 ⇒ 空数组");
        assert!(p.due_at.is_none(), "旧载荷没有截止日 ⇒ None");
        assert_eq!(p.model, "", "旧载荷没有责任模型 ⇒ 空串（旧版）");
        assert!(p.event.is_none(), "旧载荷没有事件 ⇒ None");
    }

    /// ADR-0026 §3/§5：责任模型、动作、事件、原因长度、截止日这几张表的边界。
    #[test]
    fn todo_responsibility_validators_reject_unknown_values() {
        assert!(todo_model_is_valid(""));
        assert!(todo_model_is_valid(TODO_MODEL_V2));
        for bad in ["v1", "v3", "V2", "2"] {
            assert!(!todo_model_is_valid(bad), "{bad} 不应是合法责任模型");
        }

        for ok in TODO_ACTIONS {
            assert!(todo_action_is_valid(ok), "{ok} 应合法");
        }
        for bad in ["", "archive", "restore", "TAKE", "take "] {
            assert!(!todo_action_is_valid(bad), "{bad} 不应是合法动作");
        }

        for ok in TODO_EVENT_TYPES {
            assert!(todo_event_type_is_valid(ok), "{ok} 应合法");
        }
        for bad in ["", "created", "review", "TAKEN"] {
            assert!(!todo_event_type_is_valid(bad), "{bad} 不应是合法事件");
        }

        assert!(todo_due_at_is_valid("2026-12-31"));
        for bad in ["2026-02-30", "2026-12-31T00:00:00Z", ""] {
            assert!(!todo_due_at_is_valid(bad), "{bad} 不应是合法截止日");
        }

        assert!(todo_note_is_valid(""));
        assert!(todo_note_is_valid(&"字".repeat(MAX_TODO_NOTE_LEN)));
        assert!(!todo_note_is_valid(&"字".repeat(MAX_TODO_NOTE_LEN + 1)));
    }

    /// 新责任字段必须能原样往返：事件上下文/验收人/截止日不会被 serde 静默吃掉。
    #[test]
    fn responsibility_fields_round_trip() {
        let mut p = TodoPayload {
            todo_id: "t".into(),
            title: "x".into(),
            assignees: vec!["a".into()],
            status: "doing".into(),
            creator: "a".into(),
            model: TODO_MODEL_V2.into(),
            owner_id: Some("a".into()),
            reviewer_ids: vec!["b".into()],
            due_at: Some("2026-12-31".into()),
            event: Some(TodoEventCtx {
                action_id: "act-1".into(),
                event_type: "review_requested".into(),
                note: String::new(),
                prev_owner_id: Some("a".into()),
                prev_assignees: vec!["a".into()],
                prev_reviewer_ids: vec![],
            }),
            ..Default::default()
        };
        let back: TodoPayload =
            serde_json::from_str(&serde_json::to_string(&p).unwrap()).expect("必须可解析");
        assert_eq!(back.owner_id.as_deref(), Some("a"));
        assert_eq!(back.reviewer_ids, vec!["b".to_string()]);
        assert_eq!(back.due_at.as_deref(), Some("2026-12-31"));
        assert_eq!(back.model, TODO_MODEL_V2);
        let ev = back.event.expect("事件不许在往返里丢掉");
        assert_eq!(ev.action_id, "act-1");
        assert_eq!(ev.event_type, "review_requested");
        assert_eq!(ev.prev_owner_id.as_deref(), Some("a"));
        // 旧版/默认值不得因为一次往返就变成“说过”的字段：序列化仍保留 null/空数组形态。
        p.owner_id = None;
        p.reviewer_ids.clear();
        p.due_at = None;
        let text = serde_json::to_string(&p).unwrap();
        assert!(
            text.contains("\"owner_id\":null"),
            "显式清空要能表达成 null"
        );
        assert!(
            text.contains("\"reviewer_ids\":[]"),
            "显式清空要能表达成空数组"
        );
    }

    // ---------------- 机器人代发标记（2026-12-03：两端看到的一样） ----------------
    //
    // 为什么这组判据在协议层：标记的**形状**必须只有一处定义（`bot_marker` /
    // `parse_bot_marker`），而前端那份解析（`utils/botMarker.ts`）要跟它一字不差。
    // 形状一旦漂，症状是"群里其他人看到的是主人发的"——而且**静默**：
    // 编译不过、测试不红，只是界面上的身份错了。

    #[test]
    fn bot_marker_round_trips_with_name_and_markdown() {
        let bot = BotMark {
            id: "b1".into(),
            name: "日报机器人".into(),
            md: false,
        };
        let marker = bot_marker(&bot, "evt-1");
        assert!(marker.starts_with("bot:b1#evt-1"), "标记形状不对：{marker}");
        let back = parse_bot_marker(&marker).expect("标记必须能解析回来");
        assert_eq!(back, bot, "标记往返后变了样");
    }

    #[test]
    fn bot_marker_carries_names_with_hashes_and_cjk() {
        let bot = BotMark {
            id: "b2".into(),
            name: "推送 #1 号 ✅".into(),
            md: true,
        };
        let marker = bot_marker(&bot, "evt-2");
        assert!(
            marker.starts_with("bot-md:b2#evt-2"),
            "markdown 标记前缀不对：{marker}"
        );
        let back = parse_bot_marker(&marker).expect("标记必须能解析回来");
        assert_eq!(back.name, "推送 #1 号 ✅", "昵称里的 # 会把分段判据弄坏");
        assert!(back.md, "markdown 标记丢了");
    }

    #[test]
    fn old_bot_marker_without_name_segment_still_parses() {
        // 2026-11-18 之前发出去的消息：只有 `bot:<id>#<event>`，没有名字段。
        let back = parse_bot_marker("bot:b3#evt-3").expect("老标记必须仍能解析");
        assert_eq!(back.id, "b3");
        assert_eq!(back.name, "", "老标记没有名字，不许编一个出来");
        assert!(!back.md);
    }

    #[test]
    fn non_bot_local_id_is_not_a_bot_marker() {
        // 普通消息的 local_id 是 UUID，不可能以 `bot:` 开头 ⇒ 不许误判。
        assert!(parse_bot_marker("550e8400-e29b-41d4-a716-446655440000").is_none());
        assert!(parse_bot_marker("").is_none());
        assert!(parse_bot_marker("bot:").is_none(), "空 id 不算一个机器人");
    }

    #[test]
    fn plaintext_carries_bot_only_when_some() {
        let plain = gossip_plaintext_with_targets("text", "hi", None, None, None, None);
        assert!(
            parse_gossip_plaintext(plain.as_bytes()).bot.is_none(),
            "没有机器人时明文里不许出现 bot 键（老对端要能当普通消息处理）"
        );
        let bot = BotMark {
            id: "b4".into(),
            name: "日报".into(),
            md: true,
        };
        let marked = gossip_plaintext_with_targets("text", "hi", None, None, None, Some(&bot));
        let back = parse_gossip_plaintext(marked.as_bytes());
        assert_eq!(back.bot, Some(bot), "机器人标记没能过线");
    }

    #[test]
    fn bot_mark_from_value_rejects_broken_shapes() {
        let v = serde_json::json!({ "id": "", "name": "x" });
        assert!(
            bot_mark_from_value(Some(&v)).is_none(),
            "空 id 不许当成机器人"
        );
        let v = serde_json::json!({ "not_id": 1 });
        assert!(
            bot_mark_from_value(Some(&v)).is_none(),
            "缺 id 不许当成机器人"
        );
        assert!(bot_mark_from_value(None).is_none());
    }

    /// B5：来源位（live/replay）经独立 origin_sig 认证；缺省不当 live、篡改/伪造不认；
    /// 改写来源位（outbox 补发）不改 message_id / 旧 sender_sig。
    #[test]
    fn b5_envelope_delivery_origin_is_authenticated() {
        let id = Identity::generate();
        let mut e = env();
        e.sender_id = "dev-a".into();
        e.sender_ed25519 = id.ed25519_public_b64();
        assert_eq!(e.verified_delivery_origin(), None, "缺省不许推断为 live");
        assert_eq!(e.trusted_delivery_label(), None);

        e.set_delivery_origin(&id, DeliveryOrigin::Live);
        assert_eq!(e.verified_delivery_origin(), Some(DeliveryOrigin::Live));
        assert_eq!(e.trusted_delivery_label(), Some("live"));

        // outbox 补发：改写为 replay，message_id 与旧 sender_sig 不变，新 origin_sig 可验。
        let (mid, sig) = (e.message_id.clone(), e.sender_sig.clone());
        e.set_delivery_origin(&id, DeliveryOrigin::Replay);
        assert_eq!(e.message_id, mid, "改写来源位不得改变 message_id");
        assert_eq!(
            e.sender_sig, sig,
            "旧签名材料不含来源位，sender_sig 必须不变"
        );
        assert_eq!(e.trusted_delivery_label(), Some("backfill"));

        // 篡改来源位：origin_sig 验不过 ⇒ 不信任（回退 None，不当 live）
        let mut tampered = e.clone();
        tampered.delivery_origin = Some(DeliveryOrigin::Live);
        assert_eq!(tampered.verified_delivery_origin(), None);
        // 他人私钥签的 origin_sig 不认
        let other = Identity::generate();
        let mut forged = env();
        forged.sender_id = "dev-a".into();
        forged.sender_ed25519 = id.ed25519_public_b64();
        forged.set_delivery_origin(&other, DeliveryOrigin::Live);
        assert_eq!(forged.verified_delivery_origin(), None);
    }

    /// B5：线上兼容证据 —— 旧 ChatMessage/信封 JSON 可解析（缺省 None）；新字段不破坏旧端
    /// 反序列化（旧端镜像结构忽略未知键）；None 不写键（旧端帧同形）。
    #[test]
    fn b5_delivery_origin_wire_serde_and_legacy_compat() {
        let old_json = r#"{"type":"chat_message","msg_id":"m","from":"a","to":"b","kind":"text","content":"hi","ts":1,"seq":1}"#;
        match serde_json::from_str::<Message>(old_json).unwrap() {
            Message::ChatMessage {
                delivery_origin, ..
            } => {
                assert_eq!(delivery_origin, None, "旧帧缺省不得推断为 live")
            }
            other => panic!("旧帧解析类型变了：{other:?}"),
        }
        let new_json = r#"{"type":"chat_message","msg_id":"m","from":"a","to":"b","kind":"text","content":"hi","ts":1,"seq":1,"delivery_origin":"replay"}"#;
        match serde_json::from_str::<Message>(new_json).unwrap() {
            Message::ChatMessage {
                delivery_origin, ..
            } => {
                assert_eq!(delivery_origin, Some(DeliveryOrigin::Replay))
            }
            other => panic!("新帧解析类型变了：{other:?}"),
        }
        #[derive(Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        enum LegacyMessage {
            ChatMessage { msg_id: String },
        }
        match serde_json::from_str::<LegacyMessage>(new_json).expect("旧端须忽略未知字段")
        {
            LegacyMessage::ChatMessage { msg_id } => assert_eq!(msg_id, "m"),
        }
        // 信封：旧 JSON（无来源键/中继补递键）可解析为 None；None 时序列化不出现新键。
        let old_env = env();
        let mut v = serde_json::to_value(&old_env).unwrap();
        let obj = v.as_object_mut().unwrap();
        obj.remove("delivery_origin");
        obj.remove("origin_sig");
        obj.remove("relay_replay");
        let back: GossipEnvelope = serde_json::from_value(v).expect("旧信封 JSON 必须可解析");
        assert_eq!(back.delivery_origin, None);
        assert_eq!(back.verified_delivery_origin(), None);
        assert_eq!(back.relay_replay, None);
        assert!(!back.verified_relay_replay_by("dev-b", "ek"));
        let out = serde_json::to_string(&back).unwrap();
        assert!(
            !out.contains("delivery_origin")
                && !out.contains("origin_sig")
                && !out.contains("relay_replay"),
            "缺省不得写新键"
        );
        // 旧端镜像结构（无新字段）仍可解析带 relay_replay 的新信封（未知键被忽略）。
        let mut new_v = serde_json::to_value(&old_env).unwrap();
        let new_obj = new_v.as_object_mut().unwrap();
        new_obj.insert(
            "relay_replay".into(),
            serde_json::json!({ "relay_id": "dev-b", "sig": "c2ln" }),
        );
        #[derive(Deserialize)]
        struct LegacyEnvelope {
            message_id: String,
            sender_id: String,
        }
        let legacy: LegacyEnvelope =
            serde_json::from_value(new_v).expect("旧端须忽略未知 relay_replay 字段");
        assert_eq!(legacy.sender_id, old_env.sender_id);
        assert_eq!(legacy.message_id, old_env.message_id);
    }

    /// B5 目标二：中继缓存补递证明的签名绑定（message_id + 原发送方 + 签名者 + replay）、
    /// 必须由当前已认证链路对端验证；来源判定优先级与无效证明的兼容回退。
    #[test]
    fn b5_relay_replay_is_link_peer_bound_and_classifies_origins() {
        let sender = Identity::generate();
        let relay_b = Identity::generate();
        let relay_c = Identity::generate();
        let attacker = Identity::generate();

        let mut e = GossipEnvelope {
            message_id: String::new(),
            sender_id: "dev-a".into(),
            nonce: "nonce-b5-relay".into(),
            sender_pubkey: sender.x25519_public_b64(),
            sender_ed25519: sender.ed25519_public_b64(),
            sender_sig: String::new(),
            ttl: 5,
            kind: crate::protocol::GossipKind::Group,
            group_id: Some("g1".into()),
            group_name: None,
            group_creator: None,
            group_members: vec!["dev-a".into(), "dev-b".into(), "dev-c".into()],
            payload: "ciphertext".into(),
            ts: 1,
            seq: 1,
            encrypted: true,
            target: None,
            delivery_origin: None,
            origin_sig: None,
            relay_replay: None,
            group_reseal: None,
        };
        e.compute_message_id();
        e.sender_sig = sender.sign_b64(&e.signing_bytes());

        // 1) live 首次投递：发送方 live 签名有效、无中继补递证明 ⇒ live。
        e.set_delivery_origin(&sender, crate::protocol::DeliveryOrigin::Live);
        assert_eq!(
            e.verified_delivery_origin(),
            Some(crate::protocol::DeliveryOrigin::Live)
        );
        assert_eq!(e.trusted_delivery_label_with_relay(false), Some("live"));

        // 2) 中继缓存补递：B 签中继证明；即使发送方原标 live，也优先判 backfill。
        e.set_relay_replay(&relay_b, "dev-b");
        assert!(e.verified_relay_replay_by("dev-b", &relay_b.ed25519_public_b64()));
        assert_eq!(e.trusted_delivery_label_with_relay(true), Some("backfill"));

        // 3) 冒充其他链路身份：链路对端是 C 时用 C 公钥验 B 的证明失败；
        //    把 relay_id 改成 C 但签名仍是 B 的也失败。
        assert!(!e.verified_relay_replay_by("dev-c", &relay_c.ed25519_public_b64()));
        let mut claimed_c = e.clone();
        claimed_c.relay_replay.as_mut().unwrap().relay_id = "dev-c".into();
        assert!(!claimed_c.verified_relay_replay_by("dev-c", &relay_c.ed25519_public_b64()));
        // 签名者不是 B（攻击者私钥）⇒ 拒绝。
        let mut forged = e.clone();
        forged.set_relay_replay(&attacker, "dev-b");
        assert!(!forged.verified_relay_replay_by("dev-b", &relay_b.ed25519_public_b64()));
        // 4) 错误签名（篡改签名字节）⇒ 拒绝。
        let mut bad_sig = e.clone();
        let mut sig = bad_sig.relay_replay.as_ref().unwrap().sig.clone();
        sig.push('A');
        bad_sig.relay_replay.as_mut().unwrap().sig = sig;
        assert!(!bad_sig.verified_relay_replay_by("dev-b", &relay_b.ed25519_public_b64()));
        // 5) 篡改绑定字段（message_id 被替换）⇒ 证明失效。
        let mut moved = e.clone();
        moved.message_id.push('x');
        assert!(!moved.verified_relay_replay_by("dev-b", &relay_b.ed25519_public_b64()));
        // 篡改发送方身份（sender_id）⇒ 证明失效。
        let mut moved_sender = e.clone();
        moved_sender.sender_id = "dev-other".into();
        assert!(!moved_sender.verified_relay_replay_by("dev-b", &relay_b.ed25519_public_b64()));
        // 6) 无效证明不丢消息/不拆链：忽略该证明，仍按发送方有效来源判定；
        //    无发送方来源 + 无效证明 ⇒ None（沿旧时间窗）。
        assert_eq!(
            bad_sig.trusted_delivery_label_with_relay(false),
            Some("live")
        );
        let mut no_origin = e.clone();
        no_origin.delivery_origin = None;
        no_origin.origin_sig = None;
        assert_eq!(no_origin.trusted_delivery_label_with_relay(false), None);

        // 7) 有效发送方 replay 标记（无中继证明）⇒ backfill。
        e.set_delivery_origin(&sender, crate::protocol::DeliveryOrigin::Replay);
        assert_eq!(
            e.verified_delivery_origin(),
            Some(crate::protocol::DeliveryOrigin::Replay)
        );
        assert_eq!(e.trusted_delivery_label_with_relay(false), Some("backfill"));

        // 8) 多跳传播 replay 状态：B 补递证明在 C 处验过；C 转发时用自身身份重签，
        //    D（链路对端 C）可验 C 的证明；未重签的旧 B 证明对 C 这条链路不再成立。
        e.set_delivery_origin(&sender, crate::protocol::DeliveryOrigin::Live);
        let mut hop_c = e.clone();
        hop_c.set_relay_replay(&relay_c, "dev-c");
        assert!(hop_c.verified_relay_replay_by("dev-c", &relay_c.ed25519_public_b64()));
        assert!(!hop_c.verified_relay_replay_by("dev-b", &relay_b.ed25519_public_b64()));
        assert_eq!(
            hop_c.trusted_delivery_label_with_relay(true),
            Some("backfill")
        );
        // 未由 C 重签、原样保留 B 证明时，D 以链路对端 C 验证会失败（必须逐跳重签，不允许冒充）。
        let stale_proof = e.clone();
        assert!(stale_proof.verified_relay_replay_by("dev-b", &relay_b.ed25519_public_b64()));
        assert!(!stale_proof.verified_relay_replay_by("dev-c", &relay_c.ed25519_public_b64()));
    }

    /// B5 目标二：中继补递证明不改变发送方身份签名/message_id（旧端验签与去重键不变），
    /// 改写中继证明后同一 message_id 在传播层仍只消费一次（不重复通知）。
    #[test]
    fn b5_relay_replay_preserves_sender_signature_and_dedups() {
        let sender = Identity::generate();
        let relay_b = Identity::generate();
        let relay_c = Identity::generate();
        let mut e = GossipEnvelope {
            message_id: String::new(),
            sender_id: "dev-a".into(),
            nonce: "nonce-b5-dedup".into(),
            sender_pubkey: sender.x25519_public_b64(),
            sender_ed25519: sender.ed25519_public_b64(),
            sender_sig: String::new(),
            ttl: 5,
            kind: crate::protocol::GossipKind::Group,
            group_id: Some("g1".into()),
            group_name: None,
            group_creator: None,
            group_members: vec!["dev-a".into(), "dev-b".into(), "dev-c".into()],
            payload: "ciphertext-2".into(),
            ts: 2,
            seq: 2,
            encrypted: true,
            target: None,
            delivery_origin: None,
            origin_sig: None,
            relay_replay: None,
            group_reseal: None,
        };
        e.compute_message_id();
        e.sender_sig = sender.sign_b64(&e.signing_bytes());
        e.set_delivery_origin(&sender, crate::protocol::DeliveryOrigin::Live);
        let (mid, ssig, osig, origin) = (
            e.message_id.clone(),
            e.sender_sig.clone(),
            e.origin_sig.clone(),
            e.delivery_origin,
        );
        e.set_relay_replay(&relay_b, "dev-b");
        assert_eq!(e.message_id, mid, "中继补递证明不得改 message_id");
        assert_eq!(e.sender_sig, ssig, "不得改发送方旧签名");
        assert_eq!(e.origin_sig, osig, "不得改发送方来源位签名");
        assert_eq!(e.delivery_origin, origin, "不得覆盖发送方来源位");
        let mut hop = e.clone();
        hop.set_relay_replay(&relay_c, "dev-c");
        assert_eq!(hop.message_id, mid);
        assert_eq!(hop.sender_sig, ssig);

        // 同一 message_id 经过中继改写后仍是同一业务身份 ⇒ 传播层去重只放一次（不重复通知）。
        let mut engine = crate::gossip_engine::GossipEngine::new(100, 10, 4, 6);
        assert!(engine.is_new(&e.message_id), "首次到达");
        assert!(
            !engine.is_new(&hop.message_id),
            "带另一中继证明的同消息必须判重，不重复通知"
        );
    }
}
