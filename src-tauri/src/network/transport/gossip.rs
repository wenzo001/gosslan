// ---------------- Gossip 处理 ----------------

// 本文件由 transport.rs 用 include! 展开进同一模块（见该文件末尾的分册登记）。
/// 新链路建立时补递一次（#77）：把窗口内替别人转发过、而当时那条链路还不存在的群信封重递。
///
/// 为什么 spawn 而不是就地 await：四个调用点全在**建链热路径**上（入站 accept、
/// 出站拨号、BLE 两条），而 `try_send` 在信道满时有界补试 500ms —— 同步等就是
/// 把握手后的第一步拖住。补递失败不另加补救：对端下一次建链还会再试，窗口本来
/// 就是有界的（这一条是"尽力补递"，不是"必达"）。
pub(crate) fn replay_group_frames_to(
    state: &std::sync::Arc<crate::state::AppState>,
    peer_id: &str,
) {
    let st = state.clone();
    let peer = peer_id.to_string();
    tokio::spawn(async move {
        let first = replay_group_frames_once(&st, &peer).await;
        if first == 0 {
            return; // 没递出去（多半是间隔门挡住了）⇒ 不占着一个 30s 的定时器
        }
        // 第二趟是**这条链路的判据本身**，不是保险丝：对端刚上线那几秒还不认识发送方
        // （`peers` 是内存态、群消息不在 TOFU 白名单里），第一趟必然被静默丢掉。
        // 2026-09-27 第一次跑 `--round=gossip-late` 就是这个形状 —— B 记了成功、C 库里 0 行。
        // 不能改成"等下一个链路事件"：对端会拒绝重复入站（实测 C 每 10s 拒一次），
        // 那等于把第二趟的触发权交给不一定会发生的时序。
        tokio::time::sleep(std::time::Duration::from_millis(
            crate::mesh::gossip_replay::REPLAY_MIN_INTERVAL_MS as u64,
        ))
        .await;
        replay_group_frames_once(&st, &peer).await;
    });
}

/// 一趟补递：取出这个 peer 此刻该补的信封、逐条发出去，返回发出去几条。
async fn replay_group_frames_once(state: &std::sync::Arc<crate::state::AppState>, peer: &str) -> usize {
    let frames = {
        let mut cache = state
            .gossip_relay
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // take_due 而不是 eligible：同一个 peer 两次补递之间要有最小间隔 ——
        // 链路会在几十秒里反复登记，每次都重发一遍既没用也费电。
        cache.take_due(peer, &state.device_id, crate::logging::now_ms())
    };
    if frames.is_empty() {
        return 0;
    }
    let mut sent = 0usize;
    for mut env in frames {
        // `eligible` 已保证 ttl >= 2 ⇒ 这里 -= 不会下溢，递出去的副本对端还能再转
        env.ttl -= 1;
        // B5：中继缓存补递属于**传递层** replay：由缓存持有者（本机）签中继补递证明；
        // 不覆盖发送方 delivery_origin/origin_sig，发送方身份签名保持不变。
        env.set_relay_replay(&state.identity, &state.device_id);
        if try_send(state, peer, &Message::Gossip { envelope: env })
            .await
            .is_ok()
        {
            sent += 1;
        }
    }
    if sent > 0 {
        state.logger.info(
            "link",
            format!(
                "补递群消息 peer={peer} 条数={sent}（窗口 {}ms）",
                crate::mesh::gossip_replay::RELAY_WINDOW_MS
            ),
        );
    }
    sent
}

/// 群信封能否被**本机消费**（= 是否允许进入第 5 步的本地处理）。
///
/// ⚠️ 这条判据**只管"消费"，不管"转发"**（2026-09-13 审计的真缺陷）。
///
/// 旧实现在这里直接 `return`，于是**非成员中继根本不会转发群消息**：
/// 三个 BLE-only 设备串成 A—B—C 时，只要 B 不在群里，A 发的群消息到 B 就没了
/// —— 而同一条链路上单聊是通的（单聊走定向 target 分支）。
/// 表现就是"BLE mesh 上群聊永远不通、私聊却正常"。
///
/// 语义边界（为什么"非成员转发"是安全的）：
/// - 群消息正文用**群密钥**对称加密，非成员没有密钥 ⇒ 解不开（`plaintext = None`），
///   转发它只是搬密文，不泄露任何内容；
/// - 是否愿意替别人转发，由**中继授权（M4）**决定（`decide_forward`），不靠这条判据；
/// - `sender` 必须在成员表里：签名只证明"是谁发的"，不证明"发送者有权把人拉进群"，
///   所以伪造者发的群信封即使广播过来，本机也不消费它。
pub(crate) fn group_envelope_consumable(
    kind: &GossipKind,
    members: &[String],
    me: &str,
    sender: &str,
) -> bool {
    if !matches!(kind, GossipKind::Group) {
        return true;
    }
    // 成员表为空 = 旧端 / 早期实现发的群信封，保持兼容（与旧代码同口径）
    if members.is_empty() {
        return true;
    }
    members.iter().any(|m| m == me) && members.iter().any(|m| m == sender)
}

fn mention_lead(ch: Option<char>) -> bool {
    ch.map_or(true, |c| c.is_whitespace() || c == ']')
}

fn mention_tail(ch: Option<char>) -> bool {
    ch.map_or(true, |c| {
        c.is_whitespace()
            || matches!(
                c,
                '，' | '。'
                    | '！'
                    | '？'
                    | '；'
                    | '：'
                    | '、'
                    | ','
                    | '.'
                    | '!'
                    | '?'
                    | ';'
                    | ':'
                    | ')'
                    | '）'
                    | '】'
                    | '》'
                    | '"'
                    | '\''
                    | ']'
            )
    })
}

pub(crate) fn text_mentions_token(text: &str, token: &str) -> bool {
    if token.is_empty() {
        return false;
    }
    for (at, ch) in text.char_indices() {
        if ch != '@' {
            continue;
        }
        let before = text[..at].chars().next_back();
        if !mention_lead(before) {
            continue;
        }
        let rest = &text[at + 1..];
        if !rest.starts_with(token) {
            continue;
        }
        let after = rest[token.len()..].chars().next();
        if mention_tail(after) {
            return true;
        }
    }
    false
}

fn gossip_mentions_me(
    kind: &str,
    content: &str,
    mentions: Option<&[String]>,
    me: &str,
    my_name: &str,
) -> bool {
    if kind == "text" {
        if text_mentions_token(content, "所有人") {
            return true;
        }
        if let Some(ids) = mentions {
            return !me.is_empty() && ids.iter().any(|id| id == me);
        }
        return text_mentions_token(content, my_name.trim());
    }
    if kind == "todo" || kind == "todo_update" {
        return serde_json::from_str::<crate::protocol::TodoPayload>(content)
            .map(|todo| !me.is_empty() && todo.assignees.iter().any(|id| id == me))
            .unwrap_or(false);
    }
    false
}

/// 替别人转发的**每秒**上限（2026-10-29 审计 SEC-05）。
///
/// 为什么是一个数而不是"每源一张表"：每源表要淘汰、且能被"造很多 sender_id"绕过；
/// 本机总转发量才是我要保护的资源。100/s 远高于正常用量（三节点群里个位数/秒），
/// 只有"被当转发器狂灌"才会撞到。
pub(crate) const RELAY_FORWARD_PER_SEC: u32 = 100;

/// 这一帧还能不能代为转发（纯函数，可单测）：同一秒内计数未到上限即可。
pub(crate) fn relay_forward_allowed(window_start_s: i64, count_in_window: u32, now_s: i64) -> bool {
    if now_s != window_start_s {
        return true; // 新的一秒 ⇒ 计数归零
    }
    count_in_window < RELAY_FORWARD_PER_SEC
}

/// 「这一帧登记了但没消费成功，要不要撤销去重」的**唯一**判据（纯函数，可单测）。/// 「这一帧登记了但没消费成功，要不要撤销去重」的**唯一**判据（纯函数，可单测）。
///
/// 两个放行条件：
/// - `decrypt_failed`：解不开（缺群密钥 / 缺对端 X25519）⇒ 补发重入，等密钥到了再消费；
/// - 三者同时成立（`addressed_to_me && kind_consumable && !group_consumable`）：
///   解开了、但信封自报的成员表说「本机这次不该消费」—— 这一格 2026-10-29 审计 STB-04 抓到
///   原先**不撤销**去重 ⇒ 之后每一份补发都被判 Duplicate，消息永久进不来。
///
/// 替别人转发的密文本来就不该撤销（撤销只会放大噪声）：`addressed_to_me=false` 一律不放行。
pub(crate) fn retry_allowed_for_this_frame(
    decrypt_failed: bool,
    addressed_to_me: bool,
    kind_consumable: bool,
    group_consumable: bool,
) -> bool {
    if !addressed_to_me || !kind_consumable {
        return false;
    }
    decrypt_failed || !group_consumable
}

/// 撤销一次「已登记但没消费成功」的去重（补发重入）。/// 撤销一次「已登记但没消费成功」的去重（补发重入）。
///
/// 去重登记发生在解密/落库**之前**（防止伪造 id 污染 Bloom），而发送方补发的是**同一个
/// 信封**（outbox 存的就是签名后的原始 payload）⇒ 不撤销的话，第一次没消费成功就等于
/// 之后每一份补发都被判 `Duplicate`，这条消息永远进不来（直到进程重启）。
///
/// 两张表都要撤：`MeshRouter` 的帧级去重在外层，`GossipEngine` 的 message_id 去重在里层。
fn allow_message_retry(state: &AppState, message_id: &str, why: &'static str) {
    state
        .mesh_router
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .allow_retry(message_id);
    state
        .gossip
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .allow_retry(message_id);
    if log_throttled(why, 5_000) {
        state.logger.warn(
            "chat",
            format!("已放行补发重入 msg={message_id} reason={why}"),
        );
    }
}

/// 入站信封的会话归属（唯一定义点）。
///
/// 群聊的会话键只能来自 `group_id`；`sender_id` 是「谁说的」，不是「说在哪个会话」。
/// 目标缺失/空白时返回 `None`，由调用方丢弃并留痕 —— **不许**回退到 `group:` 或单聊。
pub(crate) struct InboundConversation {
    pub conv_id: String,
    pub kind: &'static str,
    /// 仅群聊有值；供群名/边界等后续步骤复用，避免再从 `sender_id` 猜。
    pub group_id: Option<String>,
}

pub(crate) fn inbound_conversation(
    kind: &GossipKind,
    group_id: Option<&str>,
    sender_id: &str,
) -> Option<InboundConversation> {
    match kind {
        GossipKind::Chat => Some(InboundConversation {
            conv_id: sender_id.to_string(),
            kind: "single",
            group_id: None,
        }),
        GossipKind::Group => {
            // 只判空白，不改写目标本身：群 id 是身份，不是展示文本。
            let gid = group_id.filter(|g| !g.trim().is_empty())?;
            Some(InboundConversation {
                conv_id: format!("group:{gid}"),
                kind: "group",
                group_id: Some(gid.to_string()),
            })
        }
        _ => None,
    }
}

pub(crate) fn receipt_identity_matches(
    stored: &crate::db::MessageReceiptIdentity,
    env: &GossipEnvelope,
    me: &str,
) -> bool {
    let Some(target) = inbound_conversation(&env.kind, env.group_id.as_deref(), &env.sender_id)
    else {
        return false;
    };
    stored.conv_id == target.conv_id
        && stored.sender_id == env.sender_id
        && stored.receiver_id == me
}

async fn send_gossip_receipt(state: &AppState, env: &GossipEnvelope) {
    static DROP_FIRST: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    if std::env::var("GOSSLAN_E2E_DROP_FIRST_GOSSIP_ACK").as_deref() == Ok("1")
        && DROP_FIRST
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::SeqCst,
                std::sync::atomic::Ordering::SeqCst,
            )
            .is_ok()
    {
        state.logger.warn(
            "ack",
            format!(
                "code=GOSSIP_ACK_FAULT_DROPPED kind={:?} msg={} （E2E 丢弃首条 Gossip Ack）",
                env.kind, env.message_id
            ),
        );
        return;
    }
    if env.kind == GossipKind::Group {
        let ack = Message::GroupAck {
            group_id: env.group_id.clone().unwrap_or_default(),
            msg_id: env.message_id.clone(),
            from: state.device_id.clone(),
        };
        let _ = try_send(state, &env.sender_id, &ack).await;
        return;
    }
    let payload = serde_json::json!({ "msg_id": env.message_id }).to_string();
    let payload_b64 = STANDARD.encode(payload.as_bytes());
    let mut ack_env = {
        let gossip = state.gossip.lock().unwrap_or_else(|e| e.into_inner());
        gossip.build_envelope(
            &state.identity,
            &state.device_id,
            GossipKind::ChatAck,
            None,
            None,
            &payload_b64,
            db::now_ms(),
            0,
        )
    };
    ack_env.encrypted = false;
    ack_env.target = Some(env.sender_id.clone());
    ack_env.sender_sig = state.identity.sign_b64(&ack_env.signing_bytes());
    if state.has_link(&env.sender_id).await {
        let _ = try_send(
            state,
            &env.sender_id,
            &Message::Gossip { envelope: ack_env },
        )
        .await;
    } else {
        broadcast_gossip(state, ack_env).await;
    }
}

