//! Gosslan 应用入口（库目标，供 Tauri 加载）。

// ⚠️ 注意：不要在这里加 crate-level 的 clippy lint（`#![warn(...)]`）。
// CI 的 clippy 用 `-D warnings`，会把所有 warn 升级成 error，
// 而 transport.rs / state.rs / lib.rs::run() 等**未重构的旧代码**里
// 已经存在 25+ 个 `too_many_lines` / `cognitive_complexity` 命中，
// 一启用就秒挂。
//
// 膨胀守卫放在**已经物理拆分的模块**里（commands.rs / db.rs / 子模块），
// 那些文件已控制在 700 行以内，不会误伤。

/// 安卓应用内升级：安装包检查/安装的 JNI 桥（PackageInstaller）。
#[cfg(target_os = "android")]
mod android_apk_install;
/// Android 后台连接的前台服务桥（局域网通道开着时守住 UDP/TCP/Gossip 的 socket，见 ADR-0022）。
/// 非 Android 目标编译的是三个空实现（这样调用点一处 `#[cfg]` 都不用写），
/// 所以这里**不加** cfg —— 与下面的 `android_open` 有意不同。
mod android_background;
/// Android 的「打开文件」JNI 桥（FileProvider：私有目录文件必须以 content:// 交出去）。
#[cfg(target_os = "android")]
mod android_open;
/// 安卓应用内升级的纯逻辑（清单解析、版本比较、sha256）；主机上可单测。
///
/// 只在 Android 构建或测试目标里编译：桌面正式包不需要它，留着会触发
/// `clippy -D warnings` 的 dead_code（`pub` 在私有模块里同样算未使用）。
#[cfg(any(target_os = "android", test))]
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
mod android_update_core;
mod backup_scope;
mod commands;
/// 内容传输**逻辑层**（统一生命周期 + 状态机 + 重试策略）；见 content/mod.rs 的分层说明。
pub mod content;
/// 公开给 `examples/e2e_peer.rs` 协议级 E2E 测试对端复用（线格式与密码学原语）。
pub mod crypto;
mod db;
mod db_hold;
mod device;
/// 外部应用设备认证协议核心（RP 来源/事务校验 + RP 专属密钥 JWS 签名），见该文件注释。
mod device_auth;
/// 用户可导出的脱敏诊断包（`logs/` 里那三份文件 → 纯文本），见该文件模块注释。
mod diagnostics;
pub mod discovery;
/// E2EE v2 群状态模型：纯协议类型与域分离签名/校验（尚未接线网络、数据库或 UI）。
pub mod e2ee_v2;
/// 跨 FFI 的错误码（INV-P16 窄口）：与前端 `utils/errors.ts` 的 CODE_RULES 双向对账。
pub mod error_codes;
/// 启动时只读采集**系统级**异常窗口（Windows 事件日志 / macOS 崩溃报告），写独立有界文件。
mod event_log;
/// 聊天记录导出（纯文字单文件）：磁盘满 / 换机时的自救手段。
pub mod export;
/// 桌面外链窗的导航/分享桥策略与 IPC 拒绝闸；移动端不编译、不接线。
#[cfg(desktop)]
mod external_link_window;
mod file_relay;
/// 前台/失焦节奏的防抖状态机（见该文件注释：抖动不许驱动扫描节奏）。
mod focus_rhythm;
mod gossip_engine;
/// 系统分享目标（从别的应用分享到本机）的**落地区协议**：文件格式 + 校验 + 限额。
/// 平台侧的写入端（Share Extension / MSIX share target）不在本仓，见该文件注释。
mod incoming_share;
/// JNI 方法登记宏（Android 的两条桥共用，见该文件注释）。
#[cfg(target_os = "android")]
mod jni_method;
/// 非 db 锁的具名持锁观测与等待关系（卡住时能读出现在「谁握着、谁在等」）。
mod lock_watch;
mod logging;
/// macOS App Sandbox 的安全作用域书签（共享目录重启后不失访，见该文件注释）。
#[cfg(target_os = "macos")]
mod macos_bookmark;
#[cfg(target_os = "macos")]
mod macos_heic;
/// macOS 窗口外观：运行时加 squircle 圆角 + 关掉与圆角不兼容的系统阴影。
/// 见 macos_window.rs 注释（与自绘标题栏的取舍）。
#[cfg(target_os = "macos")]
mod macos_window;
/// 进程内存 / 系统提交量 / GDI·USER 句柄 / 帧读聚合的**现场读数**。
/// 接线三处：`state.rs` 的 `RUNTIME_SNAPSHOT`、`watchdog.rs` 的 HANG 现场、下面那个分配失败钩子。
mod mem_diag;
mod mem_shed;
/// macOS 原生菜单栏（自绘标题栏 + `decorations: false` 导致系统菜单栏缺失，需补回）。
/// 只在 macOS 建：Windows / Linux 用自绘标题栏，加系统菜单条会顶在标题栏之上破坏布局。
#[cfg(target_os = "macos")]
mod menu;
pub mod mesh;
mod network;
mod nickname;
mod notifications;
/// 打开本地文件的平台实现：macOS 用 NSWorkspace（沙盒下 /usr/bin/open 被拦）、
/// Android 用 FileProvider + ACTION_VIEW（opener 只发 file:// 会被系统拒绝）、
/// Windows/Linux 走 opener。
mod open_path;
/// panic 现场的最小栈快照（32 帧地址 + exe 基址 + pid/tid/线程名）。
/// 正式包继续 strip，符号由 CI 归档的 PDB 离线解析。
mod panic_stack;
/// 关窗回收主窗口（WebView2 进程树）期间暂存的 UI 意图，前端就绪后补执行。
mod pending_ui;
/// 电源 / 锁屏探针（桌面）：给运行档位提供判据，见该模块头与 [`runtime_profile`]。
#[cfg(desktop)]
mod power;
mod private_fs;
/// 电源档位采样任务的启动面（跨平台签名统一，供 `worker_supervisor` 名单引用）。
///
/// 移动端**不起**这个任务：Android/iOS 自己会冻结后台进程，再压一层只会被系统判定为
/// 异常并杀掉。这里返回一个**永不完成**的 future（而不是立刻返回）—— 否则看门狗会认为
/// 这个 worker 秒退，每 10s 拉起一次、5 次后记 error。
#[cfg(desktop)]
pub(crate) use power::spawn_power_profile;
#[cfg(not(desktop))]
pub(crate) fn spawn_power_profile(
    _state: &std::sync::Arc<state::AppState>,
) -> tauri::async_runtime::JoinHandle<()> {
    tauri::async_runtime::spawn(std::future::pending::<()>())
}
pub mod protocol;
mod restart;
/// RP 绑定密钥导出/恢复的协议核心（格式 + Argon2id + 冲突判定），见该文件注释。
/// RP 绑定私钥的平台密钥库存放（Windows DPAPI / Android Keystore；macOS 暂缓）。
/// 跨平台纯逻辑 + 平台后端各占一个子模块，见该文件头。
mod rp_key_store;
/// 运行档位（插电 / 电池 / 锁屏 三级节奏）与统一节拍器，见该文件头。
mod runtime_profile;
/// 外部分享到会话的协议核心（入口解析 + 内存排队；**不发送消息**），见该文件注释。
/// ⚠️ 与 `commands/share.rs`（P2P 共享目录/共享请求）不是一件事。
///
/// 移动端允许 dead_code：深链接收目前只在桌面接线（`tauri_plugin_deep_link` 的注册与
/// `on_open_url` 都在桌面 cfg 里），所以「谁来把一条链接变成待处理分享」这一段在移动端
/// 没有调用点；而 `share_get_pending` / `share_dismiss` 两条命令是跨平台的（`SharePrompt`
/// 仍被用到）。这不是死代码，是**下一阶段接移动端插件回调**的入口，理由写在
/// `docs/external-integration-guide.md` 的验收状态表里。
#[cfg_attr(not(desktop), allow(dead_code))]
mod share;
mod signals;
mod startup_error;
mod state;
mod storage;
mod transport;
#[cfg(desktop)]
mod tray;
mod user_backup;
mod user_dirs;
mod watchdog;
/// Windows 桌面快捷方式一次性对账（5.16.95 回归：`Gosslan.lnk` + `小院儿.lnk` 两份都在）。
/// 纯解析/判据在 macOS 上也跑单测；真正碰桌面目录的入口只在 Windows 编译。
#[cfg(any(target_os = "windows", test))]
mod win_shortcut;
/// 窗口外壳的系统级对齐：Windows 用 DWM 圆角（Win10 自动降级成直角）。
/// 与 `macos_window` 对称 —— 那一边补的是 AppKit 的圆角/阴影，这一边补 DWM 的。
mod window_chrome;
mod worker_supervisor;

use tauri::Manager;

/// App commands are dispatched through one extra desktop guard. Keeping the
/// command list in a macro avoids a second registry and leaves mobile dispatch
/// byte-for-byte on the original Tauri handler path.
#[cfg(desktop)]
macro_rules! app_invoke_handler {
    ($($command:path),* $(,)?) => {
        crate::external_link_window::deny_link_window_ipc(tauri::generate_handler![
            $($command),*
        ])
    };
}

#[cfg(not(desktop))]
macro_rules! app_invoke_handler {
    ($($command:path),* $(,)?) => {
        tauri::generate_handler![$($command),*]
    };
}

