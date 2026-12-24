// 群治理事件：改名、移除成员、群主转让、成员退群
// 从 transport.rs 搬出：`include!` 回同一模块 ⇒ 模块路径、可见性、测试全名一字不变。
// 大文件拆分第三批；守卫视图与领域图的分册清单一同登记。

/// 处理群名变更广播：仅群创建者可发起，成员端校验后同步本地群名与会话标题。
async fn handle_group_rename(state: &Arc<AppState>, group_id: String, from: String, name: String) {
    if name.is_empty() || from == state.device_id {
        return;
    }
    let name: String = name.chars().take(MAX_GROUP_NAME_LEN).collect();
    // 只要已接受签名 v2 状态存在（治理权威），旧版 GroupRename 就不得再改群名：v2 群的
    // 群资料只由群主签名的 GroupStateV2 驱动（管理员/旧端延迟帧都不能把本地群名改回旧值）。
    // 管理权威与实际保护能力解耦：缺当前群钥、缺对端自证或名册/群名漂移都不回退 legacy，
    // 旧管理员不得借保护能力不完整夺权。只有从未接受签名状态的真 legacy 群才沿用旧改名通道
    // 与下面的 manager 检查。读库/解析/验签失败同样拒绝（fail closed），宁可不改，也不能
    // 绕过仍在生效的签名状态。
    {
        let me_ed = state.identity.ed25519_public_b64();
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let v2_authority = match db::group_v2_authority(&dbc, &group_id, &state.device_id, &me_ed) {
            Ok(authority) => authority,
            Err(e) => {
                state.logger.warn(
                    "group",
                    format!(
                        "code=GROUP_LEGACY_RENAME_REJECTED group={group_id} sender={from} reason=state_read_error err={e}"
                    ),
                );
                return;
            }
        };
        if !db::legacy_group_rename_allowed(v2_authority) {
            state.logger.warn(
                "group",
                format!(
                    "code=GROUP_LEGACY_RENAME_REJECTED group={group_id} sender={from} reason=v2_authority"
                ),
            );
            return;
        }
    }
    // 只接受群主或管理员的改名（凭本机管理员名单判定）
    let is_manager = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_group(&dbc, &group_id)
            .map(|g| g.is_manager(&from))
            .unwrap_or(false)
    };
    if !is_manager {
        return;
    }
    {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = db::rename_group(&dbc, &group_id, &name) {
            crate::logging::log_write_failure(&state.logger, "rename_group", e);
        }
    }
    let _ = state.app.emit("groups-updated", &group_id);
}

/// 处理「成员被移出群」。
///
/// 两个分支，**此前只有第一个**：
/// 1. `to == 本机`：我本人被移出 → 清理本地群 + 会话 + 群密钥；
/// 2. `to != 本机`：别人被移出 → 同步本地成员表 + 清掉指向他的待补发群消息 +
///    落一条群内系统消息，让群里的人都知道。
async fn handle_group_member_removed(
    state: &Arc<AppState>,
    group_id: String,
    from: String,
    to: String,
) {
    if from == state.device_id {
        return; // 本机发起的移人，本地已处理（含系统消息）
    }
    // 只要已接受签名 v2 状态存在（治理权威），旧版一次性 `GroupMemberRemoved` 就不得驱动
    // 删除/成员表变更（设计 §6.5）：v2 的移除只认群主签名的 `GroupStateV2`（更高版本、名册
    // 不含被移除者、经本地锚点确认），由 GroupStateV2 接收臂按验证结果删群/更新名册并补系统
    // 提示。管理权威与实际保护能力解耦：缺当前群钥、缺自证或名册漂移都不回退 legacy。只有
    // 从未接受签名状态的真 legacy 群仍走旧通道；读库/解析/验签失败同样拒绝（fail closed），
    // 不能凭一条未确认的一次性帧删群。
    {
        let me_ed = state.identity.ed25519_public_b64();
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        match db::group_v2_authority(&dbc, &group_id, &state.device_id, &me_ed) {
            Ok(false) => {}
            Ok(true) => {
                state.logger.warn(
                    "group",
                    format!(
                        "code=GROUP_LEGACY_REMOVAL_REJECTED group={group_id} from={from} reason=v2_authority"
                    ),
                );
                return;
            }
            Err(e) => {
                state.logger.warn(
                    "group",
                    format!(
                        "code=GROUP_LEGACY_REMOVAL_REJECTED group={group_id} from={from} reason=state_read_error err={e}"
                    ),
                );
                return;
            }
        }
    }
    // 只接受**群主或管理员**发起的移人（防成员互踢，凭本机管理员名单判定）；
    // 目标若是群主则拒绝——管理员不能移除群主（接收侧兜底，与命令层同一规则）。
    let (is_manager, to_is_owner) = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_group(&dbc, &group_id)
            .map(|g| (g.is_manager(&from), g.creator == to))
            .unwrap_or((false, false))
    };
    match member_removed_action(false, is_manager, to == state.device_id, to_is_owner) {
        MemberRemovedAction::Ignore => return,
        // ---- ① 我本人被移出 ----
        MemberRemovedAction::RemoveSelf => {
            {
                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(e) = db::delete_group(&dbc, &group_id) {
                    state.logger.error("group", format!("code=GROUP_REMOVAL_ROLLBACK group={group_id} err={e}"));
                    return;
                }
                state.group_keys.lock().unwrap_or_else(|e| e.into_inner()).remove(&group_id);
            }
            let _ = state.app.emit("group-member-removed", &group_id);
            let _ = state.app.emit("groups-updated", &group_id);
            return;
        }
        // ---- ② 别人被移出：同步成员表 + 群内系统消息 ----
        MemberRemovedAction::RemoveOther => {}
    }

    let changed = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        match db::get_group(&dbc, &group_id) {
            Some(g) if g.members.contains(&to) => {
                // 他已经不是成员了：指向他的待补发群消息也不该再投递
                if let Err(e) = db::delete_group_outbox_for_peer_in_group(&dbc, &group_id, &to) {
                    crate::logging::log_write_failure(&state.logger, "delete_group_outbox_for_peer_in_group", e);
                }
                db::remove_group_member(&dbc, &group_id, &to).is_ok()
            }
            _ => false,
        }
    };
    if !changed {
        return; // 幂等：已经不在成员表里就不重复插系统消息
    }
    let name = resolve_nickname(state, &to);
    insert_group_system_message(state, &group_id, &group_member_removed_text(state, &name));
    let _ = state.app.emit("groups-updated", &group_id);
}

