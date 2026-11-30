// 共享归档命令：计划/提交、所有者与下载者历史、手动删除/放弃。
// 目录下载本身不调用 insert_system_message；普通单文件仍走原命令。

use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tauri::State;
use uuid::Uuid;

use crate::db;
use crate::protocol::{Message, ShareArchivePlan, SHARE_ARCHIVE_FORMAT};
use crate::state::AppState;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareArchiveCommandResult {
    pub transfer_id: String,
    pub event_id: String,
}

fn ensure_friend(state: &AppState, friend: &str) -> Result<(), String> {
    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
    if db::get_friend(&dbc, friend).is_none() {
        Err("对方不是好友".into())
    } else {
        Ok(())
    }
}

#[tauri::command(async)]
pub async fn request_share_archive_plan(
    state: State<'_, Arc<AppState>>,
    friend_id: String,
    path: String,
) -> Result<ShareArchivePlan, String> {
    ensure_friend(state.inner(), &friend_id)?;
    if !crate::network::file::share_archive::safe_relative_path(&path) {
        return Err("目录路径非法".into());
    }
    let caps = state
        .peer_content_features
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&friend_id)
        .copied();
    if caps.is_none() {
        return Err("code=SHARE_ARCHIVE_CAPABILITY_UNKNOWN：尚未确认对方下载能力，请稍后重试".into());
    }
    if !crate::protocol::share_archive_zip_supported(caps) {
        return Err("code=SHARE_ARCHIVE_UNSUPPORTED：对方版本较旧，将逐文件批量下载".into());
    }
    let request_id = Uuid::new_v4().to_string();
    let (tx, rx) = tokio::sync::oneshot::channel();
    state
        .pending_share_archive_plans
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(request_id.clone(), tx);
    let msg = Message::ShareArchivePlanRequest {
        request_id: request_id.clone(),
        from: state.device_id.clone(),
        to: friend_id.clone(),
        path,
        format_version: SHARE_ARCHIVE_FORMAT,
    };
    let sent = if state.has_link(&friend_id).await {
        crate::network::transport::try_send(state.inner(), &friend_id, &msg)
            .await
            .is_ok()
    } else {
        crate::network::transport::relay_send_to_neighbors(state.inner(), &friend_id, &msg).await
            > 0
    };
    if !sent {
        state
            .pending_share_archive_plans
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&request_id);
        return Err("无法联系对方".into());
    }
    match tokio::time::timeout(Duration::from_secs(15), rx).await {
        Ok(Ok(plan)) => Ok(plan),
        _ => {
            state
                .pending_share_archive_plans
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&request_id);
            Err("获取归档计划超时".into())
        }
    }
}

#[tauri::command(async)]
pub async fn commit_share_archive(
    state: State<'_, Arc<AppState>>,
    friend_id: String,
    plan: ShareArchivePlan,
) -> Result<ShareArchiveCommandResult, String> {
    ensure_friend(state.inner(), &friend_id)?;
    if plan.owner_id != friend_id
        || plan.requester_id != state.device_id
        || plan.format_version != SHARE_ARCHIVE_FORMAT
        || plan.status != crate::protocol::ShareArchivePlanStatus::Complete
    {
        return Err("归档计划绑定或状态无效".into());
    }
    let event_id = Uuid::new_v4().to_string();
    let transfer_id = Uuid::new_v4().to_string();
    let nickname = crate::network::transport::resolve_nickname(state.inner(), &friend_id);
    let event = db::share_archive::ShareDownloadEvent {
        event_id: event_id.clone(),
        role: "downloader".into(),
        peer_id: friend_id.clone(),
        peer_nickname: nickname,
        transfer_id: transfer_id.clone(),
        plan_id: plan.plan_id.clone(),
        root_path: plan.root_path.clone(),
        manifest_sha256: String::new(),
        sha256: String::new(),
        size: 0,
        format_version: SHARE_ARCHIVE_FORMAT,
        status: "received".into(),
        attempt_id: transfer_id.clone(),
        started_at: db::now_ms(),
        completed_at: None,
        receipt_id: None,
        ack_id: None,
    };
    {
        let s = state.inner().clone();
        tokio::task::spawn_blocking(move || {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            db::share_archive::insert_event(&dbc, &event).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| format!("写入下载事件任务被中断: {e}"))??;
    }
    let msg = Message::ShareArchiveCommitRequest {
        plan_id: plan.plan_id,
        event_id: event_id.clone(),
        transfer_id: transfer_id.clone(),
        from: state.device_id.clone(),
        to: friend_id.clone(),
        format_version: SHARE_ARCHIVE_FORMAT,
    };
    let sent = if state.has_link(&friend_id).await {
        crate::network::transport::try_send(state.inner(), &friend_id, &msg)
            .await
            .is_ok()
    } else {
        crate::network::transport::relay_send_to_neighbors(state.inner(), &friend_id, &msg).await
            > 0
    };
    if !sent {
        let s = state.inner().clone();
        let event_id = event_id.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            db::share_archive::delete_event(&dbc, &event_id)
        })
        .await
        .map_err(|e| format!("清理下载事件任务被中断: {e}"));
        return Err("归档提交无法送达".into());
    }
    Ok(ShareArchiveCommandResult {
        transfer_id,
        event_id,
    })
}

#[tauri::command]
pub async fn list_share_downloads(
    state: State<'_, Arc<AppState>>,
    role: String,
    peer_id: Option<String>,
    status: Option<String>,
    query: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
) -> Result<Vec<db::share_archive::ShareDownloadEvent>, String> {
    if !matches!(role.as_str(), "owner" | "downloader") {
        return Err("历史角色无效".into());
    }
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::share_archive::list_events(
            &dbc,
            &role,
            peer_id.as_deref(),
            status.as_deref(),
            query.as_deref(),
            limit.unwrap_or(100),
            offset.unwrap_or(0),
        )
        .map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("读取下载历史任务被中断: {e}"))?
}

#[tauri::command]
pub async fn get_share_download_entries(
    state: State<'_, Arc<AppState>>,
    event_id: String,
) -> Result<Vec<db::share_archive::ShareArchiveEntry>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::share_archive::entries_for(&dbc, &event_id).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("读取归档条目任务被中断: {e}"))?
}

#[tauri::command]
pub async fn delete_share_download_event(
    state: State<'_, Arc<AppState>>,
    event_id: String,
) -> Result<(), String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::share_archive::delete_event(&dbc, &event_id).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("删除下载记录任务被中断: {e}"))?
}

#[tauri::command]
pub async fn abandon_share_download_receipt(
    state: State<'_, Arc<AppState>>,
    event_id: String,
) -> Result<(), String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::share_archive::abandon_receipt(&dbc, &event_id).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("放弃下载回执任务被中断: {e}"))?
}
