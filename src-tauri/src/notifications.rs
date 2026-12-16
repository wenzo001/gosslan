//! 系统通知（桌面直接用 notify-rust，移动端走 tauri-plugin-notification）。
//!
//! ## 为什么不直接用插件的 show()
//!
//! 插件的桌面实现把真正的一次 toast 放进 spawn，然后丢掉结果：
//!
//!   tauri::async_runtime::spawn(async move { let _ = notification.show(); });
//!   Ok(())
//!
//! 于是用户报“收不到通知”时，日志里连“有没有尝试发”都看不到，更别说失败原因。
//! Windows 上尤其要命：未安装的 exe、AUMID 未注册、专注助手（勿扰）都会让 toast
//! 静默失败；插件自己的平台说明也写着 “Only works for installed apps.”。
//!
//! 这里直接用同一个底层库 notify-rust（版本与插件一致），额外做三件事：
//! 1. 把错误**返回出来**（命令层能如实告诉用户，日志也会记）；
//! 2. 每次尝试都打一条 info（含标题），排障时能确认“到底调没调”；
//! 3. 后端也判一次 notify_enabled —— 好友申请/好友通过是**不经前端**的，
//!    只在命令层判开关会漏掉它们（用户关掉通知仍会被弹）。
//!
//! 平台细节与插件保持一致：
//! - Windows：只有**已安装**的包才设 AppUserModelID（target/debug|release 下不设，
//!   否则开发期会因没有对应开始菜单快捷方式而更糟）；
//! - macOS：先 set_application（dev 下用 Terminal 标识）。
//!
//! 移动端没有 notify-rust，继续走插件（通知上带 extra，供点击回调识别类型）。
//!
//! ## 点击路由（2026-09-16；2026-10 扩展到 macOS/Linux）
//!
//! 「点系统通知 → 唤起窗口并定位到会话」此前在桌面端**完全没接通**：`show()` 把
//! `notify-rust` 的 `NotificationHandle` 立刻丢掉，而那个 handle 正是点击响应的唯一通道。
//! 现在聊天消息与好友申请都走 [`show_click_if_enabled`]：把 handle 留在独立线程里等
//! `wait_for_response`，命中"点正文"就调 [`on_notification_clicked`]（唤起主窗口 +
//! 广播 `EVENT_NOTIFICATION_CLICKED`，前端据此切会话、强提醒还会继续定位到原消息）。
//! macOS 上通知的实际投递发生在 `wait_for_response` 内，且必须带一个 action 按钮
//! 等待机制才会真正挂住（见该平台实现的说明）；按钮文案由调用方经 `extra["action_label"]`
//! 给（前端按界面语言本地化；后端自发的好友申请用固定中文，与其标题同口径）。
//! 移动端不变（插件自带 actionPerformed）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tauri::Emitter;

use crate::state::AppState;

/// 「等点击」线程的在飞上限（2026-10-22 审计 R-08）。
///
/// 为什么要封顶：一条带点击路由的通知 = 一条 OS 线程，它要等用户点正文或通知被划掉才结束。
/// Windows 的 toast 会自动消失并回 `Dismissed` ⇒ 一般不留人；**macOS 的通知会留在通知中心里
/// 等人去清** —— 一条都没点过的通知就挂着一条线程。去抖（普通消息 1.5s 合并）与强提醒按
/// remind id 去重压住的是**速率**，没有任何东西压住**在飞数量** ⇒ 长会话里它是无界的。
///
/// 24 这个数是这么定的：点击路由的作用是"把主窗口带到那条会话"，用户手上压着 24 条没处理
/// 的通知时，少一次跳转不丢任何东西（通知本身照发、照留在通知中心）；而反过来不封顶，
/// 赌的是操作系统线程配额。**上限只砍等待，不砍通知。**
const MAX_CLICK_WAITERS: usize = 24;
static CLICK_WAITERS: AtomicUsize = AtomicUsize::new(0);

/// 判定：在飞 `current` 条时还能不能再占一格。单独拎出来是因为这条是**上限的全部含义**，
/// 它得有真值表 —— 写成 `fetch_update` 里的内联三元式就没人测得到它。
///
/// ⚠️ 平台条件必须与调用点（三个桌面 `show_click_impl` 分支）一致：移动端的
/// `show_click_impl` 走插件、根本没有"等点击的 OS 线程"，不限定平台会让
/// `cargo check --target aarch64-linux-android` 报 dead_code —— 而项目铁律是 0 warning。
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn slot_allows(current: usize, max: usize) -> bool {
    current < max
}

/// 占一个在飞槽位；满了返回 `None`。
/// 返回的 guard 被 drop（等待线程结束）时归还 ⇒ 提前 return、闭包 panic 都不会漏名额。
///
/// ⚠️ 用 CAS 循环而不是 `fetch_update`：后者在 2026-10 的新 stable 上已**废弃**
/// （改名为 `try_update`），CI 的 clippy `-D warnings` 当场报
/// `use of deprecated method` —— 而本机 rustc 1.98.1 还没废弃，本地全绿。
/// 也不能改写成 `try_update`：本地工具链上它还不存在，会变成反向的编译红。
/// CAS 循环两边都认，且语义与原来逐字等价（满了返回 None、成功即 +1）。
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn acquire_click_waiter() -> Option<ClickWaiterGuard> {
    let mut current = CLICK_WAITERS.load(Ordering::Relaxed);
    loop {
        if !slot_allows(current, MAX_CLICK_WAITERS) {
            return None;
        }
        match CLICK_WAITERS.compare_exchange_weak(
            current,
            current + 1,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return Some(ClickWaiterGuard),
            // 别人刚改过：拿它的现值重判一次（可能正好被占满 ⇒ 下一轮返回 None）。
            Err(actual) => current = actual,
        }
    }
}

/// 当前在飞数（只给诊断读数用，不参与任何判断）。
pub fn click_waiters_used() -> usize {
    CLICK_WAITERS.load(Ordering::Relaxed)
}

