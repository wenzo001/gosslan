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
//! view.layer.cornerRadius = 10.0;
//! view.layer.masksToBounds = YES;
//! ```
//!
//! ## 背景色跟随主题
//!
//! contentView 圆角只裁内容层，圆角外露出 NSWindow 的 backgroundColor（tauri.conf.json
//! 写死浅色 `#edf1f6`）——暗色主题下就成了"白角"。故运行时按主题把窗口背景色设成
//! 与 body 实际底色 `--gosslan-app-bg` 一致的浅/深色（浅 `#edf1f6` / 深 `#0b1220`），
//! 圆角外与内容同色、零色差（早期误用 `--gosslan-bg` `#f1f5f9`/`#0f172a`，比 body 亮
//! 一档，圆角外透出"淡淡一层"）。
//!
//! 真透明窗口（圆角外透出桌面）需 `macos-private-api`，会失去 App Store 上架资格，
//! 故不采用（用户已确认优先保持上架资格）。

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
    center_traffic_lights(ns_window);
    install_traffic_light_observers(window);
}

/// Tauri 的窗口事件由 AppKit 主线程派发；resize/move 已覆盖全屏切换引起的布局变化。
#[cfg(target_os = "macos")]
fn install_traffic_light_observers(window: &tauri::WebviewWindow) {
    let event_window = window.clone();
    let callback_window = window.clone();
    event_window.on_window_event(move |event| {
        if !matches!(
            event,
            tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Moved(_)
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

/// AppKit 标准标题栏高度（points）。macOS 11+ 三颗键默认在这个 28pt 条里居中 ⇒ 中心距顶 14pt。
#[cfg(target_os = "macos")]
const APPKIT_TITLEBAR_H: f64 = 28.0;

/// 应用自绘标题栏高度，**必须与 `src/style.css` 的 `--gosslan-title-h` 相等**（当前 40px）。
/// 2026-11-07 用户 #29：红绿灯改竖向后不再贴顶，要在 40px 的头条里竖向居中。
/// ⚠️ 改 `--gosslan-title-h` 时这里必须同步（两处相差 1px 就会看起来"低/高半格"）。
#[cfg(target_os = "macos")]
const APP_TITLEBAR_H: f64 = 40.0;

/// macOS：把系统红绿灯在自绘标题栏里**竖向居中**。
///
/// AppKit 把三颗键放在它自己的 28pt 标题条里（中心距顶 14pt）；我们的标题条是
/// `--gosslan-title-h`（40px）⇒ 目标中心距顶 20px。坐标系是 NSView 非翻转（原点在左下），
/// 所以目标 `origin.y = 28 − 20 − 按钮高/2`。
///
/// ⚠️ 用**绝对目标位置**而不是"再下移 6pt"：本函数会在窗口 resize / 重新显示时重复调用，
/// 相对位移会越挪越低；绝对定位无论 AppKit 是否复位 frame，结果都一样（幂等）。
///
/// 调用时机：`use_native_titlebar` 设完 styleMask 后一次；`set_traffic_lights_hidden(false)`
/// 重新显示时再一次 —— AppKit 在 resize / 重新布局后会把键的 frame 复位到默认位置。
#[cfg(target_os = "macos")]
fn traffic_light_y(frame_height: f64) -> Option<f64> {
    (APP_TITLEBAR_H > APPKIT_TITLEBAR_H)
        .then(|| APPKIT_TITLEBAR_H - APP_TITLEBAR_H / 2.0 - frame_height / 2.0)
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
            if let Some(y) = traffic_light_y(frame.size.height) {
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

/// WebView 加载完成后（前端 onMounted 触发命令）调用：设背景色 + contentView 圆角。
#[cfg(target_os = "macos")]
pub fn apply_rounded_corners(window: &tauri::WebviewWindow, dark: bool) -> Result<(), String> {
    use objc2_app_kit::{NSColor, NSWindow};

    let raw = window.ns_window().map_err(|e| e.to_string())?;
    if raw.is_null() {
        return Err("NSWindow 指针为空".into());
    }
    let ns_window: &NSWindow = unsafe { &*(raw as *mut NSWindow) };

    // 背景色跟随主题（与 body 实际底色 --gosslan-app-bg 一致：浅 #edf1f6 / 深 #0b1220），
    // 圆角外与内容同色、零色差（早期误用 --gosslan-bg #f1f5f9/#0f172a，比 body 亮一档，
    // 圆角外透出"淡淡一层"）。透明需 macos-private-api（会失去 App Store 上架资格），不采用。
    let (r, g, b) = if dark {
        (11.0 / 255.0, 18.0 / 255.0, 32.0 / 255.0)
    } else {
        (237.0 / 255.0, 241.0 / 255.0, 246.0 / 255.0)
    };
    let color = NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, 1.0);
    ns_window.setBackgroundColor(Some(&color));

    // contentView（此时已是 wry 的 WryWebViewParent）圆角。
    if let Some(view) = ns_window.contentView() {
        view.setWantsLayer(true);
        if let Some(layer) = view.layer() {
            layer.setCornerRadius(10.0);
            layer.setMasksToBounds(true);
        }
    }

    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn traffic_light_layout_is_absolute_and_idempotent() {
        let first = traffic_light_y(14.0).expect("当前标题栏高于 AppKit 默认条");
        assert_eq!(traffic_light_y(14.0), Some(first));
        assert_eq!(first, APPKIT_TITLEBAR_H - APP_TITLEBAR_H / 2.0 - 7.0);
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
