// 职责边界：
// - 网络启停（start/stop_network）、网卡枚举
// - 拓扑查询、心跳、在线状态
// ---------------- 网络控制 ----------------

#[tauri::command(async)]
pub async fn start_network(
    state: State<'_, Arc<AppState>>,
    window: tauri::WebviewWindow,
    bind_ip: String,
) -> Result<RuntimeSnapshot, String> {
    let arc = state.inner().clone();
    network::start(arc.clone(), bind_ip).await?;
    {
        // 作用域块：MutexGuard 在 await 之前就结束（否则 async 命令的 future 不是 Send）
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::set_lan_enabled(&dbc, true).map_err(|e| e.to_string())?;
    }
    // 起网络也是一次"运行状态变了"：返回快照给发起窗口，同时广播给其它窗口
    let snap = build_runtime_snapshot(&arc).await;
    arc.notify_runtime_changed(snap.clone(), Some(window.label()));
    Ok(snap)
}

#[tauri::command(async)]
pub async fn stop_network(
    state: State<'_, Arc<AppState>>,
    window: tauri::WebviewWindow,
) -> Result<RuntimeSnapshot, String> {
    let arc = state.inner().clone();
    network::stop(&arc).await;
    // 用户主动关掉局域网 ⇒ 后台连接的前台服务一起收掉（常驻通知随之消失）。
    // 这条与 `set_channel_enabled("lan", false)` 是两个用户出口，都不在 `network::stop` 里，
    // 理由见 `network/mod.rs` 那段 ⚠️（重新绑定网卡的内部 stop 不许把服务抖掉）。
    crate::android_background::stop(&arc.logger);
    {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::set_lan_enabled(&dbc, false).map_err(|e| e.to_string())?;
    }
    // 用户关 LAN 不等于关中继：若中继仍开启，切到"仅中继"运行时（不监听 LAN）。
    network::sync_relay_runtime(&arc).await;
    let snap = build_runtime_snapshot(&arc).await;
    arc.notify_runtime_changed(snap.clone(), Some(window.label()));
    Ok(snap)
}

#[tauri::command(async)]
pub async fn get_peers(state: State<'_, Arc<AppState>>) -> Result<Vec<Peer>, String> {
    let mut peers: Vec<Peer> = state
        .inner()
        .peers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    peers.sort_by(|a, b| a.device_id.cmp(&b.device_id));
    fill_peer_links(state.inner(), &mut peers).await;
    Ok(peers)
}

/// 给 peer 列表补上**实际链路类型**（`Peer::link`）。
///
/// 为什么在命令里补、而不是让事件也带：`links` 是**异步锁**（tokio::Mutex），
/// 而节点表推送（`peers-updated`）是同步上下文 —— 那里的 `Peer::link` 恒为 None。
/// 界面只把"字段存在且是 bluetooth"当作**真的蓝牙直连**；
/// 以前用 `ip || 蓝牙直连` 反推，会把同一 Tailscale 网段（Routed）的设备也标成蓝牙直连
/// （用户 2026-09-12 实测）。
async fn fill_peer_links(s: &Arc<AppState>, peers: &mut [Peer]) {
    let kinds: std::collections::HashMap<String, Vec<crate::mesh::PathKind>> = {
        let links = s.links.lock().await;
        links
            .iter()
            .map(|(id, ls)| (id.clone(), ls.iter().map(|l| l.path_kind).collect()))
            .collect()
    };
    for p in peers.iter_mut() {
        p.link = kinds
            .get(&p.device_id)
            .and_then(|k| crate::state::best_link_kind(k))
            .map(|k| k.as_str().to_string());
    }
}

