// 职责边界：
// - settings KV（`gsv2:{group_id}`）中已接受的 v2 群状态：严格读取、写入与接受判定
// - 签名群资料、成员关系、已有会话标题与本机群钥的原子应用

use std::collections::BTreeMap;

use crate::e2ee_v2::{accept_group_state_after, validate_group_state_v2, GroupStateEnvelopeV2};

/// settings 里一份已接受 v2 群状态的存储键。按群 id 隔离，一个群一份。
fn group_state_v2_key(group_id: &str) -> String {
    format!("gsv2:{group_id}")
}

/// 删除成员资料，只保留已接受的版本下限，防止旧群行重现后重放历史状态。
fn forget_group_state_v2(conn: &Connection, group_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM settings WHERE key = ?1",
        [format!("gsv2-xfer:{group_id}")],
    )?;
    let key = group_state_v2_key(group_id);
    if let Some(raw) = get_setting_checked(conn, &key)? {
        if let Ok(saved) = serde_json::from_str::<GroupStateEnvelopeV2>(&raw) {
            set_setting(
                conn,
                &format!("gsv2-floor:{group_id}"),
                &saved.state.state_version.to_string(),
            )?;
        }
        conn.execute("DELETE FROM settings WHERE key = ?1", [key])?;
    }
    Ok(())
}

// 只保留最近的交接证明，限制重连帧与一次验签的开销。缺链时拒绝，绝不重置为首次入群。
const MAX_TRANSFER_PROOFS: usize = 8;

pub(crate) fn group_transfers_v2(
    conn: &Connection,
    group_id: &str,
) -> Result<Vec<GroupStateEnvelopeV2>, String> {
    let raw =
        get_setting_checked(conn, &format!("gsv2-xfer:{group_id}")).map_err(|e| e.to_string())?;
    match raw {
        Some(raw) => serde_json::from_str(&raw).map_err(|e| e.to_string()),
        None => Ok(Vec::new()),
    }
}

