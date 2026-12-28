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
        let mut msg = Message::GroupKey {
            grant: None,
            group_id: group_id.clone(),
            from: s.device_id.clone(),
            to: m.clone(),
            key: STANDARD.encode(&sealed),
            group_name: group_name.clone(),
            members: members.clone(),
            admins: admins.clone(),
            clock,
        };
        let sent = crate::network::transport::sign_current_group_key(s, &mut msg, &key)
            && try_send(s, m, &msg).await.is_ok();
        if sent {
            // 无回执帧：成功入队后留一次心跳复送兜底（见 pending_keys.rs）。
            remember_unconfirmed_group_key(s, m, &group_id);
        } else {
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

/// 保护级别的线上取值（纯映射，三态）：
/// - 已接受签名状态 + 当前实际保护能力完整（[`db::group_v2_active`]）⇒ `"v2"`；
/// - 从未接受签名状态的真 legacy 群（[`db::group_v2_authority`] 为 false）⇒ `"legacy"`；
/// - 有已接受签名状态的治理权威、但当前保护能力不完整（缺当前群钥、缺对端自证、
///   名册/群名/epoch 不一致等，[`db::group_v2_active`] 为 false）⇒ `"unknown"`。
///
/// 只有"整群确认 v2 且本机真的持有当前群钥"才报 `"v2"`：缺当前群钥绝不报 v2。
/// 读库/解析/校验失败不能经过这个映射——调用方必须让 `Err` 原样向上，前端据此显示
/// 「保护级别未知」，不把损坏状态说成 legacy 或 v2。
pub(crate) fn group_protection_level_label(v2_authority: bool, v2_active: bool) -> &'static str {
    if v2_authority && v2_active {
        "v2"
    } else if v2_authority {
        "unknown"
    } else {
        "legacy"
    }
}

/// `get_group_protection_level` 的阻塞体：不依赖 `AppState`，可直接用真实库验证三态
/// （active → v2、authority 但未 active → unknown、无签名状态 → legacy；读错带码向上）。
pub(crate) fn group_protection_level_blocking(
    conn: &rusqlite::Connection,
    group_id: &str,
    me: &str,
    me_ed25519: &str,
) -> Result<String, String> {
    let v2_authority = db::group_v2_authority(conn, group_id, me, me_ed25519).map_err(|e| {
        crate::error_codes::coded(
            crate::error_codes::GROUP_PROTECTION_LEVEL_READ_FAILED,
            format!("群保护级别读取失败：{e}"),
        )
    })?;
    let v2_active = db::group_v2_active(conn, group_id, me, me_ed25519).map_err(|e| {
        crate::error_codes::coded(
            crate::error_codes::GROUP_PROTECTION_LEVEL_READ_FAILED,
            format!("群保护级别读取失败：{e}"),
        )
    })?;
    Ok(group_protection_level_label(v2_authority, v2_active).to_string())
}

/// 只读当前群的保护级别：`"v2"` = 新版保护，`"legacy"` = 真旧版保护，
/// `"unknown"` = 已有签名治理权威但当前保护能力不完整（缺当前群钥/缺自证/名册漂移等）。
///
/// 供成员面板显示一个不阻塞任何操作的小徽标（不参与发送、管理或换钥门控）。
/// 判定复用 [`db::group_v2_authority`] 与 [`db::group_v2_active`]：签名状态、名册、
/// 群钥 epoch、当前群钥与全员自证有任何不吻合都不报 `"v2"`——没有签名状态才是
/// `"legacy"`，有签名权威但保护不完整是 `"unknown"`；读库/状态损坏则返回 `Err`，
/// 由前端显示「未知」。
#[tauri::command(async)]
pub async fn get_group_protection_level(
    state: State<'_, Arc<AppState>>,
    group_id: String,
) -> Result<String, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        group_protection_level_blocking(
            &dbc,
            &group_id,
            &s.device_id,
            &s.identity.ed25519_public_b64(),
        )
    })
    .await
    .map_err(|e| {
        crate::error_codes::coded(
            crate::error_codes::GROUP_PROTECTION_LEVEL_READ_FAILED,
            format!("群保护级别读取被线程池中断: {e}"),
        )
    })?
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

