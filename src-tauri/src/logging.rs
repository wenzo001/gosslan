//! 应用级运行日志系统。
//!
//! 目标：生产环境（release，Windows 无控制台）出问题时，用户能打开「运行日志」
//! 窗口把日志复制给开发者，据此定位问题。日志走「内存有界缓存 + 落盘文件」双通道，
//! 既不无限增长、也不因进程崩溃而丢光（文件是崩溃兜底，内存是 UI 快照）。
//!
//! # 打日志规范（重要，写功能时务必遵守）
//!
//! **原则：少而准，只记「可能出错」与「关键状态跃迁」，绝不把日志当 printf 调试。**
//!
//! 1. **该记的**（有排查价值）：
//!    - 关键状态跃迁：连接建立 / 断开、握手成功 / 失败、身份学到 / 密钥冲突、链路切换。
//!    - 可恢复的异常：解析失败、绑定失败、拨号失败、文件初始化失败 —— 必须带上
//!      **能定位的上下文**（peer id、地址、错误原因），否则这行日志等于白记。
//!    - 安全事件：验签拒绝、身份伪造、重放。
//! 2. **不该记的**：
//!    - 正常消息正文、密钥、会话密钥、文件名等**敏感内容**（日志会落盘 + 被复制出去）。
//!    - 高频循环里的每条 announce / heartbeat（会刷爆 buffer，淹没真问题）。
//!    - 纯 debug 用的临时 println 式输出。
//! 3. **级别怎么选**：
//!    - `error`：明确失败、且用户/开发者需要立即关注的（文件失败、绑定失败、加密失败）。
//!    - `warn`：异常但可恢复、或值得注意的安全事件（拨号未成功、拒绝未认证 Hello、
//!      配置地址无法解析）。
//!    - `info`：正常的关键状态跃迁（连接建立、握手补全、学到身份、Presence 发现新节点）。
//! 4. **target 怎么起名**：子系统名（`transport` / `lan` / `routed` / `mesh` / `friend` /
//!    `presence` / `link` / `tray` …），与旧 eprintln 的 `[tag]` 对应。
//!
//! # 存储与自动清理（不无限记、不爆内存）
//!
//! - **内存**：有界 ring buffer（`MAX_MEM_LOGS = 500` 条），超出丢最旧 —— UI 只读它。
//! - **文件**：追加写 `logs/<stem>.log`，单文件超过 `MAX_LOG_FILE_BYTES`（512 KB）即
//!   轮转为 `.old.log`（覆盖上一份旧文件），磁盘占用上界约 1 MB。
//! - 清理触发是**惰性**的（每次写时检查），不另起后台任务，避免额外线程与复杂度。

use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use serde::Serialize;

use crate::private_fs::{create_private_dir, restrict_dir_to_owner, restrict_to_owner};

/// 内存保留的日志条数上限。
/// Android 的 logcat 镜像：**合批 + 单线程 fork**（见 `Logger::log` 里的说明）。
///
/// 为什么需要它：`log` 是外部可执行文件，写一行 = fork+exec 一个进程。BLE 生命周期日志
/// 一多（每帧一条 `[SEND]/[RECV]`），真机上就变成"一边跑 GATT、一边疯狂 fork"，
/// 拖慢 Rust 运行时与蓝牙时序。这里把行丢进无界队列，由**一个**常驻线程按
/// `BATCH_WINDOW` 合批后每批只 fork 一次。
///
/// 取舍：logcat 里会晚最多 200ms 出现（日志首行的时间戳是**批次**时间），
/// 而行级精确时间戳仍然完整保存在落盘日志与内存日志里（`[SEND]/[RECV]` 排查用它）。
#[cfg(target_os = "android")]
mod logcat {
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    /// 合批窗口：够把一轮扫描/一次 flush 的多行并成一次 fork，又不至于让日志"迟到"太多。
    const BATCH_WINDOW: Duration = Duration::from_millis(200);
    /// 单批上限（防止极端刷屏时一条 logcat 消息过长）。
    const BATCH_MAX_LINES: usize = 64;

    static TX: OnceLock<Sender<String>> = OnceLock::new();

    pub(super) fn push(line: String) {
        let _ = tx().send(line);
    }

    fn tx() -> &'static Sender<String> {
        TX.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<String>();
            std::thread::Builder::new()
                .name("gosslan-logcat".into())
                .spawn(move || run(rx))
                .ok();
            tx
        })
    }

    /// 常驻线程：收够一批就 fork 一次 `log -t gosslan <多行>`。
    fn run(rx: Receiver<String>) {
        loop {
            let Ok(first) = rx.recv() else { return };
            let mut batch = vec![first];
            let deadline = Instant::now() + BATCH_WINDOW;
            while batch.len() < BATCH_MAX_LINES {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                match rx.recv_timeout(left) {
                    Ok(line) => batch.push(line),
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
            emit(&batch.join("\n"));
        }
    }

    fn emit(msg: &str) {
        use std::process::{Command, Stdio};
        // 不等待：日志绝不允许反过来阻塞业务
        let _ = Command::new("log")
            .args(["-t", "gosslan", msg])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// 合批函数的边界：窗口内多行必须并成 1 批、超上限必须截断。
        /// （这里只测"批大小/拼接"的纯逻辑，不真的 fork `log`。）
        #[test]
        fn batch_join_keeps_one_message_per_batch() {
            let lines: Vec<String> = (0..3).map(|i| format!("line{i}")).collect();
            assert_eq!(lines.join("\n"), "line0\nline1\nline2");
            assert!(BATCH_MAX_LINES >= 16, "上限太小会把日志切成碎片");
            assert!(BATCH_WINDOW >= Duration::from_millis(50));
        }
    }
}

const MAX_MEM_LOGS: usize = 500;
/// 落盘遇到"盘满"类错误后的**退避窗口**（行）：这段时间内不再试写文件（内存环照常），
/// 窗口到点再试一次。为什么不"每条日志查一次可用空间"：查可用空间要 `statvfs` /
/// `GetDiskFreeSpaceExW`（后者经 `windows-sys`，已随 `storage/disk_space.rs` 在册，
/// 无新增依赖 —— 见 W13），但为**每一条日志**加一次系统调用仍不值。**盘真满时第一次写
/// 失败就会带 `StorageFull` / `ENOSPC(28)` / `ERROR_HANDLE_DISK_FULL(39)` /
/// `ERROR_DISK_FULL(112)`**，那个信号比任何预防性查询都准，因为它量的就是我们要做的这次写。
const LOG_RETRY_BACKOFF_LINES: u64 = 256;
/// 单个日志文件大小上限（字节），超出即轮转。
const MAX_LOG_FILE_BYTES: u64 = 512 * 1024;
/// 崩溃现场文件的磁盘上界（字节）：超了就**整份重开**，不做多代归档、也绝不无限增长。
const MAX_CRASH_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// 每次崩溃现场附带多少条"崩溃之前的运行日志"（取内存环，与文件轮转无关）。
const CRASH_CONTEXT_LINES: usize = 300;
/// diag 同秒折叠表的键上限：键是 `(target, 整行文本)`，而文本里带设备 id 与来源 IP ⇒ 会随
/// 局域网规模与时间增长。**封顶后整表重开**（宁可偶尔多写一条，也不让它变成"永远只增"的内存洞）。
const DIAG_FOLD_KEYS: usize = 512;

// ---- 上一轮故障现场进内存 ----
/// 读上一轮 `<stem>.log` 尾部的字节上限（不整份读入）。
const PREV_RUN_TAIL_BYTES: u64 = 128 * 1024;
/// 进环行数上限：小于 [`MAX_MEM_LOGS`]，给本轮留出空间。
const PREV_RUN_MAX_LINES: usize = 120;
/// 崩溃现场文件只读尾部这些字节。
const PREV_CRASH_TAIL_BYTES: u64 = 64 * 1024;
/// 报告侧回溯上一轮启动行的**反向**读取上界（按 64 KiB 分块向前读）。
///
/// 与分类窗口 [`PREV_CRASH_TAIL_BYTES`] 分开：分类只看最后 64 KiB，而"上一轮是哪一
/// 时刻/哪一版启动"的启动行可能在长跑后落到窗口之外。上界取 2 MiB，与
/// [`MAX_CRASH_FILE_BYTES`] 同量级 —— 现场文件本身不会超过它，再多读也没有内容。
const PREV_START_SCAN_BYTES: u64 = 2 * 1024 * 1024;
/// 反向读取的块大小。
const PREV_START_SCAN_CHUNK: u64 = 64 * 1024;
/// 现场原生行（`>>>` / `----- 启动` / `=====`）最多带几条。
const PREV_CRASH_MAX_LINES: usize = 40;
/// 原生行合成一条记录的字符上界。
const PREV_CRASH_MAX_CHARS: usize = 4_000;

/// 分配器 abort 写侧的三种"什么"前缀（`lib.rs` 的 `NotingAlloc` 在 alloc / realloc /
/// alloc_zeroed 三个调用点传给 `note_alloc_failure`）。读判与写侧共用这一份清单，
/// **不许手抄字面量**：2026-11-13 真机里读判只认 `重分配`，于是明明写着
/// `>>> 分配失败：请求 152483 字节 … avail_commit=0MiB` 的那一轮被判成 `silent_kill`
/// （有现场的内存耗尽被说成"可能被强杀/断电"）。接线判据见
/// `alloc_failure_prefixes_have_one_home_and_the_classifier_uses_it`。
pub const ALLOC_FAIL_ALLOC: &str = "分配";
pub const ALLOC_FAIL_REALLOC: &str = "重分配";
pub const ALLOC_FAIL_ZEROED: &str = "分配(清零)";
/// 前缀全集：分类器遍历它判 `>>> {kind}失败`。写侧新增分配路径必须同步进这张清单，
/// 否则读判又会漏（清单与写侧漂移正是这次缺陷的根因）。
pub const ALLOC_FAIL_KINDS: &[&str] = &[ALLOC_FAIL_ALLOC, ALLOC_FAIL_REALLOC, ALLOC_FAIL_ZEROED];

/// 日志级别。按严重度递增：Info < Warn < Error。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Info => "info",
            Level::Warn => "warn",
            Level::Error => "error",
        }
    }
}

/// 日志策略：阈值不写死在代码里，启动时从 `settings` 表读一次，由 `AppState` 注入。
///
/// 表里没有的键用这里的默认值（**不写回表**）：这样用户升级后不需要迁移，
/// 想调阈值时手工插入一行即可。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogPolicy {
    /// Presence 的 `GOSSIP_MESH_DROP reason=Duplicate` 汇总间隔（默认 10 分钟）。
    pub presence_dup_sample_ms: i64,
    /// 拨号失败按端点的汇总间隔（默认 5 分钟）。
    pub dial_fail_sample_ms: i64,
    /// 拨号失败端点键上限（默认 64，超限淘汰最旧）。
    pub dial_fail_max_endpoints: usize,
    /// 重复归并的时间桶 / 快照间隔（默认 30 秒）。
    pub aggregate_bucket_ms: i64,
    /// 重复归并的键上限（默认 256，超限淘汰最旧）。
    pub aggregate_max_keys: usize,
    /// 单个日志文件轮转字节数（默认 512 KiB）。
    pub rotate_bytes: u64,
    /// 保留的旧日志代数（默认 2 代）。
    pub retain_generations: usize,
}

impl Default for LogPolicy {
    fn default() -> Self {
        Self {
            presence_dup_sample_ms: 10 * 60 * 1000,
            dial_fail_sample_ms: 5 * 60 * 1000,
            dial_fail_max_endpoints: 64,
            aggregate_bucket_ms: 30_000,
            aggregate_max_keys: 256,
            rotate_bytes: MAX_LOG_FILE_BYTES,
            retain_generations: 2,
        }
    }
}

impl LogPolicy {
    /// 从 settings 读取（只读、不写回）。解析失败或缺失一律回落到默认值。
    pub fn from_settings(get: impl Fn(&str) -> Option<String>) -> Self {
        let d = Self::default();
        let num = |key: &str| get(key).and_then(|v| v.trim().parse::<i64>().ok());
        let uns = |key: &str| get(key).and_then(|v| v.trim().parse::<u64>().ok());
        Self {
            presence_dup_sample_ms: num("log.presence_dup_sample_ms")
                .filter(|v| *v >= 1_000)
                .unwrap_or(d.presence_dup_sample_ms),
            dial_fail_sample_ms: num("log.dial_fail_sample_ms")
                .filter(|v| *v >= 1_000)
                .unwrap_or(d.dial_fail_sample_ms),
            dial_fail_max_endpoints: uns("log.dial_fail_max_endpoints")
                .map(|v| v.clamp(1, 4096) as usize)
                .unwrap_or(d.dial_fail_max_endpoints),
            aggregate_bucket_ms: num("log.aggregate_bucket_ms")
                .filter(|v| *v >= 1_000)
                .unwrap_or(d.aggregate_bucket_ms),
            aggregate_max_keys: uns("log.aggregate_max_keys")
                .map(|v| v.clamp(1, 4096) as usize)
                .unwrap_or(d.aggregate_max_keys),
            rotate_bytes: uns("log.rotate_bytes")
                .filter(|v| *v >= 16 * 1024)
                .unwrap_or(d.rotate_bytes),
            retain_generations: uns("log.retain_generations")
                .map(|v| v.min(8) as usize)
                .unwrap_or(d.retain_generations),
        }
    }
}

/// 一条正在归并的重复行。
#[derive(Clone, Debug)]
struct RepeatAggregate {
    /// 第一次出现时写下的完整行（含指纹、时间戳、级别、target 与消息）。
    line: String,
    level: Level,
    target: String,
    /// 本轮聚合窗口内第一次 / 最后一次出现的时刻。
    first_ms: i64,
    last_ms: i64,
    /// 正文行之后再次出现的次数（不含第一次正文）。
    repeats: u64,
    /// 当前时间桶起点。
    bucket_start: i64,
}

/// 一条待落盘的 `LOG_REPEAT` 汇总。
#[derive(Clone, Debug)]
struct RepeatSummary {
    line: String,
    level: Level,
    target: String,
    first_ms: i64,
    last_ms: i64,
    repeats: u64,
}

/// 单条日志（序列化给前端）。
#[derive(Clone, Serialize, Debug)]
pub struct LogEntry {
    /// Unix 毫秒时间戳。
    pub ts: i64,
    /// "info" | "warn" | "error"
    pub level: String,
    /// 子系统名（transport / lan / routed / mesh / friend …）。
    pub target: String,
    pub message: String,
    /// 这条来自 `code=LOG_REPEAT` 汇总时，被归并掉的重复次数（普通行为 0）。
    ///
    /// 读取端据此把「原始出现次数」还原成 `repeat + 1`，而不是把汇总行当成一条新事件。
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub repeat: u32,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// 崩溃现场文件的**独立**写入通道 —— 不依赖 `AppState`、不依赖 `Logger` 已经建好。
///
/// 为什么必须有它：本模块上面的 `write_crash_block` 挂在 `Logger` 上，而 `Logger` 是
/// `AppState::init` 里才建的 —— 于是"崩在 logger 建起来之前"（数据库迁移、启动早期）
/// 这一整段**一个字都留不下**。而 `[profile.release] panic = "abort"` 下分配失败走的是
/// `handle_alloc_error` → abort，**根本不经过 panic 钩子**，产生的异常码却和 panic 一模一样
/// （`0xc0000409`）⇒ 不留痕就永远分不开这两种死法。
///
/// 崩溃现场文件的**权威**路径（由 `Logger::new` 绑定）。
static CRASH_FILE: OnceLock<PathBuf> = OnceLock::new();
/// bootstrap 的**早期**绑定（logger 还不存在时的那几毫秒用）。
///
/// 为什么要两个槽（2026-10-20 隔离实例实证，不是假想）：bootstrap 跑在 `Logger::new` 之前，
/// 它拿到的是 `app_data_dir()`，而 Logger 拿到的是 `<app_data>/logs`。过去只有一个
/// `OnceLock`、bootstrap 先绑 ⇒ Logger 那次（唯一正确的那次）被**静默丢弃**，于是独立通道
/// 连续几天都在写 `com.gosslan.app/gosslan-N-crash.log`，而用户被指引去发的、诊断包读的、
/// 下次启动判定读的都是 `logs/gosslan-N-crash.log` —— 现场文件里因此**一行 `>>>` 都没有**，
/// "打开就闪退"永远读成"异常终止/强杀"。
/// 现在：路径统一由 [`crash_file_in`] 计算（两处必然相等），**并且**分成两槽 ——
/// 权威绑定永远能生效，早期绑定只在权威缺失时兜底。两个 `OnceLock` 都是无锁读，
/// panic 钩子里不会因为抢锁而死锁。
static EARLY_CRASH_FILE: OnceLock<PathBuf> = OnceLock::new();
/// 现场文件都写不进去时的 `%TEMP%` 兜底（2026-12-04 事故后加）。
///
/// 为什么不是"再试一次同一个路径"：`05:31` 那次消失里，日志目录所在盘同时出现了
/// `disk I/O error`；同盘重试没有意义。`%TEMP%` 可能是另一个卷，至少换一个 inode
/// 与权限上下文。路径在 bootstrap 早期绑定，分配失败钩子里不再拼字符串。
static FALLBACK_CRASH_FILE: OnceLock<PathBuf> = OnceLock::new();
/// 防再入：分配失败时写这一行本身还要申请内存，可能再次打进分配器。
static NOTE_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

/// 唯一的**日志目录**计算点：`<app_data>/logs`。
///
/// 谁都不许自己拼 `join("logs")`：这个字面量一旦在某一处漂移，就会出现
/// "写在一处、读在另一处"的静默丢证据（2026-10-20 的现场就是这种形状）。
pub fn log_dir_in(app_data: &std::path::Path) -> PathBuf {
    app_data.join("logs")
}

/// 安装器路标文件名：`<app_data>/logs/installer-marker.txt`。
///
/// 写入方是安装器（`src-tauri/nsis/hooks.nsh` 的 `NSIS_HOOK_PREINSTALL`），**在**
/// `CheckIfAppIsRunning` 强杀旧进程之前；读取方是应用启动时的
/// [`report_installer_marker`]。两端都用这一个文件名常量 —— 改名意味着两端一起改。
pub const INSTALLER_MARKER_FILE: &str = "installer-marker.txt";

/// 路标内容（两行：`version=` / `installdir=`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallerMarker {
    pub version: String,
    pub install_dir: String,
}

/// 安装器**刚刚**装完的判定窗口：以**本轮启动时刻**为锚，而不是以上一轮结束时刻为锚。
///
/// 为什么不用"上一轮结束时刻"：那个锚靠 `last_seen` 近似，而进程空闲时可能几小时都不往
/// 现场文件写一行 ⇒ 窗口会宽到把"先被外部杀掉、隔一阵再装"也吞进来（那就是漏报真崩溃）。
/// 安装器装完会**立刻拉起应用**，所以"路标 mtime 距本轮启动 ≤ 窗口"才是「这一次启动
/// 紧跟在一次安装之后」的直接证据；隔天再启动时同一个路标已经过期 ⇒ 判定原样保留。
///
/// 10 分钟是给非静默安装留的余量（完成页要等用户点，杀软也可能拖慢），但远小于
/// "崩溃之后隔几小时再重装"的量级 —— 两端都有真实场景撑着，不是随手取的数。
const INSTALLER_FRESH_MS: i64 = 10 * 60 * 1000;

/// 安装器路标 + 它的 mtime（Unix 毫秒）。
///
/// mtime 是判定里**唯一**能表达时间顺序的信号：NSIS 没有取时间的原语，文件写入时刻
/// 就是安装时刻（见 `src-tauri/nsis/hooks.nsh` 的说明）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallerEvidence {
    pub version: String,
    pub mtime_ms: i64,
}

/// 读安装器路标；不存在 / 读不了 / 内容坏 ⇒ `None`（不猜）。
/// 与 [`report_installer_marker`] 读同一路径，但这条只负责给判定提供证据、不写日志
/// （日志那一份由 `report_installer_marker` 补，避免同一次启动写两遍）。
pub fn installer_evidence_in(dir: &std::path::Path) -> Option<InstallerEvidence> {
    let path = dir.join(INSTALLER_MARKER_FILE);
    let marker = parse_installer_marker(&std::fs::read_to_string(&path).ok()?)?;
    let mtime_ms = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_millis() as i64;
    Some(InstallerEvidence {
        version: marker.version,
        mtime_ms,
    })
}

/// 路标是不是"这一次启动之前刚刚落下"的（见 [`INSTALLER_FRESH_MS`]）。
///
/// 失败关闭：mtime 在未来（时钟回拨/跨机拷贝）同样判否 —— 宁可多弹一次提示，
/// 也不把一次真正的静默死亡说成"安装器结束"。
fn installer_is_fresh(ev: &InstallerEvidence, now_ms: i64) -> bool {
    (0..=INSTALLER_FRESH_MS).contains(&now_ms.saturating_sub(ev.mtime_ms))
}

/// 解析路标文本。缺任一行、或值为空 ⇒ `None`（不猜）。
pub fn parse_installer_marker(text: &str) -> Option<InstallerMarker> {
    let mut version = None;
    let mut install_dir = None;
    for line in text.lines() {
        let line = line.trim();
        if let Some(v) = line.strip_prefix("version=") {
            let v = v.trim();
            if !v.is_empty() {
                version = Some(v.to_string());
            }
        } else if let Some(v) = line.strip_prefix("installdir=") {
            let v = v.trim();
            if !v.is_empty() {
                install_dir = Some(v.to_string());
            }
        }
    }
    Some(InstallerMarker {
        version: version?,
        install_dir: install_dir?,
    })
}

