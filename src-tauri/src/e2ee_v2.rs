//! E2EE v2 群状态模型（纯协议层）。
//!
//! 只定义受签名保护的群状态/成员能力证明类型与密码学校验，不接网络、数据库或 UI，
//! 也不改动 v1 的 `GroupKey`。群状态签名覆盖签发者 id、签发者 Ed25519 公钥与
//! [`GroupStateV2`] 的全部字段；成员 v2 能力证明覆盖 `device_id`、公钥、`version`、
//! `features`。两类材料都是带域前缀的 `serde_json` 元组：用途互不通用，字符串里的
//! 分隔符也不会造成字段边界歧义。
//!
//! [`verify_group_state_envelope`] **只做密码学校验**（签名是否由 `issuer_ed25519`
//! 对这份内容签发），不判断签发者是否当前群主、版本是否单调或成员名册是否完整。
//! 权限、单调性与成员名册的接受规则由 [`validate_group_state_v2`] 与
//! [`accept_group_state_after`] 实现：只有本地已接受状态的 `creator` 能签发下一状态，
//! `state_version` 必须严格递增、`key_epoch` 不得回退，既有成员公钥不可更换。
//!
//! [`build_owner_group_state_v2`] 是群主侧的纯构建助手：从当前 [`Group`] 与成员自签证明
//! 组装下一份状态并签名校验，但不落库、不发送，也不改变密钥/封装。

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::crypto::{verify_signature, Identity};
use crate::state::Group;

/// 群状态签名材料的固定域前缀（与成员证明及其它签名用途隔离）。
pub const GROUP_STATE_V2_DOMAIN: &[u8] = b"gosslan-e2ee-v2-group-state";
/// 成员 v2 能力证明签名材料的固定域前缀。
pub const MEMBER_V2_DOMAIN: &[u8] = b"gosslan-e2ee-v2-member";
/// 当前成员 v2 能力证明的版本号。
pub const MEMBER_V2_VERSION: u32 = 1;
/// 主动退群证明的固定域前缀（与群状态、成员能力证明等其它签名用途隔离）。
///
/// 这是**线上协议值**，不随版本常量改名；旧证明与其它域签名不能互相冒用。
pub const GROUP_MEMBER_LEAVE_V2_DOMAIN: &[u8] = b"gosslan-leave-v1";

/// 成员自己签发的 v2 能力证明；`sig` 覆盖其余四个字段。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberV2Attestation {
    pub device_id: String,
    pub ed25519_pubkey: String,
    pub version: u32,
    pub features: u32,
    pub sig: String,
}

/// 当前 epoch 群密钥对单个成员的封装（状态里不写明文群密钥）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupKeyWrapV2 {
    pub member_id: String,
    pub sealed_key: String,
}

/// v2 群状态。`clock` 只是数据字段，不参与新旧判断。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupStateV2 {
    pub group_id: String,
    pub state_version: u64,
    pub key_epoch: u64,
    pub name: String,
    pub creator: String,
    pub admins: Vec<String>,
    pub members: Vec<String>,
    pub v2_members: Vec<MemberV2Attestation>,
    pub key_wraps: Vec<GroupKeyWrapV2>,
    pub clock: i64,
    /// 当前每个成员的邀请批次（群主本机 `gk-invite` 的签名快照）。
    ///
    /// 群主转让后旧群主不再在线，新群主只能从这份旧群主签过的状态里得知各成员
    /// 当前的邀请批次；退群证明的批次闸据此校验。旧状态/旧签名没有该字段时反序列化
    /// 为空映射，且空映射不参与序列化 ⇒ 旧状态字节与签名保持兼容（校验方回退本地账本）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub invite_batches: BTreeMap<String, u64>,
    /// Outstanding removal notices, bound to (invitation batch, first exclusion version).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub removals: BTreeMap<String, (u64, u64)>,
}

/// 带签发者身份与签名的群状态封套；`sig` 覆盖 `issuer`、`issuer_ed25519` 与 `state`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupStateEnvelopeV2 {
    pub state: GroupStateV2,
    pub issuer: String,
    pub issuer_ed25519: String,
    pub sig: String,
}

/// 成员自己签发、可由其他成员原样转告群主的主动退群证明。
///
/// 绑定域前缀、群 id、退群者设备 id、当前邀请批次、退群者本机已接受的签名状态版本
/// 与一次性事件 id；`sig` 覆盖其余全部字段。证明里**不带公钥**：校验方必须用已接受
/// `GroupStateV2` 里该成员的有效自签能力证明所绑定的 Ed25519 公钥来验签（见
/// `verify_group_member_leave_v2`），不能信任转发者或 `from` 自报的身份。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMemberLeaveProofV2 {
    pub group_id: String,
    pub device_id: String,
    pub invitation_number: u64,
    pub state_version: u64,
    pub event_id: String,
    pub sig: String,
}

/// 成员 v2 能力证明的签名材料：域前缀 + 全部四个字段的规范 JSON 元组。
pub fn member_v2_signing_bytes(
    device_id: &str,
    ed25519_pubkey: &str,
    version: u32,
    features: u32,
) -> Vec<u8> {
    serde_json::to_vec(&(
        MEMBER_V2_DOMAIN,
        device_id,
        ed25519_pubkey,
        version,
        features,
    ))
    .unwrap_or_default()
}

/// 主动退群证明的签名材料：域前缀 + 群 id + 设备 id + 邀请批次 + 状态版本 + 事件 id。
///
/// 用 JSON 元组而不是拼接字符串：字段边界由序列化器保证，任一字段变化都会让旧签名失效。
pub fn group_member_leave_v2_signing_bytes(
    group_id: &str,
    device_id: &str,
    invitation_number: u64,
    state_version: u64,
    event_id: &str,
) -> Vec<u8> {
    serde_json::to_vec(&(
        GROUP_MEMBER_LEAVE_V2_DOMAIN,
        group_id,
        device_id,
        invitation_number,
        state_version,
        event_id,
    ))
    .unwrap_or_default()
}

/// 用成员自己的身份签发一份主动退群证明。
///
/// `event_id` 由调用方生成（随机 UUID，每次退群唯一）；本函数不读写数据库、不发网络帧。
pub fn sign_group_member_leave_v2(
    identity: &Identity,
    device_id: &str,
    group_id: &str,
    invitation_number: u64,
    state_version: u64,
    event_id: &str,
) -> GroupMemberLeaveProofV2 {
    let sig = identity.sign_b64(&group_member_leave_v2_signing_bytes(
        group_id,
        device_id,
        invitation_number,
        state_version,
        event_id,
    ));
    GroupMemberLeaveProofV2 {
        group_id: group_id.to_string(),
        device_id: device_id.to_string(),
        invitation_number,
        state_version,
        event_id: event_id.to_string(),
        sig,
    }
}

/// 用**已接受群状态里该成员的自证公钥**校验退群证明签名。
///
/// 非法 base64、错误长度、错误公钥或任一绑定字段被改都返回 `false`，不 panic。
/// 调用方还须校验群 id 与消息 `from`、当前成员关系、邀请批次与状态版本（见
/// `db::verify_group_member_leave_proof`）；本函数只做密码学与字段完整性校验。
pub fn verify_group_member_leave_v2(
    proof: &GroupMemberLeaveProofV2,
    member_ed25519_b64: &str,
) -> bool {
    if proof.group_id.is_empty()
        || proof.device_id.is_empty()
        || proof.event_id.is_empty()
        || proof.event_id.len() > 128
    {
        return false;
    }
    let bytes = group_member_leave_v2_signing_bytes(
        &proof.group_id,
        &proof.device_id,
        proof.invitation_number,
        proof.state_version,
        &proof.event_id,
    );
    verify_signature(member_ed25519_b64, &bytes, &proof.sig)
}

/// 群状态封套的签名材料：域前缀 + 签发者 id/公钥 + 整个 [`GroupStateV2`]。
///
/// 把 `state` 整体放进元组（而不是手抄一份字段列表）：给 [`GroupStateV2`] 增删字段时
/// 序列化结果随之改变，旧签名自动失效，不会出现"新字段没被签"的静默缺口。
pub fn group_state_signing_bytes(
    issuer: &str,
    issuer_ed25519: &str,
    state: &GroupStateV2,
) -> Vec<u8> {
    serde_json::to_vec(&(GROUP_STATE_V2_DOMAIN, issuer, issuer_ed25519, state)).unwrap_or_default()
}

/// 用成员自己的身份签发 v2 能力证明；公钥取自 `identity`。
pub fn sign_member_v2(
    identity: &Identity,
    device_id: &str,
    version: u32,
    features: u32,
) -> MemberV2Attestation {
    let ed25519_pubkey = identity.ed25519_public_b64();
    let sig = identity.sign_b64(&member_v2_signing_bytes(
        device_id,
        &ed25519_pubkey,
        version,
        features,
    ));
    MemberV2Attestation {
        device_id: device_id.to_string(),
        ed25519_pubkey,
        version,
        features,
        sig,
    }
}

/// 校验成员 v2 能力证明是否由 `ed25519_pubkey` 对四个字段签发。
///
/// 非法 base64、错误长度、公钥不可用或签名不符一律返回 `false`，不 panic。
pub fn verify_member_v2_attestation(a: &MemberV2Attestation) -> bool {
    let bytes = member_v2_signing_bytes(&a.device_id, &a.ed25519_pubkey, a.version, a.features);
    verify_signature(&a.ed25519_pubkey, &bytes, &a.sig)
}

/// 判断成员能力证明是否同时绑定到指定设备 id 与 Ed25519 公钥，且自签名有效。
///
/// 只有 `a.device_id`、`a.ed25519_pubkey` 与期望值严格相等，并且
/// [`verify_member_v2_attestation`] 通过时才返回 `true`；任一不匹配或签名非法都返回
/// `false`，不 panic。
pub fn v2_attestation_matches_identity(
    a: &MemberV2Attestation,
    device_id: &str,
    ed25519_pubkey_b64: &str,
) -> bool {
    a.device_id == device_id
        && a.ed25519_pubkey == ed25519_pubkey_b64
        && verify_member_v2_attestation(a)
}

