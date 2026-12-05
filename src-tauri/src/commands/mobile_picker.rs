// 职责边界：
// - 移动端 content:// URI 落地到应用私有目录
// - Android 相册/文件选择器回调
// ---------------- 移动端文件选择：content:// 必须"落地"成真实文件 ----------------

/// 从 `content://` URI 里尽力取出**真实文件名**（含扩展名）。
///
/// - external-storage / documents 提供者会把相对路径编码进 URI
///   （`…/document/primary%3ADownload%2Freport.pdf`）⇒ 解出来就是 `report.pdf`；
/// - MediaStore（相册）只给数字 id（`…/images/media/1000000033`）⇒ 拿不到名字，
///   返回 `None`，由调用方按**内容嗅探**补一个（见 [`sniff_media_ext`]）。
///
/// 纯函数：主机上可直接单测（真机行为无法在无设备环境验证，规则必须先钉住）。
pub fn name_from_content_uri(uri: &str) -> Option<String> {
    let after_scheme = uri.split_once("://").map(|(_, rest)| rest).unwrap_or(uri);
    let last = after_scheme.rsplit('/').next()?;
    // 百分号解码（`%2F` → `/`、`%3A` → `:`），只处理这两种 + 空格，够用且不做过度解码
    let decoded = last
        .replace("%2F", "/")
        .replace("%2f", "/")
        .replace("%3A", ":")
        .replace("%3a", ":")
        .replace("%20", " ");
    // `primary:Download/report.pdf` ⇒ 取最后一段
    let candidate = decoded
        .rsplit(['/', ':'])
        .next()
        .unwrap_or(&decoded)
        .to_string();
    // 必须是"像文件名"的东西：有点、有扩展名、长度合理、不含危险字符
    let ok = candidate.len() > 3
        && candidate.len() <= 180
        && candidate.contains('.')
        && !candidate.starts_with('.')
        && candidate
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_. ()[]（）【】".contains(c));
    if ok {
        Some(candidate)
    } else {
        None
    }
}

/// 按**文件头**判断媒体类型（拿不到扩展名时用）。
///
/// 为什么按内容而不是扩展名：Android 相册给的 URI 没有文件名，
/// 而"从相册选图片"必须发成**图片**消息（否则用户看到的是一个附件）。
pub fn sniff_media_ext(head: &[u8]) -> &'static str {
    match head {
        // ===== 图片格式 =====
        [0xFF, 0xD8, 0xFF, ..] => "jpg",
        [0x89, b'P', b'N', b'G', ..] => "png",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "webp",
        [b'B', b'M', ..] => "bmp",
        // ===== HEIC/HEIF family（ISO BMFF ftyp box）=====
        [_, _, _, _, b'f', b't', b'y', b'p', b'h', b'e', b'i', b'c', ..] => "heic",
        [_, _, _, _, b'f', b't', b'y', b'p', b'h', b'e', b'i', b'x', ..] => "heic",
        [_, _, _, _, b'f', b't', b'y', b'p', b'm', b'i', b'f', b'1', ..] => "heic",
        [_, _, _, _, b'f', b't', b'y', b'p', b'm', b's', b'f', b'1', ..] => "heic",
        // HEVC 编码的容器：可能是 HEIC 图片或 HEVC MP4 视频 — 统一先叫 heic
        // （视频路径后面还会用 MediaExtractor 二次检测，见 is_hevc_video）
        [_, _, _, _, b'f', b't', b'y', b'p', b'h', b'e', b'v', b'c', ..] => "heic",
        // ===== MP4 / MOV / HEVC 视频（ISO BMFF ftyp box）=====
        [_, _, _, _, b'f', b't', b'y', b'p', b'i', b's', b'o', b'm', ..] => "mp4",
        [_, _, _, _, b'f', b't', b'y', b'p', b'm', b'p', b'4', b'2', ..] => "mp4",
        [_, _, _, _, b'f', b't', b'y', b'p', b'M', b'4', b'V', b' ', ..] => "mp4",
        [_, _, _, _, b'f', b't', b'y', b'p', b'q', b't', b' ', b' ', ..] => "mov",
        [_, _, _, _, b'f', b't', b'y', b'p', b'3', b'g', b'p', b'5', ..] => "3gp",
        [_, _, _, _, b'f', b't', b'y', b'p', b'3', b'g', b'p', ..] => "3gp",
        // ===== WebM（EBML 容器头）=====
        [0x1A, 0x45, 0xDF, 0xA3, ..] => "webm",
        // ===== AVI（RIFF....AVI）=====
        [b'R', b'I', b'F', b'F', _, _, _, _, b'A', b'V', b'I', b' ', ..] => "avi",
        // ===== FLV =====
        [b'F', b'L', b'V', 0x01, ..] => "flv",
        // ===== 其他 =====
        [0x25, b'P', b'D', b'F', ..] => "pdf",
        [b'P', b'K', 0x03, 0x04, ..] => "zip",
        _ => "bin",
    }
}

/// 这些格式在桌面/Mac 前端渲染链上不可靠，发送前需要先转成 JPEG。
///
/// 一加、小米等国产 Android 默认相机输出 HEIC（高效存储），Mac 的 `<img src>` 对 HEIC 支持极差
/// （macOS 13 以下原生预览都打不开），直接发过去前端显示"裂开图标"。
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub const UNSAFE_IMAGE_EXTS: &[&str] = &["heic", "heif"];

