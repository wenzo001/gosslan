//! 共享目录 ZIP 归档：计划快照、私有临时包、manifest、签名完成回执。
//! 字节传输仍复用 file::send_file_from_path_for_archive；本册不实现第二套文件状态机。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::Emitter;

use crate::crypto;
use crate::db;
use crate::protocol::{
    Message, ShareArchiveBatch, ShareArchiveCommitRequest, ShareArchiveCommitResponse,
    ShareArchivePlan, ShareArchivePlanStatus, ShareDownloadReceipt, ShareEntry, ShareReceiptAck,
    SHARE_ARCHIVE_BUILD_TIMEOUT_SECS, SHARE_ARCHIVE_FORMAT, SHARE_ARCHIVE_MAX_CONTAINER_BYTES,
    SHARE_ARCHIVE_MAX_FILE_BYTES, SHARE_ARCHIVE_MAX_TOTAL_BYTES, SHARE_ARCHIVE_PLAN_TTL_MS,
};
use crate::state::{AppState, MAX_SHARE_ARCHIVE_PLANS};

#[derive(Debug, Clone)]
pub struct OwnerArchivePlan {
    pub plan: ShareArchivePlan,
    pub root: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveManifest {
    pub format_version: u32,
    pub root_path: String,
    pub entries: Vec<ShareEntry>,
    pub excluded: Vec<crate::network::file::ShareExclusion>,
}

#[derive(Debug, Clone)]
pub struct BuiltArchive {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
    pub manifest_sha256: String,
    pub entries: Vec<crate::db::share_archive::ShareArchiveEntry>,
}

struct TempArchive(PathBuf);

impl Drop for TempArchive {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

/// 归档下载后的展示文件名：用被下载目录名（根目录用共享根目录名），不再把临时 UUID 名给用户。
pub fn archive_zip_name(share_root: Option<&str>, root_rel: &str) -> String {
    let from_rel = root_rel
        .rsplit('/')
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let from_root = share_root
        .and_then(|p| std::path::Path::new(p).file_name())
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let raw = from_rel.or(from_root).unwrap_or("shared");
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c == ':' || c == '\0' {
                '_'
            } else {
                c
            }
        })
        .collect();
    let base = cleaned.trim().trim_matches('.').trim();
    let base = if base.is_empty() { "shared" } else { base };
    if base.to_ascii_lowercase().ends_with(".zip") {
        base.to_string()
    } else {
        format!("{base}.zip")
    }
}

/// 只接受规范相对路径；空串是根，其余不得含绝对路径、..、反斜杠、NUL。
pub fn safe_relative_path(path: &str) -> bool {
    if path.is_empty() {
        return true;
    }
    !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains('\0')
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
}

fn resolve_dir(root: &Path, rel: &str) -> Option<PathBuf> {
    if !safe_relative_path(rel) {
        return None;
    }
    let canonical = root.canonicalize().ok()?;
    let full = canonical.join(rel).canonicalize().ok()?;
    if !full.starts_with(&canonical) || !full.is_dir() {
        return None;
    }
    Some(full)
}

pub fn resolve_dir_pub(root: &Path, rel: &str) -> Option<PathBuf> {
    resolve_dir(root, rel)
}

fn snapshot_hash(
    entries: &[ShareEntry],
    excluded: &[crate::network::file::ShareExclusion],
) -> String {
    // ShareEntry 已 Serialize；排除项用路径/原因数组，避免为协议类型额外引入绑定。
    let excluded: Vec<(&str, &str)> = excluded
        .iter()
        .map(|e| (e.path.as_str(), e.reason.as_str()))
        .collect();
    crypto::sha256_hex(&serde_json::to_vec(&(entries, excluded)).unwrap_or_default())
}

