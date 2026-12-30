//! 系统托盘：关闭主窗口时隐藏到托盘，只有托盘菜单「退出」才真正退出。
//!
//! 设计：所有桌面端（Windows / macOS / Linux）统一行为——
//! - 点击窗口「×」：`prevent_close()` + 隐藏窗口，随后**销毁整棵 WebView2 进程树**，
//!   进程继续在后台运行（消息、发现、通知照常）；关窗静置只剩 Rust 宿主进程
//! - 点击托盘图标 / 菜单「显示主窗口」：窗口还在就恢复；已销毁就**重建主窗口**，
//!   前端重新加载后由 localStorage/后端恢复会话、草稿、未读与窗口几何
//! - 菜单「退出」：`app.exit(0)` 真正结束进程

use std::sync::Arc;

use crate::network::transport::{resolve_nickname, text_mentions_token};
use crate::protocol::current_app_version;
use tauri::{
    menu::{CheckMenuItemBuilder, MenuBuilder, MenuItemBuilder},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager, WindowEvent,
};

/// 主窗口标签（tauri.conf.json 中定义）。
pub const MAIN_WINDOW_LABEL: &str = "main";

/// 托盘图标 id（`build_tray` 创建时用的那个）。换图标 / 改 tooltip 都要按 id 找回来。
pub const TRAY_ID: &str = "gosslan-tray";

/// 最近一次角标读到的未读数：看门狗恢复 tooltip 时要回到同一份口径。
static LAST_UNREAD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// 托盘菜单文案（中英各一套）。菜单项 **id 稳定**，只有显示文案随语言变；
/// 事件分发仍按 `show / dnd / restart / quit`，不受翻译影响。
struct TrayMenuLabels {
    show: &'static str,
    dnd: &'static str,
    restart: &'static str,
    quit: &'static str,
}

fn tray_labels(zh: bool) -> TrayMenuLabels {
    if zh {
        TrayMenuLabels {
            show: "显示主窗口",
            dnd: "勿扰模式",
            restart: "重启",
            quit: "退出",
        }
    } else {
        TrayMenuLabels {
            show: "Show main window",
            dnd: "Do not disturb",
            restart: "Restart",
            quit: "Quit",
        }
    }
}

/// 托盘 tooltip 文案（用户 2026-11-25：把**用户名与版本号**也拼进来）。
///
/// 形如 `小院儿 · 阿东 · v7.2.10`；没起名时中间那段回落到副标题
/// （`局域网即时通讯`）。`unread > 0` 时再带条数 —— 红点只能表达"有"，
/// 条数只有文字能给。
///
/// 为什么把用户名放这里：托盘图标在系统里和一堆别的应用挤在一起，hover 是最短的
/// "这是哪个账号/哪个版本"确认路径；出问题时用户第一眼要能报出版本号。
///
/// 版本号取 `CARGO_PKG_VERSION`（与「关于」页 `get_app_version` 同一份），不读配置。
fn tray_tooltip(zh: bool, unread: u32, who: &str) -> String {
    tray_tooltip_with(zh, unread, who, current_app_version())
}

/// 纯函数版本（版本号显式传入，测试不必依赖当前 crate 版本）。
fn tray_tooltip_with(zh: bool, unread: u32, who: &str, version: &str) -> String {
    let app_name = if zh { "小院儿" } else { "Gosslan" };
    let subtitle = if zh {
        "局域网即时通讯"
    } else {
        "LAN Messenger"
    };
    let who = who.trim();
    let middle = if who.is_empty() { subtitle } else { who };
    let base = format!("{app_name} · {middle} · v{version}");
    if unread == 0 {
        return base;
    }
    if zh {
        format!("{base}（{unread} 条未读）")
    } else {
        format!("{base} ({unread} unread)")
    }
}