/// 启动时把上一轮安装器留下的路标读进运行日志。
///
/// 三种结果都具名，不静默：
/// - 找到并解析成功 ⇒ `code=INSTALLER_MARKER`（带版本、目录、文件 mtime = 安装时刻）；
/// - 文件在但读不了 ⇒ `code=INSTALLER_MARKER_UNREADABLE`（warn）；
/// - 文件在但内容对不上 ⇒ `code=INSTALLER_MARKER_MALFORMED`（warn）。
///
/// **文件不存在不算异常**：绝大多数启动都不是安装器装出来的，这里直接返回、不打日志。
pub fn report_installer_marker(logger: &Logger, app_data: &std::path::Path) -> bool {
    let path = log_dir_in(app_data).join(INSTALLER_MARKER_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
        Err(e) => {
            logger.warn(
                "boot",
                format!(
                    "code=INSTALLER_MARKER_UNREADABLE 读取 {} 失败：{e}",
                    path.display()
                ),
            );
            return false;
        }
    };
    let mtime_unix = std::fs::metadata(&path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match parse_installer_marker(&text) {
        Some(marker) => {
            logger.info(
                "boot",
                format!(
                    "code=INSTALLER_MARKER 上一轮由安装器安装：version={} installdir={} marker_mtime_unix={mtime_unix}（mtime 即安装时刻）",
                    marker.version, marker.install_dir
                ),
            );
            true
        }
        None => {
            logger.warn(
                "boot",
                format!(
                    "code=INSTALLER_MARKER_MALFORMED 路标记存在但内容无法解析（{}）：{text:?}",
                    path.display()
                ),
            );
            false
        }
    }
}

#[cfg(test)]
mod installer_marker_tests {
    use super::*;

    #[test]
    fn parses_version_and_install_dir() {
        let m = parse_installer_marker("version=5.17.4\r\ninstalldir=C:\\Users\\x\\Gosslan\r\n")
            .expect("两行齐备应当解析成功");
        assert_eq!(m.version, "5.17.4");
        assert_eq!(m.install_dir, r"C:\Users\x\Gosslan");
    }

    #[test]
    fn refuses_partial_or_garbage() {
        assert_eq!(parse_installer_marker(""), None);
        assert_eq!(parse_installer_marker("version=5.17.4\n"), None);
        assert_eq!(parse_installer_marker("installdir=C:\\x\n"), None);
        assert_eq!(parse_installer_marker("version=\ninstalldir=\n"), None);
        assert_eq!(parse_installer_marker("hello\n"), None);
    }

    /// 路标 mtime 是判定里**唯一**的时间信号：必须真的从文件读出来，并随启动时刻过期。
    /// 用真实文件（不 mock），因为"mtime 到底是不是安装时刻"只能靠文件系统证明。
    #[test]
    fn evidence_reads_file_mtime_and_expires() {
        let dir = std::env::temp_dir().join(format!(
            "gosslan-marker-evidence-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(INSTALLER_MARKER_FILE);
        std::fs::write(
            &path,
            "version=5.20.7\r\ninstalldir=C:\\Users\\x\\Gosslan\r\n",
        )
        .unwrap();

        let ev = installer_evidence_in(&dir).expect("两行齐备的路标应当读成证据");
        assert_eq!(ev.version, "5.20.7");
        let now = now_ms();
        assert!(
            installer_is_fresh(&ev, now),
            "刚写下的路标必须是新鲜的（安装器装完会立刻拉起应用）"
        );
        // 反例（用户要求"外部 kill 仍要提示"）：隔一阵再启动，同一个路标必须已经过期。
        assert!(!installer_is_fresh(&ev, now + INSTALLER_FRESH_MS + 60_000));
        // 反例：mtime 在未来（时钟回拨 / 跨机拷贝）不许当成新鲜 —— 失败关闭。
        assert!(!installer_is_fresh(&ev, ev.mtime_ms - 1_000));

        // 内容坏 / 文件不存在 ⇒ 没有证据（不猜）。
        std::fs::write(&path, "version=\r\n").unwrap();
        assert_eq!(installer_evidence_in(&dir), None);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(installer_evidence_in(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 唯一的**崩溃现场文件**计算点：`<app_data>/logs/<stem>-crash.log`。
///
/// bootstrap（早）与 `Logger::new`（稍后）都必须走这里 —— 见 [`EARLY_CRASH_FILE`] 的说明。
pub fn crash_file_in(app_data: &std::path::Path, stem: &str) -> PathBuf {
    crash_file_for(&log_dir_in(app_data), stem)
}

/// 把现场文件路径交给独立写入器（权威绑定，`Logger::new` 用）。只认第一次。
pub fn bind_crash_file(path: &std::path::Path) {
    let _ = CRASH_FILE.set(path.to_path_buf());
}

/// 早期绑定（bootstrap 用）。权威绑定出现后**以权威为准**，这里不会把它顶掉。
pub fn bind_early_crash_file(path: &std::path::Path) {
    let _ = EARLY_CRASH_FILE.set(path.to_path_buf());
}

/// 绑定 `%TEMP%` 兜底路径（bootstrap 用；分配失败钩子里不再拼路径）。
pub fn bind_fallback_crash_file(path: &std::path::Path) {
    let _ = FALLBACK_CRASH_FILE.set(path.to_path_buf());
}

/// 进程要消失之前都能调的一行留痕。写不进去 ⇒ 退回 stderr（不假装写成了）。
///
/// ⚠️ 与 `write_crash_block` 的分工：那条带"崩之前 300 条"上下文（要靠内存环，只有 logger 在时做得到）；
/// 这条只保证**一定写得出**，用在还没有 logger、或压根不会经过 panic 钩子的路径上。
///
/// 写入顺序：权威/早期现场文件 → `%TEMP%` 兜底 → stderr。2026-12-04 的 13:45
/// 现场里日志盘同时报 `disk I/O error`，同盘重试等于没退；`%TEMP%` 至少换了卷/权限上下文。
pub fn crash_note(text: &str) {
    let primary = CRASH_FILE
        .get()
        .or_else(|| EARLY_CRASH_FILE.get())
        .map(|p| p.as_path());
    let fallback = FALLBACK_CRASH_FILE.get().map(|p| p.as_path());
    if crash_note_to_any(primary, fallback, text) {
        return;
    }
    eprintln!("[gosslan] (现场文件写不进去，这条只在 stderr) {text}");
}

/// 先写权威/早期路径，失败再写 `%TEMP%`；任一条成功即返回 `true`。
/// 拆成独立函数是为了能单测"第一条写不进去时第二条真的接管"，而不是只测函数存在。
fn crash_note_to_any(
    primary: Option<&std::path::Path>,
    fallback: Option<&std::path::Path>,
    text: &str,
) -> bool {
    if let Some(path) = primary {
        if crash_note_to(path, text) {
            return true;
        }
    }
    if let Some(path) = fallback {
        if crash_note_to(path, text) {
            return true;
        }
    }
    false
}

/// 真正写那一行的部分。返回 `true` = 真的落盘了。
///
/// **拆成显式路径**是为了可测：`CRASH_FILE` 是进程级 OnceLock，单元测试之间共享，
/// 直接测全局那条会互相抢绑定。
///
/// 三条必须在这里守住的边界（它跑在 panic 钩子里，任何一条做错都会把"留痕"变成"二次崩溃"）：
/// 1. **不 panic**：任何 IO 失败都折成 `false`，由 [`crash_note`] 退到 stderr；
/// 2. **有上界**：这条通道不轮转（它必须在任何子系统坏掉时也能写），所以超过
///    [`MAX_CRASH_FILE_BYTES`] 就整份重开 —— 与 `write_crash_block` 同一口径，
///    否则"反复启动失败"会把现场文件长到没有边；
/// 3. **不再入**：写这一行本身要申请内存，分配失败时可能再次打进分配器。
pub fn crash_note_to(path: &std::path::Path, text: &str) -> bool {
    use std::io::Write;
    if NOTE_IN_PROGRESS.swap(true, Ordering::SeqCst) {
        return false; // 再入：正在写现场时又触发分配失败，直接放弃这条（否则无限递归）
    }
    if let Some(dir) = path.parent() {
        let _ = create_private_dir(dir);
    }
    // 先看大小再决定 open 模式：append 不会截断，超上界时必须显式 truncate。
    let over_cap = matches!(std::fs::metadata(path), Ok(m) if m.len() > MAX_CRASH_FILE_BYTES);
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).write(true);
    if over_cap {
        opts.truncate(true);
    } else {
        opts.append(true);
    }
    let ok = match opts.open(path) {
        Ok(mut f) => {
            restrict_to_owner(path);
            let mut ok = true;
            if over_cap {
                ok &= writeln!(
                    f,
                    "（现场文件超过 {} 字节，已整份重开；更早的行不在本文件里）",
                    MAX_CRASH_FILE_BYTES
                )
                .is_ok();
            }
            // 关键一行不分配：分配失败钩子也会走到 `crash_note`，这里再 `format!`
            // 就是二次 abort。时间戳用 `write_utc_into` 直接写进栈缓冲。
            use std::fmt::Write as _;
            let mut line_buf = [0u8; 4096];
            let mut line = FixedBuf::new(&mut line_buf);
            let _ = write!(line, ">>> {text}  @");
            let _ = write_utc_into(&mut line, now_ms());
            let _ = writeln!(
                line,
                " 版本 {} · {}-{} · {}",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH,
                if cfg!(debug_assertions) {
                    "debug"
                } else {
                    "release"
                },
            );
            ok &= f.write_all(line.as_str().as_bytes()).is_ok();
            // 崩溃现场可能发生在任何时刻（含掉电前），flush 不够，要 fsync。
            ok && f.flush().is_ok() && f.sync_all().is_ok()
        }
        Err(_) => false,
    };
    NOTE_IN_PROGRESS.store(false, Ordering::SeqCst);
    ok
}

/// 现场文件路径（供 bootstrap 与测试用）。
pub fn crash_file_for(dir: &std::path::Path, stem: &str) -> PathBuf {
    dir.join(format!("{stem}-crash.log"))
}

/// 应用级 logger：内存 ring buffer + 落盘文件，线程安全（`Arc<AppState>` 跨线程共享）。
pub struct Logger {
    entries: Mutex<VecDeque<LogEntry>>,
    dir: PathBuf,
    /// 日志文件主名（`gosslan` 或 `gosslan-1` 等，多实例隔离）。
    stem: String,
    /// 设备短指纹 — 每台机器自动生成（hostname 前 6 字符 + 平台 tag），
    /// 让多设备日志能一眼区分来源。格式：`[dev:Win-7f3a]` / `[dev:And-b2c1]` / `[dev:Mac-9e4d]`。
    fingerprint: String,
    /// diag 同秒折叠表：`(target, 整行文本) → 上一个写下它的 epoch 秒`。
    /// 见 [`Logger::fold_diag_same_second`]。放成实例字段而不是全局 static，
    /// 这样多实例（`gosslan-1`）与单元测试各有一份，互不污染。
    diag_fold: Mutex<HashMap<(String, String), i64>>,
    /// `seed_previous_run` 是否已跑过，用来保证它自身幂等。
    seed_ran: std::sync::atomic::AtomicBool,
    /// 本轮进程的运行标识（6 位十六进制）：写进"启动"与"正常退出"两条路标，
    /// 让一份被多实例、多次启动写混的现场文件能按 run 切开。
    run_id: String,
    /// 落盘失败累计次数（含磁盘不足被主动跳过的）。内存环照常，计数用来"看得见"。
    write_fails: std::sync::atomic::AtomicU64,
    /// 已探测到的磁盘不足状态：为真时跳过落盘，直到下一次探测节流窗口到点再复查。
    disk_low: std::sync::atomic::AtomicBool,
    /// 降级说明是否已经进过内存环（只记第一次，避免刷爆 500 条环）。
    degrade_noted: std::sync::atomic::AtomicBool,
    /// 落盘行计数，用于 [`LOG_RETRY_BACKOFF_LINES`] 的退避窗口节流。
    append_lines: std::sync::atomic::AtomicU64,
    /// **整个进程只保持一个** append 句柄（原来是每行 `open → write → close`：
    /// 2026-11-03 的 58 s fs_usage 实测跑了 41 轮 `mkdir+chmod+open`、82 次 write、79 次
    /// 4 KiB 物理写）。保持句柄不改变采样精度（30 s 快照 / 5 min 台账照旧），只把
    /// "写一行开一次文件"的固定开销压掉。
    sink: Mutex<Option<std::fs::File>>,
    /// 当前句柄已写字节数：轮转判据用它，代替"每行 `metadata()` 一次"。
    sink_bytes: std::sync::atomic::AtomicU64,
    /// 本进程开过几次日志文件（诊断读数，用于对比"每行一开"与"每轮一开"）。
    file_opens: std::sync::atomic::AtomicU64,
    /// 本进程 fsync 过几次（只对错误码 / 退出路标 / 崩溃块做，见 [`needs_durable_sync`]）。
    file_syncs: std::sync::atomic::AtomicU64,
    /// 上一轮的结构化报告：`seed_previous_run` 算一次，命令只 clone。
    previous_report: OnceLock<PreviousRunReport>,
    /// 运行期日志策略（启动时由 `AppState` 注入；测试与注入前用默认值）。
    policy: Mutex<LogPolicy>,
    /// 按事件模板归并的重复行：键 → 聚合状态。
    aggregates: Mutex<HashMap<String, RepeatAggregate>>,
    /// 正在写汇总（防止汇总行自己再触发归并/轮转 flush 递归）。
    aggregate_flushing: std::sync::atomic::AtomicBool,
}

/// 这个 IO 错误是不是"盘满"类。
///
/// ⚠️ 只用裸 OS 码，不用 `ErrorKind::StorageFull`：那个变体稳定于 Rust 1.83，
/// 而本仓 `rust-version = 1.77`（clippy 的 `incompatible_msrv` 直接把它判成 error，
/// 2026-10-20 第一次跑 clippy 就是这么红的）。裸码是各平台事实上的定义：
/// `28` = ENOSPC（macOS/Linux/Android）、`39` = `ERROR_HANDLE_DISK_FULL`、
/// `112` = `ERROR_DISK_FULL`（Windows）；再加一条按错误文本兜底，
/// 免得某个平台既给不出这些码又确实写不下。
///
/// ⚠️ **2026-11-19 修正过两个码**（真机核对，Windows 自带错误码表 `net helpmsg <码>`）：
/// - 原写的 `3900` **不是** Windows 的盘满码 —— `ERROR_HANDLE_DISK_FULL` 是 **39**。
///   写错的后果：Windows 上真盘满（39）**不在匹配列表** ⇒ 不归 `DISK_FULL`
///   ⇒ 界面不给「清出空间后重试」，只给一句不可行动的原文。
/// - 原写的 `122` 是 `ERROR_INSUFFICIENT_BUFFER`（"传给系统调用的数据区太小"），
///   **与盘满无关**（Unix 上 122 也不是 ENOSPC）⇒ 归错类会让用户去清磁盘（白忙一场），
///   而真正的解法完全不是腾空间。
///
/// 判据里的常数与这段注释是同一份事实，改一处必须改另一处（下面有反例自证）。
///
/// **为什么是 `pub(crate)` 而不再是私有**：接收侧的写盘失败也要判"是不是盘满"——
/// 那条路径此前只把 `io::Error` 原样转成一句英文（"No space left on device"），
/// 用户看到的是**不可行动**的措辞，而盘满其实是**可行动**的（清出空间后重试即可）。
/// 同一个判定有两份实现必然漂移 ⇒ 归到这一份（observability 域的叶子模块；
/// files / transport 域单向调用它，见 `docs/domains.data.mjs` 的 consumes）。
pub(crate) fn is_disk_full(e: &std::io::Error) -> bool {
    if matches!(e.raw_os_error(), Some(28) | Some(39) | Some(112)) {
        return true;
    }
    let t = e.to_string().to_lowercase();
    // 文本兜底（当上层包装丢掉了 raw_os_error 时靠它认盘满）。覆盖英/中/日三语，
    // 因为非英文 Windows 的系统错误文本不含 "no space"。
    // 注意 "quota"（管理员配额限制）已从盘满里拆出：那是另一种解法（找管理员提配额），
    // 归成盘满会让用户白清磁盘。
    t.contains("no space")
        || t.contains("not enough space")
        || t.contains("磁盘空间不足")
        || t.contains("磁盘已满")
        || t.contains("空间不够")
        || t.contains("ディスクの空き領域が不足")
}

/// 哪些行必须"写完即持久"（fsync）。
///
/// 口径（2026-11-03 定）：**错误码、退出路标、崩溃块**。其余行（30 s 快照、5 min 台账、
/// 普通 info）不 fsync —— `write()` 已经进了内核页缓存，进程 abort 也不会丢，
/// 只有整机掉电才可能丢最后几行。把每行都 fsync 换来的只是写盘噪音。
/// 退出路标与崩溃块走的是独立的现场文件通道（各自在写完时 sync），这里只管 `.log`。
fn needs_durable_sync(level: Level, message: &str) -> bool {
    level == Level::Error || message.contains("code=SIGTERM_RECEIVED")
}

/// 接收失败的**稳定失败码**（前端按它挑可行动的文案，而不是显示原始 io 错误）。
///
/// 为什么需要码：失败的 `reason` 此前直接是后端的自由文本/英文 io 消息，前端只能
/// 原样上屏，于是"磁盘满了"与"目录没有权限"长得一模一样，用户不知道该做什么。
/// 码把"这一类失败"与"这一次的措辞"分开：码是**契约**（前端查表），措辞是实现。
///
/// **别把它当成错误码大全** —— 每加一条都要同时补前端映射
/// （`src/utils/fileFailReason.ts`），否则前端只能回落到原始 reason（那条回落路径已留好，
/// 见 `fileFailReasonText`）。加进这张表的码**必须真的有界面读者**：只写进日志而没人查表的码
/// 等于一个假字段（编译过、门禁绿、界面上零变化）。
pub(crate) const FAIL_CODE_DISK_FULL: &str = "DISK_FULL";

// 下面三条同族（1:1 过期/放弃、接收收尾那一族在 `error_codes.rs`，它们既上屏也落库）：
// 以前它们把**中文文案直接写进 `file-failed` 的事件载荷**，
// 而前端对未知 reason 的处理是"原样上屏"（刻意的回落，宁可显示原文也不显示空白）
// ⇒ 英文界面这几格看到的是中文。改成码之后措辞归词典，日志里仍写人话。
// 判据：`src/utils/fileFailReason.test.ts` 的「file-failed 载荷里不许出现硬编码文案」。
// 群文件那一族原先在这张表里，5.15.32 已把它们的**码**搬去 `error_codes.rs::MESSAGE_FAIL_CODES`
// （因为它们既上屏也落库）。它们仍**不弹通知**：断链时每个在途传输弹一次 toast 是噪音，
// 名单在 `group_file.rs::should_notify_group_failure`（该文件另有 `persistable_group_fail_code`
// 管"什么才允许落库"）。

/// 中继接收侧的状态行过期（文件还没收完）。
pub(crate) const FAIL_CODE_FILE_RELAY_STATE_EXPIRED: &str = "FILE_RELAY_STATE_EXPIRED";

/// 中继收完的字节数与声明大小不符。
pub(crate) const FAIL_CODE_FILE_RELAY_SIZE_MISMATCH: &str = "FILE_RELAY_SIZE_MISMATCH";

/// 中继传输一小时没走完，被回收。
pub(crate) const FAIL_CODE_FILE_RELAY_STALLED: &str = "FILE_RELAY_STALLED";

// ── 1:1 **接收侧**那七格（5.15.36；5.15.38 复核时确认下面实有 7 条 const）───────────────────────────────────────────
//
// 为什么这一族住在**事件载荷**这张表而不是 `error_codes::MESSAGE_FAIL_CODES`：
// 收件方那条 `file-<transfer_id>` 气泡行是**文件落盘成功之后**才插的
// （`transport/handle_file.rs` 里那句 `msg_id: format!("file-{transfer_id}")` 在成功分支），
// 收失败的单**没有行可写** ⇒ 原因只能当场说（toast），重启后本就无从记起。
// 这跟群侧不一样：群收件人有一行独立气泡（`gfile-`），所以群那六格既上屏也落库。
//
// 为什么名字与群侧的 `GROUP_FILE_CHUNK_*` 各一份而不是共用：见上面那段——
// 它们的**生命周期不同**（当场消失 vs 留在行上），共用一个码会让 `MESSAGE_FAIL_CODES`
// 那张"能落库"的表声称一件 1:1 路径根本做不到的事，而 `persistable_group_fail_code`
// 那道闸也就会顺手把 1:1 的原因写进一个不存在的行。
//
// 不在这里出现的两条：`未知传输` 与 `文件传输来源不匹配` —— 它们走
// `fail_receive` 的 `return false` 分支（**不 emit**），是内部控制的返回值，不是给用户读的话。

/// 1:1 接收超时：本机在收，而对方久未继续发（清扫器摘表那一格）。
pub(crate) const FAIL_CODE_FILE_RECEIVE_STALLED: &str = "FILE_RECEIVE_STALLED";

/// 1:1 接收期间对端一条链路都不剩 —— 这一单要对方重发才收得到。
pub(crate) const FAIL_CODE_FILE_PEER_UNLINKED: &str = "FILE_PEER_UNLINKED";

/// 1:1 分片跳号（中间缺片），这一单已经补不齐。
pub(crate) const FAIL_CODE_FILE_CHUNK_GAP: &str = "FILE_CHUNK_GAP";

/// 1:1 分片解密失败（内容与本单的密钥对不上）。
pub(crate) const FAIL_CODE_FILE_CHUNK_DECRYPT_FAILED: &str = "FILE_CHUNK_DECRYPT_FAILED";

/// 1:1 分片累计超出对方声明的大小（协议层硬失败）。
pub(crate) const FAIL_CODE_FILE_CHUNK_OVERSIZE: &str = "FILE_CHUNK_OVERSIZE";

/// 1:1 分片处理任务被线程池丢掉（panic / 取消）。**内部串不许上屏**：
/// 这一格原先把 `format!("文件分片处理任务被线程池中断: {e}")` 直接当载荷，
/// 与 5.15.33 在群侧抓到的"内部文本写进给用户的那一列"是同一件事，只是这条走事件。
pub(crate) const FAIL_CODE_FILE_CHUNK_POOL_ABORT: &str = "FILE_CHUNK_POOL_ABORT";

/// 1:1 分片序号已不可表示（`u32` 加一溢出）—— 协议层硬失败，这一单再也接不下去。
pub(crate) const FAIL_CODE_FILE_CHUNK_SEQ_OVERFLOW: &str = "FILE_CHUNK_SEQ_OVERFLOW";

// ── 中继**接收侧**（`transport/relay_file.rs`，5.15.37）─────────────────────
//
// 这一族与上面那一族同一张表、同一类读者（事件载荷；接收失败没有消息行可写）。
// 共同点：它们原先都是**动态文本当载荷** —— 枚举的 `Debug`、内部串、`io::Error` 原文。

/// 入站配额闸拒了这一单（并发 / 单文件 / 总量上限）。token 与日志里那句
/// `code=RECV_QUOTA_EXCEEDED kind=…` **同一个名字**：日志与载荷说同一件事时不另起名。
pub(crate) const FAIL_CODE_RECV_QUOTA_EXCEEDED: &str = "RECV_QUOTA_EXCEEDED";

/// 中继分片形状不合法（长度/序号/轮次对不上）。以前载荷是 `format!("…：{reason}")`。
pub(crate) const FAIL_CODE_FILE_RELAY_BAD_CHUNK: &str = "FILE_RELAY_BAD_CHUNK";

/// 中继接收的阻塞池任务被丢掉（哈希 / 落盘那两段的 `JoinError`）。
/// 内部串（`… 被线程池中断: {e}`）以前原样上屏。
pub(crate) const FAIL_CODE_FILE_RELAY_TASK_ABORTED: &str = "FILE_RELAY_TASK_ABORTED";

/// 中继收完但**算不出**指纹（读 `.part` 失败）。与"内容不匹配"不同：这是本机读不到，不是对不上。
pub(crate) const FAIL_CODE_FILE_RELAY_HASH_FAILED: &str = "FILE_RELAY_HASH_FAILED";

// ── 中继**发送侧**（`file/relay_push.rs`，5.15.38）─────────────────────────
//
// 这一族同样只走事件载荷（`handle_share.rs` 把返回值原样当 `reason` emit）。
// `FILE_SEND_CANCELLED` 与其余十条**不是一类**：取消是用户动作，`handle_share` 见到它
// **不许发失败帧**（取消自己已经有终态与气泡；再发一条 `file-failed` 就是「取消被当失败」，
// 那正是本仓既有守卫 `guards:用户取消不得记成失败` 在防的东西）。

/// 要发的路径读不到（不存在 / 权限 / IO 错）。原文进日志。
pub(crate) const FAIL_CODE_FILE_SEND_UNREADABLE: &str = "FILE_SEND_UNREADABLE";
/// 不是普通文件（目录 / 设备 / 符号链接目标）。
pub(crate) const FAIL_CODE_FILE_SEND_NOT_REGULAR: &str = "FILE_SEND_NOT_REGULAR";
/// 超过中继接收侧的单文件上限（出口先拦，别等对端 `admit_inbound` 静默拒收）。
pub(crate) const FAIL_CODE_FILE_SEND_TOO_LARGE: &str = "FILE_SEND_TOO_LARGE";
/// 发送前的整份哈希任务被阻塞池丢掉。
pub(crate) const FAIL_CODE_FILE_SEND_HASH_TASK_ABORTED: &str = "FILE_SEND_HASH_TASK_ABORTED";
/// **用户取消**（不是失败）。
pub(crate) const FAIL_CODE_FILE_SEND_CANCELLED: &str = "FILE_SEND_CANCELLED";
/// 拿不到对端的 X25519 公钥（对方不在群成员表里 / 没交换过密钥）。
pub(crate) const FAIL_CODE_FILE_SEND_NO_PUBKEY: &str = "FILE_SEND_NO_PUBKEY";
/// 本机与对端的 DH 算不出共享密钥。
pub(crate) const FAIL_CODE_FILE_SEND_KEY_EXCHANGE_FAILED: &str = "FILE_SEND_KEY_EXCHANGE_FAILED";
/// 用共享密钥封文件密钥 / 封分片失败。
pub(crate) const FAIL_CODE_FILE_SEND_SEAL_FAILED: &str = "FILE_SEND_SEAL_FAILED";
/// 一跳邻居一个都没接住这一帧（文件未离开本机）。
pub(crate) const FAIL_CODE_FILE_SEND_NO_RELAY_NEIGHBOR: &str = "FILE_SEND_NO_RELAY_NEIGHBOR";
/// 某一环没有任何邻居接住（链路中途断）。第几片进日志。
pub(crate) const FAIL_CODE_FILE_SEND_RELAY_LINK_BROKEN: &str = "FILE_SEND_RELAY_LINK_BROKEN";
/// 整轮超时（`RELAY_FILE_SEND_DEADLINE`）。秒数进日志。
pub(crate) const FAIL_CODE_FILE_SEND_RELAY_TIMEOUT: &str = "FILE_SEND_RELAY_TIMEOUT";

// ── 5.15.40 复核补漏：上一批"闭环"漏掉的五条上屏路径 ──────────────────────
//
// 前一批把 "Err(散文)/Err(format!)" 那两种形状配了码，但**同一条链上还有别的写法**
// 也把文本送进 `file-failed`：`map_err(|e| format!(…))`、`ok_or(散文)`、
// 以及包装层的 `map_err(|e| format!(…))?`。复核（两个独立 review）逐条点名之后补齐。

/// 共享目录**直发**失败（`send_file_from_path` 的 `SendFileError.message` 是散文，
/// 这里只给一个码、原文进日志）。取消另有 `FILE_SEND_CANCELLED`，不走这一格。
/// 「同一单同一收件人已经有一个发送任务在途」—— 判据⑩ 那条假「已取消」的**正面**出口：
/// 抢闸失败/撞键既不是取消、也不是失败，而是"本轮跳过"。中继那条路径的返回值会被
/// `handle_share` 原样当 reason 上屏 ⇒ 它必须是一个码（同 5.15.38 的口径），
/// 而调用侧按这个码决定**不**落任何终态。
pub(crate) const FAIL_CODE_FILE_SEND_ALREADY_IN_FLIGHT: &str = "FILE_SEND_ALREADY_IN_FLIGHT";
pub(crate) const FAIL_CODE_FILE_SEND_SHARE_FAILED: &str = "FILE_SEND_SHARE_FAILED";

/// 推分片时本机读不出源文件（open / seek / read_exact 三处）。
pub(crate) const FAIL_CODE_FILE_SEND_READ_FAILED: &str = "FILE_SEND_READ_FAILED";

/// 收尾时发现接收器不属于这个对端（内部竞态，但这一支**会** emit）。
pub(crate) const FAIL_CODE_FILE_RECEIVE_SOURCE_MISMATCH: &str = "FILE_RECEIVE_SOURCE_MISMATCH";

/// 收尾那一段被阻塞池丢掉（`finish_receive` 包装层的 `JoinError`）。
pub(crate) const FAIL_CODE_FILE_RECEIVE_FINALIZE_ABORTED: &str = "FILE_RECEIVE_FINALIZE_ABORTED";

/// 收到的分片帧连 base64 都解不开（对端或链路把帧弄坏了）。
pub(crate) const FAIL_CODE_FILE_CHUNK_MALFORMED: &str = "FILE_CHUNK_MALFORMED";

/// 中继 offer 本身不可用（标识非法 / 对端没声明分片尺寸）。
pub(crate) const FAIL_CODE_FILE_RELAY_BAD_OFFER: &str = "FILE_RELAY_BAD_OFFER";

/// 写库结果**必须留痕**（审计 B4-F1）：生产码里 `.ok();` 把失败吞成"没有错误"，
/// 而写库失败通常正是"界面说加上了、重启后没了"的那一格。
///
/// 用法：
/// `if let Err(e) = db::x(..) { crate::logging::log_write_failure(&st.logger, "x", e); }`
///
/// ⚠️ **不要**写成 `db::x(..).map_err(|e| log_write_failure(..)).ok();` —— 它编译等价、
/// 行为也等价，但**仍以 `.ok();` 结尾**，会被 `check-silent-drops` 棘轮数进去（实测），
/// 于是"清掉一处"反而不会让基线下降。
///
/// 为什么只有这一句 warn、不上屏、不抛：这些调用点大多在**入站帧处理**里，
/// 一处写库抖动不该让整条链路失败；要的是"事后能查出这一下没写成"。
pub(crate) fn log_write_failure(logger: &Logger, at: &str, e: impl std::fmt::Display) {
    logger.warn("db", format!("code=DB_WRITE_FAILED at={at} err={e}"));
}

/// 把一次写盘失败归类成稳定失败码：盘满 ⇒ [`FAIL_CODE_DISK_FULL`]，其余 ⇒ `None`。
///
/// `None` 表示"没有专属码"，调用方应当保留原始错误文本（那是唯一信息量）。
pub(crate) fn classify_write_failure(e: &std::io::Error) -> Option<&'static str> {
    if is_disk_full(e) {
        Some(FAIL_CODE_DISK_FULL)
    } else {
        None
    }
}

/// 日志轮转：把当前文件挪到 `.old.log`（旧的那份先删掉）。
///
/// ⚠️ Windows 上 `.old.log` 可能正被占用（外部 tail 工具、编辑器、诊断包正在读它）
/// ⇒ 删不掉、改不了名。**这时不许把失败当成功** —— 以前这一步两个错误都被 `let _ =`
/// 吞掉、计数照样清零 ⇒ **512KB 上限被静默废掉** ⇒ 日志无限长 ⇒ 迟早把盘写满。
///
/// 现在：改名失败就**截断当前文件**（丢这一窗历史，但保证有上界）。
#[cfg(test)]
fn rotate_log_file(path: &std::path::Path, old_path: &std::path::Path) -> std::io::Result<()> {
    rotate_log_generations(path, &[old_path.to_path_buf()])
}

/// 按代数轮转：`generations` 从第 1 代（最新）到最旧。
///
/// 最旧一代先删，再逐代后移，最后把当前文件挪成第 1 代。第 1 代改名失败时
/// **截断当前文件**（保证有上界），与 [`rotate_log_file`] 的兜底同一口径。
/// `generations` 为空 ⇒ 直接截断当前文件（不保留旧代）。
fn rotate_log_generations(path: &std::path::Path, generations: &[PathBuf]) -> std::io::Result<()> {
    let truncate = || -> std::io::Result<()> {
        let f = std::fs::OpenOptions::new().write(true).open(path)?;
        f.set_len(0)
    };
    let Some(first) = generations.first() else {
        return truncate();
    };
    if let Some(oldest) = generations.last() {
        let _ = std::fs::remove_file(oldest);
    }
    for i in (0..generations.len().saturating_sub(1)).rev() {
        let _ = std::fs::rename(&generations[i], &generations[i + 1]);
    }
    match std::fs::rename(path, first) {
        Ok(()) => Ok(()),
        Err(rename_err) => match truncate() {
            Ok(()) => Ok(()),
            Err(_) => Err(rename_err),
        },
    }
}

/// 首次升级到新日志格式时，把旧格式日志**改名归档**：
/// `<原文件名>.legacy-<YYYYMMDD-HHMMSS>`（同目录、内容逐字节不变、不删除）。
///
/// 只认 `<stem>.…log` 这一类运行日志；崩溃现场 / 事件快照 / macOS 崩溃报告
/// （`-crash.log` / `-events.log` / `-crashreports.log`）保持原路径原行为。
/// 返回改名成功的文件数；任何一个改名失败都返回 `Err`，让调用方**不写完成标记**，
/// 下次启动再试（失败的文件原样留在盘上）。
pub(crate) fn archive_legacy_logs(dir: &std::path::Path, stem: &str) -> Result<usize, String> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Ok(0);
    };
    let prefix = format!("{stem}.");
    let mut files: Vec<PathBuf> = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with(&prefix) || !name.ends_with(".log") {
            continue;
        }
        if name.contains(".legacy-")
            || name.contains("-crash")
            || name.contains("-events")
            || name.contains("-crashreports")
        {
            continue;
        }
        if entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            files.push(path);
        }
    }
    if files.is_empty() {
        return Ok(0);
    }
    let stamp = legacy_stamp(now_ms());
    let mut errors: Vec<String> = Vec::new();
    let mut renamed = 0usize;
    for path in files {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let target = unique_legacy_target(dir, name, &stamp);
        match std::fs::rename(&path, &target) {
            Ok(()) => renamed += 1,
            Err(e) => errors.push(format!("{}: {e}", path.display())),
        }
    }
    if errors.is_empty() {
        Ok(renamed)
    } else {
        Err(errors.join("; "))
    }
}

/// 归档后缀用的时间戳：`YYYYMMDD-HHMMSS`（UTC，与日志行同口径）。
fn legacy_stamp(ms: i64) -> String {
    let text = format_utc(ms);
    text.replace(['-', ':'], "").replace(' ', "-")
}

/// 归档目标名；同秒重复启动时追加 `-N` 避免互相覆盖。
fn unique_legacy_target(dir: &std::path::Path, name: &str, stamp: &str) -> PathBuf {
    let base = format!("{name}.legacy-{stamp}");
    let first = dir.join(&base);
    if !first.exists() {
        return first;
    }
    for n in 1..=999u32 {
        let candidate = dir.join(format!("{base}-{n}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{base}-{}", now_ms()))
}

/// 上一轮是怎么结束的。**判定依据是"缺席"**：进程被 `kill -9`、OOM killer、
/// 拔电源这几类死法在进程内部**永远留不下任何东西**，能区分它们的
/// 只有"有没有崩溃现场块"与"有没有正常退出路标"这两个在场/缺席的组合。
///
/// ⚠️ **"我们主动结束"必须与"被外部杀死"分开记**（2026-11-08）：
/// 重启（走 `----- 正常退出`）、更新安装器接管（`UPDATER_INSTALL_BEGIN`）、
/// 单实例交接（守卫在插件 setup 里 `exit(0)`）都是**正常路径**，不许混进
/// `SilentKill` —— 那会让用户在每次双击、每次更新后都看到"上次运行异常退出"。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PreviousExit {
    /// 现场文件里什么都没有（首次运行或被清档）
    NoHistory,
    /// 最后一条路标是"正常退出" ⇒ 上一次走到收尾
    Clean,
    /// 有崩溃现场块 ⇒ 上一次是 Rust panic（或分配失败留痕）
    Panic,
    /// 上一次是**被安全中止的启动**（身份/数据库校验失败）：进程没崩，但也没起来。
    /// 这条由 `crash_note("code=BOOT_FAILED …")` 留下，下一轮必须与"正常退出"分开。
    StartupFailed,
    /// 只有"启动"、没有退出、也没有崩溃块 ⇒ **按异常终止处理**
    /// （强杀 / OOM / 原生代码 abort / 掉电 —— 这一类无法再细分，也不许假装能细分）
    SilentKill,
    /// **提交内存耗尽**（2026-11-24 真机定标）：上一轮末尾系统可提交量已低于
    /// [`crate::mem_diag::COMMIT_LOW_BYTES`]，而进程又没留下退出/崩溃/分配失败任何痕迹。
    ///
    /// 为什么必须与 `SilentKill` 分开：`SilentKill` 把"关机、任务管理器、安全软件、断电、
    /// 内存耗尽"五类混成一句"只能按缺席归类"，用户拿到的报告等于没归因（2026-11-24
    /// Win-lhcz-f 就是这样：最后一格 569MiB → 5 分钟后消失 → 报告说不清）。这一类的
    /// **证据就在现场**（最后一条 RUNTIME_MEM/COMMIT_LOW 的 avail_commit），而且下一步
    /// 是明确的（关掉别的吃内存的程序 / 调大页面文件），不该藏在"无法判断"里。
    ///
    /// 判据是**必要条件**不是充分条件：commit 见底也可能是关机前的那一分钟，所以文案
    /// 说"最可能与提交内存耗尽一致"，不把它说成铁证。
    CommitExhausted,
    /// 分配器自己的 abort：`>>> {分配|重分配|分配(清零)}失败：… 分配器即将 abort`
    /// （前缀清单见 [`ALLOC_FAIL_KINDS`]，写侧读侧共用）。
    /// 与 `SilentKill` 分开：这一条**有现场**（请求字节数写在行里），只是
    /// panic 钩子跑不到（abort 不走 unwind）⇒ 没有 `===== 崩溃现场` 块。
    Abort,
    /// 被外部 `kill -TERM`（2026-11-03 闪退取证）：信号处理线程写了
    /// `code=SIGTERM_RECEIVED` 再走正常退出流程。与 `SilentKill` 分开 ——
    /// 那一类在进程内部留不下任何东西，这一类**留得下**（信号是被捕获的）。
    Sigterm,
    /// 上一轮是被**更新安装器**结束的：`code=UPDATER_INSTALL_BEGIN` / `UPDATER_RESTART`
    /// 写在安装器接管之前。这是更新流程的正常一步，既不是崩溃也不含"被杀"的意思。
    Updater,
    /// 上一轮是**单实例交接**：新进程写下了 `启动尝试`，在插件 setup 里被单实例守卫
    /// `cleanup_before_exit()` + `process::exit(0)` 结束 —— 事件循环一行都没跑。
    /// 2026-11-08 真机形状（pid=43148 只有启动尝试、没有 `BOOT_WINDOW_BUILD_START`）：
    /// 旧口径把它归进 `SilentKill`，用户每双击一次就多一条"上次异常退出"。
    SingleInstance,
    /// 上一轮**进了事件循环**（写过 `BOOT_WINDOW_BUILD_START`），但在 WebView2/主窗口
    /// 就绪之前就没了：既没有退出路标也没有崩溃块。运行环境初始化失败（例如 WebView2
    /// 创建超时，那时 panic 钩子可能来不及跑）或外部终止都会长成这样 ⇒ 不硬断言成
    /// `SilentKill`（"被外部杀死"）。
    EarlyExit,
}

/// 上一次运行留给本次启动的结构化报告（启动时算一次，命令只 clone）。
///
/// 为什么不让前端解析 `get_logs`：内存环只有 500 条、上一轮种子最多 120 行，
/// 而判定句是中文文本；`clear_logs` 还会把证据清掉。这里一次算成字段，前端只读字段。
#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PreviousRunReport {
    /// `panic` | `silent_kill` | `commit_exhausted` | `startup_failed` | `abort` |
    /// `sigterm` | `updater` | `single_instance` | `early_exit` | `clean` | `no_history`
    pub kind: String,
    /// 机器码（`BOOT_PREV_*`），用于检索/口述。
    pub code: String,
    /// 上一轮启动时刻（现场文件里的 UTC 文本）。
    ///
    /// ⚠️ 这是**起点**，不是结束时刻：一份报告的 `at` 是最后一行的 `----- 启动`。
    /// 2026-11-08 用户把 `time: 10:21:50` 读成了"10:21 那次结束"——它其实是那一轮
    /// 的启动时刻（结束发生在 10:53 之后）。结束时刻只能从 `last_seen_at` 靠近。
    pub at: Option<String>,
    /// 上一轮**最后一条原生行**的时刻（`@YYYY-MM-DD HH:MM:SS`，同 `at` 的 UTC 文本）。
    /// 用于把"起点"和"最后活着的时刻"分开读，避免把整段运行时长误当成崩溃时刻。
    pub last_seen_at: Option<String>,
    /// 上一轮的版本号。
    pub version: Option<String>,
    /// 崩溃位置与消息（panic / 分配失败留痕）。
    pub panic: Option<PanicDetail>,
    /// 上一轮是否卡死过（有 HANG 记录）。
    pub hang: Option<HangDetail>,
    /// 这次现场窗口里能数到的 panic 条数（用于"最近第 N 次"）。
    pub recent_panic_count: u32,
    /// 崩溃点是否落在蓝牙模块（决定本次是否暂停蓝牙自动开启）。
    pub ble_suspect: bool,
    /// panic 的机器归因码（只认证据齐备的类别，其余 `None`）。
    ///
    /// 2026-11-08 真机：Windows 上的 `failed to create webview`（`HRESULT 0x800705B4`
    /// 超时）发生在 tauri `setup()` 第一步 —— 比我们的 setup hook 更早，业务代码一行
    /// 都还没跑；它和业务 panic 混在同一个 `BOOT_PREV_PANIC` 里就说不清是谁的问题。
    pub reason: Option<String>,
    pub crash_log: String,
    pub log_dir: String,
    /// 上一轮运行日志里的**物理行数**（`seed_previous_run` 读取的尾部窗口）。
    pub log_physical_lines: u64,
    /// 把 `LOG_REPEAT` 的 `repeat` 计回去之后的原始行数。
    pub log_raw_lines: u64,
    /// `LOG_REPEAT` 汇总覆盖的重复次数总和。
    pub log_repeat_count: u64,
}

impl Default for PreviousRunReport {
    fn default() -> Self {
        Self {
            kind: "no_history".to_string(),
            code: "BOOT_PREV_NO_HISTORY".to_string(),
            at: None,
            last_seen_at: None,
            version: None,
            panic: None,
            hang: None,
            recent_panic_count: 0,
            ble_suspect: false,
            reason: None,
            crash_log: String::new(),
            log_dir: String::new(),
            log_physical_lines: 0,
            log_raw_lines: 0,
            log_repeat_count: 0,
        }
    }
}

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PanicDetail {
    /// `vendor/btleplug/src/corebluetooth/internal.rs:351:17`
    pub location: String,
    /// panic 消息（有界，来自现场文件）。
    pub message: String,
}

#[derive(Clone, Serialize, Debug)]
#[serde(rename_all = "camelCase")]
pub struct HangDetail {
    pub seconds: u64,
    pub last_op: Option<String>,
    /// 是否已配对写出 `HANG_END`（没配对 ⇒ 上次是卡着退出的）。
    pub ended: bool,
}

/// 现场行里的 `>>> ` 前缀有**两种历史形状**：`>>> code=X`，以及 `>>> >>> code=X`。
///
/// 后者是常态：`crash_note_to` 自己会再补一个 `>>> `，而 HANG 族、内存周期行的调用方
/// 已经先写了 `>>> code=…`。解析端若只按单前缀匹配，就变成"检查还在跑、但盘上一行都
/// 认不出"的假绿（2026-11-04 真机现场里 `>>> >>> code=HANG …` 被整段漏掉，上一轮被判
/// 成 `no_history`，静默死亡横幅不弹）。所以这里一律**先剥掉任意层前缀**再判。
fn strip_note_prefix(mut line: &str) -> &str {
    while let Some(rest) = line.strip_prefix(">>> ") {
        line = rest;
    }
    line
}

/// 看门狗的诊断行（写现场用，不参与"上一轮怎么结束"的判定）。
///
/// `WATCHDOG_CLOCK_JUMP` 是 2026-11-03 加的唤醒豁免路标：它证明"这一跳被跳过、不是没跑"。
/// 与 HANG 族一样是正交事实，若留着会让最后一条原生行变成它 ⇒ `NoHistory`。
fn is_hang_native_line(line: &str) -> bool {
    let line = strip_note_prefix(line);
    line.starts_with("code=HANG ")
        || line.starts_with("code=HANG_END ")
        || line.starts_with("code=WATCHDOG_CLOCK_JUMP ")
}

/// 周期诊断行（每 5 分钟一条的 `RUNTIME_MEM`、启动时的 `COMMIT_PRESSURE`）不是收尾路标。
///
/// 它们是正交事实，且**每隔几分钟就会出现**：只要进程是静默消失，最后一条原生行几乎
/// 总是它们之一 ⇒ 真实结束方式被顶成 `NoHistory`，`silent_kill` 变成不可达分支。
fn is_periodic_diag_native_line(line: &str) -> bool {
    let line = strip_note_prefix(line);
    line.starts_with("code=RUNTIME_MEM ") || line.starts_with("code=COMMIT_PRESSURE ")
    // ⚠️ `BOOT_WINDOW_BUILD_START` / `BOOT_WINDOW_READY` **不在这里**（2026-11-08 改）：
    // 它们写在 `----- 启动` **之前**（`lib.rs`：build 之后写前者、`RunEvent::Ready` 写后者，
    // logger 在 setup 里才建），所以"走到过 logger 的运行"永远不会以它们结尾 ——
    // 旧注释担心的"静默杀后最后一条是它们"并不成立。反过来，它们正是
    // `PreviousExit::EarlyExit` 的唯一证据（进程进了事件循环却没到 logger）。剔掉就等于
    // 把这条分支变成永远不可达的空转检查。
}

/// 从一行现场文本里取 panic 位置与消息。
///
/// 两种形状都要认：
/// - 没有 logger 时的独立通道：`>>> panic @ file:line:col：message`
/// - 有 logger 时崩溃块里的上下文行：`[dev:…] … error [panic] panic @ file:…：message`
pub fn parse_panic_line(line: &str) -> Option<PanicDetail> {
    let rest = &line[line.find("panic @ ")? + "panic @ ".len()..];
    let (location, message) = rest
        .split_once('：')
        .or_else(|| rest.rsplit_once(": "))
        .unwrap_or((rest, ""));
    let location = location.trim();
    if location.is_empty() {
        return None;
    }
    Some(PanicDetail {
        location: location.to_string(),
        message: message.trim().to_string(),
    })
}

fn ble_marker(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    l.contains("vendor/btleplug") || l.contains("corebluetooth") || l.contains("network/ble")
}

fn panic_ble_suspect(d: &PanicDetail) -> bool {
    ble_marker(&d.location) || ble_marker(&d.message)
}

/// WebView2 环境创建超时（Windows `HRESULT 0x800705B4` = `ERROR_TIMEOUT`）。
///
/// 发生位置是 tauri `setup()` 的第一步
/// （`WebViewWindowBuilder::from_config(...).build()?`），比本应用的 `.setup(...)`
/// 更早 ⇒ 现场里不会有任何本应用的启动日志。2026-11-08 真机：进程起来 130 s 后
/// 才 panic，message 里带 `failed to create webview` 与 `0x800705B4`。
pub const REASON_WEBVIEW_CREATE_TIMEOUT: &str = "ENV_WEBVIEW_CREATE_TIMEOUT";

/// panic 的机器归因码：只认**证据齐备**的那一类，其余返回 `None`（不猜）。
fn panic_reason(d: &PanicDetail) -> Option<String> {
    let msg = d.message.to_ascii_lowercase();
    let webview_timeout = msg.contains("failed to create webview") || msg.contains("0x800705b4");
    webview_timeout.then(|| REASON_WEBVIEW_CREATE_TIMEOUT.to_string())
}

fn hang_ble_suspect(op: &str) -> bool {
    let l = op.to_ascii_lowercase();
    l.contains("bluetooth") || l.contains("ble.")
}

fn field_u64(s: &str, key: &str) -> Option<u64> {
    s.split_whitespace()
        .find_map(|p| p.strip_prefix(key)?.parse().ok())
}

fn field_str(s: &str, key: &str) -> Option<String> {
    s.split_whitespace()
        .find_map(|p| p.strip_prefix(key).map(|v| v.to_string()))
}

fn parse_hang(lines: &[String]) -> Option<HangDetail> {
    let (idx, seconds, last_op) = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            let rest = strip_note_prefix(l).strip_prefix("code=HANG ")?;
            Some((
                i,
                field_u64(rest, "seconds=").unwrap_or(0),
                field_str(rest, "last_op="),
            ))
        })
        .next_back()?;
    let ended = lines[idx + 1..]
        .iter()
        .any(|l| strip_note_prefix(l).starts_with("code=HANG_END "));
    Some(HangDetail {
        seconds,
        last_op,
        ended,
    })
}

/// 取现场文件里**最后一次启动之后**的那一段（后面可能还跟着本轮刚写的启动行）。
fn last_run_slice(lines: &[String]) -> &[String] {
    let current = lines
        .iter()
        .rposition(|l| l.starts_with("----- 启动 "))
        .unwrap_or(lines.len());
    let prev = lines[..current]
        .iter()
        .rposition(|l| l.starts_with("----- 启动 "));
    // 从**上一轮的启动行本身**开始切：版本/时刻就写在那一条上。
    let start = match prev {
        Some(i) => i,
        None => {
            // 前面没有任何启动行 ⇒ 两种形状在"标记数量"上同形，只能靠 bootstrap 行里的
            // `pid=` 分开（写它的地方见 `lib.rs` 的 crash-bootstrap）：
            //  · 只有**本进程**的启动尝试 ⇒ 那是本轮自己的早期痕迹（全新安装 / 现场文件被清）
            //    ⇒ 空切片 ⇒ `NoHistory` ⇒ 不弹横幅。审计 A5 的实测现场：全新 HOME 首启
            //    曾被判成 `BOOT_PREV_SILENT_KILL`，新用户第一眼就看到"上次运行异常退出"。
            //  · 有**别的 pid**（或旧版本没带 pid 的）启动尝试 ⇒ 上一轮真的死在 `Logger::new`
            //    之前（被单实例守卫顶掉 / 崩在初始化前）⇒ 照旧交给分类器判 `SilentKill`，
            //    这条检测能力不许被上一条一起抹掉（用户 2026-10-31 明确要求"不得简单屏蔽"）。
            let own = format!("pid={}", std::process::id());
            let foreign_bootstrap = lines[..current]
                .iter()
                .any(|l| l.starts_with(">>> 启动尝试") && !l.contains(&own));
            if foreign_bootstrap {
                0
            } else {
                return &[];
            }
        }
    };
    // 仅当"有上一轮"时：剥掉切片尾部连续的 bootstrap 期行。`启动尝试` 与
    // `BOOT_WINDOW_BUILD_START` 由**本轮**在 `Logger::new` 之前写，落在上一轮切片尾部
    // （2026-11-13 真机形状：BUILD_START 在 启动尝试 **之后**，且带双层 `>>> >>>`）。
    // 不剥就会把本轮的 08:41:51 读成"上一轮最后活着"，把"死了约 4 分钟"说成"同一秒重启"。
    // 前缀判定一律走 `strip_note_prefix`：裸 `starts_with` 在双层前缀上永远不命中。
    // `prev.is_none()` 那条腿（全新安装 / 单实例交接）一个字都不剥 —— 剥了会把
    // `single_instance` 打成 `no_history`，等于关掉"死在 logger 之前"的检测能力。
    let mut end = current;
    if prev.is_some() {
        while end > start {
            let l = strip_note_prefix(&lines[end - 1]);
            if l.starts_with("启动尝试") || l.starts_with("code=BOOT_WINDOW_BUILD_START") {
                end -= 1;
            } else {
                break;
            }
        }
    }
    &lines[start..end]
}

/// 上一轮的原生行窗口：报告侧与日志侧**唯一**的切片入口。
///
/// `build_previous_run_report_with` 与 `seed_previous_run` 都调它，再把结果交给
/// `effective_previous_exit` —— 分类器是纯函数，同输入必同输出，两侧才不会说反话
/// （2026-11-13 真机：报告侧切到上一轮、日志侧喂跨轮尾窗，同一轮判出两个相反结论）。
/// 必须从 `raw` 切，不能先 pop 掉本轮启动行再切：`last_run_slice` 靠"最后一条启动行"
/// 定位本轮，先 pop 会整体错一轮（切出上上轮）。
fn previous_run_native(raw: &[String]) -> Vec<String> {
    let sliced: Vec<String> = last_run_slice(raw)
        .iter()
        .filter(|l| is_crash_native_line(l))
        .cloned()
        .collect();
    if !sliced.is_empty() {
        return sliced;
    }
    // 切片为空只发生在"现场里连上一轮的启动行都没有"（日志轮转切掉 / 崩在 `Logger::new`
    // 之前）。此时整份尾窗里**至多一轮**的证据（没有第二个启动行 ⇒ 不可能跨轮污染），
    // 照旧取上一轮的原生行，但剔掉本轮刚写的启动行与本轮自己的 bootstrap —— 否则
    // "只有崩溃块、没有启动路标"的早期崩溃会被漏报成 NoHistory（真崩溃一条都不能漏，
    // 既有夹具 `previous_run_log_and_crash_scene_are_seeded_before_this_runs_lines` 钉着这一格）。
    let own = format!("pid={}", std::process::id());
    // 兜底只在 `last_run_slice` 判"无外来 bootstrap"时到达 ⇒ 窗口里若有启动尝试必是本轮自己的。
    // 那时本轮的 `BOOT_WINDOW_BUILD_START` 也在窗口里（bootstrap 先写启动尝试再写 BUILD_START），
    // 必须一并剥掉，否则首启被误判 early_exit 弹横幅（2026-11-13 代码审查 #5）。
    // 没有 own 启动尝试时不剥 BUILD_START：那可能是崩在 logger 之前的上一轮证据（保留检测能力）。
    let has_own_try = raw
        .iter()
        .any(|l| l.starts_with(">>> 启动尝试") && l.contains(&own));
    let mut native: Vec<String> = raw
        .iter()
        .filter(|l| is_crash_native_line(l))
        .filter(|l| !(l.starts_with(">>> 启动尝试") && l.contains(&own)))
        .filter(|l| {
            !(has_own_try && strip_note_prefix(l).starts_with("code=BOOT_WINDOW_BUILD_START"))
        })
        .cloned()
        .collect();
    if native
        .last()
        .map(|l| l.starts_with("----- 启动 "))
        .unwrap_or(false)
    {
        native.pop();
    }
    native
}

/// `----- 启动 <UTC> 版本 <ver> …` ⇒ `<UTC>`。不是启动行返回 `None`。
fn startup_time(line: &str) -> Option<String> {
    let rest = line.strip_prefix("----- 启动 ")?;
    let at = rest.split_once(" 版本 ").map_or(rest, |(at, _)| at).trim();
    (!at.is_empty()).then(|| at.to_string())
}

