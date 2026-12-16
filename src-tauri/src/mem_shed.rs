//! 低内存分级减负 + 救命内存预留 + 崩前自重启。
//!
//! ## 为什么需要它
//! `mem_diag.rs` 早就有了「系统还能提交多少」这条读数，但 `COMMIT_LOW=1GiB` /
//! `COMMIT_PRESSURE=512MiB` 只打点、不做动作；等真到 512MiB，进程连 318 KB 都提交不了
//! （见 `mem_diag.rs` 模块头的两次现场），任何补救都来不及。本模块在**还有余量时**就按
//! 可用提交内存分档减载，并在三档给收尾留一块已经握在手里的 32 MB。
//!
//! ## 单一分档器
//! 所有阈值、确认时长、滞回都只活在本文件的 [`LoadShedConfig`] / [`LoadShedder`] 里。
//! 业务循环只调用本模块的语义化 helper（`*_enabled` / `scale_*`），不自己比较内存数值 ——
//! 否则同一条判据会散落成多份各自漂移的副本。
//!
//! ## 平台边界
//! 只有 Windows 的 `MemSample::sys_avail_commit` 是真正的「页文件提交余量」。其它平台
//! 即使 `mem_diag` 能给近似值，这里也**不接**（[`current_avail_commit`] 返回 `None`）⇒
//! 分档器保持观察档、不触发任何停用路径，行为与改造前逐字节一致。
//!
//! ## 分档（默认值；可从 settings 覆盖，缺失不写回）
//! | 档位 | 可用提交 | 动作 |
//! |---|---|---|
//! | 一档 | ≤ 4 GiB | 图片预览停开、BLE 后台扫描降频、gossip 重播间隔翻倍、诊断快照降频 |
//! | 二档 | ≤ 2 GiB | 停 gossip 重播、停诊断快照、拨号退避拉长、前端心跳降频 |
//! | 三档 | ≤ 1 GiB | 停非必要定时器、拒收新文件传输、释放预留、日志落盘 |
//!
//! 进档要连续满足阈值 `mem_shed_confirm_ms`（默认 30 s）；退档要高过**当前档阈值 + 1 GiB**
//! （默认滞回，可配），避免在阈值附近抖动。一档/二档只写日志；只有三档才提示用户。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::{Emitter as _, Manager as _};

use crate::state::AppState;

/// 1 MiB（设置表里用 MiB 表达，避免用户在设置里写一长串字节）。
const MIB: u64 = 1024 * 1024;

/// 预留的救命内存（字节）。启动时分配并**触页**，保证收尾写盘时这块是真实可用的。
pub const RESERVE_BYTES: usize = 32 * MIB as usize;

/// 采样节拍。30 s 确认在 5 s 粒度下最多晚 5 s，足够；再密只会白白采系统读数。
const SAMPLE_INTERVAL: Duration = Duration::from_secs(5);

/// 三档持续多久后允许自重启。
pub const TIER3_RESTART_AFTER: Duration = Duration::from_secs(60);
/// 「界面卡死」判据的基准值（三档 5 s 心跳 ⇒ 连续两个漏拍 = 10 s）。
///
/// 生产判据请用 [`tier3_hang_ms`]（按当前心跳周期推导），这个常量只保留给测试与
/// 三档默认口径的对照。
#[cfg(test)]
pub const TIER3_HANG_MS: i64 = 10_000;
/// 防重启风暴窗口：5 分钟内已经因内存压力自动重启过 ⇒ 不再重启。
pub const RESTART_STORM_WINDOW_MS: i64 = 5 * 60 * 1_000;

/// 设置键（snake_case，与 `db::get_setting` 同口径）。缺失时用默认值，**不写回表**。
pub const SETTING_TIER1_MIB: &str = "mem_shed_tier1_mib";
pub const SETTING_TIER2_MIB: &str = "mem_shed_tier2_mib";
pub const SETTING_TIER3_MIB: &str = "mem_shed_tier3_mib";
pub const SETTING_CONFIRM_MS: &str = "mem_shed_confirm_ms";
pub const SETTING_HYSTERESIS_MIB: &str = "mem_shed_hysteresis_mib";

/// 三档拒收文件传输的**明确文案**。不许静默失败：发送端收到 `FileReject`，本机日志与
/// 通知都带同一句可行动的话。
pub const TIER3_TRANSFER_REJECT_MESSAGE: &str = "系统内存严重不足，已暂停接收新的文件传输；请关闭部分程序释放内存后重试（MEM_TIER3_TRANSFER_REJECTED）";

/// 分档档位。`Observe` 是默认档：正常内存、以及所有拿不到读数的平台。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum LoadShedLevel {
    Observe = 0,
    Tier1 = 1,
    Tier2 = 2,
    Tier3 = 3,
}

impl LoadShedLevel {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Tier1,
            2 => Self::Tier2,
            3 => Self::Tier3,
            _ => Self::Observe,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Observe => "observe",
            Self::Tier1 => "tier1",
            Self::Tier2 => "tier2",
            Self::Tier3 => "tier3",
        }
    }

    fn threshold_bytes(self, cfg: &LoadShedConfig) -> Option<u64> {
        match self {
            Self::Observe => None,
            Self::Tier1 => Some(cfg.tier1_bytes),
            Self::Tier2 => Some(cfg.tier2_bytes),
            Self::Tier3 => Some(cfg.tier3_bytes),
        }
    }
}

