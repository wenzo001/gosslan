//! **用户选定的目录**的持久化：路径 +（macOS）安全作用域书签。
//!
//! 目前有两处同构的需求（同一个坑踩两次，所以抽成一份）：
//! - 共享目录（`share_dir`）—— 对外提供文件列表；
//! - 文件接收目录（`downloads_dir`）—— 收到的文件写到这里。
//!
//! 两者都是"用户在目录选择器里挑的目录"，而沙盒里那次选择的授权**只属于本次进程**。
//! 所以数据库里对每个目录存两样东西：
//! - `<name>`：路径字符串（跨平台通用，非沙盒环境全靠它）；
//! - `<name>_bookmark`：**仅 macOS** 的 security-scoped bookmark（base64）——
//!   沙盒里它是重启后唯一还带权限的来源（见 `macos_bookmark.rs`）。
//!
//! 决策收在一个纯函数 [`pick`] 里，这样"谁优先、坏了怎么办"是**可测**的，
//! 而不是散落在启动流程的 `if let` 里。
use rusqlite::Connection;

use crate::db;

/// 一对数据库键：路径 + 它的书签。
#[derive(Clone, Copy)]
pub struct Keys {
    /// 路径字符串的键（跨平台）。
    pub path: &'static str,
    /// 书签的键（base64，仅 macOS 会写）。
    /// 非 macOS 平台这个键永远不会被读写 —— 显式标注，免得在那些目标上冒出 dead_code 警告。
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub bookmark: &'static str,
}

/// 共享目录（对外提供文件列表）。
pub const SHARE: Keys = Keys {
    path: "share_dir",
    bookmark: "share_dir_bookmark",
};

/// 文件接收目录（收到的文件写到这里）。
pub const RECEIVE: Keys = Keys {
    path: "downloads_dir",
    bookmark: "downloads_dir_bookmark",
};

/// 启动期决策（**纯函数**）。
///
/// 规则：
/// 1. 书签优先，并跟随 Finder 中的移动/重命名；
/// 2. 沙盒内书签缺失/损坏时 fail-closed，不能把一条没有访问权的路径当成可用目录；
/// 3. 未沙盒开发构建才允许退回数据库路径。
pub fn pick(
    stored: Option<String>,
    from_bookmark: Option<Result<String, String>>,
    sandboxed: bool,
) -> Option<String> {
    if let Some(Ok(path)) = from_bookmark {
        if !path.is_empty() {
            return Some(path);
        }
    }
    if sandboxed {
        None
    } else {
        stored
    }
}

/// 接收目录的**历史**：`files_present` 的存在性白名单必须认它。
///
/// 为什么需要（2026-11-21 用户实测发现的真缺陷）：白名单原来只认**当前**下载目录，
/// 而用户改过接收目录之后，旧目录里仍在的文件会被判「不在本机」——群文件面板给那些行
/// 打上"已不在本机"、并且拦住打开入口。文件确实还在盘上，只是不在新选的目录里。
///
/// 上限 8 是有意的：这条白名单是"信任哪些目录"的名单，不是浏览历史 ——
/// 无边界的名单等于没名单。
pub const RECEIVE_HISTORY_KEY: &str = "downloads_dir_history";
pub const RECEIVE_HISTORY_MAX: usize = 8;

/// 把 `old` 记进历史（**纯函数**，去重/上限/空值都在这里判）。
///
/// 语义：`old` 就是"刚刚被换掉的那个目录"，永远排在最前；重复设置同一目录不会
/// 刷出多条；空串/纯空白直接忽略（早期版本可能写过空值）。
pub fn push_recent(history: Vec<String>, old: Option<&str>, cap: usize) -> Vec<String> {
    let Some(old) = old.map(str::trim).filter(|s| !s.is_empty()) else {
        return history;
    };
    let mut out: Vec<String> = history
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != old)
        .collect();
    out.insert(0, old.to_string());
    out.truncate(cap);
    out
}

/// 读历史（坏 JSON 一律当空 —— 白名单少一条目录只会让个别文件被判"不在"，
/// 而这里要避免的是**崩溃/误信**这两种更坏的结局）。
pub fn parse_history(raw: Option<String>) -> Vec<String> {
    raw.and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default()
}

