// 职责边界：
// - 共享目录设置（list_shares / set_share）
// ---------------- 共享目录 ----------------

/// 共享目录的**拒绝与失败**要留痕：`code=SHARE_REJECTED action=… reason=…`。
///
/// 一个码 + action/reason（同族多格共用一个码），与前几族同口径。
/// 这两个命令此前 0 个 `code=` —— 用户点「共享目录」打不开或下载不了时，日志里一个字都没有。
fn reject_share(s: &AppState, action: &str, reason: &str, msg: &str) -> String {
    s.logger.warn(
        "share",
        format!("code=SHARE_REJECTED action={action} reason={reason}"),
    );
    msg.to_string()
}

#[tauri::command(async)]
pub async fn set_share_dir(
    state: State<'_, Arc<AppState>>,
    window: tauri::WebviewWindow,
    path: String,
) -> Result<(), String> {
    if !PathBuf::from(&path).is_dir() {
        return Err(crate::error_codes::coded(
            crate::error_codes::SHARE_DIR_MISSING,
            "目录不存在",
        ));
    }
    let s = state.inner().clone();
    // 落库（含 macOS 安全作用域书签）与那份内存值都在持锁/文件段里 ⇒ 进阻塞池（审计 R-18）。
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            // 路径 +（macOS）安全作用域书签一起落库：沙盒里书签是重启后唯一还带权限的来源。
            // 书签建不出来不能让这个动作失败（未沙盒构建会失败，而那时路径本来就能用）。
            crate::user_dirs::store(&dbc, crate::user_dirs::SHARE, &path)?;
        }
        *s.share_dir.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
        Ok(())
    })
    .await
    .map_err(|e| format!("共享目录写入被线程池中断: {e}"))??;
    // 目录是"解析后的路径"，不是 `Settings` 里的值 ⇒ patch 不带值，接收方定向重拉一次。
    // 广播留在 await 之后：它不该占着 db 锁做。
    state.notify_settings_changed(&["shareDir"], Some(window.label()), json!({}));
    Ok(())
}

#[tauri::command(async)]
pub fn get_share_dir(state: State<'_, Arc<AppState>>) -> Option<String> {
    state
        .inner()
        .share_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// 文件接收目录（接收的文件/图片落盘于此，可改、可在资源管理器打开）。
#[tauri::command(async)]
pub fn get_downloads_dir(state: State<'_, Arc<AppState>>) -> String {
    state
        .inner()
        .downloads_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .to_string_lossy()
        .to_string()
}

/// 修改文件接收目录：校验目录存在后持久化，后续新接收的文件落到新目录。
#[tauri::command(async)]
pub async fn set_downloads_dir(
    state: State<'_, Arc<AppState>>,
    window: tauri::WebviewWindow,
    path: String,
) -> Result<(), String> {
    let p = PathBuf::from(&path);
    if !p.is_dir() {
        return Err(crate::error_codes::coded(
            crate::error_codes::SHARE_DIR_MISSING,
            "目录不存在",
        ));
    }
    let s = state.inner().clone();
    // 旧目录要在**换掉之前**取出来（换完就只剩新值了）：它是 `files_present` 白名单的
    // 一部分 —— 改过接收目录之后，旧目录里仍在的文件还必须能被认出来。
    // ⚠️ 先取这里、再进 spawn_blocking 里取 db 锁：两把锁不许嵌套（`db` 是全局热锁，
    // 持有期间做任何别的事都是在给自己排长队）。
    let old_dir = {
        let cur = s.downloads_dir.lock().unwrap_or_else(|e| e.into_inner());
        cur.to_string_lossy().to_string()
    };
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            let history = crate::user_dirs::parse_history(crate::db::get_setting(
                &dbc,
                crate::user_dirs::RECEIVE_HISTORY_KEY,
            ));
            let next = crate::user_dirs::push_recent(
                history,
                Some(&old_dir),
                crate::user_dirs::RECEIVE_HISTORY_MAX,
            );
            match serde_json::to_string(&next) {
                Ok(json) => {
                    if let Err(e) =
                        crate::db::set_setting(&dbc, crate::user_dirs::RECEIVE_HISTORY_KEY, &json)
                    {
                        // 记不上只是"旧目录的文件以后会被判不在"，不该阻断换目录本身。
                        s.logger
                            .warn("files", format!("接收目录历史写不进去: {e}"));
                    }
                }
                Err(e) => s
                    .logger
                    .warn("files", format!("接收目录历史序列化失败: {e}")),
            }
            // 与共享目录同一套处理：接收目录也是"用户自选的目录"，沙盒里同样需要书签
            crate::user_dirs::store(&dbc, crate::user_dirs::RECEIVE, &path)?;
        }
        *s.downloads_dir.lock().unwrap_or_else(|e| e.into_inner()) = p;
        Ok(())
    })
    .await
    .map_err(|e| format!("接收目录写入被线程池中断: {e}"))??;
    state.notify_settings_changed(&["downloadsDir"], Some(window.label()), json!({}));
    Ok(())
}

