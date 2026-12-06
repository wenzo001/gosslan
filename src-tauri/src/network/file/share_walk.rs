// 共享目录遍历与落盘命名：`ShareTreeRequest` 的目录树 + 收件侧的文件名裁决。
//
// 为什么单独一册：这一册**不碰网络也不碰会话状态**，判的是"这个路径能不能给出去"和
// "这个文件名在这台机器上要落成什么"（同名加序号、类型档位、人类可读大小）。
// 它是纯函数集，出问题只可能在这几段里。
//

// 恒等判据（与 transport 那五刀同一套）：`cargo test --features bluetooth --lib -- --list` 用例名差集 0 行、
//   `verify-guards.py --list` 每条锚点恰好命中一次（本模块的锚点由 runner 沿 include! 树自动解析 ⇒ 不动 Case 的 file=）、
//   clippy `-D warnings`、`cargo fmt --check`。
// ⚠️ 搬家同批必须做的两件事：`network/mod.rs::file_src_for_guards()` 登记本册（漏了=形状守卫看不见这段生产码，假绿），
//   以及 `docs/domains.data.mjs` 的 transport/file 领域 paths（漏了=判据 D 报无主文件）。

/// 一次目录树分页最多回多少条；超过后按 offset 继续加载。
pub const SHARE_TREE_MAX_ENTRIES: usize = 2000;
/// 旧递归树协议的最大相对深度（根为 0）；新分页树与 ZIP 归档不受它限制。
pub const SHARE_TREE_MAX_DEPTH: usize = 8;

/// 一页目录树。
pub struct ShareTree {
    pub entries: Vec<ShareEntry>,
    pub truncated: bool,
}

/// 遍历结论。`Limit` 用于归档条目安全上限；`Depth` 只用于旧递归树协议。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShareWalkStatus {
    Complete,
    Limit,
    Depth,
    IoError,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ShareExclusion {
    pub path: String,
    pub reason: String,
}

/// 完整可见快照。条目按规范相对路径排序，mtime 参与提交前源变化判定。
#[derive(Debug, Clone)]
pub struct ShareWalk {
    pub entries: Vec<ShareEntry>,
    pub excluded: Vec<ShareExclusion>,
    pub status: ShareWalkStatus,
    pub error: Option<String>,
}

/// 新目录树协议：只枚举一个相对目录的直接子项，并按偏移分页。
/// 单层 2000 条只是响应帧上限，不再是“还能不能看到其余文件”的边界。
pub fn list_share_dir(root: &Path, rel: &str, offset: u64) -> ShareTree {
    let Some(dir) = crate::network::file::share_archive::resolve_dir_pub(root, rel) else {
        return ShareTree { entries: Vec::new(), truncated: false };
    };
    let Ok(rd) = std::fs::read_dir(dir) else {
        return ShareTree { entries: Vec::new(), truncated: false };
    };
    let mut all = Vec::new();
    for e in rd.flatten() {
        let path = e.path();
        let Ok(file_type) = e.file_type() else { continue };
        // Linux 文件名允许任意字节，非 UTF-8 名字经 to_string_lossy 会变成 U+FFFD，
        // 之后按这个路径回查必然 ENOENT（还会让两个不同文件撞成同一个名字）。
        // 协议是 UTF-8 字符串，这里只能诚实地不列出，而不是给出一个下载必失败的条目。
        let file_name = e.file_name();
        let Some(name) = file_name.to_str() else { continue };
        let name = name.to_string();
        if file_type.is_symlink()
            || crate::private_fs::is_hidden_by_name(&name)
            || std::fs::metadata(&path).is_ok_and(|m| crate::private_fs::is_hidden_by_attributes(&m))
            || (!file_type.is_dir() && !file_type.is_file())
        {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        let is_dir = file_type.is_dir();
        let rel_path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        all.push(ShareEntry {
            name,
            path: rel_path,
            is_dir,
            size: if is_dir { 0 } else { meta.len() },
            mtime_ms: Some(meta.modified().ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64).unwrap_or(0)),
        });
    }
    all.sort_by(|a, b| a.path.cmp(&b.path));
    let start = usize::try_from(offset).unwrap_or(usize::MAX).min(all.len());
    let end = start.saturating_add(SHARE_TREE_MAX_ENTRIES).min(all.len());
    let truncated = end < all.len();
    ShareTree { entries: all[start..end].to_vec(), truncated }
}

