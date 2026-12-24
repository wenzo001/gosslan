//! 网络协议层：定义 UDP 发现包与 TCP 帧的线格式，以及与前端交互的公开类型。
//!
//! 设计要点：
//! - 所有消息均为 `{ "type": "...", ... }` 形态的 JSON，便于未来在 QUIC / WebSocket 中继上复用。
//! - TCP 帧 = 4 字节大端长度前缀 + JSON 负载，最大 64MB（足以承载 256KB 文件的 base64 分片）。

use std::collections::HashSet;

use base64::Engine as _;
use serde::{Deserialize, Serialize};

use crate::error_codes::{coded, MSG_NOT_IN_CONV};

/// UDP 发现端口（局域网广播）
pub const UDP_PORT: u16 = 59991;
/// TCP 消息/文件传输端口
pub const TCP_PORT: u16 = 59992;
/// 单帧最大字节数（64MB）
pub const MAX_FRAME: usize = 64 * 1024 * 1024;

/// **预认证阶段**的单帧上限（Hello 帧远小于此：device_id + 公钥 + 签名 ≈ 数百字节）。
///
/// 为什么需要单独一个更小的上限：首帧由**任何**能连上 TCP 端口的主机发送，
/// 而 `read_bytes` 会先 `vec![0u8; len]` 再读——声明 64MiB 只发 4 字节头即可让本机
/// 先分配缓冲，且（在加超时之前）可以无限期挂在那里。预认证阶段收紧到 64KiB，
/// 把这种"未验签就吃内存"的路子堵住；验签之后才按 `MAX_FRAME` 收。
///
/// 这是"我们拒收更大帧"，不改我们发出的字节 ⇒ 无 wire 兼容问题。
pub const MAX_PREAUTH_FRAME: usize = 64 * 1024;

/// 首帧（Hello）等待上限。超时即断开：对端 accept 后一个字节都不发、
/// 或对端断电导致的半开连接，都不会再永久占着任务与 socket。
pub const FIRST_FRAME_TIMEOUT_SECS: u64 = 10;
/// 文件分片原始大小（256KB，base64 后约 342KB）
pub const FILE_CHUNK: usize = 256 * 1024;
/// 广播/发现周期（秒）
pub const ANNOUNCE_INTERVAL_SECS: u64 = 5;
/// 跨跳（无直连）节点离线判定阈值（秒）。
///
/// 跨跳节点没有直连 TCP，`last_seen` 只能靠 Presence（10s 周期）经中继转发刷新。
/// 若沿用 15s，10s 周期只留 5s 余量，Tailscale 等高延迟中继一旦抖动，某次 Presence
/// 迟到超过 15s 就被 `sweep_peers` 误删 → 在线状态「一会儿绿一会儿灰」。
/// 45s ≈ 4.5 个 Presence 周期，给中继延迟留足余量；代价是跨跳节点真正离线后
/// 最多约 45s 才判离线（可接受）。
///
/// 有直连 TCP 的节点不依赖本阈值：`sweep_peers` 用 `active_links` 直接豁免，
/// 且连接断开时由 `mark_peer_offline` 立即移除（无需超时兜底）。
pub const RELAY_PEER_TIMEOUT_SECS: i64 = 45;

/// 当前平台的设备类型标识（"desktop" / "mobile"）。
///
/// 供 Hello / UserInfo / Presence 携带，让对端知道「我是电脑还是手机」。
/// 它是**展示信息**（不参与签名、不绑定身份），旧端缺省时按空串处理。
#[cfg(desktop)]
pub fn current_device_type() -> &'static str {
    "desktop"
}
#[cfg(mobile)]
pub fn current_device_type() -> &'static str {
    "mobile"
}

/// 本机**线格式**版本（ADR-0007 决策 1）。
///
/// 只在**破坏兼容**的协议变更时 +1；加可选字段、加新帧类型都**不** bump
/// （新帧由"对端声明的 `protocol_version` 够高才发"做 capability 门控，见 INV-P24）。
/// 今天所有已发布版本（v4.8.2 起）都是 1。
pub const PROTOCOL_VERSION: u32 = 1;

/// 本机应用版本串（取自 `Cargo.toml`，与 `package.json` 由 `scripts/version.mjs` 同步）。
///
/// ⚠️ **只用于给人看**：诊断面板、日志、"对方版本较新"提示。
/// 绝不用它做兼容判断 —— `4.22.10` 与 `4.22.9` 的线格式完全相同，
/// 而字符串比较会把它们排出高低（这正是本 ADR "不把 app version 当 protocol version" 那条）。
pub fn current_app_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// 对端**线格式版本是否比本机高**（INV-P24：对端更高必须成为可解释的状态）。
///
/// 这是全仓唯一的兼容判定处，结果直接以 `Friend::peer_version_newer` 发给前端 ——
/// 前端不许自己比数字，否则 `PROTOCOL_VERSION` 就有了第二份真相源。
///
/// `None`（老版本没声明这个字段）判 **false**：没声明 ≠ 版本 0，也 ≠ 版本 1。
/// 把"未知"当成"更高"会在满屏好友上刷出一排"对方版本较新"的错提示；当成"更低"
/// 则会藏掉真实存在的差异。所以老实例就是**什么都不提示**，与"未声明"在诊断里
/// 显示成"未声明"是同一个口径。
pub fn peer_protocol_is_newer(declared: Option<u32>) -> bool {
    declared.is_some_and(|v| v > PROTOCOL_VERSION)
}

/// 内容能力位：支持按 cid 拉取（ContentRequest / 拥有即授权服务）。
pub const CONTENT_FEATURE_PULL: u32 = 1 << 0;

/// 能力位：**能收 `kind:"merge"`（合并转发卡片）**。
///
/// 为什么需要单独一个位而不是"看 protocol_version"：`merge` 是在 V1 期间
/// （`9b26006`，最早出现在 v4.22.30 这条线上）才加进 `MsgKind` 的，而
/// v4.8.2 / v4.18.10 / v4.20.0 这些**已发布**的包里根本没有这个变体。它们的
/// `ChatMessage.kind` 还是嵌套枚举 ⇒ 收到 `kind:"merge"` 时整帧解析失败被丢掉
/// （INV-P24 第 2 条那个 bug 我们只修了自己这一侧，老版本里它仍然成立），
/// 于是发送方 outbox 反复重投、最后显示"发送失败"，双方都不知道为什么。
/// 这段历史也是"V1 内部并不单调"的证据：**别把 protocol_version 当能力清单用**。
pub const CONTENT_FEATURE_MERGE: u32 = 1 << 1;

/// 能力位：**能收发带 `attempt` 的文件帧**（`FileOffer` / `FileChunk` / `FileDone`）。
///
/// 为什么必须门控（2026-09-23 真机 600MB 复核，用户拍板选 attempt epoch 根治）：
/// 一轮发送超时后 outbox 会重投，而**上一轮已经塞进链路队列的分片不会被撤回**
/// （Low 队列 1024 槽 ≈ 262MB）。新旧两轮的分片在接收端混在一起时，旧轮的高 `seq`
/// 会被判成"跳号"⇒ 整单判死。有了 attempt，接收端能把非当前轮的片子安静丢掉而不是被打死。
///
/// 老端不认这个字段（serde 忽略未知字段），所以**只能对声明过这一位的对端带它**；
/// 新端收到 `None` 时按旧语义走 ⇒ 双向天然兼容。这也是"别把 protocol_version 当能力清单"
/// 的又一次应用：V1 内部并不单调。
pub const CONTENT_FEATURE_FILE_EPOCH: u32 = 1 << 2;

/**
 * 能力位：**本机的 1:1 接收路径能吃下任意 wire kind**（`ChatMessage.kind` 是字符串，
 * 不认识的 kind 原样入库 + 显示占位，而不是整帧丢掉）。
 *
 * 为什么 1:1 需要这一位而群不需要（见 commands/window.rs 里那段考古结论）：
 *   · 群 kind 住在群密钥加密的 Gossip 载荷里，接收端按**自由字符串**解析
 *     （同一份实现逐字存在于 v2.1.2 / v4.3.9 / v4.8.2 / v4.20.0）⇒ 老成员只是渲染退化，不丢帧；
 *   · 1:1 在 v4.22.34 之前，`ChatMessage.kind` 是**枚举**，不认识的 kind 让整帧解析失败，
 *     而老端的读循环 `Err(_) => break` ⇒ 丢帧之外还断链。
 * 所以「能不能往这条 1:1 会话里塞一个新 kind」问的是**对端的解析方式**，与群那一侧不是同一个问题
 * —— 这也是它不复用 `kind_required_feature` 的原因：把两件事并成一个字段，
 * 群侧就会对每个还没升级的成员报一句「版本较旧」，而那些人在群里回应得好好的（假指控）。
 */
pub const CONTENT_FEATURE_FLEX_DM_KIND: u32 = 1 << 3;

/**
 * 能力位：**能应答 `group_history_request`**（把本机的群聊天与群任务分页交给新成员）。
 *
 * 为什么又开一位而不是复用 `CONTENT_FEATURE_PULL`（那位管"按 cid 取字节"）：
 * 两件事的红利完全不同。按 cid 取到的是**一个文件**，取不回聊天历史；
 * 而把位复用会让老端收到一帧它能解析、但语义完全没实现的东西
 * —— 它只会 `Unknown` 丢掉（老端读循环本来就忽略未知 `type`），
 * 于是新成员那头等到超时，还以为对端"愿意给但没给"。各占一位才报得准"谁升级到哪一步"。
 *
 * 只用于**门控发送**：本机永远不会对没声明这位的对端发 `group_history_request`
 * （INV-P24 第 4 条「不门控不许发」）。
 */
pub const CONTENT_FEATURE_GROUP_HISTORY: u32 = 1 << 4;

/// 能力位：**能参与群文件断点续传握手**（收到重复 Offer 时能回 `GroupFileResume`，
/// 发送方能在发 Offer 后等这个回执）。不复用 `CONTENT_FEATURE_FILE_EPOCH`：
/// 那位管"能解析轮次号"，这一位管"能应答偏移"，是两件事。
/// 只用于门控等待：对端没声明这一位 ⇒ 发送方**不等待**、走今天的老路（零延迟变化）。
pub const CONTENT_FEATURE_GROUP_FILE_RESUME: u32 = 1 << 5;

/// 能力位：**能接收独立窗口抖动（`remind.nudge=true`）**。
///
/// 复用 `remind` 帧、不新增 kind；但老端不认 `nudge` 字段，会把空 target 当成普通强提醒
/// 处理（甚至弹通知）。所以发送侧必须先看这一位，没声明就不发。
pub const CONTENT_FEATURE_NUDGE: u32 = 1 << 6;

/// 能力位：**能接收代码/文本消息的渲染切换（`kind=render`）**。
pub const CONTENT_FEATURE_RENDER: u32 = 1 << 7;

/// 能力位：**能处理 `FileCancel` 帧**（1:1 文件传输的取消通知）。
///
/// 为什么必须有这一位：取消这件事在协议上**没有别的表达方式** —— 今天
/// `cancel_file_transfer` 只动本机（摘掉发送槽位、落台账、删 `.part`），
/// 对端完全不知道，于是"我取消了，对面还在往我这儿发字节，直到 deadline 或队列判死"。
/// 加了这一帧之后取消才是双向的；老端没声明 ⇒ 一条都不发，退回今天的行为
/// （INV-P24 第 4 条"不门控不许发"；真发到老端也只是 `Message::Unknown`，第 1 条已保）。
///
/// 不复用 `CONTENT_FEATURE_PULL`：那位管"按 cid 再取一份字节"，与"别再发了"是两件事。
pub const CONTENT_FEATURE_FILE_CANCEL: u32 = 1 << 8;

/// 能力位：**接收侧认「群主撤回他人消息」这一档授权**。
///
/// 注意它的用途与其余各位不同：其余位回答"能不能对这个对端发某种帧"（门控方向），
/// 这一位**不门控任何帧** —— 群主撤回发的还是那条 `recall` 帧，老端收到只是按旧规则
/// （只认原作者）裁决因而丢弃，不报错、不断链。这一位存在的唯一理由是让群主的发送端
/// 能**如实提示**"有 N 人的版本还不认这次撤回"，而不假装全群生效（负责人 2026-10-28：
/// 「协议零改动 + 如实提示」）。所以它不进 `kind_required_feature`，
/// 消费点是 [`creator_recall_audience`]。
pub const CONTENT_FEATURE_CREATOR_RECALL: u32 = 1 << 9;

/// 能力位：**能处理"撤回好友申请"这一帧**。
///
/// 为什么必须有：老端的 `GossipKind` 没有这个变体，整帧会在反序列化时变成
/// `Message::Unknown` 后丢弃（不断链、不重投，已有判据兜住）。但"我点了取消、
/// 对方界面却还在弹申请"是不能接受的单边结果 ⇒ 只有对端声明过这一位才发，
/// 否则如实停在本机（INV-P24 第 4 条）。
pub const CONTENT_FEATURE_FRIEND_WITHDRAW: u32 = 1 << 10;

/// 能力位：**能回「中继文件收件回执」**（`GossipKind::FileRelayReceipt`）。
///
/// 只做**可观测**，不做判据（2026-11-03 定）：接收方落盘成功且**对端声明过这一位**时才回一帧；
/// 发送方收到后只记一条 `code=RELAY_FILE_RECEIPT` 日志 + 广播前端事件，
/// **没有回执不改变任何状态**（不置失败、不重投、不弹提示）。
///
/// 老端的 `GossipKind` 没有这个变体 ⇒ 整帧会降级成 `Message::Unknown` 丢弃（不断链），
/// 所以必须门控发送（INV-P24 第 4 条）。不复用 `CONTENT_FEATURE_FILE_EPOCH`
/// （那位管"能解析轮次号"，与"能回答收件结果"是两件事）。
pub const CONTENT_FEATURE_FILE_RECEIPT: u32 = 1 << 11;

/// 能力位：**接收侧认「群管理员」这一档授权**（管理员可改名/加人/踢人/轮换密钥）。
///
/// 与 [`CONTENT_FEATURE_CREATOR_RECALL`] 同形：只做**可观测**，不门控任何帧。
/// 管理员名单随 `GroupKey.admins`（`serde(default)`）下发，老端忽略该字段、仍按群主-only
/// 裁决 ⇒ 管理员轮换的密钥老端不采信（退化但不报错、不断链）。这一位让发送端能如实提示
/// "有 N 人的版本还不认管理员"，而不假装全群生效。不进 `kind_required_feature`。
pub const CONTENT_FEATURE_GROUP_ADMINS: u32 = 1 << 12;

/// 旧能力位：支持共享目录 TAR（格式 v1）归档计划与签名完成回执。
/// 新端不再发布此位；旧端看到缺位会走逐文件批量下载。
pub const CONTENT_FEATURE_SHARE_ARCHIVE: u32 = 1 << 13;

/// 能力位：支持共享目录 ZIP（格式 v2）归档计划与签名完成回执。
/// 与旧 TAR 位分开，避免格式变更后旧端误判支持并等待超时。
pub const CONTENT_FEATURE_SHARE_ARCHIVE_ZIP: u32 = 1 << 14;

/// 能力位：**能收发 `FileChunkAck`（1:1 文件分片级接收进度确认）**。
///
/// 为什么必须门控：`FileChunkAck` 是本版新增的 `Message` 变体。老端收到未知 type
/// 会降级成 `Message::Unknown` 并安静忽略（链路保持），但发送端若收不到确认就会
/// 一直按"未确认"等下去。所以只有对端声明过这一位时，接收端才回 ACK、发送端才把
/// BLE 在飞窗口/完成等待建立在"接收端确认"上；老端继续走原来的本地写出语义。
///
/// 不复用 `CONTENT_FEATURE_FILE_EPOCH`：那位只回答"能解析 attempt 字段"，
/// 这一位回答"能按分片回报已持久化的字节数"——两件事的红利完全不同。
pub const CONTENT_FEATURE_FILE_CHUNK_PROGRESS: u32 = 1 << 15;

/// 群历史一页的**条数**上限（服务端一页最多交几条消息）。
/// 与下面那个字节上限同住 `protocol.rs`：一条页的预算只有一个家（INV-P23），
/// 收发两侧都从这里取，不许在调用点各写一遍字面量。
pub const GROUP_HISTORY_PAGE_ITEMS: u32 = 200;
/// 群历史一页的**字节**上限（序列化后、base64 之前的 JSON 长度）。
///
/// 为什么条数还不够：一条 `merge`（合并转发）卡片能把 content 撑到几十 KB，
/// 200 条就可能是十几 MB 的一帧 —— 那会把这条链路的 Low 队列（1024 槽）
/// 一次性吃掉一大截，正撞 INV-P20「聊天不许被大块饿死」。所以两个闸都要有，
/// 先到哪个算哪个。
pub const GROUP_HISTORY_PAGE_MAX_BYTES: usize = 1_500_000;

/// 本机支持的内容能力位图。**不参与 Hello 签名**（见 hello_signing_bytes）：
/// 老端忽略该字段、新端据此决定能不能对它发拉取帧。
///
/// `CONTENT_FEATURE_CREATOR_RECALL` 与其余各位不同：它不门控任何帧，
/// 只让群主的发送端算得出"谁还不认这次撤回"那句提示（见 `creator_recall_audience`）。
/// `CONTENT_FEATURE_FRIEND_WITHDRAW` 同理不进 `kind_required_feature`：撤回帧是
/// `GossipKind` 而不是消息 kind，门控由 `peer_friend_withdraw_support` 按 Hello 的
/// 能力位单独回答（`None/Some(false)/Some(true)` 对应 Hold/Unsupported/Send）。
pub fn content_features() -> u32 {
    CONTENT_FEATURE_PULL
        | CONTENT_FEATURE_MERGE
        | CONTENT_FEATURE_FILE_EPOCH
        | CONTENT_FEATURE_FLEX_DM_KIND
        | CONTENT_FEATURE_GROUP_HISTORY
        | CONTENT_FEATURE_GROUP_FILE_RESUME
        | CONTENT_FEATURE_NUDGE
        | CONTENT_FEATURE_RENDER
        | CONTENT_FEATURE_FILE_CANCEL
        | CONTENT_FEATURE_CREATOR_RECALL
        | CONTENT_FEATURE_FRIEND_WITHDRAW
        | CONTENT_FEATURE_FILE_RECEIPT
        | CONTENT_FEATURE_GROUP_ADMINS
        | CONTENT_FEATURE_SHARE_ARCHIVE_ZIP
        | CONTENT_FEATURE_FILE_CHUNK_PROGRESS
}

/// 是否能安全发起 ZIP 归档计划；未知能力必须 fail closed。
pub fn share_archive_zip_supported(features: Option<u32>) -> bool {
    features.is_some_and(|f| f & CONTENT_FEATURE_SHARE_ARCHIVE_ZIP != 0)
}

/// 「哪个 kind 需要对端具备哪一点能力」的**唯一**答案。`None` = V1 词表内、对所有对端安全。
///
/// 新增 kind 时如果它不是所有已发布版本都认得，**必须**在这里登记 ——
/// `every_gated_kind_is_advertised_by_us` 会盯着"加了门控却忘了声明能力"这个组合。
pub fn kind_required_feature(kind: &str) -> Option<u32> {
    match kind {
        "merge" => Some(CONTENT_FEATURE_MERGE),
        "render" => Some(CONTENT_FEATURE_RENDER),
        _ => None,
    }
}

/// INV-P24 第 4 条的判据本身：**不门控不许发**。
///
/// `peer_features` 是**对端声明过**的位图；从没交换过 Hello / 节点已离线时，调用方传 `0`
/// —— 也就是"不知道就当不支持"。这个默认方向是刻意的：宁可少发一条新类型消息，
/// 也不要让老对端整帧丢掉、发送方还以为是网络问题。
/// （"离线时先入队、等 Hello 到货再决定"是更好的体验，但它要求 outbox 能改载荷，
/// 那是另一件事，见待办里的 flush 期降级。）
pub fn kind_allowed_by_features(kind: &str, peer_features: u32) -> bool {
    match kind_required_feature(kind) {
        None => true,
        Some(bit) => peer_features & bit != 0,
    }
}

/** 老版 1:1 解析器认得的 kind（v4.22.34 之前那份枚举的词表）。 */
pub const DM_LEGACY_KINDS: &[&str] = &["text", "code", "image", "file", "system"];

/**
 * 往 1:1 会话发这个 kind，需要对端具备哪些能力位（0 = 所有已发布版本都安全）。
 *
 * 这是 1:1 侧的**唯一**答案：合并转发的位（`kind_required_feature`）与"能不能塞新 kind"
 * 在这里合成一个掩码，调用点不再各自拼条件（两处各写一遍子集 = 迟早只改对一边）。
 * `DM_LEGACY_KINDS` 是**冻结**清单，永远不许往里加东西 —— 加一项就等于宣称
 * "老端的枚举里有这个变体"，而它要是没有，代价是丢帧 + 断链。
 */
pub fn dm_required_features(kind: &str) -> u32 {
    let mut bits = kind_required_feature(kind).unwrap_or(0);
    if !DM_LEGACY_KINDS.contains(&kind) {
        bits |= CONTENT_FEATURE_FLEX_DM_KIND;
    }
    bits
}

/**
 * 1:1 门控方向与全局那条一致：**不知道就当不支持**（调用方缺条目时传 0）。
 *
 * 但 `CONTENT_FEATURE_MERGE` 这一位**蕴含** `CONTENT_FEATURE_FLEX_DM_KIND`：那个位的定义就是
 * "能收发 kind=merge 的 1:1 帧"，而 merge 从来不是老版那份枚举里的变体 —— 声明得过它，
 * 就说明它的 `ChatMessage.kind` 已经按字符串解析（v4.22.34 起的那次改动）。
 * 不写这条推论的代价是**当场挡死今天能用的功能**：所有还没升级到本机这一版、但已经支持
 * 合并转发的对端，会突然"不支持回应"，而它们的解析方式其实完全吃得下。
 * 只承认这一条能证的事实：`CONTENT_FEATURE_PULL` / `FILE_EPOCH` 都推不出解析方式，
 * 所以只带那两位的对端仍然挡下（宁可少发，也不要老端丢帧 + 断链）。
 */
pub fn dm_allowed_by_features(kind: &str, peer_features: u32) -> bool {
    let implied = if peer_features & CONTENT_FEATURE_MERGE != 0 {
        CONTENT_FEATURE_FLEX_DM_KIND
    } else {
        0
    };
    dm_required_features(kind) & !(peer_features | implied) == 0
}

