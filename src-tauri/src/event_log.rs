//! 启动时把**系统级**的"上一轮异常窗口"证据收进一份有界文件。
//!
//! 为什么放在**下一次启动**而不是崩溃当下：2026-12-04 13:19 的 `dwm.exe` 崩溃与
//! 13:45 的多进程崩溃簇都只存在于系统日志里；进程被外部终止/系统资源崩塌时，
//! 进程内代码根本跑不到，只有下一次启动还能读。只在上次异常时查一次，正常退出不查。
//!
//! 两个平台各有一条**互补**的路（都是只读、都不需要新增权限）：
//! - Windows：事件日志（`wevtutil` 那套 Win32 API），查 Application / System /
//!   Display-Operational 三个通道。
//! - macOS：`~/Library/Logs/DiagnosticReports/*.ips`（系统崩溃报告）。**不走 `log show`**：
//!   那条路要起子进程 + 统一的隐私授权弹窗，而 `.ips` 就是普通文件 —— 只读、无需授权。
//!   这也正是 macOS 上"上次是不是被系统杀掉/崩在哪个库"唯一能留下的东西。
//!
//! 约束（两平台共同）：
//! - 只读，不写系统日志。
//! - 单文件、每次重写、硬上限 64 KiB；不轮转、不追加，避免越跑越大。
//! - 采集失败写 `unavailable`，绝不把"查不到"当成"没有事件"。
//! - 只留时间/类型/信号/故障模块等检索字段，不搬整段消息，减少隐私面。

use crate::logging::{Logger, PreviousRunReport};

/// 事件文件硬上限。每通道最多 40 条（总上限 120），正常不会接近；这里防的是异常
/// 窗口里事件簇极密（例如 13:45 那种多进程同时崩）把文件撑大。
/// macOS 崩溃报告快照共用这个上限（两份证据分别是 `-events.log` 与 `-crashreports.log`）。
#[cfg(any(target_os = "windows", target_os = "macos"))]
const MAX_EVENT_FILE_BYTES: usize = 64 * 1024;
/// 每个通道最多取多少条。事件日志按反向（新→旧）查，取最近的就够定位。
#[cfg(target_os = "windows")]
const MAX_EVENTS_PER_CHANNEL: usize = 40;
/// 回看窗口的**下限**。上一轮可能只活了十几秒：若 `last_seen - 60s` 比这还窄，
/// 就扩到 10 分钟，避免"异常窗口"被切掉大半。注意这只是下限，不是"默认 24 小时"。
#[cfg(target_os = "windows")]
const MIN_LOOKBACK_MS: i64 = 10 * 60 * 1000;
/// macOS 崩溃报告最多收多少份：异常窗口里的报告通常 1~3 份，8 份足够覆盖连锁崩溃。
#[cfg(target_os = "macos")]
const MAX_CRASH_REPORTS: usize = 8;
/// 每份 `.ips` 只扫前 256 KiB 找信号/终止原因：报告主体是线程栈（可达数 MB），
/// 而我们要的四五个检索字段都在前半段。上限把"读崩溃报告"钉成有界操作。
#[cfg(target_os = "macos")]
const MAX_REPORT_SCAN_BYTES: u64 = 256 * 1024;

/// 上次异常才采；正常退出/无历史直接跳过（保留上一份异常快照，不覆盖成空文件）。
pub fn capture_previous_run(logger: &Logger) {
    let report = logger.previous_run_report();
    // `%TEMP%` 兜底文件不在 logs/ 下 ⇒ 过去诊断包与判定都看不见它。先让它至少在运行日志里
    // 留一行（`code=CRASH_FALLBACK_USED path=…`），再按常规判断是否采事件日志。
    logger.note_fallback_crash_use(&report);
    if !is_abnormal(&report) {
        logger.info("boot", "code=BOOT_EVENTLOG skip=clean");
        return;
    }

    #[cfg(target_os = "windows")]
    {
        let now = crate::logging::now_ms();
        let end_ms = now + 5_000;
        // 反向查询只需要扫"死前那一小段"：优先用上一轮**最后一条原生行**的时刻做锚点，
        // 没有才退到上一轮启动时刻 `at`（可能已是几小时前）。两种锚点都套一个
        // 「至少回看 10 分钟」的下限，避免上一轮只活了十几秒时窗口被切得太窄。
        let (mut anchor, mut start_ms) = initial_window(&report, now);
        let mut scan = scan_channels(start_ms, end_ms);
        // 首轮一条都没渲染出来、也没有渲染失败 ⇒ 很可能 `last_seen_at` 不可靠（上一轮
        // 在写出最后一行之前就被硬杀）。用上一轮启动时刻再兜一次；**不**放宽到 24 小时。
        if scan.collected == 0 && scan.render_failed == 0 && anchor == "last_seen" {
            if let Some(at_ms) = report
                .at
                .as_deref()
                .and_then(crate::logging::parse_utc_seconds)
            {
                anchor = "at";
                start_ms = (at_ms - 60_000).min(now - MIN_LOOKBACK_MS);
                scan = scan_channels(start_ms, end_ms);
            }
        }
        let lookback_secs = (now - start_ms).max(0) / 1000;

        let window = format!(
            "{} → {} UTC",
            crate::logging::format_utc(start_ms),
            crate::logging::format_utc(end_ms)
        );
        // 头部把"这份文件是怎么来的"写全：锚点、回看时长、成功/失败/跳过/缺字段/查询错误。
        // 下次再看到「0 条」时，能一眼分清是窗口没覆盖、解析失败，还是真的没有事件。
        let mut text = format!(
            "===== Windows 事件日志（启动时只读采集）=====\n\
             anchor={} lookback={}s collected={} render_failed={} skip_out_of_window={} field_missing={} query_errors={}\n\
             上次收尾={}（{}）；窗口 {}；共 {} 条；失败通道 {}。\n\
             只保留 EventID/时间/Provider/故障模块/异常码等检索字段，不搬整段消息。\n\
             （查询失败会写 partial/unavailable 并保留已采条目；不要把“查不到”读成“没有事件”。）\n\n",
            anchor,
            lookback_secs,
            scan.collected,
            scan.render_failed,
            scan.skip_out_of_window,
            scan.field_missing,
            scan.query_errors,
            report.kind,
            report.code,
            window,
            scan.collected,
            scan.query_errors,
        );
        for line in &scan.lines {
            text.push_str(line);
            text.push('\n');
        }
        let mut text = logger.redact(&text);
        if text.len() > MAX_EVENT_FILE_BYTES {
            let mut n = MAX_EVENT_FILE_BYTES;
            while n > 0 && !text.is_char_boundary(n) {
                n -= 1;
            }
            text.truncate(n);
        }
        let path = logger.event_path();
        match std::fs::write(&path, text.as_bytes()) {
            Ok(()) => logger.info(
                "boot",
                format!(
                    "code=BOOT_EVENTLOG events={} failures={} file={}",
                    scan.collected,
                    scan.query_errors,
                    path.file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("gosslan-events.log")
                ),
            ),
            Err(e) => logger.warn(
                "boot",
                format!(
                    "code=BOOT_EVENTLOG_WRITE_FAIL err={e} file={}",
                    path.display()
                ),
            ),
        }
    }

    #[cfg(target_os = "macos")]
    {
        capture_macos_crash_reports(logger, &report);
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        logger.info("boot", "code=BOOT_SYSTEMLOG skip=no_system_log");
    }
}