/// 分档阈值。默认：一档 4 GiB、二档 2 GiB、三档 1 GiB；确认 30 s；滞回 1 GiB。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadShedConfig {
    pub tier1_bytes: u64,
    pub tier2_bytes: u64,
    pub tier3_bytes: u64,
    pub confirm: Duration,
    pub hysteresis_bytes: u64,
}

impl Default for LoadShedConfig {
    fn default() -> Self {
        Self {
            tier1_bytes: 4 * 1024 * MIB,
            tier2_bytes: 2 * 1024 * MIB,
            tier3_bytes: 1024 * MIB,
            confirm: Duration::from_secs(30),
            hysteresis_bytes: 1024 * MIB,
        }
    }
}

impl LoadShedConfig {
    /// 从设置读取。`lookup` 返回 `None`（键不存在/读失败）就用默认值；
    /// **绝不在这里写回设置表**（用户明确要求）。
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Self {
        let mib = |key: &str, default_mib: u64| -> u64 {
            lookup(key)
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(|n| n.saturating_mul(MIB))
                .unwrap_or_else(|| default_mib.saturating_mul(MIB))
        };
        let confirm_ms = lookup(SETTING_CONFIRM_MS)
            .and_then(|v| v.trim().parse::<u64>().ok())
            .unwrap_or(30_000);
        let mut cfg = Self {
            tier1_bytes: mib(SETTING_TIER1_MIB, 4096),
            tier2_bytes: mib(SETTING_TIER2_MIB, 2048),
            tier3_bytes: mib(SETTING_TIER3_MIB, 1024),
            confirm: Duration::from_millis(confirm_ms),
            hysteresis_bytes: mib(SETTING_HYSTERESIS_MIB, 1024),
        };
        // 脏配置（档位反了）会让"越深越紧"的语义消失。这里按档位单调化：
        // 一档 ≥ 二档 ≥ 三档。只影响本次读到的配置，不写回。
        cfg.tier2_bytes = cfg.tier2_bytes.max(cfg.tier3_bytes);
        cfg.tier1_bytes = cfg.tier1_bytes.max(cfg.tier2_bytes);
        cfg
    }
}

/// 一次档位切换。只在真的发生时返回。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Transition {
    pub from: LoadShedLevel,
    pub to: LoadShedLevel,
    pub avail_commit: Option<u64>,
}

/// **唯一**的分档状态机。`tick` 接收注入的时间与可用提交读数（测试直接传假值）。
pub struct LoadShedder {
    level: LoadShedLevel,
    /// 正在确认的更深档位：(目标, 起点)。
    pending: Option<(LoadShedLevel, Instant)>,
}

impl Default for LoadShedder {
    fn default() -> Self {
        Self::new()
    }
}

impl LoadShedder {
    pub fn new() -> Self {
        Self {
            level: LoadShedLevel::Observe,
            pending: None,
        }
    }

    pub fn level(&self) -> LoadShedLevel {
        self.level
    }

    /// 推进一拍。返回 `Some` 表示档位真的变了。
    ///
    /// - `avail_commit = None`：没有读数（非 Windows / 采样失败）⇒ **保持当前档不动**。
    ///   非 Windows 从启动起就一直是 `Observe`，因此不触发任何停用路径。
    pub fn tick(
        &mut self,
        now: Instant,
        avail_commit: Option<u64>,
        cfg: &LoadShedConfig,
    ) -> Option<Transition> {
        let avail = avail_commit?;
        let current = self.level;

        // 当前读数对应的"最深候选档"。
        let candidate = if avail <= cfg.tier3_bytes {
            Some(LoadShedLevel::Tier3)
        } else if avail <= cfg.tier2_bytes {
            Some(LoadShedLevel::Tier2)
        } else if avail <= cfg.tier1_bytes {
            Some(LoadShedLevel::Tier1)
        } else {
            None
        };

        if let Some(target) = candidate {
            if target > current {
                // 进档：必须连续确认。目标变化（例如从"等一档"变成"等三档"）时重新计时 ——
                // 更深的档位要用更严的阈值重新连续满足，保守方向。
                match self.pending {
                    Some((p, since)) if p == target => {
                        if now.duration_since(since) >= cfg.confirm {
                            self.pending = None;
                            self.level = target;
                            return Some(Transition {
                                from: current,
                                to: target,
                                avail_commit,
                            });
                        }
                    }
                    _ => self.pending = Some((target, now)),
                }
                return None;
            }
        }

        // 没有进档候选（或候选不深于当前档）⇒ 尝试退档，带滞回。
        self.pending = None;
        let mut next = current;
        while let Some(threshold) = next.threshold_bytes(cfg) {
            if avail > threshold.saturating_add(cfg.hysteresis_bytes) {
                next = LoadShedLevel::from_u8(next as u8 - 1);
            } else {
                break;
            }
        }
        if next != current {
            self.level = next;
            return Some(Transition {
                from: current,
                to: next,
                avail_commit,
            });
        }
        None
    }
}

/// 切换时要做的动作。测试用记录桩，生产实现见 [`ProdHooks`]。
pub trait ShedHooks {
    /// 任何档位切换都会调用（一档/二档只在这里留日志）。
    fn apply(&self, from: LoadShedLevel, to: LoadShedLevel, avail_commit: Option<u64>);
    /// 只在**进入**三档时调用一次。
    fn notify_user(&self, message: &str);
}

