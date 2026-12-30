// ---- 公网中继（blind circuit relay）：会合循环 / 协商接线 / 撤链 ----
//
// 职责边界：只负责"如何经服务器多拿一条链路"。不碰帧语义、不碰选路优先级、不碰 Gossip
// 传播 —— 链路一旦建立，上面跑的就是既有的 `connect_to_peer` 全流程。
// 设计与取舍见 `docs/adr/0020-blind-circuit-relay.md`；服务器代码在独立仓库
// wenzo001/gosslan-relay-server。
//
// ⚠️ 本文件被 `network/transport.rs` 用 `include!` 并进**同一个模块**（与
// `transport/outbound.rs`、`transport/gossip.rs` 同一先例）：因此这里**不得重复 import
// 父模块已有的名字**（`HashSet`/`SocketAddr`/`Arc`/`watch`/`Duration`/`AsyncRead`/
// `AsyncWrite`/`AppState`/`TcpSender`/`TcpReceiver`/`db`/`PathKind`/`MeshEndpoint`…），
// 否则 E0252。只 import 父模块没有的东西。
//
// 为什么这一大段可以这么薄（ADR-0020 的支点）：`connect_to_peer` 的链路 key 来自
// **握手验签学到的 device_id**，不来自 socket 地址（`discovery/routed.rs` 的 P-A01）。
// 所以对上层而言"穿过一台哑管道的字节流"与一条直连 TCP 没有区别 —— 这里只需要
// 把首行写给服务器、把两端协商做完、然后把已经密封好的读写半交回原来那套代码。

use crate::transport::relay_seal;

/// 会合循环周期。
///
/// ⚠️ 这个值与下面那条协商窗口之间有一条**占空比**约束（判据写在 `relay_window_covers_round_period`
/// 里），改任何一个都要一起看。以前是 10s（与 `routed_endpoints` 的拨号周期同值），但那是
/// "每轮排空拨号"的写法下的值 —— 排空会把周期撑成 `tick + 协商窗口 ≈ 20s`，窗口只有 10s
/// ⇒ 占空比 50%，两端相位互补时**每一轮都正好错开、永久配不上**（INTEGRATION.md 要求 3
/// 那一格说的就是这个）。现在轮次不等拨号（见 `relay_rendezvous_task`），周期就是 tick 本身；
/// 2s 的代价是每轮多两次本机 SQLite 读 + 一次链路锁快照，量级可以忽略。
const RELAY_RENDEZVOUS_SECS: u64 = 2;
/// 协商线交换的超时，同时是**一次登记在服务器上的停留时长**（我们把 socket 保持这么久）。
/// 已配对的两端通常毫秒级完成；10s 覆盖跨境链路的一轮 RTT。
///
/// 两条硬约束，方向相反：
/// - **`≥ 2 × 周期`** ⇒ 占空比 ≥ 2/3 ⇒ 两端任意相位都存在重叠区间（两个各占不到 1/3 周期的
///   空隙不可能盖满一整周期）。取等号或更小就是确定性反相：两端周期相同、相位互补，
///   每一轮都擦身而过 —— 与已被回退的 7e8be76「按轮交替」属于同一类缺陷，只是这次反相的是
///   节奏而不是计数器。
/// - **`< 服务器 WAIT_TIMEOUT_MS`（30s）** ⇒ 永远由我们先丢 socket。反过来的话，服务器
///   到 30s 主动关闭时我们的读会拿到 EOF，而 `relay_negotiate` 把"首行之后被关"归成
///   `Rejected`（口令/版本不匹配）—— 那是一张彻头彻尾的假指控单。
const RELAY_NEGOTIATE_TIMEOUT_SECS: u64 = 10;
/// 同时持有的中继电路上限。
///
/// 为什么必须有上限：一条电路 = 一条 TCP 连接，而"当前没有 LAN 链路的好友"在一个 30 人群里
/// 可以是 29。全开既不必要（聊天与群消息本来就靠 Gossip 洪泛跨跳送达，**一条电路进网即可
/// 触达全网**）也不经济。超出的好友走既有的多跳路径。
const MAX_RELAY_CIRCUITS: usize = 8;
/// 会合相位槽数：每个候选按稳定的 pair 哈希落在一个相位，同一时刻只有一个相位“到期”。
///
/// 每个相位窗口的长度 = [`RELAY_NEGOTIATE_TIMEOUT_SECS`]（10s，一次登记在服务器上的
/// 停留时长）：窗口内任一端拨出的一次会合，登记都能覆盖到窗口起始附近另一端拨出的
/// 尝试（两端 tick 都是 2s，最多相差一个 tick）。完整轮转周期 = 4 × 10s = 40s。
///
/// 为什么不是“每 tick 取 DB 前 8 个再轮换”：DB 顺序两端不同，且两端本地轮次游标/起跑
/// 时间不同 ⇒ 两边可能长期各拨各的一半（相位锁死）。用 pair 派生的绝对相位后，**同一对
/// 好友在两端落在同一个 wall-clock 窗口**，不依赖本地顺序或历史。
const RELAY_PHASE_SLOTS: u64 = 4;
/// 每对好友在每个相位周期里的尝试段长度：两个完整槽再宽出一个轮询周期（22s）。
///
/// 为什么不是只占 1 个槽（10s）：`relay_due_phase` 依赖**两端各自的 wall clock**。
/// 两端时钟只要差 ≥10s，各自算出的 10s 槽就首尾相接甚至错开，两端各自只拨自己
/// 那一个槽 ⇒ 永远没有同时在线的时刻（现场 `held` 的另一种形态）。
///
/// 为什么不是正好 2 个槽（20s）：周期 40s 上两段 20s 的弧可以恰好互补，只在端点
/// 相接而没有正宽度交集；两端 socket 的建连/超时时刻一旦错开就仍是永久 held。
/// 22s 让任意两段（无论时钟差多少）至少有 `2×22-40 = 4s` 交集；配合 2s 轮询与
/// 10s 登记窗口，交集内双方都必定各自发出过至少一次尝试。代价是有界：每个候选
/// 每 40s 最多 3 次尝试，仍受 `MAX_RELAY_CIRCUITS` 与 10s 协商窗口约束。
const RELAY_ACTIVE_WINDOW_MS: i64 =
    RELAY_PHASE_WINDOW_MS * 2 + (RELAY_RENDEZVOUS_SECS as i64) * 1000;
/// 一个相位窗口的毫秒数（= 协商登记窗口）。到达下一个窗口时上一窗口的拨号已到 10s 超时。
const RELAY_PHASE_WINDOW_MS: i64 = (RELAY_NEGOTIATE_TIMEOUT_SECS as i64) * 1000;
/// 一个完整轮转的毫秒数（测试用它表达“确定性上界”；不要在测试里另算一份）。
#[cfg(test)]
const RELAY_PHASE_CYCLE_MS: i64 = RELAY_PHASE_WINDOW_MS * RELAY_PHASE_SLOTS as i64;

/// 一次"经服务器"的拨号所需信息。`None` = 直连，此时 `connect_to_peer` 行为与今天逐字节一致。
pub struct RelayDial {
    /// 服务器地址（也记在这条链路的端点上 —— 代价见 ADR-0020 §4）。
    pub server: SocketAddr,
    /// 准入口令。只发给用户自己部署的服务器。
    pub token: String,
    /// 这一对好友今天的中继通道（64 位十六进制摘要）。
    pub channel_hex: String,
    /// 期望的对端 device_id：进协商签名材料，串线的电路会验签失败。
    pub peer_id: String,
    /// 对端的 Ed25519 公钥，**必须来自 friends 表的绑定值**。
    /// 拿协商线自报的公钥来验等于没验 —— 那是整个盲管道唯一的身份支点。
    pub peer_ed25519: String,
}

/// UTC 日序号（通道哈希的 epoch）。抽成函数是为了能被测试钉住。
pub fn relay_epoch_day(now_ms: i64) -> u64 {
    // 负数（时钟未同步）按 0：两侧都落到同一个"第 0 天"。宁可暂时可关联，
    // 也不要各算一个不相干的值导致永远配不上。
    if now_ms <= 0 {
        0
    } else {
        (now_ms / 86_400_000) as u64
    }
}

// 换天（INTEGRATION.md 要求 5）走**被动自愈**，不做主动双拨 —— 这段是回退 7e8be76 留下的理由。
//
// 7e8be76 用一个**进程内的轮次计数器**在今日/昨日之间交替，理由是"两端各自交替 ⇒ 最多两轮
// 必然落在同一天"。**那句是错的**：两端计数器都从 0 起算、相位互相独立，反相时整个窗口内
// 每一轮都各拨一天，一次也配不上 —— 它没有修好问题，还把一个不成立的保证写进了提交信息。
//
// 重新算过之后结论是这里根本不需要主动方案：只有"两端时钟在零点两侧对不齐"时才会算出不同的
// day，而对不齐的时长就等于**两端时钟偏差**（NTP 下秒级），不是指南说的 1 小时；两侧各自跨过
// 零点后自然重新一致，最坏卡十几秒到一轮重拨。要做"真同时拨两个 ch"的代价是要把在途拨号守卫
// 从 `peer:{id}`（`transport.rs:2241`）拆到按通道键 —— 为一个秒级窗口改并发守卫，不划算。
// 留这段注释是为了下一个读到的人别再顺手"修"成按轮交替。

/// 挑出这一轮该建中继电路的好友。三条排除规则都是**判据**，不是偏好：
///
/// - `connected`：已有**健康高速直连**（LAN / 已配置 Routed TCP / 已建立 Relay）⇒ 不必绕公网。
///   这条是"局域网能连上时中转自然闲置"在**建立侧**的保证；选路侧另有 `pick_link` 的
///   LAN 恒优先兜着（`mesh/selection.rs`）。两边都成立才叫"闲置"。
///   ⚠️ **只有 Bluetooth 链路时不算“已有链路”**：BLE 带宽低一个量级，peer 仍必须进 relay
///   候选并主动拨中继；而且拨中继绝不拆 BLE（允许 BLE 与 relay 并存，见 `relay_link_roles`）。
/// - `via_relay`：已在本服务器上有电路 **或正在拨号** ⇒ 不重复开，且计入上限
///   （只计数不跳过会让同一个对端每轮都被重新选中，把配额耗在重复拨号上）。
/// - 没有绑定 Ed25519 公钥的好友根本不进候选（见 `db::list_bound_friend_identities`）；
///   这里再兜一层空公钥，防止脏行绕过。不给陌生人走公网是 ADR-0020 D4 —— 今天
///   "TOFU 未验证也能拿链路"在局域网可接受，公网不可。
pub fn pick_relay_targets(
    identities: &[(String, String)],
    my_id: &str,
    connected: &HashSet<String>,
    held: &HashSet<String>,
    cap: usize,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (id, pk) in identities {
        if id == my_id || pk.is_empty() || connected.contains(id) || held.contains(id) {
            continue;
        }
        // 已有电路/在途也算进配额：本函数只决定"本轮还想新增几条"。
        if out.len() + held.len() >= cap {
            break;
        }
        out.push((id.clone(), pk.clone()));
    }
    out
}

/// 两端必须算出同一个相位：只依赖**无序 pair** 的 device_id，不依赖本机是 A 还是 B、
/// 也不依赖好友表顺序。FNV-1a 之后做一轮 splitmix64 finalizer —— FNV 低位对末字符
/// 敏感（device_id 常以连续数字结尾），不搅匀会出现相位全部挤在少数槽。
fn relay_pair_hash(a: &str, b: &str) -> u64 {
    let (x, y) = if a <= b { (a, b) } else { (b, a) };
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in x.bytes().chain(std::iter::once(0)).chain(y.bytes()) {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 31)
}

