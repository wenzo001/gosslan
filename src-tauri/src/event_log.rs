//! 启动时把 Windows 事件日志里"上一轮异常窗口"的证据收进一份有界文件。
//!
//! 为什么放在**下一次启动**而不是崩溃当下：2026-12-04 13:19 的 `dwm.exe` 崩溃与
//! 13:45 的多进程崩溃簇都只存在于系统事件日志里；进程被外部终止/系统资源崩塌时，
//! 进程内代码根本跑不到，只有下一次启动还能读。只在上次异常时查一次，正常退出不查。
//!
//! 约束：
//! - 只读，不写事件日志（写事件日志要注册 source，留到真有需要再做）。
//! - 单文件、每次重写、硬上限 64 KiB；不轮转、不追加，避免越跑越大。
//! - 查询失败写 `unavailable`，绝不把"查不到"当成"没有事件"。
//! - 只留事件 ID/时间/Provider/故障模块/异常码等检索字段，不搬整段消息，减少隐私面。

use crate::logging::{Logger, PreviousRunReport};

/// 事件文件硬上限。每通道最多 40 条（总上限 120），正常不会接近；这里防的是异常
/// 窗口里事件簇极密（例如 13:45 那种多进程同时崩）把文件撑大。
#[cfg(target_os = "windows")]
const MAX_EVENT_FILE_BYTES: usize = 64 * 1024;
/// 每个通道最多取多少条。事件日志按反向（新→旧）查，取最近的就够定位。
#[cfg(target_os = "windows")]
const MAX_EVENTS_PER_CHANNEL: usize = 40;

/// 上次异常才采；正常退出/无历史直接跳过（保留上一份异常快照，不覆盖成空文件）。
pub fn capture_previous_run(logger: &Logger) {
    let report = logger.previous_run_report();
    if !is_abnormal(&report) {
        logger.info("boot", "code=BOOT_EVENTLOG skip=clean");
        return;
    }

    #[cfg(target_os = "windows")]
    {
        let now = crate::logging::now_ms();
        let start_ms = report
            .at
            .as_deref()
            .and_then(crate::logging::parse_utc_seconds)
            .map(|ms| ms - 60_000)
            .unwrap_or(now - 86_400_000);
        let end_ms = now + 5_000;
        let mut lines: Vec<String> = Vec::new();
        let mut failures = 0usize;

        for (channel, query) in QUERIES {
            match query_channel(channel, query, start_ms, end_ms) {
                Ok(mut events) => lines.append(&mut events),
                Err(err) => {
                    // 15007 = ERROR_EVT_CHANNEL_NOT_FOUND：某些版本没有 Display/Operational，
                    // 这不是"采集失败"，不该在每台机器上都留一条 unavailable。
                    if err == 15007 {
                        continue;
                    }
                    failures += 1;
                    lines.push(format!(
                        "channel={channel} unavailable err={err}（不是“没有事件”）"
                    ));
                }
            }
        }
        lines.sort();
        lines.truncate(MAX_EVENTS_PER_CHANNEL * QUERIES.len());

        let window = format!(
            "{} → {} UTC",
            crate::logging::format_utc(start_ms),
            crate::logging::format_utc(end_ms)
        );
        let mut text = format!(
            "===== Windows 事件日志（启动时只读采集）=====\n\
             上次收尾={}（{}）；窗口 {}；共 {} 条；失败通道 {}。\n\
             只保留 EventID/时间/Provider/故障模块/异常码等检索字段，不搬整段消息。\n\
             （查询失败会写 unavailable；不要把“查不到”读成“没有事件”。）\n\n",
            report.kind,
            report.code,
            window,
            lines.len(),
            failures,
        );
        for line in &lines {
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
                    lines.len(),
                    failures,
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

    #[cfg(not(target_os = "windows"))]
    {
        logger.info("boot", "code=BOOT_EVENTLOG skip=not_windows");
    }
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

#[cfg(target_os = "windows")]
fn query_channel(
    channel: &str,
    query: &str,
    start_ms: i64,
    end_ms: i64,
) -> Result<Vec<String>, i32> {
    use windows_sys::Win32::System::EventLog::{
        EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection,
    };

    let channel_w: Vec<u16> = channel.encode_utf16().chain(std::iter::once(0)).collect();
    let query_w: Vec<u16> = query.encode_utf16().chain(std::iter::once(0)).collect();
    let mut out = Vec::new();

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
            return Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(-1));
        }

        let mut batch = [0isize; 16];
        loop {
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
                    EvtClose(result);
                    return Err(code);
                }
                break;
            }
            if returned == 0 {
                break;
            }
            for event in batch.iter().take(returned as usize) {
                if let Some(line) = render_event(*event, start_ms, end_ms) {
                    out.push(line);
                    if out.len() >= MAX_EVENTS_PER_CHANNEL {
                        break;
                    }
                }
                EvtClose(*event);
            }
            if out.len() >= MAX_EVENTS_PER_CHANNEL {
                break;
            }
        }
        EvtClose(result);
    }
    Ok(out)
}

