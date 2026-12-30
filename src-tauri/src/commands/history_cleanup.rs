// 单会话本机历史清理：确认范围冻结、分批删除、可续跑、附件按引用回收。
//
// 这里只处理「本机历史」：个人记录（favorites）与群任务/群文件资产不随清空消失。
// 群聊用逻辑时钟边界阻止旧历史回灌；单聊用冻结的消息 id 上限。新到达的消息 id 更大，
// 不在本次范围，因此清理过程中收到的新消息会保留。
use std::collections::{BTreeSet, HashMap, HashSet as Set};

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryPreview {
    through_id: i64,
    boundary: i64,
    count: usize,
    attachments: usize,
    reclaimable_bytes: u64,
    retained_attachments: usize,
    retained_reasons: Vec<String>,
}

#[derive(serde::Serialize, Debug, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct HistoryCleanupResult {
    pub removed: usize,
    pub freed_bytes: u64,
    pub pending_attachments: usize,
}

#[derive(serde::Serialize, Debug, Clone, Copy)]
#[serde(rename_all = "camelCase")]
pub struct FileReclaimResult {
    pub freed_bytes: u64,
    pub pending_attachments: usize,
}

fn bubble_kinds() -> String {
    crate::protocol::sql_kind_list(&[], |c| c == crate::protocol::KindClass::Bubble)
}

fn history_preview(conn: &rusqlite::Connection, conv: &str) -> rusqlite::Result<HistoryPreview> {
    let kinds = bubble_kinds();
    conn.query_row(
        &format!(
            "SELECT COALESCE(MAX(id),0), COUNT(*), COUNT(CASE WHEN kind IN ('image','file') THEN 1 END)
               FROM messages WHERE conv_id=?1 AND kind IN ({kinds})"
        ),
        [conv],
        |r| {
            Ok(HistoryPreview {
                through_id: r.get(0)?,
                count: r.get(1)?,
                attachments: r.get(2)?,
                boundary: db::get_clock(conn, conv),
                reclaimable_bytes: 0,
                retained_attachments: 0,
                retained_reasons: Vec::new(),
            })
        },
    )
}

fn history_batch(
    conn: &rusqlite::Connection,
    conv: &str,
    through: i64,
) -> rusqlite::Result<Vec<String>> {
    let kinds = bubble_kinds();
    let mut stmt = conn.prepare(&format!(
        "SELECT msg_id FROM messages WHERE conv_id=?1 AND id<=?2 AND kind IN ({kinds}) ORDER BY id LIMIT 250"
    ))?;
    let rows = stmt.query_map(rusqlite::params![conv, through], |r| r.get(0))?;
    rows.collect()
}

fn file_path_of(content: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(content)
        .ok()
        .and_then(|v| v.get("path").and_then(|p| p.as_str()).map(str::to_owned))
        .filter(|p| !p.trim().is_empty())
}

fn attachment_paths(
    conn: &rusqlite::Connection,
    conv: &str,
    through: i64,
) -> rusqlite::Result<Vec<Option<String>>> {
    let kinds = bubble_kinds();
    let mut stmt = conn.prepare(&format!(
        "SELECT content FROM messages
          WHERE conv_id=?1 AND id<=?2 AND kind IN ({kinds}) AND kind IN ('image','file')"
    ))?;
    let rows = stmt.query_map(rusqlite::params![conv, through], |r| r.get::<_, String>(0))?;
    let mut out = Vec::new();
    for content in rows {
        out.push(file_path_of(&content?));
    }
    Ok(out)
}

/// 在删除前冻结本次任务的候选附件清单（含空哨兵，文本-only 任务也有 scope）。
fn snapshot_history_cleanup_files(
    conn: &rusqlite::Connection,
    conv: &str,
    through: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO history_cleanup_files(conv_id,through_id,path) VALUES(?1,?2,'')",
        rusqlite::params![conv, through],
    )?;
    for path in attachment_paths(conn, conv, through)?.into_iter().flatten() {
        conn.execute(
            "INSERT OR IGNORE INTO history_cleanup_files(conv_id,through_id,path) VALUES(?1,?2,?3)",
            rusqlite::params![conv, through, path],
        )?;
    }
    Ok(())
}

/// 内容层（合并转发/任务卡/群文件）仍可能按 cid 取字节；只把真正无主的完成行视为可回收。
fn referenced_by_content_store(
    conn: &rusqlite::Connection,
    path: &str,
    range: Option<(&str, i64)>,
) -> bool {
    let (exclude, conv, through) = match range {
        Some((conv, through)) => (true, conv, through),
        None => (false, "", 0),
    };
    conn.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM content_transfers ct
            WHERE ct.path=?1
              AND (
                ct.status NOT IN ('complete','rejected')
                OR EXISTS (SELECT 1 FROM group_files gf WHERE gf.sha256=ct.cid)
                OR EXISTS (
                     SELECT 1 FROM messages m
                      WHERE m.content LIKE '%' || ct.cid || '%'
                        AND NOT (?2 AND m.conv_id=?3 AND m.id<=?4)
                )
                -- 老收藏没有独立副本（无 favorite_content_refs 行）：它只能继续依赖原内容台账，
                -- 在这些字节被保护到收藏迁移/删除之前不能回收。新收藏已有独立副本，不在此列。
                OR EXISTS (
                     SELECT 1 FROM favorites f
                      WHERE instr(f.content, ct.cid) > 0
                        AND NOT EXISTS (
                              SELECT 1 FROM favorite_content_refs r
                               WHERE r.favorite_id=f.id AND r.cid=ct.cid
                        )
                )
              )
         )",
        rusqlite::params![path, exclude as i64, conv, through],
        |r| r.get::<_, bool>(0),
    )
    .unwrap_or(true)
}

/// 内容层（cid 字符串）引用的批量快照：一次扫描 messages/favorites/group_files，
/// 之后每个候选只查 `content_transfers` 的 path 索引并做内存集合判断，避免每个
/// 附件都 `LIKE '%cid%'` 扫 5 万条消息（P1-09）。
#[derive(Default)]
struct ContentRefSnapshot {
    complete: bool,
    all_cids: Set<String>,
    outside_cids: Set<String>,
    group_shas: Set<String>,
    old_favorite_cids: Set<String>,
}

fn hex64_tokens(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut run = String::new();
    let flush = |run: &mut String, out: &mut Vec<String>| {
        if run.len() == 64 {
            out.push(run.clone());
        }
        run.clear();
    };
    for ch in content.chars() {
        if ch.is_ascii_hexdigit() {
            run.push(ch.to_ascii_lowercase());
        } else {
            flush(&mut run, &mut out);
        }
    }
    flush(&mut run, &mut out);
    out
}

fn load_content_ref_snapshot(
    conn: &rusqlite::Connection,
    range: Option<(&str, i64)>,
) -> ContentRefSnapshot {
    let mut snap = ContentRefSnapshot {
        complete: true,
        ..Default::default()
    };
    // 消息正文里的 64 位十六进制串（cid/sha256）。
    let mut stmt = match conn.prepare("SELECT conv_id,id,content FROM messages") {
        Ok(stmt) => stmt,
        Err(_) => {
            snap.complete = false;
            return snap;
        }
    };
    let Ok(rows) = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?))
    }) else {
        snap.complete = false;
        return snap;
    };
    for row in rows {
        let Ok((conv, id, content)) = row else {
            snap.complete = false;
            return snap;
        };
        let in_range = range.is_some_and(|(scope_conv, through)| conv == scope_conv && id <= through);
        for token in hex64_tokens(&content) {
            snap.all_cids.insert(token.clone());
            if !in_range {
                snap.outside_cids.insert(token);
            }
        }
    }
    drop(stmt);
    if let Ok(mut stmt) = conn.prepare("SELECT sha256 FROM group_files") {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for sha in rows.flatten() {
                snap.group_shas.insert(sha.to_ascii_lowercase());
            }
        } else {
            snap.complete = false;
        }
    } else {
        snap.complete = false;
    }
    // 旧收藏（没有 favorite_content_refs 行）仍依赖内容台账的 cid；新收藏有独立副本，不在此列。
    let mut refs_by_fav: HashMap<String, Set<String>> = HashMap::new();
    if let Ok(mut stmt) = conn.prepare("SELECT favorite_id,cid FROM favorite_content_refs") {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
            for row in rows.flatten() {
                refs_by_fav.entry(row.0).or_default().insert(row.1.to_ascii_lowercase());
            }
        }
    }
    if let Ok(mut stmt) = conn.prepare("SELECT id,content FROM favorites") {
        if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
            for row in rows.flatten() {
                let refs = refs_by_fav.get(&row.0);
                for token in hex64_tokens(&row.1) {
                    if !refs.is_some_and(|set| set.contains(&token)) {
                        snap.old_favorite_cids.insert(token);
                    }
                }
            }
        } else {
            snap.complete = false;
        }
    } else {
        snap.complete = false;
    }
    snap
}

fn canonical_root(path: &std::path::Path) -> Option<std::path::PathBuf> {
    std::fs::canonicalize(path).ok()
}

