// 职责边界：
// - 收藏 CRUD（add/remove/list_favorite）
// - 收藏项的 media path 解析与复制重命名
// - 消息删除命令（delete_messages，收藏相关）
// - 聊天历史导出（export_chat_text）
// ---------------- 收藏 ----------------

/// 校验并解析一条收藏的**媒体副本**路径。
///
/// 安全边界比原消息更严（对照 [`resolve_media_path`]）：收藏副本只允许落在收藏目录内，
/// **没有"本机发出的消息"那种豁免** —— 副本是我们自己复制进去的，路径必须是我们给的。
/// 库里若被塞进 `/etc/passwd` 这类路径，这里必须拒绝，否则就成了任意文件读取。
fn resolve_favorite_media_path(s: &AppState, favorite_id: &str) -> MediaPath {
    let stored = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_favorite(&dbc, favorite_id)
    };
    let Ok(Some(fav)) = stored else {
        return MediaPath::Unknown("收藏不存在".to_string());
    };
    let Some(path) = fav.media_path else {
        return MediaPath::Unknown("这条收藏没有本地副本".to_string());
    };
    let Ok(file) = std::fs::canonicalize(&path) else {
        // 副本被人手删了（收藏目录不在存储清理范围内，走到这里只有这一种可能）。
        return MediaPath::Gone;
    };
    let under_favorites = std::fs::canonicalize(&s.favorites_dir)
        .map(|dir| file.starts_with(dir))
        .unwrap_or(false);
    if !under_favorites {
        return MediaPath::Unknown("路径越权".to_string());
    }
    match std::fs::metadata(&file) {
        Ok(meta) if meta.is_file() => MediaPath::Present(Box::new(file)),
        Ok(_) => MediaPath::Unknown("非普通文件".to_string()),
        Err(_) => MediaPath::Gone,
    }
}

/// 副本文件名：`{收藏 id}.{安全扩展名}`。
///
/// 只用 id 做文件名（不用原名）：原名可能带路径分隔符、超长、重名或非 ASCII，
/// 拿它拼路径是自找麻烦；界面上显示的名字从 `content.name` 来，与文件名无关。
/// 扩展名保留是为了「用系统里的其它程序打开」时还能认出文件类型。
fn favorite_copy_name(id: &str, content: &str, src: &std::path::Path) -> String {
    let ext_of = |p: &str| {
        std::path::Path::new(p)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_string())
    };
    let from_name = serde_json::from_str::<serde_json::Value>(content)
        .ok()
        .and_then(|v| {
            v.get("name")
                .and_then(|n| n.as_str())
                .map(|n| n.to_string())
        })
        .and_then(|n| ext_of(&n));
    let ext = ext_of(&src.to_string_lossy())
        .or(from_name)
        .unwrap_or_default();
    // 只留 ASCII 字母数字并限长：扩展名会被拼进文件名，不能带 `.`/`/` 之类
    let safe: String = ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(10)
        .collect();
    if safe.is_empty() {
        id.to_string()
    } else {
        format!("{id}.{safe}")
    }
}

/// 列出全部收藏（新的在前）。
///
/// `available` 在这里 stat 一次副本填好：前端据此把"副本不在了"渲染成「已清理」占位，
/// 而不是让用户点开才发现打不开。纯文本/代码没有副本，按"可用"处理（它没有可丢的东西）。
/// 收藏 / 预览 / 清数据这几格的**失败与拒绝**要留痕：界面只拿到一句中文（或一个错误对象），
/// 事后问「这张图为什么打不开 / 这次收藏为什么没成」时，日志里得有一行能按码筛的。
///
/// 一个码 + `action` / `reason` 字段（多种原因是同一个动作，不是多件事），与
/// `GROUP_ACTION_REJECTED` 同一口径。**纯输入校验**（批量超上限、导出路径为空）不在此列：
/// 那是用户当场看得懂的反馈。
fn reject_favorite(s: &Arc<AppState>, action: &str, reason: &str, msg: &str) -> String {
    s.logger.warn(
        "favorites",
        format!("code=FAVORITE_REJECTED action={action} reason={reason}"),
    );
    msg.to_string()
}

#[tauri::command(async)]
pub async fn list_favorites(state: State<'_, Arc<AppState>>) -> Result<Vec<Favorite>, String> {
    let s = state.inner().clone();
    // 历史补录放到后台分批跑：大库打开收藏页时不能把整段检索 + 复制 + stat 串行压在首屏。
    // 新产生的自聊消息在写入点同步登记；这里只补旧数据，失败项留待下次重试。
    schedule_self_record_import(&s);
    // 一次全表读 + **每行一次 stat**：收藏多起来时这段是纯磁盘活，留在 worker 上会饿死别的命令。
    tokio::task::spawn_blocking(move || -> Result<Vec<Favorite>, String> {
        let mut rows = {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            db::list_favorites(&dbc).map_err(|e| e.to_string())?
        };
        for f in &mut rows {
            f.available = match f.media_path.as_deref() {
                Some(p) => std::path::Path::new(p).is_file(),
                None => true,
            };
        }
        Ok(rows)
    })
    .await
    .map_err(|e| format!("收藏列表读取被线程池中断: {e}"))?
}

// ---------------- 个人记录分页 / 全范围搜索（P1-08） ----------------
//
// 旧 `list_favorites` 保持原契约（全量 + 每行 stat），供未迁移调用点与旧测试使用；
// 个人记录面板与全局搜索改走 `list_favorites_page`：
//   · 排序键、分类、类型、搜索全部在 SQL 里完成（见 db::list_favorites_page），
//     前端只拿当前页，不再全量拉取/排序/筛选；
//   · 只对**当前页**的行做 media_path 的 stat（`available`），1000/10000 条时首屏磁盘 IO 恒定；
//   · 附件字节仍按需走 `read_favorite_preview`，列表不读字节；
//   · 返回 `nextCursor` / `hasMore` / `total` / `manualCount`，供游标翻页与人工收藏额度。

const FAVORITE_PAGE_DEFAULT_LIMIT: i64 = 50;
const FAVORITE_PAGE_MAX_LIMIT: i64 = 200;

/// 随分页结果返回的编辑稿（camelCase 与前端 `FavoriteEdit` 一致）。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FavoritePageEdit {
    pub title: String,
    pub body: String,
    pub revision: i64,
    pub edited_at: i64,
}

