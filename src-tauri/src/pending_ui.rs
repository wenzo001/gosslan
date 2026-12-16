//! 关窗回收主窗口（整棵 WebView2 进程树）期间，**发往前端的 UI 意图**的暂存队列。
//!
//! ## 为什么需要它
//! 关窗进托盘后主窗口被销毁，WebView 进程树退出（省掉 renderer/GPU/browser 几百 MB）。
//! 之后用户点托盘、点系统通知、或 macOS 原生菜单唤回窗口时，窗口是**新建**的：
//! 前端要重新加载、重新挂载，在它注册好 `listen(...)` 之前发出去的 Tauri 事件会丢。
//! 真机上这表现为「点通知把窗口叫出来了，但没跳到那条会话」「点托盘没跳到未读」。
//!
//! 所以：**本次唤起触发重建主窗口**时，不直接 emit，而是把意图暂存在这里；
//! 前端启动就绪（`useChatStore.init` 末尾）后调 [`take_pending_ui_intents`] 一次性取走并补执行。
//! 窗口本来就在（隐藏态）时不走这里，事件照旧实时送达 —— 不改变既有行为。

use std::sync::Mutex;

use serde::Serialize;

/// 一条待补执行的意图。`appActions` 的值与前端 `APP_ACTION`（`src/utils/appActions.ts`）一致。
#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingUiIntents {
    pub notification_clicks: Vec<crate::notifications::NotificationClick>,
    pub tray_open_unread: bool,
    pub app_actions: Vec<String>,
}

#[derive(Default)]
struct Pending {
    notification_clicks: Vec<crate::notifications::NotificationClick>,
    tray_open_unread: bool,
    app_actions: Vec<String>,
}

static PENDING: Mutex<Pending> = Mutex::new(Pending {
    notification_clicks: Vec::new(),
    tray_open_unread: false,
    app_actions: Vec::new(),
});

/// 暂存一条「点了系统通知」。多次点击只留最后一条（与实时事件"先到先切"最终只落最新一条一致，
/// 且避免重建期间连点把队列撑大）。
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn queue_notification_click(click: crate::notifications::NotificationClick) {
    let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    p.notification_clicks.clear();
    p.notification_clicks.push(click);
}

/// 暂存「点了托盘图标 ⇒ 跳第一条未读」。布尔幂等。
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn queue_tray_open_unread() {
    let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    p.tray_open_unread = true;
}

/// 暂存一条原生菜单动作（仅 macOS，值为前端 `APP_ACTION` 的动作名）。
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn queue_app_action(action: &str) {
    let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if !p.app_actions.iter().any(|a| a == action) {
        p.app_actions.push(action.to_string());
    }
}

/// 取走并清空暂存队列。前端主窗口就绪后经命令层调用一次。
pub fn take() -> PendingUiIntents {
    let mut p = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    PendingUiIntents {
        notification_clicks: std::mem::take(&mut p.notification_clicks),
        tray_open_unread: std::mem::take(&mut p.tray_open_unread),
        app_actions: std::mem::take(&mut p.app_actions),
    }
}