/// tooltip 里的用户名：内存里的**原始昵称**（空 = 还没起名，交给副标题）。
///
/// 不用 `self_display_name()`：那个在空昵称时会回落到「我 / Me」，
/// 托盘 hover 显示「小院儿 · 我 · v7.2.10」比副标题还费解。
fn tray_who(state: &crate::state::AppState) -> String {
    state
        .nickname
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// macOS **菜单栏（状态项）**上的未读数字（用户 2026-09-29 需求汇总五：
/// 「Mac 端顶部状态栏 / 菜单栏有未读消息时，增加数字提醒」）。
///
/// 只有 macOS 用它：Windows 的托盘没有"标题"这个概念（`set_title` 在 Windows 不支持），
/// 那边继续靠红点 + tooltip 条数；Linux 桌面环境大多也不显示标题。所以函数连同它的
/// 测试都挂在 `#[cfg(target_os = "macos")]` 上 —— 否则 Windows/Linux 那两条 CI 腿会把
/// 没人调用的它判成死代码，而 `clippy -- -D warnings` 直接失败（本文件 `dot` 模块
/// 那段注释记的就是同一个坑）。
///
/// `0` 返回 `None` = **把标题清空**，不是留着上一次的数字（Dock 角标已经踩过一次
/// "红点清了、数字还挂着"）。
#[cfg(target_os = "macos")]
fn tray_title(unread: u32) -> Option<String> {
    // 上限只是**位数**：菜单栏宽度有限，"1284" 会把别的状态项挤掉。
    // 超过就写 `99+` —— 宁可少说几位，也不许侵占别人的地盘。
    const TRAY_TITLE_CAP: u32 = 99;
    match unread {
        0 => None,
        n if n > TRAY_TITLE_CAP => Some(format!("{TRAY_TITLE_CAP}+")),
        n => Some(n.to_string()),
    }
}

/// 未读红点（**只有非 macOS 用得上**）。
///
/// 为什么把它整个收进一个模块：这份东西在 macOS 上完全不参与渲染（那边走 Dock 数字角标），
/// 若只给每个 const/fn 各挂一次 `#[cfg]`，漏掉任何一个都会变成 macOS 上的死代码 ——
/// 而 `cargo clippy -- -D warnings` 会因为死代码直接判失败。本地（Windows）与
/// `cargo test` 都看不出来，只有 CI 的 macOS 腿会红（2026-09-17 就是这样踩到的）。
/// 收成一个模块，出口就只有一处。
#[cfg(not(target_os = "macos"))]
mod dot {
    /// 未读红点颜色 = `#D43D43`（与样式表里的 `--gosslan-danger` 同一个值）。
    ///
    /// 这个值是**故意**与两处对齐的：
    /// - 本应用自己的未读徽标色 `--gosslan-danger` —— 托盘的点和应用内的红点必须是同一个红，
    ///   否则同屏对比就是两种红（用户 2026-09-17：「红点直接和微信靠拢」）。
    /// - 2026-09-26 那档 a11y（#86）把填充档压深到 `#d43d43` 以让白字达到 4.5:1，
    ///   **而这一侧当时没跟着改** ⇒ Windows 托盘的红点与应用内的徽标从此是两种红，
    ///   而这条测试只在**非 macOS** 编译（本地看不见），只有 CI 的 Windows 腿会红。
    ///   现在跟着样式表走：应用的徽标优先于「微信那个经典值」——同屏一致性才是这条的判据。
    ///
    /// ⚠️ 这里写死十六进制而不是读 CSS 变量：托盘图标是 **Rust 侧**画的，拿不到样式表。
    /// 改 `--gosslan-danger` 时这里要一起改（`unread_dot_is_the_app_badge_red` 测试会在色值
    /// 与样式表不一致时报错）。
    pub(super) const UNREAD_RED: (u8, u8, u8) = (0xCF, 0x35, 0x46);

    /// 红点几何：半径 = 最小边的 8.5%，圆心在 (82%, 18%)。
    ///
    /// **刻意画得小**：托盘图标最终只有 16~24px，红点占太大会变成"角上贴了块红膏药"，
    /// 而不是未读提示（第一版按 22% 画，实物糊住右上角，用户 2026-09-17 直接反馈"太丑了"，
    /// 第二版 10% 仍被要求再小一点 —— 现在是 8.5%，16px 图标上约 1.4px 半径）。
    const DOT_R_RATIO: f32 = 0.085;
    const DOT_CX_RATIO: f32 = 0.82;
    const DOT_CY_RATIO: f32 = 0.18;

    /// 白边外径 = 半径的 1.35 倍（约 1/3 半径宽的一圈白）。
    ///
    /// 为什么需要白边：托盘图标底色深浅不定，红点直接压在深色图标上会糊成一团。
    /// 但不能宽 —— 宽了红点反而变小、白圈喧宾夺主。
    const DOT_RING_RATIO: f32 = 1.35;

    /// 把 `color` 按覆盖率 `cov` 混到 `px` 上（straight-alpha 混合）。
    fn blend(px: [f32; 4], color: (u8, u8, u8), cov: f32) -> [f32; 4] {
        let inv = 1.0 - cov;
        [
            color.0 as f32 * cov + px[0] * inv,
            color.1 as f32 * cov + px[1] * inv,
            color.2 as f32 * cov + px[2] * inv,
            255.0 * cov + px[3] * inv,
        ]
    }

    /// 在应用图标右上角叠一个小未读红点（逐像素处理，不引入图像库）。
    ///
    /// 几何按图标**等比**算：图标本身多大都不用管 —— 系统还会再缩放一次，
    /// 等比画上去的红点跟着一起缩，视觉比例不变。
    ///
    /// 边缘按覆盖率做 1px 抗锯齿：不做的话缩到 16px 后圆点边缘会带毛刺，浅色任务栏上尤其明显。
    pub(super) fn with_unread_dot(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
        let mut out = rgba.to_vec();
        if out.len() < (width * height * 4) as usize {
            return out; // 数据长度不对（理论上不会）→ 原样返回，宁可不画也别越界
        }
        let min_side = width.min(height) as f32;
        let cx = width as f32 * DOT_CX_RATIO;
        let cy = height as f32 * DOT_CY_RATIO;
        let r = min_side * DOT_R_RATIO;
        let ring = r * DOT_RING_RATIO;
        // 距圆心 d 的像素被半径 rad 的圆覆盖多少：0=完全在外，1=完全在内，中间就是边缘那一圈。
        let coverage = |d: f32, rad: f32| (rad + 0.5 - d).clamp(0.0, 1.0);
        for y in 0..height {
            for x in 0..width {
                let dx = x as f32 + 0.5 - cx;
                let dy = y as f32 + 0.5 - cy;
                let d = (dx * dx + dy * dy).sqrt();
                let red = coverage(d, r);
                let white = (coverage(d, ring) - red).max(0.0);
                if red <= 0.0 && white <= 0.0 {
                    continue; // 绝大多数像素走这里 —— 一个都不碰
                }
                let i = ((y * width + x) * 4) as usize;
                let mut px = [
                    out[i] as f32,
                    out[i + 1] as f32,
                    out[i + 2] as f32,
                    out[i + 3] as f32,
                ];
                // 顺序不能反：先白边打底、再红点盖上去，否则白边会啃掉红点一圈。
                if white > 0.0 {
                    px = blend(px, (255, 255, 255), white);
                }
                if red > 0.0 {
                    px = blend(px, UNREAD_RED, red);
                }
                out[i] = px[0].round() as u8;
                out[i + 1] = px[1].round() as u8;
                out[i + 2] = px[2].round() as u8;
                out[i + 3] = px[3].round() as u8;
            }
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// 托盘红点必须与应用内的未读徽标**同一个红**（用户 2026-09-17：红点要和微信靠拢）。
        #[test]
        fn unread_dot_is_the_app_badge_red() {
            let css = include_str!("../../src/style.css");
            assert!(
                css.contains("--gosslan-danger: #cf3546"),
                "样式表里的未读红改了？本测试与 UNREAD_RED 要一起更新"
            );
            assert_eq!(
                UNREAD_RED,
                (0xCF, 0x35, 0x46),
                "托盘红点必须等于 --gosslan-danger（#cf3546）"
            );
        }

        /// 红点必须是**小红点**：右上角、圆心是红的、面积很小、其余像素一个都不许动。
        /// 面积上限这条是用户 2026-09-17 的反馈固化下来的（第一版 22% 被评「太丑」）。
        #[test]
        fn unread_dot_is_small_and_lands_top_right() {
            const W: u32 = 32;
            const H: u32 = 32;
            let base = vec![9u8; (W * H * 4) as usize];
            let out = with_unread_dot(&base, W, H);
            assert_eq!(
                out.len(),
                base.len(),
                "长度必须不变（托盘图标按这个长度解析）"
            );
            let px = |x: u32, y: u32| {
                let i = ((y * W + x) * 4) as usize;
                (out[i], out[i + 1], out[i + 2], out[i + 3])
            };
            // 圆心 = (W×0.82, H×0.18) ⇒ 该像素（26, 6）完全落在红点内部
            assert_eq!(
                px(26, 6),
                (UNREAD_RED.0, UNREAD_RED.1, UNREAD_RED.2, 255),
                "圆心附近必须是纯未读红"
            );
            assert_eq!(px(0, 0), (9, 9, 9, 9), "左上角不该被碰");
            assert_eq!(px(0, H - 1), (9, 9, 9, 9), "左下角不该被碰");
            assert_eq!(px(W - 1, H - 1), (9, 9, 9, 9), "右下角不该被碰");
            assert_eq!(
                px(W - 1, 0),
                (9, 9, 9, 9),
                "右上角尖上也不该被碰（红点要留边）"
            );
            let changed = (0..(W * H))
                .filter(|i| out[(*i * 4) as usize] != base[(*i * 4) as usize])
                .count();
            let ratio = changed as f32 / (W * H) as f32;
            assert!(
                ratio < 0.08,
                "红点（含白边与抗锯齿）占图标面积应 < 8%，实测 {:.1}%",
                ratio * 100.0
            );
        }

        /// 边缘必须有抗锯齿：整图里存在既不是底色、也不是纯白、也不是纯红的像素。
        #[test]
        fn unread_dot_edges_are_antialiased() {
            const W: u32 = 64;
            const H: u32 = 64;
            let base = vec![9u8; (W * H * 4) as usize];
            let out = with_unread_dot(&base, W, H);
            let midtones = (0..(W * H))
                .filter(|i| {
                    let v = out[(*i * 4) as usize];
                    v != 9 && v != 255 && v != UNREAD_RED.0
                })
                .count();
            assert!(midtones > 0, "圆点边缘应出现混合色（否则就是硬边）");
        }

        /// 输入长度不对时原样返回：宁可不画，也不能越界写（崩溃级缺陷）。
        #[test]
        fn malformed_buffer_is_returned_as_is() {
            let short = vec![1u8; 10];
            assert_eq!(with_unread_dot(&short, 32, 32), short);
        }
    }
}
/// 托盘图标**只许在「有未读 ↔ 无未读」翻转时**重设。
///
/// 为什么这不是微优化而是止血：未读 3→4 时红点图是**同一张**，可旧写法每次调用都重跑一遍整张图标的
/// 逐像素混合再 `set_icon`。Windows 侧 `set_icon` = 新建一枚 `HICON` + `Shell_NotifyIconW`，而
/// `tray-icon` 在 `Shell_NotifyIconW` 失败时**早退、跳过后面那次 `DestroyIcon`** ⇒ 句柄只增不减。
/// 图标/窗口这类对象走**每会话共享的桌面堆** —— 「整晚只开着不操作不崩、收发时才崩、还会带走别家
/// WebView2」这个形状里，这是唯一一条**按消息数增长**的通道，先把它掐掉（用户 2026-10-16 的观察）。
///
/// `last_applied` = 上一次**成功**落地的状态；`None` 表示还没设过 ⇒ 第一次必须设
/// （建托盘时给的是无红点原图，之后要有一个确定的基准，不能假设系统里那张是哪一种）。
///
/// ⚠️ macOS 不改托盘图标（那侧红点不符合平台习惯）⇒ 这个符号在 mac 的编译面里没人调。
/// 这里用 `cfg_attr(allow(dead_code))` 而不是整块 `#[cfg]` 掉：**代码与用例在所有平台都编译**，
/// mac 本地每次 `cargo test` 都判得住这一格（形状同 `user_dirs.rs` 里那条反向写法）。
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn tray_icon_refresh(last_applied: Option<bool>, unread_nonzero: bool) -> Option<bool> {
    if last_applied == Some(unread_nonzero) {
        None
    } else {
        Some(unread_nonzero)
    }
}

/// 上一次成功落地的托盘图标状态：0=没设过，1=无红点，2=带红点。
#[cfg_attr(target_os = "macos", allow(dead_code))]
static TRAY_ICON_STATE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// 更新未读提醒：托盘红点 + tooltip 条数 + Dock / 启动器角标。
///
/// 这几件事一起做，是因为它们**表达同一件事**（还有未读），分几处状态就会漂移：
/// 用户报过"红点清了但 Dock 上还挂着 3"。
///
/// 平台分工（都由 Tauri/tao 提供，无新增依赖）：
/// - **Windows**：托盘图标叠**小红点**（见 `DOT_R_RATIO`）+ tooltip 带条数。
///   ⚠️ 刻意**不用** `set_overlay_icon`（任务栏按钮覆盖图标）：它在任务栏上是一整块纯红
///   圆盘、直接压住应用图标，实物很难看（2026-09-17 用户反馈"太丑了"，已撤掉）。
///   任务栏那侧已经有窗口闪烁（`request_attention`）负责提醒，不需要再叠一张图。
/// - **macOS**：Dock 数字角标走 `set_badge_label`（系统原生渲染，数字比红点信息量大）；
///   托盘图标保持不变（macOS 把托盘图标换成红点不符合平台习惯）。
/// - **Linux**：`set_badge_count`（Unity 系启动器支持，其它桌面环境静默忽略）。
///
/// 幂等、可重复调用；失败一律静默（角标只是锦上添花，不该影响聊天）。
pub fn set_unread_badge<R: tauri::Runtime>(app: &tauri::AppHandle<R>, unread: u32) {
    LAST_UNREAD.store(unread, std::sync::atomic::Ordering::Relaxed);
    // 未读清零 ⇒ 正在跑的那一轮闪烁立刻收手（没有"还有未读"这件事了，再闪没有意义，
    // 而且会和下面的图标落位抢同一张图）。未读**增加**时不打断：那时的闪烁正是要给
    // 用户看的，让它在 300ms 去抖之后照旧跑完。
    if unread == 0 {
        FLASH_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
    let st = app.state::<Arc<crate::state::AppState>>();
    let zh = st.is_zh();
    let who = tray_who(st.inner().as_ref());
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_tooltip(Some(tray_tooltip(zh, unread, &who)));
        // macOS：菜单栏直接印数字（托盘图标本身保持原样，那侧的红点不符合平台习惯）。
        #[cfg(target_os = "macos")]
        {
            let _ = tray.set_title(tray_title(unread).as_deref());
        }
        #[cfg(not(target_os = "macos"))]
        {
            let last = match TRAY_ICON_STATE.load(std::sync::atomic::Ordering::Relaxed) {
                1 => Some(false),
                2 => Some(true),
                _ => None,
            };
            // 只有「有/无未读」翻转才动图标；条数已经由上面那次 tooltip 表达了。
            if let Some(with_dot) = tray_icon_refresh(last, unread != 0) {
                let icon = app.default_window_icon().map(|base| {
                    if with_dot {
                        tauri::image::Image::new_owned(
                            dot::with_unread_dot(base.rgba(), base.width(), base.height()),
                            base.width(),
                            base.height(),
                        )
                    } else {
                        base.clone()
                    }
                });
                if let Some(icon) = icon {
                    // 只在**成功**时记基准：设失败就留在旧状态，下一次未读变化还会再来一遍
                    // —— 否则一次失败会把图标永久钉在错的那一张上（红点清了但图上还挂着）。
                    if tray.set_icon(Some(icon)).is_ok() {
                        TRAY_ICON_STATE.store(
                            if with_dot { 2 } else { 1 },
                            std::sync::atomic::Ordering::Relaxed,
                        );
                    }
                }
            }
        }
    }

    // Dock（macOS）/ 启动器（Linux）角标。Windows 侧没有等价的"小角标"API（见上），
    // 所以整块都不编译，也就不会有多余的窗口查询。
    #[cfg(not(target_os = "windows"))]
    {
        let Some(win) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
            return;
        };
        #[cfg(target_os = "macos")]
        {
            let label = (unread > 0).then(|| unread.to_string());
            let _ = win.set_badge_label(label);
        }
        #[cfg(not(target_os = "macos"))]
        {
            let count = (unread > 0).then_some(unread as i64);
            let _ = win.set_badge_count(count);
        }
    }
}

/// 看门狗用：卡死时把提示写进托盘 tooltip；恢复时回到"未读数"口径（不能留下
/// "界面无响应"的旧字）。`try_state` 是因为看门狗可能在 `manage` 之前就跑到这里。
pub fn set_watchdog_tooltip<R: tauri::Runtime>(app: &tauri::AppHandle<R>, stalled: Option<&str>) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    match stalled {
        Some(text) => {
            let _ = tray.set_tooltip(Some(text));
        }
        None => {
            let st = app.try_state::<Arc<crate::state::AppState>>();
            let zh = st.as_ref().map(|s| s.is_zh()).unwrap_or(true);
            let who = st
                .as_ref()
                .map(|s| tray_who(s.inner().as_ref()))
                .unwrap_or_default();
            let text = tray_tooltip(
                zh,
                LAST_UNREAD.load(std::sync::atomic::Ordering::Relaxed),
                &who,
            );
            let _ = tray.set_tooltip(Some(text));
        }
    }
}