/// 分档器 + 动作。把"判"与"做"分开，测试才能证明观察档**一条停用路径都没调**。
pub struct LoadShedController<H: ShedHooks> {
    shedder: LoadShedder,
    hooks: H,
}

impl<H: ShedHooks> LoadShedController<H> {
    pub fn new(hooks: H) -> Self {
        Self {
            shedder: LoadShedder::new(),
            hooks,
        }
    }

    pub fn level(&self) -> LoadShedLevel {
        self.shedder.level()
    }

    pub fn tick(
        &mut self,
        now: Instant,
        avail_commit: Option<u64>,
        cfg: &LoadShedConfig,
    ) -> Option<Transition> {
        let t = self.shedder.tick(now, avail_commit, cfg)?;
        self.hooks.apply(t.from, t.to, t.avail_commit);
        if t.to == LoadShedLevel::Tier3 && t.from < LoadShedLevel::Tier3 {
            self.hooks.notify_user(&tier3_notice(true));
        }
        Some(t)
    }
}

/// 救命内存：启动时分配 32 MB 并触页，三档时**只释放一次**。
pub struct ReservedMemory {
    inner: Mutex<Option<Vec<u8>>>,
    released: AtomicBool,
}

impl ReservedMemory {
    pub const fn new() -> Self {
        Self {
            inner: Mutex::new(None),
            released: AtomicBool::new(false),
        }
    }

    /// 幂等：已经预留/已经释放过都不会再分配。
    pub fn reserve(&self) {
        if self.released.load(Ordering::SeqCst) {
            return;
        }
        let mut slot = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return;
        }
        let mut bytes = vec![0u8; RESERVE_BYTES];
        // 触页：只拿到虚拟地址不算"救命"，真正写一遍才会占住提交电荷。
        for page in bytes.chunks_mut(4096) {
            page[0] = 0;
        }
        *slot = Some(bytes);
    }

    /// 释放一次，返回本次是否真的释放了。第二次调用返回 `false`。
    pub fn release(&self) -> bool {
        if self.released.swap(true, Ordering::SeqCst) {
            return false;
        }
        let taken = self.inner.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(taken);
        true
    }

    #[cfg(test)]
    pub fn is_reserved(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }
}

impl Default for ReservedMemory {
    fn default() -> Self {
        Self::new()
    }
}

static GLOBAL_RESERVE: ReservedMemory = ReservedMemory::new();
static LEVEL: AtomicU8 = AtomicU8::new(LoadShedLevel::Observe as u8);
static STARTED: AtomicBool = AtomicBool::new(false);
/// 本次进程是否已经发起过"因内存压力"的重启。只允许一次，防重复线程。
static RESTART_ISSUED: AtomicBool = AtomicBool::new(false);

/// 启动时调用（幂等）。
pub fn reserve_on_startup() {
    GLOBAL_RESERVE.reserve();
}

/// 三档时调用；返回是否真的释放（只有第一次为真）。
pub fn release_reserve_once() -> bool {
    GLOBAL_RESERVE.release()
}

/// 当前档位（业务循环只读这个）。
pub fn level() -> LoadShedLevel {
    LoadShedLevel::from_u8(LEVEL.load(Ordering::SeqCst))
}

fn publish_level(level: LoadShedLevel) {
    LEVEL.store(level as u8, Ordering::SeqCst);
}

/// 前端心跳周期：二档起降到 5 s，退出到一档/观察档必须恢复 1 s。
///
/// 这是**唯一**判据，前端 `src/utils/heartbeatPacing.ts` 与看门狗的阈值推导都读它
/// （后端另有 [`heartbeat_interval_ms`] 读当前档位）。两边各写一份就会在退出档时
/// 一边恢复、一边仍按 5 s 判停摆。
pub fn heartbeat_interval_for(level: LoadShedLevel) -> i64 {
    if level >= LoadShedLevel::Tier2 {
        5_000
    } else {
        1_000
    }
}

/// 当前档位下前端实际使用的心跳周期（ms）。看门狗按它推导 stale / notify 阈值。
pub fn heartbeat_interval_ms() -> i64 {
    heartbeat_interval_for(level())
}

/// 三档期间「界面卡死」的判据：**连续两个漏拍**（2 × 当前心跳周期）。
///
/// 旧实现固定 10 s，与二档 5 s 心跳、三档退出后的 1 s 心跳都对不上。现在按周期推导：
/// 三档周期 5 s ⇒ 10 s（与三档默认口径同值）；任何周期下都要求至少漏两拍。
pub fn tier3_hang_ms() -> i64 {
    tier3_hang_for(level())
}

/// 指定档位下的三档卡死判据（纯函数：`Tier3Watch` 直接用入参档位推导，不读全局，
/// 单测才能显式控制周期）。
pub fn tier3_hang_for(level: LoadShedLevel) -> i64 {
    2 * heartbeat_interval_for(level)
}

// ---------------- 业务侧语义化 helper（唯一判据都在这里） ----------------

/// 图片预览停用时的用户可见文案（`open_image_preview` 必须把它作为 `Err` 返回）：
/// 前端 catch 据此回退覆盖层；没有覆盖层的文档会 toast 出来，不能"点了没反应"。
pub const IMAGE_PREVIEW_PAUSED_MESSAGE: &str =
    "内存不足，图片预览已暂停；请关闭部分程序释放内存后重试（MEM_SHED_IMAGE_PREVIEW_PAUSED）";