/// 一条个人记录：`Favorite` 的字段平铺 + 可选 `edit`（与前端 `FavoriteEntry` 同形）。
#[derive(Serialize)]
pub struct FavoritePageItem {
    #[serde(flatten)]
    pub favorite: Favorite,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit: Option<FavoritePageEdit>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FavoritePageResponse {
    pub items: Vec<FavoritePageItem>,
    /// 下一页的 keyset 游标（`hasMore=false` 时为 null）。
    pub next_cursor: Option<db::FavoritePageCursor>,
    pub has_more: bool,
    /// 当前分类/类型/搜索条件下的总条数。
    pub total: i64,
    /// 聊天收藏总数（不含自聊自动收录与笔记），用于人工收藏额度。
    pub manual_count: i64,
}

/// 把 DB 行转成响应项：**只在这里**对单行做 stat（仅当前页）。
fn favorite_page_item(row: db::FavoritePageRow) -> FavoritePageItem {
    let mut favorite = row.favorite;
    favorite.available = favorite_available(&favorite);
    FavoritePageItem {
        favorite,
        edit: row.edit.map(|e| FavoritePageEdit {
            title: e.title,
            body: e.body,
            revision: e.revision,
            edited_at: e.edited_at,
        }),
    }
}

/// 个人记录分页 + 全范围搜索。
///
/// `keyword` 命中 `favorites.content`、`personal_records.title/body`、文件展示名；
/// `origin` = all/favorites/notes/self，`kind` = all/text/image/file/card，与前端分类一致。
/// 翻页只传上一页返回的 `cursor`（`{ sortTs, id }`），不要用 offset。
#[tauri::command(async)]
pub async fn list_favorites_page(
    state: State<'_, Arc<AppState>>,
    keyword: Option<String>,
    origin: Option<String>,
    kind: Option<String>,
    cursor: Option<db::FavoritePageCursor>,
    limit: Option<i64>,
) -> Result<FavoritePageResponse, String> {
    let s = state.inner().clone();
    // 与旧 list_favorites 同一入口：打开个人记录时顺带排程旧自聊记录补录（原子单飞，重复调用无副作用）。
    schedule_self_record_import(&s);
    let filter = db::FavoritePageFilter {
        origin: origin.unwrap_or_else(|| "all".to_string()),
        kind: kind.unwrap_or_else(|| "all".to_string()),
        keyword: keyword.unwrap_or_default(),
        cursor,
        limit: limit
            .unwrap_or(FAVORITE_PAGE_DEFAULT_LIMIT)
            .clamp(1, FAVORITE_PAGE_MAX_LIMIT),
    };
    tokio::task::spawn_blocking(move || -> Result<FavoritePageResponse, String> {
        let page = {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            db::list_favorites_page(&dbc, &filter).map_err(|e| e.to_string())?
        };
        let next_cursor = if page.has_more {
            page.rows.last().map(|row| db::FavoritePageCursor {
                sort_ts: row.sort_ts,
                id: row.favorite.id.clone(),
            })
        } else {
            None
        };
        let items = page.rows.into_iter().map(favorite_page_item).collect();
        Ok(FavoritePageResponse {
            items,
            next_cursor,
            has_more: page.has_more,
            total: page.total,
            manual_count: page.manual_count,
        })
    })
    .await
    .map_err(|e| format!("收藏分页读取被线程池中断: {e}"))?
}

/// 按记录 id 单条读取（含编辑稿与可用性）。深链目标不在已加载页里时按需取回；
/// 明确不存在返回 null（调用方才能区分“没有这条”与“读取失败”）。
#[tauri::command(async)]
pub async fn get_favorite_record(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<Option<FavoritePageItem>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<Option<FavoritePageItem>, String> {
        let row = {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            db::get_favorite_with_edit(&dbc, &id).map_err(|e| e.to_string())?
        };
        Ok(row.map(favorite_page_item))
    })
    .await
    .map_err(|e| format!("收藏记录读取被线程池中断: {e}"))?
}

/// 收藏一条消息（幂等：同一条消息重复收藏不会产生第二条）。
///
/// 图片/文件会把源文件**复制**到收藏目录，并把副本路径改写进 `content.path`
/// —— 前端整套渲染/打开/另存都只认 `content.path`，改写这一处就让收藏零改动复用它们。
/// 副本是"独立存储"的物理保证：之后删除会话、清理缓存都不再影响这条收藏。
#[tauri::command(async)]
pub async fn add_favorite(
    state: State<'_, Arc<AppState>>,
    msg_id: String,
    conv_id: String,
) -> Result<Favorite, String> {
    add_favorite_impl(state.inner(), msg_id, conv_id, false).await
}

/// 自聊文件落库后自动登记到个人记录（不进「收藏」分类）。
pub(crate) async fn archive_self_favorite(
    s: &Arc<AppState>,
    msg_id: &str,
) -> Result<Favorite, String> {
    add_favorite_impl(s, msg_id.to_string(), s.device_id.clone(), true).await
}

fn favorite_available(f: &Favorite) -> bool {
    f.media_path
        .as_deref()
        .map_or(true, |p| std::path::Path::new(p).is_file())
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.chars().all(|c| c.is_ascii_hexdigit())
}

fn collect_content_cids(value: &serde_json::Value, out: &mut std::collections::BTreeSet<String>) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, v) in map {
                if matches!(key.as_str(), "sha256" | "cid") {
                    if let Some(s) = v.as_str() {
                        if is_sha256_hex(s) {
                            out.insert(s.to_ascii_lowercase());
                        }
                    }
                }
                collect_content_cids(v, out);
            }
        }
        serde_json::Value::Array(items) => {
            for item in items {
                collect_content_cids(item, out);
            }
        }
        _ => {}
    }
}

/// 收藏正文里可能以 cid 间接引用的字节：合并转发的媒体条目、任务卡/投票/公告里的图片。
/// 这些字节不在气泡的 `content.path` 上，必须单独复制，否则原消息清理后会只剩元数据。
fn indirect_cids(kind: &str, content: &str) -> Vec<String> {
    let mut out = std::collections::BTreeSet::new();
    match kind {
        "merge" => {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(content) {
                if let Some(items) = v.get("items").and_then(|i| i.as_array()) {
                    for item in items {
                        let item_kind = item.get("kind").and_then(|k| k.as_str()).unwrap_or("");
                        let item_content = item.get("content").and_then(|c| c.as_str()).unwrap_or("");
                        if matches!(item_kind, "image" | "file" | "merge" | "todo" | "poll" | "announcement") {
                            if let Ok(inner) = serde_json::from_str::<serde_json::Value>(item_content) {
                                collect_content_cids(&inner, &mut out);
                            }
                        }
                    }
                }
            }
        }
        "todo" | "poll" | "announcement" => {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(content) {
                collect_content_cids(&v, &mut out);
            }
        }
        _ => {}
    }
    out.into_iter().collect()
}

