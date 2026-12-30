// 职责边界：
// - 一对一聊天（send_message、会话查询、已读）
// - 消息删除、合并转发
// ⚠️ **撤回与重发不在这里**（2026-09-25 删掉了 `recall_message` / `resend_message` /
// `cancel_send` —— 前端一次都没调过）：撤回只有群聊版（`group_announcements.rs`），
// 界面上的「重发」是 `chat.send` 重发一条**新消息**。
// 重做「按原 msg_id 重投」前必读 docs/protocol-invariants.md §6 那两条事故规则。
// ---------------- 单聊（Gossip + E2EE） ----------------

/// 撤回一条自己发的 1:1 消息（仅原作者；5 分钟窗口只在发送端强制）。
///
/// 复用公开的 `send_message(..., "recall")` 走完整的 E2EE / outbox / 幂等管道；
/// 事件先入可靠队列，成功后再物化本地 —— 顺序反了会出现「本地已撤回、对端没收到」。
/// 取消一条**还在补发队列里**的消息（用户按「取消发送」）。
///
/// 与文件的取消分开两套是刻意的：文件那条停的是"正在写的字节"
/// （`cancel_file_transfer` + `FileCancel` 帧），消息这条停的是"还没送出去的队列行"
/// （删 outbox + 状态写 cancelled）。
/// 两者唯一的共同点是**都要真执行**：只改界面状态而不删队列行，下一轮 flush 照样把它发出去。
///
/// 边界（都返回可读的错误，不静默降级）：
///  · 只能取消**自己发的**、且属于该会话的消息；
///  · 自聊不支持（本机自己，没有"送达"这回事）；
///  · 文件/图片走传输那条通道（撤回/取消都改不到正在跑的字节）；
///  · 群消息：判据是**台账里还有 pending 行**。已 delivered 的成员不受影响；
///    取消剩余成员后消息落 `partial_cancelled`，迟到 Ack 只记台账、不改消息状态。
/// 取消结果（2026-10-25）。前端不再靠短码猜计数；`remaining` 是取消后仍未送达的人数。
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MessageCancelResult {
    pub outcome: String,
    pub delivered: i64,
    pub remaining: i64,
    /// 取消前是否可能已经写出（1:1 看状态；群一入队就可能被 flush，恒为 true）。
    pub was_written: bool,
}

/// 群取消结论 → 界面口径（纯映射）。
///
/// 单独一家的理由（brooks-review 2026-10-25）：这段七个分支住在命令体里时，
/// `cancel_message` 膨胀到 150 行，而它真正的工作只有"校验 → 调 DB → emit"三件。
/// 映射是**唯一**决定界面说哪句话的地方，抽出来后可以单独读、也便于将来加结论。
fn group_cancel_result(out: db::GroupMessageCancelOutcome) -> MessageCancelResult {
    match out {
        db::GroupMessageCancelOutcome::Cancelled { delivered, cancelled } => MessageCancelResult {
            outcome: "cancelled".to_string(),
            delivered,
            remaining: cancelled,
            was_written: true,
        },
        db::GroupMessageCancelOutcome::PartiallyCancelled { delivered, cancelled } => {
            MessageCancelResult {
                outcome: "partial_cancelled".to_string(),
                delivered,
                remaining: cancelled,
                was_written: true,
            }
        }
        db::GroupMessageCancelOutcome::AlreadyCancelled { delivered, cancelled } => {
            MessageCancelResult {
                outcome: "already_cancelled".to_string(),
                delivered,
                remaining: cancelled,
                was_written: true,
            }
        }
        db::GroupMessageCancelOutcome::AlreadyDelivered {
            delivered,
            remaining,
        } => MessageCancelResult {
            outcome: "already_delivered".to_string(),
            delivered,
            remaining,
            was_written: true,
        },
        db::GroupMessageCancelOutcome::AlreadyFailed => MessageCancelResult {
            outcome: "already_failed".to_string(),
            delivered: 0,
            remaining: 0,
            was_written: true,
        },
        db::GroupMessageCancelOutcome::Rejected => MessageCancelResult {
            outcome: "rejected".to_string(),
            delivered: 0,
            remaining: 0,
            was_written: true,
        },
        db::GroupMessageCancelOutcome::NotFound => MessageCancelResult {
            outcome: "not_found".to_string(),
            delivered: 0,
            remaining: 0,
            was_written: false,
        },
    }
}

#[tauri::command(async)]
pub async fn cancel_message(
    state: State<'_, Arc<AppState>>,
    conv_id: String,
    msg_id: String,
) -> Result<MessageCancelResult, String> {
    let s = state.inner().clone();
    if conv_id == s.device_id {
        return Err(crate::error_codes::coded(
            crate::error_codes::CANCEL_SELF_CHAT_UNSUPPORTED,
            "自聊消息不支持取消",
        ));
    }
    // SQLite 读写在阻塞池（INV-P34）：这里持锁做几笔写，占住 tokio worker 会拖慢开窗。
    let s_db = s.clone();
    let msg_id_db = msg_id.clone();
    let conv_id_db = conv_id.clone();
    let out = tokio::task::spawn_blocking(move || -> Result<MessageCancelResult, String> {
        let dbc = s_db.db.lock().unwrap_or_else(|e| e.into_inner());
        let Some(msg) = db::get_message_record(&dbc, &msg_id_db) else {
            return Ok(MessageCancelResult {
                outcome: "not_found".to_string(),
                delivered: 0,
                remaining: 0,
                was_written: false,
            });
        };
        if msg.sender_id != s_db.device_id {
            return Err(crate::error_codes::coded(
            crate::error_codes::CANCEL_NOT_OWN_MESSAGE,
            "只能取消自己发送的消息",
        ));
        }
        if msg.conv_id != conv_id_db {
            return Err(crate::error_codes::coded(
                crate::error_codes::MSG_NOT_IN_CONV,
                "消息不属于该会话",
            ));
        }
        if msg.kind == "file" || msg.kind == "image" {
            return Err(crate::error_codes::coded(
            crate::error_codes::CANCEL_FILE_USE_TRANSFER,
            "文件/图片请用「取消发送」的传输通道",
        ));
        }
        if msg.conv_id.starts_with("group:") {
            let out = db::cancel_queued_group_message(&dbc, &msg_id_db).map_err(|e| e.to_string())?;
            return Ok(group_cancel_result(out));
        }
        let was_written = msg.status != "sending";
        let outcome = db::cancel_queued_message(&dbc, &msg_id_db).map_err(|e| e.to_string())?;
        Ok(match outcome {
            db::MessageCancelOutcome::Cancelled => MessageCancelResult {
                outcome: "cancelled".to_string(),
                delivered: 0,
                remaining: 1,
                was_written,
            },
            db::MessageCancelOutcome::AlreadyDelivered => MessageCancelResult {
                outcome: "already_delivered".to_string(),
                delivered: 1,
                remaining: 0,
                was_written,
            },
            db::MessageCancelOutcome::NotFound => MessageCancelResult {
                outcome: "not_found".to_string(),
                delivered: 0,
                remaining: 0,
                was_written,
            },
        })
    })
    .await
    .map_err(|e| format!("取消消息被线程池中断: {e}"))??;

    let is_group = conv_id.starts_with("group:");
    match out.outcome.as_str() {
        "cancelled" | "partial_cancelled" => {
            // 事件带结论（审计第 4 项）：这个分支里库里刚被写成 `out.outcome`
            //（cancelled / partial_cancelled 二选一），前端直接盖到所有缓存会话，
            // 没在看的会话不再等下次打开才更新。
            let _ = s.app.emit(
                "message-status-changed",
                &crate::state::MessageStatusChanged {
                    msg_id: msg_id.clone(),
                    status: Some(out.outcome.clone()),
                },
            );
            if is_group {
                let group_id = conv_id.trim_start_matches("group:");
                let _ = s.app.emit(
                    "group-delivery-changed",
                    &serde_json::json!({ "group_id": group_id, "msg_id": msg_id }),
                );
                s.logger.info(
                    "task",
                    format!(
                        "code=GROUP_CANCEL msg_id={msg_id} group_id={group_id} \
                         outcome={} delivered={} remaining={}",
                        out.outcome, out.delivered, out.remaining
                    ),
                );
            }
        }
        _ => {}
    }
    // **1:1 的结局也要有码**（审计 B1-F1）：群侧从 v1 起就有 `GROUP_CANCEL`，而 1:1 的三种
    // 结局一条日志都不落 —— 用户报「我明明点了取消、对方还是收到了」时，能区分
    // 「竞态（already_delivered）」「没点到（not_found）」「真取消了（cancelled）」的
    // 只有这一行（`diagnostics` 导出包读的就是日志）。取消是用户动作、频率低，
    // 每次一行不会造成洪峰。
    if !is_group {
        s.logger.info(
            "task",
            format!(
                "code=DM_CANCEL msg_id={msg_id} outcome={} was_written={} delivered={} remaining={}",
                out.outcome, out.was_written, out.delivered, out.remaining
            ),
        );
    }
    Ok(out)
}

#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GroupDeliverySummaryView {
    pub msg_id: String,
    pub delivered: i64,
    pub pending: i64,
    pub cancelled: i64,
    pub failed: i64,
}

/// 气泡/任务中心读成员级投递摘要（只取仍有非 delivered 行的消息，结果天然很小）。
#[tauri::command(async)]
pub async fn get_group_delivery_summaries(
    state: State<'_, Arc<AppState>>,
    conv_id: String,
) -> Result<Vec<GroupDeliverySummaryView>, String> {
    if !conv_id.starts_with("group:") {
        return Ok(Vec::new());
    }
    let s = state.inner().clone();
    let conv = conv_id.clone();
    tokio::task::spawn_blocking(move || {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::group_message_delivery_summaries(&dbc, &conv)
            .map(|rows| {
                rows.into_iter()
                    .map(|r| GroupDeliverySummaryView {
                        msg_id: r.msg_id,
                        delivered: r.delivered,
                        pending: r.pending,
                        cancelled: r.cancelled,
                        failed: r.failed,
                    })
                    .collect()
            })
            .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("读取群投递摘要被线程池中断: {e}"))?
}

#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GroupResendResult {
    pub outcome: String,
    pub online: i64,
    pub offline: i64,
    pub remaining: i64,
}