/// 图片预览闸门：停用时返回 `Err`（而不是静默 `Ok(())`）。
/// 只有桌面端有预览窗口；移动端没有调用点，不能因此判定为死代码。
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn image_preview_gate(level: LoadShedLevel) -> Result<(), String> {
    if level < LoadShedLevel::Tier1 {
        Ok(())
    } else {
        Err(IMAGE_PREVIEW_PAUSED_MESSAGE.to_string())
    }
}

/// 诊断快照是否继续采（二档起停）。
pub fn diagnostics_enabled() -> bool {
    level() < LoadShedLevel::Tier2
}

/// 一档把诊断周期翻倍；二档起由 [`diagnostics_enabled`] 直接跳过。
pub fn scale_diag_interval_secs(base: u64) -> u64 {
    if level() >= LoadShedLevel::Tier1 {
        base.saturating_mul(2)
    } else {
        base
    }
}

/// BLE 扫描周期缩放：一档 2×，三档 10×（等同停掉后台扫描；用户主动触发仍会立刻扫）。
///
/// 唯一调用点在 `network/ble/central.rs` ⇒ **只有 `feature = "bluetooth"` 打开时才有调用点**。
/// 默认构建（`cargo run` / `cargo check` 不带该 feature）里它们是死代码，编译器会报
/// `never used` ⇒ allow 按 **feature** 门控。
///
/// ⚠️ 旧注释写的「BLE 只在桌面端编译，移动端保留纯函数以便跨平台测试」**已经不成立**：
/// Android 同样编译 BLE（`network/ble.rs` 的 android peripheral + `transport/ble_android.rs`），
/// 且全仓**没有任何测试引用这两个函数**（保留它们不是为了测试）。按平台门控会让
/// 「桌面 + 未开蓝牙」这一档永远红 ⇒ 那才是 2026-12-16 用户本地 `cargo run` 看到的两条警告。
#[cfg_attr(not(feature = "bluetooth"), allow(dead_code))]
pub fn scale_ble_scan_interval(base: Duration) -> Duration {
    match level() {
        LoadShedLevel::Observe => base,
        LoadShedLevel::Tier1 | LoadShedLevel::Tier2 => base.saturating_mul(2),
        LoadShedLevel::Tier3 => base.saturating_mul(10),
    }
}

/// gossip 重播是否还允许（二档起停）。
pub fn gossip_replay_enabled() -> bool {
    level() < LoadShedLevel::Tier2
}

/// gossip 重播间隔：一档翻倍，二档起已停。
pub fn gossip_replay_interval_ms(base: i64) -> i64 {
    if level() >= LoadShedLevel::Tier1 {
        base.saturating_mul(2)
    } else {
        base
    }
}

/// 拨号重试退避缩放：二档起拉长 2×（三档 3×）。
///
/// 唯一调用点在 `network/ble/central.rs` ⇒ 与 [`scale_ble_scan_interval`] 同一条理由：
/// 按 `feature = "bluetooth"` 门控 allow，不开该 feature 的本地构建不报死代码。
#[cfg_attr(not(feature = "bluetooth"), allow(dead_code))]
pub fn scale_dial_backoff_ms(base: i64) -> i64 {
    match level() {
        LoadShedLevel::Observe | LoadShedLevel::Tier1 => base,
        LoadShedLevel::Tier2 => base.saturating_mul(2),
        LoadShedLevel::Tier3 => base.saturating_mul(3),
    }
}

/// 新文件传输是否还能接收（三档拒收）。
pub fn transfer_allowed(level: LoadShedLevel) -> bool {
    level < LoadShedLevel::Tier3
}

/// 生产代码用的当前判据。
pub fn accepting_new_transfers() -> bool {
    transfer_allowed(level())
}

/// 三档提示文案（中/英各一句，只有三档会发）。
pub fn tier3_notice(is_zh: bool) -> String {
    if is_zh {
        "内存严重不足：已暂停刷新与图片预览，并停止接收新文件。请关闭部分程序释放内存。".to_string()
    } else {
        "Low memory: previews and refresh are paused and new files are rejected. \
         Please close some programs to free memory."
            .to_string()
    }
}

// ---------------- 崩前自重启 ----------------

/// 三档持续 60 s 或三档期间卡死超过既有阈值 ⇒ 触发一次。
pub struct Tier3Watch {
    since: Option<Instant>,
    issued: bool,
}

impl Default for Tier3Watch {
    fn default() -> Self {
        Self::new()
    }
}

impl Tier3Watch {
    pub fn new() -> Self {
        Self {
            since: None,
            issued: false,
        }
    }

    /// 返回 `Some(reason)` 表示本拍应该尝试自重启（是否真的重启还要过风暴闸）。
    pub fn tick(
        &mut self,
        now: Instant,
        level: LoadShedLevel,
        hang_ms: i64,
    ) -> Option<&'static str> {
        if level != LoadShedLevel::Tier3 {
            self.since = None;
            return None;
        }
        let since = *self.since.get_or_insert(now);
        if self.issued {
            return None;
        }
        if now.duration_since(since) >= TIER3_RESTART_AFTER {
            self.issued = true;
            return Some("tier3_60s");
        }
        if hang_ms >= tier3_hang_for(level) {
            self.issued = true;
            return Some("tier3_hang");
        }
        None
    }
}

/// 自动重启是否被允许：`last_ms` 是上一次"因内存压力自动重启"的时间戳。
pub fn auto_restart_allowed(last_ms: Option<i64>, now_ms: i64) -> bool {
    match last_ms {
        Some(last) => now_ms.saturating_sub(last) >= RESTART_STORM_WINDOW_MS,
        None => true,
    }
}

