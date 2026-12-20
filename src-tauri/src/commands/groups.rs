// 职责边界：
// - 群聊核心（创建、加入、离开、重命名、成员管理）
// - 群密钥协商与轮换
// ---------------- 群聊（群密钥 + Gossip） ----------------

#[tauri::command(async)]
pub fn create_group(
    state: State<'_, Arc<AppState>>,
    name: String,
    members: Vec<String>,
) -> Result<Group, String> {
    let s = state.inner();
    // 群名称长度保护：按字符截断（UTF-8 安全）
    let name: String = name
        .chars()
        .take(MAX_GROUP_NAME_LEN)
        .collect::<String>()
        .trim()
        .to_string();
    if name.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_NAME_EMPTY,
            "群名称不能为空",
        ));
    }
    let id = format!("g-{}", Uuid::new_v4());
    let mut all = members;
    all.retain(|m| !m.is_empty() && m != &s.device_id);
    all.sort();
    all.dedup();
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        for member in &all {
            if db::get_friend(&dbc, member).is_none() {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_INVITE_FRIENDS_ONLY,
                    "只能把好友加入群聊",
                ));
            }
        }
    }
    if !all.contains(&s.device_id) {
        all.push(s.device_id.clone());
    }

    // 生成群密钥并持久化
    let key = crypto::random_key();
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let tx = dbc.unchecked_transaction().map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO groups(id, name, creator, created_at) VALUES(?1, ?2, ?3, ?4)",
            rusqlite::params![id, name, s.device_id, db::now_ms()],
        )
        .map_err(|e| e.to_string())?;
        for member in &all {
            tx.execute(
                "INSERT OR IGNORE INTO group_members(group_id, device_id) VALUES(?1, ?2)",
                rusqlite::params![id, member],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.execute(
            "INSERT INTO settings(key, value) VALUES(?1, ?2)",
            rusqlite::params![format!("gk:{id}"), STANDARD.encode(key)],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT OR IGNORE INTO conversations(id, kind, name, avatar, unread, updated_at)
             VALUES(?1, 'group', ?2, NULL, 0, ?3)",
            rusqlite::params![format!("group:{id}"), name, db::now_ms()],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        s.group_keys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), key);
    }

    Ok(Group {
        id,
        name,
        creator: s.device_id.clone(),
        members: all,
        admins: Vec::new(),
        // 建群这一刻还没有任何历史同步状态（后端下一轮列表会按 `none` 折算）。
        history_status: None,
    })
}