/// 被门控挡下时给用户的那句话（与判据放在一起，免得文案与规则分两处腐烂）。
///
/// 刻意**不报具体版本号**：能力位才是事实来源，版本号只是它恰好对应的现象；
/// 而且"多少版以上"这种话一旦写死就会腐烂。要查对方到底什么版本，
/// 联系人详情页的「对方版本」那一行（v4.22.35）已经有。
pub fn kind_unsupported_hint(kind: &str) -> String {
    format!(
        "对方的 Gosslan 版本较旧，不支持「{kind}」类型的消息，已停止发送。\
         请让对方升级后再发 —— 硬发过去会被对方的程序整条丢掉，\
         最后只会显示「发送失败」，两边都看不出原因。"
    )
}

/// 1:1 门控挡下时的那句话：**确知不支持**与**能力未知**是两件事，别混成一句。
///
/// 挡下这个动作两种情况都一样（判据仍是 `kind_allowed_by_features`，未知按 0 处理），
/// 只有解释不同。之前两种共用 `kind_unsupported_hint` ⇒ 对端只是不在线时，我们照样
/// 断言它"版本较旧"：那是句假话，用户会照着去催对方升级，而真正要做的只是等对方上线。
/// 依据是两张表（`peer_content_features` / `peer_versions`）都只在内存里、重启即空、
/// 节点离线时被 `sweep_peers` 回收，而老端发的 Hello 缺省会落成 `Some(0)` ——
/// 所以**有条目**才是"它自己声明过不支持"，**没条目**只是"我们不知道"。
pub fn kind_blocked_hint(kind: &str, peer_features: Option<u32>) -> String {
    match peer_features {
        Some(_) => kind_unsupported_hint(kind),
        None => format!(
            "还不知道对方的 Gosslan 支持哪些内容类型，「{kind}」先存在本机待发队列里。\
             这不是失败、也不代表它版本旧 —— 对方此刻不在线，或本机还没和它握过手。\
             等对方上线、交换过能力信息后会自动补发；长时间发不出去时任务中心会写明原因，\
             你也可以从那里重试。"
        ),
    }
}

/// 补发期对"需要能力位的 kind"的**三态裁决**（唯一答案，发送入口与 flush 都问这一处）。
///
/// 与 `dm_allowed_by_features` 是同一个事实，但这里要把"等"和"放弃"分开 ——
/// 1:1 门控从"写库前拒绝"改成"先入队、后协商"（5.16.92）之后，队列里躺着的那一行
/// 必须由这条裁决决定命运：
/// - `Hold`：对端从没交换过 Hello / 已离线（`None`）⇒ **保留队列行**，兑现
///   「离线先入队、建链后补发」（INV-P04）。"不知道"绝不能成为删行的理由。
/// - `Unsupported`：对端**自己声明过**没有这一位 ⇒ 再等也不会变，落终态并给具名码。
/// - `Send`：可以直接投递。
///
/// 「撤回好友申请」走的是**同一套三态**（`GossipKind` 不在 `dm_required_features` 的词表里，
/// 所以由 `peer_friend_withdraw_support` 给出等价答案）：`None` = Hold（等 Hello 后补发）、
/// `Some(false)` = Unsupported（老端明确没有这一位，停在本机并如实标未确认）、
/// `Some(true)` = Send。别在新入口再发明第四种默认方向。
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum DeferredSend {
    Send,
    Hold,
    Unsupported,
}

pub fn deferred_send_decision(kind: &str, peer_features: Option<u32>) -> DeferredSend {
    deferred_send_decision_extra(kind, peer_features, 0)
}

/// 同一条裁决，外加**按载荷才决定**的能力位（目前只有「窗口抖动」）。
///
/// 抖动复用的是 `remind` 帧，光看 kind 看不出它还要 `CONTENT_FEATURE_NUDGE` ——
/// 于是调用方把载荷里解析出的额外位传进来，仍由这一处给出 Send / Hold / Unsupported。
/// 判死口径与表情回应、撤回完全一致：能力未知（离线/重启后缓存空）只 Hold，
/// 只有对端亲口声明缺位才终态化。
pub fn deferred_send_decision_extra(
    kind: &str,
    peer_features: Option<u32>,
    extra_required: u32,
) -> DeferredSend {
    let required = dm_required_features(kind) | extra_required;
    if required == 0 {
        return DeferredSend::Send;
    }
    match peer_features {
        None => DeferredSend::Hold,
        Some(f) if dm_allowed_by_features(kind, f) && f & extra_required == extra_required => {
            DeferredSend::Send
        }
        Some(_) => DeferredSend::Unsupported,
    }
}

/// 从一条已在库里的消息读出「除 kind 之外还需要哪些能力位」。
///
/// 只认 `remind` 帧里的 `nudge`；解析失败按 0（发送时校验过，读不出来不该成为扣住队列的理由）。
pub fn extra_required_features(kind: &str, content: &str) -> u32 {
    if kind == "remind"
        && parse_remind_payload(content)
            .map(|p| p.nudge)
            .unwrap_or(false)
    {
        return CONTENT_FEATURE_NUDGE;
    }
    0
}

/// 群里的受众分布：三态分开数，**不要复用** `kind_allowed_by_features`。
///
/// 那个函数为了"宁可少发也不让老对端整帧丢"，刻意把"不知道"并进"不支持"（调用方传 0）。
/// 同样的口径搬到群聊提示上是错的：群成员**离线是常态**，而 `peer_content_features` 只在
/// 内存里、重启即空 ⇒ "不知道"会占满全场，于是每次发合并转发都弹一句"有人可能看不到" ——
/// 一条永远在响的提示等于没有提示，还会顺手把真正要紧的那部分（确知的旧版本成员）淹掉。
///
/// 所以这里：
///   · `unsupported` = 该 kind 需要能力位，且这个成员的位图**确实**没有该位；
///   · `unknown`     = 从没交换过 Hello / 已离线 ⇒ 不并进上面，只在文案里说"版本未知"。
/// 自己不计（自己是发送方）。`gated == false` 时两个数都是 0（这个 kind 对所有版本都安全）。
pub fn kind_audience(
    kind: &str,
    features_of: impl Fn(&str) -> Option<u32>,
    member_ids: &[String],
    self_id: &str,
) -> (Vec<String>, usize, bool) {
    let Some(bit) = kind_required_feature(kind) else {
        return (Vec::new(), 0, false);
    };
    let mut unsupported = Vec::new();
    let mut unknown = 0usize;
    for id in member_ids {
        if id == self_id {
            continue;
        }
        match features_of(id) {
            None => unknown += 1,
            Some(features) if features & bit == 0 => unsupported.push(id.clone()),
            Some(_) => {}
        }
    }
    (unsupported, unknown, true)
}

/// 群受众的**那句话**（与 `kind_audience` 放同一处：文案和它的触发条件是同一件事）。
///
/// 措辞上刻意说清"不会丢消息"：群 kind 不在 `MsgKind` 里，接收端按自由字符串解析
/// （本轮考古实测 v2.1.2 / v4.3.9 / v4.8.2 / v4.20.0 同一份实现），老成员看到的是**渲染退化**
/// 成原始文本，而不是整帧丢掉 —— 这句提示的价值全在"只报渲染、不制造丢消息的恐慌"。
pub fn kind_audience_hint(kind: &str, unsupported_names: &[String], unknown: usize) -> String {
    if unsupported_names.is_empty() {
        return String::new();
    }
    const SHOW_MAX: usize = 5;
    let who = if unsupported_names.len() > SHOW_MAX {
        format!(
            "{} 等 {} 名成员",
            unsupported_names[..SHOW_MAX].join("、"),
            unsupported_names.len()
        )
    } else {
        unsupported_names.join("、")
    };
    let mut hint = format!(
        "{who}的 Gosslan 版本较旧，「{kind}」消息在这些人那里会显示成一段原始文本\
         （消息本身不会丢，其他成员正常）。"
    );
    if unknown > 0 {
        hint.push_str(&format!("另有 {unknown} 位成员当前不在线、版本未知。"));
    }
    hint
}

/// 消息内容类型
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MsgKind {
    Text,
    Code,
    Image,
    File,
    System,
    /// 合并转发的聊天记录（微信式：多条消息合成一张卡片）。
    ///
    /// ⚠️ 必须在这里也列一份（而不是只加 `WIRE_KINDS`）：`MsgKind` 是**发送侧的词表**，
    /// 漏在这里就发不出这个 kind（`as_str` 编译不过）。
    /// 接收侧不再依赖它 —— `ChatMessage.kind` 从 v4.22.34 起是字符串，未知 kind 原样入库
    /// 由前端按 `is_known_kind` 显示占位（INV-P24 第 2 条），所以"漏一个变体"的代价从
    /// "对方看到一坨裸 JSON"降级成"我们发不出这种消息"。
    Merge,
    /// 表情回应（静默状态事件）。1:1 也要能回应，所以它必须同时出现在这张发送侧词表里。
    /// 发往 1:1 时受 `dm_required_features` 门控（见那个函数上那段"群/1:1 解析方式不同"的说明）。
    Reaction,
    /// 强提醒发起（静默控制事件，载荷 `RemindPayload`）。
    /// 1:1 受 `dm_required_features` 门控；群侧受众在载荷 `actors` 里显式列出（不默认全群）。
    Remind,
    /// 强提醒回执（接收端自动「已触发提醒处理」与用户主动「我知道了」共用，
    /// 载荷 `RemindAckPayload{target, stage}`）。
    RemindAck,
    /// 撤回自己发的一条消息（1:1 与群共用；群侧沿用 `KIND_RECALL` 的可靠管道）。
    Recall,
    /// 切换一条自己发的代码/文本消息的渲染方式（静默事件，不产生新气泡）。
    Render,
}

impl MsgKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            MsgKind::Text => "text",
            MsgKind::Code => "code",
            MsgKind::Image => "image",
            MsgKind::File => "file",
            MsgKind::System => "system",
            MsgKind::Merge => "merge",
            MsgKind::Reaction => "reaction",
            MsgKind::Remind => "remind",
            MsgKind::RemindAck => "remind_ack",
            MsgKind::Recall => "recall",
            MsgKind::Render => "render",
        }
    }

    pub fn from_wire_str(s: &str) -> MsgKind {
        match s {
            "code" => MsgKind::Code,
            "image" => MsgKind::Image,
            "file" => MsgKind::File,
            "system" => MsgKind::System,
            "merge" => MsgKind::Merge,
            "reaction" => MsgKind::Reaction,
            "remind" => MsgKind::Remind,
            "remind_ack" => MsgKind::RemindAck,
            "recall" => MsgKind::Recall,
            "render" => MsgKind::Render,
            _ => MsgKind::Text,
        }
    }
}

/// 一种 wire kind 在**接收侧**的语义分类。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum KindClass {
    /// 时间线内容：计未读、进会话预览、弹通知、可搜索。渲染成气泡或卡片。
    Bubble,
    /// 静默状态事件（表情回应、撤回、置顶 …）：**不进时间线** ——
    /// 不计未读、不改会话预览、不弹通知。前端按它驱动聚合视图
    /// （回应显示为气泡下方的 chip，而不是时间线上的一条）。
    Silent,
    /// 群级沉淀物（群公告）：**进时间线**（是一条发布事件，该计未读、该通知），
    /// 但**不属于"聊天历史"** —— 清空聊天记录时不得被删、清空边界也不得拦它。
    /// 这两点正是它与 Bubble 的全部差别（见 `delete_conversation` 与
    /// `group_message_blocked_by_boundary`）。
    Card,
}

/// kind 语义的**唯一判定点**。
///
/// 为什么必须收敛到一处：接收路径、会话预览、未读、通知、搜索、已读水位、
/// 清空边界、导出 —— 全都要问「这个 kind 算不算内容」。此前这个知识散在多处、
/// 各写一串 match；每加一个新 kind 就要同时改所有地方，漏一处就是静默的行为不一致
/// （最典型的症状：回个表情把会话顶到列表最前、还弹一条系统通知）。
pub const WIRE_KINDS: &[(&str, KindClass)] = &[
    ("text", KindClass::Bubble),
    ("code", KindClass::Bubble),
    ("image", KindClass::Bubble),
    ("file", KindClass::Bubble),
    ("system", KindClass::Bubble),
    // 阶段 1：表情回应 / 撤回
    ("reaction", KindClass::Silent),
    ("recall", KindClass::Silent),
    // 代码/文本消息的渲染切换：静默状态事件，只改目标消息的 kind。
    ("render", KindClass::Silent),
    // 撤回后的消息本体：仍在时间线上占位（居中灰条「消息已撤回」），故是 Bubble。
    // 它的 content 已被清空 —— 搜索、导出、已读水位因此自动正确，无需各自过滤。
    ("recalled", KindClass::Bubble),
    // 消息置顶：与表情回应同构的静默状态事件（不进时间线，只在置顶条里体现）
    ("pin", KindClass::Silent),
    // 阶段 2：群公告
    ("announcement", KindClass::Card),
    ("announcement_delete", KindClass::Silent),
    // 阶段 3：群任务 / 投票
    //
    // 任务拆成**两个 kind**，但**共用一个载荷结构**（`TodoPayload`），合并规则也相同
    // （LWW per `todo_id`）。拆的理由**只是通知口径**，不是合并语义：
    //   · `todo`（Card）：**创建**任务 —— 这是一次"发布"，该计未读、该弹通知
    //     （被指派的人得知道自己被派了活）。
    //   · `todo_update`（Silent）：改状态 / 改标题 / 换指派人 / 删除 —— 这些是**状态微调**，
    //     与 `pin` / `reaction` 同类。若也算 Card，用户每拖一次状态全群就多一条未读 + 一条通知
    //     （2026-09-16 实现时先按单 kind 做过，发现这条才拆开）。
    ("todo", KindClass::Card),
    ("todo_update", KindClass::Silent),
    // 任务详情回复（用户 2026-11-13）：与 reaction 同构的**独立事件消息**——每条回复有自己的
    // reply_id，接收端按 todo_id 折叠成平铺列表。Silent：不进聊天时间线、不计未读；
    // 对关联人（创建人 + 被指派人）的通知在 frontend maybeNotify 单独放行（同 todo_update 终态那条例外）。
    // 不塞进 TodoPayload 的数组：任务是整份 LWW，并发回复会互相丢更新（见 ReactionPayload 注释）。
    ("todo_reply", KindClass::Silent),
    ("poll", KindClass::Card),
    ("poll_vote", KindClass::Silent),
    // 合并转发的聊天记录（微信式）：一张卡片，但它是**一条聊天内容** ——
    // 该计未读、该弹通知、该进搜索、清空聊天记录时该被删、也应受清空边界约束，
    // 所以是 Bubble 而不是 Card（Card 是"群级沉淀物"，清空边界不拦它，见 KindClass）。
    ("merge", KindClass::Bubble),
    // 强提醒：发起与回执都是静默控制事件 —— 不进时间线、不计未读、不弹普通通知；
    // 强提醒自己的高优先级通知在第 3 阶段单独接，不借普通通知通道。
    ("remind", KindClass::Silent),
    ("remind_ack", KindClass::Silent),
];

/// 未知 kind 一律按 `Bubble` 处理 —— 与 `MsgKind::from_wire_str` 回退到 `Text` 同语义：
/// 宁可多显示一条，也不要把不认识的内容**静默吞掉**（对端版本更新时不丢消息）。
/// 读出口的显示 kind 归一化（**不回写数据**，行里保留原样）。
///
/// 背景（真机 2026-09-19）：4.22.1 之前接收端把消息 kind 写成了文件分类
/// （mp4 ⇒ kind="video"、m4a ⇒ kind="audio"），前端渲染链只认 text/code/image/
/// file/system/merge —— 视频消息整个退化成一段裸 JSON。发送端已收口，历史行靠这层
/// 兼容：video/audio 一律按 file 渲染（文件卡片 + subtype 图标），数据不动。
/// code 有歧义（真代码块消息同为 kind="code"），故不映射 —— 旧「代码文件」卡片
/// 的渲染退化可接受，误伤真代码块不可接受。
pub fn display_kind(kind: &str) -> String {
    match kind {
        "video" | "audio" => "file".into(),
        other => other.into(),
    }
}

pub fn kind_class(kind: &str) -> KindClass {
    WIRE_KINDS
        .iter()
        .find(|(k, _)| *k == kind)
        .map(|(_, c)| *c)
        .unwrap_or(KindClass::Bubble)
}

/// 这个 kind **在本机的词表里**吗。
///
/// 与 `kind_class` 的区别就是这条判据存在的理由：`kind_class` 对未知值**回落到 Bubble**
/// （宁可多显示一条），于是"未知"这件事在类型上看不出来。而渲染层必须能区分
/// "知道怎么显示但没专门分支" 与 "压根不认识"（INV-P24 第 2 条）⇒ 判据只能查这张表，
/// **不允许再维护第二份 kind 清单**（清单会漂移，本项目已有多次教训）。
pub fn is_known_kind(kind: &str) -> bool {
    WIRE_KINDS.iter().any(|(k, _)| *k == kind)
}

/// 未知 kind 的预览/占位文案（INV-P24 第 2 条：绝不把载荷原样甩给用户）。
///
/// 前端有一份同样的字符串（`utils/messageKinds.ts`）—— 会话列表与通知说的必须是同一句话，
/// 所以 `messageKinds.test.ts` 会直接读本常量逐项比对，防两侧漂成两个词。
pub const UNSUPPORTED_PREVIEW_LABEL: &str = "[不支持的消息]";

/// 「进时间线，但**不打扰**」—— 不计未读、不改会话预览、不弹通知。
///
/// 与 `Silent` 的区别：静默事件**根本不进时间线**（表情回应/撤回是状态，不是内容），
/// 而 `system` 要在时间线上占一行（居中灰条）。但两者都不该把会话顶起来或弹通知：
/// 此前系统消息只由 `insert_system_message` 在**本机**插入（它不碰未读与预览），
/// 所以"不打扰"是既有事实；现在加人通知要经消息管道广播给全体成员，
/// 必须把这条口径显式化，否则「X 加入了群聊」会给每个人推一条通知。
pub fn is_non_notifying_kind(kind: &str) -> bool {
    is_silent_kind(kind) || kind == "system"
}

pub fn is_silent_kind(kind: &str) -> bool {
    kind_class(kind) == KindClass::Silent
}

/// 直接查登记表（不像 `kind_class` 对未知值回落 Bubble）：未知 kind 返回 `None`。
pub fn kind_class_of(kind: &str) -> Option<KindClass> {
    WIRE_KINDS.iter().find(|(k, _)| *k == kind).map(|(_, c)| *c)
}

/// 生成 `kind NOT IN (...)` 用的 SQL 字面量列表（**从 `WIRE_KINDS` 派生**）。
///
/// 不允许在 SQL 里手写这份清单：加了新 kind 而忘了同步 SQL，就是一条静默漏判 ——
/// 而它偏偏只在下一次有人用那个功能时才暴露。
pub fn sql_kind_list(extra: &[&str], pick: impl Fn(KindClass) -> bool) -> String {
    let mut names: Vec<String> = WIRE_KINDS
        .iter()
        .filter(|(_, c)| pick(*c))
        .map(|(k, _)| format!("'{k}'"))
        .collect();
    names.extend(extra.iter().map(|k| format!("'{k}'")));
    names.join(",")
}

/// 合并转发卡片里的一条内容（`kind = "merge"` 的载荷元素）。
///
/// ## 为什么把每条消息**整份快照**进来，而不是存 msg_id 引用
///
/// 合并转发是**独立内容**：原消息被删、会话被清空之后，卡片展开仍要能看到当时的内容
/// （与收藏同一套理由）。存引用的话，接收方一清空会话，卡片就变成一串"消息不存在"。
///
/// ## 媒体只带元信息
///
/// `kind` 为 `image`/`file` 时，`content` 仍是那条消息原本的元信息 JSON
/// （`name/size/subtype/sha256`），**不复制文件本体** —— 卡片里以 `[图片] 名字` 这样的
/// 占位行展示。真要把媒体也带过去，需要"一条消息携带 N 个附件 + 逐条回源"的内容传输，
/// 是另一个量级；在那之前，**逐条转发**（会真的重发文件）就是它的补充路径。
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MergedItem {
    /// 发送者显示名。发送侧拼好（卡片要写"谁说的"，而接收方未必解析得出对方的好友昵称）。
    pub sender: String,
    pub kind: String,
    pub content: String,
    pub ts: i64,
}

/// 合并转发的载荷（微信式"聊天记录"卡片）。
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MergePayload {
    /// 卡片标题（如「群聊的聊天记录」），由发送侧按会话类型拼。
    pub title: String,
    pub items: Vec<MergedItem>,
}

/// 合并转发的条数上限。取 100 与微信一致 —— 再多既超出卡片的信息承载，也容易撞
/// [`crate::commands`] 的单条消息长度上限（5 万字符）。
pub const MAX_MERGE_ITEMS: usize = 100;

/// 解析并校验合并转发载荷。
///
/// 畸形/超限**一律报错**，不做静默截断（AI_RULES INV-005）：条数被悄悄砍掉，
/// 用户看到的是"我明明选了 12 条，对方只收到 8 条"，而没有任何提示。
pub fn parse_merge_payload(content: &str) -> Result<MergePayload, String> {
    let p: MergePayload =
        serde_json::from_str(content).map_err(|_| "合并转发的载荷不是合法 JSON".to_string())?;
    if p.items.is_empty() {
        return Err("合并转发至少要包含 1 条消息".to_string());
    }
    if p.items.len() > MAX_MERGE_ITEMS {
        return Err(format!(
            "合并转发最多 {MAX_MERGE_ITEMS} 条，当前 {} 条",
            p.items.len()
        ));
    }
    Ok(p)
}

/// 合并转发在**会话预览**里的摘要文案（解析失败也要给一句人话，不能把裸 JSON 顶到列表上）。
pub fn merge_summary(content: &str) -> String {
    match parse_merge_payload(content) {
        Ok(p) => format!("[聊天记录] {} 条", p.items.len()),
        Err(_) => "[聊天记录]".to_string(),
    }
}

// 消息在**会话列表预览**里的文案（`kind` → 人话）。
//
// 收敛到 protocol.rs 的 reason：它要同时被两处用 —— 发送路径（`commands.rs` 写会话摘要）
// 与**删消息后的重算**（`db.rs` 要把末条重建成预览文案）。这两处各写一份 match 时，
// 加一个 kind 只改一处，结果是"删掉末条后列表预览与发送时的口径不一致"。
//
// 文本类截前 30 字符：会话列表只显示一行，超出部分给省略号（**不是**截断内容本身）。
// ---------------- 会话/通知的预览文案（唯一事实源） ----------------
//
// 会话列表摘要与系统通知的正文都来自这里（Rust 侧 `protocol::preview_text` / `transport::preview_content`、
// 前端 `utils/messages.ts` 的 `previewText`）。JSON 载荷的 kind 若不给**人话**，就会把
// 「会话列表/通知显示一段 JSON」暴露给用户（用户 2026-09-17）。
//
// ⚠️ 前端 `previewText` 与本函数必须**逐项一致**（哪些 kind 给什么文案）——
// 由 `src/utils/messageKinds.test.ts` 读 `WIRE_KINDS` 与 `UNSUPPORTED_PREVIEW_LABEL` 机器比对
// （2026-09-20 起，此前只靠注释提醒"两处一起改"，那是迟早会漂的）。

