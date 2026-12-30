// 五类本地数据清理。所有破坏性入口共用白名单与确认事实，全部删除使用 DB/WebView
// 之外的 reset journal，因而启动最早阶段也能续清。

use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupKind {
    FreeSpace,
    Chats,
    Social,
    Settings,
    All,
}

impl CleanupKind {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "free_space" => Ok(Self::FreeSpace),
            "chats" => Ok(Self::Chats),
            "social" => Ok(Self::Social),
            "settings" => Ok(Self::Settings),
            "all" => Ok(Self::All),
            _ => Err(format!("未知清理类型：{value}")),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanupPlan {
    pub kind: CleanupKind,
    pub supported: bool,
    pub restart_required: bool,
    pub tables: Vec<String>,
    pub directories: Vec<String>,
    pub preserves_favorites: bool,
    pub platform_notes: Vec<String>,
}

pub fn cleanup_plan(kind: CleanupKind) -> CleanupPlan {
    let (supported, restart_required, tables, directories, preserves_favorites) = match kind {
        CleanupKind::FreeSpace => (true, false, vec![], vec!["cache".into(), "downloads".into()], true),
        CleanupKind::Chats => (true, false, message_tables(), vec![], true),
        CleanupKind::Social => (true, true, social_tables(), vec!["cache".into()], true),
        CleanupKind::Settings => (true, false, vec![], vec![], true),
        CleanupKind::All => (cfg!(desktop), true, vec!["*"], vec!["*".into()], false),
    };
    CleanupPlan {
        kind, supported, restart_required,
        tables: tables.into_iter().map(str::to_string).collect(),
        directories, preserves_favorites,
        platform_notes: platform_notes(),
    }
}

fn platform_notes() -> Vec<String> {
    let mut notes = vec!["第三方服务端账号、Cookie 与已丢失媒体不会随本地清理撤销或恢复".into()];
    if cfg!(target_os = "windows") {
        notes.push("Windows DPAPI 密文随数据库删除；凭据管理器没有独立 Gosslan 密钥条目".into());
        notes.push("WebView2 profile 仅清理系统标识对应的 EBWebView 目录".into());
    } else if cfg!(target_os = "macos") {
        notes.push("macOS 未接入 Keychain；WebKit 数据仅清理本应用 bundle identifier 对应目录".into());
    } else if cfg!(target_os = "android") {
        notes.push("Android Keystore 密钥别名 gosslan_rp_secret_v1 由系统管理，当前没有删除别名 API；清理后需重新绑定".into());
    }
    notes
}

pub fn message_tables() -> Vec<&'static str> {
    vec![
        "history_cleanup", "messages", "mention_receipts", "message_render", "conversations", "outbox", "group_outbox",
        "file_outbox", "file_transfers", "pending_reads", "pending_group_reads", "group_reads",
        "group_recalled_messages", "pending_group_recalls", "todo_task_tags", "todo_tag_pool",
        "group_files", "group_file_recipients", "group_file_acks", "content_transfers", "download_events",
    ]
}

pub fn chat_tables() -> Vec<&'static str> {
    let mut tables = message_tables();
    tables.extend(["group_members", "group_admins", "groups"]);
    tables
}

pub fn social_tables() -> Vec<&'static str> {
    let mut tables = chat_tables();
    tables.extend([
        "friends", "rp_device_bindings", "share_download_events", "share_archive_entries",
        "share_receipt_outbox", "share_event_tombstones",
    ]);
    tables
}

