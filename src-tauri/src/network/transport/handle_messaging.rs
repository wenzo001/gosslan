// 职责边界：`handle_message` 的「消息与送达回执」分支组 —— 只处理 `ChatStyle`、`ChatMessage`、`Ack`、`ReadReceipt` 这些变体；不做路由、不起新连接，落库/发送都在各自臂体里（与原函数逐字相同）。
// 为什么单独一册：`handle_message` 原来 1,540 行 / 38 个臂挤在一个函数里。已用 AST 现量过
//   **match 之前没有裸 let 绑定、分支之间不共享局部量** ⇒ 按消息族拆出去是机械搬家而不是改控制流，
//   依据与量法见 docs/large-file-split-plan.md §5.1。
// 恒等判据（每族都跑同一套）：`cargo test --features bluetooth --lib -- --list` 用例名差集 0 行、
//   `verify-guards.py --list` 每条锚点仍恰好命中一次、clippy `-D warnings`、`cargo fmt --check`。
// 为什么并成一族：这 4 个变体是同一条送达链的四段——落库（ChatMessage）、对端确认（Ack 清 outbox）、已读（ReadReceipt 只推游标不改摘要）、
//   气泡样式（ChatStyle）。它们在 handle_message 里隔着两百多行，而 INV-006/007 的钉法要求
//   「落库 → 回执 → 乐观清零」三段一起读才看得出谁点谁。

/// 这条样式更新能不能进表（纯函数）：已知 peer 永远可更新，新 peer 在满员时拒。
pub(crate) fn peer_style_admitted(already_known: bool, current_len: usize) -> bool {
    already_known || current_len < MAX_PEER_STYLES
}

/// 对端样式的单条上限（2026-10-29 审计 SEC-04）：正常样式 JSON 只有几百字节，
/// 8 KiB 足够放下配色/字体/圆角那一套，而它由对端可控。
const MAX_PEER_STYLE_BYTES: usize = 8 * 1024;
/// `chat_peer_styles` 最多记多少个对端（同一份审计）：这张表是"整表重写"的，
/// 无上限时既涨库也涨写放大。256 远大于真实联系人规模，又足够挡住刷表。
const MAX_PEER_STYLES: usize = 256;

