// 群密钥待发和独立的签名群资料同步；两条路径不共享成功标记。
// 从 transport.rs 搬出：`include!` 回同一模块 ⇒ 模块路径、可见性、测试全名一字不变。

/// 只认最新 Hello 成功保存的自证，且当前 peer 身份仍与它一致。无签名版本位不参与。
pub(crate) fn group_state_peer_key(state: &AppState, peer: &str) -> Option<String> {
    let key = state
        .peer_versions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(peer)?
        .group_state_key
        .clone()?;
    let peers = state.peers.lock().unwrap_or_else(|e| e.into_inner());
    v2_attestation_peer_binding_ok(peers.get(peer), &key).then_some(key)
}

/// 非签发者转发者绑定：转发者必须出现在候选签名名册中，且其本次 Hello 绑定的
/// Ed25519 公钥等于状态里该成员的 v2 自证公钥；签发者本人不算「转发」。
/// 这只是传输层的发送方身份绑定：封套签名、签发者权限、版本单调与转让链仍由
/// `db::apply_direct_group_state_v2` 完整校验（转发状态另要求本地已有锚点）。
fn group_state_forwarder_bound(
    envelope: &crate::e2ee_v2::GroupStateEnvelopeV2,
    forwarder: &str,
    forwarder_key: Option<&str>,
) -> bool {
    if forwarder == envelope.issuer {
        return false;
    }
    let Some(key) = forwarder_key else {
        return false;
    };
    let state = &envelope.state;
    state.members.iter().any(|m| m == forwarder)
        && state.v2_members.iter().any(|a| {
            a.device_id == forwarder
                && a.ed25519_pubkey == key
                && a.version == crate::e2ee_v2::MEMBER_V2_VERSION
        })
}

fn group_state_targets(
    proofs: &[crate::e2ee_v2::MemberV2Attestation],
    me: &str,
    known: &HashMap<String, crate::state::PeerVersion>,
    only: Option<&str>,
) -> Vec<(String, String)> {
    let mut recipients = Vec::new();
    for proof in proofs {
        if proof.device_id == me {
            continue;
        }
        let Some(hello) = known.get(&proof.device_id) else {
            continue;
        };
        // 任何在线成员退回旧版或换了身份，暂停整群签名资料同步。
        if hello.group_state_key.as_deref() != Some(proof.ed25519_pubkey.as_str()) {
            return Vec::new();
        }
        if only.is_none() || only == Some(proof.device_id.as_str()) {
            recipients.push((proof.device_id.clone(), proof.ed25519_pubkey.clone()));
        }
    }
    recipients
}

/// 只对 `Ok(true)`（本次提交）与 `Ok(false)`（同一状态幂等命中）回 ACK；
/// `Err`（校验失败/持久化失败/瞬时读库错误）绝不确认，让发送端保留 pending 重试。
fn group_state_ack_version_for_apply(
    applied: &Result<bool, String>,
    state_version: u64,
) -> Option<u64> {
    matches!(applied, Ok(true) | Ok(false)).then_some(state_version)
}

/// 接收端提交/幂等接受群状态后回 `GroupStateAck`（尽力而为；发送失败由发送端重投）。
async fn send_group_state_ack(
    state: &AppState,
    peer: &str,
    group_id: &str,
    state_version: u64,
) {
    let msg = Message::GroupStateAck {
        group_id: group_id.to_string(),
        state_version,
        from: state.device_id.clone(),
    };
    match try_send(state, peer, &msg).await {
        Ok(()) => state.logger.info(
            "group",
            format!(
                "code=GROUP_STATE_ACK_SENT group={group_id} peer={peer} version={state_version}"
            ),
        ),
        Err(e) => state.logger.warn(
            "group",
            format!(
                "code=GROUP_STATE_ACK_SEND_FAILED group={group_id} peer={peer} version={state_version} err={e}"
            ),
        ),
    }
}

fn record_group_state_pending(
    state: &AppState,
    group_id: &str,
    state_version: u64,
    peer_ids: &[String],
) {
    if peer_ids.is_empty() {
        return;
    }
    let now = db::now_ms();
    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
    for peer in peer_ids {
        if let Err(e) =
            db::mark_group_state_pending(&dbc, peer, group_id, state_version, now)
        {
            state.logger.warn(
                "group",
                format!(
                    "code=GROUP_STATE_ACK_PENDING_WRITE_FAILED group={group_id} peer={peer} version={state_version} err={e}"
                ),
            );
        }
    }
}