/// 某一对好友的稳定相位（`0..RELAY_PHASE_SLOTS`）。
fn relay_pair_phase(a: &str, b: &str) -> u64 {
    relay_pair_hash(a, b) % RELAY_PHASE_SLOTS
}

/// 当前 wall-clock 落在哪个相位窗口。用 `now_ms` 的绝对时间，不用任务启动后的
/// 本地 tick 计数 ⇒ 两端起跑时间不同也落在同一相位/窗口（误差 ≤ 一个 tick）。
fn relay_due_phase(now_ms: i64) -> u64 {
    if now_ms <= 0 {
        0
    } else {
        ((now_ms / RELAY_PHASE_WINDOW_MS) as u64) % RELAY_PHASE_SLOTS
    }
}

/// 某一对好友在当前 wall-clock 是否处于自己的尝试段（长度 [`RELAY_ACTIVE_WINDOW_MS`]）。
///
/// 判据只依赖 pair 对称相位和两边各自的本地时间，所以两端不需要交换时钟，也不依赖
/// 任务启动时刻；22s 的段长保证任意时钟偏差下都有正宽度重叠（见 [`RELAY_ACTIVE_WINDOW_MS`]）。
fn relay_phase_due(pair_phase: u64, now_ms: i64) -> bool {
    let current = relay_due_phase(now_ms);
    let in_slot = if now_ms <= 0 {
        0
    } else {
        now_ms.rem_euclid(RELAY_PHASE_WINDOW_MS)
    };
    let since_start_slots = (current + RELAY_PHASE_SLOTS - pair_phase) % RELAY_PHASE_SLOTS;
    since_start_slots as i64 * RELAY_PHASE_WINDOW_MS + in_slot < RELAY_ACTIVE_WINDOW_MS
}

fn relay_profile(profile: crate::runtime_profile::Profile) -> crate::runtime_profile::Profile {
    use crate::runtime_profile::Profile;
    match profile {
        Profile::Dormant => Profile::Saver,
        other => other,
    }
}

/// 每个候选跨 tick 保留的尝试账本。只由会合任务持有，不落盘、不参与身份/密码学。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct RelayAttempt {
    /// 已交给拨号任务的次数（失败/超时同样计入）。数值越小越先被选中。
    attempts: u32,
    /// 上一次开始拨号的 wall-clock ms（0 = 从未）。同 attempts 时最久没试的优先。
    last_attempt_ms: i64,
}

/// 候选调度器（纯逻辑，输入显式；单测不需要 socket / AppState）。
#[derive(Debug, Default)]
struct RelaySchedule {
    attempts: HashMap<String, RelayAttempt>,
}

impl RelaySchedule {
    /// 选出这个 tick 要拨的目标，并登记本轮的尝试。
    ///
    /// 规则（全部确定性）：
    /// 1. 清洗：只保留仍在 bound friends 表里的 peer 的账本（好友删除/解绑后不残留）。
    /// 2. 相位：`pair_hash(my_id, peer_id) % RELAY_PHASE_SLOTS` 之后
    ///    [`RELAY_ACTIVE_WINDOW_MS`] 内的 peer 才在本次 tick 到期。pair_hash 对两端
    ///    对称；22s 尝试段吸收两端时钟偏差（只占一槽时偏差 ≥10s 会永远错开；
    ///    正好两槽时互补两段没有正宽度交集），与好友表顺序、本机方向无关。
    /// 3. 到期组内按 `(attempts, last_attempt_ms, pair_hash, peer_id)` 升序：从没试过的
    ///    优先，其次最久没试的；**失败/超时的 peer 因为 attempts 增加会自动让位**。
    ///    cap 仍由 `pick_relay_targets` 统一裁决：held（已建电路+在途）先占配额，只补空位；
    ///    到期组超过空位时本轮取不完的，下个周期 attempts 更小/更久没试者优先。
    /// 4. 选中即记账（attempts+1、last_attempt_ms=now），即使拨号马上失败/超时，也在
    ///    下一轮让位；已建电路/在途的 peer 由 connected/held 排除，健康电路不会被“轮换”。
    ///
    /// 不在到期组时不选（不做空闲填充）：保持两端选择集合一致；同一相位窗口内两端的
    /// 尝试最多相差一个 tick，而窗口长度等于 10s 登记时长 ⇒ 两端登记窗口重叠。
    pub fn pick_targets(
        &mut self,
        identities: &[(String, String)],
        my_id: &str,
        connected: &HashSet<String>,
        held: &HashSet<String>,
        cap: usize,
        now_ms: i64,
    ) -> Vec<(String, String)> {
        let bound: HashSet<&str> = identities.iter().map(|(id, _)| id.as_str()).collect();
        self.attempts.retain(|id, _| bound.contains(id.as_str()));

        let mut due: Vec<(String, String)> = identities
            .iter()
            .filter(|(id, _)| relay_phase_due(relay_pair_phase(my_id, id), now_ms))
            .cloned()
            .collect();
        due.sort_by(|(a_id, _), (b_id, _)| {
            let a = self.attempts.get(a_id).copied().unwrap_or_default();
            let b = self.attempts.get(b_id).copied().unwrap_or_default();
            (
                a.attempts,
                a.last_attempt_ms,
                relay_pair_hash(my_id, a_id),
                a_id.as_str(),
            )
                .cmp(&(
                    b.attempts,
                    b.last_attempt_ms,
                    relay_pair_hash(my_id, b_id),
                    b_id.as_str(),
                ))
        });

        let targets = pick_relay_targets(&due, my_id, connected, held, cap);
        for (peer_id, _) in &targets {
            let entry = self.attempts.entry(peer_id.clone()).or_default();
            entry.attempts = entry.attempts.saturating_add(1);
            entry.last_attempt_ms = now_ms;
        }
        targets
    }
}

/// 一条 peer 的链路类型里，哪些会阻止我们再拨中继。
///
/// 只有**高速直连**算“已有链路、不必再开中继”：LAN、已配置 Routed TCP、已建立 Relay。
/// Bluetooth **绝不**算：只有 BLE 时 peer 仍要进 relay 候选。这里只回答“要不要跳过/
/// 是否已有 relay”，不碰任何链路本身 ⇒ 不会拆 BLE，relay 与 BLE 可以并存。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct RelayLinkRoles {
    /// 已有健康高速直连（LAN/Routed/Relay 任一）⇒ 候选排除。
    fast_direct: bool,
    /// 已有 Relay 电路 ⇒ 计入 held（占 cap、不重拨）。
    relay: bool,
}

fn relay_link_roles(kinds: &[PathKind]) -> RelayLinkRoles {
    RelayLinkRoles {
        fast_direct: kinds
            .iter()
            .any(|k| matches!(k, PathKind::Lan | PathKind::Routed | PathKind::Relay)),
        relay: kinds.contains(&PathKind::Relay),
    }
}

/// 从“peer → 该 peer 当前链路类型”构建候选筛选用的两个集合（纯函数，便于单测）。
/// 语义同 `relay_link_snapshot`：`connected` = 已有高速直连；`via_relay` = 已有 relay 电路。
fn relay_links_snapshot<'a>(
    links: impl IntoIterator<Item = (&'a str, &'a [PathKind])>,
) -> (HashSet<String>, HashSet<String>) {
    let mut connected = HashSet::new();
    let mut via_relay = HashSet::new();
    for (peer, kinds) in links {
        let roles = relay_link_roles(kinds);
        if roles.fast_direct {
            connected.insert(peer.to_string());
        }
        if roles.relay {
            via_relay.insert(peer.to_string());
        }
    }
    (connected, via_relay)
}

/// 当前链路快照：谁已有高速直连、谁已有 relay 电路。
///
/// 一次锁内快照，而不是对每个好友各调一次 `has_link`：后者会在 N 次加解锁之间看到
/// 不一致的世界，并据此把同一对多开一条电路。
///
/// ⚠️ 与旧实现的关键区别：不再把 `!list.is_empty()` 当“已有链路”。BLE-only 的 peer
/// 必须继续成为 relay 候选；LAN / Routed / Relay 才跳过。健康度由链路表生命周期保证
/// （读循环/看门狗拆掉的链路会从 links 移除），Bluetooth 是否健康不影响这里。
async fn relay_link_snapshot(state: &AppState) -> (HashSet<String>, HashSet<String>) {
    let links = state.links.lock().await;
    let per_peer: Vec<(&str, Vec<PathKind>)> = links
        .iter()
        .map(|(peer, list)| {
            (
                peer.as_str(),
                list.iter().map(|l| l.path_kind).collect::<Vec<_>>(),
            )
        })
        .collect();
    relay_links_snapshot(
        per_peer
            .iter()
            .map(|(peer, kinds)| (*peer, kinds.as_slice())),
    )
}

/// 关掉开关 / 换了服务器地址时，把**上一台服务器**上的电路撤掉。返回撤了几条。
///
/// 为什么不能等它自己空闲退出：`writer_loop` 会一直持有这条字节流 —— 用户点了"关闭公网
/// 中转"之后仍有一条活链路在往外发流量，那是"关不掉"，比连不上更不可接受。
///
/// 只撤旧服务器上的中转链路，不影响同一地址的其他路径。
async fn drop_relay_circuits(state: &Arc<AppState>, server: SocketAddr) -> usize {
    let victims: Vec<_> = {
        let links = state.links.lock().await;
        links
            .iter()
            .flat_map(|(peer, list)| {
                list.iter()
                    .filter(|l| {
                        crate::state::link_is_relay_circuit(l)
                            && l.endpoint == MeshEndpoint::Tcp(server)
                    })
                    .map(move |l| (peer.clone(), l.cancel.clone()))
            })
            .collect()
    };
    for (peer, cancel) in &victims {
        let _ = cancel.send(true);
        state
            .logger
            .info("relay", format!("撤销电路 peer={} server={}", peer, server));
    }
    victims.len()
}

/// 在途拨号名额的 RAII 守卫：正常结束、提前 return、panic 展开、任务 abort 都会摘掉。
///
/// 只用 `JoinSet` 的返回值回收不够 —— 任务 panic 时拿不到 peer，那一格会永久占着
/// `MAX_RELAY_CIRCUITS` 配额 ⇒ 节点再也建立不了新电路（只能重启恢复）。
struct InflightGuard {
    set: std::sync::Arc<std::sync::Mutex<HashSet<String>>>,
    peer: String,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        self.set
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.peer);
    }
}

/// 从拨号失败原因里取一个稳定的**阶段类别**，用于按「对端 + 阶段」合并重复日志。
///
/// 为什么不用错误全文当键：同一好友离线时会反复失败，全文里带 server/端口/耗时，
/// 每次都是新键 ⇒ 限频等于没做。类别只表达失败阶段（连接 / 握手 / 协议协商 /
/// 身份 / 并发），既能让「离线好友的 held」合并成一条计数日志，又不会把同一好友
/// 后来的 `invalid v2 handshake` 压进旧的 held 里。
fn relay_failure_class(error: &str) -> &str {
    if let Some(rest) = error.split("stage=").nth(1) {
        if let Some(stage) = rest.split_whitespace().next() {
            return stage.trim_end_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_');
        }
    }
    if error.contains("连接失败") || error.contains("连接超时") {
        "connect"
    } else {
        "other"
    }
}

/// 失败类别全集（`clear_dial_fail` 只认精确键，恢复时逐个清掉已知类别）。
const RELAY_FAILURE_CLASSES: &[&str] = &[
    "connect",
    "identity",
    "hello_write",
    "hello_read",
    "session_v2_verify",
    "session_v2_confirm",
    "session_floor",
    "negotiate_held",
    "negotiate_rejected",
    "negotiate_unreachable",
    "negotiate_peer_identity",
    "other",
];

