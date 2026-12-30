//! 应用全局状态与前端交互类型。

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

use crate::db_hold::DbLock;
use std::time::Duration;

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::{mpsc, watch, Notify};

use crate::crypto::Identity;
use crate::db;
use crate::device::{collect_device_attrs, generate_device_id};
use crate::file_relay::RelayManager;
use crate::gossip_engine::GossipEngine;
use crate::logging::Logger;
use crate::mesh::manager::PeerManager;
use crate::mesh::path::PathKind;
use crate::mesh::router::MeshRouter;
use crate::protocol::{Message, TCP_PORT};

/// 系统语言是否为中文 —— **仅**「前端还没把解析结果推过来」时的兜底。
///
/// 后端不引入系统 locale 库，用 POSIX 环境变量 `LANG` / `LC_ALL` / `LC_MESSAGES`
/// 兜底：macOS/Linux 的 `LANG` 通常是 `zh_CN.UTF-8` / `en_US.UTF-8`，能正确判断。
///
/// **⚠️ Windows 上这里恒为「否」**（Windows 没有 `LANG` 这类变量；macOS 从 Finder 启动的
/// GUI 进程通常也没有）。所以它只能兜住"进程刚起来、前端还没推语言"的那一小段 ——
/// 正常路径以 [`AppState::is_zh`] 的优先级为准（前端推来的解析结果优先）。
fn system_lang_is_zh() -> bool {
    ["LANG", "LC_ALL", "LC_MESSAGES"].iter().any(|k| {
        std::env::var(k)
            .map(|v| v.to_lowercase().contains("zh"))
            .unwrap_or(false)
    })
}

/// 「跟随系统」时到底是不是中文 —— 纯函数，便于单测。
///
/// 优先级：**显式偏好 > 前端推来的解析结果 > 环境变量兜底**。
///
/// 为什么中间那一层必不可少（用户 2026-09-16 实测「加群的提示怎么是英文？」）：
/// 「跟随系统」的解析规则（`navigator.language`）**只在前端有一份**，而后端的兜底在
/// Windows 上恒为「否」—— 于是中文用户在**默认设置**下，后端生成的所有文案
/// （群成员变更 / 文件下载 / 托盘提示 / 窗口标题）全变英文，而界面本身是中文。
/// 前端启动时与每次切换语言都会把结果推过来（`set_ui_language` 命令），这里只负责取舍。
fn resolve_is_zh(preference: Option<&str>, ui_hint: Option<bool>, system: bool) -> bool {
    match preference {
        Some("zh-CN") => true,
        Some("en-US") => false,
        // 其它值（含 "system" 与历史脏值）一律按「跟随系统」处理
        _ => ui_hint.unwrap_or(system),
    }
}

/// 前端推来的「界面实际语言」三态（0 = 还没推过）。
const UI_LANG_UNKNOWN: u8 = 0;
const UI_LANG_ZH: u8 = 1;
const UI_LANG_EN: u8 = 2;

/// 热路径设置 `settings.language` 的内存缓存（审计 2.1i）。
/// is_zh() 在每段后端文案（托盘/日志/中继/群成员变更）上调用，逐次抢全局 db 锁
/// 会在消息洪峰 + 托盘重建时加剧争用。与 ui_lang 同型：未加载时读库一次回填，
/// 写入点（save_settings / reset_settings）同步更新。
const LANG_PREF_UNSET: u8 = 0;
const LANG_PREF_SYSTEM: u8 = 1;
const LANG_PREF_ZH: u8 = 2;
const LANG_PREF_EN: u8 = 3;
/// 键不存在 / 历史脏值：resolve_is_zh 对它们本就与 None 同路（跟随系统）。
const LANG_PREF_MISSING: u8 = 4;

/// 热路径设置 `notify_enabled` 的内存缓存（同上；每条通知判一次总开关）。
const NOTIFY_PREF_UNSET: u8 = 0;
const NOTIFY_PREF_ON: u8 = 1;
const NOTIFY_PREF_OFF: u8 = 2;

fn lang_pref_str(code: u8) -> Option<&'static str> {
    match code {
        LANG_PREF_SYSTEM => Some("system"),
        LANG_PREF_ZH => Some("zh-CN"),
        LANG_PREF_EN => Some("en-US"),
        _ => None,
    }
}

/// **运行状态的唯一快照**（用户要求的第 ② 项）。
///
/// 为什么必须合并：以前"局域网到底开着没有"在前端有**两份**表示 ——
/// `channels[lan].enabled`（来自 `get_channel_status`）与 `online`（来自 `get_network_status`），
/// 由两个命令 + 两个事件各自维护 ⇒ 必然出现"外面开了、里面还是关的"（用户实测过）。
/// 现在只有**一条路径**：`get_runtime_snapshot` 命令与 `runtime-changed` 事件（**带载荷**），
/// 前端只认这一份。
///
/// 注意 `peers`：完整节点列表仍走 `peers-updated`（它最多 3/s、只在脏时推，见 `emit_peers`），
/// 放进快照会让每次通道开关都搬一遍全表；这里只带**节点数**（空态文案要用）。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeSnapshot {
    /// 各通道状态（lan / bluetooth）：enabled / available / running / peers
    pub channels: Vec<crate::transport::ChannelStatus>,
    /// 局域网运行时是否在跑
    pub online: bool,
    /// 局域网绑定的本机地址（未运行时为 None）
    pub bound_ip: Option<String>,
    /// 蓝牙里"通道状态装不下"的那部分事实
    pub ble: BleRuntimeFacts,
    /// 本次启动是否因"上次在蓝牙模块崩溃"暂停了自动开启。
    /// `Some(原因)` = 已暂停（自动路径不得拉起）；`None` = 正常。
    pub ble_autostart_held: Option<String>,
    /// 当前在线节点数（不是完整列表）
    pub peer_count: usize,
    /// **我自己的在线状态**（用户 2026-09-12 定的规则）：
    /// 只要**任一通道在跑**（局域网 或 蓝牙）就算在线；**两个都关了才是离线**。
    ///
    /// 为什么单独给一个字段、而不是继续用 `online`（= 局域网在跑）：
    /// 手机端蓝牙是自动开启的（用户规则「有蓝牙就默认开」），此时即使没连 Wi-Fi，
    /// 用户也应该显示"在线"——用 `online` 会在这种场景下把用户标成离线。
    /// `online` 仍然保留（它是"局域网在跑"，界面里"局域网：N 个节点"那类 LAN 专属文案要用）。
    pub present: bool,
    /// 已配置的「跨网段 / VPN」端点数（**不是发现通道**，配置在设置页；这里只给"有没有"，
    /// 不给地址）。供「添加好友」页如实告知"还有哪些通道在线"。
    pub routed_endpoints: usize,
    /// 公网中转状态（同上：只给可公开的事实，**不含口令、不含服务器地址**）。
    pub relay: RelayRuntimeStatus,
}

/// 公网中转的运行状态（`ChannelStatus` 那套发现通道装不下它，且**绝不能带口令/地址**）。
///
/// 为什么单独一个结构、且只放两个 bool：快照既作为命令返回值、又作为 `runtime-changed`
/// 事件载荷发给所有窗口，还会被诊断读到 —— 口令与服务器地址属于"设置页才该出现"的敏感值
/// （见守卫 `relay_token_never_reaches_logs_or_diagnostics`），这里只放"开没开 / 通没通"。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayRuntimeStatus {
    /// 用户是否启用了公网中转（持久化偏好，不看是否真的连通）
    pub enabled: bool,
    /// 当前是否至少有一条中继电路（`path_kind == Relay` 的活跃链路）
    pub connected: bool,
}

/// 单个好友的公网中转诊断状态（**只给真实观测到的阶段**，不预测对端）。
///
/// `stage` 取值是稳定机器串（界面按它取 i18n 文案）：
/// `connecting` / `paired` / `securing` / `connected` / `reconnecting` /
/// `waiting_peer` / `server_rejected` / `unreachable` / `identity_failed` /
/// `session_failed` / `failed` / `idle` / `disabled` / `unconfigured` /
/// `direct_path`。`detail` 只放不含口令/密钥的错误说明。
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RelayPeerState {
    pub peer_id: String,
    pub stage: String,
    pub detail: String,
    pub attempts: u32,
    pub updated_at: i64,
    pub last_success_at: Option<i64>,
}

/// 蓝牙运行时事实（`ChannelStatus` 表达不了的部分）。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BleRuntimeFacts {
    /// 本次构建是否编译了 `bluetooth` feature（没编译时界面该说"此版本不含蓝牙"，
    /// 而不是含糊的"已关闭"）
    pub feature_compiled: bool,
}

/// 「设置已变更」事件名：设置窗口与主窗口靠它同步（见 `notify_settings_changed`）。
pub const EVENT_SETTINGS_CHANGED: &str = "settings-changed";
/// 「数据被清空」事件名（清除聊天数据 / 清缓存后的破坏性操作）。
///
/// 用户实测（Mac 4.1.10）：在设置里清了缓存、目录和聊天记录，**主界面毫无反应** ——
/// 因为"清除"只发生在设置窗口自己的 store 里（`ResetSection` 调的是那个窗口的
/// `chat.clearAllData()` + `refreshFriends()`），主窗口是**另一个 WebView**，
/// 它手里的会话列表/消息一条都没变。破坏性操作必须广播，否则用户会以为没清掉。
pub const EVENT_DATA_CLEARED: &str = "data-cleared";
/// 运行状态（通道/在线/绑定 IP）发生变化 —— 让**所有**窗口与页面立刻刷新同一份状态。
/// 用户实测「外面把局域网打开、里面还是关的」就是缺这条推送：两处 UI 各自持一份快照，
/// 谁都不知道对方改了。现在任何一次通道开关都会广播，前端统一重拉（唯一真相源在后端）。
pub const EVENT_RUNTIME_CHANGED: &str = "runtime-changed";
/// 「预览窗口已被销毁」事件名（用户手动关窗 / `close_image_preview` 生效的回声）。
///
/// 预览窗关闭即销毁（`AUX_PREVIEW_RESIDENT = false`，见 `commands/logs.rs`），所以
/// `WindowEvent::Destroyed` 是"窗没了"的**唯一回声**。主窗口与其他挂了
/// `useImagePreviewStore` 的文档收到后**只清状态**、**不得再关窗** —— 否则
/// 关窗 → 回声 → 再关窗会形成回环（而且第二次关的是一扇已经没了的窗）。
///
/// `cfg(desktop)`：唯一的使用方在 `commands/logs.rs` 的桌面预览窗路径里；移动端没有这扇窗，
/// 不加这个门会让 Android 目标报 `never used`（移动端编译门禁要求 0 warning）。
#[cfg(desktop)]
pub const EVENT_PREVIEW_CLOSED: &str = "preview-closed";

/// 「设置已变更」的载荷：**带补丁、且不回发给发起窗口**。
///
/// 旧实现是 `emit(EVENT_SETTINGS_CHANGED, ())` —— 无载荷、广播给所有人，于是每个窗口
/// （包括刚写完的那个）都要 `get_settings + get_device_info + get_share_dir` 全量重拉一遍。
/// 三个后果，用户都实测到了：
/// 1. **白拉**：改一次主题，两个窗口都重拉三份数据；
/// 2. **回灌**：发起窗口读到的是**写入前**的旧快照（去抖写入期间尤其明显）——
///    这正是"点了主题又跳回去"的根因，为此额外养了 `settingsDirty`/grace 一整套守卫；
/// 3. **事件乒乓**：重拉会走到 `pushUiLanguage()`，它又调 `set_ui_language()`，
///    后者再发一次 `settings-changed` ⇒ 两个窗口互相触发，形成高频 IPC 环。
///
/// 现在：`changed` 说明"哪些键变了"、`settings` 只带**变了的那些键的值**（接收方零 IPC 应用）、
/// `origin` 说明"谁改的"，而**发起窗口根本收不到**这个事件 ⇒ 上面三条一起消失。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    /// 变了的键（与 `Settings` 的 camelCase 序列化名一致）。
    /// 特殊值 `"*"` 表示"全量都变了"（恢复默认）⇒ 接收方做一次完整重拉。
    pub changed: Vec<String>,
    /// 发起窗口的标签（诊断用；发起窗口本身不会收到本事件）。
    pub origin: Option<String>,
    /// 只含 `changed` 里那些键的一小块快照，直接可被前端 `applySettingsSnapshot` 应用。
    pub settings: serde_json::Value,
}

/// 取出事件目标（监听方）的窗口标签。
///
/// 前端每个窗口的 `listen()` 在 Tauri 里注册为 `EventTarget::AnyLabel { label }`
/// （见 tauri 的 `filter_target`），其余变体是 Rust 侧监听时用的 —— 四种都取标签，
/// 才能保证"发起窗口收不到自己的事件"这件事对两种监听方式都成立。
fn event_target_label(target: &tauri::EventTarget) -> Option<&str> {
    match target {
        tauri::EventTarget::AnyLabel { label }
        | tauri::EventTarget::Window { label }
        | tauri::EventTarget::Webview { label }
        | tauri::EventTarget::WebviewWindow { label } => Some(label.as_str()),
        _ => None,
    }
}

/// 对端当前"**实际会走**"的链路类型（与 `pick_link` 的优先级一致：LAN > Routed > Relay > Bluetooth）。
///
/// 为什么要它：界面上的「蓝牙直连」以前是**反推**出来的（`p.ip || 蓝牙直连`），
/// 于是同一 Tailscale 网段（`Routed`）的设备也会被标成"蓝牙直连"（用户 2026-09-12 实测）。
/// 链路类型只有后端知道（`Link::path_kind` 由**来路**决定，不能从 IP 段反推），所以在这里判。
///
/// ⚠️ 这是一份**手写优先级数组**，不是穷尽 `match` —— 往 `PathKind` 加新变体时编译器
/// **不会**提醒这里，必须手动补（否则新变体永远选不上、静默退化成更低优先级）。
pub fn best_link_kind(kinds: &[crate::mesh::PathKind]) -> Option<crate::mesh::PathKind> {
    use crate::mesh::PathKind::*;
    [Lan, Routed, Relay, Bluetooth]
        .into_iter()
        .find(|&want| kinds.contains(&want))
}

/// 一条链路是否算「公网中继电路」。**唯一判据**：`path_kind == Relay`
/// （用枚举判，**不按服务器地址** —— 地址属于设置页，且换服务器不该让统计口径变）。
///
/// 为什么单独一个函数：`get_runtime_snapshot` 的 `relay.connected`（"有没有中继电路"）
/// 与 `commands/channel.rs` 里那条同源判断都读它。各写一遍 `== Relay` 的话，
/// 将来加一种中转形态就会只改到一处。
/// （5.15.44：`get_topology` 已按负责人拍板删除，原先的"两条"变回一处消费者。）
pub fn link_is_relay_circuit(link: &Link) -> bool {
    link.path_kind == crate::mesh::PathKind::Relay
}

/// 局域网在线节点（Peer Table 条目）
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Peer {
    pub device_id: String,
    pub nickname: String,
    pub avatar: Option<String>,
    /// 设备类型（"desktop" / "mobile"，空串 = 未知/旧端）。来自 Hello/UserInfo/Presence。
    #[serde(default)]
    pub device_type: String,
    pub ip: String,
    pub tcp_port: u16,
    pub last_seen: i64,
    /// 最近一次心跳往返时延（毫秒）
    pub rtt_ms: Option<u64>,
    /// X25519 公钥（base64，ECDH 用）
    pub x25519_pubkey: Option<String>,
    /// Ed25519 公钥（base64，验签用）
    pub ed25519_pubkey: Option<String>,
    /// 这对公钥是否**经过签名验证**（Hello 验签通过，或已验签的 Gossip 信封携带）。
    ///
    /// `false` 表示它只来自**未签名**的 UDP announce 广播 —— 那是一条任何人都能伪造的
    /// 信道（`UdpPacket` 里 device_id 与公钥都是明文，没有签名字段）。
    /// 因此未验证的公钥**只能用于发现与拨号**，绝不允许：
    ///   · 作为 `verify_hello` 的身份绑定（否则攻击者抢先广播即可让真实好友的 Hello 被拒）；
    ///   · 写入持久化的 `friends` 表（否则一次广播就能永久改掉好友的真实公钥，
    ///     我发给该好友的消息会改用攻击者公钥加密，E2EE 被击穿且重启不恢复）。
    #[serde(default)]
    pub keys_verified: bool,
    /// 首次发现该节点的时间戳（announce / Presence 首次学到）。用于「小 ID 兜底拨号」
    /// 判断「对端在线却迟迟连不上」（单向可达）——语义是**发现时间**，不是建链时间。
    #[serde(default)]
    pub first_seen: Option<i64>,
    /// 当前与它的**实际链路类型**：`"lan"` / `"routed"` / `"bluetooth"`（无链路则 None）。
    ///
    /// 由命令层（`get_peers` / `search_nearby_peers`）在读取时从 `links` 填上 —— 事件推送的
    /// peer 表不带它（那里是同步上下文，拿不到异步的 links 锁），界面以"字段缺失"为准不猜。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

/// 对端在 Hello 里声明的版本（`device_id -> 声明`）。
///
/// 只记录**声明值**，不做任何推断：老端不发这两个字段 ⇒ 两项都是 `None`，
/// 面板上如实显示"未声明"（而不是替它猜一个版本）。
///
/// 为什么单独一张表而不是挂到 `Peer` 上：`Peer` 会被 UDP announce 反复重建，
/// 而 announce 不带版本 —— 挂上去就会在每次广播后丢掉真值。
/// 这张表只在**验签通过的 Hello** 里写入，回收点与 `peer_content_features` 同一个。
#[derive(Clone, Debug, Default, Serialize)]
pub struct PeerVersion {
    /// 对端线格式版本（`None` = 老端未声明 ⇒ 按最低版本处理）
    pub protocol_version: Option<u32>,
    /// 对端应用版本串，**只给人看**（不参与兼容判断）
    pub app_version: Option<String>,
    /// 仅由本次已验签且成功落库的成员证明设置，独立于未签名的版本号。
    #[serde(skip)]
    pub(crate) group_state_key: Option<String>,
    /// 发送队列拒收的群。断线后的新 Hello 始终重新检查共同群。
    #[serde(skip)]
    pub(crate) pending_group_states: std::collections::HashSet<String>,
    /// 已成功入队、但尚未经一次心跳复送的群钥（`group_id`）。
    ///
    /// GroupKey 没有回执帧：发送成功只代表帧进了链路 mpsc 队列，链路抖动/瞬态
    /// 丢帧时无法从对端得到确认。这里按 peer 记住这类「已发未确认」的群钥，由
    /// 下一次心跳**只向该 peer 复送一次**后清除；新 Hello 重建 `PeerVersion`
    /// 即整份重置。它与 `pending_group_keys` 分开：后者表示「还没成功送出」，
    /// 会阻塞群资料先发；本集合只做一次有界的丢帧兜底，不退化成每轮心跳全量重发。
    #[serde(skip)]
    pub(crate) unconfirmed_group_keys: std::collections::HashSet<String>,
}

/// 一条已建立的 TCP 连接。
///
/// `endpoint` 让连接可以按**端点**去重（同一 peer 的 LAN 与 Tailscale 是两条不同连接），
/// 也是 6b「同一 Peer 多条 Connection」的判据。
#[derive(Clone)]
pub struct Link {
    /// 该连接对端的端点（transport 无关：TCP 地址或 BLE 标识）。
    ///
    /// 为什么不是 `SocketAddr`：BLE 端点没有 IP。见 `mesh::Endpoint` 与 ADR-0015。
    pub endpoint: crate::mesh::Endpoint,
    /// 这条连接**走的是哪条路径**（LAN / Routed / Bluetooth）。
    ///
    /// 为什么必须显式携带、而不是从 `endpoint` 的 IP 段反推（`path_kind_for`）：
    /// 用户把**私有网段地址**（10.x / 192.168.x / 172.16.x）填进「路由端点」时，
    /// 按 IP 反推会判成 LAN ⇒ ① `has_lan_path` 误判为真 ⇒ `ensure_link` 不再拨真正的
    /// LAN 路径（把 D5 的修复绕过去了）；② 选路时按最高优先级当成 LAN。
    /// 而 BLE 端点根本没有 IP，更无解。⇒ 路径类型必须由**来路**决定。
    pub path_kind: PathKind,
    /// 三级发送通道：High（控制帧，必须立即）、Normal（聊天/FileOffer）、Low（bulk 文件分片/大头像）。
    ///
    /// 替代旧的 bulk + priority 两级。BLE writer_loop 在 Low bulk 写入过程中会周期性
    /// yield 检查 High/Normal，避免 4KB FileChunk（273 片 MTU × 15ms = 4s）期间
    /// 控制帧 / 聊天消息排队等待。
    pub high: mpsc::Sender<Message>,
    pub normal: mpsc::Sender<Message>,
    pub low: mpsc::Sender<Message>,
    /// **本连接**的取消信号（M3#6 死链路拆除用）。
    ///
    /// 为什么需要它：全局 `shutdown` 只能整体停网，无法单独断开一条僵尸连接。
    /// 半开 TCP 上读循环会**永久**阻塞在 `read_frame`（既无数据也无错误），
    /// 于是链路一直留在 `links` 里 ⇒ `ensure_link` 认为 LAN 已连通、不再重拨，
    /// `try_send` 又只把消息投进 mpsc 就返回 Ok ⇒ **消息静默投进死路**。
    /// 有了它，健康 watchdog 可以在读活性长期过期时精确拆掉这一条连接，
    /// 让发现层重新建链。读写循环都会 select 这个信号。
    pub cancel: watch::Sender<bool>,
}

/// 待处理的好友申请
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct PendingRequest {
    pub from: String,
    pub from_nickname: String,
    pub from_avatar: Option<String>,
    pub ts: i64,
    /// 发出方稳定申请标识（首次登记时间）。撤回帧按它精确命中同一条申请；
    /// 老发送方不带这个字段时为 0，只能按"同一个人"处理。
    #[serde(default)]
    pub request_id: i64,
}

/// 会话的「当前链路」快照：最近一条消息走的链路 + 中间节点数。
///
/// - `path`：`"lan"` / `"routed"` / `"bluetooth"`。直连时是入站连接的真实路径；
///   桥接时是「最后一段」的路径（发送方第一段链路需信封携带，Phase 后续补齐）。
/// - `hop`：中间节点数（0 = 直连）。由 Gossip 的 ttl 反推（初始 ttl - 收到 ttl）。
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LinkState {
    pub path: String,
    pub hop: u8,
}

impl Default for LinkState {
    fn default() -> Self {
        LinkState {
            path: "lan".to_string(),
            hop: 0,
        }
    }
}

/// 单条消息记录（与前端一致）
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MessageRecord {
    pub id: i64,
    pub msg_id: String,
    pub conv_id: String,
    pub sender_id: String,
    pub receiver_id: String,
    pub kind: String,
    pub content: String,
    pub ts: i64,
    /// 每会话逻辑序号（Lamport 风格），排序与清空边界都以此为准。
    pub seq: i64,
    pub status: String,
    /// @ 的落点（#122 第二段）。与 `mention_ids` **不同待遇**：名单只随投递携带，
    /// 未读提醒另存 `mention_receipts`；这一份是"正文里哪一段算谁"，是**这条消息自己的历史事实**，
    /// 不落库就等于"重启之后同一句话换了意思"（同名两个人重新互相点亮）。
    /// 三态照旧：`None` = 不知道（老行 / 老对端 / 库里那一列写坏了）⇒ 呈现层按昵称兜底。
    #[serde(default)]
    pub mention_targets: Option<Vec<crate::protocol::MentionTarget>>,
    /// **持久本地身份**（DB v13→v14）。列表（VirtualList）用它做 Vue key：
    /// 乐观气泡在服务端 `msg_id` 到达之前就有一个稳定值，替换真实记录时 key 不变。
    /// 老行由迁移回填 `msg_id`；新行由插入 SQL 的 `COALESCE(?local_id, msg_id)` 保证非空。
    #[serde(default)]
    pub local_id: Option<String>,
    /// 这一行**上一次被判失败的原因码**（DB v14→v15，词表 = `error_codes::MESSAGE_FAIL_CODES`）。
    ///
    /// `None` 不是 bug，是一个要说出口的状态：v15 之前的老行、以及原因只是自由文本
    /// （文件传输那一族）的失败，都没有码。界面必须在 `None` 时回落到通用文案，
    /// 不许把裸码或空白念给用户。
    ///
    /// ⚠️ **只在 `status == "failed"` 时有意义**：`ack_delivered` 允许一条已判失败的消息
    /// 被迟到的 Ack 推进成 `delivered`，那一行上的旧码届时不能上屏。
    #[serde(default)]
    pub fail_code: Option<String>,
}

/// `message-received` 实际投递出去的形状 = 消息记录 + **只随本次投递、不落库**的 @ 名单。
///
/// 为什么不把 `mention_ids` 直接做进 `MessageRecord`：那个结构是"库里的一行"，
/// 而名单只是发送方对这一次投递给出的权威回答；未读提醒由 `mention_receipts` 单独持久化。
/// 把名单塞进消息行会造出一个"从库里读回来也不知道"的假字段。
/// `mention_targets` 则是那句话的历史事实，所以它随消息行落库。
#[derive(Serialize, Debug)]
pub struct IncomingMessage<'a> {
    #[serde(flatten)]
    pub record: &'a MessageRecord,
    /// 三态：`None` = 发送方没带这个键（旧版本）；`Some(含空)` = 发送方的权威回答。
    pub mention_ids: Option<&'a [String]>,
    /// @ 的落点（#122：群里同名两个人要分得开）。与 `mention_ids` 同样三态：
    /// `None` = 对端版本不认识这个字段 ⇒ 呈现层退回按昵称判（只能更准，不许变暗）。
    pub mention_targets: Option<&'a [crate::protocol::MentionTarget]>,
    /// B5：传输来源标签（\`live\` / \`backfill\`）；缺省（旧发送方/无来源位）时不写这个键。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<&'static str>,
    /// 原始发送时间（发送方 ts；只随本次事件传递，不落库）；用于 backfill 陈旧事件过滤。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_ts: Option<i64>,
}

/// B5：`message-received` 的投递来源标记（**只随本机事件传递**，不落库、不进协议/加密载荷）。
pub const MESSAGE_DELIVERY_LIVE: &str = "live";
#[cfg_attr(not(test), allow(dead_code))]
pub const MESSAGE_DELIVERY_BACKFILL: &str = "backfill";

/// 本机即时产生的消息/回填事件：记录字段逐项扁平保留，仅追加 `delivery`。
/// 只用于本机 event JSON，不写入 `messages` 表，也不参与签名/加密。
#[derive(Serialize, Debug)]
pub struct DeliveredMessageEvent<'a> {
    #[serde(flatten)]
    pub record: &'a MessageRecord,
    pub delivery: &'static str,
    /// 原始发送时间（发送方 ts；仅入站事件携带）；本机即时事件为 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_ts: Option<i64>,
}

/// 一条收藏（与前端一致）。
///
/// `content` 是**收藏当时的快照**：图片/文件类收藏的 `content.path` 已被改写成收藏副本路径
/// （而不是原消息里的下载目录路径），所以原消息被清理、会话被删之后这条记录仍然能打开。
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Favorite {
    pub id: String,
    pub msg_id: String,
    pub conv_id: String,
    pub sender_id: String,
    pub kind: String, // text | code | image | file
    pub content: String,
    /// 原消息时间（列表里显示"这条内容是什么时候的"）
    pub ts: i64,
    /// 收藏时间（列表排序键）
    pub favorited_at: i64,
    /// 收藏副本的绝对路径（仅 image/file，其余为 None）
    pub media_path: Option<String>,
    pub media_size: i64,
    /// 来源域：favorite（聊天收藏）/ note（独立笔记）/ self（发给自己）。
    /// 与 `favorited` 分离，自聊消息被主动收藏后仍保留 self 归属。
    #[serde(default = "default_favorite_origin")]
    pub origin: String,
    /// 是否进入「收藏」分类。取消自聊收藏只清这一位，不删记录。
    #[serde(default = "default_favorited")]
    pub favorited: bool,
    /// 副本是否还在磁盘上。**由命令层填充**（db 层不碰文件系统）：列表里给前端渲染
    /// 「已清理」占位用，避免用户点开才发现打不开。
    #[serde(default)]
    pub available: bool,
}

fn default_favorite_origin() -> String {
    "favorite".to_string()
}

fn default_favorited() -> bool {
    true
}

/// 会话摘要（会话列表）
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Conversation {
    pub id: String,
    pub kind: String, // single | group
    pub name: String,
    pub avatar: Option<String>,
    pub last_msg: Option<String>,
    pub last_ts: Option<i64>,
    pub unread: i64,
    /// 本机置顶（纯本地偏好，不广播不同步）。列表排序时优先于 last_ts。
    #[serde(default)]
    pub pinned: bool,
    /// 本机这一群的**历史同步状态**（`none/pending/running/stopped/done/gap`）。
    ///
    /// 只有群会话有值；单聊恒为 `None`。状态以 `settings` 里的
    /// `ghsync:group:<id>` 与在飞闸共同折算（见 `db::group_history`），
    /// 前端据此决定「历史补齐」入口是否露出 —— 不再靠进度事件在内存里猜。
    /// 老后端没有这个字段 ⇒ 前端按 `None` 回退到本地缺口表（新增字段，不改旧语义）。
    #[serde(default)]
    pub history_status: Option<String>,
}

/// 好友
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Friend {
    pub device_id: String,
    pub nickname: String,
    pub avatar: Option<String>,
    /// 设备类型（"desktop" / "mobile"，空串 = 未知）。从 peers 表现场读取。
    #[serde(default)]
    pub device_type: String,
    /// 对端 Gosslan 的**应用版本**（如 `"4.22.34"`）。`None` = 还没连过，或对方是
    /// 不报版本的老版本 —— 两者都不猜（见 `PeerVersion`）。只用于给人看。
    #[serde(default)]
    pub peer_app_version: Option<String>,
    /// 对端**线格式版本比本机高** ⇒ 界面给一句可解释提示（INV-P24）。
    ///
    /// 判定只有一处：`protocol::peer_protocol_is_newer`。前端**不再自己比数字** ——
    /// 那会把 `PROTOCOL_VERSION` 变成第二份真相源（本项目反复出事的形状）。
    #[serde(default)]
    pub peer_version_newer: bool,
    pub online: bool,
}

/// 群组
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub creator: String,
    pub members: Vec<String>,
    /// 管理员名单（≤ [`MAX_GROUP_ADMINS`]，不含群主）。群主权威同步（随 GroupKey 下发），
    /// 各设备凭**本机这份**判定授权（去中心化，发帧人自报不作数）。旧端无此字段 ⇒ 默认空。
    #[serde(default)]
    pub admins: Vec<String>,
    /// 本机这一群的**历史同步状态**（`none/pending/running/stopped/done/gap`）。
    /// 与 [`Conversation::history_status`] 同一份口径；`get_groups` 在命令层折算。
    /// 旧端没有此字段 ⇒ `None`。
    #[serde(default)]
    pub history_status: Option<String>,
}

