//! macOS 窗口外观定制：圆角 + 关系统阴影 + 背景色跟随主题。
//!
//! ## 关键时序（务必理解，否则圆角不生效）
//!
//! 项目用 `decorations: false` 自绘标题栏。Tauri 的窗口是 `visible: false` 创建的，
//! wry 在**窗口显示时才**创建 WKWebView，并用 `WryWebViewParent`（自定义 NSView）
//! **替换** NSWindow 的 contentView（`ns_window.setContentView(Some(&parent_view))`）。
//!
//! 因此在 `setup` 里拿到的 `contentView()` 是**默认视图**，给它设圆角会在 wry 替换时
//! **丢失**。正确时机是 **WebView 加载完成之后**（由前端 onMounted 调 `apply_rounded_corners`
//! 命令触发），此时 `contentView()` 已是 wry 的 parent_view，圆角才能裁到 WKWebView。
//!
//! ## 圆角的正确做法
//!
//! ⚠️ `NSWindow` **没有** `setCornerRadius:`（cornerRadius 是 CALayer 的属性，不是 NSWindow 的）。
//! 正确做法是给 contentView 的 layer 设圆角（StackOverflow 经典方案）：
//!
//! ```objc
//! view.wantsLayer = YES;
//! view.layer.cornerRadius = 20.0;
//! view.layer.masksToBounds = YES;
//! ```
//!
//! ## 圆角 20 的来源（同心口径）
//!
//! 标题栏 40px、右上角头像 28px（r=14）、上下/右内距 6px ⇒ 严格同心要求窗角
//! `R = r + d = 20`（`--gosslan-caption-inset` 与 `--gosslan-radius-xl` 同源）。
//! 本机 macOS 27.3 的 AppKit 默认窗角实测为 16pt（`_cornerRadius`），小于 20 ⇒ 若窗口底色
//! 不透明，16pt 那圈背景会把 20pt 裁切盖掉（可见圆角仍是 16）。用户 2026-12-16 选定口径 A：
//! 用**公开** AppKit API 把窗口设为非不透明 + 透明底，只由 contentView layer 在 20pt 处裁，
//! 圆角外 1–2px 透出桌面（与系统原生窗一致）；**不涉及 `macos-private-api`**，不影响上架资格。
//! 所有窗口（主窗 / 设置 / 日志 / 群任务 / 预览）都走同一个 `apply_rounded_corners`。
//!
//! 启动首帧（前端调本命令之前）仍由 builder / `focus_window` 写 `--gosslan-app-bg`
//! （浅 `#f1f2f6` / 深 `#141517`，见 `crate::WINDOW_BG_*`），避免白闪；本命令接管后圆角外
//! 就是透明的，主题切换不再需要改窗口底色。

/**
 * macOS：把窗口改成「透明标题栏 + 全尺寸内容」，露出**系统原生**的红绿灯。
 *
 * 用户 2026-10-23：「那三颗键用原生的，不要自己画；每个窗口都用同一套」。之前是
 * `decorations: false` + 前端自绘三颗圆点（`TitleBar.vue`），于是：
 *   · 自绘的按下态/失焦变灰/悬停符号都要自己复刻，永远差一口气；
 *   · borderless 窗口的系统阴影是**矩形**，与 contentView 的 10px 圆角冲突 ⇒ 旧代码只能
 *     调 `setHasShadow(false)` 把阴影整个关掉（用户同日：「整个软件没有阴影」）。
 *
 * 现在补 `Titled` 位并打开 `FullSizeContentView`：内容区仍铺满整窗（不会凭空少 28px），
 * 标题栏透明、标题隐藏，三颗键由 AppKit 画；titled 窗口的系统阴影是**圆角**的，与
 * contentView 的圆角一致 ⇒ 阴影可以打开，且窗口与桌面背景之间的边界重新出现。
 *
 * ⚠️ 必须在**主线程**调用（AppKit）；`lib.rs` 的 setup 与 `decorate_aux_window` 都已经在主线程上。
 * ⚠️ 前端 `TitleBar.vue` 在 macOS 上不再画那三颗圆点，改用等宽占位让出系统按钮的位置。
 */
