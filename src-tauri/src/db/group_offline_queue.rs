// 职责边界：
// - 群消息离线补发队列（flush_group_outbox）
// ---------------- 群消息离线补发队列 ----------------

/// 各收件人共用同一份签名信封。只在本机重封，绝不分发旧钥；附件由原发送者投递时签名。
fn reseal_group_outbox_in_tx(
    tx: &rusqlite::Transaction<'_>, group_id: &str, old: &[u8; 32], new: &[u8; 32],
    recover_with_new: bool,
) -> Result<()> {
    use crate::protocol::{GossipKind, Message};
    use base64::{engine::general_purpose::STANDARD, Engine};
    let ids = {
        let mut stmt = tx.prepare(
            "SELECT DISTINCT msg_id FROM group_outbox WHERE group_id=?1 AND status IN ('pending','cancelled','failed')",
        )?;
        let rows = stmt.query_map([group_id], |row| row.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>>>()?
    };
    for id in ids {
        let payload: Option<String> = tx.query_row(
            "SELECT payload FROM group_outbox WHERE group_id=?1 AND msg_id=?2 AND status IN ('pending','cancelled','failed') LIMIT 1",
            params![group_id, id], |row| Ok(row.get_ref(0)?.as_str().ok().map(str::to_owned)),
        )?;
        let replacement = (|| {
            let Message::Gossip { mut envelope } = serde_json::from_str(payload.as_deref()?).ok()? else { return None };
            if envelope.kind != GossipKind::Group || !envelope.encrypted
                || envelope.group_id.as_deref() != Some(group_id) || envelope.message_id != id {
                return None;
            }
            let body = envelope.group_reseal.as_ref().map_or(&envelope.payload, |v| &v.0);
            let sealed_raw = STANDARD.decode(body).ok()?;
            let clear = match crate::crypto::open_symmetric(old, &sealed_raw) {
                Some(clear) => clear,
                // 从签名状态恢复群钥：本地旧的 `gk:` 可能是错误/损坏的钥，待发消息却仍用
                // 恢复钥（或更早的有效钥）封着。旧钥解不开时再试恢复钥，避免把有效队列误判损坏。
                None if recover_with_new => crate::crypto::open_symmetric(new, &sealed_raw)?,
                None => return None,
            };
            let sealed = crate::crypto::seal_symmetric(new, &clear)?;
            envelope.group_reseal = Some((STANDARD.encode(sealed), String::new()));
            serde_json::to_string(&Message::Gossip { envelope }).ok()
        })();
        if let Some(replacement) = replacement {
            tx.execute(
                "UPDATE group_outbox SET payload=?3 WHERE group_id=?1 AND msg_id=?2
                 AND status IN ('pending','cancelled','failed')",
                params![group_id, id, replacement],
            )?;
        } else {
            tx.execute(
                "UPDATE group_outbox SET status='failed' WHERE group_id=?1 AND msg_id=?2 AND status='pending'",
                params![group_id, id],
            )?;
            finish_corrupt_group_message(tx, &id)?;
        }
    }
    Ok(())
}

fn finish_corrupt_group_message(tx: &rusqlite::Transaction<'_>, id: &str) -> Result<()> {
    tx.execute(
        "UPDATE messages SET status='failed' WHERE msg_id=?1 AND status IN ('sent','sending')
         AND NOT EXISTS (SELECT 1 FROM group_outbox WHERE msg_id=?1 AND status IN ('pending','delivered'))",
        [id],
    )?;
    Ok(())
}

/// 仅隔离取批时看到的损坏版本，避免覆盖并发重封和已经收到的回执。
pub(crate) fn quarantine_group_outbox(conn: &Connection, id: i64, payload: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    if tx.execute(
        "UPDATE group_outbox SET status='failed' WHERE id=?1 AND status='pending'
         AND (payload=?2 OR (typeof(payload)<>'text' AND ?2=''))", params![id, payload],
    )? > 0 {
        let msg_id: String = tx.query_row("SELECT msg_id FROM group_outbox WHERE id=?1", [id], |r| r.get(0))?;
        finish_corrupt_group_message(&tx, &msg_id)?;
    }
    tx.commit()
}

/// 幂等写入一条群消息离线投递记录。`(msg_id, peer_id)` 唯一，
/// 重复写入不会产生第二行。
pub fn insert_group_outbox(
    conn: &Connection,
    msg_id: &str,
    group_id: &str,
    peer_id: &str,
    payload: &str,
) -> Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO group_outbox(msg_id, group_id, peer_id, payload, created_at)
         VALUES(?1, ?2, ?3, ?4, ?5)",
        params![msg_id, group_id, peer_id, payload, now_ms()],
    )?;
    Ok(())
}

/// 取某成员的待补发群消息（只取 `pending`；墓碑不参与 flush）。
#[allow(dead_code)] // 完整视图：测试 / 诊断用；生产 flush 走 `list_group_outbox_batch` 限流
pub fn list_group_outbox(conn: &Connection, peer_id: &str) -> Result<Vec<(i64, String)>> {
    list_group_outbox_batch(conn, peer_id, i64::MAX)
}

/// 单次群 flush 每对端最多补发多少条（2026-11-27，与单聊 `OUTBOX_FLUSH_BATCH` 同口径）。
pub const GROUP_OUTBOX_FLUSH_BATCH: i64 = 200;

pub(crate) fn group_outbox_delivery_current(
    conn: &Connection, id: i64, group: &str, peer: &str, me: &str, payload: &str,
) -> Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM group_outbox o
         JOIN group_members p ON p.group_id=o.group_id AND p.device_id=o.peer_id
         JOIN group_members m ON m.group_id=o.group_id AND m.device_id=?4
         WHERE o.id=?1 AND o.group_id=?2 AND o.peer_id=?3 AND o.status='pending' AND o.payload=?5)",
        params![id, group, peer, me, payload], |row| row.get(0),
    )
}

pub fn list_group_outbox_batch(
    conn: &Connection,
    peer_id: &str,
    limit: i64,
) -> Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT id, payload FROM group_outbox
          WHERE peer_id = ?1 AND status = 'pending' ORDER BY id LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![peer_id, limit], |r| {
        Ok((r.get(0)?, r.get_ref(1)?.as_str().unwrap_or_default().to_owned()))
    })?;
    rows.collect()
}