/// 归档专用完整遍历：不受目录树响应上限与深度 8 限制，仍受归档条目/字节上限保护。
/// 用显式栈避免深层目录递归耗尽调用栈。
pub fn walk_share_archive(root: &Path) -> ShareWalk {
    let mut out = ShareWalk {
        entries: Vec::new(),
        excluded: Vec::new(),
        status: ShareWalkStatus::Complete,
        error: None,
    };
    let mut pending = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, rel)) = pending.pop() {
        let mut rd = match std::fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) => {
                out.status = ShareWalkStatus::IoError;
                out.error = Some(e.to_string());
                break;
            }
        };
        loop {
            let e = match rd.next() {
                Some(Ok(e)) => e,
                Some(Err(e)) => {
                    out.status = ShareWalkStatus::IoError;
                    out.error = Some(e.to_string());
                    break;
                }
                None => break,
            };
            let path = e.path();
            let file_type = match e.file_type() {
                Ok(t) => t,
                Err(e) => {
                    out.status = ShareWalkStatus::IoError;
                    out.error = Some(e.to_string());
                    break;
                }
            };
            // 非 UTF-8 名字无法在 UTF-8 协议里无损往返（Linux 允许任意字节），
            // 列出来会让客户端拿到一个永远 404 的路径 ⇒ 显式记为排除项。
            let file_name = e.file_name();
            let Some(name) = file_name.to_str() else {
                let lossy = file_name.to_string_lossy().to_string();
                out.excluded.push(ShareExclusion {
                    path: if rel.is_empty() { lossy } else { format!("{rel}/{lossy}") },
                    reason: "non_utf8_name".into(),
                });
                continue;
            };
            let name = name.to_string();
            let rel_path = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
            if file_type.is_symlink() {
                out.excluded.push(ShareExclusion { path: rel_path, reason: "symlink".into() });
                continue;
            }
            let hidden = crate::private_fs::is_hidden_by_name(&name)
                || std::fs::metadata(&path).is_ok_and(|m| crate::private_fs::is_hidden_by_attributes(&m));
            if hidden {
                out.excluded.push(ShareExclusion { path: rel_path, reason: "hidden".into() });
                continue;
            }
            if !file_type.is_dir() && !file_type.is_file() {
                out.excluded.push(ShareExclusion { path: rel_path, reason: "special".into() });
                continue;
            }
            if crate::private_fs::unusable_on_windows(&name, true) {
                out.excluded.push(ShareExclusion { path: rel_path, reason: "unsafe_name".into() });
                continue;
            }
            if out.entries.len() >= crate::protocol::SHARE_ARCHIVE_MAX_ENTRIES {
                out.status = ShareWalkStatus::Limit;
                break;
            }
            let meta = match std::fs::metadata(&path) {
                Ok(m) => m,
                Err(e) => {
                    out.status = ShareWalkStatus::IoError;
                    out.error = Some(e.to_string());
                    break;
                }
            };
            let is_dir = file_type.is_dir();
            out.entries.push(ShareEntry {
                name,
                path: rel_path.clone(),
                is_dir,
                size: if is_dir { 0 } else { meta.len() },
                mtime_ms: Some(meta.modified().ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64).unwrap_or(0)),
            });
            if is_dir {
                pending.push((path, rel_path));
            }
        }
        if out.status != ShareWalkStatus::Complete {
            break;
        }
    }
    out.entries.sort_by(|a, b| a.path.cmp(&b.path));
    out.excluded.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// 旧树协议适配器：只保留 entries + truncated。
pub fn walk_share_dir(root: &Path) -> ShareTree {
    let walk = walk_share_dir_result(root);
    ShareTree {
        entries: walk.entries,
        truncated: walk.status == ShareWalkStatus::Limit,
    }
}

