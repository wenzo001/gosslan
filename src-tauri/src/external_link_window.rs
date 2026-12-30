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

pub const LINK_MENU_SHARE: &str = "link-share-current";
pub const LINK_MENU_BACK: &str = "link-back";
pub const LINK_MENU_FORWARD: &str = "link-forward";
pub const LINK_MENU_RELOAD: &str = "link-reload";
pub const LINK_MENU_COPY_ADDRESS: &str = "link-copy-address";
pub const LINK_MENU_OPEN_BROWSER: &str = "link-open-browser";

/// Windows/Linux 外链窗的常驻工具栏菜单 id：带 `tool-` 前缀与 macOS 应用级菜单区分
/// （事件统一由 `handle_menu_action` 去掉前缀后分派）。
const LINK_TOOL_BACK_ID: &str = "tool-link-back";
const LINK_TOOL_FORWARD_ID: &str = "tool-link-forward";
const LINK_TOOL_RELOAD_ID: &str = "tool-link-reload";
const LINK_TOOL_DOMAIN_ID: &str = "tool-link-domain";
const LINK_TOOL_SHARE_ID: &str = "tool-link-share-current";

/// 外链窗顶部工具栏的「当前域名」与「更多」文案（中英对称）。
pub(crate) fn link_domain_label(zh: bool, host: &str) -> String {
    let host = if host.trim().is_empty() {
        "—"
    } else {
        host.trim()
    };
    if zh {
        format!("当前域名：{host}")
    } else {
        format!("Current site: {host}")
    }
}

pub(crate) fn link_more_label(zh: bool) -> &'static str {
    if zh {
        "更多"
    } else {
        "More"
    }
}

/// 当前外链窗工具栏状态：域名 + 前进/后退是否可用。单例窗口，模块级保存即可。
#[derive(Debug, Clone, PartialEq, Eq)]
struct LinkChromeState {
    host: String,
    can_back: bool,
    can_forward: bool,
}

static LINK_CHROME: Mutex<LinkChromeState> = Mutex::new(LinkChromeState {
    host: String::new(),
    can_back: false,
    can_forward: false,
});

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

/// 「分享当前页」被拒的原因（调用方按语言给用户可读提示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharePageError {
    NotShareable,
    Credentials,
    TooLong,
}

/// 分享当前页的宿主侧产物：交给现有 06 确认流程的深链 + 预览里真正显示的地址/标题。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharePageTarget {
    pub deeplink: String,
    pub url: String,
    pub title: String,
    /// 从 query/hash 里移除的敏感参数个数；>0 时要额外提示用户核对后再发送。
    pub removed_params: usize,
}

fn normalized_query_key(raw_key: &str) -> String {
    let decoded = url::form_urlencoded::parse(format!("{raw_key}=x").as_bytes())
        .next()
        .map(|(k, _)| k.into_owned())
        .unwrap_or_else(|| raw_key.to_string());
    decoded
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// 账号凭据 / 临时授权参数：只按**参数名**剔除，不猜参数值（值可能是任意内容）。
fn is_sensitive_query_key(raw_key: &str) -> bool {
    matches!(
        normalized_query_key(raw_key).as_str(),
        "token"
            | "accesstoken"
            | "idtoken"
            | "refreshtoken"
            | "authtoken"
            | "authorization"
            | "auth"
            | "authcode"
            | "code"
            | "state"
            | "nonce"
            | "session"
            | "sessionid"
            | "sessionkey"
            | "sid"
            | "key"
            | "apikey"
            | "sig"
            | "signature"
            | "expires"
            | "expiresin"
            | "ticket"
            | "secret"
            | "password"
            | "passwd"
            | "pwd"
            | "credential"
            | "credentials"
            | "oauth"
            | "oauthtoken"
            | "oauthverifier"
            | "bearer"
            | "jwt"
            | "login"
            | "assertion"
            | "samlresponse"
    )
}

/// 保留原始片段/顺序/编码，只删掉敏感参数；返回 None 表示删空了（整段移除）。
fn sanitize_query_pairs(raw: &str) -> (Option<String>, usize) {
    let mut kept: Vec<&str> = Vec::new();
    let mut removed = 0usize;
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let key = pair.split_once('=').map(|(k, _)| k).unwrap_or(pair);
        if is_sensitive_query_key(key) {
            removed += 1;
        } else {
            kept.push(pair);
        }
    }
    if kept.is_empty() {
        (None, removed)
    } else {
        (Some(kept.join("&")), removed)
    }
}