/// 按需探测周围在线节点：群发一次 `who_has`，等待约 1.5s 收集单播回复后返回当前节点表。
/// 仅在用户打开「添加好友」时调用，避免启动时持续全网扫描。
///
/// ⚠️ 2026-09-13：**同时触发一次 BLE 立刻扫描**。用户实测的体感是"蓝牙搜不到"，
/// 而真因是 BLE 的周期扫描（当时 10s 一轮）与用户动作**完全错开** ——
/// 点开「添加好友」后最多要等一整个周期才可能看到对端。
/// 蓝牙那条路没有 `who_has` 这种"喊一声"的机制，能做的最接近的事就是**立刻扫一轮**。
#[tauri::command]
pub async fn search_nearby_peers(state: State<'_, Arc<AppState>>) -> Result<Vec<Peer>, String> {
    let s = state.inner();
    // 触发一次探测（若网络已启动）
    let triggered = if let Some(tx) = s.probe.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let next = tx.borrow().saturating_add(1);
        let _ = tx.send(next);
        true
    } else {
        false
    };
    // 让 BLE 也立刻扫一轮（通道没开时返回 false，不影响 LAN 那条路）
    #[cfg(feature = "bluetooth")]
    let ble_triggered = crate::network::ble::trigger_scan_now(s);
    #[cfg(not(feature = "bluetooth"))]
    let ble_triggered = false;
    // 等待节点单播回复（BLE 的扫描窗口是 2s，所以这里取 2s：两边都覆盖得到）
    if triggered || ble_triggered {
        tokio::time::sleep(Duration::from_millis(2000)).await;
    }
    let mut peers: Vec<Peer> = s
        .peers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    peers.sort_by(|a, b| a.device_id.cmp(&b.device_id));
    fill_peer_links(s, &mut peers).await;
    Ok(peers)
}

/// 更新「应用是否在前台且窗口聚焦」（用户 2026-09-13 的功耗策略）。
///
/// 前端在 `visibilitychange`（页面是否可见）与 `focus` / `blur`（PC 窗口是否聚焦）时调用。
/// 蓝牙扫描循环据此在快/慢节奏间切换：
///   · 前台 / 聚焦 ⇒ 5s 一轮（发现更快，加好友不用干等）；
///   · 后台 / 失焦 ⇒ 30s 一轮（省电；好友申请仍能最终到达）；
///   · 进程退出 / 被系统杀死 ⇒ 扫描任务随进程消失，无需额外代码。
///
/// 信号先过 `focus_rhythm` 防抖（2026-11-04 用户 Win11 日志：焦点抖动 12 秒内把节奏
/// 来回切了 6 次、强制扫描 6 次）。只有**稳定 ≥2s** 的目标才落地；同向重复事件幂等丢弃；
/// 唤醒扫描还有一个不小于前台周期的最小间隔。抖动期间不落盘、不切节奏。
#[tauri::command(async)]
pub async fn set_app_active(state: State<'_, Arc<AppState>>, active: bool) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    let s = state.inner().clone();
    if active {
        crate::notifications::invalidate_permission_cache();
    }
    let scheduled = {
        // 守卫必须在这里出作用域：async 命令的 future 要 Send。
        let mut rhythm = s.focus_rhythm.lock().unwrap_or_else(|e| e.into_inner());
        rhythm.signal(active, crate::logging::now_ms()) == crate::focus_rhythm::Signal::Scheduled
    };
    if !scheduled {
        return Ok(());
    }
    // 稳定期后再看一眼：期间再翻转只会改写/取消 pending，只有最后落定的目标会生效。
    // 多个定时器同时醒来是安全的 —— `tick` 对已被消费的 pending 返回 `None`。
    let st = s.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(
            crate::focus_rhythm::FOCUS_DEBOUNCE_MS as u64,
        ))
        .await;
        #[cfg(feature = "bluetooth")]
        let active_interval_ms = network::ble::scan_interval_ms(true) as i64;
        #[cfg(not(feature = "bluetooth"))]
        let active_interval_ms = 5_000;
        let switch = {
            let mut rhythm = st.focus_rhythm.lock().unwrap_or_else(|e| e.into_inner());
            rhythm.tick(crate::logging::now_ms(), active_interval_ms)
        };
        let Some(switch) = switch else { return };
        // 日志落盘是同步 append（见 `logging.rs` 的 `append_file`）⇒ 搬进阻塞池（审计 R-18）。
        // `spawn_blocking` 失败（任务被取消/线程池关闭）必须留痕：`.ok()` 会把"节奏没切"
        // 变成无声事实，而这正是静默丢弃棘轮硬零的形状（B4-F1）。
        let probe = st.clone();
        let handle = tokio::task::spawn_blocking(move || {
            st.app_active.store(switch.active, Ordering::Relaxed);
            // 焦点切换立刻反映到运行档位（插电时前台=全速、后台=省电；电池时同理）。
            // 不等 15s 采样周期，否则用户切回前台要干等一轮才恢复。
            #[cfg(desktop)]
            crate::power::recompute_now(switch.active);
            if switch.wake {
                // 断链重拨 / 从后台切回前台：立刻补一轮（最小间隔已由 `tick` 把关）。
                #[cfg(feature = "bluetooth")]
                network::ble::wake_scan(&st);
            }
            if switch.log {
                #[cfg(feature = "bluetooth")]
                let period = network::ble::scan_interval_ms(switch.active) / 1000;
                #[cfg(not(feature = "bluetooth"))]
                let period = if switch.active { 5 } else { 30 };
                st.logger.info(
                    "ble",
                    format!(
                        "[SCAN] 应用{} ⇒ 扫描节奏切换为 {period}s",
                        if switch.active {
                            "回到前台/聚焦"
                        } else {
                            "进入后台/失焦"
                        }
                    ),
                );
            }
        });
        if let Err(e) = handle.await {
            probe.logger.warn(
                "ble",
                format!("code=FOCUS_RHYTHM_TASK_FAILED err={e} —— 扫描节奏未必已切换"),
            );
        }
    });
    Ok(())
}

