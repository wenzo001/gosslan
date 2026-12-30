// 职责边界：
// - 单聊文件传输（Offer/Chunk/Done/取消）
// - 离线投递队列（flush_pending_files）
// ---------------- 文件传输 ----------------

/// 图片 MIME → 扩展名（仅接受常见格式）。
fn image_extension(mime: &str) -> Option<&'static str> {
    match mime.to_lowercase().as_str() {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        "image/gif" => Some("gif"),
        "image/webp" => Some("webp"),
        _ => None,
    }
}

/// 纯函数：验证并解码 data URL 图片，返回 (扩展名, 解码后字节)。
/// 用于单元测试覆盖 MIME/大小/base64 等校验逻辑，不涉及文件系统。
fn decode_outgoing_image(data_url: &str) -> Result<(&'static str, Vec<u8>), String> {
    const PREFIX: &str = "data:";
    if !data_url.starts_with(PREFIX) {
        return Err(crate::error_codes::coded(
            crate::error_codes::IMAGE_DATA_URL_INVALID,
            "非法的 data URL",
        ));
    }
    let rest = &data_url[PREFIX.len()..];
    let Some((meta, encoded)) = rest.split_once(',') else {
        return Err(crate::error_codes::coded(
            crate::error_codes::IMAGE_DATA_URL_INVALID,
            "非法的 data URL",
        ));
    };
    let meta = meta.to_lowercase();
    if !meta.ends_with(";base64") {
        return Err(crate::error_codes::coded(
            crate::error_codes::IMAGE_BASE64_REQUIRED,
            "只接受 base64 编码的 data URL",
        ));
    }
    let mime = meta.trim_end_matches(";base64").trim();
    if !mime.starts_with("image/") {
        return Err(crate::error_codes::coded(
            crate::error_codes::IMAGE_NOT_IMAGE,
            "只接受图片文件",
        ));
    }
    let Some(ext) = image_extension(mime) else {
        return Err(crate::error_codes::coded(
            crate::error_codes::IMAGE_FORMAT_UNSUPPORTED,
            "不支持的图片格式",
        ));
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.as_bytes())
        .map_err(|e| {
            crate::error_codes::coded(
                crate::error_codes::IMAGE_DECODE_FAILED,
                format!("图片解码失败：{e}"),
            )
        })?;
    if bytes.len() as u64 > MAX_OUTGOING_IMAGE_BYTES {
        return Err(crate::error_codes::coded(
            crate::error_codes::IMAGE_TOO_LARGE,
            format!(
                "图片过大（{} > {}），请压缩后重试",
                bytes.len(),
                MAX_OUTGOING_IMAGE_BYTES
            ),
        ));
    }
    if bytes.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::IMAGE_EMPTY,
            "图片内容为空",
        ));
    }
    Ok((ext, bytes))
}

/// 把前端 paste 产生的 data URL 解码保存为本地文件。
/// 仅接受 image/* 常见格式，按解码后字节数限制，返回本地路径/文件名/大小。
///
/// 2026-11-04 卡死审计：这条曾是 `#[tauri::command(async)]` + 同步 `fn`，整段 base64 解码
/// 与建目录/写盘都跑在 **tokio worker** 上。粘贴大图时 worker 被同步 IO 钉住，
/// 其它命令排队等 worker —— 界面表现为"点了没反应"，而 CPU 很低（阻塞不是自旋）。
/// 现在解码仍在 worker（纯 CPU，几 MB 量级），落盘整段进 `spawn_blocking`。
#[tauri::command]
pub async fn save_outgoing_image(
    state: State<'_, Arc<AppState>>,
    data_url: String,
    name: Option<String>,
) -> Result<serde_json::Value, String> {
    let (ext, bytes) = decode_outgoing_image(&data_url)?;
    // 磁盘副本仍用 uuid 名（唯一、安全、无需信任原名）；**显示名**另算并随返回交给发送链路。
    let disk_name = format!("image-{}.{ext}", Uuid::new_v4());
    let display_name = name
        .as_deref()
        .and_then(file::normalize_display_name)
        .unwrap_or_else(|| friendly_image_name(ext));
    // 粘贴图原名可能没有扩展名（Chromium 剪贴板位图的 `File.name` 是 `blob`/`screenshot`）：
    // 用解码后的真实扩展名补上，接收方按名字也能看出图片类型。
    let display_name = file::normalize_offer_name(&display_name, std::path::Path::new(&disk_name))
        .unwrap_or(display_name);
    // 自己发出去的图落**托管 sent 目录**：不进 downloads（接收目录，会被保留期清理）、
    // 也不进 cache（会被清缓存删掉）。2026-11-10 用户实报：自己发的图升级后打不开。
    let dir = state.inner().sent_dir.clone();
    let path = dir.join(&disk_name);
    let size = bytes.len() as u64;
    tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        // 与其它另存/托管副本共用排他原子写入口：写完并 fsync 后才发布，失败不留半截图。
        let written = write_new_unique(std::io::Cursor::new(bytes.as_slice()), &path).map_err(|e| {
            crate::error_codes::coded(
                crate::error_codes::IMAGE_SAVE_FAILED,
                format!("图片保存失败：{e}"),
            )
        })?;
        // 落进**托管目录**的图片含聊天图片本体：只许属主读（审计 P1 #8）。
        // 用户显式选的导出目的地不在此列（他可能就是要放到共享目录）。
        crate::private_fs::restrict_to_owner(&written);
        Ok::<std::path::PathBuf, String>(written)
    })
    .await
    .map_err(|e| format!("图片保存任务失败：{e}"))?
    .map(|path| {
        serde_json::json!({
            "path": path.to_string_lossy().to_string(),
            "name": display_name,
            "size": size,
        })
    })
}

/// 剪贴板位图没有本地文件名时的人类可读回落名（`image-20261218-153045.png`）。
/// 不用 UUID：每次粘贴都长一样、可读、可排序；真实文件名由前端 `name` 传入时优先保留。
fn friendly_image_name(ext: &str) -> String {
    let ms = db::now_ms();
    let stamp = time::OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000))
        .map(|d| {
            format!(
                "{:04}{:02}{:02}-{:02}{:02}{:02}",
                d.year(),
                d.month() as u8,
                d.day(),
                d.hour(),
                d.minute(),
                d.second()
            )
        })
        .unwrap_or_else(|_| ms.to_string());
    format!("image-{stamp}.{ext}")
}

/// 内部托管副本名（`file-<uuid>[.ext]` / `image-<uuid>[.ext]`）不是用户文件名：
/// 不能拿它当展示名/发送名，也不能从它倒推原名。
fn is_internal_copy_name(name: &str) -> bool {
    let stem = std::path::Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    let Some(rest) = stem
        .strip_prefix("file-")
        .or_else(|| stem.strip_prefix("image-"))
    else {
        return false;
    };
    Uuid::parse_str(rest).is_ok()
}

/// 任何 UUID 命名的落盘文件（含收藏副本 `<uuid>[.ext]`）都不是原始文件名。
fn is_opaque_storage_name(name: &str) -> bool {
    if is_internal_copy_name(name) {
        return true;
    }
    let stem = std::path::Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    Uuid::parse_str(stem).is_ok()
}

/// 展示名候选：先过 `normalize_display_name` 的读取侧收口，再排除内部 `file-<uuid>` 名。
fn valid_display_candidate(raw: &str) -> Option<String> {
    file::normalize_display_name(raw).filter(|name| !is_internal_copy_name(name))
}

fn message_name_from_content(content: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(content).ok()?;
    value.get("name")?.as_str().and_then(valid_display_candidate)
}

/// 消息载荷里的显示文件名（原消息的 `content.name`）；转发/重发时据此保住原名。
fn message_file_name(s: &AppState, msg_id: &str) -> Option<String> {
    let content = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_message_preview_source(&dbc, msg_id).map(|(_, content)| content)
    }?;
    message_name_from_content(&content)
}

/// 没有 `msg_id` 时（收藏页 / 剪贴板只拿到路径）从可信历史元数据反查展示名：
/// 传输台账 → 收藏记录 → 消息载荷。按**路径精确匹配**，不从文件名猜。
fn display_name_for_managed_path(s: &AppState, path: &str) -> Option<String> {
    let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
    let from_transfer = dbc
        .query_row(
            "SELECT name FROM file_transfers WHERE path=?1 ORDER BY created_at DESC LIMIT 1",
            [path],
            |row| row.get::<_, String>(0),
        )
        .ok()
        .and_then(|name| valid_display_candidate(&name));
    if from_transfer.is_some() {
        return from_transfer;
    }
    let from_favorite = dbc
        .query_row(
            "SELECT content FROM favorites WHERE media_path=?1 LIMIT 1",
            [path],
            |row| row.get::<_, String>(0),
        )
        .ok()
        .and_then(|content| message_name_from_content(&content));
    if from_favorite.is_some() {
        return from_favorite;
    }
    // 自聊文件没有 file_transfers 行；旧消息也可能只有载荷。按落盘路径回查最近一条消息。
    dbc.query_row(
        "SELECT content FROM messages WHERE kind IN ('file','image') \
         AND (CASE WHEN json_valid(content) THEN json_extract(content,'$.path') END)=?1 \
         ORDER BY id DESC LIMIT 1",
        [path],
        |row| row.get::<_, String>(0),
    )
    .ok()
    .and_then(|content| message_name_from_content(&content))
}

/// 发送显示名解析的纯函数部分（不碰 DB，便于直接做行为测试）。
///
/// 优先级：显式传入（粘贴图原名 / 收藏原名 / 重发原名）高于被转发原消息的
/// `content.name`，再高于源路径 basename（用户自己选文件；原件路径名就是本地名）。
/// 无论哪一路，最终都过 `normalize_offer_name`：清洗 + 缺扩展名时按**实际文件**
/// （`actual_path`）补齐。
fn resolve_display_name_from(
    explicit: Option<&str>,
    forwarded: Option<&str>,
    source_path: &str,
    actual_path: &std::path::Path,
) -> String {
    let raw = explicit
        .and_then(valid_display_candidate)
        .or_else(|| forwarded.and_then(valid_display_candidate))
        .unwrap_or_else(|| {
            // 最后才回落到源路径 basename；但托管副本的 UUID 文件名不是原名
            // （转发旧消息缺 content.name 时会走到这里）⇒ 给中性名 + 已知后缀。
            file::normalize_display_name(&file::derive_file_name(source_path))
                .filter(|name| !is_opaque_storage_name(name))
                .unwrap_or_else(|| "unnamed".to_string())
        });
    file::normalize_offer_name(&raw, actual_path).unwrap_or(raw)
}

/// 发送显示名解析的唯一出口：`msg_id` 在时回查原消息 `content.name`（前端漏传也保住原名）。
/// `source_path` 是用户选定/原消息的路径（用于 basename 回落），`actual_path` 是 staging 后
/// 真正要发/已落盘的文件（用于真实扩展名与类型判定）—— 两者在副本路径下不是同一个。
fn resolve_send_display_name(
    s: &AppState,
    explicit: Option<&str>,
    msg_id: Option<&str>,
    source_path: &str,
    actual_path: &std::path::Path,
) -> String {
    let forwarded = msg_id.and_then(|id| message_file_name(s, id));
    resolve_display_name_from(explicit, forwarded.as_deref(), source_path, actual_path)
}

/// 发送前把**原件**复制进本机 `sent` 托管目录；消息、台账与补发队列都指向这份副本。
///
/// ## 为什么必须复制（用户 2026-12-09 实报）
///
/// 「截图工具截一张、粘进输入框发出去：对方能看，自己点开却是**文件已丢失**」。
/// 根因不在传输：对端早就拿到了字节；问题在**发送方的消息只记了用户选的那个路径**。
/// 截图工具/微信临时目录/下载目录里的原件会被各自的生命周期清掉（甚至粘贴完就删），
/// 于是发送方自己只剩一条指向空气的路径。`sent` 是应用托管的长期副本：自动清理明确
/// 不碰它，只由用户在设置里按 30/180/360 天手动清（见 `commands/channel.rs`）。
///
/// 已有同类先例且只覆盖了一部分：粘贴的**位图**走 `save_outgoing_image`、安卓选择器走
/// `import_picked_file`，两者都落 `sent`；但按**文件路径**发送（拖拽、文件选择器、
/// 剪贴板里的文件、群文件、转发）一直没有这一步 —— 这就是那 80 条「自己发的文件
/// 打不开」的来源（`D:\下载\…`、微信 `RWTemp\…`、网络共享盘）。
///
/// ## 边界
///
/// · 已经在 `sent` 里的路径（粘贴图片、安卓导入、重发/转发）**不再复制**，否则每次
///   重发都会让目录线性膨胀；
/// · 表情（`sticker=true`）的源在表情库 `stickers/`，本身就是应用托管目录，同样不复制；
/// · 复制失败（磁盘满/无权限/源被占用）→ **整条发送失败**，不退回"只记原路径"：
///   那条路正是这次要修的缺陷，静默退回等于把问题藏起来；
/// · 复制在阻塞池里做（O(体积) 同步 IO，不能占 tokio worker），落盘后收紧为仅属主可读；
/// · 消息事务失败时由 `Drop` 删掉这份孤儿副本（与 `send_image` 的孤儿清理同一口径）。
pub(crate) struct StagedOutgoingFile {
    /// 消息/台账要引用的路径（可能是原件，也可能是 `sent` 里的新副本）。
    pub path: std::path::PathBuf,
    /// 副本大小（以落盘后的 metadata 为准，避免 TOCTOU）。
    pub size: u64,
    /// 仅当这次真的新建了副本时非空；`Keep` 之后不再删除。
    created: Option<std::path::PathBuf>,
}

impl StagedOutgoingFile {
    /// 消息已经成功落库：副本归消息所有，`Drop` 不再删它。
    pub fn keep(mut self) -> std::path::PathBuf {
        self.created = None;
        self.path.clone()
    }
}