/// 运行时会创建的全部窗口标签。
///
/// **为什么要有这份清单**：Tauri 的 capability 是按**窗口标签**匹配的（见 tauri 源码
/// `webview::mod.rs` 里 `resolve_access(cmd, window.label(), webview.label(), origin)`）。
/// 运行期新建的窗口如果没有被任何 capability 覆盖，它的 `plugin:*` 与 `core:*` 调用会被
/// ACL 直接拒绝 —— 而本项目没有 app ACL manifest（`src-tauri/permissions/` 不存在），
/// 本地来源的**自定义命令不受 ACL 校验**，所以窗口看起来"基本能用"，
/// 只有选目录（dialog）、开链接（opener）、订阅事件（core:event）这些静默失败，很难发现。
/// 曾经的真实缺陷：capability 只写了 `["main"]`，于是设置窗口里"选择共享目录"必然失败。
///
/// 因此：**新建窗口时必须把标签加进这里**，`capability_covers_every_window_label` 测试
/// 会拿它去核对 `capabilities/default.json`（改错就红）。
pub const WINDOW_MAIN: &str = "main";
/// 独立的「设置」窗口（`open_settings_window`）。
pub const WINDOW_SETTINGS: &str = "settings";
/// 独立的「运行日志」窗口（`open_log_window`）。
pub const WINDOW_LOGS: &str = "logs";
/// 独立的「群任务」窗口（`open_group_todos_window`）。
///
/// label **固定** ⇒ 全局只有一扇，看的是哪个群由后端那份"当前上下文"决定
/// （[`crate::state::AppState::task_window_group`]），切换群就是换内容 ——
/// 固定 label 才能"创建一次、之后秒开"（用户 2026-09-24："创建完先放着，用的时候
/// 瞬间激活"）；每群一扇的动态 label 在启动时根本不知道该建哪一扇。代价是任务栏里
/// 不再能分清"这是哪个群的窗口"。
pub const WINDOW_TASKS: &str = "tasks";
/// 独立的「图片预览」窗口（`open_image_preview`，用户 2026-09-24 #40 / 2026-11-06）。
///
/// label 固定 ⇒ **全局只有一个**：从会话 / 任务 / 收藏点开的图都替换这一个窗口的内容，
/// 而不是叠出第二、第三扇看图窗（用户 2026-11-06："窗实例只有一个"）。
pub const WINDOW_PREVIEW: &str = "preview";
/// 独立的「外部链接」窗口（`open_link_window`）。**刻意不进 [`WINDOW_LABELS`]、也不进
/// capabilities**：它加载的是**远端页面**，不给它任何 capability 才能保证远端内容
/// 调不动本应用的任何命令（`link_window_is_not_capability_covered` 测试锁死这一点）。
pub const WINDOW_LINK: &str = "link";
/// 主窗口在 `tray::MAIN_WINDOW_LABEL` 也有一份（那里是 `#[cfg(desktop)]`），
/// 测试里断言两者一致，避免漂移。
pub const WINDOW_LABELS: &[&str] = &[
    WINDOW_MAIN,
    WINDOW_SETTINGS,
    WINDOW_LOGS,
    WINDOW_PREVIEW,
    WINDOW_TASKS,
];

/// 窗口静态底色（= `src/style.css` 的 `--gosslan-app-bg`：浅 `#f1f2f6` / 深 `#141517`）。
///
/// 主窗冷启动（`focus_window`）与四扇辅助窗的 builder（`aux_window_background`）共用这一份，
/// 窗口露出第一帧 / 圆角外才不会与 body 差一档。此前三处各写一份旧值（`#edf1f6` / `#0b1220`），
/// 改 token 后两边对不上。守卫：`src/utils/titleBarIcons.test.ts` 与 `--gosslan-app-bg` 对账。
pub const WINDOW_BG_LIGHT: tauri::window::Color = tauri::window::Color(241, 242, 246, 255);
pub const WINDOW_BG_DARK: tauri::window::Color = tauri::window::Color(20, 21, 23, 255);

/// **允许被最大化**的窗口标签白名单。
///
/// ## 为什么需要它（用户 2026-10-12 实测：macOS 绿灯与标题栏双击"点了没反应"）
///
/// 曾用 `WebviewWindow::is_maximizable()` 作判据，看着正是标准 API，实则**在 macOS 上恒 false**：
/// 我们的窗口全是 `decorations:false`，tao 建出的 styleMask 里**没有 `Titled` 位**
/// （`tao-0.35.3/platform_impl/macos/window.rs:216-222`），而 AppKit 的 zoom button
/// 只在 Titled 窗上存在 ⇒ `is_maximizable()` 读不到 button 就返回 false
/// （同文件 L1105-1115，`set_maximizable` 也因此静默失效，见 L826-834）。
/// 独立探针实测：borderless 窗 `is_maximizable()`=false，但直接 `set_maximized(true)`
/// 照样铺满可见区、`set_maximized(false)` 照样还原 —— **能力一直在，只是判据说谎**。
/// 完整推导见 `commands/window.rs::window_toggle_maximize` 的注释。
///
/// 受影响的只有 `WINDOW_MAIN` 与 `WINDOW_PREVIEW`：`logs.rs` 里设置/日志/群任务三扇辅助窗仍在
/// builder 上显式写了 `.maximizable(false)`（小窗口不给放大），那才是"不能最大化"的可信来源。
/// 预览窗 2026-11-09 起允许最大化（用户实测「标题栏双击不变大小」，要求与主界面一致）。
/// 本清单与那些 builder 由 `window_maximizable_matches_builder` 测试交叉核对
/// （改一边忘另一边会红）。
///
/// ⚠️ 只在桌面有意义；移动端没有窗口概念，`window_toggle_maximize` 走另一个桩。
#[cfg(desktop)]
pub const MAXIMIZABLE_WINDOWS: &[&str] = &[WINDOW_MAIN, WINDOW_PREVIEW, WINDOW_TASKS];

/// 安装 panic hook：把 panic（位置 + 消息）写进应用日志文件，并打到 stderr。
///
/// 为什么必须装（用户 2026-09-12 安卓实测「点进去 3 秒闪退，拿不到任何日志」）：
/// 默认的 panic 输出在安卓上**看不到**（stdout/stderr 不进文件、Release 也没人读），
/// 而 `[profile.release] panic = "abort"` 时进程直接消失 ⇒ 用户和我都无从下手。
/// 现在 panic 会以 `channel="panic"` 落进「运行日志」页，adbd 下也能从 logcat 捞到。
/// ⚠️ 这个 hook 必须在**任何可能 panic 的代码之前**装好（`run()` 的第一行）。
/// 启动路标：此刻 logger 可能还没就绪，所以只打 logcat（`log -t gosslan`）——
/// 用户「打开就闪退」时，这一步能告诉我们崩在 init 之前还是之后。
fn state_mark(target: &str, message: &str) {
    #[cfg(target_os = "android")]
    {
        use std::process::{Command, Stdio};
        let line = format!("[info] [{target}] {message}");
        let _ = Command::new("log")
            .args(["-t", "gosslan", &line])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (target, message);
    }
}

/// 分配失败也要在进程消失前留一行。
///
/// 为什么这条不是"顺手加的保险"：`[profile.release] panic = "abort"` 下，分配失败走的是
/// `handle_alloc_error` → abort，**根本不经过 panic 钩子**，而它产生的 Windows 异常码
/// 与 panic 完全一样（`0xc0000409`，都是 `__fastfail`）⇒ 不留痕就永远分不开这两种死法。
/// 2026-10-16 那台机器上恰好两种都有登记，所以这一格不是假想需求。
///
/// 只做"记一笔再把 null 原样交回去"，**不改任何分配行为**：调用方照旧走它自己的
/// `handle_alloc_error`。写入本身要申请内存 ⇒ [`logging::crash_note`] 里带再入闸。
struct NotingAlloc;

unsafe impl std::alloc::GlobalAlloc for NotingAlloc {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        let p = std::alloc::System.alloc(layout);
        if p.is_null() {
            note_alloc_failure(
                crate::logging::ALLOC_FAIL_ALLOC,
                layout.size(),
                layout.align(),
            );
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        std::alloc::System.dealloc(ptr, layout)
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        let p = std::alloc::System.realloc(ptr, layout, new_size);
        if p.is_null() {
            note_alloc_failure(crate::logging::ALLOC_FAIL_REALLOC, new_size, layout.align());
        }
        p
    }
    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        let p = std::alloc::System.alloc_zeroed(layout);
        if p.is_null() {
            note_alloc_failure(
                crate::logging::ALLOC_FAIL_ZEROED,
                layout.size(),
                layout.align(),
            );
        }
        p
    }
}

#[global_allocator]
static GLOBAL_ALLOC: NotingAlloc = NotingAlloc;

#[inline]
fn note_alloc_failure(what: &str, size: usize, align: usize) {
    // ★ 只有"要 318 KB 都拿不到"这句话，定不死**是谁吃的**内存 —— 2026-10-21 那次就是这样
    //   查不动的。所以把当时的读数一起写出去。**这一整条路径不许堆分配**：
    //   `sample_cheap()` 只走主进程/系统/句柄池（不建 HashMap/Vec），文本写进固定栈缓冲，
    //   时间戳也不 `format!`。否则提交量见底时，诊断代码自己先二次 abort。
    //   采样本身失败时退回上一次缓存，并把它"多少秒前"一起写出来 —— 旧值不能被当成
    //   "崩的那一刻"。写行仍走 `crash_note` 那份再入闸（`logging.rs` 的 `NOTE_IN_PROGRESS`）。
    use std::fmt::Write as _;
    let fresh = crate::mem_diag::sample_cheap();
    let mut buf = [0u8; 2048];
    let mut out = crate::logging::FixedBuf::new(&mut buf);
    let _ = write!(out, "{what}失败：请求 {size} 字节（对齐 {align}）");
    let _ = out.write_char(' ');
    if fresh.has_any() {
        let _ = fresh.write_line(&mut out);
    } else {
        let _ = crate::mem_diag::write_cached(&mut out);
    }
    let _ = write!(out, " ⇒ 分配器即将 abort（不是 panic，钩子不会跑）");
    crate::logging::crash_note(out.as_str());
    // 这一次的死因也顺手刷进缓存，供下一轮启动的横幅/诊断包对照。
    crate::mem_diag::remember(&fresh);
}