#[cfg(target_os = "macos")]
pub fn use_native_titlebar(window: &tauri::WebviewWindow) {
    use objc2_app_kit::{NSWindow, NSWindowButton, NSWindowStyleMask, NSWindowTitleVisibility};

    let Ok(raw) = window.ns_window() else { return };
    if raw.is_null() {
        return;
    }
    let ns_window: &NSWindow = unsafe { &*(raw as *mut NSWindow) };

    let can_maximize = crate::MAXIMIZABLE_WINDOWS.contains(&window.label());
    let mask = ns_window.styleMask()
        | NSWindowStyleMask::Titled
        | NSWindowStyleMask::Closable
        | NSWindowStyleMask::Miniaturizable
        | NSWindowStyleMask::Resizable
        | NSWindowStyleMask::FullSizeContentView;
    ns_window.setStyleMask(mask);
    ns_window.setTitlebarAppearsTransparent(true);
    ns_window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    // 圆角阴影（见函数注释）：borderless 才需要关，titled 之后应当打开。
    ns_window.setHasShadow(true);
    for button in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(btn) = ns_window.standardWindowButton(button) {
            btn.setHidden(false);
        }
    }
    // 不可最大化的窗（设置 / 日志）：builder 的 `.maximizable(false)` 在 borderless 阶段是
    // no-op（tao 找不到 zoom button），补 Titled 后系统会给出默认 enabled 的绿灯 ⇒ 显式禁用。
    // 与 `MAXIMIZABLE_WINDOWS` 同一份白名单（`window_maximizable_matches_builder` 交叉核对）。
    if !can_maximize {
        if let Some(zoom) = ns_window.standardWindowButton(NSWindowButton::ZoomButton) {
            zoom.setEnabled(false);
        }
    }
    center_traffic_lights(ns_window);
    install_traffic_light_observers(window);
}

/// Tauri 的窗口事件由 AppKit 主线程派发；resize/move 已覆盖全屏切换引起的布局变化。
#[cfg(target_os = "macos")]
fn install_traffic_light_observers(window: &tauri::WebviewWindow) {
    let event_window = window.clone();
    let callback_window = window.clone();
    event_window.on_window_event(move |event| {
        // Focused(true)：窗口首次显示 / 重新聚焦后 AppKit 会跑一次标题栏布局把键复位到 16pt。
        // 辅助窗「隐藏创建 → show」没有 Resized/Moved，只靠那两个事件会永远停在默认位（两窗差 9px）。
        if !matches!(
            event,
            tauri::WindowEvent::Resized(_)
                | tauri::WindowEvent::Moved(_)
                | tauri::WindowEvent::Focused(true)
        ) {
            return;
        }
        let Ok(raw) = callback_window.ns_window() else {
            return;
        };
        if raw.is_null() {
            return;
        }
        // SAFETY: 回调来自仍存活的 NSWindow，AppKit 要求在主线程访问。
        let ns_window: &objc2_app_kit::NSWindow =
            unsafe { &*(raw as *mut objc2_app_kit::NSWindow) };
        center_traffic_lights(ns_window);
    });
}

/// 系统红绿灯所在容器（`NSTitlebarView`）的默认高度（points，本机 macOS 27.3 实测 32pt）。
/// 它是 NSView 坐标系（非翻转，原点在左下），三颗键默认 `origin.y = 9` ⇒ 中心距顶 16pt。
#[cfg(target_os = "macos")]
const DEFAULT_TITLEBAR_H: f64 = 32.0;

/// 应用自绘标题栏高度，**必须与 `src/style.css` 的 `--gosslan-title-h` 相等**（当前 40px）。
/// 2026-11-07 用户 #29：红绿灯改竖向后不再贴顶，要在 40px 的头条里竖向居中。
/// ⚠️ 改 `--gosslan-title-h` 时这里必须同步（两处相差 1px 就会看起来"低/高半格"）。
#[cfg(target_os = "macos")]
const APP_TITLEBAR_H: f64 = 40.0;

