// 职责边界：
// - 辅助工具：clipboard、媒体 present、文件预览路径解析
// - 所有"另存"写盘：排他创建、重名编号、失败清理的统一入口
// ---------------- 辅助 ----------------

/// 另存重名时最多尝试的编号：`文件名 (1)` … `文件名 (10000)`。
const SAVE_UNIQUE_ATTEMPTS: u32 = 10_000;

/// 另存目的地的基础文件名收口：只改 basename，不动用户选的目录。
///
/// 平台非法字符（Windows `< > : " / \ | ? *`、保留设备名、结尾点/空格）按
/// [`crate::private_fs::rewrite_for_local_platform`] 的唯一规则改写；非 UTF-8 文件名（Unix）
/// 原样放行。目的地是用户在原生保存对话框里选的完整路径，路径穿越不在这一层判断。
fn sanitize_save_destination(destination: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let Some(name) = destination.file_name() else {
        return Err("另存目的地缺少文件名".to_string());
    };
    let Some(name_str) = name.to_str() else {
        return Ok(destination.to_path_buf());
    };
    let safe = crate::private_fs::rewrite_for_local_platform(name_str)
        .ok_or_else(|| "另存目的地文件名不可用".to_string())?;
    if safe == name_str {
        Ok(destination.to_path_buf())
    } else {
        Ok(destination.with_file_name(safe))
    }
}

/// 第 `index` 个候选名：原名，或把 ` (n)` 插在**最后一个扩展名之前**。
/// `报价.v2.xlsx` → `报价.v2 (1).xlsx`；`README` → `README (1)`（与 `unique_path` 同规则）。
fn unique_save_candidate(
    destination: &std::path::Path,
    index: u32,
) -> Result<std::path::PathBuf, String> {
    if index == 0 {
        return Ok(destination.to_path_buf());
    }
    let Some(file_name) = destination.file_name() else {
        return Err("另存目的地缺少文件名".to_string());
    };
    let name_path = std::path::Path::new(file_name);
    let mut name = name_path
        .file_stem()
        .ok_or_else(|| "另存目的地文件名不可用".to_string())?
        .to_os_string();
    name.push(format!(" ({index})"));
    if let Some(ext) = name_path.extension() {
        name.push(".");
        name.push(ext);
    }
    Ok(destination.with_file_name(name))
}

/// 暂存文件清理：只有成功发布（硬链接 / 排他复制）后才离开作用域，无论成功失败都删暂存，
/// 崩溃最多留下一个 `.gosslan-save-*.tmp`，不会在最终文件名上留下半截文件。
struct StagedSaveCleanup {
    path: std::path::PathBuf,
}

impl Drop for StagedSaveCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// 把已经写完整并 fsync 的暂存文件发布到首个不存在的候选名（**永不覆盖**）。
///
/// 首选 `hard_link`：目标存在时原子失败 ⇒ 并发保存同一目的地时各自拿到不同编号；
/// 不支持硬链接的卷（FAT/exFAT、部分 Android FUSE）退回 `create_new` 排他创建再复制。
fn publish_staged_unique(
    staged: &std::path::Path,
    destination: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    use std::io::ErrorKind;
    let mut link_supported = true;
    for index in 0..=SAVE_UNIQUE_ATTEMPTS {
        let target = unique_save_candidate(destination, index)?;
        // 同名的是文件夹不是文件：不把它当成"重名文件"绕过，也不在它旁边造同名副本。
        if std::fs::symlink_metadata(&target).is_ok_and(|meta| meta.is_dir()) {
            return Err("另存目的地是一个文件夹".to_string());
        }
        if link_supported {
            match std::fs::hard_link(staged, &target) {
                Ok(()) => return Ok(target),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(_) => link_supported = false,
            }
        }
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(mut output) => {
                let copied = std::fs::File::open(staged)
                    .and_then(|mut input| std::io::copy(&mut input, &mut output))
                    .and_then(|_| output.sync_all());
                drop(output);
                if let Err(e) = copied {
                    let _ = std::fs::remove_file(&target);
                    return Err(format!("写入另存文件失败：{e}"));
                }
                return Ok(target);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("创建另存文件失败：{e}")),
        }
    }
    Err("同名文件过多，无法另存".to_string())
}

/// 通用的排他另存：先写完整暂存文件（成功后 fsync），再发布到不存在的候选名。
/// 读 `input` 失败 / 磁盘满 / 权限不足都不会在最终文件名上留下空文件或半截文件。
fn write_new_unique<R: std::io::Read>(
    mut input: R,
    destination: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let destination = sanitize_save_destination(destination)?;
    let staged_path = destination.with_file_name(format!(
        ".gosslan-save-{}.tmp",
        Uuid::new_v4()
    ));
    let mut staged = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&staged_path)
        .map_err(|e| format!("创建另存暂存文件失败：{e}"))?;
    let _cleanup = StagedSaveCleanup {
        path: staged_path.clone(),
    };
    let written = std::io::copy(&mut input, &mut staged).and_then(|_| staged.sync_all());
    drop(staged);
    written.map_err(|e| format!("写入另存文件失败：{e}"))?;
    publish_staged_unique(&staged_path, &destination)
}

/// 从已有文件另存（copy_file / save_media_as / 打开副本 / 发送 staging 共用）。
///
/// 先只读打开源文件再碰目的地：源不存在 / 不可读 / 不是普通文件时，连空文件都不会创建。
fn copy_file_unique(
    source: &std::path::Path,
    destination: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let input = std::fs::File::open(source).map_err(|e| format!("打开另存源文件失败：{e}"))?;
    let meta = input
        .metadata()
        .map_err(|e| format!("读取另存源文件信息失败：{e}"))?;
    if !meta.is_file() {
        return Err("只能另存普通文件".to_string());
    }
    write_new_unique(input, destination)
}

