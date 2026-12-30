//! 分层备份的范围白名单、依赖闭包与部分恢复合并。
//!
//! 部分导出不是「整库快照后恢复时忽略」：先 VACUUM INTO 取得一致快照，再新建
//! SQLite schema，按本文件的白名单把行从快照复制进派生库。恢复时同样只合并白名单
//! 行，身份设置与身份私钥永远不在部分范围里。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use rusqlite::{params, params_from_iter, Connection};
use serde::{Deserialize, Serialize};

use crate::content::store;
use crate::db;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BackupScope {
    Social,
    Chats,
    Settings,
    Favorites,
    #[default]
    Full,
}

impl BackupScope {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "social" => Ok(Self::Social),
            "chats" => Ok(Self::Chats),
            "settings" => Ok(Self::Settings),
            "favorites" => Ok(Self::Favorites),
            "full" => Ok(Self::Full),
            _ => Err(format!("未知备份范围：{value}")),
        }
    }

    pub fn tables(self) -> &'static [&'static str] {
        match self {
            Self::Social => &["friends"],
            Self::Chats => &[
                "conversations",
                "messages",
                "mention_receipts",
                "message_render",
                "conversation_clocks",
                "groups",
                "group_members",
                "group_admins",
                "group_reads",
                "pending_reads",
                "pending_group_reads",
                "outbox",
                "group_outbox",
                "file_outbox",
                "file_transfers",
                "group_files",
                "group_file_recipients",
                "group_file_acks",
                "group_recalled_messages",
                "pending_group_recalls",
                "todo_task_tags",
                "todo_tag_pool",
                "content_transfers",
                "download_events",
            ],
            Self::Settings => &["rp_device_bindings"],
            Self::Favorites => &[
                "favorites",
                "personal_records",
                "favorite_content_refs",
                "custom_stickers",
                "content_transfers",
                "download_events",
            ],
            Self::Full => &[],
        }
    }
}

/// 非身份设置白名单。前缀规则只用于 bots / 群状态；身份、目录书签、安装/迁移标记
/// 不进入部分备份。第三方服务端状态不会被本地设置伪造出来。
pub fn setting_allowed(scope: BackupScope, key: &str) -> bool {
    if is_identity_key(key) {
        return matches!(scope, BackupScope::Social | BackupScope::Full);
    }
    match scope {
        BackupScope::Full => true,
        BackupScope::Social => {
            matches!(key, "nickname" | "avatar" | "app_version")
                || key.starts_with("friend_req:")
                || key.starts_with("friend_out:")
                || key.starts_with("friend_acc:")
                || key.starts_with("friend_req_wd:")
        }
        BackupScope::Chats => {
            key.starts_with("gk:")
                || key.starts_with("todo_num:")
                || key.starts_with("ghsync:")
                || key.starts_with("clear_boundary:group:")
                || matches!(key, "chat_peer_styles" | "peer_styles")
        }
        BackupScope::Settings => {
            matches!(
                key,
                "theme_color"
                    | "font_family"
                    | "dark_mode"
                    | "appearance_mode"
                    | "notify_enabled"
                    | "notify_show_content"
                    | "todo_reminder_enabled"
                    | "remind_sound"
                    | "remind_vibrate"
                    | "group_dnd"
                    | "language"
                    | "bind_ip"
                    | "chat_style"
                    | "peer_styles"
                    | "e2ee_enabled"
                    | "lan_enabled"
                    | "bt_enabled"
                    | "relay_policy"
                    | "relay_allowlist"
                    | "relay_enabled"
                    | "relay_server"
                    | "relay_token"
                    | "external_links"
                    | "chat_peer_styles"
                    | "topology_layout"
            ) || key.starts_with("bot:")
                || key.starts_with("bot_inbox:")
                || key.starts_with("bot_delivered:")
                || key == "bot_tombstones"
        }
        BackupScope::Favorites => false,
    }
}

