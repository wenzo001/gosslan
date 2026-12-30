// 职责边界：
// - 单条/多条消息的本地删除（**硬删** `DELETE FROM messages`，只删本机、对方照常保留；
//   范围限 Bubble 类，见下面「为什么只删 Bubble」。本仓没有 `deleted_at` 软删列——
//   这一句 2026-11-02 前写的是「标记 deleted_at 而非硬删」，与实现相反，属于"注释在说反话"那族）
// ---------------- 单条/多条消息的本地删除 ----------------

/// 本地删除若干条消息（微信语义：**只删本机**，对方那边照常保留）。返回实际删除条数。
///
/// ## 为什么只删 Bubble
/// `system` / `recalled` 也是 Bubble（时间线上占一行），可以删；而 Silent（回应/撤回/置顶）
/// 与 Card（公告/任务/投票）**不在可删范围内** —— 它们不是"聊天内容"，删掉会让聚合视图
/// （置顶条、投票结果、任务面板）凭空缺一块。UI 侧本来也只允许勾选时间线上的消息，
/// 这里是第二道闸门。
///
/// ## 连带处理（少一样都会留下用户看得见的错状态）
/// · `outbox` / `group_outbox`：队列里若还留着这些 msg_id，删完消息后它们仍会被补发 ——
///   用户会看到"我删掉的消息又冒出来了"；
/// · 会话摘要 `last_msg` / `last_ts`：删掉的正好是末条时，列表会停在一条已不存在的消息上；
/// · 未读计数：只做"不超过剩余条数"的收敛（本地没有单聊已读水位，精确重算无从谈起，
///   但至少不会出现"删光了还挂着 5 条未读"）。
///
/// 媒体副本不在这个事务里删：消息删除触发器只把受管副本标为 `retired`，命令层随后
/// `collect_retired_files` 按收藏/共享/在途引用复查后再回收（收藏是独立副本，不受影响）。
/// 已读水位（`pending_reads` / `group_reads`）不动 —— 它们是"读到哪个时间点"，不指向具体消息。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeleteMode {
    /// 用户显式删除消息：取消尚未完成的文件传输（这是用户明确要停掉这一单）。
    User,
    /// 清空聊天记录：历史可以删，**正在传输的文件不能被取消**；在途单保留队列/台账与
    /// 受管资源，等传输真正终态后再由回收器复核。群文件资产不随清空聊天消失。
    HistoryCleanup,
}

fn file_transfer_still_active(conn: &Connection, transfer_id: &str) -> bool {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM file_outbox WHERE transfer_id=?1)
             OR EXISTS(
                  SELECT 1 FROM file_transfers
                   WHERE id=?1 AND status NOT IN ('done','cancelled','failed')
                )",
        params![transfer_id],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(true)
}

pub fn delete_messages(conn: &Connection, msg_ids: &[String]) -> Result<usize> {
    delete_messages_with_mode(conn, msg_ids, DeleteMode::User)
}

/// 清空历史专用：在途文件保留 outbox/file_transfers，群文件资产整条保留。
pub fn delete_messages_preserving_inflight(
    conn: &Connection,
    msg_ids: &[String],
) -> Result<usize> {
    delete_messages_with_mode(conn, msg_ids, DeleteMode::HistoryCleanup)
}