fn relay_failure_key(peer: &str, class: &str) -> String {
    format!("relay:{peer}:{class}")
}

/// 把日志阶段类别映射成界面使用的稳定阶段串。只表达**本机真实观测**：
/// `waiting_peer` 只说明本窗口没收到对端接入；`unreachable` 是 TCP 连不上服务器；
/// 不在没有证据时断言「对端没开中转」。
fn relay_stage_for_failure_class(class: &str) -> &'static str {
    match class {
        "negotiate_held" => "waiting_peer",
        "negotiate_rejected" => "server_rejected",
        "negotiate_unreachable" | "connect" => "unreachable",
        "negotiate_peer_identity" | "identity" => "identity_failed",
        "session_v2_verify" | "session_v2_confirm" | "hello_write" | "hello_read"
        | "session_floor" => "session_failed",
        _ => "failed",
    }
}

/// 会合循环。仿 `routed_task`：每轮重读配置 ⇒ 运行时改配置免重启即生效。
pub async fn relay_rendezvous_task(state: Arc<AppState>, mut shutdown: watch::Receiver<bool>) {
    let mut tick = tokio::time::interval(Duration::from_secs(RELAY_RENDEZVOUS_SECS));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut previous: Option<crate::commands::RelayRuntime> = None;
    // 拨号集合**跨轮持有**，而且轮次**不等**它。
    //
    // 旧写法是在轮尾 `while dials.join_next().await` 排空 —— 看上去干净，实际把每一轮的周期
    // 撑成 `tick + 协商窗口`（≈20s），而窗口只有 10s ⇒ 占空比 50%。两端周期相同、相位互补时
    // 每一轮都正好擦身而过，**永久配不上**（不是"偶尔慢一点"）。这与已被回退的 7e8be76
    // 是同一类缺陷：反相的东西从计数器换成了节奏。
    // ⚠️ 排空本身是必要的教训（`JoinSet` 被 drop 会 abort 未完成任务），所以这里把集合
    // 提到循环**外面**持有，而不是删掉排空了事：外面这份永远活着，只有任务退出时才被摘掉。
    let mut dials: tokio::task::JoinSet<()> = tokio::task::JoinSet::new();
    // 已拨出、还没回来的对端。`relay_link_snapshot` 只看得见**已建成**的链路，少了这一份，
    // 上一条还没成的时候下一轮就会把同一个对端再拨一次（`DialGuard` 会挡住真正的第二条
    // socket，但`pick_relay_targets` 的上限判据会失守 ⇒ 电路上限被突破成 2×N）。
    // 共享给拨号任务：名额由 `InflightGuard` 在任务退出（含 panic/abort）时归还。
    let inflight: std::sync::Arc<std::sync::Mutex<HashSet<String>>> =
        std::sync::Arc::new(std::sync::Mutex::new(HashSet::new()));
    // 跨 tick 的候选轮转账本：每个 peer 已尝试次数 + 上次尝试时刻。以前没有它，
    // 失败/超时后仍在 DB 前 8 里，永远重拨同一批、后面的人一次也轮不到。
    let mut schedule = RelaySchedule::default();

    // 盲中转没有被动接入途径。锁屏后仍须参与会合，否则 120s 恰为 40s 周期的
    // 三倍，可能永久错过同一批好友。仅本任务把休眠档限制在省电档（6s）。
    let mut cadence = crate::runtime_profile::Cadence::new(
        Duration::from_secs(RELAY_RENDEZVOUS_SECS),
        crate::runtime_profile::CadenceKind::Proactive,
    );

    loop {
        tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            _ = tick.tick() => {}
        }

        // 非阻塞回收（`try_join_next` 不等待）：名额已由任务里的 `InflightGuard` 归还，
        // 这里只记录异常退出（panic/abort），不再靠返回值猜 peer。
        while let Some(done) = dials.try_join_next() {
            if let Err(e) = done {
                state.logger.warn(
                    "relay",
                    format!("拨号任务异常退出（在途名额已由守卫回收）: {e}"),
                );
            }
        }

        // 锁屏只降低主动拨号频率，撤销旧配置不能等下一个低频拨号窗口。
        let cfg = {
            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
            crate::commands::load_relay_runtime_observed(&dbc, &state.logger)
        };
        if let Some(old) = previous.as_ref().filter(|old| {
            cfg.as_ref()
                .map_or(true, |new| new.addr != old.addr || new.token != old.token)
        }) {
            // 先等所有旧拨号退出，再枚举已登记的电路。反过来会漏掉正在完成握手的连接。
            dials.shutdown().await;
            let n = drop_relay_circuits(&state, old.addr).await;
            let reason = match &cfg {
                None => "disabled",
                Some(new) if new.addr != old.addr => "server_changed",
                Some(_) => "token_changed",
            };
            state.logger.info(
                "relay",
                format!(
                    "code=RELAY_CIRCUIT_DROPPED reason={reason} server={} circuits={n}",
                    old.addr
                ),
            );
        }
        previous = cfg;
        let Some(cfg) = previous.as_ref() else {
            continue;
        };
        if !cadence.due_at(
            std::time::Instant::now(),
            relay_profile(crate::runtime_profile::profile()),
            crate::runtime_profile::generation(),
        ) {
            continue;
        }

        let identities = {
            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
            match db::list_bound_friend_identities(&dbc) {
                Ok(v) => v,
                Err(e) => {
                    // DB 错误**不折叠成"没有好友"**：那会让这一轮静默无事可做、下一轮还是
                    // 一样，用户只看到"配了却没连上"。
                    state
                        .logger
                        .warn("relay", format!("读好友公钥失败，本轮跳过: {}", e));
                    continue;
                }
            }
        };
        let (connected, via_relay) = relay_link_snapshot(&state).await;
        // 在途的与"已有电路"同等对待：既不该重开、也确实占着一个名额。
        let held: HashSet<String> = {
            let inflight = inflight.lock().unwrap_or_else(|e| e.into_inner());
            via_relay.iter().chain(inflight.iter()).cloned().collect()
        };
        let now_ms = db::now_ms();
        let targets = schedule.pick_targets(
            &identities,
            &state.device_id,
            &connected,
            &held,
            MAX_RELAY_CIRCUITS,
            now_ms,
        );
        if targets.is_empty() {
            continue;
        }
        let day = relay_epoch_day(now_ms);
        let my_pk = state.identity.ed25519_public_b64();
        let my_id = state.device_id.clone();
        let my_signing = state.identity.signer();

        // 并发拨号：一条卡住不能把同一轮里其他好友一起拖住（同 routed_task 的理由）。
        // `dials` 是外面那份**跨轮持有**的集合，这里只往里加，轮尾不排空（理由见其声明处）。
        for (peer_id, peer_pk) in targets {
            let channel = relay_seal::channel_hash(&my_pk, &peer_pk, &my_id, &peer_id, day);
            let dial = RelayDial {
                server: cfg.addr,
                token: cfg.token.clone(),
                channel_hex: relay_seal::channel_hex(&channel),
                peer_id,
                peer_ed25519: peer_pk,
            };
            let state = state.clone();
            let shutdown = shutdown.clone();
            let (my_id, my_signing) = (my_id.clone(), my_signing.clone());
            let peer_for_guard = dial.peer_id.clone();
            let inflight_set = std::sync::Arc::clone(&inflight);
            inflight
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(peer_for_guard.clone());
            // 在 spawn 前构造，确保首次 poll 前被取消也能归还名额。
            let guard = InflightGuard {
                set: inflight_set,
                peer: peer_for_guard,
            };
            dials.spawn(async move {
                let _inflight_guard = guard;
                let peer = dial.peer_id.clone();
                let outcome = connect_to_peer(
                    &state,
                    Some(&peer),
                    dial.server,
                    PathKind::Relay,
                    shutdown,
                    Some(RelayCtx {
                        dial: &dial,
                        device_id: &my_id,
                        signing: &my_signing,
                    }),
                )
                .await;
                match outcome {
                    DialOutcome::Connected => {
                        state.note_relay_connected(&peer);
                        let recovered = RELAY_FAILURE_CLASSES
                            .iter()
                            .any(|class| {
                                crate::logging::clear_dial_fail(&relay_failure_key(&peer, class))
                            });
                        if recovered {
                            state.logger.info(
                                "relay",
                                format!(
                                    "code=RELAY_DIAL_RECOVERED peer={} server={} path=relay（此前失败记录已清除）",
                                    peer, dial.server
                                ),
                            );
                        }
                        state.logger.info(
                            "relay",
                            format!(
                                "电路已建立 peer={} server={} path=relay",
                                peer, dial.server
                            ),
                        );
                    }
                    // 每轮（`RELAY_RENDEZVOUS_SECS`）的常态：已有链路 / 在途 / 并发满 / 停机，静默。
                    DialOutcome::AlreadyConnected
                    | DialOutcome::AlreadyDialing
                    | DialOutcome::DialBusy
                    | DialOutcome::Stopped => {}
                    DialOutcome::Failed(e) => {
                        // 对端还没上线时这就是常态，所以 warn 不是 error；但必须留痕 ——
                        // "永远连不上"要靠这一行定位（同 routed 那次的教训）。
                        // 按「对端 + 阶段」60s 合并：离线好友多时不会把唯一的 V2/身份
                        // 异常刷出日志窗口；不同阶段各自保留首条，不会被 held 吃掉。
                        let class = relay_failure_class(&e);
                        state.note_relay_stage(&peer, relay_stage_for_failure_class(class), &e);
                        let key = relay_failure_key(&peer, class);
                        if let Some(suppressed) =
                            crate::logging::log_throttled_counted_dial(&key, 60_000, 256)
                        {
                            state.logger.warn(
                                "relay",
                                format!(
                                    "code=RELAY_DIAL_FAILED 建链未成功 peer={} server={} path=relay stage={} suppressed_since_last={}：{}",
                                    peer, dial.server, class, suppressed, e
                                ),
                            );
                        }
                    }
                }
                // 名额由 `_inflight_guard` 在任务退出时归还（含 panic/abort）。
            });
        }
        // ⚠️ 这里**刻意不排空** `dials`。排空（旧写法）会让一轮的耗时等于协商窗口，于是
        // 周期 = `tick + 窗口` > 窗口 ⇒ 占空比掉到一半 ⇒ 两端反相时永久错开。
        // 集合提到函数作用域持有就是为了"不等它"；`shutdown` 分支 break 之后它随作用域
        // 被 drop（未完成的拨号被 abort），那正是停机时想要的行为。
    }
}

/// `connect_to_peer` 走中继时要多知道的事：拨号参数之外，还需要本机身份来签协商线。
/// 打成一个小结构体是为了让 `connect_to_peer` 的参数只多**一个** `Option`，
/// 而不是多三个（那会把所有直连调用点都改一遍）。
pub struct RelayCtx<'a> {
    pub dial: &'a RelayDial,
    pub device_id: &'a str,
    pub signing: &'a crate::crypto::IdentitySigner,
}

/// 中继首行的**唯一**构造点：`GSRL1 <token> <64hex>\n`。
///
/// 抽出来不是为了好看 —— 设置页的"保存前真拨"（`commands::relay::probe_relay_addr`）与真拨
/// 必须发**同一串字节**，否则测出来的就不是同一条判据（服务器对首行是三合一拒绝：口令 /
/// 版本 / 格式，一个字符的差异就会把"探测通过、真拨被拒"变成无法解释的现象）。
/// 也正因为只有一个构造点，`pre_pairing_writes_stay_far_below_the_pending_cap`
/// 量到的才是产品真正写出去的字节数。
pub fn relay_preamble(token: &str, channel_hex: &str) -> String {
    format!("GSRL1 {token} {channel_hex}\n")
}