/// 一份 macOS 崩溃报告的**检索摘要**（不是报告本身）。
///
/// 字段选择与 Windows 那侧同一口径：只留"能检索、能定位"的那几格，
/// 不搬线程栈、不搬路径以外的正文。
#[cfg(target_os = "macos")]
#[derive(Debug, Default, PartialEq, Eq)]
struct CrashReport {
    file: String,
    /// 文件 mtime（Unix 毫秒）：`.ips` 头里的 `timestamp` 是崩溃时刻，但可能缺失，
    /// 而"什么时候写下来"永远是有的 —— 两者都记，判读时优先看头里的。
    modified_ms: i64,
    app: String,
    bug_type: String,
    /// 崩溃头里的 `timestamp`（原样字符串，不做时区换算）。
    crashed_at: String,
    /// 报告正文里的信号（`SIGSEGV` 等）。
    signal: String,
    /// 终止原因（系统杀进程时的那一句），截断后进文件。
    reason: String,
}

/// `~/Library/Logs/DiagnosticReports`：系统崩溃报告的落点。
///
/// 读 `HOME` 而不是引 `dirs` crate：只为一个固定相对路径加一个依赖不值得，
/// 而 macOS 上 GUI 进程的 `HOME` 一定存在（launchd 会在启动环境里给）。
#[cfg(target_os = "macos")]
fn diagnostic_reports_dir() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("HOME")?;
    let dir = std::path::PathBuf::from(home)
        .join("Library")
        .join("Logs")
        .join("DiagnosticReports");
    dir.is_dir().then_some(dir)
}

/// 从 `.ips` 的第一行（一个单行 JSON 头）里取 `app_name` / `bug_type` / `timestamp`。
///
/// 用 `serde_json` 而不是字符串切：头是**合法 JSON**（正文那一行才是巨型结构），
/// 解析它是免费的正确性。字段缺失不是错误（不同 macOS 版本头字段有增减）。
#[cfg(target_os = "macos")]
fn parse_report_header(line: &str) -> (String, String, String) {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
        return (String::new(), String::new(), String::new());
    };
    let take = |k: &str| {
        v.get(k)
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string()
    };
    (take("app_name"), take("bug_type"), take("timestamp"))
}

/// 在报告正文里找 `"<key>":"<value>"` 并返回值。找不到/没闭合 ⇒ `None`。
///
/// 为什么不用 `serde_json` 解正文：正文是一行可达数 MB 的巨型 JSON（含全部线程栈），
/// 解它既不必要（我们只要两个短字符串）又会在崩溃后的启动路径上白烧内存。
/// 截断读 + `find` 在这个场景里更稳：字段缺失只是"没有这一格"，不会让整份报告消失。
#[cfg(target_os = "macos")]
fn json_string_field(text: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\":\"");
    let from = text.find(&pat)? + pat.len();
    let rest = &text[from..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// 采集 macOS 崩溃报告并写一份有界快照（只在上一轮异常时调用）。
#[cfg(target_os = "macos")]
fn capture_macos_crash_reports(logger: &Logger, report: &PreviousRunReport) {
    let Some(dir) = diagnostic_reports_dir() else {
        logger.info("boot", "code=BOOT_CRASHREPORTS reports=0 skip=no_dir");
        return;
    };
    let now = crate::logging::now_ms();
    // 窗口起点：上一轮最后一次留下足迹的时刻（再退启动时刻，再退 24 小时）。
    // 与 Windows 那支同一个口径 —— 窄窗口才敢只扫"死前那一小段"。
    let since = report
        .last_seen_at
        .as_deref()
        .or(report.at.as_deref())
        .and_then(crate::logging::parse_utc_seconds)
        .map(|ms| ms - 60_000)
        .unwrap_or(now - 86_400_000);
    let mut found = collect_crash_reports(&dir, since, now, MAX_CRASH_REPORTS);
    if found.is_empty() {
        logger.info("boot", "code=BOOT_CRASHREPORTS reports=0");
        return;
    }
    // 新→旧：读的人先看到离崩溃最近的那份。
    found.sort_by_key(|r| std::cmp::Reverse(r.modified_ms));

    let mut text = format!(
        "===== macOS 崩溃报告（启动时只读采集）=====\n\
         上次收尾={}（{}）；窗口起点 {} UTC；共 {} 份。\n\
         目录 ~/Library/Logs/DiagnosticReports；只保留文件名/时间/bug_type/信号/终止原因，\n\
         不搬整段报告（线程栈在原件里，需要时按文件名去翻）。\n\n",
        report.kind,
        report.code,
        crate::logging::format_utc(since),
        found.len(),
    );
    for r in &found {
        text.push_str(&format!(
            "{}  modified={} app={} bug_type={} crashed_at={} signal={} reason={}\n",
            r.file,
            crate::logging::format_utc(r.modified_ms),
            if r.app.is_empty() { "-" } else { &r.app },
            if r.bug_type.is_empty() {
                "-"
            } else {
                &r.bug_type
            },
            if r.crashed_at.is_empty() {
                "-"
            } else {
                &r.crashed_at
            },
            if r.signal.is_empty() { "-" } else { &r.signal },
            if r.reason.is_empty() { "-" } else { &r.reason },
        ));
    }
    let mut text = logger.redact(&text);
    if text.len() > MAX_EVENT_FILE_BYTES {
        let mut n = MAX_EVENT_FILE_BYTES;
        while n > 0 && !text.is_char_boundary(n) {
            n -= 1;
        }
        text.truncate(n);
    }
    let path = logger.crashreports_path();
    match std::fs::write(&path, text.as_bytes()) {
        Ok(()) => logger.info(
            "boot",
            format!(
                "code=BOOT_CRASHREPORTS reports={} file={}",
                found.len(),
                path.file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("gosslan-crashreports.log")
            ),
        ),
        Err(e) => logger.warn(
            "boot",
            format!(
                "code=BOOT_CRASHREPORTS_WRITE_FAIL err={e} file={}",
                path.display()
            ),
        ),
    }
}

/// 扫目录里"窗口内"的崩溃报告。失败（目录读不开、单份读失败）只跳过那一份，
/// 不让整批消失 —— 与事件日志"已采到的条目一条都不丢"同一条口径。
#[cfg(target_os = "macos")]
fn collect_crash_reports(
    dir: &std::path::Path,
    since_ms: i64,
    now_ms: i64,
    cap: usize,
) -> Vec<CrashReport> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<CrashReport> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        if ext != "ips" && ext != "crash" {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let modified_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        // 窗口外的老报告不采：否则一台跑了几年的机器每次异常都会把同一批旧报告翻出来。
        if modified_ms < since_ms || modified_ms > now_ms + 5_000 {
            continue;
        }
        let file = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        let mut report = CrashReport {
            file,
            modified_ms,
            ..Default::default()
        };
        if let Some(text) = read_report_prefix(&path) {
            let (app, bug_type, crashed_at) =
                parse_report_header(text.lines().next().unwrap_or_default());
            report.app = app;
            report.bug_type = bug_type;
            report.crashed_at = crashed_at;
            report.signal = json_string_field(&text, "signal").unwrap_or_default();
            report.reason = json_string_field(&text, "reason")
                .map(|r| clean(&r, 160))
                .unwrap_or_default();
        }
        out.push(report);
        if out.len() >= cap * 4 {
            // 先粗收 4 倍再排序截断：目录里的条目是按文件名（时间）排的，
            // 不一定是按 mtime —— 不能只靠"读够 N 个就停"。
            break;
        }
    }
    out.sort_by_key(|r| std::cmp::Reverse(r.modified_ms));
    out.truncate(cap);
    out
}