/// 向群成员分发群密钥（用各成员公钥 ECDH 加密）。
/// 同时携带群名与成员列表：成员端据此建本地群记录，否则群名会兜底成「群聊 g-xxxx」。
#[tauri::command(async)]
pub async fn distribute_group_key(
    state: State<'_, Arc<AppState>>,
    group_id: String,
) -> Result<(), String> {
    let s = state.inner();
    let key = get_group_key(s, &group_id).await.ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::GROUP_KEY_MISSING, "群密钥缺失")
    })?;
    // 同时取群名与成员：成员端靠它建立/刷新本地群记录（含成员表）
    let (group_name, members, admins) = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 「这个群不存在」与「这次没读出来」是两个值（INV-P36）。负责人 2026-11-02 拍板：
        // 这四处群读**只留痕、不当场失败** —— 调用方是密钥补发臂（没有能承接错误的界面，
        // 建链/心跳还会再来），当场失败会把一次 `SQLITE_BUSY` 变成用户点一下按钮就报错。
        // 但"一份都没补发"这件事必须查得到：这一轮没收到密钥的人，此后每条群消息都解不开
        // （首次分发或换密钥那一轮尤其致命）。
        match db::get_group_checked(&dbc, &group_id) {
            Ok(Some(g)) => (g.name, g.members, g.admins),
            Ok(None) => Default::default(),
            Err(e) => {
                if crate::logging::log_throttled("gk_distribute_group_read_failed", 300_000) {
                    s.logger.warn(
                        "group",
                        format!("code=GROUP_READ_DISTRIBUTE_FAILED group={group_id} 群读不出来 ⇒ 这一次密钥一份都没补发：{e}"),
                    );
                }
                Default::default()
            }
        }
    };
    let clock = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_clock(&dbc, &format!("group:{group_id}"))
    };
    for m in &members {
        if m == &s.device_id {
            continue;
        }
        // 好友锚点优先；只有好友没有锚定 X25519 时才回落 peers。
        // 跳过必须留痕：静默 `continue` 会让「这个成员永远收不到群密钥」表现成
        // 「群里就他看不到新消息」，而日志里一个字都没有（闭环矩阵 F-GRP-003）。
        // 限流按「原因」而不是按成员：`log_throttled` 只吃 `&'static str`，按成员拼 key 会漏内存；
        // 真正打出来的那一行仍带 group/member，能定位到人。
        let pubkey = match resolve_effective_x25519(s, m) {
            Ok(pubkey) => pubkey,
            Err(e) => {
                if crate::logging::log_throttled("gk_key_read_failed", 60_000) {
                    s.logger.warn(
                        "group",
                        format!("code=GROUP_KEY_MEMBER_KEY_READ_FAILED group={group_id} member={m} err={e}"),
                    );
                }
                let mut pending = s
                    .pending_group_keys
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                mark_pending_group_key(&mut pending, m, &group_id);
                continue;
            }
        };
        let Some(pubkey) = pubkey else {
            if crate::logging::log_throttled("gk_skip_no_pubkey", 60_000) {
                s.logger.warn(
                    "group",
                    format!("code=GROUP_KEY_MEMBER_SKIPPED group={group_id} member={m} reason=no_pubkey"),
                );
            }
            continue;
        };
        let Some(shared) = s.identity.dh(&pubkey) else {
            if crate::logging::log_throttled("gk_skip_dh_failed", 60_000) {
                s.logger.warn(
                    "group",
                    format!("code=GROUP_KEY_MEMBER_SKIPPED group={group_id} member={m} reason=dh_failed"),
                );
            }
            continue;
        };
        let Some(sealed) = crypto::seal(&shared, &key) else {
            if crate::logging::log_throttled("gk_skip_seal_failed", 60_000) {
                s.logger.warn(
                    "group",
                    format!("code=GROUP_KEY_MEMBER_SKIPPED group={group_id} member={m} reason=seal_failed"),
                );
            }
            continue;
        };
        let msg = Message::GroupKey {
            group_id: group_id.clone(),
            from: s.device_id.clone(),
            to: m.clone(),
            key: STANDARD.encode(&sealed),
            group_name: group_name.clone(),
            members: members.clone(),
            admins: admins.clone(),
            clock,
        };
        if try_send(s, m, &msg).await.is_err() {
            // 目标成员尚无 TCP link（建群时 ensure_link 可能尚未执行）：
            // 不再静默丢弃，登记待发，由建链 / Hello / 心跳的
            // flush_pending_group_keys 补发（与 redistribute_group_keys 同一机制）。
            let mut pending = s
                .pending_group_keys
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            mark_pending_group_key(&mut pending, m, &group_id);
        }
    }
    crate::network::transport::publish_group_state_v2(s, &group_id, None).await;
    Ok(())
}

#[tauri::command(async)]
pub async fn get_groups(state: State<'_, Arc<AppState>>) -> Result<Vec<Group>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<Vec<Group>, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 同 B1-F7：读失败折叠成空 ⇒ 界面像「群全没了」。
        let mut groups = db::list_groups(&dbc).map_err(|e| format!("群列表读取失败: {e}"))?;
        // 群历史同步状态随群列表一起给（与 `get_conversations` 同一份口径）。
        // 状态以盘上的 `ghsync:group:<id>` 为准，在飞闸只负责把 pending 抬成 running。
        let ids: Vec<String> = groups.iter().map(|g| g.id.clone()).collect();
        let running = s
            .group_history_active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let statuses = db::group_history_statuses(&dbc, &ids, &running);
        for g in &mut groups {
            g.history_status = statuses.get(&g.id).map(|st| (*st).to_string());
        }
        Ok(groups)
    })
    .await
    .map_err(|e| format!("群列表读取被线程池中断: {e}"))?
}

