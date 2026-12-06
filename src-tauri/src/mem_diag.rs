//! 进程内存与 GUI 句柄读数 —— 崩溃现场里唯一还缺的那一格证据。
//!
//! ## 为什么现在必须有它
//! 2026-10-26 那台 Windows 的现场是两条：`code=HANG scope=main_thread seconds=3` 与
//! `scope=ui_renderer seconds=3` **在同一秒**写下（主线程 `run_on_main_thread` 探针没回 +
//! 前端心跳没跳 ⇒ 整个进程被冻住，不是某一层卡住），而应用日志就在同一秒断掉，之后既没有
//! `HANG_END` 也没有"正常退出"。同一台机器 10-21 那次更直白：分配失败钩子报
//! 「重分配失败：请求 326350 字节」——一个进程连 **318 KB** 都提交不了，说明提交内存
//! （commit）已经见底；`panic = "abort"` 下这条路走 `handle_alloc_error`→abort，
//! 根本不过 panic 钩子（见 `lib.rs` 的 `NotingAlloc`）。
//!
//! 两种死法都指向同一件事，可**没有任何一条读数能指认是谁吃的**：`state.rs` 里那条
//! `RUNTIME_SNAPSHOT` 顶部明写"刻意不在这一行里读 RSS"，理由是"跨平台读进程内存需要新增
//! 平台依赖/外部命令"。这条理由今天现算就不成立 —— `windows-sys`（0.45/0.59/0.61.2）与
//! `libc 0.2.189` 早就在 `Cargo.lock` 里被别的依赖用着，给它们开 feature 既不下新 crate，
//! 也不 fork 任何命令。于是"下次再崩还是定不死"成了我们自己的选择。这一格把选择改掉。
//!
//! ## 为什么连 GDI/USER 句柄一起读
//! 用户报的是"崩溃还连带影响别的应用，尤其 WebView2 这一类"。本机状态能打到别人身上只有
//! 三条通道：**系统提交电荷**、**桌面堆与 GDI/USER 句柄配额**（这两个是窗口站级共享资源，
//! 我们耗光 = 同会话所有 GUI 应用一起难受）、**显卡驱动 TDR**。前两条现在都有读数了；
//! 第三条由 Windows 事件 4101 自己留痕，本机现查历史里没有。
//!
//! ## 三条边界
//! - **只在诊断点采样**：5 分钟一格的 `RUNTIME_SNAPSHOT`、一次 HANG、一次分配失败。
//!   每帧每消息的热路径一律不采样（帧读那一格是纯原子加减，不是采样）。
//! - **读不到就写 `-`**，不折成 0：`commit=0MiB` 会被读成"机器还能提交 0 字节"，
//!   而它真实的意思是"这个平台上我没读到"。这是两种完全不同的处置。
//! - **钩子里不许出事**：分配失败钩子跑在 abort 前面，任何 panic/死锁都会把"留痕"变成
//!   二次死亡。这里用的全是非分配的系统调用；写行仍走 [`crate::logging::crash_note`]
//!   那份再入闸（`logging.rs` 的 `NOTE_IN_PROGRESS`）。
//!
//! ## ⚠️ 还差一格，别把这份读数当全貌（本仓 2026-10-15 就定过这条口径）
//! 这里读的是**主进程自己**（工作集/私有提交量）+ 系统级提交余量 + GDI/USER。
//! 而真正吃掉几百 MB 的往往是 WebView2 那棵**子进程**树（renderer / GPU / utility）——
//! 本仓的取证账本写明"内存问题必须测 webview2 子进程，只测主进程＝读错对象"。
//! 2026-12-06 起这条口径在两个桌面平台都落地了：Windows 用进程快照还原 WebView2 树、
//! macOS 用 `proc_listallpids` + `PROC_PIDTASKINFO` 还原 WebKit 树（见 [`child_webview_tree`]），
//! 现场行因此能直接给出"树里有几个进程、一共多少、这段时间烧了多少 CPU"。
//! 仍读不到的只有 Linux/Android：那边没有"我们的 WebView 子进程"这个概念（系统 WebKitGTK），
//! 那两列诚实地写 `-`，不折成 0。

use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Mutex;

/// "没有读数"的原子哨兵。与 [`MemSample`] 里的 `None` 同义，只是缓存那边用原子量存。
const NONE: u64 = u64::MAX;

/// 全系统 top-N 提交量的 N。固定 5：现场行按空白分字段，5 个已经够指认
/// "谁在吃"，再长只会挤占别的字段与日志轮转预算。
pub const TOP_PROCS: usize = 5;
/// 进程名最多保留多少个 UTF-16 单元（`PROCESSENTRY32W::szExeFile` 的前缀）。
/// 32 足够放下 `msedgewebview2.exe` 这类长名，且不引入任何堆分配。
pub const TOP_NAME_UNITS: usize = 32;

/// 一个进程的提交量读数。**全部定长**：分配失败钩子/0MiB 现场也要能采，
/// 不许在这里出现 `String`/`Vec`/`HashMap`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopProc {
    pub pid: u32,
    /// 可执行文件名（UTF-16，0 结尾）。渲染时只保留 ASCII 可打印字符。
    pub name: [u16; TOP_NAME_UNITS],
    /// `PrivateUsage`：该进程计入系统提交电荷的私有提交量。
    pub commit: u64,
    /// `WorkingSetSize`：同一次 `K32GetProcessMemoryInfo` 拿到的常驻工作集。
    pub working_set: u64,
}

impl TopProc {
    const EMPTY: TopProc = TopProc {
        pid: 0,
        name: [0; TOP_NAME_UNITS],
        commit: 0,
        working_set: 0,
    };
}

impl Default for TopProc {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// 全系统 top-N 快照。`len` = 实际入选条数，`read/total` = 读到内存信息的进程数 /
/// 快照里的进程总数（覆盖度，读不到的不许折成 0）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopProcs {
    pub procs: [TopProc; TOP_PROCS],
    pub len: u8,
    pub read: u32,
    pub total: u32,
}

impl TopProcs {
    const EMPTY: TopProcs = TopProcs {
        procs: [TopProc::EMPTY; TOP_PROCS],
        len: 0,
        read: 0,
        total: 0,
    };
}

impl Default for TopProcs {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// 一次采样的结果。**每个字段都是 `Option`**（理由见模块头的第二条边界）。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MemSample {
    /// 本进程当前占用的物理内存（Windows 的 WorkingSetSize；Linux/Android 的 VmRSS）。
    pub working_set: Option<u64>,
    /// 本进程物理内存峰值（macOS 上取 `getrusage.ru_maxrss`，单位是字节）。
    pub peak_working_set: Option<u64>,
    /// 本进程的私有提交量：真正计入系统提交电荷的那一份（Windows `PrivateUsage`、
    /// Linux `VmSwap`+`VmRSS` 的近似、**macOS `ri_phys_footprint`**）。
    /// **内存耗尽型崩溃要看这个，不是看工作集**。
    ///
    /// macOS 上这一列是 Jetsam 判定用的脚印（私有 + 压缩后驻留），语义上最接近
    /// "提交电荷"；它不是页文件口径（macOS 没有页文件上限）。
    pub private_commit: Option<u64>,
    /// 系统还能提交多少（Windows `ullAvailPageFile`；Linux `MemAvailable`+`SwapFree`；
    /// **macOS `(free + inactive + purgeable) × page`** —— 那是能还给应用的可回收页，
    /// 是近似值，不是"提交余量"的原值）。
    /// 这一格归零 ⇒ 任何进程下一个小分配都会失败，包括我们自己那 318 KB。
    pub sys_avail_commit: Option<u64>,
    /// 系统提交上限（Linux 的 `CommitLimit`；Windows 取 `ullTotalPageFile`；
    /// macOS 取 `hw.memsize` —— macOS 没有提交上限，物理内存就是那条线）。
    pub sys_total_commit: Option<u64>,
    /// 系统物理内存使用率（Windows `dwMemoryLoad`；其它平台由总量与可用量算）。
    pub sys_memory_load_pct: Option<u32>,
    /// GDI 对象句柄数与峰值（窗口站配额，Windows 专有）。
    pub gdi_objects: Option<u32>,
    pub peak_gdi_objects: Option<u32>,
    /// USER 对象句柄数与峰值（同上；每扇窗、每个控件都算它）。
    pub user_objects: Option<u32>,
    pub peak_user_objects: Option<u32>,
    /// 本进程当前内核句柄数（不是 GDI/USER 对象；`GetProcessHandleCount`）。
    ///
    /// 2026-12-04 的 tokio `Os { code: 1450 }` 是「系统资源不足」，句柄泄漏与提交量
    /// 耗尽是两条并列的候选死因；只有 GDI/USER 两列时，句柄那一侧是全瞎的。
    pub handles: Option<u32>,
    /// 系统级总句柄数、进程数、线程数（`GetPerformanceInfo`）。
    pub sys_handles: Option<u64>,
    pub sys_procs: Option<u32>,
    pub sys_threads: Option<u32>,
    /// 系统分页池 / 非分页池（字节）。非分页池耗尽是 1450 的另一条典型来源。
    pub paged_bytes: Option<u64>,
    pub nonpaged_bytes: Option<u64>,
    /// 系统当前提交电荷与历史峰值（`GetPerformanceInfo`，字节）。
    /// `avail_commit`/`total_commit` 是页文件口径；这两列才是"实际已经提交了多少"。
    pub sys_commit_used: Option<u64>,
    pub sys_commit_peak: Option<u64>,
    /// 全系统按私有提交量排前 N 的进程。`None` = 没采（非 Windows / 快照失败）；
    /// `Some(len=0, total>0)` = 采到了快照但一个进程的内存信息都没读到（覆盖度会写出来）。
    pub top: Option<TopProcs>,
    /// **我们家那棵 WebView2 树的进程数**（不含自己）—— 真正吃掉几百 MB 的常在这棵树里，
    /// 只读主进程等于读错对象（本仓 2026-10-15 就定过这条口径，见崩溃取证账本）。
    pub tree_procs: Option<u32>,
    /// 那棵树的私有提交量之和（不含自己）。与 `commit` 两列并排看才不会把两边混成一个数。
    pub tree_private_commit: Option<u64>,
    /// **上一次采样以来**整棵子树烧掉的 CPU 毫秒（kernel + user 之和的增量），
    /// 以及那个增量对应的**时间窗**（秒）—— 两者必须一起给，只有一个数算不出占比。
    ///
    /// 这一列是 2026-10-27 那次"渲染层 11 分钟不心跳"的分岔口：
    /// - `tree_cpu=…ms` 跟窗口时长同量级（≈每核 100%）⇒ JS 主线程在空转（卡死循环/死线性的
    ///   正则或布局），进程活着但在烧 CPU；
    /// - `tree_cpu=0ms/<窗口>` ⇒ 这一格里整棵树一个指令都没执行（被挂起，或 `ProcessFailed`
    ///   之后 WebView2 不再驱动它）；
    /// - 只涨一点点（几十毫秒）⇒ 活着且空闲，问题不在这棵树里。
    ///
    /// 三种的修法完全不同，而只看 `tree_procs` 分不开前两种。
    pub tree_cpu_ms: Option<u64>,
    /// `tree_cpu_ms` 那块增量的测量窗口（秒）。没有上一次采样时两列一起是 `-`。
    pub tree_cpu_window_s: Option<u64>,
}

/// 字节 ⇒ MiB。现场行要给**整数**：小数点在按空白分字段的行里没有任何好处，
/// 而 MiB 这个量级足够判"是不是几个 GB"。
fn mib(bytes: u64) -> u64 {
    bytes / (1024 * 1024)
}

/// 一列的渲染：有值给 `<k>=<MiB>MiB`，没值给 `<k>=-`。**列集合恒定**，
/// 这样读日志的人（和任何解析它的脚本）不会把"这一列没出现"误读成"这一列是 0"。
fn write_mib(out: &mut impl std::fmt::Write, k: &str, v: Option<u64>) -> std::fmt::Result {
    out.write_str(k)?;
    out.write_char('=')?;
    match v {
        Some(b) => write!(out, "{}MiB", mib(b)),
        None => out.write_str("-"),
    }
}

/// 子树 CPU 那一列：增量**和它的窗口**一起给，缺一次采样就整列 `-`。
///
/// 为什么不拆成两列：`tree_cpu=1500ms` 单独摆在那里，读的人必须去翻上一条同码日志的时间戳
/// 才知道这是 30 秒里烧的（＝卡死）还是 5 分钟里烧的（＝空闲）。窗口就在同一个字段里，
/// 现场一眼能算出占比。
fn write_cpu(
    out: &mut impl std::fmt::Write,
    ms: Option<u64>,
    window_s: Option<u64>,
) -> std::fmt::Result {
    out.write_str("tree_cpu=")?;
    match (ms, window_s) {
        (Some(m), Some(w)) => write!(out, "{m}ms/{w}s"),
        // 增量有、窗口没有：正常接线走不到这里（两列同源于上一次采样），但宁可明写未知，
        // 也不要悄悄把窗口当 0 —— `0s` 会把任何增量都算成无穷大的占比。
        (Some(m), None) => write!(out, "{m}ms/-s"),
        (None, _) => out.write_str("-"),
    }
}

fn write_count(out: &mut impl std::fmt::Write, k: &str, v: Option<u32>) -> std::fmt::Result {
    out.write_str(k)?;
    out.write_char('=')?;
    match v {
        Some(n) => write!(out, "{n}"),
        None => out.write_str("-"),
    }
}

fn write_count64(out: &mut impl std::fmt::Write, k: &str, v: Option<u64>) -> std::fmt::Result {
    out.write_str(k)?;
    out.write_char('=')?;
    match v {
        Some(n) => write!(out, "{n}"),
        None => out.write_str("-"),
    }
}

/// 进程名渲染：只留 ASCII 可打印字符，空白折成 `_`。现场行按空白分字段，
/// 一个带空格的 exe 名会把 `top=` 切成两列，后续解析全错位。
fn write_top_name(
    out: &mut impl std::fmt::Write,
    name: &[u16; TOP_NAME_UNITS],
) -> std::fmt::Result {
    let mut any = false;
    for &u in name {
        if u == 0 {
            break;
        }
        any = true;
        let c = char::from_u32(u as u32).unwrap_or('?');
        if c.is_ascii_graphic() {
            out.write_char(c)?;
        } else {
            out.write_char('_')?;
        }
    }
    if !any {
        out.write_char('-')?;
    }
    Ok(())
}

/// `top=name/pid:commitMiB/wsMiB,...`；没有快照时 `top=-`。
fn write_top(out: &mut impl std::fmt::Write, top: Option<TopProcs>) -> std::fmt::Result {
    out.write_str("top=")?;
    let Some(t) = top else {
        return out.write_str("-");
    };
    if t.len == 0 {
        return out.write_str("-");
    }
    for (i, p) in t.procs.iter().take(t.len as usize).enumerate() {
        if i > 0 {
            out.write_char(',')?;
        }
        write_top_name(out, &p.name)?;
        write!(
            out,
            "/{}:{}MiB/{}MiB",
            p.pid,
            mib(p.commit),
            mib(p.working_set)
        )?;
    }
    Ok(())
}

/// 覆盖度：读到内存信息的进程数 / 快照里的进程总数。没采过就是 `-`。
fn write_top_cov(out: &mut impl std::fmt::Write, top: Option<TopProcs>) -> std::fmt::Result {
    out.write_str("top_cov=")?;
    match top {
        Some(t) => write!(out, "{}/{}", t.read, t.total),
        None => out.write_str("-"),
    }
}