/// 一次闪烁的开关计划：`true` = 带未读红点。**纯函数**，便于把"几个来回、先亮后灭"
/// 钉成判据（真跑要一个托盘运行时，那一层只能靠人眼）。
///
/// 为什么成对收尾（最后一步是灭）：闪烁结束的那一刻图标由 `stop_flash` / 收尾逻辑
/// 按**真实未读数**落回，不看这里 —— 但计划本身必须是"亮→灭"的整数个来回，
/// 否则视觉上是一次残闪。
#[cfg_attr(target_os = "macos", allow(dead_code))]
fn flash_plan(rounds: usize) -> Vec<bool> {
    (0..rounds.saturating_mul(2)).map(|i| i % 2 == 0).collect()
}

/// 闪烁几个来回（用户 2026-11-21 拍板「要闪」）。6 个来回 ≈ 5.4s。
#[cfg_attr(target_os = "macos", allow(dead_code))]
const FLASH_ROUNDS: usize = 6;

/// 每次切换的间隔（ms）：比 Windows 默认的任务栏闪烁慢一点，看得清、又不至于像卡住。
#[cfg_attr(target_os = "macos", allow(dead_code))]
const FLASH_STEP_MS: u64 = 450;

/// 闪烁代号：每次启动/取消都 +1，后台线程只在代号没变时继续。
static FLASH_GEN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// 把托盘图标设成「原图 / 带红点」，并回报是否真的设上了。
#[cfg(not(target_os = "macos"))]
fn apply_tray_icon<R: tauri::Runtime>(
    tray: &tauri::tray::TrayIcon<R>,
    plain: &[u8],
    dotted: &[u8],
    w: u32,
    h: u32,
    with_dot: bool,
) -> bool {
    let rgba = if with_dot {
        dotted.to_vec()
    } else {
        plain.to_vec()
    };
    tray.set_icon(Some(tauri::image::Image::new_owned(rgba, w, h)))
        .is_ok()
}

/// 按**真实未读数**把图标落回正确的那一张（闪烁收手 / 被打断 / 未读清零都走它）。
#[cfg(not(target_os = "macos"))]
fn restore_tray_icon<R: tauri::Runtime>(
    tray: &tauri::tray::TrayIcon<R>,
    plain: &[u8],
    dotted: &[u8],
    w: u32,
    h: u32,
) {
    let with_dot = LAST_UNREAD.load(std::sync::atomic::Ordering::Relaxed) > 0;
    if apply_tray_icon(tray, plain, dotted, w, h, with_dot) {
        TRAY_ICON_STATE.store(
            if with_dot { 2 } else { 1 },
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}

/// 新消息到达时**闪托盘图标**（用户 2026-11-21：「右下角那个图标要闪」）。
///
/// ## 为什么闪的是托盘图标
/// 任务栏侧本来就有 `request_attention`（Windows 上是 `Critical`，闪到用户点为止）。
/// 但关窗口是"隐藏到托盘"（`prevent_close` + `hide`）—— 窗口一隐藏，任务栏上就没有
/// 按钮可闪，那条链在这次场景里是空的。托盘图标是唯一还在的那张"脸"。
///
/// ## 为什么不满足于现成的红点
/// `set_unread_badge` 的红点回答"还有多少没读"（常亮）；闪烁回答"**刚刚**来了一条"。
/// 两件事：红点一直在，闪只亮这一次。
///
/// ## 纪律
/// · 只在**窗口不可见或未聚焦**时闪（调用点判，见 `commands::request_attention`）；
/// · 闪完落回"有未读"的真实状态，绝不停在熄灭那一帧；
/// · 用户回来（显示窗口）、未读清零、或下一次闪烁 ⇒ 代号 +1，上一轮立刻收手；
/// · ⚠️ Windows 上 `set_icon` = 新建 HICON + `Shell_NotifyIconW`，条数要克制：
///   一轮 12 次，前端通知本身已按 1.5s 去抖合批（见 `notifications.ts`）。
#[cfg(not(target_os = "macos"))]
pub fn flash_unread<R: tauri::Runtime + 'static>(app: &tauri::AppHandle<R>) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let Some(base) = app.default_window_icon() else {
        return;
    };
    let (w, h) = (base.width(), base.height());
    let plain = base.rgba().to_vec();
    let dotted = dot::with_unread_dot(&plain, w, h);
    let gen = FLASH_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    let spawned = std::thread::Builder::new()
        .name("tray-flash".to_string())
        .spawn(move || {
            for with_dot in flash_plan(FLASH_ROUNDS) {
                if FLASH_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen {
                    return; // 用户已经回来了 / 又来了新的一轮
                }
                let _ = apply_tray_icon(&tray, &plain, &dotted, w, h, with_dot);
                // ⚠️ 写完**再验一次**：`stop_flash` / 未读清零可能正好落在"检查"与
                // `set_icon` 之间 —— 那一帧会把刚归位的图标又画成闪烁帧（未读 0 却留红点）。
                if FLASH_GEN.load(std::sync::atomic::Ordering::SeqCst) != gen {
                    restore_tray_icon(&tray, &plain, &dotted, w, h);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(FLASH_STEP_MS));
            }
            // 收尾：回到"未读仍在"的真实状态（熄灭那一帧绝不能留在托盘上）。
            if FLASH_GEN.load(std::sync::atomic::Ordering::SeqCst) == gen {
                restore_tray_icon(&tray, &plain, &dotted, w, h);
            }
        });
    if let Err(e) = spawned {
        // 起不了线程不影响提醒：红点已经由 set_unread_badge 设上了。
        eprintln!("[tray] 闪烁线程起不来（退化为常亮红点）: {e}");
    }
}

/// 取消正在跑的闪烁，并**按真实未读数**把图标落回正确的那一张。
///
/// 只 +1 代号是不够的：线程可能正好停在"熄灭"那一帧返回，托盘上就会留下一个
/// 没有红点、但其实还有未读的图标 —— 用户 2026-09-17 报过一模一样的形状
/// （"红点清了但数字还挂着"的反向版）。
#[cfg(not(target_os = "macos"))]
pub fn stop_flash<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    FLASH_GEN.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let Some(base) = app.default_window_icon() else {
        return;
    };
    let (w, h) = (base.width(), base.height());
    let plain = base.rgba().to_vec();
    let dotted = dot::with_unread_dot(&plain, w, h);
    restore_tray_icon(&tray, &plain, &dotted, w, h);
}

/// macOS：托盘图标不参与未读表达（那边走 Dock 数字角标），闪烁按平台习惯不做。
#[cfg(target_os = "macos")]
pub fn flash_unread<R: tauri::Runtime + 'static>(_app: &tauri::AppHandle<R>) {}

