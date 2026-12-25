//! 文件传输与共享目录服务。
//!
//! 传输流程（E2EE）：
//! - 发送方：`send_file_from_path` 为本 transfer 生成随机文件会话密钥，用接收方
//!   X25519 公钥 ECDH + AEAD 封装后随 `FileOffer` 发出；等待 `FileAccept`
//!   （oneshot 握手）后，以 256KB 分片**逐片加密**为 `FileChunk` 流式发送，最后 `FileDone`。
//! - 接收方：收到 `FileOffer` 后解封会话密钥（只有我能解开），自动接受，
//!   逐片解密写入 `.part` 临时文件，`FileDone` 时改名落盘。密文绝不落盘。
//! - 中继路径：中继节点只透传密文切片，不持有会话密钥、无法解密。

use std::collections::HashMap;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::{engine::general_purpose::STANDARD, Engine as _};
use tauri::Emitter;
use tokio::time::Duration;

use crate::crypto;
use crate::db;
use crate::logging::Logger;
use crate::network::transport::{
    clear_file_wire_progress_in, file_wire_chunks_at, file_wire_progress_at,
    resolve_effective_x25519, send_on_link, try_send,
};
use crate::protocol::{Message, ShareEntry, FILE_CHUNK};
use crate::state::{AppState, FileDoneInfo, FileFailedInfo, FileReceiver};

fn emit_failed(state: &AppState, transfer_id: &str, peer_id: &str, reason: impl Into<String>) {
    let _ = state.app.emit(
        "file-failed",
        &FileFailedInfo {
            transfer_id: transfer_id.to_string(),
            reason: reason.into(),
            peer_id: peer_id.to_string(),
        },
    );
}

/// 群文件终态事件补归属：调用方必须已经释放 DB 锁。
pub fn emit_group_file_activity(state: &AppState, transfer_id: &str) {
    let group_id = {
        let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
        db::get_group_file(&dbc, transfer_id).map(|f| f.group_id)
    };
    if let Some(group_id) = group_id {
        let _ = state.app.emit(
            "group-file-activity",
            &serde_json::json!({ "group_id": group_id, "conv_id": format!("group:{group_id}") }),
        );
    }
}

/// 流式计算文件 SHA-256（256KB 分块增量更新，不整读内存），返回小写 hex。
pub fn sha256_file_hex(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; FILE_CHUNK];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(crate::crypto::hex_lower(&hasher.finalize()))
}

/// BLE 上每个文件分块的大小（见 `chunk_size_for_path` 的完整推导）。
pub const BLE_FILE_CHUNK: usize = 4 * 1024;

/// BLE 文件分片**在飞窗口**：同一 transfer 在 BLE 写队列里最多同时压这么多片，
/// 每收到一片接收端确认（`FileChunkAck.received` 推进）才放下一片。
///
/// 为什么必须有（2026-12-25 真机 1.85MB JPG）：旧实现把整份文件（453 片）一次塞进
/// 1024 槽 Low 队列，本地 `write_frame` 成功被当成"进展"；接收端稍慢就落后几百片，
/// 接收端 ACK/心跳在队列/处理上被拖住，最终发送端在 `FILE_ACK_IDLE` 里误判失败、
/// 看门狗拆链重连、5 次重投仍失败。4 片 ≈ 16KiB ≈ BLE 上 0.7s 的在途量：足够喂满
/// 帧间流水，又让"本地写出"最多领先接收端 4 片，接收端任何真实进展都会在 30s 内
/// 变成发送端可见的确认。窗口按**接收端确认的字节数**推进（不是本地写出/入队）。
pub const BLE_FILE_FLOW_WINDOW_CHUNKS: usize = 4;

/// 一片分块**上线之后**占多少字节：`seal` 前置 12B nonce + Poly1305 16B tag，
/// 整段再 base64（×4/3 向上取整）。
///
/// 为什么单独把这个算术抽出来：链路队列预算（`transport::low_queue_slots`）、
/// 进度口径、deadline 换算都要用它，各处自己写一遍 `×4/3` 必然漂移
/// （本文件 `send_deadline` 用的是"偏保守的 4/3"，而队列注释当年按明文 256KB 估 ⇒ 差 33%）。
pub fn chunk_wire_bytes(plain: usize) -> usize {
    plain.saturating_add(28).saturating_mul(4).div_ceil(3)
}