/// 每群管理员上限（不含群主）。命令层与前端共用这一份口径。
pub const MAX_GROUP_ADMINS: usize = 3;

impl Group {
    /// 群主或管理员 ⇒ 拥有管理权（改名/加人/踢人/公告/特权撤回/待办全权/轮换密钥）。
    /// 任免管理员与转让群主仍**仅群主**，不走这个谓词。
    pub fn is_manager(&self, device_id: &str) -> bool {
        self.creator == device_id || self.admins.iter().any(|a| a == device_id)
    }
}

/// 本机信息
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct DeviceInfo {
    pub device_id: String,
    pub nickname: String,
    pub avatar: Option<String>,
    /// 本机设备类型（"desktop" / "mobile"）。
    pub device_type: String,
    pub tcp_port: u16,
    pub online: bool,
    /// 本机 X25519 公钥（base64）
    pub x25519_pubkey: String,
    /// 本机 Ed25519 公钥（base64）
    pub ed25519_pubkey: String,
}

/// 网卡信息
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct InterfaceInfo {
    pub name: String,
    pub ip: String,
    /// 是否为真实局域网卡（有广播地址、非 link-local、非 VPN 虚拟地址）。
    /// false 表示疑似 VPN / Clash / tun / tap 等虚拟网卡。
    #[serde(default = "default_true")]
    pub is_lan: bool,
}

fn default_true() -> bool {
    true
}

/// 链路候选（含评分），供开发者诊断面板展示 Discovery 实际看到的候选列表。
///
/// 用户 2026-09-13 要求「网卡-候选 也可以加上蓝牙」：于是 `kind` 把两类候选
/// 统一进一张表 —— `lan`（真实网卡）与 `bluetooth`（BLE 适配器这一条链路）。
/// 蓝牙行没有 IP/广播（蓝牙链路上没有这些概念），所以 `ip` / `broadcast` 为空，
/// 人类可读的状态放进 `detail`。
#[derive(Serialize, Clone, Debug)]
pub struct InterfaceCandidate {
    /// `lan` | `bluetooth`
    pub kind: String,
    pub name: String,
    pub ip: String,
    pub has_broadcast: bool,
    pub broadcast: Option<String>,
    pub is_rfc1918: bool,
    pub is_virtual: bool,
    pub score: i32,
    pub selected: bool,
    /// 一句话状态（蓝牙行用：「运行中 · 前台节奏 · 1 个对端」；网卡行为空）
    pub detail: String,
}

/// 蓝牙候选的失败退避条目（诊断面板展示"为什么这一轮没拨它"）。
#[derive(Serialize, Clone, Debug)]
pub struct BleBackoff {
    /// BLE 外设标识（**不是身份** —— 身份由 Hello 验签建立）
    pub id: String,
    /// 连续失败次数
    pub failures: u32,
    /// 距下次允许尝试还有多少毫秒（≤0 表示已到期）
    pub remaining_ms: i64,
}

/// 蓝牙运行时的可观测事实（诊断面板用）。
///
/// 为什么要单独一组：原来的诊断数据**全是局域网的**，纯蓝牙用户看到的是
/// `mode = offline`（用户 2026-09-13 反馈）。蓝牙是独立通道，必须有自己的状态。
#[derive(Serialize, Clone, Debug, Default)]
pub struct BleDiag {
    /// 本次构建是否编译了蓝牙特性（没编译时其余字段无意义）
    pub feature_compiled: bool,
    /// 用户开关状态（= 后端真实运行状态，见 `channels[bluetooth].enabled`）
    pub enabled: bool,
    /// 适配器是否可用（没有适配器 / 没有权限 = false）
    pub available: bool,
    pub running: bool,
    /// 已建立 BLE 链路的对端数
    pub peers: usize,
    /// 当前扫描节奏来源：`active`（前台/聚焦）| `idle`（后台/失焦）
    pub activity: String,
    pub scan_window_ms: u64,
    pub scan_interval_ms: u64,
    /// 最近一次扫描完成时间（ms since epoch，0=从未）
    pub last_scan_ts: i64,
    /// 最近一次扫描收到的广播总数
    pub last_scan_total: u32,
    /// 其中属于本应用服务的个数
    pub last_scan_matched: u32,
    /// 正在退避中的候选（按剩余时间倒序）
    pub backoff: Vec<BleBackoff>,
    /// 「不要再拨」名单大小（对端是指定拨号方时登记）
    pub no_dial: usize,
}

/// BLE 最近一轮扫描的统计（不直接序列化，由 `BleDiag` 组装给前端）。
#[cfg(feature = "bluetooth")]
#[derive(Clone, Copy, Debug, Default)]
pub struct BleScanStats {
    /// 该轮扫描完成时间（ms since epoch）
    pub last_ts: i64,
    /// 收到多少个广播
    pub total: u32,
    /// 其中多少个带本应用的服务 UUID
    pub matched: u32,
}

/// Discovery 运行时诊断状态（只读，供开发者面板展示）。
///
/// ⚠️ 用户 2026-09-13：「最近事件」已**合并进运行日志**（见 `AppState::push_diag_event`），
/// 不再在这里保留 ring buffer —— 事件该和别的日志在一起被搜索/复制，而不是孤零零一个面板。
#[derive(Serialize, Clone, Debug, Default)]
pub struct DiscoveryDiag {
    /// 当前网络模式：auto / manual / offline（**仅指局域网**；蓝牙状态看 `bluetooth`）
    pub mode: String,
    /// 实际绑定的 IP
    pub bound_ip: String,
    /// 选中的接口名称（如有）
    pub selected_interface: String,
    /// 选中的接口 IP（如有）
    pub selected_ip: String,
    /// TCP 监听地址
    pub tcp_listen: String,
    /// UDP 发现端口
    pub udp_port: u16,
    /// 广播目标地址
    pub broadcast_target: String,
    /// 组播地址
    pub multicast_group: String,
    /// 组播 join 结果
    pub multicast_join_result: String,
    /// set_multicast_if_v4 结果
    pub multicast_if_result: String,
    /// 最近一次广播发送时间（ms since epoch，0=从未）
    pub last_broadcast_send: i64,
    /// 最近一次组播发送时间
    pub last_multicast_send: i64,
    /// 最近一次 announce 接收时间
    pub last_announce_recv: i64,
    /// 候选链路列表（网卡 + 蓝牙，含评分）
    pub candidates: Vec<InterfaceCandidate>,
    /// 蓝牙通道事实（独立于局域网，纯蓝牙用户也看得见自己的状态）
    pub bluetooth: BleDiag,
    /// 本机线格式版本（与 `peer_versions` 同一屏对齐，跨版本排查先看这一行）
    pub protocol_version: u32,
    /// 本机应用版本（只给人看，不参与任何兼容判断）
    pub app_version: String,
    /// 各对端在 Hello 里声明的版本（按 device_id 排序）
    pub peer_versions: Vec<PeerVersionDiag>,
    /// 按**连接**（不是按 peer）列出的收发活性读数（按 device_id + endpoint 排序）。
    ///
    /// 为什么必须按连接：同一对 peer 之间可以同时挂着多条 socket（LAN / Routed / BLE），
    /// 而"对端整段没帧"这一类故障是**逐连接**发生的（2026-10-17 实测：一个 peer 的两条连接里
    /// 只有一条被判死）。把 peer 聚合起来看，坏的那条会被好的那条盖掉。
    pub conn_health: Vec<ConnHealthDiag>,
}

/// 诊断面板的一行「这条连接最后一次把字节读进来 / 写出去是什么时候」。
///
/// ⚠️ 两个时间戳的语义**不可互换**，也不许拿一个冒充另一个（`mesh::ConnectionHealth`）：
/// · `last_write_seen_ms` = 本端 writer **写出成功**的时刻。半开 TCP 上它会一直前进
///   （内核收下字节 ≠ 对端活着），所以它**不参与** `is_healthy`。
/// · `last_read_seen_ms` = 本端**读到并解析出一个完整帧**的时刻 —— 唯一"对端活着"的证据。
///   注意它量的是"成帧"，**不是**"socket 读到字节"：读循环是 `read_frame` 一次拿一整帧，
///   字节级与成帧级之间现有状态没有第三个读数。
/// · `None` = 这条连接建立以来从未发生过那件事（不是 0，0 会被读成"很久以前"）。
#[derive(Serialize, Clone, Debug)]
pub struct ConnHealthDiag {
    pub device_id: String,
    /// 进程内唯一连接 id（路由表/日志用的那份，原样带出以便与日志对齐）。
    pub conn_id: String,
    /// 端点的一行文本（TCP 是 `ip:port`，BLE 是 `ble:<地址>`）。
    pub endpoint: String,
    /// `lan` / `routed` / `relay` / `bluetooth`。
    pub path_kind: String,
    pub last_write_seen_ms: Option<i64>,
    pub last_read_seen_ms: Option<i64>,
    /// 距今多少毫秒（现算，`None` 时也是 `None`）。面板上一眼能看出"还在不在动"。
    pub write_age_ms: Option<i64>,
    pub read_age_ms: Option<i64>,
    /// 与选路/看门狗同判据的健康结论（只认读活性）。
    pub healthy: bool,
    pub consecutive_failures: u32,
}

/// 诊断面板的一行「对端声明了什么版本」。
///
/// 昵称在这里补而不是存进 `peer_versions`：那张表只记 Hello 那一次的声明，
/// 而昵称会随 UserInfo 变 —— 面板要说的是"现在这是谁"。
#[derive(Serialize, Clone, Debug)]
pub struct PeerVersionDiag {
    pub device_id: String,
    pub nickname: String,
    /// `None` = 对端是没报版本的老版本（面板显示"未声明"，不当成版本 0 也不当成版本 1）
    pub protocol_version: Option<u32>,
    pub app_version: Option<String>,
}

/// 文件传输进度事件
#[derive(Serialize, Clone, Debug)]
pub struct FileProgress {
    pub transfer_id: String,
    pub received: u64,
    pub total: u64,
}

/// 文件接收完成事件
#[derive(Serialize, Clone, Debug)]
pub struct FileDoneInfo {
    pub transfer_id: String,
    pub name: String,
    pub size: u64,
    pub path: String,
}

/// 链路停滞状态变化（只在**状态翻转**时发一次，不是每 tick 都发）。
///
/// 为什么需要它：`send_on_link` 在对端不收时会一直挂在背压上 —— 既不再发进度也不报错，
/// 界面就冻在同一个百分比最长到 deadline（1h）。用户需要知道"卡在网络上"而不是"软件死了"。
/// `idle_ms` = 距最近一次真正写出分片的毫秒数（以 writer 实发为准，不是投进队列）。
///
/// `reason`：**为什么停**（可空 = 就是普通的链路静默）。加它是为了不把"策略上暂时不发"
/// 说成"网络卡住"——只有蓝牙链路时超过 `BLE_FILE_SIZE_LIMIT` 的文件会保持 pending 等 LAN
/// 回来（2026-09-23 真机 600MB 复核），界面上必须能看出这是"在等更好的链路"而不是故障。
/// 老前端忽略这个字段（serde 跳过 None），新前端有它就显示它、没有就回退既有的「网络停滞」。
#[derive(Serialize, Clone, Debug)]
pub struct FileStalledInfo {
    pub transfer_id: String,
    pub stalled: bool,
    pub idle_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct FileFailedInfo {
    pub transfer_id: String,
    pub reason: String,
    /// J3-2（旅程走查 2026-11-20）：终局失败（如 SHA 校验不符）时，后端会给收件方
    /// 落一条本地失败展示行 —— 前端据此定位会话，把那行从库里拉回缓存。
    /// 非 SHA 路径（fail_taken_receive 的通用收尾）由调用方补同一个值。
    #[serde(default)]
    pub peer_id: String,
}

/// `message-status-changed` 事件载荷（审计第 4 项：跨会话状态补丁）。
///
/// 旧形状只发 msg_id 字符串 ⇒ 前端只能"重查正在看的会话"，没在看的会话缓存停到
/// 下次打开才被库里的真值纠正（取消/补发/删好友落库的状态在后台会话里一直不更新）。
/// 现在按「事件带不带结论」分家（与 `message-failed` / `file-cancelled` 同一条口径）：
///
/// - `status = Some(…)`：emit 前刚把这行 `messages.status` 写成该值 ⇒ 前端直接把事实
///   盖到**所有**缓存了这条消息的会话（含没在看的），不回库查、不整页重建；
/// - `status = None`：这一格的真相不是单一状态（群文件聚合台账 / `done` 闸门 /
///   写库没成功）⇒ 前端退回"只重查活跃会话"的旧路。**不许猜一个状态填进来** ——
///   假结论比没结论更坏（界面会显示一个库里不存在的状态）。
#[derive(Serialize, Clone, Debug)]
pub struct MessageStatusChanged {
    pub msg_id: String,
    pub status: Option<String>,
}

/// 代码/文本消息渲染切换后的广播载荷。
#[derive(Serialize, Clone, Debug)]
pub struct RenderChangedInfo {
    pub msg_id: String,
    pub kind: String,
    /// 代码语言（仅在 Some 时出现在 JSON 里）；`None` = 未指定，前端按内容自动识别。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
}

/// 文件传输状态
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct TransferInfo {
    pub id: String,
    pub peer_id: String,
    pub name: String,
    pub size: u64,
    pub direction: String,
    pub status: String,
    pub path: Option<String>,
    pub progress: f64,
    /// 排队中为什么不动；只对发送侧的 pending 行有意义。`None` = 没有额外阻塞信息。
    /// 取值由 `db::file_transfer::list_transfers` 与 `get_transfers` 的链路判据共同给出。
    pub blocked_reason: Option<String>,
    /// 建行的时刻（毫秒）。面板的排序键本来就是 `created_at DESC`，把它交给读侧，
    /// 统一任务中心才能跨四种任务排"最近的在前"——按数组下标猜时间会被过滤改乱。
    pub created_at: i64,
}

/// 本机这一群的**历史同步进度**（`settings` 里 `ghsync:group:<gid>` 那份 JSON）。
///
/// 负责人 2026-10-16 的需求形状：新进群的人要自动拿到群里的聊天与群任务。这件事可能
/// 跑一半就断网、重启、或那台最全的成员下线 ⇒ 必须有一个**落在盘上**的判断依据
/// （INV-P26：能从盘上证实的状态不许从界面上的读数倒推）。
/// `status` 取值：`pending`（还要继续，含"一趟没跑完"）、`done`（这一趟收口了）、
/// `stopped`（用户主动停止，可手动恢复）与 `gap`（当前成员身份不符导致历史不完整，
/// 可见缺口、不自动空转重试，可手动重试）。
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GroupHistorySyncState {
    pub status: String,
    /// 这一趟从谁那儿取的（只为日志与诊断；换源不算状态变化）
    pub source: String,
    /// 已同步进来的条数（本机侧读数，含被水位挡住的那些之外的部分）
    pub synced: i64,
    /// 源机报的总条数（进度分母；`0` = 还不知道）
    pub total: i64,
    pub updated_at: i64,
}

/// 群文件元数据（DB 表 group_files）。一个 transfer_id 对应一个群文件；
/// 成员投递状态在 group_file_recipients 中按 (transfer_id, recipient_id) 独立维护。
pub struct GroupFile {
    pub transfer_id: String,
    pub group_id: String,
    pub sender_id: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
    /// 'pending' | 'sending' | 'completed' | 'failed' | 'cancelled'
    /// （`cancelled` = 用户主动取消这一单，B2；它是**硬终态**：已取消的成员行与群文件行
    /// 都不许被晚到的进度、迟到的 ACK 或"重建接收会话"点亮回 `sending`。）
    pub status: String,
    pub created_at: i64,
    /// 归属场景：`chat` = 普通群文件；`todo` = 待办描述图片（不进时间线）
    pub scope: String,
    /// `scope == "todo"` 时关联的 todo_id
    pub todo_id: String,
}

/// 群文件单个成员的投递状态（DB 表 group_file_recipients）。
// 写入/推进在 network/transport/group_file.rs 与 commands/group_file_dispatch.rs；
// 这里只是 DB 行 → 前端的映射（list_group_file_recipients 的返回元素）。
#[allow(dead_code)]
pub struct GroupFileRecipient {
    pub recipient_id: String,
    /// 'pending' | 'sending' | 'completed' | 'failed' | 'cancelled'（同 `GroupFile::status`：
    /// `cancelled` 是硬终态，判据 `db::group_file_delivery_tests::a_cancelled_recipient_row_is_a_hard_terminal`）
    pub status: String,
    /// 0.0 ~ 1.0，与 file_transfers.progress 同一表示
    pub progress: f64,
    pub updated_at: i64,
}

/// `file_wire_progress` 的值：**本地写出**与**接收端确认**两套独立证据。
///
/// `at_ms` / `chunks` 同一个写入点（`transport::mark_file_wire_progress`，TCP 与 BLE 的
/// writer 都在 `write_frame` 成功之后调它）—— 本地写成功只证明字节离开本机。
/// `confirmed_bytes` / `confirmed_at_ms` 由收到的 `FileChunkAck` 更新（接收端已写入 `.part`
/// 的连续字节）；有界窗口、停滞判定与 `FileCompleteAck` 等待优先以它为准。
/// `attempt` 让 writer 的陈旧分片过滤与 ACK 轮次校验都能识别上一轮残留。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileWireProgress {
    /// 最近一次有分块写出的时刻（ms）。0 = 从未写出过。
    pub at_ms: i64,
    /// 累计已写出的分块数（本次 transfer 计数，收尾时随记录一起清掉）。
    pub chunks: u64,
    /// **接收端已确认**写入 `.part` 的连续字节数（`FileChunkAck.received`）。
    ///
    /// 0 = 尚未收到确认；与 `at_ms`/`chunks`（本地写出）严格分开：本地写出成功
    /// 只说明字节离开本机，绝不能当成对端已收。BLE 有界窗口与 `wait_complete_ack`
    /// 都以这个字段为准；`attempt` 保证上一轮的迟到确认不会推进本轮窗口。
    pub confirmed_bytes: u64,
    /// 最近一次收到接收端分片确认的时刻（ms）。0 = 从未确认过。
    pub confirmed_at_ms: i64,
    /// 本记录对应当前发送尝试的 `attempt`（`None` = legacy 帧不带轮次）。
    /// 供 writer 丢弃旧 attempt / 已结束流的残留分片，也供确认帧做轮次过滤。
    pub attempt: Option<u32>,
}

/// 活文件发送快照：一份稳定副本 + 建立时刻（用于陈旧清理）。
#[derive(Clone)]
pub struct SendSnapshot {
    pub path: std::path::PathBuf,
    pub size: u64,
    pub created_ms: i64,
}

/// 正在接收的文件状态
pub struct FileReceiver {
    pub file: std::fs::File,
    pub name: String,
    pub size: u64,
    pub received: u64,
    /// 直连 TCP 虽然有序，但仍校验序号，避免错误/恶意帧把文件静默拼坏。
    pub next_seq: u32,
    /// 当前这接收器属于**哪一轮**发送尝试（attempt epoch；0 = 未知/老端不带）。
    /// 由 FileOffer 设定（Offer 是权威，见 `file::frame_is_current` 第 3 条），
    /// 分片与完成帧用它过滤"上一轮还堵在链路队列里的残留"。
    pub attempt: u32,
    /// 已丢掉多少片"上一轮 attempt 的残留"。只用于诊断：没有这个计数，
    /// 界面上"进度不动了"就完全没有可解释的痕迹（而它恰恰是 epoch 在起作用）。
    pub stale_dropped: u32,
    pub tmp_path: PathBuf,
    pub final_path: PathBuf,
    pub peer_id: String,
    /// 上次进度上报时间（毫秒），用于节流 IPC 事件
    pub last_report_ms: i64,
    /// 最近一次**被喂进一个合法分片**的时刻（ms）。创建时也算。
    ///
    /// 为什么必须有（P1）：`last_report_ms` 是 IPC 节流用的、且有一处初始化成 0，
    /// 它不是"还在不在收"的证据；而协议里没有 cancel 帧，发送侧 abort 之后
    /// **不会通知接收端** ⇒ 没有这个时钟，被放弃的接收器会永久钉住
    /// 文件句柄与 `.part`（`sweep_stale_parts` 只删不在表里的）。
    pub fed_at_ms: i64,
    /// 本 transfer 的文件会话密钥：FileOffer 中以我方公钥 E2EE 封装，
    /// 解封后仅存于内存；每个分片以此 AEAD 解密，密文绝不落盘。
    pub file_key: [u8; 32],
    /// 发送方声明的原文件 SHA-256（hex），FileDone 时与实际哈希比对
    pub expected_sha256: String,
    /// 明文增量哈希：write_chunk 解密后 update，finish 时 finalize 比对
    pub hasher: sha2::Sha256,
}

/// 中继接收的文件会话状态（仅最终接收方持有；中继节点不解密不校验）。
pub struct RelayFileReceive {
    /// 本 transfer 的文件会话密钥（RelayFileOffer 中以我方公钥封装）
    pub file_key: [u8; 32],
    /// 发送方声明的原文件 SHA-256（hex）
    pub expected_sha256: String,
    /// 收到 RelayFileOffer 的时刻。**必须有**：本表按 transfer_id 索引，
    /// 而对端可以一直发新 offer 却永不发分片 —— 没有时间戳就无法回收，
    /// 内存会随对端行为单调增长（见 `sweep_stale_relay`）。
    ///
    /// 注意：这里**没有**增量哈希。中继分片按到达顺序解密，可能重复（多邻居
    /// 泛洪）、可能乱序（多中继路径时延不同）—— 任何"到达顺序增量喂哈希"的
    /// 方案在去重/排序之前都是错的。完整性校验在重组完成后对按 seq 组装的
    /// 明文一次性计算（2026-09-23 审计 1.8）。
    pub created_at: i64,
    /// 上一次给前端推 `file-progress` 的时刻（**每秒最多一条**）。
    ///
    /// 为什么必须有：中继分片在 BLE 上只有 4 KiB，几百 KB 的文件就是上万片，
    /// 而每条进度都要跨进程 + 过主线程消息循环 —— 逐片推会把"正在收文件"变成
    /// "界面卡顿"。进度存在这张表里而不是另开一份：它与本行同生同灭，
    /// 分两处存迟早有一边忘清（与 stalledTransfers 同一条教训）。
    pub last_progress_at: i64,
    /// 发送方声明的文件总字节（审计 SEC-05：中继也是"入站资源"）。
    ///
    /// 没有它，中继接收完全落在入站配额之外 —— 一条好友链路可以持续发
    /// `RelayFileOffer{ 每次新 id、size 任意 }` 把 `relay_file_keys` 与磁盘一起撑大。
    pub size: u64,
}

/// 共享目录树的应答内容：条目 + 是否还有下一页 + 相对目录 + 页起始偏移。
pub type ShareTreeReply = (Vec<crate::protocol::ShareEntry>, bool, String, Option<u64>);

/// 共享目录树的待应答表（键 = request_id）。
pub type PendingShareTree = Mutex<HashMap<String, tokio::sync::oneshot::Sender<ShareTreeReply>>>;

/// 归档计划只存在内存且最多 64 份；重启全部失效，下载者重新计划。
pub const MAX_SHARE_ARCHIVE_PLANS: usize = 64;
pub const MAX_SHARE_ARCHIVE_BUILDS: usize = 2;

/// 网络运行时句柄
pub struct NetworkHandle {
    pub shutdown: tokio::sync::watch::Sender<bool>,
    /// 用户配置的绑定地址（"0.0.0.0" 表示 auto，否则为手动指定的 IP）。
    pub bound_ip: String,
    /// Discovery 实际绑定的 UDP IP（auto 模式下为 find_lan_interface 选出的 LAN IP）。
    /// 用于诊断面板显示真实 bind 地址。
    pub actual_bound_ip: String,
    pub tcp_port: u16,
    /// 后台任务句柄（discovery 收包 / 广播、transport accept / 心跳）。
    ///
    /// `stop()` 必须等它们真正退出再返回：否则旧进程（或同一进程内旧实例）的
    /// TCP listener 仍挂在端口上，紧接着的 `start()`/新进程 bind 就会撞上
    /// AddrInUse（Windows 上表现为重启后永久掉线）。
    pub tasks: Vec<tokio::task::JoinHandle<()>>,
}

/// LAN 关闭、仅中继运行时的任务句柄（不占 `network` 槽，LAN 状态仍如实为"未运行"）。
pub struct RelayOnlyHandle {
    pub shutdown: tokio::sync::watch::Sender<bool>,
    pub tasks: Vec<tokio::task::JoinHandle<()>>,
}

/// 全局应用状态。
///
/// 加锁约定：所有 `std::sync::Mutex` 一律用
/// `lock().unwrap_or_else(|e| e.into_inner())` 取锁，**不要写 `.lock().unwrap()`**。
/// 原因：Rust 的互斥量在「持锁线程 panic」后会进入中毒状态，若后续都用 `.unwrap()`，
/// 一次 panic 就会让之后**所有**加锁点级联 panic（整个应用不可用）；
/// `into_inner()` 取回内部数据继续用，把影响限制在最初那次 panic。
/// （`tokio::sync::Mutex` 无中毒概念，正常 `.lock().await` 即可。）
/// 同时进行的拨号上限（见 `AppState::dial_permits`）。
/// 取 16：3 台设备的日常场景远远用不到，而伪造 announce 的洪泛会被它挡住。
pub const MAX_CONCURRENT_DIALS: usize = 16;

/// 同时保持的入站连接上限（见 `AppState::inbound_permits`）。
pub const MAX_INBOUND_CONNECTIONS: usize = 128;

/// 同时进行的群文件投递上限（见 `AppState::group_file_permits`）。
/// 取 8：每个在途成员约 1.2 MB 读缓冲 + AEAD/base64 副本，而每条链路的 Low 队列预算
/// 是 8 MiB（`network/transport/queue_policy.rs`）；200 成员无闸时 = 200 条链路、约
/// 1.6 GB 队列。8 并发既不让内存随群人数线性涨，也不把吞吐压成单线程。
pub const MAX_CONCURRENT_GROUP_FILE_SENDS: usize = 8;

/// 拨号在途标记的 RAII 守卫：Drop 即释放（任何提前 return / panic 都不会漏放）。
pub struct DialGuard {
    state: Arc<AppState>,
    key: String,
}

impl DialGuard {
    /// 尝试登记一个在途拨号；已被其他拨号占用时返回 `None`（调用方应直接返回）。
    pub fn try_acquire(state: &Arc<AppState>, key: String) -> Option<Self> {
        let inserted = state
            .dialing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone());
        if !inserted {
            return None;
        }
        Some(Self {
            state: state.clone(),
            key,
        })
    }
}

impl Drop for DialGuard {
    fn drop(&mut self) {
        self.state
            .dialing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

/// 群文件轮次号的启动种子：**纳秒级**的 epoch 时间。
///
/// 为什么必须是纳秒而不是 0/毫秒：接收端把"当前轮次"存在内存里，用
/// `attempt < 当前轮次 ⇒ 丢弃` 隔离上一轮的残留帧。发送端重启后如果从 0 重新数，
/// 新轮次会**小于**接收端记住的旧值 ⇒ 新 Offer 被当成残留直接丢掉，重启后永远续不上。
/// 取纳秒是因为它远大于"一个进程里 dispatch 的次数"：后启动的进程必然拿到更大的种子。
pub(crate) fn group_file_round_seed() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1)
}

/// 群文件投递在途守卫（键 = `(transfer, recipient)`，RAII）。
///
/// 为什么需要它：fan-out 与离线补发（Hello / 心跳 / 拨号 / BLE 建链都会触发）是**两条**
/// 入口。旧形状靠"一进 dispatch 就把行写成 `sending`"去重；但并发闸（`group_file_permits`）
/// 让任务可能在闸后**排队**，排队期间行必须保持 `pending`（否则 10 分钟的 stale-sending
/// 清扫器会把排队当卡死重投）⇒ 去重不能再靠状态行。这道内存闸补回那个不变量：
/// 同一 (transfer, recipient) 同时只许一个任务，排队中的也算一个。
pub struct GroupFileDispatchGuard {
    set: Arc<Mutex<std::collections::HashSet<String>>>,
    key: String,
}

impl GroupFileDispatchGuard {
    /// 已有同键任务 ⇒ `None`（调用方直接返回：不写状态、不重复投递）。
    pub fn try_acquire(
        set: &Arc<Mutex<std::collections::HashSet<String>>>,
        key: String,
    ) -> Option<Self> {
        let inserted = set
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone());
        inserted.then(|| Self {
            set: set.clone(),
            key,
        })
    }
}

impl Drop for GroupFileDispatchGuard {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

/// **1:1 文件发送的在途闸门**（键 = `file::file_peer_key(transfer_id, recipient)`）。
///
/// 为什么必须有它（判据⑩ 的根因，2026-11-01 取证）：1:1 那条投递此前**只有一道按 peer 的闸**
/// （`AppState::file_sending` + `PeerSendGuard`），而 ContentRequest 的服务队列是另一道按 peer
/// 的闸（`state.file_service`）—— 两道闸管同一个资源却彼此看不见 ⇒ 同一个
/// `(transfer_id, peer)` 可以有两个发送任务同时在跑（实测同一秒两条 `offer-sending`）。
/// 两个任务都会 `install_cancel_slot(同一 key)`，而后一次登记会把前一次的 `Sender` 挤掉 ⇒
/// 前者的 `cancel_rx` 以 `Err(Closed)` 完成 ⇒ 按现有口径被判成「用户取消发送」（没人点过取消）⇒
/// 落 `cancelled` + 墓碑 ⇒ 真正成功那一份的 `done` 被静默挡死。
///
/// 键与取消槽位**同一个格式**（`file_peer_key`）：这道闸管的正是"同一单同一收件人只许一个发送任务"，
/// 换一种拼法就是同一件事两处各算一遍（本仓反复付钱的那类缺陷）。
///
/// 与 `group_file_dispatching` 的差别只有一条：群那条覆盖 fan-out 与离线补发两个入口，
/// 这一条覆盖 outbox 补发与 ContentRequest 回发两个入口。
///
/// ⚠️ 「清除数据」那趟**故意不清这一份**：集合里的每个键都代表一个**仍在运行的任务**，
/// 清掉它等于允许第二个任务同时发同一单（正是这里要防的形状），而那个任务自己的守卫仍会在
/// 结束时 `remove` 一个不属于它的键。`file_sending` / `file_send_cancels` 被清时顶多让在途任务
/// 丢掉登记，而这一份被清会**造出并发** ⇒ 不清。
pub struct FileSendGate {
    set: Arc<Mutex<std::collections::HashSet<String>>>,
    key: String,
}

impl FileSendGate {
    /// 抢占「这一单 × 这一收件人」的发送权。
    /// `Some` = 抢到（守卫活着期间持有，离开作用域归还）；
    /// `None` = 已有任务在途（`AlreadyInFlight`）⇒ 调用方**本轮跳过**：不写台账、不发事件、
    /// 不消耗 outbox 的 attempts（下一次建链/心跳还会捞到它）。
    pub fn try_acquire(
        set: &Arc<Mutex<std::collections::HashSet<String>>>,
        key: String,
    ) -> Option<Self> {
        // `HashSet::insert` 返回 false = 键已存在 ⇒ **没有**取得所有权，也就绝不能归还别人的那一格。
        // 所有权由这次插入的结果决定，不是由"谁最后写"决定。
        let inserted = set
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone());
        inserted.then(|| Self {
            set: set.clone(),
            key,
        })
    }
}