fn note_group_state_send_attempt(
    state: &AppState,
    peer: &str,
    group_id: &str,
    state_version: u64,
) {
    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = db::note_group_state_send_attempt(
        &dbc,
        peer,
        group_id,
        state_version,
        db::now_ms(),
    ) {
        state.logger.warn(
            "group",
            format!(
                "code=GROUP_STATE_ACK_RETRY_SCHEDULE_FAILED group={group_id} peer={peer} version={state_version} err={e}"
            ),
        );
    }
}

/// 资料改变时扇出，单个成员重连且资料未变时仅向该成员重投。数据落库后才允许入队。
///
/// 群主（或旧群主重投自己签过的转让）走 `db::prepare_owner_group_state_v2` 的签发/发布
/// 路径；其他当前成员在 owner 路径返回 None 时，只读回**已接受并落库**的最新封套
/// （`db::forwardable_group_state_v2`，不签发、不写库）原样转交给同群 peer。
pub(crate) async fn publish_group_state_v2(state: &AppState, group_id: &str, peer: Option<&str>) {
    let prepared = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let owner = db::prepare_owner_group_state_v2(
            &dbc,
            group_id,
            &state.device_id,
            &state.identity,
        );
        let forwarded = match &owner {
            Ok(None) => {
                db::forwardable_group_state_v2(&dbc, group_id, &state.device_id, &state.identity)
            }
            _ => Ok(None),
        };
        owner
            .and_then(|result| match result {
                Some((env, changed)) => Ok(Some((env, changed, false))),
                None => forwarded.map(|maybe| maybe.map(|env| (env, false, true))),
            })
            .and_then(|result| match result {
                Some((env, changed, forwarded)) => Ok(Some((
                    env,
                    changed,
                    forwarded,
                    db::group_transfers_v2(&dbc, group_id)?,
                ))),
                None => Ok(None),
            })
    };
    let (envelope, changed, forwarded, transfers) = match prepared {
        Ok(Some(result)) => result,
        Ok(None) => return,
        Err(e) => {
            state.logger.warn(
                "group",
                format!("code=GROUP_STATE_V2_PREPARE_FAILED group={group_id} err={e}"),
            );
            return;
        }
    };
    let recipients = {
        let known = state
            .peer_versions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        group_state_targets(&envelope.state.v2_members, &state.device_id, &known,
            if changed { None } else { peer })
    };
    // 持久待确认：整群发布/改名/换钥（changed）或全员扇出时登记全部当前成员；
    // 单成员 Hello 重投只登记该 peer。离线/尚未绑定的成员也登记，等 Hello/心跳补投。
    let pending_targets: Vec<String> = if changed || peer.is_none() {
        envelope
            .state
            .members
            .iter()
            .filter(|id| id.as_str() != state.device_id)
            .cloned()
            .collect()
    } else {
        peer.filter(|only| envelope.state.members.iter().any(|m| m == only))
            .map(str::to_string)
            .into_iter()
            .collect()
    };
    record_group_state_pending(
        state,
        group_id,
        envelope.state.state_version,
        &pending_targets,
    );
    for (id, key) in recipients {
        if group_state_peer_key(state, &id).as_deref() != Some(key.as_str()) {
            continue;
        }
        if forwarded {
            state.logger.info(
                "group",
                format!(
                    "code=GROUP_STATE_V2_FORWARDED group={group_id} peer={id} version={} issuer={}",
                    envelope.state.state_version, envelope.issuer
                ),
            );
        }
        // 新成员不应看到自己加入前的群资料。交接帧本身不再作为附件重复发送。
        let history = transfers
            .iter()
            .filter(|e| {
                e.state.state_version < envelope.state.state_version
                    && e.state
                        .v2_members
                        .iter()
                        .any(|a| a.device_id == id && a.ed25519_pubkey == key)
            })
            .cloned()
            .collect();
        let msg = Message::GroupStateV2 {
            envelope: envelope.clone(),
            transfers: history,
        };
        // 新成员必须先收到建群用的 GroupKey。若它仍待发，快照也等到下一次冲刷。
        let key_pending = state
            .pending_group_keys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .is_some_and(|groups| groups.contains(group_id));
        if key_pending || try_send(state, &id, &msg).await.is_err() {
            if let Some(hello) = state
                .peer_versions
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_mut(&id)
            {
                hello.pending_group_states.insert(group_id.to_owned());
            }
        } else {
            // 入队成功只代表帧进了本机队列；登记一次有界心跳复送，收到匹配 ACK 才收尾。
            note_group_state_send_attempt(state, &id, group_id, envelope.state.state_version);
        }
    }
}