/// **文件分块大小必须匹配链路的字节层能力**（真机 2026-09-13：大图"两边都显示成功、
/// 对方列表里却没有"的真因之一）。
///
/// 一对一文件流的每块默认是 [`FILE_CHUNK`] = 256 KiB。在局域网 TCP 上没问题；
/// 但在 **MTU=23 的 BLE** 上，一块 256 KiB 需要 ⌈262144/14⌉ = **18725 个分片**，
/// 而 BLE 分片层的上限是 `MAX_BLE_CHUNKS_PER_MESSAGE` = 8192 ⇒ `fragment()` 直接返回
/// `None` ⇒ 写循环把它当**写失败**并拆掉整条链路（真机日志：
/// `[SEND] 写失败 ⇒ 结束该链路写循环 … type=file_chunk`）⇒ 传输永远完不成，
/// 而发送方界面照样显示"已发送/已读"。
///
/// 4 KiB 在同样链路上只要 293 片（安全余量 28×），单块耗时 ≈ 293 × 12ms ≈ 3.5s。
/// 更大的块没有意义：BLE 的瓶颈是链路速率，不是分块数。
pub fn chunk_size_for_path(path: &str) -> usize {
    if path == crate::mesh::PathKind::Bluetooth.as_str() {
        BLE_FILE_CHUNK
    } else {
        FILE_CHUNK
    }
}

/// 只有蓝牙链路可用时，**超过这个体积的文件不启动发送**：保持 pending，等 LAN/Routed/Relay 回来。
///
/// 为什么必须有这道闸（2026-09-23 真机 600MB 复核）：BLE 上分片被压到 [`BLE_FILE_CHUNK`]，
/// 600MB = 153,600 片；按 `FILE_SEND_DEADLINE` 注释里的 BLE 实测速率（≈14KB/s）算要十几小时，
/// 而单轮 deadline 封顶 1h ⇒ **必然反复超窗重投**。重投又会重新选路、重新从 0 编号分片，
/// 撞上接收端"陈旧分片 ⇒ `ChunkSeq::Gap` ⇒ 整单判死"（见 `chunk_seq_decision`）。
/// 更糟的是 `file_sending` 按 **peer** 去重、一次只跑一个发送任务（`commands/files.rs`）⇒
/// 一个大文件在 BLE 上爬，会把同 peer 的**其它所有文件**一起堵在队列里。
///
/// **2026-12-25 收紧到 1MiB**：上一版 16MiB 的阈值按"14KB/s 下 20min"推导，但真机实测
/// 1.85MB JPG 在 BLE 上 80s 只写完 453 片就再也等不到完成确认（接收端落后 + ACK 被
/// 队列拖住 + 看门狗拆链），16MiB 内的文件事实上并不安全。1.85MB 必须不再默认走 BLE：
/// 1MiB 是"小图/短文档"与"大文件"的现实分界（BLE 上约 1–2 分钟，且在单轮 10min 与
/// 有界窗口内可完成）；超过它一律保持 pending 并显示原因，等 LAN/Routed/Relay 恢复。
/// 这不是"BLE 上一律不发"：小文件与文本消息照旧。
pub const BLE_FILE_SIZE_LIMIT: u64 = 1024 * 1024;

/// 「这个文件在当前可用链路上该不该发」的判据（纯函数，便于钉住）。
/// 返回 `Some(原因)` = 先别发：调用方保持 pending（不消耗 attempts、不落 failed），
/// 并把原因显示给用户 —— 否则界面只会停在"发送中 0%"，正是要消灭的形状。
///
/// 只认**最佳链路**：只要还有 LAN/Routed/Relay 可用，大文件照发。这道闸不是"BLE 上一律不发"，
/// 而是"只剩 BLE 时不要开始一件注定完不成的事"。
pub fn refuse_reason_for_best_link(
    best: Option<crate::mesh::PathKind>,
    size: u64,
) -> Option<&'static str> {
    match best {
        Some(crate::mesh::PathKind::Bluetooth) if size > BLE_FILE_SIZE_LIMIT => {
            Some("文件过大，蓝牙链路不适合；等局域网恢复后自动重试")
        }
        _ => None,
    }
}