/// 设置重置与备份设置范围共用同一份非身份键定义；昵称/头像明确不在其中。
pub fn reset_nonidentity_settings(state: &Arc<AppState>, window_label: &str) -> Result<(), String> {
    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let tx = dbc.unchecked_transaction().map_err(|e| e.to_string())?;
    for key in SETTINGS_KEYS.iter().copied().chain([
        "bt_enabled", "relay_enabled", "relay_server", "relay_token", "chat_peer_styles",
        "external_links", "topology_layout", "peer_styles", "group_dnd", RETENTION_KEY, MAX_BYTES_KEY,
    ]) {
        remove_setting(state, &tx, key)?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    drop(dbc);
    state.set_relay_policy_config(crate::mesh::relay_policy::RelayConfig::default());
    state.invalidate_hot_setting_cache();
    state.notify_settings_changed(&["*"], Some(window_label), serde_json::json!({}));
    Ok(())
}

#[tauri::command(async)]
pub async fn get_cleanup_plan(kind: String) -> Result<CleanupPlan, String> {
    Ok(cleanup_plan(CleanupKind::parse(&kind)?))
}

#[tauri::command(async)]
pub async fn execute_cleanup(
    state: State<'_, Arc<AppState>>,
    window: tauri::WebviewWindow,
    kind: String,
) -> Result<(), String> {
    let kind = CleanupKind::parse(&kind)?;
    let plan = cleanup_plan(kind);
    if !plan.supported { return Err("当前平台不支持删除全部本地数据；请使用系统设置清除应用数据".into()); }
    let s = state.inner().clone();
    match kind {
        CleanupKind::FreeSpace => {
            let s = state.inner().clone();
            crate::commands::clean_cache_now(state).await?;
            tokio::task::spawn_blocking(move || {
                crate::commands::collect_retired_files(&s);
                crate::network::file::share_archive::cleanup_temp_archives(&s)
            })
            .await
            .map_err(|e| format!("清理归档临时文件任务被中断: {e}"))??;
        },
        CleanupKind::Chats => {
            clear_chats(&s, window.label()).await?;
        },
        CleanupKind::Settings => {
            tokio::task::spawn_blocking(move || reset_nonidentity_settings(&s, window.label()))
                .await.map_err(|e| format!("设置清理任务被中断: {e}"))??;
        },
        CleanupKind::Social => {
            clear_social(&s).await?;
            s.notify_data_cleared(Some(window.label()));
            crate::restart::request_restart(&s.app);
        },
        CleanupKind::All => {
            prepare_all_reset(&s)?;
            // manifest 已落盘；下一次启动最早阶段续清并继续全新启动。
            crate::restart::request_restart(&s.app);
        },
    }
    Ok(())
}

async fn clear_chats(s: &Arc<AppState>, window_label: &str) -> Result<(), String> {
    let transfer_ids: Vec<String> = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = dbc.prepare(
            "SELECT id FROM file_transfers UNION SELECT transfer_id FROM group_files",
        ).map_err(|e| e.to_string())?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
        rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?
    };
    for transfer_id in transfer_ids {
        file::signal_cancel_slots(s, &transfer_id);
    }
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let groups: Vec<String> = {
            let mut stmt = dbc.prepare("SELECT id FROM groups").map_err(|e| e.to_string())?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())?
        };
        for group_id in groups {
            let conv_id = format!("group:{group_id}");
            let boundary = db::get_clock(&dbc, &conv_id);
            db::set_clear_boundary(&dbc, &group_id, boundary).map_err(|e| e.to_string())?;
        }
    }
    for table in message_tables() { clear_table_batched(s, table).await?; }
    {
        // 消息清空后触发器已把对应受管副本标为 retired；在清理目录前真正回收。
        // `message_tables` 也清掉了 content_transfers，因此接收内容不会留下悬空引用。
        let s = s.clone();
        tokio::task::spawn_blocking(move || crate::commands::collect_retired_files(&s))
            .await
            .map_err(|e| format!("历史文件回收任务被中断: {e}"))?;
    }
    s.file_receivers.clear();
    s.group_file_receivers.clear();
    s.pending_file_accept.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.pending_file_complete.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.pending_share_tree.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.file_sending.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.group_file_sending.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.pending_reads.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.notify_data_cleared(Some(window_label));
    Ok(())
}