/// 文件名消毒（**改写式**）：把目录分隔符与控制字符换成 `_`，再剥掉前导 `.`。
///
/// ⚠️ 与 `network::file::safe_file_name`（**拒绝式**：越界直接 `None`）是**两套语义**，
/// 不要合并（审计 P2 #37）：这条服务于"从系统选择器拿到的建议文件名"——用户选的文件
/// 不该因为名字里有 `/` 就整个失败，改写后落进缓存目录最符合直觉；而协议来路的文件名
/// 必须拒绝，因为对端可以借此探测/覆盖路径。
///
/// ⚠️ 但**平台可用性**是两边都要的（2026-11-19 修）：Windows 上 `CON`、`a:b.txt`、
/// 结尾带点的名字根本落不了盘 ⇒ 用户在 Windows 上选一个叫 `CON.txt` 的文件会失败，
/// 而 macOS/Android 正常。规则只有一份（`private_fs::rewrite_with_platform_rules`），
/// 这里只负责「改写式」这个**取舍**，不自己抄一份 Windows 规则。
pub fn rewrite_file_name_chars(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | '\0' => '_',
            c if (c as u32) < 0x20 => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_start_matches('.').to_string();
    if trimmed.is_empty() {
        return "file.bin".to_string();
    }
    let shortened: String = trimmed.chars().take(180).collect();
    // 平台规则（Windows 的非法字符 / 保留设备名 / 结尾的点与空格）。
    crate::private_fs::rewrite_for_local_platform(&shortened)
        .unwrap_or_else(|| "file.bin".to_string())
}

/// 把「文件选择器」交给我们的东西**落地**成一个真实可读的文件路径。
///
/// 为什么必须有这一步（用户 2026-09-12 安卓真机实测：「文字能发、代码能发，
/// 但发附件/图片总是失败」）：Android 的系统文件选择器返回的是 **`content://` URI**，
/// 不是文件路径 —— `tauri-plugin-dialog` 的 Kotlin 侧直接把 `uri.toString()` 交给前端
/// （插件里那个 `FilePickerUtils.getPathFromUri` 是**没人调用**的死代码）。
/// 于是这个 URI 被原样传给 Rust 的文件发送逻辑，`std::fs::metadata("content://…")`
/// 必然失败 ⇒「文件不存在或不可读」/「发送失败」。桌面端返回的本来就是真实路径，
/// 所以**只有安卓会这样**。
///
/// 修法：URI 走 `tauri-plugin-fs` 的跨平台 API（Android 侧会经 ContentResolver 解析）
/// 复制到应用缓存目录，再把真实路径交给原本的发送链路 —— 后面的图片预览、缩略图、
/// 断点重传全都不用改。
#[tauri::command(async)]
pub async fn import_picked_file(
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
    path: String,
    suggested_name: Option<String>,
) -> Result<String, String> {
    use tauri_plugin_fs::FsExt;
    if !path.starts_with("content://") {
        // 桌面 / 已经是真实路径（`file://` 或普通路径）：原样返回
        return Ok(path);
    }
    // 落**本机已发媒体托管目录**（app_data/sent），不是 cache：
    // 自己发出去的图必须长期可看，不能跟着「清缓存」一起消失（2026-11-10 用户实报）。
    let dir = state.sent_dir.clone();
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建导入目录失败：{e}"))?;
    let tmp = dir.join(format!(".incoming-{}", uuid::Uuid::new_v4()));
    // `content://` 必须走 `FilePath::Url`（fs 插件在安卓侧据此走 ContentResolver 解析）
    let uri = url::Url::parse(&path).map_err(|e| format!("无法解析所选文件的 URI：{e}"))?;
    let mut src = app
        .fs()
        .open(uri, tauri_plugin_fs::OpenOptions::new().read(true).clone())
        .map_err(|e| format!("打不开所选文件（{e}）"))?;
    // 整文件复制是 O(体积) 的同步 I/O —— 必须离开 async worker（600MB 的复制占住一个
    // tokio worker，会把同进程里其它传输的进度事件、DB 访问一起拖住）。
    let tmp_for_copy = tmp.clone();
    tokio::task::spawn_blocking(move || -> Result<(), std::io::Error> {
        let mut out = std::fs::File::create(&tmp_for_copy)?;
        std::io::copy(&mut src, &mut out)?;
        out.sync_all()
    })
    .await
    .map_err(|e| format!("复制任务失败：{e}"))?
    .map_err(|e| format!("复制所选文件失败：{e}"))?;
    // 名字优先级：URI 里能解出来的 > 前端给的显示名 > 按内容嗅探补一个
    let head = {
        use std::io::Read as _;
        let mut head = [0u8; 16];
        let mut f = std::fs::File::open(&tmp).map_err(|e| e.to_string())?;
        let n = f.read(&mut head).unwrap_or(0);
        head[..n].to_vec()
    };
    let ext = sniff_media_ext(&head);
    let name = name_from_content_uri(&path)
        .or_else(|| suggested_name.map(|n| rewrite_file_name_chars(&n)))
        .unwrap_or_else(|| format!("gosslan-{}.{ext}", db::now_ms()));
    // 目标名必须**保证不存在**：前端多选是并发的（CONCURRENCY=2），两个 URI 解不出名字的
    // 文件会在同一毫秒落到同一个 `gosslan-<ms>.jpg`，而 `rename` 到已存在的路径是
    // **静默覆盖** —— 第一份字节被换掉时它可能正在被哈希/分片发送。真机形状：
    // 一次发 9-10 张总有 1-2 张预览不出或内容错位，单独发同一张必成功。
    let dest = crate::network::file::unique_path(&dir, &rewrite_file_name_chars(&name));
    std::fs::rename(&tmp, &dest).map_err(|e| format!("落地所选文件失败：{e}"))?;

    // 🟦 HEIC/HEIF → JPEG 自动转码（Android 跨平台兼容）
    // 一加、小米等国产 Android 相机默认输出 HEIC，Mac/Windows <img> 对 HEIC 支持极差。
    // 转码失败（JNI 桥未就绪 / BitmapFactory 解不了）时静默放弃 — 用原文件继续发送。
    #[cfg(target_os = "android")]
    {
        if UNSAFE_IMAGE_EXTS.contains(&ext) {
            let src_path = dest.to_string_lossy().to_string();
            state.logger.info(
                "file",
                format!("检测到 {ext} 图片，尝试转 JPEG：{src_path}"),
            );
            match crate::android_open::convert_heic_to_jpeg(&src_path) {
                Ok(Some(new_path)) => {
                    // 转码成功：删掉原 HEIC，用 JPEG 路径替换
                    let _ = std::fs::remove_file(&dest);
                    state.logger.info(
                        "file",
                        format!("HEIC → JPEG 转码成功：{new_path}"),
                    );
                    return Ok(new_path);
                }
                Ok(None) => {
                    state.logger.warn(
                        "file",
                        format!("code=HEIC_TRANSCODE_NULL HEIC → JPEG 转码失败（Kotlin 返回 null），保留原文件"),
                    );
                }
                Err(e) => {
                    state.logger.warn(
                        "file",
                        format!("code=HEIC_TRANSCODE_FAILED HEIC → JPEG JNI 调用失败：{e}"),
                    );
                }
            }
        }

        // 🟦 HEVC (H.265) 视频检测：一加/小米国产 Android 默认用 HEVC 拍视频（省空间），
        // Mac/Windows 浏览器不支持 HEVC 硬解码 → 黑屏。
        // 我们在 Manifest 里声明了 HEVC 不支持 → Android 12+ (API 31+) 系统会在
        // ContentResolver 读取时自动转 H.264（Google 专为 IM 设计的 API）。
        // 这里只检测 + 打日志，实际转码由系统负责。
        let final_path = dest.to_string_lossy().to_string();
        if crate::android_open::is_hevc_video(&final_path) {
            state.logger.info(
                "file",
                "检测到 HEVC (H.265) 视频，依赖 Manifest 声明触发系统自动转 H.264（需 API 31+）",
            );
        }

        // 🟦 动态照片 / Motion Photo 检测：一加 ColorOS / 小米澎湃OS / Google Motion Photo
        // 都是"JPEG 容器 + MP4 尾部数据"的单文件结构。
        // 微信/QQ/钉钉/飞书全部只发静态封面（动效丢失），我们**降级为同样行为** —
        // 不做特殊处理，直接发整个文件，接收端浏览器自动只渲染静态封面。
        // 跨平台发动态效果需要端到端重构（解析 XMP → 双文件发送 → 接收端 MotionPhotoView），
        // 复杂度极高，没有国内 IM 真正做过。
        if crate::android_open::is_motion_photo(&final_path) {
            state.logger.info(
                "file",
                "检测到动态照片 / Motion Photo，降级为静态封面（与微信/QQ 一致）",
            );
        }
    }

    state.logger.info(
        "file",
        format!(
            "已把所选文件落地到本机已发媒体目录：{}（{} 字节）",
            dest.display(),
            std::fs::metadata(&dest).map(|m| m.len()).unwrap_or(0)
        ),
    );
    Ok(dest.to_string_lossy().to_string())
}