/// `AppState::file_send_cancels` 的键：`transfer_id` + 收件人，用 NUL 连接。
///
/// 为什么不能只用 `transfer_id`（真机：三成员以上群文件只有一人收得到）：
/// 群文件是**每个成员一个投递任务、共用同一个 `transfer_id`**
/// （`group_announcements.rs` 对每个可达成员 `tokio::spawn`）。单键时后注册的
/// `HashMap::insert` 会把前一个任务的 `Sender` 直接挤掉，而 oneshot 的 `Receiver`
/// 在 `Sender` 被 drop 时立刻以 `Err(RecvError)` 完成 —— 投递循环里
/// `_ = &mut cancel_rx => ...` 这条分支分不清「用户真点了取消」和「登记被顶替」，
/// 于是 N-1 个成员以「用户取消发送」这个**假原因**当场中断，而且永远停在 sending。
///
/// 为什么用 NUL 不用 `:`：`transfer_id`（uuid）与 `device_id` 都不会含 NUL，
/// 前缀匹配因此不可能误伤「id 恰好以另一个 id 开头」的兄弟条目。
/// 「一条传输 × 一个收件人」的**唯一**键格式。
///
/// 为什么按收件人：一次群文件投递是**每个成员各 spawn 一个任务、共用同一个 `transfer_id`**
/// （`commands/group_file_dispatch.rs`），单聊+续传也可能同 id 多次尝试。只按 `transfer_id`
/// 记的话，甲还在链路上走的字节会让乙的"最近有写出"一直刷新 ⇒ 真卡死的乙永远判不出停滞。
///
/// 分隔符只此一份：取消登记（`file_cancel_key`）与写出记账用的是同一个格式，
/// 出现第二种拼法就是"同一件事两处各算一遍"——本仓库反复付过钱的那类缺陷。
pub fn file_peer_key(transfer_id: &str, recipient: &str) -> String {
    format!("{transfer_id}\u{0}{recipient}")
}

/// 同一 `transfer_id` 下所有收件人键的公共前缀。
pub fn file_peer_prefix(transfer_id: &str) -> String {
    format!("{transfer_id}\u{0}")
}

/// 取消登记的键（= `file_peer_key`，保留这个名字是给既有调用点与守卫用）。
pub fn file_cancel_key(transfer_id: &str, recipient: &str) -> String {
    file_peer_key(transfer_id, recipient)
}

/// 取消入口用的前缀：同一 `transfer_id` 下所有收件人的键都以它开头。
pub fn file_cancel_prefix(transfer_id: &str) -> String {
    file_peer_prefix(transfer_id)
}

/// 取消槽位的**登记序号**分配器（只有 `install_cancel_slot` 用它）。
///
/// 为什么必须有它（判据⑩ 的第二层，2026-11-01）：守卫原先**按 key 无条件 `remove`** ⇒
/// 谁先收尾就把那一格摘掉，而那一格此刻可能已经属于**另一个**任务（真取消后 `signal_cancel_slot`
/// 会先摘走 Sender，同键的下一次登记因此能进来）。被摘走登记的那个任务的 `Receiver` 立刻以
/// `Err(Closed)` 完成 ⇒ 按现有口径判成「用户取消发送」⇒ 又是一次没人按过的取消。
/// 序号把"归还"变成**只可能摘到自己那一格**（见下面 `Drop` 里的 ticket 比对）。
static CANCEL_SLOT_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// 取消槽位的回收守卫：登记之后**任何**退出路径（`?`、提前 return、panic 展开、
/// 外层 deadline 把内层 future 丢掉）都必须摘掉自己那一格 —— 但**只许摘自己那一格**。
pub(crate) struct CancelSlotGuard<'a> {
    state: &'a Arc<AppState>,
    key: String,
    ticket: u64,
}

impl Drop for CancelSlotGuard<'_> {
    fn drop(&mut self) {
        // 比对序号再删：这一格已经不是我的那份（被真取消摘走过、或登记从未成功）就**不动**它。
        // 原先是无条件 `remove(&key)` ⇒ 先收尾的任务会拆掉别人正在用的取消信道，
        // 对方下一次 `select!` 就以 `Err(Closed)` 完成 = 又造一次没人按过的取消。
        let _ = release_slot_core(&self.state.file_send_cancels, &self.key, self.ticket);
    }
}

/// [`install_cancel_slot`] 的结果：**登记成功**，或**同键已有在任登记**（`AlreadyInFlight`）。
///
/// 为什么必须是个枚举而不是"照样插进去"：`HashMap::insert` 撞键时会把在任者的 `Sender`
/// **drop** 掉，对方的 `Receiver` 当场以 `Err(Closed)` 完成，而这条链路把"通道关闭"当取消
/// （[`cancel_requested`] 明写 `Closed => true`）⇒ 第二个任务一进门就把第一个任务判成
/// "用户取消发送"。真机与 E2E 判据⑩ 读到的 `A=cancelled`（文件其实传完了）就是这么来的。
///
/// ⚠️ 刻意**不**改"Closed 算取消"这条口径本身：它还管着"外层 deadline 丢掉内层 future ⇒
/// 登记随守卫展开被摘 ⇒ 任务自己也已经不在"那段生命周期。要修的是**不该发生的顶替**，
/// 不是把取消判没了。
pub(crate) enum CancelSlotInstall<'a> {
    Installed {
        rx: tokio::sync::oneshot::Receiver<()>,
        _slot: CancelSlotGuard<'a>,
    },
    AlreadyInFlight,
}