/// 截断到 30 字符（与前端 `previewText` 的 default 分支同口径）。
fn truncate_preview(content: &str) -> String {
    let count = content.chars().count();
    let c: String = content.chars().take(30).collect();
    if count > 30 {
        format!("{c}…")
    } else {
        c
    }
}

/// 从 JSON 载荷里取一个字符串字段（缺失/类型不对 → `None`）。
fn json_str_field(content: &str, field: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(content)
        .ok()?
        .get(field)?
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

/// 待办预览：取标题，失败回落「[任务]」。
pub fn todo_preview(content: &str) -> String {
    match json_str_field(content, "title") {
        Some(t) => format!("[任务] {t}"),
        None => "[任务]".to_string(),
    }
}

/// 投票预览：取问题，失败回落「[投票]」。
fn poll_preview(content: &str) -> String {
    match json_str_field(content, "question") {
        Some(q) => format!("[投票] {q}"),
        None => "[投票]".to_string(),
    }
}

/// 公告预览：取正文，失败回落「[公告]」。
fn announcement_preview(content: &str) -> String {
    match json_str_field(content, "text") {
        Some(t) => format!("[公告] {t}"),
        None => "[公告]".to_string(),
    }
}

/// 单条消息 @ 名单允许携带的最大条数（超出直接截断，不报错）。
pub const MAX_GOSSIP_MENTIONS: usize = 64;

/// 一条 @ 在正文里的**落点**：谁（`id`）、当时显示成什么（`name`）、是该名字的第二次出现（`n`，1 起）。
///
/// 为什么是"第 n 次出现"而不是字符偏移：Rust 的 `String` 按字节、JS 按 UTF-16 码元，
/// 一个 emoji 就能把两端的编号错开 —— 偏移跨语言传必错。而"`@张三` 在正文里第 n 次出现"
/// 两端用同一份文本数出来是同一个东西（前端 `linkify.ts` 按同样的规则数，用例两边各钉一份）。
/// 这一份信息的唯一用途是把呈现层从"按昵称猜"改成"按身份标"（#122：群里两人同名时
/// @ 其中一个，另一个自己界面上不该亮）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MentionTarget {
    pub id: String,
    pub name: String,
    pub n: u32,
}

/// 「这条消息是机器人代发的」标记（**可选**，随群消息明文过线）。
///
/// ## 为什么它必须过线（用户 2026-12-03 实报）
/// 机器人代发的群消息以**机器人的主人（本机）**的身份上线（机器人自己没有密钥），
/// 而「这条是机器人发的」这个事实原先只写进**发送方本地库**的 `local_id`
/// （`bot:<botId>#<eventId>`），后端注释明写「不改表结构，也不进线格式」。
/// ⇒ 接收端拿到的 `local_id` 是 `msg_id`，标记丢失；前端又只能靠
/// `sender_id === 本机` 判 ⇒ **只有主人自己看得出是机器人发的**，
/// 群里其他人一律看成主人发的（用户报的就是这一格：两边看到的不一样）。
///
/// ## 三态
/// `None` = 发送方是不认识这个字段的版本（老对端）⇒ 接收端按普通群消息处理，
/// 与旧行为逐字一致（不算回归）；`Some` = 权威事实。
///
/// ## 字段
/// · `id`：机器人 id（`bots.id`）—— 头像种子与归因都用它。
/// · `name`：**发送当时**的机器人昵称快照 —— 群友本地没有这个机器人的资料
///   （机器人是主人的私产，不在群成员表里），不带名字他们只能看见一个泛泛的
///   「机器人」，两端显示的名字就不一样（用户要求「两端看到的一样」）。
/// · `md`：正文是不是 markdown（前端按富文本渲染）。
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct BotMark {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub md: bool,
}

/// `local_id` 里的机器人标记前缀：纯文本 = `bot:`，markdown = `bot-md:`。
pub const BOT_MARKER_PREFIX: &str = "bot:";
pub const BOT_MARKER_MD_PREFIX: &str = "bot-md:";

/// 从 `local_id` 解析机器人标记。
///
/// 形状：`bot[-md]:<botId>#<unique>[#<base64url(name)>]`
/// · `botId` 与 `unique` 之间用 `#`；名字是**第三段**（base64url，可缺）。
/// · 老标记（`bot:<id>#<event>`，没有第三段）照样解析得出 id 与 md，只是没有名字
///   —— 那正是本仓 2026-11-18 之前发出去的消息，解析必须容忍。
/// · 名字用 base64url：机器人昵称可以含任意字符（含 `#`、换行、中文），
///   直接拼进 `local_id` 会把分段判据弄坏。
pub fn parse_bot_marker(marker: &str) -> Option<BotMark> {
    let (md, rest) = if let Some(r) = marker.strip_prefix(BOT_MARKER_MD_PREFIX) {
        (true, r)
    } else {
        (false, marker.strip_prefix(BOT_MARKER_PREFIX)?)
    };
    let mut parts = rest.split('#');
    let id = parts.next().unwrap_or("").trim().to_string();
    if id.is_empty() {
        return None;
    }
    let _unique = parts.next();
    let name = parts.next().and_then(decode_bot_name).unwrap_or_default();
    Some(BotMark { id, name, md })
}

/// 合成落库用的 `local_id`（接收端与群历史同步都走这一份，不各拼一次）。
///
/// `unique` 用**本地**的 `msg_id` 之类：跨端不必一致，只要在本机库里唯一
/// （`messages.local_id` 上有 UNIQUE 索引，重了会被静默丢弃那条新消息）。
pub fn bot_marker(bot: &BotMark, unique: &str) -> String {
    let prefix = if bot.md {
        BOT_MARKER_MD_PREFIX
    } else {
        BOT_MARKER_PREFIX
    };
    let id = bot.id.as_str();
    let name = encode_bot_name(&bot.name);
    if name.is_empty() {
        format!("{prefix}{id}#{unique}")
    } else {
        format!("{prefix}{id}#{unique}#{name}")
    }
}

/// 机器人昵称 → base64url（无 padding）。空名返回空串（调用方据此省略第三段）。
pub fn encode_bot_name(name: &str) -> String {
    if name.is_empty() {
        return String::new();
    }
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(name.as_bytes())
}

/// base64url → 机器人昵称。解不开就当"没有名字"（不许把脏串带进界面）。
pub fn decode_bot_name(encoded: &str) -> Option<String> {
    if encoded.is_empty() {
        return None;
    }
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(encoded.as_bytes())
        .ok()?;
    String::from_utf8(bytes).ok()
}

/// 解密后的群 / 单聊消息明文（Gossip 载荷的 `kind` + `content` 那一层）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GossipPlaintext {
    pub kind: String,
    pub content: String,
    /// 这条消息 @ 了谁（设备 id）。**三态**，见 `gossip_plaintext`。
    pub mentions: Option<Vec<String>>,
    /// 每条 @ 的落点（与 `mentions` 同条数、同顺序）。**同样三态**：
    /// `None` = 发送方是不认识这个字段的版本 ⇒ 呈现层退回按昵称判（只能"更准"不能"变暗"）；
    /// `Some([])` = 这条确实一个人都没 @。畸形/半截一律整份判成 `None`，不许收下一半。
    pub mention_targets: Option<Vec<MentionTarget>>,
    /// 代码消息的显式语言（`rust` / `typescript` / `plaintext` …）。**None = 未指定**，
    /// 接收端按内容自动识别（旧行为）；老发送方不写这个键，因此解析必须容忍缺失。
    pub lang: Option<String>,
    /// 「这条是机器人代发的」标记。**三态**：`None` = 发送方不认识这个字段（老对端）
    /// ⇒ 按普通消息处理；`Some` = 权威事实（见 `BotMark`）。
    pub bot: Option<BotMark>,
}

/// 组装群 / 单聊消息的加密前明文。
///
/// `mentions` 的三态是这条协议字段的全部意义，不许压成两态：
///  - `None` ⇒ **不写这个键**。等于"发送方是不认识这个字段的版本"，
///    接收端要退回按昵称判定（INV-P24 降级：新字段只能让新版更准，不能让老对端变暗）；
///  - `Some(vec![])` ⇒ 发送方明确回答"这条没 @ 任何人"，接收端**不再**按昵称兜底。
///
/// 为什么要带 id 而不是靠昵称：昵称**可变**（改名后历史上那些 @ 就不再指向这个人）
/// 又**不唯一**（群里可以两个人同名 ⇒ 一个人被 @，两个人同时亮红点）。
pub fn gossip_plaintext(kind: &str, content: &str, mentions: Option<&[String]>) -> String {
    gossip_plaintext_with_targets(kind, content, mentions, None, None, None)
}

/// 按 `mentions` 的顺序把每条 @ 落成正文里的第 n 次出现。
///
/// `name_of` 返回**发送当时**该 id 在群里显示的昵称（昵称是可变快照，这里要的就是当时那份）。
/// 规则（前端 `linkify.ts` 必须同一条）：在正文里从左往右数 `@<name>` 的出现次数，
/// 同一个 name 的第 k 条 mention 拿到 `n = k`；名字压根不在正文里的 id 不分配落点。
pub fn build_mention_targets(
    content: &str,
    ids: &[String],
    name_of: impl Fn(&str) -> Option<String>,
) -> Vec<MentionTarget> {
    let mut seen: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    let mut out: Vec<MentionTarget> = Vec::new();
    for id in ids {
        let Some(name) = name_of(id) else { continue };
        if name.is_empty() {
            continue;
        }
        let needle = format!("@{name}");
        // 名字不出现就不分配：把 n=1 蒙到别段文字上，比"这一条没有落点"更坏
        if !content.contains(&needle) {
            continue;
        }
        let k = seen
            .entry(name.clone())
            .and_modify(|v| *v += 1)
            .or_insert(1_u32);
        if *k > MAX_GOSSIP_MENTIONS as u32 {
            continue;
        }
        out.push(MentionTarget {
            id: id.clone(),
            name,
            n: *k,
        });
    }
    out
}

/// 带落点的版本：`targets` 是三态的（`None` = 不写这个键，见 `GossipPlaintext::mention_targets`）。
///
/// `lang` **只在 `Some` 时写进 JSON**：老发送方不带这个键 ⇒ 接收端按内容自动识别（旧语义）。
pub fn gossip_plaintext_with_targets(
    kind: &str,
    content: &str,
    mentions: Option<&[String]>,
    targets: Option<&[MentionTarget]>,
    lang: Option<&str>,
    bot: Option<&BotMark>,
) -> String {
    let mut v = serde_json::json!({ "kind": kind, "content": content });
    if let Some(ids) = mentions {
        // 出网前同样洗一遍：这条命令是 IPC 公开面，去重 + 丢空串 + 封顶，
        // 免得某条路径把整份通讯录塞进每一条消息。
        let mut clean: Vec<&str> = Vec::new();
        for id in ids {
            if id.is_empty() || clean.contains(&id.as_str()) {
                continue;
            }
            clean.push(id.as_str());
            if clean.len() >= MAX_GOSSIP_MENTIONS {
                break;
            }
        }
        v["mentions"] = serde_json::json!(clean);
    }
    if let Some(ts) = targets {
        // 落点自己也要洗：空 id / 空 name / n=0 都是"半截"，留着比丢掉更容易让前端蒙错人
        let clean: Vec<&MentionTarget> = ts
            .iter()
            .filter(|t| !t.id.is_empty() && !t.name.is_empty() && t.n >= 1)
            .take(MAX_GOSSIP_MENTIONS)
            .collect();
        v["mention_targets"] = serde_json::json!(clean);
    }
    // 只在 Some 时写：None 必须保持"这个键不存在"，否则老语义（接收端自动识别）就变了。
    if let Some(l) = lang {
        v["lang"] = serde_json::json!(l);
    }
    // 机器人标记：同样只在 Some 时写。**老对端没有这个键** ⇒ 它按普通消息处理
    // （新字段只让新版更准，不让老对端变怪）；新对端拿到就按机器人身份显示。
    if let Some(b) = bot {
        v["bot"] = serde_json::to_value(b).unwrap_or(serde_json::Value::Null);
    }
    v.to_string()
}

/// 一份落点数组（已从 JSON 解析出来的 `Value`）⇒ **三态**结果。规则只此一家：
/// 线上那一份与 `messages.mention_targets` 那一列必须给同一个答案，
/// 否则"重启前后同一条消息换了意思"（#122 第二段加那一列要防的就是这个）。
///
/// 任何一条认不出来 ⇒ **整份**判成不知道：收下半截落点，前端就会把"第二个人"
/// 对到第一次出现上 —— 那比按昵称猜更错。
pub fn mention_targets_from_value(item: Option<&serde_json::Value>) -> Option<Vec<MentionTarget>> {
    let items = match item {
        // 缺失 / null / 非数组 ⇒ 不知道（老对端、老行、或那一列写坏了）
        Some(serde_json::Value::Array(items)) => items,
        _ => return None,
    };
    let mut acc: Vec<MentionTarget> = Vec::new();
    for item in items {
        let parsed = item.as_object().and_then(|o| {
            let id = o.get("id")?.as_str()?.to_string();
            let name = o.get("name")?.as_str()?.to_string();
            let n = o.get("n")?.as_u64()? as u32;
            if id.is_empty() || name.is_empty() || n < 1 {
                return None;
            }
            Some(MentionTarget { id, name, n })
        });
        match parsed {
            Some(t) if acc.len() < MAX_GOSSIP_MENTIONS && !acc.iter().any(|x| x.id == t.id) => {
                acc.push(t)
            }
            _ => return None,
        }
    }
    Some(acc)
}

/// 库里那一列（JSON 文本）⇒ 三态。解析不动 ⇒ 不知道，**不 panic、也不当成"没人被 @"**。
pub fn parse_mention_targets_column(raw: &str) -> Option<Vec<MentionTarget>> {
    mention_targets_from_value(serde_json::from_str::<serde_json::Value>(raw).ok().as_ref())
}

/// `gossip_plaintext` 的反向。**永不失败**：非 JSON 载荷按老行为退化成纯文本。
///
/// 单独放在 protocol 而不是留在 transport 里，是因为这两个函数必须**同一处**：
/// 键名与形状写两份 ⇒ 一端改了另一端只会静默判成"没有 @"，红点无声消失。
pub fn parse_gossip_plaintext(pt: &[u8]) -> GossipPlaintext {
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(pt) {
        let kind = v
            .get("kind")
            .and_then(|k| k.as_str())
            .unwrap_or("text")
            .to_string();
        let content = v
            .get("content")
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string();
        let mentions = match v.get("mentions") {
            Some(serde_json::Value::Array(items)) => {
                let mut acc: Vec<String> = Vec::new();
                for item in items {
                    if let Some(s) = item.as_str() {
                        // 空串不是设备 id：留着它，未就绪的本机（id 为空）会匹配上并假亮
                        if !s.is_empty() && !acc.iter().any(|x| x == s) {
                            acc.push(s.to_string());
                            if acc.len() >= MAX_GOSSIP_MENTIONS {
                                break;
                            }
                        }
                    }
                }
                Some(acc)
            }
            // 缺失 / null / 非数组：全都判成"不知道" ⇒ 接收端兜底按昵称判
            _ => None,
        };
        let mention_targets = mention_targets_from_value(v.get("mention_targets"));
        // 宽松归一化：非法/空一律 None（不 panic，也不把脏串带进库）。
        let lang = normalize_render_lang(v.get("lang").and_then(|l| l.as_str()));
        // 机器人标记：缺失 / 形状不对 / id 为空 ⇒ 整份判成"没有这回事"（按普通消息处理）。
        let bot = bot_mark_from_value(v.get("bot"));
        GossipPlaintext {
            kind,
            content,
            mentions,
            mention_targets,
            lang,
            bot,
        }
    } else {
        GossipPlaintext {
            kind: "text".to_string(),
            content: String::from_utf8_lossy(pt).to_string(),
            mentions: None,
            mention_targets: None,
            lang: None,
            bot: None,
        }
    }
}

/// 从明文里读机器人标记。**宽松但严格**：形状不对 / id 为空 ⇒ `None`
/// （宁可当普通消息，也不让半截标记把界面带进别的身份）。
pub fn bot_mark_from_value(item: Option<&serde_json::Value>) -> Option<BotMark> {
    let obj = item?.as_object()?;
    let id = obj
        .get("id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if id.is_empty() {
        return None;
    }
    let name = obj
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let md = obj.get("md").and_then(|v| v.as_bool()).unwrap_or(false);
    Some(BotMark { id, name, md })
}

/// 会话列表摘要 / 通知正文的预览文案。
///
/// 静默类（reaction/recall/pin/poll_vote/announcement_delete/todo_update）照理到不了预览
/// （两侧都按 `is_non_notifying_kind` 过滤），这里仍兜一层——防"某一侧的过滤条件日后变了"
/// 再把 JSON 露出去。
///
/// ⚠️ 默认分支**不再无条件透传正文**（INV-P24 第 2 条）：`text`/`system` 的正文本来就是给
/// 人看的 ⇒ 照旧截断；**表里没有的 kind**（对端版本比本机新，或 4.22.1 之前写坏的形态）
/// 载荷多半是解不开的 JSON ⇒ 原样截断就等于"界面上出现一串 JSON 字符串"（用户明确要求禁止）。
/// 文件/图片消息载荷里的用户可见文件名（`$.name`；非 JSON / 缺字段返回 None）。
///
/// 2026-12-18：会话摘要、通知、搜索结果都要能直接看到文件名，不能只剩 `[文件]` 标签。
fn media_file_name(content: &str) -> Option<String> {
    let raw = serde_json::from_str::<serde_json::Value>(content)
        .ok()?
        .get("name")?
        .as_str()?
        .to_string();
    // 读库/展示侧同样收口：旧版本或恶意对端写进 content.name 的控制符、bidi 覆盖、
    // 零宽字符、超长名不能直接进会话列表/系统通知/搜索摘要。
    crate::network::file::normalize_display_name(&raw)
}

pub fn preview_text(kind: &str, content: &str) -> String {
    // 先过一层显示归一化：库里存着 4.22.1 之前接收端写坏的 `kind="video"/"audio"` 历史行，
    // 不归一化就会被当成"未知种类" ⇒ 一条真实视频消息在列表里显示成「[不支持的消息]」。
    // `display_kind` 与气泡渲染共用同一个函数，两侧口径不会分叉。
    let kind = display_kind(kind);
    match kind.as_str() {
        "file" => {
            let mut label = "[文件]".to_string();
            if let Some(name) = media_file_name(content) {
                label.push(' ');
                label.push_str(&name);
            }
            label
        }
        "image" => {
            let parsed = serde_json::from_str::<serde_json::Value>(content).ok();
            if parsed
                .as_ref()
                .and_then(|v| v.get("sticker").and_then(|s| s.as_bool()))
                .unwrap_or(false)
            {
                "[表情]".to_string()
            } else {
                let mut label = "[图片]".to_string();
                if let Some(name) = media_file_name(content) {
                    label.push(' ');
                    label.push_str(&name);
                }
                label
            }
        }
        "code" => "[代码]".to_string(),
        "merge" => merge_summary(content),
        "todo" | "todo_update" => todo_preview(content),
        "todo_reply" => "[回复]".to_string(),
        "poll" | "poll_vote" => poll_preview(content),
        "announcement" => announcement_preview(content),
        "announcement_delete" => "[公告]".to_string(),
        "reaction" => "[回应]".to_string(),
        "recall" | "recalled" => "[撤回]".to_string(),
        "pin" => "[置顶]".to_string(),
        "remind" => "[强提醒]".to_string(),
        "remind_ack" => "[强提醒确认]".to_string(),
        other if is_known_kind(other) => truncate_preview(content),
        _ => UNSUPPORTED_PREVIEW_LABEL.to_string(),
    }
}

/// 表情回应的事件载荷（`kind = "reaction"`）。
///
/// 建模成**一串独立消息**而不是「给消息加一个可变字段」：`message_id` 是
/// `SHA-256(sender_id + nonce + payload)`，同一条业务消息不可能带不同 content 重发
/// （`gossip_engine` 的回归测试钉死了这一点）。所以「状态变化」只能是一串新事件，
/// 「当前值」由接收端按 `(seq, msg_id)` 折叠出来。
///
/// 收敛性：每个 `(target, actor, emoji)` 三元组是一个 LWW 寄存器、值为 bool。
/// 每个用户只写自己那一格 ⇒ 不存在丢更新；`(seq, msg_id)` 是全序 ⇒ 任意到达顺序收敛。
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ReactionPayload {
    /// 被回应的消息 msg_id
    pub target: String,
    /// 表情 token（如 `[赞]`），与正文里的表情语法同源
    pub emoji: String,
    /// true = 添加，false = 取消
    pub add: bool,
}

/**
 * 校验一条回应载荷（1:1 发送入口用；群侧的 `send_group_reaction` 收的是分开的参数，
 * 走的是同一套形态判据 `is_valid_emoji_token`）。
 *
 * 为什么要在发送侧挡：`target` 空 = 折叠时这条回应挂在谁身上都不知，接收端只会得到一条
 * 永远折不出来的事件；载荷干脆不是 JSON 的话，前端 `parseReaction` 会静默返回 null ⇒
 * 发送方看到一条"发出去了但什么都没有"的消息。发不出去要当场说清楚。
 */
pub fn parse_reaction_payload(content: &str) -> Result<ReactionPayload, String> {
    let p: ReactionPayload =
        serde_json::from_str(content).map_err(|e| format!("回应载荷解析失败：{e}"))?;
    if p.target.trim().is_empty() {
        return Err("回应缺少目标消息".to_string());
    }
    if !is_valid_emoji_token(&p.emoji) {
        return Err("回应表情形态非法".to_string());
    }
    Ok(p)
}

