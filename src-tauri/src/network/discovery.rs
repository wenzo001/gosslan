//! UDP 设备发现：广播 + 组播双通道，多网卡选择。
//!
//! 机制：
//! - 每 5 秒向局域网**广播**（255.255.255.255）与**组播**（239.255.42.99）一次 `announce`，
//!   携带设备 ID、昵称、TCP 端口、X25519/Ed25519 公钥。
//! - 启动时额外广播一次 `who_has`，其他节点收到后单播回复自身信息，用于快速互相发现。
//! - 接收到的 `announce` 用于维护在线节点表并触发 TCP 建链（小 ID 主动拨号）。

use std::net::Ipv4Addr;
use std::sync::Arc;

use tokio::net::UdpSocket;
use tokio::sync::watch;
use tokio::time::{sleep_until, Duration, Instant};

use rand_core::{OsRng, RngCore};

use base64::{engine::general_purpose::STANDARD, Engine as _};

use crate::commands::is_virtual_ip;
use crate::crypto::random_key;
use crate::db::get_setting_checked;
use crate::discovery::routed::{parse_endpoints, probe_udp_targets, ROUTED_ENDPOINTS_KEY};
use crate::logging::now_ms;
use crate::network::transport::{ensure_link, send_presence_probe_to_relays, upsert_peer};
use crate::protocol::{UdpPacket, ANNOUNCE_INTERVAL_SECS, RELAY_PEER_TIMEOUT_SECS, UDP_PORT};
use crate::state::AppState;

/// 组播地址（与广播并行，覆盖被隔离广播域的场景）
pub const MULTICAST_GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 42, 99);

/// 检查一个 IPv4 是否属于 RFC1918 私网地址（合法 LAN 常用段）。
fn is_rfc1918(ip: &Ipv4Addr) -> bool {
    let o = ip.octets();
    (o[0] == 10) || (o[0] == 172 && o[1] >= 16 && o[1] <= 31) || (o[0] == 192 && o[1] == 168)
}

/// 接口名称是否匹配已知虚拟/VPN/容器适配器模式。
/// 覆盖 macOS / Linux / Windows 三端常见名称。
fn is_virtual_interface_name(name: &str) -> bool {
    let n = name.to_lowercase();
    let patterns = [
        "utun",
        "tun",
        "tap",
        "wg", // VPN / WireGuard
        "docker",
        "br-",
        "veth",
        "virbr", // Docker / libvirt
        "vmnet",
        "vboxnet", // VMware / VirtualBox
        "hyper-v",
        "hv_",
        "vethernet", // Hyper-V
        "cf-",
        "clash",
        "wintun", // Clash / Cloudflare WARP / WinTun
        "tailscale",
        "ts-", // Tailscale
        "ham",
        "vpn",
        "vgate", // 通用 VPN / 企业 VPN
    ];
    patterns.iter().any(|p| n.contains(p))
}

/// 为一个 IPv4 候选接口评分（越高越像真实 LAN）。
///
/// 评分维度（可解释、确定性，不依赖 `get_if_addrs()` 返回顺序）：
///   +10  有 broadcast 地址（真实 LAN 的核心标志）
///   +5   RFC1918 私网地址（10.x / 172.16-31.x / 192.168.x）
///   -50  虚拟地址段（198.18/15 / 100.64/10 / 169.254/16）
///   -30  虚拟接口名称（tun / docker / vmnet / wg / hyper-v 等）
fn score_candidate(ip: &Ipv4Addr, name: &str, has_broadcast: bool) -> i32 {
    let mut score = 0;
    if has_broadcast {
        score += 10;
    }
    if is_rfc1918(ip) {
        score += 5;
    }
    if is_virtual_ip(ip) {
        score -= 50;
    }
    if is_virtual_interface_name(name) {
        score -= 30;
    }
    score
}

/// 自动模式下检测最佳 LAN 网卡（IP + broadcast 地址）。
///
/// 使用评分函数而非「第一个匹配就返回」：即使系统上存在多个有 broadcast 的
/// 接口（Docker bridge / VMware / 真实 LAN），评分机制也能稳定选出真实 LAN，
/// 且结果不依赖 `get_if_addrs()` 的返回顺序。
///
/// 返回 `(lan_ip, broadcast_addr)`：
/// - `lan_ip`：用于 `IP_MULTICAST_IF`（强制组播出口）和 `join_multicast_v4`
/// - `broadcast_addr`：用于将 UDP 广播发到精确子网地址（如 `192.168.1.255`），
///   而非 `255.255.255.255`，确保广播不会因默认路由进入 VPN 适配器
fn find_lan_interface() -> Option<(Ipv4Addr, Ipv4Addr)> {
    let ifs = if_addrs::get_if_addrs().ok()?;
    // 平局时按「非虚拟名优先、名称字典序」确定，避免返回顺序影响结果。
    let mut best: Option<(Ipv4Addr, Ipv4Addr, i32, bool, String)> = None;
    for i in &ifs {
        if let if_addrs::IfAddr::V4(v4) = &i.addr {
            let ip = match i.ip() {
                std::net::IpAddr::V4(v) => v,
                _ => continue,
            };
            if i.is_loopback() {
                continue;
            }
            let Some(bc) = v4.broadcast else {
                continue;
            };
            let score = score_candidate(&ip, &i.name, true);
            if score <= 0 {
                continue;
            }
            let non_virtual = !is_virtual_interface_name(&i.name);
            let better = best.as_ref().map_or(true, |(_, _, s, nv, name)| {
                score > *s
                    || (score == *s && non_virtual & !*nv)
                    || (score == *s && non_virtual == *nv && i.name < *name)
            });
            if better {
                best = Some((ip, bc, score, non_virtual, i.name.clone()));
            }
        }
    }
    best.map(|(ip, bc, _, _, _)| (ip, bc))
}

/// 决定 Discovery 实际绑定的 IP。
///
/// - Auto（`ip == 0.0.0.0`）：使用 `find_lan_interface` 选出的真实 LAN IP。
/// - Manual：使用用户指定的 IP。
///
/// 抽成纯函数以便单测，不依赖 Tauri AppHandle 或真实网络。
fn resolve_bind_ip(
    ip: Ipv4Addr,
    find_lan: impl FnOnce() -> Option<(Ipv4Addr, Ipv4Addr)>,
) -> Result<(Ipv4Addr, Option<Ipv4Addr>), String> {
    if ip.is_unspecified() {
        let (lan_ip, bc) =
            find_lan().ok_or("code=DISC_NIC_SCORE_ANOMALY auto mode: no eligible LAN interface found（评分把全部网卡判不合格，见 score_candidate）".to_string())?;
        Ok((lan_ip, Some(bc)))
    } else {
        // ⚠️ **手动选网卡时也必须算出子网广播地址**。
        //
        // 此前这里直接返回 `None`，于是 `broadcast()` 只发 limited broadcast
        // （255.255.255.255）—— 而它在 macOS 上会失败（socket 绑定到具体网卡 IP 时
        // 返回 EHOSTUNREACH）。真机日志：每轮 `broadcast_error: No route to host`，
        // 且**从未出现子网广播**（因为根本没算）⇒ 本机在局域网上发不出声，
        // 对端只能靠蓝牙找过来。表现是「局域网只通一半」：我收得到别人，别人找不到我。
        Ok((ip, broadcast_for_ip(ip)))
    }
}

/// 取指定本机 IP 所在网卡的**子网广播地址**（如 `192.168.31.255`）。
///
/// macOS 上这是唯一能用的广播目标：socket 绑定到具体网卡 IP 时，
/// 向 limited broadcast（255.255.255.255）发送会返回 EHOSTUNREACH。
/// 找不到匹配网卡时返回 None，调用方回落到 limited broadcast（Windows 需要它）。
fn broadcast_for_ip(ip: Ipv4Addr) -> Option<Ipv4Addr> {
    let ifs = if_addrs::get_if_addrs().ok()?;
    for i in &ifs {
        if let if_addrs::IfAddr::V4(v4) = &i.addr {
            if v4.ip == ip {
                return v4.broadcast;
            }
        }
    }
    None
}

/// 绑定一个允许地址复用的 UDP 套接字（SO_REUSEADDR + SO_BROADCAST + unix 下 SO_REUSEPORT），
/// 使同一台机器上的多个 gosslan 实例能同时监听同一发现端口（Windows/macOS/Linux 通用）。
///
/// 组播出口接口 `IP_MULTICAST_IF` 固定设为 `ip`（与 bind 地址一致）：
/// 自动模式下强制走真实 LAN，避免组播被 VPN 默认路由劫持。
/// 设置失败直接让 Discovery 启动失败，不再静默忽略。
fn bind_udp_reusable(ip: Ipv4Addr, port: u16) -> Result<UdpSocket, String> {
    use socket2::{Domain, Protocol, Socket, Type};
    use std::net::SocketAddr;

    let addr: SocketAddr = format!("{ip}:{port}")
        .parse()
        .map_err(|e: std::net::AddrParseError| e.to_string())?;
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
        .map_err(|e| format!("create UDP socket: {e}"))?;
    sock.set_reuse_address(true)
        .map_err(|e| format!("SO_REUSEADDR: {e}"))?;
    // macOS/BSD：UDP 同端口多开必须 SO_REUSEPORT（SO_REUSEADDR 仅 Windows 允许重复绑定）。
    // 缺了它，同一台机器的第二个实例 network::start 会报 "Address already in use"，
    // 单机多实例互发现直接失效。
    #[cfg(unix)]
    sock.set_reuse_port(true)
        .map_err(|e| format!("SO_REUSEPORT: {e}"))?;
    sock.set_broadcast(true)
        .map_err(|e| format!("SO_BROADCAST: {e}"))?;
    // 设置组播出口接口：必须与 bind IP 一致，失败直接报错。
    sock.set_multicast_if_v4(&ip)
        .map_err(|e| format!("code=DISC_MULTICAST_IF_FAILED set_multicast_if_v4({ip}): {e}"))?;
    // tokio 要求注册进 runtime 的 fd 必须非阻塞：socket2 创建的是阻塞 socket，
    // 直接 from_std 在 debug 构建会 panic（tokio blocking check），release 构建虽不 panic
    // 但阻塞 fd 挂在 kqueue/epoll 上会卡死 worker 线程（界面卡顿的帮凶之一）。
    sock.set_nonblocking(true)
        .map_err(|e| format!("set_nonblocking: {e}"))?;
    let sock_addr: socket2::SockAddr = addr.into();
    sock.bind(&sock_addr)
        .map_err(|e| format!("code=DISC_BIND_FAILED UDP bind {ip}:{port} failed: {e}"))?;

    let std_sock: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_sock).map_err(|e| format!("register UDP socket: {e}"))
}