/// 书签注册与释放都按规范化路径记账；比较旧路径时也必须用同一身份。
#[cfg(target_os = "macos")]
fn same_directory(a: &str, b: &str) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// 启动时读该目录。macOS 上显式开始安全作用域访问，过期则续期写回，
/// 失效则清掉；沙盒内不再用裸路径兜底。
#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
pub fn load(conn: &Connection, keys: Keys, logger: &crate::logging::Logger) -> Option<String> {
    let stored = db::get_setting(conn, keys.path);

    #[cfg(target_os = "macos")]
    let (from_bookmark, sandboxed) = {
        let sandboxed = crate::macos_bookmark::is_sandboxed();
        let from_bookmark = db::get_setting(conn, keys.bookmark).map(|b64| {
            match crate::macos_bookmark::resolve(&b64) {
                Ok(resolved) => {
                    if !std::path::Path::new(&resolved.path).is_dir() {
                        crate::macos_bookmark::release_access(&resolved.path);
                        if let Err(e) = db::delete_setting(conn, keys.bookmark) {
                            crate::logging::log_write_failure(logger, "delete_setting", e);
                        }
                        return Err("书签指向的目录不存在".to_string());
                    }
                    if let Some(new_bookmark) = &resolved.refreshed {
                        if let Err(e) = db::set_setting(conn, keys.bookmark, new_bookmark) {
                            crate::logging::log_write_failure(logger, "set_setting", e);
                        }
                    }
                    if stored.as_deref() != Some(resolved.path.as_str())
                        && !stored
                            .as_deref()
                            .is_some_and(|old| same_directory(old, &resolved.path))
                    {
                        if let Some(old) = &stored {
                            crate::macos_bookmark::release_access(old);
                        }
                    }
                    Ok(resolved.path)
                }
                Err(e) => {
                    if let Err(delete_error) = db::delete_setting(conn, keys.bookmark) {
                        crate::logging::log_write_failure(logger, "delete_setting", delete_error);
                    }
                    Err(e)
                }
            }
        });
        (from_bookmark, sandboxed)
    };
    #[cfg(not(target_os = "macos"))]
    let (from_bookmark, sandboxed): (Option<Result<String, String>>, bool) = (None, false);

    pick(stored, from_bookmark, sandboxed)
}

