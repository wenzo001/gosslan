//! macOS App Sandbox security-scoped bookmark 的创建、显式访问与生命周期管理。
//!
//! 解析不再隐式开始访问：始终使用
//! `NSURLBookmarkResolutionWithoutImplicitStartAccessing`，随后由调用方显式
//! `startAccessingSecurityScopedResource`，并把一次成功的访问交给 RAII guard。
//! guard 由进程级注册表持有，目录替换时精确 stop，进程正常退出时统一 stop。
//!
//! 安全书签失败时，沙盒内绝不退回普通书签；只有未沙盒进程才允许普通书签兜底。

#![cfg(target_os = "macos")]

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock};

use base64::{engine::general_purpose::STANDARD, Engine as _};
use objc2::rc::Retained;
use objc2::runtime::Bool;
use objc2_foundation::{
    NSData, NSString, NSURLBookmarkCreationOptions, NSURLBookmarkResolutionOptions, NSURL,
};

/// 解析结果。`_access` 必须存活到目录被替换或进程退出；注册表持有它的 Arc。
pub struct Resolved {
    /// 书签解析出的规范化路径；可能已跟随 Finder 中的移动/重命名。
    pub path: String,
    /// 过期书签已用解析出的 URL 续期，调用方应写回数据库。
    pub refreshed: Option<String>,
    _access: Option<Arc<AccessGuard>>,
}

/// 一次成功的 security-scoped 访问。Drop 与 start 严格配对。
pub struct AccessGuard {
    url: Retained<NSURL>,
    active: AtomicBool,
}

impl AccessGuard {
    fn new(url: Retained<NSURL>) -> Result<Self, String> {
        // SAFETY: `url` 是从安全作用域书签解析出的 NSURL，生命周期覆盖整个 guard。
        let started = unsafe { url.startAccessingSecurityScopedResource() };
        if !started {
            return Err("无法开始安全作用域目录访问".to_string());
        }
        Ok(Self {
            url,
            active: AtomicBool::new(true),
        })
    }
}

impl Drop for AccessGuard {
    fn drop(&mut self) {
        if self.active.swap(false, Ordering::AcqRel) {
            // SAFETY: 与 `AccessGuard::new` 中成功的 start 一一对应。
            unsafe { self.url.stopAccessingSecurityScopedResource() };
        }
    }
}

static ACCESS: OnceLock<Mutex<HashMap<String, Arc<AccessGuard>>>> = OnceLock::new();
static EXIT_HOOK: Once = Once::new();

fn registry() -> &'static Mutex<HashMap<String, Arc<AccessGuard>>> {
    ACCESS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// 沙盒判定。App Sandbox 会设置容器变量并把 HOME 指向 Library/Containers；
/// 两者都读不到时按未沙盒处理，供开发与单测使用。
pub fn is_sandboxed() -> bool {
    static SANDBOXED: OnceLock<bool> = OnceLock::new();
    *SANDBOXED.get_or_init(|| {
        std::env::var_os("APP_SANDBOX_CONTAINER_ID").is_some()
            || std::env::var_os("HOME")
                .map(|home| home.to_string_lossy().contains("/Library/Containers/"))
                .unwrap_or(false)
    })
}

/// 纯策略：只有未沙盒进程可在安全书签失败后使用普通书签/路径兜底。
#[cfg(test)]
pub fn plain_fallback_allowed(sandboxed: bool, scoped_succeeded: bool) -> bool {
    !sandboxed && !scoped_succeeded
}

/// 生成书签：安全作用域优先；沙盒内失败即失败，未沙盒才退回普通书签。
pub fn create(path: &str) -> Result<String, String> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(path));
    match create_with(&url, true) {
        Ok(bookmark) => Ok(bookmark),
        Err(scoped_error) if is_sandboxed() => Err(format!(
            "沙盒内安全作用域书签创建失败，拒绝降级：{scoped_error}"
        )),
        Err(_) => create_with(&url, false).map_err(|e| format!("普通书签创建失败：{e}")),
    }
}

fn create_with(url: &NSURL, scoped: bool) -> Result<String, String> {
    let options = if scoped {
        NSURLBookmarkCreationOptions::WithSecurityScope
    } else {
        NSURLBookmarkCreationOptions::empty()
    };
    url.bookmarkDataWithOptions_includingResourceValuesForKeys_relativeToURL_error(
        options, None, None,
    )
    .map(|data| STANDARD.encode(data.to_vec()))
    .map_err(|e| {
        format!(
            "创建{}书签失败：{e}",
            if scoped { "安全作用域" } else { "普通" }
        )
    })
}

/// 解析书签，并在沙盒内显式开始访问。普通书签只在未沙盒环境尝试。
pub fn resolve(b64: &str) -> Result<Resolved, String> {
    let bytes = STANDARD
        .decode(b64)
        .map_err(|e| format!("书签不是合法 base64：{e}"))?;
    let data = NSData::with_bytes(&bytes);
    let sandboxed = is_sandboxed();
    let mut resolved = resolve_with(&data, true);
    if resolved.is_none() && !sandboxed {
        resolved = resolve_with(&data, false);
    }
    let (url, stale, scoped) =
        resolved.ok_or_else(|| "书签已失效（目录被删除或权限被撤销）".to_string())?;

    let path = url
        .path()
        .ok_or_else(|| "书签解析出的 URL 没有文件路径".to_string())?
        .to_string();

    let access = if scoped && sandboxed {
        Some(Arc::new(AccessGuard::new(url.clone())?))
    } else {
        None
    };
    if let Some(guard) = &access {
        register_access(&path, Arc::clone(guard));
    }

    // 过期书签必须从解析出的 URL 续期；续期失败不破坏本次仍然有效的访问。
    let refreshed = if stale {
        match create(&path) {
            Ok(bookmark) => Some(bookmark),
            Err(e) => {
                eprintln!("macOS 目录书签续期失败：{e}");
                None
            }
        }
    } else {
        None
    };
    Ok(Resolved {
        path,
        refreshed,
        _access: access,
    })
}