impl Drop for FileSendGate {
    fn drop(&mut self) {
        // 只可能删到自己那一格：`try_acquire` 失败时根本不会构造出这个守卫，
        // 而在守卫活着期间同键的第二次 `try_acquire` 必定失败。
        self.set
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

/// 群文件会话密钥条目（内存态）。**不派生 Debug**：密钥不许被 `{:?}` 带进日志。
pub struct GroupFileKey {
    pub key: [u8; 32],
    pub at_ms: i64,
}

impl GroupFileKey {
    pub fn new(key: [u8; 32]) -> Self {
        Self {
            key,
            at_ms: crate::db::now_ms(),
        }
    }
}

/// 窗口打开后要把那条任务"怎么办"（见 `todo_focus_request`）。
///
/// 两个模式对应任务卡上的两个命中区（2026-10-29 负责人）：
/// - `detail`：底部「查看任务」—— 落到那条任务的**详情**是既有行为；
/// - `highlight`：卡片**上半区** —— 只滚到这条并闪一下，表示"就是这一条"，不展开详情。
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TodoFocus {
    pub todo_id: String,
    pub mode: String,
}

/// 预览窗口里的一张图 —— 字段名与前端 `PreviewImage` 一一对应（camelCase 上线）。
///
/// ⚠️ 刻意**只带引用**（`msg_id` / `cid`）或自包含的 `data_src`：
/// 主窗口里那些 `blob:` objectURL 跨文档一律取不到字节，传过去就是一片破图。
/// 所以能不能走独立预览窗口，判据就是"每一条都可寻址"（见前端 `deliverableToWindow`）。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PreviewItem {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub msg_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_src: Option<String>,
    /// 收藏图片：按收藏 id 让预览窗口自己 `read_favorite_preview` 取字节
    /// （主窗口里的 objectURL 跨文档失效，传 URL 过去一定是破图）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub favorite_id: Option<String>,
}

/// 一次"看图"投递的完整内容（相册 + 起始下标）。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PreviewGallery {
    pub items: Vec<PreviewItem>,
    pub index: usize,
}

/// 上一次渲染层自愈的结果，前端横幅一次性取走（`ui_recovery_take`）。
///
/// 只描述**这一次动作**的结局，不承载判定依据 —— 判定在 `watchdog::recover_decision`，
/// 入参里没有版本字段（5.16.74 与之后的版本同一套逻辑）。
#[derive(Clone, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UiRecoveryNotice {
    /// `recovered`：重载后心跳已回；`suggest_restart`：自动恢复没救回来，建议手动重启。
    pub kind: String,
    /// 触发时的心跳停滞时长（ms）。
    pub stalled_ms: i64,
    /// 本轮做过的自愈动作次数（reload / restart）。
    pub actions: u32,
}

pub struct AppState {
    pub app: AppHandle,
    pub db: DbLock<Connection>,
    pub device_id: String,
    pub tcp_port: u16,
    /// 前端推来的「界面实际用的是哪种语言」（三态，见 [`Self::is_zh`] 与 `set_ui_language`）。
    ///
    /// 只存内存、**不落库**：它是前端解析结果的缓存，每次启动前端都会重新推一次；
    /// 落库反而会多出一份可能与 `settings.language`（那是**偏好**，不是结果）不一致的状态。
    ui_lang: AtomicU8,
    /// `settings.language` 的内存缓存（热路径，见模块顶部常量注释；审计 2.1i）。
    lang_pref: AtomicU8,
    /// `notify_enabled` 的内存缓存（同上）。
    notify_pref: AtomicU8,
    /// **在途拨号**集合（D6）：正在 connect/握手的拨号键（peer_id 或端点字符串）。
    ///
    /// 为什么需要：`connect_to_peer` 的"已连接？"检查与"登记链路"之间隔着 connect +
    /// 握手（最长 10s），是典型的 check-then-act。两条并发路径（Routed 每端点一个任务、
    /// LAN announce 触发的 ensure_link）会同时看到"还没连上" ⇒ 同一目标被拨两次，
    /// `links[peer]` 出现两条完全相同的端点。有了在途标记，第二个拨号直接返回。
    pub dialing: Mutex<std::collections::HashSet<String>>,
    /// 外部应用设备认证的**待确认事务**（复合键 rp_origin+client_id+request_id → pending）。
    /// 内存态、cap 4、过期清除；批准**RP 回写 2xx 后**才消费移除（可重试，#1），拒绝即消费。
    /// 不含密钥材料（设计文档 §5）。键与代际见 `device_auth::pending_key` / `PendingDeviceAuth::generation`。
    pub device_auth_pending:
        Mutex<std::collections::HashMap<String, crate::device_auth::PendingDeviceAuth>>,
    /// 设备认证待确认事务的**全局代际计数器**（#8）：每插入一条事务 +1，清数据时再 +1。
    /// 排队中的批准凭「键 + 代际」对账：事务被消费/清数据/同键重插后，旧在途批准必须放弃。
    pub device_auth_generation: AtomicU64,
    /// 同一 RP 的授权**排队锁**（rp_queue_key → 异步互斥，#1）：同 RP 的多个批准依次处理
    /// （不是单飞拒绝），不同 RP 并行。只在用户批准时按 RP 建锁，数量受已授权应用数约束。
    pub device_auth_rp_locks: Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// **外部分享到会话**的待处理队列（share_id → prompt）：内存态、cap 8、TTL 10 分钟。
    ///
    /// 为什么不落库：分享是一次性动作，进程重启后用户不会指望昨天点的链接还挂在界面上；
    /// 落库反而要新增表与清理策略（Frozen Core 的 schema 红线）。
    pub external_share_pending: Mutex<std::collections::HashMap<String, crate::share::SharePrompt>>,
    /// 并发拨号上限信号量（**不是**在途去重，是资源上限）。
    ///
    /// 为什么还要它：在途集合只挡"同一目标"，挡不住"一万个不同目标"——伪造 announce
    /// 可以让发现层对着大量黑洞地址同时发起 connect，每个最长 10s。给一个上限后，
    /// 超出部分本轮直接放弃（下一个 announce 周期还会再来），不会堆积任务与 socket。
    pub dial_permits: Arc<tokio::sync::Semaphore>,
    /// 入站连接上限（`handle_incoming` 任务持一个许可直到连接结束）。
    ///
    /// 与 `dial_permits` 对称：一个管"我拨出去"，一个管"别人拨进来"。
    /// 128 对 3 台设备绰绰有余，而伪造 announce/洪水连接会被它挡在 accept 之后立刻丢弃。
    pub inbound_permits: Arc<tokio::sync::Semaphore>,
    /// 群文件投递的**全局并发闸**（传输调度层，不是命令层）。
    ///
    /// 群发对每个可达成员各 `spawn` 一个任务；闸放在这里才能同时约束"任务数"和
    /// "每条链路队列里的字节"。`acquire().await` 是**无损等待**：排队成员保持
    /// `pending`，不放宽、不丢文件（拍板：可靠性/完整性不得为省资源静默降级）。
    pub group_file_permits: Arc<tokio::sync::Semaphore>,
    /// 蓝牙运行时句柄（`feature = "bluetooth"` 才有；见 `network/ble.rs`）。
    ///
    /// 与 LAN 的 `network` 字段同思路：句柄在 AppState 里，`start/stop` 由命令层驱动。
    /// 默认 `None`，且只有用户在设置里打开「蓝牙」才会启动 —— 局域网不受影响。
    #[cfg(feature = "bluetooth")]
    pub ble: Mutex<Option<crate::network::ble::BleHandle>>,
    /// **不要再主动拨的 BLE 外设标识**（central 侧）。
    ///
    /// 为什么需要（用户 2026-09-12 实测的"点加好友：发送失败，连接已关闭"）：
    /// 两端都同时跑 central + peripheral，于是**互相拨号**，形成两条镜像 BLE 链路：
    ///   · 手机（大 id）拨 Mac（小 id）→ 成功建链 A；
    ///   · Mac（小 id）也在扫手机 → 每轮扫描都去拨一次 → 被手机按"镜像链路"规则拒掉
    ///     （不回 Hello）——**拒是拒了，但每次连接本身都会打断手机那条 GATT server 连接**，
    ///     于是链路 A 45s 收不到一帧、被看门狗拆掉、再重来。
    /// 规则与 TCP 的 `should_dial` 一致：**大 id 是这台链路上的指定拨号方，小 id 只接受**。
    /// 小 id 在握手验签后就知道"对端比我大 ⇒ 该它拨我"，把该外设标识记进这里，
    /// 之后扫描直接跳过它 —— 不再去打扰那条好的链路。
    ///
    /// 值 = **这条记录的过期时刻**（毫秒时间戳）。记录过期后允许再拨：指定拨号方一次
    /// 漏扫/休眠/失败就永久拉黑，会让小 id 一侧整场会话都不再尝试（真机体感
    /// 「搜得到但一直连不上 / 时好时坏」）。TTL 与判据见 `network::ble::BLE_NO_DIAL_TTL_MS`。
    ///
    /// 清空时机：蓝牙通道停止时（下次开启重新学一遍）。
    #[cfg(feature = "bluetooth")]
    pub ble_no_dial: Mutex<std::collections::HashMap<String, i64>>,
    /// **确认在广播的 BLE 外设标识**（central 侧，每次开启蓝牙时清空后重新学）。
    ///
    /// 为什么需要（ADR-0015 §7-f，Windows Phase 1）：BLE 上"谁拨号"原本是
    /// `should_dial_ble(my_id, peer_id) = my_id > peer_id`，而这条规则**只在两端都能广播
    /// 时才成立**（它的前提是"我不拨，对方也会拨我"）。Windows 这一轮只做 central
    /// （不能广播、不能被连），照搬该规则就会在"Windows 的 id 更小"时**两侧都不拨**，
    /// 链路永远建不起来。
    ///
    /// 于是判据补一条：**对端不广播 ⇒ 必须由我们拨**。这个集合就是"对端确实在广播"的
    /// 事实来源 —— 只有真的在扫描结果里见过它的外围广播才登记，不是靠平台常量猜。
    ///
    /// 只记内存、不落库：广播是每次开机重新发生的事，持久化只会带来陈旧数据。
    #[cfg(feature = "bluetooth")]
    pub ble_peer_advertises: Mutex<std::collections::HashSet<String>>,
    /// **立刻扫一轮 BLE** 的触发通道（与 LAN 的 `probe` 同一个范式）。
    ///
    /// 为什么需要（用户 2026-09-13 要求「扫描快一点」）：BLE 的扫描循环是
    /// 「扫 3s → 等 10s」的周期任务，用户点开「添加好友」时**最多要等一整个周期**
    /// 才可能看到对端。LAN 那条路早就有按需探测（`search_nearby_peers` + `who_has`），
    /// BLE 一直缺 —— 用户侧的体感就是"蓝牙搜不到/很慢"。
    ///
    /// 语义：发一个新值 ⇒ 扫描循环立刻结束当前的等待、马上开扫一轮（不重置退避，见
    /// `scan_loop` 里对 `user_triggered` 的处理）。
    #[cfg(feature = "bluetooth")]
    pub ble_scan_now: Mutex<Option<tokio::sync::watch::Sender<u64>>>,
    /// BLE 候选的**失败退避**：外设标识 → (连续失败次数, 下次允许尝试的时间)。
    ///
    /// 为什么需要：BLE 上"连过去被拒"是常态，而**每次连接尝试都会打扰对端**
    /// （Android 的 GATT server 对同一 central 的新连接会替换旧连接）。
    /// 不冷却就会变成"每轮扫描都去打扰一次"的抖动 —— 用户真机日志里正是 13s 一轮、
    /// 把手机拨过来的那条好链路反复打断。
    #[cfg(feature = "bluetooth")]
    pub ble_dial_failures: Mutex<std::collections::HashMap<String, (u32, i64)>>,
    /// 应用是否处于「前台且窗口聚焦」（用户 2026-09-13 提的功耗策略）。
    ///
    /// 由前端在 `visibilitychange` / `focus` / `blur` 时调 `set_app_active` 更新，
    /// 蓝牙扫描循环据此选快/慢节奏（见 `network::ble::SCAN_INTERVAL_*`）：
    /// 前台（用户在用/PC 窗口聚焦）= 提高刷新率；后台/失焦 = 降频；进程退出/被杀 = 天然停止。
    /// 注意：这个值只在**稳定 ≥2s** 后才真正翻转（抖动由 `focus_rhythm` 吸收）。
    pub app_active: AtomicBool,
    /// 前台/失焦信号的防抖状态（见 `focus_rhythm`）。
    ///
    /// 为什么不直接 `swap`：窗口焦点/可见性事件会抖动，逐个翻转就会把扫描节奏带着跑
    /// （用户 2026-11-04 Win11 日志：12 秒内 6 次来回，扫描被强制唤醒 6 次）。
    pub focus_rhythm: Mutex<crate::focus_rhythm::FocusRhythm>,
    /// 唤醒 BLE 扫描循环**立刻扫一轮**：从后台切回前台、或用户打开「添加好友」时，
    /// 不必再等一个（后台节奏下最长 30s 的）慢周期。
    #[cfg(feature = "bluetooth")]
    pub ble_wake: Arc<Notify>,
    /// BLE 最近一轮扫描统计（诊断面板用）。
    #[cfg(feature = "bluetooth")]
    pub ble_scan: Mutex<BleScanStats>,
    /// 中继授权配置（P2 / M4）：策略 + 白名单。
    ///
    /// 为什么缓存在内存：转发热路径上 gossip 可能每秒几十条，为了一个策略字段去锁
    /// SQLite 是纯浪费。启动时从 settings 读入，`save_settings` 时更新。
    pub relay_policy: Mutex<crate::mesh::relay_policy::RelayConfig>,
    /// 公网中转的逐好友阶段观测（内存态，只用于诊断面板/设置页展示）。
    /// 与 `relay_policy` 一样不落盘：这是"这一轮试到哪了"的运行时事实，重启即重置；
    /// **不存口令、不存协商密钥、不存消息内容**。规模受绑定好友数约束（只登记好友）。
    pub relay_peer_states: Mutex<HashMap<String, RelayPeerState>>,
    /// 替别人转发过的群信封（有界、进程内）—— 晚到成员下一次建链时从这里补递（#77）。
    /// 为什么放内存不建表：转发热路径每秒可能几十条，为一份**注定会过期**的缓存去锁
    /// SQLite 是纯浪费；代价是中间人重启后这段历史的补递窗口就没了（边界写进
    /// `mesh/gossip_replay.rs` 与本文件的判据，不许读成"群消息最终一定一致"）。
    pub gossip_relay: Mutex<crate::mesh::gossip_replay::GossipRelayCache>,
    /// 文件接收落盘目录（可变：设置页可改，改后新接收的文件落到新目录）。
    pub downloads_dir: Mutex<PathBuf>,
    /// 缓存目录：图片 / 音频 / 文件等二进制落盘于此（SQLite 不存 BLOB）
    pub cache_dir: PathBuf,
    /// 收藏媒体的**独立副本**目录（`app_data/favorites/media`）。
    ///
    /// 刻意与 `cache_dir` / `downloads_dir` 分开：那两个目录会被「存储清理」按配额与保留期
    /// 删除（见 `storage/cache_cleaner.rs`），而收藏是"用户明确要留住的东西"
    /// —— 微信的收藏也是独立存储，删聊天记录、清缓存都不该把它弄丢。
    /// 所以它**不在** `media_dirs` 里，清理逻辑不会碰它；只有「清除数据」会显式清空。
    pub favorites_dir: PathBuf,
    /// 本机**发出的图片/文件**的托管副本目录（`app_data/sent`）。
    ///
    /// 为什么不能继续放 `cache_dir/imports` 或 `downloads_dir`（2026-11-10 用户实报：
    /// 自己发的图片升级后打不开、还要点「重新获取」）：
    /// - `cache_dir` 会被系统/OEM「清缓存」或不定期清理，自己发出去的图不该跟着消失；
    /// - `downloads_dir` 是**接收**目录，用户可改、也会按保留期清理。
    ///
    /// 自己发的媒体是"用户明确给过的东西"，与收藏同一档：只计入占用、不参与自动清理。
    pub sent_dir: PathBuf,
    /// 自定义表情库原件与缩略图（app_data/stickers），不参与缓存清理。
    pub stickers_dir: PathBuf,
    /// SQLite 数据库文件路径（存储页展示占用用；含 -wal/-shm 伴生文件）。
    pub db_path: PathBuf,
    /// 应用级运行日志（内存 ring buffer + 落盘文件），供「运行日志」页读取与排查。
    pub logger: Logger,
    /// 上一轮运行的结构化报告（启动时算一次；`get_previous_exit` 只 clone）。
    pub previous_exit: crate::logging::PreviousRunReport,
    /// 上一轮在蓝牙模块崩溃 ⇒ **本次不自动拉起蓝牙**（fail-closed 熔断）。
    ///
    /// 值 = 给界面看的原因文本。唯一的清除点是 `set_channel_enabled("bluetooth", true)`
    /// 成功之后（用户显式开启）；自动路径永远不写它。
    pub ble_autostart_hold: Mutex<Option<String>>,
    /// 「群任务窗口该展开哪一条任务」的一次性暂存（`groupId → todoId`，桌面端用）。
    ///
    /// 为什么要**暂存 + 定向事件两条路**（用户 2026-09-24 #39：点聊天里的任务卡片，
    /// 窗口打开后要把那条任务展开）：建窗是异步的 —— 窗口**正在创建**时前端还没
    /// `listen`，只发事件的表现就是"第一次点没反应、第二次才有"。
    /// 所以每次 `open_group_todos_window` 都写这里（不带 todoId 时**清掉**，
    /// 否则下次从标题栏按钮打开会莫名展开上次那条），窗口挂载时取走一次；
    /// 只有"窗口本来就开着"（不会经历挂载）才走定向事件那条路。
    pub todo_focus_request: Mutex<std::collections::HashMap<String, TodoFocus>>,
    /// 「那扇群任务窗口现在显示的是哪个群」—— **当前值**，不是一次性请求。
    ///
    /// 群任务窗口的 label 是固定的 `tasks`（不再是每群一扇），所以"看哪个群"必须由这里给：
    /// 预热时它是 `None`（窗口已经建好、还没有内容），第一次真正打开写入某个群 ⇒ 窗口
    /// 要么在挂载时自己取到（新建/预热后首用），要么被定向事件叫醒后再取（已开着）。
    pub task_window_group: Mutex<Option<String>>,
    /// 独立「图片预览」窗口当前该显示哪一份相册（用户 2026-09-24 #40）。
    ///
    /// 这是**当前值**而不是一次性请求：每次投递都整体覆盖，所以窗口不管是挂载后自己来取、
    /// 还是被事件叫醒后来取，拿到的都是"用户最后一次点的那组图"。也正因如此 `get` 不清它 ——
    /// 清了反而会在"事件先于监听器到达"那个窗口期把内容丢掉（批次 w 记过的同一个竞态）。
    pub preview_gallery: Mutex<Option<PreviewGallery>>,
    /// 节点身份（X25519 + Ed25519）
    pub identity: Identity,
    /// Gossip 去重 + 扇出引擎
    pub gossip: Mutex<GossipEngine>,
    /// Mesh 层的 Peer 生命周期管理（Phase 2 建、6b-3 接线）。
    ///
    /// 与 `links` 的关系：`links` 是**传输层**的连接表（每条 TCP 连接一个 `Link`），
    /// 这里是 **mesh 层**的 Peer/Connection 模型。两者由 `register_connection` /
    /// `unregister_connection` 保持同步 —— 6b-3 之后，「任一 Connection 健康 ⇒ Online」
    /// 的语义才有真实的连接数据支撑。
    pub peer_manager: Mutex<PeerManager>,
    /// Mesh 转发路由：全局去重 + TTL + 转发决策（Phase 5）。
    ///
    /// 与 `gossip` 的关系：本字段是 **Mesh 层**去重（§16 要求必须在 Mesh 层统一做），
    /// `gossip` 是业务信封层去重。两者参数一致、键同为 message_id，构成两道防线；
    /// 待 Mesh 路径稳定后收敛为一道。
    pub mesh_router: Mutex<MeshRouter>,
    /// 大文件切片中继管理器
    pub relay: Mutex<RelayManager>,
    /// 群密钥缓存：group_id -> 对称密钥
    pub group_keys: Mutex<HashMap<String, [u8; 32]>>,

    /// 在线节点表：device_id -> Peer
    pub peers: Mutex<HashMap<String, Peer>>,
    /// 已建立的 TCP 连接：device_id -> 该节点的**各条**连接。
    ///
    /// Phase 6 起一个 device_id 可以有多条连接（LAN + Tailscale + BLE），每条连接的
    /// 端点与两个发送通道放在一起，避免「端点 / bulk / priority」三处平行结构
    /// 需要手工同步下标 —— 那是 Phase 6 最容易出错的地方。
    pub links: tokio::sync::Mutex<HashMap<String, Vec<Link>>>,
    /// 待处理好友申请：from_id -> request
    pub pending_requests: Mutex<HashMap<String, PendingRequest>>,
    /// 替别人转发 Gossip 的**全局**令牌桶（2026-10-29 审计 SEC-05）：
    /// 中继授权默认仍是 `All`（不动跨跳可达性），但转发速率必须有上限 —— 否则任何对端
    /// 都能把本机当无上限转发器（带宽/CPU 放大）。存的是 `(窗口起始秒, 本窗口已转发数)`，
    /// **一个全局桶**而不是每源一张表：不需要淘汰，也不会被"造很多 sender_id"撑爆。
    pub relay_forward_rate: Mutex<(i64, u32)>,
    /// 网络运行时（None 表示未启动）
    pub network: Mutex<Option<NetworkHandle>>,
    /// 仅中继运行时的控制面任务（见 `network::start_relay_only`）；`network` 仍为 None
    /// 时它负责中继/心跳/Presence/Routed，`LanTransport::running` 不被它点亮。
    pub relay_only: Mutex<Option<RelayOnlyHandle>>,
    /// 待发已读回执：peer_id -> last_read_ts。链路不可用时暂存，
    /// 由建链 / Hello / 心跳（与 outbox 补发同一批触发点）冲刷，只保留最大值。
    pub pending_reads: Mutex<HashMap<String, i64>>,
    /// 待发群密钥：peer_id -> 待补发的 group_id 集合。
    /// `redistribute_group_keys` 在 TCP link 尚未建立（announce 先于 ensure_link）
    /// 时发送会失败，此前被静默丢弃导致成员永久拿不到群密钥。
    /// 此处只登记**发送失败/尚未成功送出**的项：建链 / Hello 会重新登记该 peer
    /// 全部共同群，心跳只冲刷本表并复送一次 `PeerVersion::unconfirmed_group_keys`，
    /// 不再调用 `requeue_group_keys_for_peer` 做全量重发（验收 §8.9 / 场景 24）。
    pub pending_group_keys: Mutex<HashMap<String, std::collections::HashSet<String>>>,
    /// **我发起过的内容补拉**：cid(sha256) -> 登记时刻（ms）。
    ///
    /// 为什么需要它（审计 §4.0br，用户 2026-11-02 报「有些群任务的图片会从别人的私聊再发我一份」）：
    /// 群任务图片缺失时前端按 cid 向某个对端要一份，而**服务端把这次应答当成一次普通的 1:1 文件发送**
    /// 回来（`ContentRequest` 帧不带会话/范围字段），接收端的单聊文件臂收到就无条件落一张私聊卡
    /// + 预览「[图片]」+ 未读 +1。这张表让接收端认出"这份是我自己要的"，从而**只落内容、不落卡**。
    ///
    /// 老化：一次拉取从请求到完成是秒级~分钟级 ⇒ 读侧顺手丢掉超过
    /// [`CONTENT_PULL_TTL_MS`] 的条目，别让它无界增长（形状照 `pending_reads`：`HashMap<String, i64>`）。
    pub content_pull_cids: Mutex<HashMap<String, i64>>,
    /// 由上面那张表在 **FileOffer** 那一臂认出来的传输号：cid -> 时刻 的同款形状。
    /// 必须在 Offer 那一臂登记：`FileDone` 帧只带 `transfer_id` + `attempt`（`protocol.rs:2021-2027`），
    /// 到落库那一步已经拿不到 cid 了。
    pub content_pull_transfers: Mutex<HashMap<String, i64>>,

    /// **已发出、还没被同意/拒绝的好友申请**：peer_id -> (首次登记时刻 ms, 上次补发时刻 ms)。
    ///
    /// 为什么必须登记（用户 2026-09-12 真机）：「好友已发送，等待对方确认」，但对方
    /// **什么都没收到** —— 好友申请是一条**没有回执**的定向帧，链路正好在那一刻抖动
    /// （BLE 镜像互拨把链路打断）时它就**静默丢了**，而发送方界面依然显示"已发送"。
    /// 现在：发出即登记；对端建链/Hello 补全时重发（`flush_pending_friend_request`）；
    /// 收到同意（`FriendAccept`）或拒绝（`FriendReject`）后清除。
    ///
    /// ⚠️ 为什么要带这两个时刻（用户 2026-10-14 真机：「群内加好友会弹出很多个」）：
    /// 补发每份都是**新 `message_id`** 的信封（那是"上一份可能丢了"的前提，不能复用旧 id），
    /// 而调用点挂在建链**和每轮心跳**上（心跳 5s 一轮）⇒ 没有间隔门的话，一条没人应答的申请
    /// 会每 5 秒向整个网洪泛一份、对端界面也会反复收到事件。
    /// 间隔门在纯函数 `friend_request_flush_decision`（`MIN_INTERVAL_MS = 30_000`，在 `handshake.rs` 里）：
    /// **准确口径 = 首一份补发不受这道下限管**（那条记录的上次补发时刻还是 0，判据直接放行），
    /// **之后的补发才受 30 s 下限**。2026-10-31 双实例实测与此一致：原始申请到达后 5 s 就有第一份
    /// 补发，再一份落在 30 s 之后（接收侧两次都打了「重复的好友申请（已忽略通知）」）。
    /// 与 `pending_out_accepts` 的区别是**不设次数上限也不设放弃窗口** —— 申请等的是"对方做人"，
    /// 上限等于偷偷废掉「离线时自动暂存、上线后补发」那条承诺。
    pub pending_out_requests: Mutex<std::collections::HashMap<String, (i64, i64)>>,

    /// **待补发的好友同意回执**：peer_id -> (首次登记时刻 ms, 已补发次数, 上次补发时刻 ms)。
    ///
    /// 与 `pending_out_requests` 对称、但**必须分开**：申请是"等对方动作"（收到同意/拒绝才清），
    /// 而同意回执**没有回执**（发送方无从得知对方是否收到），只能"窗口内补发若干次"。
    ///
    /// 为什么必须有（用户 2026-09-13 真机）：Android 点了「接受」，Android 侧好友列表已出现，
    /// 但 **Mac 端状态一直没同步** —— 因为 `accept_friend_request` 只发一次
    /// （直连 `try_send` 或广播兜底），而 BLE 链路正好在那一刻抖动/还没建好时，
    /// 这一帧**静默丢失**且永不重发 ⇒ 单边好友关系（我这儿有他、他那儿没我）。
    pub pending_out_accepts: Mutex<std::collections::HashMap<String, (i64, u32, i64)>>,

    /// **待送达的撤回帧**：peer_id -> (原申请的 `request_id`/首次登记时刻, 已补发次数, 上次补发时刻)。
    ///
    /// 撤回是"我已经单方面完成了这件事"，但要让对方**不再弹申请**，就必须把帧送到。
    /// 与 `pending_out_accepts` 同一套窗口机制：只在有链路时按间隔补发，窗口外或对端
    /// 明确不支持这个帧时停止，并持久化为"已撤回（未确认）"。
    pub pending_out_withdrawals: Mutex<std::collections::HashMap<String, (i64, u32, i64)>>,

    /// 会话的「当前链路」快照：conv_id -> LinkState（最近一条消息的链路 + 跳数）。
    /// 收发单聊消息时更新，前端聊天窗口据此显示连接图标（LAN / 桥接 / 蓝牙）。
    pub conv_link: Mutex<HashMap<String, LinkState>>,

    /// 共享目录（本机）
    pub share_dir: Mutex<Option<String>>,
    /// 当前昵称缓存
    pub nickname: Mutex<String>,
    /// 当前头像缓存（base64 data URI）
    pub avatar: Mutex<Option<String>>,