/// 从后台唤起并聚焦主窗口（冷启动首显 / 点击系统通知 / 消息点击唤起）。
#[cfg(desktop)]
#[tauri::command(async)]
pub async fn focus_window(app: tauri::AppHandle, state: State<'_, Arc<AppState>>) -> Result<(), String> {
    let Some(win) = app.get_webview_window("main") else {
        return Err(crate::error_codes::coded(
            crate::error_codes::MAIN_WINDOW_MISSING,
            "主窗口不存在",
        ));
    };
    // 冷启动白闪修复：窗口 show 的第一帧会露出 WebView2 的默认背景色（tauri.conf.json
    // 写死浅色 #f1f2f6）。暗色主题用户在骨架合成前会看到"闪一下白"。show 之前把窗口
    // 底色改成跟随主题（浅 #f1f2f6 / 深 #141517，与 body 的 --gosslan-app-bg 同值，
    // 见 `crate::WINDOW_BG_*`），第一帧即正确底色而非浅色。dark_mode 是"解析后的结果"
    // （跟随系统时已按系统偏好算好），冷启动直接可用。
    // 只有那次 db 读进阻塞池（审计 R-18）；窗口那四步是 Tauri 自己的线程模型负责，
    // 搬进阻塞线程反而会把它们推到错误的线程上。
    let s = state.inner().clone();
    let dark = tokio::task::spawn_blocking(move || -> Result<bool, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        Ok(db::get_config_bool(&dbc, "dark_mode", false))
    })
    .await
    .map_err(|e| format!("主题底色读取被线程池中断: {e}"))??;
    // macOS 在 `apply_rounded_corners` 后窗口必须保持透明底（20px 圆角外透桌面），
    // 这里只在窗口仍是默认不透明状态（冷启动首帧）时写主题底色，避免把透明圆角盖回实色。
    #[cfg(target_os = "macos")]
    let _ = crate::macos_window::set_background_color_if_opaque(&win, dark);
    #[cfg(not(target_os = "macos"))]
    {
        let color = if dark {
            crate::WINDOW_BG_DARK // #141517
        } else {
            crate::WINDOW_BG_LIGHT // #f1f2f6
        };
        let _ = win.set_background_color(Some(color));
    }
    let _ = win.unminimize();
    let _ = win.show();
    let _ = win.set_focus();
    Ok(())
}

/// 移动端无独立窗口概念，系统通知自带唤起行为，无需额外处理。
#[cfg(mobile)]
#[tauri::command]
pub fn focus_window(_app: tauri::AppHandle) -> Result<(), String> {
    Ok(())
}

