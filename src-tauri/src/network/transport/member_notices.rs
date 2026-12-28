// 群成员变动（加人 / 踢人 / 退群 / 转让群主）的群内系统消息：动作判定 + 两侧共用文案 + 名字解析。
// 从 transport.rs 搬出：`include!` 回同一模块 ⇒ 模块路径、可见性、测试全名一字不变。

/// 群成员变更的**群内系统消息**文案。
///
/// 后端产生的系统消息同样要跟随语言设置 —— 前端 i18n 覆盖不到后端直接写库的行。
/// 两条文案各自只有一处实现，供「发起方」与「接收方」共用，避免措辞漂移。
/// 收到 `GroupMemberRemoved` 后本机应做的动作。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MemberRemovedAction {
    /// 忽略：非创建者发起（防成员互踢），或本消息就来自本机（本地已处理）
    Ignore,
    /// 我本人被移出：清理本地群 + 会话 + 群密钥
    RemoveSelf,
    /// 别人被移出：同步本地成员表 + 落群内系统消息
    RemoveOther,
}

/// 分支选择（纯函数，便于单测）。
///
/// 单独抽出来的理由：这次 bug 的根因就是**少了一个分支** —— 接收端只处理「我本人被
/// 移出」，其余成员直接 return，于是群里其他人的成员表不变小、也看不到任何提示。
/// 把三分支的选择做成纯函数，「必须有 RemoveOther」这件事就被测试钉住了。
///
/// 管理员 feature 后：发起者须是**群主或管理员**（`sender_is_manager`，凭本机名单判定），
/// 且**目标不能是群主**（`to_is_owner` ⇒ Ignore，管理员不能移除群主的接收侧兜底）。
pub fn member_removed_action(
    sender_is_me: bool,
    sender_is_manager: bool,
    to_is_me: bool,
    to_is_owner: bool,
) -> MemberRemovedAction {
    if sender_is_me || !sender_is_manager || to_is_owner {
        return MemberRemovedAction::Ignore;
    }
    if to_is_me {
        MemberRemovedAction::RemoveSelf
    } else {
        MemberRemovedAction::RemoveOther
    }
}

/// 往指定群的会话插一条本地系统消息。
///
/// 群的 conv_id 约定是 `group:{group_id}` —— 这个约定只有一处实现，避免各处手拼前缀。
fn departure_notice_batch(
    signed_removal: Option<&(u64, u64)>,
    local_invitation: Option<u64>,
) -> Option<u64> {
    // 已接受签名状态里的 removals 批次是全体节点一致的权威值；离线跨过重邀周期的成员
    // 本机 gk-invite 仍停在旧值，不能用它生成与在线端/群主端不同的确定性消息 id。
    signed_removal
        .map(|(batch, _)| *batch)
        .or(local_invitation)
}

fn departure_notice_id_with_conn(
    conn: &rusqlite::Connection,
    group_id: &str,
    peer: &str,
) -> Result<String, String> {
    let Some(envelope) = db::get_group_state_v2(conn, group_id)? else {
        return Ok(uuid::Uuid::new_v4().to_string());
    };
    let signed = envelope.state.removals.get(peer);
    let local = if signed.is_none() {
        Some(db::invitation_number(conn, group_id, peer).map_err(|e| e.to_string())?)
    } else {
        None
    };
    let batch = departure_notice_batch(signed, local).ok_or("missing departure batch")?;
    Ok(format!(
        "sys-departure:{}:{group_id}:{batch}:{peer}",
        group_id.len()
    ))
}

pub fn departure_notice_id(state: &AppState, group_id: &str, peer: &str) -> Option<String> {
    let result = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        departure_notice_id_with_conn(&dbc, group_id, peer)
    };
    match result {
        Ok(id) => Some(id),
        Err(e) => {
            state.logger.warn("group", format!(
                "code=GROUP_DEPARTURE_NOTICE_ID_FAILED group={group_id} peer={peer} err={e}"
            ));
            None
        }
    }
}

pub fn insert_group_system_message(state: &AppState, group_id: &str, text: &str) {
    crate::commands::insert_system_message(state, &format!("group:{group_id}"), text);
}