fn resolve_content_cid_source(conn: &rusqlite::Connection, cid: &str) -> Option<std::path::PathBuf> {
    if let Some(p) = crate::content::store::find_local_path(conn, cid) {
        let p = std::path::PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(Some((_, _, p))) = crate::content::store::find_source(conn, cid) {
        let p = std::path::PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn cleanup_copied_paths(s: &AppState, paths: &[String]) {
    for p in paths {
        forget_managed_path(s, p);
    }
}

/// 在事务外复制间接附件；任一项缺失/损坏就失败并清掉本次已经复制的内容。
async fn copy_indirect_attachments(
    s: &Arc<AppState>,
    favorite_id: &str,
    kind: &str,
    content: &str,
) -> Result<(Vec<(String, String, i64)>, Vec<String>), String> {
    let mut refs = Vec::new();
    let mut paths: Vec<String> = Vec::new();
    for cid in indirect_cids(kind, content) {
        let src = {
            let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
            resolve_content_cid_source(&conn, &cid)
        };
        let Some(src) = src else {
            cleanup_copied_paths(s, &paths);
            return Err(crate::error_codes::coded(
                crate::error_codes::FAVORITE_COPY_FAILED,
                reject_favorite(
                    s,
                    "add",
                    "attachment_incomplete",
                    "收藏所需附件尚未完整保存，已取消收藏以免留下不完整记录；请待附件下载完成后重试",
                ),
            ));
        };
        let ext = src
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| {
                e.chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .take(8)
                    .collect::<String>()
                    .to_ascii_lowercase()
            })
            .filter(|e| !e.is_empty());
        let name = match ext {
            Some(ext) => format!("{favorite_id}-att-{}.{ext}", Uuid::new_v4()),
            None => format!("{favorite_id}-att-{}", Uuid::new_v4()),
        };
        let dst = s.favorites_dir.join(name);
        let sp = src.clone();
        let dp = dst.clone();
        let expected = cid.clone();
        let copied = tokio::task::spawn_blocking(move || -> Result<i64, String> {
            std::fs::copy(&sp, &dp).map_err(|e| format!("复制收藏附件失败：{e}"))?;
            let actual = crate::network::file::sha256_file_hex(&dp)
                .map_err(|e| format!("校验收藏附件失败：{e}"))?;
            if !actual.eq_ignore_ascii_case(&expected) {
                let _ = std::fs::remove_file(&dp);
                return Err("收藏附件内容校验不一致".to_string());
            }
            let size = std::fs::metadata(&dp).map(|m| m.len() as i64).unwrap_or(0);
            Ok(size)
        })
        .await
        .unwrap_or_else(|e| Err(format!("收藏附件复制任务被线程池中断: {e}")));
        let size = match copied {
            Ok(size) => size,
            Err(e) => {
                cleanup_copied_paths(s, &paths);
                return Err(crate::error_codes::coded(
                    crate::error_codes::FAVORITE_COPY_FAILED,
                    reject_favorite(s, "add", "attachment_copy_failed", &e),
                ));
            }
        };
        index_managed_copy(s, &dst, size as u64).await;
        let dst_str = dst.to_string_lossy().to_string();
        paths.push(dst_str.clone());
        refs.push((cid, dst_str, size));
    }
    Ok((refs, paths))
}

async fn add_favorite_impl(
    s: &Arc<AppState>,
    msg_id: String,
    conv_id: String,
    auto_self: bool,
) -> Result<Favorite, String> {
    // 幂等：已收藏过就直接返回原条目 —— 不重复复制文件（那会给磁盘留下无人引用的垃圾）。
    // 自聊消息被用户主动收藏时，自动收录的那条仍然只有一条；只把 favorited 打开。
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = db::get_favorite_by_msg(&dbc, &msg_id).map_err(|e| e.to_string())? {
            let mut existing = existing;
            if !auto_self && existing.origin == "self" && !existing.favorited {
                let now = db::now_ms();
                dbc.execute(
                    "UPDATE favorites SET favorited=1, favorited_at=?2 WHERE id=?1 AND origin='self'",
                    rusqlite::params![existing.id, now],
                )
                .map_err(|e| e.to_string())?;
                existing.favorited = true;
                existing.favorited_at = now;
            }
            return Ok(Favorite {
                available: favorite_available(&existing),
                ..existing
            });
        }
    }

    let source = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_favorite_source(&dbc, &msg_id).map_err(|e| e.to_string())?
    }.filter(|m| m.conv_id == conv_id)
        .ok_or_else(|| "要收藏的消息不在本机".to_string())?;
    let (sender_id, kind, content, ts) = (source.sender_id, source.kind, source.content, source.ts);
    let is_self = sender_id == s.device_id && conv_id == s.device_id;
    let id = Uuid::new_v4().to_string();
    let mut final_content = content.clone();
    let mut media_path: Option<String> = None;
    let mut extra_paths: Vec<String> = Vec::new();
    let mut media_size: i64 = 0;

    if kind == "image" || kind == "file" {
        let src = match resolve_media_path(s, &msg_id) {
            MediaPath::Present(p) => *p,
            MediaPath::Gone => {
                return Err(crate::error_codes::coded(
                    crate::error_codes::FAVORITE_SOURCE_GONE,
                    reject_favorite(
                        s,
                        "add",
                        "source_gone",
                        "文件已不在本机（可能已被「存储清理」删除），无法收藏",
                    ),
                ))
            }
            MediaPath::Unknown(e) => return Err(e),
        };
        let dst = s
            .favorites_dir
            .join(favorite_copy_name(&id, &content, &src));
        // ⚠️ INV-P34：同步 fn 挂 `#[tauri::command(async)]` **不是**离开运行时（宏把函数体塞进
        // `async_runtime::spawn` 的 future ⇒ tokio worker，依据见 `copy_file` 那格同一条注释）。
        // 这里拷的是消息里那份**原文件**、没有体积上限 ⇒ 收藏 600 MB 就把一个 worker 按在磁盘
        // 复制上数秒。只换执行线程：状态机、错误文案、返回类型一字未改。
        let copied = {
            let sp = src.clone();
            let dp = dst.clone();
            tokio::task::spawn_blocking(move || {
                std::fs::copy(&sp, &dp).map_err(|e| format!("复制到收藏目录失败：{e}"))?;
                Ok::<i64, String>(std::fs::metadata(&dp).map(|m| m.len() as i64).unwrap_or(0))
            })
            .await
            .unwrap_or_else(|e| Err(format!("收藏复制任务被线程池中断: {e}")))
        };
        media_size = match copied {
            Ok(n) => n,
            Err(e) => {
                let _ = std::fs::remove_file(&dst);
                return Err(crate::error_codes::coded(
                    crate::error_codes::FAVORITE_COPY_FAILED,
                    reject_favorite(s, "add", "copy_failed", &e),
                ));
            }
        };
        index_managed_copy(s, &dst, media_size as u64).await;
        let dst_str = dst.to_string_lossy().to_string();
        final_content = db::favorite_content_with_path(&content, &dst_str);
        media_path = Some(dst_str);
    }

    let (record_refs, indirect_paths) =
        match copy_indirect_attachments(s, &id, &kind, &content).await {
            Ok(v) => v,
            Err(e) => {
                if let Some(p) = media_path.as_deref() {
                    forget_managed_path(s, p);
                }
                return Err(e);
            }
        };
    extra_paths.extend(indirect_paths);

    let row = Favorite {
        id: id.clone(),
        msg_id: msg_id.clone(),
        conv_id: conv_id.clone(),
        sender_id: sender_id.clone(),
        kind,
        content: final_content,
        ts,
        favorited_at: if auto_self && is_self { ts } else { db::now_ms() },
        media_path: media_path.clone(),
        media_size,
        origin: if is_self { "self".to_string() } else { "favorite".to_string() },
        favorited: !auto_self,
        available: true,
    };
    let inserted = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_favorite_source(&dbc, &msg_id).and_then(|current| {
            if !current.is_some_and(|m| m.conv_id == row.conv_id && m.kind == row.kind && m.content == content) {
                return Ok(false);
            }
            db::insert_favorite_bundle(&dbc, &row, &record_refs)
        })
    };
    if !matches!(inserted, Ok(true)) {
        // 竞态：两次收藏请求交错，另一条先落库。把这次多复制出来的副本删掉再返回已有条目，
        // 否则那份拷贝永远不会有人引用（收藏删的是另一条的 media_path）。
        if let Some(p) = media_path {
            forget_managed_path(s, &p);
        }
        cleanup_copied_paths(s, &extra_paths);
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        inserted.map_err(|e| e.to_string())?;
        let existing = db::get_favorite_by_msg(&dbc, &msg_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "收藏写入失败".to_string())?;
        return Ok(Favorite {
            available: favorite_available(&existing),
            ..existing
        });
    }
    s.logger.info(
        "favorite",
        format!("已收藏消息 kind={} msg_id={msg_id}", row.kind),
    );
    Ok(row)
}

/// 取消收藏：先删记录、再删副本文件。
///
/// 顺序不能反：先删文件而删记录失败，会留下一条**打不开**的收藏（比"删了记录但文件没删掉"
/// 差得多 —— 后者只占磁盘，用户看不见）。文件删除失败只记日志，不回滚记录。
#[tauri::command(async)]
pub async fn remove_favorite(state: State<'_, Arc<AppState>>, id: String) -> Result<(), String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        delete_record_impl(&s, &id, false)?;
        Ok(())
    })
    .await
    .map_err(|e| format!("收藏删除被线程池中断: {e}"))?
}

/// 取消收藏：自聊记录只退出「收藏」分类，仍保留在「发给自己」；其它记录等同于显式删除。
#[tauri::command(async)]
pub async fn unfavorite_personal_record(
    state: State<'_, Arc<AppState>>,
    id: String,
) -> Result<(), String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || delete_record_impl(&s, &id, true))
        .await
        .map_err(|e| format!("取消收藏被线程池中断: {e}"))?
}