fn allowed_roots(s: &AppState) -> Vec<std::path::PathBuf> {
    let downloads = s
        .downloads_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let mut dirs = vec![s.sent_dir.clone(), s.favorites_dir.clone(), downloads];
    // `downloads_dir_history` 里的旧接收目录也曾由本应用托管。只把设置里明确记录过、
    // 仍存在的目录纳入受管根，绝不把任意路径当受管目录；旧目录文件仍要求有 managed_copies
    // 登记、摘要/身份一致且零引用才会进入隔离回收。
    let history = {
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let raw = db::get_setting(&conn, crate::user_dirs::RECEIVE_HISTORY_KEY);
        crate::user_dirs::parse_history(raw)
    };
    dirs.extend(history.into_iter().map(std::path::PathBuf::from));
    dirs.into_iter()
        .filter_map(|p| canonical_root(&p))
        .collect()
}

fn path_parent_allowed_in(roots: &[std::path::PathBuf], path: &std::path::Path) -> bool {
    path.parent()
        .and_then(canonical_root)
        .is_some_and(|parent| roots.contains(&parent))
}

fn path_parent_allowed(s: &AppState, path: &std::path::Path) -> bool {
    path_parent_allowed_in(&allowed_roots(s), path)
}

/// 只认「某个受管根目录的直接普通文件」。不跟随符号链接、不接受子目录或越权路径。
fn managed_path_allowed(s: &AppState, path: &std::path::Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let roots = allowed_roots(s);
    if !path_parent_allowed_in(&roots, path) {
        return false;
    }
    std::fs::canonicalize(path)
        .map(|real| roots.iter().any(|root| real.starts_with(root) && real.parent() == Some(root.as_path())))
        .unwrap_or(false)
}

fn hardlink_count(path: &std::path::Path) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(path).map(|m| m.nlink()).unwrap_or(1)
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let Ok(file) = std::fs::File::open(path) else {
            return 1;
        };
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
        if ok != 0 {
            info.nNumberOfLinks as u64
        } else {
            1
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        1
    }
}

fn managed_row(conn: &rusqlite::Connection, path: &str) -> Option<(String, i64, bool)> {
    conn.query_row(
        "SELECT digest, bytes, retired FROM managed_copies WHERE path=?1",
        [path],
        |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)),
    )
    .optional()
    .ok()
    .flatten()
}

// P1-09：一次加载预览所需的全部引用/索引快照，随后只在无数据库锁的情况下做文件系统
// 检查（stat / hardlink_count）与内存集合判断，避免每个附件反复扫 messages。
struct ReclaimSnapshot {
    managed: HashMap<String, (String, i64, bool)>,
    by_group: HashMap<(String, i64), Vec<String>>,
    favorite_paths: Set<String>,
    outside_message_paths: Set<String>,
    direct_inflight_paths: Set<String>,
    content_rows: HashMap<String, Vec<(String, String)>>,
    content_refs: ContentRefSnapshot,
}

fn load_reclaim_snapshot(
    conn: &rusqlite::Connection,
    range: Option<(&str, i64)>,
) -> Result<ReclaimSnapshot, String> {
    let mut managed: HashMap<String, (String, i64, bool)> = HashMap::new();
    let mut by_group: HashMap<(String, i64), Vec<String>> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT path,digest,bytes,retired FROM managed_copies")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)? != 0,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (path, digest, bytes, retired) = row.map_err(|e| e.to_string())?;
            if !retired {
                by_group
                    .entry((digest.clone(), bytes))
                    .or_default()
                    .push(path.clone());
            }
            managed.insert(path, (digest, bytes, retired));
        }
    }
    let mut favorite_paths = Set::new();
    {
        let mut stmt = conn
            .prepare("SELECT media_path,content FROM favorites")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, Option<String>>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (media, content) = row.map_err(|e| e.to_string())?;
            if let Some(m) = media {
                favorite_paths.insert(m);
            }
            if let Some(p) = file_path_of(&content) {
                favorite_paths.insert(p);
            }
        }
    }
    let mut outside_message_paths = Set::new();
    {
        let mut stmt = conn
            .prepare("SELECT conv_id,id,content FROM messages")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (conv, id, content) = row.map_err(|e| e.to_string())?;
            let in_range =
                range.is_some_and(|(scope_conv, through)| conv == scope_conv && id <= through);
            if !in_range {
                if let Some(p) = file_path_of(&content) {
                    outside_message_paths.insert(p);
                }
            }
        }
    }
    let mut direct_inflight_paths = Set::new();
    for sql in [
        "SELECT local_path FROM file_outbox",
        "SELECT path FROM file_transfers WHERE path IS NOT NULL AND status NOT IN ('done','cancelled','failed')",
        "SELECT ft.path FROM file_transfers ft JOIN group_files gf ON gf.transfer_id=ft.id
          WHERE ft.path IS NOT NULL AND gf.status <> 'cancelled'",
        "SELECT path FROM custom_stickers WHERE path IS NOT NULL",
        "SELECT original_path FROM custom_stickers WHERE original_path IS NOT NULL",
    ] {
        let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for row in rows {
            direct_inflight_paths.insert(row.map_err(|e| e.to_string())?);
        }
    }
    let mut content_rows: HashMap<String, Vec<(String, String)>> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT path,cid,status FROM content_transfers WHERE path IS NOT NULL")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (path, cid, status) = row.map_err(|e| e.to_string())?;
            content_rows.entry(path).or_default().push((cid, status));
        }
    }
    let content_refs = load_content_ref_snapshot(conn, range);
    Ok(ReclaimSnapshot {
        managed,
        by_group,
        favorite_paths,
        outside_message_paths,
        direct_inflight_paths,
        content_rows,
        content_refs,
    })
}