/// 往指定群的会话插一条**身份由事件决定**的本地系统消息（群主变更提示用）。
///
/// 同一事件在各端各自本地插入时传同一个 `msg_id`，群历史同步按 `msg_id` 去重 ⇒ 各端
/// 副本合并为一条；随机 id 会被当成不同历史互相复制（2026-12-21 四节点 e2e 复现的缺陷）。
pub fn insert_group_system_message_with_id(state: &AppState, group_id: &str, msg_id: &str, text: &str) {
    crate::commands::insert_system_message_with_id(state, &format!("group:{group_id}"), msg_id, text);
}

/// 群主变更提示的确定性消息 id：同一群、同一次转让事件在所有节点得到同一个 id。
///
/// - `event_version` 是「把 creator 换成新群主」的那一版签名状态的 `state_version`（转让
///   事件本身的身份，不随之后改名/资料更新而变）；两次真正不同的转让版本不同 ⇒ id 不同，
///   即使都转给同一个人也不会被合并成一条。
/// - 带上 `creator` 使 id 自描述，并避免不同事件在异常数据下仅靠版本撞车。
/// - `state_version` 只在群内唯一，故 `group_id` 必须在 id 里。
pub fn owner_changed_notice_msg_id(group_id: &str, event_version: u64, creator: &str) -> String {
    format!("sys-owner-changed:{group_id}:{event_version}:{creator}")
}

/// 从「旧群主 + 本机已接受状态版本 + 本次携带的转让证明链 + 候选状态」算出本次需要
/// 补播的群主变更事件（按 `state_version` 升序，每个真正换人的状态一条）。
///
/// 为什么不能只看候选版本：迟到成员沿转让链追平（例如本机停在 A，候选已是 C 签发的
/// 改名版，链上带 A→B、B→C 两跳）时，同一次变更在不同节点看到的候选版本可能不同；
/// 真正稳定的身份是「发生换人的那一版转让状态」。因此这里沿链逐个比较 creator：
/// - `state_version <= prior_version` 的旧转让证明跳过（本机早已处理过，不重播）；
/// - 只有 creator 真的变了才记一条（普通改名/成员更新为空）；
/// - A→B→C 两跳会得到两条（版本不同 ⇒ id 不同），不会被压成一条。
///
/// 调用方仍以 `signed_state_creator_changed` 为总闸（无旧群 ≠ 转让）。
pub fn signed_state_owner_change_events(
    prior_creator: &str,
    prior_version: u64,
    transfers: &[crate::e2ee_v2::GroupStateEnvelopeV2],
    candidate: &crate::e2ee_v2::GroupStateEnvelopeV2,
) -> Vec<(u64, String)> {
    let mut steps: Vec<(u64, &str)> = transfers
        .iter()
        .map(|e| (e.state.state_version, e.state.creator.as_str()))
        .chain(std::iter::once((
            candidate.state.state_version,
            candidate.state.creator.as_str(),
        )))
        .filter(|(version, _)| *version > prior_version)
        .collect();
    steps.sort_by_key(|(version, _)| *version);
    steps.dedup_by_key(|(version, _)| *version);
    let mut current = prior_creator;
    let mut events = Vec::new();
    for (version, creator) in steps {
        if creator != current {
            events.push((version, creator.to_string()));
            current = creator;
        }
    }
    events
}

/// 落一条群主变更提示：消息 id 由「群 + 转让事件版本 + 新群主」确定，文案沿用既有
/// `group_creator_changed_text` + `resolve_nickname`。本地发起方与接收方共用这一处。
pub fn insert_group_owner_changed_notice(
    state: &AppState,
    group_id: &str,
    event_version: u64,
    creator: &str,
) {
    insert_group_system_message_with_id(
        state,
        group_id,
        &owner_changed_notice_msg_id(group_id, event_version, creator),
        &group_creator_changed_text(state, &resolve_nickname(state, creator)),
    );
}

/// 签名 `GroupStateV2` 提交后是否需要补一条「群主已变更」群内提示（纯函数）。
///
/// 只有**已存在群且旧 creator 与新状态 creator 不同**才需要：
/// - `None` = 首次锚定/建群，没有“前任群主”，不该凭空播报；
/// - `Some(same)` = 普通资料/成员更新，或同一状态重放，不重复插消息；
/// - `Some(prior)` 且 `prior != next` = 真正的群主转让。active v2 接收端拒绝旧版
///   `GroupCreatorChanged` 后，这条系统提示由签名状态接收路径补发。
pub fn signed_state_creator_changed(prior_creator: Option<&str>, next_creator: &str) -> bool {
    prior_creator.is_some_and(|prior| prior != next_creator)
}