/// 为已不在当前签名名册里的被移除者构造移除通知：发当前已落库的群主签名状态，
/// 并带上版本早于它的群主转让链，便于对方从旧锚点沿链接续。
///
/// 只发本机签发的状态（接收端要求 `sender == issuer`，中继/过期签署者不能代发）；
/// 若当前名册已经重新包含该 peer，则返回 `None`，不把“移除状态”当通知发给他。
fn removed_peer_group_state_message(
    envelope: &crate::e2ee_v2::GroupStateEnvelopeV2,
    transfers: &[crate::e2ee_v2::GroupStateEnvelopeV2],
    me: &str,
    peer: &str,
) -> Option<Message> {
    if envelope.issuer != me || envelope.state.members.iter().any(|m| m == peer) {
        return None;
    }
    let history = transfers
        .iter()
        .filter(|e| e.state.state_version < envelope.state.state_version)
        .cloned()
        .collect();
    Some(Message::GroupStateV2 {
        envelope: envelope.clone(),
        transfers: history,
    })
}

fn mark_removal_pending(state: &AppState, peer: &str, group_id: &str) {
    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = db::mark_pending_removal_state(&dbc, peer, group_id) {
        state.logger.warn(
            "group",
            format!(
                "code=GROUP_STATE_V2_REMOVAL_PENDING_WRITE_FAILED group={group_id} peer={peer} err={e}"
            ),
        );
    }
}

fn clear_removal_pending(state: &AppState, peer: &str, group_id: &str) {
    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = db::clear_pending_removal_state(&dbc, peer, group_id) {
        state.logger.warn(
            "group",
            format!(
                "code=GROUP_STATE_V2_REMOVAL_PENDING_CLEAR_FAILED group={group_id} peer={peer} err={e}"
            ),
        );
    }
}