#[tauri::command(async)]
pub async fn get_pending_requests(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<PendingRequest>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || -> Result<Vec<PendingRequest>, String> {
        let friend_ids: std::collections::HashSet<String> = {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            // INV-EXCEPTION: INV-P36 — 折叠方向是多留不误删：读不到好友表只会让"该消失的申请还留着"，
            // 比"该删的被删了"安全（见 `docs/protocol-invariants.md` 的例外登记表）。
            db::list_friends(&dbc)
                .unwrap_or_default()
                .into_iter()
                .map(|f| f.device_id)
                .collect()
        };
        let mut map = s
            .pending_requests
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // 库里那一行跟着这批一起删（审计 A4）：申请人后来已经是好友了 ⇒ 这条申请永远不该
        // 再出现，而"重启后 `restore_pending_requests` 把它端回来 → 这里再过滤掉"不是清理，
        // 那一行只会一直占着内存表的格位（上限 64，见 STB-02）。
        let stale: Vec<String> = map
            .iter()
            .filter(|(_, req)| !is_actionable_request(req, &friend_ids))
            .map(|(id, _)| id.clone())
            .collect();
        map.retain(|_, req| is_actionable_request(req, &friend_ids));
        drop(map);
        if !stale.is_empty() {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            for id in &stale {
                if let Err(e) = db::forget_friend_request(&dbc, id) {
                    crate::logging::log_write_failure(&s.logger, "forget_friend_request", e);
                }
            }
        }
        Ok(s
            .pending_requests
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect())
    })
    .await
    .map_err(|e| format!("待处理好友申请读取被线程池中断: {e}"))?
}

/// 这条好友申请该不该出现在「新朋友」里？
///
/// 判据只有一条：**人已经是好友了 ⇒ 申请不该再出现**（用户 2026-09-12 明确要求）。
/// 抽成纯函数是为了能在主机上直接单测这条规则 —— 它原先散落在"同意"的各条路径里，
/// 直连路径漏了清、跨跳路径清了，表现成"有时候会清、有时候不清，全看对方怎么被加上"。
pub(crate) fn is_actionable_request(
    req: &PendingRequest,
    friend_ids: &std::collections::HashSet<String>,
) -> bool {
    !friend_ids.contains(&req.from)
}