/// 槽位上限（诊断读数按它显示"n/上限"，前端不许自己抄一份 24）。
pub fn click_waiters_max() -> usize {
    MAX_CLICK_WAITERS
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
struct ClickWaiterGuard;

#[cfg(not(any(target_os = "android", target_os = "ios")))]
impl Drop for ClickWaiterGuard {
    fn drop(&mut self) {
        CLICK_WAITERS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// 通知总开关（notify_enabled，缺省开）。
///
/// 与前端 app.notifyEnabled 是同一份持久化键；这里是后端也判一次的第二道闸门。
pub fn notifications_enabled(conn: &rusqlite::Connection) -> bool {
    crate::db::get_config_bool(conn, "notify_enabled", true)
}

/// 当前平台的通知排障说明（测试通知与失败日志里带上，避免“发不出去也不知道为什么”）。
pub fn platform_hint() -> &'static str {
    #[cfg(windows)]
    {
        "Windows：系统通知只对**已安装**的应用生效 —— 请用 NSIS 安装包安装、从开始菜单启动；         便携版 / cargo dev 下不会显示。若已安装仍收不到，检查「设置 → 系统 → 通知」里          Gosslan 是否被关闭、以及是否开了「专注助手 / 勿扰」。"
    }
    #[cfg(target_os = "macos")]
    {
        "macOS：请在「系统设置 → 通知」里允许 Gosslan（开发构建归属 Terminal）。"
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        "Linux：需要桌面通知守护进程（如 dunst / GNOME 通知）。"
    }
}

/// 桌面（macOS / Windows / Linux）：组装一条通知。
///
/// 平台差异只在这里：Windows 的 AppUserModelID、macOS 的 application 标识与 action 按钮。
/// 抽出来的理由：`show` 与 `show_with_click` 必须发出**完全一样**的通知，
/// 两个入口各写一份平台分支就一定会漂移（而这里的每条分支都只在某一个平台上编译，
/// 漂移了在本地根本看不出来）。
///
/// `extra` 在 Windows/Linux 上不用（点击只有一个"点正文"信号）；macOS 用其中的
/// `action_label` 作通知按钮文案。
#[cfg(any(
    target_os = "macos",
    windows,
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
fn build(
    app: &tauri::AppHandle,
    title: &str,
    body: &str,
    sound: bool,
    extra: &HashMap<String, String>,
) -> notify_rust::Notification {
    // `extra` 目前只有 macOS 读（action 按钮文案）。这个无条件引用让参数在
    // Windows/Linux 编译下也算"被使用"，避免跨平台 unused_parameter（-D warnings 会挂）；
    // 零成本，不影响 macOS 块里的真实读取。
    let _ = &extra;
    // Windows（AppUserModelID）与 macOS（set_application）用它；Linux 的 XDG 后端不需要。
    // 无条件引用一下，避免 Linux 上 `-D warnings` 把 unused_variable 升级成编译失败
    //（2026-12-06 Linux 云电脑实测：cargo clippy -- -D warnings 卡在这里）。
    let identifier = app.config().identifier.clone();
    let _ = &identifier;
    let mut notification = notify_rust::Notification::new();
    notification.summary(title).body(body).auto_icon();

    #[cfg(windows)]
    {
        use std::path::MAIN_SEPARATOR as SEP;
        if let Ok(exe) = std::env::current_exe() {
            let curr_dir = exe
                .parent()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            // .as_str() 不能省：str::ends_with 要 Pattern，而 String 没实现它（只实现了
            // &String）—— 漏了会在 **Windows** 上编译失败，而 macOS 这条分支被 cfg 掉、
            // 本地看不出来（2026-09-14 CI 两个 Windows job 都挂在这）。
            let in_dev = curr_dir.ends_with(format!("{SEP}target{SEP}debug").as_str())
                || curr_dir.ends_with(format!("{SEP}target{SEP}release").as_str());
            if !in_dev {
                notification.app_id(&identifier);
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = notify_rust::set_application(if tauri::is_dev() {
            "com.apple.Terminal"
        } else {
            identifier.as_str()
        });
        // ⚠️ 这个按钮只在 macOS 上加，是点击捕获的**承重件**：mac-notification-sys
        // 在无 action 按钮 / wait_for_click 时按 shouldWait=false 投递，点正文的回调会被
        // 直接丢弃（PENDING 条目投递完即移除）。挂了按钮才走"同步投递 + 等交互"路径；
        // 点正文仍映射成 Default，点按钮映射 Action("open")，show_click_impl 两者都认。
        // Windows / Linux 不加：它们的正文点击本身就能回调（on_activated(None) /
        // XDG default action），加按钮会凭空给每条通知添一个外观元素，且 Action 键
        // 没有对应处理，成了死按钮。
        let label = extra
            .get("action_label")
            .map(String::as_str)
            .unwrap_or("Show");
        notification.action("open", label);
    }

    // 声音只在强提醒路径显式开启（sound=true）：走**系统通知通道**的声音，
    // 系统静音/勿扰时由系统自己决定放不放，应用不另接播放器。
    if sound {
        #[cfg(target_os = "macos")]
        {
            // 必须用完整常量：mac-notification-sys 只对这个字面值映射 Sound::Default，
            // 传 "default" 会被当成一个叫 default 的声音文件，找不到 ⇒ 静默不响。
            notification.sound_name("NSUserNotificationDefaultSoundName");
        }
        #[cfg(windows)]
        {
            // winrt-notification 的 Sound::from_str 接受 "Default"（省略 <audio> 时
            // 系统本来也会放默认声，这里显式写清）。
            notification.sound_name("Default");
        }
        #[cfg(not(any(target_os = "macos", windows)))]
        {
            notification.hint(notify_rust::Hint::SoundName(
                "message-new-instant".to_string(),
            ));
        }
    }

    notification
}

/// 桌面（macOS / Windows / Linux）：直接用 notify-rust，错误返回给调用方。
///
/// handle 在这里**立刻丢掉**，语义随平台而不同（这是刻意的，要点击回调请走
/// [`show_click_if_enabled`]）：
/// - Windows：toast 已交给系统，但**点击响应从此收不到**；
/// - macOS：`notify-rust` 的 `.show()` 只克隆出 handle，handle 的 `Drop` 以
///   **异步、无点击捕获**的方式投递（见 macos/nsusernotifications.rs 的 Drop 实现）。
#[cfg(any(
    target_os = "macos",
    windows,
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
pub fn show(app: &tauri::AppHandle, title: &str, body: &str) -> Result<(), String> {
    build(app, title, body, false, &HashMap::new())
        .show()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// 通知 + 点击回调（Windows 实现）—— **平台差异的唯一切口**，对外只有一个入口
/// [`show_click_if_enabled`]。
///
/// 为什么必须有这条路径：`notify-rust` 的 `NotificationHandle` 是点击响应的**唯一**通道 ——
/// 一丢掉就再也收不到任何响应（`build().show()` 那个写法就是"点通知没反应"的根因）。
///
/// 等待放在**独立线程**上：`wait_for_response` 会一直阻塞到"用户点了正文 / 通知被关掉"，
/// 放在命令的 async 上下文里会把这次 IPC 挂住。（Windows 的 toast 会自动消失并触发
/// `Dismissed`，所以线程不会长期滞留。）
#[cfg(windows)]
fn show_click_impl(
    app: tauri::AppHandle,
    title: &str,
    body: &str,
    extra: HashMap<String, String>,
    sound: bool,
    on_click: impl FnOnce() + Send + 'static,
) -> Result<(), String> {
    let handle = build(&app, title, body, sound, &extra)
        .show()
        .map_err(|e| e.to_string())?;
    // 槽位满了就**不挂等待线程**：通知上面已经发出去了，只是这一次点正文不会跳转。
    // 见 [`MAX_CLICK_WAITERS`]：上限砍的是等待，不是通知。
    let Some(waiter) = acquire_click_waiter() else {
        return Ok(());
    };
    std::thread::spawn(move || {
        // guard 随线程结束 drop ⇒ 归还槽位（提前 return、闭包 panic 都不会漏名额）。
        let _waiter = waiter;
        // 闭包参数必须写全类型：`wait_for_response` 收的是 `impl ResponseHandler`，
        // 编译器无法从 trait 约束反推出闭包的参数类型（E0282）。
        let _ = handle.wait_for_response(move |response: &notify_rust::NotificationResponse| {
            // 只有"点了正文"才算点击：`Closed(..)` 是超时/被划掉，不该抢用户的焦点。
            if response.is_default_action() {
                on_click();
            }
        });
    });
    Ok(())
}

/// 通知 + 点击回调（macOS 实现）。
///
/// notify-rust 的 macOS 后端（NSUserNotificationCenter 路径）里，`.show()` 只是把通知
/// 克隆进 handle（未投递），handle 被 `Drop` 时才异步投递（无点击捕获）；真正的
/// "投递 + 等交互"发生在 `wait_for_response` 内的一次同步投递，delegate 回调在主线程
/// RunLoop 上送达（Tauri 主窗口的 NSApplication RunLoop 一直在跑）。
///
/// 两个只有读了 mac-notification-sys 源码才能确定的坑（2026-10 取证）：
/// 1. 通知必须带一个 action 按钮（见 [`build`] 里的 `.action("open", …)`）。
///    `needs_response()` 只在有按钮 / wait_for_click 时为真；无按钮时按
///    shouldWait=false 投递，PENDING 条目投递完即删，**之后点正文没有任何回调**。
/// 2. 点正文 → delegate activationType=contentsClicked → notify-rust 映射成
///    `Default`；点那个按钮 → `Action("open")`（label→id 再兜底首个 id）。
///    两个都是"用户要打开"，都必须触发 on_click。
///
/// 代价（如实记录）：该线程会存活到通知被点击/自动消失；若通知长期留在通知中心，
/// 线程也会长期挂住 —— 强提醒低频且按 remind id 去重，普通消息走 1.5s 去抖合并，
/// 压住的是**速率**。**在飞数量**由 [`MAX_CLICK_WAITERS`] 封顶（审计 R-08）：满了之后
/// 通知照发，只是那一条不再挂线程等点击。
#[cfg(target_os = "macos")]
fn show_click_impl(
    app: tauri::AppHandle,
    title: &str,
    body: &str,
    extra: HashMap<String, String>,
    sound: bool,
    on_click: impl FnOnce() + Send + 'static,
) -> Result<(), String> {
    let handle = build(&app, title, body, sound, &extra)
        .show()
        .map_err(|e| e.to_string())?;
    let Some(waiter) = acquire_click_waiter() else {
        return Ok(());
    };
    std::thread::spawn(move || {
        let _waiter = waiter;
        let _ = handle.wait_for_response(move |response: &notify_rust::NotificationResponse| {
            let opened = response.is_default_action()
                || matches!(response, notify_rust::NotificationResponse::Action(k) if k == "open");
            if opened {
                on_click();
            }
        });
    });
    Ok(())
}

/// 通知 + 点击回调（Linux/BSD 实现）。
///
/// XDG 后端里 `.show()` 已经把通知经 D-Bus 发出，`wait_for_response` 只是注册信号监听，
/// 所以与 Windows 同构：先 show 拿 handle，再丢给独立线程等待。很多通知守护进程不支持
/// actions，等待会以 Closed 结束 —— 不影响通知本身。
#[cfg(any(
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
))]
fn show_click_impl(
    app: tauri::AppHandle,
    title: &str,
    body: &str,
    extra: HashMap<String, String>,
    sound: bool,
    on_click: impl FnOnce() + Send + 'static,
) -> Result<(), String> {
    let handle = build(&app, title, body, sound, &extra)
        .show()
        .map_err(|e| e.to_string())?;
    let Some(waiter) = acquire_click_waiter() else {
        return Ok(());
    };
    std::thread::spawn(move || {
        let _waiter = waiter;
        let _ = handle.wait_for_response(move |response: &notify_rust::NotificationResponse| {
            if response.is_default_action() {
                on_click();
            }
        });
    });
    Ok(())
}

/// 移动端：点击由插件自己的 `actionPerformed` 送进前端，后端不需要回调；
/// 但 `extra` 必须带上 —— Android 的点击回调靠它识别"点的是哪一类通知"。
#[cfg(not(any(
    target_os = "macos",
    windows,
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
)))]
fn show_click_impl(
    app: tauri::AppHandle,
    title: &str,
    body: &str,
    extra: HashMap<String, String>,
    sound: bool,
    on_click: impl FnOnce() + Send + 'static,
) -> Result<(), String> {
    use tauri_plugin_notification::NotificationExt;
    let _ = (on_click, sound);
    let mut builder = app.notification().builder().title(title).body(body);
    for (k, v) in &extra {
        builder = builder.extra(k, v);
    }
    builder.show().map_err(|e| e.to_string())
}