/// macOS 侧同上：没有闪烁，也就没有"取消闪烁"。
#[cfg(target_os = "macos")]
pub fn stop_flash<R: tauri::Runtime>(_app: &tauri::AppHandle<R>) {}

/// 重建主窗口时互斥：托盘/通知/单实例可能同时叫起，只允许建一扇。
static MAIN_CREATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 主窗口已被本进程主动回收（关窗进托盘、WebView 树已销毁）⇒ 进程要驻留托盘。
/// Tauri 在最后一个窗口关闭时会发 `ExitRequested { code: None }`；此时必须拦下退出。
static MAIN_RECLAIMED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn background_notice_owner(app: &tauri::AppHandle) -> bool {
    crate::commands::main_notifications_backend()
        || (MAIN_RECLAIMED.load(std::sync::atomic::Ordering::SeqCst)
            && app.get_webview_window(MAIN_WINDOW_LABEL).is_none())
}

/// `ExitRequested { code: None }` 是否应当拦下：托盘还在，且主窗口是**我们主动回收的**
/// （不是启动失败、不是用户从系统会话里结束应用）。`code: Some(_)`（托盘「退出」/ 重启）
/// 一律不拦 —— 那两条路自己负责退出。
pub fn should_stay_in_tray(app: &tauri::AppHandle) -> bool {
    // ⚠️ 不要再检查 `get_webview_window(MAIN) .is_none()`：ExitRequested 由
    // `TaoWindowEvent::Destroyed` 触发时，窗口可能还没从 Tauri 的 webview_windows 表里摘掉
    // （2026-12-16 实测：带上这条判断会在重建重负载窗口时漏拦 → 事件循环退出、进程悬空挂死）。
    // MAIN_RECLAIMED 只在「用户关窗进托盘」期间为真，重建/销毁失败都会清掉。
    MAIN_RECLAIMED.load(std::sync::atomic::Ordering::SeqCst) && app.tray_by_id(TRAY_ID).is_some()
}

/// 重建主窗口（与 `tauri.conf.json` 里的 main 窗口同一份参数）。
///
/// ⚠️ 必须在**工作线程**上调用 builder：Windows 上 WebView2 创建会在调用线程泵消息，
/// 主线程（托盘/菜单/IPC 回调）上同步创建会重入事件循环（同 `commands/logs.rs::ensure_aux_window`
/// 的教训）。本文件的调用点都经 [`recreate_main_window`] 里的 `spawn` 落到工作线程。
fn build_main_window(app: &tauri::AppHandle) -> tauri::Result<tauri::WebviewWindow> {
    tauri::WebviewWindowBuilder::new(
        app,
        MAIN_WINDOW_LABEL,
        tauri::WebviewUrl::App("index.html".into()),
    )
    .title("Gosslan")
    .inner_size(1000.0, 680.0)
    .min_inner_size(360.0, 640.0)
    .center()
    .resizable(true)
    .fullscreen(false)
    .decorations(false)
    .transparent(false)
    .shadow(true)
    // 首帧兜底底色与 `tauri.conf.json` / `--gosslan-app-bg` 同源（WINDOW_BG_LIGHT）；
    // 暗色由前端 `focus_window` 在 show 之前按主题覆盖（与冷启动同一条路径）。
    .background_color(crate::WINDOW_BG_LIGHT)
    .visible(false)
    .accept_first_mouse(true)
    .build()
}

/// 重建后补上初始启动时对主窗口做过的系统外观设置（DWM 圆角 / macOS 原生标题栏）。
fn decorate_main_window(app: &tauri::AppHandle, win: &tauri::WebviewWindow) {
    let w = win.clone();
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Err(e) = crate::window_chrome::apply(&w) {
            if let Some(state) = a.try_state::<Arc<crate::state::AppState>>() {
                state
                    .logger
                    .warn("window", format!("系统圆角不可用（按直角降级）: {e}"));
            }
        }
        #[cfg(target_os = "macos")]
        {
            if let Err(e) = w.set_closable(true) {
                if let Some(state) = a.try_state::<Arc<crate::state::AppState>>() {
                    state
                        .logger
                        .warn("window", format!("恢复 macOS Cmd+W 关闭能力失败: {e}"));
                }
            }
            crate::macos_window::use_native_titlebar(&w);
        }
    });
}

/// 主窗口不存在时在后台工作线程重建。
fn recreate_main_window(app: &tauri::AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let _guard = MAIN_CREATE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        if app.get_webview_window(MAIN_WINDOW_LABEL).is_some() {
            return;
        }
        match build_main_window(&app) {
            Ok(win) => {
                MAIN_RECLAIMED.store(false, std::sync::atomic::Ordering::SeqCst);
                install_close_to_tray_for(&app, &win);
                if let Some(state) = app.try_state::<Arc<crate::state::AppState>>() {
                    // 新页面重新加载前没有渲染层心跳：把上一扇窗的旧心跳清掉，
                    // 看门狗在首拍到达前不会把加载耗时误判成「界面卡死」（同冷启动口径）。
                    state
                        .ui_heartbeat_ms
                        .store(0, std::sync::atomic::Ordering::SeqCst);
                    state
                        .ui_main_generation
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    crate::watchdog::attach_window_event_probe(&app, state.inner());
                }
                decorate_main_window(&app, &win);
                if let Some(state) = app.try_state::<Arc<crate::state::AppState>>() {
                    state.logger.info(
                        "window",
                        "code=MAIN_WINDOW_RECREATED 主窗口已按托盘/通知重新创建",
                    );
                }
                // 首屏仍由前端挂载后 `focus_window` 显示（与冷启动同一条防白闪路径）；
                // 前端若 4s 内没显示（初始化异常等）兜底显示，不与冷启动的兜底抢焦点。
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                    if let Some(w) = handle.get_webview_window(MAIN_WINDOW_LABEL) {
                        if matches!(w.is_visible(), Ok(false)) {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                });
            }
            Err(e) => {
                if let Some(state) = app.try_state::<Arc<crate::state::AppState>>() {
                    state.logger.warn(
                        "window",
                        format!("code=MAIN_WINDOW_RECREATE_FAILED error={e} —— 主窗口重建失败"),
                    );
                }
            }
        }
    });
}

/// 唤起主窗口（取消最小化 → 显示 → 聚焦）；主窗口已被销毁（关窗回收 WebView）时会重建。
///
/// 返回值：`true` = 本次触发了重建（窗口尚在重建中）。调用方据此把要发给前端的 UI 意图
/// 暂存到 `pending_ui`，等前端就绪后补执行 —— 新建的 WebView 还来不及注册监听，
/// 立刻 emit 会永久丢失（点通知/托盘却没跳转的真机形状）。
pub fn show_main_window(app: &tauri::AppHandle) -> bool {
    if let Some(win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        // 窗口还在（被显示回来时回收任务看到可见会自行放弃）：驻留标记回落为 false。
        MAIN_RECLAIMED.store(false, std::sync::atomic::Ordering::SeqCst);
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        // 用户回来了 ⇒ 闪烁立刻收手（并落回真实未读状态）。
        stop_flash(app);
        return false;
    }
    if app.try_state::<Arc<crate::state::AppState>>().is_none() {
        return false;
    }
    recreate_main_window(app);
    stop_flash(app);
    true
}