/// 将文件从 source 复制到 destination（用于"另存为"下载功能）。
///
/// `msg_id`：这条文件消息的 id。给了就必须满足「路径归这条消息」（SEC-01 的同一份判据，
/// 见 `commands/files.rs::owned_payload_rejection`）—— 消息内容里的 `path` 由**对端**写，
/// 不判就会变成"对端指定、本机复制任意文件"。不给只出现在用户自己挑文件的入口
/// （收藏副本 / 托管媒体 / 外链导出产物）—— 不给时也只放行托管范围内的可信来源，
/// 不把"没有 msg_id"变成任意本机文件都能被另存出去的旁路。
#[tauri::command(async)]
pub async fn copy_file(
    state: State<'_, Arc<AppState>>,
    source: String,
    destination: String,
    msg_id: Option<String>,
) -> Result<(), String> {
    let s = state.inner();
    let requested = std::fs::canonicalize(&source).map_err(|e| e.to_string())?;
    if let Some(msg_id) = msg_id.as_deref() {
        if let Some(code) = owned_payload_rejection(s, msg_id, &requested) {
            s.logger.warn(
                "file",
                format!("code={code} 拒绝另存为 source={source} msg={msg_id}"),
            );
            return Err(crate::error_codes::coded(
                crate::error_codes::FILE_NOT_OWNED_BY_MESSAGE,
                "这个文件不属于这条消息，已拒绝保存",
            ));
        }
    } else if !ownerless_copy_source_allowed(s, &requested) {
        s.logger.warn(
            "file",
            format!("code=OPEN_PATH_UNBOUND 拒绝无归属另存为 source={source}"),
        );
        return Err(crate::error_codes::coded(
            crate::error_codes::FILE_NOT_OWNED_BY_MESSAGE,
            "这个文件不属于这条消息，已拒绝保存",
        ));
    }
    // Android 的「另存为」对话框返回的是 content:// URI，std::fs::copy 写不了，
    // 必须经 ContentResolver（见 android_open::save_path / OpenWith.saveWith）。
    #[cfg(target_os = "android")]
    {
        if destination.starts_with("content://") {
            return crate::android_open::save_path(&source, &destination);
        }
    }
    // ⚠️ INV-P34：`#[tauri::command(async)]` 挂在**同步 fn** 上不是豁免 —— 宏把整个函数体
    // 放进 `async_runtime::spawn` 的 future 里（tauri-macros 2.6.3 `command/wrapper.rs:249` +
    // tauri 2.11.5 `ipc/mod.rs:375`），跑的是 tokio **worker**，和所有 async 开窗命令、网络任务同池；
    // 本仓 `lib_window_tests.rs:225` 那条守卫的自述也是这句。"另存为"拷的是任意大小的接收文件
    // ⇒ 600 MB 就把一个 worker 按在磁盘复制上数秒。这里只换执行线程，签名与错误出口一字未改。
    let copied = {
        let s = source.clone();
        let d = destination.clone();
        tokio::task::spawn_blocking(move || copy_file_unique(s.as_ref(), d.as_ref()))
            .await
            .unwrap_or_else(|e| Err(format!("另存复制任务被线程池中断: {e}")))
    };
    copied?;
    Ok(())
}

/// 无 `msg_id` 的另存来源白名单：只接受本应用托管范围内的文件（sent / favorites /
/// 当前与历史接收目录）以及外链导出产物，不把"没有 msg_id"变成任意本机文件都能被
/// 另存出去的旁路。收藏页没有消息归属（来源消息可能已撤回/删除）；Android 的
/// `openLocalFile` 把"打开"落到保存对话框时也不带 msg_id（接收文件仍在 downloads 内）。
fn ownerless_copy_source_allowed(s: &AppState, requested: &std::path::Path) -> bool {
    if let Ok(exports) = std::fs::canonicalize(s.cache_dir.join("exports")) {
        if is_export_artifact_path(&exports, requested) {
            return true;
        }
    }
    let downloads = s
        .downloads_dir
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let history = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        crate::user_dirs::parse_history(db::get_setting(
            &dbc,
            crate::user_dirs::RECEIVE_HISTORY_KEY,
        ))
    };
    let mut roots = vec![s.sent_dir.clone(), s.favorites_dir.clone(), downloads];
    roots.extend(history.into_iter().map(std::path::PathBuf::from));
    roots
        .iter()
        .any(|dir| std::fs::canonicalize(dir).is_ok_and(|root| requested.starts_with(&root)))
}

/// 把文件本体写入系统剪贴板（Windows CF_HDROP）。
/// 之后既可在资源管理器 / 桌面 Ctrl+V 粘贴出文件，也可粘贴回聊天框直接发送（微信式）。
#[tauri::command(async)]
pub async fn copy_file_to_clipboard(
    state: State<'_, Arc<AppState>>,
    path: String,
) -> Result<(), String> {
    let s = state.inner().clone();
    // 剪贴板是**系统级独占资源**：别的程序正开着它时这里会等（Windows 还带 10 次重试）⇒ 必须在阻塞池。
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        #[cfg(target_os = "windows")]
        {
            use clipboard_win::Setter;
            // 硬链接共享的托管文件（sent / favorites / downloads 及历史接收目录）不能把
            // 共享 inode 的路径直接交给剪贴板里的外部程序：先落一份独立副本，
            // 粘贴/外部编辑都不会改到聊天原件。
            let visible = clipboard_view_path(&s, &path)?;
            let visible = visible.to_string_lossy().into_owned();
            if !std::path::Path::new(&visible).is_file() {
                return Err(crate::error_codes::coded(
                    crate::error_codes::FILE_NOT_FOUND,
                    format!("文件不存在或不可访问：{path}"),
                ));
            }
            let _clip = clipboard_win::Clipboard::new_attempts(10)
                .map_err(|e| format!("无法访问系统剪贴板：{e}"))?;
            clipboard_win::formats::FileList
                .write_clipboard(&[visible.as_str()])
                .map_err(|e| format!("复制文件到剪贴板失败：{e}"))
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (&s, &path);
            Err("当前平台暂不支持复制文件到剪贴板".into())
        }
    })
    .await
    .map_err(|e| format!("剪贴板写入被线程池中断: {e}"))?
}