/// 片段里可能是 SPA 路由（`#/inbox?thread=42`），也可能整段就是 OAuth 回传参数
/// （`#access_token=…&state=…`）。两种都保留路由/非敏感参数，只摘掉敏感参数。
fn sanitize_fragment(raw: &str) -> (Option<String>, usize) {
    if raw.is_empty() {
        return (None, 0);
    }
    if let Some((route, query)) = raw.split_once('?') {
        let (clean, removed) = sanitize_query_pairs(query);
        let mut out = route.to_string();
        if let Some(q) = clean {
            if !out.is_empty() {
                out.push('?');
            }
            out.push_str(&q);
        }
        if out.is_empty() {
            return (None, removed);
        }
        return (Some(out), removed);
    }
    if !raw.starts_with('/') && raw.contains('=') {
        return sanitize_query_pairs(raw);
    }
    (Some(raw.to_string()), 0)
}

fn sanitize_share_title(raw: &str, fallback: &str) -> String {
    let normalized: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    let base = if collapsed.is_empty() {
        fallback.trim().to_string()
    } else {
        collapsed
    };
    let limit = share_protocol::MAX_TITLE_CHARS;
    if base.chars().count() <= limit {
        base
    } else {
        let mut out: String = base.chars().take(limit.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

/// 宿主读取实际当前页地址与真实文档标题后，构造「分享当前页」的深链。
///
/// 口径（Gosslan.md 15 / HANDOFF）：
/// - 只分享 http(s) 页面；`javascript:` / `file:` 等一律拒绝。
/// - 地址里出现账号凭据（userinfo）⇒ 拒绝并要求用户检查地址；不静默替换成别的页面。
/// - query/hash 里的非敏感参数**原样保留**（保序、保编码），只按参数名剔除 token / code /
///   state / session / signature 等临时授权参数；SPA 的 `#/route?tab=2` 路由不会被误删。
/// - 标题取宿主从 WebView 文档读到的真实标题（空时才退回域名），清理控制字符并限长。
/// - 产物仍走既有 `gosslan://share` 入口与 06 确认面板；宿主不直接发送任何消息。
pub fn share_page_target(page: &Url, raw_title: &str) -> Result<SharePageTarget, SharePageError> {
    if !is_http_url(page) {
        return Err(SharePageError::NotShareable);
    }
    if !page.username().is_empty() || page.password().is_some() {
        return Err(SharePageError::Credentials);
    }
    let mut clean = page.clone();
    let mut removed = 0usize;
    if let Some(query) = page.query() {
        let (kept, n) = sanitize_query_pairs(query);
        removed += n;
        if n > 0 {
            clean.set_query(kept.as_deref());
        }
    }
    if let Some(fragment) = page.fragment() {
        let (kept, n) = sanitize_fragment(fragment);
        removed += n;
        if n > 0 {
            clean.set_fragment(kept.as_deref());
        }
    }
    let url = clean.to_string();
    if url.chars().count() > share_protocol::MAX_URL_CHARS {
        return Err(SharePageError::TooLong);
    }
    let fallback = page.host_str().unwrap_or("").to_string();
    let title = sanitize_share_title(raw_title, &fallback);
    let mut share = Url::parse("gosslan://share").map_err(|_| SharePageError::NotShareable)?;
    let origin = page.origin().ascii_serialization();
    {
        let mut pairs = share.query_pairs_mut();
        if origin.starts_with("http://") || origin.starts_with("https://") {
            pairs.append_pair("origin", &origin);
        }
        pairs.append_pair("url", &url);
        pairs.append_pair("title", &title);
    }
    let deeplink = share.to_string();
    if deeplink.len() > MAX_CUSTOM_LINK_BYTES {
        return Err(SharePageError::TooLong);
    }
    Ok(SharePageTarget {
        deeplink,
        url,
        title,
        removed_params: removed,
    })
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
        // 工具栏「当前域名」立即跟上这次导航；历史可用性等新文档落地后再查（见 schedule）。
        update_link_chrome(app, Some(url.host_str().unwrap_or("")), None, None);
        schedule_link_chrome_refresh(app);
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
            schedule_link_chrome_refresh(app);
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

pub(crate) fn link_menu_labels(zh: bool) -> [(&'static str, &'static str); 6] {
    if zh {
        [
            (LINK_MENU_BACK, "后退"),
            (LINK_MENU_FORWARD, "前进"),
            (LINK_MENU_RELOAD, "刷新"),
            (LINK_MENU_SHARE, "分享当前页"),
            (LINK_MENU_COPY_ADDRESS, "复制地址"),
            (LINK_MENU_OPEN_BROWSER, "在系统浏览器打开"),
        ]
    } else {
        [
            (LINK_MENU_BACK, "Back"),
            (LINK_MENU_FORWARD, "Forward"),
            (LINK_MENU_RELOAD, "Reload"),
            (LINK_MENU_SHARE, "Share Page"),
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
        LINK_MENU_SHARE => Some("CmdOrCtrl+Shift+S"),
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

fn host_zh(app: &AppHandle) -> bool {
    app.try_state::<Arc<crate::state::AppState>>()
        .is_some_and(|state| state.is_zh())
}

/// 更新工具栏状态（域名 / 前进后退可用性）；有变化才重建窗口菜单。
fn update_link_chrome(
    app: &AppHandle,
    host: Option<&str>,
    back: Option<bool>,
    forward: Option<bool>,
) {
    let changed = {
        let mut state = LINK_CHROME.lock().unwrap_or_else(|e| e.into_inner());
        let before = state.clone();
        if let Some(host) = host {
            state.host = host.to_string();
        }
        if let Some(back) = back {
            state.can_back = back;
        }
        if let Some(forward) = forward {
            state.can_forward = forward;
        }
        *state != before
    };
    if changed {
        rebuild_link_menu(app);
    }
}

fn rebuild_link_menu(app: &AppHandle) {
    // macOS 的菜单是应用级的（menu.rs 重建），窗口级 set_menu 不支持；域名/禁用态只在
    // Windows/Linux 的窗口菜单栏呈现。这里提前返回，避免每次导航都上报一条无意义错误。
    if cfg!(target_os = "macos") {
        return;
    }
    let app_for_menu = app.clone();
    let zh = host_zh(app);
    let _ = app.run_on_main_thread(move || {
        let Some(window) = app_for_menu.get_webview_window(crate::WINDOW_LINK) else {
            return;
        };
        match build_menu(&app_for_menu, zh) {
            Ok(menu) => {
                if let Err(error) = window.set_menu(menu) {
                    log_error(&app_for_menu, "LINK_MENU_STATE_FAILED", &error.to_string());
                }
            }
            Err(error) => {
                log_error(&app_for_menu, "LINK_MENU_BUILD_FAILED", &error.to_string());
            }
        }
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LinkHistoryState {
    can_back: bool,
    can_forward: bool,
}

/// 解析 `eval_with_callback` 交给 Rust 的回包，取得顶层 JSON 对象。
///
/// Tauri/wry 会把 JS 求值结果**再 JSON 编码一次**后交给回调：脚本直接 `return` 对象时，
/// 回调原文就是 `{"back":true,...}`；若脚本先 `JSON.stringify` 再返回，回调原文则变成
/// 一个 JSON 字符串（对象被包在字符串里，如 `"{\"back\":true}"`），旧代码在字符串上
/// `Value::get(...)` 永远落空。这里统一接受两种形态，调用方不必关心脚本是否二次编码。
/// 空回包、非法 JSON、非对象（包括复制地址用的布尔 `"true"`）一律返回 `None`。
fn link_callback_object(raw: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    let parsed = serde_json::from_str::<serde_json::Value>(raw.trim()).ok()?;
    let object = match parsed {
        serde_json::Value::Object(object) => object,
        // 兼容「对象先 JSON.stringify 再交给回调」的二次编码形态。
        serde_json::Value::String(encoded) => {
            match serde_json::from_str::<serde_json::Value>(encoded.trim()).ok()? {
                serde_json::Value::Object(object) => object,
                _ => return None,
            }
        }
        _ => return None,
    };
    Some(object)
}

/// 解析 `refresh_link_chrome` 回调中的前进/后退可用状态。
///
/// `None` 表示回包不是可用对象（空/非法 JSON/非对象），调用方保持现有菜单状态。
/// 对象存在但字段缺失或类型不对时沿用保守兜底：后退不可用、前进可用
/// （无法探测时宁可不拦住快捷键）。
fn parse_link_history_state(raw: &str) -> Option<LinkHistoryState> {
    let object = link_callback_object(raw)?;
    Some(LinkHistoryState {
        can_back: object
            .get("back")
            .and_then(|value| value.as_bool())
            .unwrap_or(false),
        can_forward: object
            .get("forward")
            .and_then(|value| value.as_bool())
            .unwrap_or(true),
    })
}

/// 解析分享回调中的真实页面标题。空/非法/缺字段/非字符串统一回退空串，
/// 由 `share_page_from_window` 再退回窗口标题。
fn parse_link_title(raw: &str) -> String {
    link_callback_object(raw)
        .and_then(|object| {
            object
                .get("title")
                .and_then(|value| value.as_str())
                .map(str::to_string)
        })
        .unwrap_or_default()
}

/// `refresh_link_chrome` 注入 WebView 的脚本：**直接返回对象**，让 `eval_with_callback`
/// 做唯一一次 JSON 编码。不要再包 `JSON.stringify`，否则回调会收到二次编码的字符串。
const LINK_CHROME_SCRIPT: &str = r#"(() => {
  const n = window.navigation;
  const hasNav = !!(n && typeof n.canGoBack === 'boolean' && typeof n.canGoForward === 'boolean');
  return {
    hasNav: hasNav,
    back: hasNav ? !!n.canGoBack : history.length > 1,
    forward: hasNav ? !!n.canGoForward : true,
  };
})()"#;

/// 分享当前页时读取真实文档标题的脚本：同样直接返回对象
/// （外层括号避免对象字面量被解析成语句块）。
const LINK_SHARE_TITLE_SCRIPT: &str = r#"({ title: document.title || "" })"#;

/// 从宿主侧读取**实际当前页地址**，并查询 WebView 的历史可用状态来启停前进/后退。
///
/// `window.navigation`（Navigation API）在 WebView2/Chromium 上能精确给出 canGoBack /
/// canGoForward；WKWebView / 部分 WebKitGTK 没有该 API 时退回 `history.length > 1` 判后退，
/// 前进保持可用（无法探测时宁可不拦住快捷键，也不能禁用 Ctrl/Cmd+]）。平台差异写进报告。
fn refresh_link_chrome(app: &AppHandle, window: &tauri::WebviewWindow) {
    let Ok(page) = window.url() else {
        return;
    };
    let host = if is_http_url(&page) {
        page.host_str().unwrap_or("").to_string()
    } else {
        String::new()
    };
    update_link_chrome(app, Some(&host), None, None);
    let callback_app = app.clone();
    if let Err(error) = window.eval_with_callback(LINK_CHROME_SCRIPT, move |raw| {
        let Some(state) = parse_link_history_state(&raw) else {
            return;
        };
        update_link_chrome(
            &callback_app,
            None,
            Some(state.can_back),
            Some(state.can_forward),
        );
    }) {
        log_error(app, "LINK_NAV_STATE_FAILED", &error.to_string());
    }
}

/// 导航/前进后退/刷新后延迟刷新（页面文档替换后再读历史状态；慢加载时再补一次）。
fn schedule_link_chrome_refresh(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        for delay in [320u64, 1100u64] {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            let Some(window) = app.get_webview_window(crate::WINDOW_LINK) else {
                return;
            };
            refresh_link_chrome(&app, &window);
        }
    });
}

/// 宿主从 WebView 文档读取真实标题后，构造并交给既有 06 分享确认流程。
fn share_page_from_window(app: &AppHandle, window: &tauri::WebviewWindow, doc_title: String) {
    let zh = host_zh(app);
    let Ok(page) = window.url() else {
        return;
    };
    let title = if doc_title.trim().is_empty() {
        window.title().unwrap_or_default()
    } else {
        doc_title
    };
    match share_page_target(&page, &title) {
        Ok(target) => {
            // 先入既有分享队列/弹 06 确认面板；用户确认前不会发送任何消息。
            crate::commands::route_deep_link(app, target.deeplink.clone());
            if target.removed_params > 0 {
                let (title, message) = if zh {
                    (
                        "请核对分享内容",
                        format!(
                            "分享地址中的 {} 个敏感参数已移除；请在确认面板核对标题与地址后再发送。",
                            target.removed_params
                        ),
                    )
                } else {
                    (
                        "Check the shared content",
                        format!(
                            "Removed {} sensitive parameter(s) from the shared address. Check the title and address in the confirmation panel before sending.",
                            target.removed_params
                        ),
                    )
                };
                app.dialog()
                    .message(message)
                    .title(title)
                    .kind(MessageDialogKind::Info)
                    .buttons(MessageDialogButtons::Ok)
                    .show(|_| {});
            }
        }
        Err(error) => {
            let (title, message) = match (zh, error) {
                (true, SharePageError::NotShareable) => (
                    "无法分享当前页",
                    "当前页面不是可分享的网页地址，无法生成分享内容。请先检查地址栏。",
                ),
                (false, SharePageError::NotShareable) => (
                    "Can't share this page",
                    "This page isn't a shareable web address, so no share content was created. Check the address first.",
                ),
                (true, SharePageError::Credentials) => (
                    "无法安全分享当前页",
                    "当前页面地址包含账号凭据，无法确认可安全分享。请先检查地址栏；需要时请改用系统浏览器打开。",
                ),
                (false, SharePageError::Credentials) => (
                    "Can't share this page safely",
                    "The page address contains account credentials, so it can't be confirmed safe to share. Check the address first, or open the page in the system browser instead.",
                ),
                (true, SharePageError::TooLong) => (
                    "无法分享当前页",
                    "当前页面地址过长，无法在确认面板里完整核对。请改用系统浏览器打开后分享。",
                ),
                (false, SharePageError::TooLong) => (
                    "Can't share this page",
                    "The page address is too long to show completely in the confirmation panel. Open it in the system browser and share from there.",
                ),
            };
            app.dialog()
                .message(message)
                .title(title)
                .kind(MessageDialogKind::Warning)
                .buttons(MessageDialogButtons::Ok)
                .show(|_| {});
        }
    }
}

pub fn build_menu(app: &AppHandle, zh: bool) -> tauri::Result<Menu<tauri::Wry>> {
    let state = LINK_CHROME
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let labels = link_menu_labels(zh);
    let label = |id: &'static str| -> &'static str {
        labels
            .iter()
            .find(|(key, _)| *key == id)
            .map(|(_, label)| *label)
            .unwrap_or(id)
    };
    // Windows/Linux：窗口菜单栏本身就是常驻工具栏 ——
    // 后退 / 前进 / 刷新 / 当前域名 / 分享当前页 / 更多（复制地址、在系统浏览器打开）。
    // 前进后退按历史状态启用/禁用；快捷键只注册在这组顶层项上，避免与 macOS 应用菜单重复。
    let back = MenuItem::with_id(
        app,
        LINK_TOOL_BACK_ID,
        label(LINK_MENU_BACK),
        state.can_back,
        link_menu_accelerator(LINK_MENU_BACK),
    )?;
    let forward = MenuItem::with_id(
        app,
        LINK_TOOL_FORWARD_ID,
        label(LINK_MENU_FORWARD),
        state.can_forward,
        link_menu_accelerator(LINK_MENU_FORWARD),
    )?;
    let reload = MenuItem::with_id(
        app,
        LINK_TOOL_RELOAD_ID,
        label(LINK_MENU_RELOAD),
        true,
        link_menu_accelerator(LINK_MENU_RELOAD),
    )?;
    let domain = MenuItem::with_id(
        app,
        LINK_TOOL_DOMAIN_ID,
        link_domain_label(zh, &state.host),
        false,
        None::<&str>,
    )?;
    let share = MenuItem::with_id(
        app,
        LINK_TOOL_SHARE_ID,
        label(LINK_MENU_SHARE),
        true,
        link_menu_accelerator(LINK_MENU_SHARE),
    )?;
    let copy = link_menu_item(app, LINK_MENU_COPY_ADDRESS, label(LINK_MENU_COPY_ADDRESS))?;
    let open_browser = link_menu_item(app, LINK_MENU_OPEN_BROWSER, label(LINK_MENU_OPEN_BROWSER))?;
    let more = SubmenuBuilder::new(app, link_more_label(zh))
        .item(&copy)
        .item(&open_browser)
        .build()?;
    Menu::with_items(app, &[&back, &forward, &reload, &domain, &share, &more])
}

/// Handle both the Windows/Linux window menu and the macOS app-wide menu. The
/// action is ignored unless the focused window is the external link.
pub fn handle_menu_action(app: &AppHandle, id: &str) {
    let id = id.strip_prefix("tool-").unwrap_or(id);
    if !matches!(
        id,
        LINK_MENU_BACK
            | LINK_MENU_SHARE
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
        LINK_MENU_SHARE => {
            // 真实标题必须从 WebView 文档读（窗口标题在文档标题到达前还是链接名/域名）。
            // 回调只带回标题字符串；地址仍由宿主用 `window.url()` 读取当前页（含重定向后地址）。
            let share_app = app.clone();
            let share_window = window.clone();
            let script = LINK_SHARE_TITLE_SCRIPT;
            if let Err(error) = window.eval_with_callback(script, move |raw| {
                let title = parse_link_title(&raw);
                share_page_from_window(&share_app, &share_window, title);
            }) {
                log_error(app, "LINK_SHARE_EVAL_FAILED", &error.to_string());
                // 读不到文档标题时退回窗口标题（仍要求走同一套安全化 + 06 确认流程）。
                share_page_from_window(app, &window, String::new());
            }
        }
        LINK_MENU_BACK | LINK_MENU_FORWARD => {
            let script = if id == LINK_MENU_BACK {
                "history.back()"
            } else {
                "history.forward()"
            };
            if let Err(error) = window.eval(script) {
                log_error(app, "LINK_HISTORY_FAILED", &error.to_string());
            }
            schedule_link_chrome_refresh(app);
        }
        LINK_MENU_RELOAD => {
            if let Err(error) = window.reload() {
                log_error(app, "LINK_RELOAD_FAILED", &error.to_string());
            }
            schedule_link_chrome_refresh(app);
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

    fn inline_payload(raw: &str) -> share_protocol::SharePayload {
        match share_protocol::parse_share_intent(raw).expect("share intent 必须可被既有解析器接受")
        {
            share_protocol::ShareIntent::Inline(payload) => payload,
            share_protocol::ShareIntent::Reference(_) => panic!("应为内联分享"),
        }
    }

    #[test]
    fn share_page_target_preserves_spa_query_and_hash_while_stripping_auth() {
        // 非敏感参数原样保留（顺序/编码/重复键都不改），不能再用“域名白名单”砍 SPA query。
        let page = url("https://docs.example.test/app/items?page=2&sort=asc&filter=a%20b&tab=all");
        let target = share_page_target(&page, "  Quarterly\n report  ").unwrap();
        assert_eq!(
            target.url,
            "https://docs.example.test/app/items?page=2&sort=asc&filter=a%20b&tab=all"
        );
        assert_eq!(target.title, "Quarterly report");
        assert_eq!(target.removed_params, 0);
        // 生成的深链必须能被既有 share 解析器接住，且仍走 06 确认面板。
        let payload = inline_payload(&target.deeplink);
        assert_eq!(payload.url.as_deref(), Some(target.url.as_str()));
        assert_eq!(payload.title.as_deref(), Some("Quarterly report"));
        assert_eq!(
            payload.claimed_origin.as_deref(),
            Some("https://docs.example.test")
        );
        assert!(payload.to.is_none(), "分享当前页不得偷偷定向到某个会话");

        // SPA 的 hash 路由 + hash query 保留；敏感参数在 query 与 hash 两处都被摘掉。
        let page = url(
            "https://docs.example.test/app#/inbox?thread=42&access_token=secret&view=compact&token=x",
        );
        let target = share_page_target(&page, "Inbox").unwrap();
        assert_eq!(
            target.url,
            "https://docs.example.test/app#/inbox?thread=42&view=compact"
        );
        assert_eq!(target.removed_params, 2);

        // OAuth 回传整段在 fragment 里：非敏感 tab 保留，access_token/state 摘掉。
        let page = url("https://docs.example.test/callback#access_token=abc&state=xyz&tab=2");
        let target = share_page_target(&page, "").unwrap();
        assert_eq!(target.url, "https://docs.example.test/callback#tab=2");
        assert_eq!(target.title, "docs.example.test", "空标题退回域名");
        assert_eq!(target.removed_params, 2);

        // 参数名大小写 / 连字符 / 下划线变体都按同一口径识别；普通参数不受影响。
        let page = url("https://docs.example.test/?Access-Token=1&session_id=2&API_KEY=3&page=4");
        let target = share_page_target(&page, "ok").unwrap();
        assert_eq!(target.url, "https://docs.example.test/?page=4");
        assert_eq!(target.removed_params, 3);
        // 普通锚点原样保留。
        let target =
            share_page_target(&url("https://docs.example.test/doc#section-2"), "Doc").unwrap();
        assert_eq!(target.url, "https://docs.example.test/doc#section-2");
        assert_eq!(target.removed_params, 0);
    }

    #[test]
    fn share_page_target_refuses_credentials_unshareable_and_oversized_pages() {
        assert_eq!(
            share_page_target(&url("https://user:pass@example.test/a"), "t").unwrap_err(),
            SharePageError::Credentials
        );
        assert_eq!(
            share_page_target(&url("https://user@example.test/a"), "t").unwrap_err(),
            SharePageError::Credentials
        );
        for bad in [
            "ftp://example.test/a",
            "file:///C:/Users/me/secret.txt",
            "javascript:alert(1)",
            "data:text/html,<h1>x</h1>",
        ] {
            assert_eq!(
                share_page_target(&url(bad), "t").unwrap_err(),
                SharePageError::NotShareable,
                "必须拒 {bad}"
            );
        }
        let mut long = String::from("https://example.test/");
        long.push_str(&"a".repeat(share_protocol::MAX_URL_CHARS + 10));
        assert_eq!(
            share_page_target(&url(&long), "t").unwrap_err(),
            SharePageError::TooLong
        );
    }

    #[test]
    fn share_page_title_is_real_trimmed_and_bounded() {
        let long = format!("{}\n{}", "标题".repeat(200), "尾");
        let target = share_page_target(&url("https://example.test/"), &long).unwrap();
        assert!(target.title.chars().count() <= share_protocol::MAX_TITLE_CHARS);
        assert!(!target.title.contains('\n'));
        assert!(target.title.ends_with('…'));
        // 真实标题保留（不是只拿域名充数）。
        let target = share_page_target(&url("https://example.test/"), "真正的页面标题").unwrap();
        assert_eq!(target.title, "真正的页面标题");
    }

    #[test]
    fn toolbar_menu_labels_and_share_wiring_do_not_expand_ipc() {
        for (zh, en) in [
            (
                link_domain_label(true, "example.test"),
                link_domain_label(false, "example.test"),
            ),
            (
                link_more_label(true).to_string(),
                link_more_label(false).to_string(),
            ),
        ] {
            assert!(!zh.trim().is_empty() && !en.trim().is_empty());
            assert_ne!(zh, en, "工具栏文案必须中英对称：{zh}");
        }
        assert!(link_domain_label(true, "example.test").contains("example.test"));
        assert!(link_domain_label(false, "example.test").contains("example.test"));
        assert_eq!(link_domain_label(true, ""), "当前域名：—");
        assert_eq!(link_domain_label(false, ""), "Current site: —");

        let module = include_str!("external_link_window.rs");
        let prod = &module[..module.find("mod tests {").unwrap_or(module.len())];
        for anchor in [
            "LINK_TOOL_BACK_ID",
            "LINK_TOOL_FORWARD_ID",
            "LINK_TOOL_RELOAD_ID",
            "LINK_TOOL_DOMAIN_ID",
            "LINK_TOOL_SHARE_ID",
            "link_more_label",
            "link_domain_label",
            "share_page_from_window",
            "share_page_target",
            "window.navigation",
            "document.title",
            "history.length > 1",
            ".strip_prefix(\"tool-\")",
        ] {
            assert!(prod.contains(anchor), "外链工具栏/分享缺少 {anchor}");
        }
        // 分享只交给既有 06 确认流程（route_deep_link → share queue → SharePanel），
        // 宿主侧不直接发消息、也不把任意网页接进命令面。
        let share_start = prod.find("fn share_page_from_window").unwrap();
        let share_end = prod.find("pub fn build_menu").unwrap();
        let share_fn = &prod[share_start..share_end];
        assert!(share_fn.contains("route_deep_link"));
        for forbidden in ["send_group", "sendMessage", "invoke(", "__TAURI"] {
            assert!(
                !share_fn.contains(forbidden),
                "分享函数不得出现 {forbidden}"
            );
        }
        // 反例自证：把直接发送/调用 IPC 塞回分享函数，上面的扫描必须能抓到。
        assert!(format!("{share_fn}\ninvoke(\"send_group_todo\")").contains("invoke("));
    }

    /// 构造 `eval_with_callback` 的两种真实回包形态：
    /// - `direct`：JS 直接返回对象时 wry 的编码结果（一次 JSON 编码）；
    /// - `stringified`：旧脚本 `JSON.stringify(obj)` 被 wry 再编码一次的结果（二次编码）。
    fn callback_object_forms(fields: serde_json::Value) -> (String, String) {
        let direct = fields.to_string();
        let stringified = serde_json::to_string(&direct).expect("二次编码必须可构造");
        (direct, stringified)
    }

    #[test]
    fn refresh_link_chrome_accepts_direct_object_and_double_encoded_string() {
        for (back, forward) in [(true, false), (false, true), (true, true), (false, false)] {
            let payload = serde_json::json!({
                "hasNav": true,
                "back": back,
                "forward": forward,
            });
            let (direct, double_encoded) = callback_object_forms(payload);
            let expected = LinkHistoryState {
                can_back: back,
                can_forward: forward,
            };
            assert_eq!(
                parse_link_history_state(&direct),
                Some(expected),
                "直接对象回包必须被解析：{direct}"
            );
            assert_eq!(
                parse_link_history_state(&double_encoded),
                Some(expected),
                "二次编码字符串回包必须被解析（修复前这里返回 None）：{double_encoded}"
            );
        }
        // `hasNav` 缺失不影响读取 back/forward。
        let (direct, double_encoded) =
            callback_object_forms(serde_json::json!({"back": true, "forward": false}));
        let expected = LinkHistoryState {
            can_back: true,
            can_forward: false,
        };
        assert_eq!(parse_link_history_state(&direct), Some(expected));
        assert_eq!(parse_link_history_state(&double_encoded), Some(expected));
    }

    #[test]
    fn refresh_link_chrome_rejects_malformed_payloads_and_defaults_missing_fields() {
        for malformed in [
            "",
            "not json",
            "{\"back\":true",
            "null",
            "true",
            "\"true\"",
            "[1,2]",
        ] {
            assert_eq!(
                parse_link_history_state(malformed),
                None,
                "非法/非对象回包不得当成历史状态：{malformed}"
            );
        }
        // 二次编码的畸形内容同样不通过。
        for malformed in ["not json", "{\"back\":true", "[1,2]"] {
            let encoded = serde_json::to_string(malformed).unwrap();
            assert_eq!(
                parse_link_history_state(&encoded),
                None,
                "二次编码后仍非法：{encoded}"
            );
        }
        // 对象缺字段：后退缺省不可用（false），前进缺省可用（true），沿用原保守兜底。
        let (direct, double_encoded) = callback_object_forms(serde_json::json!({}));
        let expected = LinkHistoryState {
            can_back: false,
            can_forward: true,
        };
        assert_eq!(parse_link_history_state(&direct), Some(expected));
        assert_eq!(parse_link_history_state(&double_encoded), Some(expected));

        let (direct, double_encoded) = callback_object_forms(serde_json::json!({"back": true}));
        let expected = LinkHistoryState {
            can_back: true,
            can_forward: true,
        };
        assert_eq!(parse_link_history_state(&direct), Some(expected));
        assert_eq!(parse_link_history_state(&double_encoded), Some(expected));

        let (direct, double_encoded) = callback_object_forms(serde_json::json!({"forward": false}));
        let expected = LinkHistoryState {
            can_back: false,
            can_forward: false,
        };
        assert_eq!(parse_link_history_state(&direct), Some(expected));
        assert_eq!(parse_link_history_state(&double_encoded), Some(expected));

        // 字段类型不对也不能“看起来像 true”：只有真正的布尔值才算探测结果。
        let (direct, double_encoded) =
            callback_object_forms(serde_json::json!({"back": "true", "forward": 1}));
        let expected = LinkHistoryState {
            can_back: false,
            can_forward: true,
        };
        assert_eq!(parse_link_history_state(&direct), Some(expected));
        assert_eq!(parse_link_history_state(&double_encoded), Some(expected));
    }

    #[test]
    fn share_title_reads_direct_object_and_double_encoded_string() {
        for title in [
            "真正的页面标题",
            "Quarterly report",
            "A \"quoted\" title\nline 2",
            "季度 📄 报告",
        ] {
            let (direct, double_encoded) =
                callback_object_forms(serde_json::json!({ "title": title }));
            assert_eq!(
                parse_link_title(&direct),
                title,
                "直接对象回包必须读出标题：{direct}"
            );
            assert_eq!(
                parse_link_title(&double_encoded),
                title,
                "二次编码字符串回包必须读出标题（修复前这里丢标题）：{double_encoded}"
            );
        }
    }

    #[test]
    fn share_title_falls_back_to_empty_for_invalid_or_missing_fields() {
        for malformed in ["", "not json", "{\"title\":\"x\"", "null", "true", "[1,2]"] {
            assert_eq!(
                parse_link_title(malformed),
                "",
                "非法回包回退空串：{malformed}"
            );
        }
        for malformed in ["not json", "{\"title\":\"x\"", "[1,2]"] {
            let encoded = serde_json::to_string(malformed).unwrap();
            assert_eq!(
                parse_link_title(&encoded),
                "",
                "二次编码的非法回包回退空串：{encoded}"
            );
        }
        for payload in [
            serde_json::json!({}),
            serde_json::json!({"title": ""}),
            serde_json::json!({"title": 123}),
            serde_json::json!({"title": null}),
            serde_json::json!({"headline": "wrong field"}),
        ] {
            let (direct, double_encoded) = callback_object_forms(payload);
            assert_eq!(
                parse_link_title(&direct),
                "",
                "缺字段/非字符串标题回退空串：{direct}"
            );
            assert_eq!(
                parse_link_title(&double_encoded),
                "",
                "二次编码后仍回退空串：{double_encoded}"
            );
        }
        // 正常字符串标题里的 JSON 转义字符不能丢。
        let title = "Line1\nLine2\t\"quoted\" \\ slash";
        let (direct, double_encoded) = callback_object_forms(serde_json::json!({ "title": title }));
        assert_eq!(parse_link_title(&direct), title);
        assert_eq!(parse_link_title(&double_encoded), title);
    }

    #[test]
    fn link_callback_scripts_return_objects_and_copy_address_keeps_true_contract() {
        // 脚本直接返回对象，由 eval_with_callback 做唯一一次 JSON 编码；
        // 一旦有人把 JSON.stringify 加回来，就会重现二次编码缺陷。
        for script in [LINK_CHROME_SCRIPT, LINK_SHARE_TITLE_SCRIPT] {
            assert!(
                !script.contains("JSON.stringify"),
                "脚本不得自行 JSON.stringify（会被 eval_with_callback 二次编码）：{script}"
            );
        }
        assert!(LINK_CHROME_SCRIPT.contains("window.navigation"));
        assert!(LINK_CHROME_SCRIPT.contains("history.length > 1"));
        assert!(LINK_CHROME_SCRIPT.contains("return {"));
        assert!(LINK_CHROME_SCRIPT.contains("back:"));
        assert!(LINK_CHROME_SCRIPT.contains("forward:"));
        assert!(LINK_SHARE_TITLE_SCRIPT.contains("document.title"));
        assert!(LINK_SHARE_TITLE_SCRIPT.contains("title:"));
        assert!(
            LINK_SHARE_TITLE_SCRIPT.trim_start().starts_with("({"),
            "标题脚本必须用括号包住对象字面量，否则会被当成语句块"
        );

        // 复制地址保持布尔返回值契约：wry 把 `true` 编码成回调原文 `"true"`，
        // 不能被这次统一的对象解析改动带走。
        let module = include_str!("external_link_window.rs");
        let prod = &module[..module.find("mod tests {").unwrap_or(module.len())];
        let copy_start = prod.find("LINK_MENU_COPY_ADDRESS => {").unwrap();
        let copy_end = prod.find("LINK_MENU_OPEN_BROWSER => {").unwrap();
        assert!(
            copy_start < copy_end,
            "复制地址分支必须位于系统浏览器分支之前"
        );
        let copy_branch = &prod[copy_start..copy_end];
        assert!(copy_branch.contains("return ok;"));
        assert!(
            copy_branch.contains("result.trim() != \"true\""),
            "复制地址回调原文必须按布尔 \"true\" 判定成功"
        );
        assert!(
            !copy_branch.contains("parse_link_"),
            "复制地址的 \"true\" 契约不得改走对象解析"
        );
    }
}