async fn ack_persisted_gossip(state: &AppState, env: &GossipEnvelope) {
    if env
        .target
        .as_deref()
        .is_some_and(|target| target != state.device_id.as_str())
    {
        return;
    }
    let Some(target) = inbound_conversation(&env.kind, env.group_id.as_deref(), &env.sender_id)
    else {
        return;
    };
    if env.kind == GossipKind::Group
        && !group_envelope_consumable(
            &env.kind,
            &env.group_members,
            &state.device_id,
            &env.sender_id,
        )
    {
        allow_message_retry(state, &env.message_id, "duplicate_not_consumable");
        return;
    }
    let lookup = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::message_receipt_identity(&dbc, &env.message_id)
    };
    match lookup {
        Ok(Some(identity)) if receipt_identity_matches(&identity, env, &state.device_id) => {
            state.logger.info(
                "ack",
                format!(
                    "code=GOSSIP_DUPLICATE_ACK kind={:?} conv={} msg={}",
                    env.kind, target.conv_id, env.message_id
                ),
            );
            send_gossip_receipt(state, env).await;
        }
        Ok(Some(_)) => {
            state.logger.warn(
                "ack",
                format!(
                    "code=GOSSIP_RECEIPT_IDENTITY_CONFLICT kind={:?} expected_conv={} msg={} —— 已有同名消息属于其他会话，不确认",
                    env.kind, target.conv_id, env.message_id
                ),
            );
        }
        Ok(None) => {
            allow_message_retry(state, &env.message_id, "duplicate_not_persisted");
        }
        Err(e) => {
            state.logger.warn(
                "ack",
                format!(
                    "code=GOSSIP_RECEIPT_LOOKUP_FAILED msg={} err={e} —— 不确认，放行补发重入",
                    env.message_id
                ),
            );
            allow_message_retry(state, &env.message_id, "receipt_lookup_failed");
        }
    }
}

async fn cancel_local_recall_transfer(state: &std::sync::Arc<crate::state::AppState>, target: &str) {
    crate::commands::cancel_transfer_for_recalled_message(
        state,
        target,
        crate::commands::CancelNotify::LocalOnly,
    )
    .await;
}

pub(crate) async fn replay_pending_recalls_for_group(
    state: &std::sync::Arc<crate::state::AppState>,
    group_id: &str,
) {
    let conv_id = format!("group:{group_id}");
    let applied = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::replay_pending_group_recalls(&dbc, &conv_id, db::now_ms())
    };
    match applied {
        Ok(targets) => {
            for target in targets {
                let _ = state.app.emit("message-recalled", &target);
                cancel_local_recall_transfer(state, &target).await;
            }
        }
        Err(e) => {
            state.logger.warn(
                "chat",
                format!("code=RECALL_REPLAY_GROUP_FAILED group={group_id} err={e}"),
            );
        }
    }
}

/// peers 里查不到的发送方，能否按 kind 建立信任。
///
/// 唯一判定点（`handle_gossip` 的 sender_trusted 与回归测试共用）：
/// - `friend_ed25519 = Some`（friends 表在册且绑过键）⇒ **只认绑定值**，任何 kind
///   都不给 TOFU —— friends 是持久化身份锚，「重启后 peers 为空」不是放行冒充的理由；
/// - 不在册、或旧行键列为 NULL ⇒ 只放行 Presence（节点可见性）与加好友流程的
///   FriendRequest/FriendAccept（它们本来就来自陌生节点），其余（Chat/Group/回执）
///   仍然拒绝。NULL 键好友的宽容行为与修复前一致，避免误伤旧数据。
fn gossip_trust_for_unpeer_sender(
    kind: &GossipKind,
    friend_ed25519: Option<&str>,
    env_ed25519: &str,
) -> bool {
    if let Some(stored) = friend_ed25519 {
        return stored == env_ed25519;
    }
    matches!(
        kind,
        GossipKind::Presence
            | GossipKind::FriendRequest
            | GossipKind::FriendAccept
            | GossipKind::FriendRequestWithdraw
            | GossipKind::FriendRequestWithdrawAck
    )
}

/// 本机可继续转发时，转发信封应带的 TTL；`None` = 不再转发。
///
/// 唯一真相是 [`MeshRouter::on_receive`] 的 Forward 决策（`max_ttl` 裁剪 + 递减）。
/// TTL 不在 Ed25519 签名范围内，绝不能拿信封自报的 `env.ttl` 直接减一 ——
/// 对端自报 255 时那就是一条能跨 254 跳扩散的信封（设计上限 6）。
fn forward_ttl_from(decision: &ForwardDecision) -> Option<u8> {
    match decision {
        ForwardDecision::Forward { frame, .. } => Some(frame.ttl),
        _ => None,
    }
}

/// **Case A 的唯一判据**（纯函数）：这封跨跳 `FriendAccept` 能不能当身份锚点的证明。
///
/// 必须同时满足：
/// 1. 信封回显的 `request_id` 非 0（老端发的是 `{}` ⇒ 无法关联，只能退回 Case B）；
/// 2. 它等于**本机** `pending_out_requests` 里那条申请的 id —— 那个 id 只在申请信封的
///    加密载荷里，只有被申请的那台机器解得开 ⇒ 回显它证明「收到并解密了我那条申请」；
/// 3. 若本机已给这位好友绑过 x25519，信封自报的 x25519 必须与它一致。
///
/// 第 2 条是这条判据的**全部价值**：Ed25519 验签只证明「持有这把私钥」，
/// 不证明「这就是 sender_id 那个人」。没有本机发起记录做绑定点，验签通过的自签信封
/// 等于给冒充开门 —— 所以宁可退回 Case B（验签 + 既有 x25519 锚点），也不直接绑身份。
pub(crate) fn accept_proves_friend_anchor(
    echoed_request_id: i64,
    pending_request_id: Option<i64>,
    bound_x25519: Option<&str>,
    env_x25519: &str,
) -> bool {
    if echoed_request_id == 0 {
        return false;
    }
    let Some(pending) = pending_request_id else {
        return false;
    };
    if pending != echoed_request_id {
        return false;
    }
    match bound_x25519 {
        Some(bound) => bound == env_x25519,
        None => true,
    }
}

/// **Case B 的唯一判据**（纯函数）：历史 NULL 好友能不能从验签通过的 Gossip 信封补锚。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FriendAnchorBinding {
    /// 不是好友，或 ed25519 已经绑过：本机制不适用（走既有信任门）。
    NotApplicable,
    /// 行存在、ed25519 为 NULL，且信封自报的 x25519 与已绑定值一致 ⇒ 可补锚。
    BindToExistingX25519,
    /// 行存在、ed25519 为 NULL，但信封自报的 x25519 与已绑定值**不一致** ⇒ 拒绝。
    X25519Mismatch,
    /// 行存在、两把钥匙都 NULL ⇒ 没有任何既有锚点可比对 ⇒ 拒绝（纯 TOFU = 允许冒充）。
    Unanchored,
}

pub(crate) fn friend_anchor_binding_decision(
    friend: Option<&(Option<String>, Option<String>)>,
    env_x25519: &str,
) -> FriendAnchorBinding {
    let Some((bound_x25519, bound_ed25519)) = friend else {
        return FriendAnchorBinding::NotApplicable;
    };
    if bound_ed25519.is_some() {
        return FriendAnchorBinding::NotApplicable;
    }
    match bound_x25519.as_deref() {
        Some(bound) if bound == env_x25519 => FriendAnchorBinding::BindToExistingX25519,
        Some(_) => FriendAnchorBinding::X25519Mismatch,
        None => FriendAnchorBinding::Unanchored,
    }
}

/// 本应是明文、却带着 `encrypted=true` 的信封（异常形状）：留码后丢弃。
///
/// 单独成函数是为了让这三处 `return` 有同一个名字 —— Block 4 的要求是
/// "不许有静默 return"：即便这是协议异常，也必须让拿诊断包的人看到它存在。
fn log_unexpected_encrypted(
    state: &AppState,
    env: &GossipEnvelope,
    which: &'static str,
) {
    // 恶意节点可以靠这类形状刷屏，节流 5s；任何一个窗口里都至少留得下一行。
    if !crate::logging::log_throttled("gossip_unexpected_encrypted_log", 5_000) {
        return;
    }
    state.logger.warn(
        "gossip",
        format!(
            "code=GOSSIP_UNEXPECTED_ENCRYPTED kind={:?} shape={which} sender={} msg={} \
             —— 该类型本应明文，却带 encrypted=true，丢弃",
            env.kind, env.sender_id, env.message_id
        ),
    );
}

/// 一条中继收尾回执落到**本机发送台账**上的结局。
///
/// 逐档分开是因为"没写成"有四种完全不同的含义（见 `db::TransferUpsert` 的注释）：
/// 未知单 / 缺码 / 终态契约挡住 都不该被压成"失败"或"成功"。
#[derive(Debug, PartialEq, Eq)]
enum RelayReceiptApply {
    /// 成功 ⇒ `sent` 升到 `done`（回填 `file-done` 需要的三格）。
    Delivered {
        name: String,
        size: u64,
        path: String,
    },
    /// 失败 ⇒ 撤回，`code` 原样透传（具名码，前端按词典翻译）。
    Failed { code: String },
    /// 失败回执却缺具名码：畸形帧，**不新增失败判定**（发送侧维持现状）。
    IgnoredMissingCode,
    /// 台账里没有这一单，或方向/对端对不上：不是本机发出的那一单，忽略。
    IgnoredUnknown,
    /// 终态契约挡住（已 done / 取消墓碑）：该挡，但要留痕。
    Refused { reason: String },
}

/// 把回执应用到发送台账。**只认 `send` 方向且 `peer_id` 与信封发送方一致的行** ——
/// `transfer_id` 是对端给的，若不核对方向/对端，任何好友都能凭一个 id 改写本机的接收台账。
/// 成功回执还要求字节数与台账一致（老载荷没有 `size` ⇒ 0 视为未声明，跳过这项核对）。
fn apply_relay_file_receipt(
    conn: &rusqlite::Connection,
    peer_id: &str,
    p: &crate::protocol::FileRelayReceiptPayload,
) -> RelayReceiptApply {
    let Some(target) = db::transfer_receipt_target(conn, &p.transfer_id) else {
        return RelayReceiptApply::IgnoredUnknown;
    };
    if target.direction != "send" || target.peer_id != peer_id {
        return RelayReceiptApply::IgnoredUnknown;
    }
    if p.success && p.size != 0 && p.size != target.size {
        return RelayReceiptApply::Refused {
            reason: format!("回执字节数 {} 与台账 {} 不一致", p.size, target.size),
        };
    }
    let code = match p.fail_code.as_deref().map(str::trim) {
        Some(c) if !c.is_empty() => c.to_string(),
        _ if p.success => String::new(),
        _ => return RelayReceiptApply::IgnoredMissingCode,
    };
    let (status, progress) = if p.success {
        ("done", 1.0)
    } else {
        ("failed", 0.0)
    };
    match db::upsert_transfer(
        conn,
        &p.transfer_id,
        peer_id,
        &target.name,
        target.size,
        "send",
        status,
        target.path.as_deref(),
        progress,
    ) {
        Ok(db::TransferUpsert::Applied | db::TransferUpsert::Idempotent) => {
            if p.success {
                RelayReceiptApply::Delivered {
                    name: target.name,
                    size: target.size,
                    path: target.path.unwrap_or_default(),
                }
            } else {
                RelayReceiptApply::Failed { code }
            }
        }
        Ok(refused) => RelayReceiptApply::Refused {
            reason: refused
                .refusal()
                .unwrap_or_else(|| "未知拒绝".to_string()),
        },
        Err(e) => RelayReceiptApply::Refused {
            reason: format!("写台账失败: {e}"),
        },
    }
}

