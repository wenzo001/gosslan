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
    let s = state.inner();
    let (sender_id, kind, content, ts) = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_favorite_source(&dbc, &msg_id)
    }
    .ok_or_else(|| "要收藏的消息不在本机".to_string())?;

    // 幂等：已收藏过就直接返回原条目 —— 不重复复制文件（那会给磁盘留下无人引用的垃圾）。
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(existing) = db::get_favorite_by_msg(&dbc, &msg_id).map_err(|e| e.to_string())? {
            return Ok(Favorite {
                available: true,
                ..existing
            });
        }
    }

    let id = Uuid::new_v4().to_string();
    let mut final_content = content.clone();
    let mut media_path: Option<String> = None;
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
                return Err(crate::error_codes::coded(
                    crate::error_codes::FAVORITE_COPY_FAILED,
                    reject_favorite(s, "add", "copy_failed", &e),
                ));
            }
        };
        let dst_str = dst.to_string_lossy().to_string();
        final_content = db::favorite_content_with_path(&content, &dst_str);
        media_path = Some(dst_str);
    }

    let row = Favorite {
        id: id.clone(),
        msg_id: msg_id.clone(),
        conv_id,
        sender_id,
        kind,
        content: final_content,
        ts,
        favorited_at: db::now_ms(),
        media_path: media_path.clone(),
        media_size,
        available: true,
    };
    let inserted = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::insert_favorite(&dbc, &row).map_err(|e| e.to_string())?
    };
    if !inserted {
        // 竞态：两次收藏请求交错，另一条先落库。把这次多复制出来的副本删掉再返回已有条目，
        // 否则那份拷贝永远不会有人引用（收藏删的是另一条的 media_path）。
        if let Some(p) = media_path {
            let _ = std::fs::remove_file(p);
        }
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let existing = db::get_favorite_by_msg(&dbc, &msg_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "收藏写入失败".to_string())?;
        return Ok(Favorite {
            available: true,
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
    // 删一行 + 删文件 + 两次 canonicalize（都是磁盘活）⇒ 进阻塞池（审计 R-18）。
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let removed = {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            db::delete_favorite(&dbc, &id).map_err(|e| e.to_string())?
        };
        let Some(fav) = removed else {
            return Ok(()); // 已经不在收藏里了：幂等返回，不报错
        };
        if let Some(path) = fav.media_path {
            let p = std::path::Path::new(&path);
            // 只删收藏目录内的文件：同一套边界判断，防止脏行把删除操作引到库外
            let under_favorites = std::fs::canonicalize(&s.favorites_dir)
                .ok()
                .zip(std::fs::canonicalize(p).ok())
                .map(|(dir, f)| f.starts_with(dir))
                .unwrap_or(false);
            if under_favorites {
                if let Err(e) = std::fs::remove_file(p) {
                    s.logger
                        .warn("favorite", format!("删除收藏副本失败 {path}: {e}"));
                }
            } else {
                s.logger
                    .warn("favorite", format!("跳过越权路径的副本删除：{path}"));
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("收藏删除被线程池中断: {e}"))?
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
        Sourced(std::path::PathBuf, String),
    }
    let located = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        match crate::content::store::find_local_path(&dbc, &cid) {
            Some(p) => Located::Local(std::path::PathBuf::from(p)),
            None => match crate::content::store::find_source(&dbc, &cid) {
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
            },
        }
    };
    let file = match located {
        Located::Local(p) => p,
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
    let fs_errors: Vec<String> = tokio::task::spawn_blocking(move || {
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