/// 已接受的新签名状态相对旧群名册移除了哪些成员（按旧名册顺序、去重）。
///
/// active v2 下旧版一次性 `GroupMemberRemoved` 被拒后，剩余成员看到的「X 已被移出群聊」
/// 系统提示必须由这份已验证的签名状态驱动，不能靠控制帧；首次锚定（无旧群）不提示。
pub fn signed_state_removed_members(
    prior_members: Option<&[String]>,
    next_members: &[String],
) -> Vec<String> {
    let Some(prior) = prior_members else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    prior
        .iter()
        .filter(|m| !next_members.iter().any(|n| n == *m) && seen.insert(m.as_str()))
        .cloned()
        .collect()
}

/// 签名移除状态被接受、本地群已删除后，按既有 `RemoveSelf` 的行为通知前端：
/// 群行与历史已经不存在，没有会话可插系统消息，只发「我被移除」+「群列表刷新」两个事件。
/// 由传输臂在 DB 锁释放后同步调用；不碰库、不 await。
pub fn emit_signed_self_removal(state: &AppState, group_id: &str) {
    let _ = state.app.emit("group-member-removed", group_id);
    let _ = state.app.emit("groups-updated", group_id);
}

/// 加人通知的文案。此前**加人完全没有通知**（只靠 GroupKey 重发 + 群消息自愈），
/// 群里其他人根本不知道多了一个成员 —— 而踢人/退群都是有系统消息的，
/// 同一类事件两种待遇。语言跟随本机设置，与既有两条同口径。
pub fn group_member_added_text(state: &AppState, name: &str) -> String {
    if state.is_zh() {
        format!("「{name}」加入了群聊")
    } else {
        format!("\"{name}\" joined the group")
    }
}

pub fn group_member_removed_text(state: &AppState, name: &str) -> String {
    if state.is_zh() {
        format!("「{name}」已被移出群聊")
    } else {
        format!("“{name}” has been removed from the group")
    }
}

/// 成员**主动退群**的群内系统消息文案（详见 `group_member_removed_text`）。
pub fn group_member_left_text(state: &AppState, name: &str) -> String {
    if state.is_zh() {
        format!("「{name}」退出了群聊")
    } else {
        format!("“{name}” left the group")
    }
}

/// **群主转让**的群内系统消息文案（详见 `group_member_removed_text`）。
///
/// 此前转让群主**没有任何群内提示**：成员表里的「群主」标记悄悄换了人，群里一声不响 ——
/// 而加人 / 踢人 / 退群三种成员变更都是有系统消息的，同类事件三种待遇。
/// 说话人视角对两侧都成立（旧群主发起、其余成员接收），所以两边共用这一句。
pub fn group_creator_changed_text(state: &AppState, name: &str) -> String {
    if state.is_zh() {
        format!("「{name}」成为新群主")
    } else {
        format!("“{name}” is now the group owner")
    }
}

/// **任命管理员**的群内系统消息（群主操作，两侧共用）。
pub fn group_admin_appointed_text(state: &AppState, name: &str) -> String {
    if state.is_zh() {
        format!("「{name}」成为管理员")
    } else {
        format!("“{name}” is now an admin")
    }
}

/// **撤销管理员**的群内系统消息（群主操作，两侧共用）。
pub fn group_admin_removed_text(state: &AppState, name: &str) -> String {
    if state.is_zh() {
        format!("「{name}」的管理员身份已被撤销")
    } else {
        format!("“{name}” is no longer an admin")
    }
}

/// id 尾巴保留几位。**必须与前端 `src/utils/memberName.ts` 的 `MEMBER_ID_TAIL_LEN` 同值**
/// （`src/utils/memberName.test.ts` 里有一格跨语言对账钉住它）。
pub const MEMBER_ID_TAIL_LEN: usize = 4;

/// 取 id 的后若干位（不足则原样）：**只用于呈现，绝不当身份键**（与前端同一立场）。
///
/// 按 `chars` 数而不是按字节切：`device_id` 目前是 ASCII，字节切片看起来安全，
/// 但这一支的**全部意义**是"任何输入都不许把界面弄坏"，字节切片遇到非 ASCII 会
/// 落在码点中间直接 panic。
pub fn member_id_tail(id: &str) -> String {
    let n = id.chars().count();
    if n > MEMBER_ID_TAIL_LEN {
        id.chars().skip(n - MEMBER_ID_TAIL_LEN).collect()
    } else {
        id.to_string()
    }
}