/// 校验一个表情 token 的**形态**（`[名字]`），拒掉空串、超长与控制字符。
///
/// 注意这里**不校验表情是否真的存在** —— 表情目录的唯一来源是前端的
/// `data/emojis.ts`（`EmojiPicker` 与正文渲染都从那里取）。在后端再维护一份名单
/// 就是第二个真相源，加一个表情要改两处、漏一处就出现「能选但发不出去」。
/// 后端只负责挡住畸形与超长输入，语义有效性交给前端。
pub fn is_valid_emoji_token(s: &str) -> bool {
    if !s.starts_with('[') || !s.ends_with(']') {
        return false;
    }
    if s.len() < 3 || s.len() > 32 {
        return false;
    }
    let inner = &s[1..s.len() - 1];
    // 内层不得再出现方括号（否则 `[[x]` 这类畸形会被当成合法 token）
    !inner.is_empty() && !inner.contains(['[', ']']) && !s.contains(char::is_control)
}

// ─────────────────────────── 强提醒（kind = remind / remind_ack）───────────────────────────

/// 回执 stage：接收端**自动**带出（走完提醒处理，S3）。注意 S3 只是"本机已处理"，
/// 不是"用户看到了"，更不是"用户确认"。
pub const REMIND_STAGE_ALERTED: &str = "alerted";
/// 回执 stage：用户**主动点「我知道了」**（S4）。确认知晓 ≠ 事情已完成。
pub const REMIND_STAGE_CONFIRMED: &str = "confirmed";

/// 强提醒发起载荷（`kind = "remind"`）。
///
/// 与 `ReactionPayload` 同构：一串独立静默消息、引用原消息；身份是消息自己的 `msg_id`。
/// 去重/重试/离线恢复全部复用消息管道（msg_id 不变 ⇒ `INSERT OR IGNORE` 幂等）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RemindPayload {
    /// 被提醒的原消息 msg_id
    pub target: String,
    /// 群聊：显式选定的提醒对象（device_id 名单）。私聊忽略本字段，目标恒为对方。
    /// 缺省 = 空名单 —— 第一版**不默认全群**。
    #[serde(default)]
    pub actors: Vec<String>,
    /// 「抖动」标记（工具栏「抖动」按钮发起）：复用同一条 remind 传输与回执，但接收端
    /// **只抖不弹**系统通知（前端读；用户 2026-10-15「抖动就可以了，不要接强提醒的弹窗通知」）。
    /// 缺省 = 普通强提醒。`skip_serializing_if` 让 false 不出现在 JSON 里 —— 普通提醒（含群侧
    /// 本模块自己序列化的那份）载荷逐字节不变。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shake: bool,
    /// 独立窗口抖动：不锚定任何消息、不回执、不折叠强提醒。`target` 允许为空。
    /// 缺省 = 普通强提醒；只有声明了 `CONTENT_FEATURE_NUDGE` 的对端才会收到。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub nudge: bool,
}

/// 强提醒回执载荷（`kind = "remind_ack"`）：S3（自动）与 S4（主动）共用一种帧，
/// 由 `stage` 区分；confirmed 在折叠时恒胜 alerted。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RemindAckPayload {
    /// 对应的 `remind` 事件 msg_id（不是原消息 id）
    pub target: String,
    /// alerted | confirmed（见常量）
    pub stage: String,
}

/// 单次提醒的受众名单上限（防超长名单打帧；群规模本身也远小于此）。
pub const REMIND_ACTORS_MAX: usize = 512;

/// 校验发起载荷（1:1 发送入口用；群侧命令将来收分开参数、走同一套形态判据）。
pub fn parse_remind_payload(content: &str) -> Result<RemindPayload, String> {
    let p: RemindPayload =
        serde_json::from_str(content).map_err(|e| format!("强提醒载荷解析失败：{e}"))?;
    // 独立抖动不锚定消息，target 允许为空；普通强提醒仍必须指向一条真实消息。
    if !p.nudge && p.target.trim().is_empty() {
        return Err("强提醒缺少目标消息".to_string());
    }
    if p.actors.len() > REMIND_ACTORS_MAX {
        return Err("强提醒对象超过上限".to_string());
    }
    Ok(p)
}

/// 校验回执载荷：target 非空、stage 只收两档。
pub fn parse_remind_ack_payload(content: &str) -> Result<RemindAckPayload, String> {
    let p: RemindAckPayload =
        serde_json::from_str(content).map_err(|e| format!("强提醒回执载荷解析失败：{e}"))?;
    if p.target.trim().is_empty() {
        return Err("强提醒回执缺少目标".to_string());
    }
    if p.stage != REMIND_STAGE_ALERTED && p.stage != REMIND_STAGE_CONFIRMED {
        return Err("强提醒回执阶段非法".to_string());
    }
    Ok(p)
}

/// 群受众成员校验：按"当前在册成员集合"把名单劈成（有效, 无效）两半，保持原顺序。
///
/// 群成员权限变化（移除）后发送/重发必须重跑这一步 —— 被移出的人不该再收到提醒、
/// 也不该还能确认（见 §六.2）。调用点在拿到劈分结果后：有效名单为空 ⇒ 整次提醒判失败。
pub fn partition_remind_actors<'a>(
    actors: &'a [String],
    known_members: &HashSet<String>,
) -> (Vec<&'a str>, Vec<&'a str>) {
    let mut good = Vec::new();
    let mut bad = Vec::new();
    for a in actors {
        if known_members.contains(a) {
            good.push(a.as_str());
        } else {
            bad.push(a.as_str());
        }
    }
    (good, bad)
}

/// 群任务（`kind = "todo"`）。
///
/// 任务是**单一寄存器**：一条任务 = 一个 `todo_id` + 它的标题/指派人/状态，
/// 合并规则 **LWW per `todo_id`，版本 `(seq, msg_id)`**。
///
/// 谁写：任意成员创建；**被指派人或创建者**可改状态；**创建者或群主**可改标题/指派人/删除。
/// 授权在命令层判定（`commands::may_update_todo`）—— 载荷里的 `creator` 由服务端从库里
/// 读原值回填，客户端不能自己填，否则"谁有权改"就成了客户端说了算。
///
/// ⚠️ 状态是**任务级**的（一条任务一个状态），不是"每人各自一格"。用户 2026-09-16 定了四态
/// 且**手动选**（不做截止时间）：代价是并发改状态时按 LWW 收敛，后写者胜 ——
/// 对"一条任务当前处于什么阶段"这种单值语义，LWW 就是期望行为（看板类工具都这样）。
/// 待办描述里附带的图片（**仅元数据**，真实字节走群文件管线投递，见 `commands.rs`）。
///
/// 与消息图片同源：用 `sha256`（= cid）作为跨端去重与本地落盘的文件名，
/// 接收方按 `sha256` 在本地 `todo_images/` 目录解析；缺失则触发补取。
/// 所有字段 `#[serde(default)]` ⇒ 旧版只发 `todo_id/title/...` 的载荷也能解析（向后兼容）。
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct TodoImage {
    /// 跨端唯一 id（= 文件 sha256 / cid），落盘文件名与去重键
    #[serde(default)]
    pub id: String,
    /// 原始文件名（展示用）
    #[serde(default)]
    pub name: String,
    /// 字节大小
    #[serde(default)]
    pub size: u64,
    /// 文件 sha256（与 `id` 同值，落盘/校验用）
    #[serde(default)]
    pub sha256: String,
    /// 子类型（image / 其它），决定聊天卡片里是缩略图还是文件块
    #[serde(default)]
    pub subtype: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct TodoPayload {
    pub todo_id: String,
    pub title: String,
    /// 指派的成员 device_id（**至少一人**：用户明确「可以给一个或多个人」，
    /// 由命令层校验"非空且都是群成员"）
    #[serde(default)]
    pub assignees: Vec<String>,
    /// 任务状态，取值见 [`TODO_STATUSES`]。缺省 = 待办 ⇒ 历史/异常载荷也能解析成一条合法任务。
    #[serde(default = "default_todo_status")]
    pub status: String,
    /// 创建者（改/删的授权判据；由命令层回填，不接受客户端自报）
    #[serde(default)]
    pub creator: String,
    /// 删除标记（墓碑）：定义层的 LWW 值为它
    #[serde(default)]
    pub deleted: bool,
    /// 长文本描述（用户 2026-09-17 优化：待办要能写详细说明）。缺省空串 ⇒ 旧载荷兼容。
    #[serde(default)]
    pub description: String,
    /// 描述里附带的图片（仅元数据；真实字节走群文件管线）。缺省空 ⇒ 旧载荷兼容。
    #[serde(default)]
    pub images: Vec<TodoImage>,
    /// 是否已归档（用户 2026-09-17：完成/过期/不用的任务可归档）。缺省 false。
    #[serde(default)]
    pub archived: bool,
    /// 任务优先级（**三档**：`high` 紧急 / `normal` 常规 / `low` 不急）。
    /// 缺省 = 常规 ⇒ 这一版之前建的历史任务、以及旧版本对端发来的载荷，读出来都是
    /// "常规"，不是"没优先级"（把缺数据读成第三种状态会让界面要么空白要么瞎猜）。
    /// 谁能改：创建者 / 群主 / 当前被指派人（命令层的宽档，见 `may_change_todo`）。
    #[serde(default = "default_todo_priority")]
    pub priority: String,
    /// 任务**类型**（三档：`task` 普通任务 / `requirement` 需求 / `bug` 缺陷，
    /// 取值见 [`TODO_CATEGORIES`]）。列表里三者同列，靠 tag 区分（用户 2026-09-29）。
    ///
    /// 字段名刻意**不叫 `kind`**：本仓的 `kind` 固定指线上消息类型（`WIRE_KINDS`），
    /// 载荷里再来一个同名会在同一段代码里撞车。
    ///
    /// 缺省 = 普通任务 ⇒ 这一版之前的历史任务、以及旧版本对端发来的载荷，读出来是「普通任务」，
    /// 不是「没类型」（与 `priority` 同一口径：把缺数据读成第三种状态会让界面空白或瞎猜）。
    /// ⚠️ 与消息层的 `kind` 无关：这条任务的类型改动仍然走 `todo_update` 那条静默通道，
    /// **不新增消息类型**（见 [`crate::protocol::WIRE_KINDS`] 的「不许扩散」约束）。
    #[serde(default = "default_todo_category")]
    pub category: String,
    /// 自定义类型名（仅 `category == "custom"` 时有意义；非自定义类型一律由服务端清空）。
    /// 用户 2026-10-12：任务类型要能自己输入。长度上限见 [`TODO_CUSTOM_CATEGORY_MAX_LEN`]。
    #[serde(default)]
    pub custom_category: String,
    /// 自定义类型的**图标**（仅 `category == "custom"` 时有意义；非自定义类型一律由服务端清空）。
    /// 用户 2026-10-14：「任务类型自定义是可以自己输入，自定义类型名称，图标」。
    ///
    /// 存的是 [`TODO_CUSTOM_ICONS`] 里的**键名**，不是 emoji、也不是组件名：
    /// · emoji 跨端字体不一（同一枚 🔧 在 Windows/鸿蒙上可能落回方框），而图标在这里承担"扫一眼分类"；
    /// · 组件名会把前端的实现细节写进线上载荷，对端拿到一个它没有的组件就只剩空白。
    /// 空串 = 没挑 ⇒ 两端都画默认那枚（`tag`），不是"没有图标"。
    /// `#[serde(default)]` ⇒ 旧版本对端发的载荷读出来是空串，行为与"没挑"一致（不猜、不报错）。
    #[serde(default)]
    pub custom_icon: String,
    /// 群内**固定**任务编号（1 起递增、组内唯一、永不复用）。
    ///
    /// 分配只有一处（`db::next_todo_number`），**创建那一刻**定下来；之后每一次改状态 /
    /// 改标题 / 归档 / 还原都从原定义里带过来（`send_group_todo_update` 读 `def.number`），
    /// 所以它是这条任务的"绝对坐标"——「#7 完成了」在成员各自库里指的是同一条。
    /// `#[serde(default)]` ⇒ 0 = 旧版本对端（或本改动之前的历史数据）建的无号任务，
    /// 前端遇到 0 不显示编号（不猜、不补号，见 `src/utils/todos.ts` 的 `resolveTodoNumbers`）。
    #[serde(default)]
    pub number: i64,
    /// 状态变为「完成」的**权威**时间戳（ms）。由 `send_group_payload` 在 `status=="done"`
    /// 时填 `db::now_ms()`，不接受客户端自报 ⇒ 7 天自动归档的计时起点可信。
    /// `None` = 从未完成过（或旧载荷）。
    #[serde(default)]
    pub done_at: Option<i64>,
    /// 关联时间（可选）：**只到年月日的日历日**，形如 `YYYY-MM-DD`。
    ///
    /// 语义刻意不是时间戳：用户选的是"那一天"，不做时区换算 —— 本机选 2026-11-04，
    /// 别台设备读到的也是 2026-11-04（存 `00:00` 再按 UTC/本地解释会在跨时区时变成前一天/后一天）。
    /// `None` = 没填 / 已清空；空串由命令层归一成 `None`。
    /// `#[serde(default)]` ⇒ 旧载荷（键不存在）与旧版本对端读出来都是 `None`，不报错。
    #[serde(default)]
    pub related_on: Option<String>,
    /// 任务标签（**多选**，用户 2026-11-05）：一个任务可挂多个标签，顺序即展示顺序。
    ///
    /// `#[serde(default)]` ⇒ 旧版本对端发的载荷读出来是空数组（不报错、不当标题）；
    /// 本端更新时会把"键不存在"当作**没说**并沿用旧定义里的标签（见 `latest_todo_def` 的
    /// `carry_tags`），避免老客户端改一次状态就把标签抹光。显式空数组 `[]` = 明确清空。
    /// 单条上限见 [`TODO_TAG_MAX_LEN`]，条数上限见 [`TODO_MAX_TAGS`]；归一/去重在
    /// [`normalize_todo_tags`]，数据库另有 `(todo_id, tag)` 唯一约束兜底。
    #[serde(default)]
    pub tags: Vec<String>,
    /// 关联来源任务（可选，用户 2026-11-13）：基于另一条任务新建时记下那条的 `todo_id`。
    ///
    /// 两条任务**各自独立管理**（状态/指派/归档互不影响），这一格只是"它是从哪条来的"溯源指针，
    /// 详情里据此画出"来源任务 / 被关联任务"。单值 ⇒ 走任务本身的 LWW 即可，无并发追加问题。
    /// `#[serde(default)]` ⇒ 旧载荷 / 旧版本对端读出来是 `None`（不报错、不当关联）。
    /// 只在**创建**时由命令层校验"来源确是本群任务"后写入；更新一律沿用原值。
    #[serde(default)]
    pub linked_from: Option<String>,
    /// 主负责人（0 或 1 人，用户 2026-12-14 拍板）：推进任务、确保下一步有人负责。
    ///
    /// `None` = 没有主负责人（新责任模型下即「待接手」）；`Some(id)` = 该设备负责
    /// （真人才可当负责人，`bot:` 假身份不参与）。
    /// `#[serde(default)]` ⇒ 旧载荷（键不存在）读出来是 `None`；读取端按“没带=沿用”
    /// 保住已知值（见 `commands/group_files.rs::latest_todo_def` 与前端
    /// `src/utils/todos.ts::carryAbsentTodoFields`，两处必须同批改）。
    #[serde(default)]
    pub owner_id: Option<String>,
    /// 验收人（0 到多；首期 UI 最多 1 人，字段保持数组以便后续放宽）。
    ///
    /// 非空 ⇒ 该任务需要验收；「待验收」由最近一次 `review_requested` 事件派生，
    /// 不落独立状态（`status` 仍是五态）。显式空数组 `[]` = 明确清空；键不存在 = 沿用。
    #[serde(default)]
    pub reviewer_ids: Vec<String>,
    /// 截止日期（可选）：只到年月日的**日历日**，形如 `YYYY-MM-DD`，与 `related_on`
    /// 同一口径（不做时区换算）。`None` = 没填 / 已清空；键不存在 = 沿用。
    ///
    /// 与 `related_on`（关联时间）是两个概念：本字段才参与逾期派生与截止提醒。
    #[serde(default)]
    pub due_at: Option<String>,
    /// 责任模型版本：`"v2"` = 新责任模型（`send_group_todo` 创建时写），
    /// `""` = 旧版任务（无 `owner_id`/验收/阻塞语义）。
    ///
    /// 只在创建时由命令层写入、更新沿用；键不存在时读取端按旧版处理。
    /// 这是“旧任务不迁移进待接手”的判据：没有它就无法区分
    /// 「新任务故意不设负责人」与「旧任务本来就没有负责人」。
    #[serde(default)]
    pub model: String,
    /// 最近一次**动作**的事件上下文（用户 2026-12-14：通知收件人要确定性的“发生了什么”）。
    ///
    /// 由命令层按动作生成，**不接受客户端自报**；普通编辑（改标题/描述/标签等）保留上一份。
    /// `None` = 还没发生过动作 / 旧载荷。
    #[serde(default)]
    pub event: Option<TodoEventCtx>,
}

/// 任务动作的事件上下文（`TodoPayload.event`）。
///
/// 为什么把“这次发生了什么”写进定义里：通知收件人必须在**收到消息那一刻**就能算出来，
/// 而客户端对比前后定义在离线补发/乱序/多端并发下不可靠（甚至拿不到前一份）。
/// `prev_*` 只服务通知收件人计算（例如“旧主负责人”），**不参与**折叠、展示与判权。
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct TodoEventCtx {
    /// 这一次动作的**唯一标识**（后端生成 UUID）。
    ///
    /// 普通编辑会沿用上一条事件（阶段/原因不能因为改标题就消失），所以接收端不能只看
    /// “载荷里有 event”就当成一次新动作 —— 通知必须按这个 id 去重（同一次动作经多条
    /// 投递路径/多次普通编辑重放时只弹一次）。
    #[serde(default)]
    pub action_id: String,
    /// 事件类型，取值见 [`TODO_EVENT_TYPES`]。
    #[serde(default)]
    pub event_type: String,
    /// 原因/说明（延期、阻塞、退回、关闭必填；上限见 [`MAX_TODO_NOTE_LEN`]）。
    #[serde(default)]
    pub note: String,
    /// 这次动作发生前的主负责人（通知“旧主负责人”用）。
    #[serde(default)]
    pub prev_owner_id: Option<String>,
    /// 这次动作发生前的指派人名单（通知“被移出协作的人”用）。
    #[serde(default)]
    pub prev_assignees: Vec<String>,
    /// 这次动作发生前的验收人名单（改派验收人时通知旧的用）。
    #[serde(default)]
    pub prev_reviewer_ids: Vec<String>,
}

/// 任务详情回复的单条长度上限（字符）。回复是轻量讨论，不是第二份描述。
pub const MAX_TODO_REPLY_LEN: usize = 2000;

/// 任务详情回复载荷（`kind = "todo_reply"`，用户 2026-11-13）。
///
/// 与 [`ReactionPayload`] 同构：**一串独立事件消息**，不是给任务加可变数组。
/// 任务是整份 payload 的 LWW 寄存器，若把回复塞成数组，两个成员离线各回一条、
/// 上线后各自带全量数组重放 ⇒ 互相丢更新。每条回复有自己的 `reply_id`（UUID），
/// 接收端按 `todo_id` 折叠成平铺列表，任意到达顺序收敛（去重靠 msg_id 的 INSERT OR IGNORE）。
///
/// `parent_reply_id`：回复某条回复时填那条的 `reply_id`，界面据此画"A 回复 B"，
/// **只引用一层、不嵌套渲染**（用户明确要求不要无限递归回复界面）。
/// 作者与时间不在载荷里：作者 = 消息 `sender_id`（签名不可伪造），时间 = 消息 ts。
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TodoReplyPayload {
    /// 被回复的任务 todo_id
    pub todo_id: String,
    /// 这条回复自己的 id（UUID，创建时生成）
    pub reply_id: String,
    /// 回复的目标回复（可选）：None = 直接回复任务；Some = 回复某条回复（平铺引用，不嵌套）
    #[serde(default)]
    pub parent_reply_id: Option<String>,
    /// 回复正文（删除墓碑事件时为空串，由删除标记区分）
    pub text: String,
    /// 删除墓碑：true = 作者删除自己这条回复（同 reply_id 再发一条事件，text 空）。
    ///
    /// 复用 `todo_reply` kind 而不新增线上 kind：旧端收到后 `parseTodoReply` 因空正文忽略它
    /// （仍显示原回复，属于可接受的降级），新端折叠时按 (todo_id, reply_id) 与作者匹配隐藏原回复。
    #[serde(default)]
    pub deleted: bool,
}

/// 校验一条任务回复载荷（发送侧挡畸形：缺任务/缺 id/空文本/超长都发不出去要当场说清楚）。
/// 删除墓碑允许空正文（只要求 todo_id + reply_id）。
pub fn parse_todo_reply_payload(content: &str) -> Result<TodoReplyPayload, String> {
    let p: TodoReplyPayload =
        serde_json::from_str(content).map_err(|e| format!("任务回复载荷解析失败：{e}"))?;
    if p.todo_id.trim().is_empty() {
        return Err("回复缺少目标任务".to_string());
    }
    if p.reply_id.trim().is_empty() {
        return Err("回复缺少标识".to_string());
    }
    if p.deleted {
        return Ok(p);
    }
    let text = p.text.trim();
    if text.is_empty() {
        return Err("回复内容不能为空".to_string());
    }
    if text.chars().count() > MAX_TODO_REPLY_LEN {
        return Err(format!("回复不能超过 {MAX_TODO_REPLY_LEN} 字"));
    }
    Ok(p)
}

/// 任务状态的**唯一取值表**（用户 2026-09-16 定的四态）。
///
/// 与前端 `src/utils/todos.ts` 的 `TODO_STATUSES` **必须一致**，
/// 由 `src/utils/messageKinds.test.ts` 读本文件逐项比对（与 `WIRE_KINDS` 同一套跨语言契约）。
///
/// ⚠️ 状态是**手动选**的：没有截止时间、也没有"过了日期自动变延期"这回事 ——
/// 「延期」就是人手动标出来的一个状态。
///
/// `impossible`（做不了，2026-10-12）与 `done` 同族，是**终态**：不再计入未完成徽标、
/// 可被归档（命令层把归档门从「仅完成」放宽为「完成/做不了」），首次进入时与 done
/// 一样记 `done_at`（复用 7 天自动归档）。位置放在 done 前一档：菜单/分组按
/// 「在办 → 延期 → 做不了 → 完成」的语义递进排列。
pub const TODO_STATUSES: [&str; 5] = ["todo", "doing", "overdue", "impossible", "done"];

/// 任务是否进入终态（完成 / 做不了）。终态共用归档门、`done_at` 与"可还原回待办"。
pub fn todo_status_is_terminal(s: &str) -> bool {
    matches!(s, "done" | "impossible")
}

/// 缺省状态（新建的任务 = 待办）。也是 `status` 字段缺失时的解析回落值。
pub fn default_todo_status() -> String {
    "todo".to_string()
}

/// 状态取值是否合法（命令层校验用；未知值一律拒收，避免脏状态流进群里）。
pub fn todo_status_is_valid(s: &str) -> bool {
    TODO_STATUSES.contains(&s)
}

/// 关联时间是否合法：**严格的** `YYYY-MM-DD` 日历日。
///
/// 拒绝 02-30 这类"形状对、日子不存在"的值；也不接受 `YYYY/M/D`、带时分的字符串。
/// 与前端 `src/utils/todos.ts::isTodoRelatedOn` 同一口径（前端另有单测，Rust 侧见本文件 `#[cfg(test)]`）。
pub fn todo_related_on_is_valid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let digits_ok =
        |range: std::ops::Range<usize>| b[range.clone()].iter().all(|c| c.is_ascii_digit());
    if !digits_ok(0..4) || !digits_ok(5..7) || !digits_ok(8..10) {
        return false;
    }
    let year: u32 = match s[0..4].parse() {
        Ok(v) => v,
        Err(_) => return false,
    };
    let month: u32 = match s[5..7].parse() {
        Ok(v) => v,
        Err(_) => return false,
    };
    let day: u32 = match s[8..10].parse() {
        Ok(v) => v,
        Err(_) => return false,
    };
    if year == 0 || !(1..=12).contains(&month) {
        return false;
    }
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => return false,
    };
    (1..=days_in_month).contains(&day)
}