pub fn walk_share_dir_result(root: &Path) -> ShareWalk {
    let mut out = ShareWalk {
        entries: Vec::new(),
        excluded: Vec::new(),
        status: ShareWalkStatus::Complete,
        error: None,
    };
    if walk(root, "", &mut out, 0) {
        out.entries.sort_by(|a, b| a.path.cmp(&b.path));
        out.excluded.sort_by(|a, b| a.path.cmp(&b.path));
    }
    out
}

/// 返回 `true` = 因上限提前停止（还有条目没装进来）。
fn walk(dir: &Path, rel: &str, out: &mut ShareWalk, depth: usize) -> bool {
    let mut rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            out.status = ShareWalkStatus::IoError;
            out.error = Some(e.to_string());
            return false;
        }
    };
    loop {
        let e = match rd.next() {
            Some(Ok(e)) => e,
            Some(Err(e)) => {
                out.status = ShareWalkStatus::IoError;
                out.error = Some(e.to_string());
                return false;
            }
            None => break,
        };
        let path = e.path();
        let file_type = match e.file_type() {
            Ok(t) => t,
            Err(e) => {
                out.status = ShareWalkStatus::IoError;
                out.error = Some(e.to_string());
                return false;
            }
        };
        // 同 walk_share_archive：非 UTF-8 名字无法在协议里无损往返，记为排除项。
        let file_name = e.file_name();
        let Some(name) = file_name.to_str() else {
            let lossy = file_name.to_string_lossy().to_string();
            out.excluded.push(ShareExclusion {
                path: if rel.is_empty() { lossy } else { format!("{rel}/{lossy}") },
                reason: "non_utf8_name".into(),
            });
            continue;
        };
        let name = name.to_string();
        let rel_path = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if file_type.is_symlink() {
            out.excluded.push(ShareExclusion { path: rel_path, reason: "symlink".into() });
            continue;
        }
        let hidden = crate::private_fs::is_hidden_by_name(&name)
            || std::fs::metadata(&path).is_ok_and(|m| crate::private_fs::is_hidden_by_attributes(&m));
        if hidden {
            out.excluded.push(ShareExclusion { path: rel_path, reason: "hidden".into() });
            continue;
        }
        if !file_type.is_dir() && !file_type.is_file() {
            out.excluded.push(ShareExclusion { path: rel_path, reason: "special".into() });
            continue;
        }
        // 过滤之后再多读一个可见项，才能区分“恰好 2000”与“2000 之后还有”。
        if out.entries.len() >= SHARE_TREE_MAX_ENTRIES {
            out.status = ShareWalkStatus::Limit;
            return true;
        }
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                out.status = ShareWalkStatus::IoError;
                out.error = Some(e.to_string());
                return false;
            }
        };
        let is_dir = file_type.is_dir();
        out.entries.push(ShareEntry {
            name,
            path: rel_path.clone(),
            is_dir,
            size: if is_dir { 0 } else { meta.len() },
            mtime_ms: Some(meta.modified().ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64).unwrap_or(0)),
        });
        if is_dir {
            if depth >= SHARE_TREE_MAX_DEPTH {
                let has_visible = std::fs::read_dir(&path).is_ok_and(|mut rd| {
                    rd.any(|e| e.ok().is_some_and(|e| {
                        !crate::private_fs::is_hidden_by_name(&e.file_name().to_string_lossy())
                            && e.file_type().is_ok_and(|t| !t.is_symlink())
                    }))
                });
                if has_visible {
                    out.excluded.push(ShareExclusion { path: rel_path, reason: "depth".into() });
                    out.status = ShareWalkStatus::Depth;
                    return true;
                }
            } else if walk(&path, &rel_path, out, depth + 1) {
                return true;
            }
        }
    }
    false
}