/// 只把 `cancelled` 行重置为 pending；在线成员立即 flush，离线保留 pending 等上线。
///
/// 不重签/不重加密：`group_outbox.payload` 就是原来那个已签名 Gossip 信封，
/// 接收端按 msg_id 幂等 ⇒ 已 Ack 的成员不会收到第二条。历史消息没有台账时返回 `no_ledger`。
#[tauri::command(async)]
pub async fn resend_group_delivery(
    state: State<'_, Arc<AppState>>,
    conv_id: String,
    msg_id: String,
) -> Result<GroupResendResult, String> {
    if !conv_id.starts_with("group:") {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_RESEND_ONLY_FOR_GROUPS,
            "只有群消息支持按成员补发",
        ));
    }
    let s = state.inner().clone();
    let s_db = s.clone();
    let conv = conv_id.clone();
    let mid = msg_id.clone();
    let prepared = tokio::task::spawn_blocking(move || -> Result<(String, Vec<String>, i64), String> {
        let dbc = s_db.db.lock().unwrap_or_else(|e| e.into_inner());
        let Some(msg) = db::get_message_record(&dbc, &mid) else {
            return Ok(("not_found".to_string(), Vec::new(), 0));
        };
        if msg.sender_id != s_db.device_id || msg.conv_id != conv {
            return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_RESEND_NOT_OWN,
            "只能补发自己在该群发送的消息",
        ));
        }
        if msg.kind == "file" || msg.kind == "image" || msg.kind == "recall" {
            return Ok(("unsupported".to_string(), Vec::new(), 0));
        }
        let changed = db::resend_cancelled_group_rows(&dbc, &mid, crate::db::now_ms())
            .map_err(|e| e.to_string())?;
        let pending = db::list_group_pending_peers(&dbc, &mid).map_err(|e| e.to_string())?;
        if changed == 0 {
            let (delivered, _) = db::group_outbox_progress_counts(&dbc, &mid)
                .map_err(|e| e.to_string())?;
            let any_rows = db::group_outbox_has_rows(&dbc, &mid).map_err(|e| e.to_string())?;
            let outcome = if !pending.is_empty() {
                "already_pending"
            } else if delivered > 0 {
                "already_delivered"
            } else if any_rows {
                // 只剩 failed 行：本端已经放弃这批成员。退回"整条重发"会让对端多收一条
                // 重复内容，还会把"放弃"说成"重发了"——如实回答，交给界面解释。
                "already_failed"
            } else {
                "no_ledger"
            };
            return Ok((outcome.to_string(), pending, delivered));
        }
        db::set_message_status(&dbc, &mid, "sent").map_err(|e| e.to_string())?;
        Ok(("resent".to_string(), pending, 0))
    })
    .await
    .map_err(|e| format!("补发群消息被线程池中断: {e}"))??;

    let (outcome, pending, _delivered) = prepared;
    let mut online = 0i64;
    let mut offline = 0i64;
    if outcome == "resent" {
        for peer in &pending {
            if s.has_link(peer).await {
                online += 1;
                crate::network::transport::flush_group_outbox(&s, peer).await;
            } else {
                offline += 1;
            }
        }
        // 事件带结论（审计第 4 项）：上面闭包里 `set_message_status(…, "sent")` 已成功
        //（失败会以 Err 提前返回），前端据此把所有缓存会话里的这条盖成 sent。
        let _ = s.app.emit(
            "message-status-changed",
            &crate::state::MessageStatusChanged {
                msg_id: msg_id.clone(),
                status: Some("sent".to_string()),
            },
        );
        let group_id = conv_id.trim_start_matches("group:");
        let _ = s.app.emit(
            "group-delivery-changed",
            &serde_json::json!({ "group_id": group_id, "msg_id": msg_id }),
        );
        s.logger.info(
            "task",
            format!(
                "code=GROUP_RESEND msg_id={msg_id} group_id={group_id} \
                 online={online} offline={offline} remaining={}",
                pending.len()
            ),
        );
    }
    Ok(GroupResendResult {
        outcome,
        online,
        offline,
        remaining: pending.len() as i64,
    })
}

#[tauri::command(async)]
pub async fn recall_message(
    state: State<'_, Arc<AppState>>,
    friend_id: String,
    target: String,
) -> Result<(), String> {
    let s = state.inner().clone();
    if friend_id == s.device_id {
        return Err(crate::error_codes::coded(
            crate::error_codes::RECALL_OWN_CONV_UNSUPPORTED,
            "不能撤回自己会话里的消息",
        ));
    }
    // SQLite 读写交给阻塞池：`#[tauri::command(async)]` 的整段函数体在 tokio worker 上，
    // 直接持锁等 DB 会占住一个 worker（worker 数 = CPU 核数，传文件时会让开窗也白等）。
    let s_db = s.clone();
    let target_db = target.clone();
    let friend_db = friend_id.clone();
    let already_recalled = tokio::task::spawn_blocking(move || -> Result<bool, String> {
        let dbc = s_db.db.lock().unwrap_or_else(|e| e.into_inner());
        let Some(msg) = db::get_message_record(&dbc, &target_db) else {
            return Err(crate::error_codes::coded(
                crate::error_codes::MSG_NOT_FOUND,
                "消息不存在",
            ));
        };
        crate::protocol::recall_verdict(
            &msg.sender_id,
            &s_db.device_id,
            &msg.kind,
            &msg.conv_id,
            &friend_db,
            msg.ts,
            db::now_ms(),
            // 单聊没有"群主"这一档：永远按作者裁决。
            crate::protocol::RecallAuthority::Author,
        )?;
        Ok(db::is_recalled(&dbc, &target_db))
    })
    .await
    .map_err(|e| format!("撤回校验被线程池中断: {e}"))??;
    if already_recalled {
        return Ok(()); // 幂等：已撤回过就直接成功
    }
    // 附件：撤回前先把传输停掉（否则「气泡已撤回、字节照样在发」——这正是 5.6.0
    // 曾把附件排除在撤回之外的理由）。文本族没有台账行 ⇒ 这一步是空操作。
    crate::commands::cancel_transfer_for_recalled_message(
        &s,
        &target,
        crate::commands::CancelNotify::Peers,
    )
    .await;
    let payload = crate::protocol::RecallPayload {
        target: target.clone(),
    };
    let content = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    // 先发可靠事件（send_message 内部会做好友/目标/能力位校验并写 outbox）。
    //
    // 5.16.93：能力位门控改成「先入队、后协商」之后，`send_message` 不再因为对端声明缺位
    // 而在写库前报错 —— 它会把那一行判死并返回 `status=failed`。撤回**不能**在这种情况下
    // 继续改本地形态（那会出现「本机显示已撤回、对端根本没收到」），所以这里当场把具名码
    // 交回调用方，让乐观投影回滚；任务中心仍留着那行失败记录可供查看/重试。
    let recall_rec = send_message(
        state,
        friend_id.clone(),
        content,
        "recall".to_string(),
        None,
        None,
    )
    .await?;
    if recall_rec.status == "failed" {
        return Err(crate::error_codes::coded(
            crate::error_codes::SEND_KIND_UNSUPPORTED,
            "撤回没能交给对方：对方版本不支持这类事件，消息已恢复原样；可在任务中心查看或重试",
        ));
    }
    let s_db = s.clone();
    let target_db = target.clone();
    let friend_db = friend_id.clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let dbc = s_db.db.lock().unwrap_or_else(|e| e.into_inner());
        let seq = db::get_clock(&dbc, &friend_db);
        // B1-F6：墓碑 + 物化 + 会话预览是**一笔事务**。原先前两笔各 `.ok()` ⇒
        // 墓碑写进去而物化失败就永久分裂，而幂等短路只看墓碑 ⇒ 重试也补不上。
        db::apply_recall(&dbc, &friend_db, &target_db, &s_db.device_id, seq)
            .map(|_| ())
            .map_err(|e| format!("撤回写入本机数据库失败（未生效，可重试）：{e}"))
    })
    .await
    .map_err(|e| format!("撤回物化被线程池中断: {e}"))??;
    {
        // 撤回后的原件不再被消息引用：后台回收其独占受管副本（收藏/共享引用由检查保护）。
        let s2 = s.clone();
        let _ = tokio::task::spawn_blocking(move || crate::commands::collect_retired_files(&s2)).await;
    }
    let _ = s.app.emit("message-recalled", &target);
    Ok(())
}

/// 切换一条自己发的代码/文本消息的渲染方式（1:1 与群共用）。
#[tauri::command(async)]
pub async fn set_message_render(
    state: State<'_, Arc<AppState>>,
    conv_id: String,
    target: String,
    mode: String,
    lang: Option<String>,
) -> Result<(), String> {
    let s = state.inner().clone();
    if mode != "code" && mode != "text" {
        return Err(crate::error_codes::coded(
            crate::error_codes::RENDER_UNSUPPORTED,
            "不支持的渲染方式",
        ));
    }
    // 空串 = 未指定（None），非法字符 / 超长 = 具名错误。切回 text 时语言一律清空。
    let lang = match lang.as_deref() {
        None => None,
        Some(raw) if raw.trim().is_empty() => None,
        Some(raw) => match crate::protocol::normalize_render_lang(Some(raw)) {
            Some(v) => Some(v),
            None => {
                return Err(crate::error_codes::coded(
                    crate::error_codes::RENDER_INVALID_LANG,
                    "代码语言标识不合法",
                ))
            }
        },
    };
    let lang = if mode == "text" { None } else { lang };
    let s_db = s.clone();
    let conv_db = conv_id.clone();
    let target_db = target.clone();
    let (is_group, peer) = tokio::task::spawn_blocking(move || -> Result<(bool, String), String> {
        let dbc = s_db.db.lock().unwrap_or_else(|e| e.into_inner());
        let Some(msg) = db::get_message_record(&dbc, &target_db) else {
            return Err(crate::error_codes::coded(
                crate::error_codes::MSG_NOT_FOUND,
                "消息不存在",
            ));
        };
        if msg.sender_id != s_db.device_id {
            return Err(crate::error_codes::coded(
            crate::error_codes::RENDER_SELF_ONLY,
            "只能切换自己发送的消息",
        ));
        }
        if msg.conv_id != conv_db {
            return Err(crate::error_codes::coded(
                crate::error_codes::MSG_NOT_IN_CONV,
                "消息不属于该会话",
            ));
        }
        if msg.kind != "code" && msg.kind != "text" {
            return Err(crate::error_codes::coded(
            crate::error_codes::RENDER_TEXT_CODE_ONLY,
            "只有文本/代码消息可以切换渲染",
        ));
        }
        if db::is_recalled(&dbc, &target_db) {
            return Err(crate::error_codes::coded(
            crate::error_codes::RENDER_RECALLED,
            "已撤回的消息不能切换",
        ));
        }
        let is_group = conv_db.starts_with("group:");
        let peer = conv_db
            .strip_prefix("group:")
            .unwrap_or(&conv_db)
            .to_string();
        Ok((is_group, peer))
    })
    .await
    .map_err(|e| format!("渲染切换校验被线程池中断: {e}"))??;

    let payload = crate::protocol::RenderPayload {
        target: target.clone(),
        mode: mode.clone(),
        lang: lang.clone(),
    };
    let content = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
    let rec = if is_group {
        crate::commands::send_group_payload(
            &s,
            &peer,
            crate::protocol::KIND_RENDER,
            content,
            None,
            None,
            None,
        None,
             )
        .await?
    } else {
        send_message(state, peer, content, "render".to_string(), None, None).await?
    };
    let applied = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::apply_message_render(&dbc, &target, rec.seq, &mode, lang.as_deref()).unwrap_or(false)
    };
    if !applied {
        // LWW 未应用 ⇒ 这次切换已被更新的事件覆盖。静默成功会让界面显示一个库里没生效的状态。
        return Err(crate::error_codes::coded(
            crate::error_codes::RENDER_SUPERSEDED,
            "这次渲染切换已被更新的事件覆盖",
        ));
    }
    let _ = s.app.emit(
        "message-render-changed",
        &crate::state::RenderChangedInfo {
            msg_id: target,
            kind: mode,
            lang,
        },
    );
    Ok(())
}