#[cfg(test)]
fn column_top(top: Option<TopProcs>) -> String {
    let mut s = String::new();
    let _ = write_top(&mut s, top);
    s
}

#[cfg(test)]
fn column_top_cov(top: Option<TopProcs>) -> String {
    let mut s = String::new();
    let _ = write_top_cov(&mut s, top);
    s
}

#[cfg(test)]
fn column_cpu(ms: Option<u64>, window_s: Option<u64>) -> String {
    let mut s = String::new();
    let _ = write_cpu(&mut s, ms, window_s);
    s
}

impl MemSample {
    /// 这一格里**至少有一个**读数吗（钩子据此决定用新采样还是退回缓存）。
    pub fn has_any(&self) -> bool {
        self.working_set.is_some()
            || self.peak_working_set.is_some()
            || self.private_commit.is_some()
            || self.sys_avail_commit.is_some()
            || self.sys_total_commit.is_some()
            || self.sys_memory_load_pct.is_some()
            || self.gdi_objects.is_some()
            || self.user_objects.is_some()
            || self.handles.is_some()
            || self.sys_handles.is_some()
            || self.sys_procs.is_some()
            || self.sys_threads.is_some()
            || self.paged_bytes.is_some()
            || self.nonpaged_bytes.is_some()
            || self.sys_commit_used.is_some()
            || self.sys_commit_peak.is_some()
            || self.top.is_some()
    }

    /// 只有**样本列**的那半行（不含帧读仪表）。
    ///
    /// 为什么单独拆出来：仪表列在没有帧在读时本来就该是 `0`（那是真值），而样本列缺读数时
    /// 必须是 `-`。两半混在一起，"不许折成 0"这条断言就只能靠测试并发顺序才成立 ——
    /// 那是量具自己造出来的假红。
    #[cfg(test)]
    pub fn fields_line(&self) -> String {
        let mut s = String::new();
        let _ = self.write_fields(&mut s);
        s
    }

    /// 不分配地写样本列。分配失败钩子用固定栈缓冲接这一支；
    /// 正常路径仍走 `fields_line()`（内部也是这个 writer，只是外面包了 String）。
    pub fn write_fields(&self, out: &mut impl std::fmt::Write) -> std::fmt::Result {
        write_mib(out, "ws", self.working_set)?;
        out.write_char(' ')?;
        write_mib(out, "peak_ws", self.peak_working_set)?;
        out.write_char(' ')?;
        write_mib(out, "commit", self.private_commit)?;
        out.write_char(' ')?;
        write_mib(out, "avail_commit", self.sys_avail_commit)?;
        out.write_char(' ')?;
        write_mib(out, "total_commit", self.sys_total_commit)?;
        out.write_char(' ')?;
        out.write_str("load=")?;
        match self.sys_memory_load_pct {
            Some(p) => write!(out, "{p}%")?,
            None => out.write_str("-")?,
        }
        out.write_char(' ')?;
        write_count(out, "gdi", self.gdi_objects)?;
        out.write_char(' ')?;
        write_count(out, "peak_gdi", self.peak_gdi_objects)?;
        out.write_char(' ')?;
        write_count(out, "user", self.user_objects)?;
        out.write_char(' ')?;
        write_count(out, "peak_user", self.peak_user_objects)?;
        out.write_char(' ')?;
        write_count(out, "handles", self.handles)?;
        out.write_char(' ')?;
        write_count64(out, "sys_handles", self.sys_handles)?;
        out.write_char(' ')?;
        write_count(out, "sys_procs", self.sys_procs)?;
        out.write_char(' ')?;
        write_count(out, "sys_threads", self.sys_threads)?;
        out.write_char(' ')?;
        write_mib(out, "paged", self.paged_bytes)?;
        out.write_char(' ')?;
        write_mib(out, "nonpaged", self.nonpaged_bytes)?;
        out.write_char(' ')?;
        write_mib(out, "commit_used", self.sys_commit_used)?;
        out.write_char(' ')?;
        write_mib(out, "commit_peak", self.sys_commit_peak)?;
        out.write_char(' ')?;
        write_top(out, self.top)?;
        out.write_char(' ')?;
        write_top_cov(out, self.top)?;
        out.write_char(' ')?;
        write_count(out, "tree_procs", self.tree_procs)?;
        out.write_char(' ')?;
        write_mib(out, "tree_commit", self.tree_private_commit)?;
        out.write_char(' ')?;
        write_cpu(out, self.tree_cpu_ms, self.tree_cpu_window_s)
    }

    /// 渲染成一行短字段（不带换行；调用方把它拼进自己那条日志/现场行）。
    ///
    /// 纯函数、不碰进程 ⇒ 它的形状有真值表（见本模块末尾的测试），不需要真把进程搞大。
    pub fn line(&self) -> String {
        let mut s = String::new();
        let _ = self.write_line(&mut s);
        s
    }

    /// 不分配地写完整现场行（样本列 + 帧读仪表 + 近期大分配）。
    /// 分配失败钩子用固定栈缓冲接这一支；正常路径走 `line()`。
    pub fn write_line(&self, out: &mut impl std::fmt::Write) -> std::fmt::Result {
        self.write_fields(out)?;
        out.write_char(' ')?;
        write_frame_read(out)?;
        out.write_char(' ')?;
        write_big_alloc(out)
    }
}

// ==================== 上一格读数缓存（给钩子与看门狗用）====================

/// 缓存的是**分量**而不是整行：钩子里重新渲染一次不依赖任何堆上的旧字符串，
/// 也不会在采样失败时把上一次的值当成这一次的。
static C_WS: AtomicU64 = AtomicU64::new(NONE);
static C_COMMIT: AtomicU64 = AtomicU64::new(NONE);
static C_AVAIL: AtomicU64 = AtomicU64::new(NONE);
static C_GDI: AtomicU64 = AtomicU64::new(NONE);
static C_USER: AtomicU64 = AtomicU64::new(NONE);
static C_HANDLES: AtomicU64 = AtomicU64::new(NONE);
static C_SYS_HANDLES: AtomicU64 = AtomicU64::new(NONE);
static C_SYS_PROCS: AtomicU64 = AtomicU64::new(NONE);
static C_SYS_THREADS: AtomicU64 = AtomicU64::new(NONE);
static C_PAGED: AtomicU64 = AtomicU64::new(NONE);
static C_NONPAGED: AtomicU64 = AtomicU64::new(NONE);
static C_COMMIT_USED: AtomicU64 = AtomicU64::new(NONE);
static C_COMMIT_PEAK: AtomicU64 = AtomicU64::new(NONE);
/// top-N 是定长结构，缓存在 `Mutex` 里；分配失败钩子读它时用 `try_lock`，
/// 拿不到就写 `top=busy`（绝不阻塞在临死前的采样路径上）。
static C_TOP: Mutex<Option<TopProcs>> = Mutex::new(None);
static C_TOP_AT: AtomicI64 = AtomicI64::new(-1);
/// 上一次成功采样的时刻（`crate::logging::now_ms`）；负数 = 从来没成功过。
static C_AT: AtomicI64 = AtomicI64::new(-1);
/// 上一次采样的子树 CPU 总时长（100ns）。`NONE` = 还没采过 ⇒ 第一格 `tree_cpu=-`。
static TREE_CPU_LAST: AtomicU64 = AtomicU64::new(NONE);
/// 上一次采到子树 CPU 的时刻（ms），和 `tree_cpu` 的窗口一起渲染。与 `TREE_CPU_LAST`
/// 同生同死（同一格里成对读写），所以不需要额外的同步。
static TREE_CPU_AT: AtomicI64 = AtomicI64::new(-1);

/// 存下这一格，供不能再采样的场合（分配失败钩子）读。
///
/// **一条统一策略：有读数才覆盖，一条都没有就整格不动**（包括时间戳）。
/// 反过来的写法有两种坏读法：① 把没有的列写成 `NONE` ⇒ 一次平台失败就**擦掉上一次的好读数**；
/// ② 照常盖时间戳 ⇒ 现场里出现 `cached_age=0s` 而每列都是 `-`，
/// 读的人会把"刚试着采、什么都没采到"当成"刚采到的是 0"。同一模块头的第二条边界说的就是这件事。
pub fn remember(sample: &MemSample) {
    if !sample.has_any() {
        return;
    }
    let put = |slot: &AtomicU64, v: Option<u64>| {
        if let Some(n) = v {
            slot.store(n, Ordering::Relaxed);
        }
    };
    put(&C_WS, sample.working_set);
    put(&C_COMMIT, sample.private_commit);
    put(&C_AVAIL, sample.sys_avail_commit);
    put(&C_GDI, sample.gdi_objects.map(|n| n as u64));
    put(&C_USER, sample.user_objects.map(|n| n as u64));
    put(&C_HANDLES, sample.handles.map(|n| n as u64));
    put(&C_SYS_HANDLES, sample.sys_handles);
    put(&C_SYS_PROCS, sample.sys_procs.map(|n| n as u64));
    put(&C_SYS_THREADS, sample.sys_threads.map(|n| n as u64));
    put(&C_PAGED, sample.paged_bytes);
    put(&C_NONPAGED, sample.nonpaged_bytes);
    put(&C_COMMIT_USED, sample.sys_commit_used);
    put(&C_COMMIT_PEAK, sample.sys_commit_peak);
    // top 只在"真的读到至少一个进程"时覆盖：快照成功但全读不到（len=0）时保留上一格，
    // 否则一次 0MiB 时刻的权限失败会把 5 分钟前的好证据擦成空。
    if let Some(top) = sample.top {
        if top.len > 0 {
            if let Ok(mut slot) = C_TOP.lock() {
                *slot = Some(top);
                C_TOP_AT.store(crate::logging::now_ms(), Ordering::Relaxed);
            }
        }
    }
    C_AT.store(crate::logging::now_ms(), Ordering::Relaxed);
}

/// 上一次缓存的读数 + 它已经过期多久。
///
/// 为什么要有"过期多久"：分配失败钩子里再采一次是安全的（这几个调用都不分配），
/// 但万一平台读不到，退到的就是**五分钟前那一格** —— 把年龄写出来，看现场的人不会
/// 把旧值当成"崩的那一刻"。
#[cfg(test)]
pub fn cached_line() -> String {
    let mut s = String::new();
    let _ = write_cached(&mut s);
    s
}

/// 不分配地写"缓存读数 + 两个年龄"；分配失败钩子用固定栈缓冲接这一支。
pub fn write_cached(out: &mut impl std::fmt::Write) -> std::fmt::Result {
    let (sample, age_ms, top_age_ms) = read_cached();
    sample.write_line(out)?;
    out.write_char(' ')?;
    out.write_str("cached_age=")?;
    match age_ms {
        Some(ms) => write!(out, "{}s", ms / 1000)?,
        None => out.write_str("-")?,
    }
    out.write_char(' ')?;
    out.write_str("top_age=")?;
    match top_age_ms {
        Some(ms) => write!(out, "{}s", ms / 1000),
        None => out.write_str("-"),
    }
}

fn read_cached() -> (MemSample, Option<i64>, Option<i64>) {
    let read = |v: u64| -> Option<u64> {
        if v == NONE {
            None
        } else {
            Some(v)
        }
    };
    let age_ms = {
        let at = C_AT.load(Ordering::Relaxed);
        if at < 0 {
            None
        } else {
            Some((crate::logging::now_ms() - at).max(0))
        }
    };
    // 分配失败钩子不能阻塞在 top 的锁上：拿不到就明写 `top_age=busy`，
    // 不把"锁被占着"伪装成"没采过"。
    let (top, top_age_ms) = match C_TOP.try_lock() {
        Ok(g) => {
            let at = C_TOP_AT.load(Ordering::Relaxed);
            let age = if at < 0 {
                None
            } else {
                Some((crate::logging::now_ms() - at).max(0))
            };
            (*g, age)
        }
        Err(_) => (None, None),
    };
    let sample = MemSample {
        working_set: read(C_WS.load(Ordering::Relaxed)),
        private_commit: read(C_COMMIT.load(Ordering::Relaxed)),
        sys_avail_commit: read(C_AVAIL.load(Ordering::Relaxed)),
        gdi_objects: read(C_GDI.load(Ordering::Relaxed)).map(|n| n as u32),
        user_objects: read(C_USER.load(Ordering::Relaxed)).map(|n| n as u32),
        handles: read(C_HANDLES.load(Ordering::Relaxed)).map(|n| n as u32),
        sys_handles: read(C_SYS_HANDLES.load(Ordering::Relaxed)),
        sys_procs: read(C_SYS_PROCS.load(Ordering::Relaxed)).map(|n| n as u32),
        sys_threads: read(C_SYS_THREADS.load(Ordering::Relaxed)).map(|n| n as u32),
        paged_bytes: read(C_PAGED.load(Ordering::Relaxed)),
        nonpaged_bytes: read(C_NONPAGED.load(Ordering::Relaxed)),
        sys_commit_used: read(C_COMMIT_USED.load(Ordering::Relaxed)),
        sys_commit_peak: read(C_COMMIT_PEAK.load(Ordering::Relaxed)),
        top,
        ..Default::default()
    };
    (sample, age_ms, top_age_ms)
}

// ==================== 帧读取聚合仪表（本次唯一与热路径有关的一格）====================

/// **正在被读进内存的帧体字节数**（所有连接合计）与它的历史峰值。
///
/// 为什么钉这一格：入站最多 `MAX_INBOUND_CONNECTIONS = 128` 条（`state.rs`），每条认证后
/// 单帧上限 `MAX_FRAME = 64 MiB`（`protocol.rs`），而**跨连接没有任何按字节的预算**
/// （现搜 `acquire_many` 全仓 0 命中；三张 Semaphore 全按"条数"）。理论天花板
/// `128 × 64 MiB = 8 GiB` —— 本仓自己的一条测试注释就写过这个数
/// （`lib_source_view_tests.rs` 的 P2-03），但它只用来钉"别按声明长度一次性预分配"，
/// 没人管"同时有几条真在读"。而最大**合法**帧只有 ~1.5 MB（`GROUP_HISTORY_PAGE_MAX_BYTES`）。
///
/// ⚠️ 这一格**只计量，不拒绝**。负责人 2026-10-26 的拍板是"先补读数，再动手"：
/// 先看真实聚合值是不是那一大块，再决定准入闸给多大 —— 现在就加闸等于在没有读数的情况下
/// 改传输语义。
///
/// ⚠️ 覆盖范围也别读成全貌：它量的是**经 `transport::tcp::read_bytes_capped` 的帧读**
/// （入站接受与本机主动拨出都走这一支）。中继解封器那处同形状增长
/// （`transport/relay_seal.rs` 把内层帧体累进 `self.frame`，上限同样是 `MAX_FRAME`）
/// **还没有接进来** —— 它是流式解析器，守卫得挂在结构体字段上，记进了下一批。
/// 所以 `frame_read` 是**下限**：它涨了说明一定有人在读大帧；它不涨不证明聚合不存在。
static FRAME_READ_BYTES: AtomicU64 = AtomicU64::new(0);