    /// 等待对方接受的文件传输：transfer_id -> 接受信号
    pub pending_file_accept: Mutex<HashMap<String, tokio::sync::oneshot::Sender<Result<(), u64>>>>,
    /// 活文件发送快照：transfer_id -> (稳定副本路径, 建立时刻 ms)。
    ///
    /// 为什么需要（2026-11-19 真机）：用户让对方发日志，而那份 `gosslan.log` 正在被应用持续
    /// 写入 ⇒ 每次重试 `meta.len()` 都不同（39 秒内 56 次、size 从 76KB 涨到 127KB），接收端
    /// 按"声明 size / 已收字节"判分片超限 ⇒ 回否定确认 ⇒ 无限重试。这里在第一次发送时把
    /// "仍在写入的文件"复制成一份稳定副本，同一 transfer 的所有重试都读它 ⇒ size 恒定。
    /// 键是 transfer_id（重试之间稳定），进程重启即失效（下次重新快照，不会有悬空引用）。
    pub send_snapshots: Mutex<HashMap<String, SendSnapshot>>,
    /// 内容服务（`ContentRequest` 触发的回发）的**每对端有界串行队列**。
    ///
    /// 为什么必须在接收循环之外：那份服务的应答（`FileAccept`/`FileReject`）要由**同一条连接的
    /// reader_loop** 读回来，而在循环里 await 整条握手 = 每次必走满 15 秒（2026-10-13 真机第 7 条：
    /// 手机端被 14 条内容重试串行服务 ≈ 210 秒，期间同链路群聊/单聊/心跳全部读不到）。
    /// 为什么是"每对端串行"而不是 `tokio::spawn`：`pending_file_accept` 只按 `transfer_id`
    /// **单键**登记，同链路多路并发传文件会互相挤掉登记（这张表历史上就因同形问题修过一次）。
    pub file_service: std::sync::Arc<crate::network::transport::FileService>,
    /// 等待接收方完成确认的直连文件传输：transfer_id -> 完成信号。
    /// 发送方在 FileDone 之后等待 FileCompleteAck，只有 success=true 才推进 delivered。
    pub pending_file_complete: Mutex<HashMap<String, tokio::sync::oneshot::Sender<bool>>>,
    /// 中继接收的文件会话状态：transfer_id -> 密钥 + 预期 SHA-256 + 增量哈希。
    /// RelayFileOffer 中以我方公钥 E2EE 封装，解封后仅存内存；
    /// 中继节点不持有密钥、不参与解密与校验，只透传密文切片。
    pub relay_file_keys: Mutex<HashMap<String, RelayFileReceive>>,
    /// 群文件会话密钥：transfer_id -> {file_key, 登记时刻}（仅内存，不落库、不进日志）。
    /// 发送侧：send_group_file 生成后暂存，供后续 GroupFileChunk 加密使用；
    /// 接收侧：GroupFileOffer 解封后保存，供后续解密使用。
    /// 同一 transfer 全体成员使用同一个 file_key（经群密钥封装分发）。
    /// `at_ms` 供 TTL 清扫：只发 Offer 不发分片、或死单的密钥不落库，留着会无界增长（P3-06）。
    pub group_file_keys: Mutex<HashMap<String, GroupFileKey>>,
    /// 群文件接收侧当前轮次：transfer_id -> attempt（P1-03 真续传的轮次隔离）。
    /// 旧端不带 attempt ⇒ 查不到也按"当前轮次"处理（与旧行为一致）。
    pub group_file_rounds: Mutex<HashMap<String, u64>>,
    /// 发送侧等待的续传回执：`file_peer_key(transfer, recipient)` -> oneshot<received>。
    /// 群文件是扇出的，各成员的断点各不相同 ⇒ 必须按 (transfer, recipient) 分键。
    pub group_file_resume_waiters: Mutex<HashMap<String, tokio::sync::oneshot::Sender<u64>>>,
    /// 群文件发送轮次号（按 (transfer, recipient) 写进 Offer/Chunk/Done）。
    ///
    /// **种子取启动时刻的纳秒**，之后原子递增：① 同一进程内两个成员/两次重试不撞号；
    /// ② **跨进程重启也单调** —— 接收端把轮次存在内存里，若发送端重启后从 0 重数，
    /// 接收端会把它判成"落后轮次"直接丢掉（发送端重启后永远续不上）。
    /// 比较只在接收端做（`prev < cur ⇒ 忽略`），所以这里只需要"后启动的种子更大"。
    pub group_file_round_seq: std::sync::atomic::AtomicU64,
    /// 群文件离线投递进行中标记：同一 peer 同时最多一个投递任务
    /// （顺序发送其 pending 群文件）；不同 peer 之间并行。
    pub group_file_sending: Mutex<std::collections::HashSet<String>>,
    /// 是否还没做过"开机第一拍"的群文件 `sending` 回收（见 `sweep_stale_group_sending`）。
    ///
    /// 进程刚起时任何 `sending` 行都是**上一次进程的孤儿**（投递任务不可能活过进程）。
    /// 第一拍用不设下界的回收把它们立刻改回 `pending`，对端一上线就能续传，
    /// 不必等 10 分钟的 stale 阈值（否则"发送方重启后续传"要用户盯着转圈十分钟）。
    pub group_file_boot_sweep_pending: std::sync::atomic::AtomicBool,
    /// 群文件"在途投递"集合（键 = `file_peer_key(transfer_id, recipient)`，RAII 守卫）。
    /// 与 `group_file_sending`（按 peer 串行补发）不同：这一份按**单个成员**去重，
    /// 覆盖 fan-out 与离线补发两条入口，且包含还在并发闸后**排队**的任务。
    pub group_file_dispatching: Arc<Mutex<std::collections::HashSet<String>>>,
    /// 群文件「进度条分母」快照：transfer_id -> **发送时在线的** recipient 集合。
    ///
    /// 用户口径（2026-09-12 反馈）：进度条只按**当前在线成员**算 —— 所有在线成员都收到
    /// 即 100%；**离线成员不计入分母**，他上线后的补发也**不回退**进度条。
    /// 因此分母必须在**发送那一刻冻结**：若用「此刻在线」动态算，后上线的成员会把分母
    /// 变大、进度条倒退（正是用户明确不要的「补发算进进度条」）。
    /// 不落库：它只是展示口径，进程重启后丢失不影响投递正确性（此后进度条按
    /// 「已完成 / 全体」的兜底口径显示）。
    pub group_file_online_targets: Mutex<HashMap<String, std::collections::HashSet<String>>>,
    /// 一对一文件离线投递进行中标记：同一 peer 同时最多一个投递任务。
    pub file_sending: Mutex<std::collections::HashSet<String>>,
    /// **1:1 文件发送的在途闸门**（键 = `file::file_peer_key(transfer_id, recipient)`，RAII 守卫
    /// [`FileSendGate`]）。与上面那道按 peer 的闸**不是一件事**：那根管"同一收件人同时只跑一个投递循环"，
    /// 这一根管"同一单同一收件人同时只有一个发送任务"，后者才是取消槽位登记的归属单位。
    /// 覆盖两个入口：outbox 补发（`commands::flush_pending_files`）与 ContentRequest 回发
    /// （`transport::handle_share` 的服务任务，含它借道中继那一支）。
    pub file_send_inflight: Arc<Mutex<std::collections::HashSet<String>>>,
    /// 文件发送取消信号注册表：`file_peer_key(transfer_id, recipient)` → `(oneshot Sender, 登记序号)`。
    /// 登记序号只给守卫的所有权校验用（见 `network::file::CancelSlotGuard`），不参与任何判定。
    /// 用户点"取消发送"时我们 send(())，三条投递路径（单聊直发 / 中继直发 / 群投递）
    /// 在哈希、排队、Offer 等待、分片循环、ACK 等待每一段都盯这一格。
    /// 取消**不是**"让这次尝试立刻返回然后交给 outbox 判死"：投递任务带着
    /// `SendFileError::cancelled` 退出，调用方按 `RetryVerdict::Cancelled` 落 `cancelled`
    /// 终态（INV-P26：取消不许记成 failed），同时 `cancel_file_transfer` 已经先把
    /// `cancel_terminal` 墓碑写好 ⇒ 任何晚到的 attempt 都改不回 active。
    /// 登记与回收只此一个家：`network::file::install_cancel_slot`。
    pub file_send_cancels: Mutex<HashMap<String, (tokio::sync::oneshot::Sender<()>, u64)>>,
    /// 群文件接收端 `.part` 状态：transfer_id -> 接收状态。
    /// 与一对一 `file_receivers` 生命周期独立；复用 FileReceiver 结构
    /// （file_key/next_seq/hasher 语义相同），不写 file_transfers 表。
    /// 缓存自动清理器**是否已经起过**（10-22 审计 R-07）。
    ///
    /// 那条 loop 挂在 `network::start()` 末尾、且不进 `tasks`（所以 `stop()` 也收不掉它），
    /// 而 `start()` 有多个生产入口：前端 `start_network`、`set_channel_enabled("lan", true)`、
    /// 启动时的自动重试。没有这根闩，用户每拨一次 LAN 开关就**多一个永久清理器**，
    /// 它们都排在同一条唯一 SQLite 连接上做 VACUUM ⇒「反复开关通道之后 App 周期性冻一下」。
    /// 最近一次「慢持锁」摘要原文（由唯一读者 `spawn_db_hold_reporter` 写入，供诊断面板读）。
    /// 面板读的是这份**留档**，不是 `take_summary()` —— 第二个读者会把计数吞掉。
    pub db_hold_note: Mutex<Option<String>>,
    pub cache_clean_started: AtomicBool,
    /// 主窗口前端心跳（Unix 毫秒；0 = 还没发过）。
    pub ui_heartbeat_ms: std::sync::atomic::AtomicI64,
    /// 主窗口被关窗回收后重建的代数（每次重建 +1），看门狗据此为新 WebView
    /// 重新等待首拍并在长期无心跳时报警，不会因为进程启动期的一次性检查已消费而失明。
    pub ui_main_generation: std::sync::atomic::AtomicU64,
    /// 前端**最后一次已知**在途的 IPC 操作名（看门狗写卡死现场用）。
    /// 心跳带 `None` 时不清空：那一刻没有命令在飞，不代表我们不想知道上一步是什么。
    pub ui_current_op: Mutex<Option<String>>,
    /// 上面那条操作名被记下的时刻（Unix 毫秒；0 = 从没记过）。
    /// 卡死现场里靠它把"最后一步是 X"说成"最后一步是 X、距今 N 秒"。
    pub ui_current_op_at: std::sync::atomic::AtomicI64,
    /// 主窗口当前是否前台可见（心跳里带上来；隐藏时前端暂停心跳）。
    pub ui_heartbeat_active: AtomicBool,
    /// 心跳时前端的在途 IPC 数与最老一条的年龄（Windows 假死现场用，只记读数）。
    pub ui_inflight: std::sync::atomic::AtomicU32,
    pub ui_inflight_oldest_ms: std::sync::atomic::AtomicI64,
    /// `code=IPC_BACKLOG` 的上次落日志时刻（30s 节流，避免每秒刷屏）。
    pub ui_backlog_note_at: std::sync::atomic::AtomicI64,
    /// tokio worker 心跳的漂移（ms）：1s 一拍的任务实际晚了多久。
    ///
    /// 与主线程探针、渲染层心跳是**三条独立证据**：主线程正常、worker 全被同步活钉住时，
    /// 界面同样"点了没反应"，而 CPU 可能很低（阻塞不是自旋）。看门狗每拍把它写进 HANG 行。
    pub worker_lag_ms: std::sync::atomic::AtomicI64,
    /// 主窗口最近一次 focus / resize 事件时刻（Windows 渲染层取证用，只写原子量）。
    pub ui_last_focus_ms: std::sync::atomic::AtomicI64,
    pub ui_last_focus_focused: AtomicBool,
    pub ui_last_resize_ms: std::sync::atomic::AtomicI64,
    /// 最近一次自愈动作的结果，供前端横幅一次性取走（取走即清空，见 `ui_recovery_take`）。
    pub ui_recovery_notice: Mutex<Option<UiRecoveryNotice>>,
    /// 群文件接收表。用 `NamedLock` 而不是裸 `Mutex`（2026-11-04）：这两张表会在**持锁写盘**，
    /// 是除 `db` 外最可能长持有的锁；具名之后 HANG 现场能写出 `locks=`（谁握着、谁在等多久）。
    /// STB-03 收尾（2026-11-22）：群文件表同样分片——1:1 的模板已验证
    /// （`ReceiverStore` trait 让 `make_receiver` 双吃两种表的历史使命完成，
    /// 两张表现在同型），群路径的 12 处单键位点与 4 处全表位点同款改造。
    pub group_file_receivers: crate::network::file::ReceiverTable,
    /// 正在接收的文件：transfer_id -> FileReceiver
    /// STB-03（2026-11-22）：单聊接收表按 transfer_id 分片 —— write_chunk 的临界区
    /// 不再让 8 路并发收文件串行（见 `ReceiverTable` 的文档）。
    pub file_receivers: crate::network::file::ReceiverTable,
    /// 入站登记的**唯一闸门**（审计 SEC-05 的 check-then-act 修正）。
    ///
    /// 配额判定（数活跃接收器 / 累加字节）与"把新接收器插进表里"必须落在同一个临界区：
    /// 否则两条链路同时 Offer 时会读到同一份旧占用，双双通过（配额形同虚设）。
    /// 只圈"判 + 插"这一小段 —— 建 `.part` 与续传前缀哈希是慢活，且不改变占用，
    /// 它们跑在闸门之外（续传在插入前再判一次，见 `admit_inbound`）。
    pub inbound_gate: Mutex<()>,
    /// **文件发送的"真的写出去了"进展**：transfer_id -> `FileWireProgress`。
    ///
    /// 本地写出与接收端确认分开记录（见 `FileWireProgress` 字段说明）：
    ///   ① 新能力对端：BLE 有界窗口、`wait_complete_ack` 与进度都以 `confirmed_*`（接收端
    ///      确认）为准；老对端才回退到 `at_ms`/`chunks`（本地写出）的兼容判据；
    ///   ② `at_ms`/`chunks` 仍按**写出**而不是"入队"记账（v4.22.37）：本地写出最多领先
    ///      一整条队列，旧口径下 262MB 还在队列里界面就显示 100%；
    ///   ③ `attempt` 与 writer 的陈旧帧过滤配合：旧 attempt/已结束流的 chunk/Done 不得上线。
    pub file_wire_progress: Mutex<HashMap<String, FileWireProgress>>,
    /// 等待共享目录树响应：request_id ->（条目, 是否被上限截断）的应答通道。
    pub pending_share_tree: PendingShareTree,
    /// 归档计划（plan_id → 绑定双方/根/快照/TTL）与待应答请求。
    pub share_archive_plans:
        Mutex<std::collections::HashMap<String, crate::network::file::OwnerArchivePlan>>,
    pub pending_share_archive_plans: Mutex<
        std::collections::HashMap<
            String,
            tokio::sync::oneshot::Sender<crate::protocol::ShareArchivePlan>,
        >,
    >,
    /// 全局打包并发上限（每对端文件服务队列之外的第二道闸）。
    pub share_archive_build_permits: Arc<tokio::sync::Semaphore>,
    /// 已构建但仍在发送队列/传输中的临时归档；释放空间清理必须跳过这些文件。
    pub active_share_archives: Mutex<std::collections::HashSet<std::path::PathBuf>>,
    /// 等待群历史应答：request_id -> (问的是哪个群, 应答通道)。
    /// `network/group_history.rs` 的请求方登记，`transport/handle_group.rs` 的应答臂投递。
    ///
    /// 为什么键是随机 `request_id` 而不是 `(peer, group)`：同一个群可以同时问好几个人
    /// （选源那一趟要扇出去），而键里带 peer 就会让**别的**对端拿一个自报的 group 字段
    /// 把别人正在等的应答顶掉。随机 id 只有真发过这个请求的任务知道 ⇒ 未注册的应答直接丢弃。
    /// 为什么把 group 一起存：应答里的 `group_id` 是对端自报的，要有一个本机-side 的期望值
    /// 才能判"答的是不是我问的那个群"（拿 A 群的历史冒充 B 群，落库就会写进错的会话）。
    pub pending_group_history: Mutex<
        HashMap<
            String,
            (
                String,
                tokio::sync::oneshot::Sender<crate::protocol::GroupHistoryReplyBody>,
            ),
        >,
    >,
    /// **正在跑群历史同步的那几个群**（在飞闸，见 `network::group_history::spawn_sync`）。
    /// 入群钩子、群消息顺手建群那一路、以及每 60 秒的清扫任务都会喊同一声；
    /// 没有这一格，同一个群会同时排两三趟、各要一遍同样的历史（结果一样，开销翻倍）。
    pub group_history_active: Mutex<std::collections::HashSet<String>>,
    /// 群历史同步的**协作式取消标志**（2026-10-25 用户：任务中心的同步也要能停）。
    ///
    /// 只由 `request_cancel` 在"该群确实在飞"时写入；同步体在**每页之间**检查并消费，
    /// 跑完/失败/被取消时由在飞守卫一并清掉（否则下一次同步会继承一个陈旧标志、刚起跑就停）。
    /// 不做成强行 abort：当前那一页的应答最多等 20s，而落库本来就在阻塞池里 ——
    /// 从中间砍掉会留下"请求还在路上、应答没人等"的半截现场。
    pub group_history_cancels: Mutex<std::collections::HashSet<String>>,

    /// **SEC-07**：announce 触发拨号的每源 IP 预算格子（`discovery.rs` 纯函数 `announce_dial_budget_allowed`）。
    pub announce_dial_budgets: crate::network::discovery::AnnounceDialBudgets,
    /// 节点表是否需要向前端推送（节流合并用，见 `spawn_peer_emitter`）
    pub peers_dirty: AtomicBool,
    /// **网络世代号**（D8-4）：每次 `start()`/`stop()` 自增。
    ///
    /// 为什么需要：`handle_incoming` 是 accept 时就 spawn 的长任务，它要**握手完成后**
    /// 才登记链路。若期间用户切换了网卡/重开通道（stop→start），这个"上个世代"的任务
    /// 仍会把链路登记进**新世代**的 `links`/`peer_manager` —— 一条没人认识、也不会被
    /// 新世代 shutdown 覆盖的连接（旧 socket 早已断，但状态是真的）。
    /// 世代号让"登记前先确认自己还属于当前世代"成为一行判断。
    pub network_generation: AtomicU64,
    /// 节点表变更通知（节流合并的唤醒信号）
    pub peers_notify: Arc<Notify>,
    /// 各对端在 Hello 里声明的内容能力位图（device_id -> bits）。**不参与签名**，
    /// 仅用于"能不能对它发 ContentRequest"；旧端不声明 ⇒ 默认 0 ⇒ 不发新帧（向后兼容）。
    pub peer_content_features: Mutex<HashMap<String, u32>>,
    /// 各对端在 Hello 里声明的版本（device_id -> 声明）。**不参与签名**，当前只被诊断面板
    /// 与"忽略未知帧"的降级日志读（INV-P24：对端版本更高必须可解释）。
    pub peer_versions: Mutex<HashMap<String, PeerVersion>>,
    /// 按需探测触发：值递增 → 发现任务立即群发一次 `who_has`（好友搜索用）
    pub probe: Mutex<Option<watch::Sender<u64>>>,

    /// Discovery 诊断状态（隐藏开发者面板用，只读展示不改变网络行为）
    pub diag: Mutex<DiscoveryDiag>,
    /// Hello 握手防重放：近期已接受的 nonce（有界 FIFO，超出丢弃最旧）。
    /// 与本地时钟无关，因此不受设备间时间偏差影响。
    pub seen_hello_nonces: Mutex<VecDeque<String>>,
    /// 已就「身份密钥冲突」告警过的 device_id（本进程内去重）。
    /// announce 每 5s 一次、冲突会持续存在，不去重会把聊天记录刷爆。
    pub key_conflict_warned: Mutex<std::collections::HashSet<String>>,
    /// 「好友重装后身份密钥变更」的**待确认轮换**：device_id -> 对端新身份（候选）。
    ///
    /// 只在新 ed25519 对 Hello **自验签通过**、但与 friends 表绑定值不一致时登记 ——
    /// 即「持新私钥的同一 device_id」，且对方是好友。未签名的 UDP announce 不进这里
    /// （任何人可伪造，不能作为一键换钥依据）。用户在聊天界面确认是本人后，
    /// 经 `sync_friend_keys` 命令覆盖 friends 表；删除好友时一并清掉。仅内存，重启清空。
    pub pending_key_rotations: Mutex<HashMap<String, PendingKeyRotation>>,
}

/// 一次待确认的好友密钥轮换候选（见 `AppState::pending_key_rotations`）。
#[derive(Clone)]
pub struct PendingKeyRotation {
    /// 对端自报的新加密公钥（base64）。
    pub x25519_pubkey: String,
    /// 对端自报、且已通过本次 Hello 自签名验证的新身份公钥（base64）。
    pub ed25519_pubkey: String,
    /// 首次观察到的时刻（ms）。
    pub ts: i64,
}

/// 启动期**数据完整性**错误：这一族绝不允许降级成"新建一份"。
///
/// 2026-10-20 P0（Windows 崩溃后变成默认新用户、好友丢失）的代码根因就在旧路径：
/// `get_setting` 把读库错误折成 `None`，身份加载把 `None` 当"首次安装"，于是
/// **一次 SQLITE_BUSY / I/O 错误就生成新密钥并写回旧库**。现在所有身份与设备标识
/// 的读取都走 `get_setting_checked`，任何失败都返回这里的错误并中止启动；
/// 原数据库一个字节都不改，由用户在提示里选择恢复/导出诊断。
#[derive(Debug, thiserror::Error)]
pub enum StartupError {
    /// J1-4b：启动期从备份恢复主库时，文件挪动失败（现库挪不开 / pending 顶不上）。
    #[error("从备份恢复主库失败：{context}")]
    BackupRestore { context: String },
    #[error("身份密钥读取失败（读库错误）：{source}")]
    IdentityRead { source: rusqlite::Error },
    #[error("身份密钥不完整：{detail}")]
    IdentityIncomplete { detail: String },
    #[error("身份密钥损坏/截断，无法解析")]
    IdentityCorrupt,
    #[error("身份密钥写入失败：{source}")]
    IdentityPersist { source: rusqlite::Error },
    #[error("设备标识读取失败（读库错误）：{source}")]
    DeviceIdRead { source: rusqlite::Error },
    #[error("已有安装的数据库里缺少设备标识")]
    DeviceIdMissing,
    #[error("设备标识写入失败：{source}")]
    DeviceIdPersist { source: rusqlite::Error },
    #[error("设置 {key} 读取失败（读库错误）：{source}")]
    SettingRead {
        key: &'static str,
        source: rusqlite::Error,
    },
    #[error("启动数据探测失败（读库错误）：{source}")]
    BusinessDataProbe { source: rusqlite::Error },
    #[error("主库为空但发现可恢复的迁移备份：{}", .backup.display())]
    RecoverableBackup { backup: PathBuf },
}

impl StartupError {
    /// 日志与原生弹窗共用的错误码（支持人员按码检索）。
    pub fn code(&self) -> &'static str {
        match self {
            StartupError::IdentityRead { .. } => "IDENTITY_READ_FAILED",
            StartupError::BackupRestore { .. } => "BACKUP_RESTORE_FAILED",
            StartupError::IdentityIncomplete { .. } => "IDENTITY_INCOMPLETE",
            StartupError::IdentityCorrupt => "IDENTITY_CORRUPT",
            StartupError::IdentityPersist { .. } => "IDENTITY_PERSIST_FAILED",
            StartupError::DeviceIdRead { .. } => "DEVICE_ID_READ_FAILED",
            StartupError::DeviceIdMissing => "DEVICE_ID_MISSING",
            StartupError::DeviceIdPersist { .. } => "DEVICE_ID_PERSIST_FAILED",
            StartupError::SettingRead { .. } => "SETTING_READ_FAILED",
            StartupError::BusinessDataProbe { .. } => "DB_DATA_PROBE_FAILED",
            StartupError::RecoverableBackup { .. } => "DB_RECOVERABLE_BACKUP_FOUND",
        }
    }

    /// 给人看的完整说明。核心承诺写在每一句里：**没有生成新身份、没有覆盖旧数据**。
    pub fn user_message(&self, app_data: &Path) -> String {
        let code = self.code();
        let body = match self {
            StartupError::BackupRestore { context } => format!(
                "从备份恢复主库时文件挪动失败：{context}\n\
                 数据目录里留有 `.pre-restore-*.bak`（恢复前的原库）与 `.restore-pending`（恢复用库），\
                 可人工交换后重试；或删除 `.restore-pending` 放弃本次恢复。"
            ),
            StartupError::IdentityRead { .. }
            | StartupError::DeviceIdRead { .. }
            | StartupError::SettingRead { .. }
            | StartupError::BusinessDataProbe { .. } => format!(
                "读取本地数据库时发生错误，Gosslan 已停止启动。\n\
                 为了避免把一次临时读库失败误判成『首次安装』，本次**没有生成新身份、也没有覆盖旧数据**。\n\
                 常见原因是另一个 Gosslan 进程仍持有数据库、磁盘/权限异常。\n\
                 请关闭其它 Gosslan 实例后重试；若仍失败，请保留数据目录并导出诊断信息。\n\n技术信息：{self}"
            ),
            StartupError::IdentityIncomplete { .. } => format!(
                "数据库里已有安装数据，但身份密钥不完整（{self}）。\n\
                 Gosslan 已停止启动：**没有生成新身份，也没有覆盖任何旧密钥**。\n\
                 这通常意味着数据库被部分损坏或被外部工具改写过。\n\
                 请保留数据目录，优先从同目录的迁移备份恢复，再导出诊断信息。"
            ),
            StartupError::IdentityCorrupt => {
                "数据库里的身份密钥无法解析（损坏/截断）。\n\
                 Gosslan 已停止启动：**没有覆盖旧密钥**。\n\
                 覆盖它会让好友绑定与历史加密消息永久失配。\n\
                 请保留数据目录，优先从迁移备份恢复，再导出诊断信息。"
                    .to_string()
            }
            StartupError::IdentityPersist { .. } => format!(
                "新身份密钥写不进数据库（{self}）。\n\
                 Gosslan 已停止启动：**不会在内存里临时使用一套无法持久化的新身份**。\n\
                 请检查磁盘空间/权限，保留数据目录后重试。"
            ),
            StartupError::DeviceIdMissing => {
                "数据库里已有安装数据，但缺少设备标识。\n\
                 Gosslan 已停止启动：**没有生成新设备标识**（换了它，好友会看到一个陌生人）。\n\
                 请保留数据目录，优先从迁移备份恢复，再导出诊断信息。"
                    .to_string()
            }
            StartupError::DeviceIdPersist { .. } => format!(
                "设备标识写不进数据库（{self}）。Gosslan 已停止启动，避免每次启动都换一个身份。\n\
                 请检查磁盘空间/权限，保留数据目录后重试。"
            ),
            StartupError::RecoverableBackup { backup } => format!(
                "主数据库看起来是空的，但同目录下有一份可恢复的迁移备份：\n{}\n\n\
                 为防止崩溃后误生成新身份，Gosslan 已停止启动。\n\
                 请先把整个数据目录复制保留，再由你决定是否用这份备份恢复；\n\
                 在恢复前不要删除备份，也不要用当前版本新建身份。",
                backup.display()
            ),
        };
        format!(
            "{body}\n\n错误码：{code}\n数据目录：{}\n日志目录：{}\n\
             本次启动没有删除或覆盖数据库、备份与日志。",
            app_data.display(),
            app_data.join("logs").display()
        )
    }
}

/// 「这台机器以前装过东西吗」—— 只看**真实业务行数**。
///
/// 库文件非空 ≠ 装过东西：首次启动若在"建表提交"与"写身份"之间被杀（或磁盘满），
/// 下一轮会看到"文件非空、一条业务数据也没有"。把它当已有安装 ⇒ `IdentityIncomplete`
/// 永久拒启，用户只能手工删库（等于换身份）。
fn looks_like_existing_install(
    messages_present: bool,
    friends_present: bool,
    conversations_present: bool,
    groups_present: bool,
) -> bool {
    messages_present || friends_present || conversations_present || groups_present
}

/// 「主库在本轮启动前不可用」= 文件不存在，或存在但 0 字节。
///
/// 只接受 **`db::init` 之前** 的 metadata 读数：init 会把文件建出来并写入 schema，
/// 之后再 stat 永远 > 0 —— 拿那个数当判据会让「可恢复备份」这道闸变成死代码。
fn main_db_unusable_before_init(pre_init_bytes: Option<u64>) -> bool {
    !matches!(pre_init_bytes, Some(n) if n > 0)
}

#[cfg(test)]
mod install_probe_tests {
    use super::{looks_like_existing_install, main_db_unusable_before_init};

    /// 只有 schema、没有任何业务行 ⇒ **首次安装**（可以生成新身份）。
    #[test]
    fn schema_only_database_is_still_a_fresh_install() {
        assert!(!looks_like_existing_install(false, false, false, false));
        assert!(
            looks_like_existing_install(true, false, false, false),
            "有一条消息就是老库"
        );
        assert!(
            looks_like_existing_install(false, true, false, false),
            "有好友就是老库"
        );
    }

    /// 判据里**不许**再把"库文件非空"算进去：那条正是"崩溃后永久拒启"的来源。
    ///
    /// 注意别在断言里写出被判的字面量（否则护栏会匹配到自己）—— 用 `concat!` 拆开。
    #[test]
    fn install_probe_does_not_use_file_size() {
        let src = include_str!("state.rs");
        assert!(
            src.contains("looks_like_existing_install(messages_present, friends_present, conversations_present, groups_present)"),
            "existing_install 必须只看四表是否存在业务行（签名变了就同步这条护栏）"
        );
        assert!(
            !src.contains(concat!("db_preexisting", " ||")),
            "又把「库文件非空」算回来了 ⇒ 建表后崩溃会让应用永久拒启"
        );
    }

    /// v5.14.12 线上回归：老库升级 + 四张业务表全 0 行 ⇒ `existing_install=false`，
    /// 但主库**在本轮启动前是好的** ⇒ 「可恢复备份」闸门不许触发。
    ///
    /// 触发后果不是功能降级而是**打不开应用**：`find_recovery_backup` 必然命中本轮
    /// 迁移刚生成的备份，且下一轮不再生成新备份、那份旧备份却仍在 ⇒ 每轮都拒启。
    #[test]
    fn recovery_gate_ignores_zero_business_rows_on_a_healthy_db() {
        assert!(
            !looks_like_existing_install(false, false, false, false),
            "四张业务表全空"
        );
        assert!(
            !main_db_unusable_before_init(Some(4096)),
            "init 前主库非空 ⇒ 合法安装形态，不得拒启"
        );
    }

    /// 反面：主库丢失 / 0 字节仍须拦（别为了修回归把闸门整体拆掉）。
    #[test]
    fn recovery_gate_still_fires_when_main_db_is_missing_or_empty() {
        assert!(main_db_unusable_before_init(None), "文件不存在");
        assert!(main_db_unusable_before_init(Some(0)), "0 字节");
    }

    /// 判据只许读 **init 之前** 的读数，且不许退回「业务表全空」。
    #[test]
    fn recovery_gate_reads_pre_init_bytes_and_not_business_row_count() {
        let src = include_str!("state.rs");
        assert!(
            src.contains("if main_db_unusable_before_init(pre_init_bytes)"),
            "闸门必须用 init 前的读数（改了这里就同步本护栏）"
        );
        assert!(
            !src.contains(concat!("if !existing", "_install {")),
            "旧条件（业务表全空 ⇒ 拒启）会永久锁死合法安装，v5.14.12 回归"
        );
    }
}

/// 加载持久化身份；**只在空库首次安装时**生成一次。
///
/// 返回 `(identity, generated)`：`generated=false` 表示来自已存密钥。
/// 任何"看起来像损坏/读失败"的形状都返回错误，绝不落新密钥。
fn load_or_create_identity(
    conn: &Connection,
    existing_install: bool,
) -> Result<(Identity, bool), StartupError> {
    let xs = db::get_setting_checked(conn, "x25519_secret")
        .map_err(|source| StartupError::IdentityRead { source })?;
    let es = db::get_setting_checked(conn, "ed25519_secret")
        .map_err(|source| StartupError::IdentityRead { source })?;
    match (xs, es) {
        (Some(xs), Some(es)) => Identity::from_secrets(&xs, &es)
            .map(|id| (id, false))
            .ok_or(StartupError::IdentityCorrupt),
        (None, None) if !existing_install => {
            let id = Identity::generate();
            persist_identity(conn, &id)?;
            Ok((id, true))
        }
        (None, None) => Err(StartupError::IdentityIncomplete {
            detail: "两条私钥都不存在（库中已有业务数据，拒绝按首次安装处理）".to_string(),
        }),
        (x, e) => Err(StartupError::IdentityIncomplete {
            detail: format!(
                "只有一条私钥存在（x25519={}, ed25519={}）——部分写入或损坏",
                x.is_some(),
                e.is_some()
            ),
        }),
    }
}