async fn handle_gossip(state: &Arc<AppState>, peer_id: &str, env: GossipEnvelope) {
    // Gossip 可经第三方转发，不能仅凭信封内自报的 Ed25519 公钥建立身份。
    // 公钥必须先由 Discovery/Hello 绑定到同一个 device_id；若已知 X25519
    // 公钥也发生变化，同样拒绝，避免冒充好友或污染 E2EE 密钥缓存。
    // peers 快照必须在 db 锁**之前**取完并放锁：`peers` 与 `db` 是两把独立的
    // std Mutex，而下面 None 分支要读 friends 表（db）。本函数在每条 Gossip 的接收
    // 热路径上，若持 peers 求 db，就与 Hello 路径的 db→peers 构成 ABBA ——
    // 重启后 `peers` 为空，第一封 Gossip 必走 None 分支，正是最容易撞上的时刻。
    let peer_anchor = {
        let peers = state.peers.lock().unwrap_or_else(|e| e.into_inner());
        // ⚠️ 必须走 `verified_peer_anchor`（只认验签过的条目）：这里原先直接读 peers 的公钥，
        // 而 peers 那条记录可以被**未签名**的 UDP announce 写入 ⇒ 锚点比对用的是攻击者的键。
        // 未验签 ⇒ `None` ⇒ 走下面的 friends 表锚点（持久），跨跳好友不受影响。
        verified_peer_anchor(peers.get(&env.sender_id))
    };
    // 供 Block 4 的拒绝码区分「认识但键不符」与「根本不认识」：
    // `peer_anchor` 下面会被 `match` 移走，这里先留一个读数。
    let peer_anchor_present = peer_anchor.is_some();
    // friends 表那份**持久化**锚点：一次读取供下面两处共用（信任门 + Case B 补锚）。
    // 读失败折成 `None`（`get_friend_pubkeys` 的既有口径）⇒ 落进"不认识"分支，
    // 而那个分支对 Chat 一律拒绝 —— 失败关闭，不会因为一次读抖动放行任何人。
    let friend_keys = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_friend_pubkeys(&dbc, &env.sender_id)
    };
    let mut sender_trusted = {
        if env.sender_id == state.device_id {
            false
        } else {
            match peer_anchor {
                // 已认识：公钥必须匹配（无论是直连还是跨跳转发），防冒充。
                Some((ed25519, x25519)) => {
                    let direct_peer = peer_id == env.sender_id;
                    (ed25519.as_deref() == Some(env.sender_ed25519.as_str())
                        || (direct_peer && ed25519.is_none()))
                        && (x25519
                            .as_deref()
                            .map_or(true, |key| key == env.sender_pubkey)
                            || (direct_peer && x25519.is_none()))
                }
                // 未认识（peers 里查不到）。⚠️ peers 是**内存态**，进程重启后为空、
                // 好友恰好不在线时也会缺席 —— 「不在 peers」不等于「陌生节点」。
                // friends 表才是持久化的身份锚：已在册的 id 一律按绑定的 ed25519 判，
                // 不给 Presence/FriendRequest/FriendAccept 留 TOFU 后门
                //（2026-09-19 审计 P0#3：此前攻击者可用自签信封冒充重启后缺席的好友）。
                None => gossip_trust_for_unpeer_sender(
                    &env.kind,
                    friend_keys.as_ref().and_then(|(_, e)| e.as_deref()),
                    &env.sender_ed25519,
                ),
            }
        }
    };
    // 验签结果缓存：Case B 需要在信任门之前验一次，第 1 步不必再付一次同样的成本。
    let mut envelope_verified: Option<bool> = None;
    if !sender_trusted {
        // ---------------- Block 1 / Case B：历史 NULL 好友补锚 ----------------
        //
        // 典型现场（RC-1）：跨跳好友的 `friends.ed25519_pubkey` 永远是 NULL ——
        // 只有验签通过的直连 Hello 才会写它，而纯中继的好友从来没有 Hello。
        // 于是这个人在信任门这里被判"未验签的陌生人"，Chat/ChatAck 全被静默丢掉，
        // 双向都断，120s 后变成 `OUTBOX_EXPIRED`。
        //
        // 允许从**验签通过的 Gossip 信封**补这一格，但四条同时满足：
        //   ① 该行存在且 ed25519 为 NULL（fill-only，绝不覆盖已有值）；
        //   ② 该行已有 x25519 时，信封自报值必须与它相等（唯一可用的既有锚点）；
        //   ③ 两把钥匙都 NULL ⇒ 拒绝（没有任何可比对的锚点，纯 TOFU 等于允许冒充）；
        //   ④ 绑定成功必须**可见**：会话系统提示 + `code=FRIEND_ANCHOR_BOUND`。
        //
        // 安全理由：验签只证明「持有该 ed25519 私钥」，不证明「这就是 sender_id 那个人」。
        // 所以必须有既有锚点（x25519）做绑定点 —— 这也是为什么两把都 NULL 时必须拒绝。
        let decision = friend_anchor_binding_decision(
            friend_keys.as_ref(),
            &env.sender_pubkey,
        );
        match decision {
            FriendAnchorBinding::BindToExistingX25519 => {
                // 只在**该绑**的时候付一次验签成本：陌生人 / 已锚定的好友都走不到这里。
                let verified = {
                    let gossip = state.gossip.lock().unwrap_or_else(|e| e.into_inner());
                    gossip.verify_envelope(&env)
                };
                envelope_verified = Some(verified);
                if verified {
                    {
                        // 只填空位（`update_friend_pubkeys` 的 COALESCE），
                        // 与下面第 2 步"只写 x25519"那处调用刻意分开 —— 两处语义不同。
                        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                        if let Err(e) = db::update_friend_pubkeys(
                            &dbc,
                            &env.sender_id,
                            None,
                            Some(&env.sender_ed25519),
                        ) {
                            crate::logging::log_write_failure(
                                &state.logger,
                                "update_friend_pubkeys",
                                e,
                            );
                        }
                    }
                    state.logger.info(
                        "friend",
                        format!(
                            "code=FRIEND_ANCHOR_BOUND source=gossip peer={} kind={:?} \
                             —— 该好友的身份锚点此前为 NULL，已按既有 x25519 锚点补绑",
                            env.sender_id, env.kind
                        ),
                    );
                    // ③ 必须可见：会话里留一条系统提示（安全码随之从"未验证"变为可查看）。
                    crate::commands::insert_system_message(
                        state,
                        &env.sender_id,
                        "已确认对方身份密钥（此前未验证）",
                    );
                    let _ = state.app.emit("friend-anchor-bound", &env.sender_id);
                    sender_trusted = true;
                } else {
                    state.logger.warn(
                        "friend",
                        format!(
                            "code=FRIEND_ANCHOR_SIGNATURE_INVALID source=gossip peer={} kind={:?} \
                             —— 补锚用的信封验签失败，拒绝绑定",
                            env.sender_id, env.kind
                        ),
                    );
                }
            }
            FriendAnchorBinding::X25519Mismatch => {
                state.logger.warn(
                    "friend",
                    format!(
                        "code=FRIEND_ANCHOR_X25519_MISMATCH source=gossip peer={} kind={:?} \
                         —— 信封自报 x25519 与已绑定值不一致，拒绝补锚",
                        env.sender_id, env.kind
                    ),
                );
            }
            FriendAnchorBinding::Unanchored => {
                // ④ 两把钥匙都 NULL：拒绝绑定，但**不许静默丢弃** ——
                // 这条消息的处理结果记为「未送达（身份未验证）」，并在会话里如实提示。
                if crate::logging::log_throttled("friend_anchor_unanchored_log", 60_000) {
                    state.logger.warn(
                        "friend",
                        format!(
                            "code=FRIEND_ANCHOR_UNANCHORED peer={} kind={:?} \
                             —— 该好友两把公钥都为空，无任何既有锚点可比对，拒绝绑定\
                             （消息记为未送达：身份未验证）",
                            env.sender_id, env.kind
                        ),
                    );
                }
                if crate::logging::log_throttled("friend_anchor_unanchored_notice", 300_000) {
                    crate::commands::insert_system_message(
                        state,
                        &env.sender_id,
                        "有一条消息未送达（对方身份未验证）：对方的身份密钥还没有任何可比对的锚点。让对方重新添加你一次，或等双方成功直连一次后再发。",
                    );
                    let _ = state.app.emit("message-undelivered", &env.sender_id);
                }
            }
            FriendAnchorBinding::NotApplicable => {}
        }
    }
    if !sender_trusted {
        // Block 4（可诊断性）：信任门**必留一行码**，不许再静默 return。
        // 今天这次排查最大的障碍就是这里什么都不写 —— 三台机器各有日志，
        // 而"消息到底死在哪一步"在日志里查不出来。
        //
        // 码形状与 `diagnostics::top_error_codes` 对齐：`code=<大写蛇形>`，
        // 导出诊断包时会自动进头部 Top-10 表（无需另加登记）。
        //
        // `anchor=` 取值（拿包的人据此直接分诊）：
        //   none         —— 不在好友表、peers 里也没有验签过的锚点（真正的陌生人）
        //   friend_bound —— friends 表有绑定过的 ed25519，但和信封自报值不符（疑似冒充/重装）
        //   peer_verified—— peers 里有验签过的条目，但键不符
        //   self         —— sender_id 就是本机（回环/伪造）
        let anchor = if env.sender_id == state.device_id {
            "self"
        } else if peer_anchor_present {
            "peer_verified"
        } else if friend_keys.as_ref().is_some_and(|(_, e)| e.is_some()) {
            "friend_bound"
        } else {
            "none"
        };
        state.logger.warn(
            "gossip",
            format!(
                "code=GOSSIP_TRUST_REJECT kind={:?} sender={} anchor={anchor} msg={} \
                 —— 未通过入站信任门，本机不消费这条信封",
                env.kind, env.sender_id, env.message_id
            ),
        );
        return;
    }
    // 直连 TCP 对端在 Hello 中没有携带公钥时，首次合法 Gossip 可完成 TOFU
    // 绑定；之后所有经中继或直连的信封都必须匹配这组键。
    if peer_id == env.sender_id {
        let mut peers = state.peers.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = peers.get_mut(&env.sender_id) {
            if p.ed25519_pubkey.is_none() {
                p.ed25519_pubkey = Some(env.sender_ed25519.clone());
            }
            if p.x25519_pubkey.is_none() {
                p.x25519_pubkey = Some(env.sender_pubkey.clone());
            }
        }
    }
    // 1. 先验签，再进入去重缓存。否则攻击者可以用伪造的唯一 message_id
    // 污染 Bloom/LRU，甚至抢先占用真实消息的 id 造成合法消息被丢弃。
    // 块返回值 = 本机可继续转发的 TTL（None = 不再转发），供第 4 步使用。
    let mesh_forward_ttl = {
        let verified = {
            let gossip = state.gossip.lock().unwrap_or_else(|e| e.into_inner());
            match envelope_verified {
                Some(v) => v,
                None => gossip.verify_envelope(&env),
            }
        };
        if !verified {
            state.logger.warn(
                "gossip",
                format!(
                    "code=GOSSIP_SIGNATURE_INVALID kind={:?} sender={} msg={} \
                     —— 信封 Ed25519 验签失败，丢弃（未消费）",
                    env.kind, env.sender_id, env.message_id
                ),
            );
            return;
        }
        // Mesh 层：**全局去重 + TTL 判定**（§15 / §16 / §17）。
        //
        // 必须在**验签之后**才登记去重表，否则攻击者可用伪造的 frame_id 污染
        // Bloom，抢先占用真实帧的 id 造成合法消息被丢弃 —— 与上面 GossipEngine
        // 的防护同理。
        //
        // ⚠️ 这里**只判定不转发**：真正的多跳转发在下面第 4 步（`decide_forward` +
        // `choose_fanout`）。历史上这里还有一条由 `MeshRouter::relay_enabled` 门控的
        // 转发路径（默认关闭、生产从不调用），2026-09-12 已删除 ——
        // **中继授权的唯一真相是 `settings.relay_policy`**（ADR-0016），
        // 接 BLE 时不要再复制第二份转发记账。
        //
        // 转发出去的信封 TTL **只能取自这里的 Forward 决策**（`max_ttl` 裁剪 + 递减）。
        // TTL 不参与 Ed25519 签名（`protocol.rs` 的 signing_bytes），对端可自报 255；
        // 旧写法用 `env.ttl - 1` 重建信封 ⇒ 一条 Gossip 能跨 254 跳扩散（设计上限 6）。
        let decision = {
            let mut router = state.mesh_router.lock().unwrap_or_else(|e| e.into_inner());
            let frame = MeshFrame {
                frame_id: env.message_id.clone(),
                source_node_id: env.sender_id.clone(),
                destination: MeshDestination::Broadcast,
                ttl: env.ttl,
                kind: MeshFrameKind::Gosslan,
                // 转发在别处做，这里只需要元数据（MeshRouter 不解析载荷，P-A03）
                payload: Vec::new(),
            };
            let decision = router.on_receive(frame, &state.device_id);
            drop(router);
            decision
        };
        let mesh_ttl = match decision {
            ForwardDecision::Drop(reason) => {
                // Presence 的 Duplicate 是 gossip 多路径广播的**常态**（同一节点通告从多条
                // 路径到达），不是故障 ⇒ 每 `log.presence_dup_sample_ms`（默认 10 分钟）
                // 最多一条汇总，带 `suppressed=N`。其余 reason（TTL 等）与 Chat/Group 的
                // Duplicate（可能意味着重复投递）保持原样，不一起降级。
                let presence_dup =
                    reason == DropReason::Duplicate && matches!(env.kind, GossipKind::Presence);
                let allowed = if presence_dup {
                    crate::logging::log_throttled_counted(
                        "gossip_mesh_drop_presence_dup",
                        state.logger.policy().presence_dup_sample_ms,
                    )
                } else if crate::logging::log_throttled("gossip_mesh_drop_log", 5_000) {
                    Some(0)
                } else {
                    None
                };
                if let Some(suppressed) = allowed {
                    if presence_dup {
                        state.logger.warn(
                            "gossip",
                            format!(
                                "code=GOSSIP_MESH_DROP kind={:?} sender={} msg={} reason={reason:?} \
                                 ttl={} suppressed={suppressed} —— 网格层判定丢弃，本机不消费",
                                env.kind, env.sender_id, env.message_id, env.ttl
                            ),
                        );
                    } else {
                        state.logger.warn(
                            "gossip",
                            format!(
                                "code=GOSSIP_MESH_DROP kind={:?} sender={} msg={} reason={reason:?} \
                                 ttl={} —— 网格层判定丢弃，本机不消费",
                                env.kind, env.sender_id, env.message_id, env.ttl
                            ),
                        );
                    }
                }
                if reason == DropReason::Duplicate
                    && matches!(env.kind, GossipKind::Chat | GossipKind::Group)
                {
                    ack_persisted_gossip(state, &env).await;
                }
                return;
            }
            other => forward_ttl_from(&other),
        };
        let business_duplicate = {
            let mut gossip = state.gossip.lock().unwrap_or_else(|e| e.into_inner());
            !gossip.is_new(&env.message_id)
        };
        if business_duplicate {
            // Block 4：业务层去重在网格层去重之外还拦一次（补发重入 / 双路径）。
            // 正常重投会走到这里，节流 5s 避免刷屏；但"某条消息只以 Duplicate 出现"
            // 本身就是可诊断信号（说明第一份被后面某个环节吞了）。
            if crate::logging::log_throttled("gossip_duplicate_log", 5_000) {
                state.logger.warn(
                    "gossip",
                    format!(
                        "code=GOSSIP_DUPLICATE kind={:?} sender={} msg={} —— 业务层判重，本机不消费",
                        env.kind, env.sender_id, env.message_id
                    ),
                );
            }
            if matches!(env.kind, GossipKind::Chat | GossipKind::Group) {
                ack_persisted_gossip(state, &env).await;
            }
            return;
        }
        mesh_ttl
    };
    // B5：中继补递证明只能由**当前已认证链路对端**签：只认验签过的 peers 条目，
    // 不信信内自报公钥；缺失/无效/冒充一律 false（忽略该证明，不丢消息、不拆链）。
    let relay_replay_verified = {
        let peers = state.peers.lock().unwrap_or_else(|e| e.into_inner());
        verified_peer_anchor(peers.get(peer_id))
            .and_then(|(ed25519, _)| ed25519)
            .is_some_and(|key| env.verified_relay_replay_by(peer_id, &key))
    };
    // 2. 同步发送方公钥：GossipEnvelope 已携带 x25519_pubkey 用于解密，
    //    但此前未写入 peers/friends，导致后续 outbox 重发的直发 ChatMessage
    //    在 open_direct_content() 中因缺 pubkey 被丢弃。此处仅更新已有 peer
    //    条目（不做 insert，避免为未通过 Discovery 的节点创建残缺记录），
    //    同时用 COALESCE 安全地补充 friends 表的 NULL pubkey。
    if env.encrypted && matches!(env.kind, GossipKind::Chat) {
        // 先在 peers 锁内完成内存更新并**立刻放锁**，再取 db 写：见上方 peer_anchor
        // 的锁序说明（gossip 的另一条路径就是 peers→db，本处不能反向嵌套）。
        let learned = {
            let mut peers = state.peers.lock().unwrap_or_else(|e| e.into_inner());
            match peers.get_mut(&env.sender_id) {
                Some(p) if p.x25519_pubkey.is_none() => {
                    p.x25519_pubkey = Some(env.sender_pubkey.clone());
                    p.last_seen = db::now_ms();
                    true
                }
                _ => false,
            }
        };
        if learned {
            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(e) = db::update_friend_pubkeys(&dbc, &env.sender_id, Some(&env.sender_pubkey), None) {
                crate::logging::log_write_failure(&state.logger, "update_friend_pubkeys", e);
            }
        }
    }
    // 3. 解包：E2EE 关闭时载荷为明文 JSON；开启时按单聊 ECDH / 群密钥解密
    let plaintext = if !env.encrypted {
        // FriendMessageBlocked 等明文 Gossip：payload 是 base64 编码的 JSON
        STANDARD.decode(&env.payload).ok()
    } else {
        match &env.kind {
            GossipKind::Chat => {
                let shared =
                    state.identity.dh(&env.sender_pubkey);
                shared.and_then(|s| {
                    STANDARD
                        .decode(&env.payload)
                        .ok()
                        .and_then(|d| crypto::open(&s, &d))
                })
            }
            GossipKind::Group => {
                let gid = env.group_id.clone().unwrap_or_default();
                let key = get_group_key(state, &gid).await;
                key.and_then(|k| {
                    STANDARD
                        .decode(&env.payload)
                        .ok()
                        .and_then(|d| crypto::open_symmetric(&k, &d))
                        .or_else(|| env.open_group_reseal(&k))
                })
            }
            GossipKind::FriendMessageBlocked => {
                // 已在 encrypted=false 分支处理，这里不应进入
                log_unexpected_encrypted(state, &env, "FriendMessageBlocked");
                return;
            }
            GossipKind::Presence => {
                // Presence 必然是明文；收到 encrypted=true 的是异常，丢弃。
                log_unexpected_encrypted(state, &env, "Presence");
                return;
            }
            GossipKind::FriendRequest
            | GossipKind::FriendAccept
            | GossipKind::FriendRequestWithdraw
            | GossipKind::FriendRequestWithdrawAck => {
                // 定向好友控制消息：发送方用 target 的 X25519 公钥加密，只有 target
                // 能用自己的私钥解开；中间节点解不开（plaintext=None），无害。
                let shared =
                    state.identity.dh(&env.sender_pubkey);
                shared.and_then(|s| {
                    STANDARD
                        .decode(&env.payload)
                        .ok()
                        .and_then(|d| crypto::open(&s, &d))
                })
            }
            GossipKind::ChatAck | GossipKind::ChatReadReceipt | GossipKind::FileRelayReceipt => {
                // 回执/确认必然是明文；收到 encrypted=true 的是异常，丢弃。
                log_unexpected_encrypted(state, &env, "receipt");
                return;
            }
        }
    };

    // 群信封即使签名正确，也只能被群成员**消费**；签名证明“是谁发的”，
    // 不代表发送者有权把任意节点加入一个群。
    //
    // ⚠️ 这里**只记判据、不 return**（2026-09-13 审计）：非成员也要继续走第 4 步的转发，
    // 否则 BLE-only 三点中继里的群聊永远不通（细节见 `group_envelope_consumable` 的注释）。
    let group_members_consumable = group_envelope_consumable(
        &env.kind,
        &env.group_members,
        &state.device_id,
        &env.sender_id,
    );
    let group_reseal_consumable = env.group_reseal.is_none() || env.group_id.as_deref().is_some_and(|gid| {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        matches!(db::get_group_checked(&dbc, gid), Ok(Some(g))
            if g.members.contains(&env.sender_id) && g.members.contains(&state.device_id))
    });
    // 已接受 v2 状态（治理权威）存在时，群信封发送者的**当前** Ed25519 密钥必须等于
    // 签名状态里该成员的已验签自证公钥：设备 id 字符串、静态名册或好友锚点一致都不够。
    // 身份已换的人不能靠「朋友层显式换钥 + 旧设备 id」被旧签名状态当成原成员继续消费。
    // 读状态/本地身份校验失败 ⇒ fail closed（本机不消费，也不当作 legacy 放行）。
    let group_v2_identity_consumable = if env.kind == GossipKind::Group {
        let gid = env.group_id.clone().unwrap_or_default();
        let me_ed = state.identity.ed25519_public_b64();
        let verdict = {
            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
            db::group_v2_sender_allowed(
                &dbc,
                &gid,
                &env.sender_id,
                &env.sender_ed25519,
                &state.device_id,
                &me_ed,
            )
        };
        match verdict {
            Ok(true) => true,
            Ok(false) => {
                state.logger.warn(
                    "gossip",
                    format!(
                        "code=GROUP_ENVELOPE_V2_SENDER_MISMATCH group={gid} sender={} msg={} \
                         —— 发送者当前身份公钥与已接受 v2 状态的成员自证不符，本机不消费",
                        env.sender_id, env.message_id
                    ),
                );
                false
            }
            Err(e) => {
                state.logger.warn(
                    "gossip",
                    format!(
                        "code=GROUP_ENVELOPE_V2_IDENTITY_UNVERIFIABLE group={gid} sender={} msg={} err={e} \
                         —— 本地身份/已接受状态校验失败，本机不消费",
                        env.sender_id, env.message_id
                    ),
                );
                false
            }
        }
    } else {
        true
    };
    let group_consumable =
        group_members_consumable && group_reseal_consumable && group_v2_identity_consumable;

    // 解不开 / 本机这次不该消费 = **没有消费成功** ⇒ 放行补发重入，否则发送方每一次重试
    // 都会被上面的去重判成 Duplicate（`allow_message_retry` 的注释记着这条）。
    let addressed_to_me = env
        .target
        .as_deref()
        .map_or(true, |t| t == state.device_id.as_str());
    let kind_consumable = matches!(env.kind, GossipKind::Chat | GossipKind::Group);
    if retry_allowed_for_this_frame(plaintext.is_none(), addressed_to_me, kind_consumable, group_consumable)
    {
        allow_message_retry(state, &env.message_id, "no_plaintext");
    } else if addressed_to_me && kind_consumable && !group_consumable {
        // 2026-10-29 审计 STB-04：**解开了但本机不该消费**（信封自报的成员表里缺我或缺发送者，
        // 典型是我们本地的成员表比发送方新/旧）这一格原先不撤销去重 ⇒ 之后每一份补发都被判
        // Duplicate，**这条消息永久进不来（直到进程重启）**。这里也放行补发，并留一条具名痕迹：
        // 撤销掉的那一份下次会重新解密、重新判成员，成员表同步上以后就能消费。
        allow_message_retry(state, &env.message_id, "not_consumable");
        state.logger.info(
            "gossip",
            format!(
                "code=GROUP_ENVELOPE_NOT_CONSUMABLE msg={} sender={}（本机这次不消费，已放行补发重入）",
                env.message_id, env.sender_id
            ),
        );
    }

    // 4. 转发（fan-out，TTL 衰减）— 先过**中继授权**（P2 / M4），再选人转发。
    //
    // 三条判据全部收在 `mesh::relay_policy::decide_forward` 里（真值表有单测），
    // 这里只负责喂事实，避免把传播语义散落成 if：
    //   ① 定向帧到达目标后**停止转发**（本机就是 target，只消费）：否则目标会把定向帧
    //      再洪泛给其他邻居，邻居又按 target 定向转发回来，形成冗余中转与回环。真机反馈
    //      「同网段好友申请一直中转、清掉还冒出来」正是这个回环造成的；
    //   ② TTL 耗尽不再转发；
    //   ③ 替**别人**转发要过授权策略（自己发的信封不受策略限制）。
    //
    // ⚠️ 默认策略是 `all`（与今天逐字节一致）；好友/白名单查询是**按需**的 ——
    // `all`/`off` 下一次库都不查，转发热路径零额外开销。
    let is_target = env.target.as_deref() == Some(state.device_id.as_str());
    let sender_is_me = env.sender_id == state.device_id;
    let relay_cfg = state.relay_policy_config();
    // 只有 MeshRouter 判了“可以继续转发”的信封才进入授权判定。
    // 授权判据仍喂**信封自报的 ttl**（`decide_forward` 的 `ttl <= 1` 是“别再转发”的语义，
    // 与路由器 Deliver 一致）；真正写给下一跳的 TTL 用路由器**裁剪并递减后**的值。
    // 不能把递减后的 1 喂给 `decide_forward`：那会把 `env.ttl=2`（还能再走一跳）提前停掉。
    let forward_ttl = match mesh_forward_ttl {
        Some(fwd_ttl)
            if crate::mesh::relay_policy::decide_forward(
                &relay_cfg,
                is_target,
                env.ttl,
                sender_is_me,
                &env.sender_id,
                || {
                    // 授权按**失败关闭**（读不到就当作"不是好友"，不替它转发），但必须留痕：
                    // 一次库抖动在这条路径上表现为"中继莫名其妙不走"，界面上查不出来
                    // （审计 STB-04 同族：权限判定不许用把读失败折成 None 的读法）。
                    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                    match db::get_friend_checked(&dbc, &env.sender_id) {
                        Ok(row) => row.is_some(),
                        Err(e) => {
                            state.logger.warn(
                                "gossip",
                                format!(
                                    "code=GOSSIP_RELAY_AUTH_READ_FAILED sender={} err={e} \
                                     —— 本次不替它转发（授权失败关闭）",
                                    env.sender_id
                                ),
                            );
                            false
                        }
                    }
                },
            ) =>
        {
            Some(fwd_ttl)
        }
        _ => None,
    };
    // 转发速率上限（2026-10-29 审计 SEC-05）：授权默认仍是 `All`，但**替别人转发**必须有闸。
    // 一个全局令牌桶（每秒 REFER_FORWARD_PER_SEC 帧）：正常三节点群聊是个位数/秒，
    // 只有"把本机当转发器狂灌"才会撞到；撞到就只丢**转发**这一半，本机自己的消费不受影响。
    let mut forward_ttl = forward_ttl;
    if forward_ttl.is_some() && !sender_is_me {
        let now_s = crate::logging::now_ms() / 1000;
        let allowed = {
            let mut bucket = state
                .relay_forward_rate
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let verdict = relay_forward_allowed(bucket.0, bucket.1, now_s);
            if verdict {
                if bucket.0 == now_s {
                    bucket.1 = bucket.1.saturating_add(1);
                } else {
                    *bucket = (now_s, 1);
                }
            }
            verdict
        };
        if !allowed {
            state.logger.warn(
                "gossip",
                format!(
                    "code=RELAY_FORWARD_RATE_LIMITED sender={}（超出每秒转发上限，本帧不再代为转发）",
                    env.sender_id
                ),
            );
            forward_ttl = None;
        }
    }
    if let Some(fwd_ttl) = forward_ttl {
        // 定向帧（FriendRequest/FriendAccept/ChatAck/ChatReadReceipt）优先精确定向：
        // target 是本机直连就只发它；无直连路径时洪泛兜底（第一版无路由表）。广播帧保持 fan-out。
        let targets: Vec<String> = match env.target.as_deref() {
            Some(t) => {
                // ⚠️ 必须判「有**非空**链路」（等价于 `has_link`），不能用 `contains_key`：
                // 后者会把残留的空 Vec 当成「直连」→ 走只发 target 的分支 →
                // `try_send` 返回「未建立连接」，而**洪泛兜底不会执行** ⇒
                // 跨跳的好友申请 / 送达回执 / 已读回执可能永久丢失（复核抓到的缺陷）。
                let direct = {
                    let links = state.links.lock().await;
                    links.get(t).is_some_and(|v| !v.is_empty())
                };
                if direct {
                    vec![t.to_string()]
                } else {
                    let neighbors = reachable_neighbors(state, &env.sender_id).await;
                    let gossip = state.gossip.lock().unwrap_or_else(|e| e.into_inner());
                    gossip.choose_fanout(&neighbors, &env.sender_id)
                }
            }
            None => {
                let neighbors = reachable_neighbors(state, &env.sender_id).await;
                let gossip = state.gossip.lock().unwrap_or_else(|e| e.into_inner());
                gossip.choose_fanout(&neighbors, &env.sender_id)
            }
        };
        let mut fwd = env.clone();
        // TTL 的唯一真相是 MeshRouter（`max_ttl` 裁剪 + 递减），不是在信封自报值上再减一。
        fwd.ttl = fwd_ttl;
        // B5：普通中继继续传播已验证的 replay 状态：
        // - 入站中继补递证明已验证 ⇒ 用本机身份重签（下一跳的链路对端才是本机）；
        // - 无效/非本链路对端签的证明不继续传（消息本身仍按原逻辑转发）；
        // - 发送方 delivery_origin/origin_sig 原样保留，不被中继覆盖。
        if relay_replay_verified {
            fwd.set_relay_replay(&state.identity, &state.device_id);
        } else if fwd.relay_replay.is_some() {
            fwd.relay_replay = None;
        }
        // 记下这条**准备转发出去的原样信封**（#77）：窗口内新建成链路的成员由
        // `replay_group_frames_to` 补递一次。只记 Group + 成员表非空的（口径同
        // `group_envelope_consumable`）。
        // ⚠️ 记在这里、**在 `targets` 之后**是刻意的：这一刻邻居可能一个都没有
        //（`targets` 为空 ⇒ 一次也发不出去），而"当时递不到、以后要递"恰恰是这一格的产品行为。
        // 记在发送成功之后就等于什么都没记。
        {
            let mut cache = state
                .gossip_relay
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            cache.remember(&fwd, crate::logging::now_ms());
        }
        let fwd_msg = Message::Gossip { envelope: fwd };
        // ⚠️ 转发**不阻塞本连接的读循环**：`try_send` 在信道满时有界补试 500ms，
        // 逐条 await 最坏 4 × 500ms = 2s —— 期间这条连接的后续帧（含心跳）都要排队，
        // shutdown/取消也要等。顺序在这里无关紧要（接收侧按 msg_id 去重，而且这些
        // 只是同一条消息发给**不同**邻居）。用一个任务串行发完：并发度不变、任务数可控。
        // 桥接先连上发送方、后连上接收方时，第一份定向消息可能无处可发。
        // 仅当所有下一跳均未入队，才允许同一份签名信封再走一次完整校验与转发策略。
        // 已有任一下一跳接收、广播、本机消费以及被策略拒绝的帧仍按原规则去重。
        let retry_id = (!addressed_to_me && !sender_is_me && env.kind == GossipKind::Chat)
            .then(|| env.message_id.clone());
        let st = state.clone();
        tokio::spawn(async move {
            let mut queued = false;
            for t in targets {
                queued |= try_send(&st, &t, &fwd_msg).await.is_ok();
            }
            if let Some(id) = retry_id.filter(|_| !queued) {
                allow_message_retry(&st, &id, "relay_no_egress");
            }
        });
    }

    // 5. 按 GossipKind 处理
    //
    // 非成员**跳过本地消费**（上面的转发已经做完了）：群密钥不在手上，本来也解不开，
    // 但绝不能因为"我不是这个群的成员"就把整条消息丢掉 —— 那样多跳群聊永远不通。
    if !group_consumable {
        return;
    }
    match env.kind {
        GossipKind::FriendMessageBlocked => {
            // 控制消息：检查本机是否为原始发送方
            if let Some(pt) = plaintext {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&pt) {
                    if let Some(original) = v.get("original_sender").and_then(|s| s.as_str()) {
                        if original == state.device_id {
                            // 本机就是原始发送方 → 通知前端
                            let _ = state.app.emit("friend-message-blocked", &env.sender_id);
                        }
                        // 非本机 → 已在上面 fan-out 转发，不做任何 UI/DB 操作
                    }
                }
            }
        }
        GossipKind::Presence => {
            // TOFU 记录远端节点：跨跳转发的 Presence，sender 可能不在 peers 里。
            // 「去中心化发现」的落地 —— A 经 B 转发看到 C，C 进入 peers 表，
            // 前端「添加好友」列表即出现 C（即使 A 与 C 无直连）。
            if let Some(pt) = plaintext {
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&pt) {
                    let nickname = v
                        .get("nickname")
                        .and_then(|n| n.as_str())
                        .unwrap_or("")
                        .to_string();
                    let avatar = v
                        .get("avatar")
                        .and_then(|a| a.as_str())
                        .map(|s| s.to_string());
                    let device_type = v
                        .get("device_type")
                        .and_then(|d| d.as_str())
                        .unwrap_or("")
                        .to_string();
                    // 首次学到才留痕：peers 是内存结构、不落库，这行日志是唯一可观测
                    // 「跨跳发现了谁」的手段（与 [mesh] ±conn、握手学到身份同理）。
                    let is_new = {
                        let peers = state.peers.lock().unwrap_or_else(|e| e.into_inner());
                        !peers.contains_key(&env.sender_id)
                    };
                    if is_new {
                        state.logger.info(
                            "presence",
                            format!("学到远端节点 peer={} nickname={}", env.sender_id, nickname),
                        );
                        // 🎯 同局域网却走桥接的直接修复（真机 2026-09-14 全 Windows 局域网）：
                        // 新学到的**跨跳**节点只有 ip="" 的 Presence，永远不会触发 LAN 拨号
                        // （ensure_link 只由 UDP announce 驱动）⇒ 同网段也只能一直走中继。
                        // 主动喊一轮 who_has：同网段的节点会用**单播**把 announce 回给我们，
                        // 我们随即建立直连；不在同网段的节点收不到单播、不受影响。
                        if let Some(tx) = state
                            .probe
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .as_ref()
                        {
                            let next = tx.borrow().saturating_add(1);
                            let _ = tx.send(next);
                        }
                    }
                    // ip 空、tcp_port 0：跨跳转发不知道对端真实地址，仅记录身份
                    // （可被「看到」，但不可直连）。
                    upsert_peer(
                        state,
                        &env.sender_id,
                        &nickname,
                        avatar,
                        &device_type,
                        "",
                        0,
                        Some(env.sender_pubkey.clone()),
                        Some(env.sender_ed25519.clone()),
                        None,
                    )
                    .await;
                }
            }
        }
        GossipKind::FriendRequest => {
            // 定向好友申请：只有 target == 本机才处理（中间节点已转发，不消费）。
            if env.target.as_deref() == Some(state.device_id.as_str()) {
                if let Some(pt) = plaintext {
                    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&pt) {
                        let from_nickname = v
                            .get("from_nickname")
                            .and_then(|n| n.as_str())
                            .unwrap_or("")
                            .to_string();
                        let from_avatar = v
                            .get("from_avatar")
                            .and_then(|a| a.as_str())
                            .map(|s| s.to_string());
                        // 新发送方带稳定 request_id；老发送方没有 ⇒ 0（只能按人处理）。
                        let request_id = v
                            .get("request_id")
                            .and_then(|r| r.as_i64())
                            .unwrap_or(0);
                        // 同步记录申请方身份与公钥：这样「同意」时才有对方 X25519 公钥
                        // 可加密回发的 FriendAccept（跨跳场景下 Presense 可能还没到）。
                        upsert_peer(
                            state,
                            &env.sender_id,
                            &from_nickname,
                            from_avatar.clone(),
                            "",
                            "",
                            0,
                            Some(env.sender_pubkey.clone()),
                            Some(env.sender_ed25519.clone()),
                            None,
                        )
                        .await;
                        // 登记、事件、留痕与系统通知都在 `apply_friend_request` 那一个家里做
                        // （直连那条走同一个家）—— 通知由「本机是否第一次握着这条申请」门控，
                        // 发送方每 5s 心跳补发一份新 message_id 的信封不该刷屏。
                        apply_friend_request(
                            state,
                            PendingRequest {
                                from: env.sender_id.clone(),
                                from_nickname,
                                from_avatar,
                                ts: env.ts,
                                request_id,
                            },
                            "收到跨跳好友申请",
                        )
                        .await;
                    }
                }
            }
        }
        GossipKind::FriendAccept => {
            // 定向好友同意：只有 target == 本机才处理（即「我发的申请被对方同意」）。
            if env.target.as_deref() == Some(state.device_id.as_str()) {
                let from = env.sender_id.clone();
                // Block 1 / Case A：这封同意能不能**当身份锚点的证明**，判据在
                // `accept_proves_friend_anchor`（纯函数，真值表有单测）。
                //
                // 绑定点是**本机发起的那次申请**：`request_id` 躺在申请信封的加密载荷里，
                // 只有被申请的那台机器解得开 ⇒ 回显它证明「收到并解密了我那条申请」。
                // 验签只证明「持有该 ed25519 私钥」，不证明「这就是 sender_id 那个人」——
                // 没有这条关联就退回 Case B（验签 + 既有 x25519 锚点），绝不直接绑身份。
                let echoed_request_id = plaintext
                    .as_ref()
                    .and_then(|pt| serde_json::from_slice::<serde_json::Value>(pt).ok())
                    .and_then(|v| v.get("request_id").and_then(|r| r.as_i64()))
                    .unwrap_or(0);
                let pending_request_id = state
                    .pending_out_requests
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&from)
                    .map(|(id, _)| *id);
                let bound_x25519 = {
                    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                    db::get_friend_x25519(&dbc, &from)
                };
                let proof = if accept_proves_friend_anchor(
                    echoed_request_id,
                    pending_request_id,
                    bound_x25519.as_deref(),
                    &env.sender_pubkey,
                ) {
                    Some(FriendKeySnapshot::proven_by_matched_request(
                        env.sender_ed25519.clone(),
                        env.sender_pubkey.clone(),
                    ))
                } else {
                    // 只留痕、不改行为：拒绝绑定时**照样**走既有的
                    // `apply_friend_accept`（好友关系仍是它那套 SEC-01 判据说了算）。
                    if pending_request_id.is_some() {
                        let why = if echoed_request_id == 0 {
                            "NO_REQUEST_ID"
                        } else if bound_x25519
                            .as_deref()
                            .is_some_and(|k| k != env.sender_pubkey)
                        {
                            "X25519_MISMATCH"
                        } else {
                            "REQUEST_ID_MISMATCH"
                        };
                        state.logger.warn(
                            "friend",
                            format!(
                                "code=FRIEND_ANCHOR_UNPROVEN source=friend_accept peer={} why={why} \
                                 echoed={echoed_request_id} pending={pending_request_id:?} —— \
                                 本封同意不用于绑定身份锚点（仍按既有判据决定好友关系）",
                                from
                            ),
                        );
                    }
                    None
                };
                // 与直连同一家（`apply_friend_accept`，就在本模块里 —— 这个文件是被
                // `include!` 进 transport.rs 的）。"重复投递不许刷屏"这条判据原先**只有这一份有**
                // ⇒ 直连链路上"被『好友申请已通过』反复刷屏"照旧存在（2026-09-28 复审抓到）。
                apply_friend_accept(state, &from, "收到跨跳好友同意", proof);
            }
        }
        GossipKind::FriendRequestWithdraw => {
            // 定向撤回：只有 target == 本机才处理（即「别人撤回发给我的申请」）。
            if env.target.as_deref() == Some(state.device_id.as_str()) {
                if let Some(pt) = plaintext {
                    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&pt) {
                        let request_id = v.get("request_id").and_then(|r| r.as_i64()).unwrap_or(0);
                        let already_friends =
                            apply_friend_request_withdraw(state, &env.sender_id, request_id).await;
                        if let Err(e) = crate::commands::send_friend_withdraw_ack_via_link(
                            state,
                            &env.sender_id,
                            &env.sender_pubkey,
                            request_id,
                            already_friends,
                        )
                        .await
                        {
                            state.logger.warn(
                                "friend",
                                format!(
                                    "code=FRIEND_WITHDRAW_ACK_FAILED peer={} request_id={request_id} 回执发不出去：{e}",
                                    env.sender_id
                                ),
                            );
                        }
                    }
                }
            }
        }
        GossipKind::FriendRequestWithdrawAck => {
            // 定向回执：只有 target == 本机才处理（即「我撤回的申请有结果了」）。
            if env.target.as_deref() == Some(state.device_id.as_str()) {
                if let Some(pt) = plaintext {
                    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&pt) {
                        let request_id = v.get("request_id").and_then(|r| r.as_i64()).unwrap_or(0);
                        let already_friends =
                            v.get("outcome").and_then(|o| o.as_str()) == Some("already_friends");
                        apply_friend_request_withdraw_ack(
                            state,
                            &env.sender_id,
                            request_id,
                            already_friends,
                        );
                    }
                }
            }
        }
        GossipKind::ChatAck => {
            // 定向送达确认：只有 target == 本机才处理（即「我发的消息被对方收到」）。
            if env.target.as_deref() == Some(state.device_id.as_str()) {
                if let Some(pt) = plaintext {
                    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&pt) {
                        if let Some(msg_id) = v.get("msg_id").and_then(|m| m.as_str()) {
                            // 只有「我发给 sender、且仍在 outbox」的 msg_id 才接受：
                            // msg_id 随机不可预测 + 必须命中 outbox 目标，双重防伪造送达
                            // —— 这条校验现在由 `db::ack_delivered` 在事务里做（见下）。
                            //
                            // ⚠️ 与直连 `Message::Ack` / 群 `GroupAck` 走**同一处**事务出口
                            // （2026-10-20 永久发送中 P0 的第四个入口）：这里旧写法是
                            // `set_message_status(...).ok()` + 内联 `DELETE ... .ok()` 两条独立写，
                            // 状态写失败而删行成功就留下「队列行没了、消息还是 sending」——
                            // 清扫器只扫 outbox、补发也没有行可发，界面永久发送中。
                            // `ack_delivered` 把「校验命中 + 置 delivered + 删行」放进一个事务，
                            // 失败全回滚（队列行与 sending 都保留，等下一次补发再收尾）。
                            let applied = {
                                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                                db::ack_delivered(&dbc, msg_id, &env.sender_id)
                            };
                            match applied {
                                Ok(true) => {
                                    let _ = state.app.emit("message-acked", msg_id);
                                }
                                Ok(false) => {
                                    // 不是发给这个发送方的 / 已经收尾过的 Ack：
                                    // 与旧行为一致，静默丢弃（不 emit、不动任何行）。
                                }
                                Err(e) => {
                                    state.logger.error(
                                        "ack",
                                        format!(
                                            "code=ACK_COMMIT_FAILED via=gossip msg_id={msg_id} \
                                             peer={} err={e} —— 队列行与 sending 状态都保留，\
                                             等下一次补发后再收尾",
                                            env.sender_id
                                        ),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        GossipKind::ChatReadReceipt => {
            // 定向已读回执：只有 target == 本机才处理。
            if env.target.as_deref() == Some(state.device_id.as_str()) {
                if let Some(pt) = plaintext {
                    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&pt) {
                        let from = env.sender_id.clone();
                        let last_read_ts =
                            v.get("last_read_ts").and_then(|t| t.as_i64()).unwrap_or(0);
                        let last_read_msg_id = v
                            .get("last_read_msg_id")
                            .and_then(|m| m.as_str())
                            .map(|s| s.to_string());
                        // 与 Message::ReadReceipt 分支同构：用 msg_id 换算回本机时间戳。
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
                        {
                            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                            // 与直连回执同一个家（`db::mark_own_messages_read_upto`）：
                            // 这两处原先各写一份只排除 `read` 的 UPDATE，
                            // 会把本端发送失败的消息一起点亮成「已读」。
                            // 对端回执驱动的本机已读推进；写失败只是未读数暂不回落，
                            // 不应中断 gossip 处理，但必须留痕（否则"已读不生效"无处可查）。
                            if let Err(e) = db::mark_own_messages_read_upto(
                                &dbc,
                                &from,
                                &state.device_id,
                                effective_ts,
                            ) {
                                state.logger.warn(
                                    "chat",
                                    format!(
                                        "code=READ_RECEIPT_PERSIST_FAILED peer={from} ts={effective_ts} err={e}"
                                    ),
                                );
                            }
                        }
                        let _ = state.app.emit(
                            "peer-read",
                            &serde_json::json!({ "peer_id": from, "last_read_ts": effective_ts }),
                        );
                    }
                }
            }
        }
        GossipKind::FileRelayReceipt => {
            // 中继文件**收尾回执**：target == 本机才消费（中间节点只转发，不碰台账）。
            // 成功 = 把本机发出的那一单从 `sent` 升到 `done`（用户侧"已送达"）；
            // 失败 = 撤回并透传接收端的**具名**失败码（前端 `fileFailReasonText` 翻成人话）。
            // **没有回执不改任何状态** —— 老接收端根本不发，不能把"没等到"判成失败。
            if env.target.as_deref() != Some(state.device_id.as_str()) {
                return;
            }
            let Some(pt) = plaintext else {
                return;
            };
            let payload = match serde_json::from_slice::<crate::protocol::FileRelayReceiptPayload>(&pt)
            {
                Ok(p) => p,
                Err(e) => {
                    if log_throttled("relay_receipt_malformed", 10_000) {
                        state.logger.warn(
                            "relay",
                            format!(
                                "code=RELAY_FILE_RECEIPT result=malformed peer={} —— 回执载荷畸形: {e}",
                                env.sender_id
                            ),
                        );
                    }
                    return;
                }
            };
            let applied = {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                apply_relay_file_receipt(&dbc, &env.sender_id, &payload)
            };
            match &applied {
                RelayReceiptApply::Delivered { name, size, path } => {
                    state.logger.info(
                        "relay",
                        format!(
                            "code=RELAY_FILE_RECEIPT result=ok tid={} peer={} size={} sha={}",
                            payload.transfer_id, env.sender_id, payload.size, payload.sha256
                        ),
                    );
                    // 先补一条 100% 进度再发终态：最后一片的进度是节流发的，可能没到前端。
                    let _ = state.app.emit(
                        "file-progress",
                        &crate::state::FileProgress {
                            transfer_id: payload.transfer_id.clone(),
                            received: *size,
                            total: *size,
                        },
                    );
                    let _ = state.app.emit(
                        "file-done",
                        &crate::state::FileDoneInfo {
                            transfer_id: payload.transfer_id.clone(),
                            name: name.clone(),
                            size: *size,
                            path: path.clone(),
                        },
                    );
                }
                RelayReceiptApply::Failed { code } => {
                    state.logger.warn(
                        "relay",
                        format!(
                            "code=RELAY_FILE_RECEIPT result=failed tid={} peer={} reason={code}",
                            payload.transfer_id, env.sender_id
                        ),
                    );
                    let _ = state.app.emit(
                        "file-failed",
                        &crate::state::FileFailedInfo {
                            transfer_id: payload.transfer_id.clone(),
                            reason: code.clone(),
                            peer_id: env.sender_id.clone(),
                        },
                    );
                }
                RelayReceiptApply::IgnoredMissingCode => {
                    if log_throttled("relay_receipt_no_code", 10_000) {
                        state.logger.warn(
                            "relay",
                            format!(
                                "code=RELAY_FILE_RECEIPT result=ignored tid={} peer={} —— 失败回执缺具名码，不新增失败判定",
                                payload.transfer_id, env.sender_id
                            ),
                        );
                    }
                }
                RelayReceiptApply::IgnoredUnknown => {
                    if log_throttled("relay_receipt_unknown", 10_000) {
                        state.logger.warn(
                            "relay",
                            format!(
                                "code=RELAY_FILE_RECEIPT result=ignored tid={} peer={} —— 不是本机发出的那一单（方向/对端不符或台账无行）",
                                payload.transfer_id, env.sender_id
                            ),
                        );
                    }
                }
                RelayReceiptApply::Refused { reason } => {
                    state.logger.warn(
                        "relay",
                        format!(
                            "code=RELAY_FILE_RECEIPT result=refused tid={} peer={} —— {reason}",
                            payload.transfer_id, env.sender_id
                        ),
                    );
                }
            }
            let _ = state.app.emit(
                "relay-file-receipt",
                serde_json::json!({
                    "transfer_id": payload.transfer_id,
                    "peer_id": env.sender_id,
                    "sha256": payload.sha256,
                    "size": payload.size,
                    "success": payload.success,
                    "fail_code": payload.fail_code,
                }),
            );
        }
        GossipKind::Chat | GossipKind::Group => {
            // 单聊定向：target 存在且不是本机 → 中间节点只转发不消费。即便不判断，
            // 中间节点也会因 ECDH 解不开而 plaintext=None（不会落库），但明确判断
            // 语义更清晰、也避免无谓的好友关系检查。群聊无 target，走原广播消费逻辑。
            if env.kind == GossipKind::Chat
                && env
                    .target
                    .as_deref()
                    .is_some_and(|t| t != state.device_id.as_str())
            {
                return;
            }
            // ⚠️ 可观测性缺口（用户 2026-10-13：「刚加了好友，两端能看到互相在线，但我发的单聊他收不到」）。
            // 定向给**本机**的加密单聊信封如果在这里解不开，下面那句 `if let Some(pt)` 整块跳过：
            // 不落库、不通知界面、也**不回 ChatAck** ⇒ 发送端状态永远停在「已发送」（不是"没送达"），
            // outbox 行永远留着，每次重连再用同一把（可能已过期的）公钥重新密封发一遍 ——
            // 失败是静默且自我一致的，两端日志各留一片空白，事后根本分不出"没收到"与"收到了打不开"。
            // 这一条就是那道分界；只报布尔量，不报密钥本身（日志会进报告产物）。
            if env.kind == GossipKind::Chat && env.encrypted && plaintext.is_none() {
                let (has_local_key, local_matches_envelope) = {
                    let peers = state.peers.lock().unwrap_or_else(|e| e.into_inner());
                    match peers.get(&env.sender_id).and_then(|p| p.x25519_pubkey.as_deref()) {
                        // 本机没有对方的 X25519：这条一定解不开（要等同步新密钥或对方重新上线补齐）
                        None => (false, false),
                        Some(k) => (true, k == env.sender_pubkey.as_str()),
                    }
                };
                state.logger.warn(
                    "chat",
                    format!(
                        "单聊信封解不开（本机为接收方）msg={} peer={} 本机存有对方密钥={} 与信封自报一致={}",
                        env.message_id, env.sender_id, has_local_key, local_matches_envelope
                    ),
                );
            }
            if let Some(pt) = plaintext {
                // B5：综合来源判定（发送方 origin_sig + 已认证链路对端的中继补递证明；
                // 缺失/旧版本/无效证明 ⇒ None，沿用旧时间窗口径）。
                let delivery_label =
                    env.trusted_delivery_label_with_relay(relay_replay_verified);
                let crate::protocol::GossipPlaintext {
                    kind,
                    content,
                    mentions,
                    mention_targets,
                    lang,
                    bot,
                } = crate::protocol::parse_gossip_plaintext(&pt);
                // 入站内容长度（审计 P1 #7）：发送侧的 5 万字符闸只约束本机用户，对端可以
                // 绕过它投一条超大 content ⇒ 明文整份进 SQLite。口径与发送侧同一份
                // （`commands::content_within_limit`），超限**不落库、不通知**。
                // 泛洪转发在解密之前（盲中继，看不到明文）⇒ 这里只负责本机落库边界。
                if !crate::commands::content_within_limit(&content) {
                    state.logger.warn(
                        "chat",
                        format!(
                            "code=INBOUND_CONTENT_TOO_LONG msg={} kind={} chars={} from={}",
                            env.message_id,
                            kind,
                            content.chars().count(),
                            env.sender_id
                        ),
                    );
                    return;
                }
                // §29 可观测性：这一行是「有人@我 为什么亮 / 为什么不亮」唯一能事后归因的留痕。
                // 修之前判不到根的机制就在这儿 —— 链路里只有昵称、没有「@ 了谁」，日志也就
                // 永远分不开「对端没带名单（旧版本，按昵称兜底）」和「对端明确说谁都没 @」。
                // 只记条数，不记 id、不记正文（日志会进报告产物）。
                if env.kind == GossipKind::Group {
                    state.logger.info(
                        "group",
                        format!(
                            // 记 kind 不记正文：2026-11-09 Windows renderer 卡死的冻结起点
                            // 只能落到「09:19:38 收到一条群消息」这一行，却看不出它是
                            // text 还是 file/image（只有后者会触发 refreshTransfers）——
                            // 与单聊那条 `单聊消息已收 msg=… kind=…` 同口径补上。
                            "群消息@输入 msg={} kind={} mentions={} targets={}",
                            env.message_id,
                            kind,
                            mentions.as_ref().map_or("none".to_string(), |v| v.len().to_string()),
                            // 只记条数：落点里带昵称，昵称不进日志（日志会进报告产物）
                            mention_targets.as_ref().map_or("none".to_string(), |v| v.len().to_string())
                        ),
                    );
                } else {
                    // 单聊也要留一条"到达本机并解开"的正向痕迹（此前只有群聊有 ⇒ 手机日志里
                    // "没收到"与"收到了但没有任何一行"完全同形，用户只能报"不知道为什么收不到"）。
                    // 记 kind 不记正文：与群聊那条同一口径，正文/昵称不进日志。
                    state.logger.info(
                        "chat",
                        format!("单聊消息已收 msg={} kind={}", env.message_id, kind),
                    );
                }
                // GossipKind::Chat：好友关系检查（非好友不落库、不通知、通知发送方）
                if env.kind == GossipKind::Chat {
                    // ⚠️ 用 `get_friend_checked` 而不是 `get_friend`（审计 STB-04 半格）：
                    // 后者把读失败折成 `None`，而这里一次读抖动就会被读成"不是好友" ⇒
                    // 拒收 + return，可这条消息的 msg_id **已经进过去重表**：之后每一次补发
                    // 都被判 Duplicate，**永久进不来**（直到进程重启）。
                    let friend_lookup = {
                        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                        db::get_friend_checked(&dbc, &env.sender_id)
                    };
                    let is_friend = match friend_lookup {
                        Ok(row) => row.is_some(),
                        Err(e) => {
                            // 读到错 ≠ 不是好友：撤销去重让补发能重入（库恢复后就能消费），
                            // 也**不**给对端发"被拦住"（那会把一次本地读失败说成关系问题）。
                            allow_message_retry(state, &env.message_id, "friend_read_failed");
                            state.logger.warn(
                                "gossip",
                                format!(
                                    "code=GOSSIP_FRIEND_READ_FAILED msg={} sender={} err={e} \
                                     —— 已放行补发重入（不按非好友处理）",
                                    env.message_id, env.sender_id
                                ),
                            );
                            return;
                        }
                    };
                    if !is_friend {
                        // 通过 Gossip 广播拒绝通知（多跳场景下也能回到原始发送方）
                        let mut blocked_env = {
                            let gossip = state.gossip.lock().unwrap_or_else(|e| e.into_inner());
                            let payload =
                                serde_json::json!({ "original_sender": env.sender_id }).to_string();
                            let payload_b64 = STANDARD.encode(payload.as_bytes());
                            gossip.build_envelope(
                                &state.identity,
                                &state.device_id,
                                GossipKind::FriendMessageBlocked,
                                None,
                                None,
                                &payload_b64,
                                db::now_ms(),
                                0,
                            )
                        };
                        // 这是拒绝通知控制载荷，不是用户聊天内容；显式标记为明文，
                        // 同时不再为用户 Chat/Group 提供明文兼容路径。
                        blocked_env.encrypted = false;
                        blocked_env.sender_sig =
                            state.identity.sign_b64(&blocked_env.signing_bytes());
                        broadcast_gossip(state, blocked_env).await;
                        return;
                    }
                }
                let Some(target) =
                    inbound_conversation(&env.kind, env.group_id.as_deref(), &env.sender_id)
                else {
                    if env.kind == GossipKind::Group {
                        state.logger.warn(
                            "group",
                            format!(
                                "丢弃缺少群目标的群信封 msg={} sender={} —— 会话归属不猜、不回退到单聊",
                                env.message_id, env.sender_id
                            ),
                        );
                    }
                    return;
                };
                let conv_id = target.conv_id;
                let conv_kind = target.kind;
                let name = match conv_kind {
                    "single" => resolve_nickname(state, &env.sender_id),
                    _ => resolve_group_name(state, target.group_id.as_deref().unwrap_or("")),
                };
                // 群聊删除边界：本机清除过该群（seq ≤ boundary）的旧历史不得回灌。
                // 逻辑序号不依赖墙上时钟，也不猜测发送方时钟。
                if env.kind == GossipKind::Group {
                    let gid = env.group_id.clone().unwrap_or_default();
                    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                    let blocked = db::group_message_blocked_by_boundary(&dbc, &gid, env.seq, &kind);
                    drop(dbc);
                    if blocked {
                        return;
                    }
                }
                // 群消息顺带建群：成员端可能从未收到 GroupKey（本地无 groups 行），
                // 但这条群消息携带了完整成员表 → 据此 upsert 建群，成员面板才能显示。
                // 已有则只刷新（成员随踢人/加人变化时也能及时同步）。
                if env.kind == GossipKind::Group && env.group_reseal.is_none() {
                    if let (Some(gid), Some(creator), true) = (
                        env.group_id.clone(),
                        env.group_creator.clone(),
                        !env.group_members.is_empty(),
                    ) {
                        // ⚠️ **信封里的群名只有群主本人能生效**。
                        //
                        // `group_name` / `group_creator` 都是发送方自报的字段，任何持群密钥的
                        // 成员都能填任意文本。但「改名」已经有专用帧 `GroupRename` 且严格要求
                        // 群主 —— 若这里无条件采信，同一个效果就有了两条路径、一条有检查一条
                        // 没有，成员即可绕过授权改掉所有人的群名（伪造成"系统通知"做社工）。
                        //
                        // 两层判断缺一不可：
                        //   ① 发送者必须**自称**群主（否则填别人的 id 就能对上 creator）；
                        //   ② 该自称还要与本地已存的 creator 一致（由 `db::upsert_group` 兜底），
                        //      挡住「自称是群主、但本地记录里群主另有其人」。
                        // 本地无该群时（首次接触，无从校验）按 TOFU 采信信封，与建链口径一致。
                        let mut all = env.group_members.clone();
                        if !all.contains(&state.device_id) {
                            all.push(state.device_id.clone());
                        }
                        let authoritative_members = {
                            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                            db::get_group(&dbc, &gid).map_or(
                                env.sender_id == creator,
                                |group| group.is_manager(&env.sender_id),
                            )
                        };
                        let requested_name = env.group_name.clone().unwrap_or_else(|| name.clone());
                        let display_name: String = requested_name
                            .chars()
                            .take(MAX_GROUP_NAME_LEN)
                            .collect();
                        let snapshot = {
                            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                            db::apply_group_gossip_snapshot(
                                &dbc,
                                &gid,
                                &env.sender_id,
                                &creator,
                                &display_name,
                                &all,
                                authoritative_members,
                                &state.device_id,
                                &state.identity.ed25519_public_b64(),
                            )
                        };
                        match snapshot {
                            Ok(outcome) if outcome.applied => {
                                let _ = state.app.emit("groups-updated", &gid);
                                replay_pending_recalls_for_group(state, &gid).await;
                                if outcome.first_membership {
                                    crate::network::group_history::note_new_membership(state, &gid);
                                }
                            }
                            Ok(_) => {
                                state.logger.warn(
                                    "group",
                                    format!("code=GROUP_SYNC_REJECTED group={gid} sender={} —— 事务内复核未通过，未写群快照", env.sender_id),
                                );
                            }
                            Err(e) => {
                                state.logger.warn(
                                    "group",
                                    format!("code=GROUP_SYNC_WRITE_FAILED op=gossip_snapshot group={gid} err={e}"),
                                );
                            }
                        }
                    }
                }
                let preview = preview_content(&kind, &content);
                // 撤回事件：把「已撤回」物化到被撤回的那条消息上（幂等）。
                // 授权两档（作者 / 群主，2026-10-28），判定收在 `protocol::recall_receive_allowed`
                // 那一份纯函数里 —— 信封被 Ed25519 签名，`sender_id` 不可伪造，而"是不是群主"
                // 比的是**本机库里**那份 `groups.creator`，所以发帧人自报不作数、也改不动别人。
                // 接收端不校验时间窗（无法验证发送方的墙上时钟，那是产品规则不是安全边界）。
                let group_id_for_check = conv_id
                    .strip_prefix("group:")
                    .unwrap_or_default()
                    .to_string();
                if kind == crate::protocol::KIND_RECALL {
                    if let Ok(p) = serde_json::from_str::<crate::protocol::RecallPayload>(&content)
                    {
                        // DB 那半单独成一个块，**块里没有 await**：`MutexGuard` 不是 `Send`，
                        // 只要它的活期跨过任何一个 await，整条 gossip future 就不能被 tokio
                        // 搬线程（这台库里那把锁跨 await 是本仓反复付账的形状）。
                        let applied = {
                            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                            // ⚠️ **目标消息可能还没落库**（撤回事件先到）。此时不能因为
                            // "查不到作者"就把整条撤回丢掉 —— 那恰好把权威集合存在的意义
                            // （解决先撤后到）封死了：随后消息带着完整正文落库，撤回永久失效。
                            // 已落库时要把作者的**会话**一起读出来：跨会话归属闸（拿 A 群的合法
                            // 信封去清 B 群的一条消息）只有拿到目标自己的 conv_id 才判得了。
                            let target_row = db::get_message_record(&dbc, &p.target);
                            let is_group = conv_id.starts_with("group:");
                            let (is_manager_here, is_member_here) = if is_group {
                                db::get_group(&dbc, &group_id_for_check)
                                    .map(|g| {
                                        (
                                            g.is_manager(&env.sender_id),
                                            g.members.contains(&env.sender_id),
                                        )
                                    })
                                    .unwrap_or((false, false))
                            } else {
                                (false, false)
                            };
                            let allowed = crate::protocol::recall_receive_allowed(
                                target_row.as_ref().map(|m| {
                                    (m.sender_id.as_str(), m.conv_id.as_str(), m.kind.as_str())
                                }),
                                &env.sender_id,
                                &conv_id,
                                is_group,
                                is_manager_here,
                                is_member_here,
                            );
                            let applied = if allowed {
                                let ok = db::apply_recall(
                                    &dbc,
                                    &conv_id,
                                    &p.target,
                                    &env.sender_id,
                                    env.seq,
                                )
                                .is_ok();
                                if !ok {
                                    state.logger.warn(
                                        "chat",
                                        format!("code=RECALL_APPLY_FAIL conv={conv_id} msg={}", p.target),
                                    );
                                }
                                if let Err(e) = db::refresh_conversation_summary(&dbc, &conv_id) {
                                    state.logger.warn(
                                        "chat",
                                        format!("code=RECALL_PREVIEW_REFRESH_FAIL conv={conv_id}：{e}"),
                                    );
                                }
                                ok
                            } else {
                                let target_matches = target_row
                                    .as_ref()
                                    .map_or(true, |message| message.conv_id == conv_id);
                                let target_recallable = target_row
                                    .as_ref()
                                    .map_or(true, |message| crate::protocol::is_recallable_kind(&message.kind));
                                if is_group && is_member_here && target_matches && target_recallable {
                                    match serde_json::to_string(&env) {
                                        Ok(envelope_json) => {
                                            match db::enqueue_pending_group_recall(
                                                &dbc,
                                                &conv_id,
                                                &p.target,
                                                &env.sender_id,
                                                &env.message_id,
                                                env.seq,
                                                &envelope_json,
                                                db::now_ms(),
                                            ) {
                                                Ok(db::PendingRecallEnqueue::Stored) => {
                                                    state.logger.info(
                                                        "chat",
                                                        format!("code=RECALL_REPLAY_QUEUED conv={conv_id} msg={} recaller={}", p.target, env.sender_id),
                                                    );
                                                }
                                                Ok(db::PendingRecallEnqueue::Duplicate) => {}
                                                Ok(db::PendingRecallEnqueue::TooLarge) => {
                                                    state.logger.warn("chat", "code=RECALL_REPLAY_TOO_LARGE 签名意图过大，未入重放队列");
                                                }
                                                Err(e) => {
                                                    state.logger.warn("chat", format!("code=RECALL_REPLAY_ENQUEUE_FAILED msg={} err={e}", p.target));
                                                }
                                            }
                                        }
                                        Err(e) => {
                                            state.logger.warn("chat", format!("code=RECALL_REPLAY_SERIALIZE_FAILED msg={} err={e}", p.target));
                                        }
                                    }
                                }
                                false
                            };
                            applied
                        };
                        if applied {
                            let _ = state.app.emit("message-recalled", &p.target);
                            // 在途附件：本机这一侧也停掉自己那笔。通知**不再外发** ——
                            // 这条 recall 帧本来就全群广播过，每台都发 FileCancel 会变成
                            // N 份取消通知（回声），而真正的发送方自己也会走到这一格。
                            cancel_local_recall_transfer(state, &p.target).await;
                            // 撤回后的原件不再被消息引用：后台回收独占受管副本。
                            let s2 = state.clone();
                            drop(tauri::async_runtime::spawn_blocking(move || {
                                crate::commands::collect_retired_files(&s2);
                            }));
                        }
                    }
                }
                // 渲染切换：只认原作者，且目标必须在本会话；LWW 后才广播给前端。
                if kind == crate::protocol::KIND_RENDER {
                    if let Ok(p) = crate::protocol::parse_render_payload(&content) {
                        // 切回文本时语言必须视为未指定（同发送端的强制规则），
                        // 否则前端会拿到 kind=text + lang 这种自相矛盾的事件。
                        let render_lang = if p.mode == "text" { None } else { p.lang.clone() };
                        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                        let allowed = db::get_message_record(&dbc, &p.target)
                            .map(|m| {
                                m.conv_id == conv_id
                                    && m.sender_id == env.sender_id
                                    && (m.kind == "code" || m.kind == "text")
                            })
                            .unwrap_or(false);
                        let applied = allowed
                            && db::apply_message_render(
                                &dbc,
                                &p.target,
                                env.seq,
                                &p.mode,
                                render_lang.as_deref(),
                            )
                            .unwrap_or(false);
                        if applied {
                            drop(dbc);
                            let _ = state.app.emit(
                                "message-render-changed",
                                &crate::state::RenderChangedInfo {
                                    msg_id: p.target,
                                    kind: p.mode,
                                    lang: render_lang,
                                },
                            );
                        }
                    }
                }
                // 群公告：**仅群主可发布/删除**。发送侧已校验（send_group_announcement），
                // 但接收侧原先没有任何检查 —— 任何持群密钥的成员构造一条
                // kind="announcement" 的群消息就能改掉所有人的公告横幅，
                // 与「公告是发给全群的权威信息」相悖，也与群名那处（同一批修的）口径不一致。
                if kind == crate::protocol::KIND_ANNOUNCEMENT
                    || kind == crate::protocol::KIND_ANNOUNCEMENT_DELETE
                {
                    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                    let is_manager = db::get_group(&dbc, &group_id_for_check)
                        .map(|g| g.is_manager(&env.sender_id))
                        .unwrap_or(false);
                    if !is_manager {
                        state.logger.warn(
                            "group",
                            format!(
                                "丢弃非群主/管理员发布的公告：sender={} group={group_id_for_check}",
                                env.sender_id
                            ),
                        );
                        return;
                    }
                }
                // 持锁块只做落库；await（fanout 转发已在前面）之后无持锁操作
                // 业务幂等裁决：Direct（含 outbox 补发）可能已经把同一 msg_id 落库，此时
                // 不得再计未读、再发 message-received，否则未读数与系统通知都会重复。
                // 与 Direct 分支共用 announced_on 裁决，两路径并发时只有一方拿到 Ok(true)。
                // 单聊与群聊走同一块 ⇒ 两种 GossipKind 都被覆盖。
                let my_name = state.nickname.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let mentions_me = conv_kind == "group"
                    && env.sender_id != state.device_id
                    && gossip_mentions_me(
                        &kind,
                        &content,
                        mentions.as_deref(),
                        &state.device_id,
                        &my_name,
                    );
                let (out_rec, inserted) = {
                    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                    // 群消息落库前的最终成员复核，必须与落库同处这一把 DB 锁内：
                    // 上面的 `group_consumable` 与群钥读取都在锁外，被移除设备可能在旧名册
                    // 仍有效时解开旧纪元帧，紧接着并发的签名移除提交并删群/删消息，之后这次
                    // 落库又会把消息和会话投影写回去（2026-12-21 场景 13：D 在
                    // `group/state=null, floor=4` 后仍残留一条 K81 的 m13b）。持有 db 锁时，
                    // 移除的 `delete_group_with_floor` 与这里的「复核+落库」只能先后发生：
                    // 删除在先 ⇒ 群行不在，本帧不落库、不建会话、不回 Ack；落库在先 ⇒ 随后
                    // 的删除会把整群消息清空。合法成员离线期间的排队消息仍照常落库。
                    if conv_kind == "group" {
                        let gid = env.group_id.as_deref().unwrap_or_default();
                        match db::group_message_members_current(
                            &dbc,
                            gid,
                            &state.device_id,
                            &env.sender_id,
                        ) {
                            Ok(true) => {}
                            Ok(false) => {
                                state.logger.warn(
                                    "group",
                                    format!(
                                        "code=GROUP_MESSAGE_DROPPED_REMOVED msg={} group={gid} sender={} —— 本机已不在本群名册，旧消息不落库、不建会话、不回 Ack",
                                        env.message_id, env.sender_id
                                    ),
                                );
                                return;
                            }
                            Err(e) => {
                                // 读失败 ≠ 已被移除：本次不写库、不确认；放锁后放行补发重入
                                //（与 friend_read_failed 同口径），等库恢复后再消费。
                                state.logger.warn(
                                    "group",
                                    format!(
                                        "code=GROUP_MESSAGE_MEMBERSHIP_READ_FAILED msg={} group={gid} err={e} —— 本次不落库，放行补发重入",
                                        env.message_id
                                    ),
                                );
                                drop(dbc);
                                allow_message_retry(state, &env.message_id, "membership_read_failed");
                                return;
                            }
                        }
                    }
                    // 展示时间用本地接收时间；排序用信封携带的逻辑序号 seq。
                    let ts = db::now_ms();
                    let seq = env.seq.max(1);
                    let rec = MessageRecord {
                        fail_code: None,
                        id: 0,
                        msg_id: env.message_id.clone(),
                        conv_id: conv_id.clone(),
                        sender_id: env.sender_id.clone(),
                        receiver_id: state.device_id.clone(),
                        kind: kind.clone(),
                        content: content.clone(),
                        ts,
                        seq,
                        status: "delivered".to_string(),
                        // #122 第二段：解出来的落点跟着这一行进库。
                        // 三态原样带过去：`None`（老对端/没带这个键）就写 NULL ⇒ 重启后仍按昵称兜底，
                        // 不许在这里替对端补成空数组（那会把"不知道"写成"谁都没 @"）。
                        mention_targets: mention_targets.clone(),
                        // 「这条是机器人代发的」标记要**跟着这条消息落库**（用户 2026-12-03）：
                        // 标记原先只在发送方本机，对端拿不到 ⇒ 群成员看到的是主人发的，
                        // 只有主人自己看得出是机器人发的。落进 `local_id`（既有列，不改表结构），
                        // 前端按同一套标记解析 ⇒ 两端看到的一样。
                        local_id: bot
                            .as_ref()
                            .map(|b| crate::protocol::bot_marker(b, &env.message_id)),
                    };
                    // **先撤后到**：撤回事件可能早于被撤回的消息到达（Gossip 泛洪与
                    // outbox 直发是两条无顺序保证的路径）。命中权威集合就直接以
                    // 「已撤回」形态入库 —— 否则消息会带着完整正文落地，撤回失效。
                    let mut rec = rec;
                    // 先撤后到：墓碑可能在**还不知道作者、类型、会话**的时候就被收下
                    // （那一刻只有"发帧人是本群成员"这一条可判）。所以命中墓碑不等于该生效 ——
                    // 消息现在到手了，用这些已知事实把它当成一条普通撤回**重判一遍**：
                    // 会话归属、作者/群主、类型分母三闸一个都不能少。
                    // 少了会怎样（2026-10-28 review 抓到的严重）：普通成员抢在目标落库前广播一条
                    // recall，就能把分母之外的行（卡片）或**另一个会话**的同名消息抹掉，
                    // 而界面上那句「群主撤回了这条消息」也跟着说错话。
                    if let Some((tconv, recaller)) = db::recall_source(&dbc, &rec.msg_id) {
                        let is_group = tconv.starts_with("group:");
                        let (is_manager, is_member) = if is_group {
                            let gid = tconv.strip_prefix("group:").unwrap_or_default().to_string();
                            db::get_group(&dbc, &gid)
                                .map(|g| {
                                    (g.is_manager(&recaller), g.members.contains(&recaller))
                                })
                                .unwrap_or((false, false))
                        } else {
                            (false, false)
                        };
                        let ok = crate::protocol::recall_receive_allowed(
                            Some((rec.sender_id.as_str(), rec.conv_id.as_str(), rec.kind.as_str())),
                            &recaller,
                            &tconv,
                            is_group,
                            is_manager,
                            is_member,
                        );
                        if ok {
                            rec.kind = crate::protocol::KIND_RECALLED.to_string();
                            rec.content = String::new();
                        } else {
                            // 墓碑留在表里（G-Set 只增不减，删它等于开第二条写路径），
                            // 但**不作用于这一行**，并且必须留痕：否则这条通道被绕过时无人知道。
                            state.logger.warn(
                                "chat",
                                format!(
                                    "code=RECALL_TOMBSTONE_NOT_APPLIED msg={} 登记于={} 撤回者={} 目标会话={} 类型={} ⇒ 重判不过，按原文落库",
                                    rec.msg_id, tconv, recaller, rec.conv_id, rec.kind
                                ),
                            );
                        }
                    }
                    // 落库 + @ 落点 + 会话投影 **同一事务**（F4）：
                    // 三件事必须一起成或一起不成 —— 否则会出现
                    // 「消息在库但 @ 落点没写」（@ 提醒丢失）或
                    // 「消息在库但会话摘要/未读停在旧值」（未读永久偏差）。
                    let projection = if crate::protocol::is_non_notifying_kind(&kind) {
                        // 静默事件（表情回应/撤回）与系统提示都不计未读、不改会话预览 ——
                        // 否则「回个表情」或「X 加入了群聊」会把会话顶到列表最前并弹通知。
                        // 但会话行必须存在，前端要靠它把事件归属到正确的会话。
                        db::ConversationProjection::Ensure {
                            kind: conv_kind,
                            name: name.clone(),
                            avatar: None,
                        }
                    } else {
                        db::ConversationProjection::Touch {
                            kind: conv_kind,
                            name: name.clone(),
                            avatar: None,
                            preview: preview.clone(),
                            unread_inc: 1,
                        }
                    };
                    let inserted = db::persist_message_and_project_with_mention_receipt(
                        &dbc,
                        &rec,
                        mentions_me,
                        &projection,
                    );
                    (rec, inserted)
                };
                let receipt_ok = match &inserted {
                    Ok(false) => {
                        let identity = {
                            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                            db::message_receipt_identity(&dbc, &env.message_id)
                        };
                        match identity {
                            Ok(Some(identity)) => {
                                receipt_identity_matches(&identity, &env, &state.device_id)
                            }
                            Ok(None) => false,
                            Err(e) => {
                                state.logger.warn("ack", format!("code=GOSSIP_RECEIPT_LOOKUP_FAILED msg={} err={e}", env.message_id));
                                false
                            }
                        }
                    }
                    Ok(true) => true,
                    Err(_) => false,
                };
                if matches!(&inserted, Ok(false)) && !receipt_ok {
                    state.logger.warn(
                        "ack",
                        format!("code=GOSSIP_RECEIPT_IDENTITY_CONFLICT kind={:?} msg={} —— 重复落库裁决命中其他身份，不确认", env.kind, env.message_id),
                    );
                }
                // 落库失败必须留痕（同上第七家）：这一格行为不改 —— Err 时既不 emit 也不回 GroupAck，
                // 发送方保留 outbox 继续补发；补的是"这台为什么没收到这条"在日志里的存在感。
                if let Err(e) = &inserted {
                    state.logger.error(
                        "chat",
                        format!(
                            "Gossip 消息落库失败 msg={}：{e} —— 不产生本地副作用，群侧不回 Ack（发送方保留待发）",
                            env.message_id
                        ),
                    );
                    // 不撤销就会把发送方之后每一份补发都判成重复（同一信封同一 id）。
                    allow_message_retry(state, &env.message_id, "insert_failed");
                }
                if conv_kind == "group" && matches!(&inserted, Ok(true)) {
                    let replayed = {
                        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                        db::replay_pending_recall_for_message(
                            &dbc,
                            &conv_id,
                            &env.message_id,
                            db::now_ms(),
                        )
                    };
                    match replayed {
                        Ok(Some(target)) => {
                            let _ = state.app.emit("message-recalled", &target);
                            cancel_local_recall_transfer(state, &target).await;
                        }
                        Ok(None) => {}
                        Err(e) => {
                            state.logger.warn("chat", format!("code=RECALL_REPLAY_FAILED msg={} err={e}", env.message_id));
                        }
                    }
                }
                // 重复投递与数据库失败都不产生本地副作用；Gossip 的转发已在上面完成。
                if announced_on(&inserted) {
                    let _ = state.app.emit(
                        "message-received",
                        &crate::state::IncomingMessage {
                            record: &out_rec,
                            mention_ids: mentions.as_deref(),
                            mention_targets: mention_targets.as_deref(),
                            delivery: delivery_label,
                            origin_ts: Some(env.ts),
                        },
                    );
                    // 代码消息的显式语言：先推进本机 LWW 表，再通知前端（顺序保证前端
                    // 先看到消息、再收到渲染事件）。没有 lang 的老发送方什么都不做。
                    if out_rec.kind == "code" {
                        if let Some(l) = lang.as_deref() {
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
                }
                // 更新会话「当前链路」：单聊消息的 hop 由 Gossip ttl 反推
                // （初始 ttl - 收到 ttl），path 取入站连接的路径（直连准确，桥接为最后一段）。
                // 仅首次落库（非重复投递）才更新，避免「走了不同路径的重复副本」干扰。
                if conv_kind == "single" && announced_on(&inserted) {
                    let hop = {
                        let gossip = state.gossip.lock().unwrap_or_else(|e| e.into_inner());
                        gossip.ttl.saturating_sub(env.ttl)
                    };
                    let path = inbound_path_kind(state, peer_id).await;
                    update_conv_link(state, &conv_id, &path, hop);
                }
                // Ack 与「是否本次新建」无关：消息已在库中（无论是哪条路径先写的）即代表已成功接收。
                if receipt_ok {
                    send_gossip_receipt(state, &env).await;
                }
            }
        }
    }
}