fn estimate_reclaim_snapshot(
    self_conv: bool,
    roots: &[std::path::PathBuf],
    attachments: &[Option<String>],
    snap: &ReclaimSnapshot,
    range: Option<(&str, i64)>,
) -> (u64, usize, Vec<String>) {
    let mut candidates: BTreeSet<String> = BTreeSet::new();
    let mut reasons: BTreeSet<&'static str> = BTreeSet::new();

    for path in attachments {
        let Some(raw) = path.as_deref() else {
            reasons.insert("unmanaged");
            continue;
        };
        let p = std::path::Path::new(raw);
        let eligible = snap.managed.contains_key(raw) && path_parent_allowed_in(roots, p);
        let regular = std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file());
        let mut why: Option<&'static str> = None;
        if self_conv {
            why = Some("favorite");
        } else if !eligible {
            why = Some("unmanaged");
        } else if !regular {
            why = Some("missing");
        } else if snap.favorite_paths.contains(raw) {
            why = Some("favorite");
        } else if snap.outside_message_paths.contains(raw) {
            why = Some("other_chat");
        } else if snap.direct_inflight_paths.contains(raw) {
            why = Some("in_flight");
        } else if let Some(rows) = snap.content_rows.get(raw) {
            // 内容台账存在才需要判断；快照不完整时按“仍被引用”处理（保守宁可不删）。
            let mut blocked = !snap.content_refs.complete;
            if !blocked {
                for (cid, status) in rows {
                    if !matches!(status.as_str(), "complete" | "rejected") {
                        blocked = true;
                        break;
                    }
                    let cid = cid.to_ascii_lowercase();
                    if snap.content_refs.group_shas.contains(&cid)
                        || snap.content_refs.old_favorite_cids.contains(&cid)
                    {
                        blocked = true;
                        break;
                    }
                    let message_ref = if range.is_some() {
                        snap.content_refs.outside_cids.contains(&cid)
                    } else {
                        snap.content_refs.all_cids.contains(&cid)
                    };
                    if message_ref {
                        blocked = true;
                        break;
                    }
                }
            }
            if blocked {
                why = Some("in_flight");
            }
        }
        if let Some(why) = why {
            reasons.insert(why);
        } else {
            candidates.insert(raw.to_owned());
        }
    }

    let mut shared_groups: BTreeSet<(String, i64)> = BTreeSet::new();
    for raw in &candidates {
        let Some((digest, bytes, _)) = snap.managed.get(raw) else {
            continue;
        };
        let Ok(meta) = std::fs::metadata(raw) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let links = hardlink_count(std::path::Path::new(raw));
        if links <= 1 {
            continue;
        }
        let group = (digest.clone(), *bytes);
        let existing: Vec<String> = snap
            .by_group
            .get(&group)
            .map(|members| {
                members
                    .iter()
                    .filter(|m| std::path::Path::new(m).is_file())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let all_in_range = existing.iter().all(|m| candidates.contains(m));
        if !all_in_range || links > existing.len() as u64 {
            shared_groups.insert(group);
        }
    }
    if !shared_groups.is_empty() {
        candidates.retain(|raw| {
            snap.managed
                .get(raw)
                .map(|(digest, bytes, _)| !shared_groups.contains(&(digest.clone(), *bytes)))
                .unwrap_or(true)
        });
        reasons.insert("shared");
    }

    let mut bytes_freed = 0u64;
    let mut counted_groups: BTreeSet<(String, i64)> = BTreeSet::new();
    let mut seen_single: BTreeSet<String> = BTreeSet::new();
    for raw in &candidates {
        let Some((digest, bytes, _)) = snap.managed.get(raw) else {
            continue;
        };
        let p = std::path::Path::new(raw);
        let Ok(meta) = std::fs::metadata(p) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let links = hardlink_count(p);
        if links <= 1 {
            if seen_single.insert(raw.clone()) {
                bytes_freed = bytes_freed.saturating_add((*bytes).max(0) as u64);
            }
            continue;
        }
        let group = (digest.clone(), *bytes);
        if !counted_groups.insert(group.clone()) {
            continue;
        }
        let members: Vec<String> = snap
            .by_group
            .get(&group)
            .map(|members| {
                members
                    .iter()
                    .filter(|m| std::path::Path::new(m).is_file())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let all_in_range = members.iter().all(|m| candidates.contains(m));
        if all_in_range && links <= members.len() as u64 {
            bytes_freed = bytes_freed.saturating_add((*bytes).max(0) as u64);
        }
    }
    let retained_count = attachments
        .iter()
        .filter(|p| p.as_deref().map_or(true, |raw| !candidates.contains(raw)))
        .count();
    let mut out: Vec<String> = reasons.into_iter().map(str::to_owned).collect();
    out.sort();
    (bytes_freed, retained_count, out)
}

#[tauri::command(async)]
pub async fn preview_history_cleanup(
    state: State<'_, Arc<AppState>>,
    conv_id: String,
) -> Result<HistoryPreview, String> {
    let s = state.inner().clone();
    if conv_id == s.device_id {
        // 后台继续补录旧自聊；确认清理时还会同步补齐范围内每一条，失败就拒绝删除。
        schedule_self_record_import(&s);
    }
    let roots = allowed_roots(&s);
    tokio::task::spawn_blocking(move || -> Result<HistoryPreview, String> {
        let (mut preview, attachments, snapshot) = {
            let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
            let preview = history_preview(&conn, &conv_id).map_err(|e| e.to_string())?;
            let attachments =
                attachment_paths(&conn, &conv_id, preview.through_id).map_err(|e| e.to_string())?;
            let snapshot = load_reclaim_snapshot(&conn, Some((&conv_id, preview.through_id)))?;
            (preview, attachments, snapshot)
        };
        // 数据库锁已释放：下面的 stat/hardlink_count 全部在锁外执行。
        let (bytes, retained, reasons) = estimate_reclaim_snapshot(
            conv_id == s.device_id,
            &roots,
            &attachments,
            &snapshot,
            Some((&conv_id, preview.through_id)),
        );
        preview.reclaimable_bytes = bytes;
        preview.retained_attachments = retained;
        preview.retained_reasons = reasons;
        Ok(preview)
    })
    .await
    .map_err(|e| e.to_string())?
}

fn run_history_cleanup(s: &AppState, conv: &str, through: i64) -> Result<HistoryCleanupResult, String> {
    static CLEANUP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = CLEANUP_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut removed = 0usize;
    loop {
        let batch = {
            let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
            history_batch(&conn, conv, through).map_err(|e| e.to_string())?
        };
        if batch.is_empty() {
            break;
        }
        {
            let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
            // P0-02：清空历史不调用 signal_cancel_slots，也不取消在途文件；只删除消息行，
            // 在途队列/台账与受管资源保留，传输终态后由回收器复核。
            let n = db::delete_messages_preserving_inflight(&conn, &batch)
                .map_err(|e| e.to_string())?;
            if n == 0 {
                return Err("HISTORY_CLEANUP_NO_PROGRESS".to_string());
            }
            removed += n;
        }
        std::thread::yield_now();
    }
    let (scoped, scope_paths) = {
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare("SELECT path FROM history_cleanup_files WHERE conv_id=?1")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([conv], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        let mut all = Vec::new();
        for row in rows {
            all.push(row.map_err(|e| e.to_string())?);
        }
        let scoped = !all.is_empty();
        let paths: BTreeSet<String> = all.into_iter().filter(|p| !p.is_empty()).collect();
        (scoped, paths)
    };
    let (freed_bytes, pending_attachments) = if scoped {
        collect_retired_files_report_scoped(s, Some(&scope_paths))
    } else {
        // 兼容旧版本留下的清理任务（没有冻结候选清单）：退回全局回收。
        collect_retired_files_report_scoped(s, None)
    };
    // 只有本次范围（或兼容旧任务）的附件都处理完，才清任务与候选清单；仍有在途/待重试
    // 时保留，重启后继续核账。统计量始终只来自本次 scope。
    if !scoped || pending_attachments == 0 {
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let _ = conn.execute(
            "DELETE FROM history_cleanup_files WHERE conv_id=?1",
            [conv],
        );
        let _ = conn.execute(
            "DELETE FROM history_cleanup WHERE conv_id=?1 AND through_id<=?2",
            rusqlite::params![conv, through],
        );
    }
    Ok(HistoryCleanupResult {
        removed,
        freed_bytes,
        pending_attachments,
    })
}

fn validate_history_range(
    conn: &rusqlite::Connection,
    conv_id: &str,
    through_id: i64,
    boundary: i64,
) -> Result<(), String> {
    let current = history_preview(conn, conv_id).map_err(|e| e.to_string())?;
    if through_id < 0 || through_id > current.through_id || boundary > current.boundary {
        return Err("STALE_HISTORY_PREVIEW".to_owned());
    }
    Ok(())
}

#[tauri::command(async)]
pub async fn clear_local_history(
    state: State<'_, Arc<AppState>>,
    conv_id: String,
    through_id: i64,
    boundary: i64,
) -> Result<HistoryCleanupResult, String> {
    let s = state.inner().clone();
    {
        let s = s.clone();
        let conv_id = conv_id.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
            validate_history_range(&conn, &conv_id, through_id, boundary)
        })
        .await
        .map_err(|e| e.to_string())??;
    }
    // 自聊：先把范围内尚未归档的消息真正复制/登记成个人记录；任一条失败都不删除历史。
    if conv_id == s.device_id && through_id > 0 {
        archive_self_records_before_clear(&s, through_id).await?;
    }
    let s = s.clone();
    let conv_id = conv_id.clone();
    tokio::task::spawn_blocking(move || -> Result<HistoryCleanupResult, String> {
        {
            let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
            validate_history_range(&conn, &conv_id, through_id, boundary)?;
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            if let Some(gid) = conv_id.strip_prefix("group:") {
                let old = db::get_setting_checked(&tx, &db::clear_boundary_key(gid))
                    .map_err(|e| e.to_string())?
                    .and_then(|v| v.parse::<i64>().ok())
                    .unwrap_or_default();
                db::set_clear_boundary(&tx, gid, boundary.max(old)).map_err(|e| e.to_string())?;
            }
            tx.execute(
                "INSERT INTO history_cleanup(conv_id,through_id,boundary) VALUES(?1,?2,?3)
                 ON CONFLICT(conv_id) DO UPDATE SET
                   through_id=MAX(through_id,excluded.through_id),
                   boundary=MAX(boundary,excluded.boundary)",
                rusqlite::params![conv_id, through_id, boundary],
            )
            .map_err(|e| e.to_string())?;
            snapshot_history_cleanup_files(&tx, &conv_id, through_id)
                .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
        }
        run_history_cleanup(&s, &conv_id, through_id)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 启动时的回收恢复（不依赖网络开始）：对账上次隔离日志并补完/重试回收。
pub(crate) fn resume_file_reclaim(s: &AppState) {
    recover_reclaim_quarantine(s);
    let _ = collect_retired_files_report(s);
}

pub fn resume_history_cleanup(state: &Arc<AppState>) {
    let s = state.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let _ = repair_shared_favorite_copies(&s);
        let _ = collect_retired_files_report(&s);
        let jobs = (|| -> rusqlite::Result<Vec<(String, i64)>> {
            let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
            let mut stmt = conn.prepare("SELECT conv_id,through_id FROM history_cleanup")?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
            rows.collect()
        })();
        let Ok(jobs) = jobs else {
            s.logger
                .warn("history", "code=CLEANUP_READ_FAILED".to_string());
            return;
        };
        for (conv, through) in jobs {
            if run_history_cleanup(&s, &conv, through).is_err() {
                s.logger
                    .warn("history", "code=CLEANUP_RETRY_PENDING".to_string());
            }
        }
    });
}

#[tauri::command(async)]
pub async fn retry_file_reclaim(state: State<'_, Arc<AppState>>) -> Result<FileReclaimResult, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || {
        let (freed_bytes, pending_attachments) = collect_retired_files_report(&s);
        FileReclaimResult {
            freed_bytes,
            pending_attachments,
        }
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
#[test]
fn history_preview_excludes_tasks_and_later_arrivals() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(db::SCHEMA).unwrap();
    let add = |id: &str, kind: &str| {
        conn.execute("INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts) VALUES(?1,'group:x','a','b',?2,'sample',1)", rusqlite::params![id, kind]).unwrap();
    };
    add("old", "text");
    add("task", "todo");
    let preview = history_preview(&conn, "group:x").unwrap();
    add("later", "text");
    assert_eq!(preview.count, 1);
    let batch = history_batch(&conn, "group:x", preview.through_id).unwrap();
    assert_eq!(batch, ["old"]);
    db::delete_messages(&conn, &batch).unwrap();
    assert!(history_batch(&conn, "group:x", preview.through_id)
        .unwrap()
        .is_empty());
    assert_eq!(history_preview(&conn, "group:x").unwrap().count, 1);
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        2
    );
}

/// 只允许**不可变内部对象**互相共享 inode：`sent` 与 `favorites`。
///
/// `downloads`（接收目录）是用户会通过资源管理器原地改动/替换的文件；曾经把收藏副本
/// 硬链接到接收文件，用户改一下接收文件就会连带改掉收藏快照（本轮 P0-01）。下载目录
/// 仍然登记 `managed_copies` 以便清理，但永远不参与硬链接共享，两个方向都不行。
fn immutable_share_roots(s: &AppState) -> Vec<std::path::PathBuf> {
    [s.sent_dir.clone(), s.favorites_dir.clone()]
        .into_iter()
        .filter_map(|p| canonical_root(&p))
        .collect()
}

/// 必须是某个不可变受管根目录的直接普通文件，且不是符号链接。
fn path_is_immutable_shareable_in(
    roots: &[std::path::PathBuf],
    path: &std::path::Path,
) -> bool {
    if !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let Ok(real) = std::fs::canonicalize(path) else {
        return false;
    };
    roots.iter().any(|root| {
        real.starts_with(root) && real.parent() == Some(root.as_path())
    })
}

/// 在锁内登记受管副本并挑出**允许共享**的已有副本；不在这里做文件 IO。
///
/// 返回的 prior 仅是候选；调用方必须在真正硬链接前再次按同一策略校验（`try_share_verified`）。
pub(crate) fn index_managed_copy_record(
    conn: &rusqlite::Connection,
    share_roots: &[std::path::PathBuf],
    path: &std::path::Path,
    hash: &str,
    size: u64,
) -> Option<String> {
    let key = path.to_string_lossy().to_string();
    let target_shareable = path_is_immutable_shareable_in(share_roots, path);
    let prior = if target_shareable {
        let mut found = None;
        if let Ok(mut stmt) = conn.prepare(
            "SELECT path FROM managed_copies
              WHERE digest=?1 AND bytes=?2 AND retired=0 AND path<>?3
              ORDER BY rowid DESC",
        ) {
            if let Ok(rows) = stmt.query_map(
                rusqlite::params![hash, size, key],
                |r| r.get::<_, String>(0),
            ) {
                for candidate in rows.flatten() {
                    if path_is_immutable_shareable_in(
                        share_roots,
                        std::path::Path::new(&candidate),
                    ) {
                        found = Some(candidate);
                        break;
                    }
                }
            }
        }
        found
    } else {
        None
    };
    if conn
        .execute(
            "INSERT OR REPLACE INTO managed_copies(path,digest,bytes) VALUES(?1,?2,?3)",
            rusqlite::params![key, hash, size],
        )
        .is_err()
    {
        return None;
    }
    let _ = record_managed_identity(conn, path);
    prior
}

/// 只有源和目标都属于不可变内部受管根目录时才真正共享；下载目录永不进入此路径。
fn try_share_verified(
    roots: &[std::path::PathBuf],
    source: &std::path::Path,
    target: &std::path::Path,
    digest: &str,
) -> bool {
    if !path_is_immutable_shareable_in(roots, source)
        || !path_is_immutable_shareable_in(roots, target)
    {
        return false;
    }
    share_verified_bytes(source, target, digest);
    hardlink_count(target) > 1
}

// A private path per owner keeps legacy media lookup working. Filesystems with hard links
// already implement atomic reference counting. Unsupported volumes retain independent copies.
pub(crate) async fn index_managed_copy(s: &AppState, path: &std::path::Path, size: u64) {
    // 只登记受管根目录下的副本；用户原始文件（例如尚未复制的表情原图）永远不进入
    // 可回收索引，避免清理逻辑有机会碰用户自己的目录。
    if !path_parent_allowed(s, path) {
        return;
    }
    let target = path.to_owned();
    let Ok(Ok(hash)) =
        tokio::task::spawn_blocking(move || crate::network::file::sha256_file_hex(&target)).await
    else {
        return;
    };
    let share_roots = immutable_share_roots(s);
    let prior = {
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        index_managed_copy_record(&conn, &share_roots, path, &hash, size)
    };
    if let Some(prior) = prior {
        let target = path.to_owned();
        let roots = share_roots;
        let _ = tokio::task::spawn_blocking(move || {
            try_share_verified(
                &roots,
                std::path::Path::new(&prior),
                &target,
                &hash,
            );
        })
        .await;
    }
}

/// 把一条已被硬链接共享的收藏副本换成独立 inode（流式复制 + fsync + 摘要校验 + 原子替换）。
///
/// 用于修复升级前已经产生的共享：旧实现允许收藏副本与 downloads 共享 inode。
/// 只有在摘要与登记的 `managed_copies.digest` 一致时才替换；不一致返回错误，交给调用方留痕，
/// 不把已损坏的内容假装成可验证快照。
pub(crate) fn break_shared_favorite_inode(
    path: &std::path::Path,
    expected_digest: Option<&str>,
) -> Result<bool, String> {
    if !std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        return Ok(false);
    }
    if hardlink_count(path) <= 1 {
        return Ok(false);
    }
    let parent = path
        .parent()
        .ok_or_else(|| "收藏副本没有父目录".to_string())?;
    let tmp = parent.join(format!(".favorite-isolate-{}.tmp", Uuid::new_v4()));
    let copy_result = (|| -> Result<(), String> {
        let mut src = std::fs::File::open(path).map_err(|e| format!("打开共享收藏失败：{e}"))?;
        let mut dst = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("创建隔离副本失败：{e}"))?;
        std::io::copy(&mut src, &mut dst).map_err(|e| format!("复制隔离收藏失败：{e}"))?;
        dst.sync_all().map_err(|e| format!("同步隔离收藏失败：{e}"))?;
        drop(dst);
        drop(src);
        let actual = crate::network::file::sha256_file_hex(&tmp)
            .map_err(|e| format!("校验隔离收藏失败：{e}"))?;
        if let Some(expected) = expected_digest {
            if !actual.eq_ignore_ascii_case(expected) {
                return Err("隔离副本摘要与登记不一致".to_string());
            }
        }
        crate::private_fs::restrict_to_owner(&tmp);
        std::fs::rename(&tmp, path).map_err(|e| format!("替换共享收藏失败：{e}"))?;
        Ok(())
    })();
    if let Err(error) = copy_result {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    // 替换后原 inode 只被接收目录引用；收藏路径现在指向独立 inode。
    Ok(hardlink_count(path) == 1)
}

/// 修复旧版本遗留的“收藏副本与接收文件共享 inode”。幂等：nlink=1 的路径直接跳过。
pub(crate) fn repair_shared_favorite_copies_in(
    conn: &rusqlite::Connection,
    favorites_dir: &std::path::Path,
) -> usize {
    let Some(root) = canonical_root(favorites_dir) else {
        return 0;
    };
    let roots = vec![root];
    let mut paths = BTreeSet::new();
    if let Ok(mut stmt) = conn.prepare(
        "SELECT path FROM managed_copies
          UNION SELECT media_path FROM favorites WHERE media_path IS NOT NULL
          UNION SELECT path FROM favorite_content_refs",
    ) {
        if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
            for raw in rows.flatten() {
                let path = std::path::Path::new(&raw);
                if path_parent_allowed_in(&roots, path) {
                    paths.insert(raw);
                }
            }
        }
    }
    let mut repaired = 0usize;
    for raw in paths {
        let path = std::path::Path::new(&raw);
        if hardlink_count(path) <= 1 {
            continue;
        }
        let expected = managed_row(conn, &raw).map(|(digest, _, _)| digest);
        match break_shared_favorite_inode(path, expected.as_deref()) {
            Ok(true) => {
                repaired += 1;
                if let Ok(meta) = std::fs::metadata(path) {
                    let digest = expected.or_else(|| {
                        crate::network::file::sha256_file_hex(path).ok()
                    });
                    if let Some(digest) = digest {
                        let _ = conn.execute(
                            "INSERT OR REPLACE INTO managed_copies(path,digest,bytes) VALUES(?1,?2,?3)",
                            rusqlite::params![raw, digest, meta.len() as i64],
                        );
                    }
                }
            }
            Ok(false) => {}
            Err(e) => {
                eprintln!("[gosslan] 收藏快照隔离修复失败 path={raw} err={e}");
            }
        }
    }
    repaired
}

