// 职责边界：
// - logs.rs 的源码守卫测试
// - 辅助窗口几何不变式（fit_inside_main / centered）
#[cfg(test)]
mod tests {
    use super::{friend_is_online, FRIEND_ONLINE_GRACE_MS};

    /// 群任务窗的回收窗口期：缺省 / 脏配置回落默认，越界夹到 [MIN, MAX]。
    ///
    /// 为什么值得单独钉：这是一个**会被写进设置表**的数值，而设置表没有前端校验
    /// （见 `SETTING_AUX_TASKS_RECLAIM_SECS` 的注释）。解析器一旦退化成 `parse().unwrap_or(0)`，
    /// 后果不是"默认值没生效"，而是**每次关窗立刻销毁**（冷启动被放大成每次点开都要等 1–2 s）。
    #[cfg(desktop)]
    #[test]
    fn hidden_tasks_reclaim_secs_are_bounded_and_fall_back_to_the_default() {
        use super::{
            parse_reclaim_secs, AUX_TASKS_RECLAIM_SECS_DEFAULT, AUX_TASKS_RECLAIM_SECS_MAX,
            AUX_TASKS_RECLAIM_SECS_MIN,
        };
        assert_eq!(parse_reclaim_secs(None), AUX_TASKS_RECLAIM_SECS_DEFAULT);
        assert_eq!(parse_reclaim_secs(Some("300")), 300);
        assert_eq!(parse_reclaim_secs(Some(" 120 ")), 120, "设置值允许带空白");
        assert_eq!(
            parse_reclaim_secs(Some("1")),
            AUX_TASKS_RECLAIM_SECS_MIN,
            "过小会频繁冷开 ⇒ 夹到下限"
        );
        assert_eq!(
            parse_reclaim_secs(Some("999999")),
            AUX_TASKS_RECLAIM_SECS_MAX,
            "过大等于没有回收 ⇒ 夹到上限"
        );
        assert_eq!(
            parse_reclaim_secs(Some("0")),
            AUX_TASKS_RECLAIM_SECS_MIN,
            "0 不许变成「一隐藏就销毁」"
        );
        assert_eq!(
            parse_reclaim_secs(Some("abc")),
            AUX_TASKS_RECLAIM_SECS_DEFAULT,
            "非法值回落默认，不许 panic"
        );
        assert_eq!(
            parse_reclaim_secs(Some("-1")),
            AUX_TASKS_RECLAIM_SECS_DEFAULT,
            "负数解析失败 ⇒ 默认（`u64` 不让它变成 usize 大数）"
        );
    }

    /// 独立窗口的几何不变式：**永远不比主窗口大**、在主窗口内**居中**、
    /// 且最小尺寸不会把窗口顶回比目标更大。
    ///
    /// 为什么必须钉住：用户 2026-09-16 报的正是这个（「新窗口没居中，而且比主窗口还大很多」），
    /// 而这几条都是**几何量**—— 肉眼量不准，也只能靠算。
    #[cfg(desktop)]
    #[test]
    fn aux_window_fits_inside_the_main_window_and_is_centered() {
        use super::{fit_aux_window, AUX_WINDOW_MARGIN};
        // 四组真实参数：设置 780×600（最小 560×420）、日志 760×560（最小 420×320）、
        // 群任务 780×620（最小 360×420）、外链 1000×720（最小 420×320）。
        let cases = [
            ((780.0, 600.0), (560.0, 420.0)),
            ((760.0, 560.0), (420.0, 320.0)),
            ((780.0, 620.0), (360.0, 420.0)),
            ((1000.0, 720.0), (420.0, 320.0)),
        ];
        // 主窗口尺寸（物理像素）：默认 1000×680@100%、拉小、很小、放大、以及 125%/150% 缩放。
        let mains = [
            ((1000u32, 680u32), 1.0),
            ((900, 700), 1.0),
            ((700, 500), 1.0),
            ((400, 300), 1.0),
            ((1600, 1000), 1.0),
            ((1500, 1020), 1.25),
            ((1700, 1200), 1.5),
        ];
        // 主窗口左上角：主屏 (0,0)、右侧副屏 (1920,0)、**左侧**副屏（负坐标）——多屏必须都对。
        let origins = [(0i32, 0i32), (1920, 0), (-1920, 100), (100, 50)];
        for (ideal, min) in cases {
            for (size, scale) in mains {
                for main_pos in origins {
                    let g = fit_aux_window(size, main_pos, scale, ideal, min, AUX_WINDOW_MARGIN);
                    assert!(
                        g.size.0 <= size.0 && g.size.1 <= size.1,
                        "子窗口 {:?} 不能比主窗口 {:?} 大（ideal={ideal:?} scale={scale}）",
                        g.size,
                        size
                    );
                    assert!(
                        g.min.0 <= g.size.0 && g.min.1 <= g.size.1,
                        "最小尺寸 {:?} 不能大于实际尺寸 {:?} —— 否则系统会把窗口顶回去，缩小等于白做",
                        g.min,
                        g.size
                    );
                    // 居中：按真实外框算，左右/上下留边相等，且整体在主窗口内
                    let outer = (g.size.0 + 16, g.size.1 + 39); // 假装有 16/39 的边框与标题栏
                    let (x, y) = g.centered_pos(outer);
                    let left = x - main_pos.0;
                    let right = main_pos.0 + size.0 as i32 - (x + outer.0 as i32);
                    assert!(
                        (left - right).abs() <= 1,
                        "水平未居中：左 {left} 右 {right}"
                    );
                    let top = y - main_pos.1;
                    let bottom = main_pos.1 + size.1 as i32 - (y + outer.1 as i32);
                    assert!(
                        (top - bottom).abs() <= 1,
                        "垂直未居中：上 {top} 下 {bottom}"
                    );
                    let (ex, ey) = g.centered_pos(g.size);
                    assert!(
                        ex >= main_pos.0 && ey >= main_pos.1,
                        "不能跑到主窗口左上角之外"
                    );
                }
            }
        }
        // 装得下时必须**保持设计尺寸 × 主窗口缩放**（不能因为主窗口大就无限放大）
        let g = fit_aux_window((1600, 1000), (0, 0), 1.0, (780.0, 600.0), (560.0, 420.0), AUX_WINDOW_MARGIN);
        assert_eq!(g.size, (780, 600), "主窗口够大时应保持设计尺寸");
        let g = fit_aux_window((3000, 2000), (0, 0), 1.5, (780.0, 600.0), (560.0, 420.0), AUX_WINDOW_MARGIN);
        assert_eq!(
            g.size,
            (1170, 900),
            "150% 屏上 780×600 逻辑 = 1170×900 物理"
        );
        assert_eq!(g.min, (840, 630), "最小尺寸也要按同一缩放换成物理值");
        // 装不下时把边距留够（24 逻辑像素 × 缩放）
        let g = fit_aux_window((700, 500), (0, 0), 1.0, (780.0, 600.0), (560.0, 420.0), AUX_WINDOW_MARGIN);
        assert_eq!(
            g.size,
            (
                700 - 2 * AUX_WINDOW_MARGIN as u32,
                500 - 2 * AUX_WINDOW_MARGIN as u32
            )
        );
        let g = fit_aux_window((800, 600), (0, 0), 2.0, (780.0, 600.0), (560.0, 420.0), AUX_WINDOW_MARGIN);
        assert_eq!(
            g.size,
            (
                800 - 2 * (AUX_WINDOW_MARGIN * 2.0) as u32,
                600 - 2 * (AUX_WINDOW_MARGIN * 2.0) as u32
            )
        );
    }

    /// 群任务窗口与主窗口**同尺寸**（用户 2026-11-08：「应该跟主窗口一模一样大」）。
    ///
    /// inset=0 是关键：旧口径下子窗口总比主窗口窄 48px，设计尺寸再等于主窗口也只能得到
    /// 「主窗口 − 48px」。这条同时钉两件事：ideal=主窗口尺寸 + inset=0 时结果完全相等；
    /// 以及 inset 一旦写回 24，结果立刻收窄（反例自证，证明这条不是恒真）。
    #[cfg(desktop)]
    #[test]
    fn tasks_window_matches_the_main_window_exactly() {
        use super::{fit_aux_window, AUX_WINDOW_MARGIN};
        let main = (1000u32, 680u32);
        let g = fit_aux_window(main, (0, 0), 1.0, (1000.0, 680.0), (360.0, 420.0), 0.0);
        assert_eq!(g.size, main, "inset=0 + ideal=主窗口 ⇒ 一模一样大");
        assert_eq!(g.min, (360, 420), "最小尺寸不动（窄窗回退单栏照旧）");
        // 反例自证：inset 回到常规的 24 ⇒ 结果必须变小，否则上面那条判据在测空气。
        let padded = fit_aux_window(main, (0, 0), 1.0, (1000.0, 680.0), (360.0, 420.0), AUX_WINDOW_MARGIN);
        assert_eq!(padded.size, (1000 - 48, 680 - 48), "有衬边时必然窄 48px");
        assert_ne!(padded.size, g.size, "两种 inset 必须产出不同尺寸");
    }

    /// 群任务窗口的初始尺寸**只有一处来源**：主窗口在 `tauri.conf.json` 的 width/height。
    ///
    /// 纯计算那条只能证明"给对 ideal 就得到对尺寸"，证明不了 `ensure_tasks_window`
    /// 真的去读了主窗口配置 —— 写死 780×620 时它照样绿。所以这条查接线，并反向禁止
    /// 第二份数字再出现（同 `recenter_aux_window_actually_uses_the_placement_rules` 的做法）。
    #[cfg(desktop)]
    #[test]
    fn tasks_window_size_comes_from_the_main_window_config() {
        let src = include_str!("logs.rs");
        let start = src
            .find("fn ensure_tasks_window")
            .expect("ensure_tasks_window 必须还在（改名了就把这条一起改掉）");
        let body = &src[start..start + src[start..].find("\n}\n").expect("函数收尾") + 3];
        assert!(body.contains("main_window_design_size("), "必须先读主窗口配置");
        assert!(body.contains("(360.0, 420.0), 0.0"), "inset 必须是 0（与主窗口同尺寸）");
        assert!(body.contains("builder.inner_size(w, h)"), "builder 初始尺寸必须来自同一份 design");
        assert!(!body.contains("780.0, 620.0"), "不许再写死第二份 780×620");
        assert!(!body.contains("inner_size(780.0"), "不许再写死初始尺寸");
        // 反空转：切片必须只切到这一个函数（下一个函数是 task_window_group）
        assert!(!body.contains("fn task_window_group"), "切片吃进了后面的函数 ⇒ 上面几条恒真");
    }

    /// 预览窗默认尺寸 = **主窗口设计尺寸**，只被显示器工作区夹（2026-11-09 最新口径）。
    ///
    /// 用户原话（最新）：「默认尺寸...等同聊天主窗口设计尺寸」；此前"更大"的要求被这句取代。
    /// 旧实现把预览窗交给 `fit_aux_window`（不变式：子窗口永不比主窗口大）⇒ 默认 1120×820
    /// 一落地就被夹成「主窗口 − 48px」，比聊天窗口还小。这条钉住三件事：
    /// 等尺寸、上限是工作区、min ≤ size。
    #[cfg(desktop)]
    #[test]
    fn preview_window_default_matches_main_and_is_clamped_to_work_area() {
        use super::{clamp_aux_size, fit_aux_window, fit_window_in_work_area, AUX_WINDOW_MARGIN};
        let main = (1000u32, 680u32);
        let design = (main.0 as f64, main.1 as f64);

        // 常见桌面（1512×863 工作区）：与主窗口设计尺寸完全一致。
        let g = fit_window_in_work_area(main, (0, 0), 1.0, design, (480.0, 360.0), (1512, 863));
        assert_eq!(g.size, main, "预览窗默认必须等同主窗口设计尺寸");

        // 反例自证：换回旧的"子窗口永不比主窗口大"，结果必然更小 ⇒ 上面那条不是恒真。
        let old = fit_aux_window(main, (0, 0), 1.0, design, (480.0, 360.0), AUX_WINDOW_MARGIN);
        assert!(
            old.size.0 < g.size.0 && old.size.1 < g.size.1,
            "旧口径（夹到主窗口再减衬边）必须产出更小的窗口，实际 {:?} vs {:?}",
            old.size,
            g.size
        );

        // 小屏：工作区装不下 ⇒ 回退到工作区，绝不超出；min 不许被顶到比实际尺寸还大。
        let small = fit_window_in_work_area(main, (0, 0), 1.0, design, (480.0, 360.0), (1024, 700));
        assert_eq!(small.size, (1000, 680), "1000×680 装得下就原样");
        let tiny_screen =
            fit_window_in_work_area(main, (0, 0), 1.0, design, (480.0, 360.0), (900, 600));
        assert_eq!(tiny_screen.size, (900, 600), "装不下时夹到工作区");
        assert!(tiny_screen.min.0 <= tiny_screen.size.0 && tiny_screen.min.1 <= tiny_screen.size.1);

        // 高 DPI：按主窗口缩放换成物理像素（工作区本身已是物理值）。
        let hidpi =
            fit_window_in_work_area((2000, 1360), (0, 0), 2.0, design, (480.0, 360.0), (3024, 1726));
        assert_eq!(hidpi.size, (2000, 1360));
        assert_eq!(hidpi.min, (960, 720));

        // 极小工作区：min 压到实际尺寸，不违反"min ≤ size"（否则系统会把窗口顶回去）。
        let tiny = fit_window_in_work_area(main, (0, 0), 1.0, design, (480.0, 360.0), (320, 200));
        assert_eq!(tiny.size, (320, 200));
        assert!(tiny.min.0 <= tiny.size.0 && tiny.min.1 <= tiny.size.1);

        // 会话内记忆的还原边界：不低于最小尺寸、不超出工作区、正常值原样保留。
        assert_eq!(clamp_aux_size((200, 150), (480, 360), (1512, 863)), (480, 360));
        assert_eq!(clamp_aux_size((4000, 3000), (480, 360), (1512, 863)), (1512, 863));
        assert_eq!(clamp_aux_size((900, 700), (480, 360), (1512, 863)), (900, 700));
    }