fn group_reads_batch_blocking(
    s: Arc<AppState>,
    group_ids: Vec<String>,
) -> Result<GroupReadsBatchView, String> {
    let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let batch = db::get_group_reads_batch(&dbc, &group_ids).map_err(|e| {
        crate::error_codes::coded(
            crate::error_codes::GROUP_READS_LIST_READ_FAILED,
            format!("已读名单读不出来：{e}"),
        )
    })?;
    for (group_id, error) in &batch.errors {
        if crate::logging::log_throttled("group_reads_list_read_failed", 300_000) {
            s.logger.warn(
                "group",
                format!(
                    "code={} 已读名单读取失败 group={group_id}：{error}",
                    crate::error_codes::GROUP_READS_LIST_READ_FAILED
                ),
            );
        }
    }
    Ok(GroupReadsBatchView {
        reads: batch
            .reads
            .into_iter()
            .map(|(group_id, reader_id, last_read_ts)| GroupReadInfo {
                group_id,
                reader_id,
                last_read_ts,
            })
            .collect(),
        errors: batch.errors,
    })
}

#[tauri::command(async)]
pub async fn get_group_reads_batch(
    state: State<'_, Arc<AppState>>,
    group_ids: Vec<String>,
) -> Result<GroupReadsBatchView, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || group_reads_batch_blocking(s, group_ids))
        .await
        .map_err(|e| format!("群已读名单读取被线程池中断: {e}"))?
}

/// 重命名群：仅创建者可操作。本地改名 + 同步会话标题后，广播给全部成员。
#[tauri::command(async)]
pub async fn rename_group(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    name: String,
) -> Result<(), String> {
    let s = state.inner();
    let name: String = name.chars().take(MAX_GROUP_NAME_LEN).collect();
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_NAME_EMPTY,
            "群名称不能为空",
        ));
    }
    let group = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_group(&dbc, &group_id).ok_or_else(|| {
            crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
        })?
    };
    if !group.is_manager(&s.device_id) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_RENAME_OWNER_ONLY,
            "只有群主或管理员可以修改群名称",
        ));
    }
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::rename_group(&dbc, &group_id, &name).map_err(|e| e.to_string())?;
    }
    for m in &group.members {
        if m == &s.device_id {
            continue;
        }
        let msg = Message::GroupRename {
            group_id: group_id.clone(),
            from: s.device_id.clone(),
            name: name.clone(),
        };
        let _ = try_send(s, m, &msg).await;
    }
    crate::network::transport::publish_group_state_v2(s, &group_id, None).await;
    let _ = s.app.emit("groups-updated", &group_id);
    Ok(())
}