/// 启动后调用：现有收藏副本若仍与 downloads 共享 inode，先复制成独立文件再放行使用。
pub(crate) fn repair_shared_favorite_copies(s: &AppState) -> usize {
    static REPAIR_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = REPAIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let repaired = repair_shared_favorite_copies_in(&conn, &s.favorites_dir);
    if repaired > 0 {
        s.logger.info(
            "favorites",
            format!("收藏快照隔离修复完成 count={repaired}"),
        );
    }
    repaired
}

/// 回收一个“生成了但业务行没写成”的副本：先删路径，再去掉索引行。
pub(crate) fn forget_managed_path(s: &AppState, raw: &str) {
    let path = std::path::Path::new(raw);
    if managed_path_allowed(s, path) {
        let _ = std::fs::remove_file(path);
    }
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let _ = conn.execute("DELETE FROM managed_copies WHERE path=?1", [raw]);
}

fn share_verified_bytes(source: &std::path::Path, target: &std::path::Path, digest: &str) {
    if !std::fs::symlink_metadata(source).is_ok_and(|m| m.is_file()) {
        return;
    }
    let tmp = target.with_file_name(format!("{}.link", Uuid::new_v4()));
    if std::fs::hard_link(source, &tmp).is_err() {
        return;
    }
    // Verify the linked inode, not just the path that used to refer to it.
    if crate::network::file::sha256_file_hex(&tmp).as_deref() != Ok(digest)
        || std::fs::rename(&tmp, target).is_err()
    {
        let _ = std::fs::remove_file(tmp);
    }
}