/// 持锁复核 v2 群治理授权（改名 / 加人 / 移人）：只要已接受签名 `gsv2` 状态存在
/// （[`db::group_v2_authority`]，管理权威），就只允许签名状态里的 `creator` 本人，
/// 管理员只是数据；返回 `Ok(false)` 仅表示从未接受签名状态的真 legacy 群，由调用方
/// 继续走既有 `is_manager` 判定。严格读取——读库/解析/验签失败直接 `Err`（fail closed），
/// 不得折成 legacy 放行。
///
/// 管理权威**不**依赖实际保护能力：缺当前群钥、缺对端自证、名册/群名/epoch 漂移都不
/// 回退 legacy，避免旧管理员/旧通道借保护能力不完整扩权。`current_creator` 必须是调用方
/// 在持有 DB 锁后重读到的 `groups.creator`，不能拿初读的旧值；调用者必须同时是签名状态
/// 的 `creator` 与持锁重读的本地 `creator`（避免本地行漂移把管理权交给签名权威之外的人）。
pub(crate) fn signed_state_blocks_non_owner(
    conn: &rusqlite::Connection,
    group_id: &str,
    me: &str,
    me_ed25519: &str,
    current_creator: &str,
) -> Result<bool, String> {
    let signed_owner = db::group_v2_authority_state(conn, group_id, me, me_ed25519)
        .map_err(|e| format!("群状态读取失败：{e}"))?
        .map(|(owner, _)| owner);
    let v2_authority = signed_owner.is_some();
    let local_is_creator =
        me == current_creator && signed_owner.as_deref().map_or(true, |owner| owner == me);
    Ok(!db::signed_group_change_allowed(v2_authority, local_is_creator))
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
    let group = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 初读之后可能已经接受了 v2 状态或发生了转让：持锁重读群行再判一次权限，
        // 不能拿初始 creator 放行（管理员在 v2 群只是数据，不再能改名）。
        let current = db::get_group_checked(&dbc, &group_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| {
                crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
            })?;
        if signed_state_blocks_non_owner(
            &dbc,
            &group_id,
            &s.device_id,
            &s.identity.ed25519_public_b64(),
            &current.creator,
        )? {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_RENAME_OWNER_ONLY,
                "已启用群主签名管理，只有群主可以修改群名称",
            ));
        }
        db::rename_group(&dbc, &group_id, &name).map_err(|e| e.to_string())?;
        current
    };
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
pub(crate) async fn resend_group_key_to(s: &AppState, group_id: &str, members: &[String], key: [u8; 32]) {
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
        let mut msg = Message::GroupKey {
            grant: None,
            group_id: group_id.to_string(),
            from: s.device_id.clone(),
            to: m.clone(),
            key: STANDARD.encode(&sealed),
            group_name: group_name.clone(),
            members: members.to_vec(),
            admins: admins.clone(),
            clock,
        };
        let sent = crate::network::transport::sign_current_group_key(s, &mut msg, &key)
            && try_send(s, m, &msg).await.is_ok();
        if sent {
            // 无回执帧：成功入队后留一次心跳复送兜底（见 pending_keys.rs）。
            remember_unconfirmed_group_key(s, m, group_id);
        } else {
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

/// 在成员移除事务中重封群文件并轮换群钥。提交后才能发布或更新内存。
pub(crate) fn rotate_group_key_for_remaining(
    tx: &rusqlite::Transaction<'_>,
    group_id: &str,
) -> rusqlite::Result<(Vec<String>, [u8; 32])> {
    let group = db::get_group_checked(tx, group_id)?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    let key = crypto::random_key();
    db::install_group_key_in_tx(tx, group_id, &STANDARD.encode(key))?;
    Ok((group.members, key))
}

/// 移人事务的原子写集：清掉指向被移除者的待发群消息 → 移出成员表 → 轮换群钥 →
/// 在同一事务内登记 `gsv2-left-pending:{peer}`。任一步失败都随事务回滚，不能留下
/// 「成员已移除/已换钥，但移除通知没有 durable intent」的状态（提交后崩溃会留下幽灵群）。
/// 提交后才发布新签名状态并定向补发；发送 helper 对已登记的 pending 幂等。
pub(crate) fn remove_member_and_mark_removal_pending_in_tx(
    tx: &rusqlite::Transaction<'_>,
    group_id: &str,
    device_id: &str,
) -> Result<(Vec<String>, [u8; 32]), String> {
    db::delete_group_outbox_for_peer_in_tx(tx, group_id, device_id).map_err(|e| e.to_string())?;
    db::remove_group_member(tx, group_id, device_id).map_err(|e| e.to_string())?;
    let rotated = rotate_group_key_for_remaining(tx, group_id).map_err(|e| e.to_string())?;
    db::mark_pending_removal_state(tx, device_id, group_id)?;
    Ok(rotated)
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
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 初读之后可能已经接受了 v2 状态或发生了转让：持锁重读群行并严格读签名状态后
        // 再判权、再写本地成员表（v2 群管理员只是数据，不得再拉人）。
        let current = db::get_group_checked(&dbc, &group_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| {
                crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
            })?;
        if signed_state_blocks_non_owner(
            &dbc,
            &group_id,
            &s.device_id,
            &s.identity.ed25519_public_b64(),
            &current.creator,
        )? {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_ADD_MEMBER_OWNER_ONLY,
                "已启用群主签名管理，只有群主可以添加成员",
            ));
        }
        if current.members.contains(&device_id) {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_MEMBER_ALREADY_IN,
                "该成员已在群中",
            ));
        }
        if db::get_friend(&dbc, &device_id).is_none() {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_ADD_FRIEND_MEMBER_ONLY,
                "只能添加好友入群",
            ));
        }
        db::invite_group_member(&dbc, &group_id, &device_id, &s.device_id).map_err(|e| e.to_string())?;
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
    let (remaining, key) = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let tx = dbc.unchecked_transaction().map_err(|e| e.to_string())?;
        let current = db::get_group_checked(&tx, &group_id).map_err(|e| e.to_string())?
            .ok_or_else(|| crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在"))?;
        // 与改名/加人同一口径：v2 状态已接受后只有群主能移人；初读的 creator 可能过期，
        // 必须在同一事务里重读群行并严格读签名状态，拒绝要早于任何删除/换钥/广播。
        if signed_state_blocks_non_owner(
            &tx,
            &group_id,
            &s.device_id,
            &s.identity.ed25519_public_b64(),
            &current.creator,
        )? {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_REMOVE_OWNER_ONLY,
                "已启用群主签名管理，只有群主可以移除成员",
            ));
        }
        if !current.is_manager(&s.device_id) || current.creator == device_id || !current.members.contains(&device_id) {
            return Err(crate::error_codes::coded(crate::error_codes::GROUP_REMOVE_OWNER_ONLY, "群成员或权限已变化"));
        }
        // 成员移除、换钥、`gsv2-left-pending:{peer}` 必须在同一事务里提交：提交后到定向
        // 补发之间崩溃时，Hello 重投仍能从持久化 pending 找到该群并补发移除状态。
        let (remaining, key) =
            remove_member_and_mark_removal_pending_in_tx(&tx, &group_id, &device_id)?;
        tx.commit().map_err(|e| e.to_string())?;
        s.group_keys.lock().unwrap_or_else(|e| e.into_inner()).insert(group_id.clone(), key);
        (remaining, key)
    };
    resend_group_key_to(s, &group_id, &remaining, key).await;
    // `resend_group_key_to` 末尾已调用 `publish_group_state_v2`：新签名状态已落库并只扇出给
    // 剩余成员。被移除者不在名册里，收不到那份状态；把同一份已提交封套（不含他的密钥封装）
    // 定向补给他，让他按 §6.5 删除本地群而不是留下幽灵群。投递失败会持久化待发，等 Hello 重投。
    // 注意：本调用前若崩溃，事务内已登记的 pending 会让 Hello 重试先补齐发布再定向补发。
    crate::network::transport::publish_group_state_v2_to_removed_peer(s, &group_id, &device_id).await;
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
    crate::network::transport::stop_departed_peer_files(s, &group_id, &device_id);
    let name = resolve_nickname(s, &device_id);
    if let Some(notice_id) = crate::network::transport::departure_notice_id(s, &group_id, &device_id) {
        crate::network::transport::insert_group_system_message_with_id(
            s,
            &group_id,
            &notice_id,
            &crate::network::transport::group_member_removed_text(s, &name),
        );
    }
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
    let owner_notice_version = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let tx = dbc.unchecked_transaction().map_err(|e| e.to_string())?;
        // 持锁重读当前群行并按签名状态复核：v2 群主转让必须由签名状态里的 creator 且当前
        // 身份公钥仍等于其自证；身份已换的旧群主不得借设备 id 字符串继续转让。
        let current = db::get_group_checked(&tx, &group_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| {
                crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
            })?;
        if signed_state_blocks_non_owner(
            &tx,
            &group_id,
            &s.device_id,
            &s.identity.ed25519_public_b64(),
            &current.creator,
        )? {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_TRANSFER_OWNER_ONLY,
                "已启用群主签名管理，只有签名身份匹配的群主可以转让群主",
            ));
        }
        db::sign_group_transfer_v2(&tx, &group_id, &s.device_id, &s.identity, &new_creator)?;
        db::set_group_creator(&tx, &group_id, &new_creator).map_err(|e| e.to_string())?;
        // 本次签发的转让状态版本 = 群主变更事件的稳定身份（legacy 群没有签名状态 ⇒ None）。
        // 与接收方各自按同一版本生成确定性消息 id，历史同步按 msg_id 去重。
        let version = db::get_group_state_v2(&tx, &group_id)
            .map_err(|e| e.to_string())?
            .map(|env| env.state.state_version);
        tx.commit().map_err(|e| e.to_string())?;
        version
    };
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
    // 群内提示：其余成员各自在 `handle_group_creator_changed` / 签名状态接收路径里插一条，
    // 发起方（原群主）不会收到自己发出的 GroupStateV2，所以必须在这里补上，否则只有发起方
    // 看不到这次转让 —— 与「踢人」的 ③ 是同一个坑。
    // 有签名状态时用「群 + 转让版本 + 新群主」的确定性消息 id（与接收方同一把钥匙），
    // 历史同步按 msg_id 去重；legacy 群没有版本可依，保留既有随机 id 行为。
    match owner_notice_version {
        Some(version) => crate::network::transport::insert_group_owner_changed_notice(
            s,
            &group_id,
            version,
            &new_creator,
        ),
        None => {
            let name = resolve_nickname(s, &new_creator);
            crate::network::transport::insert_group_system_message(
                s,
                &group_id,
                &crate::network::transport::group_creator_changed_text(s, &name),
            );
        }
    }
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
            // v2 签名治理下只有「签名状态里的 creator 且当前身份公钥仍等于其自证」的群主
            // 才能任命管理员；身份已换的旧群主（设备 id 没变、密钥已换）fail closed。
            if signed_state_blocks_non_owner(
                &dbc,
                &gid,
                &s.device_id,
                &s.identity.ed25519_public_b64(),
                &group.creator,
            )? {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_APPOINT_ADMIN_OWNER_ONLY,
                    "已启用群主签名管理，只有签名身份匹配的群主可以任命管理员",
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
            if signed_state_blocks_non_owner(
                &dbc,
                &gid,
                &s.device_id,
                &s.identity.ed25519_public_b64(),
                &group.creator,
            )? {
                return Err(crate::error_codes::coded(
                    crate::error_codes::GROUP_REMOVE_ADMIN_OWNER_ONLY,
                    "已启用群主签名管理，只有签名身份匹配的群主可以撤销管理员",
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
///
/// 已接受签名 v2 状态时，在删除本地群**之前**生成并持久化退群者本人签名的原始证明
/// （`gsv2-leave-self:{group}`）：绑定群 id、设备 id、当前邀请批次、已接受状态版本与
/// 随机 event_id。删除本地群/休眠后重启时仍能凭这份原始证明在重连/心跳触发的
/// `handle_group_key → still_left` 路径重发给群主，离线退群也能被帮助收口。真 legacy 群
/// 没有签名状态 ⇒ 仍发旧的 GroupMemberLeft（无 proof，旧客户端兼容）。
#[tauri::command(async)]
pub async fn leave_group(state: State<'_, Arc<AppState>>, group_id: String) -> Result<(), String> {
    let s = state.inner();
    // 先提交退出记录再通知；网络不可用时，本机退出仍立即生效。
    let (group, leave_proof, files) = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let group = db::get_group_checked(&dbc, &group_id).map_err(|e| e.to_string())?.ok_or_else(|| {
            crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
        })?;
        if group.creator == s.device_id {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_OWNER_LEAVE_TRANSFER_FIRST,
                "群主退群前请先转让群主",
            ));
        }
        // 先写原始证明，再删本地群（delete_group 不清 `gsv2-leave-self`）：两步之间崩溃时
        // 证明仍在，重新退群会覆盖为新 event_id；删除之后证明随退出意图一起保留供重发。
        let leave_proof = match db::build_self_leave_proof(&dbc, &group_id, &s.device_id, &s.identity) {
            Ok(Some(proof)) => {
                db::remember_group_leave_self_proof(&dbc, &group_id, &proof).map_err(|e| e.to_string())?;
                s.logger.info(
                    "group",
                    format!(
                        "code=GROUP_LEAVE_PROOF_PERSISTED group={group_id} event={} state_version={} invitation={}",
                        proof.event_id, proof.state_version, proof.invitation_number
                    ),
                );
                Some(proof)
            }
            Ok(None) => {
                // 真 legacy 群 / 尚未接受签名状态：旧的无证明退群通道仍可用；清掉可能
                // 残留的旧证明，避免它被当作本次退出意图重发。
                if let Err(e) = db::clear_group_leave_self_proof(&dbc, &group_id) {
                    crate::logging::log_write_failure(&s.logger, "clear_group_leave_self_proof", e);
                }
                None
            }
            Err(e) => {
                // 本地身份与已接受状态的自证不一致等：本地退出仍立即生效，但不写一份
                // 注定验不过的证明；v2 权威的接收端会 fail closed（拒绝无证明通知）。
                s.logger.warn(
                    "group",
                    format!("code=GROUP_LEAVE_PROOF_UNAVAILABLE group={group_id} err={e}"),
                );
                if let Err(e) = db::clear_group_leave_self_proof(&dbc, &group_id) {
                    crate::logging::log_write_failure(&s.logger, "clear_group_leave_self_proof", e);
                }
                None
            }
        };
        if leave_proof.is_some() {
            let relay_peers: Vec<String> = group
                .members
                .iter()
                .filter(|member| member.as_str() != s.device_id.as_str())
                .cloned()
                .collect();
            db::remember_group_leave_relay_peers(&dbc, &group_id, &relay_peers)
                .map_err(|e| e.to_string())?;
        }
        let files = db::list_group_files(&dbc, &group_id).map_err(|e| e.to_string())?;
        db::delete_group(&dbc, &group_id).map_err(|e| e.to_string())?;
        s.group_keys.lock().unwrap_or_else(|e| e.into_inner()).remove(&group_id);
        (group, leave_proof, files)
    };
    crate::network::transport::stop_revoked_group_files(s, &files, &s.device_id);
    for m in &group.members {
        if m != &s.device_id {
            let msg = Message::GroupMemberLeft {
                group_id: group_id.clone(),
                from: s.device_id.clone(),
                proof: leave_proof.clone(),
            };
            let _ = try_send(s, m, &msg).await;
        }
    }
    let _ = s.app.emit("groups-updated", &group_id);
    Ok(())
}

/// 只授权下次同一群主、群名、群钥匹配的旧版重邀。
#[tauri::command(async)]
pub async fn decide_legacy_reinvite(
    state: State<'_, Arc<AppState>>, group_id: String, token: String, accept: bool,
) -> Result<(), String> {
    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if token.len() != 64 || !token.bytes().all(|b| b.is_ascii_hexdigit()) ||
        (db::departed_owner(&dbc, &group_id).map_err(|e| e.to_string())?.is_none() && db::get_group_checked(&dbc, &group_id).map_err(|e| e.to_string())?.is_none()) {
        return Err("expired group invitation".into());
    }
    let decision = if accept { token } else { format!("deny:{token}") };
    db::set_setting(&dbc, &format!("gk-allow:{group_id}"), &decision).map_err(|e| e.to_string())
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