/// 向成员列表里的每一位重发当前群密钥（携带群名 + 最新成员表）。
async fn resend_group_key_to(s: &AppState, group_id: &str, members: &[String], key: [u8; 32]) {
    let (group_name, admins) = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 群名是**装饰性**字段（成员表由调用方传进来），折成空不改变任何行为 ⇒ 同一口径只留痕。
        match db::get_group_checked(&dbc, group_id) {
            Ok(g) => g.map(|x| (x.name, x.admins)).unwrap_or_default(),
            Err(e) => {
                if crate::logging::log_throttled("gk_resend_group_name_read_failed", 300_000) {
                    s.logger.warn(
                        "group",
                        format!("code=GROUP_NAME_READ_FAILED group={group_id} 群名读不出来 ⇒ 补发帧里的群名为空：{e}"),
                    );
                }
                Default::default()
            }
        }
    };
    let clock = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_clock(&dbc, &format!("group:{group_id}"))
    };
    for m in members {
        if m == &s.device_id {
            continue;
        }
        // 与 distribute_group_key 同一来源策略：好友锚点优先，缺锚才回落 peers。
        // 跳过必须留痕：静默 `continue` 会让「这个成员永远收不到群密钥」表现成
        // 「群里就他看不到新消息」，而日志里一个字都没有（闭环矩阵 F-GRP-003）。
        // 限流按「原因」而不是按成员：`log_throttled` 只吃 `&'static str`，按成员拼 key 会漏内存；
        // 真正打出来的那一行仍带 group/member，能定位到人。
        let pubkey = match resolve_effective_x25519(s, m) {
            Ok(pubkey) => pubkey,
            Err(e) => {
                if crate::logging::log_throttled("gk_key_read_failed", 60_000) {
                    s.logger.warn(
                        "group",
                        format!("code=GROUP_KEY_MEMBER_KEY_READ_FAILED group={group_id} member={m} err={e}"),
                    );
                }
                let mut pending = s
                    .pending_group_keys
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                mark_pending_group_key(&mut pending, m, group_id);
                continue;
            }
        };
        let Some(pubkey) = pubkey else {
            if crate::logging::log_throttled("gk_skip_no_pubkey", 60_000) {
                s.logger.warn(
                    "group",
                    format!("code=GROUP_KEY_MEMBER_SKIPPED group={group_id} member={m} reason=no_pubkey"),
                );
            }
            continue;
        };
        let Some(shared) = s.identity.dh(&pubkey) else {
            if crate::logging::log_throttled("gk_skip_dh_failed", 60_000) {
                s.logger.warn(
                    "group",
                    format!("code=GROUP_KEY_MEMBER_SKIPPED group={group_id} member={m} reason=dh_failed"),
                );
            }
            continue;
        };
        let Some(sealed) = crypto::seal(&shared, &key) else {
            if crate::logging::log_throttled("gk_skip_seal_failed", 60_000) {
                s.logger.warn(
                    "group",
                    format!("code=GROUP_KEY_MEMBER_SKIPPED group={group_id} member={m} reason=seal_failed"),
                );
            }
            continue;
        };
        let msg = Message::GroupKey {
            group_id: group_id.to_string(),
            from: s.device_id.clone(),
            to: m.clone(),
            key: STANDARD.encode(&sealed),
            group_name: group_name.clone(),
            members: members.to_vec(),
            admins: admins.clone(),
            clock,
        };
        if try_send(s, m, &msg).await.is_err() {
            // 目标成员尚无 TCP link：登记待发，由建链 / Hello / 心跳的
            // flush_pending_group_keys 补发（与 redistribute_group_keys 同一机制）。
            let mut pending = s
                .pending_group_keys
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            mark_pending_group_key(&mut pending, m, group_id);
        }
    }
    crate::network::transport::publish_group_state_v2(s, group_id, None).await;
}

/// 为群轮换出一把新群密钥，并只发给**当前成员表**里的剩余成员。
///
/// 这条路径由「移人」（`group_remove_member`）与「群主收到退群通知」
/// （`handle_group_member_left`）共用：两处各留一份换钥逻辑时，只修一条就会漏另一条，
/// 漏掉的那条路上旧密钥还能解开换钥后的群消息。
/// 调用方**必须先完成成员移除**：这里读到的 `group.members` 就是收新钥的人，
/// 离开者还在名单里的话等于把新钥也发给了他。
///
/// 既有的处置口径保持不变：写库失败仍留痕后继续更新内存并重发、读成员表失败仍留痕后
/// 按空名单继续（`group_remove_member` 不因此把整次移除判失败）。返回 `Err` 只用于让
/// 调用方补一条具名日志，`group_remove_member` 忽略它即与抽取前的外部可见行为一致。
pub(crate) async fn rotate_group_key_for_remaining(
    s: &AppState,
    group_id: &str,
) -> Result<(), String> {
    // 轮换群密钥：离开者失去解密能力
    let key = crypto::random_key();
    let mut rotate_error: Option<String> = None;
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = db::set_setting(&dbc, &format!("gk:{group_id}"), &STANDARD.encode(key)) {
            rotate_error = Some(e.to_string());
            crate::logging::log_write_failure(&s.logger, "set_setting", e);
        }
        s.group_keys
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(group_id.to_string(), key);
    }
    let remaining = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 同上加人那一处（只留痕）：折成空 ⇒ 移除之后**留在群里的成员**收不到这一次重发的密钥，
        // 而离开的人已经收到 `GroupMemberRemoved` / 已退出 ⇒ 两边都不动，只有日志能说明为什么。
        match db::get_group_checked(&dbc, group_id) {
            Ok(Some(g)) => g.members,
            Ok(None) => Vec::new(),
            Err(e) => {
                if crate::logging::log_throttled("gk_after_remove_read_failed", 300_000) {
                    s.logger.warn(
                        "group",
                        format!("code=GROUP_MEMBERS_AFTER_REMOVE_READ_FAILED group={group_id} 成员表读不出来 ⇒ 剩余成员没收到重发密钥：{e}"),
                    );
                }
                if rotate_error.is_none() {
                    rotate_error = Some(format!("读取剩余成员失败：{e}"));
                }
                Vec::new()
            }
        }
    };
    resend_group_key_to(s, group_id, &remaining, key).await;
    rotate_error.map_or(Ok(()), Err)
}