/// 登记表本体（键 = [`file_cancel_key`]）。别名只为把下面两个核心函数的签名写清楚。
type CancelSlots =
    std::sync::Mutex<std::collections::HashMap<String, (tokio::sync::oneshot::Sender<()>, u64)>>;

/// **登记的核心**：只吃那张表 ⇒ 单测能直接驱动它，不必造整台 `AppState`
/// （`AppState::init` 要 Tauri 运行时，这条链的行为此前只有真机/双实例才看得见）。
///
/// 返回 `Some((rx, ticket))` = 登记成功；`None` = 同键已有在任登记（`AlreadyInFlight`）。
/// ⚠️ 撞键时**一个字节都不碰在任者**：原先这里是 `HashMap::insert`，它会把旧 `Sender` drop 掉，
/// 旧任务那条链立刻判成"用户取消发送" —— 判据⑩ 那条假 cancelled 的第一层就在这行。
pub(crate) fn install_slot_core(
    cancels: &CancelSlots,
    key: String,
) -> Option<(tokio::sync::oneshot::Receiver<()>, u64)> {
    let ticket = CANCEL_SLOT_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let mut cancels = cancels.lock().unwrap_or_else(|e| e.into_inner());
    if cancels.contains_key(&key) {
        return None;
    }
    cancels.insert(key, (tx, ticket));
    Some((rx, ticket))
}

/// **归还的核心**：只摘自己那一格（序号对得上才摘）。
/// 返回是否真的摘掉了。对不上 = 那一格已经不是我的了（被真取消摘走、或从未存在）⇒ **不动它**。
pub(crate) fn release_slot_core(cancels: &CancelSlots, key: &str, ticket: u64) -> bool {
    let mut cancels = cancels.lock().unwrap_or_else(|e| e.into_inner());
    let mine = cancels.get(key).is_some_and(|(_tx, t)| *t == ticket);
    if mine {
        cancels.remove(key);
    }
    mine
}

/// 登记一格取消槽位，返回 [`CancelSlotInstall`]（成功带接收端 + 回收守卫）。
///
/// 三条投递路径（单聊直传 / 中继直发 / 群投递每成员一任务）原先各有各的登记与清理：
/// 群那条已经是 RAII，另两条手写 `cancel_cleanup()` 闭包并在函数末尾调一次 ——
/// 整轮 deadline 丢掉内层 future 时那句**不会执行**，残留的 `Sender` 让表单调增长，
/// 而同键的下一次投递 `insert` 又把残留挤掉，对方的 rx 当场以 `Err(RecvError)` 完成
/// ⇒ 一进来就"被取消"。清理只留这一个家（判据：`lib_file_tests::cancel_slot_has_exactly_one_home`）。
///
/// ⚠️ 必须在**任何可能慢的步骤之前**调用（整文件哈希、并发闸排队、Offer 等待）：
/// 槽位还没登记时用户点了取消，信号静默丢掉，排到队后照样把整份文件发出去。
///
/// ⚠️ 返回 `AlreadyInFlight` 时调用方**不许**把它写成取消、失败或成功：它的含义是
/// "同一单同一收件人已经有一个发送任务在跑"，正确动作是本轮跳过（判据⑩ 的修复口径）。
pub(crate) fn install_cancel_slot<'a>(
    state: &'a Arc<AppState>,
    transfer_id: &str,
    recipient: &str,
) -> CancelSlotInstall<'a> {
    let key = file_cancel_key(transfer_id, recipient);
    // 登记与"撞键不顶替"都住在 [`install_slot_core`]（那张表就是它的唯一输入 ⇒ 单测直接驱动生产码）。
    let Some((rx, ticket)) = install_slot_core(&state.file_send_cancels, key.clone()) else {
        return CancelSlotInstall::AlreadyInFlight;
    };
    CancelSlotInstall::Installed {
        rx,
        _slot: CancelSlotGuard { state, key, ticket },
    }
}