/// `keep_self=true` 只对自聊来源生效：清 `favorited`，不删快照与附件。
fn delete_record_impl(s: &Arc<AppState>, id: &str, keep_self: bool) -> Result<(), String> {
    let (fav, kept_as_self) = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let fav = db::get_favorite(&dbc, id).map_err(|e| e.to_string())?;
        let Some(fav) = fav else {
            return Ok(());
        };
        if keep_self && fav.origin == "self" {
            dbc.execute(
                "UPDATE favorites SET favorited=0 WHERE id=?1 AND origin='self'",
                [id],
            )
            .map_err(|e| e.to_string())?;
            (None, true)
        } else {
            let removed = db::delete_favorite(&dbc, id).map_err(|e| e.to_string())?;
            (removed, false)
        }
    };
    if kept_as_self {
        return Ok(());
    }
    let Some(fav) = fav else { return Ok(()) };
    let Some(path) = fav.media_path.as_deref() else {
        return Ok(());
    };
    // 受管副本由引用索引统一回收；先走 collect，再判断它是不是没有登记过的旧副本。
    let managed = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        dbc.query_row(
            "SELECT EXISTS(SELECT 1 FROM managed_copies WHERE path=?1)",
            [path],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(true)
    };
    collect_retired_files(s);
    if managed {
        return Ok(());
    }
    let p = std::path::Path::new(path);
    let under_favorites = std::fs::canonicalize(&s.favorites_dir)
        .ok()
        .zip(std::fs::canonicalize(p).ok())
        .map(|(dir, f)| f.starts_with(dir))
        .unwrap_or(false);
    if under_favorites {
        if let Err(e) = std::fs::remove_file(p) {
            if e.kind() != std::io::ErrorKind::NotFound {
                s.logger
                    .warn("favorite", format!("删除收藏副本失败 {path}: {e}"));
            }
        }
    } else {
        s.logger
            .warn("favorite", format!("跳过越权路径的副本删除：{path}"));
    }
    Ok(())
}

// ---------------- 自聊历史补录（后台分批、游标、失败重试） ----------------

static SELF_IMPORT_RUNNING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
const SELF_IMPORT_CURSOR_KEY: &str = "personal.self_import_cursor";
const SELF_IMPORT_FAILED_KEY: &str = "personal.self_import_failed";
const SELF_IMPORT_BATCH: i64 = 20;

fn self_import_failed(conn: &rusqlite::Connection) -> Vec<String> {
    let raw = match db::get_setting_checked(conn, SELF_IMPORT_FAILED_KEY) {
        Ok(value) => value,
        Err(_) => return Vec::new(),
    };
    raw.and_then(|value| serde_json::from_str::<Vec<String>>(&value).ok())
        .unwrap_or_default()
}

fn set_self_import_failed(conn: &rusqlite::Connection, failed: &[String]) -> rusqlite::Result<()> {
    if failed.is_empty() {
        conn.execute(
            "DELETE FROM settings WHERE key=?1",
            [SELF_IMPORT_FAILED_KEY],
        )?;
        Ok(())
    } else {
        let raw = serde_json::to_string(failed).unwrap_or_else(|_| "[]".to_string());
        db::set_setting(conn, SELF_IMPORT_FAILED_KEY, &raw)
    }
}

fn self_import_cursor(conn: &rusqlite::Connection) -> i64 {
    match db::get_setting_checked(conn, SELF_IMPORT_CURSOR_KEY) {
        Ok(Some(value)) => value.parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

/// 待补录的自聊消息：只认本机自发自收的四种可收藏内容。
fn self_import_pending_ids(
    conn: &rusqlite::Connection,
    device_id: &str,
    after_id: i64,
    through_id: i64,
    limit: i64,
) -> rusqlite::Result<Vec<(i64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT m.id, m.msg_id FROM messages m
          WHERE m.conv_id=?1 AND m.sender_id=?1 AND m.receiver_id=?1
            AND m.kind IN ('text','code','image','file')
            AND m.id>?2 AND m.id<=?3
            AND NOT EXISTS (SELECT 1 FROM favorites f WHERE f.msg_id=m.msg_id)
            AND NOT EXISTS (SELECT 1 FROM personal_records p WHERE p.msg_id=m.msg_id AND p.removed=1)
          ORDER BY m.id LIMIT ?4",
    )?;
    let rows = stmt.query_map(
        rusqlite::params![device_id, after_id, through_id, limit],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
    )?;
    rows.collect()
}

async fn retry_failed_self_records(s: &Arc<AppState>, failed: &mut Vec<String>) {
    let to_try = std::mem::take(failed);
    for id in to_try {
        match archive_self_favorite(s, &id).await {
            Ok(_) => {}
            Err(e) => {
                s.logger.warn(
                    "favorite",
                    format!("code=SELF_RECORD_IMPORT_PENDING msg_id={id} err={e}"),
                );
                failed.push(id);
            }
        }
    }
}

async fn self_record_import_loop(s: &Arc<AppState>) -> Result<(), String> {
    let (mut failed, mut cursor) = {
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        (self_import_failed(&conn), self_import_cursor(&conn))
    };
    retry_failed_self_records(s, &mut failed).await;
    loop {
        let batch = {
            let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
            self_import_pending_ids(&conn, &s.device_id, cursor, i64::MAX, SELF_IMPORT_BATCH)
                .map_err(|e| e.to_string())?
        };
        if batch.is_empty() {
            break;
        }
        for (row_id, msg_id) in &batch {
            if let Err(e) = archive_self_favorite(s, msg_id).await {
                s.logger.warn(
                    "favorite",
                    format!("code=SELF_RECORD_IMPORT_PENDING msg_id={msg_id} err={e}"),
                );
                if !failed.iter().any(|x| x == msg_id) {
                    failed.push(msg_id.clone());
                }
            }
            cursor = *row_id;
        }
        {
            let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(e) = db::set_setting(&conn, SELF_IMPORT_CURSOR_KEY, &cursor.to_string()) {
                crate::logging::log_write_failure(&s.logger, "self_import_cursor", e);
            }
            if let Err(e) = set_self_import_failed(&conn, &failed) {
                crate::logging::log_write_failure(&s.logger, "self_import_failed", e);
            }
        }
        tokio::task::yield_now().await;
        let _ = s.app.emit("personal-records-changed", &serde_json::json!({}));
    }
    backfill_legacy_favorite_attachments(s).await;
    Ok(())
}

/// 旧版本收藏的合并转发/任务卡图片只引用了内容台账，没有独立副本。打开个人记录时
/// 后台为它们补复制并补登记；补不齐（原附件已丢失）时保留现状并留痕，不抢删内容台账。
async fn backfill_legacy_favorite_attachments(s: &Arc<AppState>) {
    let rows: Vec<(String, String, String)> = {
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut stmt) = conn.prepare(
            "SELECT f.id, f.kind, f.content FROM favorites f
              WHERE f.kind IN ('merge','todo','poll','announcement')
                AND NOT EXISTS (SELECT 1 FROM favorite_content_refs r WHERE r.favorite_id=f.id)
                AND (instr(f.content, 'sha256') > 0 OR instr(f.content, '\"cid\"') > 0)
              ORDER BY f.favorited_at DESC",
        ) else {
            return;
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))
        }) else {
            return;
        };
        rows.flatten().collect()
    };
    for (id, kind, content) in rows {
        if indirect_cids(&kind, &content).is_empty() {
            continue;
        }
        match copy_indirect_attachments(s, &id, &kind, &content).await {
            Ok((refs, paths)) => {
                if refs.is_empty() {
                    continue;
                }
                let stored = {
                    let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
                    db::replace_favorite_content_refs(&conn, &id, &refs)
                };
                if !matches!(stored, Ok(true)) {
                    cleanup_copied_paths(s, &paths);
                }
            }
            Err(e) => {
                s.logger.warn(
                    "favorite",
                    format!("code=FAVORITE_ATTACHMENT_BACKFILL_PENDING id={id} err={e}"),
                );
            }
        }
    }
}