/// 按文件扩展名（大小写不敏感）保守分类附件类型：`image` / `code` / `file`。
///
/// 这是纯函数，**仅依赖 basename**：FileOffer 已把 `name` 带到接收端，两端各自调用
/// 同一实现 → 分类结果天然一致，无需给文件传输协议增加字段。
///
/// 从路径提取最可靠的文件名。
///
/// Tauri Android file picker 有时把 content:// URI 转存到临时文件，
/// `Path::file_name()` 返回无扩展名的 `xxx`（比如 `478812312`），
/// 但原始路径字符串里可能仍保留着正确的扩展名。
/// 这个函数做三级 fallback：
/// 1. Path::file_name() 正常返回且有扩展名 → 直接用
/// 2. Path::file_name() 没扩展名 → 从完整 path 字符串找最后一个 `.xxx` 模式补上
/// 3. 都没有 → 返回 file_name() 的原值
pub(crate) fn derive_file_name(raw_path: &str) -> String {
    let p = Path::new(raw_path);
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "unnamed".to_string());

    // Case 1: file_name 已经有扩展名 → 直接返回
    if p.extension().is_some() {
        return name;
    }

    // Case 2: file_name 没扩展名，但完整路径字符串末尾有类似 .mp4 / .jpg 的后缀
    let last_dot = raw_path.rfind('.');
    // ⚠️ 两种分隔符都要认（2026-11-19 修）：只认 `/` ⇒ Windows 路径 `C:\资料.v2\报告`
    // 里「最后一个点」落在**目录名**上（`资料.v2`）⇒ 扩展名兜底取到错的那个候选。
    let last_slash = raw_path.rfind(['/', '\\']).unwrap_or(0);
    if let Some(dot) = last_dot {
        if dot > last_slash && dot + 1 < raw_path.len() {
            let ext_candidate = &raw_path[dot + 1..];
            if (1..=10).contains(&ext_candidate.len())
                && ext_candidate.chars().all(|c| c.is_ascii_alphanumeric())
            {
                return format!("{name}.{ext_candidate}");
            }
        }
    }

    name
}

/// 未用 MIME 魔数嗅探的原因：那要么需要给 FileOffer/RelayFileOffer 加 kind 字段
/// （违反「不修改文件传输协议」），要么两端各自读字节嗅探（引入 sender/receiver 分歧）。
/// 任务给出的图片/代码清单本身即扩展名，扩展名判定已足够保守且确定。
///
/// ⚠️ `md`（Markdown）是**文档**而非代码，刻意排除在 `code` 之外——若把 .md 归为 code，
/// 接收端会按「代码附件」渲染成代码预览块而非文件卡片（用户明确反馈：复制 md 文件发送
/// 不应变成代码块）。
pub fn classify_file_subtype(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        // 图片：所有主流格式（含移动端 iPhone 默认 HEIC/HEIF、Android 各种、无损 BMP/TIFF/AVIF）
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "heif" | "bmp" | "tiff" | "tif"
        | "avif" | "apng" | "svg" | "ico" | "raw" | "dng" => "image",
        // 视频：移动端最常见（MP4/MOV/3GP/AVI/MKV/WebM）
        "mp4" | "mov" | "m4v" | "3gp" | "3gpp" | "avi" | "mkv" | "webm" | "flv" | "wmv" => "video",
        // 音频
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" => "audio",
        // 代码/文本（刻意排除 md/txt/log/Makefile — 用户明确反馈 md 文件发送应保持文件卡片）
        "rs" | "ts" | "tsx" | "js" | "jsx" | "vue" | "py" | "go" | "java" | "kt" | "c" | "cpp"
        | "cc" | "h" | "hpp" | "cs" | "rb" | "php" | "swift" | "scala" | "r" | "pl" | "sh"
        | "bash" | "zsh" | "fish" | "ps1" | "bat" | "toml" | "json" | "yaml" | "yml" | "xml"
        | "html" | "htm" | "css" | "scss" | "less" | "sql" | "ini" | "cfg" | "conf" => "code",
        _ => "file",
    }
}