/// 文件身份：Windows 用卷序列号 + 文件索引（非路径派生），Unix 用 dev+ino。
/// 同名路径被替换成另一份文件时身份会变，回收器据此拒绝删除新文件。
fn file_identity_of(path: &std::path::Path) -> Option<String> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let file = std::fs::File::open(path).ok()?;
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
        if ok == 0 {
            return None;
        }
        Some(format!(
            "win:{:08x}:{:08x}:{:08x}",
            info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
        ))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(path).ok()?;
        Some(format!("unix:{:x}:{:x}", meta.dev(), meta.ino()))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = path;
        None
    }
}

fn record_managed_identity(conn: &rusqlite::Connection, path: &std::path::Path) -> Option<String> {
    let identity = file_identity_of(path)?;
    let _ = conn.execute(
        "INSERT INTO managed_reclaim(path,file_identity,updated_at) VALUES(?1,?2,?3)
         ON CONFLICT(path) DO UPDATE SET file_identity=excluded.file_identity, updated_at=excluded.updated_at",
        rusqlite::params![path.to_string_lossy(), identity, db::now_ms()],
    );
    Some(identity)
}

fn registered_identity(conn: &rusqlite::Connection, raw: &str) -> Option<String> {
    conn.query_row(
        "SELECT file_identity FROM managed_reclaim WHERE path=?1",
        [raw],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .filter(|v| !v.trim().is_empty())
}

/// 统一的“现在还有人引用这个路径吗”检查；所有引用都必须显式列出，未知一律按占用处理。
///
/// P1-09：所有等值查询都有对应索引（messages 的 JSON 路径表达式索引、favorites/
/// favorite_content_refs/file_outbox/file_transfers/custom_stickers 的 path 索引），
/// 不再为每个附件扫 5 万条 messages。内容层那一段保留它自己的 cid/LIKE 语义。
fn path_is_referenced_now(conn: &rusqlite::Connection, raw: &str) -> bool {
    let direct = conn
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM messages
                WHERE (CASE WHEN json_valid(content) THEN json_extract(content,'$.path') END)=?1
               UNION ALL SELECT 1 FROM file_outbox WHERE local_path=?1
               UNION ALL SELECT 1 FROM file_transfers
                WHERE path=?1 AND status NOT IN ('done','cancelled','failed')
               UNION ALL SELECT 1 FROM file_transfers ft
                JOIN group_files gf ON gf.transfer_id=ft.id
                WHERE ft.path=?1 AND gf.status <> 'cancelled'
               UNION ALL SELECT 1 FROM favorites
                WHERE media_path=?1
                   OR (CASE WHEN json_valid(content) THEN json_extract(content,'$.path') END)=?1
               UNION ALL SELECT 1 FROM favorite_content_refs WHERE path=?1
               UNION ALL SELECT 1 FROM custom_stickers WHERE path=?1 OR original_path=?1
             )",
            [raw],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(true);
    direct || referenced_by_content_store(conn, raw, None)
}

fn quarantine_file_for(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let parent = path.parent()?;
    let dir = parent.join(".gosslan-quarantine");
    crate::private_fs::create_private_dir(&dir).ok()?;
    // 不跟随替换隔离目录的符号链接，避免修改外部目录权限或将文件移出受管根。
    if !std::fs::symlink_metadata(&dir).ok()?.is_dir() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // 旧版曾对目录使用文件的 0600，缺少遍历权限。修复失败时保留原文件。
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).ok()?;
    }
    Some(dir.join(format!("{}-{}.bin", db::now_ms(), Uuid::new_v4())))
}

/// 隔离日志里的 qpath 只能是我们自己创造的那种：`<受管根>/.gosslan-quarantine/<普通文件>`。
/// 防止数据库被篡改后把任意路径当隔离文件删除。
fn quarantine_path_allowed(s: &AppState, qpath: &std::path::Path) -> bool {
    if !std::fs::symlink_metadata(qpath).is_ok_and(|m| m.is_file()) {
        return false;
    }
    let Some(parent) = qpath.parent() else {
        return false;
    };
    if parent.file_name().and_then(|n| n.to_str()) != Some(".gosslan-quarantine") {
        return false;
    }
    let Some(parent_real) = canonical_root(parent) else {
        return false;
    };
    let Some(grandparent) = parent_real.parent().and_then(canonical_root) else {
        return false;
    };
    allowed_roots(s).contains(&grandparent)
}

fn move_to_quarantine(
    conn: &rusqlite::Connection,
    path: &std::path::Path,
    digest: &str,
    bytes: i64,
    identity: &str,
) -> Result<std::path::PathBuf, String> {
    let raw = path.to_string_lossy().to_string();
    let qpath = quarantine_file_for(path).ok_or_else(|| "无法创建隔离目录".to_string())?;
    let qraw = qpath.to_string_lossy().to_string();
    conn.execute(
        "INSERT INTO reclaim_quarantine(path,quarantine_path,file_identity,digest,bytes,state,updated_at)
         VALUES(?1,?2,?3,?4,?5,'moving',?6)
         ON CONFLICT(path) DO UPDATE SET quarantine_path=excluded.quarantine_path,
           file_identity=excluded.file_identity, digest=excluded.digest, bytes=excluded.bytes,
           state='moving', updated_at=excluded.updated_at",
        rusqlite::params![raw, qraw, identity, digest, bytes, db::now_ms()],
    )
    .map_err(|e| format!("登记隔离任务失败：{e}"))?;
    if let Err(e) = std::fs::rename(path, &qpath) {
        // 文件被占用/跨卷/被杀软拦住：撤掉刚才的隔离登记，保留原文件等重试。
        let _ = conn.execute("DELETE FROM reclaim_quarantine WHERE path=?1", [&raw]);
        return Err(format!("移入隔离区失败（文件可能正在被读取）：{e}"));
    }
    conn.execute(
        "UPDATE reclaim_quarantine SET state='quarantined', updated_at=?2 WHERE path=?1",
        rusqlite::params![raw, db::now_ms()],
    )
    .map_err(|e| format!("更新隔离状态失败：{e}"))?;
    Ok(qpath)
}

fn restore_quarantined(
    conn: &rusqlite::Connection,
    raw: &str,
    qpath: &std::path::Path,
) -> bool {
    let original = std::path::Path::new(raw);
    if original.exists() || !qpath.is_file() {
        return false;
    }
    if std::fs::rename(qpath, original).is_err() {
        return false;
    }
    let _ = conn.execute("DELETE FROM reclaim_quarantine WHERE path=?1", [raw]);
    true
}

/// 启动/重试时对账隔离日志：rename 后未落库（moving）或已隔离未删除的条目。
/// 不在这里直接删文件；只修正状态，真正的引用复核与删除交给 `collect_retired_files_report`。
fn recover_reclaim_quarantine(s: &AppState) {
    let rows = {
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut stmt) = conn.prepare(
            "SELECT path,quarantine_path,file_identity,state FROM reclaim_quarantine",
        ) else {
            return;
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        }) else {
            return;
        };
        rows.flatten().collect::<Vec<_>>()
    };
    for (raw, qraw, identity, state) in rows {
        let original = std::path::Path::new(&raw);
        let qpath = std::path::Path::new(&qraw);
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        if state == "moving" {
            if qpath.is_file() {
                let _ = conn.execute(
                    "UPDATE reclaim_quarantine SET state='quarantined', updated_at=?2 WHERE path=?1",
                    rusqlite::params![raw, db::now_ms()],
                );
            } else if original.is_file() {
                let _ = conn.execute("DELETE FROM reclaim_quarantine WHERE path=?1", [&raw]);
            }
        } else if state == "quarantined" && !qpath.is_file() {
            let _ = conn.execute("DELETE FROM reclaim_quarantine WHERE path=?1", [&raw]);
        } else if state == "quarantined" && qpath.is_file() {
            // 隔离文件身份必须与登记一致；不一致说明被别的进程替换/改写，保留现场不删除。
            if file_identity_of(qpath).as_deref() != Some(identity.as_str()) {
                let _ = conn.execute(
                    "UPDATE reclaim_quarantine SET state='suspect', updated_at=?2 WHERE path=?1",
                    rusqlite::params![raw, db::now_ms()],
                );
            }
        }
    }
}