/// 重启标记：一行 epoch 毫秒。跨重启保留，用来识别风暴。
pub fn read_restart_marker(path: &Path) -> Option<i64> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<i64>().ok())
}

pub fn write_restart_marker(path: &Path, now_ms: i64) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format!("{now_ms}\n"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartOutcome {
    Restarted,
    SuppressedByStorm,
    AlreadyIssued,
}

/// 是否真的发起了重启。同一次进程只允许发起一次。
pub fn auto_restart_if_allowed<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    state: &Arc<AppState>,
    reason: &str,
) -> RestartOutcome {
    if RESTART_ISSUED.swap(true, Ordering::SeqCst) {
        return RestartOutcome::AlreadyIssued;
    }
    let now = crate::logging::now_ms();
    let marker = restart_marker_path(app);
    let last = read_restart_marker(&marker);
    if !auto_restart_allowed(last, now) {
        let line = format!(
            "code=MEM_AUTO_RESTART_SUPPRESSED reason=storm window_ms={} last_ms={}",
            RESTART_STORM_WINDOW_MS,
            last.unwrap_or(-1)
        );
        state.logger.warn("runtime", line.clone());
        crate::logging::crash_note(&format!(">>> {line} ⇒ 保持三档降载硬扛"));
        return RestartOutcome::SuppressedByStorm;
    }
    if let Err(e) = write_restart_marker(&marker, now) {
        // 标记写不进去不阻止这一次重启，但必须留痕：下一次可能因此失去风暴判据。
        state
            .logger
            .warn("runtime", format!("code=MEM_RESTART_MARKER_FAILED err={e}"));
    }
    state
        .logger
        .warn("runtime", format!("code=MEM_AUTO_RESTART reason={reason}"));
    crate::logging::crash_note(&format!(
        ">>> code=MEM_AUTO_RESTART reason={reason} ⇒ 保存状态并自我重启"
    ));
    crate::restart::request_restart(app);
    RestartOutcome::Restarted
}

fn restart_marker_path<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> PathBuf {
    app.path()
        .app_data_dir()
        .map(|d| d.join("mem-shed-restart.marker"))
        .unwrap_or_else(|_| std::env::temp_dir().join("gosslan-mem-shed-restart.marker"))
}

/// 只有 Windows 接真实读数；其它平台返回 `None` ⇒ 分档器永远停在观察档。
#[cfg(target_os = "windows")]
fn current_avail_commit() -> Option<u64> {
    crate::mem_diag::sample_cheap().sys_avail_commit
}

#[cfg(not(target_os = "windows"))]
fn current_avail_commit() -> Option<u64> {
    None
}

fn avail_text(avail: Option<u64>) -> String {
    match avail {
        Some(b) => format!("{}MiB", b / MIB),
        None => "-".to_string(),
    }
}

/// 生产动作：写日志、发三档提示、释放预留、把日志落盘。
struct ProdHooks {
    app: tauri::AppHandle,
    state: Arc<AppState>,
}

impl ShedHooks for ProdHooks {
    fn apply(&self, from: LoadShedLevel, to: LoadShedLevel, avail_commit: Option<u64>) {
        publish_level(to);
        let line = format!(
            "code=MEM_SHED from={} to={} avail_commit={}",
            from.as_str(),
            to.as_str(),
            avail_text(avail_commit)
        );
        if to > from {
            self.state.logger.warn("runtime", line.clone());
        } else {
            self.state.logger.info("runtime", line.clone());
        }
        crate::logging::crash_note(&format!(">>> {line}"));
        let entering_tier3 = to == LoadShedLevel::Tier3 && from < LoadShedLevel::Tier3;
        // 每次档位变化都发事件（含一/二档与退出档）：前端据此调整**或恢复**心跳周期；
        // 只发三档会让前端在退出档后永远停在 5 s（并在 3 s 阈值下被周期性误判停摆）。
        let _ = self.app.emit(
            "mem-shed",
            serde_json::json!({
                "level": to as u8,
                "message": if entering_tier3 { Some(tier3_notice(true)) } else { None },
            }),
        );
        if entering_tier3 {
            let released = release_reserve_once();
            self.state.logger.warn(
                "runtime",
                format!("code=MEM_SHED_RESERVE released={released}"),
            );
            self.state.logger.flush_to_disk();
        }
    }

    fn notify_user(&self, message: &str) {
        // 界面提示已由 `apply` 的 `mem-shed` 事件送达（前端据此 toast）；这里只做
        // 渲染层卡住时的系统通知兜底，避免同一档位发两次事件。
        let _ = crate::notifications::show_if_enabled(&self.state, "Gosslan", message);
    }
}