/// 从**本地图片文件头**读像素尺寸（只读前 64 KiB，不解码像素）。
///
/// 为什么不上图片解码库：这里只需要宽高，而整份解码会引入新依赖与整图内存。
/// 覆盖本机发送/接收链路会遇到的格式：PNG / JPEG / GIF / WebP（VP8X / VP8 / VP8L）；
/// 其余（HEIC/AVIF/SVG…）返回 `None`，前端按旧口径 288px 预留，不影响正确性。
///
/// 这个值只写进消息 `content` 的可选字段 `w`/`h`（JSON，无协议帧变更、无 DB 迁移）；
/// 老消息没有这两个字段时仍然回退 288。
pub fn image_dimensions_from_bytes(b: &[u8]) -> Option<(u32, u32)> {
    let be32 = |s: &[u8]| u32::from_be_bytes([s[0], s[1], s[2], s[3]]);
    let be16 = |s: &[u8]| u16::from_be_bytes([s[0], s[1]]) as u32;
    let le16 = |s: &[u8]| u16::from_le_bytes([s[0], s[1]]) as u32;
    let le24 = |s: &[u8]| (s[0] as u32) | ((s[1] as u32) << 8) | ((s[2] as u32) << 16);

    // PNG: signature + IHDR
    if b.len() >= 24 && b.starts_with(b"\x89PNG\r\n\x1a\n") && &b[12..16] == b"IHDR" {
        return Some((be32(&b[16..20]), be32(&b[20..24])));
    }
    // GIF: logical screen width/height（小端）
    if b.len() >= 10 && (b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a")) {
        return Some((le16(&b[6..8]), le16(&b[8..10])));
    }
    // WebP: RIFF....WEBP
    if b.len() >= 30 && b.starts_with(b"RIFF") && &b[8..12] == b"WEBP" {
        match &b[12..16] {
            b"VP8X" => {
                let w = le24(&b[24..27]) + 1;
                let h = le24(&b[27..30]) + 1;
                return Some((w, h));
            }
            // 关键帧头：3 字节 frame tag 后是 3 字节起始码 9d 01 2a，再 2+2 字节宽高（14 位有效）。
            b"VP8 " if &b[23..26] == b"\x9d\x01\x2a" => {
                let w = le16(&b[26..28]) & 0x3fff;
                let h = le16(&b[28..30]) & 0x3fff;
                return Some((w, h));
            }
            b"VP8L" if b[20] == 0x2f => {
                let bits = (b[21] as u32)
                    | ((b[22] as u32) << 8)
                    | ((b[23] as u32) << 16)
                    | ((b[24] as u32) << 24);
                let w = (bits & 0x3fff) + 1;
                let h = ((bits >> 14) & 0x3fff) + 1;
                return Some((w, h));
            }
            _ => {}
        }
    }
    // JPEG: 扫描 SOFn（排除 DHT/JPG/DAC）
    if b.len() >= 4 && b[0] == 0xff && b[1] == 0xd8 {
        let mut i = 2usize;
        while i + 3 < b.len() {
            if b[i] != 0xff {
                i += 1;
                continue;
            }
            let mut m = b[i + 1];
            while m == 0xff && i + 2 < b.len() {
                i += 1;
                m = b[i + 1];
            }
            if m == 0xd8 || m == 0x01 || (0xd0..=0xd7).contains(&m) {
                i += 2;
                continue;
            }
            if m == 0xd9 || m == 0xda || i + 4 >= b.len() {
                break;
            }
            let len = be16(&b[i + 2..i + 4]) as usize;
            let is_sof = (0xc0..=0xcf).contains(&m) && m != 0xc4 && m != 0xc8 && m != 0xcc;
            if is_sof && i + 9 < b.len() {
                let h = be16(&b[i + 5..i + 7]);
                let w = be16(&b[i + 7..i + 9]);
                return Some((w, h));
            }
            if len < 2 {
                break;
            }
            i += 2 + len;
        }
    }
    None
}

/// 读本地文件的图片尺寸；文件不存在 / 非上述格式 / 读失败一律 `None`。
pub fn image_dimensions(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 64 * 1024];
    let n = f.read(&mut buf).ok()?;
    image_dimensions_from_bytes(&buf[..n])
}