pub(crate) fn schedule_self_record_import(s: &Arc<AppState>) {
    if SELF_IMPORT_RUNNING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let s = s.clone();
    tauri::async_runtime::spawn(async move {
        if let Err(e) = self_record_import_loop(&s).await {
            s.logger.warn(
                "favorite",
                format!("code=SELF_RECORD_IMPORT_FAILED err={e}"),
            );
        }
        SELF_IMPORT_RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
    });
}

/// 清空自聊前把所有范围内尚未落成个人记录的消息补录完。任何一条失败都拒绝继续删除，
/// 保证“清空自聊后只剩空壳”不会发生；已人工删除（墓碑）的除外。
pub(crate) async fn archive_self_records_before_clear(
    s: &Arc<AppState>,
    through_id: i64,
) -> Result<(), String> {
    loop {
        let batch = {
            let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
            self_import_pending_ids(&conn, &s.device_id, 0, through_id, SELF_IMPORT_BATCH)
                .map_err(|e| e.to_string())?
        };
        if batch.is_empty() {
            return verify_self_attachments_backed_up(s, through_id);
        }
        for (_, msg_id) in batch {
            archive_self_favorite(s, &msg_id).await.map_err(|e| {
                format!("SELF_RECORD_IMPORT_PENDING: 消息 {msg_id} 尚未完成个人记录保存：{e}")
            })?;
        }
        tokio::task::yield_now().await;
    }
}

/// 清空自聊前的最后一道闸：范围内的图片/文件消息必须有一条可读的收藏副本。
/// 记录被本人显式删除（墓碑）的除外；收藏副本缺失/损坏时拒绝清空，保留还能恢复的原件。
fn verify_self_attachments_backed_up(
    s: &Arc<AppState>,
    through_id: i64,
) -> Result<(), String> {
    let rows: Vec<(String, Option<String>)> = {
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = conn
            .prepare(
                "SELECT m.msg_id, f.media_path FROM messages m
                   LEFT JOIN favorites f ON f.msg_id=m.msg_id
                  WHERE m.conv_id=?1 AND m.sender_id=?1 AND m.receiver_id=?1
                    AND m.kind IN ('image','file') AND m.id<=?2
                    AND NOT EXISTS (
                          SELECT 1 FROM personal_records p
                           WHERE p.msg_id=m.msg_id AND p.removed=1
                    )",
            )
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map(rusqlite::params![s.device_id, through_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(|e| e.to_string())?
    };
    #[allow(clippy::manual_ok_err)] // 用 match 而非 `.ok();`：静默丢弃棘轮禁止语句形式 `.ok();`
    let root = match std::fs::canonicalize(&s.favorites_dir) {
        Ok(dir) => Some(dir),
        Err(_) => None,
    };
    let missing: Vec<String> = rows
        .into_iter()
        .filter_map(|(msg_id, media)| {
            let ok = media
                .as_deref()
                .and_then(|p| std::fs::canonicalize(p).ok())
                .is_some_and(|real| {
                    root.as_ref().is_some_and(|dir| real.starts_with(dir))
                        && std::fs::metadata(&real).is_ok_and(|m| m.is_file())
                });
            (!ok).then_some(msg_id)
        })
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "SELF_RECORD_ATTACHMENT_MISSING: 以下自聊附件缺少可读的个人记录副本，已拒绝清空：{}",
            missing.join(", ")
        ))
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfImportStatus {
    pub running: bool,
    pub pending: i64,
    pub failed: i64,
}

#[tauri::command(async)]
pub async fn self_record_import_status(
    state: State<'_, Arc<AppState>>,
) -> Result<SelfImportStatus, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || {
        let conn = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let pending: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM messages m
                  WHERE m.conv_id=?1 AND m.sender_id=?1 AND m.receiver_id=?1
                    AND m.kind IN ('text','code','image','file')
                    AND NOT EXISTS (SELECT 1 FROM favorites f WHERE f.msg_id=m.msg_id)
                    AND NOT EXISTS (SELECT 1 FROM personal_records p WHERE p.msg_id=m.msg_id AND p.removed=1)",
                [&s.device_id],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        let failed = self_import_failed(&conn).len() as i64;
        Ok(SelfImportStatus {
            running: SELF_IMPORT_RUNNING.load(std::sync::atomic::Ordering::SeqCst),
            pending,
            failed,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 读取收藏副本的预览字节（图片）。契约与 [`read_file_preview`] 一致：
/// 超限返回 "TOO_LARGE"，副本不在返回 "文件不存在"。
#[tauri::command]
pub async fn read_favorite_preview(
    state: State<'_, Arc<AppState>>,
    id: String,
    max_bytes: u64,
) -> Result<tauri::ipc::Response, String> {
    let s = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<tauri::ipc::Response, String> {
        let max_bytes = max_bytes.min(15 * 1024 * 1024);
        let file = match resolve_favorite_media_path(&s, &id) {
            MediaPath::Present(p) => *p,
            MediaPath::Unknown(e) => return Err(e),
            MediaPath::Gone => {
                return Err(crate::error_codes::coded(
                    crate::error_codes::FILE_NOT_FOUND,
                    reject_favorite(&s, "preview", "file_gone", "文件不存在"),
                ))
            }
        };
        let meta = std::fs::metadata(&file).map_err(|e| e.to_string())?;
        if meta.len() > max_bytes {
            return Err(reject_favorite(&s, "preview", "too_large", "TOO_LARGE"));
        }
        let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
        Ok(tauri::ipc::Response::new(bytes))
    })
    .await
    .map_err(|e| format!("预览读取任务失败：{e}"))?
}

/// 一次批量删除的条数上限。
///
/// 为什么要有：整批在**一个事务**里删（见 `db::delete_messages`），条数过大就会把
/// `db` 互斥锁握住很久，而界面上的会话列表/搜索等读命令都在等这把锁。UI 侧的多选
/// 本来也不会一次选上千条。
const MAX_DELETE_BATCH: usize = 500;

/// 本地删除若干条消息（微信语义：**只删本机**，对方那边照常保留）。返回实际删除条数。
///
/// 为什么不复用"逐条删"的接口（假设前端循环调）：删 N 条要重算 N 次会话摘要、
/// 开 N 个事务；批量接口在一个事务里按会话去重算一次就够。
#[tauri::command(async)]
pub async fn delete_messages(
    state: State<'_, Arc<AppState>>,
    msg_ids: Vec<String>,
) -> Result<usize, String> {
    let s = state.inner().clone();
    if msg_ids.len() > MAX_DELETE_BATCH {
        return Err(crate::error_codes::coded(
            crate::error_codes::FAVORITE_DELETE_BATCH_TOO_LARGE,
            format!(
                "一次最多删除 {MAX_DELETE_BATCH} 条，当前 {} 条",
                msg_ids.len()
            ),
        ));
    }
    if msg_ids.is_empty() {
        return Ok(0);
    }
    // 在途发送任务由**内存信号槽**停手：`db::delete_messages` 清的是队列与台账，
    // 打断不了已经在跑的那条发送循环（它只盯 cancel 槽）。文件名消息 -> transfer_id
    // 与 `msg_id` 同一条约定（`file-{tid}` / `gfile-{tid}`）。
    for tid in msg_ids
        .iter()
        .filter_map(|m| m.strip_prefix("file-").or_else(|| m.strip_prefix("gfile-")))
    {
        crate::network::file::signal_cancel_slots(&s, tid);
    }
    // 上限检查留在 await 侧（纯算术），真正持 db 锁的那一段进阻塞池（审计 R-18）。
    tokio::task::spawn_blocking(move || -> Result<usize, String> {
        let removed = {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            db::delete_messages(&dbc, &msg_ids).map_err(|e| e.to_string())?
        };
        collect_retired_files(&s);
        s.logger
            .info("chat", format!("本地删除消息 {removed} 条（不影响对方）"));
        Ok(removed)
    })
    .await
    .map_err(|e| format!("消息删除被线程池中断: {e}"))?
}

/**
 * 按 content store 的 cid 读取已落盘内容的字节（合并转发卡片图片 / 待办描述图片共用）。
 *
 * cid 即 sha256（content store 主键）。两条取回路径：① `find_local_path` —— 已登记的
 * 本机副本（接收到的群文件/待办图片、本机快照）；② 回落 `find_source` + 安全校验
 * （downloads 下或本机自发内容）—— 覆盖“发送侧待办图片还在用户原始路径”的场景。
 * 安全边界与 `read_file_preview`/`resolve_media_path` 同口径。
 */
#[tauri::command]
pub async fn read_content_preview(
    state: State<'_, Arc<AppState>>,
    cid: String,
    max_bytes: u64,
) -> Result<tauri::ipc::Response, String> {
    let s = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<tauri::ipc::Response, String> {
        let max_bytes = max_bytes.min(15 * 1024 * 1024);
    // db 锁内只做两个点查（find_local_path / find_source，索引查微秒级）；
    // canonicalize 是文件系统操作（网络盘/慢盘可挂任意久），绝不放在锁持有期间
    // —— 旧形状持 db 锁等 IO，还构成 db → downloads_dir 的锁序耦合（审计 2.1d）。
    enum Located {
        Local(std::path::PathBuf),
        Favorite(std::path::PathBuf),
        Sourced(std::path::PathBuf, String),
    }
    let located = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let local = crate::content::store::find_local_path(&dbc, &cid)
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_file());
        let favorite = if local.is_none() {
            db::favorite_content_paths(&dbc, &cid)
                .into_iter()
                .map(std::path::PathBuf::from)
                .find(|p| p.is_file())
        } else {
            None
        };
        if let Some(p) = local {
            Located::Local(p)
        } else if let Some(p) = favorite {
            Located::Favorite(p)
        } else {
            match crate::content::store::find_source(&dbc, &cid) {
                Ok(Some((peer, _group, p))) => Located::Sourced(std::path::PathBuf::from(p), peer),
                Ok(None) => {
                    return Err(crate::error_codes::coded(
                        crate::error_codes::FAVORITE_CONTENT_MISSING,
                        reject_favorite(&s, "content_preview", "content_missing", "内容不存在"),
                    ))
                }
                Err(e) => {
                    return Err(crate::error_codes::coded(
                        crate::error_codes::FAVORITE_STORE_READ_FAILED,
                        reject_favorite(&s, "content_preview", "store_read_failed", &e.to_string()),
                    ))
                }
            }
        }
    };
    let file = match located {
        Located::Local(p) => p,
        Located::Favorite(path) => {
            let f = std::fs::canonicalize(&path).map_err(|_| {
                crate::error_codes::coded(crate::error_codes::FILE_NOT_FOUND, "文件不存在")
            })?;
            let under_favorites = std::fs::canonicalize(&s.favorites_dir)
                .map(|dir| f.starts_with(dir))
                .unwrap_or(false);
            if !under_favorites {
                return Err(crate::error_codes::coded(
                    crate::error_codes::FAVORITE_PATH_ESCAPE,
                    reject_favorite(&s, "content_preview", "path_escape", "路径越权"),
                ));
            }
            f
        }
        Located::Sourced(path, owner) => {
            let f = std::fs::canonicalize(&path).map_err(|_| {
                crate::error_codes::coded(crate::error_codes::FILE_NOT_FOUND, "文件不存在")
            })?;
            let under_downloads = std::fs::canonicalize(
                s.downloads_dir
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_path(),
            )
            .map(|dir| f.starts_with(dir))
            .unwrap_or(false);
            // 只允许读 downloads 下的文件（接收侧），或本机自己发出的内容（发送侧
            // 待办图片是用户自选的原始路径）—— 与 resolve_media_path 同一口径。
            if !under_downloads && owner != s.device_id {
                return Err(crate::error_codes::coded(
                    crate::error_codes::FAVORITE_PATH_ESCAPE,
                    reject_favorite(&s, "content_preview", "path_escape", "路径越权"),
                ));
            }
            f
        }
    };
    let meta = std::fs::metadata(&file).map_err(|e| e.to_string())?;
    if !meta.is_file() {
        return Err(crate::error_codes::coded(
            crate::error_codes::FILE_NOT_FOUND,
            reject_favorite(&s, "content_preview", "file_gone", "文件不存在"),
        ));
    }
    if meta.len() > max_bytes {
        return Err(reject_favorite(&s, "content_preview", "too_large", "TOO_LARGE"));
    }
    let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
    Ok(tauri::ipc::Response::new(bytes))
    })
    .await
    .map_err(|e| format!("预览读取任务失败：{e}"))?
}