#[cfg(target_os = "windows")]
fn render_event(event: isize, start_ms: i64, end_ms: i64) -> Option<String> {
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
    let xml = xml.trim_end_matches('\0');

    let time = between(xml, "<TimeCreated SystemTime=\"", "\"")?;
    let time_ms = parse_event_time(time)?;
    if time_ms < start_ms || time_ms > end_ms {
        return None;
    }
    let id = between(xml, "<EventID>", "</EventID>").unwrap_or("?");
    let provider = between(xml, "<Provider Name=\"", "\"").unwrap_or("?");
    let time_text = time.get(0..19).unwrap_or(time).replace('T', " ");

    let mut details = String::new();
    match id {
        "1000" => {
            // Application Error：故障应用 / 模块 / 异常码是定位的关键三格。
            push_detail(&mut details, "app", data_value(xml, "AppName"));
            push_detail(&mut details, "module", data_value(xml, "ModuleName"));
            push_detail(&mut details, "code", data_value(xml, "ExceptionCode"));
        }
        _ => {
            // System 41/6008/1074 等：最多取 3 个 Data，够看出"关机/重启/蓝屏原因"。
            for (i, (name, value)) in data_pairs(xml).iter().take(3).enumerate() {
                if i > 0 {
                    details.push(' ');
                }
                details.push_str(&format!("{}={}", clean(name, 32), clean(value, 80)));
            }
        }
    }
    Some(format!(
        "{} id={} provider={} {}",
        time_text,
        id,
        clean(provider, 48),
        details
    ))
}

#[cfg(target_os = "windows")]
fn parse_event_time(s: &str) -> Option<i64> {
    // 2026-12-04T05:45:23.1234567Z → 2026-12-04 05:45:23
    let norm = s.get(0..19)?.replace('T', " ");
    crate::logging::parse_utc_seconds(&norm)
}

#[cfg(target_os = "windows")]
fn between<'a>(s: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let i = s.find(start)? + start.len();
    let j = s[i..].find(end)? + i;
    Some(&s[i..j])
}

#[cfg(target_os = "windows")]
fn data_value<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("<Data Name=\"{name}\">");
    between(xml, &needle, "</Data>")
}

#[cfg(target_os = "windows")]
fn data_pairs(xml: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find("<Data Name=\"") {
        rest = &rest[i + "<Data Name=\"".len()..];
        let Some(j) = rest.find('"') else { break };
        let name = &rest[..j];
        let Some(k) = rest[j..].find('>') else { break };
        let value_start = j + k + 1;
        let Some(l) = rest[value_start..].find("</Data>") else {
            break;
        };
        out.push((name, &rest[value_start..value_start + l]));
        rest = &rest[value_start + l + "</Data>".len()..];
    }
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
#[cfg(target_os = "windows")]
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

    #[test]
    fn between_and_clean_keep_the_triage_fields() {
        let xml = r#"<Event><System><EventID>1000</EventID><TimeCreated SystemTime="2026-12-04T05:45:23.1234567Z"/><Provider Name="Application Error"/></System><Data Name="AppName">brave.exe</Data><Data Name="ExceptionCode">0xc0000005</Data></Event>"#;
        assert_eq!(between(xml, "<EventID>", "</EventID>"), Some("1000"));
        assert_eq!(
            between(xml, "<Provider Name=\"", "\""),
            Some("Application Error")
        );
        assert_eq!(data_value(xml, "AppName"), Some("brave.exe"));
        assert_eq!(data_value(xml, "ExceptionCode"), Some("0xc0000005"));
        assert_eq!(clean("a b\nc", 80), "a_b_c");
    }

    #[test]
    fn parse_event_time_uses_the_utc_prefix() {
        // 2026-12-04T05:45:23Z 与 05:45:23 UTC 同一时刻；只比较秒级。
        assert_eq!(
            parse_event_time("2026-12-04T05:45:23.1234567Z"),
            parse_event_time("2026-12-04T05:45:23Z")
        );
    }
}