/// 给消息 content 补上可选 `w`/`h`（只在能读出尺寸时写；读不到就保持旧形状）。
pub fn attach_image_size(v: &mut serde_json::Value, path: &Path) {
    if let Some((w, h)) = image_dimensions(path) {
        v["w"] = serde_json::Value::from(w);
        v["h"] = serde_json::Value::from(h);
    }
}

/// 避免重名：`a.txt` -> `a (1).txt`
pub(crate) fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let base = dir.join(name);
    if !base.exists() {
        return base;
    }
    let stem = base
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext = base
        .extension()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    for i in 1..1000 {
        let cand = if ext.is_empty() {
            dir.join(format!("{stem} ({i})"))
        } else {
            dir.join(format!("{stem} ({i}).{ext}"))
        };
        if !cand.exists() {
            return cand;
        }
    }
    // 同名文件已达 999 个（异常）：退回随机后缀。
    // 旧实现在此直接 `return base`，而 base 必定已存在 → 静默覆盖用户已有文件。
    for _ in 0..32 {
        let token = STANDARD.encode(crypto::random_key());
        let cand = if ext.is_empty() {
            dir.join(format!("{stem}-{}", &token[..8]))
        } else {
            dir.join(format!("{stem}-{}.{ext}", &token[..8]))
        };
        if !cand.exists() {
            return cand;
        }
    }
    // 32 次随机后缀仍冲突：用完整随机串兜底（实际不可能发生）
    let token = STANDARD.encode(crypto::random_key());
    if ext.is_empty() {
        dir.join(format!("{stem}-{token}"))
    } else {
        dir.join(format!("{stem}-{token}.{ext}"))
    }
}

/// 文件名来自远端协议，必须只允许 basename，避免 `../` / Windows `\\` 穿越下载目录。
///
/// ⚠️ **平台可用性**：Windows 的文件名规则比 Unix 严（非法字符 / 保留设备名 /
/// 不能以点或空格结尾）。这些名字在 macOS/Linux 上**完全正常**，在 Windows 上根本
/// 落不了盘（`ERROR_INVALID_NAME`）⇒ 以前只有 Windows 用户会整单接收失败
/// （用户视角：「他发我文件，我这边收不下来」）。
/// ⇒ 这里**改写**成「本机一定落得了盘」的样子，而不是拒绝 ——
/// 平台差异对用户无感的含义是：同一个文件，两个平台都收得下来。
/// 穿越类的问题（`/` `\` `..` NUL）仍然**拒绝**，那不是平台差异，是安全问题。
pub(crate) fn safe_file_name(name: &str) -> Option<String> {
    if name.is_empty() || name == "." || name == ".." || name.contains('\0') {
        return None;
    }
    if name.contains('/') || name.contains('\\') {
        return None;
    }
    crate::private_fs::rewrite_for_local_platform(name)
}

/// `transfer_id` 同样来自远端协议，而且**会被直接拼进落盘路径**（`{transfer_id}.part`）——
/// 必须和 `safe_file_name` 同级校验，否则一个 `../../../../Users/me/Documents/x` 就能逃出
/// 下载目录，而 `File::create` 会**创建或截断**目标文件（内容由对端控制，
/// `Path::join` 遇到绝对路径还会整体替换前缀）。失败收尾路径同样会 `remove_file` 它。
///
/// 白名单而非黑名单：只接受 UUID / 测试用的连字符短 id 形态（`[A-Za-z0-9_-]{1,64}`）。
/// 生产端的 transfer_id 一律是 `Uuid::new_v4().to_string()`。
pub(crate) fn safe_transfer_id(id: &str) -> Option<String> {
    if id.is_empty() || id.len() > 64 {
        return None;
    }
    if !id
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    Some(id.to_string())
}


