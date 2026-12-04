//! panic 现场的最小栈快照：32 帧地址 + 可执行文件基址 + pid/tid/线程名。
//!
//! 约束（2026-12-04 事故后定）：
//! - **正式包继续 strip**：这里只记原始地址，不把符号塞进 exe；符号由 CI 归档的
//!   PDB 离线解析，包体积不变。
//! - **只走 panic/分配失败路径**：正常运行时零开销。
//! - **不分配堆**：帧数组、基址都是栈上值；写文本直接追加到调用方已有的 String。
//!
//! 之所以要 exe 基址：Windows 有 ASLR，不同启动的同一函数地址不同；`f0=+0x1a2b`
//! 这种相对偏移配上同一次构建的 PDB 才能稳定还原调用链。

use std::fmt::Write;

/// 最多记 32 帧：tokio 的 panic 调用链通常 < 20 帧，32 足够覆盖；
/// 再多的价值低于现场行长度与崩溃路径的开销。
#[cfg(target_os = "windows")]
pub const MAX_FRAMES: usize = 32;

/// 把 `pid/tid/thread/exe_base/frames` 追加到 panic 文本末尾。
///
/// 这里刻意接受 `&mut String` 而不是返回 `String`：调用方本来就要拼 panic 文本，
/// 不再多一次分配；非 Windows 只写 pid/tid=-/thread，不产出假地址。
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

    #[cfg(not(target_os = "windows"))]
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
}