/// 抖动主窗口：把**整扇 OS 窗口**左右快速偏移几像素再回位（仿 QQ「窗口抖动」）。
///
/// 为什么在 Rust 侧而不是前端 CSS：要抖的是整个窗口，不是窗口内的某个 DOM —— CSS 只能移动
/// 页面内容、移不动 OS 窗口。移动窗口有现成先例（`commands/logs.rs` 摆设置/日志窗口）。
///
/// 失败静默：个别桌面环境（远程会话 / 不允许移动窗口的 WM）会让 `set_position` 无效，
/// 而抖动只是"提醒"，不该因此报错打断收消息。位置读完即刻回位，末尾一定回到 `start`。
#[cfg(desktop)]
#[tauri::command(async)]
pub async fn shake_window(app: tauri::AppHandle) -> Result<(), String> {
    let Some(win) = app.get_webview_window("main") else {
        return Ok(());
    };
    let Ok(start) = win.outer_position() else {
        return Ok(());
    };
    // 偏移序列：左右各一次算一个来回，三个来回后回位（幅度略递减，收得更自然）。
    for dx in [10i32, -10, 10, -10, 8, -8, 0] {
        let _ = win.set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(
            start.x + dx,
            start.y,
        )));
        tokio::time::sleep(std::time::Duration::from_millis(45)).await;
    }
    let _ = win.set_position(tauri::Position::Physical(start));
    Ok(())
}

/// 移动端没有可移动的独立窗口 —— 抖动由前端在聊天区做 CSS 动画（见 `useChatStore`）。
#[cfg(mobile)]
#[tauri::command]
pub fn shake_window(_app: tauri::AppHandle) -> Result<(), String> {
    Ok(())
}

/// 新消息到达时提请用户注意：Windows 闪任务栏按钮、macOS 弹跳 Dock 图标，**直到应用获得焦点**。
///
/// 为什么是 `Critical` 而不是 `Informational`（tao 0.35 的实现差异）：
///   · Windows：`FLASHW_ALL | FLASHW_TIMERNOFG`，闪窗口边框 + 任务栏按钮，`uCount = u32::MAX`
///     ⇒ 一直闪到窗口回到前台；`Informational` 是 `FLASHW_TRAY` + 4 次，一闪而过。
///   · macOS：`NSApp.requestUserAttention(CriticalRequest)` ⇒ Dock 图标**持续弹跳**；
///     `Informational` 只弹一下。
/// 微信就是"闪到你看为止"，所以这里用 `Critical`。
///
/// **不提供"停止闪烁"接口**：撤销由系统负责（窗口获得焦点即停），前端多此一举反而会出现
/// "通知已关但还在闪"的状态不一致。
///
/// **为什么值得存在**：系统通知（toast）会被用户的「通知总开关 / 专注助手」静默丢弃
/// ——2026-09-17 本机实测就是 `ToastEnabled = 0`，应用侧发送成功但用户什么都看不到。
/// 闪烁与 Dock 弹跳不经过通知中心，不受该开关影响，是目前唯一"关不掉"的提醒途径。
///
/// **必须是同步命令**：macOS 分支在 tao 内部直接 `NSApp(mtm).requestUserAttention(..)`，
/// 只能从主线程调用；同步命令由 wry 的 IPC 回调在主线程内联执行（Windows 分支自己会
/// 把 `FlashWindowEx` 投递到窗口线程，两边都安全）。函数体不含任何重资源访问，
/// 不会触发 `blocking_commands_run_off_the_main_thread` 守卫。
/// 该端这次要不要请求系统级注意，以及要哪一种（`None` = 什么都不做）。
///
/// 为什么把平台分支收成一个不带 `#[cfg]` 的纯函数：三条腿里本机只编得到 macOS 那一支，
/// "Windows 还闪不闪""Linux 维持原样吗"这类改动以前**编译不到、也就测不到**（本仓库
/// 那条 cfg 盲区实踩过）。收成纯函数后，三条腿在 macOS 上一次 `cargo test` 全能判。
///
/// 用户 2026-09-29 需求汇总五的两句口径：
/// - 「Mac 端收到普通消息**不要**跳动 Dock 图标；图标跳动仅用于非常紧急或超高优先级消息」
///   ⇒ macOS 只在 `urgent` 时才请求（`Critical` 是**持续**弹跳，普通消息配不上它）；
/// - 「Windows 端可以**继续**使用任务栏闪烁提醒」⇒ Windows 不分级（它闪的是任务栏按钮，
///   窗口一回前台就自动停，成本与 Dock 弹跳不是一个量级）。
#[cfg(desktop)]
pub fn attention_request(
    platform: AttentionPlatform,
    urgent: bool,
) -> Option<tauri::UserAttentionType> {
    match platform {
        AttentionPlatform::MacOS => urgent.then_some(tauri::UserAttentionType::Critical),
        AttentionPlatform::Windows | AttentionPlatform::Other => {
            Some(tauri::UserAttentionType::Critical)
        }
    }
}