async fn clear_social(s: &Arc<AppState>) -> Result<(), String> {
    for table in social_tables() { clear_table_batched(s, table).await?; }
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        dbc.execute("DELETE FROM settings WHERE key LIKE 'bot:%' OR key LIKE 'bot_inbox:%' OR key LIKE 'bot_delivered:%' OR key='bot_tombstones' OR key LIKE 'gk:%' OR key LIKE 'todo_num:%' OR key LIKE 'ghsync:%' OR key LIKE 'clear_boundary:%'", []).map_err(|e| e.to_string())?;
        for key in ["device_id", "x25519_secret", "ed25519_secret", "nickname", "avatar"] {
            dbc.execute("DELETE FROM settings WHERE key=?1", [key]).map_err(|e| e.to_string())?;
        }
    }
    // 收藏、content_transfers、自定义表情和非身份设置保留。
    s.pending_requests.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.pending_out_requests.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.pending_out_accepts.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.pending_out_withdrawals.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.file_receivers.clear();
    s.group_file_receivers.clear();
    s.file_sending.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.group_file_sending.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.pending_reads.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.group_keys.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.pending_group_keys.lock().unwrap_or_else(|e| e.into_inner()).clear();
    s.group_file_keys.lock().unwrap_or_else(|e| e.into_inner()).clear();
    crate::commands::clear_device_auth_pending(&s.device_auth_pending, &s.device_auth_generation);
    let dirs = [s.cache_dir.clone()];
    let errors = tokio::task::spawn_blocking(move || {
        let mut errors = Vec::new();
        for dir in dirs { errors.extend(clear_dir_contents(&dir, "social_cleanup").unwrap_or_default()); }
        errors
    }).await.unwrap_or_default();
    if errors.is_empty() { Ok(()) } else { Err(format!("社交数据已删除，部分缓存未能删除：{}", errors.join("；"))) }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ResetTarget {
    path: PathBuf,
    done: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ResetManifest {
    version: u32,
    kind: CleanupKind,
    targets: Vec<ResetTarget>,
    results: BTreeMap<String, String>,
    platform_inventory: Vec<String>,
}

pub fn reset_dir(app_data: &Path) -> PathBuf { app_data.join("reset") }
fn reset_manifest_path(app_data: &Path) -> PathBuf { reset_dir(app_data).join("manifest.json") }

fn write_reset_manifest(app_data: &Path, manifest: &ResetManifest) -> Result<(), String> {
    let dir = reset_dir(app_data);
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建 reset 目录失败: {e}"))?;
    crate::private_fs::restrict_dir_to_owner(&dir);
    let bytes = serde_json::to_vec(manifest).map_err(|e| format!("编码 reset manifest 失败: {e}"))?;
    let tmp = dir.join(format!("manifest-{}.tmp", uuid::Uuid::new_v4()));
    let mut file = std::fs::File::create(&tmp).map_err(|e| format!("写 reset manifest 失败: {e}"))?;
    file.write_all(&bytes).and_then(|_| file.sync_all()).map_err(|e| format!("刷新 reset manifest 失败: {e}"))?;
    drop(file);
    crate::private_fs::restrict_to_owner(&tmp);
    std::fs::rename(&tmp, reset_manifest_path(app_data)).map_err(|e| format!("提交 reset manifest 失败: {e}"))?;
    if let Some(parent) = dir.parent() {
        let _ = std::fs::File::open(parent).and_then(|f| f.sync_all());
    }
    Ok(())
}

/// 平台 profile 目录只接受精确计算出的本应用路径，绝不接收用户输入或通配父目录。
fn platform_profile_paths() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut out = Vec::new();
    if cfg!(target_os = "windows") {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) { out.push(local.join("com.gosslan.app").join("EBWebView")); }
    } else if cfg!(target_os = "macos") {
        if let Some(home) = home {
            out.push(home.join("Library/WebKit/com.gosslan.app"));
            out.push(home.join("Library/Caches/com.gosslan.app"));
        }
    } else if cfg!(target_os = "linux") {
        if let Some(cache) = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).or_else(|| home.map(|h| h.join(".cache"))) {
            out.push(cache.join("com.gosslan.app"));
        }
    }
    out
}

fn prepare_all_reset(s: &Arc<AppState>) -> Result<(), String> {
    let app_data = s.db_path.parent().ok_or("无法定位应用数据目录")?;
    std::fs::create_dir_all(reset_dir(app_data)).map_err(|e| e.to_string())?;
    let mut targets = Vec::new();
    for entry in std::fs::read_dir(app_data).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.file_name() == "reset" { continue; }
        targets.push(ResetTarget { path: entry.path(), done: false });
    }
    targets.sort_by(|a, b| a.path.cmp(&b.path));
    for path in platform_profile_paths() {
        if path.exists() { targets.push(ResetTarget { path, done: false }); }
    }
    let inventory = platform_profile_paths().into_iter().map(|p| p.display().to_string()).collect();
    let manifest = ResetManifest {
        version: 1, kind: CleanupKind::All, targets,
        results: BTreeMap::from([("all".into(), "pending".into())]),
        platform_inventory: inventory,
    };
    write_reset_manifest(app_data, &manifest)
}