/// 移动端：没有 notify-rust，继续走 tauri-plugin-notification。
#[cfg(not(any(
    target_os = "macos",
    windows,
    target_os = "linux",
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "netbsd"
)))]
pub fn show(app: &tauri::AppHandle, title: &str, body: &str) -> Result<(), String> {
    use tauri_plugin_notification::NotificationExt;
    app.notification()
        .builder()
        .title(title)
        .body(body)
        .show()
        .map_err(|e| e.to_string())
}

fn enabled(state: &Arc<AppState>) -> bool {
    // 走 AppState 的内存缓存（审计 2.1i）：每条通知都判一次总开关，
    // 逐次抢全局 db 锁会在消息洪峰时加剧争用；未加载时读库一次回填。
    state.notify_enabled_cached()
}

/// **系统通知权限**的判定（纯函数，好写真值表）。
///
/// 与 `enabled()` 判的不是一件事：那是本应用的偏好开关，这是操作系统的许可。
/// 为什么必须查：没许可时平台 API **返回成功**（Android 13+ 的 `NotificationManager`
/// 直接不发、macOS 的 NSUserNotificationCenter 静默丢），日志里就只剩一条假的
/// 「已发送系统通知」——这正是"用户报收不到、我们什么都说不出来"的那一格（审计 B4-F3）。
///
/// `Prompt` / `PromptWithRationale` 也算"没许可"：那时不但发不出去，**还得先问用户**，
/// 而弹系统对话框只能由持有 Activity 的前端做（`useAppStore::ensureNotifyPermission`）。
fn permission_verdict(
    r: Result<tauri_plugin_notification::PermissionState, String>,
) -> Option<String> {
    use tauri_plugin_notification::PermissionState as S;
    match r {
        Ok(S::Granted) => None,
        // 带上 OS 原值：`denied`（问过被拒）与 `prompt`（从没问过）的修法不同。
        Ok(other) => Some(format!("系统通知权限未授予（{other}）")),
        Err(e) => Some(format!("查询系统通知权限失败：{e}")),
    }
}