/// 把 `src`（收完的 `.part`）落成 `preferred`（开始接收时定的名字）的一份，返回最终路径
/// （审计 P2 #42）。
///
/// 为什么不是 `unique_path` + `rename`：`exists()` 与 `rename` 之间有窗口，而 POSIX 的
/// `rename` 在目标已存在时**静默覆盖** —— 两条同名传输同时收尾时会选中同一个候选名，
/// 先落地的字节被后落地的顶掉（两行台账都 done、一个气泡指向已经不存在的字节）。
///
/// 这里用 `hard_link` 占名字：目标已存在时它**原子地失败**，没有覆盖窗口；占到了再删
/// `.part`（同一份字节挂两个名字，删源不影响内容）。崩溃留下的是"成品 + `.part` 副本"，
/// 由 24h `.part` 清扫收走，不会出现"名字占了但内容为空"。
///
/// **首选 `preferred` 本身**，被占走才按 `name` 重新取号 —— begin 时定下的
/// `final_path` 可能已经是 `a (1).bin`，若直接从 `name` 重新 unique，第一个候选会退回
/// `a.bin`（一个与用户已看到的名字不同的落点）。
///
/// 硬链接不支持的卷（部分 Android FUSE / FAT）退回旧行为（`unique_path` + `rename`）。
pub(crate) fn place_unique(
    src: &Path,
    preferred: &Path,
    name: &str,
) -> std::io::Result<PathBuf> {
    match std::fs::hard_link(src, preferred) {
        Ok(()) => {
            let _ = std::fs::remove_file(src);
            return Ok(preferred.to_path_buf());
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        // 不是"名字被占"（目录没了 / 跨卷 / 不支持硬链接）⇒ 交给下面的兜底 rename 报同一个错。
        Err(_) => {
            let dest = unique_path(preferred.parent().unwrap_or_else(|| Path::new(".")), name);
            std::fs::rename(src, &dest)?;
            return Ok(dest);
        }
    }
    let dir = preferred.parent().unwrap_or_else(|| Path::new("."));
    for _ in 0..8 {
        let dest = unique_path(dir, name);
        match std::fs::hard_link(src, &dest) {
            Ok(()) => {
                let _ = std::fs::remove_file(src);
                return Ok(dest);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => break,
        }
    }
    let dest = unique_path(dir, name);
    std::fs::rename(src, &dest)?;
    Ok(dest)
}

#[cfg(test)]
mod place_unique_tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gosslan-place-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn place_unique_does_not_overwrite_existing_candidate() {
        let dir = temp_dir("nooverwrite");
        let src = dir.join("incoming.part");
        std::fs::write(&src, b"new bytes").unwrap();
        // 先占住 `a.bin`：它属于另一份已经落地的内容
        std::fs::write(dir.join("a.bin"), b"old bytes").unwrap();

        let placed = place_unique(&src, &dir.join("a.bin"), "a.bin").unwrap();

        assert_eq!(
            std::fs::read(dir.join("a.bin")).unwrap(),
            b"old bytes",
            "已存在的同名文件一个字节都不许动"
        );
        assert_ne!(placed, dir.join("a.bin"));
        assert_eq!(std::fs::read(&placed).unwrap(), b"new bytes");
        assert!(!src.exists(), "成功后源 .part 要被删掉");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn place_unique_keeps_the_begin_time_name_when_free() {
        let dir = temp_dir("preferred");
        let src = dir.join("x.part");
        std::fs::write(&src, b"payload").unwrap();
        let preferred = dir.join("report (1).bin");

        let placed = place_unique(&src, &preferred, "report.bin").unwrap();

        assert_eq!(
            placed, preferred,
            "begin 时定下的名字（可能已经带 (1)）必须原样落地，不能退回裸名"
        );
        assert_eq!(std::fs::read(&placed).unwrap(), b"payload");
        assert!(!src.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn place_unique_reports_missing_dir_instead_of_creating_it() {
        let dir = temp_dir("missing");
        let src = dir.join("y.part");
        std::fs::write(&src, b"payload").unwrap();
        let preferred = dir.join("no-such-subdir").join("y.bin");

        assert!(place_unique(&src, &preferred, "y.bin").is_err());
        assert!(src.exists(), "失败时 .part 要留着（调用方决定清理口径）");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