/// 处理「群主转让」：只接受**当前创建者**发起、且新群主确实是群成员的转让。
/// 广播给全体成员，因此新任群主自己也会收到并更新本地记录。
async fn handle_group_creator_changed(
    state: &Arc<AppState>,
    group_id: String,
    from: String,
    to: String,
) {
    if from == state.device_id {
        return; // 本机发起的转让，本地已更新
    }
    // 只要已接受签名 v2 状态存在（治理权威），旧版 `GroupCreatorChanged` 就不得再改本地
    // creator：v2 群主转让只认群主签名的 `GroupStateV2`（含旧主签发、写明新 creator 的
    // 转让状态，由群状态接收路径应用，不经过本函数）。管理权威与实际保护能力解耦：缺当前
    // 群钥、缺自证或名册/creator 漂移都不回退 legacy，旧主不得借旧帧夺权。只有从未接受签名
    // 状态的真 legacy 群才沿用下面「当前创建者发起且新群主是成员」的旧规则；读库/解析/验签
    // 失败同样拒绝（fail closed），宁可不改，也不能绕过仍在生效的签名状态。
    {
        let me_ed = state.identity.ed25519_public_b64();
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        match db::group_v2_authority(&dbc, &group_id, &state.device_id, &me_ed) {
            Ok(false) => {}
            Ok(true) => {
                state.logger.warn(
                    "group",
                    format!(
                        "code=GROUP_LEGACY_CREATOR_CHANGE_REJECTED group={group_id} from={from} reason=v2_authority"
                    ),
                );
                return;
            }
            Err(e) => {
                state.logger.warn(
                    "group",
                    format!(
                        "code=GROUP_LEGACY_CREATOR_CHANGE_REJECTED group={group_id} from={from} reason=state_read_error err={e}"
                    ),
                );
                return;
            }
        }
    }
    let ok = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        match db::get_group(&dbc, &group_id) {
            Some(g) => g.creator == from && g.members.contains(&to),
            None => false,
        }
    };
    if !ok {
        return;
    }
    let updated = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::set_group_creator(&dbc, &group_id, &to).is_ok()
    };
    if !updated {
        state.logger.warn(
            "group",
            format!("code=GROUP_CREATOR_WRITE_FAILED group={group_id} to={to}"),
        );
        return;
    }
    // 群内提示：转让成功了但群里没人知道，等于"群主静默换人"（见 group_creator_changed_text）。
    // 幂等由上面的 `ok` 判据保证：第二次收到同一条转让时 `g.creator == from` 已不成立。
    let name = resolve_nickname(state, &to);
    insert_group_system_message(state, &group_id, &group_creator_changed_text(state, &name));
    let _ = state.app.emit("groups-updated", &group_id);
    replay_pending_recalls_for_group(state, &group_id).await;
}