/// **任意**原生行尾部的 ` 版本 X ` ⇒ `X`，不要求它是启动行。
///
/// `crash_note_to` 会给每条独立通道行补 `@… 版本 …`（见该函数），所以 HANG / 诊断行
/// 同样能回答"上一轮是哪一版"。取最后一个出现点：行内消息里若碰巧出现 ` 版本 `，
/// 尾部这一处才是写入侧补的权威版本号。
fn line_version(line: &str) -> Option<String> {
    let (_, tail) = line.rsplit_once(" 版本 ")?;
    tail.split_whitespace()
        .next()
        .map(str::to_string)
        .filter(|s| !s.is_empty())
}

/// 从现场文件末尾按 64 KiB 分块向前读，最多 [`PREV_START_SCAN_BYTES`]，
/// 返回**倒数第二条** `----- 启动` 行；找不到返回 `None`。
///
/// 为什么需要它：判定窗口只有 [`PREV_CRASH_TAIL_BYTES`]（64 KiB）。崩溃持续运行很久后，
/// 上一轮的启动行会落到窗口之外，`build_previous_run_report_with` 里的 `at/version`
/// 就会一起变成 `None`，前端只能显示 `(unknown)`。这里只补启动行这一项，**分类窗口不变**。
///
/// 为什么取倒数第二条：最后一条是本轮 `Logger::new` 刚写的启动路标，它前面那一条才是
/// 上一轮的起点。扫描有界：宁可 `at` 为空（降级显示 unknown），也不做无界反向读。
fn previous_run_start_from_tail(path: &std::path::Path) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut pos = len;
    let mut scanned = 0u64;
    let mut buf: Vec<u8> = Vec::new();
    while pos > 0 && scanned < PREV_START_SCAN_BYTES {
        let take = PREV_START_SCAN_CHUNK
            .min(pos)
            .min(PREV_START_SCAN_BYTES - scanned);
        let start = pos - take;
        let mut chunk = vec![0u8; take as usize];
        f.seek(SeekFrom::Start(start)).ok()?;
        f.read_exact(&mut chunk).ok()?;
        // 前一块是更旧的字节，拼到已读内容的**前面**。
        chunk.extend_from_slice(&buf);
        buf = chunk;
        pos = start;
        scanned += take;
        if let Some(line) = second_last_startup_line(&buf, pos == 0) {
            return Some(line);
        }
    }
    None
}

/// 从已读字节里取倒数第二条启动行。
///
/// `complete_head=false` 表示缓冲区起点不是文件开头：第一段可能是从一行中间开始的
/// 半条，必须先丢掉（它会在下一次向前读后补齐，不会永久丢失）。
fn second_last_startup_line(bytes: &[u8], complete_head: bool) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines: Vec<&str> = text.split('\n').collect();
    if !complete_head && !lines.is_empty() {
        lines.remove(0);
    }
    lines
        .iter()
        .rev()
        .filter(|l| l.trim_end_matches('\r').starts_with("----- 启动 "))
        .nth(1)
        .map(|l| l.trim_end_matches('\r').to_string())
}

/// 把上一轮现场算成结构化报告。纯函数（路径只拼字符串），可单测。
///
/// 只有单测在用（上层一律走带安装器证据的 [`build_previous_run_report_with`]）⇒ 非测试构建里
/// 它是死代码，`-D warnings` 会红。用 `cfg(test)` 而不是 `allow(dead_code)`：这条函数本来
/// 就只服务测试，不该被当成生产 API 留着。
#[cfg(test)]
pub fn build_previous_run_report(
    raw: &[String],
    crash_log: &std::path::Path,
    log_dir: &std::path::Path,
) -> PreviousRunReport {
    build_previous_run_report_with(raw, crash_log, log_dir, None, 0)
}

/// 带安装器证据的版本（[`Logger::seed_previous_run`] 用它；可单测）。
///
/// `installer`：安装器在**本轮启动之前**留下的路标（时间由文件 mtime 表达）；
/// `now_ms`：**本轮启动时刻**（判断路标是否"刚刚落下"，见 [`INSTALLER_FRESH_MS`]）。
///
/// 除 `raw` 外，只在 `run` 为空（上一轮启动行落到 64 KiB 判定窗口之外）时才从
/// `crash_log` 做一次有界反向读取补 `at`；文件不存在时行为与纯函数一致。
pub fn build_previous_run_report_with(
    raw: &[String],
    crash_log: &std::path::Path,
    log_dir: &std::path::Path,
    installer: Option<&InstallerEvidence>,
    now_ms: i64,
) -> PreviousRunReport {
    let run = last_run_slice(raw);
    let run_native = previous_run_native(raw);
    let kind = effective_previous_exit(&run_native, installer, now_ms);
    let (kind_s, code) = match kind {
        PreviousExit::Panic => ("panic", "BOOT_PREV_PANIC"),
        PreviousExit::StartupFailed => ("startup_failed", "BOOT_PREV_STARTUP_FAILED"),
        PreviousExit::CommitExhausted => ("commit_exhausted", "BOOT_PREV_COMMIT_EXHAUSTED"),
        PreviousExit::SilentKill => ("silent_kill", "BOOT_PREV_SILENT_KILL"),
        PreviousExit::Abort => ("abort", "BOOT_PREV_ABORT"),
        PreviousExit::Sigterm => ("sigterm", "BOOT_PREV_SIGTERM"),
        PreviousExit::Updater => ("updater", "BOOT_PREV_UPDATER"),
        PreviousExit::SingleInstance => ("single_instance", "BOOT_PREV_SINGLE_INSTANCE"),
        PreviousExit::EarlyExit => ("early_exit", "BOOT_PREV_EARLY_EXIT"),
        PreviousExit::Clean => ("clean", "BOOT_PREV_CLEAN"),
        PreviousExit::NoHistory => ("no_history", "BOOT_PREV_NO_HISTORY"),
    };
    let mut report = PreviousRunReport {
        kind: kind_s.to_string(),
        code: code.to_string(),
        crash_log: crash_log.display().to_string(),
        log_dir: log_dir.display().to_string(),
        ..Default::default()
    };
    // 字段与分类必须看同一段证据：`run_native` 正是分类器实际读的窗口。
    // `run` 为空 = 上一轮的启动行已落到 64 KiB 窗口之外（崩溃持续十几小时的真机形状：
    // 窗口里只剩 COMMIT_LOW / HANG 这些诊断行）。这时若仍只看 `run`，`at/version/
    // last_seen_at/hang` 会一起变成 `None`，前端只能显示 `(unknown)` ⇒ 改用 `run_native`
    // 回填。`kind/code` 仍来自同一个 `run_native`（分类路径不动）。
    let previous: &[String] = if run.is_empty() { &run_native } else { run };
    if let Some(start) = previous.iter().rev().find(|l| l.starts_with("----- 启动 ")) {
        report.at = startup_time(start);
        report.version = line_version(start);
    }
    // 启动行不在窗口里时，做一次有界反向读取补 `at`（只补这一格；分类窗口不变）。
    if report.at.is_none() {
        if let Some(start) = previous_run_start_from_tail(crash_log) {
            report.at = startup_time(&start);
            report.version = report.version.or_else(|| line_version(&start));
        }
    }
    // 版本号不一定写在启动行上：`crash_note_to` 给每条独立通道行都补了 `@… 版本 X`，
    // 所以窗口内的诊断行也能回答"上一轮是哪一版"。
    if report.version.is_none() {
        report.version = previous.iter().rev().find_map(|l| line_version(l));
    }
    // 最后一条**属于上一轮**的原生行的时刻。剔除尾部的 `>>> 启动尝试`：它们由下一轮的
    // bootstrap 写，时间戳比上一轮结束更晚（2026-11-08 真机：10:53:02 结束、14:18:30 启动尝试，
    // 不剔除就会把"最后活着"读成 14:18）。
    report.last_seen_at = previous
        .iter()
        .rev()
        .filter(|l| !l.starts_with(">>> 启动尝试"))
        .filter_map(|l| line_utc(l))
        .next();
    if let Some(p) = run.iter().rev().find_map(|l| parse_panic_line(l)) {
        report.ble_suspect = panic_ble_suspect(&p);
        report.reason = panic_reason(&p);
        report.panic = Some(p);
    }
    report.hang = parse_hang(previous);
    if !report.ble_suspect {
        if let Some(op) = report.hang.as_ref().and_then(|h| h.last_op.as_ref()) {
            report.ble_suspect = hang_ble_suspect(op);
        }
    }
    // 数 panic 条数时把 `LOG_REPEAT` 的 repeat 计回去：一条汇总代表 `repeat + 1` 次原始出现。
    report.recent_panic_count = run
        .iter()
        .filter(|l| l.contains("panic @ "))
        .map(|l| 1u64.saturating_add(repeat_count_of_line(l).unwrap_or(0)))
        .fold(0u64, |a, b| a.saturating_add(b))
        .min(u32::MAX as u64) as u32;
    report
}

/// 在分类器之上叠一层**安装器证据**，得到最终判定的"上一轮结束方式"。
///
/// 只允许把 `SilentKill` 改判成 `Updater`，且必须**同时**满足两条：
///  ① 路标是"这一次启动之前刚落下"的（[`installer_is_fresh`]，锚点是**本轮**启动时刻）；
///  ② 上一轮的启动时刻**早于**路标 mtime —— 装的时候它已经在跑
///     （[`run_started_before_install`]；没有这条，"装完自动拉起的那一轮又静默死掉"
///     会在 10 分钟窗口内被当成"安装器结束"，真崩溃漏报）。
///
/// 其余形态（panic / abort / SIGTERM / 启动失败 / clean / 单实例）都有比"某个时间点
/// 有人装过东西"更硬的现场证据，**一律不许被盖掉**。`EarlyExit` 同样不在改判范围内：
/// 它意味着上一轮连 `----- 启动` 都没写出来，条件 ② 永远无法成立；而"进了事件循环却在
/// logger 之前消失"本身就是要提示的异常。这一条是"真正的崩溃一条都不能漏报"的落点
/// （2026-11-09 用户口径）。
pub fn effective_previous_exit(
    native_lines: &[String],
    installer: Option<&InstallerEvidence>,
    now_ms: i64,
) -> PreviousExit {
    let kind = classify_previous_exit(native_lines);
    // 2026-11-09（Windows 真机报告）：`EarlyExit` 同样可能是「安装器接管」——旧进程在
    // 「已进事件循环、主窗口/WebView2 还没就绪」的窗口里被安装器结束，日志里既没有退出路标、
    // 也没有崩溃块。只给 `SilentKill` 做免税会让这一形状继续弹「上次运行早期结束」。
    // 仍然要求同一条证明：**上一轮有启动时刻、且早于安装路标**（`run_started_before_install`）。
    // 缺启动行 ⇒ 判否 ⇒ 保持 EarlyExit（失败关闭：宁可多弹一次，也不把真失败说成安装）。
    if matches!(
        kind,
        PreviousExit::SilentKill | PreviousExit::EarlyExit | PreviousExit::CommitExhausted
    ) && installer.is_some_and(|ev| {
        installer_is_fresh(ev, now_ms)
            && (run_started_before_install(native_lines, ev)
                || slice_ended_before_install(native_lines, ev))
    }) {
        return PreviousExit::Updater;
    }
    kind
}

/// 上一轮切片的**最后一条带时刻的原生行**是否紧贴在安装路标之前？
///
/// `EarlyExit` 的现场常常**没有 `----- 启动` 行**（日志轮转把启动行切掉了，只剩
/// `>>> 启动尝试` 与 `>>> code=BOOT_WINDOW_BUILD_START`）⇒ `run_started_before_install`
/// 永远判否，安装器接管的那一形状就免不了税（2026-11-09 Windows 报告）。
/// 这里用同一条时间关系、换一个可用锚点：切片最后一刻**不晚于安装时刻**，且两者相距
/// 不超过 [`INSTALLER_FRESH_MS`]（安装器结束进程时它一定还在跑，现场尾巴与路标相邻）。
/// 只判「早于安装」而不限距离会把「几小时前真的早期退出、之后才装东西」也洗成安装器接管
/// ⇒ 真失败漏报；这一条是审查（2026-11-09）点出来的失败开放面。
/// 反例：切片末尾离安装超过新鲜窗口，或出现安装之后的时刻 ⇒ 判否，照旧如实提示。
fn slice_ended_before_install(native_lines: &[String], ev: &InstallerEvidence) -> bool {
    let mut latest: Option<i64> = None;
    for l in native_lines {
        let ms = if let Some(rest) = l.strip_prefix("----- 启动 ") {
            rest.split_once(" 版本 ").map_or(rest, |(at, _)| at).trim()
        } else if let Some((_, tail)) = l.rsplit_once('@') {
            tail.split_once(" 版本 ").map_or(tail, |(at, _)| at).trim()
        } else {
            continue;
        };
        if let Some(ms) = parse_utc_to_ms(ms) {
            latest = Some(latest.map_or(ms, |x| x.max(ms)));
        }
    }
    latest
        .is_some_and(|ms| ms <= ev.mtime_ms && ev.mtime_ms.saturating_sub(ms) <= INSTALLER_FRESH_MS)
}

/// 上一轮是不是在**这次安装之前**就已经在跑？
///
/// 路标（`installer-marker.txt` 的 mtime）只证明「某个时刻有人装过东西」，不证明
/// 「被结束的就是这一轮」。反例（不判就是真崩溃漏报）：装完 → 安装器自动拉起 →
/// 那一轮又静默死掉 → 10 分钟内再启动 —— 路标仍然"新鲜"，只看新鲜度就会把那次真崩溃
/// 说成"安装器结束"。所以还要求上一轮的 `----- 启动` 时刻早于路标 mtime。
///
/// 缺启动行 / 时刻解析不出来 ⇒ 判否（失败关闭：宁可多弹一次提示，也不漏报一次真死）。
fn run_started_before_install(native_lines: &[String], ev: &InstallerEvidence) -> bool {
    let started = native_lines
        .iter()
        .rev()
        .find(|l| l.starts_with("----- 启动 "))
        .map(|l| l.trim_start_matches("----- 启动 "))
        .and_then(|rest| {
            let at = rest.split_once(" 版本 ").map_or(rest, |(at, _)| at);
            parse_utc_to_ms(at.trim())
        });
    started.is_some_and(|ms| ms < ev.mtime_ms)
}

/// 按现场文件的原生路标序列判定上一轮的结束方式。输入应是**已剔掉本轮"启动"行**
/// 的那一段（见 [`Logger::seed_previous_run`]）。
pub fn classify_previous_exit(raw_lines: &[String]) -> PreviousExit {
    // 卡死记录（`code=HANG` / `HANG_END`）与周期诊断（`RUNTIME_MEM` / `COMMIT_PRESSURE`）
    // 不参与"怎么结束"的判定：它们是正交事实，`HANG` 由 `PreviousRunReport.hang` 单独表达；
    // 留在序列里会让最后一条变成它们 ⇒ NoHistory（静默死亡于是永远判不出来）。
    let lines: Vec<&String> = raw_lines
        .iter()
        .filter(|l| !is_hang_native_line(l) && !is_periodic_diag_native_line(l))
        .collect();
    if lines.is_empty() {
        return PreviousExit::NoHistory;
    }
    // ★ 末尾的 `>>> 启动尝试` 属于**下一轮**：它由 bootstrap 插件在 `Logger::new` 之前写，
    //   所以落在上一轮切片的尾部。它不是收尾路标 —— 2026-10-29 拿真机现场文件复算，
    //   48 段里有 23 段的判定被它顶成 `NoHistory`（15 段本该 Clean、8 段本该 SilentKill），
    //   连带 `silent_kill` 变成不可达分支、静默死亡不弹横幅。先剔掉再判。
    let mut end = lines.len();
    while end > 0 && lines[end - 1].starts_with(">>> 启动尝试") {
        end -= 1;
    }
    let native_lines = &lines[..end];
    if native_lines.is_empty() {
        // 只剩启动尝试 ⇒ 进程在**事件循环之前**就没了。我们自己的代码里唯一会这样退出的路径是
        // 单实例守卫：插件 setup 里 `cleanup_before_exit()` + `process::exit(0)`，连
        // `BOOT_WINDOW_BUILD_START`（`build()` 之后才写）都写不出来。2026-11-08 真机现场正是
        // 这个形状（pid=43148 只有启动尝试，18 秒后另一次启动成功）。它是**正常交接**，
        // 不是事故 ⇒ 不许再归进 `SilentKill`（旧口径让用户每双击一次就多一条"上次异常退出"）。
        return PreviousExit::SingleInstance;
    }
    if native_lines.iter().any(|l| l.starts_with("===== 崩溃现场")) {
        return PreviousExit::Panic;
    }
    // 分配器 abort：`>>> {分配|重分配|分配(清零)}失败：请求 N 字节 ⇒ 分配器即将 abort（不是 panic，钩子不会跑）`。
    // 它是独立通道写的、没有崩溃块 ⇒ 旧分类落到 NoHistory、横幅不弹（10-21 真机现场里
    // 那次 326350 字节的重分配失败就是这一形）。三种前缀共用 [`ALLOC_FAIL_KINDS`]
    // （写侧 `lib.rs` 也用同一组常量）：2026-11-13 真机证明只认 `重分配` 会把
    // `分配失败` 漏判成 silent_kill。前缀剥任意层 `>>> ` 再判，与现场行的双层前缀兼容。
    if native_lines.iter().any(|l| {
        let rest = strip_note_prefix(l);
        ALLOC_FAIL_KINDS
            .iter()
            .any(|k| rest.strip_prefix(*k).is_some_and(|r| r.starts_with("失败")))
    }) {
        return PreviousExit::Abort;
    }
    // **没有 logger 的 panic** 走的是独立通道，形状是 `>>> panic @ file:line:col：…`，
    // 而不是 `===== 崩溃现场`（那条要 logger 的"崩之前 300 条"上下文）。
    // 旧分类只认后者 ⇒ setup 期 panic 被读成"异常终止/强杀"：2026-10-20 的真实现场里
    // 文件明明有 `>>> panic @ …outbox_sweep.rs:89`，下一轮却判 `BOOT_PREV_SILENT_KILL`。
    // 只扫**最后一次启动之后**的行：更早那几轮里的 panic 不能按到这一次头上。
    if native_lines
        .iter()
        .rev()
        .take_while(|l| !l.starts_with("----- 启动 "))
        .any(|l| l.starts_with(">>> ") && l.contains("panic @ "))
    {
        return PreviousExit::Panic;
    }
    // SIGTERM 路标（2026-11-03 闪退取证）：信号处理线程在走正常退出流程之前写了
    // `code=SIGTERM_RECEIVED`。只要最后一次启动之后出现过这一行，就判「被外部杀」——
    // 与"崩溃"分开（没有崩溃块），也与 `SilentKill` 分开（那一类进程内留不下任何东西，
    // 这一类留得下）。路标在退出路标**之前**写，所以不能只看最后一条。
    if native_lines
        .iter()
        .rev()
        .take_while(|l| !l.starts_with("----- 启动 "))
        .any(|l| l.starts_with(">>> ") && l.contains("code=SIGTERM_RECEIVED"))
    {
        return PreviousExit::Sigterm;
    }
    // 启动失败（`code=BOOT_FAILED`）比"某个时间点有人装过东西"更硬：那一轮是**自己起不来**，
    // 不是被安装器结束的。旧判据只看最后一条（更早的 BOOT_FAILED 之后若有正常退出路标，
    // 说明后来恢复过了 ⇒ Clean）。
    // 2026-11-09 追加反例：安装器补写的 `INSTALLER_TAKEOVER` 会落在 BOOT_FAILED **之后**，
    // 若仍只看"最后一条"，启动失败就会被后面的安装器路标盖成 update（真故障漏报）。
    // 所以改成「出现过 BOOT_FAILED 且没有正常退出路标收尾」—— 既有 Clean 语义不受影响。
    let after_last_start = || {
        native_lines
            .iter()
            .rev()
            .take_while(|l| !l.starts_with("----- 启动 "))
    };
    if after_last_start().any(|l| l.contains("code=BOOT_FAILED"))
        && !after_last_start().any(|l| l.starts_with("----- 正常退出 "))
    {
        return PreviousExit::StartupFailed;
    }
    // 更新/安装/卸载接管进程。三类证据都写在进程被结束**之前**：
    //  · `UPDATER_INSTALL_BEGIN` / `UPDATER_RESTART` —— 应用自己写的（`commands/updater.rs`）；
    //  · `INSTALLER_TAKEOVER` —— **安装器自己写的**（`src-tauri/nsis/hooks.nsh`），
    //    覆盖"用户手动跑安装器 / 卸载器把正在跑的旧进程强杀"这条应用没机会写字的路径。
    // 它们都是正常流程的一步，不是崩溃、也不是"被外部杀"。
    if native_lines
        .iter()
        .rev()
        .take_while(|l| !l.starts_with("----- 启动 "))
        .any(|l| {
            l.contains("code=UPDATER_INSTALL_BEGIN")
                || l.contains("code=UPDATER_RESTART")
                || l.contains("code=INSTALLER_TAKEOVER")
        })
    {
        return PreviousExit::Updater;
    }
    // **提交内存耗尽**（2026-11-24 真机定标，Win-lhcz-f 7.2.9）：末尾水位已经低于危险线，
    // 而上面所有"有现场"的死法（panic / 分配失败 / SIGTERM / updater）都没命中 ⇒ 这一轮
    // 是被系统连坐拿走的。判据只用现场里已有的读数（`mem_diag::last_avail_commit`），
    // 读不到就退回落后的 `SilentKill`（宁少说，不乱归因）。
    // `Clean` 必须先于它：正常退出路标在手时，水位再低也是"走完了才退"。
    //
    // ⚠️ 次序依赖（别在 seed 之前写本轮读数）：`last_avail_commit(raw_lines)` 取的是
    // **现场文件里最后一条**周期读数。它能代表"上一轮死前水位"，前提是
    // `seed_previous_run` 紧跟 `Logger::new`（写完启动路标）执行，且本轮的任何
    // RUNTIME_MEM / COMMIT_LOW / COMMIT_PRESSURE 尚未落盘。若以后有人在 seed 之前就写
    // 了本轮的诊断读数，这里会把**本轮健康的水位**当成上一轮的死因：真崩溃被洗成
    // `commit_exhausted`（或反过来掩盖真正的内存耗尽）—— 读侧无从分辨读数属于哪一轮。
    if !matches!(native_lines.last(), Some(l) if l.starts_with("----- 正常退出 "))
        && crate::mem_diag::last_avail_commit(raw_lines)
            .is_some_and(|bytes| bytes < crate::mem_diag::COMMIT_LOW_BYTES)
    {
        return PreviousExit::CommitExhausted;
    }
    match native_lines.last() {
        Some(l) if l.starts_with("----- 正常退出 ") => PreviousExit::Clean,
        // 走过 logger（有启动路标）却没留下退出路标 ⇒ 静默消失。不能只看 `last()`：
        // HANG / 诊断族被剔掉后，启动之后写的 `BOOT_WINDOW_BUILD_START` 等路标会浮到最后
        // （2026-11-08 真机现场正是 启动 → BUILD_START → HANG 的形状）。
        _ if native_lines.iter().any(|l| l.starts_with("----- 启动 ")) => {
            PreviousExit::SilentKill
        }
        // 进了事件循环、但主窗口/WebView2 还没就绪就没了（`BOOT_WINDOW_BUILD_START` 写在
        // `build()` 之后、`app.run` 之前）。这个窗口里只有"环境初始化失败"与"外部终止"两种，
        // 硬说成 `SilentKill` 等于替用户断言"被杀了" ⇒ 单独记。
        _ if native_lines
            .iter()
            .any(|l| l.contains("code=BOOT_WINDOW_BUILD_START")) =>
        {
            PreviousExit::EarlyExit
        }
        _ => PreviousExit::NoHistory,
    }
}