impl Drop for StagedOutgoingFile {
    fn drop(&mut self) {
        if let Some(path) = self.created.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// `sent` 里的副本文件名：保留原扩展名（显示名仍由消息里的 `name` 决定，不依赖它）。
/// 扩展名只收 ASCII 字母数字，最长 8 位；其余一律退回无扩展名 —— 原件名可能含
/// 路径分隔符/控制字符，直接拼进文件名在 Windows 上会创建失败。
fn staged_copy_name(original: &std::path::Path) -> String {
    let ext = original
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
    match ext {
        Some(ext) => format!("file-{}.{ext}", Uuid::new_v4()),
        None => format!("file-{}", Uuid::new_v4()),
    }
}

/// 把要发出的文件落到 `sent`（见 [`StagedOutgoingFile`] 的完整理由）。
pub(crate) async fn stage_outgoing_file(
    s: &AppState,
    original: &str,
    sticker: bool,
) -> Result<StagedOutgoingFile, String> {
    let src = std::path::PathBuf::from(original);
    let meta = std::fs::metadata(&src).map_err(|e| {
        crate::error_codes::coded(
            crate::logging::FAIL_CODE_FILE_SEND_UNREADABLE,
            format!("这个文件读不到（可能已被移动、删除或没有权限）：{e}"),
        )
    })?;
    if !meta.is_file() {
        return Err(crate::error_codes::coded(
            crate::error_codes::GROUP_FILE_ONLY_PLAIN,
            "只能发送普通文件",
        ));
    }
    // 表情库 / 已在 sent 的媒体：原样引用，不再复制一份。
    let under_sent = std::fs::canonicalize(&src)
        .ok()
        .zip(std::fs::canonicalize(&s.sent_dir).ok())
        .map(|(file, dir)| file.starts_with(dir))
        .unwrap_or(false);
    if sticker || under_sent {
        // 已在 sent 的媒体 / 表情库原件也要登记进受管索引（`index_managed_copy` 自己会
        // 拒绝非受管根路径，用户原目录与 stickers 原件不会被登记或改动）；否则这类
        // 消息撤回/删除后无法按受管副本回收。staging 复制成功后也登记同一份索引。
        index_managed_copy(s, &src, meta.len()).await;
        return Ok(StagedOutgoingFile {
            path: src,
            size: meta.len(),
            created: None,
        });
    }

    let dest = s.sent_dir.join(staged_copy_name(&src));
    let src_for_copy = src.clone();
    let dest_for_copy = dest.clone();
    let (dest, size) = tokio::task::spawn_blocking(move || -> Result<(std::path::PathBuf, u64), String> {
        std::fs::create_dir_all(
            dest_for_copy
                .parent()
                .ok_or_else(|| "已发文件目录不可用".to_string())?,
        )
        .map_err(|e| format!("创建已发文件目录失败：{e}"))?;
        // 与另存共用排他写入口：staging 副本只在完整写入后才出现，失败不留空/半截副本。
        let written = copy_file_unique(&src_for_copy, &dest_for_copy)
            .map_err(|e| format!("复制到已发文件目录失败：{e}"))?;
        crate::private_fs::restrict_to_owner(&written);
        let size = std::fs::metadata(&written)
            .map(|m| m.len())
            .map_err(|e| format!("读取已发文件副本信息失败：{e}"))?;
        Ok((written, size))
    })
    .await
    .map_err(|e| format!("复制已发文件的任务被线程池中断：{e}"))??;

    index_managed_copy(s, &dest, size).await;
    s.logger.info(
        "file",
        format!("code=FILE_SEND_STAGED from={} size={size}", src.display()),
    );
    Ok(StagedOutgoingFile {
        path: dest.clone(),
        size,
        created: Some(dest),
    })
}

/// 删除本地文件（用于图片发送初始化失败后清理孤儿文件）。
///
/// ⚠️ **只允许删除下载目录或本机已发媒体目录（sent）内的文件**。读取侧早有这条边界（见 `resolve_media_path`：
/// canonicalize 后必须落在 downloads 内，或该消息确由本机发出），删除侧原先却接受任意路径。
/// 当前唯一调用方只清理 `save_outgoing_image` 刚写进 sent 的孤儿图片，
/// 所以这条限制不影响任何既有功能；但若哪天有 UI 把它接到消息里的 `path`
/// （该字段由对端控制），没有它就会变成「对端点一下按钮删掉本机任意文件」。
///
/// 用 canonicalize 比对，避免 `../` 或符号链接绕过前缀匹配。
/// 文件命令的**拒绝**要留痕：越界删除 / 没有内容指纹 / 关系不成立 / 不是普通文件这几种，
/// 界面只拿到一句中文，事后问「为什么这次传不了 / 删不掉」时日志里得有一行能按码筛的。
///
/// 一个码 + `action` / `reason` 字段（多种原因是同一个动作，不是多件事），与
/// `GROUP_ACTION_REJECTED` / `FAVORITE_REJECTED` 同一口径。纯输入校验不在此列。
/// ⚠️ `delete/outside_downloads` 是**安全信号**（有人试图让本机删下载目录外的文件）。
fn reject_file_coded(
    s: &Arc<AppState>,
    action: &str,
    reason: &str,
    code: &'static str,
    msg: &str,
) -> String {
    s.logger.warn(
        "files",
        format!("code=FILE_REJECTED action={action} reason={reason}"),
    );
    crate::error_codes::coded(code, msg)
}

#[tauri::command(async)]
pub async fn delete_file(state: State<'_, Arc<AppState>>, path: String) -> Result<(), String> {
    let s = state.inner().clone();
    // 两次 canonicalize + remove：全是文件系统调用（审计 R-18）。安全闸（只能删下载目录内）
    // 与判据顺序一字不动，只是整段换个线程跑。
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let file = std::fs::canonicalize(&path).map_err(|e| e.to_string())?;
        let dl = s
            .downloads_dir
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        // 两个合法根：接收目录（downloads）与**本机已发媒体托管目录**（sent）。
        // 后者是 2026-11-10 新增的落点；reason 仍叫 outside_downloads（安全信号码/判据不变）。
        let roots: Vec<std::path::PathBuf> = [dl, s.sent_dir.clone()]
            .iter()
            .filter_map(|d| std::fs::canonicalize(d).ok())
            .collect();
        let under_managed = path_under_any(&file, &roots);
        if !under_managed {
            return Err(reject_file_coded(
                &s,
                "delete",
                "outside_downloads",
                crate::error_codes::FILE_DELETE_OUTSIDE_DOWNLOADS,
                "只能删除下载目录或本机已发媒体目录内的文件",
            ));
        }
        std::fs::remove_file(&file).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("文件删除被线程池中断: {e}"))?
}

/// 纯函数：`file` 是否落在 `roots` 里任意一个之下（**按路径分量**比，不是字符串前缀）。
///
/// 抽出来只为它能被单测判住 —— "对端给的 `path` 直接交给系统默认应用打开"这一格
/// 本机看不见也摸不着，只能靠机器。分量比对是刻意的：`/app/downloads_evil/x`
/// 不许被 `/app/downloads` 放行（字符串前缀会放过去）。
fn path_under_any(file: &std::path::Path, roots: &[std::path::PathBuf]) -> bool {
    roots.iter().any(|dir| file.starts_with(dir))
}

/// 从消息 id 取传输 id（`file-{id}` / `gfile-{id}`），其它形状返回 `None`。
///
/// 同一映射在 `helpers.rs::resolve_media_path` 里也有一份（读取预览那条链），
/// 口径必须一致；这里是**打开**那条链的唯一入口。
fn transfer_id_of_owner(owner: &str) -> Option<&str> {
    owner
        .strip_prefix("file-")
        .or_else(|| owner.strip_prefix("gfile-"))
}

/// 台账绑定判据（纯函数）：请求路径必须与台账路径（两者都已 canonicalize）一致。
///
/// 抽成纯函数是为了能被单测判住 —— “消息里的 path 不等于这条消息的传输台账 path”
/// 这一格在本机点不出来，只能靠机器。返回值是日志/前端共用的 `code`。
fn ledger_path_owns(
    requested: &std::path::Path,
    ledger: Option<&std::path::Path>,
) -> Result<(), &'static str> {
    match ledger {
        None => Err("OPEN_PATH_UNBOUND"),
        Some(path) if path != requested => Err("OPEN_PATH_NOT_OWNED"),
        Some(_) => Ok(()),
    }
}

// ---------------- 外部打开 / 剪贴板的独立副本（不让外部程序碰到共享 inode） ----------------

/// 打开副本的保留期：外部编辑器可能跨天使用，过短会删掉用户还没保存的副本。
const OPEN_COPY_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// `cache/open-copies` 的总量上限；超过后按 mtime 从旧到新删（本次刚打开的那份永不删）。
const OPEN_COPY_MAX_BYTES: u64 = 1024 * 1024 * 1024;

/// 打开副本的文件名：优先可信展示名；没有就回落源 basename；UUID 内部名一律换成
/// 带真实后缀的中性名（`unnamed.xlsx`），不让外部编辑器看到内部编号。
fn choose_open_copy_name(display: Option<&str>, requested: &std::path::Path) -> String {
    if let Some(name) = display.and_then(valid_display_candidate) {
        return name;
    }
    let fallback = requested
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(file::normalize_display_name)
        .filter(|name| !is_opaque_storage_name(name));
    match fallback {
        Some(name) => name,
        None => file::normalize_offer_name("unnamed", requested)
            .unwrap_or_else(|| "unnamed".to_string()),
    }
}

/// 清理 `cache/open-copies` 里的旧副本：过期文件删掉，超总量时按 mtime 从旧到新删；
/// 本次刚打开的 `keep` 永不删。删除失败的（Windows 上外部编辑器还开着）跳过，不阻断打开。
/// 只读一层、只清普通文件：不跟随符号链接、不碰子目录。
fn prune_open_copies(dir: &std::path::Path, keep: &std::path::Path) {
    prune_open_copies_with(dir, keep, OPEN_COPY_MAX_AGE, OPEN_COPY_MAX_BYTES);
}

fn prune_open_copies_with(
    dir: &std::path::Path,
    keep: &std::path::Path,
    max_age: std::time::Duration,
    max_bytes: u64,
) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let mut kept: Vec<(std::time::SystemTime, u64, std::path::PathBuf)> = Vec::new();
    let mut total = 0u64;
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
        let expired = now
            .duration_since(modified)
            .map(|age| age > max_age)
            .unwrap_or(false);
        if path != keep && expired && std::fs::remove_file(&path).is_ok() {
            continue;
        }
        total = total.saturating_add(meta.len());
        kept.push((modified, meta.len(), path));
    }
    if total <= max_bytes {
        return;
    }
    kept.sort_by_key(|(modified, _, _)| *modified);
    for (_, len, path) in kept {
        if total <= max_bytes {
            break;
        }
        if path == keep {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

/// 把 `source` 落成 `view_dir` 下的一份独立副本（独占创建、编号、清理过期）。
fn write_view_copy(
    source: &std::path::Path,
    view_dir: &std::path::Path,
    name: &str,
) -> Result<std::path::PathBuf, String> {
    std::fs::create_dir_all(view_dir).map_err(|e| format!("创建打开副本目录失败：{e}"))?;
    let copy = copy_file_unique(source, &view_dir.join(name))?;
    crate::private_fs::restrict_to_owner(&copy);
    prune_open_copies(view_dir, &copy);
    Ok(copy)
}

/// 共享字节只存在于 `sent` / `favorites` / `downloads`（`index_managed_copy` 会给已发、
/// 收藏与接收落盘都登记，硬链接可能跨这三者）。对这些文件先复制一份到 `cache/open-copies`
/// 再交给外部程序：编辑器保存改的是独立 inode，不会改到聊天原件、收藏副本、接收文件
/// 或与它们硬链接的另一份文件。
fn open_private_copy(
    s: &AppState,
    owner: Option<&str>,
    source_path: &str,
    requested: &std::path::Path,
) -> Result<Option<std::path::PathBuf>, String> {
    let downloads = s
        .downloads_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    // 用户改过接收目录后，旧接收目录里的文件也可能与 sent/favorites 共享 inode
    // （`files_present` 同样把历史接收目录算作托管范围）⇒ 打开旧文件也要走独立副本。
    let history = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        crate::user_dirs::parse_history(db::get_setting(
            &dbc,
            crate::user_dirs::RECEIVE_HISTORY_KEY,
        ))
    };
    let mut roots = vec![
        s.sent_dir.clone(),
        s.favorites_dir.clone(),
        downloads,
    ];
    roots.extend(history.into_iter().map(std::path::PathBuf::from));
    let private = roots
        .iter()
        .any(|dir| std::fs::canonicalize(dir).is_ok_and(|root| requested.starts_with(root)));
    if !private {
        return Ok(None);
    }
    let view_dir = s.cache_dir.join("open-copies");
    let metadata_name = owner
        .and_then(|id| message_file_name(s, id))
        .or_else(|| display_name_for_managed_path(s, source_path));
    let name = choose_open_copy_name(metadata_name.as_deref(), requested);
    Ok(Some(write_view_copy(requested, &view_dir, &name)?))
}

/// 剪贴板版本：托管文件换成独立副本（显示名优先），其余文件保持原路径不变。
#[cfg(target_os = "windows")]
pub(crate) fn clipboard_view_path(s: &AppState, path: &str) -> Result<std::path::PathBuf, String> {
    let requested = std::fs::canonicalize(path).map_err(|e| {
        crate::error_codes::coded(crate::error_codes::FILE_NOT_FOUND, e.to_string())
    })?;
    if !requested.is_file() {
        return Err(crate::error_codes::coded(
            crate::error_codes::FILE_NOT_FOUND,
            format!("文件不存在或不可访问：{path}"),
        ));
    }
    match open_private_copy(s, None, path, &requested)? {
        Some(copy) => Ok(copy),
        None => Ok(std::path::PathBuf::from(path)),
    }
}

/// 用系统默认应用打开本地文件。
/// macOS 走 NSWorkspace（沙盒下 /usr/bin/open 被拦）；Android 走 FileProvider + ACTION_VIEW
/// （私有目录的文件不能以 file:// 交给别的应用，见 android_open.rs）；Windows/Linux 走 opener。
///
/// ⚠️ 信任边界到**对象**，不是到目录（审计 2026-10-24 SEC-01 / SOL-01）。
/// 消息内容里的 `path` 由**对端**写，只校验"落在托管目录内"挡不住
/// "本应用托管目录内的任意文件"（对端先前投递的 `.command` / `.app` 也算）。
///
/// 判据：调用方传 `owner = msg_id`，后端按 `file-{tid}` / `gfile-{tid}` 回绑
/// `file_transfers.path`（**沿用现有约定，不新增表列**），请求路径必须与该台账路径
/// （canonicalize 后）一致；台账行尚未建立时，只允许**本机发出**的消息
/// （那条路径是本机用户在文件对话框里选的，对端写不了 `sender_id`）。
/// 无 `owner` 的只剩收藏入口，只允许 `favorites_dir`。
///
#[tauri::command(async)]
pub async fn open_file_native(
    state: State<'_, Arc<AppState>>,
    path: String,
    owner: Option<String>,
) -> Result<(), String> {
    // 审计 2026-11-03 第 3 项：canonicalize + 台账 DB 锁 + 系统打开全是慢活，旧形状是
    // `#[tauri::command(async)]` 贴**同步 fn** ⇒ 整段跑在 tokio worker 上（INV-P34 点名的形状）。
    // 挪进 spawn_blocking 并**等它**：返回值与错误语义一字未变。
    let s = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        open_file_native_blocking(&s, &path, owner.as_deref())
    })
    .await
    .map_err(|e| format!("打开任务被线程池中断：{e}"))?
}

