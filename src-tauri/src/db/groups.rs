// 职责边界：
// - 群组表 CRUD + 成员管理
// ---------------- 群组 ----------------

#[allow(dead_code)]
pub fn create_group(
    conn: &Connection,
    id: &str,
    name: &str,
    creator: &str,
    members: &[String],
) -> Result<()> {
    conn.execute(
        "INSERT INTO groups(id, name, creator, created_at) VALUES(?1, ?2, ?3, ?4)",
        params![id, name, creator, now_ms()],
    )?;
    for m in members {
        conn.execute(
            "INSERT OR IGNORE INTO group_members(group_id, device_id) VALUES(?1, ?2)",
            params![id, m],
        )?;
    }
    Ok(())
}

pub fn list_groups(conn: &Connection) -> Result<Vec<Group>> {
    let mut stmt = conn.prepare("SELECT id, name, creator FROM groups ORDER BY created_at")?;
    let groups: Vec<(String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    drop(stmt);
    if groups.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = std::iter::repeat("?").take(groups.len())
        .collect::<Vec<_>>()
        .join(",");
    let ids = groups.iter().map(|g| g.0.as_str()).collect::<Vec<_>>();
    let mut members = std::collections::HashMap::<String, Vec<String>>::new();
    let sql = format!(
        "SELECT group_id, device_id FROM group_members WHERE group_id IN ({placeholders}) ORDER BY group_id, device_id"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(ids.iter().copied()), |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (group_id, device_id) = row?;
        members.entry(group_id).or_default().push(device_id);
    }
    drop(stmt);
    let mut admins = std::collections::HashMap::<String, Vec<String>>::new();
    let sql = format!(
        "SELECT group_id, device_id FROM group_admins WHERE group_id IN ({placeholders}) ORDER BY group_id, device_id"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(ids.iter().copied()), |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (group_id, device_id) = row?;
        admins.entry(group_id).or_default().push(device_id);
    }
    Ok(groups
        .into_iter()
        .map(|(id, name, creator)| Group {
            members: members.remove(&id).unwrap_or_default(),
            admins: admins.remove(&id).unwrap_or_default(),
            id,
            name,
            creator,
            // 状态由命令层按在飞闸折算（db 层看不到内存里的 active 集合）。
            history_status: None,
        })
        .collect())
}

/// 成员端建立/更新本地群记录（收到 `GroupKey` / 群消息携带成员表时调用）。
/// 已存在则刷新群名与成员（幂等）。
///
/// ⚠️ **群名只由群主改**（`groups.creator == 传入的 creator` 才更新 name）。
///
/// 本函数有一条来自**群 Gossip 消息**的调用路径：信封里的 `group_name` / `group_creator`
/// 都是发送方自报的，任何持群密钥的成员都能填任意文本。若无条件覆盖群名，
/// 「改名」就出现了两条路径 —— 专用的 `GroupRename` 帧严格要求群主，
/// 而这条没有任何检查，等于把授权绕过去了（可伪造成"系统通知""群主"做社工）。
/// 群成员表是 `INSERT OR IGNORE`（只增不减），creator 也只在 INSERT 时写入，故不受影响。
///
/// 注意：这只是**持久层的兜底**，调用点还应校验 `env.sender_id == creator` ——
/// 否则成员只要把 `group_creator` 填成真群主的 id，creator 就对得上，闸门又会失效。
/// 合法的改名走 `rename_group`（已由 `handle_group_rename` 限群主）。
#[cfg(test)]
pub fn upsert_group(
    conn: &Connection,
    id: &str,
    name: &str,
    creator: &str,
    members: &[String],
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    upsert_group_in_tx(&tx, id, name, creator, members)?;
    tx.commit()
}

pub(crate) fn upsert_group_in_tx(
    conn: &Connection,
    id: &str,
    name: &str,
    creator: &str,
    members: &[String],
) -> Result<()> {
    if name.is_empty() {
        conn.execute(
            "INSERT OR IGNORE INTO groups(id, name, creator, created_at) VALUES(?1, ?2, ?3, ?4)",
            params![id, name, creator, now_ms()],
        )?;
    } else {
        conn.execute(
            "INSERT INTO groups(id, name, creator, created_at) VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET name = CASE
                 WHEN groups.creator = excluded.creator THEN excluded.name
                 ELSE groups.name
             END",
            params![id, name, creator, now_ms()],
        )?;
    }
    for m in members {
        conn.execute(
            "INSERT OR IGNORE INTO group_members(group_id, device_id) VALUES(?1, ?2)",
            params![id, m],
        )?;
    }
    Ok(())
}

/// 重命名群：同步群表与对应会话行（会话标题随群名一起变）。
///
/// **两笔写必须同一事务**（审计 P1 #4）：分开写时第二笔失败会留下「群详情显示新名、
/// 聊天列表标题还是旧名」，而没有任何代码对账这两张表 ⇒ 永不自愈。
pub fn rename_group(conn: &Connection, id: &str, name: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    rename_group_in_tx(&tx, id, name)?;
    tx.commit()
}

pub(crate) fn rename_group_in_tx(conn: &Connection, id: &str, name: &str) -> Result<()> {
    let changed = conn.execute(
        "UPDATE groups SET name = ?1 WHERE id = ?2",
        params![name, id],
    )?;
    if changed > 0 {
        conn.execute(
            "UPDATE conversations SET name = ?1 WHERE id = ?2",
            params![name, format!("group:{id}")],
        )?;
    }
    Ok(())
}

/// 已接受签名 v2 状态的**治理权威**存在时，旧版改名通道（`GroupRename` 帧、legacy
/// `GroupKey` 快照、legacy 群消息信封里的 `group_name`）不得再覆盖群名。
///
/// 只有 [`group_v2_authority`] 为真（本机已接受有效签名的 `gsv2:` 状态且当前群行存在）
/// 时，签名状态才是群资料的唯一权威、旧通道不得改回不同值；从未接受签名状态的真 legacy
/// 群按旧规则处理。注意这里**不是** [`group_v2_active`]（实际保护能力）：缺当前群钥、
/// 缺对端自证或名册/群名漂移都不改变治理权威，旧管理员不得借保护能力不完整夺权。
/// 读库/解析/验签失败由调用方按 fail closed 处理（直接拒绝/回滚），不得折成 `false`
/// 后当成「legacy」放行。
pub(crate) fn legacy_group_rename_allowed(v2_authority: bool) -> bool {
    !v2_authority
}

/// 已接受签名 v2 状态的治理权威存在时，群治理（改名 / 成员增删 / 管理员任免）只允许
/// 签名状态里的 `creator` 本人发起；管理员在 v2 群里只是数据，不再拥有管理权。
/// 从未接受签名状态的真 legacy 群保持既有「群主或管理员」权限（由调用方继续按
/// `is_manager` 判定）。
///
/// `v2_authority` 必须来自严格读取（[`group_v2_authority`]：读库/解析失败按 fail closed
/// 拒绝，不得折成 `false`）；`local_is_creator` 必须同时满足本地 `groups.creator` 与
/// 已接受状态的 `state.creator`（调用方持锁重读并比对两者，避免本地行漂移把管理权交给
/// 签名权威之外的人）。
pub(crate) fn signed_group_change_allowed(v2_authority: bool, local_is_creator: bool) -> bool {
    !v2_authority || local_is_creator
}

/// 转让群主：把群创建者改为 `creator`（调用方负责校验权限与成员资格）。
pub fn set_group_creator(conn: &Connection, group_id: &str, creator: &str) -> Result<()> {
    conn.execute(
        "UPDATE groups SET creator = ?1 WHERE id = ?2",
        params![creator, group_id],
    )?;
    Ok(())
}

/// 添加一个群成员（群创建者「加人」）。
pub fn add_group_member(conn: &Connection, group_id: &str, device_id: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO group_members(group_id, device_id) VALUES(?1, ?2)",
        params![group_id, device_id],
    )?;
    Ok(())
}

/// 移除一个群成员（群主/管理员「踢人」）。同时摘掉其管理员身份（若有）：
/// 离开群的人不该再留在管理员名单里。
pub fn remove_group_member(conn: &Connection, group_id: &str, device_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM group_members WHERE group_id = ?1 AND device_id = ?2",
        params![group_id, device_id],
    )?;
    conn.execute(
        "DELETE FROM group_admins WHERE group_id = ?1 AND device_id = ?2",
        params![group_id, device_id],
    )?;
    cancel_departed_file_recipients(conn, group_id)
}