/// 询问系统：现在允许发通知吗。桌面端是**存根**，见下面那一支。
#[cfg(any(target_os = "android", target_os = "ios"))]
fn permission_state_of(
    state: &Arc<AppState>,
) -> Result<tauri_plugin_notification::PermissionState, String> {
    use tauri_plugin_notification::NotificationExt;
    state
        .app
        .notification()
        .permission_state()
        .map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
static MACOS_PERMISSION_CACHE: std::sync::Mutex<
    Option<tauri_plugin_notification::PermissionState>,
> = std::sync::Mutex::new(None);
#[cfg(target_os = "macos")]
static MACOS_PERMISSION_REFRESH: std::sync::Mutex<Option<std::time::Instant>> =
    std::sync::Mutex::new(None);
#[cfg(target_os = "macos")]
static MACOS_PERMISSION_READY: std::sync::Condvar = std::sync::Condvar::new();
#[cfg(target_os = "macos")]
static MACOS_PERMISSION_GENERATION: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// `+[UNUserNotificationCenter currentNotificationCenter]` 只在**真正的 .app 包**里可用。
///
/// 裸二进制（`cargo test`、`target/.../release/gosslan`、E2E 直接拉起的那一份）里
/// `mainBundle.bundleURL` 是 `target/.../release/`，AppKit 拿不到 bundle proxy，
/// 这个调用会直接抛 `NSInternalInconsistencyException` ⇒ `panic = "abort"` 下整个进程
/// 在 `didFinishLaunching` 就死掉（2026-11-28 双实例 E2E 全部卡在「等 TCP 可连」现的真形）。
/// 所以调 API 前必须按可执行文件路径自证「我确实在 .app 里」。
#[cfg(target_os = "macos")]
pub(crate) fn macos_notification_center_usable(exe: &std::path::Path) -> bool {
    exe.ancestors().any(|dir| {
        dir.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    })
}

#[cfg(target_os = "macos")]
fn macos_notification_center_available() -> bool {
    macos_notification_center_usable(std::path::Path::new(
        &std::env::current_exe().unwrap_or_default(),
    ))
}

#[cfg(target_os = "macos")]
fn refresh_macos_permission_cache() {
    if !macos_notification_center_available() {
        return;
    }
    let mut last = MACOS_PERMISSION_REFRESH
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|at| at.elapsed() < std::time::Duration::from_millis(500)) {
        return;
    }
    *last = Some(std::time::Instant::now());
    drop(last);

    use block2::RcBlock;
    use objc2_user_notifications::{UNNotificationSettings, UNUserNotificationCenter};
    use std::ptr::NonNull;

    let center = UNUserNotificationCenter::currentNotificationCenter();
    let generation = MACOS_PERMISSION_GENERATION.load(std::sync::atomic::Ordering::SeqCst);
    let handler = RcBlock::new(move |settings: NonNull<UNNotificationSettings>| {
        // SAFETY: UserNotifications guarantees a non-null settings object for this callback.
        let status = unsafe { settings.as_ref() }.authorizationStatus();
        let mut cache = MACOS_PERMISSION_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if generation != MACOS_PERMISSION_GENERATION.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        *cache = Some(macos_permission_state(status));
        drop(cache);
        MACOS_PERMISSION_READY.notify_all();
    });
    center.getNotificationSettingsWithCompletionHandler(&handler);
}

