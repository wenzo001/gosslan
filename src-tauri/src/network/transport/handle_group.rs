// 职责边界：`handle_message` 的「群聊与群文件」分支组 —— 只处理 `GroupReadReceipt`、`GroupAck`、`GroupKey`、`GroupRename`、`GroupMemberRemoved`、`GroupCreatorChanged`、`GroupMemberLeft`、`GroupFileOffer`、`GroupFileChunk`、`GroupFileDone`、`GroupFileCompleteAck`、`GroupHistoryRequest`、`GroupHistoryReply`、`GroupStateV2` 这些变体；不做路由、不起新连接，落库/发送都在各自臂体里（与原函数逐字相同）。
// 为什么单独一册：`handle_message` 原来 1,540 行 / 38 个臂挤在一个函数里。已用 AST 现量过
//   **match 之前没有裸 let 绑定、分支之间不共享局部量** ⇒ 按消息族拆出去是机械搬家而不是改控制流，
//   依据与量法见 docs/large-file-split-plan.md §5.1。
// 恒等判据（每族都跑同一套）：`cargo test --features bluetooth --lib -- --list` 用例名差集 0 行、
//   `verify-guards.py --list` 每条锚点仍恰好命中一次、clippy `-D warnings`、`cargo fmt --check`。
// 为什么并成一族：这 16 个变体共用同一套群前提——密钥必须先到（GroupKey 排在消息之前，2026-09-27 #77 补递轮钉的就是这条次序）、
//   受众按群算（GroupAck/GroupReadReceipt 是 G-Set 语义，群历史两帧同样只服务本群成员）、群文件走另一条 outbox（每人一行）。
//   留在 handle_message 里时这些前提散在 11 个臂中间，读一处看不到另一处。