/// 这一格是否已经要求取消。
///
/// `Closed`（登记被摘掉）也算：投递循环里 `_ = &mut cancel_rx` 那条分支本来就分不清
/// Ok 与 Err，两处口径必须一致，否则"循环里判取消、循环外判不取消"就是同一件事两个家。
/// 真取消的入口（`cancel_file_transfer` / `cancel_send_transfers_for_peer`）都是
/// 先 `send(())` 再 drop ⇒ 走 `Ok(())` 那一格。
/// 点亮某一单**所有**仍在途的取消槽位，返回点亮的格数。
///
/// 一个 `transfer_id` 可以对应多条流（群文件是每个收件人一条，登记键见
/// [`file_cancel_key`]），所以必须按前缀全取、不能只拿一条。
///
/// 摘掉再 send 是刻意的：sender 用掉之后就失效了，留在表里只会让下一次 `install` 覆盖它，
/// 而"下一轮 attempt 一进门就读到上一轮留下的取消"正是这个映射最坏的错法。
///
/// 谁调用：**用户点取消**（`commands::cancel_file_transfer`）与**对端发来的 `FileCancel` 帧**
/// （`transport::handle_file`）—— 两件事在协议上是同一个语义："这一单不再继续了"，
/// 所以走同一个入口、落同一个终态；`by` 只进日志，不新增状态。
/// 只点亮**某一格**（群文件按成员取消时用：`(transfer_id, recipient)`），返回是否命中。
///
/// 与 [`signal_cancel_slots`] 的关系：那条是"整单"（用户取消一条群文件 = 每个成员一格），
/// 这条是"这一格"（某个成员说他不再收了）。两者共用同一张表与同一个键函数，
/// 区别只是前缀 vs 精确键 —— 所以都住在这个文件里，映射本身仍然只有一家。
pub fn signal_cancel_slot(state: &AppState, transfer_id: &str, recipient: &str) -> bool {
    let key = file_cancel_key(transfer_id, recipient);
    let entry = state
        .file_send_cancels
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&key);
    match entry {
        Some((tx, _ticket)) => {
            let _ = tx.send(());
            true
        }
        None => false,
    }
}

pub fn signal_cancel_slots(state: &AppState, transfer_id: &str) -> usize {
    let mut cancels = state
        .file_send_cancels
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prefix = file_cancel_prefix(transfer_id);
    let keys: Vec<String> = cancels
        .keys()
        .filter(|k| k.starts_with(prefix.as_str()))
        .cloned()
        .collect();
    for k in &keys {
        if let Some((tx, _ticket)) = cancels.remove(k) {
            let _ = tx.send(());
        }
    }
    keys.len()
}

pub(crate) fn cancel_requested(rx: &mut tokio::sync::oneshot::Receiver<()>) -> bool {
    match rx.try_recv() {
        Ok(()) | Err(tokio::sync::oneshot::error::TryRecvError::Closed) => true,
        Err(tokio::sync::oneshot::error::TryRecvError::Empty) => false,
    }
}

/// SHA-256 hex 表示校验（64 位 hex，大小写均可；比较时统一小写）。
pub fn valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 文件发送 deadline：Offer → chunk loop → FileDone → wait_complete_ack 的**整体墙钟上限**。
///
/// 之前 send_file_from_path 内部 chunk 循环 + wait_complete_ack 各自有局部超时，但没有
/// 整体墙钟上限。BLE 上每断一次链会走 outbox 重试 → FileReject 往返 → 续发 → 又断链
/// 的循环，整体 6+ 分钟都"发送中"。超过这个时间直接 return retryable 让 outbox 重排；
/// outbox 再用自己的 attempts 上限决定最终置 failed。
///
/// 取值 10 分钟：40MB 文件 / BLE（≈ 14KB/s）= 理论 47 分钟，10 分钟不可能完整送达；
/// 但**如果 10 分钟里连续发续到哪里都没取得进展**，基本就是链路反复通一下又断，
/// 继续等没有收益。LAN 上 10 分钟能传 ~600MB（2MB/s），完全够。
pub const FILE_SEND_DEADLINE: Duration = Duration::from_secs(10 * 60);