/// 加人入群：仅创建者。本地落成员后，用**当前**群密钥重发给全体成员（含新成员）。
///
/// ⚠️ 这里刻意**不轮换**群密钥：
/// - 加人没有前向保密收益——新成员本来就没有旧密钥，转不转旧消息他都解不开；
/// - `handle_group_key` 只接受**群主**分发的密钥（防止成员伪造密钥劫持群聊），
///   所以一旦轮换，新密钥就只存在于群主本机。群主一旦离线，其他成员永远拿不到，
///   整群消息都无法解密。不轮换则密钥始终是全体成员都持有的那一个，与群主是否在线无关。
/// - 轮换只在「移除成员」或群主收到退群通知时做（撤销离开者的解密能力）。
#[tauri::command(async)]
pub async fn group_add_member(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    device_id: String,
) -> Result<(), String> {
    let s = state.inner();
    let group = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_group(&dbc, &group_id).ok_or_else(|| {
            crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
        })?
    };
    if !group.is_manager(&s.device_id) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_ADD_MEMBER_OWNER_ONLY,
            "只有群主或管理员可以添加成员",
        ));
    }
    if group.members.contains(&device_id) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_MEMBER_ALREADY_IN,
            "该成员已在群中",
        ));
    }
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        if db::get_friend(&dbc, &device_id).is_none() {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_ADD_FRIEND_MEMBER_ONLY,
                "只能添加好友入群",
            ));
        }
    }
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::add_group_member(&dbc, &group_id, &device_id).map_err(|e| e.to_string())?;
    }
    let key = get_group_key(s, &group_id).await.ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::GROUP_KEY_MISSING, "群密钥缺失")
    })?;
    let current = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 同 `distribute_group_key` 那一处（只留痕）：折成空 ⇒ 这一次加人只给**新成员**发了密钥，
        // 现有成员的那一份刷新帧一条都没发出去。
        match db::get_group_checked(&dbc, &group_id) {
            Ok(Some(g)) => g.members,
            Ok(None) => Vec::new(),
            Err(e) => {
                if crate::logging::log_throttled("gk_after_add_read_failed", 300_000) {
                    s.logger.warn(
                        "group",
                        format!("code=GROUP_MEMBERS_AFTER_ADD_READ_FAILED group={group_id} 成员表读不出来 ⇒ 只给新成员发了密钥：{e}"),
                    );
                }
                Vec::new()
            }
        }
    };
    // 现有成员收到的是同一把密钥（幂等刷新），新成员借此首次拿到密钥
    resend_group_key_to(s, &group_id, &current, key).await;
    // 加人通知：此前完全缺失（见 group_member_added_text 的说明）。
    //
    // ⚠️ 必须走 `send_group_payload`（群密钥加密 + gossip + 每个成员的 outbox），
    // **不能**用 `insert_group_system_message` —— 那个只写本机，其他成员看不到，
    // 就失去了"通知全体"的意义。踢人/退群之所以用本地插入，是因为它们本来就有
    // 专用控制帧广播（GroupMemberRemoved / GroupMemberLeft）；而加人没有控制帧
    // （靠 GroupKey 重发携带新成员表），所以直接借用消息管道。
    let name = resolve_nickname(s, &device_id);
    let text = crate::network::transport::group_member_added_text(s, &name);
    send_group_payload(s, &group_id, "system", text, None, None, None, None).await?;
    let _ = s.app.emit("groups-updated", &group_id);
    Ok(())
}