    /// 预览窗的尺寸**来源与记忆方式**必须接线（纯计算那条证明不了"谁在用它"）。
    ///
    /// - 默认：直接读主窗口设计尺寸（`main_window_design_size`），不许再有第二份写死数字；
    /// - 拖动后：只在进程内存里记（`install_session_size_memory` / `apply_session_size`），
    ///   **不许**走 `restore_aux_window_size`（那是 window-state 的落盘状态，重启会回来）；
    /// - 插件侧必须把 `preview` 加进 denylist，否则它仍会替我们落盘。
    #[cfg(desktop)]
    #[test]
    fn preview_window_size_is_session_only_and_reads_the_main_design() {
        let src = include_str!("logs.rs");
        let start = src
            .find("fn ensure_preview_window")
            .expect("ensure_preview_window 必须还在（改名了就把这条一起改掉）");
        let body = &src[start..start + src[start..].find("\n}\n").expect("函数收尾") + 3];

        // 默认尺寸的来源：直接就是主窗口设计尺寸（不许再叠一层自己的常量）
        assert!(body.contains("main_window_design_size("), "默认尺寸必须先读主窗口配置");
        assert!(
            body.contains("if let Some((w, h)) = design"),
            "builder 的初始尺寸也必须来自同一份 design（读不到就不设，不许补影子常量）"
        );
        assert!(!body.contains("1120.0"), "不许再写死旧的 1120 宽");
        assert!(!body.contains("820.0"), "不许再写死旧的 820 高");

        // 会话内记忆：读（新建还原）与写（关窗记录）都接到这个函数上
        assert!(
            body.contains("install_session_size_memory(&win, crate::WINDOW_PREVIEW)"),
            "必须在新建时挂上本次运行内的尺寸记忆"
        );
        assert!(
            body.contains("apply_session_size(win, crate::WINDOW_PREVIEW, g)"),
            "新建时必须还原本次运行记下的尺寸"
        );

        // 记忆器本身的两条硬口径：全屏/最大化那一档不算"用户拖动的窗口尺寸"；只在关窗时落内存。
        let helper = src
            .split("fn install_session_size_memory")
            .nth(1)
            .expect("install_session_size_memory 必须还在");
        let helper = &helper[..helper.find("\n}\n").expect("函数收尾") + 3];
        assert!(helper.contains("tauri::WindowEvent::Resized(size)"), "必须从 Resized 事件抄尺寸");
        assert!(
            helper.contains("tauri::WindowEvent::CloseRequested"),
            "必须等到关窗那一刻才写内存（默认尺寸那次 set_size 不算用户拖动）"
        );
        assert!(
            helper.contains("is_fullscreen()"),
            "全屏那一下的 Resized 不许记进会话尺寸（否则下次开窗直接铺满、退出也回不到原尺寸）"
        );
        assert!(helper.contains("is_maximized()"), "最大化那一档同理不许记");

        // 不落盘：既不许读状态文件，也不许把尺寸写进 window-state
        assert!(
            !body.contains("restore_aux_window_size("),
            "预览窗不许走 window-state 的落盘还原（重启必须回默认）"
        );

        // 反空转：切片必须只到本函数（下一个函数是 get_image_preview_gallery）
        assert!(
            !body.contains("fn get_image_preview_gallery"),
            "切片吃进了后面的函数 ⇒ 上面几条恒真"
        );

        let lib = include_str!("../lib.rs");
        assert!(
            lib.contains(".with_denylist(&[WINDOW_SETTINGS, WINDOW_LOGS, WINDOW_PREVIEW])"),
            "window-state 插件必须把 preview 排除，否则它仍会按 label 落盘/恢复"
        );
    }

    /// 独立窗口**永远不许有一截掉在屏幕外**。
    ///
    /// 上面那条不变式管的是**创建那一刻**（子窗口不比主窗口大）。这一条管的是它管不到的
    /// 那半：常驻窗口、复用时刻意**不重算尺寸**（留住用户自己拉过的大小），于是
    /// "后来把主窗口拉小了 / 把窗口拉大了" 之后，按主窗口居中就会顶出屏幕边缘，
    /// 而这几扇都是无边框窗口 —— 掉出去的那一截没有把手能拖回来。
    #[cfg(desktop)]
    #[test]
    fn aux_windows_are_kept_inside_the_monitor_work_area() {
        use super::{clamp_pos_into_rect, fit_aux_window, AUX_WINDOW_MARGIN};
        // 主屏工作区 1512×863，顶部让给菜单栏 ⇒ 左上角 y 不是 0 而是 37
        let screen = (0i32, 37i32, 1512u32, 863u32);

        // ① 复现用户那一屏：主窗口被拖到屏幕顶上（甚至顶出屏幕），窗外框维持原来的大尺寸。
        let main_pos = (600i32, -120i32);
        let g = fit_aux_window((700, 400), main_pos, 1.0, (1120.0, 820.0), (480.0, 360.0), AUX_WINDOW_MARGIN);
        let raw = g.centered_pos((1120, 820)); // 旧摆法：按主窗口居中，尺寸用真实外框
        assert!(
            raw.1 < screen.1,
            "这条用例的前提就是「旧摆法确实顶出了工作区上缘」；前提不成立判据就空转了"
        );
        let fixed = clamp_pos_into_rect(raw, (1120, 820), screen);
        assert!(
            fixed.0 >= screen.0
                && fixed.1 >= screen.1
                && fixed.0 + 1120 <= screen.0 + 1512
                && fixed.1 + 820 <= screen.1 + 863,
            "钳完必须整扇落在工作区内，实际 {fixed:?}"
        );
        // 只越界一个轴 ⇒ 另一个轴不许跟着动（否则"修一个偏移"会变成窗口横向也跳一下）
        assert_eq!(fixed.0, raw.0, "水平本来就在屏内，不该被挪");

        // ② 窗口比那块屏还大 ⇒ 贴左上角，且**不许 panic**（clamp 在 lo > hi 时会 panic）
        let tiny = (0i32, 0i32, 800u32, 600u32);
        assert_eq!(clamp_pos_into_rect((5000, 5000), (1120, 820), tiny), (0, 0));

        // ③ 左侧副屏（负坐标）同样成立：边界是那块屏自己的，不是"距原点多远"。
        // 该屏 x ∈ [-1920, 0] ⇒ 1120 宽的窗最右只能到 0 - 1120 = -1120。
        let left = (-1920i32, 0i32, 1920u32, 1080u32);
        assert_eq!(clamp_pos_into_rect((-5000, -5000), (1120, 820), left), (-1920, 0));
        assert_eq!(clamp_pos_into_rect((9999, 9999), (1120, 820), left), (-1120, 260));

        // ④ 已经在工作区里 ⇒ 一字不动（防"钳制成把每扇窗口都硬拽到左上角"）
        assert_eq!(clamp_pos_into_rect((196, 58), (1120, 820), screen), (196, 58));
    }

    /// 上面那条只证明**算得对**；这一条证明 `recenter_aux_window` 真的去用了它。
    ///
    /// 为什么单独钉：注入变异时把 `clamp_pos_into_rect(base, outer, r)` 整段换成 `base`，
    /// 上面那条判据**全绿** —— 因为它测的是那两个纯函数本身，而坏掉的是"谁调它们"。
    /// 这正是本仓反复出现的那类缺口：判据读了自己新写的函数，没读被测的那一段。
    /// 判的是接线而不是观感（同 `lib_window_tests.rs` 里"每个 ensure_* 体必须含
    /// `apply_aux_geometry(`"那一条的做法）。
    #[cfg(desktop)]
    #[test]
    fn recenter_aux_window_actually_uses_the_placement_rules() {
        let src = include_str!("logs.rs");
        let start = src
            .find("fn recenter_aux_window")
            .expect("recenter_aux_window 必须还在（改名了就把这条一起改掉）");
        let body = &src[start..start + src[start..].find("\n}\n").expect("函数收尾") + 3];
        for call in [
            "clamp_pos_into_rect(", // 最后一道"不许掉出屏幕"
            "aux_anchor_rect(",     // 参照物是主窗口那块屏
            "geo.centered_pos(",    // 以主窗口为参照（2026-09-16 的口径）
        ] {
            assert!(
                body.contains(call),
                "`recenter_aux_window` 不再调用 {call} ⇒ 摆位规则被摘掉，而纯计算那条判据不会红"
            );
        }
        // 反空转：切片必须真的只切到这一个函数体，而不是整个文件尾部
        // （下一个函数是 `open_log_window`，它出现在切片里就说明收尾锚点找错了）
        assert!(
            !body.contains("open_log_window"),
            "切片吃进了后面的函数 ⇒ 上面几条在任何实现下都恒真"
        );
        assert!(body.contains("set_position"), "切片没吃到函数体");
    }

    /// 还原"用户上次拉的尺寸"时的钳制（配合 `restore_aux_window_size`）。
    ///
    /// 用户 2026-09-21：「任务新窗口也太大了吧，另外，这个窗口都没记住用户的尺寸吗？」
    /// 这两句是同一处逻辑的两面：还原得太宽松 ⇒ 状态文件里的历史大尺寸把窗口顶回去；
    /// 不还原 ⇒ 用户拉过的大小白拉。所以判据是**双向**的，缺一条都会退化成用户报过的毛病。
    #[cfg(desktop)]
    #[test]
    fn restored_aux_window_size_is_clamped_between_min_and_design() {
        use super::clamp_aux_size;
        let min = (360, 420);
        let design = (780, 620);
        // 用户拉小过 ⇒ 记住（这是"记住尺寸"的正面用例；之前的行为是把它丢回设计尺寸）
        assert_eq!(clamp_aux_size((600, 500), min, design), (600, 500));
        // 用户拉大过 / 老版本落过更大的盘 ⇒ 夹回设计尺寸
        assert_eq!(clamp_aux_size((1080, 780), min, design), design);
        // 只一边越界 ⇒ 只夹那一边（不要把没越界的一边也拖走）
        assert_eq!(clamp_aux_size((1080, 500), min, design), (780, 500));
        // 比最小还小 ⇒ 抬到最小（否则系统会把窗口顶回去，实际尺寸与状态对不上）
        assert_eq!(clamp_aux_size((100, 100), min, design), min);
        // 防御：min > max（几何不变式被违反）时不能 panic —— 窗口打不开比尺寸不合意严重得多
        assert_eq!(clamp_aux_size((500, 500), (900, 900), (780, 620)), (900, 900));
    }

    /// 落盘的"旧默认尺寸"必须被认出来，用户**真拉过**的尺寸必须保留（2026-11-08）。
    ///
    /// 背景：上一版默认是写死的 780×620，窗口状态插件把它落进了 `.window-state.json`
    /// （2x 屏 = 1560×1240）。用户从没拉过窗口时，`restore_aux_window_size` 会把这坨
    /// 历史残留原样还原，把新的设计尺寸（= 主窗口 1000×680）顶掉 —— 用户复核仍觉得窄。
    #[cfg(desktop)]
    #[test]
    fn legacy_default_persisted_size_is_dropped_but_user_sizes_are_kept() {
        use super::is_legacy_default_size;
        // 2x 屏上旧默认 780×620 的落盘值 = 1560×1240 ⇒ 是历史残留，必须丢
        assert!(is_legacy_default_size((1560, 1240), (1560, 1240)));
        // ±2px 取整容差（1.25x / 1.5x 这类缩放下落盘值可能差一两个像素）
        assert!(is_legacy_default_size((1562, 1238), (1560, 1240)));
        // 用户真拉过的尺寸必须保留（哪怕只差出容差一点点）
        assert!(!is_legacy_default_size((1700, 1300), (1560, 1240)));
        assert!(!is_legacy_default_size((1563, 1240), (1560, 1240)));
        // 只有一侧命中也不算旧默认（否则"用户只调了高度"会被整扇丢掉）
        assert!(!is_legacy_default_size((1560, 1300), (1560, 1240)));
    }

    /// 群任务窗必须**接上**旧默认回落；预览窗**不许**参与任何落盘还原。
    ///
    /// 纯计算那条只证明"认得出旧默认"，证明不了 `ensure_tasks_window` 真的把
    /// `Some(TASKS_LEGACY_DEFAULT_SIZE)` 传了下去 —— 不接线的修复等于没修。
    #[cfg(desktop)]
    #[test]
    fn tasks_window_wires_the_legacy_default_drop() {
        let src = include_str!("logs.rs");
        let start = src
            .find("fn ensure_tasks_window")
            .expect("ensure_tasks_window 必须还在（改名了就把这条一起改掉）");
        let body = &src[start..start + src[start..].find("\n}\n").expect("函数收尾") + 3];
        assert!(
            body.contains("restore_aux_window_size(win, &g, Some(TASKS_LEGACY_DEFAULT_SIZE))"),
            "群任务窗必须把旧默认传进去，否则落盘的历史尺寸又会顶掉新默认"
        );
        // 常数值本身必须真是旧写死的那一档，否则"旧默认"换成别的数这条判据就认不出来。
        let decl = src
            .split("const TASKS_LEGACY_DEFAULT_SIZE")
            .nth(1)
            .expect("TASKS_LEGACY_DEFAULT_SIZE 必须还在");
        let decl = &decl[..decl.find(';').expect("常量声明收尾")];
        assert!(decl.contains("780.0"), "旧默认宽度必须是 780");
        assert!(decl.contains("620.0"), "旧默认高度必须是 620");
        // 预览窗（2026-11-09 改为会话内记忆）**不许**再走落盘还原：
        // `restore_aux_window_size` 读的是 `tauri-plugin-window-state` 的磁盘状态，
        // 调一次就等于"重启后还记着上次尺寸"，与用户要求相反。
        let preview = src
            .split("fn ensure_preview_window")
            .nth(1)
            .expect("ensure_preview_window 必须还在");
        let preview_body =
            &preview[..preview.find("\n}\n").expect("ensure_preview_window 收尾") + 3];
        assert!(
            !preview_body.contains("restore_aux_window_size("),
            "预览窗不许再调 `restore_aux_window_size` —— 它的尺寸只在本次运行内记住，重启回默认"
        );
    }

    /// `generate_handler!` 里列出的命令在**移动端也必须存在**。
    ///
    /// 为什么必须守：`lib.rs` 的 `generate_handler!` 是**无条件**列出命令名的，而
    /// `#[tauri::command]` 生成的包装宏跟着函数一起被 `#[cfg(desktop)]` 裁掉 ——
    /// 于是"桌面专属命令 + 无条件列出"就等于 **Android/iOS 目标编译失败（E0433）**。
    /// 2026-09-12 本轮就是这样踩到的：四个设置/日志窗口命令让移动端整包编不出来，
    /// 而当时**没有任何守门**（`cargo test --lib` 只按桌面口径检查）。
    ///
    /// 判据：凡是被列出的、且定义处带 `#[cfg(desktop)]` 的命令，必须同时有
    /// `#[cfg(mobile)]` 的桩（沿用 `focus_window` 的范式）。
    #[test]
    fn every_handler_command_exists_for_mobile() {
        // 本文件自身的源码（用于查 `#[cfg(desktop)]` / `#[cfg(mobile)]` 成对性）
        let src = include_str!("../commands.rs");
        let lib_src = include_str!("../lib.rs");
        let marker = if lib_src.contains("app_invoke_handler![") {
            "app_invoke_handler!["
        } else {
            "generate_handler!["
        };
        let start = lib_src
            .find(marker)
            .unwrap_or_else(|| panic!("lib.rs 应有 {marker}"));
        let rest = &lib_src[start..];
        let end = rest.find(']').expect("generate_handler! 应有收尾方括号");
        let listed: Vec<&str> = rest[..end]
            .lines()
            .filter_map(|l| l.trim().strip_prefix("commands::"))
            .map(|s| s.trim().trim_end_matches(','))
            .filter(|s| !s.is_empty())
            .collect();
        assert!(
            listed.len() > 50,
            "命令列表解析异常（只解析出 {} 条）—— 守卫会变成空转",
            listed.len()
        );
        for name in listed {
            let desktop_only = src.contains(&format!(
                "#[cfg(desktop)]\n#[tauri::command]\npub fn {name}("
            ));
            if !desktop_only {
                continue; // 非桌面专属 ⇒ 移动端本来就有
            }
            let has_mobile = src.contains(&format!(
                "#[cfg(mobile)]\n#[tauri::command]\npub fn {name}("
            ));
            assert!(
                has_mobile,
                "命令 `{name}` 是桌面专属（#[cfg(desktop)]）却被 generate_handler! 无条件列出，\n\
                 且没有 #[cfg(mobile)] 桩 ⇒ Android/iOS 目标会编译失败（E0433）。\n\
                 修法：照着 `focus_window` 加一个移动端桩（打开类返回明确 Err、关闭类 Ok(())）。"
            );
        }
    }

    use super::{
        check_message_content, decode_outgoing_image, group_file_progress_from, image_extension,
        normalize_routed_address, MAX_MESSAGE_LEN, MAX_OUTGOING_IMAGE_BYTES,
    };
    use crate::state::GroupFileRecipient;
    use std::collections::HashSet;