/// 群 outbox 的只读投影：某成员这一格的状态。
///
/// `Ok(None)` = 没有这一行（重复/伪造 Ack，可以按 Duplicate 处理）；
/// `Err` = 读库失败（调用方必须返回错误让清扫器重来，不许当成「没有这一行」）。
pub fn group_outbox_row_status(
    conn: &Connection,
    msg_id: &str,
    peer_id: &str,
) -> Result<Option<String>> {
    conn.query_row(
        "SELECT status FROM group_outbox WHERE msg_id = ?1 AND peer_id = ?2",
        params![msg_id, peer_id],
        |r| r.get(0),
    )
    .optional()
}

/// 群 outbox 的只读投影：一条消息的四类行数（每成员台账的计数）。
/// 四格互斥且求和 = 这条消息在台账里的行数；没有行时四格都是 0。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct GroupOutboxCounts {
    pub pending: i64,
    pub delivered: i64,
    pub cancelled: i64,
    pub failed: i64,
}

pub fn group_outbox_counts(conn: &Connection, msg_id: &str) -> Result<GroupOutboxCounts> {
    conn.query_row(
        "SELECT
           COALESCE(SUM(CASE WHEN status = 'pending'   THEN 1 ELSE 0 END), 0),
           COALESCE(SUM(CASE WHEN status = 'delivered' THEN 1 ELSE 0 END), 0),
           COALESCE(SUM(CASE WHEN status = 'cancelled' THEN 1 ELSE 0 END), 0),
           COALESCE(SUM(CASE WHEN status = 'failed'    THEN 1 ELSE 0 END), 0)
         FROM group_outbox WHERE msg_id = ?1",
        params![msg_id],
        |r| {
            Ok(GroupOutboxCounts {
                pending: r.get(0)?,
                delivered: r.get(1)?,
                cancelled: r.get(2)?,
                failed: r.get(3)?,
            })
        },
    )
}

// ---------------- 群 Ack 的写门（纯判据） ----------------
//
// 三组状态：Ack 能把哪些台账格落成 delivered、Ack 不许覆盖哪些消息状态、哪些消息状态
// 要保住 delivered 墓碑。集合写在这里、SQL 由 `sql_in` / `sql_not_in` / `quote_statuses`
// 生成 —— 生成结果与原先手写的逐字等价。特征测试 `group_ack_doors_pin_every_status`
// 逐状态钉住每扇门的结论；`lib_delivery_shape_tests` 钉住墓碑集合的成员与顺序。

/// 一次真实 Ack 能把哪些台账格推进到 `delivered`（已是 delivered 的另按 Duplicate 处理）。
/// cancelled/failed 也在内：它们本身就是"没送到"的结论，真实 Ack 是**迟到但确凿**的反证。
const GROUP_OUTBOX_ACK_SETTLEABLE: [&str; 3] = ["pending", "cancelled", "failed"];

/// 成员 Ack 不许覆盖的消息状态：已读 / 已送达 / 已撤回 / 已取消 —— 都比"某个成员收到"
/// 更权威，Ack 只改台账行。
const GROUP_ACK_MESSAGE_WRITE_BLOCKED: [&str; 5] = [
    "read",
    "delivered",
    "recalled",
    "cancelled",
    "partial_cancelled",
];

/// 保 `delivered` 墓碑的消息状态：已取消要显示"已取消（对方已收到）"，已判失败则要挡住
/// "整条重发"的误判（本端以为没送出去，其实他收到了）。
const GROUP_ACK_TOMBSTONE_KEEP: [&str; 3] = ["cancelled", "partial_cancelled", "failed"];

/// 群取消改写消息行时不许覆盖的状态：已撤回 / 已读比"取消剩余成员"更权威。
const GROUP_CANCEL_MESSAGE_WRITE_BLOCKED: [&str; 2] = ["recalled", "read"];

/// GroupAck 的处理结论：调用方据此决定 emit 哪个事件。
#[derive(Debug, PartialEq, Eq)]
pub enum GroupAckOutcome {
    /// 原行 pending → delivered：正常送达。
    Applied,
    /// 原行已取消/已放弃，但对方仍然 Ack 了：改台账；消息状态一般**不**推进（INV-P26）。
    ///
    /// 唯一例外（决定 2，2026-11-04，事实优先）：消息已判 `failed` 时，迟到的真实 Ack
    /// 也把 `messages.status` 推进成 `delivered` —— `message_promoted = true`。
    /// 这时调用方要额外推进前端消息状态（否则列表仍是失败、气泡已是送达）。
    LateApplied { message_promoted: bool },
    /// 行已是 delivered 或无行（重复/伪造 Ack）：不 emit、不重复写。
    Duplicate,
}

