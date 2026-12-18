//! E2EE v2 群状态模型（纯协议层）。
//!
//! 只定义受签名保护的群状态/成员能力证明类型与密码学校验，不接网络、数据库或 UI，
//! 也不改动 v1 的 `GroupKey`。群状态签名覆盖签发者 id、签发者 Ed25519 公钥与
//! [`GroupStateV2`] 的全部字段；成员 v2 能力证明覆盖 `device_id`、公钥、`version`、
//! `features`。两类材料都是带域前缀的 `serde_json` 元组：用途互不通用，字符串里的
//! 分隔符也不会造成字段边界歧义。
//!
//! [`verify_group_state_envelope`] **只做密码学校验**（签名是否由 `issuer_ed25519`
//! 对这份内容签发），不判断签发者是否当前群主、版本是否单调或成员名册是否完整；
//! 那些接受规则由后续任务在本模块上实现。

use serde::{Deserialize, Serialize};

use crate::crypto::{verify_signature, Identity};

/// 群状态签名材料的固定域前缀（与成员证明及其它签名用途隔离）。
pub const GROUP_STATE_V2_DOMAIN: &[u8] = b"gosslan-e2ee-v2-group-state";
/// 成员 v2 能力证明签名材料的固定域前缀。
pub const MEMBER_V2_DOMAIN: &[u8] = b"gosslan-e2ee-v2-member";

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
}

/// 带签发者身份与签名的群状态封套；`sig` 覆盖 `issuer`、`issuer_ed25519` 与 `state`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupStateEnvelopeV2 {
    pub state: GroupStateV2,
    pub issuer: String,
    pub issuer_ed25519: String,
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

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: &str = "owner-device";
    const ADMIN: &str = "admin-device";
    const MEMBER: &str = "member-device";
    const GROUP: &str = "group-1";

    fn sample_state() -> (Identity, GroupStateV2) {
        let owner = Identity::generate();
        let admin = Identity::generate();
        let member = Identity::generate();
        let state = GroupStateV2 {
            group_id: GROUP.to_string(),
            state_version: 3,
            key_epoch: 2,
            name: "Engineering".to_string(),
            creator: OWNER.to_string(),
            admins: vec![ADMIN.to_string()],
            members: vec![OWNER.to_string(), ADMIN.to_string(), MEMBER.to_string()],
            v2_members: vec![
                sign_member_v2(&owner, OWNER, 2, 3),
                sign_member_v2(&admin, ADMIN, 2, 3),
                sign_member_v2(&member, MEMBER, 2, 3),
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
        };
        (owner, state)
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
}