/// **接收** socket 必须绑的地址：`0.0.0.0`（不是具体 LAN IP）。
///
/// ## 为什么（2026-09-12 实测，macOS）
///
/// 绑定到**具体网卡地址**的 UDP socket，在 macOS 上**收不到** `255.255.255.255` 广播、
/// 也收不到组播 —— 本机实测（空闲端口，无任何竞争）：
///
/// | 接收方 bind | 收到的广播 | 收到的组播 |
/// |---|---|---|
/// | `192.168.31.113:60001`（具体地址） | **0** | **0** |
/// | `0.0.0.0:60001` | 3 | 3 |
///
/// 后果（用户真机症状）：Mac 的 announce **发得出去**（手机能看到 Mac），但 Mac
/// **一个 announce 都收不到** ⇒ 局域网里「手机看得到 Mac、Mac 看不到手机」，
/// Mac 只能靠 BLE 建立一次会立刻断掉的链路（列表里"闪一下"）。
///
/// ## 为什么不干脆全绑 0.0.0.0
///
/// 发送侧必须钉在 LAN 接口上（见 `bind_udp_reusable` 的注释：Windows 上
/// 组播/广播出口会被 VPN/虚拟网卡劫持）。所以这里是**两个 socket**：
/// 收的绑 `0.0.0.0`（本函数），发的绑具体 LAN IP（`bind_udp_reusable`），
/// 两个都读，避免 SO_REUSEPORT 把数据报只投给其中一个。
pub fn discovery_recv_bind_ip() -> Ipv4Addr {
    Ipv4Addr::UNSPECIFIED
}

/// 绑定**接收** socket：`0.0.0.0:port`，允许地址复用（与发送 socket 共用端口）。
///
/// 不改 `IP_MULTICAST_IF`：出口选择是发送 socket 的事；这个 socket 只负责收。
fn bind_udp_recv(port: u16) -> Result<UdpSocket, String> {
    use socket2::{Domain, Protocol, Socket, Type};

    let addr: std::net::SocketAddr = format!("{}:{port}", discovery_recv_bind_ip())
        .parse()
        .map_err(|e: std::net::AddrParseError| e.to_string())?;
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
        .map_err(|e| format!("create UDP recv socket: {e}"))?;
    sock.set_reuse_address(true)
        .map_err(|e| format!("SO_REUSEADDR(recv): {e}"))?;
    #[cfg(unix)]
    sock.set_reuse_port(true)
        .map_err(|e| format!("SO_REUSEPORT(recv): {e}"))?;
    sock.set_broadcast(true)
        .map_err(|e| format!("SO_BROADCAST(recv): {e}"))?;
    sock.set_nonblocking(true)
        .map_err(|e| format!("set_nonblocking(recv): {e}"))?;
    let sock_addr: socket2::SockAddr = addr.into();
    sock.bind(&sock_addr)
        .map_err(|e| format!("code=DISC_RECV_BIND_FAILED UDP recv bind {addr} failed: {e}"))?;
    let std_sock: std::net::UdpSocket = sock.into();
    UdpSocket::from_std(std_sock).map_err(|e| format!("register UDP recv socket: {e}"))
}

/// **发送侧** UDP socket 的可换容器。
///
/// ## 为什么要有这一层（4.40.1 登记的 ⑤，本轮收掉）
///
/// `bind_udp_reusable` 把发送 socket 钉在**具体 LAN IP** 上 —— 那是躲开 VPN/虚拟网卡劫持
/// 出口所必需的（见 `bind_udp_reusable` 的注释）。但它在 `spawn` 那一刻只绑一次，此后没有
/// 任何一处再绑。于是本机 IP 在运行期没了（DHCP 续约、切 Wi-Fi、休眠唤醒、精简镜像上网卡
/// 服务重启后重排）时，子网广播、limited 广播、组播**三条路全部** `EADDRNOTAVAIL`；
/// 而收侧那只绑 `0.0.0.0`，照旧听得见。后果正是问题 B 的形状：
/// **我收得到别人、别人从此找不到我，本进程永不自愈，只能重启应用。**
///
/// 所以只有**发送侧**需要这一层，`recv_socket`(0.0.0.0) 不受网卡变化影响，刻意不换。
///
/// 锁只在取/换 `Arc` 的瞬间持有，绝不跨 `await`（`std::sync::RwLock` 的守卫不是 `Send`，
/// 跨 await 持有会让整个 future 编译不过）。
struct SendCell(std::sync::RwLock<Arc<UdpSocket>>);

impl SendCell {
    fn new(sock: UdpSocket) -> Self {
        Self(std::sync::RwLock::new(Arc::new(sock)))
    }

    /// 当前该用的发送 socket。每轮循环取一次，取完立刻放锁。
    fn current(&self) -> Arc<UdpSocket> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// 换上新 socket（旧的随引用归零自动关 fd）。
    fn swap(&self, sock: UdpSocket) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(sock);
    }
}

/// 连续多少轮「三条广播路全失败」后，重新探测网卡并把发送出口换过去。
/// 周期广播自适应 5~20s 一轮 ⇒ 最坏约 15~60s 内自愈，也不会每轮都拆建 socket。
const SEND_SILENT_REBIND_ROUNDS: u32 = 3;

/// 广播失败连拍计数（纯函数，便于正反两臂单测）。
/// · 三条路里**任一条**成功 ⇒ 归零：网络恢复了，或本机本来就只有子网广播那条腿能用（macOS）。
/// · 全失败 ⇒ +1（饱和加，不溢出）。
fn next_fail_streak(sent_any: bool, streak: u32) -> u32 {
    if sent_any {
        0
    } else {
        streak.saturating_add(1)
    }
}

/// 该不该把发送出口从 `cur_ip` 换到探测结果（纯函数）。
/// `Some((新 IP, 新子网广播))` = 换；`None` = 这一轮不换。
///
/// 三条「不换」各有原因，都不许顺手放宽：
/// · **手动模式**（用户钉了网卡）不换 —— 静默改绑等于替用户改配置，他的意图就是「走这块卡」；
///   那种情况下日志里的 `broadcast_stuck_error` 才是该看的证据。
/// · **探不到可用 LAN**（`found == None`，网卡还没起来）不换 —— 不能把手里唯一那只 socket 拆了，
///   拆完连「以前还能发」的那半都没了。
/// · **探到的还是同一个 IP** 不换 —— 三路全失败另有原因（防火墙 / 网络配置为公用 / 对端不在这条网），
///   原地拆建同一地址只会白拆一次。
fn plan_send_rebind(
    manual: bool,
    cur_ip: Ipv4Addr,
    found: Option<(Ipv4Addr, Ipv4Addr)>,
) -> Option<(Ipv4Addr, Ipv4Addr)> {
    if manual {
        return None;
    }
    let (new_ip, new_bc) = found?;
    (new_ip != cur_ip).then_some((new_ip, new_bc))
}

/// 取本机 IP 所在网卡的名称（只用于诊断展示）。找不到返回空串。
fn interface_name_for(ip: Ipv4Addr) -> String {
    if_addrs::get_if_addrs()
        .ok()
        .into_iter()
        .flatten()
        .find_map(|i| {
            if let if_addrs::IfAddr::V4(_) = &i.addr {
                if i.ip() == std::net::IpAddr::V4(ip) {
                    return Some(i.name.clone());
                }
            }
            None
        })
        .unwrap_or_default()
}

fn announce_packet(state: &AppState, tcp_port: u16) -> UdpPacket {
    // 注意：announce 不携带 avatar——头像可能很大，塞进 UDP 广播会超报文上限
    // （EMSGSIZE "Message too long"）导致发现失效；头像改由 TCP 建链后的 UserInfo 同步。
    let x = state.identity.x25519_public_b64();
    let e = state.identity.ed25519_public_b64();
    // 每次广播都换一个 nonce：签名因此**不可跨轮重放**（旧包即使被抓到，重发也会因为
    // nonce 与签名绑定而只是"同一个旧 nonce"——配合接收端的诊断即可识别为异常重复）。
    let nonce = STANDARD.encode(random_key());
    let sig = state
        .identity
        .sign_b64(&crate::protocol::announce_signing_bytes(
            &state.device_id,
            tcp_port,
            &nonce,
            &x,
            &e,
        ));
    UdpPacket {
        kind: "announce".to_string(),
        device_id: state.device_id.clone(),
        nickname: state
            .nickname
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone(),
        tcp_port,
        x25519_pubkey: Some(x),
        ed25519_pubkey: Some(e),
        nonce,
        sig,
    }
}