pub fn delete_messages_with_mode(
    conn: &Connection,
    msg_ids: &[String],
    mode: DeleteMode,
) -> Result<usize> {
    if msg_ids.is_empty() {
        return Ok(0);
    }
    let bubble = crate::protocol::sql_kind_list(&[], |c| c == crate::protocol::KindClass::Bubble);
    let ph = vec!["?"; msg_ids.len()].join(",");
    let tx = conn.unchecked_transaction()?;

    // 受影响会话必须在**删除前**取（删完就查不到它属于谁了）
    let convs: Vec<String> = {
        let sql = format!(
            "SELECT DISTINCT conv_id FROM messages WHERE msg_id IN ({ph}) AND kind IN ({bubble})"
        );
        let mut stmt = tx.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(msg_ids.iter()), |r| r.get::<_, String>(0))?;
        rows.filter_map(|r| r.ok()).collect()
    };

    let deleted = tx.execute(
        &format!("DELETE FROM messages WHERE msg_id IN ({ph}) AND kind IN ({bubble})"),
        params_from_iter(msg_ids.iter()),
    )?;
    tx.execute(
        &format!("DELETE FROM outbox WHERE msg_id IN ({ph})"),
        params_from_iter(msg_ids.iter()),
    )?;
    tx.execute(
        &format!("DELETE FROM group_outbox WHERE msg_id IN ({ph})"),
        params_from_iter(msg_ids.iter()),
    )?;
    tx.execute(
        &format!("DELETE FROM mention_receipts WHERE msg_id IN ({ph})"),
        params_from_iter(msg_ids.iter()),
    )?;
    tx.execute(
        &format!("DELETE FROM pending_group_recalls WHERE target_msg_id IN ({ph})"),
        params_from_iter(msg_ids.iter()),
    )?;
    // 文件消息的队列**按 transfer_id 建键**（`file_outbox.transfer_id`、
    // `group_files.transfer_id`），按 msg_id 删不到 ⇒ 删掉一条"发送中"的文件消息后，
    // 下一次建链/心跳仍会把整份文件推给对方（用户看到的是"删了还在传"）。
    // 与 `delete_conversation` 同一条收口：队列行清掉 + 传输行落取消墓碑，群文件走
    // 既有的"整单取消"（成员行 + 聚合行同事务）。
    for msg_id in msg_ids {
        if let Some(tid) = msg_id.strip_prefix("file-") {
            if mode == DeleteMode::HistoryCleanup && file_transfer_still_active(&tx, tid) {
                // P0-02：清空历史不是“取消文件传输”。保留 outbox 与 transfer 台账，
                // 让发送/接收继续跑完；删消息触发器只会把受管副本标 retired，后续回收
                // 会因 file_outbox/活动 transfer 引用而保留它，直到传输终态。
                continue;
            }
            tx.execute(
                "DELETE FROM file_outbox WHERE transfer_id = ?1",
                params![tid],
            )?;
            tx.execute(
                "UPDATE file_transfers SET status = 'cancelled', cancel_terminal = 1
                 WHERE id = ?1 AND status <> 'done'",
                params![tid],
            )?;
        } else if let Some(tid) = msg_id.strip_prefix("gfile-") {
            if mode == DeleteMode::HistoryCleanup {
                // 群文件是群资产，不在「清空聊天记录」的删除范围内（见 Gosslan 05）；
                // 尤其不能取消正在进行的群文件传输。
                continue;
            }
            cancel_group_file_recipients(&tx, tid)?;
            mark_group_file_cancelled(&tx, tid)?;
        }
    }

    tx.execute(&format!("DELETE FROM message_render WHERE msg_id IN ({ph})"), params_from_iter(msg_ids.iter()))?;
    for conv_id in &convs {
        refresh_conversation_summary(&tx, conv_id)?;
    }
    tx.commit()?;
    Ok(deleted)
}

/// 重算会话的末条摘要与未读（删消息、撤回之后都要调用）。
///
/// 预览文案走 `protocol::preview_text` —— 与发送时的口径**同一份实现**，
/// 否则会出现"删掉末条后列表里显示的摘要格式与平时不一样"这种漂移。
///
/// ⚠️ **撤回也必须调它**：`messages.content` 清空了，但会话列表那一行读的是
/// `conversations.last_msg`（存储列），不重算就是"正文已撤回、预览还挂着原文"。
/// 未读收敛（`MIN(unread, remaining)`）顺带在这同一条 SQL 里。
pub fn refresh_conversation_summary(conn: &Connection, conv_id: &str) -> Result<()> {
    let bubble = crate::protocol::sql_kind_list(&[], |c| c == crate::protocol::KindClass::Bubble);
    let last: Option<(String, String, i64)> = conn
        .query_row(
            &format!(
                "SELECT kind, content, ts FROM messages
                 WHERE conv_id = ?1 AND kind IN ({bubble})
                 ORDER BY ts DESC, id DESC LIMIT 1"
            ),
            params![conv_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let remaining: i64 = conn.query_row(
        &format!("SELECT COUNT(*) FROM messages WHERE conv_id = ?1 AND kind IN ({bubble})"),
        params![conv_id],
        |r| r.get(0),
    )?;
    match last {
        Some((kind, content, ts)) => {
            conn.execute(
                "UPDATE conversations SET last_msg = ?2, last_ts = ?3, unread = MIN(unread, ?4)
                 WHERE id = ?1",
                params![
                    conv_id,
                    crate::protocol::preview_text(&kind, &content),
                    ts,
                    remaining
                ],
            )?;
        }
        // 全删光了：摘要与未读一起清空（否则列表上会留一条指向空会话的行）
        None => {
            conn.execute(
                "UPDATE conversations SET last_msg = NULL, last_ts = NULL, unread = 0 WHERE id = ?1",
                params![conv_id],
            )?;
        }
    }
    Ok(())
}