/// 移除成员后，把当前已落库的群主签名状态定向发给被移除设备（名册已不含他、也没有他的
/// 密钥封装）。`try_send` 的 `Ok` 只代表帧进入本机队列，**不是**对方已删除本地群的送达确认
/// （GroupStateV2 没有回执帧）；所以发送前就把 `group_id` 持久化到
/// `gsv2-left-pending:{peer}` 并保留，只有当前群行/已落库状态确认通知已失效（对方已重新入群、
/// 群已不存在、或本机已不是该状态签发者）才清除。对方每次 Hello 都重投，直到确认失效 ——
/// 宁可重发一条幂等的已认证状态，也不让一次丢帧留下幽灵群。
///
/// 只读已提交的 `gsv2:{group_id}`（不在这里新签一版），所以发给对方的就是剩余成员收到的同一份
/// 最新状态。
pub(crate) async fn publish_group_state_v2_to_removed_peer(
    state: &AppState,
    group_id: &str,
    peer: &str,
) -> bool {
    let pending = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::pending_removal_state_groups(&dbc, peer)
    };
    let previously_pending = match pending {
        Ok(ids) => ids.iter().any(|id| id == group_id),
        Err(e) => {
            state.logger.warn(
                "group",
                format!(
                    "code=GROUP_STATE_V2_REMOVAL_PENDING_READ_FAILED group={group_id} peer={peer} err={e}"
                ),
            );
            return false;
        }
    };
    let loaded = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        match db::get_group_state_v2(&dbc, group_id) {
            Ok(Some(envelope)) => match db::group_transfers_v2(&dbc, group_id) {
                Ok(transfers) => Ok(Some((
                    envelope,
                    transfers,
                    db::get_group_checked(&dbc, group_id),
                ))),
                Err(e) => Err(format!("transfers: {e}")),
            },
            Ok(None) => Ok(None),
            Err(e) => Err(e),
        }
    };
    let (envelope, transfers, group) = match loaded {
        Ok(Some(found)) => found,
        Ok(None) => {
            if previously_pending {
                let group_exists = {
                    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                    matches!(db::get_group_checked(&dbc, group_id), Ok(Some(_)))
                };
                if group_exists {
                    state.logger.warn(
                        "group",
                        format!(
                            "code=GROUP_STATE_V2_REMOVAL_STATE_MISSING group={group_id} peer={peer}"
                        ),
                    );
                } else {
                    clear_removal_pending(state, peer, group_id);
                    state.logger.warn(
                        "group",
                        format!(
                            "code=GROUP_STATE_V2_REMOVAL_PENDING_DROPPED group={group_id} peer={peer} reason=group_missing"
                        ),
                    );
                }
            }
            // 没有已接受的签名状态（旧版群/从未发布成功）⇒ 没有可发的移除通知。
            return false;
        }
        Err(e) => {
            state.logger.warn(
                "group",
                format!(
                    "code=GROUP_STATE_V2_REMOVAL_STATE_READ_FAILED group={group_id} peer={peer} err={e}"
                ),
            );
            return false;
        }
    };
    let group = match group {
        Ok(group) => group,
        Err(e) => {
            // 读失败不等于“已被重新加回”：保留 pending，等下一次机会。
            if previously_pending {
                state.logger.warn(
                    "group",
                    format!(
                        "code=GROUP_STATE_V2_REMOVAL_GROUP_READ_FAILED group={group_id} peer={peer} err={e}"
                    ),
                );
            }
            return false;
        }
    };
    if group
        .as_ref()
        .is_some_and(|g| g.members.iter().any(|m| m == peer))
    {
        // 对方已被重新加回：正常成员同步会送当前状态，旧的移除通知作废。
        clear_removal_pending(state, peer, group_id);
        if previously_pending {
            state.logger.info(
                "group",
                format!(
                    "code=GROUP_STATE_V2_REMOVAL_PENDING_OBSOLETE group={group_id} peer={peer} reason=rejoined"
                ),
            );
        }
        return false;
    }
    if envelope.state.members.iter().any(|m| m == peer) {
        // 群行已不含他、已落库状态却还包含他：本次移除后的签名状态尚未推进（发布失败）。
        // 不把会让他留在群里的旧状态发出去；保留 pending，等最新状态发布后再重投。
        mark_removal_pending(state, peer, group_id);
        state.logger.warn(
            "group",
            format!("code=GROUP_STATE_V2_REMOVAL_STATE_STALE group={group_id} peer={peer}"),
        );
        return false;
    }
    if envelope.issuer != state.device_id {
        // 接收端绑定 sender == issuer；本机不是这份状态的签发者（例如已转让给新群主）时无法代发。
        state.logger.warn(
            "group",
            format!(
                "code=GROUP_STATE_V2_REMOVAL_DEFERRED group={group_id} peer={peer} reason=not_issuer issuer={}",
                envelope.issuer
            ),
        );
        return false;
    }
    let Some(msg) =
        removed_peer_group_state_message(&envelope, &transfers, &state.device_id, peer)
    else {
        state.logger.warn(
            "group",
            format!("code=GROUP_STATE_V2_REMOVAL_MESSAGE_UNAVAILABLE group={group_id} peer={peer}"),
        );
        return false;
    };
    if group_state_peer_key(state, peer).is_none() {
        // 与 publish_group_state_v2 同一把尺子：没有本次 Hello 的 v2 绑定就先不发，等 Hello 重投。
        mark_removal_pending(state, peer, group_id);
        state.logger.warn(
            "group",
            format!(
                "code=GROUP_STATE_V2_REMOVAL_DEFERRED group={group_id} peer={peer} reason=no_peer_v2_binding"
            ),
        );
        return false;
    }
    // 发送前先落盘 pending：try_send Ok 只是入队，链路随后断掉时帧会跟着队列消失。
    // 成功也保留 pending，直到对端回 `GroupStateAck`（匹配群/版本/peer）或上面的
    // 群行/名册确认它已失效；ACK 是「对方已删本地群」的直接证据。
    record_group_state_pending(
        state,
        group_id,
        envelope.state.state_version,
        &[peer.to_string()],
    );
    mark_removal_pending(state, peer, group_id);
    match try_send(state, peer, &msg).await {
        Ok(()) => {
            note_group_state_send_attempt(state, peer, group_id, envelope.state.state_version);
            state.logger.info(
                "group",
                format!(
                    "code=GROUP_STATE_V2_REMOVAL_SENT group={group_id} peer={peer} version={} pending=kept",
                    envelope.state.state_version
                ),
            );
            true
        }
        Err(e) => {
            state.logger.warn(
                "group",
                format!(
                    "code=GROUP_STATE_V2_REMOVAL_DEFERRED group={group_id} peer={peer} reason=send_failed err={e}"
                ),
            );
            false
        }
    }
}

/// Hello 时重投该 peer 离线期间错过的移除通知。只读持久化 pending 列表；helper 仅在确认
/// 通知失效（重新入群/群已删/不再由本机签发）时清除，投递成功本身不清除（无回执帧）。
async fn flush_pending_removal_states(state: &AppState, peer: &str) {
    let ids = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::pending_removal_state_groups(&dbc, peer)
    };
    match ids {
        Ok(ids) => {
            for group_id in ids {
                // 崩溃可能落在「移人/换钥事务提交」与「发布最新签名状态」之间：此时 pending
                // 已在事务内落盘，但 gsv2 还停在包含被移除者的旧版本，直接发送会被 stale 检查
                // 挡下。先走一次群主发布路径把已提交的当前名册补签成最新状态（已是最新时
                // prepare 返回 changed=false，不产生新版本也不给当前成员重复扇出），再定向重投。
                publish_group_state_v2(state, &group_id, Some(peer)).await;
                publish_group_state_v2_to_removed_peer(state, &group_id, peer).await;
            }
        }
        Err(e) => state.logger.warn(
            "group",
            format!("code=GROUP_STATE_V2_REMOVAL_PENDING_READ_FAILED peer={peer} err={e}"),
        ),
    }
}