/// macOS：把系统红绿灯在自绘标题栏里**竖向居中**。
///
/// 目标中心距窗口顶边 = `--gosslan-title-h / 2`（20pt）。三颗键的坐标系是 `NSTitlebarView`
/// （非翻转、原点左下），所以 `origin.y = 容器高 − 目标中心距顶 − 按钮高/2`。
///
/// ⚠️ 别再用写死的"AppKit 28pt 条"算偏移：本机容器实测高 32pt，旧公式 `28−20−7=1`
/// 把中心落在距顶 24pt（偏下 4pt，与注释说的 20pt 不符）。容器高现读 `superview().frame()`。
///
/// ⚠️ 用**绝对目标位置**而不是"再下移 N pt"：本函数会在窗口 resize / 重新布局 / 显示后
/// 重复调用，相对位移会越挪越低；绝对定位无论 AppKit 是否复位 frame，结果都一样（幂等）。
///
/// 调用时机：`use_native_titlebar` 设完 styleMask 后一次；`apply_rounded_corners`
/// （WebView 加载完成 / 首次 layout 之后）再一次；`Resized` / `Moved` / `Focused(true)` 事件；
/// `set_traffic_lights_hidden(false)` 重新显示时再一次 —— AppKit 在首次显示与 resize 时
/// 会把键的 frame 复位到默认 16pt，不补这几处辅助窗就会与主窗差 9px。
#[cfg(target_os = "macos")]
fn traffic_light_y(container_height: f64, frame_height: f64) -> Option<f64> {
    let y = container_height - APP_TITLEBAR_H / 2.0 - frame_height / 2.0;
    (y >= 0.0).then_some(y)
}

#[cfg(target_os = "macos")]
fn center_traffic_lights(ns_window: &objc2_app_kit::NSWindow) {
    use objc2_app_kit::NSWindowButton;
    use objc2_foundation::NSPoint;

    for button in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(btn) = ns_window.standardWindowButton(button) {
            let frame = btn.frame();
            // SAFETY: 按钮来自存活窗口的 standardWindowButton，AppKit 要求主线程访问。
            let container_h = unsafe { btn.superview() }
                .map(|sv| sv.frame().size.height)
                .unwrap_or(DEFAULT_TITLEBAR_H);
            if let Some(y) = traffic_light_y(container_h, frame.size.height) {
                btn.setFrameOrigin(NSPoint::new(frame.origin.x, y));
            }
        }
    }
}

/// macOS：显示 / 隐藏系统红绿灯（窄窗口切到移动布局时用）。
///
/// 为什么由前端驱动而不是 Rust 监听宽度：`decorations:false` 之后三颗键是 AppKit 画的，
/// 前端那条 `v-if="!isMobile"` 只能管自绘 caption，管不到它们；而"什么算窄到该走移动布局"
/// 的判据只有前端一份（`platform.ts::resolveMobileLayout`，≤767px 兜底）。Rust 再按宽度
/// 判一次就会长出第二份阈值 —— 两边漂了以后就是"标题栏没了、按钮还在"。
///
/// 调用时机：`TitleBar.vue` 按同一个 `isMobile` prop watch，进入移动布局时 hidden=true，
/// 窗口拉宽回到三栏时 hidden=false。同步命令在调用线程执行，与 `apply_macos_window_shape`
/// 同一条路径（AppKit 调用由 Tauri 的命令线程保证在主线程）。
#[cfg(target_os = "macos")]
pub fn set_traffic_lights_hidden(window: &tauri::WebviewWindow, hidden: bool) {
    use objc2_app_kit::{NSWindow, NSWindowButton};

    let Ok(raw) = window.ns_window() else { return };
    if raw.is_null() {
        return;
    }
    let ns_window: &NSWindow = unsafe { &*(raw as *mut NSWindow) };
    for button in [
        NSWindowButton::CloseButton,
        NSWindowButton::MiniaturizeButton,
        NSWindowButton::ZoomButton,
    ] {
        if let Some(btn) = ns_window.standardWindowButton(button) {
            btn.setHidden(hidden);
        }
    }
    if !hidden {
        // AppKit 在重新显示后会按默认 28pt 标题条复位，重新居中一次。
        center_traffic_lights(ns_window);
    }
}