/// 启动分档器与三档自重启看护。重复调用无副作用（`finish_boot` 可能因重试再进一次）。
pub fn start(app: tauri::AppHandle, state: Arc<AppState>) {
    if STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    reserve_on_startup();
    let cfg = {
        let conn = state.db.lock().unwrap_or_else(|e| e.into_inner());
        LoadShedConfig::from_lookup(|key| crate::db::get_setting(&conn, key))
    };
    let _ = std::thread::Builder::new()
        .name("gosslan-mem-shed".to_string())
        .spawn(move || {
            let mut controller = LoadShedController::new(ProdHooks {
                app: app.clone(),
                state: state.clone(),
            });
            let mut watch = Tier3Watch::new();
            loop {
                std::thread::sleep(SAMPLE_INTERVAL);
                let now = Instant::now();
                controller.tick(now, current_avail_commit(), &cfg);
                if let Some(reason) = watch.tick(now, controller.level(), 0) {
                    let _ = auto_restart_if_allowed(&app, &state, reason);
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    fn cfg() -> LoadShedConfig {
        LoadShedConfig::default()
    }

    fn gib(n: u64) -> u64 {
        n * 1024 * MIB
    }

    #[derive(Default)]
    struct Recorder {
        applies: AtomicUsize,
        notifies: AtomicUsize,
        levels: Mutex<Vec<LoadShedLevel>>,
    }

    impl ShedHooks for Arc<Recorder> {
        fn apply(&self, _from: LoadShedLevel, to: LoadShedLevel, _avail_commit: Option<u64>) {
            self.applies.fetch_add(1, AtomicOrdering::SeqCst);
            self.levels
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(to);
        }

        fn notify_user(&self, _message: &str) {
            self.notifies.fetch_add(1, AtomicOrdering::SeqCst);
        }
    }

    /// 正常内存（8 GiB）连续走很多拍：观察档，一个动作都不许调。
    #[test]
    fn observe_at_normal_memory_calls_no_disable_path() {
        let rec = Arc::new(Recorder::default());
        let mut c = LoadShedController::new(rec.clone());
        let t0 = Instant::now();
        for i in 0..20 {
            assert_eq!(
                c.tick(t0 + Duration::from_secs(i * 5), Some(gib(8)), &cfg()),
                None
            );
        }
        assert_eq!(c.level(), LoadShedLevel::Observe);
        assert_eq!(rec.applies.load(AtomicOrdering::SeqCst), 0);
        assert_eq!(rec.notifies.load(AtomicOrdering::SeqCst), 0);
    }

    /// 非 Windows（或采样失败）没有读数：保持观察档、不动作。
    #[test]
    fn no_reading_keeps_observe_and_calls_nothing() {
        let rec = Arc::new(Recorder::default());
        let mut c = LoadShedController::new(rec.clone());
        let t0 = Instant::now();
        for i in 0..10 {
            assert_eq!(c.tick(t0 + Duration::from_secs(i * 5), None, &cfg()), None);
        }
        assert_eq!(c.level(), LoadShedLevel::Observe);
        assert_eq!(rec.applies.load(AtomicOrdering::SeqCst), 0);
    }

    /// 进档必须连续 30 s：29 s 不动，30 s 才进。
    #[test]
    fn tier_entry_needs_thirty_seconds_of_confirmation() {
        let rec = Arc::new(Recorder::default());
        let mut c = LoadShedController::new(rec.clone());
        let t0 = Instant::now();
        assert_eq!(c.tick(t0, Some(gib(3)), &cfg()), None);
        assert_eq!(
            c.tick(t0 + Duration::from_secs(29), Some(gib(3)), &cfg()),
            None
        );
        let tr = c
            .tick(t0 + Duration::from_secs(30), Some(gib(3)), &cfg())
            .expect("30 s 连续低水位必须进一档");
        assert_eq!(tr.from, LoadShedLevel::Observe);
        assert_eq!(tr.to, LoadShedLevel::Tier1);
        assert_eq!(rec.applies.load(AtomicOrdering::SeqCst), 1);
        assert_eq!(rec.notifies.load(AtomicOrdering::SeqCst), 0);
    }

    /// 一次跌到三档：确认期从三档阈值重新计时，然后直接进三档。
    #[test]
    fn deepest_tier_is_entered_directly_after_confirmation() {
        let mut s = LoadShedder::new();
        let t0 = Instant::now();
        assert_eq!(s.tick(t0, Some(gib(8)), &cfg()), None);
        assert_eq!(
            s.tick(t0 + Duration::from_secs(1), Some(gib(1) / 2), &cfg()),
            None
        );
        assert_eq!(
            s.tick(t0 + Duration::from_secs(31), Some(gib(1) / 2), &cfg()),
            Some(Transition {
                from: LoadShedLevel::Observe,
                to: LoadShedLevel::Tier3,
                avail_commit: Some(gib(1) / 2),
            })
        );
        assert_eq!(s.level(), LoadShedLevel::Tier3);
    }

    /// 退档滞回：一档阈值 4 GiB，必须 > 5 GiB 才退。
    #[test]
    fn exit_requires_one_gib_above_threshold() {
        let mut s = LoadShedder::new();
        let t0 = Instant::now();
        s.tick(t0, Some(gib(3)), &cfg());
        s.tick(t0 + Duration::from_secs(30), Some(gib(3)), &cfg());
        assert_eq!(s.level(), LoadShedLevel::Tier1);
        // 4 GiB + 1 GiB = 5 GiB：不满足"高于" ⇒ 不退。
        assert_eq!(
            s.tick(t0 + Duration::from_secs(31), Some(gib(5)), &cfg()),
            None
        );
        assert_eq!(s.level(), LoadShedLevel::Tier1);
        // 刚过 5 GiB ⇒ 退到观察档。
        assert_eq!(
            s.tick(t0 + Duration::from_secs(32), Some(gib(5) + 1), &cfg()),
            Some(Transition {
                from: LoadShedLevel::Tier1,
                to: LoadShedLevel::Observe,
                avail_commit: Some(gib(5) + 1),
            })
        );
    }

    /// 三档进、三档退（退到二档要 > 2 GiB，退到一档要 > 3 GiB，再 > 5 GiB 才观察）。
    #[test]
    fn tier3_enters_and_exits_through_the_ladder() {
        let mut s = LoadShedder::new();
        let t0 = Instant::now();
        s.tick(t0, Some(gib(1) / 2), &cfg());
        s.tick(t0 + Duration::from_secs(30), Some(gib(1) / 2), &cfg());
        assert_eq!(s.level(), LoadShedLevel::Tier3);
        // 1 GiB + 1 GiB = 2 GiB：不高于 ⇒ 留在三档。
        assert_eq!(
            s.tick(t0 + Duration::from_secs(31), Some(gib(2)), &cfg()),
            None
        );
        assert_eq!(s.level(), LoadShedLevel::Tier3);
        assert_eq!(
            s.tick(t0 + Duration::from_secs(32), Some(gib(2) + 1), &cfg()),
            Some(Transition {
                from: LoadShedLevel::Tier3,
                to: LoadShedLevel::Tier2,
                avail_commit: Some(gib(2) + 1),
            })
        );
        // 二档阈值 2 GiB + 1 GiB = 3 GiB。
        assert_eq!(
            s.tick(t0 + Duration::from_secs(33), Some(gib(3) + 1), &cfg()),
            Some(Transition {
                from: LoadShedLevel::Tier2,
                to: LoadShedLevel::Tier1,
                avail_commit: Some(gib(3) + 1),
            })
        );
        // 一档阈值 4 GiB + 1 GiB = 5 GiB。
        assert_eq!(
            s.tick(t0 + Duration::from_secs(34), Some(gib(5) + 1), &cfg()),
            Some(Transition {
                from: LoadShedLevel::Tier1,
                to: LoadShedLevel::Observe,
                avail_commit: Some(gib(5) + 1),
            })
        );
    }

    /// 只有进入三档才提示；一档、二档静默。
    #[test]
    fn only_tier3_notifies_the_user() {
        let rec = Arc::new(Recorder::default());
        let mut c = LoadShedController::new(rec.clone());
        let t0 = Instant::now();
        c.tick(t0, Some(gib(1) + gib(1) / 2), &cfg());
        c.tick(
            t0 + Duration::from_secs(30),
            Some(gib(1) + gib(1) / 2),
            &cfg(),
        );
        assert_eq!(c.level(), LoadShedLevel::Tier2);
        assert_eq!(rec.notifies.load(AtomicOrdering::SeqCst), 0);
        c.tick(t0 + Duration::from_secs(31), Some(gib(1) / 2), &cfg());
        c.tick(t0 + Duration::from_secs(61), Some(gib(1) / 2), &cfg());
        assert_eq!(c.level(), LoadShedLevel::Tier3);
        assert_eq!(rec.notifies.load(AtomicOrdering::SeqCst), 1);
        // 退档不再提示。
        c.tick(t0 + Duration::from_secs(62), Some(gib(2) + 1), &cfg());
        assert_eq!(c.level(), LoadShedLevel::Tier2);
        assert_eq!(rec.notifies.load(AtomicOrdering::SeqCst), 1);
    }

    /// 预留内存只释放一次。
    #[test]
    fn reserve_is_released_exactly_once() {
        let r = ReservedMemory::new();
        r.reserve();
        assert!(r.is_reserved());
        assert!(r.release(), "第一次释放必须成功");
        assert!(!r.is_reserved());
        assert!(!r.release(), "第二次释放必须被拒绝");
        // 释放后不再补分配。
        r.reserve();
        assert!(!r.is_reserved());
    }

    /// 三档持续 60 s 才自重启；之前不动。
    #[test]
    fn tier3_restarts_only_after_sixty_seconds() {
        let mut w = Tier3Watch::new();
        let t0 = Instant::now();
        assert_eq!(w.tick(t0, LoadShedLevel::Tier3, 0), None);
        assert_eq!(
            w.tick(t0 + Duration::from_secs(59), LoadShedLevel::Tier3, 0),
            None
        );
        assert_eq!(
            w.tick(t0 + Duration::from_secs(60), LoadShedLevel::Tier3, 0),
            Some("tier3_60s")
        );
        // 已发起过 ⇒ 不重复。
        assert_eq!(
            w.tick(t0 + Duration::from_secs(61), LoadShedLevel::Tier3, 0),
            None
        );
        // 落回观察档后重新计时。
        assert_eq!(
            w.tick(t0 + Duration::from_secs(62), LoadShedLevel::Observe, 0),
            None
        );
    }

    /// 三档期间界面卡死超过既有 10 s 阈值 ⇒ 自重启。
    #[test]
    fn tier3_hang_triggers_restart() {
        let mut w = Tier3Watch::new();
        let t0 = Instant::now();
        assert_eq!(w.tick(t0, LoadShedLevel::Tier3, 9_999), None);
        assert_eq!(
            w.tick(
                t0 + Duration::from_millis(1),
                LoadShedLevel::Tier3,
                TIER3_HANG_MS
            ),
            Some("tier3_hang")
        );
    }

    /// 防重启风暴：5 分钟内第二次不允许。
    #[test]
    fn restart_storm_suppresses_second_restart() {
        let now = 1_000_000_000i64;
        assert!(auto_restart_allowed(None, now));
        assert!(!auto_restart_allowed(Some(now - 1_000), now));
        assert!(!auto_restart_allowed(
            Some(now - RESTART_STORM_WINDOW_MS + 1),
            now
        ));
        assert!(auto_restart_allowed(
            Some(now - RESTART_STORM_WINDOW_MS),
            now
        ));
    }

    /// 标记文件是跨重启的唯一判据：写进去、读出来必须一致。
    #[test]
    fn restart_marker_roundtrip() {
        let path = std::env::temp_dir().join(format!(
            "gosslan-mem-shed-marker-{}-{}.txt",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        assert_eq!(read_restart_marker(&path), None);
        write_restart_marker(&path, 123_456).expect("写标记");
        assert_eq!(read_restart_marker(&path), Some(123_456));
        let _ = std::fs::remove_file(&path);
    }

    /// 三档拒收传输：判据与文案都必须是明确的。
    #[test]
    fn tier3_transfer_reject_is_explicit() {
        assert!(transfer_allowed(LoadShedLevel::Observe));
        assert!(transfer_allowed(LoadShedLevel::Tier1));
        assert!(transfer_allowed(LoadShedLevel::Tier2));
        assert!(!transfer_allowed(LoadShedLevel::Tier3));
        assert!(TIER3_TRANSFER_REJECT_MESSAGE.contains("内存"));
        assert!(TIER3_TRANSFER_REJECT_MESSAGE.contains("暂停接收"));
        assert!(TIER3_TRANSFER_REJECT_MESSAGE.contains("MEM_TIER3_TRANSFER_REJECTED"));
    }

    /// 心跳周期与三档卡死判据必须同源：退出档恢复 1 s，三档两个漏拍 = 10 s。
    #[test]
    fn heartbeat_interval_and_tier3_hang_share_one_rule() {
        assert_eq!(heartbeat_interval_for(LoadShedLevel::Observe), 1_000);
        assert_eq!(heartbeat_interval_for(LoadShedLevel::Tier1), 1_000);
        assert_eq!(heartbeat_interval_for(LoadShedLevel::Tier2), 5_000);
        assert_eq!(heartbeat_interval_for(LoadShedLevel::Tier3), 5_000);
        assert_eq!(
            heartbeat_interval_for(LoadShedLevel::Tier3) * 2,
            TIER3_HANG_MS,
            "三档卡死仍是「连续两个漏拍」；改心跳必须同步改这里"
        );
    }

    /// 图片预览停用必须回 `Err`（可见反馈），不能静默 `Ok(())`。
    #[test]
    fn image_preview_gate_returns_a_visible_error_when_paused() {
        assert!(image_preview_gate(LoadShedLevel::Observe).is_ok());
        let err = image_preview_gate(LoadShedLevel::Tier1).expect_err("一档起预览必须停用");
        assert!(err.contains("内存"), "{err}");
        assert!(err.contains("MEM_SHED_IMAGE_PREVIEW_PAUSED"), "{err}");
        assert!(image_preview_gate(LoadShedLevel::Tier3).is_err());
    }

    /// 档位变化事件必须在**每一次** transition 上发（含退出档），否则前端回不到 1 s。
    #[test]
    fn every_tier_transition_emits_to_the_frontend() {
        let src = include_str!("mem_shed.rs");
        // 必须锚到 impl：`fn apply` 在 trait 声明里也有一份（那里没有实现体）。
        let impl_at = src
            .find("impl ShedHooks for ProdHooks")
            .expect("缺 ProdHooks 实现");
        let start = src[impl_at..].find("fn apply(&self").expect("缺 apply") + impl_at;
        let end = src[start..].find("fn notify_user").expect("缺 notify_user") + start;
        let apply = &src[start..end];
        assert!(apply.contains("\"mem-shed\""), "档位变化没 emit");
        assert!(apply.contains("\"level\": to as u8"), "事件必须带目标档位");
        // 退出档同样走同一个 emit：不能把 emit 关在 `to > from` 分支里。
        assert!(
            !apply.contains("if to > from {\n            self.app.emit"),
            "emit 不能只覆盖进档"
        );
    }

    /// 设置读取：表里没有就用默认值；脏配置按档位单调化。
    #[test]
    fn config_uses_defaults_and_never_writes_back() {
        let cfg = LoadShedConfig::from_lookup(|_| None);
        assert_eq!(cfg.tier1_bytes, 4 * 1024 * MIB);
        assert_eq!(cfg.tier2_bytes, 2 * 1024 * MIB);
        assert_eq!(cfg.tier3_bytes, 1024 * MIB);
        assert_eq!(cfg.confirm, Duration::from_secs(30));
        assert_eq!(cfg.hysteresis_bytes, 1024 * MIB);

        let cfg = LoadShedConfig::from_lookup(|key| match key {
            SETTING_TIER1_MIB => Some("1024".into()),
            SETTING_TIER2_MIB => Some("4096".into()),
            SETTING_TIER3_MIB => Some("512".into()),
            SETTING_CONFIRM_MS => Some("5000".into()),
            SETTING_HYSTERESIS_MIB => Some("256".into()),
            _ => None,
        });
        // 一档 1 GiB < 二档 4 GiB 是脏配置 ⇒ 单调化成一档 = 二档。
        assert_eq!(cfg.tier1_bytes, 4096 * MIB);
        assert_eq!(cfg.tier2_bytes, 4096 * MIB);
        assert_eq!(cfg.tier3_bytes, 512 * MIB);
        assert_eq!(cfg.confirm, Duration::from_secs(5));
        assert_eq!(cfg.hysteresis_bytes, 256 * MIB);
    }
}