/// 构造安卓升级会话（Android 目标有真实字段；其它目标是单元结构体）。
#[cfg(target_os = "android")]
fn android_updater_session() -> commands::AndroidUpdaterSession {
    commands::AndroidUpdaterSession::default()
}

/// 见上面的 Android 版本。
#[cfg(not(target_os = "android"))]
fn android_updater_session() -> commands::AndroidUpdaterSession {
    commands::AndroidUpdaterSession
}

/// 最早把崩溃现场路径绑好的插件。
///
/// ⚠️ **注册顺序就是它的功能**：必须排在所有插件最前面，尤其是单实例守卫之前 ——
/// 插件 setup 按注册顺序跑（锁定版 tauri 2.11.5 `app.rs:2440` 的 `initialize_plugins`），
/// 而守卫一旦判定"已有另一份在跑"就直接 `std::process::exit(0)`，那时我们的 logger 还不存在。
/// 绑好之后立刻写一条"启动尝试"：**文件里只有启动尝试、没有后面的路标** ⇒ 进程在极早期就消失了
/// （被守卫顶掉 / 崩在初始化之前），这本身就是需要的读数，而不是"机制没生效"。
fn crash_bootstrap_plugin<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("crash-bootstrap")
        .setup(|app, _api| {
            use tauri::Manager as _;
            match app.path().app_data_dir() {
                Ok(dir) => {
                    // 全部删除的 manifest 必须在 DB/WebView 之前读取；失败关闭，绝不带半清数据启动。
                    if let Err(e) = crate::commands::preflight(&dir) {
                        crate::logging::crash_note(&format!("code=RESET_RESUME_FAILED err={e}"));
                        std::process::exit(2);
                    }
                    let instance = crate::state::instance_id();
                    let stem = if instance > 0 {
                        format!("gosslan-{instance}")
                    } else {
                        "gosslan".to_string()
                    };
                    // ⚠️ 必须走 `crash_file_in`（= `<app_data>/logs/<stem>-crash.log`）：
                    // 这个插件的 setup 跑在 `Logger::new` 之前，过去在这里用
                    // `crash_file_for(&app_data, …)` 少了一层 `logs/`，而 `bind_crash_file`
                    // 是先到先得的 OnceLock ⇒ Logger 那次权威绑定被静默丢弃，独立通道
                    // 从此一直写错文件（用户/诊断包/下一轮判定读的都是 logs/ 那份）。
                    // 2026-10-20 用隔离 HOME 实跑定位。详细说明见 `logging::EARLY_CRASH_FILE`。
                    crate::logging::bind_early_crash_file(&crate::logging::crash_file_in(
                        &dir, &stem,
                    ));
                    // 日志盘同时坏掉时换卷/换权限上下文再留一次；路径在 bootstrap 绑定，
                    // 分配失败钩子里不再拼 PathBuf。
                    crate::logging::bind_fallback_crash_file(
                        &std::env::temp_dir().join(format!("{stem}-crash-fallback.log")),
                    );
                    // ★ 带上 pid：这一行是"本轮"还是"上一轮死在 logger 之前"的唯一归属凭据。
                    // `logging::last_run_slice` 靠它把全新安装从"上次异常退出"里分出来（审计 A5），
                    // 所以格式里那个 `pid=` 是判据的一部分，不许改名字、也不许只写在这里不写别处。
                    crate::logging::crash_note(&format!(
                        "启动尝试：进程已起，logger 尚未建立（bootstrap 已绑定现场路径） pid={}",
                        std::process::id()
                    ));
                }
                Err(e) => {
                    eprintln!("[gosslan] bootstrap 拿不到 app_data_dir，崩溃现场无法落盘：{e}")
                }
            }
            Ok(())
        })
        .build()
}

/// 窗口状态文件名（`tauri-plugin-window-state` 落在同一份 app data 目录里）。
///
/// 默认名 `.window-state.json` 在多开时是**共享**的：第二个实例一保存就把第一个实例的
/// 几何盖掉（审计 A7 立案的那格 —— 同目录被 `--instance` 用来错开 DB/日志，窗口状态
/// 却从来没错开）。`instance == 0` 取的是**插件自己那个常量**，不是手抄的字面量 ⇒
/// 单实例用户（绝大多数）旧版本落盘的那一份照原样读，改名这件事不可能悄悄发生；
/// 带序号的名字只对新开的实例档出现。
#[cfg(desktop)] // 插件 crate 在 android/ios 上是空 crate（`#![cfg(not(any(android, ios)))]`）⇒
                // 引用它的 `DEFAULT_FILENAME` 只在桌面成立；调用点本来也在 `#[cfg(desktop)]` 块里。
fn window_state_filename(instance: u32) -> String {
    if instance == 0 {
        tauri_plugin_window_state::DEFAULT_FILENAME.to_string()
    } else {
        format!(".window-state-i{instance}.json")
    }
}

fn install_panic_hook(app: Option<tauri::AppHandle>) {
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "(未知位置)".to_string());
        let payload = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "(无消息)".to_string());
        let mut text = format!("panic @ {location}：{payload}");
        crate::panic_stack::append_context(&mut text);
        // ① 文件日志（应用内「运行日志」页能看到）——
        //    通过 AppHandle 取 `Arc<AppState>` 的 logger，避免给 Logger 加 Clone
        let mut recorded = false;
        if let Some(handle) = &app {
            use tauri::Manager as _;
            if let Some(st) = handle.try_state::<std::sync::Arc<crate::state::AppState>>() {
                // 返回 false = 崩溃块真的没写下去（现场文件打不开/盘满）⇒ 下面的独立
                // 通道必须接管。过去这里无条件置 recorded=true，两条通道都不写。
                recorded = st.logger.error_wrote("panic", text.clone());
            }
        }
        // ② **还没有 logger 也必须留痕**（启动早期、数据库迁移中途 panic —— 就是"打开就闪退、
        //    盘上一个字没有"那种）。走不依赖 state 的独立通道；这条臂就是那三个丢掉的现场。
        if !recorded {
            crate::logging::crash_note(&text);
        }
        // ② stderr：android logcat / 终端都能捞到（`adb logcat | grep -i panic`）
        eprintln!("[gosslan]{text}");
    }));
}

/// 「这第二次启动该不该真的起一个新进程」的判定（纯函数、可单测）。
///
/// 只有**开发与测试的多开出口**算该：双实例 E2E harness 起实例时带
/// `GOSSLAN_INSTANCE=<n>`（见 `scripts/e2e/core.mjs`），并常配 `GOSSLAN_AUTOSTART=1` 选绑定地址。
/// 那一层是本仓唯一能证跨进程行为的路线，守卫不许把它一起关掉。
///
/// 真用户环境里第二个进程 = 第二扇主窗 + 第二个托盘图标 + 第二份 mesh 身份，
/// 同一条好友申请会被两个进程各弹一次通知（用户 2026-10-14：「同时启动了两个程序，这有问题」）。
#[cfg(all(desktop, any(target_os = "macos", windows, target_os = "linux")))]
pub(crate) fn allow_second_instance_launch(
    instance_env: Option<&str>,
    autostart_env: Option<&str>,
) -> bool {
    instance_env.is_some() || autostart_env == Some("1")
}