    fn recipient(id: &str, progress: f64) -> GroupFileRecipient {
        GroupFileRecipient {
            recipient_id: id.to_string(),
            status: if progress >= 1.0 {
                "completed"
            } else {
                "sending"
            }
            .to_string(),
            progress,
            updated_at: 0,
        }
    }

    fn online(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    /// 好友在线判据：**最近见过 或 有活链路**；只"在节点表里"不算在线。
    ///
    /// 两条真机结论一起钉住：① 节点条目在掉线后会**保留**（`mark_peer_offline` 不再删，
    /// 否则 Mac 的「添加好友」列表里对端只闪一下）；② 因此"在表里"绝不能等价于"在线"，
    /// 否则就是复核抓到过的"连过又掉线 ⇒ 永久在线"。
    #[test]
    fn friend_online_needs_freshness_or_an_active_link() {
        let now = 1_000_000_000_000_i64;
        // 刚见过（节点条目保留着）⇒ 在线
        assert!(friend_is_online(now - 1_000, now, false));
        // 15s 边界内 ⇒ 在线（announce 5s 一轮 + 抖动，容忍丢一两轮）
        assert!(friend_is_online(now - FRIEND_ONLINE_GRACE_MS, now, false));
        // 超过窗口且没有链路 ⇒ 离线（就是"连过又掉线"的那个场景）
        assert!(!friend_is_online(
            now - FRIEND_ONLINE_GRACE_MS - 1,
            now,
            false
        ));
        assert!(!friend_is_online(0, now, false));
        // 有活链路 ⇒ 恒在线（哪怕很久没有 announce：跨子网中继场景）
        assert!(friend_is_online(0, now, true));
    }

    /// 用户口径：进度条只按**发送时在线的成员**算。
    /// 复现场景：群 3 人，1 人离线；两个在线成员都收完 ⇒ 进度必须是 **100%**，
    /// 而不是被离线成员的 0 拖成 50%（这正是 `6e9b96e` 那轮用户反馈的「卡在 50%」）。
    #[test]
    fn group_file_progress_ignores_offline_members() {
        let rs = vec![
            recipient("a", 1.0),
            recipient("b", 1.0),
            recipient("offline", 0.0),
        ];
        let snap = online(&["a", "b"]);
        assert_eq!(group_file_progress_from(&rs, Some(&snap), 0.0), 1.0);
        // 对照组：不传快照（全体口径）时，同一组数据只有 2/3 —— 证明差异来自分母而非巧合。
        let all = group_file_progress_from(&rs, None, 0.0);
        assert!(
            (all - 2.0 / 3.0).abs() < 1e-9,
            "全体口径应为 2/3，实际 {all}"
        );
    }

    /// 离线成员之后上线补发**不得回退**进度条：分母是冻结快照，与他的进度无关。
    #[test]
    fn late_online_member_does_not_regress_progress() {
        let snap = online(&["a", "b"]);
        let done = vec![
            recipient("a", 1.0),
            recipient("b", 1.0),
            recipient("offline", 0.0),
        ];
        assert_eq!(group_file_progress_from(&done, Some(&snap), 0.0), 1.0);
        // 离线者开始补发（进度 0.5）——仍在快照外，不影响结果
        let catching_up = vec![
            recipient("a", 1.0),
            recipient("b", 1.0),
            recipient("offline", 0.5),
        ];
        assert_eq!(
            group_file_progress_from(&catching_up, Some(&snap), 0.0),
            1.0
        );
    }

    /// 在线成员未全部完成时，进度是在线成员的平均值（不是 max，也不是全体）。
    #[test]
    fn group_file_progress_averages_online_members() {
        let rs = vec![
            recipient("a", 1.0),
            recipient("b", 0.0),
            recipient("offline", 1.0),
        ];
        let snap = online(&["a", "b"]);
        assert_eq!(group_file_progress_from(&rs, Some(&snap), 0.0), 0.5);
    }

    /// 发送时无人在线 ⇒ 进度恒 0（没有「在线成员都收到了」这件事）。
    #[test]
    fn group_file_progress_is_zero_when_nobody_online_at_send() {
        let rs = vec![recipient("a", 0.0), recipient("b", 0.0)];
        let empty = HashSet::new();
        assert_eq!(group_file_progress_from(&rs, Some(&empty), 0.0), 0.0);
        // 即便调用方传了 fallback（本连接字节进度），空快照也必须压到 0 ——
        // 否则「发给一个刚好在线的成员」会看起来像全群都完成了。
        assert_eq!(group_file_progress_from(&rs, Some(&empty), 0.7), 0.0);
    }

    /// 快照丢失（重启后内存态清空）时退回全体口径；空集合/越界 fallback 都要夹紧。
    #[test]
    fn group_file_progress_fallback_and_clamp() {
        let rs = vec![recipient("a", 0.5), recipient("b", 0.5)];
        assert_eq!(group_file_progress_from(&rs, None, 0.0), 0.5);
        assert_eq!(
            group_file_progress_from(&[], None, 0.3),
            0.3,
            "无 recipient 时用 fallback"
        );
        assert_eq!(
            group_file_progress_from(&rs, None, 2.0),
            1.0,
            "fallback 超界要夹到 1"
        );
        assert_eq!(
            group_file_progress_from(&rs, None, -1.0),
            0.5,
            "负 fallback 不得把进度拉成负"
        );
    }

    /// Routed 端点地址：`ip` 与 `ip:port` 两种写法都收（省略端口补标准 `TCP_PORT`），
    /// 并在**存储前规范化**——这样 add 与 remove 比较的是同一个字符串，
    /// 不会出现「加进去了却删不掉」。IPv6 当场明确拒绝。
    #[test]
    fn routed_endpoint_address_is_normalized_to_ipv4_socket() {
        // 省略端口 → 补标准端口（端口是内部细节，用户不必知道）
        assert_eq!(
            normalize_routed_address("100.64.0.1").unwrap(),
            format!("100.64.0.1:{}", crate::protocol::TCP_PORT)
        );
        // 显式端口 → 原样保留（对端用了 --instance 的场景）
        assert_eq!(
            normalize_routed_address("100.64.0.1:60002").unwrap(),
            "100.64.0.1:60002"
        );
        // 前后空白容错（从聊天窗口复制地址常带空格）
        assert_eq!(
            normalize_routed_address("  192.168.1.5  ").unwrap(),
            format!("192.168.1.5:{}", crate::protocol::TCP_PORT)
        );

        // 格式错误
        assert!(normalize_routed_address("100.64.0.1:").is_err());
        assert!(normalize_routed_address("garbage").is_err());
        assert!(normalize_routed_address("").is_err());

        // IPv6：拒绝，且错误信息要能给出可操作的指引
        let err = normalize_routed_address("[fd7a:115c:a1e0::1]:59992").unwrap_err();
        assert!(err.contains("IPv6"), "错误信息应点明 IPv6：{err}");
        assert!(normalize_routed_address("fd7a:115c:a1e0::1").is_err());
    }
    use base64::{engine::general_purpose::STANDARD, Engine as _};

    // ---------- 单条消息长度上限：超限报错，绝不静默截断 ----------

    #[test]
    fn message_content_within_limit_is_returned_unchanged() {
        let ok = "a".repeat(MAX_MESSAGE_LEN);
        let got = check_message_content(ok.clone()).unwrap();
        assert_eq!(got, ok, "恰好到上限必须原样通过，不能被改动");
    }

    #[test]
    fn message_content_over_limit_is_rejected_not_truncated() {
        let over = "b".repeat(MAX_MESSAGE_LEN + 1);
        let err = check_message_content(over).unwrap_err();
        assert!(err.contains("过长"), "错误文案应说明「过长」：{err}");
        assert!(
            err.contains(&(MAX_MESSAGE_LEN + 1).to_string()),
            "应告知实际长度，便于用户判断如何分段：{err}"
        );
    }

    #[test]
    fn message_length_is_counted_in_chars_not_bytes() {
        // 按字符计数：5 万汉字（15 万字节）合法，5 万零 1 个汉字才拒绝。
        // 若误按字节计数，5 万汉字会被判超限，正常长文就发不出去了。
        let cjk = "中".repeat(MAX_MESSAGE_LEN);
        assert!(check_message_content(cjk).is_ok());

        let cjk_over = "中".repeat(MAX_MESSAGE_LEN + 1);
        assert!(check_message_content(cjk_over).is_err());
    }

    #[test]
    fn empty_message_content_is_allowed_at_this_layer() {
        // 空内容的拦截属于上层（发送键置灰），这里不做业务判断，避免产生第二处规则。
        assert!(check_message_content(String::new()).is_ok());
    }

    #[test]
    fn image_extension_maps_common_mimes() {
        assert_eq!(image_extension("image/png"), Some("png"));
        assert_eq!(image_extension("image/jpeg"), Some("jpg"));
        assert_eq!(image_extension("image/gif"), Some("gif"));
        assert_eq!(image_extension("image/webp"), Some("webp"));
        assert_eq!(image_extension("IMAGE/PNG"), Some("png"));
        assert_eq!(image_extension("image/bmp"), None);
        assert_eq!(image_extension("text/plain"), None);
    }

    fn data_url(mime: &str, bytes: &[u8]) -> String {
        format!("data:{};base64,{}", mime, STANDARD.encode(bytes))
    }

    #[test]
    fn decode_accepts_png_jpeg_gif_webp() {
        for mime in ["image/png", "image/jpeg", "image/gif", "image/webp"] {
            let expected_ext = image_extension(mime).unwrap();
            let url = data_url(mime, b"fake-image-body");
            let (ext, bytes) = decode_outgoing_image(&url).unwrap();
            assert_eq!(ext, expected_ext);
            assert_eq!(bytes, b"fake-image-body");
        }
    }

    #[test]
    fn decode_rejects_non_image_mime() {
        let url = data_url("text/plain", b"hello");
        assert!(decode_outgoing_image(&url).unwrap_err().contains("图片"));
    }

    #[test]
    fn decode_rejects_unsupported_image_mime() {
        let url = data_url("image/bmp", b"hello");
        assert!(decode_outgoing_image(&url).unwrap_err().contains("不支持"));
    }

    #[test]
    fn decode_rejects_invalid_base64() {
        let url = "data:image/png;base64,!!!";
        assert!(decode_outgoing_image(url).unwrap_err().contains("解码失败"));
    }

    #[test]
    fn decode_rejects_malformed_data_url() {
        assert!(decode_outgoing_image("not-a-data-url").is_err());
        assert!(decode_outgoing_image("data:image/png").is_err());
        assert!(decode_outgoing_image("data:image/png,raw").is_err());
    }

    #[test]
    fn decode_rejects_empty_image() {
        let url = data_url("image/png", b"");
        assert!(decode_outgoing_image(&url).unwrap_err().contains("为空"));
    }

    #[test]
    fn decode_rejects_over_byte_limit() {
        let big = vec![0u8; (MAX_OUTGOING_IMAGE_BYTES + 1) as usize];
        let url = data_url("image/png", &big);
        let err = decode_outgoing_image(&url).unwrap_err();
        assert!(err.contains("过大"));
        assert!(err.contains(&MAX_OUTGOING_IMAGE_BYTES.to_string()));
    }

    /// **设置变更的补丁必须"只带变了的键、且键名与前端 camelCase 一致"**。
    ///
    /// 这是 `settings-changed` 从"无载荷 + 全量重拉"改成"带补丁 + 零 IPC"的地基：
    /// 键名写错（例如 `theme_color` 而不是 `themeColor`）不会报错，只会让另一个窗口
    /// **静默地不更新**（用户看到的就是"设置里改了、主界面没变"那类幽灵问题）。
    #[test]
    fn settings_patch_carries_only_changed_keys_with_camel_case_names() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::SCHEMA).unwrap();
        crate::db::set_setting(&conn, "theme_color", "#123456").unwrap();
        crate::db::set_setting(&conn, "language", "en-US").unwrap();
        crate::db::set_setting(&conn, "dark_mode", "1").unwrap();

        let patch = super::settings_patch_values(&conn, &["themeColor", "language", "darkMode"]);
        let obj = patch.as_object().expect("补丁必须是 JSON 对象");
        assert_eq!(obj.len(), 3, "只应包含被点名的键");
        assert_eq!(obj["themeColor"], serde_json::json!("#123456"));
        assert_eq!(obj["language"], serde_json::json!("en-US"));
        assert_eq!(
            obj["darkMode"],
            serde_json::json!(true),
            "dark_mode 要转成布尔"
        );
        assert!(obj.get("theme_color").is_none(), "键名必须是 camelCase");
        assert!(obj.get("fontFamily").is_none(), "没变的键不得出现");

        // 通知两项的缺省是"开"（与 get_settings 同口径）：没设置过也必须给 true，
        // 否则另一个窗口会把"通知已开启"应用成关闭。
        let patch = super::settings_patch_values(&conn, &["notifyEnabled", "notifyShowContent"]);
        assert_eq!(patch["notifyEnabled"], serde_json::json!(true));
        assert_eq!(patch["notifyShowContent"], serde_json::json!(true));