fn open_file_native_blocking(
    s: &Arc<AppState>,
    path: &str,
    owner: Option<&str>,
) -> Result<(), String> {
    let requested = std::fs::canonicalize(path).map_err(|e| {
        crate::error_codes::coded(crate::error_codes::FILE_NOT_FOUND, e.to_string())
    })?;

    let allowed = match owner {
        // 判据唯一份在 `owned_payload_rejection`（另存为 / 转发共用同一份，
        // 否则三条链必然漂移 —— 这正是 SEC-01 修好「打开」、另两条仍然裸奔的原因）。
        Some(msg_id) => match owned_payload_rejection(s, msg_id, &requested) {
            None => Ok(()),
            Some(code) => Err(code),
        },
        None => {
            let fav = std::fs::canonicalize(&s.favorites_dir).ok();
            if fav
                .as_deref()
                .map(|dir| requested.starts_with(dir))
                .unwrap_or(false)
            {
                Ok(())
            } else {
                Err("OPEN_PATH_UNBOUND")
            }
        }
    };

    if let Err(code) = allowed {
        s.logger.warn(
            "file",
            format!(
                "code={code} 拒绝用系统默认应用打开 file={path} owner={}",
                owner.unwrap_or("-")
            ),
        );
        return match code {
            "OPEN_PATH_NOT_OWNED" => Err(crate::error_codes::coded(
                crate::error_codes::OPEN_PATH_NOT_OWNED,
                "这个文件不属于这条消息，已拒绝打开",
            )),
            _ => Err(crate::error_codes::coded(
                crate::error_codes::OPEN_PATH_UNVERIFIED,
                "无法确认这个文件属于本应用，已拒绝打开",
            )),
        };
    }

    // ⚠️ 交给系统的是**原始路径**，不是上面那份 canonical 结果：Windows 的 `canonicalize` 返回
    // `\\?\C:\…` 这种 verbatim 形式，而这条链在 Windows/Linux 上走 `tauri_plugin_opener` → `ShellExecuteW`，
    // **ShellExecute 不支持 `\\?\` 前缀**（macOS 走 NSWorkspace、Android 走 FileProvider，才与它无关）。
    // 边界判定照旧用 canonical（能解掉 `..` 与符号链接），打开用原路径 —— 顺序不能反，
    // 反了就是"安全了，但你最常按的那个按钮在 Windows 上死了"。
    // 共享硬链接（sent / favorites）永远不把原路径交给外部编辑器：先复制到 cache/open-copies，
    // 外部程序改的是独立 inode。其它路径照旧用原始字符串（Windows 的 `\\?\` 前缀见上）。
    let target = open_private_copy(s, owner, path, &requested)?
        .unwrap_or_else(|| std::path::PathBuf::from(path));
    crate::open_path::open_path_native(&target)
}

/// 「这条消息能否认领这个路径」的**唯一判据**（打开 / 另存为 / 转发三处共用）。
///
/// `Some(code)` = 拒绝（可直接进日志与前端错误码），`None` = 放行。
/// 请求路径（调用方已 canonicalize）必须与 `msg_id` 的台账路径一致；台账行尚未建立时，
/// 只放行**本机发出**的消息 —— 那条路径是本机用户在文件对话框里选的，对端写不了
/// `sender_id`（入站校验拒绝 `sender_id == 本机`）。
///
/// 为什么不退化成"落在 downloads 内即可"：那挡不住"对端诱导你去读**另一个**接收文件"
/// （同目录内越权）；台账回绑能挡住，而 `file_transfers` 早就有这一列。
pub(crate) fn owned_payload_rejection(
    s: &AppState,
    msg_id: &str,
    requested: &std::path::Path,
) -> Option<&'static str> {
    let (ledger, mine) = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let ledger = transfer_id_of_owner(msg_id).and_then(|tid| db::get_transfer_path(&dbc, tid));
        // 群文件气泡在第一条进度上报之前还没有台账行；本机发出的那条路径是用户自己选的。
        let mine = ledger.is_none()
            && db::get_message_record(&dbc, msg_id)
                .map(|m| m.sender_id == s.device_id)
                .unwrap_or(false);
        (ledger, mine)
    };
    if mine {
        return None;
    }
    let ledger_canon = ledger
        .as_deref()
        .and_then(|p| std::fs::canonicalize(p).ok());
    ledger_path_owns(requested, ledger_canon.as_deref()).err()
}

/// macOS 窗口圆角：WebView 加载完成后（前端 onMounted 触发）设背景色跟随主题 +
/// contentView 圆角（setup 阶段设会被 wry 替换 contentView 丢失）。非 macOS 无操作。
#[tauri::command]
pub fn apply_macos_window_shape(window: tauri::WebviewWindow, dark: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    return crate::macos_window::apply_rounded_corners(&window, dark);
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (window, dark);
        Ok(())
    }
}

/// 群文件投递摘要（气泡成员状态文案用）：总数/completed/failed/待投递。
#[tauri::command(async)]
pub async fn get_group_file_delivery_summary(
    state: State<'_, Arc<AppState>>,
    transfer_id: String,
) -> Result<Option<db::GroupFileDeliverySummary>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<Option<db::GroupFileDeliverySummary>, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        Ok(db::get_group_file_delivery_summary(&dbc, &transfer_id))
    })
    .await
    .map_err(|e| format!("投递统计读取被线程池中断: {e}"))?
}

/// 群文件列表里的一项（前端「群文件」面板）。
#[derive(serde::Serialize)]
pub struct GroupFileEntry {
    pub transfer_id: String,
    pub name: String,
    pub size: u64,
    pub sender_id: String,
    pub created_at: i64,
    /// 本机视角的持有状态：`local`（在本机可打开）/ `receiving`（传输中）/
    /// `remote`（未取到）/ `failed`（取失败，可重试）。
    /// **不由群投递状态推导**：我发出去的文件对别人是否送达，与我本机能不能打开无关。
    pub local_state: String,
    /// 本机完整文件的真实路径（仅 `local_state == "local"` 时给出）。
    pub local_path: Option<String>,
    /// 该文件对全群的投递进度（已完成成员数 / 成员总数）。
    pub delivered: i64,
    pub total: i64,
}

/// 群文件面板一次最多取多少条（只增表 + 每行点查/stat ⇒ 必须有界）。
pub const GROUP_FILES_PANEL_LIMIT: i64 = 500;

/// 单行群文件的「本机持有状态」（`local` / `receiving` / `remote` / `failed` + 可打开路径）。
///
/// **发送者不查 `group_file_recipients`**：`send_group_file` 只给其他成员建行，自己那一格
/// 本来就不存在。旧实现把自己的文件也拿去查，`None` 一律当成"读库失败"抛
/// `GFILE_MY_STATUS_READ_FAILED` —— 于是只要这个群里有哪怕一条自己发过的文件，
/// 整个群文件面板每次都恒红（2026-11-09 用户报障的真实成因）。
///
/// 非发送者缺行是**合法**的（群文件早于本机入群；历史同步只同步元数据、不建 recipient 行），
/// 按 `remote`（未取到）呈现，面板仍可用「重新获取」拉回来；只有真正的读库失败才返回 `Err`。
fn group_file_local_state(
    conn: &rusqlite::Connection,
    me: &str,
    f: &crate::state::GroupFile,
) -> Result<(String, Option<String>), String> {
    let path = db::get_transfer_path(conn, &f.transfer_id);
    if f.sender_id == me {
        return Ok(local_path_state(path));
    }
    // 用能分辨「没有这一行」与「读库失败」的那一条：`get_group_file_recipient_status`
    // 把两者都压成 `None`，正是旧实现把合法缺行误判成故障的根源。
    match db::group_file_recipient_status(conn, &f.transfer_id, me) {
        Ok(Some(status)) => Ok(match status.as_str() {
            "completed" => local_path_state(path),
            "sending" | "pending" => ("receiving".to_string(), None),
            "failed" => ("failed".to_string(), None),
            _ => ("remote".to_string(), None),
        }),
        Ok(None) => Ok(("remote".to_string(), None)),
        Err(e) => Err(crate::error_codes::coded(
            crate::error_codes::GFILE_MY_STATUS_READ_FAILED,
            format!("群文件「我的状态」读不出来（transfer={} err={e}）", f.transfer_id),
        )),
    }
}

/// 列出某群的全部群文件，附带「本机是否持有」与「对全群投递进度」。
///
/// 本机持有状态的判定必须**看磁盘**：路径在 DB 里存在不代表文件还在
/// （缓存清理会删掉媒体文件，见 `clean_cache_now`）。只信 DB 会让面板列出
/// 一堆点了打不开的条目。
#[tauri::command(async)]
pub async fn list_group_files(
    state: State<'_, Arc<AppState>>,
    group_id: String,
) -> Result<Vec<GroupFileEntry>, String> {
    let s = state.inner().clone();
    // 整段进阻塞池（审计 R-18）：前半是每行 3~4 次持 db 锁的点查，后半是**每个文件一次磁盘
    // stat** —— 群文件面板一打开就打这条，留在 worker 上等于让"打开面板"占住一个工作线程。
    tokio::task::spawn_blocking(move || -> Result<Vec<GroupFileEntry>, String> {
        let me = s.device_id.clone();
        // 先把 DB 该给的都取出来，**随即释放 db 锁** —— 下面的磁盘 stat 是阻塞 I/O，
        // 持着全局 db 锁做 N 次 stat 会把整条消息链路的落库一起堵住。
        type Row = (crate::state::GroupFile, i64, i64, String, Option<String>);
        let rows: Vec<Row> = {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            // 面板只取最近 500 条（见 `list_group_files_page`）；历史同步仍走全量那条。
            let files = db::list_group_files_page(&dbc, &group_id, GROUP_FILES_PANEL_LIMIT)
                .map_err(|e| e.to_string())?;
            files
                .into_iter()
                .map(|f| {
                    let summary = db::get_group_file_delivery_summary(&dbc, &f.transfer_id);
                    let (delivered, total) = match summary {
                        Some(x) => (x.completed, x.total),
                        None => (0, 0),
                    };
                    let (local_state, local_path) = match group_file_local_state(&dbc, &me, &f) {
                        Ok(v) => v,
                        Err(e) => {
                            if crate::logging::log_throttled("gfile_my_status_read_failed", 300_000) {
                                s.logger.warn(
                                    "file",
                                    format!("code=GFILE_MY_STATUS_READ_FAILED 我的状态读不出来，整面板进错误档 transfer={} err={e}", f.transfer_id),
                                );
                            }
                            return Err(e);
                        }
                    };
                    Ok((f, delivered, total, local_state, local_path))
                })
                .collect::<Result<Vec<_>, String>>()?
        };
        Ok(rows
            .into_iter()
            .map(|(f, delivered, total, local_state, local_path)| {
                GroupFileEntry {
                    transfer_id: f.transfer_id,
                    name: f.name,
                    size: f.size,
                    sender_id: f.sender_id,
                    created_at: f.created_at,
                    local_state,
                    local_path,
                    delivered,
                    total,
                }
            })
            .collect())
    })
    .await
    .map_err(|e| format!("群文件列表读取被线程池中断: {e}"))?
}

/// 群文件父记录一次性对账（维护入口，不接界面）：
/// 把「父 = sending 且不存在 pending/sending 成员」的老行收口成 `completed`。
///
/// `dry_run = true` 只读并返回命中清单 —— 生产执行前必须先跑这一档核数字
/// （缺陷现场预期接近 366 条），确认后才用 `dry_run = false` 真正落库。
/// 回滚把本次报告里的 `matched[].transfer_id` 交给 [`rollback_group_file_parents`]。
#[tauri::command(async)]
pub async fn reconcile_group_file_parents(
    state: State<'_, Arc<AppState>>,
    dry_run: bool,
) -> Result<db::GroupFileParentReconcileReport, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<db::GroupFileParentReconcileReport, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let report = db::reconcile_stale_group_file_parents(&dbc, dry_run)
            .map_err(|e| format!("群文件父记录对账失败：{e}"))?;
        s.logger.info(
            "group_file",
            format!(
                "code=GFILE_PARENT_RECONCILE dry_run={dry_run} matched={} updated={}",
                report.matched.len(),
                report.updated
            ),
        );
        Ok(report)
    })
    .await
    .map_err(|e| format!("群文件父记录对账被线程池中断: {e}"))?
}

/// 回滚 [`reconcile_group_file_parents`]：把报告里显式点名的行从 `completed` 改回 `sending`。
///
/// 边界就是传进来的 id 清单：不扫描别的行，也不改 `pending`/`sending`/`cancelled`。
#[tauri::command(async)]
pub async fn rollback_group_file_parents(
    state: State<'_, Arc<AppState>>,
    transfer_ids: Vec<String>,
) -> Result<usize, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<usize, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let restored = db::rollback_group_file_parent_reconcile(&dbc, &transfer_ids)
            .map_err(|e| format!("群文件父记录回滚失败：{e}"))?;
        s.logger.info(
            "group_file",
            format!(
                "code=GFILE_PARENT_RECONCILE_ROLLBACK requested={} restored={restored}",
                transfer_ids.len()
            ),
        );
        Ok(restored)
    })
    .await
    .map_err(|e| format!("群文件父记录回滚被线程池中断: {e}"))?
}

/// 路径 → 持有状态：路径存在且**文件仍在磁盘上**才算 `local`，否则回落到 `remote`。
fn local_path_state(path: Option<String>) -> (String, Option<String>) {
    match path {
        Some(p) if std::path::Path::new(&p).is_file() => ("local".to_string(), Some(p)),
        _ => ("remote".to_string(), None),
    }
}