async fn sync_group_states_after_hello(state: &AppState, peer: &str) {
    let ids = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::shared_group_ids_v2(&dbc, &state.device_id, peer)
    };
    match ids {
        Ok(ids) => {
            for id in ids {
                publish_group_state_v2(state, &id, Some(peer)).await;
            }
        }
        Err(e) => state.logger.warn(
            "group",
            format!("code=GROUP_STATE_V2_LIST_FAILED peer={peer} err={e}"),
        ),
    }
}

/// 先取走失败集合，投递再次失败会重新登记。重读当前名册，绝不缓存并重发旧封套。
async fn retry_group_states_v2(state: &AppState, peer: &str) {
    let memory_pending = state
        .peer_versions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(peer)
        .map(|v| std::mem::take(&mut v.pending_group_states))
        .unwrap_or_default();
    let now = db::now_ms();
    // 只处理到点且仍有重投预算的持久 pending；peer 已非当前成员/群已不在的旧登记直接清掉，
    // 避免每轮心跳空转。失败集合里的群若也有持久登记，合并去重。
    let mut targets: Vec<(String, u64, u32)> = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        match db::due_group_state_pending(&dbc, peer, now, db::GROUP_STATE_RETRY_MAX_ATTEMPTS) {
            Ok(due) => {
                let mut out = Vec::new();
                for (group_id, version, _attempts) in due {
                    let current = match db::get_group_state_v2(&dbc, &group_id) {
                        Ok(Some(env)) if env.state.members.iter().any(|m| m == peer) => {
                            Some(env)
                        }
                        Ok(_) => None,
                        Err(e) => {
                            state.logger.warn(
                                "group",
                                format!(
                                    "code=GROUP_STATE_ACK_STATE_READ_FAILED group={group_id} peer={peer} err={e}"
                                ),
                            );
                            continue;
                        }
                    };
                    let Some(env) = current else {
                        if let Err(e) = db::clear_group_state_pending(&dbc, peer, &group_id) {
                            state.logger.warn("group", format!("code=GROUP_STATE_PENDING_CLEAR_FAILED group={group_id} peer={peer} err={e}"));
                        }
                        continue;
                    };
                    let current_version = env.state.state_version;
                    if current_version > version
                        && db::mark_group_state_pending(
                            &dbc,
                            peer,
                            &group_id,
                            current_version,
                            now,
                        )
                        .is_err()
                    {
                        continue;
                    }
                    if let Ok(tracking) = db::group_state_ack_state(&dbc, peer) {
                        if let Some(pending) = tracking.pending.get(&group_id) {
                            out.push((group_id, pending.version, pending.attempts));
                        }
                    }
                }
                out
            }
            Err(e) => {
                state.logger.warn(
                    "group",
                    format!("code=GROUP_STATE_ACK_PENDING_READ_FAILED peer={peer} err={e}"),
                );
                Vec::new()
            }
        }
    };
    for group_id in memory_pending {
        if targets.iter().any(|(id, _, _)| *id == group_id) {
            continue;
        }
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let pending = db::group_state_ack_state(&dbc, peer)
            .ok()
            .and_then(|tracking| tracking.pending.get(&group_id).cloned());
        let Some(pending) = pending else {
            continue;
        };
        let is_member = match db::get_group_state_v2(&dbc, &group_id) {
            Ok(Some(env)) => env.state.members.iter().any(|m| m == peer),
            Ok(None) => false,
            Err(e) => {
                state.logger.warn(
                    "group",
                    format!(
                        "code=GROUP_STATE_ACK_STATE_READ_FAILED group={group_id} peer={peer} err={e}"
                    ),
                );
                continue;
            }
        };
        if !is_member {
            if let Err(e) = db::clear_group_state_pending(&dbc, peer, &group_id) {
                            state.logger.warn("group", format!("code=GROUP_STATE_PENDING_CLEAR_FAILED group={group_id} peer={peer} err={e}"));
                        }
            continue;
        }
        targets.push((group_id, pending.version, pending.attempts));
    }
    for (group_id, version, attempts) in targets {
        if group_state_peer_key(state, peer).is_none() {
            continue;
        }
        state.logger.info(
            "group",
            format!(
                "code=GROUP_STATE_V2_RETRY group={group_id} peer={peer} version={version} attempt={} trigger=heartbeat",
                attempts.saturating_add(1)
            ),
        );
        publish_group_state_v2(state, &group_id, Some(peer)).await;
    }
}