/// 用 `identity` 签发群状态（`issuer_ed25519` 取自 `identity`）。
pub fn sign_group_state(
    identity: &Identity,
    issuer: &str,
    state: GroupStateV2,
) -> GroupStateEnvelopeV2 {
    let issuer_ed25519 = identity.ed25519_public_b64();
    let sig = identity.sign_b64(&group_state_signing_bytes(issuer, &issuer_ed25519, &state));
    GroupStateEnvelopeV2 {
        state,
        issuer: issuer.to_string(),
        issuer_ed25519,
        sig,
    }
}

/// 用封套里的 `issuer`/`issuer_ed25519` 重算签名材料并校验 Ed25519 签名。
///
/// **仅密码学校验，不是权限接受**：不检查签发者是不是当前群主、版本是否单调或成员
/// 证明是否齐全。非法 base64、错误长度或内容被改都返回 `false`，不 panic。
pub fn verify_group_state_envelope(env: &GroupStateEnvelopeV2) -> bool {
    let bytes = group_state_signing_bytes(&env.issuer, &env.issuer_ed25519, &env.state);
    verify_signature(&env.issuer_ed25519, &bytes, &env.sig)
}

/// 在 `state.v2_members` 中找 `member_id` 的唯一一条自签证明并校验其签名。
///
/// 缺失、重复（有歧义）或签名无效一律返回 `None`；不会 panic。
pub fn member_ed25519_from_state(state: &GroupStateV2, member_id: &str) -> Option<String> {
    let mut found: Option<&MemberV2Attestation> = None;
    for attestation in &state.v2_members {
        if attestation.device_id == member_id {
            if found.is_some() {
                return None;
            }
            found = Some(attestation);
        }
    }
    let attestation = found?;
    if verify_member_v2_attestation(attestation) {
        Some(attestation.ed25519_pubkey.clone())
    } else {
        None
    }
}

/// 从状态里取 `creator` 的 Ed25519 公钥。
///
/// `creator` 必须是当前成员，且 `v2_members` 中恰有一条匹配的、签名有效的自签证明；
/// 缺失、重复（歧义）或无效一律返回 `None`。这里只看成员名册与证明，不校验状态封套
/// 本身的签发者（群主转让后 `state.creator` 可能已不是封套的 `issuer`）。
pub fn creator_ed25519_from_state(state: &GroupStateV2, creator: &str) -> Option<String> {
    if creator.is_empty() || !state.members.iter().any(|m| m.as_str() == creator) {
        return None;
    }
    member_ed25519_from_state(state, creator)
}

/// 校验 v2 群状态的**结构与成员名册**（逐项规则见 brief）。
///
/// 这里只回答「这份状态本身是否是一份自洽的 v2 名册」，**不判断签发者权限或版本单调性**：
/// 群主转让状态由旧群主签发却写着新 `creator`，必须能通过本函数；权限与新旧由
/// [`accept_group_state_after`] 结合本地已接受状态判断。错误串是稳定的静态诊断。
///
/// 检查项：封套签名有效；`issuer`/`group_id`/成员/创建者/管理员/证明/封装里的 id 非空；成员非空且
/// 不重复；`creator` 是成员；`admins` 都是成员、不是 `creator` 且不重复；每名成员恰有一条
/// 匹配且签名有效的自签证明、不允许非成员证明；`key_wraps` 的 `member_id` 不重复且仅指向
/// 当前成员。**不要求每名成员都有 key_wrap**（密钥可用性由接线计划负责）。
pub fn validate_group_state_v2(env: &GroupStateEnvelopeV2) -> Result<(), &'static str> {
    if !verify_group_state_envelope(env) {
        return Err("invalid group state signature");
    }
    let state = &env.state;
    if env.issuer.is_empty() {
        return Err("empty issuer id");
    }
    if state.group_id.is_empty() {
        return Err("empty group id");
    }
    if state.members.is_empty() {
        return Err("group has no members");
    }
    let mut members: HashSet<&str> = HashSet::with_capacity(state.members.len());
    for member in &state.members {
        if member.is_empty() {
            return Err("empty member id");
        }
        if !members.insert(member.as_str()) {
            return Err("duplicate member id");
        }
    }
    if state.creator.is_empty() {
        return Err("empty creator id");
    }
    if !members.contains(state.creator.as_str()) {
        return Err("creator is not a member");
    }
    let mut admins: HashSet<&str> = HashSet::with_capacity(state.admins.len());
    for admin in &state.admins {
        if admin.is_empty() {
            return Err("empty admin id");
        }
        if admin == &state.creator {
            return Err("creator must not be an admin");
        }
        if !members.contains(admin.as_str()) {
            return Err("admin is not a member");
        }
        if !admins.insert(admin.as_str()) {
            return Err("duplicate admin id");
        }
    }
    let mut attestations: HashMap<&str, &MemberV2Attestation> =
        HashMap::with_capacity(state.v2_members.len());
    for attestation in &state.v2_members {
        if attestation.device_id.is_empty() {
            return Err("empty attestation device id");
        }
        if !members.contains(attestation.device_id.as_str()) {
            return Err("attestation is for a non-member");
        }
        if attestations
            .insert(attestation.device_id.as_str(), attestation)
            .is_some()
        {
            return Err("duplicate member attestation");
        }
        if !verify_member_v2_attestation(attestation) {
            return Err("invalid member attestation signature");
        }
    }
    for member in &state.members {
        if !attestations.contains_key(member.as_str()) {
            return Err("missing member attestation");
        }
    }
    let mut wrapped: HashSet<&str> = HashSet::with_capacity(state.key_wraps.len());
    for wrap in &state.key_wraps {
        if wrap.member_id.is_empty() {
            return Err("empty key wrap member id");
        }
        if !members.contains(wrap.member_id.as_str()) {
            return Err("key wrap is for a non-member");
        }
        if !wrapped.insert(wrap.member_id.as_str()) {
            return Err("duplicate key wrap for member");
        }
    }
    // 邀请批次只允许指向当前成员；值由群主填写，这里不限制其大小（只要求键合法）。
    for (peer, (_, version)) in &state.removals {
        if peer.is_empty()
            || members.contains(peer.as_str())
            || *version == 0
            || *version > state.state_version
        {
            return Err("invalid removal notice");
        }
    }
    for member in state.invite_batches.keys() {
        if !members.contains(member.as_str()) {
            return Err("invite batch is for a non-member");
        }
    }
    Ok(())
}

/// 判断候选状态能否接在本地已接受状态之后。
///
/// - `local == None`：只做 [`validate_group_state_v2`] 的结构与成员校验——首次锚点/入群
///   的真实性由调用方负责（必须来自已认证的直接状态）。
/// - `local == Some`：先校验候选结构，再要求：
///   - 与本地状态同属一个 `group_id`；
///   - 候选签发者（`issuer` 与 `issuer_ed25519`）正是本地已接受状态的 `creator` 及其
///     有效自签证明里的公钥。管理员与普通成员无权签发；旧群主在转让后也无权再签；
///   - `state_version` 严格大于本地，`key_epoch` 不低于本地（`clock` 不参与判断）；
///   - 本地与候选都是成员的既有成员，其 Ed25519 公钥必须一致（不能借更新换钥）。
///
/// 群主转让只能由旧群主签发一份改名 `creator` 的更高版本状态；接受后，下一份状态必须由
/// 新群主签发。所有非法输入都返回稳定的静态错误串，不 panic。
pub fn accept_group_state_after(
    local: Option<&GroupStateEnvelopeV2>,
    candidate: &GroupStateEnvelopeV2,
) -> Result<(), &'static str> {
    validate_group_state_v2(candidate)?;
    let Some(local) = local else {
        return Ok(());
    };
    if candidate.state.group_id != local.state.group_id {
        return Err("candidate group id differs from local state");
    }
    if candidate.issuer != local.state.creator {
        return Err("candidate issuer is not the local creator");
    }
    let creator_key = creator_ed25519_from_state(&local.state, &local.state.creator)
        .ok_or("local creator attestation is invalid")?;
    if candidate.issuer_ed25519 != creator_key {
        return Err("candidate issuer key does not match the local creator key");
    }
    if candidate.state.state_version <= local.state.state_version {
        return Err("state version must strictly increase");
    }
    if candidate.state.key_epoch < local.state.key_epoch {
        return Err("key epoch must not decrease");
    }
    for member in &candidate.state.members {
        if !local
            .state
            .members
            .iter()
            .any(|existing| existing.as_str() == member.as_str())
        {
            continue;
        }
        let previous_key = member_ed25519_from_state(&local.state, member.as_str())
            .ok_or("local member attestation is invalid")?;
        let candidate_key = member_ed25519_from_state(&candidate.state, member.as_str())
            .ok_or("candidate member attestation is invalid")?;
        if candidate_key != previous_key {
            return Err("existing member public key changed");
        }
    }
    Ok(())
}