        // 资料/目录不在 Settings 形状里 ⇒ 不放进补丁（接收方看到键名会定向重拉）
        let patch = super::settings_patch_values(&conn, &["nickname", "avatar", "shareDir"]);
        assert_eq!(patch.as_object().unwrap().len(), 0);
    }

    /// **清空必须是"分批 + 批间放锁"** —— 这是"点清除数据不再卡死"的机制本身。
    ///
    /// 用户实测：点「清除数据」时设置窗口整个卡死、点不动。根因是原实现用一个横跨所有表的
    /// 大事务，把 `db` 互斥锁握住数秒；期间每个读命令都在等锁，等锁的 async 任务占住工作线程，
    /// 新 IPC 排不上队。修法是分批 —— 本用例**确定性地**证明"单次只删一批"：
    /// 若有人把它改回"一个大事务"，第一次调用就会把表删光，下面的断言立刻失败。
    #[test]
    fn clear_is_batched_so_the_db_lock_is_held_only_briefly() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::SCHEMA).unwrap();
        let rows = super::CLEAR_BATCH_ROWS * 2 + 10;
        {
            let tx = conn.unchecked_transaction().unwrap();
            for i in 0..rows {
                tx.execute(
                    "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, status)
                     VALUES(?1, 'c1', 'me', 'peer', 'text', 'x', ?2, 'sent')",
                    rusqlite::params![format!("m{i}"), i as i64],
                )
                .unwrap();
            }
            tx.commit().unwrap();
        }
        let db = crate::db_hold::DbLock::new(conn);

        // ① 单次调用只允许删一批
        let first = super::clear_one_batch(&db, "messages").unwrap();
        assert_eq!(
            first,
            super::CLEAR_BATCH_ROWS as u64,
            "单次调用必须只删一批（一次 2000 行）；删更多说明事务又变大了"
        );
        // 这一批的取锁必须有读数：2026-10-17 之前这里走的是裸 Mutex，而"点「清除数据」
        // 界面卡死"正是持锁观测要量的一位 —— 量不到就等于那条路没修。
        assert_eq!(
            db.take_summary().takes,
            1,
            "一批删除恰好一次取锁，且必须经带计时的锁；计到 0 就是又退回裸 Mutex"
        );
        let left_after_first: i64 = db
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(
            left_after_first,
            rows as i64 - super::CLEAR_BATCH_ROWS as i64,
            "第一次调用只该删掉一批（剩 {} 行）—— 若这里是 0，说明又回到\"一个大事务握住锁\"了",
            rows - super::CLEAR_BATCH_ROWS
        );

        // ② 循环删干净
        let mut total = first;
        loop {
            let n = super::clear_one_batch(&db, "messages").unwrap();
            total += n;
            if n == 0 {
                break;
            }
        }
        assert_eq!(total, rows as u64, "必须把行删干净");
        // ③ 从头到尾的持锁读数：一次核对行数的读 + 四批删除，一条都不许漏计；
        //    而"分批"要证明的是**没有任何一批**慢到该被单独说出来。
        let s = db.take_summary();
        assert_eq!(
            s.takes,
            4,
            "①之后又有 1 次核对行数的读 + 3 批删除 ⇒ 4 次；少于这个数就是有取锁绕开了计时，实得 {s:?}"
        );
        assert_eq!(s.slow, 0, "分批之后没有任何一批该被判成慢持锁，实得 {s:?}");
        assert!(
            s.hold_max_ms < crate::db_hold::DEFAULT_SLOW_MS,
            "单批最长持有 {}ms 必须压在阈值 {}ms 之下 ⇒ 分批还在起作用",
            s.hold_max_ms,
            crate::db_hold::DEFAULT_SLOW_MS
        );
        let left: i64 = db
            .lock()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM messages", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0, "表必须清空");
    }

    #[test]
    fn decode_respects_exact_byte_limit() {
        let exact = vec![0u8; MAX_OUTGOING_IMAGE_BYTES as usize];
        let url = data_url("image/png", &exact);
        let (_, bytes) = decode_outgoing_image(&url).unwrap();
        assert_eq!(bytes.len() as u64, MAX_OUTGOING_IMAGE_BYTES);
    }

    /// **`content://` URI → 真实文件名**（安卓选择器的返回值解析规则）。
    #[test]
    fn content_uri_yields_a_real_file_name_when_it_encodes_one() {
        // external-storage / documents 提供者会把相对路径编码进 URI
        assert_eq!(
            super::name_from_content_uri(
                "content://com.android.externalstorage.documents/document/primary%3ADownload%2Freport.pdf"
            )
            .as_deref(),
            Some("report.pdf")
        );
        assert_eq!(
            super::name_from_content_uri(
                "content://x/document/primary%3APictures%2FIMG%202024.jpg"
            )
            .as_deref(),
            Some("IMG 2024.jpg")
        );
        // MediaStore（相册）只有数字 id ⇒ 取不到名字，交给内容嗅探
        assert_eq!(
            super::name_from_content_uri("content://media/external/images/media/1000000033"),
            None
        );
        // 危险/异常形状一律拒绝（不能让它决定落盘路径）
        assert_eq!(
            super::name_from_content_uri("content://x/document/..%2F..%2Fetc%2Fpasswd"),
            None
        );
        assert_eq!(
            super::name_from_content_uri("content://x/document/noext"),
            None
        );
    }

    /// **按文件头嗅探媒体类型**：相册 URI 没有扩展名，靠内容才能把图片发成"图片"。
    #[test]
    fn sniff_media_ext_recognises_the_common_types() {
        assert_eq!(super::sniff_media_ext(&[0xFF, 0xD8, 0xFF, 0xE0]), "jpg");
        assert_eq!(super::sniff_media_ext(b"\x89PNG\r\n\x1a\n"), "png");
        assert_eq!(super::sniff_media_ext(b"GIF89a"), "gif");
        assert_eq!(
            super::sniff_media_ext(b"RIFF\x00\x00\x00\x00WEBPVP8 "),
            "webp"
        );
        assert_eq!(super::sniff_media_ext(b"%PDF-1.7"), "pdf");
        assert_eq!(super::sniff_media_ext(b"PK\x03\x04"), "zip");
        // 未知内容 → bin（当成普通文件，绝不猜成图片）
        assert_eq!(super::sniff_media_ext(b"\x00\x01\x02\x03"), "bin");
        assert_eq!(super::sniff_media_ext(&[]), "bin");

        // ===== HEIC/HEIF family（ISO BMFF ftyp box at offset 4）=====
        assert_eq!(super::sniff_media_ext(b"\x00\x00\x00\x20ftypheic"), "heic");
        assert_eq!(super::sniff_media_ext(b"\x00\x00\x00\x20ftypheix"), "heic");
        assert_eq!(super::sniff_media_ext(b"\x00\x00\x00\x20ftypmif1"), "heic");
        assert_eq!(super::sniff_media_ext(b"\x00\x00\x00\x20ftypmsf1"), "heic");
        assert_eq!(super::sniff_media_ext(b"\x00\x00\x00\x20ftyphevc"), "heic");

        // ===== MP4 / MOV / 视频格式（ISO BMFF ftyp box）=====
        assert_eq!(super::sniff_media_ext(b"\x00\x00\x00\x20ftypisom"), "mp4");
        assert_eq!(super::sniff_media_ext(b"\x00\x00\x00\x20ftypmp42"), "mp4");
        assert_eq!(super::sniff_media_ext(b"\x00\x00\x00\x20ftypM4V "), "mp4");
        assert_eq!(super::sniff_media_ext(b"\x00\x00\x00\x20ftypqt  "), "mov");
        assert_eq!(super::sniff_media_ext(b"\x00\x00\x00\x20ftyp3gpp5"), "3gp");
        assert_eq!(super::sniff_media_ext(b"\x00\x00\x00\x20ftyp3gp"), "3gp");

        // ===== WebM（EBML 容器）=====
        assert_eq!(super::sniff_media_ext(b"\x1A\x45\xDF\xA3\x01\x00\x00\x00"), "webm");

        // ===== AVI（RIFF....AVI）=====
        assert_eq!(
            super::sniff_media_ext(b"RIFF\x00\x00\x00\x00AVI LIST"),
            "avi"
        );

        // ===== FLV =====
        assert_eq!(super::sniff_media_ext(b"FLV\x01\x00\x00\x00\x09"), "flv");
    }

    /// 文件名消毒：不允许写出缓存目录之外，也不允许空名字。
    #[test]
    fn rewrite_file_name_chars_replaces_separators_instead_of_failing() {
        let escaped = super::rewrite_file_name_chars("../../etc/passwd");
        assert!(
            !escaped.contains('/') && !escaped.contains('\\'),
            "消毒后不能含路径分隔符：{escaped}"
        );
        assert_eq!(super::rewrite_file_name_chars("a/b\\c.txt"), "a_b_c.txt");
        assert_eq!(super::rewrite_file_name_chars("   "), "file.bin");
        assert_eq!(super::rewrite_file_name_chars("...hidden"), "hidden");
        assert_eq!(super::rewrite_file_name_chars("正常名字.pdf"), "正常名字.pdf");
    }

    /// **已经是好友的人，其好友申请不该再出现在「新朋友」里**（用户 2026-09-12 真机实测要求）。
    fn pending(from: &str) -> super::PendingRequest {
        super::PendingRequest {
            from: from.to_string(),
            from_nickname: from.to_string(),
            from_avatar: None,
            ts: 1,
            request_id: 0,
        }
    }

    fn ids(list: &[&str]) -> std::collections::HashSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn pending_request_from_an_existing_friend_is_not_actionable() {
        // 不是好友 → 该显示
        assert!(super::is_actionable_request(&pending("A"), &ids(&[])));
        assert!(super::is_actionable_request(&pending("A"), &ids(&["B"])));
        // 已是好友 → 不显示（这正是用户报的"点了同意，对方那边申请还挂着"）
        assert!(!super::is_actionable_request(&pending("A"), &ids(&["A"])));
        assert!(!super::is_actionable_request(
            &pending("A"),
            &ids(&["A", "B"])
        ));
    }

    /// 蓝牙开关的决策规则：**最后一次意图胜出**，冷却只排队、不丢弃。
    ///
    /// 为什么必须守（用户 2026-09-13）：
    /// - 旧实现"冷却期内直接忽略请求"会把用户"关一下马上又开"的第二次点击**静默吞掉**
    ///   ⇒ 开关看起来点了没反应；
    /// - 反过来，抖动的调用方（每秒十几次开/关）必须仍然被挡住 —— 每次真实启停都要等满冷却，
    ///   这是 2026-09-12"整个应用顿卡"那个事故的护栏。
    ///
    /// 两条都在下面钉住。
    #[cfg(feature = "bluetooth")]
    #[test]
    fn bt_switch_plan_coalesces_intent_and_keeps_the_cooldown() {
        use super::bt_switch_plan;
        const CD: u64 = 3_000;

        // ① 常规：从未启停过 + 运行状态与目标不同 ⇒ 立刻动手
        let p = bt_switch_plan(false, true, Some(true), 0, 10_000, CD);
        assert!(p.apply && p.wait_ms == 0, "第一次开启必须立刻执行：{p:?}");

        // ② 幂等：运行状态已经是目标状态 ⇒ 不碰蓝牙栈（抖动护栏）
        let p = bt_switch_plan(true, true, Some(true), 10_000, 10_100, CD);
        assert!(!p.apply, "已经是目标状态时不许再启停：{p:?}");

        // ③ 冷却期内**改主意** ⇒ 不是丢弃，而是排队等够冷却再执行
        let p = bt_switch_plan(false, true, Some(true), 10_000, 11_000, CD);
        assert!(p.apply, "冷却期内的新意图必须被执行（不能丢）：{p:?}");
        assert_eq!(p.wait_ms, 2_000, "应等到 3s 冷却结束：{p:?}");

        // ④ 冷却已过 ⇒ 立刻执行
        let p = bt_switch_plan(false, true, Some(true), 10_000, 14_000, CD);
        assert!(p.apply && p.wait_ms == 0, "冷却结束后应立刻执行：{p:?}");

        // ⑤ 意图已被更晚的请求改写 ⇒ 本请求什么都不做（让那次去做）
        let p = bt_switch_plan(false, true, Some(false), 10_000, 20_000, CD);
        assert!(!p.apply, "被更晚的意图取代的请求不该动蓝牙栈：{p:?}");
        assert!(p.reason.contains("取代"), "原因要说清楚：{p:?}");

        // ⑥ 时钟回拨 / 毫秒溢出：不允许 panic，也不允许负等待
        let p = bt_switch_plan(false, true, Some(true), 10_000, 5_000, CD);
        assert!(p.apply && p.wait_ms == CD, "时钟回拨时按满冷却等待：{p:?}");
    }

    /// `latest_todo_def`：从消息日志里取"最新一条定义"，规则必须与前端 `newer()` 一致。
    ///
    /// 为什么这条必须有：它是**服务端鉴权的唯一依据**（谁创建、指派了谁）——
    /// 取错一条（例如按随机 id 排序而没按 `seq`）就会让"谁能改"判错，
    /// 而这类错误在界面上完全看不出来（只是某些人少了几个按钮、或多了不该有的权限）。
    #[test]
    fn latest_todo_def_follows_the_same_lww_rule_as_the_frontend() {
        use crate::protocol::TodoPayload;
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::SCHEMA).unwrap();
        let conv = "group:g1";
        let payload = |title: &str| TodoPayload {
            todo_id: "todo-1".into(),
            title: title.into(),
            assignees: vec!["alice".into()],
            status: "todo".into(),
            creator: "alice".into(),
            deleted: false,
            description: String::new(),
            images: vec![],
            archived: false,
            done_at: None,
            number: 0,
            priority: "normal".to_string(),
            category: "task".to_string(),
            custom_category: String::new(),
            // 与 `custom_category` 同一格道理：夹具/测试载荷少一个字段，被测的就是自造路径。
            custom_icon: String::new(),
            related_on: None,
            tags: vec![],
            linked_from: None,
            ..Default::default()
        };
        let insert = |msg_id: &str, seq: i64, p: &TodoPayload| {
            conn.execute(
                "INSERT INTO messages (msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status) \
                 VALUES (?1, ?2, 'alice', 'bob', 'todo', ?3, 0, ?4, 'sent')",
                rusqlite::params![msg_id, conv, serde_json::to_string(p).unwrap(), seq],
            )
            .unwrap();
        };
        insert("m1", 5, &payload("旧标题"));
        insert("m2", 6, &payload("新标题"));
        insert("m3", 6, &payload("同 seq 但 msg_id 更大"));
        assert_eq!(
            super::latest_todo_def(&conn, conv, "todo-1").unwrap().title,
            "同 seq 但 msg_id 更大",
            "同 seq 时必须按 msg_id 取更大者（与前端 newer() 同规则）"
        );
        assert!(
            super::latest_todo_def(&conn, conv, "todo-2").is_none(),
            "别的 todo_id 不许串台"
        );
        assert!(
            super::latest_todo_def(&conn, "group:g2", "todo-1").is_none(),
            "别的群不许串台"
        );
    }

    /// 「线上**没带**这一格」不等于「就是这一格」：`4.31.14` 之前的载荷里根本没有
    /// `priority` / `category` / `number` 三个键，而 `serde(default)` 会把"没带"读成默认值 ⇒
    /// 老对端改一次状态就把这三格抹平（类型回「普通任务」、优先级回「常规」、编号变 0）。
    /// 而 `latest_todo_def` 是**服务端判权的唯一输入**（三条窄道逐字比对类型与优先级）
    /// ⇒ 抹平之后连"谁能改这条任务"都跟着错，且界面上完全看不出来。
    ///
    /// 规矩与前端 `src/utils/todos.ts::carryAbsentTodoFields` 是同一条（两处分头实现 ⇒ 改动同批改两边）。
    #[test]
    fn latest_todo_def_carries_fields_the_newest_payload_never_stated() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::SCHEMA).unwrap();
        let conv = "group:g1";
        let insert = |msg_id: &str, kind: &str, seq: i64, content: &str| {
            conn.execute(
                "INSERT INTO messages (msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status) \
                 VALUES (?1, ?2, 'alice', 'bob', ?3, ?4, 0, ?5, 'sent')",
                rusqlite::params![msg_id, conv, kind, content, seq],
            )
            .unwrap();
        };
        // 创建：新版客户端发的，三格都说了
        insert(
            "m1",
            "todo",
            1,
            r#"{"todo_id":"t1","title":"旧","assignees":["alice"],"status":"todo","creator":"alice",
               "deleted":false,"description":"","images":[],"archived":false,
               "priority":"high","category":"requirement","number":7,"done_at":null,
               "related_on":"2026-11-04"}"#,
        );
        // 老对端的一次改状态：这三个键**不存在**（不是 null，也不是默认值）
        insert(
            "m2",
            "todo_update",
            2,
            r#"{"todo_id":"t1","title":"旧","assignees":["alice","bob"],"status":"done","creator":"alice",
               "deleted":false,"description":"","images":[],"archived":false,"done_at":100}"#,
        );
        let def = super::latest_todo_def(&conn, conv, "t1").expect("取不到这条任务的定义");
        assert_eq!(def.status, "done", "它说了的状态照常生效");
        assert_eq!(
            def.assignees,
            vec!["alice".to_string(), "bob".to_string()],
            "它显式带的键照常覆盖"
        );
        assert_eq!(def.priority, "high", "没带的这一格不许被抹回「常规」");
        assert_eq!(def.category, "requirement", "没带的类型不许被抹回「普通任务」");
        assert_eq!(def.number, 7, "创建那条说过的号是绝对坐标");
        assert_eq!(
            def.related_on.as_deref(),
            Some("2026-11-04"),
            "老对端没带 `related_on` ⇒ 不许把已填的关联时间抹成空"
        );

        // 一份把号写成 0 的更新（老客户端从库里整份重建载荷时就是这个形状）
        insert(
            "m3",
            "todo_update",
            3,
            r#"{"todo_id":"t1","title":"旧","assignees":["alice"],"status":"doing","creator":"alice",
               "deleted":false,"description":"","images":[],"archived":false,"number":0}"#,
        );
        let def2 = super::latest_todo_def(&conn, conv, "t1").unwrap();
        assert_eq!(def2.status, "doing", "最新一份的状态仍然是它说的");
        assert_eq!(def2.number, 7, "更新里的 0 不许把固定编号抹掉");

        // 反向：显式说了新值必须生效 —— 沿用只针对"没说"的那几格
        insert(
            "m4",
            "todo_update",
            4,
            r#"{"todo_id":"t1","title":"旧","assignees":["alice"],"status":"done","creator":"alice",
               "deleted":false,"description":"","images":[],"archived":false,
               "priority":"low","category":"bug"}"#,
        );
        let def3 = super::latest_todo_def(&conn, conv, "t1").unwrap();
        assert_eq!(def3.priority, "low", "说了就覆盖：这条规矩不许把正常改动也挡住");
        assert_eq!(def3.category, "bug");

        // 自定义类型名的沿用：custom 档最新一份没带名字（老对端重建载荷）时，
        // 往更旧的定义里找回最近说过的名字，不能让下一次保存因空名被拒。
        insert(
            "m5",
            "todo",
            5,
            r#"{"todo_id":"t1","title":"旧","assignees":["alice"],"status":"todo","creator":"alice",
               "deleted":false,"description":"","images":[],"archived":false,
               "priority":"low","category":"custom","custom_category":"复盘会","custom_icon":"flag","number":7}"#,
        );
        insert(
            "m6",
            "todo_update",
            6,
            r#"{"todo_id":"t1","title":"旧","assignees":["alice"],"status":"doing","creator":"alice",
               "deleted":false,"description":"","images":[],"archived":false,
               "priority":"low","category":"custom"}"#,
        );
        let def4 = super::latest_todo_def(&conn, conv, "t1").unwrap();
        assert_eq!(def4.category, "custom");
        assert_eq!(
            def4.custom_category, "复盘会",
            "最新一份没带自定义名 ⇒ 沿用最近一份说过的名字"
        );
        assert_eq!(
            def4.custom_icon, "flag",
            "图标是同一条规矩的另一个面：m6 没带 `custom_icon` ⇒ 不许被 serde(default) 抹回默认那枚"
        );
        // 反向：显式说了新图标必须生效（沿用只针对"没说"）
        insert(
            "m7",
            "todo_update",
            7,
            r#"{"todo_id":"t1","title":"旧","assignees":["alice"],"status":"doing","creator":"alice",
               "deleted":false,"description":"","images":[],"archived":false,
               "priority":"low","category":"custom","custom_category":"复盘会","custom_icon":"star"}"#,
        );
        let def5 = super::latest_todo_def(&conn, conv, "t1").unwrap();
        assert_eq!(def5.custom_icon, "star", "说了就覆盖：这条规矩不许把正常换图标也挡住");
        // 显式清空必须生效：`null` 是"说了没有"，不是"没说"（否则用户永远删不掉那一天的日期）
        insert(
            "m8",
            "todo_update",
            8,
            r#"{"todo_id":"t1","title":"旧","assignees":["alice"],"status":"doing","creator":"alice",
               "deleted":false,"description":"","images":[],"archived":false,"related_on":null}"#,
        );
        let def6 = super::latest_todo_def(&conn, conv, "t1").unwrap();
        assert!(def6.related_on.is_none(), "显式 null ⇒ 清空关联时间");
    }

    /// 任务改动的鉴权判据 —— 两档 + 「只动归档位」的放宽档（口径来自用户 2026-09-17、
    /// 2026-09-20 与 2026-09-24）：
    /// · 结构（改标题 / 删除）：创建者 **或** 群主
    /// · 其余（描述 / 图片 / 指派人 / 状态）：创建者 **或** 群主 **或** 当前被指派人
    /// · 归档：任何**群成员**都可以（用户 2026-09-24「群里所有人都可以归档」）
    /// 旧载荷（**没有** `category` 这一格）必须解析成「普通任务」，且重新序列化时要带上它。
    ///
    /// ADR-0026：责任模型五格也必须走“没带=沿用”。
    ///
    /// 这是老客户端兼容的第二道闸（第一道在前端 `carryAbsentTodoFields`）：旧结构体
    /// 没有这些键，它改一次标题就会把它们从载荷里整片抹掉；服务端判权又读这份 def
    /// ⇒ 不沿用会变成“某些人忽然少了几个按钮 / 主负责人消失”。
    #[test]
    fn latest_todo_def_carries_responsibility_fields_and_model() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::SCHEMA).unwrap();
        let conv = "group:g1";
        let insert = |msg_id: &str, kind: &str, seq: i64, content: &str| {
            conn.execute(
                "INSERT INTO messages (msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq, status) \
                 VALUES (?1, ?2, 'alice', 'bob', ?3, ?4, 0, ?5, 'sent')",
                rusqlite::params![msg_id, conv, kind, content, seq],
            )
            .unwrap();
        };
        insert(
            "m1",
            "todo",
            1,
            r#"{"todo_id":"t2","title":"x","assignees":["alice"],"status":"doing","creator":"alice",
               "model":"v2","owner_id":"alice","reviewer_ids":["bob"],"due_at":"2026-12-31",
               "event":{"event_type":"review_requested","note":"","prev_owner_id":"alice",
               "prev_assignees":["alice"],"prev_reviewer_ids":[]},
               "deleted":false,"description":"","images":[],"archived":false}"#,
        );
        // 老客户端的一次编辑：责任模型五格**键不存在**（不是 null）
        insert(
            "m2",
            "todo_update",
            2,
            r#"{"todo_id":"t2","title":"改过的标题","assignees":["alice"],"status":"doing","creator":"alice",
               "deleted":false,"description":"","images":[],"archived":false}"#,
        );
        let def = super::latest_todo_def(&conn, conv, "t2").expect("取不到这条任务的定义");
        assert_eq!(def.owner_id.as_deref(), Some("alice"), "没带 owner ⇒ 沿用");
        assert_eq!(def.reviewer_ids, vec!["bob".to_string()], "没带 reviewer ⇒ 沿用");
        assert_eq!(def.due_at.as_deref(), Some("2026-12-31"), "没带 due ⇒ 沿用");
        assert_eq!(def.model, "v2", "没带 model ⇒ 沿用（旧端重建载荷会丢这格）");
        let ev = def.event.expect("没带 event ⇒ 沿用上一条动作上下文");
        assert_eq!(ev.event_type, "review_requested");

        // 反向：显式 null / 空数组必须真的清空（不是又当“没说”）
        insert(
            "m3",
            "todo_update",
            3,
            r#"{"todo_id":"t2","title":"x","assignees":["alice"],"status":"doing","creator":"alice",
               "owner_id":null,"reviewer_ids":[],"due_at":null,
               "deleted":false,"description":"","images":[],"archived":false}"#,
        );
        let def2 = super::latest_todo_def(&conn, conv, "t2").unwrap();
        assert!(def2.owner_id.is_none(), "显式 null = 明确清空主负责人");
        assert!(def2.reviewer_ids.is_empty(), "显式 [] = 明确清空验收人");
        assert!(def2.due_at.is_none(), "显式 null = 明确清空截止日");
        assert_eq!(def2.model, "v2", "model 仍然沿用（这次没说）");
    }

    /// 反面钉的是缺省形状：若这一格是 `Option`，前端读出来是 undefined ⇒ 界面上那一格空白，
    /// 而对端已经存了一条"有类型"的任务 —— 同一个状态在两端两种形状。
    #[test]
    fn legacy_todo_payload_without_category_still_parses() {
        use crate::protocol::{default_todo_category, todo_category_is_valid, TodoPayload};
        let old = r#"{"todo_id":"t1","title":"旧任务","assignees":["alice"],"status":"todo",
            "creator":"alice","deleted":false,"description":"","images":[],"archived":false,
            "number":3,"priority":"normal","done_at":null}"#;
        let p: TodoPayload = serde_json::from_str(old).expect("旧载荷必须仍能解析");
        assert_eq!(p.category, default_todo_category());
        assert_eq!(p.category, "task", "历史任务读出来是「普通任务」，不是「没类型」");
        assert_eq!(p.number, 3, "顺带钉这行 JSON 真的解析到了那条任务（防夹具本身空转）");
        assert!(todo_category_is_valid("requirement"));
        assert!(!todo_category_is_valid("story"), "未知类型必须判非法（命令层据此拒收）");
        let back = serde_json::to_string(&p).unwrap();
        assert!(
            back.contains("\"category\":\"task\""),
            "重新发出时要带上这一格，不能靠对端猜"
        );
    }

    /// 外加一条自洽检查：无关成员两档都不行（放宽群主权限不该顺带放进第三人）。
    #[test]
    fn todo_update_permission_matrix() {
        use crate::protocol::TodoPayload;
        let def = TodoPayload {
            todo_id: "t".into(),
            title: "x".into(),
            assignees: vec!["alice".into(), "bob".into()],
            status: "todo".into(),
            creator: "alice".into(),
            deleted: false,
            description: String::new(),
            images: vec![],
            archived: false,
            done_at: None,
            number: 0,
            priority: "normal".to_string(),
            category: "task".to_string(),
            custom_category: String::new(),
            // 与 `custom_category` 同一格道理：夹具/测试载荷少一个字段，被测的就是自造路径。
            custom_icon: String::new(),
            related_on: None,
            tags: vec![],
            linked_from: None,
            ..Default::default()
        };
        // 参数顺序：(def, actor, group_creator, group_admins, edits_structure)
        // 档位只有两档（结构 = 改标题/删除；其余 = 描述/图片/指派人/状态/归档），
        // 所以每条断言都是**不同的行为** —— 旧矩阵里那些只换 `edits_assignees` 的行
        // 判的是同一件事（那个入参根本不参与判权，v4.23.1 已删）。
        // 创建者 alice：两档都可以
        assert!(super::may_update_todo(&def, "alice", "owner", &[], false));
        assert!(super::may_update_todo(&def, "alice", "owner", &[], true));
        // 被指派人 bob：能改状态 / 指派人 / 描述；不能改标题 / 删除。
        // 后一条就是"同时改指派人 + 标题"必须被拒的形状（旧实现先判指派人会放行它）。
        assert!(super::may_update_todo(&def, "bob", "owner", &[], false));
        assert!(
            !super::may_update_todo(&def, "bob", "owner", &[], true),
            "被指派人不得改标题 / 删除任务"
        );
        // 群主 owner：两档都可以（用户 2026-09-20「群主不能编辑群任务」）
        assert!(super::may_update_todo(&def, "owner", "owner", &[], false));
        assert!(super::may_update_todo(&def, "owner", "owner", &[], true));
        // 管理员 admin：与群主同权，两档都可以（管理员 feature）
        let admins = vec!["admin".to_string()];
        assert!(super::may_update_todo(&def, "admin", "owner", &admins, false));
        assert!(super::may_update_todo(&def, "admin", "owner", &admins, true));
        // 无关成员 carol：两档都不行（放宽群主权限**没有**顺带放进第三人）
        assert!(!super::may_update_todo(&def, "carol", "owner", &[], false));
        assert!(!super::may_update_todo(&def, "carol", "owner", &[], true));
        assert!(!super::may_update_todo(&def, "carol", "owner", &admins, true));
        // 自洽检查：actor 恰好等于群主时才算群主，别人冒充群主无效
        assert!(super::may_update_todo(&def, "dave", "dave", &[], true));
        assert!(!super::may_update_todo(&def, "carol", "dave", &[], true));
    }

    /// 「成员窄档」：归档 与 还原（用户 2026-09-24 与同日追加
    /// 「归档和被归档的数据还原，任何人都可以操作，其他权限不变」）。
    ///
    /// 判权只有一行（`两档 || (是成员 && (只动归档位 || 只还原))`），值得钉的是
    /// **两条窄档各自的入口**：口子一旦被"顺带改一点别的"挤进来，等于把前两档全部作废。
    /// 所以「改标题 + 归档」「改状态 + 归档」「删除 + 归档」「值没真的翻转」都必须判否；
    /// 还原还必须是**单向**的 `done → todo` —— 反过来就等于让任何成员替别人宣布"干完了"。
    #[test]
    fn todo_member_lanes_are_narrow_and_member_only() {
        use crate::protocol::{TodoImage, TodoPayload};

        /// 一次"改动请求"的 owned 版本（测试夹具）：从库里最新定义抄一份，再覆盖
        /// 调用关心的那一两位。
        ///
        /// 为什么不用闭包产 `TodoEdit`：`TodoEdit` 是**借用**形状，闭包要么统一
        /// 借用 `def.images`（那就永远测不到"图片被动过"），要么同时捕获 `def` 的数组
        /// 与用例自己的数组（两个生命周期，借用检查器不让 —— 第一版就是这么撞墙的）。
        /// owned 夹具 + 一个 `edit(&r)` 借出去，每个用例各持自己的请求，读起来也直白。
        struct Req {
            deleted: bool,
            title: String,
            status: String,
            assignees: Vec<String>,
            description: String,
            images: Vec<TodoImage>,
            archived: Option<bool>,
            priority: String,
            category: String,
            custom_category: String,
            custom_icon: String,
            related_on: String,
            tags: Vec<String>,
            owner_id: Option<String>,
            reviewer_ids: Vec<String>,
            due_at: Option<String>,
        }
        fn req_of(def: &TodoPayload) -> Req {
            Req {
                deleted: def.deleted,
                title: def.title.clone(),
                status: def.status.clone(),
                assignees: def.assignees.clone(),
                description: def.description.clone(),
                images: def.images.clone(),
                archived: None,
                priority: def.priority.clone(),
                category: def.category.clone(),
                custom_category: def.custom_category.clone(),
                custom_icon: def.custom_icon.clone(),
                related_on: def.related_on.clone().unwrap_or_default(),
                tags: def.tags.clone(),
                owner_id: def.owner_id.clone(),
                reviewer_ids: def.reviewer_ids.clone(),
                due_at: def.due_at.clone(),
            }
        }
        fn edit(r: &Req) -> super::TodoEdit<'_> {
            super::TodoEdit {
                deleted: r.deleted,
                title: &r.title,
                status: &r.status,
                assignees: &r.assignees,
                description: &r.description,
                images: &r.images,
                archived: r.archived,
                priority: &r.priority,
                category: &r.category,
                custom_category: &r.custom_category,
                custom_icon: &r.custom_icon,
                related_on: &r.related_on,
                tags: &r.tags,
                owner_id: r.owner_id.as_deref(),
                reviewer_ids: &r.reviewer_ids,
                due_at: r.due_at.as_deref().unwrap_or(""),
            }
        }
        let def = TodoPayload {
            todo_id: "t".into(),
            title: "x".into(),
            assignees: vec!["alice".into()],
            status: "done".into(),
            creator: "alice".into(),
            deleted: false,
            description: "d".into(),
            images: vec![],
            archived: false,
            done_at: Some(1),
            number: 0,
            priority: "normal".to_string(),
            category: "task".to_string(),
            custom_category: String::new(),
            // 与 `custom_category` 同一格道理：夹具/测试载荷少一个字段，被测的就是自造路径。
            custom_icon: String::new(),
            related_on: None,
            tags: vec![],
            linked_from: None,
            ..Default::default()
        };
        // 成员窄档只对"什么别的都没动"的请求成立，所以每个否定用例都从**已满足**的那一位
        // 出发再加一处改动 —— 否则测的是另一个判据，不是"夹带"这一条。
        let archive_req = |def: &TodoPayload| {
            let mut r = req_of(def);
            r.archived = Some(!def.archived);
            r
        };

        // ---- 窄档一：只动归档位 ----
        assert!(
            super::archive_only_change(&def, &edit(&archive_req(&def))),
            "纯归档要放行"
        );
        let archived_def = TodoPayload { archived: true, ..def.clone() };
        assert!(
            super::archive_only_change(&archived_def, &edit(&archive_req(&archived_def))),
            "取消归档走同一条口子（库里 archived=true ⇒ 翻动就是 false）"
        );
        let mut r = archive_req(&def);
        r.title = "改过的标题".into();
        assert!(
            !super::archive_only_change(&def, &edit(&r)),
            "夹带改标题不许走这条口子"
        );
        let mut r = archive_req(&def);
        r.status = "todo".into();
        assert!(
            !super::archive_only_change(&def, &edit(&r)),
            "夹带改状态不许走这条口子（而且归档与还原本来就互斥）"
        );
        let mut r = archive_req(&def);
        r.deleted = true;
        assert!(
            !super::archive_only_change(&def, &edit(&r)),
            "夹带删除不许走这条口子"
        );
        let mut r = archive_req(&def);
        r.images = vec![TodoImage {
            id: "b".into(),
            name: "b".into(),
            size: 2,
            sha256: "b".into(),
            subtype: "image".into(),
        }];
        assert!(
            !super::archive_only_change(&def, &edit(&r)),
            "夹带加图片不许走这条口子"
        );
        let mut r = archive_req(&def);
        r.category = "bug".into();
        assert!(
            !super::archive_only_change(&def, &edit(&r)),
            "夹带改类型不许走归档这条口子（窄档对整个群放行，类型是内容改动）"
        );
        let mut r = archive_req(&def);
        r.priority = "high".into();
        assert!(
            !super::archive_only_change(&def, &edit(&r)),
            "夹带改优先级不许走归档这条口子"
        );
        let mut r = req_of(&def);
        r.archived = Some(false);
        assert!(
            !super::archive_only_change(&def, &edit(&r)),
            "库里本来就没归档 ⇒ 传相同值 = 什么都没改，空请求不进窄档"
        );

        // ---- 窄档四：删除一条**已归档**任务（用户 2026-10-27：全体群成员都能删）----
        // 形状与归档那两档同一条规矩：只有"别的什么都没动"的请求才算这一档；
        // 删的同时夹带任何内容改动都必须落回创建者/群主那一档。
        let now_ms: i64 = 1_700_000_000_000;
        let del_ok = |d: &TodoPayload, e: &super::TodoEdit<'_>| {
            super::delete_archived_change(d, e, now_ms)
        };
        let mut r = req_of(&archived_def);
        r.deleted = true;
        assert!(
            del_ok(&archived_def, &edit(&r)),
            "删除一条已归档任务要走成员窄档"
        );
        // 反例一：任务没归档 ⇒ 删除仍是结构改动（不许放宽到全群）。
        // ⚠️ 夹具必须是"刚完成"的：`def` 的 done_at=1（1970 年）在今天算**自动归档**，
        // 拿它当"未归档"会把这条判据变成在测另一件事。
        let fresh_done = TodoPayload {
            done_at: Some(now_ms - 24 * 60 * 60 * 1000),
            ..def.clone()
        };
        let mut r = req_of(&fresh_done);
        r.deleted = true;
        assert!(
            !del_ok(&fresh_done, &edit(&r)),
            "未归档任务的删除不许走这条口子（那是创建者/群主的结构改动）"
        );
        // 反例二：空请求（没删）不算这一档
        let mut r = req_of(&archived_def);
        r.deleted = false;
        assert!(
            !del_ok(&archived_def, &edit(&r)),
            "没置删除位的请求不是这一档"
        );
        // 反例三～六：删的同时夹带改内容，一律不许放进这条口子
        for (label, mutate) in [
            ("改标题", (|r: &mut Req| r.title = "顺手改的".into()) as fn(&mut Req)),
            ("改状态", |r: &mut Req| r.status = "todo".into()),
            ("改指派人", |r: &mut Req| r.assignees = vec!["bob".into()]),
            ("顺手改归档位", |r: &mut Req| r.archived = Some(false)),
        ] {
            let mut r = req_of(&archived_def);
            r.deleted = true;
            mutate(&mut r);
            assert!(
                !del_ok(&archived_def, &edit(&r)),
                "删除时夹带{label}不许走这条口子"
            );
        }

        // ---- 窄档三：认领一条「需求」= 只把自己加进名单 ----
        let req_def = TodoPayload {
            category: "requirement".into(),
            status: "todo".into(),
            ..def.clone()
        };
        let claim = |def: &TodoPayload, who: &str, extra: &str| {
            let mut r = req_of(def);
            match extra {
                "title" => r.title = "顺手改的标题".into(),
                "other" => r.assignees = vec!["alice".into(), "dave".into()],
                "none" => {}
                _ => r.assignees = vec!["alice".into(), who.into()],
            }
            r
        };
        assert!(
            super::claim_only_change(&req_def, "carol", &edit(&claim(&req_def, "carol", "self"))),
            "成员把自己加进一条未归档需求 = 认领，放行"
        );
        // 这条必须**接进总判权**，否则判据只活在自己的单测里（本仓撞过好几次"点名式判据=半个守卫"）
        assert!(
            super::may_change_todo(
                &req_def,
                "carol",
                "someone_else",
                &[],
                false,
                super::MemberLane {
                    archive_only: false,
                    reopen_only: false,
                    claim_only: true,
                    is_member: true,
                    delete_archived: false,
                    attributes_only: false,
                },
            ),
            "认领档亮起来时，非创建者/非群主的成员必须真的过得去"
        );
        assert!(
            !super::may_change_todo(
                &req_def,
                "carol",
                "someone_else",
                &[],
                false,
                super::MemberLane {
                    archive_only: false,
                    reopen_only: false,
                    claim_only: true,
                    is_member: false,
                    delete_archived: false,
                    attributes_only: false,
                },
            ),
            "不是本群成员 ⇒ 认领档亮着也不许过（认领是群内协作动作）"
        );
        assert!(
            !super::claim_only_change(&def, "carol", &edit(&claim(&def, "carol", "self"))),
            "普通任务不许认领：否则任何人都能把自己塞进别人的任务再宣布它完成"
        );
        let bug_def = TodoPayload { category: "bug".into(), status: "todo".into(), ..def.clone() };
        assert!(
            !super::claim_only_change(&bug_def, "carol", &edit(&claim(&bug_def, "carol", "self"))),
            "缺陷也不许认领（只开需求这一档）"
        );
        assert!(
            !super::claim_only_change(
                &req_def,
                "carol",
                &edit(&claim(&req_def, "carol", "title")),
            ),
            "夹带改标题不许走认领这条口子"
        );
        assert!(
            !super::claim_only_change(&req_def, "carol", &edit(&claim(&req_def, "dave", "other"))),
            "往名单里加**别人**不是认领（那要创建者/群主的权限）"
        );
        assert!(
            !super::claim_only_change(&req_def, "alice", &edit(&claim(&req_def, "alice", "none"))),
            "本来就在名单里 ⇒ 名单没变，不是认领（也不该由这条窄档放行）"
        );
        let mut r = claim(&req_def, "carol", "self");
        r.archived = Some(true);
        assert!(
            !super::claim_only_change(&req_def, "carol", &edit(&r)),
            "夹带归档不许走认领这条口子（那是归档那一档的事）"
        );
        let archived_req = TodoPayload {
            category: "requirement".into(),
            status: "todo".into(),
            archived: true,
            ..def.clone()
        };
        assert!(
            !super::claim_only_change(
                &archived_req,
                "carol",
                &edit(&claim(&archived_req, "carol", "self")),
            ),
            "已归档的需求不许认领（界面上那条按钮也不该出现）"
        );

        // ---- 窄档二：只把「完成」退回「待办」= 还原 ----
        let mut r = req_of(&def);
        r.status = "todo".into();
        assert!(
            super::reopen_only_change(&def, &edit(&r)),
            "纯还原要放行（归档位与 done_at 由 resolve_done_archive 自动清）"
        );
        let mut r = req_of(&def);
        r.status = "todo".into();
        r.priority = "high".into();
        assert!(
            !super::reopen_only_change(&def, &edit(&r)),
            "夹带改优先级不许走还原这条口子（本轮补钉：以前只比了标题/描述/图/指派人）"
        );
        let mut r = req_of(&def);
        r.status = "todo".into();
        r.category = "requirement".into();
        assert!(
            !super::reopen_only_change(&def, &edit(&r)),
            "夹带改类型不许走还原这条口子"
        );
        assert!(
            !super::reopen_only_change(&def, &edit(&req_of(&def))),
            "什么都没改的请求不是还原"
        );
        let r = req_of(&archived_def);
        assert!(
            !super::reopen_only_change(&archived_def, &edit(&r)),
            "库里不是完成态 ⇒ 这不是还原"
        );
        let mut r = req_of(&def);
        r.status = "doing".into();
        assert!(
            !super::reopen_only_change(&def, &edit(&r)),
            "还原只认 done → todo 这一个方向（退回「进行中」也算改状态）"
        );
        let mut r = req_of(&def);
        r.status = "todo".into();
        r.description = "改过的描述".into();
        assert!(
            !super::reopen_only_change(&def, &edit(&r)),
            "夹带改描述不许走还原这条口子"
        );

        // ---- 责任模型三格：任何成员窄档都不许夹带负责人/验收人/截止日 ----
        for (label, mutate) in [
            ("负责人", (|r: &mut Req| r.owner_id = Some("bob".into())) as fn(&mut Req)),
            ("验收人", |r: &mut Req| r.reviewer_ids = vec!["bob".into()]),
            ("截止日", |r: &mut Req| r.due_at = Some("2026-12-31".into())),
        ] {
            let mut r = archive_req(&def);
            mutate(&mut r);
            assert!(
                !super::archive_only_change(&def, &edit(&r)),
                "夹带改{label}不许走归档窄档"
            );
            let mut r = req_of(&def);
            r.status = "todo".into();
            mutate(&mut r);
            assert!(
                !super::reopen_only_change(&def, &edit(&r)),
                "夹带改{label}不许走还原窄档"
            );
            let mut r = claim(&req_def, "carol", "self");
            mutate(&mut r);
            assert!(
                !super::claim_only_change(&req_def, "carol", &edit(&r)),
                "夹带改{label}不许走认领窄档"
            );
            let mut r = req_of(&archived_def);
            r.deleted = true;
            mutate(&mut r);
            assert!(
                !super::delete_archived_change(&archived_def, &edit(&r), now_ms),
                "夹带改{label}不许走已归档删除窄档"
            );
        }

        // ---- 「做不了」与完成同族：可归档、可还原 ----
        let impossible_def = TodoPayload {
            status: "impossible".into(),
            ..def.clone()
        };
        assert!(
            super::archive_only_change(&impossible_def, &edit(&archive_req(&impossible_def))),
            "做不了是终态：成员只动归档位必须放行（归档门由命令层把关）"
        );
        let mut r = req_of(&impossible_def);
        r.status = "todo".into();
        assert!(
            super::reopen_only_change(&impossible_def, &edit(&r)),
            "做不了 → 待办 = 还原，与完成走同一条成员窄档"
        );
        let mut r = req_of(&impossible_def);
        r.status = "doing".into();
        assert!(
            !super::reopen_only_change(&impossible_def, &edit(&r)),
            "做不了 → 进行中 是普通改状态，不是还原"
        );
        // 夹带改自定义类型名不许走归档/还原窄档
        let custom_def = TodoPayload {
            category: "custom".into(),
            custom_category: "复盘会".into(),
            ..def.clone()
        };
        let mut r = archive_req(&custom_def);
        r.custom_category = "别的名字".into();
        assert!(
            !super::archive_only_change(&custom_def, &edit(&r)),
            "夹带改自定义类型名不许走归档窄档"
        );
        let mut r = req_of(&custom_def);
        r.status = "todo".into();
        r.custom_category = "别的名字".into();
        assert!(
            !super::reopen_only_change(&custom_def, &edit(&r)),
            "夹带改自定义类型名不许走还原窄档"
        );
        // 关联时间同样是"内容"：成员不能借归档/还原/认领顺手改日期
        let dated_def = TodoPayload {
            related_on: Some("2026-11-04".into()),
            ..def.clone()
        };
        let mut r = archive_req(&dated_def);
        r.related_on = "2026-11-05".into();
        assert!(
            !super::archive_only_change(&dated_def, &edit(&r)),
            "夹带改关联时间不许走归档窄档"
        );
        let mut r = req_of(&dated_def);
        r.status = "todo".into();
        r.related_on = "2026-11-05".into();
        assert!(
            !super::reopen_only_change(&dated_def, &edit(&r)),
            "夹带改关联时间不许走还原窄档"
        );

        // ---- 判权：窄档只对本群成员生效，且不外溢（归档/还原这两档；认领那一档的
        //      成员判定在上一段自己单测里钉，这里 claim_only 一律给 false 以免混进同一张表）----
        let may = |archive_only: bool, reopen_only: bool, is_member: bool| {
            super::may_change_todo(
                &def,
                "carol",
                "owner",
                &[],
                false,
                super::MemberLane { archive_only, reopen_only, claim_only: false, is_member, delete_archived: false, attributes_only: false },
            )
        };
        assert!(may(true, false, true), "群成员只动归档位 ⇒ 可以");
        assert!(may(false, true, true), "群成员只还原 ⇒ 可以");
        assert!(!may(true, false, false), "不是本群成员 ⇒ 归档也不给");
        assert!(!may(false, true, false), "不是本群成员 ⇒ 还原也不给");
        // 2026-11-19 产品决策：真人任务**全体群成员可编辑**（等同创建者，含状态/描述/指派人/结构）。
        assert!(
            may(false, false, true),
            "真人任务：普通群成员改状态 / 描述 / 指派人可以（全放开等同创建者）"
        );
        assert!(
            super::may_change_todo(
                &def,
                "carol",
                "owner",
                &[],
                true,
                super::MemberLane { archive_only: false, reopen_only: false, claim_only: false, is_member: true, delete_archived: false, attributes_only: false }
            ),
            "真人任务：结构改动（改标题 / 删除）也对全体群成员开放"
        );
        // 但非成员仍一律不给（全放开的前提是 is_member）。
        assert!(
            !may(false, false, false),
            "不是群成员 ⇒ 真人任务也不给改"
        );
        // 机器人发的任务不放开给真人全改（指派人由 LOCKED 校验锁死，普通成员不能碰结构）。
        let bot_def = TodoPayload {
            assignees: vec!["bot:b1".into()],
            ..def.clone()
        };
        assert!(
            !super::may_change_todo(
                &bot_def,
                "carol",
                "owner",
                &[],
                true,
                super::MemberLane { archive_only: false, reopen_only: false, claim_only: false, is_member: true, delete_archived: false, attributes_only: false }
            ),
            "机器人任务：普通成员不能改结构（指派锁定，不随真人任务全放开）"
        );

        // 判权对了但**没接上命令**，这两条窄档就等于没做（而且没有任何测试会红）：
        // `update_group_todo` 必须把两个判据都算进 `MemberLane` 再交给 `may_change_todo`。
        // 只能钉接线（与本仓其余"判据有单测、接线有守卫"的分工一致）—— 误接回
        // `may_update_todo` 不会有编译错误（函数还在、签名也对得上），
        // 表现只是"所有人都归档不了 / 还原不了"。
        // 就地 flatten（`lib.rs` 测试模块里那个 `code_flat` 是它的私有函数，跨不到这里）：
        // 守卫搜的是"调用形状"，而 `cargo fmt` 会把多参调用拆成一行一个 ⇒ 不拆就搜不到。
        let cmd: String = include_str!("group_files.rs")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        // 机器人任务指派锁定（2026-11-19）：更新命令必须在鉴权之外先调用纯判据，
        // 否则真人可以借「全员可编辑」把机器人从指派人里移除 —— 安全约束，必须接线。
        assert!(
            cmd.contains("bot_assignee_locked_violation(&def.assignees,&assignees)"),
            "update_group_todo 必须调用 bot_assignee_locked_violation 锁定机器人任务指派人"
        );
        assert!(
            cmd.contains("GROUP_TODO_BOT_ASSIGNEE_LOCKED"),
            "指派被篡改必须返回 GROUP_TODO_BOT_ASSIGNEE_LOCKED 具名错误"
        );
        assert!(
            cmd.contains("bot_assignee_injection_violation(&def.assignees,&assignees)"),
            "必须挡住给真人任务注入 bot 指派人（否则成员可收缩他人编辑权）"
        );
        let at = cmd
            .find("if!may_change_todo(")
            .expect("鉴权调用点找不到（被改写了？守卫要同步）");
        // 窗口取到闭合的 `){` 为止，**不数固定字节**：数长度会随 fmt 漂移。
        let win_end = cmd[at..]
            .find("){")
            .map(|k| at + k + 2)
            .expect("找不到鉴权 if 的闭合");
        assert!(
            cmd[at..win_end].contains("lane,"),
            "总判权必须收到 MemberLane，否则两条窄档都不生效"
        );
        let lane_at = cmd
            .find("letlane=MemberLane{")
            .expect("MemberLane 构造点找不到");
        // 同样按"闭合标记"切，不数固定字节数：flatten 之后的串里全是中文注释，
        // 按字节切法会切进多字节字符中间直接 panic（这条实测踩过一次）。
        let lane_end = cmd[lane_at..]
            .find("};")
            .map(|k| lane_at + k + 2)
            .expect("找不到 MemberLane 字面量的闭合");
        let lane_win = &cmd[lane_at..lane_end];
        for shape in [
            "archive_only:archive_only_change(&def,&edit)",
            "reopen_only:reopen_only_change(&def,&edit)",
            "is_member:members.iter().any(|m|m==&s.device_id)",
        ] {
            assert!(lane_win.contains(shape), "窄档构造里缺 {shape}");
        }
        assert!(
            !cmd.contains("if!may_update_todo("),
            "命令层不得再直接调两档判据 —— 那样两条窄档会被绕开"
        );
    }

    /// 完成 / 归档字段的权威推导（用户 2026-09-17：「完成以后手动归档」）。
    ///
    /// 为什么必须钉死：这两条都**只体现在行为里**，看代码很容易漏 ——
    /// ① 完成不再自动归档（否则用户刚点完成，任务就从列表里消失了）；
    /// ② 重复保存不改 `done_at`（否则改个标题就把 7 天自动归档的计时重置了）。
    #[test]
    fn todo_done_and_archive_are_resolved_server_side() {
        let now = 1_800_000_000_000;
        // 首次完成：不归档（要手动），记完成时间
        assert_eq!(
            super::resolve_done_archive(true, None, false, None, now),
            (false, Some(now))
        );
        // 完成态重复保存（改标题/描述）：沿用原完成时间，不重置计时；归档状态不动
        assert_eq!(
            super::resolve_done_archive(true, None, false, Some(now - 1234), now),
            (false, Some(now - 1234)),
            "重复保存不得把 7 天计时重置"
        );
        // 手动归档：显式请求才归档
        assert_eq!(
            super::resolve_done_archive(true, Some(true), false, Some(now - 1234), now),
            (true, Some(now - 1234))
        );
        // 取消归档（已归档的完成任务被取消）
        assert_eq!(
            super::resolve_done_archive(true, Some(false), true, Some(now - 1234), now),
            (false, Some(now - 1234))
        );
        // 非完成态（进行中 / 重新打开）：一律取消归档 + 清空完成时间
        assert_eq!(
            super::resolve_done_archive(false, None, true, Some(now - 1234), now),
            (false, None)
        );
        assert_eq!(
            super::resolve_done_archive(false, Some(true), true, Some(now - 1234), now),
            (false, None),
            "非完成态不得被归档（否则进行中的任务会从活动列表消失）"
        );
        // 「做不了」与完成同属终态：首次进入记 done_at、可手动归档
        assert_eq!(
            super::resolve_done_archive(true, Some(true), false, None, now),
            (true, Some(now)),
            "做不了首次标记：可手动归档并记终态时间"
        );
    }

    /// 状态表与校验（五态：待办 / 进行中 / 延期 / 做不了 / 完成）。
    #[test]
    fn todo_status_table_has_five_and_impossible_is_terminal() {
        use crate::protocol::{TODO_STATUSES, todo_status_is_terminal, todo_status_is_valid};
        assert_eq!(
            TODO_STATUSES,
            ["todo", "doing", "overdue", "impossible", "done"]
        );
        assert!(todo_status_is_valid("impossible"));
        assert!(todo_status_is_terminal("done"));
        assert!(todo_status_is_terminal("impossible"));
        assert!(!todo_status_is_terminal("doing"));
        assert!(!todo_status_is_terminal("nope"));
    }

    /// 自定义类型：custom 档必须带名字，名字受限长；非 custom 档一律清空。
    #[test]
    fn custom_category_is_normalized() {
        assert_eq!(
            super::normalize_custom_category("custom", Some("复盘会")).unwrap(),
            "复盘会"
        );
        assert_eq!(
            super::normalize_custom_category("custom", Some("  带空白  ")).unwrap(),
            "带空白"
        );
        assert!(super::normalize_custom_category("custom", Some("   ")).is_err(), "空名必须拒");
        assert!(super::normalize_custom_category("custom", None).is_err());
        let long = "很".repeat(crate::protocol::TODO_CUSTOM_CATEGORY_MAX_LEN + 1);
        assert!(super::normalize_custom_category("custom", Some(&long)).is_err(), "超长必须拒");
        // 非 custom 档：无论传什么都清空，不报错（服务端单一真相）
        assert_eq!(super::normalize_custom_category("task", Some("残留")).unwrap(), "");
        assert_eq!(super::normalize_custom_category("bug", None).unwrap(), "");
    }

    /// 自定义类型的**图标**（用户 2026-10-14：名字之外还要能挑图标）。与上面那条同一组立场，
    /// 三条各钉一个容易写反的方向：① 白名单外拒收（不静默回落成默认，那会把"界面给了后端不认的值"
    /// 藏成一条悄悄换了图标的任务）；② 没给/给空 ⇒ 落成默认那枚（界面要有确定的形状）；
    /// ③ 非 custom 档 ⇒ 清空，**不**落成默认（否则普通任务会挂着一枚自定义图标 = 半态）。
    #[test]
    fn custom_icon_is_normalized() {
        for key in crate::protocol::TODO_CUSTOM_ICONS {
            assert_eq!(
                super::normalize_custom_icon("custom", Some(key)).unwrap(),
                key,
                "白名单内的键必须原样收下：{key}"
            );
        }
        assert_eq!(
            super::normalize_custom_icon("custom", None).unwrap(),
            crate::protocol::TODO_CUSTOM_ICON_DEFAULT,
            "没说 ⇒ 默认那枚，不是空串"
        );
        assert_eq!(
            super::normalize_custom_icon("custom", Some("   ")).unwrap(),
            crate::protocol::TODO_CUSTOM_ICON_DEFAULT,
            "空白与没说同义"
        );
        assert!(
            super::normalize_custom_icon("custom", Some("not_a_real_icon_key")).is_err(),
            "白名单外的值必须拒，不静默回落"
        );
        assert_eq!(
            super::normalize_custom_icon("task", Some("star")).unwrap(),
            "",
            "非 custom 档清空（不留\"普通任务挂自定义图标\"的半态）"
        );
        assert_eq!(
            super::normalize_custom_icon("bug", None).unwrap(),
            "",
            "非 custom 档也不落成默认"
        );
    }
}