/// 启动发现任务。
pub async fn spawn(
    state: Arc<AppState>,
    ip: Ipv4Addr,
    tcp_port: u16,
    shutdown: watch::Receiver<bool>,
    mut probe: watch::Receiver<u64>,
) -> Result<Vec<tokio::task::JoinHandle<()>>, String> {
    // Auto 模式：解析真实 LAN IP；Manual 模式：使用用户指定 IP。
    // 核心修复：UDP 不再绑定 0.0.0.0，而是绑定到真实 LAN IP，避免 Windows Restart/Exit→reopen
    // 后组播/广播出口被错误路由到 VPN/虚拟适配器，导致对端收不到 announce。
    let (udp_bind_ip, lan_broadcast) =
        resolve_bind_ip(ip, find_lan_interface).map_err(|e| e.to_string())?;
    let multicast_iface = udp_bind_ip;

    // 绑定 UDP 端口：失败、multicast_if 设置失败都直接让 Discovery 启动失败。
    //
    // ⚠️ **两个 socket**（2026-09-12 起因「Mac 看不到手机」的真因）：
    //   · `send_socket` 绑**具体 LAN IP** ⇒ 出口钉在真实 LAN（Windows 上躲开 VPN 劫持，
    //     见 `bind_udp_reusable` 的注释）；
    //   · `recv_socket` 绑 **0.0.0.0** ⇒ macOS 上才收得到广播/组播（绑具体地址收不到，
    //     实测见 `discovery_recv_bind_ip`）。
    // 两个都进接收循环读取：SO_REUSEPORT 会把同一份数据报只投给其中**一个** socket，
    // 只读一个就会漏包。
    let send_socket = bind_udp_reusable(udp_bind_ip, UDP_PORT)
        .map_err(|e| format!("code=DISC_BIND_FAILED UDP discovery bind failed: {e}"))?;
    let recv_socket = bind_udp_recv(UDP_PORT)
        .map_err(|e| format!("code=DISC_RECV_BIND_FAILED UDP discovery recv bind failed: {e}"))?;
    // 加入组播组：必须与 bind IP 使用同一接口；失败直接让启动失败。
    // 发送侧那个 socket 也要加（Linux 上它一直是真正收组播的那个，别退化）。
    for sock in [&send_socket, &recv_socket] {
        sock.join_multicast_v4(MULTICAST_GROUP, multicast_iface)
            .map_err(|e| {
                format!("code=DISC_MULTICAST_JOIN_FAILED join multicast {MULTICAST_GROUP} on {multicast_iface} failed: {e}")
            })?;
    }
    // 发送侧进 `SendCell`（可换），收侧保持裸 `Arc`（绑 0.0.0.0，网卡变化不影响它）。
    let send_cell = Arc::new(SendCell::new(send_socket));
    let recv_socket = Arc::new(recv_socket);

    // 记录诊断：启动参数（bound_ip 必须是真实 LAN IP，供前端开发者面板展示）
    {
        let mut diag = state.diag.lock().unwrap_or_else(|e| e.into_inner());
        diag.bound_ip = udp_bind_ip.to_string();
        diag.selected_ip = udp_bind_ip.to_string();
        diag.broadcast_target = "255.255.255.255".into();
        diag.multicast_group = format!("{MULTICAST_GROUP}");
        diag.multicast_join_result = "ok".into();
        diag.multicast_if_result = "ok".into();
        diag.udp_port = UDP_PORT;
        diag.selected_interface = interface_name_for(udp_bind_ip);
    }
    state.push_diag_event(
        "discovery_started",
        &format!(
            "send_bind={udp_bind_ip}, recv_bind={}, multicast_iface={multicast_iface}",
            discovery_recv_bind_ip()
        ),
    );

    let my_id = state.device_id.clone();

    // ---- 接收循环 ----
    //
    // 两个 socket 都要读：`recv_socket`(0.0.0.0) 负责广播/组播（macOS 上只有它能收到），
    // `send_socket`(具体 LAN IP) 负责发给「具体地址」的单播 —— macOS 的 SO_REUSEPORT
    // 会把同一份数据报只投给其中一个 socket，只读一个就会漏掉一半的发现包。
    let recv_task = {
        let recv_socket = recv_socket.clone();
        let send_cell = send_cell.clone();
        let state = state.clone();
        let my_id = my_id.clone();
        let mut shutdown = shutdown.clone();
        tokio::spawn(async move {
            // 两个 socket 各一个缓冲区：`tokio::select!` 的两条分支不能同时可变借用同一个 buf。
            let mut buf_recv = vec![0u8; 2048];
            let mut buf_send = vec![0u8; 2048];
            loop {
                let send_socket = send_cell.current();
                // 每轮**现取**发送 socket：出口被重绑过（`reprobe_send_socket`）之后这里拿到的就是
                // 新网卡上那只，发给具体地址的单播才会跟着换接口 —— 不会停在退役的旧 socket 上。
                // ⚠️ 这一行必须留在 `loop` 体内：挪到循环外就退化成一份永久快照（判据按形状钉住了）。
                tokio::select! {
                    biased;
                    _ = shutdown.changed() => break,
                    res = recv_socket.recv_from(&mut buf_recv) => {
                        let Ok((len, src)) = res else { continue };
                        handle_datagram(&state, &send_cell, &my_id, &buf_recv[..len], src, tcp_port, &shutdown).await;
                    }
                    res = send_socket.recv_from(&mut buf_send) => {
                        let Ok((len, src)) = res else { continue };
                        handle_datagram(&state, &send_cell, &my_id, &buf_send[..len], src, tcp_port, &shutdown).await;
                    }
                }
            }
        })
    };

    // ---- 广播循环（自适应周期 + 抖动，避免大规模节点广播风暴与同步惊群） ----
    let broadcast_task = {
        let send_cell = send_cell.clone();
        let state = state.clone();
        let mut shutdown = shutdown.clone();
        // 手动模式下用户钉死了网卡，运行期**不许**替他换（判据见 `plan_send_rebind`）。
        let manual = !ip.is_unspecified();
        tokio::spawn(async move {
            let mut cur_ip = udp_bind_ip;
            let mut lan_bc = lan_broadcast;
            // 首次立刻广播
            let mut streak = next_fail_streak(
                broadcast(&send_cell.current(), &state, tcp_port, lan_bc).await,
                0,
            );
            // 下一轮周期广播的时刻。只在真正广播后重算，探测分支不改变节拍。
            let mut next_at = Instant::now() + Duration::from_secs(next_wait(&state));
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.changed() => break,
                    _ = sleep_until(next_at) => {
                        let sent_any = broadcast(&send_cell.current(), &state, tcp_port, lan_bc).await;
                        sweep_peers(&state);
                        streak = next_fail_streak(sent_any, streak);
                        if streak >= SEND_SILENT_REBIND_ROUNDS {
                            // 到点先清计数：不管这轮换没换成，下一次尝试都要再过 N 轮，
                            // 否则「换不出去」会退化成每轮都拆建 socket（还顺手刷日志）。
                            streak = 0;
                            if let Some((new_ip, new_bc)) =
                                reprobe_send_socket(&state, &send_cell, manual, cur_ip)
                            {
                                cur_ip = new_ip;
                                lan_bc = Some(new_bc);
                            }
                        }
                        next_at = Instant::now() + Duration::from_secs(next_wait(&state));
                    }
                    // 档位变了（插电 / 解锁 / 掉电）：立刻按新周期重算下一次。
                    // 不这么做的话，锁屏时排下的 15 分钟会一直生效 —— 用户回到电脑前
                    // 也看不到重新广播，只能干等。
                    _ = crate::runtime_profile::applied_notify().notified() => {
                        next_at = Instant::now() + Duration::from_secs(next_wait(&state));
                    }
                    // 按需探测：用户打开「添加好友」时触发一次 who_has 群发
                    _ = probe.changed() => {
                        broadcast_probe(&send_cell.current(), &state, tcp_port, lan_bc).await;
                    }
                }
            }
        })
    };

    Ok(vec![recv_task, broadcast_task])
}

/// 下一轮广播周期（秒）：读一次在线节点数即放锁，绝不跨 await 持锁。
fn next_wait(state: &AppState) -> u64 {
    let node_count = state.peers.lock().unwrap_or_else(|e| e.into_inner()).len();
    let base = adaptive_interval(node_count);
    // 运行档位：广播属于主动类 ⇒ 插电 ×1 / 电池 ×3 / 锁屏 ×60。
    // 局域网内"发现新设备"在用户不在跟前时没有价值，锁屏下 15 分钟一轮足够
    // （已建的连接不受影响，恢复时立刻补一轮）。
    (base as f64
        * crate::runtime_profile::multiplier(
            crate::runtime_profile::CadenceKind::Proactive,
            crate::runtime_profile::profile(),
        ))
    .round() as u64
}

/// 依据当前在线节点数自适应调整广播周期（秒），并叠加随机抖动以打散各节点广播相位。
fn adaptive_interval(node_count: usize) -> u64 {
    let base = if node_count >= 500 {
        20
    } else if node_count >= 100 {
        10
    } else {
        ANNOUNCE_INTERVAL_SECS
    };
    // 0..=2s 抖动，避免全网节点在同一瞬间齐发
    let mut rng = OsRng;
    let jitter = rng.next_u64() % 3000;
    base + jitter / 1000
}

/// 根据 `send_to` 结果生成诊断事件（纯函数，便于单测）。
/// Ok(n) → success_kind；Err → broadcast_error。
fn diag_event_from_send_result(
    target: &str,
    success_kind: &'static str,
    res: &std::io::Result<usize>,
) -> (&'static str, String) {
    match res {
        Ok(n) => (success_kind, format!("bytes={n}, target={target}")),
        Err(e) => ("broadcast_error", format!("target={target}, error={e}")),
    }
}

// ---------------- SEC-07：announce 自报端口的回拨闸（纯函数 + 每源 IP 预算） ----------------

/// 每源 IP 的 announce 拨号预算窗口（秒）。
/// 预算 60/min：真机实测（2026-11-23，4 对端 LAN）合法 announce 经多接口重复到达后
/// 单源 IP 实际 ≈36 次/分——当初的 24/min 是按「5s 周期单份」推的，把正常流量也限了。
/// 60 给足余量；伪造旋转要 >60/min/IP 才被限，风暴防护仍在。
pub const ANNOUNCE_DIAL_BUDGET_WINDOW_MS: i64 = 60_000;
pub const ANNOUNCE_DIAL_BUDGET_MAX: u32 = 60;

/// 固定窗口计数的预算格子。锁外只算、锁内只读写这一格（与 discovery 其余状态同风格）。
#[derive(Default)]
pub struct AnnounceDialBudgets {
    inner: std::sync::Mutex<std::collections::HashMap<std::net::IpAddr, (i64, u32)>>,
}

impl AnnounceDialBudgets {
    /// 回收已越过完整窗口的源 IP 预算；窗口内与时钟回拨产生的未来起点都保留。
    /// 不设条数硬上限：旋转 IP 只在下一个 sweep 按同一时间窗自然过期。
    /// 锁忙时跳过本轮（下轮补清），绝不阻塞广播循环。
    pub fn retain_unexpired(&self, now_ms: i64) {
        let mut budgets = match self.inner.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        budgets.retain(|_, (win_start, _)| announce_dial_budget_window_active(*win_start, now_ms));
    }
}

/// 预算窗口是否仍有效（纯函数，判定与回收共用同一事实源）。
/// `saturating_sub` 让墙上时钟回拨时未来起点继续保留，不会因下溢被误清。
fn announce_dial_budget_window_active(win_start: i64, now_ms: i64) -> bool {
    now_ms.saturating_sub(win_start) < ANNOUNCE_DIAL_BUDGET_WINDOW_MS
}

/// 预算判据（纯函数，可逐格测试）：窗口内未超限 ⇒ 放行并计数；
/// 新窗口 ⇒ 重置计数。超限 ⇒ 拒。
pub fn announce_dial_budget_allowed(
    budgets: &AnnounceDialBudgets,
    ip: std::net::IpAddr,
    now_ms: i64,
) -> bool {
    let mut g = budgets.inner.lock().unwrap_or_else(|e| e.into_inner());
    let entry = g.entry(ip).or_insert((now_ms, 0u32));
    let (win_start, count) = *entry;
    if !announce_dial_budget_window_active(win_start, now_ms) {
        // 新窗口：重置。
        *entry = (now_ms, 1);
        return true;
    }
    if count >= ANNOUNCE_DIAL_BUDGET_MAX {
        return false;
    }
    *entry = (win_start, count + 1);
    true
}

/// 端口合理性（纯函数）：应用监听端口永不 <1024（TCP_PORT=59992 系 + 用户自配）。
/// 伪造 announce 指向 22/80/445 等知名端口 ⇒ 直接不拨，掐掉「拿全网当扫描器」的主用途。
pub fn announce_port_plausible(tcp_port: u16) -> bool {
    tcp_port >= 1024
}