/// 读取剪贴板里的文件路径列表（CF_HDROP）。空列表表示剪贴板里没有真实文件
/// （截图 / 网页图片是位图数据，不是文件）。供输入框粘贴时区分「粘贴文件」与「粘贴图片」。
#[tauri::command(async)]
pub async fn read_clipboard_file_paths(
    app: tauri::AppHandle,
) -> Result<Vec<String>, String> {
    // 同 `copy_file_to_clipboard`：读剪贴板也可能被别的程序占住（这条在粘贴路径上，每按一次 Ctrl+V 打一次）。
    tokio::task::spawn_blocking(move || read_clipboard_file_paths_blocking(app))
        .await
        .map_err(|e| format!("剪贴板读取被线程池中断: {e}"))
}

fn read_clipboard_file_paths_blocking(app: tauri::AppHandle) -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
        let _ = app;
        // 读不到（格式不符 / 被占用）一律按"无文件"处理，前端回退到图片粘贴分支。
        let paths: Vec<String> =
            clipboard_win::get_clipboard(clipboard_win::formats::FileList).unwrap_or_default();
        paths
    }
    #[cfg(target_os = "macos")]
    {
        macos_clipboard_file_paths_on_main_thread(&app)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = app;
        Vec::new()
    }
}

/// 纯解析：只接受存在且 canonicalize 后仍是普通文件的 URL 路径，去重并保持首次顺序。
/// 目录、失效路径、非 file URL 都在这里被剔除。
#[cfg(any(target_os = "macos", test))]
fn normalize_clipboard_file_paths(paths: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for path in paths {
        let Ok(file) = std::fs::canonicalize(&path) else {
            continue;
        };
        if !file.is_file() {
            continue;
        }
        let Some(key) = file.to_str().map(str::to_string) else {
            continue;
        };
        if seen.insert(key.clone()) {
            out.push(key);
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn macos_clipboard_file_paths_on_main_thread(app: &tauri::AppHandle) -> Vec<String> {
    use std::sync::mpsc;
    use std::time::Duration;

    let read_urls = || {
        // SAFETY: generalPasteboard/pasteboardItems 只在 AppKit 主线程读取。
        unsafe {
            let pasteboard: objc2::rc::Retained<objc2::runtime::NSObject> =
                objc2::msg_send![objc2::class!(NSPasteboard), generalPasteboard];
            let items: objc2::rc::Retained<objc2_foundation::NSArray<objc2::runtime::NSObject>> =
                objc2::msg_send![&*pasteboard, pasteboardItems];
            let file_type = objc2_foundation::NSString::from_str("public.file-url");
            let mut paths = Vec::new();
            for index in 0..items.count() {
                let item = items.objectAtIndex(index);
                let Some(data): Option<objc2::rc::Retained<objc2_foundation::NSData>> =
                    objc2::msg_send![&*item, dataForType: &*file_type]
                else {
                    continue;
                };
                let bytes = data.to_vec();
                let Ok(text) = std::str::from_utf8(&bytes) else {
                    continue;
                };
                let Some(url) = objc2_foundation::NSURL::URLWithString(
                    &objc2_foundation::NSString::from_str(text),
                ) else {
                    continue;
                };
                if url.isFileURL() {
                    if let Some(path) = url.path() {
                        paths.push(path.to_string());
                    }
                }
            }
            paths
        }
    };

    let is_main = unsafe { objc2::msg_send![objc2::class!(NSThread), isMainThread] };
    if is_main {
        return normalize_clipboard_file_paths(read_urls());
    }

    let (tx, rx) = mpsc::channel();
    let app = app.clone();
    if app
        .run_on_main_thread(move || {
            let _ = tx.send(read_urls());
        })
        .is_err()
    {
        return Vec::new();
    }
    rx.recv_timeout(Duration::from_secs(3))
        .ok()
        .map(normalize_clipboard_file_paths)
        .unwrap_or_default()
}

#[tauri::command(async)]
pub async fn normalize_heic_path(app: tauri::AppHandle, path: String) -> Result<String, String> {
    tokio::task::spawn_blocking(move || normalize_heic_path_blocking(app, path))
        .await
        .map_err(|e| format!("HEIC 转换被线程池中断: {e}"))?
}

fn normalize_heic_path_blocking(
    app: tauri::AppHandle,
    path: String,
) -> Result<String, String> {
    #[cfg(target_os = "macos")]
    {
        let source = std::path::Path::new(&path);
        if !crate::macos_heic::is_heic_path(source) {
            return Ok(path);
        }
        let cache = heic_cache_dir(&app)?;
        let output = crate::macos_heic::convert_heic_to_jpeg(source, &cache)
            .map_err(|e| e.to_string())?;
        Ok(output.to_string_lossy().into_owned())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        let is_heic = std::path::Path::new(&path)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "heic" | "heif"));
        if is_heic {
            Err("当前系统不支持 HEIC/HEIF 转码，请先转换为 JPEG/PNG".into())
        } else {
            Ok(path)
        }
    }
}

#[cfg(target_os = "macos")]
fn heic_cache_dir(app: &tauri::AppHandle) -> Result<std::path::PathBuf, String> {
    let dir = app
        .path()
        .app_cache_dir()
        .map_err(|e| format!("无法定位应用缓存目录: {e}"))?
        .join("heic-conversions");
    std::fs::create_dir_all(&dir).map_err(|e| format!("无法创建 HEIC 缓存目录: {e}"))?;
    Ok(dir)
}

#[tauri::command(async)]
pub async fn convert_heic_data_url(
    app: tauri::AppHandle,
    data_url: String,
) -> Result<String, String> {
    tokio::task::spawn_blocking(move || convert_heic_data_url_blocking(app, data_url))
        .await
        .map_err(|e| format!("HEIC 转换被线程池中断: {e}"))?
}

fn convert_heic_data_url_blocking(
    app: tauri::AppHandle,
    data_url: String,
) -> Result<String, String> {
    use base64::Engine as _;
    let (meta, payload) = data_url
        .split_once(',')
        .ok_or_else(|| "HEIC data URL 格式无效".to_string())?;
    let meta = meta.to_ascii_lowercase();
    if !(meta.starts_with("data:image/heic") || meta.starts_with("data:image/heif"))
        || !meta.ends_with(";base64")
    {
        return Err("不是 HEIC/HEIF base64 data URL".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload)
        .map_err(|e| format!("HEIC base64 解码失败: {e}"))?;
    if bytes.len() as u64 > MAX_OUTGOING_IMAGE_BYTES {
        return Err(crate::error_codes::coded(
            crate::error_codes::IMAGE_TOO_LARGE,
            format!("HEIC 图片过大（{} 字节）", bytes.len()),
        ));
    }
    #[cfg(target_os = "macos")]
    {
        let root = app
            .path()
            .app_data_dir()
            .map_err(|e| format!("无法定位应用数据目录: {e}"))?;
        let cache = heic_cache_dir(&app)?;
        let dir = root
            .join("heic-tmp")
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("无法创建 HEIC 临时目录: {e}"))?;
        let result = (|| {
            let source = dir.join("input.heic");
            std::fs::write(&source, &bytes)
                .map_err(|e| format!("无法写入 HEIC 临时文件: {e}"))?;
            let output = crate::macos_heic::convert_heic_to_jpeg(&source, &cache)
                .map_err(|e| format!("HEIC 转 JPEG 失败: {e}"))?;
            let jpeg = std::fs::read(output)
                .map_err(|e| format!("无法读取转换后的 JPEG: {e}"))?;
            Ok(format!(
                "data:image/jpeg;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(jpeg)
            ))
        })();
        let _ = std::fs::remove_dir_all(&dir);
        result
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, bytes);
        Err("当前系统不支持 HEIC/HEIF 转码，请先转换为 JPEG/PNG".into())
    }
}