/// 构造一条本地文件/图片消息记录（发送方）。
/// kind 由调用方根据 subtype 决定：image 子类型保持 kind="image"，其余为 "file"。
#[allow(clippy::too_many_arguments)]
fn build_file_message(
    state: &AppState,
    transfer_id: &str,
    friend_id: &str,
    path: &str,
    name: &str,
    size: u64,
    kind: &str,
    subtype: &str,
    local_id: Option<&str>,
    sticker: bool,
) -> MessageRecord {
    // cid = 明文 sha256，接收方据此按 cid 拉取（ADR-0019 Phase 3）。
    // ⚠️ **这里不计算**：整文件哈希是 O(体积) 的，放在建记录这一步就等于把气泡挡在哈希之后
    // （真机 Mac 发 600MB：点完要"卡一会儿"才出现发送中气泡）。真正用于校验的那份由投递
    // 任务算（`network/file/send.rs::send_file_from_path_at` → FileOffer.file_sha256），
    // 算完再回填本行的 sha256 字段（`db::fill_message_sha256`），所以最终值同源、不丢。
    let mut content = serde_json::json!({
        "name": name,
        "path": path,
        "size": size,
        "sha256": "",
        "subtype": subtype,
        "sticker": sticker,
    });
    if kind == "image" {
        file::attach_image_size(&mut content, std::path::Path::new(path));
    }
    let content = content.to_string();
    let seq = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::next_clock(&dbc, friend_id).unwrap_or(1)
    };
    MessageRecord {
        fail_code: None,
        id: 0,
        msg_id: format!("file-{transfer_id}"),
        conv_id: friend_id.to_string(),
        sender_id: state.device_id.clone(),
        receiver_id: friend_id.to_string(),
        kind: kind.to_string(),
        content,
        ts: db::now_ms(),
        seq,
        status: "sent".to_string(),
        mention_targets: None,
        local_id: local_id.map(str::to_string),
    }
}

/// 走唯一终态出口，并把 `Err` **留痕**（FUNC-02 复审）。
///
/// `finalize_file_failure` 现在是一个事务：失败即整体回滚。把它折成 `false` 本身是对的
/// （界面不该收到一条假"已失败"），但旧写法连**失败原因**一起丢了 —— 现场只剩
/// "这一单没动"，既不知道是磁盘满、锁中毒还是触发器拦的。三处收尾共用这一个入口。
fn finalize_with_note(
    state: &AppState,
    transfer_id: &str,
    end: db::FileJobEnd,
    ctx: &str,
) -> bool {
    let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
    match db::finalize_file_failure(&dbc, transfer_id, end) {
        Ok(changed) => changed,
        Err(e) => {
            state.logger.error(
                "file",
                format!(
                    "code=FILE_FINALIZE_FAILED transfer={transfer_id} ctx={ctx} err={e} —— \
                     事务已整体回滚，界面不谎报终态"
                ),
            );
            false
        }
    }
}

/// 永久失败收尾：把一单放弃重发的文件落终态，并通知前端。
///
/// ⚠️ 两件事按顺序做，不许颠倒：
/// 1. **已经 `done` 的传输不是失败。** 传输行落到 `done` 意味着磁盘证据已经成立
///    （长度对 + sha256 对 + `sync_all()` 之后才 rename），这时再把气泡与台账改成 failed，
///    用户看到的就是"一个打开就在那儿的文件显示失败"⇒ 面向用户的两笔写与 emit 全部跳过。
/// 2. **把队列行踢出重试集合的那一步排最后**（下面唯一那处 `mark_file_outbox_failed` 调用）。
///    `list_expired_file_outbox` 只选 pending/sending ⇒ 它一跑，前面任何一步失败都永久无人补，
///    症状是"气泡停在发送中、而这行再也扫不到"。同一条规矩在
///    `transport.rs::finalize_expired_file` 上有逐函数注释；判据已升级成自动扫全部收尾路径
///    （`lib.rs::every_finalize_path_defers_the_destructive_write`）。
///    已 done 那一支同样要走到这一步：队列行必须关掉，否则每 tick 被重扫一遍又什么都不做。
///
/// 终态契约整体见 `db::file_transfer::upsert_transfer` 上面那段（INV-P26）。
fn fail_file_job(state: &AppState, transfer_id: &str, reason: &str) {
    // 全部落库都在唯一出口 `db::finalize_file_failure` 里（P7：三份收尾合成一份）：
    // 气泡 → 台账 → 最后才关队列行，`done` 闸门也在那一处。
    let announce = finalize_with_note(state, transfer_id, db::FileJobEnd::GiveUp, "fail_job");
    if announce {
        let _ = state.app.emit(
            "file-failed",
            &crate::state::FileFailedInfo {
                transfer_id: transfer_id.to_string(),
                reason: reason.to_string(),
                peer_id: String::new(),
            },
        );
    }
}

/// 尝试投递某 peer 的全部 pending 文件（同一 peer 串行，不同 peer 并行）。
/// 触发点与 `flush_outbox` / `flush_group_outbox` 一致：建链 / Hello / 心跳。
pub async fn flush_pending_files(state: &Arc<AppState>, peer_id: &str) {
    if !mark_peer_sending(&state.file_sending, peer_id) {
        return;
    }
    // 没有链路时不做无谓尝试，保持 pending，等下一次连接事件再触发。
    if !state.has_link(peer_id).await {
        release_peer_send(&state.file_sending, peer_id);
        return;
    }
    let pending = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        // 读失败不等于「这台 peer 没有待发文件」（B3-F3 网络/命令侧残留，§4.0bq B 档）：
        // 折成空列表本轮就一条都不补发，而日志里什么都没有 ⇒ 用户只看到"文件一直不发"。
        // 这里不改成上抛：调用方是链路事件驱动的补发臂，没有能承接错误的界面，
        // 保持"本轮不补发"的既有行为，只把**这一跳变成可查**。
        match db::list_pending_file_outbox_rows(&dbc, peer_id) {
            Ok(rows) => rows,
            Err(e) => {
                if crate::logging::log_throttled("file_outbox_read_failed", 300_000) {
                    state.logger.warn(
                        "file",
                        format!("code=FILE_OUTBOX_READ_FAILED 本轮不补发 peer={peer_id}：{e}"),
                    );
                }
                Vec::new()
            }
        }
    };
    if pending.is_empty() {
        release_peer_send(&state.file_sending, peer_id);
        return;
    }
    let st = state.clone();
    let peer = peer_id.to_string();
    tauri::async_runtime::spawn(async move {
        // 槽位交给守卫：任务体里一次 panic（或 future 被 drop）也必须归还。
        // 旧写法把 remove 手写在下面那个循环之后，panic 会跳过它 ⇒ 这个 peer
        // 之后的所有文件永远抢不到槽位，界面只停在「发送中 0%」且不报任何错。
        let _gate = PeerSendGuard::new(&st.file_sending, &peer);
        for (transfer_id, local_path, display_name, sticker) in pending {
            if !st.has_link(&peer).await {
                break;
            }
            // 只剩蓝牙链路时，超过 `BLE_FILE_SIZE_LIMIT` 的文件**不启动**（2026-09-23 真机 600MB）：
            // 保持 pending、不消耗 attempts、不落 failed —— LAN 一回来，下一次 flush 就会发。
            // 判据是纯函数（`file::refuse_reason_for_best_link`），这里只负责取链路种类与体积。
            // 必须排在 `mark_file_outbox_sending` 之前：那一步会把 attempts +1，
            // 5 次上限一到就永久 failed，"等 LAN 回来自动重试"就成了空话。
            let best_kind = {
                let links = st.links.lock().await;
                links.get(peer.as_str()).and_then(|ls| {
                    let kinds: Vec<crate::mesh::PathKind> =
                        ls.iter().map(|l| l.path_kind).collect();
                    crate::state::best_link_kind(&kinds)
                })
            };
            let size = std::fs::metadata(&local_path).map(|m| m.len()).unwrap_or(0);
            if let Some(reason) = file::refuse_reason_for_best_link(best_kind, size) {
                st.logger.warn(
                    "file",
                    format!(
                        "只有蓝牙链路，{size} 字节超过 BLE_FILE_SIZE_LIMIT ⇒ 暂不发送，保持 pending 等 LAN transfer={transfer_id}"
                    ),
                );
                // 让用户看见原因：不发的话界面只会停在"发送中 0%"，与"卡死"无法区分。
                let _ = st.app.emit(
                    "file-stalled",
                    &crate::state::FileStalledInfo {
                        transfer_id: transfer_id.clone(),
                        stalled: true,
                        idle_ms: 0,
                        reason: Some(reason.to_string()),
                    },
                );
                continue;
            }
            // ★ 1:1 在途闸门（判据⑩ 的主修）：outbox 补发与 ContentRequest 回发是**两个家**，
            // 原先各有一套按 peer 的闸、彼此看不见 ⇒ 同一个 `(transfer_id, peer)` 可以同时跑两个
            // 发送任务（实测同一秒两条 `offer-sending`），第二个的取消槽位登记把第一个的 Sender
            // 顶掉 ⇒ 假"用户取消" ⇒ 墓碑把真成功那一份的 `done` 静默挡死。
            // 键与取消槽位同一个格式（`file_peer_key`）⇒ 同一单同一收件人只许一个发送任务。
            //
            // 抢不到 = **本轮跳过**，且必须排在 `mark_file_outbox_sending` **之前**：那一步会
            // attempts +1，把"别人正在发这一单"计成一次失败重试 ⇒ 五次之后永久 failed，
            // 而"跳过本轮、下次建链再捞"这条承诺就成了空话（同 `refuse_reason_for_best_link`
            // 那格的规矩：任何不启动投递的出口都不许动 attempts）。
            let Some(_inflight) = crate::state::FileSendGate::try_acquire(
                &st.file_send_inflight,
                file::file_peer_key(&transfer_id, &peer),
            ) else {
                st.logger.info(
                    "file",
                    format!(
                        "code=SEND_ALREADY_IN_FLIGHT transfer={transfer_id} peer={peer} —— 该单已有在途发送任务（另一个入口），本轮跳过、队列行保持 pending"
                    ),
                );
                continue;
            };
            {
                let dbc = st.db.lock().unwrap_or_else(|e| e.into_inner());
                // 取消可能发生在 list_pending_file_outbox 之后、这里之前：只有真的
                // 从 pending 迁移成功才允许发；否则跳过，别再发完整份。
                if !db::mark_file_outbox_sending(&dbc, &transfer_id, 0).unwrap_or(false) {
                    continue;
                }
            }
            match file::send_file_from_path_at_with_sticker(
                &st,
                &peer,
                &transfer_id,
                std::path::PathBuf::from(local_path),
                0,
                0,
                sticker,
                Some(display_name.as_str()),
            )
            .await
            {
                Ok(()) => {
                    // 队列行删不掉必须留痕：那一行还在 = 清扫器会把同一单再投一次，
                    // 而界面上已经显示"已送达"。留痕在出锁之后写（helper 返回时就放了锁）。
                    if let Some(note) = file::drop_sent_outbox_row(&st.db, &transfer_id) {
                        st.logger.error("file", note);
                    }
                }
                Err(e) => {
                    // 判据只有一份（`file::send_retry_verdict`，纯函数 + 单测）：
                    // 这里只负责"照裁决写库"，不在此处再比一次 attempts。
                    let attempts = {
                        let dbc = st.db.lock().unwrap_or_else(|e| e.into_inner());
                        db::get_file_outbox_attempts(&dbc, &transfer_id)
                    };
                    match file::send_retry_verdict(&e, attempts) {
                        file::RetryVerdict::GiveUp(reason) => {
                            st.logger.warn(
                                "file",
                                format!(
                                    "[FAILED] transfer={transfer_id} reason={reason} (retryable={}, attempts={attempts:?})",
                                    e.retryable
                                ),
                            );
                            fail_file_job(&st, &transfer_id, &reason);
                        }
                        file::RetryVerdict::Retry { backoff_ms } => {
                            let dbc = st.db.lock().unwrap_or_else(|e| e.into_inner());
                            if let Err(e) = db::mark_file_outbox_pending(&dbc, &transfer_id, backoff_ms) {
                                crate::logging::log_write_failure(&st.logger, "mark_file_outbox_pending", e);
                            }
                        }
                        // 用户取消：退出投递任务时**必须**继续按 cancelled 收尾，不能顺着
                        // `GiveUp` 那一格落 `failed`。取消信号是异步的 —— `cancel_file_transfer`
                        // 先写好墓碑，本任务在下一个观测点（分片之间 / Offer 等待 / ACK 等待）
                        // 才退回来；回来时若按 GiveUp 收尾，就把用户刚按下的"已取消"改成了
                        // "失败"并把进度打回 0%（墓碑只挡住台账那一笔，气泡与 emit 不在其内）。
                        file::RetryVerdict::Cancelled => {
                            // ★ 带上"在哪个观测点看到的取消"（`hash` / `offer-wait` / `chunk` /
                            // `backpressure` / `done-send` / `ack-wait`）。这六个臂原先共用同一句文案、
                            // 没有一个打印自己是谁 ⇒ 判据⑩ 那条红只能靠"哪条日志没出现"反推落点。
                            // 判定与写库一字未动，这里只是把已经带在错误里的信息说出来。
                            st.logger.info(
                                "file",
                                format!(
                                    "[CANCELLED] transfer={transfer_id} 用户取消，本次投递退出且不再重发 stage={}",
                                    e.cancel_stage.unwrap_or("unknown")
                                ),
                            );
                            let announce = finalize_with_note(
                                &st,
                                &transfer_id,
                                db::FileJobEnd::Cancelled,
                                "send_cancelled",
                            );
                            if announce {
                                let _ = st.app.emit("file-cancelled", &transfer_id);
                            }
                        }
                    }
                }
            }
        }
    });
}

/// 删除会话/好友之前，取消该 peer 所有仍在排队/传输中的**发送** transfer。
///
/// 只改台账不够：`upsert_transfer` 允许 cancelled 被在途 attempt 写回 active ⇒
/// 先按取消槽位的前缀点亮信号（[`file::signal_cancel_slots`]），再逐条走唯一终态出口。
/// 注意：`file_sending`（spawn loop 里按 peer_id 存的 HashSet）不需要这里清 ——
/// 那些循环读到取消信号后自己会走到下一条或退出。
///
/// 与用户点取消的差别只有一处：**不给对端发 `FileCancel` 帧**。删好友/删会话这件事
/// 对方是从"关系没了"那一侧知道的（friend 撤销帧），这里再补一帧只会打进一条已经不存在的链路。
pub(crate) fn cancel_send_transfers_for_peer(s: &AppState, peer_id: &str) {
    let ids = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        match db::list_open_send_transfer_ids_for_peer(&dbc, peer_id) {
            Ok(ids) => ids,
            Err(e) => {
                // 读失败 = 这一轮一条都没取消。不记就只剩"删了好友，文件还在队列里发"。
                s.logger.error(
                    "file",
                    format!("code=FILE_CANCEL_LIST_FAILED peer={peer_id} err={e}"),
                );
                return;
            }
        }
    };
    if ids.is_empty() {
        return;
    }
    for id in &ids {
        file::signal_cancel_slots(s, id);
    }
    let cancelled = ids
        .iter()
        .filter(|id| finalize_with_note(s, id, db::FileJobEnd::Cancelled, "peer_cancel"))
        .cloned()
        .collect::<Vec<_>>();
    for id in cancelled {
        let _ = s.app.emit("file-cancelled", &id);
    }
}