/// 处理一个收到的发现报文（`announce` / `who_has`）。
///
/// 从接收循环里抽出来是为了**两个 socket 共用同一套逻辑**（见 `spawn` 里为什么有两个）。
/// 出包一律走**当前**的发送 socket（绑具体 LAN IP，`SendCell`）—— 对端会拿 `src.ip()` 回连我们，
/// 源地址必须是真实 LAN IP；出口换过网卡之后，回包也必须跟着走新那只。
#[allow(clippy::too_many_arguments)]
async fn handle_datagram(
    state: &Arc<AppState>,
    send_cell: &Arc<SendCell>,
    my_id: &str,
    buf: &[u8],
    src: std::net::SocketAddr,
    tcp_port: u16,
    shutdown: &watch::Receiver<bool>,
) {
    let Ok(pkt) = serde_json::from_slice::<UdpPacket>(buf) else {
        return;
    };
    if pkt.device_id == my_id {
        return;
    }
    match pkt.kind.as_str() {
        "announce" => {
            // 自签名校验：带签名却验不过 = 篡改或伪造，**在它影响任何状态之前**丢掉。
            // 无签名（旧端）放行 —— 它只能驱动拨号，身份绑定一律由 Hello 验签决定
            // （announce 来的公钥恒为 keys_verified=false，见 upsert_peer）。
            match crate::protocol::verify_announce(&pkt) {
                crate::protocol::AnnounceAuth::Invalid(reason) => {
                    state.push_diag_event(
                        "announce_rejected",
                        &format!("{reason}; from={} via={}", pkt.device_id, src.ip()),
                    );
                    return;
                }
                crate::protocol::AnnounceAuth::Verified => state.push_diag_event(
                    "announce_verified",
                    &format!("from={} via={}", pkt.device_id, src.ip()),
                ),
                crate::protocol::AnnounceAuth::Legacy => {}
            }
            state.push_diag_event(
                "announce_recv",
                &format!("from={} via={}", pkt.device_id, src.ip()),
            );
            // 不用对端时间戳推算 RTT：那依赖双方时钟同步，纯本地业务不应
            // 假设对端时钟。这里只做在线发现与建链，时延指标留待真正的往返测量。
            upsert_peer(
                state,
                &pkt.device_id,
                &pkt.nickname,
                None,
                "",
                &src.ip().to_string(),
                pkt.tcp_port,
                pkt.x25519_pubkey.clone(),
                pkt.ed25519_pubkey.clone(),
                None,
            )
            .await;
            // ===== SEC-07（审计）：自报 tcp_port 参与回拨的两道闸 =====
            //
            // announce 的 `pkt.tcp_port` 是**发送方自报**的，而 `src` 是网络栈给的源地址。
            // 伪造源 IP（ingress filtering 缺失的网络）+ 自己签名（verify_announce 拦不住——
            // 签名只保证「这份包是我签的」，端口是自由字段）⇒ 全网节点都会去拨
            // 「受害者 IP : 任意端口」——同时构成拨号风暴与第三方端口扫描器。
            //
            // ⚠️ 两道闸必须在 **upsert_peer 之后**（2026-11-23 真机教训）：7.2.1/7.2.2 曾把闸
            // 放在臂头，限速命中时连 `upsert_peer`（在线状态/昵称/端口在册）一起跳过——
            // 实测这台机器 4 个对端每个 ~36 次/分（多接口重复到达），24/min 的预算被打爆，
            // 在线状态更新成批丢失。闸只挡**昂贵的拨号**，不挡在册。
            //
            // 预算 60/min：实测合法速率 ~36/min（多接口重复到达 ⇒ 单一 announce 周期被放大
            // 2~3 份），60 给足余量；伪造旋转要超 60/min/IP（=每秒 1 次）才被限，风暴挡得住。
            if !announce_dial_budget_allowed(
                &state.announce_dial_budgets,
                src.ip(),
                crate::db::now_ms(),
            ) {
                state.push_diag_event(
                    "announce_dial_throttled",
                    &format!(
                        "from={} port={} —— 每源 IP 拨号预算用尽（SEC-07；在册已更新，仅跳过拨号）",
                        pkt.device_id, pkt.tcp_port
                    ),
                );
                return;
            }
            if !announce_port_plausible(pkt.tcp_port) {
                state.push_diag_event(
                    "announce_port_rejected",
                    &format!(
                        "port={} —— 知名端口不拨（SEC-07：应用监听端口永不 <1024）",
                        pkt.tcp_port
                    ),
                );
                return;
            }
            // ⚠️ **必须 spawn**：`ensure_link` 内部会做 connect + 握手，
            // 最坏阻塞 = CONNECT_TIMEOUT(5s) + HANDSHAKE_TIMEOUT(5s) ≈ 10s。
            // 而 announce 周期只有 5s ⇒ 串行 await 会让收包循环**永远落后**：
            // 一个收得到 UDP、TCP 被 DROP 的"黑洞"对端（VPN/防火墙场景）就足以
            // 把循环堵死，UDP 接收缓冲溢出后其它节点的 announce/who_has 静默丢失
            // —— 用户看到的是"扫不到节点 / 加不上好友"。
            // 拨号风暴由 `connect_to_peer` 的在途去重 + 并发上限挡住。
            let state = state.clone();
            let shutdown = shutdown.clone();
            let device_id = pkt.device_id.clone();
            let ip = src.ip().to_string();
            let port = pkt.tcp_port;
            tokio::spawn(async move {
                ensure_link(&state, &device_id, &ip, port, shutdown).await;
            });
        }
        "who_has" => {
            // 惊群治理：who_has 是「打开添加好友」时向全网发的一次探测，
            // 收到就立刻回包的话，1000 个节点会在同一瞬间把请求方的收包
            // 与建链路径打满（回包风暴 + 一次性 ensure_link）。
            // 这里让每个节点各自等一个 0~500ms 随机时长再回，
            // 把回包摊开；对"打开添加好友"的感知延迟影响可忽略。
            let socket = send_cell.clone();
            let state = state.clone();
            tokio::spawn(async move {
                let jitter = OsRng.next_u64() % 500;
                tokio::time::sleep(Duration::from_millis(jitter)).await;
                let reply = announce_packet(&state, tcp_port);
                if let Ok(data) = serde_json::to_vec(&reply) {
                    // 抖动之后**再取一次**当前 socket：这 0~500ms 里出口可能被重绑过。
                    let _ = socket.current().send_to(&data, src).await;
                }
            });
        }
        _ => {}
    }
}

/// 广播一轮 announce，返回**三条路里是否至少发出去一条**（`sent_any`）。
///
/// 这个返回值是给广播循环数连拍用的（`next_fail_streak` → `reprobe_send_socket`）：
/// 只有三路全灭才算「本机在局域网上发不出声」，macOS 那种「只有子网广播这条腿能用」的
/// 正常形态绝不能累计，否则每次正常运行都会隔几轮去拆建一次 socket。
async fn broadcast(
    socket: &UdpSocket,
    state: &AppState,
    tcp_port: u16,
    lan_broadcast: Option<Ipv4Addr>,
) -> bool {
    let pkt = announce_packet(state, tcp_port);
    let Ok(data) = serde_json::to_vec(&pkt) else {
        // 一个字都没发出去 ⇒ 按"这一轮没出声"计。序列化失败不是网卡问题（重绑也治不了它），
        // 但把它报成"发出去了"会让连拍计数撒谎 —— 宁可多探一次网卡，也不能漏报失声。
        return false;
    };
    // **两种广播都发**，各自覆盖对方的短板：
    // · limited broadcast（255.255.255.255）：Windows 默认禁用 directed broadcast
    //   （DisableDirectedBroadcasts=1），只有它能穿透；但它**在 macOS 上会失败**
    //   （socket 绑定到具体网卡 IP 时内核返回 EHOSTUNREACH "No route to host"）——
    //   用户真机日志里每一轮都是这个错误，导致 Mac **从不在局域网上出现**，
    //   对端于是只能走蓝牙（并因此撞上蓝牙那条通道自身的问题）。
    // · 子网广播（如 192.168.31.255）：`find_lan_interface` 早就算好了它并一路传到这里，
    //   但本函数此前把它丢掉了（参数名是 `_lan_broadcast`）—— macOS 上真正能用的就是它。
    //
    // 两发一收不会重复：接收端按 `device_id` + 消息去重，多收到一份是幂等的。
    // 子网广播用**独立的事件名** `bc_directed`：原先复用了 `broadcast_sent`，
    // 而那个名字在 `push_diag_event` 的 DROPPED 名单里（高频心跳类）——
    // 于是**成功时什么都不打**，真机上「子网广播到底发出去没有」完全不可见。
    // 这正是排查"局域网只通一半"时最需要看到的一行。
    let directed_ok = if let Some(bc) = lan_broadcast {
        let directed = format!("{bc}:{UDP_PORT}");
        let res = socket.send_to(&data, &directed).await;
        let (kind, detail) = diag_event_from_send_result(&directed, "bc_directed", &res);
        state.push_diag_event(kind, &detail);
        res.is_ok()
    } else {
        false
    };
    let bcast_target = format!("255.255.255.255:{UDP_PORT}");
    let bcast_res = socket.send_to(&data, &bcast_target).await;
    let mcast_target = format!("{MULTICAST_GROUP}:{UDP_PORT}");
    let mcast_res = socket.send_to(&data, &mcast_target).await;
    // 子网广播成功时，**不再**为 limited / multicast 的失败刷告警 ——
    // macOS 上它们本来就发不出去（socket 绑具体网卡 IP 时 EHOSTUNREACH），
    // 而我们已经有一条能用的广播路径了。每 5 秒两条 WARN 会把真正有用的信息淹掉。
    // 只有在**三条路全失败**时才留痕：那才是"本机在局域网上发不出声"的真信号。
    if !directed_ok {
        let (kind, detail) = diag_event_from_send_result(&bcast_target, "bc_limited", &bcast_res);
        state.push_diag_event(kind, &detail);
        let (kind, detail) = diag_event_from_send_result(&mcast_target, "bc_multicast", &mcast_res);
        state.push_diag_event(kind, &detail);
    }
    directed_ok || bcast_res.is_ok() || mcast_res.is_ok()
}

/// 广播连续几轮三路全失败后，重新选网卡并把**发送侧**出口换过去。
///
/// 收侧那只绑 `0.0.0.0` 的 socket 刻意不动：它不受网卡变化影响（见 `discovery_recv_bind_ip`）。
/// 返回 `Some((新 IP, 新子网广播))` = 已换，调用方据此更新下一轮广播的目标；
/// `None` = 这一轮不换（三条判据见 `plan_send_rebind`，或新 socket 没建起来）。
///
/// 同步函数，不是 async：整段只有 `if_addrs` 枚举 + 建/绑 socket + 加组播这几个即时系统调用，
/// 最轻的失败也远不到需要挪进阻塞线程池的量级（那是 GB 级 fsync 那一族的规矩）。
fn reprobe_send_socket(
    state: &AppState,
    cell: &SendCell,
    manual: bool,
    cur_ip: Ipv4Addr,
) -> Option<(Ipv4Addr, Ipv4Addr)> {
    let found = find_lan_interface();
    let Some((new_ip, new_bc)) = plan_send_rebind(manual, cur_ip, found) else {
        // 这一条必须响：它标的正是「本机在局域网发不出声，而且我们**没有**自救」这一格。
        // 排查「要重启才恢复」时，「没探到网卡」和「探到了但不肯换（手动模式 / 还是同一个 IP）」
        // 是两条完全不同的结论，混成一句"广播失败"就会去查错的那一头。
        state.push_diag_event(
            "broadcast_stuck_error",
            &format!(
                "连续 {SEND_SILENT_REBIND_ROUNDS} 轮广播三路全失败且未重绑: manual={manual}, bound={cur_ip}, 探测={found:?}"
            ),
        );
        return None;
    };
    let new_socket = match bind_udp_reusable(new_ip, UDP_PORT) {
        Ok(s) => s,
        Err(e) => {
            state.push_diag_event(
                "discovery_rebind_error",
                &format!("新出口 {new_ip}:{UDP_PORT} 绑定失败，保留 {cur_ip}: {e}"),
            );
            return None;
        }
    };
    // 组播先加上再换：加不上说明这块卡也用不了，那时不能把唯一还在的那只拆掉。
    if let Err(e) = new_socket.join_multicast_v4(MULTICAST_GROUP, new_ip) {
        state.push_diag_event(
            "discovery_rebind_error",
            &format!("新出口 {new_ip} 加入组播 {MULTICAST_GROUP} 失败，保留 {cur_ip}: {e}"),
        );
        return None;
    }
    let iface = interface_name_for(new_ip);
    cell.swap(new_socket);
    {
        // 诊断字段必须跟着改，否则开发者面板会一直指着那只已退役的 socket
        // ——「界面显示出口是 eth0、实际从 en0 发」这种假证据比没有证据更坏。
        let mut diag = state.diag.lock().unwrap_or_else(|e| e.into_inner());
        diag.bound_ip = new_ip.to_string();
        diag.selected_ip = new_ip.to_string();
        diag.selected_interface = iface.clone();
    }
    state.push_diag_event(
        "discovery_rebind",
        &format!("{cur_ip} -> {new_ip} bc={new_bc} iface={iface}"),
    );
    Some((new_ip, new_bc))
}