/// **测试专用**：帧预算行为的互斥闸（`#[cfg(test)]`，生产零影响）。
///
/// 为什么必须有：全局预算是**整个测试进程共享**的一个原子量。预算行为用例要把它顶满
/// （或改小）才能测「超限拒收」，而并行测试里的帧读取（64MiB 往返那几条）会撞上被占满
/// 的预算集体误炸——Windows 上 2026-11-23 实测四条 tcp/relay 用例因此假红。
/// 预算用例先拿闸 ⇒ 独占计数器；其它帧读取用例也先拿闸 ⇒ 排队等它归还，两不干扰。
#[cfg(test)]
pub static BUDGET_TEST_GATE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 拿帧预算测试闸（异步测试用）：整段测试持有，跨 await 也安全（tokio 闸就是为此）。
#[cfg(test)]
pub async fn budget_test_gate_async() -> tokio::sync::MutexGuard<'static, ()> {
    BUDGET_TEST_GATE.lock().await
}

/// 拿帧预算测试闸（同步测试用）：`#[test]` 里不在异步上下文，blocking_lock 合法。
#[cfg(test)]
pub fn budget_test_gate_blocking() -> tokio::sync::MutexGuard<'static, ()> {
    BUDGET_TEST_GATE.blocking_lock()
}
static FRAME_READ_PEAK: AtomicU64 = AtomicU64::new(0);
/// 同时在被读着的**帧数** —— 聚合字节 = 这一格 × 各帧声明长度的那个乘数，缺了它
/// `frame_read` 一个数分不清"一条大帧"与"一百条中帧"。
static FRAME_READ_COUNT: AtomicU64 = AtomicU64::new(0);

/// 一帧的读取守卫。**RAII 是这里唯一正确的形状**：`read_bytes_capped` 有三条出口
/// （成功、长度不符、`read_exact` 出错），手写三条 `fetch_sub` 迟早漏一条，
/// 而漏一次就是永久虚高的仪表 —— 那比没有仪表更坏。
pub struct FrameReadGauge {
    bytes: u64,
}

impl FrameReadGauge {
    pub fn new(bytes: u64) -> Self {
        FRAME_READ_COUNT.fetch_add(1, Ordering::Relaxed);
        let now = FRAME_READ_BYTES.fetch_add(bytes, Ordering::Relaxed) + bytes;
        FRAME_READ_PEAK.fetch_max(now, Ordering::Relaxed);
        Self { bytes }
    }
}

impl Drop for FrameReadGauge {
    fn drop(&mut self) {
        FRAME_READ_BYTES.fetch_sub(self.bytes, Ordering::Relaxed);
        FRAME_READ_COUNT.fetch_sub(1, Ordering::Relaxed);
    }
}

/// 当前/峰值的渲染，拼进 `MemSample::line()` 与任何现场行。
fn write_frame_read(out: &mut impl std::fmt::Write) -> std::fmt::Result {
    write!(
        out,
        "frame_read={}MiB frame_read_peak={}MiB frames_reading={}",
        // 走下面那两个出口而不是直接读静态量：出口本身由此成为生产码的一部分
        // （`mod mem_diag` 是私有的，只被测试用到的 `pub fn` 会在 `-D warnings` 下算 dead_code）。
        mib(frame_read_bytes()),
        mib(frame_read_peak()),
        // 当前有多少帧正被读着 = 聚合值的那个"乘数"。
        FRAME_READ_COUNT.load(Ordering::Relaxed)
    )
}

/// 全仓入站帧**聚合**驻留上限（2026-10-29 负责人拍板：「加全局限额」）。
///
/// 口径 = 当前在途帧字节（`frame_read_bytes()`，按**声明长度**预约）+ 本帧声明长度。
/// 为什么必须有：`MAX_INBOUND_CONNECTIONS(128) × MAX_FRAME(64 MiB)` 的乘积 ≈ 8 GiB，
/// 而 release 是 `panic = "abort"` ⇒ 真撞上就是"整个应用无声消失"，日志里连 panic 都没有
/// （10-21 那次 `重分配失败：请求 326350 字节` 就是这一族）。
///
/// 1 GiB 的选择：正常收发（256 KiB 分片、单帧远小于 64 MiB）离它有两三个数量级；
/// 只有"十几条连接同时声明 64 MiB 大帧"这种极端并发才会碰到。碰到时**拒掉那一帧**
/// （对端按协议错误重试），而不是让进程被分配器打死。
pub const INBOUND_FRAME_BUDGET_BYTES: u64 = 1024 * 1024 * 1024;

/// 这一帧还能不能进来（纯函数，可单测）：在途 + 本帧不得超过全局预算。
pub fn frame_budget_allows(current_in_flight: u64, declared: u64, budget: u64) -> bool {
    current_in_flight.saturating_add(declared) <= budget
}

pub fn frame_read_bytes() -> u64 {
    FRAME_READ_BYTES.load(Ordering::Relaxed)
}

pub fn frame_read_peak() -> u64 {
    FRAME_READ_PEAK.load(Ordering::Relaxed)
}

// ==================== 大分配记账（"崩之前在干什么"）====================

/// 多高算"大"。8 MiB 这个数不是随手取的：它是本仓里**合法流量**的上量级门槛
/// （群历史一页 1.5 MB、文件分片 342 KB 都在下面），而真正能把提交内存顶爆的
/// 一次动作（导出全库、64 MiB 级帧、整包更新）都在上面。低于这条线的不记 ——
/// 环只有 12 格，被小动作挤满就等于没有现场。
pub const BIG_ALLOC_BYTES: u64 = 8 * 1024 * 1024;

/// 环的容量。**有界是这条通道存在的前提**：一个"只增"的诊断缓冲会在长跑里
/// 变成它正要查的那个洞（本仓在 `diag_fold` 表上为这个付过一次学费，见 `logging.rs`）。
const BIG_ALLOC_RING: usize = 12;

/// `(时刻, 出生地, 字节)`。
type BigAlloc = (i64, &'static str, u64);

/// 定长环：`slots` 本身就是全部存储，`head` 指向下一格，`len` 是已填格数。
///
/// 为什么不是 `Vec`（2026-12-05 复审）：`note_big_alloc` 会**持有这把锁**调 `Vec::push`；
/// 环满扩容要走分配器钩子，钩子里的 [`write_big_alloc`] 再 `lock()` 同一把不可重入锁
/// ⇒ 同一线程永久阻塞（既卡死发布线程，也把现场通道一起冻住）。
/// 定长数组写入零分配；读侧再用 `try_lock` 兜底，拿不到锁就写 `big=busy`。
struct BigAllocRing {
    slots: [Option<BigAlloc>; BIG_ALLOC_RING],
    head: usize,
    len: usize,
}

impl BigAllocRing {
    const fn new() -> Self {
        Self {
            slots: [None; BIG_ALLOC_RING],
            head: 0,
            len: 0,
        }
    }

    /// 写一格并推进头指针；满环时覆盖最旧那格。
    fn push(&mut self, now_ms: i64, at: &'static str, bytes: u64) {
        self.slots[self.head] = Some((now_ms, at, bytes));
        self.head = (self.head + 1) % BIG_ALLOC_RING;
        if self.len < BIG_ALLOC_RING {
            self.len += 1;
        }
    }

    /// 从新到旧遍历（渲染与判据共用这一种顺序）。
    fn newest_first(&self) -> impl Iterator<Item = &BigAlloc> + '_ {
        (0..self.len).filter_map(move |i| {
            let idx = (self.head + BIG_ALLOC_RING - 1 - i) % BIG_ALLOC_RING;
            self.slots[idx].as_ref()
        })
    }
}

static BIG_ALLOCS: std::sync::Mutex<BigAllocRing> = std::sync::Mutex::new(BigAllocRing::new());

/// 环的渲染（同样是为了可测：`big_alloc_line` 只做"取全局 + 交给这里"）。
#[cfg(test)]
fn ring_render(now_ms: i64, ring: &BigAllocRing) -> String {
    let mut s = String::new();
    let _ = write_ring_render(&mut s, now_ms, ring);
    s
}

fn write_ring_render(
    out: &mut impl std::fmt::Write,
    now_ms: i64,
    ring: &BigAllocRing,
) -> std::fmt::Result {
    if ring.len == 0 {
        return out.write_str("big=-");
    }
    out.write_str("big=")?;
    for (i, (ts, at, bytes)) in ring.newest_first().enumerate() {
        if i > 0 {
            out.write_char(',')?;
        }
        write!(
            out,
            "{at}:{}MiB/{}s",
            mib(*bytes),
            (now_ms - *ts).max(0) / 1000
        )?;
    }
    Ok(())
}

/// 记一笔"我正要/刚刚拿走这么大一块"。低于阈值的直接丢掉（理由见 `BIG_ALLOC_BYTES`）。
///
/// 只在**已知会很大**的那几处调用（导出、整包更新、大帧读、中继内层帧、群历史一页），
/// 不给通用分配器记账 —— 给每一次分配记账本身就是新的开销与新的噪声。
pub fn note_big_alloc(at: &'static str, bytes: u64) {
    if bytes < BIG_ALLOC_BYTES {
        return;
    }
    let mut ring = BIG_ALLOCS.lock().unwrap_or_else(|e| e.into_inner());
    ring.push(crate::logging::now_ms(), at, bytes);
}

/// 环里最近的几笔，渲染成一格字段（没有记录给 `big=-`，给空串会被读成"没分配过"）。
///
/// 每笔带**年龄（秒）**：现场里"5 秒前的导出"和"40 分钟前的导出"是两种结论 ——
/// 前者指着崩溃，后者只是这台机器开过一次导出。
#[cfg(test)]
pub fn big_alloc_line() -> String {
    let mut s = String::new();
    let _ = write_big_alloc(&mut s);
    s
}

fn write_big_alloc(out: &mut impl std::fmt::Write) -> std::fmt::Result {
    let now = crate::logging::now_ms();
    // **绝不 `lock()`**：这函数会被分配器钩子间接调到，而 `note_big_alloc` 可能正握着锁。
    // 拿不到就写 `big=busy`（"这次没读到"必须与"没记过"分开）。
    match BIG_ALLOCS.try_lock() {
        Ok(ring) => write_ring_render(out, now, &ring),
        Err(std::sync::TryLockError::Poisoned(poisoned)) => {
            write_ring_render(out, now, &poisoned.into_inner())
        }
        Err(std::sync::TryLockError::WouldBlock) => out.write_str("big=busy"),
    }
}

// ==================== WebView2 子进程树（"读主进程＝读错对象"那格）====================

/// 从 `pid → 父 pid` 表里算出**以 `me` 为根的整棵树**（含 `me`）。
///
/// 为什么单独做成纯函数：Windows 那边只是把 Toolhelp 的快照喂进来，"谁算我们家的进程"
/// 才是会错的地方 —— WebView2 的 browser 进程是**我们**的子进程，而 renderer/GPU/工具进程
/// 是那个 browser 进程的子孙 ⇒ 只按直接父子或只按进程名都会漏。
/// 纯函数有真值表，跨平台都能测（本仓在 mac 上写、Windows 上跑的那类判据都这个形状）。
///
/// 环（A→B→A）必须能终止：`th32ParentProcessID` 来自系统快照，我们不信它一定无环。
// 只有 Windows / macOS 那两条分支真的遍历进程快照；Linux 上这函数只被测试用 ⇒ 不加这句，
// `cargo clippy -D warnings` 会在 lib 目标上报 dead_code（`--all-targets` 看得见测试，lib 看不见）。
#[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
pub fn subtree_pids(parent_of: &std::collections::HashMap<u32, u32>, me: u32) -> Vec<u32> {
    let mut children: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for (pid, parent) in parent_of {
        children.entry(*parent).or_default().push(*pid);
    }
    let mut out = vec![me];
    let mut seen: std::collections::HashSet<u32> = std::collections::HashSet::new();
    seen.insert(me);
    let mut stack = vec![me];
    while let Some(pid) = stack.pop() {
        if let Some(kids) = children.get(&pid) {
            for k in kids {
                // `seen` 既防重复入栈，也在父链成环时保证这一圈一定收口。
                if seen.insert(*k) {
                    out.push(*k);
                    stack.push(*k);
                }
            }
        }
    }
    out
}

/// 两次采样的 CPU 总时长差（100ns 单位 ⇒ 出毫秒）。
///
/// 三种情况都必须分得开：**第一次采样**（没有上一次 ⇒ `None`，不许冒充 0，
/// 0 会被读成"这 5 分钟它一点 CPU 都没烧"＝指向挂起）；**正常增量**；
/// 以及**变小了**（子进程死掉重开、或树换了一批新进程 ⇒ 计数器归零，这一格报 0 是诚实的）。
fn cpu_delta_ms(prev_100ns: Option<u64>, now_100ns: u64) -> Option<u64> {
    prev_100ns.map(|p| now_100ns.saturating_sub(p) / 10_000)
}

/// 把每格的 `(kernel_100ns, user_100ns, 这一格拿到了吗)` 折成一个总数。
///
/// **任何一个子进程读不到 ⇒ 整格未知（`None`），而不是把缺的那格当 0。**
/// 这一列唯一要分开的两件事是"挂起（0）"与"卡住（≈窗口时长）"，而一个假的 0 会直接把
/// 读的人送到"挂起"那一侧 —— 指认错方向比"这一格没证据"贵得多（本仓"折叠方向按代价定"那条规矩）。
/// 空集合也是 `None`：没有可数的孩子就没有证据。
// 与 `subtree_pids` 同一格道理：只有 Windows / macOS 那两条分支真的在汇总子树，
// 其它平台上这个纯函数只被测试用 ⇒ 不加这句，lib 目标的 clippy 会报 dead_code。
#[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
fn fold_tree_cpu(readings: &[(u64, u64, bool)]) -> Option<u64> {
    if readings.is_empty() {
        return None;
    }
    let mut total = 0u64;
    for (kernel, user, ok) in readings {
        if !ok {
            return None;
        }
        total += kernel + user;
    }
    Some(total)
}

/// 我们家那棵 WebView2 树的（进程数, 私有提交量之和, CPU 总时长 100ns）。拿不到 ⇒ `None`。
/// 第三个元素自己也是 `Option`：提交量数得出来、CPU 却有一格读不到，是完全可能的两种结局。
#[cfg(target_os = "windows")]
pub fn child_webview_tree() -> Option<(u32, u64, Option<u64>)> {
    use std::collections::HashMap;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let me = std::process::id();
    let mut parent_of: HashMap<u32, u32> = HashMap::new();
    // SAFETY: 快照句柄用完即关；`PROCESSENTRY32W` 先置 `dwSize` 再交给 First/Next
    // （不设是 WinAPI 的的经典坑：First 直接返回 FALSE）。
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) == 1 {
            loop {
                parent_of.insert(entry.th32ProcessID, entry.th32ParentProcessID);
                if Process32NextW(snap, &mut entry) != 1 {
                    break;
                }
            }
        }
        CloseHandle(snap);

        let tree = subtree_pids(&parent_of, me);
        let mut procs = 0u32;
        let mut bytes = 0u64;
        // 树里每一个孩子都记一笔，**问不到的那笔也进表**（`ok=false`）：
        // "少问了一个进程"与"问到了、它确实是 0"在 CPU 这列上是两种结论（见 [`fold_tree_cpu`]）。
        let mut readings: Vec<(u64, u64, bool)> = Vec::new();
        for pid in tree.iter().skip(1) {
            // 只统计**子孙**（我们自己的私有提交量在 `commit` 那一列里，加进来会双计）。
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, *pid);
            if h.is_null() {
                // 权限不够或进程刚退：提交量那一列跳过它（不虚报），CPU 那一列标成"没证据"。
                readings.push((0, 0, false));
                continue;
            }
            let mut pmc: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
            pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            if K32GetProcessMemoryInfo(
                h,
                &mut pmc as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                pmc.cb,
            ) == 1
            {
                procs += 1;
                bytes += pmc.PrivateUsage as u64;
                // CPU 时长要单独问一次：它才是"这个子进程是在算，还是根本没在跑"的读数。
                let mut ct = FILETIME {
                    dwLowDateTime: 0,
                    dwHighDateTime: 0,
                };
                let mut et = ct;
                let mut kt = ct;
                let mut ut = ct;
                if GetProcessTimes(h, &mut ct, &mut et, &mut kt, &mut ut) == 1 {
                    let to_ns =
                        |f: &FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
                    readings.push((to_ns(&kt), to_ns(&ut), true));
                } else {
                    readings.push((0, 0, false));
                }
            } else {
                // 连内存信息都没问到 ⇒ CPU 更无从问起，同样标"没证据"。
                readings.push((0, 0, false));
            }
            CloseHandle(h);
        }
        if procs == 0 {
            return None;
        }
        Some((procs, bytes, fold_tree_cpu(&readings)))
    }
}

