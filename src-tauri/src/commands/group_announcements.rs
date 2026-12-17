// 职责边界：
// - 群公告查询（list_active_group_announcements）
// - ActiveAnnouncement 结构体与墓碑折叠逻辑

/// 当前生效的群公告（每群一条）：会话列表 📢 标记的数据源。
///
/// 前端不能从 `chat.messages` 折叠 —— 那是 ~4 个会话的 LRU 缓存，列表要覆盖**全部**群。
/// 这里一条 SQL 捞出全部公告与墓碑，按到达序折叠出每群当前生效的一条
/// （墓碑按 `ann_id == 公告的 msg_id` 命中，与 `ChatWindow.vue` 的折叠规则一致）。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveAnnouncement {
    pub group_id: String,
    /// 当前生效公告的 msg_id（= 删除时的 ann_id）。
    pub msg_id: String,
    pub text: String,
}

#[tauri::command(async)]
pub async fn list_active_group_announcements(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<ActiveAnnouncement>, String> {
    let s = state.inner().clone();
    // 整段进阻塞池：这是一次**跨全部会话的公告扫描**（不是点查），群聊历史一长就是几百行，
    // 而它挂在会话打开那条刷新链上 ⇒ 留在 worker 上等于让公告扫描排队别的命令。
    tokio::task::spawn_blocking(move || -> Result<Vec<ActiveAnnouncement>, String> {
        use std::collections::{HashMap, HashSet};
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = dbc
            .prepare(
                "SELECT conv_id, msg_id, seq, content FROM messages \
             WHERE kind IN ('announcement', 'announcement_delete') AND conv_id LIKE 'group:%' \
             ORDER BY seq ASC, msg_id ASC",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        // 按到达序处理：每群保留最后一条公告（= (seq, msg_id) 最大），墓碑进集合。
        let mut best: HashMap<String, (i64, String, String)> = HashMap::new();
        let mut tombstones: HashSet<(String, String)> = HashSet::new();
        for row in rows.flatten() {
            let (conv_id, msg_id, seq, content) = row;
            let group_id = conv_id.trim_start_matches("group:").to_string();
            if let Ok(p) = serde_json::from_str::<crate::protocol::AnnouncementPayload>(&content) {
                best.insert(group_id.clone(), (seq, msg_id, p.text));
            } else if let Ok(p) =
                serde_json::from_str::<crate::protocol::AnnouncementDeletePayload>(&content)
            {
                tombstones.insert((group_id, p.ann_id));
            }
        }
        let mut out: Vec<ActiveAnnouncement> = Vec::new();
        for (group_id, (_seq, msg_id, text)) in best {
            if tombstones.contains(&(group_id.clone(), msg_id.clone())) {
                continue;
            }
            out.push(ActiveAnnouncement {
                group_id,
                msg_id,
                text,
            });
        }
        Ok(out)
    })
    .await
    .map_err(|e| format!("群公告扫描被线程池中断: {e}"))?
}

/// 公告长度上限：与群名（40）同档量级 —— 公告是置顶横幅里的一段短文本，
/// 不是长文（长文该发消息）。同时也是对广播体积的限制。
const MAX_ANNOUNCEMENT_LEN: usize = 500;

/// 置顶 / 取消置顶一条群消息。
///
/// 权限：任意群成员（可逆、低风险）。与「仅群主可改名」那类不可逆操作不同 ——
/// 置顶错了再取消即可，不必引入管理员角色。
#[tauri::command(async)]
pub async fn pin_group_message(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    target: String,
    pinned: bool,
) -> Result<MessageRecord, String> {
    if target.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_REPLY_TARGET_MISSING,
            "缺少目标消息",
        ));
    }
    let payload = crate::protocol::PinPayload {
        target: target.clone(),
        pinned,
    };
    let content = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    // ⚠️ **必须把事件记录返回给前端**（与 `send_group_reaction` 同口径）。
    // 置顶在界面上的呈现是 `foldPinned(该会话全部消息)` 折叠出来的 ——
    // 事件不进前端 store，折叠就看不到它，界面要等重进会话重新拉全量才刷新。
    // 此前这里返回 `()`，前端拿到了也无从 enqueue。
    send_group_payload(state.inner(), &group_id, "pin", content, None, None, None, None).await
}