// 主 WebView 回收后，前端的通知队列和角标监听都不存在。仅在此期间接管。
fn install_background_notices(app: &tauri::AppHandle) {
    use tauri::Listener;
    let handle = app.clone();
    let recent = Arc::new(std::sync::Mutex::new(std::collections::HashMap::<
        String,
        std::time::Instant,
    >::new()));
    app.listen("message-received", move |event| {
        if !background_notice_owner(&handle) {
            return;
        }
        #[derive(serde::Deserialize)]
        struct Notice {
            msg_id: String,
            conv_id: String,
            sender_id: String,
            kind: String,
            content: String,
            ts: i64,
            origin_ts: Option<i64>,
            delivery: Option<String>,
            mention_ids: Option<Vec<String>>,
        }
        let Ok(n) = serde_json::from_str::<Notice>(event.payload()) else {
            return;
        };
        let app = handle.clone();
        let recent = recent.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let state = app.state::<Arc<crate::state::AppState>>();
            // 机器人消息有自己的摘要/免打扰通道；前端主路径也从不把它们交给 maybeNotify。
            if n.sender_id == state.device_id || n.conv_id.starts_with("bot:") {
                return;
            }
            let me = state.device_id.clone();
            let (count, muted, todo_facts) = {
                let db = state.db.lock().unwrap_or_else(|e| e.into_inner());
                let Ok(Some(row)) = crate::db::message_receipt_identity(&db, &n.msg_id) else {
                    return;
                };
                if row.conv_id != n.conv_id
                    || row.sender_id != n.sender_id
                    || !matches!(crate::db::get_conversation(&db, &n.conv_id), Some(c) if c.unread > 0)
                {
                    return;
                }
                let count: u32 = db
                    .query_row(
                        "SELECT COALESCE(SUM(unread),0) FROM conversations",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap_or(1);
                let muted = n.conv_id.strip_prefix("group:").is_some_and(|id| {
                    crate::db::get_setting(&db, "group_dnd")
                        .and_then(|v| serde_json::from_str::<serde_json::Value>(&v).ok())
                        .is_some_and(|v| v[id] == true)
                });
                let todo_facts = if n.kind == "todo" {
                    Some(background_todo_facts(&n.content, &me))
                } else {
                    None
                };
                (count, muted, todo_facts)
            };
            if !background_notice_owner(&app) {
                return;
            }
            set_unread_badge(&app, count);
            let mentioned = (match n.mention_ids.as_ref() {
                Some(ids) => ids.contains(&me),
                None if n.kind == "text" => {
                    let name = resolve_nickname(state.inner().as_ref(), &n.sender_id);
                    !name.trim().is_empty()
                        && text_mentions_token(&n.content, name.trim())
                }
                None => false,
            }) || todo_facts.as_ref().is_some_and(|f| f.mentioned);
            let urgent = n.kind == "announcement"
                || todo_facts.as_ref().is_some_and(|f| f.urgent);
            let concerns = match &todo_facts {
                Some(facts) => facts.concerns,
                None => true,
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            if stale_todo_notice(
                &n.kind,
                n.delivery.as_deref(),
                n.origin_ts,
                n.ts,
                now,
            ) {
                return;
            }
            if !background_alert(
                state.notify_enabled_cached(),
                &n.kind,
                muted,
                mentioned,
                urgent,
                concerns,
            ) {
                return;
            }
            if !background_notice_owner(&app) {
                return;
            }
            {
                let mut map = recent.lock().unwrap_or_else(|e| e.into_inner());
                map.retain(|_, at| at.elapsed() < std::time::Duration::from_secs(30));
                if map.insert(n.msg_id.clone(), std::time::Instant::now()).is_some() {
                    return;
                }
            }
            flash_unread(&app);
            let click = app.clone();
            let (body, action) = if state.is_zh() {
                ("收到新消息，点击查看", "查看")
            } else {
                ("New message. Click to view.", "View")
            };
            let _ = crate::notifications::show_click_if_enabled(
                &state,
                "Gosslan",
                body,
                std::collections::HashMap::from([("action_label".to_owned(), action.to_owned())]),
                // 强提醒声音只属于 remind；普通消息不能因为 remind_sound 默认开而响。
                false,
                move || {
                    crate::notifications::on_notification_clicked(
                        &click,
                        "chat",
                        Some(n.conv_id),
                        Some(n.msg_id),
                        None,
                    )
                },
            );
        });
    });
}

struct BackgroundTodoFacts {
    concerns: bool,
    mentioned: bool,
    urgent: bool,
}

/// 与前端 `todoCardConcernsMe` / `todoMentionsMe` 同口径：
/// 只通知创建人、被指派人、负责人、验收人；被指派人同时算「@ 我」。
fn background_todo_facts(content: &str, me: &str) -> BackgroundTodoFacts {
    if me.is_empty() {
        return BackgroundTodoFacts {
            concerns: true,
            mentioned: false,
            urgent: false,
        };
    }
    match serde_json::from_str::<crate::protocol::TodoPayload>(content) {
        Ok(todo) => {
            let mentioned = todo.assignees.iter().any(|id| id == me);
            BackgroundTodoFacts {
                concerns: todo.creator == me
                    || mentioned
                    || todo.owner_id.as_deref() == Some(me)
                    || todo.reviewer_ids.iter().any(|id| id == me),
                mentioned,
                urgent: todo.priority == "high",
            }
        }
        // 与前端一致：读不出载荷时宁可多提醒，不静默吞掉。
        Err(_) => BackgroundTodoFacts {
            concerns: true,
            mentioned: false,
            urgent: false,
        },
    }
}

fn background_alert(
    enabled: bool,
    kind: &str,
    muted: bool,
    mentioned: bool,
    urgent: bool,
    concerns: bool,
) -> bool {
    enabled
        && concerns
        && !crate::protocol::is_non_notifying_kind(kind)
        && (!muted || mentioned || urgent)
}

/// 与前端 `isStaleTodoEvent` 同口径：只有任务事件在 backfill 陈旧时静默，
/// 普通消息即使来自旧版本（没有 origin_ts，映射成 backfill）也必须提醒。
fn stale_todo_notice(
    kind: &str,
    delivery: Option<&str>,
    origin_ts: Option<i64>,
    ts: i64,
    now: i64,
) -> bool {
    const TODO_NOTIFY_MAX_AGE_MS: i64 = 10 * 60 * 1000;
    if !matches!(kind, "todo" | "todo_update" | "todo_reply") || delivery == Some("live") {
        return false;
    }
    let reference = match (delivery, origin_ts) {
        (Some("backfill"), Some(origin)) if origin > 0 => origin,
        _ => ts,
    };
    now.saturating_sub(reference) > TODO_NOTIFY_MAX_AGE_MS
}

#[test]
fn reclaimed_window_obeys_notification_preferences() {
    assert!(background_alert(true, "text", false, false, false, true));
    assert!(!background_alert(false, "text", false, true, true, true));
    assert!(!background_alert(true, "text", true, false, false, true));
    assert!(background_alert(true, "text", true, true, false, true));
    assert!(background_alert(
        true,
        "announcement",
        true,
        false,
        true,
        true
    ));
    assert!(!background_alert(true, "text", false, false, false, false));
    assert!(!background_alert(true, "remind", false, true, true, true));
}

#[test]
fn background_notice_task_gates_match_frontend() {
    let todo = |creator: &str, assignees: &[&str], priority: &str| {
        serde_json::json!({
            "todo_id": "t1",
            "title": "x",
            "creator": creator,
            "assignees": assignees,
            "priority": priority,
        })
        .to_string()
    };
    let mine = background_todo_facts(&todo("bob", &["me"], "normal"), "me");
    assert!(mine.concerns && mine.mentioned && !mine.urgent);
    let others = background_todo_facts(&todo("bob", &["carol"], "normal"), "me");
    assert!(!others.concerns);
    let malformed = background_todo_facts("{", "me");
    assert!(malformed.concerns, "读不出载荷不能静默吞通知");
    let urgent = background_todo_facts(&todo("bob", &["me"], "high"), "me");
    assert!(urgent.urgent);
}

#[test]
fn background_notice_staleness_matches_frontend() {
    let now = 1_000_000_000;
    let old = now - 20 * 60 * 1000;
    // 普通消息：无论 live / backfill / 没有 deliver 标记，都不能被丢掉。
    assert!(!stale_todo_notice(
        "text",
        Some("backfill"),
        Some(old),
        old,
        now
    ));
    assert!(!stale_todo_notice("text", Some("backfill"), None, old, now));
    // 任务事件：只有 backfill 且陈旧才静默。
    assert!(stale_todo_notice(
        "todo",
        Some("backfill"),
        Some(old),
        now,
        now
    ));
    assert!(!stale_todo_notice(
        "todo",
        Some("live"),
        Some(old),
        now,
        now
    ));
}

/// 安装托盘图标与「关闭到托盘」行为。
///
/// 容错：托盘创建失败时**不拦截关闭**（保持系统默认退出行为），
/// 避免出现「窗口关不掉、又没有托盘可恢复」的死角。
/// 容错：托盘创建失败时**不拦截关闭**（保持系统默认退出行为），
/// 也**绝不把 Err 交回 setup** —— setup 返回 Err 在 Tauri 里会变成框架 panic，
/// release 的 `panic = "abort"` 直接把进程带走（"打开就闪退"）。
/// 这里恒返回 `()`，失败只留一行 stderr。
pub fn setup(app: &tauri::AppHandle) {
    let state = app.state::<Arc<crate::state::AppState>>();
    match build_tray(app, &state) {
        Ok(()) => {
            install_background_notices(app);
            install_close_to_tray(app);
        }
        Err(e) => {
            eprintln!("[tray] 系统托盘初始化失败，关闭窗口将直接退出应用：{e}");
        }
    }
}

/// 托盘「勿扰」勾选态 = 通知总开关取反，取的是**库里的真实值**。
///
/// 建菜单与「落库失败后把勾选拉回来」必须用同一个口径 —— 否则回滚会回滚到另一份
/// 记忆里的值，而不是文件里的值。
fn dnd_checked_from_db(conn: &rusqlite::Connection) -> bool {
    !crate::db::get_config_bool(conn, "notify_enabled", true)
}

/// 勿扰切换成功后要做的两件事（内存缓存 + 广播），以及失败后的回滚/留痕。
///
/// 抽成 trait 只为**可测**：真实实现由 [`AppDndEffects`] 接到 `AppState` 与托盘；
/// 测试实现只记调用次数，从而能断言"落库失败时缓存与广播一次都没有发生"。
trait DndEffects {
    /// 落库成功：同步内存里的通知总开关缓存。
    fn cache_notify_enabled(&self, on: bool);
    /// 落库成功：广播 `settings-changed`（`origin` 固定为哨兵 `tray`）。
    fn broadcast_notify_enabled(&self, on: bool);
    /// 落库失败：按库里的真实值重建菜单，把 CheckMenuItem 的勾选拉回去。
    fn rollback_menu(&self);
    /// 落库失败：留痕。
    fn warn_write_failed(&self, err: &rusqlite::Error);
}