/// **把好友申请真正发出去**（构造定向 Gossip 信封 → 直连就精确发、否则洪泛）。
///
/// 抽出来的原因：它有两个调用方 —— 用户点「加好友」（命令），以及**建链后补发**
/// （`flush_pending_friend_request`，用户真机遇到"已发送但对方没收到"之后加的）。
pub(crate) async fn send_friend_request_via_link(
    s: &Arc<AppState>,
    peer_id: &str,
    request_id: i64,
) -> Result<(), String> {
    let target_pubkey = match crate::network::transport::resolve_effective_x25519(s, peer_id) {
        Ok(Some(pubkey)) => pubkey,
        Ok(None) => {
            return Err(crate::error_codes::coded(
                crate::error_codes::E2EE_PUBKEY_MISSING,
                "未找到该节点或缺少其公钥，请先重新扫描",
            ));
        }
        Err(e) => {
            return Err(crate::error_codes::coded(
                crate::error_codes::E2EE_PUBKEY_MISSING,
                format!("读取对方身份密钥失败，请稍后重试：{e}"),
            ));
        }
    };
    let nickname = s.nickname.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let raw_avatar = s.avatar.lock().unwrap_or_else(|e| e.into_inner()).clone();
    // 好友申请是**最需要秒到**的控制帧，且走优先通道：绝不能内联大头像
    // （几百 KB 会分上千片、还可能超过 BLE 单帧上限被整帧丢弃 ⇒ 对方永远收不到，
    // 而界面仍显示"已发送"）。超限就不带头像；建链后由 UserInfo 定向同步大头像。
    let avatar = crate::network::transport::hello_avatar_for_wire(raw_avatar.as_deref());
    // E2EE 加密好友申请内容（昵称/可选头像）；from/to 已在信封 sender_id / target 里。
    // `request_id` 是稳定申请标识（首次登记时刻）：补发不变，撤回帧靠它精确命中。
    let payload = serde_json::json!({
        "from_nickname": nickname,
        "from_avatar": avatar,
        "request_id": request_id,
    })
    .to_string();
    let shared =
        s.identity.dh(&target_pubkey).ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::E2EE_ENCRYPT_FAILED, "密钥交换失败")
    })?;
    let sealed = crypto::seal(&shared, payload.as_bytes()).ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::E2EE_ENCRYPT_FAILED, "加密失败")
    })?;
    let payload_b64 = STANDARD.encode(&sealed);
    let mut env = {
        let gossip = s.gossip.lock().unwrap_or_else(|e| e.into_inner());
        gossip.build_envelope(
            &s.identity,
            &s.device_id,
            GossipKind::FriendRequest,
            None,
            None,
            &payload_b64,
            db::now_ms(),
            0,
        )
    };
    // 定向目标 + 重签（target 参与 signing_bytes）。
    env.target = Some(peer_id.to_string());
    env.sender_sig = s.identity.sign_b64(&env.signing_bytes());
    // 目标直连 → 只发它（精确）；否则广播，靠中间节点按 target 定向转发（跨跳）。
    if s.has_link(peer_id).await {
        try_send(s, peer_id, &Message::Gossip { envelope: env }).await?;
    } else {
        broadcast_gossip(s, env).await;
    }
    Ok(())
}

#[tauri::command(async)]
pub async fn send_friend_request(
    state: State<'_, Arc<AppState>>,
    peer_id: String,
) -> Result<(), String> {
    let s = state.inner();
    if peer_id.is_empty() || peer_id == s.device_id {
        return Err(crate::error_codes::coded(
            crate::error_codes::FRIEND_SELF_REQUEST,
            "不能向自己发送好友申请",
        ));
    }
    // **先登记再发**：好友申请没有回执，链路抖动时它会静默丢失，而界面照样显示"已发送"
    //（用户 2026-09-12 真机：对方什么都没收到）。登记后由建链/Hello 补全时重发，
    // 收到同意/拒绝再清除（见 `forget_pending_request`）。
    let request_id = {
        let now = crate::db::now_ms();
        // or_insert：已经挂着这条申请时**不重置上次补发时刻**（否则连点几次就把间隔判没了）
        let mut guard = s.pending_out_requests.lock().unwrap_or_else(|e| e.into_inner());
        let entry = guard.entry(peer_id.clone()).or_insert((now, 0));
        entry.0
    };
    // 落库：重启后 `restore_pending_outbound` 靠这一行恢复补发。
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let entry = crate::db::OutgoingFriendRequest {
            peer: peer_id.clone(),
            first_at: request_id,
            last_sent_at: 0,
            status: "waiting".to_string(),
            withdraw_confirmed: false,
            withdraw_attempts: 0,
            withdraw_last_at: 0,
        };
        if let Err(e) = crate::db::put_outgoing_friend_request(&dbc, &entry) {
            crate::logging::log_write_failure(&s.logger, "put_outgoing_friend_request", e);
        }
    }
    send_friend_request_via_link(s, &peer_id, request_id).await
}