/// 读一份报告的前 [`MAX_REPORT_SCAN_BYTES`] 字节（按 UTF-8 有损解码）。
///
/// 有界读取是硬约束：`.ips` 里全是线程栈，最大的能到十几 MB，而启动路径上
/// 我们只需要那几个检索字段。
#[cfg(target_os = "macos")]
fn read_report_prefix(path: &std::path::Path) -> Option<String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(MAX_REPORT_SCAN_BYTES)
        .read_to_end(&mut buf)
        .ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn is_abnormal(r: &PreviousRunReport) -> bool {
    matches!(
        r.kind.as_str(),
        "panic" | "silent_kill" | "commit_exhausted" | "startup_failed" | "abort" | "early_exit"
    )
}

#[cfg(target_os = "windows")]
const QUERIES: &[(&str, &str)] = &[
    (
        "Application",
        "*[System[(EventID=1000 or EventID=1001 or EventID=1026)]]",
    ),
    (
        "System",
        "*[System[(EventID=41 or EventID=1074 or EventID=6005 or EventID=6006 or EventID=6008)]]",
    ),
    (
        "Microsoft-Windows-Display/Operational",
        "*[System[(EventID=4101)]]",
    ),
];

/// 单通道查询结果：**已采到的条目与失败/跳过计数一起返回**。
///
/// 过去中途出错直接 `Err`，调用方把已渲染的条目一起丢掉 —— "查到一半"等于"什么都没查到"，
/// 而异常窗口里最值钱的恰恰是前半段。现在无论成败都把 `lines` 交回，由调用方标
/// `partial` / `unavailable` 并保留内容。
#[cfg(target_os = "windows")]
#[derive(Default)]
struct ChannelOutcome {
    lines: Vec<String>,
    /// 时间缺失/无法解析或 `EvtRender` 失败——过去静默落进 `Skip`，现在单独计数。
    render_failed: usize,
    /// 时间解析成功但不在窗口内（含反向扫描已越过起点）。
    skip_out_of_window: usize,
    /// Provider / EventID 任一缺失、但仍输出了部分行的事件数。
    field_missing: usize,
    /// `None` = 正常取完；`Some(码)` = 查询中途失败（`lines` 里的条目仍然有效）。
    error: Option<i32>,
}

#[cfg(target_os = "windows")]
impl ChannelOutcome {
    /// 记一条渲染结果；返回 `true` 表示应停止继续渲染（达到本通道上限或已越过窗口起点）。
    fn record(&mut self, rendered: Rendered) -> bool {
        match rendered {
            Rendered::Line {
                line,
                missing_fields,
            } => {
                self.lines.push(line);
                self.field_missing += missing_fields;
                self.lines.len() >= MAX_EVENTS_PER_CHANNEL
            }
            Rendered::SkippedOutOfWindow { too_old } => {
                self.skip_out_of_window += 1;
                too_old
            }
            Rendered::Failed(_reason) => {
                self.render_failed += 1;
                false
            }
        }
    }
}

