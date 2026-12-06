//! panic 现场的最小栈快照：32 帧地址 + 可执行文件基址 + pid/tid/线程名。
//!
//! 约束（2026-12-04 事故后定）：
//! - **正式包继续 strip**：这里只记原始地址，不把符号塞进 exe；符号由 CI 归档的
//!   PDB（Windows）/ dSYM（macOS）离线解析，包体积不变。
//! - **只走 panic 路径**：正常运行时零开销，分配失败钩子**不调**它（那条路径不许有任何
//!   可能失败的调用，`backtrace()` 在 macOS 上会走 libunwind）。
//! - **不分配堆**：帧数组、基址都是栈上值；写文本直接追加到调用方已有的 String。
//!
//! 之所以要 exe 基址：两个桌面平台都有 ASLR，不同启动的同一函数地址不同；`f0=+0x1a2b`
//! 这种**主映像内相对偏移**配上同一次构建的 PDB / dSYM 才能稳定还原调用链。
//!
//! 平台分工（2026-12-06 补齐 macOS 这一腿）：
//! - Windows：`RtlCaptureStackBackTrace` + `GetModuleInformation` 取基址与映像大小。
//! - macOS：`backtrace()`（libSystem 导出，无需 `-lexecinfo`）+ `_dyld_get_image_header(0)`
//!   取主可执行文件的 Mach-O 头地址。两者产出的都是 `+0x…` 相对偏移。
//! - Linux / Android：仍然只写 `tid=- frames=0`（那一侧还没有归档符号的链路，
//!   记了地址也解析不回来 —— 明写"没有"比写一串没人能用的十六进制诚实）。

use std::fmt::Write;

/// 最多记 32 帧：tokio 的 panic 调用链通常 < 20 帧，32 足够覆盖；
/// 再多的价值低于现场行长度与崩溃路径的开销。
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub const MAX_FRAMES: usize = 32;

/// 把 `pid/tid/thread/exe_base/frames` 追加到 panic 文本末尾。
///
/// 这里刻意接受 `&mut String` 而不是返回 `String`：调用方本来就要拼 panic 文本，
/// 不再多一次分配；没有符号归档链路的平台只写 pid/tid/thread，不产出假地址。
pub fn append_context(out: &mut String) {
    let _ = write!(out, " | pid={}", std::process::id());
    out.push_str(" thread=");
    for c in std::thread::current().name().unwrap_or("-").chars() {
        if c.is_ascii_graphic() {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    out.push_str(" build=");
    out.push_str(env!("CARGO_PKG_VERSION"));

    #[cfg(target_os = "windows")]
    append_windows(out);

    #[cfg(target_os = "macos")]
    append_macos(out);

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        out.push_str(" tid=- frames=0");
    }
}

#[cfg(target_os = "windows")]
fn append_windows(out: &mut String) {
    use std::ffi::c_void;

    use windows_sys::Win32::Foundation::HMODULE;
    use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::ProcessStatus::{GetModuleInformation, MODULEINFO};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThreadId};

    let tid = unsafe { GetCurrentThreadId() };
    let _ = write!(out, " tid={tid}");

    // 先取 exe 基址与映像大小，后面把落在主模块里的帧写成相对偏移。
    let mut base = 0usize;
    let mut size = 0usize;
    // SAFETY: 传 NULL 取当前进程主模块；失败时保持 0，只影响相对偏移的呈现。
    unsafe {
        let exe: HMODULE = GetModuleHandleW(std::ptr::null());
        if !exe.is_null() {
            let mut mi: MODULEINFO = std::mem::zeroed();
            if GetModuleInformation(
                GetCurrentProcess(),
                exe,
                &mut mi,
                std::mem::size_of::<MODULEINFO>() as u32,
            ) != 0
            {
                base = mi.lpBaseOfDll as usize;
                size = mi.SizeOfImage as usize;
            }
        }
    }
    let _ = write!(out, " exe_base=0x{base:x} exe_size=0x{size:x}");

    let mut frames: [*mut c_void; MAX_FRAMES] = [std::ptr::null_mut(); MAX_FRAMES];
    // SAFETY: 数组长度与 `MAX_FRAMES` 一致；`FramesToSkip=2` 跳过本函数与
    // `append_context` 两帧，留下真正的 panic 调用链。
    let n = unsafe {
        RtlCaptureStackBackTrace(
            2,
            MAX_FRAMES as u32,
            frames.as_mut_ptr(),
            std::ptr::null_mut(),
        )
    } as usize;
    let n = n.min(MAX_FRAMES);
    let _ = write!(out, " frames={n}");
    for (i, frame) in frames.iter().take(n).enumerate() {
        let addr = *frame as usize;
        if base > 0 && addr >= base && addr < base.saturating_add(size) {
            let _ = write!(out, " f{i}=+0x{:x}", addr - base);
        } else {
            let _ = write!(out, " f{i}=0x{addr:x}");
        }
    }
}