/// 优先级那三档的表与缺省（协议层唯一的家）。
#[cfg(test)]
mod todo_priority_tests {
    use crate::protocol::{TODO_PRIORITIES, default_todo_priority, todo_priority_is_valid};

    #[test]
    fn priority_defaults_to_medium() {
        assert_eq!(default_todo_priority(), "normal");
        assert!(TODO_PRIORITIES.contains(&"normal"));
        assert_eq!(TODO_PRIORITIES.len(), 3);
    }

    #[test]
    fn unknown_priority_is_rejected() {
        assert!(todo_priority_is_valid("high") && todo_priority_is_valid("low"));
        assert!(!todo_priority_is_valid("urgent"));
        assert!(!todo_priority_is_valid(""));
    }

    /// 旧载荷没有 `priority` ⇒ 解析成"常规"，而不是解析失败（这条红了就说明
    /// 新字段把历史任务的读取弄坏了）。
    #[test]
    fn legacy_payload_without_priority_reads_medium() {
        let p: crate::protocol::TodoPayload =
            serde_json::from_str(r#"{"todo_id":"t","title":"x"}"#).unwrap();
        assert_eq!(p.priority, "normal");
    }
}

/// 单张群任务图片的体积闸（用户 2026-09-29：「单张图片的大小可以做一个限制，比如 10MB 以内」）。
///
/// 判据放在**纯函数内核**上：两道命令（`todo_image_meta` / `save_todo_image_bytes`）都吃
/// `AppState`，测试里没有构造路径（同一个理由见 `MAX_OUTGOING_IMAGE_BYTES` 那批用例）。
#[cfg(test)]
mod todo_image_size_tests {
    use super::{MAX_TODO_IMAGE_BYTES, TODO_IMAGE_LIMIT_MB, todo_image_size_guard};