/// 单条事件的渲染结果。
#[cfg(target_os = "windows")]
#[derive(Debug)]
enum Rendered {
    /// 窗口内成功渲染的一行；`missing_fields` 是 Provider/EventID 缺失的格数。
    Line { line: String, missing_fields: usize },
    /// 时间解析成功但不在窗口内。`too_old` 表示反向扫描已越过起点，后续只会更旧。
    SkippedOutOfWindow { too_old: bool },
    /// 时间缺失/无法解析、或 `EvtRender` 失败 —— 必须计入 `render_failed`，不能当 Skip。
    Failed(&'static str),
}

/// 一次完整扫描（所有通道）的合计与明细。
#[cfg(target_os = "windows")]
#[derive(Default)]
struct ScanOutcome {
    lines: Vec<String>,
    collected: usize,
    render_failed: usize,
    skip_out_of_window: usize,
    field_missing: usize,
    query_errors: usize,
}

/// 事件日志窗口的锚点。
///
/// 优先 `last_seen`（上一轮最后一条原生行），其次 `at`（上一轮启动时刻）。
/// 两者都没有时才退到 `24h`——这是**最后兜底**，不是默认窗口（异常报告几乎总有 `at`）。
#[cfg(target_os = "windows")]
fn initial_window(report: &PreviousRunReport, now_ms: i64) -> (&'static str, i64) {
    let last_seen = report
        .last_seen_at
        .as_deref()
        .and_then(crate::logging::parse_utc_seconds);
    let at = report
        .at
        .as_deref()
        .and_then(crate::logging::parse_utc_seconds);
    match (last_seen, at) {
        (Some(ms), _) => ("last_seen", (ms - 60_000).min(now_ms - MIN_LOOKBACK_MS)),
        (None, Some(ms)) => ("at", (ms - 60_000).min(now_ms - MIN_LOOKBACK_MS)),
        (None, None) => ("24h", now_ms - 86_400_000),
    }
}

/// 查完所有通道并汇总。`lines` 里既有事件行，也有 `channel=…` 的失败/计数标记。
#[cfg(target_os = "windows")]
fn scan_channels(start_ms: i64, end_ms: i64) -> ScanOutcome {
    let mut scan = ScanOutcome::default();
    for (channel, query) in QUERIES {
        let ChannelOutcome {
            lines,
            render_failed,
            skip_out_of_window,
            field_missing,
            error,
        } = query_channel(channel, query, start_ms, end_ms);
        let collected = lines.len();
        scan.collected += collected;
        scan.lines.extend(lines);
        scan.render_failed += render_failed;
        scan.skip_out_of_window += skip_out_of_window;
        scan.field_missing += field_missing;
        if let Some(err) = error {
            // 15007 = ERROR_EVT_CHANNEL_NOT_FOUND：某些版本没有 Display/Operational，
            // 这不是"采集失败"，不该在每台机器上都留一条 unavailable。
            if err == 15007 {
                continue;
            }
            scan.query_errors += 1;
            // **已采到的条目一条都不丢**：有内容就标 `partial`，没有内容才标
            // `unavailable`。`render_failed` 是逐条 EvtRender 失败的计数 ——
            // 过去这种失败是静默的，文件看起来像"事件就这么多"。
            let state = if collected == 0 {
                "unavailable"
            } else {
                "partial"
            };
            scan.lines.push(format!(
                "channel={channel} {state} err={err} collected={collected} render_failed={render_failed} \
                 skip_out_of_window={skip_out_of_window} field_missing={field_missing}（不是“没有事件”）"
            ));
        } else if render_failed > 0 || skip_out_of_window > 0 || field_missing > 0 {
            scan.lines.push(format!(
                "channel={channel} collected={collected} render_failed={render_failed} \
                 skip_out_of_window={skip_out_of_window} field_missing={field_missing}"
            ));
        }
    }
    scan.lines.sort();
    // 事件行之外还有每通道最多一条计数标记，给它们留出位置，别把标记挤掉。
    scan.lines
        .truncate(MAX_EVENTS_PER_CHANNEL * QUERIES.len() + QUERIES.len());
    scan
}

#[cfg(target_os = "windows")]
fn query_channel(channel: &str, query: &str, start_ms: i64, end_ms: i64) -> ChannelOutcome {
    use windows_sys::Win32::System::EventLog::{
        EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection,
    };

    let channel_w: Vec<u16> = channel.encode_utf16().chain(std::iter::once(0)).collect();
    let query_w: Vec<u16> = query.encode_utf16().chain(std::iter::once(0)).collect();
    let mut out = ChannelOutcome::default();

    // SAFETY: 查询结果集与每个事件句柄都在本函数内关闭；缓冲区按 EvtRender 返回的
    // `buffer_used` 字节数分配；`EvtNext` 的 events 数组长度与传入的 `events_size` 一致。
    unsafe {
        let result = EvtQuery(
            0,
            channel_w.as_ptr(),
            query_w.as_ptr(),
            EvtQueryChannelPath | EvtQueryReverseDirection,
        );
        if result == 0 {
            out.error = Some(std::io::Error::last_os_error().raw_os_error().unwrap_or(-1));
            return out;
        }

        let mut batch = [0isize; 16];
        'outer: loop {
            let mut returned = 0u32;
            let ok = EvtNext(
                result,
                batch.len() as u32,
                batch.as_mut_ptr(),
                200,
                0,
                &mut returned,
            );
            if ok == 0 {
                let code = std::io::Error::last_os_error().raw_os_error().unwrap_or(-1);
                // ERROR_NO_MORE_ITEMS = 259；不是错误，只是取完了。
                if code != 259 {
                    out.error = Some(code);
                }
                break;
            }
            if returned == 0 {
                break;
            }

            // 先收下整批句柄，再逐条处理：达到上限或遇到「过旧」时**只停止渲染**，
            // 不能跳过后面句柄的 `EvtClose`（过去 `break` 在关闭之前 ⇒ 同批剩余句柄泄漏）。
            let mut stop = false;
            for event in batch.iter().take(returned as usize) {
                if !stop {
                    stop = out.record(render_event(*event, start_ms, end_ms));
                }
                EvtClose(*event);
            }
            if stop {
                break 'outer;
            }
        }
        EvtClose(result);
    }
    out
}

#[cfg(target_os = "windows")]
fn render_event(event: isize, start_ms: i64, end_ms: i64) -> Rendered {
    match render_event_xml(event) {
        Some(xml) => render_xml(&xml, start_ms, end_ms),
        None => Rendered::Failed("evt_render"),
    }
}

/// 只做 `EvtRender`：把事件取成 XML 文本。失败返回 `None`。
#[cfg(target_os = "windows")]
fn render_event_xml(event: isize) -> Option<String> {
    use std::ffi::c_void;
    use std::ptr;

    use windows_sys::Win32::System::EventLog::{EvtRender, EvtRenderEventXml};

    let mut needed = 0u32;
    let mut props = 0u32;
    // 第一次只问大小；预期失败并给 ERROR_INSUFFICIENT_BUFFER(122)。
    unsafe {
        EvtRender(
            0,
            event,
            EvtRenderEventXml,
            0,
            ptr::null_mut(),
            &mut needed,
            &mut props,
        );
    }
    if needed == 0 {
        return None;
    }
    let mut buf = vec![0u16; (needed as usize).div_ceil(2)];
    unsafe {
        if EvtRender(
            0,
            event,
            EvtRenderEventXml,
            needed,
            buf.as_mut_ptr() as *mut c_void,
            &mut needed,
            &mut props,
        ) == 0
        {
            return None;
        }
    }
    let xml = String::from_utf16_lossy(&buf[..(needed as usize / 2)]);
    Some(xml.trim_end_matches('\0').to_string())
}