/// 将 base64 数据写入目标路径（用于图片消息"另存为"：前端把 dataURL 解出 base64 传回）。
///
/// 解码 + 整文件写盘都不许留在 tokio worker 上（10-22 审计 R-18 同族；`copy_file` 已按这条改过，
/// 推导见上面那段 INV-P34）。这条的体积**没有上限**：前端解多大我们就写多大。
#[tauri::command(async)]
pub async fn save_data_file(base64_data: String, destination: String) -> Result<(), String> {
    tokio::task::spawn_blocking(move || save_data_file_blocking(base64_data, destination))
        .await
        .unwrap_or_else(|e| Err(format!("另存写入被线程池中断: {e}")))
}

fn save_data_file_blocking(base64_data: String, destination: String) -> Result<(), String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64_data.as_bytes())
        .map_err(|e| e.to_string())?;
    // 体积闸（审计 P1 #10）：这条是**图像另存**的字节通道（base64 经 IPC，1.33× 放大，
    // 解码后又是一份）⇒ 不设上限时单次 IPC 可申请数百 MB，`panic = "abort"` 下 OOM 直接杀进程。
    // 与粘贴图片同一上限、同一常量（它本来就只服务图片另存）。
    if bytes.len() as u64 > MAX_OUTGOING_IMAGE_BYTES {
        return Err(crate::error_codes::coded(
            crate::error_codes::IMAGE_TOO_LARGE,
            format!(
                "图片过大（{} 字节，上限 {} 字节），未保存",
                bytes.len(),
                MAX_OUTGOING_IMAGE_BYTES
            ),
        ));
    }
    // Android：目标可能是 content:// URI，std::fs::write 写不了，走 ContentResolver。
    #[cfg(target_os = "android")]
    {
        if destination.starts_with("content://") {
            return crate::android_open::save_bytes(&bytes, &destination);
        }
    }
    // 与文件另存同一个排他写入口：不覆盖同名、重名自动编号、失败不留半截/空文件。
    write_new_unique(
        std::io::Cursor::new(bytes.as_slice()),
        std::path::Path::new(&destination),
    )?;
    Ok(())
}