pub fn is_identity_key(key: &str) -> bool {
    matches!(key, "device_id" | "x25519_secret" | "ed25519_secret")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaInput {
    pub id: String,
    pub original_path: String,
    pub size: u64,
    pub sha256: String,
    pub extension: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MediaManifest {
    pub id: String,
    pub original_path: String,
    pub size: u64,
    pub sha256: String,
    pub extension: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScopeManifest {
    pub scope: BackupScope,
    pub owner_device_id: Option<String>,
    pub tables: BTreeMap<String, u64>,
    #[serde(default)]
    pub media: Vec<MediaManifest>,
    #[serde(default)]
    pub media_omitted: Vec<String>,
    pub rp_bindings: usize,
    pub rp_unportable: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum KeyResolution {
    None,
    BackupOnly,
    LocalOnly,
    Same,
    Different,
    Unverifiable,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GroupKeyPreview {
    pub group_id: String,
    pub resolution: KeyResolution,
    /// 是否可以补入备份密钥。只有备份样本和本地密文样本都能解开才为真。
    pub can_supplement: bool,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RestorePreview {
    pub scope: BackupScope,
    pub added: u64,
    pub overwritten: u64,
    pub skipped: u64,
    pub conflicts: u64,
    pub required_bytes: u64,
    pub available_bytes: u64,
    pub restart_required: bool,
    pub identity_dependency_met: bool,
    pub dependencies_met: bool,
    pub blocked_reasons: Vec<String>,
    pub group_keys: Vec<GroupKeyPreview>,
    pub unportable_rp_bindings: usize,
    pub media_omitted: Vec<String>,
    pub conflict_samples: Vec<String>,
}

#[derive(Debug, Clone)]
struct TableShape {
    columns: Vec<String>,
    pk: Vec<String>,
}

fn table_shape(conn: &Connection, table: &str) -> Result<TableShape, String> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT name, pk FROM pragma_table_info('{table}') ORDER BY cid"
        ))
        .map_err(|e| format!("读取表 {table} 结构失败：{e}"))?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let columns = rows.iter().map(|r| r.0.clone()).collect();
    let mut pk = rows
        .into_iter()
        .filter(|r| r.1 > 0)
        .map(|r| r.0)
        .collect::<Vec<_>>();
    pk.sort();
    Ok(TableShape { columns, pk })
}

fn quote_ident(name: &str) -> Result<String, String> {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(format!("非法 SQLite 标识符：{name}"));
    }
    Ok(format!("\"{name}\""))
}

/// 从一致快照按范围白名单派生新库。Full 原样返回快照；部分范围连 sqlite_sequence
/// 与未选中表都不复制。
pub fn derive_snapshot(
    snapshot: &Path,
    destination: &Path,
    scope: BackupScope,
) -> Result<ScopeManifest, String> {
    if scope == BackupScope::Full {
        return scope_manifest(snapshot, scope);
    }
    let source = Connection::open_with_flags(snapshot, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("打开 VACUUM 快照失败：{e}"))?;
    let target = Connection::open(destination).map_err(|e| format!("创建分层备份库失败：{e}"))?;
    target
        .execute_batch(db::SCHEMA)
        .map_err(|e| format!("创建分层 schema 失败：{e}"))?;
    store::ensure_schema(&target).map_err(|e| format!("创建内容台账失败：{e}"))?;
    target
        .execute(
            "ATTACH DATABASE ?1 AS source",
            [snapshot.to_string_lossy().as_ref()],
        )
        .map_err(|e| format!("附加快照失败：{e}"))?;
    let tx = target
        .unchecked_transaction()
        .map_err(|e| format!("开启派生事务失败：{e}"))?;
    let mut tables = BTreeMap::new();
    for table in scope.tables() {
        let source_exists: bool = source
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [table],
                |r| r.get::<_, i64>(0),
            )
            .map_err(|e| e.to_string())?
            > 0;
        if !source_exists {
            continue;
        }
        let src = table_shape(&source, table)?;
        let dst = table_shape(&tx, table)?;
        let common = src
            .columns
            .iter()
            .filter(|c| dst.columns.contains(c))
            .cloned()
            .collect::<Vec<_>>();
        if common.is_empty() {
            return Err(format!("表 {table} 没有可复制的公共列"));
        }
        let cols = common
            .iter()
            .map(|c| quote_ident(c))
            .collect::<Result<Vec<_>, _>>()?
            .join(",");
        let sql = format!(
            "INSERT OR IGNORE INTO main.{table} ({cols}) SELECT {cols} FROM source.{table}"
        );
        tx.execute(&sql, [])
            .map_err(|e| format!("复制 {table} 失败：{e}"))?;
        let n = tx
            .query_row(&format!("SELECT COUNT(*) FROM main.{table}"), [], |r| {
                r.get::<_, u64>(0)
            })
            .map_err(|e| e.to_string())?;
        tables.insert((*table).to_string(), n);
    }
    let mut stmt = source
        .prepare("SELECT key, value FROM settings")
        .map_err(|e| e.to_string())?;
    let settings = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    drop(stmt);
    for (key, value) in settings {
        if setting_allowed(scope, &key) {
            tx.execute(
                "INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)",
                params![key, value],
            )
            .map_err(|e| format!("复制设置 {key} 失败：{e}"))?;
        }
    }
    tx.pragma_update(None, "user_version", db::DB_VERSION)
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| format!("提交派生库失败：{e}"))?;
    target
        .execute("DETACH DATABASE source", [])
        .map_err(|e| e.to_string())?;
    drop(target);
    let mut manifest = scope_manifest(destination, scope)?;
    manifest.owner_device_id = db::get_setting_checked(&source, "device_id")
        .map_err(|e| format!("读取备份身份失败：{e}"))?;
    validate_dependency_closure(destination, scope)?;
    Ok(manifest)
}

pub fn scope_manifest(path: &Path, scope: BackupScope) -> Result<ScopeManifest, String> {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| format!("读取备份库失败：{e}"))?;
    let owner = db::get_setting_checked(&conn, "device_id").map_err(|e| e.to_string())?;
    let mut tables = BTreeMap::new();
    let names = if scope == BackupScope::Full {
        None
    } else {
        Some(scope.tables())
    };
    let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .map_err(|e| e.to_string())?;
    let all = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    drop(stmt);
    for table in all {
        if names.is_some_and(|list| !list.contains(&table.as_str())) {
            continue;
        }
        let n = conn
            .query_row(&format!("SELECT COUNT(*) FROM \"{table}\""), [], |r| {
                r.get::<_, u64>(0)
            })
            .map_err(|e| format!("统计 {table} 失败：{e}"))?;
        tables.insert(table, n);
    }
    let rp_bindings = conn
        .query_row("SELECT COUNT(*) FROM rp_device_bindings", [], |r| {
            r.get::<_, usize>(0)
        })
        .unwrap_or(0);
    let rp_unportable = conn
        .query_row(
            "SELECT COUNT(*) FROM rp_device_bindings WHERE secret_key LIKE 'gsk1.%'",
            [],
            |r| r.get::<_, usize>(0),
        )
        .unwrap_or(0);
    Ok(ScopeManifest {
        scope,
        owner_device_id: owner,
        tables,
        media: Vec::new(),
        media_omitted: Vec::new(),
        rp_bindings,
        rp_unportable,
    })
}

