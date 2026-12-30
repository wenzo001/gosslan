// 职责边界：`commands/files.rs` 里「打开/删除本地文件」那条目录边界的纯函数用例；
// 以及群文件面板「本机持有状态」的判定（发送者的 recipient 行本来就不存在）。
// 由 `files.rs` 末尾 `include!` 拼进 `commands` 模块 ⇒ 本文件的 mod 落在 `commands::files_gate_tests`
// （与同形的 `commands/helpers.rs` + `helpers_tests.rs` 一致）。
//
// 为什么必须有这一格：`open_file_native` 收到的 `path` 来自**消息内容**，也就是**对端可控**
// （`delete_file` 上方的注释自己就写着这个担忧，而那边已经加了闸）。本机点不出来"对端发一条
// 恶意 path"，所以这条只能靠纯函数判 —— 判的是分量比对，不是字符串前缀。
#[cfg(test)]
mod files_gate_tests {
    use super::{
        commit_each_no_short_circuit, group_file_local_state, inspect_drop_paths_blocking,
        ledger_path_owns, path_under_any, resolve_display_name_from, staged_copy_name,
        transfer_id_of_owner,
    };
    use std::path::Path;

    /// 取一个顶层函数的函数体（到下一个列 0 的 `}` 为止；与 lib 测试同一口径）。
    fn body_of<'a>(src: &'a str, needle: &str) -> &'a str {
        let at = src
            .find(needle)
            .unwrap_or_else(|| panic!("找不到 {needle} —— 改名/搬家时判据要同步"));
        let rest = &src[at..];
        let end = rest.find("\n}\n").map(|i| i + 3).unwrap_or(rest.len());
        &rest[..end]
    }

    /// 2026-12-09 用户实报「截图粘贴发出去，对方能看、自己点开却已丢失」。
    /// 根因：按**文件路径**发送（拖拽/选择器/剪贴板文件/群文件/转发）只记了用户选的原件，
    /// 原件被截图工具/微信临时目录/下载目录清掉后，发送方自己的消息就只剩一条空路径。
    /// 修法是在发送边界复制进 `sent` 托管目录；这条钉住「单聊 + 群文件都必须经过它」。
    #[test]
    fn every_path_based_send_stages_a_managed_copy() {
        let files = include_str!("files.rs");
        let send = body_of(files, "async fn send_file(");
        assert!(
            send.contains("stage_outgoing_file(s, &path, sticker)"),
            "单聊按路径发送必须先落 sent（否则原件一删，自己那条就打不开）"
        );
        assert!(
            send.contains("&staging_path"),
            "消息载荷/台账/补发队列必须引用副本路径，而不是原件"
        );
        assert!(
            send.contains("staged.keep()"),
            "事务提交后要解除孤儿回收（不 keep 会把正在用的副本删掉）"
        );

        let group = include_str!("group_announcements.rs");
        let gsend = body_of(group, "async fn send_group_file_impl(");
        assert!(
            gsend.contains("stage_outgoing_file(s, &path, sticker)"),
            "群文件/待办图片/转发必须走同一条托管副本"
        );
        assert!(
            gsend.contains("staged.keep()"),
            "群文件成功后同样要解除孤儿回收"
        );

        // 正控：把单聊那一处换掉，第一条必须当场红（否则这条判据可能只是匹配到注释）。
        let gutted = send.replacen(
            "stage_outgoing_file(s, &path, sticker)",
            "stage_outgoing_file_DISABLED(s, &path, sticker)",
            1,
        );
        assert!(
            !gutted.contains("stage_outgoing_file(s, &path, sticker)"),
            "正控失效：换掉调用后仍然匹配 ⇒ 这把尺子在空集上恒绿"
        );
    }

    /// 副本名只保留**安全扩展名**：原件名可能含空格/路径分隔符/非 ASCII，
    /// 直接拿来当文件名在 Windows 上会创建失败；显示名另有消息里的 `name`。
    /// 2026-12-18：显示名规范化（保留原名、只做安全收口）+ 发送链路必须携带显示名。
    #[test]
    fn normalize_display_name_keeps_user_name_and_send_paths_carry_it() {
        use crate::network::file::normalize_display_name;
        assert_eq!(
            normalize_display_name("季度周报.pdf").as_deref(),
            Some("季度周报.pdf")
        );
        assert_eq!(
            normalize_display_name(r"C:\Users\me\报告 2026.PNG").as_deref(),
            Some("报告 2026.PNG"),
            "完整路径只取最后一段"
        );
        assert_eq!(normalize_display_name("../x/y.png").as_deref(), Some("y.png"));
        assert_eq!(
            normalize_display_name("a\nb\0c.txt").as_deref(),
            Some("a bc.txt"),
            "NUL/控制符必须清掉，换行按空白折叠成一个空格"
        );
        assert_eq!(normalize_display_name("   "), None);
        assert_eq!(normalize_display_name(".."), None);
        // 读取/展示侧同口径：控制符、bidi 覆盖/隔离、零宽连接符、BOM 全清；空白折叠。
        assert_eq!(
            normalize_display_name("  报告\t\n 2026   终稿 .pdf ").as_deref(),
            Some("报告 2026 终稿 .pdf"),
            "连续空白/换行/tab 折叠成一个空格，首尾 trim"
        );
        assert_eq!(
            normalize_display_name("报告\u{202E}txt\u{200B}.exe\u{FEFF}").as_deref(),
            Some("报告txt.exe"),
            "bidi 覆盖 + 零宽空格 + BOM 不得留在显示名/落盘名里"
        );
        assert_eq!(
            normalize_display_name("a\u{200D}b\u{2066}c\u{2069}.png").as_deref(),
            Some("abc.png"),
            "零宽连接符与 bidi 隔离符必须清掉"
        );
        assert_eq!(normalize_display_name("\u{200B}\u{202E}"), None, "只剩不可见字符视为无效");
        let long = format!("{}.pdf", "名".repeat(300));
        let norm = normalize_display_name(&long).unwrap();
        assert!(
            norm.len() <= 180 && norm.ends_with(".pdf"),
            "超长必须按 UTF-8 字节截（180 个汉字 = 540 字节，ext4/APFS 会 ENAMETOOLONG）：{norm}"
        );
        assert!(std::str::from_utf8(norm.as_bytes()).is_ok(), "截断不能切坏 UTF-8");

        // 源码形状：outbox 待发循环必须把显示名传给线上 Offer 的构造入口，
        // 且单聊/群发送入口都要用 resolve_send_display_name（不是直接 derive 副本路径）。
        let files = include_str!("files.rs");
        let flush = body_of(files, "pub async fn flush_pending_files(");
        assert!(
            flush.contains("for (transfer_id, local_path, display_name, sticker) in pending"),
            "outbox 补发循环必须取出显示名"
        );
        assert!(
            flush.contains("Some(display_name.as_str())"),
            "outbox 补发必须把显示名传给 send_file_from_path_at_with_sticker"
        );
        let send_body = body_of(files, "async fn send_file(");
        assert!(
            send_body.contains("resolve_send_display_name(")
                && send_body.contains("&staged.path,"),
            "单聊发送必须在 staging 后按实际副本解析显示名/扩展名"
        );
        assert!(
            send_body.find("stage_outgoing_file(s, &path, sticker)").unwrap()
                < send_body.find("resolve_send_display_name(").unwrap(),
            "显示名解析必须拿到 staging 后的真实路径"
        );
        let group = include_str!("group_announcements.rs");
        let group_body = body_of(group, "async fn send_group_file_impl(");
        assert!(
            group_body.contains("resolve_send_display_name(s, display_name.as_deref(), msg_id.as_deref(), &path, &p)"),
            "群文件发送必须按实际副本解析显示名/扩展名"
        );
        let send_src = include_str!("../network/file/send.rs");
        let inner = body_of(send_src, "async fn send_file_from_path_at_inner(");
        assert!(
            inner.contains("display_name.and_then(|n| normalize_offer_name(&n, &path))"),
            "线上 FileOffer.name 必须用显式显示名（并按实际文件补扩展名），而非副本路径 basename"
        );
        assert!(
            !inner.contains("path.file_name()"),
            "线上名字不许再从托管副本路径的 basename 推"
        );
    }

    /// 显示名可以缺扩展名/被改名，但 subtype/kind 必须只看**实际落盘文件**：
    /// 粘贴图 `File.name = "blob"` 实际是 `image-<uuid>.png`，显示名要补 `.png` 且仍判 image；
    /// 显式名没有扩展名（或写成别的扩展名）不能把图片判成普通文件，也不能把普通文件判成图片。
    #[test]
    fn display_name_extension_and_subtype_follow_actual_file_not_display_name() {
        use crate::network::file::{
            classify_file_subtype_of_path, normalize_offer_name,
        };
        let dir = std::env::temp_dir().join(format!(
            "gosslan-display-name-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let png_bytes: &[u8] = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89";
        let jpg_bytes: &[u8] = b"\xff\xd8\xff\xe0\x00\x10JFIF\x00\x01\x01\x00\x00\x01\x00\x01\x00\x00\xff\xd9";
        // 无扩展名的真实图片（Chromium 剪贴板位图 / 用户去掉扩展名的文件）。
        let extless_png = dir.join("blob");
        let extless_jpg = dir.join("screenshot");
        let png = dir.join("image-uuid.png");
        let jpg = dir.join("screenshot.jpg");
        let pdf = dir.join("report.pdf");
        let code = dir.join("main.rs");
        std::fs::write(&extless_png, png_bytes).unwrap();
        std::fs::write(&extless_jpg, jpg_bytes).unwrap();
        std::fs::write(&png, png_bytes).unwrap();
        std::fs::write(&jpg, jpg_bytes).unwrap();
        std::fs::write(&pdf, b"%PDF-1.7 plain bytes").unwrap();
        std::fs::write(&code, b"fn main() {}").unwrap();

        // 扩展名补齐：只补缺失的，不改用户已有扩展名。
        assert_eq!(
            resolve_display_name_from(Some("blob"), None, "/tmp/blob", &png),
            "blob.png",
            "粘贴图 File.name='blob' 必须补上真实扩展名"
        );
        assert_eq!(
            resolve_display_name_from(Some("screenshot"), None, "/tmp/screenshot", &jpg),
            "screenshot.jpg"
        );
        assert_eq!(
            resolve_display_name_from(Some("报告 v1.2"), None, "/tmp/photo", &png),
            "报告 v1.2.png",
            "版本号样式的 .2 不算扩展名，应补真实扩展名"
        );
        assert_eq!(
            resolve_display_name_from(Some("季度周报.pdf"), None, "/tmp/report", &pdf),
            "季度周报.pdf",
            "已有扩展名原样保留"
        );
        assert_eq!(
            resolve_display_name_from(None, Some("blob"), "/app/sent/file-uuid.png", &png),
            "blob.png",
            "转发原消息的 content.name 缺扩展名时同样按实际文件补齐"
        );
        assert_eq!(
            resolve_display_name_from(None, None, "/tmp/截图 2026.PNG", &png),
            "截图 2026.PNG",
            "没有显式名/转发名时回落到源路径 basename"
        );
        assert_eq!(
            normalize_offer_name("blob", &png).as_deref(),
            Some("blob.png")
        );

        // subtype/kind：只看实际文件（扩展名 + 文件头兜底），与显示名无关。
        assert_eq!(classify_file_subtype_of_path(&png), "image");
        assert_eq!(
            classify_file_subtype_of_path(&extless_png),
            "image",
            "缺扩展名的真实 PNG 必须靠文件头判成 image"
        );
        assert_eq!(classify_file_subtype_of_path(&extless_jpg), "image");
        assert_eq!(classify_file_subtype_of_path(&pdf), "file");
        assert_eq!(classify_file_subtype_of_path(&code), "code");

        // 接线：两条发送路径的 subtype 都必须取自 staging 后的实际文件。
        let files = include_str!("files.rs");
        assert!(
            body_of(files, "async fn send_file(")
                .contains("let subtype = file::classify_file_subtype_of_path(&staged.path);"),
            "单聊发送必须按 staged 副本判 subtype"
        );
        let group = include_str!("group_announcements.rs");
        assert!(
            body_of(group, "async fn send_group_file_impl(")
                .contains("let subtype = file::classify_file_subtype_of_path(&p);"),
            "群文件发送必须按 staged 副本判 subtype"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// P3：写库摘要（会话列表 last_msg）与前端/搜索口径一致 —— 图片/文件都带显示名，
    /// 表情仍只显示 `[表情]`。直接跑 `preview_text`，并钉住六条写库路径真的调用它。
    #[test]
    fn stored_summaries_use_shared_preview_text_with_names() {
        let image = r#"{"name":"海边日落.png","path":"/app/sent/file-1111.png","size":9,"sha256":"cafebabe","subtype":"image","sticker":false}"#;
        assert_eq!(
            crate::protocol::preview_text("image", image),
            "[图片] 海边日落.png",
            "图片摘要必须带显示名（旧写法只写 [图片]）"
        );
        assert_eq!(
            crate::protocol::preview_text("file", r#"{"name":"季度周报.pdf","path":"/x","size":1}"#),
            "[文件] 季度周报.pdf"
        );
        assert_eq!(
            crate::protocol::preview_text("image", r#"{"name":"a.png","sticker":true}"#),
            "[表情]",
            "表情不暴露文件名"
        );
        assert_eq!(
            crate::protocol::preview_text("image", r#"{"path":"/x/a.png","size":1}"#),
            "[图片]",
            "无 name 的旧载荷不泄漏 JSON/路径"
        );

        // 写库路径：单聊发送、自聊文件、单聊接收、群发送、群接收气泡、中继接收。
        let files = include_str!("files.rs");
        assert_eq!(
            files.matches("let preview = crate::protocol::preview_text(&rec.kind, &rec.content);").count(),
            2,
            "单聊发送 + 自聊文件摘要必须走 preview_text"
        );
        for (label, src) in [
            ("单聊接收", include_str!("../network/transport/handle_file.rs")),
            ("群发送", include_str!("group_announcements.rs")),
            ("群接收气泡", include_str!("../network/transport/group_file.rs")),
        ] {
            assert!(
                src.contains("let preview = crate::protocol::preview_text(&rec.kind, &rec.content);"),
                "{label}摘要必须走 preview_text"
            );
        }
        assert!(
            include_str!("../network/transport/relay_file.rs")
                .contains("preview: crate::protocol::preview_text(&rec.kind, &rec.content),"),
            "中继接收摘要必须走 preview_text"
        );
        // 反例自证：旧的写死标签（图片丢名字/群文件另起标签）不得回流到这些写库路径。
        for (label, src) in [
            ("单聊发送", files),
            ("单聊接收", include_str!("../network/transport/handle_file.rs")),
            ("群发送", include_str!("group_announcements.rs")),
            ("群接收气泡", include_str!("../network/transport/group_file.rs")),
            ("中继接收", include_str!("../network/transport/relay_file.rs")),
        ] {
            assert!(
                !src.contains("format!(\"[文件] {name}\")")
                    && !src.contains("format!(\"[群文件] {name}\")")
                    && !src.contains("\"[图片]\".to_string()"),
                "{label}仍在手写摘要标签 ⇒ 与 preview_text/搜索口径分叉"
            );
        }
    }

    #[test]
    fn staged_copy_name_keeps_only_a_safe_extension() {
        let name = staged_copy_name(Path::new("/tmp/截图 2026.PNG"));
        assert!(name.starts_with("file-"), "{name}");
        assert!(name.ends_with(".png"), "大写扩展名要归一成小写：{name}");
        assert!(
            !name.contains(' ') && !name.contains("截图"),
            "名字里不许带原件名（可能含空格/路径符）：{name}"
        );
        let no_ext = staged_copy_name(Path::new("/tmp/无扩展名"));
        assert!(!no_ext.contains('.'), "没有扩展名就不该造一个：{no_ext}");
        let unicode_ext = staged_copy_name(Path::new("/tmp/a.图片"));
        assert!(
            !unicode_ext.contains('.'),
            "非 ASCII 扩展名一律丢掉：{unicode_ext}"
        );
        assert_ne!(
            staged_copy_name(Path::new("/tmp/a.png")),
            staged_copy_name(Path::new("/tmp/a.png")),
            "同一原件发两次也必须得到两个不同文件名（不能互相覆盖）"
        );
    }

    /// 自家目录之内必须放行。
    #[test]
    fn allows_files_inside_a_managed_dir() {
        let roots = vec![std::path::PathBuf::from("/app/data/downloads")];
        assert!(
            path_under_any(Path::new("/app/data/downloads/photo.png"), &roots),
            "收到的文件就在托管目录里，打开必须能成"
        );
    }

    /// 目录外一律拒绝 —— 含 Windows 侧最典型的两种写法。
    #[test]
    fn rejects_paths_outside_every_managed_dir() {
        let roots = vec![
            std::path::PathBuf::from("/app/data/downloads"),
            std::path::PathBuf::from("/app/data/cache"),
        ];
        for bad in [
            "C:/Windows/System32/cmd.exe",
            "/etc/passwd",
            "\\\\attacker\\share\\x.docx",
        ] {
            assert!(
                !path_under_any(Path::new(bad), &roots),
                "{bad} 不在托管目录内，不许交给系统默认应用"
            );
        }
    }

    /// **按分量**比，不是按字符串前缀：`downloads_evil` 不许被 `downloads` 放行。
    /// 这条是这一格里唯一会被"随手写成 starts_with 字符串比对"放过去的形状。
    #[test]
    fn sibling_dir_with_the_same_prefix_is_not_allowed() {
        let roots = vec![std::path::PathBuf::from("/app/data/downloads")];
        assert!(
            !path_under_any(Path::new("/app/data/downloads_evil/x.png"), &roots),
            "同前缀的隔壁目录不是自家目录"
        );
    }

    /// 多格托管目录里任意一格都算自家（收藏/缓存/合并转发暂存各有自己的合法用例）。
    #[test]
    fn any_of_several_managed_dirs_matches() {
        let roots = vec![
            std::path::PathBuf::from("/app/data/downloads"),
            std::path::PathBuf::from("/app/data/favorites/media"),
            std::path::PathBuf::from("/app/data/cache"),
        ];
        assert!(path_under_any(Path::new("/app/data/favorites/media/a.jpg"), &roots));
        assert!(path_under_any(Path::new("/app/data/cache/b.png"), &roots));
        assert!(!path_under_any(Path::new("/home/u/Desktop/c.docx"), &roots));
    }

    /// 空目录清单必须判"不放行" —— 否则 canonicalize 失败退化成空表时，边界会被静默打开。
    #[test]
    fn empty_root_list_denies_everything() {
        assert!(!path_under_any(
            Path::new("/app/data/downloads/a.png"),
            &[],
        ));
    }

    /* ---------------- SEC-01 / SOL-01：打开必须绑定到这条消息的传输台账 ---------------- */

    /// `file-{tid}` / `gfile-{tid}` 都要能还原出 tid；其它形状（合并转发、普通文本）返回 None。
    /// 前缀解析在这条链上只有一份，错一处就会把"无台账"误判成"有台账"。
    #[test]
    fn owner_prefix_maps_to_transfer_id() {
        assert_eq!(transfer_id_of_owner("file-t1"), Some("t1"));
        assert_eq!(transfer_id_of_owner("gfile-t1"), Some("t1"));
        for bad in ["merge-1", "t1", "file", "gfile", "", "GFile-t1"] {
            assert_eq!(
                transfer_id_of_owner(bad),
                None,
                "{bad} 不是文件消息的 msg_id 形状"
            );
        }
    }

    /// **SEC-01 的核心回归**：台账说这条消息的文件是 A，消息载荷却让本机打开 B
    /// （B 可以是下载目录里此前投递的 `.command`）⇒ 必须拒绝。
    /// 旧实现只比目录，A 与 B 同在 downloads 内时会放行。
    #[test]
    fn forged_payload_path_is_rejected_when_ledger_points_elsewhere() {
        let ledger = Path::new("/app/data/downloads/real.pdf");
        let forged = Path::new("/app/data/downloads/payload.command");
        assert_eq!(
            ledger_path_owns(forged, Some(ledger)),
            Err("OPEN_PATH_NOT_OWNED"),
            "载荷路径与台账不一致时必须拒绝"
        );
    }

    /// 合法路径：前端取的就是台账那一份，必须放行。
    #[test]
    fn ledger_owned_path_is_allowed() {
        let path = Path::new("/app/data/downloads/real.pdf");
        assert_eq!(ledger_path_owns(path, Some(path)), Ok(()));
    }

    /// 台账行不存在（群文件第一条进度之前、或纯 merge 内容）⇒ 未绑定的必须拒绝，
    /// 不能因为"查不到"就退化成"目录内都放行"。
    #[test]
    fn missing_ledger_row_is_unbound_not_allowed() {
        assert_eq!(
            ledger_path_owns(Path::new("/app/data/downloads/x.pdf"), None),
            Err("OPEN_PATH_UNBOUND")
        );
    }

    /// 审计 2026-11-03 第 3 项：`open_file_native` 的慢活（canonicalize + 台账锁 + 系统打开）
    /// 必须在 spawn_blocking 里且被等待 —— 旧形状是 async 宏贴同步 fn，整段占 tokio worker。
    /// 正控：把 spawn_blocking 摘掉（改回同步体）第一条断言必须红。
    #[test]
    fn open_file_native_does_not_run_on_the_ipc_thread() {
        let src = include_str!("files.rs");
        let i = src
            .find("pub async fn open_file_native(")
            .expect("open_file_native 入口改名了，这条守卫要跟着重写");
        let j = src
            .find("fn open_file_native_blocking(")
            .expect("blocking 内瓣不见了（慢活又回到 IPC 线程了）");
        let head = &src[i..j];
        assert!(
            head.contains("spawn_blocking"),
            "open_file_native 必须把慢活投进 spawn_blocking"
        );
        assert!(head.contains(".await"), "必须等 blocking 任务（返回值语义不变）");
    }

    #[test]
    fn save_as_preserves_original_name_across_staging_and_existing_copies() {
        let root = tempfile::tempdir().unwrap();
        let original = "报价.v2.xlsx";
        let managed = root.path().join(staged_copy_name(Path::new(original)));
        std::fs::write(&managed, b"new bytes").unwrap();
        let display = resolve_display_name_from(None, Some(original), managed.to_str().unwrap(), &managed);
        assert_eq!(display, original);
        let destination = root.path().join(display);
        std::fs::write(&destination, b"first").unwrap();
        let first_copy = root.path().join("报价.v2 (1).xlsx");
        std::fs::write(&first_copy, b"second").unwrap();
        super::copy_file_unique(&managed, &destination).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"first");
        assert_eq!(std::fs::read(&first_copy).unwrap(), b"second");
        assert_eq!(std::fs::read(root.path().join("报价.v2 (2).xlsx")).unwrap(), b"new bytes");
        assert_eq!(std::fs::read(&managed).unwrap(), b"new bytes");
    }

    #[test]
    fn save_as_concurrent_extensionless_files_keep_both_payloads_and_no_failed_placeholder() {
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("README");
        let missing = root.path().join("absent");
        assert!(super::copy_file_unique(&missing, &destination).is_err());
        assert!(!destination.exists());
        let barrier = std::sync::Barrier::new(2);
        std::thread::scope(|scope| {
            for name in ["input-a", "input-b"] {
                let source = root.path().join(name);
                std::fs::write(&source, name).unwrap();
                let (start, dest) = (&barrier, &destination);
                scope.spawn(move || {
                    start.wait();
                    super::copy_file_unique(&source, dest).unwrap();
                });
            }
        });
        let mut payloads = [
            std::fs::read_to_string(&destination).unwrap(),
            std::fs::read_to_string(root.path().join("README (1)")).unwrap(),
        ];
        payloads.sort();
        assert_eq!(payloads, ["input-a", "input-b"]);
    }

    /// 中文 / 多点 / 无后缀 / 已有 (1)：编号插在最后一个扩展名之前，旧文件字节一律不动。
    /// 反例自证：如果实现退回 `std::fs::copy`（覆盖同名），第一条字节比较就会红。
    #[test]
    fn copy_file_unique_numbers_before_extension_and_never_overwrites() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.bin");
        std::fs::write(&source, b"payload").unwrap();

        let multi = root.path().join("报价.v2.xlsx");
        std::fs::write(&multi, b"first").unwrap();
        std::fs::write(root.path().join("报价.v2 (1).xlsx"), b"second").unwrap();
        let written = super::copy_file_unique(&source, &multi).unwrap();
        assert_eq!(written, root.path().join("报价.v2 (2).xlsx"));
        assert_eq!(std::fs::read(&multi).unwrap(), b"first");
        assert_eq!(std::fs::read(root.path().join("报价.v2 (1).xlsx")).unwrap(), b"second");
        assert_eq!(std::fs::read(root.path().join("报价.v2 (2).xlsx")).unwrap(), b"payload");

        let readme = root.path().join("README");
        std::fs::write(&readme, b"old-readme").unwrap();
        std::fs::write(root.path().join("README (1)"), b"old-readme-1").unwrap();
        let written = super::copy_file_unique(&source, &readme).unwrap();
        assert_eq!(written, root.path().join("README (2)"), "无后缀文件编号跟在整名后");
        assert_eq!(std::fs::read(&readme).unwrap(), b"old-readme");

        let fresh = root.path().join("报告 终稿.PDF");
        let written = super::copy_file_unique(&source, &fresh).unwrap();
        assert_eq!(written, fresh, "无重名时必须保留用户/展示的原始名字");
        assert_eq!(std::fs::read(&fresh).unwrap(), b"payload");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 失败清理：缺源 / 目录源 / 缺父目录 / 目的地是文件夹 ⇒ 都不产生空文件、半截文件或暂存垃圾；
    /// 目录目的地也不许在隔壁造一个同名副本。
    #[test]
    fn copy_file_unique_failure_leaves_no_empty_or_partial_file_and_no_temp() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.bin");
        std::fs::write(&source, b"payload").unwrap();

        let missing = root.path().join("nope.bin");
        assert!(super::copy_file_unique(&missing, &root.path().join("out.bin")).is_err());
        assert!(!root.path().join("out.bin").exists(), "源不存在时许诺的空文件都不该出现");

        assert!(super::copy_file_unique(root.path(), &root.path().join("dir-src.bin")).is_err());
        assert!(!root.path().join("dir-src.bin").exists(), "目录不能被另存成文件");

        let nowhere = root.path().join("no-such-dir").join("out.bin");
        assert!(super::copy_file_unique(&source, &nowhere).is_err());
        assert!(!root.path().join("no-such-dir").exists(), "不能为另存悄悄创建用户没选的目录");

        let folder = root.path().join("a-folder");
        std::fs::create_dir(&folder).unwrap();
        assert!(
            super::copy_file_unique(&source, &folder).is_err(),
            "目的地是文件夹必须报错，而不是把文件夹当重名文件继续编号"
        );
        assert!(!root.path().join("a-folder (1)").exists(), "不许在文件夹旁边造同名副本");

        let names: Vec<String> = std::fs::read_dir(root.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !names.iter().any(|n| n.starts_with(".gosslan-save-")),
            "失败后不许留下暂存文件：{names:?}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 图片另存（字节通道）也必须排他编号、保留旧文件、取消/空目的地不产生文件。
    #[test]
    fn image_save_data_uses_exclusive_numbering_and_never_overwrites() {
        use base64::Engine as _;
        let root = tempfile::tempdir().unwrap();
        let destination = root.path().join("图片.png");
        std::fs::write(&destination, b"old").unwrap();
        std::fs::write(root.path().join("图片 (1).png"), b"old-1").unwrap();
        let b64 = base64::engine::general_purpose::STANDARD.encode(b"new-image-bytes");
        super::save_data_file_blocking(b64, destination.to_string_lossy().into_owned()).unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"old");
        assert_eq!(std::fs::read(root.path().join("图片 (1).png")).unwrap(), b"old-1");
        assert_eq!(
            std::fs::read(root.path().join("图片 (2).png")).unwrap(),
            b"new-image-bytes"
        );

        let b64 = base64::engine::general_purpose::STANDARD.encode(b"abc");
        assert!(
            super::save_data_file_blocking(b64.clone(), String::new()).is_err(),
            "空目的地（对话框取消/异常）必须报错且不落盘"
        );
        assert!(
            super::save_data_file_blocking(
                b64,
                root.path().join("missing").join("x.png").to_string_lossy().into_owned()
            )
            .is_err()
        );
        assert!(!root.path().join("missing").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Windows 非法字符 / 保留设备名按平台规则改写，扩展名保留；Linux/macOS 不误改用户名字。
    #[test]
    fn save_destination_rewrites_platform_illegal_chars_and_keeps_extension() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.bin");
        std::fs::write(&source, b"x").unwrap();
        let written = super::copy_file_unique(&source, &root.path().join("报告:终稿?.xlsx")).unwrap();
        let expected = if cfg!(windows) {
            "报告_终稿_.xlsx"
        } else {
            "报告:终稿?.xlsx"
        };
        assert_eq!(written.file_name().unwrap().to_str().unwrap(), expected);
        let reserved = super::copy_file_unique(&source, &root.path().join("CON.xlsx")).unwrap();
        let expected = if cfg!(windows) { "_CON.xlsx" } else { "CON.xlsx" };
        assert_eq!(reserved.file_name().unwrap().to_str().unwrap(), expected);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn set_mtime(path: &Path, when: std::time::SystemTime) {
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(when).unwrap();
    }

    /// 打开副本：展示名命名、重名编号、与源文件是独立 inode（改副本不改源/不改兄弟副本）、
    /// 过期与超总量清理、本次 keep 永不删、UUID 内部名换成中性名。
    #[test]
    fn open_copies_are_independent_named_and_pruned() {
        let root = tempfile::tempdir().unwrap();
        let uuid = uuid::Uuid::new_v4();
        let source = root.path().join(format!("file-{uuid}.xlsx"));
        std::fs::write(&source, b"original bytes").unwrap();
        let view = root.path().join("open-copies");

        let first = super::write_view_copy(&source, &view, "报价.v2.xlsx").unwrap();
        assert_eq!(first.file_name().unwrap().to_str().unwrap(), "报价.v2.xlsx");
        let second = super::write_view_copy(&source, &view, "报价.v2.xlsx").unwrap();
        assert_eq!(
            second.file_name().unwrap().to_str().unwrap(),
            "报价.v2 (1).xlsx",
            "同一文件开两次不能互相顶掉"
        );
        // 外部编辑器改打开副本：源文件与另一份副本的字节都不受影响。
        std::fs::write(&first, b"edited by external editor").unwrap();
        assert_eq!(std::fs::read(&source).unwrap(), b"original bytes");
        assert_eq!(std::fs::read(&second).unwrap(), b"original bytes");

        assert_eq!(
            super::choose_open_copy_name(Some("报价.v2.xlsx"), &source),
            "报价.v2.xlsx",
            "可信展示名优先"
        );
        assert_eq!(
            super::choose_open_copy_name(None, &source),
            "unnamed.xlsx",
            "没有元数据时 UUID 内部名不能给外部编辑器看，给中性名+扩展名"
        );
        assert_eq!(
            super::choose_open_copy_name(Some(&format!("file-{uuid}.xlsx")), &source),
            "unnamed.xlsx",
            "元数据本身是内部 UUID 名时同样降级为中性名"
        );
        let received = root.path().join("季度周报.PDF");
        assert_eq!(
            super::choose_open_copy_name(None, &received),
            "季度周报.PDF",
            "非内部名的源 basename 原样保留"
        );

        // 清理：过期删除；未过期/keep/子目录保留。
        let old = view.join("old.bin");
        let recent = view.join("recent.bin");
        let keep = view.join("keep.bin");
        let subdir = view.join("not-a-file");
        std::fs::write(&old, vec![1u8; 100]).unwrap();
        std::fs::write(&recent, vec![2u8; 50]).unwrap();
        std::fs::write(&keep, vec![3u8; 50]).unwrap();
        std::fs::create_dir(&subdir).unwrap();
        let now = std::time::SystemTime::now();
        set_mtime(&old, now - std::time::Duration::from_secs(10 * 24 * 60 * 60));
        set_mtime(&recent, now - std::time::Duration::from_secs(60));
        set_mtime(&keep, now);
        super::prune_open_copies_with(
            &view,
            &keep,
            std::time::Duration::from_secs(7 * 24 * 60 * 60),
            200,
        );
        assert!(!old.exists(), "超过 7 天的打开副本必须回收");
        assert!(
            recent.exists() && keep.exists() && subdir.exists(),
            "未过期副本、本次 keep、子目录都不许删"
        );

        // 超总量：从旧到新删，keep 即使本身超过预算也绝不删。
        let a = view.join("a.bin");
        let b = view.join("b.bin");
        std::fs::write(&a, vec![4u8; 100]).unwrap();
        std::fs::write(&b, vec![5u8; 100]).unwrap();
        set_mtime(&a, now - std::time::Duration::from_secs(120));
        set_mtime(&b, now - std::time::Duration::from_secs(60));
        super::prune_open_copies_with(
            &view,
            &keep,
            std::time::Duration::from_secs(7 * 24 * 60 * 60),
            100,
        );
        assert!(!a.exists() && !b.exists(), "超总量时必须先从旧副本回收");
        assert!(keep.exists(), "本次刚打开的 keep 永不删");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 展示名收口：转发旧消息缺 `content.name` 或历史元数据本身是内部 UUID 名时，
    /// 不能把 `file-<uuid>.xlsx` / 收藏副本 `<uuid>.pdf` 拿上屏；给带后缀的中性名。
    #[test]
    fn display_names_never_fall_back_to_internal_storage_uuids() {
        let uuid = uuid::Uuid::new_v4();
        let sent = format!("/app/sent/file-{uuid}.xlsx");
        let favorite = format!("/app/favorites/{uuid}.pdf");
        assert_eq!(
            resolve_display_name_from(None, None, &sent, Path::new("x.xlsx")),
            "unnamed.xlsx"
        );
        assert_eq!(
            resolve_display_name_from(None, None, &favorite, Path::new("x.pdf")),
            "unnamed.pdf",
            "收藏副本的裸 UUID 名不是展示名"
        );
        assert_eq!(
            resolve_display_name_from(
                None,
                Some(&format!("file-{uuid}.xlsx")),
                &sent,
                Path::new("x.xlsx")
            ),
            "unnamed.xlsx",
            "历史元数据若就是内部副本名，同样不能上屏"
        );
        assert_eq!(
            resolve_display_name_from(None, Some("报价.v2.xlsx"), &sent, Path::new("x.xlsx")),
            "报价.v2.xlsx"
        );
        assert_eq!(
            resolve_display_name_from(Some("季度周报.pdf"), None, &favorite, Path::new("x.pdf")),
            "季度周报.pdf"
        );
        assert_eq!(
            resolve_display_name_from(None, None, "/tmp/季度周报", Path::new("x.pdf")),
            "季度周报.pdf",
            "缺名时按实际文件补已知后缀"
        );
        assert_eq!(
            resolve_display_name_from(None, None, "/tmp/截图 2026.PNG", Path::new("x.png")),
            "截图 2026.PNG"
        );
        // 同一份内容以两个名字转发时，各自保留各自的展示名（与物理路径无关）。
        assert_eq!(
            resolve_display_name_from(Some("第一版.docx"), None, "/app/sent/file-shared.docx", Path::new("x.docx")),
            "第一版.docx"
        );
        assert_eq!(
            resolve_display_name_from(Some("第二版.docx"), None, "/app/sent/file-shared.docx", Path::new("x.docx")),
            "第二版.docx"
        );
        assert!(super::is_internal_copy_name(&format!("file-{uuid}.png")));
        assert!(super::is_opaque_storage_name(&format!("{uuid}.bin")));
        assert!(!super::is_opaque_storage_name("报价.v2.xlsx"));
    }

    /// 接线判据 + 反例自证：三条另存出口 + staging 都走同一个排他写入口（不许回到覆盖写/直拷），
    /// 打开/剪贴板都先做独立副本，图片另存也过同一份归属判据。
    #[test]
    fn every_save_as_and_open_path_uses_the_one_exclusive_writer() {
        let helpers = include_str!("helpers.rs");
        let copy = body_of(helpers, "pub async fn copy_file(");
        assert!(
            copy.contains("copy_file_unique(") && copy.contains("ownerless_copy_source_allowed("),
            "copy_file 必须走排他另存，且无 msg_id 时也要有来源白名单"
        );
        let media = body_of(helpers, "pub async fn save_media_as(");
        assert!(
            media.contains("copy_file_unique("),
            "图片另存（后端直拷）必须走 copy_file_unique"
        );
        assert!(
            media.contains("owned_payload_rejection("),
            "图片另存给了 msg_id 也必须回绑消息台账，不能绕开归属校验"
        );
        let data = body_of(helpers, "fn save_data_file_blocking(");
        assert!(
            data.contains("write_new_unique("),
            "base64 图片另存必须走同一个排他写入口"
        );
        assert!(
            !data.contains("std::fs::write("),
            "图片另存退回 std::fs::write 就是覆盖同名/留半截文件"
        );
        assert!(
            !helpers.contains("std::fs::copy(&src, &dst)"),
            "旧的裸 std::fs::copy 另存写法不许回流"
        );
        let clipboard = body_of(helpers, "pub async fn copy_file_to_clipboard(");
        assert!(
            clipboard.contains("clipboard_view_path("),
            "剪贴板必须先把共享托管文件换成独立副本再交给外部程序"
        );

        let files = include_str!("files.rs");
        let stage = body_of(files, "async fn stage_outgoing_file(");
        assert!(
            stage.contains("copy_file_unique(") && !stage.contains("std::fs::copy("),
            "发送前 staging 副本也要排他完整写入（失败不留半截/空文件）"
        );
        let open = body_of(files, "fn open_file_native_blocking(");
        assert!(
            open.contains("open_private_copy("),
            "打开外部编辑器前必须对 sent/favorites 共享文件做独立副本"
        );
        let copy_at = open.find("open_private_copy(").unwrap();
        let open_at = open.find("open_path_native(").unwrap();
        assert!(
            copy_at < open_at,
            "独立副本必须排在 open_path_native 之前（顺序反了还是把共享 inode 交给外部）"
        );
        let helper = body_of(files, "fn open_private_copy(");
        assert!(
            helper.contains("s.sent_dir.clone()")
                && helper.contains("s.favorites_dir.clone()")
                && helper.contains("downloads_dir")
                && helper.contains("RECEIVE_HISTORY_KEY")
                && helper.contains("cache_dir.join(\"open-copies\")")
                && helper.contains("write_view_copy("),
            "共享范围必须覆盖 sent/favorites/当前与历史接收目录（接收落盘也会被硬链接）→ cache/open-copies"
        );
        let view = body_of(files, "fn write_view_copy(");
        assert!(
            view.contains("copy_file_unique(") && view.contains("prune_open_copies("),
            "打开副本要排他创建并做清理"
        );

        // 反例自证：把另存 helper 换回裸写/裸拷，上面用来判它的形状必须不成立。
        let legacy_data = data.replacen("write_new_unique(", "std::fs::write(", 1);
        assert!(
            legacy_data.contains("std::fs::write(") && !legacy_data.contains("write_new_unique("),
            "正控失效：换掉调用后旧判据仍匹配"
        );
        let legacy_open = open.replacen("open_private_copy(", "open_private_copy_DISABLED(", 1);
        assert!(
            !legacy_open.contains("open_private_copy("),
            "正控失效：换掉独立副本调用后判据仍匹配"
        );
    }

    /// P0 #2 回归：「对端可控路径」出口必须**共用同一份**判据。
    ///
    /// 2026-10-27 复核暴露的形状正是"判据存在、但只在一条链上"：`open_file_native` 有
    /// 台账回绑，`copy_file`（另存为）与 `send_file_auto` / `send_group_file`（转发）
    /// 却只有 `is_file()`。这里按**调用点**钉出现次数，钉存在性挡不住"只接上一条"。
    #[test]
    fn save_as_and_forward_share_the_same_ownership_gate() {
        assert_eq!(
            include_str!("files.rs")
                .matches("owned_payload_rejection(")
                .count(),
            3,
            "files.rs：定义 1 + 打开 1 + 单聊转发 1"
        );
        assert_eq!(
            include_str!("helpers.rs")
                .matches("owned_payload_rejection(")
                .count(),
            2,
            "helpers.rs：另存文件（copy_file）+ 另存图片（save_media_as）"
        );
        assert_eq!(
            include_str!("group_announcements.rs")
                .matches("owned_payload_rejection(")
                .count(),
            1,
            "group_announcements.rs：群转发"
        );
    }

    /// 撤回附件能成立的前提：**撤回命令里真的先把传输停了**（2026-10-28 口径变更）。
    ///
    /// 只断言"函数存在"是半个守卫：这条链的价值全在"撤回命令调了它、且排在物化之前"。
    /// 所以钉两个命令各自的调用次数（1+1=2）与相对顺序。
    #[test]
    fn recall_commands_cancel_the_transfer_before_they_materialize() {
        fn body<'a>(src: &'a str, start: &str) -> &'a str {
            let i = src.find(start).unwrap_or_else(|| panic!("找不到 {start}"));
            let rest = &src[i + start.len()..];
            let end = rest.find("\npub async fn ").unwrap_or(rest.len());
            &rest[..end]
        }

        let chat = include_str!("chat.rs");
        let group = include_str!("group_announcements.rs");
        let calls = chat.matches("cancel_transfer_for_recalled_message(").count()
            + group.matches("cancel_transfer_for_recalled_message(").count();
        assert_eq!(
            calls, 2,
            "单聊 / 群 两个撤回命令各要调一次取消（改名/搬家时这里必须同步）"
        );

        for (name, src, start) in [
            ("chat.rs", chat, "pub async fn recall_message("),
            (
                "group_announcements.rs",
                group,
                "pub async fn recall_group_message(",
            ),
        ] {
            let fn_body = body(src, start);
            let cancel = fn_body
                .find("cancel_transfer_for_recalled_message(")
                .unwrap_or_else(|| panic!("{name} 的撤回命令没有先停传输"));
            let payload = fn_body
                .find("RecallPayload {")
                .unwrap_or_else(|| panic!("{name} 的撤回命令找不到载荷构造"));
            assert!(
                cancel < payload,
                "{name}：取消必须排在撤回物化之前（否则对端会先看到已撤回、字节还在流）"
            );
        }

        // 群主撤回是**收到帧那一侧**也要停传输：否则"群主把这条撤了、甲还在往全群发字节"。
        // 而那一侧必须**不再外发通知** —— 这条 recall 帧本来就全群广播过，
        // 每台都再发一份 FileCancel 就成一个撤回引发 N 份取消通知（回声）。
        let gossip = include_str!("../network/transport/gossip.rs");
        assert_eq!(
            gossip.matches("cancel_transfer_for_recalled_message(").count(),
            1,
            "接收侧停传输只许这一处出口（多处各写一份迟早漂）"
        );
        assert!(
            gossip.contains("CancelNotify::LocalOnly"),
            "接收侧必须用 LocalOnly；换成 Peers 就是每台都对外广播取消"
        );
        assert!(
            !gossip.contains("CancelNotify::Peers"),
            "接收侧出现 Peers ⇒ 一个撤回帧被 N 台各广播一份 FileCancel（回声）"
        );
        for (name, src) in [("chat.rs", chat), ("group_announcements.rs", group)] {
            assert!(
                src.contains("CancelNotify::Peers"),
                "{name}：发起侧要照常通知对端，常量名不写进去判据就抓不到换掉的另一半"
            );
        }
    }

    /// 撤回的**三笔写**必须一笔事务收口（B1-F6，5.15.50）。
    ///
    /// 原先三个调用点各自 `insert_recall(..).ok(); materialize_recall(..).ok();
    /// refresh_conversation_summary(..)`：前两笔一旦一笔成一笔败就**永久分裂**
    /// （`is_recalled` 说"撤过"、正文还在；幂等短路只看墓碑 ⇒ 重试也补不上），
    /// 而预览那一笔还各写一遍、漏一处就是"正文清了、列表还挂着原文"。
    ///
    /// 现在：所有撤回都走 `db::apply_recall`（墓碑 + 物化 + 预览**同一个事务**）。
    /// 判据改成两半：① 三个调用点只许调 `apply_recall`，不许再直接碰那两个原语；
    /// ② `apply_recall` 自己的块体里，物化之后必须紧跟预览重算（顺序错了算出来还是原文）。
    #[test]
    fn every_recall_site_goes_through_the_transactional_apply() {
        let sites = [
            ("commands/chat.rs", include_str!("chat.rs")),
            ("commands/group_announcements.rs", include_str!("group_announcements.rs")),
            (
                "network/transport/gossip.rs",
                include_str!("../network/transport/gossip.rs"),
            ),
        ];
        for (name, src) in sites {
            assert_eq!(
                src.matches("db::apply_recall(").count(),
                1,
                "{name}：撤回必须走一笔事务的 `db::apply_recall`（现数不是 1）"
            );
            for raw in ["db::insert_recall(", "db::materialize_recall("] {
                assert!(
                    !src.contains(raw),
                    "{name}：又直接调 `{raw}` 了 ⇒ 那一笔落在事务外，分裂的窗口回来了"
                );
            }
        }
        // ② 事务内部：物化之后必须紧跟预览重算（顺序反了算出来还是原文）
        let recalls = include_str!("../db/recalls.rs");
        let body_at = recalls
            .find("pub fn apply_recall(")
            .expect("apply_recall 搬家了 ⇒ 同步改这条判据");
        let body = &recalls[body_at..];
        let m = body.find("materialize_recall(&tx").expect("apply_recall 里没有物化");
        let r = body
            .find("refresh_conversation_summary(&tx")
            .expect("apply_recall 里没有预览重算");
        let c = body.find("tx.commit()").expect("apply_recall 没有 commit");
        assert!(m < r && r < c, "事务内的顺序必须是 物化 → 预览重算 → commit（现 m={m} r={r} c={c}）");
    }

    /// 群主那一档**被接上了**的判据（纯函数测得再全，命令层永远传 Author 就是零功能）。
    ///
    /// 三条各自点名一处会被悄悄退回的形状：① 群命令退回 Author（功能整体消失，而所有
    /// 纯函数用例照绿）；② 单聊那边"顺手也给了群主档"（单聊没有群主，等于任何人可撤）；
    /// ③ 接收侧不再走那份统一判据（改回只认作者 ⇒ 群主撤了、别人那台不消失，
    /// 选档的**行为**（审计 TST-07）：真/假两格各选哪一档。
    #[test]
    fn recall_authority_follows_local_creator() {
        // `group_announcements.rs` 是被 `group_files.rs` 里 `include!` 进来的 ⇒ 它的项
        // 落在 `commands` 模块里（`include!` 是文本粘贴，模块路径 ≠ 文件路径）。
        use crate::commands::recall_authority_for;
        use crate::protocol::RecallAuthority;
        assert_eq!(recall_authority_for(true), RecallAuthority::GroupCreator, "本机是群主 ⇒ 特权档");
        assert_eq!(recall_authority_for(false), RecallAuthority::Author, "不是群主 ⇒ 只有作者档");
    }

    /// 或反过来放宽成"谁都能撤"）。
    #[test]
    fn creator_recall_authority_is_wired_on_both_ends() {
        let group = include_str!("group_announcements.rs");
        let chat = include_str!("chat.rs");
        let gossip = include_str!("../network/transport/gossip.rs");

        // 钉的是**选档那一处调用**，不是那个标识符在文件里出现过 —— 受众提示那半个分支
        // 也写着同一个标识符，只断言"出现过"会把它当成已接上（本仓在存在性断言上反复付账）。
        // 2026-10-29 把 `if is_creator {…} else {…}` 抽成纯函数后，这里钉"命令确实调它"，
        // "真/假各选哪档"由下面的行为用例判（审计 TST-07：形状断言不算行为）。
        assert!(
            group.contains("let authority = recall_authority_for(is_manager);"),
            "群撤回命令必须按本地群主/管理员身份现选档位；只留纯函数 = 功能根本没接上"
        );
        assert!(
            !group.contains("CancelNotify::LocalOnly"),
            "发起侧不该用 LocalOnly（那等于发起撤回的人自己不再通知对端）"
        );
        assert!(
            group.contains("g.is_manager(&s.device_id)"),
            "管理身份必须现读本地库里那份 creator/admins；换成别的来源就是把授权交给发帧人自报"
        );
        assert!(
            !chat.contains("RecallAuthority::GroupCreator"),
            "单聊没有群主这一档：那边出现 GroupCreator 等于让任何人撤任何消息"
        );
        // 接收侧有**两个时刻**要判同一件事：撤回帧先到（目标已落库）、被撤的消息后到
        // （先撤后到，那一刻才知道作者/类型/会话）。两处必须走**同一份**判据，
        // 且后到那一处只复核、不再写墓碑 —— 钉的是这两个语义，不是"调用次数等于几"。
        let judge_calls = gossip.matches("recall_receive_allowed(").count();
        assert!(
            judge_calls >= 2,
            "接收侧两个时刻都该走那份判据，现数到 {judge_calls} 处 ⇒ 少一处就是有一条通道不复核"
        );
        // 墓碑的写入口自 5.15.50 起只剩一处：`db::apply_recall` 内部（一笔事务）。
        // 三个调用点都只许调 apply_recall ⇒ `db::insert_recall(` 在这三份源码里现数 0。
        for (name, src) in [("chat.rs", chat), ("group_announcements.rs", group), ("gossip.rs", gossip)] {
            assert!(
                !src.contains("db::insert_recall("),
                "{name}：又出现直接写墓碑的调用 ⇒ 那是事务外的第二条状态来源"
            );
        }
        assert_eq!(
            gossip.matches("db::apply_recall(").count(),
            1,
            "接收侧那一臂必须走一笔事务的 apply_recall（现数不是 1）"
        );
    }

    /// 拖进来的路径先读元数据（确认弹窗要显示"名字 + 大小 + 是不是文件夹"）。
    /// 这条命令只读、不发送：目录必须能被认出来（前端据此在确认框里剔掉并说明）。
    #[test]
    fn inspect_drop_paths_reports_name_size_and_directory() {
        let dir = std::env::temp_dir().join(format!("gosslan-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, b"hello").unwrap();

        let out = inspect_drop_paths_blocking(vec![
            file.to_string_lossy().to_string(),
            dir.to_string_lossy().to_string(),
            String::new(),
        ]);
        assert_eq!(out.len(), 2, "空路径要剔掉，文件和目录都要留着给前端判断");
        assert_eq!(out[0].name, "a.txt");
        assert_eq!(out[0].size, 5);
        assert!(!out[0].is_dir);
        assert!(out[1].is_dir, "目录必须被认出来 —— 发送链路只收普通文件");
        assert_eq!(out[1].size, 0, "目录的大小没有意义");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 有界：一次最多 200 条（拖 500 个文件进来不许把 IPC 撑爆）。
    #[test]
    fn inspect_drop_paths_is_capped() {
        let paths: Vec<String> = (0..500).map(|i| format!("/nonexistent/{i}.bin")).collect();
        assert_eq!(inspect_drop_paths_blocking(paths).len(), 200);
    }

    /* ---------------- 群文件面板：发送者没有 recipient 行是常态，不是读库失败 ---------------- */

    fn memdb_with_group(sender: &str) -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::SCHEMA).unwrap();
        conn.execute(
            "INSERT INTO groups(id, name, creator, created_at) VALUES('g1', 'g', ?1, 1)",
            rusqlite::params![sender],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO group_members(group_id, device_id) VALUES('g1', ?1)",
            rusqlite::params![sender],
        )
        .unwrap();
        conn
    }

    fn group_file(transfer_id: &str, sender_id: &str) -> crate::state::GroupFile {
        crate::state::GroupFile {
            transfer_id: transfer_id.to_string(),
            group_id: "g1".to_string(),
            sender_id: sender_id.to_string(),
            name: "a.bin".to_string(),
            size: 1,
            sha256: String::new(),
            status: "pending".to_string(),
            created_at: 1,
            scope: "chat".to_string(),
            todo_id: String::new(),
        }
    }

    /// 2026-11-09 报障的回归：自己发的群文件**没有 recipient 行**（`send_group_file`
    /// 的成员过滤不含自己）。旧实现把这一格当成读库失败，于是群里有自己发过的文件时，
    /// 「群文件」面板每次打开都只显示「群文件读取失败」+ 重试，重试照样失败。
    #[test]
    fn own_group_file_without_recipient_row_is_remote_not_an_error() {
        let conn = memdb_with_group("me");
        let own = group_file("gf-own", "me");
        crate::db::insert_group_file(&conn, &own).unwrap();
        let (state, path) = group_file_local_state(&conn, "me", &own)
            .expect("自己发的文件没有 recipient 行是常态，不许整面板报错");
        assert_eq!(state, "remote");
        assert_eq!(path, None);
    }

    /// 非发送者缺行同样是合法的（早于本机入群 / 历史同步只同步元数据）⇒ 未取到，可重新获取。
    #[test]
    fn missing_recipient_row_for_peer_file_is_remote() {
        let conn = memdb_with_group("peer");
        let peer = group_file("gf-peer", "peer");
        crate::db::insert_group_file(&conn, &peer).unwrap();
        assert_eq!(
            group_file_local_state(&conn, "me", &peer).unwrap().0,
            "remote"
        );
    }

    /// 正向对照：我自己的 recipient 行在途 => receiving；`completed` 但磁盘无文件 => remote。
    #[test]
    fn my_recipient_row_still_maps_to_receiving_or_remote() {
        let conn = memdb_with_group("peer");
        let peer = group_file("gf-peer", "peer");
        crate::db::insert_group_file(&conn, &peer).unwrap();
        conn.execute(
            "INSERT INTO group_file_recipients(transfer_id, recipient_id, status, progress, updated_at)
             VALUES('gf-peer', 'me', 'pending', 0.0, 1)",
            [],
        )
        .unwrap();
        assert_eq!(
            group_file_local_state(&conn, "me", &peer).unwrap().0,
            "receiving"
        );
        conn.execute(
            "UPDATE group_file_recipients SET status = 'completed'
             WHERE transfer_id = 'gf-peer' AND recipient_id = 'me'",
            [],
        )
        .unwrap();
        // 没有 file_transfers 路径 ⇒ 磁盘上确实没有，只能算「未取到」。
        assert_eq!(
            group_file_local_state(&conn, "me", &peer).unwrap().0,
            "remote"
        );
    }

    /// 反例自证：真正读库失败**必须**上抛，不能被"缺行合法"顺手吞成「未取到」。
    #[test]
    fn genuine_recipient_read_failure_still_surfaces() {
        let conn = memdb_with_group("peer");
        let peer = group_file("gf-peer", "peer");
        crate::db::insert_group_file(&conn, &peer).unwrap();
        conn.execute_batch("DROP TABLE group_file_recipients").unwrap();
        let err = group_file_local_state(&conn, "me", &peer)
            .expect_err("表读不出来必须上抛，否则面板会把故障编成「未取到」");
        assert!(err.contains("code=GFILE_MY_STATUS_READ_FAILED"), "{err}");
    }

    /// 审计 P1 反例自证：台账收尾逐条尝试，首条失败**不短路**，其余仍被尝试。
    /// 把修复换回 `Iterator::all` 时这条会红（all 首 Err 即停，attempted 只剩 [1, 2]）。
    #[test]
    fn cancel_ledger_attempts_every_row_even_when_one_fails() {
        let rows = [1, 2, 3, 4];
        let mut attempted = Vec::new();
        let (ok, failed) = commit_each_no_short_circuit(&rows, |r| {
            attempted.push(*r);
            if *r == 2 {
                Err::<(), &str>("inject")
            } else {
                Ok::<(), &str>(())
            }
        });
        assert_eq!(attempted, vec![1, 2, 3, 4], "首条失败后必须继续尝试其余记录");
        assert_eq!((ok, failed), (3, 1), "汇总成功/失败计数");
    }

    /// 全成功 ⇒ (n, 0)；全失败 ⇒ (0, n) 且每条都尝试（不短路）。
    #[test]
    fn cancel_ledger_counts_all_ok_and_all_failed() {
        let rows = [1, 2, 3];
        let (ok, failed) = commit_each_no_short_circuit(&rows, |_| Ok::<(), ()>(()));
        assert_eq!((ok, failed), (3, 0));
        let mut n = 0;
        let (ok, failed) = commit_each_no_short_circuit(&rows, |_| {
            n += 1;
            Err::<(), ()>(())
        });
        assert_eq!((ok, failed), (0, 3));
        assert_eq!(n, 3, "全失败也要逐条尝试");
    }

    /// 接线判据：cancel_content_fetch 真的用了不短路 helper，且不再留 `.iter().all(` 收尾。
    #[test]
    fn cancel_content_fetch_wires_the_no_short_circuit_helper() {
        let src = include_str!("files.rs");
        let start = src.find("pub async fn cancel_content_fetch").expect("函数必须在");
        let end = src[start..]
            .find("pub async fn cancel_file_transfer")
            .map(|i| start + i)
            .unwrap_or(src.len());
        let body = &src[start..end];
        assert!(
            body.contains("commit_each_no_short_circuit(&live"),
            "台账收尾必须走不短路 helper"
        );
        assert!(
            !body.contains(".iter().all("),
            "不许再用 Iterator::all 收尾（首 Err 短路，审计 P1）"
        );
    }

    /// 2026-12-10 用户需求：自聊（收件人 = 本机 device_id）也要能发图片/文件。
    ///
    /// 两条边一起钉：入口必须分流到 `persist_self_file`（不再拒绝），而那条落库路径
    /// **不许**出现传输台账 / 补发队列 / 广播刷新 —— 自聊没有对端，建了它们就违背
    /// `insert_self_message` 的三条不变量（尤其是 outbox 永远排不掉）。
    #[test]
    fn self_chat_media_is_persisted_locally_without_transfer_rows() {
        let files = include_str!("files.rs");
        let send = body_of(files, "async fn send_file(");
        assert!(
            send.contains("let is_self = friend_id == s.device_id"),
            "自聊分流判据必须写在 send_file 里（收件人 == 本机）"
        );
        assert!(
            send.contains("persist_self_file(s, staged,"),
            "自聊文件必须走本地落库出口，不许再拒绝"
        );
        assert!(
            send.contains("archive_self_favorite(s, &id).await"),
            "自聊文件落库后必须自动登记个人记录（不进「收藏」分类）"
        );
        assert!(
            !send.contains("add_favorite("),
            "自聊自动登记不得走手工收藏入口 add_favorite"
        );
        let body = body_of(files, "fn persist_self_file(");
        assert!(
            body.contains("persist_message_and_project_in_tx"),
            "消息 + 会话投影必须同一笔事务（与 send_file 同口径）"
        );
        assert!(body.contains("staged.keep()"), "提交后要解除托管副本的孤儿回收");
        assert!(body.contains("rec.status = \"read\""), "自聊没有在途，状态必须是 read");
        assert!(body.contains("message-received"), "必须通知界面把这条消息挂上来");
        for forbidden in [
            "upsert_transfer(",
            "insert_file_outbox",
            "flush_pending_files",
            "file_outbox",
        ] {
            assert!(
                !body.contains(forbidden),
                "自聊落库路径不许出现 {forbidden}：没有对端，台账/补发永远排不掉"
            );
        }
    }
}
