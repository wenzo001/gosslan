//! Desktop external-link window policy.
//!
//! The remote document never receives a usable Tauri command surface:
//! capabilities do not cover `WINDOW_LINK`, and `deny_link_window_ipc` rejects every
//! app command before dispatch. The only web-to-app channel installed here is a
//! main-frame `gosslanShare.share()` function on the exactly configured HTTPS
//! origin/path. It navigates to the existing `gosslan://share` entry, so parsing,
//! pending queue, TTL, dedupe and the user's send confirmation remain in one place.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tauri::menu::{Menu, MenuItem, SubmenuBuilder};
use tauri::webview::{DownloadEvent, NewWindowResponse, PermissionResponse};
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use url::Url;

use crate::share as share_protocol;

/// Build-time configuration. Empty/unset means HTTPS App Link handoff and the
/// narrow bridge are disabled; custom `gosslan://` links still use the existing UI.
const BRIDGE_TOKEN_QUERY: &str = "gosslan_bridge";
const BRIDGE_NONCE_QUERY: &str = "gosslan_nonce";
/// Maximum encoded custom-scheme URL accepted from a page. The existing protocol
/// limits are tighter per field; this is the outer transport bound.
pub const MAX_CUSTOM_LINK_BYTES: usize = 16 * 1024;
const MAX_SYSTEM_LINK_BYTES: usize = 8 * 1024;