/// 撤回一条群消息。两档授权（2026-10-28 负责人拍板，见 `docs/adr/0023`）：
///
/// · **作者**：自己的消息，5 分钟窗口内，kind 在 `RECALLABLE_KINDS` 里 —— 今天的行为，没变；
/// · **群主**：群里**任何人**的**任意一条可撤行**（分母与作者档同一份），**不看时间窗**。
///
/// 群主身份只认**本机库里**那份 `groups.creator` —— 发帧人自报不作数（接收侧同理，
/// 见 `protocol::recall_receive_allowed`）。没有中心权威就没有中心授权：这条特权之所以
/// 成立，是因为每台设备都用自己的那份记录独立裁决，改不动别人的。
/// 「这次撤回用哪一档授权」的**唯一**判据（纯函数，可单测）。
///
/// 抽出来是因为这一格此前只有源码文本断言（"文件里写着 `if is_creator {`"）：那是形状，
/// 不是行为。读 `groups.creator` 再选档这条链上，真正会出事的只有这一步 ——
/// 选错一档就是"群主特权失效"或"人人可撤"（2026-10-29 审计 TST-07 点名的那两格之一）。
pub(crate) fn recall_authority_for(is_local_creator: bool) -> crate::protocol::RecallAuthority {
    if is_local_creator {
        crate::protocol::RecallAuthority::GroupCreator
    } else {
        crate::protocol::RecallAuthority::Author
    }
}

#[tauri::command(async)]
pub async fn recall_group_message(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    target: String,
) -> Result<(), String> {
    let s = state.inner();
    let conv_id = format!("group:{group_id}");
    let (authority, author) = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let Some(msg) = db::get_message_record(&dbc, &target) else {
            return Err(crate::error_codes::coded(
                crate::error_codes::MSG_NOT_FOUND,
                "消息不存在",
            ));
        };
        let is_manager = db::get_group(&dbc, &group_id)
            .map(|g| g.is_manager(&s.device_id))
            .unwrap_or(false);
        let authority = recall_authority_for(is_manager);
        // 作者 / 群归属 / 类型分母 / 时限四件事由 protocol 的唯一裁决函数给出；
        // 时间窗**只在发送端强制**（接收端无法验证对方的时钟）。
        crate::protocol::recall_verdict(
            &msg.sender_id,
            &s.device_id,
            &msg.kind,
            &msg.conv_id,
            &conv_id,
            msg.ts,
            db::now_ms(),
            authority,
        )?;
        if db::is_recalled(&dbc, &target) {
            return Ok(()); // 幂等：已撤回过就直接成功
        }
        (authority, msg.sender_id.clone())
    };
    // 受众提示**排在发帧成功之后**（见下面那次 `?` 之后）：先弹"哪些人那侧可能不会消失"
    // 而帧其实没发出去，是拿一句真话去盖一个假前提。
    // 附件：撤回前先把传输停掉（与单聊同一份实现；文本族是空操作）。
    crate::commands::cancel_transfer_for_recalled_message(
        s,
        &target,
        crate::commands::CancelNotify::Peers,
    )
    .await;
    let payload = crate::protocol::RecallPayload {
        target: target.clone(),
    };
    let content = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    // 先发事件（走与普通消息同一条可靠管道），成功后再物化本地 ——
    // 顺序反了会出现「本地显示已撤回、但对端根本没收到」。
    send_group_payload(s, &group_id, crate::protocol::KIND_RECALL, content, None, None, None, None)
        .await?;
    // 群主替别人撤回 ⇒ 帧已经出去了，这时才说"哪些人那侧可能不会消失"（协议零改动，老端按旧规则丢弃）。
    if authority == crate::protocol::RecallAuthority::GroupCreator && author != s.device_id {
        emit_creator_recall_audience(s, &group_id, &conv_id);
    }
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let seq = db::get_clock(&dbc, &conv_id);
        // B1-F6：墓碑 + 物化 + 会话预览一笔事务（原先前两笔各 `.ok()` ⇒ 可永久分裂）。
        db::apply_recall(&dbc, &conv_id, &target, &s.device_id, seq)
            .map_err(|e| format!("撤回写入本机数据库失败（未生效，可重试）：{e}"))?;
    }
    let _ = s.app.emit("message-recalled", &target);
    Ok(())
}