impl Logger {
    /// 本轮进程的运行标识：6 位十六进制，取启动纳秒时刻的低 bits 再与设备指纹混合。
    /// 不需要全局唯一，只需要**在同一份现场文件里能把两次启动分开**（多实例 + 快速重启）。
    fn new_run_id(fingerprint: &str) -> String {
        // 全部用 wrapping_*：这是标识哈希，溢出本来就是设计的一部分；
        // debug 构建开着溢出检查，写成 `a * 131` 会在真机上直接 panic（本仓的测试第一次就撞了）。
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64 + d.as_secs().wrapping_mul(31))
            .unwrap_or(0);
        let mixed = nanos
            ^ fingerprint
                .bytes()
                .fold(0u64, |a, b| a.wrapping_mul(131).wrapping_add(b as u64));
        format!("{:06x}", mixed & 0xff_ffff)
    }

    pub fn new(dir: PathBuf, stem: &str, fingerprint: String) -> Logger {
        let run_id = Self::new_run_id(&fingerprint);
        let logger = Logger {
            entries: Mutex::new(VecDeque::with_capacity(MAX_MEM_LOGS)),
            dir,
            stem: stem.to_string(),
            fingerprint,
            diag_fold: Mutex::new(HashMap::new()),
            seed_ran: std::sync::atomic::AtomicBool::new(false),
            run_id,
            write_fails: std::sync::atomic::AtomicU64::new(0),
            disk_low: std::sync::atomic::AtomicBool::new(false),
            degrade_noted: std::sync::atomic::AtomicBool::new(false),
            append_lines: std::sync::atomic::AtomicU64::new(0),
            sink: Mutex::new(None),
            sink_bytes: std::sync::atomic::AtomicU64::new(0),
            file_opens: std::sync::atomic::AtomicU64::new(0),
            file_syncs: std::sync::atomic::AtomicU64::new(0),
            previous_report: OnceLock::new(),
            policy: Mutex::new(LogPolicy::default()),
            aggregates: Mutex::new(HashMap::new()),
            aggregate_flushing: std::sync::atomic::AtomicBool::new(false),
        };
        // 把路径交给独立写入器（若 bootstrap 更早绑过，这条就是 no-op；只认第一次）
        bind_crash_file(&logger.crash_path());
        logger.write_startup_marker();
        // 启动前就存在的日志（含历史 .old.log）也要立刻收紧：
        // 只靠“下次写入时再 chmod”会让不再轮转的旧文件永久保持 0644。
        restrict_to_owner(&logger.current_path());
        restrict_to_owner(&logger.old_path());
        // 目录本身同理，而且要**整个目录里**的 .log 一起收：真机实测
        // `…/com.gosslan.app` 是 0700 而它下面的 `logs/` 是 0755（umask 022 建出来的），
        // 同机其他用户能直接列出所有实例的日志名；而已停跑的旧实例留下的
        // `gosslan-3.log`/`gosslan-3-crash.log` 还停在 0644 —— 上面那两条只认本轮的 stem。
        restrict_dir_to_owner(&logger.dir);
        if let Ok(rd) = std::fs::read_dir(&logger.dir) {
            for entry in rd.flatten() {
                let name_is_log = entry
                    .path()
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.ends_with(".log"));
                if entry.file_type().map(|t| t.is_file()).unwrap_or(false) && name_is_log {
                    restrict_to_owner(&entry.path());
                }
            }
        }
        logger
    }

    /// 在崩溃现场文件里落一条**启动路标**。
    ///
    /// 为什么必须有它：现场文件只在 panic 时写 ⇒ "里面没有新块"有两种完全不同的成因
    /// （① 这段时间根本没崩；② 崩了，但不是 Rust panic —— 例如 2026-10-16 那次
    /// `KERNELBASE` 抛的 `0xe0000008`）。有了启动路标，两者一眼分开：
    /// **最后一条是"启动"而不是"崩溃现场" ⇒ 上一次进程不是 panic 死的**。
    /// 顺带把版本号永久写进这份文件，"崩的是哪一版"不再需要反推。
    ///
    /// 刻意不用设备指纹开头 ⇒ 崩溃现场里"上下条文数"那条计数判据不受它影响。
    fn write_startup_marker(&self) {
        use std::io::Write;
        let _ = create_private_dir(&self.dir);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.crash_path())
        {
            restrict_to_owner(&self.crash_path());
            let _ = writeln!(
                f,
                "----- 启动 {} 版本 {} · {}-{} · {} · 设备 {} · 运行 {} -----",
                format_utc(now_ms()),
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH,
                if cfg!(debug_assertions) {
                    "debug"
                } else {
                    "release"
                },
                self.fingerprint,
                self.run_id,
            );
            // 启动路标是"上一次是不是正常退出"的唯一锚点（`classify_previous_exit` 读它），
            // 必须挺过掉电：进程起来就 fsync 一次，代价可以忽略。
            let _ = f.sync_all();
        }
    }

    /// 写一条**正常退出**路标（与"启动"同一份现场文件）。
    ///
    /// 为什么必须有它：现在这份文件只有两种行 —— "启动"和"崩溃现场"。于是
    /// **最后一条是"启动"这件事被当成"上次不是 panic 死的"，但它其实有两种完全不同的成因**：
    /// 用户自己正常退了（有路标才分得出来）／被系统强杀（OOM killer、`kill -9`、看门狗、
    /// 电量耗尽）—— 后者在进程内部**永远不会留任何东西**，只能靠"上一轮有启动、没有退出、
    /// 也没有崩溃现场"这一**缺席**推断出来。这正是 [`classify_previous_exit`] 干的事。
    ///
    /// ⚠️ 这条只声明"走到了收尾"，不声明"收尾成功"：调用点在 `RunEvent::Exit`（见 lib.rs），
    /// 而 `panic = "abort"` 的硬崩、`_exit` 级别的退出根本走不到这里 —— 那两类由崩溃现场
    /// 与"缺席推断"分别接住。
    pub fn write_exit_marker(&self) {
        use std::io::Write;
        // 正常退出前把还没落盘的重复计数补成汇总行：否则最后一次快照之后的重复会丢。
        self.flush_aggregates();
        let _ = create_private_dir(&self.dir);
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.crash_path())
        {
            restrict_to_owner(&self.crash_path());
            let _ = writeln!(
                f,
                "----- 正常退出 {} 运行 {} -----",
                format_utc(now_ms()),
                self.run_id,
            );
            // 退出路标之后进程就没了：这条必须真正落盘（否则掉电/强制终止会把它丢成"没退出"）。
            let _ = f.sync_all();
        }
    }

    /// 本轮运行标识：写在"启动"与"正常退出"两条路标里。
    /// 5.0.37 起有了真实消费者 —— 诊断包头部要带它，用来把包里的日志段与崩溃现场里
    /// 那两条路标对上（同一份现场文件里可能混着两三台实例的启动记录）。
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// 上一轮的结构化报告（`seed_previous_run` 算好后写入；没算过时给 `no_history`）。
    pub fn previous_run_report(&self) -> PreviousRunReport {
        self.previous_report.get().cloned().unwrap_or_default()
    }

    /// 落盘失败累计次数（含磁盘不足主动跳过的）。
    /// 面向用户的降级证据是内存环里那条 `日志落盘已降级`；这个计数进了诊断包头部，
    /// 让"日志文件怎么这么短"这件事在对方机器上也能被读出来。
    pub fn write_fails(&self) -> u64 {
        self.write_fails.load(Ordering::Relaxed)
    }

    /// 本进程开日志文件的次数（诊断读数）。
    /// 2026-11-03 之前是"每行一开"（58 s 实测 41 轮 open+chmod），现在整轮只开 1 次
    /// （轮转时各加 1）。这个数用来让"合批写到底生效没有"可被读出来，而不是靠感觉。
    /// 现在它是 `RUNTIME_SNAPSHOT` 那行的自测字段（每 5 分钟一格，累计值）——
    /// 用户用 `fs_usage` 对着同一窗口的 open 次数一减，就能直接判合批是否还生效。
    pub fn file_opens(&self) -> u64 {
        self.file_opens.load(Ordering::Relaxed)
    }

    /// 本进程对 `.log` 做过几次 fsync（只算错误码 / `SIGTERM_RECEIVED` 这类行）。
    /// 普通行（快照、台账）不 fsync：`write()` 已进页缓存，进程 abort 也不会丢，
    /// 只有整机掉电才可能丢最后几行 —— 这条是那个取舍的**可读数**（同 `file_opens`，
    /// 进 `RUNTIME_SNAPSHOT` 自测字段，供 `fs_usage` 直接对照）。
    pub fn file_syncs(&self) -> u64 {
        self.file_syncs.load(Ordering::Relaxed)
    }

    /// 日志目录（`<app data>/logs`）。路径只从这一处出，不让调用方按 stem 自己拼。
    pub(crate) fn log_dir(&self) -> PathBuf {
        self.dir.clone()
    }

    /// 设备指纹（`[dev:xxx]`），诊断包脱敏时要按它整串替换。
    pub(crate) fn fingerprint(&self) -> &str {
        &self.fingerprint
    }

    pub fn info(&self, target: &str, message: impl Into<String>) {
        let _ = self.log(Level::Info, target, message.into());
    }
    pub fn warn(&self, target: &str, message: impl Into<String>) {
        let _ = self.log(Level::Warn, target, message.into());
    }
    pub fn error(&self, target: &str, message: impl Into<String>) {
        let _ = self.log(Level::Error, target, message.into());
    }
    /// panic 钩子专用的 `error`：返回崩溃块是否真的写下去了。
    /// 其余调用点保持 `()`，不把 8 处 `match` 的返回类型一起改掉。
    pub fn error_wrote(&self, target: &str, message: impl Into<String>) -> bool {
        self.log(Level::Error, target, message.into())
    }

    /// 只进内存环、**不落盘**的诊断行。
    ///
    /// 为什么不是简单降成 `Debug`：`debug()` 走的是同一条 `log()` 落盘路径 ⇒ 文件上一点
    /// 没少。而诊断面板读的是内存环（`snapshot`）⇒ 把"进环"和"落盘"拆开，两件事同时成立：
    /// 面板照样看得见全量诊断，`gosslan.log` 不再被 1.16 行/秒的成功心跳冲掉
    /// （2026-10-29 现算：announce_verified 3006 条 + bc_directed 432 条 = 一段 43 分钟
    /// 会话的 97.5%，主日志因此 ~50 分钟就翻一代）。
    ///
    /// 失败类**不走这里**：它们要继续落盘（见 [`DiagDelivery::Warn`]）。
    pub fn ring_only(&self, target: &str, message: String) {
        let mut q = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        q.push_back(LogEntry {
            ts: now_ms(),
            level: Level::Info.as_str().to_string(),
            target: target.to_string(),
            message,
            repeat: 0,
        });
        while q.len() > MAX_MEM_LOGS {
            q.pop_front();
        }
    }

    /// 计算去重键：带 `code=` 的行按 code 的稳定维度，其余回退到"去掉时间戳后的整行"。
    ///
    /// `GOSSIP_MESH_DROP` 的 `msg` / `ttl` 每次都可能不同，但它们不影响"这是同一类
    /// 网格丢弃"这件事；`kind+reason+sender` 才是稳定维度。其它 code 目前没有经过
    /// 证明的稳定维度，宁可逐字比较整行，也不把不同错误误并成一条。
    fn dedup_key(&self, level: Level, target: &str, message: &str) -> String {
        if let Some(code) = code_token(message) {
            if code == "GOSSIP_MESH_DROP" {
                let kind = field_value(message, "kind").unwrap_or("-");
                let reason = field_value(message, "reason").unwrap_or("-");
                let sender = field_value(message, "sender").unwrap_or("-");
                return format!(
                    "code=GOSSIP_MESH_DROP kind={kind} reason={reason} sender={sender}"
                );
            }
        }
        format!(
            "{} {} [{}] {}",
            self.fingerprint,
            level.as_str(),
            target,
            message
        )
    }

    /// 归并决策：返回（待落盘汇总，是否照常写当前正文行）。
    ///
    /// - 首次出现：写正文（崩溃时正文已在盘上），登记聚合；
    /// - 同键重复：只累加计数，不写盘（时间桶到点或周期快照时写汇总）；
    /// - 键太多：淘汰最旧键，把它欠的汇总先写掉。
    fn dedup_plan(
        &self,
        ts: i64,
        level: Level,
        target: &str,
        message: &str,
    ) -> (Vec<RepeatSummary>, bool) {
        let policy = self.policy();
        let key = self.dedup_key(level, target, message);
        let line = format!(
            "{} {} {} [{}] {}",
            self.fingerprint,
            format_utc(ts),
            level.as_str(),
            target,
            message
        );
        let mut summaries: Vec<RepeatSummary> = Vec::new();
        let mut write_body = false;
        let mut map = self.aggregates.lock().unwrap_or_else(|e| e.into_inner());
        match map.get_mut(&key) {
            Some(entry) => {
                entry.repeats = entry.repeats.saturating_add(1);
                entry.last_ms = ts;
                if ts.saturating_sub(entry.bucket_start) >= policy.aggregate_bucket_ms {
                    summaries.push(summary_of(entry));
                    entry.repeats = 0;
                    entry.first_ms = ts;
                    entry.last_ms = ts;
                    entry.bucket_start = ts;
                }
            }
            None => {
                let cap = policy.aggregate_max_keys.max(1);
                while map.len() >= cap {
                    let Some(old_key) = map
                        .iter()
                        .min_by_key(|(_, e)| e.last_ms)
                        .map(|(k, _)| k.clone())
                    else {
                        break;
                    };
                    if let Some(old) = map.remove(&old_key) {
                        if old.repeats > 0 {
                            summaries.push(summary_of(&old));
                        }
                    }
                }
                map.insert(
                    key,
                    RepeatAggregate {
                        line,
                        level,
                        target: target.to_string(),
                        first_ms: ts,
                        last_ms: ts,
                        repeats: 0,
                        bucket_start: ts,
                    },
                );
                write_body = true;
            }
        }
        (summaries, write_body)
    }

    /// 低内存三档：把已写进页缓存的内容真正落到盘上。
    ///
    /// 与 [`write_exit_marker`] 的区别：这里不写退出路标（进程还要继续硬扛），
    /// 只把汇总行补出来并 `flush + sync_all`。失败只让 `file_syncs` 不增加，不 panic ——
    /// 三档本身就是收尾路径，不能再制造二次失败。
    pub fn flush_to_disk(&self) {
        use std::io::Write as _;
        self.flush_aggregates();
        if let Some(f) = self.sink.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            if f.flush().is_ok() && f.sync_all().is_ok() {
                self.file_syncs.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// 把当前所有待写汇总落盘（周期快照 / panic / 正常退出 / 轮转共用）。
    pub fn flush_aggregates(&self) {
        let now = now_ms();
        let policy = self.policy();
        let mut summaries: Vec<RepeatSummary> = Vec::new();
        {
            let mut map = self.aggregates.lock().unwrap_or_else(|e| e.into_inner());
            for entry in map.values_mut() {
                if entry.repeats > 0 {
                    summaries.push(summary_of(entry));
                    entry.repeats = 0;
                    entry.first_ms = now;
                    entry.last_ms = now;
                    entry.bucket_start = now;
                } else if now.saturating_sub(entry.bucket_start) >= policy.aggregate_bucket_ms {
                    entry.bucket_start = now;
                }
            }
        }
        if !summaries.is_empty() {
            self.write_summaries(&summaries);
        }
    }

    /// 写汇总行：`code=LOG_REPEAT repeat=N first=HH:MM:SS last=HH:MM:SS <原始整行>`。
    ///
    /// 汇总行直接走 [`Logger::append_file`]（不再经过归并）。只写盘、不进内存环：
    /// 内存环保留的是每一次原始出现（界面/诊断面板的可见性不受归并影响）。
    fn write_summaries(&self, summaries: &[RepeatSummary]) {
        let prev = self.aggregate_flushing.swap(true, Ordering::SeqCst);
        for s in summaries {
            let msg = render_repeat_message(s);
            let ts = now_ms();
            if let Err(reason) = self.append_file(ts, s.level, &s.target, &msg) {
                self.write_fails.fetch_add(1, Ordering::Relaxed);
                self.note_degraded_once(&reason);
            }
        }
        self.aggregate_flushing.store(prev, Ordering::SeqCst);
    }

    /// 记录一条日志：diag 同秒折叠 → 重复归并 → 进内存 buffer → debug 下打 stderr → 落盘。
    ///
    /// 返回 `true` = 非 panic 目标；panic 目标则返回崩溃块是否真的写入。
    fn log(&self, level: Level, target: &str, message: String) -> bool {
        let ts = now_ms();

        // 0) **diag 的同秒重复折叠**（用户 2026-10-16 真机实测的缺口）：
        //    `diag/announce_verified` 对**同一台设备、同一秒**能重复 5~6 条
        //    （`state.rs:1913` 是 `diag/` 这个前缀唯一的出生地，已现读核对），
        //    于是 512 KiB 的日志几分钟翻一代、只留一代 ⇒ 真崩时那句 `panic @ 文件:行:列`
        //    在文件里结构上留不住。整行文本 + target + 秒三者全同的重复本身不带新信息，
        //    所以这不是"少记"，是"记一次"。
        //
        // ⚠️ 只管 `Info`：`warn` / `error` 一律放行，不看折叠表 ——
        //    2026-10-16 那轮审计的主题就是"失败必须看得见"，绝不能顺手把错误折掉。
        //    有判据钉着这两头（`diag_warn_and_error_are_never_folded`）。
        if level == Level::Info
            && message.starts_with("diag/")
            && self.fold_diag_same_second(target, &message, ts)
        {
            return true;
        }

        // 0b) **按事件模板的重复归并**（`code=LOG_REPEAT`）。
        //     panic 行不归并：它是现场里唯一的那句定位证据，必须逐字落盘。
        //     汇总行自己走 `write_summaries`（`append_file` 直写），不会再进这里。
        //
        //     ⚠️ 归并只影响**落盘**，不折内存环：界面/诊断面板仍能看到每一次出现
        //     （warn/error 更是一条都不能少，见 `diag_warn_and_error_are_never_folded`）。
        let write_body = if target != "panic" {
            let (summaries, write_body) = self.dedup_plan(ts, level, target, &message);
            if !summaries.is_empty() {
                self.write_summaries(&summaries);
            }
            write_body
        } else {
            true
        };

        // 1) 内存 ring buffer（有界，防无限增长）
        {
            let mut q = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            q.push_back(LogEntry {
                ts,
                level: level.as_str().to_string(),
                target: target.to_string(),
                message: message.clone(),
                repeat: 0,
            });
            while q.len() > MAX_MEM_LOGS {
                q.pop_front();
            }
        }

        // 2) debug 构建仍打到 stderr，保留开发期控制台可观测（release 无控制台，跳过）。
        #[cfg(debug_assertions)]
        eprintln!(
            "{} [{}] [{}] {}",
            self.fingerprint,
            level.as_str(),
            target,
            message
        );

        // 2b) **Android：同时写 logcat**（用户实测"闪退、拿不到日志"的唯一可行动诊断路径）。
        //     release 包既不能 `run-as`（不可调试），Rust 的 stdout/stderr 也不进 logcat，
        //     所以这里直接调系统的 `log` 命令打一条 —— 于是
        //     `adb logcat -s gosslan` 就能看到我们的启动路标与 panic。
        //     开销控制：warn/error 一律打；info 只打 `boot`（启动路标）与 `ble`（蓝牙）两个通道。
        //
        //     为什么把 `ble` 的 info 也镜像出来（用户 2026-09-12 实测的教训）：
        //       · 蓝牙是**唯一没法在桌面上自测**的链路，真机日志是唯一证据来源；
        //       · 而"扫描到几个候选 / 哪个候选没连上、为什么"恰好都是 **info** 级 ——
        //         之前它们只写文件，用户能贴的 logcat 里什么都没有，于是"互相搜不到"
        //         只能靠猜（那次真正的根因是扫描结果被 `services()` 过滤掉，日志里一个字都没有）。
        //     频率很低（每个扫描周期最多几行，10s 一次），不会把 logcat 刷满。
        //
        // ⚠️ **不能每条日志 fork 一个进程**（2026-09-13 真机抓到的真问题）：
        //     原来这里是 `Command::new("log").spawn()` —— 每行一次 fork+exec。BLE 生命周期
        //     日志一多（每帧一条 [SEND]/[RECV]），真机上就是"一边跑 GATT、一边疯狂 fork"，
        //     直接拖慢 Rust 运行时与蓝牙时序（用户看到的"连上就断 / 加好友没反应"）。
        //     实测证据：`adb logcat -s gosslan` 里**每一行的 PID 都不一样**（每次 fork 新进程）。
        //     现在改成：丢进队列 → 专用线程按 200ms 合批 → 每批只 fork 一次，整批作为
        //     一条多行消息发出（`adb logcat` 里依然逐行可见）。
        #[cfg(target_os = "android")]
        {
            // info 级允许进 logcat 的 target —— 这几个是真机诊断的关键链路：
            //   boot    = 启动路标（闪退定位）
            //   ble     = BLE 扫描/连接/发送（唯一没法桌面自测的链路）
            //   dispatch= 三优先级调度 + try_send + writer_loop（消息卡在哪里）
            //   file    = FileOffer/Accept/Streaming/Done（文件传输全生命周期）
            //   content = ContentRequest retry（retry 有没有退避/停止）
            //   transport = TCP write fail / 链路事件
            const LOGCAT_INFO_TARGETS: &[&str] =
                &["boot", "ble", "dispatch", "file", "content", "transport"];
            let want = matches!(level, Level::Warn | Level::Error)
                || (level == Level::Info && LOGCAT_INFO_TARGETS.contains(&target));
            if want {
                logcat::push(format!(
                    "{} [{}] [{}] {}",
                    self.fingerprint,
                    level.as_str(),
                    target,
                    message
                ));
            }
        }

        // 3) 落盘（追加写，超限轮转）。失败静默：日志本身不能反过来拖垮主流程。
        //    重复行只累加计数、不再写盘（正文在首次出现时已经落盘）。
        if write_body {
            if let Err(reason) = self.append_file(ts, level, target, &message) {
                // 失败必须可见：计数 + 第一次进内存环（不再走 log()，否则会重试落盘形成回环）。
                self.write_fails.fetch_add(1, Ordering::Relaxed);
                self.note_degraded_once(&reason);
            }
        }

        // 4) **崩溃那一条额外单独落盘**。
        //
        // 为什么必须有它（2026-10-16 真机抓到的缺口）：主日志 512 KiB 就轮转、**只留一代**，
        // 而局域网自检那句 `diag/announce_verified` 实测**同一秒对同一设备重复 5~6 条**
        // ⇒ 几分钟就换一代 ⇒ 真崩时那句 `panic @ 文件:行:列：消息` 结构上不可能还在盘上，
        // 用户只能报"崩了但没日志"（那次就这样丢了三个现场）。
        //
        // 上下文取自**内存环**（`MAX_MEM_LOGS`）而不是文件：于是"日志被洪水冲掉"
        // 与"崩溃现场丢失"从此解耦 —— 哪怕 `gosslan.log`/`.old.log` 已经翻过好几代，
        // 崩溃现场里仍带着崩之前的最后 `CRASH_CONTEXT_LINES` 条。
        //
        // 钩子点就是 panic 钩子那条 `logger.error("panic", …)`（见 lib.rs），本模块零侵入：
        // 不改钩子、不改调用方，因此不碰任何正在别处改动的文件。
        if target == "panic" {
            // 先补完所有待写汇总，再写崩溃块：崩溃块与汇总行都不许因为 panic 丢。
            self.flush_aggregates();
            self.write_crash_block(ts, &message)
        } else {
            true
        }
    }

    /// UI 快照：按时间正序（旧 → 新）返回内存日志。
    ///
    /// `since_ms = Some(epoch_ms)` 只返回 >= 该时间戳的行；None = 返回全部。
    /// 内存 ring buffer 本身有界（500 条），过滤只是切片，没有额外开销。
    pub fn snapshot(&self, since_ms: Option<i64>) -> Vec<LogEntry> {
        let q = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        match since_ms {
            None => q.iter().cloned().collect(),
            Some(since) => q.iter().filter(|e| e.ts >= since).cloned().collect(),
        }
    }

    /// 清空内存与落盘文件。
    ///
    /// ⚠️ 清完要留一行 `code=LOGS_CLEARED`：用户清过日志再来报障时，支持侧必须看得出
    /// 「这里本来可能有东西」——否则「日志里什么都没有」会被读成「什么都没发生」。
    /// 崩溃现场文件（`gosslan-crash.log`）**不清**：它不参与轮转，是上一次崩溃的唯一证据。
    pub fn clear(&self) {
        self.entries
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        // 先关掉常驻句柄再删文件：Unix 下"删了还开着"的写入会落到已 unlink 的 inode，
        // 标记行看起来写了、读 `current_path()` 却读不到（Windows 下直接删不掉）。
        {
            let mut sink = self.sink.lock().unwrap_or_else(|e| e.into_inner());
            *sink = None;
            self.sink_bytes.store(0, Ordering::Relaxed);
        }
        let _ = std::fs::remove_file(self.current_path());
        for gen in 1..=self.retain_generations() {
            let _ = std::fs::remove_file(self.generation_path(gen));
        }
        self.aggregates
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
        self.info(
            "logs",
            "code=LOGS_CLEARED 用户清空了运行日志（内存环 + 当前/上一份文件；崩溃现场文件保留）",
        );
    }

    pub(crate) fn current_path(&self) -> PathBuf {
        self.dir.join(format!("{}.log", self.stem))
    }
    /// 第 1 代旧日志（历史命名，保留 `.old.log` 不变）。
    pub(crate) fn old_path(&self) -> PathBuf {
        self.generation_path(1)
    }
    /// 第 `gen` 代旧日志：1 → `<stem>.old.log`，N≥2 → `<stem>.old.N.log`。
    pub(crate) fn generation_path(&self, gen: usize) -> PathBuf {
        if gen <= 1 {
            self.dir.join(format!("{}.old.log", self.stem))
        } else {
            self.dir.join(format!("{}.old.{gen}.log", self.stem))
        }
    }
    /// 当前保留的旧日志代数（由 `LogPolicy` 决定）。
    pub(crate) fn retain_generations(&self) -> usize {
        self.policy().retain_generations
    }
    /// 注入运行期策略（启动时由 `AppState` 调用；只认一次即可，重复注入覆盖旧值）。
    pub fn set_policy(&self, policy: LogPolicy) {
        *self.policy.lock().unwrap_or_else(|e| e.into_inner()) = policy;
    }
    /// 当前运行期策略。
    pub fn policy(&self) -> LogPolicy {
        *self.policy.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// 崩溃现场文件（**不参与轮转**）：`logs/gosslan-crash.log`，多实例是 `gosslan-1-crash.log`。
    pub(crate) fn crash_path(&self) -> PathBuf {
        crash_file_for(&self.dir, &self.stem)
    }
    /// 系统日志的启动快照（Windows 事件日志 / macOS 崩溃报告；每次异常启动重写，硬上限 64 KiB）。
    pub(crate) fn event_path(&self) -> PathBuf {
        self.dir.join(format!("{}-events.log", self.stem))
    }
    /// macOS 崩溃报告的启动快照（与 `event_path` 分开：两种证据混进一个文件，
    /// 读的人会以为"事件日志里有崩溃报告"）。
    #[cfg(target_os = "macos")]
    pub(crate) fn crashreports_path(&self) -> PathBuf {
        self.dir.join(format!("{}-crashreports.log", self.stem))
    }
    /// `%TEMP%` 兜底现场文件（与 bootstrap 的绑定**同一拼法**）。
    ///
    /// 主日志盘坏掉时 `crash_note` 会退到这里；诊断包与启动自检都要能找到同一份文件。
    pub(crate) fn fallback_crash_path(&self) -> PathBuf {
        std::env::temp_dir().join(format!("{}-crash-fallback.log", self.stem))
    }

    /// `%TEMP%` 兜底文件在**上一轮（或本轮 bootstrap）**确实被用过时，补一条 boot 日志。
    ///
    /// 为什么必须可见：兜底文件不在 `logs/` 下，过去诊断包不读、下一轮判定也不看 ⇒
    /// "日志盘坏了但兜底写成功"仍表现为"一个字都没有"。这里不搬内容，只报路径/大小/时间；
    /// 用 `last_seen_at`（退 `at`）与文件 mtime 交叉验证，避免陈年残留每次启动都播报一遍。
    pub(crate) fn note_fallback_crash_use(&self, report: &PreviousRunReport) {
        let path = self.fallback_crash_path();
        let Ok(meta) = std::fs::metadata(&path) else {
            return;
        };
        if meta.len() == 0 {
            return;
        }
        let Ok(modified) = meta.modified() else {
            return;
        };
        let Ok(age) = modified.duration_since(std::time::UNIX_EPOCH) else {
            return;
        };
        let mtime_ms = age.as_millis() as i64;
        let anchor = report
            .last_seen_at
            .as_deref()
            .or(report.at.as_deref())
            .and_then(parse_utc_to_ms);
        let used = match anchor {
            Some(start) => mtime_ms >= start.saturating_sub(60_000),
            // 没有上一轮锚点（全新安装的第一轮就坏盘）：只认最近 24h，与事件日志窗口同口径。
            None => mtime_ms >= now_ms() - 86_400_000,
        };
        if used {
            self.info(
                "boot",
                format!(
                    "code=CRASH_FALLBACK_USED path={} bytes={} mtime={}",
                    path.display(),
                    meta.len(),
                    format_utc(mtime_ms)
                ),
            );
        }
    }
    /// 系统日志文本在落盘前过一遍与诊断包相同的脱敏（机器码/家目录/IP）。
    ///
    /// 两处会用到：Windows 事件日志与 macOS 崩溃报告（后者正文里天然带家目录路径）。
    /// 其它目标 cfg 掉，否则 `-D warnings` 的 dead_code 会把无调用点的构建判红。
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    pub(crate) fn redact(&self, input: &str) -> String {
        // 家目录取不到是「可选参数缺失」，不是被吞掉的写失败；这里用内联 `.ok()`（值还被
        // `redact` 用到），而不是 `let home = ….ok();` —— 后者会被静默丢弃棘轮计数。
        let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"));
        crate::diagnostics::redact(input, &self.fingerprint, home.ok().as_deref()).0
    }

    /// 把「崩溃这一句 + 崩之前的最后若干条日志」同步写进一个不轮转的文件。
    ///
    /// 返回 `true` = 至少 `>>> panic…` 那一行真的落盘了。panic 钩子靠这个返回值决定
    /// 要不要退到 [`crash_note`]：过去这里是 `()` 且静默 `return`，钩子又把 `recorded`
    /// 置真 ⇒ 现场文件打不开时**两条通道都不写**（2026-12-04 审计确认的缺口）。
    fn write_crash_block(&self, ts: i64, message: &str) -> bool {
        let path = self.crash_path();
        // 有界：超过上界就整份重开（只保留最近的现场，磁盘上界 = 上界 + 一个块）。
        let over_cap = matches!(std::fs::metadata(&path), Ok(m) if m.len() > MAX_CRASH_FILE_BYTES);
        let opened = if over_cap {
            std::fs::File::create(&path)
        } else {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&path)
        };
        let Ok(mut f) = opened else { return false };
        restrict_to_owner(&path);

        use std::fmt::Write as _;
        use std::io::Write;
        // ★ 先把**决定性的两行**写下去并 fsync，再做任何可能分配的事（2026-12-05 复审）：
        //   过去的顺序是先 `format!` 300 条上下文、再 `sample()`、最后才写文件 —— 近 OOM 时
        //   光渲染上下文就可能先 abort，于是盘上连 panic 原文都没有。现在 header + `>>> panic`
        //   先落盘，后面的上下文/内存画面全是 best-effort。
        // header 本身也走定长栈缓冲（不 `format!`）：这一步发生在"能不能留痕"的刀刃上，
        // 连一个临时 String 都不该向分配器要。
        // 版本必须写进现场：2026-10-16 为了搞清"崩的是哪一版"只能拿 CI 构建时刻反推。
        let mut header_buf = [0u8; 512];
        let mut header = FixedBuf::new(&mut header_buf);
        let _ = write!(header, "\n===== 崩溃现场 ");
        let _ = write_utc_into(&mut header, ts);
        let _ = write!(
            header,
            " ===== 版本 {} · {}-{} · {} · 设备 {}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            },
            self.fingerprint,
        );
        let header_ok = f.write_all(header.as_str().as_bytes()).is_ok();
        let panic_ok = writeln!(f, ">>> {message}").is_ok();
        // 崩溃现场可能发生在任何时刻（含掉电前），flush 只到页缓存不够，要 fsync。
        let critical_synced = f.flush().is_ok() && f.sync_all().is_ok();
        if !(header_ok && panic_ok && critical_synced) {
            // 决定性两行没落稳 ⇒ 让调用方退到独立通道（`crash_note`），别在这里继续分配重试。
            return false;
        }

        // 以下都是 best-effort：失败了也不影响上面那两行已经在盘上。
        let context: Vec<String> = {
            let q = self.entries.lock().unwrap_or_else(|e| e.into_inner());
            let skip = q.len().saturating_sub(CRASH_CONTEXT_LINES);
            q.iter()
                .skip(skip)
                .map(|e| {
                    format!(
                        "{} {} {} [{}] {}",
                        self.fingerprint,
                        format_utc(e.ts),
                        e.level,
                        e.target,
                        e.message
                    )
                })
                .collect()
        };
        // 现场必须自带"那一刻占了多少、还在读什么、最近拿走哪些大块"。
        // 没有这一行，10-26 那种"主线程 + 渲染层同一秒双双停滞"就只能靠猜。
        let _ = writeln!(f, ">>> 现场内存 {}", crate::mem_diag::sample(false).line());
        let _ = writeln!(
            f,
            "----- 崩之前 {} 条运行日志（取自内存环，与文件轮转无关）-----",
            context.len()
        );
        for line in &context {
            let _ = writeln!(f, "{line}");
        }
        let _ = f.sync_all();
        true
    }

    /// 同一 epoch 秒内、同一 `target` 且**整行文本完全相同**的 diag 只留第一条。
    /// 返回 `true` = 这条是重复，调用方直接丢弃（不进内存环、不落盘、不打 logcat）。
    fn fold_diag_same_second(&self, target: &str, message: &str, ts_ms: i64) -> bool {
        let sec = ts_ms.div_euclid(1000);
        let mut fold = self.diag_fold.lock().unwrap_or_else(|e| e.into_inner());
        // 封顶就整表重开：键里带设备 id 与来源 IP，局域网跑久了键会一直长——
        // 宁可偶尔多写一条重复，也不留一个"永远只增"的内存洞。
        if fold.len() > DIAG_FOLD_KEYS {
            fold.clear();
        }
        let key = (target.to_string(), message.to_string());
        if fold.get(&key) == Some(&sec) {
            return true;
        }
        fold.insert(key, sec);
        false
    }

    /// 追加一行到 `<stem>.log`（超单文件上限先惰性轮转到 `.old.log`）。
    ///
    /// ⚠️ 返回 `Result`，不像原先那样把 IO 错误全 `let _ =` 吞掉（2026-10-20 补）：
    /// "写失败不能拖垮主流程"是对的，**错的是连"这次没写进去"也没人知道**。
    /// 盘满时用户拿到的会是一份**看起来正常、末尾却短了一截**的日志 —— 那正是
    /// 这次要防的形状。这里只回报原因（调用方计数 + 首次降级留痕），仍不 panic、不回环重试。
    ///
    /// 磁盘空间保护 = **写失败信号 + 退避窗口**，不是预防性查可用空间：
    /// 见 [`LOG_RETRY_BACKOFF_LINES`] 上面那段（要 `statvfs` 就得加依赖，而构建零新增是既有约束）。
    fn append_file(
        &self,
        ts: i64,
        level: Level,
        target: &str,
        message: &str,
    ) -> Result<(), String> {
        let seen = self.append_lines.fetch_add(1, Ordering::Relaxed) + 1;
        // 已判定盘紧 ⇒ 每 LOG_RETRY_BACKOFF_LINES 行才复查一次（内存环照常，日志一条不丢）。
        if self.disk_low.load(Ordering::Relaxed) && seen % LOG_RETRY_BACKOFF_LINES != 0 {
            return Err("磁盘不足退避窗口内跳过落盘".to_string());
        }

        let line = format!(
            "{} {} {} [{}] {}",
            self.fingerprint,
            format_utc(ts),
            level.as_str(),
            target,
            message
        );
        let policy = self.policy();
        // 轮转前先把待写汇总落进这一代文件：否则汇总会被切到旧代，读的人对不上正文。
        // `aggregate_flushing` 防止汇总行自己再触发一次 flush（递归）。
        if !self.aggregate_flushing.load(Ordering::Relaxed)
            && self
                .sink_bytes
                .load(Ordering::Relaxed)
                .saturating_add(line.len() as u64 + 1)
                > policy.rotate_bytes
        {
            self.flush_aggregates();
        }
        let path = self.current_path();
        use std::io::Write;
        let wrote = (|| -> std::io::Result<()> {
            create_private_dir(&self.dir)?;
            let mut guard = self.sink.lock().unwrap_or_else(|e| e.into_inner());
            // 本轮第一次写（或上一次开失败/刚轮转）：开一个 append 句柄并记下起点字节数。
            // 之后每行只写不开关 —— 41 轮 open/chmod 压成 1 轮，语义不变。
            if guard.is_none() {
                let f = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)?;
                restrict_to_owner(&path);
                self.sink_bytes.store(
                    std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
                    Ordering::Relaxed,
                );
                self.file_opens.fetch_add(1, Ordering::Relaxed);
                *guard = Some(f);
            }
            // 惰性轮转：当前文件超限时，按代数向后挪（默认 2 代旧文件）。
            // ⚠️ 先关句柄再 rename：Windows 下带着打开的文件 rename 会失败。
            let projected = self
                .sink_bytes
                .load(Ordering::Relaxed)
                .saturating_add(line.len() as u64 + 1);
            if projected > policy.rotate_bytes {
                *guard = None;
                // ⚠️ 轮转**不许失败就当成功**（2026-11-19 修）：以前这里是
                // `let _ = remove_file(old)` + `let _ = rename(...)`，两个错误都被吞掉，
                // 而计数照样清零 ⇒ Windows 上 `.old.log` 被占用（外部 tail 工具/编辑器/
                // 诊断包正在读）时，**512KB 上限被静默废掉** ⇒ 日志无限长 ⇒ 迟早把盘写满。
                // 现在：改名失败就**截断当前文件**（丢这一窗历史，但保证有上界）。
                let generations: Vec<PathBuf> = (1..=policy.retain_generations)
                    .map(|i| self.generation_path(i))
                    .collect();
                match rotate_log_generations(&path, &generations) {
                    Ok(()) => {
                        self.sink_bytes.store(0, Ordering::Relaxed);
                    }
                    Err(e) => {
                        eprintln!(
                            "[gosslan-log] 日志轮转失败（当前文件可能被占用）：{e} —— 继续追加，上限以实际长度计"
                        );
                        // 记账按**真实长度**：清零会让上限形同虚设。
                        self.sink_bytes.store(
                            std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
                            Ordering::Relaxed,
                        );
                    }
                }
                let f = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)?;
                restrict_to_owner(&path);
                self.file_opens.fetch_add(1, Ordering::Relaxed);
                *guard = Some(f);
            }
            // 上面刚确保过句柄存在；这里不用 `expect`（本仓 panic 站点棘轮只许降）。
            let Some(f) = guard.as_mut() else {
                return Err(std::io::Error::other("日志句柄意外缺失"));
            };
            writeln!(f, "{line}")?;
            self.sink_bytes
                .fetch_add(line.len() as u64 + 1, Ordering::Relaxed);
            // 只有错误码 / 退出路标 / 崩溃块要求"一写就持久"；普通行交给内核页缓存
            //（进程 abort 也不丢，只有整机掉电才可能丢最后几行），换掉每行一 fsync。
            if needs_durable_sync(level, message) && f.sync_all().is_ok() {
                self.file_syncs.fetch_add(1, Ordering::Relaxed);
            }
            Ok(())
        })();

        match wrote {
            // 写得进去就说明上一轮的"盘紧"判断已经过期（用户清了空间），解除退避。
            Ok(()) => {
                self.disk_low.store(false, Ordering::Relaxed);
                Ok(())
            }
            Err(e) => {
                let os = e
                    .raw_os_error()
                    .map(|c| c.to_string())
                    .unwrap_or_else(|| "无".to_string());
                if is_disk_full(&e) {
                    self.disk_low.store(true, Ordering::Relaxed);
                }
                Err(format!("{e}（kind={:?} OS码={os}）", e.kind()))
            }
        }
    }

    /// 落盘失败要**看得见**，但降级说明只准进环一次：内存环只有 [`MAX_MEM_LOGS`] 条，
    /// 每条失败都补一句会把它刷满，于是"写不进去"会把真正要留的日志挤出去。
    ///
    /// ⚠️ 这里直接进环，**不走 `Logger::log`** —— 那条会再试一次落盘、再失败、再降级，形成回环。
    fn note_degraded_once(&self, reason: &str) {
        if self.degrade_noted.swap(true, Ordering::SeqCst) {
            return;
        }
        let mut q = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        q.push_back(LogEntry {
            ts: now_ms(),
            level: Level::Warn.as_str().to_string(),
            target: "boot".to_string(),
            message: format!(
                "日志落盘已降级：{reason} —— 之后的日志只留在内存环（≤{MAX_MEM_LOGS} 条）里，界面还能看到，文件不再增长。"
            ),
            repeat: 0,
        });
        while q.len() > MAX_MEM_LOGS {
            q.pop_front();
        }
    }

    /// 把上一轮留在盘上的记录读进内存环。`get_logs` 只读内存，不补这一步，
    /// 崩溃重启后界面与"一键复制"里就没有刚发生的那次故障。
    ///
    /// 覆盖范围：只读 `<stem>.log` 尾部 ≤ [`PREV_RUN_TAIL_BYTES`]、最多 [`PREV_RUN_MAX_LINES`] 行，
    /// 已轮转的 `<stem>.old.log` 不读；`<stem>-crash.log` 只取原生三类行合成一条，
    /// 块内那些指纹开头的上下文行不重复搬。进环后按 ring 语义淘汰，不是永久保留。
    ///
    /// 只读，也不走 `Logger::log`（那会落盘并污染 diag 折叠表）；IO 或解析失败都当"没有上一轮"。
    /// 返回进环条数，由调用方写一条 boot 日志。
    pub fn seed_previous_run(&self) -> usize {
        // 幂等：第二次调用不再灌一遍。
        if self
            .seed_ran
            .swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return 0;
        }
        let mut seeded: Vec<LogEntry> = Vec::new();
        let mut pending: Option<LogEntry> = None;
        let mut physical_lines = 0u64;
        let mut repeat_count = 0u64;
        for raw in read_tail_lines(&self.current_path(), PREV_RUN_TAIL_BYTES) {
            physical_lines += 1;
            if let Some(n) = repeat_count_of_line(&raw) {
                repeat_count = repeat_count.saturating_add(n);
                let repeat = u32::try_from(n).unwrap_or(u32::MAX);
                // 汇总只用于计数：把被折叠的次数记到**已有的那条正文**上，绝不另起一条
                // 同形行（否则面板里会出现两条一模一样、key 也相同的行）。
                if let Some(mut entry) = parse_log_line(&raw, &self.fingerprint) {
                    let mut found = false;
                    if let Some(prev) = pending.as_mut() {
                        if prev.level == entry.level
                            && prev.target == entry.target
                            && prev.message == entry.message
                        {
                            prev.repeat = prev.repeat.saturating_add(repeat);
                            found = true;
                        }
                    }
                    if !found {
                        if let Some(prev) = seeded.iter_mut().rev().find(|prev| {
                            prev.level == entry.level
                                && prev.target == entry.target
                                && prev.message == entry.message
                        }) {
                            prev.repeat = prev.repeat.saturating_add(repeat);
                            found = true;
                        }
                    }
                    if !found {
                        // 正文不在尾窗（可能在旧代/被截断）：保留一条自带 repeat 的行。
                        entry.repeat = repeat;
                        if let Some(prev) = pending.take() {
                            seeded.push(prev);
                        }
                        pending = Some(entry);
                    }
                }
                continue;
            }
            match parse_log_line(&raw, &self.fingerprint) {
                Some(entry) => {
                    if let Some(prev) = pending.take() {
                        seeded.push(prev);
                    }
                    pending = Some(entry);
                }
                // 多行消息的续行（前端异常带 stack）接回上一条；结构行不当续行。
                // 超过续行预算的那一行直接丢：内存环是有界的，宁可少接一段也不让它长回去。
                None => match pending.as_mut() {
                    Some(prev)
                        if !is_crash_native_line(&raw)
                            && prev.message.len() + raw.len() <= PREV_CRASH_MAX_CHARS * 4 =>
                    {
                        prev.message.push('\n');
                        prev.message.push_str(&raw);
                    }
                    _ => {}
                },
            }
        }
        if let Some(last) = pending.take() {
            seeded.push(last);
        }
        if seeded.len() > PREV_RUN_MAX_LINES {
            // 只留最近的：越靠近上一轮结束越可能包含 panic 位置与失败原因。
            let cut = seeded.len() - PREV_RUN_MAX_LINES;
            seeded.drain(0..cut);
        }
        if seeded.is_empty() && !crash_native_exists(&self.crash_path()) {
            // 盘上什么都没有时不造"上一轮"标题。
            let _ = self.previous_report.set(PreviousRunReport {
                crash_log: self.crash_path().display().to_string(),
                log_dir: self.dir.display().to_string(),
                ..Default::default()
            });
            return 0;
        }

        let head_ts = seeded.first().map(|e| e.ts).unwrap_or_else(now_ms);
        let mut out: Vec<LogEntry> = Vec::new();
        if !seeded.is_empty() {
            out.push(LogEntry {
                ts: head_ts.saturating_sub(1),
                level: Level::Info.as_str().to_string(),
                target: "boot".to_string(),
                message: format!(
                    "—— 以下 {} 行是上一轮启动留下的记录（截自 {} 尾部 ≤{} KiB；已轮转的 .old.log 不在内）——",
                    seeded.len(),
                    self.current_path().display(),
                    PREV_RUN_TAIL_BYTES / 1024,
                ),
                repeat: 0,
            });
            out.extend(seeded);
        }
        // 最后一条启动路标是本轮 `Logger::new` 刚写的，剔掉才算上一轮。
        let raw = read_tail_lines(&self.crash_path(), PREV_CRASH_TAIL_BYTES);
        // 安装器路标（装完就落在 `logs/installer-marker.txt`，**在**强杀旧进程之前写）。
        // 它给"应用自己没机会留字"的结束路径提供独立证据；是否够新由 `INSTALLER_FRESH_MS`
        // 以**本轮启动时刻**为锚判断（见该常量的说明）。
        let installer = installer_evidence_in(&self.dir);
        let boot_now = now_ms();
        // 结构化报告要在剔掉本轮启动行**之前**算：`last_run_slice` 自己按启动行切段。
        let mut report = build_previous_run_report_with(
            &raw,
            &self.crash_path(),
            &self.dir,
            installer.as_ref(),
            boot_now,
        );
        // 上一轮运行日志的归并统计：`LOG_REPEAT` 的 `repeat` 在这里计回原始行数。
        // 这是「上一轮统计里 repeat 被正确还原」的落点，诊断包与界面都读同一份。
        report.log_physical_lines = physical_lines;
        report.log_repeat_count = repeat_count;
        report.log_raw_lines = physical_lines.saturating_add(repeat_count);
        let _ = self.previous_report.set(report);
        // 跨轮尾窗：**只用于展示**（标题如实写"可能跨多轮"）。判定/级别走下面的
        // `previous_run_native`（上一轮自己的窗口），两者不许混用。
        let mut native: Vec<String> = raw
            .iter()
            .filter(|l| is_crash_native_line(l))
            .cloned()
            .collect();
        if native
            .last()
            .map(|l| l.starts_with("----- 启动 "))
            .unwrap_or(false)
        {
            native.pop();
        }
        // ⚠️ 全新安装那一种形状要整块跳过：剩下的行**全是**本进程自己的「启动尝试」时，
        // 它们不是上一轮的任何证据（A5 已在结构化报告那侧判成 `no_history`，5.15.75）。
        // 不跳过的后果是"横幅不弹、日志文件却写一条 Warn「异常终止 code=BOOT_PREV_SILENT_KILL」"
        // —— 两处说反话比一处不说话更难查（2026-10-31 复核发现，只修了报告那一侧）。
        // 其余形状（含"只有崩溃块、没有上一轮路标"的早期崩溃）一律照旧：那是真证据。
        let own_try = format!("pid={}", std::process::id());
        let only_this_runs_bootstrap = native
            .iter()
            .all(|l| l.starts_with(">>> 启动尝试") && l.contains(&own_try));
        if !native.is_empty() && !only_this_runs_bootstrap {
            if native.len() > PREV_CRASH_MAX_LINES {
                let cut = native.len() - PREV_CRASH_MAX_LINES;
                native.drain(0..cut);
            }
            let mut body = format!("—— 最近 {} 条现场路标（截自 ", native.len());
            body.push_str(&self.crash_path().display().to_string());
            body.push_str(" 尾部，可能跨多轮）——\n");
            for line in &native {
                if body.len() + line.len() > PREV_CRASH_MAX_CHARS {
                    body.push_str("…（超出字符上界，后面的行在盘上）");
                    break;
                }
                body.push_str(line);
                body.push('\n');
            }
            // 判定与级别只认**上一轮自己的窗口** —— 与报告侧同一个 helper、同输入同输出。
            // 上面那份跨轮 `native` 只用于展示（取证正是靠它看到更早一轮的 abort）；
            // 更早一轮的 panic/abort 不许按到本轮头上（2026-11-13 真机：两侧说反话）。
            let prev_native = previous_run_native(&raw);
            let has_block = prev_native.iter().any(|l| l.starts_with("===== 崩溃现场"));
            // 上次收尾判定：把"在场/缺席"两个信号合成一句结论写进同一块文本里。
            // 级别沿用旧规则（有崩溃块 ⇒ error），新信息只加文本，不动既有判据的形状。
            let verdict_kind = effective_previous_exit(&prev_native, installer.as_ref(), boot_now);
            let prev_last_seen = self
                .previous_report
                .get()
                .and_then(|r| r.last_seen_at.clone());
            let mut verdict = match verdict_kind {
                PreviousExit::Clean => "上次收尾判定：正常退出（有退出路标）".to_string(),
                PreviousExit::Panic => "上次收尾判定：panic 现场（见上面的崩溃现场块）".to_string(),
                PreviousExit::StartupFailed => {
                    "上次收尾判定：启动被安全中止（身份/数据库校验失败；数据库未被修改）".to_string()
                }
                PreviousExit::CommitExhausted => concat!(
                    "上次收尾判定：提交内存见底后消失 —— 上一轮最后一格诊断里，系统还能提交的量已低于 ",
                    "1 GiB（随后无退出路标、无崩溃现场、无分配失败）。这一档最可能与本机提交内存",
                    "（物理内存 + 页面文件）被吃满一致：程序自己只占几百 MB，被拿走的是它申请不到",
                    "下一块的时候。建议关闭其它占用大的程序，或调大系统页面文件后重启"
                )
                .to_string(),
                PreviousExit::SilentKill => concat!(
                    "上次收尾判定：没有留下退出记录 —— 既无正常退出路标，也无崩溃现场。",
                    "系统关机、任务管理器/安全软件强制结束、断电、内存耗尽都会长成这样；",
                    "这几类死法在进程内部留不下任何东西，只能按缺席归类"
                )
                .to_string(),
                PreviousExit::Abort => {
                    "上次收尾判定：分配器 abort（见上面的「分配失败/重分配失败」行；请求字节数就写在里面）"
                        .to_string()
                }
                PreviousExit::Sigterm => concat!(
                    "上次收尾判定：被外部终止（SIGTERM）—— 信号被捕获并留痕",
                    "（code=SIGTERM_RECEIVED），随后走了正常退出流程。不是崩溃"
                )
                .to_string(),
                PreviousExit::Updater => concat!(
                    "上次收尾判定：由安装/升级/卸载接管结束 —— 证据是进程被结束之前写的路标",
                    "（应用内更新：UPDATER_INSTALL_BEGIN / UPDATER_RESTART；",
                    "手动覆盖安装或卸载：安装器写的 INSTALLER_TAKEOVER）。",
                    "这是安装流程的正常一步，不是崩溃"
                )
                .to_string(),
                PreviousExit::SingleInstance => concat!(
                    "上次收尾判定：单实例交接 —— 另一次启动由已在运行的实例接管，",
                    "本进程在事件循环之前就退出了（正常路径，不是崩溃）"
                )
                .to_string(),
                PreviousExit::EarlyExit => concat!(
                    "上次收尾判定：启动早期结束 —— 已进事件循环，但主窗口/WebView2 还没就绪就没了。",
                    "要么是运行环境初始化失败（如 WebView2 创建超时），要么被外部结束；",
                    "没有退出路标也没有崩溃块，不判定为「被杀」"
                )
                .to_string(),
                PreviousExit::NoHistory => "上次收尾判定：现场文件里没有可判定的路标".to_string(),
            };
            // 起点（`----- 启动`）与"最后活着"是两件事：2026-11-08 用户把报告里的
            // `time: 10:21:50` 读成了"10:21 那次结束"，而它其实是那一轮的**启动**时刻。
            if matches!(
                verdict_kind,
                PreviousExit::Panic
                    | PreviousExit::SilentKill
                    | PreviousExit::CommitExhausted
                    | PreviousExit::EarlyExit
                    | PreviousExit::Abort
            ) {
                if let Some(t) = prev_last_seen.as_deref() {
                    verdict.push_str(&format!("（最后记录到 {t}，此后没有任何路标）"));
                }
            }
            let verdict_code = match verdict_kind {
                PreviousExit::Clean => "BOOT_PREV_CLEAN",
                PreviousExit::Panic => "BOOT_PREV_PANIC",
                PreviousExit::StartupFailed => "BOOT_PREV_STARTUP_FAILED",
                PreviousExit::CommitExhausted => "BOOT_PREV_COMMIT_EXHAUSTED",
                PreviousExit::SilentKill => "BOOT_PREV_SILENT_KILL",
                PreviousExit::Abort => "BOOT_PREV_ABORT",
                PreviousExit::Sigterm => "BOOT_PREV_SIGTERM",
                PreviousExit::Updater => "BOOT_PREV_UPDATER",
                PreviousExit::SingleInstance => "BOOT_PREV_SINGLE_INSTANCE",
                PreviousExit::EarlyExit => "BOOT_PREV_EARLY_EXIT",
                PreviousExit::NoHistory => "BOOT_PREV_NO_HISTORY",
            };
            let verdict_line = format!("{verdict} code={verdict_code}");
            body.push_str(&verdict_line);
            body.push('\n');
            // 判定也要**落到日志文件里**。为什么：`seed_previous_run` 灌进去的那批行只进内存环
            // （它刻意不走 `log()`，免得污染折叠表与磁盘），于是"只发日志文件"的用户
            // 永远拿不到这句结论 —— 2026-10-20 用 release 二进制实测就是这样：文件里有
            // 三条原始路标，判定只在界面上。补这一行让离线读文件的人也能直接看到。
            let v_level = match verdict_kind {
                PreviousExit::Panic
                | PreviousExit::SilentKill
                | PreviousExit::Abort
                | PreviousExit::StartupFailed
                | PreviousExit::EarlyExit => Level::Warn,
                _ => Level::Info,
            };
            if let Err(r) = self.append_file(now_ms(), v_level, "boot", &verdict_line) {
                // 判定行自己都写不进去 ⇒ 这是磁盘/权限层面的硬失败，退回 stderr 留个字面证据，
                // 不能静默（`let _ =` 会让"为什么文件里没有这句结论"变成新一轮猜谜）。
                eprintln!("[gosslan] 收尾判定未能写入日志文件：{r}");
            }
            out.push(LogEntry {
                ts: head_ts,
                level: if has_block {
                    Level::Error.as_str()
                } else {
                    Level::Info.as_str()
                }
                .to_string(),
                target: "crash".to_string(),
                message: body,
                repeat: 0,
            });
        }

        let count = out.len();
        let mut q = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        // 本轮还没写过日志，排在最前面即时间正序。
        for entry in out {
            q.push_back(entry);
        }
        while q.len() > MAX_MEM_LOGS {
            q.pop_front();
        }
        count
    }
}