/// 按 `msg_id` / `cid` 把本机媒体另存到用户选择的目的地。
///
/// 与 `save_data_file` 的区别：这条**不经过 base64 IPC** —— 源文件本来就在后端
/// （接收落盘 / 自选发送 / content store），前端只需要给出"哪一条"和"存到哪"。
/// 大图另存时省掉 JS 堆里的 base64 与 JSON 载荷；Android 的 `content://` 目的地
/// 复用 `copy_file` 已经验证过的 ContentResolver 分支。
#[tauri::command(async)]
pub async fn save_media_as(
    state: State<'_, Arc<AppState>>,
    msg_id: Option<String>,
    cid: Option<String>,
    destination: String,
) -> Result<(), String> {
    let s = state.inner();
    let source = if let Some(id) = msg_id.as_deref() {
        match resolve_media_path(s, id) {
            MediaPath::Present(p) => *p,
            MediaPath::Unknown(e) => {
                return Err(crate::error_codes::coded_if_uncoded(
                    crate::error_codes::FILE_PATH_UNRESOLVED,
                    e,
                ))
            }
            MediaPath::Gone => {
                return Err(crate::error_codes::coded(
                    crate::error_codes::FILE_NOT_FOUND,
                    "文件不存在",
                ))
            }
        }
    } else if let Some(cid) = cid.as_deref() {
        let path = {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            crate::content::store::find_local_path(&dbc, cid)
        }
        .ok_or_else(|| {
            crate::error_codes::coded(crate::error_codes::FILE_NOT_FOUND, "文件不存在")
        })?;
        let file = std::fs::canonicalize(&path).map_err(|e| e.to_string())?;
        if !file.is_file() {
            return Err(crate::error_codes::coded(
                crate::error_codes::FILE_NOT_FOUND,
                "文件不存在",
            ));
        }
        file
    } else {
        return Err(crate::error_codes::coded(
            crate::error_codes::IMAGE_SOURCE_MISSING,
            "缺少图片来源",
        ));
    };
    // 图片另存同样是"对端可控路径"出口：给了 msg_id 就必须回绑同一条消息的台账，
    // 与打开/保存文件/转发共用 `owned_payload_rejection` 那一份判据。
    if let Some(id) = msg_id.as_deref() {
        if let Some(code) = owned_payload_rejection(s, id, &source) {
            s.logger.warn(
                "file",
                format!("code={code} 拒绝另存媒体 source={} msg={id}", source.display()),
            );
            return Err(crate::error_codes::coded(
                crate::error_codes::FILE_NOT_OWNED_BY_MESSAGE,
                "这个文件不属于这条消息，已拒绝保存",
            ));
        }
    }

    #[cfg(target_os = "android")]
    {
        if destination.starts_with("content://") {
            return crate::android_open::save_path(&source.to_string_lossy(), &destination);
        }
    }
    let (src, dst) = (source, destination);
    tokio::task::spawn_blocking(move || copy_file_unique(&src, std::path::Path::new(&dst)))
        .await
        .unwrap_or_else(|e| Err(format!("另存任务被线程池中断: {e}")))
        .map(|_| ())
}

/// 解析 `msg_id` 指向的本地媒体文件的结果。
///
/// 由 `read_file_preview` 与 `media_present` 共用，避免出现第二份路径解析实现
/// （安全边界必须只有一处）。
enum MediaPath {
    /// 文件存在且通过安全校验。
    Present(Box<PathBuf>),
    /// 查不到这条消息 / 元数据缺路径 / 路径未通过安全校验 —— **无法判断**媒体是否还在。
    /// 尚未落库的乐观消息会落到这里，因此调用方不能据此断言"已被清理"。
    /// 附带面向用户的错误文案。
    Unknown(String),
    /// 消息记录里的路径已解析不到文件 —— 已被「存储清理」删除。
    Gone,
}

/// 校验并解析 `msg_id` 的媒体路径。
///
/// 安全边界：路径必须落在 downloads 目录内（接收方文件），或该消息由本机发出
/// （发送方自选的文件）——两者都不允许对端通过消息内容诱导读取本机任意路径。
fn resolve_media_path(s: &AppState, msg_id: &str) -> MediaPath {
    let Some((sender_id, content)) =
        db::get_message_preview_source(&s.db.lock().unwrap_or_else(|e| e.into_inner()), msg_id)
    else {
        return MediaPath::Unknown(crate::error_codes::coded(
            crate::error_codes::MSG_NOT_FOUND,
            "消息不存在",
        ));
    };
    let Some(path) = serde_json::from_str::<serde_json::Value>(&content)
        .ok()
        .and_then(|v| {
            v.get("path")
                .and_then(|p| p.as_str())
                .map(|p| p.to_string())
        })
    else {
        return MediaPath::Unknown("元数据缺少路径".to_string());
    };

    // msg_id → transfer_id：接收侧单聊是 file-{id}，群文件是 gfile-{id}。
    let transfer_id = msg_id
        .strip_prefix("file-")
        .or_else(|| msg_id.strip_prefix("gfile-"));
    let in_flight = transfer_id
        .map(|tid| {
            s.file_receivers.lock_key(tid).contains_key(tid)
                || s.group_file_receivers.lock_key(tid).contains_key(tid)
        })
        .unwrap_or(false);
    let Ok(file) = std::fs::canonicalize(&path) else {
        // **文件还没落盘 ≠ 已被清理**：接收方在 FileDone 之前写的是 <transfer_id>.part，
        // final 路径尚不存在。若这里报 Gone，前端会把"正在接收的图片"标成「已被清理」并
        // 缓存下来，从此再也不会重读（真机：图片时好时坏、要重发才出来）。
        // 在途 ⇒ 报 Unknown，让前端保持"加载中"，等 FileDone 落盘后再读。
        return if in_flight {
            MediaPath::Unknown("仍在接收".to_string())
        } else {
            MediaPath::Gone
        };
    };
    let under_downloads = std::fs::canonicalize(
        s.downloads_dir
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_path(),
    )
    .map(|dir| file.starts_with(dir))
    .unwrap_or(false);
    if !under_downloads && sender_id != s.device_id {
        return MediaPath::Unknown("路径越权".to_string());
    }
    match std::fs::metadata(&file) {
        Ok(meta) if meta.is_file() => MediaPath::Present(Box::new(file)),
        Ok(_) => MediaPath::Unknown("非普通文件".to_string()),
        Err(_) => MediaPath::Gone,
    }
}