/// 移人出群：仅创建者。轮换群密钥发给剩余成员，并向被移除者发 GroupMemberRemoved。
#[tauri::command(async)]
pub async fn group_remove_member(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    device_id: String,
) -> Result<(), String> {
    let s = state.inner();
    let group = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_group(&dbc, &group_id).ok_or_else(|| {
            crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
        })?
    };
    if !group.is_manager(&s.device_id) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_REMOVE_OWNER_ONLY,
            "只有群主或管理员可以移除成员",
        ));
    }
    if device_id == s.device_id {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_REMOVE_SELF,
            "不能移除自己",
        ));
    }
    // 管理员不能移除群主（群主是群的最终权威，撤群主走「转让」而非「移除」）。
    if device_id == group.creator {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_REMOVE_OWNER_FORBIDDEN,
            "不能移除群主",
        ));
    }
    if !group.members.contains(&device_id) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_MEMBER_NOT_IN,
            "该成员不在群中",
        ));
    }
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::remove_group_member(&dbc, &group_id, &device_id).map_err(|e| e.to_string())?;
        // 被移除者不再属于该群：清掉仍指向它的待补发群消息，避免重连时向群外成员投递。
        if let Err(e) = db::delete_group_outbox_for_peer_in_group(&dbc, &group_id, &device_id) {
            crate::logging::log_write_failure(
                &s.logger,
                "delete_group_outbox_for_peer_in_group",
                e,
            );
        }
    }
    // 轮换群密钥：被移除者失去解密能力。与群主收到退群通知共用同一条路径；
    // 失败时 helper 已留过具体日志，这里沿用原来的处置：不把整次移除判失败。
    let _ = rotate_group_key_for_remaining(s, &group_id).await;
    // 下面是 ② 通知其余成员要用的「移除之后」成员表：换钥重发由 helper 自己再读一次，
    // 这里沿用原代码的读法与处置（读失败只留痕、按空名单继续），不改变移人命令的行为。
    let remaining = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 同上加人那一处（只留痕）：折成空 ⇒ 移除之后**留在群里的成员**收不到这一次重发的密钥，
        // 而被移除的人已经收到 `GroupMemberRemoved` ⇒ 两边都不动，只有日志能说明为什么。
        match db::get_group_checked(&dbc, &group_id) {
            Ok(Some(g)) => g.members,
            Ok(None) => Vec::new(),
            Err(e) => {
                if crate::logging::log_throttled("gk_after_remove_read_failed", 300_000) {
                    s.logger.warn(
                        "group",
                        format!("code=GROUP_MEMBERS_AFTER_REMOVE_READ_FAILED group={group_id} 成员表读不出来 ⇒ 剩余成员没收到重发密钥：{e}"),
                    );
                }
                Vec::new()
            }
        }
    };
    let removed_msg = Message::GroupMemberRemoved {
        group_id: group_id.clone(),
        from: s.device_id.clone(),
        to: device_id.clone(),
    };
    // ① 通知**被移除者本人**清理本地群
    let _ = try_send(s, &device_id, &removed_msg).await;
    // ② **同时通知其余成员**：此前只发给被移除者，而接收端对 `to != 自己` 直接 return，
    //    两头都断 —— 表现为「群里其他人打开群，成员没变少、也没有任何提示」。
    //    现在其余成员收到后同步成员表 + 落一条群内系统消息。
    for m in &remaining {
        if m == &s.device_id || m == &device_id {
            continue;
        }
        let _ = try_send(s, m, &removed_msg).await;
    }
    // ③ 群主自己也要看到这条系统消息（别人靠 ② 各自插入）
    let name = resolve_nickname(s, &device_id);
    crate::network::transport::insert_group_system_message(
        s,
        &group_id,
        &crate::network::transport::group_member_removed_text(s, &name),
    );
    let _ = s.app.emit("groups-updated", &group_id);
    Ok(())
}