/// 一次"经服务器"的尝试落在哪一档（`INTEGRATION.md` §1.1 的两种命运 + 纯本端可判的 TCP 失败）。
///
/// 服务器的行为是确定的两种，而且**差两个数量级、跨公网也分辨得清**：首行非法 ⇒ 立刻
/// `destroy()`；首行被接受 ⇒ 放进等待表（默认 30s）。加上"连不上"，用户能分开的就是
/// `Unreachable` / `Rejected` / `Held` 三档 —— **不存在第四档**："对方没开中转"和
/// "对方不在线"对哑管道是同一个观测（这个哈希没人登记），别在 UI 上承诺它。
///
/// `PeerIdentity` 不是服务器的观测，是**准入与配对都成功之后**协商验签的结果。单列一档
/// 是因为它的处置动作完全不同（核对口令是否被外人共用 / 对方重装过要重新加好友），
/// 混进 `Rejected` 会把"该重新加好友"的人指引去改口令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayProbeKind {
    /// TCP 层就没连上：地址、端口或安全组。
    Unreachable,
    /// 首行写出后**毫秒级**被关闭：口令 / 协议版本 / 格式三者之一（精确原因只有服务器日志有）。
    Rejected,
    /// 首行被接受、连接一直开着到本端超时：服务器可达且口令正确，只是对端这一轮没来。
    Held,
    /// 已配对，但对端身份验签不符。
    PeerIdentity,
}

impl RelayProbeKind {
    /// 给前端与日志用的稳定串（**机器可读**：界面按它取文案，不按中文串匹配）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unreachable => "unreachable",
            Self::Rejected => "rejected",
            Self::Held => "held",
            Self::PeerIdentity => "peer_identity",
        }
    }
}

/// 在 `Hello` 之前完成：服务器准入首行 + 两端协商 + 开启记录层密封。
///
/// 参数刻意**不含 `AppState`**（只要读写半 + 本机 device_id/签名私钥）：协商本身不需要
/// 别的运行时状态，而 `AppState` 要 `AppHandle` 才能构造 —— 换成现在这个签名，它就能被
/// duplex 上的真实端到端测试驱动（见下面的用例）。
///
/// 任一步失败一律 `Err((档位, 说明))`，调用方直接断开这条 socket。**没有"退回明文继续"这条路**
/// （`AI_RULES.md` §19：不得静默绕过/降级加密；失败要么明确报错要么明确重试）。
/// 档位是 `RelayProbeKind` —— 它与设置页"保存时测一次"用的是同一套判据，
/// 所以"三类失败"只有一份定义（那条真拨的实现见 `commands/relay.rs` 的 `probe_relay_addr`）。
#[allow(clippy::type_complexity)]
pub async fn relay_negotiate(
    w: &mut TcpSender,
    r: &mut TcpReceiver,
    my_device_id: &str,
    my_signing: &crate::crypto::IdentitySigner,
    dial: &RelayDial,
) -> Result<(), (RelayProbeKind, String)> {
    // 只写的一侧需要这个 trait；读在 `read_bounded_line` 里，它自己 import。
    use tokio::io::AsyncWriteExt;

    // ① 服务器准入。首行之后服务器不再解析任何字节，所以写完就往下走 —— 它没有回复协议。
    let preamble = relay_preamble(&dial.token, &dial.channel_hex);
    w.write_all(preamble.as_bytes()).await.map_err(|e| {
        (
            RelayProbeKind::Unreachable,
            format!("中继首行写入失败: {e}"),
        )
    })?;

    // ② 协商线：**双向同时发**，因此不存在"谁先谁后"的死锁，也不依赖谁先连上服务器。
    let kp = relay_seal::generate_eph_keypair();
    let offer = relay_seal::build_wrap_offer(
        my_device_id,
        &dial.peer_id,
        &dial.channel_hex,
        my_signing,
        &kp,
    );
    w.write_all(offer.to_line().as_bytes())
        .await
        .map_err(|e| (RelayProbeKind::Held, format!("协商线写入失败: {e}")))?;

    // ③ 读对端协商线（超时 + 长度闸门）。**这一读的两种失败形状就是 §1.1 那两种命运**：
    //    立刻拿到 EOF/重置 ⇒ 我们的首行被拒；撑到超时没人说话 ⇒ 首行已被接受、对端这轮没来。
    //    ⚠️ 对端**自己**被拒不会走到这里 —— 那台服务器只是关掉了它那一条，我们这条仍会
    //    留在等待表里直到超时 ⇒ 归 `Held`，不会误报成"口令错"。
    let line = match tokio::time::timeout(
        Duration::from_secs(RELAY_NEGOTIATE_TIMEOUT_SECS),
        read_bounded_line(r),
    )
    .await
    {
        Err(_) => {
            return Err((
                RelayProbeKind::Held,
                format!(
                    "已连上中转服务器（口令已被接受），但对方 {RELAY_NEGOTIATE_TIMEOUT_SECS}s 内没接入 —— \
                     只说明本等待窗口内没有收到对方接入；对方可能离线、没开中转，或两端配置/时钟/窗口不一致，哑管道无法区分"
                ),
            ));
        }
        Ok(Err(e)) => {
            return Err((
                RelayProbeKind::Rejected,
                format!(
                    "服务器拒绝准入：首行被立刻关闭（口令 / 协议版本 / 首行格式三者之一，\
                     精确原因只有服务器日志有）: {e}"
                ),
            ));
        }
        Ok(Ok(line)) => line,
    };

    let peer_offer = relay_seal::WrapOffer::parse_line(&line).ok_or((
        RelayProbeKind::PeerIdentity,
        "对端协商线格式非法".to_string(),
    ))?;
    let session = relay_seal::accept_wrap_offer(
        &peer_offer,
        my_device_id,
        &dial.peer_id,
        &dial.peer_ed25519,
        &dial.channel_hex,
        kp.secret,
    )
    .ok_or_else(|| {
        // 整条链路上最值得看的一行日志：它意味着"服务器上配对我的不是那位好友"——
        // 要么口令被外人共用（同一台服务器上串了线），要么对方重装过（公钥已变）。
        (
            RelayProbeKind::PeerIdentity,
            format!(
                "协商验签失败：对端不是 {}（或通道不符）。核对服务器口令是否只在这批人之间共享；若对方重装过 Gosslan，需删除后重新添加好友",
                dial.peer_id
            ),
        )
    })?;

    // ④ 从这里起 `Hello` 与之后所有帧都在密文里。就地换掉读写半的密封态 ——
    //    不新增循环、不改 `writer_loop`/`reader_loop` 的签名（见 `TcpSender::enable_seal`）。
    w.enable_seal(session.out_key);
    r.enable_seal(session.in_key);
    Ok(())
}

/// 读一行（`\n` 结束），**逐字节读**。
///
/// ⚠️ 为什么不用 `read_until` 或 `read(&mut buf[64])`：对端发完协商线之后**立刻**发第一条
/// 密封帧（`Hello`），两者很可能落在同一个 TCP 段里。按块读会把换行之后的字节一起吃进临时
/// 缓冲并丢掉 —— 表现是"协商成功但握手永远超时"，而且只在跨网段链路上出现，是本功能
/// 最难查的一种坏法。逐字节读的代价只有协商这一条线的百来次 `poll_read`，每条电路一次。
async fn read_bounded_line(r: &mut TcpReceiver) -> std::io::Result<String> {
    use tokio::io::AsyncReadExt;
    // 上限直接复用协商线的定义，不在两处各写一个数。
    const LINE_MAX: usize = relay_seal::WRAP_LINE_MAX;
    let mut buf = Vec::with_capacity(192);
    let mut byte = [0u8; 1];
    loop {
        let n = r.read(&mut byte).await?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "对端在协商线结束前断开",
            ));
        }
        if byte[0] == b'\n' {
            return String::from_utf8(buf).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, "协商线不是 UTF-8")
            });
        }
        buf.push(byte[0]);
        if buf.len() > LINE_MAX {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "协商线超长",
            ));
        }
    }
}

#[cfg(test)]
mod relay_wiring_tests {
    use super::*;
    use crate::transport::tcp::{read_bytes, write_bytes, TcpReceiver, TcpSender};
    use ed25519_dalek::SigningKey;
    use tokio::io::{copy_bidirectional, duplex, split, AsyncReadExt, DuplexStream};

    #[test]
    fn locked_relay_reaches_each_phase_even_when_proactive_ticks_alias_the_cycle() {
        use crate::runtime_profile::{Cadence, CadenceKind, Profile};
        let start = std::time::Instant::now();
        for offset in 0..40 {
            let reached = |profile| {
                let mut cadence = Cadence::new(
                    Duration::from_secs(RELAY_RENDEZVOUS_SECS),
                    CadenceKind::Proactive,
                );
                let mut phases = HashSet::new();
                for sec in (0..80).step_by(RELAY_RENDEZVOUS_SECS as usize) {
                    if cadence.due_at(start + Duration::from_secs(sec), profile, 0) {
                        for phase in 0..RELAY_PHASE_SLOTS {
                            if relay_phase_due(phase, (sec as i64 + offset) * 1000) {
                                phases.insert(phase);
                            }
                        }
                    }
                }
                phases.len()
            };
            assert!(reached(Profile::Dormant) < RELAY_PHASE_SLOTS as usize);
            assert_eq!(
                reached(relay_profile(Profile::Dormant)),
                RELAY_PHASE_SLOTS as usize
            );
        }
    }

    /// **会合占空比的两条不等式**（INTEGRATION.md 要求 3 那一格；为什么必须钉成用例见
    /// `RELAY_RENDEZVOUS_SECS` / `RELAY_NEGOTIATE_TIMEOUT_SECS` 的注释）。
    ///
    /// 这不是"参数偏好"，是**会不会连上**的判据：窗口 < 周期时，两端周期相同、相位互补的
    /// 确定性反相会每一轮都擦身而过，永久配不上。而窗口 ≥ 服务器 `WAIT_TIMEOUT_MS` 时，
    /// 服务器那次主动关闭会被我们读成 EOF ⇒ 被归类成"口令/版本不匹配"的假指控。
    #[test]
    #[allow(clippy::assertions_on_constants)] // 钉的是三个会合常量的不等式（失败信息要带数值）
    fn relay_window_covers_round_period() {
        // ① 占空比 ≥ 2/3 ⇒ 两端任意相位都有重叠区间（两个各占不到 1/3 周期的空隙盖不满一周）
        assert!(
            RELAY_NEGOTIATE_TIMEOUT_SECS >= 2 * RELAY_RENDEZVOUS_SECS,
            "登记窗口 {}s 必须 ≥ 2× 轮周期 {}s，否则两端反相时每一轮都错开",
            RELAY_NEGOTIATE_TIMEOUT_SECS,
            RELAY_RENDEZVOUS_SECS
        );
        // ② 必须短于服务器的等待窗口（30s），且要留出公网 RTT 的余量
        assert!(
            RELAY_NEGOTIATE_TIMEOUT_SECS + 5 < 30,
            "窗口 {}s 必须明显小于服务器 WAIT_TIMEOUT_MS(30s)，\
             否则服务器那次主动关闭会被判成 Rejected（口令错的假指控）",
            RELAY_NEGOTIATE_TIMEOUT_SECS
        );
        // ③ 周期也不能大到一个"重拨"变成用户可感知的等待（配置改了要在一轮内生效）
        assert!(
            RELAY_RENDEZVOUS_SECS <= 5,
            "每轮重读配置的周期 {}s 太长的话，改完设置要等很久才生效",
            RELAY_RENDEZVOUS_SECS
        );
    }