fn cancel_departed_file_recipients(conn: &Connection, group_id: &str) -> Result<()> {
    let mut revoked = conn.prepare(
        "SELECT transfer_id FROM group_files f WHERE group_id=?1 AND status IN ('sending','pending')
         AND NOT EXISTS (SELECT 1 FROM group_members m WHERE m.group_id=f.group_id AND m.device_id=f.sender_id)",
    )?;
    let ids = revoked.query_map([group_id], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>>>()?;
    for id in ids {
        cancel_group_file_recipients(conn, &id)?;
        mark_group_file_cancelled(conn, &id)?;
        delete_setting(conn, &format!("gfk:{id}"))?;
    }
    let mut stmt = conn.prepare(
        "SELECT r.transfer_id, r.recipient_id FROM group_files f
         JOIN group_file_recipients r ON r.transfer_id=f.transfer_id
         WHERE f.group_id=?1 AND r.status IN ('pending','sending')
           AND NOT EXISTS (SELECT 1 FROM group_members m
             WHERE m.group_id=f.group_id AND m.device_id=r.recipient_id)",
    )?;
    let rows = stmt.query_map([group_id], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    let revoked = rows.collect::<Result<Vec<_>>>()?;
    for (transfer, recipient) in revoked {
        cancel_group_file_recipient(conn, &transfer, &recipient)?;
        finalize_group_file_parent_if_no_inflight(conn, &transfer)?;
    }
    Ok(())
}

/// 用权威成员表**替换**本地集合。
///
/// `upsert_group` 对成员是 `INSERT OR IGNORE`（只增不减）：离线期间漏收
/// `GroupMemberLeft` 的客户端会永久保留已退群成员（群任务指派仍能选中他们）。
/// 只给发送方已被证明是群主的路径用：`handle_group_key`（上方已拒绝 `from != creator`）
/// 与群主签名且自称群主的群 Gossip 信封；普通成员的成员表仍走只增不减。
#[cfg(test)]
pub fn replace_group_members(conn: &Connection, group_id: &str, members: &[String]) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    replace_group_members_in_tx(&tx, group_id, members)?;
    tx.commit()
}

pub(crate) fn replace_group_members_in_tx(
    conn: &Connection,
    group_id: &str,
    members: &[String],
) -> Result<()> {
    conn.execute(
        "DELETE FROM group_members WHERE group_id = ?1",
        params![group_id],
    )?;
    for m in members {
        conn.execute(
            "INSERT OR IGNORE INTO group_members(group_id, device_id) VALUES(?1, ?2)",
            params![group_id, m],
        )?;
    }
    cancel_departed_file_recipients(conn, group_id)?;
    // 成员表收敛后，管理员名单里不再是成员的人也要摘掉（管理员必先是成员）。
    conn.execute(
        "DELETE FROM group_admins WHERE group_id = ?1 AND device_id NOT IN
         (SELECT device_id FROM group_members WHERE group_id = ?1)",
        params![group_id],
    )?;
    Ok(())
}

/// 任命管理员（调用方负责校验：仅群主、目标是成员、未超上限）。幂等。
pub fn add_group_admin(conn: &Connection, group_id: &str, device_id: &str) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO group_admins(group_id, device_id) VALUES(?1, ?2)",
        params![group_id, device_id],
    )?;
    Ok(())
}

/// 撤销管理员（调用方负责校验：仅群主）。幂等。
pub fn remove_group_admin(conn: &Connection, group_id: &str, device_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM group_admins WHERE group_id = ?1 AND device_id = ?2",
        params![group_id, device_id],
    )?;
    Ok(())
}

/// 用群主权威的管理员名单**替换**本地集合（随 GroupKey 下发）。
/// 只保留仍是成员的人（管理员必先是成员），与 `replace_group_members` 同一收敛口径。
/// 仅群主分发的密钥帧可调用（管理员踢人帧携带的名单不覆盖本地——任免权只归群主）。
#[cfg(test)]
pub fn replace_group_admins(conn: &Connection, group_id: &str, admins: &[String]) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    replace_group_admins_in_tx(&tx, group_id, admins)?;
    tx.commit()
}

pub(crate) fn replace_group_admins_in_tx(
    conn: &Connection,
    group_id: &str,
    admins: &[String],
) -> Result<()> {
    conn.execute(
        "DELETE FROM group_admins WHERE group_id = ?1",
        params![group_id],
    )?;
    for a in admins {
        conn.execute(
            "INSERT OR IGNORE INTO group_admins(group_id, device_id)
             SELECT ?1, ?2 WHERE EXISTS
             (SELECT 1 FROM group_members WHERE group_id = ?1 AND device_id = ?2)",
            params![group_id, a],
        )?;
    }
    Ok(())
}