/// 某会话里所有"显式带了代码语言"的消息（`msg_id -> lang`）。
///
/// 前端冷加载后调用它补齐历史气泡；没有记录的消息不在结果里 ⇒ 回落到内容自动识别。
#[tauri::command(async)]
pub async fn get_message_render_langs(
    state: State<'_, Arc<AppState>>,
    conv_id: String,
) -> Result<std::collections::HashMap<String, String>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<std::collections::HashMap<String, String>, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_message_render_langs(&dbc, &conv_id).map_err(|e| format!("语言状态读取失败: {e}"))
    })
    .await
    .map_err(|e| format!("语言状态读取被线程池中断: {e}"))?
}

/// 取某位好友的 X25519 公钥（好友表优先，回退在线节点表，都缺失时探测一次）。
///
/// 为什么单独一家：`send_message` 与 `resend_message` 必须用**同一套**取钥与同一条
/// 「库里那把与在线自报的不一致」告警 —— 重发走另一份实现时，那条 2026-10-13 的
/// "密钥换了但一直显示已发送"的静默故障会重新长出来一半。
async fn peer_x25519(s: &AppState, friend_id: &str) -> Option<String> {
    let first = match resolve_effective_x25519(s, friend_id) {
        Ok(key) => key,
        Err(e) => {
            s.logger.warn(
                "dispatch",
                format!("code=CHAT_KEY_READ_FAILED peer={friend_id} err={e} —— 本次不密封"),
            );
            return None;
        }
    };
    if first.is_some() {
        return first;
    }
    let triggered =
        if let Some(tx) = s.probe.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let next = tx.borrow().saturating_add(1);
            let _ = tx.send(next);
            true
        } else {
            false
        };
    if triggered {
        tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    }
    match resolve_effective_x25519(s, friend_id) {
        Ok(key) => key,
        Err(e) => {
            s.logger.warn(
                "dispatch",
                format!("code=CHAT_KEY_READ_FAILED peer={friend_id} err={e} —— 探测后仍不密封"),
            );
            None
        }
    }
}

/// 发送消息时把显式语言钉进本机 `message_render`（`msg_id` 级 LWW 的初值）。
///
/// 1:1（直发 / Hold / 无对端失败）与自聊**共用这一处**：语言必须和消息本身一次落库，
/// 否则任何一条在 `match deferred` 之后才补的分支都会把 lang 丢掉（2026-11-05 的真实缺口）。
fn pin_lang_if_code(
    conn: &rusqlite::Connection,
    rec: &MessageRecord,
    lang: Option<&str>,
) -> rusqlite::Result<()> {
    if let (true, Some(l)) = (rec.kind == "code", lang) {
        db::pin_message_lang(conn, &rec.msg_id, rec.seq, l)?;
    }
    Ok(())
}

/// 1:1 发送的本机落库（消息 + 可靠队列 + 显式语言 + 会话投影，同一把 db 锁）。
///
/// ⚠️ 会话投影必须与消息/队列**同一事务**（F4）：原来投影是第二次独立写，
/// 失败时会向用户报「发送失败」但消息其实已经落库并已进队列 ⇒ 用户重发就变重复消息。
/// 现在三件事一起成或一起不成。
fn persist_outgoing(
    conn: &rusqlite::Connection,
    rec: &MessageRecord,
    peer_id: &str,
    payload: &str,
    lang: Option<&str>,
    projection: &db::ConversationProjection,
) -> rusqlite::Result<()> {
    db::insert_message_and_outbox(conn, rec, peer_id, payload, projection)?;
    pin_lang_if_code(conn, rec, lang)
}

/// 自聊的本机落库（**不进 outbox**，见 `insert_self_message` 的第 2 条）。
fn persist_self_message(
    conn: &rusqlite::Connection,
    rec: &MessageRecord,
    lang: Option<&str>,
) -> rusqlite::Result<()> {
    db::insert_message(conn, rec)?;
    pin_lang_if_code(conn, rec, lang)
}