/// 导出全部聊天文字到用户指定文件（Markdown 单文件）。
///
/// 定位：磁盘满 / 换机时的**自救手段**——存储清理只删媒体、不动文字，但一旦库损坏
/// 或要迁机，没有导出入口就只能看着数据丢。只导出文字，媒体仅保留文件名
/// （见 `export` 模块说明：刻意不产出 HTML，避免对端消息在本机浏览器里执行）。
///
/// `utc_offset_minutes` 由前端给出（`-new Date().getTimezoneOffset()`）：Rust 侧不引入
/// 时区库（`AI_RULES §25`），跨夏令时切换的历史消息可能有 1 小时偏差，已在模块注释说明。
#[tauri::command(async)]
pub async fn export_chat_text(
    state: State<'_, Arc<AppState>>,
    destination: String,
    utc_offset_minutes: i64,
) -> Result<export::ExportSummary, String> {
    let s = state.inner().clone();
    if destination.trim().is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::FAVORITE_EXPORT_PATH_EMPTY,
            "导出路径为空",
        ));
    }

    // 整个导出（读库 + 渲染 + 写盘）放 spawn_blocking（审计 2.1e）：这是同步长活，
    // 直接跑在 tokio worker 上会把其它 IPC 的执行线程占住。
    //
    // 已知限制：读全库（collect_sections）仍在 db 锁内——单连接架构下读必须持锁，
    // 分批读需要读连接/连接池，属架构级改动；导出是低频自救操作（磁盘满/换机），
    // 收益不抵风险，故只保证不占 async worker + 渲染/写盘在锁外。
    tauri::async_runtime::spawn_blocking(move || {
        let device_name = s.nickname.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let my_id = s.device_id.clone();

        // 只把「读库」放进锁里：渲染几十万条消息 + 写盘可能耗时较长，
        // 不能让一次导出把消息落库卡住。
        let sections = {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            export::collect_sections(&dbc, &my_id)?
        };

        let messages: usize = sections.iter().map(|(_, m)| m.len()).sum();
        let conversations = sections.len();
        let generated_at = export::format_local_time(db::now_ms(), utc_offset_minutes);
        let text = export::render_markdown(&device_name, &generated_at, &sections, utc_offset_minutes);

        std::fs::write(&destination, text.as_bytes())
            .map_err(|e| format!("写入导出文件失败：{e}"))?;
        Ok(export::ExportSummary {
            conversations,
            messages,
            path: destination,
        })
    })
    .await
    .map_err(|e| format!("导出任务失败：{e}"))?
}