/// 把一份 `EvtRender` XML 渲染成一行检索摘要（纯函数，测试直接喂真实片段）。
#[cfg(target_os = "windows")]
fn render_xml(xml: &str, start_ms: i64, end_ms: i64) -> Rendered {
    let Some(time) = attr_value(xml, "TimeCreated", "SystemTime") else {
        return Rendered::Failed("time_missing");
    };
    let Some(time_ms) = parse_event_time(&time) else {
        return Rendered::Failed("time_unparsable");
    };
    // 反向查询是"新 → 旧"：一旦看到早于起点的，后面只会更旧 ⇒ 直接收口。
    if time_ms < start_ms {
        return Rendered::SkippedOutOfWindow { too_old: true };
    }
    if time_ms > end_ms {
        return Rendered::SkippedOutOfWindow { too_old: false };
    }

    // 时间是可解析的硬前提；Provider/EventID 缺失时降级成部分行，但单独计数。
    let id = element_text(xml, "EventID")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let provider = attr_value(xml, "Provider", "Name")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let mut missing_fields = 0;
    if id.is_none() {
        missing_fields += 1;
    }
    if provider.is_none() {
        missing_fields += 1;
    }
    let id = id.as_deref().unwrap_or("?");
    let provider = provider.as_deref().unwrap_or("?");
    let time_text = time.get(0..19).unwrap_or(&time).replace('T', " ");

    let mut details = String::new();
    match id {
        "1000" => {
            // Application Error：故障应用 / 模块 / 异常码是定位的关键三格。
            let app = data_value(xml, "AppName");
            push_detail(&mut details, "app", app.as_deref());
            let module = data_value(xml, "ModuleName");
            push_detail(&mut details, "module", module.as_deref());
            let code = data_value(xml, "ExceptionCode");
            push_detail(&mut details, "code", code.as_deref());
        }
        _ => {
            // System 41/6008/1074 等：最多取 3 个非空 Data，够看出"关机/重启/蓝屏原因"。
            let mut written = 0;
            for (name, value) in data_pairs(xml).iter().take(3) {
                if value.is_empty() {
                    continue;
                }
                if written > 0 {
                    details.push(' ');
                }
                let label = if name.is_empty() { "?" } else { name.as_str() };
                details.push_str(&format!("{}={}", clean(label, 32), clean(value, 80)));
                written += 1;
            }
        }
    }
    Rendered::Line {
        line: format!(
            "{} id={} provider={} {}",
            time_text,
            id,
            clean(provider, 48),
            details
        ),
        missing_fields,
    }
}

#[cfg(target_os = "windows")]
fn parse_event_time(s: &str) -> Option<i64> {
    // 2026-12-04T05:45:23.1234567Z → 2026-12-04 05:45:23
    let norm = s.get(0..19)?.replace('T', " ");
    crate::logging::parse_utc_seconds(&norm)
}

/// 一个开始标签的扫描结果（属性值已做 XML 实体解码）。
#[cfg(target_os = "windows")]
struct StartTag {
    attrs: Vec<(String, String)>,
    /// 开始标签 `>` 之后的字节偏移（自闭合时是 `/>` 之后）。
    content_start: usize,
    self_closing: bool,
}

#[cfg(target_os = "windows")]
impl StartTag {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

#[cfg(target_os = "windows")]
fn is_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':' | b'.')
}

/// 在 `xml[from..]` 里找下一个名为 `tag` 的开始标签，返回 `<` 的字节偏移。
///
/// 标签名后面必须是空白 / `>` / `/` 或结尾，避免 `<Data` 误匹配 `<DataX`。
#[cfg(target_os = "windows")]
fn find_tag(xml: &str, from: usize, tag: &str) -> Option<usize> {
    let mut pos = from;
    while let Some(rel) = xml.get(pos..)?.find('<') {
        let lt = pos + rel;
        if let Some(rest) = xml[lt + 1..].strip_prefix(tag) {
            let boundary = rest.as_bytes().first().copied();
            if matches!(
                boundary,
                None | Some(b' ')
                    | Some(b'\t')
                    | Some(b'\r')
                    | Some(b'\n')
                    | Some(b'>')
                    | Some(b'/')
            ) {
                return Some(lt);
            }
        }
        pos = lt + 1;
    }
    None
}

/// 从 `<` 开始解析一个开始标签：循环读 `name=value`，记住值的起始引号并读到同一个
/// 引号结束。支持属性乱序、换行、单双引号混用与自闭合；值做 XML 实体解码。
#[cfg(target_os = "windows")]
fn parse_start_tag_at(xml: &str, lt: usize) -> Option<StartTag> {
    let bytes = xml.as_bytes();
    if bytes.get(lt) != Some(&b'<') {
        return None;
    }
    let mut i = lt + 1;
    let name_start = i;
    while i < bytes.len() && is_name_byte(bytes[i]) {
        i += 1;
    }
    if i == name_start {
        return None;
    }

    let mut attrs = Vec::new();
    loop {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        match bytes.get(i).copied() {
            Some(b'>') => {
                return Some(StartTag {
                    attrs,
                    content_start: i + 1,
                    self_closing: false,
                })
            }
            Some(b'/') if bytes.get(i + 1) == Some(&b'>') => {
                return Some(StartTag {
                    attrs,
                    content_start: i + 2,
                    self_closing: true,
                })
            }
            Some(_) => {
                let attr_start = i;
                while i < bytes.len()
                    && !matches!(bytes[i], b'=' | b'>' | b'/' | b' ' | b'\t' | b'\r' | b'\n')
                {
                    i += 1;
                }
                if i == attr_start {
                    return None;
                }
                let attr_name = &xml[attr_start..i];
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if bytes.get(i) != Some(&b'=') {
                    return None;
                }
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                let quote = *bytes.get(i)?;
                if quote != b'\'' && quote != b'"' {
                    return None;
                }
                i += 1;
                let value_start = i;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                if i >= bytes.len() {
                    return None;
                }
                let raw = &xml[value_start..i];
                attrs.push((attr_name.to_string(), decode_xml_entities(raw)));
                i += 1;
            }
            None => return None,
        }
    }
}