/// 取消一条文件传输的结果 —— 界面按这两个数说话，不再自己猜。
///
/// 为什么不再返回 `signalled`（"有没有命中在途投递任务"）：那个数描述的是**本机内存**，
/// 不是用户关心的事。用户点了取消要知道的是"这一单现在算不算被取消了"，而唯一权威是台账：
///  · 排队中（`pending`）根本没有在途任务 ⇒ `signalled=false`，但取消**成立**；
///  · 已经收完（`done`）时墓碑与终态闸门都不允许改成 cancelled ⇒ 取消**不成立**。
/// 旧返回值把这两种情况都说成"传输可能已结束"，而它们是完全相反的两件事。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileCancelResult {
    /// 这一单现在面向用户的状态是"已取消"（本次推进，或本来就是）。
    pub cancelled: bool,
    /// 这一单已经完整收下（台账 `done`）⇒ 取消不成立，界面要说"已送达"。
    pub already_done: bool,
    /// 是否**真的把取消通知发出去了**（对端声明过能力位且帧进了链路）。
    ///
    /// 为什么这条要说给界面：本机停手 ≠ 对面停手。老端没有这条能力位 ⇒ 我们一条都不发
    /// （INV-P24 第 4 条），它会继续传/收到自己的 deadline。此时界面若只说"已取消"，
    /// 用户会以为对面也停了 —— 这一格就是让文案能说「对方版本较旧时可能仍在继续」。
    pub notified_peer: bool,
    /// 台帐那一笔写**成功落地**了吗（FUNC-02）。
    ///
    /// 取消的五笔写合并进同一个事务之后，`Err` 会把它们整体回滚（见
    /// `db::finalize_file_failure`）。本机确实已经停了手（在途槽位已点亮、接收器已摘），
    /// 但台账与气泡会留在原状态 —— 界面这时说"已取消"就是**比事实更满**：
    /// 刷新之后那条消息还会显示发送中。所以这一格单独回传，让界面改说
    /// 「本机已停止，状态待重试」，并已在后端留下 `code=CANCEL_COMMIT_FAILED`。
    pub ledger_committed: bool,
}

/// 群文件的**接收**侧取消（B3b 的第 0 步）：认出"这一单是不是别人发给我的群文件"，
/// 是就本机停手并落终态，返回 `Some(结果)`；不是（1:1 或本机是发送方）返回 `None`，
/// 让调用方继续走 1:1 / 整单那两条老路。
///
/// 写序与 `every_finalize_path_defers_the_destructive_write` 那条判据一致：
/// **面向用户的写（气泡 `gfile-` 状态）在前，把这一单踢出补发集合的写（整单行 cancelled）在后** ——
/// 反过来的话，进程在两步之间死掉会留下"补发再也不会碰它、但气泡还停在发送中"的孤儿。
async fn cancel_group_receive_side(
    s: &Arc<AppState>,
    transfer_id: &str,
    by: &str,
) -> Option<FileCancelResult> {
    let completed = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        if db::get_transfer_route(&dbc, transfer_id).is_some() {
            return None;
        }
        let gf = db::get_group_file(&dbc, transfer_id)?;
        if gf.sender_id == s.device_id {
            return None;
        }
        gf.status == "completed"
    };
    // 已经收完 = 没有可取消的字节（与 1:1 的 `already_done` 同一格口径）。
    if completed {
        return Some(FileCancelResult {
            cancelled: false,
            already_done: true,
            notified_peer: false,
            ledger_committed: true,
        });
    }
    let s2 = s.clone();
    let tid = transfer_id.to_string();
    let stopped = match tokio::task::spawn_blocking(move || file::cancel_group_receive(&s2, &tid))
        .await
    {
        Ok(v) => v,
        Err(e) => {
            s.logger.error(
                "group_file",
                format!("取消群文件接收的收尾任务被线程池中断 transfer={transfer_id}：{e}（.part 可能还在）"),
            );
            false
        }
    };
    let ledger_committed = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 面向用户的写先做（气泡）；随后那一笔才是"踢出补发集合"的。
        // FUNC-02：两笔写都要留痕。旧写法 `let _ =` 把失败吞掉 ⇒ 界面照样弹"已取消"，
        // 而刷新后气泡还停在发送中，且没有任何日志能说明原因。
        let bubble = match db::set_message_status(&dbc, &format!("gfile-{transfer_id}"), "cancelled") {
            Ok(_) => true,
            Err(e) => {
                s.logger.error(
                    "group_file",
                    format!("code=GROUP_CANCEL_BUBBLE_FAILED transfer={transfer_id} by={by}：{e}"),
                );
                false
            }
        };
        let ledger = match db::mark_group_file_cancelled(&dbc, transfer_id) {
            Ok(_) => true,
            Err(e) => {
                s.logger.error(
                    "group_file",
                    format!("code=GROUP_CANCEL_COMMIT_FAILED transfer={transfer_id} by={by}：{e}"),
                );
                false
            }
        };
        bubble && ledger
    };
    let _ = s.app.emit("file-cancelled", transfer_id);
    // 不带结论（审计第 4 项）：气泡终态已由上面 `file-cancelled` 盖进全缓存；
    // 这一帧只触发重查/失效，`status` 给 None（接收侧气泡写可能失败，不许猜结论）。
    let _ = s.app.emit(
        "message-status-changed",
        &crate::state::MessageStatusChanged {
            msg_id: format!("gfile-{transfer_id}"),
            status: None,
        },
    );
    crate::network::file::emit_group_file_activity(s, transfer_id);
    s.logger.info(
        "group_file",
        format!("群文件接收已按取消收尾 transfer={transfer_id} by={by} stopped={stopped} ledger_committed={ledger_committed}"),
    );
    Some(FileCancelResult {
        // 本机确实停了手，但台账没落地时不能说"已取消"（界面按 ledger_committed 改口径）。
        cancelled: ledger_committed,
        already_done: false,
        // 群接收侧的取消由调用方在收尾之后按 `send_cancel_notice` 的回报补上。
        notified_peer: false,
        ledger_committed,
    })
}

/// 「本机把这一单按已取消收尾」的**唯一**入口（B3）。
///
/// 两个调用方，语义是同一件事——"这一单不再继续了"：
///  · [`cancel_file_transfer`] —— 用户点了取消（`by = "user"`）；
///  · `transport::handle_file` 的 `FileCancel` 臂 —— **对端**取消了并通知我（`by = "peer"`）。
/// 共用这一条是刻意的：两条路径落的是同一格终态（INV-P26 里"取消"这一档的第二种来源），
/// 谁都不许自己再抄一份收尾；`by` 只进日志，不新增状态、不新增列。
///
/// 做五件事（顺序是文档化的，别重排）：
///
/// 1. 点亮 `file_send_cancels` 里这一单的所有在途槽位 —— send_file_from_path /
///    dispatch_group_file_to_peer 的 chunk loop 会 select! 到它，走 Cancelled 那条出口。
/// 2. 接收侧先停手（摘接收器 + 删 `.part`，见 B3a）。
/// 3. DB 层：**面向用户的写先做、把行踢出重试集合的写最后做**（同 `fail_file_job` 的顺序纪律，
///    判据自动扫全部收尾路径）；取消记 `cancelled`，不记 `failed`（INV-P26）。
///    已经 `done` 的行不会被降级（`done` 闸门），盖了墓碑的行不会被写回 active/done。
/// 4. 群文件：本机是发送方时按成员落 `cancelled`（B2）。
/// 5. 通知前端 emit `file-cancelled` + `message-status-changed`。
///
/// 如果这一单没有匹配的在途投递任务（排队中、或任务已经退出），取消**照样成立**：
/// 落库与 emit 都照做 —— 用户按了取消，界面必须立刻响应。返回值说的是台账，不是内存。
pub(crate) async fn apply_local_cancel(
    s: &Arc<AppState>,
    transfer_id: &str,
    by: &str,
) -> FileCancelResult {
    // 0. 群文件的**接收**侧（B3b）：这一单在 `file_transfers` 里根本没有行（群文件是另一本账），
    //    所以必须先认出来，否则下面的每一步都"成立但什么也没动"，而 emit 会让界面显示已取消 ——
    //    那正是这条分支要消灭的谎话（接收器还在写 `.part`、下一次 Offer 还会把它拉起来）。
    if let Some(res) = cancel_group_receive_side(s, transfer_id, by).await {
        return res;
    }

    // 1. 发 cancel 信号 —— 一个 transfer_id 可能对应**多条**在途流（群文件是每个成员一条，
    //    登记键见 `file::file_cancel_key`），必须按前缀全部命中，不能只拿一条。
    let signalled = file::signal_cancel_slots(s, transfer_id) > 0;

    // 2. DB 层：单聊 outbox + 消息状态 + transfer
    //    群文件不走 file_outbox（走 group_files 表），但我们仍然 mark cancelled ——
    //    语义：用户主动停止用 "cancelled"，自动失败用 "failed"。
    //    ⚠️ 这句注释此前是**谎话**：紧接着调的是 `mark_file_outbox_failed`，
    //    `file_outbox` 里落下的是 'failed' ⇒ 排查"这单为什么失败"的人会读到一个用户自己
    //    按下的取消。三条队列查询只认 pending/sending，所以功能等价、台账不等价。
    //    终态守卫保证幂等：已 delivered/read 的不会被覆盖；已 done 的传输行也不会被降级
    //    （INV-P26）。
    //
    // 1b. 方向分派（B3a）：接收中的那一单没有"在途发送任务"可通知 —— 取消的含义是
    // **本机停手**：摘掉接收器、删掉 `.part`（不留下会被下一次投递当成续传前缀的半截文件）、
    // 内容状态记成 Rejected（不自动重取）。台账那一笔仍然只走下面那一个出口。
    // 群文件的接收侧在**上面第 0 步**就分流走了（它不在这张表里）。
    let is_receive = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_transfer_route(&dbc, transfer_id).is_some_and(|(d, _)| d == "receive")
    };
    let receive_stopped = if is_receive {
        // 删文件 + 落内容状态都是阻塞活 ⇒ 挪出 tokio worker（INV-P34，与 `get_transfers` 同形）
        let s2 = s.clone();
        let tid = transfer_id.to_string();
        match tokio::task::spawn_blocking(move || file::cancel_receive(&s2, &tid)).await {
            Ok(stopped) => stopped,
            Err(e) => {
                s.logger.error(
                    "file",
                    format!("取消接收的收尾任务被线程池中断 transfer={transfer_id}：{e}（.part 可能还在）"),
                );
                false
            }
        }
    } else {
        false
    };

    // 「已送达」要在动手写之前问一次：`finalize_file_failure` 里的 `done` 闸门会拒绝降级，
    // 所以这一读的用途只有"给界面说实话"，不参与任何写序（写在后面，破坏性写仍在最后）。
    let already_done = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::is_transfer_done(&dbc, transfer_id).unwrap_or(false)
    };
    // 台账这一笔是否全部落地（FUNC-02：任何一处 `Err` 都会把事务整体回滚）。
    let mut ledger_committed = true;
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 落库并入唯一出口（同一份顺序与 `done` 闸门）。取消与失败的区别在这里说得通：
        // 用户取消的是**整条消息**（1:1 与群文件共用这个入口）⇒ `gfile-` 该写；
        // 而超时/放弃只代表"某一个收件人没收到"，不该改写群气泡（见
        // `db::finalize_file_failure` 与 `expired_file_does_not_touch_the_group_bubble`）。
        // 取消一律照实响应：emit 不被门控（本机已经停手，界面必须立刻回话）。
        //
        // FUNC-02：**`Err` 不再被吞掉**。四笔写共处一个事务，失败即整体回滚；此时界面
        // 说"已取消"就是假话（刷新后还是发送中）。记 `CANCEL_COMMIT_FAILED` 并把
        // `ledger_committed=false` 回传给界面，让文案改说"本机已停止、状态待重试"。
        match db::finalize_file_failure(&dbc, transfer_id, db::FileJobEnd::Cancelled) {
            Ok(_) => {}
            Err(e) => {
                s.logger.error(
                    "file",
                    format!("code=CANCEL_COMMIT_FAILED transfer={transfer_id} by={by}：{e}"),
                );
                ledger_committed = false;
            }
        }
    }

    // 2b. 群文件（B2）：用户取消的是**整条消息** ⇒ 每个还没到终态的成员都要落 cancelled。
    // 少这一步的真实后果不是"界面上少一行"，而是**文件会被再发一遍**：
    //  · 离线补发那条路在成员重新上线时捞 `pending` 的收件人行（`list_pending_group_files_for_recipient`）；
    //  · 投递失败/续传的复位入口 `db::upsert_group_file_receive`（接收端与续传都走它，
    //    由 `transport::group_file::ensure_group_file_row` 调用）以前把非 completed 的行
    //    一律复位成 `sending` ⇒ 已取消的成员会在"同一单再来一次"时被点亮。
    // 两处都改过之后（见 db/group_files.rs 那两条 NOT IN ('completed','cancelled')），
    // 已取消的成员既不被补发、也不被点亮。
    // 只在本机是**发送方**时动这两张表：收件端那条 `group_files` 行是"别人发给我的"，
    // 取消它属于接收侧协议（B3 的 Cancel 帧），不在这一批。
    let cancelled_recipients = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let mine = db::get_group_file(&dbc, transfer_id)
            .map(|f| f.sender_id == s.device_id)
            .unwrap_or(false);
        if mine {
            // 成员行与聚合行在同一个事务里（FUNC-02 复审）：分开写的半落地态是
            // "成员行已 cancelled、聚合行还在 sending"，界面与补发判据互相矛盾。
            match db::cancel_group_file_atomically(&dbc, transfer_id) {
                Ok(n) => n,
                Err(e) => {
                    s.logger.error(
                        "group_file",
                        format!("code=GROUP_CANCEL_COMMIT_FAILED transfer={transfer_id} by={by}：{e}"),
                    );
                    ledger_committed = false;
                    0
                }
            }
        } else {
            0
        }
    };

    // 3. 通知前端
    let _ = s.app.emit("file-cancelled", &transfer_id);
    // 不带结论（审计第 4 项）：气泡终态已由上面 `file-cancelled` 盖进全缓存；
    // 且本路径有 `already_done` 闸门（完成的行不降级），单一状态代表不了真相。
    let _ = s.app.emit(
        "message-status-changed",
        &crate::state::MessageStatusChanged {
            msg_id: format!("file-{transfer_id}"),
            status: None,
        },
    );
    let _ = s.app.emit(
        "message-status-changed",
        &crate::state::MessageStatusChanged {
            msg_id: format!("gfile-{transfer_id}"),
            status: None,
        },
    );
    crate::network::file::emit_group_file_activity(s, transfer_id);

    s.logger.info(
        "file",
        format!(
            "文件传输按已取消收尾 transfer={transfer_id} by={by} (cancel_signal={signalled} already_done={already_done} group_recipients_cancelled={cancelled_recipients} receive_stopped={receive_stopped} ledger_committed={ledger_committed})"
        ),
    );

    FileCancelResult {
        // 台账没落地时不能说"已取消"：本机停了手，但刷新后消息还会显示发送中。
        cancelled: !already_done && ledger_committed,
        already_done,
        // 通知那一半在调用方（命令）之后补上；这里先给"没通知"。
        notified_peer: false,
        ledger_committed,
    }
}