/// 当前编译目标对应的那一条腿（命令层用它把平台"翻译"给纯函数）。
#[cfg(desktop)]
fn attention_platform() -> AttentionPlatform {
    if cfg!(target_os = "macos") {
        AttentionPlatform::MacOS
    } else if cfg!(target_os = "windows") {
        AttentionPlatform::Windows
    } else {
        AttentionPlatform::Other
    }
}

/// 桌面三端（`attention_request` 的三条腿，纯函数那侧一次 `cargo test` 全判）。
#[cfg(desktop)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AttentionPlatform {
    MacOS,
    Windows,
    Other,
}

/// `urgent` 由前端算：这条命令只拿到标题与正文，**只有前端看得见消息内容**
/// （判据在 `src/utils/notifyUrgency.ts`：群公告 / 紧急档群任务才算紧急）。
#[cfg(desktop)]
#[tauri::command(async)]
pub fn request_attention(app: tauri::AppHandle, urgent: bool) -> Result<(), String> {
    let Some(kind) = attention_request(attention_platform(), urgent) else {
        return Ok(());
    };
    let Some(win) = app.get_webview_window("main") else {
        return Err(crate::error_codes::coded(
            crate::error_codes::MAIN_WINDOW_MISSING,
            "主窗口不存在",
        ));
    };
    // 失败不致命：个别 Linux 桌面环境 / 远程会话不支持，忽略即可（前端也不关心结果）。
    let _ = win.request_user_attention(Some(kind));
    // 任务栏那条链有个空洞：**关窗口 = 隐藏到托盘**（`prevent_close` + `hide`），窗口
    // 一隐藏任务栏上就没有按钮，`request_user_attention` 无处可闪。托盘图标是唯一
    // 还在的那张脸 ⇒ 窗口不可见/未聚焦时补一轮托盘闪烁（用户 2026-11-21：「要闪」）。
    // 判据放在这里而不是前端：前端只需要说"请提醒我"，具体哪个面还能闪是平台知识。
    let seen = win.is_visible().unwrap_or(false) && win.is_focused().unwrap_or(false);
    if !seen {
        // 托盘重绘是**重活**（整张图标逐像素混合 + `set_icon`）：按 R-18 的规矩丢进
        // 阻塞池，既不占 IPC 主线程、也不占 tokio worker。`flash_unread` 内部再起一个
        // 短命线程做"亮→灭"的切换（那一步是 sleep 驱动的，同样不能占 worker）。
        let app2 = app.clone();
        tauri::async_runtime::spawn_blocking(move || crate::tray::flash_unread(&app2));
    }
    Ok(())
}

/// 移动端没有任务栏可闪；系统通知本身就是强提醒，静默降级。
///
/// ⚠️ 参数仍要接住（这里是 `_urgent`）：前端每次调用都会带这个字段，命令签名少了它
/// 会直接 `invalid args` 报错，而不是"少一个参数也能跑"。
#[cfg(mobile)]
#[tauri::command]
pub fn request_attention(_app: tauri::AppHandle, _urgent: bool) -> Result<(), String> {
    Ok(())
}

#[cfg(all(test, desktop))]
mod attention_tests {
    use super::{attention_request, AttentionPlatform};

    /// macOS：普通消息**不**弹跳，紧急才弹（用户 2026-09-29 那句"不要跳动 Dock 图标"）。
    #[test]
    fn macos_bounces_only_when_urgent() {
        assert!(
            attention_request(AttentionPlatform::MacOS, false).is_none(),
            "普通消息不该请求 Dock 弹跳"
        );
        assert!(matches!(
            attention_request(AttentionPlatform::MacOS, true),
            Some(tauri::UserAttentionType::Critical)
        ));
    }