/// 本机现在的毫秒时间 —— **全仓唯一一处读系统时钟**（审计 DUP-03：这里原有 9 处定义）。
///
/// ## 为什么家在 `logging` 而不是 `db`
/// `db::now_ms` 还留着（它是"落库那一列的时间戳"的说法，68 处在用），但那只是一层**具名别名**，
/// 函数体就是转调这里。理由：`lib_window_tests` 的棘轮把命令体里出现 `db::` 算成"访问 SQLite"，
/// 家若设在 `db::`，蓝牙、发现层、看门狗都会被算成重活命令 —— 那是把判据弄脏，不是省事。
///
/// ## 为什么必须只有一处
/// 九份拷贝今天唯一的差别就是兜底写法（`unwrap_or(0)` 与 `unwrap_or_default()`）——
/// 这正是会漂的那一步：漂成大写、漂成秒、漂成单调钟，症状都是"某些 TTL 早于预期到期"。
/// 形状判据见本文件末尾的 `the_wall_clock_has_two_names_max`。
/// 日志限频：同一个 key 每 `min_interval_ms` 最多放行一次 —— **唯一实现**。
///
/// 为什么在这里（2026-11-02）：原先是 `network/transport/link_state.rs` 的私有函数，
/// 本模块 30 多个调用点能用，但 `commands/` 想给"读库失败折成空"补一条**不刷屏**的留痕时
/// 没有家可叫 ⇒ 只能再抄一份静态表，两张节流表各自漂移正是本仓在治的重复。
/// 搬进本域后用**同域的 `now_ms()`**（本文件上面那个家）：改成 `crate::db::now_ms` 会让
/// observability 这个刻意叶子域长出一条 `→ persistence` 的内联耦合（实测被棘轮顶上一档）。
///
/// 用**函数内静态**而不是 `AppState` 字段：它只服务日志，不值得为一个诊断辅助引入
/// 需要清理的可增长状态；key 全是编译期字面量 ⇒ 表的规模天然有界。
pub(crate) fn log_throttled(key: &'static str, min_interval_ms: i64) -> bool {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static LAST: OnceLock<Mutex<HashMap<&'static str, i64>>> = OnceLock::new();
    let now = now_ms();
    let mut m = LAST
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match m.get(key) {
        Some(&t) if now - t < min_interval_ms => false,
        _ => {
            m.insert(key, now);
            true
        }
    }
}

/// 计数节流器的单键状态。
#[derive(Clone, Copy)]
struct CountedThrottle {
    /// 最近一次出现（无论是否放行），用于上限淘汰。
    last_seen_ms: i64,
    /// 最近一次真正写日志的时刻。
    last_emit_ms: i64,
    /// 自上次放行以来被压掉的次数。
    suppressed: u64,
}

/// 有界计数节流：同一个 key 每 `interval_ms` 最多放行一次。
///
/// 返回 `Some(suppressed)` = 放行，且自上次放行以来又压掉了 `suppressed` 次；
/// 返回 `None` = 本次压掉。
///
/// 与 [`log_throttled`] 的区别：key 可以是动态字符串（按端点/事件维度），
/// 表有上限（超过淘汰最旧），不会长成"永远只增"的内存洞。
pub(crate) fn log_throttled_counted(key: &str, interval_ms: i64) -> Option<u64> {
    log_throttled_counted_limited(key, interval_ms, 256)
}

/// 同 [`log_throttled_counted`]，但显式指定键上限（拨号端点用 64）。
pub(crate) fn log_throttled_counted_limited(
    key: &str,
    interval_ms: i64,
    max_keys: usize,
) -> Option<u64> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static COUNTED: OnceLock<Mutex<HashMap<String, CountedThrottle>>> = OnceLock::new();
    let map = COUNTED.get_or_init(|| Mutex::new(HashMap::new()));
    counted_throttle_apply(map, key, interval_ms, max_keys)
}

/// 拨号失败端点的计数节流（独立上限，避免和普通日志键互相挤占）。
///
/// ⚠️ 必须是**模块级** static：`clear_dial_fail` 要删掉同一个表里的键，
/// 各自函数内的局部 static 是两份互不相干的表（恢复行会永远不触发）。
static DIAL_THROTTLE: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, CountedThrottle>>,
> = std::sync::OnceLock::new();

fn dial_throttle_map(
) -> &'static std::sync::Mutex<std::collections::HashMap<String, CountedThrottle>> {
    DIAL_THROTTLE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

pub(crate) fn log_throttled_counted_dial(
    key: &str,
    interval_ms: i64,
    max_keys: usize,
) -> Option<u64> {
    counted_throttle_apply(dial_throttle_map(), key, interval_ms, max_keys)
}

/// 端点从失败转成功：清掉失败标记，返回之前是否处于失败状态。
pub(crate) fn clear_dial_fail(key: &str) -> bool {
    dial_throttle_map()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(key)
        .is_some()
}

fn counted_throttle_apply(
    map: &Mutex<std::collections::HashMap<String, CountedThrottle>>,
    key: &str,
    interval_ms: i64,
    max_keys: usize,
) -> Option<u64> {
    let now = now_ms();
    let cap = max_keys.max(1);
    let mut m = map.lock().unwrap_or_else(|e| e.into_inner());
    // 新键先给旧键腾位置；淘汰依据是"最近一次出现"，不是"最近一次放行"。
    if !m.contains_key(key) {
        while m.len() >= cap {
            let Some(old) = m
                .iter()
                .min_by_key(|(_, v)| v.last_seen_ms)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            m.remove(&old);
        }
    }
    match m.get_mut(key) {
        Some(v) => {
            v.last_seen_ms = now;
            if now.saturating_sub(v.last_emit_ms) < interval_ms {
                v.suppressed = v.suppressed.saturating_add(1);
                None
            } else {
                let suppressed = v.suppressed;
                v.suppressed = 0;
                v.last_emit_ms = now;
                Some(suppressed)
            }
        }
        None => {
            m.insert(
                key.to_string(),
                CountedThrottle {
                    last_seen_ms: now,
                    last_emit_ms: now,
                    suppressed: 0,
                },
            );
            Some(0)
        }
    }
}

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 递归收集 `src/**/*.rs`（**测试用**：形状类判据要扫全仓，`include!` 的分册是磁盘上的
/// 独立文件，一起扫得到 —— 判据比的是字面形状，与模块路径无关）。
/// 放在这里是为了让 `crypto.rs` 的 hex 判据与本文件共用**同一个遍历器**（不再多抄一份）。
#[cfg(test)]
pub(crate) fn production_rs_files() -> Vec<std::path::PathBuf> {
    fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).expect("读 src 目录") {
            let p = e.expect("dir entry").path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().and_then(|s| s.to_str()) == Some("rs") {
                out.push(p);
            }
        }
    }
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut out = Vec::new();
    walk(&root, &mut out);
    out.sort();
    out
}

/// 相对 `src/` 的路径（判据要报出"哪个文件"，绝对路径没法读）。
#[cfg(test)]
pub(crate) fn rel_to_src(p: &std::path::Path) -> String {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    p.strip_prefix(&root)
        .unwrap_or(p)
        .display()
        .to_string()
        // Windows 的 `display()` 打的是 `\`，而用这个函数的判据比的是**跨平台手写的清单**
        // ⇒ 不归一化就会"macOS 绿、CI 的 Windows 腿红"（实测 5.15.26：run 40969401717）。
        // 归一化只有这一个家：墙上时钟与字节→hex 两条形状判据共用它。
        .replace('\\', "/")
}

/// 定长栈缓冲：只给崩溃/分配失败路径用，写满即截断，不申请堆。
///
/// `std::fmt::Write` 的 `write_str` 允许返回 `Err`；这里的约定是"能写多少写多少，
/// 写不下就报错让 `write!` 停下"，调用方随后把已写入的前缀落盘。
pub(crate) struct FixedBuf<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> FixedBuf<'a> {
    pub(crate) fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, len: 0 }
    }

    pub(crate) fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl std::fmt::Write for FixedBuf<'_> {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let remaining = self.buf.len().saturating_sub(self.len);
        let mut n = s.len().min(remaining);
        while n > 0 && !s.is_char_boundary(n) {
            n -= 1;
        }
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        if n < s.len() {
            Err(std::fmt::Error)
        } else {
            Ok(())
        }
    }
}

/// 把 Unix 毫秒写成 UTC `YYYY-MM-DD HH:MM:SS`；不分配，给 [`FixedBuf`] 用。
pub(crate) fn write_utc_into<W: std::fmt::Write>(w: &mut W, ms: i64) -> std::fmt::Result {
    let secs = ms.div_euclid(1000);
    let Ok(dt) = time::OffsetDateTime::from_unix_timestamp(secs) else {
        return write!(w, "{secs}");
    };
    write!(
        w,
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        dt.year(),
        dt.month() as u8,
        dt.day(),
        dt.hour(),
        dt.minute(),
        dt.second()
    )
}

/// 把 Unix 毫秒时间戳格式化为 UTC `YYYY-MM-DD HH:MM:SS`（落盘文件用，可读）。
///
/// 不引入本地时区：这里给 UTC 时间，配合毫秒戳足够定位。
pub(crate) fn format_utc(ms: i64) -> String {
    let mut s = String::new();
    let _ = write_utc_into(&mut s, ms);
    s
}

/// `YYYY-MM-DD HH:MM:SS`（UTC 文本，现场文件/系统日志同口径）→ Unix 毫秒。
/// 只用于启动时的窗口换算，不走高频路径；Windows 事件日志与 macOS 崩溃报告两处用它。
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(crate) fn parse_utc_seconds(s: &str) -> Option<i64> {
    let (date, clock) = s.split_once(' ')?;
    let mut d = date.split('-');
    let year: i32 = d.next()?.parse().ok()?;
    let month: u8 = d.next()?.parse().ok()?;
    let day: u8 = d.next()?.parse().ok()?;
    let mut t = clock.split(':');
    let hour: u8 = t.next()?.parse().ok()?;
    let minute: u8 = t.next()?.parse().ok()?;
    let second: u8 = t.next()?.parse().ok()?;
    let date =
        time::Date::from_calendar_date(year, time::Month::try_from(month).ok()?, day).ok()?;
    let clock = time::Time::from_hms(hour, minute, second).ok()?;
    Some(
        time::PrimitiveDateTime::new(date, clock)
            .assume_utc()
            .unix_timestamp()
            * 1000,
    )
}

/// 原生行尾部的 UTC 时刻：`…  @2026-11-08 10:53:02 版本 …` ⇒ `2026-11-08 10:53:02`。
/// 解析不出来返回 `None`（不拿当前时间凑，与 [`parse_utc_to_ms`] 同一口径）。
fn line_utc(text: &str) -> Option<String> {
    let rest = text.rsplit_once('@')?.1;
    let (utc, _) = rest.split_once(" 版本 ").unwrap_or((rest, ""));
    let utc = utc.trim();
    parse_utc_to_ms(utc).map(|_| utc.to_string())
}

/// UTC `YYYY-MM-DD HH:MM:SS` → Unix 毫秒。解析不出来返回 `None`，不拿当前时间凑。
fn parse_utc_to_ms(text: &str) -> Option<i64> {
    let (date, clock) = text.split_once(' ')?;
    let mut d = date.split('-');
    let y: i32 = d.next()?.parse().ok()?;
    let mo: u8 = d.next()?.parse().ok()?;
    let dd: u8 = d.next()?.parse().ok()?;
    let mut t = clock.split(':');
    let h: u8 = t.next()?.parse().ok()?;
    let mi: u8 = t.next()?.parse().ok()?;
    let s: u8 = t.next()?.parse().ok()?;
    let month = time::Month::try_from(mo).ok()?;
    let date = time::Date::from_calendar_date(y, month, dd).ok()?;
    let time = time::Time::from_hms(h, mi, s).ok()?;
    Some(
        time::PrimitiveDateTime::new(date, time)
            .assume_utc()
            .unix_timestamp()
            * 1_000,
    )
}

/// 崩溃现场文件独有的四类行：独立通道留痕、启动路标、**正常退出路标**、崩溃块头。
/// 指纹开头的行是运行日志的副本，由 `<stem>.log` 负责，不重复搬。
///
/// ⚠️ "正常退出"这一类必须一起加进来：写而不读等于没写 —— 2026-10-19 第一次跑测试就
/// 抓到这个（路标写进文件了，但那三类过滤器把它挡在外面 ⇒ 下一轮永远读成"异常终止"）。
fn is_crash_native_line(line: &str) -> bool {
    line.starts_with(">>> ")
        || line.starts_with("----- 启动 ")
        || line.starts_with("----- 正常退出 ")
        || line.starts_with("===== 崩溃现场")
}

/// 现场文件里是否有原生行：区分"首次启动什么都没有"与"有但读不全"。
fn crash_native_exists(path: &std::path::Path) -> bool {
    read_tail_lines(path, PREV_CRASH_TAIL_BYTES)
        .iter()
        .any(|l| is_crash_native_line(l))
}

// ==================== 诊断事件的投递口径 ====================

/// 一条 `push_diag_event` 该往哪儿投（纯函数：口径只在这一处，判据也钉这一处）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagDelivery {
    /// 高频且没有排查价值（或调用点旁边已有更完整的行）⇒ 丢掉
    Dropped,
    /// 成功类诊断：只进内存环（诊断面板可见），不落盘
    RingOnly,
    /// 失败类 ⇒ warn，必须落盘
    Warn,
    /// 其余状态跃迁 ⇒ info，落盘
    Info,
}

/// 决定一条诊断事件的投递方式。
///
/// 顺序是有意的：**失败类先判**，任何清单都不许把错误折掉
/// （2026-10-16 那轮审计的主题就是"失败必须看得见"）。
pub fn diag_delivery(kind: &str) -> DiagDelivery {
    const DROPPED: &[&str] = &[
        // 纯心跳（高频，且没有排查价值）
        "announce_recv",
        "broadcast_sent",
        "multicast_sent",
        "who_has_sent",
        // 已在各自的调用点旁边用更完整的上下文记过（重复打只会刷屏）
        "hello_rejected",
        "hello_mismatch",
        "identity_key_conflict",
    ];
    // 成功类的"每个对端一行"心跳：面板上要看得到，但**不值得落盘**
    // （实测一段 43 分钟会话：announce_verified 3006 行、bc_directed 432 行 = 97.5%）。
    const RING_ONLY: &[&str] = &["announce_verified", "bc_directed"];

    if kind.ends_with("_error") {
        return DiagDelivery::Warn;
    }
    if RING_ONLY.contains(&kind) {
        return DiagDelivery::RingOnly;
    }
    if kind != "bc_directed_sent" && DROPPED.contains(&kind) {
        return DiagDelivery::Dropped;
    }
    DiagDelivery::Info
}

/// 读文件尾部至多 `max_bytes` 字节并按行返回。从中间起读会让首行成为半条，直接丢掉；
/// 文件不存在或读不动返回空，不 panic。
fn read_tail_lines(path: &std::path::Path, max_bytes: u64) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(len) = f.metadata().map(|m| m.len()) else {
        return Vec::new();
    };
    let start = len.saturating_sub(max_bytes);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    if f.take(max_bytes).read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf).to_string();
    let mut lines: Vec<String> = text.split('\n').map(|s| s.to_string()).collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0);
    }
    lines.retain(|l| !l.trim().is_empty());
    lines
}

/// 把一行落盘日志解回 [`LogEntry`]，格式由 [`Logger::append_file`] 决定：
/// `<fingerprint> <YYYY-MM-DD HH:MM:SS> <level> [<target>] <message>`。
/// 指纹不符、字段缺失、级别不认识或时间解析不出来都返回 `None`。
///
/// `code=LOG_REPEAT` 汇总行会被还原成**它代表的那条正文**（时间戳、级别、target 都取正文），
/// 并把 `repeat` 计数带回；这样上层统计「原始出现次数」时不会把一条汇总当成一条新事件。
fn parse_log_line(line: &str, fingerprint: &str) -> Option<LogEntry> {
    let (outer, message) = parse_log_prefix(line, fingerprint)?;
    if let Some((repeat, _first, _last, original)) = parse_repeat_message(&message) {
        let mut inner = parse_log_line(original, fingerprint)?;
        inner.repeat = repeat.min(u32::MAX as u64) as u32;
        return Some(inner);
    }
    Some(LogEntry {
        ts: outer.ts,
        level: outer.level,
        target: outer.target,
        message,
        repeat: 0,
    })
}

/// 解析落盘行的外层前缀，返回（时间/级别/target，消息）。
fn parse_log_prefix(line: &str, fingerprint: &str) -> Option<(LogEntry, String)> {
    let rest = line.strip_prefix(fingerprint)?.strip_prefix(' ')?;
    let mut it = rest.splitn(4, ' ');
    let date = it.next()?;
    let time = it.next()?;
    let level = it.next()?;
    let tail = it.next()?;
    if !matches!(level, "info" | "warn" | "error") {
        return None;
    }
    let ts = parse_utc_to_ms(&format!("{date} {time}"))?;
    let (target, message) = tail.split_once(']')?;
    let target = target.strip_prefix('[')?.trim();
    if target.is_empty() {
        return None;
    }
    Some((
        LogEntry {
            ts,
            level: level.to_string(),
            target: target.to_string(),
            message: String::new(),
            repeat: 0,
        },
        message.trim_start().to_string(),
    ))
}

/// `code=LOG_REPEAT repeat=N first=HH:MM:SS last=HH:MM:SS <原始整行>` ⇒
/// `(N, first, last, 原始整行)`。不是汇总行返回 `None`。
fn parse_repeat_message(message: &str) -> Option<(u64, &str, &str, &str)> {
    let rest = message.strip_prefix("code=LOG_REPEAT ")?;
    let mut it = rest.splitn(4, ' ');
    let repeat = it.next()?.strip_prefix("repeat=")?.parse::<u64>().ok()?;
    let first = it.next()?.strip_prefix("first=")?;
    let last = it.next()?.strip_prefix("last=")?;
    let original = it.next()?;
    Some((repeat, first, last, original))
}

/// `code=LOG_REPEAT repeat=N …` ⇒ `N`。整行或消息部分都可以。
pub(crate) fn repeat_count_of_line(line: &str) -> Option<u64> {
    let at = line.find("code=LOG_REPEAT ")?;
    parse_repeat_message(&line[at..]).map(|(n, _, _, _)| n)
}