fn finalize_reclaimed_rows(conn: &rusqlite::Connection, raw: &str) {
    let _ = conn.execute(
        "DELETE FROM managed_copies WHERE path=?1 AND retired=1",
        [raw],
    );
    let _ = conn.execute("DELETE FROM managed_reclaim WHERE path=?1", [raw]);
    let _ = conn.execute("DELETE FROM reclaim_quarantine WHERE path=?1", [raw]);
    // 文件已真正移除；它独占的内容台账行也一起清掉，避免留下指向不存在文件的行。
    let _ = conn.execute("DELETE FROM content_transfers WHERE path=?1", [raw]);
}

fn path_is_referenced_or_active(conn: &rusqlite::Connection, raw: &str) -> bool {
    if let Some((_, _, retired)) = managed_row(conn, raw) {
        if !retired {
            return true;
        }
    }
    path_is_referenced_now(conn, raw)
}

/// 安全回收一条 retired 受管文件。返回（本次实际释放字节，是否仍待处理）。
///
/// 顺序固定：登记身份 → 摘要/大小/身份复核 → 引用复核 → 移入同卷隔离区 → 再复核引用
/// （新增引用则还原）→ 校验隔离文件身份 → 物理删除 → 删台账。任何一步不确定都保留
/// 隔离文件与日志，等下一次重试/重启恢复，绝不按旧路径直接删。
fn try_reclaim_one(s: &AppState, raw: &str, digest: &str, bytes: i64) -> (u64, bool) {
    let path = std::path::Path::new(raw);
    if !path_parent_allowed(s, path) {
        return (0, true);
    }
    let journal = {
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        conn.query_row(
            "SELECT quarantine_path,file_identity,state FROM reclaim_quarantine WHERE path=?1",
            [raw],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?)),
        )
        .optional()
        .ok()
        .flatten()
    };
    if let Some((qraw, jid, state)) = journal {
        let qpath = std::path::Path::new(&qraw);
        if state == "suspect" {
            return (0, true);
        }
        if qpath.is_file() {
            if !quarantine_path_allowed(s, qpath) {
                return (0, true);
            }
            if !jid.is_empty() && file_identity_of(qpath).as_deref() != Some(jid.as_str()) {
                return (0, true);
            }
            let actual = crate::network::file::sha256_file_hex(qpath);
            if actual.as_deref() != Ok(digest) {
                return (0, true);
            }
            let links = hardlink_count(qpath);
            let qsize = std::fs::metadata(qpath).map(|m| m.len()).unwrap_or(0);
            // 最终引用复核与删除在同一段 DB 锁内完成：新引用不能在复核与 unlink 之间插入。
            let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
            if path_is_referenced_or_active(&conn, raw) {
                let _ = restore_quarantined(&conn, raw, qpath);
                return (0, true);
            }
            if std::fs::remove_file(qpath).is_err() {
                return (0, true);
            }
            finalize_reclaimed_rows(&conn, raw);
            return (if links <= 1 { qsize } else { 0 }, false);
        }
        // 隔离文件已不在：若原路径也没有文件，则允许清理残留台账（不能凭此删任何现存文件）。
        if !path.is_file() {
            let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
            if !path_is_referenced_or_active(&conn, raw) {
                finalize_reclaimed_rows(&conn, raw);
                return (0, false);
            }
            return (0, true);
        }
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let _ = conn.execute("DELETE FROM reclaim_quarantine WHERE path=?1", [raw]);
    }

    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => meta,
        Ok(_) => return (0, true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
            if !path_is_referenced_or_active(&conn, raw) {
                finalize_reclaimed_rows(&conn, raw);
                return (0, false);
            }
            return (0, true);
        }
        Err(_) => return (0, true),
    };
    if meta.len() != bytes as u64 {
        return (0, true);
    }
    let Some(identity_before) = file_identity_of(path) else {
        return (0, true);
    };
    let expected_identity = {
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        registered_identity(&conn, raw)
    };
    if let Some(expected) = expected_identity {
        if expected != identity_before {
            return (0, true);
        }
    }
    let actual = crate::network::file::sha256_file_hex(path);
    if actual.as_deref() != Ok(digest) {
        return (0, true);
    }
    // 摘要计算期间文件可能被替换：再核一次身份。
    if file_identity_of(path).as_deref() != Some(identity_before.as_str()) {
        return (0, true);
    }
    let moved = {
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let _ = record_managed_identity(&conn, path);
        if path_is_referenced_or_active(&conn, raw) {
            return (0, true);
        }
        move_to_quarantine(&conn, path, digest, bytes, &identity_before)
    };
    let Ok(qpath) = moved else {
        return (0, true);
    };
    if file_identity_of(&qpath).as_deref() != Some(identity_before.as_str()) {
        return (0, true);
    }
    let links = hardlink_count(&qpath);
    let qsize = std::fs::metadata(&qpath).map(|m| m.len()).unwrap_or(0);
    let actual_after = crate::network::file::sha256_file_hex(&qpath);
    if actual_after.as_deref() != Ok(digest) {
        return (0, true);
    }
    // 最后复核 + 删除同锁：一旦新引用出现就还原隔离文件，绝不删除仍被引用的字节。
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    if path_is_referenced_or_active(&conn, raw) {
        let _ = restore_quarantined(&conn, raw, &qpath);
        return (0, true);
    }
    if std::fs::remove_file(&qpath).is_err() {
        return (0, true);
    }
    finalize_reclaimed_rows(&conn, raw);
    (if links <= 1 { qsize } else { 0 }, false)
}

type ReclaimCandidate = (String, String, i64);

fn collect_retired_files_report_scoped(
    s: &AppState,
    scope: Option<&BTreeSet<String>>,
) -> (u64, usize) {
    recover_reclaim_quarantine(s);
    let (candidates, extra_journal): (Vec<ReclaimCandidate>, Vec<ReclaimCandidate>) = {
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let read = |sql: &str| -> Vec<ReclaimCandidate> {
            let Ok(mut stmt) = conn.prepare(sql) else {
                return Vec::new();
            };
            let Ok(rows) = stmt.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
            }) else {
                return Vec::new();
            };
            rows.flatten().collect()
        };
        let mut candidates = read(
            "SELECT path,digest,bytes FROM managed_copies WHERE retired=1 ORDER BY path",
        );
        if let Some(scope) = scope {
            candidates.retain(|(path, _, _)| scope.contains(path));
        }
        let mut extra = read(
            "SELECT q.path,q.digest,q.bytes FROM reclaim_quarantine q
             LEFT JOIN managed_copies m ON m.path=q.path
             WHERE m.path IS NULL OR m.retired=0",
        );
        if let Some(scope) = scope {
            extra.retain(|(path, _, _)| scope.contains(path));
        }
        (candidates, extra)
    };
    let mut freed = 0u64;
    for (raw, digest, bytes) in candidates.into_iter().chain(extra_journal) {
        let (got, _) = try_reclaim_one(s, &raw, &digest, bytes);
        freed = freed.saturating_add(got);
    }
    let pending = {
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let work = |path: &str| -> bool {
            let retired: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM managed_copies WHERE path=?1 AND retired=1)
                         OR EXISTS(SELECT 1 FROM reclaim_quarantine WHERE path=?1)",
                    [path],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap_or(true);
            retired
        };
        match scope {
            Some(scope) => scope
                .iter()
                .filter(|path| !path.is_empty() && work(path))
                .count(),
            None => {
                let mut paths = BTreeSet::new();
                if let Ok(mut stmt) = conn.prepare(
                    "SELECT path FROM managed_copies WHERE retired=1
                     UNION SELECT path FROM reclaim_quarantine",
                ) {
                    if let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(0)) {
                        paths.extend(rows.flatten());
                    }
                }
                paths.len()
            }
        }
    };
    (freed, pending)
}

/// 返回（实际释放字节数，仍待回收的附件数）。
pub(crate) fn collect_retired_files_report(s: &AppState) -> (u64, usize) {
    collect_retired_files_report_scoped(s, None)
}

pub(crate) fn collect_retired_files(s: &AppState) {
    let _ = collect_retired_files_report(s);
}

/// 新登记的受管副本如果此刻没有任何消息/收藏/群资产/在途引用（典型：清空历史时删了
/// 文件消息，文件在这之后才接收完成），立即标 retired，交给紧随其后的回收器复核。
pub(crate) fn retire_managed_copy_if_unreferenced(s: &AppState, path: &std::path::Path) {
    let raw = path.to_string_lossy().to_string();
    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
    if !path_is_referenced_now(&conn, &raw) {
        let _ = conn.execute(
            "UPDATE managed_copies SET retired=1 WHERE path=?1 AND retired=0",
            [&raw],
        );
    }
}