/// 任务**责任模型**版本号：新责任模型（主负责人 / 验收人 / 阻塞 / 截止）写 `"v2"`。
///
/// 与前端 `src/utils/todos.ts::TODO_MODEL_V2` 必须同值；跨语言守卫见
/// `src/utils/messageKinds.test.ts`。空串 = 旧版任务（ADR-0026）。
pub const TODO_MODEL_V2: &str = "v2";

/// 责任模型版本是否可接受（只认空串与 `"v2"`：未知值一律拒收，避免脏版本流进群里）。
pub fn todo_model_is_valid(s: &str) -> bool {
    s.is_empty() || s == TODO_MODEL_V2
}

/// 截止日期是否合法：与 `related_on` 同一条“严格日历日”口径（同一格语义，不另写一份校验）。
pub fn todo_due_at_is_valid(s: &str) -> bool {
    todo_related_on_is_valid(s)
}

/// 任务**动作**的取值表（ADR-0026 §5）：`update_group_todo` 的 `action` 参数只认这些。
///
/// 与前端 `src/utils/todos.ts::TODO_ACTIONS` 必须同序同值（跨语言守卫同上）；
/// 归档/还原仍走原来的 `archived` / 状态字段，不在本表里。
pub const TODO_ACTIONS: [&str; 11] = [
    "take",
    "assign",
    "change_due",
    "block",
    "decide",
    "submit_review",
    "approve",
    "reject",
    "complete",
    "close",
    "reopen",
];

/// 动作取值是否合法（命令层校验用；未知动作一律拒收）。
pub fn todo_action_is_valid(s: &str) -> bool {
    TODO_ACTIONS.contains(&s)
}

/// 任务**事件**的取值表（`TodoPayload.event.event_type`）：只由命令层按动作生成。
///
/// 与前端 `src/utils/todos.ts::TODO_EVENT_TYPES` 必须同序同值（跨语言守卫同上）。
pub const TODO_EVENT_TYPES: [&str; 12] = [
    "taken",
    "assigned",
    "reassigned",
    "due_changed",
    "blocked",
    "decided",
    "review_requested",
    "review_approved",
    "review_rejected",
    "completed",
    "closed",
    "reopened",
];

/// 事件类型是否合法。
pub fn todo_event_type_is_valid(s: &str) -> bool {
    TODO_EVENT_TYPES.contains(&s)
}

/// 一次动作的原因/说明上限（字符数）。原因是一句话，不是第二段描述。
///
/// 与前端 `src/utils/todos.ts::MAX_TODO_NOTE_CHARS` 同值（跨语言守卫同上）。
pub const MAX_TODO_NOTE_LEN: usize = 200;

/// 原因/说明是否合法（空串合法 = 该事件不要求原因；长度按字符数算）。
pub fn todo_note_is_valid(s: &str) -> bool {
    s.chars().count() <= MAX_TODO_NOTE_LEN
}

/// 一条任务最多几个验收人。首期 UI 只放 1 位，字段上限放宽到 10 便于后续产品决定，
/// 但后端仍要有一个硬上限（与前端 `TODO_MAX_REVIEWERS` 同值）。
pub const TODO_MAX_REVIEWERS: usize = 10;

/// 任务优先级的**唯一取值表**（三档，用户 2026-09-29：只分三级、默认中等）。
///
/// 与前端 `src/utils/todos.ts` 的 `TODO_PRIORITIES` 必须一致，**已有跨语言守卫**
/// （`src/utils/messageKinds.test.ts` 直接读本文件比对表体与缺省值，同 `TODO_STATUSES` 那一格）。
/// 加一档 = 两张表各加一个值 + 前端那张 label/class 表补齐；只改一侧会在单测里当场红。
pub const TODO_PRIORITIES: [&str; 3] = ["high", "normal", "low"];

/// 缺省优先级 = 常规。也是载荷里 `priority` 缺失时的解析回落值。
pub fn default_todo_priority() -> String {
    "normal".to_string()
}

/// 优先级取值是否合法（命令层校验用；未知值一律拒收，与状态同口径）。
pub fn todo_priority_is_valid(s: &str) -> bool {
    TODO_PRIORITIES.contains(&s)
}

/// 任务**类型**的唯一取值表（三档，用户 2026-09-29：任务 / 需求 / 缺陷，同一张列表用 tag 区分）。
///
/// 与前端 `src/utils/todos.ts` 的 `TODO_CATEGORIES` 必须同序同值，由
/// `src/utils/messageKinds.test.ts` 读本文件逐项比对（与 `TODO_PRIORITIES` 同一套跨语言契约，
/// 含**缺省值**：旧载荷没有这一格时两侧必须回落成同一个类型）。
/// 加第四种 = 两张表各加一个值 + 前端 label/class 两张表补齐；只改一侧当场红。
pub const TODO_CATEGORIES: [&str; 4] = ["task", "requirement", "bug", "custom"];

/// 缺省类型 = 普通任务。也是载荷里 `category` 缺失时的解析回落值。
pub fn default_todo_category() -> String {
    "task".to_string()
}

/// 类型取值是否合法（命令层校验用；未知值一律拒收，与状态/优先级同口径）。
pub fn todo_category_is_valid(s: &str) -> bool {
    TODO_CATEGORIES.contains(&s)
}

/// 自定义类型名上限（与标题一样按字符数，胶囊/编号行只放得下一个短语）。
pub const TODO_CUSTOM_CATEGORY_MAX_LEN: usize = 20;

/// 自定义类型可选的**图标键**白名单（用户 2026-10-14：自定义类型除了名字还要能挑图标）。
///
/// 线上只传这里的键名，两端各自映射到图标库里的组件 —— 于是载荷里既没有 emoji 的字体风险，
/// 也没有把前端组件名写进协议的实现泄漏。顺序与前端 `src/utils/todos.ts` 的
/// `TODO_CUSTOM_ICONS` 必须同序同值（同 `TODO_CATEGORIES` 那条跨语言守卫的口径，
/// 由 `lib_compat_gating_tests.rs` 逐值对账）。
///
/// 10 枚是一屏放得下的上限：再多选择器就要滚，而"挑一枚认得出形状的"本来不需要几十个选项。
pub const TODO_CUSTOM_ICONS: [&str; 10] = [
    "tag", "flag", "star", "zap", "wrench", "heart", "book", "clock", "target", "sparkles",
];

/// 默认那枚图标键（自定义类型没挑、或旧对端不认识这一格时，两端画同一个形状）。
pub const TODO_CUSTOM_ICON_DEFAULT: &str = "tag";

/// 单个任务标签的长度上限（按字符数）。标签是"扫一眼分类"的短语，不是第二段描述。
pub const TODO_TAG_MAX_LEN: usize = 20;

/// 一个任务最多挂多少个标签。与前端 `src/utils/todos.ts::TODO_MAX_TAGS` 同值，
/// 由 `src/utils/messageKinds.test.ts` 的跨语言契约守卫核对。
pub const TODO_MAX_TAGS: usize = 10;

/// 标签归一：去首尾空白、丢掉空串、按**首次出现顺序**去重。
///
/// 去重按 `to_lowercase()` 判等（用户 2026-11-05 拍板：不区分大小写），但**保留首次出现的写法**：
/// `["Bug", "bug"]` 归成 `["Bug"]`，后来的写法只用于命中，不会产生第二条候选。
///
/// 去重在这里也要兜一层：界面允许"自定义输入 + 历史候选"两条路加同一个词，
/// 数据库的 `(todo_id, tag)` 唯一约束是最后一道闸（反例自证见 `db/migration_tests.rs`），
/// 不是唯一一道。
pub fn normalize_todo_tags(raw: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in raw {
        let t = t.trim();
        if t.is_empty() {
            continue;
        }
        let lowered = t.to_lowercase();
        if out.iter().any(|x| x.to_lowercase() == lowered) {
            continue;
        }
        out.push(t.to_string());
    }
    out
}

/// 归一后的标签是否合法：条数 ≤ [`TODO_MAX_TAGS`]、每条 ≤ [`TODO_TAG_MAX_LEN`] 字符。
/// 空列表合法（= 不挂标签）。
pub fn todo_tags_are_valid(tags: &[String]) -> bool {
    tags.len() <= TODO_MAX_TAGS
        && tags
            .iter()
            .all(|t| !t.is_empty() && t.chars().count() <= TODO_TAG_MAX_LEN)
}

/// 终态（完成 / 做不了）满多少天算"自动归档"。
///
/// ⚠️ 与前端 `src/utils/todos.ts::TODO_AUTO_ARCHIVE_DAYS` 是**同一个数**：归档是前端算的
/// （`isEffectivelyArchived`），但"已归档任务全体成员可删"这条判权在后端也要用它 ——
/// 两边不一致的表现是「界面有删除按钮、点了被拒」/「能删的却不出按钮」。
/// 判据：`todos.test.ts#自动归档天数与后端常量同值` 读本文件现比。
pub const TODO_AUTO_ARCHIVE_DAYS: i64 = 7;

/// 图标键是否合法。空串在这里**不**算合法 —— "没挑"由服务端规范化成默认那枚，
/// 不接受客户端把空串当成第三种状态传来（与状态/优先级/类型"未知值一律拒收"同口径）。
pub fn todo_custom_icon_is_valid(s: &str) -> bool {
    TODO_CUSTOM_ICONS.contains(&s)
}

/// 群公告的载荷（`kind = "announcement"`）。
///
/// 「当前公告」= 按 `(seq, msg_id)` 取最大的那条（**不是**墙上时间）——
/// 只有群主能发，而群主的 Lamport 时钟单调，自己两条公告不可能同 seq，
/// tie-break 只是防御。`ann_id` 取发布事件自身的 msg_id，不需要额外的生成器。
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AnnouncementPayload {
    pub text: String,
}

/// 公告删除（`kind = "announcement_delete"`）：墓碑，携带被删公告的 ann_id。
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct AnnouncementDeletePayload {
    pub ann_id: String,
}

/// 消息置顶的事件载荷（`kind = "pin"`）。
///
/// 与撤回/回应同构：一串独立事件，每个 `target` 是一个按 `(seq, msg_id)` 定序的
/// LWW 寄存器（值 = 是否置顶）。任意成员都能置顶/取消（可逆、低风险），
/// 与「仅群主可改名」那类不可逆操作不同。
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PinPayload {
    /// 被置顶的消息 msg_id
    pub target: String,
    /// true = 置顶，false = 取消置顶
    pub pinned: bool,
}

/// 撤回的事件载荷（`kind = "recall"`）。
///
/// 与表情回应同构：撤回也是**一串独立事件**而非"改一个字段"，
/// 因为 `message_id` 绑定了 payload，同一条消息不可能带不同 content 重发。
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct RecallPayload {
    /// 被撤回的消息 msg_id
    pub target: String,
}

/// 撤回窗口：超过它就不再允许撤回（发送端强制；接收端不校验对方时钟）。
pub const RECALL_WINDOW_MS: i64 = 300_000;

/// **可撤回**的消息类型 = 用户写/发的全部内容（2026-10-28 负责人改口径：
/// 「5 分钟内的消息必须能撤回，所有文件格式类型都要支持」）。
///
/// 历史：5.6.0 曾把附件排除在外，理由是撤回只改**消息行**、停不掉传输 ——
/// 对着还在传的文件按撤回会得到"气泡已撤回、字节照样在发"。这条理由现在由
/// `commands::files::cancel_transfer_for_recalled_message` 消掉：撤回前先走
/// 「取消发送」那整套（本地收尾 + `FileCancel` 帧），所以附件可以撤回。
///
/// 机器事件（system / pin / reaction / remind / recall / todo / announcement…）**作者本人**
/// 撤不了：它们不是用户写的内容，没有「撤回」这个语义。
/// 群主特权那一档**共用这一份分母**（差别只有「不看作者、不看时限」），理由见
/// `RecallAuthority` 上面那段——卡片没有独立真源，撤卡就是删本体。
///
/// ⚠️ 前端 `src/utils/recall.ts::RECALLABLE_KINDS` 是同一份口径（网络两侧都要拦：
/// 老端可能没拦、直接发来一条对附件消息的撤回），`recall.test.ts` 会现读这里对账。
pub const RECALLABLE_KINDS: [&str; 5] = ["text", "code", "merge", "image", "file"];

/// 这种消息能不能撤回（唯一定义处，见 `RECALLABLE_KINDS` 的理由）。
pub fn is_recallable_kind(kind: &str) -> bool {
    RECALLABLE_KINDS.contains(&kind)
}

/// 两档**共用同一个可撤分母** `RECALLABLE_KINDS` —— 这一度写成了"群主档多三张卡"，
/// 那是**假事实**（2026-10-28 review 抓到）：群任务卡、群公告、投票卡**没有独立真源**，
/// 它们的本体就是那一条消息行 ——
/// 看板取数是 `messages WHERE kind IN ('todo','todo_update')`（`db/messages.rs:145`），
/// 公告栏是 `kind IN ('announcement','announcement_delete')`（`commands/group_announcements.rs:32`），
/// 库里没有任何 `group_todos` / 公告 / 投票表（现算：`grep -n "CREATE TABLE.*group_todo" db.rs` 零命中）。
/// 所以撤掉一张卡 = `kind→recalled` + `content→''` = **本体一起消失且不可恢复**（墓碑是 G-Set），
/// 与负责人原话「任务的话在任务列表里还是可以看到」正相反。
/// 要让卡片能"离链但本体留着"，前置条件是把看板与公告栏改成有自己的真源 —— 那是另一个功能，
/// 见 `docs/adr/0023-group-owner-recall.md` §3.6。
///
/// 群主档与作者档的差别因此只有两处：**不看作者**、**不看时间窗**。
/// 撤回的**授权来源**。谁有资格用哪一档由调用方判（发送端读 `groups.creator`，
/// 接收端比它本地记录的那一份），这个枚举只回答"按哪套规则裁决" ——
/// 分成两处是为了让越权在两个入口都被**同一份**规则挡住，而不是各写一遍各自的 `if`。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecallAuthority {
    /// 作者本人：必须 `sender_id == me`、`kind ∈ RECALLABLE_KINDS`、且在 5 分钟窗口内。
    Author,
    /// 群主替他人撤回：kind 同样过 `RECALLABLE_KINDS`，但**不看作者**也**不看时间窗**。
    /// 见 `docs/adr/0023`。
    GroupCreator,
}

/// 撤回的发送端裁决：会话归属与"不是已撤回行"两档共用，其余按 `authority` 分岔。
///
/// 群与 1:1 共用这一份；`target_conv` 来自库里的消息行，`expected_conv` 是命令参数
/// 指定的会话。把"作者/类型/归属/时限"四件事收在一个纯函数里，命令层不再各写一遍。
///
/// ⚠️ 会话归属那条**排在最前**，不是排版偏好：它挡的是"拿 A 会话的合法信封去清 B 会话的
/// 一条消息"。作者那一档这个洞只泄露自己的内容，群主那一档会变成跨会话删除他人消息，
/// 所以这条必须与特权同批落地（见 `gossip.rs` 接收侧的同一条闸）。
// 入参就是"这一条消息的事实 + 这一档授权"，包一层结构体只会让纯函数多一个搬运工；
// 同形先例见 `network/transport/dial.rs`、`group_file.rs`。
#[allow(clippy::too_many_arguments)]
pub fn recall_verdict(
    sender_id: &str,
    me: &str,
    kind: &str,
    target_conv: &str,
    expected_conv: &str,
    ts: i64,
    now: i64,
    authority: RecallAuthority,
) -> Result<(), String> {
    if target_conv != expected_conv {
        return Err(coded(MSG_NOT_IN_CONV, "消息不属于该会话"));
    }
    if kind == KIND_RECALLED {
        return Err("这一行已经是撤回提示，再撤等于改动墓碑集合".to_string());
    }
    match authority {
        RecallAuthority::Author => {
            if sender_id != me {
                return Err("只能撤回自己发送的消息".to_string());
            }
            if !is_recallable_kind(kind) {
                return Err("这类消息不支持撤回（只有你自己发送的内容可以撤回）".to_string());
            }
            // 旧库/异常行 ts=0 时无法证明窗口，沿用群侧历史行为放行时间判据；
            // 作者与归属仍然是硬门槛。
            if ts > 0 && now.saturating_sub(ts) > RECALL_WINDOW_MS {
                return Err("超过可撤回时间（5 分钟）".to_string());
            }
        }
        RecallAuthority::GroupCreator => {
            if !is_recallable_kind(kind) {
                return Err(
                    "这一行不在可撤的分母里（卡片没有独立真源，撤卡等于删本体；静默行与系统提示不在时间线上）"
                        .to_string(),
                );
            }
            // 刻意不看时间窗，也不看 sender：负责人口径「不限时间、任何人的任意一条」。
            // 接收端本来就不校验对方时钟，所以"无时限"这一条在老版本对端上也已经成立。
        }
    }
    Ok(())
}

/// 「群主撤回」这件事在各成员那台设备上**认不认**（2026-10-28 拍板：协议零改动 + 如实提示）。
///
/// 判据形状与 [`kind_audience`] 同一份，但问的不是同一件事，所以不复用那个函数、
/// 也不把这一位塞进 `kind_required_feature`：
/// · `kind_audience` 回答"老端**渲染**这个 kind 会不会退化成原始文本"，且明确承诺"消息不丢"；
/// · 这里回答"老端的**接收侧授权**认不认识群主这一档"，后果是**那条消息在他屏幕上不消失**，
///   比渲染退化严重，措辞绝不能借那句"不会丢消息"。
///
/// 三态与既有口径一致：`None`（没交换过 Hello / 已离线）算 unknown，**不许**并进 unsupported
/// —— 群成员离线是常态，把"不知道"算成"不支持"会让提示永远在响。
/// 这一位**只用来算提示，不用来按住入口**（硬门会被 unknown 常年锁死，负责人已否过一次）。
pub fn creator_recall_audience(
    features_of: impl Fn(&str) -> Option<u32>,
    member_ids: &[String],
    self_id: &str,
) -> (Vec<String>, usize) {
    let mut unsupported = Vec::new();
    let mut unknown = 0usize;
    for id in member_ids {
        if id == self_id {
            continue;
        }
        match features_of(id) {
            None => unknown += 1,
            Some(features) if features & CONTENT_FEATURE_CREATOR_RECALL == 0 => {
                unsupported.push(id.clone())
            }
            Some(_) => {}
        }
    }
    (unsupported, unknown)
}

/// 上面那句统计的**文案**（与 `kind_audience_hint` 同一家、不同措辞：这里不能说"消息不会丢"）。
pub fn creator_recall_hint(unsupported_names: &[String], unknown: usize) -> String {
    if unsupported_names.is_empty() && unknown == 0 {
        return String::new();
    }
    const SHOW_MAX: usize = 5;
    let mut parts: Vec<String> = Vec::new();
    if !unsupported_names.is_empty() {
        let who = if unsupported_names.len() > SHOW_MAX {
            format!(
                "{} 等 {} 名成员",
                unsupported_names[..SHOW_MAX].join("、"),
                unsupported_names.len()
            )
        } else {
            unsupported_names.join("、")
        };
        // 这句是**纯文本 toast**（消费点 `useChatStore` 的 `app.toast(p.hint)`），
        // 所以这里不许出现 markdown 强调 —— 星号会被用户看见。
        parts.push(format!(
            "{who}的 Gosslan 版本还不认「群主/管理员撤回」，这条在老版本设备上不会消失"
        ));
    }
    if unknown > 0 {
        parts.push(format!(
            "另有 {unknown} 位成员当前不在线或版本未知，撤回会不会在他们那台生效要等他们上线后才看得出"
        ));
    }
    parts.join("；")
}

/// 接收侧：这条 `recall` 帧能不能物化到目标消息上（群主那一档是 2026-10-28 新加的）。
///
/// 它与发送端 [`recall_verdict`] 是**两份**判据，问的不是同一件事：发帧人自报"我是群主"
/// 在这里不作数，比的是**本机自己库里**那份 `groups.creator`；信封是 Ed25519 签的，
/// `sender_id` 不可伪造，而转让那侧也有闸（`g.creator == from` 才接受）⇒ 一个普通成员
/// 既不能自封群主，也不能把自己的撤回伪装成群主撤回。
///
/// 三条闸各自的必要性：
/// · `target_conv != conv_id` ⇒ 拒。**跨会话归属闸**，与群主特权同批落地：没有它，
///   A 群群主可以拿一条 A 群的合法信封去清 B 群里别人的一条消息（作者那一档这个洞
///   只泄露自己的内容，群主这一档会把它变成跨会话删除他人消息）；
/// · **两档都要** kind 过 `RECALLABLE_KINDS`。接收侧此前对作者那一半完全不判类型（沿用旧形状），
///   而 `recalled` 是**可见**的提示行：一条对自己 `pin / recall / system` 行的撤回会把静默行
///   变成屏幕上多出来的一行并改掉会话预览。发送端拦了、接收端不拦 = 老端或改过的前端可绕过。
/// · **不校验时间窗**（既有口径：接收端无法验证对方墙上时钟，那是产品规则不是安全边界）。
///
/// 目标还没落库时保持今天的行为（群：发送者是成员即可；单聊：放行），因为"先撤后到"正是
/// 墓碑集合存在的理由，收紧它会把这条兜底封死。
pub fn recall_receive_allowed(
    target: Option<(&str, &str, &str)>,
    sender_id: &str,
    conv_id: &str,
    is_group: bool,
    is_creator_here: bool,
    is_member_here: bool,
) -> bool {
    match target {
        Some((author, target_conv, kind)) => {
            if target_conv != conv_id {
                return false;
            }
            is_recallable_kind(kind) && (author == sender_id || is_creator_here)
        }
        None => {
            if is_group {
                is_member_here
            } else {
                true
            }
        }
    }
}