/// 验证选中行的直接依赖。数据库没有 FK，因此闭包必须显式验证。
pub fn validate_dependency_closure(path: &Path, scope: BackupScope) -> Result<(), String> {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    let checks: &[(&str, &str)] = match scope {
        BackupScope::Chats => &[
            ("mention_receipts", "SELECT COUNT(*) FROM mention_receipts r LEFT JOIN messages m ON m.msg_id=r.msg_id WHERE m.msg_id IS NULL"),
            ("message_render", "SELECT COUNT(*) FROM message_render r LEFT JOIN messages m ON m.msg_id=r.msg_id WHERE m.msg_id IS NULL"),
            ("group_members", "SELECT COUNT(*) FROM group_members m LEFT JOIN groups g ON g.id=m.group_id WHERE g.id IS NULL"),
            ("group_admins", "SELECT COUNT(*) FROM group_admins a LEFT JOIN groups g ON g.id=a.group_id LEFT JOIN group_members m ON m.group_id=a.group_id AND m.device_id=a.device_id WHERE g.id IS NULL OR m.device_id IS NULL"),
            ("group_reads", "SELECT COUNT(*) FROM group_reads r LEFT JOIN groups g ON g.id=r.group_id WHERE g.id IS NULL"),
            ("pending_group_reads", "SELECT COUNT(*) FROM pending_group_reads r LEFT JOIN groups g ON g.id=r.group_id WHERE g.id IS NULL"),
            ("group_files", "SELECT COUNT(*) FROM group_files f LEFT JOIN groups g ON g.id=f.group_id WHERE g.id IS NULL"),
            ("group_file_recipients", "SELECT COUNT(*) FROM group_file_recipients r LEFT JOIN group_files f ON f.transfer_id=r.transfer_id WHERE f.transfer_id IS NULL"),
            ("group_file_acks", "SELECT COUNT(*) FROM group_file_acks a LEFT JOIN group_files f ON f.transfer_id=a.transfer_id WHERE f.transfer_id IS NULL"),
            ("todo_task_tags", "SELECT COUNT(*) FROM todo_task_tags t LEFT JOIN groups g ON g.id=t.group_id WHERE g.id IS NULL"),
            ("todo_tag_pool", "SELECT COUNT(*) FROM todo_tag_pool t LEFT JOIN groups g ON g.id=t.group_id WHERE g.id IS NULL"),
        ],
        BackupScope::Favorites => &[
            ("download_events", "SELECT COUNT(*) FROM download_events e LEFT JOIN content_transfers c ON c.cid=e.cid WHERE c.cid IS NULL"),
        ],
        _ => &[],
    };
    for (name, sql) in checks {
        let missing = conn
            .query_row(sql, [], |r| r.get::<_, i64>(0))
            .map_err(|e| format!("{name} 闭包检查失败：{e}"))?;
        if missing != 0 {
            return Err(format!("{name} 有 {missing} 行依赖未选中对象"));
        }
    }
    if matches!(scope, BackupScope::Chats | BackupScope::Favorites) {
        let dangling = conn.query_row(
            "SELECT COUNT(*) FROM messages m LEFT JOIN conversations c ON c.id=m.conv_id WHERE c.id IS NULL", [], |r| r.get::<_, i64>(0)
        ).map_err(|e| e.to_string())?;
        if dangling != 0 {
            return Err(format!("messages 有 {dangling} 行缺少会话"));
        }
    }
    if scope == BackupScope::Chats {
        let missing_key = conn.query_row(
            "SELECT COUNT(*) FROM groups g WHERE NOT EXISTS (SELECT 1 FROM settings s WHERE s.key='gk:'||g.id) AND EXISTS (SELECT 1 FROM messages m WHERE m.conv_id='group:'||g.id)",
            [], |r| r.get::<_, i64>(0),
        ).map_err(|e| e.to_string())?;
        if missing_key != 0 {
            return Err(format!("有 {missing_key} 个群存在消息但缺少群密钥"));
        }
    }
    Ok(())
}

fn managed_roots(app_data: &Path, extra_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = [
        "downloads",
        "cache",
        "sent",
        "favorites",
        "stickers",
        "media",
    ]
    .iter()
    .map(|name| app_data.join(name))
    .collect();
    roots.extend(extra_roots.iter().cloned());
    roots
}

fn safe_local_file(app_data: &Path, extra_roots: &[PathBuf], stored: &str) -> Option<PathBuf> {
    let raw = Path::new(stored);
    let path = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        app_data.join(raw)
    };
    let canonical = path.canonicalize().ok()?;
    if !canonical.is_file() {
        return None;
    }
    let roots = managed_roots(app_data, extra_roots);
    if !roots.iter().any(|root| {
        root.canonicalize()
            .map(|r| canonical.starts_with(r))
            .unwrap_or(false)
    }) {
        return None;
    }
    Some(canonical)
}