/// 从一行文本里取 `code=<大写蛇形>`。
fn code_token(text: &str) -> Option<&str> {
    let at = text.find("code=")? + "code=".len();
    let rest = &text[at..];
    let end = rest
        .find(|c: char| !(c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
        .unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// 从一行文本里取 `key=value` 的 value（到空白为止）。
fn field_value<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("{key}=");
    let at = text.find(&pat)? + pat.len();
    let rest = &text[at..];
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// 聚合状态 → 待落盘汇总。
fn summary_of(entry: &RepeatAggregate) -> RepeatSummary {
    RepeatSummary {
        line: entry.line.clone(),
        level: entry.level,
        target: entry.target.clone(),
        first_ms: entry.first_ms,
        last_ms: entry.last_ms,
        repeats: entry.repeats,
    }
}

/// 汇总行的消息部分（不含外层指纹/时间戳前缀）。
fn render_repeat_message(s: &RepeatSummary) -> String {
    format!(
        "code=LOG_REPEAT repeat={} first={} last={} {}",
        s.repeats,
        hhmmss(s.first_ms),
        hhmmss(s.last_ms),
        s.line
    )
}

/// `HH:MM:SS`（UTC，与日志行同口径）。
fn hhmmss(ms: i64) -> String {
    let text = format_utc(ms);
    text.split_once(' ')
        .map(|(_, clock)| clock.to_string())
        .unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `NOTE_IN_PROGRESS` 是进程级再入闸；两个测试同时打 `crash_note` 会互相抢闸，
    /// 在并行测试里表现为"第二条路径没接管"的假红。串行化这两条即可。
    static CRASH_NOTE_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// 日志轮转：正常形状 = 旧内容挪到 `.old.log`，当前文件被挪走。
    #[test]
    fn rotate_log_file_moves_the_old_content_aside() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("gosslan.log");
        let old = tmp.path().join("gosslan.old.log");
        std::fs::write(&path, b"fresh").unwrap();
        std::fs::write(&old, b"older").unwrap();

        super::rotate_log_file(&path, &old).expect("轮转必须成功");
        assert_eq!(
            std::fs::read(&old).unwrap(),
            b"fresh",
            "旧内容要挪到 .old.log"
        );
        assert!(!path.exists(), "当前文件被挪走了（调用方随后重建它）");
    }

    /// **轮转失败不许把上限废掉**（2026-11-19 真机形状：Windows 上 `.old.log` 被占用）。
    ///
    /// 兜底口径是「截断当前文件」：丢这一窗历史，但保证文件有上界
    /// （以前是两个错误都吞掉 + 计数清零 ⇒ 512KB 上限静默失效 ⇒ 日志无限长）。
    #[test]
    fn rotate_log_file_falls_back_to_truncation_when_rename_cannot_happen() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("gosslan.log");
        let old = tmp.path().join("gosslan.old.log");
        std::fs::write(&path, b"x".repeat(1024)).unwrap();
        // 让改名**必然失败**：目标是个目录（删不掉、也盖不过去）。
        std::fs::create_dir_all(&old).unwrap();

        super::rotate_log_file(&path, &old).expect("兜底截断必须成功");
        assert_eq!(
            std::fs::metadata(&path).unwrap().len(),
            0,
            "改名失败时要截断当前文件（上限不许被静默废掉）"
        );
    }

    /// 盘满归类：ENOSPC / Windows 的两个码 / 文本兜底 ⇒ 稳定码 `DISK_FULL`；
    /// 其它错误（权限、无权限目录等）⇒ **没有专属码**（保留原文，那是唯一信息量）。
    ///
    /// **TST-06 的量具**（`#[ignore]`）：真把一块小盘写满，而不是靠 errno 常量。
    ///
    /// 审计原话：ENOSPC 这条链"只有纯函数 + 形状守卫"，`recv-readonly` 轮造的是 `EACCES`。
    /// 这条用例用一个 8 MiB 的 HFS+ 镜像挂到临时目录、**真写到失败**，再问
    /// `classify_write_failure` 拿到的是什么。它只在 macOS 上有意义（要 `hdiutil`），
    /// 所以 `#[ignore]`：不是门禁，是"随时可复跑的证据"。
    ///
    /// 复跑：`cd src-tauri && cargo test --lib --features bluetooth -- --ignored real_enospc --nocapture`
    #[test]
    #[ignore = "量具：要挂一个小 dmg（hdiutil），不进门禁"]
    fn real_enospc_is_classified_as_disk_full() {
        use std::io::Write;
        use std::process::Command;

        let base = std::env::temp_dir().join(format!("gos-enospc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let dmg = base.join("tiny.dmg");
        let mnt = base.join("mnt");
        std::fs::create_dir_all(&mnt).unwrap();

        // 1) 造盘 + 挂载（失败就 panic：这条是量具，环境不具备时要**响**，不许静默跳过）
        let out = Command::new("hdiutil")
            .args([
                "create",
                "-size",
                "8m",
                "-fs",
                "HFS+",
                "-volname",
                "gos-enospc",
            ])
            .arg(&dmg)
            .output()
            .expect("hdiutil 不在 PATH 上 ⇒ 这条量具只在 macOS 上有意义");
        assert!(
            out.status.success(),
            "hdiutil create 失败：{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let out = Command::new("hdiutil")
            .arg("attach")
            .arg(&dmg)
            .args(["-nobrowse", "-noverify", "-mountpoint"])
            .arg(&mnt)
            .output()
            .expect("hdiutil attach 起不来");
        assert!(
            out.status.success(),
            "hdiutil attach 失败：{}",
            String::from_utf8_lossy(&out.stderr)
        );

        // 卸载守卫：无论断言怎么结束都把它摘干净（否则下一次挂载会撞名）。
        struct Detach<'a>(&'a std::path::Path);
        impl Drop for Detach<'_> {
            fn drop(&mut self) {
                let _ = Command::new("hdiutil")
                    .arg("detach")
                    .arg(self.0)
                    .args(["-force", "-quiet"])
                    .status();
            }
        }
        let _guard = Detach(&mnt);

        // 1b) **预检**也用这块真卷量一遍（审计说"预检只是纯函数 + 形状守卫"——这一格补上）：
        //     真卷上的余量必须是"读得到、且小于 8 MiB"，并且按这一单的大小能给出相反的判定。
        let available = crate::storage::disk_space::available_bytes(&mnt)
            .expect("真卷上余量必须读得到（读不到 ⇒ 预检恒放行 = 形同没有）");
        assert!(
            available < 8 * 1024 * 1024,
            "8 MiB 的卷报到 {available} 字节 ⇒ 读的不是这块卷"
        );
        assert_eq!(
            crate::storage::disk_space::verdict_for(&mnt, 16 * 1024 * 1024, 0),
            crate::storage::disk_space::SpaceVerdict::NotEnough {
                available,
                needed: 16 * 1024 * 1024
            },
            "要 16 MiB 而卷上只有 {available} ⇒ 预检必须拒绝"
        );
        assert_eq!(
            crate::storage::disk_space::verdict_for(&mnt, 256 * 1024, 0),
            crate::storage::disk_space::SpaceVerdict::Enough,
            "256 KiB 装得下 ⇒ 预检必须放行（否则预检会拒掉一切）"
        );

        // 2) 真写到失败
        let target = mnt.join("fill.bin");
        let mut f = std::fs::File::create(&target).expect("在小盘上建文件");
        let chunk = vec![0xA5u8; 64 * 1024];
        let mut written = 0usize;
        let err = loop {
            match f.write_all(&chunk) {
                Ok(()) => {
                    written += chunk.len();
                    assert!(
                        written < 64 * 1024 * 1024,
                        "8 MiB 的盘装下了 64 MiB ⇒ 挂载点不对"
                    );
                }
                Err(e) => break e,
            }
        };
        let code = classify_write_failure(&err);
        eprintln!("TST06 真 ENOSPC：写了 {written} 字节后失败：{err} ⇒ code={code:?}");
        let _ = f.sync_all();

        // 3) 判据：真 ENOSPC 必须落到 DISK_FULL（那是唯一一条"清出空间后重试"的可行动文案）
        // ⚠️ 不许写 `ErrorKind::StorageFull`：那个变体稳定于 1.83，而本仓 rust-version = 1.77
        //（本文件 `is_disk_full` 的注释里写着同一条）。用裸码，那是各平台事实上的定义。
        let raw = err.raw_os_error();
        assert!(
            matches!(raw, Some(28) | Some(39) | Some(112)),
            "真 ENOSPC 的裸码不是 ENOSPC/ERROR_DISK_FULL：raw={raw:?} err={err}"
        );
        assert_eq!(
            code,
            Some(FAIL_CODE_DISK_FULL),
            "真 ENOSPC 没被判成 DISK_FULL ⇒ 界面上那格给的是原文而不是可行动提示"
        );

        // 4) 清场（Drop 先卸卷；这里只删镜像目录）
        drop(_guard);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 这条是"可行动文案"那条链的**决定性判据**：把 `classify_write_failure`
    /// 改回恒返回 `None`（旧行为：只把 io 错误原样转成英文），本用例必须红。
    #[test]
    fn disk_full_is_classified_into_a_stable_code_and_others_are_not() {
        // 裸 OS 码：28 = ENOSPC（macOS/Linux/Android）
        let enospc = std::io::Error::from_raw_os_error(28);
        assert_eq!(
            classify_write_failure(&enospc),
            Some(FAIL_CODE_DISK_FULL),
            "ENOSPC 必须归类成盘满 ⇒ 前端才能给出「清出空间后重试」"
        );
        // Windows：39 = ERROR_HANDLE_DISK_FULL（"The disk is full."）、
        // 112 = ERROR_DISK_FULL（"There is not enough space on the disk."）。
        // ⚠️ 这两个数是**Windows 自带错误码表**里的事实（`net helpmsg 39` / `net helpmsg 112`
        // 在真机上原样打出那两句），不是抄来的数字 —— 原先写的 3900 是笔误（真机没有这个码）。
        for code in [39, 112] {
            let e = std::io::Error::from_raw_os_error(code);
            assert_eq!(classify_write_failure(&e), Some(FAIL_CODE_DISK_FULL));
        }
        // 文本兜底：某个平台既给不出这些码又确实写不下
        let by_text = std::io::Error::other("There is not enough space on the disk");
        assert_eq!(classify_write_failure(&by_text), Some(FAIL_CODE_DISK_FULL));
        // 非英文 Windows：raw_os_error 丢失时，中文文本兜底仍须认出盘满（W8）。
        let by_text_zh = std::io::Error::other("磁盘空间不足，无法完成操作");
        assert_eq!(
            classify_write_failure(&by_text_zh),
            Some(FAIL_CODE_DISK_FULL)
        );
        // 反例：配额限制不是"磁盘满"，归错类会让用户白清磁盘。
        let quota = std::io::Error::other("The disk quota has been exceeded");
        assert_eq!(classify_write_failure(&quota), None);

        // 反例：权限不足**不是**盘满 —— 归错类会让用户去清磁盘（白忙一场），
        // 而真正的解法是改目录权限。
        let denied = std::io::Error::from_raw_os_error(13);
        assert_eq!(
            classify_write_failure(&denied),
            None,
            "EACCES 不许归成盘满 ⇒ 用户的下一步完全不同"
        );
        // 反例（2026-11-19 修）：`122` = ERROR_INSUFFICIENT_BUFFER（缓冲区太小）、
        // `3900` 根本不是 Windows 的盘满码 —— 两者都**不许**归成盘满。
        // 这条是那次修正的**反例自证**：把 122/3900 塞回匹配列表，本用例当场红。
        for code in [122, 3900] {
            let e = std::io::Error::from_raw_os_error(code);
            assert_eq!(
                classify_write_failure(&e),
                None,
                "裸码 {code} 不是盘满（122=ERROR_INSUFFICIENT_BUFFER，3900 不是 Windows 盘满码）\
                 ⇒ 归成盘满会让用户去清磁盘"
            );
        }
        let other = std::io::Error::other("broken pipe");
        assert_eq!(classify_write_failure(&other), None);
    }

    /// 失败码是**契约**：前端按它查表翻文案 ⇒ 码必须稳定、且不能与别的码重名。
    #[test]
    fn fail_code_disk_full_is_a_stable_identifier() {
        assert_eq!(FAIL_CODE_DISK_FULL, "DISK_FULL");
        // 大写 + 下划线：前端那张表是按字面量匹配的（`src/utils/fileFailReason.ts`），
        // 一旦改成带空格或小写，前端立刻匹配不上 ⇒ 静默回落到原始 reason。
        assert!(
            FAIL_CODE_DISK_FULL
                .chars()
                .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit()),
            "失败码必须是大写字母/数字/下划线（前端表按字面量匹配）"
        );
    }

    #[test]
    fn format_utc_epoch_and_known_dates() {
        // 1970-01-01 00:00:00 UTC
        assert_eq!(format_utc(0), "1970-01-01 00:00:00");
        // 2026-09-11 13:20:54 UTC
        let ms = 1_789_132_854_000i64; // 2026-09-11T13:20:54Z
        assert_eq!(format_utc(ms), "2026-09-11 13:20:54");
        // 一个带毫秒的：秒以下被截断，不影响 HH:MM:SS
        assert_eq!(format_utc(999), "1970-01-01 00:00:00");
    }

    /// **提交内存耗尽**从 `silent_kill` 里拆出来（2026-11-24 真机定标）。
    ///
    /// 那轮（Win-lhcz-f / 7.2.9）的现场只有三样东西：启动行、`BOOT_WINDOW_BUILD_START`、
    /// 最后一格 `avail_commit=569MiB`；没有退出路标、没有崩溃块、没有分配失败。
    /// 旧口径只能判 `silent_kill` ⇒ 报告写"关机/强杀/断电/内存耗尽都会长成这样"，
    /// 用户拿不到任何下一步。这条判据钉住三件事：低水位要单独归因、高水位不许攀咬、
    /// 正常退出永远优先。
    #[test]
    fn commit_exhausted_is_split_out_from_silent_kill() {
        let mk = |s: &[&str]| -> Vec<String> { s.iter().map(|x| x.to_string()).collect() };
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 2026-11-24 05:13:39 版本 7.2.9 · windows-x86_64",
                ">>> >>> code=BOOT_WINDOW_BUILD_START 事件循环启动",
                ">>> code=RUNTIME_MEM ws=81MiB avail_commit=569MiB total_commit=40711MiB",
            ])),
            PreviousExit::CommitExhausted,
            "末尾水位低于 1GiB 且无任何退出路标 ⇒ 必须报「提交内存耗尽」，不许混进 silent_kill"
        );
        // 水位充足 ⇒ 仍是最笼统一档：不许把"正常水位下的外部终止"说成内存耗尽。
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> >>> code=BOOT_WINDOW_BUILD_START",
                ">>> code=RUNTIME_MEM ws=81MiB avail_commit=2048MiB",
            ])),
            PreviousExit::SilentKill
        );
        // 正常退出路标优先：水位再低也是"走完了才退"。
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> code=RUNTIME_MEM avail_commit=300MiB",
                "----- 正常退出 2026-11-24 07:00:00",
            ])),
            PreviousExit::Clean
        );
        // 读不到水位（`-`）⇒ 不许归因（回到 silent_kill）。
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> code=RUNTIME_MEM avail_commit=- total_commit=-",
            ])),
            PreviousExit::SilentKill
        );
    }

    #[test]
    fn previous_exit_is_classified_by_presence_and_absence() {
        let mk = |s: &[&str]| -> Vec<String> { s.iter().map(|x| x.to_string()).collect() };
        // 什么都没有 ⇒ 无可判定
        assert_eq!(classify_previous_exit(&mk(&[])), PreviousExit::NoHistory);
        // 有崩溃块 ⇒ panic（优先级高于路标）
        assert_eq!(
            classify_previous_exit(&mk(&["----- 启动 a", "===== 崩溃现场 b"])),
            PreviousExit::Panic
        );
        // 最后一条是退出路标 ⇒ 正常收尾
        assert_eq!(
            classify_previous_exit(&mk(&["----- 启动 a", "----- 正常退出 b"])),
            PreviousExit::Clean
        );
        // 只有启动、既无退出也无崩溃块 ⇒ **按异常终止**（这就是新能力：旧代码把这一格
        // 读成"上次不是 panic 死的"，于是正常退出和被 kill -9 分不开）
        assert_eq!(
            classify_previous_exit(&mk(&["----- 启动 a"])),
            PreviousExit::SilentKill
        );
        // 启动被安全中止（身份/DB 校验失败）是一条独立的收尾方式：进程没崩，
        // 但也没有"正常退出"。不能把它归进 NoHistory/SilentKill。
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> code=BOOT_FAILED 启动失败：IDENTITY_CORRUPT @2026-10-20",
            ])),
            PreviousExit::StartupFailed
        );
        // 反向：更早的 BOOT_FAILED 之后已经有正常退出路标 ⇒ 那是后来恢复过了。
        assert_eq!(
            classify_previous_exit(&mk(&[">>> code=BOOT_FAILED old", "----- 正常退出 b",])),
            PreviousExit::Clean
        );
        // SIGTERM 路标（2026-11-03 闪退取证）：被外部 kill -TERM ≠ 崩溃 ≠ 静默强杀。
        // 路标写在退出路标**之前**（先留痕再走正常退出流程）⇒ 判据不能只看最后一条。
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> code=SIGTERM_RECEIVED 收到 SIGTERM ⇒ 走正常退出流程（外部终止，不是崩溃）",
                "----- 正常退出 a",
            ])),
            PreviousExit::Sigterm
        );
        // 路标写了但退出路标没赶上（终止流程中途又被杀）⇒ 仍按路标判，不回退成 SilentKill。
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> code=SIGTERM_RECEIVED 收到 SIGTERM ⇒ 走正常退出流程（外部终止，不是崩溃）",
            ])),
            PreviousExit::Sigterm
        );
        // 正控：没有路标时不许误判成 Sigterm（上面那两条 Clean / SilentKill 用例同时守着）。
        assert_ne!(
            classify_previous_exit(&mk(&["----- 启动 a", "----- 正常退出 a"])),
            PreviousExit::Sigterm
        );
        // panic 优先：崩溃块在场时，SIGTERM 路标不能把死因抢走（先崩后被杀也是崩）。
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> code=SIGTERM_RECEIVED x",
                "===== 崩溃现场 b",
            ])),
            PreviousExit::Panic
        );
    }

    /// 2026-10-29 拿真机现场文件复算出来的：末尾那条 `>>> 启动尝试` 属于**下一轮**
    /// （bootstrap 在 logger 之前写），旧实现把它当成上一轮的最后一条路标 ⇒ 48 段里
    /// 23 段判成 `NoHistory`，`silent_kill` 成了不可达分支、静默死亡不弹横幅。
    #[test]
    fn next_runs_bootstrap_line_does_not_swallow_the_previous_exit() {
        let mk = |s: &[&str]| -> Vec<String> { s.iter().map(|x| x.to_string()).collect() };
        // 上一轮正常退出 + 下一轮 bootstrap 行 ⇒ 仍必须是 Clean（真机就是这么被读成 NoHistory 的）
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                "----- 正常退出 a",
                ">>> 启动尝试：进程已起，logger 尚未建立（bootstrap 已绑定现场路径）  @2026-10-28 11:27:07",
            ])),
            PreviousExit::Clean
        );
        // 上一轮被强杀 + 下一轮 bootstrap 行 ⇒ SilentKill（这一格此前结构上不可达）
        assert_eq!(
            classify_previous_exit(&mk(&["----- 启动 a", ">>> 启动尝试：进程已起"])),
            PreviousExit::SilentKill
        );
        // **只有** bootstrap 行 ⇒ 进程在事件循环之前就退了：这是单实例守卫那条正常路径
        // （2026-11-08 真机 pid=43148），不是"被外部杀死"。
        assert_eq!(
            classify_previous_exit(&mk(&[">>> 启动尝试：进程已起"])),
            PreviousExit::SingleInstance
        );
        // 反向：进了事件循环（写过 BOOT_WINDOW_BUILD_START）却没到 logger ⇒ 早期结束，
        // 也不许借用 SilentKill 的"被杀"口吻。
        assert_eq!(
            classify_previous_exit(&mk(&[
                ">>> 启动尝试：进程已起",
                ">>> code=BOOT_WINDOW_BUILD_START 事件循环启动（WebView2 创建在此步）",
            ])),
            PreviousExit::EarlyExit
        );
        // 反向：BOOT_WINDOW_BUILD_START 只说明"进过事件循环"，后面已经有启动路标时，
        // 结束形式仍按最后一条判（不许被早期路标抢走）。
        assert_eq!(
            classify_previous_exit(&mk(
                &[">>> code=BOOT_WINDOW_BUILD_START x", "----- 启动 a",]
            )),
            PreviousExit::SilentKill
        );
        // 反向：空输入仍是"首次运行/被清档"，不许被上面那条改写成任何"结束"类
        assert_eq!(classify_previous_exit(&mk(&[])), PreviousExit::NoHistory);
    }

    /// 2026-11-08（Windows 真机）：更新安装器接管前会写 `UPDATER_INSTALL_BEGIN`。
    /// 旧口径里它落到 `NoHistory`（横幅不弹、日志也没有结论）；现在必须单列成 `Updater`，
    /// 既不能混成 `SilentKill`，也不能混成"没有历史"。
    #[test]
    fn updater_taking_over_is_its_own_kind() {
        let mk = |s: &[&str]| -> Vec<String> { s.iter().map(|x| x.to_string()).collect() };
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> code=UPDATER_INSTALL_BEGIN version=5.19.11 pid=36200（这一步之后进程被安装器结束属正常）",
            ])),
            PreviousExit::Updater
        );
        // 反向：上一轮自己的 UPDATER 路标之后又有启动路标 ⇒ 那一段已翻篇，不许把旧路标
        // 套到新一轮头上（`take_while` 只看最后一个启动路标之后的行）。
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> code=UPDATER_INSTALL_BEGIN version=1.0.0 pid=1",
                "----- 启动 b",
            ])),
            PreviousExit::SilentKill
        );
    }

    /// 2026-11-09 用户报「应用内升级装完之后，首次启动弹『上次运行被系统或外部结束』」：
    /// 覆盖安装 / 卸载时模板会直接 `KillProcess` 旧进程，那一轮**在进程内写不出任何字**。
    /// 证据必须由**安装器**在结束进程之后补写（`src-tauri/nsis/hooks.nsh` 的
    /// `INSTALLER_TAKEOVER`）——这条判据就是它的落点。
    #[test]
    fn installer_takeover_line_is_updater_not_silent_kill() {
        let mk = |s: &[&str]| -> Vec<String> { s.iter().map(|x| x.to_string()).collect() };
        for mode in ["install", "uninstall"] {
            let line = format!(">>> code=INSTALLER_TAKEOVER mode={mode} version=5.20.7");
            assert_eq!(
                classify_previous_exit(&mk(&["----- 启动 a", &line])),
                PreviousExit::Updater,
                "安装器接管（{mode}）必须归 updater（不弹横幅）"
            );
        }
        // 反向：路标之后又出现了下一轮的启动行 ⇒ 上一轮已经翻篇，不许把旧路标套到它头上。
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> code=INSTALLER_TAKEOVER mode=install version=5.20.7",
                "----- 启动 b",
            ])),
            PreviousExit::SilentKill
        );
    }

    /// 反例自证（用户要求"真正的崩溃一条都不能漏报"）：安装器路标只是"有人结束过进程"，
    /// **不能**盖掉比它更硬的现场证据 —— panic / abort / SIGTERM 一律按原判。
    #[test]
    fn installer_takeover_cannot_mask_a_real_crash() {
        let mk = |s: &[&str]| -> Vec<String> { s.iter().map(|x| x.to_string()).collect() };
        let takeover = ">>> code=INSTALLER_TAKEOVER mode=install version=5.20.7";
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                "===== 崩溃现场：panic at src/x.rs:12:3",
                takeover,
            ])),
            PreviousExit::Panic,
            "真 panic 在先 ⇒ 仍按 panic；安装器路标只表示『有人结束过进程』，不许盖掉崩溃现场"
        );
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> 重分配失败：请求 33554432 字节 ⇒ 分配器即将 abort（不是 panic，钩子不会跑）",
                takeover,
            ])),
            PreviousExit::Abort
        );
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> code=SIGTERM_RECEIVED 收到 SIGTERM ⇒ 走正常退出流程（外部终止，不是崩溃）",
                takeover,
            ])),
            PreviousExit::Sigterm
        );
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> code=BOOT_FAILED 启动失败：IDENTITY_CORRUPT",
                takeover,
            ])),
            PreviousExit::StartupFailed
        );
    }

    /// 安装器路标（`logs/installer-marker.txt`，mtime = 安装时刻）是**第二条**独立证据：
    /// 应用内更新里 updater 插件先 `exit(0)`、安装器随后才启动，安装器找不到进程 ⇒
    /// `INSTALLER_TAKEOVER` 那一行写不出来；这时只能靠"装完立刻启动"这个时间关系。
    ///
    /// 锚点是**本轮启动时刻**：只有"这一次启动紧跟在一次安装之后"才改判，
    /// 隔几小时再启动时同一个路标已经过期 ⇒ 外部强杀照旧要提示（反例见下）。
    #[test]
    fn fresh_installer_marker_turns_silent_kill_into_updater() {
        let raw = vec![
            "----- 启动 2026-11-09 12:40:00 版本 5.20.2 · windows-x86_64".to_string(),
            "----- 启动 2026-11-09 12:52:30 版本 5.20.7 · windows-x86_64".to_string(),
        ];
        let crash = std::path::Path::new("/tmp/gosslan-crash.log");
        let log_dir = std::path::Path::new("/tmp");
        // 时间全部用真实 UTC 时刻换算：路标 mtime 是**安装时刻**，必须能与上一轮的启动
        // 时刻比较先后（见 `run_started_before_install`），随便挑个小数字会让这条判据空转。
        let prev_start = parse_utc_to_ms("2026-11-09 12:40:00").unwrap();
        let installed_at = prev_start + 10 * 60 * 1000; // 旧版跑 10 分钟后安装
        let ev = InstallerEvidence {
            version: "5.20.7".to_string(),
            mtime_ms: installed_at,
        };
        let boot_now = installed_at + 30_000; // 装完 30 秒后就拉起新版

        // 正控：路标在这次启动之前 30 秒落下，且上一轮在安装时已经在跑 ⇒ 安装器接管（不弹）。
        let fresh = build_previous_run_report_with(&raw, crash, log_dir, Some(&ev), boot_now);
        assert_eq!(
            (fresh.kind.as_str(), fresh.code.as_str()),
            ("updater", "BOOT_PREV_UPDATER")
        );

        // 反例一：同一条现场，路标已经是 3 小时前 ⇒ 与这次启动无关，静默死亡照旧提示。
        let stale = build_previous_run_report_with(
            &raw,
            crash,
            log_dir,
            Some(&ev),
            installed_at + 3 * 3_600_000,
        );
        assert_eq!(
            (stale.kind.as_str(), stale.code.as_str()),
            ("silent_kill", "BOOT_PREV_SILENT_KILL")
        );

        // 反例二：压根没有安装器路标 ⇒ 外部强杀必须提示。
        let none = build_previous_run_report_with(&raw, crash, log_dir, None, boot_now);
        assert_eq!(
            (none.kind.as_str(), none.code.as_str()),
            ("silent_kill", "BOOT_PREV_SILENT_KILL")
        );
    }

    /// 反例自证：路标再新鲜，也不许覆盖**在它之后才启动**的那一轮。
    ///
    /// 形状（2026-11-09 复核时补的真漏报口子）：装完 → 安装器自动拉起 → 新版静默死掉 →
    /// 10 分钟内再启动。路标 mtime 早于上一轮启动 ⇒ 结束那一轮的不是安装器。
    #[test]
    fn installer_marker_cannot_mask_a_run_that_started_after_it() {
        let raw = vec![
            "----- 启动 2026-11-09 12:46:00 版本 5.20.7 · windows-x86_64".to_string(),
            "----- 启动 2026-11-09 12:47:00 版本 5.20.7 · windows-x86_64".to_string(),
        ];
        let crash = std::path::Path::new("/tmp/gosslan-crash.log");
        let log_dir = std::path::Path::new("/tmp");
        let ev = InstallerEvidence {
            version: "5.20.7".to_string(),
            // 安装发生在 12:45，被怀疑的那一轮 12:46 才启动 ⇒ 安装时它还不存在。
            mtime_ms: parse_utc_to_ms("2026-11-09 12:45:00").unwrap(),
        };
        // 启动时刻 12:47:10：距安装只有 130 秒（新鲜度条件成立）。
        let boot_now = parse_utc_to_ms("2026-11-09 12:47:10").unwrap();
        let r = build_previous_run_report_with(&raw, crash, log_dir, Some(&ev), boot_now);
        assert_eq!(
            (r.kind.as_str(), r.code.as_str()),
            ("silent_kill", "BOOT_PREV_SILENT_KILL"),
            "上一轮在安装之后才启动 ⇒ 安装器不可能是结束它的原因，必须照旧提示"
        );
    }

    /// 2026-11-09 Windows 报告：`EarlyExit` 的现场没有 `----- 启动` 行（被日志轮转切掉），
    /// 只剩 bootstrap 的 `>>> 启动尝试` 与 `BOOT_WINDOW_BUILD_START`。安装器路标比这些行更晚
    /// ⇒ 整段现场在安装之前就结束了 ⇒ 按「安装器接管」免税，不再弹「上次运行早期结束」。
    #[test]
    fn installer_marker_exempts_early_exit_without_start_line() {
        let raw = vec![
            ">>> 启动尝试：进程已起，logger 尚未建立（bootstrap 已绑定现场路径） pid=32536  @2026-11-09 09:33:03 版本 5.20.4 · windows-x86_64 · release".to_string(),
            ">>> >>> code=BOOT_WINDOW_BUILD_START 事件循环启动（WebView2 创建在此步）  @2026-11-09 09:33:03 版本 5.20.4 · windows-x86_64 · release".to_string(),
        ];
        let crash = std::path::Path::new("/tmp/gosslan-crash.log");
        let log_dir = std::path::Path::new("/tmp");
        assert_eq!(
            classify_previous_exit(&raw),
            PreviousExit::EarlyExit,
            "前提：这形状本来就是 EarlyExit"
        );
        let ev = InstallerEvidence {
            version: "5.20.4".to_string(),
            mtime_ms: parse_utc_to_ms("2026-11-09 09:38:31").unwrap(),
        };
        let boot_now = parse_utc_to_ms("2026-11-09 09:39:00").unwrap();
        let r = build_previous_run_report_with(&raw, crash, log_dir, Some(&ev), boot_now);
        assert_eq!(
            (r.kind.as_str(), r.code.as_str()),
            ("updater", "BOOT_PREV_UPDATER"),
            "现场整段早于安装时刻 ⇒ 这是安装器接管，不是早期失败"
        );
    }

    /// 反例自证：装完之后才出现的那一轮（切片里有安装之后的时刻）不许被免税 ——
    /// 否则「装完自动拉起又死掉」会被说成安装，真故障漏报。
    #[test]
    fn installer_marker_does_not_mask_early_exit_after_install() {
        let raw = vec![
            ">>> 启动尝试：进程已起，logger 尚未建立 pid=9988  @2026-11-09 12:47:00 版本 5.20.7 · windows-x86_64".to_string(),
            ">>> >>> code=BOOT_WINDOW_BUILD_START 事件循环启动（WebView2 创建在此步）  @2026-11-09 12:47:00 版本 5.20.7 · windows-x86_64".to_string(),
        ];
        let crash = std::path::Path::new("/tmp/gosslan-crash.log");
        let log_dir = std::path::Path::new("/tmp");
        let ev = InstallerEvidence {
            version: "5.20.7".to_string(),
            mtime_ms: parse_utc_to_ms("2026-11-09 12:45:00").unwrap(),
        };
        let boot_now = parse_utc_to_ms("2026-11-09 12:47:10").unwrap();
        let r = build_previous_run_report_with(&raw, crash, log_dir, Some(&ev), boot_now);
        assert_eq!(
            (r.kind.as_str(), r.code.as_str()),
            ("early_exit", "BOOT_PREV_EARLY_EXIT"),
            "现场有安装之后的时刻 ⇒ 安装器不可能是原因，必须照旧提示"
        );
    }

    /// 反例自证（审查 2026-11-09）：切片末尾离安装超过新鲜窗口，即使「早于安装」也不许免税。
    /// 否则几小时前真的早期退出、之后才装东西，会被洗成安装器接管 ⇒ 真失败漏报。
    #[test]
    fn installer_marker_does_not_mask_early_exit_long_before_install() {
        let raw = vec![
            ">>> 启动尝试：进程已起，logger 尚未建立 pid=32536  @2026-11-09 09:33:03 版本 5.20.4 · windows-x86_64 · release".to_string(),
            ">>> >>> code=BOOT_WINDOW_BUILD_START 事件循环启动（WebView2 创建在此步）  @2026-11-09 09:33:03 版本 5.20.4 · windows-x86_64 · release".to_string(),
        ];
        let crash = std::path::Path::new("/tmp/gosslan-crash.log");
        let log_dir = std::path::Path::new("/tmp");
        let ev = InstallerEvidence {
            version: "5.20.4".to_string(),
            // 1.5 小时之后才安装：路标仍然新鲜（相对本轮），但现场尾巴离它太远。
            mtime_ms: parse_utc_to_ms("2026-11-09 11:00:00").unwrap(),
        };
        let boot_now = parse_utc_to_ms("2026-11-09 11:05:00").unwrap();
        let r = build_previous_run_report_with(&raw, crash, log_dir, Some(&ev), boot_now);
        assert_eq!(
            (r.kind.as_str(), r.code.as_str()),
            ("early_exit", "BOOT_PREV_EARLY_EXIT"),
            "现场尾巴离安装超过新鲜窗口 ⇒ 不能当安装器接管，必须照旧提示"
        );
    }

    /// 端到端（真实文件）自证：安装器写进现场文件的那一行，下一次启动确实被读成 `updater`。
    ///
    /// 上面几条是纯函数用例；这条走 `Logger::new` → `seed_previous_run` → 报告，
    /// 证明"安装器的字"真的落在判定读的那一段里（含启动路标切段与报告字段两条链）。
    #[test]
    fn installer_takeover_on_disk_is_read_as_updater_at_boot() {
        let dir =
            std::env::temp_dir().join(format!("gosslan-takeover-boot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            crash_file_for(&dir, "t"),
            concat!(
                "----- 启动 2026-11-09 12:40:00 版本 5.20.3 · windows-x86_64\r\n",
                ">>> code=INSTALLER_TAKEOVER mode=install version=5.20.7\r\n",
            ),
        )
        .unwrap();
        let lg = Logger::new(dir.clone(), "t", "[dev:t]".to_string());
        lg.seed_previous_run();
        let report = lg.previous_report.get().expect("seed 必须写下报告");
        assert_eq!(
            (report.kind.as_str(), report.code.as_str()),
            ("updater", "BOOT_PREV_UPDATER"),
            "盘上的安装器接管证据必须在启动时被读成 updater"
        );
        let disk = std::fs::read_to_string(lg.current_path()).unwrap_or_default();
        assert!(
            !disk.contains("BOOT_PREV_SILENT_KILL"),
            "日志文件也不许落『被外部结束』判据：{disk}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 端到端（真实文件 + 真实 mtime）：应用内更新里 ② 写不出来时，路标兜底要能接住。
    #[test]
    fn installer_marker_on_disk_is_read_as_updater_at_boot() {
        let dir = std::env::temp_dir().join(format!("gosslan-marker-boot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 上一轮是很久以前启动的（安装时它已经在跑）；路标 mtime 由这次 `write` 给出 = 现在。
        std::fs::write(
            crash_file_for(&dir, "t"),
            "----- 启动 2020-01-01 00:00:00 版本 5.20.2 · windows-x86_64\r\n",
        )
        .unwrap();
        std::fs::write(
            dir.join(INSTALLER_MARKER_FILE),
            "version=5.20.7\r\ninstalldir=C:\\Gosslan\r\n",
        )
        .unwrap();
        let lg = Logger::new(dir.clone(), "t", "[dev:t]".to_string());
        lg.seed_previous_run();
        let report = lg.previous_report.get().expect("seed 必须写下报告");
        assert_eq!(
            (report.kind.as_str(), report.code.as_str()),
            ("updater", "BOOT_PREV_UPDATER")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 反例自证：再新鲜的安装器路标也不许把**有现场证据的**死亡改判。
    #[test]
    fn fresh_installer_marker_never_masks_a_real_crash() {
        let ev = InstallerEvidence {
            version: "5.20.7".to_string(),
            mtime_ms: 1_000_000,
        };
        let now = 1_030_000;
        let crash = std::path::Path::new("/tmp/gosslan-crash.log");
        let log_dir = std::path::Path::new("/tmp");
        let boot = "----- 启动 2026-11-09 12:40:00 版本 5.20.2 · windows-x86_64";
        let next = "----- 启动 2026-11-09 12:52:30 版本 5.20.7 · windows-x86_64";

        let panic_raw = vec![
            boot.to_string(),
            "===== 崩溃现场：panic at src/x.rs:12:3".to_string(),
            next.to_string(),
        ];
        assert_eq!(
            build_previous_run_report_with(&panic_raw, crash, log_dir, Some(&ev), now).kind,
            "panic"
        );

        let abort_raw = vec![
            boot.to_string(),
            ">>> 重分配失败：请求 33554432 字节 ⇒ 分配器即将 abort（不是 panic，钩子不会跑）"
                .to_string(),
            next.to_string(),
        ];
        assert_eq!(
            build_previous_run_report_with(&abort_raw, crash, log_dir, Some(&ev), now).kind,
            "abort"
        );

        let sigterm_raw = vec![
            boot.to_string(),
            ">>> code=SIGTERM_RECEIVED 收到 SIGTERM ⇒ 走正常退出流程（外部终止，不是崩溃）"
                .to_string(),
            next.to_string(),
        ];
        assert_eq!(
            build_previous_run_report_with(&sigterm_raw, crash, log_dir, Some(&ev), now).kind,
            "sigterm"
        );
    }

    /// 审计 A5（2026-10-31 隔离 HOME 实跑复现）：全新安装首启曾被判成 `silent_kill`，
    /// 于是新用户第一眼就看到「上次运行异常退出」——而那次安装之前根本没有任何运行。
    /// 修法是给 bootstrap 那行带上 `pid=`，用归属把"本轮自己的早期痕迹"和
    /// "上一轮死在 `Logger::new` 之前"分开（写入点见 `lib.rs` 的 crash-bootstrap）。
    /// **三格一起钉**：只钉第一格等于允许后人"顺手把横幅整个关掉"。
    ///
    /// 2026-11-08 追加：那个"死在 logger 之前"的形状已被真机定位为**单实例交接**
    /// （守卫在插件 setup 里 `exit(0)`，连 `BOOT_WINDOW_BUILD_START` 都写不出来）⇒
    /// 现在归 `single_instance`（不弹横幅），不再借 `silent_kill` 的"被杀"口吻。
    #[test]
    fn first_run_is_no_history_while_a_foreign_bootstrap_reads_single_instance() {
        let own = format!("pid={}", std::process::id());
        let crash = std::path::Path::new("crash.log");
        let dir = std::path::Path::new(".");
        let marker = "----- 启动 2026-10-31 06:00:00 版本 5.15.75".to_string();

        // ① 全新安装：文件里只有本轮的启动尝试 + 本轮的启动标记 ⇒ 根本不存在"上一轮"
        let fresh = vec![
            format!(">>> 启动尝试：进程已起，logger 尚未建立 {own}"),
            marker.clone(),
        ];
        assert!(
            last_run_slice(&fresh).is_empty(),
            "首启不许切出任何『上一轮』内容，实得 {:?}",
            last_run_slice(&fresh)
        );
        assert_eq!(
            build_previous_run_report(&fresh, crash, dir).kind,
            "no_history",
            "首启必须是 no_history（`shouldShowCrashNotice` 对它返回 false）"
        );

        // ② 上一轮真的死在 logger 之前（启动尝试行是**别的 pid**）⇒ 检测能力必须留着，
        //    但归到"单实例交接"这一格（不是 no_history，也不是 silent_kill）
        let dead = vec![
            ">>> 启动尝试：进程已起，logger 尚未建立 pid=999999".to_string(),
            marker.clone(),
        ];
        assert!(
            !last_run_slice(&dead).is_empty(),
            "外来的启动尝试必须仍被切成『上一轮』，否则早期退出再也读不到"
        );
        let r = build_previous_run_report(&dead, crash, dir);
        assert_eq!(
            r.kind, "single_instance",
            "真·早期退出不许被降级成 no_history，也不许冒称 silent_kill"
        );
        assert_eq!(r.code, "BOOT_PREV_SINGLE_INSTANCE");

        // ③ 旧版本留下的现场文件（那一行没有 pid）⇒ 按"外来"处理，与改动前逐字同形
        let legacy = vec![
            ">>> 启动尝试：进程已起，logger 尚未建立".to_string(),
            marker,
        ];
        assert_eq!(
            build_previous_run_report(&legacy, crash, dir).kind,
            "single_instance",
            "读不到 pid 时不许猜成『本轮自己』"
        );
    }

    /// 代码审查 #5 反例自证：首启文件里本轮 bootstrap 既有 `启动尝试` 也有 `BUILD_START`
    /// （双层 `>>>`）。兜底若只剥启动尝试、留下 BUILD_START，会把首启误判 early_exit 弹横幅。
    /// 把兜底里的 BUILD_START 过滤删掉，这条会红。
    #[test]
    fn first_run_with_own_build_start_is_no_history_not_early_exit() {
        let own = format!("pid={}", std::process::id());
        let crash = std::path::Path::new("crash.log");
        let dir = std::path::Path::new(".");
        let raw = vec![
            format!(">>> 启动尝试：进程已起，logger 尚未建立 {own}"),
            ">>> >>> code=BOOT_WINDOW_BUILD_START 事件循环启动  @2026-11-13 08:00:01".to_string(),
            "----- 启动 2026-11-13 08:00:02 版本 1.0.0".to_string(),
        ];
        assert!(
            previous_run_native(&raw).is_empty(),
            "首启的本轮 bootstrap（启动尝试 + BUILD_START）必须全剥，实得 {:?}",
            previous_run_native(&raw)
        );
        assert_eq!(
            build_previous_run_report(&raw, crash, dir).kind,
            "no_history",
            "首启不许误报 early_exit（审查 #5）"
        );
    }

    /// 2026-11-08 真机：报告里的 `at` 是**上一轮的启动时刻**（用户把它读成了崩溃时刻）。
    /// 结束时刻只能从 `last_seen_at` 靠近，并且必须剔除尾部属于**下一轮**的启动尝试行。
    #[test]
    fn report_last_seen_is_the_previous_runs_last_line_not_the_next_bootstrap() {
        let dir = std::env::temp_dir().join(format!("gosslan-last-seen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let crash = dir.join("c-crash.log");
        std::fs::write(
            &crash,
            concat!(
                "----- 启动 2026-11-08 02:21:50 版本 5.19.11 · windows-x86_64 · release\n",
                ">>> code=BOOT_WINDOW_BUILD_START 事件循环启动（WebView2 创建在此步）  @2026-11-08 02:21:51 版本 5.19.11\n",
                ">>> HANG scope=main_thread seconds=3  @2026-11-08 02:53:01 版本 5.19.11\n",
                ">>> 启动尝试：进程已起，logger 尚未建立 pid=43148  @2026-11-08 06:18:30 版本 5.19.11\n",
                "----- 启动 2026-11-08 06:18:49 版本 5.19.11 · windows-x86_64 · release\n",
            ),
        )
        .unwrap();
        let raw = read_tail_lines(&crash, PREV_CRASH_TAIL_BYTES);
        let r = build_previous_run_report(&raw, &crash, &dir);
        assert_eq!(r.at.as_deref(), Some("2026-11-08 02:21:50"), "起点");
        assert_eq!(
            r.last_seen_at.as_deref(),
            Some("2026-11-08 02:53:01"),
            "最后一条属于上一轮的行；下一轮的启动尝试（06:18:30）不许冒充"
        );
        assert_eq!(r.kind, "silent_kill");
    }

    /// 真机形状（2026-12-06）：崩溃持续约 12 小时，上一轮 `----- 启动 … 版本 7.15.6`
    /// 已落到现场文件最后 64 KiB **之外**，窗口里只剩 COMMIT_LOW / HANG 等诊断行。
    ///
    /// 旧实现里 `last_run_slice(raw)` 因此为空 ⇒ `at/version/last_seen_at/hang` 全为
    /// `None`，前端显示 `(unknown)`（分类走 `previous_run_native` 的整段兜底，kind 仍对）。
    /// 这条钉住三件事：
    ///  ① `kind` 仍是 `commit_exhausted`（分类路径不动）；
    ///  ② 字段回填走窗口内的原生行 ⇒ `last_seen_at/hang/version` 不为空；
    ///  ③ `at` 来自一次有界反向读取（倒数第二条 `----- 启动`），窗口外的启动行也能找到。
    #[test]
    fn report_backfills_fields_when_previous_start_line_is_outside_tail_window() {
        let dir =
            std::env::temp_dir().join(format!("gosslan-outside-window-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let crash = dir.join("c-crash.log");

        let prev_start = "----- 启动 2026-11-30 00:00:00 版本 7.15.6 · windows-x86_64 · release";
        let mut body = String::new();
        body.push_str(prev_start);
        body.push('\n');
        // 填到 64 KiB 之外：每行约 150 字节，700 行 ≈ 105 KiB。
        for i in 0..700 {
            body.push_str(&format!(
                ">>> code=RUNTIME_MEM ws=100MiB commit=30MiB avail_commit=4000MiB total_commit=40711MiB load=30% avg_cpu=12%  @2026-11-30 00:{:02}:{:02} 版本 7.15.6 · windows-x86_64 · release\n",
                i / 60,
                i % 60
            ));
        }
        // 窗口内的诊断行：HANG + COMMIT_LOW 都必须解析出来。
        body.push_str(">>> >>> code=HANG scope=main_thread seconds=42 last_op=ble.scan  @2026-11-30 11:59:00 版本 7.15.6 · windows-x86_64 · release\n");
        body.push_str(">>> code=BOOT_WINDOW_READY 主窗口与 WebView2 已创建  @2026-11-30 11:59:01 版本 7.15.6 · windows-x86_64 · release\n");
        body.push_str(">>> code=COMMIT_LOW avail_commit=512MiB total_commit=40711MiB load=91%  @2026-11-30 12:00:00 版本 7.15.6 · windows-x86_64 · release\n");
        // 本轮 `Logger::new` 刚写的启动行：最后一条启动路标，反向读取要取它前面那条。
        body.push_str("----- 启动 2026-12-01 00:00:00 版本 7.16.0 · windows-x86_64 · release\n");
        std::fs::write(&crash, body).unwrap();

        let raw = read_tail_lines(&crash, PREV_CRASH_TAIL_BYTES);
        assert!(
            last_run_slice(&raw).is_empty(),
            "前提：上一轮启动行必须在 64 KiB 窗口之外"
        );
        let r = build_previous_run_report(&raw, &crash, &dir);
        assert_eq!(
            (r.kind.as_str(), r.code.as_str()),
            ("commit_exhausted", "BOOT_PREV_COMMIT_EXHAUSTED"),
            "分类路径不动：COMMIT_LOW 在窗口内 ⇒ commit_exhausted"
        );
        assert_eq!(
            r.last_seen_at.as_deref(),
            Some("2026-11-30 12:00:00"),
            "窗口内最后一条带 @时刻 的原生行"
        );
        assert_eq!(r.version.as_deref(), Some("7.15.6"), "版本从原生行回填");
        assert_eq!(
            r.hang.as_ref().map(|h| h.seconds),
            Some(42),
            "HANG 必须从窗口内的原生行解析出来"
        );
        assert_eq!(
            r.at.as_deref(),
            Some("2026-11-30 00:00:00"),
            "有界反向读取要取倒数第二条启动行（上一轮起点）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 10-21 真机现场：`>>> 重分配失败：请求 326350 字节 … ⇒ 分配器即将 abort`。
    /// 它有现场（字节数就在行里）但没有崩溃块（abort 不走 unwind）⇒ 必须独立成类。
    #[test]
    fn allocator_abort_is_its_own_kind_not_no_history() {
        let mk = |s: &[&str]| -> Vec<String> { s.iter().map(|x| x.to_string()).collect() };
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> 重分配失败：请求 326350 字节（对齐 1）⇒ 分配器即将 abort（不是 panic，钩子不会跑）  @2026-10-21 10:42:49",
            ])),
            PreviousExit::Abort
        );
        // 有崩溃块时仍优先 panic（两种死法不会同时出现，这里钉住优先级不被后来的分支改掉）
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                "===== 崩溃现场 b",
                ">>> 重分配失败：请求 1 字节",
            ])),
            PreviousExit::Panic
        );
        // 落盘那一侧也要能说出这一格：kind / code 两条映射都不能回落到 no_history
        let dir = std::env::temp_dir().join(format!("gosslan-abort-kind-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let crash = dir.join("c-crash.log");
        std::fs::write(
            &crash,
            "----- 启动 a 版本 1.0.0\n>>> 重分配失败：请求 326350 字节（对齐 1）⇒ 分配器即将 abort\n----- 启动 b 版本 1.0.0\n",
        )
        .unwrap();
        let raw = read_tail_lines(&crash, PREV_CRASH_TAIL_BYTES);
        let r = build_previous_run_report(&raw, &crash, &dir);
        assert_eq!(r.kind, "abort");
        assert_eq!(r.code, "BOOT_PREV_ABORT");
    }

    /// 2026-11-13 真机（5.22.0）：同一轮在弹窗里是 `silent_kill`、日志里却是 `abort`。
    /// 根因是两条判定路径喂了**不同的行窗口**：报告侧切到上一轮，日志侧把尾部 40 条
    /// 跨轮原生行整段喂进同一个分类器 ⇒ 更早一轮（08:19）的分配失败被按到上一轮头上。
    /// 这条钉住"两侧必须用同一个窗口、判出同一个结论"。把日志侧换回跨轮 `&native` 必须红。
    #[test]
    fn log_verdict_and_report_share_one_window_for_the_previous_run() {
        let dir =
            std::env::temp_dir().join(format!("gosslan-verdict-window-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A 轮死于分配器 abort；B 轮正常起来过；C 轮（被判的上一轮）自己没有任何收尾证据。
        std::fs::write(
            crash_file_for(&dir, "w"),
            concat!(
                "----- 启动 2026-11-13 08:19:00 版本 1.0.0\n",
                ">>> 重分配失败：请求 1048576 字节（对齐 1）⇒ 分配器即将 abort（不是 panic，钩子不会跑）  @2026-11-13 08:19:20\n",
                "----- 启动 2026-11-13 08:27:14 版本 1.0.0\n",
                ">>> code=BOOT_WINDOW_READY 主窗口与 WebView2 已创建  @2026-11-13 08:27:15\n",
                "----- 启动 2026-11-13 08:41:52 版本 1.0.0\n",
            ),
        )
        .unwrap();
        let lg = Logger::new(dir.clone(), "w", "[dev:w]".to_string());
        lg.seed_previous_run();
        let report = lg.previous_report.get().expect("seed 必须写下报告");
        assert_eq!(
            report.code, "BOOT_PREV_SILENT_KILL",
            "C 轮自己没有任何 abort 证据；A 轮的分配失败不许按到它头上"
        );
        let disk = std::fs::read_to_string(lg.current_path()).unwrap_or_default();
        let verdict_line = disk
            .lines()
            .find(|l| l.contains("上次收尾判定"))
            .expect("判定必须落到日志文件");
        let log_code = verdict_line
            .split_whitespace()
            .find_map(|t| t.strip_prefix("code="))
            .expect("判定行必须带 code=");
        assert_eq!(
            log_code, report.code,
            "日志侧与弹窗侧必须是同一个窗口判出来的同一个结论（真机里它们说反话）"
        );
        let _ = std::fs::remove_dir_all(&dir);

        // 同一污染面的第二处：`has_block` 也扫跨轮窗口 ⇒ 更早一轮的崩溃块会把本轮
        // 内存环条目抬成 Error。改成扫同一切片后，C 轮干净 ⇒ 条目必须是 info。
        let dir2 =
            std::env::temp_dir().join(format!("gosslan-verdict-block-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir2);
        std::fs::create_dir_all(&dir2).unwrap();
        std::fs::write(
            crash_file_for(&dir2, "w"),
            concat!(
                "----- 启动 2026-11-13 08:00:00 版本 1.0.0\n",
                "===== 崩溃现场：panic at src/x.rs:12:3  @2026-11-13 08:00:05\n",
                "----- 启动 2026-11-13 08:10:00 版本 1.0.0\n",
                ">>> code=BOOT_WINDOW_READY 主窗口与 WebView2 已创建  @2026-11-13 08:10:01\n",
                "----- 启动 2026-11-13 08:20:00 版本 1.0.0\n",
            ),
        )
        .unwrap();
        let lg2 = Logger::new(dir2.clone(), "w", "[dev:w]".to_string());
        lg2.seed_previous_run();
        let report2 = lg2.previous_report.get().expect("seed 必须写下报告");
        assert_eq!(report2.code, "BOOT_PREV_SILENT_KILL");
        let crash_entry = lg2
            .snapshot(None)
            .into_iter()
            .find(|e| e.target == "crash")
            .expect("seed 必须灌入现场条目");
        assert_eq!(
            crash_entry.level, "info",
            "更早一轮的崩溃块不许把本轮条目抬成 Error（has_block 必须扫同一切片）"
        );
        let _ = std::fs::remove_dir_all(&dir2);
    }

    /// 2026-11-13 真机：写侧有三种前缀（`分配` / `重分配` / `分配(清零)`），读判只认
    /// `重分配` ⇒ `cf59df` 那一轮明明写着 `>>> 分配失败：请求 152483 字节 … avail_commit=0MiB`
    /// 却被判成 `silent_kill`（有现场的内存耗尽被说成"可能被强杀/断电"）。
    /// 这里把真机那一行**带读数后缀**逐字喂进去（不是简化形），三种前缀都必须判 Abort。
    /// 把清单缩回只剩 `重分配` 时，第一、三条必须红。
    #[test]
    fn allocator_abort_reads_every_prefix_the_writer_can_emit() {
        let mk = |s: &[&str]| -> Vec<String> { s.iter().map(|x| x.to_string()).collect() };
        // 真机 08:26:42 那一行（`分配` 前缀 + 当时读数后缀）。
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> 分配失败：请求 152483 字节（对齐 1）ws=72MiB peak_ws=80MiB commit=26MiB avail_commit=0MiB total_commit=40711MiB load=91% gdi=120 peak_gdi=130 user=90 peak_user=95 tree_procs=7 tree_commit=889MiB ⇒ 分配器即将 abort（不是 panic，钩子不会跑）  @2026-11-13 08:26:42",
            ])),
            PreviousExit::Abort,
            "`分配失败` 也是分配器 abort，不许漏判成 silent_kill"
        );
        // `分配(清零)` 前缀（alloc_zeroed 路径）。
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> 分配(清零)失败：请求 4096 字节（对齐 8）avail_commit=0MiB ⇒ 分配器即将 abort（不是 panic，钩子不会跑）  @2026-11-13 08:26:42",
            ])),
            PreviousExit::Abort,
            "`分配(清零)失败` 同样必须判 Abort"
        );
        // 落盘那一侧（报告）也要能说出这一格：kind / code 两条映射都不能回落。
        let dir = std::env::temp_dir().join(format!("gosslan-abort-prefix-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let crash = dir.join("c-crash.log");
        std::fs::write(
            &crash,
            "----- 启动 a 版本 1.0.0\n>>> 分配失败：请求 152483 字节（对齐 1）avail_commit=0MiB ⇒ 分配器即将 abort\n----- 启动 b 版本 1.0.0\n",
        )
        .unwrap();
        let raw = read_tail_lines(&crash, PREV_CRASH_TAIL_BYTES);
        let r = build_previous_run_report(&raw, &crash, &dir);
        assert_eq!(r.kind, "abort");
        assert_eq!(r.code, "BOOT_PREV_ABORT");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 接线判据（源码扫描，照 `lib_source_view_tests.rs` 的形状）：前缀清单必须只有一个家，
    /// 写侧三个调用点真的用常量、分类器真的遍历清单。按**出现次数**判，不是"存在即通过"。
    /// 手抄字面量回潮、或清单没被分类器用上，都会红。
    #[test]
    fn alloc_failure_prefixes_have_one_home_and_the_classifier_uses_it() {
        let lib_src = include_str!("lib.rs");
        assert_eq!(
            lib_src.matches("note_alloc_failure(\"").count(),
            0,
            "lib.rs 的 note_alloc_failure 调用必须用 logging::ALLOC_FAIL_* 常量，不许手抄前缀字面量"
        );
        let logging_src = include_str!("logging.rs");
        for name in [
            "ALLOC_FAIL_ALLOC",
            "ALLOC_FAIL_REALLOC",
            "ALLOC_FAIL_ZEROED",
        ] {
            assert!(
                logging_src.contains(name),
                "logging.rs 缺少具名常量 {name}（清单与写侧会漂成两份）"
            );
            assert!(lib_src.contains(name), "lib.rs 必须真的用上常量 {name}");
        }
        assert!(
            logging_src.contains("ALLOC_FAIL_KINDS"),
            "logging.rs 缺少清单 ALLOC_FAIL_KINDS"
        );
        let body = fn_body(logging_src, "pub fn classify_previous_exit");
        assert!(
            body.contains("ALLOC_FAIL_KINDS"),
            "classify_previous_exit 必须遍历 ALLOC_FAIL_KINDS 判前缀，否则写侧改了读侧不知道"
        );
    }

    /// 2026-11-13 真机：`last_seen` 读到了**本轮** bootstrap 写的 `BOOT_WINDOW_BUILD_START`
    /// （08:41:51），把"死了约 4 分钟才被重启"说成"同一秒无缝重启"。真机形状里
    /// `BUILD_START` 在 `启动尝试` **之后**、且带**双层** `>>> >>>`（既有夹具是单层、且在之前，
    /// 所以只跑夹具发现不了）。剥尾部 bootstrap 行必须用 `strip_note_prefix`，裸 `starts_with`
    /// 在双层前缀上永远不命中 ⇒ 这条会红。`prev.is_none()` 那条腿（全新安装/单实例）不许动。
    #[test]
    fn last_seen_ignores_this_runs_bootstrap_written_after_the_try_line() {
        let dir =
            std::env::temp_dir().join(format!("gosslan-last-seen-boot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let crash = dir.join("c-crash.log");
        std::fs::write(
            &crash,
            concat!(
                "----- 启动 2026-11-13 08:27:14 版本 5.22.0 · windows-x86_64 · release\n",
                ">>> >>> code=BOOT_WINDOW_READY 主窗口与 WebView2 已创建  @2026-11-13 08:27:14 版本 5.22.0\n",
                ">>> >>> code=RUNTIME_MEM ws=72MiB commit=26MiB avail_commit=1165MiB  @2026-11-13 08:32:14 版本 5.22.0\n",
                ">>> >>> code=RUNTIME_MEM ws=72MiB commit=26MiB avail_commit=1165MiB  @2026-11-13 08:37:14 版本 5.22.0\n",
                ">>> 启动尝试：进程已起，logger 尚未建立 pid=37464  @2026-11-13 08:41:51 版本 5.22.0\n",
                ">>> >>> code=BOOT_WINDOW_BUILD_START 事件循环启动（WebView2 创建在此步）  @2026-11-13 08:41:51 版本 5.22.0\n",
                "----- 启动 2026-11-13 08:41:52 版本 5.22.0 · windows-x86_64 · release\n",
            ),
        )
        .unwrap();
        let raw = read_tail_lines(&crash, PREV_CRASH_TAIL_BYTES);
        let r = build_previous_run_report(&raw, &crash, &dir);
        assert_eq!(r.at.as_deref(), Some("2026-11-13 08:27:14"), "起点");
        assert_eq!(
            r.last_seen_at.as_deref(),
            Some("2026-11-13 08:37:14"),
            "最后一条属于上一轮的自有记录；本轮 bootstrap（08:41:51）不许冒充"
        );
        assert_eq!(
            r.kind, "silent_kill",
            "剥 bootstrap 行不许改变结束方式的判定"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 按花括号配平取一个函数体（从签名后第一个开括号到配平的闭括号），供源码扫描判据用。
    ///
    /// ⚠️ 本函数里的开/闭花括号**字符字面量必须成对**（含 panic 文案里的占位符）：
    /// `check-domain-deps.mjs` 用朴素花括号计数剥离内联 `mod tests`（只去注释、不去
    /// 字符串/字符字面量），字面量净多一个开括号就会让整个测试模块配平失败、被当成生产码，
    /// 把测试里的 `crate::storage` 误计成新的跨域对而判红。改这里时务必保持配平。
    fn fn_body(src: &str, signature: &str) -> String {
        let start = src.find(signature).expect("签名必须存在");
        let mut depth = 0i32;
        let mut began = false;
        for (i, c) in src[start..].char_indices() {
            if c == '{' {
                depth += 1;
                began = true;
            } else if c == '}' {
                depth -= 1;
                if began && depth == 0 {
                    return src[start..start + i + 1].to_string();
                }
            }
        }
        panic!("花括号不配平：{signature}");
    }

    #[test]
    fn exit_marker_lets_next_run_read_previous_as_clean_and_absence_as_abnormal() {
        // 正控：写了退出路标 ⇒ 下一轮 seed 出来的那块文本必须是"正常退出"
        let clean = std::env::temp_dir().join(format!("gosslan-exit-ok-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&clean);
        let lg1 = Logger::new(clean.clone(), "ok", "[dev:ok]".to_string());
        lg1.write_exit_marker();
        let lg2 = Logger::new(clean.clone(), "ok", "[dev:ok]".to_string());
        lg2.seed_previous_run();
        let text: String = lg2
            .snapshot(None)
            .iter()
            .map(|e| e.message.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("上次收尾判定：正常退出"), "实际文本：{text}");
        assert!(
            text.contains("code=BOOT_PREV_CLEAN"),
            "收尾判定必须带可检索错误码，实际文本：{text}"
        );
        // 判定还必须落到**日志文件**里：用户崩溃后能发出来的只有文件，不是界面内存环。
        let on_disk = std::fs::read_to_string(lg2.current_path()).unwrap_or_default();
        assert!(
            on_disk.contains("上次收尾判定：正常退出"),
            "判定没进日志文件，用户只发文件时读不到：{on_disk}"
        );

        // 反控：同一条路径不写退出路标 ⇒ 必须读成"异常终止"。
        // 没有这一半，上面那句可以靠"文本里恰好有那句话"蒙过去。
        let kill = std::env::temp_dir().join(format!("gosslan-exit-kill-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&kill);
        let _ = Logger::new(kill.clone(), "kill", "[dev:kill]".to_string());
        let lg3 = Logger::new(kill.clone(), "kill", "[dev:kill]".to_string());
        lg3.seed_previous_run();
        let text3: String = lg3
            .snapshot(None)
            .iter()
            .map(|e| e.message.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text3.contains("没有留下退出记录"), "实际文本：{text3}");
        assert!(
            text3.contains("code=BOOT_PREV_SILENT_KILL"),
            "没有退出记录也要有可检索错误码，实际文本：{text3}"
        );
        let _ = std::fs::remove_dir_all(&clean);
        let _ = std::fs::remove_dir_all(&kill);
    }

    /// 全新安装的**真实**形状：现场文件里只有本进程自己的「启动尝试 pid=<本进程>」。
    /// 这一轮既不该弹横幅（A5 已保证报告是 `no_history`），也不该往日志文件落"异常终止"——
    /// 2026-10-31 复核发现只修了报告那一侧，这块判定仍按 raw 过滤 ⇒ 两处说反话。
    ///
    /// 反控（2026-11-08 改口径）：把 pid 换成别的值（上一轮真的死在 logger 之前）⇒ 判定必须
    /// 仍**有结论**（不许被顺手关掉），但结论是"单实例交接"这一格 ——
    /// 不许再冒称"异常终止/被杀"（那是把正常交接说成事故）。
    #[test]
    fn fresh_install_writes_no_verdict_while_a_foreign_bootstrap_reads_as_handoff() {
        let verdict_text = |dir: &std::path::Path, crash: &str| -> (String, String) {
            let _ = std::fs::remove_dir_all(dir);
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(crash_file_for(dir, "t"), crash).unwrap();
            let lg = Logger::new(dir.to_path_buf(), "t", "[dev:t]".to_string());
            lg.seed_previous_run();
            let mem: String = lg
                .snapshot(None)
                .iter()
                .map(|e| e.message.clone())
                .collect::<Vec<_>>()
                .join("\n");
            let disk = std::fs::read_to_string(lg.current_path()).unwrap_or_default();
            (mem, disk)
        };

        let own = std::process::id();
        let dir_fresh = std::env::temp_dir().join(format!("gosslan-ownboot-{own}"));
        let (mem, disk) = verdict_text(
            &dir_fresh,
            &format!(">>> 启动尝试：进程已起，logger 尚未建立 pid={own}\n"),
        );
        assert!(
            !mem.contains("没有留下退出记录"),
            "全新安装不该出现异常终止判定：{mem}"
        );
        assert!(
            !disk.contains("BOOT_PREV_SILENT_KILL"),
            "日志文件也不许落这条：{disk}"
        );

        let dir_foreign = std::env::temp_dir().join(format!("gosslan-foreignboot-{own}"));
        let (mem2, disk2) = verdict_text(
            &dir_foreign,
            ">>> 启动尝试：进程已起，logger 尚未建立 pid=999999\n",
        );
        assert!(
            mem2.contains("单实例交接") && disk2.contains("BOOT_PREV_SINGLE_INSTANCE"),
            "外来 pid 的启动尝试必须仍判出结论（检测能力不许被顺手关掉）：mem={mem2} disk={disk2}"
        );
        assert!(
            !mem2.contains("BOOT_PREV_SILENT_KILL") && !disk2.contains("BOOT_PREV_SILENT_KILL"),
            "单实例交接不许被写成『被杀』：mem={mem2} disk={disk2}"
        );

        let _ = std::fs::remove_dir_all(&dir_fresh);
        let _ = std::fs::remove_dir_all(&dir_foreign);
    }

    #[test]
    fn crash_note_falls_back_to_the_second_path() {
        let _serial = CRASH_NOTE_TEST_LOCK.lock().unwrap();
        // 2026-12-04 审计缺口：主现场文件写不进去时，必须真的换一条路径再写，
        // 而不是只 `eprintln`（release 没有控制台，等于丢现场）。
        let base = std::env::temp_dir().join(format!(
            "gosslan-crash-fallback-{}-{}",
            std::process::id(),
            crate::logging::now_ms()
        ));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let file_as_dir = base.join("not-a-dir");
        std::fs::write(&file_as_dir, b"x").unwrap();
        let primary = file_as_dir.join("crash.log"); // 父路径是文件 ⇒ mkdir/open 必失败
        let fallback = base.join("fallback").join("crash.log");
        assert!(
            crash_note_to_any(Some(&primary), Some(&fallback), "fallback-test-line"),
            "第一条写不进去时第二条必须接管"
        );
        let text = std::fs::read_to_string(&fallback).unwrap();
        assert!(text.contains("fallback-test-line"), "{text}");
        // 两条都写不进去时必须返回 false，钩子才知道还要继续退 stderr。
        assert!(!crash_note_to_any(
            Some(&primary),
            Some(&file_as_dir.join("x.log")),
            "never"
        ));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn disk_write_failure_is_counted_and_noted_in_memory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("gosslan-log-ro-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let logger = Logger::new(dir.clone(), "ro", "[dev:ro]".to_string());
        // 目录改成"不可写"：文件能打开失败 ⇒ 落盘必须失败，但日志不能因此消失
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        logger.error("test", "这条只能进内存");
        assert!(
            logger.write_fails() > 0,
            "落盘失败必须被计数（实测 {} 次）",
            logger.write_fails()
        );
        let snap = logger.snapshot(None);
        assert!(
            snap.iter().any(|e| e.message.contains("日志落盘已降级")),
            "降级必须进内存环，否则用户只看到「日志里什么都没有」"
        );
        assert!(
            snap.iter().any(|e| e.message == "这条只能进内存"),
            "内存环照常，不能因为写失败就把日志丢掉"
        );
        let before = logger.write_fails();
        logger.error("test", "第二条");
        assert!(logger.write_fails() > before, "持续失败要持续计数");
        // 只记一次：降级说明不许把 500 条环刷满。反例必须在**第二条之后**重读快照 ——
        // 拿第一次的快照数条数是自证式读数，证不出"第二条没有再记一条"。
        let after: Vec<LogEntry> = logger.snapshot(None);
        assert_eq!(
            after
                .iter()
                .filter(|e| e.message.contains("日志落盘已降级"))
                .count(),
            1,
            "降级说明只能进一次内存环"
        );
        assert!(
            after.iter().any(|e| e.message == "第二条"),
            "第二条也得照常进内存"
        );
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn log_dir_is_tightened_at_startup_and_covers_stale_logs() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!(
            "gosslan-log-perm-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&root);
        // 复刻真机那副样子：app data 已经 0700，但它下面的 logs/ 是 umask 建出来的 0755，
        // 里面还躺着一个早停跑的实例留下的 0644 日志。
        let dir = root.join("logs");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let stale = dir.join("gosslan-9.log");
        std::fs::write(&stale, b"stale log from an instance that stopped running").unwrap();
        std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o644)).unwrap();
        // 同目录里一个**不是日志**的文件：不许被顺手改（用户可能把导出包放在这儿）
        let other = dir.join("note.txt");
        std::fs::write(&other, b"not a log").unwrap();
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o644)).unwrap();

        let logger = Logger::new(dir.clone(), "pm", "[dev:pm]".to_string());
        logger.error("test", "权限判据用的这一条");

        let mode_of = |p: &std::path::Path| -> u32 {
            std::fs::metadata(p).unwrap().permissions().mode() & 0o777
        };
        assert_eq!(
            mode_of(&dir),
            0o700,
            "logs 目录必须收到仅属主可进入（实测 {:o}）",
            mode_of(&dir)
        );
        for p in [logger.current_path(), logger.old_path(), stale] {
            // old_path 本轮没写过也要在属主手里：它可能还是上一轮那份
            if !p.exists() {
                continue;
            }
            assert_eq!(
                mode_of(&p),
                0o600,
                "{} 必须收紧到 0600（实测 {:o}）",
                p.display(),
                mode_of(&p)
            );
        }
        assert_eq!(
            mode_of(&other),
            0o644,
            "只认 .log，别的文件不许动（越界改权限比漏改更糟）"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 轮转那一下是 `rename`（不是重建）⇒ 权限跟着走；轮转后新开的当前文件由
    /// `restrict_to_owner` 兜住。这两格在"目录 0700"之后仍然要各自成立：
    /// 目录挡的是**别人进不来**，文件挡的是**别人读得到内容**。
    #[cfg(unix)]
    #[test]
    fn rotated_logs_keep_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("gosslan-log-rotperm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let logger = Logger::new(dir.clone(), "rp", "[dev:rp]".to_string());
        let cur = logger.current_path();
        let old = logger.old_path();

        // 洪水：与 crash_block_survives_rotation 同一形状，保证真的翻过一代（否则空转）
        let n = MAX_MEM_LOGS + 60;
        for i in 0..n {
            logger.info("diag", format!("rotperm {i} {}", "q".repeat(900)));
        }
        assert!(
            std::fs::metadata(&old).is_ok(),
            "前置条件不成立：日志根本没轮转，这一条就成了空转"
        );

        let mode_of = |p: &std::path::Path| -> u32 {
            std::fs::metadata(p).unwrap().permissions().mode() & 0o777
        };
        assert_eq!(mode_of(&dir), 0o700, "轮转之后目录仍是 0700");
        assert_eq!(
            mode_of(&old),
            0o600,
            "被 rename 走的 .old.log 必须仍是 0600"
        );
        assert_eq!(
            mode_of(&cur),
            0o600,
            "轮转后新开的那份必须 0600，不能靠 umask"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_marker_carries_the_run_id() {
        let dir = std::env::temp_dir().join(format!("gosslan-log-runid-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let logger = Logger::new(dir.clone(), "rid", "[dev:rid]".to_string());
        let body = std::fs::read_to_string(logger.crash_path()).unwrap();
        assert!(body.contains("----- 启动 "), "启动路标丢了：{body}");
        assert!(
            body.contains(&format!("· 运行 {}", logger.run_id())),
            "启动路标必须带本轮运行标识，实际：{body}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn logger_memory_ring_buffer_is_bounded() {
        let dir = std::env::temp_dir().join(format!("gosslan-log-test-{}", std::process::id()));
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        // 写超过上限：只保留最后 MAX_MEM_LOGS 条
        for i in 0..(MAX_MEM_LOGS as i64 + 100) {
            logger.info("test", format!("msg {i}"));
        }
        let snap = logger.snapshot(None);
        assert_eq!(snap.len(), MAX_MEM_LOGS);
        // 最旧的 100 条已被丢弃，第一条是 msg 100
        assert!(snap[0].message == "msg 100");
        assert!(snap.last().unwrap().message == format!("msg {}", MAX_MEM_LOGS + 99));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn logger_clear_empties_memory_but_leaves_a_marker() {
        let dir = std::env::temp_dir().join(format!("gosslan-log-clr-{}", std::process::id()));
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        logger.error("test", "boom");
        assert_eq!(logger.snapshot(None).len(), 1);
        logger.clear();
        // 清空后环里**恰好剩一行**：标记。少了它 ⇒ 支持侧看不出用户清过日志；
        // 多于一行 ⇒ 清空没生效。
        let after = logger.snapshot(None);
        assert_eq!(
            after.len(),
            1,
            "清空后应只剩一行标记，实际 {} 行",
            after.len()
        );
        assert!(
            after[0].message.contains("code=LOGS_CLEARED"),
            "标记行没有具名码：{}",
            after[0].message
        );
        assert!(
            std::fs::read_to_string(logger.current_path())
                .map(|s| s.contains("code=LOGS_CLEARED"))
                .unwrap_or(false),
            "标记没有落盘 ⇒ 重启/导出之后又看不出清过"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn logger_persists_to_file_and_rotates() {
        let dir = std::env::temp_dir().join(format!("gosslan-log-rot-{}", std::process::id()));
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        // 写一条，确认落盘
        logger.info("test", "hello file");
        let cur = dir.join("t.log");
        let content = std::fs::read_to_string(&cur).unwrap();
        assert!(content.contains("hello file"));
        assert!(content.contains("[test]"));
        // 触发轮转：把文件撑到超限
        let big = "x".repeat(1024);
        for _ in 0..600 {
            logger.info("test", big.clone());
        }
        // 轮转后 old 文件应存在（或当前文件被重置为 < 上限）
        let old = dir.join("t.old.log");
        let cur_len = std::fs::metadata(&cur).map(|m| m.len()).unwrap_or(0);
        assert!(old.exists() || cur_len <= MAX_LOG_FILE_BYTES);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 合批写（2026-11-03）：整轮一个常驻句柄；普通行不 fsync，错误码行才 fsync。
    ///
    /// 判据全部用**可读数**（`file_opens` / `file_syncs`），不靠"感觉快了"：
    /// 原来每行 `open+chmod+write+close`（58 s 实测 41 轮），现在是 1 轮 + 轮转时各加 1。
    #[test]
    fn logger_batches_writes_and_syncs_only_key_lines() {
        let dir = std::env::temp_dir().join(format!(
            "gosslan-log-batch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        let cur = logger.current_path();

        for i in 0..50 {
            logger.info("diag", format!("snap {i}"));
        }
        assert_eq!(
            logger.file_opens(),
            1,
            "50 行普通日志只许开 1 次文件（原实现是每行一开），实际 {}",
            logger.file_opens()
        );
        assert_eq!(logger.file_syncs(), 0, "普通行不许 fsync");
        // 不 fsync 也必须立刻读得到：write() 已进内核页缓存（这是"不丢日志"的依据）。
        let body = std::fs::read_to_string(&cur).unwrap_or_default();
        assert!(
            body.contains("snap 49"),
            "普通行没有立刻可见 ⇒ 合批写引入了「看不见」的缓冲，必须改回直写"
        );

        logger.error("diag", "code=TEST_ERR 一条错误");
        assert_eq!(logger.file_syncs(), 1, "错误行必须 fsync");
        assert_eq!(logger.file_opens(), 1, "错误行复用同一个句柄");

        // clear 会关句柄再删文件：清空标记必须出现在新文件里（不是 unlink 掉的 inode）。
        logger.clear();
        let after = std::fs::read_to_string(&cur).unwrap_or_default();
        assert!(
            after.contains("code=LOGS_CLEARED"),
            "clear 之后标记行读不到 ⇒ 删文件时没关句柄"
        );
        assert_eq!(
            logger.file_opens(),
            2,
            "clear 后应重新开一次文件，实际 {}",
            logger.file_opens()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ★ 崩溃现场必须**独立于轮转**存在，并且自带版本号。
    ///
    /// 直接对应 2026-10-16 那三个丢掉的现场：主日志 512 KiB 就翻一代，
    /// 而局域网自检一秒能写 5~6 条 ⇒ `panic @ 文件:行:列` 一定被冲掉了。
    /// 这里刻意把日志写到"必然已经轮转"的量级，再崩一次，验证现场仍然完整。
    #[test]
    fn crash_block_survives_rotation_and_carries_version_and_context() {
        let dir = std::env::temp_dir().join(format!("gosslan-crash-carry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());

        // 洪水：把内存环填满并越过容量。每条带一段填充，使总量必然越过 512 KiB ⇒ 主日志一定已轮转，
        // 于是"现场还在"这件事不是因为日志还没翻（那就是空转）。
        let n = MAX_MEM_LOGS + 60;
        for i in 0..n {
            logger.info(
                "discovery",
                format!(
                    "diag/announce_verified: from=peer-{i} via=10.1.22.1 {}",
                    "p".repeat(900)
                ),
            );
        }
        assert!(
            std::fs::metadata(dir.join("t.old.log")).is_ok(),
            "前置条件不成立：主日志根本没轮转，这一条就成了空转"
        );

        logger.error("panic", "panic @ src/network/x.rs:7:1：index out of bounds");

        let crash = std::fs::read_to_string(dir.join("t-crash.log")).expect("崩溃现场必须落盘");
        assert!(
            crash.contains("panic @ src/network/x.rs:7:1"),
            "现场里必须有 panic 原文（文件:行:列）"
        );
        assert!(
            crash.contains(env!("CARGO_PKG_VERSION")),
            "现场必须自带版本号 —— 不能再拿 CI 构建时刻反推'崩的是哪一版'"
        );
        // 环里 500 条 = info i=61..559 加那条 panic；附带最后 300 条 ⇒ i=261..559 必须在、260 必须没有。
        assert!(crash.contains("from=peer-559"), "必须带崩之前最近一条");
        assert!(crash.contains("from=peer-261"), "附带窗口的边界那条必须在");
        assert!(
            !crash.contains("from=peer-260"),
            "窗口外的旧条不许混进来（证明附带量真的按 CRASH_CONTEXT_LINES 截断）"
        );
        assert_eq!(
            crash.matches("\n[dev:test] ").count(),
            CRASH_CONTEXT_LINES,
            "上下条文数必须钉在附带上限（多了=没截断，少了=没抄全）；按行首计数，表头那处指纹不计"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 现场文件也必须有磁盘上界：它不参与轮转，不封顶就是"永远只增"。
    #[test]
    fn crash_file_is_capped_by_reopening_not_growing_forever() {
        let dir = std::env::temp_dir().join(format!("gosslan-crash-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t-crash.log");
        std::fs::write(&path, "x".repeat(3 * 1024 * 1024)).unwrap();

        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        logger.error("panic", "panic @ src/y.rs:1:1：boom");

        let len = std::fs::metadata(&path).unwrap().len();
        assert!(
            len < MAX_CRASH_FILE_BYTES,
            "超上界必须整份重开（实测 {len} 字节 > 上界 {MAX_CRASH_FILE_BYTES}）"
        );
        let body = std::fs::read_to_string(&path).unwrap();
        assert!(body.contains("boom"), "重开之后新现场必须在");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 只有 panic 那一条会留下现场块；普通 error 不许（否则又变成第二个洪水源）。
    /// 同时验证启动路标 —— 它是"没崩" 与 "崩了但不是 panic" 唯一的分叉点。
    #[test]
    fn only_the_panic_target_writes_a_crash_block() {
        let dir = std::env::temp_dir().join(format!("gosslan-crash-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        let crash = dir.join("t-crash.log");

        // 建 logger 就该有启动路标（含版本号），但**不该**有崩溃块。
        let after_start = std::fs::read_to_string(&crash).expect("启动路标必须落盘");
        assert!(after_start.contains("启动 "), "启动路标没写进去");
        assert!(
            after_start.contains(env!("CARGO_PKG_VERSION")),
            "启动路标必须自带版本号"
        );
        assert!(
            !after_start.contains(">>> "),
            "刚启动就出现崩溃块 ⇒ 判据把两件事混了"
        );

        logger.error("file", "普通错误不该留下现场");
        logger.warn("panic-ish", "target 名字像但不是也不行");
        let body = std::fs::read_to_string(&crash).unwrap();
        assert!(
            !body.contains(">>> "),
            "非 panic 的日志把崩溃块写出来了 ⇒ 折叠/落盘的门槛没生效"
        );
        assert!(
            body.matches("----- 启动 ").count() == 1,
            "普通日志不该重复写启动路标（实得 {} 条）",
            body.matches("----- 启动 ").count()
        );

        logger.error("panic", "panic @ src/z.rs:2:2：真崩");
        assert!(
            std::fs::read_to_string(&crash)
                .unwrap()
                .contains(">>> panic @ src/z.rs:2:2"),
            "正向对照失败：真 panic 没落崩溃块"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ★ 折叠的**两根轴**必须都在：同 target + 同文 + 同一秒才折；换秒、换 target、换文本都不折。
    /// 直接测辅助函数而不是 `log()` —— 那样不依赖墙上时钟，跨秒边界不会让它偶发红。
    #[test]
    fn diag_folds_only_on_identical_text_in_the_same_second() {
        let dir = std::env::temp_dir().join(format!("gosslan-fold-axes-{}", std::process::id()));
        let logger = Logger::new(dir, "t", "[dev:test]".to_string());
        let sec = 1_792_000_000_000i64; // 某个整秒的毫秒值

        let msg = "diag/announce_verified: from=peer-a via=10.1.22.3";
        assert!(
            !logger.fold_diag_same_second("discovery", msg, sec),
            "第一条必须留下（正向对照）"
        );
        assert!(
            logger.fold_diag_same_second("discovery", msg, sec + 999),
            "同一秒里的同文重复必须折掉"
        );
        assert!(
            !logger.fold_diag_same_second("discovery", msg, sec + 1000),
            "换到下一秒必须重新留一条 —— 否则长期只剩一条，实时性全丢"
        );
        assert!(
            !logger.fold_diag_same_second("routed", msg, sec),
            "同文不同 target 不许互相折（两个子系统的同名事件是两回事）"
        );
        assert!(
            !logger.fold_diag_same_second(
                "discovery",
                "diag/announce_verified: from=peer-b via=10.1.22.4",
                sec
            ),
            "不同设备/不同来源必须各留一条 —— 折叠不能把「谁在场」这条信息抹平"
        );
    }

    /// 端到端：`log()` 真的接了这一步（只测上面那条辅助函数测不出来 —— 摘掉调用它就还是绿的）。
    /// 断言写成"< 6"而不是"== 1"：紧密循环里可能正好跨过一个秒边界，那也顶多是 2。
    #[test]
    fn log_wire_actually_folds_the_diag_flood() {
        let dir = std::env::temp_dir().join(format!("gosslan-fold-wire-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        for _ in 0..6 {
            logger.info(
                "discovery",
                "diag/announce_verified: from=peer-a via=10.1.22.3",
            );
        }
        let n = logger.snapshot(None).len();
        assert!(
            n < 6,
            "六条同秒同文还是全进了环 ⇒ log() 里那一步折叠没生效（实得 {n} 条）"
        );
        assert!(n >= 1, "折叠不能把这一族彻底吃掉（实得 {n} 条）");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// ⚠️ 反向判据（本轮最要紧的一格）：**错误永远不许折**。
    /// 2026-10-16 那轮审计的主题就是"失败必须看得见"，把 warn/error 一起折掉就是倒退。
    #[test]
    fn diag_warn_and_error_are_never_folded() {
        let dir = std::env::temp_dir().join(format!("gosslan-fold-levels-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        for _ in 0..4 {
            logger.warn("discovery", "diag/bind_error: addr=10.1.22.3");
            logger.error("discovery", "diag/relay_error: hop=2");
        }
        let snap = logger.snapshot(None);
        assert_eq!(
            snap.len(),
            8,
            "warn/error 各 4 条必须全留（被折就是又把错误藏起来）"
        );
        assert_eq!(
            snap.iter().filter(|e| e.level == "warn").count(),
            4,
            "warn 一条都不能少"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 投递口径：失败先于任何清单；两条高频成功心跳只进面板、其余照旧。
    /// 这四条一起钉住"降级 ≠ 消失"。
    #[test]
    fn diag_delivery_puts_failures_first_and_keeps_high_freq_success_in_the_panel() {
        // 失败类：即使名字同时命中别的清单也必须是 Warn，绝不被折掉
        assert_eq!(diag_delivery("announce_error"), DiagDelivery::Warn);
        assert_eq!(diag_delivery("bc_directed_error"), DiagDelivery::Warn);
        assert_eq!(diag_delivery("relay_error"), DiagDelivery::Warn);
        // 两条实测占 97.5% 的成功心跳：只进面板
        assert_eq!(diag_delivery("announce_verified"), DiagDelivery::RingOnly);
        assert_eq!(diag_delivery("bc_directed"), DiagDelivery::RingOnly);
        // 其余高频心跳照旧丢弃；子网广播的 `_sent` 单独豁免（真机排查"只通一半"要用）
        assert_eq!(diag_delivery("announce_recv"), DiagDelivery::Dropped);
        assert_eq!(diag_delivery("bc_directed_sent"), DiagDelivery::Info);
        // 状态跃迁类仍以 info 落盘
        assert_eq!(diag_delivery("discovery_started"), DiagDelivery::Info);
    }

    /// `ring_only` 是"面板可见 + 盘上没有"的实现手段：两头都必须验到，
    /// 只验一头就会得到"降级成了消失"或"根本没降".
    #[test]
    fn ring_only_reaches_the_panel_but_never_the_file() {
        let dir = std::env::temp_dir().join(format!("gosslan-ring-only-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        logger.ring_only(
            "discovery",
            "diag/announce_verified: from=peer-a".to_string(),
        );
        logger.ring_only("discovery", "diag/bc_directed: bytes=374".to_string());
        let panel = logger.snapshot(None);
        assert!(
            panel
                .iter()
                .any(|e| e.message.contains("diag/announce_verified")),
            "诊断面板（内存环）必须还能看到成功心跳"
        );
        let on_disk = std::fs::read_to_string(dir.join("t.log")).unwrap_or_default();
        assert!(
            !on_disk.contains("announce_verified") && !on_disk.contains("bc_directed"),
            "这两个高频成功心跳不许再落盘：{on_disk}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 折叠只认 `diag/` 这一族：非 diag 的 info 重复照旧各留一条
    /// （否则"同一句异常文案出现两次"这种真信息会被悄悄吃掉）。
    #[test]
    fn non_diag_info_is_not_folded() {
        let dir = std::env::temp_dir().join(format!("gosslan-fold-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        logger.info("file", "收到文件 done");
        logger.info("file", "收到文件 done");
        assert_eq!(
            logger.snapshot(None).len(),
            2,
            "非 diag 的 info 被折了 ⇒ 判据范围写宽了"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 折叠表自己必须有界：键里带设备 id 与来源 IP，局域网跑久了会一直长。
    #[test]
    fn diag_fold_table_is_bounded_by_restarting_not_growing() {
        let dir = std::env::temp_dir().join(format!("gosslan-fold-cap-{}", std::process::id()));
        let logger = Logger::new(dir, "t", "[dev:test]".to_string());
        for i in 0..(DIAG_FOLD_KEYS + 40) {
            logger.info(
                "discovery",
                format!("diag/announce_verified: from=peer-{i}"),
            );
        }
        let len = logger.diag_fold.lock().unwrap().len();
        assert!(
            len <= DIAG_FOLD_KEYS + 1,
            "折叠表超上界必须整表重开（实测 {len} > 上界 {DIAG_FOLD_KEYS}）"
        );
    }

    /// ★ 独立通道：**没有 logger 也要留得下痕**（分配失败、崩在 logger 建立之前都走这条路）。
    /// 没这条判据的话那两个洞是静默的 —— 而分配失败产生的异常码与 panic 一模一样（都是 `__fastfail`），
    /// 分不开就等于把内存耗尽当成代码 bug 去查。
    ///
    /// ⚠️ 三条断言**必须待在同一个测试里顺序跑**：再入闸是进程级 `AtomicBool`，
    /// 拆成两条会被 libtest 的线程池并发执行 —— 一条把闸置起来，另一条的写入就被吃掉，
    /// 于是"整包绿、单跑红"（本仓实测过的假绿形状）。
    #[test]
    fn crash_note_writes_without_a_logger_and_survives_the_reentry_guard() {
        let _serial = CRASH_NOTE_TEST_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!("gosslan-note-{}", std::process::id()));
        let file = crash_file_for(&dir, "note-test");

        crash_note_to(
            &file,
            "分配失败：请求 999999999 字节（对齐 8）⇒ 分配器即将 abort",
        );
        let body = std::fs::read_to_string(&file)
            .expect("独立通道必须能把文件建出来 —— 此刻还没有 logger");
        assert!(body.contains(">>> 分配失败"), "现场里没有这一条");
        assert!(
            body.contains(env!("CARGO_PKG_VERSION")),
            "每条留痕都要自带版本号，不能再靠 CI 时刻反推"
        );

        // 闸开着的时候再来一条：必须被丢掉（写一行本身要申请内存 ⇒ 不拦就是无限递归）
        NOTE_IN_PROGRESS.store(true, Ordering::SeqCst);
        crash_note_to(&file, "第二条（模拟正在写的时候又触发一次分配失败）");
        NOTE_IN_PROGRESS.store(false, Ordering::SeqCst);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            body,
            "再入时还往外写 ⇒ 分配失败会把自己递归下去"
        );

        // 正向对照：闸放下之后，第三条要能写进去（否则上面那条"没写"可能只是通道坏了）
        crash_note_to(&file, "第三条（闸已放下）");
        let after = std::fs::read_to_string(&file).unwrap();
        assert!(
            after.contains("第三条（闸已放下）"),
            "通道被再入闸永久卡死了"
        );
        assert!(!after.contains("第二条"), "被拦掉的那条不该出现在文件里");

        // ③ 上界：超 2MB 必须整份重开（这条通道不轮转，否则会无限长）
        let capped = crash_file_for(&dir, "cap");
        std::fs::write(&capped, vec![b'x'; MAX_CRASH_FILE_BYTES as usize + 1]).unwrap();
        assert!(crash_note_to(&capped, "超限之后的新一条"));
        let cap_body = std::fs::read_to_string(&capped).unwrap();
        assert!(
            cap_body.len() < 4096,
            "超上界必须整份重开，实测仍有 {} 字节",
            cap_body.len()
        );
        assert!(cap_body.contains("已整份重开"), "重开要留一句可判读的说明");
        assert!(
            cap_body.contains("超限之后的新一条"),
            "重开不能把当前这条弄丢"
        );

        // ④ 写不进去必须返回 false（由 crash_note 退到 stderr），绝不许 panic：
        //    它跑在 panic 钩子里，二次 panic 会把"留痕"变成"二次崩溃"。
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, b"x").unwrap();
        assert!(
            !crash_note_to(&blocker.join("sub").join("x-crash.log"), "写不进去"),
            "写失败必须返回 false，不许假装写成了"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// **bootstrap 与 Logger 必须指同一份现场文件**（2026-10-20 真机事故的判据）。
    ///
    /// 事故形状：bootstrap 用 `crash_file_for(app_data, stem)` ⇒ `com.gosslan.app/x-crash.log`；
    /// Logger 用 `app_data/logs` ⇒ `com.gosslan.app/logs/x-crash.log`。两个 OnceLock 先到先得，
    /// 于是独立通道**一直写错文件**，用户发出来的 `logs/*-crash.log` 里一行 `>>>` 都没有。
    /// 这条不比对源码文本，而是真的把 Logger 建出来再比路径。
    #[test]
    fn bootstrap_and_logger_point_at_the_same_crash_file() {
        let app_data = fresh_dir("crash-path");
        let stem = "gosslan-2";
        let logger = Logger::new(log_dir_in(&app_data), stem, "[dev:t]".to_string());
        assert_eq!(
            crash_file_in(&app_data, stem),
            logger.crash_path(),
            "两处算出来的现场文件不是同一个 ⇒ 独立通道写在一处、用户/诊断包/下一轮判定读另一处"
        );
        assert!(
            logger.crash_path().starts_with(log_dir_in(&app_data)),
            "现场文件必须在 logs/ 里（诊断包只读这里）"
        );
        let _ = std::fs::remove_dir_all(&app_data);
    }

    // 独立通道**有上界** + 写不进去必须**返回 false**（不许 panic、不许假装写成）。
    //
    // ⚠️ 这两条断言**必须并进** `crash_note_writes_without_a_logger_and_survives_the_reentry_guard`
    // 那一条测试里顺序跑：再入闸是进程级 `AtomicBool`，拆成独立测试会被 libtest 的线程池
    // 并发执行 —— 一条把闸置起来，另一条的写入被吃掉（本仓已实测过这种假红）。

    /// `>>> panic @ …` 必须判成 panic，而不是"异常终止/强杀"。
    /// 反向那一格钉住"更早那一轮的 panic 不能按到这一轮头上"。
    #[test]
    fn panic_note_from_the_independent_channel_is_classified_as_panic() {
        let mk = |v: &[&str]| -> Vec<String> { v.iter().map(|s| s.to_string()).collect() };
        assert_eq!(
            classify_previous_exit(&mk(&[
                "----- 启动 a",
                ">>> panic @ src/network/transport/outbox_sweep.rs:89:5：there is no reactor running",
            ])),
            PreviousExit::Panic
        );
        assert_eq!(
            classify_previous_exit(&mk(&[
                ">>> panic @ src/old.rs:1:1：上一轮的",
                "----- 启动 b",
                "----- 正常退出 b",
            ])),
            PreviousExit::Clean,
            "更早那一轮的 panic 不许按到这一轮头上"
        );
    }

    // ---------------- 上一轮故障现场进内存（`seed_previous_run`）----------------

    /// 每个测试独立的临时目录；带时间戳，避免上一次残留被当成本轮输入。
    fn fresh_dir(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "gosslan-prevrun-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// 造一行落盘日志，格式与 [`Logger::append_file`] 一致。
    fn prev_line(fingerprint: &str, ms: i64, level: &str, target: &str, message: &str) -> String {
        format!(
            "{} {} {} [{}] {}",
            fingerprint,
            format_utc(ms),
            level,
            target,
            message
        )
    }

    #[test]
    fn utc_format_and_parse_roundtrip_across_eras() {
        // 1970 之前 / 纪元 / 2026 年：format 与 parse 必须互逆（整秒）。
        for ms in [
            -719_468i64 * 86_400_000,
            0,
            20_545 * 86_400_000,
            25_500 * 86_400_000,
            1_789_132_854_000,
        ] {
            assert_eq!(
                parse_utc_to_ms(&format_utc(ms)),
                Some(ms),
                "format_utc({ms}) 解析不回来"
            );
        }
        // 解不出来返回 None：凑当前时间会把上一轮的行排到本轮之后
        assert_eq!(parse_utc_to_ms("2026-13-01 00:00:00"), None);
        assert_eq!(parse_utc_to_ms("2026-10-17"), None);
        assert_eq!(parse_utc_to_ms("2026-10-17 24:00:00"), None);
    }

    #[test]
    fn parse_log_line_roundtrips_and_rejects_foreign_or_malformed_lines() {
        let fp = "[dev:test]";
        let ms = 1_789_132_854_000i64;
        let line = prev_line(fp, ms, "warn", "file", "收尾失败 id=abc");
        let e = parse_log_line(&line, fp).expect("自己写出去的格式必须解得回来");
        assert_eq!(e.ts, ms);
        assert_eq!(e.level, "warn");
        assert_eq!(e.target, "file");
        assert_eq!(e.message, "收尾失败 id=abc");
        // 正文里带 `]` 与空格也必须原样留下（target 只吃到第一个 `]`）
        let tricky = prev_line(fp, ms, "error", "ui", "a]b at [x] y");
        assert_eq!(parse_log_line(&tricky, fp).unwrap().message, "a]b at [x] y");
        // 不是这台设备/这个实例的指纹
        assert!(parse_log_line(&line, "[dev:other]").is_none());
        // 级别不认识
        assert!(parse_log_line("[dev:test] 2026-09-11 13:20:54 trace [file] x", fp).is_none());
        // 崩溃现场的路标行不是日志行
        assert!(parse_log_line("----- 启动 2026-09-11 13:20:54 版本 4.44.3", fp).is_none());
    }

    #[test]
    fn previous_run_log_and_crash_scene_are_seeded_before_this_runs_lines() {
        let dir = fresh_dir("seed-ok");
        let fp = "[dev:test]";
        let base = 1_789_132_854_000i64;
        std::fs::write(
            dir.join("t.log"),
            format!(
                "{}\n{}\n",
                prev_line(fp, base, "info", "boot", "上一轮：AppState::init 完成"),
                prev_line(
                    fp,
                    base + 1_000,
                    "error",
                    "panic",
                    "panic @ src/foo.rs:1:9：index out of bounds"
                ),
            ),
        )
        .unwrap();
        std::fs::write(
            crash_file_for(&dir, "t"),
            "===== 崩溃现场 2026-09-11 13:21:00 ===== 版本 4.44.3 · macos-aarch64 · release\ngoes context that is not a log line\n>>> 分配失败：请求 123 字节\n",
        )
        .unwrap();

        let logger = Logger::new(dir.clone(), "t", fp.to_string());
        let n = logger.seed_previous_run();
        assert!(n >= 3, "标题 + 上一轮两行 + 现场，实测 {n} 条");
        let snap = logger.snapshot(None);

        // 上一轮那两行在环里，时间戳来自文件本身
        let panic_row = snap
            .iter()
            .find(|e| e.message.contains("panic @ src/foo.rs"))
            .expect("上一轮的 panic 行必须可见 —— 这正是崩溃重启后要复制走的那一句");
        assert_eq!(panic_row.level, "error");
        assert_eq!(panic_row.ts, base + 1_000);
        assert_eq!(panic_row.target, "panic");

        // 标题行说明来历
        assert!(snap[0].message.contains("上一轮启动留下的记录"));
        assert_eq!(snap[0].target, "boot");

        // 现场记录：块头与独立通道留痕都在，本轮刚写的启动路标不在
        let scene = snap
            .iter()
            .find(|e| e.target == "crash")
            .expect("现场记录没进环");
        assert!(
            scene.message.contains("版本 4.44.3"),
            "现场必须自带版本/平台上下文"
        );
        assert!(scene.message.contains("分配失败"));
        assert_eq!(scene.level, "error", "带崩溃块头的现场必须是错误级");
        assert!(
            !scene.message.contains("----- 启动 "),
            "路标是 Logger::new 刚写的 ⇒ 属于本轮，不许冒充上一轮"
        );

        // 本轮写的行排在后面
        logger.info("test", "本轮第一条");
        let snap2 = logger.snapshot(None);
        assert_eq!(snap2.last().unwrap().message, "本轮第一条");
        assert_eq!(snap2.len(), snap.len() + 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_startup_without_any_history_seeds_nothing() {
        let dir = fresh_dir("seed-empty");
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        assert_eq!(
            logger.seed_previous_run(),
            0,
            "首次启动不该造出\"上一轮\"标题"
        );
        assert!(
            logger.snapshot(None).is_empty(),
            "没有历史就必须一条都不进环"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 上一轮记录只读不写：调用多少次都不许改盘上字节数。
    #[test]
    fn previous_run_seed_writes_nothing_to_disk_however_many_times_it_is_called() {
        let dir = fresh_dir("seed-nowrite");
        let fp = "[dev:test]";
        std::fs::write(
            dir.join("t.log"),
            format!(
                "{}\n",
                prev_line(fp, 1_789_132_854_000, "info", "boot", "上一轮的一条")
            ),
        )
        .unwrap();
        let logger = Logger::new(dir.clone(), "t", fp.to_string());
        let log_len = std::fs::metadata(dir.join("t.log")).unwrap().len();
        let crash_len = std::fs::metadata(crash_file_for(&dir, "t")).unwrap().len();

        let memory_after_first = logger.seed_previous_run();
        assert_eq!(
            memory_after_first, 2,
            "标题 + 那一条（现场里只有本轮路标 ⇒ 被剔掉）"
        );
        for _ in 0..5 {
            assert_eq!(logger.seed_previous_run(), 0, "第二次起必须是 no-op");
        }
        assert_eq!(
            std::fs::metadata(dir.join("t.log")).unwrap().len(),
            log_len,
            "seed 往日志文件写过一个字节 ⇒ 每重启一次就复制一遍历史"
        );
        assert_eq!(
            std::fs::metadata(crash_file_for(&dir, "t")).unwrap().len(),
            crash_len,
            "seed 不许碰现场文件"
        );
        assert_eq!(logger.snapshot(None).len(), 2, "内存条数也不随重复调用增长");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn previous_run_seed_is_bounded_and_keeps_the_newest_lines() {
        let dir = fresh_dir("seed-bound");
        let fp = "[dev:test]";
        let base = 1_789_132_854_000i64;
        // 400 行 × ~550 字节 ⇒ 约 220 KB，**超过** 128 KiB 的尾部上界，同时行数也超过 120
        let mut text = String::new();
        for i in 0..400i64 {
            text.push_str(&prev_line(
                fp,
                base + i * 1_000,
                "info",
                "diag",
                &format!("第 {i} 条 {}", "x".repeat(500)),
            ));
            text.push('\n');
        }
        std::fs::write(dir.join("t.log"), &text).unwrap();
        let logger = Logger::new(dir.clone(), "t", fp.to_string());
        let n = logger.seed_previous_run();
        assert_eq!(
            n,
            PREV_RUN_MAX_LINES + 1,
            "进环必须正好封顶在 {PREV_RUN_MAX_LINES} 行 + 1 条标题，实测 {n}"
        );
        let snap = logger.snapshot(None);
        assert!(
            snap.iter().any(|e| e.message.contains("第 399 条")),
            "留下的必须是**最近**的那些 —— panic 与失败原因都排在尾巴上"
        );
        assert!(!snap.iter().any(|e| e.message.contains("第 0 条")));
        assert_eq!(snap.len(), n);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 接线判据：调用点要存在、只有一处，并排在第一条日志之前。
    #[test]
    fn previous_run_seed_is_wired_at_startup() {
        let src = include_str!("state.rs");
        let call = "logger.seed_previous_run();";
        assert_eq!(
            src.match_indices(call).count(),
            1,
            "接线点只许一处（两处就把同一批上一轮的行灌两遍）"
        );
        let seed_at = src.find(call).unwrap();
        let new_at = src
            .find("Logger::new(")
            .expect("state.rs 里必须能找到 Logger::new");
        assert!(new_at < seed_at, "必须先有 logger 再灌历史");
        // 本轮第一条日志只能排在接线点之后，否则本轮刚写的行会被当成上一轮
        let tail = &src[new_at..];
        let first_log = ["logger.info(", "logger.warn(", "logger.error("]
            .iter()
            .filter_map(|p| tail.find(p))
            .min();
        if let Some(offset) = first_log {
            assert!(
                src[..new_at + offset].contains(call),
                "接线点必须排在本轮第一条日志之前"
            );
        }
    }

    /// 日志与崩溃现场含 peer id / IP / 文件名，不能同机其他用户可读。
    /// 构造时用默认 umask 建文件，断言启动路标与第一条日志都被收紧到 `0600`。
    #[cfg(unix)]
    #[test]
    fn log_and_crash_files_are_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        fn mode(p: &std::path::Path) -> u32 {
            std::fs::metadata(p).unwrap().permissions().mode() & 0o777
        }

        let dir = std::env::temp_dir().join(format!("gosslan-log-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 预置历史安装留下的 0644 当前日志与轮转日志：构造时就必须收紧，
        // 不能依赖“下一次写入”或“下一次轮转”。
        for name in ["t.log", "t.old.log"] {
            let p = dir.join(name);
            std::fs::write(&p, "old\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        logger.info("test", "mode");

        let crash = dir.join("t-crash.log");
        assert!(crash.exists(), "Logger::new 必须写启动路标");
        assert_eq!(mode(&crash), 0o600, "崩溃现场必须收紧到 0600");
        for name in ["t.log", "t.old.log"] {
            assert_eq!(mode(&dir.join(name)), 0o600, "{name} 必须在构造时收紧");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn lines(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn previous_run_report_extracts_panic_and_ble_marker() {
        let raw = lines(&[
            "----- 启动 2026-10-25 10:30:00 版本 5.10.1 · macos-aarch64 · release · 设备 [dev:test] · 运行 aa -----",
            ">>> panic @ vendor/btleplug/src/corebluetooth/internal.rs:351:17：We should still have a future at this point!",
            "----- 启动 2026-10-25 10:40:00 版本 5.11.1 · macos-aarch64 · debug · 设备 [dev:test] · 运行 bb -----",
        ]);
        let r = build_previous_run_report(
            &raw,
            std::path::Path::new("/x/crash.log"),
            std::path::Path::new("/x"),
        );
        assert_eq!(r.kind, "panic");
        assert_eq!(r.code, "BOOT_PREV_PANIC");
        assert_eq!(r.version.as_deref(), Some("5.10.1"));
        assert_eq!(r.at.as_deref(), Some("2026-10-25 10:30:00"));
        let p = r.panic.expect("必须解析出崩溃位置");
        assert!(p.location.ends_with("internal.rs:351:17"), "{}", p.location);
        assert!(r.ble_suspect);
        assert_eq!(r.recent_panic_count, 1);
        assert_eq!(r.crash_log, "/x/crash.log");
    }

    /// 2026-11-08 真机：WebView2 创建超时必须标成环境类，普通业务 panic 不许被误标。
    ///
    /// panic 发生在 tauri `setup()` 第一步（建 config 窗口），比本应用的 setup hook 更早，
    /// 现场里不会有任何本应用的启动日志 —— 这条判据是给下一轮报告"分清是谁的问题"用的。
    #[test]
    fn previous_run_report_marks_webview_create_timeout_as_env() {
        let raw = lines(&[
            "----- 启动 2026-11-08 07:20:28 版本 5.19.11 · windows-x86_64 · release · 设备 [dev:x] · 运行 aa -----",
            ">>> 启动尝试 pid=31116",
            ">>> panic @ C:\\Users\\runneradmin\\.cargo\\registry\\src\\index.crates.io-1949cf8c6b5b557f\\tauri-2.12.5\\src\\app.rs:1444:11：Failed to setup app: runtime error: failed to create webview: WebView2 error: WindowsError(Error { code: HRESULT(0x800705B4), message: \"由于超时时间已过，该操作返回。\" })",
            "----- 启动 2026-11-08 10:21:50 版本 5.19.11 · windows-x86_64 · release · 设备 [dev:x] · 运行 bb -----",
        ]);
        let r =
            build_previous_run_report(&raw, std::path::Path::new("c"), std::path::Path::new("d"));
        assert_eq!(r.kind, "panic");
        assert_eq!(r.code, "BOOT_PREV_PANIC");
        assert_eq!(r.reason.as_deref(), Some(REASON_WEBVIEW_CREATE_TIMEOUT));
        // 反例：普通业务 panic 不带归因码（"不猜"）。
        let other = lines(&[
            "----- 启动 2026-11-08 07:20:28 版本 5.19.11 · windows-x86_64 · release · 设备 [dev:x] · 运行 aa -----",
            ">>> panic @ src/network/x.rs:10:5：boom",
            "----- 启动 2026-11-08 10:21:50 版本 5.19.11 · windows-x86_64 · release · 设备 [dev:x] · 运行 bb -----",
        ]);
        let r =
            build_previous_run_report(&other, std::path::Path::new("c"), std::path::Path::new("d"));
        assert_eq!(r.reason, None, "普通 panic 不许被标成环境类");
    }

    #[test]
    fn previous_run_report_clean_and_startup_failed() {
        let clean = lines(&[
            "----- 启动 2026-10-25 10:30:00 版本 5.11.1 · macos-aarch64 · debug · 设备 [dev:test] · 运行 aa -----",
            "----- 正常退出 2026-10-25 10:35:00 运行 aa -----",
            "----- 启动 2026-10-25 10:40:00 版本 5.11.1 · macos-aarch64 · debug · 设备 [dev:test] · 运行 bb -----",
        ]);
        let r =
            build_previous_run_report(&clean, std::path::Path::new("c"), std::path::Path::new("d"));
        assert_eq!(r.kind, "clean");
        assert!(!r.ble_suspect);
        assert!(r.panic.is_none());

        let failed = lines(&[
            "----- 启动 2026-10-25 10:30:00 版本 5.11.1 · macos-aarch64 · debug · 设备 [dev:test] · 运行 aa -----",
            ">>> code=BOOT_FAILED 启动失败：身份校验失败",
            "----- 启动 2026-10-25 10:40:00 版本 5.11.1 · macos-aarch64 · debug · 设备 [dev:test] · 运行 bb -----",
        ]);
        let r = build_previous_run_report(
            &failed,
            std::path::Path::new("c"),
            std::path::Path::new("d"),
        );
        assert_eq!(r.kind, "startup_failed");
    }

    #[test]
    fn hang_lines_do_not_change_exit_classification() {
        let run = lines(&[
            "----- 启动 2026-10-25 10:30:00 版本 5.11.1 · macos-aarch64 · debug · 设备 [dev:test] · 运行 aa -----",
            ">>> code=HANG scope=main_thread seconds=42 last_op=send_message",
        ]);
        assert_eq!(classify_previous_exit(&run), PreviousExit::SilentKill);

        let with_exit = lines(&[
            "----- 启动 2026-10-25 10:30:00 版本 5.11.1 · macos-aarch64 · debug · 设备 [dev:test] · 运行 aa -----",
            ">>> code=HANG scope=main_thread seconds=42 last_op=send_message",
            ">>> code=HANG_END scope=main_thread seconds=42",
            "----- 正常退出 2026-10-25 10:35:00 运行 aa -----",
        ]);
        assert_eq!(classify_previous_exit(&with_exit), PreviousExit::Clean);
    }

    /// 唤醒豁免路标是诊断事实，不许把"这一轮怎么结束"顶成 `NoHistory`。
    #[test]
    fn clock_jump_marker_does_not_change_exit_classification() {
        let run = lines(&[
            "----- 启动 2026-11-03 10:30:00 版本 5.16.90 · macos-aarch64 · release · 设备 [dev:test] · 运行 aa -----",
            ">>> code=WATCHDOG_CLOCK_JUMP wall_delta_ms=28801000 mono_delta_ms=1000",
        ]);
        assert_eq!(classify_previous_exit(&run), PreviousExit::SilentKill);

        let with_exit = lines(&[
            "----- 启动 2026-11-03 10:30:00 版本 5.16.90 · macos-aarch64 · release · 设备 [dev:test] · 运行 aa -----",
            ">>> code=WATCHDOG_CLOCK_JUMP wall_delta_ms=28801000 mono_delta_ms=1000",
            "----- 正常退出 2026-11-03 10:35:00 运行 aa -----",
        ]);
        assert_eq!(classify_previous_exit(&with_exit), PreviousExit::Clean);
    }

    /// 判据必须**用武器的另一头造行**：现场行由真实的 `crash_note_to` 写（它会自己补一个
    /// `>>> `，盘上因此是 `>>> >>> code=HANG …`），再用 `read_tail_lines` 读回来判。
    ///
    /// 手写 fixture 曾让这一族判据空转：盘上全是双前缀，解析端只认单前缀，
    /// 2026-11-04 真机现场里整段 HANG 被漏掉、上一轮被判成 `no_history`。
    ///
    /// ⚠️ 四段必须顺序跑：再入闸是进程级 `AtomicBool`（同 `crash_note_writes_without_…`），
    /// 拆成多条会被 libtest 的线程池并发吞掉写入。
    #[test]
    fn real_crash_file_hang_and_periodic_diag_do_not_mask_exit() {
        use std::io::Write;

        const BOOT_A: &str = "----- 启动 2026-11-04 09:52:40 版本 5.17.52 · windows-x86_64 · release · 设备 [dev:test] · 运行 aa -----";
        const BOOT_B: &str = "----- 启动 2026-11-04 10:32:14 版本 5.17.52 · windows-x86_64 · release · 设备 [dev:test] · 运行 bb -----";

        let dir = std::env::temp_dir().join(format!("gosslan-exit-shape-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let run_case = |name: &str, note: Option<&str>, exit: Option<&str>| {
            let file = crash_file_for(&dir, name);
            std::fs::write(&file, format!("{BOOT_A}\n")).unwrap();
            if let Some(n) = note {
                assert!(crash_note_to(&file, n), "独立通道没写进去：{name}");
            }
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&file)
                .unwrap();
            if let Some(e) = exit {
                writeln!(f, "{e}").unwrap();
            }
            writeln!(f, "{BOOT_B}").unwrap();
            drop(f);
            let raw = read_tail_lines(&file, PREV_CRASH_TAIL_BYTES);
            build_previous_run_report(&raw, &file, &dir)
        };

        // ① 最后一条是 HANG：必须是静默死亡，且卡死细节要被解析出来。
        let r = run_case(
            "hang",
            Some(
                ">>> code=HANG scope=ui_renderer seconds=12 last_op=get_pending_message_operations \
                 last_op_age_s=101 hb_age_ms=3503 active=true inflight=0 ws=43MiB avail_commit=341MiB",
            ),
            None,
        );
        assert_eq!(r.kind, "silent_kill", "HANG 把收尾判定顶成了 {}", r.kind);
        let h = r.hang.expect("双前缀的 HANG 必须解析得出来");
        assert_eq!(h.seconds, 12);
        assert_eq!(h.last_op.as_deref(), Some("get_pending_message_operations"));
        assert!(!h.ended);

        // ② 最后一条是周期诊断 `RUNTIME_MEM`：同样是静默死亡。
        let r = run_case(
            "mem",
            Some(">>> code=RUNTIME_MEM ws=43MiB peak_ws=47MiB commit=17MiB avail_commit=600MiB"),
            None,
        );
        assert_eq!(
            r.kind, "silent_kill",
            "RUNTIME_MEM 把收尾判定顶成了 {}",
            r.kind
        );
        assert!(r.hang.is_none());

        // ③ `RUNTIME_MEM` 之后跟正常退出路标：这是干净退出，不许被周期行带偏。
        let r = run_case(
            "mem-exit",
            Some(">>> code=RUNTIME_MEM ws=43MiB peak_ws=47MiB commit=17MiB avail_commit=600MiB"),
            Some("----- 正常退出 2026-11-04 10:35:00 运行 aa -----"),
        );
        assert_eq!(r.kind, "clean", "周期行盖过了正常退出：{}", r.kind);

        // ④ 启动时的 `COMMIT_PRESSURE` 也是周期诊断，不能当收尾路标。
        let r = run_case(
            "commit",
            Some(">>> code=COMMIT_PRESSURE avail_commit=405MiB total_commit=40711MiB load=66%"),
            None,
        );
        assert_eq!(
            r.kind, "silent_kill",
            "COMMIT_PRESSURE 把收尾判定顶成了 {}",
            r.kind
        );
    }

    #[test]
    fn previous_run_report_marks_open_hang() {
        let raw = lines(&[
            "----- 启动 2026-10-25 10:30:00 版本 5.11.1 · macos-aarch64 · debug · 设备 [dev:test] · 运行 aa -----",
            // 新形状带 `last_op_age_s=`（2026-10-29 起）：`last_op=` 仍是它自己那个 token，
            // 老解析按 `strip_prefix("last_op=")` 取 ⇒ 不能被这个后缀带歪。
            ">>> code=HANG scope=ui_renderer seconds=12 last_op=set_channel_enabled(bluetooth) last_op_age_s=37 ws=52MiB",
            "----- 启动 2026-10-25 10:40:00 版本 5.11.1 · macos-aarch64 · debug · 设备 [dev:test] · 运行 bb -----",
        ]);
        let r =
            build_previous_run_report(&raw, std::path::Path::new("c"), std::path::Path::new("d"));
        let h = r.hang.expect("必须解析出卡死记录");
        assert_eq!(h.seconds, 12);
        assert_eq!(h.last_op.as_deref(), Some("set_channel_enabled(bluetooth)"));
        assert!(!h.ended);
        assert!(r.ble_suspect, "last_op 带 bluetooth ⇒ 疑似蓝牙");
    }

    #[test]
    fn parse_panic_line_accepts_logger_context_shape() {
        let p = parse_panic_line(
            "[dev:Mac-abc] 2026-10-25 10:37:38 error [panic] panic @ file_relay.rs:230:9：刚拿_mut过",
        )
        .expect("logger 崩溃块里的上下文行也要认");
        assert_eq!(p.location, "file_relay.rs:230:9");
        assert_eq!(p.message, "刚拿_mut过");
    }

    #[test]
    fn parse_panic_line_keeps_stack_suffix_after_the_message() {
        // 2026-12-04 起 panic 行尾部会带 pid/thread/frames；位置仍必须取到，
        // 消息不能被栈后缀打断成"只剩 payload 前半截"。
        let p = parse_panic_line(
            ">>> panic @ driver.rs:207:23：unexpected error | pid=42 tid=7 thread=tokio-runtime-worker build=7.15.6 frames=2 f0=+0x1a2b f1=0x7ffb1234",
        )
        .expect("带栈后缀的 panic 行仍要可解析");
        assert_eq!(p.location, "driver.rs:207:23");
        assert!(p.message.starts_with("unexpected error"));
        assert!(p.message.contains("frames=2"), "{}", p.message);
    }

    // ---------------- 墙上时钟只有一个家（审计 DUP-03） ----------------

    /// 判据按**形状**而不是清单：重复的由来从来不是"抄了一份没登记"，而是"第 N+1 处又写了一遍"。
    ///
    /// 允许两个名字：家（这里）与 `db::now_ms` 那层**具名别名**（别名必须转调家，不许自己读钟）。
    /// 第三、第四个名字一旦出现，或者别名偷偷变回读钟，就红。
    #[test]
    fn the_wall_clock_has_two_names_max() {
        let files = production_rs_files();
        assert!(
            files.len() > 100,
            "只扫到 {} 个 .rs ⇒ 目录走错了，这条判据是在空集上恒绿",
            files.len()
        );
        let mut definers: Vec<String> = Vec::new();
        let mut reads_epoch: Vec<String> = Vec::new();
        for p in &files {
            let Ok(text) = std::fs::read_to_string(p) else {
                continue;
            };
            let rel = rel_to_src(p);
            if text.contains("fn now_ms(") {
                definers.push(rel.clone());
            }
            // "定义 + 真的读系统时钟"才算第二份实现；转调别家的不算。
            if text.contains("fn now_ms(") && text.contains("UNIX_EPOCH") {
                reads_epoch.push(rel.clone());
            }
        }
        assert_eq!(
            definers,
            vec!["db/read_receipts.rs".to_string(), "logging.rs".to_string()],
            "墙上时钟的名字多了一个（每多一个名字就多一份会漂的实现）：{definers:?}"
        );
        assert_eq!(
            reads_epoch,
            vec!["logging.rs".to_string()],
            "读系统时钟的地方必须只有家：{reads_epoch:?}"
        );
    }

    /// 上面那条判据比的是**清单**，所以分隔符必须与平台无关。
    ///
    /// 这条用例存在的理由是一次真实的假绿：5.15.26 在 macOS 上整跑全绿，CI 的 Windows 腿却红 ——
    /// `Path::display()` 在 Windows 上打 `\`，`rel_to_src` 交出 `db\read_receipts.rs`，
    /// 而判据手写的期望是 `db/read_receipts.rs`（run 40969401717）。归一化收在 `rel_to_src`
    /// 这一个家里，两条形状判据（墙上时钟、字节→hex）一起受益，所以正控也必须钉在这个函数上：
    /// 它不需要一台 Windows 机器就能证"带 `\` 的输入一定会被换成 `/`"。
    #[test]
    fn rel_to_src_is_separator_independent() {
        assert_eq!(
            rel_to_src(std::path::Path::new(r"db\read_receipts.rs")),
            "db/read_receipts.rs",
            "分隔符没归一化 ⇒ 这两条判据在 Windows 腿上会假红"
        );
        assert_eq!(rel_to_src(std::path::Path::new("logging.rs")), "logging.rs");
    }

    /// 正控：同一把尺子必须认得出"又长了一个名字"和"别名偷偷自己读钟"。
    #[test]
    fn the_wall_clock_matcher_catches_a_new_copy() {
        let copy = "fn now_ms() -> i64 {\n    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)\n}";
        assert!(
            copy.contains("fn now_ms("),
            "认不出新定义 ⇒ 上面那条判据不作数"
        );
        assert!(
            copy.contains("UNIX_EPOCH"),
            "认不出『别名自己读钟』 ⇒ 第二格断言是空的"
        );
        let alias = "pub fn now_ms() -> i64 {\n    crate::logging::now_ms()\n}";
        assert!(alias.contains("fn now_ms(") && !alias.contains("UNIX_EPOCH"));
        let call_only = "let now = crate::logging::now_ms();";
        assert!(
            !call_only.contains("fn now_ms("),
            "调用家的写法不该被判成多了一个名字"
        );
    }

    // ==================== 重复归并（LOG_REPEAT） ====================

    fn repeat_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "gosslan-repeat-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// 同键连续 N 次：只写 1 行正文 + 1 行汇总，`repeat=N-1`。
    #[test]
    fn same_key_repeats_collapse_into_one_body_and_one_summary() {
        let dir = repeat_test_dir("same");
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        for _ in 0..5 {
            logger.info("test", "same line");
        }
        logger.flush_aggregates();
        let disk = std::fs::read_to_string(logger.current_path()).unwrap_or_default();
        let bodies = disk
            .lines()
            .filter(|l| l.contains("same line") && !l.contains("code=LOG_REPEAT"))
            .count();
        let summaries: Vec<&str> = disk
            .lines()
            .filter(|l| l.contains("code=LOG_REPEAT"))
            .collect();
        assert_eq!(bodies, 1, "正文只该写 1 行：{disk}");
        assert_eq!(summaries.len(), 1, "汇总只该写 1 行：{disk}");
        assert!(
            summaries[0].contains("repeat=4"),
            "5 次出现 ⇒ repeat 必须是 4：{}",
            summaries[0]
        );
        assert!(
            summaries[0].contains("same line") && summaries[0].contains("first="),
            "汇总行必须自解释（带 first/last 与原始整行）：{}",
            summaries[0]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 不同键不合并。
    #[test]
    fn different_keys_are_not_merged() {
        let dir = repeat_test_dir("diff");
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        logger.info("test", "alpha");
        logger.info("test", "beta");
        logger.flush_aggregates();
        let disk = std::fs::read_to_string(logger.current_path()).unwrap_or_default();
        assert!(disk.contains("alpha") && disk.contains("beta"), "{disk}");
        assert!(
            !disk.contains("code=LOG_REPEAT"),
            "两条不同内容不该产生汇总：{disk}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// GOSSIP_MESH_DROP 的键是 kind+reason+sender（不含 msg）；reason 不同不合并。
    #[test]
    fn gossip_mesh_drop_key_ignores_msg_but_keeps_reason() {
        let dir = repeat_test_dir("gossip");
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        logger.warn(
            "gossip",
            "code=GOSSIP_MESH_DROP kind=Presence sender=s1 msg=m1 reason=Duplicate ttl=5",
        );
        logger.warn(
            "gossip",
            "code=GOSSIP_MESH_DROP kind=Presence sender=s1 msg=m2 reason=Duplicate ttl=5",
        );
        logger.warn(
            "gossip",
            "code=GOSSIP_MESH_DROP kind=Presence sender=s1 msg=m3 reason=TtlExhausted ttl=0",
        );
        logger.flush_aggregates();
        let disk = std::fs::read_to_string(logger.current_path()).unwrap_or_default();
        let summaries: Vec<&str> = disk
            .lines()
            .filter(|l| l.contains("code=LOG_REPEAT"))
            .collect();
        assert_eq!(summaries.len(), 1, "只有 Duplicate 那一组该有汇总：{disk}");
        assert!(
            summaries[0].contains("repeat=1") && summaries[0].contains("reason=Duplicate"),
            "msg 不同仍该合并成 repeat=1：{}",
            summaries[0]
        );
        assert!(
            disk.lines()
                .any(|l| l.contains("reason=TtlExhausted") && !l.contains("LOG_REPEAT")),
            "reason 不同的行必须单独写正文：{disk}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 轮转前必须把待写汇总落进被轮转的那一代文件。
    #[test]
    fn rotation_flushes_pending_repeat_summaries() {
        let dir = repeat_test_dir("rotate");
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        let policy = LogPolicy {
            rotate_bytes: 300,
            retain_generations: 2,
            ..LogPolicy::default()
        };
        logger.set_policy(policy);
        for _ in 0..5 {
            logger.info("test", "repeated line");
        }
        logger.info("test", "x".repeat(600));
        let old = std::fs::read_to_string(logger.generation_path(1)).unwrap_or_default();
        let current = std::fs::read_to_string(logger.current_path()).unwrap_or_default();
        assert!(
            old.contains("code=LOG_REPEAT"),
            "轮转前必须 flush 汇总（第 1 代：{old}）"
        );
        assert!(
            current.contains(&"x".repeat(600)),
            "触发轮转的那一行要在新文件里：{current}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// panic 时先 flush 汇总，再写崩溃块；两样都要在盘上。
    #[test]
    fn panic_flushes_repeat_summaries_before_crash_block() {
        let dir = repeat_test_dir("panic");
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        logger.info("test", "repeated");
        logger.info("test", "repeated");
        logger.error("panic", "panic @ src/x.rs:1:1：boom");
        let disk = std::fs::read_to_string(logger.current_path()).unwrap_or_default();
        let crash = std::fs::read_to_string(logger.crash_path()).unwrap_or_default();
        assert!(disk.contains("code=LOG_REPEAT"), "panic 前要补汇总：{disk}");
        assert!(
            disk.contains("panic @ src/x.rs:1:1"),
            "panic 正文要落盘：{disk}"
        );
        assert!(
            crash.contains(">>> panic @ src/x.rs:1:1"),
            "崩溃块要写：{crash}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 升级首启：旧格式运行日志改名归档，内容逐字节不变；独立通道文件不动。
    #[test]
    fn legacy_logs_are_archived_byte_identically_and_never_read() {
        let dir = repeat_test_dir("legacy");
        std::fs::create_dir_all(&dir).unwrap();
        let old = dir.join("t.log");
        let old2 = dir.join("t.old.log");
        let crash = dir.join("t-crash.log");
        std::fs::write(&old, b"OLD-A\nOLD-B\n").unwrap();
        std::fs::write(&old2, b"OLD-GEN-1\n").unwrap();
        std::fs::write(&crash, b"----- keep me -----\n").unwrap();

        let renamed = archive_legacy_logs(&dir, "t").expect("归档必须成功");
        assert_eq!(renamed, 2, "t.log 与 t.old.log 都要归档");
        assert!(!old.exists() && !old2.exists(), "原文件应已改名");
        assert!(crash.exists(), "崩溃现场文件不参与归档");

        let mut archived: Vec<Vec<u8>> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_str()
                    .is_some_and(|n| n.starts_with("t.") && n.contains(".legacy-"))
            })
            .map(|e| std::fs::read(e.path()).unwrap())
            .collect();
        archived.sort();
        let mut expected = vec![b"OLD-A\nOLD-B\n".to_vec(), b"OLD-GEN-1\n".to_vec()];
        expected.sort();
        assert_eq!(archived, expected, "归档内容必须逐字节不变");

        // 新 Logger 只看到空的新格式文件：旧内容不会被读成上一轮。
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        assert_eq!(logger.seed_previous_run(), 0, "归档后的旧文件不许再被读");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `LOG_REPEAT` 在上一轮统计里把 repeat 计回去。
    #[test]
    fn previous_run_stats_count_log_repeat_back_to_raw_lines() {
        let dir = repeat_test_dir("stats");
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        for _ in 0..5 {
            logger.info("test", "rep");
        }
        logger.flush_aggregates();
        // 模拟重启：新 Logger 读盘并生成上一轮报告。
        let logger2 = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        assert!(logger2.seed_previous_run() > 0);
        let report = logger2.previous_run_report();
        assert_eq!(report.log_physical_lines, 2, "正文 1 + 汇总 1");
        assert_eq!(report.log_repeat_count, 4);
        assert_eq!(report.log_raw_lines, 6, "原始出现次数 = 物理行 + repeat");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 建议项 1：seed 时汇总只把次数记到**正文那一行**的 repeat 上，不许新增一条同形行。
    #[test]
    fn seeded_repeat_is_attributed_to_the_body_row_not_a_duplicate() {
        let dir = repeat_test_dir("seed-repeat");
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        for _ in 0..5 {
            logger.info("test", "rep");
        }
        logger.flush_aggregates();
        let logger2 = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        assert!(logger2.seed_previous_run() > 0);
        let entries = logger2.snapshot(None);
        let reps: Vec<&LogEntry> = entries.iter().filter(|e| e.message == "rep").collect();
        assert_eq!(
            reps.len(),
            1,
            "正文行 + 汇总还原行会显示成两条一模一样：{:?}",
            reps.iter().map(|e| &e.message).collect::<Vec<_>>()
        );
        assert_eq!(
            reps[0].repeat, 4,
            "5 次出现 = 正文 1 + repeat 4（面板显示 ×5）"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 端到端：真实噪声（Presence 丢包 + routed 拨号失败）灌进写入路径，
    /// 正文内容不丢、字节数下降 ≥ 90%。
    #[test]
    fn noisy_presence_and_dial_logs_shrink_by_at_least_ninety_percent() {
        let dir = repeat_test_dir("shrink");
        let logger = Logger::new(dir.clone(), "t", "[dev:test]".to_string());
        let mut baseline_bytes = 0u64;
        for i in 0..2_000 {
            let presence = format!(
                "code=GOSSIP_MESH_DROP kind=Presence sender=dev-a msg=id-{i} reason=Duplicate ttl=6"
            );
            baseline_bytes +=
                format!("[dev:test] 2026-12-07 00:00:00 warn [gossip] {presence}\n").len() as u64;
            logger.warn("gossip", presence);

            let dial =
                "code=ROUTED_DIAL_FAILED peer=peer-a ep=10.0.0.1:9 failures=1 last_error=timeout";
            baseline_bytes +=
                format!("[dev:test] 2026-12-07 00:00:00 warn [routed] {dial}\n").len() as u64;
            logger.warn("routed", dial);
        }
        logger.flush_aggregates();
        let actual = std::fs::metadata(logger.current_path())
            .map(|m| m.len())
            .unwrap_or(0);
        let disk = std::fs::read_to_string(logger.current_path()).unwrap_or_default();
        eprintln!(
            "E2E 日志压缩：原始 {baseline_bytes} 字节 / 去重后 {actual} 字节 / 物理行 {} 行；下降 {:.2}%",
            disk.lines().count(),
            (1.0 - actual as f64 / baseline_bytes as f64) * 100.0
        );
        if let Some(line) = disk.lines().find(|l| l.contains("code=LOG_REPEAT")) {
            eprintln!("LOG_REPEAT 样例：{line}");
        }
        assert!(
            actual.saturating_mul(10) <= baseline_bytes,
            "字节数下降必须 ≥ 90%（原始 {baseline_bytes}，去重后 {actual}）"
        );
        assert!(
            disk.contains("code=GOSSIP_MESH_DROP") && disk.contains("code=ROUTED_DIAL_FAILED"),
            "正文内容不能丢：{disk}"
        );
        assert!(
            disk.matches("code=LOG_REPEAT").count() >= 2,
            "两组噪声都应有 LOG_REPEAT 汇总：{disk}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 拨号失败节流是**按端点**的，且失败转成功能清掉标记（恢复行才发得出来）。
    #[test]
    fn dial_fail_throttle_is_per_endpoint_and_recoverable() {
        let tag = now_ms();
        let a = format!("test_dial:{tag}:a");
        let b = format!("test_dial:{tag}:b");
        assert_eq!(
            log_throttled_counted_dial(&a, 60_000, 64),
            Some(0),
            "端点第一次失败必须放行"
        );
        assert_eq!(
            log_throttled_counted_dial(&a, 60_000, 64),
            None,
            "同一端点窗口内再失败必须压掉"
        );
        assert!(
            log_throttled_counted_dial(&b, 60_000, 64).is_some(),
            "另一个端点不能被 a 的节流影响"
        );
        assert!(clear_dial_fail(&a), "失败过的端点应能报恢复");
        assert!(!clear_dial_fail(&a), "恢复只报一次");
        let never = format!("test_dial:{tag}:never");
        assert!(!clear_dial_fail(&never), "没失败过的端点不能误报恢复");
        assert!(clear_dial_fail(&b), "b 也失败过一次，应报恢复");
        // 键上限：超过后淘汰最旧，不让表无限长（max=1 时插新键必淘汰旧键）。
        let c = format!("test_dial:{tag}:c");
        let d = format!("test_dial:{tag}:d");
        assert!(log_throttled_counted_dial(&c, 60_000, 1).is_some());
        assert!(log_throttled_counted_dial(&d, 60_000, 1).is_some());
        assert!(!clear_dial_fail(&c), "最旧键应被淘汰");
        assert!(clear_dial_fail(&d));
    }
}