/// 勿扰切换的控制流：**先落库，成功才动缓存与广播；失败只回滚菜单**。
///
/// `write` 由调用方提供（生产里它会取 db 锁、释放后再回来），这样本函数只在锁**之外**
/// 调副作用 —— `rollback_menu` 自己还要读库，若仍持锁会直接死锁。
/// 返回 `Some(next)` = 已落库并已刷新缓存/广播；`None` = 落库失败、已回滚。
fn commit_dnd_toggle<W>(next: bool, write: W, effects: &dyn DndEffects) -> Option<bool>
where
    W: FnOnce(bool) -> rusqlite::Result<()>,
{
    match write(next) {
        Ok(()) => {
            effects.cache_notify_enabled(next);
            effects.broadcast_notify_enabled(next);
            Some(next)
        }
        Err(err) => {
            effects.warn_write_failed(&err);
            effects.rollback_menu();
            None
        }
    }
}

/// [`DndEffects`] 的生产实现：接到应用状态与托盘菜单重建。
struct AppDndEffects<'a, R: tauri::Runtime> {
    state: &'a crate::state::AppState,
    app: &'a tauri::AppHandle<R>,
}

impl<R: tauri::Runtime> DndEffects for AppDndEffects<'_, R> {
    fn cache_notify_enabled(&self, on: bool) {
        self.state.cache_notify_enabled(on);
    }

    fn broadcast_notify_enabled(&self, on: bool) {
        // 与 settings.rs 的 patch 同形（前端按 camelCase 读）：只带这一个键。
        self.state.notify_settings_changed(
            &["notifyEnabled"],
            Some("tray"),
            serde_json::json!({ "notifyEnabled": on }),
        );
    }

    fn rollback_menu(&self) {
        refresh_for_language(self.app);
    }

    fn warn_write_failed(&self, err: &rusqlite::Error) {
        self.state.logger.warn(
            "tray",
            format!(
                "code=TRAY_DND_SET_SETTING_FAILED setting=notify_enabled err={err} —— 勿扰状态未能落库"
            ),
        );
    }
}

/// 按当前语言建一份托盘菜单；勾选态由调用方给（勿扰 = 通知总开关取反）。
fn build_menu<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    labels: &TrayMenuLabels,
    dnd_on: bool,
) -> tauri::Result<tauri::menu::Menu<R>> {
    let show_item = MenuItemBuilder::with_id("show", labels.show).build(app)?;
    let dnd_item = CheckMenuItemBuilder::with_id("dnd", labels.dnd)
        .checked(dnd_on)
        .build(app)?;
    let restart_item = MenuItemBuilder::with_id("restart", labels.restart).build(app)?;
    let quit_item = MenuItemBuilder::with_id("quit", labels.quit).build(app)?;
    MenuBuilder::new(app)
        .item(&show_item)
        .item(&dnd_item)
        .item(&restart_item)
        .item(&quit_item)
        .build()
}

/// 语言切换后重建托盘菜单与 tooltip。
///
/// 为什么需要：托盘的文案只在启动时按当时的语言建一次；用户切到英文后，
/// 菜单会一直停在中文，tooltip 也要等下一次未读数变化才被刷新。
/// 未读数沿用 [`LAST_UNREAD`]，**不在这里清零**；重建失败只留日志（托盘属锦上添花）。
pub fn refresh_for_language<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    let state = app.state::<Arc<crate::state::AppState>>();
    let zh = state.is_zh();
    let unread = LAST_UNREAD.load(std::sync::atomic::Ordering::Relaxed);
    let dnd_on = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        dnd_checked_from_db(&dbc)
    };
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let _ = tray.set_tooltip(Some(tray_tooltip(
        zh,
        unread,
        &tray_who(state.inner().as_ref()),
    )));
    match build_menu(app, &tray_labels(zh), dnd_on) {
        Ok(menu) => {
            let _ = tray.set_menu(Some(menu));
        }
        Err(e) => eprintln!("[tray] 语言切换后重建托盘菜单失败：{e}"),
    }
}

/// 资料变化（改昵称）后重刷 tooltip：未读数沿用 [`LAST_UNREAD`]，不清零。
///
/// 不重建菜单 —— 菜单里没有用户名的位置；改一次名字没必要动整个托盘。
/// 托盘不存在（移动端 / `setup` 还没跑）时静默返回。
pub fn refresh_tooltip<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    let Some(state) = app.try_state::<Arc<crate::state::AppState>>() else {
        return;
    };
    let unread = LAST_UNREAD.load(std::sync::atomic::Ordering::Relaxed);
    let who = tray_who(state.inner().as_ref());
    let _ = tray.set_tooltip(Some(tray_tooltip(state.is_zh(), unread, &who)));
}

/// 构建托盘图标与菜单。
fn build_tray(app: &tauri::AppHandle, state: &Arc<crate::state::AppState>) -> tauri::Result<()> {
    let labels = tray_labels(state.is_zh());
    // 勿扰模式：**复用「通知总开关」**（`notify_enabled`，用户 2026-10-12 拍板）。
    // 勾选态 = 勿扰开 = 通知关。勾/取消由 CheckMenuItem 自身翻转，事件里只落库 + 广播。
    let dnd_on = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        dnd_checked_from_db(&dbc)
    };
    let menu = build_menu(app, &labels, dnd_on)?;

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip(tray_tooltip(state.is_zh(), 0, &tray_who(state.as_ref())))
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => {
                show_main_window(app);
            }
            "dnd" => {
                // 勿扰模式 = 通知总开关取反（复用同一开关）。CheckMenuItem 点击时已自行翻转
                // 勾选态，这里只把新值落库 + 同步缓存 + 广播给所有窗口（前端据此停止/恢复通知）。
                //
                // ⚠️ **不许在主线程里取 db 锁**（2026-11-04 卡死审计）：macOS 的托盘菜单事件
                // 由主线程分发，而这里原先连取两次 `db`（读 + 写）。只要后台任一持锁长活
                // （VACUUM 3s、ledger 回填全索引扫、长事务）还没放锁，主线程就被钉在锁上 ——
                // 现场读数正是 `HANG scope=main_thread`、无 panic、CPU 很低。
                // 落库搬到独立线程：主线程只做一次投递，等锁不再挡住事件循环。
                // 顺序不变：仍先读旧值、再取反落库、再刷新缓存与广播（都在同一条后台线程里）。
                let app2 = app.clone();
                let spawned = std::thread::Builder::new()
                    .name("tray-dnd".to_string())
                    .spawn(move || {
                        let state = app2.state::<std::sync::Arc<crate::state::AppState>>();
                        let now_on = {
                            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                            crate::db::get_config_bool(&dbc, "notify_enabled", true)
                        };
                        let next = !now_on;
                        let effects = AppDndEffects {
                            state: state.inner().as_ref(),
                            app: &app2,
                        };
                        // 写库的闭包自己取锁、离开作用域即放锁：`commit_dnd_toggle` 在锁**之外**
                        // 调 `rollback_menu`（它还要读库，持锁调会死锁）。
                        let _ = commit_dnd_toggle(
                            next,
                            |next| {
                                let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
                                crate::db::set_setting(
                                    &dbc,
                                    "notify_enabled",
                                    if next { "1" } else { "0" },
                                )
                            },
                            &effects,
                        );
                    });
                if let Err(e) = spawned {
                    // 线程起不来极少见，但用户点了必须留痕（此时勾选态已翻转、库未变）。
                    app.state::<std::sync::Arc<crate::state::AppState>>()
                        .logger
                        .warn(
                            "tray",
                            format!("code=TRAY_DND_SPAWN_FAILED err={e} —— 勿扰状态未能落库"),
                        );
                }
            }
            "restart" => {
                // 重启 = 有界收尾（内部用 network::stop，不改持久化偏好 —— 不能用
                // stop_network 命令，那会写 lan_enabled=false，重启后不再自动联网）
                // → 销毁单实例锁 → 以同一可执行文件重新启动自身。
                // 收尾超时、主线程卡死的兜底全在 `restart::request_restart` 里，
                // 这里只保留"一键"这个入口。
                crate::restart::request_restart(app);
            }
            "quit" => {
                // 退出前先停网络：等 TCP listener 与后台任务真正退出后再结束进程。
                // 直接 exit 会让 OS 替我们关闭 socket（Windows 上可能以 FIN 优雅关闭，
                // 在 59992 留下 120s TIME_WAIT），下一次启动就 bind 不上。
                //
                // ⚠️ 但**绝不能因此退不出去**（用户 2026-09-12 实测：macOS 托盘「退出」点了没反应）。
                // 原实现是「spawn 里 await network::stop 之后才 app.exit(0)」——
                // 只要那一步卡住（任务不结束 / 锁竞争 / BLE 收尾慢），退出就永远不会发生，
                // 而用户看到的就是"点了没反应"。现在的做法：
                //   ① 一条**守护线程**先兜底：1.5s 后无论如何 `process::exit(0)`；
                //   ② 正常路径仍然走 `app.exit(0)`（让插件有机会保存窗口状态），
                //      但网络停止最多等 800ms（超时就放弃，宁可留 TIME_WAIT 也不能退不出去）。
                let handle = app.clone();
                handle
                    .state::<std::sync::Arc<crate::state::AppState>>()
                    .logger
                    .info("app", "托盘「退出」被点击：开始收尾");
                // 退出路标要打在**最早这一点**，不能只依赖 `RunEvent::Exit`：
                // 下面那条 1.5s 守护线程会直接 `process::exit(0)`，那种走法不经过事件循环
                // ⇒ 只打在这里，"用户主动退"与"被强杀/崩"才分得开（判定见
                // `logging::classify_previous_exit`）。`RunEvent::Exit` 那条臂仍然保留，
                // 它覆盖的是 `app.exit(0)` 走到收尾的路径。
                handle
                    .state::<std::sync::Arc<crate::state::AppState>>()
                    .logger
                    .write_exit_marker();
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    eprintln!("[gosslan][app] 正常退出路径未在 1.5s 内完成，强制退出");
                    // 这条 `exit(0)` 在用户那边**看起来就是一次闪退**（窗口没了、没有报错），
                    // 所以退出前必须留一行 —— 否则现场里"进程消失"和"崩溃"分不清。
                    crate::logging::crash_note(
                        "退出兜底：正常收尾未在 1.5s 内完成 ⇒ 守护线程强制 exit(0)（不是崩溃）",
                    );
                    std::process::exit(0);
                });
                let app = app.clone();
                tauri::async_runtime::spawn(async move {
                    let state = app.state::<std::sync::Arc<crate::state::AppState>>();
                    let stopped = tokio::time::timeout(
                        std::time::Duration::from_millis(800),
                        crate::network::stop(&state),
                    )
                    .await
                    .is_ok();
                    state
                        .logger
                        .info("app", format!("网络已停止（{stopped}），正在退出"));
                    app.exit(0);
                });
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // 左键单击：Windows 上直接恢复窗口（macOS 主要走菜单项）
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let recreated = show_main_window(tray.app_handle());
                // 任务栏里闪的那个图标被点 ⇒ 前端**直接跳到第一条未读会话**
                // （用户 2026-11-16：「点击那个闪烁的图标，就是直接进入第一个未读的新消息」）。
                // 事件不带数据：前端自己知道哪条没读。
                // 若窗口是本次重建的，前端还没注册监听 ⇒ 暂存，等前端就绪后补执行。
                if recreated {
                    crate::pending_ui::queue_tray_open_unread();
                } else {
                    let _ = tray.app_handle().emit("tray-open-unread", ());
                }
            }
        });

    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }
    builder.build(app)?;
    Ok(())
}