async fn handle_messaging_arm(state: &Arc<AppState>, peer_id: &str, msg: Message) {
    // 这层 match 与原函数里的同一层（臂仍是 8 格缩进 ⇒ 逐字未改）。
    // `_ => {}` 不是吞消息：调用方只在命中本族变体时才把 msg 交进来。
    match msg {
        Message::ChatStyle { from, to, style } => {
            if from == state.device_id {
                return;
            }
            // **必须绑定链路对端**（2026-10-29 审计 SEC-04）：只判 `from != 自己` 的话，
            // 任何人连上来都能替**别人**写样式（`from` 是自报字段）⇒ 冒充好友的配色，
            // 而 `chat_peer_styles` 是按 device_id 存的持久表。与 `ChatMessage` 同一口径。
            // 留痕（2026-10-29 发版前 review：这一族里只有这一格是静默 return，而同批的
            // `CHAT_STYLE_TOO_LARGE` / `PEERS_TABLE_FULL` 都有具名码 —— 冒充尝试恰好是最该看得见的那类）。
            if from != peer_id {
                state.logger.warn(
                    "style",
                    format!("code=CHAT_STYLE_FROM_MISMATCH from={from} link={peer_id}（自报字段不等于链路对端，已丢弃）"),
                );
                return;
            }
            if let Some(t) = &to {
                if t != &state.device_id {
                    return; // 定向给别人，忽略
                }
            }
            // 载荷有界（同一轮的 SEC-04 另一半）：样式是一小段 JSON（配色/字体/尺寸），
            // 正常几百字节；无上限时每次 announce 都能把它撑大，而写回是**整表重写** ⇒
            // 库与写放大一起涨。
            if style.len() > MAX_PEER_STYLE_BYTES {
                state.logger.warn(
                    "style",
                    format!(
                        "code=CHAT_STYLE_TOO_LARGE peer={from} bytes={}（上限 {MAX_PEER_STYLE_BYTES}，已丢弃）",
                        style.len()
                    ),
                );
                return;
            }
            // 持久化对端样式表（device_id -> style JSON），前端按发送者渲染其消息气泡
            {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                // ⚠️ 这是一处**读-改-写整表**（与 10-26 审计 B3-F3 同形状）：原先用 `get_setting`
                // （SQL 错误折成 `None`）+ `.unwrap_or_default()` ⇒ 一次读抖动就把表读成空、
                // 插入这一条后**整表写回**，等于把用户所有已知对端的样式抹掉只剩一个。
                // 现在读失败就不写回（这一条样式不落库，下一条 ChatStyle 帧自然会再带；界面事件照发）。
                match db::get_setting_checked(&dbc, "chat_peer_styles") {
                    Ok(current) => {
                        let mut map: serde_json::Map<String, serde_json::Value> = current
                            .and_then(|s| serde_json::from_str(&s).ok())
                            .unwrap_or_default();
                        // 表本身也要有界：不认识的新 peer 在满员时不再登记（已知 peer 仍可更新）。
                        if !peer_style_admitted(map.contains_key(&from), map.len()) {
                            drop(dbc);
                            state.logger.warn(
                                "style",
                                format!("code=PEER_STYLES_FULL peer={from}（已达上限 {MAX_PEER_STYLES}，本条不登记）"),
                            );
                            return;
                        }
                        map.insert(from.clone(), serde_json::Value::String(style.clone()));
                        if let Ok(json) = serde_json::to_string(&map) {
                            if let Err(e) = db::set_setting(&dbc, "chat_peer_styles", &json) {
                                crate::logging::log_write_failure(&state.logger, "set_setting", e);
                            }
                        }
                    }
                    Err(e) => {
                        if log_throttled("peer_styles_read_failed", 300_000) {
                            state.logger.warn(
                                "style",
                                format!("code=PEER_STYLES_READ_FAILED 本条样式不落库（不整表写回）peer={from}：{e}"),
                            );
                        }
                    }
                }
            }
            let _ = state.app.emit(
                "peer-style-updated",
                &serde_json::json!({ "device_id": from, "style": style }),
            );
        }
        Message::ChatMessage {
            msg_id,
            from,
            to,
            kind,
            content,
            ts: sender_ts,
            seq,
            lang,
            delivery_origin,
        } => {
            if from != peer_id {
                return;
            }
            if to != state.device_id {
                return;
            }
            // 去重前置：真实 msg_id 已落库 == 这条消息我此前已成功接收并持久化，
            // 于是只回 Ack。必须早于解密——否则对方轮换密钥后重投的那份「已收好的」
            // 消息会因当前密钥打不开旧密文而被误判为失败。
            let existing = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                db::message_receipt_identity(&dbc, &msg_id)
            };
            match existing {
                Ok(Some(identity))
                    if identity.conv_id == from
                        && identity.sender_id == from
                        && identity.receiver_id == state.device_id =>
                {
                    // 重复投递也要回 Ack（否则一次丢 ACK = 发送方永远"发送中"）：
                    // 留痕区分"没收到"与"收到了但 ACK 丢了"。
                    state.logger.info(
                        "ble",
                        format!("[ACK] 重复消息仍回执 msg_id={msg_id} ← peer={peer_id}"),
                    );
                    let _ = try_send(state, peer_id, &Message::Ack { msg_id }).await;
                    return;
                }
                Ok(Some(_)) => {
                    state.logger.warn(
                        "ack",
                        format!(
                            "code=DIRECT_RECEIPT_IDENTITY_CONFLICT msg={msg_id} peer={peer_id} —— 已有同名消息属于其他会话，不确认"
                        ),
                    );
                    return;
                }
                Err(e) => {
                    state.logger.warn(
                        "ack",
                        format!(
                            "code=DIRECT_RECEIPT_LOOKUP_FAILED msg={msg_id} peer={peer_id} err={e} —— 不确认"
                        ),
                    );
                    return;
                }
                Ok(None) => {}
            }
            // 好友关系检查：非好友消息不落库、不 Ack、通知发送方
            let is_friend = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                db::get_friend(&dbc, &from).is_some()
            };
            if !is_friend {
                let _ = try_send(
                    state,
                    peer_id,
                    &Message::FriendMessageBlocked {
                        from: state.device_id.clone(),
                        to: from.clone(),
                        original_sender: from.clone(),
                    },
                )
                .await;
                return;
            }
            // E2EE："enc1:" = 发送方→我的 ChaCha20-Poly1305 密文，用发送方 X25519 公钥打开。
            // 打不开（缺公钥 / 公钥已轮换 / 密文损坏）时**既不落库也不 Ack**，原因：
            //  - Ack 的语义是「已成功接收并持久化」，发送方一收到就会删掉 outbox 行；
            //  - 若用真实 msg_id 写一条占位系统消息，同一 msg_id 的后续正确副本会被
            //    INSERT OR IGNORE 静默吞掉，明文永久不可恢复（P0-2 的原始故障形态）。
            // 不 Ack ⇒ outbox 行保留 ⇒ Hello/心跳继续补发；期间 announce·who_has 会把
            // 双方公钥刷进 peers 与 friends 表，补发前还会用最新公钥重新密封
            // （见 flush_outbox / reseal_for_send），消息随自动恢复且不改变 msg_id。
            let Some((content, kind_str)) = open_direct_content(
                &state.identity,
                sender_x25519_pubkey(state, &from).as_deref(),
                &content,
                kind,
            ) else {
                // 解不开 = 缺对端 X25519 或内容被改。**不落库、不 Ack**（由 outbox 续发）
                // 是对的，但这臂必须留痕：否则"对方说发了、我这边什么都没有"查不出原因
                // （2026-10-27 审计 C-5：Gossip 那半有留痕，直连这半是静默 return）。
                if log_throttled("direct_open_failed", 5_000) {
                    state.logger.warn(
                        "chat",
                        format!(
                            "code=DIRECT_OPEN_FAILED peer={from} len={}",
                            content.len()
                        ),
                    );
                }
                return;
            };
            // 入站内容长度（审计 P1 #7）：发送侧的 5 万字符闸只约束本机用户。
            // 超限**不落库、不 Ack**（不 Ack ⇒ 对端按链路策略重试/最终失败，
            // 而不是"收下了但内容缺一半"）。阈值与判定共用发送侧那一份。
            if !crate::commands::content_within_limit(&content) {
                state.logger.warn(
                    "chat",
                    format!(
                        "code=INBOUND_CONTENT_TOO_LONG msg={msg_id} kind={kind_str} chars={} from={from}",
                        content.chars().count()
                    ),
                );
                return;
            }
            let name = resolve_nickname(state, &from);
            let preview = preview_content(&kind_str, &content);
            // 持锁块只做落库，返回带钳制 ts 的记录 + SQLite 的三态裁决；await 全部在锁外
            // （MutexGuard 非 Send）。首次与否由 INSERT 的受影响行数裁决，而不是先查后写：
            // 与 Gossip 并发时只有一方拿到 Ok(true)，未读 +1 / message-received 因此各只一次。
            let (out_rec, inserted) = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                // 展示时间用本地接收时间；排序用对端给出的逻辑序号 seq。
                let ts = db::now_ms();
                let seq = seq.max(1);
                let rec = MessageRecord {
                    fail_code: None,
                    id: 0,
                    msg_id: msg_id.clone(),
                    conv_id: from.clone(),
                    sender_id: from.clone(),
                    receiver_id: state.device_id.clone(),
                    kind: kind_str.clone(),
                    content: content.clone(),
                    ts,
                    seq,
                    status: "delivered".to_string(),
                    mention_targets: None,
                    local_id: None,
                };
                // 落库 + 会话投影（摘要/未读）**同一事务**（F4）：
                // 分两次写就会出现「消息在库里、会话摘要与未读停在旧值」的半状态，
                // 而 unread 是只增计数器 ⇒ 漏加一次就是永久偏差，且只留一行 warn。
                // 投影失败 ⇒ 整笔回滚 ⇒ 消息没落库 ⇒ 下面的 receipt_ok 会是 false ⇒
                // 不回 Ack ⇒ 发送方按链路策略重试（而不是"收到一条看不见的消息"）。
                let projection = if crate::protocol::is_non_notifying_kind(&kind_str) {
                    // 静默类（表情回应/系统提示）：会话行必须存在，但不计未读、不改预览。
                    db::ConversationProjection::Ensure {
                        kind: "single",
                        name: name.clone(),
                        avatar: None,
                    }
                } else {
                    db::ConversationProjection::Touch {
                        kind: "single",
                        name: name.clone(),
                        avatar: None,
                        preview: preview.clone(),
                        unread_inc: 1,
                    }
                };
                let inserted = db::persist_message_and_project(&dbc, &rec, &projection);
                (rec, inserted)
            };
            // 真数据库错误 ⇒ 消息没有持久化 ⇒ 既不投递也绝不 Ack：Ack 会让发送方删除
            // outbox 行，把一次临时故障变成永久丢消息（与 P0-2 同源的红线）。
            let receipt_ok = match &inserted {
                Ok(true) => true,
                Ok(false) => {
                    let identity = {
                        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                        db::message_receipt_identity(&dbc, &msg_id)
                    };
                    match identity {
                        Ok(Some(identity)) => {
                            identity.conv_id == from
                                && identity.sender_id == from
                                && identity.receiver_id == state.device_id
                        }
                        Ok(None) => false,
                        Err(e) => {
                            state.logger.warn(
                                "ack",
                                format!("code=DIRECT_RECEIPT_LOOKUP_FAILED msg={msg_id} peer={peer_id} err={e}"),
                            );
                            false
                        }
                    }
                }
                Err(_) => false,
            };
            if !receipt_ok {
                if let Err(e) = &inserted {
                    state.logger.error(
                        "dispatch",
                        format!(
                            "1:1 入站消息落库失败 msg={}：{e} —— 不回 Ack，发送方 outbox 保留待补发",
                            msg_id
                        ),
                    );
                } else {
                    state.logger.warn(
                        "ack",
                        format!("code=DIRECT_RECEIPT_IDENTITY_CONFLICT msg={msg_id} peer={peer_id} —— 重复落库裁决命中其他身份，不确认"),
                    );
                }
                return;
            }
            if announced_on(&inserted) {
                // B5：直连帧的 delivery_origin（缺省/重放 ⇒ backfill，live ⇒ live）。
                let delivery_label = match delivery_origin {
                    Some(crate::protocol::DeliveryOrigin::Live) => crate::state::MESSAGE_DELIVERY_LIVE,
                    _ => crate::state::MESSAGE_DELIVERY_BACKFILL,
                };
                let _ = state.app.emit(
                    "message-received",
                    &crate::state::DeliveredMessageEvent {
                        record: &out_rec,
                        delivery: delivery_label,
                        origin_ts: Some(sender_ts),
                    },
                );
                // 代码消息的显式语言：先推进本机 LWW 表，再通知前端（顺序保证先消息后渲染）。
                // 老发送方不带 lang ⇒ 归一化为 None ⇒ 什么都不做（接收端按内容自动识别）。
                let render_lang = crate::protocol::normalize_render_lang(lang.as_deref());
                if out_rec.kind == "code" {
                    if let Some(l) = render_lang.as_deref() {
                        let applied = {
                            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                            db::apply_message_render(
                                &dbc,
                                &out_rec.msg_id,
                                out_rec.seq,
                                "code",
                                Some(l),
                            )
                            .unwrap_or(false)
                        };
                        if applied {
                            let _ = state.app.emit(
                                "message-render-changed",
                                &crate::state::RenderChangedInfo {
                                    msg_id: out_rec.msg_id.clone(),
                                    kind: "code".to_string(),
                                    lang: Some(l.to_string()),
                                },
                            );
                        }
                    }
                }
                // 直连单聊消息：链路 = 入站连接的路径，0 个中间节点。
                let path = inbound_path_kind(state, peer_id).await;
                update_conv_link(state, &from, &path, 0);
            }
            // Ack 与「是否本次新建」无关：消息已在库中（无论是哪条路径先写的）即代表已成功接收
            // 留痕（用户要求）：没有这条日志时，"发送中"到底是"没收到"还是"ACK 丢了"分不清。
            state.logger.info(
                "ble",
                format!("[ACK] 已持久化 ⇒ 回执 msg_id={msg_id} → peer={peer_id}"),
            );
            let _ = try_send(state, peer_id, &Message::Ack { msg_id }).await;
        }
        Message::Ack { msg_id } => {
            // 查询原始发送方：如果这条消息不是我发的，说明我是中继节点，
            // 需要把 Ack 转发给原始发送方（而非本地处理）。
            let original_sender: Option<String> = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                dbc.query_row(
                    "SELECT sender_id FROM messages WHERE msg_id = ?1",
                    params![msg_id],
                    |r| r.get(0),
                )
                .ok()
            };
            match original_sender {
                Some(sender) if sender == state.device_id => {
                    // 情况 1：Ack 对应的原始消息是我发的 → 正常处理。
                    // Ack 没有可伪造的 sender 字段，`ack_delivered` 会同时校验本连接对应的
                    // outbox 目标，避免任意 LAN 节点猜到 msg_id 后伪造送达。
                    //
                    // 状态前进与删行必须在**一个事务**里（2026-10-20 永久发送中 P0）：
                    // 旧写法两条写各自 `.ok()`，第一条失败、第二条成功就留下
                    // 「队列行没了、状态还是 sending」—— 清扫器与补发都再也看不见它。
                    let applied = {
                        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                        db::ack_delivered(&dbc, &msg_id, peer_id)
                    };
                    match applied {
                        Ok(true) => {
                            let _ = state.app.emit("message-acked", &msg_id);
                        }
                        Ok(false) => {
                            // 不是发给这个 peer 的 Ack / 已经收尾过：与旧行为一致，静默丢弃。
                        }
                        Err(e) => {
                            // 失败时事务已回滚：outbox 行还在，下一次补发会再次收到 Ack 并重试。
                            state.logger.error(
                                "ack",
                                format!(
                                    "code=ACK_COMMIT_FAILED msg_id={msg_id} peer={peer_id} err={e} \
                                     —— 队列行与 sending 状态都保留，等待重发后再收尾"
                                ),
                            );
                        }
                    }
                }
                Some(sender) => {
                    // 情况 2：中继节点 → 转发 Ack 给原始发送方
                    // sender_id / message_id 保持不变，中继节点不做任何本地状态修改。
                    let _ = try_send(state, &sender, &Message::Ack { msg_id }).await;
                }
                None => {
                    // 查询不到 sender_id（消息不在本地 DB）→ 安全丢弃，不做任何修改。
                }
            }
        }
        Message::ReadReceipt {
            from,
            to,
            last_read_ts,
            last_read_msg_id,
        } => {
            if from != peer_id || to != state.device_id || from == state.device_id {
                return;
            }
            // 优先用 msg_id 换算回「我」的本地时间戳：接收方落库时对时间做过钳制，
            // 直接拿 last_read_ts 在跨设备时钟偏差下会匹配不到我发出的原始消息。
            let effective_ts = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                last_read_msg_id
                    .as_deref()
                    .and_then(|msg_id| {
                        dbc.query_row(
                            "SELECT ts FROM messages WHERE msg_id = ?1 AND sender_id = ?2 AND conv_id = ?3",
                            params![msg_id, state.device_id, from],
                            |r| r.get::<_, i64>(0),
                        )
                        .ok()
                    })
                    .unwrap_or(last_read_ts)
            };
            // 对方已读：把「我发给对方、ts ≤ effective_ts」的消息标记为 read（幂等）。
            // 判据只有 `db::mark_own_messages_read_upto` 一个家 —— 这里原先内联的那份
            // 只排除 `read`，会把本端**发送失败**的消息一起点亮成「已读」。
            {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                // 对端回执驱动的本机已读推进；写失败只是未读数暂不回落，
                // 不应中断消息处理，但必须留痕（否则"已读不生效"无处可查）。
                if let Err(e) =
                    db::mark_own_messages_read_upto(&dbc, &from, &state.device_id, effective_ts)
                {
                    state.logger.warn(
                        "chat",
                        format!(
                            "code=READ_RECEIPT_PERSIST_FAILED peer={from} ts={effective_ts} err={e}"
                        ),
                    );
                }
            }
            // 无论 updated 是 0 还是 >0 都 emit：DB 可能已经是 read，
            // 但前端内存状态可能落后（事件竞态 / 会话重查覆盖），
            // 重新 emit 让 frontend 用 furthestStatus 再校准一次。
            // 这里必须发换算后的 effective_ts，前端才能用同一阈值正确标绿。
            let _ = state.app.emit(
                "peer-read",
                &serde_json::json!({ "peer_id": from, "last_read_ts": effective_ts }),
            );
        }
        // 「群聊与群文件」11 个变体的处理体在 `transport/handle_group.rs::handle_group_messages`
        // （2026-10-07 拆出；分发臂用 `{ .. }` 不绑字段，绑定留在分册里那条同形状的模式上）。
        _ => {}
    }
}
