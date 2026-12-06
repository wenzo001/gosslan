// 职责边界：
// - 启动期**只读**一致性快照：messages 聚合出的末条时间 / 可归因未读上限 vs conversations 存储值。
// - 只统计、只返回读数；这里不存在任何写库语句 —— 发现偏差也不许自己修。
// - 只由启动路径调用一次（`state::init`），不注册轮询、不常驻。

/// Touch 用 `now_ms()` 写 `last_ts`，而消息自身的 `ts` 是调用方更早取的 ⇒
/// 正常情况下只差 1~2ms；慢库上「取 ts → 落盘 → touch」可能持锁/等写盘更久，
/// 真实观测到过秒级偏差。**落后**任何一毫秒都算摘要没跟上（0 容差）；
/// **超前**只有超过这个容忍度才可能是"摘要指向一条不存在的消息"。
///
/// 取 10s：覆盖最长持锁/写盘窗口，同时保留"摘要凭空指向未来"这一真实漂移的检出能力。
///
/// 为什么不按 `MAX(ts)` 比：群历史保留源机时间，时钟不同步时 `ts` 与 `seq` 可以反序
/// （见 `conversations.rs` 的 `newest_message_for_summary`）。会话摘要的不变量是
/// "指向时间线上最后那一条（按 seq）"，所以这里取**按 seq 最新的那条消息**的 `ts`。
const LAST_TS_FUTURE_TOLERANCE_MS: i64 = 10_000;

/// 一次启动期只读核对的结果。日志字段由调用方追加进已有的启动诊断行。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConversationConsistency {
    /// 参与核对的会话数（conversations 全表）。
    pub checked: usize,
    /// 至少有一项偏差的会话数（last_ts 或 unread）。
    pub drift_conversations: usize,
    /// last_ts 有偏差的会话数。
    pub last_ts_drift_conversations: usize,
    /// last_ts 偏差的毫秒极值；只有一侧缺失的会话计入条数、不计入这个极值。
    pub last_ts_max_drift_ms: i64,
    /// 未读计数超出"消息能解释的上限"的会话数。
    pub unread_drift_conversations: usize,
    /// 未读计数超出上限的最大条数。
    pub unread_max_drift: i64,
}

/// 只读一次，把 messages 的聚合值与 conversations 的存储值比对。
///
/// - `me` 是本机 device_id：只有 `sender_id <> me` 的消息才可能计未读（自己发的不算）。
///   传空串时退化成"所有消息都算来信"，只会让上限更松，不会制造假偏差。
/// - 末条时间按 `(seq DESC, id DESC)` 取，与 `newest_message_for_summary` 同一口径；
///   静默类与 `system` 不参与（它们本来就不顶会话、不计未读）。
/// - 未读没有本地已读水位（见 `message_delete.rs` 函数头），因此**无法精确重算**。
///   这里只查一个硬不变量：未读不能超过"这条会话历史上所有来信条数"。
///   它能抓住"重复帧多计一次"那类只增过头，抓不住"漏加一次"；后者要有已读水位才能判。
pub fn conversation_consistency(
    conn: &Connection,
    me: &str,
) -> Result<ConversationConsistency> {
    let silent = crate::protocol::sql_kind_list(&[], |c| c == crate::protocol::KindClass::Silent);
    // 一条 SQL 走完：两臂都是按会话的相关标量子查询，不做全量窗口/全量聚合。
    //
    // 查询计划（`EXPLAIN QUERY PLAN` 实测）：`expected_ts` 与 `inbound` 两臂都是
    // `SEARCH m USING INDEX idx_messages_conv_seq (conv_id=?)`；`ORDER BY seq DESC, id DESC`
    // 直接吃索引序（`id` 是 INTEGER PRIMARY KEY = rowid），没有 TEMP B-TREE 排序。
    //
    // `inbound` 只在 `c.unread > 0` 的会话上算：`unread = 0` 时未读上限无意义，
    // 直接返回 0，跳过整段 SUM；语义与原来的全量聚合一致（0 与任何 inbound 比对都不算漂移）。
    let sql = format!(
        "SELECT c.id, c.last_ts, c.unread,
                (SELECT m.ts FROM messages m
                 WHERE m.conv_id = c.id AND m.kind NOT IN ({silent}, 'system')
                 ORDER BY m.seq DESC, m.id DESC LIMIT 1) AS expected_ts,
                CASE WHEN c.unread > 0 THEN
                    COALESCE((SELECT SUM(CASE WHEN m.sender_id <> ?1 THEN 1 ELSE 0 END)
                              FROM messages m
                              WHERE m.conv_id = c.id AND m.kind NOT IN ({silent}, 'system')), 0)
                ELSE 0 END AS inbound
         FROM conversations c"
    );
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query(params![me])?;
    let mut report = ConversationConsistency::default();
    while let Some(row) = rows.next()? {
        report.checked += 1;
        let stored_last_ts: Option<i64> = row.get(1)?;
        let unread: i64 = row.get(2)?;
        let expected_last_ts: Option<i64> = row.get(3)?;
        let inbound: i64 = row.get(4)?;

        let mut drifted = false;
        if let Some(delta) = last_ts_drift(stored_last_ts, expected_last_ts) {
            drifted = true;
            report.last_ts_drift_conversations += 1;
            // 缺一侧（有摘要无消息 / 有消息无摘要）只计会话数：没有可比的毫秒差。
            report.last_ts_max_drift_ms = report.last_ts_max_drift_ms.max(delta);
        }
        let unread_delta = unread_drift(unread, inbound);
        if unread_delta != 0 {
            drifted = true;
            report.unread_drift_conversations += 1;
            report.unread_max_drift = report.unread_max_drift.max(unread_delta);
        }
        if drifted {
            report.drift_conversations += 1;
        }
    }
    Ok(report)
}

/// `Some(delta_ms)` = 这条会话的 last_ts 有偏差；`None` = 一致（含两侧都为空）。
fn last_ts_drift(stored: Option<i64>, expected: Option<i64>) -> Option<i64> {
    match (stored, expected) {
        // 摘要落后于真实末条：F4 要观察的主形态。
        (Some(s), Some(e)) if s < e => Some(e - s),
        // 超前太多：摘要指向一条已不存在 / 不该当末条的消息。
        (Some(s), Some(e)) if s - e > LAST_TS_FUTURE_TOLERANCE_MS => Some(s - e),
        // 只有一侧存在：也是偏差，但没有可比的时间差。
        (Some(_), None) | (None, Some(_)) => Some(0),
        _ => None,
    }
}

/// 未读超出"消息能解释的上限"多少条；负数只可能是库被写坏，按绝对值暴露。
fn unread_drift(unread: i64, inbound: i64) -> i64 {
    if unread < 0 {
        -unread
    } else {
        (unread - inbound).max(0)
    }
}