/// 在系统资源管理器中打开文件接收目录。
///
/// 打开动作走 [`crate::open_path::open_dir_native`] 这唯一门面：macOS 的沙盒
/// **禁止 fork** `/usr/bin/open`，旧实现在那条路上点了没反应又不留日志（FUNC-01）。
/// 失败统一记 `code=OPEN_DIR_FAILED`，前端拿到的仍是可显示的字符串。
#[tauri::command(async)]
pub async fn open_downloads_dir(state: State<'_, Arc<AppState>>) -> Result<(), String> {
    let s = state.inner().clone();
    // `create_dir_all` + 打开文件管理器都是文件系统/进程活（审计 R-18）。
    let res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let p = s
            .downloads_dir
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        std::fs::create_dir_all(&p)
            .map_err(|e| format!("code=OPEN_DIR_CREATE_FAILED：{e}"))?;
        crate::open_path::open_dir_native(&p)
    })
    .await
    .map_err(|e| {
        crate::error_codes::coded(
            crate::error_codes::SHARE_DIR_READ_FAILED,
            format!("打开接收目录被线程池中断: {e}"),
        )
    })?;
    if let Err(e) = &res {
        state
            .inner()
            .logger
            .error("share", format!("code=OPEN_DIR_FAILED：{e}"));
    }
    res
}

/// 共享目录树的读取结果（`request_share_tree`）。
///
/// `truncated` 表示还有下一页；前端按 `offset` 继续加载，不能把半页读成完整目录。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareTreeView {
    pub entries: Vec<ShareEntry>,
    pub truncated: bool,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
}

#[tauri::command(async)]
pub async fn request_share_tree(
    state: State<'_, Arc<AppState>>,
    friend_id: String,
    path: Option<String>,
    offset: Option<u64>,
) -> Result<ShareTreeView, String> {
    let requested_path = path.unwrap_or_default();
    let requested_offset = offset.unwrap_or_default();
    let s = state.inner();
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        if db::get_friend(&dbc, &friend_id).is_none() {
            return Err(crate::error_codes::coded(
                crate::error_codes::SHARE_NOT_FRIEND,
                reject_share(s, "tree", "not_friend", "对方不是好友"),
            ));
        }
    }
    let request_id = Uuid::new_v4().to_string();
    let (tx, rx) = tokio::sync::oneshot::channel();
    s.pending_share_tree
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(request_id.clone(), tx);

    let msg = Message::ShareTreeRequest {
        request_id: request_id.clone(),
        from: s.device_id.clone(),
        to: friend_id.clone(),
        path: Some(requested_path.clone()),
        offset: Some(requested_offset),
    };
    // 有直连就精确发；没有直连则借**一跳中继**（邻居需与目标有直连）。
    // 这是「即使在桥接状态下，共享目录也要能用」的入口（真机 2026-09-14 全 Windows 局域网）。
    if s.has_link(&friend_id).await {
        if let Err(e) = try_send(s, &friend_id, &msg).await {
            s.pending_share_tree
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id);
            return Err(crate::error_codes::coded_if_uncoded(
                crate::error_codes::SHARE_SEND_FAILED,
                e,
            ));
        }
    } else {
        // 邻居接住数在这里**故意不用**：下面自己等 `rx`（10s 超时），
        // "对端真的回了目录树"比"邻居接住了请求帧"是更强的证据。
        let _ = crate::network::transport::relay_send_to_neighbors(s, &friend_id, &msg).await;
    }

    match tokio::time::timeout(Duration::from_secs(10), rx).await {
        Ok(Ok((entries, truncated, response_path, response_offset))) => Ok(ShareTreeView {
            entries,
            truncated,
            path: response_path,
            offset: response_offset,
        }),
        _ => {
            s.pending_share_tree
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id);
            Err(crate::error_codes::coded(
                crate::error_codes::SHARE_TIMEOUT,
                reject_share(s, "tree", "timeout", "获取共享目录超时"),
            ))
        }
    }
}