    /// Windows：两档都闪任务栏（用户同一句"可以继续使用任务栏闪烁提醒"）。
    #[test]
    fn windows_flashes_regardless_of_urgency() {
        for urgent in [false, true] {
            assert!(matches!(
                attention_request(AttentionPlatform::Windows, urgent),
                Some(tauri::UserAttentionType::Critical),
            ));
        }
    }

    /// 第三条腿（Linux 等）维持改动前的行为：以前它藏在 `#[cfg]` 里，本机根本编不到。
    #[test]
    fn other_desktops_keep_the_previous_behavior() {
        assert!(matches!(
            attention_request(AttentionPlatform::Other, false),
            Some(tauri::UserAttentionType::Critical)
        ));
    }
}

/// 更新未读提醒：托盘红点 + tooltip 条数 + Windows 任务栏按钮角标 / macOS Dock 数字。
///
/// 为什么整件事放后端：前端要改的是**托盘图标、任务栏覆盖图标、Dock 标签**三种平台原生物，
/// 在 WebView 里做等于把平台判断搬进前端（还要判 isMobile）。前端只说"未读是 N 条"，
/// 后端一处决定怎么表达。
///
/// 幂等：前端按未读总数去抖后推送，重复用同一个值调用没有副作用。失败静默 ——
/// 角标是锦上添花，不该因为某个桌面环境不支持就影响聊天。
///
/// ⚠️ 必须 async + spawn_blocking（审计 2.2j）：同步命令在 macOS 主线程 IPC 回调里
/// 内联跑整张图标的逐像素混合 + set_icon（主线程同时驱动整个 UI 事件循环，未读
/// 变化一次跑一次）。tray/badge 的平台调用在 muda/tao 内部自行派发回主线程，
/// 这里只需要把纯 CPU 部分挪出主线程。
#[cfg(desktop)]
#[tauri::command(async)]
pub async fn set_unread_badge(app: tauri::AppHandle, count: u32) -> Result<(), String> {
    let _ = tauri::async_runtime::spawn_blocking(move || crate::tray::set_unread_badge(&app, count))
        .await;
    Ok(())
}

/// 移动端桩：启动器角标（Android/iOS）由系统通知通道负责，没有托盘图标可改。
///
/// ⚠️ 参数必须叫 `count`（不能写成 `_count`）：Tauri 按**参数名**匹配前端传来的 JSON key
/// （宏里是 `ident.unraw().to_string()` 后转 camelCase），改名就等于换了 key。
#[cfg(mobile)]
#[tauri::command]
pub fn set_unread_badge(_app: tauri::AppHandle, count: u32) -> Result<(), String> {
    let _ = count;
    Ok(())
}

/// `notify_desktop` 的可选项（前端以一个 camelCase 对象传入，避免命令参数表无限增长）。
#[derive(serde::Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct DesktopNotificationOpts {
    /// 仅强提醒：被提醒的原消息 msg_id（点击后继续定位到它）。
    pub msg_id: Option<String>,
    /// 群任务责任事件：点击后落到这条任务（`todo_update` 是静默消息，按 msg_id 定位找不到）。
    pub todo_id: Option<String>,
    /// 仅强提醒为 true：让系统通知通道发声。
    pub sound: bool,
    /// macOS 通知「打开」按钮文案（点击捕获的承重件）；不给时按语言设置补默认。
    pub action_label: Option<String>,
}