#[tauri::command(async)]
pub async fn send_message(
    state: State<'_, Arc<AppState>>,
    friend_id: String,
    content: String,
    kind: String,
    local_id: Option<String>,
    lang: Option<String>,
) -> Result<MessageRecord, String> {
    let s = state.inner();

    // 「和自己聊天」分流：target 是自己时走**纯本地路径**（见 `insert_self_message`）。
    // 放在最前面是有意的 —— 下面每一步（好友校验 / 公钥查找 / 加密 / outbox / gossip）
    // 对自己都不成立。
    if friend_id == s.device_id {
        // 自聊没有"对方窗口"可抖；且自聊分流发生在 kind 校验之前，这里先挡住。
        if kind == "remind" {
            if let Ok(p) = crate::protocol::parse_remind_payload(&content) {
                if p.nudge {
                    return Err(crate::error_codes::coded(
            crate::error_codes::NUDGE_SELF_UNSUPPORTED,
            "不能对自己发起窗口抖动",
        ));
                }
            }
        }
        return insert_self_message(s, &kind, content, local_id, lang);
    }

    let msg_kind = match kind.as_str() {
        "text" => MsgKind::Text,
        "code" => MsgKind::Code,
        "file" => MsgKind::File,
        // 合并转发：载荷先过校验（能解析、条数合法），别等到对方那边才炸。
        "merge" => {
            crate::protocol::parse_merge_payload(&content)?;
            MsgKind::Merge
        }
        // 表情回应：和 merge 同构的"载荷先在这里过一遍"，畸形载荷不该变成
        // 对端一条折不出来的事件（见 protocol::parse_reaction_payload）。
        "reaction" => {
            crate::protocol::parse_reaction_payload(&content)?;
            MsgKind::Reaction
        }
        // 强提醒发起 / 回执：载荷先过校验；1:1 门控在下面统一处理。
        "remind" => {
            crate::protocol::parse_remind_payload(&content)?;
            MsgKind::Remind
        }
        "remind_ack" => {
            crate::protocol::parse_remind_ack_payload(&content)?;
            MsgKind::RemindAck
        }
        // 撤回：载荷先过校验；目标/作者/窗口在下面的 DB 块与专用命令里再判。
        "recall" => {
            crate::protocol::parse_recall_payload(&content)?;
            MsgKind::Recall
        }
        // 渲染切换：静默事件；目标/作者/会话归属在下面的 DB 块里再判。
        "render" => {
            crate::protocol::parse_render_payload(&content)?;
            MsgKind::Render
        }
        _ => return Err(crate::error_codes::coded(
            crate::error_codes::MESSAGE_KIND_UNSUPPORTED,
            "不支持的消息类型",
        )),
    };

    // 代码语言只属于 code 消息；其它 kind 一律丢弃，别让上游误传改变线上形状。
    // 非法 / 空串归一化成 None == 未指定（接收端按内容自动识别，旧行为）。
    let lang = if kind == "code" {
        crate::protocol::normalize_render_lang(lang.as_deref())
    } else {
        None
    };

    // 好友关系检查：必须优先于公钥查找
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        if db::get_friend(&dbc, &friend_id).is_none() {
            return Err(crate::error_codes::coded(
                crate::error_codes::SEND_PEER_NOT_FRIEND,
                "对方不是好友，请先扫描添加好友之后再继续聊天。",
            ));
        }
        // 强提醒的目标真实性（与群内核 group_files.rs 同一条例）：
        // remind 指向的原消息、remind_ack 指向的 remind 行都必须真实存在于本会话，
        // 否则对方点开通知只会定位到"幽灵消息"。
        match kind.as_str() {
            "remind" => {
                let p = crate::protocol::parse_remind_payload(&content)?;
                // 独立抖动不指向任何消息，跳过目标真实性校验。
                if !p.nudge {
                    let valid = db::get_message_record(&dbc, &p.target)
                        .map(|m| m.conv_id == friend_id)
                        .unwrap_or(false);
                    if !valid {
                        return Err(crate::error_codes::coded(
                            crate::error_codes::MSG_NOT_FOUND,
                            "要提醒的消息不存在",
                        ));
                    }
                }
            }
            "remind_ack" => {
                let p = crate::protocol::parse_remind_ack_payload(&content)?;
                let valid = db::get_message_record(&dbc, &p.target)
                    .map(|m| m.conv_id == friend_id && m.kind == "remind")
                    .unwrap_or(false);
                if !valid {
                    return Err(crate::error_codes::coded(
            crate::error_codes::NUDGE_MISSING,
            "对应的强提醒不存在",
        ));
                }
            }
            "recall" => {
                let p = crate::protocol::parse_recall_payload(&content)?;
                let Some(msg) = db::get_message_record(&dbc, &p.target) else {
                    return Err(crate::error_codes::coded(
                        crate::error_codes::MSG_NOT_FOUND,
                        "要撤回的消息不存在",
                    ));
                };
                // 这一层是 1:1 内核的第二道闸，永远按**作者**裁决：单聊没有群主那一档
                // （群主特权只在群里，见 `commands::recall_group_message`）。
                crate::protocol::recall_verdict(
                    &msg.sender_id,
                    &s.device_id,
                    &msg.kind,
                    &msg.conv_id,
                    &friend_id,
                    msg.ts,
                    db::now_ms(),
                    crate::protocol::RecallAuthority::Author,
                )?;
            }
            "render" => {
                let p = crate::protocol::parse_render_payload(&content)?;
                let Some(msg) = db::get_message_record(&dbc, &p.target) else {
                    return Err(crate::error_codes::coded(
                        crate::error_codes::MSG_NOT_FOUND,
                        "要切换的消息不存在",
                    ));
                };
                if msg.sender_id != s.device_id {
                    return Err(crate::error_codes::coded(
            crate::error_codes::RENDER_SELF_ONLY,
            "只能切换自己发送的消息",
        ));
                }
                if msg.conv_id != friend_id {
                    return Err(crate::error_codes::coded(
                        crate::error_codes::MSG_NOT_IN_CONV,
                        "消息不属于该会话",
                    ));
                }
                if msg.kind != "code" && msg.kind != "text" {
                    return Err(crate::error_codes::coded(
            crate::error_codes::RENDER_TEXT_CODE_ONLY,
            "只有文本/代码消息可以切换渲染",
        ));
                }
                if db::is_recalled(&dbc, &p.target) {
                    return Err(crate::error_codes::coded(
            crate::error_codes::RENDER_RECALLED,
            "已撤回的消息不能切换",
        ));
                }
            }
            _ => {}
        }
    }

    // 长度保护：text/code 等普通内容超限直接报错（UTF-8 安全，按字符数计）。
    let content = check_message_content(content)?;

    // INV-P24 第 4 条（5.16.92 语义变更：**先入队、后协商**）。
    // 老对端（v4.20.0 及更早）收到不认识的 kind 会整帧丢掉 ⇒ 我们仍然**不硬发**；
    // 但不再在写库前 `return Err` —— 那会让用户点下去什么都没有：没有本地行、没有失败
    // 气泡、也没有一个具名码。这里只算裁决：`Send` 照常投递；`Hold`（对端能力未知）
    // 照常写库入队但**不投递**，等 Hello / flush 再协商；`Unsupported`（对端自己声明过
    // 不支持）也先落库，落库后立即终态化并给 `SEND_KIND_UNSUPPORTED`。
    // 判据只有 `protocol::deferred_send_decision(_extra)` 一处（与 flush 共用）。
    let peer_features = s
        .peer_content_features
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&friend_id)
        .copied();
    // 窗口抖动复用 remind 帧，光看 kind 不知道它还多要 `CONTENT_FEATURE_NUDGE` ——
    // 把载荷里解析出的额外位交给同一处裁决，不再在写库前 `return Err`：
    // 能力未知（离线/重启后缓存空）只 Hold 入队，只有对端亲口声明缺位才终态化。
    let extra_required = crate::protocol::extra_required_features(&kind, &content);
    let deferred = crate::protocol::deferred_send_decision_extra(
        &kind,
        peer_features,
        extra_required,
    );

    // E2EE 恒开（v0.11.0 起默认且不可关闭）：发送必须拿到对端 X25519 公钥。
    // 好友表优先，回退在线节点表；都缺失时主动探测一次（who_has）等对方/中继
    // announce 落库（约 1.2s）后再查，仍缺失则报错指引。
    let pubkey = peer_x25519(s, &friend_id).await;
    let Some(pubkey) = pubkey else {
        // 与"对方离线"分开：离线好友的公钥通常已在好友表里，这一格是**这条关系从没握过手**。
        // 具名码让界面说"等对方上线一次再发"，而不是让用户去猜一句自由文本。
        return Err(crate::error_codes::coded(
            crate::error_codes::SEND_PEER_KEY_MISSING,
            format!("尚未获取 {friend_id} 的公钥：对方可能离线或处于不同子网，请让对方上线后重试"),
        ));
    };

    let ts = db::now_ms();
    let seq = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::next_clock(&dbc, &friend_id).map_err(|e| {
            crate::error_codes::coded(
                crate::error_codes::SEND_LOCAL_WRITE_FAILED,
                format!("逻辑时钟推进失败：{e}"),
            )
        })?
    };
    let name = resolve_nickname(s, &friend_id);
    let preview = crate::protocol::preview_text(&kind, &content);

    // E2EE 加密 + Gossip 信封（先于本地落库：msg_id 三处统一用 Gossip 信封 ID）
    // 1:1 没有 @，恒传 None —— 但走**同一个**编码器：明文形状两处各写一份，
    // 迟早只改对一边（接收端是同一只函数解的）。
    let plaintext = crate::protocol::gossip_plaintext_with_targets(
        &kind,
        &content,
        None,
        None,
        lang.as_deref(),
        None,
    );
    let shared = s.identity.dh(&pubkey).ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::E2EE_ENCRYPT_FAILED, "密钥交换失败")
    })?;
    // Gossip 载荷与直发内容都走 ChaCha20-Poly1305（直发内容加 "enc1:" 前缀标识）
    let sealed = crypto::seal(&shared, plaintext.as_bytes()).ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::E2EE_ENCRYPT_FAILED, "加密失败")
    })?;
    let sealed_content = crypto::seal(&shared, content.as_bytes()).ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::E2EE_ENCRYPT_FAILED, "加密失败")
    })?;
    let payload_b64 = STANDARD.encode(&sealed);
    let wire_content = format!("enc1:{}", STANDARD.encode(&sealed_content));
    let mut env = {
        let gossip = s.gossip.lock().unwrap_or_else(|e| e.into_inner());
        gossip.build_envelope(
            &s.identity,
            &s.device_id,
            GossipKind::Chat,
            None,
            None,
            &payload_b64,
            ts,
            seq,
        )
    };
    // 信封 encrypted 默认 true（build_envelope 内置），无需改写
    // 统一 msg_id：本地记录 / Gossip 投递 / outbox 补发共用同一确定性 ID，
    // 接收方 message_exists 跨路径去重（防建链竞态窗口内的重复投递）。
    let msg_id = env.message_id.clone();
    // 单聊定向：target = 接收方。中间节点按 target 定向转发（一跳精确，无路由表时洪泛
    // 兜底），直连场景不再全网广播（消除广播放大）。target 参与 signing_bytes，必须重签。
    env.target = Some(friend_id.clone());
    env.sender_sig = s.identity.sign_b64(&env.signing_bytes());
    // B5：单聊首次发送标 live（outbox 直连/跨跳补发会改写为 replay）。
    env.set_delivery_origin(&s.identity, crate::protocol::DeliveryOrigin::Live);

    // 本地落库（明文）
    // 初始状态 = "sending"：消息刚写库、正在入发送队列。
    // try_send 成功（进 mpsc channel）后前进到 "sent"；
    // Ack 到达 → "delivered"；ReadReceipt → "read"。
    // 超时 / 主动取消 → "failed" / "cancelled"（见 P2/P3）。
    let rec = MessageRecord {
        fail_code: None,
        id: 0,
        msg_id: msg_id.clone(),
        conv_id: friend_id.clone(),
        sender_id: s.device_id.clone(),
        receiver_id: friend_id.clone(),
        kind: kind.clone(),
        content: content.clone(),
        ts,
        seq,
        status: "sending".to_string(),
        mention_targets: None,
        local_id: local_id.or_else(|| Some(msg_id.clone())),
    };
    // 一律写离线队列兜底（INSERT OR IGNORE 按 msg_id 幂等）：直连链路存在但已失效
    // （半开 TCP）时 broadcast 会静默丢包，此前只在「无链路」时入队导致消息永久丢失。
    // Ack 到达后由 transport.rs 删除该行；若链路中断，对方上线建链（Hello）或心跳
    // 会触发 flush_outbox 自动补发，接收方按 msg_id 去重不会重复入库。
    let queued = Message::ChatMessage {
        msg_id: msg_id.clone(),
        from: s.device_id.clone(),
        to: friend_id.clone(),
        // 线格式是字符串（见 `ChatMessage::kind`）；发送侧仍只产出 `MsgKind` 的词表。
        kind: msg_kind.as_str().to_string(),
        content: wire_content,
        ts,
        seq,
        lang: lang.clone(),
        // 直连队列帧只会在 outbox 补发时发出（届时 flush 显式改写为 Replay）；此处不给 live。
        delivery_origin: None,
    };
    // Block 2：队列行同时存**直连帧**与**跨跳信封**。
    // 只用直连帧的话，没有直连链路时（现场：手机—Windows—Mac）这一行永远补发不出去；
    // 信封必须原样保存 —— 重新签名/加密会换 `message_id`，对端就会当成另一条消息
    // （重复入库 + 重复 ACK）。两份的取舍见 `OutboxPayload` 的注释。
    let outbox_payload = crate::network::transport::OutboxPayload {
        direct: queued,
        relay: Some(env.clone()),
    };
    let payload = serde_json::to_string(&outbox_payload).map_err(|e| {
        crate::error_codes::coded(
            crate::error_codes::SEND_LOCAL_WRITE_FAILED,
            format!("本机没能编码这条消息：{e}"),
        )
    })?;
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 会话投影与消息/队列**同一事务**（F4）：投影失败 ⇒ 整笔回滚 ⇒
        // 既不会"提示发送失败但消息其实已发"（重发变重复消息），
        // 也不会留下"消息在、会话摘要/未读停在旧值"的半状态。
        let projection = if crate::protocol::is_non_notifying_kind(&kind) {
            // 静默事件（表情回应…）不改预览、不顶会话 —— 与群内核同一条例
            // （commands/window.rs 里那条）。漏掉它的症状不是报错，是"回个表情把这条会话
            // 顶到列表最前、摘要变成一段 JSON"，所以必须在这里分叉而不是在前端过滤。
            // 会话行仍要确保存在：本机可能从没在这条会话里发过内容（例如先回应对端最后一条）。
            db::ConversationProjection::Ensure {
                kind: "single",
                name: name.clone(),
                avatar: None,
            }
        } else {
            db::ConversationProjection::Touch {
                kind: "single",
                name: name.clone(),
                avatar: None,
                preview: preview.clone(),
                unread_inc: 0,
            }
        };
        persist_outgoing(&dbc, &rec, &friend_id, &payload, lang.as_deref(), &projection).map_err(
            |e| {
                crate::error_codes::coded(
                    crate::error_codes::SEND_LOCAL_WRITE_FAILED,
                    format!("消息写入失败：{e}"),
                )
            },
        )?;
    }

    // 显式语言已在 `persist_outgoing` 里随消息一次落库；这里只补前端事件。
    // ⚠️ **必须在 `match deferred` 之前**：Hold / Unsupported 两条分支在下面直接 return，
    // 放在分派之后就会让"已落库但界面没收到"的 Hold 消息退回自动识别。
    if let (true, Some(l)) = (kind == "code", lang.as_deref()) {
        let _ = s.app.emit(
            "message-render-changed",
            &crate::state::RenderChangedInfo {
                msg_id: msg_id.clone(),
                kind: "code".to_string(),
                lang: Some(l.to_string()),
            },
        );
    }

    // 能力协商的两种"不发"结局：都必须发生在**写完队列之后**（先入队是这一版的本体）。
    match deferred {
        crate::protocol::DeferredSend::Unsupported => {
            // 对端自己声明过不支持 ⇒ 再等也不会变：落终态 + 删行（同一事务），
            // 并把具名码发给界面。react/recall 不进时间线，任务中心是它们唯一的可见处。
            let finalized = {
                let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                db::finalize_blocked_message(
                    &dbc,
                    &msg_id,
                    crate::error_codes::SEND_KIND_UNSUPPORTED,
                    false,
                )
                .unwrap_or(false)
            };
            if finalized {
                let _ = s.app.emit(
                    "message-failed",
                    &crate::network::transport::MessageFailedInfo {
                        msg_id: msg_id.clone(),
                        fail_code: crate::error_codes::SEND_KIND_UNSUPPORTED.to_string(),
                    },
                );
            }
            s.logger.warn(
                "dispatch",
                format!(
                    "code=SEND_KIND_UNSUPPORTED kind={kind} peer={friend_id} msg_id={msg_id} action=failed"
                ),
            );
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            return db::get_message_record(&dbc, &msg_id).ok_or_else(|| {
                crate::error_codes::coded(
                    crate::error_codes::SEND_LOCAL_WRITE_FAILED,
                    "消息写入后读不回来",
                )
            });
        }
        crate::protocol::DeferredSend::Hold => {
            // 对端能力未知（离线 / 从没握手）：留在 outbox，等 Hello 或 flush 协商。
            // **不投递** —— 宁可晚发，也不要让老端整帧丢掉（"先入队后协商"的安全边界）。
            s.logger.info(
                "dispatch",
                format!(
                    "code=SEND_DEFERRED kind={kind} peer={friend_id} msg_id={msg_id} reason=capability_pending"
                ),
            );
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            return db::get_message_record(&dbc, &msg_id).ok_or_else(|| {
                crate::error_codes::coded(
                    crate::error_codes::SEND_LOCAL_WRITE_FAILED,
                    "消息写入后读不回来",
                )
            });
        }
        crate::protocol::DeferredSend::Send => {}
    }

    // 先入队再投递（INV-003）：此前 broadcast 在插队之前，若心跳的 flush_outbox 正好
    // 落在这个窗口，它看不到 outbox 行 ⇒ 这一轮直发缺席 ⇒ Ack 要等下一个心跳（+5s）。
    // 定向投递：目标直连 → 只发它（精确，不再全网广播）；否则广播，靠中间节点按 target
    // 定向转发（跨跳）。投递失败**不返回 Err**：消息已落 outbox 兜底，链路刚断的竞态
    // 下由 flush_outbox 在下次建链/心跳时补发，返回 Err 会让前端误判「发送失败」而重发。
    //
    // 状态前进：try_send 成功（进 writer_loop channel）→ "sent"；
    // 广播模式无条件乐观前进（广播是尽力而为，视为已发出）；
    // try_send 失败则保持 "sending"（在 outbox 等下次 flush_outbox 重试）。
    let has = s.has_link(&friend_id).await;
    s.logger.info(
        "dispatch",
        format!(
            "[SEND-MSG] has_link={has} peer={friend_id} msg_id={msg_id} \
             (links_table_entries={})",
            s.links.lock().await.len()
        ),
    );
    let try_ok = if has {
        let r = try_send(s, &friend_id, &Message::Gossip { envelope: env.clone() })
            .await
            .is_ok();
        s.logger.info(
            "dispatch",
            format!("[SEND-MSG] try_send result={r} peer={friend_id}"),
        );
        r
    } else {
        s.logger.warn(
            "dispatch",
            format!(
                "[SEND-MSG] NO-LINK → broadcast_gossip peer={friend_id} (links table empty!)"
            ),
        );
        broadcast_gossip(s, env).await;
        true // 广播视为乐观已发出
    };
    if try_ok {
        // poison-tolerant（全仓纪律）：锁中毒时静默跳过 = 状态停在 sending，
        // 与 resend 的卡死同形（审计 2.3m）；中毒也要前进到 sent。
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        match db::set_message_status(&dbc, &msg_id, "sent") {
            // 0 行 = 这一行已被硬终态挡住（用户刚取消/已被清扫判失败）。**禁止静默**：
            // 这条消息不会再被任何队列补发，界面若还显示"发送中"就永远卡在那里。
            Ok(0) => s.logger.warn(
                "chat",
                format!("code=MESSAGE_STATUS_BLOCKED msg_id={msg_id} target=sent reason=hard-terminal"),
            ),
            Ok(_) => {}
            Err(e) => s.logger.warn(
                "chat",
                format!("code=MESSAGE_STATUS_WRITE_FAILED msg_id={msg_id} err={e}"),
            ),
        }
    }
    // 更新会话「当前链路」（发送方视角）：有直连则 hop=0 + 出站路径；无直连
    // （经中继广播）则乐观记 hop=1（实际跳数发送方不可知，等对端回执侧视角校正）。
    {
        let hop = if s.has_link(&friend_id).await { 0 } else { 1 };
        let path = crate::network::transport::inbound_path_kind(s, &friend_id).await;
        crate::network::transport::update_conv_link(s, &friend_id, &path, hop);
    }

    Ok(rec)
}