/// 登记一个待发群密钥（幂等）。
pub(crate) fn mark_pending_group_key(
    pending: &mut HashMap<String, HashSet<String>>,
    peer_id: &str,
    group_id: &str,
) {
    pending
        .entry(peer_id.to_string())
        .or_default()
        .insert(group_id.to_string());
}

/// 把「已成功入队、但还没有得到任何确认」的群钥按 peer 记进现有 `PeerVersion`。
/// 只影响心跳的一次有界复送；新 Hello 替换 `PeerVersion` 时自然清空。
fn mark_unconfirmed_group_key_in(
    versions: &mut HashMap<String, crate::state::PeerVersion>,
    peer_id: &str,
    group_id: &str,
) {
    if let Some(version) = versions.get_mut(peer_id) {
        version.unconfirmed_group_keys.insert(group_id.to_owned());
    }
}

pub(crate) fn remember_unconfirmed_group_key(state: &AppState, peer_id: &str, group_id: &str) {
    let mut versions = state
        .peer_versions
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    mark_unconfirmed_group_key_in(&mut versions, peer_id, group_id);
}

/// 取走该 peer 的待复送群钥（排序后返回）；同一批群钥只会被取走一次 ⇒ 有界。
fn take_unconfirmed_group_keys(
    versions: &mut HashMap<String, crate::state::PeerVersion>,
    peer_id: &str,
) -> Vec<String> {
    let mut ids: Vec<String> = versions
        .get_mut(peer_id)
        .map(|version| std::mem::take(&mut version.unconfirmed_group_keys))
        .unwrap_or_default()
        .into_iter()
        .collect();
    ids.sort();
    ids
}

/// 取指定 peer 的待发 group_id 快照（无登记项时为空）。
fn pending_group_key_ids(pending: &HashMap<String, HashSet<String>>, peer_id: &str) -> Vec<String> {
    match pending.get(peer_id) {
        Some(set) => set.iter().cloned().collect(),
        None => Vec::new(),
    }
}

/// 清除一个待发登记项；该 peer 的集合空了则一并移除键，避免无意义增长。
fn clear_pending_group_key(
    pending: &mut HashMap<String, HashSet<String>>,
    peer_id: &str,
    group_id: &str,
) {
    let empty = match pending.get_mut(peer_id) {
        Some(set) => {
            set.remove(group_id);
            set.is_empty()
        }
        None => false,
    };
    if empty {
        pending.remove(peer_id);
    }
}

/// 是否保留登记项等待重试：「链路不可用」与「本机读库失败」都保留；
/// 发送成功或失败原因重试无意义（非成员 / 无密钥 / 缺公钥）都清除。
fn should_retain_pending_group_key(result: &Result<(), GroupKeySendErr>) -> bool {
    matches!(
        result,
        Err(GroupKeySendErr::NoLink) | Err(GroupKeySendErr::DbUnreadable)
    )
}

/// 发钥前复核收件人与密钥，从同一份已提交名册取签名字段及邀请序号。
pub(crate) fn sign_current_group_key(state: &AppState, msg: &mut Message, raw: &[u8; 32]) -> bool {
    let mut proof = {
        let Message::GroupKey { group_id, to, from, members, admins, group_name, .. } = msg else { return false };
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if from != &state.device_id || !matches!(db::group_delivery_current(&dbc, group_id, from, to, raw), Ok(Some(true))) {
            return false;
        }
        let Ok(Some(group)) = db::get_group_checked(&dbc, group_id) else { return false };
        *members = group.members;
        *admins = group.admins;
        *group_name = group.name;
        let Ok(n) = db::invitation_number(&dbc, group_id, to) else { return false };
        let Ok(key_epoch) = db::group_key_epoch(&dbc, group_id) else { return false };
        crate::protocol::GroupKeyGrant { invitation: n, key_epoch, creator: group.creator, sig: String::new() }
    };
    let Some(bytes) = msg.group_key_signing_bytes(&proof) else { return false };
    let Message::GroupKey { grant, .. } = msg else { return false };
    proof.sig = state.identity.sign_b64(&bytes);
    *grant = Some(proof);
    true
}