/// 按体积自适应的整体发送期限（2026-09-19 真机：一次多选里 500-600MB 的视频
/// 在普通 Wi-Fi/中继链路上跑不完 10 分钟固定窗口 ⇒ 必被判超时、界面卡死成失败）。
/// 保守吞吐 512 KiB/s 估算，下限 10min、上限 **1h**（512 KiB/s 下 1h ≈ 1.8GB，
/// 再大的文件也该由断点续传的 `.part` + outbox 重试兜底，而不是无限挂着发送任务）。
///
/// 为什么原来敢给 2h、现在敢压到 1h：真正该管"对端不收"的是下面的**停滞判定**
/// （`stall_verdict`，以 writer 实发为准），它 60s 就退出。deadline 只负责
/// "整件事最多占多久资源"，不再兼任停滞兜底。
///
/// ⚠️ 估算必须按**线上字节**而不是明文（2026-09-23 真机 600MB 复核）：每片 256KiB 明文上线
/// 要过 ChaCha20-Poly1305（+28B）再 Base64（×4/3）⇒ **×1.334**。按明文算等于给每条链路少发
/// 25% 的窗口 —— 600MB 明文口径只给 21min，而 512KiB/s 的链路实需 26.7min ⇒ **单轮注定超窗**，
/// 只能靠 5 次重投 + `.part` 续传接力；而"接力"正是跨链路重试 ⇒ 陈旧分片 ⇒ 接收端 Gap 判死的入口。
pub fn send_deadline_for(size: u64) -> Duration {
    const MIN: Duration = FILE_SEND_DEADLINE;
    const CAP: Duration = Duration::from_secs(60 * 60);
    const BYTES_PER_SEC: u64 = 512 * 1024;
    // 线上字节 ≈ 明文 × 4/3（每片 AEAD 的 28B 在这个量级可忽略，且 ×4/3 本身已偏保守）
    let wire = size.saturating_mul(4).div_ceil(3);
    let est = Duration::from_secs(wire / BYTES_PER_SEC + 60);
    est.clamp(MIN, CAP)
}

/// 连续这么久没有再**写出**任何一片 ⇒ 界面上把这条传输标成「网络停滞」。
/// 取 15s：LAN 上一条 256KiB 片的间隔是毫秒级，15s 静默已经不是抖动而是对端读不动。
pub const FILE_STALL_WARN_MS: i64 = 15_000;

/// 连续停滞超过这个时长 ⇒ 放弃本次尝试（可重试）：outbox 会按对端真实已收字节续传，
/// 比让发送任务在背压里干等到 deadline（最长 1h）诚实得多。
pub const FILE_STALL_ABORT_MS: i64 = 60_000;

/// 接收器静默到这个时长 ⇒ 回收（第 1 步 · 故障隔离 P1）。
///
/// 必须**宽于**发送侧的 abort：`protocol.rs` 里没有任何 cancel 帧（实测 `Cancel` 零命中），
/// 发送侧 60s 停滞只是自己退回 `file_outbox`，接收端**收不到通知**。留太短会在
/// "对端正在重排队、马上重新 Offer" 的间隙里把自己那半截清掉，续传点位与对端分裂。
pub const FILE_RECEIVE_IDLE_ABORT_MS: i64 = 5 * 60_000;

/// 纯判据：静默 `idle_ms` 的接收器该不该回收。副作用留给调用方（落终态 + emit 都在锁外）。
///
/// 只有一条比较，故意不再加"负数不算"的守卫：`now` 与 `fed_at_ms` 取自**同一个**
/// `db::now_ms()`，倒挂只可能来自调用方算错（那是 bug，该由测试钉住，不是靠判据吞掉）。
pub fn receive_is_stale(idle_ms: i64) -> bool {
    idle_ms >= FILE_RECEIVE_IDLE_ABORT_MS
}

/// 停滞判定的档位（**纯函数**输出，副作用留给调用方：发事件 / 退出）。
#[derive(Debug, PartialEq, Eq)]
pub enum StallVerdict {
    /// 链路上还在实发，一切正常。
    Healthy,
    /// 已经静默到该提醒用户的程度，但还在等。
    Warn,
    /// 静默太久 ⇒ 本次尝试该放弃了。
    Abort,
}

/// 只判"停滞到哪个档"。
///
/// `idle_ms` 必须是**距最近一次成功写出该 transfer 分片**的毫秒数（调用方负责
/// 用本次尝试的起始时间做下限，否则上一轮 attempt 留下的旧时间戳会让第一轮就 Abort）。
pub fn stall_verdict(idle_ms: i64) -> StallVerdict {
    if idle_ms >= FILE_STALL_ABORT_MS {
        StallVerdict::Abort
    } else if idle_ms >= FILE_STALL_WARN_MS {
        StallVerdict::Warn
    } else {
        StallVerdict::Healthy
    }
}

/// 中继文件发送 deadline（send_file_via_relay）。比直传短：
/// - relay 没有 FileAccept 握手和 FileCompleteAck，只是 RelayFileOffer + RelayChunk 盲发
/// - 单跳中继理论上比 BLE 快很多，5min 能发几十 MB
/// - relay 链路一旦断了（中继掉线），重试也没意义（relay 不进 outbox）
pub const RELAY_FILE_SEND_DEADLINE: Duration = Duration::from_secs(5 * 60);