pub(crate) fn warm_permission_cache() {
    #[cfg(target_os = "macos")]
    refresh_macos_permission_cache();
}

#[cfg(target_os = "macos")]
pub(crate) fn invalidate_permission_cache() {
    MACOS_PERMISSION_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    *MACOS_PERMISSION_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    *MACOS_PERMISSION_REFRESH
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = None;
    MACOS_PERMISSION_READY.notify_all();
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn invalidate_permission_cache() {}

/// macOS 权限查询走异步回调与短 TTL 缓存，通知热路径只读内存。
///
/// 不在 .app 里（裸二进制 / E2E 直接拉起的 release exe）时**退回桌面端旧口径**：
/// 不去碰会抛 ObjC 异常的 UserNotifications API，也不让热路径白等 500ms。
#[cfg(target_os = "macos")]
fn permission_state_of(
    _state: &Arc<AppState>,
) -> Result<tauri_plugin_notification::PermissionState, String> {
    if !macos_notification_center_available() {
        return Ok(tauri_plugin_notification::PermissionState::Granted);
    }
    refresh_macos_permission_cache();
    let cache = MACOS_PERMISSION_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(state) = *cache {
        return Ok(state);
    }
    drop(cache);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    let mut cache = MACOS_PERMISSION_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    while cache.is_none() {
        let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
            break;
        };
        let (next, _) = MACOS_PERMISSION_READY
            .wait_timeout(cache, remaining)
            .unwrap_or_else(|e| e.into_inner());
        cache = next;
    }
    Ok(cache.unwrap_or(tauri_plugin_notification::PermissionState::Prompt))
}

#[cfg(target_os = "macos")]
fn macos_permission_state(
    status: objc2_user_notifications::UNAuthorizationStatus,
) -> tauri_plugin_notification::PermissionState {
    use objc2_user_notifications::UNAuthorizationStatus as S;
    use tauri_plugin_notification::PermissionState;
    match status {
        S::Authorized | S::Provisional | S::Ephemeral => PermissionState::Granted,
        S::Denied => PermissionState::Denied,
        S::NotDetermined => PermissionState::Prompt,
        _ => PermissionState::Denied,
    }
}

#[cfg(all(
    not(any(target_os = "android", target_os = "ios")),
    not(target_os = "macos")
))]
fn permission_state_of(
    _state: &Arc<AppState>,
) -> Result<tauri_plugin_notification::PermissionState, String> {
    Ok(tauri_plugin_notification::PermissionState::Granted)
}

/// 没权限时返回原因（桌面恒为 `None`，因为存根恒给 `Granted`）。
pub(crate) fn permission_blocked(state: &Arc<AppState>) -> Option<String> {
    permission_verdict(permission_state_of(state))
}

/// 日志里的稳定码（只进日志：用户报「收不到通知」时要能 grep 到原因）。
///
/// 为什么不放进 `logging.rs` 那张 `FAIL_CODE_*` 表：那张表是**上屏载荷**的码表，
/// 跨层判据（`src/utils/fileFailReason.test.ts`）要求表里每个码都有界面读者；
/// 这一对从来没进过任何载荷 —— 放进那张表等于造两个假字段。
const CODE_PERMISSION_DENIED: &str = "NOTIFY_PERMISSION_DENIED";
const CODE_SEND_FAILED: &str = "NOTIFY_SEND_FAILED";

/// 权限闸：没权限就不发，并留一条**带码**的日志（发了也是白发，还会把日志写假）。
/// 返回 `true` 表示可以继续发。
fn permission_gate(state: &Arc<AppState>) -> bool {
    let Some(why) = permission_blocked(state) else {
        return true;
    };
    state.logger.warn(
        "notify",
        format!(
            "code={CODE_PERMISSION_DENIED} 跳过系统通知：{why}（{}）",
            platform_hint()
        ),
    );
    false
}

fn log_result(state: &Arc<AppState>, title: &str, r: Result<(), String>) -> Result<bool, String> {
    match r {
        Ok(()) => {
            state
                .logger
                .info("notify", format!("已发送系统通知：{title}"));
            Ok(true)
        }
        Err(e) => {
            state.logger.warn(
                "notify",
                format!(
                    "code={CODE_SEND_FAILED} 系统通知发送失败：{e}（{}）",
                    platform_hint()
                ),
            );
            Err(e)
        }
    }
}

/// 尊重总开关的通知（前端消息通知走这里）。
///
/// 返回 Ok(false) 表示“跳过”（用户关了通知 / 系统没给权限，后者带码落日志）；
/// Ok(true) 表示已提交给系统。
pub fn show_if_enabled(state: &Arc<AppState>, title: &str, body: &str) -> Result<bool, String> {
    if !enabled(state) {
        return Ok(false);
    }
    if !permission_gate(state) {
        return Ok(false);
    }
    log_result(state, title, show(&state.app, title, body))
}

/// 尊重总开关 + **可点击**的通知：聊天消息与好友申请都走这里。
///
/// `extra` 在移动端由插件带进通知（Android 的 `actionPerformed` 靠它识别类型）；
/// macOS 桌面端读其中的 `action_label` 作通知按钮文案（点击捕获的承重件，见
/// [`show_click_impl`]）；Windows/Linux 不读它。
/// `sound` 仅强提醒传 true（系统通知声音），普通消息与好友申请传 false。
///
/// 返回 Ok(false) 表示“跳过”（用户关了通知 / 系统没给权限，后者带码落日志）；
/// Ok(true) 表示已提交给系统。
pub fn show_click_if_enabled(
    state: &Arc<AppState>,
    title: &str,
    body: &str,
    extra: HashMap<String, String>,
    sound: bool,
    on_click: impl FnOnce() + Send + 'static,
) -> Result<bool, String> {
    if !enabled(state) {
        return Ok(false);
    }
    if !permission_gate(state) {
        return Ok(false);
    }
    log_result(
        state,
        title,
        show_click_impl(state.app.clone(), title, body, extra, sound, on_click),
    )
}