async fn try_send_group_key(
    state: &AppState,
    peer_id: &str,
    group_id: &str,
) -> Result<(), GroupKeySendErr> {
    let pubkey = match resolve_effective_x25519(state, peer_id) {
        Ok(Some(pubkey)) => pubkey,
        Ok(None) => return Err(GroupKeySendErr::Fatal),
        Err(e) => {
            state.logger.warn(
                "group",
                format!("code=GROUP_KEY_PEER_READ_FAILED peer={peer_id} group={group_id} err={e}"),
            );
            return Err(GroupKeySendErr::DbUnreadable);
        }
    };
    // 名单、群钥与时钟必须来自同一份已提交状态，不能把新钥配给前一版成员。
    let (g, key, clock) = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let g = db::get_group_checked(&dbc, group_id)
            .map_err(|_| GroupKeySendErr::DbUnreadable)?
            .ok_or(GroupKeySendErr::Fatal)?;
        if !g.members.iter().any(|id| id == peer_id) || !g.members.contains(&state.device_id) {
            return Err(GroupKeySendErr::Fatal);
        }
        let key: [u8; 32] = db::get_setting_checked(&dbc, &format!("gk:{group_id}"))
            .map_err(|_| GroupKeySendErr::DbUnreadable)?
            .and_then(|s| STANDARD.decode(s).ok())
            .and_then(|b| b.try_into().ok())
            .ok_or(GroupKeySendErr::Fatal)?;
        (g, key, db::get_clock(&dbc, &format!("group:{group_id}")))
    };
    let shared = state.identity.dh(&pubkey).ok_or(GroupKeySendErr::Fatal)?;
    let sealed = crypto::seal(&shared, &key).ok_or(GroupKeySendErr::Fatal)?;
    let mut msg = Message::GroupKey {
        grant: None,
        group_id: group_id.to_string(),
        from: state.device_id.clone(),
        to: peer_id.to_string(),
        key: STANDARD.encode(&sealed),
        group_name: g.name.clone(),
        members: g.members.clone(),
        admins: g.admins.clone(),
        clock,
    };
    if !sign_current_group_key(state, &mut msg, &key) {
        return Err(GroupKeySendErr::DbUnreadable);
    }
    // try_send 返回 Err 只可能是「未建立连接」（links 无该 peer）
    try_send(state, peer_id, &msg)
        .await
        .map_err(|_| GroupKeySendErr::NoLink)
}

async fn redistribute_group_keys(state: &AppState, peer_id: &str) {
    // `db::list_groups` 返回 `Result`：读失败折成「一个群都没有」＝ 静默不再重发群密钥，
    // 而对端等的是"这个群永远解不开"（下面 requeue 那段的注释就是这个后果）。留痕后再放弃本轮。
    let groups = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        match db::list_groups(&dbc) {
            Ok(g) => g,
            Err(e) => {
                if log_throttled("group_list_read_failed", 300_000) {
                    state.logger.warn(
                        "group",
                        format!("code=GROUP_LIST_READ_FAILED 群密钥重发跳过本轮 peer={peer_id}：{e}"),
                    );
                }
                return;
            }
        }
    };
    for g in groups {
        if !g.members.contains(&peer_id.to_string()) {
            continue;
        }
        match try_send_group_key(state, peer_id, &g.id).await {
            Ok(()) => remember_unconfirmed_group_key(state, peer_id, &g.id),
            Err(GroupKeySendErr::NoLink) => {
                // announce 先于 ensure_link 执行时 link 尚未建立，此前会静默丢弃
                // 且后续 is_new/key_changed 不再触发 → 成员永久拿不到群密钥。
                // 登记待发，由建链 / Hello / 心跳的 flush_pending_group_keys 重试。
                let mut pending = state
                    .pending_group_keys
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                mark_pending_group_key(&mut pending, peer_id, &g.id);
            }
            // 缺公钥 / 非成员 / 无密钥：重试无意义，不登记
            Err(GroupKeySendErr::Fatal) => {}
            // 本机读库失败：与"链路没建好"同档 —— 保留待发，但要**说得出为什么**
            // （折成 `Fatal` 的话这一格既不再重试也没有痕迹）。
            Err(GroupKeySendErr::DbUnreadable) => {
                if log_throttled("group_key_send_db_unreadable", 300_000) {
                    state.logger.warn(
                        "group",
                        format!("code=GROUP_KEY_SEND_DB_UNREADABLE 登记待发 peer={peer_id} group={}", g.id),
                    );
                }
                let mut pending = state
                    .pending_group_keys
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                mark_pending_group_key(&mut pending, peer_id, &g.id);
            }
        }
    }
}