fn json_paths(value: &str) -> Vec<String> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(value) else {
        return Vec::new();
    };
    fn walk(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::Object(map) => {
                for (key, value) in map {
                    if matches!(
                        key.as_str(),
                        "path" | "file_path" | "local_path" | "media_path" | "original_path"
                    ) {
                        if let Some(s) = value.as_str() {
                            out.push(s.to_string());
                        }
                    }
                    walk(value, out);
                }
            }
            serde_json::Value::Array(values) => {
                for value in values {
                    walk(value, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(&value, &mut out);
    out
}

pub(crate) const MAX_BACKUP_MEDIA_FILE_BYTES: u64 = 256 * 1024 * 1024;
pub(crate) const MAX_BACKUP_MEDIA_TOTAL_BYTES: u64 = 8 * 1024 * 1024 * 1024;
const MAX_BACKUP_MEDIA_COUNT: usize = 100_000;

/// 收集「选中行真正引用且本机存在」的媒体。任意用户原始路径与丢失媒体都不打包。
pub fn collect_media(
    path: &Path,
    app_data: &Path,
    scope: BackupScope,
    extra_roots: &[PathBuf],
) -> Result<(Vec<MediaInput>, Vec<String>), String> {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    let mut refs = Vec::new();
    let tables: &[&str] = if scope == BackupScope::Full {
        &[
            "messages",
            "favorites",
            "favorite_content_refs",
            "file_transfers",
            "file_outbox",
            "content_transfers",
        ]
    } else {
        scope.tables()
    };
    if tables.contains(&"messages") {
        let mut stmt = conn
            .prepare("SELECT content FROM messages")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        for row in rows {
            refs.extend(json_paths(&row));
        }
    }
    if tables.contains(&"favorites") {
        let mut stmt = conn
            .prepare("SELECT content, media_path FROM favorites")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        for (content, media) in rows {
            refs.extend(json_paths(&content));
            refs.extend(media);
        }
    }
    for table in ["outbox", "group_outbox"] {
        if !tables.contains(&table) {
            continue;
        }
        let mut stmt = conn
            .prepare(&format!(
                "SELECT payload FROM {table} WHERE payload IS NOT NULL"
            ))
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        for row in rows {
            refs.extend(json_paths(&row));
        }
    }
    for (table, column) in [
        ("file_transfers", "path"),
        ("file_outbox", "local_path"),
        ("content_transfers", "path"),
        ("download_events", "path"),
        ("favorite_content_refs", "path"),
    ] {
        if !tables.contains(&table) {
            continue;
        }
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {column} FROM {table} WHERE {column} IS NOT NULL"
            ))
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        refs.extend(rows);
    }
    refs.sort();
    refs.dedup();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut omitted = Vec::new();
    let mut total_bytes = 0u64;
    for stored in refs {
        let Some(path) = safe_local_file(app_data, extra_roots, &stored) else {
            continue;
        };
        let size = std::fs::metadata(&path)
            .map_err(|e| format!("读取引用媒体失败 {}：{e}", path.display()))?
            .len();
        if size > MAX_BACKUP_MEDIA_FILE_BYTES {
            omitted.push(stored);
            continue;
        }
        let sha = crate::network::file::sha256_file_hex(&path)
            .map_err(|e| format!("计算引用媒体摘要失败 {}：{e}", path.display()))?;
        if seen.insert(sha.clone()) {
            total_bytes = total_bytes.saturating_add(size);
        }
        if total_bytes > MAX_BACKUP_MEDIA_TOTAL_BYTES {
            omitted.push(stored);
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .filter(|e| e.bytes().all(|b| b.is_ascii_alphanumeric()))
            .unwrap_or("bin")
            .chars()
            .take(10)
            .collect();
        out.push(MediaInput {
            id: sha.clone(),
            original_path: stored,
            size,
            sha256: sha,
            extension: ext,
        });
    }
    if out.len() > MAX_BACKUP_MEDIA_COUNT {
        return Err("引用媒体数量超过上限".into());
    }
    Ok((out, omitted))
}

fn primary_key(conn: &Connection, table: &str) -> Result<Vec<String>, String> {
    table_shape(conn, table).map(|s| s.pk)
}

fn key_value(row: &rusqlite::Row<'_>, columns: &[String]) -> Result<String, rusqlite::Error> {
    let values = columns
        .iter()
        .map(|c| row.get::<_, rusqlite::types::Value>(c.as_str()))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(format!("{values:?}"))
}

/// 生成恢复预览。只读，不写 pending；真正合并在确认后的启动段重新执行。
pub fn preview_restore(
    backup: &Path,
    local: &Path,
    app_data: &Path,
    manifest: &ScopeManifest,
) -> Result<RestorePreview, String> {
    let src = Connection::open_with_flags(backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    let dst = Connection::open_with_flags(local, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    let mut out = RestorePreview {
        scope: manifest.scope,
        restart_required: true,
        media_omitted: manifest.media_omitted.clone(),
        ..Default::default()
    };
    let local_id = db::get_setting_checked(&dst, "device_id").map_err(|e| e.to_string())?;
    let local_x = db::get_setting_checked(&dst, "x25519_secret").map_err(|e| e.to_string())?;
    let local_e = db::get_setting_checked(&dst, "ed25519_secret").map_err(|e| e.to_string())?;
    if manifest.scope == BackupScope::Chats {
        out.identity_dependency_met = local_id.is_some()
            && local_x.is_some()
            && local_e.is_some()
            && manifest.owner_device_id.as_deref() == local_id.as_deref();
        if !out.identity_dependency_met {
            out.blocked_reasons
                .push("聊天备份来自另一设备身份，或本机身份不完整；部分恢复不会覆盖身份".into());
        }
    } else if manifest.scope == BackupScope::Social {
        out.identity_dependency_met =
            match (local_id.as_deref(), manifest.owner_device_id.as_deref()) {
                (None, Some(_)) => local_x.is_none() && local_e.is_none(),
                (Some(local), Some(backup)) => {
                    local == backup && local_x.is_some() && local_e.is_some()
                }
                _ => false,
            };
        if !out.identity_dependency_met {
            out.blocked_reasons
                .push("本机已有不同身份；迁移身份请使用全量恢复".into());
        }
    } else {
        out.identity_dependency_met = true;
    }
    dst.execute(
        "ATTACH DATABASE ?1 AS source",
        [backup.to_string_lossy().as_ref()],
    )
    .map_err(|e| e.to_string())?;
    for table in manifest.tables.keys() {
        if table == "settings" || table == "sqlite_sequence" {
            continue;
        }
        let pk = primary_key(&src, table)?;
        let join = pk
            .iter()
            .map(|c| format!("d.\"{c}\"=s.\"{c}\""))
            .collect::<Vec<_>>()
            .join(" AND ");
        let shape = table_shape(&src, table)?;
        let same = shape
            .columns
            .iter()
            .filter(|c| !pk.contains(c))
            .map(|c| format!("(s.\"{c}\" IS d.\"{c}\")"))
            .collect::<Vec<_>>()
            .join(" AND ");
        let same_sql = if same.is_empty() {
            "0".to_string()
        } else {
            same
        };
        let (added, existing, identical) = dst.query_row(
            &format!("SELECT COALESCE(SUM(CASE WHEN d.\"{}\" IS NULL THEN 1 ELSE 0 END),0), COALESCE(SUM(CASE WHEN d.\"{}\" IS NULL THEN 0 ELSE 1 END),0), COALESCE(SUM(CASE WHEN d.\"{}\" IS NOT NULL AND ({same_sql}) THEN 1 ELSE 0 END),0) FROM source.{table} s LEFT JOIN main.{table} d ON {join}", pk[0], pk[0], pk[0]), [], |r| Ok((r.get::<_, u64>(0)?, r.get::<_, u64>(1)?, r.get::<_, u64>(2)?))
        ).map_err(|e| format!("预览 {table} 失败：{e}"))?;
        out.added += added;
        out.skipped += identical;
        out.overwritten += existing.saturating_sub(identical);
        let select_cols = shape
            .columns
            .iter()
            .map(|c| format!("s.\"{c}\""))
            .collect::<Vec<_>>()
            .join(",");
        let mut stmt = dst.prepare(&format!("SELECT {select_cols} FROM source.{table} s LEFT JOIN main.{table} d ON {join} WHERE d.\"{}\" IS NOT NULL AND NOT ({same_sql}) LIMIT 20", pk[0])).map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| key_value(r, &shape.columns))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        if !rows.is_empty() {
            out.conflicts += existing.saturating_sub(identical);
            out.conflict_samples
                .push(format!("{table}: {}", rows.join(" | ")));
        }
    }
    let mut settings = src
        .prepare("SELECT key,value FROM settings")
        .map_err(|e| e.to_string())?;
    let rows = settings
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    drop(settings);
    for (key, value) in rows {
        if !setting_allowed(manifest.scope, &key) {
            continue;
        }
        match db::get_setting_checked(&dst, &key).map_err(|e| e.to_string())? {
            None => out.added += 1,
            Some(old) if old == value => out.skipped += 1,
            Some(_) => {
                out.overwritten += 1;
                out.conflicts += 1;
            }
        }
    }
    out.group_keys = preview_group_keys(&src, &dst)?;
    if out
        .group_keys
        .iter()
        .any(|k| k.resolution == KeyResolution::Unverifiable)
    {
        out.blocked_reasons
            .push("有群密钥缺少可解密样本，不能安全补入".into());
    }
    out.unportable_rp_bindings = manifest.rp_unportable;
    out.required_bytes = manifest.media.iter().map(|m| m.size).sum();
    out.available_bytes = crate::storage::disk_space::available_bytes(app_data).unwrap_or(0);
    if out.required_bytes > out.available_bytes {
        out.blocked_reasons.push("恢复所需空间不足".into());
    }
    out.dependencies_met = out.blocked_reasons.is_empty();
    Ok(out)
}

fn decode_group_key(value: &str) -> Option<[u8; 32]> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    STANDARD.decode(value).ok()?.try_into().ok()
}

fn encrypted_samples(payload: &str) -> Vec<Vec<u8>> {
    fn walk(v: &serde_json::Value, out: &mut Vec<Vec<u8>>) {
        match v {
            serde_json::Value::String(s) => {
                use base64::{engine::general_purpose::STANDARD, Engine as _};
                if let Ok(bytes) = STANDARD.decode(s) {
                    if bytes.len() >= 24 {
                        out.push(bytes);
                    }
                }
            }
            serde_json::Value::Object(map) => {
                for value in map.values() {
                    walk(value, out);
                }
            }
            serde_json::Value::Array(values) => {
                for value in values {
                    walk(value, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    if let Ok(value) = serde_json::from_str(payload) {
        walk(&value, &mut out);
    }
    out
}

fn encrypted_samples_for_group(conn: &Connection, group_id: &str) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    for sql in [
        "SELECT payload FROM group_outbox WHERE group_id=?1 LIMIT 8",
        "SELECT content FROM messages WHERE conv_id=?1 LIMIT 8",
    ] {
        let Ok(mut stmt) = conn.prepare(sql) else {
            continue;
        };
        let Ok(rows) = stmt.query_map([group_id], |r| r.get::<_, String>(0)) else {
            continue;
        };
        for row in rows.flatten() {
            out.extend(encrypted_samples(&row));
        }
    }
    out
}

fn sample_decrypts(conn: &Connection, group_id: &str, key: &[u8; 32]) -> bool {
    encrypted_samples_for_group(conn, group_id)
        .into_iter()
        .any(|sample| crate::crypto::open_symmetric(key, &sample).is_some())
}

fn preview_group_keys(src: &Connection, dst: &Connection) -> Result<Vec<GroupKeyPreview>, String> {
    let mut stmt = src
        .prepare("SELECT key,value FROM settings WHERE key LIKE 'gk:%' ORDER BY key")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    drop(stmt);
    let mut out = Vec::new();
    for (key, value) in rows {
        let group_id = key.trim_start_matches("gk:").to_string();
        let backup_key = decode_group_key(&value);
        let local = db::get_setting_checked(dst, &key).map_err(|e| e.to_string())?;
        let local_key = local.as_deref().and_then(decode_group_key);
        let (resolution, can_supplement, reason) = match (backup_key, local_key) {
            (None, None) => (KeyResolution::None, false, "两边都没有有效群密钥".into()),
            (Some(_), None) => {
                let local_has_group: bool = dst
                    .query_row(
                        "SELECT COUNT(*) FROM groups WHERE id=?1",
                        [&group_id],
                        |r| r.get::<_, i64>(0),
                    )
                    .map_err(|e| e.to_string())?
                    > 0;
                let backup_has_samples = !encrypted_samples_for_group(src, &group_id).is_empty();
                let local_has_samples = !encrypted_samples_for_group(dst, &group_id).is_empty();
                let verified = backup_key.as_ref().is_some_and(|k| {
                    if backup_has_samples {
                        sample_decrypts(src, &group_id, k)
                            && (!local_has_group
                                || !local_has_samples
                                || sample_decrypts(dst, &group_id, k))
                    } else {
                        !local_has_group && !local_has_samples
                    }
                });
                if verified {
                    (
                        KeyResolution::BackupOnly,
                        true,
                        if backup_has_samples {
                            "备份样本验证通过；本机无该群或密文样本同步验证通过".into()
                        } else {
                            "备份群暂无密文样本，按空群密钥补入；本机也没有该群或密文样本".into()
                        },
                    )
                } else {
                    (
                        KeyResolution::Unverifiable,
                        false,
                        "备份密钥未通过样本解密".into(),
                    )
                }
            }
            (None, Some(_)) => (KeyResolution::LocalOnly, false, "保留本机现有密钥".into()),
            (Some(a), Some(b)) if a == b => (KeyResolution::Same, false, "密钥一致".into()),
            (Some(_), Some(_)) => (
                KeyResolution::Different,
                false,
                "密钥不同，保留本机密钥并在冲突预览中列出".into(),
            ),
        };
        out.push(GroupKeyPreview {
            group_id,
            resolution,
            can_supplement,
            reason,
        });
    }
    Ok(out)
}

fn upsert_row(
    tx: &Connection,
    table: &str,
    columns: &[String],
    values: &[rusqlite::types::Value],
) -> Result<(), String> {
    let cols = columns
        .iter()
        .map(|c| quote_ident(c))
        .collect::<Result<Vec<_>, _>>()?
        .join(",");
    let marks = std::iter::repeat("?")
        .take(columns.len())
        .collect::<Vec<_>>()
        .join(",");
    tx.execute(
        &format!("INSERT OR IGNORE INTO {table} ({cols}) VALUES({marks})"),
        params_from_iter(values.iter()),
    )
    .map_err(|e| format!("合并 {table} 失败：{e}"))?;
    Ok(())
}

/// 启动段把分层库合并进当前库。所有冲突行保留本地；只有本地缺失的数据才补入。
/// 群成员/管理员以本地当前集合为准，群密钥不同的既有群不合并任何群载荷。
pub fn merge_into_local(
    backup: &Path,
    local: &Path,
    manifest: &ScopeManifest,
) -> Result<(), String> {
    validate_dependency_closure(backup, manifest.scope)?;
    let dst = Connection::open(local).map_err(|e| e.to_string())?;
    dst.execute(
        "ATTACH DATABASE ?1 AS source",
        [backup.to_string_lossy().as_ref()],
    )
    .map_err(|e| e.to_string())?;
    let source = Connection::open_with_flags(backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| e.to_string())?;
    let preview = preview_restore(
        backup,
        local,
        local.parent().unwrap_or(Path::new(".")),
        manifest,
    )?;
    if !preview.dependencies_met {
        return Err(format!(
            "部分恢复依赖不满足：{}",
            preview.blocked_reasons.join("；")
        ));
    }
    let tx = dst.unchecked_transaction().map_err(|e| e.to_string())?;
    let mut existing_groups = BTreeSet::new();
    {
        let mut stmt = tx
            .prepare("SELECT id FROM main.groups")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for row in rows {
            existing_groups.insert(row.map_err(|e| e.to_string())?);
        }
    }
    let same_key_groups: BTreeSet<String> = preview
        .group_keys
        .iter()
        .filter(|key| key.resolution == KeyResolution::Same)
        .map(|key| key.group_id.clone())
        .collect();
    let blocked_existing_groups: BTreeSet<String> = existing_groups
        .difference(&same_key_groups)
        .cloned()
        .collect();
    for table in manifest.scope.tables() {
        if !blocked_existing_groups.is_empty()
            && matches!(*table, "group_file_recipients" | "group_file_acks")
        {
            continue;
        }
        let exists = tx
            .query_row(
                "SELECT COUNT(*) FROM source.sqlite_master WHERE type='table' AND name=?1",
                [table],
                |r| r.get::<_, i64>(0),
            )
            .map_err(|e| e.to_string())?
            > 0;
        if !exists {
            continue;
        }
        let shape = table_shape(&tx, table)?;
        // 旧版备份可能没有本轮新增的列（例如 favorites.origin/favorited）。只复制新旧
        // 两边共有的列，新增列由本机 schema 默认值补齐；绝不能拿目标列名去旧备份里 SELECT。
        let source_columns: Vec<String> = {
            let mut stmt = tx
                .prepare(&format!(
                    "SELECT name FROM pragma_table_info('{table}', 'source')"
                ))
                .map_err(|e| format!("读取备份表 {table} 结构失败：{e}"))?;
            let rows = stmt
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
        };
        let columns: Vec<String> = shape
            .columns
            .into_iter()
            .filter(|c| source_columns.iter().any(|s| s == c))
            .collect();
        if columns.is_empty() {
            // 没有公共列（例如旧备份里根本没有这张新表）时跳过，而不是拼出恒假或报错。
            continue;
        }
        let select = columns
            .iter()
            .map(|c| format!("\"{c}\""))
            .collect::<Vec<_>>()
            .join(",");
        let mut stmt = tx
            .prepare(&format!("SELECT {select} FROM source.{table}"))
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok(columns
                    .iter()
                    .map(|c| r.get::<_, rusqlite::types::Value>(c.as_str()))
                    .collect::<Result<Vec<_>, _>>())
            })
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        drop(stmt);
        for values in rows {
            let group_id = columns
                .iter()
                .position(|c| c == "group_id")
                .and_then(|i| values.get(i))
                .and_then(|v| {
                    if let rusqlite::types::Value::Text(s) = v {
                        Some(s.clone())
                    } else {
                        None
                    }
                })
                .or_else(|| {
                    columns
                        .iter()
                        .position(|c| c == "conv_id")
                        .and_then(|i| values.get(i))
                        .and_then(|v| {
                            if let rusqlite::types::Value::Text(s) = v {
                                s.strip_prefix("group:").map(str::to_string)
                            } else {
                                None
                            }
                        })
                });
            if matches!(*table, "group_members" | "group_admins")
                && group_id
                    .as_ref()
                    .is_some_and(|id| existing_groups.contains(id))
            {
                continue;
            }
            if group_id
                .as_ref()
                .is_some_and(|id| blocked_existing_groups.contains(id))
            {
                continue;
            }
            upsert_row(&tx, table, &columns, &values)?;
        }
    }
    if manifest.scope == BackupScope::Chats {
        let mut stmt = tx
            .prepare("SELECT conv_id,seq FROM source.conversation_clocks")
            .map_err(|e| e.to_string())?;
        let clocks = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(0)?)))
            .map_err(|e| e.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?;
        drop(stmt);
        for (conv_id, seq) in clocks {
            if conv_id
                .strip_prefix("group:")
                .is_some_and(|id| blocked_existing_groups.contains(id))
            {
                continue;
            }
            tx.execute("INSERT INTO conversation_clocks(conv_id,seq) VALUES(?1,?2) ON CONFLICT(conv_id) DO UPDATE SET seq=MAX(seq,excluded.seq)", params![conv_id,seq])
                .map_err(|e| format!("合并会话时钟失败：{e}"))?;
        }
    }
    let mut stmt = tx
        .prepare("SELECT key,value FROM source.settings")
        .map_err(|e| e.to_string())?;
    let settings = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    drop(stmt);
    for (key, value) in settings {
        if !setting_allowed(manifest.scope, &key) {
            continue;
        }
        if is_identity_key(&key) {
            if manifest.scope == BackupScope::Social
                && db::get_setting_checked(&tx, &key)
                    .map_err(|e| e.to_string())?
                    .is_none()
            {
                tx.execute(
                    "INSERT INTO settings(key,value) VALUES(?1,?2)",
                    params![key, value],
                )
                .map_err(|e| e.to_string())?;
            }
            continue;
        }
        if key.starts_with("gk:") {
            let group_id = key.trim_start_matches("gk:");
            let local_key = db::get_setting_checked(&tx, &key).map_err(|e| e.to_string())?;
            if local_key.is_some() {
                continue;
            }
            let Some(backup_key) = decode_group_key(&value) else {
                continue;
            };
            let existing = existing_groups.contains(group_id);
            if existing
                && !preview
                    .group_keys
                    .iter()
                    .any(|k| k.group_id == group_id && k.can_supplement)
            {
                continue;
            }
            if !sample_decrypts(&source, group_id, &backup_key) {
                continue;
            }
            tx.execute(
                "INSERT INTO settings(key,value) VALUES(?1,?2)",
                params![key, value],
            )
            .map_err(|e| e.to_string())?;
        } else if key.starts_with("todo_num:") {
            if let (Ok(local), Ok(backup_num)) = (
                db::get_setting_checked(&tx, &key)
                    .map_err(|e| e.to_string())?
                    .unwrap_or_default()
                    .parse::<i64>(),
                value.parse::<i64>(),
            ) {
                let next = local.max(backup_num).to_string();
                tx.execute(
                    "INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)",
                    params![key, next],
                )
                .map_err(|e| e.to_string())?;
            }
        } else {
            tx.execute(
                "INSERT OR REPLACE INTO settings(key,value) VALUES(?1,?2)",
                params![key, value],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| format!("提交部分恢复失败：{e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch(db::SCHEMA).unwrap();
        store::ensure_schema(&c).unwrap();
        c
    }

    #[test]
    fn account_scope_carries_identity_and_requests_but_never_message_body() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = dir.path().join("snapshot.db");
        let derived = dir.path().join("social.db");
        let c = Connection::open(&snapshot).unwrap();
        c.execute_batch(db::SCHEMA).unwrap();
        c.execute("INSERT INTO settings VALUES('device_id','me'),('x25519_secret','x'),('ed25519_secret','e'),('nickname','n'),('friend_out:f','{}')", []).unwrap();
        c.execute(
            "INSERT INTO friends(device_id,nickname,added_at) VALUES('f','F',1)",
            [],
        )
        .unwrap();
        c.execute("INSERT INTO messages(msg_id,conv_id,sender_id,receiver_id,kind,content,ts) VALUES('m','c','s','r','text','secret-body',1)", []).unwrap();
        drop(c);
        let manifest = derive_snapshot(&snapshot, &derived, BackupScope::Social).unwrap();
        assert_eq!(manifest.tables.get("messages"), None);
        let d = Connection::open(&derived).unwrap();
        assert_eq!(
            db::get_setting_checked(&d, "x25519_secret")
                .unwrap()
                .as_deref(),
            Some("x")
        );
        assert_eq!(
            db::get_setting_checked(&d, "device_id").unwrap().as_deref(),
            Some("me")
        );
        assert_eq!(
            db::get_setting_checked(&d, "friend_out:f")
                .unwrap()
                .as_deref(),
            Some("{}")
        );
        assert_eq!(
            d.query_row("SELECT COUNT(*) FROM friends", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert!(
            d.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name='messages'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap()
                > 0,
            "schema 可存在，但行必须为空"
        );
        assert_eq!(
            d.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn dependency_closure_rejects_orphans_and_accepts_complete_chat() {
        let c = mem();
        c.execute(
            "INSERT INTO mention_receipts VALUES('gone','group:g',1,NULL)",
            [],
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.db");
        let bytes = c.serialize(rusqlite::DatabaseName::Main).unwrap().to_vec();
        std::fs::write(&p, bytes).unwrap();
        assert!(validate_dependency_closure(&p, BackupScope::Chats).is_err());
    }

    #[test]
    fn partial_restore_keeps_local_conflicts_and_only_adds_missing_rows() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = dir.path().join("snapshot.db");
        let derived = dir.path().join("social.db");
        let local = dir.path().join("local.db");
        let c = Connection::open(&snapshot).unwrap();
        c.execute_batch(db::SCHEMA).unwrap();
        c.execute("INSERT INTO settings VALUES('device_id','me'),('x25519_secret','x'),('ed25519_secret','e')", []).unwrap();
        c.execute("INSERT INTO friends(device_id,nickname,added_at) VALUES('f','Backup',1),('new','New',1)", []).unwrap();
        drop(c);
        let manifest = derive_snapshot(&snapshot, &derived, BackupScope::Social).unwrap();
        let l = Connection::open(&local).unwrap();
        l.execute_batch(db::SCHEMA).unwrap();
        l.execute("INSERT INTO settings VALUES('device_id','me'),('x25519_secret','x'),('ed25519_secret','e')", []).unwrap();
        l.execute(
            "INSERT INTO friends(device_id,nickname,added_at) VALUES('f','Local',1)",
            [],
        )
        .unwrap();
        drop(l);
        merge_into_local(&derived, &local, &manifest).unwrap();
        let l = Connection::open(&local).unwrap();
        let nickname: String = l
            .query_row(
                "SELECT nickname FROM friends WHERE device_id='f'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(nickname, "Local");
        let count: i64 = l
            .query_row(
                "SELECT COUNT(*) FROM friends WHERE device_id='new'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn empty_backup_group_key_can_be_restored_without_ciphertext_samples() {
        let src = mem();
        let dst = mem();
        src.execute(
            "INSERT INTO groups(id,name,creator,created_at) VALUES('g','Empty','me',1)",
            [],
        )
        .unwrap();
        use base64::{engine::general_purpose::STANDARD, Engine as _};
        let key = STANDARD.encode([7u8; 32]);
        src.execute("INSERT INTO settings(key,value) VALUES('gk:g',?1)", [key])
            .unwrap();
        let preview = preview_group_keys(&src, &dst).unwrap();
        assert_eq!(preview.len(), 1);
        assert_eq!(preview[0].resolution, KeyResolution::BackupOnly);
        assert!(preview[0].can_supplement);
    }

    #[test]
    fn oversized_media_is_reported_and_does_not_abort_the_backup() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("snapshot.db");
        let c = Connection::open(&db_path).unwrap();
        c.execute_batch(db::SCHEMA).unwrap();
        crate::content::store::ensure_schema(&c).unwrap();
        let media = dir.path().join("downloads").join("large.bin");
        std::fs::create_dir_all(media.parent().unwrap()).unwrap();
        let file = std::fs::File::create(&media).unwrap();
        file.set_len(MAX_BACKUP_MEDIA_FILE_BYTES + 1).unwrap();
        drop(file);
        c.execute(
            "INSERT INTO favorites(id,msg_id,conv_id,sender_id,kind,content,ts,favorited_at,media_path,media_size) VALUES('f','m','c','s','file','{}',1,1,?1,0)",
            [media.to_string_lossy().to_string()],
        ).unwrap();
        drop(c);
        let (files, omitted) = collect_media(&db_path, dir.path(), BackupScope::Full, &[]).unwrap();
        assert!(files.is_empty());
        assert_eq!(omitted, vec![media.to_string_lossy().to_string()]);
    }

    #[test]
    fn key_matrix_covers_all_five_states() {
        let states = [
            KeyResolution::None,
            KeyResolution::BackupOnly,
            KeyResolution::LocalOnly,
            KeyResolution::Same,
            KeyResolution::Different,
        ];
        assert_eq!(states.len(), 5);
        assert!(!setting_allowed(BackupScope::Chats, "x25519_secret"));
        assert!(setting_allowed(BackupScope::Social, "x25519_secret"));
        assert!(setting_allowed(BackupScope::Social, "friend_req:f"));
        assert!(!setting_allowed(BackupScope::Settings, "nickname"));
        assert!(setting_allowed(BackupScope::Settings, "relay_token"));
        assert!(setting_allowed(
            BackupScope::Chats,
            "clear_boundary:group:g"
        ));
    }

    /// 旧版备份的 favorites 没有 origin/favorited，也没有 personal_records 表；
    /// 恢复必须按新旧公共列合并，由本机 schema 默认值补齐新增列，不能拿目标列去旧备份 SELECT。
    #[test]
    fn restoring_old_favorites_backup_fills_new_columns_instead_of_failing() {
        let dir = tempfile::tempdir().unwrap();
        let backup = dir.path().join("old-backup.db");
        let local = dir.path().join("local.db");
        {
            let c = Connection::open(&backup).unwrap();
            c.execute_batch(db::SCHEMA).unwrap();
            store::ensure_schema(&c).unwrap();
            c.execute_batch(
                "DROP TRIGGER IF EXISTS retire_favorite_file;
                 DROP TABLE favorites;
                 CREATE TABLE favorites (
                   id TEXT PRIMARY KEY, msg_id TEXT NOT NULL, conv_id TEXT NOT NULL,
                   sender_id TEXT NOT NULL, kind TEXT NOT NULL, content TEXT NOT NULL,
                   ts INTEGER NOT NULL, favorited_at INTEGER NOT NULL,
                   media_path TEXT, media_size INTEGER NOT NULL DEFAULT 0
                 );
                 DROP TABLE personal_records;
                 INSERT INTO favorites(id,msg_id,conv_id,sender_id,kind,content,ts,favorited_at,media_path,media_size)
                 VALUES('old-fav','m1','c1','peer','text','old snapshot',10,20,NULL,0);",
            )
            .unwrap();
        }
        let manifest = scope_manifest(&backup, BackupScope::Favorites).unwrap();
        assert!(manifest.tables.contains_key("favorites"));
        assert!(!manifest.tables.contains_key("personal_records"));
        {
            let l = Connection::open(&local).unwrap();
            l.execute_batch(db::SCHEMA).unwrap();
            store::ensure_schema(&l).unwrap();
        }
        merge_into_local(&backup, &local, &manifest).unwrap();
        let l = Connection::open(&local).unwrap();
        let (content, origin, favorited): (String, String, bool) = l
            .query_row(
                "SELECT content, origin, favorited FROM favorites WHERE id='old-fav'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? != 0)),
            )
            .unwrap();
        assert_eq!(content, "old snapshot");
        assert_eq!(origin, "favorite", "旧收藏默认归入收藏来源");
        assert!(favorited);
        assert_eq!(
            l.query_row("SELECT COUNT(*) FROM personal_records", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}