/// 媒体是否**仍在本机**（未被存储清理删除）。
///
/// 前端据此把"已被清理"的消息渲染成明确提示，而不是一个空白/裂开的图片框——后者
/// 会让人误以为是对端发来的文件本身有问题。只有能确定「文件已被删除」时才返回 `false`；
/// 查不到消息（例如尚未落库的乐观消息）一律按"存在"处理，绝不能把在途消息误标成已清理。
#[tauri::command(async)]
pub async fn media_present(state: State<'_, Arc<AppState>>, msg_id: String) -> Result<bool, String> {
    let s = state.inner().clone();
    // 每一条媒体气泡渲染都可能问到它 ⇒ 这次 stat 不该留在 worker 上（审计 R-18）。
    tokio::task::spawn_blocking(move || -> Result<bool, String> {
        Ok(media_present_from(resolve_media_path(&s, &msg_id)))
    })
    .await
    .map_err(|e| format!("媒体副本检查被线程池中断: {e}"))?
}

/// 三态 → 布尔的**唯一**映射（F-PLF-014 的极性判据）。
///
/// 极性是刻意不对称的：只有**能确定**「文件已被删除」（`Gone`）才返回 `false`；
/// `Unknown`（查不到消息 / 元数据缺路径 / 路径没过安全校验）必须按「可能还在」处理 ——
/// 反过来会把"这次没查到"画成"文件没了"，用户看到的是不可逆的假事实。
fn media_present_from(path: MediaPath) -> bool {
    !matches!(path, MediaPath::Gone)
}

/// 批量探测若干**绝对路径**是否仍是「本机存在的普通文件」（J3-5，旅程走查 2026-11-20）。
///
/// 面板（群文件 / 收藏）的列表行没有 `media_present` 那条 msg_id 反查链路：收藏副本是
/// 收藏时拷出来的独立路径（`FavoriteEntry.media_path`），群文件行走 `GroupFileEntry.local_path`
/// —— 按 msg_id 问只会问到**原消息**的附件，原附件还在不代表收藏副本还在（反之亦然），
/// 那样的探测会把「副本已被清理」的行画成可用，用户点开才报错。
///
/// 安全口径与 [`resolve_media_path`] 对齐：路径 `canonicalize` 后必须落在
/// `downloads_dir` 之下，越权 / 不存在 / 非普通文件一律 `false`（canonicalize 本身
/// 对不存在的路径返回 Err ⇒ 直接 false，正是「已不可用」要的答案）。
///
/// 返回与入参**等长同序**的布尔数组（索引对齐，前端不用再拼 map）。
///
/// ⚠️ 每条都是一次 stat，面板几十项一批 ⇒ 必须离开 async worker
/// （与 [`media_present`] 同一条规矩，审计 R-18）。
#[tauri::command(async)]
pub async fn files_present(
    state: State<'_, Arc<AppState>>,
    paths: Vec<String>,
) -> Result<Vec<bool>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<Vec<bool>, String> {
        // ⚠️ 白名单必须包含**历史上用过的接收目录**（2026-11-21 用户发现的真缺陷）：
        // 只认当前目录时，用户改过接收目录之后，旧目录里仍在的文件全被判「不在本机」
        // —— 群文件面板因此给它们打上"已不在本机"并拦住打开入口，而文件其实还在盘上。
        //
        // 目录**不可达不算"全部不在"的静默分支**：留痕后跳过（棘轮 B4-F1：`.ok()` 把失败
        // 变成"没有过这次检查"，连痕迹都不留）。
        let mut roots: Vec<std::path::PathBuf> = Vec::new();
        let current = s
            .downloads_dir
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        match std::fs::canonicalize(&current) {
            Ok(dir) => roots.push(dir),
            Err(e) => s.logger.warn(
                "file",
                format!("downloads 目录不可达，存在性探测按全部不在处理: {e}"),
            ),
        }
        // 历史目录：读库是在阻塞池里做的（本函数体在 `spawn_blocking` 内），不会卡主线程。
        let history = {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            crate::user_dirs::parse_history(crate::db::get_setting(
                &dbc,
                crate::user_dirs::RECEIVE_HISTORY_KEY,
            ))
        };
        for old in history {
            if let Ok(dir) = std::fs::canonicalize(&old) {
                if !roots.iter().any(|d| d == &dir) {
                    roots.push(dir);
                }
            }
        }
        Ok(paths
            .iter()
            .map(|p| match std::fs::canonicalize(p) {
                Ok(file) => roots.iter().any(|d| file.starts_with(d)) && file.is_file(),
                Err(_) => false,
            })
            .collect())
    })
    .await
    .map_err(|e| format!("文件存在性检查被线程池中断: {e}"))?
}

/// 读取附件预览内容（原始字节，不走 base64 IPC）。
///
/// 按 `msg_id` 反查记录里的本地 `path` 再读，前端据此渲染图片（→Blob/objectURL）
/// 或代码（→TextDecoder）。安全边界见 [`resolve_media_path`]。
/// 超过 `max_bytes` 返回 "TOO_LARGE"，由前端回退文件卡片；文件已被清理返回
/// "文件不存在"，由前端渲染成「已清理」占位。
#[tauri::command]
pub async fn read_file_preview(
    state: State<'_, Arc<AppState>>,
    msg_id: String,
    max_bytes: u64,
) -> Result<tauri::ipc::Response, String> {
    let s = state.inner().clone();
    // 预览最大 15MiB：`canonicalize` 与 `read` 可能落在慢盘/网络盘上，
    // 必须离开 async worker（与导出、整份哈希同一条规矩）。
    tauri::async_runtime::spawn_blocking(move || -> Result<tauri::ipc::Response, String> {
        let max_bytes = max_bytes.min(15 * 1024 * 1024);
        let file = match resolve_media_path(&s, &msg_id) {
            MediaPath::Present(p) => *p,
            MediaPath::Unknown(e) => {
                return Err(crate::error_codes::coded_if_uncoded(
                    crate::error_codes::FILE_PATH_UNRESOLVED,
                    e,
                ))
            }
            MediaPath::Gone => {
                return Err(crate::error_codes::coded(
                    crate::error_codes::FILE_NOT_FOUND,
                    "文件不存在",
                ))
            }
        };
        let meta = std::fs::metadata(&file).map_err(|e| e.to_string())?;
        if meta.len() > max_bytes {
            return Err("TOO_LARGE".to_string());
        }
        let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
        Ok(tauri::ipc::Response::new(bytes))
    })
    .await
    .map_err(|e| format!("预览读取任务失败：{e}"))?
}