#[cfg(test)]
#[test]
fn shared_file_survives_one_unlink_and_rejects_stale_digest() {
    let d = tempfile::tempdir().unwrap();
    let a = d.path().join("a");
    let b = d.path().join("b");
    std::fs::write(&a, b"first").unwrap();
    std::fs::write(&b, b"other").unwrap();
    let hash = crate::network::file::sha256_file_hex(&b).unwrap();
    share_verified_bytes(&a, &b, &hash);
    assert_eq!(std::fs::read(&b).unwrap(), b"other");
    assert_eq!(
        hardlink_count(&b),
        1,
        "内容摘要不一致时必须拒绝共享（b 仍只有自己的链接）"
    );
    std::fs::write(&a, b"other").unwrap();
    share_verified_bytes(&a, &b, &hash);
    let links = hardlink_count(&b);
    assert_eq!(
        links,
        2,
        "同一内容去重必须真的少占一份字节（同一 inode 的两个链接，不是两份独立副本）"
    );
    std::fs::remove_file(a).unwrap();
    assert_eq!(std::fs::read(b).unwrap(), b"other");
}

#[cfg(test)]
#[test]
fn downloads_never_share_inode_with_favorites_or_sent() {
    let d = tempfile::tempdir().unwrap();
    let downloads = d.path().join("downloads");
    let favorites = d.path().join("favorites");
    let sent = d.path().join("sent");
    for dir in [&downloads, &favorites, &sent] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let download = downloads.join("received.bin");
    let favorite = favorites.join("fav.bin");
    let sent_copy = sent.join("sent.bin");
    let payload = b"original immutable favorite snapshot";
    std::fs::write(&download, payload).unwrap();
    std::fs::write(&favorite, payload).unwrap();
    std::fs::write(&sent_copy, payload).unwrap();
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(crate::db::SCHEMA).unwrap();
    let roots = vec![
        std::fs::canonicalize(&favorites).unwrap(),
        std::fs::canonicalize(&sent).unwrap(),
    ];
    let size = payload.len() as u64;
    let hash = crate::network::file::sha256_file_hex(&download).unwrap();

    // 接收目录先登记：它是受管副本，但不允许作为共享来源。
    assert_eq!(
        index_managed_copy_record(&conn, &roots, &download, &hash, size),
        None
    );
    // 收藏副本不能被链接到接收文件；即便内容摘要/大小完全相同也必须是独立 inode。
    assert_eq!(
        index_managed_copy_record(&conn, &roots, &favorite, &hash, size),
        None,
        "收藏快照不能选中 downloads 里的副本作为共享来源"
    );
    assert_eq!(hardlink_count(&favorite), 1);

    // sent 与 favorites 都是不可变内部对象，允许互相共享。
    let prior = index_managed_copy_record(&conn, &roots, &sent_copy, &hash, size);
    assert_eq!(
        prior.as_deref(),
        Some(favorite.to_string_lossy().as_ref()),
        "sent 可以复用 favorites 的不可变 inode（但绝不能选 downloads）"
    );
    assert!(try_share_verified(
        &roots,
        std::path::Path::new(&prior.unwrap()),
        &sent_copy,
        &hash
    ));
    assert_eq!(hardlink_count(&favorite), 2);

    // 用户通过资源管理器原地改写接收文件：收藏与 sent 的快照字节和摘要都不受影响。
    let digest_before = crate::network::file::sha256_file_hex(&favorite).unwrap();
    std::fs::write(&download, b"user edited the received file in place").unwrap();
    assert_eq!(std::fs::read(&favorite).unwrap(), payload);
    assert_eq!(std::fs::read(&sent_copy).unwrap(), payload);
    assert_eq!(
        crate::network::file::sha256_file_hex(&favorite).unwrap(),
        digest_before
    );
    // 删除接收文件、在同名路径替换成另一份文件，也不能动到收藏快照。
    std::fs::remove_file(&download).unwrap();
    assert_eq!(std::fs::read(&favorite).unwrap(), payload);
    std::fs::write(&download, b"replacement file at the same receive path").unwrap();
    assert_eq!(std::fs::read(&favorite).unwrap(), payload);
    assert_eq!(
        crate::network::file::sha256_file_hex(&favorite).unwrap(),
        digest_before,
        "收藏快照的 SHA-256 必须保持不变"
    );

    // 反方向也不允许：downloads 目标即使存在同内容 favorites/sent，也不能被替换成硬链接。
    let download2 = downloads.join("received2.bin");
    std::fs::write(&download2, payload).unwrap();
    assert_eq!(
        index_managed_copy_record(&conn, &roots, &download2, &hash, size),
        None
    );
    assert_eq!(hardlink_count(&download2), 1);
}

#[cfg(test)]
#[test]
fn startup_isolates_legacy_shared_favorite_snapshot() {
    let d = tempfile::tempdir().unwrap();
    let downloads = d.path().join("downloads");
    let favorites = d.path().join("favorites");
    std::fs::create_dir_all(&downloads).unwrap();
    std::fs::create_dir_all(&favorites).unwrap();
    let download = downloads.join("received.bin");
    let favorite = favorites.join("legacy-fav.bin");
    let payload = b"legacy shared snapshot";
    std::fs::write(&download, payload).unwrap();
    std::fs::hard_link(&download, &favorite).unwrap();
    assert_eq!(hardlink_count(&favorite), 2, "夹具：旧实现确实共享了 inode");
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(crate::db::SCHEMA).unwrap();
    let hash = crate::network::file::sha256_file_hex(&favorite).unwrap();
    conn.execute(
        "INSERT INTO managed_copies(path,digest,bytes) VALUES(?1,?2,?3)",
        rusqlite::params![favorite.to_string_lossy(), hash, payload.len() as i64],
    )
    .unwrap();

    assert_eq!(repair_shared_favorite_copies_in(&conn, &favorites), 1);
    assert_eq!(hardlink_count(&favorite), 1, "修复后收藏副本必须独立");
    assert_eq!(hardlink_count(&download), 1);
    assert_eq!(std::fs::read(&favorite).unwrap(), payload);
    std::fs::write(&download, b"changed after repair").unwrap();
    assert_eq!(
        std::fs::read(&favorite).unwrap(),
        payload,
        "修改接收文件不得再影响已修复的收藏快照"
    );
    assert_eq!(
        repair_shared_favorite_copies_in(&conn, &favorites),
        0,
        "修复是幂等的"
    );
}

#[cfg(test)]
#[test]
fn legacy_shared_snapshot_with_mismatched_digest_is_not_silently_replaced() {
    let d = tempfile::tempdir().unwrap();
    let downloads = d.path().join("downloads");
    let favorites = d.path().join("favorites");
    std::fs::create_dir_all(&downloads).unwrap();
    std::fs::create_dir_all(&favorites).unwrap();
    let download = downloads.join("received.bin");
    let favorite = favorites.join("legacy-fav.bin");
    std::fs::write(&download, b"current bytes").unwrap();
    std::fs::hard_link(&download, &favorite).unwrap();
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(crate::db::SCHEMA).unwrap();
    conn.execute(
        "INSERT INTO managed_copies(path,digest,bytes) VALUES(?1,?2,?3)",
        rusqlite::params![favorite.to_string_lossy(), "0".repeat(64), 12i64],
    )
    .unwrap();
    assert_eq!(repair_shared_favorite_copies_in(&conn, &favorites), 0);
    assert_eq!(
        hardlink_count(&favorite),
        2,
        "摘要不符时拒绝把内容冒充为已核验快照，留给人工/后续恢复"
    );
}

#[cfg(all(test, unix))]
#[test]
fn quarantine_repairs_unsearchable_directory_and_refuses_symlink() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("a.bin");
    let dir = root.path().join(".gosslan-quarantine");
    std::fs::create_dir(&dir).unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(quarantine_file_for(&file).is_some());
    assert_eq!(
        std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    std::fs::remove_dir(&dir).unwrap();
    let outside = tempfile::tempdir().unwrap();
    symlink(outside.path(), &dir).unwrap();
    assert!(quarantine_file_for(&file).is_none());
}

