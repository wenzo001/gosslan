// 群密钥待发和独立的签名群资料同步；两条路径不共享成功标记。
// 从 transport.rs 搬出：`include!` 回同一模块 ⇒ 模块路径、可见性、测试全名一字不变。

/// 只认最新 Hello 成功保存的自证，且当前 peer 身份仍与它一致。无签名版本位不参与。
fn group_state_peer_key(state: &AppState, peer: &str) -> Option<String> {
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

/// 资料改变时扇出，单个成员重连且资料未变时仅向该成员重投。数据落库后才允许入队。
pub(crate) async fn publish_group_state_v2(state: &AppState, group_id: &str, peer: Option<&str>) {
    let prepared = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::prepare_owner_group_state_v2(&dbc, group_id, &state.device_id, &state.identity)
            .and_then(|result| match result {
                Some((env, changed)) => Ok(Some((
                    env,
                    changed,
                    db::group_transfers_v2(&dbc, group_id)?,
                ))),
                None => Ok(None),
            })
    };
    let (envelope, changed, transfers) = match prepared {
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
    for (id, key) in recipients {
        if group_state_peer_key(state, &id).as_deref() != Some(key.as_str()) {
            continue;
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
        }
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
    let pending = state
        .peer_versions
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_mut(peer)
        .map(|v| std::mem::take(&mut v.pending_group_states))
        .unwrap_or_default();
    for group_id in pending {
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
            Ok(()) => {}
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

/// 链路建立 / Hello / 心跳时，把该 peer 所属的群**全部重新登记**一遍密钥。
///
/// 为什么必须重发而不是"发出去过就算了"（2026-09-24 真机群不同步的根因之一）：
/// `try_send` 返回 Ok 只代表帧进了那条链路的 mpsc 队列（A1-L1 已经把这个教训写进过注释），
/// `flush_pending_group_keys` 据此清除登记 ⇒ 链路随即死掉时 GroupKey 跟着队列一起没了。
/// 而 GroupKey **没有回执帧**，旧代码只在"公钥变化 / 新节点"时才再发一次 ⇒ 密钥永久缺席，
/// 之后每一条群消息都因解不开被静默丢弃（且 msg_id 已进去重表，重发多少次都没人消费）。
/// 接收侧 `handle_group_key` 是幂等的（upsert 群与密钥），所以每次建链多一发小帧
/// 远比"这个群永远不同步"便宜。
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
        let mut pending = state
            .pending_group_keys
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        clear_pending_group_key(&mut pending, peer_id, &gid);
    }
}