/// 两条私钥的写入必须在**同一事务**里：否则中途失败会留下"只有一条"的形状，
/// 下次启动会被判成损坏（比现在更糟的是用它去覆盖另一条）。
fn persist_identity(conn: &Connection, id: &Identity) -> Result<(), StartupError> {
    let tx = conn
        .unchecked_transaction()
        .map_err(|source| StartupError::IdentityPersist { source })?;
    db::set_setting(&tx, "x25519_secret", &id.x25519_secret_b64())
        .map_err(|source| StartupError::IdentityPersist { source })?;
    db::set_setting(&tx, "ed25519_secret", &id.ed25519_secret_b64())
        .map_err(|source| StartupError::IdentityPersist { source })?;
    tx.commit()
        .map_err(|source| StartupError::IdentityPersist { source })?;
    Ok(())
}

/// 把 `*.restore-pending` 换成主库：现库 → `.bak`，pending → 主库。
///
/// ## 为什么单独一个函数
/// 这段是**唯一会动主库**的代码，五个失败点各有一种坏结局，内联在 `init` 里既读不出
/// 顺序、也没法单独判。抽出来之后失败语义就一句话：**要么全换、要么一个字没动**。
///
/// ## 顺序为什么是"伴生文件 → 主库 → pending"
/// `-wal` / `-shm` 属于**旧库**。把旧 WAL 留在新库名字下，SQLite 打开新库时会按名去找
/// 同目录的 WAL —— 上一次非正常退出留下的帧就成了"恢复完库是坏的"的来源（2026-11-21
/// 用户报的那次恢复失败就是这个形状的近亲）。所以：
/// 1. 伴生文件先跟着走，挪不动就**放弃本次恢复**（主库这时一个字没动）；
/// 2. 主库挪成 `.bak`，失败则把伴生文件挪回去；
/// 3. pending 顶上，失败则把主库与伴生文件都挪回去（不能让用户停在没有主库的状态）。
fn swap_in_pending_restore(
    db_path: &std::path::Path,
    pending: &std::path::Path,
) -> Result<std::path::PathBuf, StartupError> {
    let bak = db_path.with_extension(format!("pre-restore-{}.bak", crate::db::now_ms()));
    let mut moved: Vec<(std::path::PathBuf, std::path::PathBuf)> = Vec::new();
    if db_path.exists() {
        for suffix in ["-wal", "-shm"] {
            let mut from = db_path.as_os_str().to_os_string();
            from.push(suffix);
            let from = std::path::PathBuf::from(from);
            if !from.exists() {
                continue;
            }
            let mut to = bak.as_os_str().to_os_string();
            to.push(suffix);
            let to = std::path::PathBuf::from(to);
            if let Err(e) = std::fs::rename(&from, &to) {
                for (f, t) in moved.iter().rev() {
                    let _ = std::fs::rename(t, f);
                }
                return Err(StartupError::BackupRestore {
                    context: format!(
                        "恢复备份：{} 挪不动（旧 WAL 会污染新库，本次放弃恢复）: {e}",
                        from.display()
                    ),
                });
            }
            moved.push((from, to));
        }
        if let Err(e) = std::fs::rename(db_path, &bak) {
            for (f, t) in moved.iter().rev() {
                let _ = std::fs::rename(t, f);
            }
            return Err(StartupError::BackupRestore {
                context: format!("恢复备份：挪开现库失败: {e}"),
            });
        }
    }
    if let Err(e) = std::fs::rename(pending, db_path) {
        // 回滚：先把主库挪回来，再让伴生文件归位（best effort，但要尽力而为 ——
        // 停在一个"没有主库"的状态比恢复失败严重得多）。
        let _ = std::fs::rename(&bak, db_path);
        for (f, t) in moved.iter().rev() {
            let _ = std::fs::rename(t, f);
        }
        return Err(StartupError::BackupRestore {
            context: format!("恢复备份：pending 顶上主库失败: {e}"),
        });
    }
    Ok(bak)
}

/// 启动段换库前的最后一道闸：`*.restore-pending` 必须是个**打得开、并且版本认得**的库。
///
/// 为什么需要（2026-11-21，与导入端同时改）：这段代码是**唯一会动主库**的地方，它此前
/// 只按「pending 存在」就换库 —— 存在性并不等于可信。7.1.61~7.1.63 的导入是"先落 pending
/// 再校验"，校验失败（完整性/版本）也会把文件留在盘上，于是用户重启就丢掉了现库。
/// 导入端已改成"验过再转正"，这里是给**已经踩到坑的安装**兜底：盘上那个坏文件不再生效。
///
/// 判据与导入端同一口径（integrity_check + user_version ≤ DB_VERSION），不重复造第二套。
fn restore_pending_is_trustworthy(p: &std::path::Path) -> Result<(), String> {
    let conn = rusqlite::Connection::open_with_flags(
        p,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("打不开: {e}"))?;
    let integrity: String = conn
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(|e| format!("完整性检查失败: {e}"))?;
    if integrity != "ok" {
        return Err(format!("完整性检查未通过: {integrity}"));
    }
    let uv: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| format!("读 schema 版本失败: {e}"))?;
    if uv as u32 > db::DB_VERSION {
        return Err(format!(
            "备份的 schema 版本（{uv}）比本机程序（{}）新",
            db::DB_VERSION
        ));
    }
    Ok(())
}

/// 设备标识的决议：**只认已持久化的值，没有才生成一次**（派生式身份为什么会撞，见 `device.rs` 头）。
///
/// 抽成独立函数是为了让「重启不换身份」这条性质有**自己名字**的用例（审计 TST-08）：
/// 它原先内联在 `AppState::init` 里，只能靠整条启动链间接覆盖。每个分支都是安全边界 ——
/// 读失败、以及「已有安装但库里没有」都**不许**重建标识。
fn resolve_device_id(
    conn: &Connection,
    existing_install: bool,
    logger: &Logger,
) -> Result<String, StartupError> {
    // 这条改动对**已装设备是惰性的**，这是刻意的：旧代码每次启动都把派生值写回 settings，
    // 所以已存的值就等于派生值 ⇒ 换优先级不会改变任何现存设备的 ID，也就不会打断任何已有
    // 好友绑定。代价是**今天已经撞上号的两台，这段代码救不了它们** —— 救它们需要
    // "检测到同 ID 不同密钥 ⇒ 提示换新 ID"那一条路，而它**还没实现**（ADR-0021 的切片 2；
    // 换 ID 的口径用户 2026-09-22 已拍板：好友重加、旧会话只读、聊天记录不迁移）。
    // 在那之前，已经撞上的两台只能靠下面那个 `dev-` 前缀迁移之外的手工路径（清应用数据）。
    // 设备标识与身份密钥同一道安全边界：**读失败/已有库缺失都不许重建**。
    // 换了设备 id，好友会看到一个陌生人（旧 id 的会话与密钥绑定全部对不上）。
    Ok(match db::get_setting_checked(conn, "device_id") {
        Ok(Some(stored)) => {
            // ⚠️ **历史值迁移**（2026-09-13 合并评审补）：那时的兜底路径多套了一层前缀，
            // 已装的安卓库里存的是 `dev-gosslan-…`。光改生成代码治不了已装设备 —— 它们的
            // id 还是"三端里恒最小、永远不主动拨号"的那个值，除非清一次应用数据（丢聊天与
            // 好友）。所以这里把废弃前缀**就地剥掉**再写回。
            match crate::device::strip_legacy_dev_prefix(&stored) {
                Some(migrated) => {
                    if let Err(e) = db::set_setting(conn, "device_id", migrated) {
                        // 写失败不会导致身份变化：下次启动仍会重试同一段迁移。
                        logger.warn(
                            "identity",
                            format!("code=DEVICE_ID_MIGRATION_WRITE_FAILED err={e} —— 本次仍使用迁移后的 id"),
                        );
                    }
                    migrated.to_string()
                }
                None => stored,
            }
        }
        Ok(None) if !existing_install => {
            // ⚠️ 生成函数自己带 `gosslan-` 前缀，这里**不能再套一层**：真机 2026-09-13 那轮
            // 多套了个 `dev-`，于是 `'d' < 'g'` ⇒ 安卓在三端里恒为最小 id，而镜像规则是
            // 「大 id 拨、小 id 只接受」⇒ 那台设备永远不主动拨任何人，只能等别人来连它。
            let fresh = generate_device_id(&collect_device_attrs());
            if let Err(source) = db::set_setting(conn, "device_id", &fresh) {
                logger.error(
                    "identity",
                    format!("code=DEVICE_ID_PERSIST_FAILED err={source} —— 停止启动，避免每次启动换身份"),
                );
                crate::logging::crash_note(&format!(
                    "code=DEVICE_ID_PERSIST_FAILED 设备标识写入失败，停止启动：{source}（未生成新身份/标识）"
                ));
                return Err(StartupError::DeviceIdPersist { source });
            }
            fresh
        }
        Ok(None) => {
            logger.error(
                "boot",
                "code=DEVICE_ID_MISSING 已有安装的数据库里没有 device_id —— 拒绝生成新标识",
            );
            crate::logging::crash_note(
                "code=DEVICE_ID_MISSING 已有安装缺少 device_id，停止启动（未生成新身份）",
            );
            return Err(StartupError::DeviceIdMissing);
        }
        Err(source) => {
            logger.error(
                "boot",
                format!("code=DEVICE_ID_READ_FAILED err={source} —— 停止启动，避免生成新标识"),
            );
            crate::logging::crash_note(&format!(
                "code=DEVICE_ID_READ_FAILED 设备标识读取失败，停止启动：{source}（未生成新标识）"
            ));
            return Err(StartupError::DeviceIdRead { source });
        }
    })
}

/// 内容补拉的登记项活多久（`AppState::content_pull_cids` / `_transfers`）。
///
/// 一次补拉从请求到完成是秒级~分钟级，30 分钟远大于任何真实链路耗时，
/// 又足以让"我确实要过这份内容"这个事实不致永久有效 ——
/// 永久有效会把对端**后来主动重发的同一份内容**也当成回程而吞掉。
///
/// ⚠️ legacy guard（5.16.28 / 5.16.34 引入；5.18.31 起**只兜老 responder**）：
/// 5.18.31 起群维度 cid 的补拉回程一律走 `GroupFileOffer(scope=todo)`（`network/file/group_pull.rs`），
/// 新路径既不进单聊 `FileOffer`/`FileDone`，也就不再需要这张表；它现在唯一的用途是：
/// **对端仍停在 5.18.30 及以前**时，它回给我们的群内容还是 1:1 帧 ⇒ 靠这里认出"这是我发起的补拉"，
/// 才不至于落成 `conv_id = 服务成员` 的单聊卡片。对端版本下限抬到 5.18.31 之后才能连同四个
/// `note_content_pull_cid` 调用点一起删。**在此之前不要删**（删了等于对老端重新打开这个洞）。
pub(crate) const CONTENT_PULL_TTL_MS: i64 = 30 * 60 * 1000;

/// 同一张补拉表的条目上限：老化之外再上一道闸，防止极端情况（脚本狂发拉取）把内存吃穿。
const CONTENT_PULL_MAX: usize = 512;

/// 就地老化一张补拉表，并在仍然超限时丢掉最旧的若干条。
///
/// 为什么按"最旧"而不是"随便丢"：`HashMap` 没有插入序，这里按登记时刻取最小值剔除，
/// 保证被丢的永远是**最不可能还在飞行中**的那几条。规模只有几百，一次线性扫描够了。
fn prune_content_pull(map: &mut HashMap<String, i64>, now: i64) {
    map.retain(|_, marked_at| now - *marked_at <= CONTENT_PULL_TTL_MS);
    while map.len() > CONTENT_PULL_MAX {
        let Some(oldest) = map
            .iter()
            .min_by_key(|(_, marked_at)| *marked_at)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        map.remove(&oldest);
    }
}

/// 构造 `AppState` 并启动日志重复归并的快照线程。
///
/// 线程每 `log.aggregate_bucket_ms`（默认 30 秒）把 `code=LOG_REPEAT` 待写汇总落盘；
/// 硬杀最多丢一个窗口的重复计数（正文行在首次出现时已经写盘）。
fn spawn_state_and_log_flusher(app: AppState) -> Arc<AppState> {
    let state = Arc::new(app);
    let st = state.clone();
    let interval = st.logger.policy().aggregate_bucket_ms.max(1_000) as u64;
    let _ = std::thread::Builder::new()
        .name("gosslan-log-agg".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_millis(interval));
            st.logger.flush_aggregates();
        });
    state
}

impl AppState {
    /// 登记「**我**要这个 cid 的字节」—— `request_content` / `request_content_by_cid` 发送前调用。
    ///
    /// 为什么在发送侧登记而不是看 `transfer_id` 前缀：服务端在请求方没带传输号时现造
    /// `refetch-<uuid>`（`network/transport/handle_share.rs:296-300`），**续传那一档沿用的却是原传输号**
    /// ⇒ 只认前缀会漏掉一半的补拉。cid 才是这条链上两边都认的同一个事实。
    pub fn note_content_pull_cid(&self, cid: &str) {
        if cid.is_empty() {
            return;
        }
        let now = crate::db::now_ms();
        let mut m = self
            .content_pull_cids
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        prune_content_pull(&mut m, now);
        m.insert(cid.to_string(), now);
    }

    /// FileOffer 到达时：这个 cid 是我自己要的 ⇒ 把这条**传输号**也标成补拉回程。
    pub fn note_content_pull_transfer(&self, transfer_id: &str) {
        if transfer_id.is_empty() {
            return;
        }
        let now = crate::db::now_ms();
        let mut m = self
            .content_pull_transfers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        prune_content_pull(&mut m, now);
        m.insert(transfer_id.to_string(), now);
    }

    /// 这个 Offer 的内容是不是我请求过的（落卡之前的第一道判据）。
    pub fn is_content_pull_cid(&self, cid: &str) -> bool {
        let now = crate::db::now_ms();
        let mut m = self
            .content_pull_cids
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        prune_content_pull(&mut m, now);
        m.contains_key(cid)
    }

    /// 这条传输是不是我自己要来的内容 —— 单聊文件落库那一臂用它。
    ///
    /// ⚠️ 命中只该**跳过聊天卡片与未读/预览**，绝不跳过字节落盘与 content store 登记：
    /// 那两件事正是补拉的目的（图片要能在任务卡上显示出来）。
    pub fn is_content_pull_transfer(&self, transfer_id: &str) -> bool {
        let now = crate::db::now_ms();
        let mut m = self
            .content_pull_transfers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        prune_content_pull(&mut m, now);
        m.contains_key(transfer_id)
    }

    /// 取群文件会话密钥并**刷新 TTL**：有分片/Offer 活动就说明这一单还活着，
    /// 不该被 2h 的清扫器中途收走（大文件经 BLE 或多轮重试可能超过 2h）。
    pub fn touch_group_file_key(&self, transfer_id: &str) -> Option<[u8; 32]> {
        let mut keys = self
            .group_file_keys
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        keys.get_mut(transfer_id).map(|k| {
            k.at_ms = crate::db::now_ms();
            k.key
        })
    }

    /// 初始化应用状态：解析目录、打开数据库、加载/生成设备指纹与身份密钥。
    pub fn init(app: AppHandle) -> Result<Arc<AppState>, Box<dyn std::error::Error>> {
        let app_data = app.path().app_data_dir()?;
        // 四个专用目录一律 0700（审计 P1 #9）：`create_private_dir` 只在**新建**时带 mode，
        // 已存在目录由 `restrict_dir_to_owner` 收紧 —— 两件都在启动路径各做一次。
        // 失败不再 `.ok()` 吞掉：拿不到可写的数据目录时，后面每一步都会以
        // 「文件不存在」的形态在离因很远的地方炸。
        let make_private_dir = |p: &std::path::Path| -> Result<(), Box<dyn std::error::Error>> {
            crate::private_fs::create_private_dir(p).map_err(|e| {
                std::io::Error::other(format!("初始化目录失败 {}: {e}", p.display()))
            })?;
            // 文件 0600 挡得住读，挡不住 `ls` 出文件名 ⇒ 目录本身也要收紧。
            crate::private_fs::restrict_dir_to_owner(p);
            Ok(())
        };
        make_private_dir(&app_data)?;
        let default_downloads = app_data.join("downloads");
        make_private_dir(&default_downloads)?;
        let cache_dir = app_data.join("cache");
        make_private_dir(&cache_dir)?;
        // 收藏副本目录：独立于 cache/downloads，存储清理不碰（见字段注释）。
        let favorites_dir = app_data.join("favorites").join("media");
        make_private_dir(&favorites_dir)?;
        // 自己发出的媒体：独立于 cache/downloads（见字段注释），清理器不碰。
        let sent_dir = app_data.join("sent");
        make_private_dir(&sent_dir)?;
        let stickers_dir = app_data.join("stickers");
        make_private_dir(&stickers_dir)?;
        make_private_dir(&stickers_dir.join("thumbs"))?;

        // 多开支持：`--instance N`（或环境变量 GOSSLAN_INSTANCE）→ 独立数据库 / 端口 / 设备指纹
        let instance = instance_id();
        let db_name = if instance > 0 {
            format!("gosslan-{instance}.db")
        } else {
            "gosslan.db".to_string()
        };
        let db_path = app_data.join(db_name);
        // 分层恢复先于全量 pending：以最新本地库为 preimage 做事务合并，绝不换身份。
        if crate::commands::apply_pending_partial_restore(&db_path).map_err(|why| {
            StartupError::BackupRestore {
                context: format!("提交分层恢复失败：{why}"),
            }
        })? {
            eprintln!("[backup] 分层恢复已合并进本地库（未覆盖身份）");
        }
        // J1-4b（2026-11-21，用户拍板「私钥进备份，加密备份」）：用户从备份恢复时
        // `import_user_backup` 只把解密后的库落到 `*.restore-pending`，**替换主库发生
        // 在这里** —— 运行中的连接不能被背后换文件，重启后的启动早期是唯一安全点。
        // 顺序：现库先挪成 `.pre-restore.bak`（恢复错了还能人工找回）→ pending 顶上
        // → 日志留痕。pending 校验过的（integrity_check + user_version），这里不再验。
        let pending_restore = crate::commands::pending_restore_path(&db_path);
        if pending_restore.exists() {
            // ⚠️ 换库前**再验一次**（2026-11-21）。这一步是给"已经踩过坑的安装"兜底的：
            // 7.1.61~7.1.63 的 `import_user_backup` 是"先落 pending 再校验"，校验失败
            // 也会把 pending 留在盘上 ⇒ 用户此刻盘上可能就躺着一个坏快照。启动段只按
            // 存在性换库，那条路径下"恢复失败"会在下次启动变成"好库被换掉"。
            //
            // 判据放在这里而不是只看导入端：**唯一会动主库的地方**必须自己有能力说"不"。
            // 验不过就原地留着 pending、主库不动 —— 宁可这次不恢复，也不换一个打不开的库。
            match restore_pending_is_trustworthy(&pending_restore) {
                Ok(()) => {
                    if crate::commands::restore_journal_matches_pending(&db_path, &pending_restore)?
                    {
                        // v2 的表情必须先于换库提交；换库失败则精确回滚，不能出现新库指向旧表情。
                        let has_staging = crate::commands::pending_staging_path(&db_path).exists();
                        let old_stickers = if has_staging {
                            crate::commands::commit_staged_stickers(&db_path).map_err(|why| {
                                StartupError::BackupRestore {
                                    context: format!("提交恢复表情失败：{why}"),
                                }
                            })?
                        } else {
                            None
                        };
                        match swap_in_pending_restore(&db_path, &pending_restore) {
                            Ok(bak) => {
                                crate::commands::finalize_staged_stickers(&db_path);
                                if let Some(old) = old_stickers {
                                    let _ = std::fs::remove_dir_all(old);
                                }
                                eprintln!(
                                    "[backup] 已从备份恢复主库（现库留作 {}）",
                                    bak.display()
                                );
                            }
                            Err(e) => {
                                crate::commands::rollback_staged_stickers(&db_path, old_stickers);
                                return Err(Box::new(e));
                            }
                        }
                    } else {
                        eprintln!(
                            "[backup] 待恢复文件与表情 journal 不属于同一批，本次不替换主库；请重新导入备份"
                        );
                    }
                }
                // 验不过就原地留着 pending、主库不动 —— 宁可这次不恢复，也不换一个打不开的库。
                Err(why) => {
                    eprintln!("[backup] 待恢复文件未通过校验，本次不替换主库：{why}");
                }
            }
        }
        // 崩溃可能发生在「pending 已换成主库」与「journal finalize」之间；此时 pending
        // 已不存在，只在 committed journal 上补做收尾，绝不能再次触碰主库或表情。
        crate::commands::finalize_orphaned_staged_stickers(&db_path);
        // 必须在 `db::init` **之前**取：init 会把不存在的文件创建出来、写出 schema，
        // 之后再 stat 永远 > 0 —— 那个读数**不能**用来判「主库是否可用」。
        // 返回值同时供两处用：`db_preexisting` 只进日志，`pre_init_bytes` 决定
        // 「主库不可用 + 有备份 ⇒ 拒启」这道闸（见下面的 `main_db_unusable_before_init`）。
        let pre_init_bytes = std::fs::metadata(&db_path).ok().map(|m| m.len());
        let db_preexisting = pre_init_bytes.map(|n| n > 0).unwrap_or(false);
        let (conn, startup_notices) = db::init_with_notices(&db_path)?;

        // 运行日志：多开实例用独立文件（gosslan-1.log），避免测试实例互相覆盖。
        let log_stem = if instance > 0 {
            format!("gosslan-{instance}")
        } else {
            "gosslan".to_string()
        };
        // 设备短指纹：平台 tag + hostname 前 6 字符。
        // 让多台设备的日志能一眼区分 — 用户贴多段日志时 AI 自动归类。
        let dev_fingerprint = {
            let plat = match std::env::consts::OS {
                "windows" => "Win",
                "android" => "And",
                "macos" => "Mac",
                "ios" => "iOS",
                "linux" => "Lin",
                _ => "Oth",
            };
            let host = hostname::get()
                .map(|h| h.to_string_lossy().chars().take(6).collect::<String>())
                .unwrap_or_else(|_| "unknown".to_string());
            format!("[dev:{plat}-{host}]")
        };
        // 日志目录必须走唯一计算点（与 bootstrap 的现场文件同源，见 logging::crash_file_in）。
        let logger = Logger::new(
            crate::logging::log_dir_in(&app_data),
            &log_stem,
            dev_fingerprint,
        );
        // 日志策略：阈值从 settings 读一次并注入（表里没有的键用默认值，**不写回表**）。
        let log_policy = crate::logging::LogPolicy::from_settings(|k| db::get_setting(&conn, k));
        logger.set_policy(log_policy);
        // 首次升级到新日志格式：把旧格式运行日志**改名归档**（不改内容、不删除）。
        // 只做一次，用 `settings.log.format=2` 记住；改名失败不阻塞启动，下次再试。
        //
        // 归档必须排在 `seed_previous_run` 之前（否则旧格式会被当成上一轮读进来），
        // 但**提示日志**要排在 `seed_previous_run` 之后（本轮第一条日志不能早于接线点）。
        let mut archive_info: Option<String> = None;
        let mut archive_warn: Option<String> = None;
        if db::get_setting(&conn, "log.format").as_deref() != Some("2") {
            match crate::logging::archive_legacy_logs(
                &crate::logging::log_dir_in(&app_data),
                &log_stem,
            ) {
                Ok(n) => match db::set_setting(&conn, "log.format", "2") {
                    Ok(()) if n > 0 => {
                        archive_info = Some(format!(
                            "code=LOG_LEGACY_ARCHIVED files={n} —— 旧格式日志已改名归档（内容未改、未删除），新日志从空开始"
                        ))
                    }
                    Ok(()) => {}
                    Err(e) => {
                        archive_warn = Some(format!(
                            "code=LOG_FORMAT_MARK_FAILED err={e} —— 下次启动会再次尝试归档旧日志（不阻塞启动）"
                        ))
                    }
                },
                Err(e) => {
                    archive_warn = Some(format!(
                        "code=LOG_LEGACY_ARCHIVE_FAILED err={e} —— 旧文件未删除、未改写；下次启动再试"
                    ))
                }
            }
        }
        // 把上一轮留在盘上的记录读进内存环：get_logs 只读内存，不补这一步，
        // 崩溃重启后界面里看不见刚发生的那次故障。
        // 必须紧跟 Logger::new、排在本轮第一条日志之前；接线点只许一处。
        let seeded = logger.seed_previous_run();
        if let Some(msg) = archive_info {
            logger.info("boot", msg);
        }
        if let Some(msg) = archive_warn {
            logger.warn("boot", msg);
        }
        if seeded > 0 {
            logger.info(
                "boot",
                format!(
                    "上一轮记录已载入内存：{seeded} 条（只读，盘上原件不动；内存环有上界会淘汰）"
                ),
            );
        }
        // 上一轮异常时，从**系统日志**补一层进程内拿不到的证据：Windows 是事件日志
        // （dwm/其他进程崩溃、关机/重启），macOS 是 `~/Library/Logs/DiagnosticReports`
        // 里的崩溃报告。只读、只在启动时查一次。
        crate::event_log::capture_previous_run(&logger);
        // `db::init_with_notices` 排队的那几条：备份清扫发生在 logger 之前，
        // 现在补写进日志（审计 DB-02 复审 —— 打包版 Windows 没有控制台，eprintln 等于没写）。
        for note in startup_notices {
            logger.warn("db", note);
        }

        // ---- 启动数据完整性快照（2026-10-20 P0 的现场证据）----
        // 这一行必须早于身份加载：下一次"崩溃后变成默认新用户"的现场，要能一眼分开
        // 「还是原来那份库（有业务行）」与「换了一份空库（四表皆空、路径不同）」。
        let (messages_present, friends_present, conversations_present, groups_present) =
            match db::boot_data_presence(&conn) {
                Ok(v) => v,
                Err(source) => {
                    logger.error(
                    "boot",
                    format!("code=DB_DATA_PROBE_FAILED db={} err={source} —— 无法确认库内数据，停止启动", db_path.display()),
                );
                    crate::logging::crash_note(&format!(
                    "code=DB_DATA_PROBE_FAILED 数据库探测失败，停止启动：{source}（未写入任何业务数据）"
                ));
                    return Err(Box::new(StartupError::BusinessDataProbe { source }));
                }
            };
        // 判据只看**真实业务行数**：库文件非空不代表装过东西 —— 首次启动若在建表提交与
        // 写身份之间被杀（或磁盘满），下一轮会看到"文件非空、一条业务数据也没有"，
        // 旧判据把它当"已有安装" ⇒ `IdentityIncomplete` 永久拒启，用户只能手工删库。
        // `db_preexisting` 只用来留日志（下面那行 BOOT_DB_STATE）。
        let existing_install = looks_like_existing_install(
            messages_present,
            friends_present,
            conversations_present,
            groups_present,
        );
        // 启动期一致性快照（只读一次、不常驻）：messages 聚合出的末条时间与可归因未读上限，
        // 与 conversations 的存储值比对；偏差只进这一行日志/诊断包，**绝不修正**。
        // 字段追加进已有的 BOOT_DB_STATE，不新增行类型（上一轮结束方式的判定只看现场行类型）。
        // device_id 在首次安装时还没生成，此时库内没有消息；空串只会让来信上限更松，不会造假偏差。
        let self_id = db::get_setting(&conn, "device_id")
            .map(|id| {
                if instance > 0 {
                    format!("{id}-i{instance}")
                } else {
                    id
                }
            })
            .unwrap_or_default();
        let consistency = match db::conversation_consistency(&conn, &self_id) {
            Ok(report) => report,
            Err(e) => {
                logger.warn(
                    "db",
                    format!(
                        "code=CONVERSATION_CONSISTENCY_FAILED err={e} —— 本轮跳过该只读校验（未改任何数据）"
                    ),
                );
                db::ConversationConsistency::default()
            }
        };
        logger.info(
            "boot",
            format!(
                "code=BOOT_DB_STATE data_dir={} db={} existed={db_preexisting} \
                 pre_init_bytes={} install={existing_install} messages_present={messages_present} \
                 friends_present={friends_present} conversations_present={conversations_present} groups_present={groups_present} \
                 user_version={} migrated={} \
                 conv_check_convs={} conv_check_drift={} \
                 conv_check_last_ts_drift={} conv_check_last_ts_max_ms={} \
                 conv_check_unread_drift={} conv_check_unread_max={}",
                app_data.display(),
                db_path.display(),
                pre_init_bytes
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "missing".into()),
                // 迁移发生在 logger 就绪之前，那几行 `eprintln!` 在打包版里没人读得到
                // ⇒ 把「这一轮从哪版迁到哪版、现在停在哪个版本」带进日志（审计 B3-F1 第二半）。
                db::user_version(&conn)
                    .map(|v| v.to_string())
                    .unwrap_or_else(|e| format!("err({e})")),
                db::last_migration()
                    .map(|(from, to)| format!("v{from}→v{to}"))
                    .unwrap_or_else(|| "none".to_string()),
                consistency.checked,
                consistency.drift_conversations,
                consistency.last_ts_drift_conversations,
                consistency.last_ts_max_drift_ms,
                consistency.unread_drift_conversations,
                consistency.unread_max_drift,
            ),
        );
        // 主库**本身**不可用（本轮启动前文件不存在 / 0 字节）且旁边有迁移备份
        // ⇒ 绝不按首次安装生成新身份。
        //
        // ⚠️ 触发条件只认**init 之前**的读数，且**不认**「业务表全空」：
        // v5.14.12 用 `!existing_install` 当条件，于是「从旧版升级 + 四张业务表全 0 行」
        // （装过旧版但从未加好友/发消息/建群）的合法用户在迁移成功之后被
        // `find_recovery_backup` 命中**本轮刚生成的备份** ⇒ 永久拒启：下一轮不再生成备份，
        // 那份旧备份却仍在目录里，每轮重复拒启，只能手工删备份（而错误文案还写着
        // 「恢复前不要删除备份」）。业务表全空是合法安装形态；只有主库丢失/为空才该拦。
        if main_db_unusable_before_init(pre_init_bytes) {
            if let Some(backup) = db::find_recovery_backup(&db_path) {
                logger.error(
                    "boot",
                    format!(
                        "code=DB_RECOVERABLE_BACKUP_FOUND backup={} —— 主库为空，拒绝生成新身份",
                        backup.display()
                    ),
                );
                crate::logging::crash_note(&format!(
                    "code=DB_RECOVERABLE_BACKUP_FOUND 主库为空但存在迁移备份：{}（未生成新身份）",
                    backup.display()
                ));
                return Err(Box::new(StartupError::RecoverableBackup { backup }));
            }
        }