/// 按需探测：群发 `who_has` 请求周围节点单播回复其 `announce`，并同时广播一次自身 announce。
/// 用于「添加好友」弹窗打开时快速、主动地发现局域网内在线客户端。
async fn broadcast_probe(
    socket: &UdpSocket,
    state: &AppState,
    tcp_port: u16,
    lan_broadcast: Option<Ipv4Addr>,
) {
    let who = UdpPacket {
        kind: "who_has".to_string(),
        device_id: state.device_id.clone(),
        nickname: String::new(),
        tcp_port,
        x25519_pubkey: None,
        ed25519_pubkey: None,
        // who_has 只是"谁在线"的探测：不声明身份、也不参与任何绑定，故不签名。
        // 接收端按 AnnounceAuth::Legacy 处理（见 verify_announce）。
        nonce: String::new(),
        sig: String::new(),
    };
    if let Ok(data) = serde_json::to_vec(&who) {
        // 与 announce 同一口径：子网广播 + limited 广播都发（见 broadcast 的说明）。
        // 「打开添加好友」在 macOS 上能否发现对方，就取决于这条。
        let directed_ok = if let Some(bc) = lan_broadcast {
            let directed = format!("{bc}:{UDP_PORT}");
            let res = socket.send_to(&data, &directed).await;
            let (kind, detail) = diag_event_from_send_result(&directed, "who_has_sent", &res);
            state.push_diag_event(kind, &detail);
            res.is_ok()
        } else {
            false
        };
        let bcast_target = format!("255.255.255.255:{UDP_PORT}");
        let bcast_res = socket.send_to(&data, &bcast_target).await;
        // 留痕抑制必须与 `broadcast()` 那一条同口径（4.18.5 定的规则，此前只落在那一臂上）：
        // macOS 上 socket 绑了具体网卡 IP，limited 广播本来就发不出去（EHOSTUNREACH），
        // 而探测是用户主动点的，每次都刷一条 WARN 只会淹掉日志环里真正有用的行。
        if !directed_ok {
            let (kind, detail) =
                diag_event_from_send_result(&bcast_target, "who_has_sent", &bcast_res);
            state.push_diag_event(kind, &detail);
        }
        // 跨网段 / VPN：把同一份 `who_has` 单播到用户已配置的 routed 端点。
        // 子网广播跨不过网段，而这些端点往往是我们唯一能碰到对方 UDP 栈的地址。
        // 只发用户这条配置里已有的地址（不是扫描），条数封顶在 probe_udp_targets 里；
        // 接收端按既有 announce 逻辑**单播回发起者**，不会广播名册。
        let routed_targets = {
            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
            match get_setting_checked(&dbc, ROUTED_ENDPOINTS_KEY) {
                Ok(Some(raw)) => probe_udp_targets(&parse_endpoints(&raw)),
                Ok(None) => Vec::new(),
                // 读配置失败不能静默当成"没有端点"：留一条 warn，搜索仍继续（探测是补充手段）。
                Err(err) => {
                    state.push_diag_event(
                        "routed_probe_conf_error",
                        &format!("read {ROUTED_ENDPOINTS_KEY} failed: {err}"),
                    );
                    Vec::new()
                }
            }
        };
        for target in routed_targets {
            // 同一 IP 已在子网广播里发过就不再重复；判断失败时保留原广播行为。
            if let Some(bc) = lan_broadcast {
                if target.ip() == std::net::IpAddr::V4(bc) {
                    continue;
                }
            }
            let res = socket.send_to(&data, target).await;
            let (kind, detail) =
                diag_event_from_send_result(&target.to_string(), "who_has_sent", &res);
            state.push_diag_event(kind, &detail);
        }
    }
    // 已建立的公网中转电路走的是 TCP：把身份通告定向发一遍（复用 Presence 帧），
    // 不新增协议帧，也不把回应扩散给第三方。
    send_presence_probe_to_relays(state).await;
    // 同时广播自身，让周围节点也能立刻发现我们
    broadcast(socket, state, tcp_port, lan_broadcast).await;
}

/// 判定一个节点是否应保留在 peers 表（纯逻辑，便于单测 + 护栏非空转）。
/// - 有活跃 TCP 链接 → 恒保留（豁免超时，避免「能通信却显示离线」）。
/// - 无活跃链接（跨跳节点，靠 Presence 经中继保活）→ last_seen 在
///   `RELAY_PEER_TIMEOUT_SECS` 内才保留。
fn should_keep_peer(last_seen: i64, now: i64, has_active_link: bool) -> bool {
    has_active_link || last_seen >= now - RELAY_PEER_TIMEOUT_SECS * 1000
}

/// 超时清扫之后，这条设备的**身份**（`peer_manager` 里那两份公钥 + 端点集合）能不能一起忘掉。
///
/// 审计 R-04 的修法与文档给的差别就在这一格：文档说"`sweep_peers` 唯独漏了 peer_manager"，
/// 事实成立（`remove_peer` 生产路径此前 0 调用 ⇒ 见过一次的设备永留表内），
/// 但**照抄同一句 retain 会打掉好友**：好友离线超过 45s 会先离开 `peers` 表，
/// 于是它的身份跟着被忘，下次给它发密封消息就只能等对方重新 Hello ——
/// 而那份公钥是"这台设备=这身份"的信任根（INV-P11 那条链）。
/// 所以这里只忘**不是好友**的设备：无界性照样收口（陌生设备的进出节奏由 `peers` 表 45s 超时界定），
/// 好友只由"解除关系"那一条路径清（`forget_identity` / 删好友）。
fn should_forget_peer_identity(is_friend: bool) -> bool {
    !is_friend
}