/// 为超限根目录生成明确批次：每个顶层子目录单独计划；不把“超限”当死路。
fn batches(root: &Path) -> Vec<ShareArchiveBatch> {
    let Ok(rd) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten().take(256) {
        let Ok(t) = e.file_type() else {
            continue;
        };
        if t.is_symlink() || (!t.is_dir() && !t.is_file()) {
            continue;
        }
        let name = e.file_name().to_string_lossy().to_string();
        if crate::private_fs::is_hidden_by_name(&name) {
            continue;
        }
        let is_dir = t.is_dir();
        out.push(ShareArchiveBatch {
            path: name.clone(),
            name,
            reason: "limit_or_depth".into(),
            is_dir,
        });
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

pub fn make_plan(state: &AppState, from: &str, peer_id: &str, rel: &str) -> ShareArchivePlan {
    let now = db::now_ms();
    let empty = || ShareArchivePlan {
        plan_id: String::new(),
        format_version: SHARE_ARCHIVE_FORMAT,
        owner_id: state.device_id.clone(),
        requester_id: from.to_string(),
        root_path: rel.to_string(),
        status: ShareArchivePlanStatus::IoError,
        snapshot_sha256: String::new(),
        expires_at_ms: now + SHARE_ARCHIVE_PLAN_TTL_MS,
        file_count: 0,
        total_bytes: 0,
        excluded: Vec::new(),
        batches: Vec::new(),
        error: None,
    };
    if !safe_relative_path(rel) {
        let mut p = empty();
        p.error = Some("invalid_relative_path".into());
        return p;
    }
    let Some(share) = state
        .share_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    else {
        let mut p = empty();
        p.error = Some("share_dir_not_set".into());
        return p;
    };
    let Some(root) = resolve_dir(Path::new(&share), rel) else {
        let mut p = empty();
        p.error = Some("root_unavailable".into());
        return p;
    };
    let walk = crate::network::file::walk_share_archive(&root);
    let file_count = walk.entries.iter().filter(|e| !e.is_dir).count();
    let total_bytes = walk
        .entries
        .iter()
        .filter(|e| !e.is_dir)
        .map(|e| e.size)
        .sum();
    let mut status = match walk.status {
        crate::network::file::ShareWalkStatus::Complete => ShareArchivePlanStatus::Complete,
        crate::network::file::ShareWalkStatus::Limit => ShareArchivePlanStatus::Limit,
        crate::network::file::ShareWalkStatus::Depth => ShareArchivePlanStatus::Depth,
        crate::network::file::ShareWalkStatus::IoError => ShareArchivePlanStatus::IoError,
    };
    if status == ShareArchivePlanStatus::Complete
        && (walk
            .entries
            .iter()
            .any(|e| !e.is_dir && e.size > SHARE_ARCHIVE_MAX_FILE_BYTES)
            || total_bytes > SHARE_ARCHIVE_MAX_TOTAL_BYTES)
    {
        status = ShareArchivePlanStatus::Limit;
    }
    let mut p = empty();
    p.plan_id = uuid::Uuid::new_v4().to_string();
    p.status = status.clone();
    p.snapshot_sha256 = snapshot_hash(&walk.entries, &walk.excluded);
    p.file_count = file_count;
    p.total_bytes = total_bytes;
    p.excluded = walk.excluded.clone();
    p.error = walk.error;
    if matches!(
        status,
        ShareArchivePlanStatus::Limit
            | ShareArchivePlanStatus::Depth
            | ShareArchivePlanStatus::IoError
    ) {
        p.batches = batches(&root);
        if p.batches.is_empty() && file_count > 0 {
            let name = root
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "全部文件".into());
            p.batches.push(ShareArchiveBatch {
                path: rel.to_string(),
                name,
                reason: "limit_or_depth".into(),
                is_dir: true,
            });
        }
    }
    let _ = peer_id;
    p
}

pub fn retain_plan(state: &AppState, plan: ShareArchivePlan, root: PathBuf) {
    let now = db::now_ms();
    let mut plans = state
        .share_archive_plans
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    plans.retain(|_, p| p.plan.expires_at_ms > now);
    if plans.len() >= MAX_SHARE_ARCHIVE_PLANS {
        return;
    }
    plans.insert(plan.plan_id.clone(), OwnerArchivePlan { plan, root });
}

pub fn take_plan(
    state: &AppState,
    plan_id: &str,
    requester: &str,
    transfer_id: &str,
) -> Result<OwnerArchivePlan, String> {
    let now = db::now_ms();
    let mut plans = state
        .share_archive_plans
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    plans.retain(|_, p| p.plan.expires_at_ms > now);
    let p = plans.get(plan_id).cloned().ok_or("plan_expired")?;
    if p.plan.requester_id != requester || p.plan.owner_id != state.device_id {
        return Err("plan_binding_mismatch".into());
    }
    if p.plan.status != ShareArchivePlanStatus::Complete {
        return Err("plan_not_complete".into());
    }
    // 原子摘除：同一计划不能生成两次传输。
    plans.remove(plan_id);
    let _ = transfer_id;
    Ok(p)
}

fn archive_temp_dir(state: &AppState) -> PathBuf {
    state
        .cache_dir
        .parent()
        .unwrap_or(&state.cache_dir)
        .join("share-archives")
}

pub fn cleanup_temp_archives(state: &AppState) -> Result<usize, String> {
    let dir = archive_temp_dir(state);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Ok(0);
    };
    let active = state
        .active_share_archives
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut removed = 0;
    for entry in rd.flatten() {
        let path = entry.path();
        if active.contains(&path) || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

/// 启动清扫：私有临时目录里的包都不可续传，重启后全部删除。
pub fn sweep_temp_archives(state: &AppState) -> usize {
    let dir = archive_temp_dir(state);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let mut removed = 0;
    for e in rd.flatten() {
        if e.file_type().is_ok_and(|t| t.is_file()) && std::fs::remove_file(e.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

const ARCHIVE_MANIFEST_DIR: &str = ".gosslan-archive";
const ARCHIVE_MANIFEST_PATH: &str = ".gosslan-archive/manifest.json";

fn zip_options() -> zip::write::SimpleFileOptions {
    zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .unix_permissions(0o600)
}

fn zip_dir_options() -> zip::write::SimpleFileOptions {
    zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .unix_permissions(0o700)
}

fn same_file_identity(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev() && a.ino() == b.ino()
    }
    #[cfg(windows)]
    {
        a.len() == b.len()
            && a.modified().ok() == b.modified().ok()
            && a.created().ok() == b.created().ok()
    }
    #[cfg(not(any(unix, windows)))]
    {
        a.len() == b.len() && a.modified().ok() == b.modified().ok()
    }
}

fn open_verified_source(
    full: &Path,
    root: &Path,
    expected: &std::fs::Metadata,
) -> Result<std::fs::File, String> {
    let canonical_root = root
        .canonicalize()
        .map_err(|_| "source_changed".to_string())?;
    let canonical = full
        .canonicalize()
        .map_err(|_| "source_changed".to_string())?;
    if !canonical.starts_with(&canonical_root) {
        return Err("source_changed".into());
    }
    let file = std::fs::File::open(full).map_err(|_| "source_changed".to_string())?;
    let opened = file.metadata().map_err(|_| "source_changed".to_string())?;
    let opened_canonical = full
        .canonicalize()
        .map_err(|_| "source_changed".to_string())?;
    if !opened_canonical.starts_with(&canonical_root)
        || !same_file_identity(expected, &opened)
        || opened.len() != expected.len()
    {
        return Err("source_changed".into());
    }
    Ok(file)
}

fn append_zip_entry<W: Write + std::io::Seek>(
    writer: &mut zip::ZipWriter<W>,
    root: &Path,
    e: &ShareEntry,
    event_id: &str,
) -> Result<crate::db::share_archive::ShareArchiveEntry, String> {
    let full = root.join(&e.path);
    let meta = std::fs::symlink_metadata(&full).map_err(|_| "source_changed".to_string())?;
    if meta.is_symlink() {
        return Err("source_changed".into());
    }
    let canonical_root = root
        .canonicalize()
        .map_err(|_| "source_changed".to_string())?;
    let canonical = full
        .canonicalize()
        .map_err(|_| "source_changed".to_string())?;
    if !canonical.starts_with(&canonical_root) {
        return Err("source_changed".into());
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    if e.mtime_ms != Some(mtime) || (!e.is_dir && meta.len() != e.size) {
        return Err("source_changed".into());
    }
    if e.is_dir {
        writer
            .add_directory(format!("{}/", e.path), zip_dir_options())
            .map_err(|e| e.to_string())?;
        return Ok(crate::db::share_archive::ShareArchiveEntry {
            event_id: event_id.into(),
            path: e.path.clone(),
            is_dir: true,
            size: 0,
            mtime_ms: mtime,
            sha256: None,
        });
    }
    if e.size > SHARE_ARCHIVE_MAX_FILE_BYTES {
        return Err("file_limit".into());
    }
    let mut src =
        open_verified_source(&full, root, &meta).map_err(|_| "source_changed".to_string())?;
    writer
        .start_file(&e.path, zip_options())
        .map_err(|e| e.to_string())?;
    std::io::copy(&mut src, writer).map_err(|e| e.to_string())?;
    let after = src.metadata().map_err(|_| "source_changed".to_string())?;
    if after.len() != e.size
        || after.modified().ok() != meta.modified().ok()
        || !same_file_identity(&meta, &after)
    {
        return Err("source_changed".into());
    }
    Ok(crate::db::share_archive::ShareArchiveEntry {
        event_id: event_id.into(),
        path: e.path.clone(),
        is_dir: false,
        size: e.size as i64,
        mtime_ms: mtime,
        sha256: None,
    })
}

/// 流式写 ZIP。每个文件重新检查类型/canonical 路径/大小/mtime，杜绝符号链接与源变化。
pub fn build_archive(
    state: &AppState,
    owner: &OwnerArchivePlan,
    event_id: &str,
    transfer_id: &str,
) -> Result<BuiltArchive, String> {
    let started = Instant::now();
    let deadline = started + Duration::from_secs(SHARE_ARCHIVE_BUILD_TIMEOUT_SECS);
    let current = crate::network::file::walk_share_archive(&owner.root);
    if current.status != crate::network::file::ShareWalkStatus::Complete
        || snapshot_hash(&current.entries, &current.excluded) != owner.plan.snapshot_sha256
    {
        return Err("source_changed".into());
    }
    let manifest = ArchiveManifest {
        format_version: SHARE_ARCHIVE_FORMAT,
        root_path: owner.plan.root_path.clone(),
        entries: current.entries.clone(),
        excluded: current.excluded.clone(),
    };
    let manifest_bytes = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
    let manifest_sha256 = crypto::sha256_hex(&manifest_bytes);
    let dir = archive_temp_dir(state);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    crate::private_fs::restrict_dir_to_owner(&dir);
    let path = dir.join(format!("{}.zip", safe_id(event_id)?));
    let file = std::fs::File::create(&path).map_err(|e| e.to_string())?;
    crate::private_fs::restrict_to_owner(&path);
    let mut temp_archive = TempArchive(path.clone());
    let mut writer = zip::ZipWriter::new(file);
    writer
        .add_directory(format!("{ARCHIVE_MANIFEST_DIR}/"), zip_dir_options())
        .map_err(|e| e.to_string())?;
    writer
        .start_file(ARCHIVE_MANIFEST_PATH, zip_options())
        .map_err(|e| e.to_string())?;
    writer
        .write_all(&manifest_bytes)
        .map_err(|e| e.to_string())?;
    writer
        .add_directory("./", zip_dir_options())
        .map_err(|e| e.to_string())?;
    let mut ledger = Vec::new();
    for e in &current.entries {
        if Instant::now() >= deadline {
            drop(writer);
            let _ = std::fs::remove_file(&path);
            return Err("archive_timeout".into());
        }
        ledger.push(append_zip_entry(&mut writer, &owner.root, e, event_id)?);
    }
    writer.finish().map_err(|e| e.to_string())?;
    let after = crate::network::file::walk_share_archive(&owner.root);
    if after.status != crate::network::file::ShareWalkStatus::Complete
        || snapshot_hash(&after.entries, &after.excluded) != owner.plan.snapshot_sha256
    {
        let _ = std::fs::remove_file(&path);
        return Err("source_changed".into());
    }
    let size = std::fs::metadata(&path).map_err(|e| e.to_string())?.len();
    if size > SHARE_ARCHIVE_MAX_CONTAINER_BYTES {
        let _ = std::fs::remove_file(&path);
        return Err("archive_size_limit".into());
    }
    let sha256 = crate::network::file::sha256_file_hex(&path)?;
    let _ = transfer_id;
    temp_archive.0 = PathBuf::new();
    Ok(BuiltArchive {
        path,
        size,
        sha256,
        manifest_sha256,
        entries: ledger,
    })
}

fn safe_id(id: &str) -> Result<String, String> {
    crate::network::file::safe_transfer_id(id).ok_or("invalid_id".into())
}

/// 所有者在提交时重枚举/打包，然后通过既有每对端有界服务队列发送。
pub async fn commit_archive(state: Arc<AppState>, peer_id: String, req: ShareArchiveCommitRequest) {
    let response = ShareArchiveCommitResponse {
        plan_id: req.plan_id.clone(),
        transfer_id: req.transfer_id.clone(),
        from: state.device_id.clone(),
        to: req.from.clone(),
        accepted: false,
        error: None,
    };
    let owner = match take_plan(&state, &req.plan_id, &req.from, &req.transfer_id) {
        Ok(p) => p,
        Err(e) => {
            send_commit_response(
                &state,
                &peer_id,
                ShareArchiveCommitResponse {
                    error: Some(e),
                    ..response
                },
            )
            .await;
            return;
        }
    };
    let Ok(_permit) = state
        .share_archive_build_permits
        .clone()
        .try_acquire_owned()
    else {
        send_commit_response(
            &state,
            &peer_id,
            ShareArchiveCommitResponse {
                error: Some("archive_busy".into()),
                ..response
            },
        )
        .await;
        return;
    };
    let st = state.clone();
    let event_id = req.event_id.clone();
    let tid = req.transfer_id.clone();
    let build_owner = owner.clone();
    let built =
        tokio::task::spawn_blocking(move || build_archive(&st, &build_owner, &event_id, &tid))
            .await;
    let built = match built {
        Ok(Ok(b)) => b,
        Ok(Err(e)) => {
            send_commit_response(
                &state,
                &peer_id,
                ShareArchiveCommitResponse {
                    error: Some(e),
                    ..response
                },
            )
            .await;
            return;
        }
        Err(e) => {
            send_commit_response(
                &state,
                &peer_id,
                ShareArchiveCommitResponse {
                    error: Some(format!("archive_task_failed:{e}")),
                    ..response
                },
            )
            .await;
            return;
        }
    };
    let nickname = crate::network::transport::resolve_nickname(&state, &req.from);
    let event = db::share_archive::ShareDownloadEvent {
        event_id: req.event_id.clone(),
        role: "owner".into(),
        peer_id: req.from.clone(),
        peer_nickname: nickname,
        transfer_id: req.transfer_id.clone(),
        plan_id: req.plan_id.clone(),
        root_path: owner.plan.root_path.clone(),
        manifest_sha256: built.manifest_sha256.clone(),
        sha256: built.sha256.clone(),
        size: built.size as i64,
        format_version: SHARE_ARCHIVE_FORMAT,
        status: "sent".into(),
        attempt_id: req.transfer_id.clone(),
        started_at: db::now_ms(),
        completed_at: None,
        receipt_id: None,
        ack_id: None,
    };
    let ledger_result = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::share_archive::insert_event(&dbc, &event)
            .and_then(|_| db::share_archive::replace_entries(&dbc, &event.event_id, &built.entries))
    };
    if let Err(e) = ledger_result {
        state.logger.error(
            "share",
            format!(
                "code=SHARE_EVENT_WRITE_FAILED event={} err={e}",
                event.event_id
            ),
        );
        let _ = std::fs::remove_file(&built.path);
        send_commit_response(
            &state,
            &peer_id,
            ShareArchiveCommitResponse {
                error: Some("ledger_write_failed".into()),
                ..response
            },
        )
        .await;
        return;
    }
    let event_id = req.event_id.clone();
    state
        .active_share_archives
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(built.path.clone());
    let share_root = state
        .share_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let archive_name = archive_zip_name(share_root.as_deref(), &owner.plan.root_path);
    let job = crate::network::transport::FileServeJob {
        cid: format!("archive:{event_id}"),
        peer_id: req.from.clone(),
        transfer_id: req.transfer_id.clone(),
        path: built.path.clone(),
        from_seq: 0,
        from_bytes: 0,
        group_id: None,
        display_name: Some(archive_name),
    };
    // 与普通共享文件共用每对端串行 worker；先确认队列接单，再告诉下载者已受理。
    crate::network::transport::ensure_share_serve_worker(&state, &req.from);
    let ticket = state.file_service.clone().submit(job);
    if ticket == crate::network::transport::ServeTicket::RejectedFull {
        state.logger.warn(
            "share",
            format!("code=SHARE_ARCHIVE_QUEUE_FULL event={}", req.event_id),
        );
        let _ = std::fs::remove_file(&built.path);
        state
            .active_share_archives
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&built.path);
        {
            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
            // 队列已满 ⇒ 本次归档被拒，事件行是残留清理；删不掉不回滚拒绝决定，
            // 但留痕以便排查归档表里的孤儿行。
            if let Err(e) = db::share_archive::delete_event(&dbc, &req.event_id) {
                state.logger.warn(
                    "share",
                    format!(
                        "code=SHARE_ARCHIVE_REJECT_CLEANUP_FAILED event={} err={e}",
                        req.event_id
                    ),
                );
            }
        }
        send_commit_response(
            &state,
            &peer_id,
            ShareArchiveCommitResponse {
                error: Some("archive_busy".into()),
                ..response
            },
        )
        .await;
        return;
    }
    send_commit_response(
        &state,
        &peer_id,
        ShareArchiveCommitResponse {
            accepted: true,
            ..response
        },
    )
    .await;
}

async fn send_commit_response(state: &AppState, peer: &str, resp: ShareArchiveCommitResponse) {
    let msg = Message::ShareArchiveCommitResponse {
        plan_id: resp.plan_id,
        transfer_id: resp.transfer_id,
        from: resp.from,
        to: resp.to,
        accepted: resp.accepted,
        error: resp.error,
    };
    if state.has_link(peer).await {
        let _ = crate::network::transport::try_send(state, peer, &msg).await;
    } else {
        let _ = crate::network::transport::relay_send_to_neighbors(state, peer, &msg).await;
    }
}

pub fn signed_receipt(
    state: &AppState,
    event: &db::share_archive::ShareDownloadEvent,
    path: &Path,
    size: u64,
    sha: &str,
) -> Result<ShareDownloadReceipt, String> {
    let mut r = ShareDownloadReceipt {
        format_version: SHARE_ARCHIVE_FORMAT,
        event_id: event.event_id.clone(),
        transfer_id: event.transfer_id.clone(),
        attempt_id: event.attempt_id.clone(),
        from: state.device_id.clone(),
        to: event.peer_id.clone(),
        sha256: sha.into(),
        size,
        completed_at: db::now_ms(),
        receipt_id: uuid::Uuid::new_v4().to_string(),
        signature: String::new(),
    };
    r.signature = state.identity.sign_b64(&r.signing_bytes());
    let _ = path;
    Ok(r)
}

/// 所有者接受回执：直连必须 Hello peer_id == from；中继必须端到端验签。
pub async fn handle_receipt(
    state: &AppState,
    _peer_id: &str,
    from: &str,
    to: &str,
    receipt: &ShareDownloadReceipt,
) {
    if to != state.device_id
        || from == state.device_id
        || receipt.format_version != SHARE_ARCHIVE_FORMAT
        || receipt.from != from
        || receipt.to != state.device_id
    {
        return;
    }
    let key = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_friend_pubkeys(&dbc, from).and_then(|(_, k)| k)
    };
    if !key
        .as_deref()
        .is_some_and(|k| crypto::verify_signature(k, &receipt.signing_bytes(), &receipt.signature))
    {
        return;
    }
    let decision = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        if db::share_archive::tombstone_receipt(&dbc, &receipt.event_id, &receipt.receipt_id)
            .unwrap_or(false)
        {
            "deleted".into()
        } else {
            db::share_archive::accept_owner_receipt(
                &dbc,
                &receipt.event_id,
                &receipt.receipt_id,
                from,
                &receipt.transfer_id,
                &receipt.attempt_id,
                &receipt.sha256,
                receipt.size as i64,
                db::now_ms(),
            )
            .unwrap_or("rejected".into())
        }
    };
    let mut ack = ShareReceiptAck {
        format_version: SHARE_ARCHIVE_FORMAT,
        event_id: receipt.event_id.clone(),
        receipt_id: receipt.receipt_id.clone(),
        ack_id: uuid::Uuid::new_v4().to_string(),
        from: state.device_id.clone(),
        to: from.into(),
        decision,
        signature: String::new(),
    };
    ack.signature = state.identity.sign_b64(&ack.signing_bytes());
    let msg = Message::ShareReceiptAck {
        from: state.device_id.clone(),
        to: from.into(),
        ack,
    };
    if state.has_link(from).await {
        let _ = crate::network::transport::try_send(state, from, &msg).await;
    } else {
        let _ = crate::network::transport::relay_send_to_neighbors(state, from, &msg).await;
    }
}

/// 下载者只消费绑定一致且所有者验签通过的 Ack。
pub async fn handle_ack(
    state: &AppState,
    _peer_id: &str,
    from: &str,
    to: &str,
    ack: &ShareReceiptAck,
) {
    if to != state.device_id
        || from == state.device_id
        || ack.format_version != SHARE_ARCHIVE_FORMAT
        || ack.from != from
        || ack.to != state.device_id
        || !matches!(ack.decision.as_str(), "accepted" | "rejected" | "deleted")
    {
        return;
    }
    let key = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_friend_pubkeys(&dbc, from).and_then(|(_, k)| k)
    };
    if !key
        .as_deref()
        .is_some_and(|k| crypto::verify_signature(k, &ack.signing_bytes(), &ack.signature))
    {
        return;
    }
    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
    // 回执落库是分享归档状态机的关键一步；本函数无返回值，只能以 error 留痕，
    // 让"收到回执却没落库"在日志里可见（发送端重发的回执会再次命中，幂等）。
    if let Err(e) = db::share_archive::ack_receipt(
        &dbc,
        &ack.event_id,
        &ack.receipt_id,
        &ack.ack_id,
        &ack.decision,
        from,
    ) {
        state.logger.error(
            "share",
            format!(
                "code=SHARE_ARCHIVE_ACK_PERSIST_FAILED event={} receipt={} decision={} peer={from} err={e}",
                ack.event_id, ack.receipt_id, ack.decision
            ),
        );
    }
}