/// 清除所有聊天数据（保留好友、身份、设置）。
/// SQLite 删除使用 transaction，任一失败则 rollback。
/// 文件系统清理在 DB commit 成功后执行；文件删除失败不影响 DB 结果。
/// 每批删除的行数。
///
/// 为什么是 2000：要把 `db` 互斥锁的**单次持有时长**压到毫秒级。用户实测的
/// "点「清除数据」设置窗口卡死"就是长事务握锁数秒导致的 —— 期间每个读命令都要等锁，
/// 等锁的 async 任务会占住工作线程，新的 IPC 排不上队，界面看起来就是死的。
const CLEAR_BATCH_ROWS: usize = 2000;

/// 删**一批**（同步核心，便于单测）：一批一个短事务，返回删除行数。
///
/// 表名只来自本文件里的字面量列表，不存在注入面。
///
/// 形参收 `DbLock` 而不是裸 `Mutex<Connection>`：上面那句"握锁数秒"正是持锁观测要量的一位，
/// 走裸 Mutex 的话这条路上一次读数都不会有。
fn clear_one_batch(
    db: &crate::db_hold::DbLock<rusqlite::Connection>,
    table: &str,
) -> Result<u64, String> {
    let dbc = db.lock().unwrap_or_else(|e| e.into_inner());
    let tx = dbc.unchecked_transaction().map_err(|e| e.to_string())?;
    let n = tx
        .execute(
            &format!(
                "DELETE FROM {table} WHERE rowid IN (SELECT rowid FROM {table} LIMIT {CLEAR_BATCH_ROWS})"
            ),
            [],
        )
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(n as u64)
}

/// 分批清空一张表：**每批一个短事务**，批与批之间释放 `db` 锁并让出调度，
/// 让同一进程里的读命令（会话列表、设置回读…）能插进来。
///
/// ⚠️ 「批间放锁」这件事有单测盯着（`clear_is_batched_so_the_db_lock_is_held_only_briefly`）：
/// 它是"点清除数据不再卡死"的**唯一**机制，改回一个大事务会静默退化。
async fn clear_table_batched(s: &Arc<AppState>, table: &str) -> Result<u64, String> {
    let mut total: u64 = 0;
    loop {
        let deleted = clear_one_batch(&s.db, table)?; // 锁在函数返回时释放
        total += deleted;
        if deleted == 0 {
            return Ok(total);
        }
        // 让出调度：给等锁的命令一个真正拿到锁的机会
        tokio::task::yield_now().await;
    }
}

/// 清空一个目录的**内容**（保留目录本身）。整棵树的删除是按数据量的慢活，
/// 因此只许由 `clear_all_data` 在阻塞线程池里调它（INV-P34）—— 本函数本身是**同步**的。
/// `read_dir` 失败立即向上报 Err（沿用旧口径，不吞、也不继续猜后面那几个目录）；
/// 单个条目删不掉则收集成 `{tag}: 路径 (错误)` 继续走完整理。
fn clear_dir_contents(dir: &std::path::Path, tag: &str) -> Result<Vec<String>, String> {
    let mut errors: Vec<String> = Vec::new();
    if !dir.exists() {
        return Ok(errors);
    }
    for entry in std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok())
    {
        let path = entry.path();
        let result = if path.is_file() {
            std::fs::remove_file(&path)
        } else if path.is_dir() {
            std::fs::remove_dir_all(&path)
        } else {
            Ok(())
        };
        if let Err(e) = result {
            errors.push(format!("{tag}: {} ({})", path.display(), e));
        }
    }
    Ok(errors)
}