#[tauri::command(async)]
pub async fn download_shared_file(
    state: State<'_, Arc<AppState>>,
    friend_id: String,
    remote_path: String,
    // 批量下载（整目录）时置 true：不逐文件插"你正在下载…"系统消息，
    // 否则下一个 100 个文件的目录会刷 100 条系统消息（用户 2026-11-18）。
    silent: Option<bool>,
) -> Result<String, String> {
    let s = state.inner();
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        if db::get_friend(&dbc, &friend_id).is_none() {
            return Err(crate::error_codes::coded(
                crate::error_codes::SHARE_NOT_FRIEND,
                reject_share(s, "download", "not_friend", "对方不是好友"),
            ));
        }
    }
    let transfer_id = Uuid::new_v4().to_string();
    let msg = Message::ShareFileRequest {
        transfer_id: transfer_id.clone(),
        from: s.device_id.clone(),
        path: remote_path.clone(),
        to: Some(friend_id.clone()),
    };
    if s.has_link(&friend_id).await {
        try_send(s, &friend_id, &msg).await?;
    } else if crate::network::transport::relay_send_to_neighbors(s, &friend_id, &msg).await == 0 {
        // 下载是**发完就返回**的（真正的完成由对端推流驱动），所以"没有任何邻居接住"
        // 是这条路径唯一的失败证据。旧实现连这个都不看 ⇒ 命令返回 Ok、界面留下
        // 一条"你正在下载"的系统消息，而请求从未离开本机（2026-09-23 审计 A1）。
        return Err(crate::error_codes::coded(
            crate::error_codes::SHARE_NO_ROUTE,
            reject_share(
                s,
                "download",
                "no_route",
                "无法联系对方：没有可达的中继邻居",
            ),
        ));
    }
    if silent.unwrap_or(false) {
        return Ok(transfer_id);
    }
    // 本地提示：你正在下载好友的文件（聊天信息内简约系统消息）
    let file_name = std::path::Path::new(&remote_path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| remote_path.clone());
    let friend_name = resolve_nickname(s, &friend_id);
    insert_system_message(
        s,
        &friend_id,
        &format!("你正在下载「{friend_name}」的文件「{file_name}」"),
    );
    Ok(transfer_id)
}

/// 插入一条本地系统消息到指定会话并推送给前端（共享下载提示、身份密钥变更告警等本地事件用）。
/// 取 `&AppState`（而非 `&Arc<AppState>`）以便网络层 `upsert_peer` 等只持有 `&AppState`
/// 的调用点复用；调用方传 `&Arc<AppState>` 时由 deref 自动转换。
pub fn insert_system_message(state: &AppState, conv_id: &str, text: &str) {
    insert_system_message_with_id(state, conv_id, &format!("sys-{}", Uuid::new_v4()), text);
}

/// 同 [`insert_system_message`]，但消息身份（`msg_id`）由调用方给定。
///
/// 给「同一事件在各端各自本地生成」的系统提示用（例如群主变更）：群历史同步按 `msg_id`
/// 幂等（`db::insert_message_if_new` / `apply_group_history_page`），随机 `sys-<uuid>` 会让
/// 各端副本被当成不同历史互相搬运；稳定的事件 id 才能让同一事件的多份本地副本合并成一条。
/// 已存在同一 `msg_id`（本地已插过或历史同步先到）时不再重复推 `message-received`。
pub fn insert_system_message_with_id(state: &AppState, conv_id: &str, msg_id: &str, text: &str) {
    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let rec = crate::state::MessageRecord {
        fail_code: None,
        id: 0,
        msg_id: msg_id.to_string(),
        conv_id: conv_id.to_string(),
        sender_id: state.device_id.clone(),
        receiver_id: state.device_id.clone(),
        kind: "system".to_string(),
        content: text.to_string(),
        ts: db::now_ms(),
        seq: db::next_clock(&dbc, conv_id).unwrap_or(1),
        status: "sent".to_string(),
        mention_targets: None,
        local_id: None,
    };
    // 落库失败必须留痕（审计 2026-10-16）：下面那次 emit 照样发出去 ⇒ 界面闪一下卡片、
    // 重开就没了，而这种形状在日志里原本一字不记。
    let inserted = match db::insert_message_if_new(&dbc, &rec) {
        Ok(inserted) => inserted,
        Err(e) => {
            state.logger.error(
                "chat",
                format!("系统消息落库失败 msg={}：{e}", rec.msg_id),
            );
            true
        }
    };
    drop(dbc);
    if !inserted {
        return;
    }
    let _ = state.app.emit("message-received", &crate::state::DeliveredMessageEvent { record: &rec, delivery: crate::state::MESSAGE_DELIVERY_LIVE, origin_ts: None });
}