/// 群主侧纯构建器：由当前 [`Group`] 与成员 v2 自签证明构造下一份群状态封套。
///
/// - 只有群主能构建：`group.creator` 必须等于 `issuer`，且 `identity` 的 Ed25519 公钥必须
///   等于 creator 成员那条已验签证明里的 `ed25519_pubkey`（仅自称 `issuer` 不够）；
/// - 版本：本地无已接受状态时 `state_version = 1`、`key_epoch = 0`；否则版本严格 +1、
///   `key_epoch` 沿用本地已接受状态。本计划不换钥，因此 `key_wraps` 恒为空；
/// - 名册：`name` / `creator` / `admins` / `members` 全部克隆自当前 `Group`，不自行增删；
/// - 证明：`attestations` 必须对当前每个成员**恰有一条**、且仅包含成员、无重复、每条都经
///   [`verify_member_v2_attestation`] 验签；缺失/多余/重复/伪造一律返回 `Err`；
/// - 最终封套还必须通过 [`validate_group_state_v2`]（如空成员、空群 id、群主被列为管理员
///   等结构问题同样返回 `Err`）；若给了 `local`，还必须能接在它后面
///   （[`accept_group_state_after`] 校验通过），否则返回 `Err`。
///
/// `identity` 用于签名，且必须与 creator 成员的有效自签证明公钥一致；本函数不读写数据库、
/// 不发网络帧，也不修改入参，不 panic。
pub fn build_owner_group_state_v2(
    identity: &Identity,
    issuer: &str,
    group: &Group,
    local: Option<&GroupStateEnvelopeV2>,
    attestations: &[MemberV2Attestation],
    clock: i64,
    invite_batches: Option<&BTreeMap<String, u64>>,
) -> Result<GroupStateEnvelopeV2, &'static str> {
    if group.creator != issuer {
        return Err("issuer is not the group creator");
    }
    if let Some(local) = local {
        if local.state.group_id != group.id {
            return Err("local state belongs to a different group");
        }
        if local.state.creator != group.creator {
            return Err("local state creator does not match the group creator");
        }
    }

    let mut proven: HashSet<&str> = HashSet::with_capacity(attestations.len());
    for attestation in attestations {
        if attestation.device_id.is_empty() {
            return Err("empty attestation device id");
        }
        if !group.members.iter().any(|m| m == &attestation.device_id) {
            return Err("attestation is for a non-member");
        }
        if !proven.insert(attestation.device_id.as_str()) {
            return Err("duplicate member attestation");
        }
        if !verify_member_v2_attestation(attestation) {
            return Err("invalid member attestation signature");
        }
    }
    for member in &group.members {
        if !proven.contains(member.as_str()) {
            return Err("missing member attestation");
        }
    }
    if group.members.is_empty() {
        return Err("group has no members");
    }
    if !group.members.iter().any(|member| member == &group.creator) {
        return Err("creator is not a member");
    }
    // 只有 issuer 标签自称群主不够：签名身份必须就是 creator 那条已验签证明里的公钥。
    // `attestations` 已确认每个 device_id 恰一条且验签通过，所以这里拿到的是唯一可信的那条。
    let creator_attestation = attestations
        .iter()
        .find(|attestation| attestation.device_id == group.creator)
        .ok_or("missing creator attestation")?;
    if identity.ed25519_public_b64() != creator_attestation.ed25519_pubkey {
        return Err("identity key does not match the creator attestation key");
    }
    if let Some(batches) = invite_batches {
        if batches
            .keys()
            .any(|member| !group.members.iter().any(|current| current == member))
        {
            return Err("invite batch is for a non-member");
        }
    }

    let state_version = match local {
        Some(local) => local
            .state
            .state_version
            .checked_add(1)
            .ok_or("state version overflow")?,
        None => 1,
    };
    let key_epoch = local.map(|local| local.state.key_epoch).unwrap_or(0);
    // 新状态总是带齐当前每个成员的批次：显式传入的账本为准；缺项回退本地已接受状态里
    // 的签名快照（转让/续签不丢），再缺省为 0。键只来自当前名册 ⇒ 不会把已移除成员写回。
    let mut batches: BTreeMap<String, u64> = BTreeMap::new();
    for member in &group.members {
        let batch = invite_batches
            .and_then(|b| b.get(member))
            .copied()
            .or_else(|| {
                local
                    .and_then(|l| l.state.invite_batches.get(member))
                    .copied()
            })
            .unwrap_or(0);
        batches.insert(member.clone(), batch);
    }
    let state = GroupStateV2 {
        group_id: group.id.clone(),
        state_version,
        key_epoch,
        name: group.name.clone(),
        creator: group.creator.clone(),
        admins: group.admins.clone(),
        members: group.members.clone(),
        v2_members: attestations.to_vec(),
        key_wraps: Vec::new(),
        clock,
        invite_batches: batches,
        removals: Default::default(),
    };
    let envelope = sign_group_state(identity, issuer, state);
    validate_group_state_v2(&envelope)?;
    if let Some(local) = local {
        accept_group_state_after(Some(local), &envelope)?;
    }
    Ok(envelope)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "owner-device";
    const ADMIN: &str = "admin-device";
    const MEMBER: &str = "member-device";
    const GROUP: &str = "group-1";

    struct GroupActors {
        owner: Identity,
        admin: Identity,
        member: Identity,
    }

    impl GroupActors {
        fn generate() -> Self {
            Self {
                owner: Identity::generate(),
                admin: Identity::generate(),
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
                admins: vec![ADMIN.to_string()],
                members: vec![OWNER.to_string(), ADMIN.to_string(), MEMBER.to_string()],
                v2_members: vec![
                    sign_member_v2(&self.owner, OWNER, 2, 3),
                    sign_member_v2(&self.admin, ADMIN, 2, 3),
                    sign_member_v2(&self.member, MEMBER, 2, 3),
                ],
                key_wraps: vec![
                    GroupKeyWrapV2 {
                        member_id: OWNER.to_string(),
                        sealed_key: "sealed-owner".to_string(),
                    },
                    GroupKeyWrapV2 {
                        member_id: ADMIN.to_string(),
                        sealed_key: "sealed-admin".to_string(),
                    },
                ],
                clock: 1_700_000_000_000,
                invite_batches: BTreeMap::new(),
                removals: Default::default(),
            }
        }

        fn owner_signed(&self) -> GroupStateEnvelopeV2 {
            sign_group_state(&self.owner, OWNER, self.state())
        }

        fn owner_signed_with(
            &self,
            mutate: impl FnOnce(&mut GroupStateV2),
        ) -> GroupStateEnvelopeV2 {
            let mut state = self.state();
            mutate(&mut state);
            sign_group_state(&self.owner, OWNER, state)
        }
    }

    fn sample_state() -> (Identity, GroupStateV2) {
        let actors = GroupActors::generate();
        let state = actors.state();
        (actors.owner, state)
    }

    fn signed_state() -> (Identity, GroupStateEnvelopeV2) {
        let (owner, state) = sample_state();
        let env = sign_group_state(&owner, OWNER, state);
        (owner, env)
    }

    #[test]
    fn owner_signed_state_verifies() {
        let (owner, env) = signed_state();
        assert!(
            verify_group_state_envelope(&env),
            "owner signature must verify"
        );
        assert_eq!(env.issuer, OWNER);
        assert_eq!(env.issuer_ed25519, owner.ed25519_public_b64());
    }

    fn assert_state_tamper_rejected(label: &str, mutate: impl FnOnce(&mut GroupStateV2)) {
        let (_, mut env) = signed_state();
        mutate(&mut env.state);
        assert!(
            !verify_group_state_envelope(&env),
            "tampering {label} must invalidate signature"
        );
    }

    #[test]
    fn tampering_any_state_field_invalidates_state_signature() {
        assert_state_tamper_rejected("group_id", |s| s.group_id = "group-2".into());
        assert_state_tamper_rejected("state_version", |s| s.state_version += 1);
        assert_state_tamper_rejected("key_epoch", |s| s.key_epoch += 1);
        assert_state_tamper_rejected("name", |s| s.name.push('!'));
        assert_state_tamper_rejected("creator", |s| s.creator = MEMBER.into());
        assert_state_tamper_rejected("admins", |s| s.admins.clear());
        assert_state_tamper_rejected("members", |s| {
            s.members.pop();
        });
        assert_state_tamper_rejected("v2_members", |s| s.v2_members[2].version += 1);
        assert_state_tamper_rejected("key_wraps", |s| s.key_wraps[0].sealed_key.push('!'));
        assert_state_tamper_rejected("clock", |s| s.clock += 1);
    }

    #[test]
    fn invite_batches_are_member_scoped_signed_and_optional_for_old_states() {
        let actors = GroupActors::generate();
        // 旧状态（无 invite_batches 字段）反序列化后为空映射，重新序列化不写该字段 ⇒ 旧签名仍有效。
        let legacy = actors.owner_signed();
        let legacy_json = serde_json::to_string(&legacy).unwrap();
        assert!(!legacy_json.contains("invite_batches"));
        let back: GroupStateEnvelopeV2 = serde_json::from_str(&legacy_json).unwrap();
        assert!(back.state.invite_batches.is_empty());
        assert!(verify_group_state_envelope(&back));
        assert_eq!(validate_group_state_v2(&back), Ok(()));
        assert_eq!(serde_json::to_string(&back).unwrap(), legacy_json);

        // 成员键合法、值任意：校验通过。
        assert_validate_ok(&actors, "member-scoped invite batches", |s| {
            s.invite_batches.insert(OWNER.into(), 0);
            s.invite_batches.insert(MEMBER.into(), 1);
            s.invite_batches.insert(ADMIN.into(), 7);
        });
        // 非当前成员（含已不在名册者）的批次键必须拒绝。
        assert_validate_err(
            &actors,
            "non-member invite batch key",
            |s| {
                s.invite_batches.insert("stranger-device".into(), 1);
            },
            "invite batch is for a non-member",
        );

        // 批次字段参与签名：改值或删键都必须让旧签名失效。
        let structured = actors.owner_signed_with(|s| {
            s.invite_batches.insert(MEMBER.into(), 1);
        });
        assert!(verify_group_state_envelope(&structured));
        let mut tampered = structured.clone();
        tampered.state.invite_batches.insert(MEMBER.into(), 2);
        assert!(!verify_group_state_envelope(&tampered));
        let mut removed_batch = structured.clone();
        removed_batch.state.invite_batches.clear();
        assert!(!verify_group_state_envelope(&removed_batch));
    }

    #[test]
    fn tampering_envelope_issuer_or_key_invalidates_state_signature() {
        let (owner, env) = signed_state();
        let mut issuer = env.clone();
        issuer.issuer = ADMIN.into();
        assert!(
            !verify_group_state_envelope(&issuer),
            "issuer must be signed"
        );
        let mut key = env.clone();
        key.issuer_ed25519 = Identity::generate().ed25519_public_b64();
        assert!(
            !verify_group_state_envelope(&key),
            "issuer key must be signed"
        );
        let mut sig = env.clone();
        sig.sig = owner.sign_b64(b"another message");
        assert!(
            !verify_group_state_envelope(&sig),
            "signature from another message must fail"
        );
    }

    #[test]
    fn member_attestation_round_trips_and_rejects_tampering() {
        let member = Identity::generate();
        let a = sign_member_v2(&member, MEMBER, 7, 0b101);
        assert!(verify_member_v2_attestation(&a));
        assert_eq!(a.device_id, MEMBER);
        assert_eq!(a.ed25519_pubkey, member.ed25519_public_b64());
        assert_eq!((a.version, a.features), (7, 0b101));

        let mut copied = a.clone();
        copied.device_id = ADMIN.into();
        assert!(
            !verify_member_v2_attestation(&copied),
            "attestation cannot move to another device"
        );

        let mut other_key = a.clone();
        other_key.ed25519_pubkey = Identity::generate().ed25519_public_b64();
        assert!(
            !verify_member_v2_attestation(&other_key),
            "another public key must not verify"
        );

        let mut version = a.clone();
        version.version += 1;
        assert!(
            !verify_member_v2_attestation(&version),
            "version must be signed"
        );

        let mut features = a.clone();
        features.features ^= 1;
        assert!(
            !verify_member_v2_attestation(&features),
            "features must be signed"
        );
    }

    #[test]
    fn v2_attestation_matches_identity_only_when_device_key_and_signature_agree() {
        let member = Identity::generate();
        let member_key = member.ed25519_public_b64();
        let a = sign_member_v2(&member, MEMBER, MEMBER_V2_VERSION, 0);
        assert_eq!(MEMBER_V2_VERSION, 1);
        assert!(
            v2_attestation_matches_identity(&a, MEMBER, &member_key),
            "matching device id, public key and self-signature must be accepted"
        );

        let other_device = sign_member_v2(&member, ADMIN, MEMBER_V2_VERSION, 0);
        assert!(
            !v2_attestation_matches_identity(&other_device, MEMBER, &member_key),
            "attestation signed for another device id must be rejected"
        );

        let other_key = Identity::generate();
        let other_key_attestation = sign_member_v2(&other_key, MEMBER, MEMBER_V2_VERSION, 0);
        assert!(
            !v2_attestation_matches_identity(&other_key_attestation, MEMBER, &member_key),
            "attestation signed by another key must be rejected"
        );

        let mut moved = a.clone();
        moved.device_id = ADMIN.into();
        assert!(
            !v2_attestation_matches_identity(&moved, ADMIN, &member_key),
            "moving a signed attestation to another device id must be rejected"
        );

        let mut tampered = a.clone();
        tampered.sig = Identity::generate().sign_b64(b"another message");
        assert!(
            !v2_attestation_matches_identity(&tampered, MEMBER, &member_key),
            "tampered signature must be rejected even when ids and keys match"
        );
    }

    #[test]
    fn malformed_signatures_and_keys_are_rejected_without_panicking() {
        let good_member = sign_member_v2(&Identity::generate(), MEMBER, 1, 0);
        let (_, good_env) = signed_state();
        let long_b64 = "A".repeat(64);
        for bad in ["", "not base64!", "AAAA", long_b64.as_str()] {
            let mut member = good_member.clone();
            member.sig = bad.to_string();
            assert!(
                !verify_member_v2_attestation(&member),
                "bad member sig: {bad}"
            );
            let mut env = good_env.clone();
            env.sig = bad.to_string();
            assert!(!verify_group_state_envelope(&env), "bad state sig: {bad}");
        }
        let mut bad_pubkey = good_member.clone();
        bad_pubkey.ed25519_pubkey = "not base64!".into();
        assert!(!verify_member_v2_attestation(&bad_pubkey));
        let mut bad_state_key = good_env.clone();
        bad_state_key.issuer_ed25519 = "AAAA".into();
        assert!(!verify_group_state_envelope(&bad_state_key));
    }

    #[test]
    fn signing_bytes_are_domain_separated_and_cover_all_fields() {
        let member = sign_member_v2(&Identity::generate(), MEMBER, 7, 5);
        let member_bytes = member_v2_signing_bytes(&member.device_id, &member.ed25519_pubkey, 7, 5);
        let member_json: serde_json::Value = serde_json::from_slice(&member_bytes).unwrap();
        assert_eq!(
            member_json[0],
            serde_json::to_value(MEMBER_V2_DOMAIN).unwrap()
        );
        assert_eq!(member_json[1], MEMBER);
        assert_eq!(member_json[2], member.ed25519_pubkey);
        assert_eq!(member_json[3], 7);
        assert_eq!(member_json[4], 5);

        let (owner, env) = signed_state();
        let state_bytes = group_state_signing_bytes(&env.issuer, &env.issuer_ed25519, &env.state);
        let state_json: serde_json::Value = serde_json::from_slice(&state_bytes).unwrap();
        assert_eq!(
            state_json[0],
            serde_json::to_value(GROUP_STATE_V2_DOMAIN).unwrap()
        );
        assert_eq!(state_json[1], OWNER);
        assert_eq!(state_json[2], owner.ed25519_public_b64());
        assert_eq!(state_json[3], serde_json::to_value(&env.state).unwrap());
        assert_ne!(GROUP_STATE_V2_DOMAIN, MEMBER_V2_DOMAIN);
    }

    fn owner_signed_at(actors: &GroupActors, version: u64, epoch: u64) -> GroupStateEnvelopeV2 {
        let mut state = actors.state();
        state.state_version = version;
        state.key_epoch = epoch;
        sign_group_state(&actors.owner, OWNER, state)
    }

    fn assert_validate_err(
        actors: &GroupActors,
        label: &str,
        mutate: impl FnOnce(&mut GroupStateV2),
        expected: &'static str,
    ) {
        let env = actors.owner_signed_with(mutate);
        assert_eq!(
            validate_group_state_v2(&env),
            Err(expected),
            "validate must reject: {label}"
        );
    }

    fn assert_validate_ok(
        actors: &GroupActors,
        label: &str,
        mutate: impl FnOnce(&mut GroupStateV2),
    ) {
        let env = actors.owner_signed_with(mutate);
        assert_eq!(
            validate_group_state_v2(&env),
            Ok(()),
            "validate must accept: {label}"
        );
    }

    fn member_attestation(state: &GroupStateV2, device_id: &str) -> MemberV2Attestation {
        state
            .v2_members
            .iter()
            .find(|a| a.device_id == device_id)
            .expect("fixture must contain the member attestation")
            .clone()
    }

    #[test]
    fn validate_accepts_well_formed_state_and_wraps_are_optional() {
        let actors = GroupActors::generate();
        let env = actors.owner_signed();
        assert_eq!(validate_group_state_v2(&env), Ok(()));
        assert!(
            env.state.key_wraps.iter().all(|w| w.member_id != MEMBER),
            "baseline fixture intentionally omits the plain member's wrap"
        );

        // 本纯模型不要求每名成员都有 key_wrap，甚至允许完全没有 wrap。
        assert_validate_ok(&actors, "no key wraps at all", |s| s.key_wraps.clear());
    }

    #[test]
    fn creator_ed25519_from_state_requires_unique_verified_member_attestation() {
        let actors = GroupActors::generate();
        let state = actors.state();
        let owner_key = actors.owner.ed25519_public_b64();
        assert_eq!(creator_ed25519_from_state(&state, OWNER), Some(owner_key));
        assert_eq!(
            creator_ed25519_from_state(&state, ADMIN),
            Some(actors.admin.ed25519_public_b64())
        );

        // 缺失证明
        let mut missing = state.clone();
        missing.v2_members.retain(|a| a.device_id != OWNER);
        assert_eq!(creator_ed25519_from_state(&missing, OWNER), None);

        // 重复证明（同一份证明出现两次）：有歧义，必须失败关闭
        let mut duplicate = state.clone();
        let owner_proof = member_attestation(&state, OWNER);
        duplicate.v2_members.push(owner_proof);
        assert_eq!(creator_ed25519_from_state(&duplicate, OWNER), None);

        // 同一 device_id 的两份都自洽但公钥不同的证明：同样有歧义
        let mut conflicting = state.clone();
        let other_owner = Identity::generate();
        conflicting
            .v2_members
            .push(sign_member_v2(&other_owner, OWNER, 9, 9));
        assert_eq!(creator_ed25519_from_state(&conflicting, OWNER), None);

        // 证明签名无效
        let mut invalid = state.clone();
        let mut tampered = member_attestation(&state, OWNER);
        tampered.version += 1;
        invalid.v2_members.retain(|a| a.device_id != OWNER);
        invalid.v2_members.push(tampered);
        assert_eq!(creator_ed25519_from_state(&invalid, OWNER), None);

        // 非成员即使带着有效自签证明也不能充当 creator；未知/空 id 同样失败
        let outsider = Identity::generate();
        let mut stray = state.clone();
        stray
            .v2_members
            .push(sign_member_v2(&outsider, "outsider", 1, 0));
        assert_eq!(creator_ed25519_from_state(&stray, "outsider"), None);
        assert_eq!(creator_ed25519_from_state(&state, "nobody"), None);
        assert_eq!(creator_ed25519_from_state(&state, ""), None);
    }

    #[test]
    fn validate_rejects_empty_duplicate_and_inconsistent_membership() {
        let actors = GroupActors::generate();
        let empty_member = Identity::generate();

        let empty_issuer = sign_group_state(&actors.owner, "", actors.state());
        assert_eq!(
            validate_group_state_v2(&empty_issuer),
            Err("empty issuer id")
        );
        assert_validate_err(
            &actors,
            "empty group id",
            |s| s.group_id.clear(),
            "empty group id",
        );
        assert_validate_err(
            &actors,
            "no members",
            |s| {
                s.members.clear();
                s.admins.clear();
                s.v2_members.clear();
                s.key_wraps.clear();
            },
            "group has no members",
        );
        assert_validate_err(
            &actors,
            "empty member id",
            move |s| {
                s.members.push(String::new());
                s.v2_members.push(sign_member_v2(&empty_member, "", 1, 0));
            },
            "empty member id",
        );
        assert_validate_err(
            &actors,
            "duplicate member id",
            |s| s.members.push(ADMIN.to_string()),
            "duplicate member id",
        );
        assert_validate_err(
            &actors,
            "empty creator id",
            |s| s.creator.clear(),
            "empty creator id",
        );
        assert_validate_err(
            &actors,
            "creator not a member",
            |s| {
                s.members.retain(|m| m != OWNER);
                s.v2_members.retain(|a| a.device_id != OWNER);
                s.key_wraps.retain(|w| w.member_id != OWNER);
            },
            "creator is not a member",
        );
        assert_validate_err(
            &actors,
            "empty admin id",
            |s| s.admins.push(String::new()),
            "empty admin id",
        );
        assert_validate_err(
            &actors,
            "admin not a member",
            |s| s.admins.push("outsider-device".to_string()),
            "admin is not a member",
        );
        assert_validate_err(
            &actors,
            "owner listed as admin",
            |s| s.admins.push(OWNER.to_string()),
            "creator must not be an admin",
        );
        assert_validate_err(
            &actors,
            "owner as the only admin",
            |s| s.admins = vec![OWNER.to_string()],
            "creator must not be an admin",
        );
        assert_validate_err(
            &actors,
            "duplicate admin id",
            |s| s.admins.push(ADMIN.to_string()),
            "duplicate admin id",
        );
    }

    #[test]
    fn validate_rejects_missing_duplicate_extra_and_invalid_attestations() {
        let actors = GroupActors::generate();
        let outsider = Identity::generate();
        let empty_id = Identity::generate();

        assert_validate_err(
            &actors,
            "missing member attestation",
            |s| s.v2_members.retain(|a| a.device_id != MEMBER),
            "missing member attestation",
        );
        assert_validate_err(
            &actors,
            "duplicate member attestation",
            |s| {
                let duplicate = member_attestation(s, OWNER);
                s.v2_members.push(duplicate);
            },
            "duplicate member attestation",
        );
        assert_validate_err(
            &actors,
            "extra attestation for non-member",
            move |s| {
                s.v2_members
                    .push(sign_member_v2(&outsider, "outsider", 1, 0));
            },
            "attestation is for a non-member",
        );
        assert_validate_err(
            &actors,
            "empty attestation device id",
            move |s| {
                s.v2_members.push(sign_member_v2(&empty_id, "", 1, 0));
            },
            "empty attestation device id",
        );
        assert_validate_err(
            &actors,
            "tampered member attestation",
            |s| {
                let target = s
                    .v2_members
                    .iter_mut()
                    .find(|a| a.device_id == MEMBER)
                    .expect("member attestation");
                target.version += 1;
            },
            "invalid member attestation signature",
        );
        assert_validate_err(
            &actors,
            "attestation copied to a non-member device id",
            |s| {
                let target = s
                    .v2_members
                    .iter_mut()
                    .find(|a| a.device_id == MEMBER)
                    .expect("member attestation");
                target.device_id = "outsider-device".to_string();
            },
            "attestation is for a non-member",
        );
    }

    #[test]
    fn validate_rejects_duplicate_or_foreign_key_wraps() {
        let actors = GroupActors::generate();

        assert_validate_err(
            &actors,
            "duplicate key wrap",
            |s| {
                let duplicate = s.key_wraps[0].clone();
                s.key_wraps.push(duplicate);
            },
            "duplicate key wrap for member",
        );
        assert_validate_err(
            &actors,
            "key wrap for non-member",
            |s| {
                s.key_wraps.push(GroupKeyWrapV2 {
                    member_id: "outsider-device".to_string(),
                    sealed_key: "sealed-outsider".to_string(),
                });
            },
            "key wrap is for a non-member",
        );
        assert_validate_err(
            &actors,
            "empty key wrap member id",
            |s| {
                s.key_wraps.push(GroupKeyWrapV2 {
                    member_id: String::new(),
                    sealed_key: "sealed-empty".to_string(),
                });
            },
            "empty key wrap member id",
        );
        assert_validate_ok(&actors, "wrap for every current member", |s| {
            s.key_wraps.push(GroupKeyWrapV2 {
                member_id: MEMBER.to_string(),
                sealed_key: "sealed-member".to_string(),
            });
        });
    }

    #[test]
    fn accept_rejects_states_signed_by_non_creators() {
        let actors = GroupActors::generate();
        let local = actors.owner_signed();

        let mut candidate_state = actors.state();
        candidate_state.state_version = 4;
        candidate_state.key_epoch = 3;
        candidate_state.name = "Signed by a non-creator".to_string();

        // 管理员公开以自己为 issuer 签发更高版本：结构合法，但无权签发
        let admin_issuer = sign_group_state(&actors.admin, ADMIN, candidate_state.clone());
        assert_eq!(validate_group_state_v2(&admin_issuer), Ok(()));
        assert_eq!(
            accept_group_state_after(Some(&local), &admin_issuer),
            Err("candidate issuer is not the local creator")
        );

        // 普通成员同样不能签发
        let member_issuer = sign_group_state(&actors.member, MEMBER, candidate_state.clone());
        assert_eq!(validate_group_state_v2(&member_issuer), Ok(()));
        assert_eq!(
            accept_group_state_after(Some(&local), &member_issuer),
            Err("candidate issuer is not the local creator")
        );

        // issuer 字段冒充 creator，但实际由管理员的密钥签名
        let spoofed = sign_group_state(&actors.admin, OWNER, candidate_state);
        assert_eq!(validate_group_state_v2(&spoofed), Ok(()));
        assert_eq!(
            accept_group_state_after(Some(&local), &spoofed),
            Err("candidate issuer key does not match the local creator key")
        );

        // 管理员自封新群主：即使状态结构自洽，local creator 仍是 OWNER
        let mut takeover_state = actors.state();
        takeover_state.state_version = 4;
        takeover_state.key_epoch = 3;
        takeover_state.creator = ADMIN.to_string();
        takeover_state.admins = vec![MEMBER.to_string()];
        let takeover = sign_group_state(&actors.admin, ADMIN, takeover_state);
        assert_eq!(validate_group_state_v2(&takeover), Ok(()));
        assert_eq!(
            accept_group_state_after(Some(&local), &takeover),
            Err("candidate issuer is not the local creator")
        );
    }

    #[test]
    fn accept_requires_strictly_higher_version_and_non_decreasing_key_epoch() {
        let actors = GroupActors::generate();
        let local = owner_signed_at(&actors, 5, 2);

        // 同版本、更低版本都拒绝
        let same_version = owner_signed_at(&actors, 5, 2);
        assert_eq!(
            accept_group_state_after(Some(&local), &same_version),
            Err("state version must strictly increase")
        );
        let lower_version = owner_signed_at(&actors, 4, 2);
        assert_eq!(
            accept_group_state_after(Some(&local), &lower_version),
            Err("state version must strictly increase")
        );

        // 版本更高但 epoch 回退：拒绝
        let lower_epoch = owner_signed_at(&actors, 6, 1);
        assert_eq!(
            accept_group_state_after(Some(&local), &lower_epoch),
            Err("key epoch must not decrease")
        );

        // 同 epoch + 更高版本：非换钥的元数据更新允许；clock 回退不影响判定
        let mut metadata_state = actors.state();
        metadata_state.state_version = 6;
        metadata_state.key_epoch = 2;
        metadata_state.name = "Renamed without rotation".to_string();
        metadata_state.clock = local.state.clock - 5_000;
        let metadata_update = sign_group_state(&actors.owner, OWNER, metadata_state);
        assert_eq!(validate_group_state_v2(&metadata_update), Ok(()));
        assert_eq!(
            accept_group_state_after(Some(&local), &metadata_update),
            Ok(())
        );

        // 更高 epoch + 更高版本允许
        let higher_epoch = owner_signed_at(&actors, 6, 3);
        assert_eq!(
            accept_group_state_after(Some(&local), &higher_epoch),
            Ok(())
        );
    }

    #[test]
    fn accept_rejects_changed_existing_member_keys() {
        let actors = GroupActors::generate();
        let local = actors.owner_signed();

        let new_admin = Identity::generate();
        let mut admin_key_change = actors.state();
        admin_key_change.state_version = 4;
        admin_key_change.key_epoch = 3;
        admin_key_change.v2_members.retain(|a| a.device_id != ADMIN);
        admin_key_change
            .v2_members
            .push(sign_member_v2(&new_admin, ADMIN, 2, 3));
        let admin_key_change = sign_group_state(&actors.owner, OWNER, admin_key_change);
        assert_eq!(validate_group_state_v2(&admin_key_change), Ok(()));
        assert_eq!(
            accept_group_state_after(Some(&local), &admin_key_change),
            Err("existing member public key changed")
        );

        let new_member = Identity::generate();
        let mut member_key_change = actors.state();
        member_key_change.state_version = 4;
        member_key_change.key_epoch = 3;
        member_key_change
            .v2_members
            .retain(|a| a.device_id != MEMBER);
        member_key_change
            .v2_members
            .push(sign_member_v2(&new_member, MEMBER, 2, 3));
        let member_key_change = sign_group_state(&actors.owner, OWNER, member_key_change);
        assert_eq!(validate_group_state_v2(&member_key_change), Ok(()));
        assert_eq!(
            accept_group_state_after(Some(&local), &member_key_change),
            Err("existing member public key changed")
        );

        // 连 creator 自己的旧成员密钥也不能在状态里换掉（换群主只能走转让）
        let new_owner = Identity::generate();
        let mut owner_key_change = actors.state();
        owner_key_change.state_version = 4;
        owner_key_change.key_epoch = 3;
        owner_key_change.v2_members.retain(|a| a.device_id != OWNER);
        owner_key_change
            .v2_members
            .push(sign_member_v2(&new_owner, OWNER, 2, 3));
        let owner_key_change = sign_group_state(&actors.owner, OWNER, owner_key_change);
        assert_eq!(validate_group_state_v2(&owner_key_change), Ok(()));
        assert_eq!(
            accept_group_state_after(Some(&local), &owner_key_change),
            Err("existing member public key changed")
        );
    }

    #[test]
    fn accept_allows_reattestation_member_add_and_member_remove() {
        let actors = GroupActors::generate();
        let local = actors.owner_signed();

        // 既有成员用同一公钥重新自签（version/features 变化）允许
        let mut reattest = actors.state();
        reattest.state_version = 4;
        reattest.key_epoch = 2;
        reattest.v2_members.retain(|a| a.device_id != ADMIN);
        reattest
            .v2_members
            .push(sign_member_v2(&actors.admin, ADMIN, 3, 0b1111));
        let reattest = sign_group_state(&actors.owner, OWNER, reattest);
        assert_eq!(validate_group_state_v2(&reattest), Ok(()));
        assert_eq!(accept_group_state_after(Some(&local), &reattest), Ok(()));

        // 新成员带来全新密钥不受“既有成员密钥不变”约束
        let newcomer = Identity::generate();
        let mut added = actors.state();
        added.state_version = 4;
        added.key_epoch = 3;
        added.members.push("newcomer-device".to_string());
        added
            .v2_members
            .push(sign_member_v2(&newcomer, "newcomer-device", 1, 1));
        let added = sign_group_state(&actors.owner, OWNER, added);
        assert_eq!(validate_group_state_v2(&added), Ok(()));
        assert_eq!(accept_group_state_after(Some(&local), &added), Ok(()));

        // 移除成员（其 wrap 可缺席）允许
        let mut removed = actors.state();
        removed.state_version = 4;
        removed.key_epoch = 3;
        removed.members.retain(|m| m != MEMBER);
        removed.v2_members.retain(|a| a.device_id != MEMBER);
        let removed = sign_group_state(&actors.owner, OWNER, removed);
        assert_eq!(validate_group_state_v2(&removed), Ok(()));
        assert_eq!(accept_group_state_after(Some(&local), &removed), Ok(()));
    }

    #[test]
    fn creator_transfer_is_signed_by_old_creator_and_only_new_creator_continues() {
        let actors = GroupActors::generate();
        let local = actors.owner_signed();

        // 旧群主签发转让：state.creator 改为 ADMIN
        let mut transfer_state = actors.state();
        transfer_state.state_version = 4;
        transfer_state.key_epoch = 3;
        transfer_state.creator = ADMIN.to_string();
        transfer_state.admins = vec![MEMBER.to_string()];
        let transfer = sign_group_state(&actors.owner, OWNER, transfer_state);
        assert_eq!(validate_group_state_v2(&transfer), Ok(()));
        assert_eq!(
            creator_ed25519_from_state(&transfer.state, ADMIN),
            Some(actors.admin.ed25519_public_b64())
        );
        assert_eq!(accept_group_state_after(Some(&local), &transfer), Ok(()));

        let mut next_state = actors.state();
        next_state.state_version = 5;
        next_state.key_epoch = 3;
        next_state.creator = ADMIN.to_string();
        next_state.admins = vec![MEMBER.to_string()];
        next_state.name = "After transfer".to_string();

        // 新群主签发 state_version+1：接受
        let next = sign_group_state(&actors.admin, ADMIN, next_state.clone());
        assert_eq!(validate_group_state_v2(&next), Ok(()));
        assert_eq!(accept_group_state_after(Some(&transfer), &next), Ok(()));

        // 旧群主继续签（即使状态字段仍写着新群主）：拒绝
        let old_creator_continues = sign_group_state(&actors.owner, OWNER, next_state);
        assert_eq!(validate_group_state_v2(&old_creator_continues), Ok(()));
        assert_eq!(
            accept_group_state_after(Some(&transfer), &old_creator_continues),
            Err("candidate issuer is not the local creator")
        );

        // 旧群主试图把 creator 改回自己：同样拒绝
        let mut reclaim_state = actors.state();
        reclaim_state.state_version = 5;
        reclaim_state.key_epoch = 3;
        reclaim_state.creator = OWNER.to_string();
        reclaim_state.admins = vec![ADMIN.to_string()];
        let reclaim = sign_group_state(&actors.owner, OWNER, reclaim_state);
        assert_eq!(validate_group_state_v2(&reclaim), Ok(()));
        assert_eq!(
            accept_group_state_after(Some(&transfer), &reclaim),
            Err("candidate issuer is not the local creator")
        );

        // 新群主可以再签发一次转让，把 owner 交回旧群主
        let mut return_state = actors.state();
        return_state.state_version = 5;
        return_state.key_epoch = 3;
        return_state.creator = OWNER.to_string();
        return_state.admins = vec![MEMBER.to_string()];
        let returned = sign_group_state(&actors.admin, ADMIN, return_state);
        assert_eq!(validate_group_state_v2(&returned), Ok(()));
        assert_eq!(accept_group_state_after(Some(&transfer), &returned), Ok(()));
    }

    #[test]
    fn accept_rejects_a_candidate_for_another_group() {
        let actors = GroupActors::generate();
        let local = actors.owner_signed();

        let mut other_group_state = actors.state();
        other_group_state.group_id = "group-2".to_string();
        other_group_state.state_version = 4;
        other_group_state.key_epoch = 3;
        let other_group = sign_group_state(&actors.owner, OWNER, other_group_state);
        assert_eq!(validate_group_state_v2(&other_group), Ok(()));
        assert_eq!(
            accept_group_state_after(Some(&local), &other_group),
            Err("candidate group id differs from local state")
        );
    }

    #[test]
    fn bootstrap_accepts_only_structurally_valid_states() {
        let actors = GroupActors::generate();
        let valid = actors.owner_signed();
        assert_eq!(accept_group_state_after(None, &valid), Ok(()));

        let mut missing_attestation = actors.state();
        missing_attestation
            .v2_members
            .retain(|a| a.device_id != MEMBER);
        let missing_attestation = sign_group_state(&actors.owner, OWNER, missing_attestation);
        assert_eq!(
            accept_group_state_after(None, &missing_attestation),
            Err("missing member attestation")
        );

        let mut bad_signature = valid.clone();
        bad_signature.sig = "not base64!".to_string();
        assert_eq!(
            accept_group_state_after(None, &bad_signature),
            Err("invalid group state signature")
        );
    }

    #[test]
    fn acceptance_validation_rejects_malformed_inputs_without_panicking() {
        let actors = GroupActors::generate();
        let valid = actors.owner_signed();
        let long_b64 = "A".repeat(64);
        for bad in ["", "not base64!", "AAAA", long_b64.as_str()] {
            let mut env = valid.clone();
            env.sig = bad.to_string();
            assert_eq!(
                validate_group_state_v2(&env),
                Err("invalid group state signature"),
                "bad state sig must be rejected: {bad}"
            );
            assert!(
                accept_group_state_after(None, &env).is_err(),
                "bootstrap must reject bad state sig: {bad}"
            );
        }

        let mut bad_issuer_key = valid.clone();
        bad_issuer_key.issuer_ed25519 = "not base64!".to_string();
        assert_eq!(
            validate_group_state_v2(&bad_issuer_key),
            Err("invalid group state signature")
        );

        let mut bad_member_key = actors.state();
        let target = bad_member_key
            .v2_members
            .iter_mut()
            .find(|a| a.device_id == MEMBER)
            .expect("member attestation");
        target.ed25519_pubkey = "not base64!".to_string();
        let bad_member_key = sign_group_state(&actors.owner, OWNER, bad_member_key);
        assert_eq!(
            validate_group_state_v2(&bad_member_key),
            Err("invalid member attestation signature")
        );

        // 损坏的 local creator 证明必须失败关闭，不能 panic
        let mut bad_local_state = actors.state();
        let owner_target = bad_local_state
            .v2_members
            .iter_mut()
            .find(|a| a.device_id == OWNER)
            .expect("owner attestation");
        owner_target.sig = "not base64!".to_string();
        let bad_local = sign_group_state(&actors.owner, OWNER, bad_local_state);
        let candidate = owner_signed_at(&actors, 4, 3);
        assert_eq!(
            accept_group_state_after(Some(&bad_local), &candidate),
            Err("local creator attestation is invalid")
        );
        assert_eq!(creator_ed25519_from_state(&bad_local.state, OWNER), None);
    }

    // ------------------------------------------------------------------
    // `build_owner_group_state_v2`：群主侧纯构建器（不落库、不发送）
    // ------------------------------------------------------------------

    /// 用 `actors.state()` 的当前名册/群名/管理员造一份合成 `Group`。
    fn builder_group(actors: &GroupActors) -> crate::state::Group {
        let state = actors.state();
        crate::state::Group {
            id: state.group_id,
            name: state.name,
            creator: state.creator,
            members: state.members,
            admins: state.admins,
            history_status: None,
        }
    }

    fn builder_fixture() -> (GroupActors, crate::state::Group, Vec<MemberV2Attestation>) {
        let actors = GroupActors::generate();
        let group = builder_group(&actors);
        let attestations = vec![
            sign_member_v2(&actors.owner, OWNER, MEMBER_V2_VERSION, 0),
            sign_member_v2(&actors.admin, ADMIN, MEMBER_V2_VERSION, 0),
            sign_member_v2(&actors.member, MEMBER, MEMBER_V2_VERSION, 0),
        ];
        (actors, group, attestations)
    }

    #[test]
    fn build_owner_group_state_v2_first_state_is_version_one_and_validly_signed() {
        let (actors, group, attestations) = builder_fixture();
        let clock = 1_700_000_123_456;
        let env = build_owner_group_state_v2(
            &actors.owner,
            OWNER,
            &group,
            None,
            &attestations,
            clock,
            None,
        )
        .expect("owner with complete attestations must build the first state");

        assert_eq!(env.issuer, OWNER);
        assert_eq!(env.issuer_ed25519, actors.owner.ed25519_public_b64());
        assert_eq!(env.state.group_id, GROUP);
        assert_eq!(
            env.state.state_version, 1,
            "first state must start at version 1"
        );
        assert_eq!(
            env.state.key_epoch, 0,
            "first state must not invent a key epoch"
        );
        assert_eq!(env.state.name, group.name);
        assert_eq!(env.state.creator, group.creator);
        assert_eq!(env.state.admins, group.admins);
        assert_eq!(env.state.members, group.members);
        assert_eq!(env.state.v2_members, attestations);
        assert!(
            env.state.key_wraps.is_empty(),
            "builder must not invent key wraps"
        );
        assert_eq!(env.state.clock, clock);
        assert!(verify_group_state_envelope(&env));
        assert_eq!(validate_group_state_v2(&env), Ok(()));
        assert_eq!(accept_group_state_after(None, &env), Ok(()));
    }

    #[test]
    fn build_owner_group_state_v2_increments_version_and_preserves_active_key_epoch() {
        let (actors, group, attestations) = builder_fixture();
        let first =
            build_owner_group_state_v2(&actors.owner, OWNER, &group, None, &attestations, 10, None)
                .expect("first state");
        let second = build_owner_group_state_v2(
            &actors.owner,
            OWNER,
            &group,
            Some(&first),
            &attestations,
            20,
            None,
        )
        .expect("second state");
        assert_eq!(
            second.state.state_version, 2,
            "next state must increment by one"
        );
        assert_eq!(second.state.key_epoch, 0);
        assert!(second.state.key_wraps.is_empty());

        // 本地已接受状态带更高版本、active epoch 与既有封装：只继承版本号与 epoch，
        // 不照抄旧封装（本计划不换钥，也不伪造新封装）。
        let local = actors.owner_signed();
        assert_eq!(local.state.state_version, 3);
        assert_eq!(local.state.key_epoch, 2);
        assert!(
            !local.state.key_wraps.is_empty(),
            "positive control: the local state actually carries wraps"
        );
        let next = build_owner_group_state_v2(
            &actors.owner,
            OWNER,
            &group,
            Some(&local),
            &attestations,
            30,
            None,
        )
        .expect("next state");
        assert_eq!(next.state.state_version, 4);
        assert_eq!(
            next.state.key_epoch, 2,
            "active key_epoch must be preserved when not changing keys"
        );
        assert!(
            next.state.key_wraps.is_empty(),
            "this plan does not add or carry key wraps"
        );
        assert_eq!(next.state.clock, 30);
        assert!(verify_group_state_envelope(&next));
        assert_eq!(validate_group_state_v2(&next), Ok(()));
        assert_eq!(accept_group_state_after(Some(&local), &next), Ok(()));
    }

    #[test]
    fn build_owner_group_state_v2_uses_current_group_roster_name_and_admins_over_local_state() {
        let (actors, mut group, attestations) = builder_fixture();
        group.name = "Renamed Engineering".to_string();
        group.admins = vec![MEMBER.to_string()];
        let local = actors.owner_signed();
        assert_eq!(local.state.name, "Engineering");
        assert_eq!(local.state.admins, vec![ADMIN.to_string()]);

        let env = build_owner_group_state_v2(
            &actors.owner,
            OWNER,
            &group,
            Some(&local),
            &attestations,
            40,
            None,
        )
        .expect("current group roster must be signable over the local state");
        assert_eq!(env.state.name, "Renamed Engineering");
        assert_eq!(env.state.admins, vec![MEMBER.to_string()]);
        assert_eq!(env.state.members, group.members);
        assert_eq!(env.state.creator, OWNER);
        assert_eq!(env.state.state_version, 4);
        assert_eq!(validate_group_state_v2(&env), Ok(()));
        assert_eq!(accept_group_state_after(Some(&local), &env), Ok(()));
    }

    #[test]
    fn build_owner_group_state_v2_rejects_non_owner_issuer() {
        let (actors, group, attestations) = builder_fixture();
        assert_eq!(
            build_owner_group_state_v2(&actors.admin, ADMIN, &group, None, &attestations, 1, None)
                .unwrap_err(),
            "issuer is not the group creator"
        );
        assert_eq!(
            build_owner_group_state_v2(&actors.owner, "", &group, None, &attestations, 1, None)
                .unwrap_err(),
            "issuer is not the group creator"
        );
        // 即使拿着真群主的身份，issuer 标签不是群主也必须拒绝。
        assert_eq!(
            build_owner_group_state_v2(&actors.owner, ADMIN, &group, None, &attestations, 1, None)
                .unwrap_err(),
            "issuer is not the group creator"
        );
    }

    #[test]
    fn build_owner_group_state_v2_rejects_non_creator_identity_even_with_owner_issuer_label() {
        let (actors, group, attestations) = builder_fixture();
        let local = actors.owner_signed();
        let wrong_key_message = "identity key does not match the creator attestation key";

        // 仅把 issuer 写成 OWNER 不够：管理员/普通成员的身份不能签出群主状态。
        assert_eq!(
            build_owner_group_state_v2(&actors.admin, OWNER, &group, None, &attestations, 1, None)
                .unwrap_err(),
            wrong_key_message
        );
        assert_eq!(
            build_owner_group_state_v2(
                &actors.admin,
                OWNER,
                &group,
                Some(&local),
                &attestations,
                1,
                None,
            )
            .unwrap_err(),
            wrong_key_message
        );
        assert_eq!(
            build_owner_group_state_v2(&actors.member, OWNER, &group, None, &attestations, 1, None)
                .unwrap_err(),
            wrong_key_message
        );

        // 阳性对照：真正的群主身份 + 同一组输入在无/有 local 时都仍然成功。
        let valid_first =
            build_owner_group_state_v2(&actors.owner, OWNER, &group, None, &attestations, 1, None)
                .expect("real creator identity must still build without local state");
        assert_eq!(
            valid_first.issuer_ed25519,
            actors.owner.ed25519_public_b64()
        );
        assert_eq!(validate_group_state_v2(&valid_first), Ok(()));
        let valid_next = build_owner_group_state_v2(
            &actors.owner,
            OWNER,
            &group,
            Some(&local),
            &attestations,
            1,
            None,
        )
        .expect("real creator identity must still build the next state");
        assert_eq!(valid_next.issuer_ed25519, actors.owner.ed25519_public_b64());
        assert_eq!(validate_group_state_v2(&valid_next), Ok(()));
        assert_eq!(accept_group_state_after(Some(&local), &valid_next), Ok(()));
    }

    #[test]
    fn build_owner_group_state_v2_rejects_next_state_that_local_acceptance_would_reject() {
        let (actors, group, attestations) = builder_fixture();
        let local = actors.owner_signed();

        // 同一成员被重新用另一把密钥自签（证明本身有效、名册不变）：结构校验过得去，
        // 但本地已接受状态记得旧公钥 ⇒ `accept_group_state_after` 必须拒绝，构建器不能签出它。
        let rotated_identity = Identity::generate();
        let mut rotated_attestations = attestations.clone();
        let target = rotated_attestations
            .iter_mut()
            .find(|a| a.device_id == MEMBER)
            .expect("member attestation");
        *target = sign_member_v2(&rotated_identity, MEMBER, MEMBER_V2_VERSION, 0);
        assert!(verify_member_v2_attestation(target));
        assert_ne!(target.ed25519_pubkey, actors.member.ed25519_public_b64());

        assert_eq!(
            build_owner_group_state_v2(
                &actors.owner,
                OWNER,
                &group,
                Some(&local),
                &rotated_attestations,
                1,
                None,
            )
            .unwrap_err(),
            "existing member public key changed"
        );

        // 阳性对照：没有本地状态时这只是结构自洽的首次锚点，构建器可以签（拒绝来自
        // `accept_group_state_after` 的本地续接检查，而不是成员证明验签失败）。
        let first = build_owner_group_state_v2(
            &actors.owner,
            OWNER,
            &group,
            None,
            &rotated_attestations,
            1,
            None,
        )
        .expect("structurally valid first state with re-attested member key");
        assert_eq!(validate_group_state_v2(&first), Ok(()));
    }

    #[test]
    fn build_owner_group_state_v2_rejects_missing_duplicate_nonmember_and_invalid_proofs() {
        let (actors, group, attestations) = builder_fixture();
        let build = |proofs: &[MemberV2Attestation]| {
            build_owner_group_state_v2(&actors.owner, OWNER, &group, None, proofs, 1, None)
        };

        let mut missing = attestations.clone();
        missing.retain(|a| a.device_id != MEMBER);
        assert_eq!(build(&missing).unwrap_err(), "missing member attestation");

        let mut duplicate = attestations.clone();
        duplicate.push(attestations[0].clone());
        assert_eq!(
            build(&duplicate).unwrap_err(),
            "duplicate member attestation"
        );

        let stranger = Identity::generate();
        let mut extra = attestations.clone();
        extra.push(sign_member_v2(
            &stranger,
            "stranger-device",
            MEMBER_V2_VERSION,
            0,
        ));
        assert_eq!(
            build(&extra).unwrap_err(),
            "attestation is for a non-member"
        );

        // 证明里的 device_id 与名册对不上（改成非成员；或清空）都必须拒绝。
        let mut foreign_device = attestations.clone();
        foreign_device
            .iter_mut()
            .find(|a| a.device_id == MEMBER)
            .expect("member attestation")
            .device_id = "someone-else".to_string();
        assert_eq!(
            build(&foreign_device).unwrap_err(),
            "attestation is for a non-member"
        );

        let mut empty_device = attestations.clone();
        empty_device
            .iter_mut()
            .find(|a| a.device_id == MEMBER)
            .expect("member attestation")
            .device_id
            .clear();
        assert_eq!(
            build(&empty_device).unwrap_err(),
            "empty attestation device id"
        );

        // 公钥被换 / 签名字节被改：都必须经 e2ee_v2 验签拒绝，而不是直接信输入。
        let mut wrong_key = attestations.clone();
        wrong_key
            .iter_mut()
            .find(|a| a.device_id == MEMBER)
            .expect("member attestation")
            .ed25519_pubkey = actors.admin.ed25519_public_b64();
        assert_eq!(
            build(&wrong_key).unwrap_err(),
            "invalid member attestation signature"
        );

        let mut forged = attestations.clone();
        forged
            .iter_mut()
            .find(|a| a.device_id == MEMBER)
            .expect("member attestation")
            .sig = "not base64!".to_string();
        assert_eq!(
            build(&forged).unwrap_err(),
            "invalid member attestation signature"
        );
    }

    #[test]
    fn build_owner_group_state_v2_rejects_invalid_group_shapes_foreign_local_and_overflow() {
        let (actors, group, attestations) = builder_fixture();

        let mut creator_in_admins = group.clone();
        creator_in_admins.admins.push(OWNER.to_string());
        assert_eq!(
            build_owner_group_state_v2(
                &actors.owner,
                OWNER,
                &creator_in_admins,
                None,
                &attestations,
                1,
                None,
            )
            .unwrap_err(),
            "creator must not be an admin"
        );

        let mut empty = group.clone();
        empty.members.clear();
        assert_eq!(
            build_owner_group_state_v2(&actors.owner, OWNER, &empty, None, &[], 1, None)
                .unwrap_err(),
            "group has no members"
        );

        let mut no_id = group.clone();
        no_id.id.clear();
        assert_eq!(
            build_owner_group_state_v2(&actors.owner, OWNER, &no_id, None, &attestations, 1, None)
                .unwrap_err(),
            "empty group id"
        );

        let mut foreign_local = actors.owner_signed();
        foreign_local.state.group_id = "other-group".to_string();
        assert_eq!(
            build_owner_group_state_v2(
                &actors.owner,
                OWNER,
                &group,
                Some(&foreign_local),
                &attestations,
                1,
                None,
            )
            .unwrap_err(),
            "local state belongs to a different group"
        );

        let mut mismatched_local_creator = actors.owner_signed();
        mismatched_local_creator.state.creator = ADMIN.to_string();
        assert_eq!(
            build_owner_group_state_v2(
                &actors.owner,
                OWNER,
                &group,
                Some(&mismatched_local_creator),
                &attestations,
                1,
                None,
            )
            .unwrap_err(),
            "local state creator does not match the group creator"
        );

        let mut max_version = actors.owner_signed();
        max_version.state.state_version = u64::MAX;
        assert_eq!(
            build_owner_group_state_v2(
                &actors.owner,
                OWNER,
                &group,
                Some(&max_version),
                &attestations,
                1,
                None,
            )
            .unwrap_err(),
            "state version overflow"
        );
    }

    #[test]
    fn build_owner_group_state_v2_carries_invite_batches_for_every_current_member() {
        let (actors, group, attestations) = builder_fixture();
        let mut ledger = BTreeMap::new();
        ledger.insert(MEMBER.to_string(), 4u64);
        let env = build_owner_group_state_v2(
            &actors.owner,
            OWNER,
            &group,
            None,
            &attestations,
            10,
            Some(&ledger),
        )
        .expect("owner with invite ledger must build");
        assert_eq!(
            env.state.invite_batches.get(MEMBER),
            Some(&4),
            "显式账本里的当前批次必须进签名状态"
        );
        assert_eq!(env.state.invite_batches.get(OWNER), Some(&0));
        assert_eq!(env.state.invite_batches.get(ADMIN), Some(&0));
        assert_eq!(
            env.state.invite_batches.len(),
            group.members.len(),
            "新状态必须带齐每个当前成员的批次（含 0）"
        );
        assert!(verify_group_state_envelope(&env));
        assert_eq!(validate_group_state_v2(&env), Ok(()));

        // 后续状态未显式给批次时沿用本地已接受状态里的签名快照（不能把已传达的批次丢掉）。
        let next = build_owner_group_state_v2(
            &actors.owner,
            OWNER,
            &group,
            Some(&env),
            &attestations,
            11,
            None,
        )
        .expect("next state");
        assert_eq!(next.state.invite_batches, env.state.invite_batches);

        // 非当前成员键拒绝。
        let mut bad = BTreeMap::new();
        bad.insert("stranger-device".to_string(), 1u64);
        assert_eq!(
            build_owner_group_state_v2(
                &actors.owner,
                OWNER,
                &group,
                None,
                &attestations,
                10,
                Some(&bad),
            )
            .unwrap_err(),
            "invite batch is for a non-member"
        );
    }
}