    /// 边界：恰好等于上限**放行**（"10MB 以内"含 10MB），超一字节拒。
    ///
    /// 这一对是这条闸的全部意义 —— 只测"很大的一张要拒"挡不住把不等号写严一档
    /// （`>` 改成 `>=` 时只有这一格会红）。
    #[test]
    fn limit_is_inclusive_and_one_byte_over_is_rejected() {
        let exact = MAX_TODO_IMAGE_BYTES as u64;
        assert!(
            todo_image_size_guard(exact).is_ok(),
            "{exact} 正好是上限，判成超限等于把文案里的「以内」读成「不满」"
        );
        assert!(todo_image_size_guard(exact + 1).is_err());
        assert!(todo_image_size_guard(0).is_ok(), "空长度不该在这里判（另有「图片数据为空」）");
    }

    /// 拒收的文案必须说得出**那个数**：只说"图片过大"用户不知道该压到多少。
    #[test]
    fn rejection_names_the_limit() {
        let err = todo_image_size_guard(MAX_TODO_IMAGE_BYTES as u64 + 1).unwrap_err();
        assert!(
            err.contains(&TODO_IMAGE_LIMIT_MB.to_string()),
            "错误文案没带 MB 上限：{err}"
        );
    }

    /// 机器人任务的指派人锁定（2026-11-19）：bot: 标识不可增删/替换。
    #[test]
    fn bot_assignee_is_locked_against_tampering() {
        let orig = vec!["bot:b1".to_string()];
        // 原样保留 ⇒ 不算违规
        assert!(!super::bot_assignee_locked_violation(&orig, &["bot:b1".into()]));
        // 换成真人 / 加人 / 移除 ⇒ 都算违规
        assert!(super::bot_assignee_locked_violation(&orig, &["alice".into()]));
        assert!(super::bot_assignee_locked_violation(&orig, &["bot:b1".into(), "alice".into()]));
        assert!(super::bot_assignee_locked_violation(&orig, &[]));
        // 真人任务不受此锁（全员可编辑）
        let human = vec!["alice".to_string()];
        assert!(!super::bot_assignee_locked_violation(&human, &["bob".into()]));
        assert!(!super::bot_assignee_locked_violation(&human, &[]));
    }