/// outbox 重试上限：同一文件连续尝试超过这个次数仍失败（retryable），
/// 就标记永久失败 —— 避免 BLE 反复断链导致无限循环 "sending" 永远挂着。
/// 每次尝试之间有 5s backoff；5 次 = 最多 25s 的 backoff 等待 + 每次尝试的耗时。
pub const MAX_FILE_OUTBOX_RETRIES: i64 = 5;

/// 文件发送失败分类：`retryable = true` 表示链路/超时等可恢复错误，
/// 应保留在 `file_outbox` 等待重试；`false` 表示文件缺失、非好友、缺公钥等永久错误。
///
/// `cancelled` 是**第三种**，不能由前两个拼出来：用户取消既不该重发（`retryable=false`）、
/// 也不该被记成"失败"（`RetryVerdict::GiveUp` 落的是 `failed`）。旧实现只有
/// `permanent("用户取消发送")` 这一个形状 ⇒ 取消在台账上与链路判死同格，
/// 而界面上"失败"与"已取消"是两个口径（INV-P26）。
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct SendFileError {
    pub retryable: bool,
    pub cancelled: bool,
    pub message: String,
    /// 取消发生在**哪一段**（八个观测点各自的名字：`hash` / `offer-wait` / `window` /
    /// `chunk` / `backpressure` / `window-drain` / `done-send` / `ack-wait`）；
    /// 非取消的错误是 `None`。
    ///
    /// 为什么要有它：那六个臂此前共用同一句"用户取消发送"、**没有一个打印自己是谁**，
    /// 于是判据⑩ 那条红只能靠"哪条日志没出现"反推落点（见
    /// `docs/notes/send-cancelled-rca-2026-11-01.md` §3.2 —— 那节写的正是这次考古）。
    /// 只加诊断，不改任何一个臂的判定。
    pub cancel_stage: Option<&'static str>,
}

impl SendFileError {
    fn retryable(message: impl Into<String>) -> Self {
        Self {
            retryable: true,
            cancelled: false,
            message: message.into(),
            cancel_stage: None,
        }
    }

    fn permanent(message: impl Into<String>) -> Self {
        Self {
            retryable: false,
            cancelled: false,
            message: message.into(),
            cancel_stage: None,
        }
    }

    /// 用户（或对端）主动取消：不重发、不落 `failed`。
    pub(crate) fn cancelled(message: impl Into<String>) -> Self {
        Self {
            retryable: false,
            cancelled: true,
            message: message.into(),
            cancel_stage: None,
        }
    }

    /// 同上，但带上"在哪个观测点看到的取消"⇒ `[CANCELLED]` 那行日志能自己说明落点。
    pub(crate) fn cancelled_at(stage: &'static str, message: impl Into<String>) -> Self {
        Self {
            cancel_stage: Some(stage),
            ..Self::cancelled(message)
        }
    }
}

/// 一次投递失败之后，这条 `file_outbox` 行该怎么办。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RetryVerdict {
    /// 放弃：调用方必须落终态并把这句理由显示出来（"发送中"和"卡死"必须能区分）。
    GiveUp(String),
    /// 回到 pending，`backoff_ms` 之后再试一次。
    Retry { backoff_ms: i64 },
    /// 用户主动取消：不重发，而且终态是 `cancelled` 不是 `failed`（INV-P26）。
    ///
    /// 为什么不能并进 `GiveUp`：`GiveUp` 的落库口径是 `FileJobEnd::GiveUp` ⇒ `failed`。
    /// 取消信号本身已经由 `cancel_file_transfer` 落了 `cancelled` 墓碑，但投递任务是
    /// **异步**退出的 —— 它回来时若按 `GiveUp` 收尾，就会把用户刚按下的"已取消"改写成
    /// "失败"（进度打回 0%，而墓碑只挡住台账那一笔）。
    Cancelled,
}

/// 重试退避（与 `db::mark_file_outbox_pending` 的 `next_attempt_at` 同一个数）。
pub(crate) const FILE_OUTBOX_RETRY_BACKOFF_MS: i64 = 5_000;

