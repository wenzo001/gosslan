// 职责边界：
// - settings KV（`gsv2:{group_id}`）中已接受的 v2 群状态：严格读取、写入与接受判定
// - 只写 settings KV；不改 `groups` 表、不建表/不迁移、不接网络、GroupKey 或 UI

use crate::e2ee_v2::{accept_group_state_after, validate_group_state_v2, GroupStateEnvelopeV2};

/// settings 里一份已接受 v2 群状态的存储键。按群 id 隔离，一个群一份。
#[allow(dead_code)] // 由 GroupKey v2 接线计划使用（本计划只落存储/接受助手）。
fn group_state_v2_key(group_id: &str) -> String {
    format!("gsv2:{group_id}")
}

#[allow(dead_code)] // 由 GroupKey v2 接线计划使用（本计划只落存储/接受助手）。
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
#[allow(dead_code)] // 由 GroupKey v2 接线计划使用（本计划只落存储/接受助手）。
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

/// 把一份 v2 群状态写入 settings 键 `gsv2:{group_id}`。
///
/// **调用方必须先校验**（正常入口是 [`accept_group_state_v2`]）：本函数不重复
/// `validate_group_state_v2`，也不碰 `groups` 表。单条 UPSERT 原子生效；JSON 序列化
/// 失败映射为 `rusqlite::Error::ToSqlConversionFailure`，不 panic。
#[allow(dead_code)] // 由 GroupKey v2 接线计划使用（本计划只落存储/接受助手）。
pub fn set_group_state_v2(
    conn: &Connection,
    envelope: &GroupStateEnvelopeV2,
) -> rusqlite::Result<()> {
    let value = serde_json::to_string(envelope)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    set_setting(conn, &group_state_v2_key(&envelope.state.group_id), &value)
}

/// 校验并接受一份 v2 群状态；只有全部检查通过才写入 `gsv2:{group_id}`。
///
/// - 候选自身先过 [`validate_group_state_v2`]（签名、名册、成员证明、密钥封装）。
/// - 本地已有状态：严格读回后交给 [`accept_group_state_after`] 判断（同群、由本地
///   `creator` 签发、`state_version` 严格递增、`key_epoch` 不回退、既有成员公钥不变）。
/// - 本地无状态（首次 bootstrap）：必须有同 id 的 legacy `groups` 行，且其 `creator`、
///   成员集合、管理员集合（后两者与顺序无关）与候选完全一致；`issuer` 必须等于
///   `state.creator`；再走 [`accept_group_state_after`] 的 `None` 分支做结构校验。
/// - 本地存储损坏/读失败、legacy 群读取失败都直接报错，**不会被当成"首次状态"**；
///   任何拒绝都在写入之前返回，因此不会留下半份状态。
#[allow(dead_code)] // 由 GroupKey v2 接线计划使用（本计划只落存储/接受助手）。
pub fn accept_group_state_v2(
    conn: &Connection,
    candidate: &GroupStateEnvelopeV2,
) -> Result<(), String> {
    let group_id = candidate.state.group_id.as_str();
    validate_group_state_v2(candidate)
        .map_err(|e| format!("rejected v2 group state for group {group_id:?}: {e}"))?;

    let local = get_group_state_v2(conn, group_id)?;
    if let Some(local) = local.as_ref() {
        accept_group_state_after(Some(local), candidate)
            .map_err(|e| format!("rejected v2 group state for group {group_id:?}: {e}"))?;
    } else {
        let legacy = get_group_checked(conn, group_id)
            .map_err(|e| format!("failed to read legacy group {group_id:?}: {e}"))?
            .ok_or_else(|| {
                format!(
                    "rejected initial v2 group state for group {group_id:?}: legacy group not found"
                )
            })?;
        if legacy.creator != candidate.state.creator {
            return Err(format!(
                "rejected initial v2 group state for group {group_id:?}: legacy creator {:?} differs from candidate creator {:?}",
                legacy.creator, candidate.state.creator
            ));
        }
        if sorted_ids(legacy.members) != sorted_ids(candidate.state.members.clone()) {
            return Err(format!(
                "rejected initial v2 group state for group {group_id:?}: legacy members differ from candidate members"
            ));
        }
        if sorted_ids(legacy.admins) != sorted_ids(candidate.state.admins.clone()) {
            return Err(format!(
                "rejected initial v2 group state for group {group_id:?}: legacy admins differ from candidate admins"
            ));
        }
        if candidate.issuer != candidate.state.creator {
            return Err(format!(
                "rejected initial v2 group state for group {group_id:?}: issuer {:?} is not candidate creator {:?}",
                candidate.issuer, candidate.state.creator
            ));
        }
        accept_group_state_after(None, candidate)
            .map_err(|e| format!("rejected initial v2 group state for group {group_id:?}: {e}"))?;
    }

    set_group_state_v2(conn, candidate)
        .map_err(|e| format!("failed to persist v2 group state for group {group_id:?}: {e}"))
}

#[cfg(test)]
mod group_state_v2_tests {
    use super::{
        accept_group_state_v2, create_group, get_group_checked, get_group_state_v2, get_setting,
        replace_group_admins, set_group_state_v2, set_setting,
    };
    use crate::crypto::Identity;
    use crate::db::SCHEMA;
    use crate::e2ee_v2::{
        sign_group_state, sign_member_v2, GroupKeyWrapV2, GroupStateEnvelopeV2, GroupStateV2,
        MEMBER_V2_VERSION,
    };
    use rusqlite::{params, Connection};

    const GROUP: &str = "group-v2";
    const OWNER: &str = "owner-device";
    const ADMIN_A: &str = "admin-a-device";
    const ADMIN_B: &str = "admin-b-device";
    const MEMBER: &str = "member-device";
    const NEWCOMER: &str = "newcomer-device";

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

    fn conn_with_legacy_group(_actors: &GroupActors) -> Connection {
        let conn = mem_with_schema();
        // 成员与管理员顺序都与候选状态相反，用来证明比较按集合而非序列。
        create_group(
            &conn,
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
        replace_group_admins(&conn, GROUP, &[ADMIN_A.to_string(), ADMIN_B.to_string()])
            .expect("写 legacy 管理员");
        conn
    }

    fn stored_raw(conn: &Connection) -> Option<String> {
        get_setting(conn, &format!("gsv2:{GROUP}"))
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
}