/// 桌面消息通知：前端在"应用在后台 / 正在看别的会话"时调用。
///
/// 走 crate::notifications（能返回真实错误），并**再判一次总开关**（前端已判，这里是
/// 第二道闸门：后端也能独立触发通知，不能只依赖前端状态）。返回 false 表示用户关了通知。
///
/// `conv_id` = 这条通知属于哪个会话：用户**点通知**时（由 notify-rust 的
/// handle 捕获）后端唤起主窗口并把这个 id 发给前端，前端据此直接定位过去。
#[tauri::command(async)]
pub async fn notify_desktop(
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
    title: String,
    body: String,
    conv_id: String,
    opts: Option<DesktopNotificationOpts>,
) -> Result<bool, String> {
    let DesktopNotificationOpts {
        msg_id,
        todo_id,
        sound,
        action_label,
    } = opts.unwrap_or_default();
    let s = state.inner().clone();
    let click_app = app.clone();
    let click_msg_id = msg_id.clone();
    let click_todo_id = todo_id.clone();
    // 整段进阻塞池（审计 R-18）：读语言设置要抢那条唯一的 db 连接，而 `show*` 是真的
    // 系统通知调用（Windows toast / macOS NSUserNotificationCenter / Linux D-Bus）——
    // 这类 API 会等系统组件，正是"消息一到就卡住别的命令"的形状。
    tokio::task::spawn_blocking(move || -> Result<bool, String> {
        let mut extra = std::collections::HashMap::new();
        // 前端没显式给按钮文案（普通消息路径）时，按本机语言设置补：macOS 的 action 按钮
        // 是点击捕获的承重件，文案不能空。"跟随系统/未设置"一律回落中文（应用缺省语言）。
        let label = action_label.unwrap_or_else(|| {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            if crate::db::get_setting(&dbc, "language").as_deref() == Some("en-US") {
                "View".to_string()
            } else {
                "查看".to_string()
            }
        });
        extra.insert("action_label".to_string(), label);
        crate::notifications::show_click_if_enabled(
            &s,
            &title,
            &body,
            extra,
            sound,
            move || {
                crate::notifications::on_notification_clicked(
                    &click_app,
                    "chat",
                    Some(conv_id),
                    click_msg_id,
                    click_todo_id,
                )
            },
        )
    })
    .await
    .map_err(|e| format!("系统通知发送被线程池中断: {e}"))?
}

/// 设置页「发送测试通知」：忽略总开关（用户显式要试），但**如实返回失败原因**。
///
/// 为什么需要：Windows 上通知失败可能完全静默（未安装的 exe 没注册 AUMID、专注助手/勿扰、
/// 系统里把 Gosslan 的通知关了）。没有这个入口，用户只能描述"收不到"，我们无法判断是
/// 应用链路问题还是系统设置问题。
#[tauri::command(async)]
pub async fn send_test_notification(state: State<'_, Arc<AppState>>) -> Result<String, String> {
    let s = state.inner().clone();
    // 系统通知 API + 那条留痕的日志（落盘是同步 append）都在阻塞段里 ⇒ 进池（审计 R-18）。
    // 原来返回的是 `Result<String,String>`，搬池子后"被线程池中断"与"发送失败"两种错
    // 都仍然以 reject 回到前端，JS 侧形状不变。
    tokio::task::spawn_blocking(move || -> Result<String, String> {
        // 这一格**也要**先问权限：没授权时系统会「成功」地什么都不发，这个入口若不查，
        // 用户点完只看到「已发送」，更没法判断是应用链路还是系统设置的问题。
        if let Some(why) = crate::notifications::permission_blocked(&s) {
            s.logger.warn(
                "notify",
                format!("code=NOTIFY_PERMISSION_DENIED 测试通知未能发出：{why}"),
            );
            return Err(crate::error_codes::coded(
                crate::error_codes::NOTIFY_PERMISSION_DENIED,
                format!("{why}。{}", crate::notifications::platform_hint()),
            ));
        }
        match crate::notifications::show(
            &s.app,
            "Gosslan 测试通知",
            "如果你看到这条系统通知，说明通知链路正常。",
        ) {
            Ok(()) => {
                s.logger.info("notify", "测试通知已发送");
                Ok(crate::notifications::platform_hint().to_string())
            }
            Err(e) => {
                s.logger.warn("notify", format!("测试通知发送失败：{e}"));
                Err(crate::error_codes::coded_if_uncoded(
                    crate::error_codes::NOTIFY_SEND_FAILED,
                    format!("{e}。{}", crate::notifications::platform_hint()),
                ))
            }
        }
    })
    .await
    .map_err(|e| format!("测试通知被线程池中断: {e}"))?
}