/// 「用户点了系统通知」的事件名：主窗口收到后把对应会话（或「新的朋友」）拉到前台。
pub const EVENT_NOTIFICATION_CLICKED: &str = "notification-clicked";

/// 事件载荷 —— **与移动端插件通知的 `extra` 同形**（`type` / `conv_id` / `msg_id`），
/// 于是前端两条路径（桌面事件 / 移动端 `actionPerformed`）能共用同一个路由函数。
#[derive(Clone, serde::Serialize)]
pub struct NotificationClick {
    /// `"chat"` = 聊天消息（带 `conv_id`）；`"friend_request"` = 好友申请。
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conv_id: Option<String>,
    /// 强提醒通知：被提醒的**原消息** msg_id（点击后定位到它，不只是打开会话）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub msg_id: Option<String>,
    /// 群任务责任事件：点击后落到这条任务（`todo_update` 是静默消息，按 msg_id 定位找不到）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub todo_id: Option<String>,
}

/// 通知被点击之后要做的事：**唤起主窗口** + 告诉前端"点的是哪一条"。
///
/// 顺序是先唤起、后发事件：窗口此时可能正藏在托盘里（点 × 只隐藏不退出），
/// 前端收到事件要立刻切会话 —— 窗口还没出来就切会在浮出时看到一次跳变。
pub fn on_notification_clicked(
    app: &tauri::AppHandle,
    kind: &'static str,
    conv_id: Option<String>,
    msg_id: Option<String>,
    todo_id: Option<String>,
) {
    let click = NotificationClick {
        kind,
        conv_id,
        msg_id,
        todo_id,
    };
    // 托盘是桌面概念（`mod tray` 本身是 `#[cfg(desktop)]`）；移动端的系统通知自带
    // "点开就回到前台"的行为，不需要也无法从后端唤起窗口。
    #[cfg(desktop)]
    {
        // 关窗回收主窗口后，这里会重建窗口；新建的 WebView 还没注册监听 ⇒ 若立刻 emit
        // 会丢（窗口出来了却没跳到那条会话）。暂存给前端就绪后补执行。
        if crate::tray::show_main_window(app) {
            crate::pending_ui::queue_notification_click(click);
            return;
        }
    }
    let _ = app.emit(EVENT_NOTIFICATION_CLICKED, click);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);")
            .unwrap();
        conn
    }

    /// 审计 R-08：等待点击的线程必须有在飞上限，且名额必须还得回来。
    /// 上限的含义全在 `slot_allows` 那一格里 ⇒ 先给它真值表，再验占满/归还/可复用。
    #[test]
    fn click_waiter_slots_are_capped_and_released() {
        // 判据先于机制：上限的含义就是这条谓词。
        assert!(slot_allows(0, MAX_CLICK_WAITERS));
        assert!(slot_allows(MAX_CLICK_WAITERS - 1, MAX_CLICK_WAITERS));
        assert!(!slot_allows(MAX_CLICK_WAITERS, MAX_CLICK_WAITERS));
        assert!(!slot_allows(MAX_CLICK_WAITERS + 9, MAX_CLICK_WAITERS));
        // 0 上限 = 一格都不给（防"常数被误改成 0 后静默关掉点击路由"）
        assert!(!slot_allows(0, 0));

        let before = click_waiters_used();
        let mut held: Vec<ClickWaiterGuard> = Vec::new();
        while let Some(g) = acquire_click_waiter() {
            held.push(g);
        }
        assert_eq!(
            held.len(),
            MAX_CLICK_WAITERS - before,
            "占到的格数必须正好补满到上限，不能多也不能少"
        );
        assert_eq!(click_waiters_used(), MAX_CLICK_WAITERS);
        // 满了就是满了：再来一次必须拿不到（这条就是"无界"与"有界"的分界）
        assert!(acquire_click_waiter().is_none());
        drop(held);
        assert_eq!(
            click_waiters_used(),
            before,
            "guard 全部 drop 后必须回到原值 —— 还得回来才叫上限，不叫一次性配额"
        );
        // 归还之后必须还能再占（否则等于把上限写成了"进程一共只发这么多条"）
        assert!(acquire_click_waiter().is_some());
    }

    /// 接线判据：三处 `show_click_impl`（Win / macOS / Linux-BSD）各自都必须先占槽再挂线程。
    /// 只钉"逻辑对"不钉"接上了"的话，删掉某平台那一格的占槽会让那条链静默回到无界。
    ///
    /// ⚠️ needle 一律用 `format!` 拼：这个判据读的是**自己所在的这份源文件**，
    /// 字面量原样写在这里会被自己数进去（本仓踩过同一族坑）。
    #[test]
    fn every_click_waiter_thread_takes_a_slot_first() {
        let src = include_str!("notifications.rs");
        // 只数测试册**之前**的生产码：这几条 needle 在下面的用例里还会各出现一次，
        // 连着测试册一起数就会把自己算进去（本仓踩过同一族坑）。
        let prod = src
            .split_once("\n#[cfg(test)]")
            .map(|(head, _)| head)
            .unwrap_or(src);
        let spawn_needle = concat!("std::thread::", "spawn", "(");
        let acquire_needle = concat!("= ", "acquire_click_waiter", "()");
        let guard_needle = concat!("let _waiter = ", "waiter", ";");
        assert_eq!(
            prod.matches(spawn_needle).count(),
            3,
            "等点击的线程只有三处（Win/macOS/Linux），多出来说明有人绕过了上限"
        );
        assert_eq!(prod.matches(acquire_needle).count(), 3);
        assert_eq!(
            prod.matches(guard_needle).count(),
            3,
            "guard 必须被 move 进线程（线程结束才归还）；只占不还＝一次性配额"
        );
    }

    #[test]
    fn notify_enabled_defaults_on_and_uses_the_same_key_as_the_frontend() {
        let conn = mem();
        assert!(
            notifications_enabled(&conn),
            "缺省必须是开（与前端 notifyEnabled 一致）"
        );
        crate::db::set_setting(&conn, "notify_enabled", "0").unwrap();
        assert!(!notifications_enabled(&conn), "显式关掉必须生效");
        crate::db::set_setting(&conn, "notify_enabled", "1").unwrap();
        assert!(notifications_enabled(&conn));
    }

    /// **Windows-only 分支的编译错误必须在本地就能拦住**（2026-09-14 真实事故：
    /// `ends_with(format!(...))` 漏了 `.as_str()` —— `String` 没实现 `Pattern`，
    /// 于是两个 Windows CI job 全挂，而 macOS 上这段被 `#[cfg(windows)]` 掉、死活看不出来）。
    ///
    /// 这里做源码级断言：每个 `ends_with(format!(` 都必须以 `.as_str())` 收尾。
    #[test]
    fn windows_only_branch_is_source_checkable_for_pattern_bounds() {
        let src = include_str!("notifications.rs");
        // 只看生产代码：测试模块自己的断言消息里也会出现这个模式，扫进去会自我误伤。
        let code = src.split("#[cfg(test)]").next().unwrap_or(src);
        let mut checked = 0usize;
        for (i, line) in code.lines().enumerate() {
            let code = line.trim_start();
            // 跳过注释行：文档与说明里会原样提到该模式，不能把它们当代码
            // （本项目踩过这种“护栏被自己的说明误伤”的假阳性）。
            if code.starts_with("//") {
                continue;
            }
            if line.contains("ends_with(format!(") {
                checked += 1;
                assert!(
                    line.contains(".as_str())"),
                    "第 {} 行 ends_with(format!(...)) 少 .as_str() ⇒ Windows 编译失败（String 未实现 Pattern）：{}",
                    i + 1,
                    line.trim()
                );
            }
        }
        assert!(
            checked >= 2,
            "预期至少两处 ends_with(format!(（Windows dev 路径判定）"
        );
    }

    #[test]
    fn platform_hint_is_never_empty() {
        assert!(!platform_hint().trim().is_empty());
        #[cfg(windows)]
        assert!(
            platform_hint().contains("已安装"),
            "Windows 的排障说明必须点出“只对已安装应用生效”"
        );
    }

    /// 权限判定的真值表（审计 B4-F3）。四格全钉：**只有** `Granted` 放行。
    /// `Prompt` 也算没许可 —— 那时系统根本不投递，还得先去问用户。
    #[test]
    fn permission_verdict_only_lets_granted_through() {
        use tauri_plugin_notification::PermissionState as S;
        assert!(
            permission_verdict(Ok(S::Granted)).is_none(),
            "已授权不该被挡（挡住了等于通知永久失效）"
        );
        for state in [S::Denied, S::Prompt, S::PromptWithRationale] {
            let why = permission_verdict(Ok(state))
                .unwrap_or_else(|| panic!("{state} 必须被挡：这时平台会「成功」地什么都不发"));
            assert!(why.contains("未授予"), "原因要能直接进日志：{why}");
            assert!(
                why.contains(&state.to_string()),
                "原因里要带 OS 原值 —— `denied`（问过被拒）与 `prompt`（没问过）修法不同：{why}"
            );
        }
        let why = permission_verdict(Err("jni 断了".into())).expect("查询失败也必须被挡");
        assert!(
            why.contains("jni 断了") && why.contains("查询"),
            "查询失败要原样带出原因，否则又变成「不知道为什么」：{why}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_authorization_status_maps_to_real_permission_gate() {
        use objc2_user_notifications::UNAuthorizationStatus as S;
        use tauri_plugin_notification::PermissionState as P;
        assert_eq!(macos_permission_state(S::Authorized), P::Granted);
        assert_eq!(macos_permission_state(S::Provisional), P::Granted);
        assert_eq!(macos_permission_state(S::Ephemeral), P::Granted);
        assert_eq!(macos_permission_state(S::Denied), P::Denied);
        assert_eq!(macos_permission_state(S::NotDetermined), P::Prompt);
        let src = include_str!("notifications.rs");
        let prod = src
            .split_once("\n#[cfg(test)]")
            .map(|(head, _)| head)
            .unwrap_or(src);
        assert!(
            prod.contains("wait_timeout(cache, remaining)"),
            "冷缓存必须等已发起的异步查询，不能把 None 当 Prompt 丢通知"
        );
        assert!(
            prod.contains("MACOS_PERMISSION_READY.notify_all()"),
            "回调必须唤醒冷缓存等待者"
        );
        let network = include_str!("commands/network.rs");
        assert!(
            network.contains("crate::notifications::invalidate_permission_cache()"),
            "从系统设置返回时必须让权限缓存失效"
        );
    }

    /// 接线判据：两个入口在**发之前**都得过权限闸，闸自己的日志必须有稳定码。
    /// 只钉纯函数的真值表还不够 —— 把入口里那两行闸删掉，真值表照样全绿而功能退回原样。
    #[test]
    fn every_notification_entry_point_checks_os_permission_before_sending() {
        let src = include_str!("notifications.rs");
        // 只读测试册之前的生产码：这批 needle 在下面的断言里也各出现一次。
        let prod = src
            .split_once("\n#[cfg(test)]")
            .map(|(head, _)| head)
            .unwrap_or(src);
        let flat: String = prod.split_whitespace().collect();

        fn body_of<'a>(flat: &'a str, name: &str) -> &'a str {
            let start = flat
                .find(name)
                .unwrap_or_else(|| panic!("`{name}` 不见了 ⇒ 本判据要跟着改名"));
            let open = start + flat[start..].find('{').expect("函数没有函数体");
            let mut depth = 0usize;
            for (i, c) in flat[open..].char_indices() {
                match c {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            return &flat[open..open + i + 1];
                        }
                    }
                    _ => {}
                }
            }
            panic!("`{name}` 的花括号没闭合")
        }

        let mut checked = 0usize;
        for name in ["pubfnshow_if_enabled(", "pubfnshow_click_if_enabled("] {
            let body = body_of(&flat, name);
            let gate = body.find("permission_gate(state)").unwrap_or_else(|| {
                panic!("`{name}` 没过权限闸 ⇒ 没授权时日志仍会写「已发送系统通知」（审计 B4-F3）")
            });
            let send = body
                .find("log_result(")
                .unwrap_or_else(|| panic!("`{name}` 里找不到发送那一句"));
            assert!(gate < send, "`{name}` 必须先判权限，再发");
            checked += 1;
        }
        assert_eq!(checked, 2, "两个入口都要钉到（少一个就是漏一整条路径）");

        assert!(
            body_of(&flat, "fnpermission_gate(").contains("CODE_PERMISSION_DENIED"),
            "权限闸的日志没带码 ⇒ 「用户报收不到」时日志里仍然查不出原因"
        );
        assert!(
            body_of(&flat, "fnlog_result(").contains("CODE_SEND_FAILED"),
            "发送失败的日志没带码 ⇒ 这一格又只剩一句散文"
        );
        // 权限判定必须是「问状态 → 出判决」这一条：两个平台各写一套就会长成两套语义。
        assert!(
            body_of(&flat, "pub(crate)fnpermission_blocked(")
                .contains("permission_verdict(permission_state_of(state))"),
            "permission_blocked 必须由 permission_state_of + permission_verdict 组成"
        );
        // macOS 必须真查系统授权；其它桌面平台保留插件的恒 Granted 语义。
        assert!(flat.contains("UNUserNotificationCenter"));
        assert!(flat.contains("getNotificationSettingsWithCompletionHandler"));
        #[cfg(target_os = "macos")]
        {
            assert!(
                flat.contains("MACOS_PERMISSION_CACHE"),
                "macOS 权限必须走缓存，不能每条通知同步等系统回调"
            );
            assert!(
                !prod.contains("recv_timeout"),
                "通知热路径不得阻塞等待权限回调"
            );
            assert!(
                flat.contains("pub(crate)fnwarm_permission_cache("),
                "启动时必须预热权限缓存"
            );
        }
        assert!(flat.contains("S::Denied=>PermissionState::Denied"));
        assert!(flat.contains("S::NotDetermined=>PermissionState::Prompt"));
        assert!(flat.contains("Ok(tauri_plugin_notification::PermissionState::Granted)"));

        // 设置页的「发送测试通知」也要自己查：它是唯一能让用户**当场**看到原因的地方。
        let cmd = include_str!("commands/network.rs");
        assert!(
            cmd.contains("permission_blocked(&s)"),
            "send_test_notification 没查权限 ⇒ 没授权时它仍会回「已发送」"
        );
    }

    /// 裸二进制（cargo test / E2E 直接拉起的 release exe）里 `currentNotificationCenter`
    /// 会抛 `NSInternalInconsistencyException: bundleProxyForCurrentProcess is nil`，
    /// `panic = "abort"` 下进程在 `didFinishLaunching` 就死 —— 2026-11-28 双实例 E2E
    /// 25 步全卡在「等 TCP 可连」就是这一条。判据只认路径形状，不依赖真机。
    #[cfg(target_os = "macos")]
    #[test]
    fn un_user_notifications_api_requires_a_real_app_bundle() {
        use std::path::Path;
        assert!(macos_notification_center_usable(Path::new(
            "/tmp/Gosslan.app/Contents/MacOS/gosslan"
        )));
        assert!(macos_notification_center_usable(Path::new(
            "/Volumes/Gosslan/Gosslan 7.6.0.app/Contents/MacOS/gosslan"
        )));
        assert!(!macos_notification_center_usable(Path::new(
            "/repo/src-tauri/target/aarch64-apple-darwin/release/gosslan"
        )));
        assert!(!macos_notification_center_usable(Path::new(
            "/repo/src-tauri/target/debug/deps/gosslan-1234"
        )));
        // 反例自证：路径里没有 .app 那一段就必须判不可用（写成恒真这条立刻红）
        assert!(!macos_notification_center_usable(Path::new(
            "/tmp/notanapplication/gosslan"
        )));
    }

    /// 接线：调 UN API 之前必须先过 bundle 闸（预热与热路径两处都要），
    /// 否则「有单元测试、启动仍然崩」这一格没有任何机器凭据。
    #[cfg(target_os = "macos")]
    #[test]
    fn bundle_gate_is_wired_before_every_notification_center_call() {
        let src = include_str!("notifications.rs");
        let prod = &src[..src.find("#[cfg(test)]").unwrap_or(src.len())];

        let refresh_start = prod
            .find("fn refresh_macos_permission_cache()")
            .expect("缺 macOS 权限刷新函数");
        let refresh =
            &prod[refresh_start..refresh_start + prod[refresh_start..].find("\n}").unwrap()];
        let gate = refresh
            .find("macos_notification_center_available()")
            .expect("刷新入口没先过 bundle 闸");
        let center = refresh
            .find("UNUserNotificationCenter::currentNotificationCenter()")
            .expect("缺 UNUserNotificationCenter 调用");
        assert!(gate < center, "bundle 闸必须在调 UN API 之前早退");

        let gates: Vec<usize> = prod
            .match_indices("if !macos_notification_center_available()")
            .map(|(i, _)| i)
            .collect();
        assert!(
            gates.len() >= 2,
            "预热与通知热路径两处都必须各自过闸（现读 {} 处）",
            gates.len()
        );
        let hot = &prod[gates[1]..gates[1] + 400];
        let granted = hot
            .find("PermissionState::Granted")
            .expect("闸后必须退回旧的恒 Granted 口径");
        let refresh_call = hot
            .find("refresh_macos_permission_cache()")
            .expect("热路径没走缓存查询");
        assert!(
            granted < refresh_call,
            "不在 .app 里必须直接返回，不能白等 500ms 缓存"
        );
    }
}