/// 移除一条出站好友申请（J1-3，旅程走查 2026-11-20，用户 2026-11-21 拍板）。
///
/// 「已失效」的申请（7 天无回应，前端按 `first_at` 判定）用户可以：
/// · **移除**（`restart=false`）—— 本地彻底清掉，对方那边不做任何事；
/// · **重新申请**（`restart=true`）—— 移除后**立即**发起一次全新申请。
///
/// 为什么「重新申请」是删掉重发而不是原地重发：`first_at` 同时是这条申请的**协议身份**
/// （request_id，补发帧与撤回帧都靠它命中，Block 1 Case A 的同意回执也按它比对）
/// ⇒ **绝不能原地改**；「重发想重置 7 天时钟」只能作废旧记录、换一个全新的
/// `first_at`。旧 id 的同意回执如果迟到，走 Block 1 Case B（验签 + 既有锚点）仍能
/// 正常建立友谊 —— 兼容路径早已存在（见 handshake 的同意处理）。
///
/// 清理形状与 `get_outgoing_friend_requests` 的 already_friend 分支一致：DB 行、
/// 补发登记（`pending_out_requests`）、撤回登记（`pending_out_withdrawals`）、
/// 撤回墓碑与同意回执缓存（`friend_req_wd:` / `friend_acc:`，有则清）。
/// 漏掉任何一处都会留一条"幽灵行"或一次幽灵补发。
///
/// ⚠️ DB 与内存表都是阻塞活 ⇒ spawn_blocking（INV-P34）；`restart` 的实际发送
/// 需要 await ⇒ 放在 blocking 段之外。
#[tauri::command(async)]
pub async fn remove_outgoing_friend_request(
    state: State<'_, Arc<AppState>>,
    peer_id: String,
    restart: bool,
) -> Result<(), String> {
    let s = state.inner().clone();
    let s_cleanup = s.clone();
    let peer_for_cleanup = peer_id.clone();
    tauri::async_runtime::spawn_blocking(
        move || -> Result<(), String> {
            {
                let dbc = s_cleanup.db.lock().unwrap_or_else(|e| e.into_inner());
                db::forget_outgoing_friend_request(&dbc, &peer_for_cleanup)
                    .map_err(|e| e.to_string())?;
                // 墓碑与同意回执缓存：有则清（移除 = 本地不留任何痕迹），无则跳过。
                // 删失败只是残留一行键值，申请本体已删、内存补发表也已清 ⇒ 不影响语义，
                // 但留痕以便排查"幽灵补发"。
                if let Err(e) = db::delete_setting(
                    &dbc,
                    &format!("{}{}", db::WITHDRAWN_REQUEST_KEY_PREFIX, peer_for_cleanup),
                ) {
                    s_cleanup.logger.warn(
                        "friend",
                        format!(
                            "code=WITHDRAW_TOMBSTONE_CLEANUP_FAILED peer={peer_for_cleanup} err={e}"
                        ),
                    );
                }
                if let Err(e) = db::delete_setting(
                    &dbc,
                    &format!("{}{}", db::PENDING_OUT_ACCEPT_KEY_PREFIX, peer_for_cleanup),
                ) {
                    s_cleanup.logger.warn(
                        "friend",
                        format!(
                            "code=PENDING_ACCEPT_CLEANUP_FAILED peer={peer_for_cleanup} err={e}"
                        ),
                    );
                }
            }
            s_cleanup
                .pending_out_requests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&peer_for_cleanup);
            s_cleanup
                .pending_out_withdrawals
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&peer_for_cleanup);
            Ok(())
        },
    )
    .await
    .map_err(|e| format!("移除好友申请被线程池中断: {e}"))??;

    if !restart {
        return Ok(());
    }
    // 全新申请：新 request_id（= 新 first_at）⇒ 7 天失效时钟从头算。
    // 形状与 `send_friend_request` 的登记/落库一致（先登记再发，链路抖动由补发兜）。
    let request_id = crate::db::now_ms();
    s.pending_out_requests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(peer_id.clone(), (request_id, 0));
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let entry = crate::db::OutgoingFriendRequest {
            peer: peer_id.clone(),
            first_at: request_id,
            last_sent_at: 0,
            status: "waiting".to_string(),
            withdraw_confirmed: false,
            withdraw_attempts: 0,
            withdraw_last_at: 0,
        };
        if let Err(e) = crate::db::put_outgoing_friend_request(&dbc, &entry) {
            crate::logging::log_write_failure(&s.logger, "put_outgoing_friend_request", e);
        }
    }
    send_friend_request_via_link(&s, &peer_id, request_id).await
}

/// **同意好友申请**这条路径的**唯一**实现：落库（好友 + 会话 + 公钥）→ 回执（Gossip 定向加密）
/// → 清 pending → 通知 UI。
///
/// 为什么必须抽出来：现在有**两个**入口会"同意"——
///   ① 用户在「新朋友」里点同意（`respond_friend_request`）；
///   ② 收到一个**已经是我的好友**的人发来的申请时自动同意（`transport::auto_accept_if_already_friend`）。
/// 两者只要有一处漏了落库或漏了回执，就会造出"我这儿有他、他那儿没我"的**单边好友关系**，
/// 而那种状态在界面上表现为"对方加不上我"（用户 2026-09-12 实测的那个 bug）。
/// **好友同意回执（`FriendAccept`）**这条路径的**唯一**发送实现。
///
/// 为什么抽出来：`accept_friend_request` 发一次之后**没有任何回执**能证明对端收到了，
/// 所以链路抖动时必须能**用同一条路径重发**（`transport::flush_pending_friend_accept`
/// 在建链/心跳时调用）。两处各写一份的话，"重发的那份"迟早会漏掉定向/重签/加密。
pub(crate) async fn send_friend_accept_via_link(
    s: &Arc<AppState>,
    peer_id: &str,
    request_id: i64,
) -> Result<(), String> {
    let target_pubkey = match crate::network::transport::resolve_effective_x25519(s, peer_id) {
        Ok(Some(pubkey)) => Some(pubkey),
        Ok(None) => None,
        Err(e) => {
            s.logger.warn(
                "friend",
                format!("code=FRIEND_KEY_READ_FAILED peer={peer_id} err={e}"),
            );
            None
        }
    };
    let Some(target_pubkey) = target_pubkey else {
        // 缺对端公钥时**绝不静默**：本地已加好友，但回执发不出去会导致好友关系
        // 单边成立。打日志留痕（对方 Presence 尚未到达 / 已被 sweep 清理）。
        s.logger.warn(
            "friend",
            format!(
                "code={} 同意好友但缺对端公钥，FriendAccept 未发送 peer={peer_id}",
                crate::error_codes::E2EE_PUBKEY_MISSING
            ),
        );
        return Err(crate::error_codes::coded(
            crate::error_codes::E2EE_PUBKEY_MISSING,
            "缺对端公钥",
        ));
    };
    let shared =
        s.identity.dh(&target_pubkey).ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::E2EE_ENCRYPT_FAILED, "密钥交换失败")
    })?;
    // 载荷从 `{}` 改成回显申请 id（Block 1 / Case A）：
    // - 新接收方（本版本起）：用它和本地 `pending_out_requests` 比对，对上才承认这是
    //   「对我那次申请的答复」，才允许把信封里的 ed25519 写成身份锚点；
    // - 老接收方：FriendAccept 的处理路径从不读载荷（只认 from/to），多一个字段无影响；
    // - 老发送方：仍发 `{}` ⇒ 新接收方解析出 0 = 无法关联，退回 Case B（不直接绑身份）。
    let payload = serde_json::json!({ "request_id": request_id }).to_string();
    let sealed =
        crypto::seal(&shared, payload.as_bytes()).ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::E2EE_ENCRYPT_FAILED, "加密失败")
    })?;
    let payload_b64 = STANDARD.encode(&sealed);
    let mut env = {
        let gossip = s.gossip.lock().unwrap_or_else(|e| e.into_inner());
        gossip.build_envelope(
            &s.identity,
            &s.device_id,
            GossipKind::FriendAccept,
            None,
            None,
            &payload_b64,
            db::now_ms(),
            0,
        )
    };
    env.target = Some(peer_id.to_string());
    env.sender_sig = s.identity.sign_b64(&env.signing_bytes());
    if s.has_link(peer_id).await {
        try_send(s, peer_id, &Message::Gossip { envelope: env }).await?;
    } else {
        broadcast_gossip(s, env).await;
    }
    Ok(())
}