/// 严格取单个群（含成员）：`Ok(None)` ＝ **这个群不存在**，`Err` ＝ **这一次没读出来**。
///
/// 为什么需要它（§4.0bq：B 档剩下 2 处与 C 档 4 处的共同前置）：`get_group` 里有**两层**折叠 ——
/// 主查询 `.ok()?` 把 SQL 错误折成 `None`（于是"读失败"被读成"这个群不存在"），
/// 成员查询又把错误折成空 `Vec`（于是"群存在但成员读不出"与"这个群没人"不可分）。
/// 调用点拿到的那个 `None` 是两件事的合成值 ⇒ 再怎么 match 也分不开，
/// `commands/groups.rs` 那几处 fan-out 就是把读失败判成了 `Fatal`（口径＝重试无意义）。
pub fn get_group_checked(conn: &Connection, group_id: &str) -> Result<Option<Group>> {
    let row = conn
        .query_row(
            "SELECT id, name, creator FROM groups WHERE id = ?1",
            params![group_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((id, name, creator)) = row else {
        return Ok(None);
    };
    let mut stmt = conn.prepare("SELECT device_id FROM group_members WHERE group_id = ?1")?;
    let members = stmt
        .query_map(params![group_id], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    let mut astmt = conn.prepare("SELECT device_id FROM group_admins WHERE group_id = ?1")?;
    let admins = astmt
        .query_map(params![group_id], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Some(Group {
        id,
        name,
        creator,
        members,
        admins,
        history_status: None,
    }))
}

/// 取单个群（含成员）。不存在返回 None。
///
/// ⚠️ 它把「读失败」也折成 `None`（两层都折，见 [`get_group_checked`] 的说明）——
/// 保留这个函数只为不让既有调用点一次性改写；**新代码要分档就用 checked 那份**。
/// SQL 只有一份（这里委托过去），避免出现第二份会漂的查询。
pub fn get_group(conn: &Connection, group_id: &str) -> Option<Group> {
    get_group_checked(conn, group_id).ok().flatten()
}

/// 写入群成员已读位置，时间戳只前进不回退。
pub fn upsert_group_read(
    conn: &Connection,
    group_id: &str,
    reader_id: &str,
    ts: i64,
) -> Result<()> {
    conn.execute(
        "INSERT INTO group_reads(group_id, reader_id, last_read_ts) VALUES(?1, ?2, ?3)
         ON CONFLICT(group_id, reader_id) DO UPDATE SET last_read_ts = MAX(group_reads.last_read_ts, excluded.last_read_ts)",
        params![group_id, reader_id, ts],
    )?;
    Ok(())
}

#[derive(Debug, Default)]
pub struct GroupReadsBatch {
    pub reads: Vec<(String, String, i64)>,
    pub errors: std::collections::HashMap<String, String>,
}

/// 一次取多个群的已读水位；坏行只拖累自己那一群，其它群照常返回。
pub fn get_group_reads_batch(conn: &Connection, group_ids: &[String]) -> Result<GroupReadsBatch> {
    let mut out = GroupReadsBatch::default();
    if group_ids.is_empty() {
        return Ok(out);
    }
    let placeholders = std::iter::repeat("?").take(group_ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT group_id, reader_id, last_read_ts FROM group_reads WHERE group_id IN ({placeholders}) ORDER BY group_id, reader_id"
    );
    let mut stmt = match conn.prepare(&sql) {
        Ok(stmt) => stmt,
        Err(e) => {
            for id in group_ids {
                out.errors.insert(id.clone(), e.to_string());
            }
            return Ok(out);
        }
    };
    let rows = match stmt.query_map(rusqlite::params_from_iter(group_ids.iter()), |r| {
        Ok((
            r.get::<_, String>(0),
            r.get::<_, String>(1),
            r.get::<_, i64>(2),
        ))
    }) {
        Ok(rows) => rows,
        Err(e) => {
            for id in group_ids {
                out.errors.insert(id.clone(), e.to_string());
            }
            return Ok(out);
        }
    };
    for row in rows {
        match row {
            Ok((Ok(group_id), Ok(reader_id), Ok(ts))) => out.reads.push((group_id, reader_id, ts)),
            Ok((Ok(group_id), _, _)) => {
                out.errors
                    .insert(group_id, "已读行字段读取失败".to_string());
            }
            Ok(_) => {
                for id in group_ids {
                    out.errors.insert(id.clone(), "群标识读取失败".to_string());
                }
            }
            Err(e) => {
                for id in group_ids {
                    out.errors.insert(id.clone(), e.to_string());
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
pub fn list_group_reads(conn: &Connection, group_id: &str) -> Result<Vec<(String, i64)>> {
    let ids = [group_id.to_string()];
    let batch = get_group_reads_batch(conn, &ids)?;
    if batch.errors.contains_key(group_id) {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(batch
        .reads
        .into_iter()
        .filter_map(|(gid, reader, ts)| (gid == group_id).then_some((reader, ts)))
        .collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupSnapshotOutcome {
    pub applied: bool,
    pub first_membership: bool,
}

/// 排队和选路都可能跨过成员变更或换钥。发 Offer 前重新核对本机与收件人。
pub(crate) fn group_delivery_current(
    conn: &Connection,
    group_id: &str,
    me: &str,
    peer: &str,
    key: &[u8; 32],
) -> Result<Option<bool>> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let allowed: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM group_members m JOIN group_members p ON p.group_id=m.group_id
         WHERE m.group_id=?1 AND m.device_id=?2 AND p.device_id=?3)",
        params![group_id, me, peer], |row| row.get(0),
    )?;
    if !allowed { return Ok(None); }
    Ok(Some(get_setting_checked(conn, &format!("gk:{group_id}"))? == Some(STANDARD.encode(key))))
}

/// 群消息落库前的最终成员复核：群行仍在、本机与发送者都还在当前名册里。
///
/// 为什么要在落库那一刻再查一次：`handle_gossip` 的 `group_consumable` 与群钥读取都在
/// 拿 DB 锁之前；被移除设备在旧名册仍有效时解开了旧纪元消息，若同一时刻并发的签名移除
/// （`apply_direct_group_state_v2_removal` → `delete_group_with_floor`）提交并删群/删消息，
/// 随后那次落库仍会把消息与会话投影（未读/摘要）写回一个已被移除的设备。2026-12-21 实测
/// 场景 13：D 收到 v4 移除后 `group/state=null, floor=4`，却因这条竞态残留一条 K81 的 m13b。
///
/// 调用方必须在**持有 `state.db.lock()` 的同一临界区**内调用它，再在锁内落库 —— 删除与
/// 复核+落库因此串行：要么删除先提交（复核看到群行不在，不写），要么落库先提交（随后的
/// 删除把整群消息清干净）。读失败返回 `Err`，不得折成「已被移除」；调用方据此不写且放行重试。
/// 合法成员离线期间的排队消息不受影响：群行与自己的成员身份仍在，照常落库。
pub(crate) fn group_message_members_current(
    conn: &Connection,
    group_id: &str,
    me: &str,
    sender: &str,
) -> Result<bool> {
    Ok(get_group_checked(conn, group_id)?.is_some_and(|g| {
        g.members.iter().any(|m| m == me) && g.members.iter().any(|m| m == sender)
    }))
}

fn observed_grant_slot(group_id: &str, sender_id: &str) -> String {
    format!("gk-observed:{}:{group_id}{sender_id}", group_id.len())
}

fn retired_key_slot(group: &str, key: &str) -> String {
    format!("gk-retired:{group}:{}", crate::crypto::sha256_hex(key.as_bytes()))
}

fn invitation_slot(group: &str, peer: &str) -> String {
    format!("gk-invite:{}:{group}{peer}", group.len())
}

pub(crate) fn invitation_number(conn: &Connection, group: &str, peer: &str) -> Result<u64> {
    get_setting_checked(conn, &invitation_slot(group, peer))?
        .map(|n| n.parse().map_err(|_| rusqlite::Error::InvalidQuery))
        .unwrap_or(Ok(0))
}

/// 用已验签群状态里的邀请批次抬高本机 `gk-invite` 计数（只升不降，返回是否写入）。
///
/// 群主转让后新群主本机没有旧群主的邀请账本；已接受状态里的 `invite_batches` 是旧群主
/// 签过名的当前批次，接受时据此补种，之后新群主自己的重邀从该值继续递增。
pub(crate) fn raise_invitation_number(
    conn: &Connection,
    group: &str,
    peer: &str,
    batch: u64,
) -> Result<bool> {
    if batch <= invitation_number(conn, group, peer)? {
        return Ok(false);
    }
    set_setting(conn, &invitation_slot(group, peer), &batch.to_string())?;
    Ok(true)
}

/// 本机作为**已加入成员**看到的「群主当前给自己的邀请批次」。
///
/// 群主侧 `gk-invite:{len}:{group}{peer}` 只在邀请者本机；被邀请者收到的每个
/// `GroupKeyGrant.invitation` 会由 `apply_group_key_snapshot` 记到
/// `gk-seen:{len}:{group}{sender}`（签名 grant 的发送者即群主）。因此退群者取
/// 「当前群主（签名状态 creator）给自己的那个槽位」：
/// - 建群初始成员/未收到过群主 grant 时为 0（与群主侧默认 `gk-invite`=0 对齐）；
/// - 群主重新邀请（`invite_group_member`）会推进 `gk-invite` 并由群主重发带新
///   invitation 的 grant，被邀请者接受后 `gk-seen` 随之更新 ⇒ 旧批次的退群证明
///   在重邀后不再匹配当前批次；
/// - 群主转让后新群主使用它自己的 `gk-invite` 计数，其 grant 也会写同名槽位；
///   缺失时默认 0 与新群主从未邀请过该成员时的计数一致。
pub(crate) fn self_invitation_number(conn: &Connection, group: &str, owner: &str) -> Result<u64> {
    let slot = format!("gk-seen:{}:{}{}", group.len(), group, owner);
    get_setting_checked(conn, &slot)?
        .map(|n| n.parse().map_err(|_| rusqlite::Error::InvalidQuery))
        .unwrap_or(Ok(0))
}

/// 仅显式加人推进。心跳发钥、普通换钥和重启均不能充当重新邀请。
pub(crate) fn invite_group_member(conn: &Connection, group: &str, peer: &str, actor: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let current = get_group_checked(&tx, group)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    if !current.is_manager(actor) || current.members.iter().any(|m| m == peer) {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let next = invitation_number(&tx, group, peer)?.checked_add(1).ok_or(rusqlite::Error::InvalidQuery)?;
    add_group_member(&tx, group, peer)?;
    set_setting(&tx, &invitation_slot(group, peer), &next.to_string())?;
    tx.commit()
}

pub(crate) fn departed_owner(conn: &Connection, group_id: &str) -> Result<Option<String>> {
    get_setting_checked(conn, &format!("gk-left:{group_id}"))
}

/// 只向界面交付与本次邀请绑定的摘要，群钥不离开后端。
pub(crate) fn legacy_invitation_token(
    conn: &Connection, group: &str, owner: &str, name: &str, key: &str,
) -> Result<Option<String>> {
    let current = get_group_checked(conn, group)?;
    if (departed_owner(conn, group)?.is_none() && !current.is_some_and(|g| g.creator == owner))
        || get_setting_checked(conn, &format!("gk:{group}"))?.as_deref() == Some(key)
        || get_setting_checked(conn, &retired_key_slot(group, key))?.is_some()
    {
        return Ok(None);
    }
    let context = serde_json::to_vec(&(group, owner, name, key))
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    Ok(Some(crate::crypto::sha256_hex(&context)))
}

pub(crate) fn group_key_epoch(conn: &Connection, group: &str) -> Result<u64> {
    get_setting_checked(conn, &format!("gk-epoch:{group}"))?
        .map(|n| n.parse().map_err(|_| rusqlite::Error::InvalidQuery))
        .unwrap_or(Ok(1))
}

/// 在同一事务换群钥和本群发送文件的密钥封装。重复收到相同密钥时不扫描文件。
/// 某个历史封装已经损坏时保留它，不让一条坏记录阻塞其他文件或阻止成员撤销。
pub(crate) fn install_group_key_in_tx(
    tx: &rusqlite::Transaction<'_>,
    group_id: &str,
    next: &str,
) -> Result<()> {
    install_group_key_in_tx_mode(tx, group_id, next, false)
}

/// 从已验签的群状态恢复当前群钥时的事务内安装。
///
/// 与正常换钥 [`install_group_key_in_tx`] 同一套事务与重封语义，但把本地当前 `gk:` 当作
/// **可能错误/损坏**：旧值若与恢复钥不同（含非法/非规范 base64）一律登记退役；旧钥解不开的
/// 待发 outbox / gfk 再按恢复钥试一次 —— 已经用恢复钥封好的队列原样（重封为恢复钥密文）
/// 保留，两种都解不开才按既有损坏隔离。这样既不让错误钥继续充当当前保护，也不会因为
/// 本地 `gk:` 被写坏就把本来有效的待发队列误判成损坏。
pub(crate) fn recover_group_key_in_tx(
    tx: &rusqlite::Transaction<'_>,
    group_id: &str,
    next: &str,
) -> Result<()> {
    install_group_key_in_tx_mode(tx, group_id, next, true)
}

fn install_group_key_in_tx_mode(
    tx: &rusqlite::Transaction<'_>,
    group_id: &str,
    next: &str,
    recovering: bool,
) -> Result<()> {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let key = format!("gk:{group_id}");
    let previous = get_setting_checked(tx, &key)?;
    if previous.as_deref() == Some(next) {
        return Ok(());
    }
    if previous.is_some() {
        let epoch = group_key_epoch(tx, group_id)?.checked_add(1).ok_or(rusqlite::Error::InvalidQuery)?;
        set_setting(tx, &format!("gk-epoch:{group_id}"), &epoch.to_string())?;
    }
    let decode = |s: &str| -> Option<[u8; 32]> { STANDARD.decode(s).ok()?.try_into().ok() };
    if let Some(previous) = previous.as_deref() {
        if recovering {
            // 恢复路径：即使旧值不是合法 32 字节（或非规范 base64），也不能再当当前保护。
            set_setting(tx, &retired_key_slot(group_id, previous), "1")?;
        }
        if let Some(old) = decode(previous) {
            // 只有存在合法旧钥需要重封时才要求新钥可解码（保持首次写入/测试夹具接受
            // 任意占位字符串的既有语义；恢复路径的 next 来自已解封的 32 字节钥）。
            let new = decode(next).ok_or(rusqlite::Error::InvalidQuery)?;
            if !recovering {
                set_setting(tx, &retired_key_slot(group_id, previous), "1")?;
            }
            // 同一把 32 字节钥只是编码不规范（或恢复时已由正确旧钥/新钥封装）⇒ 无须重封；
            // 正常换钥下 old == new 不会走到这里（previous != next 但原始字节相同也仍需规范化）。
            if !recovering || old != new {
                reseal_group_outbox_in_tx(tx, group_id, &old, &new, recovering)?;
                let files = {
                    let mut stmt = tx.prepare(
                        "SELECT s.key,s.value FROM group_files f
                         JOIN settings s ON s.key='gfk:' || f.transfer_id WHERE f.group_id=?1",
                    )?;
                    let rows = stmt.query_map([group_id], |r| {
                        Ok((r.get::<_, String>(0)?, r.get_ref(1)?.as_str().ok().map(str::to_owned)))
                    })?;
                    rows.collect::<Result<Vec<_>>>()?
                };
                for (name, sealed) in files {
                    let Some(sealed) = sealed else { continue };
                    let Some(raw) = STANDARD.decode(sealed).ok()
                        .and_then(|ct| {
                            crate::crypto::open_symmetric(&old, &ct).or_else(|| {
                                if recovering {
                                    crate::crypto::open_symmetric(&new, &ct)
                                } else {
                                    None
                                }
                            })
                        })
                        .filter(|raw| raw.len() == 32)
                    else { continue };
                    let wrapped = crate::crypto::seal_symmetric(&new, &raw)
                        .ok_or(rusqlite::Error::InvalidQuery)?;
                    set_setting(tx, &name, &STANDARD.encode(wrapped))?;
                }
            }
        }
    }
    set_setting(tx, &key, next)
}

#[allow(clippy::too_many_arguments)]
pub fn apply_group_key_snapshot(
    conn: &Connection,
    group_id: &str,
    sender_id: &str,
    sender_ed25519: Option<&str>,
    receiver_id: &str,
    receiver_ed25519: &str,
    display_name: &str,
    members: &[String],
    admins: &[String],
    clock: i64,
    got_group_name: bool,
    group_key_b64: Option<&str>,
    grant: Option<&crate::protocol::GroupKeyGrant>,
) -> Result<GroupSnapshotOutcome> {
    let tx = conn.unchecked_transaction()?;
    let known = get_group_checked(&tx, group_id)?;
    let first_membership = known.is_none();
    let reject = GroupSnapshotOutcome { applied: false, first_membership };
    // 只要已接受签名 v2 状态存在（治理权威），不带签名 grant 的 legacy `GroupKey` 快照
    // 就不再拥有任何写权限：旧端或延迟重发的 owner 快照不得再改群钥、成员/管理员名册、
    // 群名或时钟，这些只由群主签名的 `GroupStateV2` 驱动。这里判的是**管理权威**
    // （`group_v2_authority_state`），不是实际保护能力：混合/暂时缺自证、缺群钥或名册/
    // 群名漂移时管理权仍归签名状态，不得回退 legacy 让旧管理员/旧通道扩权。只有从未接受
    // 过签名状态的真 legacy 群才沿用旧行为（无 grant 的群主快照仍可同步群钥/名册/群名）。
    // 读库/验签失败直接让事务报错回滚（fail closed），不得当成 legacy 放行。
    let v2_authority = group_v2_authority_state(&tx, group_id, receiver_id, receiver_ed25519)
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    let authority_owner = v2_authority.as_ref().map(|(owner, _)| owner.as_str());
    let authority_epoch = v2_authority.as_ref().map_or(0, |(_, epoch)| *epoch);
    if authority_owner.is_some() && grant.is_none() {
        return Ok(reject);
    }
    if let Some(key) = group_key_b64 {
        if get_setting_checked(&tx, &retired_key_slot(group_id, key))?.is_some() {
            return Ok(reject);
        }
    }
    // 非群主收到过真实 `GroupMemberLeft` 后，本机在 settings `gsv2-departed:{group}` 记下
    // 主动退群者（见 group_state_v2.rs）。群主离线期间本机已接受的签名状态仍是含退群者的
    // 旧版本；群主回来时 Hello 仍会按那份陈旧名册重发 legacy `GroupKeyGrant` 快照。这里在
    // 任何名册/群钥/settings 写入之前整笔拒绝把主动退群者重新写回本机名册（零写入），由
    // `handle_group_key` 把持久化的退群事实回告群主：群主移除该成员、轮换群钥并发布新的
    // 签名状态。只有真 legacy 群（无已接受签名状态）从不写该记录，行为不变；显式被群主
    // 移除的成员不写该记录，重邀（gk-invite/gk-seen）路径保持原样。
    if !departed_members_in_roster(&tx, group_id, members)
        .map_err(|_| rusqlite::Error::InvalidQuery)?
        .is_empty()
    {
        return Ok(reject);
    }
    let received_slot = format!("gk-seen:{}:{group_id}{sender_id}", group_id.len());
    let seen = get_setting_checked(&tx, &received_slot)?
        .map(|v| v.parse::<u64>().map_err(|_| rusqlite::Error::InvalidQuery)).transpose()?;
    let left = departed_owner(&tx, group_id)?;
    let current_key = get_setting_checked(&tx, &format!("gk:{group_id}"))?;
    let mut confirm = false;
    if let Some(proof) = grant {
        let Some(key) = group_key_b64 else { return Ok(reject) };
        // 有签名权威时，grant 的 creator 只能取签名状态里的 creator；真 legacy 群沿用
        // 本地群行的 creator（首次入群由发送者声明）。
        let creator = authority_owner
            .map(str::to_owned)
            .unwrap_or_else(|| known.as_ref().map_or(sender_id.to_owned(), |g| g.creator.clone()));
        if proof.creator != creator.as_str() || proof.key_epoch == 0 || Some(proof.invitation) < seen {
            return Ok(reject);
        }
        // 上面的早退已保证这里若有签名权威则一定带 grant；已接受签名状态存在时，legacy
        // signed GroupKeyGrant 只认签名状态里的 creator 本人：管理员即使仍在本机管理员
        // 名单里、即使只是重发同一把群钥，也不得再借快照改成员名册/管理员/群名或安装密钥。
        // 缺证明、缺当前群钥、名册/群名漂移都不改变治理权威；只有从未接受过签名状态的
        // 真 legacy 群才允许管理员 grant 按旧规则生效。
        if authority_owner.is_some() && sender_id != creator.as_str() {
            return Ok(reject);
        }
        // 有签名权威时，发送者的**当前** Ed25519 密钥还必须等于已接受签名状态里该成员的
        // 已验签自证公钥：设备 id 字符串仍是旧 creator，不代表换过密钥的新身份还能推动
        // legacy GroupKeyGrant。缺发送者密钥或公钥不符一律整笔拒绝（零写入）。
        if authority_owner.is_some()
            && !group_v2_sender_allowed(
                &tx,
                group_id,
                sender_id,
                sender_ed25519.unwrap_or(""),
                receiver_id,
                receiver_ed25519,
            )
            .map_err(|_| rusqlite::Error::InvalidQuery)?
        {
            return Ok(reject);
        }
        // 所有发送者（含群主）共用同一套 epoch/key 连续性规则：已安装密钥的
        // legacy `gk-epoch` 与（有签名状态时的）签名状态 `key_epoch` 共同构成水位。旧
        // epoch 的迟到 grant 或同 epoch 换钥都拒绝；首次 grant（尚未有当前密钥）与同钥重发
        // 仍放行。
        let legacy_epoch = group_key_epoch(&tx, group_id)?;
        // 有签名状态时，签名状态的 key_epoch 是 epoch 下限：即使当前保护能力不完整、名册或
        // epoch 漂移，也不得借 legacy grant 把水位回退到签名状态之前。真 legacy 群不抬水位。
        let v2_epoch = authority_epoch;
        let current_epoch = legacy_epoch.max(v2_epoch);
        if current_key.as_deref() != Some(key)
            && (proof.key_epoch < current_epoch
                || (proof.key_epoch == current_epoch && current_key.is_some())
                // 非群主保留既有更严格限制：有签名权威时管理员已在上方被拒；真 legacy 群
                // 仍要求非群主 grant 的 epoch 严格新于已安装的 legacy 水位。
                || (creator.as_str() != sender_id && proof.key_epoch <= legacy_epoch))
        {
            return Ok(reject);
        }
        let slot = observed_grant_slot(group_id, sender_id);
        let fingerprint = crate::crypto::sha256_hex(key.as_bytes());
        if let Some(raw) = get_setting_checked(&tx, &slot)? {
            let (epoch, digest): (u64, String) = serde_json::from_str(&raw)
                .map_err(|_| rusqlite::Error::InvalidQuery)?;
            if proof.key_epoch < epoch || (proof.key_epoch == epoch && fingerprint != digest) {
                return Ok(reject);
            }
        }
        if let Some(owner) = &left {
            if proof.invitation <= seen.unwrap_or(0) { return Ok(reject); }
            confirm = owner != sender_id;
        }
        let stamp = serde_json::to_string(&(proof.key_epoch, fingerprint))
            .map_err(|_| rusqlite::Error::InvalidQuery)?;
        set_setting(&tx, &slot, &stamp)?;
        set_setting(&tx, &received_slot, &proof.invitation.to_string())?;
    } else if left.is_some() || seen.is_some() {
        confirm = true;
    }
    if confirm {
        let Some(key) = group_key_b64 else { return Ok(reject) };
        let token = legacy_invitation_token(&tx, group_id, sender_id, display_name, key)?;
        if token.is_none() || token != get_setting_checked(&tx, &format!("gk-allow:{group_id}"))? {
            return Ok(reject);
        }
    }
    if confirm || left.is_some() {
        tx.execute("DELETE FROM settings WHERE key IN (?1, ?2)",
            [format!("gk-allow:{group_id}"), format!("gk-left:{group_id}")])?;
        // 重新入群（旧退群标记被清）后，本机上次自愿退群留下的原始证明作废；
        // 否则再次被移除时仍可能被 `still_left` 当成当前退出意图重发。
        clear_group_leave_self_proof(&tx, group_id).map_err(|_| rusqlite::Error::InvalidQuery)?;
    }
    let is_manager = known
        .as_ref()
        .map_or(true, |group| group.is_manager(sender_id));
    if !is_manager
        || !members.iter().any(|m| m == sender_id)
        || !members.iter().any(|m| m == receiver_id)
        || known
            .as_ref()
            .is_some_and(|group| !members.iter().any(|m| m == &group.creator))
    {
        return Ok(GroupSnapshotOutcome {
            applied: false,
            first_membership,
        });
    }
    let is_owner = known
        .as_ref()
        .map_or(true, |group| group.creator == sender_id);
    // `v2_authority` 已在函数开头严格判定：有签名权威且无 grant 的快照早退，带 grant 的
    // 快照保留原有守卫。只要签名权威存在，群名就不得被 legacy 群主快照覆盖（缺证明/缺钥/
    // 失败重试都不回退 legacy）；只有从未接受签名状态的真 legacy 群才允许旧群主快照改名。
    // 注意 `upsert_group_in_tx` 对 owner 也会写 name（`groups.creator = excluded.creator`），
    // 所以必须在 upsert 之前就决定要写入的群名，不能只在后面跳过 `rename_group_in_tx`。
    // Grants carry a key epoch, but no signed roster version.
    if legacy_group_rename_allowed(authority_owner.is_some()) {
        upsert_group_in_tx(&tx, group_id, display_name, sender_id, members)?;
        replace_group_members_in_tx(&tx, group_id, members)?;
        if is_owner {
            replace_group_admins_in_tx(&tx, group_id, admins)?;
            if got_group_name {
                rename_group_in_tx(&tx, group_id, display_name)?;
            }
        }
    }
    if let Some(key_b64) = group_key_b64 {
        install_group_key_in_tx(&tx, group_id, key_b64)?;
        if let Some(proof) = grant {
            let epoch = group_key_epoch(&tx, group_id)?.max(proof.key_epoch);
            set_setting(&tx, &format!("gk-epoch:{group_id}"), &epoch.to_string())?;
        }
    }
    observe_clock(&tx, &format!("group:{group_id}"), clock)?;
    tx.commit()?;
    Ok(GroupSnapshotOutcome {
        applied: true,
        first_membership,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn apply_group_gossip_snapshot(
    conn: &Connection,
    group_id: &str,
    sender_id: &str,
    declared_creator: &str,
    display_name: &str,
    members: &[String],
    authoritative_members: bool,
    me: &str,
    me_ed25519: &str,
) -> Result<GroupSnapshotOutcome> {
    let tx = conn.unchecked_transaction()?;
    let known = get_group_checked(&tx, group_id)?;
    let first_membership = known.is_none();
    // 只要已接受签名 v2 状态存在（治理权威），legacy 群消息信封里的成员表、群名与 creator
    // 声明都不再采信：快照整笔拒绝、零写入，名册/群资料只由签名 `GroupStateV2` 驱动（否则
    // 任何持群钥成员都能借群消息注入名册/creator）。这里判的是**管理权威**，不是实际保护
    // 能力：混合/暂时缺自证、缺群钥或名册/群名漂移时仍不得回退 legacy；只有从未接受过签名
    // 状态的真 legacy 群才沿用旧规则。读库/验签失败直接让事务报错回滚（fail closed）。
    let v2_authority = group_v2_authority(&tx, group_id, me, me_ed25519)
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    if v2_authority {
        return Ok(GroupSnapshotOutcome { applied: false, first_membership });
    }
    if departed_owner(&tx, group_id)?.is_some() {
        return Ok(GroupSnapshotOutcome { applied: false, first_membership });
    }
    let is_manager = known
        .as_ref()
        .map_or(sender_id == declared_creator, |group| {
            group.is_manager(sender_id)
        });
    let removes_owner = known
        .as_ref()
        .is_some_and(|group| !members.iter().any(|m| m == &group.creator));
    if (authoritative_members && !is_manager) || (is_manager && removes_owner) {
        return Ok(GroupSnapshotOutcome {
            applied: false,
            first_membership,
        });
    }
    // 已知群里的非管理者：`applied: true` 只表示这是合法消息、继续后续处理，
    // 不是允许改动成员表；这里直接返回、不落任何写。未知群首发现与管理者路径不受影响。
    if known.is_some() && !is_manager {
        return Ok(GroupSnapshotOutcome {
            applied: true,
            first_membership: false,
        });
    }
    let is_owner = known
        .as_ref()
        .map_or(sender_id == declared_creator, |group| {
            group.creator == sender_id
        });
    // 与 legacy GroupKey 快照同一口径：整群完整处于 v2 时上面的早退已整笔拒绝群消息信封，
    // 走到这里一定是 legacy/混合群，owner 的 `group_name` 照旧可经 `upsert_group_in_tx`
    // 改名；非群主仍保留本地已有群名。
    let effective_name = known
        .as_ref()
        .filter(|_| !is_owner)
        .map(|group| group.name.as_str())
        .unwrap_or(display_name);
    let effective_creator = if known.is_some() && !is_owner {
        sender_id
    } else {
        declared_creator
    };
    upsert_group_in_tx(&tx, group_id, effective_name, effective_creator, members)?;
    if is_manager {
        replace_group_members_in_tx(&tx, group_id, members)?;
    }
    tx.commit()?;
    Ok(GroupSnapshotOutcome {
        applied: true,
        first_membership,
    })
}

/// 彻底删除一个群：群表 + 成员关系 + 会话 + 群文件投递数据 + 聊天历史与其投递残留。
/// 被移除的成员端收到通知后调用；退群（leave_group）复用同一收口。
///
/// ⚠️ 全程单事务：这张清单曾经散着写，漏删过消息与已读水位 ——
/// 孤儿消息留在 `messages` 里会继续命中全局搜索（点又点不开），
/// `group_outbox`/`file_outbox` 残留会让补发任务给已不存在的关系发帧。
/// 刻意**保留**的：`conversation_clocks`（逻辑序号只增不减，删了会撞历史序号）、
/// `content_transfers`（按 cid 键，跨会话共享，删除需引用计数——登记为已知限制）。
pub fn delete_group(conn: &Connection, group_id: &str) -> Result<()> {
    delete_group_with_floor(conn, group_id, None)
}

/// [`delete_group`] 的实现体；`removal_floor` 是本次删除所依据的、已由本地锚点验证过的签名
/// 移除状态版本（只有签名移除路径传入）。在保留既有删除/下限/`gk-left` 语义之外，保证
/// `gsv2-floor:{group_id}` 不低于它：高版本移除状态（例如 v9）被接受后，即使同 id 群行重现，
/// 旧版本状态也不能再被当成首次 bootstrap 重放。普通退群/删群传 `None`，行为不变。
pub(crate) fn delete_group_with_floor(
    conn: &Connection,
    group_id: &str,
    removal_floor: Option<u64>,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    if let Some(group) = get_group_checked(&tx, group_id)? {
        set_setting(&tx, &format!("gk-left:{group_id}"), &group.creator)?;
    }
    let slot = format!("gk:{group_id}");
    if let Some(old) = get_setting_checked(&tx, &slot)? {
        set_setting(&tx, &retired_key_slot(group_id, &old), "1")?;
    }
    tx.execute("DELETE FROM settings WHERE key=?1", [slot])?;
    tx.execute("DELETE FROM settings WHERE key IN (SELECT 'gfk:' || transfer_id FROM group_files WHERE group_id=?1)", [group_id])?;
    let conv_id = format!("group:{group_id}");
    tx.execute(
        "DELETE FROM group_members WHERE group_id = ?1",
        params![group_id],
    )?;
    tx.execute(
        "DELETE FROM group_admins WHERE group_id = ?1",
        params![group_id],
    )?;
    // 群文件投递数据随群删除，避免悬挂（按 group_id 关联逐层清理）
    tx.execute(
        "DELETE FROM group_file_recipients WHERE transfer_id IN
         (SELECT transfer_id FROM group_files WHERE group_id = ?1)",
        params![group_id],
    )?;
    tx.execute(
        "DELETE FROM group_files WHERE group_id = ?1",
        params![group_id],
    )?;
    // —— 以下为聊天历史与投递/回执残留 ——
    tx.execute("DELETE FROM messages WHERE conv_id = ?1", params![conv_id])?;
    delete_group_outbox_for_group(&tx, group_id)?;
    tx.execute(
        "DELETE FROM file_outbox WHERE group_id = ?1",
        params![group_id],
    )?;
    tx.execute(
        "DELETE FROM group_reads WHERE group_id = ?1",
        params![group_id],
    )?;
    tx.execute(
        "DELETE FROM pending_group_reads WHERE group_id = ?1",
        params![group_id],
    )?;
    tx.execute(
        "DELETE FROM group_recalled_messages WHERE conv_id = ?1",
        params![conv_id],
    )?;
    tx.execute(
        "DELETE FROM mention_receipts WHERE conv_id = ?1",
        params![conv_id],
    )?;
    delete_pending_group_recalls(&tx, &conv_id)?;
    tx.execute(
        "DELETE FROM settings WHERE key = ?1",
        params![crate::db::clear_boundary_key(group_id)],
    )?;
    // 历史同步状态也随群一起删（2026-10-16 需求自带的另一半）：退群会把消息删光，
    // 而那个 `done` 标记说的是"**我**已经拿到过历史"。留着它，被重新拉进群的人就再也
    // 不会触发同步 —— 界面上是一个空的群，而他要的恰恰是新进群的人自动拿到历史。
    tx.execute(
        "DELETE FROM settings WHERE key = ?1",
        params![crate::db::group_history_state_key(group_id)],
    )?;
    // 主动退群记录只服务于「本机仍是成员、群主名册仍旧」的窗口。群已删除（本机退群/被移除）
    // 就不再需要它来挡旧快照；残留会让同名群重建后误拒正常快照。
    tx.execute(
        "DELETE FROM settings WHERE key = ?1",
        params![departed_members_key(group_id)],
    )?;
    // 本机退出/被移除后，收到的退群证明与群主已处理事件都不再有意义；保留
    // `gsv2-leave-self`（退群者本机刚写下的原始证明，重启/重连后还要原样重发）。
    clear_group_leave_relay_state(&tx, group_id).map_err(|_| rusqlite::Error::InvalidQuery)?;
    forget_group_state_v2(&tx, group_id)?;
    if let Some(floor) = removal_floor {
        let key = format!("gsv2-floor:{group_id}");
        let stored = get_setting_checked(&tx, &key)?
            .and_then(|raw| raw.parse::<u64>().ok())
            .unwrap_or(0);
        if floor > stored {
            set_setting(&tx, &key, &floor.to_string())?;
        }
    }
    tx.execute("DELETE FROM groups WHERE id = ?1", params![group_id])?;
    tx.execute("DELETE FROM conversations WHERE id = ?1", params![conv_id])?;
    tx.commit()?;
    Ok(())
}

// 模块名刻意不叫 `tests`：本文件被 `db.rs` 用 `include!` 贴进 `db` 命名空间，
// 同名模块会和 `favorites_tests.rs` 里的 `mod tests` 撞成 E0428。
#[cfg(test)]
mod group_rename_tests {
    use super::{get_group, rename_group, replace_group_members, upsert_group};
    use crate::db::{ensure_conversation, SCHEMA};
    use rusqlite::Connection;

    fn mem() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn
    }

    fn name_of(conn: &Connection, sql: &str, id: &str) -> Option<String> {
        conn.query_row(sql, [id], |r| r.get::<_, String>(0)).ok()
    }

    /// 群改名是**两处写**：`groups.name` 与去规范化到会话行的 `conversations.name`。
    /// 第二处漏掉时，会话列表停在旧标题、群详情已是新名 —— 两处用户都直接看得见。
    /// 这一条只判"落库这一半"；跨进程那一半（成员那头收不收得到）今天仍没有判据，
    /// 记在 docs/final-architecture-review.md 的 §七 取数纪律第 6 条。
    #[test]
    fn rename_group_updates_both_group_row_and_its_conversation_title() {
        let conn = mem();
        upsert_group(
            &conn,
            "g1",
            "旧名",
            "me",
            &["me".to_string(), "b".to_string()],
        )
        .unwrap();
        ensure_conversation(&conn, "group:g1", "group", "旧名", None).unwrap();
        upsert_group(&conn, "g2", "隔壁群", "me", &["me".to_string()]).unwrap();
        ensure_conversation(&conn, "group:g2", "group", "隔壁群", None).unwrap();

        rename_group(&conn, "g1", "新名").unwrap();

        assert_eq!(
            name_of(&conn, "SELECT name FROM groups WHERE id=?1", "g1").as_deref(),
            Some("新名"),
            "groups.name 要跟着改"
        );
        assert_eq!(
            name_of(
                &conn,
                "SELECT name FROM conversations WHERE id=?1",
                "group:g1"
            )
            .as_deref(),
            Some("新名"),
            "会话行那份去规范化的名字必须一起改（漏了就是标题漂移）"
        );
        assert_eq!(
            name_of(
                &conn,
                "SELECT name FROM conversations WHERE id=?1",
                "group:g2"
            )
            .as_deref(),
            Some("隔壁群"),
            "别的群不许被带动"
        );
    }

    /// 反例输入：`groups` 里没有这一行时，`changed > 0` 那道闸必须把第二处写挡住 ——
    /// 否则一条对不上号的改名请求会凭空改掉一个同名会话的标题。
    /// 没有这一条，上面那个正例挡不住"去掉 if changed > 0 看着更简洁"的回归。
    #[test]
    fn rename_group_of_missing_group_leaves_conversation_row_untouched() {
        let conn = mem();
        ensure_conversation(&conn, "group:nope", "group", "残留标题", None).unwrap();

        rename_group(&conn, "nope", "不该生效").unwrap();

        assert_eq!(
            name_of(
                &conn,
                "SELECT name FROM conversations WHERE id=?1",
                "group:nope"
            )
            .as_deref(),
            Some("残留标题"),
            "群不存在时会话标题必须一字不动"
        );
    }

    /// #22（负责人 2026-10-10 拍板）：**离线成员上线后群名要一致，且不许凭空多出会话行。**
    ///
    /// 这里判的是 `handle_group_key` 收到 GroupKey 时那一串写（`upsert_group` + `rename_group`）
    /// 在两种现场下的结果，一正一反：
    /// · **反**：清库重装后只有群关系、没有会话 ⇒ 同一次同步**一个字都不许写进 conversations**
    ///   （"关系同步 ≠ 聊天同步"那条既有不变量在这里最容易被人顺手破坏 —— 一旦改成
    ///   `ensure_conversation`，用户重装后群聊会自己冒回聊天列表）；
    /// · **正**：已经因聊天活动建过会话 ⇒ 群资料与会话行**必须是同一个名字**，
    ///   否则就是 #22 那个缺陷本身（群详情新名、列表旧名，两处用户都直接看得见）。
    /// 权威成员表替换必须真的**删掉**已退群的人；只增不减会让离线漏收退群帧的客户端
    /// 永久保留旧成员（群任务指派 bug 的根因）。
    #[test]
    fn replace_group_members_drops_members_who_left() {
        let conn = mem();
        let members = vec!["me".to_string(), "old".to_string(), "keep".to_string()];
        upsert_group(&conn, "g1", "群", "me", &members).unwrap();

        replace_group_members(&conn, "g1", &["me".to_string(), "keep".to_string()]).unwrap();

        let mut got = get_group(&conn, "g1").unwrap().members;
        got.sort();
        assert_eq!(got, vec!["keep".to_string(), "me".to_string()]);
        assert!(!got.contains(&"old".to_string()), "已退群成员必须被删掉");
    }

    #[test]
    fn group_relation_sync_refreshes_title_but_never_creates_a_conversation() {
        let conn = mem();
        let me = "me".to_string();
        let members = vec!["me".to_string(), "b".to_string()];

        // ① 反：重新安装现场 —— 只有群关系同步，conversations 必须还是空的
        upsert_group(&conn, "g1", "群主改过的名", &me, &members).unwrap();
        rename_group(&conn, "g1", "群主改过的名").unwrap();
        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM conversations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            rows, 0,
            "仅凭群关系同步凭空造出一行会话 ⇒ 清库重装后群聊会自己冒回来"
        );

        // ② 正：真实聊天过（会话行由聊天活动建立），再吃一次群关系同步
        ensure_conversation(&conn, "group:g1", "group", "旧名", None).unwrap();
        upsert_group(&conn, "g1", "第二次改名", &me, &members).unwrap();
        rename_group(&conn, "g1", "第二次改名").unwrap();

        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM conversations", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 1, "会话行不许被群关系同步重复创建");
        assert_eq!(
            name_of(&conn, "SELECT name FROM groups WHERE id=?1", "g1").as_deref(),
            Some("第二次改名"),
            "群资料那一份要跟着改"
        );
        assert_eq!(
            name_of(
                &conn,
                "SELECT name FROM conversations WHERE id=?1",
                "group:g1"
            )
            .as_deref(),
            Some("第二次改名"),
            "会话标题必须与群资料同一个名 —— 少了这一格就是 #22 本身"
        );
    }
}

/// 群任务编号的**高水位**键（不另建表：`settings` 就是现成的 kv）。
fn todo_number_key(group_id: &str) -> String {
    format!("todo_num:{group_id}")
}

/// 群里"已经用过的最大任务编号"。两个来源缺一不可：
/// - `settings` 的高水位 ⇒ 即便有人删了聊天记录，号也不会降回去（**永不复用**）；
/// - 扫 `messages` 里 todo / todo_update 载荷的最大 `number` ⇒ **对端自己分配的号**
///   本机没写过水位也能看见（Lamport 式：见过就要躲开，否则两边同时建就是同一条 #N）。
///
/// 取两者较大；扫到坏 JSON 直接跳过（不能让一条脏行把整个建任务卡死）。
pub fn todo_number_high_water(conn: &Connection, group_id: &str) -> i64 {
    let stored: i64 = crate::db::get_setting(conn, &todo_number_key(group_id))
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(0);
    // stored 是**本机权威高水位**（每次分配都推上去、且永不复用）⇒ 有值就不必再全群扫
    // 消息 + 逐行 JSON 解析（审计 P2 #22：这条在唯一那把 DB 锁里跑，大群会明显变慢）。
    // 只在**从未分配过**（stored == 0，例如刚被拉进群/刚重装）时回扫历史，
    // 目的是看见"对端自己分配的号"（Lamport 式躲避）。
    if stored > 0 {
        return stored;
    }
    let mut seen = 0i64;
    if let Ok(mut stmt) = conn.prepare(
        "SELECT content FROM messages WHERE conv_id = ?1 AND kind IN ('todo', 'todo_update')",
    ) {
        let conv_id = format!("group:{group_id}");
        if let Ok(rows) = stmt.query_map(params![conv_id], |r| r.get::<_, String>(0)) {
            for row in rows.flatten() {
                if let Ok(p) = serde_json::from_str::<crate::protocol::TodoPayload>(&row) {
                    if p.number > seen {
                        seen = p.number;
                    }
                }
            }
        }
    }
    stored.max(seen)
}

/// 分配群里下一个任务编号 = 已用最大 + 1，同时把高水位推上去。
///
/// ⚠️ 只在**创建**一条任务时调用。改状态 / 改标题 / 归档都不走这里（编号不重分配），
/// 这是"发起生成后后续编辑修改归档都不会改变"的全部实现。
pub fn next_todo_number(conn: &Connection, group_id: &str) -> Result<i64> {
    let next = todo_number_high_water(conn, group_id) + 1;
    crate::db::set_setting(conn, &todo_number_key(group_id), &next.to_string())?;
    Ok(next)
}

// 模块名不叫 `tests`：本文件被 `db.rs` 用 `include!` 贴进 `db` 命名空间，模块名要在 db 作用域里全局唯一。
#[cfg(test)]
mod todo_number_tests {
    use super::{next_todo_number, todo_number_high_water};
    use crate::db::{ensure_conversation, insert_message, MessageRecord, SCHEMA};
    use rusqlite::Connection;

    fn mem() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        ensure_conversation(&conn, "group:g1", "group", "g1", None).unwrap();
        conn
    }

    /// 往群里写一条"某成员建的任务"（只关心载荷里的 `number`，其余字段走缺省）。
    fn seed_todo(conn: &Connection, msg_id: &str, todo_id: &str, number: i64) {
        let rec = MessageRecord {
            fail_code: None,
            id: 0,
            msg_id: msg_id.into(),
            conv_id: "group:g1".into(),
            sender_id: "peer".into(),
            receiver_id: String::new(),
            kind: "todo".into(),
            content: format!(r#"{{"todo_id":"{todo_id}","title":"t","number":{number}}}"#),
            ts: 1,
            seq: 1,
            status: "sent".into(),
            mention_targets: None,
            local_id: None,
        };
        insert_message(conn, &rec).unwrap();
    }

    #[test]
    fn numbers_start_at_one_and_increment_within_the_group() {
        let conn = mem();
        assert_eq!(todo_number_high_water(&conn, "g1"), 0);
        assert_eq!(next_todo_number(&conn, "g1").unwrap(), 1);
        assert_eq!(next_todo_number(&conn, "g1").unwrap(), 2);
        assert_eq!(next_todo_number(&conn, "g1").unwrap(), 3);
    }

    /// 编号永不复用：把聊天记录删光也不许把号降回去（否则"这条是 #1"会指到两条上）。
    #[test]
    fn numbers_are_not_reused_after_messages_are_deleted() {
        let conn = mem();
        let first = next_todo_number(&conn, "g1").unwrap();
        seed_todo(&conn, "m1", "t1", first);
        // ⚠️ 这里用裸 DELETE 而不是 `delete_messages`：实测后者**删不动 todo 行**
        // （`db/message_delete.rs` 的谓词只圈 Bubble 类 kind，`todo` 是 Card 类）。
        // 于是"消息行没了"的真实路径是**删会话 / 清空聊天记录**那一条，夹具必须走那条，
        // 否则断言建在一次根本没发生的删除上（本轮第一版就是这么假绿的，被上面那行计数断言抓住）。
        assert_eq!(
            conn.execute("DELETE FROM messages WHERE conv_id = 'group:g1'", [])
                .unwrap(),
            1
        );
        // 只钉"行真的没了"这一件事。`todo_number_high_water` 在这里**不该**归零 ——
        // 高水位正是靠 settings 那份不受消息删除影响的记录活下来的（上一行已经删掉了消息行）。
        assert_eq!(
            conn.query_row::<i64, _, _>(
                "SELECT COUNT(*) FROM messages WHERE conv_id = 'group:g1'",
                [],
                |r| r.get(0)
            )
            .unwrap(),
            0
        );
        assert_eq!(next_todo_number(&conn, "g1").unwrap(), first + 1);
    }

    /// 对端自己分配的号也算"用过"：本机的水位只记自己发过的号，
    /// 少了这一半，两台离线各建一条就会给出同一个 #N。
    #[test]
    fn peer_allocated_numbers_are_avoided() {
        let conn = mem();
        seed_todo(&conn, "m1", "peer-task", 7);
        assert_eq!(todo_number_high_water(&conn, "g1"), 7);
        assert_eq!(next_todo_number(&conn, "g1").unwrap(), 8);
    }

    /// 旧版本发来的载荷没有 `number` ⇒ 解析成 0（无号），而不是解析失败。
    /// 这条是"不迁移、不破坏旧数据"的前提：它红了就说明新字段让老载荷读不出来。
    #[test]
    fn legacy_payload_without_number_still_parses_as_zero() {
        let p: crate::protocol::TodoPayload =
            serde_json::from_str(r#"{"todo_id":"t","title":"x"}"#).unwrap();
        assert_eq!(p.number, 0);
        // 0 不参与高水位：不能因为见过一条无号任务就把号推到 1 之后
        let conn = mem();
        let rec = MessageRecord {
            fail_code: None,
            id: 0,
            msg_id: "m0".into(),
            conv_id: "group:g1".into(),
            sender_id: "peer".into(),
            receiver_id: String::new(),
            kind: "todo".into(),
            content: r#"{"todo_id":"legacy","title":"x"}"#.into(),
            ts: 1,
            seq: 1,
            status: "sent".into(),
            mention_targets: None,
            local_id: None,
        };
        insert_message(&conn, &rec).unwrap();
        assert_eq!(todo_number_high_water(&conn, "g1"), 0);
        assert_eq!(next_todo_number(&conn, "g1").unwrap(), 1);
    }
}

// 模块名不叫 `tests`：本文件被 `db.rs` 用 `include!` 贴进 `db` 命名空间，模块名要在 db 作用域里全局唯一。
#[cfg(test)]
mod group_read_strictness_tests {
    use super::{get_group, get_group_checked, upsert_group};
    use crate::db::SCHEMA;
    use rusqlite::{params, Connection};

    fn mem_with_group() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        upsert_group(
            &conn,
            "g1",
            "组名",
            "me",
            &["me".to_string(), "b".to_string()],
        )
        .unwrap();
        conn
    }

    /// 「这个群不存在」与「这一次没读出来」必须是两个不同的值。
    ///
    /// 这是 §4.0bq 里 B 档剩下 2 处与 C 档 4 处的**共同前置**：旧 `get_group` 两层都折
    /// （主查询 `.ok()?` 折成 `None`、成员查询折成空 `Vec`），调用点拿到的 `None` 是两件事的合成值，
    /// 于是 `commands/groups.rs` 那几处把读失败判成 `Fatal`（口径＝重试无意义）。
    ///
    /// 夹具：往 TEXT 列塞非 UTF-8 字节 ⇒ `get::<String>` 在取列时失败（走 `Err`），
    /// 而表本身照常可读可写。先断言夹具真造出了失败形状，再断言分档 —— 否则这条会空转。
    #[test]
    fn missing_group_and_failed_read_are_different_values() {
        let conn = mem_with_group();
        let some = get_group_checked(&conn, "g1").unwrap();
        assert!(
            some.as_ref().map(|g| g.members.len()) == Some(2),
            "成员必须真读出来（旧写法把成员查询错误折成空 Vec，这里要能数到两个人）"
        );
        assert!(
            matches!(get_group_checked(&conn, "g-gone"), Ok(None)),
            "「这个群不存在」必须是 Ok(None) 而不是 Err"
        );

        // 主查询读失败 → Err；旧的宽松那份保持折成 None（既有调用点行为不变）
        conn.execute(
            "UPDATE groups SET name = ?1 WHERE id = 'g1'",
            params![vec![0xFF_u8, 0xFE]],
        )
        .unwrap();
        assert!(
            get_group_checked(&conn, "g1").is_err(),
            "夹具没造出读失败 ⇒ 本条在空转（读失败必须是 Err，不许是 Ok(None)）"
        );
        assert!(
            get_group(&conn, "g1").is_none(),
            "宽松那份继续把读失败折成 None（这一格没改行为）"
        );
        // 反控：修好那一列后又读得到 ⇒ 上面那条证明的是"读失败"，不是"群没了"
        conn.execute("UPDATE groups SET name = '组名' WHERE id = 'g1'", [])
            .unwrap();
        assert!(
            matches!(get_group_checked(&conn, "g1"), Ok(Some(_))),
            "读恢复之后必须还能取到这个群"
        );

        // 第二层：主查询好、成员列坏 ⇒ Err（旧写法折成"这个群没人"）
        // 只改**一行**：两行都塞同一个坏字节会撞 `group_members(group_id, device_id)` 的唯一约束
        conn.execute(
            "UPDATE group_members SET device_id = ?1 WHERE group_id = 'g1' AND device_id = 'me'",
            params![vec![0xFF_u8]],
        )
        .unwrap();
        assert!(
            get_group_checked(&conn, "g1").is_err(),
            "成员读失败不许折成空名单 —— 那会被读成「这个群一个人也没有」"
        );
    }
}

#[cfg(test)]
mod group_admin_tests {
    use super::{
        add_group_admin, delete_group, get_group, remove_group_admin, remove_group_member,
        replace_group_admins, replace_group_members, upsert_group,
    };
    use crate::db::SCHEMA;
    use rusqlite::Connection;

    fn mem() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        upsert_group(
            &conn,
            "g1",
            "群",
            "owner",
            &["owner".to_string(), "a".to_string(), "b".to_string()],
        )
        .unwrap();
        conn
    }

    fn admins(conn: &Connection) -> Vec<String> {
        let mut a = get_group(conn, "g1").unwrap().admins;
        a.sort();
        a
    }

    #[test]
    fn is_manager_covers_owner_and_admin_but_not_plain_member() {
        let g = crate::state::Group {
            id: "g1".into(),
            name: "群".into(),
            creator: "owner".into(),
            members: vec!["owner".into(), "a".into(), "b".into()],
            admins: vec!["a".into()],
            history_status: None,
        };
        assert!(g.is_manager("owner"), "群主是管理者");
        assert!(g.is_manager("a"), "管理员是管理者");
        assert!(!g.is_manager("b"), "普通成员不是管理者");
        assert!(!g.is_manager("stranger"), "外人不是管理者");
    }

    #[test]
    fn add_and_remove_group_admin_roundtrip() {
        let conn = mem();
        assert!(admins(&conn).is_empty());
        add_group_admin(&conn, "g1", "a").unwrap();
        add_group_admin(&conn, "g1", "a").unwrap(); // 幂等
        assert_eq!(admins(&conn), vec!["a".to_string()]);
        remove_group_admin(&conn, "g1", "a").unwrap();
        assert!(admins(&conn).is_empty());
    }

    #[test]
    fn replace_group_admins_keeps_only_members() {
        let conn = mem();
        // b 是成员、ghost 不是 ⇒ 权威替换后只留 b（管理员必先是成员）。
        replace_group_admins(&conn, "g1", &["b".to_string(), "ghost".to_string()]).unwrap();
        assert_eq!(admins(&conn), vec!["b".to_string()]);
        // 再次替换为空 ⇒ 清空（群主撤销全部管理员）。
        replace_group_admins(&conn, "g1", &[]).unwrap();
        assert!(admins(&conn).is_empty());
    }

    #[test]
    fn removing_a_member_also_drops_their_admin_seat() {
        let conn = mem();
        add_group_admin(&conn, "g1", "a").unwrap();
        remove_group_member(&conn, "g1", "a").unwrap();
        assert!(admins(&conn).is_empty(), "被踢的人不该再留在管理员名单里");
    }

    #[test]
    fn replace_group_members_reconciles_admins() {
        let conn = mem();
        add_group_admin(&conn, "g1", "a").unwrap();
        add_group_admin(&conn, "g1", "b").unwrap();
        // 权威成员表收敛掉 a ⇒ a 的管理员身份也要跟着摘掉。
        replace_group_members(&conn, "g1", &["owner".to_string(), "b".to_string()]).unwrap();
        assert_eq!(admins(&conn), vec!["b".to_string()]);
    }

    #[test]
    fn delete_group_clears_admins() {
        let conn = mem();
        add_group_admin(&conn, "g1", "a").unwrap();
        delete_group(&conn, "g1").unwrap();
        let left: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM group_admins WHERE group_id='g1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(left, 0, "删群必须连带清管理员表（否则留下无主残留）");
    }
}

#[cfg(test)]
mod group_batch_tests {
    use super::{get_group_reads_batch, list_group_reads, list_groups};
    use crate::db::SCHEMA;
    use crate::state::Group;
    use rusqlite::Connection;
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    static SELECTS: AtomicUsize = AtomicUsize::new(0);
    static COUNT_LOCK: Mutex<()> = Mutex::new(());
    fn count_select(sql: &str) {
        if sql.trim_start().to_ascii_uppercase().starts_with("SELECT") {
            SELECTS.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn mem() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn
    }

    fn legacy_list_groups(conn: &Connection) -> Vec<Group> {
        let mut stmt = conn
            .prepare("SELECT id, name, creator FROM groups ORDER BY created_at")
            .unwrap();
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .unwrap();
        rows.map(|row| {
            let (id, name, creator) = row.unwrap();
            let members = conn
                .prepare("SELECT device_id FROM group_members WHERE group_id=?1")
                .unwrap()
                .query_map([&id], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            let admins = conn
                .prepare("SELECT device_id FROM group_admins WHERE group_id=?1")
                .unwrap()
                .query_map([&id], |r| r.get(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            Group {
                id,
                name,
                creator,
                members,
                admins,
                history_status: None,
            }
        })
        .collect()
    }

    fn count_selects(conn: &RefCell<Connection>, f: impl FnOnce()) -> usize {
        let _guard = COUNT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        SELECTS.store(0, Ordering::SeqCst);
        conn.borrow_mut().trace(Some(count_select));
        f();
        conn.borrow_mut().trace(None);
        SELECTS.load(Ordering::SeqCst)
    }

    #[test]
    fn hundred_groups_match_legacy_field_for_field_and_order_with_three_selects() {
        let conn = RefCell::new(mem());
        for i in 0..100 {
            let id = format!("g{i:03}");
            conn.borrow().execute(
                "INSERT INTO groups(id,name,creator,created_at) VALUES(?1,?2,?3,?4)",
                rusqlite::params![id, format!("群{i}"), "owner", 1000 - i],
            )
            .unwrap();
            conn.borrow().execute("INSERT INTO group_members VALUES(?1,'z'),(?1,'a')", [&id])
                .unwrap();
            conn.borrow().execute("INSERT INTO group_admins VALUES(?1,'z')", [&id])
                .unwrap();
        }
        let expected = legacy_list_groups(&conn.borrow());
        let selects = count_selects(&conn, || {
            let actual = list_groups(&conn.borrow()).unwrap();
            assert_eq!(
                serde_json::to_value(&actual).unwrap(),
                serde_json::to_value(&expected).unwrap()
            );
        });
        assert_eq!(selects, 3, "逐群点查会变成 201 条 SELECT，必须红");
    }

    #[test]
    fn reads_batch_is_one_select_and_a_bad_row_only_fails_its_group() {
        let conn = RefCell::new(mem());
        conn.borrow().execute_batch(
            "INSERT INTO group_reads VALUES ('good','reader',7),('bad','reader','not-an-int');",
        )
        .unwrap();
        let ids = vec!["good".to_string(), "bad".to_string(), "empty".to_string()];
        let selects = count_selects(&conn, || {
            let batch = get_group_reads_batch(&conn.borrow(), &ids).unwrap();
            assert_eq!(batch.reads, vec![("good".into(), "reader".into(), 7)]);
            assert!(batch.errors.contains_key("bad"));
            assert!(!batch.errors.contains_key("good"));
            assert!(!batch.errors.contains_key("empty"));
        });
        assert_eq!(selects, 1, "循环 list_group_reads 会打 3 条 SELECT，必须红");
        assert_eq!(
            list_group_reads(&conn.borrow(), "good").unwrap(),
            vec![("reader".into(), 7)]
        );
        assert!(list_group_reads(&conn.borrow(), "bad").is_err());
        assert!(get_group_reads_batch(&conn.borrow(), &[]).unwrap().reads.is_empty());
    }
}