    /// 配对前我们写出去的字节必须**远远小于**服务器的 `PENDING_MAX`（1 MiB）。
    ///
    /// 为什么要钉这个数字：`INTEGRATION.md` §1.1 的"第三种命运"是"首行放过、但配对前写的
    /// 载荷攒到 1 MiB 就 `destroy()`"，而它对客户端的表现和"口令错"**完全一样**（都是首行之后
    /// 被关）。我们的 `rejected` 文案说"口令或版本不匹配"，只有在"我们配对前根本没写多少东西"
    /// 时才不是假指控 —— 而这件事今天靠巧合成立：首行（≤202 B）+ 一条协商线，约 0.5 KB。
    ///
    /// 所以这条测试守的不是当前大小，是**未来那hand**：谁往配对前塞心跳、塞首片、塞头像，
    /// 它就先红，届时 `rejected` 必须按**累计字节数**分叉成两档（不是"写过没有"——
    /// 口令错时我们那次协商线写入通常也会成功，"写过没有"会把真·口令错说成暂存超限，
    /// 那是判据本身的另一个假指控）。
    #[test]
    fn pre_pairing_writes_stay_far_below_the_pending_cap() {
        let sk = crate::crypto::Identity::from_secrets(
            &STANDARD.encode([7u8; 32]),
            &STANDARD.encode(SigningKey::from_bytes(&[7u8; 32]).to_bytes()),
        )
        .expect("测试身份必须能构造")
        .signer();
        let kp = relay_seal::generate_eph_keypair();
        let dial = dial_for(&"ab".repeat(32), "gosslan-bbbbbbbbbbbbbbb", &"B".repeat(44));
        let offer = relay_seal::build_wrap_offer(
            "gosslan-aaaaaaaaaaaaaaaa",
            &dial.peer_id,
            &dial.channel_hex,
            &sk,
            &kp,
        )
        .to_line();
        // 最长合法口令（128 字符）时的首行，与真拨完全同形
        let preamble = relay_preamble(
            &"x".repeat(crate::commands::RELAY_TOKEN_MAX_LEN),
            &dial.channel_hex,
        );
        let written = (preamble.len() + offer.len()) as u64;
        // 留 100 倍余量：不是"今天没超"，是"以后顺手加一点也不会悄悄变成假指控"
        assert!(
            written * 100 < 1_048_576,
            "配对前写了 {written} B（首行 {} + 协商线 {}），离服务器 PENDING_MAX=1MiB 已不足 100 倍 ⇒ \
             必须把 rejected 按累计字节数分叉成两档，否则暂存超限会被说成口令错",
            preamble.len(),
            offer.len()
        );
    }

    fn id_set(ids: &[&str]) -> HashSet<String> {
        ids.iter().map(|s| s.to_string()).collect()
    }

    fn ident() -> (crate::crypto::IdentitySigner, String) {
        let sk = SigningKey::generate(&mut rand_core::OsRng);
        let id = crate::crypto::Identity::from_secrets(
            &STANDARD.encode([7u8; 32]),
            &STANDARD.encode(sk.to_bytes()),
        )
        .expect("测试身份必须能构造");
        (id.signer(), id.ed25519_public_b64())
    }

    // ─────────────────────── 纯判据 ───────────────────────

    /// 已有任何链路的好友**不得**再开中继电路：这是"局域网能连时自然闲置"的建立侧保证。
    #[test]
    fn picks_only_friends_without_any_link() {
        let identities = vec![
            ("gosslan-a".to_string(), "pkA".to_string()),
            ("gosslan-b".to_string(), "pkB".to_string()),
            ("gosslan-c".to_string(), "pkC".to_string()),
        ];
        let out = pick_relay_targets(
            &identities,
            "gosslan-a",
            &id_set(&["gosslan-b"]),
            &HashSet::new(),
            8,
        );
        assert_eq!(
            out.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec!["gosslan-c"],
            "自己与已有链路者都不该进来"
        );
    }

    /// 上限按"已有电路 + 本轮新增"一起算，否则每轮突破上限越开越多。
    #[test]
    fn cap_counts_existing_relay_circuits() {
        let identities: Vec<(String, String)> = (0..10)
            .map(|i| (format!("gosslan-i{}", i), format!("pk{}", i)))
            .collect();
        let empty = HashSet::new();
        assert_eq!(
            pick_relay_targets(&identities, "me", &empty, &empty, 8).len(),
            8
        );
        assert_eq!(
            pick_relay_targets(
                &identities,
                "me",
                &empty,
                &id_set(&["gosslan-i0", "gosslan-i1", "gosslan-i2"]),
                8
            )
            .len(),
            5,
            "已有 3 条时本轮最多再补 5 条"
        );
        assert!(pick_relay_targets(&identities, "me", &empty, &empty, 0).is_empty());
    }

    /// 在途的对端必须**跳过**，不是只把它算进配额：只计数会让同一个 peer 每轮被重新选中，
    /// 把 8 个名额耗在重复拨号上（P3-18）。旧实现只做 `held.len()`，这条会红。
    #[test]
    fn in_flight_peers_are_skipped_not_just_counted() {
        let identities = vec![
            ("a".to_string(), "pkA".to_string()),
            ("b".to_string(), "pkB".to_string()),
        ];
        let out = pick_relay_targets(&identities, "me", &HashSet::new(), &id_set(&["a"]), 8);
        assert_eq!(
            out.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
            vec!["b"],
            "已在途的 a 不许被再次选中（否则每轮都在重复拨同一个对端）"
        );
    }

    /// 在途名额的 RAII 守卫：任务 panic/abort 时也必须归还，否则 8 格会被永久占满。
    #[test]
    fn inflight_guard_removes_the_peer_on_drop() {
        let set = std::sync::Arc::new(std::sync::Mutex::new(id_set(&["peer-a"])));
        {
            let _guard = InflightGuard {
                set: set.clone(),
                peer: "peer-a".to_string(),
            };
            assert!(
                set.lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains("peer-a"),
                "守卫存活期间名额在表里"
            );
        }
        assert!(
            !set.lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains("peer-a"),
            "离开作用域（含 panic 展开）必须把名额还回去"
        );
    }

    /// epoch 必须按天稳定：写成任何带毫秒抖动的形式，两端就会各算各的通道，
    /// 表现是"永远配不上对而两边日志都正常"。
    #[test]
    fn epoch_day_is_day_granular() {
        let d = 86_400_000i64;
        assert_eq!(relay_epoch_day(0), 0);
        assert_eq!(relay_epoch_day(-5), 0, "时钟未同步时两侧都要落到同一天");
        assert_eq!(relay_epoch_day(d - 1), 0);
        assert_eq!(relay_epoch_day(d), 1);
        assert_eq!(relay_epoch_day(d * 2 + 12345), 2);
        assert_eq!(relay_epoch_day(d * 7 + 10), relay_epoch_day(d * 7 + 900));
    }

    // ─────────────────── 候选公平调度（纯逻辑 + 无 socket 仿真） ───────────────────

    fn bound_peers(prefix: &str, n: usize) -> Vec<(String, String)> {
        (0..n)
            .map(|i| (format!("{prefix}-{i}"), format!("pk-{prefix}-{i}")))
            .collect()
    }

    #[derive(Clone, Copy, Debug)]
    enum DialEnds {
        /// 对端不在线 / 立即拒绝：拨号在下一 tick 前结束，不占下一轮的 in-flight。
        Immediately,
        /// 对端不说话：占满 10s 协商窗口后才超时。
        Timeout,
    }

    /// 单个会合任务的纯逻辑仿真：只模拟 relay task 自己维护的三样东西 ——
    /// `RelaySchedule` 账本、在途集合、已建立电路；每 tick 把同一套输入交给
    /// `RelaySchedule::pick_targets`，不创建 socket、不连接真实服务器。
    struct RelayPeerSim {
        me: String,
        identities: Vec<(String, String)>,
        /// 健康高速直连（LAN / Routed）—— 与旧 `connected` 同义。
        fast_linked: HashSet<String>,
        /// 已建立的健康 relay 电路（稳定持有，不参与轮转）。
        established_relay: HashSet<String>,
        schedule: RelaySchedule,
        /// 在途拨号：peer -> 到期 ms。
        inflight: HashMap<String, i64>,
        attempts: Vec<(i64, String)>,
        peak_occupied: usize,
    }

    impl RelayPeerSim {
        fn new(me: &str, identities: Vec<(String, String)>) -> Self {
            Self {
                me: me.to_string(),
                identities,
                fast_linked: HashSet::new(),
                established_relay: HashSet::new(),
                schedule: RelaySchedule::default(),
                inflight: HashMap::new(),
                attempts: Vec::new(),
                peak_occupied: 0,
            }
        }

        fn tick(&mut self, now_ms: i64, fail: DialEnds) {
            self.inflight.retain(|_, expires_at| *expires_at > now_ms);
            let mut connected = self.fast_linked.clone();
            connected.extend(self.established_relay.iter().cloned());
            let mut held = self.established_relay.clone();
            held.extend(self.inflight.keys().cloned());
            let targets = self.schedule.pick_targets(
                &self.identities,
                &self.me,
                &connected,
                &held,
                MAX_RELAY_CIRCUITS,
                now_ms,
            );
            let occupied = self.established_relay.len() + self.inflight.len() + targets.len();
            self.peak_occupied = self.peak_occupied.max(occupied);
            assert!(
                occupied <= MAX_RELAY_CIRCUITS,
                "并发占用（已建 {} + 在途 {} + 新拨 {}）突破 cap={}",
                self.established_relay.len(),
                self.inflight.len(),
                targets.len(),
                MAX_RELAY_CIRCUITS
            );
            for (peer, _) in targets {
                assert!(
                    !self.inflight.contains_key(&peer),
                    "在途 peer 被重选：{peer}"
                );
                assert!(
                    !self.established_relay.contains(&peer),
                    "已建 relay 的 peer 被重选/轮换：{peer}"
                );
                assert!(
                    !self.fast_linked.contains(&peer),
                    "已有高速直连的 peer 被选中：{peer}"
                );
                self.attempts.push((now_ms, peer.clone()));
                if matches!(fail, DialEnds::Timeout) {
                    self.inflight
                        .insert(peer, now_ms + (RELAY_NEGOTIATE_TIMEOUT_SECS as i64) * 1000);
                }
            }
        }

        fn tried(&self) -> HashSet<String> {
            self.attempts.iter().map(|(_, peer)| peer.clone()).collect()
        }

        fn first_attempt_ms(&self) -> HashMap<String, i64> {
            let mut first = HashMap::new();
            for (now, peer) in &self.attempts {
                first.entry(peer.clone()).or_insert(*now);
            }
            first
        }

        fn attempts_of(&self, peer: &str) -> usize {
            self.attempts.iter().filter(|(_, p)| p == peer).count()
        }
    }

    fn run_ticks(sim: &mut RelayPeerSim, start_ms: i64, ticks: usize, fail: DialEnds) {
        let step = (RELAY_RENDEZVOUS_SECS as i64) * 1000;
        for i in 0..ticks {
            sim.tick(start_ms + i as i64 * step, fail);
        }
    }

    fn ticks_per_cycle() -> usize {
        (RELAY_PHASE_CYCLE_MS / (RELAY_RENDEZVOUS_SECS as i64 * 1000)) as usize
    }

    #[derive(Clone, Copy)]
    struct PairAttempt {
        start: i64,
        until: i64,
        day: u64,
    }