/// 点击窗口「×」：阻止关闭 → 隐藏 → 稍后在后台任务里销毁整棵 WebView2 进程树。
///
/// 为什么不是立即 `destroy()`：
/// - 先在窗口事件回调里 `hide()`：窗口可见性变 hidden 会触发前端 `visibilitychange`，
///   让去抖中的设置写入落库（与旧行为一致）；
/// - `destroy()` 不能在窗口事件回调里同步做（那是 wry 的主线程事件循环，本仓为此死锁过，
///   同 `commands/logs.rs::install_hidden_reclaim` 的纪律）；放到 `spawn` 后短延迟再销毁；
/// - 延迟期间用户可能又把它叫回来了 ⇒ 销毁前复核仍不可见，可见就放弃这次销毁。
///
/// 窗口销毁后 WebView2 的 browser/renderer/GPU/network/storage 进程随之退出，
/// 托盘静置只剩 gosslan.exe 宿主进程；再次唤起走 [`show_main_window`] 重建。
fn install_close_to_tray_for(app: &tauri::AppHandle, win: &tauri::WebviewWindow) {
    let app = app.clone();
    let win2 = win.clone();
    win.on_window_event(move |event| {
        if let WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let _ = win2.hide();
            // **立刻**置位（不能等 150ms 后的任务）：窗口销毁/ExitRequested 可能比它早到，
            // 迟置位会让 `should_stay_in_tray` 漏拦 → 事件循环退出、进程悬空。
            MAIN_RECLAIMED.store(true, std::sync::atomic::Ordering::SeqCst);
            let app_task = app.clone();
            let w = win2.clone();
            tauri::async_runtime::spawn(async move {
                // 给前端 flush（visibilitychange）与隐藏合成一点时间，同时避免在回调里销毁。
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                if w.is_visible().unwrap_or(false) {
                    // 延迟期间用户又把它显示出来了 ⇒ 放弃本次回收。
                    MAIN_RECLAIMED.store(false, std::sync::atomic::Ordering::SeqCst);
                    return;
                }
                // 销毁消息在极端负载（大量 IPC / 消息队列满）下可能瞬时发不出去：重试几次。
                let mut last_err = None;
                for attempt in 0..5u32 {
                    if w.is_visible().unwrap_or(false) {
                        MAIN_RECLAIMED.store(false, std::sync::atomic::Ordering::SeqCst);
                        return;
                    }
                    match w.destroy() {
                        Ok(()) => {
                            crate::commands::set_main_notifications_backend(true);
                            #[cfg(target_os = "windows")]
                            trim_process_working_set();
                            if let Some(state) = app_task.try_state::<Arc<crate::state::AppState>>()
                            {
                                state.logger.info(
                                    "window",
                                    "code=MAIN_WINDOW_RECLAIMED 关窗进托盘：主窗口 WebView 已回收",
                                );
                            }
                            return;
                        }
                        Err(e) => {
                            last_err = Some(e);
                            tokio::time::sleep(std::time::Duration::from_millis(
                                150 * (attempt as u64 + 1),
                            ))
                            .await;
                        }
                    }
                }
                MAIN_RECLAIMED.store(false, std::sync::atomic::Ordering::SeqCst);
                if let Some(state) = app_task.try_state::<Arc<crate::state::AppState>>() {
                    state.logger.warn(
                        "window",
                        format!(
                            "code=MAIN_WINDOW_RECLAIM_FAILED error={}",
                            last_err.map(|e| e.to_string()).unwrap_or_default()
                        ),
                    );
                }
            });
        }
    });
}

/// 启动时给已存在的主窗口挂上「关闭即回收」处理器。
fn install_close_to_tray(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window(MAIN_WINDOW_LABEL) {
        install_close_to_tray_for(app, &win);
    }
}