#[cfg(target_os = "windows")]
fn start_tag(xml: &str, tag: &str) -> Option<StartTag> {
    parse_start_tag_at(xml, find_tag(xml, 0, tag)?)
}

/// `<tag attr='…'>` 里某个属性的解码值。
#[cfg(target_os = "windows")]
fn attr_value(xml: &str, tag: &str, attr: &str) -> Option<String> {
    start_tag(xml, tag)?.attr(attr).map(str::to_string)
}

/// `<tag …>text</tag>` 的文本（解码实体）。自闭合标签返回空串。
#[cfg(target_os = "windows")]
fn element_text(xml: &str, tag: &str) -> Option<String> {
    let open = start_tag(xml, tag)?;
    if open.self_closing {
        return Some(String::new());
    }
    let rest = xml.get(open.content_start..)?;
    let end = rest.find(&format!("</{tag}>"))?;
    Some(decode_xml_entities(&rest[..end]))
}

/// 所有 `<Data>` 的 `(Name, 文本)`；没有 `Name` 时名字为空串。
#[cfg(target_os = "windows")]
fn data_pairs(xml: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(lt) = find_tag(xml, pos, "Data") {
        let Some(tag) = parse_start_tag_at(xml, lt) else {
            pos = lt + 1;
            continue;
        };
        let name = tag.attr("Name").unwrap_or_default().to_string();
        if tag.self_closing {
            out.push((name, String::new()));
            pos = tag.content_start;
            continue;
        }
        let rest = &xml[tag.content_start..];
        let Some(end) = rest.find("</Data>") else {
            break;
        };
        out.push((name, decode_xml_entities(&rest[..end])));
        pos = tag.content_start + end + "</Data>".len();
    }
    out
}

#[cfg(target_os = "windows")]
fn data_value(xml: &str, name: &str) -> Option<String> {
    data_pairs(xml)
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v)
}

/// XML 实体解码：`&quot; &apos; &amp; &lt; &gt; &#NN; &#xNN;`。
/// 未知实体原样保留，避免把 `&` 之后的内容吞掉。
#[cfg(target_os = "windows")]
fn decode_xml_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let Some(semi) = after.find(';') else {
            out.push('&');
            rest = after;
            continue;
        };
        let entity = &after[..semi];
        let decoded = match entity {
            "quot" => Some('"'),
            "apos" => Some('\''),
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    entity
                        .strip_prefix('#')
                        .and_then(|dec| dec.parse::<u32>().ok())
                })
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &after[semi + 1..];
            }
            None => {
                out.push('&');
                out.push_str(entity);
                out.push(';');
                rest = &after[semi + 1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(target_os = "windows")]
fn push_detail(out: &mut String, k: &str, v: Option<&str>) {
    let Some(v) = v else { return };
    let v = clean(v, 80);
    if v.is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push(' ');
    }
    out.push_str(&format!("{k}={v}"));
}