#[cfg(test)]
mod leave_proof_tests {
    use super::{
        group_member_leave_v2_signing_bytes, sign_group_member_leave_v2,
        verify_group_member_leave_v2, GroupMemberLeaveProofV2, GROUP_MEMBER_LEAVE_V2_DOMAIN,
        MEMBER_V2_DOMAIN,
    };
    use crate::crypto::Identity;

    const GROUP: &str = "g-leave";
    const MEMBER: &str = "member-device";
    const EVENT: &str = "event-0001";

    fn proof() -> (Identity, GroupMemberLeaveProofV2) {
        let identity = Identity::generate();
        let proof = sign_group_member_leave_v2(&identity, MEMBER, GROUP, 2, 7, EVENT);
        (identity, proof)
    }

    /// 域前缀是线上契约：必须精确等于 `gosslan-leave-v1`，且与成员证明域隔离。
    #[test]
    fn leave_proof_domain_is_gosslan_leave_v1_and_separate_from_member_domain() {
        assert_eq!(GROUP_MEMBER_LEAVE_V2_DOMAIN, b"gosslan-leave-v1");
        assert_ne!(GROUP_MEMBER_LEAVE_V2_DOMAIN, MEMBER_V2_DOMAIN);
        let bytes = group_member_leave_v2_signing_bytes(GROUP, MEMBER, 2, 7, EVENT);
        let parsed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let tuple = parsed.as_array().expect("签名材料必须是 JSON 元组");
        assert_eq!(tuple.len(), 6, "域前缀 + 五个绑定字段");
        let domain: Vec<u8> = tuple[0]
            .as_array()
            .expect("域前缀按既有 v2 签名惯例序列化为字节数组")
            .iter()
            .map(|v| v.as_u64().expect("域字节") as u8)
            .collect();
        assert_eq!(domain, b"gosslan-leave-v1");
        assert!(
            tuple[1] == GROUP
                && tuple[2] == MEMBER
                && tuple[3] == 2
                && tuple[4] == 7
                && tuple[5] == EVENT,
            "签名材料必须把域前缀与全部五个绑定字段放进同一元组: {tuple:?}"
        );
    }