/// 校验撤回载荷：target 非空。
pub fn parse_recall_payload(content: &str) -> Result<RecallPayload, String> {
    let p: RecallPayload =
        serde_json::from_str(content).map_err(|e| format!("撤回载荷解析失败：{e}"))?;
    if p.target.trim().is_empty() {
        return Err("撤回缺少目标消息".to_string());
    }
    Ok(p)
}

/// 撤回后消息本体的 `kind`。`content` 被清空、`sender_id`/`ts`/`seq`/`msg_id` 保留 ——
/// 这样搜索、导出、已读水位**一行都不用改就自动正确**（没有正文可命中、可导出）。
///
/// ⚠️ 这句只对**消息表**成立。会话列表那一行读的是 `conversations.last_msg`（存储列，
/// 见 `db.rs` 的 SCHEMA），撤回**必须**另跑一次 `db::refresh_conversation_summary` ——
/// 不跑就是"正文已清空、列表预览还挂着原文"（2026-10-28 实测到这条曾经被写成"不用改"，
/// 那句话与实现相反，已在 `db/recalls.rs` 改正）。
pub const KIND_RECALLED: &str = "recalled";

/// 群公告发布 / 删除的 `kind`（接收侧授权判定要用）。
pub const KIND_ANNOUNCEMENT: &str = "announcement";
pub const KIND_ANNOUNCEMENT_DELETE: &str = "announcement_delete";

/// 撤回事件本身的 `kind`。
pub const KIND_RECALL: &str = "recall";

/// 渲染切换事件本身的 `kind`。
pub const KIND_RENDER: &str = "render";

/// 代码语言标识的归一化：trim + lowercase，只留 `[a-z0-9+#._-]`，长度 1..=32。
///
/// 空串 / 非法字符 / 超长一律返回 `None`（**永不 panic**）：`None` 的语义是"未指定"，
/// 接收端按内容自动识别（旧行为）。`plaintext` 是合法值，表示显式不高亮。
pub fn normalize_render_lang(raw: Option<&str>) -> Option<String> {
    const MAX_LEN: usize = 32;
    let t = raw?.trim().to_ascii_lowercase();
    if t.is_empty() || t.len() > MAX_LEN {
        return None;
    }
    if !t.chars().all(|c| {
        c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '+' | '#' | '.' | '_' | '-')
    }) {
        return None;
    }
    Some(t)
}

/// 渲染切换载荷：`mode` 只允许 code / text。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RenderPayload {
    pub target: String,
    pub mode: String,
    /// 代码语言（可选）。缺省 / null ⇒ 未指定；解析时会被宽松归一化（非法 → None）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
}

pub fn parse_render_payload(content: &str) -> Result<RenderPayload, String> {
    let mut p: RenderPayload =
        serde_json::from_str(content).map_err(|e| format!("渲染切换载荷解析失败：{e}"))?;
    if p.target.trim().is_empty() {
        return Err("渲染切换缺少目标消息".to_string());
    }
    if p.mode != "code" && p.mode != "text" {
        return Err("不支持的渲染方式".to_string());
    }
    p.lang = normalize_render_lang(p.lang.as_deref());
    Ok(p)
}

/// 共享目录条目
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ShareEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    /// 可见快照的修改时间；旧树协议缺省 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mtime_ms: Option<i64>,
}

/// 归档格式版本；只新增可选能力，不破坏旧文件流。
pub const SHARE_ARCHIVE_FORMAT: u32 = 2;
/// 计划 TTL：足够用户确认，但不让陈旧快照无限占用内存。
pub const SHARE_ARCHIVE_PLAN_TTL_MS: i64 = 2 * 60 * 1000;
/// 单个归档文件 / 总明文 / ZIP 容器上限。
pub const SHARE_ARCHIVE_MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
pub const SHARE_ARCHIVE_MAX_TOTAL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// 归档快照的条目安全上限；与目录树分页上限无关，达到后明确返回分批计划。
pub const SHARE_ARCHIVE_MAX_ENTRIES: usize = 100_000;
pub const SHARE_ARCHIVE_MAX_CONTAINER_BYTES: u64 = SHARE_ARCHIVE_MAX_TOTAL_BYTES + 64 * 1024 * 1024;
/// 打包任务墙钟上限；阻塞线程内也逐文件检查同一 deadline。
pub const SHARE_ARCHIVE_BUILD_TIMEOUT_SECS: u64 = 10 * 60;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ShareArchivePlanStatus {
    Complete,
    Limit,
    Depth,
    IoError,
}

/// 超限时明确给出的下一批目录；空目录也可单独打成 ZIP。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ShareArchiveBatch {
    pub path: String,
    pub name: String,
    pub reason: String,
    /// 批次是目录还是单个文件：文件批次直接单文件下载，不再申请归档计划。
    #[serde(default)]
    pub is_dir: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ShareArchivePlan {
    pub plan_id: String,
    pub format_version: u32,
    pub owner_id: String,
    pub requester_id: String,
    /// 相对共享根的目录；空串表示整个共享根。
    pub root_path: String,
    pub status: ShareArchivePlanStatus,
    pub snapshot_sha256: String,
    pub expires_at_ms: i64,
    pub file_count: usize,
    pub total_bytes: u64,
    pub excluded: Vec<crate::network::file::ShareExclusion>,
    pub batches: Vec<ShareArchiveBatch>,
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ShareArchivePlanRequest {
    pub request_id: String,
    pub from: String,
    pub to: String,
    pub path: String,
    pub format_version: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ShareArchivePlanResponse {
    pub request_id: String,
    pub from: String,
    pub to: String,
    pub plan: ShareArchivePlan,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ShareArchiveCommitRequest {
    pub plan_id: String,
    pub event_id: String,
    pub transfer_id: String,
    pub from: String,
    pub to: String,
    pub format_version: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ShareArchiveCommitResponse {
    pub plan_id: String,
    pub transfer_id: String,
    pub from: String,
    pub to: String,
    pub accepted: bool,
    pub error: Option<String>,
}

/// 下载者落盘校验后创建的持久完成回执。签名覆盖除 signature 外的全部字段。
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ShareDownloadReceipt {
    pub format_version: u32,
    pub event_id: String,
    pub transfer_id: String,
    pub attempt_id: String,
    pub from: String,
    pub to: String,
    pub sha256: String,
    pub size: u64,
    pub completed_at: i64,
    pub receipt_id: String,
    #[serde(default)]
    pub signature: String,
}

impl ShareDownloadReceipt {
    /// 规范签名材料：显式字段顺序 + NUL 分隔，避免 JSON 序列化成为隐式契约。
    pub fn signing_bytes(&self) -> Vec<u8> {
        let fields = [
            self.format_version.to_string(),
            self.event_id.clone(),
            self.transfer_id.clone(),
            self.attempt_id.clone(),
            self.from.clone(),
            self.to.clone(),
            self.sha256.clone(),
            self.size.to_string(),
            self.completed_at.to_string(),
            self.receipt_id.clone(),
        ];
        let mut out = b"gosslan-share-receipt-v1\0".to_vec();
        for f in fields {
            out.extend_from_slice(f.as_bytes());
            out.push(0);
        }
        out
    }
}

/// 所有者对回执的签名答复；下载者验签后才消费 outbox。
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct ShareReceiptAck {
    pub format_version: u32,
    pub event_id: String,
    pub receipt_id: String,
    pub ack_id: String,
    pub from: String,
    pub to: String,
    pub decision: String,
    #[serde(default)]
    pub signature: String,
}

impl ShareReceiptAck {
    pub fn signing_bytes(&self) -> Vec<u8> {
        let fields = [
            self.format_version.to_string(),
            self.event_id.clone(),
            self.receipt_id.clone(),
            self.ack_id.clone(),
            self.from.clone(),
            self.to.clone(),
            self.decision.clone(),
        ];
        let mut out = b"gosslan-share-receipt-ack-v1\0".to_vec();
        for f in fields {
            out.extend_from_slice(f.as_bytes());
            out.push(0);
        }
        out
    }
}

/// Gossip 消息类型
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GossipKind {
    /// 单聊（点对点 E2EE，仅接收方可解密）
    Chat,
    /// 群聊（群密钥对称加密）
    Group,
    /// 好友关系拦截通知（明文 JSON payload，携带 original_sender）
    FriendMessageBlocked,
    /// 节点通告：周期广播自身身份，跨跳传播让全网节点互相可见（TOFU 语义）。
    /// 明文（encrypted=false），payload 为 JSON（昵称 / 头像）。
    Presence,
    /// 好友申请（定向跨跳）：payload 为 E2EE 密文（用目标 X25519 公钥加密），
    /// `target` 指定接收方 device_id；中间节点按 target 定向转发（一跳精确，
    /// 无路由表时洪泛兜底）。
    FriendRequest,
    /// 好友申请同意（定向跨跳）：方向与 FriendRequest 相反，其余同理。
    FriendAccept,
    /// 撤回尚未被处理的好友申请（定向跨跳）：payload 为 E2EE 密文
    /// `{"request_id":n}`，`target` = 原申请的接收方。
    ///
    /// 只由申请发出方发送；接收方按 `request_id` 精确命中自己那条待处理申请。
    /// 老端不认识这个变体 ⇒ 整帧退化成 `Message::Unknown`（丢弃，不断链、不重投）。
    FriendRequestWithdraw,
    /// 撤回结果回执（定向跨跳）：payload 为 E2EE 密文
    /// `{"request_id":n,"outcome":"withdrawn"|"already_friends"}`，`target` = 撤回方。
    ///
    /// 为什么需要它：撤回方必须拿到**明确结果**。`already_friends` 表示对端先落库了
    /// 好友关系（同意赢），`withdrawn` 表示申请已被删除（撤回赢）。
    FriendRequestWithdrawAck,
    /// 单聊送达确认（定向跨跳）：接收方成功持久化某条单聊 Gossip 后回给原始发送方。
    /// 明文（encrypted=false），payload 为 JSON `{"msg_id":"..."}`，`target` = 原始发送方。
    /// 与直连 `Message::Ack` 语义一致，但可跨跳（跨 Tailscale 无直连时 Ack 到不了发送方）。
    ChatAck,
    /// 单聊已读回执（定向跨跳）：接收方读到某发送方消息后回执。明文，
    /// payload 为 JSON `{"last_read_ts":n,"last_read_msg_id":"..."}`，`target` = 原始发送方。
    /// 与直连 `Message::ReadReceipt` 语义一致，但可跨跳。
    ChatReadReceipt,
    /// 中继文件**收尾回执**（定向跨跳）：接收方给出终局判决时回一帧 —— 落盘并校验通过
    /// 回成功；落盘/校验失败回具名失败码。明文，payload 见 [`FileRelayReceiptPayload`]，
    /// `target` = 原始发送方。
    ///
    /// 门控：只有**原发送方声明过** `CONTENT_FEATURE_FILE_RECEIPT` 才发 —— 老端的
    /// `GossipKind` 表里没有这个变体，整帧会被降级成 `Message::Unknown` 丢弃。
    /// 发送侧收到成功回执才把台账从 `sent` 升到 `done`；**没有回执不改变任何状态**
    /// （老接收端不会发，不能把"没等到回执"当成失败）。
    FileRelayReceipt,
}

/// [`GossipKind::FileRelayReceipt`] 的明文载荷。
///
/// 向后兼容的两块：
/// - `success` 缺省 **true**：老接收端只在"落盘 + 校验通过"之后才发，载荷里根本没有这个
///   字段；把"没写"读成失败会把每一台老对端都判成失败。
/// - `size` / `fail_code` 缺省：老载荷只有 `transfer_id` + `sha256`，新发送方照样能收。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct FileRelayReceiptPayload {
    pub transfer_id: String,
    /// 接收端对**组装后的明文**算出的 SHA-256（与 offer 校验用的是同一个算法/同一个值）。
    pub sha256: String,
    #[serde(default = "receipt_success_by_default")]
    pub success: bool,
    /// 接收端验过的明文字节数；老载荷没有 ⇒ 0。
    #[serde(default)]
    pub size: u64,
    /// 具名失败码（`crate::logging::FAIL_CODE_*`）；成功时为空。发送侧只透传它上屏，
    /// 缺码的失败回执**不判失败**（那是畸形帧，不是对端的判决）。
    #[serde(default)]
    pub fail_code: Option<String>,
}

fn receipt_success_by_default() -> bool {
    true
}

/// B5（2026-12-15）：消息传输来源（显式、可认证）。
///
/// - `live`：本次实时发送（发送方动作即时发出、立即尝试投递）
/// - `replay`：从 outbox / 重试 / 补发 / 历史重放路径发出
///
/// 只随帧传递、不落库。GossipEnvelope 上用独立 `origin_sig` 认证（不改变旧 `signing_bytes` /
/// `message_id`，老端完全不受影响；中继篡改来源位会被新端验签拒绝）；直连 ChatMessage 上为
/// 可选字段（老端 serde 忽略未知键）。缺省（旧发送方）一律按旧口径处理，**不推断为 live**。
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryOrigin {
    Live,
    Replay,
}

impl DeliveryOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            DeliveryOrigin::Live => "live",
            DeliveryOrigin::Replay => "replay",
        }
    }
}

/// B5（2026-12-15）：中继缓存补递证明（独立于发送方来源位）。
///
/// 它表达的是「**本次传递**经过中继缓存补递/已验证 replay 的普通转发」，不是发送方
/// 原始来源。签名主体是执行补递的**当前链路对端**（`relay_id`），接收侧必须用
/// 已认证链路对端的 Ed25519 公钥验签且要求 `relay_id == 链路对端 id`，不得信任信封
/// 自报的公钥、也不能只看字段形状。
///
/// 签名材料绑定：`message_id`、原发送方 `sender_id`、`relay_id` 与固定状态 `replay`：
/// `"gosslan-relay-replay-v1\0{message_id}\0{sender_id}\0{relay_id}\0replay"`。
/// 字段可选且不参与旧 `signing_bytes`/`message_id`/`sender_sig` 与发送方 `origin_sig`，
/// 旧端忽略未知键；缺失/无效时按旧时间窗口径处理。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RelayReplayProof {
    /// 执行本次缓存补递/转发的节点 id（必须等于当前已认证链路对端 id）。
    pub relay_id: String,
    /// 该节点对签名材料的 Ed25519 签名（base64）。
    pub sig: String,
}

/// Gossip 广播信封（Epidemic 协议消息体）。
/// - `message_id`：SHA-256 十六进制（去重键）
/// - `sender_pubkey` / `sender_ed25519`：发送方 X25519 / Ed25519 公钥
/// - `sender_sig`：对信封不可变字段的 Ed25519 签名（身份校验；TTL 不签名，因为转发会递减）
/// - `ttl`：生存时间，每转发一次减一，归零丢弃
/// - `payload`：base64（用户聊天 `encrypted=true` 时为 `nonce || ChaCha20-Poly1305 密文`）
/// - `encrypted`：载荷是否加密；用户聊天必须为 true，内部拒绝通知可使用明文控制载荷
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct GossipEnvelope {
    pub message_id: String,
    pub sender_id: String,
    /// 每条消息的随机 nonce：message_id = SHA-256(sender_id + nonce + payload)。
    /// 不再用本地时间戳参与消息身份，避免同毫秒碰撞，也避免业务身份依赖系统时间。
    #[serde(default)]
    pub nonce: String,
    pub sender_pubkey: String,
    pub sender_ed25519: String,
    pub sender_sig: String,
    pub ttl: u8,
    pub kind: GossipKind,
    pub group_id: Option<String>,
    /// 群名快照：随消息广播，接收方本地无群记录时可直接展示正确群名
    /// （不参与 `compute_message_id` 哈希，不影响跨路径去重）。
    #[serde(default)]
    pub group_name: Option<String>,
    /// 群创建者 ID + 当前成员列表：随群消息广播，使只收到群消息、
    /// 从未收到 GroupKey 的成员也能据此在本地建立/刷新群记录（含成员）。
    /// 与 `group_name` 同理，不参与 message_id 哈希。
    #[serde(default)]
    pub group_creator: Option<String>,
    #[serde(default)]
    pub group_members: Vec<String>,
    pub payload: String,
    pub ts: i64,
    /// 会话逻辑序号（Lamport），签名覆盖；接收方按此排序。
    #[serde(default)]
    pub seq: i64,
    pub encrypted: bool,
    /// 定向目标 device_id（仅 `FriendRequest` 使用；`None` = 广播）。
    /// 参与签名，中间节点不可篡改目标；不参与 message_id（nonce 已保证唯一）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// B5：传输来源（可选；老端忽略）。**不参与旧 signing_bytes/message_id**，
    /// 认证由 `origin_sig` 单独完成（见 `set_delivery_origin` / `verified_delivery_origin`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery_origin: Option<DeliveryOrigin>,
    /// B5：对 `(message_id, sender_id, delivery_origin)` 的 Ed25519 签名（用 sender_ed25519 验签）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_sig: Option<String>,
    /// B5：中继缓存补递证明（可选；旧端忽略）。不参与旧 `signing_bytes`/`origin_sig`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_replay: Option<RelayReplayProof>,
    /// 换钥后的补发附件。保留原密文与消息 ID，由原发送者额外签署当前密文。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_reseal: Option<(String, String)>,
}

impl GossipEnvelope {
    fn reseal_bytes(&self) -> Option<Vec<u8>> {
        if self.kind != GossipKind::Group || !self.encrypted {
            return None;
        }
        serde_json::to_vec(&(
            "gosslan/group-reseal/v1",
            self.group_id.as_ref()?,
            &self.message_id,
            &self.sender_id,
            &self.sender_sig,
            &self.group_reseal.as_ref()?.0,
        ))
        .ok()
    }

    pub(crate) fn sign_group_reseal(&mut self, identity: &crate::crypto::Identity) -> bool {
        if self.group_reseal.is_none() {
            return true;
        }
        if self.sender_ed25519 != identity.ed25519_public_b64()
            || !crate::crypto::verify_signature(
                &self.sender_ed25519,
                &self.signing_bytes(),
                &self.sender_sig,
            )
        {
            return false;
        }
        let Some(bytes) = self.reseal_bytes() else {
            return false;
        };
        if let Some((_, sig)) = &mut self.group_reseal {
            *sig = identity.sign_b64(&bytes);
        }
        true
    }

    /// 调用方已核验原始 Gossip 的身份、签名和消息 ID。不能只凭群钥冒充其他成员重封。
    pub(crate) fn open_group_reseal(&self, key: &[u8; 32]) -> Option<Vec<u8>> {
        let (sealed, sig) = self.group_reseal.as_ref()?;
        if !crate::crypto::verify_signature(&self.sender_ed25519, &self.reseal_bytes()?, sig) {
            return None;
        }
        crate::crypto::open_symmetric(
            key,
            &base64::engine::general_purpose::STANDARD
                .decode(sealed)
                .ok()?,
        )
    }

    /// 计算并填充 message_id（SHA-256 of sender_id + nonce + payload）。
    /// 用随机 nonce 而非时间戳：消息身份不依赖本地时钟，也不存在同毫秒碰撞。
    pub fn compute_message_id(&mut self) {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(self.sender_id.as_bytes());
        h.update(self.nonce.as_bytes());
        h.update(self.payload.as_bytes());
        self.message_id = crate::crypto::hex_lower(&h.finalize());
    }

    /// 生成签名材料。TTL 是唯一允许中继节点修改的字段；其余路由、身份、
    /// 群成员和载荷字段都必须被签名，避免“签名仍有效但把 Chat 改成 Group”之类的
    /// 元数据篡改。
    pub fn signing_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(&(
            &self.message_id,
            &self.sender_id,
            &self.nonce,
            &self.sender_pubkey,
            &self.sender_ed25519,
            &self.kind,
            &self.group_id,
            &self.group_name,
            &self.group_creator,
            &self.group_members,
            &self.payload,
            &self.ts,
            &self.seq,
            &self.encrypted,
            &self.target,
        ))
        .unwrap_or_default()
    }

    /// B5：来源位签名材料（独立于旧 signing_bytes，旧端验签不受影响）。
    pub fn origin_signing_bytes(&self, origin: DeliveryOrigin) -> Vec<u8> {
        format!(
            "gosslan-delivery-origin-v1\0{}\0{}\0{}",
            self.message_id,
            self.sender_id,
            origin.as_str()
        )
        .into_bytes()
    }

    /// B5：设置并签名来源位。可对同一信封重复调用（例如 outbox 补发时改写为 `Replay`），
    /// 不改变 message_id / payload / 旧 sender_sig。
    pub fn set_delivery_origin(
        &mut self,
        identity: &crate::crypto::Identity,
        origin: DeliveryOrigin,
    ) {
        self.delivery_origin = Some(origin);
        self.origin_sig = Some(identity.sign_b64(&self.origin_signing_bytes(origin)));
    }

    /// B5：校验来源位（缺失/验签失败 ⇒ None，按旧口径处理；不把缺省或篡改当 live）。
    pub fn verified_delivery_origin(&self) -> Option<DeliveryOrigin> {
        let origin = self.delivery_origin?;
        let sig = self.origin_sig.as_deref()?;
        if crate::crypto::verify_signature(
            &self.sender_ed25519,
            &self.origin_signing_bytes(origin),
            sig,
        ) {
            Some(origin)
        } else {
            None
        }
    }

    /// B5：给本机事件用的 delivery 标签（live / backfill）；来源位不可信或缺省 ⇒ None。
    pub fn trusted_delivery_label(&self) -> Option<&'static str> {
        match self.verified_delivery_origin()? {
            DeliveryOrigin::Live => Some("live"),
            DeliveryOrigin::Replay => Some("backfill"),
        }
    }

    /// B5：中继补递证明的签名材料（绑定消息、原发送方、签名者与补递状态）。
    pub fn relay_replay_signing_bytes(&self, relay_id: &str) -> Vec<u8> {
        format!(
            "gosslan-relay-replay-v1\0{}\0{}\0{}\0replay",
            self.message_id, self.sender_id, relay_id
        )
        .into_bytes()
    }

    /// B5：本机执行中继缓存补递/转发已验证 replay 状态时，写入并签名自己的中继补递证明。
    /// 不修改发送方 `delivery_origin` / `origin_sig` / 旧 `sender_sig` 与 `message_id`。
    pub fn set_relay_replay(&mut self, identity: &crate::crypto::Identity, relay_id: &str) {
        let sig = identity.sign_b64(&self.relay_replay_signing_bytes(relay_id));
        self.relay_replay = Some(RelayReplayProof {
            relay_id: relay_id.to_string(),
            sig,
        });
    }

    /// B5：校验中继补递证明：必须存在、`relay_id` 等于当前已认证链路对端 id，
    /// 且用**该链路对端已认证 Ed25519 公钥**验签通过。缺失/篡改/冒充/空身份一律 false
    /// （调用方仅忽略该证明，不丢消息、不拆链）。
    pub fn verified_relay_replay_by(&self, link_peer_id: &str, link_peer_ed25519: &str) -> bool {
        let Some(proof) = self.relay_replay.as_ref() else {
            return false;
        };
        if link_peer_id.is_empty() || link_peer_ed25519.is_empty() {
            return false;
        }
        if proof.relay_id != link_peer_id {
            return false;
        }
        crate::crypto::verify_signature(
            link_peer_ed25519,
            &self.relay_replay_signing_bytes(link_peer_id),
            &proof.sig,
        )
    }

    /// B5：综合来源判定（`verified_relay_replay` 必须由调用方用当前已认证链路对端验出）。
    /// 优先级：
    /// - 有效中继 replay 证明 或 有效发送方 replay 标记 ⇒ `backfill`；
    /// - 有效发送方 live 且无有效中继 replay 证明 ⇒ `live`；
    /// - 其余（缺失/旧版本/无效证明）⇒ `None`（沿用旧时间窗）。
    pub fn trusted_delivery_label_with_relay(
        &self,
        verified_relay_replay: bool,
    ) -> Option<&'static str> {
        if verified_relay_replay {
            return Some("backfill");
        }
        self.trusted_delivery_label()
    }
}