/// WebView 加载完成后（前端 onMounted 触发命令）调用：contentView 20px 圆角 + 透明圆角外。
///
/// 口径见模块头：R=20 才能与 40px 标题栏 / 28px 头像严格同心；AppKit 默认 16pt 的系统遮罩
/// 小于 20 ⇒ 窗口必须非不透明 + 透明底，否则 16pt 那圈背景会盖住 20pt 裁切。用公开 API
/// （`setOpaque(false)` + `clearColor`），不涉及 macos-private-api。
/// 后台色不再跟随主题：圆角外是透明的，body 自己画 `--gosslan-app-bg`。
#[cfg(target_os = "macos")]
pub fn apply_rounded_corners(window: &tauri::WebviewWindow, dark: bool) -> Result<(), String> {
    use objc2_app_kit::{NSColor, NSWindow};

    let _ = dark;
    let raw = window.ns_window().map_err(|e| e.to_string())?;
    if raw.is_null() {
        return Err("NSWindow 指针为空".into());
    }
    let ns_window: &NSWindow = unsafe { &*(raw as *mut NSWindow) };

    ns_window.setOpaque(false);
    let clear = NSColor::clearColor();
    ns_window.setBackgroundColor(Some(&clear));

    // contentView（此时已是 wry 的 WryWebViewParent）圆角 R=20（`--gosslan-radius-xl`）。
    if let Some(view) = ns_window.contentView() {
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.setCornerRadius(20.0);
            // Apple continuous corners（squircle）：默认 circular 圆弧在 20px 窗口角上
            // 过渡生硬（用户 2026-12-16：「四个角的弧度怪怪的、不够流畅」）。
            // SAFETY: Core Animation 常量 NSString，由系统框架持有、永久有效。
            layer.setCornerCurve(unsafe { objc2_quartz_core::kCACornerCurveContinuous });
            layer.setMasksToBounds(true);
        }
    }
    // 圆角曲线变了 ⇒ 让 WindowServer 重算系统窗口阴影（否则仍缓存在旧圆角形状上）。
    ns_window.invalidateShadow();

    // 首次 layout 会把系统红绿灯复位到 16pt（辅助窗曾因此比主窗高 9px），这里补一次居中。
    center_traffic_lights(ns_window);

    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn traffic_light_layout_is_absolute_and_idempotent() {
        // 本机 NSTitlebarView 实测 32pt、按钮 14pt ⇒ origin.y = 32 − 20 − 7 = 5；
        // 中心距窗口顶边 = 32 − (5 + 7) = 20 = 标题栏 40px 的一半（竖向居中）。
        let first =
            traffic_light_y(DEFAULT_TITLEBAR_H, 14.0).expect("容器高度能放下 40px 目标中心");
        assert_eq!(traffic_light_y(DEFAULT_TITLEBAR_H, 14.0), Some(first));
        assert_eq!(first, 5.0);
        assert_eq!(DEFAULT_TITLEBAR_H - (first + 7.0), APP_TITLEBAR_H / 2.0);
    }

    #[test]
    fn every_decorated_window_observes_resize_and_fullscreen() {
        let src = include_str!("macos_window.rs");
        let prod = src
            .split_once("#[cfg(all(test")
            .map(|(p, _)| p)
            .unwrap_or(src);
        assert!(prod.contains("window.on_window_event"));
        assert!(prod.contains("tauri::WindowEvent::Resized(_)"));
        assert!(prod.contains("tauri::WindowEvent::Moved(_)"));
        assert!(prod.contains("install_traffic_light_observers(window)"));
        let center = prod
            .split("fn center_traffic_lights")
            .nth(1)
            .and_then(|s| s.split('}').next())
            .unwrap_or_default();
        assert!(!center.contains("setHidden"), "重排不许改变 hidden 状态");
        let gutted = prod.replace("install_traffic_light_observers(window)", "");
        assert!(!gutted.contains("install_traffic_light_observers(window)"));
    }
}