async fn handle_group_messages(state: &Arc<AppState>, peer_id: &str, msg: Message) {
    // 带 grant 的 GroupKey 已在上方按当前 Hello/好友锚点验签；把同一把已绑定 Ed25519
    // 传给 `handle_group_key` → `apply_group_key_snapshot`，用于在已有签名 v2 状态时
    // 把 legacy Grant 的发送者钉到状态成员自证（设备 id 字符串相同不算数）。
    let mut group_key_sender_ed: Option<String> = None;
    if let Message::GroupKey { from, grant: Some(proof), .. } = &msg {
        if from != peer_id { return; }
        let Some(bytes) = msg.group_key_signing_bytes(proof) else { return };
        let Some(ed) = ({
            let peers = state.peers.lock().unwrap_or_else(|e| e.into_inner());
            bound_ed25519_from_peer(peers.get(peer_id))
        }) else { return };
        let pinned = {
            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
            let Ok(pair) = db::get_friend_pubkeys_checked(&dbc, peer_id) else { return };
            pair.and_then(|(_, ed)| ed)
        };
        if pinned.is_some_and(|key| key != ed) || !crypto::verify_signature(&ed, &bytes, &proof.sig) {
            return;
        }
        group_key_sender_ed = Some(ed);
    }
    // 这层 match 与原函数里的同一层（臂仍是 8 格缩进 ⇒ 逐字未改）。
    // `_ => {}` 不是吞消息：调用方只在命中本族变体时才把 msg 交进来。
    match msg {
        Message::GroupReadReceipt {
            from,
            group_id,
            last_read_ts,
            last_read_msg_id,
        } => {
            if from != peer_id || from == state.device_id {
                return;
            }
            let is_member = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                db::get_group(&dbc, &group_id)
                    .map(|g| g.members.contains(&from) && g.members.contains(&state.device_id))
                    .unwrap_or(false)
            };
            if !is_member {
                return;
            }
            let effective_ts = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                last_read_msg_id
                    .as_deref()
                    .and_then(|msg_id| {
                        dbc.query_row(
                            "SELECT ts FROM messages WHERE msg_id = ?1 AND sender_id = ?2 AND conv_id = ?3",
                            params![msg_id, state.device_id, format!("group:{group_id}")],
                            |r| r.get::<_, i64>(0),
                        )
                        .ok()
                    })
                    .unwrap_or(last_read_ts)
            };
            {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(e) = db::upsert_group_read(&dbc, &group_id, &from, effective_ts) {
                    crate::logging::log_write_failure(&state.logger, "upsert_group_read", e);
                }
            }
            let _ = state.app.emit(
                "group-read",
                &serde_json::json!({
                    "group_id": group_id,
                    "reader_id": from,
                    "last_read_ts": effective_ts,
                }),
            );
        }
        Message::GroupAck {
            group_id,
            msg_id,
            from,
        } => {
            if from != peer_id || from == state.device_id {
                return;
            }
            // 每成员台账（2026-10-25）：Ack 不再删行，只把该成员行置 delivered。
            // Applied  = 正常送达 → 推进消息状态并播报；
            // LateApplied = 取消/放弃之后才到 → 只记台账，消息状态保持 cancelled/partial；
            //              例外：消息已判 failed 时也推进成 delivered（决定 2，事实优先，
            //              `message_promoted = true`）→ 同样要播报，列表与气泡才同源；
            // Duplicate = 重复/伪造/已收尾 → 静默。
            let applied = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                db::ack_group_delivered(&dbc, &msg_id, &from)
            };
            match applied {
                // Applied / LateApplied 都改了台账，前端都要刷新成员级计数：
                // · Applied：这一行 pending → delivered（可能还有别的成员没收到 ⇒「N 人待收」变化）；
                // · LateApplied：取消/放弃之后才到，只记账、消息状态不动（INV-P26）——
                //   唯一例外是 `message_promoted = true`（已判 failed 的消息被迟到 Ack 纠正）。
                // 两者都额外 emit `group-delivery-changed` —— 气泡角标读的是台账，
                // 少了这一条，「已收到 2/5」会停在旧数字直到下次重开会话。
                Ok(outcome @ (db::GroupAckOutcome::Applied | db::GroupAckOutcome::LateApplied { .. })) => {
                    let message_promoted = outcome == db::GroupAckOutcome::Applied
                        || matches!(
                            outcome,
                            db::GroupAckOutcome::LateApplied {
                                message_promoted: true
                            }
                        );
                    if message_promoted {
                        let _ = state.app.emit(
                            "group-message-acked",
                            &serde_json::json!({ "group_id": group_id, "msg_id": msg_id }),
                        );
                    }
                    let _ = state.app.emit(
                        "group-delivery-changed",
                        &serde_json::json!({ "group_id": group_id, "msg_id": msg_id }),
                    );
                }
                Ok(db::GroupAckOutcome::Duplicate) => {
                    // 伪造 / 重复 / 已收尾的 GroupAck：静默丢弃。
                }
                Err(e) => {
                    state.logger.error(
                        "ack",
                        format!(
                            "code=GROUP_ACK_COMMIT_FAILED msg_id={msg_id} group_id={group_id} \
                             peer={peer_id} err={e} —— 队列行与状态都保留，等待重发后再收尾"
                        ),
                    );
                }
            }
        }
        // 「1:1 文件收发」6 个变体的处理体在 `transport/handle_file.rs::handle_file_messages`
        // （2026-10-07 拆出；分发臂用 `{ .. }` 不绑字段，绑定留在分册里那条同形状的模式上）。
        Message::GroupKey {
            group_id,
            from,
            to,
            key,
            grant,
            group_name,
            members,
            admins,
            clock,
        } => {
            if from != peer_id {
                return;
            }
            handle_group_key(
                state,
                group_id,
                from,
                group_key_sender_ed,
                to,
                key,
                group_name,
                members,
                admins,
                clock,
                grant,
            )
            .await;
        }
        Message::GroupRename {
            group_id,
            from,
            name,
        } => {
            if from != peer_id {
                return;
            }
            handle_group_rename(state, group_id, from, name).await;
        }
        Message::GroupMemberRemoved { group_id, from, to } => {
            if from != peer_id {
                return;
            }
            handle_group_member_removed(state, group_id, from, to).await;
        }
        Message::GroupCreatorChanged { group_id, from, to } => {
            if from != peer_id {
                return;
            }
            handle_group_creator_changed(state, group_id, from, to).await;
        }
        Message::GroupMemberLeft { group_id, from, proof } => {
            // 证明校验、转告者授权与成员表/轮换写入在 `handle_group_member_left` 的**同一
            // 数据库事务**里完成（2026-12-25 发布阻塞项）：v2 治理权威下无证明/伪造证明
            // 的直连与转告都只留拒绝日志，绝不改成员表；转告必须带退群者本人签名的原始
            // 证明，非群主不得编造证明或用无证明转告移除成员。真 legacy 群保留旧行为。
            handle_group_member_left(state, group_id, from, peer_id, proof.as_ref()).await;
        }
        Message::GroupFileOffer {
            transfer_id,
            group_id,
            sender_id,
            name,
            size,
            sha256,
            sealed_file_key,
            scope,
            todo_id,
            attempt,
            sticker,
        } => {
            handle_group_file_offer(
                state,
                peer_id,
                transfer_id,
                group_id,
                sender_id,
                name,
                size,
                sha256,
                sealed_file_key,
                scope,
                todo_id,
                attempt,
                sticker,
            )
            .await;
        }
        Message::GroupFileChunk {
            transfer_id,
            group_id,
            sender_id,
            seq,
            data,
            attempt,
        } => {
            handle_group_file_chunk(
                state,
                peer_id,
                transfer_id,
                group_id,
                sender_id,
                seq,
                data,
                attempt,
            )
            .await;
        }
        Message::GroupFileDone {
            transfer_id,
            group_id,
            sender_id,
            attempt,
        } => {
            handle_group_file_done(state, peer_id, transfer_id, group_id, sender_id, attempt).await;
        }
        Message::GroupFileCompleteAck {
            transfer_id,
            group_id,
            sender_id,
            success,
        } => {
            handle_group_file_complete_ack(
                state,
                peer_id,
                transfer_id,
                group_id,
                sender_id,
                success,
            )
            .await;
        }
        Message::GroupFileResume {
            transfer_id,
            group_id,
            to_sender,
            received,
        } => {
            handle_group_file_resume(state, peer_id, transfer_id, group_id, to_sender, received)
                .await;
        }
        // 群历史同步（2026-10-16 需求）：臂体只做搬运，判定与取数都在 `network/group_history.rs`
        // —— 那一个家同时管着"该不该给/给哪一页"与"拿到一页怎么落库"，
        // 拆在两处就会各写一遍授权（本仓为"同一开关的另一个面"付过学费）。
        Message::GroupHistoryRequest {
            request_id,
            from,
            to,
            group_id,
            after_seq,
            after_id,
            limit,
        } => {
            crate::network::group_history::handle_request(
                state, peer_id, request_id, from, to, group_id, after_seq, after_id, limit,
            )
            .await;
        }
        Message::GroupHistoryReply {
            request_id,
            from,
            to,
            reply,
        } => {
            crate::network::group_history::handle_reply(
                state, peer_id, request_id, from, to, reply,
            );
        }
        // 按成员取消（B3b）：整单取消与"某一格不再传了"是两件事，这一帧只管后者。
        Message::GroupFileCancel {
            transfer_id,
            group_id,
            recipient,
            from,
        } => {
            handle_group_file_cancel(state, peer_id, transfer_id, group_id, recipient, from).await;
        }
        // 群状态送达确认：只认直连 peer 本人；核验/清 pending/推进 confirmed 全在 DB
        // 入口里按当前已落库 gsv2 与 gsv2-left-pending 判定，错群/错版本/错 peer 一律忽略。
        Message::GroupStateAck {
            group_id,
            state_version,
            from,
        } => {
            if from != peer_id || from == state.device_id {
                state.logger.warn(
                    "group",
                    format!(
                        "code=GROUP_STATE_ACK_IGNORED group={group_id} peer={peer_id} version={state_version} reason=from_mismatch from={from}"
                    ),
                );
                return;
            }
            let outcome = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                db::acknowledge_group_state_delivery(&dbc, &from, &group_id, state_version)
            };
            match outcome {
                Ok(db::GroupStateAckOutcome::Accepted {
                    confirmed,
                    cleared_pending,
                    cleared_removal,
                }) => state.logger.info(
                    "group",
                    format!(
                        "code=GROUP_STATE_ACK_ACCEPTED group={group_id} peer={peer_id} version={state_version} confirmed={confirmed} cleared_pending={cleared_pending} cleared_removal={cleared_removal}"
                    ),
                ),
                Ok(db::GroupStateAckOutcome::Ignored(why)) => state.logger.warn(
                    "group",
                    format!(
                        "code=GROUP_STATE_ACK_IGNORED group={group_id} peer={peer_id} version={state_version} reason={why}"
                    ),
                ),
                Err(e) => state.logger.warn(
                    "group",
                    format!(
                        "code=GROUP_STATE_ACK_FAILED group={group_id} peer={peer_id} version={state_version} err={e}"
                    ),
                ),
            }
        }
        // E2EE v2 群状态封套：群主直连（issuer == peer）或由当前成员原样转交。
        // 转发者必须出现在候选签名名册中，且本次 Hello 绑定的公钥等于状态里该成员的
        // v2 自证公钥；封套签名/签发者权限/版本单调/转让链全部交给 DB 接受入口。
        // 资料与快照提交后才发事件。
        Message::GroupStateV2 { envelope, transfers } => {
            let peer_key = group_state_peer_key(state, peer_id);
            let forwarded = envelope.issuer != peer_id;
            if forwarded {
                if !group_state_forwarder_bound(&envelope, peer_id, peer_key.as_deref()) {
                    state.logger.warn(
                        "group",
                        format!(
                            "code=GROUP_STATE_V2_FORWARDER_REJECTED group={} sender={peer_id} issuer={}",
                            envelope.state.group_id, envelope.issuer
                        ),
                    );
                    return;
                }
            } else if peer_key.as_deref() != Some(&envelope.issuer_ed25519) {
                state.logger.warn(
                    "group",
                    format!("code=GROUP_STATE_V2_UNBOUND_ISSUER sender={peer_id}"),
                );
                return;
            }
            // 只有非签发者路径才标记 forwarder；DB 接受入口据此拒绝无本地锚点的
            // 转发首次交付，并再次核对转发者是名册成员且公钥与自证匹配。
            let forwarder = if forwarded {
                peer_key.as_deref().map(|key| (peer_id, key))
            } else {
                None
            };
            // active v2 后旧版 GroupCreatorChanged 被拒，转让后的「群主已变更」系统消息与
            // 待重放撤回改由签名状态路径补上。旧 creator 必须在同一把 DB 锁内、接受之前读：
            // 读失败只留痕并按「没有旧群」处理（宁可不插提示，也不能让 UX 读数失败拒收有效状态）。
            let (prior, prior_state_version, accepted) = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                let prior = match db::get_group_checked(&dbc, &envelope.state.group_id) {
                    Ok(group) => group,
                    Err(e) => {
                        state.logger.warn(
                            "group",
                            format!(
                                "code=GROUP_STATE_V2_PRIOR_READ_FAILED group={} sender={peer_id} err={e}",
                                envelope.state.group_id
                            ),
                        );
                        None
                    }
                };
                // 本机已接受的签名状态版本：群主变更提示用「发生换人的那一版」做稳定事件 id；
                // 也用来跳过链上早于本机进度的旧转让证明，避免重播早已提示过的历史转让。
                // 与旧群读数一样只是 UX 读数：读失败留痕并降级，绝不中断对有效状态的接受。
                let prior_state_version = match db::get_group_state_v2(&dbc, &envelope.state.group_id) {
                    Ok(saved) => saved.map(|e| e.state.state_version),
                    Err(e) => {
                        state.logger.warn(
                            "group",
                            format!(
                                "code=GROUP_STATE_V2_PRIOR_STATE_READ_FAILED group={} sender={peer_id} err={e}",
                                envelope.state.group_id
                            ),
                        );
                        None
                    }
                };
                let accepted = db::apply_direct_group_state_v2(
                    &dbc, &envelope, &transfers, forwarder, &state.device_id, &state.identity, |key| {
                        state.group_keys.lock().unwrap_or_else(|e| e.into_inner())
                            .insert(envelope.state.group_id.clone(), key);
                    },
                );
                (prior, prior_state_version, accepted)
            };
            // ACK 只允许在 Ok(true)（本次提交）或 Ok(false)（同一状态幂等命中）之后发送；
            // 移除分支另行按实际删群/已删幂等结果设置。Err 一律保持 None。
            let mut ack_version =
                group_state_ack_version_for_apply(&accepted, envelope.state.state_version);
            match accepted {
                Ok(true) => {
                    if let Some((forwarder, _)) = forwarder {
                        state.logger.info(
                            "group",
                            format!(
                                "code=GROUP_STATE_V2_FORWARD_ACCEPTED group={} sender={forwarder} issuer={} version={}",
                                envelope.state.group_id, envelope.issuer, envelope.state.state_version
                            ),
                        );
                    }
                    // 已接受状态的 `state_version` 与本地相同却返回 `Ok(true)`：只可能是
                    // 同一份签名状态重送触发了群钥恢复（状态/名册未推进）。留具名码供验收
                    // 证明「先恢复/安装群钥，后回 GroupStateAck」；失败时 apply 返回 Err，
                    // 不会走到这里，也不会发 ACK。
                    if prior_state_version == Some(envelope.state.state_version) {
                        state.logger.info(
                            "group",
                            format!(
                                "code=GROUP_STATE_V2_KEY_RECOVERED group={} sender={peer_id} version={}",
                                envelope.state.group_id, envelope.state.state_version
                            ),
                        );
                    }
                    // 只在状态真正提交、旧群存在且 creator 确实变了时补提示与撤回重放：
                    // 同一状态重放（Ok(false)）与普通资料更新都不重复插系统消息。
                    // 上面的 DB 锁块已结束，这里的 await 不持锁；顺序：系统消息 → 重放 → 事件。
                    if signed_state_creator_changed(
                        prior.as_ref().map(|g| g.creator.as_str()),
                        &envelope.state.creator,
                    ) {
                        // 稳定事件身份：沿转让链找出本次新接受的每一次 creator 变化，各落一条
                        // 提示（消息 id 由「群 + 发生换人的 state_version + 新群主」确定）。
                        // 同一事件在各端得到同一个 id ⇒ 历史同步按 msg_id 去重；A→B→C 两跳
                        // 迟到的成员也能各补一条，不会被压成只剩最后一条。
                        // 已接受状态版本读失败时退化为「只看候选本身」：宁可偶发重复（历史同步
                        // 会按稳定 id 合并），也不把本机早已处理过的旧转让证明重新播报。
                        let prior_version = prior_state_version
                            .unwrap_or_else(|| envelope.state.state_version.saturating_sub(1));
                        let events = signed_state_owner_change_events(
                            prior.as_ref().map(|g| g.creator.as_str()).unwrap_or_default(),
                            prior_version,
                            &transfers,
                            &envelope,
                        );
                        for (event_version, creator) in events {
                            insert_group_owner_changed_notice(
                                state,
                                &envelope.state.group_id,
                                event_version,
                                &creator,
                            );
                        }
                        replay_pending_recalls_for_group(state, &envelope.state.group_id).await;
                    }
                    // active v2 下旧版一次性 GroupMemberRemoved 已被拒；剩余成员的「谁被移出」
                    // 提示也必须基于这份已验证的签名状态（旧名册有、新名册没有的成员），
                    // 不能靠未确认的控制帧。首次锚定无旧群 ⇒ 列表为空，不凭空提示。
                    let removed_members = signed_state_removed_members(
                        prior.as_ref().map(|g| g.members.as_slice()),
                        &envelope.state.members,
                    );
                    for removed in removed_members {
                        stop_departed_peer_files(state, &envelope.state.group_id, &removed);
                        if let Some(notice_id) = departure_notice_id(state, &envelope.state.group_id, &removed) {
                            insert_group_system_message_with_id(
                                state,
                                &envelope.state.group_id,
                                &notice_id,
                                &group_member_removed_text(
                                    state,
                                    &resolve_nickname(state, &removed),
                                ),
                            );
                        }
                    }
                    let _ = state.app.emit("groups-updated", &envelope.state.group_id);
                }
                Ok(false) => {}
                Err(reason) => {
                    // 旧锚点收到「更高版本、由当前群主签发且不再包含本机」的签名状态：
                    // 正常接受入口因缺少本机成员身份拒绝它；这里按设计 §6.5 的移除路径
                    // 复用同一份封套与转让链接受，成功即删除本地群且不安装任何新群密钥。
                    // 发送方绑定（issuer == peer_id 与 Hello 公钥绑定）已在本臂开头校验。
                    let removing_self = !envelope
                        .state
                        .members
                        .iter()
                        .any(|m| m == &state.device_id);
                    // 移除通知只接受群主本人直连：转发路径只服务仍在名册中的当前成员。
                    if removing_self && forwarder.is_none() {
                        let (removal, already_applied, files) = {
                            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                            let files = match db::list_group_files(&dbc, &envelope.state.group_id) {
                                Ok(files) => files,
                                Err(e) => {
                                    state.logger.warn("group_file", format!("code=GROUP_FILE_REVOKE_READ_FAILED group={} err={e}", envelope.state.group_id));
                                    return;
                                }
                            };
                            let removal = db::apply_direct_group_state_v2_removal(
                                &dbc,
                                &envelope,
                                &transfers,
                                &state.device_id,
                            );
                            let already_applied = removal.is_err()
                                && db::group_state_v2_removal_already_applied(
                                    &dbc,
                                    &envelope,
                                    &state.device_id,
                                )
                                .unwrap_or(false);
                            (removal, already_applied, files)
                        };
                        match removal {
                            Ok(true) => {
                                state
                                    .group_keys
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remove(&envelope.state.group_id);
                                stop_revoked_group_files(state, &files, &state.device_id);
                                emit_signed_self_removal(state, &envelope.state.group_id);
                                ack_version = Some(envelope.state.state_version);
                            }
                            Ok(false) => {
                                ack_version = Some(envelope.state.state_version);
                            }
                            Err(removal_reason) => {
                                if already_applied {
                                    // 首条 ACK 丢失后发送端重投同一移除状态：本地群早已删、
                                    // floor 已覆盖该版本 ⇒ 幂等确认，绝不二次删库/轮换。
                                    ack_version = Some(envelope.state.state_version);
                                    state.logger.info(
                                        "group",
                                        format!(
                                            "code=GROUP_STATE_V2_REMOVAL_ALREADY_APPLIED group={} sender={peer_id} version={}",
                                            envelope.state.group_id, envelope.state.state_version
                                        ),
                                    );
                                } else {
                                    state.logger.warn(
                                        "group",
                                        format!(
                                            "code=GROUP_STATE_V2_REMOVAL_REJECTED group={} sender={peer_id} reason={removal_reason}",
                                            envelope.state.group_id
                                        ),
                                    );
                                }
                            }
                        }
                    }
                    if ack_version.is_none() {
                        state.logger.warn(
                            "group",
                            format!(
                                "code=GROUP_STATE_V2_REJECTED group={} sender={peer_id} reason={reason}",
                                envelope.state.group_id
                            ),
                        );
                    }
                }
            }
            if let Some(version) = ack_version {
                send_group_state_ack(state, peer_id, &envelope.state.group_id, version).await;
            }
        }
        _ => {}
    }
}