/// 群历史一页里的一条消息（`group_history_reply.sealed` 解开后的 JSON 元素）。
///
/// 三个刻意的取舍，都是"新成员拿到的必须与群里其他人看到的同一件事"这一条的形状：
/// - **不带 `status`**：接收侧一律按 `delivered` 落库（历史同步不是投递回执，
///   把源机那一台的状态机搬过来只会造假 —— 源机的 `read` 是**它自己**读过，
///   不代表本机读过，也不代表发送方该收到已读回执）。
/// - **带源机的 `ts`**：这是"什么时候发的"，不是"我什么时候收到的"。实时群消息落库时
///   `ts` 用本机接收时刻（见 `transport/gossip.rs` 那句 `let ts = db::now_ms()`），
///   历史同步要是照抄那条，500 条旧消息会全部显示成"刚刚" —— 时间线直接失真。
/// - **`kind` 原样搬**：查询侧不走 `display_kind()`（它把 `video`/`audio` 折成 `file`
///   供界面用），否则同步过来的消息与实时收到的同一类消息在库里成了两种 kind。
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct GroupHistoryItem {
    pub msg_id: String,
    pub sender_id: String,
    pub kind: String,
    pub content: String,
    pub ts: i64,
    pub seq: i64,
    /// 三态照原样带：`None` = 源机也不知道（老对端发的消息没带这个键），
    /// 不许在序列化侧替它补成空数组（那会把"不知道"写成"谁都没 @"）。
    #[serde(default)]
    pub mention_targets: Option<Vec<MentionTarget>>,
    /// 「这条是机器人代发的」标记（可选）。
    ///
    /// 群历史必须带它，否则**新成员拉到的那一屏**里机器人消息又变成主人发的
    /// （用户 2026-12-03 要求「实时消息与群历史两边看到的一样」）。
    /// `None` = 源机那条不是机器人发的，或源机是不认识这个字段的旧版本。
    #[serde(default)]
    pub bot: Option<BotMark>,
}

/// 群历史一页里附带的群文件**台账**行（不含 `path`）。
///
/// 为什么不带 path：那是源机的本地路径，写进本机台账会让预览去找一个本机根本不存在的路径。
/// 为什么仍要带这一行：卡片消息只给了名字/大小/哈希，而"这份能不能再从别人那儿拉"
/// 要靠 `group_files` 那行把 transfer_id 与群、发送者对上（受众闸 `content_serve_allowed`
/// 读的就是这个归属）。字节本身按需另走 `ContentRequest`，历史同步**不**代拉文件内容。
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct GroupHistoryFile {
    pub transfer_id: String,
    pub sender_id: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub todo_id: String,
    /// 源机那一行的创建时间：本机补台账时照原样落，群文件列表就是按它排的
    /// （不带的话，新成员看到的文件顺序会与他入群的先后混在一起）。
    #[serde(default)]
    pub created_at: i64,
}

/// `group_history_reply` 帧的正文。**同时**作为交付给等待中请求方的载荷类型
/// —— 写成一份而不是两处清单，是因为字段清单一旦复制，下一轮加减字段必然只改一边
/// （本仓为这个形状付过学费：同一个开关的另一个面会在"已改"那行底下继续漏）。
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct GroupHistoryReplyBody {
    pub group_id: String,
    /// false = 拒绝或给不了（不是成员 / 本机没有这个群 / 没有群密钥 / 页取不动）。
    /// 不靠"超时"表达这件事：请求方要能分清"这台不给"（该换源）与"这台没答"（该重试）。
    pub ok: bool,
    /// 给日志用的原因（不进界面；界面只有"没同步成"这一档）。
    #[serde(default)]
    pub reason: String,
    /// 源机这一群的全貌 —— 选源判据：**最早** = `oldest_seq` 最小，**最全** = `total` 最大。
    #[serde(default)]
    pub oldest_seq: i64,
    #[serde(default)]
    pub newest_seq: i64,
    #[serde(default)]
    pub total: i64,
    /// 下一页游标；`has_more = false` 时这一对无意义。
    #[serde(default)]
    pub next_seq: i64,
    #[serde(default)]
    pub next_id: i64,
    #[serde(default)]
    pub has_more: bool,
    /// 源机见过的最大群任务编号高水位（含它已删掉的号）。
    /// 不带这一格，本机只从消息行推高水位，会给源机**已删除**的那个号重新分配一次
    /// —— 而 INV-P29 说编号永不复用。
    #[serde(default)]
    pub todo_high_water: i64,
    /// base64(群密钥 AEAD(`GroupHistoryPage` 的 JSON))；`ok = false` 时为空。
    #[serde(default)]
    pub sealed: String,
}

/// `group_history_reply.sealed` 解开后的载荷。
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct GroupHistoryPage {
    pub items: Vec<GroupHistoryItem>,
    #[serde(default)]
    pub files: Vec<GroupHistoryFile>,
}

/// `GroupHistoryRequest` 两个游标的缺省值 = "从头"。
///
/// 为什么缺省必须是 `-1` 而不是 serde 默认的 `0`：库里可能存在 `seq = 0` 的历史行
/// （`db::insert_message` 的旧写入路径没有 `seq.max(1)` 那道闸），缺省 0 会让
/// "从头取"的第一页把它们整批留在游标之前 —— 少一帧正文这件事在界面上看不出来，
/// 只会让用户以为这个群本来就没这几条。
pub fn default_history_cursor() -> i64 {
    -1
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct GroupKeyGrant {
    pub invitation: u64,
    pub key_epoch: u64,
    pub creator: String,
    pub sig: String,
}

/// TCP 帧消息（P2P 节点间传输）
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    /// 连接建立后首先发送的握手包。
    ///
    /// `nonce` + `sig` 是**连接身份认证**：只有持有 `device_id` 绑定私钥的一方
    /// 能对 `hello_signing_bytes()` 产出合法签名。接收方在建立链路前用它确认
    /// 「这个 TCP 对端确实是 device_id 本人」，杜绝任意节点冒用他人（好友/群主）
    /// device_id 建链后伪造明文控制消息（GroupMemberRemoved / GroupRename 等）。
    Hello {
        device_id: String,
        nickname: String,
        avatar: Option<String>,
        /// 设备类型（"desktop" / "mobile"，空串 = 旧端/未知）。展示信息，不参与签名。
        #[serde(default)]
        device_type: String,
        /// 内容能力位图（见 CONTENT_FEATURE_PULL）。**不参与签名**：老端忽略、新端可读。
        #[serde(default)]
        content_features: u32,
        /// 对端**线格式**版本（`PROTOCOL_VERSION`，ADR-0007 决策 1）。
        ///
        /// `None` = 老端没发这个字段 ⇒ 按最低版本处理（能力门控一律当"不支持新帧"）。
        /// **不参与签名**，与 `content_features` 同理：加字段不能弄坏老端验签，
        /// 否则"报版本"这件事本身就成了一次破坏性变更。
        #[serde(default)]
        protocol_version: Option<u32>,
        /// 对端应用版本串（如 `"4.22.27"`）。**只给人看**（诊断面板 / 日志 /
        /// "对方版本较新"提示），绝不用它做兼容判断 —— 见 `current_app_version`。
        /// 同样不参与签名、老端缺省为 `None`。
        #[serde(default)]
        app_version: Option<String>,
        tcp_port: u16,
        x25519_pubkey: String,
        ed25519_pubkey: String,
        /// 与对方单聊会话的本地逻辑时钟：用于建链时快速对齐，
        /// 避免双方时钟长期不同步导致新消息序号偏小。
        #[serde(default)]
        conv_clock: i64,
        /// 每次握手新生成的随机串（base64），参与签名并供接收方防重放去重。
        #[serde(default)]
        nonce: String,
        /// Ed25519 签名（base64），覆盖 `hello_signing_bytes()` 的全部字段。
        #[serde(default)]
        sig: String,
        /// v2 成员能力证明（可选；见 `crate::e2ee_v2::MemberV2Attestation`）。
        ///
        /// **不参与签名**（`hello_signing_bytes` 保持五元组不变）：老端忽略未知字段，
        /// 新端缺省 `None`；`None` 时不序列化，旧 Hello 的线格式逐字不变。
        /// 字段存在 ≠ 可信：接收方须在 Hello 身份验签通过后另行校验证明。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        v2_attestation: Option<crate::e2ee_v2::MemberV2Attestation>,
        /// 直连临时密钥协商。目标、临时公钥和独立签名。缺省走旧端格式。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_v2: Option<Box<[String; 3]>>,
    },
    /// 心跳
    Heartbeat {
        device_id: String,
    },
    /// 用户资料变更同步（昵称/头像）
    UserInfo {
        device_id: String,
        nickname: String,
        avatar: Option<String>,
        /// 设备类型（"desktop" / "mobile"，空串 = 旧端/未知）。
        #[serde(default)]
        device_type: String,
    },
    /// 聊天样式同步：发送方广播自己的气泡/字体偏好，接收方持久化并按其偏好渲染该发送者的消息
    ChatStyle {
        from: String,
        /// 目标节点（None = 广播给所有已连接节点）
        to: Option<String>,
        /// 样式 JSON，如 {"preset":"classic","fontSize":"md","compact":true}
        style: String,
    },
    /// **按 cid 拉取内容**（ADR-0019 Phase 3）。
    ///
    /// 收到方若持有该 cid 的完整字节（content_transfers: status=complete + path），
    /// 直接回一份 FileOffer（复用既有 Chunk/Done/CompleteAck 流程）——
    /// **拥有即授权，无需人工确认**。只应发给 Hello 里声明了 CONTENT_FEATURE_PULL 的对端。
    ContentRequest {
        from: String,
        /// 明文 SHA-256（hex），与 FileOffer.file_sha256 同一口径。
        cid: String,
        name: String,
        size: u64,
        /// 断点续传：原 transfer_id（服务端要用它回发，接收端才找得到 <tid>.part）。
        #[serde(default)]
        transfer_id: String,
        /// 断点续传：接收端期望的下一片序号。
        #[serde(default)]
        from_seq: u32,
        /// 断点续传：接收端已持有的前缀字节数。
        #[serde(default)]
        from_bytes: u64,
    },
    /// 加好友申请
    FriendRequest {
        from: String,
        from_nickname: String,
        from_avatar: Option<String>,
        to: String,
        ts: i64,
    },
    FriendAccept {
        from: String,
        to: String,
    },
    FriendReject {
        from: String,
        to: String,
    },
    FriendRemove {
        from: String,
        to: String,
    },
    FriendMessageBlocked {
        from: String,
        to: String,
        original_sender: String,
    },
    /// 单聊消息
    ChatMessage {
        msg_id: String,
        from: String,
        to: String,
        /// **线格式是字符串，不是枚举**（INV-P24 第 2 条）。
        ///
        /// 曾经这里是 `MsgKind`：对端 Gosslan 比本机新、发来一个本机不认识的 kind 时，
        /// serde 会报 `unknown variant` —— 而 `decode_frame` 无法区分"未知**帧**类型"与
        /// "未知**嵌套枚举值**"，于是整条 `chat_message` 被降级成 `Message::Unknown` 丢弃。
        /// 后果不是"少显示一个占位"，而是**消息根本进不了库**：接收方什么都不知道，
        /// 发送方拿不到 Ack，最后显示「发送失败」。
        ///
        /// 改成字符串后未知 kind 原样入库，前端按 `isKnownKind` 显示可解释的占位
        /// （见 `UnsupportedKindBubble`）。发送侧仍然只产出 `MsgKind` 的词表
        /// （`commands::send_message` 会先归一化），所以"本机不会发出乱码 kind"不变。
        kind: String,
        content: String,
        ts: i64,
        /// 会话逻辑序号（Lamport），接收方按此排序，而非发送方墙上时钟。
        #[serde(default)]
        seq: i64,
        /// 代码语言（可选）。缺省 / null ⇒ 未指定（接收端按内容自动识别，旧行为）；
        /// 老客户端不认识这个字段会忽略它，新客户端读旧载荷得到 None。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lang: Option<String>,
        /// B5：本条帧的发送来源（可选；老端忽略未知键；缺省不推断 live）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delivery_origin: Option<DeliveryOrigin>,
    },
    /// 送达确认（用于离线补发去重）
    Ack {
        msg_id: String,
    },
    /// 已读回执：接收方打开会话时告知发送方「读到 last_read_ts 为止的消息都看了」。
    /// `last_read_msg_id` 指向接收方最近读到的一条**发送方消息**，发送方用它
    /// 换算回自己的本地时间戳，避免设备间时钟偏差导致回执失效。
    ReadReceipt {
        from: String,
        to: String,
        last_read_ts: i64,
        #[serde(default)]
        last_read_msg_id: Option<String>,
    },
    /// 群聊成员级已读回执：接收方读到群消息的时间点。
    /// `last_read_msg_id` 与单聊回执同理，指向该成员最近读到的一条群消息。
    GroupReadReceipt {
        from: String,
        group_id: String,
        last_read_ts: i64,
        #[serde(default)]
        last_read_msg_id: Option<String>,
    },
    /// 群消息送达确认：接收方成功持久化某条群消息后回给原始发送者，
    /// 发送方据此删除对应 `group_outbox(msg_id, peer_id)` 行。
    GroupAck {
        group_id: String,
        msg_id: String,
        from: String,
    },
    // ---- 文件传输 ----
    /// 发起文件传输。`sealed_file_key`：发送方为本 transfer 生成的随机
    /// 32B 文件会话密钥，用接收方 X25519 公钥 ECDH + AEAD 封装——
    /// 只有接收方能解封；后续 FileChunk.data 均用该密钥加密。
    /// `file_sha256`：整个原文件的 SHA-256（64 位小写 hex），仅用于
    /// 文件级完整性验证；分片级防篡改由 AEAD 承担。
    FileOffer {
        transfer_id: String,
        from: String,
        name: String,
        size: u64,
        sealed_file_key: String,
        file_sha256: String,
        /// 断点续传：从第几片开始发（缺省 0 = 整份）。
        #[serde(default)]
        from_seq: u32,
        /// 断点续传：从第几字节开始发（接收端已持有的前缀字节数）。
        #[serde(default)]
        from_bytes: u64,
        /// 第几次发送尝试（从 1 开始；`None` = 对端未声明 `CONTENT_FEATURE_FILE_EPOCH`）。
        /// 见该常量的文档：它存在的唯一理由是"上一轮还堵在链路队列里的分片必须可识别"。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<u32>,
        /// 自定义表情身份；老端缺省 false，仍按普通图片处理。
        #[serde(default)]
        sticker: bool,
        /// 共享归档事件身份；普通文件为 None。接收方只接受自己提交过的计划。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        share_event_id: Option<String>,
    },
    FileAccept {
        transfer_id: String,
    },
    FileReject {
        transfer_id: String,
        /// 断点续传：接收端**已持有的字节数**（0 = 没有前缀）。发送端据此偏移续发。
        #[serde(default)]
        received: u64,
    },
    /// `data`：文件会话密钥 AEAD 加密后的 base64（nonce || ciphertext），
    /// 密文在 TCP / 中继上均不透明。
    FileChunk {
        transfer_id: String,
        seq: u32,
        data: String,
        /// 与 `FileOffer.attempt` 同源：接收端据此把**上一轮**残留的分片安静丢掉。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<u32>,
    },
    FileDone {
        transfer_id: String,
        /// 同上。完成帧也必须可被识别为陈旧 —— 否则上一轮的 FileDone 会在这一轮
        /// 刚开头时到达，把一份只收了几个分片的文件判成"未完成"并打死。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<u32>,
    },
    /// 接收方对文件传输的最终确认（成功持久化并校验完成后才允许回 success=true）。
    /// 发送方只有收到 success=true 才能把本地文件消息推进到 delivered。
    FileCompleteAck {
        transfer_id: String,
        success: bool,
    },
    /// 分片级接收进度确认（接收端 → 发送端）：`received` = **已写入 `.part` 并计入
    /// 已收字节**的连续前缀字节数（与 `FileReject.received` / 断点续传同一权威口径）。
    ///
    /// 为什么需要它（BLE 大文件真机 2026-12-25）：发送方本地 `write_frame` 成功只代表
    /// 字节离开了本机，接收端可能还落后上百片；旧实现把本地写出当进展，于是 BLE 队列
    /// 被一次灌满、ACK/心跳被压住、最终在静默窗口里误判失败。有了这帧，接收端每持久化
    /// 一片就回报一次，发送端才能把在飞分片限制在有限窗口内，并以接收端确认为准等待完成。
    ///
    /// 兼容：只有对端声明了 `CONTENT_FEATURE_FILE_CHUNK_PROGRESS` 才发；`attempt`
    /// 缺省 = 旧语义（与 `FileChunk.attempt` 同源），上一次尝试的迟到 ACK 不得推进本轮窗口。
    FileChunkAck {
        transfer_id: String,
        received: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<u32>,
    },
    /// 取消一条在途的 1:1 文件传输 —— **发送方与接收方都可以发**，收的一方据此立刻停手。
    ///
    /// 语义只有"这一单不再继续了"，没有别的载荷：两侧的终态都由各自的
    /// `db::finalize_file_failure(Cancelled)` 落（`cancel_terminal` 墓碑是同一个出口写的，
    /// 所以"对端取消"与"我取消"在台账上是同一格 INV-P26 的第二种来源，不需要两套状态）。
    ///
    /// 兼容：只在对方声明 `CONTENT_FEATURE_FILE_CANCEL` 时才发（INV-P24 第 4 条）；
    /// 老端收到它只会 `Message::Unknown` 忽略、链路不动（第 1 条，v4.22.27 起已落地）。
    /// 走 High 优先级（见 `network/dispatch.rs`）：这条帧的目的是**打断一条正占着队列的
    /// 分片流**，排在 Low 就等于让自己等在要停的那批字节后面。
    FileCancel {
        transfer_id: String,
        /// 发这帧的那一端（接收侧校验它确实等于当前对端，防串单）。
        from: String,
    },
    // ---- 共享目录 ----
    ShareTreeRequest {
        request_id: String,
        from: String,
        to: String,
        /// 空串/缺省 = 旧协议整树；新协议按该相对目录只枚举直接子项。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        /// 单层目录的下一页偏移；旧端缺省为 0。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u64>,
    },
    ShareTreeResponse {
        request_id: String,
        from: String,
        /// 目标节点（None = 旧端直连回复）。有它才能在无直连时借中继一站送回。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
        entries: Vec<ShareEntry>,
        /// 是否还有下一页；新端按 offset 继续取，旧端缺省 false。
        ///
        /// `#[serde(default)]`：旧版本没有这个字段，默认 false。
        #[serde(default)]
        truncated: bool,
        /// 本次枚举的相对目录；旧端缺省为空串。
        #[serde(default)]
        path: String,
        /// 本次页的起始偏移；旧端缺省 None，新端一定回显 Some(offset)。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<u64>,
    },
    /// 请求对方共享目录中的文件（触发对方向我方发起文件传输）
    ShareFileRequest {
        transfer_id: String,
        from: String,
        path: String,
        /// 目标节点（None = 旧端直连发送）。见 ShareTreeResponse.to。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<String>,
    },
    /// 新能力：归档计划与提交。所有帧都带 to，单跳中继原样转发。
    ShareArchivePlanRequest {
        request_id: String,
        from: String,
        to: String,
        path: String,
        format_version: u32,
    },
    ShareArchivePlanResponse {
        request_id: String,
        from: String,
        to: String,
        plan: ShareArchivePlan,
    },
    ShareArchiveCommitRequest {
        plan_id: String,
        event_id: String,
        transfer_id: String,
        from: String,
        to: String,
        format_version: u32,
    },
    ShareArchiveCommitResponse {
        plan_id: String,
        transfer_id: String,
        from: String,
        to: String,
        accepted: bool,
        error: Option<String>,
    },
    /// 端到端签名完成回执；中继只转发，不提升旧 RelayReceipt。
    ShareDownloadReceipt {
        from: String,
        to: String,
        receipt: ShareDownloadReceipt,
    },
    ShareReceiptAck {
        from: String,
        to: String,
        ack: ShareReceiptAck,
    },
    /// Gossip 广播信封（去中心化消息分发）
    Gossip {
        envelope: GossipEnvelope,
    },
    /// 大文件切片中继转发（BitTorrent 式 Mesh 分发）
    RelayChunk {
        transfer_id: String,
        seq: u32,
        data: String,
        from: String,
        to: String,
        ttl: u8,
    },
    /// 群密钥分发（用成员公钥 ECDH 加密的群密钥）。
    /// 同时携带群名与成员列表：成员端据此在本地建群记录，
    /// 否则收到首条群消息时只能兜底成「群聊 g-xxxx」。
    GroupKey {
        group_id: String,
        from: String,
        to: String,
        key: String,
        /// 发钥人签署的明确邀请序号与完整群钥帧。旧端忽略。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grant: Option<GroupKeyGrant>,
        #[serde(default)]
        group_name: String,
        #[serde(default)]
        members: Vec<String>,
        /// 群主权威的管理员名单（≤3，不含群主）。旧端无此字段 ⇒ 默认空（仍按群主-only 裁决，
        /// 退化但不报错）。管理员踢人轮换密钥时随帧携带，接收端凭本机名单判定是否采信。
        #[serde(default)]
        admins: Vec<String>,
        /// 该群的当前逻辑时钟：成员上线拿到密钥时同步本地时钟，
        /// 保证其后续新消息序号大于清空边界等本地水位。
        #[serde(default)]
        clock: i64,
    },
    /// E2EE v2 群状态封套（见 `crate::e2ee_v2::GroupStateEnvelopeV2`）。
    ///
    /// 加法扩展：老端不认识 `type = "group_state_v2"` ⇒ 整帧降级成 `Message::Unknown`
    /// （忽略这一条、不断链、不重投）。`envelope` 自带签发者、签发者 Ed25519 公钥与签名，
    /// 接收方必须先用 `validate_group_state_v2` / `accept_group_state_v2` 校验通过，才可
    /// 改变任何本地群状态；仅收到本帧不代表接受。接收端在群族处理臂 `handle_group_messages`
    /// 中先校验直连发送方及 Hello 身份，再交 `db::apply_direct_group_state_v2`
    /// 原子更新群资料与签名快照。本阶段不中继、不换钥。
    GroupStateV2 {
        /// 已签名、待接收方校验的 v2 群状态封套（模型定义与 `e2ee_v2` 共用一份）。
        envelope: crate::e2ee_v2::GroupStateEnvelopeV2,
        /// 仅供已有锚点的离线成员验证历次群主移交，每份独立验签，不单独应用中间名册。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        transfers: Vec<crate::e2ee_v2::GroupStateEnvelopeV2>,
    },
    /// 群状态送达确认（接收端提交 `GroupStateV2` 或幂等命中同状态后回给直连发送方）。
    ///
    /// 加法扩展：老端不认识 `type = "group_state_ack"` ⇒ 整帧降级成 `Message::Unknown`
    /// （忽略、不断链、不重投）。本帧不携带密钥/名册/签名，**不改变任何群状态**：
    /// 发送方只把它当作「该直连 peer 已持久化该版本」的证据，用于清除待重投登记与
    /// 记录每 peer 已确认水位。发送方必须核对 `from == TCP peer_id`、`group_id` 与
    /// `state_version` 确为本机签发/发送且仍未确认的版本；错群/错版本/错 peer 一律忽略。
    GroupStateAck {
        group_id: String,
        state_version: u64,
        /// ACK 发送方（接收状态的一端；必须等于 TCP 对端 device_id）。
        from: String,
    },
    /// 群文件发起（不含文件内容）。`sealed_file_key`：发送方为本 transfer
    /// 生成的随机 32B 文件会话密钥，用**群密钥** AEAD 封装（seal_symmetric）——
    /// 群内成员用本地 GroupKey 解封，群外与中继无法解开。
    /// 后续群文件分片均以该 file_key 加密（下一阶段实现）。
    GroupFileOffer {
        transfer_id: String,
        group_id: String,
        sender_id: String,
        name: String,
        size: u64,
        sha256: String,
        sealed_file_key: String,
        /// 归属场景：`chat` = 普通群文件（进聊天时间线）；`todo` = 待办描述图片
        /// （只走传输管线把字节投递给全员，不进时间线、不弹气泡）。
        /// ⚠️ `default`：**未升级端发出的 offer 没有这两个键** —— 缺了会反序列化失败
        /// （升级后的端拒收旧端的群文件）。缺省 "" 走普通文件分支，与旧端语义一致。
        #[serde(default)]
        scope: String,
        /// `scope == "todo"` 时关联的 `todo_id`；其余场景为空。
        #[serde(default)]
        todo_id: String,
        /// 第几次发送尝试（轮次号）。群文件是扇出的，轮次按 (transfer, recipient) 各自生成；
        /// 接收端据此把上一轮还堵在链路队列里的残留分片安静丢掉。
        /// `None` = 旧端 / 本字段上线前的发送方 ⇒ 接收端按"当前轮次"处理（与旧行为一致）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<u64>,
        /// 自定义表情身份；老端缺省 false，仍按普通图片处理。
        #[serde(default)]
        sticker: bool,
    },
    /// 群文件分片。`data` = Base64(nonce || AEAD(file_key, plaintext))，
    /// file_key 仅存在于收发双方内存（AppState.group_file_keys），
    /// 群密钥只负责封装 file_key，绝不直接加密文件内容。
    GroupFileChunk {
        transfer_id: String,
        group_id: String,
        sender_id: String,
        seq: u32,
        data: String,
        /// 与 `GroupFileOffer.attempt` 同源：接收端据此丢掉上一轮的残留分片。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<u64>,
    },
    /// 群文件发送完毕（发送方全部分片已发出）。
    /// 接收端据此做最终校验（size + SHA-256）并落盘正式文件；
    /// 接收完成与否以接收端本地校验结果为准，本消息不是完成确认。
    GroupFileDone {
        transfer_id: String,
        group_id: String,
        sender_id: String,
        /// 同上；上一轮的 Done 不能把这一轮刚开头判成"未完成"。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attempt: Option<u64>,
    },
    /// 群文件接收完成确认（receiver → 原始 sender）。
    /// `sender_id` = ACK 发送者（即原 recipient），发送方必须校验
    /// sender_id == TCP peer_id，且 transfer 的 group_file.sender_id 是本机。
    /// success = 本地 size/SHA-256 校验通过并已 rename 落盘。
    /// 取消**群文件里的一格**（`transfer_id` + `recipient`），发送方与接收方都可以发。
    ///
    /// 与 1:1 的 `FileCancel` 是同一件事在"按成员那本账"上的版本：谁都不想再传这一格了。
    ///  · 接收方 → 发送方：`recipient = 我`，意思是"别再往我这儿发"；
    ///  · 发送方 → 某成员：`recipient = 该成员`，意思是"这一格停了"（其余成员继续）。
    /// 门控复用 `CONTENT_FEATURE_FILE_CANCEL`（一位管"能处理取消帧"这件能力，不拆两位）。
    /// 语义细节：只影响这一格；`group_files` 行的 `cancelled` 只在本机是接收方、
    /// 或发送方取消了**整单**（`cancel_file_transfer`）时才写 —— 单个成员退出不该把
    /// 整单标成已取消（那会让其他成员的气泡也变样）。
    GroupFileCancel {
        transfer_id: String,
        group_id: String,
        /// 被取消的那一格（收件人 device_id）。
        recipient: String,
        /// 发这帧的那一端。
        from: String,
    },
    GroupFileCompleteAck {
        transfer_id: String,
        group_id: String,
        sender_id: String,
        success: bool,
    },
    /// 群文件续传回执（接收端 → 原始 sender）：我已有 `received` 字节，请从那里继续。
    /// 只有声明了 `CONTENT_FEATURE_GROUP_FILE_RESUME` 的发送方会等待它；旧端把它当
    /// `Unknown` 忽略（链路保持，INV-P24 第 1 条）。
    GroupFileResume {
        transfer_id: String,
        group_id: String,
        /// 原始 sender（本帧的收件人）；用于无直连时借一跳中继送回。
        to_sender: String,
        /// 接收端磁盘上**实际可用**的前缀字节数（接收端是权威）。
        received: u64,
    },
    /// 群名变更广播（创建者改名后通知各成员同步本地群名）
    GroupRename {
        group_id: String,
        from: String,
        name: String,
    },
    /// 成员被移出群：仅群创建者发起，发给被移除的成员本人。
    /// 接收方删除本地群记录与会话，并撤销群密钥。
    GroupMemberRemoved {
        group_id: String,
        from: String,
        to: String,
    },
    /// 群主转让：仅**当前**创建者可发起。接收方校验 `from` 是本地记录的创建者、
    /// `to` 是群成员后，把本地群创建者改为 `to`。用于群主更换设备/卸载前移交
    /// 管理权，避免群永久失去改名/加人/踢人能力。
    GroupCreatorChanged {
        group_id: String,
        from: String,
        to: String,
    },
    /// 成员主动退群（非群主）。接收方把 `from` 从本地群成员中移除。
    /// 群主退出前必须先转让（由 `leave_group` 命令强制）。
    ///
    /// `proof` 是退群者本人签名的 v2 退群证明（域 `gosslan-leave-v1`，绑定群 id、设备 id、
    /// 当前邀请批次、已接受签名状态版本与随机事件 id）。可选字段保持旧客户端兼容：
    /// `None` 时不序列化，旧帧线格式逐字不变；旧客户端忽略未知字段。
    ///
    /// v2 治理权威（本机已接受 `gsv2:`）下的信任规则：
    /// - 非群主转告（`from != TCP 对端`）必须带有效证明，且转告者是当前成员、被转告者是
    ///   当前非群主成员；非群主永远不发明证明、不因无证明转告移除成员或换钥。
    /// - 直接通知也必须带有效证明；缺证明/无效证明只记录拒绝（可在后续重连/心跳重试），
    ///   绝不改成员表、不轮换群钥。
    /// - 真 legacy 群（从未接受签名 v2 状态）忽略 `proof` 并保留旧行为（允许无证明直接退群）。
    GroupMemberLeft {
        group_id: String,
        from: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proof: Option<crate::e2ee_v2::GroupMemberLeaveProofV2>,
    },
    /// **群历史拉取请求**（负责人 2026-10-16 需求：新进群的人自动拿到群里的聊天与群任务）。
    ///
    /// 一条请求要两件事，所以两帧就够（不再另开"探测帧"）：
    /// `limit = 0` 只要摘要（用来选源），`limit > 0` 要那一页数据。
    /// 于是「从谁那儿取」这个决定不需要第三种帧形状。
    GroupHistoryRequest {
        /// 本机生成的随机 id（base64）；应答原样带回，用于把回包交给等待中的请求方。
        request_id: String,
        from: String,
        to: String,
        group_id: String,
        /// keyset 游标：取 `(seq, id)` 严格大于这一对的一页。
        /// `-1` 是"从头"的哨兵 —— 不用 0 是因为库里可能有 `seq = 0` 的历史行，
        /// 那样第一页会整批漏掉它们（`seq > 0` 把它们挡在游标前面）。
        #[serde(default = "default_history_cursor")]
        after_seq: i64,
        #[serde(default = "default_history_cursor")]
        after_id: i64,
        /// 0 = 只要摘要、不要正文。
        limit: u32,
    },
    /// 群历史应答。正文见 `GroupHistoryReplyBody`（帧与交付给等待方的载荷**同一份类型**，
    /// 免得字段清单出现第二处）。
    ///
    /// ⚠️ 内容用**群密钥**密封（`reply.sealed`）而不是 X25519 双向密封：应答的是群里共有
    /// 内容，群内任何成员都该能解（口径与 `GroupFileOffer.sealed_file_key` 一致）。
    /// 帧本身只在**已验签的直连链路**上收发，所以链路上另有一层对端身份保证（INV-P21）。
    GroupHistoryReply {
        request_id: String,
        from: String,
        to: String,
        reply: GroupHistoryReplyBody,
    },
    /// 中继文件传输元数据（切片总数等，先于 RelayChunk）。
    /// `sealed_file_key`：与 FileOffer 同义——用接收方公钥封装的文件会话密钥，
    /// 中继节点不持有也不解封，仅接收方能解开。
    /// `file_sha256`：原文件 SHA-256（hex），中继不解密不校验，仅透传给接收方。
    RelayFileOffer {
        transfer_id: String,
        from: String,
        to: String,
        name: String,
        size: u64,
        total_chunks: u32,
        /// 发送方**实际使用**的分片尺寸（字节）。接收方按 `seq × chunk_size` 直接落盘，
        /// 于是整份文件不必驻内存（见 `file_relay::Reassembly`）。
        ///
        /// ⚠️ 为什么不能省：`total_chunks = ceil(size / chunk_size)` 是**不可逆**的，
        /// 从 `(size, total_chunks)` 反推会得到错的数（size=65537、chunk=65536 ⇒
        /// total=2 ⇒ 反推 32769），偏移全部错位、哈希必然不符。
        ///
        /// `default = 0` 表示"对端没声明"= 4 个版本之前的老发送方 ⇒ 接收侧**拒收并说明**，
        /// 不退回"整份进内存"那条 OOM 老路。老接收方会忽略这个字段，不受影响。
        #[serde(default)]
        chunk_size: u32,
        sealed_file_key: String,
        file_sha256: String,
        /// 自定义表情身份；老端缺省 false。
        #[serde(default)]
        sticker: bool,
        /// 共享归档事件；None = 普通中继文件。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        share_event_id: Option<String>,
    },
    // ---- Phase 8（ADR-0017）：外部 mesh（BitChat）的不透明帧 ----
    /// 外部 mesh 的包：Gosslan **只当中继** —— 收得到 / 去得掉重 / TTL 递减后转发，
    /// 不解密、不落库、不建用户/channel。`payload` 是原样字节的 base64。
    ///
    /// ⚠️ 决策更新（ADR-0017，用户裁定）：本版**不考虑旧版兼容**，
    /// 所以不需要能力门控/双读窗口；但保留健壮性底线 —— 畸形/超限帧**只丢这一帧、不断链**
    /// （见 [`validate_opaque_external`]）。
    OpaqueExternal {
        /// 外部帧的自有 id（仅用于去重；不进 Gosslan 的 message_id 体系）
        id: String,
        /// 剩余跳数（路由器会按自己的上限再裁剪一次）
        ttl: u8,
        /// 原样载荷（base64）
        payload: String,
    },
    /// **跨版本兜底**（INV-P24）：本机不认识的 `type` 解析成这个变体，
    /// 于是"收到未来版本的新帧"= 忽略这一条 + 记一条节流日志，
    /// 而不是反序列化失败 ⇒ 连接错误 ⇒ **拆链**（旧行为，会让老设备跟新设备连不上）。
    ///
    /// 只由 `read_frame` 产生，**发送侧永远不会构造它**（所以不需要为它定义线格式语义）。
    /// 已知 `type` 但字段畸形**不算**这里 —— 那是我们自己的 bug，必须继续报错，
    /// 否则就是把真实的协议错误静默吞掉（违反 INV-005 的精神）。
    Unknown {
        /// 线格式里那个我们不认识的 `type` 值（仅用于日志与诊断面板）
        wire_type: String,
    },
}