        // 🟦 崩溃恢复：把所有 sending 状态的 file_outbox 重置回 pending。
        // 进程可能在 mark sending 后、delete 前崩溃 —— 这些条目会永远卡在 sending，
        // list_pending_file_outbox 只捞 pending 的，它们就被彻底遗忘了。
        // 重置后下次 Hello 触发 flush_pending_files 会重新捞出来重试；
        // 重复传输由对端的幂等 FileOffer 处理。
        match db::reset_sending_to_pending(&conn) {
            Ok(n) if n > 0 => logger.info(
                "outbox",
                format!("code=FILE_OUTBOX_RECOVERED count={n} action=sending→pending"),
            ),
            Ok(_) => {}
            Err(e) => logger.error(
                "outbox",
                format!("code=FILE_OUTBOX_RECOVER_FAILED err={e} —— 文件队列可能停在 sending，需人工关注"),
            ),
        }
        // 消息队列的崩溃窗口：`sending` 但两张 outbox 表都没有行 ⇒ 清扫器与补发都看不见它。
        // 落 failed 是诚实的终态（没有 Ack 就没有送达证据）；接收端按 msg_id 幂等，重发安全。
        match db::recover_orphan_sending_messages(&conn) {
            Ok(n) if n > 0 => logger.warn(
                "outbox",
                format!(
                    "code=OUTBOX_ORPHAN_RECOVERED count={n} action=sending→failed —— \
                     这些消息没有 outbox 行（崩溃窗口/历史收尾顺序），否则会永久显示发送中"
                ),
            ),
            Ok(_) => {}
            Err(e) => logger.error(
                "outbox",
                format!("code=OUTBOX_ORPHAN_RECOVER_FAILED err={e} —— 孤儿 sending 行可能仍会永久显示发送中"),
            ),
        }
        // 🟦 崩溃恢复第三件（10-22 审计 R-14）：上面两条都管不到 `file_transfers` 的 `active` 行
        // （第二条那段 SQL 还显式排除 `file-%`/`gfile-%`），于是被强杀的那次接收会留下
        // 一张永远「接收中 X%」的卡片。这里把它落 failed —— 续传不受影响（判据在磁盘 `.part`，
        // 对端重来时 upsert 会把状态写回去）。
        match db::fail_interrupted_transfers_on_startup(&conn) {
            Ok(n) if n > 0 => logger.info(
                "file",
                format!("code=TRANSFER_INTERRUPTED_RECOVERED count={n} action=active→failed"),
            ),
            Ok(_) => {}
            Err(e) => logger.warn(
                "file",
                format!("code=TRANSFER_INTERRUPTED_RECOVER_FAILED err={e} —— 上次中断的接收卡片可能仍显示接收中"),
            ),
        }
        // 发送侧 pending 的两种“不会再有人碰”的台账：没有活着的 outbox（删会话/删好友留下的孤儿）
        // 或 outbox 已用完重试次数。启动时先收口，避免用户一开机就看到一条永远排队。
        // 只碰 direction='send'；接收行没有 outbox，绝不能进这个对账。
        match db::reconcile_pending_send_transfers(&conn) {
            Ok(report) => {
                if !report.changed.is_empty() {
                    logger.warn(
                        "file",
                        format!(
                            "code=FILE_TRANSFER_ORPHAN_RECONCILED count={} ids={:?} action=pending→failed",
                            report.changed.len(),
                            report.changed
                        ),
                    );
                }
                for (transfer_id, why) in report.failed {
                    logger.error(
                        "file",
                        format!(
                            "code=FILE_FINALIZE_FAILED transfer_id={transfer_id} ctx=startup_reconcile err={why} —— 下一轮清扫器再试"
                        ),
                    );
                }
            }
            Err(e) => logger.warn(
                "file",
                format!(
                    "code=FILE_TRANSFER_ORPHAN_RECONCILE_FAILED err={e} —— 孤儿发送行下一轮清扫器再试"
                ),
            ),
        }

        // 文件接收目录：默认 app_data/downloads，允许用户在设置里改（持久化到 settings）。
        // 与共享目录同理：用户自选的目录在沙盒里重启后会失访，必须靠书签把权限带回来，
        // 否则"收到的文件写不进去"（而且同样没有报错弹窗）。
        let downloads_dir = crate::user_dirs::load(&conn, crate::user_dirs::RECEIVE, &logger)
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(default_downloads);
        std::fs::create_dir_all(&downloads_dir).ok();

        // 设备 ID 的决议整段在 `resolve_device_id` 里：**重启不换身份**是它的核心性质，
        // 因此给它自己名字的用例（审计 TST-08），而不是让它只能被整条启动链间接覆盖。
        let base_device = resolve_device_id(&conn, existing_install, &logger).map_err(Box::new)?;
        // 多开时给不同实例不同 device_id，使其成为互相可发现的独立节点
        let device_id = if instance > 0 {
            format!("{base_device}-i{instance}")
        } else {
            base_device.clone()
        };

        // 多开时偏移 TCP 端口（UDP 端口保持共享的发现通道，配合 SO_REUSEADDR 多实例共存）
        let tcp_port: u16 = if instance > 0 {
            TCP_PORT.saturating_add((instance * 10) as u16)
        } else {
            db::get_setting(&conn, "tcp_port")
                .and_then(|s| s.parse().ok())
                .unwrap_or(TCP_PORT)
        };

        // 默认昵称：**不用设备用户名/hostname**，改用「形容词 + 动物 + 设备短码」的英文名
        // （用户 2026-09-12 要求：长度合适、不改也好看、又有想改的欲望；规则见 `nickname.rs`）。
        // 同一台设备名字稳定（由 device_id 派生），而且**不含设备信息**。
        let hostname_now = hostname::get()
            .map(|h| h.to_string_lossy().to_string())
            .unwrap_or_default();
        let nickname = match db::get_setting_checked(&conn, "nickname") {
            Ok(Some(n)) => {
                // 一次性迁移：旧的默认名（空 / 旧字面值 / 恰好是 hostname）换成新规则。
                // 用户自己取过的名字一律不动 —— 判据是"精确等于旧默认的产物"。
                if crate::nickname::is_legacy_default(&n, &hostname_now) {
                    let fresh = crate::nickname::default_nickname(&device_id);
                    if let Err(e) = db::set_setting(&conn, "nickname", &fresh) {
                        logger.warn(
                            "identity",
                            format!("code=NICKNAME_MIGRATION_WRITE_FAILED err={e}"),
                        );
                    }
                    fresh
                } else {
                    n
                }
            }
            Ok(None) => {
                let fresh = crate::nickname::default_nickname(&device_id);
                if let Err(e) = db::set_setting(&conn, "nickname", &fresh) {
                    logger.warn("identity", format!("code=NICKNAME_PERSIST_FAILED err={e}"));
                }
                fresh
            }
            Err(source) => {
                // 昵称读失败同样说明库不可信；继续启动会拿默认名覆盖或让界面状态漂移。
                logger.error(
                    "identity",
                    format!("code=SETTING_READ_FAILED key=nickname err={source} —— 停止启动"),
                );
                return Err(Box::new(StartupError::SettingRead {
                    key: "nickname",
                    source,
                }));
            }
        };
        let avatar = db::get_setting(&conn, "avatar");
        // 共享目录：macOS 沙盒里**必须**先解析安全作用域书签（解析即开始访问），
        // 否则重启后目录还在、权限没了 —— 现象是"共享目录列表变空"，且没有任何报错。
        let share_dir = crate::user_dirs::load(&conn, crate::user_dirs::SHARE, &logger);

        // 启动时从 DB 恢复待发已读回执（进程重启后 pending_reads 内存丢失的恢复路径）
        let mut pending_reads_map = HashMap::new();
        if let Ok(rows) = db::load_pending_reads(&conn) {
            for (peer_id, ts) in rows {
                let cur = pending_reads_map.entry(peer_id).or_insert(ts);
                *cur = (*cur).max(ts);
            }
        }

        // 加载或生成身份密钥（X25519 + Ed25519）。
        //
        // ⚠️ 2026-10-20 P0：旧实现在这里 `unwrap_or_else` 生成新密钥并覆盖旧值，
        // 且把"读库失败"与"键不存在"混为一谈。现在任何读失败/缺一条/解析失败都
        // **中止启动**；只有空库首次安装才允许生成一次，且写入失败也中止。
        let (identity, identity_generated) = match load_or_create_identity(&conn, existing_install)
        {
            Ok(v) => v,
            Err(e) => {
                logger.error(
                    "identity",
                    format!("code={} {e} —— 停止启动，未生成/覆盖任何密钥", e.code()),
                );
                crate::logging::crash_note(&format!(
                    "code={} 身份加载失败，停止启动：{e}（未生成/覆盖任何密钥）",
                    e.code()
                ));
                return Err(Box::new(e));
            }
        };
        logger.info(
            "identity",
            format!(
                "code=IDENTITY_LOADED source={} existing_install={existing_install}",
                if identity_generated {
                    "generated_first_install"
                } else {
                    "persisted"
                }
            ),
        );

        // 中继授权（P2 / M4）：启动时读一次，之后由 save_settings 更新内存缓存。
        // 缺失/脏值 → 默认 `All`（= 今天的行为，见 mesh/relay_policy.rs 顶部说明）。
        let relay_policy = crate::mesh::relay_policy::RelayConfig::parse(
            db::get_setting(&conn, "relay_policy").as_deref(),
            db::get_setting(&conn, "relay_allowlist").as_deref(),
        );

        // 上一轮报告在 `seed_previous_run` 里已经算好；这里取一次，决定本次是否熔断蓝牙。
        let previous_exit = logger.previous_run_report();
        let ble_autostart_hold = if previous_exit.ble_suspect {
            let where_ = previous_exit
                .panic
                .as_ref()
                .map(|p| p.location.clone())
                .or_else(|| previous_exit.hang.as_ref().and_then(|h| h.last_op.clone()))
                .unwrap_or_else(|| "蓝牙模块".to_string());
            Some(format!("上次运行在蓝牙模块崩溃（{where_}）"))
        } else {
            None
        };