/// 取消一单**按 cid 拉取内容**（任务中心「取消」；2026-10-25 Stage 4）。
///
/// 为什么按 cid 而不是 transfer_id：任务中心那一行只有 cid（内容台账的语义主键）。
/// 同一份内容可能同时从多个源接收 ⇒ 取消 = 把所有**仍在途的接收方向行**都收口。
///
/// 顺序即语义：
/// 1. 先停本机仍在跑的接收器（`cancel_receive`：摘登记、删 `.part`、记 Cancelled）；
/// 2. 再对每一条 live 行落 `FailReason::Cancelled` ⇒ `Rejected`（终态）。
///    记成 `Incomplete` 会被下次建链的 `retry_incomplete_content` **自动再拉一遍** ——
///    那正是用户说"取消了它又自己开始"的形状。
#[derive(Debug, Clone, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ContentCancelResult {
    /// 这一下真的停了还在途的拉取。
    pub cancelled: bool,
    /// 这一单已经收完/早就判死（那一下什么都没改）。
    pub already_done: bool,
    /// 被停下的接收器个数（>0 说明本机确实有一路在收）。
    pub stopped: usize,
    /// 台账那一笔是否全部落地；false = 界面该说「本机已停止、状态待刷新」。
    pub ledger_committed: bool,
}

/// 逐条尝试台账收尾，**不因首条失败而短路**。
///
/// 为什么不用 `Iterator::all`（2026-11-13 功能闭环审计 P1）：`all` 在首个 `false`/`Err`
/// 后停止遍历。取消一个 cid 下的多条接收行时，第一条写失败会让其余行**根本没被尝试**——
/// 接收器已停，台账却仍挂活动。这里对每条都调用 `write`，汇总 (成功, 失败) 计数；
/// 失败只计数、不中断后续。调用方以 `失败 == 0` 作 `ledger_committed`，界面据此改口径。
fn commit_each_no_short_circuit<T, E>(
    rows: &[T],
    mut write: impl FnMut(&T) -> Result<(), E>,
) -> (usize, usize) {
    let mut ok = 0usize;
    let mut failed = 0usize;
    for r in rows {
        match write(r) {
            Ok(()) => ok += 1,
            Err(_) => failed += 1,
        }
    }
    (ok, failed)
}

#[tauri::command(async)]
pub async fn cancel_content_fetch(
    state: State<'_, Arc<AppState>>,
    cid: String,
) -> Result<ContentCancelResult, String> {
    let s = state.inner().clone();
    if cid.is_empty() {
        return Err(reject_file_coded(
            &s,
            "cancel_content",
            "no_cid",
            crate::error_codes::FILE_NO_CONTENT_ID,
            "这条内容没有内容指纹，无法取消",
        ));
    }
    // SQLite 读写与 `.part` 删除都在阻塞池（INV-P34）：持锁做几笔写，占住 tokio worker
    // 会把整屏 IPC 一起拖慢（同 `cancel_message` 的理由）。
    let s_db = s.clone();
    tokio::task::spawn_blocking(move || -> Result<ContentCancelResult, String> {
        use crate::content::model::{Direction, FailReason, TransferStatus};
        let rows = {
            let dbc = s_db.db.lock().unwrap_or_else(|e| e.into_inner());
            crate::content::store::list_by_cid(&dbc, &cid)
                .map_err(|e| format!("读取内容台账失败：{e}"))?
                .into_iter()
                .filter(|r| r.direction == Direction::Receive)
                .collect::<Vec<_>>()
        };
        let live: Vec<_> = rows
            .into_iter()
            .filter(|r| {
                matches!(
                    r.status,
                    TransferStatus::Queued
                        | TransferStatus::Active
                        | TransferStatus::Verifying
                        | TransferStatus::Incomplete
                )
            })
            .collect();
        if live.is_empty() {
            // B1-F1 的另一半：这一支原本一声不响。用户点「取消」之后，「这一单本机根本没有
            // 进行中的接收行」这件事在日志里没有任何一行 ⇒ 事后查不到是谁把状态收的口。
            s_db.logger.info(
                "file",
                format!(
                    "code=CONTENT_CANCEL 用户取消内容拉取 cid={cid} outcome=no_live_rows（没有进行中的接收行，台账不动）"
                ),
            );
            return Ok(ContentCancelResult {
                cancelled: false,
                already_done: true,
                stopped: 0,
                ledger_committed: true,
            });
        }

        // ① 停接收器（它自己会记一次 Cancelled；这里不持着 db 锁去调它，否则自己等自己）。
        let mut stopped = 0usize;
        let mut stopped_ids: Vec<String> = Vec::new();
        for r in &live {
            if let Some(tid) = r.transfer_id.as_deref().filter(|t| !t.is_empty()) {
                if crate::network::file::cancel_receive(&s_db, tid) {
                    stopped += 1;
                    stopped_ids.push(tid.to_string());
                }
            }
        }

        // ② 台账收口（对没有接收器的行也必须落，否则任务中心那一行会一直挂着）。
        // 逐条尝试、不短路：首条写失败也要把其余行收完（审计 P1，见 commit_each_no_short_circuit）。
        let now = db::now_ms();
        let (ledger_ok, ledger_failed) = {
            let dbc = s_db.db.lock().unwrap_or_else(|e| e.into_inner());
            commit_each_no_short_circuit(&live, |r| {
                crate::content::store::record_failure(
                    &dbc,
                    &r.cid,
                    &r.peer_id,
                    Direction::Receive,
                    FailReason::Cancelled,
                    now,
                )
                .map(|_| ())
            })
        };
        let ledger_committed = ledger_failed == 0;

        // ③ 通知界面：被停下的那些接收器与文件取消是同一件事（气泡/传输列表据此收尾）。
        for tid in &stopped_ids {
            let _ = s_db.app.emit("file-cancelled", tid);
        }
        s_db.logger.info(
            "file",
            format!(
                "code=CONTENT_CANCEL 用户取消内容拉取 cid={cid} rows={} stopped={stopped} ledger_ok={ledger_ok} ledger_failed={ledger_failed} ledger_committed={ledger_committed}",
                live.len()
            ),
        );
        Ok(ContentCancelResult {
            cancelled: true,
            already_done: false,
            stopped,
            ledger_committed,
        })
    })
    .await
    .map_err(|e| format!("取消内容拉取被线程池中断: {e}"))?
}

/// 用户手动取消一条**没传完**的文件（1:1 与群文件共用这个入口；发送中与接收中都算）。
///
/// 本机收尾走 [`apply_local_cancel`]，然后把"取消"这件事**告诉对端**（B3）：
/// 只在对端声明了 `CONTENT_FEATURE_FILE_CANCEL` 时才发（INV-P24 第 4 条），
/// 老端不发这条帧 ⇒ 它那边的行为与今天完全一致（会继续发/收，直到自己的 deadline）。
#[tauri::command(async)]
pub async fn cancel_file_transfer(
    state: State<'_, Arc<AppState>>,
    transfer_id: String,
) -> Result<FileCancelResult, String> {
    let s = state.inner();
    // 通知名单必须在收尾**之前**读：`apply_local_cancel` 会把成员行落成 cancelled，
    // 之后再看就只剩"已经取消的"，谁都收不到通知（顺序即语义）。
    let notice = plan_cancel_notice(s, &transfer_id);
    let mut res = apply_local_cancel(s, &transfer_id, "user").await;
    // 通知那半的结论回填到结果里（界面据此决定要不要说"对方可能仍在继续"）。
    res.notified_peer = send_cancel_notice(s, &transfer_id, notice).await;
    // 结局也要有码（审计 B1-F1）：失败那半早有 `FILE_CANCEL_LIST_FAILED`，成功/竞态没有行。
    // 用户报「点了取消、对方还在收」时，`already_done` / `notified_peer=false` 就是答案。
    //
    // ⚠️ 日志是**同步文件 append**（见 `worker_bound_heavy_commands_do_not_grow` 的重活标记表）
    // ⇒ 进阻塞池，别占 tokio worker：worker 数 = CPU 核数，而开设置窗这类命令也排同一个池。
    let s_log = s.clone();
    let tid = transfer_id.clone();
    let (cancelled, already_done, notified, committed) =
        (res.cancelled, res.already_done, res.notified_peer, res.ledger_committed);
    let _ = tokio::task::spawn_blocking(move || {
        s_log.logger.info(
            "file",
            format!(
                "code=FILE_CANCEL transfer={tid} by=user cancelled={cancelled} \
                 already_done={already_done} notified_peer={notified} ledger_committed={committed}"
            ),
        );
    })
    .await;
    Ok(res)
}

/// 撤回停传输时的**通知范围**。
///
/// 群主撤回别人的消息那一档必须是 `LocalOnly`：那条 `recall` 帧本来就全群广播，收到它的
/// 每台设备各自停本机那一笔就够；若每台都再发一份 `FileCancel`，一个撤回会变成 N 份取消
/// 通知（回声），而真正的发送方自己也会收到那条帧、由它停自己的发。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CancelNotify {
    /// 发起撤回那一侧：停本机 + 通知对端（今天的行为）。
    Peers,
    /// 收到撤回帧那一侧：只停本机，不再对外广播。
    LocalOnly,
}

/// 撤回一条**附件**消息时先把它的传输停掉（2026-10-28：附件也支持撤回）。
///
/// 为什么必须一起做：撤回只改**消息行**，不 cancel 的话对端还在收字节 —— 这正是 5.6.0
/// 把附件排除在撤回之外的全部理由。这里复用「取消发送」那整套（本地收尾 + `FileCancel`
/// 帧），于是「气泡已撤回、字节照样在发」不再可能。
///
/// 非附件消息（`msg_id` 没有 `file-` / `gfile-` 前缀）是空操作；已传完的单也是空操作
/// （取消是幂等的），都**不挡撤回本身**。
pub(crate) async fn cancel_transfer_for_recalled_message(
    s: &Arc<AppState>,
    msg_id: &str,
    notify: CancelNotify,
) {
    let Some(tid) = transfer_id_of_owner(msg_id) else {
        return;
    };
    // 已经传完的不碰：撤回只改消息行。对一条 done 的单再发 FileCancel / 落取消
    // 既无意义，还可能把「已完成」的成员行顶掉（INV-P26 的 `done` 闸门在两端都有，
    // 但"不发这条通知"比"指望两端闸门都兜住"更干净）。
    let finished = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::is_transfer_done(&dbc, tid).unwrap_or(false)
            || db::list_group_file_recipients(&dbc, tid)
                .map(|rows| {
                    !rows.is_empty()
                        && rows
                            .iter()
                            .all(|r| !matches!(r.status.as_str(), "pending" | "sending"))
                })
                .unwrap_or(false)
    };
    if finished {
        s.logger.info(
            "chat",
            format!("code=RECALL_TRANSFER_ALREADY_DONE msg={msg_id} tid={tid}（只撤消息行）"),
        );
        return;
    }
    // 通知名单在收尾**之前**读：落成 cancelled 之后就没人可通知了（与上面同一条顺序语义）。
    let notice = plan_cancel_notice(s, tid);
    let res = apply_local_cancel(s, tid, "user").await;
    let notified = match notify {
        CancelNotify::Peers => send_cancel_notice(s, tid, notice).await,
        // 收到撤回帧的那一侧：只停自己。名单照读但不发 —— 广播交给发起方。
        CancelNotify::LocalOnly => false,
    };
    s.logger.info(
        "chat",
        format!(
            "code=RECALL_CANCEL_TRANSFER msg={msg_id} tid={tid} cancelled={} notify={notify:?} \
             notified={notified}",
            res.cancelled
        ),
    );
}

/// 取消该通知谁 —— 三种形状，读一次台账就能分清。
///
/// 为什么要有这一层而不是在 `apply_local_cancel` 里顺手发：那条入口是**本机收尾**的家，
/// 它也被"对端已经取消了"那条路复用；在它里面发通知会造成"收到取消 → 又回一条取消"的回声。
enum CancelNotice {
    /// 1:1（发送或接收）。
    Dm { peer_id: String, direction: String },
    /// 群文件、本机是发送方：每个还在传的成员各一条。
    GroupMembers { group_id: String, members: Vec<String> },
    /// 群文件、本机是接收方：告诉发送方"这一格我不收了"。
    GroupSender { group_id: String, sender: String },
}

fn plan_cancel_notice(s: &AppState, transfer_id: &str) -> Option<CancelNotice> {
    let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((direction, peer_id)) = db::get_transfer_route(&dbc, transfer_id) {
        return Some(CancelNotice::Dm { peer_id, direction });
    }
    let gf = db::get_group_file(&dbc, transfer_id)?;
    if gf.sender_id == s.device_id {
        // 读失败 ⇒ 名单为空 ⇒ 取消通知发给 0 个人，而用户以为"已经通知过了"。
        // 折成空的行为保持（这一格返回的是"该通知谁"的清单，不是可恢复的读），只补留痕。
        let recipients = match db::list_group_file_recipients(&dbc, transfer_id) {
            Ok(rows) => rows,
            Err(e) => {
                if crate::logging::log_throttled("cancel_notice_recipients_read_failed", 300_000) {
                    s.logger.warn(
                        "file",
                        format!("code=GFILE_RECIPIENTS_READ_FAILED 取消通知发给 0 人 transfer={transfer_id}：{e}"),
                    );
                }
                Vec::new()
            }
        };
        let members = recipients
            .into_iter()
            .filter(|r| r.status == "pending" || r.status == "sending")
            .map(|r| r.recipient_id)
            .collect();
        Some(CancelNotice::GroupMembers {
            group_id: gf.group_id,
            members,
        })
    } else {
        Some(CancelNotice::GroupSender {
            group_id: gf.group_id,
            sender: gf.sender_id,
        })
    }
}