/// 重发时沿用**库里已确认的**语言：它活在 `message_render`，原信封里那份副本早随消息送完了。
///
/// 一次读出 `(lang, 明文信封载荷)`：语言只从库里读，避免"信封带 lang、ChatMessage 却不带"的分裂。
fn stored_lang_and_plaintext(
    conn: &rusqlite::Connection,
    msg: &MessageRecord,
) -> (Option<String>, String) {
    let lang = db::get_message_render_lang(conn, &msg.msg_id);
    let plaintext = crate::protocol::gossip_plaintext_with_targets(
        &msg.kind,
        &msg.content,
        None,
        None,
        lang.as_deref(),
        None,
    );
    (lang, plaintext)
}

/// 重发一条**本端判失败 / 被用户取消**的 1:1 消息（计划 D1：复用稳定消息身份）。
///
/// 与 `send_message` 的三处刻意相同、一处刻意不同：
/// · 同一套取钥（`peer_x25519`）、同一套 Gossip 信封与 `enc1:` 直发内容；
/// · **复用原 `msg_id` / `ts` / `seq`** ⇒ 接收端按 `msg_id` 去重：上一次其实送到了、
///   只是 Ack 丢了的话，对方只会再回一次 Ack，界面上不会多出一条重复消息；
/// · 不同的是状态机入口：只允许从 `failed` / `cancelled` 复活，且**先密封、再入队、
///   最后才置 `sending`**（`requeue_message_for_resend` 一个事务），任何一步失败都留在原态。
///
/// 为什么不能让前端继续走 `send_message`：那条会生成**新 msg_id**、新 seq，
/// 用户按一次"重发"就等于"再发一条新消息" —— 对端半开链路上最需要幂等的那一刻，
/// 幂等恰好不成立（用户 2026-10-25 的要求正是"重试必须复用稳定消息身份"）。
#[tauri::command(async)]
pub async fn resend_message(
    state: State<'_, Arc<AppState>>,
    conv_id: String,
    msg_id: String,
) -> Result<MessageRecord, String> {
    let s = state.inner();
    if conv_id.starts_with("group:") {
        return Err(crate::error_codes::coded(
            crate::error_codes::RESEND_USE_GROUP_DELIVERY,
            "群消息请用「按成员补发」",
        ));
    }
    if conv_id == s.device_id {
        return Err(crate::error_codes::coded(
            crate::error_codes::RESEND_SELF_CHAT_UNNEEDED,
            "自聊消息不需要重发",
        ));
    }
    // ① 校验归属与 kind（这一步只读，不持锁跨 await）。
    let msg = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let Some(msg) = db::get_message_record(&dbc, &msg_id) else {
            return Err(crate::error_codes::coded(
                crate::error_codes::MSG_NOT_FOUND,
                "消息不存在",
            ));
        };
        msg
    };
    if msg.sender_id != s.device_id {
        return Err(crate::error_codes::coded(
            crate::error_codes::RESEND_SELF_ONLY,
            "只能重发自己发送的消息",
        ));
    }
    if msg.conv_id != conv_id {
        return Err(crate::error_codes::coded(
            crate::error_codes::MSG_NOT_IN_CONV,
            "消息不属于该会话",
        ));
    }
    // 文件/图片的"重发"是**一次新的传输**（字节要重新跑），与文本族的原身份重投是两件事，
    // 走 `send_file_auto` / `send_group_file`；渲染是控制事件，没有"重发"语义。
    // 撤回（5.16.92 起）**可以**重发：它和其他 kind 一样先入队、按原身份补投，
    // 判死之后用户也要能从任务中心再点一次（这是"失败可见且可重发"的一部分）。
    if matches!(msg.kind.as_str(), "file" | "image" | "render") {
        return Err(crate::error_codes::coded(
            crate::error_codes::RESEND_KIND_UNSUPPORTED,
            "这种消息不支持原地重发",
        ));
    }
    if !crate::db::message_can_resend(&msg.status) {
        return Err(crate::error_codes::coded(
            crate::error_codes::RESEND_NOT_FAILED,
            "这条消息不是失败/已取消状态，不需要重发",
        ));
    }

    // ② 取钥（同一套逻辑，含探测与不一致告警）。
    let peer = conv_id.clone();
    let Some(pubkey) = peer_x25519(s, &peer).await else {
        return Err(crate::error_codes::coded(
            crate::error_codes::SEND_PEER_KEY_MISSING,
            format!("尚未获取 {peer} 的公钥：对方可能离线或处于不同子网，请让对方上线后重试"),
        ));
    };

    // ③ 用**原来的 ts/seq** 重新密封（内容仍是库里的明文；信封里的密文按当前公钥重签）。
    let ts = msg.ts;
    let seq = msg.seq;
    // 显式语言从库里读回（原信封那份已随原消息送完）；老消息没有记录 ⇒ None = 自动识别。
    let (stored_lang, plaintext) = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        stored_lang_and_plaintext(&dbc, &msg)
    };
    let shared = s.identity.dh(&pubkey).ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::E2EE_ENCRYPT_FAILED, "密钥交换失败")
    })?;
    let sealed = crypto::seal(&shared, plaintext.as_bytes()).ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::E2EE_ENCRYPT_FAILED, "加密失败")
    })?;
    let sealed_content = crypto::seal(&shared, msg.content.as_bytes()).ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::E2EE_ENCRYPT_FAILED, "加密失败")
    })?;
    let payload_b64 = STANDARD.encode(&sealed);
    let wire_content = format!("enc1:{}", STANDARD.encode(&sealed_content));
    let mut env = {
        let gossip = s.gossip.lock().unwrap_or_else(|e| e.into_inner());
        gossip.build_envelope(
            &s.identity,
            &s.device_id,
            GossipKind::Chat,
            None,
            None,
            &payload_b64,
            ts,
            seq,
        )
    };
    // ⚠️ 这一行是"复用稳定身份"的全部：信封身份默认由 (sender, nonce, payload) 现算，
    // 重新密封必然换密文 ⇒ 换 ID。这里显式改回原 msg_id，再重签（message_id 参与签名）。
    // 接收端不重算这个哈希（去重键就是它），所以重签后的信封合法且幂等。
    env.message_id = msg_id.clone();
    env.target = Some(peer.clone());
    env.sender_sig = s.identity.sign_b64(&env.signing_bytes());
    // B5：手动重发属于 replay。
    env.set_delivery_origin(&s.identity, crate::protocol::DeliveryOrigin::Replay);

    let queued = Message::ChatMessage {
        msg_id: msg_id.clone(),
        from: s.device_id.clone(),
        to: peer.clone(),
        kind: msg.kind.clone(),
        content: wire_content,
        ts,
        seq,
        // 重发沿用库里的渲染状态：语言已经活在 `message_render`，这里不重新发明。
        lang: stored_lang,
        delivery_origin: None,
    };
    let payload = serde_json::to_string(&queued).map_err(|e| e.to_string())?;

    // ④ 入队 + 置 sending（一个事务）。0 = 状态在这几步之间被推进/改判 ⇒ 不投递，如实拒绝。
    let changed = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::requeue_message_for_resend(&dbc, &msg_id, &peer, &payload)
            .map_err(|e| format!("重发入队失败：{e}"))?
    };
    if changed == 0 {
        return Err(crate::error_codes::coded(
            crate::error_codes::RESEND_ALREADY_DELIVERED,
            "这条消息已经送达或状态已变，不能重发",
        ));
    }

    // ⑤ 能力协商后再投递（与 `send_message` 同一条判据、同一份事实）。
    // 重发**不改**这条消息的身份，所以裁决只影响"这一轮发不发 / 要不要落终态"：
    // 未声明能力（离线）⇒ 留在队列等下次；已声明不支持 ⇒ 落终态并给具名码。
    let peer_features = s
        .peer_content_features
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&peer)
        .copied();
    let extra_required = crate::protocol::extra_required_features(&msg.kind, &msg.content);
    match crate::protocol::deferred_send_decision_extra(&msg.kind, peer_features, extra_required) {
        crate::protocol::DeferredSend::Unsupported => {
            let finalized = {
                let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                db::finalize_blocked_message(
                    &dbc,
                    &msg_id,
                    crate::error_codes::SEND_KIND_UNSUPPORTED,
                    false,
                )
                .unwrap_or(false)
            };
            if finalized {
                let _ = s.app.emit(
                    "message-failed",
                    &crate::network::transport::MessageFailedInfo {
                        msg_id: msg_id.clone(),
                        fail_code: crate::error_codes::SEND_KIND_UNSUPPORTED.to_string(),
                    },
                );
            }
            s.logger.warn(
                "dispatch",
                format!("code=SEND_KIND_UNSUPPORTED msg_id={msg_id} peer={peer} action=failed"),
            );
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            return db::get_message_record(&dbc, &msg_id).ok_or("重发后消息不见了".to_string());
        }
        crate::protocol::DeferredSend::Hold => {
            s.logger.info(
                "dispatch",
                format!(
                    "code=SEND_DEFERRED msg_id={msg_id} peer={peer} reason=capability_pending"
                ),
            );
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            return db::get_message_record(&dbc, &msg_id).ok_or("重发后消息不见了".to_string());
        }
        crate::protocol::DeferredSend::Send => {}
    }

    // ⑥ 投递（与 `send_message` 同一条链路；失败不报错 —— outbox 兜底，flush 会补）。
    let has = s.has_link(&peer).await;
    let try_ok = if has {
        try_send(s, &peer, &Message::Gossip { envelope: env }).await.is_ok()
    } else {
        broadcast_gossip(s, env).await;
        true
    };
    // 事件带结论（审计第 4 项）：`requeue_message_for_resend` 已把状态写成 `sending`，
    // 投递成功且 `sent` 真的落库才算 sent（Ok(0) = 被终态闸门挡住，状态仍是 sending）。
    // 结论必须是"库里那一份的值"，不许拿投递结果猜。
    let mut final_status = "sending";
    if try_ok {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        match db::set_message_status(&dbc, &msg_id, "sent") {
            Ok(0) => s.logger.warn(
                "chat",
                format!("code=MESSAGE_STATUS_BLOCKED msg_id={msg_id} target=sent reason=hard-terminal"),
            ),
            Ok(_) => final_status = "sent",
            Err(e) => s.logger.warn(
                "chat",
                format!("code=MESSAGE_STATUS_WRITE_FAILED msg_id={msg_id} err={e}"),
            ),
        }
    }
    s.logger.info(
        "dispatch",
        format!("code=DM_RESEND msg_id={msg_id} peer={peer} has_link={has} sent={try_ok}"),
    );
    // 复用的身份 ⇒ 前端那条气泡原地换回 sending/sent（不是新气泡）。
    let _ = s.app.emit(
        "message-status-changed",
        &crate::state::MessageStatusChanged {
            msg_id: msg_id.clone(),
            status: Some(final_status.to_string()),
        },
    );
    let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
    Ok(db::get_message_record(&dbc, &msg_id).ok_or("重发后消息不见了")?)
}