/// GroupAck 的**原子收尾**（2026-10-25 每成员台账）：
/// 验证该成员的行存在 → 条件置 `delivered` → 仅当原行是 pending 时推进消息状态 →
/// 按条件清理 delivered 墓碑。全部在同一事务。
///
/// 为什么不能再删行：删掉之后无法回答“谁已收/谁没收到”，取消与补发都会失去依据。
/// 迟到 Ack 一般只更新行（`LateApplied`），消息停在 cancelled/partial_cancelled（INV-P26）；
/// 例外是「消息已判 `failed`」（决定 2）：迟到的真实 Ack 说明本端判死的结论错了 ——
/// 消息也推进成 `delivered`，让会话列表与气泡同源；同时**保留**那一格 delivered 墓碑，
/// 它是「本端判过失败、对方后来仍收到」的唯一证据（`created_at` 仍在，可回溯原时间）。
pub fn ack_group_delivered(
    conn: &Connection,
    msg_id: &str,
    peer_id: &str,
) -> Result<GroupAckOutcome> {
    let tx = conn.unchecked_transaction()?;
    let Some(prior) = group_outbox_row_status(&tx, msg_id, peer_id)? else {
        return Ok(GroupAckOutcome::Duplicate);
    };
    if prior == "delivered" {
        return Ok(GroupAckOutcome::Duplicate);
    }
    let sql = format!(
        "UPDATE group_outbox SET status = 'delivered'
          WHERE msg_id = ?1 AND peer_id = ?2 AND {}",
        sql_in("status", &GROUP_OUTBOX_ACK_SETTLEABLE)
    );
    tx.execute(&sql, params![msg_id, peer_id])?;
    let message_promoted = if prior == "pending" {
        let sql = format!(
            "UPDATE messages SET status = 'delivered'
              WHERE msg_id = ?1 AND {}",
            sql_not_in("status", &GROUP_ACK_MESSAGE_WRITE_BLOCKED)
        );
        tx.execute(&sql, params![msg_id])?;
        false
    } else {
        // 决定 2（2026-11-04，事实优先）：只有「群消息已判 failed」这一格允许
        // failed → delivered。`WHERE status = 'failed'` 把作用域钉死：已读 / 已撤回 /
        // 已取消 / 部分取消一个字都不动；其余 `NOT IN (...)` 门也完全不变。
        let promoted = tx.execute(
            "UPDATE messages SET status = 'delivered' WHERE msg_id = ?1 AND status = 'failed'",
            params![msg_id],
        )?;
        promoted > 0
    };
    // delivered 墓碑只在「没有其它非 delivered 行、且消息不是取消/失败态」时删除。
    // 已取消的消息保留它，用来显示「已取消（对方已收到）」；已判失败的消息也保留 ——
    // 那意味着「本端以为没送出去，其实他收到了」，这条证据必须挡住"整条重发"的误判。
    // 决定 2 刚把消息从 failed 推进成 delivered 时**更必须保留**：墓碑就是那次判死的证据。
    if !message_promoted {
        let sql = format!(
            "DELETE FROM group_outbox
              WHERE msg_id = ?1 AND status = 'delivered'
                AND NOT EXISTS (
                    SELECT 1 FROM group_outbox g
                     WHERE g.msg_id = ?1 AND g.status <> 'delivered'
                )
                AND (SELECT status FROM messages WHERE msg_id = ?1)
                    NOT IN ({})",
            quote_statuses(&GROUP_ACK_TOMBSTONE_KEEP)
        );
        tx.execute(&sql, params![msg_id])?;
    }
    tx.commit()?;
    Ok(if prior == "pending" {
        GroupAckOutcome::Applied
    } else {
        GroupAckOutcome::LateApplied { message_promoted }
    })
}

/// 取消一条群消息的**剩余 pending 成员**（2026-10-25 每成员台账）。
///
/// 与旧实现的区别：判据不再是 `messages.status`，而是**台账行**。只要还有 pending 行，
/// 即使消息已经被某个成员 Ack 推成 `delivered`，也允许取消剩余成员，并落
/// `partial_cancelled`。已 delivered 的行保持不变；迟到 Ack 只改行、不改消息状态。
#[derive(Debug, PartialEq, Eq)]
pub enum GroupMessageCancelOutcome {
    Cancelled { delivered: i64, cancelled: i64 },
    PartiallyCancelled { delivered: i64, cancelled: i64 },
    AlreadyCancelled { delivered: i64, cancelled: i64 },
    AlreadyDelivered { delivered: i64, remaining: i64 },
    AlreadyFailed,
    Rejected,
    NotFound,
}

pub fn cancel_queued_group_message(
    conn: &Connection,
    msg_id: &str,
) -> Result<GroupMessageCancelOutcome> {
    let tx = conn.unchecked_transaction()?;
    let status: Option<String> = tx
        .query_row(
            "SELECT status FROM messages WHERE msg_id = ?1",
            params![msg_id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(status) = status else {
        return Ok(GroupMessageCancelOutcome::NotFound);
    };
    let counts = group_outbox_counts(&tx, msg_id)?;
    let GroupOutboxCounts {
        pending,
        delivered,
        cancelled,
        failed,
    } = counts;
    let next_status = match group_cancel_verdict(
        &status,
        GroupCancelCounts {
            pending,
            delivered,
            cancelled,
            failed,
        },
    ) {
        GroupCancelVerdict::NotFound => return Ok(GroupMessageCancelOutcome::NotFound),
        GroupCancelVerdict::Rejected => return Ok(GroupMessageCancelOutcome::Rejected),
        GroupCancelVerdict::AlreadyCancelled => {
            return Ok(GroupMessageCancelOutcome::AlreadyCancelled { delivered, cancelled })
        }
        GroupCancelVerdict::AlreadyDelivered { remaining } => {
            return Ok(GroupMessageCancelOutcome::AlreadyDelivered {
                delivered,
                remaining,
            })
        }
        GroupCancelVerdict::AlreadyFailed => {
            return Ok(GroupMessageCancelOutcome::AlreadyFailed)
        }
        GroupCancelVerdict::Cancel { next_status } => next_status,
    };
    tx.execute(
        "UPDATE group_outbox SET status = 'cancelled'
          WHERE msg_id = ?1 AND status = 'pending'",
        params![msg_id],
    )?;
    // 群消息例外：delivered 只代表“至少一人已收”，允许被 partial_cancelled 覆盖；
    // 但 recalled/read 仍然不能被取消改写。
    let sql = format!(
        "UPDATE messages SET status = ?2
          WHERE msg_id = ?1 AND {}",
        sql_not_in("status", &GROUP_CANCEL_MESSAGE_WRITE_BLOCKED)
    );
    tx.execute(&sql, params![msg_id, next_status])?;
    tx.commit()?;
    let cancelled_after = cancelled + pending;
    Ok(if delivered > 0 {
        GroupMessageCancelOutcome::PartiallyCancelled {
            delivered,
            cancelled: cancelled_after,
        }
    } else {
        GroupMessageCancelOutcome::Cancelled {
            delivered,
            cancelled: cancelled_after,
        }
    })
}

/// 清扫器逐行放弃：只把仍为 pending 的行置 `failed`（不删，保留“谁没收到”的证据）。
pub fn mark_group_outbox_failed(conn: &Connection, msg_id: &str, peer_id: &str) -> Result<usize> {
    conn.execute(
        "UPDATE group_outbox SET status = 'failed'
          WHERE msg_id = ?1 AND peer_id = ?2 AND status = 'pending'",
        params![msg_id, peer_id],
    )
}

/// 一条消息的 delivered / cancelled 行数（清扫器判断“还能不能整条落 failed”）。
/// 走同一条只读投影，保证两处数的是同一批行。
pub fn group_outbox_progress_counts(conn: &Connection, msg_id: &str) -> Result<(i64, i64)> {
    let counts = group_outbox_counts(conn, msg_id)?;
    Ok((counts.delivered, counts.cancelled))
}

/// 一条消息在台账里还有没有**任何**行（不论状态）。
///
/// 补发命令用它区分两种"没有可补发的 cancelled 行"：
/// · 台账空 = 升级前发出的历史消息（没有身份可复用，只能整条重发）；
/// · 只剩 failed 行 = 本端已经放弃的那批成员（**不许**退回整条重发 —— 那会让
///   对端收到一条重复内容，而"放弃"被默默说成"重发了"）。
pub fn group_outbox_has_rows(conn: &Connection, msg_id: &str) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM group_outbox WHERE msg_id = ?1",
        params![msg_id],
        |r| r.get(0),
    )?;
    Ok(n > 0)
}