/// macOS：WKWebView 的 WebContent / Networking / GPU 是**我们的子进程**（XPC 拉起，
/// 父进程仍是应用本身），所以可以按 ppid 还原同一棵树。
///
/// 与 Windows 那支的两处口径差异：
/// - 字节列是**常驻**之和（`pti_resident_size`），不是 `PrivateUsage`：macOS 拿不到
///   别的进程的私有提交电荷（除非有 entitlement）。判"树在长肉"够用，判"计入提交"不够。
/// - CPU 是 `pti_total_user/system` 的**纳秒**，×10 折成与 Windows 一致的 100ns 单位后
///   再走同一个 [`fold_tree_cpu`]；这样上层的 `cpu_delta_ms` 不需要第二份换算。
#[cfg(target_os = "macos")]
pub fn child_webview_tree() -> Option<(u32, u64, Option<u64>)> {
    use std::collections::HashMap;

    let me = std::process::id();
    let pids = macos::all_pids()?;
    let mut parent_of: HashMap<u32, u32> = HashMap::with_capacity(pids.len());
    for pid in pids {
        if let Some((ppid, _, _)) = macos::bsd_info(pid) {
            parent_of.insert(pid, ppid);
        }
    }
    let tree = subtree_pids(&parent_of, me);
    let mut procs = 0u32;
    let mut bytes = 0u64;
    // 与 Windows 同一条折叠规则：**问不到的也进表**（`ok=false`），
    // 让 `fold_tree_cpu` 把"缺证据"折成 `None` 而不是 0。
    let mut readings: Vec<(u64, u64, bool)> = Vec::new();
    for pid in tree.iter().skip(1) {
        match macos::task_info_of(*pid) {
            Some((resident, cpu_ns)) => {
                procs += 1;
                bytes = bytes.saturating_add(resident);
                readings.push((0, cpu_ns.saturating_mul(10), true));
            }
            None => readings.push((0, 0, false)),
        }
    }
    if procs == 0 {
        return None;
    }
    Some((procs, bytes, fold_tree_cpu(&readings)))
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn child_webview_tree() -> Option<(u32, u64, Option<u64>)> {
    // Linux 上这里没有"我们家的 WebView 树"可数（Tauri 用的是系统 WebKitGTK，
    // 它的页面进程不是我们的子进程）⇒ 明写读不到，不用 0 冒充。
    None
}

/// 提交压力阈值：系统还能提交的量低于这一格，就值得在崩之前先留一行而不是等 5 分钟。
/// 512 MiB 的选择依据：本机最大的那类合法单块（导出、整包更新、大帧）都在这个量级之下，
/// 低于它就意味着"下一次像样的分配随时会失败"——那正是 10-21 那次 318 KB 失败的前夜。
pub const COMMIT_PRESSURE_BYTES: u64 = 512 * 1024 * 1024;

/// **危险水位**：1 GiB（2026-11-24 真机定标）。
///
/// 为什么要比 `COMMIT_PRESSURE_BYTES`(512MiB) 早一档预报：Win-lhcz-f 那次（7.2.9，
/// 05:13→07:48）**最后一格是 `avail_commit=569MiB`** —— 高于 512 所以一条压力行都没留，
/// 五分钟后进程就没了；下一轮只能笼统判 `silent_kill`，报告里写"关机/强杀/断电/内存耗尽
/// 都会长成这样"，等于没归因。569MiB 在 Windows 上已经是"下一次像样的分配随时会失败"
/// 的水位（本仓库最大的合法单块就在百 MB 量级），该预报却没预报。
///
/// 第二层用处：低于这条线时采样周期从 5 分钟收到 60 秒（`state::COMMIT_LOW_DIAG_SECS`）——
/// "被外部拿走"那种死法在进程内留不下任何东西，死前那几分钟的走势是唯一还查得到的证据。
pub const COMMIT_LOW_BYTES: u64 = 1024 * 1024 * 1024;

/// 这一格算不算「危险水位」（纯函数，读不到就是 false —— 与压力判定同一条口径：
/// 宁可漏一次预报，也不要把"这台机器读不到"说成"这台机器快死了"）。
pub fn under_commit_low(sample: &MemSample) -> bool {
    match sample.sys_avail_commit {
        Some(avail) => avail < COMMIT_LOW_BYTES,
        None => false,
    }
}

/// 从现场行里取**最后一条** commit 读数（`avail_commit=NNNMiB`），返回字节数。
///
/// 用途只有一个：上一轮死得没留下任何路标时，用它把死因从"不知道"缩小到
/// "提交内存已经低到这个数"。读不到（`avail_commit=-`，或整份现场里没有诊断行）返回
/// `None` —— 不许折成 0（0 会被读成"内存彻底用光"，那是另一种断言）。
pub fn last_avail_commit<S: AsRef<str>>(lines: &[S]) -> Option<u64> {
    lines.iter().rev().find_map(|raw| {
        let line = raw.as_ref();
        // 只认**周期诊断**那三族。`HANG` 行同样带 `avail_commit`，但那是"卡死那一刻"的
        // 读数，不是"消失前最后的状态"；而且 HANG 已经有独立字段（`report.hang`）表达，
        // 拿它去解释死因会把一条已有现场的死法盖成内存问题。
        let head = line.trim_start_matches('>').trim_start();
        if !(head.starts_with("code=RUNTIME_MEM ")
            || head.starts_with("code=COMMIT_LOW ")
            || head.starts_with("code=COMMIT_PRESSURE "))
        {
            return None;
        }
        let at = line.find("avail_commit=")?;
        let rest = &line[at + "avail_commit=".len()..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse::<u64>().ok().map(|mib| mib * 1024 * 1024)
    })
}

/// 这一格要不要报警（纯函数 ⇒ 阈值与"读不到"两种情况都有真值表）。
pub fn under_commit_pressure(sample: &MemSample) -> bool {
    match sample.sys_avail_commit {
        Some(avail) => avail < COMMIT_PRESSURE_BYTES,
        // 读不到就不报警：宁可漏一次预告，也不要把"这台机器读不到"说成"这台机器快死了"。
        None => false,
    }
}

/// 平台自报的内存压力等级（macOS 的 `kern.memorystatus_vm_pressure_level`）。
///
/// 为什么除了 `avail_commit` 还要看它：macOS **没有**页文件提交上限，"可用内存"只能自己
/// 由可回收页算出来，而真正决定"应用会不会被 Jetsam 杀掉"的是内核的压力判定器。
/// 两者都要看 —— 自己算的余量给"还有多少"，内核给的等级给"系统是不是已经在动手"。
///
/// 非 macOS 恒为 `None`（Windows/Linux 的口径本来就是提交余量，不需要第二份）。
#[cfg(target_os = "macos")]
pub fn platform_pressure_level() -> Option<u8> {
    macos::pressure_level()
}

#[cfg(not(target_os = "macos"))]
pub fn platform_pressure_level() -> Option<u8> {
    None
}

/// macOS 内核压力等级的取值映射（纯函数）：1 正常 / 2 警告 / 4 危急。
///
/// 别的值（含 0 与未来可能新增的档位）一律"读不到"而不是猜一个 —— 猜错的代价是
/// 把"系统没报警"说成"系统在报警"，或者反过来漏掉一次真报警。
///
/// 只给 macOS 的生产路径与**测试**编（`cfg(any(macos, test))`）：它没有别的调用方，
/// 若在 Linux/Android 上空编一次，`-D warnings` 会按 dead_code 直接判红 ——
/// 这正是 Android 门禁（2026-12-06 实测抓到的第一版改动）要拦的那类问题。
#[cfg(any(target_os = "macos", test))]
fn pressure_level_from_raw(raw: i32) -> Option<u8> {
    match raw {
        1 | 2 | 4 => Some(raw as u8),
        _ => None,
    }
}

/// 等级够不够（纯函数：真值表在测试里，不靠真把机器压满）。
///
/// 1 = 正常，2 = 警告，4 = 危急；别的值（含 `None`）一律"不够"。
fn level_at_least(level: Option<u8>, want: u8) -> bool {
    matches!(level, Some(l) if l >= want)
}

/// 「危险水位」预报：提交余量低于 [`COMMIT_LOW_BYTES`] **或** 系统已进入警告压力。
///
/// 两个判据是**或**的关系，不是把等级折成字节：macOS 上内存被压缩走时"可回收页"看着还够，
/// 但内核已经开始杀进程了（2026-11-24 那次真机定标就是这种形状）。折成字节等于把这条
/// 唯一的系统信号丢掉。
pub fn pressure_forecast(sample: &MemSample, level: Option<u8>) -> bool {
    under_commit_low(sample) || level_at_least(level, 2)
}

/// 「已经到压力档」：提交余量低于 [`COMMIT_PRESSURE_BYTES`] **或** 系统处于危急压力。
pub fn pressure_critical(sample: &MemSample, level: Option<u8>) -> bool {
    under_commit_pressure(sample) || level_at_least(level, 4)
}

// ==================== 采样 ====================

/// 采一次。任何平台失败都折成"这一格没有"，绝不 panic、绝不猜。
///
/// `with_top = false` 不扫全系统进程表（`top` 留 `-`）：全进程枚举要建快照并逐个
/// `OpenProcess`，只有 watchdog 的 HANG 现场才真的需要它。5 分钟周期快照与崩溃块
/// 一律传 `false`，避免每次采样都替整台机器做一次盘点。
pub fn sample(with_top: bool) -> MemSample {
    let mut s = sample_self_and_system();
    // 子进程树单独一次遍历：它拿不到（非 Windows、权限、进程刚退）时只让那两列变 `-`，
    // 不把主进程/系统那几列一起弄没 —— 两件事没有依赖关系。
    if let Some((procs, bytes, cpu)) = child_webview_tree() {
        s.tree_procs = Some(procs);
        s.tree_private_commit = Some(bytes);
        // CPU 这一列只有**整棵树都问到了**才有值（见 `fold_tree_cpu`）：问不到就留 `-`，
        // 并且**不推进基准** —— 下一格于是报"从上一次有证据的那格起"的增量，窗口同步变长，
        // 占比仍然算得出来；反过来若在没有读数的这一格偷偷推进基准，就等于把一段未知
        // 折成了 0，而那正是这列唯一要避开的假信号。
        if let Some(cpu) = cpu {
            let now = crate::logging::now_ms();
            let prev = TREE_CPU_LAST.load(Ordering::Relaxed);
            let prev_at = TREE_CPU_AT.load(Ordering::Relaxed);
            s.tree_cpu_ms = cpu_delta_ms(if prev == NONE { None } else { Some(prev) }, cpu);
            // 窗口用上一次**采到子树**的时刻，不是本进程启动时刻：这样 `tree_cpu=0ms/30s`
            // 就是一句可以直接照着判读的话（"这 30 秒整棵树没执行过一条指令"）。
            s.tree_cpu_window_s = if prev == NONE || prev_at < 0 || now < prev_at {
                None
            } else {
                // 判定条件里已排除 `now < prev_at` ⇒ 这里不可能是负数，`as` 只做类型收窄。
                Some(((now - prev_at) / 1000) as u64)
            };
            TREE_CPU_LAST.store(cpu, Ordering::Relaxed);
            TREE_CPU_AT.store(now, Ordering::Relaxed);
        }
    }
    // 全系统 top-N：定长数组、零堆分配；快照失败就留 `top=-`，不把失败当 0。
    if with_top {
        if let Some(top) = system_top_processes() {
            if top.total > 0 {
                s.top = Some(top);
            }
        }
    }
    s
}

/// 只采主进程 + 系统 + 句柄/池（不遍历子进程树、不扫全系统）。
///
/// 分配失败钩子必须用这一支：`sample()` 会走 [`child_webview_tree`] 的 `HashMap/Vec`，
/// 在提交量见底时再分配就是二次 abort。这里全是栈上结构体 + 非分配 WinAPI。
pub fn sample_cheap() -> MemSample {
    #[cfg(target_os = "windows")]
    {
        windows_sample()
    }
    // macOS 这一支也是**零堆分配**的（`task_info` / `host_statistics64` / `getrusage` /
    // `proc_pid_rusage` 都是栈上结构体），所以分配失败钩子可以用它的真读数 ——
    // 2026-12-06 之前这里对 macOS 返回空结构，钩子写出的现场除了 `peak_ws` 全是 `-`。
    #[cfg(target_os = "macos")]
    {
        macos_sample()
    }
    // Linux / Android 的 procfs 采样要分配字符串；分配失败钩子里宁可退回缓存。
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        MemSample::default()
    }
}

/// 采一次（只含主进程 + 系统 + 句柄，不含子进程树）。拆开的理由见 [`sample`]。
fn sample_self_and_system() -> MemSample {
    #[cfg(target_os = "windows")]
    {
        windows_sample()
    }
    #[cfg(target_os = "macos")]
    {
        macos_sample()
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        procfs_sample()
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux",
        target_os = "android"
    )))]
    {
        MemSample::default()
    }
}