    #[test]
    fn relay_failure_classes_merge_same_stage_and_keep_distinct_stages_apart() {
        assert_eq!(
            relay_failure_class("stage=negotiate_held 已连上中转服务器 server=1.2.3.4:59993"),
            "negotiate_held"
        );
        assert_eq!(
            relay_failure_class("invalid v2 handshake (stage=session_v2_verify peer=gosslan-bbb)"),
            "session_v2_verify"
        );
        assert_eq!(
            relay_failure_class("v2 confirmation failed: eof (stage=session_v2_confirm peer=p)"),
            "session_v2_confirm"
        );
        assert_eq!(relay_failure_class("连接失败: refused"), "connect");
        assert_eq!(relay_failure_class("连接超时（5s 内未建立）"), "connect");
        assert_eq!(relay_failure_class("握手超时（5s）"), "other");
        // 同一对端同一阶段即使 server/细节变化也必须是同一个键；不同阶段必须不同键。
        assert_eq!(
            relay_failure_key("gosslan-bbb", "negotiate_held"),
            relay_failure_key("gosslan-bbb", "negotiate_held")
        );
        assert_ne!(
            relay_failure_key("gosslan-bbb", "negotiate_held"),
            relay_failure_key("gosslan-bbb", "session_v2_verify"),
            "held 与 V2 握手失败必须分开限频，否则真正的握手异常会被离线超时压掉"
        );
        assert_eq!(
            relay_stage_for_failure_class("negotiate_held"),
            "waiting_peer",
            "held 只能显示为等待窗口未获响应，不能显示成对方没开中转"
        );
        assert_eq!(
            relay_stage_for_failure_class("session_v2_verify"),
            "session_failed"
        );
        assert_eq!(relay_stage_for_failure_class("identity"), "identity_failed");
        assert_eq!(
            relay_stage_for_failure_class("negotiate_rejected"),
            "server_rejected"
        );
        assert_eq!(relay_stage_for_failure_class("connect"), "unreachable");
    }

    /// 两端的纯逻辑配对仿真：各自维护 `RelaySchedule` 与单条在途尝试；尝试保持
    /// `RELAY_NEGOTIATE_TIMEOUT_SECS`（服务器登记窗口），两端通道哈希的 UTC 日期
    /// 相同且两条尝试时间有交集时才算配对成功。`skew_b_ms` 是 B 相对 A 的时钟偏差，
    /// `start_a_ms` / `start_b_ms` 是两端任务起跑时刻（相对真实时间），`pause` 模拟
    /// 双端同时休眠的区间（休眠中的在途 socket/定时器全部失效）。
    #[allow(clippy::too_many_arguments)]
    fn simulate_relay_pairing(
        id_a: &str,
        id_b: &str,
        base_real_ms: i64,
        skew_b_ms: i64,
        start_a_ms: i64,
        start_b_ms: i64,
        horizon_ms: i64,
        pause: Option<(i64, i64)>,
    ) -> Option<i64> {
        let mut sched_a = RelaySchedule::default();
        let mut sched_b = RelaySchedule::default();
        let ids_a = vec![(id_b.to_string(), "pk-b".to_string())];
        let ids_b = vec![(id_a.to_string(), "pk-a".to_string())];
        let empty = HashSet::new();
        let mut a: Option<PairAttempt> = None;
        let mut b: Option<PairAttempt> = None;
        let step = RELAY_RENDEZVOUS_SECS as i64 * 1000;
        let hold = RELAY_NEGOTIATE_TIMEOUT_SECS as i64 * 1000;
        let mut real = 0;
        while real <= horizon_ms {
            if pause.is_some_and(|(from, to)| real >= from && real < to) {
                a = None;
                b = None;
                real += step;
                continue;
            }
            if a.is_some_and(|x| x.until <= real) {
                a = None;
            }
            if b.is_some_and(|x| x.until <= real) {
                b = None;
            }
            if real >= start_a_ms && a.is_none() {
                let local_now = base_real_ms + real;
                if !sched_a
                    .pick_targets(&ids_a, id_a, &empty, &empty, MAX_RELAY_CIRCUITS, local_now)
                    .is_empty()
                {
                    a = Some(PairAttempt {
                        start: real,
                        until: real + hold,
                        day: relay_epoch_day(local_now),
                    });
                }
            }
            if real >= start_b_ms && b.is_none() {
                let local_now = base_real_ms + real + skew_b_ms;
                if !sched_b
                    .pick_targets(&ids_b, id_b, &empty, &empty, MAX_RELAY_CIRCUITS, local_now)
                    .is_empty()
                {
                    b = Some(PairAttempt {
                        start: real,
                        until: real + hold,
                        day: relay_epoch_day(local_now),
                    });
                }
            }
            if let (Some(x), Some(y)) = (a, b) {
                if x.start <= y.until && y.start <= x.until && x.day == y.day {
                    return Some(real);
                }
            }
            real += step;
        }
        None
    }

    /// 两端时钟任意偏移（含任务起跑时刻不在 2s tick 边界）时，连续两槽的尝试段都
    /// 必有交集；这是「偏差 ≥10s 就永远 held」那类故障的纯数学反例防线。
    #[test]
    fn relay_active_window_overlaps_for_every_clock_offset() {
        let base = 1_700_000_000_000;
        for phase in 0..RELAY_PHASE_SLOTS {
            for offset in (0..RELAY_PHASE_CYCLE_MS).step_by(1_000) {
                let overlap = (0..RELAY_PHASE_CYCLE_MS).step_by(1_000).any(|t| {
                    relay_phase_due(phase, base + t) && relay_phase_due(phase, base + t + offset)
                });
                assert!(
                    overlap,
                    "phase={phase} offset={offset}ms 时两端尝试段没有交集（会永久配不上）"
                );
            }
        }
    }

    /// 0 / 1 / 2 / 5 / 9 / 10 / 15 / 30 / 60s 时钟偏差，加上两端不同的起跑时刻：
    /// 都必须在有限时间内完成配对，不能长期 held。
    #[test]
    fn relay_pairing_survives_clock_offsets_up_to_sixty_seconds() {
        let ids = ("gosslan-aaa", "gosslan-bbb");
        // 取 UTC 正午，确保本用例不跨日（跨日另有专门用例）。
        let base = (1_700_000_000_000 / 86_400_000) * 86_400_000 + 12 * 3_600_000;
        for skew in [
            0_i64, 1_000, 2_000, 5_000, 9_000, 10_000, 15_000, 30_000, 60_000,
        ] {
            for (start_a, start_b) in [(0, 0), (700, 0), (0, 1_300), (900, 1_900)] {
                let paired = simulate_relay_pairing(
                    ids.0, ids.1, base, skew, start_a, start_b, 180_000, None,
                );
                assert!(
                    paired.is_some(),
                    "偏差 {skew}ms、起跑 ({start_a},{start_b})ms 时两端始终没配上"
                );
                let at = paired.unwrap();
                assert!(
                    at <= 90_000,
                    "偏差 {skew}ms 时配对耗时 {at}ms 超过 2 个周期以上（疑似节奏错开）"
                );
            }
        }
    }

    /// 跨 UTC 日期：两端在零点两侧各算一天时不能配对；双方都进入同一天后必须自动
    /// 恢复（不做主动双通道，避免同一对好友被配出两条电路）。
    #[test]
    fn relay_pairing_recovers_after_utc_date_boundary() {
        let ids = ("gosslan-aaa", "gosslan-bbb");
        let day = 86_400_000_i64;
        let midnight = (1_700_000_000_000 / day + 1) * day;
        let base = midnight - 10_000;
        // A 走到零点后 10s 进入新的一天；B 的时钟快 60s，一开始就在新的一天。
        let paired = simulate_relay_pairing(ids.0, ids.1, base, 60_000, 0, 0, 180_000, None)
            .expect("双方进入同一天后必须恢复配对");
        assert!(
            paired >= 10_000,
            "A 尚未跨日（{paired}ms）时不应被配到不同日期的通道"
        );
        // 反方向：A 快 60s、B 慢 30s；B 在真实时间 30s 后才跨日。
        let base2 = midnight - 10_000;
        let paired2 = simulate_relay_pairing(ids.0, ids.1, base2, -30_000, 0, 0, 180_000, None)
            .expect("双方进入同一天后必须恢复配对");
        assert!(
            paired2 >= 40_000,
            "B 尚未跨日（{paired2}ms）时不应被配到不同日期的通道"
        );
    }

    /// 系统休眠 90s（期间 socket/定时器失效）后恢复：双方都重新进入尝试段并完成
    /// 配对，而不是因为 attempts 账本或旧相位永久卡住。
    #[test]
    fn relay_pairing_recovers_after_system_sleep() {
        let ids = ("gosslan-aaa", "gosslan-bbb");
        let day_start: i64 = (1_700_000_000_000 / 86_400_000) * 86_400_000;
        let phase = relay_pair_phase(ids.0, ids.1);
        let window = RELAY_PHASE_WINDOW_MS;
        let noon = day_start + 12 * 3_600_000;
        // 把起点对齐到「该对好友的尝试段刚刚结束」的位置：前 6s 不会配对，
        // 之后双端休眠 90s，再靠恢复后的尝试段配对。
        let slot_start = noon - noon.rem_euclid(window) + phase as i64 * window;
        let base = slot_start + RELAY_ACTIVE_WINDOW_MS;
        let paired =
            simulate_relay_pairing(ids.0, ids.1, base, 0, 0, 0, 210_000, Some((6_000, 96_000)))
                .expect("休眠恢复后必须重新配对");
        assert!(
            paired >= 96_000,
            "休眠期间（{paired}ms）不可能配对成功，说明仿真或产品逻辑有误"
        );
        assert!(
            paired <= 96_000 + 45_000,
            "唤醒后 {paired}ms 才配对，超过一个周期 + 余量"
        );
    }

    /// 16 个候选、cap=8：失败不会卡在头部；完整相位周期内每个候选都至少被拨一次，
    /// 任何时刻并发占用不超过 8，而且首轮不再恰好是 DB 的前 8 个。
    #[test]
    fn sixteen_eligible_candidates_all_get_a_turn_under_cap_eight() {
        for fail in [DialEnds::Immediately, DialEnds::Timeout] {
            let identities = bound_peers("peer", 16);
            let mut sim = RelayPeerSim::new("me-a", identities.clone());
            run_ticks(&mut sim, 0, ticks_per_cycle() + 2, fail);
            let tried = sim.tried();
            assert_eq!(
                tried.len(),
                16,
                "16 个候选都必须在完整相位周期内被尝试，实得 {}（{fail:?}）",
                tried.len()
            );
            assert!(
                sim.peak_occupied <= MAX_RELAY_CIRCUITS,
                "并发占用峰值 {} 越过 cap={MAX_RELAY_CIRCUITS}",
                sim.peak_occupied
            );

            let mut first: Vec<(i64, String)> = sim
                .first_attempt_ms()
                .into_iter()
                .map(|(peer, at)| (at, peer))
                .collect();
            first.sort();
            let first8: HashSet<String> = first.into_iter().take(8).map(|(_, peer)| peer).collect();
            let db_head8: HashSet<String> = identities
                .iter()
                .take(8)
                .map(|(id, _)| id.clone())
                .collect();
            assert_ne!(
                first8, db_head8,
                "调度必须打散 DB 顺序，不能每次都拨前 8 个"
            );
            assert!(
                tried.iter().any(|peer| !db_head8.contains(peer)),
                "必须有 DB 头部之外的候选被拨到（{fail:?}）"
            );
        }
    }