pub const LINK_MENU_BACK: &str = "link-back";
pub const LINK_MENU_FORWARD: &str = "link-forward";
pub const LINK_MENU_RELOAD: &str = "link-reload";
pub const LINK_MENU_COPY_ADDRESS: &str = "link-copy-address";
pub const LINK_MENU_OPEN_BROWSER: &str = "link-open-browser";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppLinkPolicy {
    origin: String,
    base_path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppLinkKind {
    Authorize,
    ShareInline,
    ShareReference,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppLinkRoute {
    pub kind: AppLinkKind,
    /// Canonical root-relative URL passed to the existing parsers. A configured
    /// base path such as `/gosslan` is removed only after the exact scope check.
    pub raw: String,
}

impl AppLinkPolicy {
    pub fn for_http_origin(url: &Url) -> Result<Self, String> {
        if !is_http_url(url) {
            return Err("外链地址必须是 HTTP(S)".into());
        }
        let mut base = url.clone();
        base.set_path("/");
        base.set_query(None);
        base.set_fragment(None);
        Self::parse(base.as_str())
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err("GOSSLAN_APP_LINK_BASE_URL 不能为空".into());
        }
        let lower = raw.to_ascii_lowercase();
        if lower.contains("%2e") || lower.contains("%2f") || lower.contains("%5c") {
            return Err("GOSSLAN_APP_LINK_BASE_URL 路径含编码分隔符/点段".into());
        }
        let url =
            Url::parse(raw).map_err(|_| "GOSSLAN_APP_LINK_BASE_URL 不是合法 URL".to_string())?;
        if url.scheme() != "https" {
            return Err("GOSSLAN_APP_LINK_BASE_URL 必须是 HTTPS".into());
        }
        if url.host_str().map(str::is_empty).unwrap_or(true)
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("GOSSLAN_APP_LINK_BASE_URL 必须有无凭证的明确主机".into());
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err("GOSSLAN_APP_LINK_BASE_URL 不能带 query/fragment".into());
        }
        if !safe_path(url.path()) {
            return Err("GOSSLAN_APP_LINK_BASE_URL 路径含不安全分段".into());
        }
        let mut base_path = url.path().to_string();
        while base_path.len() > 1 && base_path.ends_with('/') {
            base_path.pop();
        }
        if base_path.is_empty() {
            base_path.push('/');
        }
        Ok(Self {
            origin: url.origin().ascii_serialization(),
            base_path,
        })
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    pub fn base_path(&self) -> &str {
        &self.base_path
    }

    pub fn matches_scope(&self, url: &Url) -> bool {
        url.scheme() == "https"
            && url.origin().ascii_serialization() == self.origin
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
            && safe_path(url.path())
            && (self.base_path == "/"
                || url.path() == self.base_path
                || url
                    .path()
                    .strip_prefix(&self.base_path)
                    .is_some_and(|rest| rest.starts_with('/')))
    }

    /// Recognize only `/authorize/<ref>`, `/share`, or `/share/<ref>` below the
    /// configured base path. The existing protocol parsers remain the final gate.
    pub fn route(&self, url: &Url) -> Option<AppLinkRoute> {
        if url.as_str().len() > MAX_CUSTOM_LINK_BYTES || !self.matches_scope(url) {
            return None;
        }
        let relative = if self.base_path == "/" {
            url.path().trim_start_matches('/')
        } else {
            url.path()
                .strip_prefix(&self.base_path)?
                .trim_start_matches('/')
        };
        let parts: Vec<&str> = relative.split('/').collect();
        if parts.is_empty() || parts.iter().any(|part| part.is_empty()) {
            return None;
        }
        let (kind, canonical_path) = match parts.as_slice() {
            ["authorize", reference] if !reference.trim().is_empty() => {
                (AppLinkKind::Authorize, format!("/authorize/{reference}"))
            }
            ["share"] => (AppLinkKind::ShareInline, "/share".to_string()),
            ["share", reference] if !reference.trim().is_empty() => {
                (AppLinkKind::ShareReference, format!("/share/{reference}"))
            }
            _ => return None,
        };
        let mut canonical = url.clone();
        canonical.set_path(&canonical_path);
        canonical.set_fragment(None);
        let raw = canonical.to_string();
        let valid = match kind {
            AppLinkKind::Authorize => crate::device_auth::parse_authorize_link(&raw).is_ok(),
            AppLinkKind::ShareInline | AppLinkKind::ShareReference => {
                share_protocol::parse_share_intent(&raw).is_ok()
            }
        };
        valid.then_some(AppLinkRoute { kind, raw })
    }
}

const APP_LINK_CONFIG_ENV: Option<&str> = option_env!("GOSSLAN_APP_LINK_BASE_URL");

pub fn configured_policy() -> Result<Option<AppLinkPolicy>, String> {
    match APP_LINK_CONFIG_ENV {
        Some(raw) if !raw.trim().is_empty() => Ok(Some(AppLinkPolicy::parse(raw)?)),
        _ => Ok(None),
    }
}

fn safe_path(path: &str) -> bool {
    if path.contains('\\') || path.contains("%2f") || path.contains("%2F") {
        return false;
    }
    if path.to_ascii_lowercase().contains("%5c") {
        return false;
    }
    path.split('/')
        .all(|segment| segment.is_empty() || !matches!(segment, "." | ".."))
        && !path.to_ascii_lowercase().contains("%2e")
}

#[derive(Debug)]
pub struct BridgeRuntime {
    active: AtomicBool,
    token: Mutex<Option<String>>,
    used_nonces: Mutex<HashSet<String>>,
    confirming_system_open: AtomicBool,
}

impl BridgeRuntime {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            active: AtomicBool::new(true),
            token: Mutex::new(Some(uuid::Uuid::new_v4().to_string())),
            used_nonces: Mutex::new(HashSet::new()),
            confirming_system_open: AtomicBool::new(false),
        })
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn bridge_token(&self) -> Option<String> {
        self.token.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn matches_token(&self, expected: &str) -> bool {
        self.is_active()
            && self
                .token
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_deref()
                == Some(expected)
    }

    fn matches_token_and_nonce(&self, expected: &str, nonce: &str) -> bool {
        if nonce.is_empty() || nonce.len() > 128 || !self.matches_token(expected) {
            return false;
        }
        let mut used = self.used_nonces.lock().unwrap_or_else(|e| e.into_inner());
        used.len() < 128 && used.insert(nonce.to_string())
    }

    /// Called from `WindowEvent::Destroyed`. Pending confirmation tasks and late
    /// page-load callbacks observe this before doing any follow-up work.
    pub fn close(&self) {
        self.active.store(false, Ordering::Release);
        *self.token.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.used_nonces
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn begin_external_confirmation(&self) -> bool {
        self.confirming_system_open
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn finish_external_confirmation(&self) {
        self.confirming_system_open.store(false, Ordering::Release);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomLinkKind {
    Share,
    Authorize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CustomLinkRoute {
    pub kind: CustomLinkKind,
    pub raw: String,
}

pub fn custom_link_route(url: &Url, runtime: &BridgeRuntime) -> Option<CustomLinkRoute> {
    if !runtime.is_active()
        || url.scheme() != "gosslan"
        || url.as_str().len() > MAX_CUSTOM_LINK_BYTES
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    let raw = url.to_string();
    let kind = if share_protocol::parse_share_intent(&raw).is_ok() {
        CustomLinkKind::Share
    } else if crate::device_auth::parse_authorize_link(&raw).is_ok() {
        CustomLinkKind::Authorize
    } else {
        return None;
    };
    let mut supplied_tokens = url
        .query_pairs()
        .filter(|(key, _)| key == BRIDGE_TOKEN_QUERY);
    let token = supplied_tokens.next();
    if supplied_tokens.next().is_some() {
        return None;
    }
    if kind == CustomLinkKind::Authorize || token.is_some() {
        let (_, token) = token?;
        let mut nonces = url
            .query_pairs()
            .filter(|(key, _)| key == BRIDGE_NONCE_QUERY);
        let (_, nonce) = nonces.next()?;
        if nonces.next().is_some() || !runtime.matches_token_and_nonce(&token, &nonce) {
            return None;
        }
    }
    Some(CustomLinkRoute { kind, raw })
}

fn is_http_url(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") && url.host_str().is_some_and(|host| !host.is_empty())
}

/// Non-web protocols may be handed to the OS only after an explicit native
/// confirmation. Local/document/internal schemes are never handed off.
pub fn system_handoff_url(url: &Url) -> Option<Url> {
    if is_http_url(url) || url.as_str().len() > MAX_SYSTEM_LINK_BYTES {
        return None;
    }
    if !url
        .scheme()
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    if matches!(
        url.scheme(),
        "file" | "javascript" | "data" | "tauri" | "ipc" | "about" | "chrome" | "devtools" | "blob"
    ) {
        return None;
    }
    Some(url.clone())
}

pub fn handle_navigation(
    app: &AppHandle,
    runtime: &Arc<BridgeRuntime>,
    policy: Option<&AppLinkPolicy>,
    url: &Url,
) -> bool {
    if !runtime.is_active() {
        return false;
    }
    if let Some(route) = policy.and_then(|policy| policy.route(url)) {
        if route.kind == AppLinkKind::Authorize {
            request_app_link_confirmation(app, runtime, route.raw);
        } else {
            crate::commands::route_deep_link(app, route.raw);
        }
        return false;
    }
    if is_http_url(url) {
        return true;
    }
    if let Some(route) = custom_link_route(url, runtime) {
        crate::commands::route_deep_link(app, route.raw);
        return false;
    }
    if system_handoff_url(url).is_some() {
        request_system_open(app, runtime, url.clone());
    }
    false
}

pub fn handle_new_window(
    app: &AppHandle,
    runtime: &Arc<BridgeRuntime>,
    url: Url,
) -> NewWindowResponse<tauri::Wry> {
    if !runtime.is_active() {
        return NewWindowResponse::Deny;
    }
    if is_http_url(&url) {
        // Reuse the one remote-document window. Its on_navigation hook still gets
        // the configured App Link and can hand it off without leaving the page.
        if let Some(window) = app.get_webview_window(crate::WINDOW_LINK) {
            let title = url.host_str().unwrap_or("Gosslan").to_string();
            if let Err(error) = window.navigate(url) {
                log_error(app, "LINK_REUSE_NAVIGATE_FAILED", &error.to_string());
            }
            let _ = window.set_title(&title);
        }
        return NewWindowResponse::Deny;
    }
    if let Some(route) = custom_link_route(&url, runtime) {
        crate::commands::route_deep_link(app, route.raw);
        return NewWindowResponse::Deny;
    }
    if system_handoff_url(&url).is_some() {
        request_system_open(app, runtime, url);
    }
    NewWindowResponse::Deny
}

fn request_app_link_confirmation(app: &AppHandle, runtime: &Arc<BridgeRuntime>, raw: String) {
    if !runtime.begin_external_confirmation() {
        return;
    }
    let app = app.clone();
    let runtime = Arc::clone(runtime);
    tauri::async_runtime::spawn_blocking(move || {
        let zh = app
            .try_state::<Arc<crate::state::AppState>>()
            .is_some_and(|state| state.is_zh());
        let shown = truncate_for_dialog(&raw);
        let (title, message) = if zh {
            (
                "确认网站授权？",
                format!("页面请求打开 Gosslan 授权链接：\n{shown}\n\n请仅在信任该页面时继续。"),
            )
        } else {
            (
                "Confirm website authorization?",
                format!("The page asks to open a Gosslan authorization link:\n{shown}\n\nContinue only if you trust this page."),
            )
        };
        let allowed = app
            .dialog()
            .message(message)
            .title(title)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::YesNo)
            .blocking_show();
        if allowed && runtime.is_active() {
            crate::commands::route_deep_link(&app, raw);
        }
        runtime.finish_external_confirmation();
    });
}

fn request_system_open(app: &AppHandle, runtime: &Arc<BridgeRuntime>, url: Url) {
    if !runtime.begin_external_confirmation() {
        return;
    }
    let app = app.clone();
    let runtime = Arc::clone(runtime);
    tauri::async_runtime::spawn_blocking(move || {
        let zh = app
            .try_state::<Arc<crate::state::AppState>>()
            .is_some_and(|state| state.is_zh());
        let shown = truncate_for_dialog(url.as_str());
        let (title, message) = if zh {
            (
                "打开外部协议？",
                format!("页面请求交给系统打开：\n{shown}\n\n请仅在信任该页面时继续。"),
            )
        } else {
            (
                "Open external protocol?",
                format!("The page asks the system to open:\n{shown}\n\nContinue only if you trust this page."),
            )
        };
        let allowed = app
            .dialog()
            .message(message)
            .title(title)
            .kind(MessageDialogKind::Warning)
            .buttons(MessageDialogButtons::YesNo)
            .blocking_show();
        if allowed && runtime.is_active() {
            if let Err(error) = open_system_url(url.as_str()) {
                log_error(&app, "LINK_SYSTEM_OPEN_FAILED", &error);
                show_error(
                    &app,
                    if zh { "打开失败" } else { "Could not open" },
                    if zh {
                        "系统没有接受这个外部协议。"
                    } else {
                        "The system did not accept this external protocol."
                    },
                );
            }
        }
        runtime.finish_external_confirmation();
    });
}

fn truncate_for_dialog(raw: &str) -> String {
    if raw.chars().count() <= 300 {
        return raw.to_string();
    }
    let mut out: String = raw.chars().take(297).collect();
    out.push_str("...");
    out
}

fn open_system_url(raw: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::NSWorkspace;
        use objc2_foundation::{NSString, NSURL};
        let text = NSString::from_str(raw);
        let Some(url) = NSURL::URLWithString(&text) else {
            return Err("系统无法解析这个 URL".into());
        };
        if NSWorkspace::sharedWorkspace().openURL(&url) {
            Ok(())
        } else {
            Err("系统没有可打开此 URL 的默认应用".into())
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        tauri_plugin_opener::open_url(raw, None::<&str>).map_err(|e| e.to_string())
    }
}

fn show_error(app: &AppHandle, title: &'static str, message: &'static str) {
    app.dialog()
        .message(message)
        .title(title)
        .kind(MessageDialogKind::Error)
        .buttons(MessageDialogButtons::Ok)
        .show(|_| {});
}

pub fn log_bridge_reconcile_error(app: &AppHandle, error: &impl std::fmt::Display) {
    log_error(app, "LINK_BRIDGE_RECONCILE_FAILED", &error.to_string());
}

fn log_error(app: &AppHandle, code: &str, error: &str) {
    if let Some(state) = app.try_state::<Arc<crate::state::AppState>>() {
        state.logger.warn("window", format!("code={code} {error}"));
    }
}

pub fn download_allowed(app: &AppHandle, event: &DownloadEvent<'_>) -> bool {
    if let DownloadEvent::Requested { url, .. } = event {
        log_error(
            app,
            "LINK_DOWNLOAD_BLOCKED",
            &format!(
                "外链窗不接管下载：{}",
                url.as_str().chars().take(256).collect::<String>()
            ),
        );
        return false;
    }
    true
}

pub fn permission_response(_kind: &tauri::webview::PermissionKind) -> PermissionResponse {
    PermissionResponse::Deny
}

pub fn bridge_script(policy: Option<&AppLinkPolicy>, runtime: &BridgeRuntime) -> Option<String> {
    let policy = policy?;
    let token = runtime.bridge_token()?;
    let mut script = include_str!("external_link_window/bridge.js").to_string();
    for (placeholder, value) in [
        (
            "__GOSSLAN_APP_LINK_ORIGIN__",
            serde_json::to_string(policy.origin()).ok()?,
        ),
        (
            "__GOSSLAN_APP_LINK_BASE_PATH__",
            serde_json::to_string(policy.base_path()).ok()?,
        ),
        (
            "__GOSSLAN_APP_LINK_TOKEN__",
            serde_json::to_string(&token).ok()?,
        ),
        (
            "__GOSSLAN_SHARE_URL_LIMIT__",
            share_protocol::MAX_URL_CHARS.to_string(),
        ),
        (
            "__GOSSLAN_SHARE_TITLE_LIMIT__",
            share_protocol::MAX_TITLE_CHARS.to_string(),
        ),
        (
            "__GOSSLAN_SHARE_TEXT_LIMIT__",
            share_protocol::MAX_TEXT_CHARS.to_string(),
        ),
        (
            "__GOSSLAN_SHARE_BRIDGE_MAX_BYTES__",
            MAX_CUSTOM_LINK_BYTES.to_string(),
        ),
    ] {
        script = script.replace(placeholder, &value);
    }
    Some(script)
}

pub(crate) fn link_menu_labels(zh: bool) -> [(&'static str, &'static str); 5] {
    if zh {
        [
            (LINK_MENU_BACK, "后退"),
            (LINK_MENU_FORWARD, "前进"),
            (LINK_MENU_RELOAD, "刷新"),
            (LINK_MENU_COPY_ADDRESS, "复制地址"),
            (LINK_MENU_OPEN_BROWSER, "在系统浏览器打开"),
        ]
    } else {
        [
            (LINK_MENU_BACK, "Back"),
            (LINK_MENU_FORWARD, "Forward"),
            (LINK_MENU_RELOAD, "Reload"),
            (LINK_MENU_COPY_ADDRESS, "Copy Address"),
            (LINK_MENU_OPEN_BROWSER, "Open in System Browser"),
        ]
    }
}

/// 导航菜单项的键盘快捷键（Apple HIG：菜单栏命令应配标准快捷键）。
///
/// 与浏览器/系统惯例对齐：后退 `⌘/Ctrl+[`、前进 `⌘/Ctrl+]`、刷新 `⌘/Ctrl+R`、
/// 复制地址 `⌘/Ctrl+Shift+C`、在系统浏览器打开 `⌘/Ctrl+Shift+O`。
pub fn link_menu_accelerator(id: &str) -> Option<&'static str> {
    match id {
        LINK_MENU_BACK => Some("CmdOrCtrl+["),
        LINK_MENU_FORWARD => Some("CmdOrCtrl+]"),
        LINK_MENU_RELOAD => Some("CmdOrCtrl+R"),
        LINK_MENU_COPY_ADDRESS => Some("CmdOrCtrl+Shift+C"),
        LINK_MENU_OPEN_BROWSER => Some("CmdOrCtrl+Shift+O"),
        _ => None,
    }
}

/// 单条导航菜单项（Windows/Linux 的链接窗口本地菜单用：始终带标准快捷键）。
pub fn link_menu_item(
    app: &AppHandle,
    id: &str,
    label: &str,
) -> tauri::Result<MenuItem<tauri::Wry>> {
    MenuItem::with_id(app, id, label, true, link_menu_accelerator(id))
}

/// macOS 应用级菜单里的链接菜单项：只有链接窗口聚焦（`active=true`）时才启用并注册
/// 标准快捷键；否则禁用且不注册任何 accelerator。菜单重建由 `menu::set_link_menu_active`
/// 负责（`set_accelerator(None)` 在 macOS 上不会真正清掉旧 key equivalent）。
#[cfg(target_os = "macos")]
pub fn link_menu_global_item(
    app: &AppHandle,
    id: &str,
    label: &str,
    active: bool,
) -> tauri::Result<MenuItem<tauri::Wry>> {
    let accelerator: Option<&'static str> = if active {
        link_menu_accelerator(id)
    } else {
        None
    };
    MenuItem::with_id(app, id, label, active, accelerator)
}

/// 仅在链接窗口聚焦时启用 macOS 应用菜单里的导航项并注册快捷键；失焦/销毁时重建菜单。
/// 主窗口、设置窗口等聚焦时链接项保持禁用且无快捷键，因此不会抢占 Cmd/Ctrl+[ 等按键。
pub fn set_link_menu_active(app: &AppHandle, active: bool) {
    #[cfg(target_os = "macos")]
    {
        if let Err(error) = crate::menu::set_link_menu_active(app, active) {
            log_error(app, "LINK_MENU_STATE_FAILED", &error.to_string());
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (app, active);
    }
}

pub fn build_menu(app: &AppHandle, zh: bool) -> tauri::Result<Menu<tauri::Wry>> {
    let mut builder = SubmenuBuilder::new(app, if zh { "导航" } else { "Navigation" });
    for (id, label) in link_menu_labels(zh) {
        let item = link_menu_item(app, id, label)?;
        builder = builder.item(&item);
    }
    let navigation = builder.build()?;
    Menu::with_items(app, &[&navigation])
}

/// Handle both the Windows/Linux window menu and the macOS app-wide menu. The
/// action is ignored unless the focused window is the external link.
pub fn handle_menu_action(app: &AppHandle, id: &str) {
    if !matches!(
        id,
        LINK_MENU_BACK
            | LINK_MENU_FORWARD
            | LINK_MENU_RELOAD
            | LINK_MENU_COPY_ADDRESS
            | LINK_MENU_OPEN_BROWSER
    ) {
        return;
    }
    let window = app
        .get_webview_window(crate::WINDOW_LINK)
        .filter(|window| window.is_focused().unwrap_or(false));
    let Some(window) = window else {
        return;
    };
    let zh = app
        .try_state::<Arc<crate::state::AppState>>()
        .is_some_and(|state| state.is_zh());
    match id {
        LINK_MENU_BACK | LINK_MENU_FORWARD => {
            let script = if id == LINK_MENU_BACK {
                "history.back()"
            } else {
                "history.forward()"
            };
            if let Err(error) = window.eval(script) {
                log_error(app, "LINK_HISTORY_FAILED", &error.to_string());
            }
        }
        LINK_MENU_RELOAD => {
            if let Err(error) = window.reload() {
                log_error(app, "LINK_RELOAD_FAILED", &error.to_string());
            }
        }
        LINK_MENU_COPY_ADDRESS => {
            let callback_app = app.clone();
            let callback_zh = zh;
            let script = r#"(() => {
              const area = document.createElement('textarea');
              area.value = window.location.href;
              area.setAttribute('readonly', '');
              area.style.position = 'fixed';
              area.style.opacity = '0';
              (document.body || document.documentElement).appendChild(area);
              area.select();
              let ok = false;
              try { ok = document.execCommand('copy'); } catch (_) {}
              area.remove();
              return ok;
            })()"#;
            if let Err(error) = window.eval_with_callback(script, move |result| {
                if result.trim() != "true" {
                    show_error(
                        &callback_app,
                        if callback_zh { "复制失败" } else { "Copy failed" },
                        if callback_zh {
                            "当前页面不允许复制地址，请改用系统浏览器打开。"
                        } else {
                            "The current page did not allow copying its address. Use the system browser instead."
                        },
                    );
                }
            }) {
                log_error(app, "LINK_COPY_ADDRESS_FAILED", &error.to_string());
            }
        }
        LINK_MENU_OPEN_BROWSER => {
            let app = app.clone();
            let worker_zh = zh;
            tauri::async_runtime::spawn_blocking(move || {
                let result = window.url().map_err(|e| e.to_string()).and_then(|url| {
                    if !is_http_url(&url) {
                        return Err("当前页面不是 HTTP(S) 地址".into());
                    }
                    open_system_url(url.as_str())
                });
                if let Err(error) = result {
                    log_error(&app, "LINK_SYSTEM_OPEN_FAILED", &error);
                    show_error(
                        &app,
                        if worker_zh {
                            "打开失败"
                        } else {
                            "Open failed"
                        },
                        if worker_zh {
                            "系统浏览器无法打开这个页面。"
                        } else {
                            "The system browser could not open this page."
                        },
                    );
                }
            });
        }
        _ => {}
    }
}

/// App-defined commands do not pass through Tauri's capability ACL. Refuse them
/// at the single dispatch boundary so `window.__TAURI_INTERNALS__` cannot become
/// a generic command surface even though Tauri 2.12.5 injects that object.
pub fn deny_link_window_ipc<F>(
    next: F,
) -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static
where
    F: Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static,
{
    move |invoke| {
        if !app_command_allowed(invoke.message.webview().label()) {
            invoke
                .resolver
                .reject("external link windows do not expose Tauri IPC");
            true
        } else {
            next(invoke)
        }
    }
}

fn app_command_allowed(label: &str) -> bool {
    label != crate::WINDOW_LINK
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> AppLinkPolicy {
        AppLinkPolicy::parse("https://app.example.test:8443/gosslan/").unwrap()
    }

    fn url(raw: &str) -> Url {
        Url::parse(raw).unwrap()
    }

    #[test]
    fn app_link_requires_exact_https_origin_and_base_path_boundary() {
        let policy = policy();
        for accepted in [
            "https://app.example.test:8443/gosslan/authorize/req-1",
            "https://app.example.test:8443/gosslan/share?title=hello",
            "https://app.example.test:8443/gosslan/share/ref-1?origin=https%3A%2F%2Fapp.example.test%3A8443",
        ] {
            assert!(policy.route(&url(accepted)).is_some(), "应接受 {accepted}");
        }
        for rejected in [
            "http://app.example.test:8443/gosslan/authorize/req-1",
            "https://app.example.test/gosslan/authorize/req-1",
            "https://app.example.test:8443/gosslan.evil/authorize/req-1",
            "https://app.example.test:8443/gosslanish/share?title=x",
            "https://user@app.example.test:8443/gosslan/share?title=x",
            "https://app.example.test:8443/gosslan/authorize/req-1/extra",
            "https://app.example.test:8443/gosslan/share/ref/extra",
            "https://app.example.test:8443/gosslan/share//ref",
            "https://app.example.test:8443/gosslan/share/ref%2fextra",
            "https://app.example.test:8443/gosslan/authorize/req-1#fragment",
            "https://evil.example/gosslan/share?title=x",
        ] {
            assert!(
                policy.route(&url(rejected)).is_none(),
                "必须拒绝 {rejected}"
            );
        }
    }

    #[test]
    fn app_link_route_reuses_existing_root_parsers() {
        let route = policy()
            .route(&url(
                "https://app.example.test:8443/gosslan/authorize/req-1?ignored=1",
            ))
            .unwrap();
        assert_eq!(route.kind, AppLinkKind::Authorize);
        assert_eq!(
            route.raw,
            "https://app.example.test:8443/authorize/req-1?ignored=1"
        );
        let route = policy()
            .route(&url(
                "https://app.example.test:8443/gosslan/share?title=hello&origin=https%3A%2F%2Fapp.example.test%3A8443",
            ))
            .unwrap();
        assert_eq!(route.kind, AppLinkKind::ShareInline);
        assert!(route
            .raw
            .starts_with("https://app.example.test:8443/share?"));
    }

    #[test]
    fn user_added_link_origin_becomes_the_default_exact_scope() {
        let policy = AppLinkPolicy::for_http_origin(&url(
            "https://third.example.test:8443/app/page?x=1#fragment",
        ))
        .unwrap();
        assert!(policy
            .route(&url("https://third.example.test:8443/share?title=hello"))
            .is_some());
        assert!(policy
            .route(&url("https://third.example.test:8443/authorize/req-1"))
            .is_some());
        assert!(policy
            .route(&url("https://evil.example.test/share?title=hello"))
            .is_none());
        assert!(policy
            .route(&url(
                "https://third.example.test:8443/app/share?title=hello"
            ))
            .is_none());
    }

    #[test]
    fn app_link_configuration_fails_closed() {
        for bad in [
            "",
            "http://app.example.test/gosslan",
            "https://user@app.example.test/gosslan",
            "https://app.example.test/gosslan?x=1",
            "https://app.example.test/gosslan#x",
            "https://app.example.test/gosslan/%2e%2e/escape",
        ] {
            assert!(AppLinkPolicy::parse(bad).is_err(), "脏配置必须拒：{bad}");
        }
        assert!(AppLinkPolicy::parse("https://app.example.test").is_ok());
    }

    #[test]
    fn custom_scheme_reuses_share_and_auth_parsers_and_checks_bridge_token() {
        let runtime = BridgeRuntime::new();
        let token = runtime.bridge_token().unwrap();
        let share = url(&format!(
            "gosslan://share?title=hello&gosslan_bridge={token}&gosslan_nonce=nonce-share"
        ));
        assert_eq!(
            custom_link_route(&share, &runtime).unwrap().kind,
            CustomLinkKind::Share
        );
        assert!(
            custom_link_route(&share, &runtime).is_none(),
            "nonce 只能消费一次"
        );
        let auth = url(&format!(
            "gosslan://authorize/req-1?origin=https%3A%2F%2Fapp.example.test&gosslan_bridge={token}&gosslan_nonce=nonce-auth"
        ));
        assert_eq!(
            custom_link_route(&auth, &runtime).unwrap().kind,
            CustomLinkKind::Authorize
        );
        assert!(
            custom_link_route(
                &url("gosslan://authorize/req-1?origin=https%3A%2F%2Fapp.example.test"),
                &runtime
            )
            .is_none(),
            "授权 custom scheme 必须带桥令牌"
        );
        assert_eq!(
            custom_link_route(&url("gosslan://share?title=manual"), &runtime)
                .unwrap()
                .kind,
            CustomLinkKind::Share,
            "非白名单页面仍可手工触发分享确认"
        );
        assert!(custom_link_route(
            &url("gosslan://share?title=hello&gosslan_bridge=wrong&gosslan_nonce=nonce-wrong"),
            &runtime
        )
        .is_none());
        assert!(custom_link_route(
            &url(&format!(
                "gosslan://share?title=hello&gosslan_bridge={token}&gosslan_bridge={token}"
            )),
            &runtime
        )
        .is_none());
        assert!(custom_link_route(&url("gosslan://unknown"), &runtime).is_none());
    }

    #[test]
    fn close_invalidates_token_and_late_work() {
        let runtime = BridgeRuntime::new();
        let token = runtime.bridge_token().unwrap();
        assert!(runtime.matches_token(&token));
        runtime.close();
        assert!(!runtime.is_active());
        assert!(!runtime.matches_token(&token));
        assert!(runtime.bridge_token().is_none());
    }

    #[test]
    fn system_handoff_requires_confirmation_and_blocks_local_schemes() {
        for accepted in ["mailto:fixture@example.test", "tel:+1234", "myapp://action"] {
            assert!(system_handoff_url(&url(accepted)).is_some());
        }
        for rejected in [
            "https://example.test/",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<h1>x</h1>",
            "tauri://localhost/",
            "ipc://localhost/",
            "about:blank",
            "blob:https://example.test/id",
        ] {
            assert!(
                system_handoff_url(&url(rejected)).is_none(),
                "必须拒 {rejected}"
            );
        }
    }

    #[test]
    fn bridge_is_scoped_bounded_and_contains_no_tauri_ipc() {
        let runtime = BridgeRuntime::new();
        let token = runtime.bridge_token().unwrap();
        let script = bridge_script(Some(&policy()), &runtime).unwrap();
        assert!(script.contains("https://app.example.test:8443"));
        assert!(script.contains("/gosslan"));
        assert!(script.contains(&token));
        assert!(script.contains("gosslanShare"));
        assert!(script.contains("userActivation"));
        assert!(script.contains("gosslan_nonce"));
        assert!(script.contains("pushState"));
        assert!(script.contains("maxEncodedBytes"));
        assert!(!script.contains("__TAURI"));
        assert!(!script.contains("invoke("));
        assert!(bridge_script(None, &runtime).is_none());
        runtime.close();
        assert!(bridge_script(Some(&policy()), &runtime).is_none());
    }

    #[test]
    fn source_wiring_covers_navigation_new_window_lifecycle_and_ipc_denial() {
        let logs = include_str!("commands/logs.rs");
        let start = logs.find("pub fn open_link_window(").unwrap();
        let end = logs[start..].find("/// 移动端桩").unwrap() + start;
        let body = &logs[start..end];
        for anchor in [
            ".on_navigation(",
            ".on_new_window(",
            ".on_page_load(",
            ".on_download(",
            ".on_permission_request(",
            ".on_document_title_changed(",
            ".initialization_script(",
            ".enable_clipboard_access()",
            "WindowEvent::Destroyed",
            "runtime.close()",
            "history.back()",
            "history.forward()",
            "window.reload()",
            "document.execCommand('copy')",
        ] {
            assert!(
                body.contains(anchor) || include_str!("external_link_window.rs").contains(anchor),
                "外链窗接线缺少 {anchor}"
            );
        }
        assert!(!body.contains("NewWindowResponse::Allow"));
        assert!(!body.contains("NewWindowResponse::Create"));
        assert!(include_str!("commands/logs.rs").contains("const AUX_LINK_RESIDENT: bool = false"));

        let lib = include_str!("lib.rs");
        assert_eq!(
            lib.matches(".invoke_handler(app_invoke_handler![").count(),
            1
        );
        assert_eq!(
            lib.matches("deny_link_window_ipc(tauri::generate_handler![")
                .count(),
            1
        );
        let module = include_str!("external_link_window.rs");
        assert!(module.contains("app_command_allowed(invoke.message.webview().label())"));
        assert!(module.contains("request_app_link_confirmation(app, runtime, route.raw)"));
        assert!(module.contains("window.is_focused().unwrap_or(false)"));
        assert!(module.contains(".resolver"));
        assert!(module.contains(".reject("));

        for caps in [
            include_str!("../capabilities/default.json"),
            include_str!("../capabilities/desktop.json"),
        ] {
            assert!(!caps.contains("\"*\""));
            assert!(!caps.contains("\"link\""));
        }
        let menu = include_str!("menu.rs");
        assert!(menu.contains("link_menu_labels(matches!(lang, UiLang::Zh))"));
        assert!(menu.contains("link_menu_global_item(app, id, label, link_active)"));
        assert!(menu.contains("handle_menu_action(app, event.id().as_ref())"));
        assert!(
            menu.contains("LINK_MENU_ACTIVE.load(Ordering::Acquire)"),
            "链接菜单快捷键必须由焦点状态决定是否注册"
        );
        assert!(
            menu.contains("pub fn set_link_menu_active("),
            "焦点变化必须重建应用菜单，不能依赖 set_accelerator(None) 清快捷键"
        );
        let prod_module = &module[..module.find("mod tests {").unwrap_or(module.len())];
        assert!(
            !prod_module.contains("item.set_accelerator("),
            "macOS/muda 的 set_accelerator(None) 不会清除旧快捷键，禁止走这条假清除路径"
        );
        assert!(
            logs.contains("WindowEvent::Focused(focused)"),
            "链接窗口必须按聚焦状态启停菜单快捷键"
        );
        assert!(
            logs.contains("link_window::set_link_menu_active(&focus_app"),
            "聚焦事件必须驱动菜单项启用/禁用"
        );
        assert!(
            include_str!("external_link_window.rs").contains("set_link_menu_active"),
            "必须提供动态菜单状态切换函数"
        );
        let fixture = include_str!("../tests/fixtures/external-link-window.html");
        for anchor in [
            "id=\"share\"",
            "id=\"manual-share\"",
            "id=\"popup\"",
            "id=\"other-protocol\"",
            "id=\"spa-outside\"",
            "id=\"spa-inside\"",
        ] {
            assert!(fixture.contains(anchor), "fixture 缺少 {anchor}");
        }
    }

    #[test]
    fn app_command_guard_distinguishes_only_the_remote_window() {
        assert!(!app_command_allowed(crate::WINDOW_LINK));
        assert!(app_command_allowed(crate::WINDOW_MAIN));
    }
}