    /// 真人任务不许注入 bot 指派人（2026-11-19 review：否则成员可收缩他人编辑权）。
    #[test]
    fn bot_assignee_cannot_be_injected_into_human_todo() {
        let human = vec!["alice".to_string()];
        // 真人任务新增 bot ⇒ 违规；只改真人 ⇒ 合法
        assert!(super::bot_assignee_injection_violation(&human, &["alice".into(), "bot:b1".into()]));
        assert!(!super::bot_assignee_injection_violation(&human, &["bob".into()]));
        assert!(!super::bot_assignee_injection_violation(&human, &human));
        // 机器人任务本身（old 已含 bot）不归这条管，归 LOCKED 那条
        let bot = vec!["bot:b1".to_string()];
        assert!(!super::bot_assignee_injection_violation(&bot, &["bot:b1".into(), "alice".into()]));
    }

}

/// ADR-0026 §5：动作矩阵。每条动作只在自己该在的阶段、由该在的人执行。
///
/// 为什么单独一组：通知收发、待办分组、按钮门控全都读这个“阶段 + 角色”判据；
/// 它一旦放宽，症状是“谁都能替别人通过验收”这种**界面看不出来**的越权。
#[cfg(test)]
mod todo_action_matrix_tests {
    use super::{apply_todo_action, assign_outcome_is_noop, TodoActionOutcome};
    use crate::protocol::{TodoEventCtx, TodoPayload, TODO_MODEL_V2};