// ---------------- 气泡缩略图 ----------------

/// 气泡缩略图的**最大**目标边长（px）。
///
/// 具体用多少由前端按 `devicePixelRatio` 算（气泡最大显示 288 CSS px ⇒ 1.25x 屏要 360、
/// 2x 屏才要 576 但这里封顶 416），后端只做 `[MIN, MAX]` 夹取。
/// 为什么值得按 DPR 取：图片解码内存按边长平方走，1x 屏用 416 等于白占 2–4 倍。
const BUBBLE_THUMB_EDGE_MAX: u32 = 416;
/// 缩略图边长下限：再小在 2x 屏上会明显糊（208 CSS px × 0.5x 的极端低分屏也够用）。
const BUBBLE_THUMB_EDGE_MIN: u32 = 96;

/// 缩略图 JPEG 质量：208px 宽下 80 与 90 肉眼无差，体积约差一倍。
const BUBBLE_THUMB_QUALITY: u8 = 80;

/// 缩略图磁盘缓存总预算：超过才按 mtime 从旧到新删（缩略图 ~10–40 KB，64 MiB 够放几千张）。
const THUMB_CACHE_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// 原图上限：与 `read_file_preview` 同一口径（后端 `IMAGE_PREVIEW_MAX_BYTES` 对账）。
const THUMB_SOURCE_MAX_BYTES: u64 = 15 * 1024 * 1024;

/// 只有这些扩展名走"后端缩略图"。
///
/// GIF/WebP 刻意排除：它们是可能的**动图**，缩成一帧 JPEG 会静默把动画杀掉。
/// 排除后前端回退到旧路径（原图 + 浏览器侧压缩，实测 `thumbnailBytes` 对动图本来就是原样返回）。
fn bubble_thumb_eligible(path: &std::path::Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .as_deref(),
        Some("jpg" | "jpeg" | "png" | "bmp" | "tif" | "tiff")
    )
}

/// 请求的边长夹到 `[MIN, MAX]`（前端传 DPR 换算值；坏值/0 一律夹到边界，不 panic）。
fn bubble_thumb_edge(requested: u32) -> u32 {
    requested.clamp(BUBBLE_THUMB_EDGE_MIN, BUBBLE_THUMB_EDGE_MAX)
}

/// 缩略图缓存文件名：`<msg_id>-<mtime_ms>-<len>-<edge>.jpg`。
///
/// 为什么不只用 `msg_id`：同一条消息的图可能在续传/重发后被替换成新文件，键里带上
/// `mtime + len` 让旧缩略图自然失效（旧文件由预算清理回收，不需要精确删除）。
/// 为什么带 `edge`：同一张图在 1x 与 1.25x 屏上需要的尺寸不同，不带就会互相顶掉/串用。
fn bubble_thumb_cache_name(msg_id: &str, mtime_ms: u128, len: u64, edge: u32) -> String {
    format!("{msg_id}-{mtime_ms}-{len}-{edge}.jpg")
}

