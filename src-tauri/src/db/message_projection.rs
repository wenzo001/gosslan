// 职责边界：
// - 消息落库 + 会话投影的**单一入口**（消息行、会话时钟、会话摘要/未读同一事务）
// ---------------- 消息落库与会话投影 ----------------

/// 消息落库时，会话投影要做的事：只有两种形状。
///
/// 为什么不给你自由组合：投影的形状决定"要不要顶会话、要不要计未读"，
/// 而这两个决定的依据只有一处（`protocol::is_non_notifying_kind`）—— 形状一多，
/// 就会出现"某个调用点选了另一种形状 ⇒ 静默类消息顶了会话"的漂移。
pub enum ConversationProjection {
    /// 静默类（表情回应等）/ system：会话行必须存在，但**不计未读、不改预览**。
    ///
    /// 漏掉它的症状不是报错，是「回个表情把这条会话顶到列表最前、摘要变成一段 JSON」。
    Ensure {
        kind: &'static str,
        name: String,
        avatar: Option<String>,
    },
    /// 正常消息：顶会话 + 计未读。
    Touch {
        kind: &'static str,
        name: String,
        avatar: Option<String>,
        preview: String,
        unread_inc: i64,
    },
}

/// 把投影写进会话表。**调用方必须已在事务里**（本函数不自己开事务）。
fn apply_projection(
    conn: &Connection,
    conv_id: &str,
    p: &ConversationProjection,
) -> Result<()> {
    match p {
        ConversationProjection::Ensure { kind, name, avatar } => {
            ensure_conversation(conn, conv_id, kind, name, avatar.as_deref())
        }
        ConversationProjection::Touch {
            kind,
            name,
            avatar,
            preview,
            unread_inc,
        } => touch_conversation(
            conn,
            conv_id,
            kind,
            name,
            avatar.as_deref(),
            preview,
            *unread_inc,
        ),
    }
}

/// 落库 + 会话投影 —— **同一事务**。
///
/// ## 为什么必须是同一事务
///
/// 分两次写就会留下「消息在库里、会话摘要/未读停在旧值」的半状态：
///   · 崩在两次写之间 ⇒ 消息在、会话列表还是旧摘要 ⇒ 用户说"消息发了但看不到"
///   · 第二次写失败 ⇒ 只留一行 warn，**不报错、不留痕**
///   · `unread` 是只增/清零的计数器 ⇒ 漏加一次就是**永久偏差**，没有任何重建路径
///
/// 这就是审计 F4 的核心缺陷。现在要么都成、要么都不成。
///
/// ## 返回值（与 `insert_message_if_new` 同一套三态口径）
///
///   · `Ok(true)`  = 本次真的插入了新行 ⇒ 投影也一并生效（未读 +1 等副作用只发生在这里）
///   · `Ok(false)` = 命中幂等（重复投递）⇒ **不产生任何投影副作用**
///   · `Err(e)`    = 事务整体回滚 ⇒ 消息**没有**持久化，投影也没有
///
/// ⚠️ 调用方不得把 `Err` 折叠成 `false`（`unwrap_or(false)`）：那会把一次临时故障
/// 误判成「重复」并照常回 Ack，而 Ack 会让发送方删除 outbox 行 ⇒ 消息永久丢失。
///
/// ## 会话时钟
///
/// 收到对端消息时要把本地时钟推到 `max(local, observed)`，否则本机后续发的消息
/// 会排到历史前面（seq 落后）。这一步也在同一事务里。
/// 文件 / 公告卡片那几条路径的 `seq` 来自 `next_clock`（它自己已推进时钟），
/// 这里再推一次是幂等的（`MAX` 不变）。
pub fn persist_message_and_project(
    conn: &Connection,
    rec: &MessageRecord,
    projection: &ConversationProjection,
) -> Result<bool> {
    let tx = conn.unchecked_transaction()?;
    let inserted = persist_message_and_project_in_tx(&tx, rec, projection)?;
    tx.commit()?;
    Ok(inserted)
}

/// [`persist_message_and_project`] 的**事务内**版本。
///
/// 给"同一笔事务里还要写别的东西"的调用点用 —— 例如群消息那条：
/// 消息 + 群成员队列行 + 会话投影必须一起成。
/// 那种地方不能自己再开一笔事务（嵌套会被 rusqlite 拒），所以复用外层那笔。
pub fn persist_message_and_project_in_tx(
    tx: &rusqlite::Transaction<'_>,
    rec: &MessageRecord,
    projection: &ConversationProjection,
) -> Result<bool> {
    let inserted = insert_message_if_new(tx, rec)?;
    if inserted {
        observe_clock(tx, &rec.conv_id, rec.seq)?;
        apply_projection(tx, &rec.conv_id, projection)?;
    }
    Ok(inserted)
}

/// [`persist_message_and_project`] + `@` 落点（`mention_receipts`）。
///
/// 形状与上面完全一致，只是多写一张 `mention_receipts` 行 —— 也在同一事务里，
/// 所以不会出现"消息在库、@ 落点没写"（那会让 @ 提醒丢失）。
pub fn persist_message_and_project_with_mention_receipt(
    conn: &Connection,
    rec: &MessageRecord,
    mentions_me: bool,
    projection: &ConversationProjection,
) -> Result<bool> {
    let tx = conn.unchecked_transaction()?;
    let inserted = insert_message_if_new_with_mention_receipt_in_tx(&tx, rec, mentions_me)?;
    if inserted {
        observe_clock(&tx, &rec.conv_id, rec.seq)?;
        apply_projection(&tx, &rec.conv_id, projection)?;
    }
    tx.commit()?;
    Ok(inserted)
}