/// 对端是否声明过"能处理取消帧"。门控只有这一处口径（INV-P24 第 4 条）。
fn peer_declares_file_cancel(s: &AppState, peer_id: &str) -> bool {
    s.peer_content_features
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(peer_id)
        .is_some_and(|f| f & crate::protocol::CONTENT_FEATURE_FILE_CANCEL != 0)
}

/// 取消的**通知**那一半：只发给声明过 `CONTENT_FEATURE_FILE_CANCEL` 的对端。
///
/// 发送失败（离线/队列满）**不回滚取消**：本机已经停了手，通知只是让对方也早点知道；
/// 对方自己有 deadline 与队列判死兜着，不会因此永远传下去。
/// 返回"至少有一条取消帧真的进了链路"（界面据此决定要不要说"对方可能仍在继续"）。
async fn send_cancel_notice(
    s: &Arc<AppState>,
    transfer_id: &str,
    notice: Option<CancelNotice>,
) -> bool {
    let Some(notice) = notice else {
        // 没记过账的单不通知：宁可不发，也不要发给一个猜出来的对端。
        return false;
    };
    match notice {
        CancelNotice::Dm { peer_id, direction } => {
            if !peer_declares_file_cancel(s, &peer_id) {
                s.logger.info(
                    "file",
                    format!(
                        "取消不通知对端 transfer={transfer_id} dir={direction} peer={peer_id}（对端未声明 FILE_CANCEL ⇒ 它自己会走到 deadline）"
                    ),
                );
                return false;
            }
            let msg = Message::FileCancel {
                transfer_id: transfer_id.to_string(),
                from: s.device_id.clone(),
            };
            match try_send(s, &peer_id, &msg).await {
                Ok(()) => {
                    s.logger.info(
                        "file",
                        format!("已通知对端取消 transfer={transfer_id} dir={direction} peer={peer_id}"),
                    );
                    true
                }
                Err(e) => {
                    s.logger.warn(
                        "file",
                        format!(
                            "通知对端取消没送出去 transfer={transfer_id} dir={direction} peer={peer_id}：{e}（本机取消已成立）"
                        ),
                    );
                    false
                }
            }
        }
        CancelNotice::GroupMembers { group_id, members } => {
            let mut any = false;
            for member in members {
                if !peer_declares_file_cancel(s, &member) {
                    continue;
                }
                let msg = Message::GroupFileCancel {
                    transfer_id: transfer_id.to_string(),
                    group_id: group_id.clone(),
                    recipient: member.clone(),
                    from: s.device_id.clone(),
                };
                match try_send(s, &member, &msg).await {
                    Ok(()) => any = true,
                    Err(e) => s.logger.warn(
                        "group_file",
                        format!("群文件取消通知没送到 recipient={member} transfer={transfer_id}：{e}（本机取消已成立）"),
                    ),
                }
            }
            any
        }
        CancelNotice::GroupSender { group_id, sender } => {
            if !peer_declares_file_cancel(s, &sender) {
                s.logger.info(
                    "group_file",
                    format!("群文件接收取消不通知发送方 transfer={transfer_id} sender={sender}（未声明 FILE_CANCEL）"),
                );
                return false;
            }
            let msg = Message::GroupFileCancel {
                transfer_id: transfer_id.to_string(),
                group_id,
                recipient: s.device_id.clone(),
                from: s.device_id.clone(),
            };
            match try_send(s, &sender, &msg).await {
                Ok(()) => {
                    s.logger.info(
                        "group_file",
                        format!("已通知发送方取消这一格 transfer={transfer_id} sender={sender}"),
                    );
                    true
                }
                Err(e) => {
                    s.logger.warn(
                        "group_file",
                        format!("群文件取消通知没送到 sender={sender} transfer={transfer_id}：{e}（本机取消已成立）"),
                    );
                    false
                }
            }
        }
    }
}

/// 请对端**按 cid 再发一份**内容（ADR-0019 Phase 3「点击重取」）。
///
/// 用户点一下未完成/校验失败的图片或文件时调用。对方**无需确认**：它按 cid 找到本地
/// 完整字节就直接回发一份 FileOffer（拥有即授权）。只发给 Hello 里声明了
/// CONTENT_FEATURE_PULL 的对端；旧端返回 Ok(false)（不打扰、不报错）。
#[tauri::command(async)]
pub async fn request_content(
    state: State<'_, Arc<AppState>>,
    peer_id: String,
    msg_id: String,
) -> Result<bool, String> {
    let s = state.inner();
    let (cid, name, size) = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let content = db::get_message_preview_source(&dbc, &msg_id)
            .map(|(_sender, c)| c)
            .ok_or_else(|| {
                crate::error_codes::coded(crate::error_codes::MSG_NOT_FOUND, "消息不存在")
            })?;
        let v: serde_json::Value = serde_json::from_str(&content).map_err(|e| e.to_string())?;
        (
            v.get("sha256")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            v.get("name")
                .and_then(|x| x.as_str())
                .unwrap_or("file")
                .to_string(),
            v.get("size").and_then(|x| x.as_u64()).unwrap_or(0),
        )
    };
    if cid.is_empty() {
        return Err(reject_file_coded(
            s,
            "request_content",
            "no_cid",
            crate::error_codes::FILE_NO_CONTENT_ID,
            "这条内容没有内容指纹（对方版本较旧），无法重新获取",
        ));
    }
    // 能力协商：对方没声明拉取能力就不发新帧（向后兼容）。
    let supports = s
        .peer_content_features
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&peer_id)
        .copied()
        .unwrap_or(0)
        & crate::protocol::CONTENT_FEATURE_PULL
        != 0;
    if !supports {
        return Ok(false);
    }
    // 手动重取也尽量续传：读该内容在统一状态里的 transfer_id / 已收字节。
    let (transfer_id, from_bytes) = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 「没有这一单」与「读不到台账」是两件事（INV-P36）：前者按从头取是对的，后者折成 0 会让
        // 一次续传变成整份重发而日志无痕。这里不改成上抛：界面已经给了明确的"重新获取"动作，
        // 失败让它照旧从头发、但把这一跳变成可查。
        let read = crate::content::store::get(
            &dbc,
            &cid,
            &peer_id,
            crate::content::model::Direction::Receive,
        );
        match read {
            Ok(rec) => rec
                .map(|r| (r.transfer_id.unwrap_or_default(), r.received))
                .unwrap_or_default(),
            Err(e) => {
                if crate::logging::log_throttled("content_resume_read_failed", 300_000) {
                    s.logger.warn(
                        "content",
                        format!("code=CONTENT_RESUME_READ_FAILED cid={cid} 续传偏移读不到，这一单按从头取：{e}"),
                    );
                }
                (String::new(), 0)
            }
        }
    };
    // 登记「这份内容是我自己要的」：应答会走同一条 1:1 文件通道回来，接收端据此**不**在私聊里
    // 另落一张卡片（审计 §4.0br，用户报「群任务的图片从别人的私聊又发我一份」）。
    // 用 cid 而不是 `refetch-` 前缀判：续传那一档沿用原传输号，只认前缀会漏掉一半。
    s.note_content_pull_cid(&cid);
    let msg = Message::ContentRequest {
        from: s.device_id.clone(),
        cid,
        transfer_id,
        from_seq: 0,
        from_bytes,
        name,
        size,
    };
    match try_send(s, &peer_id, &msg).await {
        Ok(()) => Ok(true),
        Err(e) => Err(format!("无法联系对方：{e}")),
    }
}

/// 按**裸 cid** 请求内容 —— 合并转发卡片的读侧配套（ADR-0019 Phase 3）。
///
/// [`request_content`] 从**本机消息行**反查 cid；而卡片是快照（sender/kind/content/ts），
/// 对端机器上没有原始消息行，cid 与元信息只能来自卡片载荷本身。
/// 网络行为与 [`request_content`] 完全一致：服务端（`handle_message` 的
/// ContentRequest 分支）本来就只认 cid（`find_source`），授权规则也不变 ——
/// 好友、或该内容所属群的成员，拥有即授权。
/// 对端不具备拉取能力（旧版本）返回 Ok(false)，不打扰、不报错。
#[tauri::command(async)]
pub async fn request_content_by_cid(
    state: State<'_, Arc<AppState>>,
    peer_id: String,
    cid: String,
    name: String,
    size: u64,
) -> Result<bool, String> {
    let s = state.inner();
    if cid.is_empty() {
        return Err(reject_file_coded(
            s,
            "request_content",
            "no_cid",
            crate::error_codes::FILE_NO_CONTENT_ID,
            "这条内容没有内容指纹，无法重新获取",
        ));
    }
    // 能力协商：与 request_content 同一条规则 —— 对端没声明拉取能力就不发新帧。
    let supports = s
        .peer_content_features
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&peer_id)
        .copied()
        .unwrap_or(0)
        & crate::protocol::CONTENT_FEATURE_PULL
        != 0;
    if !supports {
        return Ok(false);
    }
    // 续传：已有 receive 记录就沿用 transfer_id / 已收字节（与 request_content 同口径）。
    let (transfer_id, from_bytes) = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 与 `request_content` 那一处同一口径（INV-P36）：`Ok(None)`=没有这一单，按从头取是对的；
        // `Err`=读不到台账，折成 0 会让续传整份重发而日志无痕 ⇒ 保持"从头发"但留一行具名码。
        let read = crate::content::store::get(
            &dbc,
            &cid,
            &peer_id,
            crate::content::model::Direction::Receive,
        );
        match read {
            Ok(rec) => rec
                .map(|r| (r.transfer_id.unwrap_or_default(), r.received))
                .unwrap_or_default(),
            Err(e) => {
                if crate::logging::log_throttled("content_resume_read_failed", 300_000) {
                    s.logger.warn(
                        "content",
                        format!("code=CONTENT_RESUME_READ_FAILED cid={cid} 续传偏移读不到，这一单按从头取：{e}"),
                    );
                }
                (String::new(), 0)
            }
        }
    };
    // 登记「这份内容是我自己要的」：应答会走同一条 1:1 文件通道回来，接收端据此**不**在私聊里
    // 另落一张卡片（审计 §4.0br，用户报「群任务的图片从别人的私聊又发我一份」）。
    // 用 cid 而不是 `refetch-` 前缀判：续传那一档沿用原传输号，只认前缀会漏掉一半。
    s.note_content_pull_cid(&cid);
    let msg = Message::ContentRequest {
        from: s.device_id.clone(),
        cid,
        transfer_id,
        from_seq: 0,
        from_bytes,
        name,
        size,
    };
    match try_send(s, &peer_id, &msg).await {
        Ok(()) => Ok(true),
        Err(e) => Err(format!("无法联系对方：{e}")),
    }
}

/// 统一的内容传输状态（ADR-0019 Phase 1）：前端据此在气泡上显示
/// 发送中 / 等待对方在线 / 网络不佳 / 未完成·点击重试 / 完成。
///
/// 同 `get_transfers`：查询本身已有 `LIMIT 200`（不是一句"没界"的抱怨），
/// 但它是持 db 锁的读，挂在同步 `fn` 上就占住 tokio worker（R-18 同族）⇒ 进阻塞池。
#[tauri::command(async)]
pub async fn get_content_transfers(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<crate::content::TransferRecord>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<Vec<crate::content::TransferRecord>, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 读失败不等于「本机没有传输」（INV-P36；闭环矩阵 F-CNT-001 那一格抱怨的就是这里）：
        // 折成空列表 ⇒ 任务中心显示"什么都没有"而日志无痕。这条命令**本来就返回 Result**，
        // 上抛是零成本的实话；界面那一侧 `.catch(() => [])` 的行为一字不变，但这一跳从此可查。
        crate::content::store::list(&dbc, 200).map_err(|e| {
            if crate::logging::log_throttled("content_list_read_failed", 300_000) {
                s.logger.warn(
                    "content",
                    format!("code=CONTENT_LIST_READ_FAILED 内容传输台账读不出来：{e}"),
                );
            }
            format!("内容传输台账读不出来：{e}")
        })
    })
    .await
    .map_err(|e| format!("内容传输表读取被线程池中断: {e}"))?
}