/// 对端是否声明过"能处理撤回好友申请帧"。门控只有这一处口径（INV-P24 第 4 条）。
/// `None` = 还没见过对端声明（别急着判死，等 Hello 学到后再补发）；
/// `Some(false)` = 明确不支持（老端，停在本机并如实标注）。
pub(crate) fn peer_friend_withdraw_support(s: &AppState, peer_id: &str) -> Option<bool> {
    s.peer_content_features
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(peer_id)
        .map(|f| f & crate::protocol::CONTENT_FEATURE_FRIEND_WITHDRAW != 0)
}

/// 撤回帧（`FriendRequestWithdraw`）的**唯一**发送实现。
pub(crate) async fn send_friend_withdraw_via_link(
    s: &Arc<AppState>,
    peer_id: &str,
    request_id: i64,
) -> Result<(), String> {
    let Some(target_pubkey) = peer_x25519(s, peer_id).await else {
        return Err(crate::error_codes::coded(
            crate::error_codes::E2EE_PUBKEY_MISSING,
            "缺对端公钥",
        ));
    };
    let shared = s.identity.dh(&target_pubkey).ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::E2EE_ENCRYPT_FAILED, "密钥交换失败")
    })?;
    let payload = serde_json::json!({ "request_id": request_id }).to_string();
    let sealed = crypto::seal(&shared, payload.as_bytes()).ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::E2EE_ENCRYPT_FAILED, "加密失败")
    })?;
    let payload_b64 = STANDARD.encode(&sealed);
    let mut env = {
        let gossip = s.gossip.lock().unwrap_or_else(|e| e.into_inner());
        gossip.build_envelope(
            &s.identity,
            &s.device_id,
            GossipKind::FriendRequestWithdraw,
            None,
            None,
            &payload_b64,
            db::now_ms(),
            0,
        )
    };
    env.target = Some(peer_id.to_string());
    env.sender_sig = s.identity.sign_b64(&env.signing_bytes());
    if s.has_link(peer_id).await {
        try_send(s, peer_id, &Message::Gossip { envelope: env }).await?;
    } else {
        broadcast_gossip(s, env).await;
    }
    Ok(())
}

/// 撤回结果回执（`FriendRequestWithdrawAck`）的**唯一**发送实现。
///
/// `target_pubkey` 直接取自来帧信封（已签名验证），不依赖 peers/friends 表 ——
/// 撤回方通常还不是好友，缺表项时也必须能把"明确结果"送回去。
pub(crate) async fn send_friend_withdraw_ack_via_link(
    s: &Arc<AppState>,
    peer_id: &str,
    target_pubkey: &str,
    request_id: i64,
    already_friends: bool,
) -> Result<(), String> {
    let shared = s.identity.dh(target_pubkey).ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::E2EE_ENCRYPT_FAILED, "密钥交换失败")
    })?;
    let payload = serde_json::json!({
        "request_id": request_id,
        "outcome": if already_friends { "already_friends" } else { "withdrawn" },
    })
    .to_string();
    let sealed = crypto::seal(&shared, payload.as_bytes()).ok_or_else(|| {
        crate::error_codes::coded(crate::error_codes::E2EE_ENCRYPT_FAILED, "加密失败")
    })?;
    let payload_b64 = STANDARD.encode(&sealed);
    let mut env = {
        let gossip = s.gossip.lock().unwrap_or_else(|e| e.into_inner());
        gossip.build_envelope(
            &s.identity,
            &s.device_id,
            GossipKind::FriendRequestWithdrawAck,
            None,
            None,
            &payload_b64,
            db::now_ms(),
            0,
        )
    };
    env.target = Some(peer_id.to_string());
    env.sender_sig = s.identity.sign_b64(&env.signing_bytes());
    if s.has_link(peer_id).await {
        try_send(s, peer_id, &Message::Gossip { envelope: env }).await?;
    } else {
        broadcast_gossip(s, env).await;
    }
    Ok(())
}