/// 最早启动钩子：只读 manifest → 续清 → 写进度。成功才允许 DB/WebView 继续初始化。
pub fn preflight(app_data: &Path) -> Result<(), String> {
    let path = reset_manifest_path(app_data);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("读取 reset manifest 失败: {e}")),
    };
    let mut manifest: ResetManifest = serde_json::from_slice(&bytes).map_err(|e| format!("reset manifest 无效: {e}"))?;
    if manifest.version != 1 || manifest.kind != CleanupKind::All { return Err("不支持的 reset manifest".into()); }
    for index in 0..manifest.targets.len() {
        if manifest.targets[index].done { continue; }
        let target_path = manifest.targets[index].path.clone();
        if !target_path.exists() {
            manifest.targets[index].done = true;
            write_reset_manifest(app_data, &manifest)?;
            continue;
        }
        // 路径白名单：app_data 的直接子项，或精确的平台 profile 路径。
        let allowed = target_path.parent() == Some(app_data) || platform_profile_paths().contains(&target_path);
        if !allowed { return Err(format!("reset 目标越界：{}", target_path.display())); }
        let result = if target_path.is_dir() { std::fs::remove_dir_all(&target_path) } else { std::fs::remove_file(&target_path) };
        if let Err(e) = result {
            manifest.results.insert("all".into(), format!("blocked: {e}"));
            write_reset_manifest(app_data, &manifest)?;
            return Err(format!("清除 {} 失败：{e}", target_path.display()));
        }
        manifest.targets[index].done = true;
        write_reset_manifest(app_data, &manifest)?;
    }
    manifest.results.insert("all".into(), "done".into());
    std::fs::remove_file(path).map_err(|e| format!("完成 reset 后删除 manifest 失败: {e}"))?;
    let _ = std::fs::remove_dir(reset_dir(app_data));
    Ok(())
}

#[cfg(test)]
mod data_cleanup_tests {
    use super::*;

    #[test]
    fn five_cleanup_families_have_distinct_favorites_and_restart_contracts() {
        assert!(cleanup_plan(CleanupKind::FreeSpace).preserves_favorites);
        assert!(cleanup_plan(CleanupKind::Chats).preserves_favorites);
        assert!(cleanup_plan(CleanupKind::Social).preserves_favorites);
        assert!(cleanup_plan(CleanupKind::Settings).preserves_favorites);
        assert!(!cleanup_plan(CleanupKind::All).preserves_favorites);
        assert!(cleanup_plan(CleanupKind::Social).restart_required);
        assert!(cleanup_plan(CleanupKind::All).restart_required);
        assert!(!cleanup_plan(CleanupKind::Settings).restart_required);
        let chats = cleanup_plan(CleanupKind::Chats);
        assert!(chats.tables.contains(&"messages".to_string()));
        assert!(chats.tables.contains(&"group_files".to_string()));
        assert!(chats.tables.contains(&"content_transfers".to_string()));
        assert!(chats.tables.contains(&"download_events".to_string()));
        assert!(!chats.tables.contains(&"groups".to_string()));
        assert!(!chats.tables.contains(&"share_download_events".to_string()));
        let social = cleanup_plan(CleanupKind::Social);
        assert!(social.tables.contains(&"share_download_events".to_string()));
        assert!(social.tables.contains(&"share_receipt_outbox".to_string()));
        assert_eq!(social.directories, vec!["cache".to_string()]);
    }

    #[test]
    fn reset_manifest_lives_outside_db_and_resumes_after_crash() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("gosslan.db"), b"db").unwrap();
        std::fs::create_dir(dir.path().join("reset")).unwrap();
        let manifest = ResetManifest {
            version: 1, kind: CleanupKind::All,
            targets: vec![ResetTarget { path: dir.path().join("gosslan.db"), done: false }],
            results: Default::default(), platform_inventory: vec![],
        };
        write_reset_manifest(dir.path(), &manifest).unwrap();
        assert!(dir.path().join("reset/manifest.json").exists());
        preflight(dir.path()).unwrap();
        assert!(!dir.path().join("gosslan.db").exists());
        assert!(!dir.path().join("reset/manifest.json").exists());
        preflight(dir.path()).unwrap();
    }

    #[test]
    fn reset_refuses_paths_outside_allowlist() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let precious = outside.path().join("precious");
        std::fs::write(&precious, b"keep").unwrap();
        std::fs::create_dir(dir.path().join("reset")).unwrap();
        let manifest = ResetManifest {
            version: 1, kind: CleanupKind::All,
            targets: vec![ResetTarget { path: precious.clone(), done: false }],
            results: Default::default(), platform_inventory: vec![],
        };
        write_reset_manifest(dir.path(), &manifest).unwrap();
        assert!(preflight(dir.path()).is_err());
        assert_eq!(std::fs::read(&precious).unwrap(), b"keep");
    }
}