/// macOS：`backtrace()` + 主映像头地址 ⇒ 与 Windows 同形的 `f<i>=+0x…`。
///
/// 为什么用 `_dyld_get_image_header(0)` 而不是"固定 0x100000000"：Apple Silicon 上
/// 主可执行文件的默认基址就不是 4 GiB，而且 PIE 下每次启动都可能不同。取第 0 张
/// 映像的真实头地址做减法，得到的才是"相对 Mach-O 的偏移"，dSYM 才能对上。
#[cfg(target_os = "macos")]
fn append_macos(out: &mut String) {
    use std::ffi::c_void;

    extern "C" {
        /// `execinfo.h` 的 `backtrace`：macOS 上由 libSystem 自己导出
        /// （Linux 才需要额外 `-lexecinfo`，所以这里不带 `#[link]`）。
        /// ⚠️ 它内部会走 libunwind 并分配少量堆内存 ⇒ 只允许 panic 钩子调用。
        fn backtrace(buffer: *mut *mut c_void, size: i32) -> i32;
    }

    let mut tid: u64 = 0;
    // SAFETY: 传 NULL 表示当前线程；成功时由内核写我们给的 `tid`。
    if unsafe { libc::pthread_threadid_np(0, &mut tid) } == 0 {
        let _ = write!(out, " tid={tid}");
    } else {
        out.push_str(" tid=-");
    }

    // SAFETY: 第 0 张映像固定是主可执行文件；返回空也只影响"偏移还是绝对地址"的呈现。
    // `allow(deprecated)`：libc 把 dyld 这一族标了"改用 mach2"，本仓不引那个 crate，
    // 而这里只取一张映像头地址（没有第二个调用点）。
    #[allow(deprecated)]
    let header = unsafe { libc::_dyld_get_image_header(0) } as usize;
    let _ = write!(out, " exe_base=0x{header:x}");

    let mut frames: [*mut c_void; MAX_FRAMES] = [std::ptr::null_mut(); MAX_FRAMES];
    // SAFETY: 数组长度与 `MAX_FRAMES` 一致，`backtrace` 最多写 `size` 项。
    let n = unsafe { backtrace(frames.as_mut_ptr(), MAX_FRAMES as i32) } as usize;
    let n = n.min(MAX_FRAMES);
    let _ = write!(out, " frames={n}");
    for (i, frame) in frames.iter().take(n).enumerate() {
        let addr = *frame as usize;
        // 落在主映像里就写相对偏移（dSYM 口径）；落在系统库里保留绝对地址
        // —— 那种地址配上系统版本也能定位，但把它算成"主映像偏移"就是假证据。
        if header > 0 && addr >= header {
            let _ = write!(out, " f{i}=+0x{:x}", addr - header);
        } else {
            let _ = write!(out, " f{i}=0x{addr:x}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panic_context_stays_on_one_bounded_line() {
        let mut s = String::new();
        append_context(&mut s);
        assert!(s.starts_with(" | pid="), "{s}");
        assert!(s.contains(" thread="), "{s}");
        assert!(s.contains(" build="), "{s}");
        assert!(s.contains(" frames="), "{s}");
        assert!(!s.contains('\n'), "现场必须是一行，否则上下文行会错位：{s}");
        assert!(s.len() < 2048, "32 帧也不该把行撑爆：{}", s.len());
    }

    /// macOS 的帧快照判据：拆掉 `append_macos` 的接线就会变成 `frames=0`，这条必须红。
    ///
    /// 2026-12-06 之前 macOS 上恒为 `tid=- frames=0` —— 而 `panic_context_stays_on_one_bounded_line`
    /// 只判"有这串"，于是那条判据在 macOS 上一直是空转的。
    #[cfg(target_os = "macos")]
    #[test]
    fn macos_frames_are_relative_to_the_main_image() {
        let mut s = String::new();
        append_context(&mut s);
        let frames: usize = s
            .split_whitespace()
            .find_map(|f| f.strip_prefix("frames="))
            .expect("必须写出 frames= 这一格")
            .parse()
            .expect("frames= 后面必须是十进制整数");
        assert!(frames > 0, "macOS 上必须真抓到帧：{s}");
        assert!(
            s.contains("f0=+0x"),
            "第 0 帧必须落在主映像里、写成相对偏移（dSYM 口径）：{s}"
        );
        assert!(
            !s.contains("tid=-"),
            "macOS 能拿到线程 id（pthread_threadid_np），不该写 `-`：{s}"
        );
    }
}