/// 转让群主：仅**当前**群主可发起，目标必须是群成员。
/// 本地更新创建者后广播 `GroupCreatorChanged` 给全体成员（含新群主本人）。
/// 用于群主更换设备/卸载前移交管理权，避免群永久失去改名/加人/踢人能力。
#[tauri::command(async)]
pub async fn transfer_group_creator(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    new_creator: String,
) -> Result<(), String> {
    let s = state.inner();
    let group = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_group(&dbc, &group_id).ok_or_else(|| {
            crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
        })?
    };
    if group.creator != s.device_id {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TRANSFER_OWNER_ONLY,
            "只有群创建者可以转让群主",
        ));
    }
    if new_creator == s.device_id {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TRANSFER_TO_SELF,
            "不能把群主转让给自己",
        ));
    }
    if !group.members.contains(&new_creator) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_TRANSFER_MEMBER_ONLY,
            "只能转让给群成员",
        ));
    }
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let tx = dbc.unchecked_transaction().map_err(|e| e.to_string())?;
        db::sign_group_transfer_v2(&tx, &group_id, &s.device_id, &s.identity, &new_creator)?;
        db::set_group_creator(&tx, &group_id, &new_creator).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }
    for m in &group.members {
        if m == &s.device_id {
            continue;
        }
        let msg = Message::GroupCreatorChanged {
            group_id: group_id.clone(),
            from: s.device_id.clone(),
            to: new_creator.clone(),
        };
        let _ = try_send(s, m, &msg).await;
    }
    crate::network::transport::publish_group_state_v2(s, &group_id, None).await;
    // 群内提示：其余成员各自在 `handle_group_creator_changed` 里插一条，发起方（原群主）
    // 走的是 `from == 自己 ⇒ 直接 return` 那条早退，所以必须在这里补上，否则只有发起方
    // 看不到这次转让 —— 与「踢人」的 ③ 是同一个坑。
    let name = resolve_nickname(s, &new_creator);
    crate::network::transport::insert_group_system_message(
        s,
        &group_id,
        &crate::network::transport::group_creator_changed_text(s, &name),
    );
    let _ = s.app.emit("groups-updated", &group_id);
    crate::network::transport::replay_pending_recalls_for_group(s, &group_id).await;
    Ok(())
}

/// 任命管理员：**仅群主**。目标须是群成员、非群主本人、未超上限（≤3）。
/// 不轮换密钥（无人被移除）；用当前密钥重发携带新管理员名单，成员端据群主帧权威更新。
#[tauri::command(async)]
pub async fn group_appoint_admin(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    device_id: String,
) -> Result<(), String> {
    let s = state.inner().clone();
    // 读群 + 校验 + 写管理员名单进阻塞池（INV-P34 / worker_bound_heavy_commands_do_not_grow）：
    // 等 DB 锁不该占住 tokio worker。返回 None = 已是管理员（幂等，跳过后续广播）。
    let gid = group_id.clone();
    let did = device_id.clone();
    let members = tokio::task::spawn_blocking({
        let s = s.clone();
        move || -> Result<Option<Vec<String>>, String> {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            let group = db::get_group(&dbc, &gid).ok_or_else(|| {
                crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
            })?;
            if group.creator != s.device_id {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_APPOINT_ADMIN_OWNER_ONLY,
                    "只有群主可以任命管理员",
                ));
            }
            if did == s.device_id {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_APPOINT_ADMIN_SELF,
                    "群主无需任命自己为管理员",
                ));
            }
            if !group.members.contains(&did) {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_APPOINT_ADMIN_NOT_MEMBER,
                    "只能任命群成员为管理员",
                ));
            }
            if group.admins.contains(&did) {
                return Ok(None); // 幂等：已是管理员
            }
            if group.admins.len() >= crate::state::MAX_GROUP_ADMINS {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_ADMIN_LIMIT,
                    "管理员最多 3 个",
                ));
            }
            db::add_group_admin(&dbc, &gid, &did).map_err(|e| e.to_string())?;
            Ok(Some(group.members))
        }
    })
    .await
    .map_err(|e| format!("任命管理员被线程池中断: {e}"))??;
    let Some(members) = members else {
        return Ok(());
    };
    let key = get_group_key(&s, &group_id).await.ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::GROUP_KEY_MISSING, "群密钥缺失")
    })?;
    // 重发当前密钥携带新管理员名单（resend 内部从库里读最新 admins）。
    resend_group_key_to(&s, &group_id, &members, key).await;
    let name = resolve_nickname(&s, &device_id);
    send_group_payload(
        &s,
        &group_id,
        "system",
        crate::network::transport::group_admin_appointed_text(&s, &name),
        None,
        None,
        None,
    None,
         )
    .await?;
    let _ = s.app.emit("groups-updated", &group_id);
    crate::network::transport::replay_pending_recalls_for_group(&s, &group_id).await;
    Ok(())
}