/// 把一条消息里所有 `cancelled` 行重置为 pending（补发）。返回重置行数。
///
/// 只动 cancelled：delivered/failed 是证据或已放弃，不得复活。
/// `created_at` 必须刷新为 now —— 否则清扫器会把刚补发的旧行当成年迈行立即判死。
pub fn resend_cancelled_group_rows(conn: &Connection, msg_id: &str, now: i64) -> Result<usize> {
    // 队列行与消息状态**同一事务**：`set_message_status` 现在把 `cancelled` 当硬终态
    // （迟到写不许把用户的取消撤销），所以这条合法复活路径必须先把 messages 推回
    // `sending` —— 否则调用方随后的 `set_message_status("sent")` 会被守卫挡成 0 行，
    // 队列已在补发、气泡却永远停在「已取消」。
    let tx = conn.unchecked_transaction()?;
    let flipped = tx.execute(
        "UPDATE group_outbox SET status = 'pending', created_at = ?2
          WHERE msg_id = ?1 AND status = 'cancelled'",
        params![msg_id, now],
    )?;
    if flipped > 0 {
        tx.execute(
            "UPDATE messages SET status = 'sending'
              WHERE msg_id = ?1 AND status IN ('cancelled', 'partial_cancelled')",
            params![msg_id],
        )?;
    }
    tx.commit()?;
    Ok(flipped)
}

/// 补发时要知道哪些成员当前还有 pending 行（用于在线立即发/离线等上线）。
pub fn list_group_pending_peers(conn: &Connection, msg_id: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT peer_id FROM group_outbox
          WHERE msg_id = ?1 AND status = 'pending' ORDER BY peer_id",
    )?;
    let rows = stmt.query_map(params![msg_id], |r| r.get::<_, String>(0))?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

/// 一条群消息的成员级投递摘要（气泡角标用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupDeliverySummary {
    pub msg_id: String,
    pub delivered: i64,
    pub pending: i64,
    pub cancelled: i64,
    pub failed: i64,
}

/// 取一个会话里**还有非 delivered 行**的消息摘要（按 msg_id 分组）。
///
/// delivered 墓碑在“没有其它非 delivered 行”时已被即时删除，所以这里的结果天然很小；
/// 不用分页，也不会扫到正常完成的消息。
pub fn group_message_delivery_summaries(
    conn: &Connection,
    conv_id: &str,
) -> Result<Vec<GroupDeliverySummary>> {
    let mut stmt = conn.prepare(
        "SELECT g.msg_id,
                COALESCE(SUM(CASE WHEN g.status = 'delivered' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN g.status = 'pending'   THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN g.status = 'cancelled' THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN g.status = 'failed'    THEN 1 ELSE 0 END), 0)
           FROM group_outbox g
           JOIN messages m ON m.msg_id = g.msg_id
          WHERE m.conv_id = ?1
          GROUP BY g.msg_id
          ORDER BY g.msg_id",
    )?;
    let rows = stmt.query_map(params![conv_id], |r| {
        Ok(GroupDeliverySummary {
            msg_id: r.get(0)?,
            delivered: r.get(1)?,
            pending: r.get(2)?,
            cancelled: r.get(3)?,
            failed: r.get(4)?,
        })
    })?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

/// 删除指定群的全部待发记录（删除群 / 清空数据时使用）。
pub fn delete_group_outbox_for_group(conn: &Connection, group_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM group_outbox WHERE group_id = ?1",
        params![group_id],
    )?;
    Ok(())
}

/// 删除指定成员在指定群中的待发记录，并把**因此失去最后一条队列行**的消息落终态。
///
/// 为什么删行本身不够（2026-10-20 永久发送中 P0 的第三个入口，与 Ack 那条同型）：
/// 移人出群 / 主动退群会删掉指向他的 `group_outbox` 行，但消息自己还是 `sending`。
/// 若那条消息只剩这一行（两人群，或其余成员都已经收尾），删完就变成
/// 「队列行 0 行、状态 sending」—— 清扫器只扫 `group_outbox`、补发也没有行可发，
/// 界面永久"发送中"，直到下一次启动才被 `db::recover_orphan_sending_messages` 收掉。
///
/// 这里在**同一个事务**里做两件事：删掉该成员的行，然后把「没有任何剩余行、且仍是
/// `sending`」的消息落 `failed`。置 failed 而不是 sent：没有 Ack 就没有送达证据；
/// 已经 `delivered`/`read` 的行一个都不碰（`WHERE status = 'sending'`），所以
/// **任一成员 Ack 过**的消息不会被这里改写。接收端按 msg_id 幂等，重发安全。
///
/// 返回被落终态的消息条数（0 = 这条消息还有别的成员的行，仍可补发）。
pub fn delete_group_outbox_for_peer_in_group(
    conn: &Connection,
    group_id: &str,
    peer_id: &str,
) -> Result<usize> {
    let tx = conn.unchecked_transaction()?;
    let settled = delete_group_outbox_for_peer_in_tx(&tx, group_id, peer_id)?;
    tx.commit()?;
    Ok(settled)
}