#[tauri::command]
pub async fn clear_all_data(
    state: State<'_, Arc<AppState>>,
    window: tauri::WebviewWindow,
) -> Result<(), String> {
    let s = state.inner();
    let group_boundaries: Vec<(String, i64)> = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = dbc.prepare("SELECT g.id, COALESCE(c.seq,0) FROM groups g LEFT JOIN conversation_clocks c ON c.conv_id='group:'||g.id").map_err(|e| e.to_string())?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))).map_err(|e| e.to_string())?.collect::<Result<_, _>>().map_err(|e| e.to_string())?;
        rows
    };

    // 1. SQLite 删除（**分批**，见 `clear_table_batched`）。
    //    ⚠️ 这里不再用一个横跨所有表的大事务：那会把 `db` 互斥锁握住数秒，
    //    期间所有读命令都在等锁 —— 用户实测"点「清除数据」→ 设置窗口卡死、点不动"。
    //    代价：中途失败会留下**部分删除**（"清除数据"本身是破坏性操作，可接受），
    //    换来的是界面全程可用。
    let mut cleared: u64 = 0;
    for table in [
        "history_cleanup",
        "history_cleanup_files",
        "messages",
        "mention_receipts",
        "message_render",
        "conversations",
        "outbox",
        "group_outbox",
        "file_outbox",
        "file_transfers",
        "pending_reads",
        "pending_group_reads",
        "group_reads",
        "group_files",
        "group_file_recipients",
        // 群文件的逐收件人 Ack 与群撤回账本同属群聊天数据：群都删了，留着只会是无主的残留行
        // （撤回账本还是**只增不减**的 G-Set，不清就永远跟在这台设备上）。审计 B3-F2。
        "group_file_acks",
        "group_recalled_messages",
        "pending_group_recalls",
        "group_members",
        "group_admins",
        "groups",
        // 任务标签是群任务消息的派生索引：群都清掉了，两张表留着也只是无主残留。
        "todo_task_tags",
        "todo_tag_pool",
        // 外部应用设备认证的本地授权（RP 专属密钥 + pairwise subject）绑定在本安装上：
        // 清除数据即把本机的对外授权一并清掉，不留无主残留（服务端解绑仍由 RP 账号页负责）。
        "rp_device_bindings",
        // 收藏**不在**这份清单里（用户 2026-10-31 决策：普通清理不得删收藏）。
        // 旧注释写的是"收藏也是聊天数据，点清除就是要清干净"——那条口径已被明确推翻：
        // 收藏是用户主动挑出来要留的东西，而「清除聊天数据」的确认界面里从来没有它，
        // 于是"删了但没说"（审计 A3/F-CLR-01）。要删收藏必须走独立、明确、有告知的操作。
        // 收藏条目自带 `content` 快照与 `media_path` 副本（见 `db.rs` 的 favorites 表），
        // 不依赖 `messages` 行存活 ⇒ 删消息不影响收藏可读；副本目录也照旧保留。
        // 内容台账（按 cid 的完整字节）：`find_source` 的判据是"path 非空" ⇒ 残留行会让本机
        // 在清完之后**继续对外宣称持有那个 cid**（别人来拉、我们还能当种子）。审计 review 抓到：
        // 这张表建在 `content/store.rs`，清库清单按 `db.rs` 数表时**看不见它**。
        "content_transfers",
        "download_events",
    ] {
        cleared += clear_table_batched(s, table).await?;
    }
    {
        // 普通「清除聊天数据」保留收藏/个人记录，因此受管副本也只回收已无主的部分：
        // 消息删除触发器把消息路径标为 retired；这里把找不到收藏归属的残留一并标明。
        // 之后 collect 只删 retired 且零引用的受管文件，收藏副本保持可读。
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        dbc.execute(
            "UPDATE managed_copies SET retired=1
              WHERE path NOT IN (
                  SELECT media_path FROM favorites WHERE media_path IS NOT NULL
                  UNION SELECT path FROM favorite_content_refs
              )",
            [],
        )
        .map_err(|e| e.to_string())?;
    }
    {
        // 这两条量级很小（键值 + 群时钟），一次删完即可
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        dbc.execute("DELETE FROM settings WHERE key LIKE 'gk:%'", [])
            .map_err(|e| e.to_string())?;
        // 待处理的好友申请那一批键也跟着抹（审计 A4 的另一半）：下面第 2 步会 `clear()`
        // 内存那一张，库里那些行若留着，下一次启动就被 `restore_pending_requests` 原样端回来
        // —— 用户刚点完「清除数据」，「新朋友」里却又冒出一排申请。
        db::clear_friend_requests(&dbc).map_err(|e| e.to_string())?;
        // 出站那一批同样要抹：否则"清除数据"之后重启，等待中的申请、待补发的同意、
        // 未确认的撤回又会从 `restore_pending_outbound` 回来。
        db::clear_outgoing_friend_requests(&dbc).map_err(|e| e.to_string())?;
        db::clear_pending_out_accepts(&dbc).map_err(|e| e.to_string())?;
        db::clear_withdrawn_request_tombstones(&dbc).map_err(|e| e.to_string())?;
        dbc.execute(
            "DELETE FROM conversation_clocks WHERE conv_id LIKE 'group:%'",
            [],
        )
        .map_err(|e| e.to_string())?;
        // 群删除边界必须在删群前取好的水位上写回；旧消息/迟到历史不能回灌。
        for (group_id, seq) in group_boundaries {
            db::set_clear_boundary(&dbc, &group_id, seq).map_err(|e| e.to_string())?;
        }
    }
    s.logger.info(
        "db",
        format!("清除聊天数据：共删除 {cleared} 行（分批执行，界面全程可响应）"),
    );

    // 2. Runtime state 清理：群密钥内存缓存一并清空（彻底退出群聊）。
    s.pending_requests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    s.pending_out_requests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    s.pending_out_accepts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    s.pending_out_withdrawals
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    s.pending_reads
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    s.pending_file_accept
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    s.pending_file_complete
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    s.pending_share_tree
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    // 外部应用设备认证的待确认事务一并清（#8）：上面已删 rp_device_bindings 表，内存里的
    // 待确认事务与排队批准若留着，清完数据后旧确认页仍能复活已清事务。代际 +1 让在途批准对账失败。
    crate::commands::clear_device_auth_pending(&s.device_auth_pending, &s.device_auth_generation);
    // 群文件/文件投递运行态与待发群密钥同属聊天数据运行态（不清会残留
    // 已删群的 file_key，且 pending 群密钥可能在重连时复活已删群记录）
    // STB-03 收尾：群表分片 ⇒ 逐片 clear（FileReceiver 的 Drop 关句柄，行为同旧 clear）。
    s.group_file_receivers.clear();
    s.group_file_keys
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    s.group_keys
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    s.pending_group_keys
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    s.group_file_sending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    s.file_sending
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    *s.relay.lock().unwrap_or_else(|e| e.into_inner()) = crate::file_relay::RelayManager::new();
    // 先关闭未完成接收的文件句柄，再清理 downloads 目录中的 .part 临时文件。
    // STB-03：分片表逐片清空（FileReceiver 的 Drop 关句柄，行为同旧 clear）。
    s.file_receivers.clear();

    // 3. 文件系统清理（DB commit 成功后执行）
    //    收集错误而非立即返回，避免文件清理失败伪装成"整个操作失败"。
    //    ⚠️ INV-P34：整棵树删除是**按数据量**的慢活 —— `downloads_dir` 正是 GB 级接收文件
    //    落地的地方。上面那一半库删除**刻意**分批 + 让出调度
    //    （注释里写着用户实测"点「清除数据」→ 设置窗口卡死、点不动"），这一半原先却就地做，
    //    形状与 4.39.3~4.40.5 修掉的那一族相同：本应用只有一个 tokio runtime，所有开窗命令
    //    与它同池。这里交出的只有**执行上下文**：删的还是那两个目录（同一顺序）、
    //    `read_dir` 失败仍按原口径立即向上报 Err、错误仍在末尾收成同一条 Err。
    let cache_dir = s.cache_dir.clone();
    let downloads_dir = {
        s.downloads_dir
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    };
    let state_for_fs = s.clone();
    let fs_errors: Vec<String> = tokio::task::spawn_blocking(move || {
        let _ = collect_retired_files_report(&state_for_fs);
        let mut v = clear_dir_contents(&cache_dir, "cache_dir")?;
        v.extend(clear_dir_contents(&downloads_dir, "downloads_dir")?);
        // 收藏目录**不再**在这里清（用户 2026-10-31 决策，审计 A3）：上面已经不动 `favorites`
        // 表了，再删目录就会留下"有记录、副本没了"的收藏——比原来"整族被删"更难解释。
        // 收藏目录只由收藏自己的删除路径（`remove_favorite` 等）负责。
        Ok::<Vec<String>, String>(v)
    })
    .await
    .unwrap_or_else(|e| Err(format!("清除数据的文件清理任务被线程池中断: {e}")))?;
    // 破坏性操作必须**广播**：用户实测（Mac 4.1.10）"在设置里清了缓存、目录和聊天记录，
    // 但主界面没反应" —— 因为清除只发生在设置窗口自己的 store 里，主窗口是另一个 WebView，
    // 它手里的会话列表/消息一条都没变（看起来像"没清掉"）。
    // 注意：即使有文件没删掉，**数据库记录已经清了** ⇒ 也要广播（否则界面同样显示旧数据）。

    s.notify_data_cleared(Some(window.label()));

    if fs_errors.is_empty() {
        Ok(())
    } else {
        Err(reject_favorite(
            s,
            "clear_data",
            "partial_fs_error",
            &format!("数据记录已清除，但部分缓存文件未能删除：{}", fs_errors.join("；")),
        ))
    }
}

// ---------------- 聊天历史搜索 ----------------
include!("chat_search.rs");

// ---------------- 测试 ----------------
include!("favorites_tests.rs");

#[tauri::command(async)]
pub async fn list_record_edits(state: State<'_, Arc<AppState>>) -> Result<serde_json::Value, String> {
    let state = state.inner().clone();
    tokio::task::spawn_blocking(move || {
    let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
    let mut stmt = conn.prepare("SELECT f.id,p.title,p.body,p.revision,p.edited_at FROM favorites f
        JOIN personal_records p ON f.msg_id=p.msg_id
        WHERE p.removed=0 AND (p.title<>'' OR p.body<>'' OR p.revision>1)")
        .map_err(|e| e.to_string())?;
    let mut edits = serde_json::Map::new();
    let mut rows = stmt.query([]).map_err(|e|e.to_string())?;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let id: String = row.get(0).map_err(|e|e.to_string())?;
        edits.insert(id,serde_json::json!({
            "title":row.get::<_,String>(1).map_err(|e|e.to_string())?,
            "body":row.get::<_,String>(2).map_err(|e|e.to_string())?,
            "revision":row.get::<_,i64>(3).map_err(|e|e.to_string())?,
            "editedAt":row.get::<_,i64>(4).map_err(|e|e.to_string())?
        }));
    }
    Ok(serde_json::Value::Object(edits))
    }).await.map_err(|e|e.to_string())?
}

const RECORD_TITLE_LIMIT: usize = 200;

#[tauri::command(async)]
pub async fn save_personal_record(state: State<'_, Arc<AppState>>, id: Option<String>, title: String, body: String, revision: i64) -> Result<String,String> {
    if title.chars().count()>RECORD_TITLE_LIMIT || body.len()>4_000_000 || (title.trim().is_empty() && body.trim().is_empty()) {
        return Err("INVALID_RECORD".into());
    }
    let state = state.inner().clone();
    tokio::task::spawn_blocking(move || {
    let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
    db::save_personal_record(&conn, &state.device_id, id.as_deref(), title.trim(), &body, revision)
    }).await.map_err(|e|e.to_string())?
}