// INV-EXCEPTION: INV-P03, INV-P04 — 自聊收发双方都是本机，没有对端可等 Ack：
// 落库即终态 `read`（跳过 queued→sending→waiting_ack→delivered），且**不写 outbox**
// （那一行永远排不掉，反把「outbox 必然排空」破掉）。
// 登记在 docs/protocol-invariants.md §22，由 scripts/check-invariant-exceptions.mjs 双向校验。
/// 给自己发一条消息（「和自己聊天」）—— **纯本地，消息不出本机**。
///
/// 为什么必须是独立路径，而不是"把自己当好友"复用下面的发送流程：
///
/// 1. **没有传输**：收发双方都是本机 ⇒ 没有链路可发、没有对端公钥可用。
///    E2EE 保护的是**传输**（"E2EE 恒开"说的是网络路径）；本地落盘与其它会话一样是
///    SQLite 明文，所以这里不加密**不是**"加密失败就退明文"那种兜底。
/// 2. **绝不能进 outbox**：outbox 的唯一出队条件是收到对端 Ack，给自己发包永远不会有 Ack
///    ⇒ 那一行会永远留在库里、被每次心跳/建链的 `flush_outbox` 重发，
///    把"outbox 必然排空"这条不变量破掉。
/// 3. **绝不能广播**：`target = 自己` 的 gossip 信封对别人是解不开的噪声，
///    本机自己也会在 `handle_gossip` 的 `sender == 自己` 早退里丢掉 —— 纯浪费带宽与 TTL。
///
/// 状态直接给 `"read"`：本机既是发送方也是接收方，不存在"在途"阶段；
/// 前端也不会给自聊消息挂回执（见 `src/utils/selfChat.ts`）。
fn insert_self_message(
    s: &AppState,
    kind: &str,
    content: String,
    local_id: Option<String>,
    lang: Option<String>,
) -> Result<MessageRecord, String> {
    // 只支持文本 / 代码：用户 2026-09-16 明确「先只支持文本」。图片与文件要落盘、要文件卡片，
    // 走的是另一条链路（`send_file`），自聊里前端也不会给附件入口 —— 真调到了就明确报错，
    // 不要静默吞掉。
    if kind != "text" && kind != "code" {
        return Err(crate::error_codes::coded(
            crate::error_codes::SELF_CHAT_NO_MEDIA,
            "和自己聊天暂不支持图片或文件",
        ));
    }
    // 与 `send_message` 同一条归一化：非法 / 空串 ⇒ None（前端按内容自动识别）。
    let lang = if kind == "code" {
        crate::protocol::normalize_render_lang(lang.as_deref())
    } else {
        None
    };
    let content = check_message_content(content)?;
    let ts = db::now_ms();
    let me = s.device_id.clone();
    // ⚠️ 名字/头像都在**拿 db 锁之前**取好：`self_display_name`/`self_avatar` 各自还要锁
    // 昵称与头像（`is_zh` 里还会再锁一次 db），持锁期间再回头锁它们就是在赌锁顺序
    // （本文件里"不能在持有 db 锁时调用 resolve_nickname"那条注释说的是同一件事）。
    let name = s.self_display_name();
    let avatar = s.self_avatar();
    let preview = crate::protocol::preview_text(kind, &content);
    let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let seq = db::next_clock(&dbc, &me).map_err(|e| format!("逻辑时钟推进失败：{e}"))?;
    // 前缀 `self-` 让它一眼可辨（日志/排障时不会与网络消息的哈希 id 混淆）
    let msg_id = format!("self-{}", Uuid::new_v4());
    let rec = MessageRecord {
        fail_code: None,
        id: 0,
        msg_id: msg_id.clone(),
        conv_id: me.clone(),
        sender_id: me.clone(),
        receiver_id: me.clone(),
        kind: kind.to_string(),
        content,
        ts,
        seq,
        status: "read".to_string(),
        mention_targets: None,
        local_id: local_id.or(Some(msg_id.clone())),
    };
    // ⚠️ `insert_message`（只落库）—— **不是** `insert_message_and_outbox`：
    // 自聊消息没有收件人，进 outbox 就永远排不掉（见上面的第 2 条）。
    let tx = dbc.unchecked_transaction().map_err(|e| e.to_string())?;
    persist_self_message(&tx, &rec, lang.as_deref())
        .map_err(|e| format!("消息写入失败：{e}"))?;
    db::insert_favorite(&tx, &Favorite {
        id: Uuid::new_v4().to_string(), msg_id: rec.msg_id.clone(), conv_id: me.clone(),
        sender_id: me.clone(), kind: rec.kind.clone(), content: rec.content.clone(), ts,
        favorited_at: ts, media_path: None, media_size: 0, available: true,
        origin: "self".to_string(), favorited: false,
    }).map_err(|e| e.to_string())?;
    // unread_inc = 0：自己发的消息不该让自己"有未读"（与 `send_message` 同口径）
    db::touch_conversation(&tx, &me, "single", &name, avatar.as_deref(), &preview, 0)
        .map_err(|e| format!("会话写入失败：{e}"))?;
    tx.commit().map_err(|e| e.to_string())?;
    drop(dbc);
    // 显式语言同样通知界面：冷却重载后从 `message_render` 补齐，但**这一次**不能等下次打开。
    if let Some(l) = lang.as_deref() {
        let _ = s.app.emit(
            "message-render-changed",
            &crate::state::RenderChangedInfo {
                msg_id: msg_id.clone(),
                kind: "code".to_string(),
                lang: Some(l.to_string()),
            },
        );
    }
    Ok(rec)
}

/// 读取会话的「当前链路」。前端聊天窗口据此显示连接图标（LAN / 桥接 / 蓝牙 + 节点数）。
///
/// **有直连时以此刻实际选路为准（hop=0）**，而不是返回"上一条消息"的快照 ——
/// 否则链路从蓝牙/中继切回局域网后，聊天头会一直显示「桥接」直到再发一条消息
/// （用户 2026-09-14 真机：两边全在局域网，却显示「已桥接」）。
/// 无直连时才回落到最后一次的快照（桥接跳数由消息路径反推，只在收发时更新）。
/// 注意返回 Result<Option<_>, _>：Tauri 要求"带引用输入的 async 命令"必须返回 Result
/// （State<'_, _> 就是引用输入）。Ok 会被自动解包，前端拿到的仍是 LinkState | null，
/// 契约不变。
#[tauri::command(async)]
pub async fn get_conv_link(
    state: State<'_, Arc<AppState>>,
    conv_id: String,
) -> Result<Option<crate::state::LinkState>, String> {
    let s = state.inner();
    if s.has_link(&conv_id).await {
        let path = crate::network::transport::inbound_path_kind(s, &conv_id).await;
        return Ok(Some(crate::state::LinkState { path, hop: 0 }));
    }
    Ok(s.conv_link
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&conv_id)
        .cloned())
}