/// 群主撤回的**受众提示**（只解释、不门控）。
///
/// 锁序照 `commands/window.rs` 里那份现成写法：**先在位图锁里算完并释放**，再解析昵称 ——
/// `resolve_nickname` 自己去锁 peers 表，锁里问它迟早撞死锁。
fn emit_creator_recall_audience(s: &Arc<AppState>, group_id: &str, conv_id: &str) {
    let members = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // §4.0bq B 档最后一处（受众提示）：读失败原先折成"这个群没人"⇒ 提示算不出来且零痕迹。
        // 可见行为不变（提示只是解释，不是结果），改的是**这一跳从此查得到**。
        match db::get_group_checked(&dbc, group_id) {
            Ok(Some(g)) => g.members,
            Ok(None) => Vec::new(),
            Err(e) => {
                if crate::logging::log_throttled("recall_audience_group_read_failed", 300_000) {
                    s.logger.warn(
                        "group",
                        format!("code=GROUP_READ_FAILED 群主代撤回的受众提示算不出来 group={group_id}：{e}"),
                    );
                }
                Vec::new()
            }
        }
    };
    let (missing_ids, unknown) = {
        let features = s
            .peer_content_features
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::protocol::creator_recall_audience(
            |id| features.get(id).copied(),
            &members,
            &s.device_id,
        )
    };
    let names: Vec<String> = missing_ids
        .iter()
        .map(|id| crate::network::transport::resolve_nickname(s, id))
        .collect();
    let hint = crate::protocol::creator_recall_hint(&names, unknown);
    if hint.is_empty() {
        return;
    }
    // `let _ =`：提示送不出去不该影响已经发出去的撤回（它只是解释，不是结果）。
    let _ = s.app.emit(
        "content-audience",
        serde_json::json!({ "conv_id": conv_id, "msg_id": "", "hint": hint }),
    );
}

/// 表情回应：对某条群消息添加/取消一个表情。
///
/// 它是一条**静默事件**（`kind = "reaction"`）：走与普通群消息完全相同的可靠管道
/// （E2EE + outbox + GroupAck + 幂等去重 + 离线补发），但接收端不计未读、不改预览、
/// 不弹通知 —— 否则「回个表情」会和发一条消息一样吵闹，正是这个功能要消除的噪音。
#[tauri::command(async)]
pub async fn send_group_reaction(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    target: String,
    emoji: String,
    add: bool,
) -> Result<MessageRecord, String> {
    if target.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_REPLY_TARGET_MISSING,
            "回应缺少目标消息",
        ));
    }
    // 只接受本应用已知的表情 token 形态（`[名字]`），避免把任意字符串当表情写进库里、
    // 也避免超长内容进入广播。
    if !crate::protocol::is_valid_emoji_token(&emoji) {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_REACTION_UNKNOWN,
            "不认识的表情",
        ));
    }
    let payload = crate::protocol::ReactionPayload { target, emoji, add };
    let content = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    send_group_payload(state.inner(), &group_id, "reaction", content, None, None, None, None).await
}

#[tauri::command(async)]
pub async fn send_group_file(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    path: String,
    scope: Option<String>,
    todo_id: Option<String>,
    msg_id: Option<String>,
) -> Result<String, String> {
    send_group_file_impl(state, group_id, path, scope, todo_id, msg_id, false).await
}