/// 单聊文件的真实实现。**不再是 IPC 入口**：界面上只有 `send_file_auto` 这一条门。
/// 两条入口并存的后果是「没人调的那条不会跟着主路径一起改」—— 0-A3 收了门面，
/// 但这条实现当时仍是注册着的命令，这次才真正降级成模块内私有：
/// 删掉注册后编译器立刻指出 `send_file_auto` 是它唯一的调用者，
/// 那份「第二条入口」的账也因此第一次被算清。
async fn send_file(
    state: State<'_, Arc<AppState>>,
    friend_id: String,
    path: String,
    local_id: Option<String>,
    sticker: bool,
    display_name: Option<String>,
    msg_id: Option<&str>,
) -> Result<String, String> {
    let s = state.inner();
    // 「和自己聊天」= 收件人就是本机 device_id：走**纯本地**落库（见 `persist_self_file`），
    // 不建传输台账、不进补发队列、不广播；好友校验只对真对端做（自己不是好友，
    // 拿那条判据拒自聊正是 2026-09-16「先只支持文本」时代的旧行为）。
    let is_self = friend_id == s.device_id;
    // 好友关系检查（仅真对端）
    if !is_self {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        if db::get_friend(&dbc, &friend_id).is_none() {
            return Err(reject_file_coded(
                s,
                "send",
                "not_friend",
                crate::error_codes::SEND_PEER_NOT_FRIEND,
                "对方不是好友，请先扫描添加好友之后再继续聊天。",
            ));
        }
    }
    let meta = std::fs::metadata(&path).map_err(|e| {
        crate::error_codes::coded(
            crate::logging::FAIL_CODE_FILE_SEND_UNREADABLE,
            format!("这个文件读不到（可能已被移动、删除或没有权限）：{e}"),
        )
    })?;
    if !meta.is_file() {
        return Err(reject_file_coded(
            s,
            "send",
            "not_regular_file",
            crate::logging::FAIL_CODE_FILE_SEND_NOT_REGULAR,
            "只能发送普通文件（文件夹和特殊文件发不了）",
        ));
    }
    // 用户 2026-12-09：自己发的文件必须有一份**应用托管副本**，原件被删/被临时目录清掉
    // 之后聊天里仍能打开。台账、消息载荷、补发队列都指向这份副本（见 `stage_outgoing_file`）。
    let staged = stage_outgoing_file(s, &path, sticker).await?;
    // 显示名在 staging **之后**定：basename 回落仍用用户选定的源路径（`&path`），但
    // 真实扩展名与实际类型只看 staging 后的文件（`staged.path`）—— staging 会把路径改成
    // `sent/file-<uuid>.<ext>`，拿副本路径取名会变成 uuid（2026-12-18 用户实报）。
    let name = resolve_send_display_name(
        s,
        display_name.as_deref(),
        msg_id,
        &path,
        &staged.path,
    );
    let staging_path = staged.path.to_string_lossy().to_string();
    let size = staged.size;
    let transfer_id = Uuid::new_v4().to_string();
    // subtype/kind 只信实际文件（扩展名 + 文件头兜底），与用户改名/缺扩展名无关。
    let subtype = file::classify_file_subtype_of_path(&staged.path);
    // kind 只区分 image / file；subtype 通过 content JSON 保留细分
    let kind = if subtype == "image" { "image" } else { "file" };
    if is_self {
        // 自聊：托管副本 + 消息行就结束 —— 没有传输、没有补发、没有广播。
        let id = persist_self_file(s, staged, &name, size, kind, subtype, local_id.as_deref(), sticker)?;
        // Durable self messages are also the retry queue if archiving fails.
        // 自动收录到个人记录（不进「收藏」分类）；手工收藏仍走 add_favorite。
        if archive_self_favorite(s, &id).await.is_err() {
            s.logger.warn("favorite", "code=SELF_RECORD_IMPORT_PENDING".to_string());
        }
        return Ok(id);
    }
    let rec = build_file_message(
        s,
        &transfer_id,
        &friend_id,
        &staging_path,
        &name,
        size,
        kind,
        subtype,
        local_id.as_deref(),
        sticker,
    );
    // 注意：不能在持有 db 锁时调用 resolve_nickname（其内部会再次锁 db）。
    let nm = resolve_nickname(s, &friend_id);
    // 会话摘要走唯一一份 `protocol::preview_text`：与前端 `previewBody` / 搜索 / 通知同口径，
    // 图片与文件都带显示名，表情仍是 `[表情]`。
    let preview = crate::protocol::preview_text(&rec.kind, &rec.content);
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let tx = dbc.unchecked_transaction().map_err(|e| {
            crate::error_codes::coded(
                crate::error_codes::SEND_LOCAL_WRITE_FAILED,
                format!("本机没能写入文件消息：{e}"),
            )
        })?;
        // 消息 + 会话投影走**同一个入口**（F4）：与 file_transfers 记录在同一笔事务里，
        // 要么一起成、要么一起不成。
        let projection = db::ConversationProjection::Touch {
            kind: "single",
            name: nm.clone(),
            avatar: None,
            preview: preview.clone(),
            unread_inc: 0,
        };
        db::persist_message_and_project_in_tx(&tx, &rec, &projection).map_err(|e| {
            crate::error_codes::coded(
                crate::error_codes::SEND_LOCAL_WRITE_FAILED,
                format!("本机没能写入文件消息：{e}"),
            )
        })?;
        // 先建立 file_transfers 记录，前端刷新传输列表后能立刻拿到进度条载体。
        db::upsert_transfer(
            &tx,
            &transfer_id,
            &friend_id,
            &name,
            size,
            "send",
            "pending",
            Some(staging_path.as_str()),
            0.0,
        )
        .map_err(|e| {
            crate::error_codes::coded(
                crate::error_codes::SEND_LOCAL_WRITE_FAILED,
                format!("本机没能登记文件传输：{e}"),
            )
        })?;
        db::set_transfer_sticker(&tx, &transfer_id, sticker).map_err(|e| {
            crate::error_codes::coded(
                crate::error_codes::SEND_LOCAL_WRITE_FAILED,
                format!("本机没能登记表情标记：{e}"),
            )
        })?;
        db::insert_file_outbox_with_sticker(&tx, &transfer_id, &friend_id, None, &staging_path, &name, size, sticker).map_err(
            |e| {
                crate::error_codes::coded(
                    crate::error_codes::SEND_LOCAL_WRITE_FAILED,
                    format!("本机没能把文件放进补发队列：{e}"),
                )
            },
        )?;
        tx.commit().map_err(|e| {
            crate::error_codes::coded(
                crate::error_codes::SEND_LOCAL_WRITE_FAILED,
                format!("本机没能提交文件发送事务：{e}"),
            )
        })?;
    }
    // 消息与台账都已提交 ⇒ 托管副本归消息所有，`Drop` 不再回收它。
    staged.keep();
    let _ = s.app.emit("message-received", &crate::state::DeliveredMessageEvent { record: &rec, delivery: crate::state::MESSAGE_DELIVERY_LIVE, origin_ts: None });

    let arc = state.inner().clone();
    let fid = friend_id.clone();
    tokio::spawn(async move {
        flush_pending_files(&arc, &fid).await;
    });
    Ok(transfer_id)
}

/// 自聊文件消息的唯一落库出口：托管副本 + 消息行 + 会话投影（同一笔事务）。
///
/// 不建 `file_transfers`、不进 `file_outbox`、不触发 `flush_pending_files`、不广播 ——
/// 自聊没有对端，这几样全都不成立（与 `chat.rs::insert_self_message` 的三条理由同源：
/// 没有传输 / 绝不能进 outbox / 绝不能广播）。
/// 状态直接 `read`：本机既是发送方也是接收方，不存在"在途"；前端也不会给自聊挂回执。
#[allow(clippy::too_many_arguments)] // 八个入参就是一条消息行的全部字段；为它造结构体只是把参数列表换个地方
fn persist_self_file(
    s: &AppState,
    staged: StagedOutgoingFile,
    name: &str,
    size: u64,
    kind: &str,
    subtype: &str,
    local_id: Option<&str>,
    sticker: bool,
) -> Result<String, String> {
    let staging_path = staged.path.to_string_lossy().to_string();
    let me = s.device_id.clone();
    let mut rec = build_file_message(
        s,
        &Uuid::new_v4().to_string(),
        &me,
        &staging_path,
        name,
        size,
        kind,
        subtype,
        local_id,
        sticker,
    );
    // `self-` 前缀让日志/排障一眼可辨；状态 `read`（自聊没有"在途"这一档）。
    rec.msg_id = format!("self-{}", Uuid::new_v4());
    rec.status = "read".to_string();
    if rec.local_id.is_none() {
        rec.local_id = Some(rec.msg_id.clone());
    }
    // 名字/头像在拿 db 锁之前取好（`self_display_name` 内部还要锁 db；持锁再取就是赌锁序）。
    let display_name = s.self_display_name();
    let avatar = s.self_avatar();
    // 与普通发送同一份摘要口径（图片/文件都带名字）。
    let preview = crate::protocol::preview_text(&rec.kind, &rec.content);
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let tx = dbc.unchecked_transaction().map_err(|e| {
            crate::error_codes::coded(
                crate::error_codes::SEND_LOCAL_WRITE_FAILED,
                format!("本机没能写入自聊文件消息：{e}"),
            )
        })?;
        let projection = db::ConversationProjection::Touch {
            kind: "single",
            name: display_name,
            avatar,
            preview,
            // 自己发的消息不该让自己"有未读"（与 `insert_self_message` 同口径）
            unread_inc: 0,
        };
        db::persist_message_and_project_in_tx(&tx, &rec, &projection).map_err(|e| {
            crate::error_codes::coded(
                crate::error_codes::SEND_LOCAL_WRITE_FAILED,
                format!("本机没能写入自聊文件消息：{e}"),
            )
        })?;
        tx.commit().map_err(|e| {
            crate::error_codes::coded(
                crate::error_codes::SEND_LOCAL_WRITE_FAILED,
                format!("本机没能提交自聊文件消息：{e}"),
            )
        })?;
    }
    // 消息已提交 ⇒ 托管副本归消息所有，`Drop` 不再回收。
    staged.keep();
    let _ = s.app.emit("message-received", &crate::state::DeliveredMessageEvent { record: &rec, delivery: crate::state::MESSAGE_DELIVERY_LIVE, origin_ts: None });
    Ok(rec.msg_id)
}

/// 拖进来的路径先看一眼：给"确认后再发送"的弹窗用（名字、大小、是不是目录）。
///
/// 只读元数据，**不碰发送链路**：发送时后端仍会自己再校验一次（目录/不存在/不可读）。
/// 有界：一次最多 200 条、单条路径 4096 字节 —— 这条命令由前端按拖拽事件的载荷调用。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DropPathInfo {
    pub path: String,
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
}

/// `(async)` + `spawn_blocking`：函数体里是 `std::fs::metadata`（文件系统 IO）。
/// 同步命令会在 wry 的 IPC 回调里内联跑 ⇒ 读盘期间所有窗口一起卡死；
/// 而直接写成 `async fn` 又会把重活留在 tokio worker 上（两条判据各自钉着一半）。
#[tauri::command(async)]
pub async fn inspect_drop_paths(paths: Vec<String>) -> Vec<DropPathInfo> {
    tokio::task::spawn_blocking(move || inspect_drop_paths_blocking(paths))
        .await
        .unwrap_or_default()
}

fn inspect_drop_paths_blocking(paths: Vec<String>) -> Vec<DropPathInfo> {
    const MAX_PATHS: usize = 200;
    const MAX_PATH_LEN: usize = 4096;
    paths
        .into_iter()
        .take(MAX_PATHS)
        .filter(|p| !p.is_empty() && p.len() <= MAX_PATH_LEN)
        .map(|path| {
            let meta = std::fs::metadata(&path);
            let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            DropPathInfo {
                name: file::derive_file_name(&path),
                // 目录的 `len()` 是文件系统自己的记账（macOS 上实测 96），不是"这个文件夹多大"
                // ⇒ 明确给 0，别让界面把一个无意义的数显示成体积。
                size: if is_dir {
                    0
                } else {
                    meta.as_ref().map(|m| m.len()).unwrap_or(0)
                },
                is_dir,
                path,
            }
        })
        .collect()
}

/// 统一文件发送入口：当前稳定版统一走「直连 + 离线队列」。
/// 只要好友最终上线，文件就会在连接事件触发时自动补发，不再依赖不可达的中继路径。
#[tauri::command]
pub async fn send_file_auto(
    state: State<'_, Arc<AppState>>,
    friend_id: String,
    path: String,
    msg_id: Option<String>,
    local_id: Option<String>,
    display_name: Option<String>,
) -> Result<String, String> {
    let s = state.inner();
    // `msg_id` 给了 ⇒ 这是"转发一条已有消息"：路径必须归那条消息（SEC-01 同一判据）。
    // 不给 ⇒ 用户自己挑的文件（对话框里的选择就是授权），不拦。
    //
    // ⚠️ INV-P34：canonicalize 与 `owned_payload_rejection`（要拿 DB 锁）都是重活，
    // 整段进阻塞池 —— 留在 async 命令体里会占住 tokio worker（worker 棘轮实测 31→32）。
    let forward_msg_id = msg_id.clone();
    if let Some(msg_id) = msg_id {
        let s2 = s.clone();
        let path2 = path.clone();
        let peer2 = friend_id.clone();
        let rejected = tokio::task::spawn_blocking(move || -> Result<Option<&'static str>, String> {
            let requested = std::fs::canonicalize(&path2).map_err(|e| e.to_string())?;
            let code = owned_payload_rejection(&s2, &msg_id, &requested);
            if let Some(code) = code {
                s2.logger.warn(
                    "file",
                    format!("code={code} 拒绝转发 file={path2} msg={msg_id} peer={peer2}"),
                );
            }
            Ok(code)
        })
        .await
        .map_err(|e| format!("转发路径校验被线程池中断: {e}"))??;
        if rejected.is_some() {
            return Err(crate::error_codes::coded(
                crate::error_codes::FILE_NOT_OWNED_BY_MESSAGE,
                "这个文件不属于这条消息，已拒绝转发",
            ));
        }
    }
    send_file(
        state,
        friend_id,
        path,
        local_id,
        false,
        display_name,
        forward_msg_id.as_deref(),
    )
    .await
}

pub(crate) async fn send_file_auto_with_sticker(
    state: State<'_, Arc<AppState>>,
    friend_id: String,
    path: String,
    local_id: Option<String>,
) -> Result<String, String> {
    send_file(state, friend_id, path, local_id, true, None, None).await
}

/// 传输表快照（10-22 审计 R-18 的一处）：整读进阻塞池。
///
/// 前端每次文件活动后都会拉一回这条（`refreshTransfers`），且持着那唯一一条 db 连接的锁。
/// 挂在同步 `fn` 上的 `#[tauri::command(async)]` 不是豁免 —— 宏把函数体投进
/// `async_runtime::spawn`，跑的是 tokio worker（INV-P34 那段推导在 `helpers.rs`）。
///
/// DB-03 之后 `list_transfers` 本身是**有界**的（未完成 + 最近 N 条终态），
/// 所以这里不再随历史行数线性变慢；线程挪对这件事仍然保留。
#[tauri::command(async)]
pub async fn get_transfers(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<TransferInfo>, String> {
    let s = state.inner().clone();
    let s_db = s.clone();
    let mut list = tokio::task::spawn_blocking(move || -> Result<Vec<TransferInfo>, String> {
        let dbc = s_db.db.lock().unwrap_or_else(|e| e.into_inner());
        // A 档（INV-P36）：2026-11-02 拍板改成上抛 —— 折成空会让任务中心整张表凭空消失，
        // 与「今天没有传输」同形。留痕照打（节流不变），值不再假装是空表。
        match db::list_transfers(&dbc) {
            Ok(rows) => Ok(rows),
            Err(e) => {
                if crate::logging::log_throttled("transfer_ledger_read_failed", 300_000) {
                    // 用闭包自带的 `s_db`：`s` 在闭包外还要判链路，不能被 move 进来。
                    s_db.logger.warn(
                        "file",
                        format!("code=TRANSFER_LEDGER_READ_FAILED 传输台账读取失败，上抛给界面：{e}"),
                    );
                }
                Err(format!("传输台账读不出来：{e}"))
            }
        }
    })
    .await
    .map_err(|e| format!("传输表读取被线程池中断: {e}"))??;
    // 链路判据复用 `has_link`（就是 `flush_pending_files` 用的那一条），不另写一份：
    // “对方离线”和“队列记录丢失/重试耗尽”是两件事，前者只有内存链路知道。
    for row in &mut list {
        if row.direction == "send"
            && row.status == "pending"
            && row.blocked_reason.is_none()
            && !s.has_link(&row.peer_id).await
        {
            row.blocked_reason = Some("peer_offline".to_string());
        }
    }
    Ok(list)
}

// ---------------- 测试 ----------------
include!("files_tests.rs");