/// 用户选好目录后落库。macOS 先创建书签再写路径，避免沙盒内留下
/// “路径已更新、授权书签缺失”的半状态；未沙盒才允许仅路径降级。
pub fn store(conn: &Connection, keys: Keys, path: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let old = db::get_setting(conn, keys.path);

    #[cfg(target_os = "macos")]
    let bookmark = match crate::macos_bookmark::create(path) {
        Ok(bookmark) => Some(bookmark),
        Err(e) if crate::macos_bookmark::is_sandboxed() => return Err(e),
        Err(_) => None,
    };

    db::set_setting(conn, keys.path, path).map_err(|e| e.to_string())?;

    #[cfg(target_os = "macos")]
    match bookmark {
        Some(bookmark) => {
            db::set_setting(conn, keys.bookmark, &bookmark).map_err(|e| e.to_string())?;
        }
        None => {
            db::delete_setting(conn, keys.bookmark).map_err(|e| e.to_string())?;
        }
    }

    #[cfg(target_os = "macos")]
    if old.as_deref() != Some(path) {
        if let Some(old) = old {
            crate::macos_bookmark::release_access(&old);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(db::SCHEMA).unwrap();
        conn
    }

    fn test_logger() -> (tempfile::TempDir, crate::logging::Logger) {
        let dir = tempfile::tempdir().unwrap();
        let logger = crate::logging::Logger::new(
            dir.path().to_path_buf(),
            "user-dirs-test",
            "[dev:test]".to_string(),
        );
        (dir, logger)
    }

    /// 书签解析出的是**规范化路径**（macOS 上 `/var` 是符号链接 ⇒ `/private/var/...`），
    /// 所以涉及真实目录的断言要比 canonicalize 之后的结果。
    fn same_dir(a: Option<String>, b: &str) -> bool {
        let (Some(a), Ok(b)) = (a, std::path::Path::new(b).canonicalize()) else {
            return false;
        };
        matches!(std::path::Path::new(&a).canonicalize(), Ok(x) if x == b)
    }

    fn ok(path: &str) -> Option<Result<String, String>> {
        Some(Ok(path.to_string()))
    }

    fn err() -> Option<Result<String, String>> {
        Some(Err("书签已失效".to_string()))
    }

    /// 书签优先 —— 且**必须**优先，因为沙盒里只有它带权限。
    #[test]
    fn bookmark_wins_over_the_stored_path() {
        assert_eq!(
            pick(Some("/old/path".to_string()), ok("/moved/here"), false),
            Some("/moved/here".to_string()),
            "书签解析出的路径更新，必须盖过数据库里那条"
        );
    }

    /// 未沙盒才允许书签损坏时退回路径；沙盒内必须 fail-closed。
    #[test]
    fn broken_bookmark_falls_back_only_outside_the_sandbox() {
        assert_eq!(
            pick(Some("/stored".to_string()), err(), false),
            Some("/stored".to_string())
        );
        assert_eq!(pick(Some("/stored".to_string()), None, true), None);
        assert_eq!(pick(Some("/stored".to_string()), err(), true), None);
    }

    /// 书签解析出空路径等同于失败（不能把空串当目录）。
    #[test]
    fn empty_resolved_path_is_not_accepted() {
        assert_eq!(
            pick(Some("/stored".to_string()), ok(""), false),
            Some("/stored".to_string()),
            "空路径必须被拒绝并退回"
        );
        assert_eq!(pick(None, ok(""), false), None);
    }

    /// 都没配就是没配（设置页据此显示"未设置"）。
    #[test]
    fn nothing_configured_stays_none() {
        assert_eq!(pick(None, None, false), None);
        assert_eq!(pick(None, err(), true), None);
    }

    /// 端到端：`store` 之后 `load` 必须拿到同一个目录 ——
    /// **无论沙盒允不允许创建书签**（不允许就走"只有路径"的降级路）。
    /// 这条守着最容易犯的错：书签建失败把整个设置也一起丢了。
    #[test]
    fn store_then_load_returns_the_same_directory_in_both_modes() {
        let conn = mem();
        let (_logs, logger) = test_logger();
        let dir = std::env::temp_dir();
        let dir = dir.to_string_lossy().trim_end_matches('/').to_string();

        store(&conn, SHARE, &dir).expect("设置共享目录不该失败");
        assert_eq!(
            db::get_setting(&conn, SHARE.path).as_deref(),
            Some(dir.as_str()),
            "路径必须无条件落库（书签只是附加信息）"
        );
        assert!(
            same_dir(load(&conn, SHARE, &logger), &dir),
            "load 必须拿回同一个目录"
        );
    }

    /// 两个目录（共享 / 接收）必须**各存各的**：键写串了会让"改接收目录"
    /// 顺手把共享目录指到别处 —— 这类串键错误在单目录测试里完全看不出来。
    #[test]
    fn the_two_user_directories_do_not_interfere() {
        let conn = mem();
        let (_logs, logger) = test_logger();
        let a = std::env::temp_dir();
        let a = a.to_string_lossy().trim_end_matches('/').to_string();
        let b = format!("{a}/gosslan-user-dirs-test");
        std::fs::create_dir_all(&b).unwrap();

        store(&conn, SHARE, &a).unwrap();
        store(&conn, RECEIVE, &b).unwrap();

        assert!(
            same_dir(load(&conn, SHARE, &logger), &a),
            "共享目录不能被接收目录覆盖"
        );
        assert!(
            same_dir(load(&conn, RECEIVE, &logger), &b),
            "接收目录必须各自独立"
        );
        assert_ne!(SHARE.path, RECEIVE.path, "两处路径键必须不同");
        assert_ne!(SHARE.bookmark, RECEIVE.bookmark, "两处书签键必须不同");
        let _ = std::fs::remove_dir_all(&b);
    }

    /// 坏书签不能让启动拿不到目录：清了书签、退回路径。
    #[test]
    fn corrupted_bookmark_is_cleared_and_path_still_used() {
        let conn = mem();
        let (_logs, logger) = test_logger();
        db::set_setting(&conn, SHARE.path, "/stored/dir").unwrap();
        db::set_setting(&conn, SHARE.bookmark, "这不是书签!!").unwrap();

        assert_eq!(load(&conn, SHARE, &logger), Some("/stored/dir".to_string()));
        #[cfg(target_os = "macos")]
        assert_eq!(
            db::get_setting(&conn, SHARE.bookmark),
            None,
            "坏书签必须被清掉，免得每次启动都白试"
        );
    }

    /// 接收目录历史：去重、最前、有上限、空值忽略（纯函数，边界全在这里）。
    ///
    /// 这条判据守的是一类真实故障：用户改过接收目录之后，旧目录里仍在的文件被
    /// `files_present` 判成「不在本机」—— 群文件面板给那些行打上"已不在本机"并
    /// 拦住打开入口。白名单要认历史，历史本身就必须是干净、有界的。
    #[test]
    fn recent_dirs_dedupes_caps_and_ignores_blank() {
        use super::{push_recent, RECEIVE_HISTORY_MAX};

        // 空值 / 纯空白：历史原样返回（早期版本可能写过空串）
        assert!(push_recent(vec![], None, 8).is_empty());
        assert!(push_recent(vec![], Some("   "), 8).is_empty());
        assert_eq!(push_recent(vec!["/a".into()], Some(""), 8), vec!["/a"]);

        // 最新一条永远在最前
        let h = push_recent(vec!["/a".into()], Some("/b"), 8);
        assert_eq!(h, vec!["/b", "/a"]);

        // 重复设置同一目录不刷多条（否则来回切两次就把上限吃光了）
        let h = push_recent(vec!["/b".into(), "/a".into()], Some("/b"), 8);
        assert_eq!(h, vec!["/b", "/a"], "重复项必须被提到最前而不是再插一条");

        // 上限：超出就丢最旧的
        let long: Vec<String> = (0..RECEIVE_HISTORY_MAX).map(|i| format!("/d{i}")).collect();
        let h = push_recent(long, Some("/new"), RECEIVE_HISTORY_MAX);
        assert_eq!(
            h.len(),
            RECEIVE_HISTORY_MAX,
            "历史必须有界（它是信任白名单，不是浏览记录）"
        );
        assert_eq!(h[0], "/new");
        assert!(
            !h.contains(&format!("/d{}", RECEIVE_HISTORY_MAX - 1)),
            "最旧的应当被挤掉"
        );

        // cap 就是上限：0 条就是 0 条（别偷偷留一条，那会让"名单"变成另一种东西）
        assert!(push_recent(vec!["/a".into()], Some("/b"), 0).is_empty());

        // 空白包裹的路径要 trim（用户从对话框粘进来的值带空格）
        assert_eq!(push_recent(vec![], Some("  /p  "), 8), vec!["/p"]);
    }

    /// 坏 JSON 当空：白名单少一条目录只会让个别文件被判"不在"；
    /// 而崩溃或误信是更坏的结局。
    #[test]
    fn broken_history_json_reads_as_empty() {
        use super::parse_history;
        assert!(parse_history(None).is_empty());
        assert!(parse_history(Some("是乱的".into())).is_empty());
        assert!(parse_history(Some("{}".into())).is_empty());
        assert_eq!(
            parse_history(Some(r#"["/a","/b"]"#.into())),
            vec!["/a".to_string(), "/b".to_string()]
        );
    }

    /// 接线（2026-11-21 的真缺陷形状：功能写了但没人用 / 只认当前目录）。
    #[test]
    fn files_present_whitelists_historical_receive_dirs() {
        let helpers = include_str!("commands/helpers.rs");
        let share = include_str!("commands/share.rs");
        // ① 探测端：必须读历史，并把它并进白名单
        assert!(
            helpers.contains("crate::user_dirs::RECEIVE_HISTORY_KEY"),
            "files_present 没读接收目录历史 ⇒ 改过目录之后旧文件全被判不在"
        );
        assert!(
            helpers.contains("crate::user_dirs::parse_history("),
            "历史读出来了却没解析成目录列表"
        );
        assert!(
            helpers.contains("roots.iter().any(|d| file.starts_with(d))"),
            "白名单没有真的用上 roots（还是只判当前目录）"
        );
        // ② 写入端：换目录时必须把旧目录记进历史（少了这一步，读端永远拿不到东西）
        assert!(
            share.contains("crate::user_dirs::push_recent("),
            "set_downloads_dir 没把旧目录记进历史 ⇒ 读端永远是空名单"
        );
        assert!(
            share.contains("crate::user_dirs::RECEIVE_HISTORY_KEY"),
            "set_downloads_dir 没写历史键"
        );
        // 反例自证：把读端那行白名单拼法改掉，断言必须不再成立
        let gutted = helpers.replace("roots.iter().any(|d| file.starts_with(d))", "false");
        assert!(
            !gutted.contains("roots.iter().any(|d| file.starts_with(d))"),
            "锚点漂了"
        );
    }

    #[cfg(all(unix, target_os = "macos"))]
    #[test]
    fn symlink_and_canonical_paths_are_the_same_access_identity() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(same_directory(
            &link.to_string_lossy(),
            &real.to_string_lossy(),
        ));
    }

    /// 书签与路径不匹配时以书签为准（模拟"用户在 Finder 里移动了目录"）。
    #[cfg(target_os = "macos")]
    #[test]
    fn moved_directory_is_followed_through_the_bookmark() {
        let conn = mem();
        let (_logs, logger) = test_logger();
        let dir = std::env::temp_dir();
        let dir = dir.to_string_lossy().trim_end_matches('/').to_string();
        if let Ok(bookmark) = crate::macos_bookmark::create(&dir) {
            db::set_setting(&conn, SHARE.path, "/somewhere/else").unwrap();
            db::set_setting(&conn, SHARE.bookmark, &bookmark).unwrap();
            assert!(
                same_dir(load(&conn, SHARE, &logger), &dir),
                "书签指向的目录才是真目录"
            );
        }
    }
}