impl Message {
    pub(crate) fn group_key_signing_bytes(&self, grant: &GroupKeyGrant) -> Option<Vec<u8>> {
        let Self::GroupKey {
            group_id,
            from,
            to,
            key,
            group_name,
            members,
            admins,
            clock,
            ..
        } = self
        else {
            return None;
        };
        serde_json::to_vec(&(
            "gosslan/group-key-grant/v1",
            grant.invitation,
            grant.key_epoch,
            &grant.creator,
            group_id,
            from,
            to,
            key,
            group_name,
            members,
            admins,
            clock,
        ))
        .ok()
    }

    /// 诊断用：这条消息的**线格式类型名**（= `#[serde(tag = "type")]` 里的那个值）。
    ///
    /// 为什么从序列化结果反读、而不是手写一遍 `match`：`Message` 的变体一直在长，
    /// 手写映射就是给协议加了**第二份事实来源** —— 将来新增变体时忘了同步，
    /// 日志里会出现**错误的类型名**，比没有日志更坏（真机排查会被带偏）。
    /// 这里永远与 serde 一致，代价是序列化一次；**只在错误/诊断路径**调用。
    pub fn wire_kind(&self) -> String {
        serde_json::to_value(self)
            .ok()
            .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_string))
            .unwrap_or_else(|| "未知类型".to_string())
    }
}

/// 单个不透明外部帧的载荷上限（解码后字节）。取 256 KiB：足够装下 BitChat 的典型包
/// （其 MTU 是几十~几百字节），又远小于 `MAX_FRAME`，不会成为内存放大入口。
pub const MAX_OPAQUE_PAYLOAD: usize = 256 * 1024;
/// 外部帧允许声明的最大 TTL（路由器另有自己的 `max_ttl` 再裁剪一层）。
pub const MAX_OPAQUE_TTL: u8 = 16;
/// 外部帧 id 的长度上限。
pub const MAX_OPAQUE_ID: usize = 128;

/// 校验不透明外部帧（**纯函数，主机可单测**）。
///
/// 返回解码后的原样字节；任何不合规都返回 `Err(原因)`，调用方**只丢这一帧**并记日志
/// （这是 ADR-0017 决策更新里保留的那条底线：健壮性，不是兼容性）。
pub fn validate_opaque_external(id: &str, ttl: u8, payload_b64: &str) -> Result<Vec<u8>, String> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    if id.is_empty() || id.len() > MAX_OPAQUE_ID {
        return Err(format!("id 长度非法（{}）", id.len()));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
    {
        return Err("id 含非法字符".to_string());
    }
    if ttl == 0 || ttl > MAX_OPAQUE_TTL {
        return Err(format!("ttl 非法（{ttl}）"));
    }
    let bytes = STANDARD
        .decode(payload_b64)
        .map_err(|e| format!("payload 不是合法 base64：{e}"))?;
    if bytes.is_empty() {
        return Err("payload 为空".to_string());
    }
    if bytes.len() > MAX_OPAQUE_PAYLOAD {
        return Err(format!("payload 过大（{} 字节）", bytes.len()));
    }
    Ok(bytes)
}

/// Hello 帧的签名材料（版本前缀 + 全部连接身份字段）。
///
/// 用 `serde_json` 序列化元组而非手写字符串拼接：避免字段里出现分隔符时产生
/// 「不同字段组合出同一段字节」的歧义（长度前缀/分隔符逃逸问题）。
/// 接收方以 `device_id` 绑定的 Ed25519 公钥验签，从而确认 peer_id 不可冒充。
pub fn hello_signing_bytes(
    device_id: &str,
    tcp_port: u16,
    nonce: &str,
    x25519_pubkey: &str,
    ed25519_pubkey: &str,
) -> Vec<u8> {
    serde_json::to_vec(&(
        "gosslan-hello-v1",
        device_id,
        tcp_port,
        nonce,
        x25519_pubkey,
        ed25519_pubkey,
    ))
    .unwrap_or_default()
}

/// announce 的签名材料。
///
/// **只覆盖安全相关字段**：device_id / tcp_port / 两把公钥 / nonce。
/// 刻意**不含 nickname**：它随用户改名变化、且纯属展示信息，纳入签名会让
/// 「改个昵称 → 旧签名全部失效」；也不含 `kind`，由调用方保证是 announce。
pub fn announce_signing_bytes(
    device_id: &str,
    tcp_port: u16,
    nonce: &str,
    x25519_pubkey: &str,
    ed25519_pubkey: &str,
) -> Vec<u8> {
    serde_json::to_vec(&(
        "gosslan-announce-v1",
        device_id,
        tcp_port,
        nonce,
        x25519_pubkey,
        ed25519_pubkey,
    ))
    .unwrap_or_default()
}

/// UDP 广播/回复包
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct UdpPacket {
    /// "announce"（主动广播自身） | "who_has"（询问局域网内谁在线）
    pub kind: String,
    pub device_id: String,
    pub nickname: String,
    pub tcp_port: u16,
    /// X25519 公钥（base64，用于 ECDH）
    pub x25519_pubkey: Option<String>,
    /// Ed25519 公钥（base64，用于验签）
    pub ed25519_pubkey: Option<String>,
    /// 每次广播新生成的随机串（base64），参与签名 —— 防重放。
    /// 旧端不发送（`serde(default)`），判定见 `verify_announce`。
    #[serde(default)]
    pub nonce: String,
    /// Ed25519 签名（base64），覆盖 `announce_signing_bytes()` 的全部字段。
    ///
    /// 历史背景：本字段缺失时，`announce` 是一条**完全无认证**的信道 ——
    /// 包里的 device_id 与公钥都是明文，任何人都能伪造。曾经的后果是
    /// 「未签名的广播绑定了身份，且写进持久化的 friends 表」（见 CHANGELOG 4.9.1）。
    /// 现在补上签名后，**能**做到的：防篡改、防重放、让每条广播可归因到某个密钥持有者。
    /// **仍做不到**的：阻止攻击者用自己的密钥签一个「自称是某人」的包 ——
    /// 那是首次接触（TOFU）的固有限制，要靠带外指纹核对（见 `Peer.keys_verified` 的说明）。
    #[serde(default)]
    pub sig: String,
}

/// `announce` 的认证判定结果。
#[derive(Debug, PartialEq, Eq)]
pub enum AnnounceAuth {
    /// 签名有效：广播者持有其所声明 Ed25519 公钥的私钥。
    /// **注意这仍不等于「他就是那个 device_id」** —— 见 `UdpPacket::sig` 的说明。
    Verified,
    /// 无签名（旧端）。**仍然接受用于发现**：它只驱动「拨号」，
    /// 而真正的身份绑定由 Hello 验签决定（announce 来的公钥一律 `keys_verified = false`）。
    /// 硬拒会让旧端在局域网内彻底不可见 —— 代价大于收益。
    Legacy,
    /// 带签名但验不过：包被篡改或伪造，必须丢弃。
    Invalid(String),
}

/// 校验一条 `announce`/`who_has` 包的自签名。**纯函数**，便于单测。
pub fn verify_announce(pkt: &UdpPacket) -> AnnounceAuth {
    let (Some(x), Some(e)) = (
        pkt.x25519_pubkey.as_deref().filter(|s| !s.is_empty()),
        pkt.ed25519_pubkey.as_deref().filter(|s| !s.is_empty()),
    ) else {
        // who_has 不带公钥也不带签名，属正常形态
        return if pkt.sig.is_empty() {
            AnnounceAuth::Legacy
        } else {
            AnnounceAuth::Invalid("带签名但缺少公钥".to_string())
        };
    };
    if pkt.sig.is_empty() {
        return AnnounceAuth::Legacy;
    }
    if pkt.nonce.is_empty() {
        return AnnounceAuth::Invalid("带签名但缺少 nonce（无法防重放）".to_string());
    }
    let data = announce_signing_bytes(&pkt.device_id, pkt.tcp_port, &pkt.nonce, x, e);
    if crate::crypto::verify_signature(e, &data, &pkt.sig) {
        AnnounceAuth::Verified
    } else {
        AnnounceAuth::Invalid("签名校验失败".to_string())
    }
}

include!("protocol_tests.rs");