#[cfg(test)]
#[test]
fn file_identity_distinguishes_copy_from_hardlink_and_quarantine_preserves_it() {
    let d = tempfile::tempdir().unwrap();
    let original = d.path().join("a.bin");
    let copy = d.path().join("copy.bin");
    let linked = d.path().join("linked.bin");
    let payload = b"identity payload";
    std::fs::write(&original, payload).unwrap();
    std::fs::copy(&original, &copy).unwrap();
    std::fs::hard_link(&original, &linked).unwrap();
    let id_original = file_identity_of(&original).unwrap();
    let id_copy = file_identity_of(&copy).unwrap();
    let id_linked = file_identity_of(&linked).unwrap();
    assert_ne!(id_original, id_copy, "独立副本的文件身份必须不同");
    assert_eq!(id_original, id_linked, "硬链接共享同一文件身份");

    // 隔离移动必须保持身份（同一卷内 rename 不复制 inode），并可由隔离日志还原。
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(crate::db::SCHEMA).unwrap();
    let digest = crate::network::file::sha256_file_hex(&original).unwrap();
    let qpath = move_to_quarantine(&conn, &original, &digest, payload.len() as i64, &id_original)
        .unwrap();
    assert!(!original.exists());
    assert_eq!(file_identity_of(&qpath).unwrap(), id_original);
    let state: (String, String) = conn
        .query_row(
            "SELECT state, quarantine_path FROM reclaim_quarantine WHERE path=?1",
            [original.to_string_lossy().as_ref()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(state.0, "quarantined");
    assert_eq!(state.1, qpath.to_string_lossy());
    // 文件仍被引用时还原：新引用出现时不能删掉隔离文件。
    assert!(restore_quarantined(&conn, &original.to_string_lossy(), &qpath));
    assert_eq!(std::fs::read(&original).unwrap(), payload);
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM reclaim_quarantine", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[cfg(test)]
#[test]
fn history_cleanup_scope_is_snapshotted_per_task_and_survives_reopen() {
    let d = tempfile::tempdir().unwrap();
    let dbp = d.path().join("history.db");
    let path_a = d.path().join("a.bin").to_string_lossy().to_string();
    let path_b = d.path().join("b.bin").to_string_lossy().to_string();
    {
        let conn = rusqlite::Connection::open(&dbp).unwrap();
        conn.execute_batch(crate::db::SCHEMA).unwrap();
        conn.execute_batch(
            "INSERT INTO conversations(id,kind,name) VALUES('c1','single','A'),('c2','single','B');",
        )
        .unwrap();
        for (msg, conv, kind, content, ts) in [
            ("file-a", "c1", "file", serde_json::json!({ "path": path_a }).to_string(), 1i64),
            ("text-a", "c1", "text", "hello".to_string(), 2),
            ("file-b", "c2", "file", serde_json::json!({ "path": path_b }).to_string(), 3),
        ] {
            conn.execute(
                "INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts) VALUES(?1,?2,'me','peer',?3,?4,?5)",
                rusqlite::params![msg, conv, kind, content, ts],
            )
            .unwrap();
        }
        for p in [&path_a, &path_b] {
            conn.execute(
                "INSERT INTO managed_copies(path,digest,bytes) VALUES(?1,'d',1)",
                rusqlite::params![p],
            )
            .unwrap();
        }
        let through: i64 = conn
            .query_row("SELECT MAX(id) FROM messages WHERE conv_id='c1'", [], |r| r.get(0))
            .unwrap();
        snapshot_history_cleanup_files(&conn, "c1", through).unwrap();
        conn.execute(
            "INSERT INTO history_cleanup(conv_id,through_id,boundary) VALUES('c1',?1,0)",
            [through],
        )
        .unwrap();
        db::delete_messages_preserving_inflight(
            &conn,
            &["file-a".to_string(), "text-a".to_string()],
        )
        .unwrap();
    }
    // 模拟清理中断后重启：任务与候选清单仍在，且只包含 c1 的附件（不混入 c2）。
    let conn = rusqlite::Connection::open(&dbp).unwrap();
    let paths: Vec<String> = conn
        .prepare("SELECT path FROM history_cleanup_files WHERE conv_id='c1' ORDER BY path")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(paths, vec!["".to_string(), path_a.clone()]);
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM history_cleanup WHERE conv_id='c1'", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    let retired: Vec<String> = conn
        .prepare("SELECT path FROM managed_copies WHERE retired=1 ORDER BY path")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(retired, vec![path_a], "触发器的 retired 仍按真实删除记录");
    assert!(
        !retired.contains(&path_b),
        "c2 的附件不在本次任务 scope 中，不得被本次统计/回收带走"
    );
}

#[cfg(test)]
#[test]
fn preview_reference_snapshot_handles_50k_messages_and_200_attachments() {
    let d = tempfile::tempdir().unwrap();
    let downloads = d.path().join("downloads");
    std::fs::create_dir_all(&downloads).unwrap();
    let root = std::fs::canonicalize(&downloads).unwrap();
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(crate::db::SCHEMA).unwrap();
    crate::content::store::ensure_schema(&conn).unwrap();
    let payload = vec![b'x'; 1024];
    let mut paths = Vec::new();
    let mut digest = String::new();
    {
        let tx = conn.unchecked_transaction().unwrap();
        tx.execute_batch(
            "INSERT INTO conversations(id,kind,name) VALUES('c','single','Peer');",
        )
        .unwrap();
        for i in 0..200 {
            let p = downloads.join(format!("att-{i}.bin"));
            std::fs::write(&p, &payload).unwrap();
            let raw = p.to_string_lossy().to_string();
            if digest.is_empty() {
                digest = crate::network::file::sha256_file_hex(&p).unwrap();
            }
            paths.push(raw.clone());
            tx.execute(
                "INSERT INTO managed_copies(path,digest,bytes) VALUES(?1,?2,?3)",
                rusqlite::params![raw, digest, payload.len() as i64],
            )
            .unwrap();
        }
        for (i, path) in paths.iter().enumerate() {
            let content = serde_json::json!({ "name": format!("att-{i}.bin"), "path": path }).to_string();
            tx.execute(
                "INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts) VALUES(?1,'c','me','peer','file',?2,?3)",
                rusqlite::params![format!("f-{i}"), content, i as i64 + 1],
            )
            .unwrap();
        }
        // 其余 49800 条普通文本消息：如果某个引用检查还对每条附件扫 messages，这段会立刻变慢。
        for i in 0..49_800 {
            tx.execute(
                "INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts) VALUES(?1,'c','me','peer','text',?2,?3)",
                rusqlite::params![format!("t-{i}"), format!("filler message {i}"), (i + 300) as i64],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }
    let through: i64 = conn
        .query_row("SELECT MAX(id) FROM messages WHERE conv_id='c'", [], |r| r.get(0))
        .unwrap();
    let t0 = std::time::Instant::now();
    let snapshot = load_reclaim_snapshot(&conn, Some(("c", through))).unwrap();
    let attachments: Vec<Option<String>> = paths.iter().cloned().map(Some).collect();
    let (bytes, retained, reasons) = estimate_reclaim_snapshot(
        false,
        &[root],
        &attachments,
        &snapshot,
        Some(("c", through)),
    );
    let elapsed = t0.elapsed().as_millis();
    eprintln!(
        "preview snapshot 50k messages / 200 attachments: {elapsed} ms, bytes={bytes}, retained={retained}, reasons={reasons:?}"
    );
    assert_eq!(retained, 0, "200 个独占附件都应进入候选");
    assert_eq!(bytes, 200 * 1024);
    assert!(
        elapsed < 2_000,
        "50k 消息/200 附件预览快照耗时过高：{elapsed} ms（阈值 2000ms，原实现单项检查约 1.2s）"
    );
}

#[cfg(test)]
#[test]
fn media_path_reference_queries_use_expression_index() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(crate::db::SCHEMA).unwrap();
    let plan = |sql: &str| -> String {
        conn.prepare(sql)
            .unwrap()
            .query_map([], |r| r.get::<_, String>(3))
            .unwrap()
            .flatten()
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let p = plan(
        "EXPLAIN QUERY PLAN SELECT 1 FROM messages
          WHERE (CASE WHEN json_valid(content) THEN json_extract(content,'$.path') END)='p'",
    );
    assert!(
        p.contains("idx_messages_media_path"),
        "消息路径引用检查必须命中表达式索引，实际计划：{p}"
    );
    let p2 = plan("EXPLAIN QUERY PLAN SELECT 1 FROM file_outbox WHERE local_path='p'");
    assert!(
        p2.contains("idx_file_outbox_local_path"),
        "file_outbox 引用检查必须命中索引，实际计划：{p2}"
    );
}

#[cfg(test)]
#[test]
fn file_path_only_accepts_structured_metadata() {
    assert_eq!(
        file_path_of(r#"{"path":"D:\\sent\\a.bin","name":"a.bin"}"#).as_deref(),
        Some("D:\\sent\\a.bin")
    );
    assert_eq!(file_path_of("not-json"), None);
    assert_eq!(file_path_of(r#"{"path":""}"#), None);
}

#[cfg(test)]
#[test]
fn history_batch_keeps_newer_messages_outside_frozen_range() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(db::SCHEMA).unwrap();
    for (id, kind) in [("a", "text"), ("b", "image"), ("c", "text"), ("d", "todo")] {
        conn.execute(
            "INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts)
             VALUES(?1,'c1','peer','me',?2,'{}',1)",
            rusqlite::params![id, kind],
        )
        .unwrap();
    }
    let preview = history_preview(&conn, "c1").unwrap();
    assert_eq!(preview.count, 3);
    assert_eq!(preview.attachments, 1);
    conn.execute(
        "INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts)
         VALUES('new','c1','peer','me','text','later',2)",
        [],
    )
    .unwrap();
    assert_eq!(history_batch(&conn, "c1", preview.through_id).unwrap(), ["a", "b", "c"]);
    db::delete_messages(&conn, &["a".into(), "b".into(), "c".into()]).unwrap();
    assert_eq!(
        conn.query_row("SELECT msg_id FROM messages ORDER BY id", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "d"
    );
    assert_eq!(history_preview(&conn, "c1").unwrap().count, 1);
}