pub(crate) async fn send_group_file_impl(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    path: String,
    scope: Option<String>,
    todo_id: Option<String>,
    msg_id: Option<String>,
    sticker: bool,
) -> Result<String, String> {
    let s = state.inner();
    // `msg_id` 给了 ⇒ 这是"转发一条已有群文件消息"：路径必须归那条消息（SEC-01 同一判据）。
    // 不给 ⇒ 用户自己挑的文件（对话框授权）或待办图片（本机生成的落盘文件）。
    if let Some(msg_id) = msg_id.as_deref() {
        let requested = std::fs::canonicalize(&path).map_err(|e| e.to_string())?;
        if let Some(code) = owned_payload_rejection(s, msg_id, &requested) {
            s.logger.warn(
                "file",
                format!("code={code} 拒绝群转发 file={path} msg={msg_id} group={group_id}"),
            );
            return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_FORWARD_FILE_NOT_OWNED,
            "这个文件不属于这条消息，已拒绝转发",
        ));
        }
    }
    // `scope == "todo"` 表示这是待办描述图片：复用群文件传输管线把字节投递给全员，
    // 但不进聊天时间线、不弹气泡（见下方气泡块的条件跳过）。缺省为普通群文件。
    let scope = scope.unwrap_or_else(|| "chat".to_string());
    let todo_id = todo_id.unwrap_or_default();

    // 文件校验：存在 + 普通文件；size/name 取自本地 metadata，不进入协议
    let original = std::path::PathBuf::from(&path);
    let meta = std::fs::metadata(&original).map_err(|e| {
        crate::error_codes::coded(
            crate::error_codes::FILE_NOT_FOUND,
            format!("文件不存在或不可读：{e}"),
        )
    })?;
    if !meta.is_file() {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_FILE_ONLY_PLAIN,
            "只能发送普通文件",
        ));
    }
    let name = file::derive_file_name(&path);
    // 与单聊同一条口径（用户 2026-12-09）：群文件/待办图片/转发也都先落到 `sent`，
    // 原件被删后发送方仍能打开；后续的 sha / 台账 / 投递一律用这份副本。
    let staged = stage_outgoing_file(s, &path, sticker).await?;
    let p = staged.path.clone();
    let path = p.to_string_lossy().to_string();
    let size = staged.size;
    // 文件级 SHA-256：256KB 分块流式计算放阻塞线程池（不整读内存、不卡 async runtime）
    let p_sha = p.clone();
    let sha256 = tokio::task::spawn_blocking(move || file::sha256_file_hex(&p_sha))
        .await
        .map_err(|e| e.to_string())??;

    // 发起者必须是群成员（本地群存在）
    let members: Vec<String> = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let group = db::get_group(&dbc, &group_id).ok_or_else(|| {
            crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
        })?;
        if !group.members.contains(&s.device_id) {
            return Err(crate::error_codes::coded(
                crate::error_codes::GROUP_SELF_NOT_MEMBER,
                "你不是该群成员",
            ));
        }
        // 成员快照：创建时当前群成员（不含自己），作为 recipient 集合
        group
            .members
            .into_iter()
            .filter(|m| m != &s.device_id)
            .collect()
    };
    if members.is_empty() {
        // 待办描述图片：群里只有自己时**没有要投递的人**，但这不是错误 —— 本机的字节已经
        // 在原路径上，把内容登记进 content store（缩略图按 sha256 找回）就够了。
        // 普通群文件维持报错（用户发文件本来就是为了给别人）。
        if scope == "todo" {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            let _ = crate::content::store::record_local(
                &dbc,
                &sha256,
                &s.device_id,
                Some(&group_id),
                &name,
                size,
                crate::content::model::Direction::Send,
                &path,
                db::now_ms(),
            );
            // 待办图片没有消息行可挂，但副本仍归这条待办所有（原件删了也要能看）。
            staged.keep();
            return Ok(Uuid::new_v4().to_string());
        }
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_NO_OTHER_MEMBERS,
            "群内没有其他成员",
        ));
    }

    let transfer_id = Uuid::new_v4().to_string();

    // 事务：group_files + 全部 recipient 行一次写入，避免半完成状态
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let gf = GroupFile {
            transfer_id: transfer_id.clone(),
            group_id: group_id.clone(),
            sender_id: s.device_id.clone(),
            name: name.clone(),
            size,
            sha256: sha256.clone(),
            status: "pending".to_string(),
            created_at: db::now_ms(),
            scope: scope.clone(),
            todo_id: todo_id.clone(),
        };
        let tx = dbc.unchecked_transaction().map_err(|e| e.to_string())?;
        db::insert_group_file(&tx, &gf).map_err(|e| e.to_string())?;
        db::set_group_file_sticker(&tx, &transfer_id, sticker).map_err(|e| e.to_string())?;
        for m in &members {
            db::insert_group_file_recipient(&tx, &transfer_id, m).map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        // 待办图片：发送方把自己也登记为内容种子（peer_id = 自己 + **原文件路径**），
        // 这样本机按 sha256 就能解析到原文件渲染缩略图（与接收方口径一致），
        // `read_content_preview` 也据此放行“自己的内容”。仅 todo —— 不改动普通群文件既有行为。
        if scope == "todo" {
            let _ = crate::content::store::record_local(
                &dbc,
                &sha256,
                &s.device_id,
                Some(&group_id),
                &name,
                size,
                crate::content::model::Direction::Send,
                &path,
                db::now_ms(),
            );
        }
    }

    // 群密钥获取与 file_key 封装先于运行态写入：任何失败都不残留内存状态
    let group_key = get_group_key(s, &group_id)
        .await
        .ok_or_else(|| {
            crate::error_codes::coded(crate::error_codes::GROUP_KEY_MISSING, "群密钥缺失")
        })?;

    // 随机 file session key：一个 transfer 只生成一次（CSPRNG，仅内存）
    let file_key = crypto::random_key();
    let sealed_file_key =
        STANDARD.encode(crypto::seal_symmetric(&group_key, &file_key).ok_or("封装文件密钥失败")?);
    s.group_file_keys
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(
            transfer_id.clone(),
            crate::state::GroupFileKey::new(file_key),
        );
    // 密封 file_key 持久化（群密钥封装，非明文）：重启后离线 pending
    // 群文件的投递仍能恢复 file_key（群密钥 gk:% 本身保留）
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = db::set_setting(&dbc, &format!("gfk:{transfer_id}"), &sealed_file_key) {
            crate::logging::log_write_failure(&s.logger, "set_setting", e);
        }
    }

    // 发送者本地气泡先落库：无论成员当前是否在线，用户看到的都是「发送中/待投递」，
    // 而不是一个报错后又偷偷排队的隐藏任务。
    // 图片文件保持 kind="image"，预览摘要为 [图片]，其余走 kind="file"。
    // `scope == "todo"` 时跳过：待办图片是任务的一部分，不该在聊天时间线里另起一条文件消息。
    if scope != "todo" {
        let subtype = file::classify_file_subtype(&name);
        let kind = if subtype == "image" { "image" } else { "file" };
        let content = {
            let mut c = serde_json::json!({ "name": name, "path": path, "size": size, "sha256": sha256, "subtype": subtype, "sticker": sticker });
            if kind == "image" {
                file::attach_image_size(&mut c, std::path::Path::new(&path));
            }
            c.to_string()
        };
        let conv_id = format!("group:{group_id}");
        let seq = {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            db::next_clock(&dbc, &conv_id).unwrap_or(1)
        };
        let rec = MessageRecord {
            fail_code: None,
            id: 0,
            msg_id: format!("gfile-{transfer_id}"),
            conv_id,
            sender_id: s.device_id.clone(),
            receiver_id: group_id.clone(),
            kind: kind.to_string(),
            content,
            ts: db::now_ms(),
            seq,
            status: "sending".to_string(),
            mention_targets: None,
            local_id: None,
        };
        {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            // 落库 + 会话投影 **同一事务**（F4）。
            // 落库失败必须留痕（审计 2026-10-16）：公告卡片没落库而日志无痕 ⇒ 用户只看见"发不出去/没公告"。
            let preview = if sticker {
                "[表情]".to_string()
            } else if kind == "image" {
                "[图片]".to_string()
            } else {
                format!("[群文件] {name}")
            };
            // INV-EXCEPTION: INV-P36 — 这里折成空群名是安全的：下游 `db/conversations.rs` 对
            // `kind=='group'` 先从 `groups` 表查真名，UPDATE 分支再用 `CASE WHEN` 保住原会话名
            // ⇒ 这一次折叠写不坏会话行（逐行复读确认，理由登记在 `docs/protocol-invariants.md`）。
            let group_name = db::get_group(&dbc, &group_id)
                .map(|g| g.name)
                .unwrap_or_default();
            let projection = db::ConversationProjection::Touch {
                kind: "group",
                name: group_name,
                avatar: None,
                preview,
                unread_inc: 0,
            };
            if let Err(e) = db::persist_message_and_project(&dbc, &rec, &projection) {
                s.logger.error(
                    "group",
                    format!("群公告卡片落库失败 msg={}：{e}", rec.msg_id),
                );
            }
            if let Err(e) = db::upsert_transfer(
                &dbc,
                &transfer_id,
                &group_id,
                &name,
                size,
                "send",
                "active",
                Some(p.to_string_lossy().as_ref()),
                0.0,
            ) {
                crate::logging::log_write_failure(&s.logger, "upsert_transfer", e);
            }
        }
        let _ = s.app.emit("message-received", &crate::state::DeliveredMessageEvent { record: &rec, delivery: crate::state::MESSAGE_DELIVERY_LIVE, origin_ts: None });
    }

    // 可达成员：有 TCP link 且能拿到有效 X25519；读库失败按本轮不可达处理并留痕。
    let mut reachable: Vec<String> = Vec::new();
    for m in &members {
        let has_key = match resolve_effective_x25519(s, m) {
            Ok(key) => key.is_some(),
            Err(e) => {
                if crate::logging::log_throttled("group_file_key_read_failed", 60_000) {
                    s.logger.warn(
                        "group",
                        format!("code=GROUP_FILE_KEY_READ_FAILED group={group_id} member={m} err={e}"),
                    );
                }
                false
            }
        };
        if s.has_link(m).await && has_key {
            reachable.push(m.clone());
        }
    }

    // 进度条分母快照：发送那一刻在线的成员（用户口径见 `AppState::group_file_online_targets`）。
    // 冻结在这里的理由：离线成员之后上线补发时**不得**回退进度条（用户明确要求），
    // 动态算分母会让他一上线就把进度条往回拉。
    {
        let mut snap = s
            .group_file_online_targets
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        snap.insert(transfer_id.clone(), reachable.iter().cloned().collect());
    }

    // 逐可达成员发送 Offer
    for m in &reachable {
        let msg = Message::GroupFileOffer {
            transfer_id: transfer_id.clone(),
            group_id: group_id.clone(),
            sender_id: s.device_id.clone(),
            name: name.clone(),
            size,
            sha256: sha256.clone(),
            sealed_file_key: sealed_file_key.clone(),
            scope: scope.clone(),
            todo_id: todo_id.clone(),
            attempt: None,
            sticker,
        };
        // 这里**不写 `sending`**：投递任务可能还在并发闸（`group_file_permits`）后面排队，
        // 提前写 sending 会让 10 分钟的 stale-sending 清扫器把排队成员当卡死重投
        // ⇒ 同一 (transfer, recipient) 出现两个任务。状态由 dispatch 拿到许可后自己写。
        let _ = try_send(s, m, &msg).await;
    }

    // 逐可达成员并行投递（每个 recipient 独立任务：Offer → Chunk → Done）。
    // 单个 recipient 失败只标它 failed，不阻塞其他；离线成员保持 pending，
    // 由上线事件（flush_pending_group_files）自动投递。
    let s2 = s.clone();
    let tid = transfer_id.clone();
    let gid = group_id.clone();
    let src = p.clone();
    for m in &reachable {
        let s3 = s2.clone();
        let tid3 = tid.clone();
        let gid3 = gid.clone();
        let src3 = src.clone();
        let m3 = m.clone();
        tokio::spawn(async move {
            if let Err(e) =
                dispatch_group_file_to_peer(&s3, &tid3, &gid3, &m3, src3.to_string_lossy().as_ref())
                    .await
            {
                // 错误出口必须落一个**终态**（理由见 `GroupFileSendErr` 的注释）。
                // 原先这里按错误**文案**猜 cancelled / failed，且把"没链路"这类可重试的也判成 failed；
                // 现在与补发路径共用同一个裁决（`group_file_status_after_fail`）⇒ 一条判据一个家。
                let status = group_file_status_after_fail(&e);
                let dbc = s3.db.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(next) = status {
                    // 错误出口必须落终态；这一步再失败不能让成员永远停在 sending，
                    // 但投递任务已经结束，只能记日志留给清扫器/补发路径处理。
                    if let Err(e) =
                        db::update_group_file_recipient(&dbc, &tid3, &m3, next, 0.0)
                    {
                        s3.logger.warn(
                            "group_file",
                            format!(
                                "code=GFILE_DISPATCH_TERMINAL_FAILED transfer={tid3} recipient={m3} status={next} err={e}"
                            ),
                        );
                    }
                }
                app_handle_log(
                    &s3,
                    &format!(
                        "group-file dispatch {tid3} -> {m3} failed: {} 终态={:?}",
                        group_file_send_err_reason(&e),
                        status
                    ),
                );
            }
        });
    }

    // 群文件台账/气泡/投递都已建立 ⇒ 副本归这条消息所有，不再由 Drop 回收。
    staged.keep();
    Ok(transfer_id)
}

/// 发送一张**待办描述图片**：复用群文件传输管线把字节投递给全体群成员，
/// 但 `scope="todo"` ⇒ 不进聊天时间线、不弹气泡、不改会话预览（见 `send_group_file`）。
///
/// 真实字节落盘到本机下载目录并经 content store 按 `sha256` 登记；待办载荷只带图片**元数据**
/// （`TodoImage{id=sha256, name, size, sha256, subtype}`），渲染时按 `sha256` 解析本地路径，
/// 缺失则成员上线后自动补取。这样既全端同步、又不让描述图片污染聊天流。
#[tauri::command(async)]
pub async fn send_todo_image(
    state: State<'_, Arc<AppState>>,
    group_id: String,
    todo_id: String,
    path: String,
) -> Result<String, String> {
    send_group_file(
        state,
        group_id,
        path,
        Some("todo".to_string()),
        Some(todo_id),
        // 待办图片是本机生成的落盘文件，不是转发 —— 无消息可认领。
        None,
    )
    .await
}