/// 收到 `GroupMemberLeft` 后，本机是否应该轮换群密钥。
///
/// 只有**本机是群主（创建者）**且成员表**真的**因这条通知变了才换钥：
/// - 退群后**只有群主（创建者）**换钥；管理员收到通知不换钥（多个管理者各生成一把随机密钥会互相覆盖，把成员拆散）；
/// - 普通成员收到通知只同步成员表（不能换钥，否则把只属于它的新钥发给全群）；
/// - 幂等重投 / 伪造通知（`changed == false`）不换钥，避免同一次退群反复轮换；
/// - 退群者本人不会走到这里：入口 `from == state.device_id` 已早退（本地群已删）。
pub(crate) fn member_left_should_rotate(changed: bool, local_is_creator: bool) -> bool {
    changed && local_is_creator
}

/// 处理「成员主动退群」：把 `from` 从本地成员表移除（幂等）。
/// 群主不允许直接退群（须先转让），因此忽略「群主退出」这类异常/伪造消息。
async fn handle_group_member_left(state: &Arc<AppState>, group_id: String, from: String) {
    if from == state.device_id {
        return; // 本机发起的退群，本地已处理（本地群已删，换钥由群主做）
    }
    let result = (|| -> rusqlite::Result<_> {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        let tx = dbc.unchecked_transaction()?;
        let Some(g) = db::get_group_checked(&tx, &group_id)? else { return Ok(None) };
        let local_is_creator = g.creator == state.device_id;
        let changed = g.creator != from && g.members.contains(&from);
        if !changed { return Ok(None); }
        db::delete_group_outbox_for_peer_in_tx(&tx, &group_id, &from)?;
        db::remove_group_member(&tx, &group_id, &from)?;
        // 非群主收到真实退群通知：与移除成员同一事务持久化「主动退群」事实（仅已接受签名
        // v2 状态的群；真 legacy 群由 helper no-op）。群主离线时本机已接受状态仍是含退群者
        // 的旧版本；该记录让旧群主回来时按陈旧名册重发的 legacy GroupKeyGrant 被拒，并把
        // 退群事实回告群主（见 handle_group_key）。显式被移除的成员不登记，重邀保持原样。
        let departed_recorded = if local_is_creator {
            false
        } else {
            db::record_voluntary_departure(&tx, &group_id, &from)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            true
        };
        let rotation = if member_left_should_rotate(changed, local_is_creator) {
            Some(crate::commands::rotate_group_key_for_remaining(&tx, &group_id)?)
        } else {
            None
        };
        tx.commit()?;
        if let Some((_, key)) = &rotation {
            state.group_keys.lock().unwrap_or_else(|e| e.into_inner()).insert(group_id.clone(), *key);
        }
        Ok(Some((rotation, departed_recorded)))
    })();
    let (rotation, departed_recorded) = match result {
        Ok(Some(outcome)) => outcome,
        Ok(None) => return,
        Err(e) => {
            state.logger.error("group", format!("code=GROUP_KEY_ROTATE_FAILED group={group_id} err={e}"));
            return;
        }
    };
    if departed_recorded {
        state.logger.info(
            "group",
            format!("code=GROUP_DEPARTED_RECORDED group={group_id} member={from} reason=voluntary_leave"),
        );
    }
    let name = resolve_nickname(state, &from);
    insert_group_system_message(state, &group_id, &group_member_left_text(state, &name));
    let _ = state.app.emit("groups-updated", &group_id);
    if let Some((remaining, key)) = rotation {
        crate::commands::resend_group_key_to(state, &group_id, &remaining, key).await;
    }
}

#[cfg(test)]
mod member_left_tests {
    use super::*;

    /// 主动退群后是否换钥只看两件事：成员表**真的变了**，且**本机是群主（创建者）**。
    /// - 管理员、普通成员收到通知不换钥（多个管理者各换各的会互相覆盖、把成员拆散）；
    /// - 幂等重投 / 伪造通知（`changed == false`）不换钥，避免同一次退群反复轮换。
    ///
    /// 退群者本人不会走到这里：入口处 `from == state.device_id` 已早退（本地群已删）。
    #[test]
    fn member_left_rotates_only_when_changed_and_local_is_creator() {
        // 成员表变了 + 本机是群主（创建者）⇒ 换钥。
        assert!(member_left_should_rotate(true, true));
        // 成员表没变（幂等重投 / 伪造）⇒ 创建者也不换。
        assert!(!member_left_should_rotate(false, true));
        // 成员表变了但本机不是创建者（管理员或普通成员）⇒ 不换。
        assert!(!member_left_should_rotate(true, false));
    }
}