/// Windows：三个非分配的 WinAPI 就把这一格全填上。
///
/// `K32GetProcessMemoryInfo` 要的是 `PROCESS_MEMORY_COUNTERS*`，我们传更宽的那个
/// `PROCESS_MEMORY_COUNTERS_EX` 并把 `cb` 写成它自己的大小 —— 这是 WinAPI 认版本的正规做法
/// （传小了拿不到 `PrivateUsage`，传大了直接失败），不是随手 cast。
#[cfg(target_os = "windows")]
fn windows_sample() -> MemSample {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::ProcessStatus::{
        GetPerformanceInfo, K32GetProcessMemoryInfo, PERFORMANCE_INFORMATION,
        PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetGuiResources, GetProcessHandleCount, GR_GDIOBJECTS,
        GR_GDIOBJECTS_PEAK, GR_USEROBJECTS, GR_USEROBJECTS_PEAK,
    };

    let mut s = MemSample::default();
    // SAFETY: 三个调用都只读栈上的结构体；`GetCurrentProcess()` 返回的是伪句柄（不需要、
    // 也不允许 close）；`dwLength`/`cb` 都按各自结构体的真实大小写满，WinAPI 靠它认版本。
    unsafe {
        let me: HANDLE = GetCurrentProcess();
        let mut pmc: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        if K32GetProcessMemoryInfo(
            me,
            &mut pmc as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
            pmc.cb,
        ) != 0
        {
            s.working_set = Some(pmc.WorkingSetSize as u64);
            s.peak_working_set = Some(pmc.PeakWorkingSetSize as u64);
            s.private_commit = Some(pmc.PrivateUsage as u64);
        }
        let mut msx: MEMORYSTATUSEX = std::mem::zeroed();
        msx.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut msx) != 0 {
            s.sys_avail_commit = Some(msx.ullAvailPageFile);
            s.sys_total_commit = Some(msx.ullTotalPageFile);
            s.sys_memory_load_pct = Some(msx.dwMemoryLoad);
        }
        s.gdi_objects = Some(GetGuiResources(me, GR_GDIOBJECTS));
        s.peak_gdi_objects = Some(GetGuiResources(me, GR_GDIOBJECTS_PEAK));
        s.user_objects = Some(GetGuiResources(me, GR_USEROBJECTS));
        s.peak_user_objects = Some(GetGuiResources(me, GR_USEROBJECTS_PEAK));

        let mut handles = 0u32;
        if GetProcessHandleCount(me, &mut handles) != 0 {
            s.handles = Some(handles);
        }

        // 系统级句柄/池/提交量：一次 `GetPerformanceInfo` 全拿到，微秒级、零分配。
        // 1450「系统资源不足」既可能是提交换尽，也可能是句柄/非分页池耗尽；这一格
        // 让三条并列候选在同一个现场里可分辨。
        let mut pi: PERFORMANCE_INFORMATION = std::mem::zeroed();
        pi.cb = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
        let pi_cb = pi.cb;
        if GetPerformanceInfo(&mut pi, pi_cb) != 0 {
            s.sys_handles = Some(pi.HandleCount as u64);
            s.sys_procs = Some(pi.ProcessCount);
            s.sys_threads = Some(pi.ThreadCount);
            let page = pi.PageSize as u64;
            if page > 0 {
                s.paged_bytes = Some(pi.KernelPaged as u64 * page);
                s.nonpaged_bytes = Some(pi.KernelNonpaged as u64 * page);
                s.sys_commit_used = Some(pi.CommitTotal as u64 * page);
                s.sys_commit_peak = Some(pi.CommitPeak as u64 * page);
            }
        }
    }
    s
}

/// 全系统按 `PrivateUsage` 取 top-N。**定长数组、零堆分配**：只在 watchdog 线程
/// 与崩溃/HANG 采样点调用；`CreateToolhelp32Snapshot` 失败返回 `None`，不假装 0。
#[cfg(target_os = "windows")]
fn system_top_processes() -> Option<TopProcs> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    let mut out = TopProcs::default();
    // SAFETY: 快照句柄用完即关；`PROCESSENTRY32W` 先置 `dwSize` 再交给 First/Next；
    // 每个 OpenProcess 句柄都在本轮内关闭。
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut entry) == 1;
        while ok {
            out.total = out.total.saturating_add(1);
            let pid = entry.th32ProcessID;
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if !h.is_null() {
                let mut pmc: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
                pmc.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
                if K32GetProcessMemoryInfo(
                    h,
                    &mut pmc as *mut _ as *mut PROCESS_MEMORY_COUNTERS,
                    pmc.cb,
                ) != 0
                {
                    out.read = out.read.saturating_add(1);
                    insert_top(
                        &mut out,
                        pid,
                        &entry.szExeFile,
                        pmc.PrivateUsage as u64,
                        pmc.WorkingSetSize as u64,
                    );
                }
                CloseHandle(h);
            }
            ok = Process32NextW(snap, &mut entry) == 1;
        }
        CloseHandle(snap);
    }
    Some(out)
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn system_top_processes() -> Option<TopProcs> {
    None
}

/// macOS：按**常驻内存**取全系统 top-N（`proc_listallpids` + `PROC_PIDTASKINFO`）。
///
/// 口径差异要写在明面上：Windows 排的是 `PrivateUsage`（私有提交量），macOS 拿不到
/// 全系统的私有提交量（要 root 或 entitlement），这里排的是 `pti_resident_size`。
/// 所以同一列 `top=…/pid:commitMiB/wsMiB` 在 macOS 上是"常驻/常驻" —— 判"谁在吃内存"
/// 够用（差一个量级以内的私有权重），判"谁计入提交电荷"不够。
///
/// 会分配（`Vec`），只从 [`sample`] 的 `with_top` 分支与 watchdog 的低水位分支调。
#[cfg(target_os = "macos")]
fn system_top_processes() -> Option<TopProcs> {
    let pids = macos::all_pids()?;
    let mut out = TopProcs::default();
    for pid in pids {
        out.total = out.total.saturating_add(1);
        // 两件事各问一次：taskinfo 给内存，bsdinfo 给名字。任何一个没读到就不算"读过"。
        let Some((resident, _cpu_ns)) = macos::task_info_of(pid) else {
            continue;
        };
        let Some((_ppid, _files, name)) = macos::bsd_info(pid) else {
            continue;
        };
        out.read = out.read.saturating_add(1);
        let mut units = [0u16; TOP_NAME_UNITS];
        bytes_to_name_units(&name, &mut units);
        insert_top(&mut out, pid, &units, resident, resident);
    }
    Some(out)
}

/// 把进程名（C 字符串的字节）转成 [`TopProc::name`] 用的 UTF-16 单元。
///
/// 只做**逐字节**映射（ASCII 原样、非 ASCII 当作 latin-1 的单码点）：进程名在 macOS 上
/// 是 UTF-8，但我们要的只是"看得懂是谁"，而 `TopProc` 是定长 `[u16; 32]` 且不许分配。
/// 逐字节映射对中文进程名会退化成乱码 —— 这是刻意的取舍：宁可名字难看，也不在这条
/// 诊断路径上引入"解码失败 ⇒ 整格没有"。
#[cfg(target_os = "macos")]
fn bytes_to_name_units(name: &[u8], out: &mut [u16; TOP_NAME_UNITS]) {
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    for (i, &b) in name[..end].iter().take(TOP_NAME_UNITS - 1).enumerate() {
        out[i] = b as u16;
    }
}

/// 把一条读数插进定长 top-N。保持按 commit 降序；满 5 条时只替换最小的一条。
/// 只有 Windows / macOS 的枚举路径与测试用它；其它平台 cfg 掉，避免 dead_code。
#[cfg(any(target_os = "windows", target_os = "macos", test))]
fn insert_top(out: &mut TopProcs, pid: u32, name: &[u16], commit: u64, working_set: u64) {
    let len = out.len as usize;
    let mut item = TopProc {
        pid,
        name: [0; TOP_NAME_UNITS],
        commit,
        working_set,
    };
    let n = name
        .iter()
        .position(|&u| u == 0)
        .unwrap_or(name.len())
        .min(TOP_NAME_UNITS - 1);
    item.name[..n].copy_from_slice(&name[..n]);
    if len < TOP_PROCS {
        out.procs[len] = item;
        out.len = (len + 1) as u8;
    } else {
        let mut min = 0;
        for i in 1..TOP_PROCS {
            if out.procs[i].commit < out.procs[min].commit {
                min = i;
            }
        }
        if commit <= out.procs[min].commit {
            return;
        }
        out.procs[min] = item;
    }
    let n = out.len as usize;
    // 5 个元素的原地排序：不申请堆，也不改变“最多 5 条”的上界。
    out.procs[..n].sort_by_key(|a| std::cmp::Reverse(a.commit));
}

/// watchdog 每秒调一次：5 秒一次轻量采样（主进程/系统/句柄/池），
/// 进入危险水位后再 30 秒一次全系统 top-N，并每 60 秒写一行有界现场。
///
/// `TOP_MS` 从 5 秒放宽到 30 秒（2026-12-05 复审）：低提交时全进程枚举是这组诊断里最贵的一步
/// （建快照 + 逐进程 `OpenProcess`），而内存走势以分钟计，30 秒的粒度足够定位"谁在吃内存"。
///
/// 放在 watchdog 线程而不是 tokio 的 `RUNTIME_MEM` 循环：13:45 那次 tokio 已经被
/// 1450 打死，只有 watchdog 还在跑；靠异步运行时采样的读数在那一刻可能根本不会出现。
pub fn watchdog_tick(now_ms: i64) {
    // 2026-12-06：这条腿原来只对 Windows 编译 —— macOS 上 `sample_cheap()` 一直是空结构，
    // 「提交/压力见底时先留一行」这条判据在 macOS 从未点亮过。现在 macOS 的采样也是
    // 零分配真读数（见 [`macos_sample`]）＋ 内核压力等级，这条腿对两端同形。
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        const SAMPLE_MS: i64 = 5_000;
        const TOP_MS: i64 = 30_000;
        const NOTE_MS: i64 = 60_000;
        static LAST_SAMPLE: AtomicI64 = AtomicI64::new(0);
        static LAST_TOP: AtomicI64 = AtomicI64::new(0);
        static LAST_NOTE: AtomicI64 = AtomicI64::new(0);

        let last = LAST_SAMPLE.load(Ordering::Relaxed);
        if last > 0 && now_ms.saturating_sub(last) < SAMPLE_MS {
            return;
        }
        LAST_SAMPLE.store(now_ms, Ordering::Relaxed);

        let mut s = sample_cheap();
        let level = platform_pressure_level();
        let low = pressure_forecast(&s, level);
        if low {
            let last_top = LAST_TOP.load(Ordering::Relaxed);
            if last_top == 0 || now_ms.saturating_sub(last_top) >= TOP_MS {
                LAST_TOP.store(now_ms, Ordering::Relaxed);
                if let Some(top) = system_top_processes() {
                    if top.total > 0 {
                        s.top = Some(top);
                    }
                }
            }
        }
        remember(&s);
        if low {
            let last_note = LAST_NOTE.load(Ordering::Relaxed);
            if last_note == 0 || now_ms.saturating_sub(last_note) >= NOTE_MS {
                LAST_NOTE.store(now_ms, Ordering::Relaxed);
                let code = if pressure_critical(&s, level) {
                    "COMMIT_PRESSURE"
                } else {
                    "COMMIT_LOW"
                };
                // 低提交/近 OOM 分支不再 `format!`：整行直接渲染进定长栈缓冲，
                // 避免"要留现场时先为现场申请内存"（分配失败钩子也可能正在同一时刻跑）。
                use std::fmt::Write as _;
                let mut buf = [0u8; 2048];
                let mut line = crate::logging::FixedBuf::new(&mut buf);
                let _ = write!(line, "code={code} src=watchdog ");
                let _ = s.write_line(&mut line);
                crate::logging::crash_note(line.as_str());
            }
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let _ = now_ms;
    }
}

/// macOS 侧的原生读数：**mach 端口 + libproc，全部零堆分配**。
///
/// 为什么不为这几行引 `mach2` / `libproc` 这两个 crate：`libc` 早就在 `Cargo.lock` 里，
/// 而这里只用到 5 个符号 —— 为它们各开一个新依赖，等于把"诊断模块"变成"依赖面"
/// （本仓 2026-10-26 的判据：能不新增 crate 就不新增，`windows-sys` 那一侧是同一条口径）。
///
/// 四条结构性约束（每条都有明确的编译期或运行期代价）：
/// 1. `mach_task_basic_info` / `vm_statistics64` 是 `#[repr(packed)]` ⇒ **必须先拷进局部
///    变量再用**。直接把它们塞进 `format!`/`write!` 会取到非对齐引用（E0793，编译期就红）。
/// 2. `libc::mach_host_self()` 被标了 deprecated（理由写的是"用 mach2"），这里
///    `allow(deprecated)` 并**立刻归还**那个 send right：5 秒一采、不还就是稳定泄漏，
///    而诊断代码自己泄漏正是这个模块最不该犯的错。
/// 3. `proc_pid_rusage` 固定走 **V2 视图**（10.9+ 稳定）。V4/V6 只会在尾部加字段，
///    但 `proc_pid_rusage` 按"整结构体大小"核对参数 ⇒ 取新视图等于给自己绑一个系统版本。
/// 4. 读数之间要做**自洽检查**（脚印 > 0、页大小 > 0、总量 > 0）：布局万一漂了，
///    宁可这一列写 `-`，也不要把错位的数当成"私有提交量"写进崩溃现场。
///    ⚠️ 这里**不能**用"脚印 ≥ 常驻"：干净的 file-backed 页算常驻但不算脚印，
///    实测脚印小于常驻是常态（见 `self_memory` 里的注释）。
#[cfg(target_os = "macos")]
mod macos {
    use std::os::raw::{c_int, c_void};

    /// `struct rusage_info_v2`（`libproc.h`）。`ri_phys_footprint` 是本进程的
    /// **真实脚印** —— Jetsam 决定杀不杀你看的就是它，macOS 上的"私有提交量"用它。
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct RusageV2 {
        pub ri_uuid: [u8; 16],
        pub ri_user_time: u64,
        pub ri_system_time: u64,
        pub ri_pkg_idle_wkups: u64,
        pub ri_interrupt_wkups: u64,
        pub ri_pageins: u64,
        pub ri_wired_size: u64,
        pub ri_resident_size: u64,
        pub ri_phys_footprint: u64,
        pub ri_proc_start_abstime: u64,
        pub ri_proc_exit_abstime: u64,
        pub ri_child_user_time: u64,
        pub ri_child_system_time: u64,
        pub ri_child_pkg_idle_wkups: u64,
        pub ri_child_interrupt_wkups: u64,
        pub ri_child_pageins: u64,
        pub ri_child_elapsed_abstime: u64,
    }

    /// `struct proc_bsdinfo`（`PROC_PIDTBSDINFO`，136 字节）。`pbi_ppid` 用来还原进程树，
    /// `pbi_nfiles` 是本进程当前打开的文件描述符数 —— macOS 上的"句柄"列用它（GDI/USER
    /// 那两列在 macOS 上不存在，留 `-`）。
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct ProcBsdInfo {
        pub pbi_flags: u32,
        pub pbi_status: u32,
        pub pbi_xstatus: u32,
        pub pbi_pid: u32,
        pub pbi_ppid: u32,
        pub pbi_uid: u32,
        pub pbi_gid: u32,
        pub pbi_ruid: u32,
        pub pbi_rgid: u32,
        pub pbi_svuid: u32,
        pub pbi_svgid: u32,
        pub rfu_1: u32,
        pub pbi_comm: [u8; 16],
        pub pbi_name: [u8; 32],
        pub pbi_nfiles: u32,
        pub pbi_pgid: u32,
        pub pbi_pjobc: u32,
        pub e_tdev: u32,
        pub e_tpgid: u32,
        pub pbi_nice: i32,
        pub pbi_start_tvsec: u64,
        pub pbi_start_tvusec: u64,
    }

    /// `struct proc_taskinfo`（`PROC_PIDTASKINFO`，96 字节）。常驻 + 用户/系统 CPU 纳秒，
    /// 进程树与 top-N 两条采样都靠它。
    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(super) struct ProcTaskInfo {
        pub pti_virtual_size: u64,
        pub pti_resident_size: u64,
        pub pti_total_user: u64,
        pub pti_total_system: u64,
        pub pti_threads_user: u64,
        pub pti_threads_system: u64,
        pub pti_policy: i32,
        pub pti_faults: i32,
        pub pti_pageins: i32,
        pub pti_cow_faults: i32,
        pub pti_messages_sent: i32,
        pub pti_messages_received: i32,
        pub pti_syscalls_mach: i32,
        pub pti_syscalls_unix: i32,
        pub pti_csw: i32,
        pub pti_threadnum: i32,
        pub pti_numrunning: i32,
        pub pti_priority: i32,
    }