/// 启动成功后要做的那一整段（`AppState::init` 拿到 state 之后）。
///
/// 为什么从 setup 里抽出来（审计 A2）：错误窗口里的「重试」在**同一次进程内**恢复时，
/// 必须跑**完全一样**的收尾 —— 托盘、菜单、看门狗、常驻 worker、好友申请恢复、局域网自动
/// 联网、缺账补作业，一样都不能少。留在 setup 里就只有首启那一条路能跑到；抽成函数后
/// 两个调用点共用同一份。两份调用点住在**不同文件**：本文件里是"1 处定义 + 1 处 setup 调用"
/// （判据分文件数，不合并成一个总数），另一处在 `startup_error` 的重试命令里（那头按
/// `crate::finish_boot(&inner, state);` 单独钉）—— 少任何一头就红。
///
/// ⚠️ 参数是 `&AppHandle` 而不是 `&mut App`：重试那一条是在命令里、从别的线程回主线程调的，
/// 那里没有 `App`。段内所有窗口/托盘/菜单动作都在 `run_on_main_thread` 里跑完之后才发生。
fn finish_boot(app: &tauri::AppHandle, state: std::sync::Arc<state::AppState>) {
    // 这条启动留痕是 E2E 的 `BOOT_LINE`（`scripts/e2e-logtail.mjs`）与 A5「上次收尾判定」
    // （`logging.rs` 的 `seed_previous_run`）共同读的那一行 ⇒ 从 setup 搬进来后，
    // 「重试成功」那一趟也会照写一条。
    state
        .logger
        .info("boot", "AppState::init 完成（设置/目录/局域网就绪）");
    // 拿到 AppHandle 之后**重装** panic hook：这次的 hook 会把 panic 同时写进
    // 「运行日志」页（安卓上这是唯一能拿到的诊断路径，见 `install_panic_hook`）。
    install_panic_hook(Some(app.clone()));
    // ---- 测试钩子（默认完全不执行）----
    // 用来验证"hook 已装、但 `state` 还没 `manage`"这个窗口里的 panic 真的能落进
    // 现场文件（`app.try_state::<Arc<AppState>>()` 此刻是 None ⇒ 走 crash_note）。
    // 只有环境变量精确等于 "1" 才触发；这是**唯一**能在真实 release 二进制里
    // 复现 setup 期 panic 的办法（单测跑不到 setup）。
    if std::env::var("GOSSLAN_TEST_PANIC_AFTER_HOOK").as_deref() == Ok("1") {
        panic!("GOSSLAN_TEST_PANIC_AFTER_HOOK 注入：setup 期早期 panic（仅用于验证留痕通道）");
    }
    // 常驻 worker 统一交给看门狗拉起并判活（审计 R-05）：
    // 这五个全是 `loop { … }` 的无限任务，此前句柄在此处被丢弃 —— 一旦某个循环
    // 提前结束，`outbox` 清扫器死掉意味着 `sending` 行再也没有终态出口（"永远发送中"），
    // 而界面完全正常。名单只有一份（`worker_supervisor::RESIDENT_WORKERS`），
    // 不要在这里再直接 `spawn_*`，否则同一个 worker 会跑两份。
    worker_supervisor::start(&state, worker_supervisor::RESIDENT_WORKERS);
    app.manage(state.clone());
    // 旧版本把收藏副本与接收目录硬链接共享过：在界面读取收藏之前先把这些副本换成
    // 独立 inode。失败只留日志，不阻断启动；已独立的路径幂等跳过。
    let favorite_repair = state.clone();
    drop(tauri::async_runtime::spawn_blocking(move || {
        crate::commands::repair_shared_favorite_copies(&favorite_repair);
        crate::commands::resume_file_reclaim(&favorite_repair);
    }));
    // #34：跨重启的更新意图（可用版本 + 是否发起过下载）在这里灌回全局更新状态。
    // 必须在 `manage(state)` 之后：恢复要读 settings 表，也要拿得到 UpdaterSession。
    // 只灌状态、不发网络请求 ⇒ 离线启动时「重新下载」那一行依然在；
    // 自动检查负责重新查清单。移动端没有应用内更新器，不接这一段。
    #[cfg(desktop)]
    commands::restore_update_intent(app, state.as_ref());
    // 待处理的好友申请从库里回到内存（审计 A4）。放在 `manage` 之后、联网那一块之前：
    // 库已经打开、而补发还没开始 ⇒ 对端每 30s 的那一份重发会被
    // `pending_requests` 认成"这条我早就握着了"⇒ 只刷新列表、不再弹通知。
    // 这一句刻意只填表（不 emit、不通知）；界面启动时自己会拉一次 `get_pending_requests`。
    crate::network::transport::restore_pending_requests(&state);
    // 出站状态同一时机恢复：等待对方同意的申请、待补发的同意回执、未确认的撤回。
    // 同样是只填表不弹通知；界面启动后走 `get_outgoing_friend_requests`。
    crate::network::transport::restore_pending_outbound(&state);
    // 安装器路标：上一轮安装器（PREINSTALL）留下的 version / installdir，配上文件 mtime
    // 就是「安装器在 T 时刻跑过、目标版本是多少」。文件不存在是正常情况（不是安装器装的），
    // 只有读失败/内容坏才留 warning —— 三种结果都具名，不静默。
    if let Ok(app_data) = app.path().app_data_dir() {
        crate::logging::report_installer_marker(&state.logger, &app_data);
    }
    // 桌面快捷方式一次性对账（Windows）：只有「旧名 + 新名两份都存在，且目标都等于当前
    // exe」时才删旧名那份。同一版本只尝试一次（先记标记再扫盘），失败不会反复扫。
    #[cfg(target_os = "windows")]
    crate::win_shortcut::reconcile_once(app, &state);
    // 卡死看门狗：主线程探针 + 渲染心跳。**接线点只有这一处**（判据钉调用点计数）。
    watchdog::start(app.clone(), state.clone());
    // 低内存分级减负 + 救命内存预留 + 三档崩前自重启。与看门狗同一处接线；
    // 反复进 `finish_boot`（错误页重试）不会起第二份。
    mem_shed::start(app.clone(), state.clone());
    // 系统托盘：关闭主窗口 = 驻留托盘并回收主窗口 WebView，退出需走托盘菜单
    // ⚠️ 三条语句必须一起包进 `#[cfg(desktop)]` 块：属性只作用于**紧跟其后的那一条**，
    //    拆开写会让 `tray::setup(...)` 掉出 cfg ⇒ 移动端编不过（E0433，真踩过）。
    #[cfg(desktop)]
    {
        state.logger.info("boot", "开始 tray::setup");
        tray::setup(app);
        state.logger.info("boot", "tray::setup 完成");
    }
    // 主窗的系统圆角（Windows 走 DWM；macOS 上是 no-op，那边的圆角由 AppKit 给）。
    // 失败只记一条日志：Win10 / 组策略禁用时按直角降级，不影响启动与窗口可用性。
    #[cfg(desktop)]
    if let Some(win) = app.get_webview_window(tray::MAIN_WINDOW_LABEL) {
        if let Err(e) = window_chrome::apply(&win) {
            state
                .logger
                .warn("window", format!("系统圆角不可用（按直角降级）: {e}"));
        }
    }
    // macOS 菜单栏：⌘Q / ⌘, / ⌘W / ⌘M 与标准「编辑」项。
    // 属"锦上添花"——初始化失败**不阻断启动**（与托盘不同：托盘失败会改行为，
    // 菜单失败只是没有菜单，快捷键还有前端兜底）。
    #[cfg(target_os = "macos")]
    {
        // 初始语言取持久化的**显式**偏好（"跟随系统"交给前端推到 `set_ui_language`，
        // 避免后端再实现一份系统语言检测 —— 见 menu.rs 顶部注释）。
        let persisted = {
            let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
            db::get_setting(&conn, "language")
        };
        let lang = menu::initial_lang(persisted.as_deref());
        if let Err(e) = menu::setup(app, lang) {
            state
                .logger
                .warn("menu", format!("菜单栏初始化失败（不影响启动）：{e}"));
        }
    }
    // macOS：`decorations: false` 使 tao 以 `Borderless`（不含 `Closable` 位）样式
    // 掩码创建 NSWindow，AppKit 据此把「关闭窗口」菜单项（Cmd+W / performClose:）
    // 判为不可用，导致 Cmd+W 无效。窗口创建后补回 `Closable` 位，恢复系统原生
    // Cmd+W（仍无标题栏/关闭按钮，因未加 `Titled` 位）；关闭动作照旧走
    // CloseRequested → 托盘隐藏路径，与点击自定义标题栏「×」行为一致。
    #[cfg(all(desktop, target_os = "macos"))]
    if let Some(win) = app.get_webview_window(tray::MAIN_WINDOW_LABEL) {
        if let Err(e) = win.set_closable(true) {
            state
                .logger
                .warn("window", format!("恢复 macOS Cmd+W 关闭能力失败: {e}"));
        }
        // macOS 原生窗口键 + 系统阴影（用户 2026-10-23）：补 Titled + FullSizeContentView，
        // 标题栏透明、标题隐藏 ⇒ 三颗红绿灯由 AppKit 画；titled 的阴影是圆角，可以打开
        // （旧代码因为 borderless 的矩形阴影只能 setHasShadow(false)，于是整窗没有阴影）。
        // 圆角本身仍在 WebView 加载完成后由前端调 `apply_macos_window_shape` 设置
        // （wry 在窗口显示时才用 parent_view 替换 contentView，setup 阶段设圆角会丢）。
        macos_window::use_native_titlebar(&win);
    }
    // 窗口以 `visible: false` 创建（见 tauri.conf.json），由前端在挂载完成后调用
    // `focus_window` 显示——目的是让窗口露出来的第一帧就是 index.html 的内联骨架，
    // 消除暗色主题下"整屏浅色一闪"（窗口静态 backgroundColor 只能是浅色或深色之一）。
    //
    // 兜底：前端若因初始化异常没能调用，必须仍然把窗口显示出来。否则用户面对的是
    // 「应用启动了、却没有窗口」——比闪一下白严重得多，且无法自行恢复。
    // 只在"确定处于隐藏态"时才强制显示，避免 4 秒后抢走用户当前焦点。
    #[cfg(desktop)]
    {
        let handle = app.clone();
        let st_timeout = state.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            if let Some(win) = handle.get_webview_window(tray::MAIN_WINDOW_LABEL) {
                if matches!(win.is_visible(), Ok(false)) {
                    st_timeout
                        .logger
                        .warn("window", "前端未在超时内显示窗口，兜底显示");
                    let _ = win.show();
                    let _ = win.set_focus();
                }
            }
        });
    }
    // 局域网默认开启：首次安装（以及尚未写入该键的旧版本升级）启动即自动联网；
    // 用户在设置页关闭后持久化为关闭，重启不再联网。「恢复默认」清除该键 ⇒ 回到默认开启。
    // GOSSLAN_AUTOSTART=1 的职责**只剩绑定地址**（以 0.0.0.0 起，headless 多实例互测用，
    // examples/e2e_peer.rs 依赖此行为），它**不再**决定"开不开"（2026-09-27 改掉，见下）。
    // ⚠️ 旧写法是 `if forced || enabled` ⇒ 库里显式写着"关"也会被这个 env 覆盖成"开"。
    //    2026-09-26 那条"关掉局域网发现还能被别人学到"的产品结论就是这么来的——
    //    预置明明写的是关，跑起来的却是开（复跑与改口见 roadmap §12.7「#76 的实测证据是脚手架造的」）。
    //    现在"关"就是关：要联网的轮次由 harness **显式预置 lan_enabled**（e2e-multi-instance.mjs 的
    //    L-A 预置里那条 `lan_enabled='true'`），而不是由环境变量替用户表态。
    // ⚠️ 不在 cfg(desktop) 里：移动端同样需要读 lan_enabled 设置并自动启动 ——
    // 用户在设置里打开后、杀掉 App 再进来，LAN 应该恢复上次的状态。
    {
        let st = state.clone();
        tauri::async_runtime::spawn(async move {
            let forced = std::env::var("GOSSLAN_AUTOSTART").ok().as_deref() == Some("1");
            // 键缺失（首次安装 / 旧版本升级）→ 持久化为 true，之后每次启动
            // 读到明确的 "1" 而非依赖 unwrap_or(true) 的隐式默认。
            //
            // ⚠️ 失败后要**继续试**（2026-10-15 全链路审计：旧写法试一次就放弃，
            // 而"auto 模式这一刻找不到可用网卡"与"发现套接字 bind/组播失败"都会在
            // 几十秒内自己变好 —— 开机自启跑在 DHCP 之前正是这个形状）。旧形状下
            // 本进程此后既没监听也没 announce，唯一出路是重启应用。
            // 间隔与停止条件都是 `network` 里的纯函数（有单测）。
            let mut attempt = 0u32;
            loop {
                // 每一轮都重读这个键：用户在设置里关掉 ⇒ 立刻收手，不得替他联网
                // （上面 2026-09-27 那段历史讲的是同一条规矩）。
                let enabled = {
                    let dbc = st.db.lock().unwrap_or_else(|e| e.into_inner());
                    crate::db::get_lan_enabled(&dbc)
                };
                // 已经起来就不再插手（也包括用户或 harness 在重试窗口里自己打开的那次）。
                let running = st
                    .network
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_some();
                if !network::should_keep_retrying_lan_autostart(running, enabled) {
                    break;
                }
                let started = if forced {
                    network::start(st.clone(), "0.0.0.0".to_string()).await
                } else {
                    network::start_from_prefs(st.clone()).await
                };
                match started {
                    Ok(()) => {
                        if attempt > 0 {
                            // 恢复要留痕：没有这一行，"重试链后来自己通了"在日志里是看不见的
                            st.logger.info(
                                "lan",
                                format!("局域网通道在第 {} 次重试后开启成功", attempt),
                            );
                        }
                        break;
                    }
                    Err(e) => {
                        attempt += 1;
                        let delay = network::lan_autostart_delay(attempt);
                        // 前 3 次与此后每 10 次各记一条：永久没有局域网的机器不该
                        // 被这条重试链刷成每 30 秒一条 error。
                        if attempt <= 3 || attempt % 10 == 0 {
                            st.logger.error(
                                        "lan",
                                        format!(
                                            "自动开启局域网通道失败（第 {attempt} 次）: {e} —— {} 秒后自行重试，无需重启应用",
                                            delay.as_secs()
                                        ),
                                    );
                        }
                        tokio::time::sleep(delay).await;
                    }
                }
            }
        });
    }
    // LAN 关闭但中继开启 ⇒ 启动"仅中继 + 控制面"运行时（不监听 LAN、不做 UDP 发现）。
    // 这段独立于 LAN 自动启动循环：关 LAN 不再等于把公网中转一起关掉。
    {
        let st = state.clone();
        tauri::async_runtime::spawn(async move {
            crate::network::sync_relay_runtime(&st).await;
        });
    }
    // db 持锁观测：**这里不再自己读一份**（10-22 审计 R-06）。
    // `take_summary()` 是"消费即清零"的读法，而下面 `spawn_db_hold_reporter` 也在读同一份摘要，
    // 两个读者互相把对方的窗口清空 ⇒ 慢持锁事件被算进"谁先到谁报"的那一行里，
    // 计数被吞、60s 窗口被切成两段、日志级别随谁先 tick 而变。
    // 唯一生产读者是 `state::AppState::spawn_db_hold_reporter`（下面第 426 行那一处启动点，
    // warn 级、带阈值、空窗口不产行）；跨文件数总量的那条判据在 `db_hold.rs`。
    // 定期清扫过期的 .part 断点前缀（审计 §7 风险 2）：首轮延后 30 秒，之后每小时一次。
    // 身份、恢复与备份安全扫描不在这条延迟链上，仍按各自启动时序执行。
    spawn_part_sweeper(&state);
    {
        let st = state.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let groups = {
                let dbc = st.db.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(e) = crate::db::sweep_pending_group_recalls(&dbc, crate::db::now_ms()) {
                    st.logger
                        .warn("chat", format!("code=RECALL_REPLAY_SWEEP_FAILED err={e}"));
                    return;
                }
                crate::db::list_pending_recall_groups(&dbc, crate::db::now_ms())
            };
            match groups {
                Ok(groups) => {
                    for conv_id in groups {
                        if let Some(group_id) = conv_id.strip_prefix("group:") {
                            crate::network::transport::replay_pending_recalls_for_group(
                                &st, group_id,
                            )
                            .await;
                        }
                    }
                }
                Err(e) => {
                    st.logger.warn(
                        "chat",
                        format!("code=RECALL_REPLAY_STARTUP_READ_FAILED err={e}"),
                    );
                }
            }
        });
    }
    // 通知机器人的取件轮询（2026-11-16）：外部系统发一条 ⇒ 本机**自动**收到。
    // 只在应用运行时（进程内任务 ⇒ 退出即停）；只拉启用中的机器人。
    // ⚠️ 刻意**不**进受监督名单：它死了的代价只是「通知不再自动进来」，
    //    用户仍可手动「立即取件」，且没有任何数据会坏 ⇒ 重启它没有意义。
    commands::spawn_bot_poller(&state);
    // 群文件台账一次性补账（2026-10-16 方案 A，见
    // `docs/notes/group-file-ledger-backfill-2026-10-16.md`）：治的是"文件在盘上、消息行也写着
    // 路径，但收尾那三张台账一张都没落库"的那一格 —— 那一格让这台**不算种子**，别人再也拉不到
    // 这份内容，而对账扫描器的谓词捞不到"行根本没写成"，所以它没有兜底。
    //
    // ⚠️ 刻意**不是** DB 迁移：补账唯一的判据是整文件 SHA-256，而群文件能到 GB 级；迁移跑在
    // 启动路径上，等于把 INV-P34 那一族已经修过十一家的根因（打开应用就卡）亲手装回起点。
    // 形态因此是"启动后一次性的后台作业 + settings 一个开关"，整趟跑完才写开关 ⇒ 中途崩下次重启重来，
    // 而每一条写都幂等。
    {
        let st = state.clone();
        tauri::async_runtime::spawn(async move {
            // 晚一点再动：首屏、局域网自启、`.part` 清扫都排在同一段，
            // 一次后台补账不该跟它们抢盘（这条链上没有用户在等的东西）。
            tokio::time::sleep(std::time::Duration::from_secs(20)).await;
            let already = {
                let dbc = st.db.lock().unwrap_or_else(|e| e.into_inner());
                crate::db::get_config_bool(
                    &dbc,
                    crate::network::file::GFILE_LEDGER_BACKFILL_DONE_KEY,
                    false,
                )
            };
            if already {
                return;
            }
            let stats = crate::network::file::run_group_ledger_backfill(&st).await;
            st.logger.info(
                "file",
                format!(
                    "群文件台账补账跑完：候选 {}、补上 {}、跳过 {}、对不回身份的卡片 {}、收口 {}",
                    stats.gaps,
                    stats.repaired,
                    stats.skipped,
                    stats.orphan,
                    if stats.incomplete { "否" } else { "是" }
                ),
            );
            if stats.incomplete {
                // **没收口就不写标记**（2026-10-16 评审抓出来的 P1）：作业里两条提前返回
                // （扫描失败 / 任务被中断）与任一条事务写失败都算没收口。旧形状下标记照写 ⇒
                // 一次 SQLITE_BUSY 就把这台**永久**钉成"不再补账"，而那本来只是一次临时故障；
                // 比"不补"更糟的是"把不补变成不可恢复的决定"。
                st.logger.error(
                            "file",
                            "群文件台账补账：这一趟没收口 ⇒ 完成标记**不写**，下次启动会再来一遍（每一条写都是幂等的）",
                        );
                return;
            }
            let marked = {
                let dbc = st.db.lock().unwrap_or_else(|e| e.into_inner());
                crate::db::set_setting(
                    &dbc,
                    crate::network::file::GFILE_LEDGER_BACKFILL_DONE_KEY,
                    "1",
                )
            };
            if let Err(e) = marked {
                // 开关写不上 ⇒ 下次启动会再跑一遍（写本身幂等）。这不算故障，但必须看得见。
                st.logger.error(
                    "file",
                    format!("群文件台账补账：完成标记写失败，下次启动会重跑一遍 —— {e}"),
                );
            }
        });
    }
    // 群历史同步的清扫任务（负责人 2026-10-16 需求）：入群那一刻常常没有人在线，
    // 只靠那一次喊话，"自动同步"就变成看运气。这一格每 60 秒看一次还挂着
    // "待同步"标记的群，有人在线就补上。形态与上面那条补账作业同一条纪律：
    // **没跑完不写完成标记**，所以这一轮没跑成不会被钉成永久不做。
    // 审计 P1 #12：它已登记进 `worker_supervisor::RESIDENT_WORKERS`（有判活与重启），
    // 这里**不再**直接 spawn —— 两处都留着会让同一个 worker 跑两份。
}

