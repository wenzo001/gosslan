// 共享归档下载的永久本地账本。与 file_transfers 的传输状态机完全分离：
// 这里记录“谁在何时下载了哪个归档”，以及签名完成回执的持久 outbox。

use rusqlite::{params, Connection, OptionalExtension, Result};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareDownloadEvent {
    pub event_id: String,
    pub role: String,
    pub peer_id: String,
    pub peer_nickname: String,
    pub transfer_id: String,
    pub plan_id: String,
    pub root_path: String,
    pub manifest_sha256: String,
    pub sha256: String,
    pub size: i64,
    pub format_version: u32,
    pub status: String,
    pub attempt_id: String,
    pub started_at: i64,
    pub completed_at: Option<i64>,
    pub receipt_id: Option<String>,
    pub ack_id: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareArchiveEntry {
    pub event_id: String,
    pub path: String,
    pub is_dir: bool,
    pub size: i64,
    pub mtime_ms: i64,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ShareReceiptOutbox {
    pub receipt_id: String,
    pub peer_id: String,
    pub payload: String,
    pub attempts: i64,
}

#[allow(clippy::too_many_arguments)]
pub fn insert_event(conn: &Connection, e: &ShareDownloadEvent) -> Result<()> {
    conn.execute(
        "INSERT INTO share_download_events(event_id,role,peer_id,peer_nickname,transfer_id,plan_id,
         root_path,manifest_sha256,sha256,size,format_version,status,attempt_id,started_at,
         completed_at,receipt_id,ack_id) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
        params![e.event_id,e.role,e.peer_id,e.peer_nickname,e.transfer_id,e.plan_id,e.root_path,
            e.manifest_sha256,e.sha256,e.size,e.format_version,e.status,e.attempt_id,e.started_at,
            e.completed_at,e.receipt_id,e.ack_id],
    )?;
    Ok(())
}

pub fn event_by_transfer(
    conn: &Connection,
    transfer_id: &str,
    role: &str,
) -> Result<Option<ShareDownloadEvent>> {
    conn.query_row(
        "SELECT event_id,role,peer_id,peer_nickname,transfer_id,plan_id,root_path,manifest_sha256,
         sha256,size,format_version,status,attempt_id,started_at,completed_at,receipt_id,ack_id
         FROM share_download_events WHERE transfer_id=?1 AND role=?2",
        params![transfer_id, role],
        row_event,
    )
    .optional()
}

pub fn event_by_id(conn: &Connection, event_id: &str) -> Result<Option<ShareDownloadEvent>> {
    conn.query_row(
        "SELECT event_id,role,peer_id,peer_nickname,transfer_id,plan_id,root_path,manifest_sha256,
         sha256,size,format_version,status,attempt_id,started_at,completed_at,receipt_id,ack_id
         FROM share_download_events WHERE event_id=?1",
        params![event_id],
        row_event,
    )
    .optional()
}

fn row_event(r: &rusqlite::Row<'_>) -> Result<ShareDownloadEvent> {
    Ok(ShareDownloadEvent {
        event_id: r.get(0)?,
        role: r.get(1)?,
        peer_id: r.get(2)?,
        peer_nickname: r.get(3)?,
        transfer_id: r.get(4)?,
        plan_id: r.get(5)?,
        root_path: r.get(6)?,
        manifest_sha256: r.get(7)?,
        sha256: r.get(8)?,
        size: r.get(9)?,
        format_version: r.get(10)?,
        status: r.get(11)?,
        attempt_id: r.get(12)?,
        started_at: r.get(13)?,
        completed_at: r.get(14)?,
        receipt_id: r.get(15)?,
        ack_id: r.get(16)?,
    })
}

pub fn list_events(
    conn: &Connection,
    role: &str,
    peer: Option<&str>,
    status: Option<&str>,
    query: Option<&str>,
    limit: i64,
    offset: i64,
) -> Result<Vec<ShareDownloadEvent>> {
    let sql = "SELECT event_id,role,peer_id,peer_nickname,transfer_id,plan_id,root_path,manifest_sha256,
         sha256,size,format_version,status,attempt_id,started_at,completed_at,receipt_id,ack_id
         FROM share_download_events WHERE role=?1 AND (?2 IS NULL OR peer_id=?2)
         AND (?3 IS NULL OR status=?3) AND (?4 IS NULL OR root_path LIKE ?5 OR peer_nickname LIKE ?5)
         ORDER BY started_at DESC LIMIT ?6 OFFSET ?7";
    let like = query.map(|q| format!("%{q}%"));
    let mut st = conn.prepare(sql)?;
    let rows = st.query_map(
        params![
            role,
            peer,
            status,
            query,
            like,
            limit.clamp(1, 500),
            offset.max(0)
        ],
        row_event,
    )?;
    rows.collect::<Result<Vec<_>>>()
}

pub fn entries_for(conn: &Connection, event_id: &str) -> Result<Vec<ShareArchiveEntry>> {
    let mut st = conn.prepare("SELECT event_id,path,is_dir,size,mtime_ms,sha256 FROM share_archive_entries WHERE event_id=?1 ORDER BY path")?;
    let rows = st.query_map(params![event_id], |r| {
        Ok(ShareArchiveEntry {
            event_id: r.get(0)?,
            path: r.get(1)?,
            is_dir: r.get::<_, i64>(2)? != 0,
            size: r.get(3)?,
            mtime_ms: r.get(4)?,
            sha256: r.get(5)?,
        })
    })?;
    rows.collect::<Result<Vec<_>>>()
}

pub fn replace_entries(
    conn: &Connection,
    event_id: &str,
    entries: &[ShareArchiveEntry],
) -> Result<()> {
    conn.execute(
        "DELETE FROM share_archive_entries WHERE event_id=?1",
        params![event_id],
    )?;
    for e in entries {
        conn.execute("INSERT INTO share_archive_entries(event_id,path,is_dir,size,mtime_ms,sha256) VALUES(?1,?2,?3,?4,?5,?6)",
            params![event_id,e.path,e.is_dir,e.size,e.mtime_ms,e.sha256])?;
    }
    Ok(())
}

/// 下载者已在 FileOffer 阶段核对过事件身份；落盘校验后补齐 SHA/size 并入 outbox。
pub fn complete_downloader_event(
    conn: &Connection,
    event_id: &str,
    sha: &str,
    size: i64,
    receipt_json: &str,
    now: i64,
) -> Result<()> {
    let receipt_id = serde_json::from_str::<serde_json::Value>(receipt_json)
        .ok()
        .and_then(|v| {
            v.get("receipt_id")
                .and_then(|r| r.as_str())
                .map(str::to_string)
        })
        .ok_or(rusqlite::Error::InvalidParameterName(
            "完成回执缺少 receipt_id".into(),
        ))?;
    let tx = conn.unchecked_transaction()?;
    let changed = tx.execute("UPDATE share_download_events SET sha256=?2,size=?3,status='completed_unconfirmed',completed_at=?4,receipt_id=?5 WHERE event_id=?1 AND role='downloader' AND status='received'", params![event_id,sha,size,now,receipt_id])?;
    if changed == 0 {
        return Ok(());
    }
    tx.execute("INSERT OR IGNORE INTO share_receipt_outbox(receipt_id,event_id,peer_id,payload,attempts,next_attempt_at,status,created_at,updated_at,last_error) SELECT ?2,event_id,peer_id,?3,0,?4,'pending',?4,?4,'' FROM share_download_events WHERE event_id=?1", params![event_id,receipt_id,receipt_json,now])?;
    tx.commit()?;
    Ok(())
}

pub fn due_receipts(conn: &Connection, now: i64, limit: i64) -> Result<Vec<ShareReceiptOutbox>> {
    let mut st = conn.prepare("SELECT receipt_id,peer_id,payload,attempts FROM share_receipt_outbox WHERE status='pending' AND next_attempt_at<=?1 ORDER BY next_attempt_at LIMIT ?2")?;
    let rows = st.query_map(params![now, limit.clamp(1, 64)], |r| {
        Ok(ShareReceiptOutbox {
            receipt_id: r.get(0)?,
            peer_id: r.get(1)?,
            payload: r.get(2)?,
            attempts: r.get(3)?,
        })
    })?;
    rows.collect::<Result<Vec<_>>>()
}

pub fn receipt_attempt(
    conn: &Connection,
    receipt_id: &str,
    next_at: i64,
    error: &str,
    now: i64,
) -> Result<()> {
    conn.execute("UPDATE share_receipt_outbox SET attempts=attempts+1,next_attempt_at=?2,updated_at=?3,last_error=?4 WHERE receipt_id=?1 AND status='pending'", params![receipt_id,next_at,now,error])?;
    Ok(())
}

pub fn ack_receipt(
    conn: &Connection,
    event_id: &str,
    receipt_id: &str,
    ack_id: &str,
    decision: &str,
    from: &str,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let status = match decision {
        "accepted" => "confirmed",
        "deleted" => "deleted",
        _ => "rejected",
    };
    let changed = tx.execute(
        "UPDATE share_download_events SET status=?3,ack_id=?4 WHERE event_id=?1 AND receipt_id=?2 AND role='downloader' AND peer_id=?5 AND status='completed_unconfirmed'",
        params![event_id,receipt_id,status,ack_id,from],
    )?;
    if changed != 0 {
        tx.execute("UPDATE share_receipt_outbox SET status='done',updated_at=?3 WHERE event_id=?1 AND receipt_id=?2 AND status='pending'", params![event_id,receipt_id,crate::db::now_ms()])?;
    }
    tx.commit()?;
    Ok(())
}

pub fn abandon_receipt(conn: &Connection, event_id: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute(
        "UPDATE share_receipt_outbox SET status='abandoned',updated_at=?2 WHERE event_id=?1",
        params![event_id, crate::db::now_ms()],
    )?;
    tx.execute("UPDATE share_download_events SET status='abandoned' WHERE event_id=?1 AND role='downloader'", params![event_id])?;
    tx.commit()?;
    Ok(())
}

/// 所有者确认回执：所有绑定字段必须与本地未决事件完全一致。
#[allow(clippy::too_many_arguments)] // 绑定字段逐个传入，避免把签名验证上下文藏进不透明结构
pub fn accept_owner_receipt(
    conn: &Connection,
    event_id: &str,
    receipt_id: &str,
    from: &str,
    transfer_id: &str,
    attempt_id: &str,
    sha: &str,
    size: i64,
    now: i64,
) -> Result<String> {
    let tx = conn.unchecked_transaction()?;
    let existing: Option<(String,String)> = tx.query_row("SELECT receipt_id,ack_id FROM share_download_events WHERE event_id=?1 AND role='owner'", params![event_id], |r| Ok((r.get::<_,Option<String>>(0)?.unwrap_or_default(),r.get::<_,Option<String>>(1)?.unwrap_or_default()))).optional()?;
    if let Some((old_receipt, ack)) = existing {
        if !old_receipt.is_empty() {
            return Ok(if old_receipt == receipt_id {
                "accepted"
            } else {
                "rejected"
            }
            .into());
        }
        let _ = ack;
    }
    let matches = tx.query_row("SELECT COUNT(*) FROM share_download_events WHERE event_id=?1 AND role='owner' AND peer_id=?2 AND transfer_id=?3 AND attempt_id=?4 AND sha256=?5 AND size=?6 AND status IN ('sent','confirmed')", params![event_id,from,transfer_id,attempt_id,sha,size], |r| r.get::<_,i64>(0))?;
    if matches == 0 {
        return Ok("rejected".into());
    }
    let old_receipt: Option<String> = tx
        .query_row(
            "SELECT receipt_id FROM share_download_events WHERE event_id=?1",
            params![event_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    if let Some(old) = old_receipt {
        return Ok(if old == receipt_id {
            "accepted"
        } else {
            "rejected"
        }
        .into());
    }
    let ack_id = uuid::Uuid::new_v4().to_string();
    tx.execute("UPDATE share_download_events SET status='confirmed',receipt_id=?2,ack_id=?3,completed_at=?4 WHERE event_id=?1 AND status='sent'", params![event_id,receipt_id,ack_id,now])?;
    tx.commit()?;
    Ok("accepted".into())
}

pub fn fail_owner_event(conn: &Connection, event_id: &str, status: &str, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE share_download_events SET status=?2,completed_at=?3 WHERE event_id=?1 AND role='owner' AND status='sent'",
        params![event_id, status, now],
    )?;
    Ok(())
}

pub fn reject_downloader_event(conn: &Connection, transfer_id: &str, peer_id: &str, now: i64) -> Result<()> {
    conn.execute(
        "UPDATE share_download_events SET status='rejected',completed_at=?3 WHERE transfer_id=?1 AND role='downloader' AND peer_id=?2 AND status='received'",
        params![transfer_id, peer_id, now],
    )?;
    Ok(())
}

/// 物理删除历史，但保留最小 tombstone 供迟到回执得到 deleted 答复。
pub fn delete_event(conn: &Connection, event_id: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    let receipt: Option<String> = tx
        .query_row(
            "SELECT receipt_id FROM share_download_events WHERE event_id=?1",
            params![event_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    tx.execute("INSERT OR REPLACE INTO share_event_tombstones(event_id,receipt_id,deleted_at) VALUES(?1,?2,?3)", params![event_id,receipt,crate::db::now_ms()])?;
    tx.execute(
        "DELETE FROM share_archive_entries WHERE event_id=?1",
        params![event_id],
    )?;
    tx.execute(
        "DELETE FROM share_receipt_outbox WHERE event_id=?1",
        params![event_id],
    )?;
    tx.execute(
        "DELETE FROM share_download_events WHERE event_id=?1",
        params![event_id],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn tombstone_receipt(conn: &Connection, event_id: &str, receipt_id: &str) -> Result<bool> {
    Ok(conn.query_row("SELECT COUNT(*) FROM share_event_tombstones WHERE event_id=?1 AND (receipt_id=?2 OR receipt_id IS NULL)", params![event_id,receipt_id], |r| r.get::<_,i64>(0))? > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(crate::db::SCHEMA).unwrap();
        c
    }

    fn event(role: &str) -> ShareDownloadEvent {
        ShareDownloadEvent {
            event_id: "e".into(),
            role: role.into(),
            peer_id: "p".into(),
            peer_nickname: "Peer".into(),
            transfer_id: "t".into(),
            plan_id: "plan".into(),
            root_path: "dir".into(),
            manifest_sha256: "m".into(),
            sha256: "s".into(),
            size: 3,
            format_version: 1,
            status: if role == "owner" {
                "sent".into()
            } else {
                "received".into()
            },
            attempt_id: "a".into(),
            started_at: 1,
            completed_at: None,
            receipt_id: None,
            ack_id: None,
        }
    }

    #[test]
    fn downloader_completion_persists_receipt_outbox_before_confirmation() {
        let c = conn();
        insert_event(&c, &event("downloader")).unwrap();
        complete_downloader_event(&c, "e", "sha", 3, r#"{"receipt_id":"r"}"#, 2).unwrap();
        let stored = event_by_id(&c, "e").unwrap().unwrap();
        assert_eq!(stored.status, "completed_unconfirmed");
        assert_eq!(stored.completed_at, Some(2));
        assert_eq!(due_receipts(&c, 10, 10).unwrap().len(), 1);
    }

    #[test]
    fn owner_accepts_only_exact_binding_and_downloader_consumes_signed_ack() {
        let c = conn();
        insert_event(&c, &event("owner")).unwrap();
        assert_eq!(
            accept_owner_receipt(&c, "e", "r", "p", "t", "a", "s", 3, 2).unwrap(),
            "accepted"
        );
        assert_eq!(
            accept_owner_receipt(&c, "e", "other", "p", "t", "a", "s", 3, 3).unwrap(),
            "rejected"
        );
        insert_event(
            &c,
            &ShareDownloadEvent {
                event_id: "d".into(),
                transfer_id: "td".into(),
                ..event("downloader")
            },
        )
        .unwrap();
        complete_downloader_event(&c, "d", "sha", 3, r#"{"receipt_id":"r"}"#, 2).unwrap();
        ack_receipt(&c, "d", "r", "ack", "accepted", "other").unwrap();
        assert_eq!(event_by_id(&c, "d").unwrap().unwrap().status, "completed_unconfirmed");
        assert_eq!(due_receipts(&c, 100, 10).unwrap().len(), 1);
        ack_receipt(&c, "d", "r", "ack", "accepted", "p").unwrap();
        assert_eq!(event_by_id(&c, "d").unwrap().unwrap().status, "confirmed");
        assert_eq!(due_receipts(&c, 100, 10).unwrap().len(), 0);

        insert_event(
            &c,
            &ShareDownloadEvent {
                event_id: "abandoned".into(),
                transfer_id: "ta".into(),
                ..event("downloader")
            },
        ).unwrap();
        complete_downloader_event(&c, "abandoned", "sha", 3, r#"{"receipt_id":"ra"}"#, 2).unwrap();
        abandon_receipt(&c, "abandoned").unwrap();
        ack_receipt(&c, "abandoned", "ra", "ack-a", "accepted", "p").unwrap();
        assert_eq!(event_by_id(&c, "abandoned").unwrap().unwrap().status, "abandoned");
    }

    #[test]
    fn rejected_commit_finalizes_only_the_bound_downloader_event() {
        let c = conn();
        insert_event(&c, &event("downloader")).unwrap();
        reject_downloader_event(&c, "t", "other", 3).unwrap();
        assert_eq!(event_by_id(&c, "e").unwrap().unwrap().status, "received");
        reject_downloader_event(&c, "t", "p", 4).unwrap();
        let stored = event_by_id(&c, "e").unwrap().unwrap();
        assert_eq!(stored.status, "rejected");
        assert_eq!(stored.completed_at, Some(4));
    }

    #[test]
    fn deleted_history_keeps_minimal_tombstone_for_late_receipts() {
        let c = conn();
        insert_event(&c, &event("owner")).unwrap();
        delete_event(&c, "e").unwrap();
        assert!(event_by_id(&c, "e").unwrap().is_none());
        assert!(tombstone_receipt(&c, "e", "r").unwrap());
    }
}