/// 事件文本里的空白折成 `_`，并截断到 `max` 个字符；避免把一行撑爆或切坏 UTF-8。
///
/// macOS 的崩溃报告也用它（终止原因常常是带路径的一长句，一行里必须压平）。
#[cfg(any(target_os = "windows", target_os = "macos", test))]
fn clean(s: &str, max: usize) -> String {
    let mut out = String::new();
    for c in s.chars().take(max) {
        if c.is_whitespace() {
            out.push('_');
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    /// 真实 `EvtRender` 输出（本机 2026-12-06 的 Application Error 1000）。
    /// 属性全是**单引号** —— 这正是旧实现每条都落到 `Skip` 的原因。
    const REAL_APP_ERROR: &str = r#"<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='Application Error' Guid='{a0e9b465-b939-57d7-b27d-95d8e925ff57}'/><EventID>1000</EventID><Version>0</Version><Level>2</Level><Task>100</Task><Opcode>0</Opcode><Keywords>0x8000000000000000</Keywords><TimeCreated SystemTime='2026-12-06T02:53:04.9184255Z'/><EventRecordID>38538</EventRecordID><Correlation/><Execution ProcessID='44340' ThreadID='78732'/><Channel>Application</Channel><Computer>lhcz-fu-pc</Computer><Security UserID='S-1-5-90-0-1'/></System><EventData><Data Name='AppName'>dwm.exe</Data><Data Name='AppVersion'>10.0.26100.9818</Data><Data Name='AppTimeStamp'>fb0c1258</Data><Data Name='ModuleName'>dwmcore.dll</Data><Data Name='ModuleVersion'>10.0.26100.9818</Data><Data Name='ModuleTimeStamp'>b342355f</Data><Data Name='ExceptionCode'>c00001ad</Data><Data Name='FaultingOffset'>00000000001cb240</Data><Data Name='ProcessId'>0x11fec</Data><Data Name='ProcessCreationTime'>0x1dd83b2a840d7e7</Data><Data Name='AppPath'>C:\WINDOWS\system32\dwm.exe</Data><Data Name='ModulePath'>C:\WINDOWS\system32\dwmcore.dll</Data><Data Name='IntegratorReportId'>1400351f-b1c8-4549-8065-6229db3ac3bc</Data><Data Name='PackageFullName'></Data><Data Name='PackageRelativeAppId'></Data></EventData></Event>"#;

    /// 真实 `EvtRender` 输出（System 6008）：带**无名 Data** 与空 Data。
    const REAL_SYSTEM_6008: &str = r#"<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='EventLog'/><EventID Qualifiers='32768'>6008</EventID><Version>0</Version><Level>2</Level><Task>0</Task><Opcode>0</Opcode><Keywords>0x80000000000000</Keywords><TimeCreated SystemTime='2026-11-30T08:58:33.5178580Z'/><EventRecordID>542216</EventRecordID><Correlation/><Execution ProcessID='3896' ThreadID='3336'/><Channel>System</Channel><Computer>lhcz-fu-pc</Computer><Security/></System><EventData><Data>16:27:43</Data><Data>?2026/?11/?30</Data><Data></Data><Data></Data><Data>256827</Data><Data></Data><Data></Data><Binary>EA070B0001001E0010001B002B008802</Binary></EventData></Event>"#;

    fn event_ms(xml: &str) -> i64 {
        let time = attr_value(xml, "TimeCreated", "SystemTime").expect("fixture 必须带 SystemTime");
        parse_event_time(&time).expect("fixture 时间必须可解析")
    }

    fn render_in_window(xml: &str) -> Rendered {
        let ms = event_ms(xml);
        render_xml(xml, ms - 60_000, ms + 60_000)
    }

    fn line_of(rendered: Rendered) -> String {
        match rendered {
            Rendered::Line { line, .. } => line,
            other => panic!("应当渲染出一行：{other:?}"),
        }
    }

    #[test]
    fn real_single_quoted_evt_render_application_error_is_rendered() {
        let line = line_of(render_in_window(REAL_APP_ERROR));
        assert!(line.contains("id=1000"), "{line}");
        assert!(line.contains("provider=Application_Error"), "{line}");
        assert!(line.contains("app=dwm.exe"), "{line}");
        assert!(line.contains("module=dwmcore.dll"), "{line}");
        assert!(line.contains("code=c00001ad"), "{line}");
    }

    #[test]
    fn double_quoted_attributes_are_still_supported() {
        // 从真实片段推导：只把引号换成双引号，值不变。
        let xml = REAL_APP_ERROR.replace('\'', "\"");
        let line = line_of(render_in_window(&xml));
        assert!(line.contains("provider=Application_Error"), "{line}");
        assert!(line.contains("app=dwm.exe"), "{line}");
        assert!(line.contains("code=c00001ad"), "{line}");
    }

    #[test]
    fn mixed_quotes_and_shuffled_attributes_are_supported() {
        let xml = r#"<Event><System><EventID>1000</EventID><TimeCreated SystemTime="2026-12-04T05:45:23.1234567Z"/><Provider Guid='{g}' Name='Contoso 崩溃'/></System><EventData><Data Type='xs:string' Name="AppName">brave.exe</Data><Data Name='ModuleName'>msvcrt.dll</Data><Data Name="ExceptionCode">0xc0000005</Data></EventData></Event>"#;
        let line = line_of(render_in_window(xml));
        assert!(line.contains("provider=Contoso_崩溃"), "{line}");
        assert!(line.contains("app=brave.exe"), "{line}");
        assert!(line.contains("module=msvcrt.dll"), "{line}");
        assert!(line.contains("code=0xc0000005"), "{line}");
    }

    #[test]
    fn self_closing_tags_are_supported() {
        let xml = r#"<Event><System><Provider Name='P'/><EventID>41</EventID><TimeCreated SystemTime='2026-12-04T05:45:23.9Z'/></System><EventData><Data Name='Empty'/><Data Name='BugcheckCode'>299</Data></EventData></Event>"#;
        assert_eq!(data_value(xml, "Empty").as_deref(), Some(""));
        let line = line_of(render_in_window(xml));
        assert!(line.contains("id=41"), "{line}");
        // 自闭合的空 Data 不能把后面的有效 Data 挤掉。
        assert!(line.contains("BugcheckCode=299"), "{line}");
    }

    #[test]
    fn missing_system_time_counts_as_render_failed_not_skip() {
        let xml = "<Event><System><Provider Name='P'/><EventID>1000</EventID></System><EventData><Data Name='AppName'>x</Data></EventData></Event>";
        let mut out = ChannelOutcome::default();
        assert!(!out.record(render_xml(xml, 0, i64::MAX)));
        assert_eq!(out.render_failed, 1);
        assert_eq!(out.skip_out_of_window, 0);
        assert!(out.lines.is_empty());
    }

    #[test]
    fn unparseable_system_time_is_render_failed() {
        let xml = "<Event><System><Provider Name='P'/><EventID>1000</EventID><TimeCreated SystemTime='not-a-time'/></System></Event>";
        let mut out = ChannelOutcome::default();
        out.record(render_xml(xml, 0, i64::MAX));
        assert_eq!(out.render_failed, 1);
        assert_eq!(out.skip_out_of_window, 0);
    }

    #[test]
    fn missing_provider_renders_partial_line_and_counts_field_missing() {
        let xml = "<Event><System><EventID>1000</EventID><TimeCreated SystemTime='2026-12-04T05:45:23Z'/></System><EventData><Data Name='AppName'>brave.exe</Data></EventData></Event>";
        let mut out = ChannelOutcome::default();
        out.record(render_in_window(xml));
        assert_eq!(out.field_missing, 1);
        assert_eq!(out.render_failed, 0);
        assert_eq!(out.lines.len(), 1);
        assert!(out.lines[0].contains("provider=?"), "{}", out.lines[0]);
        assert!(out.lines[0].contains("app=brave.exe"), "{}", out.lines[0]);
    }

    #[test]
    fn missing_event_id_renders_partial_line_and_counts_field_missing() {
        let xml = "<Event><System><Provider Name='P'/><TimeCreated SystemTime='2026-12-04T05:45:23Z'/></System></Event>";
        let mut out = ChannelOutcome::default();
        out.record(render_in_window(xml));
        assert_eq!(out.field_missing, 1);
        assert_eq!(out.render_failed, 0);
        assert!(out.lines[0].contains("id=?"), "{}", out.lines[0]);
    }

    #[test]
    fn empty_and_unnamed_data_do_not_break_generic_details() {
        let line = line_of(render_in_window(REAL_SYSTEM_6008));
        assert!(line.contains("id=6008"), "{line}");
        // 无名 Data 的文本仍然可读（用 `?` 作名字），空 Data 不产出空片段。
        assert!(line.contains("?=16:27:43"), "{line}");
        assert!(!line.contains("?= "), "{line}");
    }

    #[test]
    fn non_ascii_provider_is_preserved() {
        let xml = "<Event><System><Provider Name='微软-Windows-内核-电源'/><EventID>41</EventID><TimeCreated SystemTime='2026-12-04T05:45:23Z'/></System></Event>";
        let line = line_of(render_in_window(xml));
        assert!(line.contains("provider=微软-Windows-内核-电源"), "{line}");
    }

    #[test]
    fn xml_entities_are_decoded_in_attributes_and_text() {
        let xml = r#"<Event><System><Provider Name='A &amp; B &quot;Q&quot; &apos;S&apos; &#39;N&#39; &#x27;X&#x27; &lt;L&gt;'/><EventID>1000</EventID><TimeCreated SystemTime='2026-12-04T05:45:23Z'/></System><EventData><Data Name='AppName'>a&quot;b&apos;c&amp;d&#39;e&lt;f&gt;g</Data></EventData></Event>"#;
        let line = line_of(render_in_window(xml));
        assert!(
            line.contains(r#"provider=A_&_B_"Q"_'S'_'N'_'X'_<L>"#),
            "{line}"
        );
        assert!(line.contains(r#"app=a"b'c&d'e<f>g"#), "{line}");
    }

    #[test]
    fn event_outside_window_counts_as_skip_not_failure() {
        let ms = event_ms(REAL_APP_ERROR);
        let mut out = ChannelOutcome::default();
        // 事件比窗口起点还旧 ⇒ 反向扫描应停止，且只计 skip。
        assert!(out.record(render_xml(REAL_APP_ERROR, ms + 60_000, ms + 120_000)));
        assert_eq!(out.skip_out_of_window, 1);
        assert_eq!(out.render_failed, 0);
        assert!(out.lines.is_empty());
    }

    #[test]
    fn regression_old_double_quote_lookup_saw_zero_but_new_parser_sees_one() {
        fn legacy_between<'a>(s: &'a str, start: &str, end: &str) -> Option<&'a str> {
            let i = s.find(start)? + start.len();
            let j = s[i..].find(end)? + i;
            Some(&s[i..j])
        }
        // 旧实现只认双引号：对这份真实单引号 XML，一条都取不出来。
        assert_eq!(
            legacy_between(REAL_APP_ERROR, "<TimeCreated SystemTime=\"", "\""),
            None
        );
        let mut out = ChannelOutcome::default();
        out.record(render_in_window(REAL_APP_ERROR));
        assert_eq!(out.lines.len(), 1);
        assert_eq!(out.render_failed, 0);
    }

    #[test]
    fn parse_event_time_uses_the_utc_prefix() {
        // 2026-12-04T05:45:23Z 与 05:45:23 UTC 同一时刻；只比较秒级。
        assert_eq!(
            parse_event_time("2026-12-04T05:45:23.1234567Z"),
            parse_event_time("2026-12-04T05:45:23Z")
        );
    }

    #[test]
    fn clean_collapses_whitespace_and_truncates() {
        assert_eq!(clean("a b\nc", 80), "a_b_c");
        assert_eq!(clean("abcd", 3), "abc");
    }
}

/// macOS 崩溃报告（`.ips`）的采集判据。
///
/// 这一组的存在理由和 `mem_diag::tests::macos_readings` 一样：2026-12-06 之前 macOS 上
/// 这条腿只打印 `skip=not_windows`，**没有任何判据**断言过"应该采到什么"。
#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::*;

    #[test]
    fn header_parses_app_name_bug_type_and_timestamp() {
        let line = r#"{"app_name":"gosslan","timestamp":"2026-12-06 13:45:01.00 +0800","bug_type":"309","os_version":"macOS 26.1"}"#;
        let (app, bug, at) = parse_report_header(line);
        assert_eq!(app, "gosslan");
        assert_eq!(bug, "309");
        assert_eq!(at, "2026-12-06 13:45:01.00 +0800");
        // 头不是 JSON（旧版 `.crash` 文本）时不许 panic，只返回空 ⇒ 渲染成 `-`。
        assert_eq!(
            parse_report_header("Process: gosslan [123]"),
            (String::new(), String::new(), String::new())
        );
    }

    #[test]
    fn json_string_field_reads_short_values_and_tolerates_absence() {
        let body = r#"{"exception":{"type":"EXC_BAD_ACCESS","signal":"SIGSEGV"},"termination":{"reason":"Namespace SIGNAL, Code 11"}}"#;
        assert_eq!(
            json_string_field(body, "signal").as_deref(),
            Some("SIGSEGV")
        );
        assert_eq!(
            json_string_field(body, "reason").as_deref(),
            Some("Namespace SIGNAL, Code 11")
        );
        // 没有这个键、或引号没闭合 ⇒ None（不猜、不返回半截）。
        assert_eq!(json_string_field(body, "exception_type"), None);
        assert_eq!(json_string_field(r#"{"signal":"SIGSEGV"#, "signal"), None);
    }

    #[test]
    fn collector_keeps_only_the_window_and_the_report_files() {
        let root = std::env::temp_dir().join(format!("gosslan-ips-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("临时目录要建得起来");

        let now_ms = crate::logging::now_ms();
        let fresh = root.join("gosslan-2026-12-06-134501.ips");
        std::fs::write(
            &fresh,
            concat!(
                "{\"app_name\":\"gosslan\",\"bug_type\":\"309\"}\n",
                "{\"exception\":{\"signal\":\"SIGSEGV\"},\"termination\":{\"reason\":\"Namespace SIGNAL\"}}\n"
            ),
        )
        .expect("写假报告");
        // 窗口外的旧报告：必须被窗口过滤掉（否则每次异常都翻出同一批历史）。
        let stale = root.join("gosslan-old.ips");
        std::fs::write(&stale, "{\"app_name\":\"gosslan\"}\n").expect("写旧报告");
        let old = std::fs::File::options()
            .write(true)
            .open(&stale)
            .expect("打开旧报告");
        old.set_modified(
            std::time::SystemTime::now() - std::time::Duration::from_secs(86_400 * 10),
        )
        .expect("改 mtime");
        // 非报告文件：扩展名不对，必须忽略。
        std::fs::write(root.join("notes.txt"), "x").expect("写无关文件");

        let got = collect_crash_reports(&root, now_ms - 3_600_000, now_ms + 60_000, 8);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(got.len(), 1, "只该收窗口内的 .ips：{got:?}");
        let r = &got[0];
        assert_eq!(r.file, "gosslan-2026-12-06-134501.ips");
        assert_eq!(r.app, "gosslan");
        assert_eq!(r.bug_type, "309");
        assert_eq!(r.signal, "SIGSEGV");
        // 终止原因过 `clean()`：空白压成 `_`，保证"一份报告一行"（栈里换行不会把格式撑开）。
        assert_eq!(r.reason, "Namespace_SIGNAL");
    }
}