/// 重试裁决（**纯函数**，#25 第 2 段）。
///
/// 为什么必须抽出来：这三行判断决定的是用户看到的是"失败 + 原因"还是"永久转圈"，
/// 而它原先 inline 在 `flush_pending_files` 的循环里 —— 那个循环吃 `AppState`，
/// 测试一次都触发不了。真机 160MB 那次的形状就是从这里漏出去的：
/// 每一轮都"可重试"，于是连续 5 次从头重灌，谁也不报错。
///
/// ⚠️ **`retryable` 不等于"无限重试"**：可恢复错误同样要过预算这一关（少了这一关
/// 就是那条历史缺陷）。反过来，读不到次数（prepare 失败、行已被别的出口删掉）时
/// 按 0 次处理 —— 那是本机自己一时出故障，把它当成"已经试满 5 次"会直接毁掉一次
/// 本可恢复的投递。
///
/// 取消排在最前：`cancelled` 也是 `retryable=false`，若让它走上面那一格就会落 `failed`。
pub(crate) fn send_retry_verdict(err: &SendFileError, attempts: Option<i64>) -> RetryVerdict {
    if err.cancelled {
        return RetryVerdict::Cancelled;
    }
    if !err.retryable {
        return RetryVerdict::GiveUp(err.message.clone());
    }
    if attempts.unwrap_or(0) >= MAX_FILE_OUTBOX_RETRIES {
        return RetryVerdict::GiveUp("连续重试超限（链路长时间未恢复）".to_string());
    }
    RetryVerdict::Retry {
        backoff_ms: FILE_OUTBOX_RETRY_BACKOFF_MS,
    }
}

/// 停滞检查的醒来间隔：对端不收时最长 5s 才反映到界面，够用且不制造事件噪声。
pub const FILE_STALL_TICK: Duration = Duration::from_secs(5);

/// 把"发事件"和"要不要放弃"这两件副作用集中在一处（单聊与群发共用）。
///
/// `started_ms` 必须是**本次尝试**的起点：上一轮 attempt 留下的 writer 时间戳会让
/// 第一个 tick 就被判成停滞（`max` 兜住这个下界）。
///
/// `recipient` 参与的是**查哪条记账**（`file_peer_key`），不参与发给前端的那个 id ——
/// 界面按 `transfer_id` 认这条传输，键里带收件人只会让它认不出来。
pub(crate) fn stall_tick(
    state: &AppState,
    transfer_id: &str,
    recipient: &str,
    started_ms: i64,
    shown: &mut bool,
) -> crate::network::transport::Tick {
    let key = file_peer_key(transfer_id, recipient);
    // 两条独立证据取较新者：本地写出（legacy / 非 BLE）与接收端确认（新能力）。
    // 有界窗口下"本地没再写出"可能只是窗口满了，接收端仍在处理；确认时刻才是对端
    // 真实进展。只有两者都静默整整一个 abort 窗口才放弃本次尝试。
    let idle = db::now_ms()
        - file_wire_progress_at(state, &key)
            .max(file_confirmed_at(state, &key))
            .max(started_ms);
    let abort = stall_verdict(idle) == StallVerdict::Abort;
    if abort {
        state.logger.warn(
            "file",
            format!(
                "[STALL] transfer={transfer_id} 已静默 {idle}ms ⇒ 放弃本次尝试，交 outbox 续传"
            ),
        );
    }
    let should_show = !abort && stall_verdict(idle) == StallVerdict::Warn;
    if should_show != *shown {
        *shown = should_show;
        let _ = state.app.emit(
            "file-stalled",
            &crate::state::FileStalledInfo {
                transfer_id: transfer_id.to_string(),
                stalled: should_show,
                idle_ms: idle,
                reason: None,
            },
        );
    }
    if abort {
        crate::network::transport::Tick::Abort
    } else {
        crate::network::transport::Tick::Wait
    }
}

impl<'a> WireLedger<'a> {
    /// 装上回收守卫（单聊 `stream_file` 与群发投递各调一次，别自己拼结构体）。
    pub(crate) fn install(
        state: &'a AppState,
        transfer_id: &str,
        recipient: &str,
    ) -> WireLedger<'a> {
        WireLedger {
            table: &state.file_wire_progress,
            wire_key: file_peer_key(transfer_id, recipient),
        }
    }
}

/// `FileCompleteAck` 的等待窗口：**安静**这么久没有"写出进展"才算失败。
const FILE_ACK_IDLE: Duration = Duration::from_secs(30);

include!("file/send.rs");
include!("file/relay_push.rs");
include!("file/receive.rs");
include!("file/group_receive.rs");
include!("file/group_resume.rs");
include!("file/ledger_backfill.rs");
include!("file/share_walk.rs");
#[path = "file/share_archive.rs"]
pub(crate) mod share_archive;
pub(crate) use share_archive::{
    commit_archive, flush_receipt_outbox, handle_ack, handle_receipt, make_plan, retain_plan,
    sweep_temp_archives, OwnerArchivePlan,
};
include!("file/group_pull.rs");
include!("file_tests.rs");