    #[link(name = "proc")]
    extern "C" {
        fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut c_void) -> c_int;
        fn proc_pidinfo(
            pid: c_int,
            flavor: c_int,
            arg: u64,
            buffer: *mut c_void,
            size: c_int,
        ) -> c_int;
        fn proc_listallpids(buffer: *mut c_void, size: c_int) -> c_int;
    }

    extern "C" {
        /// `libsystem_kernel` 里的端口归还；`libc` 没有导出它，但它是公开 ABI。
        fn mach_port_deallocate(
            task: libc::mach_port_t,
            name: libc::mach_port_t,
        ) -> libc::kern_return_t;
    }

    pub(super) const RUSAGE_INFO_V2: c_int = 2;
    pub(super) const PROC_PIDTBSDINFO: c_int = 3;
    pub(super) const PROC_PIDTASKINFO: c_int = 4;

    /// 本进程：(当前常驻, 峰值常驻, phys_footprint, 打开的文件描述符数)。
    ///
    /// 四个都读不到时返回全 `None`（调用方据此保留上一次缓存，而不是写 0）。
    pub(super) fn self_memory() -> (Option<u64>, Option<u64>, Option<u64>, Option<u32>) {
        let pid = std::process::id() as c_int;
        let mut ws = None;
        let mut commit = None;
        let mut handles = None;
        // SAFETY: `RusageV2` 是 POD，`rc` 先判再读字段；`proc_pid_rusage` 只写我们给的缓冲。
        let mut r: RusageV2 = unsafe { std::mem::zeroed() };
        if unsafe { proc_pid_rusage(pid, RUSAGE_INFO_V2, &mut r as *mut _ as *mut c_void) } == 0 {
            let rss = r.ri_resident_size;
            let footprint = r.ri_phys_footprint;
            if rss > 0 {
                ws = Some(rss);
            }
            // ⚠️ 不要拿"脚印 ≥ 常驻"当自洽判据：**脚印本来就常常小于常驻**。
            // 常驻含干净的 file-backed / shared 页，而 phys_footprint 只记"计入 Jetsam
            // 的那一份"（私有脏页 + 被压缩的页）。本机实测（16 KiB 页）：
            // `fp=1.18MB / rss=1.88MB` 就是正常形状（2026-12-06 探针）。
            // 唯一要挡的是"读到了 0"：0 说明视图没填，写 `-` 比写 `commit=0MiB` 诚实。
            if footprint > 0 {
                commit = Some(footprint);
            }
        }
        // SAFETY: 同上；返回值等于结构体大小时才算"整份读到"。
        let mut b: ProcBsdInfo = unsafe { std::mem::zeroed() };
        let got = unsafe {
            proc_pidinfo(
                pid,
                PROC_PIDTBSDINFO,
                0,
                &mut b as *mut _ as *mut c_void,
                std::mem::size_of::<ProcBsdInfo>() as c_int,
            )
        };
        if got as usize == std::mem::size_of::<ProcBsdInfo>() {
            let files = b.pbi_nfiles;
            handles = Some(files);
        }
        // 峰值走 `getrusage`：darwin 上 `ru_maxrss` 的单位本来就是**字节**（Linux 是 KB）。
        let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
        let peak = if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } == 0 {
            let bytes = usage.ru_maxrss.max(0) as u64;
            (bytes > 0).then_some(bytes)
        } else {
            None
        };
        (ws, peak, commit, handles)
    }

    /// 系统的内存页读数：`(free, inactive, purgeable, active, wired, compressor)`，单位是**页**。
    ///
    /// 六个字段一起返回而不是各查一次：它们来自同一次 `host_statistics64`，
    /// 分两次读会把两个不同时刻的快照混成一个（本仓对"同一格"的定义要求同源）。
    pub(super) fn vm_pages() -> Option<(u64, u64, u64, u64, u64, u64)> {
        let mut vm: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
        let mut count = libc::HOST_VM_INFO64_COUNT;
        // SAFETY: `host` 是本进程刚取的 host 端口，读完立刻归还；`count` 与结构体同源。
        #[allow(deprecated)] // 理由：项目不引 mach2，而这个端口只在这一处用（见模块头第 2 条）
        let host = unsafe { libc::mach_host_self() };
        let kr = unsafe {
            libc::host_statistics64(
                host,
                libc::HOST_VM_INFO64,
                &mut vm as *mut _ as libc::host_info64_t,
                &mut count,
            )
        };
        // `mach_task_self()` 与 `mach_host_self()` 都被 libc 标了 deprecated（理由都是
        // "改用 mach2 crate"）：本仓不引那个 crate，而这两个端口只在这一处用一次。
        #[allow(deprecated)]
        unsafe {
            mach_port_deallocate(libc::mach_task_self(), host);
        }
        if kr != libc::KERN_SUCCESS {
            return None;
        }
        // ⚠️ `vm_statistics64` 是 packed 的：每个字段先拷进局部变量再参与运算（E0793）。
        let free = vm.free_count as u64;
        let inactive = vm.inactive_count as u64;
        let purgeable = vm.purgeable_count as u64;
        let active = vm.active_count as u64;
        let wired = vm.wire_count as u64;
        let compressed = vm.compressor_page_count as u64;
        Some((free, inactive, purgeable, active, wired, compressed))
    }

    /// `sysctl("hw.memsize")`：物理内存总量（字节）。
    pub(super) fn total_bytes() -> Option<u64> {
        let mut bytes: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        let name = c"hw.memsize";
        // SAFETY: 只写调用方给的 `bytes`，`len` 与它的类型一致。
        let rc = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                &mut bytes as *mut _ as *mut c_void,
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        (rc == 0 && bytes > 0).then_some(bytes)
    }

    /// `kern.memorystatus_vm_pressure_level`：1 正常 / 2 警告 / 4 危急。
    ///
    /// 这是 macOS 上唯一等价于"提交电荷见底"的信号 —— 它由内核的内存压力判定器给出，
    /// 不依赖我们自己算出的余量。别的值（0、3…）一律当"读不到"，不猜。
    pub(super) fn pressure_level() -> Option<u8> {
        let mut level: c_int = 0;
        let mut len = std::mem::size_of::<c_int>();
        let name = c"kern.memorystatus_vm_pressure_level";
        // SAFETY: 同上，只写 `level` 与 `len`。
        let rc = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                &mut level as *mut _ as *mut c_void,
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        if rc != 0 {
            return None;
        }
        // 取值映射走父模块的纯函数：这样"1/2/4 之外一律当读不到"这条语义
        // 在**所有平台**上都有真值表可测（macOS 专属代码测不到映射本身）。
        super::pressure_level_from_raw(level)
    }

    /// 页大小（Apple Silicon 上是 16 KiB，Intel 上是 4 KiB）。
    pub(super) fn page_size() -> Option<u64> {
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        (page > 0).then_some(page as u64)
    }

    /// 系统快照里的全部 pid（供进程树与 top-N 用）。**会分配**，只在 `sample()` 路径调。
    pub(super) fn all_pids() -> Option<Vec<u32>> {
        // 先问总数再按总数取：`proc_listallpids(null, 0)` 返回的是"需要多少个 pid_t"。
        let need = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
        if need <= 0 {
            return None;
        }
        // 多留 1/8 余量：两次调用之间进程会新生，卡着上限取会漏尾部。
        let cap = (need as usize) + (need as usize / 8) + 8;
        let mut buf: Vec<c_int> = vec![0; cap];
        let got = unsafe {
            proc_listallpids(
                buf.as_mut_ptr() as *mut c_void,
                (buf.len() * std::mem::size_of::<c_int>()) as c_int,
            )
        };
        if got <= 0 {
            return None;
        }
        buf.truncate(got as usize);
        Some(
            buf.into_iter()
                .filter_map(|p| u32::try_from(p).ok())
                .collect(),
        )
    }

    /// 单个进程的 ppid / 可执行名 / 打开的文件数。读不到返回 `None`（权限、进程刚退）。
    pub(super) fn bsd_info(pid: u32) -> Option<(u32, u32, [u8; 32])> {
        let mut b: ProcBsdInfo = unsafe { std::mem::zeroed() };
        let got = unsafe {
            proc_pidinfo(
                pid as c_int,
                PROC_PIDTBSDINFO,
                0,
                &mut b as *mut _ as *mut c_void,
                std::mem::size_of::<ProcBsdInfo>() as c_int,
            )
        };
        if got as usize != std::mem::size_of::<ProcBsdInfo>() {
            return None;
        }
        let ppid = b.pbi_ppid;
        let files = b.pbi_nfiles;
        let name = b.pbi_name;
        Some((ppid, files, name))
    }

    /// 单个进程的常驻字节与 CPU 纳秒（用户+系统）。
    pub(super) fn task_info_of(pid: u32) -> Option<(u64, u64)> {
        let mut t: ProcTaskInfo = unsafe { std::mem::zeroed() };
        let got = unsafe {
            proc_pidinfo(
                pid as c_int,
                PROC_PIDTASKINFO,
                0,
                &mut t as *mut _ as *mut c_void,
                std::mem::size_of::<ProcTaskInfo>() as c_int,
            )
        };
        if got as usize != std::mem::size_of::<ProcTaskInfo>() {
            return None;
        }
        let resident = t.pti_resident_size;
        let user = t.pti_total_user;
        let system = t.pti_total_system;
        Some((resident, user.saturating_add(system)))
    }
}

/// macOS：把 [`macos`] 的原生读数填进 [`MemSample`]。
///
/// 列映射要写清楚，否则"读到了"和"读对了"会混成一个数：
/// - `ws` ← `proc_pid_rusage` 的 `ri_resident_size`（**当前**常驻；`ru_maxrss` 只给峰值）
/// - `peak_ws` ← `getrusage.ru_maxrss`（darwin 单位是字节）
/// - `commit` ← `ri_phys_footprint`（Jetsam 口径，macOS 上最接近"私有提交量"的量）
/// - `avail_commit` ← `(free + inactive + purgeable) × page`：macOS 没有页文件提交上限，
///   能还给应用的就是这三类可回收页；这是**近似**，所以文档里不许把它写成"提交余量原值"
/// - `total_commit` ← `hw.memsize`
/// - `commit_used` ← `(active + wired + compressor) × page`
/// - `load` ← 由上面两个数算（与 Windows 的 `dwMemoryLoad` 同一含义）
/// - `handles` ← `pbi_nfiles`（macOS 没有 GDI/USER 对象，那四列留 `-`）
#[cfg(target_os = "macos")]
fn macos_sample() -> MemSample {
    let mut s = MemSample::default();
    let (ws, peak, commit, handles) = macos::self_memory();
    s.working_set = ws;
    s.peak_working_set = peak;
    s.private_commit = commit;
    s.handles = handles;
    let total = macos::total_bytes();
    s.sys_total_commit = total;
    if let (Some(page), Some((free, inactive, purgeable, active, wired, compressed))) =
        (macos::page_size(), macos::vm_pages())
    {
        let avail = (free + inactive + purgeable).saturating_mul(page);
        s.sys_avail_commit = Some(avail);
        s.sys_commit_used = Some((active + wired + compressed).saturating_mul(page));
        if let Some(total) = total.filter(|t| *t > 0) {
            let used = total.saturating_sub(avail.min(total));
            // 整数百分比：现场行里带小数没有解释价值，而 `load=73%` 一眼能判。
            s.sys_memory_load_pct = Some(((used.saturating_mul(100)) / total) as u32);
        }
    }
    s
}