    fn base(owner: Option<&str>, reviewers: &[&str], event: Option<&str>) -> TodoPayload {
        TodoPayload {
            todo_id: "t".into(),
            title: "x".into(),
            assignees: vec!["bob".into()],
            status: "doing".into(),
            creator: "alice".into(),
            model: TODO_MODEL_V2.into(),
            owner_id: owner.map(str::to_string),
            reviewer_ids: reviewers.iter().map(|r| r.to_string()).collect(),
            event: event.map(|e| TodoEventCtx {
                event_type: e.to_string(),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn run(
        def: &TodoPayload,
        action: &str,
        actor: &str,
        member: bool,
        creator: bool,
        admin: bool,
        note: &str,
    ) -> Result<TodoActionOutcome, String> {
        apply_todo_action(
            def, action, actor, member, creator, admin, note, None, vec![], None,
        )
    }

    #[test]
    fn assign_noop_is_detected_for_idempotent_save() {
        let def = base(Some("bob"), &["carol"], None);
        let same = apply_todo_action(
            &def,
            "assign",
            "alice",
            true,
            true,
            false,
            "",
            Some("bob".into()),
            vec!["carol".into()],
            def.due_at.clone(),
        )
        .unwrap();
        assert!(assign_outcome_is_noop(&def, &same, false), "完全相同字段的 assign 必须视为空改动");
        assert!(!assign_outcome_is_noop(&def, &same, true), "仅协作人变化仍应产生 assigned 事件");
        let changed = apply_todo_action(
            &def,
            "assign",
            "alice",
            true,
            true,
            false,
            "",
            Some("dave".into()),
            vec!["carol".into()],
            def.due_at.clone(),
        )
        .unwrap();
        assert!(!assign_outcome_is_noop(&def, &changed, false), "负责人变化不是空改动");
    }

    #[test]
    fn take_is_only_for_unclaimed_and_assigns_actor() {
        let unclaimed = base(None, &[], None);
        let out = run(&unclaimed, "take", "bob", true, false, false, "").unwrap();
        assert_eq!(out.owner_id.as_deref(), Some("bob"));
        assert_eq!(out.event_type, "taken");
        assert_eq!(out.status, "doing");
        assert!(run(&base(Some("bob"), &[], None), "take", "carol", true, false, false, "").is_err());
    }

    #[test]
    fn approve_and_reject_need_a_review_stage_and_a_reviewer() {
        let review = base(Some("bob"), &["carol"], Some("review_requested"));
        let ok = run(&review, "approve", "carol", true, false, false, "").unwrap();
        assert_eq!(ok.status, "done");
        assert_eq!(ok.event_type, "review_approved");
        assert!(
            run(&review, "approve", "dave", true, false, false, "").is_err(),
            "非验收人不能通过"
        );
        assert!(
            run(&base(Some("bob"), &["carol"], None), "approve", "carol", true, false, false, "").is_err(),
            "没提交验收时不能通过"
        );
        assert!(
            run(&review, "reject", "carol", true, false, false, "").is_err(),
            "退回必须写原因"
        );
        let rej = run(&review, "reject", "carol", true, false, false, "还差一页").unwrap();
        assert_eq!(rej.status, "doing");
        assert_eq!(rej.event_type, "review_rejected");
    }

    #[test]
    fn complete_cannot_bypass_required_review() {
        let with_reviewer = base(Some("bob"), &["carol"], None);
        assert!(run(&with_reviewer, "complete", "bob", true, false, false, "").is_err());
        let blocked = TodoPayload {
            event: Some(TodoEventCtx {
                event_type: "blocked".into(),
                ..Default::default()
            }),
            ..base(Some("bob"), &[], None)
        };
        assert!(
            run(&blocked, "complete", "bob", true, false, false, "").is_err(),
            "待决策不能直接完成：否则绕过发起人的 decide"
        );
        let no_reviewer = base(Some("bob"), &[], None);
        assert_eq!(
            run(&no_reviewer, "complete", "bob", true, false, false, "").unwrap().status,
            "done"
        );
    }

    #[test]
    fn assign_in_active_stages_preserves_or_transitions_stage_on_purpose() {
        let review = base(Some("bob"), &["carol"], Some("review_requested"));
        // 只换负责人：保留 review_requested（阶段不动、不重放通知）。
        let owner_only = apply_todo_action(
            &review,
            "assign",
            "alice",
            true,
            true,
            false,
            "",
            Some("dave".into()),
            vec!["carol".into()],
            None,
        )
        .unwrap();
        assert!(owner_only.preserve_event, "只换负责人不能清掉待验收阶段");
        assert_eq!(owner_only.owner_id.as_deref(), Some("dave"));

        // 换验收人（非空）：仍待验收，生成新的 review_requested 让新验收人收到通知。
        let reviewer_only = apply_todo_action(
            &review,
            "assign",
            "alice",
            true,
            true,
            false,
            "",
            Some("bob".into()),
            vec!["dave".into()],
            None,
        )
        .unwrap();
        assert_eq!(reviewer_only.event_type, "review_requested");
        assert!(!reviewer_only.preserve_event);

        // 清空验收人：退出待验收，按普通改派事件落库。
        let cleared = apply_todo_action(
            &review,
            "assign",
            "alice",
            true,
            true,
            false,
            "",
            Some("bob".into()),
            vec![],
            None,
        )
        .unwrap();
        assert!(!cleared.preserve_event);
        assert_eq!(cleared.event_type, "assigned");

        // 待验收期间改截止日会把阶段事件换成 due_changed ⇒ 拒绝。
        assert!(
            apply_todo_action(
                &review,
                "assign",
                "alice",
                true,
                true,
                false,
                "",
                Some("bob".into()),
                vec!["carol".into()],
                Some("2026-12-31".into()),
            )
            .is_err(),
            "待验收阶段不能靠 assign 改期把阶段清掉"
        );
        assert!(
            apply_todo_action(
                &review,
                "change_due",
                "bob",
                true,
                false,
                false,
                "推迟",
                None,
                vec![],
                Some("2026-12-31".into()),
            )
            .is_err(),
            "待验收阶段不能直接 change_due"
        );

        // Blocked 只换负责人：保留 blocked 事件。
        let blocked = base(Some("bob"), &[], Some("blocked"));
        let reassigned = apply_todo_action(
            &blocked,
            "assign",
            "alice",
            true,
            true,
            false,
            "",
            Some("dave".into()),
            vec![],
            None,
        )
        .unwrap();
        assert!(reassigned.preserve_event);
        assert_eq!(reassigned.owner_id.as_deref(), Some("dave"));
    }

    #[test]
    fn change_due_can_clear_and_decide_clearing_owner_normalizes_status() {
        let with_due = TodoPayload {
            due_at: Some("2026-12-31".into()),
            ..base(Some("bob"), &[], None)
        };
        let cleared = apply_todo_action(
            &with_due,
            "change_due",
            "bob",
            true,
            false,
            false,
            "不再需要截止日",
            None,
            vec![],
            None,
        )
        .unwrap();
        assert_eq!(cleared.due_at, None, "普通任务也应能清空截止日");
        assert_eq!(cleared.event_type, "due_changed");

        let blocked = base(Some("bob"), &[], Some("blocked"));
        let chosen = apply_todo_action(
            &blocked,
            "decide",
            "alice",
            true,
            true,
            false,
            "先不指定负责人",
            None,
            vec![],
            None,
        )
        .unwrap();
        assert_eq!(chosen.owner_id, None);
        assert_eq!(chosen.status, "todo", "无主负责人时 status 必须回到 todo，不能留 doing");
    }

    #[test]
    fn blocked_decide_close_and_reopen_follow_the_transition_table() {
        let doing = base(Some("bob"), &[], None);
        assert!(
            run(&doing, "block", "carol", true, false, false, "").is_err(),
            "非执行人不能报告阻塞"
        );
        let blocked = run(&doing, "block", "bob", true, false, false, "等接口").unwrap();
        assert_eq!(blocked.event_type, "blocked");
        let def_blocked = base(Some("bob"), &[], Some("blocked"));
        assert!(
            run(&def_blocked, "decide", "bob", true, false, false, "").is_err(),
            "决策责任是发起人（主负责人只抄送）"
        );
        let decided = run(&def_blocked, "decide", "alice", true, true, false, "").unwrap();
        assert_eq!(decided.event_type, "decided");
        // 处理决定可以同时改派负责人、清空截止日期并附带说明（详情弹框的三个可选项）。
        let with_due = TodoPayload {
            due_at: Some("2026-12-31".into()),
            ..def_blocked.clone()
        };
        let reassigned = apply_todo_action(
            &with_due,
            "decide",
            "alice",
            true,
            true,
            false,
            "改由 carol 跟进，时间另定",
            Some("carol".into()),
            vec![],
            None,
        )
        .unwrap();
        assert_eq!(reassigned.owner_id.as_deref(), Some("carol"));
        assert_eq!(reassigned.due_at, None, "决定框里清空截止日必须真的落库");
        assert_eq!(reassigned.note, "改由 carol 跟进，时间另定");
        assert_eq!(reassigned.event_type, "decided");
        assert!(
            run(&doing, "close", "alice", true, true, false, "").is_err(),
            "关闭必须写原因"
        );
        assert_eq!(
            run(&doing, "close", "alice", true, true, false, "不做了").unwrap().status,
            "impossible"
        );
        let done = TodoPayload {
            status: "done".into(),
            ..base(Some("bob"), &[], None)
        };
        let reopened = run(&done, "reopen", "dave", true, false, false, "").unwrap();
        assert_eq!(reopened.status, "doing");
        assert_eq!(reopened.archived, Some(false));
    }

    #[test]
    fn legacy_task_rejects_every_action() {
        let legacy = TodoPayload {
            model: String::new(),
            ..base(None, &[], None)
        };
        assert!(run(&legacy, "take", "bob", true, false, false, "").is_err());
    }

    /// 旧端把 v2 任务写成 `overdue`：阶段仍按责任模型派生（不能被降级成 legacy 锁死动作）。
    #[test]
    fn v2_task_with_legacy_overdue_status_still_uses_responsibility_stage() {
        let overdue_v2 = TodoPayload {
            status: "overdue".into(),
            ..base(Some("bob"), &[], None)
        };
        assert!(
            run(&overdue_v2, "take", "carol", true, false, false, "").is_err(),
            "有主负责人 ⇒ 不是待接手"
        );
        let out = run(&overdue_v2, "complete", "bob", true, false, false, "").unwrap();
        assert_eq!(out.status, "done", "v2 任务仍可按责任模型完成");
        let overdue_legacy = TodoPayload {
            status: "overdue".into(),
            model: String::new(),
            ..base(Some("bob"), &[], None)
        };
        assert!(
            run(&overdue_legacy, "take", "carol", true, false, false, "").is_err(),
            "旧版任务不进入责任模型"
        );
    }

    /// 新建任务的负责人过渡默认：没指定 ⇒ 第一个指派人；明确空串 ⇒ 故意无主；机器人 ⇒ 不参与。
    #[test]
    fn created_task_defaults_owner_to_first_assignee() {
        let assignees = vec!["bob".to_string(), "carol".to_string()];
        assert_eq!(
            super::resolve_created_todo_owner(&assignees, None, false, false).as_deref(),
            Some("bob"),
            "升级后 UI 还没提供负责人选择：默认第一个指派人，避免每条新任务都进全群待接手"
        );
        assert!(
            super::resolve_created_todo_owner(&assignees, None, true, false).is_none(),
            "明确传空串 = 故意不设负责人（真正进入待接手）"
        );
        assert!(
            super::resolve_created_todo_owner(&assignees, None, false, true).is_none(),
            "机器人任务不进入人工责任模型"
        );
        assert_eq!(
            super::resolve_created_todo_owner(&assignees, Some("carol".into()), false, false)
                .as_deref(),
            Some("carol"),
            "显式指定的负责人优先"
        );
    }
}

/// B4 保存/事件链路级回归：走真实 DB 折叠 + 事件解析 + 载荷序列化落库，
/// 证明第一次改派生成新 action_id，重复同样 assign 生成的载荷 event.action_id 为空
/// （前端通知门只在 actionId 非空时通知），不会产生新动作事件或任务通知。
#[cfg(test)]
mod b4_save_chain_tests {
    use super::{
        apply_todo_action, assign_outcome_is_noop, latest_todo_def, resolve_todo_update_event,
    };
    use crate::db::SCHEMA;
    use crate::protocol::{TodoEventCtx, TodoPayload, TODO_MODEL_V2};
    use rusqlite::{params, Connection};

    fn mem() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(SCHEMA).unwrap();
        conn
    }

    fn put_todo(conn: &Connection, msg_id: &str, seq: i64, kind: &str, p: &TodoPayload) {
        conn.execute(
            "INSERT INTO messages(msg_id, conv_id, sender_id, receiver_id, kind, content, ts, seq)
             VALUES (?1, 'group:g1', 'alice', 'g1', ?2, ?3, ?4, ?4)",
            params![msg_id, kind, serde_json::to_string(p).unwrap(), seq],
        )
        .unwrap();
    }

    fn base() -> TodoPayload {
        TodoPayload {
            todo_id: "t".into(),
            title: "保存链路任务".into(),
            assignees: vec!["bob".into()],
            status: "doing".into(),
            creator: "alice".into(),
            model: TODO_MODEL_V2.into(),
            owner_id: Some("bob".into()),
            reviewer_ids: vec!["carol".into()],
            event: Some(TodoEventCtx {
                action_id: "old-action".into(),
                event_type: "taken".into(),
                note: "".into(),
                prev_owner_id: None,
                prev_assignees: vec!["bob".into()],
                prev_reviewer_ids: vec![],
            }),
            ..Default::default()
        }
    }

    #[test]
    fn repeated_assign_save_chain_keeps_old_event_and_clears_action_id() {
        let conn = mem();
        let initial = base();
        put_todo(&conn, "m-create", 1, "todo", &initial);
        let def1 = latest_todo_def(&conn, "group:g1", "t").expect("折叠出创建定义");

        // 第一次：负责人 bob → dave（真实改派）⇒ 新事件、新 action_id、落库后折叠可读
        let out1 = apply_todo_action(
            &def1,
            "assign",
            "alice",
            true,
            true,
            false,
            "",
            Some("dave".into()),
            vec!["carol".into()],
            def1.due_at.clone(),
        )
        .expect("改派应通过");
        assert!(!assign_outcome_is_noop(&def1, &out1, false), "改派不是空改动");
        let ev1 = resolve_todo_update_event(&def1, true, Some(&out1), false, false)
            .expect("新改派应生成事件");
        assert!(!ev1.action_id.is_empty(), "首次改派必须生成新 action_id");
        assert_eq!(ev1.event_type, "reassigned");
        let mut p1 = def1.clone();
        p1.owner_id = out1.owner_id.clone();
        p1.reviewer_ids = out1.reviewer_ids.clone();
        p1.due_at = out1.due_at.clone();
        p1.status = out1.status.clone();
        p1.event = Some(ev1.clone());
        put_todo(&conn, "m-assign-1", 2, "todo_update", &p1);
        let def2 = latest_todo_def(&conn, "group:g1", "t").expect("折叠出第一次改派");
        assert_eq!(def2.owner_id.as_deref(), Some("dave"));
        assert_eq!(
            def2.event.as_ref().map(|e| e.action_id.as_str()),
            Some(ev1.action_id.as_str()),
            "第一次改派事件已随消息落库并折叠回来"
        );

        // 第二次：完全相同 assign（重复保存）⇒ 空改动；事件沿用第一次，但 action_id 清空
        let out2 = apply_todo_action(
            &def2,
            "assign",
            "alice",
            true,
            true,
            false,
            "",
            Some("dave".into()),
            vec!["carol".into()],
            def2.due_at.clone(),
        )
        .expect("重复保存仍应成功（幂等）");
        assert!(assign_outcome_is_noop(&def2, &out2, false), "重复 assign 判定为空改动");
        let ev2 = resolve_todo_update_event(&def2, true, Some(&out2), true, false)
            .expect("空改动沿用旧事件");
        assert!(
            ev2.action_id.is_empty(),
            "重复 assign 必须清空 action_id（前端据此不生成新通知）"
        );
        assert_eq!(ev2.event_type, "reassigned", "事件类型保留第一次的阶段语义");
        assert_eq!(ev2.prev_owner_id, ev1.prev_owner_id);
        assert_eq!(ev2.note, ev1.note);
        let mut p2 = def2.clone();
        p2.owner_id = out2.owner_id;
        p2.reviewer_ids = out2.reviewer_ids;
        p2.due_at = out2.due_at;
        p2.status = out2.status;
        p2.event = Some(ev2);
        let json2 = serde_json::to_value(&p2).unwrap();
        assert_eq!(
            json2.get("event").and_then(|e| e.get("action_id")).and_then(|v| v.as_str()),
            Some(""),
            "序列化后的载荷 event.action_id 必须为空字符串"
        );
        put_todo(&conn, "m-assign-2", 3, "todo_update", &p2);
        let def3 = latest_todo_def(&conn, "group:g1", "t").expect("折叠出重复保存");
        assert_eq!(
            def3.event.as_ref().map(|e| e.action_id.as_str()),
            Some(""),
            "重复保存落库后的最新定义也没有新 action_id"
        );
        assert_eq!(def3.event.as_ref().map(|e| e.event_type.as_str()), Some("reassigned"));
    }
}