/// 启动失败时**给人看的那一句**（按类型取文案，不按错误字符串猜 —— 协议层曾因
/// 前缀分类吞过整条消息）。首启失败与错误窗口里的重试失败共用这一份，
/// 所以"重试后仍然失败"显示的必须是这一轮的真实原因。
fn boot_failure_message(app: &tauri::AppHandle, e: &(dyn std::error::Error + 'static)) -> String {
    let data_dir = app.path().app_data_dir().unwrap_or_default();
    if let Some(init) = e.downcast_ref::<db::InitError>() {
        init.user_message(&data_dir)
    } else if let Some(startup) = e.downcast_ref::<state::StartupError>() {
        startup.user_message(&data_dir)
    } else {
        format!(
            "Gosslan 启动失败：{e}\n\n错误码：BOOT_FAILED\n数据目录：{}\n日志目录：{}\n\
             本次启动没有删除或覆盖你的数据。",
            data_dir.display(),
            data_dir.join("logs").display()
        )
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // SIGTERM 屏蔽必须**早于一切线程派生**（tokio / WebView 的线程继承调用线程的
    // 信号掩码）：晚一步，信号就会被某个未屏蔽线程按默认处置直接终止进程，
    // setup 里的 sigwait 线程永远收不到（闪退取证第 2 项实测形状）。
    #[cfg(unix)]
    crate::signals::block_sigterm();
    // 先装 hook（此刻还没有 state，先只打 stderr；setup 里拿到 logger 后再装一次带上文件日志）
    install_panic_hook(None);
    // 移动端没有那段"桌面才加插件"的 `builder = builder.plugin(...)`（见下面的 #[cfg(desktop)]），
    // 于是 `mut` 在移动端是多余的 —— 显式标注而不是去掉 `mut`（桌面端确实要改）。
    #[cfg_attr(mobile, allow(unused_mut))]
    let mut builder = tauri::Builder::default()
        // ⚠️ 必须排第一：插件 setup 按注册顺序跑，而单实例守卫会在 logger 建立之前就 `exit(0)`
        .plugin(crash_bootstrap_plugin())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .plugin(tauri_plugin_opener::init())
        // 更新会话状态：桌面端持有官方 Update/已下载字节；移动端是空壳（命令桩用）。
        .manage(commands::UpdaterSession::default())
        // 安卓应用内升级状态：下载/校验/安装阶段可查询，设置窗口重开也能恢复。
        // 非 Android 目标是个单元结构体，`::default()` 会被 clippy 判为噪音
        //（`default_constructed_unit_structs`），所以按目标各写一份。
        .manage(android_updater_session());

    // 桌面端记住窗口尺寸/位置（HIG：重开应用恢复窗口状态，macOS/Windows 一致）。
    // 只保存 SIZE/POSITION/MAXIMIZED/FULLSCREEN，**刻意排除 VISIBLE**：
    // 本应用「关闭=隐藏到托盘」，若把 visible 也持久化，会记成"关闭后是隐藏态"，
    // 重启就可能不再显示窗口。DECORATIONS 也排除——自绘标题栏由本项目自己管理。
    #[cfg(desktop)]
    {
        builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
        // 跟随系统开机启动（用户 2026-11-23）：注册即可，enable/disable 由设置页开关显式调。
        // MacosLauncher::LaunchAgent = 写 ~/Library/LaunchAgents；args 空向量 = 正常启动（非静默）。
        builder = builder.plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            None,
        ));
        // dev 里**既不保存也不恢复**几何（负责人 2026-10-26：「dev 起来默认就该是电脑端，
        // 我拖到移动端才是移动端」）。旧写法在 dev 与安装包之间共用同一个数据目录
        // （identifier `com.gosslan.app` ⇒ 同一份 `.window-state.json`），于是"把窗口拖窄测移动端"
        // 会变成落盘的默认值：实测活的 dev 窗口 360×681、上一份记录 720×1362，而移动端断点是
        // `max-width: 767px` ⇒ 每次启动直接进移动端布局，且改不回来（`tauri.conf.json` 里那个
        // 1000×680 的默认值被恢复逻辑盖掉）。
        // 插件本身在 dev 里仍然要注册 —— 辅助窗的 `restore_aux_window_size` 走的是它的
        // `WindowExt::restore_state`，摘掉插件会让那条路径整个失效。
        #[cfg(debug_assertions)]
        let window_state_flags = tauri_plugin_window_state::StateFlags::empty();
        #[cfg(not(debug_assertions))]
        let window_state_flags = tauri_plugin_window_state::StateFlags::SIZE
            | tauri_plugin_window_state::StateFlags::POSITION
            | tauri_plugin_window_state::StateFlags::MAXIMIZED
            | tauri_plugin_window_state::StateFlags::FULLSCREEN;
        builder = builder.plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(window_state_flags)
                // 多开时各写各的那一份（审计 A7）：这一格之前从来没错开 ⇒ 第二个实例
                // 一保存就把第一个实例的几何盖掉，两个窗口拖来拖去只剩一份记忆。
                .with_filename(window_state_filename(crate::state::instance_id()))
                // 设置/日志窗口是**关闭即销毁**（每次开窗由 `aux_window_geometry` 重新摆位），
                // 不让插件按 label 恢复旧几何/最大化 —— 否则会与重新居中打架
                // （用户 2026-09-17：这两个窗口改为"关闭即销毁"，见 commands.rs 的
                // `AUX_WINDOWS_RESIDENT`）。
                // 预览窗口（2026-11-09）：拖动后的尺寸**只在本次运行内记住**（进程内内存，
                // 见 commands.rs 的 `PREVIEW_SESSION_SIZE`），不落盘 ⇒ 必须在插件这里排除，
                // 否则重启后插件又按 label 把上一次的尺寸/位置恢复回来。
                // 其余常驻窗（群任务 / 外链）的几何由 `apply_aux_geometry` +
                // `restore_aux_window_size` 自己管，插件不参与按 label 恢复。
                .with_denylist(&[WINDOW_SETTINGS, WINDOW_LOGS, WINDOW_PREVIEW])
                .build(),
        );
    }

    // 单实例守卫：第二个进程不再建窗，而是把**已有那份**主窗叫到前台。
    // 平台清单必须与 Cargo.toml 里那条依赖的 `cfg` 同一组（判据在 lib_startup_config_tests）。
    #[cfg(all(desktop, any(target_os = "macos", windows, target_os = "linux")))]
    {
        if !allow_second_instance_launch(
            std::env::var("GOSSLAN_INSTANCE").ok().as_deref(),
            std::env::var("GOSSLAN_AUTOSTART").ok().as_deref(),
        ) {
            builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _cwd| {
                crate::tray::show_main_window(app);
                // 第二个进程被深链唤起时 argv 里带着 gosslan://…（Windows/Linux 协议唤起走
                // 单实例转发）。**先判分享再判授权**：两者都是 `gosslan://` 前缀，靠 host 分派
                // （`route_deep_link` 一个地方判，别在调用点各判一次）。
                if let Some(url) = crate::share::share_link_from_args(&argv) {
                    commands::route_deep_link(app, url);
                } else if let Some(url) = commands::authorize_link_from_args(&argv) {
                    commands::spawn_device_auth_link(app.clone(), url);
                }
            }));
        }
        // 外部应用设备认证深链（macOS URL events / Windows/Linux 协议唤起）。
        // 回调在 setup 里经 DeepLinkExt::on_open_url 注册；系统协议注册与真机唤起待实机验收。
        builder = builder.plugin(tauri_plugin_deep_link::init());
    }

    let built = builder
        .setup(|app| {
            crate::notifications::warm_permission_cache();
            state_mark("boot", "AppState::init 之前");
            let state = match state::AppState::init(app.handle().clone()) {
                Ok(state) => state,
                Err(e) => {
                    // 启动失败必须**看得见、留得下、说得清**：
                    // - setup 返回 Err 会被 Tauri 变成 panic，而 Windows 发布版没有控制台
                    //   ⇒ 用户只看到窗口闪一下，什么提示都没有；
                    // - 2026-10-20 的身份/数据库安全边界要求：凡是数据完整性问题，
                    //   这次启动**没有生成新身份、没有覆盖旧库**，用户需要拿到这句话与日志位置。
                    //
                    // 按**类型**取文案而不是按错误字符串猜（协议层曾因前缀分类吞过整条消息）。
                    let msg = boot_failure_message(app.handle(), &*e);
                    state_mark("boot", &format!("启动失败：{e}"));
                    // 即便 logger 还没建好，也要在崩溃现场文件里留一行 durable 证据；
                    // 下一轮 `seed_previous_run` 会把这条带进「上次收尾判定」那块文本。
                    crate::logging::crash_note(&format!("code=BOOT_FAILED 启动失败：{e}"));
                    eprintln!("[gosslan]{msg}");
                    // 独立错误窗口（审计 A2）：三个动作 —— 重试 / 打开数据目录 / 退出。
                    // 旧写法是 `tauri_plugin_dialog().message(...)` 那一个确定按钮 + 点掉就
                    // `exit(1)`，放不下"重试"，也做不到"仍然不可用时窗还在、可以再试"。
                    //
                    // ⚠️ 只能建窗、不能在这条路上等任何 UI 回调：setup 正跑在主线程上，
                    // 阻塞式对话框的 `rx.recv()` 会把排在队列里的开窗任务钉死（v4.22.30
                    // 那条 Windows 开窗卡死同一个形状）。开窗本身是同步 builder，
                    // 页面里的四个命令都在别的线程上跑，所以主线程回到事件循环即可。
                    //
                    // 移动端**不跟着做**：那个时点原生窗口在 Android 上能不能显示没有实测
                    // 手段，而"开了窗但没有 state"与"压根没开"分别是半死界面与永久白屏。
                    #[cfg(desktop)]
                    {
                        // 这一份状态只在失败路径出现：错误窗口靠它读文案，重试靠它防并发
                        // 与"成功后再来一次"。（主窗保持隐藏 —— 它的 reveal 命令此刻会失败，
                        // 于是不会留下一张永远转骨架的空窗。）
                        app.manage(std::sync::Arc::new(startup_error::StartupFailure::new(msg)));
                        startup_error::open(app.handle());
                        return Ok(());
                    }
                    // 移动端：保持原路（Err → 框架 panic → 退出），文案已进 stderr/logcat。
                    #[cfg(not(desktop))]
                    return Err(e);
                }
            };
            // SIGTERM 留痕（2026-11-03 闪退取证第 2 项）：kill -TERM 不再无声消失 ——
            // 专用线程 sigwait，写 code=SIGTERM_RECEIVED 再走正常退出流程，
            // 下一轮据此区分「被外部杀」与「崩溃」。仅 Unix（Windows 无 SIGTERM）。
            #[cfg(unix)]
            crate::signals::register_sigterm(app.handle().clone());
            finish_boot(app.handle(), state);
            // 外部入口深链：运行时 URL event 回调 + 冷启动取当前深链。
            // 真机唤起/系统协议注册语义待实机验收（NOT RUN）；契约 mock 驱动客户端逻辑。
            #[cfg(desktop)]
            {
                use tauri_plugin_deep_link::DeepLinkExt;
                let handle = app.handle().clone();
                app.deep_link().on_open_url(move |event| {
                    for url in event.urls() {
                        // 一条深链只交给一个处理者（分享 / 授权），见 `route_deep_link`。
                        commands::route_deep_link(&handle, url.to_string());
                    }
                });
                // 冷启动：插件取当前深链（macOS 缓存的 launch URL）+ argv 兜底（Windows/Linux）。
                // 同一 request_id 重复到达由待确认 map 幂等覆盖，不会弹两份确认页；
                // 同一份分享内容重复到达由 dedupe_key 复用，不会弹两个面板。
                let args: Vec<String> = std::env::args().collect();
                let cold = app
                    .deep_link()
                    .get_current()
                    .ok()
                    .flatten()
                    .and_then(|urls| urls.into_iter().next().map(|u| u.to_string()))
                    .or_else(|| crate::share::share_link_from_args(&args))
                    .or_else(|| commands::authorize_link_from_args(&args));
                if let Some(url) = cold {
                    commands::route_deep_link(app.handle(), url);
                }
            }
            Ok(())
        })
        .invoke_handler(app_invoke_handler![
            startup_error::startup_error_info,
            startup_error::startup_error_retry,
            startup_error::startup_error_open_data_dir,
            startup_error::startup_error_quit,
            commands::get_app_version,
            commands::get_device_info,
            commands::update_profile,
            commands::list_interfaces,
            commands::get_runtime_snapshot,
            commands::start_network,
            commands::stop_network,
            commands::get_peers,
            commands::search_nearby_peers,
            commands::focus_window,
            commands::take_pending_ui_intents,
            commands::main_notifications_ready,
            commands::shake_window,
            commands::request_attention,
            commands::set_unread_badge,
            commands::preview_history_cleanup,
            commands::clear_local_history,
            commands::list_record_edits,
            commands::save_personal_record,
            commands::self_record_import_status,
            commands::list_favorites,
            commands::list_favorites_page,
            commands::get_favorite_record,
            commands::add_favorite,
            commands::remove_favorite,
            commands::unfavorite_personal_record,
            commands::retry_file_reclaim,
            commands::read_favorite_preview,
            commands::delete_messages,
            commands::notify_desktop,
            commands::send_test_notification,
            commands::set_channel_enabled,
            commands::get_cache_info,
            commands::set_cache_policy,
            commands::clean_cache_now,
            commands::get_sent_usage,
            commands::clean_sent_images,
            commands::get_settings,
            commands::log_frontend_error,
            commands::import_picked_file,
            commands::list_custom_stickers,
            commands::read_sticker_preview,
            commands::import_sticker,
            commands::add_sticker_from_message,
            commands::delete_custom_sticker,
            commands::move_custom_sticker_to_front,
            commands::send_custom_sticker,
            commands::forward_custom_sticker,
            commands::forward_favorite_sticker,
            commands::request_ble_permissions,
            commands::set_ui_language,
            commands::search_chat_history,
            commands::save_settings,
            commands::reset_settings,
            commands::broadcast_chat_style,
            commands::get_friends,
            commands::get_safety_number,
            commands::get_friend_key_rotations,
            commands::sync_friend_keys,
            commands::remove_friend,
            commands::get_pending_requests,
            commands::get_outgoing_friend_requests,
            commands::send_friend_request,
            commands::export_user_backup,
            commands::import_user_backup,
            commands::apply_user_backup_restore,
            commands::cancel_user_backup_restore,
            commands::remove_outgoing_friend_request,
            commands::cancel_friend_request,
            commands::respond_friend_request,
            commands::send_message,
            commands::get_messages,
            commands::get_pending_message_operations,
            commands::get_group_todo_messages,
            commands::get_latest_messages,
            commands::get_conv_link,
            commands::get_message_count,
            commands::get_conversations,
            commands::ensure_conversation,
            commands::set_conversation_pinned,
            commands::get_active_mention_convs,
            commands::mark_read,
            commands::delete_conversation,
            commands::create_group,
            commands::distribute_group_key,
            commands::rename_group,
            commands::group_add_member,
            commands::group_remove_member,
            commands::group_appoint_admin,
            commands::group_remove_admin,
            commands::transfer_group_creator,
            commands::leave_group,
            commands::decide_legacy_reinvite,
            commands::get_groups,
            commands::get_group_protection_level,
            commands::get_group_reads_batch,
            commands::sync_group_history_now,
            commands::cancel_group_history,
            commands::window_minimize,
            commands::window_toggle_maximize,
            commands::window_is_maximized,
            commands::window_caption_double_click,
            commands::window_toggle_fullscreen,
            commands::window_close,
            commands::set_native_titlebar_buttons_hidden,
            commands::send_group_message,
            commands::send_group_reaction,
            commands::recall_group_message,
            commands::recall_message,
            commands::cancel_message,
            commands::resend_message,
            commands::get_group_delivery_summaries,
            commands::resend_group_delivery,
            commands::set_message_render,
            commands::get_message_render_langs,
            commands::pin_group_message,
            commands::send_group_announcement,
            commands::send_group_todo,
            commands::update_group_todo,
            commands::send_group_todo_reply,
            commands::delete_group_todo_reply,
            commands::list_group_todo_tags,
            commands::send_group_file,
            commands::send_todo_image,
            commands::todo_image_meta,
            commands::get_group_file_delivery_summary,
            commands::list_group_files,
            commands::reconcile_group_file_parents,
            commands::rollback_group_file_parents,
            commands::cancel_file_transfer,
            commands::cancel_content_fetch,
            commands::request_content,
            commands::request_content_by_cid,
            commands::get_content_transfers,
            commands::send_file_auto,
            commands::inspect_drop_paths,
            commands::get_transfers,
            commands::set_share_dir,
            commands::get_share_dir,
            commands::get_downloads_dir,
            commands::set_downloads_dir,
            commands::open_downloads_dir,
            commands::request_share_tree,
            commands::download_shared_file,
            commands::request_share_archive_plan,
            commands::commit_share_archive,
            commands::list_share_downloads,
            commands::get_share_download_entries,
            commands::delete_share_download_event,
            commands::abandon_share_download_receipt,
            commands::copy_file,
            commands::copy_file_to_clipboard,
            commands::read_clipboard_file_paths,
            commands::normalize_heic_path,
            commands::convert_heic_data_url,
            commands::save_data_file,
            commands::save_media_as,
            commands::delete_file,
            commands::save_outgoing_image,
            commands::open_file_native,
            commands::apply_macos_window_shape,
            commands::read_file_preview,
            commands::read_image_thumb,
            commands::read_content_preview,
            commands::media_present,
            commands::files_present,
            commands::export_chat_text,
            commands::clear_all_data,
            commands::get_cleanup_plan,
            commands::execute_cleanup,
            commands::get_discovery_diag,
            commands::get_runtime_diag,
            commands::set_app_active,
            commands::list_routed_endpoints,
            commands::add_routed_endpoint,
            commands::remove_routed_endpoint,
            commands::get_relay_config,
            commands::save_relay_config,
            commands::bot_create,
            commands::bot_list,
            commands::bot_set_status,
            commands::bot_delete,
            commands::bot_pull_once,
            commands::bot_set_dnd,
            commands::bot_set_profile,
            commands::bot_get_publish_url,
            commands::bot_report_action_error,
            commands::topology_layout_load,
            commands::topology_layout_save,
            commands::topology_layout_reset,
            commands::check_relay_server,
            commands::get_relay_statuses,
            commands::get_logs,
            commands::clear_logs,
            commands::get_log_locations,
            commands::open_logs_dir,
            commands::get_previous_exit,
            commands::restart_app,
            commands::ui_heartbeat,
            commands::report_frontend_slow_op,
            commands::export_diagnostics_bundle,
            commands::open_log_window,
            commands::open_settings_window,
            commands::close_settings_window,
            commands::open_group_todos_window,
            commands::take_group_todo_focus,
            commands::request_group_todo_focus,
            commands::get_group_todos_context,
            commands::open_image_preview,
            commands::get_image_preview_gallery,
            commands::close_image_preview,
            commands::open_link_window,
            commands::list_external_links,
            commands::get_external_links_import_source,
            commands::add_external_link,
            commands::update_external_link,
            commands::remove_external_link,
            commands::export_external_links,
            commands::cleanup_external_links_export,
            commands::preview_external_links_file,
            commands::import_external_links_file,
            commands::import_external_links_from_url,
            commands::device_auth_handle_link,
            commands::device_auth_get_pending,
            commands::device_auth_get_any_pending,
            commands::device_auth_approve,
            commands::device_auth_deny,
            commands::device_auth_list_bindings,
            commands::device_auth_revoke,
            commands::device_auth_remove_binding,
            commands::share_get_pending,
            commands::share_report_receipt,
            commands::share_dismiss,
            commands::share_handle_link,
            commands::updater_check,
            commands::updater_check_source,
            commands::updater_set_source_pref,
            commands::updater_download,
            commands::updater_cancel,
            commands::updater_status,
            commands::updater_install,
            commands::updater_recheck_ready,
            commands::updater_close,
            commands::android_updater_check,
            commands::android_updater_download,
            commands::android_updater_verify,
            commands::android_updater_cancel,
            commands::android_updater_install,
            commands::android_updater_status,
            commands::android_updater_close,
            commands::android_updater_open_permission_settings,
            commands::save_todo_image_bytes,
            commands::delete_group_announcement,
            commands::list_active_group_announcements,
        ])
        .build(tauri::generate_context!());
    let app = match built {
        Ok(app) => app,
        Err(e) => {
            // 事件循环还没跑起来：这里 panic 在 release 会 abort，用户只看到"闪退"。
            // 改成留痕 + exit(1)：下一轮判定为 STARTUP_FAILED，界面能说清发生过什么。
            crate::logging::crash_note(&format!("code=BOOT_FAILED 构建应用失败：{e}"));
            eprintln!("[gosslan] 构建应用失败，无法进入事件循环：{e}");
            std::process::exit(1);
        }
    };
    // WebView2 创建发生在事件循环 `Ready` 里（tauri `setup()` 第一步建 config 窗口），
    // 比我们的 `.setup(...)` 更早；它超时时 `RunEvent::Ready` 永远不到。这两条路标是
    // "我们自己的启动路径"与"运行环境初始化失败"的分界（2026-11-08 真机
    // `HRESULT 0x800705B4`：进程起来 130 s 后才 panic，现场里没有一行本应用的启动日志）。
    crate::logging::crash_note(
        ">>> code=BOOT_WINDOW_BUILD_START 事件循环启动（WebView2 创建在此步）",
    );
    app.run(|app_handle, event| {
        // 走到这里说明建窗口/WebView2 都成功了（上一轮那次超时会停在 BUILD_START）。
        if matches!(event, tauri::RunEvent::Ready) {
            crate::logging::crash_note(">>> code=BOOT_WINDOW_READY 主窗口与 WebView2 已创建");
        }
        // 正常退出路标。为什么必须有它：现场文件此前只有两种行（"启动"与"崩溃现场"），
        // 于是"最后一条是启动"被当成"上次不是 panic 死的" —— 但这句话把两种完全不同的事
        // 混成了一个：**用户自己正常退了** 和 **被 kill -9 / OOM / 看门狗强杀**。
        // 有了这条退出路标，下一轮就能按在场/缺席分开（`logging::classify_previous_exit`）。
        //
        // ⚠️ 它覆盖不到的三类，如实写在这里：`panic = "abort"` 的硬崩走 panic 钩子那条臂；
        //   `kill -9`、OOM killer、拔电**在进程内部不可能留痕**，只能靠"有启动、无退出、
        //   无崩溃块"这个缺席推断；单实例守卫那条 `exit(0)` 走的是插件里的退出，
        //   由"bootstrap 注册在守卫之前" + 启动留痕兜住（判据 ④）。
        if matches!(event, tauri::RunEvent::Exit) {
            // 重启兜底线程据此判断"事件循环已经走到 Exit"，不要二次 spawn。
            crate::restart::EXIT_SEEN.store(true, std::sync::atomic::Ordering::SeqCst);
            {
                use tauri::Manager as _;
                if let Some(st) = app_handle.try_state::<std::sync::Arc<crate::state::AppState>>() {
                    st.logger.write_exit_marker();
                }
            }
        }
        // 关窗进托盘回收主窗口（整棵 WebView2 进程树）后，最后一个窗口销毁会触发
        // ExitRequested { code: None }；此时托盘还在，必须拦下退出（否则回收完 WebView
        // 连托盘宿主一起没了）。程序化退出（托盘「退出」/ 重启）是 code: Some，不拦。
        #[cfg(desktop)]
        if let tauri::RunEvent::ExitRequested {
            code: None,
            ref api,
            ..
        } = event
        {
            if tray::should_stay_in_tray(app_handle) {
                api.prevent_exit();
            }
        }
        // macOS：点击 Dock 图标且无可见窗口时恢复主窗口（避免「程序没反应」的错觉）
        #[cfg(all(desktop, target_os = "macos"))]
        if let tauri::RunEvent::Reopen {
            has_visible_windows,
            ..
        } = event
        {
            if !has_visible_windows {
                tray::show_main_window(app_handle);
            }
        }
        #[cfg(not(all(desktop, target_os = "macos")))]
        let _ = (app_handle, event);
    });
}