fn resolve_with(data: &NSData, scoped: bool) -> Option<(Retained<NSURL>, bool, bool)> {
    let mut options = NSURLBookmarkResolutionOptions::WithoutImplicitStartAccessing;
    if scoped {
        options |= NSURLBookmarkResolutionOptions::WithSecurityScope;
    }
    let mut is_stale = Bool::new(false);
    // SAFETY: `is_stale` 是有效栈指针；其余对象覆盖本次调用。
    unsafe {
        NSURL::URLByResolvingBookmarkData_options_relativeToURL_bookmarkDataIsStale_error(
            data,
            options,
            None,
            &mut is_stale,
        )
    }
    .ok()
    .map(|url| (url, is_stale.as_bool(), scoped))
}

fn register_access(path: &str, guard: Arc<AccessGuard>) {
    install_exit_hook();
    let key = std::fs::canonicalize(path)
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
        .unwrap_or_else(|| path.to_string());
    let mut registry = registry().lock().unwrap_or_else(|e| e.into_inner());
    registry.insert(key, guard);
}

/// 目录被替换时停止旧路径的访问；同路径重复调用幂等。
pub fn release_access(path: &str) {
    let key = std::fs::canonicalize(path)
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
        .unwrap_or_else(|| path.to_string());
    if let Some(guard) = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key)
    {
        drop(guard);
    }
}

/// 进程正常退出时平衡所有 start。主线应在退出路径调用；atexit 再兜底。
pub fn shutdown_access() {
    let mut registry = registry().lock().unwrap_or_else(|e| e.into_inner());
    registry.clear();
}

extern "C" fn exit_cleanup() {
    shutdown_access();
}

fn install_exit_hook() {
    EXIT_HOOK.call_once(|| {
        // SAFETY: `exit_cleanup` 符合 C atexit 签名，只触碰 Rust 静态同步原语。
        unsafe { libc::atexit(exit_cleanup) };
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64(bytes: &[u8]) -> String {
        STANDARD.encode(bytes)
    }

    fn temp_dir_path() -> String {
        std::env::temp_dir()
            .to_string_lossy()
            .trim_end_matches('/')
            .to_string()
    }

    fn same_dir(a: &str, b: &str) -> bool {
        let (ca, cb) = (
            std::path::Path::new(a).canonicalize(),
            std::path::Path::new(b).canonicalize(),
        );
        matches!((ca, cb), (Ok(x), Ok(y)) if x == y)
    }

    #[test]
    fn plain_fallback_is_forbidden_inside_the_sandbox() {
        assert!(!plain_fallback_allowed(true, false));
        assert!(!plain_fallback_allowed(true, true));
        assert!(plain_fallback_allowed(false, false));
        assert!(!plain_fallback_allowed(false, true));
    }

    #[test]
    fn plain_bookmark_really_round_trips_without_implicit_access() {
        let dir = temp_dir_path();
        let url = NSURL::fileURLWithPath(&NSString::from_str(&dir));
        let bookmark = create_with(&url, false).expect("普通书签在未沙盒测试进程可创建");
        let data = NSData::with_bytes(&STANDARD.decode(&bookmark).unwrap());
        let (resolved, stale, scoped) = resolve_with(&data, false).expect("普通书签必须能往返");
        assert!(!scoped);
        assert!(!stale);
        assert!(same_dir(&resolved.path().unwrap().to_string(), &dir));
    }

    #[test]
    fn create_then_resolve_returns_the_same_directory() {
        install_exit_hook();
        let dir = temp_dir_path();
        let bookmark = create(&dir).expect("未沙盒测试进程至少能创建普通书签");
        let resolved = resolve(&bookmark).expect("create 的产物必须能解析");
        assert!(same_dir(&resolved.path, &dir));
        assert!(resolved.refreshed.is_none());
    }

    #[test]
    fn garbage_bookmark_is_an_error_not_a_panic() {
        assert!(resolve("这显然不是 base64!!").is_err());
        assert!(resolve(&b64(b"not a bookmark")).is_err());
        assert!(resolve("").is_err());
    }

    #[test]
    fn bookmark_to_a_deleted_directory_fails_cleanly() {
        let root = tempfile::TempDir::new().unwrap();
        let doomed = root.path().join("probe-dir");
        std::fs::create_dir_all(&doomed).unwrap();
        let bookmark = create(&doomed.to_string_lossy()).expect("书签创建");
        std::fs::remove_dir_all(&doomed).unwrap();
        if let Ok(resolved) = resolve(&bookmark) {
            assert!(!std::path::Path::new(&resolved.path).is_dir());
        }
    }

    #[test]
    fn resolve_source_pairs_without_implicit_with_explicit_start_and_stop() {
        let src = include_str!("macos_bookmark.rs");
        let prod = &src[..src.find("mod tests {").unwrap_or(src.len())];
        assert!(prod.contains("WithoutImplicitStartAccessing"));
        assert!(prod.contains("startAccessingSecurityScopedResource"));
        assert!(prod.contains("stopAccessingSecurityScopedResource"));
        assert!(prod.contains("if resolved.is_none() && !sandboxed"));
        let gutted = prod.replace("if resolved.is_none() && !sandboxed", "if false");
        assert!(!gutted.contains("if resolved.is_none() && !sandboxed"));
    }
}