#[tauri::command(async)]
pub async fn get_messages(
    state: State<'_, Arc<AppState>>,
    conv_id: String,
    limit: Option<i64>,
    offset: Option<i64>,
) -> Result<Vec<MessageRecord>, String> {
    let s = state.inner().clone();
    // 整段进阻塞池：这条是"打开会话/翻页"的主读，持的又是**那唯一一条** db 连接。
    // 标了 `(async)` 的同步 `fn` 仍然跑在 tokio worker 上（INV-P34），留在 worker 里等锁
    // 就是拿稀缺的 worker 去换本来就该排队的位置。
    tokio::task::spawn_blocking(move || -> Result<Vec<MessageRecord>, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let safe_limit = limit.unwrap_or(100).clamp(1, 500);
        let safe_offset = offset.unwrap_or(0).max(0);
        // 读失败要**说出来**：折叠成空列表时，界面看到的是「这个会话一条记录都没有」
        // —— 用户会以为聊天记录全没了（B1-F7）。
        db::get_messages(&dbc, &conv_id, safe_limit, safe_offset)
            .map_err(|e| format!("消息页读取失败: {e}"))
    })
    .await
    .map_err(|e| format!("消息页读取被线程池中断: {e}"))?
}

/// 一次拿到**所有群会话**的任务行，供前端折叠出「与我相关的未完成任务」蓝色徽标。
///
/// 为什么需要它而不是让前端用内存里已有的消息：会话消息缓存有上限
/// （`enforceMessageCacheBound` 会挤掉冷会话），用内存数据算徽标就等于"没缓存的群没有数字"
/// —— 那是**假状态**，比不显示更糟。这一条只把 `kind IN ('todo','todo_update')` 的原始行取回来，
/// 折叠与判定仍然只有前端 `utils/todos.ts::foldTodos` 那一份（理由见 `db::get_todo_messages_for_conns`）。
#[tauri::command(async)]
pub async fn get_group_todo_messages(
    state: State<'_, Arc<AppState>>,
    conv_ids: Vec<String>,
) -> Result<Vec<MessageRecord>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<Vec<MessageRecord>, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 群数量上限是个护栏而不是功能：调用方是会话列表，正常量级是几十；
        // 截断方向是"少算几个群的徽标"，不会算错已经算出来的那些。
        const MAX_CONVS: usize = 400;
        // A 档（INV-P36）：2026-11-02 拍板改成上抛。徽标是个计数，折成空 = 断言"没有未完成任务"，
        // 那是把一次 IO 失败说成关于用户数据的事实。前端保留上一次徽标值并给一次准确提示。
        match db::get_todo_messages_for_conns(
            &dbc,
            &conv_ids[..conv_ids.len().min(MAX_CONVS)],
        ) {
            Ok(rows) => Ok(rows),
            Err(e) => {
                if crate::logging::log_throttled("todo_badge_read_failed", 300_000) {
                    s.logger.warn(
                        "chat",
                        format!(
                            "code=TODO_BADGE_READ_FAILED 群任务徽标读取失败，上抛给界面：convs={} err={e}",
                            conv_ids.len(),
                        ),
                    );
                }
                Err(format!("群任务徽标读不出来：{e}"))
            }
        }
    })
    .await
    .map_err(|e| format!("群任务徽标读取被线程池中断: {e}"))?
}

#[tauri::command(async)]
pub async fn get_message_count(
    state: State<'_, Arc<AppState>>,
    conv_id: String,
) -> Result<i64, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<i64, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        Ok(db::count_messages(&dbc, &conv_id))
    })
    .await
    .map_err(|e| format!("消息计数读取被线程池中断: {e}"))?
}

/// 一次拿到会话的**最新一页**（打开聊天时的冷加载）。
///
/// 与 `get_messages` + `get_message_count` 的关系：这条只服务"取尾部一页"这一个场景，
/// 把那两轮串行 IPC 压成一轮；翻页仍然按 offset 走 `get_messages`（那里 total 是
/// 判"还有没有更早历史"的依据，不是顺手拿来算 offset 的）。
/// 返回正序，前端整表覆盖时不需要再倒一遍。
#[tauri::command(async)]
pub async fn get_latest_messages(
    state: State<'_, Arc<AppState>>,
    conv_id: String,
    limit: Option<i64>,
) -> Result<Vec<MessageRecord>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<Vec<MessageRecord>, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let safe_limit = limit.unwrap_or(100).clamp(1, 500);
        db::get_latest_messages(&dbc, &conv_id, safe_limit)
            .map_err(|e| format!("冷加载一页读取失败: {e}"))
    })
    .await
    .map_err(|e| format!("冷加载一页读取被线程池中断: {e}"))?
}

#[tauri::command(async)]
pub async fn get_conversations(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<Conversation>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<Vec<Conversation>, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut list =
            db::list_conversations(&dbc).map_err(|e| format!("会话列表读取失败: {e}"))?;
        // 群历史同步状态随会话摘要一起给（以 `ghsync:group:<id>` 为准，不再让前端
        // 靠 `group-history-progress` 在内存里猜）。批查只打一条 SELECT：
        // 这条命令在列表刷新时常跑，逐群点查会乘上群数。
        let group_ids: Vec<String> = list
            .iter()
            .filter_map(|c| c.id.strip_prefix("group:").map(str::to_string))
            .collect();
        let running = s
            .group_history_active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let statuses = db::group_history_statuses(&dbc, &group_ids, &running);
        for conv in &mut list {
            if let Some(gid) = conv.id.strip_prefix("group:") {
                if let Some(st) = statuses.get(gid) {
                    conv.history_status = Some((*st).to_string());
                }
            }
        }
        Ok(list)
    })
    .await
    .map_err(|e| format!("会话列表读取被线程池中断: {e}"))?
}

/// 打开会话时确保会话行存在（新加好友尚未发过消息、或群会话行还没建时，
/// 会话列表无对应项 → 左侧无法高亮选中态，任务中心「去会话」看起来"去了但没到"）。
///
/// 2026-10-25：`group:<id>` 也走这一条。此前群分支被前端跳过（直接 `Promise.resolve()`），
/// 任务中心点一个还没有会话行的群（历史同步刚补进来 / 清过会话）就只换了 `activeConv`，
/// 列表里没有可高亮的行、标题也读不到名字 —— 同一入口两种表现，根因是少建了一行。
#[tauri::command(async)]
pub async fn ensure_conversation(
    state: State<'_, Arc<AppState>>,
    friend_id: String,
) -> Result<Conversation, String> {
    let s = state.inner().clone();
    // 整段进阻塞池：里面是 peers 快照 + db 的 ensure/回读两次，全同步且**不跨 await 持锁**
    // （原来就是一段一段取锁，形状没变，只是搬离 worker —— 审计 R-18）。
    tokio::task::spawn_blocking(move || -> Result<Conversation, String> {
        let is_group = friend_id.starts_with("group:");
        // 群名只认 `groups` 表（`db::ensure_conversation` 自己会再校正一次）；
        // 单聊走昵称解析，自聊取本机资料（否则会回落到 device_id 原文）。
        let (name, avatar) = if is_group {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            let gid = friend_id.trim_start_matches("group:");
            let g = db::get_group(&dbc, gid).ok_or_else(|| {
                crate::error_codes::coded(crate::error_codes::GROUP_NOT_FOUND, "群不存在")
            })?;
            (g.name, None)
        } else if friend_id == s.device_id {
            (s.self_display_name(), s.self_avatar())
        } else {
            let name = resolve_nickname(&s, &friend_id);
            let avatar = {
                let peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
                peers.get(&friend_id).and_then(|p| p.avatar.clone())
            };
            (name, avatar)
        };
        let kind = if is_group { "group" } else { "single" };
        {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            db::ensure_conversation(&dbc, &friend_id, kind, &name, avatar.as_deref())
                .map_err(|e| e.to_string())?;
            // 回读已存在的行：会话可能早已建立且被置顶，凭空造一个 pinned=false
            // 会让前端把它当成「未置顶」从而覆盖掉用户的置顶状态。
            if let Some(mut conv) = db::get_conversation(&dbc, &friend_id) {
                // 与 `get_conversations` 同一份口径：打开会话时就把这一群的同步状态带上，
                // 免得前端在列表刷新前有一段"读不到状态"的空窗。
                if let Some(gid) = conv.id.strip_prefix("group:") {
                    let running = s
                        .group_history_active
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .contains(gid);
                    conv.history_status =
                        Some(db::group_history_status(&dbc, gid, running).to_string());
                }
                return Ok(conv);
            }
        }
        Ok(Conversation {
            id: friend_id.clone(),
            kind: kind.to_string(),
            name,
            avatar,
            last_msg: None,
            last_ts: None,
            unread: 0,
            pinned: false,
            history_status: None,
        })
    })
    .await
    .map_err(|e| format!("会话建行被线程池中断: {e}"))?
}

/// 设置会话置顶（纯本地偏好，不广播、不同步）。
#[tauri::command(async)]
pub async fn set_conversation_pinned(
    state: State<'_, Arc<AppState>>,
    conv_id: String,
    pinned: bool,
) -> Result<(), String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::set_conversation_pinned(&dbc, &conv_id, pinned).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("会话置顶写入被线程池中断: {e}"))?
}

/// 群已读批查的一行：`(成员 id, (该成员最近一条消息 id, 它的 ts))`。
/// 起名字是为了给下面那个阻塞池闭包的返回类型签名用 —— 内联写 `Result<Vec<(String, (String, i64))>, String>`
/// 会被 clippy 的 `type_complexity` 判红（形状本身不改，只是别再让签名读三遍括号）。
type MemberLastRead = (String, (String, i64));

#[tauri::command(async)]
pub async fn get_active_mention_convs(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<String>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::list_active_mention_convs(&dbc).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("读取未读提及失败：{e}"))?
}