/// 直连/中继共用的落盘收尾：先持久 received + outbox，再试发签名回执。
pub async fn complete_archive_receive(
    state: &AppState,
    transfer_id: &str,
    peer_id: &str,
    name: String,
    size: u64,
    path: &Path,
) -> bool {
    let event = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::share_archive::event_by_transfer(&dbc, transfer_id, "downloader")
            .ok()
            .flatten()
            .filter(|e| e.peer_id == peer_id)
    };
    let Some(event) = event else {
        return false;
    };
    let hash_path = path.to_path_buf();
    let sha = match tokio::task::spawn_blocking(move || {
        crate::network::file::sha256_file_hex(&hash_path)
    })
    .await
    {
        Ok(Ok(sha)) => sha,
        Ok(Err(e)) => {
            state.logger.error(
                "share",
                format!(
                    "code=SHARE_ARCHIVE_HASH_FAILED event={} err={e}",
                    event.event_id
                ),
            );
            return true;
        }
        Err(e) => {
            state.logger.error(
                "share",
                format!(
                    "code=SHARE_ARCHIVE_HASH_FAILED event={} err={e}",
                    event.event_id
                ),
            );
            return true;
        }
    };
    if let Ok(receipt) = signed_receipt(state, &event, path, size, &sha) {
        let payload = serde_json::to_string(&receipt).unwrap_or_default();
        {
            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(e) = db::share_archive::complete_downloader_event(
                &dbc,
                &event.event_id,
                &sha,
                size as i64,
                &payload,
                db::now_ms(),
            ) {
                state.logger.error(
                    "share",
                    format!(
                        "code=SHARE_RECEIPT_PERSIST_FAILED event={} err={e}",
                        event.event_id
                    ),
                );
            }
        }
        let msg = Message::ShareDownloadReceipt {
            from: state.device_id.clone(),
            to: peer_id.to_string(),
            receipt,
        };
        if state.has_link(peer_id).await {
            let _ = crate::network::transport::try_send(state, peer_id, &msg).await;
        } else {
            let _ = crate::network::transport::relay_send_to_neighbors(state, peer_id, &msg).await;
        }
    }
    let _ = state.app.emit(
        "file-done",
        &crate::state::FileDoneInfo {
            transfer_id: transfer_id.into(),
            name,
            size,
            path: path.to_string_lossy().to_string(),
        },
    );
    if state.has_link(peer_id).await {
        let _ = crate::network::transport::try_send(
            state,
            peer_id,
            &Message::FileCompleteAck {
                transfer_id: transfer_id.into(),
                success: true,
            },
        )
        .await;
    } else {
        crate::network::transport::send_relay_file_receipt(
            state,
            peer_id,
            crate::protocol::FileRelayReceiptPayload {
                transfer_id: transfer_id.into(),
                sha256: sha,
                success: true,
                size,
                fail_code: None,
            },
        )
        .await;
    }
    true
}