/// 撤销管理员：**仅群主**。目标须是现任管理员。不轮换密钥；重发携带新名单。
#[tauri::command(async)]
pub async fn group_remove_admin(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    device_id: String,
) -> Result<(), String> {
    let s = state.inner().clone();
    let gid = group_id.clone();
    let did = device_id.clone();
    let members = tokio::task::spawn_blocking({
        let s = s.clone();
        move || -> Result<Vec<String>, String> {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            let group = db::get_group(&dbc, &gid).ok_or_else(|| {
                crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
            })?;
            if group.creator != s.device_id {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_REMOVE_ADMIN_OWNER_ONLY,
                    "只有群主可以撤销管理员",
                ));
            }
            if !group.admins.contains(&did) {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_REMOVE_ADMIN_NOT_ADMIN,
                    "该成员不是管理员",
                ));
            }
            db::remove_group_admin(&dbc, &gid, &did).map_err(|e| e.to_string())?;
            Ok(group.members)
        }
    })
    .await
    .map_err(|e| format!("撤销管理员被线程池中断: {e}"))??;
    let key = get_group_key(&s, &group_id).await.ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::GROUP_KEY_MISSING, "群密钥缺失")
    })?;
    resend_group_key_to(&s, &group_id, &members, key).await;
    let name = resolve_nickname(&s, &device_id);
    send_group_payload(
        &s,
        &group_id,
        "system",
        crate::network::transport::group_admin_removed_text(&s, &name),
        None,
        None,
        None,
    None,
         )
    .await?;
    let _ = s.app.emit("groups-updated", &group_id);
    Ok(())
}

/// 退出群聊：群主须先转让（否则该群会永久失去管理权）。
/// 退群后清理本地群记录 / 会话 / 群密钥，并广播 `GroupMemberLeft` 让其余成员更新成员表。
/// 复用与「被移出群」同一套本地清理路径（`db::delete_group`）。
#[tauri::command(async)]
pub async fn leave_group(state: State<'_, Arc<AppState>>, group_id: String) -> Result<(), String> {
    let s = state.inner();
    let group = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_group(&dbc, &group_id).ok_or_else(|| {
            crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
        })?
    };
    if group.creator == s.device_id {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_OWNER_LEAVE_TRANSFER_FIRST,
            "群主退群前请先转让群主",
        ));
    }
    // 先通知其余成员（本地记录删除前取成员表）；对方离线时消息会丢失，
    // 但成员表也会随后续群消息（Gossip group_members / GroupKey）自愈。
    for m in &group.members {
        if m == &s.device_id {
            continue;
        }
        let msg = Message::GroupMemberLeft {
            group_id: group_id.clone(),
            from: s.device_id.clone(),
        };
        let _ = try_send(s, m, &msg).await;
    }
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::delete_group(&dbc, &group_id).map_err(|e| e.to_string())?;
        let _ = dbc.execute(
            "DELETE FROM settings WHERE key = ?1",
            rusqlite::params![format!("gk:{group_id}")],
        );
    }
    s.group_keys
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&group_id);
    let _ = s.app.emit("groups-updated", &group_id);
    Ok(())
}

/// 界面上那颗低调的「从群里最全的那个人补一趟」按钮。
///
/// 返回的是裁决短码（`started` / `already_running` / `no_source` / `no_group`），
/// **不是**搬了多少条 —— 搬运是后台那一趟的事，进度照旧走 `group-history-progress`。
/// 命令自己不等结果：等结果就等于把"点了没反应"变成"点了卡住"（这条需求的最后半句是"别让用户感觉到卡顿"）。
#[tauri::command(async)]
pub async fn sync_group_history_now(
    state: State<'_, Arc<AppState>>,
    group_id: String,
) -> Result<String, String> {
    Ok(
        crate::network::group_history::request_manual_sync(state.inner(), &group_id)
            .await
            .as_str()
            .to_string(),
    )
}

/// 任务中心「停止同步」：协作式取消（当前页处理完就停，已拉到的部分保留）。
///
/// 返回短码 `requested` / `not_running` / `no_group`，与手动同步同一套"前端只认短码"的契约。
/// 终态由后台那一趟通过 `group-history-progress` 的 `cancelled` 相位发出 —— 命令自己不等。
#[tauri::command(async)]
pub async fn cancel_group_history(
    state: State<'_, Arc<AppState>>,
    group_id: String,
) -> Result<String, String> {
    Ok(
        crate::network::group_history::request_cancel(state.inner(), &group_id)
            .as_str()
            .to_string(),
    )
}