/// 标记会话已读；单聊时向对方发送已读回执（触发对方界面的「已读绿勾」）。
#[tauri::command(async)]
pub async fn mark_read(state: State<'_, Arc<AppState>>, conv_id: String) -> Result<(), String> {
    let s = state.inner().clone();
    // 这条命令里 6 段 db 读写各自进阻塞池（审计 R-18）。逐段搬而不是整函数搬：
    // 中间那些 `try_send(...).await` / `send_read_receipt_route(...).await` 是网络等待，
    // 把它们和 db 读写合成一段就等于"持锁跨 await"（本仓 A-14 那一族自死锁的反面教材）。
    {
        let s = s.clone();
        let cid = conv_id.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            db::mark_read(&dbc, &cid).map_err(|e| {
                crate::error_codes::coded(
                    crate::error_codes::READ_STATE_WRITE_FAILED,
                    format!("已读状态写入本机数据库失败：{e}"),
                )
            })
        })
        .await
        .map_err(|e| {
            crate::error_codes::coded(
                crate::error_codes::READ_STATE_WRITE_FAILED,
                format!("已读写入被线程池中断：{e}"),
            )
        })??;
    }
    if !conv_id.starts_with("group:") {
        // 自聊（会话 id == 自己）：本机既是发送方也是接收方，没有"对方"可收回执。
        // 真发出去只会在 `pending_reads` 里留一条永远排不掉的记录（`flush_pending_reads`
        // 每次建链/心跳都会重试一次）。未读清空已经在上面做完了，这里直接返回。
        if conv_id == s.device_id {
            return Ok(());
        }
        // 通知对方：我已读到「对方最近一条消息」为止。
        // 这里不能取全会话最大 ts：一是可能取到自己发的消息，二是对方消息在本机
        // 落库时被时钟钳制过，直接回传 ts 会让对方用自己的原始时间戳匹配不上。
        // 回传 msg_id，由发送方换算成自己的本地时间戳。
        let last = {
            let s = s.clone();
            let cid = conv_id.clone();
            tokio::task::spawn_blocking(move || -> Result<Option<(String, i64)>, String> {
                let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                Ok(db::last_message_from_sender(&dbc, &cid, &cid))
            })
            .await
            .map_err(|e| format!("已读定位读取被线程池中断: {e}"))??
        };
        if let Some((msg_id, ts)) = last {
            // 同网段走直连 ReadReceipt，跨跳走定向 Gossip ChatReadReceipt。
            // try_send 返回 Ok 只代表消息进入 mpsc channel，不代表 TCP writer
            // 真正 write_frame 成功——writer_loop 可能随后发现链路已断而丢弃。
            // 因此无论结果都保留 pending：下一次心跳/建链时 flush 重发。
            let _ =
                crate::network::transport::send_read_receipt_route(&s, &conv_id, Some(msg_id), ts)
                    .await;
            {
                let mut pending = s.pending_reads.lock().unwrap_or_else(|e| e.into_inner());
                let cur = pending.entry(conv_id.clone()).or_insert(ts);
                *cur = (*cur).max(ts);
            }
            // 持久化到 DB：进程重启后 pending_reads 内存丢失时可从 DB 恢复。
            // 使用 max 语义（upsert_pending_read）保证较旧 timestamp 不覆盖较新。
            {
                let s = s.clone();
                let cid = conv_id.clone();
                tokio::task::spawn_blocking(move || -> Result<(), String> {
                    let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                    if let Err(e) = db::upsert_pending_read(&dbc, &cid, ts) {
                        crate::logging::log_write_failure(&s.logger, "upsert_pending_read", e);
                    }
                    Ok(())
                })
                .await
                .map_err(|e| format!("待发已读持久化被线程池中断: {e}"))??;
            }
        }
    } else if let Some(group_id) = conv_id.strip_prefix("group:") {
        let gid = group_id.to_string();
        let group = {
            let s = s.clone();
            let gid = gid.clone();
            tokio::task::spawn_blocking(move || -> Result<Option<Group>, String> {
                let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                Ok(db::get_group(&dbc, &gid))
            })
            .await
            .map_err(|e| format!("群成员读取被线程池中断: {e}"))??
        };
        if let Some(group) = group {
            // 单次锁内查齐全部成员的最近消息（审计 2.1h）：旧形状每成员 2 次抢锁，
            // 200 人群打开/滚动一次 = 400 次锁往返；查询本身是索引点查，一次锁持有
            // 内批查即可。发送（await）绝不持锁（全仓纪律），回执持久化再合并成一次锁。
            let lasts = {
                let s = s.clone();
                let cid = conv_id.clone();
                let mine = s.device_id.clone();
                tokio::task::spawn_blocking(move || -> Result<Vec<MemberLastRead>, String> {
                    let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                    Ok(group
                        .members
                        .iter()
                        .filter(|m| **m != mine)
                        .filter_map(|member| {
                            // 群回执同样按「该成员最近一条消息」发送，避免跨设备时钟偏差。
                            db::last_message_from_sender(&dbc, &cid, member)
                                .map(|last| (member.clone(), last))
                        })
                        .collect::<Vec<_>>())
                })
                .await
                .map_err(|e| format!("群已读定位读取被线程池中断: {e}"))??
            };
            let mut to_persist: Vec<(String, i64)> = Vec::new();
            for (member, (msg_id, last_read_ts)) in lasts {
                let msg = Message::GroupReadReceipt {
                    from: s.device_id.clone(),
                    group_id: gid.clone(),
                    last_read_ts,
                    last_read_msg_id: Some(msg_id),
                };
                let _ = crate::network::transport::try_send(&s, &member, &msg).await;
                to_persist.push((member, last_read_ts));
            }
            // 无论即时发送是否成功都持久化待发记录，由建链/Hello/心跳补发；
            // 接收端按 (group_id, reader_id) 单调去重，重复送达无副作用。
            if !to_persist.is_empty() {
                let s = s.clone();
                let gid = gid.clone();
                tokio::task::spawn_blocking(move || -> Result<(), String> {
                    let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                    for (member, ts) in &to_persist {
                        if let Err(e) = db::upsert_pending_group_read(&dbc, &gid, member, *ts) {
                            crate::logging::log_write_failure(&s.logger, "upsert_pending_group_read", e);
                        }
                    }
                    Ok(())
                })
                .await
                .map_err(|e| format!("群待发已读持久化被线程池中断: {e}"))??;
            }
        }
    }
    Ok(())
}

/// 删除本地会话与全部消息（聊天记录清理）。
/// 仅删本地：不影响对方、不广播；前端负责二次确认弹窗。
/// 群聊同样支持（删除 group:xxx 会话及全部消息）。
#[tauri::command(async)]
pub async fn delete_conversation(
    state: State<'_, Arc<AppState>>,
    conv_id: String,
) -> Result<(), String> {
    let s = state.inner().clone();
    // 删单聊前先取消在途发送；群文件不走 file_transfers，跳过。
    if !conv_id.starts_with("group:") {
        crate::commands::cancel_send_transfers_for_peer(&s, &conv_id);
    }
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        // 群会话删除时写删除边界：其他成员保留的历史重放不得回灌本机。
        // 边界记录当前逻辑序号，而非墙上时钟。
        if let Some(gid) = conv_id.strip_prefix("group:") {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            let boundary = db::get_clock(&dbc, &conv_id);
            db::set_clear_boundary(&dbc, gid, boundary).map_err(|e| e.to_string())?;
        }
        {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            db::delete_conversation(&dbc, &conv_id).map_err(|e| e.to_string())?;
        }
        // 旧入口同样要回收消息独占的受管副本；收藏/群资产由引用检查保护。
        collect_retired_files(&s);
        Ok(())
    })
    .await
    .map_err(|e| format!("会话删除被线程池中断: {e}"))?
}

/// 任务中心（统一后台任务列表）里"消息还没送到对端"那一类行。
///
/// 起点是补发队列（`outbox` / `group_outbox`），读法与为什么不是从 `messages.status`
/// 起查，都写在 `db::list_pending_message_operations` 那段注释里（一处说一次）。
///
/// `peer_offline` 只能在这里填：链路是内存里的事实，而"能不能发"的判据必须是
/// `flush_pending_files` 用的那一条 `has_link` —— 前端拿到的 `peers` 是"发现过的邻居"，
/// 按它判会把"刚掉线的对端"说成在线（用户看到的就是一句假的"发送中"）。
///
/// ⚠️ 整段读库走 `spawn_blocking`（INV-P34 的棘轮判据 `worker_bound_heavy_commands_do_not_grow`
/// 会点名把 SQLite 留在 tokio worker 上的命令，加一条就红）：与 `get_transfers` 同一形状 ——
/// 持锁的 SQLite 读挪出 worker，链路判据（`await`）留在外面。
#[tauri::command(async)]
pub async fn get_pending_message_operations(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<db::PendingMessageOp>, String> {
    let s = state.inner().clone();
    let s_db = s.clone();
    let mut ops = tokio::task::spawn_blocking(move || -> Result<Vec<db::PendingMessageOp>, String> {
        let dbc = s_db.db.lock().unwrap_or_else(|e| e.into_inner());
        db::list_pending_message_operations(&dbc, db::MESSAGE_OPS_LIMIT).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("消息补发队列读取被线程池中断: {e}"))??;
    for row in &mut ops {
        if let Some(peer) = row.peer_id.as_deref() {
            row.peer_offline = !s.has_link(peer).await;
        }
    }
    Ok(ops)
}


#[cfg(test)]
mod send_lang_persistence_tests {
    use super::*;
    use rusqlite::Connection;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::SCHEMA).unwrap();
        conn
    }

    /// 落库测试用的会话投影（静默形状：只确保会话行存在，不动未读/预览）。
    ///
    /// 这些用例验的是**语言落库**这条线，顶不顶会话不在断言范围内；
    /// 用静默形状就不会把会话摘要卷进来，让"lang 有没有落库"保持干净。
    fn test_projection() -> db::ConversationProjection {
        db::ConversationProjection::Ensure {
            kind: "single",
            name: "peer-a".into(),
            avatar: None,
        }
    }

    fn rec(msg_id: &str, kind: &str, seq: i64, status: &str) -> MessageRecord {
        MessageRecord {
            id: 0,
            msg_id: msg_id.to_string(),
            conv_id: "peer-a".to_string(),
            sender_id: "me".to_string(),
            receiver_id: "peer-a".to_string(),
            kind: kind.to_string(),
            content: "fn main() {}".to_string(),
            ts: 1000,
            seq,
            status: status.to_string(),
            mention_targets: None,
            local_id: None,
            fail_code: None,
        }
    }

    /// Hold 分支：消息停在 `sending`、outbox 里那一行就是它的终态起点；lang 必须已经落库。
    #[test]
    fn hold_branch_persists_lang_roundtrip() {
        let conn = db();
        let r = rec("m-hold", "code", 7, "sending");
        persist_outgoing(&conn, &r, "peer-a", "{}", Some("rust"), &test_projection()).unwrap();
        assert_eq!(
            db::get_message_render_lang(&conn, "m-hold").as_deref(),
            Some("rust")
        );
    }

    /// 自聊分支：不进 outbox，但同样要落库（`insert_self_message` 走的就是这个 helper）。
    #[test]
    fn self_chat_persists_lang_roundtrip() {
        let conn = db();
        let r = rec("m-self", "code", 3, "sent");
        persist_self_message(&conn, &r, Some("typescript")).unwrap();
        assert_eq!(
            db::get_message_render_lang(&conn, "m-self").as_deref(),
            Some("typescript")
        );
    }

    /// 重发：语言从库里读回并进信封，而不是重新猜。
    #[test]
    fn resend_carries_stored_lang() {
        let conn = db();
        let r = rec("m-resend", "code", 9, "failed");
        persist_outgoing(&conn, &r, "peer-a", "{}", Some("rust"), &test_projection()).unwrap();
        let (lang, plaintext) = stored_lang_and_plaintext(&conn, &r);
        assert_eq!(lang.as_deref(), Some("rust"));
        assert!(
            plaintext.contains("\"lang\":\"rust\""),
            "信封里必须带 lang: {plaintext}"
        );
    }

    /// 文本消息不写渲染表（空 lang = 自动识别，不是"未知语言"）。
    #[test]
    fn text_message_never_pins_lang() {
        let conn = db();
        let r = rec("m-text", "text", 1, "sent");
        persist_outgoing(&conn, &r, "peer-a", "{}", Some("rust"), &test_projection()).unwrap();
        assert_eq!(db::get_message_render_lang(&conn, "m-text"), None);
    }
}