        Ok(spawn_state_and_log_flusher(AppState {
            app,
            db: DbLock::new(conn),
            file_service: crate::network::transport::FileService::new(
                crate::network::transport::FILE_SERVICE_QUEUE_CAP,
            ),
            device_id,
            tcp_port,
            // 「前端还没推语言」的初值；前端 `app.init()` 随后就会推一次真实值。
            ui_lang: AtomicU8::new(UI_LANG_UNKNOWN),
            lang_pref: AtomicU8::new(LANG_PREF_UNSET),
            notify_pref: AtomicU8::new(NOTIFY_PREF_UNSET),
            downloads_dir: Mutex::new(downloads_dir),
            cache_dir,
            favorites_dir,
            sent_dir,
            stickers_dir,
            db_path,
            logger,
            previous_exit,
            ble_autostart_hold: Mutex::new(ble_autostart_hold),
            identity,
            gossip: Mutex::new(GossipEngine::new(100_000, 10_000, 4, 6)),
            // max_ttl / fanout 与 GossipEngine 对齐（6 / 4），保证行为一致。
            // health_timeout 10s（约两个心跳周期）、max_failures 3
            // 健康超时 = 3 × 心跳周期（心跳在 `network::transport` 每 5s 一次）。
            // ⚠️ 不要退回 10_000：那**恰好等于 2 个心跳周期**，丢一拍就到边界、
            // 丢两拍即判不健康（判据是闭区间 `<=`），网络抖动会被误报成链路故障。
            // 上限受 `RELAY_PEER_TIMEOUT_SECS = 45s` 约束（跨跳节点无直连，
            // 只靠 10s 一轮的 Presence 保活），15s 留足余量且远小于 45s。
            // 不变量由 `mesh::manager::tests::health_timeout_outlives_three_heartbeats` 守住。
            peer_manager: Mutex::new(PeerManager::new(15_000, 3)),
            mesh_router: Mutex::new(MeshRouter::new(100_000, 10_000, 6, 4, 256)),
            relay: Mutex::new(RelayManager::new()),
            relay_policy: Mutex::new(relay_policy),
            relay_peer_states: Mutex::new(HashMap::new()),
            gossip_relay: Mutex::new(crate::mesh::gossip_replay::GossipRelayCache::default()),
            #[cfg(feature = "bluetooth")]
            ble: Mutex::new(None),
            #[cfg(feature = "bluetooth")]
            ble_no_dial: Mutex::new(std::collections::HashMap::new()),
            #[cfg(feature = "bluetooth")]
            ble_peer_advertises: Mutex::new(std::collections::HashSet::new()),
            #[cfg(feature = "bluetooth")]
            ble_scan_now: Mutex::new(None),
            #[cfg(feature = "bluetooth")]
            ble_dial_failures: Mutex::new(std::collections::HashMap::new()),
            dialing: Mutex::new(std::collections::HashSet::new()),
            device_auth_pending: Mutex::new(std::collections::HashMap::new()),
            device_auth_generation: AtomicU64::new(0),
            device_auth_rp_locks: Mutex::new(std::collections::HashMap::new()),
            external_share_pending: Mutex::new(std::collections::HashMap::new()),
            todo_focus_request: Mutex::new(std::collections::HashMap::new()),
            task_window_group: Mutex::new(None),
            preview_gallery: Mutex::new(None),
            dial_permits: Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_DIALS)),
            inbound_permits: Arc::new(tokio::sync::Semaphore::new(MAX_INBOUND_CONNECTIONS)),
            group_file_permits: Arc::new(tokio::sync::Semaphore::new(
                MAX_CONCURRENT_GROUP_FILE_SENDS,
            )),
            pending_out_requests: Mutex::new(std::collections::HashMap::new()),
            pending_out_accepts: Mutex::new(std::collections::HashMap::new()),
            pending_out_withdrawals: Mutex::new(std::collections::HashMap::new()),
            group_keys: Mutex::new(HashMap::new()),
            peers: Mutex::new(HashMap::new()),
            links: tokio::sync::Mutex::new(HashMap::new()),
            pending_requests: Mutex::new(HashMap::new()),
            relay_forward_rate: Mutex::new((0, 0)),
            network: Mutex::new(None),
            relay_only: Mutex::new(None),
            pending_reads: Mutex::new(pending_reads_map),
            pending_group_keys: Mutex::new(HashMap::new()),
            content_pull_cids: Mutex::new(HashMap::new()),
            content_pull_transfers: Mutex::new(HashMap::new()),
            conv_link: Mutex::new(HashMap::new()),
            share_dir: Mutex::new(share_dir),
            nickname: Mutex::new(nickname),
            avatar: Mutex::new(avatar),
            pending_file_accept: Mutex::new(HashMap::new()),
            send_snapshots: Mutex::new(HashMap::new()),
            pending_file_complete: Mutex::new(HashMap::new()),
            relay_file_keys: Mutex::new(HashMap::new()),
            group_file_keys: Mutex::new(HashMap::new()),
            group_file_rounds: Mutex::new(HashMap::new()),
            group_file_resume_waiters: Mutex::new(HashMap::new()),
            // 种子 = 启动时刻纳秒（理由见 `group_file_round_seed`：发送端重启后轮次
            // 必须仍大于接收端记住的旧值）
            group_file_round_seq: std::sync::atomic::AtomicU64::new(group_file_round_seed()),
            db_hold_note: Mutex::new(None),
            cache_clean_started: AtomicBool::new(false),
            ui_heartbeat_ms: std::sync::atomic::AtomicI64::new(0),
            ui_main_generation: std::sync::atomic::AtomicU64::new(0),
            ui_current_op: Mutex::new(None),
            ui_current_op_at: std::sync::atomic::AtomicI64::new(0),
            ui_heartbeat_active: AtomicBool::new(false),
            ui_inflight: std::sync::atomic::AtomicU32::new(0),
            ui_inflight_oldest_ms: std::sync::atomic::AtomicI64::new(0),
            ui_backlog_note_at: std::sync::atomic::AtomicI64::new(0),
            worker_lag_ms: std::sync::atomic::AtomicI64::new(0),
            ui_last_focus_ms: std::sync::atomic::AtomicI64::new(0),
            ui_last_focus_focused: AtomicBool::new(false),
            ui_last_resize_ms: std::sync::atomic::AtomicI64::new(0),
            ui_recovery_notice: Mutex::new(None),
            group_file_receivers: crate::network::file::ReceiverTable::with_name_prefix(
                "group_file_receivers",
            ),
            inbound_gate: Mutex::new(()),
            group_file_sending: Mutex::new(std::collections::HashSet::new()),
            group_file_dispatching: Arc::new(Mutex::new(std::collections::HashSet::new())),
            group_file_boot_sweep_pending: std::sync::atomic::AtomicBool::new(true),
            group_file_online_targets: Mutex::new(HashMap::new()),
            file_sending: Mutex::new(std::collections::HashSet::new()),
            file_send_inflight: Arc::new(Mutex::new(std::collections::HashSet::new())),
            file_send_cancels: Mutex::new(HashMap::new()),
            file_receivers: crate::network::file::ReceiverTable::new(),
            file_wire_progress: Mutex::new(HashMap::new()),
            pending_share_tree: Mutex::new(HashMap::new()),
            share_archive_plans: Mutex::new(HashMap::new()),
            pending_share_archive_plans: Mutex::new(HashMap::new()),
            share_archive_build_permits: Arc::new(tokio::sync::Semaphore::new(
                MAX_SHARE_ARCHIVE_BUILDS,
            )),
            active_share_archives: Mutex::new(std::collections::HashSet::new()),
            pending_group_history: Mutex::new(HashMap::new()),
            group_history_active: Mutex::new(std::collections::HashSet::new()),
            group_history_cancels: Mutex::new(std::collections::HashSet::new()),
            announce_dial_budgets: Default::default(),
            peers_dirty: AtomicBool::new(false),
            network_generation: AtomicU64::new(0),
            peers_notify: Arc::new(Notify::new()),
            peer_content_features: Mutex::new(HashMap::new()),
            peer_versions: Mutex::new(HashMap::new()),
            probe: Mutex::new(None),
            diag: Mutex::new(DiscoveryDiag::default()),
            app_active: AtomicBool::new(true),
            focus_rhythm: Mutex::new(crate::focus_rhythm::FocusRhythm::new(true)),
            #[cfg(feature = "bluetooth")]
            ble_wake: Arc::new(Notify::new()),
            #[cfg(feature = "bluetooth")]
            ble_scan: Mutex::new(BleScanStats::default()),
            seen_hello_nonces: Mutex::new(VecDeque::new()),
            key_conflict_warned: Mutex::new(std::collections::HashSet::new()),
            pending_key_rotations: Mutex::new(HashMap::new()),
        }))
    }

    /// 当前网络世代号。
    pub fn network_generation(&self) -> u64 {
        self.network_generation.load(Ordering::Acquire)
    }

    /// 进入新世代（`start()` 成功后 / `stop()` 开始时调用）并返回新值。
    pub fn bump_network_generation(&self) -> u64 {
        self.network_generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// 读取中继授权配置（克隆一份：一次短锁 + 小结构体拷贝，热路径可接受）。
    ///
    /// ⚠️ 返回的是**快照**：调用方不要在持有它的时候再去读库（避免锁顺序纠缠）。
    pub fn relay_policy_config(&self) -> crate::mesh::relay_policy::RelayConfig {
        self.relay_policy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 更新中继授权内存缓存（`save_settings` 写入设置后调用）。
    pub fn set_relay_policy_config(&self, cfg: crate::mesh::relay_policy::RelayConfig) {
        *self.relay_policy.lock().unwrap_or_else(|e| e.into_inner()) = cfg;
    }

    /// 开始一次真正的中转拨号：仅递增 attempts 并标成 `connecting`，**不清除**上一次
    /// 成功时间；失败原因由真正观测到失败的阶段覆盖（见 [`Self::note_relay_stage`]）。
    pub fn note_relay_attempt(&self, peer_id: &str) {
        let now = db::now_ms();
        let mut states = self
            .relay_peer_states
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = states
            .entry(peer_id.to_string())
            .or_insert_with(|| RelayPeerState {
                peer_id: peer_id.to_string(),
                ..RelayPeerState::default()
            });
        entry.attempts = entry.attempts.saturating_add(1);
        entry.stage = "connecting".to_string();
        entry.detail.clear();
        entry.updated_at = now;
    }

    /// 记录中转链路的阶段事实（`paired` / `securing` / 失败阶段等）。
    /// `detail` 必须是不含口令/密钥/消息正文的诊断说明。
    pub fn note_relay_stage(&self, peer_id: &str, stage: &str, detail: &str) {
        let now = db::now_ms();
        let mut states = self
            .relay_peer_states
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = states
            .entry(peer_id.to_string())
            .or_insert_with(|| RelayPeerState {
                peer_id: peer_id.to_string(),
                ..RelayPeerState::default()
            });
        entry.stage = stage.to_string();
        entry.detail = detail.to_string();
        entry.updated_at = now;
    }

    /// 真正完成 V2 会话确认并登记链路后：标 `connected` 并记下最近成功时刻。
    pub fn note_relay_connected(&self, peer_id: &str) {
        let now = db::now_ms();
        let mut states = self
            .relay_peer_states
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = states
            .entry(peer_id.to_string())
            .or_insert_with(|| RelayPeerState {
                peer_id: peer_id.to_string(),
                ..RelayPeerState::default()
            });
        entry.stage = "connected".to_string();
        entry.detail.clear();
        entry.updated_at = now;
        entry.last_success_at = Some(now);
    }

    /// 当前界面语言是否为中文。偏好存 settings.language（三态 system / zh-CN /
    /// en-US，由前端维护）；「跟随系统」时**先看前端推来的解析结果**，最后才用
    /// 环境变量兜底（判定规则与理由见 [`resolve_is_zh`]）。
    ///
    /// 偏好走内存缓存（审计 2.1i）：未加载时读库一次回填，此后零锁 ——
    /// 每段后端文案都调它，逐次抢全局 db 锁会在消息洪峰时加剧争用。
    pub fn is_zh(&self) -> bool {
        let pref = self.cached_lang_pref();
        resolve_is_zh(pref, self.ui_lang_hint(), system_lang_is_zh())
    }

    /// settings.language 的缓存值；未加载时读库一次回填（此后零锁）。
    fn cached_lang_pref(&self) -> Option<&'static str> {
        let code = self.lang_pref.load(Ordering::Acquire);
        if code == LANG_PREF_UNSET {
            let stored = {
                let dbc = self.db.lock().unwrap_or_else(|e| e.into_inner());
                db::get_setting(&dbc, "language")
            };
            let code = match stored.as_deref() {
                Some("system") => LANG_PREF_SYSTEM,
                Some("zh-CN") => LANG_PREF_ZH,
                Some("en-US") => LANG_PREF_EN,
                // 键不存在 / 历史脏值：resolve_is_zh 对它们本就按「跟随系统」处理
                _ => LANG_PREF_MISSING,
            };
            self.lang_pref.store(code, Ordering::Release);
            return lang_pref_str(code);
        }
        lang_pref_str(code)
    }

    /// save_settings 写入 language 后同步缓存（保持与库一致，见 [`Self::is_zh`]）。
    pub fn cache_lang_pref(&self, v: &str) {
        let code = match v {
            "system" => LANG_PREF_SYSTEM,
            "zh-CN" => LANG_PREF_ZH,
            "en-US" => LANG_PREF_EN,
            _ => LANG_PREF_MISSING,
        };
        self.lang_pref.store(code, Ordering::Release);
    }

    /// notify_enabled 的缓存读取；未加载时读库一次回填（每条通知判一次总开关，
    /// 逐次抢锁同属审计 2.1i 的热路径）。
    pub fn notify_enabled_cached(&self) -> bool {
        match self.notify_pref.load(Ordering::Acquire) {
            NOTIFY_PREF_ON => true,
            NOTIFY_PREF_OFF => false,
            _ => {
                let on = {
                    let dbc = self.db.lock().unwrap_or_else(|e| e.into_inner());
                    crate::notifications::notifications_enabled(&dbc)
                };
                self.cache_notify_enabled(on);
                on
            }
        }
    }

    /// save_settings 写入 notify_enabled 后同步缓存。
    pub fn cache_notify_enabled(&self, on: bool) {
        self.notify_pref.store(
            if on { NOTIFY_PREF_ON } else { NOTIFY_PREF_OFF },
            Ordering::Release,
        );
    }

    /// reset_settings 删除全部偏好键后：两个热路径缓存回到未加载态
    ///（下次读取从库回填默认值，而不是继续用被删掉的旧值）。
    pub fn invalidate_hot_setting_cache(&self) {
        self.lang_pref.store(LANG_PREF_UNSET, Ordering::Release);
        self.notify_pref.store(NOTIFY_PREF_UNSET, Ordering::Release);
    }

    /// 记录前端**解析后**的界面语言（`set_ui_language` 命令调用；见 [`Self::is_zh`]）。
    pub fn set_ui_language_hint(&self, lang: &str) {
        let v = if lang.starts_with("zh") {
            UI_LANG_ZH
        } else {
            UI_LANG_EN
        };
        self.ui_lang.store(v, Ordering::Relaxed);
    }

    /// 前端推来的解析结果；`None` = 还没推过（用环境变量兜底）。
    fn ui_lang_hint(&self) -> Option<bool> {
        match self.ui_lang.load(Ordering::Relaxed) {
            UI_LANG_ZH => Some(true),
            UI_LANG_EN => Some(false),
            _ => None,
        }
    }

    /// 应用显示名：中文系统「小院儿」、英文系统 "Gosslan"。
    ///
    /// 用于独立窗口创建时的**初始标题**（文档标题就绪后由前端按语言接管，见
    /// `open_settings_window`）等后端自行生成的用户可见文案。
    // 移动端用不到后端生成的显示名（托盘/独立窗口标题都是桌面概念）⇒ 显式允许未使用
    #[cfg_attr(mobile, allow(dead_code))]
    pub fn display_name(&self) -> String {
        if self.is_zh() {
            "小院儿".to_string()
        } else {
            "Gosslan".to_string()
        }
    }

    /// **本机自己的显示名**（「和自己聊天」里那个会话的名字，也用于把自己当发送者时的文案）。
    ///
    /// 为什么不能走 `resolve_nickname`：它只查好友表/在线节点表/待处理申请，自己三边都不在，
    /// 会落到 `pick_member_display_name` 的兜底「未知成员 + 后四位」—— 会话列表里就会把自己的名字
    /// 显示成「未知成员 xxxx」。
    pub fn self_display_name(&self) -> String {
        let n = self
            .nickname
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if !n.trim().is_empty() {
            return n;
        }
        // 昵称还没写进内存（极早期）时才用的兜底：与其它后端文案同口径（`is_zh`）。
        if self.is_zh() {
            "我".to_string()
        } else {
            "Me".to_string()
        }
    }

    /// 本机自己的头像（data URI，可能为空）。
    pub fn self_avatar(&self) -> Option<String> {
        self.avatar
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 记录一个 Hello nonce，返回 false 表示该 nonce 近期已出现过（重放）。
    ///
    /// 有界 FIFO（容量 `HELLO_NONCE_CACHE`）：握手是低频事件，线性查重成本可忽略；
    /// 不依赖墙上时钟，避免设备间时间偏差影响判定。
    pub fn accept_hello_nonce(&self, nonce: &str) -> bool {
        const HELLO_NONCE_CACHE: usize = 512;
        let mut q = self
            .seen_hello_nonces
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if q.iter().any(|n| n == nonce) {
            return false;
        }
        q.push_back(nonce.to_string());
        while q.len() > HELLO_NONCE_CACHE {
            q.pop_front();
        }
        true
    }

    /// 该 peer 是否至少有一条可用连接。
    ///
    /// **不要用 `links.contains_key` 代替**：Phase 6 起 `links` 的值是 `Vec`
    /// （一个 peer 可有多条连接），条目可能存在但 Vec 已空——此时 `contains_key`
    /// 仍返回 true，会误判为「已连接」。
    pub async fn has_link(&self, peer_id: &str) -> bool {
        self.links
            .lock()
            .await
            .get(peer_id)
            .is_some_and(|v| !v.is_empty())
    }

    /// 该 peer 是否已连到**指定端点**。
    ///
    /// 与 `has_link` 的区别：6b 起一个 peer 可有多条连接（LAN + Tailscale），
    /// 判断「要不要再拨号」必须**按端点**，而不是按 peer —— 否则永远只能建一条。
    pub async fn has_endpoint(&self, peer_id: &str, endpoint: &crate::mesh::Endpoint) -> bool {
        self.links
            .lock()
            .await
            .get(peer_id)
            .is_some_and(|v| v.iter().any(|l| l.endpoint == *endpoint))
    }

    /// 是否有**任意** peer 已连到指定端点（不看身份）。
    ///
    /// 用于「还不知道对端 device_id」的拨号去重：Routed 端点可以只填地址
    /// （身份由握手学来），此时拨号任务的 10s 重试无法按 peer 判断「是否已连上」，
    /// 只能按端点 —— 否则每轮都会重复建链。
    ///
    /// 方向性说明：主动方记录的 endpoint 是**对端的监听地址**（与配置一致）；
    /// 被动方记录的是对端拨入时的**临时源端口**，不会与配置地址相同，故不会误判。
    pub async fn has_endpoint_addr(&self, endpoint: &crate::mesh::Endpoint) -> bool {
        self.links
            .lock()
            .await
            .values()
            .flatten()
            .any(|l| l.endpoint == *endpoint)
    }

    /// 广播"设置已变更"给**除发起窗口外**的所有窗口（见 [`SettingsPatch`]）。
    ///
    /// `changed` 是"哪些键变了"（camelCase），`values` 是这些小键的**当前值**（由调用方在
    /// **持有 db 锁时**用 [`crate::commands::settings_patch_values`] 读好）—— 刻意不在这里
    /// 自己加锁：本函数被多个命令在"刚写完库"的位置调用，若内部再锁一次 `db`，
    /// 与那些仍持有锁的调用点会**直接死锁**（std Mutex 不可重入）。所以锁的边界留在调用方。
    pub fn notify_settings_changed(
        &self,
        changed: &[&str],
        origin: Option<&str>,
        values: serde_json::Value,
    ) {
        if changed.is_empty() {
            return;
        }
        let patch = SettingsPatch {
            changed: changed.iter().map(|k| (*k).to_string()).collect(),
            origin: origin.map(str::to_string),
            settings: values,
        };
        let origin = origin.map(str::to_string);
        let _ = self
            .app
            .emit_filter(EVENT_SETTINGS_CHANGED, patch, move |target| {
                // 发起窗口已经自己应用过了（而且它手里的值比库里更新）—— 绝不回发。
                event_target_label(target) != origin.as_deref()
            });
    }

    /// 广播"数据被清空了"：**除发起窗口外**的窗口要重建自己的列表（会话/消息/好友申请）。
    pub fn notify_data_cleared(&self, origin: Option<&str>) {
        let payload = serde_json::json!({ "origin": origin });
        let origin = origin.map(str::to_string);
        let _ = self
            .app
            .emit_filter(EVENT_DATA_CLEARED, payload, move |target| {
                event_target_label(target) != origin.as_deref()
            });
    }

    /// 广播"运行状态变了"——**带上完整快照**，且**不回发给发起窗口**（它在命令返回值里已经拿到了）。
    ///
    /// 与 ①（`settings-changed` 带补丁）同一个模式：快照由调用方用
    /// `commands::build_runtime_snapshot` 采好（那里同时要读 peers/network/transport 三种状态，
    /// 不适合塞进 `AppState` 自己），这里只负责"发给谁"。
    pub fn notify_runtime_changed(&self, snapshot: RuntimeSnapshot, origin: Option<&str>) {
        let origin = origin.map(str::to_string);
        let _ = self
            .app
            .emit_filter(EVENT_RUNTIME_CHANGED, snapshot, move |target| {
                event_target_label(target) != origin.as_deref()
            });
    }

    /// 标记节点表已变更，并唤醒节流推送任务。
    ///
    /// 500-1000 节点场景下，每秒会收到数百条 `announce`/`heartbeat`，若每次
    /// 都全量序列化节点表并推给前端会拖垮 IPC。这里改为「置脏 + 通知」，
    /// 由 `spawn_peer_emitter` 在约 300ms 合并窗口内最多推送一次。
    pub fn emit_peers(&self) {
        self.peers_dirty.store(true, Ordering::SeqCst);
        self.peers_notify.notify_one();
    }

    /// 实际序列化并推送节点表（仅由节流任务调用）。
    fn emit_peers_now(&self) {
        let mut peers: Vec<Peer> = self
            .peers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .cloned()
            .collect();
        // 顺带补上"这个节点此刻有没有活跃链路 + 走哪条路"（link 字段）。
        //
        // 为什么必须带上：前端原来只按"在不在节点表"判在线，于是「链路活着、但广播没收到
        // （被防火墙/组播限制吞掉）或刚被 sweep」的好友会显示离线，而后端 get_friends 的
        // friend_is_online 却认为在线 ⇒ 用户看到"局域网都连上了，在线状态却不实时"。
        // try_lock：拿不到锁（网络任务正忙）就照旧发推送，不能让统计阻塞网络。
        if let Ok(links) = self.links.try_lock() {
            for p in peers.iter_mut() {
                if let Some(list) = links.get(&p.device_id) {
                    if list.is_empty() {
                        continue;
                    }
                    let kinds: Vec<crate::mesh::PathKind> =
                        list.iter().map(|l| l.path_kind).collect();
                    p.link = best_link_kind(&kinds).map(|k| k.as_str().to_string());
                }
            }
        }
        let _ = self.app.emit("peers-updated", peers);
    }

    /// 记录一条网络诊断事件 —— **直接进运行日志**（用户 2026-09-13 要求）。
    ///
    /// ## 为什么不再用独立 ring buffer
    ///
    /// 原来这里只把事件塞进一个"最近 50 条"的内存环形缓冲，只有隐藏的开发者面板能看，
    /// 用户能贴出来的「运行日志」里一个字都没有 —— 让这两处数据各活各的，等于白记。
    /// 现在统一进 `Logger`：可搜索、可复制、可落盘。
    ///
    /// ## 哪些留、哪些丢（不是无脑全打）
    ///
    /// 日志规范（见 `logging.rs` 顶部）明确要求**不记高频循环**。这里的调用点里，
    /// `announce_recv` 每收一个节点广播一条（秒级）、`broadcast_sent` / `multicast_sent`
    /// 每 10s 一条 —— 全打进去会在几分钟内把 500 条内存 buffer 冲干净，真问题反而被淹没。
    /// 所以只把**有排查价值的异常/状态跃迁**落日志，纯心跳成功事件直接丢弃：
    ///
    /// | kind | 去留 |
    /// |---|---|
    /// | `discovery_started` | 留（info，一次性状态跃迁） |
    /// | `broadcast_error` 等 `*_error` | 留（warn） |
    /// | `hello_rejected` / `hello_mismatch` / `identity_key_conflict` | **丢** —— 见下 |
    /// | `announce_recv` / `*_sent` | **丢**（高频心跳，没有排查价值） |
    ///
    /// 后一类「丢」不是漏了：它们的**每一个调用点旁边都已经有一条更完整的 `logger.warn`**
    /// （`transport.rs` 的「拒绝未通过身份认证的 Hello: …」「握手身份不符：…」「握手验签失败：…」，
    /// 以及 `warn_key_conflict_once`）。在这里再打一遍只会让日志出现成对的近似重复行 ——
    /// 用户的诉求是「别单开一块，进日志里」，而这些本来就在日志里。
    pub fn push_diag_event(&self, kind: &str, detail: &str) {
        // 口径（丢弃 / 只进面板 / warn / info）全在 `logging::diag_delivery`：
        // 这里只负责按结论投递，别在这一层另写一份清单。
        let message = format!("diag/{kind}: {detail}");
        match crate::logging::diag_delivery(kind) {
            crate::logging::DiagDelivery::Dropped => {}
            // 成功心跳（`announce_verified` / `bc_directed`）：**面板仍可见，但不落盘** ——
            // 实测它们占一段 43 分钟会话日志的 97.5%，把 512 KiB 的留存压到 ~50 分钟。
            crate::logging::DiagDelivery::RingOnly => self.logger.ring_only("discovery", message),
            crate::logging::DiagDelivery::Warn => self.logger.warn("discovery", message),
            crate::logging::DiagDelivery::Info => self.logger.info("discovery", message),
        }
    }

    /// 启动节点表节流推送任务（合并高频更新，避免 IPC 风暴）。
    /// 返回句柄：交给 `worker_supervisor` 判活（R-05），别在这里丢弃。
    pub fn spawn_peer_emitter(state: &Arc<AppState>) -> tauri::async_runtime::JoinHandle<()> {
        let st = state.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                st.peers_notify.notified().await;
                // 合并窗口：窗口内的所有变更只触发一次推送
                tokio::time::sleep(Duration::from_millis(300)).await;
                if st.peers_dirty.swap(false, Ordering::SeqCst) {
                    st.emit_peers_now();
                }
            }
        })
    }

    /// 周期性重放单聊/群聊离线队列。
    ///
    /// A-17（2026-10-19）：`flush_outbox` 只在建链/Hello 触发，且 `try_send` 的错误被忽略；
    /// 多链路并发建链时那一窗口里没真正发出去的消息，会一直停在 `sending`/outbox 里，
    /// 直到下一次链路事件——实测 30s 内没有。这里每 5s 对**当前有链路**的 peer 重放一次；
    /// 收端按 `msg_id` 幂等去重，只有 Ack/GroupAck 才删行，所以重复发送不会重复入库/通知。
    /// 文件队列不在这里重放：它有自己的 attempts/退避与 5 次上限（`flush_pending_files`）。
    pub fn spawn_outbox_retrier(state: &Arc<AppState>) -> tauri::async_runtime::JoinHandle<()> {
        let st = state.clone();
        tauri::async_runtime::spawn(async move {
            // 跨跳补发的节拍（Block 2）。用**循环局部变量**而不是新的全局状态：
            // 这个 worker 只有一条任务，局部变量就是它自己的时钟。
            let mut next_relay_at =
                tokio::time::Instant::now() + Duration::from_secs(OUTBOX_RELAY_INTERVAL_SECS);
            loop {
                tokio::time::sleep(Duration::from_secs(OUTBOX_RETRY_SECS)).await;
                crate::network::file::flush_receipt_outbox(&st).await;
                let peers: Vec<String> = {
                    let links = st.links.lock().await;
                    links.keys().cloned().collect()
                };
                for peer in peers {
                    crate::network::transport::flush_outbox(&st, &peer).await;
                    crate::network::transport::flush_group_outbox(&st, &peer).await;
                    // 文件队列也必须**周期**补发（2026-10-22 e2e：14/27，红的全在异常/恢复路径）。
                    //
                    // 此前 `flush_pending_files` 只挂在"建链事件"上（Hello / 拨号成功 / BLE 连上），
                    // 于是对端重启、冻结、或目录只读恢复之后，`file_outbox` 里已入队的行**没有任何
                    // 东西**会再把它们送出去 —— 只能等下一次建链，或者等 30min 的
                    // `FILE_OUTBOX_FAIL_DEADLINE_MS` 判死。用户看到的就是"传了一半，重启后永远不动"。
                    //
                    // 与上面两条同频（5s）：队列空时只是一次 `list_outbox` 级的读，开销与
                    // `flush_outbox` 同一个量级；不能因为"怕 IO"再留一条只靠事件驱动的路。
                    crate::commands::flush_pending_files(&st, &peer).await;
                }

                // ---------------- Block 2：没有直连链路的 peer 也要补 ----------------
                //
                // 现场 RC-3：`send_message` 在无直连时只 `broadcast_gossip` **一次**；
                // 之后上面这段只遍历 `links`（直连对端），纯中继好友永远补不到，
                // 120s 后就被清扫器判死。这里按 outbox 行反查 peer（不再依赖 links），
                // 每 15s 一轮、只对**当前确实没有直连**的 peer 走网格定向重投。
                //
                // 为什么用局部时时钟门而不是每条消息计数：120s 的
                // `OUTBOX_FAIL_DEADLINE_MS` 恰好容纳 8 轮（15s×8），行一超时就由清扫器
                // 落终态；另存计数只会与那条时间线打架。
                //
                // 同一 peer 并发上限 = 1：这是一条顺序循环，`await` 完一个 peer 才下一个，
                // 不 spawn 子任务 —— 跨跳重投不会叠在同一行上。
                if tokio::time::Instant::now() >= next_relay_at {
                    next_relay_at = tokio::time::Instant::now()
                        + Duration::from_secs(OUTBOX_RELAY_INTERVAL_SECS);
                    let relay_peers = {
                        let dbc = st.db.lock().unwrap_or_else(|e| e.into_inner());
                        db::list_outbox_peers(&dbc)
                    };
                    match relay_peers {
                        Ok(peers) => {
                            for peer in peers {
                                crate::network::transport::flush_outbox_via_relay(&st, &peer).await;
                            }
                        }
                        Err(e) => st.logger.error(
                            "outbox",
                            format!(
                                "code=OUTBOX_RELAY_LIST_FAILED err={e} —— 本轮跨跳补发跳过（不猜 peer）"
                            ),
                        ),
                    }
                }
            }
        })
    }

    /// 周期性运行态快照：**这是"拖垮其它 WebView 应用"那类故障的现场取样器**。
    ///
    /// 没有它，用户说"开久了把别的程序也带崩了"时，我们手上只有崩溃那一刻的空文件：
    /// 无法回答窗口是不是在泄漏、链路/队列是不是在增长。这里每 5 分钟留一行**有界、脱敏**
    /// 的读数：WebView 窗口数/隐藏数、在线节点、连接数、sending 消息数、三张 outbox 行数。
    /// 只记数字与 label，不记消息正文、文件名、密钥或地址。
    ///
    /// 内存那一格（`mem_diag.rs`）从 2026-10-26 起**在同一行里**：工作集/私有提交量/
    /// 系统还能提交多少/GDI·USER 句柄/正在读的帧字节聚合。以前这里写的是"刻意不读 RSS"，
    /// 理由是要新增依赖或 fork 命令 —— 那条理由站不住（两个 crate 都在 Cargo.lock 里），
    /// 而它的后果是两次崩溃都指认不出吃内存的是谁。结构无界增长与内存无界增长是同一个问题的
    /// 两面，现在一行里同时能看。
    pub fn spawn_runtime_diag_reporter(
        state: &Arc<AppState>,
    ) -> tauri::async_runtime::JoinHandle<()> {
        let st = state.clone();
        tauri::async_runtime::spawn(async move {
            // 采样节拍：稳态 5 分钟一格；**危险水位时收到 60 秒**（2026-11-24 真机定标）。
            // 那一轮最后一格是 `avail_commit=569MiB`，之后 5 分钟内进程就没了 —— 5 分钟
            // 一格意味着"死前那段时间一条读数都没有"，下一轮只能判最笼统的 silent_kill。
            // 越接近死线，越要留下走势（这是被外部拿走那种死法唯一还查得到的证据）。
            let mut wait_secs = 0u64; // 首拍立即采（保持原来 interval 首 tick 立即的语义）
            loop {
                if wait_secs > 0 {
                    tokio::time::sleep(Duration::from_secs(wait_secs)).await;
                }
                // ★ 内存采样**所有档位都保留**：二档起只停"窗口/进程快照"那一段，不停这一路。
                //   它本来就有界（一格约 200 字节），而 RUNTIME_MEM / COMMIT_LOW /
                //   COMMIT_PRESSURE 是低内存与崩溃前唯一的走势证据 —— 二档把唯一证据停掉，
                //   等于在最需要它的时候把现场丢掉。
                let mem = crate::mem_diag::sample(false);
                crate::mem_diag::remember(&mem);
                // 压力判据两端同形：提交余量（Windows/Linux 口径）**或** 内核自报的压力等级
                // （macOS 口径，`kern.memorystatus_vm_pressure_level`）。只取一边会让另一端的
                // 判据永远不亮 —— 2026-12-06 之前 macOS 就一直是这种"绿着但不生效"的状态。
                let pressure_level = crate::mem_diag::platform_pressure_level();
                let low_water = crate::mem_diag::pressure_forecast(&mem, pressure_level);
                // 快线：系统还能提交的量真的低于阈值时，**当场**在现场文件里留一行。
                // 为什么不等 5 分钟那一格：10-21 那次的签名是"下一个 318 KB 都拿不到"，
                // 而临界的几分钟里没有任何留痕 ⇒ 回头看只有"崩了"。这条上界 = 每格一条
                // （跟着采样周期走，不会自己刷屏），读不到数值的平台永不点亮。
                // 每格都把同一行**也**写进不轮转的现场文件：`gosslan.log` 超 512 KiB 就转、
                // 而且只留一代 —— 10-16 那次就是几分钟把现场刷没了。而"崩之前那 20 分钟的走势"
                // 恰恰只有被外部拿走（没有 panic 钩子、没有分配失败钩子）那种死法还查得到的唯一证据。
                // 量是有界的：一格一行 ≈ 200 字节，每分钟一格 ⇒ 现场文件 2 MiB 上限约 35 天一整轮重开。
                crate::logging::crash_note(&format!(">>> code=RUNTIME_MEM {}", mem.line()));
                if crate::mem_diag::pressure_critical(&mem, pressure_level) {
                    st.logger
                        .warn("runtime", format!("code=COMMIT_PRESSURE {}", mem.line()));
                    crate::logging::crash_note(&format!(">>> code=COMMIT_PRESSURE {}", mem.line()));
                } else if low_water {
                    // 危险水位（<1GiB），但还没到 512MiB 那一档。**必须留痕**：真机那次
                    // 569MiB 因为"没到阈值"一条都没留，五分钟后进程消失、归因只能写"不知道"。
                    st.logger
                        .warn("runtime", format!("code=COMMIT_LOW {}", mem.line()));
                    crate::logging::crash_note(&format!(">>> code=COMMIT_LOW {}", mem.line()));
                }
                // 二档起只停这一段"窗口/进程快照"（枚举窗口、取计数、拼 labels 才是非必要开销）；
                // 恢复后下一拍自动接上。
                if crate::mem_shed::diagnostics_enabled() {
                    let windows: Vec<(String, bool)> = st
                        .app
                        .webview_windows()
                        .into_iter()
                        .map(|(label, win)| {
                            let visible = win.is_visible().unwrap_or(false);
                            (label, visible)
                        })
                        .collect();
                    let hidden = windows.iter().filter(|(_, visible)| !*visible).count();
                    let labels = windows
                        .iter()
                        .map(|(label, visible)| {
                            format!("{label}:{}", if *visible { "shown" } else { "hidden" })
                        })
                        .collect::<Vec<_>>()
                        .join(",");
                    let peer_count = st.peers.lock().unwrap_or_else(|e| e.into_inner()).len();
                    let link_count: usize = st
                        .links
                        .lock()
                        .await
                        .values()
                        .filter(|v| !v.is_empty())
                        .count();
                    let counts = st.runtime_counts();
                    let (sending, outbox, group_outbox, file_outbox) = (
                        counts.sending_msgs,
                        counts.outbox,
                        counts.group_outbox,
                        counts.file_outbox,
                    );
                    // 蓝牙台账降噪后（2026-11-04）稳态不再逐轮写日志 ⇒ "当时在不在扫、扫了多久"
                    // 必须由这一格携带：`ble_scan_age_ms` = 距上一轮扫描完成多少毫秒（明显大于
                    // 扫描间隔 ⇒ 当时已经停了/卡住了），`ble_scan_total/matched` = 最后一轮看到
                    // 多少广播、其中几个是本应用服务。读不到（没开蓝牙/从未扫过）写 `-`，不折 0。
                    #[cfg(feature = "bluetooth")]
                    let ble = {
                        let scan = st.ble_scan.lock().unwrap_or_else(|e| e.into_inner());
                        if scan.last_ts == 0 {
                            "ble_scan_age_ms=- ble_scan_total=- ble_scan_matched=-".to_string()
                        } else {
                            format!(
                                "ble_scan_age_ms={} ble_scan_total={} ble_scan_matched={}",
                                crate::db::now_ms().saturating_sub(scan.last_ts),
                                scan.total,
                                scan.matched
                            )
                        }
                    };
                    #[cfg(not(feature = "bluetooth"))]
                    let ble = "ble_scan_age_ms=- ble_scan_total=- ble_scan_matched=-".to_string();
                    st.logger.info(
                        "runtime",
                        format!(
                            "code=RUNTIME_SNAPSHOT windows={} hidden={hidden} labels=[{labels}] \
                             peers={peer_count} links={link_count} sending_msgs={sending} \
                             outbox={outbox} group_outbox={group_outbox} file_outbox={file_outbox} \
                             file_opens={} file_syncs={} {ble} {}",
                            windows.len(),
                            // 日志自身的 IO 自测读数（进程内累计）：与 `fs_usage` 同一窗口的
                            // open / fsync 次数直接对照，就能判"合批写"是否还生效。
                            st.logger.file_opens(),
                            st.logger.file_syncs(),
                            mem.line()
                        ),
                    );
                }
                // 危险水位永远 60 s 一格（不许被一档的翻倍节拍拖到 120 s）；
                // 正常水位才按档位缩放。
                wait_secs = if low_water {
                    COMMIT_LOW_DIAG_SECS
                } else {
                    crate::mem_shed::scale_diag_interval_secs(RUNTIME_DIAG_SECS)
                };
            }
        })
    }

    /// 队列与在途读数：全仓**唯一一份**取这几个计数的地方（10-22 审计 R-30）。
    ///
    /// 之前这组 SQL 只活在 `RUNTIME_SNAPSHOT` 那行日志里 ⇒ 界面零入口：
    /// 用户说"卡住了"的时候，没有任何自助办法区分「队列积压」「链路没了」「db 在排队」。
    /// 新命令 `get_runtime_diag` 与那行日志都读这一个方法 —— 抄第二份 SQL 就是
    /// 第二条会各自漂移的平行实现（本仓在 BLE 常量上为这个付过连续四版的学费）。
    ///
    /// 一次持 db 锁读完四条，不逐条抢锁；读失败返回 -1（"不知道"而不是"0 条积压"）。
    pub fn runtime_counts(&self) -> RuntimeCounts {
        let dbc = self.db.lock().unwrap_or_else(|e| e.into_inner());
        let one = |sql: &str| -> i64 { dbc.query_row(sql, [], |r| r.get(0)).unwrap_or(-1) };
        RuntimeCounts {
            sending_msgs: one("SELECT COUNT(*) FROM messages WHERE status = 'sending'"),
            outbox: one("SELECT COUNT(*) FROM outbox"),
            group_outbox: one("SELECT COUNT(*) FROM group_outbox WHERE status = 'pending'"),
            // 只数**还在干活**的行（闪退取证第 4 项）：cancelled / failed 是终态墓碑，
            // 留在表里只为可追溯；把它们算进"在途"会让读数永久虚高（真机：9 条
            // 早已取消的行被报成 file_outbox=9，与"卡住"无法区分）。
            file_outbox: one(
                "SELECT COUNT(*) FROM file_outbox WHERE status IN ('pending','sending')",
            ),
        }
    }

    /// 好友 device_id 集合 —— "是不是好友"这件事的唯一读出口。
    ///
    /// 为什么要有这个方法（审计 R-04）：超时清扫需要按好友豁免，而 `db::list_friends`
    /// 那份口径在 `get_pending_requests` 里已经有一份了。判据是同一个判断就必须收在同一个家，
    /// 否则两张"好友名单"会各自漂移；同时把 network 域对 persistence 的一次内联跨域引用
    /// 收回成 `state` 上的一次方法调用（领域依赖方向棘轮会盯着内联 `crate::` 的那条路）。
    ///
    /// 返回 `Option`：读不出来是 `None` 而**不是空集合** —— 空集合在调用方那儿读起来是
    /// "这台机器一个好友都没有"，会让清扫把好友的身份信任根一起打掉。
    pub fn friend_ids(&self) -> Option<std::collections::HashSet<String>> {
        let dbc = self.db.lock().unwrap_or_else(|e| e.into_inner());
        match db::list_friends(&dbc) {
            Ok(list) => Some(list.into_iter().map(|f| f.device_id).collect()),
            Err(_) => None,
        }
    }

    /// 周期性把 SQLite 锁观测摘要写进运行日志。
    ///
    /// `DbLock` 已经逐次量了 wait/hold，但 `take_summary()` 此前只有测试在读 ⇒ 现场
    /// 看不到"谁握了多久、排队多久"。这里做**唯一生产读者**（两个读者会互相吞计数）；
    /// 空窗口不产行，只有慢持锁（默认 ≥500ms）才 warn 一行，数字里不含 SQL/正文。
    pub fn spawn_db_hold_reporter(state: &Arc<AppState>) -> tauri::async_runtime::JoinHandle<()> {
        let st = state.clone();
        tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(DB_HOLD_REPORT_SECS)).await;
                // 三档停止非必要诊断定时器：慢持锁汇总不是收尾必需项。
                if crate::mem_shed::level() >= crate::mem_shed::LoadShedLevel::Tier3 {
                    continue;
                }
                let summary = st.db.take_summary();
                if let Some(line) =
                    crate::db_hold::summary_line(&summary, st.db.slow_threshold_ms())
                {
                    st.logger.warn("db", line.clone());
                    // 同一行留一份给界面读数（R-30 / D-16 的「DB 锁」那一节）。
                    // ⚠️ 这里必须是**唯一读者的下游**：诊断面板不许自己再 `take_summary()` ——
                    // 两个读者互相吞计数就是今天刚摘掉的那条（判据见 `db_hold.rs`）。
                    *st.db_hold_note.lock().unwrap_or_else(|e| e.into_inner()) = Some(line);
                }
            }
        })
    }

    /// tokio worker 心跳：一条 1s 一拍的常驻任务，把"这一拍实际晚了多久"写进原子量。
    ///
    /// 为什么需要它：主线程探针只看主线程，渲染层心跳只看 WebView。**worker 被同步活钉住**
    /// （持锁写盘、同步 SQLite、整份文件哈希）时这两条都可能正常，界面却是"点了没反应"，
    /// 而 CPU 很低 —— 阻塞不是自旋，CPU 读数看不出来。1s 一拍的定时器在 tokio 时钟上，
    /// worker 全被占住时这一拍必然整体后移，漂移就是最直接的证据。
    ///
    /// 开销：空闲时每秒一次 `Instant::now()` + 一次原子写（实测可忽略，见审计报告）。
    pub fn spawn_worker_lag_watcher(state: &Arc<AppState>) -> tauri::async_runtime::JoinHandle<()> {
        let st = state.clone();
        tauri::async_runtime::spawn(async move {
            let mut tick = tokio::time::interval(WORKER_LAG_TICK);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            tick.tick().await; // 第一拍是立即返回的，不参与漂移测量
            let mut expected = tokio::time::Instant::now() + WORKER_LAG_TICK;
            let mut last_note = tokio::time::Instant::now();
            loop {
                tick.tick().await;
                let now = tokio::time::Instant::now();
                let lag = now.saturating_duration_since(expected).as_millis() as i64;
                expected = now + WORKER_LAG_TICK;
                st.worker_lag_ms.store(lag.max(0), Ordering::Relaxed);
                if lag >= WORKER_LAG_WARN_MS as i64
                    && now.saturating_duration_since(last_note).as_secs() >= WORKER_LAG_NOTE_SECS
                {
                    last_note = now;
                    st.logger.warn(
                        "worker",
                        format!(
                            "code=WORKER_LAG lag_ms={lag} note=托克任务整体后移，\
                             worker 可能被同步活占住；HANG 现场会带同一读数"
                        ),
                    );
                }
            }
        })
    }
}

/// tokio worker 心跳周期。
const WORKER_LAG_TICK: Duration = Duration::from_secs(1);
/// 漂移超过这个值才留一行（低于它多半只是调度抖动）。
const WORKER_LAG_WARN_MS: u64 = 2_000;
/// 同一条告警的最小间隔。
const WORKER_LAG_NOTE_SECS: u64 = 30;

/// 锁观测摘要的周期（秒）。只在有慢持锁时产出一行，正常窗口零噪声。
const DB_HOLD_REPORT_SECS: u64 = 60;

/// 离线队列重放周期（秒），与心跳同量级；A-17。
const OUTBOX_RETRY_SECS: u64 = 5;

/// 跨跳补发（Block 2）的间隔：15s 一轮，120s 判死窗口里恰好 8 轮。
///
/// 为什么不是更短：每一轮都会 `broadcast_gossip`，三节点拓扑下即"发给所有邻居"；
/// 5s 一轮等于把一次重投放大成 24 次广播 —— 这正是要避开的广播风暴。
/// 为什么不是更长：120s 内少于 4 轮时，一次丢包就会让"在线但直连不通"的朋友
/// 错过整个窗口（现场那种网络里丢包是常态）。
const OUTBOX_RELAY_INTERVAL_SECS: u64 = 15;

/// 运行态快照周期（秒）。5 分钟一行，日志轮转上界（512 KiB）下可保留数天趋势。
const RUNTIME_DIAG_SECS: u64 = 300;

/// **危险水位**下的采样周期（秒）：1 分钟一格。
///
/// 只在 `mem_diag::under_commit_low` 为真（系统还能提交 < 1GiB）时启用。代价可控：
/// 一条 ≈ 200 字节，一分钟一格 ⇒ 现场文件（2 MiB 上限）约 4 小时才写满一整轮；
/// 收益是"死前那几分钟"有连续读数 —— 2026-11-24 Win-lhcz-f 那次 5 分钟一格，
/// 最后一个样本（569MiB）之后什么都没留下。
const COMMIT_LOW_DIAG_SECS: u64 = 60;

/// 队列与在途计数（见 `AppState::runtime_counts`）。
///
/// 字段名与前端 `RuntimeDiag` 一一对应（serde 转 camelCase）—— 快照类结构体的口径
/// 一直靠"逐字对应"这条约定，改字段必须同批改 `src/types.ts`，否则界面读到 `undefined`。
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeCounts {
    pub sending_msgs: i64,
    pub outbox: i64,
    pub group_outbox: i64,
    pub file_outbox: i64,
}