/// 把本进程工作集里闲置的物理页还给系统（Windows）。
///
/// 关窗回收 WebView2 进程树后，宿主进程的工作集里还留着刚为 WebView 创建/通信用过的页；
/// `SetProcessWorkingSetSize(-1, -1)` 是系统在最小化时自己也会做的回收（被访问时按需换入，
/// 不影响任何状态/功能）。只降 RSS（工作集）读数，不改变提交量 —— 报告里如实分开写。
#[cfg(target_os = "windows")]
fn trim_process_working_set() {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    const SZW_SIZE_MAX: usize = usize::MAX;
    // SAFETY: 只对当前进程句柄调用系统 API，不持有任何引用/锁。
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), SZW_SIZE_MAX, SZW_SIZE_MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::{flash_plan, tray_labels, tray_tooltip, tray_tooltip_with, FLASH_ROUNDS};

    /// 托盘菜单的显示文案必须跟界面语言走，且中英两套不能混用。
    /// 菜单项 id（show/dnd/restart/quit）不在这里判 —— 它们不在结构体里，改不动。
    #[test]
    fn tray_menu_labels_follow_language() {
        let zh = tray_labels(true);
        let en = tray_labels(false);
        assert_eq!(zh.show, "显示主窗口");
        assert_eq!(zh.dnd, "勿扰模式");
        assert_eq!(zh.restart, "重启");
        assert_eq!(zh.quit, "退出");
        assert_eq!(en.show, "Show main window");
        assert_eq!(en.dnd, "Do not disturb");
        assert_eq!(en.restart, "Restart");
        assert_eq!(en.quit, "Quit");
        // 非空转正控：若退回「两套共用一份文案」，下列比较必须失败。
        assert_ne!(zh.show, en.show);
        assert_ne!(zh.dnd, en.dnd);
        assert_ne!(zh.restart, en.restart);
        assert_ne!(zh.quit, en.quit);
    }

    /// 闪烁计划（用户 2026-11-21：「要闪」）。
    ///
    /// 真跑要一个托盘运行时，那一层只能靠人眼；这里把**形状**钉死：
    /// 整数个"亮→灭"来回、第一步是亮（不然第一帧看起来没反应）、最后一步是灭
    /// （由收尾逻辑落回真实未读状态，而不是停在一个随机帧上）。
    #[test]
    fn flash_plan_is_whole_rounds_starting_lit_and_ending_dark() {
        let plan = flash_plan(FLASH_ROUNDS);
        assert_eq!(plan.len(), FLASH_ROUNDS * 2, "一个来回 = 亮 + 灭");
        assert_eq!(
            plan.first(),
            Some(&true),
            "第一帧必须是亮的，否则看起来像没闪"
        );
        assert_eq!(
            plan.last(),
            Some(&false),
            "最后一帧必须是灭的，收尾由 stop/落位逻辑负责"
        );
        assert_eq!(
            plan.iter().filter(|b| **b).count(),
            FLASH_ROUNDS,
            "亮的次数 = 来回数"
        );
        // 空输入不许 panic（线程里会走 0 次循环，图标由收尾逻辑落位）。
        assert!(flash_plan(0).is_empty());
        // 相邻两帧必须不同：连亮两帧等于没闪。
        assert!(
            plan.windows(2).all(|w| w[0] != w[1]),
            "闪烁计划里出现了连亮/连灭"
        );
    }

    /// tooltip 必须带**用户名 + 版本号 + 未读条数**（用户 2026-11-25）。
    /// 没起名时中间那段回落副标题（不出现空段 / 「我」这种内部代称）。
    #[test]
    fn tooltip_carries_user_version_and_unread_count() {
        assert_eq!(
            tray_tooltip_with(true, 0, "阿东", "7.2.10"),
            "小院儿 · 阿东 · v7.2.10"
        );
        assert_eq!(
            tray_tooltip_with(false, 0, "Dong", "7.2.10"),
            "Gosslan · Dong · v7.2.10"
        );
        // 空昵称 / 纯空白：回落副标题，绝不留「 ·  · 」这种空段
        assert_eq!(
            tray_tooltip_with(true, 0, "", "7.2.10"),
            "小院儿 · 局域网即时通讯 · v7.2.10"
        );
        assert_eq!(
            tray_tooltip_with(true, 0, "   ", "7.2.10"),
            "小院儿 · 局域网即时通讯 · v7.2.10"
        );
        // 未读只加在末尾；0 条不许留「（0 条未读）」
        let t = tray_tooltip_with(true, 3, "阿东", "7.2.10");
        assert!(
            t.starts_with("小院儿 · 阿东 · v7.2.10"),
            "前缀顺序漂了：{t}"
        );
        assert!(t.ends_with("（3 条未读）"), "未读条数没接在末尾：{t}");
        assert!(
            !tray_tooltip_with(true, 0, "阿东", "7.2.10").contains("条未读"),
            "0 条未读不该在提示里留「0 条未读」（版本号里的数字不算）"
        );
        assert!(tray_tooltip_with(false, 3, "Dong", "7.2.10").contains("3 unread"));
        // 正控：版本号取的是 crate 版本（与「关于」页同一份），不是写死字符串
        assert_eq!(
            tray_tooltip(true, 0, "阿东"),
            format!("小院儿 · 阿东 · v{}", env!("CARGO_PKG_VERSION"))
        );
    }

    /// 接线判据：改昵称后必须重刷 tooltip，否则 hover 里一直是旧名字。
    #[test]
    fn profile_update_refreshes_tray_tooltip() {
        let src = include_str!("commands/system.rs");
        assert!(
            src.contains("crate::tray::refresh_tooltip("),
            "update_profile 改完昵称没有刷新托盘 tooltip —— hover 里会一直显示旧名字"
        );
    }

    /// 菜单栏数字：0 条必须**清空**（不能留着上一次的数字），超过 99 只写 `99+`。
    #[cfg(target_os = "macos")]
    #[test]
    fn menu_bar_number_clears_at_zero_and_caps_at_99() {
        use super::tray_title;
        assert_eq!(tray_title(0), None, "没有未读时菜单栏上不许留数字");
        assert_eq!(tray_title(1).as_deref(), Some("1"));
        assert_eq!(tray_title(99).as_deref(), Some("99"));
        assert_eq!(tray_title(100).as_deref(), Some("99+"));
        assert_eq!(tray_title(u32::MAX).as_deref(), Some("99+"));
    }

    /// 图标只在「有 ↔ 无未读」翻转时重设；同状态重复调用一律不动。
    /// 判的是纯决策函数 ⇒ 所有平台都编译、mac 本地每次 `cargo test` 都判得住
    /// （被拦的代价在 Windows 那条 `set_icon` 上，本机看不见，这一点如实记着）。
    #[test]
    fn tray_icon_redrawn_only_on_has_or_hasnt_transition() {
        use super::tray_icon_refresh;
        assert_eq!(
            tray_icon_refresh(None, false),
            Some(false),
            "第一次一定要设，不能假设系统里挂着的是哪一张"
        );
        assert_eq!(tray_icon_refresh(None, true), Some(true));
        assert_eq!(
            tray_icon_refresh(Some(true), true),
            None,
            "未读 3→4 图标是同一张 ⇒ 重设就是白白新建一枚 HICON"
        );
        assert_eq!(tray_icon_refresh(Some(false), false), None);
        assert_eq!(tray_icon_refresh(Some(false), true), Some(true));
        assert_eq!(tray_icon_refresh(Some(true), false), Some(false));
    }

    /// 一串真实收信序列（0→1→2→…→8→0）里，图标只许被重设**三次**：定基准、变红点、变回原图。
    /// 把决策改回"每次都设"，这条会数出 9 次并当场报错 —— 它是上一条的正面实物判据。
    #[test]
    fn unread_flood_reapplies_icon_three_times_not_once_per_message() {
        use super::tray_icon_refresh;
        let mut last: Option<bool> = None;
        let mut applied = 0usize;
        for unread in [0u32, 1, 2, 3, 4, 5, 6, 7, 8, 0] {
            if let Some(with_dot) = tray_icon_refresh(last, unread != 0) {
                applied += 1;
                last = Some(with_dot);
            }
        }
        assert_eq!(
            applied, 3,
            "10 次未读变化只许 3 次重设（第一次定基准 / 变红点 / 变回原图），其余 7 次是同一张图"
        );
    }
}

/// 勿扰切换的"写库失败不骗界面"回归（用户 2026-12-06 要求用真实失败场景验证）。
///
/// 生产路径是「取反 → 落库 → 成功才写缓存并广播；失败只把菜单拉回库里的值」。
/// 这里用 `PRAGMA query_only=ON` 把库变成只读来**真的**触发 `set_setting` 失败，
/// 再用计数桩断言三件事：缓存没改、广播没发、菜单回到了库里的真实值。
#[cfg(test)]
mod dnd_toggle_tests {
    use super::*;
    use rusqlite::Connection;
    use std::cell::Cell;

    #[derive(Default)]
    struct CountingEffects {
        cache: Cell<u32>,
        cache_value: Cell<Option<bool>>,
        broadcast: Cell<u32>,
        broadcast_value: Cell<Option<bool>>,
        rollback: Cell<u32>,
        warn: Cell<u32>,
    }

    impl DndEffects for CountingEffects {
        fn cache_notify_enabled(&self, on: bool) {
            self.cache.set(self.cache.get() + 1);
            self.cache_value.set(Some(on));
        }

        fn broadcast_notify_enabled(&self, on: bool) {
            self.broadcast.set(self.broadcast.get() + 1);
            self.broadcast_value.set(Some(on));
        }

        fn rollback_menu(&self) {
            self.rollback.set(self.rollback.get() + 1);
        }

        fn warn_write_failed(&self, _err: &rusqlite::Error) {
            self.warn.set(self.warn.get() + 1);
        }
    }

    fn conn_with_notify_enabled(value: &str) -> Connection {
        let conn = Connection::open_in_memory().expect("内存库");
        conn.execute_batch(
            "CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL DEFAULT '')",
        )
        .expect("建表");
        conn.execute(
            "INSERT INTO settings(key, value) VALUES('notify_enabled', ?1)",
            rusqlite::params![value],
        )
        .expect("预置 notify_enabled");
        conn
    }

    /// 真的让 `set_setting` 失败：库进入只读模式后任何写都会被 SQLite 拒绝，读仍正常。
    #[test]
    fn dnd_write_failure_does_not_cache_or_broadcast_and_rolls_back() {
        let conn = conn_with_notify_enabled("0"); // notify_enabled=0 ⇒ 勿扰已勾选
        conn.execute_batch("PRAGMA query_only = ON").unwrap();
        let effects = CountingEffects::default();
        let before = dnd_checked_from_db(&conn);
        assert!(before, "预置 notify_enabled=0 ⇒ 菜单勾选应为真");

        // 这次点击企图把通知打开（取消勿扰）⇒ next=true；只读库上这次写必然失败。
        let outcome = commit_dnd_toggle(
            true,
            |next| crate::db::set_setting(&conn, "notify_enabled", if next { "1" } else { "0" }),
            &effects,
        );

        assert_eq!(outcome, None, "写库失败必须返回 None");
        assert_eq!(effects.cache.get(), 0, "失败时绝不许改内存缓存");
        assert_eq!(
            effects.broadcast.get(),
            0,
            "失败时绝不许调用 notify_settings_changed 的广播桩"
        );
        assert_eq!(effects.rollback.get(), 1, "失败时必须重建菜单把勾选拉回去");
        assert_eq!(effects.warn.get(), 1, "失败必须留一条 warn");
        assert_eq!(
            crate::db::get_setting(&conn, "notify_enabled").as_deref(),
            Some("0"),
            "只读库上写失败后原值必须原样保留"
        );
        // 生产回滚走同一个 dnd_checked_from_db ⇒ 这里相等即证明勾选回到库里的真实值，
        // 而不是点击时 CheckMenuItem 自行翻转出来的新值。
        assert_eq!(
            dnd_checked_from_db(&conn),
            before,
            "菜单勾选必须回到库里的真实值"
        );
    }

    /// 正控：同一函数在可写库上必须落库、刷新缓存、广播，且不触发回滚。
    /// 没有这条，上面的"失败断言"可能只是函数根本没动过任何东西。
    #[test]
    fn dnd_write_success_caches_broadcasts_and_skips_rollback() {
        let conn = conn_with_notify_enabled("0");
        let effects = CountingEffects::default();
        assert!(dnd_checked_from_db(&conn));

        let outcome = commit_dnd_toggle(
            true,
            |next| crate::db::set_setting(&conn, "notify_enabled", if next { "1" } else { "0" }),
            &effects,
        );

        assert_eq!(outcome, Some(true));
        assert_eq!(effects.cache.get(), 1);
        assert_eq!(effects.cache_value.get(), Some(true));
        assert_eq!(effects.broadcast.get(), 1);
        assert_eq!(effects.broadcast_value.get(), Some(true));
        assert_eq!(effects.rollback.get(), 0);
        assert_eq!(effects.warn.get(), 0);
        assert_eq!(
            crate::db::get_setting(&conn, "notify_enabled").as_deref(),
            Some("1")
        );
        assert!(!dnd_checked_from_db(&conn), "通知已开 ⇒ 勿扰不勾选");
    }
}