/// 缩略图缓存超预算时按 mtime 从旧到新删，直到回到预算内；不超预算时**不扫盘**。
fn prune_thumb_cache(dir: &std::path::Path, max_bytes: u64) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, u64, std::path::PathBuf)> = Vec::new();
    let mut total = 0u64;
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_file() {
            continue;
        }
        total += meta.len();
        files.push((
            meta.modified().unwrap_or(std::time::UNIX_EPOCH),
            meta.len(),
            entry.path(),
        ));
    }
    if total <= max_bytes {
        return;
    }
    files.sort_by_key(|(t, _, _)| *t);
    for (_, len, path) in files {
        if total <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

/// 读一条图片消息的**气泡缩略图**（小 JPEG 字节），在 Rust 侧解码/缩放/编码并落盘缓存。
///
/// 为什么要有这条命令：前端为了一张 208px 的气泡图，原本要先把**原图**（可能 4K、几 MB）
/// 整个读进界面进程、再解码、再重编码。2026-12-08 实测：打开 58 张图的群并滚动三圈，
/// 界面进程 +130 MB、GPU +66 MB，而 JS 堆只 +12.6 MB ⇒ 大头是原图解码/光栅，不在 JS 对象图。
/// 缩略图在 Rust 侧只解一次、只传几十 KB 过 IPC，界面进程不再碰原图。
///
/// `max_edge` 由前端按 `devicePixelRatio` 换算（气泡最大显示 288 CSS px），后端夹到
/// `[96, 416]`：1x 屏不该按 2x 屏的尺寸解码（内存按边长平方走）。
///
/// 失败一律回 `Err`（非 jpg/png、解码失败、路径不可达……）：前端必须回退到旧路径，
/// **绝不因为缩略图失败而不显示图**。
#[tauri::command]
pub async fn read_image_thumb(
    state: State<'_, Arc<AppState>>,
    msg_id: String,
    max_edge: u32,
) -> Result<tauri::ipc::Response, String> {
    let edge = bubble_thumb_edge(max_edge);
    let s = state.inner().clone();
    tauri::async_runtime::spawn_blocking(move || -> Result<tauri::ipc::Response, String> {
        let file = match resolve_media_path(&s, &msg_id) {
            MediaPath::Present(p) => *p,
            MediaPath::Unknown(e) => {
                return Err(crate::error_codes::coded_if_uncoded(
                    crate::error_codes::FILE_PATH_UNRESOLVED,
                    e,
                ))
            }
            MediaPath::Gone => {
                return Err(crate::error_codes::coded(
                    crate::error_codes::FILE_NOT_FOUND,
                    "文件不存在",
                ))
            }
        };
        if !bubble_thumb_eligible(&file) {
            return Err("THUMB_UNSUPPORTED".to_string());
        }
        let meta = std::fs::metadata(&file).map_err(|e| e.to_string())?;
        if meta.len() > THUMB_SOURCE_MAX_BYTES {
            return Err("TOO_LARGE".to_string());
        }
        let dir = s.cache_dir.join("bubble-thumbs");
        std::fs::create_dir_all(&dir).map_err(|e| format!("缩略图目录创建失败：{e}"))?;
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let cache = dir.join(bubble_thumb_cache_name(&msg_id, mtime_ms, meta.len(), edge));
        if let Ok(hit) = std::fs::read(&cache) {
            if !hit.is_empty() {
                return Ok(tauri::ipc::Response::new(hit));
            }
        }
        let bytes = std::fs::read(&file).map_err(|e| e.to_string())?;
        match encode_bubble_thumb(&bytes, edge)? {
            // 原图本来就小：直接回原字节（不写缓存 —— 缓存只存缩略图）。
            None => Ok(tauri::ipc::Response::new(bytes)),
            Some(out) => {
                // 写盘失败不影响本次返回（下次重算一次即可，不能因为缓存坏了就不显示图）。
                let _ = std::fs::write(&cache, &out);
                prune_thumb_cache(&dir, THUMB_CACHE_MAX_BYTES);
                Ok(tauri::ipc::Response::new(out))
            }
        }
    })
    .await
    .map_err(|e| format!("缩略图任务失败：{e}"))?
}

/// 把原图字节缩成气泡缩略图（纯函数：不碰文件系统、不碰 IPC，便于单测）。
///
/// `edge` 已经由 [`bubble_thumb_edge`] 夹过 `[MIN, MAX]`。
/// `Ok(None)` = 原图本来就够小，不该缩（调用方直接回原字节；缩了只会糊）。
/// `Err` = 解码/编码失败（动图格式没开 feature、坏字节……）⇒ 前端回退旧路径。
fn encode_bubble_thumb(bytes: &[u8], edge: u32) -> Result<Option<Vec<u8>>, String> {
    let img = image::load_from_memory(bytes).map_err(|e| format!("缩略图解码失败：{e}"))?;
    if img.width() <= edge && img.height() <= edge {
        return Ok(None);
    }
    let thumb = img.thumbnail(edge, edge);
    // PNG 可能带 alpha；JPEG 没有 alpha 通道 ⇒ 先按白底合成，否则透明区域会变黑。
    // （不能用 `imageops::overlay`：它要求 bottom/top 像素类型相同，RgbImage vs RgbaImage 会 E0271。）
    let rgba = thumb.to_rgba8();
    let mut canvas = image::RgbImage::new(rgba.width(), rgba.height());
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = px[3] as u16;
        let blend = |c: u8| -> u8 { (((c as u16) * a + 255 * (255 - a)) / 255) as u8 };
        canvas.put_pixel(x, y, image::Rgb([blend(px[0]), blend(px[1]), blend(px[2])]));
    }
    let mut out: Vec<u8> = Vec::new();
    image::DynamicImage::ImageRgb8(canvas)
        .write_to(
            &mut std::io::Cursor::new(&mut out),
            image::ImageOutputFormat::Jpeg(BUBBLE_THUMB_QUALITY),
        )
        .map_err(|e| format!("缩略图编码失败：{e}"))?;
    Ok(Some(out))
}

// ---------------- peer 投递槽位闸门 ----------------

/// 「该 peer 正在跑投递任务」的登记表
/// （`AppState::file_sending` 与 `AppState::group_file_sending` 都是它）。
pub(crate) type PeerSendSet = std::sync::Mutex<std::collections::HashSet<String>>;

/// 抢占一个 peer 的投递槽位。
/// `true` = 抢到，调用方要么把 [`PeerSendGuard`] 送进任务、要么自己走
/// [`release_peer_send`] 归还；`false` = 已有任务在跑，直接返回并保持 pending。
pub(crate) fn mark_peer_sending(set: &PeerSendSet, peer: &str) -> bool {
    set.lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(peer.to_string())
}

/// 归还槽位（早退路径用；任务体的归还交给 [`PeerSendGuard`] 的 Drop）。
pub(crate) fn release_peer_send(set: &PeerSendSet, peer: &str) {
    set.lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(peer);
}

/// 槽位的 RAII 持有者。
///
/// 为什么必须有它：1:1 与群文件两条投递循环原先都把 `remove` 手写在 spawn 体的**末尾**，
/// 而体里任何一次 panic（含被 drop）都会跳过它 ⇒ 这个 peer 之后所有文件永远抢不到槽位，
/// 界面只停在「发送中 0%」且不报任何错。守卫在正常结束 / panic 展开 / future 被 drop
/// 三种出口都会归还（同层里 `DialGuard`、`WireLedger` 是同一族先例）。
pub(crate) struct PeerSendGuard<'a> {
    set: &'a PeerSendSet,
    peer: String,
}

impl<'a> PeerSendGuard<'a> {
    /// 接管一个**已抢占**的槽位（不与 `mark_peer_sending` 重复 insert）。
    pub(crate) fn new(set: &'a PeerSendSet, peer: &str) -> Self {
        Self {
            set,
            peer: peer.to_string(),
        }
    }
}

impl Drop for PeerSendGuard<'_> {
    fn drop(&mut self) {
        release_peer_send(self.set, &self.peer);
    }
}

// ---------------- 测试 ----------------
include!("helpers_tests.rs");