pub(crate) async fn accept_friend_request(s: &Arc<AppState>, peer_id: &str) -> Result<(), String> {
    let name = resolve_nickname(s, peer_id);
    // 这条入站申请的 id（Block 1 / Case A）：一会要**原样回显**在同意回执里，
    // 让对方确认「这封同意是对他那次申请的答复」。取不到（老端/已清）就是 0 ——
    // 0 在接收侧等于"无法关联"，退回 Case B，不会因此放行身份绑定。
    let request_id = s
        .pending_requests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(peer_id)
        .map(|r| r.request_id)
        .unwrap_or(0);
    // **撤回 vs 同意的仲裁点**：检查申请仍在 + 写好友 + 建会话 + 删申请行在同一个事务里。
    // 与撤回处理器共用同一把 DB 锁 ⇒ 先提交者赢；后到者拿到明确结果。
    let outcome = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        match db::accept_pending_friend_request(&dbc, peer_id, &name, None) {
            Ok(outcome) => outcome,
            Err(e) => {
                crate::logging::log_write_failure(&s.logger, "accept_pending_friend_request", e);
                return Err(crate::error_codes::coded(
                    crate::error_codes::FRIEND_ACCEPT_FAILED,
                    "同意好友申请失败，请重试",
                ));
            }
        }
    };
    match outcome {
        db::PendingAcceptOutcome::Accepted | db::PendingAcceptOutcome::AlreadyFriend => {}
        db::PendingAcceptOutcome::NotPending => {
            // 申请已经被撤回（或已被另一端处理）：给界面一句能解释的话，别假装同意成功。
            s.pending_requests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(peer_id);
            return Err(crate::error_codes::coded(
                crate::error_codes::FRIEND_REQUEST_GONE,
                "好友申请不存在或已被对方撤回",
            ));
        }
    }
    // 补写 peers 表已有的公钥到 friends 表：accept 路径此前不写公钥，
    // 而建链（Hello）早于加好友、公钥不变时 key_changed 不触发补写，
    // 导致 friends 公钥永久缺失 → 群密钥分发被静默跳过。
    // 与 transport.rs 中 FriendAccept 接收路径的补写行为一致。
    maybe_update_friend(s, peer_id, &name, None);
    // **先登记再发**（与好友申请同一条纪律）：同意回执没有回执，链路抖动时它会静默丢失，
    // 而发送方界面已显示"已同意" ⇒ 另一端永远停在"等待对方确认"（真机 2026-09-13）。
    {
        let now = db::now_ms();
        s.pending_out_accepts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(peer_id.to_string(), (now, 0, 0));
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let entry = db::PendingOutAccept {
            peer: peer_id.to_string(),
            issued_at: now,
            attempts: 0,
            last_at: 0,
            request_id,
        };
        if let Err(e) = db::put_pending_out_accept(&dbc, &entry) {
            crate::logging::log_write_failure(&s.logger, "put_pending_out_accept", e);
        }
    }
    if let Err(e) = send_friend_accept_via_link(s, peer_id, request_id).await {
        s.logger.warn(
            "friend",
            format!("code=FRIEND_ACCEPT_RESEND_QUEUED 好友同意回执发送失败（已登记待补发）peer={peer_id}: {e}"),
        );
    }
    crate::network::transport::forget_pending_request(s, peer_id);
    let _ = s.app.emit("friend-accepted", &peer_id);
    Ok(())
}

#[tauri::command(async)]
pub async fn respond_friend_request(
    state: State<'_, Arc<AppState>>,
    peer_id: String,
    accept: bool,
) -> Result<(), String> {
    let s = state.inner();
    if !s
        .pending_requests
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains_key(&peer_id)
    {
        // ⚠️ 这里**刻意不写日志**：`respond_friend_request` 是 `(async)` 贴同步 fn 的命令，
        // 重活棘轮（`worker_bound_heavy_commands_do_not_grow`）把「写日志」算作重活之一
        // （logger 一次 warn 要取整份内存环快照）。要留痕得先把它改成 async + spawn_blocking，
        // 那是另一笔；在此之前保持上限 31 不动，界面仍能拿到这句中文原因。
        return Err(crate::error_codes::coded(
            crate::error_codes::FRIEND_REQUEST_GONE,
            "好友申请不存在或已处理",
        ));
    }
    if accept {
        return accept_friend_request(s, &peer_id).await;
    } else {
        // 拒绝回执：跨跳（无直连）时 try_send 会失败，但**绝不因此阻塞本地清理**——
        // 否则「拒绝」发不出去会导致 pending 不被删除、申请「清掉又冒出来」。
        let msg = Message::FriendReject {
            from: s.device_id.clone(),
            to: peer_id.clone(),
        };
        let _ = try_send(s, &peer_id, &msg).await;
        // 拒绝也必须落库：只删内存的话，下次开机会把这条申请原样恢复出来。
        crate::network::transport::forget_pending_request(s, &peer_id);
        let _ = s.app.emit("friend-rejected", &peer_id);
    }
    Ok(())
}

/// 出站申请列表（界面「我发出的申请」用）。
#[derive(serde::Serialize)]
pub struct OutgoingFriendRequestView {
    pub peer_id: String,
    pub nickname: String,
    pub first_at: i64,
    pub status: String,
    pub withdraw_confirmed: bool,
}