/// Linux / Android：直接读 `/proc`（纯 `std::fs`，零依赖；Android 上同样存在）。
#[cfg(any(target_os = "linux", target_os = "android"))]
fn procfs_sample() -> MemSample {
    let mut s = MemSample::default();
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        let kb = |key: &str| -> Option<u64> {
            status.lines().find_map(|l| {
                l.strip_prefix(key)
                    .and_then(|r| r.trim().strip_suffix(" kB"))
                    .and_then(|n| n.trim().parse::<u64>().ok())
                    .map(|v| v * 1024)
            })
        };
        s.working_set = kb("VmRSS:");
        s.peak_working_set = kb("VmHWM:");
        // 提交量的近似：常驻 + 换出（没有 `/proc/self/smaps` 那么准，但趋势一致）。
        // 复用上面那次的解析结果，不在同一份文本上把同一个字段解析两遍。
        s.private_commit = s.working_set.map(|r| r + kb("VmSwap:").unwrap_or(0));
    }
    if let Ok(mi) = std::fs::read_to_string("/proc/meminfo") {
        let kb = |key: &str| -> Option<u64> {
            mi.lines().find_map(|l| {
                l.split(':')
                    .next()
                    .filter(|k| *k == key.trim_end_matches(':'))
                    .and_then(|_| l.split(':').nth(1))
                    .and_then(|r| r.trim().strip_suffix(" kB"))
                    .and_then(|n| n.trim().parse::<u64>().ok())
                    .map(|v| v * 1024)
            })
        };
        let avail = kb("MemAvailable:");
        let swap_free = kb("SwapFree:");
        s.sys_avail_commit = match (avail, swap_free) {
            (Some(a), Some(sf)) => Some(a + sf),
            (Some(a), None) => Some(a),
            _ => None,
        };
        s.sys_total_commit = kb("CommitLimit:");
        if let (Some(total), Some(avail)) = (kb("MemTotal:"), kb("MemAvailable:")) {
            s.sys_memory_load_pct = Some(
                ((total.saturating_sub(avail)) * 100)
                    .checked_div(total.max(1))
                    .unwrap_or(0) as u32,
            );
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tp(pid: u32, name: &str, commit: u64, ws: u64) -> TopProc {
        let mut p = TopProc {
            pid,
            commit,
            working_set: ws,
            ..Default::default()
        };
        for (i, u) in name.encode_utf16().take(TOP_NAME_UNITS - 1).enumerate() {
            p.name[i] = u;
        }
        p
    }

    /// 全局限额的三格边界（2026-10-29 拍板加的那道闸）：刚好到预算允许、超一字节拒绝、
    /// 已经在途的也要算进去。边界两侧各一格，避免"改成 < 或 >"这种一位之差静默失效。
    #[test]
    fn inbound_frame_budget_boundaries() {
        let budget = 1024;
        assert!(frame_budget_allows(0, budget, budget), "刚好等于预算要放行");
        assert!(!frame_budget_allows(0, budget + 1, budget), "超一字节就拒");
        assert!(
            frame_budget_allows(budget / 2, budget / 2, budget),
            "在途 + 本帧 恰好到顶 ⇒ 放行"
        );
        assert!(
            !frame_budget_allows(budget / 2, budget / 2 + 1, budget),
            "再多一字节就拒"
        );
        // 已在途就已超预算（正常不会发生，但不许溢出成"放行"）
        assert!(!frame_budget_allows(budget + 1, 1, budget));
        assert!(
            !frame_budget_allows(u64::MAX, u64::MAX, budget),
            "saturating_add 不许绕回 0"
        );
    }

    /// ① 缺字段必须渲染成 `-`，**不许**折成 0 —— 这是这个模块最容易改坏的一处。
    #[test]
    fn missing_readings_render_as_dash_not_zero() {
        let line = MemSample::default().fields_line();
        for k in [
            "ws",
            "peak_ws",
            "commit",
            "avail_commit",
            "total_commit",
            "gdi",
            "user",
            "handles",
            "sys_handles",
            "sys_procs",
            "sys_threads",
            "paged",
            "nonpaged",
            "commit_used",
            "commit_peak",
            "top",
            "top_cov",
            "tree_procs",
            "tree_commit",
            "tree_cpu",
        ] {
            assert!(
                line.contains(&format!("{k}=-")),
                "{k} 缺读数时必须是 `-`（写 0 会被读成\"这台机器剩 0\"）：{line}"
            );
        }
        assert!(!line.contains("0MiB"), "样本列不许出现 0 值：{line}");
        assert!(line.contains("load=-"), "使用率同样不许折 0：{line}");
    }

    /// ② 有读数时按 MiB 整数渲染，且**列集合恒定**（每格都在，值换不换都在）。
    #[test]
    fn present_readings_render_in_mib_and_the_column_set_is_stable() {
        let full = MemSample {
            working_set: Some(3 * 1024 * 1024),
            peak_working_set: Some(5 * 1024 * 1024),
            private_commit: Some(7 * 1024 * 1024),
            sys_avail_commit: Some(9 * 1024 * 1024),
            sys_total_commit: Some(11 * 1024 * 1024),
            sys_memory_load_pct: Some(83),
            gdi_objects: Some(120),
            peak_gdi_objects: Some(130),
            user_objects: Some(45),
            peak_user_objects: Some(50),
            handles: Some(321),
            sys_handles: Some(654_321),
            sys_procs: Some(210),
            sys_threads: Some(3_210),
            paged_bytes: Some(15 * 1024 * 1024),
            nonpaged_bytes: Some(17 * 1024 * 1024),
            sys_commit_used: Some(19 * 1024 * 1024),
            sys_commit_peak: Some(21 * 1024 * 1024),
            top: Some(TopProcs {
                procs: [
                    tp(1234, "brave.exe", 30 * 1024 * 1024, 40 * 1024 * 1024),
                    tp(5678, "svchost.exe", 20 * 1024 * 1024, 25 * 1024 * 1024),
                    TopProc::default(),
                    TopProc::default(),
                    TopProc::default(),
                ],
                len: 2,
                read: 9,
                total: 10,
            }),
            tree_procs: Some(3),
            tree_private_commit: Some(13 * 1024 * 1024),
            tree_cpu_ms: Some(4_200),
            tree_cpu_window_s: Some(30),
        };
        let line = full.fields_line();
        for want in [
            "ws=3MiB",
            "peak_ws=5MiB",
            "commit=7MiB",
            "avail_commit=9MiB",
            "total_commit=11MiB",
            "load=83%",
            "gdi=120",
            "peak_gdi=130",
            "user=45",
            "peak_user=50",
            "handles=321",
            "sys_handles=654321",
            "sys_procs=210",
            "sys_threads=3210",
            "paged=15MiB",
            "nonpaged=17MiB",
            "commit_used=19MiB",
            "commit_peak=21MiB",
            "top=brave.exe/1234:30MiB/40MiB,svchost.exe/5678:20MiB/25MiB",
            "top_cov=9/10",
            "tree_procs=3",
            "tree_commit=13MiB",
            "tree_cpu=4200ms/30s",
        ] {
            assert!(line.contains(want), "少了 {want}：{line}");
        }
        // 现场行按空白分字段（`logging.rs` 的 `field_str`），所以值里不许出现空白。
        let cols: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(cols.len(), 23, "每格必须刚好一个空格分隔的字段：{line}");
        assert!(cols.iter().all(|c| c.contains('=')), "全是 k=v：{line}");
        // 空样本与满样本列数一致 —— 解析方（和读日志的人）不会看到"某一列消失了"。
        assert_eq!(
            MemSample::default()
                .fields_line()
                .split_whitespace()
                .count(),
            cols.len(),
            "列集合不随读数有无而变"
        );
        // 仪表列挂在完整行上（`line()`），不在样本列里：两半的"0 的含义"不一样。
        let whole = full.line();
        assert!(
            whole.starts_with(&line)
                && whole.contains("frame_read=")
                && whole.contains("frames_reading=")
                && whole.contains("big="),
            "完整行 = 样本列 + 帧读仪表 + 大分配环（少一样，某个出口就再也带不出它）：{whole}"
        );
    }

    /// top-N 的三条硬约束：无空格、按 commit 降序、覆盖度如实写出。
    #[test]
    fn top_processes_render_without_spaces_and_keep_coverage() {
        assert_eq!(column_top(None), "top=-");
        assert_eq!(column_top_cov(None), "top_cov=-");

        let mut t = TopProcs::default();
        insert_top(
            &mut t,
            10,
            &[
                b'a' as u16,
                b'.' as u16,
                b'e' as u16,
                b'x' as u16,
                b'e' as u16,
            ],
            5,
            7,
        );
        insert_top(
            &mut t,
            20,
            &[
                b'b' as u16,
                b'.' as u16,
                b'e' as u16,
                b'x' as u16,
                b'e' as u16,
            ],
            9,
            11,
        );
        insert_top(
            &mut t,
            30,
            &[
                b'c' as u16,
                b'.' as u16,
                b'e' as u16,
                b'x' as u16,
                b'e' as u16,
            ],
            1,
            2,
        );
        assert_eq!(t.len, 3);
        assert_eq!(
            t.procs[0].pid,
            20,
            "必须按私有提交量降序：{}",
            column_top(Some(t))
        );
        let line = column_top(Some(t));
        assert!(
            !line.contains(' '),
            "top 必须是一个无空白字段，否则现场行会错位：{line}"
        );
        assert!(line.contains("top=b.exe/20:0MiB/0MiB"), "{line}");

        // 满 5 条后只保留最大的 5 条，且覆盖度是 read/total，不是 0 折出来的。
        for pid in 40..50u32 {
            insert_top(
                &mut t,
                pid,
                &[
                    b'x' as u16,
                    b'.' as u16,
                    b'e' as u16,
                    b'x' as u16,
                    b'e' as u16,
                ],
                pid as u64 * 1024 * 1024,
                pid as u64 * 1024 * 1024,
            );
        }
        assert_eq!(t.len as usize, TOP_PROCS, "top-N 必须有上界");
        assert!(
            t.procs.windows(2).all(|w| w[0].commit >= w[1].commit),
            "替换后仍要按 commit 降序"
        );
        assert_eq!(t.procs[0].pid, 49, "最大的一条必须留下");
        t.read = 9;
        t.total = 10;
        assert_eq!(column_top_cov(Some(t)), "top_cov=9/10");
    }

    /// ③ 帧读仪表：离开作用域必须归还（RAII），峰值按**聚合**记而不是按单帧。
    ///
    /// ⚠️ 断言用的是一个**别的用例不可能碰到的标记值**（7 GiB），不是"前后相等"：
    /// 这几个静态量是进程级的，`cargo test` 的线程池里别的用例（`transport/tcp.rs` 那几条
    /// 读帧测试）随时在同加同减 —— 拿 `after == base` 当判据会造出一条只在并发顺序不利时
    /// 才红的用例，那正是本仓反复踩过的"量具自己不稳"。标记值方案对并发完全免疫：
    /// 真实现里没有任何一条帧会预约 7 GiB（上限就是 `MAX_FRAME` 的 64 MiB）。
    #[test]
    fn frame_gauge_returns_on_every_exit_and_peaks_on_the_aggregate() {
        const MARK: u64 = 7 * 1024 * 1024 * 1024;
        {
            let _a = FrameReadGauge::new(MARK / 2);
            let _b = FrameReadGauge::new(MARK / 2);
            assert!(
                frame_read_bytes() >= MARK,
                "两帧同时在读 ⇒ 聚合值是两者之和（当前 {}）",
                frame_read_bytes()
            );
            assert!(frame_read_peak() >= MARK, "峰值记的是聚合值，不是单帧大小");
        }
        assert!(
            frame_read_bytes() < MARK,
            "守卫离开作用域后，属于本用例的 7 GiB 必须已经归还（残留 {}）",
            frame_read_bytes()
        );

        // 早退（相当于 `read_exact` 出错时 `?` 直接返回）同样归还。
        fn early_return() -> u64 {
            let _g = FrameReadGauge::new(MARK);
            7
        }
        assert_eq!(early_return(), 7);
        assert!(
            frame_read_bytes() < MARK,
            "出错早退也必须归还（残留 {}）",
            frame_read_bytes()
        );
    }

    /// ④ 缓存的两条性质：**自述年龄** + **有读数才覆盖**。
    ///
    /// ⚠️ 三条断言必须待在同一个测试里顺序跑：缓存是进程级原子量，`cargo test` 的线程池
    /// 会把拆开的用例并发执行 ⇒ 一条刚存完、另一条把别的样本盖进去，红绿都失去意义
    /// （`logging.rs` 的再入闸那条用例是同一条道理）。
    ///
    /// 为什么"有读数才覆盖"值得钉：分配失败钩子退的就是这份缓存。旧写法一次平台失败
    /// 就把上一次的好读数擦成 `-`，同时照常盖时间戳 ⇒ 现场里出现 `cached_age=0s` + 全列 `-`，
    /// 读的人会把"刚试着采、什么都没采到"当成"刚采到的全是 0"。
    #[test]
    fn cache_marks_its_own_age_and_only_overwrites_with_a_reading() {
        let line = cached_line();
        assert!(line.contains("cached_age="), "缓存行必须自述多旧：{line}");

        // (a) 存一整格 ⇒ 读回来就是这一格；没存过的列仍是 `-`，不凭空出现。
        remember(&MemSample {
            working_set: Some(4 * 1024 * 1024),
            private_commit: Some(6 * 1024 * 1024),
            sys_avail_commit: Some(8 * 1024 * 1024),
            gdi_objects: Some(12),
            ..Default::default()
        });
        let after = cached_line();
        assert!(
            after.contains("ws=4MiB") && after.contains("gdi=12"),
            "缓存里读的必须是上一次存的那格：{after}"
        );
        assert!(
            after.contains("peak_ws=-"),
            "没存过的列仍然不能凭空出现：{after}"
        );

        // (b) 空手而归**不许**擦掉上一格，也不许把时间戳冒充成"刚采的"。
        // 先把时间戳推到 60 秒前：若 `remember` 在不该写的时候写了它，这里就会读到 0s。
        C_AT.store(crate::logging::now_ms() - 60_000, Ordering::Relaxed);
        remember(&MemSample::default());
        let stale = cached_line();
        assert!(
            stale.contains("ws=4MiB") && stale.contains("gdi=12"),
            "整格都没有读数 ⇒ 上一次的好读数一个字都不许掉：{stale}"
        );
        assert!(
            stale.contains("cached_age=60s"),
            "没有任何新读数时不许刷新时间戳（否则旧值会冒充此刻）：{stale}"
        );

        // (c) 部分有读数 ⇒ 只更新它那一列，别的列保留。
        remember(&MemSample {
            user_objects: Some(34),
            ..Default::default()
        });
        let partial = cached_line();
        assert!(
            partial.contains("ws=4MiB") && partial.contains("user=34"),
            "有读数才覆盖：`ws` 该留着、`user` 该更新：{partial}"
        );
    }

    /// ⑤ 本平台的采样真的拿得到东西（Windows/Linux/Android 至少一列；macOS 有峰值）。
    ///
    /// 这条是**平台自适应**的断言，不点名平台：它只反对"接线接错了、永远读不到"那种
    /// 看起来全绿的形状。
    #[test]
    fn sample_on_the_host_platform_returns_something() {
        let s = sample(false);
        #[cfg(target_os = "windows")]
        assert!(
            s.working_set.is_some() && s.sys_avail_commit.is_some() && s.gdi_objects.is_some(),
            "Windows 上这三列必须都有：{}",
            s.line()
        );
        #[cfg(target_os = "macos")]
        assert!(
            s.peak_working_set.is_some(),
            "macOS 上至少要有 peak RSS：{}",
            s.line()
        );
        #[cfg(any(target_os = "linux", target_os = "android"))]
        assert!(
            s.working_set.is_some() || s.sys_avail_commit.is_some(),
            "/proc 读不到就说明接线错了：{}",
            s.line()
        );
    }

    /// ⑥ 大分配环的策略：阈值、只留最近 N 笔、渲染的年龄与"没记过"。
    ///
    /// 打的是**纯逻辑**（`BigAllocRing::push` / `ring_render`）而不是那个全局环：环是进程级的，
    /// 同一趟 `cargo test` 里别的线程也可能记一笔，拿"长度正好等于我推的条数"当判据
    /// 会造出一条只在并发顺序不利时才红的用例。
    #[test]
    fn big_alloc_ring_keeps_the_newest_and_renders_age() {
        const MIB: u64 = 1024 * 1024;
        let mut ring = BigAllocRing::new();
        let t0 = 1_000_000;
        for i in 0..(BIG_ALLOC_RING + 3) {
            ring.push(t0 + i as i64 * 1000, "leak-me", 9 * MIB);
        }
        assert_eq!(
            ring.len, BIG_ALLOC_RING,
            "环必须有上界（只增的诊断缓冲就是它要查的那个洞）"
        );
        assert_eq!(ring.newest_first().next().expect("非空").1, "leak-me");
        // 丢的是最旧那三笔，不是随机一笔。
        assert_eq!(
            ring.newest_first().last().expect("非空").0,
            t0 + 3000,
            "必须从最旧那头丢"
        );
        let line = ring_render(t0 + 99_000, &ring);
        assert!(
            line.starts_with("big=leak-me:9MiB/"),
            "渲染要带 MiB 与年龄：{line}"
        );
        // 整列必须是一个无空格的字段（最新那笔排最前，旧的逗号连着跟在后面）。
        assert!(
            !line.contains(' '),
            "整列得是一个字段，不能被空白切开：{line}"
        );
        assert!(
            line.contains(",leak-me:9MiB/"),
            "环里其它几笔也要都渲染出来：{line}"
        );
        // 没记过 ⇒ `big=-`，不是 `big[]` 也不是省略这一列。
        assert_eq!(
            ring_render(t0, &BigAllocRing::new()),
            "big=-",
            "空环必须明写\"没记过\""
        );
        // 阈值本身（低于它不进环）。
        note_big_alloc("small", BIG_ALLOC_BYTES - 1);
        assert!(
            !big_alloc_line().contains("small"),
            "低于阈值的不能进环（环只有 12 格）"
        );
        note_big_alloc("edge", BIG_ALLOC_BYTES);
        assert!(
            big_alloc_line().contains("edge:8MiB"),
            "阈值是\"≥\"，不是\">\"：{}",
            big_alloc_line()
        );
    }

    /// ⑦ "谁算我们家的子进程"必须是纯逻辑且有真值表 —— 子进程树那一列对不对，全看它。
    #[test]
    fn tree_walk_takes_whole_subtree_not_just_children() {
        use std::collections::HashMap;
        // me=10；11 是我们的直接子；12 是 11 的子（WebView2 的 renderer 就是这种孙子层）；
        // 20 是别人的进程；21 的父是 20 ⇒ 整支都不该进来。
        let mut m: HashMap<u32, u32> = HashMap::new();
        m.insert(10, 4);
        m.insert(11, 10);
        m.insert(12, 11);
        m.insert(20, 4);
        m.insert(21, 20);
        let mut got = subtree_pids(&m, 10);
        got.sort_unstable();
        assert_eq!(
            got,
            vec![10, 11, 12],
            "要沿父链把整棵树收全：只收直接子会漏掉 renderer/GPU 那一层"
        );
        // 父链成环也必须收口（`th32ParentProcessID` 来自系统快照，不信它无环）。
        let mut cyc: HashMap<u32, u32> = HashMap::new();
        cyc.insert(1, 2);
        cyc.insert(2, 1);
        let mut g2 = subtree_pids(&cyc, 1);
        g2.sort_unstable();
        assert_eq!(g2, vec![1, 2], "成环时要终止而不是死循环，且仍返回可达集合");
    }

    /// ⑧ 提交压力：只有"确实读到且低于阈值"才报警。
    #[test]
    fn commit_pressure_only_fires_on_a_real_reading() {
        let mib = 1024 * 1024;
        assert!(
            !under_commit_pressure(&MemSample::default()),
            "读不到就不能当成\"快死了\"（宁可漏一次预告）"
        );
        assert!(
            under_commit_pressure(&MemSample {
                sys_avail_commit: Some(COMMIT_PRESSURE_BYTES - mib),
                ..Default::default()
            }),
            "低于阈值必须点亮"
        );
        assert!(
            !under_commit_pressure(&MemSample {
                sys_avail_commit: Some(COMMIT_PRESSURE_BYTES),
                ..Default::default()
            }),
            "刚好等于阈值不算越界（严格小于）"
        );
    }

    /// ⑨ 子树 CPU 增量的真值表 —— 这一列是"渲染进程挂起"和"JS 主线程卡住"唯一的分岔口，
    /// 把第一次采样冒充成 0 会把**每一次**崩溃都误判成前者。
    #[test]
    fn subtree_cpu_delta_distinguishes_never_sampled_from_idle() {
        const T100NS_PER_MS: u64 = 10_000;
        // (a) 第一格：没有"上一次" ⇒ None（渲染成 `tree_cpu=-`），绝不是 0ms。
        assert_eq!(
            cpu_delta_ms(None, 500 * T100NS_PER_MS),
            None,
            "第一格必须空着：0ms 会被读成\"这一格一点 CPU 都没烧\"＝指向挂起"
        );
        // (b) 正常增量：一秒的 CPU ⇒ 1000ms。量纲在这里最容易写反（1ms = 10_000 个 100ns
        //     刻度），反了的话这一格是唯一能抓住它的断言 —— 我自己第一版就写反了。
        assert_eq!(
            cpu_delta_ms(Some(100 * T100NS_PER_MS), 1_100 * T100NS_PER_MS),
            Some(1000)
        );
        // (c) 真·空转：两次采样计数一模一样 ⇒ Some(0)。这才是"挂起/没在跑"的读数。
        assert_eq!(
            cpu_delta_ms(Some(100 * T100NS_PER_MS), 100 * T100NS_PER_MS),
            Some(0),
            "计数不动时必须是 0（与 None 分得开，这一格才是\"挂起\"的证据）"
        );
        // (d) 计数器变小（renderer 被换掉 ⇒ 新进程从 0 开始累计）⇒ 报 0，不许下溢 panic。
        assert_eq!(
            cpu_delta_ms(Some(300 * T100NS_PER_MS), 5 * T100NS_PER_MS),
            Some(0),
            "换进程时减法下溢会直接 panic 在采样路径上"
        );
        // (e) 不足 1ms 的增量诚实地报 0（这列的分辨率就是 1ms，别指望它测毫秒以下）。
        assert_eq!(cpu_delta_ms(Some(0), T100NS_PER_MS - 1), Some(0));

        // (f) 渲染：增量和窗口必须**一起**给。只有毫秒的话，`tree_cpu=1500ms` 到底是
        // "30 秒里烧的"（＝卡死）还是"5 分钟里烧的"（＝空闲）得去翻上一条的时间戳 ——
        // 现场文件是给人一眼判读的，不是一道交叉引用题。
        assert_eq!(column_cpu(Some(1_500), Some(30)), "tree_cpu=1500ms/30s");
        assert_eq!(column_cpu(None, None), "tree_cpu=-");
        // 窗口没跟着算出来时明写未知，不许偷偷当 0（`0s` 会把任何增量算成无穷大占比）。
        assert_eq!(column_cpu(Some(1_500), None), "tree_cpu=1500ms/-s");
        assert_eq!(column_cpu(Some(0), Some(0)), "tree_cpu=0ms/0s");

        // (g) 折总数的方向：**有一个进程问不到 ⇒ 整格没证据**，不许把"少问了一个"折成 0。
        // `0ms` 是这一列里唯一会指认错方向的读数（它的意思就是"挂起"），所以这一格只能空着。
        assert_eq!(fold_tree_cpu(&[]), None, "没有可数的孩子就没有证据");
        assert_eq!(fold_tree_cpu(&[(7, 3, true), (0, 10, true)]), Some(20));
        assert_eq!(
            fold_tree_cpu(&[(7, 3, true), (0, 0, false)]),
            None,
            "一个进程没问到就把整格标成未知：当 0 算会让每次卡死都被读成挂起"
        );
    }

    /// **危险水位与末尾读数**（2026-11-24 真机定标）：
    /// Win-lhcz-f 那轮最后一格是 `avail_commit=569MiB`，高于 512MiB 的压力阈值 ⇒
    /// 一条预报都没留，五分钟后进程消失，归因只剩最笼统的 silent_kill。
    #[test]
    fn commit_low_is_earlier_than_pressure_and_parses_last_reading() {
        let mb = 1024 * 1024;
        // 阈值关系用**行为**验证（直接比常量会被 clippy 判成"断言常量值"）：
        // 危险线（1GiB）晚于"还在正常"、早于压力线（512MiB）。
        let low = MemSample {
            sys_avail_commit: Some(569 * mb),
            ..Default::default()
        };
        assert!(
            under_commit_low(&low),
            "569MiB 必须算危险水位（真机就死在这一档）"
        );
        assert!(
            !under_commit_pressure(&low),
            "569MiB 不该触发 512MiB 的压力码 —— 正是这个空档让上次没留痕"
        );
        let ok = MemSample {
            sys_avail_commit: Some(2 * 1024 * mb),
            ..Default::default()
        };
        assert!(!under_commit_low(&ok));
        // 读不到就是 false（与压力判定同一条口径：不许把"读不到"说成"快死了"）。
        let unknown = MemSample::default();
        assert!(!under_commit_low(&unknown));
        assert!(last_avail_commit::<String>(&[]).is_none());
        let lines = vec![
            "----- 启动 a".to_string(),
            ">>> code=RUNTIME_MEM ws=80MiB avail_commit=1367MiB total_commit=40711MiB".to_string(),
            ">>> code=RUNTIME_MEM ws=81MiB avail_commit=569MiB total_commit=40711MiB".to_string(),
            ">>> 启动尝试".to_string(),
        ];
        assert_eq!(
            last_avail_commit(&lines),
            Some(569 * mb),
            "必须取最后一条读数"
        );
        // `-`（读不到）不许折成 0：0 会被读成"内存彻底用光"，那是另一种断言。
        let dash = vec![">>> code=RUNTIME_MEM avail_commit=-".to_string()];
        assert_eq!(last_avail_commit(&dash), None);
    }

    /// 内核压力等级的取值映射：只有 1/2/4 是合法档位，别的值一律当"读不到"。
    ///
    /// 这一条跨平台跑（纯函数）：macOS 专属的那半只验证"读得到"，映射语义在这里钉住。
    #[test]
    fn pressure_level_mapping_rejects_unknown_raw_values() {
        assert_eq!(pressure_level_from_raw(1), Some(1));
        assert_eq!(pressure_level_from_raw(2), Some(2));
        assert_eq!(pressure_level_from_raw(4), Some(4));
        for raw in [0, 3, 5, 99, -1] {
            assert_eq!(
                pressure_level_from_raw(raw),
                None,
                "raw={raw} 不是内核的合法档位，必须当读不到（不许猜）"
            );
        }
    }

    /// 平台压力等级与提交余量是**或**关系，不是把等级折成字节。
    ///
    /// 判据写成纯真值表（等级作为参数传入）而不是"真把机器压满"：macOS 上制造一次
    /// 真实内存压力会让整机（含正在跑的门禁）一起抖，而且结果不可复现。
    #[test]
    fn pressure_thresholds_combine_kernel_level_with_commit_headroom() {
        let mb = 1024 * 1024;
        // 等级映射：只有 ≥2 算"警告"，≥4 算"危急"，读不到（None）一律不算。
        assert!(!level_at_least(None, 2), "读不到等级不等于有压力");
        assert!(!level_at_least(Some(1), 2), "1 = 正常");
        assert!(level_at_least(Some(2), 2), "2 = 警告");
        assert!(!level_at_least(Some(2), 4), "警告还没到危急");
        assert!(level_at_least(Some(4), 4), "4 = 危急");

        let plenty = MemSample {
            sys_avail_commit: Some(COMMIT_LOW_BYTES + 4 * mb),
            ..Default::default()
        };
        // 余量充足 + 等级正常 ⇒ 一条都不报。
        assert!(!pressure_forecast(&plenty, Some(1)));
        assert!(!pressure_critical(&plenty, Some(1)));
        // 余量充足但内核已经在警告 ⇒ 仍要预报（macOS 的典型形状：压缩吃掉了"可回收页"）。
        assert!(pressure_forecast(&plenty, Some(2)));
        assert!(!pressure_critical(&plenty, Some(2)), "警告不是危急");
        // 余量充足但内核已经危急 ⇒ 直接进压力档。
        assert!(pressure_critical(&plenty, Some(4)));
        // 等级读不到时退回纯提交余量判据（Windows/Linux 的常态）。
        let squeezed = MemSample {
            sys_avail_commit: Some(COMMIT_PRESSURE_BYTES - mb),
            ..Default::default()
        };
        assert!(pressure_forecast(&squeezed, None));
        assert!(pressure_critical(&squeezed, None));
        // 什么都没有 ⇒ 一条都不报（"读不到"不等于"快死了"）。
        assert!(!pressure_forecast(&MemSample::default(), None));
        assert!(!pressure_critical(&MemSample::default(), None));
    }

    /// macOS 真读数：这一组判据的意义是「拆掉接线就红」。
    ///
    /// 2026-12-06 之前 `sample_cheap()` 在 macOS 上返回空结构、`macos_sample()` 只有峰值，
    /// 而**所有判据都是绿的** —— 因为没有一条断言"macOS 上应该读到什么"。
    /// 这几条就是那个缺口：把 `sample_cheap` 的 macOS 分支改回 `MemSample::default()`，
    /// 或把 `macos_sample` 的某一格去掉，这里必须红。
    #[cfg(target_os = "macos")]
    mod macos_readings {
        use super::*;

        #[test]
        fn sample_cheap_reports_real_working_set_and_system_memory() {
            let s = sample_cheap();
            assert!(s.has_any(), "macOS 的 cheap 采样必须至少有一格读数");
            let ws = s
                .working_set
                .expect("当前常驻必须读到（proc_pid_rusage / RUSAGE_INFO_V2）");
            assert!(ws > 0, "常驻不可能是 0：{ws}");
            let peak = s.peak_working_set.expect("峰值必须读到（getrusage）");
            assert!(
                peak >= ws / 2,
                "峰值 {peak} 远小于当前 {ws}：两个读的不是同一个进程？"
            );
            let total = s.sys_total_commit.expect("物理总量必须读到（hw.memsize）");
            assert!(
                total >= 1024 * 1024 * 1024,
                "物理总量 {total} 不像一台能跑本应用的机器"
            );
            let avail = s
                .sys_avail_commit
                .expect("可回收内存必须读到（vm_statistics64）");
            assert!(avail > 0, "可回收内存不可能是 0：{avail}");
            assert!(avail < total, "可回收 {avail} 不可能大于物理总量 {total}");
            let load = s
                .sys_memory_load_pct
                .expect("使用率必须由总量与可用量算出来");
            assert!(load <= 100, "使用率 {load}% 不可能超过 100");
            assert!(
                s.handles.is_some(),
                "打开的文件描述符数必须读到（pbi_nfiles）"
            );
            assert!(
                s.private_commit.is_some(),
                "phys_footprint 必须读到 —— 内存耗尽型崩溃只能靠这一格归因"
            );
        }

        #[test]
        fn footprint_is_reported_and_bounded_by_physical_memory() {
            // 判据方向很重要：脚印**可以**小于常驻（file-backed 页算常驻、不算脚印），
            // 所以这里判"读到了、且不超过物理内存"，不判"≥ 常驻"——后者会把正常读数判红
            // （2026-12-06 实测就红了一次，正是它自己）。
            let s = macos_sample();
            let commit = s
                .private_commit
                .expect("phys_footprint 必须读到：内存耗尽型崩溃只能靠这一格归因");
            assert!(commit > 0, "脚印不可能是 0");
            if let Some(total) = s.sys_total_commit {
                assert!(
                    commit <= total,
                    "脚印 {commit} 超过物理总量 {total}：视图/布局对不上"
                );
            }
        }

        #[test]
        fn rendered_line_has_no_dash_on_the_columns_macos_can_read() {
            // 这是最直接的一条"非空转"判据：把 `macos_sample` 里任何一格读数的接线拆掉，
            // 渲染出来的就是 `<k>=-`，这条立刻红。2026-12-06 之前该行只有 peak_ws 是真值，
            // 而所有判据都是绿的 —— 原因就是没人断言过"这一行应该有什么"。
            let line = sample(true).line();
            // 两条判据纪律，都是实测踩出来的：
            // ① 按**整字段**判，不按相邻子串判 —— `tree_commit=-` 里就藏着 `commit=-`，
            //    用 `contains("commit=-")` 会把一条正常的行判红。
            // ② 比较必须显式 `.as_str()` —— `&str == String` 在 Rust 里**静默为 false**
            //    （不是编译错、不是「内容比较」），于是判据会永远绿（2026-12-06 注入验证才抓到）。
            let missing = |key: &str| {
                // 渲染形状是 `<key>=-`（列名 + 等号 + 值），不是 `<key>-`。
                let want = format!("{key}=-");
                line.split_whitespace().any(|f| f == want.as_str())
            };
            for key in [
                "ws",
                "peak_ws",
                "commit",
                "avail_commit",
                "total_commit",
                "load",
                "handles",
            ] {
                assert!(!missing(key), "{key} 在 macOS 上不该是 `-`：{line}");
            }
            // GDI/USER 是 Windows 专有对象，macOS 上必须诚实地是 `-`（不许拿别的数冒充）。
            assert!(
                line.contains("gdi=-"),
                "GDI 是 Windows 专有，macOS 必须写 `-`：{line}"
            );
            assert!(
                line.contains("user=-"),
                "USER 是 Windows 专有，macOS 必须写 `-`：{line}"
            );
        }

        #[test]
        fn pressure_level_is_readable_from_the_kernel() {
            // 这条判的是**接线**：macOS 上 `kern.memorystatus_vm_pressure_level` 必须读得到。
            // 断言 `is_some()` 而不是"合法值之一"——后者在实现里只会返回 1/2/4 时是自证
            // （永远为真的判据），而"读不到"才是这套采样的真实退化形状。
            let level = platform_pressure_level()
                .expect("macOS 必须能读到内核压力等级（sysctl 口径变了？）");
            assert!([1u8, 2, 4].contains(&level), "压力等级出现未知值 {level}");
        }
    }
}