pub(crate) fn delete_group_outbox_for_peer_in_tx(
    tx: &rusqlite::Transaction<'_>,
    group_id: &str,
    peer_id: &str,
) -> Result<usize> {
    // 先记下会被这次删除影响到的 msg_id，删完再按它们判"是否还有剩余行"。
    // 反过来做（先删再按 msg_id 反查）就拿不到被影响集合了。
    let ids: Vec<String> = {
        let mut stmt = tx.prepare(
            "SELECT DISTINCT msg_id FROM group_outbox WHERE group_id = ?1 AND peer_id = ?2",
        )?;
        let rows = stmt.query_map(params![group_id, peer_id], |r| r.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>>>()?
    };
    tx.execute(
        "DELETE FROM group_outbox WHERE group_id = ?1 AND peer_id = ?2",
        params![group_id, peer_id],
    )?;
    let mut settled = 0usize;
    for msg_id in ids {
        settled += tx.execute(
            "UPDATE messages SET status = 'failed', fail_code = ?2
              WHERE msg_id = ?1
                AND status = 'sending'
                AND NOT EXISTS (
                    SELECT 1 FROM group_outbox g
                     WHERE g.msg_id = messages.msg_id AND g.status = 'pending'
                )",
            params![msg_id, crate::error_codes::SEND_GROUP_MEMBER_GONE],
        )?;
    }
    Ok(settled)
}

/// 列出**超时未 GroupAck**的群 outbox 候选行。
/// 返回 Vec<(msg_id, group_id, peer_id, created_at)>，供清扫任务按成员分类。
///
/// 群 outbox 一条 msg_id 对应 N 个 peer_id 行，超时判定按 msg_id 粒度
/// （同一条群消息对所有接收方要么一起成功、要么一起放弃）。
pub fn list_expired_group_outbox(
    conn: &Connection,
    deadline_ms: i64,
) -> Result<Vec<(String, String, String, i64)>> {
    // 行级返回（msg_id, group_id, peer_id, created_at）： sweeper 要按**每个成员**的
    // 可达性分类（2026-09-19 自审建议#5）——某成员离线时他的行必须保留，
    // 只有整条消息的**所有行**都该放弃时，msg 粒度才置 failed。
    // 上界 + 稳定排序（审计 P1 #3）：候选集是"全库所有过期且没 Ack 的行"，
    // 离线一周后可能是几千条，而这条读在**唯一那把 DB 锁**里跑。
    // 不能按**行**截断：一条群消息有 N 个成员行，只拿到一部分会让清扫器误判
    // "所有行都该放弃" ⇒ 提前判死本该给离线成员保留的消息。所以按 msg_id 分组限批
    // —— 取最老的 N 条消息，但每条消息的**全部行**一起返回。
    let mut stmt = conn.prepare(
        "SELECT msg_id, group_id, peer_id, created_at FROM group_outbox
          WHERE status = 'pending'
            AND msg_id IN (
                SELECT msg_id FROM group_outbox
                 WHERE created_at < ?1 AND status = 'pending'
                 GROUP BY msg_id
                 ORDER BY MIN(created_at), msg_id
                 LIMIT ?2
            )
          ORDER BY created_at, id",
    )?;
    let rows = stmt.query_map(params![deadline_ms, OUTBOX_SWEEP_BATCH], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    })?;
    Ok(rows.filter_map(|r| r.ok()).collect())
}

/// 群 outbox 的**逐行**放弃判定：只按该成员自己的可达性算。
///
/// 不能把一条消息的所有行 `all()` 成一个结论（P1-04）：群里只要有一个成员长期离线，
/// 在线成员的行也会被一起保留 ⇒ 每 5s 重发一次、最长 7 天。逐行判定后，在线成员
/// 30 分钟就独立放弃，离线成员一直保留到真正送达（INV-P04 例外）。
pub fn group_outbox_row_expired(peer_reachable: bool, age_ms: i64) -> bool {
    should_fail_expired(peer_reachable, age_ms, GROUP_OUTBOX_FAIL_DEADLINE_MS)
}

/// 按 msg_id 删除**所有** peer 的 group_outbox 行。
pub fn delete_group_outbox_by_msg_id(conn: &Connection, msg_id: &str) -> Result<()> {
    conn.execute(
        "DELETE FROM group_outbox WHERE msg_id = ?1",
        params![msg_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod group_outbox_projection_tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::SCHEMA).unwrap();
        conn
    }

    fn seed(conn: &Connection, msg_id: &str, peer: &str, status: &str) {
        conn.execute(
            "INSERT INTO group_outbox(msg_id, group_id, peer_id, payload, created_at, status)
             VALUES(?1, 'g', ?2, '{}', 1, ?3)",
            params![msg_id, peer, status],
        )
        .unwrap();
    }

    /// 四类计数必须精确、互斥，且只看这一条消息。
    #[test]
    fn counts_projection_is_exact_and_scoped_to_one_message() {
        let conn = db();
        seed(&conn, "m1", "a", "pending");
        seed(&conn, "m1", "b", "delivered");
        seed(&conn, "m1", "c", "cancelled");
        seed(&conn, "m1", "d", "failed");
        seed(&conn, "m2", "a", "pending");
        assert_eq!(
            group_outbox_counts(&conn, "m1").unwrap(),
            GroupOutboxCounts {
                pending: 1,
                delivered: 1,
                cancelled: 1,
                failed: 1,
            },
            "四格按状态各数一行，不串入 m2"
        );
        assert_eq!(
            group_outbox_counts(&conn, "missing").unwrap(),
            GroupOutboxCounts::default(),
            "没有行时四格都是 0（清扫器据此判「没有可放弃的行」）"
        );
        // 进度计数与投影同源：清扫器数的就是同一条消息的同一批行
        assert_eq!(group_outbox_progress_counts(&conn, "m1").unwrap(), (1, 1));
    }

    /// 写侧（Ack 收尾）要能分辨「没有这一格」与「读库失败」：前者是重复/伪造 Ack，
    /// 后者必须让清扫器重来，混成一个 `Option` 会把一次读失败当成重复 Ack 吞掉。
    #[test]
    fn row_status_projection_tells_absent_apart_from_unreadable() {
        let conn = db();
        seed(&conn, "m1", "a", "pending");
        assert_eq!(
            group_outbox_row_status(&conn, "m1", "a").unwrap().as_deref(),
            Some("pending")
        );
        assert_eq!(group_outbox_row_status(&conn, "m1", "ghost").unwrap(), None);
        conn.execute_batch("DROP TABLE group_outbox").unwrap();
        assert!(
            group_outbox_row_status(&conn, "m1", "a").is_err(),
            "读库失败不许被当成重复 Ack"
        );
    }
}