/// 过期 `.part` / 中继内存态 / 静默接收器的**每小时**清扫（审计 §7 风险 2、故障隔离 P1）。
///
/// 为什么抽成函数（审计 B4-F2）：它原先是一段裸 `tauri::async_runtime::spawn(loop{…})`，
/// 句柄随手丢掉、也不在 `worker_supervisor` 的名单里 —— 这一趟停了没有任何信号，
/// 而三件只有它做的事会静静停掉（`.part` 只涨不降；被对方放弃的接收端连表项带文件句柄
/// 永久留着，因为协议里没有 cancel 帧）。抽出来之后它有了名字，也就进得了
/// 「每个常驻循环都必须登记」那条判据；**仍然不进监督名单**：一小时一趟、无状态，
/// 拉起一个已经跑完一轮的它没有意义（登记在 `worker_supervisor::UNSUPERVISED_LOOPS`）。
const PART_SWEEP_INITIAL_DELAY: std::time::Duration = std::time::Duration::from_secs(30);
const PART_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(3600);

fn spawn_part_sweeper(state: &std::sync::Arc<crate::state::AppState>) {
    let swept = crate::network::file::sweep_temp_archives(state);
    if swept > 0 {
        state.logger.info(
            "share",
            format!("code=SHARE_ARCHIVE_STARTUP_SWEEP removed={swept}"),
        );
    }
    let st = state.clone();
    tauri::async_runtime::spawn(async move {
        // 只延后首轮；不阻塞启动，也不把身份/恢复/备份安全扫描排到这条链后面。
        tokio::time::sleep(PART_SWEEP_INITIAL_DELAY).await;
        loop {
            // spawn_blocking（对照缓存自动清理的用法，审计 2.3o）：sweep_stale_parts
            // 是同步 read_dir/删除 + 抢 3 把锁，直接在 async 任务里跑会占住一个
            // tokio worker（慢盘上整套消息收发一起挨饿）。
            let removed = match tauri::async_runtime::spawn_blocking({
                let st = st.clone();
                move || crate::network::file::sweep_stale_parts(&st)
            })
            .await
            {
                Ok(n) => n,
                Err(e) => {
                    st.logger.error("file", format!(".part 清扫任务失败: {e}"));
                    0
                }
            };
            if removed > 0 {
                st.logger
                    .info("file", format!("清理过期 .part：{removed} 个"));
            }
            // 同一趟里清扫内存态的中继表（见 sweep_stale_relay 的说明）。
            let swept = crate::network::transport::sweep_stale_relay(&st);
            if swept > 0 {
                st.logger
                    .info("relay", format!("清理过期中继态：{swept} 项"));
            }
            // 同一趟里回收"再也没被喂片"的接收器（第 1 步 · 故障隔离 P1）。
            // 存在的理由：断链清理现在只在 peer 真的没链路时才动手，而协议里没有
            // cancel 帧 ⇒ 发送侧放弃的那一单在接收端没人管（表项 + 文件句柄 +
            // `.part` 一起永久留着，且 `sweep_stale_parts` 会因为"还在表里"而跳过它）。
            // 延迟 ≤ 本趟的节奏是有意的：它治的是**永久**泄漏，不是界面 spinner。
            let stalled = crate::network::transport::sweep_stalled_receives(&st);
            if stalled > 0 {
                st.logger
                    .info("file", format!("回收静默接收器：{stalled} 个"));
            }
            tokio::time::sleep(PART_SWEEP_INTERVAL).await;
        }
    });
}

include!("lib_tests.rs");