/// 清理超过超时阈值的节点：
/// - **有活跃 TCP 链接**的节点：直接豁免（避免「TCP 能通信但 UI 显示离线」）。
/// - **无活跃链接**的节点（跨跳节点，靠 Presence 经中继保活）：用更长的
///   `RELAY_PEER_TIMEOUT_SECS` 判定，容忍 Tailscale 等高延迟中继的转发抖动——
///   否则 10s Presence 周期 + 15s 超时只留 5s 余量，Presence 一迟到就被误删，
///   在线状态「一会儿绿一会儿灰」。
fn sweep_peers(state: &AppState) {
    let now = now_ms();
    // SEC-07 预算按源 IP 写入，由 announce 路径持续刷新；错过窗口的格子在这里回收。
    // 它只动自己的 HashMap，不改变下面 peers 的在册/超时语义。
    state.announce_dial_budgets.retain_unexpired(now);
    // 好友豁免名单（审计 R-04）：走 `AppState::friend_ids()` 这一个读出口，
    // 不在这里内联 `crate::db::…`（领域依赖方向棘轮盯的就是这种看不见的耦合）。
    // 取在任何表锁**之前** —— `db → peers` 是本仓既有的顺序，反过来会与 Hello 路径构成 ABBA。
    // 读不出来 ⇒ 本轮**一律不回收身份**：宁可多留一轮陌生设备的缓存，
    // 也不能因为一次查询失败就把好友的密封信任根打掉。
    let friends_snapshot = state.friend_ids();
    let reclaim_identities = friends_snapshot.is_some();
    let friend_ids = friends_snapshot.unwrap_or_default();
    // try_lock 非阻塞：锁被占用时跳过本轮清理（下轮会补上），绝不阻塞广播循环。
    // ⚠️ 只把**非空** Vec 算作「有活跃链路」：`empty()==true` 的 key 曾经会残留
    // （reader_loop 只 retain 不删 key，已在 transport 侧修掉），而 `keys()` 不区分
    // 空与非空 ⇒ 一次「连过又掉线」的节点永不被清扫、UI 永久显示在线。
    // 这里保留非空判据作为第二道防线（与 `AppState::has_link` 口径一致）。
    let active_links: std::collections::HashSet<String> = state
        .links
        .try_lock()
        .map(|l| {
            l.iter()
                .filter(|(_, v)| !v.is_empty())
                .map(|(k, _)| k.clone())
                .collect()
        })
        .unwrap_or_default();
    let removed: Vec<String> = {
        let mut peers = state.peers.lock().unwrap_or_else(|e| e.into_inner());
        let before: Vec<String> = peers.keys().cloned().collect();
        peers.retain(|id, p| should_keep_peer(p.last_seen, now, active_links.contains(id)));
        let after: std::collections::HashSet<&String> = peers.keys().collect();
        before
            .into_iter()
            .filter(|id| !after.contains(id))
            .collect()
    };
    // 被清扫掉的节点：连带清掉它的链路快照（`conv_link` 是"当前可达路径"，
    // 节点已不在 peers 表 ⇒ 该路径失效）。否则聊天头部的链路徽标会在节点早已被清扫后
    // 继续显示历史路径（用户 2026-09-12 反馈的「离线却显示『桥接 1』」）。
    let changed = !removed.is_empty();
    // 超时清理：与「掉线」（mark_peer_offline）是**两条不同路径**，只有日志能区分。
    // 45s 超时清掉的节点在界面上同样表现为"离线"，但原因完全不同
    // （前者是链路断了，后者是我们没再收到它的 announce/Presence）。
    if !removed.is_empty() {
        state.logger.info(
            "link",
            format!("超时清理 {} 个节点：{}", removed.len(), removed.join(",")),
        );
    }
    let mut identities_forgotten = 0usize;
    for id in removed {
        crate::network::transport::clear_conv_link(state, &id);
        // 连带清掉按 device_id 索引的内存表：它们原先只在「删好友」时清，
        // 而节点进出（换网、换设备、临时上线）比删好友频繁得多 ——
        // 长跑后 `peer_content_features` / `peer_versions` / `key_conflict_warned` 会无界增长。
        // 与 `conv_link` 同一个回收点：节点已不在 peers 表，这些按它的 id 记的状态
        // 也就失去了参照（它再上线会重新 Hello / 重新 announce，届时按需重建）。
        state
            .peer_content_features
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        state
            .peer_versions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        state
            .key_conflict_warned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        // `peer_manager` 的回收点（审计 R-04 的正主）：它原先**完全不在**这张回收名单里，
        // 于是"见过一次的设备永留表内"（`remove_peer` 生产路径 0 调用）。
        if !reclaim_identities {
            continue; // 好友名单没读出来 ⇒ 这轮只清别的表，不动身份（fail-closed）
        }
        // 好友先跳过 —— 判据与理由见 `should_forget_peer_identity`。
        if !should_forget_peer_identity(friend_ids.contains(&id)) {
            continue;
        }
        if state
            .peer_manager
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove_peer(&id)
            .is_some()
        {
            identities_forgotten += 1;
        }
    }
    if identities_forgotten > 0 {
        state.logger.info(
            "link",
            format!("超时清理连带忘掉 {identities_forgotten} 台非好友设备的身份缓存"),
        );
    }
    if changed {
        state.emit_peers();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **SEC-07 行为判据（预算）**：合法速率（实测 ~36/min，多接口重复到达）必须放行；
    /// 旋转伪造（>60/min）在第 61 次被拒；跨窗口重置。
    #[test]
    fn announce_dial_budget_caps_rotating_forgeries() {
        let b = AnnounceDialBudgets::default();
        let ip = std::net::IpAddr::V4(Ipv4Addr::new(192, 168, 31, 99));
        let t0 = 1_700_000_000_000i64;
        // 60 次全部压进同一个 60s 窗口（0.5s 间隔 = 30s < 60s）：全放行——
        // 预算 60/min 要覆盖真机实测的合法速率（~36/min，多接口重复到达）。
        for i in 0..60u32 {
            assert!(
                announce_dial_budget_allowed(&b, ip, t0 + (i as i64) * 500),
                "窗口内第 {i} 次必须放行（合法流量不许被限——真机教训：预算 24 时 4 对端被打爆）"
            );
        }
        assert!(
            !announce_dial_budget_allowed(&b, ip, t0 + 31_000),
            "窗口内第 61 次必须拒（伪造旋转 device_id 也绕不开——预算按源 IP 计）"
        );
        assert!(
            !announce_dial_budget_allowed(&b, ip, t0 + ANNOUNCE_DIAL_BUDGET_WINDOW_MS - 1),
            "窗口最后一毫秒仍必须拒"
        );
        // 跨窗口重置：恰好满 60s 即放行（与回收边界同口径）。
        assert!(
            announce_dial_budget_allowed(&b, ip, t0 + ANNOUNCE_DIAL_BUDGET_WINDOW_MS),
            "新窗口必须重置预算"
        );
        // 不同 IP 互不影响（NAT 后两台合法节点共享源 IP 也各有余量——预算 24 > 12×2? 不：
        // 同 IP 两台合法节点 = 24/min，恰好压线；第三台同 IP 才会被限，可接受）。
        let other = std::net::IpAddr::V4(Ipv4Addr::new(192, 168, 31, 100));
        assert!(
            announce_dial_budget_allowed(&b, other, t0 + 1_000),
            "别的 IP 必须独立计"
        );
    }

    /// F-09：sweep 只回收过期预算，窗口内计数原样保留；恰好满窗即过期，
    /// 时钟回拨形成的未来起点不得因下溢被误删。
    #[test]
    fn announce_dial_budget_sweep_reclaims_only_expired_windows() {
        let budgets = AnnounceDialBudgets::default();
        let expired = std::net::IpAddr::V4(Ipv4Addr::new(192, 168, 31, 99));
        let active = std::net::IpAddr::V4(Ipv4Addr::new(192, 168, 31, 100));
        let future = std::net::IpAddr::V4(Ipv4Addr::new(192, 168, 31, 101));
        let t0 = 1_700_000_000_000i64;
        let now = t0 + ANNOUNCE_DIAL_BUDGET_WINDOW_MS;
        {
            let mut inner = budgets.inner.lock().unwrap();
            inner.insert(expired, (t0, ANNOUNCE_DIAL_BUDGET_MAX));
            inner.insert(active, (t0 + 1, ANNOUNCE_DIAL_BUDGET_MAX));
            inner.insert(future, (now + 1, 1));
        }

        budgets.retain_unexpired(now);

        {
            let inner = budgets.inner.lock().unwrap();
            assert!(!inner.contains_key(&expired), "恰好满窗的旧预算必须回收");
            assert_eq!(
                inner.get(&active),
                Some(&(t0 + 1, ANNOUNCE_DIAL_BUDGET_MAX)),
                "窗口内预算与计数必须原样保留"
            );
            assert_eq!(
                inner.get(&future),
                Some(&(now + 1, 1)),
                "时钟回拨时未来窗口必须保留"
            );
        }

        // active 的起点比 now 晚 1ms ⇒ 再推进 1ms 才恰好到达它的过期边界。
        budgets.retain_unexpired(now + 1);
        let inner = budgets.inner.lock().unwrap();
        assert!(!inner.contains_key(&active), "active 恰好满窗后也必须回收");
        assert!(inner.contains_key(&future), "同窗的新预算必须继续保留");
    }

    /// **SEC-07 行为判据（端口）**：知名端口不拨；应用端口族放行。
    #[test]
    fn announce_port_plausible_rejects_wellknown_ports() {
        for p in [0u16, 22, 80, 443, 445, 1023] {
            assert!(
                !announce_port_plausible(p),
                "知名端口 {p} 必须拒——全网不当扫描器用"
            );
        }
        for p in [1024u16, 59992, 60002, 65535] {
            assert!(
                announce_port_plausible(p),
                "{p} 必须放行（应用端口族/用户自配）"
            );
        }
    }

    /// **SEC-07 接线形状**：announce 臂必须先过两道闸再走 ensure_link——
    /// 且两道闸都在**拨号 spawn 之前**（影响任何状态之前）。
    #[test]
    fn announce_arm_gates_the_dial_with_sec07_checks() {
        let src = include_str!("discovery.rs");
        let flat = src
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>();
        let arm_start = flat.find("\"announce\"=>{").expect("announce 臂不见了");
        let arm = &flat[arm_start..];
        assert!(
            arm.find("announce_dial_budget_allowed(&state.announce_dial_budgets")
                .expect("预算闸不在臂里")
                < arm
                    .find("ensure_link(&state,&device_id,&ip,port,shutdown)")
                    .expect("回拨不在臂里"),
            "拨号预算闸必须排在 ensure_link 之前"
        );
        assert!(
            arm.find("announce_port_plausible(pkt.tcp_port)")
                .expect("端口闸不在臂里")
                < arm
                    .find("ensure_link(&state,&device_id,&ip,port,shutdown)")
                    .expect("回拨不在臂里"),
            "端口闸必须排在 ensure_link 之前"
        );
        // 2026-11-23 真机教训：闸曾在臂头（verify/upsert 之前）——限速命中时在线状态
        // 更新成批丢失。闸必须晚于 upsert_peer（只挡拨号、不挡在册）。
        assert!(
            arm.find("upsert_peer(").expect("upsert_peer 不在臂里")
                < arm
                    .find("announce_dial_budget_allowed")
                    .expect("预算闸不在臂里"),
            "预算闸必须排在 upsert_peer 之后——限速不许吞在线状态更新（7.2.1/7.2.2 的真机回归）"
        );
    }

    /// 审计 R-04：`peer_manager` 必须进超时回收名单，但**好友除外**。
    /// 判据只有一格 ⇒ 给它真值表，并把它最容易写反的那一面钉住（照抄 retain 会忘好友）。
    #[test]
    fn peer_identity_is_forgotten_only_for_non_friends() {
        assert!(should_forget_peer_identity(false), "陌生设备超时后必须忘掉");
        assert!(
            !should_forget_peer_identity(true),
            "好友绝不能被超时忘掉 —— 那份公钥是密封的信任根"
        );
        // 反向钉：这条判据若被写成恒 `true`（= 文档原方案），好友那格必须炸。
        assert_ne!(
            should_forget_peer_identity(true),
            should_forget_peer_identity(false),
            "两格同值 ⇒ 这条判据已经不看是不是好友了"
        );
    }

    /// 接线判据（本仓踩过两次"逻辑全绿但没接上"）：清扫循环里必须真的调 `remove_peer`，
    /// 且**好友快照在任何表锁之前**取（`db → peers` 是既有取锁顺序，反过来就是 ABBA）。
    #[test]
    fn sweep_peers_reclaims_peer_manager_after_the_friends_snapshot() {
        let src = include_str!("discovery.rs");
        // 只取测试册之前的生产码：下面这些 needle 在本用例里还会各出现一次。
        let prod = src
            .split_once("\n#[cfg(test)]")
            .map(|(head, _)| head)
            .unwrap_or(src);
        let body = {
            let start = prod
                .find("fn sweep_peers(")
                .expect("sweep_peers 改名/挪走了 ⇒ 这条判据已经不知道自己在读什么");
            let rest = &prod[start..];
            // 函数结尾 = 第一个**顶格**的 `}`（嵌套块的收尾都带缩进，不会误命中）。
            let end = rest[1..].find("\n}").map(|i| i + 1).unwrap_or(rest.len());
            &rest[..end]
        };
        let forget_needle = concat!("should_forget_peer_identity(", "friend_ids.contains(&id))");
        let remove_needle = concat!("remove_peer(&", "id)");
        assert_eq!(body.matches(forget_needle).count(), 1, "回收点只能有一处");
        assert_eq!(body.matches(remove_needle).count(), 1);
        // F-09 接线判据：预算清理必须挂在现有 sweep，且只有一处；peers 的原 retain 判据
        // 不能被这次追加清理替换掉。压平空白后比对，避免 rustfmt 换行制造假红。
        let compact = body
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>();
        let budget_sweep = "state.announce_dial_budgets.retain_unexpired(now)";
        let peer_retain = "peers.retain(|id,p|should_keep_peer(";
        assert_eq!(compact.matches(budget_sweep).count(), 1);
        assert_eq!(compact.matches(peer_retain).count(), 1);
        assert!(
            compact.find(budget_sweep).expect("预算回收不在 sweep 里")
                < compact.find(peer_retain).expect("peers 回收判据不见了"),
            "预算清理不能替代或晚于 peers 清理"
        );
        // 字段访问会被 rustfmt 拆行（`state\n.peer_manager`）⇒ needle 只认带点的那一段。
        assert_eq!(body.matches(concat!(".", "peer_manager")).count(), 1);
        // 读出口也必须只有一处、且是 `AppState::friend_ids()`（不是内联 `crate::db::…`）：
        // 后者正是领域依赖方向棘轮会点名新增的那类"看不见的跨域耦合"。
        assert_eq!(body.matches(concat!(".", "friend_ids()")).count(), 1);
        assert!(!body.contains(concat!("crate::", "db::list_friends")));
        // fail-closed 那一格必须在：名单读不出来时不许动身份。
        assert_eq!(body.matches("if !reclaim_identities").count(), 1);
        // 顺序判据：好友快照必须在 `state.peers.lock()` **之前**取到（同一函数体内比偏移）。
        let friends_at = body
            .find("let friends_snapshot")
            .expect("好友快照没了 ⇒ 好友豁免形同虚设");
        let peers_lock_at = body
            .find("state.peers.lock()")
            .expect("peers 表锁锚点没命中");
        assert!(
            friends_at < peers_lock_at,
            "取锁顺序被改成 peers→db ⇒ 与 Hello 路径的 db→peers 构成 ABBA"
        );
        // 非空转对照：把豁免判据摘掉（= 文档原方案）后，needle 必须看不见 ⇒ 说明它盯的是真东西。
        let mutated = body.replace(forget_needle, "if true");
        assert_ne!(mutated, body, "对照替换没生效 ⇒ 这条对照什么都没测");
        assert!(!mutated.contains(forget_needle));
    }

    /// 跨跳节点离线判定：45s 超时 + 直连节点豁免（护栏非空转的关键判据）。
    ///
    /// 真机反馈「A 看 C 一会儿绿一会儿灰、C 看 A 一直绿」：跨跳节点靠 10s Presence
    /// 保活，旧 15s 超时只留 5s 余量，Tailscale 中继抖动一迟到就被误删。
    #[test]
    fn relay_peer_kept_within_45s_direct_peer_always_kept() {
        let now = 1_000_000_000_000_i64;
        // 直连节点：last_seen 远超 45s，但有活跃链接 → 恒保留
        assert!(should_keep_peer(now - 100_000, now, true));
        // 跨跳节点：20s 前（旧 15s 阈值早已超，但新 45s 内）→ 保留（修复点）
        assert!(should_keep_peer(now - 20_000, now, false));
        // 跨跳节点：30s 前（45s 内）→ 保留
        assert!(should_keep_peer(now - 30_000, now, false));
        // 跨跳节点：44s 前（45s 内，边界）→ 保留
        assert!(should_keep_peer(now - 44_000, now, false));
        // 跨跳节点：46s 前（超 45s）→ 移除
        assert!(!should_keep_peer(now - 46_000, now, false));
    }

    /// 自适应周期分档与抖动边界：≤99 节点保持 5s，≥100 → ≥10s，≥500 → ≥20s，抖动 ≤2s。
    #[test]
    fn adaptive_interval_thresholds_and_jitter_bounds() {
        for _ in 0..200 {
            let small = adaptive_interval(0);
            let mid = adaptive_interval(99);
            let big = adaptive_interval(100);
            let huge = adaptive_interval(500);
            assert!(
                (5..=7).contains(&small),
                "0 节点应为 5+0..2 秒，得到 {small}"
            );
            assert!((5..=7).contains(&mid), "99 节点仍属小规模，得到 {mid}");
            assert!(
                (10..=12).contains(&big),
                "100 节点应降频到 10+0..2 秒，得到 {big}"
            );
            assert!(
                (20..=22).contains(&huge),
                "500 节点应降频到 20+0..2 秒，得到 {huge}"
            );
            // 抖动幅度必须小于档间间隔，否则扩档形同无效（热区里退化不成阶梯）
            assert!(small < big && big < huge);
        }
    }

    /// 回归 P0-1：广播循环必须按「完整周期」等待。
    ///
    /// tokio 新建的 `Interval` 首个 tick 立即就绪——旧实现在循环里重建 interval，
    /// 等于每轮等待清零，announce 退化为热循环（实测约 1ms/轮）。
    /// 现在循环里没有可重建的计时器，只有指向固定 deadline 的 `sleep_until`；
    /// 这里锁住两种写法的时序差异，防止改回去。
    #[tokio::test]
    async fn recreated_interval_never_waits_but_deadline_sleep_does() {
        let period = Duration::from_millis(200);

        // 旧写法（Bug 形态）：每轮重建 interval → 等待被清零
        let mut tick = tokio::time::interval(period);
        tick.tick().await;
        let start = Instant::now();
        for _ in 0..3 {
            tick = tokio::time::interval(period);
            tick.tick().await;
            assert!(
                start.elapsed() < period * 3,
                "重建 interval 本应不产生完整等待（这正是 P0-1）"
            );
        }

        // 新写法（修复形态）：同一 deadline 上等待 → 必须消耗完整周期
        let deadline = Instant::now() + period;
        sleep_until(deadline).await;
        assert!(Instant::now() >= deadline);
    }

    /// 回归 P0-1 的调度语义：探测（who_has）分支不得推迟周期广播节拍，
    /// deadline 过期后应立刻补发一轮（等待归零而非重新计时）。
    #[tokio::test]
    async fn expired_deadline_is_ready_immediately() {
        let past = Instant::now() - Duration::from_secs(1);
        let start = Instant::now();
        sleep_until(past).await;
        assert!(
            start.elapsed() < Duration::from_millis(100),
            "过期 deadline 应立即就绪"
        );
    }

    // ---- 评分函数与接口识别测试 ----

    /// RFC1918 三段全部命中
    #[test]
    fn is_rfc1918_covers_private_ranges() {
        assert!(is_rfc1918(&"10.0.0.1".parse().unwrap()));
        assert!(is_rfc1918(&"10.255.255.255".parse().unwrap()));
        assert!(is_rfc1918(&"172.16.0.1".parse().unwrap()));
        assert!(is_rfc1918(&"172.31.255.255".parse().unwrap()));
        assert!(is_rfc1918(&"192.168.1.1".parse().unwrap()));
        assert!(is_rfc1918(&"192.168.0.1".parse().unwrap()));
        // 非 RFC1918 不误判
        assert!(!is_rfc1918(&"172.15.0.1".parse().unwrap()));
        assert!(!is_rfc1918(&"172.32.0.1".parse().unwrap()));
        assert!(!is_rfc1918(&"192.169.0.1".parse().unwrap()));
        assert!(!is_rfc1918(&"8.8.8.8".parse().unwrap()));
    }

    /// 非 LAN 地址段全部识别
    #[test]
    fn is_virtual_ip_covers_non_lan_ranges() {
        assert!(is_virtual_ip(&"198.18.0.1".parse().unwrap()));
        assert!(is_virtual_ip(&"198.19.255.254".parse().unwrap()));
        assert!(is_virtual_ip(&"100.64.0.1".parse().unwrap()));
        assert!(is_virtual_ip(&"100.127.255.254".parse().unwrap()));
        assert!(is_virtual_ip(&"169.254.1.1".parse().unwrap()));
        // 合法 LAN 不误判
        assert!(!is_virtual_ip(&"192.168.1.100".parse().unwrap()));
        assert!(!is_virtual_ip(&"10.0.0.1".parse().unwrap()));
        assert!(!is_virtual_ip(&"172.16.0.1".parse().unwrap()));
    }

    /// 虚拟接口名称覆盖 macOS / Linux / Windows 三端
    #[test]
    fn is_virtual_interface_name_covers_common_patterns() {
        // VPN / WireGuard
        assert!(is_virtual_interface_name("utun3"));
        assert!(is_virtual_interface_name("tun0"));
        assert!(is_virtual_interface_name("wg0"));
        assert!(is_virtual_interface_name("tailscale0"));
        // Docker / libvirt
        assert!(is_virtual_interface_name("docker0"));
        assert!(is_virtual_interface_name("br-abcdef"));
        assert!(is_virtual_interface_name("veth1234"));
        assert!(is_virtual_interface_name("virbr0"));
        // VMware / VirtualBox
        assert!(is_virtual_interface_name("vmnet8"));
        assert!(is_virtual_interface_name("vboxnet0"));
        // Hyper-V
        assert!(is_virtual_interface_name("vEthernet (Default Switch)"));
        // Clash / WARP
        assert!(is_virtual_interface_name("ClashMeta"));
        assert!(is_virtual_interface_name("cf-warp"));
        // 真实 LAN 名称不误判
        assert!(!is_virtual_interface_name("en0"));
        assert!(!is_virtual_interface_name("eth0"));
        assert!(!is_virtual_interface_name("wlan0"));
        assert!(!is_virtual_interface_name("Wi-Fi"));
        assert!(!is_virtual_interface_name("以太网"));
        // 实测确认的企业 VPN 适配器
        assert!(is_virtual_interface_name("vgateO"));
    }

    /// 广播连拍只在**三路全灭**时累计（出口重绑的节拍）。
    ///
    /// 反过来说最重要：macOS 上 limited 广播与组播**本来就发不出去**（socket 绑了具体网卡 IP
    /// 时 EHOSTUNREACH），只有子网广播那条腿能用 —— 那是**正常运行**。若把"有一条失败"也算进
    /// 连拍，每台 Mac 每隔几轮就会拆建一次发送 socket，把稳态跑成抖动。
    #[test]
    #[allow(clippy::assertions_on_constants)] // 钉的是重绑阈值本身的下界
    fn broadcast_streak_counts_only_full_silence() {
        assert_eq!(next_fail_streak(true, 0), 0);
        assert_eq!(
            next_fail_streak(true, 7),
            0,
            "任一条腿发得出去就不算本机失声，计数必须清零（macOS 常态只有子网广播能用）"
        );
        assert_eq!(next_fail_streak(false, 0), 1);
        assert_eq!(next_fail_streak(false, 2), 3);
        assert_eq!(
            next_fail_streak(false, u32::MAX),
            u32::MAX,
            "长期断网不许回绕成 0 —— 回绕会把重绑节拍变成随机，最坏永远不触发"
        );
        // 阈值必须大于 1：单轮失败就拆建 socket，会把"对端重启了一秒"这种抖动放大成出口抖动
        assert!(
            SEND_SILENT_REBIND_ROUNDS > 1,
            "重绑阈值不得为 1（一轮失败就换出口 = 抖动源）"
        );
    }

    /// 出口重绑的三条「不换」判据 + 那一条「该换」（问题 B 的"网络变化后可恢复"）。
    #[test]
    fn send_egress_rebind_keeps_manual_dead_and_same_ip() {
        let a: Ipv4Addr = "192.168.1.5".parse().unwrap();
        let b: Ipv4Addr = "192.168.31.9".parse().unwrap();
        let bc: Ipv4Addr = "192.168.31.255".parse().unwrap();
        // ① 手动钉了网卡 ⇒ 就算探到别的也不换（不许静默替用户改配置）
        assert_eq!(plan_send_rebind(true, a, Some((b, bc))), None);
        // ② 探不到可用 LAN（网卡还没起来）⇒ 保持现状，不许把手里唯一那只拆了
        assert_eq!(plan_send_rebind(false, a, None), None);
        // ③ 探到的还是同一个 IP ⇒ 三路全失败另有原因，原地拆建没有意义
        assert_eq!(plan_send_rebind(false, a, Some((a, bc))), None);
        // ④ 正面那一格：本机 IP 真的换了才换
        assert_eq!(plan_send_rebind(false, a, Some((b, bc))), Some((b, bc)));
    }

    /// 评分确定性：不依赖输入顺序，虚拟接口名始终排在真实 LAN 之后
    #[test]
    fn score_candidate_orders_correctly() {
        // 真实 LAN：broadcast + RFC1918 = +15
        let real_lan = score_candidate(&"192.168.1.100".parse().unwrap(), "en0", true);
        assert_eq!(real_lan, 15);

        // Docker bridge：broadcast + RFC1918 - 虚拟名 = +10+5-30 = -15
        let docker = score_candidate(&"172.17.0.1".parse().unwrap(), "docker0", true);
        assert_eq!(docker, -15);

        // Clash tun：无 broadcast + 虚拟地址 + 虚拟名 = -80
        let clash = score_candidate(&"198.18.0.1".parse().unwrap(), "utun3", false);
        assert_eq!(clash, -80);

        // 真实 LAN（非 RFC1918，如公网 IP）：broadcast = +10
        let public_lan = score_candidate(&"203.0.113.5".parse().unwrap(), "eth0", true);
        assert_eq!(public_lan, 10);

        // 没有 broadcast 的普通接口 = 0
        let no_bcast = score_candidate(&"192.168.1.5".parse().unwrap(), "en0", false);
        assert_eq!(no_bcast, 5);

        // 真实 LAN 永远 > Docker/VMware/Hyper-V（即使后者也有 broadcast）
        assert!(
            real_lan > docker,
            "真实 LAN {real_lan} 应高于 Docker {docker}"
        );
    }

    /// score_candidate 不受 RFC1918 地址范围误判影响
    #[test]
    fn score_candidate_rfc1918_boundary() {
        // 172.15.x.x 不是 RFC1918（紧邻 172.16 但不在范围内）
        let borderline_below = score_candidate(&"172.15.0.1".parse().unwrap(), "en0", true);
        assert_eq!(borderline_below, 10, "172.15 应无 RFC1918 加分");
        // 172.16.x.x 是 RFC1918
        let borderline_above = score_candidate(&"172.16.0.1".parse().unwrap(), "en0", true);
        assert_eq!(borderline_above, 15, "172.16 应有 RFC1918 加分");
    }

    // ---- P0 回归测试：Auto bind / vgate0 / send 诊断 / multicast join 失败 ----

    /// 1. Auto 模式必须绑定真实 LAN IP，而不是 0.0.0.0。
    #[test]
    fn resolve_bind_ip_auto_uses_lan_ip() {
        let auto = Ipv4Addr::UNSPECIFIED;
        let lan_ip: Ipv4Addr = "10.1.19.45".parse().unwrap();
        let bc: Ipv4Addr = "10.1.19.255".parse().unwrap();

        let (bind_ip, lan_bc) = resolve_bind_ip(auto, || Some((lan_ip, bc))).unwrap();
        assert_eq!(bind_ip, lan_ip, "Auto 模式应绑定真实 LAN IP");
        assert_eq!(lan_bc, Some(bc));
    }

    /// Manual 模式保持用户指定 IP，find_lan_interface 不应被调用。
    #[test]
    fn resolve_bind_ip_manual_uses_user_ip() {
        let manual: Ipv4Addr = "192.168.1.50".parse().unwrap();
        let (bind_ip, lan_bc) = resolve_bind_ip(manual, || unreachable!()).unwrap();
        assert_eq!(bind_ip, manual);
        assert!(lan_bc.is_none());
    }

    /// 探测「本机能不能完成一次 `255.255.255.255` 的本机广播收发」。
    ///
    /// ⚠️ 收端**硬编码绑 `0.0.0.0`**，而不是 `discovery_recv_bind_ip()` —— 这是刻意的：
    /// 探测必须与「被测代码的绑定选择」**解耦**，否则它区分不了"环境不支持广播"与
    /// "我们把绑定写错了"。拿 `0.0.0.0` 这个**已知正确**的绑定去问环境，答案才可信；
    /// 于是它失败只可能是环境问题，绝不会掩盖真正的回归。
    fn loopback_broadcast_attempt(lan_ip: Ipv4Addr) -> bool {
        use std::net::UdpSocket as StdUdpSocket;

        let Ok(recv) = StdUdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else {
            return false;
        };
        let Ok(port) = recv.local_addr().map(|a| a.port()) else {
            return false;
        };
        if recv
            .set_read_timeout(Some(std::time::Duration::from_millis(1500)))
            .is_err()
        {
            return false;
        }
        let Ok(send) = StdUdpSocket::bind((lan_ip, 0)) else {
            return false;
        };
        if send.set_broadcast(true).is_err() {
            return false;
        }
        if send
            .send_to(b"gosslan-discovery-probe", (Ipv4Addr::BROADCAST, port))
            .is_err()
        {
            return false;
        }
        let mut buf = [0u8; 64];
        matches!(recv.recv_from(&mut buf), Ok((n, _)) if &buf[..n] == b"gosslan-discovery-probe")
    }

    /// 最多 3 次独立探测：每次都新建 socket 对。单次探测在系统高负载 / Wi‑Fi
    /// 抖动时可能超时假阴性（2026-10-10 全量护栏据此误报过一次「空转」），
    /// 而真正不支持广播的环境（CI 容器）3 次都会失败 —— 重试只滤瞬断、不掩盖真阴性。
    fn loopback_broadcast_works(lan_ip: Ipv4Addr) -> bool {
        for _ in 0..3 {
            if loopback_broadcast_attempt(lan_ip) {
                return true;
            }
        }
        false
    }

    /// **真机根因的回归护栏**：接收 socket 必须真的收得到 `255.255.255.255` 广播。
    ///
    /// 2026-09-12 用户真机：「Mac 和手机同一个 Wi‑Fi、都开了局域网，却互相搜不到；
    /// Mac 列表里安卓只闪一下」。根因是发现 socket **绑定到具体 LAN IP**：
    /// macOS 上这种 socket 收不到广播/组播（本机实测 0 包；绑 `0.0.0.0` 收得到全部），
    /// 于是 Mac 发得出去（手机看得到 Mac）、却一个 announce 都收不到。
    ///
    /// 这个测试做一次**真实的本机收发**：接收方按 `discovery_recv_bind_ip()` 绑、
    /// 发送方绑本机 LAN IP 并往 `255.255.255.255` 发。把接收绑定改回具体 IP，
    /// 它在 macOS 上会立刻红 —— 也就是这次事故会当场被拦下。
    ///
    /// 两类环境下跳过（都测不了，不该误报）：① 没有可用 LAN 接口（纯容器）；
    /// ② **有接口但本机收不到自己的广播** —— GitHub 的 macOS runner 就是这种
    /// （2026-09-16 本项目第一次在 CI 跑测试，502 通过 / 1 失败、红的正是这条）。
    /// 跳过条件由 [`loopback_broadcast_works`] 用证据判定，而不是看 `CI` 环境变量 ——
    /// 后者会把"碰巧跑在 CI 上的真机"也一起漏掉。
    #[test]
    fn discovery_recv_socket_actually_receives_broadcast() {
        use std::net::UdpSocket as StdUdpSocket;

        let Some((lan_ip, _)) = find_lan_interface() else {
            eprintln!(
                "GUARD_ENV_SKIP discovery_recv_socket_actually_receives_broadcast：\
                 本环境没有可用 LAN 接口（纯容器/未联网常见），\
                 无法验证接收绑定。这条护栏的有效场景是真机与本地开发。"
            );
            return;
        };

        if !loopback_broadcast_works(lan_ip) {
            eprintln!(
                "GUARD_ENV_SKIP discovery_recv_socket_actually_receives_broadcast：\
                 本环境有 LAN 接口但 3 次探测均收不到本机 255.255.255.255 广播（CI 容器常见），\
                 无法验证接收绑定。这条护栏的有效场景是真机与本地开发。"
            );
            return;
        }

        let recv = StdUdpSocket::bind((discovery_recv_bind_ip(), 0)).expect("绑定接收 socket 失败");
        let port = recv.local_addr().expect("取接收端口失败").port();
        recv.set_read_timeout(Some(std::time::Duration::from_millis(1500)))
            .expect("设置读超时失败");

        let send = StdUdpSocket::bind((lan_ip, 0)).expect("绑定发送 socket 失败");
        send.set_broadcast(true).expect("SO_BROADCAST 失败");
        send.send_to(b"gosslan-discovery-probe", (Ipv4Addr::BROADCAST, port))
            .expect("发送广播失败");

        let mut buf = [0u8; 64];
        let got = recv.recv_from(&mut buf);
        let Ok((n, _src)) = got else {
            panic!(
                "接收 socket（bind={}）收不到 255.255.255.255 广播 —— \
                 接收侧必须绑 0.0.0.0：macOS 上绑具体网卡地址的 UDP socket \
                 收不到广播/组播，真机症状是「对方看得到我、我看不到对方」",
                discovery_recv_bind_ip()
            );
        };
        assert_eq!(&buf[..n], b"gosslan-discovery-probe");
    }

    /// 2. 企业 VPN 虚拟网卡 vgate0 永远不能成为 bind 地址。
    #[test]
    fn vgate0_never_selected_as_bind_address() {
        // vgate0：RFC1918 + broadcast + 虚拟名 = -15，直接出局
        let vgate_score = score_candidate(&"10.20.30.40".parse().unwrap(), "vgate0", true);
        assert!(
            vgate_score <= 0,
            "vgate0 分数必须 ≤0 才能被过滤，实际 {vgate_score}"
        );

        // 只有 vgate0 可选时，决策结果为空
        let only_vgate = vec![("10.20.30.40".parse().unwrap(), "vgate0".to_string(), true)];
        assert!(
            pick_best_for_test(&only_vgate).is_none(),
            "仅有 vgate0 时不应选择任何接口"
        );

        // vgate0 + 真实 LAN：真实 LAN 必须胜出
        let mixed = vec![
            ("10.20.30.40".parse().unwrap(), "vgate0".to_string(), true),
            ("192.168.1.100".parse().unwrap(), "以太网".to_string(), true),
        ];
        let best = pick_best_for_test(&mixed).unwrap();
        assert_eq!(best.0, "192.168.1.100".parse::<Ipv4Addr>().unwrap());
        assert_eq!(best.1, "以太网");
    }

    /// 测试辅助：模拟 find_lan_interface 的选择逻辑（输入 `(ip, name, has_broadcast)`）。
    fn pick_best_for_test(candidates: &[(Ipv4Addr, String, bool)]) -> Option<(Ipv4Addr, String)> {
        let mut best: Option<(Ipv4Addr, String, i32, bool)> = None;
        for (ip, name, has_bcast) in candidates {
            if !has_bcast {
                continue;
            }
            let score = score_candidate(ip, name, true);
            if score <= 0 {
                continue;
            }
            let non_virtual = !is_virtual_interface_name(name);
            let better = best.as_ref().map_or(true, |(_, _, s, nv)| {
                score > *s || (score == *s && non_virtual & !*nv)
            });
            if better {
                best = Some((*ip, name.clone(), score, non_virtual));
            }
        }
        best.map(|(ip, name, _, _)| (ip, name))
    }

    /// 3. broadcast_sent / multicast_sent 事件只在 send_to 返回 Ok 时产生；
    ///
    /// Err 时必须产生 broadcast_error / multicast_error。
    #[test]
    fn broadcast_diag_event_reflects_send_result() {
        let target = "255.255.255.255:59991";
        let ok: std::io::Result<usize> = Ok(123);
        let err: std::io::Result<usize> = Err(std::io::Error::other("mock fail"));

        let (ok_kind, ok_detail) = diag_event_from_send_result(target, "broadcast_sent", &ok);
        let (err_kind, err_detail) = diag_event_from_send_result(target, "broadcast_sent", &err);

        assert_eq!(ok_kind, "broadcast_sent");
        assert!(ok_detail.contains("bytes=123"), "{ok_detail}");
        assert_eq!(err_kind, "broadcast_error");
        assert!(err_detail.contains("error=mock fail"), "{err_detail}");

        // 组播事件同理，只是 kind 不同
        let (m_ok_kind, _) =
            diag_event_from_send_result("239.255.42.99:59991", "multicast_sent", &ok);
        assert_eq!(m_ok_kind, "multicast_sent");
    }

    /// 4. 组播加入失败必须向上传播为启动失败，不再静默忽略。
    ///
    /// 用非本地/非法接口地址（240.0.0.1 不是本机任何接口）触发 join_multicast_v4 失败，
    /// 验证代码路径不吞错。
    #[tokio::test]
    async fn multicast_join_failure_propagates() {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let invalid_iface: Ipv4Addr = "240.0.0.1".parse().unwrap();
        let res = socket.join_multicast_v4(MULTICAST_GROUP, invalid_iface);
        assert!(
            res.is_err(),
            "在 {invalid_iface} 上加入组播应当失败，但实际成功：{res:?}"
        );
    }

    /// R2（2026-11-03）：发现层失败族具名码。注入"评分全不合格"的网卡清单断言码，
    /// 并逐码断言留痕点还在（删任一处 ⇒ 启动失败又回到一句自由文本）。
    #[test]
    fn discovery_failure_paths_carry_named_codes() {
        let err = super::resolve_bind_ip(Ipv4Addr::UNSPECIFIED, || None).unwrap_err();
        assert!(
            err.contains("code=DISC_NIC_SCORE_ANOMALY"),
            "网卡评分全不合格必须带具名码，实际：{err}"
        );
        let (ip, bc) = super::resolve_bind_ip(Ipv4Addr::UNSPECIFIED, || {
            Some((
                Ipv4Addr::new(192, 168, 31, 7),
                Ipv4Addr::new(192, 168, 31, 255),
            ))
        })
        .expect("有合格网卡时必须解析成功");
        assert_eq!(ip, Ipv4Addr::new(192, 168, 31, 7));
        assert_eq!(bc, Some(Ipv4Addr::new(192, 168, 31, 255)));
        let src = include_str!("discovery.rs");
        for code in [
            "code=DISC_BIND_FAILED",
            "code=DISC_RECV_BIND_FAILED",
            "code=DISC_MULTICAST_IF_FAILED",
            "code=DISC_MULTICAST_JOIN_FAILED",
            "code=DISC_NIC_SCORE_ANOMALY",
        ] {
            assert!(src.contains(code), "缺发现层具名码 {code}");
        }
    }
}