/// 「查不到这个人」那一支的文案（两份语言各一处，措辞与前端 i18n
/// `common.unknownMember` 逐字一致：未知成员 / Unknown member）。
pub fn unknown_member_label(zh: bool, id: &str) -> String {
    if zh {
        format!("未知成员 {}", member_id_tail(id))
    } else {
        format!("Unknown member {}", member_id_tail(id))
    }
}

/// 「这个 device_id 该显示成什么名字」的**唯一后端判据**（纯函数，可单测）。
///
/// 为什么必须和前端 `resolveMemberName` 逐格对齐（用户 2026-10-14：「名字同步，有时候还会显示
/// 设备名，会变」）：显示名以前有**三个**家 —— 前端两份（4.38.2 已收成一份）加这一份。
/// 旧顺序是「在线自报 → 请求里带的名字 → 好友昵称 → **裸 device_id**」，于是同一屏上
/// 消息气泡写好友表里的远端昵称、群系统消息写另一份在线自报（=「会变」）；两个家都查不到时
/// 落一串 `gosslan-xxxx` —— 而系统消息是**落库**的，对方后来改名也修不回历史那一条。
/// 另有第三种形态：好友昵称或请求里的名字是空串时旧代码原样返回空 ⇒「」加入了群聊。
///
/// 顺序：本机自己 → 好友表保存的远端昵称（跟随远端）→ 在线自报 → 好友请求带的名字 →
/// 「未知成员 + id 后四位」。**永不返回裸 id、永不返回空串**（空 `id` 例外：那是
/// "没有这个人"，调用方靠空串区分，与前端同一格）。
pub fn pick_member_display_name(
    id: &str,
    self_id: &str,
    self_nickname: &str,
    friend_nickname: Option<&str>,
    peer_report: Option<&str>,
    request_report: Option<&str>,
    zh: bool,
) -> String {
    if id.is_empty() {
        return String::new();
    }
    if id == self_id {
        let n = self_nickname.trim();
        return if n.is_empty() {
            if zh { "我".to_string() } else { "Me".to_string() }
        } else {
            n.to_string()
        };
    }
    // 顺序就是这一行的书写顺序：好友表远端昵称 → 在线自报 → 请求里带的名字。取**第一个非空白**的那些。
    if let Some(name) = [friend_nickname, peer_report, request_report]
        .into_iter()
        .flatten()
        .map(|v| v.trim())
        .find(|t| !t.is_empty())
    {
        return name.to_string();
    }
    unknown_member_label(zh, id)
}

pub fn resolve_nickname(state: &AppState, id: &str) -> String {
    // 自己：好友表/节点表里都没有"我"，不特判就会回落到 device_id 原文
    // （「和自己聊天」的会话名、把自己当发送者时的文案都会变成一串 gosslan-xxxx）。
    // 这一格的取数在下面三个表里都查不到"我"，所以先短路，再把其余判断交给纯函数。
    if id == state.device_id {
        return state.self_display_name();
    }
    let peer_report: Option<String> = state
        .peers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .map(|p| p.nickname.clone());
    let request_report: Option<String> = state
        .pending_requests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(id)
        .map(|r| r.from_nickname.clone());
    let friend_nickname: Option<String> = db::get_friend(
        &state.db.lock().unwrap_or_else(|e| e.into_inner()),
        id,
    )
    .map(|(n, _)| n);
    let self_nickname = state
        .nickname
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    pick_member_display_name(
        id,
        &state.device_id,
        &self_nickname,
        friend_nickname.as_deref(),
        peer_report.as_deref(),
        request_report.as_deref(),
        state.is_zh(),
    )
}

fn resolve_group_name(state: &AppState, group_id: &str) -> String {
    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(groups) = db::list_groups(&dbc) {
        if let Some(g) = groups.into_iter().find(|g| g.id == group_id) {
            return g.name;
        }
    }
    format!("群聊 {group_id}")
}

fn preview_content(kind: &str, content: &str) -> String {
    // 预览文案的唯一事实源在 `protocol::preview_text`（会话摘要 + 通知正文共用；
    // 前端 `utils/messages.ts` 的 `previewText` 与之逐项一致）。
    crate::protocol::preview_text(kind, content)
}