#[cfg(test)]
mod group_outbox_ack_tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::SCHEMA).unwrap();
        conn
    }

    fn seed_msg(conn: &Connection, msg_id: &str, status: &str) {
        conn.execute(
            "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status)
             VALUES(?1, 'group:g', 'me', 'peer', 'text', 'x', 1, 1, ?2)",
            params![msg_id, status],
        )
        .unwrap();
    }

    fn seed_row(conn: &Connection, msg_id: &str, peer: &str, status: &str) {
        conn.execute(
            "INSERT INTO group_outbox(msg_id, group_id, peer_id, payload, created_at, status)
             VALUES(?1, 'g', ?2, '{}', 1, ?3)",
            params![msg_id, peer, status],
        )
        .unwrap();
    }

    fn message_status(conn: &Connection, msg_id: &str) -> String {
        conn.query_row(
            "SELECT status FROM messages WHERE msg_id = ?1",
            params![msg_id],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// 三扇门逐状态对照：Ack 落账集合（pending/cancelled/failed）、消息覆盖禁区
    /// （read/delivered/recalled/cancelled/partial_cancelled）、墓碑保留集合
    /// （cancelled/partial_cancelled/failed）。
    #[test]
    fn group_ack_doors_pin_every_status() {
        // ① pending ⇒ Applied，行与消息都推进；② cancelled/failed ⇒ LateApplied，只改行
        // （消息此刻是 pending，不是 failed ⇒ 不含决定 2 的纠正）。
        for (prior, applied) in [("pending", true), ("cancelled", false), ("failed", false)] {
            let conn = db();
            seed_msg(&conn, "m", "pending");
            seed_row(&conn, "m", "p", prior);
            // 另留一格 pending：避免"全部 delivered"的墓碑清理把 p 行删掉，好观察行状态
            seed_row(&conn, "m", "q", "pending");
            let out = ack_group_delivered(&conn, "m", "p").unwrap();
            assert_eq!(
                out,
                if applied {
                    GroupAckOutcome::Applied
                } else {
                    GroupAckOutcome::LateApplied {
                        message_promoted: false
                    }
                },
                "Ack 门对 prior={prior} 的结论变了"
            );
            assert_eq!(
                group_outbox_row_status(&conn, "m", "p")
                    .unwrap()
                    .as_deref(),
                Some("delivered"),
                "真实 Ack 必须把 prior={prior} 的台账格落成 delivered"
            );
            assert_eq!(
                message_status(&conn, "m"),
                if applied { "delivered" } else { "pending" },
                "Ack 门对 prior={prior} 的消息覆盖结论变了"
            );
        }

        // ③ 已是 delivered / 无行 ⇒ Duplicate，一个字节都不动。
        for prior in [Some("delivered"), None] {
            let conn = db();
            seed_msg(&conn, "m", "pending");
            seed_row(&conn, "m", "q", "pending");
            if let Some(s) = prior {
                seed_row(&conn, "m", "p", s);
            }
            assert_eq!(
                ack_group_delivered(&conn, "m", "p").unwrap(),
                GroupAckOutcome::Duplicate,
                "重复/伪造 Ack（prior={prior:?}）必须答 Duplicate"
            );
            assert_eq!(message_status(&conn, "m"), "pending");
        }

        // ④ 墓碑保留：消息已 cancelled（即使 Ack 前该格是 pending，cancelled 也在覆盖禁区内
        // ⇒ 消息不动）；delivered 行必须留着当「已取消（对方已收到）」的证据。
        let conn = db();
        seed_msg(&conn, "m", "cancelled");
        seed_row(&conn, "m", "p", "pending");
        ack_group_delivered(&conn, "m", "p").unwrap();
        assert_eq!(
            group_outbox_row_status(&conn, "m", "p")
                .unwrap()
                .as_deref(),
            Some("delivered"),
            "消息 cancelled 时 delivered 墓碑必须保留（NOT IN 保留集合）"
        );
        assert_eq!(
            message_status(&conn, "m"),
            "cancelled",
            "已取消不许被成员 Ack 覆盖"
        );

        // ④' 决定 2（2026-11-04，事实优先）：消息已判 failed 且 Ack 是**迟到**的
        // （prior 也非 pending）⇒ 消息推进成 delivered，但墓碑必须留着 ——
        // 它是"本端曾判死、对方后来仍收到"的唯一证据（created_at 可回溯原时间）。
        let conn = db();
        seed_msg(&conn, "m", "failed");
        seed_row(&conn, "m", "p", "failed");
        let out = ack_group_delivered(&conn, "m", "p").unwrap();
        assert_eq!(
            out,
            GroupAckOutcome::LateApplied {
                message_promoted: true
            },
            "failed 消息上的迟到 Ack 必须报告「已把消息纠正为 delivered」"
        );
        assert_eq!(
            message_status(&conn, "m"),
            "delivered",
            "迟到的真实送达说明本端判死了：列表与气泡都要改口"
        );
        assert_eq!(
            group_outbox_row_status(&conn, "m", "p")
                .unwrap()
                .as_deref(),
            Some("delivered"),
            "墓碑必须保留：它是那次判死的证据"
        );

        // ⑤ 迟到反证（反过来的一格，必须一起钉）：消息判了 failed，但这格的 Ack 是
        // pending 期的真实送达 ⇒ 消息翻成 delivered、墓碑按普通规则清理。
        // 这正是"本端以为没送出去，其实他收到了"——failed 故意不在覆盖禁区内。
        let conn = db();
        seed_msg(&conn, "m", "failed");
        seed_row(&conn, "m", "p", "pending");
        assert_eq!(
            ack_group_delivered(&conn, "m", "p").unwrap(),
            GroupAckOutcome::Applied
        );
        assert_eq!(
            message_status(&conn, "m"),
            "delivered",
            "真实送达必须能推翻 failed（否则 conversation 永远显示死因）"
        );
        assert!(
            group_outbox_row_status(&conn, "m", "p").unwrap().is_none(),
            "消息已翻成 delivered ⇒ 墓碑按普通规则清理"
        );

        // 正控（反例自证）：消息是普通 pending 时同一形状的墓碑必须被清 ——
        // 否则上面"保留"断言可能只是"从来不清理"。
        let conn = db();
        seed_msg(&conn, "m", "pending");
        seed_row(&conn, "m", "p", "pending");
        ack_group_delivered(&conn, "m", "p").unwrap();
        assert!(
            group_outbox_row_status(&conn, "m", "p").unwrap().is_none(),
            "全部 delivered 且消息不是保留集合 ⇒ 墓碑应被清理（保留断言不是恒绿）"
        );
    }

    /// 决定 2（2026-11-04，事实优先）：已判 failed 的群消息收到迟到 Ack ⇒
    /// `messages.status` 推进到 delivered，且**列表与气泡同源**。
    ///
    /// 同源的可验证形式：气泡角标读台账摘要（`group_message_delivery_summaries`），
    /// 消息行读 `messages.status`；这次写入后两者都只能说 delivered ——
    /// 摘要里 delivered=1、pending/failed/cancelled=0（正好是「后来仍收到」那一格）。
    ///
    /// 反例（判据②）：消息没判 failed 时，同形的迟到 Ack 一个字都不改消息状态。
    /// 证据（判据③）：墓碑必须留着，`created_at` 仍是原入队时间；失败原因 `fail_code`
    /// 也不清 —— 「原失败时间 / 原因」都还能查到。
    #[test]
    fn late_ack_on_a_failed_message_makes_the_row_and_the_badge_agree() {
        let conn = db();
        seed_msg(&conn, "m", "failed");
        conn.execute(
            "UPDATE messages SET fail_code = 'peer_offline' WHERE msg_id = 'm'",
            [],
        )
        .unwrap();
        seed_row(&conn, "m", "p", "failed");
        conn.execute(
            "UPDATE group_outbox SET created_at = 42 WHERE msg_id = 'm' AND peer_id = 'p'",
            [],
        )
        .unwrap();

        assert_eq!(
            ack_group_delivered(&conn, "m", "p").unwrap(),
            GroupAckOutcome::LateApplied {
                message_promoted: true
            }
        );
        // ① 消息行与气泡角标给出同一个结论（不再"列表失败 / 气泡送达"）
        assert_eq!(
            message_status(&conn, "m"),
            "delivered",
            "消息行必须改口：迟到 Ack 是确凿的送达证据"
        );
        let summaries = group_message_delivery_summaries(&conn, "group:g").unwrap();
        assert_eq!(summaries.len(), 1, "这一条消息应留在摘要里作证据");
        assert_eq!(summaries[0].delivered, 1, "气泡角标：1 人后来仍收到");
        assert_eq!(
            summaries[0].pending + summaries[0].failed + summaries[0].cancelled,
            0,
            "气泡角标不许再说失败/等待（与消息行同源）"
        );
        // ③ 墓碑仍能回答"原来什么时候失败、为什么失败"
        let (created_at, fail_code): (i64, Option<String>) = conn
            .query_row(
                "SELECT g.created_at, m.fail_code
                   FROM group_outbox g JOIN messages m ON m.msg_id = g.msg_id
                  WHERE g.msg_id = 'm' AND g.peer_id = 'p'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(created_at, 42, "墓碑保留 ⇒ 原入队时间仍可查");
        assert_eq!(
            fail_code.as_deref(),
            Some("peer_offline"),
            "原失败原因不许被这次纠正擦掉"
        );

        // ② 反例：消息没判 failed（这里是 sending），同形的迟到 Ack 不许改消息状态。
        let conn = db();
        seed_msg(&conn, "m", "sending");
        seed_row(&conn, "m", "p", "failed");
        assert_eq!(
            ack_group_delivered(&conn, "m", "p").unwrap(),
            GroupAckOutcome::LateApplied {
                message_promoted: false
            }
        );
        assert_eq!(
            message_status(&conn, "m"),
            "sending",
            "failed→delivered 只在这一格开口，别的状态逐字不变"
        );
    }
}

#[cfg(test)]
mod group_outbox_removal_tests {
    use super::*;

    fn db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::SCHEMA).unwrap();
        conn
    }

    fn seed_msg(conn: &Connection, msg_id: &str, status: &str) {
        conn.execute(
            "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status)
             VALUES(?1, 'group:g', 'me', 'g', 'text', 'x', 1, 1, ?2)",
            params![msg_id, status],
        )
        .unwrap();
    }

    fn seed_row(conn: &Connection, msg_id: &str, peer: &str) {
        conn.execute(
            "INSERT INTO group_outbox(msg_id, group_id, peer_id, payload, created_at)
             VALUES(?1, 'g', ?2, '{}', 1)",
            params![msg_id, peer],
        )
        .unwrap();
    }

    fn status(conn: &Connection, msg_id: &str) -> String {
        conn.query_row(
            "SELECT status FROM messages WHERE msg_id = ?1",
            params![msg_id],
            |r| r.get(0),
        )
        .unwrap()
    }

    fn rows_of(conn: &Connection, msg_id: &str) -> i64 {
        conn.query_row(
            "SELECT COUNT(*) FROM group_outbox WHERE msg_id = ?1",
            params![msg_id],
            |r| r.get(0),
        )
        .unwrap()
    }

    /// 移人出群删掉的是**队列行**，不是"这条消息的终态"。
    ///
    /// 旧实现只删行：当那条消息只剩这一行时，删完就变成「0 行 + sending」—— 清扫器
    /// 只扫 group_outbox、补发也没有行可发 ⇒ 界面永久"发送中"（直到下次启动被孤儿恢复
    /// 收掉）。这条用例把三个方向分开钉：
    ///   ① 还有别的成员在队列里 ⇒ 消息不许被判死（否则会误伤"等别人上线补发"）；
    ///   ② 删掉最后一行 ⇒ 必须落 failed（诚实终态，不是继续挂 sending）；
    ///   ③ 已经 delivered 的行 ⇒ 一个都不许被改写。
    #[test]
    fn removing_a_member_settles_only_messages_that_lose_their_last_row() {
        let conn = db();
        // m1 两个收件人；m2 只有 peer-a；m3 只有 peer-a 但已经 delivered。
        seed_msg(&conn, "m1", "sending");
        seed_row(&conn, "m1", "peer-a");
        seed_row(&conn, "m1", "peer-b");
        seed_msg(&conn, "m2", "sending");
        seed_row(&conn, "m2", "peer-a");
        seed_msg(&conn, "m3", "delivered");
        seed_row(&conn, "m3", "peer-a");

        // ① + ③：删 peer-a 的行 —— m1 还有 peer-b 的行，m3 已经不是 sending。
        assert_eq!(
            delete_group_outbox_for_peer_in_group(&conn, "g", "peer-a").unwrap(),
            1,
            "只有 m2 失去最后一行，才该被判终态"
        );
        assert_eq!(status(&conn, "m1"), "sending", "还有别的成员的行 ⇒ 不许判死");
        assert_eq!(rows_of(&conn, "m1"), 1, "peer-b 的行必须留着补发");
        assert_eq!(status(&conn, "m2"), "failed", "失去最后一行 ⇒ 落终态");
        assert_eq!(rows_of(&conn, "m2"), 0);
        assert_eq!(status(&conn, "m3"), "delivered", "已送达不许被删行改回失败");
        assert_eq!(rows_of(&conn, "m3"), 0);
        // ④ 原因要跟着落库（DB v14→v15）：只有本机知道这条为什么红 —— 对方已经不在群里，
        //   永远不会有 Ack 回来。没被改写的 m1/m3 必须仍然没有码（正控：码不许撒野）。
        let code = |msg: &str| -> Option<String> {
            conn.query_row(
                "SELECT fail_code FROM messages WHERE msg_id = ?1",
                params![msg],
                |r| r.get(0),
            )
            .unwrap()
        };
        assert_eq!(
            code("m2").as_deref(),
            Some(crate::error_codes::SEND_GROUP_MEMBER_GONE)
        );
        assert_eq!(code("m1"), None, "还在等别的成员上线，这一条没资格带原因");
        assert_eq!(code("m3"), None);

        // ②：再删 peer-b 的行 ⇒ m1 失去最后一行，必须落终态。
        assert_eq!(
            delete_group_outbox_for_peer_in_group(&conn, "g", "peer-b").unwrap(),
            1
        );
        assert_eq!(
            status(&conn, "m1"),
            "failed",
            "最后一个收件人被移出 ⇒ 队列行 0 行，继续 sending 就是永久发送中"
        );
        assert_eq!(rows_of(&conn, "m1"), 0);
        assert_eq!(
            code("m1").as_deref(),
            Some(crate::error_codes::SEND_GROUP_MEMBER_GONE),
            "第二次落终态同样要说得出原因"
        );
        // 幂等：没有行可删、没有消息可判 ⇒ 0，且不报错。
        assert_eq!(
            delete_group_outbox_for_peer_in_group(&conn, "g", "peer-b").unwrap(),
            0
        );
    }

    /// P1-04 回归：群 outbox 必须**逐行**判死。
    ///
    /// 旧实现 `rows.iter().all(...)` 把结论聚合到消息级：一条消息里只要有一个成员离线，
    /// 在线成员的行也被保留 ⇒ 每 5s 重发一次。2026-11-27 起离线行不再按 7 天判死。
    #[test]
    fn group_outbox_expiry_is_per_row_not_per_message() {
        let min = 60_000i64;
        assert!(
            group_outbox_row_expired(true, 40 * min),
            "在线成员 40min 必须独立放弃"
        );
        assert!(
            !group_outbox_row_expired(false, 40 * min),
            "离线成员 40min 必须保留（INV-P04）"
        );
        assert!(
            !group_outbox_row_expired(true, 10 * min),
            "在线成员未到 30min 不放弃"
        );
        assert!(
            !group_outbox_row_expired(false, OUTBOX_OFFLINE_HOLD_MS + 1),
            "离线成员超过 7 天也不再判死：一直保留到真正送达（2026-11-27 产品裁决）"
        );
        assert!(
            !group_outbox_row_expired(false, OUTBOX_OFFLINE_HOLD_MS * 100),
            "永久离线也保留；队列上界由 flush 分批与人工清理兜底"
        );
    }

    /// 逐行放弃只把**这一格**置 failed，不碰同消息的其它成员，也不把消息判死。
    ///
    /// 2026-10-25：清扫器不再删行（`delete_group_outbox_row` 随生产路径一起退场）。
    /// 删掉就再也回答不了"谁没收到"，补发与部分送达都会失去依据。
    #[test]
    fn failing_one_expired_row_keeps_the_other_members() {
        let conn = db();
        seed_msg(&conn, "m1", "sending");
        seed_row(&conn, "m1", "online");
        seed_row(&conn, "m1", "offline");
        assert_eq!(mark_group_outbox_failed(&conn, "m1", "online").unwrap(), 1);
        let statuses: Vec<(String, String)> = {
            let mut stmt = conn
                .prepare("SELECT peer_id, status FROM group_outbox WHERE msg_id='m1' ORDER BY peer_id")
                .unwrap();
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .filter_map(|r| r.ok())
                .collect()
        };
        assert_eq!(
            statuses,
            vec![
                ("offline".to_string(), "pending".to_string()),
                ("online".to_string(), "failed".to_string()),
            ],
            "只判这一格；另一种成员仍是 pending（下轮还能补）"
        );
        assert_eq!(
            status(&conn, "m1"),
            "sending",
            "还有离线成员没收到 ⇒ 消息不许被判死"
        );
    }
}