    #[test]
    fn signed_leave_proof_roundtrips_and_verifies_under_member_key() {
        let (identity, proof) = proof();
        assert_eq!(proof.group_id, GROUP);
        assert_eq!(proof.device_id, MEMBER);
        assert_eq!(proof.invitation_number, 2);
        assert_eq!(proof.state_version, 7);
        assert_eq!(proof.event_id, EVENT);
        assert!(!proof.sig.is_empty());
        assert!(
            verify_group_member_leave_v2(&proof, &identity.ed25519_public_b64()),
            "成员自己公钥必须能验证刚签发的证明"
        );
        let json = serde_json::to_string(&proof).unwrap();
        let back: GroupMemberLeaveProofV2 = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back, proof,
            "证明必须可被原样序列化/反序列化（转告保存原样）"
        );
    }

    /// 每个绑定字段都必须被签名覆盖：逐一篡改后验签必须失败。
    #[test]
    fn every_bound_field_and_signature_is_covered() {
        let (identity, good) = proof();
        let key = identity.ed25519_public_b64();
        assert!(verify_group_member_leave_v2(&good, &key));

        type ProofTamper = (&'static str, Box<dyn Fn(&mut GroupMemberLeaveProofV2)>);
        let tamper: Vec<ProofTamper> = vec![
            ("group_id", Box::new(|p| p.group_id.push_str("-other"))),
            ("device_id", Box::new(|p| p.device_id.push_str("-other"))),
            ("invitation_number", Box::new(|p| p.invitation_number += 1)),
            ("state_version", Box::new(|p| p.state_version += 1)),
            ("event_id", Box::new(|p| p.event_id.push_str("-other"))),
            (
                "sig",
                Box::new(|p| p.sig = Identity::generate().sign_b64(b"other")),
            ),
        ];
        for (field, mutate) in tamper {
            let mut bad = good.clone();
            mutate(&mut bad);
            assert!(
                !verify_group_member_leave_v2(&bad, &key),
                "篡改 {field} 后必须验签失败"
            );
        }

        assert!(
            !verify_group_member_leave_v2(&good, &Identity::generate().ed25519_public_b64()),
            "另一把公钥不能验证该证明"
        );
        let mut empty_event = good.clone();
        empty_event.event_id.clear();
        assert!(!verify_group_member_leave_v2(&empty_event, &key));
        let mut overlong_event = good.clone();
        overlong_event.event_id = "e".repeat(129);
        assert!(!verify_group_member_leave_v2(&overlong_event, &key));
    }

    /// 同一设备/群/批次/状态版本但不同 event_id 必须是不同签名（唯一事件 id 参与签名）。
    #[test]
    fn distinct_event_ids_produce_distinct_proofs() {
        let identity = Identity::generate();
        let a = sign_group_member_leave_v2(&identity, MEMBER, GROUP, 0, 1, "event-a");
        let b = sign_group_member_leave_v2(&identity, MEMBER, GROUP, 0, 1, "event-b");
        assert_ne!(a.sig, b.sig);
        assert!(verify_group_member_leave_v2(
            &a,
            &identity.ed25519_public_b64()
        ));
        assert!(verify_group_member_leave_v2(
            &b,
            &identity.ed25519_public_b64()
        ));
    }

    /// 成员能力证明的签名不能冒充退群证明（域隔离）；空字段/非法签名不 panic。
    #[test]
    fn malformed_proofs_and_other_domains_are_rejected_without_panicking() {
        let identity = Identity::generate();
        let key = identity.ed25519_public_b64();
        let member_bytes = super::member_v2_signing_bytes(MEMBER, &key, 1, 0);
        let wrong_domain_sig = identity.sign_b64(&member_bytes);
        let cross = GroupMemberLeaveProofV2 {
            group_id: GROUP.into(),
            device_id: MEMBER.into(),
            invitation_number: 0,
            state_version: 1,
            event_id: EVENT.into(),
            sig: wrong_domain_sig,
        };
        assert!(
            !verify_group_member_leave_v2(&cross, &key),
            "成员能力证明域的签名不能通过退群证明校验"
        );
        for bad in ["", "not base64!", "AAAA"] {
            let mut p = proof().1;
            p.sig = bad.into();
            assert!(!verify_group_member_leave_v2(&p, &key));
        }
    }
}