/// 每 5s 有界退避冲刷；永久未确认，不自动过期。
pub async fn flush_receipt_outbox(state: &AppState) {
    let now = db::now_ms();
    let rows = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        match db::share_archive::due_receipts(&dbc, now, 16) {
            Ok(rows) => rows,
            Err(e) => {
                state.logger.error(
                    "share_archive",
                    format!("code=SHARE_RECEIPT_OUTBOX_READ_FAILED error={e}"),
                );
                Vec::new()
            }
        }
    };
    for row in rows {
        let Ok(receipt) = serde_json::from_str::<ShareDownloadReceipt>(&row.payload) else {
            continue;
        };
        let msg = Message::ShareDownloadReceipt {
            from: state.device_id.clone(),
            to: row.peer_id.clone(),
            receipt,
        };
        let result = if state.has_link(&row.peer_id).await {
            crate::network::transport::try_send(state, &row.peer_id, &msg).await
        } else {
            let n =
                crate::network::transport::relay_send_to_neighbors(state, &row.peer_id, &msg).await;
            if n == 0 {
                Err("no_relay_route".to_string())
            } else {
                Ok(())
            }
        };
        let (next, error) = match result {
            Ok(_) => (now + 30_000, String::new()),
            Err(e) => {
                let exp = row.attempts.clamp(0, 6) as u32;
                (
                    now + (5_000u64.saturating_mul(2u64.pow(exp)).min(300_000)) as i64,
                    e,
                )
            }
        };
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        // 记录本次投递尝试（下次重试时刻 + 错误文本）；写失败只会让重试节奏退回旧值，
        // 不影响本轮已发出的回执，但必须留痕（否则"回执一直在重试"查不到原因）。
        if let Err(e) =
            db::share_archive::receipt_attempt(&dbc, &row.receipt_id, next, &error, db::now_ms())
        {
            state.logger.warn(
                "share",
                format!(
                    "code=SHARE_ARCHIVE_RECEIPT_ATTEMPT_FAILED receipt={} err={e}",
                    row.receipt_id
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn archive_relative_paths_refuse_traversal_and_aliases() {
        for p in ["", "a", "a/b"] {
            assert!(safe_relative_path(p), "{p}");
        }
        for p in ["/a", "../a", "a/../b", "a\\b", "a//b", "a\0b"] {
            assert!(!safe_relative_path(p), "{p}");
        }
    }

    #[test]
    fn limit_batches_include_flat_files_as_well_as_directories() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("flat.bin"), b"x").unwrap();
        std::fs::create_dir(dir.path().join("nested")).unwrap();
        let batches = batches(dir.path());
        assert!(batches.iter().any(|b| b.path == "flat.bin"));
        assert!(batches.iter().any(|b| b.path == "nested"));
    }
    #[test]
    fn zip_archive_preserves_directories_and_file_bytes() {
        use super::{append_zip_entry, zip_options, ARCHIVE_MANIFEST_PATH};
        use std::io::Read;
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("root");
        std::fs::create_dir_all(root.join("nested")).unwrap();
        std::fs::write(root.join("nested/file.txt"), b"payload").unwrap();
        #[cfg(unix)]
        {
            std::fs::write(root.join("nested/bad\\name.txt"), b"unsafe").unwrap();
            std::fs::write(root.join("nested/CON.txt"), b"reserved").unwrap();
        }
        let walk = crate::network::file::walk_share_archive(&root);
        assert_eq!(walk.status, crate::network::file::ShareWalkStatus::Complete);
        #[cfg(unix)]
        assert_eq!(
            walk.excluded
                .iter()
                .filter(|e| e.reason == "unsafe_name")
                .count(),
            2
        );
        let output = base.path().join("archive.zip");
        let file = std::fs::File::create(&output).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file(ARCHIVE_MANIFEST_PATH, zip_options())
            .unwrap();
        writer.write_all(b"{}").unwrap();
        for entry in &walk.entries {
            append_zip_entry(&mut writer, &root, entry, "event").unwrap();
        }
        writer.finish().unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(output).unwrap()).unwrap();
        assert!(archive
            .file_names()
            .any(|n| n.unwrap().as_ref() == "nested/"));
        assert!(archive
            .file_names()
            .any(|n| n.unwrap().as_ref() == ARCHIVE_MANIFEST_PATH));
        let mut content = String::new();
        archive
            .by_name("nested/file.txt")
            .unwrap()
            .read_to_string(&mut content)
            .unwrap();
        assert_eq!(content, "payload");
    }

    #[test]
    fn receipt_signature_binds_every_security_field() {
        let id = crate::crypto::Identity::generate();
        let mut r = ShareDownloadReceipt {
            format_version: 1,
            event_id: "e".into(),
            transfer_id: "t".into(),
            attempt_id: "a".into(),
            from: "d".into(),
            to: "o".into(),
            sha256: "s".into(),
            size: 1,
            completed_at: 2,
            receipt_id: "r".into(),
            signature: String::new(),
        };
        r.signature = id.sign_b64(&r.signing_bytes());
        assert!(crypto::verify_signature(
            &id.ed25519_public_b64(),
            &r.signing_bytes(),
            &r.signature
        ));
        r.size = 2;
        assert!(!crypto::verify_signature(
            &id.ed25519_public_b64(),
            &r.signing_bytes(),
            &r.signature
        ));
    }
}