/// 解析多开实例号：优先 `--instance N` / `-i N` 启动参数，其次 `GOSSLAN_INSTANCE` 环境变量。
/// 返回 0 表示默认单实例。
pub(crate) fn instance_id() -> u32 {
    let args: Vec<String> = std::env::args().collect();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--instance" || a == "-i" {
            if let Some(v) = it.next().and_then(|s| s.parse::<u32>().ok()) {
                return v;
            }
        }
    }
    std::env::var("GOSSLAN_INSTANCE")
        .ok()
        .and_then(|s| s.parse::<u32>().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{
        load_or_create_identity, resolve_device_id, resolve_is_zh, restore_pending_is_trustworthy,
        StartupError, UI_LANG_EN, UI_LANG_UNKNOWN, UI_LANG_ZH,
    };
    use crate::logging::Logger;
    use rusqlite::Connection;

    /// 不读日志内容的用例共用这一份（与 `network/file_tests.rs` 同形，只是目录名不同）。
    fn throwaway_logger() -> &'static Logger {
        static L: std::sync::OnceLock<Logger> = std::sync::OnceLock::new();
        L.get_or_init(|| {
            let dir = std::env::temp_dir()
                .join(format!("gosslan-state-throwaway-{}", std::process::id()));
            Logger::new(dir, "t-state-throwaway", "[dev:test]".to_string())
        })
    }

    /// 界面语言判定的优先级：**显式偏好 > 前端推来的解析结果 > 环境变量兜底**。
    ///
    /// 为什么必须钉住（用户 2026-09-16 实测「加群的提示怎么是英文？」）：
    /// 「跟随系统」的解析规则（`navigator.language`）只在前端有一份，而后端的兜底在
    /// Windows 上恒为「否」—— 少了中间那一层，中文用户在默认设置下会看到英文的系统消息
    /// （群成员变更 / 文件下载 / 托盘提示 / 窗口标题），而界面本身是中文。
    #[test]
    fn ui_language_prefers_preference_then_frontend_hint_then_env() {
        // ① 显式偏好最高：不受前端与系统影响
        assert!(resolve_is_zh(Some("zh-CN"), Some(false), false));
        assert!(!resolve_is_zh(Some("en-US"), Some(true), true));
        // ② 「跟随系统」：前端推来的结果说了算（环境兜底在 Windows 上是错的，不能盖过它）
        assert!(resolve_is_zh(Some("system"), Some(true), false));
        assert!(!resolve_is_zh(Some("system"), Some(false), true));
        // ③ 前端还没推过：才用环境变量兜底
        assert!(resolve_is_zh(None, None, true));
        assert!(!resolve_is_zh(None, None, false));
        // ④ 历史脏值一律按「跟随系统」处理（与前端 isLanguagePreference 同口径）
        assert!(resolve_is_zh(Some("fr-FR"), Some(true), false));
        assert!(!resolve_is_zh(Some(""), None, false));
    }

    /// 三态编码不许撞车（0 是"还没推过"的哨兵，不能被当成某种语言）。
    #[test]
    fn ui_language_hint_states_are_distinct() {
        assert_ne!(UI_LANG_UNKNOWN, UI_LANG_ZH);
        assert_ne!(UI_LANG_UNKNOWN, UI_LANG_EN);
        assert_ne!(UI_LANG_ZH, UI_LANG_EN);
    }

    /// `message-received` 实际投递出去的那份 JSON：**记录逐项都还在**（前端整条时间线靠它渲染，
    /// flatten 写错会静默丢字段），并且多出一个 `mention_ids`。
    ///
    /// 为什么值得单独钉：这条形状只被 `network/transport/gossip.rs` 一处用到，前端又是按
    /// 属性名读的 —— 名字漂了（`mention_ids` vs `mentions`）两侧都不会报错，表现是
    /// 「@ 了我不亮」，正是本格修的那类"判不到根"的缺陷。
    /// B5：本机即时事件必须扁平保留记录字段并附带 `delivery=live`；backfill 常量同形。
    /// 该字段只存在于本机 event JSON，不落库/不进协议。
    #[test]
    fn delivered_message_event_flattens_record_and_carries_delivery_only_in_event_json() {
        use super::{
            DeliveredMessageEvent, MessageRecord, MESSAGE_DELIVERY_BACKFILL, MESSAGE_DELIVERY_LIVE,
        };
        let rec = MessageRecord {
            fail_code: None,
            id: 9,
            msg_id: "m2".to_string(),
            conv_id: "group:g1".to_string(),
            sender_id: "dev-a".to_string(),
            receiver_id: "g1".to_string(),
            kind: "todo_update".to_string(),
            content: "{}".to_string(),
            ts: 123,
            seq: 7,
            status: "delivered".to_string(),
            mention_targets: None,
            local_id: None,
        };
        for delivery in [MESSAGE_DELIVERY_LIVE, MESSAGE_DELIVERY_BACKFILL] {
            let v = serde_json::to_value(DeliveredMessageEvent {
                record: &rec,
                delivery,
                origin_ts: None,
            })
            .unwrap();
            assert_eq!(v.get("msg_id").and_then(|x| x.as_str()), Some("m2"));
            assert_eq!(v.get("seq").and_then(|x| x.as_i64()), Some(7));
            assert_eq!(v.get("delivery").and_then(|x| x.as_str()), Some(delivery));
        }
        assert_ne!(MESSAGE_DELIVERY_LIVE, MESSAGE_DELIVERY_BACKFILL);
    }

    /// B5 发射点审计：本机即时 7 处带 `MESSAGE_DELIVERY_LIVE`；6 处入站路径混合实时与 outbox 补发
    /// （同一 wire 帧无来源位）按约定保留现状（无 delivery，走前端旧回退）；
    /// 群历史补拉只落库 + 发 `group-history-progress`，不 emit `message-received`。
    #[test]
    fn message_received_emit_sites_are_audited_for_delivery_classification() {
        let live_sources = [
            include_str!("commands/bots.rs"),
            include_str!("commands/files.rs"),
            include_str!("commands/group_announcements.rs"),
            include_str!("commands/share.rs"),
            include_str!("commands/window.rs"),
            include_str!("network/file/send.rs"),
        ];
        let mut live_emits = 0usize;
        for src in live_sources {
            let count = src.matches("MESSAGE_DELIVERY_LIVE").count();
            live_emits += count;
            assert!(count > 0, "本机即时路径必须带 MESSAGE_DELIVERY_LIVE");
        }
        assert_eq!(live_emits, 7, "本机即时 message-received 发射点应为 7 处");

        // B5（2026-12-15，ADR-0027）：聊天两条入站路径已有显式来源位（不靠猜）；
        // handle_messaging 读直连帧 delivery_origin 映射 delivery，gossip 用信经验签后的来源位。
        let hm = include_str!("network/transport/handle_messaging.rs");
        assert!(
            hm.contains("delivery_origin") && hm.contains("DeliveredMessageEvent"),
            "直连接收入口必须消费 ChatMessage.delivery_origin 并映射为事件 delivery"
        );
        let gs = include_str!("network/transport/gossip.rs");
        assert!(
            gs.contains("trusted_delivery_label") && gs.contains("delivery: delivery_label"),
            "gossip 入口必须用信经验签后的可信来源位写 IncomingMessage.delivery"
        );
        // 文件传输三路径不进入任务通知陈旧门：保持旧口径（不带来源位），不得擅打 live/backfill。
        let legacy_file_sources = [
            include_str!("network/transport/group_file.rs"),
            include_str!("network/transport/handle_file.rs"),
            include_str!("network/transport/relay_file.rs"),
        ];
        let mut legacy_emits = 0usize;
        for src in legacy_file_sources {
            legacy_emits += src.matches("emit(\"message-received\"").count()
                + if src.contains("\"message-received\"")
                    && !src.contains("emit(\"message-received\"")
                {
                    1
                } else {
                    0
                };
            assert!(
                !src.contains("DeliveredMessageEvent") && !src.contains("delivery_origin"),
                "文件传输路径不带 B5 来源位（保持旧口径）"
            );
        }
        assert!(
            legacy_emits >= 3,
            "文件传输入站发射点审计数量异常：{legacy_emits}"
        );

        let hist = include_str!("network/group_history.rs");
        assert!(hist.contains("GROUP_HISTORY_EVENT"));
        assert!(
            !hist.contains("\"message-received\""),
            "历史补拉不应 emit message-received"
        );
    }

    #[test]
    fn incoming_message_flattens_the_record_and_carries_three_state_mentions() {
        use super::{IncomingMessage, MessageRecord};
        let rec = MessageRecord {
            fail_code: None,
            id: 7,
            msg_id: "m1".to_string(),
            conv_id: "group:g1".to_string(),
            sender_id: "dev-a".to_string(),
            receiver_id: "g1".to_string(),
            kind: "text".to_string(),
            content: "@周工 看下".to_string(),
            ts: 10,
            seq: 11,
            status: "delivered".to_string(),
            mention_targets: None,
            local_id: None,
        };
        let ids = vec!["dev-b".to_string()];
        let with: serde_json::Value = serde_json::to_value(IncomingMessage {
            delivery: None,
            origin_ts: None,
            record: &rec,
            mention_ids: Some(&ids),
            mention_targets: None,
        })
        .unwrap();
        assert_eq!(with.get("msg_id").and_then(|v| v.as_str()), Some("m1"));
        assert_eq!(with.get("seq").and_then(|v| v.as_i64()), Some(11));
        assert_eq!(
            with.get("status").and_then(|v| v.as_str()),
            Some("delivered")
        );
        assert_eq!(with.get("mention_ids"), Some(&serde_json::json!(["dev-b"])));
        // None ⇒ `null` 而不是把键省掉：前端两种都当"不知道"，但这条要写在类型上，
        // 键在不在不该靠序列化器的默认行为猜。
        let none: serde_json::Value = serde_json::to_value(IncomingMessage {
            delivery: None,
            origin_ts: None,
            record: &rec,
            mention_ids: None,
            mention_targets: None,
        })
        .unwrap();
        assert_eq!(none.get("mention_ids"), Some(&serde_json::Value::Null));
        assert_eq!(
            none.get("content").and_then(|v| v.as_str()),
            Some("@周工 看下")
        );
    }

    // ---------------- 身份加载安全边界（2026-10-20 P0 回归） ----------------

    fn settings_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL DEFAULT '')",
        )
        .unwrap();
        conn
    }

    fn secret(conn: &Connection, key: &str) -> Option<String> {
        crate::db::get_setting_checked(conn, key).unwrap()
    }

    /// 正控：空库首次安装只生成一次；第二次加载必须拿回**同一套**密钥。
    #[test]
    fn first_install_generates_identity_once_and_later_loads_the_same_keys() {
        let conn = settings_db();
        let (id, generated) = load_or_create_identity(&conn, false).unwrap();
        assert!(generated, "空库首次安装应当生成身份");
        assert!(secret(&conn, "x25519_secret").is_some());
        assert!(secret(&conn, "ed25519_secret").is_some());

        let (again, generated_again) = load_or_create_identity(&conn, true).unwrap();
        assert!(!generated_again, "已有密钥时必须走持久化加载");
        assert_eq!(id.x25519_secret_b64(), again.x25519_secret_b64());
        // INV-P18 之后字段私有：用**签名能力交出的公钥**证明"加载回来的是同一把私钥"
        // （公钥由私钥派生，字节相等 ⇔ 同一把钥；而且这条断言只看对外可见的那一面）。
        assert_eq!(id.ed25519_public_b64(), again.ed25519_public_b64());
    }

    /// TST-08：**重启不换身份** —— 设备标识只在首启生成一次，此后只认库里的值。
    ///
    /// 审计盘出：设备侧那几条用例全在"生成"这一侧，没有一条以自己名字断言"第二次启动
    /// 拿到同一个 id"。判据直接调启动时用的决议函数（`resolve_device_id`），五格钉死：
    ///  ① 空库 ⇒ 生成并入册；**同一个库再决议一次（= 重启）⇒ 原值**；
    ///  ② 库里的值被改过 ⇒ 返回改后的那个（证明它读库，而不是按机器属性重算）；
    ///  ③ 已有安装但库里没有 ⇒ 拒启（`DeviceIdMissing`），且不许偷偷写一个新标识；
    ///  ④ 读库失败 ⇒ 拒启（`DeviceIdRead`）；
    ///  ⑤ 历史 `dev-` 前缀 ⇒ 就地剥掉**并写回**（"只认持久化值"不等于"只读不写"）。
    #[test]
    fn device_id_is_persisted_once_and_never_rederived_on_restart() {
        let logger = throwaway_logger();

        // ① 首启生成，重启原样拿回
        let conn = settings_db();
        let first = resolve_device_id(&conn, false, logger).expect("空库首次必须生成");
        assert!(
            first.starts_with(crate::device::DEVICE_ID_PREFIX),
            "生成的 id 必须带统一前缀：{first}"
        );
        assert_eq!(
            first.len(),
            crate::device::DEVICE_ID_LEN,
            "id 形状（前缀 + 13 位 hex）是界面与排序规则的契约：{first}"
        );
        assert_eq!(
            secret(&conn, "device_id").as_deref(),
            Some(first.as_str()),
            "生成后必须立刻入库 —— 否则下一次启动会再生成一个"
        );
        assert_eq!(
            resolve_device_id(&conn, false, logger).expect("重启读取不许失败"),
            first,
            "重启后换了设备标识 ⇒ 好友会看到一个陌生人（旧 id 的会话与密钥绑定全部对不上）"
        );

        // ② 读的是库，不是机器属性：把库里的值改掉，返回值必须跟着变
        crate::db::set_setting(&conn, "device_id", "gosslan-keepme01").unwrap();
        assert_eq!(
            resolve_device_id(&conn, true, logger).unwrap(),
            "gosslan-keepme01",
            "库里已有的值被无视 ⇒ 这台设备每次启动都会被当成新设备"
        );

        // ③ 已有安装却没有值 ⇒ 拒启，且不许写进一个新标识
        let missing = settings_db();
        match resolve_device_id(&missing, true, logger) {
            Err(StartupError::DeviceIdMissing) => {}
            Ok(id) => panic!("已有安装缺少 device_id 时必须拒启，实得 Ok({id})"),
            Err(e) => panic!("必须报 DeviceIdMissing，实得 {e:?}"),
        }
        assert!(
            secret(&missing, "device_id").is_none(),
            "拒启路径不许偷偷写入新标识（那等于换了个身份继续跑）"
        );

        // ④ 读库失败 ⇒ 拒启（把表拿掉制造一次真读错）
        let unreadable = settings_db();
        unreadable.execute_batch("DROP TABLE settings").unwrap();
        match resolve_device_id(&unreadable, false, logger) {
            Err(StartupError::DeviceIdRead { .. }) => {}
            Ok(id) => panic!("读库失败时必须拒启，实得 Ok({id})"),
            Err(e) => panic!("必须报 DeviceIdRead，实得 {e:?}"),
        }

        // ⑤ 历史 `dev-` 前缀：剥掉并写回（否则每次启动都要再迁一遍）
        let legacy = settings_db();
        crate::db::set_setting(&legacy, "device_id", "dev-gosslan-legacy001").unwrap();
        assert_eq!(
            resolve_device_id(&legacy, true, logger).unwrap(),
            "gosslan-legacy001",
            "废弃的 dev- 前缀必须就地剥掉"
        );
        assert_eq!(
            secret(&legacy, "device_id").as_deref(),
            Some("gosslan-legacy001"),
            "迁移必须写回库里"
        );
    }

    /// **核心回归**：已有安装 + 密钥缺失/只有一条 ⇒ 中止，且一个字节都不写。
    #[test]
    fn existing_install_never_regenerates_missing_or_partial_keys() {
        let none = settings_db();
        match load_or_create_identity(&none, true) {
            Err(StartupError::IdentityIncomplete { .. }) => {}
            Ok(_) => panic!("两条密钥都缺失时必须中止，实得 Ok"),
            Err(e) => panic!("两条密钥都缺失时必须中止，实得 {e:?}"),
        }
        assert_eq!(secret(&none, "x25519_secret"), None, "不许偷偷写入新密钥");
        assert_eq!(secret(&none, "ed25519_secret"), None);

        let partial = settings_db();
        crate::db::set_setting(&partial, "x25519_secret", "kept-x").unwrap();
        match load_or_create_identity(&partial, true) {
            Err(StartupError::IdentityIncomplete { .. }) => {}
            Ok(_) => panic!("只有一条密钥时必须中止，实得 Ok"),
            Err(e) => panic!("只有一条密钥时必须中止，实得 {e:?}"),
        }
        assert_eq!(
            secret(&partial, "x25519_secret"),
            Some("kept-x".to_string()),
            "残缺时必须保留原件，不许覆盖"
        );
        assert_eq!(secret(&partial, "ed25519_secret"), None);
    }

    /// 密钥损坏 ⇒ 中止且保留原值；绝不用新身份覆盖（否则好友绑定与历史密文永久失配）。
    #[test]
    fn corrupt_keys_abort_without_overwriting_them() {
        let conn = settings_db();
        crate::db::set_setting(&conn, "x25519_secret", "not-base64!!").unwrap();
        crate::db::set_setting(&conn, "ed25519_secret", "also-bad!!").unwrap();
        match load_or_create_identity(&conn, true) {
            Err(StartupError::IdentityCorrupt) => {}
            Ok(_) => panic!("损坏密钥必须报 IdentityCorrupt，实得 Ok"),
            Err(e) => panic!("损坏密钥必须报 IdentityCorrupt，实得 {e:?}"),
        }
        assert_eq!(
            secret(&conn, "x25519_secret"),
            Some("not-base64!!".to_string())
        );
        assert_eq!(
            secret(&conn, "ed25519_secret"),
            Some("also-bad!!".to_string())
        );
    }

    /// 读库失败（没有 settings 表）必须报 `IdentityRead`，**不是**"键不存在 ⇒ 生成新身份"。
    /// 这条就是旧实现最致命的那个折返点，用真实 SQL 错误钉住。
    #[test]
    fn read_failure_is_not_mistaken_for_a_first_install() {
        let broken = Connection::open_in_memory().unwrap();
        match load_or_create_identity(&broken, true) {
            Err(StartupError::IdentityRead { .. }) => {}
            Ok(_) => panic!("读库失败必须报 IdentityRead，实得 Ok"),
            Err(e) => panic!("读库失败必须报 IdentityRead，实得 {e:?}"),
        }
        // 即便 existing_install=false（例如文件刚被创建但读不了），也不许把读失败当首次安装
        match load_or_create_identity(&broken, false) {
            Err(StartupError::IdentityRead { .. }) => {}
            Ok(_) => panic!("读库失败在首次安装分支同样必须中止，实得 Ok"),
            Err(e) => panic!("读库失败在首次安装分支同样必须中止，实得 {e:?}"),
        }
    }

    /// 新密钥写不进库 ⇒ 中止，不许"内存里先用一套、下次启动再换一套"。
    #[test]
    fn persist_failure_aborts_instead_of_running_with_an_ephemeral_identity() {
        let conn = settings_db();
        conn.execute_batch(
            "CREATE TRIGGER block_secret_write BEFORE INSERT ON settings
             BEGIN SELECT RAISE(ABORT, 'simulated io failure'); END;",
        )
        .unwrap();
        match load_or_create_identity(&conn, false) {
            Err(StartupError::IdentityPersist { .. }) => {}
            Ok(_) => panic!("写入失败必须中止，实得 Ok"),
            Err(e) => panic!("写入失败必须中止，实得 {e:?}"),
        }
        let n: i64 = conn
            .query_row("SELECT COUNT(*) FROM settings", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 0, "失败后不许留下半套密钥");
    }

    /// 文件级判据：**已有安装 + 身份损坏 ⇒ 数据库文件逐字节不变**。
    ///
    /// 上面几条证明的是"设置表里还是原值"；这一条直接对**磁盘上的真实库**取 SHA-256。
    /// 为什么值得单独一条：失败路径里除密钥之外还有别的写（孤儿 sending 落终态、文件队列
    /// 重置、昵称/设备标识迁移），值级断言看不见那些；而哈希能证明这次失败**一个字节都没动**。
    /// 用的是真实 `db::init`（真 schema + WAL），不是内存库。
    #[test]
    fn identity_failure_leaves_the_database_file_byte_for_byte_unchanged() {
        use sha2::{Digest, Sha256};
        let dir = std::env::temp_dir().join(format!(
            "gosslan-identity-hash-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gosslan.db");
        {
            let conn = crate::db::init(&path).unwrap();
            crate::db::set_setting(&conn, "device_id", "gosslan-keepme01").unwrap();
            crate::db::set_setting(&conn, "x25519_secret", "not-base64!!").unwrap();
            crate::db::set_setting(&conn, "ed25519_secret", "also-bad!!").unwrap();
        } // 关闭连接 ⇒ 收尾 checkpoint 在这一行结束前完成（哈希在它之后取）
        let digest = |p: &std::path::Path| -> String {
            let bytes = std::fs::read(p).unwrap();
            let mut h = Sha256::new();
            h.update(&bytes);
            format!("{:x}", h.finalize())
        };
        let before = digest(&path);
        {
            let conn = Connection::open(&path).unwrap();
            match load_or_create_identity(&conn, true) {
                Err(StartupError::IdentityCorrupt) => {}
                Ok(_) => panic!("损坏密钥必须中止，实得 Ok"),
                Err(e) => panic!("损坏密钥必须报 IdentityCorrupt，实得 {e:?}"),
            }
        }
        assert_eq!(
            digest(&path),
            before,
            "身份加载失败后数据库文件被改写了 —— 这类改动正是「崩溃后变成新用户」的起点"
        );
        // 自证：哈希必须能看见一次**真实写入**，否则上面那条在"根本没读到文件"时也会绿
        // （这就是判据自等：一个永远相等的比较等于没断言）。
        {
            let conn = Connection::open(&path).unwrap();
            crate::db::set_setting(&conn, "device_id", "gosslan-changed").unwrap();
        }
        assert_ne!(
            digest(&path),
            before,
            "哈希看不见一次真实写入 ⇒ 上面那条『逐字节不变』是空转"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 用户提示必须写清"没有生成/覆盖"与错误码，且路径可操作。
    #[test]
    fn startup_error_message_is_actionable_and_names_the_code() {
        let msg = StartupError::IdentityCorrupt.user_message(std::path::Path::new("/data/gosslan"));
        assert!(msg.contains("IDENTITY_CORRUPT"), "{msg}");
        assert!(msg.contains("没有覆盖旧密钥"), "{msg}");
        // ⚠️ 路径分隔符必须**按平台算**（2026-10-21 CI 抓到的真实跨平台红）：
        // 消息里那段是用 `Path::join("logs")` 拼的（Windows 上是 `\logs`），
        // 而断言写死了 POSIX 形状 ⇒ 只有 Windows 那一腿红，本机永远绿。
        // 断言必须用**同一个拼法**，否则这条判据在 Windows 上是假红。
        let logs_dir = std::path::Path::new("/data/gosslan").join("logs");
        assert!(
            msg.contains(&logs_dir.to_string_lossy().to_string()),
            "{msg}"
        );
    }

    /// 启动段换库的闸门（2026-11-21，J1-4b 的补丁）。
    ///
    /// 这条用例守的是**数据安全**而不是格式：`AppState::init` 只要看到
    /// `*.restore-pending` 就换库，所以「存在」必须等价于「可信」。三个分支分别对应
    /// 三种真实来路 —— 正常备份、被截断/写坏的文件、以及比本机新的 schema。
    #[test]
    fn restore_pending_gate_rejects_untrusted_files() {
        let dir = std::env::temp_dir().join(format!(
            "gosslan-restore-gate-{}-{}",
            std::process::id(),
            crate::db::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        // ① 正常库：user_version 与本机一致 ⇒ 放行
        let ok = dir.join("ok.db");
        {
            let c = Connection::open(&ok).unwrap();
            c.pragma_update(None, "user_version", crate::db::DB_VERSION as i64)
                .unwrap();
            c.execute_batch("CREATE TABLE t (a INTEGER);").unwrap();
        }
        assert!(
            restore_pending_is_trustworthy(&ok).is_ok(),
            "正常备份必须放行，否则用户永远恢复不了"
        );

        // ② 截断/垃圾文件：以前这条路径会让下次启动拿它盖掉主库
        let junk = dir.join("junk.db");
        std::fs::write(&junk, b"this is not a sqlite database at all").unwrap();
        assert!(
            restore_pending_is_trustworthy(&junk).is_err(),
            "不是库的文件绝不能当成能恢复的备份"
        );

        // ③ 比本机新的 schema：降级安装时打开会写坏，必须先拒
        let newer = dir.join("newer.db");
        {
            let c = Connection::open(&newer).unwrap();
            c.pragma_update(None, "user_version", crate::db::DB_VERSION as i64 + 1)
                .unwrap();
        }
        let why = restore_pending_is_trustworthy(&newer).unwrap_err();
        assert!(
            why.contains("比本机程序"),
            "拒绝理由要能指认是版本问题，实际：{why}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod content_pull_tests {
    use super::{prune_content_pull, CONTENT_PULL_MAX, CONTENT_PULL_TTL_MS};
    use std::collections::HashMap;

    /// 补拉表的两道闸都得有凭据：TTL 老化与超限剔除。
    /// 「我确实要过这份内容」这个事实**不该永久有效** —— 永久有效会把对端后来主动重发的
    /// 同一份内容也当成回程而吞掉（这是本方案唯一的假阴性，所以它必须有到期）。
    #[test]
    fn content_pull_entries_age_out_and_are_capped() {
        let now = 1_000_000_i64;
        let mut m: HashMap<String, i64> = HashMap::new();
        m.insert("fresh".to_string(), now);
        m.insert("edge".to_string(), now - CONTENT_PULL_TTL_MS);
        m.insert("stale".to_string(), now - CONTENT_PULL_TTL_MS - 1);
        prune_content_pull(&mut m, now);
        assert!(m.contains_key("fresh"), "没到期的条目被丢了");
        assert!(
            m.contains_key("edge"),
            "恰好等于 TTL 的边界该保留（口径是 `<=`）"
        );
        assert!(
            !m.contains_key("stale"),
            "过期的补拉登记必须被清掉，不然这表只增不减"
        );

        // 上限：塞满之后按"最旧先丢"，被丢的必须是最不可能还在飞行中的那几条
        let mut full: HashMap<String, i64> = HashMap::new();
        for i in 0..(CONTENT_PULL_MAX + 5) {
            full.insert(format!("cid-{i}"), now + i as i64);
        }
        prune_content_pull(&mut full, now + 10_000);
        assert_eq!(full.len(), CONTENT_PULL_MAX, "超限时必须回到上限");
        assert!(!full.contains_key("cid-0"), "最先被丢的应当是最旧的那条");
        assert!(full.contains_key(&format!("cid-{}", CONTENT_PULL_MAX + 4)));
    }

    /// **接线判据**：三个发送点 + 两个接收点必须都在，且 `file-done` 与 `FileCompleteAck` 不许被 `refold` 门罩住。
    ///
    /// 为什么单独钉这个：`is_content_pull_transfer` 的单元测试只能证明表读写对，
    /// 证明不了"落卡片那一臂真的问了它"。而把 ack 一起跳过会更糟 ——
    /// 服务侧会把这一单判成未确认并重发/换轮次（`file_epochs`），比多一张卡严重得多。
    ///
    /// ⚠️ 发送点数成 **3** 而不是 2 是有来历的：第一版只接了界面那两条（`request_content` /
    /// `request_content_by_cid`），漏了 `retry_incomplete_content` 这条**心跳自动重投**的路 ——
    /// 而用户实报的那一格走的正是自动那条。分母按"谁会发出 ContentRequest"数，不按手抄清单数。
    #[test]
    fn content_pull_wiring_is_pinned_at_every_call_site() {
        let send = include_str!("commands/files.rs");
        let recv = include_str!("network/transport/handle_file.rs");
        let auto = include_str!("network/transport.rs");

        // ①② 两个手点入口都登记 cid（`request_content` 与 `request_content_by_cid`，msg 构造逐字相同）
        assert_eq!(
            send.matches("s.note_content_pull_cid(&cid);").count(),
            2,
            "两个补拉入口都要登记；只接一半 ⇒ 另一条路继续往私聊塞卡"
        );
        // ③ 自动补拉那条（心跳/建链驱动的 `retry_incomplete_content`）
        assert_eq!(
            auto.matches("state.note_content_pull_cid(&rec.cid);")
                .count(),
            1,
            "自动重投同样要登记：它才是用户实报那格的来源"
        );

        // ③ FileOffer 臂：cid 只在这一臂拿得到（`FileDone` 帧不带）
        assert_eq!(
            recv.matches("state.is_content_pull_cid(&file_sha256)")
                .count(),
            1,
            "Offer 那一臂必须认一次 cid"
        );
        assert_eq!(
            recv.matches("state.note_content_pull_transfer(&transfer_id)")
                .count(),
            1,
            "认出之后必须把这条传输号登记下来"
        );

        // ④ 落库臂：先算 refold，再用两道门分别挡掉 卡片落库+预览未读 / 前端新消息事件
        assert_eq!(
            recv.matches("let refold = state.is_content_pull_transfer(&transfer_id);")
                .count(),
            1
        );
        // 2026-12-03（F4 收敛）：门从**三道**变成**两道** —— 「卡片落库」与「预览/未读」
        // 现在落进同一个事务，于是合并成同一个 `if !refold` 块；「前端新消息事件」仍是另一道。
        // 保护意图一字未减（refold 仍要同时挡住落库、预览未读、前端气泡），
        // 只是「挡落库」与「挡预览未读」从两段代码变成了一段 —— 下面那条断言钉住它们没分开。
        assert_eq!(
            recv.matches("if !refold {").count(),
            2,
            "两道 `if !refold` 缺一不可：① 卡片落库 + 会话预览/未读（F4 收敛后同一事务，合在一个门里）② 前端新消息事件。只挡落库的话，预览与未读仍会 +1、前端还会画气泡"
        );
        // 反证：落库那一臂必须**同时**含落库调用与投影 —— 少一样就等于把门拆开了。
        {
            const GATE: &str = "if !refold {";
            let start = recv.find(GATE).expect("落库那一臂不见了");
            // 从**第一个门的内部**找第二个门：直接 `&recv[start..].find(GATE)` 会命中 index 0，
            // 切出空串（这条断言就会永远失败）。必须跳过第一个门本身。
            let rest = &recv[start + GATE.len()..];
            let end = rest.find(GATE).unwrap_or(rest.len());
            let arm = &rest[..end];
            assert!(
                arm.contains("persist_message_and_project"),
                "落库那一臂必须走消息落库单入口（落库 + 投影同一事务）"
            );
            assert!(
                arm.contains("ConversationProjection::"),
                "落库那一臂必须同时带会话投影 —— 少了它，refold 挡不住预览/未读 +1"
            );
        }

        // 反控：ack 与 file-done 不在门里 —— 各只有一处，且都紧跟在 `if !refold` 之外
        assert_eq!(
            recv.matches("\"file-done\"").count(),
            1,
            "`file-done` 事件必须照发（前端靠它填任务卡上的缩略图）"
        );
        assert!(
            recv.contains("Message::FileCompleteAck {\n                            transfer_id: transfer_id.clone(),\n                            success: true,"),
            "成功 ack 必须照发：漏了它，服务侧把这单判成未确认并重发/换轮次"
        );
    }
}

#[cfg(test)]
mod restore_swap_tests {
    use super::*;

    // ---------------- 恢复换库（启动段唯一会动主库的代码，2026-11-24 补判据） ----------------

    /// 换库：现库（含 -wal/-shm）→ `.pre-restore-*.bak`，pending 顶成主库。
    /// 用户 2026-11-24 的验收口径是「按导出的文件完全恢复」——这一步就是最后一公里：
    /// 换完之后主库必须**就是**备份里那份（不行就得把旧库原样还回去）。
    #[test]
    fn swap_in_pending_replaces_db_and_keeps_old_as_bak() {
        let dir = std::env::temp_dir().join(format!(
            "gosslan-swap-{}-{}",
            std::process::id(),
            crate::db::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("gosslan.db");
        let pending = dir.join("gosslan.restore-pending");
        // 旧库 + 伴生文件（WAL 未 checkpoint 的真实现场就是这三件）
        std::fs::write(&db, b"OLD-DB").unwrap();
        std::fs::write(dir.join("gosslan.db-wal"), b"OLD-WAL").unwrap();
        std::fs::write(dir.join("gosslan.db-shm"), b"OLD-SHM").unwrap();
        std::fs::write(&pending, b"RESTORED-DB").unwrap();

        let bak = swap_in_pending_restore(&db, &pending).expect("换库不许失败");

        assert_eq!(
            std::fs::read(&db).unwrap(),
            b"RESTORED-DB",
            "主库不是备份里那份 ⇒ 「完全恢复」不成立"
        );
        assert!(!pending.exists(), "pending 应已被顶掉");
        assert_eq!(
            std::fs::read(&bak).unwrap(),
            b"OLD-DB",
            "旧库必须留 .bak（回滚用）"
        );
        assert_eq!(
            std::fs::read(bak.with_extension("bak-wal")).unwrap_or_default(),
            b"OLD-WAL"
        );
        assert_eq!(
            std::fs::read(bak.with_extension("bak-shm")).unwrap_or_default(),
            b"OLD-SHM"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 版本闸：比本机新的备份**必须拒**（陈旧备份放行——启动会跑迁移升级它）。
    #[test]
    fn restore_pending_trust_rejects_newer_and_accepts_older() {
        let dir = std::env::temp_dir().join(format!(
            "gosslan-trust-{}-{}",
            std::process::id(),
            crate::db::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, uv: i64| -> std::path::PathBuf {
            let p = dir.join(name);
            let c = rusqlite::Connection::open(&p).unwrap();
            c.execute_batch(&format!("PRAGMA user_version = {uv};"))
                .unwrap();
            drop(c);
            p
        };
        let older = make("older.db", db::DB_VERSION as i64 - 1);
        assert!(
            restore_pending_is_trustworthy(&older).is_ok(),
            "旧版本备份应放行（启动迁移会升级它）"
        );
        let newer = make("newer.db", db::DB_VERSION as i64 + 1);
        assert!(
            restore_pending_is_trustworthy(&newer).is_err(),
            "比本机新的备份必须拒"
        );
        let broken = dir.join("broken.db");
        std::fs::write(&broken, b"not a sqlite file").unwrap();
        assert!(
            restore_pending_is_trustworthy(&broken).is_err(),
            "坏文件必须拒"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