fn remember_transfer_v2(conn: &Connection, transfer: &GroupStateEnvelopeV2) -> Result<(), String> {
    let group_id = &transfer.state.group_id;
    let mut history = group_transfers_v2(conn, group_id)?;
    history.push(transfer.clone());
    history.drain(..history.len().saturating_sub(MAX_TRANSFER_PROOFS));
    set_setting(
        conn,
        &format!("gsv2-xfer:{group_id}"),
        &serde_json::to_string(&history).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

fn sorted_ids(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

/// 严格读取某个群已接受的 v2 群状态。
///
/// - 键不存在 ⇒ `Ok(None)`（调用方据此判断是否首次 bootstrap）；
/// - 读库失败、JSON 损坏/形状不符、键归属的群 id 与 `state.group_id` 不一致、
///   或 [`validate_group_state_v2`] 不通过 ⇒ `Err`，**绝不折成 `None`**。
///
/// 只做结构与名册校验，不要求 `issuer == state.creator`：群主转让后的状态由旧群主签发，
/// 却写着新 `creator`，必须能正常读回；签发权限由 [`accept_group_state_after`] 结合
/// 本地已接受状态判断。
pub fn get_group_state_v2(
    conn: &Connection,
    group_id: &str,
) -> Result<Option<GroupStateEnvelopeV2>, String> {
    let key = group_state_v2_key(group_id);
    let raw = get_setting_checked(conn, &key).map_err(|e| {
        format!("failed to read v2 group state for group {group_id:?} at settings key {key:?}: {e}")
    })?;
    let Some(raw) = raw else {
        return Ok(None);
    };
    let envelope: GroupStateEnvelopeV2 = serde_json::from_str(&raw).map_err(|e| {
        format!("corrupt v2 group state JSON for group {group_id:?} at settings key {key:?}: {e}")
    })?;
    if envelope.state.group_id != group_id {
        return Err(format!(
            "invalid v2 group state for group {group_id:?}: stored state belongs to group {:?}",
            envelope.state.group_id
        ));
    }
    validate_group_state_v2(&envelope)
        .map_err(|e| format!("invalid stored v2 group state for group {group_id:?}: {e}"))?;
    Ok(Some(envelope))
}

/// 本机当前 Ed25519 身份是否仍绑定在已接受状态的 `me` 自证上。
///
/// `get_group_state_v2` 已经校验了整份状态与每条成员自证的签名；这里再按设备 id 找到
/// 本机自己的那一条，要求版本受支持且公钥等于当前本地身份公钥。身份密钥被换掉/恢复
/// 成另一套之后，旧状态里 `me` 的自证不再能代表本机 ⇒ 身份绑定失败（fail closed）。
fn local_identity_matches_state(
    state: &crate::e2ee_v2::GroupStateV2,
    me: &str,
    me_ed25519: &str,
) -> bool {
    state.v2_members.iter().any(|a| {
        a.version == crate::e2ee_v2::MEMBER_V2_VERSION
            && crate::e2ee_v2::v2_attestation_matches_identity(a, me, me_ed25519)
    })
}

/// 已接受签名 v2 状态的治理权威快照（只读）：`(state.creator, state.key_epoch)`。
///
/// 治理权看「本机是否已接受一份有效签名的 `gsv2:` 状态、当前群行存在，且本机当前
/// Ed25519 身份仍等于状态里 `me` 的已验签自证公钥」：
/// - 没有 `gsv2:`，或已有状态但当前群行不存在 ⇒ `Ok(None)`（真 legacy / 无群可管）；
/// - `gsv2:` 损坏或验签/结构校验失败、群行/存储读库失败 ⇒ `Err`（调用方 fail closed，
///   绝不能折成 legacy 把管理权交还旧管理员）；
/// - 已接受状态存在但本地身份公钥与状态里 `me` 的自证不符（身份被换、旧状态仍绑旧钥）
///   ⇒ `Err`（fail closed）：既不假报 v2，也不折成 legacy 把管理权交给「设备 id 没变、
///   但密钥已换」的新身份；未换身份的其它成员 `me` 自证仍吻合，治理权威保持有效；
/// - **不**要求当前群钥、对端自证、名册/群名/管理员/`creator`/epoch 与 legacy 群行一致：
///   那些是「实际保护能力」（[`group_v2_active`]）的条件。暂时缺证明、缺钥或群名漂移时，
///   管理权仍归已接受签名状态的 `creator`，旧管理员与旧通道不得借机扩权或回滚。
///
/// 权限与单调性由接受路径 [`accept_group_state_after`] 负责（本地已有状态时只接受严格
/// 更高版本、且只能由当前签名 `creator` 签发）；本函数只读取已落库的已接受状态，不比较
/// legacy 行，因此旧 legacy 转让/改名帧无法改变权威，也不存在按旧状态回退的入口。
pub fn group_v2_authority_state(
    conn: &rusqlite::Connection,
    group_id: &str,
    me: &str,
    me_ed25519: &str,
) -> Result<Option<(String, u64)>, String> {
    let Some(envelope) = get_group_state_v2(conn, group_id)? else {
        return Ok(None);
    };
    if get_group_checked(conn, group_id)
        .map_err(|e| e.to_string())?
        .is_none()
    {
        return Ok(None);
    }
    if !local_identity_matches_state(&envelope.state, me, me_ed25519) {
        return Err(format!(
            "local identity key does not match accepted v2 group state for group {group_id:?}: \
             restore the original identity key or recreate the group"
        ));
    }
    Ok(Some((envelope.state.creator, envelope.state.key_epoch)))
}

/// 该群的管理权是否由已接受的签名 `gsv2` 状态治理（严格读取，见
/// [`group_v2_authority_state`]）。
///
/// 这是**管理权威**的唯一判据，与 [`group_v2_active`]（实际保护能力）解耦：
/// 缺当前群钥/缺对端自证/名册或群名不一致都只影响保护能力，不会把管理权交还旧管理员。
/// 真 legacy 群（从未接受过签名状态）返回 `Ok(false)`，沿用旧版群主/管理员规则。
/// 损坏状态或读库失败返回 `Err`，调用方必须 fail closed。
pub fn group_v2_authority(
    conn: &rusqlite::Connection,
    group_id: &str,
    me: &str,
    me_ed25519: &str,
) -> Result<bool, String> {
    Ok(group_v2_authority_state(conn, group_id, me, me_ed25519)?.is_some())
}

/// 已接受 v2 状态存在时，群消息发送者的当前 Ed25519 身份是否等于状态里该成员的
/// 已验签自证公钥。
///
/// - 没有 `gsv2:`（真 legacy 群）⇒ `Ok(true)`，保持旧版静态成员表 / 好友锚点行为；
/// - 有 `gsv2:` 但本地身份与状态 `me` 自证不符、或状态/存储读取失败 ⇒ `Err`（调用方
///   必须 fail closed：既不能消费新身份签的消息，也不能把它当 legacy 放行）；
/// - 发送者不在状态名册、缺自证或当前公钥与状态自证不符 ⇒ `Ok(false)`；
/// - 发送者当前公钥与已验签成员自证一致 ⇒ `Ok(true)`。
///
/// 发送者公钥必须来自传输层已验签的 Hello / 好友锚点（调用方把已通过信任门与信封验签的
/// `sender_ed25519` 传进来）；这里负责把它钉到已接受签名状态的成员证明上，设备 id
/// 字符串相同本身不算数。
pub fn group_v2_sender_allowed(
    conn: &rusqlite::Connection,
    group_id: &str,
    sender_id: &str,
    sender_ed25519: &str,
    me: &str,
    me_ed25519: &str,
) -> Result<bool, String> {
    let Some(envelope) = get_group_state_v2(conn, group_id)? else {
        return Ok(true);
    };
    if !local_identity_matches_state(&envelope.state, me, me_ed25519) {
        return Err(format!(
            "local identity key does not match accepted v2 group state for group {group_id:?}"
        ));
    }
    Ok(crate::e2ee_v2::member_ed25519_from_state(&envelope.state, sender_id).as_deref()
        == Some(sender_ed25519))
}

/// 群历史同步页只有 `sender_id`、没有信封上的 Ed25519 公钥；已接受 v2 状态存在时，对
/// **当前成员**用本机保存的当前 Hello / 好友身份证据（`v2att:{sender}` 与
/// `friends.ed25519_pubkey`）核对其仍绑定在状态成员自证上；对**不在当前名册里**的发送者
/// 按设计 §6.4 的「已授权当前成员证词」接收。
///
/// 设计 §6.4 的边界（历史语义不变 / 没有 sender-origin proof）：
/// - 群历史页由持有当前 epoch 群钥的**当前成员**密封交出，是授权成员的证词；
/// - 历史条目没有原始发送者独立签名，本机这里也只有 `sender_id` 一个字段；
/// - v2 不承诺按发送者证明历史，也不承诺“新成员看不到旧历史”。
///
/// 因此判定分两档（**不能**要求非当前 sender 仍在当前名册/当前身份证据里）：
/// - **当前成员**（`member_ed25519_from_state` 找到唯一有效自证）：保持换身份硬闸——
///   `sender_id == me` 时本机身份已通过入口校验，直接放行；否则至少存在一种当前身份证据
///   （v2att、friend ed25519），且所有存在的证据都等于状态里该成员的已验签自证公钥
///   ⇒ `Ok(true)`；缺失全部证据或任一证据不符 ⇒ `Ok(false)`。这堵的是「实时入站已经校验
///   发送者当前公钥，但重连时群历史同步按 sender_id 直接把换身份后的消息重新灌回库里」
///   那条旁路。
/// - **非当前成员**（不在状态名册/没有状态内自证：已退群、被移除的前成员，或从未入群的
///   任意 sender_id）：一律 `Ok(true)`。这里只有 `sender_id`，本机无法区分“前成员”与
///   “任意未知 id”；若因不在当前名册/缺当前证据就拒绝，前成员离群前的历史会被静默丢掉
///   （而页面照样推进游标、甚至写 `done`）。按当前成员证词接收，不声称这是发送者本人
///   签过的历史。这不是“按发送者证明历史”，也没有放宽当前成员的身份硬闸。
///
/// - 无 `gsv2:`（真 legacy 群）⇒ `Ok(true)`，保留旧行为；
/// - 本地身份与状态 `me` 自证不符、状态/存储/身份证据读取失败 ⇒ `Err`（调用方整页
///   fail closed，不得降级为 legacy 或只跳过坏行）。
pub fn group_v2_history_sender_allowed(
    conn: &rusqlite::Connection,
    group_id: &str,
    sender_id: &str,
    me: &str,
    me_ed25519: &str,
) -> Result<bool, String> {
    let Some(envelope) = get_group_state_v2(conn, group_id)? else {
        return Ok(true);
    };
    if !local_identity_matches_state(&envelope.state, me, me_ed25519) {
        return Err(format!(
            "local identity key does not match accepted v2 group state for group {group_id:?}"
        ));
    }
    let Some(expected) = crate::e2ee_v2::member_ed25519_from_state(&envelope.state, sender_id)
    else {
        // 非当前成员：按 §6.4 的当前成员证词接收。只凭 `sender_id` 无法把“前成员”与
        // “从未入群的任意 id”分开；拒绝它们会把前成员离群前的历史随游标一起静默丢掉。
        // 当前成员仍走下面的换身份硬闸（`expected` 存在时）。
        return Ok(true);
    };
    if sender_id == me {
        return Ok(true);
    }
    let mut anchors = 0usize;
    if let Some(att) = get_peer_v2_attestation(conn, sender_id) {
        anchors += 1;
        if att.device_id != sender_id
            || !crate::e2ee_v2::v2_attestation_matches_identity(&att, sender_id, &expected)
        {
            return Ok(false);
        }
    }
    if let Some((_, Some(friend_ed))) =
        get_friend_pubkeys_checked(conn, sender_id).map_err(|e| e.to_string())?
    {
        anchors += 1;
        if friend_ed != expected {
            return Ok(false);
        }
    }
    Ok(anchors > 0)
}

/// 当前本地群钥是否就绪：`gk:{group}` 存在、是规范 base64 的 32 字节密钥，且未被退役。
///
/// 只读判定，不修改任何状态；读库失败返回 `Err`（调用方 fail closed）。这是
/// [`group_v2_active`]「实际保护能力」的一部分，**不是**治理权威的条件。
fn current_group_key_valid(
    conn: &rusqlite::Connection,
    group_id: &str,
) -> Result<bool, String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let Some(encoded) = get_setting_checked(conn, &format!("gk:{group_id}"))
        .map_err(|e| format!("failed to read current group key for group {group_id:?}: {e}"))?
    else {
        return Ok(false);
    };
    let decoded: Option<[u8; 32]> = STANDARD
        .decode(&encoded)
        .ok()
        .and_then(|raw| raw.try_into().ok());
    if decoded.is_none() {
        return Ok(false);
    }
    let retired = get_setting_checked(conn, &retired_key_slot(group_id, &encoded))
        .map_err(|e| format!("failed to read retired group key marker for group {group_id:?}: {e}"))?;
    Ok(retired.is_none())
}

/// 当前群是否具备完整的 v2 **实际保护能力**（**不是**管理权威；管理权威见
/// [`group_v2_authority`]）：已接受的签名状态仍与当前群行、群钥 epoch、
/// 当前成员/管理员名册完全一致，每个当前成员都能拿出可绑定的 v2 自证，且本机确实
/// 持有与 `key_epoch` 对应的当前群钥（`gk:` 存在、32 字节 base64、未被退役）。
///
/// - 没有已接受状态，或当前群行不存在 ⇒ `Ok(false)`（按 legacy 处理）；
/// - `gsv2:` 损坏/验签失败、群行/群钥/存储读库失败 ⇒ `Err`（调用方 fail closed）；
/// - **本机当前 Ed25519 身份不等于已接受状态里 `me` 的已验签自证公钥**（身份换钥后旧状态
///   仍绑旧公钥）⇒ `Ok(false)`（实际保护能力不完整；有签名权威时保护级别命令因
///   [`group_v2_authority`] 返回 `Err` 而显示 unknown，绝不报 `"v2"`，也不静默降 legacy）；
/// - 任一名册字段或 `key_epoch` 不一致、`v2_members` 未精确覆盖当前成员、
///   任一非本机当前成员缺少可验证的对端自证、本机不在当前成员里，或**当前群钥
///   缺失/非法/已退役** ⇒ `Ok(false)`（保护能力不完整；有签名权威时保护级别为
///   `"unknown"`，绝不报 `"v2"`）。
///
/// `key_epoch == 0` 的签名状态（尚未安装任何群钥）同样不具备实际保护能力：缺当前
/// 群钥即 `Ok(false)`。本机 `me` 的自证以签名状态里已验签的那一份为准
/// （[`get_group_state_v2`] 已校验封套与每条成员自证的签名），不要求另存 `v2att:{me}`；
/// 其余当前成员必须同时有 `v2att:{member}`、自证与 Hello 绑定的身份一致，且通过
/// [`group_proof_matches_binding`]（版本正确、不与好友锚定公钥冲突）。
pub fn group_v2_active(
    conn: &rusqlite::Connection,
    group_id: &str,
    me: &str,
    me_ed25519: &str,
) -> Result<bool, String> {
    let Some(envelope) = get_group_state_v2(conn, group_id)? else {
        return Ok(false);
    };
    let Some(group) = get_group_checked(conn, group_id).map_err(|e| e.to_string())? else {
        return Ok(false);
    };
    let state = &envelope.state;
    // 本机当前身份必须仍等于状态里 me 的已验签自证公钥；身份换掉后旧状态不能冒充 v2。
    if !local_identity_matches_state(state, me, me_ed25519) {
        return Ok(false);
    }

    let mut state_members = state.members.clone();
    state_members.sort();
    let mut group_members = group.members.clone();
    group_members.sort();
    if state_members != group_members {
        return Ok(false);
    }

    let mut state_admins = state.admins.clone();
    state_admins.sort();
    let mut group_admins = group.admins.clone();
    group_admins.sort();
    if state_admins != group_admins {
        return Ok(false);
    }

    if state.creator != group.creator || state.name != group.name {
        return Ok(false);
    }

    if state.key_epoch != group_key_epoch(conn, group_id).map_err(|e| e.to_string())? {
        return Ok(false);
    }
    if !current_group_key_valid(conn, group_id)? {
        return Ok(false);
    }

    let mut attested = state
        .v2_members
        .iter()
        .map(|a| a.device_id.as_str())
        .collect::<Vec<_>>();
    attested.sort_unstable();
    if attested != state_members.iter().map(String::as_str).collect::<Vec<_>>() {
        return Ok(false);
    }
    if state
        .v2_members
        .iter()
        .any(|a| a.version != crate::e2ee_v2::MEMBER_V2_VERSION)
    {
        return Ok(false);
    }
    for member in &group.members {
        if member == me {
            continue;
        }
        let Some(state_proof) = state.v2_members.iter().find(|a| &a.device_id == member) else {
            return Ok(false);
        };
        let Some(peer_proof) = get_peer_v2_attestation(conn, member) else {
            return Ok(false);
        };
        if !crate::e2ee_v2::v2_attestation_matches_identity(
            &peer_proof,
            member,
            &state_proof.ed25519_pubkey,
        ) {
            return Ok(false);
        }
        if !group_proof_matches_binding(conn, &peer_proof)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// 把一份 v2 群状态写入 settings 键 `gsv2:{group_id}`。
///
/// **调用方必须先校验**（正常入口是 [`accept_group_state_v2`]）：本函数不重复
/// `validate_group_state_v2`，也不碰 `groups` 表。单条 UPSERT 原子生效；JSON 序列化
/// 失败映射为 `rusqlite::Error::ToSqlConversionFailure`，不 panic。
fn set_group_state_v2(conn: &Connection, envelope: &GroupStateEnvelopeV2) -> rusqlite::Result<()> {
    let value = serde_json::to_string(envelope)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    set_setting(conn, &group_state_v2_key(&envelope.state.group_id), &value)
}

fn group_wrap_context(group: &str, epoch: u64, issuer: &str, recipient: &str) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&("gosslan/v2/group-key-wrap", group, epoch, issuer, recipient))
        .map_err(|e| e.to_string())
}

/// 本机当前群钥是否已经就是这份已验签状态所封装的当前钥。
///
/// 只读、严格：`gk:{group}` 必须与恢复出的 32 字节钥的**规范 base64** 逐字相等、未登记
/// 退役，且 `gk-epoch:{group}` 与 `state.key_epoch` 一致。读库 / 解析 epoch 失败返回 `Err`
/// （不折成“需要恢复”后覆盖）。
fn local_group_key_matches_recovered(
    conn: &Connection,
    group_id: &str,
    canonical_b64: &str,
    key_epoch: u64,
) -> Result<bool, String> {
    if get_setting_checked(conn, &format!("gk:{group_id}"))
        .map_err(|e| format!("failed to read current group key for group {group_id:?}: {e}"))?
        .as_deref()
        != Some(canonical_b64)
    {
        return Ok(false);
    }
    if get_setting_checked(conn, &retired_key_slot(group_id, canonical_b64))
        .map_err(|e| format!("failed to read retired group key marker for group {group_id:?}: {e}"))?
        .is_some()
    {
        return Ok(false);
    }
    Ok(group_key_epoch(conn, group_id)
        .map_err(|e| format!("failed to read group key epoch for group {group_id:?}: {e}"))?
        == key_epoch)
}

/// 同一份已提交签名状态重送、但本机当前群钥缺失或错误时，从**已验签状态里本机的
/// key_wrap** 恢复当前群钥。
///
/// 只用于非当前群主的成员：群主（签名状态的 creator）缺钥/错钥保持既有 fail-closed，
/// 由调用方返回 `Err`（不 ACK，也不从同状态重送自愈）。
/// 事务内只写群钥相关设置（`gk:` / `gk-epoch:` / 退役标记 / 换钥重封的 outbox 与 gfk）：
/// 不推进 `state_version`，不改名册 / 群名 / 管理员 / 签名状态，也不清 departed / leave
/// 记录或补提示。任何写入失败都整体回滚并返回 `Err`；调用方只在 `Ok(true)` 后回 ACK。
fn recover_group_key_from_signed_state_v2(
    conn: &Connection,
    group_id: &str,
    raw: [u8; 32],
    key_epoch: u64,
) -> Result<(), String> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let encoded = STANDARD.encode(raw);
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    recover_group_key_in_tx(&tx, group_id, &encoded).map_err(|e| e.to_string())?;
    set_setting(&tx, &format!("gk-epoch:{group_id}"), &key_epoch.to_string())
        .map_err(|e| e.to_string())?;
    // 恢复钥由已验签状态认证；此前错误轮换留下的退役标记不得继续拦住它成为有效保护。
    delete_setting(&tx, &retired_key_slot(group_id, &encoded)).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

/// 接收 v2 群状态。`forwarder` 为 `None` 表示直连签发者本人（传输层已比对
/// `envelope.issuer == peer_id` 与本次 Hello 公钥）；`Some((peer, hello_key))` 表示由
/// 一名非签发者的当前成员原样转交（传输层已比对 Hello 公钥与成员自证）。
///
/// 转发者必须出现在候选签名名册中、且 `hello_key` 等于状态里该成员的 v2 自证公钥；
/// 转发路径不接受没有本地已接受状态的首次交付（bootstrap 只走群主直连，避免成员
/// 借转发把群主身份锚到伪造的 legacy 群行上）。封套签名、签发者权限、版本单调与
/// 转让链仍全部由 [`accept_group_state_v2`] 校验。
/// 同一份已提交封套重送不重复落库，不发 UI 事件。
pub(crate) fn apply_direct_group_state_v2(
    conn: &Connection,
    candidate: &GroupStateEnvelopeV2,
    transfers: &[GroupStateEnvelopeV2],
    forwarder: Option<(&str, &str)>,
    me: &str,
    identity: &crate::crypto::Identity,
    installed: impl FnOnce([u8; 32]),
) -> Result<bool, String> {
    let my_key = identity.ed25519_public_b64();
    let state = &candidate.state;
    if let Some((peer, peer_key)) = forwarder {
        let bound = peer != candidate.issuer
            && state.members.iter().any(|m| m == peer)
            && state.v2_members.iter().any(|a| {
                a.device_id == peer
                    && a.ed25519_pubkey == peer_key
                    && a.version == crate::e2ee_v2::MEMBER_V2_VERSION
            });
        if !bound {
            return Err("forwarder is not a current member bound to the signed state".into());
        }
    }
    if state.state_version == 0 || (state.key_epoch == 0 && !state.key_wraps.is_empty())
        || (state.key_epoch > 0 && state.key_wraps.len() != state.members.len()) {
        return Err("unsupported group state version or key material".into());
    }
    if state.name.trim().is_empty()
        || state.name.chars().count() > crate::commands::MAX_GROUP_NAME_LEN
        || state.admins.len() > crate::state::MAX_GROUP_ADMINS
    {
        return Err("invalid group name or administrator count".into());
    }
    if !state
        .v2_members
        .iter()
        .any(|a| a.device_id == me && a.ed25519_pubkey == my_key)
    {
        return Err("missing local member identity".into());
    }
    if !state
        .v2_members
        .iter()
        .any(|a| a.device_id == candidate.issuer && a.ed25519_pubkey == candidate.issuer_ed25519)
    {
        return Err("issuer key does not match member proof".into());
    }
    let current = get_group_checked(conn, &state.group_id)
        .map_err(|e| e.to_string())?
        .ok_or("missing group")?;
    if !current.members.iter().any(|id| id == me) || transfers.len() > MAX_TRANSFER_PROOFS {
        return Err("local membership or creator mismatch".into());
    }
    // 过渡期仍由 GroupKey 处理入群。迟到的签名快照不能单独把刚退群的人加回来。
    // Bootstrap still requires an exact local invitation in accept_group_state_v2.
    // Once anchored, only our own membership must precede this signed update.
    let seen = self_invitation_number(conn, &state.group_id, &state.creator)
        .map_err(|e| e.to_string())?;
    if state.v2_members.len() != state.members.len()
        || state.invite_batches.get(me).is_some_and(|batch| *batch < seen)
    {
        return Err("group membership requires a current invitation".into());
    }
    let same_state = get_setting_checked(conn, &group_state_v2_key(&state.group_id))
        .map_err(|e| e.to_string())?
        == Some(serde_json::to_string(candidate).map_err(|e| e.to_string())?);
    if !same_state {
        for proof in &state.v2_members {
            if !group_proof_matches_binding(conn, proof)?
                || get_peer_v2_attestation(conn, &proof.device_id)
                    .is_some_and(|p| p.ed25519_pubkey != proof.ed25519_pubkey)
            {
                return Err("unsupported or conflicting member identity".into());
            }
        }
    }
    let key = if state.key_epoch > 0 {
        validate_group_state_v2(candidate)?;
        let wrap = state.key_wraps.iter().find(|w| w.member_id == me).ok_or("missing group key wrap")?;
        let aad = group_wrap_context(&state.group_id, state.key_epoch, &candidate.issuer, me)?;
        Some(crate::crypto::unwrap_group_v2(identity, &aad, &wrap.sealed_key).ok_or("invalid group key wrap")?)
    } else { None };
    if same_state {
        // 同一份已提交封套重送：不再重复写状态 / 名册 / 群名 / 提示，也绝不因“状态相同”
        // 跳过群钥校验。候选必须先验签（key_epoch>0 在解封前已验过），再确认本机当前群钥
        // 确实可用；缺失 / 错误时从这份已验签状态的 key_wrap 恢复当前钥。
        if state.key_epoch == 0 {
            validate_group_state_v2(candidate)?;
        }
        let Some(raw) = key else {
            return Ok(false);
        };
        let canonical_b64 = {
            use base64::{engine::general_purpose::STANDARD, Engine};
            STANDARD.encode(raw)
        };
        // A grant may arrive before its signed roster. A delayed duplicate must not
        // retire that authenticated key or ACK recovery of the superseded epoch.
        let slot = observed_grant_slot(&state.group_id, &state.creator);
        if let Some(stamp) = get_setting_checked(conn, &slot).map_err(|e| e.to_string())? {
            let (epoch, digest): (u64, String) = serde_json::from_str(&stamp)
                .map_err(|_| "invalid observed group key grant".to_string())?;
            if state.key_epoch < epoch
                || (state.key_epoch == epoch && crate::crypto::sha256_hex(canonical_b64.as_bytes()) != digest)
            {
                return Err("duplicate state conflicts with observed group key grant".into());
            }
        }
        if local_group_key_matches_recovered(conn, &state.group_id, &canonical_b64, state.key_epoch)? {
            return Ok(false);
        }
        if state.creator == me {
            // 群主是签名状态的当前签发权威：本地当前群钥缺失/错误时保持既有的群主侧
            // fail-closed（场景 20：不发布无钥状态、不接受 legacy grant、不发送待发群文件），
            // 不从同状态重送自愈。必须返回 Err 而非 Ok(false)：后者会被上层当作成功 ACK，
            // 又回到“假确认但没有当前钥”的缺陷。
            return Err(
                "local creator current group key is missing or invalid; refusing same-state recovery"
                    .into(),
            );
        }
        let recovered = raw;
        recover_group_key_from_signed_state_v2(conn, &state.group_id, recovered, state.key_epoch)?;
        installed(recovered);
        return Ok(true);
    }
    accept_group_state_v2(conn, candidate, transfers, key, forwarder.is_some(), me)?;
    if let Some(raw) = key { installed(raw); }
    Ok(true)
}

/// 接收「群主签名的更高版本状态已不再包含本机」的移除通知（设计 §6.5）。
///
/// 本地必须仍有群行。以已验证的签名状态为锚点，首次接收则核对旧群主与邀请批次。候选由当前群主签发
/// （或沿 `transfers` 的连续群主转让链接续）、`state_version` 严格更高、成员表不含 `me`，
/// 且封套/成员证明全部通过 [`validate_group_state_v2`]。这里**不安装任何新群密钥**：
/// 被移除者已不在名册中，候选没有发给它的密钥封装，本函数也不解封/写入 `gk:` 或 epoch；
/// 成功时复用 [`delete_group`] 的本地清理语义（保留 `gsv2-floor` / `gk-left` 等标记），并把
/// `gsv2-floor` 至少抬到已接受的候选 `state_version`（高版本移除状态不得让旧状态在群行重现后
/// 重放），返回 `true`。任何拒绝都发生在删除之前，本地群与锚点保持原样。
pub(crate) fn apply_direct_group_state_v2_removal(
    conn: &Connection,
    candidate: &GroupStateEnvelopeV2,
    transfers: &[GroupStateEnvelopeV2],
    me: &str,
) -> Result<bool, String> {
    let state = &candidate.state;
    let group_id = state.group_id.as_str();
    validate_group_state_v2(candidate)?;
    if state.members.iter().any(|m| m == me) {
        return Err("candidate state still includes local member".into());
    }
    if transfers.len() > MAX_TRANSFER_PROOFS {
        return Err("too many transfer proofs".into());
    }
    let local = get_group_state_v2(conn, group_id)?;
    let legacy = get_group_checked(conn, group_id)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "missing local group".to_string())?;
    if let Some(local) = local.as_ref() {
        // 转让链只在内存里验签接续：被移除者不需要把链落库，也不会因此安装任何密钥。
        // 链上每一步必须是真的群主转让（issuer != 新 creator），与正常接受路径同一口径。
        let mut anchor = local;
        for step in transfers
            .iter()
            .filter(|e| e.state.state_version > local.state.state_version)
        {
            if step.state.group_id != group_id {
                return Err("transfer proof group id differs from removal state".into());
            }
            if step.state.creator == step.issuer
                || (step.state.key_epoch == 0 && !step.state.key_wraps.is_empty())
                || (step.state.key_epoch > 0 && step.state.key_wraps.len() != step.state.members.len())
                || step
                    .state
                    .v2_members
                    .iter()
                    .any(|a| a.version != crate::e2ee_v2::MEMBER_V2_VERSION)
            {
                return Err("invalid transfer proof".into());
            }
            accept_group_state_after(Some(anchor), step)?;
            anchor = step;
        }
        accept_group_state_after(Some(anchor), candidate)
            .map_err(|e| format!("rejected v2 removal state for group {group_id:?}: {e}"))?;
    } else {
        // 升级后尚未接受任何签名状态的成员：只信任本地 legacy 群行已绑定的 creator
        // 及其连续签名转让链。无锚点移除只能删除本地群，绝不安装候选里的新群钥/新状态。
        if !legacy.members.iter().any(|member| member == me) {
            return Err("local member is not in the legacy group".into());
        }
        if let Some(raw) = get_setting_checked(conn, &format!("gsv2-floor:{group_id}"))
            .map_err(|e| e.to_string())?
        {
            let floor: u64 = raw.parse().map_err(|_| "invalid group deletion floor".to_string())?;
            if state.state_version <= floor {
                return Err("state version predates group deletion".into());
            }
        }
        // A deleted group may already have been re-invited by a newer grant before
        // its first roster arrives. A prior exclusion cannot remove that membership.
        let seen = self_invitation_number(conn, group_id, &legacy.creator)
            .map_err(|e| e.to_string())?;
        if state.removals.get(me).map_or(0, |(batch, _)| *batch) < seen {
            return Err("removal predates current invitation".into());
        }
        let owner_key = get_friend_pubkeys_checked(conn, &legacy.creator)
            .map_err(|e| e.to_string())?.and_then(|(_, ed)| ed);
        let mut steps: Vec<&GroupStateEnvelopeV2> = transfers
            .iter()
            .filter(|step| step.state.state_version > 0)
            .collect();
        steps.sort_by_key(|step| step.state.state_version);
        let mut expected_issuer = legacy.creator.clone();
        let mut previous: Option<&GroupStateEnvelopeV2> = None;
        for step in steps {
            if previous.is_none() && step.issuer != expected_issuer {
                if step.state.creator == expected_issuer {
                    // 这条转让已反映在本地 legacy creator 上；链从它之后接续即可。
                    continue;
                }
                return Err("invalid transfer proof".into());
            }
            if step.state.group_id != group_id || step.state.creator == step.issuer {
                return Err("invalid transfer proof".into());
            }
            if step.state.key_epoch == 0 && !step.state.key_wraps.is_empty()
                || step.state.key_epoch > 0
                    && step.state.key_wraps.len() != step.state.members.len()
                || step
                    .state
                    .v2_members
                    .iter()
                    .any(|a| a.version != crate::e2ee_v2::MEMBER_V2_VERSION)
            {
                return Err("invalid transfer proof".into());
            }
            match previous {
                Some(anchor) => accept_group_state_after(Some(anchor), step)?,
                None => {
                    // Only the final issuer is bound to the live Hello. A historical
                    // owner in a transfer proof needs an independent local anchor.
                    if owner_key.as_deref() != Some(step.issuer_ed25519.as_str()) {
                        return Err("missing trusted legacy owner for transfer".into());
                    }
                    accept_group_state_after(None, step)?;
                }
            }
            expected_issuer = step.state.creator.clone();
            previous = Some(step);
        }
        if previous.is_none() && owner_key.as_ref().is_some_and(|k| k != &candidate.issuer_ed25519) {
            return Err("legacy owner identity changed".into());
        }
        if candidate.issuer != expected_issuer || state.creator != candidate.issuer {
            return Err(format!(
                "missing local v2 group state anchor; anchorless removal issuer is not the local legacy creator (expected {expected_issuer})"
            ));
        }
        if let Some(previous) = previous {
            if state.state_version <= previous.state.state_version {
                return Err("state version must strictly increase".into());
            }
        }
        accept_group_state_after(previous, candidate)
            .map_err(|e| format!("rejected v2 removal state for group {group_id:?}: {e}"))?;
    }
    // 群主本人必须仍是候选名册成员，且 issuer 字段绑定到名册里的那条自证公钥。
    if !state
        .v2_members
        .iter()
        .any(|a| a.device_id == candidate.issuer && a.ed25519_pubkey == candidate.issuer_ed25519)
    {
        return Err("issuer key does not match member proof".into());
    }
    delete_group_with_floor(conn, group_id, Some(state.state_version))
        .map_err(|e| format!("failed to delete group {group_id:?} after signed removal: {e}"))?;
    // 被群主签名移除不是主动退群：清掉本机可能残留的旧退出证明，避免之后重连时
    // 把上一次自愿退群的旧证明当成本次退出意图重发。
    clear_group_leave_self_proof(conn, group_id)?;
    Ok(true)
}

/// 被移除成员离线时，群主把待重投的移除通知按 peer 持久化在 settings
/// `gsv2-left-pending:{peer}`（JSON 数组，可同时记录多个群）。读失败/坏 JSON 返回 `Err`，
/// 绝不折成空列表后整份覆盖。
fn pending_removal_state_key(peer: &str) -> String {
    format!("gsv2-left-pending:{peer}")
}

pub(crate) fn pending_removal_state_groups(
    conn: &Connection,
    peer: &str,
) -> Result<Vec<String>, String> {
    match get_setting_checked(conn, &pending_removal_state_key(peer)).map_err(|e| e.to_string())? {
        Some(raw) => serde_json::from_str(&raw)
            .map_err(|e| format!("corrupt pending removal state for peer {peer:?}: {e}")),
        None => Ok(Vec::new()),
    }
}

/// 登记一条待重投的移除通知（幂等）；只改 settings，不动群状态。
pub(crate) fn mark_pending_removal_state(
    conn: &Connection,
    peer: &str,
    group_id: &str,
) -> Result<(), String> {
    let mut ids = pending_removal_state_groups(conn, peer)?;
    if ids.iter().any(|id| id == group_id) {
        return Ok(());
    }
    ids.push(group_id.to_string());
    set_setting(
        conn,
        &pending_removal_state_key(peer),
        &serde_json::to_string(&ids).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

/// 投递成功后清掉该 peer 的这条移除通知；清空后删除 settings 键，避免空数组残留。
pub(crate) fn clear_pending_removal_state(
    conn: &Connection,
    peer: &str,
    group_id: &str,
) -> Result<(), String> {
    let mut ids = pending_removal_state_groups(conn, peer)?;
    let before = ids.len();
    ids.retain(|id| id != group_id);
    if ids.len() == before {
        return Ok(());
    }
    if ids.is_empty() {
        delete_setting(conn, &pending_removal_state_key(peer)).map_err(|e| e.to_string())
    } else {
        set_setting(
            conn,
            &pending_removal_state_key(peer),
            &serde_json::to_string(&ids).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())
    }
}

// ---- 群状态送达确认（GroupStateAck）的持久水位与有界重投登记 ----

/// 心跳对同一未确认版本的最多发送次数（初始发送计入第 1 次）。
/// 老端不认识 `GroupStateAck` ⇒ 永远不确认；次数用尽后停止心跳复送，但保留 pending
/// 记录（不静默清掉），直到匹配 ACK 或 `confirmed >= pending.version` 才清除。
pub(crate) const GROUP_STATE_RETRY_MAX_ATTEMPTS: u32 = 3;
/// 第 1 次发送成功入队后的心跳退避；第 2 次之后拉长到 30s，第 3 次即封顶。
const GROUP_STATE_RETRY_BACKOFF_MS: [i64; 2] = [5_000, 30_000];

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PendingGroupState {
    pub version: u64,
    #[serde(default)]
    pub attempts: u32,
    /// Unix ms；到期前心跳不重投（Hello 仍可按既有整份同步路径立即重发）。
    #[serde(default)]
    pub next_retry_at: i64,
}

/// 每 peer 的群状态送达跟踪，持久化在 settings `gsv2-ack:{peer}`（一个 JSON 对象）。
///
/// `confirmed` 是已被该 peer 明确确认的最高 `state_version`（按群）；`pending` 是本机
/// 已签发/已发送但尚未获得匹配 ACK 的版本与重投退避。二者放在同一个 settings 值里，
/// 确认水位与清 pending 才会原子生效；不新增表/队列/迁移。
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PeerGroupStateDelivery {
    #[serde(default)]
    pub confirmed: std::collections::BTreeMap<String, u64>,
    #[serde(default)]
    pub pending: std::collections::BTreeMap<String, PendingGroupState>,
}

fn group_state_delivery_key(peer: &str) -> String {
    format!("gsv2-ack:{peer}")
}

/// 读某 peer 的群状态送达跟踪；坏 JSON/读失败返回 `Err`（不折成空记录后覆盖）。
pub(crate) fn group_state_ack_state(
    conn: &Connection,
    peer: &str,
) -> Result<PeerGroupStateDelivery, String> {
    match get_setting_checked(conn, &group_state_delivery_key(peer)).map_err(|e| e.to_string())? {
        Some(raw) => serde_json::from_str(&raw)
            .map_err(|e| format!("corrupt group state delivery tracking for peer {peer:?}: {e}")),
        None => Ok(PeerGroupStateDelivery::default()),
    }
}

fn write_group_state_ack_state(
    conn: &Connection,
    peer: &str,
    tracking: &PeerGroupStateDelivery,
) -> Result<(), String> {
    let key = group_state_delivery_key(peer);
    if tracking.confirmed.is_empty() && tracking.pending.is_empty() {
        delete_setting(conn, &key).map_err(|e| e.to_string())
    } else {
        set_setting(
            conn,
            &key,
            &serde_json::to_string(tracking).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())
    }
}

/// 登记「该 peer 需要收到某个群状态版本」；幂等，同一版本保留已累计的重投次数。
///
/// - 已确认到该版本或更高 ⇒ 不登记，并清掉更旧的 pending（confirmed newer）；
/// - 已有更高版本 pending ⇒ 不让旧版本把待确认水位回退；
/// - 新版本（比 pending 高）⇒ 替换 pending 并重置重投预算。
pub(crate) fn mark_group_state_pending(
    conn: &Connection,
    peer: &str,
    group_id: &str,
    version: u64,
    now_ms: i64,
) -> Result<(), String> {
    if version == 0 {
        return Ok(());
    }
    let mut tracking = group_state_ack_state(conn, peer)?;
    let confirmed = tracking.confirmed.get(group_id).copied().unwrap_or(0);
    if confirmed >= version {
        let stale = tracking
            .pending
            .get(group_id)
            .is_some_and(|p| p.version <= version);
        if stale {
            tracking.pending.remove(group_id);
            write_group_state_ack_state(conn, peer, &tracking)?;
        }
        return Ok(());
    }
    match tracking.pending.get(group_id) {
        Some(p) if p.version >= version => return Ok(()),
        _ => {}
    }
    tracking.pending.insert(
        group_id.to_string(),
        PendingGroupState {
            version,
            attempts: 0,
            next_retry_at: now_ms,
        },
    );
    write_group_state_ack_state(conn, peer, &tracking)
}

/// 记录一次「已成功入队」的发送尝试并安排下一次心跳复送（有界退避）。
///
/// 只在 `try_send` 返回 Ok（帧已进队列）时调用；失败/无链路不消耗重试预算，
/// pending 保持 due，由后续 Hello/心跳继续补发。
pub(crate) fn note_group_state_send_attempt(
    conn: &Connection,
    peer: &str,
    group_id: &str,
    version: u64,
    now_ms: i64,
) -> Result<(), String> {
    let mut tracking = group_state_ack_state(conn, peer)?;
    let Some(pending) = tracking.pending.get_mut(group_id) else {
        return Ok(());
    };
    if pending.version != version {
        return Ok(());
    }
    pending.attempts = pending.attempts.saturating_add(1);
    pending.next_retry_at = if pending.attempts >= GROUP_STATE_RETRY_MAX_ATTEMPTS {
        i64::MAX
    } else {
        now_ms.saturating_add(GROUP_STATE_RETRY_BACKOFF_MS[(pending.attempts - 1) as usize])
    };
    write_group_state_ack_state(conn, peer, &tracking)
}

/// 取当前到点且仍有重投预算的 pending（按群 id 排序，便于测试与日志可复现）。
pub(crate) fn due_group_state_pending(
    conn: &Connection,
    peer: &str,
    now_ms: i64,
    max_attempts: u32,
) -> Result<Vec<(String, u64, u32)>, String> {
    let tracking = group_state_ack_state(conn, peer)?;
    let mut due: Vec<(String, u64, u32)> = tracking
        .pending
        .iter()
        .filter(|(_, p)| p.attempts < max_attempts && p.next_retry_at <= now_ms)
        .map(|(group, p)| (group.clone(), p.version, p.attempts))
        .collect();
    due.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(due)
}

/// 清掉某群的正常送达 pending（只在确认不再适用时调用，例如 peer 已不是当前成员/群已删除）。
pub(crate) fn clear_group_state_pending(
    conn: &Connection,
    peer: &str,
    group_id: &str,
) -> Result<(), String> {
    let mut tracking = group_state_ack_state(conn, peer)?;
    if tracking.pending.remove(group_id).is_some() {
        write_group_state_ack_state(conn, peer, &tracking)?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum GroupStateAckOutcome {
    Accepted {
        confirmed: u64,
        cleared_pending: bool,
        cleared_removal: bool,
    },
    Ignored(&'static str),
}

/// 核验并应用一条 `GroupStateAck`（调用方已核对 `from == TCP peer_id` 且不是本机）。
///
/// 只接受本机确实签发/发送过、且当前仍有效的版本：
/// - `state_version` 不得超过当前已落库 `gsv2` 版本（没签发过的版本不认）；
/// - 当前成员：该 peer 必须有该群的 pending 记录，或该版本等于当前已签发版本；
///   允许迟到的旧版本 ACK 只推进 confirmed（不动更高 pending），但绝不凭 ACK 回退状态；
/// - 已被移除者：仅当 `gsv2-left-pending:{peer}` 含本群且 ACK 版本等于当前移除状态版本
///   （移除通知发的就是这份）才接受，随后清 `gsv2-left-pending`；
/// - 错群/错版本/无 pending/已确认更高 ⇒ `Ignored`，不改任何持久化内容。
///
/// 清除 pending 只有两条路：匹配 ACK（本函数）或 `confirmed >= pending.version`
/// （确认水位更高，见 `mark_group_state_pending` / 本函数更新 confirmed 后）。
pub(crate) fn acknowledge_group_state_delivery(
    conn: &Connection,
    peer: &str,
    group_id: &str,
    state_version: u64,
) -> Result<GroupStateAckOutcome, String> {
    let Some(envelope) = get_group_state_v2(conn, group_id)? else {
        return Ok(GroupStateAckOutcome::Ignored("unknown_group"));
    };
    let current_version = envelope.state.state_version;
    if state_version == 0 || state_version > current_version {
        return Ok(GroupStateAckOutcome::Ignored("version_not_issued"));
    }
    let mut tracking = group_state_ack_state(conn, peer)?;
    let confirmed = tracking.confirmed.get(group_id).copied().unwrap_or(0);
    let pending = tracking.pending.get(group_id).cloned();
    let removal_pending = pending_removal_state_groups(conn, peer)?
        .iter()
        .any(|g| g == group_id);
    let is_current_member = envelope.state.members.iter().any(|m| m == peer);
    let matches_removal = match envelope.state.removals.get(peer) {
        Some(&(batch, first)) => state_version >= first
            && invitation_number(conn, group_id, peer).map_err(|e| e.to_string())? == batch,
        None => state_version == current_version,
    };
    if confirmed >= state_version {
        // 重复 ACK 默认幂等忽略，但上一次 ACK 若在「水位已推进、pending/移除待办未清」之间
        // 崩溃，重复 ACK 必须能修复这份合法残留。只修 <= 已确认水位的 pending，旧 ACK
        // 不得碰更高的 pending；非当前成员的移除待办仅认当前移除版本。
        let repair_pending = pending.as_ref().is_some_and(|p| p.version <= confirmed);
        let repair_removal = !is_current_member
            && removal_pending
            && matches_removal;
        if !repair_pending && !repair_removal {
            return Ok(GroupStateAckOutcome::Ignored("stale_or_duplicate"));
        }
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        let cleared_pending = repair_pending
            && tracking
                .pending
                .get(group_id)
                .is_some_and(|p| p.version <= confirmed)
            && {
                tracking.pending.remove(group_id);
                write_group_state_ack_state(&tx, peer, &tracking)?;
                true
            };
        if repair_removal {
            clear_pending_removal_state(&tx, peer, group_id)?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        return Ok(GroupStateAckOutcome::Accepted {
            confirmed,
            cleared_pending,
            cleared_removal: repair_removal,
        });
    }
    if is_current_member {
        let Some(pending) = pending else {
            return Ok(GroupStateAckOutcome::Ignored("no_pending_state"));
        };
        // 版本必须是「当前已签发版本」或「pending 记录覆盖的版本」；中间未登记版本不认。
        if state_version != current_version && state_version > pending.version {
            return Ok(GroupStateAckOutcome::Ignored("version_not_sent"));
        }
        let next_confirmed = confirmed.max(state_version);
        tracking.confirmed.insert(group_id.to_string(), next_confirmed);
        let cleared_pending = if pending.version <= state_version {
            tracking.pending.remove(group_id);
            true
        } else {
            false
        };
        let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
        write_group_state_ack_state(&tx, peer, &tracking)?;
        tx.commit().map_err(|e| e.to_string())?;
        return Ok(GroupStateAckOutcome::Accepted {
            confirmed: next_confirmed,
            cleared_pending,
            cleared_removal: false,
        });
    }
    // 非当前成员：只有「确有待重投的移除通知且 ACK 版本 == 当前移除状态版本」才认。
    if !removal_pending || !matches_removal {
        return Ok(GroupStateAckOutcome::Ignored("not_a_current_recipient"));
    }
    let next_confirmed = confirmed.max(state_version);
    tracking.confirmed.insert(group_id.to_string(), next_confirmed);
    let cleared_pending = tracking.pending.remove(group_id).is_some();
    // 水位推进与移除待办清理必须同事务：任一步失败都整体回滚，重复 ACK 可再次修复。
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    write_group_state_ack_state(&tx, peer, &tracking)?;
    clear_pending_removal_state(&tx, peer, group_id)?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(GroupStateAckOutcome::Accepted {
        confirmed: next_confirmed,
        cleared_pending,
        cleared_removal: true,
    })
}

/// 移除通知重投的幂等确认：本机已删群、锚点已清，且持久化 `gsv2-floor` 已 ≥ 候选版本
/// ⇒ 同一移除状态再次到达时无需再删一次，但仍可回 ACK（防首条 ACK 丢失后发送端永远留 pending）。
///
/// 不改变任何群状态；只读取当前状态/floor 并验证候选本身（签名/名册/密钥封装结构）。
pub(crate) fn group_state_v2_removal_already_applied(
    conn: &Connection,
    candidate: &GroupStateEnvelopeV2,
    me: &str,
) -> Result<bool, String> {
    validate_group_state_v2(candidate)?;
    let group_id = candidate.state.group_id.as_str();
    if candidate.state.members.iter().any(|m| m == me) {
        return Ok(false);
    }
    if get_group_checked(conn, group_id)
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Ok(false);
    }
    if get_group_state_v2(conn, group_id)?.is_some() {
        return Ok(false);
    }
    let floor = get_setting_checked(conn, &format!("gsv2-floor:{group_id}"))
        .map_err(|e| e.to_string())?
        .and_then(|raw| raw.parse::<u64>().ok());
    // A retry may carry a newer roster, but must identify the same exclusion.
    Ok(floor.is_some_and(|floor| floor >= candidate.state.state_version
        || candidate.state.removals.get(me).is_some_and(|(_, first)| *first <= floor)))
}

/// 非群主收到真实 `GroupMemberLeft` 后，把「某成员已主动退群」持久化在 settings
/// `gsv2-departed:{group_id}`（JSON 数组）。群主离线期间，本机已接受签名状态仍可能是含
/// 退群者的旧版本；记录用于拒绝旧群主回来时按陈旧名册重发的 legacy `GroupKeyGrant`
/// 快照把退群者重新写回本机名册，直到群主处理退群并发布新的签名状态。
fn departed_members_key(group_id: &str) -> String {
    format!("gsv2-departed:{group_id}")
}

/// 读本群持久化的主动退群成员（按登记顺序）。坏 JSON/读失败返回 `Err`（fail closed）。
pub(crate) fn departed_members(conn: &Connection, group_id: &str) -> Result<Vec<String>, String> {
    match get_setting_checked(conn, &departed_members_key(group_id)).map_err(|e| e.to_string())? {
        Some(raw) => serde_json::from_str(&raw)
            .map_err(|e| format!("corrupt departed member list for group {group_id:?}: {e}")),
        None => Ok(Vec::new()),
    }
}

/// 登记一名主动退群成员（幂等）；只改 settings，不动群状态/名册。
pub(crate) fn mark_departed_member(
    conn: &Connection,
    group_id: &str,
    member: &str,
) -> Result<(), String> {
    let mut ids = departed_members(conn, group_id)?;
    if ids.iter().any(|id| id == member) {
        return Ok(());
    }
    ids.push(member.to_string());
    set_setting(
        conn,
        &departed_members_key(group_id),
        &serde_json::to_string(&ids).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

/// 清除该群全部主动退群记录（签名状态已推进或群已删除）；空后删除 settings 键。
pub(crate) fn clear_departed_members(conn: &Connection, group_id: &str) -> Result<(), String> {
    if departed_members(conn, group_id)?.is_empty() {
        return Ok(());
    }
    delete_setting(conn, &departed_members_key(group_id)).map_err(|e| e.to_string())
}

/// 只有已接受签名 v2 状态的群才记录「主动退群」：真 legacy 群沿用旧通道，行为不变。
pub(crate) fn record_voluntary_departure(
    conn: &Connection,
    group_id: &str,
    member: &str,
) -> Result<(), String> {
    if get_group_state_v2(conn, group_id)?.is_none() {
        return Ok(());
    }
    mark_departed_member(conn, group_id, member)
}

/// 快照名册里出现的已登记主动退群成员（不区分本机当前名册是否已含他们）：
/// legacy `GroupKey` 快照把这些人带回来时要整笔拒绝。
pub(crate) fn departed_members_in_roster(
    conn: &Connection,
    group_id: &str,
    roster: &[String],
) -> Result<Vec<String>, String> {
    Ok(departed_members(conn, group_id)?
        .into_iter()
        .filter(|departed| roster.iter().any(|member| member == departed))
        .collect())
}

/// 快照名册里仍包含、但本机当前群名册已不含的主动退群成员：旧群主的 legacy 快照会把
/// 他们重新写回名册。返回这些人供 `handle_group_key` 在拒绝后回告群主。
pub(crate) fn departed_members_reintroduced(
    conn: &Connection,
    group_id: &str,
    roster: &[String],
) -> Result<Vec<String>, String> {
    let current = get_group_checked(conn, group_id).map_err(|e| e.to_string())?;
    Ok(departed_members_in_roster(conn, group_id, roster)?
        .into_iter()
        .filter(|departed| {
            !current
                .as_ref()
                .is_some_and(|group| group.members.iter().any(|member| member == departed))
        })
        .collect())
}

// ---------------------------------------------------------------------------
// 主动退群的签名证明（2026-12-25，发布阻塞项：无证明转告可踢人）
//
// 证明原样保存在既有 settings 里，不新增表/队列：
// - `gsv2-leave-self:{group}`：退群者本机在删除本地群之前/同一事务提交前写下的
//   「退出意图 + 原始证明」，供重启/重连/心跳后再次发给群主（离线退群仍能被帮助）。
// - `gsv2-leave-proofs:{group}`：其他成员收到的有效原始证明（按成员只保留最新一份），
//   群主回来时用它**原样转告**；非群主不得自行编造证明或把无证明转告当授权。
// - `gsv2-leave-applied:{group}`：群主已处理的 event_id 列表，重复证明不再轮换/发布。
// ---------------------------------------------------------------------------

/// 收到的有效退群证明最多保留多少份（每个成员只留最新一份）。
const MAX_RECEIVED_LEAVE_PROOFS: usize = 48;
/// 群主已处理的退群 event_id 最多记住多少条（有界，防止 settings 无限增长）。
const MAX_APPLIED_LEAVE_EVENTS: usize = 128;

fn group_leave_proofs_key(group_id: &str) -> String {
    format!("gsv2-leave-proofs:{group_id}")
}

fn group_leave_applied_key(group_id: &str) -> String {
    format!("gsv2-leave-applied:{group_id}")
}

fn group_leave_self_key(group_id: &str) -> String {
    format!("gsv2-leave-self:{group_id}")
}

/// 读取本机收到的有效退群证明；坏 JSON/读失败返回 `Err`（fail closed，绝不折成空列表）。
pub(crate) fn group_leave_proofs(
    conn: &Connection,
    group_id: &str,
) -> Result<Vec<crate::e2ee_v2::GroupMemberLeaveProofV2>, String> {
    let key = group_leave_proofs_key(group_id);
    match get_setting_checked(conn, &key).map_err(|e| e.to_string())? {
        Some(raw) => serde_json::from_str(&raw)
            .map_err(|e| format!("corrupt stored leave proofs for group {group_id:?} at {key:?}: {e}")),
        None => Ok(Vec::new()),
    }
}

/// 原样保存一份已校验的退群证明（按 device 只保留最新一次；同一 event_id 幂等）。
pub(crate) fn remember_group_leave_proof(
    conn: &Connection,
    group_id: &str,
    proof: &crate::e2ee_v2::GroupMemberLeaveProofV2,
) -> Result<(), String> {
    let mut proofs = group_leave_proofs(conn, group_id)?;
    if proofs
        .iter()
        .any(|stored| stored.event_id == proof.event_id && stored == proof)
    {
        return Ok(());
    }
    // 同一成员重新入群后再次退群时，旧批次的证明不能覆盖/冒充最新证明；
    // 只保留每位成员最新一次收到且通过校验的原始证明。
    proofs.retain(|stored| stored.device_id != proof.device_id);
    proofs.push(proof.clone());
    if proofs.len() > MAX_RECEIVED_LEAVE_PROOFS {
        proofs.drain(..proofs.len() - MAX_RECEIVED_LEAVE_PROOFS);
    }
    set_setting(
        conn,
        &group_leave_proofs_key(group_id),
        &serde_json::to_string(&proofs).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

/// 取某成员被保存的**原始**退群证明（转告时原样发送，不重新签名/不改字段）。
pub(crate) fn group_leave_proof_for(
    conn: &Connection,
    group_id: &str,
    member: &str,
) -> Result<Option<crate::e2ee_v2::GroupMemberLeaveProofV2>, String> {
    Ok(group_leave_proofs(conn, group_id)?
        .into_iter()
        .rev()
        .find(|proof| proof.device_id == member))
}

/// 清掉本机收到的所有退群证明（签名状态已推进/群已删除）。
pub(crate) fn clear_group_leave_proofs(conn: &Connection, group_id: &str) -> Result<(), String> {
    if group_leave_proofs(conn, group_id)?.is_empty() {
        return Ok(());
    }
    delete_setting(conn, &group_leave_proofs_key(group_id)).map_err(|e| e.to_string())
}

/// 读取退群者本机保存的「退出意图 + 原始证明」；坏 JSON/读失败返回 `Err`（fail closed）。
pub(crate) fn self_group_leave_proof(
    conn: &Connection,
    group_id: &str,
) -> Result<Option<crate::e2ee_v2::GroupMemberLeaveProofV2>, String> {
    let key = group_leave_self_key(group_id);
    match get_setting_checked(conn, &key).map_err(|e| e.to_string())? {
        Some(raw) => serde_json::from_str(&raw).map(Some).map_err(|e| {
            format!("corrupt local leave proof for group {group_id:?} at {key:?}: {e}")
        }),
        None => Ok(None),
    }
}

/// 退群事务内持久化原始证明（先于本地群删除；delete_group 不清这个键）。
pub(crate) fn remember_group_leave_self_proof(
    conn: &Connection,
    group_id: &str,
    proof: &crate::e2ee_v2::GroupMemberLeaveProofV2,
) -> Result<(), String> {
    if proof.group_id != group_id {
        return Err("leave proof belongs to another group".into());
    }
    set_setting(
        conn,
        &group_leave_self_key(group_id),
        &serde_json::to_string(proof).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

/// 清除本机上次退群时保存的证明（被移除/重新入群后不再重发旧退出意图）。
pub(crate) fn clear_group_leave_self_proof(conn: &Connection, group_id: &str) -> Result<(), String> {
    delete_setting(conn, &group_leave_self_key(group_id)).map_err(|e| e.to_string())?;
    delete_setting(conn, &group_leave_relay_key(group_id)).map_err(|e| e.to_string())
}

fn group_leave_relay_key(group_id: &str) -> String {
    format!("gsv2-leave-relay:{group_id}")
}

/// 退群时记住当时仍在群内的其他成员。退群者本机已删群、无法再从群状态得知该把原始
/// 退群证明重发给谁；这份名单让以后只连到非群主的成员也能收到同一份证明并转告群主。
pub(crate) fn remember_group_leave_relay_peers(
    conn: &Connection,
    group_id: &str,
    peers: &[String],
) -> Result<(), String> {
    let mut targets: Vec<String> = peers
        .iter()
        .filter(|peer| !peer.is_empty())
        .cloned()
        .collect();
    targets.sort();
    targets.dedup();
    set_setting(
        conn,
        &group_leave_relay_key(group_id),
        &serde_json::to_string(&targets).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

/// 当前建链 peer 是该退群事件当时的成员时，返回仍需原样重投的 `(group_id, 原始证明)`。
/// 坏记录/读库错误一律 `Err`（调用方只记录，不凭空构造证明）。
pub(crate) fn leave_relay_proofs_for_peer(
    conn: &Connection,
    peer: &str,
) -> Result<Vec<(String, crate::e2ee_v2::GroupMemberLeaveProofV2)>, String> {
    let mut stmt = conn
        .prepare("SELECT key,value FROM settings WHERE key LIKE 'gsv2-leave-relay:%' ORDER BY key")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|e| e.to_string())?;
    let mut found = Vec::new();
    for row in rows {
        let (key, raw) = row.map_err(|e| e.to_string())?;
        let Some(group_id) = key.strip_prefix("gsv2-leave-relay:") else {
            continue;
        };
        let targets: Vec<String> = serde_json::from_str(&raw)
            .map_err(|e| format!("corrupt leave relay list for group {group_id:?}: {e}"))?;
        if !targets.iter().any(|target| target == peer) {
            continue;
        }
        if let Some(proof) = self_group_leave_proof(conn, group_id)? {
            found.push((group_id.to_string(), proof));
        }
    }
    Ok(found)
}

/// 群主已处理的退群 event_id 列表（坏 JSON/读失败返回 `Err`，fail closed）。
pub(crate) fn group_leave_events_applied(
    conn: &Connection,
    group_id: &str,
) -> Result<Vec<String>, String> {
    let key = group_leave_applied_key(group_id);
    match get_setting_checked(conn, &key).map_err(|e| e.to_string())? {
        Some(raw) => serde_json::from_str(&raw)
            .map_err(|e| format!("corrupt applied leave events for group {group_id:?} at {key:?}: {e}")),
        None => Ok(Vec::new()),
    }
}

pub(crate) fn leave_event_is_applied(
    conn: &Connection,
    group_id: &str,
    event_id: &str,
) -> Result<bool, String> {
    Ok(group_leave_events_applied(conn, group_id)?
        .iter()
        .any(|applied| applied == event_id))
}

/// 在群主移除成员/轮换群钥的同一事务里登记 event_id（重复 event 不再处理/轮换）。
pub(crate) fn remember_group_leave_event(
    conn: &Connection,
    group_id: &str,
    event_id: &str,
) -> Result<(), String> {
    if event_id.is_empty() {
        return Err("empty leave event id".into());
    }
    let mut events = group_leave_events_applied(conn, group_id)?;
    if events.iter().any(|applied| applied == event_id) {
        return Ok(());
    }
    events.push(event_id.to_string());
    if events.len() > MAX_APPLIED_LEAVE_EVENTS {
        events.drain(..events.len() - MAX_APPLIED_LEAVE_EVENTS);
    }
    set_setting(
        conn,
        &group_leave_applied_key(group_id),
        &serde_json::to_string(&events).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}

/// 群删除时清掉收到的证明与已处理事件（保留 `gsv2-leave-self`：退群者还需它重发）。
pub(crate) fn clear_group_leave_relay_state(conn: &Connection, group_id: &str) -> Result<(), String> {
    clear_group_leave_proofs(conn, group_id)?;
    if !group_leave_events_applied(conn, group_id)?.is_empty() {
        delete_setting(conn, &group_leave_applied_key(group_id)).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 校验一份入站退群证明在本机的治理/成员/新鲜度约束。
///
/// 两条角色路径（判定以**已接受签名状态**的 creator 为准，不以 TCP 对端自报为准）：
/// - 本机是群主：证明签名必须由当前已接受状态里 `proof.device_id` 的已验签成员自证公钥
///   验证；群 id / 消息 `from` / 当前非群主成员关系一致；`state_version` 必须
///   `1..=本地已接受版本`（允许群主先接受了别的状态更新，但绝不允许未来版本）；
///   `invitation_number` 必须等于群主本机该成员的当前 `gk-invite` 批次（重邀后旧
///   批次证明立即失效）；event_id 已处理过返回 [`LeaveProofStatus::DuplicateEvent`]，
///   绝不重复移除/轮换/发布。
/// - 本机不是群主：无法读取群主的邀请计数器，因此以「证明状态版本必须等于本机已接受
///   版本」作为新鲜度闸：重邀后状态版本前进，旧批次证明在非群主这里也不被接受；只做
///   成员表同步/记录退群，不换钥、不发布状态。无证明或任何一项不符一律 `Err`，
///   调用方不得改成员表。
///
/// `reporter` 是 TCP 对端（转告者）；`reported_from` 是帧里的 `from`。转告时要求
/// 转告者是本机当前成员（状态名册与本地群行都包含），直接通知时二者必须相同。
pub(crate) fn verify_group_member_leave_proof(
    conn: &Connection,
    group_id: &str,
    reported_from: &str,
    reporter: &str,
    proof: &crate::e2ee_v2::GroupMemberLeaveProofV2,
    me: &str,
    me_ed25519: &str,
) -> Result<LeaveProofStatus, String> {
    let Some(envelope) = get_group_state_v2(conn, group_id)? else {
        return Err("missing accepted v2 group state".into());
    };
    let state = &envelope.state;
    if !local_identity_matches_state(state, me, me_ed25519) {
        return Err("local identity does not match accepted v2 group state".into());
    }
    let local_is_owner = state.creator == me;
    // 群主先按 event_id 判重：已处理过的证明即使成员已被移除、自证已不在新状态里，
    // 也必须识别为重复证明而不是再次移除/轮换。
    if local_is_owner && leave_event_is_applied(conn, group_id, &proof.event_id)? {
        return Ok(LeaveProofStatus::DuplicateEvent);
    }
    if proof.group_id != group_id {
        return Err("leave proof group_id does not match the group".into());
    }
    if proof.device_id != reported_from {
        return Err("leave proof device_id does not match message from".into());
    }
    let Some(member_key) = crate::e2ee_v2::member_ed25519_from_state(state, &proof.device_id)
    else {
        return Err("leaver has no valid current member attestation".into());
    };
    if !crate::e2ee_v2::verify_group_member_leave_v2(proof, &member_key) {
        return Err("invalid leave proof signature".into());
    }
    if !state.members.iter().any(|member| member == &proof.device_id) {
        return Err("leaver is not a current signed member".into());
    }
    if state.creator == proof.device_id {
        return Err("group owner must transfer before leaving".into());
    }
    let Some(group) = get_group_checked(conn, group_id).map_err(|e| e.to_string())? else {
        return Err("group not found".into());
    };
    if group.creator != state.creator {
        return Err("local group creator differs from accepted v2 state".into());
    }
    if !group.members.iter().any(|member| member == &proof.device_id) {
        return Err("leaver is not in the local group roster".into());
    }
    if reporter != reported_from
        && (!state.members.iter().any(|member| member == reporter)
            || !group.members.iter().any(|member| member == reporter))
    {
        return Err("relay reporter is not a current member".into());
    }
    if local_is_owner {
        if proof.state_version == 0 || proof.state_version > state.state_version {
            return Err(format!(
                "leave proof state_version {} is not accepted at owner state_version {}",
                proof.state_version, state.state_version
            ));
        }
        // 当前成员以**已接受签名状态**里的邀请批次为准（群主转让后新群主靠旧主签过的
        // `invite_batches` 知道该成员当前批次）；旧状态没有该字段时回退本机 `gk-invite`。
        let expected = match state.invite_batches.get(&proof.device_id) {
            Some(batch) => *batch,
            None => invitation_number(conn, group_id, &proof.device_id).map_err(|e| e.to_string())?,
        };
        if proof.invitation_number != expected {
            return Err(format!(
                "leave proof invitation batch {} is not current ({expected})",
                proof.invitation_number
            ));
        }
    } else if proof.state_version != state.state_version {
        return Err(format!(
            "leave proof state_version {} is not the accepted state_version {}",
            proof.state_version, state.state_version
        ));
    }
    Ok(LeaveProofStatus::Valid)
}

/// 校验结果：有效或 event_id 已被群主处理过（重复投递，必须幂等忽略）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LeaveProofStatus {
    Valid,
    DuplicateEvent,
}

/// 退群者本机生成原始证明：绑定当前已接受 gsv2 的 `state_version` 与本机从当前群主
/// 收到的邀请批次；没有已接受签名状态时返回 `Ok(None)`（真 legacy 群走旧的无证明通道）。
///
/// 本地身份与状态中 `me` 的自证不一致时返回 `Err`（不能拿换掉的身份去签一份不会被
/// 当前成员自证承认的证明；调用方记录后仍可完成本地退群，只是不发送无效证明）。
pub(crate) fn build_self_leave_proof(
    conn: &Connection,
    group_id: &str,
    me: &str,
    identity: &crate::crypto::Identity,
) -> Result<Option<crate::e2ee_v2::GroupMemberLeaveProofV2>, String> {
    let Some(envelope) = get_group_state_v2(conn, group_id)? else {
        return Ok(None);
    };
    let state = &envelope.state;
    let my_key = identity.ed25519_public_b64();
    let signed_me = state.members.iter().any(|member| member == me)
        && state.v2_members.iter().any(|a| {
            a.device_id == me
                && a.ed25519_pubkey == my_key
                && a.version == crate::e2ee_v2::MEMBER_V2_VERSION
        });
    if !signed_me {
        return Err("local identity is not a current signed member of the group".into());
    }
    if state.creator == me {
        return Err("group owner must transfer before leaving".into());
    }
    // 转让后新群主尚未发来自己的 grant 时，本机 gk-seen:{newOwner} 仍缺省；已接受签名
    // 状态里的当前邀请批次才是群主校验时使用的权威值。旧格式状态没有该映射时才回退
    // gk-seen。
    let invitation = match state.invite_batches.get(me) {
        Some(batch) => *batch,
        None => self_invitation_number(conn, group_id, &state.creator).map_err(|e| e.to_string())?,
    };
    let event_id = uuid::Uuid::new_v4().to_string();
    Ok(Some(crate::e2ee_v2::sign_group_member_leave_v2(
        identity,
        me,
        group_id,
        invitation,
        state.state_version,
        &event_id,
    )))
}

fn group_proof_matches_binding(
    conn: &Connection,
    proof: &crate::e2ee_v2::MemberV2Attestation,
) -> Result<bool, String> {
    if proof.version != crate::e2ee_v2::MEMBER_V2_VERSION {
        return Ok(false);
    }
    let pinned = get_friend_pubkeys_checked(conn, &proof.device_id)
        .map_err(|e| e.to_string())?
        .and_then(|(_, ed)| ed);
    Ok(!pinned.is_some_and(|key| key != proof.ed25519_pubkey))
}

/// 校验并接受一份 v2 群状态；群资料和 `gsv2:{group_id}` 同事务生效。
///
/// - 候选自身先过 [`validate_group_state_v2`]（签名、名册、成员证明、密钥封装）。
/// - 本地已有状态：严格读回后交给 [`accept_group_state_after`] 判断（同群、由本地
///   `creator` 签发、`state_version` 严格递增、`key_epoch` 不回退、既有成员公钥不变）。
/// - 本地无状态（首次 bootstrap）：必须有同 id 的 legacy `groups` 行，且其 `creator`、
///   成员集合、管理员集合（后两者与顺序无关）与候选完全一致；`issuer` 必须等于
///   `state.creator`；再走 [`accept_group_state_after`] 的 `None` 分支做结构校验。
///   转发交付（`forwarded = true`）不能自举首次锚点：没有本地已接受状态时只允许
///   群主直连（传输层已绑定 `issuer == peer`），否则成员可借转发做 creator=self TOFU。
/// - 本地存储损坏/读失败、legacy 群读取失败都直接报错，**不会被当成"首次状态"**；
///   任何拒绝都在写入之前返回，因此不会留下半份状态。
fn accept_group_state_v2(
    conn: &Connection,
    candidate: &GroupStateEnvelopeV2,
    transfers: &[GroupStateEnvelopeV2],
    key: Option<[u8; 32]>,
    forwarded: bool,
    me: &str,
) -> Result<(), String> {
    let group_id = candidate.state.group_id.as_str();
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let local = get_group_state_v2(&tx, group_id)?;
    // 转让证明只推进验签锚点。无锚点时不能用附件自举，旧名册也不能覆盖当前表。
    let mut anchor = local.as_ref();
    if let Some(saved) = local.as_ref() {
        for step in transfers
            .iter()
            .filter(|e| e.state.state_version > saved.state.state_version)
        {
            if step.state.creator == step.issuer
                || (step.state.key_epoch == 0 && !step.state.key_wraps.is_empty())
                || (step.state.key_epoch > 0 && step.state.key_wraps.len() != step.state.members.len())
                || step
                    .state
                    .v2_members
                    .iter()
                    .any(|a| a.version != crate::e2ee_v2::MEMBER_V2_VERSION)
            {
                return Err("invalid transfer proof".into());
            }
            accept_group_state_after(anchor, step)?;
            remember_transfer_v2(&tx, step)?;
            seed_invitation_batches_from_state(&tx, &step.state)?;
            anchor = Some(step);
        }
    }
    accept_group_state_after(anchor, candidate)
        .map_err(|e| format!("rejected v2 group state for group {group_id:?}: {e}"))?;
    let legacy = get_group_checked(&tx, group_id)
        .map_err(|e| format!("failed to read legacy group {group_id:?}: {e}"))?
        .ok_or_else(|| {
            format!(
                "rejected initial v2 group state for group {group_id:?}: legacy group not found"
            )
        })?;
    if let Some(saved) = &local {
        if legacy.creator != saved.state.creator
            && legacy.creator != candidate.state.creator
            && legacy.creator != candidate.issuer
        {
            return Err("signed state conflicts with local creator".into());
        }
    } else {
        if forwarded {
            return Err(format!(
                "rejected forwarded initial v2 group state for group {group_id:?}: no local v2 anchor"
            ));
        }
        if let Some(floor) = get_setting_checked(&tx, &format!("gsv2-floor:{group_id}"))
            .map_err(|e| e.to_string())?
        {
            if candidate.state.state_version <= floor.parse::<u64>().map_err(|e| e.to_string())? {
                return Err("state version predates group deletion".into());
            }
        }
        if legacy.creator != candidate.state.creator {
            return Err(format!(
                "rejected initial v2 group state for group {group_id:?}: legacy creator {:?} differs from candidate creator {:?}",
                legacy.creator, candidate.state.creator
            ));
        }
        if sorted_ids(legacy.members.clone()) != sorted_ids(candidate.state.members.clone()) {
            return Err(format!(
                "rejected initial v2 group state for group {group_id:?}: legacy members differ from candidate members"
            ));
        }
        if sorted_ids(legacy.admins) != sorted_ids(candidate.state.admins.clone()) {
            return Err(format!(
                "rejected initial v2 group state for group {group_id:?}: legacy admins differ from candidate admins"
            ));
        }
        if candidate.issuer != candidate.state.creator
            || !candidate.state.v2_members.iter().any(|a| {
                a.device_id == candidate.issuer && a.ed25519_pubkey == candidate.issuer_ed25519
            })
        {
            return Err(format!(
                    "rejected initial v2 group state for group {group_id:?}: issuer {:?} does not match creator identity {:?}",
                candidate.issuer, candidate.state.creator
            ));
        }
    }
    // 群主尚未收到转告的退群事实时签出的更高版本状态仍可能带着陈旧名册：若候选把本机
    // 已持久化登记（`gsv2-departed`）的主动退群者重新写回名册/群钥封装，接受它会清掉
    // 退群记录并把人重新加回。这里在候选/本地/legacy 校验都通过之后、任何状态/名册/群钥
    // 写入之前 fail closed。只有候选不含任何已登记退群者时才允许继续，并在事务末尾清记录。
    let reintroduced = departed_members_in_roster(&tx, group_id, &candidate.state.members)
        .map_err(|e| format!("failed to read departed members for group {group_id:?}: {e}"))?;
    // 离线成员可能跳过「群主先排除退群者」的中间状态，只收到合法重邀后的更高版本。
    // 签名状态里的 invite_batches 是群主签过的权威批次：只有它严格高于本机退群时
    // 已记账的批次，才证明这次重新入群发生在退群之后（而不是旧群主还不知道退群的
    // 陈旧快照）。无该字段或仍为旧批次的候选继续一律拒绝。
    let mut rejected_reintroductions = Vec::new();
    for departed in reintroduced {
        let signed_batch = candidate
            .state
            .invite_batches
            .get(&departed)
            .copied()
            .unwrap_or(0);
        let local_batch = invitation_number(&tx, group_id, &departed).map_err(|e| {
            format!(
                "failed to read invitation batch for departed member {departed} in group {group_id:?}: {e}"
            )
        })?;
        if signed_batch <= local_batch {
            rejected_reintroductions.push(departed);
        }
    }
    if !rejected_reintroductions.is_empty() {
        return Err(format!(
            "rejected v2 group state for group {group_id:?}: state reintroduces departed member(s) {}",
            rejected_reintroductions.join(", ")
        ));
    }
    let next = &candidate.state;
    if let Some(raw) = key {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let encoded = STANDARD.encode(raw);
        let current = get_setting_checked(&tx, &format!("gk:{group_id}")).map_err(|e| e.to_string())?;
        let retired = get_setting_checked(&tx, &retired_key_slot(group_id, &encoded)).map_err(|e| e.to_string())?;
        let epoch = group_key_epoch(&tx, group_id).map_err(|e| e.to_string())?;
        if retired.is_some() || next.key_epoch < epoch
            || (next.key_epoch == epoch && current.as_ref().is_some_and(|k| k != &encoded)) {
            return Err("stale or conflicting group key".into());
        }
        install_group_key_in_tx(&tx, group_id, &encoded).map_err(|e| e.to_string())?;
        set_setting(&tx, &format!("gk-epoch:{group_id}"), &next.key_epoch.to_string()).map_err(|e| e.to_string())?;
    }
    // 旧 GroupKey 可能先更新了成员表，同时检查上一份签名名册，防止漏清离群者的队列。
    let removed = legacy
        .members
        .iter()
        .chain(local.iter().flat_map(|e| &e.state.members))
        .filter(|id| !next.members.contains(id))
        .collect::<std::collections::HashSet<_>>();
    for peer in removed {
        delete_group_outbox_for_peer_in_tx(&tx, group_id, peer).map_err(|e| e.to_string())?;
    }
    rename_group_in_tx(&tx, group_id, &next.name).map_err(|e| e.to_string())?;
    set_group_creator(&tx, group_id, &next.creator).map_err(|e| e.to_string())?;
    replace_group_members_in_tx(&tx, group_id, &next.members).map_err(|e| e.to_string())?;
    replace_group_admins_in_tx(&tx, group_id, &next.admins).map_err(|e| e.to_string())?;
    if next.creator == me {
        for (peer, &(batch, _)) in &next.removals {
            raise_invitation_number(&tx, group_id, peer, batch).map_err(|e| e.to_string())?;
            mark_pending_removal_state(&tx, peer, group_id)?;
        }
    }
    if candidate.issuer != next.creator {
        remember_transfer_v2(&tx, candidate)?;
    }
    set_group_state_v2(&tx, candidate)
        .map_err(|e| format!("failed to persist v2 group state for group {group_id:?}: {e}"))?;
    // 把旧群主签过名的当前邀请批次补种到本机账本（只升不降）：新群主 B 由此获得各成员
    // 的当前批次；旧状态无 `invite_batches` 时为空映射，不改变本机已有计数。
    seed_invitation_batches_from_state(&tx, &candidate.state)?;
    // 群主签名的更高版本状态已经提交：名册/群钥epoch 由这份权威状态与单调性决定，旧的
    // 主动退群记录不再用于拒绝旧快照。清除本群记录，合法的「群主先处理退群并发布不含
    // 退群者的状态，再按 gk-invite 重邀」才能沿用既有机制重新加回成员。
    clear_departed_members(&tx, group_id).map_err(|e| e.to_string())?;
    // 退群已经由权威状态收口：收到的原始退群证明与旧的本机退出意图都不该再被转告/重发。
    // 群主已处理的 event_id（`gsv2-leave-applied`）保留用于幂等判重；重新入群后旧批次
    // 证明仍会被邀请批次 / 状态版本（非群主路径）拒绝。
    clear_group_leave_proofs(&tx, group_id).map_err(|e| e.to_string())?;
    clear_group_leave_self_proof(&tx, group_id).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

/// 用已接受（含转让链）签名状态里的 `invite_batches` 抬高本机 `gk-invite` 计数。
///
/// 只在验证通过、即将提交的同一事务内调用；只升不降（`raise_invitation_number`），
/// 所以旧状态/低批次重放不会把账本改小。键已由 `validate_group_state_v2` 限定为当前成员。
fn seed_invitation_batches_from_state(
    conn: &Connection,
    state: &crate::e2ee_v2::GroupStateV2,
) -> Result<(), String> {
    for (member, batch) in &state.invite_batches {
        raise_invitation_number(conn, &state.group_id, member, *batch)
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// 已存状态的邀请批次快照与本次将签出的批次是否等价。
///
/// 旧状态没有 `invite_batches` 字段时按 0 处理：当前账本也全为 0 时等价（保留旧封套、
/// 不因补字段推进版本）；只要有非零批次或更低的旧值就必须重签，把当前批次写进签名状态。
fn saved_invite_batches_match(
    saved: &BTreeMap<String, u64>,
    current: &BTreeMap<String, u64>,
) -> bool {
    current
        .iter()
        .all(|(member, batch)| saved.get(member).copied().unwrap_or(0) == *batch)
        && saved.keys().all(|member| current.contains_key(member))
}

/// 只在本机群主签发或重投自己签过的转让时返回封套。调用者持 DB 锁。
/// changed 表示本轮首次提交该版本，最后一份自证到齐时需通知全群。
pub(crate) fn prepare_owner_group_state_v2(
    conn: &Connection,
    group_id: &str,
    me: &str,
    identity: &crate::crypto::Identity,
) -> Result<Option<(GroupStateEnvelopeV2, bool)>, String> {
    use crate::e2ee_v2::{build_owner_group_state_v2, sign_member_v2, MEMBER_V2_VERSION};
    let Some(mut group) = get_group_checked(conn, group_id).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    if !group.members.iter().any(|m| m == me) {
        return Ok(None);
    }
    let local = get_group_state_v2(conn, group_id)?;
    use base64::{engine::general_purpose::STANDARD, Engine};
    // 相同集合在不同端的 SQLite 返回顺序可能不同；时钟变化本身不产生新版本。
    group.members.sort();
    group.admins.sort();
    if group.creator != me {
        // 旧群主只可重发自己签过、且仍与当前名册相符的转让。绝不代新群主签下一版。
        return Ok(local
            .filter(|e| {
                e.issuer == me
                    && e.issuer_ed25519 == identity.ed25519_public_b64()
                    && e.state.creator == group.creator
                    && e.state.members == group.members
                    && e.state.admins == group.admins
                    && e.state.name == group.name
            })
            .map(|e| (e, false)));
    }
    // 当前每个成员的邀请批次：本机 `gk-invite` 账本与本地已接受状态里的签名快照取较大值
    // （只升不降）；只覆盖当前名册，已移除成员不会写回状态。
    let mut invite_batches: BTreeMap<String, u64> = BTreeMap::new();
    for member in &group.members {
        let mut batch = invitation_number(conn, group_id, member).map_err(|e| e.to_string())?;
        if let Some(saved) = local
            .as_ref()
            .and_then(|e| e.state.invite_batches.get(member))
        {
            batch = batch.max(*saved);
        }
        invite_batches.insert(member.clone(), batch);
    }
    let mut proofs = Vec::with_capacity(group.members.len());
    for member in &group.members {
        let proof = if member == me {
            sign_member_v2(identity, me, MEMBER_V2_VERSION, 0)
        } else {
            let Some(proof) = get_peer_v2_attestation(conn, member) else {
                return Ok(None);
            };
            if proof.device_id != *member || !group_proof_matches_binding(conn, &proof)? {
                return Ok(None);
            }
            proof
        };
        proofs.push(proof);
    }
    let raw = get_setting_checked(conn, &format!("gk:{group_id}")).map_err(|e| e.to_string())?;
    let mut recipients = Vec::new();
    if raw.is_some() {
        for proof in &proofs {
            let public = if proof.device_id == me {
                identity.x25519_public_b64()
            } else {
                let Some((Some(x), Some(ed))) = get_friend_pubkeys_checked(conn, &proof.device_id)
                    .map_err(|e| e.to_string())? else { return Ok(None) };
                if ed != proof.ed25519_pubkey { return Ok(None); }
                x
            };
            recipients.push((&proof.device_id, public));
        }
    }
    let epoch = if raw.is_some() { group_key_epoch(conn, group_id).map_err(|e| e.to_string())? } else { 0 };
    if let Some(saved) = &local {
        let s = &saved.state;
        if epoch < s.key_epoch { return Err("cannot roll back group epoch".into()); }
        if saved.issuer == me
            && saved.issuer_ed25519 == identity.ed25519_public_b64()
            && s.creator == me
            && s.members == group.members
            && s.admins == group.admins
            && s.name == group.name
            && s.v2_members == proofs
            && s.key_epoch == epoch
            // 旧状态没有 invite_batches 字段且账本全为 0 时不算变化（不凭空推进版本）；
            // 一旦有非零批次（重邀/转让带来的）就必须签出新状态把当前批次带出去。
            && saved_invite_batches_match(&s.invite_batches, &invite_batches)
        {
            return Ok(Some((saved.clone(), false)));
        }
    }
    let mut envelope = build_owner_group_state_v2(
        identity,
        me,
        &group,
        local.as_ref(),
        &proofs,
        get_clock(conn, &format!("group:{group_id}")),
        Some(&invite_batches),
    )?;
    if let Some(saved) = &local {
        for peer in saved.state.members.iter().chain(saved.state.removals.keys()) {
            if group.members.contains(peer) || !pending_removal_state_groups(conn, peer)?.iter().any(|id| id == group_id) {
                continue;
            }
            let batch = invitation_number(conn, group_id, peer).map_err(|e| e.to_string())?;
            let first = saved.state.removals.get(peer).filter(|(old, _)| *old == batch)
                .map_or(envelope.state.state_version, |(_, version)| *version);
            envelope.state.removals.insert(peer.clone(), (batch, first));
        }
        if !envelope.state.removals.is_empty() {
            envelope = crate::e2ee_v2::sign_group_state(identity, me, envelope.state);
        }
    }
    if let Some(encoded) = raw {
        let key: [u8; 32] = STANDARD.decode(encoded).map_err(|e| e.to_string())?
            .try_into().map_err(|_| "invalid group key")?;
        let mut next = envelope.state;
        next.key_epoch = epoch;
        for (member, public) in recipients {
            let aad = group_wrap_context(group_id, epoch, me, member)?;
            let sealed_key = crate::crypto::wrap_group_v2(&public, &aad, &key).ok_or("cannot wrap group key")?;
            next.key_wraps.push(crate::e2ee_v2::GroupKeyWrapV2 { member_id: member.clone(), sealed_key });
        }
        envelope = crate::e2ee_v2::sign_group_state(identity, me, next);
        accept_group_state_after(local.as_ref(), &envelope)?;
    }
    set_group_state_v2(conn, &envelope).map_err(|e| e.to_string())?;
    Ok(Some((envelope, true)))
}

/// 非签发者的只读转发入口：本机仍是当前群成员、且已有一份包含本机自证的最新已接受
/// `gsv2` 状态时，原样返回该已落库封套。**不签发、不写库、不推进版本**。
///
/// 转发者只是原样转交群主（或旧群主在转让时）签名的封套；能否被对端接受仍由接收端的
/// 签名、本地锚点、版本单调与转让链校验决定。群主继续走
/// [`prepare_owner_group_state_v2`] 的签发/发布路径。
pub(crate) fn forwardable_group_state_v2(
    conn: &Connection,
    group_id: &str,
    me: &str,
    identity: &crate::crypto::Identity,
) -> Result<Option<GroupStateEnvelopeV2>, String> {
    let Some(group) = get_group_checked(conn, group_id).map_err(|e| e.to_string())? else {
        return Ok(None);
    };
    if !group.members.iter().any(|m| m == me) {
        return Ok(None);
    }
    let Some(envelope) = get_group_state_v2(conn, group_id)? else {
        return Ok(None);
    };
    let state = &envelope.state;
    let my_key = identity.ed25519_public_b64();
    if !state.members.iter().any(|m| m == me)
        || !state.v2_members.iter().any(|a| {
            a.device_id == me
                && a.ed25519_pubkey == my_key
                && a.version == crate::e2ee_v2::MEMBER_V2_VERSION
        })
    {
        return Ok(None);
    }
    Ok(Some(envelope))
}

/// 和 set_group_creator 共用调用方事务。混合群继续使用旧转让，不伪造缺失的成员证明。
pub(crate) fn sign_group_transfer_v2(
    tx: &rusqlite::Transaction<'_>,
    group_id: &str,
    me: &str,
    identity: &crate::crypto::Identity,
    successor: &str,
) -> Result<(), String> {
    let group = get_group_checked(tx, group_id)
        .map_err(|e| e.to_string())?
        .ok_or("missing group")?;
    if group.creator != me || successor == me || !group.members.iter().any(|m| m == successor) {
        return Err("invalid group transfer".into());
    }
    // 已接受签名 v2 状态的群必须带完整成员证明才能转让：缺任一当前成员的 v2 自证时
    // 拒绝并让调用方事务回滚，不能静默退回 legacy（否则 creator 已改、签名状态仍停在旧主，
    // 新群主无法签发下一版，管理永久卡死）。尚未升级的 legacy 群保留旧的静默回退。
    //
    // 注意：即使混合/降级群当前已不被 [`group_v2_active`] 判为 v2（例如缺某成员自证），
    // 只要仍存有已接受的签名状态，这条转让规则就继续拒绝；混合群转让必须补齐所有当前
    // 成员的 v2 证明。本轮有意不放宽此规则。
    let accepted_v2_state = get_group_state_v2(tx, group_id)?;
    let Some((current, _)) = prepare_owner_group_state_v2(tx, group_id, me, identity)? else {
        if accepted_v2_state.is_some() {
            return Err("cannot transfer: incomplete v2 member proofs".into());
        }
        return Ok(());
    };
    let mut next = current.state.clone();
    next.state_version = next
        .state_version
        .checked_add(1)
        .ok_or("state version overflow")?;
    next.creator = successor.to_owned();
    next.admins.retain(|a| a != successor);
    let transfer = crate::e2ee_v2::sign_group_state(identity, me, next);
    accept_group_state_after(Some(&current), &transfer)?;
    remove_group_admin(tx, group_id, successor).map_err(|e| e.to_string())?;
    remember_transfer_v2(tx, &transfer)?;
    set_group_state_v2(tx, &transfer).map_err(|e| e.to_string())
}

/// 建链只查与该成员共同参与的群，包含本机曾经转让、仍需向离线成员重发的群。
pub(crate) fn shared_group_ids_v2(conn: &Connection, me: &str, peer: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT m.group_id FROM group_members m JOIN group_members p ON p.group_id = m.group_id
         WHERE m.device_id = ?1 AND p.device_id = ?2",
    )?;
    let rows = stmt.query_map(params![me, peer], |row| row.get(0))?;
    rows.collect()
}

#[cfg(test)]
mod group_state_v2_tests {
    use super::{
        create_group, get_group_checked, get_group_state_v2, get_setting, replace_group_admins,
        set_group_state_v2, set_setting,
    };
    use base64::{engine::general_purpose::STANDARD, Engine};
    use crate::crypto::Identity;
    use crate::db::SCHEMA;
    use crate::e2ee_v2::{
        sign_group_state, sign_member_v2, GroupKeyWrapV2, GroupStateEnvelopeV2, GroupStateV2,
        MEMBER_V2_VERSION,
    };
    use rusqlite::{params, Connection};
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    const GROUP: &str = "group-v2";
    const OWNER: &str = "owner-device";
    const ADMIN_A: &str = "admin-a-device";
    const ADMIN_B: &str = "admin-b-device";
    const MEMBER: &str = "member-device";
    const NEWCOMER: &str = "newcomer-device";
    static NEXT_REMOVAL_DB: AtomicU64 = AtomicU64::new(0);

    fn accept_group_state_v2(
        conn: &Connection,
        candidate: &GroupStateEnvelopeV2,
    ) -> Result<(), String> {
        super::accept_group_state_v2(conn, candidate, &[], None, false, MEMBER)
    }

    struct GroupActors {
        owner: Identity,
        admin_a: Identity,
        admin_b: Identity,
        member: Identity,
    }

    impl GroupActors {
        fn generate() -> Self {
            Self {
                owner: Identity::generate(),
                admin_a: Identity::generate(),
                admin_b: Identity::generate(),
                member: Identity::generate(),
            }
        }

        fn state(&self) -> GroupStateV2 {
            GroupStateV2 {
                group_id: GROUP.to_string(),
                state_version: 3,
                key_epoch: 2,
                name: "Engineering".to_string(),
                creator: OWNER.to_string(),
                // 候选名册的顺序故意与 legacy 表里的顺序不同：比较必须与顺序无关。
                admins: vec![ADMIN_B.to_string(), ADMIN_A.to_string()],
                members: vec![
                    OWNER.to_string(),
                    ADMIN_A.to_string(),
                    ADMIN_B.to_string(),
                    MEMBER.to_string(),
                ],
                v2_members: vec![
                    sign_member_v2(&self.owner, OWNER, MEMBER_V2_VERSION, 3),
                    sign_member_v2(&self.admin_a, ADMIN_A, MEMBER_V2_VERSION, 3),
                    sign_member_v2(&self.admin_b, ADMIN_B, MEMBER_V2_VERSION, 3),
                    sign_member_v2(&self.member, MEMBER, MEMBER_V2_VERSION, 3),
                ],
                key_wraps: vec![
                    GroupKeyWrapV2 {
                        member_id: OWNER.to_string(),
                        sealed_key: "wrap-owner".to_string(),
                    },
                    GroupKeyWrapV2 {
                        member_id: ADMIN_A.to_string(),
                        sealed_key: "wrap-admin-a".to_string(),
                    },
                ],
                clock: 1_700_000_000_000,
                invite_batches: BTreeMap::new(),
                removals: Default::default(),
            }
        }

        fn signed_by(
            &self,
            signer: &Identity,
            issuer: &str,
            mutate: impl FnOnce(&mut GroupStateV2),
        ) -> GroupStateEnvelopeV2 {
            let mut state = self.state();
            mutate(&mut state);
            sign_group_state(signer, issuer, state)
        }

        fn owner_signed(&self, mutate: impl FnOnce(&mut GroupStateV2)) -> GroupStateEnvelopeV2 {
            self.signed_by(&self.owner, OWNER, mutate)
        }

        fn initial(&self) -> GroupStateEnvelopeV2 {
            self.owner_signed(|_| {})
        }
    }

    fn mem_with_schema() -> Connection {
        let conn = Connection::open_in_memory().expect("内存库");
        conn.execute_batch(SCHEMA).expect("建表");
        conn
    }

    fn seed_legacy_group(conn: &Connection) {
        // 成员与管理员顺序都与候选状态相反，用来证明比较按集合而非序列。
        create_group(
            conn,
            GROUP,
            "Engineering",
            OWNER,
            &[
                MEMBER.to_string(),
                ADMIN_B.to_string(),
                OWNER.to_string(),
                ADMIN_A.to_string(),
            ],
        )
        .expect("建 legacy 群");
        replace_group_admins(conn, GROUP, &[ADMIN_A.to_string(), ADMIN_B.to_string()])
            .expect("写 legacy 管理员");
    }

    fn conn_with_legacy_group(_actors: &GroupActors) -> Connection {
        let conn = mem_with_schema();
        seed_legacy_group(&conn);
        conn
    }

    fn stored_raw(conn: &Connection) -> Option<String> {
        get_setting(conn, &format!("gsv2:{GROUP}"))
    }

    fn settings_snapshot(conn: &Connection) -> Vec<(String, String)> {
        let mut stmt = conn
            .prepare("SELECT key,value FROM settings ORDER BY key")
            .unwrap();
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
            .unwrap();
        rows.collect::<Result<Vec<_>, _>>().unwrap()
    }

    fn table_dump(conn: &Connection, sql: &str) -> String {
        let mut stmt = conn.prepare(sql).unwrap();
        let cols = stmt.column_count();
        let rows = stmt
            .query_map([], |r| {
                let mut cells = Vec::with_capacity(cols);
                for i in 0..cols {
                    let v: rusqlite::types::Value = r.get(i)?;
                    cells.push(format!("{v:?}"));
                }
                Ok(cells.join(","))
            })
            .unwrap();
        rows.collect::<Result<Vec<_>, _>>().unwrap().join("\n")
    }

    /// 同一状态重放/群钥恢复都**不得**触碰的落库面：签名状态原始字节、群行/名册/管理员、
    /// 会话、提示/消息，以及除 `gk:` / `gk-epoch:` / `gk-retired:` 之外的全部 settings
    /// （含 departed / leave proof / transfer chain / ACK 水位）。
    fn untouched_state_snapshot(conn: &Connection) -> String {
        let gk_key = format!("gk:{GROUP}");
        let epoch_key = format!("gk-epoch:{GROUP}");
        let retired_prefix = format!("gk-retired:{GROUP}:");
        let other_settings = settings_snapshot(conn)
            .into_iter()
            .filter(|(k, _)| {
                k != &gk_key && k != &epoch_key && !k.starts_with(&retired_prefix)
            })
            .collect::<Vec<_>>();
        format!(
            "state={:?}\nsettings={other_settings:?}\ngroups={}\nmembers={}\nadmins={}\nconversations={}\nmessages={}",
            stored_raw(conn),
            table_dump(conn, "SELECT id,name,creator,created_at FROM groups ORDER BY id"),
            table_dump(conn, "SELECT group_id,device_id FROM group_members ORDER BY group_id,device_id"),
            table_dump(conn, "SELECT group_id,device_id FROM group_admins ORDER BY group_id,device_id"),
            table_dump(conn, "SELECT id,kind,name,unread,updated_at FROM conversations ORDER BY id"),
            table_dump(conn, "SELECT msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status FROM messages ORDER BY msg_id"),
        )
    }

fn member_key(actors: &GroupActors, member: &str) -> String {
    match member {
        OWNER => actors.owner.ed25519_public_b64(),
        ADMIN_A => actors.admin_a.ed25519_public_b64(),
        ADMIN_B => actors.admin_b.ed25519_public_b64(),
        MEMBER => actors.member.ed25519_public_b64(),
        _ => String::new(),
    }
}
    fn remember_members(conn: &Connection, actors: &GroupActors) {
        for proof in actors.state().v2_members {
            super::set_peer_v2_attestation(conn, &proof.device_id, &proof).unwrap();
        }
    }

    /// 真实处于 v2 的群夹具：legacy 群行 + 已接受签名状态 + 一致的群钥 epoch + 有效当前
    /// 群钥 + 全员对端自证。
    fn active_conn(actors: &GroupActors) -> Connection {
        let conn = conn_with_legacy_group(actors);
        let envelope = actors.initial();
        accept_group_state_v2(&conn, &envelope).unwrap();
        set_setting(
            &conn,
            &format!("gk-epoch:{GROUP}"),
            &envelope.state.key_epoch.to_string(),
        )
        .unwrap();
        set_setting(&conn, &format!("gk:{GROUP}"), &STANDARD.encode([7u8; 32])).unwrap();
        remember_members(&conn, actors);
        conn
    }

    #[test]
    fn group_v2_active_is_true_only_when_state_matches_current_group_epoch_and_proofs() {
        let actors = GroupActors::generate();
        let active = active_conn(&actors);
        assert_eq!(
            super::group_v2_active(&active, GROUP, MEMBER, &member_key(&actors, MEMBER)),
            Ok(true),
            "全员自证、名册与 epoch 都一致时必须判为 v2"
        );
        // 本机自证只取已验签的签名状态那一份，不要求 v2att:{me} 另存。
        super::clear_peer_v2_attestation(&active, MEMBER).unwrap();
        assert_eq!(super::group_v2_active(&active, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(true));
        // 不是当前成员的本机在签名状态里没有自证。
        assert_eq!(super::group_v2_active(&active, GROUP, NEWCOMER, &member_key(&actors, NEWCOMER)), Ok(false));

        // 没有已接受状态：有群行、有全员 v2att 也不是 v2。
        let mut conn = conn_with_legacy_group(&actors);
        remember_members(&conn, &actors);
        assert_eq!(super::group_v2_active(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));
        assert_eq!(
            super::group_v2_active(&conn, "unknown-group", MEMBER, &member_key(&actors, MEMBER)),
            Ok(false)
        );

        // 状态仍在但当前群行消失：按「当前群不存在」判 false。
        conn = active_conn(&actors);
        conn.execute("DELETE FROM groups WHERE id = ?1", [GROUP])
            .unwrap();
        assert_eq!(super::group_v2_active(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));

        // 成员集合不一致（当前群多一人）。
        let mut mismatch = active_conn(&actors);
        super::add_group_member(&mismatch, GROUP, NEWCOMER).unwrap();
        assert_eq!(super::group_v2_active(&mismatch, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));

        // 管理员集合不一致。
        mismatch = active_conn(&actors);
        super::remove_group_admin(&mismatch, GROUP, ADMIN_B).unwrap();
        assert_eq!(super::group_v2_active(&mismatch, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));

        // creator 不一致。
        mismatch = active_conn(&actors);
        super::set_group_creator(&mismatch, GROUP, ADMIN_A).unwrap();
        assert_eq!(super::group_v2_active(&mismatch, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));

        // 群名不一致。
        mismatch = active_conn(&actors);
        super::rename_group(&mismatch, GROUP, "Changed").unwrap();
        assert_eq!(super::group_v2_active(&mismatch, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));

        // 当前群钥 epoch 与签名状态不一致（更新或更旧都算不匹配）。
        mismatch = active_conn(&actors);
        set_setting(&mismatch, &format!("gk-epoch:{GROUP}"), "3").unwrap();
        assert_eq!(super::group_v2_active(&mismatch, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));
        mismatch = active_conn(&actors);
        set_setting(&mismatch, &format!("gk-epoch:{GROUP}"), "1").unwrap();
        assert_eq!(super::group_v2_active(&mismatch, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));

        // 当前群钥缺失 / 非法 base64 / 长度不是 32 字节 / 已退役 ⇒ 保护能力不完整（false）。
        let keyless = active_conn(&actors);
        keyless
            .execute("DELETE FROM settings WHERE key = ?1", [format!("gk:{GROUP}")])
            .unwrap();
        assert_eq!(
            super::group_v2_active(&keyless, GROUP, MEMBER, &member_key(&actors, MEMBER)),
            Ok(false),
            "缺当前群钥时不得判为完整 v2 保护（场景 20 失钥现场）"
        );
        assert_eq!(super::group_v2_authority(&keyless, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(true));

        let bad_key = active_conn(&actors);
        set_setting(&bad_key, &format!("gk:{GROUP}"), "not-base64-32-bytes").unwrap();
        assert_eq!(super::group_v2_active(&bad_key, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));

        let short_key = active_conn(&actors);
        set_setting(&short_key, &format!("gk:{GROUP}"), &STANDARD.encode([1u8; 16])).unwrap();
        assert_eq!(super::group_v2_active(&short_key, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));

        let retired_key = active_conn(&actors);
        let encoded = STANDARD.encode([7u8; 32]);
        set_setting(
            &retired_key,
            &format!(
                "gk-retired:{GROUP}:{}",
                crate::crypto::sha256_hex(encoded.as_bytes())
            ),
            "1",
        )
        .unwrap();
        assert_eq!(super::group_v2_active(&retired_key, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));
    }

    #[test]
    fn group_v2_active_is_false_when_any_peer_proof_is_missing_or_mismatched() {
        let actors = GroupActors::generate();

        // 缺一份当前成员的对端自证 ⇒ 整群按 legacy 处理。
        let conn = active_conn(&actors);
        super::clear_peer_v2_attestation(&conn, ADMIN_A).unwrap();
        assert_eq!(super::group_v2_active(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));

        // 缺群主的对端自证同样不行。
        let conn = active_conn(&actors);
        super::clear_peer_v2_attestation(&conn, OWNER).unwrap();
        assert_eq!(super::group_v2_active(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));

        // 对端自证存在，但 ed25519 与已接受签名状态里的该成员自证不一致。
        let conn = active_conn(&actors);
        let wrong_key = sign_member_v2(&Identity::generate(), ADMIN_A, MEMBER_V2_VERSION, 0);
        super::set_peer_v2_attestation(&conn, ADMIN_A, &wrong_key).unwrap();
        assert_eq!(super::group_v2_active(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));

        // 对端自证本身签名无效 ⇒ 不能当成「已证明」。
        let conn = active_conn(&actors);
        let mut broken = sign_member_v2(&actors.admin_a, ADMIN_A, MEMBER_V2_VERSION, 0);
        broken.sig.clear();
        super::set_peer_v2_attestation(&conn, ADMIN_A, &broken).unwrap();
        assert_eq!(super::group_v2_active(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));

        // 对端自证版本不受支持 ⇒ group_proof_matches_binding 为 false。
        let conn = active_conn(&actors);
        let wrong_version = sign_member_v2(&actors.admin_a, ADMIN_A, MEMBER_V2_VERSION + 1, 0);
        super::set_peer_v2_attestation(&conn, ADMIN_A, &wrong_version).unwrap();
        assert_eq!(super::group_v2_active(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));

        // 好友锚定的 Ed25519 与对端自证冲突 ⇒ 绑定失败。
        let conn = active_conn(&actors);
        let other_friend = Identity::generate();
        super::add_friend(&conn, ADMIN_A, ADMIN_A, None).unwrap();
        super::update_friend_pubkeys(
            &conn,
            ADMIN_A,
            Some(&other_friend.x25519_public_b64()),
            Some(&other_friend.ed25519_public_b64()),
        )
        .unwrap();
        assert_eq!(super::group_v2_active(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));
    }

    #[test]
    fn group_v2_active_propagates_corrupt_state_and_db_errors() {
        let actors = GroupActors::generate();

        // 损坏的存储 JSON ⇒ Err，不能被折成 legacy(false)。
        let conn = active_conn(&actors);
        set_setting(&conn, &format!("gsv2:{GROUP}"), "{not-json").unwrap();
        assert!(super::group_v2_active(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)).is_err());
        assert!(super::group_v2_authority(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)).is_err());

        // 封套签名被篡改 ⇒ Err（get_group_state_v2 验签失败）。
        let conn = active_conn(&actors);
        let mut tampered = actors.initial();
        tampered.state.name.push_str(" tampered");
        set_setting(
            &conn,
            &format!("gsv2:{GROUP}"),
            &serde_json::to_string(&tampered).unwrap(),
        )
        .unwrap();
        assert!(super::group_v2_active(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)).is_err());
        assert!(super::group_v2_authority(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)).is_err());

        // 群行读失败 ⇒ Err，不能当作「当前群不存在」回 legacy。
        let conn = active_conn(&actors);
        conn.execute_batch("DROP TABLE groups").unwrap();
        assert!(super::group_v2_active(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)).is_err());
        assert!(super::group_v2_authority(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)).is_err());

        // 群钥 epoch 解析失败 ⇒ 保护能力 Err；治理权威不读群钥/epoch，仍为 true。
        let conn = active_conn(&actors);
        set_setting(&conn, &format!("gk-epoch:{GROUP}"), "not-a-number").unwrap();
        assert!(super::group_v2_active(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)).is_err());
        assert_eq!(super::group_v2_authority(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(true));

        // 对端绑定读取好友锚点失败 ⇒ 保护能力 Err；治理权威不依赖证明/好友锚点，仍为 true。
        let conn = active_conn(&actors);
        conn.execute_batch("DROP TABLE friends").unwrap();
        assert!(super::group_v2_active(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)).is_err());
        assert_eq!(super::group_v2_authority(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(true));

        // settings 读失败（连状态都读不出来）⇒ Err。
        let conn = active_conn(&actors);
        conn.execute_batch("DROP TABLE settings").unwrap();
        assert!(super::group_v2_active(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)).is_err());
        assert!(super::group_v2_authority(&conn, GROUP, MEMBER, &member_key(&actors, MEMBER)).is_err());
    }

    /// 治理权威（management authority）与保护能力（actual protection capability）的分离：
    /// 已接受签名状态存在时，缺当前群钥 / 缺对端自证 / 名册、管理员、creator、群名、
    /// epoch 漂移都只让 `group_v2_active` 为 false，`group_v2_authority` 必须保持 true；
    /// 真 legacy（无 gsv2）才是 false；损坏状态或读库失败必须是 Err（fail closed）。
    #[test]
    fn group_v2_authority_survives_missing_key_proofs_and_row_mismatches() {
        let actors = GroupActors::generate();
        let active = active_conn(&actors);
        assert_eq!(super::group_v2_authority(&active, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(true));
        assert_eq!(
            super::group_v2_authority_state(&active, GROUP, MEMBER, &member_key(&actors, MEMBER)),
            Ok(Some((OWNER.to_string(), 2)))
        );

        // 缺当前群钥：保护能力 false，管理权仍归签名状态。
        let keyless = active_conn(&actors);
        keyless
            .execute("DELETE FROM settings WHERE key = ?1", [format!("gk:{GROUP}")])
            .unwrap();
        assert_eq!(super::group_v2_active(&keyless, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));
        assert_eq!(super::group_v2_authority(&keyless, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(true));

        // 缺对端自证：保护能力 false，管理权仍归签名状态。
        let no_proof = active_conn(&actors);
        super::clear_peer_v2_attestation(&no_proof, ADMIN_A).unwrap();
        assert_eq!(super::group_v2_active(&no_proof, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));
        assert_eq!(super::group_v2_authority(&no_proof, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(true));

        // 群名漂移。
        let renamed = active_conn(&actors);
        super::rename_group(&renamed, GROUP, "Changed").unwrap();
        assert_eq!(super::group_v2_active(&renamed, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));
        assert_eq!(super::group_v2_authority(&renamed, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(true));

        // 成员名册漂移。
        let grown = active_conn(&actors);
        super::add_group_member(&grown, GROUP, NEWCOMER).unwrap();
        assert_eq!(super::group_v2_active(&grown, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));
        assert_eq!(super::group_v2_authority(&grown, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(true));

        // 管理员名册漂移。
        let demoted = active_conn(&actors);
        super::remove_group_admin(&demoted, GROUP, ADMIN_B).unwrap();
        assert_eq!(super::group_v2_active(&demoted, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));
        assert_eq!(super::group_v2_authority(&demoted, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(true));

        // 本地 creator 漂移：签名状态里的 creator 仍是权威。
        let usurped = active_conn(&actors);
        super::set_group_creator(&usurped, GROUP, ADMIN_A).unwrap();
        assert_eq!(super::group_v2_active(&usurped, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));
        assert_eq!(super::group_v2_authority(&usurped, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(true));
        assert_eq!(
            super::group_v2_authority_state(&usurped, GROUP, MEMBER, &member_key(&actors, MEMBER)),
            Ok(Some((OWNER.to_string(), 2))),
            "本地 legacy creator 被改后，管理权仍归签名状态的 creator"
        );

        // epoch 漂移。
        let stale_epoch = active_conn(&actors);
        set_setting(&stale_epoch, &format!("gk-epoch:{GROUP}"), "3").unwrap();
        assert_eq!(super::group_v2_active(&stale_epoch, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));
        assert_eq!(super::group_v2_authority(&stale_epoch, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(true));

        // 真 legacy：没有 gsv2 的群仍是 false（保留旧版群主/管理员规则）。
        let legacy = conn_with_legacy_group(&actors);
        remember_members(&legacy, &actors);
        set_setting(&legacy, &format!("gk:{GROUP}"), &STANDARD.encode([7u8; 32])).unwrap();
        assert_eq!(super::group_v2_active(&legacy, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));
        assert_eq!(super::group_v2_authority(&legacy, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));
        assert_eq!(
            super::group_v2_authority(&legacy, "unknown-group", MEMBER, &member_key(&actors, MEMBER)),
            Ok(false)
        );

        // 有 gsv2 但当前群行不存在 ⇒ 不是治理权威（当前群不存在，无群可管）。
        let no_group = active_conn(&actors);
        no_group
            .execute("DELETE FROM groups WHERE id = ?1", [GROUP])
            .unwrap();
        assert_eq!(super::group_v2_active(&no_group, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));
        assert_eq!(super::group_v2_authority(&no_group, GROUP, MEMBER, &member_key(&actors, MEMBER)), Ok(false));

        // 损坏状态 / 验签失败 / 群行读库失败 ⇒ Err（fail closed，不能折成 legacy 放权）。
        let corrupt = active_conn(&actors);
        set_setting(&corrupt, &format!("gsv2:{GROUP}"), "{not-json").unwrap();
        assert!(super::group_v2_authority(&corrupt, GROUP, MEMBER, &member_key(&actors, MEMBER)).is_err());
        assert!(super::group_v2_authority_state(&corrupt, GROUP, MEMBER, &member_key(&actors, MEMBER)).is_err());

        let tampered = active_conn(&actors);
        let mut forged = actors.initial();
        forged.state.name.push_str(" tampered");
        set_setting(
            &tampered,
            &format!("gsv2:{GROUP}"),
            &serde_json::to_string(&forged).unwrap(),
        )
        .unwrap();
        assert!(super::group_v2_authority(&tampered, GROUP, MEMBER, &member_key(&actors, MEMBER)).is_err());

        let broken = active_conn(&actors);
        broken.execute_batch("DROP TABLE groups").unwrap();
        assert!(super::group_v2_authority(&broken, GROUP, MEMBER, &member_key(&actors, MEMBER)).is_err());
    }

    /// 本地身份换钥（设备 id 不变）后：本机实际保护能力必须为 false、管理权威必须 Err
    /// （fail closed），保护级别命令带码报错（前端 unknown），既不是 v2 也不是 legacy。
    /// 未换身份的其他成员本机自证仍吻合 ⇒ 治理权威保持有效，不把整群打回 legacy。
    #[test]
    fn changed_local_identity_fails_closed_for_protection_and_authority() {
        let actors = GroupActors::generate();
        let conn = active_conn(&actors);
        let owner_key = member_key(&actors, OWNER);
        let member_key_s = member_key(&actors, MEMBER);
        let new_owner = Identity::generate();
        let new_member = Identity::generate();

        assert_eq!(super::group_v2_active(&conn, GROUP, OWNER, &owner_key), Ok(true));
        assert_eq!(super::group_v2_authority(&conn, GROUP, OWNER, &owner_key), Ok(true));

        // 群主 A 换了 ed25519：旧状态仍绑旧公钥 ⇒ A 本机 active=false、authority=Err。
        assert_eq!(
            super::group_v2_active(&conn, GROUP, OWNER, &new_owner.ed25519_public_b64()),
            Ok(false),
            "身份已换的群主不得把旧状态报成 v2 保护"
        );
        let err = super::group_v2_authority(&conn, GROUP, OWNER, &new_owner.ed25519_public_b64())
            .expect_err("身份已换的群主不得保留签名治理权威");
        assert!(err.contains("local identity key does not match"), "err={err}");
        assert!(
            super::group_v2_authority_state(&conn, GROUP, OWNER, &new_owner.ed25519_public_b64()).is_err()
        );
        let level = crate::commands::group_protection_level_blocking(
            &conn,
            GROUP,
            OWNER,
            &new_owner.ed25519_public_b64(),
        )
        .expect_err("身份不符不得给出确定保护级别");
        assert!(
            level.contains("GROUP_PROTECTION_LEVEL_READ_FAILED"),
            "level err={level}"
        );
        assert!(level.contains("local identity key does not match"), "level err={level}");

        // 未换身份的成员 B 本机：自证仍吻合 ⇒ 治理权威仍 valid；但保护能力不完整。
        assert_eq!(super::group_v2_authority(&conn, GROUP, MEMBER, &member_key_s), Ok(true));
        // 成员 B 自己换了身份同样 fail closed。
        assert_eq!(
            super::group_v2_active(&conn, GROUP, MEMBER, &new_member.ed25519_public_b64()),
            Ok(false)
        );
        assert!(
            super::group_v2_authority(&conn, GROUP, MEMBER, &new_member.ed25519_public_b64()).is_err()
        );
    }

    /// 群消息发送者准入：已接受 v2 状态存在时，发送者当前 Ed25519 必须等于状态成员自证；
    /// 换身份的新群主/新成员被拒（false）；真 legacy（无 gsv2）仍按旧行为放行；本地身份
    /// 不匹配或状态损坏返回 Err（调用方 fail closed，不得消费也不得按 legacy 放行）。
    #[test]
    fn group_v2_sender_admission_binds_current_key_to_state_proof_and_preserves_legacy() {
        let actors = GroupActors::generate();
        let conn = active_conn(&actors);
        let owner_key = member_key(&actors, OWNER);
        let member_key_s = member_key(&actors, MEMBER);
        let admin_key = member_key(&actors, ADMIN_A);
        let new_owner = Identity::generate();
        let new_member = Identity::generate();

        assert_eq!(
            super::group_v2_sender_allowed(&conn, GROUP, OWNER, &owner_key, MEMBER, &member_key_s),
            Ok(true)
        );
        assert_eq!(
            super::group_v2_sender_allowed(&conn, GROUP, OWNER, &member_key_s, MEMBER, &member_key_s),
            Ok(false),
            "旧成员身份配错公钥不得消费"
        );
        // 换身份但设备 id 仍为 OWNER：新公钥不在状态自证里 ⇒ 不消费。
        assert_eq!(
            super::group_v2_sender_allowed(
                &conn,
                GROUP,
                OWNER,
                &new_owner.ed25519_public_b64(),
                MEMBER,
                &member_key_s
            ),
            Ok(false)
        );
        assert_eq!(
            super::group_v2_sender_allowed(
                &conn,
                GROUP,
                MEMBER,
                &new_member.ed25519_public_b64(),
                ADMIN_A,
                &admin_key
            ),
            Ok(false)
        );
        assert_eq!(
            super::group_v2_sender_allowed(
                &conn,
                GROUP,
                NEWCOMER,
                &new_member.ed25519_public_b64(),
                MEMBER,
                &member_key_s
            ),
            Ok(false),
            "发送者不在已接受状态名册里不得消费"
        );
        let err = super::group_v2_sender_allowed(
            &conn,
            GROUP,
            OWNER,
            &owner_key,
            MEMBER,
            &new_member.ed25519_public_b64(),
        )
        .expect_err("本地身份不符必须 Err");
        assert!(err.contains("local identity key does not match"), "err={err}");
        // 真 legacy（无 gsv2）：旧版静态成员表/好友锚点行为保持不变。
        let legacy = conn_with_legacy_group(&actors);
        assert_eq!(
            super::group_v2_sender_allowed(&legacy, GROUP, OWNER, "any-key", MEMBER, "any-local-key"),
            Ok(true)
        );
        // 状态损坏 ⇒ Err，不得按 legacy 放行。
        let corrupt = active_conn(&actors);
        set_setting(&corrupt, &format!("gsv2:{GROUP}"), "{not-json").unwrap();
        assert!(super::group_v2_sender_allowed(
            &corrupt,
            GROUP,
            OWNER,
            &owner_key,
            MEMBER,
            &member_key_s
        )
        .is_err());
    }

    /// 群历史同步页（只有 sender_id）对**当前成员**：用当前 Hello 落库的 v2att 与
    /// friends ed25519 锚点核对发送者仍绑定在状态成员自证上；换钥后的新 v2att /
    /// 朋友层新锚点 ⇒ 拒绝；无任何当前证据 ⇒ fail closed 拒绝；真 legacy（无 gsv2）
    /// 保持旧行为。非当前成员/未知 sender 的证词规则见下一条测试。
    #[test]
    fn group_v2_history_sender_admission_uses_current_hello_and_friend_evidence() {
        let actors = GroupActors::generate();
        let conn = active_conn(&actors);
        let owner_key = member_key(&actors, OWNER);
        let member_key_s = member_key(&actors, MEMBER);
        let new_owner = Identity::generate();

        // active_conn 的 remember_members 已写全员的 v2att ⇒ 旧的身份证据仍与状态自证一致。
        assert_eq!(
            super::group_v2_history_sender_allowed(&conn, GROUP, OWNER, MEMBER, &member_key_s),
            Ok(true)
        );
        // 本机自己发的历史行：本地身份已通过入口校验，不要求 v2att/friend 自证。
        super::clear_peer_v2_attestation(&conn, MEMBER).unwrap();
        assert_eq!(
            super::group_v2_history_sender_allowed(&conn, GROUP, MEMBER, MEMBER, &member_key_s),
            Ok(true)
        );

        // 朋友层显式换钥/Hello 后：v2att:A 更新为新公钥 ⇒ 与旧状态自证不符 ⇒ 拒绝。
        let new_att = sign_member_v2(&new_owner, OWNER, MEMBER_V2_VERSION, 0);
        super::set_peer_v2_attestation(&conn, OWNER, &new_att).unwrap();
        assert_eq!(
            super::group_v2_history_sender_allowed(&conn, GROUP, OWNER, MEMBER, &member_key_s),
            Ok(false)
        );
        // v2att 恢复旧公钥，但 friends.ed25519 锚点已是新公钥 ⇒ 任一证据不符即拒绝。
        let old_att = sign_member_v2(&actors.owner, OWNER, MEMBER_V2_VERSION, 0);
        super::set_peer_v2_attestation(&conn, OWNER, &old_att).unwrap();
        super::add_friend(&conn, OWNER, OWNER, None).unwrap();
        super::update_friend_pubkeys(&conn, OWNER, None, Some(&new_owner.ed25519_public_b64()))
            .unwrap();
        assert_eq!(
            super::group_v2_history_sender_allowed(&conn, GROUP, OWNER, MEMBER, &member_key_s),
            Ok(false)
        );

        // friends 锚点与状态自证一致（无 v2att 时）⇒ 单一有效证据即可放行。
        let matching_friend = active_conn(&actors);
        super::add_friend(&matching_friend, OWNER, OWNER, None).unwrap();
        super::update_friend_pubkeys(&matching_friend, OWNER, None, Some(&owner_key)).unwrap();
        super::clear_peer_v2_attestation(&matching_friend, OWNER).unwrap();
        assert_eq!(
            super::group_v2_history_sender_allowed(
                &matching_friend,
                GROUP,
                OWNER,
                MEMBER,
                &member_key_s
            ),
            Ok(true)
        );

        // 既无 v2att 也无 friend 锚点：无法验证发送者当前身份 ⇒ fail closed 拒绝。
        let no_anchors = active_conn(&actors);
        super::clear_peer_v2_attestation(&no_anchors, OWNER).unwrap();
        assert_eq!(
            super::group_v2_history_sender_allowed(&no_anchors, GROUP, OWNER, MEMBER, &member_key_s),
            Ok(false)
        );
        // 非当前成员/未知 sender 的历史行按 §6.4 当前成员证词放行（不再要求当前名册成员资格）：
        // 只有 sender_id、没有 sender-origin proof，拒绝会把前成员离群前的历史静默丢掉。
        assert_eq!(
            super::group_v2_history_sender_allowed(&conn, GROUP, NEWCOMER, MEMBER, &member_key_s),
            Ok(true)
        );
        // 本地身份已换 ⇒ Err（调用方整页 fail closed）。
        let err = super::group_v2_history_sender_allowed(
            &conn,
            GROUP,
            OWNER,
            MEMBER,
            &new_owner.ed25519_public_b64(),
        )
        .expect_err("本地身份不符必须 Err");
        assert!(err.contains("local identity key does not match"), "err={err}");
        // 真 legacy（无 gsv2）保持旧行为。
        let legacy = conn_with_legacy_group(&actors);
        assert_eq!(
            super::group_v2_history_sender_allowed(
                &legacy,
                GROUP,
                OWNER,
                MEMBER,
                "any-local-key"
            ),
            Ok(true)
        );
    }

    /// 设计 §6.4 的群历史语义：历史页是“授权当前成员证词”，没有 sender-origin proof。
    /// - **前成员**（已从当前已接受状态移除/退群）离群前的历史行必须保留，不得因“不在
    ///   当前名册”被拒；即使本机已经没有他的当前身份锚点也按证词接收；
    /// - 从未入群的任意 `sender_id` 同样按证词接收（只有 sender_id，无法与前成员区分）；
    /// - 当前成员仍受换身份硬闸约束：锚点与状态自证不符/缺失仍拒绝；
    /// - 本地身份不再是状态成员 / 状态损坏仍必须 `Err`，不得降级或放行。
    #[test]
    fn group_v2_history_sender_admission_preserves_former_member_and_unknown_testimony() {
        let actors = GroupActors::generate();
        let conn = active_conn(&actors);
        let owner_key = member_key(&actors, OWNER);
        let member_key_s = member_key(&actors, MEMBER);

        // 一份“MEMBER 已离群”的更高版本签名状态（v4：OWNER/ADMIN_A/ADMIN_B）。
        let without_member = actors.owner_signed(|state| {
            state.state_version = 4;
            state.members.retain(|m| m != MEMBER);
            state.v2_members.retain(|a| a.device_id != MEMBER);
            state.key_wraps.retain(|w| w.member_id != MEMBER);
        });
        assert!(!without_member.state.members.iter().any(|m| m == MEMBER));
        assert_eq!(
            crate::e2ee_v2::member_ed25519_from_state(&without_member.state, MEMBER),
            None,
            "夹具：MEMBER 已不在当前已接受状态名册/自证里"
        );
        super::set_group_state_v2(&conn, &without_member).unwrap();

        // 本机仍以 OWNER 身份读取；前成员 MEMBER 的历史行必须放行（不再要求当前名册成员资格）。
        assert_eq!(
            super::group_v2_history_sender_allowed(&conn, GROUP, MEMBER, OWNER, &owner_key),
            Ok(true),
            "前成员离群前的历史行是当前成员证词，不得因不在当前名册被静默丢掉"
        );
        // 连它的当前身份锚点都被清掉/换成别的钥也不影响历史证词：§6.4 没有 sender-origin
        // proof，历史页本身由当前成员用当前群钥密封交出。
        super::clear_peer_v2_attestation(&conn, MEMBER).unwrap();
        super::add_friend(&conn, MEMBER, MEMBER, None).unwrap();
        super::update_friend_pubkeys(&conn, MEMBER, None, Some(&owner_key)).unwrap();
        assert_eq!(
            super::group_v2_history_sender_allowed(&conn, GROUP, MEMBER, OWNER, &owner_key),
            Ok(true),
            "前成员的历史行不依赖当前身份锚点（§6.4 无 sender-origin proof）"
        );

        // 从未入群的任意 sender_id 同样按当前成员证词接收：本机只有 sender_id，无法与
        // 前成员区分，拒绝它会制造“同步 done 但历史静默缺行”的洞。
        assert_eq!(
            super::group_v2_history_sender_allowed(&conn, GROUP, NEWCOMER, OWNER, &owner_key),
            Ok(true),
            "未知/任意 sender 按当前成员证词放行，不能静默丢行"
        );

        // 当前成员仍走换身份硬闸：ADMIN_A 的 v2att 被换成新钥 ⇒ 拒绝（本机仍是 OWNER）。
        let new_identity = Identity::generate();
        let new_att = sign_member_v2(&new_identity, ADMIN_A, MEMBER_V2_VERSION, 0);
        super::set_peer_v2_attestation(&conn, ADMIN_A, &new_att).unwrap();
        assert_eq!(
            super::group_v2_history_sender_allowed(&conn, GROUP, ADMIN_A, OWNER, &owner_key),
            Ok(false),
            "当前成员换钥后的 v2att 与状态自证不符必须拒绝"
        );
        // 当前成员缺全部当前证据也拒绝（缺锚点 ≠ 前成员）。
        super::clear_peer_v2_attestation(&conn, ADMIN_A).unwrap();
        super::add_friend(&conn, ADMIN_A, ADMIN_A, None).unwrap();
        assert_eq!(
            super::group_v2_history_sender_allowed(&conn, GROUP, ADMIN_A, OWNER, &owner_key),
            Ok(false),
            "当前成员缺全部当前身份证据必须 fail closed 拒绝"
        );

        // 本机自身已不在状态名册（身份失配）⇒ Err，整页 fail closed，不得按 legacy/证词放行。
        let err = super::group_v2_history_sender_allowed(
            &conn,
            GROUP,
            OWNER,
            MEMBER,
            &member_key_s,
        )
        .expect_err("本地身份不再是状态成员必须 Err");
        assert!(
            err.contains("local identity key does not match"),
            "err={err}"
        );
        // 状态损坏 ⇒ Err，不得回退 legacy。
        let corrupt = active_conn(&actors);
        set_setting(&corrupt, &format!("gsv2:{GROUP}"), "{not-json").unwrap();
        assert!(super::group_v2_history_sender_allowed(
            &corrupt,
            GROUP,
            MEMBER,
            OWNER,
            &owner_key
        )
        .is_err());
    }

    #[test]
    fn signed_wraps_install_offline_epoch_atomically_and_bind_recipient() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let actors = GroupActors::generate();
        let sender = conn_with_legacy_group(&actors);
        let receiver = conn_with_legacy_group(&actors);
        remember_members(&sender, &actors);
        let prepare = || super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner).unwrap();
        let slot = format!("gk:{GROUP}");
        set_setting(&sender, &slot, &STANDARD.encode([1; 32])).unwrap();
        assert!(prepare().is_none());
        for (id, identity) in [(MEMBER, &actors.member), (ADMIN_A, &actors.admin_a), (ADMIN_B, &actors.admin_b)] {
            super::add_friend(&sender, id, id, None).unwrap();
            super::update_friend_pubkeys(&sender, id, Some(&identity.x25519_public_b64()),
                Some(&identity.ed25519_public_b64())).unwrap();
        }
        let first = prepare().unwrap().0;
        assert_eq!(first.state.key_epoch, 1);
        assert_eq!(first.state.key_wraps.len(), first.state.members.len());
        assert_eq!(prepare(), Some((first.clone(), false)));
        let accept = |env: &GroupStateEnvelopeV2| super::apply_direct_group_state_v2(
            &receiver, env, &[], None, MEMBER, &actors.member, |key| assert_eq!(key, [env.state.key_epoch as u8; 32]));
        let mut bad = first.state.clone();
        let other = bad.key_wraps.iter().find(|w| w.member_id == ADMIN_A).unwrap().sealed_key.clone();
        bad.key_wraps.iter_mut().find(|w| w.member_id == MEMBER).unwrap().sealed_key = other;
        assert!(accept(&crate::e2ee_v2::sign_group_state(&actors.owner, OWNER, bad)).is_err());
        assert_eq!(get_setting(&receiver, &slot), None);
        assert_eq!(accept(&first), Ok(true));
        for value in [2, 3] {
            let tx = sender.unchecked_transaction().unwrap();
            super::install_group_key_in_tx(&tx, GROUP, &STANDARD.encode([value; 32])).unwrap();
            tx.commit().unwrap();
        }
        let last = prepare().unwrap().0;
        assert_eq!(last.state.key_epoch, 3);
        receiver.execute_batch("CREATE TRIGGER no_commit BEFORE INSERT ON settings
            WHEN NEW.key='gsv2:group-v2' BEGIN SELECT RAISE(ABORT, 'disk'); END;").unwrap();
        assert!(accept(&last).is_err());
        assert_eq!(get_setting(&receiver, &slot), Some(STANDARD.encode([1; 32])));
        receiver.execute_batch("DROP TRIGGER no_commit").unwrap();
        assert_eq!(accept(&last), Ok(true));
        assert_eq!(get_setting(&receiver, &slot), Some(STANDARD.encode([3; 32])));
        assert!(accept(&first).is_err());
        super::remove_group_member(&sender, GROUP, ADMIN_B).unwrap();
        let smaller = prepare().unwrap().0;
        assert_eq!(accept(&smaller), Ok(true));
        super::invite_group_member(&sender, GROUP, ADMIN_B, OWNER).unwrap();
        let larger = prepare().unwrap().0;
        assert_eq!(accept(&larger), Ok(true));
        assert!(get_group_checked(&receiver, GROUP).unwrap().unwrap().members.iter().any(|id| id == ADMIN_B));
    }

    #[test]
    fn owner_sync_requires_all_proofs_and_persists_before_reusing_a_version() {
        let actors = GroupActors::generate();
        let conn = conn_with_legacy_group(&actors);
        let prepare = || super::prepare_owner_group_state_v2(&conn, GROUP, OWNER, &actors.owner);
        assert_eq!(prepare().unwrap(), None);
        remember_members(&conn, &actors);
        assert_eq!(
            super::prepare_owner_group_state_v2(&conn, GROUP, ADMIN_A, &actors.admin_a).unwrap(),
            None
        );
        let wrong = sign_member_v2(&actors.member, MEMBER, MEMBER_V2_VERSION + 1, 0);
        super::set_peer_v2_attestation(&conn, MEMBER, &wrong).unwrap();
        assert_eq!(prepare().unwrap(), None);
        let mut broken = sign_member_v2(&actors.member, MEMBER, MEMBER_V2_VERSION, 0);
        broken.sig.clear();
        super::set_peer_v2_attestation(&conn, MEMBER, &broken).unwrap();
        assert!(prepare().is_err());
        assert_eq!(stored_raw(&conn), None);
        remember_members(&conn, &actors);
        conn.execute_batch(
            "CREATE TRIGGER fail_state BEFORE INSERT ON settings
            WHEN NEW.key='gsv2:group-v2' BEGIN SELECT RAISE(ABORT, 'disk failure'); END;",
        )
        .unwrap();
        assert!(prepare().is_err());
        assert_eq!(stored_raw(&conn), None);
        conn.execute_batch("DROP TRIGGER fail_state").unwrap();
        let (first, changed) = prepare().unwrap().unwrap();
        assert!(changed);
        assert_eq!(first.state.state_version, 1);
        assert_eq!(
            get_group_state_v2(&conn, GROUP).unwrap(),
            Some(first.clone())
        );
        super::observe_clock(&conn, &format!("group:{GROUP}"), 42).unwrap();
        assert_eq!(prepare().unwrap(), Some((first, false)));
        super::rename_group(&conn, GROUP, "Second").unwrap();
        let (next, changed) = prepare().unwrap().unwrap();
        assert!(changed);
        assert_eq!(next.state.state_version, 2);
        assert_eq!(next.state.name, "Second");
        assert_eq!(next.state.key_epoch, 0);
        assert!(next.state.key_wraps.is_empty());
        assert_eq!(
            super::shared_group_ids_v2(&conn, OWNER, MEMBER).unwrap(),
            [GROUP]
        );
        assert!(super::shared_group_ids_v2(&conn, OWNER, NEWCOMER)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn direct_sync_roundtrips_and_rejects_unknown_keys_epochs_or_departed_members() {
        let actors = GroupActors::generate();
        let sender = conn_with_legacy_group(&actors);
        let receiver = conn_with_legacy_group(&actors);
        remember_members(&sender, &actors);
        let prepare = || {
            super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
                .unwrap()
                .unwrap()
                .0
        };
        let wire = serde_json::to_vec(&crate::protocol::Message::GroupStateV2 {
            envelope: prepare(),
            transfers: vec![],
        })
        .unwrap();
        let crate::protocol::Message::GroupStateV2 { envelope, .. } =
            serde_json::from_slice(&wire).unwrap()
        else {
            panic!("wrong frame")
        };
        let accept = |e: &GroupStateEnvelopeV2| {
            super::apply_direct_group_state_v2(
                &receiver,
                e,
                &[],
                None,
                MEMBER,
                &actors.member, |_| {},
            )
        };
        assert!(super::apply_direct_group_state_v2(
            &receiver,
            &envelope,
            &[],
            None,
            MEMBER,
            &actors.admin_a, |_| {}
        )
        .is_err());
        assert!(accept(&actors.initial()).is_err());
        assert_eq!(stored_raw(&receiver), None);
        assert_eq!(accept(&envelope), Ok(true));
        assert_eq!(accept(&envelope), Ok(false));
        // 已收到该成员主动退群，不能让更早签出的改名快照重新加人。
        super::remove_group_member(&receiver, GROUP, ADMIN_B).unwrap();
        super::record_voluntary_departure(&receiver, GROUP, ADMIN_B).unwrap();
        super::rename_group(&sender, GROUP, "Delayed").unwrap();
        let delayed = prepare();
        assert!(accept(&delayed).is_err());
        assert_eq!(
            get_group_state_v2(&receiver, GROUP).unwrap(),
            Some(envelope.clone())
        );
        super::remove_group_member(&sender, GROUP, ADMIN_B).unwrap();
        let mut unsupported = envelope.state.clone();
        unsupported.state_version += 1;
        unsupported.key_epoch = 1;
        assert!(accept(&sign_group_state(&actors.owner, OWNER, unsupported)).is_err());
        super::insert_group_outbox(&receiver, "m", GROUP, ADMIN_A, "old").unwrap();
        super::remove_group_member(&sender, GROUP, ADMIN_A).unwrap();
        let next = prepare();
        assert_eq!(accept(&next), Ok(true));
        assert!(super::list_group_outbox(&receiver, ADMIN_A)
            .unwrap()
            .is_empty());
        assert!(accept(&envelope).is_err());
        super::delete_group(&receiver, GROUP).unwrap();
        assert_eq!(stored_raw(&receiver), None);
        assert!(accept(&next).is_err());
        assert_eq!(get_group_state_v2(&receiver, GROUP), Ok(None));
        // 即使同 id 的旧群行又出现，也不能把版本水位清零。
        super::create_group(&receiver, GROUP, "Rejoined", OWNER, &next.state.members).unwrap();
        assert!(accept(&next).is_err());
        assert_eq!(get_group_state_v2(&receiver, GROUP), Ok(None));
        super::rename_group(&sender, GROUP, "Rejoined").unwrap();
        assert_eq!(accept(&prepare()), Ok(true));
    }

    #[test]
    fn transfer_is_signed_by_previous_owner_and_reconnect_cannot_mint_another_version() {
        let actors = GroupActors::generate();
        let sender = conn_with_legacy_group(&actors);
        let receiver = conn_with_legacy_group(&actors);
        remember_members(&sender, &actors);
        let prepare = || {
            super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
                .unwrap()
                .unwrap()
        };
        let accept = |e: &GroupStateEnvelopeV2| {
            super::apply_direct_group_state_v2(
                &receiver,
                e,
                &[],
                None,
                MEMBER,
                &actors.member, |_| {},
            )
        };
        assert_eq!(accept(&prepare().0), Ok(true));
        let tx = sender.unchecked_transaction().unwrap();
        super::sign_group_transfer_v2(&tx, GROUP, OWNER, &actors.owner, ADMIN_A).unwrap();
        super::set_group_creator(&tx, GROUP, ADMIN_A).unwrap();
        tx.commit().unwrap();
        let (transfer, changed) = prepare();
        assert!(!changed);
        assert_eq!(transfer.issuer, OWNER);
        assert_eq!(transfer.state.creator, ADMIN_A);
        assert_eq!(transfer.state.admins, [ADMIN_B]);
        // 旧版转让通知先到，已锚定旧主的签名仍要能完成转让。
        super::set_group_creator(&receiver, GROUP, ADMIN_A).unwrap();
        assert_eq!(accept(&transfer), Ok(true));
        assert_eq!(
            get_group_checked(&receiver, GROUP)
                .unwrap()
                .unwrap()
                .creator,
            ADMIN_A
        );
        let (next, _) =
            super::prepare_owner_group_state_v2(&sender, GROUP, ADMIN_A, &actors.admin_a)
                .unwrap()
                .unwrap();
        assert_eq!(next.issuer, ADMIN_A);
        assert_eq!(accept(&next), Ok(true));
        assert!(accept(&transfer).is_err());
    }

    #[test]
    fn offline_member_requires_a_continuous_signed_transfer_chain() {
        let actors = GroupActors::generate();
        let sender = conn_with_legacy_group(&actors);
        let receiver = conn_with_legacy_group(&actors);
        remember_members(&sender, &actors);
        let accept = |candidate: &GroupStateEnvelopeV2, transfers: &[GroupStateEnvelopeV2]| {
            super::apply_direct_group_state_v2(&receiver, candidate, transfers, None, MEMBER, &actors.member, |_| {})
        };
        let first = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        assert_eq!(accept(&first, &[]), Ok(true));
        for (issuer, identity, successor) in [
            (OWNER, &actors.owner, ADMIN_A),
            (ADMIN_A, &actors.admin_a, ADMIN_B),
        ] {
            let tx = sender.unchecked_transaction().unwrap();
            super::sign_group_transfer_v2(&tx, GROUP, issuer, identity, successor).unwrap();
            super::set_group_creator(&tx, GROUP, successor).unwrap();
            tx.commit().unwrap();
        }
        super::rename_group(&sender, GROUP, "After transfers").unwrap();
        let latest = super::prepare_owner_group_state_v2(&sender, GROUP, ADMIN_B, &actors.admin_b)
            .unwrap()
            .unwrap()
            .0;
        let transfers = super::group_transfers_v2(&sender, GROUP).unwrap();
        assert_eq!(transfers.len(), 2);
        assert!(accept(&latest, &[]).is_err());
        assert!(accept(&latest, &transfers[1..]).is_err());
        let mut tampered = transfers.clone();
        tampered[0].state.name = "tampered".into();
        assert!(accept(&latest, &tampered).is_err());
        assert_eq!(get_group_state_v2(&receiver, GROUP).unwrap(), Some(first));
        assert!(super::group_transfers_v2(&receiver, GROUP)
            .unwrap()
            .is_empty());
        let wire = serde_json::to_vec(&crate::protocol::Message::GroupStateV2 {
            envelope: latest,
            transfers: transfers.clone(),
        })
        .unwrap();
        let crate::protocol::Message::GroupStateV2 {
            envelope,
            transfers: chain,
        } = serde_json::from_slice(&wire).unwrap()
        else {
            panic!("wrong frame")
        };
        assert_eq!(accept(&envelope, &chain), Ok(true));
        let group = get_group_checked(&receiver, GROUP).unwrap().unwrap();
        assert_eq!(group.creator, ADMIN_B);
        assert_eq!(group.name, "After transfers");
        assert_eq!(
            super::group_transfers_v2(&receiver, GROUP).unwrap(),
            transfers
        );
    }

    #[test]
    fn bootstrap_rejects_an_issuer_key_outside_the_creator_proof() {
        let actors = GroupActors::generate();
        let conn = conn_with_legacy_group(&actors);
        let wrong = sign_group_state(&actors.member, OWNER, actors.state());
        assert!(accept_group_state_v2(&conn, &wrong).is_err());
        assert_eq!(stored_raw(&conn), None);
    }

    #[test]
    fn signed_snapshot_updates_members_admins_creator_and_title_atomically() {
        let actors = GroupActors::generate();
        let conn = conn_with_legacy_group(&actors);
        let first = actors.initial();
        accept_group_state_v2(&conn, &first).unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO conversations(id, kind, name, unread, updated_at)
             VALUES (?1, 'group', 'Engineering', 7, 10)",
            [format!("group:{GROUP}")],
        )
        .unwrap();
        let title = || {
            conn.query_row(
                "SELECT name, unread FROM conversations WHERE id=?1",
                [format!("group:{GROUP}")],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .unwrap()
        };
        let next = actors.owner_signed(|s| {
            s.state_version += 1;
            s.name = "Design".into();
            s.creator = ADMIN_A.into();
            s.admins = vec![ADMIN_B.into()];
            s.members.retain(|id| id != MEMBER);
            s.v2_members.retain(|a| a.device_id != MEMBER);
        });
        conn.execute_batch(
            "CREATE TRIGGER fail_state BEFORE UPDATE ON settings
            WHEN NEW.key='gsv2:group-v2' BEGIN SELECT RAISE(ABORT, 'disk failure'); END;",
        )
        .unwrap();
        assert!(accept_group_state_v2(&conn, &next).is_err());
        assert_eq!(get_group_state_v2(&conn, GROUP).unwrap(), Some(first));
        let before = get_group_checked(&conn, GROUP).unwrap().unwrap();
        assert_eq!(before.creator, OWNER);
        assert!(before.members.iter().any(|m| m == MEMBER));
        assert_eq!(before.admins.len(), 2);
        assert_eq!(title(), ("Engineering".into(), 7));
        conn.execute_batch("DROP TRIGGER fail_state").unwrap();
        accept_group_state_v2(&conn, &next).unwrap();
        let after = get_group_checked(&conn, GROUP).unwrap().unwrap();
        assert_eq!(after.creator, ADMIN_A);
        assert_eq!(after.admins, [ADMIN_B]);
        assert!(!after.members.iter().any(|m| m == MEMBER));
        assert_eq!(after.name, "Design");
        assert_eq!(title(), ("Design".into(), 7));
        assert_eq!(get_group_state_v2(&conn, GROUP).unwrap(), Some(next));
    }

    #[test]
    fn missing_state_is_none_and_read_failure_is_error() {
        let conn = mem_with_schema();
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(None));
        assert_eq!(get_group_state_v2(&conn, "unknown-group"), Ok(None));

        let broken = Connection::open_in_memory().unwrap();
        // 没有 settings 表 ⇒ 查询必然失败；必须报错而不是 Ok(None)。
        assert!(
            get_group_state_v2(&broken, GROUP).is_err(),
            "读库失败被折成 None ⇒ 上层会误以为这是首次 v2 状态并拿它做 bootstrap"
        );
    }

    #[test]
    fn corrupt_json_shape_and_invalid_state_are_errors_not_none() {
        let actors = GroupActors::generate();
        let conn = conn_with_legacy_group(&actors);
        let key = format!("gsv2:{GROUP}");

        for (label, raw) in [
            ("malformed json", "{not-json"),
            ("empty object", "{}"),
            ("null", "null"),
            ("array", "[]"),
        ] {
            set_setting(&conn, &key, raw).unwrap();
            let got = get_group_state_v2(&conn, GROUP);
            assert!(got.is_err(), "{label} 必须报错，不能当成缺失: {got:?}");
        }

        let mut tampered = actors.initial();
        tampered.state.name.push_str(" tampered");
        set_setting(&conn, &key, &serde_json::to_string(&tampered).unwrap()).unwrap();
        assert!(
            get_group_state_v2(&conn, GROUP).is_err(),
            "签名被篡改的存储状态必须报错"
        );

        let duplicate = actors.owner_signed(|state| {
            state.members.push(OWNER.to_string());
        });
        set_setting(&conn, &key, &serde_json::to_string(&duplicate).unwrap()).unwrap();
        assert!(
            get_group_state_v2(&conn, GROUP).is_err(),
            "封套签名有效但名册不自洽（重复成员）也必须由 validate_group_state_v2 拦下"
        );

        let env = actors.initial();
        set_setting(
            &conn,
            "gsv2:other-group",
            &serde_json::to_string(&env).unwrap(),
        )
        .unwrap();
        assert!(
            get_group_state_v2(&conn, "other-group").is_err(),
            "键归属与 state.group_id 不符的存储状态必须报错"
        );
        // 原键没有被上面几步破坏：重写回合法封套即可正常读到。
        set_group_state_v2(&conn, &env).unwrap();
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(Some(env)));
    }

    #[test]
    fn set_then_get_roundtrips_under_settings_key() {
        let actors = GroupActors::generate();
        let conn = conn_with_legacy_group(&actors);
        let env = actors.initial();

        set_group_state_v2(&conn, &env).unwrap();
        assert_eq!(
            stored_raw(&conn),
            Some(serde_json::to_string(&env).unwrap()),
            "JSON 必须原样落在 settings 键 gsv2:{{group_id}}"
        );
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(Some(env.clone())));
        assert_eq!(
            get_group_state_v2(&conn, "other-group"),
            Ok(None),
            "其它群必须仍然是缺失"
        );

        let replacement = actors.owner_signed(|state| {
            state.state_version = 4;
            state.name = "Renamed".to_string();
        });
        set_group_state_v2(&conn, &replacement).unwrap();
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(Some(replacement)));

        // 群主转让后的状态由旧群主签发、却写着新 creator：读取不得再要求 issuer == creator。
        let transfer = actors.owner_signed(|state| {
            state.state_version = 5;
            state.creator = ADMIN_A.to_string();
            state.admins = vec![ADMIN_B.to_string()];
        });
        set_group_state_v2(&conn, &transfer).unwrap();
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(Some(transfer)));
    }

    #[test]
    fn bootstrap_accepts_initial_state_when_legacy_roster_matches() {
        let actors = GroupActors::generate();
        let conn = conn_with_legacy_group(&actors);
        let env = actors.initial();

        let legacy = get_group_checked(&conn, GROUP).unwrap().unwrap();
        assert_ne!(legacy.members, env.state.members, "夹具要求成员顺序相反");
        assert_ne!(legacy.admins, env.state.admins, "夹具要求管理员顺序相反");
        assert_eq!(accept_group_state_v2(&conn, &env), Ok(()));
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(Some(env)));
        assert!(stored_raw(&conn).is_some());
    }

    #[test]
    fn bootstrap_rejects_roster_or_issuer_mismatch_without_write() {
        let actors = GroupActors::generate();
        let initial = actors.initial();

        let assert_rejected =
            |conn: &Connection, candidate: &GroupStateEnvelopeV2, label: &str| -> String {
                let result = accept_group_state_v2(conn, candidate);
                assert!(result.is_err(), "{label}: 必须拒绝，实际 {result:?}");
                assert_eq!(
                    stored_raw(conn),
                    None,
                    "{label}: 被拒绝的候选不得写入 settings"
                );
                assert_eq!(
                    get_group_state_v2(conn, GROUP),
                    Ok(None),
                    "{label}: 拒绝后仍应为缺失"
                );
                result.unwrap_err()
            };

        // legacy creator 不匹配
        let conn = conn_with_legacy_group(&actors);
        conn.execute(
            "UPDATE groups SET creator = ?1 WHERE id = ?2",
            params![ADMIN_B, GROUP],
        )
        .unwrap();
        let err = assert_rejected(&conn, &initial, "creator 不匹配");
        assert!(
            err.contains("legacy creator"),
            "错误应说明 creator 不匹配: {err}"
        );

        // legacy 成员少一人
        let conn = conn_with_legacy_group(&actors);
        conn.execute(
            "DELETE FROM group_members WHERE group_id = ?1 AND device_id = ?2",
            params![GROUP, MEMBER],
        )
        .unwrap();
        let err = assert_rejected(&conn, &initial, "成员不匹配");
        assert!(
            err.contains("legacy members"),
            "错误应说明成员不匹配: {err}"
        );

        // legacy 多一名成员
        let conn = conn_with_legacy_group(&actors);
        conn.execute(
            "INSERT INTO group_members(group_id, device_id) VALUES(?1, ?2)",
            params![GROUP, "outsider-device"],
        )
        .unwrap();
        let err = assert_rejected(&conn, &initial, "成员多一人");
        assert!(
            err.contains("legacy members"),
            "错误应说明成员不匹配: {err}"
        );

        // legacy 管理员集合不匹配
        let conn = conn_with_legacy_group(&actors);
        replace_group_admins(&conn, GROUP, &[ADMIN_A.to_string()]).unwrap();
        let err = assert_rejected(&conn, &initial, "管理员不匹配");
        assert!(
            err.contains("legacy admins"),
            "错误应说明管理员不匹配: {err}"
        );

        // 名册完全一致，但签发者不是 creator
        let conn = conn_with_legacy_group(&actors);
        let non_creator_issuer = actors.signed_by(&actors.admin_a, ADMIN_A, |_| {});
        let err = assert_rejected(&conn, &non_creator_issuer, "issuer != creator");
        assert!(
            err.contains("issuer"),
            "错误应说明 issuer 不是 creator: {err}"
        );

        // 没有 legacy 群行：不能凭空 bootstrap
        let conn = mem_with_schema();
        let err = assert_rejected(&conn, &initial, "legacy 群不存在");
        assert!(
            err.contains("legacy group not found"),
            "错误应说明 legacy 群缺失: {err}"
        );
    }

    #[test]
    fn accept_rejects_invalid_candidate_without_write() {
        let actors = GroupActors::generate();
        let conn = conn_with_legacy_group(&actors);

        let mut bad_signature = actors.initial();
        bad_signature.state.name.push_str(" tampered");
        assert!(accept_group_state_v2(&conn, &bad_signature).is_err());
        assert_eq!(stored_raw(&conn), None, "签名无效的候选不得写入");

        let duplicate = actors.owner_signed(|state| {
            state.members.push(OWNER.to_string());
        });
        assert!(accept_group_state_v2(&conn, &duplicate).is_err());
        assert_eq!(stored_raw(&conn), None, "名册无效的候选不得写入");

        let missing_attestation = actors.owner_signed(|state| {
            state.v2_members.retain(|a| a.device_id != MEMBER);
        });
        assert!(accept_group_state_v2(&conn, &missing_attestation).is_err());
        assert_eq!(stored_raw(&conn), None, "缺成员证明的候选不得写入");
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(None));
    }

    #[test]
    fn later_state_with_higher_version_is_accepted_and_stored() {
        let actors = GroupActors::generate();
        let conn = conn_with_legacy_group(&actors);
        let initial = actors.initial();
        accept_group_state_v2(&conn, &initial).expect("初始状态 bootstrap");

        let newcomer = Identity::generate();
        let next = actors.owner_signed(|state| {
            state.state_version = 4;
            state.key_epoch = 3;
            state.name = "Engineering v2".to_string();
            state.members.push(NEWCOMER.to_string());
            state
                .v2_members
                .push(sign_member_v2(&newcomer, NEWCOMER, MEMBER_V2_VERSION, 1));
            state.key_wraps.push(GroupKeyWrapV2 {
                member_id: NEWCOMER.to_string(),
                sealed_key: "wrap-newcomer".to_string(),
            });
            state.clock += 1;
        });

        assert_eq!(accept_group_state_v2(&conn, &next), Ok(()));
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(Some(next.clone())));
        assert_eq!(
            stored_raw(&conn),
            Some(serde_json::to_string(&next).unwrap())
        );
    }

    #[test]
    fn later_state_rejects_equal_or_lower_version_without_changing_store() {
        let actors = GroupActors::generate();
        let conn = conn_with_legacy_group(&actors);
        let initial = actors.initial();
        accept_group_state_v2(&conn, &initial).expect("初始状态 bootstrap");
        let initial_raw = stored_raw(&conn);

        let equal_version = actors.owner_signed(|state| {
            state.name = "same version".to_string();
        });
        let err = accept_group_state_v2(&conn, &equal_version).unwrap_err();
        assert!(
            err.contains("state version"),
            "错误应说明版本必须严格递增: {err}"
        );
        assert_eq!(stored_raw(&conn), initial_raw, "拒绝后原存储不得改变");
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(Some(initial.clone())));

        let lower_version = actors.owner_signed(|state| {
            state.state_version = 2;
            state.name = "lower version".to_string();
        });
        let err = accept_group_state_v2(&conn, &lower_version).unwrap_err();
        assert!(
            err.contains("state version"),
            "错误应说明版本必须严格递增: {err}"
        );
        assert_eq!(stored_raw(&conn), initial_raw, "拒绝后原存储不得改变");

        let higher = actors.owner_signed(|state| {
            state.state_version = 4;
            state.name = "higher".to_string();
        });
        assert_eq!(accept_group_state_v2(&conn, &higher), Ok(()));
        let higher_raw = stored_raw(&conn);

        // 旧状态重放 / 与当前相同版本的候选都必须拒绝，且不能覆盖已存储的高版本。
        let equal_to_stored = actors.owner_signed(|state| {
            state.state_version = 4;
            state.name = "other at same version".to_string();
        });
        for (label, stale) in [
            ("replayed initial", initial.clone()),
            ("equal to stored", equal_to_stored),
        ] {
            let err = accept_group_state_v2(&conn, &stale).unwrap_err();
            assert!(
                err.contains("state version"),
                "{label}: 应因版本被拒: {err}"
            );
            assert_eq!(
                stored_raw(&conn),
                higher_raw,
                "{label}: 拒绝后高版本状态不得被改写"
            );
            assert_eq!(get_group_state_v2(&conn, GROUP), Ok(Some(higher.clone())));
        }
    }

    #[test]
    fn later_state_rejects_lower_key_epoch_without_changing_store() {
        let actors = GroupActors::generate();
        let conn = conn_with_legacy_group(&actors);
        let initial = actors.initial();
        accept_group_state_v2(&conn, &initial).expect("初始状态 bootstrap");

        let lower_epoch = actors.owner_signed(|state| {
            state.state_version = 4;
            state.key_epoch = 1; // 本地是 2
        });
        let err = accept_group_state_v2(&conn, &lower_epoch).unwrap_err();
        assert!(
            err.contains("key epoch"),
            "错误应说明 key_epoch 不得回退: {err}"
        );
        assert_eq!(
            stored_raw(&conn),
            Some(serde_json::to_string(&initial).unwrap())
        );
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(Some(initial)));

        // 同 epoch + 更高 state_version 是允许的（只有 key_epoch 不许回退）。
        let same_epoch = actors.owner_signed(|state| {
            state.state_version = 4;
            state.key_epoch = 2;
            state.name = "same epoch".to_string();
        });
        assert_eq!(accept_group_state_v2(&conn, &same_epoch), Ok(()));
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(Some(same_epoch)));
    }

    #[test]
    fn later_state_rejects_non_creator_signer_without_changing_store() {
        let actors = GroupActors::generate();
        let conn = conn_with_legacy_group(&actors);
        let initial = actors.initial();
        accept_group_state_v2(&conn, &initial).expect("初始状态 bootstrap");
        let initial_raw = stored_raw(&conn);

        // 管理员用自己的身份签发（issuer 也是管理员）。
        let admin_signed = actors.signed_by(&actors.admin_a, ADMIN_A, |state| {
            state.state_version = 4;
            state.name = "admin takeover".to_string();
        });
        let err = accept_group_state_v2(&conn, &admin_signed).unwrap_err();
        assert!(
            err.contains("local creator"),
            "错误应说明签发者不是当前群主: {err}"
        );
        assert_eq!(stored_raw(&conn), initial_raw, "拒绝后原存储不得改变");
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(Some(initial.clone())));

        // 管理员用自己的密钥签名，却把 issuer 字段伪造成群主 id：密码学校验过得去，
        // 但 issuer_ed25519 必须与本地 creator 的公钥一致这一关会拦下。
        let spoofed = actors.signed_by(&actors.admin_a, OWNER, |state| {
            state.state_version = 4;
            state.name = "spoofed issuer".to_string();
        });
        let err = accept_group_state_v2(&conn, &spoofed).unwrap_err();
        assert!(
            err.contains("issuer key"),
            "错误应说明签发密钥不属于当前群主: {err}"
        );
        assert_eq!(stored_raw(&conn), initial_raw, "拒绝后原存储不得改变");
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(Some(initial)));
    }

    #[test]
    fn transfer_state_accepts_old_creator_signature_then_requires_new_creator() {
        let actors = GroupActors::generate();
        let conn = conn_with_legacy_group(&actors);
        let initial = actors.initial();
        accept_group_state_v2(&conn, &initial).expect("初始状态 bootstrap");

        // 转让由旧群主签发；读取与接受都不得要求 issuer == state.creator。
        let transfer = actors.owner_signed(|state| {
            state.state_version = 4;
            state.creator = ADMIN_A.to_string();
            state.admins = vec![ADMIN_B.to_string()];
        });
        assert_eq!(accept_group_state_v2(&conn, &transfer), Ok(()));
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(Some(transfer.clone())));
        let transfer_raw = stored_raw(&conn);

        // 旧群主已不是 creator，不能再签发下一状态。
        let old_creator_next = actors.owner_signed(|state| {
            state.state_version = 5;
            state.creator = ADMIN_A.to_string();
            state.admins = vec![ADMIN_B.to_string()];
            state.name = "old owner tries".to_string();
        });
        let err = accept_group_state_v2(&conn, &old_creator_next).unwrap_err();
        assert!(err.contains("local creator"), "旧群主不得再签发: {err}");
        assert_eq!(stored_raw(&conn), transfer_raw, "拒绝后原存储不得改变");

        // 新群主（原管理员）签发下一状态应被接受。
        let new_creator_next = actors.signed_by(&actors.admin_a, ADMIN_A, |state| {
            state.state_version = 5;
            state.creator = ADMIN_A.to_string();
            state.admins = vec![ADMIN_B.to_string()];
            state.name = "new owner".to_string();
        });
        assert_eq!(accept_group_state_v2(&conn, &new_creator_next), Ok(()));
        assert_eq!(get_group_state_v2(&conn, GROUP), Ok(Some(new_creator_next)));
    }

    #[test]
    fn accept_does_not_treat_corrupt_or_invalid_stored_state_as_bootstrap() {
        let actors = GroupActors::generate();
        let candidate = actors.initial();
        let key = format!("gsv2:{GROUP}");

        let mut bad_sig = actors.initial();
        bad_sig.state.name.push_str(" tampered");
        let bad_roster = actors.owner_signed(|state| {
            state.members.push(OWNER.to_string());
        });
        let corrupt_values = [
            ("malformed json", "{not-json".to_string()),
            ("wrong shape", "{}".to_string()),
            ("null", "null".to_string()),
            (
                "invalid signature",
                serde_json::to_string(&bad_sig).unwrap(),
            ),
            (
                "invalid roster",
                serde_json::to_string(&bad_roster).unwrap(),
            ),
        ];

        for (label, raw) in corrupt_values {
            let conn = conn_with_legacy_group(&actors);
            set_setting(&conn, &key, &raw).unwrap();
            let err = accept_group_state_v2(&conn, &candidate).unwrap_err();
            assert!(!err.is_empty(), "{label}: 应返回可读错误");
            assert_eq!(
                stored_raw(&conn),
                Some(raw),
                "{label}: 损坏的本地状态不得被当作缺失，也不得被候选覆盖"
            );
            assert!(
                get_group_state_v2(&conn, GROUP).is_err(),
                "{label}: 严格读取必须继续报错（不能回落成 None）"
            );
        }
    }

    #[test]
    fn db_errors_propagate_instead_of_becoming_bootstrap_or_noop() {
        let actors = GroupActors::generate();
        let candidate = actors.initial();

        // settings 读失败：accept 必须报错，不能因为读不出本地状态就去做 legacy bootstrap。
        let conn = conn_with_legacy_group(&actors);
        conn.execute_batch("DROP TABLE settings").unwrap();
        assert!(accept_group_state_v2(&conn, &candidate).is_err());
        assert!(get_group_state_v2(&conn, GROUP).is_err());

        // legacy 群读取失败：同样必须报错（不能当成「没有 legacy 群」再静默成功）。
        let conn = conn_with_legacy_group(&actors);
        conn.execute_batch("DROP TABLE groups").unwrap();
        let err = accept_group_state_v2(&conn, &candidate).unwrap_err();
        assert!(
            err.contains("failed to read legacy group"),
            "错误应暴露读库失败: {err}"
        );
        assert_eq!(
            stored_raw(&conn),
            None,
            "bootstrap 读取 legacy 失败时不得写入任何状态"
        );
    }

    // ---- 被移除者的签名状态接收路径（设计 §6.5） ----

    /// 真实处于 v2 且已安装群钥的发送方：剩余成员都能给出 v2 自证与好友公钥。
    fn seed_online_sender(conn: &Connection, actors: &GroupActors) {
        use base64::{engine::general_purpose::STANDARD, Engine};
        seed_legacy_group(conn);
        remember_members(conn, actors);
        set_setting(conn, &format!("gk:{GROUP}"), &STANDARD.encode([1u8; 32])).unwrap();
        // 群主转让后原群主变成对端：`prepare_owner_group_state_v2` 需要它的 X25519 公钥封装新钥。
        super::add_friend(conn, OWNER, OWNER, None).unwrap();
        super::update_friend_pubkeys(
            conn,
            OWNER,
            Some(&actors.owner.x25519_public_b64()),
            Some(&actors.owner.ed25519_public_b64()),
        )
        .unwrap();
        for (id, identity) in [
            (ADMIN_A, &actors.admin_a),
            (ADMIN_B, &actors.admin_b),
            (MEMBER, &actors.member),
        ] {
            super::add_friend(conn, id, id, None).unwrap();
            super::update_friend_pubkeys(
                conn,
                id,
                Some(&identity.x25519_public_b64()),
                Some(&identity.ed25519_public_b64()),
            )
            .unwrap();
        }
    }

    fn sender_with_online_key(actors: &GroupActors) -> Connection {
        let sender = mem_with_schema();
        seed_online_sender(&sender, actors);
        sender
    }

    /// 发送方准备初始 v1 状态；模拟群主移除 MEMBER 并换钥后的 v2 移除状态（不含 MEMBER 的封装）。
    fn owner_removal_state(actors: &GroupActors) -> (GroupStateEnvelopeV2, GroupStateEnvelopeV2) {
        let sender = sender_with_online_key(actors);
        let first = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        assert_eq!(first.state.state_version, 1);
        assert!(first.state.members.iter().any(|m| m == MEMBER));
        let tx = sender.unchecked_transaction().unwrap();
        super::remove_group_member(&tx, GROUP, MEMBER).unwrap();
        let _ = crate::commands::rotate_group_key_for_remaining(&tx, GROUP).unwrap();
        tx.commit().unwrap();
        let removed = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        assert_eq!(removed.state.state_version, first.state.state_version + 1);
        assert_eq!(removed.state.key_epoch, first.state.key_epoch + 1);
        assert!(!removed.state.members.iter().any(|m| m == MEMBER));
        assert!(
            removed
                .state
                .key_wraps
                .iter()
                .all(|w| w.member_id != MEMBER),
            "移除状态不得再给被移除者任何密钥封装"
        );
        (first, removed)
    }

    /// 把初始状态真实安装到接收端，并断言本地群钥已安装。
    fn anchored_receiver(actors: &GroupActors, first: &GroupStateEnvelopeV2) -> Connection {
        let receiver = conn_with_legacy_group(actors);
        let installed = std::cell::Cell::new(None);
        assert_eq!(
            super::apply_direct_group_state_v2(
                &receiver,
                first,
                &[],
                None,
                MEMBER,
                &actors.member,
                |key| installed.set(Some(key)),
            ),
            Ok(true)
        );
        assert_eq!(installed.get(), Some([1u8; 32]));
        receiver
    }

    #[test]
    fn signed_removal_state_deletes_ghost_group_and_keeps_replay_markers() {
        let actors = GroupActors::generate();
        let (first, removed) = owner_removal_state(&actors);
        // review 第 4 条：已验证的移除状态版本 9 必须成为防重放下限（≥9，含 state_version 而非 key_epoch）。
        let mut escalated = removed.state.clone();
        escalated.state_version = 9;
        let removed = sign_group_state(&actors.owner, OWNER, escalated);
        let receiver = anchored_receiver(&actors, &first);
        let epoch_before = super::group_key_epoch(&receiver, GROUP).unwrap();
        assert_eq!(epoch_before, first.state.key_epoch);

        assert_eq!(
            super::apply_direct_group_state_v2_removal(&receiver, &removed, &[], MEMBER),
            Ok(true)
        );
        assert!(
            get_group_checked(&receiver, GROUP).unwrap().is_none(),
            "移除后本地群行必须删除"
        );
        assert_eq!(
            get_group_state_v2(&receiver, GROUP),
            Ok(None),
            "锚点必须随 delete_group 清掉"
        );
        assert_eq!(
            get_setting(&receiver, &format!("gk:{GROUP}")),
            None,
            "旧群钥设置必须清掉"
        );
        assert_eq!(
            get_setting(&receiver, &format!("gk-left:{GROUP}")),
            Some(OWNER.to_string()),
            "保留既有退群/移除标记 gk-left"
        );
        assert_eq!(
            get_setting(&receiver, &format!("gsv2-floor:{GROUP}")),
            Some("9".to_string()),
            "已验证的移除状态版本 9 必须进入防重放下限（不是沿用旧锚点版本，也不是只用 key_epoch）"
        );
        assert_eq!(
            get_setting(&receiver, &format!("gk-epoch:{GROUP}")),
            Some(epoch_before.to_string()),
            "移除路径不得安装候选的新 epoch/新群钥"
        );
        assert_eq!(
            get_setting(&receiver, &format!("gk:{GROUP}")),
            None,
            "候选里发给剩余成员的新密钥封装不得被本机安装"
        );
        let member_rows: i64 = receiver
            .query_row(
                "SELECT COUNT(*) FROM group_members WHERE group_id=?1",
                [GROUP],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(member_rows, 0, "成员关系必须随群删除");
        // 同一移除状态重放：锚点/群行都已不在 ⇒ 拒绝，不能再“接受”一次或复活群。
        assert!(super::apply_direct_group_state_v2_removal(&receiver, &removed, &[], MEMBER).is_err());
        assert!(get_group_checked(&receiver, GROUP).unwrap().is_none());
    }

    #[test]
    fn removal_state_rejects_stale_non_owner_tampered_or_anchorless_frames_without_deleting_group() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let actors = GroupActors::generate();
        let (first, removed) = owner_removal_state(&actors);
        let receiver = anchored_receiver(&actors, &first);
        let group_before = get_group_checked(&receiver, GROUP).unwrap().unwrap();
        let raw_before = stored_raw(&receiver);

        let assert_rejected =
            |candidate: &GroupStateEnvelopeV2,
             transfers: &[GroupStateEnvelopeV2],
             label: &str|
             -> String {
                let got = super::apply_direct_group_state_v2_removal(
                    &receiver, candidate, transfers, MEMBER,
                );
                assert!(got.is_err(), "{label}: 必须拒绝，实际 {got:?}");
                let group = get_group_checked(&receiver, GROUP)
                    .unwrap()
                    .expect("拒绝后本地群必须保留");
                assert_eq!(group.members, group_before.members, "{label}: 成员表不得改变");
                assert_eq!(
                    stored_raw(&receiver),
                    raw_before,
                    "{label}: 本地锚点不得被覆盖"
                );
                got.unwrap_err()
            };

        // 同版本 / 更低版本（owner 签名、确实不含本机）——必须严格递增。
        for (label, version) in [
            ("equal", first.state.state_version),
            ("lower", first.state.state_version - 1),
        ] {
            let mut stale = removed.state.clone();
            stale.state_version = version;
            let stale = sign_group_state(&actors.owner, OWNER, stale);
            assert!(
                assert_rejected(&stale, &[], label).contains("state version"),
                "{label}: 应因版本未严格递增被拒"
            );
        }
        // 非群主签发（管理员自己的身份）。
        let admin_signed = sign_group_state(&actors.admin_a, ADMIN_A, removed.state.clone());
        assert!(
            assert_rejected(&admin_signed, &[], "non-owner issuer").contains("issuer"),
            "非群主签发必须因 issuer 被拒"
        );
        // 伪装 issuer = 群主 id，但用管理员的钥匙签名。
        let spoofed = sign_group_state(&actors.admin_a, OWNER, removed.state.clone());
        assert!(
            assert_rejected(&spoofed, &[], "spoofed issuer key").contains("issuer key"),
            "issuer_ed25519 必须与本地群主自证公钥一致"
        );
        // 有效签名后篡改字段。
        let mut tampered = removed.clone();
        tampered.state.name.push_str(" tampered");
        assert!(
            assert_rejected(&tampered, &[], "tampered signature").contains("signature"),
            "被篡改的候选必须验签失败"
        );
        // 仍是成员（含本机）的更高版本状态不得走移除分支。
        let mut still_me = first.state.clone();
        still_me.state_version = first.state.state_version + 1;
        let still_me = sign_group_state(&actors.owner, OWNER, still_me);
        assert!(
            assert_rejected(&still_me, &[], "still contains me")
                .contains("still includes local member"),
            "仍包含本机的状态必须留给普通接受路径，不能走移除删除"
        );

        // 首次联系式移除：本地没有 gsv2 锚点，且签发者不是本地 legacy 群行绑定的
        // creator（这里把可信 creator 改成了 ADMIN_A），仍必须拒绝。
        let anchorless = conn_with_legacy_group(&actors);
        super::set_group_creator(&anchorless, GROUP, ADMIN_A).unwrap();
        let err = super::apply_direct_group_state_v2_removal(&anchorless, &removed, &[], MEMBER)
            .expect_err("无锚点时签发者不匹配本地 legacy creator 必须拒绝");
        assert!(
            err.contains("anchorless removal issuer is not the local legacy creator"),
            "错误应说明无锚点移除只认本地 legacy creator: {err}"
        );
        let group = get_group_checked(&anchorless, GROUP)
            .unwrap()
            .expect("拒绝后群必须保留");
        assert_eq!(group.members, group_before.members);
        assert_eq!(stored_raw(&anchorless), None);

        // 有锚点但本地群行已不存在：拒绝，不把移除状态落成新锚点。
        let no_group = anchored_receiver(&actors, &first);
        no_group
            .execute("DELETE FROM groups WHERE id = ?1", [GROUP])
            .unwrap();
        let err = super::apply_direct_group_state_v2_removal(&no_group, &removed, &[], MEMBER)
            .expect_err("缺本地群行必须拒绝");
        assert!(
            err.contains("missing local group"),
            "错误应说明缺本地群: {err}"
        );
        assert_eq!(get_group_state_v2(&no_group, GROUP), Ok(Some(first.clone())));
        assert_eq!(
            get_setting(&no_group, &format!("gk:{GROUP}")),
            Some(STANDARD.encode([1u8; 32]))
        );
    }

    /// 2026-12-28 审查：升级后尚未接受任何 gsv2 锚点、只留 legacy 群行的成员离线被移除，
    /// 新客户端能验证 owner 直连签名状态却因为“缺锚点”永远不删群。只允许本地 legacy
    /// creator 本人签名的移除直连（不安装任何新钥/新锚点），仍不改变首次 bootstrap 的
    /// 拒绝；接受后写入防重放下限。老客户端离线重连时另走持久化旧移除通知。
    #[test]
    fn anchorless_legacy_member_accepts_owner_signed_self_removal_and_records_floor() {
        let actors = GroupActors::generate();
        let (first, removed) = owner_removal_state(&actors);
        let receiver = conn_with_legacy_group(&actors);
        let group_before = get_group_checked(&receiver, GROUP).unwrap().unwrap();
        assert_eq!(group_before.creator, OWNER);
        assert_eq!(get_group_state_v2(&receiver, GROUP), Ok(None));
        assert_eq!(
            super::apply_direct_group_state_v2_removal(&receiver, &removed, &[], MEMBER),
            Ok(true)
        );
        assert!(
            get_group_checked(&receiver, GROUP).unwrap().is_none(),
            "owner 直连签名移除必须删除无锚点成员的本地群"
        );
        assert_eq!(get_group_state_v2(&receiver, GROUP), Ok(None));
        assert_eq!(
            get_setting(&receiver, &format!("gk:{GROUP}")),
            None,
            "移除路径不得安装候选里的新群钥"
        );
        assert_eq!(
            get_setting(&receiver, &format!("gsv2-floor:{GROUP}")),
            Some(removed.state.state_version.to_string()),
            "无锚点接受也必须写入防重放下限"
        );
        assert_eq!(
            get_setting(&receiver, &format!("gk-left:{GROUP}")),
            Some(OWNER.to_string())
        );
        // 旧正常 bootstrap 仍不能被同一条状态冒充；移除后重放同一状态也必须拒绝。
        assert!(super::apply_direct_group_state_v2_removal(&receiver, &removed, &[], MEMBER).is_err());
        let direct = conn_with_legacy_group(&actors);
        assert_eq!(
            super::apply_direct_group_state_v2(
                &direct,
                &first,
                &[],
                None,
                MEMBER,
                &actors.member,
                |_| {},
            ),
            Ok(true),
            "群主直连的首次 bootstrap 必须保留"
        );
    }

    #[test]
    fn legacy_removal_preserves_reinvited_members_and_pinned_owners() {
        let actors = GroupActors::generate();
        let (_, old) = owner_removal_state(&actors);
        let receiver = conn_with_legacy_group(&actors);
        let seen = format!("gk-seen:{}:{GROUP}{OWNER}", GROUP.len());
        set_setting(&receiver, &seen, "1").unwrap();
        assert!(super::apply_direct_group_state_v2_removal(&receiver, &old, &[], MEMBER)
            .unwrap_err().contains("predates current invitation"));
        assert!(get_group_checked(&receiver, GROUP).unwrap().is_some());

        let receiver = conn_with_legacy_group(&actors);
        super::add_friend(&receiver, OWNER, OWNER, None).unwrap();
        super::update_friend_pubkeys(&receiver, OWNER, None, Some(&actors.owner.ed25519_public_b64())).unwrap();
        let other = GroupActors::generate();
        let (_, changed) = owner_removal_state(&other);
        assert!(super::apply_direct_group_state_v2_removal(&receiver, &changed, &[], MEMBER)
            .unwrap_err().contains("identity changed"));
        assert!(get_group_checked(&receiver, GROUP).unwrap().is_some());
    }

    #[test]
    fn removal_state_accepts_only_a_continuous_owner_transfer_chain() {
        let actors = GroupActors::generate();
        let sender = sender_with_online_key(&actors);
        let first = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        let receiver = anchored_receiver(&actors, &first);
        let tx = sender.unchecked_transaction().unwrap();
        super::sign_group_transfer_v2(&tx, GROUP, OWNER, &actors.owner, ADMIN_A).unwrap();
        super::set_group_creator(&tx, GROUP, ADMIN_A).unwrap();
        tx.commit().unwrap();
        let tx = sender.unchecked_transaction().unwrap();
        super::remove_group_member(&tx, GROUP, MEMBER).unwrap();
        let _ = crate::commands::rotate_group_key_for_remaining(&tx, GROUP).unwrap();
        tx.commit().unwrap();
        let latest =
            super::prepare_owner_group_state_v2(&sender, GROUP, ADMIN_A, &actors.admin_a)
                .unwrap()
                .unwrap()
                .0;
        assert_eq!(latest.issuer, ADMIN_A);
        assert_eq!(latest.state.creator, ADMIN_A);
        assert!(!latest.state.members.iter().any(|m| m == MEMBER));
        let transfers = super::group_transfers_v2(&sender, GROUP).unwrap();
        assert_eq!(transfers.len(), 1);
        assert_eq!(transfers[0].issuer, OWNER);
        assert_eq!(transfers[0].state.creator, ADMIN_A);

        // 没有转让链：旧锚点仍认 OWNER，新群主签的移除状态要被拒。
        let err = super::apply_direct_group_state_v2_removal(&receiver, &latest, &[], MEMBER)
            .expect_err("缺转让链时旧锚点不能接受新群主的移除状态");
        assert!(
            err.contains("local creator"),
            "错误应说明签发者不是本地锚点群主: {err}"
        );
        assert!(get_group_checked(&receiver, GROUP).unwrap().is_some());

        // 篡改链上一步必须整笔拒绝。
        let mut bad_chain = transfers.clone();
        bad_chain[0].state.name = "tampered".into();
        assert!(
            super::apply_direct_group_state_v2_removal(&receiver, &latest, &bad_chain, MEMBER)
                .is_err()
        );
        assert!(get_group_checked(&receiver, GROUP).unwrap().is_some());

        // 连续转让链 + 新群主签发的移除状态：接受并删除本地群。
        assert_eq!(
            super::apply_direct_group_state_v2_removal(&receiver, &latest, &transfers, MEMBER),
            Ok(true)
        );
        assert!(get_group_checked(&receiver, GROUP).unwrap().is_none());
        assert_eq!(get_group_state_v2(&receiver, GROUP), Ok(None));
        assert_eq!(
            get_setting(&receiver, &format!("gsv2-floor:{GROUP}")),
            Some(latest.state.state_version.to_string()),
            "迁移链上的最新移除状态版本必须成为防重放下限"
        );
    }

    #[test]
    fn pending_removal_notices_are_peer_scoped_serialized_and_clear_after_success() {
        let conn = mem_with_schema();
        assert_eq!(
            super::pending_removal_state_groups(&conn, "peer-a"),
            Ok(Vec::<String>::new())
        );
        super::mark_pending_removal_state(&conn, "peer-a", "g1").unwrap();
        super::mark_pending_removal_state(&conn, "peer-a", "g2").unwrap();
        super::mark_pending_removal_state(&conn, "peer-a", "g1").unwrap();
        assert_eq!(
            super::pending_removal_state_groups(&conn, "peer-a"),
            Ok(vec!["g1".to_string(), "g2".to_string()])
        );
        assert_eq!(
            super::pending_removal_state_groups(&conn, "peer-b"),
            Ok(Vec::new())
        );
        assert_eq!(
            get_setting(&conn, "gsv2-left-pending:peer-a"),
            Some("[\"g1\",\"g2\"]".to_string())
        );
        // 只清指定群；同 peer 的其他群与别的 peer 不受影响。
        super::mark_pending_removal_state(&conn, "peer-b", "g2").unwrap();
        super::clear_pending_removal_state(&conn, "peer-a", "g1").unwrap();
        assert_eq!(
            super::pending_removal_state_groups(&conn, "peer-a"),
            Ok(vec!["g2".to_string()])
        );
        assert_eq!(
            super::pending_removal_state_groups(&conn, "peer-b"),
            Ok(vec!["g2".to_string()])
        );
        super::clear_pending_removal_state(&conn, "peer-a", "g2").unwrap();
        assert_eq!(get_setting(&conn, "gsv2-left-pending:peer-a"), None);
        // 坏 JSON 必须报错，不能折成空列表后被下一次 mark 覆盖掉。
        set_setting(&conn, "gsv2-left-pending:peer-c", "{not-json").unwrap();
        assert!(super::pending_removal_state_groups(&conn, "peer-c").is_err());
        assert!(super::mark_pending_removal_state(&conn, "peer-c", "g1").is_err());
        assert_eq!(
            get_setting(&conn, "gsv2-left-pending:peer-c"),
            Some("{not-json".to_string())
        );
    }

    fn temp_removal_db_path() -> std::path::PathBuf {
        let n = NEXT_REMOVAL_DB.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "gosslan-removal-tx-{}-{}.db",
            std::process::id(),
            n
        ))
    }

    fn remove_removal_db_files(path: &std::path::Path) {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut file = path.as_os_str().to_os_string();
            file.push(suffix);
            let _ = std::fs::remove_file(std::path::PathBuf::from(file));
        }
    }

    /// 审计发现 #2（崩溃边界）：`gsv2-left-pending:{peer}` 必须与成员移除/换钥在同一事务
    /// 提交，不能在事务提交后才由发送 helper 补写。这里真实落盘一个文件库，跑生产事务助手
    /// 后**不发布新状态、不发任何通知**（模拟提交后立刻被杀），重开库验证：
    /// - 成员已移除、群钥已轮换，且 pending 已持久化（与同 peer 其他群的 pending 合并）；
    /// - 旧共享群枚举已找不到被移除者，Hello 重投只能靠持久化 pending 定向补发；
    /// - 崩溃前 gsv2 仍是含被移除者的旧状态；重试时先补签发布，再把移除状态投给接收端；
    /// - 移除状态被真实验收（删群 + 版本下限），重放被拒；投递成功本身不清 pending，
    ///   只有模拟确认失效后才清掉该群登记，且同 peer 其他群不受影响。
    #[test]
    fn removal_transaction_persists_pending_intent_across_reopen_and_replays_after_retry() {
        let actors = GroupActors::generate();
        let path = temp_removal_db_path();
        remove_removal_db_files(&path);
        let first = {
            let owner = Connection::open(&path).expect("建库");
            owner.execute_batch(SCHEMA).expect("建表");
            seed_online_sender(&owner, &actors);
            // 同 peer 已有另一个群的 pending：事务里的登记必须合并，不能整份覆盖。
            super::mark_pending_removal_state(&owner, MEMBER, "other-group").unwrap();
            let first = super::prepare_owner_group_state_v2(&owner, GROUP, OWNER, &actors.owner)
                .unwrap()
                .unwrap()
                .0;
            assert_eq!(first.state.state_version, 1);
            assert!(first.state.members.iter().any(|m| m == MEMBER));

            let tx = owner.unchecked_transaction().unwrap();
            let (remaining, rotated_key) =
                crate::commands::remove_member_and_mark_removal_pending_in_tx(&tx, GROUP, MEMBER)
                    .expect("移人事务（含 pending 落盘）应成功");
            assert!(
                !remaining.iter().any(|m| m == MEMBER),
                "事务返回的剩余成员不得再包含被移除者"
            );
            assert_ne!(rotated_key, [1u8; 32], "移人事务必须真的轮换群钥");
            tx.commit().unwrap();
            // 模拟提交后、发布新状态和移除通知之前进程被杀：直接关连接，不执行任何发送。
            drop(owner);
            first
        };

        let owner = Connection::open(&path).expect("重开库");
        let group = get_group_checked(&owner, GROUP).unwrap().unwrap();
        assert!(
            !group.members.iter().any(|m| m == MEMBER),
            "重开后成员移除必须已提交"
        );
        assert_eq!(
            super::pending_removal_state_groups(&owner, MEMBER),
            Ok(vec!["other-group".to_string(), GROUP.to_string()]),
            "pending 必须已在移人事务内落盘并合并同 peer 的其他群"
        );
        assert!(
            get_setting(&owner, &format!("gsv2-left-pending:{MEMBER}"))
                .is_some_and(|raw| raw.contains(GROUP)),
            "持久化 settings 键 gsv2-left-pending:{{peer}} 必须命中本群"
        );
        assert_eq!(
            super::shared_group_ids_v2(&owner, OWNER, MEMBER),
            Ok(Vec::<String>::new()),
            "被移除者已不在共享群枚举里：Hello 重投只能靠持久化 pending 找到目标"
        );
        let stale = get_group_state_v2(&owner, GROUP).unwrap().unwrap();
        assert_eq!(
            stale.state.state_version, first.state.state_version,
            "崩溃点在发布之前时，落库的 gsv2 仍是旧版本"
        );
        assert!(
            stale.state.members.iter().any(|m| m == MEMBER),
            "旧状态仍包含被移除者，不能直接当移除通知发给他"
        );

        // 模拟 Hello 重投时先补齐发布（即 flush 里的 publish_group_state_v2 落库步）：
        // 按当前群行补签下一版，名册与密钥封装都不再含被移除者。
        let (removed, changed) =
            super::prepare_owner_group_state_v2(&owner, GROUP, OWNER, &actors.owner)
                .unwrap()
                .expect("补齐发布必须能签出最新移除状态");
        assert!(changed);
        assert_eq!(removed.state.state_version, stale.state.state_version + 1);
        assert!(!removed.state.members.iter().any(|m| m == MEMBER));
        assert!(
            removed
                .state
                .key_wraps
                .iter()
                .all(|w| w.member_id != MEMBER),
            "移除状态不得再给被移除者任何密钥封装"
        );
        assert_eq!(
            super::pending_removal_state_groups(&owner, MEMBER),
            Ok(vec!["other-group".to_string(), GROUP.to_string()]),
            "发布/投递成功不是失效证据（无回执），pending 必须保留到确认失效"
        );

        // 模拟定向发送到被移除者：接收端走真实签名移除入口，删本地群并记版本下限。
        let receiver = anchored_receiver(&actors, &first);
        assert_eq!(
            super::apply_direct_group_state_v2_removal(&receiver, &removed, &[], MEMBER),
            Ok(true),
            "被移除者必须能验收这份移除状态并清理幽灵群"
        );
        assert!(get_group_checked(&receiver, GROUP).unwrap().is_none());
        assert_eq!(
            get_setting(&receiver, &format!("gsv2-floor:{GROUP}")),
            Some(removed.state.state_version.to_string()),
            "已验证的移除状态版本必须进入防重放下限"
        );
        assert!(
            super::apply_direct_group_state_v2_removal(&receiver, &removed, &[], MEMBER).is_err(),
            "同一移除状态重放必须被拒，不能再次接受或复活幽灵群"
        );

        // 发送成功也不清 pending；只有确认失效（rejoined / group gone / issuer changed）后，
        // 发送 helper 才会调用 clear_pending_removal_state 清掉该群，同 peer 其他群保留。
        assert_eq!(
            super::pending_removal_state_groups(&owner, MEMBER),
            Ok(vec!["other-group".to_string(), GROUP.to_string()])
        );
        super::clear_pending_removal_state(&owner, MEMBER, GROUP).unwrap();
        assert_eq!(
            super::pending_removal_state_groups(&owner, MEMBER),
            Ok(vec!["other-group".to_string()]),
            "清除必须只针对确认失效的那个群"
        );
        super::clear_pending_removal_state(&owner, MEMBER, "other-group").unwrap();
        assert_eq!(
            get_setting(&owner, &format!("gsv2-left-pending:{MEMBER}")),
            None,
            "最后一个群清除后 settings 键必须消失"
        );
        drop(owner);
        remove_removal_db_files(&path);
    }

    /// pending 落盘失败必须回滚同一事务里的成员移除/群钥轮换/新群状态，不能留下
    /// 「成员已移除但无持久化移除意图」的半状态。用 SQLite 触发器只让 `gsv2-left-pending:*`
    /// 写入失败，证明失败点正是 pending 落盘且失败可重试（不依赖其它写入先失败）。
    #[test]
    fn pending_removal_write_failure_rolls_back_member_removal_and_rotation() {
        let actors = GroupActors::generate();
        let owner = sender_with_online_key(&actors);
        let first = super::prepare_owner_group_state_v2(&owner, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        let members_before = get_group_checked(&owner, GROUP).unwrap().unwrap().members;
        let key_before = get_setting(&owner, &format!("gk:{GROUP}"));
        let epoch_before = get_setting(&owner, &format!("gk-epoch:{GROUP}"));
        let state_before = stored_raw(&owner);
        assert!(members_before.iter().any(|m| m == MEMBER));
        assert_eq!(super::pending_removal_state_groups(&owner, MEMBER), Ok(Vec::new()));

        owner
            .execute_batch(
                "CREATE TRIGGER fail_left_pending_insert BEFORE INSERT ON settings
                 WHEN NEW.key LIKE 'gsv2-left-pending:%'
                 BEGIN SELECT RAISE(ABORT, 'simulated pending write failure'); END;
                 CREATE TRIGGER fail_left_pending_update BEFORE UPDATE ON settings
                 WHEN OLD.key LIKE 'gsv2-left-pending:%'
                 BEGIN SELECT RAISE(ABORT, 'simulated pending write failure'); END;",
            )
            .expect("创建只拦截 pending 写入的故障触发器");

        let tx = owner.unchecked_transaction().unwrap();
        let err = crate::commands::remove_member_and_mark_removal_pending_in_tx(&tx, GROUP, MEMBER)
            .expect_err("pending 写失败必须让整个移人事务失败");
        assert!(
            err.contains("simulated pending write failure"),
            "失败必须来自 pending 写入，而不是更早的成员移除/换钥：{err}"
        );
        drop(tx); // 回滚整个事务

        assert_eq!(
            get_group_checked(&owner, GROUP).unwrap().unwrap().members,
            members_before,
            "pending 写失败后成员移除必须整体回滚"
        );
        assert_eq!(
            get_setting(&owner, &format!("gk:{GROUP}")),
            key_before,
            "pending 写失败后群钥轮换必须整体回滚"
        );
        assert_eq!(
            get_setting(&owner, &format!("gk-epoch:{GROUP}")),
            epoch_before,
            "pending 写失败后群钥 epoch 不得推进"
        );
        assert_eq!(
            stored_raw(&owner),
            state_before,
            "pending 写失败后签名状态不得改变"
        );
        assert_eq!(
            get_group_state_v2(&owner, GROUP),
            Ok(Some(first)),
            "pending 写失败后已验证的签名状态对象不得改变"
        );
        assert_eq!(
            super::pending_removal_state_groups(&owner, MEMBER),
            Ok(Vec::new()),
            "失败的 pending 写入不得留下半条记录"
        );

        // 去掉故障后同一事务可重试成功，证明上面的失败只来自 pending 落盘。
        owner
            .execute_batch(
                "DROP TRIGGER fail_left_pending_insert;
                 DROP TRIGGER fail_left_pending_update;",
            )
            .unwrap();
        let tx = owner.unchecked_transaction().unwrap();
        let (remaining, rotated_key) =
            crate::commands::remove_member_and_mark_removal_pending_in_tx(&tx, GROUP, MEMBER)
                .expect("去掉 pending 写入故障后重试应成功");
        tx.commit().unwrap();
        assert!(!remaining.iter().any(|m| m == MEMBER));
        assert_ne!(
            get_setting(&owner, &format!("gk:{GROUP}")),
            key_before,
            "重试成功后群钥必须已轮换"
        );
        assert_ne!(rotated_key, [1u8; 32]);
        assert_eq!(
            super::pending_removal_state_groups(&owner, MEMBER),
            Ok(vec![GROUP.to_string()]),
            "重试成功后 pending 必须落盘"
        );
    }

    // ---- 当前成员原样转发已接受状态（不签发、不写库；接收端仍按锚点/签名/链校验） ----

    #[test]
    fn forwarded_group_state_requires_member_bound_sender_and_existing_anchor() {
        use base64::{engine::general_purpose::STANDARD, Engine};
        let actors = GroupActors::generate();
        let sender = sender_with_online_key(&actors);
        let first = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        let receiver = anchored_receiver(&actors, &first);
        let tx = sender.unchecked_transaction().unwrap();
        let (_, next_key) = crate::commands::rotate_group_key_for_remaining(&tx, GROUP).unwrap();
        tx.commit().unwrap();
        let next = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        assert_eq!(next.state.state_version, 2);
        assert_eq!(next.state.key_epoch, 2);
        assert!(next.state.members.iter().any(|m| m == MEMBER));

        let admin_key = actors.admin_a.ed25519_public_b64();
        let other_admin_key = actors.admin_b.ed25519_public_b64();
        let owner_key = actors.owner.ed25519_public_b64();
        let anchor_raw = stored_raw(&receiver);
        let epoch_before = get_setting(&receiver, &format!("gk-epoch:{GROUP}"));
        let members_before = get_group_checked(&receiver, GROUP).unwrap().unwrap().members;
        let reject = |forwarder: Option<(&str, &str)>,
                      candidate: &GroupStateEnvelopeV2,
                      label: &str|
         -> String {
            let err = super::apply_direct_group_state_v2(
                &receiver,
                candidate,
                &[],
                forwarder,
                MEMBER,
                &actors.member,
                |_| panic!("{label}: 拒绝路径不得安装群钥"),
            )
            .unwrap_err();
            assert_eq!(
                stored_raw(&receiver),
                anchor_raw,
                "{label}: 拒绝后本地锚点必须原样保留"
            );
            assert_eq!(
                get_setting(&receiver, &format!("gk-epoch:{GROUP}")),
                epoch_before,
                "{label}: 拒绝后 epoch 不得前进"
            );
            assert_eq!(
                get_setting(&receiver, &format!("gk:{GROUP}")),
                Some(STANDARD.encode([1u8; 32])),
                "{label}: 拒绝后群钥不得变化"
            );
            assert_eq!(
                get_group_checked(&receiver, GROUP).unwrap().unwrap().members,
                members_before,
                "{label}: 拒绝后名册不得变化"
            );
            err
        };

        // 转发者必须同时是候选名册成员、且 Hello 公钥等于其 v2 自证公钥；签发者本人
        // 不能冒充「转发者」绕过直连绑定。
        assert!(reject(Some((NEWCOMER, admin_key.as_str())), &next, "non-member forwarder")
            .contains("forwarder"));
        assert!(reject(Some((ADMIN_A, other_admin_key.as_str())), &next, "mismatched hello key")
            .contains("forwarder"));
        assert!(reject(Some((OWNER, owner_key.as_str())), &next, "issuer as forwarder")
            .contains("forwarder"));
        assert!(reject(Some((ADMIN_A, "")), &next, "empty hello key").contains("forwarder"));

        // 成员篡改封套字段（不重签签发者签名）必须验签失败；成员自己另签一版「群主」状态
        // 必须因签发者不是本地锚点 creator 被拒。
        let mut tampered = next.clone();
        tampered.state.name = "Hijacked".into();
        assert!(reject(Some((ADMIN_A, admin_key.as_str())), &tampered, "tampered state")
            .contains("signature"));
        let mut rogue = next.state.clone();
        rogue.key_epoch = 0;
        rogue.key_wraps.clear();
        let rogue = sign_group_state(&actors.admin_a, ADMIN_A, rogue);
        assert!(reject(
            Some((ADMIN_B, other_admin_key.as_str())),
            &rogue,
            "non-owner issuer"
        )
        .contains("local creator"));

        // 无本地锚点时：成员转发不能自举首次状态（只允许群主直连 bootstrap）。
        let anchorless = conn_with_legacy_group(&actors);
        let err = super::apply_direct_group_state_v2(
            &anchorless,
            &next,
            &[],
            Some((ADMIN_A, admin_key.as_str())),
            MEMBER,
            &actors.member,
            |_| panic!("无锚点转发不得安装任何群钥"),
        )
        .unwrap_err();
        assert!(err.contains("no local v2 anchor"), "{err}");
        assert_eq!(stored_raw(&anchorless), None);
        assert_eq!(get_setting(&anchorless, &format!("gk:{GROUP}")), None);
        let direct = conn_with_legacy_group(&actors);
        assert_eq!(
            super::apply_direct_group_state_v2(
                &direct,
                &first,
                &[],
                None,
                MEMBER,
                &actors.member,
                |_| {},
            ),
            Ok(true),
            "群主直连的首次 bootstrap 必须保留"
        );
        assert_eq!(get_group_state_v2(&direct, GROUP).unwrap(), Some(first.clone()));

        // 有锚点 + 合法转发：接受并解封/安装新群钥；重放幂等。
        let installed = std::cell::Cell::new(None);
        assert_eq!(
            super::apply_direct_group_state_v2(
                &receiver,
                &next,
                &[],
                Some((ADMIN_A, admin_key.as_str())),
                MEMBER,
                &actors.member,
                |key| installed.set(Some(key)),
            ),
            Ok(true)
        );
        assert_eq!(installed.get(), Some(next_key));
        assert_eq!(get_group_state_v2(&receiver, GROUP).unwrap(), Some(next.clone()));
        assert_eq!(
            get_setting(&receiver, &format!("gk-epoch:{GROUP}")),
            Some("2".to_string())
        );
        assert_eq!(
            get_setting(&receiver, &format!("gk:{GROUP}")),
            Some(STANDARD.encode(next_key))
        );
        assert_eq!(
            super::apply_direct_group_state_v2(
                &receiver,
                &next,
                &[],
                Some((ADMIN_A, admin_key.as_str())),
                MEMBER,
                &actors.member,
                |_| panic!("同一转发状态重放不得重复安装"),
            ),
            Ok(false)
        );

        // 转发读路径只读已落库封套：当前成员可得原封套；非成员 / 公钥不符 / 无状态
        // 一律 None；读取本身不写库、不推进版本。
        let raw_after = stored_raw(&receiver);
        assert_eq!(
            super::forwardable_group_state_v2(&receiver, GROUP, MEMBER, &actors.member).unwrap(),
            Some(next.clone()),
            "当前成员应能原样转发已接受的最新封套"
        );
        assert_eq!(stored_raw(&receiver), raw_after);
        assert_eq!(
            super::forwardable_group_state_v2(&receiver, GROUP, NEWCOMER, &actors.member).unwrap(),
            None
        );
        assert_eq!(
            super::forwardable_group_state_v2(&receiver, GROUP, MEMBER, &actors.admin_a).unwrap(),
            None,
            "本机公钥必须等于状态里本机成员自证，不能拿别人的身份转发"
        );
        let no_state = conn_with_legacy_group(&actors);
        assert_eq!(
            super::forwardable_group_state_v2(&no_state, GROUP, MEMBER, &actors.member).unwrap(),
            None
        );
        super::remove_group_member(&receiver, GROUP, MEMBER).unwrap();
        assert_eq!(
            super::forwardable_group_state_v2(&receiver, GROUP, MEMBER, &actors.member).unwrap(),
            None,
            "已不是当前群成员就不能再转发"
        );
    }

    #[test]
    fn forwarded_group_state_still_requires_a_continuous_owner_transfer_chain() {
        let actors = GroupActors::generate();
        let sender = sender_with_online_key(&actors);
        let first = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        let receiver = anchored_receiver(&actors, &first);
        for (issuer, identity, successor) in [
            (OWNER, &actors.owner, ADMIN_A),
            (ADMIN_A, &actors.admin_a, ADMIN_B),
        ] {
            let tx = sender.unchecked_transaction().unwrap();
            super::sign_group_transfer_v2(&tx, GROUP, issuer, identity, successor).unwrap();
            super::set_group_creator(&tx, GROUP, successor).unwrap();
            tx.commit().unwrap();
        }
        super::rename_group(&sender, GROUP, "Forwarded").unwrap();
        let latest = super::prepare_owner_group_state_v2(&sender, GROUP, ADMIN_B, &actors.admin_b)
            .unwrap()
            .unwrap()
            .0;
        let transfers = super::group_transfers_v2(&sender, GROUP).unwrap();
        assert_eq!(transfers.len(), 2);
        assert_eq!(latest.state.state_version, 5);

        let forwarder_key = actors.admin_a.ed25519_public_b64();
        let forwarder = Some((ADMIN_A, forwarder_key.as_str()));
        let anchor_raw = stored_raw(&receiver);
        let members_before = get_group_checked(&receiver, GROUP).unwrap().unwrap().members;
        let accept = |candidate: &GroupStateEnvelopeV2, chain: &[GroupStateEnvelopeV2]| {
            super::apply_direct_group_state_v2(
                &receiver,
                candidate,
                chain,
                forwarder,
                MEMBER,
                &actors.member,
                |_| {},
            )
        };
        // 缺链 / 断链 / 链上篡改：转发同样必须整笔拒绝。
        for (label, chain) in [
            ("missing chain", Vec::new()),
            ("broken chain", transfers[1..].to_vec()),
            ("tampered chain", {
                let mut bad = transfers.clone();
                bad[0].state.name = "tampered".into();
                bad
            }),
        ] {
            assert!(
                accept(&latest, &chain).is_err(),
                "{label}: 转发状态缺有效转让链时必须拒绝"
            );
            assert_eq!(stored_raw(&receiver), anchor_raw, "{label}: 锚点不得被覆盖");
            assert_eq!(
                get_group_checked(&receiver, GROUP).unwrap().unwrap().members,
                members_before,
                "{label}: 名册不得变化"
            );
        }
        // 这一版 latest 恰由新群主 ADMIN_B 签发，但转发者是 ADMIN_A（当前成员、公钥绑定）。
        assert_eq!(accept(&latest, &transfers), Ok(true));
        assert_eq!(get_group_state_v2(&receiver, GROUP).unwrap(), Some(latest.clone()));
        let group = get_group_checked(&receiver, GROUP).unwrap().unwrap();
        assert_eq!(group.creator, ADMIN_B);
        assert_eq!(group.name, "Forwarded");
        assert_eq!(super::group_transfers_v2(&receiver, GROUP).unwrap(), transfers);
    }

    /// 审计 Critical #1：群主离线时成员主动退群，剩余成员在 settings 记下 `gsv2-departed`，
    /// 旧群主回来按陈旧名册重发的 legacy GroupKeyGrant 必须整笔拒绝（零写入、不把退群者
    /// 写回名册）；只有群主签名的新状态（先不含退群者，清除记录）之后，合法的显式重邀
    /// （按 gk-invite 重发同一把当前群钥的快照）才能把成员重新加回。
    #[test]
    fn stale_owner_grant_cannot_readd_departed_member_until_signed_state_and_reinvite() {
        let actors = GroupActors::generate();
        let conn = active_conn(&actors);
        let members_with_departed = vec![
            OWNER.to_string(),
            ADMIN_A.to_string(),
            ADMIN_B.to_string(),
            MEMBER.to_string(),
        ];
        let members_without_departed = vec![
            OWNER.to_string(),
            ADMIN_A.to_string(),
            ADMIN_B.to_string(),
        ];
        // 非群主 ADMIN_A 收到真实 GroupMemberLeft：移除成员表 + 记录主动退群事实。
        super::remove_group_member(&conn, GROUP, MEMBER).unwrap();
        super::record_voluntary_departure(&conn, GROUP, MEMBER).unwrap();
        assert_eq!(
            super::departed_members(&conn, GROUP).unwrap(),
            vec![MEMBER.to_string()]
        );
        let gk_before = get_setting(&conn, &format!("gk:{GROUP}"));
        let epoch_before = get_setting(&conn, &format!("gk-epoch:{GROUP}"));
        let seen_slot = format!("gk-seen:{}:{GROUP}{OWNER}", GROUP.len());
        let seen_before = get_setting(&conn, &seen_slot);
        let stale_grant = crate::protocol::GroupKeyGrant {
            invitation: 0,
            key_epoch: 2,
            creator: OWNER.to_string(),
            sig: String::new(),
        };
        let apply_owner_grant = |members: &[String]| {
            super::apply_group_key_snapshot(
                &conn,
                GROUP,
                OWNER,
                Some(actors.owner.ed25519_public_b64().as_str()),
                ADMIN_A,
                actors.admin_a.ed25519_public_b64().as_str(),
                "Engineering",
                members,
                &[ADMIN_A.to_string(), ADMIN_B.to_string()],
                1_700_000_000_001,
                true,
                Some(&STANDARD.encode([7u8; 32])),
                Some(&stale_grant),
            )
            .unwrap()
        };

        // 旧群主按陈旧名册重发同一把群钥/同一 epoch（群主此刻仍是签名状态的 creator）：
        // 必须被 departed 记录拒绝，名册/群钥/epoch/已见序号全部零写入。
        let outcome = apply_owner_grant(&members_with_departed);
        assert!(
            !outcome.applied,
            "陈旧 legacy GroupKeyGrant 不得把主动退群成员重新写回名册"
        );
        let mut actual_members = get_group_checked(&conn, GROUP).unwrap().unwrap().members;
        actual_members.sort();
        let mut expected_without = members_without_departed.clone();
        expected_without.sort();
        assert_eq!(actual_members, expected_without);
        assert_eq!(
            super::departed_members(&conn, GROUP).unwrap(),
            vec![MEMBER.to_string()],
            "拒绝不得清掉退群记录（群主尚未处理）"
        );
        assert_eq!(get_setting(&conn, &format!("gk:{GROUP}")), gk_before);
        assert_eq!(get_setting(&conn, &format!("gk-epoch:{GROUP}")), epoch_before);
        assert_eq!(
            get_setting(&conn, &seen_slot),
            seen_before,
            "被拒快照不得先写 gk-seen 再见"
        );

        // 群主处理退群并发布更高版本签名状态（名册已不含退群者）：接受后清除记录。
        let state_without_member = actors.owner_signed(|state| {
            state.state_version = 4;
            state.members.retain(|member| member != MEMBER);
            state.v2_members.retain(|proof| proof.device_id != MEMBER);
        });
        accept_group_state_v2(&conn, &state_without_member).unwrap();
        assert_eq!(
            super::departed_members(&conn, GROUP).unwrap(),
            Vec::<String>::new(),
            "签名状态推进后旧退群记录不得继续拦住后续合法重邀"
        );

        // 合法显式重邀（既有机制：gk-invite 由群主推进，重发当前群钥快照含被邀成员）：
        // 退群记录已清，旧群主快照不再被拒——成员表重新包含被邀成员，群钥仍是当前这把。
        let outcome = apply_owner_grant(&members_with_departed);
        assert!(
            outcome.applied,
            "允许合法密钥投递，但只有签名状态能更新名册"
        );
        let mut actual_members = get_group_checked(&conn, GROUP).unwrap().unwrap().members;
        actual_members.sort();
        assert_eq!(actual_members, expected_without, "grant has no roster version");
        assert_eq!(get_setting(&conn, &format!("gk:{GROUP}")), gk_before);
        assert_eq!(
            super::departed_members(&conn, GROUP).unwrap(),
            Vec::<String>::new()
        );

        // 真 legacy 群（无已接受签名状态）永不写该记录：旧通道行为不变。
        let legacy = conn_with_legacy_group(&actors);
        super::record_voluntary_departure(&legacy, GROUP, MEMBER).unwrap();
        assert_eq!(
            super::departed_members(&legacy, GROUP).unwrap(),
            Vec::<String>::new(),
            "真 legacy 群不得启用 v2 departed 记录"
        );

        // 坏 JSON/读失败 fail closed：绝不折成空列表后把退群者放回来。
        let corrupt = active_conn(&actors);
        set_setting(&corrupt, &format!("gsv2-departed:{GROUP}"), "{not-json").unwrap();
        assert!(super::departed_members(&corrupt, GROUP).is_err());
        assert!(super::departed_members_in_roster(&corrupt, GROUP, &members_with_departed).is_err());
        assert!(super::record_voluntary_departure(&corrupt, GROUP, MEMBER).is_err());
    }

    /// 审计残留：群主尚未收到转告的退群事实时，若亲自签出更高的 `GroupStateV2` 且名册
    /// 仍含已登记主动退群的成员，`accept_group_state_v2` 必须在任何状态/名册/群钥写入
    /// 之前拒绝；只有不含退群者的状态才能推进并清掉 `gsv2-departed`，随后合法的
    /// `gk-invite` 重邀与下一版签名状态仍可把成员重新加回。
    #[test]
    fn higher_signed_state_reintroducing_departed_member_is_rejected_until_owner_excludes_it() {
        let actors = GroupActors::generate();
        let conn = active_conn(&actors);
        let initial = actors.initial();
        // 普通成员收到真实 GroupMemberLeft：本机移除成员并持久化主动退群事实。
        super::remove_group_member(&conn, GROUP, MEMBER).unwrap();
        super::record_voluntary_departure(&conn, GROUP, MEMBER).unwrap();
        assert_eq!(
            super::departed_members(&conn, GROUP).unwrap(),
            vec![MEMBER.to_string()]
        );

        let state_before = stored_raw(&conn);
        let gk_before = get_setting(&conn, &format!("gk:{GROUP}"));
        let epoch_before = get_setting(&conn, &format!("gk-epoch:{GROUP}"));
        let departed_before = get_setting(&conn, &format!("gsv2-departed:{GROUP}"));
        let mut roster_before = get_group_checked(&conn, GROUP).unwrap().unwrap().members;
        roster_before.sort();
        let mut expected_without = vec![
            OWNER.to_string(),
            ADMIN_A.to_string(),
            ADMIN_B.to_string(),
        ];
        expected_without.sort();
        assert_eq!(roster_before, expected_without);

        // 旧群主在收到退群转告前签出的更高版本状态：签名、全员自证、4 份群钥封装全部
        // 合法，只是名册仍带着 MEMBER（C）。它正是本残留描述的「陈旧更高签名状态」。
        let stale_higher = actors.owner_signed(|state| {
            state.state_version = 4;
            state.key_epoch = 2;
            state.name = "Engineering before leave".to_string();
            state.key_wraps = vec![
                GroupKeyWrapV2 {
                    member_id: OWNER.to_string(),
                    sealed_key: "wrap-owner".to_string(),
                },
                GroupKeyWrapV2 {
                    member_id: ADMIN_A.to_string(),
                    sealed_key: "wrap-admin-a".to_string(),
                },
                GroupKeyWrapV2 {
                    member_id: ADMIN_B.to_string(),
                    sealed_key: "wrap-admin-b".to_string(),
                },
                GroupKeyWrapV2 {
                    member_id: MEMBER.to_string(),
                    sealed_key: "wrap-member".to_string(),
                },
            ];
            state.clock += 1;
        });
        assert!(super::validate_group_state_v2(&stale_higher).is_ok());
        let err = accept_group_state_v2(&conn, &stale_higher).unwrap_err();
        assert!(
            err.contains("departed") && err.contains(MEMBER),
            "拒绝原因必须明确说明候选重新引入了已退群成员: {err}"
        );

        // 拒绝发生在任何写入之前：已接受状态/名册/群钥/epoch/退群记录逐字不变。
        assert_eq!(stored_raw(&conn), state_before, "被拒状态不得覆盖 gsv2");
        assert_eq!(get_group_state_v2(&conn, GROUP).unwrap(), Some(initial));
        let mut roster_after = get_group_checked(&conn, GROUP).unwrap().unwrap().members;
        roster_after.sort();
        assert_eq!(roster_after, roster_before, "被拒状态不得把退群者写回名册");
        assert_eq!(
            get_setting(&conn, &format!("gk:{GROUP}")),
            gk_before,
            "被拒状态不得改当前群钥"
        );
        assert_eq!(
            get_setting(&conn, &format!("gk-epoch:{GROUP}")),
            epoch_before,
            "被拒状态不得改群钥 epoch"
        );
        assert_eq!(
            get_setting(&conn, &format!("gsv2-departed:{GROUP}")),
            departed_before,
            "被拒状态不得清掉退群记录"
        );
        assert_eq!(
            super::departed_members(&conn, GROUP).unwrap(),
            vec![MEMBER.to_string()]
        );

        // 群主处理退群后签出的状态（名册/自证/封装均不含 C）：接受并清除退群记录。
        let excludes_departed = actors.owner_signed(|state| {
            state.state_version = 4;
            state.key_epoch = 2;
            state.name = "Engineering after leave".to_string();
            state.members.retain(|member| member != MEMBER);
            state.v2_members.retain(|proof| proof.device_id != MEMBER);
            state.key_wraps = vec![
                GroupKeyWrapV2 {
                    member_id: OWNER.to_string(),
                    sealed_key: "wrap-owner".to_string(),
                },
                GroupKeyWrapV2 {
                    member_id: ADMIN_A.to_string(),
                    sealed_key: "wrap-admin-a".to_string(),
                },
                GroupKeyWrapV2 {
                    member_id: ADMIN_B.to_string(),
                    sealed_key: "wrap-admin-b".to_string(),
                },
            ];
            state.clock += 1;
        });
        assert!(super::validate_group_state_v2(&excludes_departed).is_ok());
        assert_eq!(accept_group_state_v2(&conn, &excludes_departed), Ok(()));
        assert_eq!(
            super::departed_members(&conn, GROUP).unwrap(),
            Vec::<String>::new(),
            "签名状态排除退群者后必须清掉记录，否则合法重邀被永久挡死"
        );
        assert_eq!(
            get_group_state_v2(&conn, GROUP).unwrap(),
            Some(excludes_departed)
        );
        let mut roster_without = get_group_checked(&conn, GROUP).unwrap().unwrap().members;
        roster_without.sort();
        assert_eq!(roster_without, expected_without);

        // 合法显式重邀：既有 gk-invite 把 C 加回名册；退群记录已清，群主下一版含 C 的
        // 更高签名状态不再被误拒。
        super::invite_group_member(&conn, GROUP, MEMBER, OWNER).unwrap();
        let mut roster_reinvited = get_group_checked(&conn, GROUP).unwrap().unwrap().members;
        roster_reinvited.sort();
        let mut expected_reinvited = vec![
            OWNER.to_string(),
            ADMIN_A.to_string(),
            ADMIN_B.to_string(),
            MEMBER.to_string(),
        ];
        expected_reinvited.sort();
        assert_eq!(roster_reinvited, expected_reinvited);
        let reinvited = actors.owner_signed(|state| {
            state.state_version = 5;
            state.key_epoch = 2;
            state.name = "Engineering after re-invite".to_string();
            state.key_wraps = vec![
                GroupKeyWrapV2 {
                    member_id: OWNER.to_string(),
                    sealed_key: "wrap-owner".to_string(),
                },
                GroupKeyWrapV2 {
                    member_id: ADMIN_A.to_string(),
                    sealed_key: "wrap-admin-a".to_string(),
                },
                GroupKeyWrapV2 {
                    member_id: ADMIN_B.to_string(),
                    sealed_key: "wrap-admin-b".to_string(),
                },
                GroupKeyWrapV2 {
                    member_id: MEMBER.to_string(),
                    sealed_key: "wrap-member".to_string(),
                },
            ];
            state.clock += 1;
        });
        assert_eq!(accept_group_state_v2(&conn, &reinvited), Ok(()));
        assert_eq!(get_group_state_v2(&conn, GROUP).unwrap(), Some(reinvited));
        let mut roster_final = get_group_checked(&conn, GROUP).unwrap().unwrap().members;
        roster_final.sort();
        assert_eq!(roster_final, expected_reinvited);
        assert_eq!(
            super::departed_members(&conn, GROUP).unwrap(),
            Vec::<String>::new()
        );
    }

    /// 2026-12-28 审查：非群主离线跳过了「先排除退群者」的中间状态，回来时只收到
    /// 「群主已按新邀请批次重邀」的更高签名状态。departed 门不能把它永久挡死：
    /// 候选的 invite_batches 必须证明这次重邀确实发生在退群之后（批次数严格更大）。
    #[test]
    fn higher_signed_state_reinviting_departed_member_with_newer_batch_bypasses_skipped_state() {
        let actors = GroupActors::generate();
        let conn = active_conn(&actors);
        super::remove_group_member(&conn, GROUP, MEMBER).unwrap();
        super::record_voluntary_departure(&conn, GROUP, MEMBER).unwrap();
        assert_eq!(
            super::departed_members(&conn, GROUP).unwrap(),
            vec![MEMBER.to_string()]
        );
        assert_eq!(
            super::invitation_number(&conn, GROUP, MEMBER).unwrap(),
            0,
            "退群时本机账本仍在旧批次 0"
        );
        let reinvited = actors.owner_signed(|state| {
            state.state_version = 5;
            state.key_epoch = 2;
            state.name = "Engineering after re-invite".to_string();
            state.key_wraps = vec![
                GroupKeyWrapV2 {
                    member_id: OWNER.to_string(),
                    sealed_key: "wrap-owner".to_string(),
                },
                GroupKeyWrapV2 {
                    member_id: ADMIN_A.to_string(),
                    sealed_key: "wrap-admin-a".to_string(),
                },
                GroupKeyWrapV2 {
                    member_id: ADMIN_B.to_string(),
                    sealed_key: "wrap-admin-b".to_string(),
                },
                GroupKeyWrapV2 {
                    member_id: MEMBER.to_string(),
                    sealed_key: "wrap-member".to_string(),
                },
            ];
            state.invite_batches.insert(MEMBER.to_string(), 1);
            state.clock += 1;
        });
        assert!(super::validate_group_state_v2(&reinvited).is_ok());
        assert_eq!(
            super::accept_group_state_v2(&conn, &reinvited, &[], None, false, ADMIN_B),
            Ok(()),
            "离线成员跳过中间排除状态后，必须接受群主签名且批次数证明重邀在后的新状态"
        );
        assert_eq!(get_group_state_v2(&conn, GROUP).unwrap(), Some(reinvited));
        assert_eq!(super::departed_members(&conn, GROUP).unwrap(), Vec::<String>::new());
        let mut members = get_group_checked(&conn, GROUP).unwrap().unwrap().members;
        members.sort();
        let mut expected = vec![
            OWNER.to_string(),
            ADMIN_A.to_string(),
            ADMIN_B.to_string(),
            MEMBER.to_string(),
        ];
        expected.sort();
        assert_eq!(members, expected);
        assert_eq!(super::invitation_number(&conn, GROUP, MEMBER).unwrap(), 1);
    }

    /// 2026-12-28 审查：退群时所有其他成员都离线、之后只连到非群主时，原始证明也必须
    /// 能重投给当时仍在群里的成员（由其验证、记录 departed 并转告群主）。本地群删除
    /// 后 relay 名单与原始证明仍在；无关 peer 不得到任何退群证明。
    #[test]
    fn self_leave_proof_relays_to_then_members_after_local_group_deletion() {
        let actors = GroupActors::generate();
        let conn = active_conn(&actors);
        let proof = super::build_self_leave_proof(&conn, GROUP, MEMBER, &actors.member)
            .unwrap()
            .unwrap();
        super::remember_group_leave_self_proof(&conn, GROUP, &proof).unwrap();
        super::remember_group_leave_relay_peers(
            &conn,
            GROUP,
            &[OWNER.to_string(), ADMIN_A.to_string()],
        )
        .unwrap();
        super::delete_group(&conn, GROUP).unwrap();
        assert!(
            get_group_checked(&conn, GROUP).unwrap().is_none(),
            "本地群应已删除"
        );
        let relayed = super::leave_relay_proofs_for_peer(&conn, ADMIN_A).unwrap();
        assert_eq!(relayed.len(), 1);
        assert_eq!(relayed[0].0, GROUP);
        assert_eq!(relayed[0].1, proof, "转投必须是同一份原始证明（同 event_id）");
        assert!(
            super::leave_relay_proofs_for_peer(&conn, ADMIN_B)
                .unwrap()
                .is_empty(),
            "不在退群时成员名单里的 peer 不得收到证明"
        );
        super::clear_group_leave_self_proof(&conn, GROUP).unwrap();
        assert!(
            super::leave_relay_proofs_for_peer(&conn, ADMIN_A)
                .unwrap()
                .is_empty(),
            "清除退出意图后不得再重投"
        );
    }

    /// 审计发现 #4：`GroupStateAck` 的持久水位/待确认登记（settings `gsv2-ack:{peer}`）。
    /// 真落盘一个文件库并重开，验证：
    /// - pending 与重投退避跨进程重开仍在；
    /// - 错群/错版本/错 peer 的 ACK 一律忽略且不改任何持久内容；
    /// - 匹配 ACK 才推进 confirmed 并清 pending；重复 ACK 不再生效。
    #[test]
    fn group_state_ack_pending_survives_reopen_and_ignores_wrong_group_version_peer() {
        let actors = GroupActors::generate();
        let path = temp_removal_db_path();
        remove_removal_db_files(&path);
        let now = 100_000_i64;
        {
            let conn = Connection::open(&path).expect("建库");
            conn.execute_batch(SCHEMA).expect("建表");
            seed_online_sender(&conn, &actors);
            let first = super::prepare_owner_group_state_v2(&conn, GROUP, OWNER, &actors.owner)
                .unwrap()
                .unwrap()
                .0;
            assert_eq!(first.state.state_version, 1);
            super::mark_group_state_pending(&conn, ADMIN_A, GROUP, 1, now).unwrap();
            super::note_group_state_send_attempt(&conn, ADMIN_A, GROUP, 1, now).unwrap();
        }
        let conn = Connection::open(&path).expect("重开库");
        let tracking = super::group_state_ack_state(&conn, ADMIN_A).unwrap();
        let pending = tracking
            .pending
            .get(GROUP)
            .expect("pending 必须跨重开仍在");
        assert_eq!(pending.version, 1);
        assert_eq!(pending.attempts, 1);
        assert_eq!(pending.next_retry_at, now + 5_000);
        assert!(
            super::due_group_state_pending(
                &conn,
                ADMIN_A,
                now + 4_999,
                super::GROUP_STATE_RETRY_MAX_ATTEMPTS
            )
            .unwrap()
            .is_empty(),
            "退避未到点不得重投"
        );
        assert_eq!(
            super::due_group_state_pending(
                &conn,
                ADMIN_A,
                now + 5_000,
                super::GROUP_STATE_RETRY_MAX_ATTEMPTS
            )
            .unwrap(),
            vec![(GROUP.to_string(), 1, 1)],
            "退避到点应按群返回待重投版本与已用次数"
        );

        let raw_before = get_setting(&conn, &format!("gsv2-ack:{ADMIN_A}"));
        assert_eq!(
            super::acknowledge_group_state_delivery(&conn, ADMIN_A, "unknown-group", 1).unwrap(),
            super::GroupStateAckOutcome::Ignored("unknown_group")
        );
        assert_eq!(
            super::acknowledge_group_state_delivery(&conn, ADMIN_A, GROUP, 2).unwrap(),
            super::GroupStateAckOutcome::Ignored("version_not_issued"),
            "没签发过的更高版本不得被 ACK 确认"
        );
        assert_eq!(
            super::acknowledge_group_state_delivery(&conn, ADMIN_B, GROUP, 1).unwrap(),
            super::GroupStateAckOutcome::Ignored("no_pending_state"),
            "另一个 peer 的 ACK 不得清 ADMIN_A 的 pending"
        );
        assert_eq!(
            get_setting(&conn, &format!("gsv2-ack:{ADMIN_A}")),
            raw_before,
            "错群/错版本/错 peer 不得改动任何持久状态"
        );
        assert_eq!(
            get_setting(&conn, &format!("gsv2-ack:{ADMIN_B}")),
            None,
            "错 peer 的 ACK 不得为它创建任何记录"
        );

        assert_eq!(
            super::acknowledge_group_state_delivery(&conn, ADMIN_A, GROUP, 1).unwrap(),
            super::GroupStateAckOutcome::Accepted {
                confirmed: 1,
                cleared_pending: true,
                cleared_removal: false,
            }
        );
        let after = super::group_state_ack_state(&conn, ADMIN_A).unwrap();
        assert_eq!(after.confirmed.get(GROUP), Some(&1));
        assert!(!after.pending.contains_key(GROUP), "匹配 ACK 必须清掉该群 pending");
        assert_eq!(
            super::acknowledge_group_state_delivery(&conn, ADMIN_A, GROUP, 1).unwrap(),
            super::GroupStateAckOutcome::Ignored("stale_or_duplicate")
        );
        drop(conn);

        let reopened = Connection::open(&path).expect("再次重开库");
        assert_eq!(
            super::group_state_ack_state(&reopened, ADMIN_A)
                .unwrap()
                .confirmed
                .get(GROUP),
            Some(&1),
            "confirmed 水位必须持久化"
        );
        drop(reopened);
        remove_removal_db_files(&path);
    }

    /// 老端不认 `GroupStateAck`（永不确认）时：心跳复送有界（最多 3 次成功入队），
    /// 用尽后停止重投但**不**静默清 pending；新版本发布重置重投预算，迟到的旧 ACK
    /// 只推进水位、不误清更高版本的 pending；`confirmed` 更高时旧版本不会再被登记。
    #[test]
    fn group_state_retry_is_bounded_without_ack_and_late_ack_only_advances_watermark() {
        let actors = GroupActors::generate();
        let sender = sender_with_online_key(&actors);
        let first = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        assert_eq!(first.state.state_version, 1);
        let t0 = 1_000_000_i64;
        super::mark_group_state_pending(&sender, ADMIN_B, GROUP, 1, t0).unwrap();
        super::note_group_state_send_attempt(&sender, ADMIN_B, GROUP, 1, t0).unwrap();
        assert_eq!(
            super::group_state_ack_state(&sender, ADMIN_B)
                .unwrap()
                .pending
                .get(GROUP)
                .unwrap()
                .next_retry_at,
            t0 + 5_000
        );
        super::note_group_state_send_attempt(&sender, ADMIN_B, GROUP, 1, t0 + 5_000).unwrap();
        let second = super::group_state_ack_state(&sender, ADMIN_B).unwrap();
        assert_eq!(second.pending.get(GROUP).unwrap().attempts, 2);
        assert_eq!(
            second.pending.get(GROUP).unwrap().next_retry_at,
            t0 + 35_000
        );
        super::note_group_state_send_attempt(&sender, ADMIN_B, GROUP, 1, t0 + 35_000).unwrap();
        let exhausted = super::group_state_ack_state(&sender, ADMIN_B).unwrap();
        let pending = exhausted.pending.get(GROUP).expect("用尽后 pending 仍保留，不静默清掉");
        assert_eq!(pending.attempts, 3);
        assert_eq!(pending.next_retry_at, i64::MAX);
        assert!(
            super::due_group_state_pending(
                &sender,
                ADMIN_B,
                i64::MAX - 1,
                super::GROUP_STATE_RETRY_MAX_ATTEMPTS
            )
            .unwrap()
            .is_empty(),
            "老端无 ACK：3 次后心跳不得再重投"
        );

        // 新状态版本发布：重新获得一份重投预算（不是无限重试同一旧版本）。
        super::rename_group(&sender, GROUP, "Engineering v2").unwrap();
        let next = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        assert_eq!(next.state.state_version, 2);
        super::mark_group_state_pending(&sender, ADMIN_B, GROUP, 2, t0 + 100_000).unwrap();
        let fresh = super::group_state_ack_state(&sender, ADMIN_B).unwrap();
        assert_eq!(fresh.pending.get(GROUP).unwrap().version, 2);
        assert_eq!(fresh.pending.get(GROUP).unwrap().attempts, 0);
        assert_eq!(
            super::due_group_state_pending(
                &sender,
                ADMIN_B,
                t0 + 100_000,
                super::GROUP_STATE_RETRY_MAX_ATTEMPTS
            )
            .unwrap(),
            vec![(GROUP.to_string(), 2, 0)]
        );
        super::note_group_state_send_attempt(&sender, ADMIN_B, GROUP, 2, t0 + 100_000).unwrap();

        // 迟到的 v1 ACK：只推进 confirmed=1；pending 仍是更新的 v2，不得误清。
        assert_eq!(
            super::acknowledge_group_state_delivery(&sender, ADMIN_B, GROUP, 1).unwrap(),
            super::GroupStateAckOutcome::Accepted {
                confirmed: 1,
                cleared_pending: false,
                cleared_removal: false,
            }
        );
        let late = super::group_state_ack_state(&sender, ADMIN_B).unwrap();
        assert_eq!(late.confirmed.get(GROUP), Some(&1));
        assert_eq!(late.pending.get(GROUP).unwrap().version, 2);
        // 匹配 v2 ACK 才收尾。
        assert_eq!(
            super::acknowledge_group_state_delivery(&sender, ADMIN_B, GROUP, 2).unwrap(),
            super::GroupStateAckOutcome::Accepted {
                confirmed: 2,
                cleared_pending: true,
                cleared_removal: false,
            }
        );
        let done = super::group_state_ack_state(&sender, ADMIN_B).unwrap();
        assert_eq!(done.confirmed.get(GROUP), Some(&2));
        assert!(!done.pending.contains_key(GROUP));
        // confirmed 已更高 ⇒ 旧版本不再登记 pending。
        super::mark_group_state_pending(&sender, ADMIN_B, GROUP, 1, t0 + 200_000).unwrap();
        let still = super::group_state_ack_state(&sender, ADMIN_B).unwrap();
        assert!(
            !still.pending.contains_key(GROUP),
            "confirmed newer 后旧版本不得重新登记 pending"
        );
    }

    /// 接收端瞬时 apply 失败（坏 `gsv2-departed` 读失败 → `Err`）不得被当成已接受；
    /// 同一状态重试在故障消失后提交成功，随后才是可 ACK 的 `Ok(true)`。
    #[test]
    fn group_state_apply_transient_failure_is_retryable_and_only_ok_is_ackable() {
        let actors = GroupActors::generate();
        let sender = sender_with_online_key(&actors);
        let first = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        super::rename_group(&sender, GROUP, "Engineering v2").unwrap();
        let next = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        assert_eq!(next.state.state_version, 2);
        let receiver = conn_with_legacy_group(&actors);
        assert_eq!(
            super::apply_direct_group_state_v2(
                &receiver,
                &first,
                &[],
                None,
                MEMBER,
                &actors.member,
                |_| {},
            ),
            Ok(true)
        );
        let first_raw = stored_raw(&receiver);
        // 瞬时故障：departed 记录损坏 ⇒ 接受入口 Err；状态/名册/锚点都不得变化。
        set_setting(
            &receiver,
            &format!("gsv2-departed:{GROUP}"),
            "{not-json",
        )
        .unwrap();
        let failed = super::apply_direct_group_state_v2(
            &receiver,
            &next,
            &[],
            None,
            MEMBER,
            &actors.member,
            |_| {},
        );
        assert!(failed.is_err(), "瞬时 apply 失败必须返回 Err（上层因此不发 ACK）");
        assert_eq!(stored_raw(&receiver), first_raw, "失败不得留下半份状态");
        // 故障消失后同一帧重试：真正提交。
        receiver
            .execute(
                "DELETE FROM settings WHERE key = ?1",
                [format!("gsv2-departed:{GROUP}")],
            )
            .unwrap();
        assert_eq!(
            super::apply_direct_group_state_v2(
                &receiver,
                &next,
                &[],
                None,
                MEMBER,
                &actors.member,
                |_| {},
            ),
            Ok(true),
            "同一状态重试应转为 Ok(true)"
        );
        assert_eq!(get_group_state_v2(&receiver, GROUP).unwrap(), Some(next));
    }

    /// 同一状态 + 当前群钥有效：幂等 `Ok(false)`，不调用 installed、不写任何 settings/表。
    #[test]
    fn duplicate_state_with_valid_current_key_is_idempotent_and_writes_nothing() {
        let actors = GroupActors::generate();
        let sender = sender_with_online_key(&actors);
        let first = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        let receiver = anchored_receiver(&actors, &first);
        remember_members(&receiver, &actors);
        receiver
            .execute_batch(
                "INSERT OR REPLACE INTO conversations(id,kind,name,unread,updated_at)
                 VALUES('group:group-v2','group','Engineering',2,10);
                 INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status)
                 VALUES('notice-pre','group:group-v2','owner-device','group:group-v2','system','keep',10,1,'sent');",
            )
            .unwrap();
        let before_settings = settings_snapshot(&receiver);
        let before_surface = untouched_state_snapshot(&receiver);
        assert_eq!(
            super::apply_direct_group_state_v2(
                &receiver,
                &first,
                &[],
                None,
                MEMBER,
                &actors.member,
                |_| panic!("有效当前群钥 + 同一状态：幂等命中不得重装群钥或调用 installed"),
            ),
            Ok(false)
        );
        assert_eq!(
            settings_snapshot(&receiver),
            before_settings,
            "幂等命中不得写任何 settings（含 gk / gk-epoch / 退役标记 / ACK 水位）"
        );
        assert_eq!(
            untouched_state_snapshot(&receiver),
            before_surface,
            "幂等命中不得改状态/名册/群名/会话/提示"
        );
    }

    #[test]
    fn duplicate_state_cannot_retire_a_newer_grant_before_its_roster_arrives() {
        let actors = GroupActors::generate();
        let sender = sender_with_online_key(&actors);
        let first = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap().unwrap().0;
        let receiver = anchored_receiver(&actors, &first);
        remember_members(&receiver, &actors);
        let newer = STANDARD.encode([8u8; 32]);
        let grant = crate::protocol::GroupKeyGrant {
            invitation: 0, key_epoch: 2, creator: OWNER.to_string(), sig: String::new(),
        };
        let result = super::apply_group_key_snapshot(
            &receiver, GROUP, OWNER, Some(&actors.owner.ed25519_public_b64()), MEMBER,
            &actors.member.ed25519_public_b64(), &first.state.name, &first.state.members,
            &first.state.admins, 1_700_000_000_001, true, Some(&newer), Some(&grant),
        ).unwrap();
        assert!(result.applied);
        let installed = std::cell::Cell::new(false);
        let err = super::apply_direct_group_state_v2(
            &receiver, &first, &[], None, MEMBER, &actors.member, |_| installed.set(true),
        ).unwrap_err();
        assert!(err.contains("observed group key grant"), "{err}");
        assert!(!installed.get());
        assert_eq!(get_setting(&receiver, &format!("gk:{GROUP}")), Some(newer.clone()));
        assert_eq!(super::group_key_epoch(&receiver, GROUP).unwrap(), 2);
        assert!(get_setting(&receiver, &super::retired_key_slot(GROUP, &newer)).is_none());
    }

    /// 同一状态 + 当前群钥缺失：从已验签状态的本机 key_wrap 恢复精确密钥并 `Ok(true)`；
    /// 状态/名册/群名/提示/版本/epoch 均不变；直连与转发（B 转交 A 签名状态）都能恢复。
    #[test]
    fn duplicate_state_recovers_missing_current_key_without_changing_state_or_roster() {
        let actors = GroupActors::generate();
        let sender = sender_with_online_key(&actors);
        let first = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        let receiver = anchored_receiver(&actors, &first);
        remember_members(&receiver, &actors);
        receiver
            .execute_batch(
                "INSERT OR REPLACE INTO conversations(id,kind,name,unread,updated_at)
                 VALUES('group:group-v2','group','Engineering',2,10);
                 INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts,seq,status)
                 VALUES('notice-pre','group:group-v2','owner-device','group:group-v2','system','keep',10,1,'sent');",
            )
            .unwrap();
        let before_surface = untouched_state_snapshot(&receiver);
        let raw_before = stored_raw(&receiver);
        let epoch_before = get_setting(&receiver, &format!("gk-epoch:{GROUP}"));
        let correct_b64 = STANDARD.encode([1u8; 32]);
        receiver
            .execute("DELETE FROM settings WHERE key = ?1", [format!("gk:{GROUP}")])
            .unwrap();
        assert_eq!(
            super::group_v2_active(&receiver, GROUP, MEMBER, &member_key(&actors, MEMBER)),
            Ok(false),
            "缺当前群钥必须判为保护能力不完整"
        );
        let installed = std::cell::Cell::new(None);
        assert_eq!(
            super::apply_direct_group_state_v2(
                &receiver,
                &first,
                &[],
                None,
                MEMBER,
                &actors.member,
                |key| installed.set(Some(key)),
            ),
            Ok(true),
            "同一状态但当前群钥缺失 ⇒ 必须真正恢复并返回 Ok(true)（上层才会在安装后 ACK）"
        );
        assert_eq!(installed.get(), Some([1u8; 32]), "恢复的密钥必须交运行时缓存 installed(raw)");
        assert_eq!(get_setting(&receiver, &format!("gk:{GROUP}")), Some(correct_b64.clone()));
        assert_eq!(
            get_setting(&receiver, &format!("gk-epoch:{GROUP}")),
            epoch_before,
            "gk-epoch 必须与状态 key_epoch 一致"
        );
        assert!(
            get_setting(&receiver, &super::retired_key_slot(GROUP, &correct_b64)).is_none(),
            "恢复出的当前钥不能被退役标记拦住"
        );
        assert_eq!(stored_raw(&receiver), raw_before, "恢复不得改签名状态原始字节");
        assert_eq!(
            untouched_state_snapshot(&receiver),
            before_surface,
            "恢复不得改名册/群名/管理员/会话/提示/departed/leave/transfer/ACK 水位"
        );
        assert_eq!(
            super::group_v2_active(&receiver, GROUP, MEMBER, &member_key(&actors, MEMBER)),
            Ok(true),
            "恢复后必须真正可保护（不是仅回了 ACK）"
        );
        // 恢复后再来同一状态：幂等 Ok(false)，不重复 installed。
        assert_eq!(
            super::apply_direct_group_state_v2(
                &receiver,
                &first,
                &[],
                None,
                MEMBER,
                &actors.member,
                |_| panic!("已恢复到有效当前群钥后，同一状态重放必须幂等 Ok(false)"),
            ),
            Ok(false)
        );

        // 群主 A 离线、由当前成员 ADMIN_A 转发 A 签名的同一状态：缺失的 gk 同样恢复。
        receiver
            .execute("DELETE FROM settings WHERE key = ?1", [format!("gk:{GROUP}")])
            .unwrap();
        let admin_key = actors.admin_a.ed25519_public_b64();
        let installed_forwarded = std::cell::Cell::new(None);
        assert_eq!(
            super::apply_direct_group_state_v2(
                &receiver,
                &first,
                &[],
                Some((ADMIN_A, admin_key.as_str())),
                MEMBER,
                &actors.member,
                |key| installed_forwarded.set(Some(key)),
            ),
            Ok(true),
            "转发重送的同一状态也必须从本机 key_wrap 恢复（不依赖签发者在线）"
        );
        assert_eq!(installed_forwarded.get(), Some([1u8; 32]));
        assert_eq!(get_setting(&receiver, &format!("gk:{GROUP}")), Some(correct_b64));
        assert_eq!(stored_raw(&receiver), raw_before);
        assert_eq!(untouched_state_snapshot(&receiver), before_surface);
        assert_eq!(
            super::group_v2_active(&receiver, GROUP, MEMBER, &member_key(&actors, MEMBER)),
            Ok(true)
        );

        // 群主（当前 creator/签发者）本地缺钥保持既有 fail-closed：不从同状态重送自愈，
        // 且必须返回 Err（不能 Ok(false) 假 ACK）。
        let owner_receiver = conn_with_legacy_group(&actors);
        assert_eq!(
            super::apply_direct_group_state_v2(
                &owner_receiver,
                &first,
                &[],
                None,
                OWNER,
                &actors.owner,
                |_| {},
            ),
            Ok(true),
            "夹具：群主先正常接受 v1 并安装 K1"
        );
        let owner_raw_before = stored_raw(&owner_receiver);
        owner_receiver
            .execute("DELETE FROM settings WHERE key = ?1", [format!("gk:{GROUP}")])
            .unwrap();
        let owner_installed = std::cell::Cell::new(None);
        let owner_err = super::apply_direct_group_state_v2(
            &owner_receiver,
            &first,
            &[],
            None,
            OWNER,
            &actors.owner,
            |key| owner_installed.set(Some(key)),
        )
        .expect_err("群主缺当前钥 + 同一状态必须 fail closed，不得自愈或假 ACK");
        assert!(owner_err.contains("local creator"), "{owner_err}");
        assert_eq!(owner_installed.get(), None, "群主 fail-closed 不得安装/缓存旧钥");
        assert_eq!(
            get_setting(&owner_receiver, &format!("gk:{GROUP}")),
            None,
            "群主缺钥保持空（既有场景 20 语义：不发布无钥状态/不发送待发文件）"
        );
        assert_eq!(stored_raw(&owner_receiver), owner_raw_before, "群主 fail-closed 不得改签名状态");
        assert_eq!(
            super::group_v2_active(&owner_receiver, GROUP, OWNER, &member_key(&actors, OWNER)),
            Ok(false)
        );
    }

    /// 同一状态 + 错误 32 字节当前群钥（且错误轮换把正确钥标记成退役、epoch 写错）：
    /// 用签名状态里的 canonical 钥替换，退役错误钥、清掉恢复钥的陈旧退役标记、校正 epoch；
    /// 状态/名册/群名/提示/版本逐字不变，错误钥不再能充当保护。
    #[test]
    fn duplicate_state_replaces_wrong_32_byte_key_retires_it_and_restores_epoch() {
        let actors = GroupActors::generate();
        let sender = sender_with_online_key(&actors);
        let first = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        let receiver = anchored_receiver(&actors, &first);
        remember_members(&receiver, &actors);
        let before_surface = untouched_state_snapshot(&receiver);
        let raw_before = stored_raw(&receiver);
        let correct_b64 = STANDARD.encode([1u8; 32]);
        let wrong_b64 = STANDARD.encode([9u8; 32]);
        set_setting(&receiver, &format!("gk:{GROUP}"), &wrong_b64).unwrap();
        // 模拟错误轮换：把正确的 K1 记成退役，并把 epoch 写成与签名状态不一致的值。
        set_setting(
            &receiver,
            &super::retired_key_slot(GROUP, &correct_b64),
            "1",
        )
        .unwrap();
        set_setting(&receiver, &format!("gk-epoch:{GROUP}"), "7").unwrap();
        assert_eq!(
            super::group_v2_active(&receiver, GROUP, MEMBER, &member_key(&actors, MEMBER)),
            Ok(false),
            "错误 32 字节钥/错误 epoch 不得被判为有效保护"
        );
        let installed = std::cell::Cell::new(None);
        assert_eq!(
            super::apply_direct_group_state_v2(
                &receiver,
                &first,
                &[],
                None,
                MEMBER,
                &actors.member,
                |key| installed.set(Some(key)),
            ),
            Ok(true),
            "同一状态 + 错误 32 字节当前钥必须恢复并 Ok(true)"
        );
        assert_eq!(installed.get(), Some([1u8; 32]));
        assert_eq!(
            get_setting(&receiver, &format!("gk:{GROUP}")),
            Some(correct_b64.clone()),
            "当前群钥必须替换为签名状态解封出的规范 base64"
        );
        assert_eq!(
            get_setting(&receiver, &format!("gk-epoch:{GROUP}")),
            Some("1".to_string()),
            "gk-epoch 必须校正为 state.key_epoch"
        );
        assert!(
            get_setting(&receiver, &super::retired_key_slot(GROUP, &wrong_b64))
                .is_some(),
            "错误 32 字节钥必须被登记退役"
        );
        assert!(
            get_setting(&receiver, &super::retired_key_slot(GROUP, &correct_b64))
                .is_none(),
            "签名状态认证的恢复钥不得被陈旧退役标记继续拦住"
        );
        assert_eq!(stored_raw(&receiver), raw_before, "恢复不得推进 state_version/改状态字节");
        assert_eq!(
            untouched_state_snapshot(&receiver),
            before_surface,
            "恢复不得重写名册/群名/管理员/会话/提示/departed/leave/transfer"
        );
        assert_eq!(
            super::group_v2_active(&receiver, GROUP, MEMBER, &member_key(&actors, MEMBER)),
            Ok(true),
            "恢复后错误钥不再充当保护，正确钥 + epoch 生效"
        );
        assert_eq!(
            super::apply_direct_group_state_v2(
                &receiver,
                &first,
                &[],
                None,
                MEMBER,
                &actors.member,
                |_| panic!("错误钥已被替换后，同一状态重放必须幂等 Ok(false)"),
            ),
            Ok(false)
        );
    }

    /// 恢复写入失败：返回 Err、不调用 installed（上层不会发成功 ACK）、事务回滚（gk 仍缺失、
    /// 状态/名册原样）；故障解除后同一帧重试可成功恢复。
    #[test]
    fn duplicate_state_key_recovery_write_failure_is_err_and_retryable() {
        let actors = GroupActors::generate();
        let sender = sender_with_online_key(&actors);
        let first = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        let receiver = anchored_receiver(&actors, &first);
        remember_members(&receiver, &actors);
        let before_surface = untouched_state_snapshot(&receiver);
        let raw_before = stored_raw(&receiver);
        let correct_b64 = STANDARD.encode([1u8; 32]);
        receiver
            .execute("DELETE FROM settings WHERE key = ?1", [format!("gk:{GROUP}")])
            .unwrap();
        // 写 gk-epoch（恢复事务的最后一步）时失败 ⇒ 同事务里的 gk 写入也必须回滚。
        receiver
            .execute_batch(
                "CREATE TRIGGER fail_recover_epoch BEFORE INSERT ON settings
                 WHEN NEW.key='gk-epoch:group-v2' BEGIN SELECT RAISE(ABORT, 'disk failure'); END;",
            )
            .unwrap();
        let installed = std::cell::Cell::new(None);
        let failed = super::apply_direct_group_state_v2(
            &receiver,
            &first,
            &[],
            None,
            MEMBER,
            &actors.member,
            |key| installed.set(Some(key)),
        );
        assert!(failed.is_err(), "恢复写入失败必须返回 Err（上层因此不发成功 ACK）");
        assert_eq!(installed.get(), None, "写入失败不得调用 installed 更新运行时缓存");
        assert_eq!(
            get_setting(&receiver, &format!("gk:{GROUP}")),
            None,
            "恢复事务失败必须回滚已写的 gk"
        );
        assert_eq!(stored_raw(&receiver), raw_before, "失败不得改签名状态");
        assert_eq!(untouched_state_snapshot(&receiver), before_surface, "失败不得改名册/提示等");
        receiver.execute_batch("DROP TRIGGER fail_recover_epoch").unwrap();
        let installed_retry = std::cell::Cell::new(None);
        assert_eq!(
            super::apply_direct_group_state_v2(
                &receiver,
                &first,
                &[],
                None,
                MEMBER,
                &actors.member,
                |key| installed_retry.set(Some(key)),
            ),
            Ok(true),
            "故障解除后同一状态重试必须成功恢复并 Ok(true)"
        );
        assert_eq!(installed_retry.get(), Some([1u8; 32]));
        assert_eq!(get_setting(&receiver, &format!("gk:{GROUP}")), Some(correct_b64));
        assert_eq!(stored_raw(&receiver), raw_before);
        assert_eq!(untouched_state_snapshot(&receiver), before_surface);
        assert_eq!(
            super::group_v2_active(&receiver, GROUP, MEMBER, &member_key(&actors, MEMBER)),
            Ok(true)
        );
    }

    /// 错误 32 字节 `gk:` 不能把本来用正确 K1 封好的待发 outbox / gfk 误判损坏：恢复重封
    /// 先按错误旧钥解，失败再按恢复钥解；已用恢复钥封好的队列保留（重封到恢复钥），只有
    /// 两把钥都解不开才按既有损坏隔离。
    #[test]
    fn duplicate_state_wrong_key_recovery_preserves_k1_sealed_outbox_and_gfk() {
        let actors = GroupActors::generate();
        let sender = sender_with_online_key(&actors);
        let first = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        let receiver = anchored_receiver(&actors, &first);
        let correct = [1u8; 32];
        let wrong = [9u8; 32];
        // 待发 outbox：一条用正确 K1 封好的群 Gossip 帧（payload 与 group_reseal 都应由恢复
        // 路径保留可解）；错误 `gk:` 只是设置层被写坏，不代表这条队列也坏了。
        let outbox_payload = serde_json::to_string(&crate::protocol::Message::Gossip {
            envelope: crate::protocol::GossipEnvelope {
                message_id: "m-recover".into(),
                nonce: "n-recover".into(),
                sender_id: MEMBER.into(),
                sender_pubkey: actors.member.x25519_public_b64(),
                sender_ed25519: actors.member.ed25519_public_b64(),
                sender_sig: "sig".into(),
                ttl: 3,
                kind: crate::protocol::GossipKind::Group,
                group_id: Some(GROUP.into()),
                group_name: None,
                group_creator: None,
                group_members: Vec::new(),
                payload: STANDARD.encode(crate::crypto::seal_symmetric(&correct, b"clear").unwrap()),
                ts: 1,
                seq: 1,
                encrypted: true,
                target: None,
                delivery_origin: None,
                origin_sig: None,
                relay_replay: None,
                group_reseal: None,
            },
        })
        .unwrap();
        super::insert_group_outbox(&receiver, "m-recover", GROUP, ADMIN_A, &outbox_payload).unwrap();
        // 待发群文件的 gfk：同样用正确 K1 封住 32 字节 file_key。
        let file_key = [5u8; 32];
        let gfk_name = "gfk:t-recover";
        let gfk_before = STANDARD.encode(crate::crypto::seal_symmetric(&correct, &file_key).unwrap());
        receiver
            .execute(
                "INSERT INTO group_files(transfer_id,group_id,sender_id,name,size,sha256,status,created_at)
                 VALUES('t-recover',?1,?2,'f.bin',1,'sha','pending',1)",
                rusqlite::params![GROUP, MEMBER],
            )
            .unwrap();
        set_setting(&receiver, gfk_name, &gfk_before).unwrap();
        set_setting(&receiver, &format!("gk:{GROUP}"), &STANDARD.encode(wrong)).unwrap();
        set_setting(&receiver, &format!("gk-epoch:{GROUP}"), "7").unwrap();
        let raw_before = stored_raw(&receiver);
        let roster_before = get_group_checked(&receiver, GROUP).unwrap().unwrap().members;
        assert_eq!(
            super::apply_direct_group_state_v2(
                &receiver,
                &first,
                &[],
                None,
                MEMBER,
                &actors.member,
                |key| assert_eq!(key, correct),
            ),
            Ok(true)
        );
        let row_status: String = receiver
            .query_row(
                "SELECT status FROM group_outbox WHERE msg_id='m-recover' AND peer_id=?1",
                [ADMIN_A],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(row_status, "pending", "K1 封好的待发 outbox 不得被错误 gk 误判为损坏");
        let stored_payload: String = receiver
            .query_row(
                "SELECT payload FROM group_outbox WHERE msg_id='m-recover' AND peer_id=?1",
                [ADMIN_A],
                |r| r.get(0),
            )
            .unwrap();
        let crate::protocol::Message::Gossip { envelope } =
            serde_json::from_str(&stored_payload).unwrap()
        else {
            panic!("恢复后 outbox payload 仍是 Gossip 帧");
        };
        let body = envelope
            .group_reseal
            .as_ref()
            .map(|v| v.0.as_str())
            .unwrap_or(&envelope.payload);
        let clear = crate::crypto::open_symmetric(
            &correct,
            &STANDARD.decode(body).unwrap(),
        )
        .expect("恢复后待发帧必须能用 K1 解开");
        assert_eq!(clear, b"clear");
        assert_eq!(
            crate::crypto::open_symmetric(&wrong, &STANDARD.decode(body).unwrap()),
            None,
            "重封后的待发帧不得还能被错误旧钥解开"
        );
        let gfk_after = get_setting(&receiver, gfk_name).expect("gfk 必须保留");
        let opened = crate::crypto::open_symmetric(&correct, &STANDARD.decode(&gfk_after).unwrap())
            .expect("恢复后 gfk 必须能用 K1 解出 file_key");
        assert_eq!(opened.as_slice(), &file_key);
        assert_eq!(
            crate::crypto::open_symmetric(&wrong, &STANDARD.decode(&gfk_after).unwrap()),
            None,
            "gfk 重封后不得还能被错误旧钥解开"
        );
        assert!(
            get_setting(&receiver, &super::retired_key_slot(GROUP, &STANDARD.encode(wrong)))
                .is_some(),
            "错误旧钥必须退役"
        );
        assert_eq!(stored_raw(&receiver), raw_before, "outbox/gfk 重封不得改签名状态");
        assert_eq!(
            get_group_checked(&receiver, GROUP).unwrap().unwrap().members,
            roster_before,
            "outbox/gfk 重封不得改名册"
        );
        assert_eq!(
            super::group_v2_active(&receiver, GROUP, MEMBER, &member_key(&actors, MEMBER)),
            Ok(false),
            "该夹具未补齐对端 v2att（只测队列/文件重封语义），不把 active 断言混进来"
        );
    }

    // -----------------------------------------------------------------------
    // 2026-12-25 发布阻塞项：签名退群证明（无证明转告不得改 v2 成员表）
    // -----------------------------------------------------------------------

    /// 证明绑定域/群/设备/邀请批次/状态版本/事件 id，且验签公钥必须来自已接受签名状态里
    /// 该成员的有效自证；群主按当前邀请批次 + 幂等 event 校验，非群主按状态版本新鲜度校验。
    #[test]
    fn signed_leave_proof_binds_group_member_invitation_state_and_signature() {
        let actors = GroupActors::generate();
        let conn = active_conn(&actors);
        let member_proof = |invitation: u64, state_version: u64, event: &str| {
            crate::e2ee_v2::sign_group_member_leave_v2(
                &actors.member,
                MEMBER,
                GROUP,
                invitation,
                state_version,
                event,
            )
        };
        let verify = |proof: &crate::e2ee_v2::GroupMemberLeaveProofV2,
                      reported_from: &str,
                      reporter: &str,
                      me: &str| {
            super::verify_group_member_leave_proof(
                &conn,
                GROUP,
                reported_from,
                reporter,
                proof,
                me,
                &member_key(&actors, me),
            )
        };

        // 群主：邀请批次 0、状态版本 <= 已接受状态（3）的合法证明通过；当前成员可转告。
        let good = member_proof(0, 2, "evt-good");
        assert_eq!(
            verify(&good, MEMBER, MEMBER, OWNER),
            Ok(super::LeaveProofStatus::Valid),
            "群主必须接受签名有效、当前成员、当前邀请批次、非未来状态的退群证明"
        );
        assert_eq!(
            verify(&good, MEMBER, ADMIN_A, OWNER),
            Ok(super::LeaveProofStatus::Valid),
            "当前成员转告原始证明必须通过"
        );
        assert!(
            verify(&good, MEMBER, NEWCOMER, OWNER).is_err(),
            "非当前成员不能转告他人退群"
        );

        // 群主自己是 creator，不能走退群：即使拿着自己签的证明也必须拒。
        let owner_proof = crate::e2ee_v2::sign_group_member_leave_v2(
            &actors.owner,
            OWNER,
            GROUP,
            0,
            3,
            "evt-owner",
        );
        assert!(verify(&owner_proof, OWNER, OWNER, OWNER).is_err());

        // 帧里的 from 必须与证明绑定的设备一致。
        assert!(
            verify(&good, ADMIN_A, ADMIN_A, OWNER).is_err(),
            "from 与 proof.device_id 不一致必须拒"
        );
        // 证明的 group_id 必须是本群（签名字段被改也会失效）。
        let mut other_group = good.clone();
        other_group.group_id = "other-group".into();
        assert!(verify(&other_group, MEMBER, MEMBER, OWNER).is_err());
        // 由错误私钥签（冒用 MEMBER 身份）必须被状态自证公钥验签拒绝，
        // 不论签名者是普通成员还是管理员。
        for forger in [&actors.admin_a, &actors.admin_b, &actors.owner] {
            let forged = crate::e2ee_v2::sign_group_member_leave_v2(
                forger,
                MEMBER,
                GROUP,
                0,
                2,
                "evt-forged",
            );
            assert!(verify(&forged, MEMBER, MEMBER, OWNER).is_err());
        }

        // 任一绑定字段被篡改（不重签）都必须验签失败。
        let tampered: Vec<(&str, crate::e2ee_v2::GroupMemberLeaveProofV2)> = vec![
            ("group_id", {
                let mut p = good.clone();
                p.group_id = "other-group".into();
                p
            }),
            ("device_id", {
                let mut p = good.clone();
                p.device_id = ADMIN_A.into();
                p
            }),
            ("invitation_number", {
                let mut p = good.clone();
                p.invitation_number = 1;
                p
            }),
            ("state_version", {
                let mut p = good.clone();
                p.state_version = 3;
                p
            }),
            ("event_id", {
                let mut p = good.clone();
                p.event_id = "evt-other".into();
                p
            }),
            ("sig", {
                let mut p = good.clone();
                p.sig = crate::crypto::Identity::generate().sign_b64(b"other");
                p
            }),
        ];
        for (field, bad) in tampered {
            assert!(
                verify(&bad, if field == "device_id" { ADMIN_A } else { MEMBER }, MEMBER, OWNER)
                    .is_err(),
                "篡改 {field} 后必须不能通过群主校验"
            );
        }

        // 未来 state_version（4 > 已接受 3）拒绝；0 也拒绝。
        assert!(verify(&member_proof(0, 4, "evt-future"), MEMBER, MEMBER, OWNER).is_err());
        assert!(verify(&member_proof(0, 0, "evt-zero"), MEMBER, MEMBER, OWNER).is_err());

        // 旧邀请批次：当前 gk-invite=1 时，旧批次 0 的证明失效；当前批次 1 的新证明通过。
        set_setting(
            &conn,
            &format!("gk-invite:{}:{GROUP}{MEMBER}", GROUP.len()),
            "1",
        )
        .unwrap();
        assert!(
            verify(&member_proof(0, 2, "evt-old-batch"), MEMBER, MEMBER, OWNER).is_err(),
            "重邀后旧批次证明必须失效（旧 event 即使没处理过也不能移除当前成员）"
        );
        assert_eq!(
            verify(&member_proof(1, 2, "evt-new-batch"), MEMBER, MEMBER, OWNER),
            Ok(super::LeaveProofStatus::Valid),
            "当前邀请批次的新证明必须通过"
        );

        // 非群主读不到群主的邀请计数：以「证明 state_version == 本机已接受版本」作新鲜度闸；
        // 旧版本证明在非群主这里也不被接受（重邀后旧批次证明不能先在本机删掉已重邀成员）。
        assert_eq!(
            verify(&member_proof(0, 3, "evt-nonowner"), MEMBER, MEMBER, ADMIN_A),
            Ok(super::LeaveProofStatus::Valid)
        );
        assert!(
            verify(&member_proof(0, 2, "evt-nonowner-old"), MEMBER, MEMBER, ADMIN_A).is_err(),
            "非群主只能接受与本机已接受状态同版本的新鲜证明"
        );
        // 非群主也不接受冒充者的转告。
        assert!(verify(&good, MEMBER, NEWCOMER, ADMIN_A).is_err());
        // 本地身份与状态自证不一致（换过身份/非成员）⇒ fail closed。
        assert!(
            super::verify_group_member_leave_proof(
                &conn,
                GROUP,
                MEMBER,
                MEMBER,
                &good,
                NEWCOMER,
                &member_key(&actors, NEWCOMER),
            )
            .is_err()
        );
    }

    /// 原始证明原样保存/原样取回；坏 JSON fail closed；event_id 幂等；新证明覆盖同成员旧证明。
    #[test]
    fn leave_proof_store_preserves_original_and_event_id_is_idempotent() {
        let actors = GroupActors::generate();
        let conn = active_conn(&actors);
        let first = crate::e2ee_v2::sign_group_member_leave_v2(
            &actors.member,
            MEMBER,
            GROUP,
            0,
            3,
            "evt-first",
        );
        let second = crate::e2ee_v2::sign_group_member_leave_v2(
            &actors.member,
            MEMBER,
            GROUP,
            0,
            3,
            "evt-second",
        );
        assert_eq!(
            super::verify_group_member_leave_proof(
                &conn,
                GROUP,
                MEMBER,
                MEMBER,
                &first,
                OWNER,
                &member_key(&actors, OWNER),
            ),
            Ok(super::LeaveProofStatus::Valid)
        );
        super::remember_group_leave_proof(&conn, GROUP, &first).unwrap();
        assert_eq!(
            super::group_leave_proof_for(&conn, GROUP, MEMBER).unwrap(),
            Some(first.clone()),
            "转告必须取回原始证明（逐字段一致，不重签）"
        );
        // 同成员第二次退群的新证明覆盖旧证明；旧 event 不再作为转告候选。
        super::remember_group_leave_proof(&conn, GROUP, &second).unwrap();
        assert_eq!(
            super::group_leave_proof_for(&conn, GROUP, MEMBER).unwrap(),
            Some(second.clone())
        );
        assert_eq!(super::group_leave_proofs(&conn, GROUP).unwrap().len(), 1);

        // 群主已处理 event：同一 event 再次校验返回 DuplicateEvent（幂等，不重复移除/轮换）。
        super::remember_group_leave_event(&conn, GROUP, &second.event_id).unwrap();
        assert!(super::leave_event_is_applied(&conn, GROUP, &second.event_id).unwrap());
        assert_eq!(
            super::verify_group_member_leave_proof(
                &conn,
                GROUP,
                MEMBER,
                MEMBER,
                &second,
                OWNER,
                &member_key(&actors, OWNER),
            ),
            Ok(super::LeaveProofStatus::DuplicateEvent),
            "重复 event_id 必须被识别为重复，不得再次处理/轮换"
        );
        // 重复登记同一 event 不重复增长；不同 event 追加。
        super::remember_group_leave_event(&conn, GROUP, &second.event_id).unwrap();
        assert_eq!(
            super::group_leave_events_applied(&conn, GROUP).unwrap(),
            vec![second.event_id.clone()]
        );
        super::remember_group_leave_event(&conn, GROUP, "evt-other").unwrap();
        assert_eq!(super::group_leave_events_applied(&conn, GROUP).unwrap().len(), 2);

        // 坏存储 fail closed：不折成空列表放行，也不在转告时静默发无证明帧。
        set_setting(&conn, &format!("gsv2-leave-proofs:{GROUP}"), "{not-json").unwrap();
        assert!(super::group_leave_proofs(&conn, GROUP).is_err());
        assert!(super::group_leave_proof_for(&conn, GROUP, MEMBER).is_err());
        assert!(super::remember_group_leave_proof(&conn, GROUP, &first).is_err());
        set_setting(&conn, &format!("gsv2-leave-applied:{GROUP}"), "{not-json").unwrap();
        assert!(super::group_leave_events_applied(&conn, GROUP).is_err());
        assert!(super::leave_event_is_applied(&conn, GROUP, "evt-first").is_err());
        assert!(super::remember_group_leave_event(&conn, GROUP, "evt-new").is_err());
        let verify_result = super::verify_group_member_leave_proof(
            &conn,
            GROUP,
            MEMBER,
            MEMBER,
            &first,
            OWNER,
            &member_key(&actors, OWNER),
        );
        assert!(verify_result.is_err(), "已处理事件表损坏时必须 fail closed，不能当 Valid");
    }

    /// 退群者本机：从已接受状态生成证明（绑定当前 invitation/state_version/随机 event_id），
    /// 保存后可在重启后原样取回；换身份/群主/legacy 群的边界符合约定。
    #[test]
    fn self_leave_proof_binds_current_state_and_survives_persistence() {
        let actors = GroupActors::generate();
        let conn = active_conn(&actors);
        // 本机作为普通成员看到的邀请批次（群主 grant 的 gk-seen 槽位）——先为 0，
        // 更新后生成的新证明绑定新批次。
        let built = super::build_self_leave_proof(&conn, GROUP, MEMBER, &actors.member)
            .unwrap()
            .expect("已接受 v2 状态的成员必须能生成证明");
        assert_eq!(built.group_id, GROUP);
        assert_eq!(built.device_id, MEMBER);
        assert_eq!(built.invitation_number, 0);
        assert_eq!(built.state_version, 3);
        assert!(!built.event_id.is_empty());
        assert_eq!(
            super::verify_group_member_leave_proof(
                &conn,
                GROUP,
                MEMBER,
                MEMBER,
                &built,
                OWNER,
                &member_key(&actors, OWNER),
            ),
            Ok(super::LeaveProofStatus::Valid)
        );
        super::remember_group_leave_self_proof(&conn, GROUP, &built).unwrap();
        assert_eq!(
            super::self_group_leave_proof(&conn, GROUP).unwrap(),
            Some(built.clone()),
            "删除本地群/重启后必须能原样取回同一份证明重发"
        );
        // 两次生成的 event_id 必须不同（随机唯一）。
        let again = super::build_self_leave_proof(&conn, GROUP, MEMBER, &actors.member)
            .unwrap()
            .unwrap();
        assert_ne!(again.event_id, built.event_id);

        // 本机为群主：不得生成/走退群证明（必须先转让）。
        assert!(super::build_self_leave_proof(&conn, GROUP, OWNER, &actors.owner).is_err());
        // 身份与状态自证不一致（换了钥）⇒ 不能签出会被当前状态承认的证明。
        assert!(super::build_self_leave_proof(&conn, GROUP, MEMBER, &actors.admin_a).is_err());
        // 收到新的退群证明后，self 保存的证明与收到的证明分开存；坏 self 存储读失败。
        set_setting(&conn, &format!("gsv2-leave-self:{GROUP}"), "{not-json").unwrap();
        assert!(super::self_group_leave_proof(&conn, GROUP).is_err());
        super::clear_group_leave_self_proof(&conn, GROUP).unwrap();
        assert_eq!(super::self_group_leave_proof(&conn, GROUP).unwrap(), None);

        // 真 legacy 群（无已接受 gsv2）⇒ 不生成证明（走旧的无证明直接通道）。
        let legacy = conn_with_legacy_group(&actors);
        assert_eq!(
            super::build_self_leave_proof(&legacy, GROUP, MEMBER, &actors.member),
            Ok(None)
        );
    }

    /// 旧批次证明在「重邀后」失效；新批次当前证明有效；群主转让后新群主仍能处理合法退群。
    #[test]
    fn old_batch_leave_proof_is_invalid_after_rejoin_and_transfer_still_handles_valid_leave() {
        let actors = GroupActors::generate();
        let conn = active_conn(&actors);
        let old = crate::e2ee_v2::sign_group_member_leave_v2(
            &actors.member,
            MEMBER,
            GROUP,
            0,
            2,
            "evt-before-rejoin",
        );
        let owner_verify = |proof: &crate::e2ee_v2::GroupMemberLeaveProofV2, me: &str| {
            super::verify_group_member_leave_proof(
                &conn,
                GROUP,
                MEMBER,
                MEMBER,
                proof,
                me,
                &member_key(&actors, me),
            )
        };
        assert_eq!(
            owner_verify(&old, OWNER),
            Ok(super::LeaveProofStatus::Valid)
        );

        // 1) 群主处理退群并发布 v4（不含 MEMBER）。不登记 old event，单独验证邀请批次闸。
        let v4 = actors.owner_signed(|s| {
            s.state_version = 4;
            s.members.retain(|m| m != MEMBER);
            s.v2_members.retain(|a| a.device_id != MEMBER);
            s.key_wraps.retain(|w| w.member_id != MEMBER);
        });
        assert_eq!(accept_group_state_v2(&conn, &v4), Ok(()));
        assert!(get_group_checked(&conn, GROUP).unwrap().unwrap().members.iter().all(|m| m != MEMBER));

        // 2) 既有 gk-invite 重邀：成员表加回 + 邀请批次 0→1；再接受含 MEMBER 的 v5。
        super::invite_group_member(&conn, GROUP, MEMBER, OWNER).unwrap();
        assert_eq!(
            super::invitation_number(&conn, GROUP, MEMBER).unwrap(),
            1,
            "显式重邀必须推进邀请批次"
        );
        let v5 = actors.owner_signed(|s| s.state_version = 5);
        assert_eq!(accept_group_state_v2(&conn, &v5), Ok(()));
        assert!(get_group_checked(&conn, GROUP).unwrap().unwrap().members.iter().any(|m| m == MEMBER));

        // 旧批次证明（invitation=0）在重邀后必须失效——即使它状态版本更低、签名/成员都合法。
        let stale = owner_verify(&old, OWNER);
        assert!(
            stale.is_err(),
            "重邀后旧批次证明必须无效，不得凭旧证明再次移除当前成员: {stale:?}"
        );
        let stale_text = format!("{stale:?}");
        assert!(
            stale_text.contains("invitation batch"),
            "拒绝原因必须指向旧邀请批次而不是含糊失败: {stale_text}"
        );

        // 新批次证明（invitation=1、当前状态版本或更早）必须被接受。
        let fresh = crate::e2ee_v2::sign_group_member_leave_v2(
            &actors.member,
            MEMBER,
            GROUP,
            1,
            5,
            "evt-after-rejoin",
        );
        assert_eq!(
            owner_verify(&fresh, OWNER),
            Ok(super::LeaveProofStatus::Valid),
            "重邀后的当前批次新证明必须有效"
        );
        let earlier_state_but_current_batch = crate::e2ee_v2::sign_group_member_leave_v2(
            &actors.member,
            MEMBER,
            GROUP,
            1,
            4,
            "evt-earlier-state",
        );
        assert_eq!(
            owner_verify(&earlier_state_but_current_batch, OWNER),
            Ok(super::LeaveProofStatus::Valid),
            "群主在退群者签名后只要还没重邀/重排批次，较早 state_version 的合法证明仍应被接受（避免无关状态推进把合法退群永久卡死）"
        );

        // 3) 群主转让 OWNER → ADMIN_A：新群主（ADMIN_A 身份）仍能验证/处理合法退群。
        let transfer = actors.owner_signed(|s| {
            s.state_version = 6;
            s.creator = ADMIN_A.to_string();
            s.admins.retain(|a| a != ADMIN_A);
        });
        assert_eq!(accept_group_state_v2(&conn, &transfer), Ok(()));
        assert_eq!(
            get_group_checked(&conn, GROUP).unwrap().unwrap().creator,
            ADMIN_A,
            "转让后本地 creator 必须是新群主"
        );
        let to_new_owner = super::verify_group_member_leave_proof(
            &conn,
            GROUP,
            MEMBER,
            MEMBER,
            &fresh,
            ADMIN_A,
            &member_key(&actors, ADMIN_A),
        );
        assert_eq!(
            to_new_owner,
            Ok(super::LeaveProofStatus::Valid),
            "群主转让后，新群主仍必须能验证并处理合法成员退群（旧批次证明仍按邀请批次闸拒绝）"
        );
        assert!(
            super::verify_group_member_leave_proof(
                &conn,
                GROUP,
                MEMBER,
                MEMBER,
                &old,
                ADMIN_A,
                &member_key(&actors, ADMIN_A),
            )
            .is_err(),
            "转让后旧批次证明仍必须无效"
        );
        // 旧群主 A 已不是 creator：本条走非群主新鲜度闸（状态版本 5 < 当前 6 被拒）。
        assert!(
            super::verify_group_member_leave_proof(
                &conn,
                GROUP,
                MEMBER,
                MEMBER,
                &fresh,
                OWNER,
                &member_key(&actors, OWNER),
            )
            .is_err()
        );
    }

    /// 2026-12-25 发布阻塞项：邀请批次随群主签名的状态/转让链传递，新群主据此校验退群证明。
    ///
    /// 旧群主 A 重邀 C（`gk-invite:C=1`）后把群转让给离线期间只持有旧格式 v3 锚点的 B；
    /// B 接受转让后从签名状态补种 `gk-invite:C=1`，旧批次 0 的证明被拒、当前批次 1 的
    /// 证明通过；B 再重邀 C（1→2）并签发新状态后，批次 1 的旧证明失效、批次 2 通过。
    #[test]
    fn transfer_carries_current_invite_batches_to_new_owner_and_gates_leave_proofs() {
        let actors = GroupActors::generate();
        // ── 旧群主 A：v1 四成员批次全 0；移除 C；显式重邀 C（批次 1）→ v3 携带 C:1；
        //    再转让 A→B（v4，仍由 A 签发）。
        let sender = mem_with_schema();
        seed_online_sender(&sender, &actors);
        set_setting(&sender, &format!("gk-epoch:{GROUP}"), "2").unwrap();
        let first = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        assert_eq!(first.state.state_version, 1);
        assert_eq!(first.state.invite_batches.get(MEMBER), Some(&0));
        assert_eq!(first.state.invite_batches.len(), 4, "新状态必须带齐四名当前成员的批次");
        assert!(first.state.invite_batches.contains_key(ADMIN_A));
        super::remove_group_member(&sender, GROUP, MEMBER).unwrap();
        let without_member =
            super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
                .unwrap()
                .unwrap()
                .0;
        assert!(!without_member.state.invite_batches.contains_key(MEMBER));
        assert_eq!(without_member.state.invite_batches.len(), 3);
        super::invite_group_member(&sender, GROUP, MEMBER, OWNER).unwrap();
        assert_eq!(
            super::invitation_number(&sender, GROUP, MEMBER).unwrap(),
            1,
            "显式重邀必须推进旧群主本机账本"
        );
        let reinvited = super::prepare_owner_group_state_v2(&sender, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        assert_eq!(reinvited.state.state_version, 3);
        assert_eq!(
            reinvited.state.invite_batches.get(MEMBER),
            Some(&1),
            "重邀后的当前批次必须进新签名状态"
        );
        assert_eq!(reinvited.state.invite_batches.get(OWNER), Some(&0));
        let tx = sender.unchecked_transaction().unwrap();
        super::sign_group_transfer_v2(&tx, GROUP, OWNER, &actors.owner, ADMIN_A).unwrap();
        super::set_group_creator(&tx, GROUP, ADMIN_A).unwrap();
        tx.commit().unwrap();
        let transfer = get_group_state_v2(&sender, GROUP).unwrap().unwrap();
        assert_eq!(transfer.issuer, OWNER);
        assert_eq!(transfer.state.creator, ADMIN_A);
        assert_eq!(transfer.state.state_version, 4);
        assert_eq!(
            transfer.state.invite_batches.get(MEMBER),
            Some(&1),
            "转让状态必须保留旧群主签过的当前批次"
        );
        assert_eq!(transfer.state.invite_batches.len(), 4);
        assert_eq!(
            super::group_transfers_v2(&sender, GROUP).unwrap().last(),
            Some(&transfer),
            "转让链必须原样保留带批次的转让封套"
        );
        assert_eq!(super::validate_group_state_v2(&transfer), Ok(()));

        // ── 新群主 B：离线期间只持有旧格式 v3 锚点（无 invite_batches），本机 gk-invite:C=0。
        let receiver = mem_with_schema();
        seed_online_sender(&receiver, &actors);
        set_setting(&receiver, &format!("gk-epoch:{GROUP}"), "2").unwrap();
        assert_eq!(accept_group_state_v2(&receiver, &actors.initial()), Ok(()));
        assert!(get_group_state_v2(&receiver, GROUP)
            .unwrap()
            .unwrap()
            .state
            .invite_batches
            .is_empty());
        assert_eq!(
            super::invitation_number(&receiver, GROUP, MEMBER).unwrap(),
            0,
            "旧格式锚点不携带批次，B 本机账本仍为 0"
        );
        // 转让候选从 v3 旧锚点续接（issuer=A/creator=B），由真实接收入口解封并接受。
        assert_eq!(
            super::apply_direct_group_state_v2(
                &receiver,
                &transfer,
                &[],
                None,
                ADMIN_A,
                &actors.admin_a,
                |_| {},
            ),
            Ok(true)
        );
        let accepted = get_group_state_v2(&receiver, GROUP).unwrap().unwrap();
        assert_eq!(accepted.state.creator, ADMIN_A);
        assert_eq!(accepted.state.invite_batches.get(MEMBER), Some(&1));
        assert_eq!(
            super::invitation_number(&receiver, GROUP, MEMBER).unwrap(),
            1,
            "接受转让后新群主本机账本必须补种为 1"
        );
        assert_eq!(
            get_group_checked(&receiver, GROUP).unwrap().unwrap().creator,
            ADMIN_A
        );

        // 已接受转让状态的普通成员 C：签名状态已带 invite_batches[C]=1，但尚未收到
        // 新群主 B 的 grant，本机 gk-seen:B 仍缺省。它此刻生成的退群证明必须按已接受
        // 签名状态的批次 1（而不是陈旧的本地 gk-seen）签发，否则新群主会永久拒绝。
        let member_view = mem_with_schema();
        seed_online_sender(&member_view, &actors);
        set_setting(&member_view, &format!("gk-epoch:{GROUP}"), "2").unwrap();
        assert_eq!(
            accept_group_state_v2(&member_view, &actors.initial()),
            Ok(())
        );
        assert_eq!(
            super::self_invitation_number(&member_view, GROUP, ADMIN_A).unwrap(),
            0,
            "成员尚未收到新群主 grant，gk-seen:B 必须仍为 0"
        );
        assert_eq!(
            super::apply_direct_group_state_v2(
                &member_view,
                &transfer,
                &[],
                None,
                MEMBER,
                &actors.member,
                |_| {},
            ),
            Ok(true)
        );
        assert_eq!(
            super::invitation_number(&member_view, GROUP, MEMBER).unwrap(),
            1,
            "接受转让状态时必须从 invite_batches 补种本机邀请批次"
        );
        let self_proof =
            super::build_self_leave_proof(&member_view, GROUP, MEMBER, &actors.member)
                .unwrap()
                .expect("已接受 v2 状态必须生成签名退群证明");
        assert_eq!(
            self_proof.invitation_number, 1,
            "退群证明必须取已接受签名状态里的当前邀请批次，而不是陈旧的 gk-seen:B"
        );
        assert_eq!(
            super::verify_group_member_leave_proof(
                &receiver,
                GROUP,
                MEMBER,
                MEMBER,
                &self_proof,
                ADMIN_A,
                &member_key(&actors, ADMIN_A),
            ),
            Ok(super::LeaveProofStatus::Valid),
            "新群主 B 必须接受成员按签名状态批次生成的原始证明"
        );

        let verify_b = |proof: &crate::e2ee_v2::GroupMemberLeaveProofV2| {
            super::verify_group_member_leave_proof(
                &receiver,
                GROUP,
                MEMBER,
                MEMBER,
                proof,
                ADMIN_A,
                &member_key(&actors, ADMIN_A),
            )
        };
        let old0 = crate::e2ee_v2::sign_group_member_leave_v2(
            &actors.member,
            MEMBER,
            GROUP,
            0,
            4,
            "evt-old-0",
        );
        let cur1 = crate::e2ee_v2::sign_group_member_leave_v2(
            &actors.member,
            MEMBER,
            GROUP,
            1,
            4,
            "evt-cur-1",
        );
        let rejected0 = verify_b(&old0).unwrap_err();
        assert!(
            rejected0.contains("invitation batch 0 is not current (1)"),
            "旧批次 0 必须被拒且原因指向当前批次 1：{rejected0}"
        );
        assert_eq!(
            verify_b(&cur1),
            Ok(super::LeaveProofStatus::Valid),
            "新群主 B 必须接受 C 当前批次 1 的退群证明"
        );

        // ── 转让后 B 再重邀 C：移除 C → prepare v5（不含 C 的批次）→ 重邀（账本 1→2）
        //    → prepare v6 携带 C:2；旧批次 1/0 证明失效，当前批次 2 通过。
        super::remove_group_member(&receiver, GROUP, MEMBER).unwrap();
        let after_leave =
            super::prepare_owner_group_state_v2(&receiver, GROUP, ADMIN_A, &actors.admin_a)
                .unwrap()
                .unwrap()
                .0;
        assert_eq!(after_leave.state.state_version, 5);
        assert!(!after_leave.state.invite_batches.contains_key(MEMBER));
        super::invite_group_member(&receiver, GROUP, MEMBER, ADMIN_A).unwrap();
        assert_eq!(
            super::invitation_number(&receiver, GROUP, MEMBER).unwrap(),
            2,
            "转让后重邀必须从补种的批次 1 继续递增到 2"
        );
        let reinvited_b =
            super::prepare_owner_group_state_v2(&receiver, GROUP, ADMIN_A, &actors.admin_a)
                .unwrap()
                .unwrap()
                .0;
        assert_eq!(reinvited_b.state.state_version, 6);
        assert_eq!(reinvited_b.state.creator, ADMIN_A);
        assert_eq!(reinvited_b.state.invite_batches.get(MEMBER), Some(&2));
        assert!(crate::e2ee_v2::verify_group_state_envelope(&reinvited_b));
        assert_eq!(super::validate_group_state_v2(&reinvited_b), Ok(()));
        let stale1 = crate::e2ee_v2::sign_group_member_leave_v2(
            &actors.member,
            MEMBER,
            GROUP,
            1,
            6,
            "evt-stale-1",
        );
        let stale0 = crate::e2ee_v2::sign_group_member_leave_v2(
            &actors.member,
            MEMBER,
            GROUP,
            0,
            6,
            "evt-stale-0",
        );
        let cur2 = crate::e2ee_v2::sign_group_member_leave_v2(
            &actors.member,
            MEMBER,
            GROUP,
            2,
            6,
            "evt-cur-2",
        );
        for (label, proof) in [("batch0", &stale0), ("batch1", &stale1)] {
            let err = verify_b(proof).unwrap_err();
            assert!(
                err.contains("is not current (2)"),
                "重邀后 {label} 旧证明必须被拒：{err}"
            );
        }
        assert_eq!(
            verify_b(&cur2),
            Ok(super::LeaveProofStatus::Valid),
            "重邀后的当前批次 2 证明必须通过"
        );
    }

    /// 接受签名状态时批次只升不降；旧状态没有 `invite_batches` 时退群证明回退本机账本。
    #[test]
    fn accepting_states_seeds_invite_batches_without_lowering_and_legacy_states_fall_back() {
        let actors = GroupActors::generate();
        let conn = active_conn(&actors);
        let slot = format!("gk-invite:{}:{GROUP}{MEMBER}", GROUP.len());
        // active_conn 的 v3 旧状态没有 invite_batches：预期批次回退本机 gk-invite 账本。
        set_setting(&conn, &slot, "2").unwrap();
        let verify_owner = |proof: &crate::e2ee_v2::GroupMemberLeaveProofV2| {
            super::verify_group_member_leave_proof(
                &conn,
                GROUP,
                MEMBER,
                MEMBER,
                proof,
                OWNER,
                &member_key(&actors, OWNER),
            )
        };
        let legacy_current = crate::e2ee_v2::sign_group_member_leave_v2(
            &actors.member,
            MEMBER,
            GROUP,
            2,
            3,
            "evt-legacy-current",
        );
        let legacy_stale = crate::e2ee_v2::sign_group_member_leave_v2(
            &actors.member,
            MEMBER,
            GROUP,
            1,
            3,
            "evt-legacy-stale",
        );
        let err = verify_owner(&legacy_stale).unwrap_err();
        assert!(
            err.contains("invitation batch 1 is not current (2)"),
            "旧格式状态必须按本机账本 2 拒绝批次 1：{err}"
        );
        assert_eq!(
            verify_owner(&legacy_current),
            Ok(super::LeaveProofStatus::Valid),
            "旧格式状态回退本机账本时，当前批次 2 证明必须通过"
        );

        // 已有账本值 5 高于状态里的 1：接受只补种不回落。
        set_setting(&conn, &slot, "5").unwrap();
        let raised = actors.owner_signed(|s| {
            s.state_version = 4;
            s.invite_batches.insert(MEMBER.into(), 1);
        });
        assert_eq!(accept_group_state_v2(&conn, &raised), Ok(()));
        assert_eq!(
            super::invitation_number(&conn, GROUP, MEMBER).unwrap(),
            5,
            "接受较低批次的状态不得把本机已有更高账本改小"
        );
        // 另一个成员账本 0，状态里 3：接受后必须抬到 3。
        assert_eq!(
            super::invitation_number(&conn, GROUP, ADMIN_A).unwrap(),
            0
        );
        let raised2 = actors.owner_signed(|s| {
            s.state_version = 5;
            s.invite_batches.insert(MEMBER.into(), 1);
            s.invite_batches.insert(ADMIN_A.into(), 3);
        });
        assert_eq!(accept_group_state_v2(&conn, &raised2), Ok(()));
        assert_eq!(
            super::invitation_number(&conn, GROUP, ADMIN_A).unwrap(),
            3,
            "状态里的非零批次必须补种到本机账本"
        );
        assert_eq!(
            super::invitation_number(&conn, GROUP, MEMBER).unwrap(),
            5,
            "补种不得把已有更高账本回落"
        );
        let lowered = actors.owner_signed(|s| {
            s.state_version = 6;
            s.invite_batches.insert(MEMBER.into(), 1);
            s.invite_batches.insert(ADMIN_A.into(), 3);
        });
        assert_eq!(accept_group_state_v2(&conn, &lowered), Ok(()));
        assert_eq!(
            super::invitation_number(&conn, GROUP, MEMBER).unwrap(),
            5,
            "后续低批次状态也不得把账本改小"
        );
    }

    /// 审计 Task 2：移除 ACK 的 confirmed 水位与 `gsv2-left-pending` 清理必须同事务。
    /// 用真实 SQLite 触发器让最后一步删除失败：水位必须回滚；去掉故障后同一个 ACK
    /// 重试必须仍被接受并完成清理（不能被当成“已确认重复”而永久留下待办）。
    #[test]
    fn transfer_hands_pending_exclusion_to_successor_without_old_owner() {
        let actors = GroupActors::generate();
        let owner = mem_with_schema();
        let successor = mem_with_schema();
        seed_online_sender(&owner, &actors);
        seed_online_sender(&successor, &actors);
        let first = super::prepare_owner_group_state_v2(&owner, GROUP, OWNER, &actors.owner).unwrap().unwrap().0;
        let apply = |e| super::apply_direct_group_state_v2(&successor, e, &[], None, ADMIN_A, &actors.admin_a, |_| {});
        assert_eq!(apply(&first), Ok(true));
        let tx = owner.unchecked_transaction().unwrap();
        crate::commands::remove_member_and_mark_removal_pending_in_tx(&tx, GROUP, MEMBER).unwrap();
        super::sign_group_transfer_v2(&tx, GROUP, OWNER, &actors.owner, ADMIN_A).unwrap();
        super::set_group_creator(&tx, GROUP, ADMIN_A).unwrap();
        tx.commit().unwrap();
        let transfer = get_group_state_v2(&owner, GROUP).unwrap().unwrap();
        drop(owner);
        assert_eq!(transfer.state.removals.get(MEMBER), Some(&(0, 2)));
        assert_eq!(apply(&transfer), Ok(true));
        assert_eq!(super::pending_removal_state_groups(&successor, MEMBER).unwrap(), [GROUP]);
        assert!(matches!(super::acknowledge_group_state_delivery(&successor, MEMBER, GROUP, 1).unwrap(),
            super::GroupStateAckOutcome::Ignored(_)));
        assert_eq!(super::pending_removal_state_groups(&successor, MEMBER).unwrap(), [GROUP]);
        assert!(matches!(super::acknowledge_group_state_delivery(&successor, MEMBER, GROUP, 2).unwrap(),
            super::GroupStateAckOutcome::Accepted { cleared_removal: true, .. }));
    }

    #[test]
    fn removal_ack_rolls_back_watermark_when_pending_clear_fails_and_retry_repairs() {
        let actors = GroupActors::generate();
        let path = temp_removal_db_path();
        remove_removal_db_files(&path);
        let owner = Connection::open(&path).expect("建库");
        owner.execute_batch(SCHEMA).expect("建表");
        seed_online_sender(&owner, &actors);
        let first = super::prepare_owner_group_state_v2(&owner, GROUP, OWNER, &actors.owner)
            .unwrap()
            .unwrap()
            .0;
        assert_eq!(first.state.state_version, 1);
        let tx = owner.unchecked_transaction().unwrap();
        crate::commands::remove_member_and_mark_removal_pending_in_tx(&tx, GROUP, MEMBER)
            .expect("移人事务");
        tx.commit().unwrap();
        let removed = super::prepare_owner_group_state_v2(&owner, GROUP, OWNER, &actors.owner)
            .unwrap()
            .expect("移除状态")
            .0;
        assert_eq!(removed.state.state_version, 2);
        assert!(!removed.state.members.iter().any(|m| m == MEMBER));
        assert!(super::pending_removal_state_groups(&owner, MEMBER)
            .unwrap()
            .contains(&GROUP.to_string()));

        assert_eq!(removed.state.removals.get(MEMBER), Some(&(0, 2)));
        super::rename_group(&owner, GROUP, "Renamed").unwrap();
        let newer = super::prepare_owner_group_state_v2(&owner, GROUP, OWNER, &actors.owner)
            .unwrap().unwrap().0;
        assert!(newer.state.state_version > 2);
        assert_eq!(newer.state.removals, removed.state.removals);
        let key = super::pending_removal_state_key(MEMBER);
        owner
            .execute_batch(&format!(
                "CREATE TRIGGER fail_ack_clear BEFORE DELETE ON settings \
                 WHEN OLD.key='{key}' BEGIN SELECT RAISE(ABORT,'inject ack clear failure'); END;"
            ))
            .unwrap();
        assert!(
            super::acknowledge_group_state_delivery(&owner, MEMBER, GROUP, 2).is_err(),
            "清理移除待办失败时整个 ACK 必须返回 Err"
        );
        assert_eq!(
            super::group_state_ack_state(&owner, MEMBER)
                .unwrap()
                .confirmed
                .get(GROUP),
            None,
            "confirmed 水位不得先于待办清理提交"
        );
        assert!(super::pending_removal_state_groups(&owner, MEMBER)
            .unwrap()
            .contains(&GROUP.to_string()), "移除待办必须回滚保留");

        owner.execute_batch("DROP TRIGGER fail_ack_clear").unwrap();
        assert_eq!(
            super::acknowledge_group_state_delivery(&owner, MEMBER, GROUP, 2).unwrap(),
            super::GroupStateAckOutcome::Accepted {
                confirmed: 2,
                cleared_pending: false,
                cleared_removal: true,
            },
            "同一 ACK 重试必须能修复残留并成功收尾"
        );
        let tracking = super::group_state_ack_state(&owner, MEMBER).unwrap();
        assert_eq!(tracking.confirmed.get(GROUP), Some(&2));
        assert!(super::pending_removal_state_groups(&owner, MEMBER)
            .unwrap()
            .is_empty());
        assert_eq!(
            super::acknowledge_group_state_delivery(&owner, MEMBER, GROUP, 2).unwrap(),
            super::GroupStateAckOutcome::Ignored("stale_or_duplicate"),
            "清理成功后重复 ACK 必须幂等忽略"
        );
        drop(owner);
        remove_removal_db_files(&path);
    }
}