#[tauri::command(async)]
pub async fn get_outgoing_friend_requests(
    state: State<'_, Arc<AppState>>,
) -> Result<Vec<OutgoingFriendRequestView>, String> {
    let s = state.inner().clone();
    // 读库 + 逐行好友检查是阻塞活，必须离开 tokio worker（INV-P34 棘轮，见
    // `worker_bound_heavy_commands_do_not_grow`）。
    tauri::async_runtime::spawn_blocking(
        move || -> Result<Vec<OutgoingFriendRequestView>, String> {
            let rows = {
                let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                db::list_outgoing_friend_requests(&dbc).map_err(|e| e.to_string())?
            };
            let mut out = Vec::new();
            for row in rows {
                // 已经是好友的残留行（同意后的清理漏网）：删掉并从列表里消失。
                let already_friend = {
                    let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                    db::get_friend_checked(&dbc, &row.peer).ok().flatten().is_some()
                };
                if already_friend {
                    let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                    // 残留行清理：本次已从返回列表里 `continue`，删失败只是下次还会被过滤一次。
                    if let Err(e) = db::forget_outgoing_friend_request(&dbc, &row.peer) {
                        s.logger.warn(
                            "friend",
                            format!(
                                "code=STALE_OUTGOING_REQUEST_CLEANUP_FAILED peer={} err={e}",
                                row.peer
                            ),
                        );
                    }
                    s.pending_out_requests
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&row.peer);
                    s.pending_out_withdrawals
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .remove(&row.peer);
                    continue;
                }
                let nickname = resolve_nickname(&s, &row.peer);
                out.push(OutgoingFriendRequestView {
                    peer_id: row.peer,
                    nickname,
                    first_at: row.first_at,
                    status: row.status,
                    withdraw_confirmed: row.withdraw_confirmed,
                });
            }
            Ok(out)
        },
    )
    .await
    .map_err(|e| format!("读取好友申请失败：{e}"))?
}

/// 取消一条还没被处理的好友申请（撤回帧的唯一用户入口）。
///
/// 本地立刻进入"已撤回"；发给对端的帧由 `flush_pending_friend_withdraw` 在有链路时补发。
/// - 对端明确不支持（老版本）⇒ 停在"已撤回（未确认）"，不反复发它不认识的帧；
/// - 对端还没声明过 ⇒ 先排队，等 Hello 学到能力位后再发；
/// - 对端已经先同意了（好友关系已落库）⇒ 这里直接拒绝撤回，让对方以"已是好友"为准。
#[tauri::command(async)]
pub async fn cancel_friend_request(
    state: State<'_, Arc<AppState>>,
    peer_id: String,
) -> Result<(), String> {
    let s = state.inner().clone();
    let peer = peer_id.clone();
    // 仲裁读 + 写库 + 两张内存表都在阻塞池里做（INV-P34 棘轮）。
    // 返回 `None` = 本地已经确认撤回，无需再发帧；`Some(id)` = 待发/待补发。
    let request_id = {
        let s = s.clone();
        tauri::async_runtime::spawn_blocking(move || -> Result<Option<i64>, String> {
            if peer.is_empty() || peer == s.device_id {
                return Err(crate::error_codes::coded(
                    crate::error_codes::FRIEND_INVALID_CONTACT,
                    "无效的联系人",
                ));
            }
            let now = db::now_ms();
            let memo_first_at = s
                .pending_out_requests
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(&peer)
                .map(|e| e.0);
            let request_id = {
                let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                if db::get_friend_checked(&dbc, &peer)
                    .map_err(|e| e.to_string())?
                    .is_some()
                {
                    return Err(crate::error_codes::coded(
                        crate::error_codes::FRIEND_ALREADY_FRIEND,
                        "已经是好友，无法撤回好友申请",
                    ));
                }
                let row =
                    db::get_outgoing_friend_request(&dbc, &peer).map_err(|e| e.to_string())?;
                let confirmed = row
                    .as_ref()
                    .is_some_and(|r| r.status == "withdrawn" && r.withdraw_confirmed);
                if confirmed {
                    return Ok(None);
                }
                let first_at = row
                    .as_ref()
                    .map(|r| r.first_at)
                    .or(memo_first_at)
                    .unwrap_or(now);
                let entry = db::OutgoingFriendRequest {
                    peer: peer.clone(),
                    first_at,
                    last_sent_at: row.as_ref().map(|r| r.last_sent_at).unwrap_or(0),
                    status: "withdrawn".to_string(),
                    withdraw_confirmed: false,
                    withdraw_attempts: 0,
                    withdraw_last_at: 0,
                };
                db::put_outgoing_friend_request(&dbc, &entry).map_err(|e| e.to_string())?;
                first_at
            };
            {
                let mut waiting = s
                    .pending_out_requests
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                waiting.remove(&peer);
                drop(waiting);
                s.pending_out_withdrawals
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(peer.clone(), (request_id, 0, 0));
            }
            Ok(Some(request_id))
        })
        .await
        .map_err(|e| format!("撤回好友申请失败：{e}"))??
    };
    let Some(request_id) = request_id else {
        return Ok(());
    };
    let now = db::now_ms();
    match peer_friend_withdraw_support(&s, &peer_id) {
        Some(true) => {
            if let Err(e) = send_friend_withdraw_via_link(&s, &peer_id, request_id).await {
                s.logger.warn(
                    "friend",
                    format!(
                        "code=FRIEND_WITHDRAW_RESEND_QUEUED 撤回帧发送失败（已排队补发）peer={peer_id}: {e}"
                    ),
                );
            }
        }
        Some(false) => {
            s.pending_out_withdrawals
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&peer_id);
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            if let Ok(Some(mut row)) = db::get_outgoing_friend_request(&dbc, &peer_id) {
                row.withdraw_attempts = 0;
                row.withdraw_last_at = now;
                row.withdraw_confirmed = false;
                // 内存补发窗口已按"对端不支持"收尾；DB 里这行只用于重启恢复尝试次数，
                // 写失败最多让下次重启多试一轮，不影响当前语义。
                if let Err(e) = db::put_outgoing_friend_request(&dbc, &row) {
                    s.logger.warn(
                        "friend",
                        format!(
                            "code=WITHDRAW_UNSUPPORTED_PERSIST_FAILED peer={peer_id} err={e}"
                        ),
                    );
                }
            }
            s.logger.warn(
                "friend",
                format!("code=FRIEND_WITHDRAW_UNSUPPORTED 对端未声明撤回能力，仅本机撤回 peer={peer_id}"),
            );
        }
        None => {
            // 还没学到对端能力位：保持排队，Hello 后再由 flush 决定。
        }
    }
    Ok(())
}