/// 冲刷指定 peer 的待发群密钥：仅处理该 peer，发送成功即移除登记项；
/// link 仍不可用则保留，等下一次 flush（Hello / 心跳 / 建链）重试。
/// 纯函数：这个 peer 属于哪些群 ⇒ 该给谁重发群密钥。
///
/// 判据单拎出来是为了可测：`members` 里有没有他，是唯一的事实（不看"是否已发过"，
/// 因为下面这条要的就是"每次都确保送到"）。
pub(crate) fn group_ids_containing(groups: &[crate::state::Group], peer_id: &str) -> Vec<String> {
    let mut ids: Vec<String> = groups
        .iter()
        .filter(|g| g.members.iter().any(|m| m == peer_id))
        .map(|g| g.id.clone())
        .collect();
    ids.sort();
    ids
}

/// 链路建立 / Hello 时，把该 peer 所属的群**全部重新登记**一遍密钥。
///
/// 为什么必须重发而不是"发出去过就算了"（2026-09-24 真机群不同步的根因之一）：
/// `try_send` 返回 Ok 只代表帧进了那条链路的 mpsc 队列（A1-L1 已经把这个教训写进过注释），
/// `flush_pending_group_keys` 据此清除登记 ⇒ 链路随即死掉时 GroupKey 跟着队列一起没了。
/// 而 GroupKey **没有回执帧**，旧代码只在"公钥变化 / 新节点"时才再发一次 ⇒ 密钥永久缺席，
/// 之后每一条群消息都因解不开被静默丢弃（且 msg_id 已进去重表，重发多少次都没人消费）。
/// 接收侧 `handle_group_key` 是幂等的（upsert 群与密钥），所以每次建链多一发小帧
/// 远比"这个群永远不同步"便宜。
///
/// ⚠️ 只在**拨号建链与 Hello** 调用（整份同步，含离线 backlog）、以及 announce 发现
/// 新节点/公钥变化时调用；**心跳不得调用**（否则就是 O(peers×groups) 每 5s 全量重发，
/// 违反验收 §8.9 / 场景 24）。心跳只走 `retry_unconfirmed_group_keys` + `flush_pending_group_keys`。
fn requeue_group_keys_for_peer(state: &AppState, peer_id: &str) {
    let ids = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        // 同上：读失败≠「他不属于任何群」。这一格静默的代价是"那个群以后再也不会被登记重发"，
        // 与上面这段注释描述的正是同一个后果 ⇒ 留痕后再放弃本轮。
        let groups = match db::list_groups(&dbc) {
            Ok(g) => g,
            Err(e) => {
                if log_throttled("group_requeue_read_failed", 300_000) {
                    state.logger.warn(
                        "group",
                        format!("code=GROUP_LIST_READ_FAILED 群密钥补登记跳过本轮 peer={peer_id}：{e}"),
                    );
                }
                return;
            }
        };
        group_ids_containing(&groups, peer_id)
    };
    if ids.is_empty() {
        return;
    }
    let mut pending = state
        .pending_group_keys
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let set = pending.entry(peer_id.to_string()).or_default();
    for gid in ids {
        set.insert(gid);
    }
}

pub async fn flush_pending_group_keys(state: &AppState, peer_id: &str) {
    let group_ids: Vec<String> = {
        let pending = state
            .pending_group_keys
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        pending_group_key_ids(&pending, peer_id)
    };
    for gid in group_ids {
        let result = try_send_group_key(state, peer_id, &gid).await;
        if should_retain_pending_group_key(&result) {
            // 仍无链路：保留登记项，等待下一次 flush（Hello / 心跳 / 建链）
            continue;
        }
        {
            let mut pending = state
                .pending_group_keys
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            clear_pending_group_key(&mut pending, peer_id, &gid);
        }
        // 成功入队不等于对端收到（GroupKey 无回执）：登记一次「下一轮心跳复送」。
        if result.is_ok() {
            remember_unconfirmed_group_key(state, peer_id, &gid);
        }
    }
}

/// 心跳专用：把上一轮已成功入队、尚未经一次心跳复送的群钥只向该 peer 再送一次。
///
/// 没有回执帧就无法证明对端已收到；一次有界复送覆盖「帧进了队列但链路抖动/瞬态
/// 丢帧」，成功后即从集合移除，不会退化成每轮心跳全量重发。复送遇到无链路或读库
/// 失败则转入 `pending_group_keys`，由后续心跳继续补发直到真正送出。
async fn retry_unconfirmed_group_keys(state: &AppState, peer_id: &str) {
    let ids = {
        let mut versions = state
            .peer_versions
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        take_unconfirmed_group_keys(&mut versions, peer_id)
    };
    for gid in ids {
        let result = try_send_group_key(state, peer_id, &gid).await;
        if should_retain_pending_group_key(&result) {
            let mut pending = state
                .pending_group_keys
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            mark_pending_group_key(&mut pending, peer_id, &gid);
        }
    }
}