    /// 29 个候选（>8，且至少一个相位组超过 cap=8）：同一相位组内按 attempts 轮转；
    /// 两轮内所有候选都被拨到，占用峰值压到 8 但绝不越过。
    #[test]
    fn overloaded_phase_group_rotates_without_exceeding_cap_eight() {
        let identities = bound_peers("peer", 29);
        let phase_three: HashSet<String> = identities
            .iter()
            .filter(|(id, _)| relay_pair_phase("me-b", id) == 3)
            .map(|(id, _)| id.clone())
            .collect();
        assert!(
            phase_three.len() > MAX_RELAY_CIRCUITS,
            "测试前提：该相位组必须超过 cap（实得 {}）",
            phase_three.len()
        );

        let mut sim = RelayPeerSim::new("me-b", identities);
        run_ticks(&mut sim, 0, ticks_per_cycle() * 2 + 2, DialEnds::Timeout);
        let tried = sim.tried();
        assert_eq!(
            tried.len(),
            29,
            "两轮内 29 个候选都应被尝试，实得 {}",
            tried.len()
        );
        assert_eq!(
            sim.peak_occupied, MAX_RELAY_CIRCUITS,
            "应有相位组把 cap=8 占满"
        );
        assert!(
            sim.attempts.len() > 29,
            "第二周期仍应重试失败候选，而不是停在首轮（实得 {} 次尝试）",
            sim.attempts.len()
        );
        // 首轮没能挤进 cap 的组员必须在后续周期的相位窗口里被补上。
        let first = sim.first_attempt_ms();
        let late: Vec<i64> = phase_three
            .iter()
            .filter_map(|peer| first.get(peer).copied())
            .filter(|at| *at >= RELAY_PHASE_WINDOW_MS * 3)
            .collect();
        assert!(
            !late.is_empty(),
            "超过 cap 的组员应在后续周期被轮转到（phase3 首次尝试时刻 {:?}）",
            phase_three
                .iter()
                .filter_map(|peer| first.get(peer).copied())
                .collect::<Vec<_>>()
        );
    }

    /// 健康 relay 电路稳定持有：已建立 relay 的 peer 永远不再进候选，也不被拆/轮换。
    #[test]
    fn healthy_established_relay_circuits_are_not_rotated() {
        let identities = bound_peers("peer", 29);
        let established: HashSet<String> = id_set(&["peer-0", "peer-5", "peer-12"]);
        let mut sim = RelayPeerSim::new("me-b", identities);
        sim.established_relay = established.clone();
        run_ticks(&mut sim, 0, ticks_per_cycle() * 2 + 2, DialEnds::Timeout);

        for peer in &established {
            assert_eq!(
                sim.attempts_of(peer),
                0,
                "已建 relay 的 {peer} 不得被重新拨/轮换"
            );
        }
        let expected: HashSet<String> = sim
            .identities
            .iter()
            .map(|(id, _)| id.clone())
            .filter(|id| !established.contains(id))
            .collect();
        assert_eq!(
            sim.tried(),
            expected,
            "除健康 relay 外的 26 个候选都必须被公平尝试"
        );
        assert!(sim.peak_occupied <= MAX_RELAY_CIRCUITS);
    }

    /// 已建 relay / 在途都跳过且都占配额：held 满 8 时本轮一个都不补；腾出一个名额
    /// 也只补 1 个，绝不把 held/connected 里的 peer 重选回来。
    #[test]
    fn existing_relay_and_inflight_peers_are_not_reselected() {
        let identities = bound_peers("peer", 16);
        let connected = id_set(&["peer-0", "peer-1"]);
        let mut held: HashSet<String> = id_set(&[
            "peer-2", "peer-3", "peer-4", "peer-5", "peer-6", "peer-7", "peer-8", "peer-9",
        ]);
        let mut schedule = RelaySchedule::default();

        let full: Vec<(String, String)> =
            schedule.pick_targets(&identities, "me", &connected, &held, MAX_RELAY_CIRCUITS, 0);
        assert!(
            full.is_empty(),
            "held({}) 已占满 cap=8，本轮不能补新目标：{full:?}",
            held.len()
        );

        held.remove("peer-9");
        let targets = schedule.pick_targets(
            &identities,
            "me",
            &connected,
            &held,
            MAX_RELAY_CIRCUITS,
            10_000,
        );
        assert!(
            targets.len() <= 1,
            "腾出 1 个名额后本轮最多补 1 个，实得 {targets:?}"
        );
        assert!(
            targets
                .iter()
                .all(|(id, _)| !held.contains(id) && !connected.contains(id)),
            "不得重选已有电路/在途/高速直连 peer：{targets:?}"
        );
    }

    /// 空公钥（未绑定/脏行）不得进候选，也不得占走 cap 名额。
    #[test]
    fn unbound_or_empty_key_friends_are_not_relay_candidates() {
        let identities = vec![
            ("peer-bound".to_string(), "pk-bound".to_string()),
            ("peer-unbound".to_string(), String::new()),
        ];
        let empty = HashSet::new();
        let out = pick_relay_targets(&identities, "me", &empty, &empty, MAX_RELAY_CIRCUITS);
        assert_eq!(
            out,
            vec![("peer-bound".to_string(), "pk-bound".to_string())],
            "没有绑定 Ed25519 公钥的 peer 不能走公网中继"
        );

        let mut schedule = RelaySchedule::default();
        let mut seen = HashSet::new();
        for now_ms in (0..=RELAY_PHASE_CYCLE_MS).step_by(2000) {
            for (id, _) in schedule.pick_targets(
                &identities,
                "me",
                &empty,
                &empty,
                MAX_RELAY_CIRCUITS,
                now_ms,
            ) {
                seen.insert(id);
            }
        }
        assert_eq!(seen, id_set(&["peer-bound"]));
    }

    /// 相位是 pair 对称的、由 wall-clock 决定的：不依赖本机方向/好友顺序/任务启动时刻。
    #[test]
    fn relay_pair_phase_is_symmetric_and_wall_clock_based() {
        let phase = relay_pair_phase("gosslan-aaa", "gosslan-bbb");
        assert!(phase < RELAY_PHASE_SLOTS);
        assert_eq!(
            phase,
            relay_pair_phase("gosslan-bbb", "gosslan-aaa"),
            "两端对同一对好友必须落到同一相位"
        );
        assert_eq!(relay_due_phase(-5), 0);
        assert_eq!(relay_due_phase(0), 0);
        assert_eq!(relay_due_phase(RELAY_PHASE_WINDOW_MS - 1), 0);
        assert_eq!(relay_due_phase(RELAY_PHASE_WINDOW_MS), 1);
        assert_eq!(relay_due_phase(RELAY_PHASE_WINDOW_MS * 4), 0);
        assert_eq!(relay_due_phase(RELAY_PHASE_WINDOW_MS * 4 + 1), 0);
        assert_eq!(
            RELAY_PHASE_WINDOW_MS,
            RELAY_NEGOTIATE_TIMEOUT_SECS as i64 * 1000
        );
    }

    #[allow(clippy::type_complexity)]
    fn mutual_identities(
        prefix: &str,
        n: usize,
        reverse_common: bool,
    ) -> (Vec<(String, String)>, Vec<(String, String)>) {
        let common = bound_peers(prefix, n - 1);
        let mut a = vec![("me-b".to_string(), "pk-me-b".to_string())];
        a.extend(common.clone());
        let mut b = vec![("me-a".to_string(), "pk-me-a".to_string())];
        if reverse_common {
            b.extend(common.into_iter().rev());
        } else {
            b.extend(common);
        }
        (a, b)
    }

    fn first_overlapping_mutual_attempt(
        a_attempts: &[(i64, String)],
        b_attempts: &[(i64, String)],
    ) -> Option<(i64, i64)> {
        let timeout_ms = (RELAY_NEGOTIATE_TIMEOUT_SECS as i64) * 1000;
        let mut best: Option<(i64, i64)> = None;
        for (ta, pa) in a_attempts {
            if pa != "me-b" {
                continue;
            }
            for (tb, pb) in b_attempts {
                if pb != "me-a" {
                    continue;
                }
                if (*ta - *tb).abs() < timeout_ms {
                    let candidate = (*ta, *tb);
                    if best.map_or(true, |(x, y)| candidate.0.max(candidate.1) < x.max(y)) {
                        best = Some(candidate);
                    }
                }
            }
        }
        best
    }

    /// 两端都 >8 个候选、好友表顺序不同、起跑时间不同、所有拨号反复失败/超时：
    /// 必定在确定性上界（双方都在线后一个相位周期）内出现同一通道的双向重叠尝试。
    ///
    /// 同一 pair 的 channel_hash 由两端对称算出（此处直接用 relay_seal 验证）；
    /// 两端各在对方窗口内拨出 ⇒ 服务器能把两条登记配成同一条电路。
    #[test]
    fn two_sides_with_many_peers_and_different_orders_eventually_overlap() {
        let day = 20_260_000u64;
        let timeout_ms = (RELAY_NEGOTIATE_TIMEOUT_SECS as i64) * 1000;
        let channel_a = relay_seal::channel_hash("pk-me-a", "pk-me-b", "me-a", "me-b", day);
        let channel_b = relay_seal::channel_hash("pk-me-b", "pk-me-a", "me-b", "me-a", day);
        assert_eq!(channel_a, channel_b, "同一对好友的通道哈希必须两端一致");
        let expected_channel_hex = relay_seal::channel_hex(&channel_a);
        assert_eq!(expected_channel_hex.len(), 64);

        let step_ms = (RELAY_RENDEZVOUS_SECS as i64) * 1000;
        let ticks = ticks_per_cycle() * 2 + 10;
        for n in [16usize, 29] {
            for reverse_common in [false, true] {
                for fail in [DialEnds::Immediately, DialEnds::Timeout] {
                    for (start_a, start_b) in [
                        (0i64, 0i64),
                        (0, 7_000),
                        (7_000, 0),
                        (3_000, 17_000),
                        (11_000, 11_000),
                    ] {
                        let (a_ids, b_ids) = mutual_identities("peer", n, reverse_common);
                        let mut a = RelayPeerSim::new("me-a", a_ids);
                        let mut b = RelayPeerSim::new("me-b", b_ids);
                        let mut events: Vec<(i64, bool)> = Vec::new();
                        for k in 0..ticks {
                            events.push((start_a + k as i64 * step_ms, false));
                            events.push((start_b + k as i64 * step_ms, true));
                        }
                        events.sort_by_key(|(now, _)| *now);
                        for (now, is_b) in events {
                            if is_b {
                                b.tick(now, fail);
                            } else {
                                a.tick(now, fail);
                            }
                        }

                        let overlap = first_overlapping_mutual_attempt(&a.attempts, &b.attempts);
                        let Some((ta, tb)) = overlap else {
                            panic!(
                                "N={n} reverse={reverse_common} fail={fail:?} start=({start_a},{start_b}) \
                                 未出现双向重叠；A→B={:?} B→A={:?}",
                                a.attempts
                                    .iter()
                                    .filter(|(_, p)| p == "me-b")
                                    .map(|(t, _)| *t)
                                    .collect::<Vec<_>>(),
                                b.attempts
                                    .iter()
                                    .filter(|(_, p)| p == "me-a")
                                    .map(|(t, _)| *t)
                                    .collect::<Vec<_>>(),
                            );
                        };
                        assert!((ta - tb).abs() < timeout_ms);
                        let both_online = start_a.max(start_b);
                        assert!(
                            ta.max(tb) <= both_online + RELAY_PHASE_CYCLE_MS,
                            "N={n} reverse={reverse_common} fail={fail:?} start=({start_a},{start_b})：\
                             重叠应在一个相位周期内出现，实得 A@{ta} B@{tb}，双方在线起点 {both_online}"
                        );
                        assert!(
                            a.peak_occupied <= MAX_RELAY_CIRCUITS
                                && b.peak_occupied <= MAX_RELAY_CIRCUITS,
                            "两侧并发占用都不得超过 cap=8"
                        );
                    }
                }
            }
        }
    }

    // ─────────────────── 候选筛选：Bluetooth-only 不再抑制中继 ───────────────────

    /// 只有 BLE 链路时不抑制中继；LAN / Routed / Relay（含与 BLE 并存）才跳过。
    #[test]
    fn relay_link_roles_only_fast_direct_suppresses_relay_and_never_counts_bluetooth() {
        let cases: &[(&str, &[PathKind], bool, bool)] = &[
            ("ble-only", &[PathKind::Bluetooth], false, false),
            ("lan", &[PathKind::Lan], true, false),
            ("routed", &[PathKind::Routed], true, false),
            ("relay", &[PathKind::Relay], true, true),
            (
                "ble+lan",
                &[PathKind::Bluetooth, PathKind::Lan],
                true,
                false,
            ),
            (
                "ble+routed",
                &[PathKind::Bluetooth, PathKind::Routed],
                true,
                false,
            ),
            (
                "ble+relay",
                &[PathKind::Bluetooth, PathKind::Relay],
                true,
                true,
            ),
        ];
        for (peer, kinds, expect_fast, expect_relay) in cases {
            let roles = relay_link_roles(kinds);
            assert_eq!(
                roles.fast_direct, *expect_fast,
                "{peer}: fast_direct 判定错误"
            );
            assert_eq!(roles.relay, *expect_relay, "{peer}: relay 判定错误");
        }

        // 端到端（纯逻辑）：BLE-only 的 peer 仍会被调度器在完整周期内拨到；
        // 有 LAN/Routed/Relay 的 peer 一次都不会被选中。
        let identities: Vec<(String, String)> = cases
            .iter()
            .map(|(peer, _, _, _)| ((*peer).to_string(), format!("pk-{peer}")))
            .collect();
        let (connected, via_relay) =
            relay_links_snapshot(cases.iter().map(|(peer, kinds, _, _)| (*peer, *kinds)));
        assert_eq!(
            connected,
            id_set(&[
                "lan",
                "routed",
                "relay",
                "ble+lan",
                "ble+routed",
                "ble+relay"
            ])
        );
        assert_eq!(via_relay, id_set(&["relay", "ble+relay"]));

        let mut schedule = RelaySchedule::default();
        let mut tried = HashSet::new();
        for now_ms in (0..=RELAY_PHASE_CYCLE_MS).step_by(2000) {
            for (id, _) in schedule.pick_targets(
                &identities,
                "me",
                &connected,
                &via_relay,
                MAX_RELAY_CIRCUITS,
                now_ms,
            ) {
                tried.insert(id);
            }
        }
        assert_eq!(
            tried,
            id_set(&["ble-only"]),
            "只有 BLE-only 的 peer 应进中继候选；LAN/Routed/Relay 均跳过"
        );
    }

    // ─────────────────── 经"假中继"的端到端 ───────────────────

    /// 最小假中继：**照文档实现**（读掉两条 `GSRL1` 首行，然后把两边拼成双向字节管道，
    /// 之后一个字节都不看）。用它而不是真 Node 服务器，是为了让这条链路能在 `cargo test`
    /// 里跑；协议契约本身由服务器仓库自己的 8 条自测钉住。
    async fn dumb_relay(mut a: DuplexStream, mut b: DuplexStream) {
        for s in [&mut a, &mut b] {
            let mut line = Vec::new();
            loop {
                let byte = s.read_u8().await.unwrap_or(b'\n');
                if byte == b'\n' || line.len() > 512 {
                    break;
                }
                line.push(byte);
            }
        }
        // 首行之后：只搬字节。
        let _ = copy_bidirectional(&mut a, &mut b).await;
    }

    struct Side {
        w: TcpSender,
        r: TcpReceiver,
    }

    /// 两个客户端各拿一条管道，中间夹一个假中继。
    fn wire() -> (Side, Side, tokio::task::JoinHandle<()>) {
        let (cli_a, srv_a) = duplex(1024);
        let (cli_b, srv_b) = duplex(1024);
        let relay = tokio::spawn(dumb_relay(srv_a, srv_b));
        let (ar, aw) = split(cli_a);
        let (br, bw) = split(cli_b);
        (
            Side {
                w: TcpSender::new(aw),
                r: TcpReceiver::new(ar),
            },
            Side {
                w: TcpSender::new(bw),
                r: TcpReceiver::new(br),
            },
            relay,
        )
    }

    fn dial_for(channel_hex: &str, peer_id: &str, peer_ed25519: &str) -> RelayDial {
        RelayDial {
            server: "127.0.0.1:59993".parse().unwrap(),
            token: "shared-token".to_string(),
            channel_hex: channel_hex.to_string(),
            peer_id: peer_id.to_string(),
            peer_ed25519: peer_ed25519.to_string(),
        }
    }

    /// **本文件最重要的一条测试**：两端经"只会组网"的中继完成协商，然后
    /// 用既有的 `write_bytes`/`read_bytes` 互换帧。它同时钉住四件事 ——
    /// ① 首行/协商线的序列与服务器契约兼容；② 密封后上层帧格式逐字节不变；
    /// ③ 逐字节读确实避开了"吞掉第一条帧"；④ 双向同时发不会死锁。
    #[tokio::test]
    async fn two_peers_negotiate_and_exchange_frames_through_the_pipe() {
        let (sk_a, pk_a) = ident();
        let (sk_b, pk_b) = ident();
        let (id_a, id_b) = ("gosslan-aaa", "gosslan-bbb");
        let ch = relay_seal::channel_hex(&relay_seal::channel_hash(&pk_a, &pk_b, id_a, id_b, 1));
        let (mut sa, mut sb, relay) = wire();
        let da = dial_for(&ch, id_b, &pk_b);
        let db = dial_for(&ch, id_a, &pk_a);

        let ha = tokio::spawn(async move {
            relay_negotiate(&mut sa.w, &mut sa.r, id_a, &sk_a, &da)
                .await
                .unwrap();
            (sa.w, sa.r)
        });
        let hb = tokio::spawn(async move {
            relay_negotiate(&mut sb.w, &mut sb.r, id_b, &sk_b, &db)
                .await
                .unwrap();
            (sb.w, sb.r)
        });
        let (mut aw, mut ar) = ha.await.unwrap();
        let (mut bw, mut br) = hb.await.unwrap();

        // 每一趟都必须**边写边读**：假中继与两端串起来的有效缓冲只有 1024 字节，
        // 先写完再读会让写侧填满管道后永久等待一个还没开始的读者 —— 那是测试的
        // 写法错，不是链路错（生产上 writer_loop 与 reader_loop 本来就是两个任务）。
        let (wt, rd) = tokio::join!(
            write_bytes(&mut aw, b"{\"type\":\"heartbeat\"}"),
            read_bytes(&mut br)
        );
        wt.expect("A 写入必须成功");
        assert_eq!(rd.expect("B 读取必须成功"), b"{\"type\":\"heartbeat\"}");

        // B → A：一条比链路缓冲大得多的帧（走"一条记录横跨多次 socket 读"的密文路径）
        let big = vec![0x33u8; 40_000];
        let (wt, rd) = tokio::join!(write_bytes(&mut bw, &big), read_bytes(&mut ar));
        wt.unwrap();
        assert_eq!(rd.unwrap(), big);

        // A → B：再来一条小的，证明两个方向的计数器没有互相打断
        let (wt, rd) = tokio::join!(write_bytes(&mut aw, b"tail"), read_bytes(&mut br));
        wt.unwrap();
        assert_eq!(rd.unwrap(), b"tail");

        relay.abort();
    }

    /// fail-closed：绑定值与对端真实身份不符（口令被外人共用 / 服务器串线 / 对方重装）
    /// ⇒ 两端都必须 `Err`，不得有一端"成功"而另一端卡住，也不得降级成明文。
    #[tokio::test]
    async fn negotiation_fails_closed_when_identity_does_not_match() {
        let (sk_a, pk_a) = ident();
        let (sk_b, _pk_b) = ident();
        let (_sk_evil, pk_evil) = ident(); // 谁也不是的第三把钥
        let (id_a, id_b) = ("gosslan-aaa", "gosslan-bbb");
        // 通道哈希按"pk_a ↔ pk_evil"算：B 的真实公钥与 A 绑定的 evil 值都不符
        let ch = relay_seal::channel_hex(&relay_seal::channel_hash(&pk_a, &pk_evil, id_a, id_b, 1));
        let (mut sa, mut sb, relay) = wire();
        let da = dial_for(&ch, id_b, &pk_evil);
        let db = dial_for(&ch, id_a, &pk_evil);

        let ha =
            tokio::spawn(
                async move { relay_negotiate(&mut sa.w, &mut sa.r, id_a, &sk_a, &da).await },
            );
        let hb =
            tokio::spawn(
                async move { relay_negotiate(&mut sb.w, &mut sb.r, id_b, &sk_b, &db).await },
            );
        let ra = ha.await.unwrap();
        let rb = hb.await.unwrap();
        assert!(ra.is_err(), "A 侧必须失败：{:?}", ra.ok());
        assert!(rb.is_err(), "B 侧必须失败：{:?}", rb.ok());
        // 两边的失败理由要能各自读出来（用户要按这个决定"改口令"还是"重新加好友"）
        let (ka, ea) = ra.unwrap_err();
        let (kb, eb) = rb.unwrap_err();
        assert!(ea.contains("协商"), "A 侧理由该说协商：{ea}");
        assert!(eb.contains("协商"), "B 侧理由该说协商：{eb}");
        // 档位必须是 `PeerIdentity`：**准入与配对都成功了、只是身份不符** —— 把它报成
        // `Rejected` 会把该"重新加好友"的人指引去改口令（那两个动作互斥）。
        assert_eq!(ka, RelayProbeKind::PeerIdentity, "A 侧档位错了：{ea}");
        assert_eq!(kb, RelayProbeKind::PeerIdentity, "B 侧档位错了：{eb}");
        relay.abort();
    }

    /// 对端只发首行、从不发协商线 ⇒ 必须超时失败，而不是永久挂住。
    /// （永久挂住的代价是那条电路占着一个 `DialGuard` 与一条 socket。）
    #[tokio::test]
    async fn negotiate_times_out_when_peer_never_speaks() {
        let (sk_a, pk_a) = ident();
        let (_sk_b, pk_b) = ident();
        let ch = relay_seal::channel_hex(&relay_seal::channel_hash(
            &pk_a,
            &pk_b,
            "gosslan-aaa",
            "gosslan-bbb",
            1,
        ));
        let (cli_a, mut srv_a) = duplex(1024);
        let (ar, aw) = split(cli_a);
        let mut w = TcpSender::new(aw);
        let mut r = TcpReceiver::new(ar);
        // 假中继只吃掉 A 的首行，然后**停在那里什么都不转发**（对端始终不出现）。
        // 必须让 `srv_a` 一直活着：任务一结束就把这一半边 drop 掉的话，cli_a 会立刻
        // 收到 broken pipe，A 在写协商线那步就失败了 —— 那就变成在测另一件事。
        let sink = tokio::spawn(async move {
            let mut discard = Vec::new();
            let mut byte = [0u8; 1];
            while let Ok(1) = srv_a.read(&mut byte).await {
                if byte[0] == b'\n' {
                    break;
                }
                discard.push(byte[0]);
            }
            // 读完首行后不再读、也不再写，但**不退出**：把 socket 留住。
            std::future::pending::<()>().await;
        });
        let dial = dial_for(&ch, "gosslan-bbb", &pk_b);
        let started = std::time::Instant::now();
        // 真实超时是 10s，测试里用 timeout 提前判失败：只要证明它**不是**立刻 Ok，
        // 且卡在读取协商线那一步（首行与协商线都已写出）。
        let res = tokio::time::timeout(
            std::time::Duration::from_millis(300),
            relay_negotiate(&mut w, &mut r, "gosslan-aaa", &sk_a, &dial),
        )
        .await;
        assert!(res.is_err(), "对端不说话时必须还没返回");
        assert!(started.elapsed() < std::time::Duration::from_secs(2));
        sink.abort();
    }
}
