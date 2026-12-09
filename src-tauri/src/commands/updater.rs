// 应用内更新（桌面端）。
//
// 为什么没有直接用 `@tauri-apps/plugin-updater` 的 JS API：官方 JS 的 `download()` 没有
// 取消入口（`Update.close()` 只释放资源，不会中止已经在飞的下载）。本需求要求“取消下载”
// 必须真的停下任务，所以这里用官方 crate 的 `UpdaterExt` / `Update::download` /
// `Update::install`，只额外包一层 `tokio::select!`：
//   · 清单解析、平台选择、签名校验、安装全部仍由官方插件完成；
//   · 取消时直接 drop download future（请求中断、内存里的半包一起释放），
//     没有落盘临时文件、没有启动安装器，因此不需要额外的清理协议。
// 下载的字节由官方 `Update::download` 校验签名后整块返回（官方实现就是内存缓冲），
// 我们只把发布产物限制在较小的默认安装包（Windows 基础 NSIS / macOS .app.tar.gz）；
// WebView2 内置包（近 200MB）不进入更新清单，避免这一次内存峰值。
//
// ## 为什么下面那些纯函数带 `#[cfg_attr(not(desktop), allow(dead_code))]`
// 移动端没有应用内更新器：这个文件到 `aarch64-linux-android` 上只剩一组命令桩
// （`updater_check` / `updater_download` / … 一律返回「仅支持桌面端」）。而顶层的**纯函数**
// （来源判定 / 意图编解码）与那些常量**必须留在顶层**：① 它们是跨平台单测的被测对象；
// ② `designGuards.test.ts` 按**源码文本**核对端点常量与 `tauri.conf.json` 一致
// （cfg 掉等于把判据变成空转）；③ 真实调用方是 `mod desktop`。于是移动端它们没人调，
// `dead_code` 是**预期形状**而不是缺陷。真正的死代码逃不掉：桌面
// `cargo clippy --all-targets -D warnings` 会照常抓（它们只在桌面被用）。
//
// ⚠️ 这里是 `include!` 进来的（见 `commands.rs:157`），**不是**独立模块文件
// ⇒ 文件级内层属性 `#![…]` 在这里非法（rustc: an inner attribute is not permitted
// in this context），只能逐项标。别改成 `#![allow(dead_code)]`。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current_version: String,
    pub version: String,
    pub notes: Option<String>,
    pub published_at: Option<i64>,
    /// 这份清单实际来自哪个源（`gitee | github | unknown`）。
    /// 显式选源时它就是用户选的那个；自动模式会把它写回界面，避免「显示 GitHub、实际用 Gitee」。
    pub source: Option<String>,
}

/// 更新这件事的**可查询状态**（B5）。
///
/// 为什么要有它：进度以前只走 `Channel<DownloadEvent>` —— 那个通道绑在**发起下载的那个窗口**上。
/// 设置窗口一关，进度就再也收不到（下载还在后台跑），重新打开设置只能看到"检查更新"按钮，
/// 用户不知道刚才那几十 MB 到底还在不在下。任务中心也没法列它（没有可查询的事实）。
///
/// 所以状态收进 `UpdaterSession`（全局 managed state，两个窗口共用），每次跃迁 emit 一条
/// `updater-status`，并把同一份快照留在命令里给"刚打开窗口"的补拉用。
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdaterStatus {
    /// `idle | checking | downloading | ready | installing | failed | cancelled`（桌面）；
    /// 移动端恒为 `unsupported`。
    pub phase: String,
    /// 已收到的字节（与 `total` 同口径：`total` 缺失时它是唯一读数）。
    pub downloaded: u64,
    /// 安装包总字节（服务端没给时为 None）。
    pub total: Option<u64>,
    /// 这一轮的目标版本（检查到更新之后才有）。
    pub version: Option<String>,
    /// `failed` 时的人话原因。
    pub error: Option<String>,
    /// 这一份状态来自**跨重启恢复的持久意图**：版本在册、但字节已经随上一个进程消失。
    ///
    /// 任务中心据此列「有可用更新，重新下载」；`updater_download` 一开始就必须清掉它，
    /// 否则同一次下载会同时出现"待重新下载"和"正在下载"两行。
    /// 它与 `phase` 分开是刻意的：自动检查会把 phase 翻回 `idle`，恢复标记不该被那一下抹掉。
    pub resumable: bool,
    /// 本次清单/安装包实际来自哪个平台：`gitee` / `github` / `unknown`（auto 且还没查到时）。
    /// 界面据此显示「正在从哪个源下载」，也据此判断切换按钮该指向哪里。
    pub source: String,
}

// ---------------- 跨重启的更新意图（#34） ----------------
//
// 官方 `Update::download` 把整包放在内存里、验签后一次返回，**没有字节续传 API**。
// 所以"重启恢复"在本仓的语义只能是：持久化「检查到过哪个版本 + 用户发起过下载」这个
// **意图**，进程回来后重新查清单、重新整包下载。这里存的是意图，不是进度，也不存任何字节。
/// settings 表里的键。非密：只有版本号与阶段，不含设备标识、密钥或下载内容。
#[cfg_attr(not(desktop), allow(dead_code))]
pub const UPDATE_INTENT_KEY: &str = "update_intent";
/// `available` = 查到更新；`downloading` = 用户点过下载。阶段只用于诊断，不驱动下载。
#[cfg_attr(not(desktop), allow(dead_code))]
const INTENT_STAGES: [&str; 2] = ["available", "downloading"];

#[cfg_attr(not(desktop), allow(dead_code))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateIntent {
    pub version: String,
    pub stage: String,
}

/// 编码只有这一个家，落库的就是这一串 JSON。
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn encode_update_intent(intent: &UpdateIntent) -> String {
    serde_json::to_string(intent).unwrap_or_default()
}

/// 解码必须**失败关闭**：坏掉的意图不许变成"有一个可用更新"，那会凭空造一条任务行。
/// 版本号按 semver 校验（与 `is_not_an_upgrade` 同一把尺），阶段只认两个字面量。
/// 这一层刻意不依赖任何平台 API，跨平台单测都能直接跑（这也是 `semver` 必须放在
/// 通用 `[dependencies]` 的原因，见 `Cargo.toml`）。
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn parse_update_intent(raw: &str) -> Option<UpdateIntent> {
    let intent: UpdateIntent = serde_json::from_str(raw).ok()?;
    if semver::Version::parse(&intent.version).is_err()
        || !INTENT_STAGES.contains(&intent.stage.as_str())
    {
        return None;
    }
    Some(intent)
}

// ---------------- 更新来源（#34 之后：清单与安装包必须同源） ----------------
//
// 发布链本来就各写各的 url：GitHub 清单里的包指向 GitHub Release，Gitee 清单
// （`scripts/sync-gitee.mjs` 的 `buildGiteeManifest`）里的包指向 Gitee 附件。
// 但官方 `check()` 会按配置顺序遍历端点，**客户端不知道自己命中了哪一个**，
// 于是「从 Gitee 查到更新、却去 GitHub 下包」这种混源只能靠运气避免。
// 这里把来源变成可查询、可指定、可校验的事实：
//   · 指定源时只把那一个端点交给官方插件 ⇒ 拿到的清单与包天然同源；
//   · `download_url` 的 host 再验一次，不一致就**失败关闭**（不静默换域下包）；
//   · 指定源连不上时自动回落到 Gitee，并留下可见的短码。
// ⚠️ 这两个 URL 必须与 `src-tauri/tauri.conf.json` 的 `plugins.updater.endpoints`
// 逐字一致，由 `src/utils/designGuards.test.ts` 的整表对账判据钉住 —— 不许只改一边。
#[cfg_attr(not(desktop), allow(dead_code))]
pub const UPDATE_ENDPOINT_GITEE: &str =
    "https://gitee.com/fwdq/gosslan-releases/raw/master/updates/latest.json";
#[cfg_attr(not(desktop), allow(dead_code))]
pub const UPDATE_ENDPOINT_GITHUB: &str =
    "https://github.com/wenzo001/gosslan/releases/latest/download/latest.json";

// ---------------- GitHub 的「线路」（官方直连 + 加速反代） ----------------
//
// GitHub Releases 在国内能不能连、有多快，取决于运营商与时段，让用户自己选源既违背
// 「无感」，也选不准（早晚快慢会反过来）。这里把**同一份清单**的三条可达路径变成可比较、
// 可回退的事实：检查阶段三条并发探速并择优，下载阶段失败就顺着剩下两条继续试。
// 三条线路拿到的都是同一份 `latest.json`、同一个签名的包 —— 换线路只是换传输路径，
// 不是换源，界面上的「GitHub」与同源校验的口径都不变。
#[cfg_attr(not(desktop), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
pub struct GithubLane {
    /// 可检索的线路名（日志与 fallback 记录用它；界面不展示）。
    pub id: &'static str,
    /// 把整条 GitHub URL 接在前面的前缀；官方直连是空串（URL 原样）。
    pub prefix: &'static str,
}

/// 顺序是**下载回退**的顺序：先官方，失败再试两个反代。检查阶段不看顺序（并发比快慢）。
#[cfg_attr(not(desktop), allow(dead_code))]
pub const GITHUB_LANES: &[GithubLane] = &[
    GithubLane {
        id: "official",
        prefix: "",
    },
    GithubLane {
        id: "gh-proxy.com",
        prefix: "https://gh-proxy.com/",
    },
    GithubLane {
        id: "ghfast.top",
        prefix: "https://ghfast.top/",
    },
];

/// 线路 → 该线路下的清单端点（`prefix + 官方端点`，反代形态是把整条 URL 拼在域名后面）。
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn github_lane_endpoint(lane: &GithubLane) -> String {
    format!("{}{}", lane.prefix, UPDATE_ENDPOINT_GITHUB)
}

/// 把一个**规范 GitHub 包 URL** 改写到指定线路；非 `https://github.com/` 开头一律拒绝。
///
/// 为什么只认这一个前缀：Gitee 的包、明文 URL、以及任何别的主机拼上反代前缀都不会得到
/// 同一个产物 —— 拿它去下载只会把「同源同包」这条契约悄悄破坏掉。
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn rewrite_url_for_lane(canonical_url: &str, lane: &GithubLane) -> Option<String> {
    canonical_url.strip_prefix("https://github.com/")?;
    Some(format!("{}{}", lane.prefix, canonical_url))
}

/// 按 **host** 判这条 URL 走的是哪条 GitHub 线路；不是 GitHub 线路（含明文）返回 None。
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn github_lane_of_url(raw: &str) -> Option<&'static str> {
    match https_host(raw)?.as_str() {
        "github.com" | "www.github.com" => Some("official"),
        "gh-proxy.com" | "www.gh-proxy.com" => Some("gh-proxy.com"),
        "ghfast.top" | "www.ghfast.top" => Some("ghfast.top"),
        _ => None,
    }
}

/// 用户**显式**选的更新源，落在 settings 表里的键。
///
/// 为什么要有这个持久化：用户在设置页点了「Gitee」/「GitHub」，那是一个**明确的偏好**
/// —— 下次打开应用、或者几周后自动检查更新时，还应该用他选的那条路，而不是又回到
/// 「自动」（用户 2026-11-15：「如果用户选了 Gitee 或者选了 GitHub，这个就是缓存下来，
/// 下次默认用那个对应的渠道去更新」）。
///
/// 三种取值：`auto`（默认：两个源并发查，谁快用谁）/ `gitee` / `github`。
/// 写的是**用户的选择**，不是「这次从哪下的」—— 后者会随网络抖动变化，不该被记住。
#[cfg_attr(not(desktop), allow(dead_code))] // 与同层的端点常量同形状：移动端没有应用内更新器（见文件头）
pub const UPDATE_SOURCE_PREF_KEY: &str = "update_source_pref";

/// 允许的来源偏好。`auto` = 交给配置文件里的顺序（Gitee 优先、GitHub 兜底）。
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn is_valid_update_source(source: &str) -> bool {
    matches!(source, "auto" | "gitee" | "github")
}

/// 来源 → 那**一个**端点。返回 None 表示不覆盖配置（auto / 非法值）。
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn endpoint_for_source(source: &str) -> Option<&'static str> {
    match source {
        "gitee" => Some(UPDATE_ENDPOINT_GITEE),
        "github" => Some(UPDATE_ENDPOINT_GITHUB),
        _ => None,
    }
}

/// 取 https URL 的 host（小写、去端口）。**只认 https**：明文 URL 不该被当成任何可信源。
#[cfg_attr(not(desktop), allow(dead_code))]
fn https_host(raw: &str) -> Option<String> {
    let rest = raw.strip_prefix("https://")?;
    Some(
        rest.split('/')
            .next()?
            .split(':')
            .next()?
            .to_ascii_lowercase(),
    )
}

/// 只按 **host** 判来源：path / query 里出现 `github.com` 不算，避免被构造的 URL 骗过。
/// 也只认 https —— 明文 URL 不该被当成任何一个可信源。
///
/// 两个加速反代 host 也判 `github`：它们只是 GitHub 包的**传输路径**，清单与包仍同源
/// （`artifact_matches_source("github", 反代URL)` 必须放行）；而 Gitee 清单指向反代
/// 仍然是跨源，会被同一道校验挡下。
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn source_of_url(raw: &str) -> Option<&'static str> {
    match https_host(raw)?.as_str() {
        "gitee.com" | "www.gitee.com" => Some("gitee"),
        "github.com" | "www.github.com" | "gh-proxy.com" | "www.gh-proxy.com" | "ghfast.top"
        | "www.ghfast.top" => Some("github"),
        _ => None,
    }
}

/// 清单来源与安装包 URL 是否同源。发布事故把两份清单混着发时，这一条会挡下下载。
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn artifact_matches_source(manifest_source: &str, download_url: &str) -> bool {
    matches!(source_of_url(download_url), Some(s) if s == manifest_source)
}

// 移动端只用它做命令参数类型，不会构造任何变体；桌面端由下载闭包构造。
#[cfg_attr(not(desktop), allow(dead_code))]
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", content = "data")]
pub enum DownloadEvent {
    #[serde(rename = "Started")]
    Started {
        #[serde(rename = "contentLength")]
        content_length: Option<u64>,
    },
    #[serde(rename = "Progress")]
    Progress {
        #[serde(rename = "chunkLength")]
        chunk_length: usize,
    },
    #[serde(rename = "Finished")]
    Finished,
}

/// Channel 进度的纯节流器：首帧立即发，之后按 250ms 或 1% 合并；
/// `finish` 强制冲刷尾帧，Finished 由调用方在尾帧之后发送。
#[derive(Debug, Default)]
pub(crate) struct DownloadProgressGate {
    started: bool,
    downloaded: u64,
    emitted_downloaded: u64,
    pending: u64,
    total: Option<u64>,
    last_emit_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DownloadProgressFrame {
    pub started: bool,
    pub content_length: Option<u64>,
    pub chunk_length: u64,
}

impl DownloadProgressGate {
    pub(crate) fn push(
        &mut self,
        chunk_length: u64,
        content_length: Option<u64>,
        now_ms: i64,
    ) -> Option<DownloadProgressFrame> {
        if let Some(total) = content_length {
            if self.total.map_or(true, |previous| total >= previous) {
                self.total = Some(total);
            }
        }
        self.downloaded = self.downloaded.saturating_add(chunk_length);
        self.pending = self.pending.saturating_add(chunk_length);
        let first = !self.started;
        let percent_due = self.total.is_some_and(|total| {
            total > 0
                && (self.downloaded.saturating_sub(self.emitted_downloaded) as u128) * 100
                    >= total as u128
        });
        if !first && !percent_due && now_ms.saturating_sub(self.last_emit_ms) < 250 {
            return None;
        }
        self.started = true;
        self.last_emit_ms = now_ms;
        self.emitted_downloaded = self.downloaded;
        let frame = DownloadProgressFrame {
            started: first,
            content_length: self.total,
            chunk_length: std::mem::take(&mut self.pending),
        };
        Some(frame)
    }

    pub(crate) fn finish(&mut self) -> Option<DownloadProgressFrame> {
        (self.pending > 0).then(|| {
            self.emitted_downloaded = self.downloaded;
            DownloadProgressFrame {
                started: false,
                content_length: self.total,
                chunk_length: std::mem::take(&mut self.pending),
            }
        })
    }
}

#[cfg(desktop)]
mod desktop {
    use super::{
        artifact_matches_source, encode_update_intent, endpoint_for_source, github_lane_endpoint,
        github_lane_of_url, is_valid_update_source, parse_update_intent, rewrite_url_for_lane,
        source_of_url, DownloadEvent, DownloadProgressGate, UpdateInfo, UpdateIntent,
        UpdaterStatus, GITHUB_LANES, UPDATE_ENDPOINT_GITEE, UPDATE_ENDPOINT_GITHUB,
        UPDATE_INTENT_KEY, UPDATE_SOURCE_PREF_KEY,
    };
    use semver::Version;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;
    use tauri::ipc::Channel;
    use tauri::{AppHandle, Emitter, Manager, State};
    use tauri_plugin_updater::{Update, UpdaterExt};
    use tokio::sync::Notify;
    use url::Url;

    pub const CANCELLED: &str = "UPDATER_CANCELLED";
    /// 安装相位的**名字**（`UpdaterStatus.phase` 的取值）。
    ///
    /// 它是一个**跨层契约**：Rust 写这一格、TS（`src/updater/service.ts`）按它判"能不能取消"。
    /// 以前两个 Rust 调用点各手抄一份字面量 —— 任一侧打错都不会编译失败，只会让
    /// 「安装中不可取消」静默失效（审计 B1-F3）。现在只许引用这个常量。
    pub const PHASE_INSTALLING: &str = "installing";
    /// 清单请求的硬上限：离线/DNS 失败必须在十几秒内结束，不能把启动拖住。
    const CHECK_TIMEOUT: Duration = Duration::from_secs(12);
    /// 已经拿到一个可用候选后，再给其余 GitHub 线路的**宽限**。
    ///
    /// 不给宽限：一条死代理会把「检查更新」拖满自己的 12s；
    /// 宽限太长：快线路已经能升级了，用户却还要盯着转圈等慢线路的更高版本。
    /// 1.5s 是「足够让同城反代回话、又不会让人以为卡死」的折中。
    pub(super) const LANE_GRACE: Duration = Duration::from_millis(1_500);
    /// 下载请求的总超时。
    ///
    /// ⚠️ 这是 reqwest 的**整请求**超时，不是"多久没数据"。120s 在手机热点 / 跨网段下
    /// 传不完一个几十 MB 的安装包 ⇒ 必然在 99% 报"更新失败"，而且重试多少次都一样。
    /// 给 30 分钟：仍然有界（挂死的连接不会永远占着下载锁），但不会误杀慢速链路。
    const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(1800);

    #[derive(Default)]
    pub struct UpdaterSession {
        update: Mutex<Option<Update>>,
        bytes: Mutex<Option<Vec<u8>>>,
        cancel: Mutex<Option<Arc<Notify>>>,
        checking: AtomicBool,
        downloading: AtomicBool,
        /// 来源偏好：`auto | gitee | github`。空串按 `auto`（`Default` 给不出非默认值）。
        /// 用户手动切过之后，连自动检查也沿用这个选择，不会下一秒又飘回去。
        source: Mutex<String>,
        /// 本次检查里**同版本**的其它 GitHub 线路候选（URL 已改写到各自线路）。
        ///
        /// 只服务"下载失败自动换线"：换的是传输路径，版本与签名必须与当前这份完全一致，
        /// 所以版本不同的候选一律不进来（宁可失败，也不能装到旧包）。
        github_fallbacks: Mutex<Vec<(String, Update)>>,
        /// 可查询状态（见 [`UpdaterStatus`] 的理由）。每次跃迁都写这里并 emit。
        ///
        /// `Arc<Mutex<…>>` 而不是裸 `Mutex<…>`：下载进度的回调是 `'static` 闭包，
        /// 它拿不到 `State` 的借用，只能 clone 一份句柄进去（节流时间戳同理）。
        status: Arc<Mutex<UpdaterStatus>>,
        /// 全局状态事件的节流时刻；Channel 进度由独立的 DownloadProgressGate 合并。
        last_emit_ms: Arc<std::sync::atomic::AtomicI64>,
    }

    /// 忙碌位的 Drop 守卫：命令 future 被丢弃（窗口关闭 / 调用方取消 await）时
    /// 也必须复位，否则后续检查/下载会一直收到 `*_IN_PROGRESS`，用户只能重启应用。
    /// 安装相位早就有 `InstallingPhase` 守卫；检查/下载这两格是 2026-11-27 补的。
    struct BusyFlag<'a>(&'a AtomicBool);

    impl Drop for BusyFlag<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::SeqCst);
        }
    }

    impl UpdaterSession {
        fn clear(&self) {
            *self.update.lock().unwrap_or_else(|e| e.into_inner()) = None;
            *self.bytes.lock().unwrap_or_else(|e| e.into_inner()) = None;
            // 换季不清会拿上一版的备用线路去下这一版的包 —— 版本不同，签名也必然对不上。
            self.github_fallbacks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
        /// 改状态并广播（跃迁用，不节流）。广播本身只走 [`emit_now`] 那一处。
        fn set_status(&self, app: &AppHandle, f: impl FnOnce(&mut UpdaterStatus)) {
            {
                let mut st = self.status.lock().unwrap_or_else(|e| e.into_inner());
                f(&mut st);
            }
            emit_now(app, &self.status);
        }

        fn snapshot(&self) -> UpdaterStatus {
            self.status
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }
    }

    /// 立即广播一份快照（跃迁用）。
    fn emit_now(app: &AppHandle, status: &Mutex<UpdaterStatus>) {
        let snapshot = status.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let _ = app.emit("updater-status", &snapshot);
    }

    /// 进度帧的广播：250ms 节流（状态本身照写，查询读得到最新值）。
    fn emit_throttled(
        app: &AppHandle,
        status: &Mutex<UpdaterStatus>,
        last: &std::sync::atomic::AtomicI64,
    ) {
        let now = crate::db::now_ms();
        let prev = last.load(Ordering::Relaxed);
        if now.saturating_sub(prev) < 250 {
            return;
        }
        last.store(now, Ordering::Relaxed);
        emit_now(app, status);
    }

    /// 意图读写的唯一家。拿不到 AppState（启动早期）时留痕并当"没有这一格"。
    ///
    /// 读必须用 `get_setting_checked`：`get_setting` 把 `SQLITE_BUSY` 折成 `None`
    /// （`db/settings.rs` 里那条注释），一次读抖动就会被当成"用户从没要求过更新"。
    fn with_intent_db<T>(app: &AppHandle, f: impl FnOnce(&rusqlite::Connection) -> T) -> Option<T> {
        let state = app.try_state::<Arc<crate::state::AppState>>()?;
        let dbc = state.inner().db.lock().unwrap_or_else(|e| e.into_inner());
        Some(f(&dbc))
    }

    fn log_intent_warn(app: &AppHandle, code: &str, detail: &str) {
        match app.try_state::<Arc<crate::state::AppState>>() {
            Some(s) => s
                .inner()
                .logger
                .warn("updater", format!("code={code} {detail}")),
            None => eprintln!("[gosslan-updater] code={code} {detail}"),
        }
    }

    /// 写意图失败**不阻断更新**：它只是重启后的一个提示，不该让用户连下载都点不动。
    fn save_update_intent(app: &AppHandle, version: &str, stage: &str) {
        let raw = encode_update_intent(&UpdateIntent {
            version: version.to_string(),
            stage: stage.to_string(),
        });
        match with_intent_db(app, |dbc| {
            crate::db::set_setting(dbc, UPDATE_INTENT_KEY, &raw)
        }) {
            Some(Ok(())) => {}
            Some(Err(e)) => log_intent_warn(
                app,
                "UPDATE_INTENT_WRITE_FAILED",
                &format!("key={UPDATE_INTENT_KEY}：{e}"),
            ),
            None => log_intent_warn(app, "UPDATE_INTENT_NO_STATE", "写意图时拿不到 AppState"),
        }
    }

    fn clear_update_intent(app: &AppHandle) {
        match with_intent_db(app, |dbc| crate::db::delete_setting(dbc, UPDATE_INTENT_KEY)) {
            Some(Ok(_)) | None => {}
            Some(Err(e)) => log_intent_warn(
                app,
                "UPDATE_INTENT_CLEAR_FAILED",
                &format!("key={UPDATE_INTENT_KEY}：{e}"),
            ),
        }
    }

    /// 启动时把持久意图灌进全局更新状态（调用点在 `lib.rs::finish_boot`）。
    ///
    /// 三条刻意边界：
    ///  · **不恢复字节，也不恢复 `installing` 相位** —— 官方整包在内存里，进程一走就没了；
    ///    灌成 installing 会造一条「不可取消的假任务」（`updater_cancel` 会一直拒）。
    ///  · **不在这里发网络请求**：前端首帧补拉 `updater_status` 就能看到这一行，
    ///    自动检查负责「重新查清单」；离线时这一行也仍然在，不会被一次检查失败抹掉。
    ///  · 只走 `UpdaterSession::set_status`（广播只有一个家，见 `status_tests`）。
    pub fn restore_update_intent(app: &AppHandle, state: &crate::state::AppState) {
        let raw = {
            let dbc = state.db.lock().unwrap_or_else(|e| e.into_inner());
            match crate::db::get_setting_checked(&dbc, UPDATE_INTENT_KEY) {
                Ok(v) => v,
                Err(e) => {
                    log_intent_warn(
                        app,
                        "UPDATE_INTENT_READ_FAILED",
                        &format!("key={UPDATE_INTENT_KEY}：{e}"),
                    );
                    return;
                }
            }
        };
        let Some(raw) = raw else { return };
        let Some(intent) = parse_update_intent(&raw) else {
            log_intent_warn(app, "UPDATE_INTENT_MALFORMED", "持久意图格式不合法，已丢弃");
            clear_update_intent(app);
            return;
        };
        // 装完没来得及清、或用户手工降过级 ⇒ 这个意图已经过期，不该再造一行。
        let current = app.package_info().version.to_string();
        if is_not_an_upgrade(&current, &intent.version) {
            clear_update_intent(app);
            return;
        }
        let Some(session) = app.try_state::<UpdaterSession>() else {
            log_intent_warn(
                app,
                "UPDATE_INTENT_NO_SESSION",
                "恢复意图时拿不到 UpdaterSession",
            );
            return;
        };
        let v = intent.version.clone();
        session.set_status(app, move |st| {
            st.phase = "idle".to_string();
            st.version = Some(v);
            st.downloaded = 0;
            st.total = None;
            st.error = None;
            st.resumable = true;
            // 来源要等这一轮重新查清单才知道，先标 auto；不继承上次进程里的偏好。
            st.source = "auto".to_string();
        });
        log_updater_info(
            app,
            &format!(
                "code=UPDATE_INTENT_RESTORED version={} stage={}（重查重下，不续传）",
                intent.version, intent.stage
            ),
        );
    }

    /// 当前更新状态（B5）。两个窗口都能读；刚打开的窗口用它在首帧就把进度/完成态画对，
    /// 不必等下一次事件。
    #[tauri::command]
    pub fn updater_status(state: State<'_, UpdaterSession>) -> UpdaterStatus {
        state.snapshot()
    }

    /// 清单版本必须**严格高于**当前版本（禁止降级，2026-10-24 产品裁决）。
    ///
    /// 为什么要在自己的代码里再判一次：更新包是签名的，但「签名有效」只证明它出自发布者，
    /// 不证明它比现在新 —— 清单端点被换、或发布事故把旧包推上 `latest` 时，用户会被安静地
    /// 回滚到已知漏洞版本。官方插件内部也做版本比较，但那条判据住在上游、本仓钉不住；
    /// 这一道让结论能留下 `code=UPDATER_DOWNGRADE_BLOCKED` 的痕迹并明确告诉用户。
    ///
    /// 版本号解析失败按「不升级」处理（失败关闭）：清单形状不对时宁可拒绝并留痕，也不赌。
    pub(super) fn is_not_an_upgrade(current: &str, candidate: &str) -> bool {
        match (Version::parse(current), Version::parse(candidate)) {
            (Ok(current), Ok(candidate)) => candidate <= current,
            _ => true,
        }
    }

    /// 读用户记住的更新源偏好。读不到 / 非法值 ⇒ `auto`（默认）。
    ///
    /// 刻意**不在命令体里直接读库**：那是「持有锁等几秒」的重活（R-18），
    /// 而命令体只该留一次调用 —— 读库这一段整体进阻塞池由调用方负责。
    fn load_source_pref(app: &AppHandle) -> Result<String, String> {
        let s = app.state::<Arc<crate::state::AppState>>().inner().clone();
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // ⚠️ 用 `get_setting_checked`（返回 Result）而不是 `get_setting`（返回 Option）：
        // 「读失败」与「没这条」必须可分（B1-F7 / B3-F3）—— 读失败时折叠成「自动」，
        // 就等于把用户记住的选择悄悄抹掉（他下次会回到自动，且没人知道为什么）。
        let raw = crate::db::get_setting_checked(&dbc, UPDATE_SOURCE_PREF_KEY)
            .map_err(|e| format!("code=UPDATE_SOURCE_PREF_READ_FAILED：{e}"))?
            .unwrap_or_default();
        let v = raw.trim().to_ascii_lowercase();
        if is_valid_update_source(&v) {
            Ok(v)
        } else {
            Ok("auto".to_string())
        }
    }

    /// 落盘用户记住的更新源偏好。
    fn store_source_pref(app: &AppHandle, source: &str) -> Result<(), String> {
        let s = app.state::<Arc<crate::state::AppState>>().inner().clone();
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        crate::db::set_setting(&dbc, UPDATE_SOURCE_PREF_KEY, source)
            .map_err(|e| format!("code=UPDATE_SOURCE_PREF_SAVE_FAILED：{e}"))
    }

    /// 代理诊断：只记录「有没有设置」，**不打印值**（可能带账号密码）。
    /// 用户报「开了系统代理仍更新失败」时，先看这一行就能区分「进程根本没看到代理」
    /// 与「看到了但代理不覆盖 gitee.com / github.com」。
    fn has_env(name: &str) -> bool {
        std::env::var_os(name)
            .map(|v| !v.is_empty())
            .unwrap_or(false)
    }

    /// 按**一个**端点查清单（并发比较的那一半）。
    async fn fetch_manifest(app: &AppHandle, endpoint: &str) -> Result<Option<Update>, String> {
        log_updater_info(
            app,
            &format!(
                "code=UPDATE_PROXY env_http={} env_https={} env_all={} env_no={}",
                has_env("HTTP_PROXY") || has_env("http_proxy"),
                has_env("HTTPS_PROXY") || has_env("https_proxy"),
                has_env("ALL_PROXY") || has_env("all_proxy"),
                has_env("NO_PROXY") || has_env("no_proxy"),
            ),
        );
        let url = Url::parse(endpoint).map_err(|e| format!("code=UPDATE_ENDPOINT_INVALID：{e}"))?;
        let updater = app
            .updater_builder()
            .timeout(CHECK_TIMEOUT)
            .endpoints(vec![url])
            .map_err(|e| format!("code=UPDATE_ENDPOINT_INVALID：{e}"))?
            .build()
            .map_err(|e| e.to_string())?;
        updater.check().await.map_err(|e| e.to_string())
    }

    /// 把一条线路 URL 还原成 GitHub 规范 URL（剥掉反代前缀）；不是 GitHub 包返回 None。
    ///
    /// 检查阶段拿到的清单 URL 已经是规范的，但「从这份清单派生 fallback」时手里那份
    /// 可能已经是反代 URL（胜出线路就是反代）—— 不先还原就会把前缀套两层。
    pub(super) fn canonical_github_url(raw: &str) -> Option<&str> {
        if raw.starts_with("https://github.com/") {
            return Some(raw);
        }
        GITHUB_LANES.iter().find_map(|lane| {
            if lane.prefix.is_empty() {
                return None;
            }
            let rest = raw.strip_prefix(lane.prefix)?;
            rest.starts_with("https://github.com/").then_some(rest)
        })
    }

    /// 从一份 GitHub 清单派生**其它**线路的等价 `Update`：同版本/同签名，只换下载 URL。
    ///
    /// 为什么从 `Update` 派生而不是再查一次：签名校验只认 `signature` 与包字节，换线路
    /// 不换包；重新查会把「同一版本」变成三个发布窗口，反而可能拿到不同的包。
    /// 非 GitHub 包（例如 Gitee）返回空表 —— 拼反代前缀既不等价，也绝不能拿它冒充 GitHub。
    fn github_lane_fallbacks(update: &Update) -> Vec<(String, Update)> {
        let Some(canonical) = canonical_github_url(update.download_url.as_str()) else {
            return Vec::new();
        };
        GITHUB_LANES
            .iter()
            .filter_map(|lane| {
                let url = rewrite_url_for_lane(canonical, lane)?;
                let parsed = Url::parse(&url).ok()?;
                // 当前这份所在的线路本来就在手上，再存一遍只会让下载循环原地重试。
                if parsed.as_str() == update.download_url.as_str() {
                    return None;
                }
                let mut copy = update.clone();
                copy.download_url = parsed;
                Some((lane.id.to_string(), copy))
            })
            .collect()
    }

    /// 显式选 GitHub：把**三条线路并发查一遍**，按版本/到达先后择优。
    ///
    /// 与 `check_auto_race` 的差别：那一条是跨平台（Gitee vs GitHub）；这一条只在 GitHub
    /// 内部选**线路** —— 无论选中哪条，清单与包都仍是 GitHub，界面上的源与同源校验不变。
    ///
    /// 等待策略：**一旦有候选就不再等死线路**。三条都等满 12s 会让「检查更新」被一个
    /// 挂掉的代理拖到最长 12s；拿到候选后再给 `LANE_GRACE` 收更高版本，之后按已有候选裁决。
    async fn check_github_lanes(
        app: &AppHandle,
    ) -> Result<(Option<Update>, Vec<(String, Update)>), String> {
        let (tx, mut rx) = tokio::sync::mpsc::channel(GITHUB_LANES.len());
        for lane in GITHUB_LANES {
            let app = app.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let started = std::time::Instant::now();
                let result = fetch_manifest(&app, &github_lane_endpoint(lane)).await;
                let _ = tx.send((*lane, started.elapsed(), result)).await;
            });
        }
        drop(tx);

        // 候选只收「真正可升级」的 `Ok(Some)`；`Ok(None)` 只用来区分「已是最新」与「全挂」。
        let mut candidates: Vec<(String, Update, Version, Duration)> = Vec::new();
        let mut saw_authoritative_none = false;
        let mut last_err: Option<String> = None;
        let mut grace_deadline: Option<std::time::Instant> = None;
        loop {
            let item = match grace_deadline {
                Some(deadline) => {
                    let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                    match tokio::time::timeout(remaining, rx.recv()).await {
                        Ok(item) => item,
                        // 宽限用尽：已经有人能升级了，不再让死线路拖住检查。
                        Err(_) => break,
                    }
                }
                None => rx.recv().await,
            };
            let Some((lane, elapsed, result)) = item else {
                break;
            };
            log_updater_info(
                app,
                &format!(
                    "code=UPDATE_LANE_TRY lane={} elapsed_ms={}",
                    lane.id,
                    elapsed.as_millis()
                ),
            );
            match result {
                Ok(Some(update)) => {
                    if is_not_an_upgrade(&update.current_version, &update.version) {
                        // 旧清单不是候选，但它确实回话了 ⇒ 不能因此报「全挂」。
                        saw_authoritative_none = true;
                        continue;
                    }
                    let Ok(version) = Version::parse(&update.version) else {
                        // `is_not_an_upgrade` 已经把不可解析的版本挡在外面，这里只是不赌。
                        continue;
                    };
                    let mut update = update;
                    // 清单与包走同一条线路：反代查到的清单，包也必须从反代下。
                    let canonical = canonical_github_url(update.download_url.as_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| update.download_url.to_string());
                    if let Some(parsed) = rewrite_url_for_lane(&canonical, &lane)
                        .and_then(|url| Url::parse(&url).ok())
                    {
                        update.download_url = parsed;
                    }
                    if grace_deadline.is_none() {
                        grace_deadline = Some(std::time::Instant::now() + LANE_GRACE);
                    }
                    candidates.push((lane.id.to_string(), update, version, elapsed));
                }
                Ok(None) => saw_authoritative_none = true,
                Err(e) => {
                    log_updater_info(
                        app,
                        &format!("code=UPDATE_LANE_FAILED lane={} err={e}", lane.id),
                    );
                    last_err = Some(e);
                }
            }
        }

        if candidates.is_empty() {
            if saw_authoritative_none {
                return Ok((None, Vec::new()));
            }
            return Err(last_err.unwrap_or_else(|| {
                "code=UPDATE_CHECK_FAILED：GitHub 的三条线路都没查通".to_string()
            }));
        }

        // 版本最高者胜；版本相同取先回（elapsed 最小）。
        let mut winner = 0usize;
        for index in 1..candidates.len() {
            let (_, _, version, elapsed) = &candidates[index];
            let (_, _, best_version, best_elapsed) = &candidates[winner];
            if version > best_version || (version == best_version && elapsed < best_elapsed) {
                winner = index;
            }
        }
        let (lane_id, update, _, elapsed) = candidates.swap_remove(winner);
        log_updater_info(
            app,
            &format!(
                "code=UPDATE_LANE_WINNER lane={lane_id} version={} elapsed_ms={}",
                update.version,
                elapsed.as_millis()
            ),
        );
        // 同版本各线路都留下（URL 已改写到各自线路）；版本不同的一律不留下 ——
        // 装到旧包比下载慢更糟，而换线只该换传输路径。
        let fallbacks = candidates
            .into_iter()
            .filter(|(_, candidate, _, _)| candidate.version == update.version)
            .map(|(lane, candidate, _, _)| (lane, candidate))
            .collect();
        Ok((Some(update), fallbacks))
    }

    /// 「自动」= **两个端点同时查，等两边都有结论后再挑**（2026-11-27 修正）。
    ///
    /// 旧行为是「谁先回 `Ok` 用谁」，而 `Ok(None)`（清单成功但无更新）也会立刻赢：
    /// Gitee 镜像发布后 30–35 分钟才追上，这段窗口里它先回「已是最新」，
    /// 自动模式就不再等 GitHub —— 用户被卡在旧版本，且永远等不到更新。
    ///
    /// 现在的裁决：
    /// · 只把**真正可升级**的 `Ok(Some)` 当候选（`Some` 的旧清单不算）；
    /// · 多个候选取**版本最高**的，版本相同取**先回**的（快者胜）；
    /// · 没有任何候选、但至少一家明确说「已是最新」⇒ `Ok(None)`；
    /// · 两家都失败才报错（保留最后一个错误）。
    ///
    /// 这样「自动」默认就是「最新且能连上的源」，而不是「碰巧先回话的源」。
    async fn check_auto_race(app: &AppHandle) -> Result<Option<Update>, String> {
        let (tx, mut rx) = tokio::sync::mpsc::channel(2);
        for endpoint in [UPDATE_ENDPOINT_GITEE, UPDATE_ENDPOINT_GITHUB] {
            let app = app.clone();
            let tx = tx.clone();
            tokio::spawn(async move {
                let started = std::time::Instant::now();
                let r = fetch_manifest(&app, endpoint).await;
                let _ = tx.send((endpoint, started.elapsed(), r)).await;
            });
        }
        drop(tx);

        let mut best: Option<(Option<Version>, Update, std::time::Duration, String)> = None;
        let mut saw_authoritative_none = false;
        let mut last_err: Option<String> = None;
        while let Some((endpoint, elapsed, r)) = rx.recv().await {
            let source = source_of_url(endpoint).unwrap_or("unknown").to_string();
            match r {
                Ok(Some(update)) => {
                    // 旧清单（版本不高于当前）不是候选，也不能覆盖另一家的「已是最新」。
                    if is_not_an_upgrade(&update.current_version, &update.version) {
                        log_updater_info(
                            app,
                            &format!(
                                "code=UPDATE_AUTO_STALE source={source} version={} current={}",
                                update.version, update.current_version
                            ),
                        );
                        saw_authoritative_none = true;
                        continue;
                    }
                    // 不用 `.ok()`：这里不是「静默丢弃」，解析失败要显式记成 None，
                    // 才能走下面「不可解析版本只做兜底」的分支（棘轮也不许涨）。
                    #[allow(clippy::manual_ok_err)] // 棘轮禁止 `.ok();`，只能显式匹配
                    let version = match Version::parse(&update.version) {
                        Ok(v) => Some(v),
                        Err(_) => None,
                    };
                    let replace = match (&best, &version) {
                        (None, _) => true,
                        // 两家都能解析：版本高者胜；同版本先回者胜。
                        (Some((Some(best_ver), _, best_elapsed, _)), Some(v)) => {
                            v > best_ver || (v == best_ver && elapsed < *best_elapsed)
                        }
                        // 当前候选可解析、新候选不可解析：不拿它换掉。
                        (Some((Some(_), _, _, _)), None) => false,
                        // 当前候选不可解析：可解析的优先；都不可解析就比谁先回。
                        (Some((None, _, _, _)), Some(_)) => true,
                        (Some((None, _, best_elapsed, _)), None) => elapsed < *best_elapsed,
                    };
                    if replace {
                        best = Some((version, update, elapsed, source.clone()));
                    }
                    log_updater_info(
                        app,
                        &format!(
                            "code=UPDATE_AUTO_CANDIDATE source={source} elapsed_ms={}",
                            elapsed.as_millis()
                        ),
                    );
                }
                Ok(None) => {
                    saw_authoritative_none = true;
                    log_updater_info(
                        app,
                        &format!(
                            "code=UPDATE_AUTO_NO_UPDATE source={source} elapsed_ms={}",
                            elapsed.as_millis()
                        ),
                    );
                }
                Err(e) => {
                    log_updater_info(
                        app,
                        &format!(
                            "code=UPDATE_AUTO_FAILED source={source} elapsed_ms={} err={e}",
                            elapsed.as_millis()
                        ),
                    );
                    last_err = Some(e);
                }
            }
        }

        if let Some((_, update, elapsed, source)) = best {
            log_updater_info(
                app,
                &format!(
                    "code=UPDATE_AUTO_WINNER source={source} version={} elapsed_ms={}",
                    update.version,
                    elapsed.as_millis()
                ),
            );
            return Ok(Some(update));
        }
        if saw_authoritative_none {
            return Ok(None);
        }
        Err(last_err.unwrap_or_else(|| "code=UPDATE_CHECK_FAILED：两个更新源都没查通".to_string()))
    }

    /// 按指定来源查**一次**清单。`auto` 两个端点并发后按版本裁决（见 `check_auto_race`），
    /// 显式 `github` 在 GitHub 的三条线路里择优（见 `check_github_lanes`），
    /// 其它指定源只把那一个端点交给官方插件 ⇒ 清单与安装包天然同源。
    async fn check_once(
        app: &AppHandle,
        state: &UpdaterSession,
        requested: &str,
    ) -> Result<Option<(UpdateInfo, String)>, String> {
        let (update, fallbacks) = if requested == "auto" {
            // 「自动」：两个端点并发，谁快用谁（见 `check_auto_race`）。
            let update = check_auto_race(app).await?;
            // 自动模式命中的如果就是 GitHub 的包，也从这**同一份**清单派生各线路备选：
            // 用户没显式选源，但包已经在 GitHub 上，下载失败时换反代仍是同源同包。
            let fallbacks = update
                .as_ref()
                .filter(|candidate| {
                    source_of_url(candidate.download_url.as_str()) == Some("github")
                })
                .map(github_lane_fallbacks)
                .unwrap_or_default();
            (update, fallbacks)
        } else if requested == "github" {
            // 显式选 GitHub = 在 GitHub 的三条线路里择优，而不是只赌官方直连。
            check_github_lanes(app).await?
        } else {
            let endpoint = endpoint_for_source(requested)
                .ok_or_else(|| "code=UPDATE_SOURCE_INVALID：未知来源".to_string())?;
            (fetch_manifest(app, endpoint).await?, Vec::new())
        };
        let Some(update) = update else {
            return Ok(None);
        };
        // 禁止降级：清单版本必须严格高于当前版本（见 `is_not_an_upgrade`）。
        if is_not_an_upgrade(&update.current_version, &update.version) {
            let msg = format!(
                "code=UPDATER_DOWNGRADE_BLOCKED：清单版本 {} 不高于当前 {}，已拒绝（禁止降级）",
                update.version, update.current_version
            );
            log_updater_error(app, &msg);
            return Err(msg);
        }
        let actual = source_of_url(update.download_url.as_str())
            .unwrap_or("unknown")
            .to_string();
        // 指定源却拿到别家的包 = 发布事故 / 清单污染。失败关闭，不许悄悄换域下包。
        // 反代 host 已被 `source_of_url` 判成 github，所以「GitHub 清单 + 反代包 URL」
        // 仍然通过；Gitee 清单指向反代则在这里被挡下。
        if requested != "auto" && !artifact_matches_source(requested, update.download_url.as_str())
        {
            let msg = format!(
                "code=UPDATE_SOURCE_MISMATCH：从 {requested} 查到的清单却指向 {} 的安装包，已拒绝下载",
                update.download_url.host_str().unwrap_or("未知主机")
            );
            log_updater_error(app, &msg);
            return Err(msg);
        }
        let info = UpdateInfo {
            current_version: update.current_version.clone(),
            version: update.version.clone(),
            notes: update.body.clone(),
            published_at: update.date.map(|d| d.unix_timestamp()),
            source: Some(actual.clone()),
        };
        // 先放 fallback 再放 update：两者分属不同的锁，下载一旦看到 update 就应看到全部退路。
        *state
            .github_fallbacks
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = fallbacks;
        *state.update.lock().unwrap_or_else(|e| e.into_inner()) = Some(update);
        Ok(Some((info, actual)))
    }

    /// 检查更新的**唯一实现**：默认检查与指定源检查都走这里，状态跃迁不分家。
    async fn check_with_source(
        app: AppHandle,
        state: &UpdaterSession,
        requested: String,
    ) -> Result<Option<UpdateInfo>, String> {
        let requested = if is_valid_update_source(&requested) {
            requested
        } else {
            "auto".to_string()
        };
        if state.downloading.load(Ordering::SeqCst) {
            return Err(crate::error_codes::coded(
                crate::error_codes::UPDATER_CHECK_WHILE_DOWNLOADING,
                "更新正在下载，稍后再检查",
            ));
        }
        if state
            .checking
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(crate::error_codes::coded(
                crate::error_codes::UPDATER_CHECK_IN_PROGRESS,
                "更新检查正在进行",
            ));
        }
        let _busy = BusyFlag(&state.checking);
        state.clear();
        state.set_status(&app, |st| {
            st.phase = "checking".to_string();
            st.downloaded = 0;
            st.total = None;
            st.version = None;
            st.error = None;
        });
        // 显式选源必须**严格**按该源查（2026-11-27 用户口径）。
        // 旧行为是 GitHub 失败静默改查 Gitee —— 用户以为自己选的是 GitHub，实际拿到了
        // Gitee 的结果；Gitee 失败时又没有反向回落，行为完全不对称。现在只查用户选的源，
        // 失败就如实报错，由界面给「换到另一源重试」按钮（不偷偷改选择）。
        let checked = check_once(&app, state, &requested).await;
        let effective = requested.clone();
        let mut result: Result<Option<UpdateInfo>, String> = Ok(None);
        match &checked {
            Ok(Some((info, actual))) => {
                let v = info.version.clone();
                let src = actual.clone();
                // #34：查到更新就记下意图。重启后这一格还在，任务中心据此列「重新下载」。
                save_update_intent(&app, &v, "available");
                state.set_status(&app, move |st| {
                    st.phase = "idle".to_string();
                    st.version = Some(v);
                    st.source = src;
                    // `resumable` 刻意不清：自动检查也会走到这里，用户还没重新发起下载，
                    // 那一行不许被这次检查抹掉（离线时更是只剩这一份意图）。
                });
                result = Ok(Some(info.clone()));
            }
            Ok(None) => {
                // 清单明确说"已是最新" ⇒ 旧意图已经过期（多半是装完没清掉）。
                clear_update_intent(&app);
                let src = effective.clone();
                state.set_status(&app, move |st| {
                    st.phase = "idle".to_string();
                    st.resumable = false;
                    st.source = src;
                });
            }
            // 检查失败（离线/清单坏）**不动意图**：一次读抖动不能把用户那条待办弄丢。
            Err(e) => {
                let msg = e.clone();
                let src = effective.clone();
                state.set_status(&app, move |st| {
                    st.phase = "failed".to_string();
                    st.error = Some(msg);
                    st.source = src;
                });
                result = Err(e.clone());
            }
        }
        result
    }

    #[tauri::command]
    pub async fn updater_check(
        app: AppHandle,
        state: State<'_, UpdaterSession>,
    ) -> Result<Option<UpdateInfo>, String> {
        // 默认源 = **用户记住的那一个**（没选过就是 auto）。
        // 为什么不看会话里的那一格：那是「本次临时切过去的」（下载失败后的自动回落），
        // 把它当成默认值就等于让一次网络抖动改掉用户的选择。
        let preferred = load_source_pref(&app)?;
        *state.source.lock().unwrap_or_else(|e| e.into_inner()) = preferred.clone();
        check_with_source(app, state.inner(), preferred).await
    }

    /// 用户**显式**选了更新源（Gitee / GitHub / 自动）⇒ **记住**它。
    ///
    /// 与 `updater_check_source` 的区别（这一条是本轮新增的语义）：
    /// - `updater_check_source`：**本次**换源，不落盘（下载失败后的自动回落走它，
    ///   所以网络抖动**不会**改掉用户的偏好）；
    /// - 本命令：用户自己点的 ⇒ 落盘，下次打开应用默认就用它。
    #[tauri::command(async)]
    pub async fn updater_set_source_pref(
        app: AppHandle,
        state: State<'_, UpdaterSession>,
        source: String,
    ) -> Result<Option<UpdateInfo>, String> {
        let source = source.trim().to_ascii_lowercase();
        if !is_valid_update_source(&source) {
            return Err("code=UPDATE_SOURCE_INVALID：只支持 auto / gitee / github".to_string());
        }
        store_source_pref(&app, &source)?;
        *state.source.lock().unwrap_or_else(|e| e.into_inner()) = source.clone();
        check_with_source(app, state.inner(), source).await
    }

    /// 用户（或失败自动切换）指定来源后重新查清单。
    ///
    /// 切源会 `clear()` 掉手上那份 `Update` 与已下载字节 —— 官方更新器整块内存下载、
    /// 验签后一次返回，换源只能整包重下；这与 #34「重下不续传」是同一条口径。
    #[tauri::command]
    pub async fn updater_check_source(
        app: AppHandle,
        state: State<'_, UpdaterSession>,
        source: String,
    ) -> Result<Option<UpdateInfo>, String> {
        let source = source.trim().to_ascii_lowercase();
        if !is_valid_update_source(&source) {
            return Err("code=UPDATE_SOURCE_INVALID：只支持 auto / gitee / github".to_string());
        }
        *state.source.lock().unwrap_or_else(|e| e.into_inner()) = source.clone();
        check_with_source(app, state.inner(), source).await
    }

    #[tauri::command]
    pub async fn updater_download(
        app: AppHandle,
        state: State<'_, UpdaterSession>,
        on_event: Channel<DownloadEvent>,
    ) -> Result<(), String> {
        if state
            .downloading
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(crate::error_codes::coded(
                crate::error_codes::UPDATER_ALREADY_DOWNLOADING,
                "更新已在下载",
            ));
        }
        let _busy = BusyFlag(&state.downloading);
        let result = async {
            let update = state
                .update
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .ok_or_else(|| {
                    crate::error_codes::coded(
                        crate::error_codes::UPDATER_NO_PENDING_UPDATE,
                        "没有可下载的更新",
                    )
                })?;
            // 换线只换传输路径：这些 fallback 与当前这份是**同一版本/同一签名**，
            // 由 `check_once` 从同一份清单派生（见 `github_lane_fallbacks`）。
            let fallbacks: Vec<(String, Update)> =
                state
                    .github_fallbacks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
            *state.bytes.lock().unwrap_or_else(|e| e.into_inner()) = None;
            // #34：用户真的发起了下载 —— 记下版本与阶段，同时把"待重新下载"行撤掉。
            // 进度归零是刻意的：官方更新器整块内存下载，重启后只能整包重来。
            save_update_intent(&app, &update.version, "downloading");

            // 当前线路先下，失败再按 `GITHUB_LANES` 的先后换反代。用 URL 去重：
            // `check_once` 存的是「各线路」，其中可能有一条就是当前这份。
            let current_url = update.download_url.to_string();
            let current_lane = github_lane_of_url(update.download_url.as_str())
                .unwrap_or("unknown")
                .to_string();
            let mut attempts: Vec<(String, Update)> = Vec::with_capacity(1 + fallbacks.len());
            attempts.push((current_lane, update));
            for (lane, candidate) in fallbacks {
                if candidate.download_url.as_str() == current_url
                    || attempts
                        .iter()
                        .any(|(_, seen)| seen.download_url == candidate.download_url)
                {
                    continue;
                }
                attempts.push((lane, candidate));
            }
            let attempt_count = attempts.len();

            let cancel = Arc::new(Notify::new());
            *state.cancel.lock().unwrap_or_else(|e| e.into_inner()) = Some(cancel.clone());
            // 整个换线循环都在 cancel 的 select 里：取消后不再换下一条线路。
            let outcome = tokio::select! {
                result = async {
                    let mut last_err: Option<String> = None;
                    for (index, (lane, mut update)) in attempts.into_iter().enumerate() {
                        update.timeout = Some(DOWNLOAD_TIMEOUT);
                        // 每条线路都从 0 计：前端收到新的 Started 也会归零，两条线路的字节不能叠加。
                        state.set_status(&app, |st| {
                            st.phase = "downloading".to_string();
                            st.downloaded = 0;
                            st.total = None;
                            st.error = None;
                            st.resumable = false;
                        });
                        let progress = on_event.clone();
                        let callback_progress = on_event.clone();
                        let sink = app.clone();
                        let status = state.status.clone();
                        let last_emit = state.last_emit_ms.clone();
                        let gate = Arc::new(Mutex::new(DownloadProgressGate::default()));
                        let callback_gate = gate.clone();
                        let download = update.download(
                            move |chunk_length, content_length| {
                                {
                                    let mut st = status.lock().unwrap_or_else(|e| e.into_inner());
                                    st.total = content_length.or(st.total);
                                    st.downloaded = st.downloaded.saturating_add(chunk_length as u64);
                                }
                                emit_throttled(&sink, &status, &last_emit);
                                if let Some(frame) = callback_gate
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .push(chunk_length as u64, content_length, crate::logging::now_ms())
                                {
                                    if frame.started {
                                        emit_now(&sink, &status);
                                        let _ = callback_progress.send(DownloadEvent::Started {
                                            content_length: frame.content_length,
                                        });
                                    }
                                    if frame.chunk_length > 0 {
                                        let _ = callback_progress.send(DownloadEvent::Progress {
                                            chunk_length: frame.chunk_length as usize,
                                        });
                                    }
                                }
                            },
                            || {},
                        );
                        match download.await {
                            Ok(bytes) => {
                                if let Some(frame) = gate.lock().unwrap_or_else(|e| e.into_inner()).finish() {
                                    let _ = progress.send(DownloadEvent::Progress {
                                        chunk_length: frame.chunk_length as usize,
                                    });
                                }
                                let _ = progress.send(DownloadEvent::Finished);
                                let bytes_len = bytes.len() as u64;
                                // 整包是**常驻内存**的一份（`Mutex<Option<Vec<u8>>>`）⇒ 它多大就得记多大。
                                crate::mem_diag::note_big_alloc("update_package_held", bytes_len);
                                *state.bytes.lock().unwrap_or_else(|e| e.into_inner()) = Some(bytes);
                                state.set_status(&app, move |st| {
                                    st.phase = "ready".to_string();
                                    st.downloaded = bytes_len;
                                    st.error = None;
                                });
                                return Ok(());
                            }
                            Err(e) => {
                                let msg = e.to_string();
                                // 还有下一条线路才叫「换线」；最后一条失败就是整体失败。
                                if index + 1 < attempt_count {
                                    log_updater_info(
                                        &app,
                                        &format!("code=UPDATE_LANE_FALLBACK lane={lane} err={msg}"),
                                    );
                                }
                                last_err = Some(msg);
                            }
                        }
                    }
                    let msg = last_err.unwrap_or_else(|| {
                        "code=UPDATE_CHECK_FAILED：没有可下载的更新".to_string()
                    });
                    let shown = msg.clone();
                    state.set_status(&app, move |st| {
                        st.phase = "failed".to_string();
                        st.error = Some(shown);
                    });
                    Err::<(), String>(msg)
                } => Some(result),
                _ = cancel.notified() => None,
            };
            *state.cancel.lock().unwrap_or_else(|e| e.into_inner()) = None;
            match outcome {
                Some(result) => result,
                // 取消时 future 被 drop：HTTP 读取停止、半包 Vec 释放；没有文件/安装器状态。
                None => {
                    state.set_status(&app, |st| {
                        st.phase = "cancelled".to_string();
                        st.downloaded = 0;
                    });
                    Err(CANCELLED.to_string())
                }
            }
        }
        .await;
        result
    }

    /// 取消下载。`Downloading`/`Ready` 都成立；**安装阶段不可取消**（那时字节已经交给安装器，
    /// 这一条由前端不显示取消按钮 + 这里直接返回错误两道保证）。
    #[tauri::command]
    pub fn updater_cancel(app: AppHandle, state: State<'_, UpdaterSession>) -> Result<(), String> {
        if state.status.lock().unwrap_or_else(|e| e.into_inner()).phase == PHASE_INSTALLING {
            // 被拒也要留痕（审计 B1-F1）：这个模块原先只有失败码，取消的两种结局都没有码。
            log_updater_info(&app, "code=UPDATER_CANCEL outcome=refused_installing");
            return Err(crate::error_codes::coded(
                crate::error_codes::UPDATER_CANCEL_AFTER_INSTALL,
                "安装已经开始，无法取消",
            ));
        }
        let signalled = if let Some(cancel) = state
            .cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            cancel.notify_one();
            true
        } else {
            false
        };
        *state.bytes.lock().unwrap_or_else(|e| e.into_inner()) = None;
        // #34：取消是用户明确放弃这一版 ⇒ 重启后不该再拿同一条待办来烦他。
        clear_update_intent(&app);
        state.set_status(&app, |st| {
            st.phase = "cancelled".to_string();
            st.downloaded = 0;
            st.resumable = false;
        });
        // `signalled=false` 表示当时没有在飞的下载（点了取消但没东西可停）—— 这一格
        // 与"真的打断了"在排障时是两件事。
        log_updater_info(
            &app,
            &format!("code=UPDATER_CANCEL outcome=cancelled signalled={signalled}"),
        );
        Ok(())
    }

    /// `installing` 相位的清道夫（复审）：命令 future 被丢弃时（窗口关闭 / 调用方取消
    /// await），相位不能永久停在 `installing` —— 那会让 `updater_cancel` 永远拒绝、
    /// 界面永远转圈，用户只能重启应用。正常路径在返回前把 `armed` 置 false。
    struct InstallingPhase<'a> {
        app: &'a AppHandle,
        state: &'a UpdaterSession,
        armed: bool,
    }

    impl Drop for InstallingPhase<'_> {
        fn drop(&mut self) {
            if self.armed {
                self.state.set_status(self.app, |st| {
                    st.phase = "failed".to_string();
                    st.error = Some(
                        "code=UPDATER_INSTALL_ABORTED：安装任务被中断（窗口关闭或进程退出）"
                            .to_string(),
                    );
                });
            }
        }
    }

    /// 安装**之前**的复查：手里这份下载可能花了几十分钟，期间可能已经发布了更新的版本。
    ///
    /// 返回 `Some(info)` = 清单上出现了**严格更高**的版本 ⇒ 手里这份已经过期，字节已丢弃，
    /// 调用方应改为显示"有新版本，需要重新下载"；返回 `None` = 手里这份仍是最新（或清单读不到）。
    ///
    /// 为什么不复用 `updater_check`：那条命令会 `clear()` 掉已下载的字节 —— 在 ready 态调用
    /// 它等于"点一下检查就把几十 MB 扔了"。这里只在**确实更高**时才丢。
    #[cfg(desktop)]
    #[tauri::command]
    pub async fn updater_recheck_ready(
        app: AppHandle,
        state: State<'_, UpdaterSession>,
    ) -> Result<Option<UpdateInfo>, String> {
        let held = state.snapshot();
        if held.phase != "ready" {
            return Ok(None);
        }
        let Some(held_version) = held.version.clone() else {
            return Ok(None);
        };
        let updater = app
            .updater_builder()
            .timeout(CHECK_TIMEOUT)
            .build()
            .map_err(|e| e.to_string())?;
        let Some(update) = updater.check().await.map_err(|e| e.to_string())? else {
            return Ok(None);
        };
        // 清单版本不高于手里这份 ⇒ 仍是最新，**保留**已下载的字节。
        if is_not_an_upgrade(&held_version, &update.version) {
            return Ok(None);
        }
        let info = UpdateInfo {
            current_version: update.current_version.clone(),
            version: update.version.clone(),
            notes: update.body.clone(),
            published_at: update.date.map(|d| d.unix_timestamp()),
            source: source_of_url(update.download_url.as_str()).map(|s| s.to_string()),
        };
        // 过期了：丢掉旧字节，并把清单换成新的那份，用户点"下载"就能直接开始。
        state.clear();
        *state.update.lock().unwrap_or_else(|e| e.into_inner()) = Some(update);
        // #34：手里那份被更高版本顶掉了，持久意图必须跟着换，否则重启会提示旧版本。
        save_update_intent(&app, &info.version, "available");
        let v = info.version.clone();
        state.set_status(&app, move |st| {
            st.phase = "idle".to_string();
            st.version = Some(v);
            st.downloaded = 0;
            st.total = None;
            st.error = None;
        });
        log_updater_error(
            &app,
            &format!(
                "code=UPDATER_SUPERSEDED：已下载的 {held_version} 已被更高版本超越，字节已丢弃"
            ),
        );
        Ok(Some(info))
    }

    #[tauri::command]
    pub async fn updater_install(
        // Windows 由官方 install 内部退出进程，不经过下面的 restart 分支。
        app: AppHandle,
        state: State<'_, UpdaterSession>,
    ) -> Result<(), String> {
        if state.downloading.load(Ordering::SeqCst) {
            return Err(crate::error_codes::coded(
                crate::error_codes::UPDATER_INSTALL_WHILE_DOWNLOADING,
                "更新仍在下载",
            ));
        }
        // PERF-01：整包**移动**而不是 clone —— 峰值从 2× 包体降到 1×。
        //
        // 上一版用 clone 的理由是真的（`install` 会在验签/解包/复制任一环节失败，
        // take 掉之后用户再点"安装"只会得到"没有可安装的更新"，几十 MB 白下），
        // 但那个理由要的是**失败可重试**，不是"必须留一份副本"。所以这里 take，
        // 失败时把两样原样退回去（见下面的 `Some(` 回填）。
        let taken_update = state
            .update
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let taken_bytes = state.bytes.lock().unwrap_or_else(|e| e.into_inner()).take();
        let missing = if taken_update.is_none() {
            crate::error_codes::coded(crate::error_codes::UPDATER_NO_UPDATE, "没有可安装的更新")
        } else {
            crate::error_codes::coded(
                crate::error_codes::UPDATER_NOT_DOWNLOADED,
                "更新尚未下载完成",
            )
        };
        let (update, bytes) = match (taken_update, taken_bytes) {
            (Some(update), Some(bytes)) => (update, bytes),
            (update, bytes) => {
                // 缺一样也要把已取出的那份放回去：只 take 一半会让下一次重试同样失败。
                if let Some(update) = update {
                    *state.update.lock().unwrap_or_else(|e| e.into_inner()) = Some(update);
                }
                if let Some(bytes) = bytes {
                    *state.bytes.lock().unwrap_or_else(|e| e.into_inner()) = Some(bytes);
                }
                return Err(missing.to_string());
            }
        };
        state.set_status(&app, |st| {
            st.phase = PHASE_INSTALLING.to_string();
            st.error = None;
        });
        // **更新装完那次"没有关停标记的运行结尾"不是崩溃**（2026-10-27 现场里 01:39 那一趟
        // 就是这样被读成一次不明死法）。2026-11-09 按插件源码复核了"到底是谁结束进程"
        // （tauri-plugin-updater 2.14.0，`updater.rs` 的 Windows `install_inner`）：
        // `ShellExecuteW` 拉起 NSIS 之后**插件自己** `std::process::exit(0)`，`install`
        // 在 Windows 上根本不返回 ⇒ 走不到任何 shutdown 钩子，也走不到下面的
        // `UPDATER_INSTALL_DONE`（那一行只服务 macOS/Linux 的 restart 路径）。
        // 所以必须在这里、交棒**之前**把它写进不轮转的现场文件。
        // 版本号只在 BEGIN 里给：`update` 马上要被 `move` 进阻塞任务，为了 DONE 那一行
        // 再 clone 一份会直接撞上本函数那条 PERF-01 判据（安装路径里除错误文案外不许 clone）。
        crate::logging::crash_note(&format!(
            ">>> code=UPDATER_INSTALL_BEGIN version={} pid={}（这一步之后进程被安装器结束属正常）",
            update.version,
            std::process::id()
        ));
        // 从这里起到返回前，future 若被丢弃就由守卫把相位改回 `failed`。
        let mut installing = InstallingPhase {
            app: &app,
            state: state.inner(),
            armed: true,
        };
        // 解包/验签/复制是同步重活：放到阻塞池，别占 tokio worker（单 runtime 会被饿死）。
        // 闭包**带回** update/bytes，失败时由调用处放回会话；成功时随闭包一起 drop。
        let outcome = tokio::task::spawn_blocking(move || {
            let result = update.install(&bytes);
            (result, update, bytes)
        })
        .await;
        let (installed, update, bytes) = match outcome {
            Ok(v) => v,
            Err(join) => {
                // 阻塞任务被中断/panic：整包已随闭包 drop，只能让用户重下。
                // 这是"失败可重试"唯一覆盖不到的一格，必须留痕，不许假装成普通失败。
                installing.armed = false;
                let msg = format!("code=UPDATER_INSTALL_FAILED：安装任务中断：{join}");
                log_updater_error(&app, &msg);
                state.set_status(&app, |st| {
                    st.phase = "failed".to_string();
                    st.error = Some(msg.clone());
                });
                return Err(msg);
            }
        };
        if let Err(e) = installed {
            // 现场放回去：验签不符/磁盘满/目录被占都是"可以再试一次"的失败。
            installing.armed = false;
            *state.update.lock().unwrap_or_else(|e| e.into_inner()) = Some(update);
            *state.bytes.lock().unwrap_or_else(|e| e.into_inner()) = Some(bytes);
            let msg = format!("code=UPDATER_INSTALL_FAILED：{e}");
            log_updater_error(&app, &msg);
            state.set_status(&app, |st| {
                st.phase = "failed".to_string();
                st.error = Some(msg.clone());
            });
            return Err(msg);
        }
        // 成功：两样都已随安装一起用掉（`take` 之后会话里本来就是空的，不必再 clear）。
        installing.armed = false;
        // Windows 走不到这里（`install` 在插件内部就 exit(0) 了，见上面 BEGIN 处的说明）；
        // 这一行服务 macOS/Linux：`install` 返回后本进程自己 restart。
        crate::logging::crash_note(">>> code=UPDATER_INSTALL_DONE（本进程接下来由 restart 结束）");
        // 安装成功：这一版的意图已经兑现，清掉（Windows 走不到这里，但那一侧进程会
        // 被安装器结束，下轮启动由 `restore_update_intent` 的版本比较把旧意图判为过期）。
        clear_update_intent(&app);
        state.set_status(&app, |st| {
            st.phase = "idle".to_string();
            st.resumable = false;
        });
        #[cfg(windows)]
        {
            // NSIS 安装器默认会在成功后重启应用；走到这里说明安装器已交棒。
            Ok(())
        }
        #[cfg(not(windows))]
        {
            // macOS/Linux：安装完成后由本进程重启到新版本。
            crate::logging::crash_note(">>> code=UPDATER_RESTART");
            app.restart()
        }
    }

    /// 更新器**结局**留痕（不是错误：取消被打断不该按 error 记）。
    fn log_updater_info(app: &AppHandle, msg: &str) {
        match app.try_state::<std::sync::Arc<crate::state::AppState>>() {
            Some(s) => s.inner().logger.info("updater", msg.to_string()),
            None => eprintln!("[gosslan-updater] {msg}"),
        }
    }

    /// 更新器错误留痕（`code=UPDATER_INSTALL_FAILED` / `code=UPDATER_DOWNGRADE_BLOCKED`）。
    ///
    /// 一条日志写不出去不该连累返回值：`logger` 拿不到时退回 stderr，
    /// 反正这条错误的**可定位性**由返回给前端的同一个字符串兜底。
    fn log_updater_error(app: &AppHandle, msg: &str) {
        match app.try_state::<std::sync::Arc<crate::state::AppState>>() {
            Some(s) => s.inner().logger.error("updater", msg.to_string()),
            None => eprintln!("[gosslan-updater] {msg}"),
        }
    }

    #[tauri::command]
    pub fn updater_close(app: AppHandle, state: State<'_, UpdaterSession>) -> Result<(), String> {
        if let Some(cancel) = state
            .cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            cancel.notify_one();
        }
        state.clear();
        // #34：「稍后处理」/关闭更新入口同样清掉持久意图，否则重启后又冒出来。
        clear_update_intent(&app);
        state.set_status(&app, |st| {
            st.phase = "idle".to_string();
            st.downloaded = 0;
            st.total = None;
            st.version = None;
            st.error = None;
            st.resumable = false;
            // 偏好留着（用户选过就别重置）。
        });
        Ok(())
    }
}

#[cfg(desktop)]
pub use desktop::*;

// 移动端不注册 updater 插件（官方插件只支持桌面）。命令仍注册，统一返回“不支持”，
// 这样 `generate_handler!` 不需要按平台拆成两份；前端在移动端也不会展示更新入口。
#[cfg(not(desktop))]
#[derive(Default)]
pub struct UpdaterSession;

/// 移动端：更新入口本身不展示，但命令面要与桌面同形（`generate_handler!` 不按平台拆）。
/// 返回 `unsupported` 而不是空相位：前端据此永远不把"更新下载"当成一个任务列出来。
#[cfg(not(desktop))]
#[tauri::command]
pub fn updater_status() -> UpdaterStatus {
    UpdaterStatus {
        phase: "unsupported".to_string(),
        ..Default::default()
    }
}

#[cfg(not(desktop))]
#[tauri::command]
pub async fn updater_check() -> Result<Option<UpdateInfo>, String> {
    Err("应用内更新仅支持桌面端".to_string())
}

/// 移动端没有应用内更新器，命令面仍与桌面同形（`generate_handler!` 不按平台拆）。
#[cfg(not(desktop))]
#[tauri::command]
pub async fn updater_check_source(_source: String) -> Result<Option<UpdateInfo>, String> {
    Err("应用内更新仅支持桌面端".to_string())
}

#[cfg(not(desktop))]
#[tauri::command]
pub async fn updater_set_source_pref(_source: String) -> Result<Option<UpdateInfo>, String> {
    Err("应用内更新仅支持桌面端".to_string())
}

#[cfg(not(desktop))]
#[tauri::command]
pub async fn updater_download(_on_event: tauri::ipc::Channel<DownloadEvent>) -> Result<(), String> {
    Err("应用内更新仅支持桌面端".to_string())
}

#[cfg(not(desktop))]
#[tauri::command]
pub fn updater_cancel() -> Result<(), String> {
    Err("应用内更新仅支持桌面端".to_string())
}

#[cfg(not(desktop))]
#[tauri::command]
pub async fn updater_recheck_ready() -> Result<Option<UpdateInfo>, String> {
    Err("应用内更新仅支持桌面端".to_string())
}

#[cfg(not(desktop))]
#[tauri::command]
pub async fn updater_install() -> Result<(), String> {
    Err("应用内更新仅支持桌面端".to_string())
}

#[cfg(not(desktop))]
#[tauri::command]
pub fn updater_close() -> Result<(), String> {
    Err("应用内更新仅支持桌面端".to_string())
}

// ---------------- 形状判据（B5：状态可查询、广播一个家、安装不可取消） ----------------
#[cfg(all(test, desktop))]
mod status_tests {
    use super::desktop::{canonical_github_url, is_not_an_upgrade, LANE_GRACE, PHASE_INSTALLING};

    /// 取一个顶层函数的函数体（到下一个顶层 `}` 为止，足够覆盖这几条断言）。
    fn body_of<'a>(src: &'a str, needle: &str) -> &'a str {
        let at = src
            .find(needle)
            .unwrap_or_else(|| panic!("找不到 {needle} —— 改名/搬家时这里必须同步"));
        let rest = &src[at..];
        let end = rest.find("\n    }\n").map(|i| i + 6).unwrap_or(rest.len());
        &rest[..end]
    }

    /// 广播只有一个家。
    ///
    /// 两个地方各 emit 一次，迟早会有一处忘了节流（进度帧一秒几十条）或忘了写快照
    /// （于是查询读到的比界面旧）。`emit_now` / `emit_throttled` 都只走这一个 emit 点。
    #[test]
    fn updater_status_has_exactly_one_emit_home() {
        // ⚠️ 先切掉本测试模块：`include_str!` 读的是整份文件，下面那条断言的**字面量**
        // 就在测试里 ⇒ 不切的话它自己会被数成第二个 emit 点（第一版实测 2 vs 1）。
        let src = include_str!("updater.rs");
        let prod = &src[..src.find("#[cfg(all(test, desktop))]").unwrap_or(src.len())];
        assert_eq!(
            prod.matches("emit(\"updater-status\"").count(),
            1,
            "广播只能有一个家（`emit_now`）；第二处就会漏节流或漏写快照"
        );
    }

    /// 三处关键跃迁都必须写状态，否则"可查询"是假的（窗口刚打开时读到 idle）。
    #[test]
    fn every_major_transition_writes_the_status() {
        let src = include_str!("updater.rs");
        let download = body_of(src, "pub async fn updater_download(");
        assert!(
            download.contains("\"downloading\"") && download.contains("\"ready\""),
            "下载必须同时写「开始」与「下完」两个相位"
        );
        let install = body_of(src, "pub async fn updater_install(");
        assert!(
            install.contains("st.phase = PHASE_INSTALLING.to_string()"),
            "安装阶段必须写 installing（常量）：否则取消按钮判断不出「已经不能取消了」"
        );
        let status_cmd = body_of(src, "pub fn updater_status(");
        assert!(
            status_cmd.contains("snapshot()"),
            "查询命令必须读同一份快照（不许自己再拼一个状态）"
        );
    }

    /// 安装阶段不可取消：**字节已经交给安装器**，取消只会留下半装现场。
    ///
    /// 这一条原来只 grep「两处都有 `"installing"`」—— 写与判各手抄一份，**任一侧打错都不会
    /// 编译失败**，只会让「安装中不可取消」静默失效（审计 B1-F3）。现在把形状改强：
    ///  ① 相位名在代码里只许出现**一次**（常量定义；注释行里的说明不算）；
    ///  ② 写相位与判相位都必须引用常量（手抄的字面量会同时打破 ① 与 ②）；
    ///  ③ 值必须原样出现在 `src/updater/service.ts`（TS 状态机是另一个家，跨层不许漂）。
    #[test]
    fn install_phase_is_not_cancellable() {
        let src = include_str!("updater.rs");
        let prod = &src[..src.find("#[cfg(all(test, desktop))]").unwrap_or(src.len())];
        let literals = prod
            .lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .filter(|l| l.contains("\"installing\""))
            .count();
        assert_eq!(
            literals, 1,
            "相位名在代码里只许出现一次（常量定义）—— 两处手抄正是这条缺陷的形状"
        );
        assert!(
            prod.contains("pub const PHASE_INSTALLING: &str = \"installing\";"),
            "常量的名字与值都要逐字钉住（TS 侧按这个值判）"
        );

        let cancel = body_of(src, "pub fn updater_cancel(");
        assert!(
            cancel.contains("== PHASE_INSTALLING") && cancel.contains("无法取消"),
            "取消必须在 installing 相位直接拒绝（前端不显示按钮是第二道，不是唯一一道）"
        );
        let install = body_of(src, "pub async fn updater_install(");
        assert!(
            install.contains("st.phase = PHASE_INSTALLING.to_string()"),
            "写相位也必须用同一个常量 ⇒ 写与判不可能再各漂一份"
        );

        // 跨层：前端那一侧没有共享常量，值只能靠对账。这里读的是 TS 状态机的唯一家，
        // 且比对的是**常量当前的值**（不是手抄的 "installing"）—— 后端改名而前端没跟上，
        // 这条就红。
        let ts = include_str!("../../../src/updater/service.ts");
        let literal = format!("\"{PHASE_INSTALLING}\"");
        assert!(
            ts.contains(&literal),
            "src/updater/service.ts 里没有 {literal} ⇒ 前端判不出安装相位，取消按钮会在安装中又冒出来"
        );
    }

    /// 用户**显式**选的更新源必须被**记住**（落盘），而**自动回落**不许改它。
    ///
    /// 用户 2026-11-15：「如果用户选了 Gitee 或者选了 GitHub，这个就是缓存下来，
    /// 下次默认用那个对应的渠道去更新，就是如果用户不改的话」。
    ///
    /// 三条分别钉住：用户点的那条走落盘命令；自动回落走的那条**不**落盘
    /// （网络抖动不该改用户的偏好）；默认检查读的是「记住的那一个」。
    #[test]
    fn an_explicit_source_choice_is_remembered_but_the_auto_fallback_is_not() {
        let src = include_str!("updater.rs");
        let set_pref = body_of(src, "pub async fn updater_set_source_pref(");
        assert!(
            set_pref.contains("store_source_pref("),
            "用户点的源必须落盘（否则下次启动又回到自动）"
        );
        assert!(
            set_pref.contains("check_with_source("),
            "记住之后要立刻按那个源查清单（用户点了就该看到那个源的结果）"
        );
        let check_source = body_of(src, "pub async fn updater_check_source(");
        assert!(
            !check_source.contains("store_source_pref("),
            "临时切源（下载失败后的自动回落走它）**不许**写偏好 —— 网络抖动不是用户的选择"
        );
        let check = body_of(src, "pub async fn updater_check(");
        assert!(
            check.contains("load_source_pref("),
            "默认检查必须读用户记住的那个源"
        );
        // 偏好只有三个合法值（其余按 auto 处理，不许被当成某个源）。
        assert!(super::is_valid_update_source("auto"));
        assert!(super::is_valid_update_source("gitee"));
        assert!(super::is_valid_update_source("github"));
        assert!(!super::is_valid_update_source("gitee.com"));
        assert!(!super::is_valid_update_source(""));
    }

    /// 「自动」= **两个端点并发查，等两边都有结论后挑版本最高的**（2026-11-27 修正）。
    ///
    /// 旧行为是「第一个回 `Ok` 的赢」，而 `Ok(None)`（清单成功但无更新）也会立刻赢：
    /// Gitee 镜像延迟窗口里会先回「已是最新」，自动模式就不再等 GitHub。
    /// 判据钉住：两个源都查、并发、候选要过滤「不可升级」、多候选取最高版本。
    #[test]
    fn auto_mode_waits_for_both_endpoints_and_picks_the_newest() {
        let src = include_str!("updater.rs");
        let race = body_of(src, "async fn check_auto_race(");
        assert!(
            race.contains("UPDATE_ENDPOINT_GITEE") && race.contains("UPDATE_ENDPOINT_GITHUB"),
            "两个源都要查（只查一个就会漏掉更新）"
        );
        assert!(
            race.contains("tokio::spawn("),
            "必须**并发**查（串行会把检查时间翻倍）"
        );
        assert!(
            race.contains("is_not_an_upgrade(") && race.contains("Version::parse("),
            "候选必须过滤「不高于当前」的旧清单，并按版本挑最高"
        );
        assert!(
            race.contains("saw_authoritative_none") && race.contains("UPDATE_AUTO_WINNER"),
            "没有候选时才能回「已是最新」；有候选时要记录赢家"
        );
        assert!(
            !race.contains("Ok(v) => return Ok(v)"),
            "不许再「第一个 Ok 就返回」——Ok(None) 也会赢，正是旧 bug"
        );
        let once = body_of(src, "async fn check_once(");
        assert!(once.contains("check_auto_race("), "auto 分支必须走并发那条");
        assert!(
            once.contains("fetch_manifest("),
            "指定源走单端点那条（清单与安装包同源）"
        );
    }

    /// PERF-01：安装时整包必须**移动**（峰值 2× 包体 → 1×），而失败必须把现场放回去。
    ///
    /// 这两条是一起的：只 take 不回填会把"失败可重试"退化成"失败要重下几十 MB"，
    /// 而只回填不 take 就是原来的 2× 峰值。判据只看这一处函数体，
    /// `clone` 允许出现的唯一位置是错误文案（它没有整包那么大）。
    #[test]
    fn install_moves_the_package_and_restores_it_on_failure() {
        let src = include_str!("updater.rs");
        let install = body_of(src, "pub async fn updater_install(");
        assert_eq!(
            install.matches(".take()").count(),
            2,
            "update 与 bytes 都必须 take 出来（整包移动，不 clone）"
        );
        assert_eq!(
            install.matches(".clone()").count(),
            install.matches("msg.clone()").count(),
            "安装路径里除错误文案外不许出现 clone —— 那正是 PERF-01 的 2× 峰值"
        );
        // 回填必须发生在**两处**：缺一样的分支 + 安装失败的分支。
        // 只断言 contains 会被"缺一样"那一处满足（复审指出过这个假绿）。
        assert_eq!(
            install.matches("= Some(update)").count(),
            2,
            "缺一样分支与安装失败分支都必须把 update 放回会话"
        );
        assert_eq!(
            install.matches("= Some(bytes)").count(),
            2,
            "缺一样分支与安装失败分支都必须把整包放回会话，否则用户要重新下载几十 MB"
        );
        assert_eq!(
            install.matches("log_updater_error(").count(),
            2,
            "两格失败（install 报错、阻塞任务中断）都要留痕"
        );
        assert_eq!(
            install.matches("code=UPDATER_INSTALL_FAILED").count(),
            2,
            "两格失败（install 报错、阻塞任务中断）都要留同一个可检索码"
        );
        // `installing` 相位的 Drop 守卫（复审）：future 被丢弃时不能永久停在 installing。
        assert!(
            src.contains("struct InstallingPhase") && src.contains("UPDATER_INSTALL_ABORTED"),
            "安装阶段必须有 Drop 守卫，否则窗口一关相位就永久卡在 installing"
        );
    }

    /// 禁止降级（审计 §13，2026-10-24 产品裁决）：清单版本必须**严格高于**当前版本。
    ///
    /// 三个对照方向都要有，否则「全都拒绝」也能让降级那条通过：
    /// 更低/相同 ⇒ 拒绝；更高 ⇒ 放行。预发布按 semver 比（`5.8.0-beta.1 < 5.8.0`），
    /// 解析失败按失败关闭处理 —— 清单形状不对时不许赌。
    #[test]
    fn a_manifest_at_or_below_the_current_version_is_refused() {
        assert!(is_not_an_upgrade("5.7.28", "5.7.27"), "更低版本必须拒绝");
        assert!(is_not_an_upgrade("5.7.28", "5.7.28"), "相同版本不算更新");
        assert!(!is_not_an_upgrade("5.7.28", "5.7.29"), "更高补丁版必须放行");
        assert!(!is_not_an_upgrade("5.7.28", "5.8.0"), "更高次版本必须放行");
        assert!(
            is_not_an_upgrade("5.8.0", "5.8.0-beta.1"),
            "5.8.0-beta.1 低于 5.8.0（预发布按 semver 比较）"
        );
        assert!(
            !is_not_an_upgrade("5.8.0-beta.1", "5.8.0"),
            "正式版高于同号预发布"
        );
        assert!(
            is_not_an_upgrade("5.7.28", "banana"),
            "非法候选版本必须拒绝"
        );
        assert!(
            is_not_an_upgrade("banana", "5.8.0"),
            "非法当前版本也必须失败关闭"
        );
    }

    /// 判据必须**接在检查路径上**：只写一个纯函数、`updater_check` 不调用它，等于没做。
    /// 同时钉住拒绝时的可检索码与日志出口（用户要能在运行日志里找到它）。
    #[test]
    fn check_refuses_a_manifest_that_is_not_newer() {
        let src = include_str!("updater.rs");
        // 锚点跟着实现搬家：检查逻辑现在住在 `check_once`（命令只是包装），
        // 继续盯 `updater_check` 的函数体会读到一层空壳 ⇒ 判据空转。
        let check = body_of(src, "async fn check_once(");
        assert!(
            check.contains("is_not_an_upgrade("),
            "检查路径必须调用降级判据"
        );
        assert!(
            check.contains("UPDATER_DOWNGRADE_BLOCKED") && check.contains("log_updater_error("),
            "拒绝降级必须留 `code=UPDATER_DOWNGRADE_BLOCKED` 的日志痕迹"
        );
        // 被拒的那份 `Update` 不许留在会话里（否则用户还能点「下载」把它装回去）。
        let gate = check.find("is_not_an_upgrade(").unwrap();
        let insert = check.find("= Some(update)").unwrap();
        assert!(gate < insert, "降级判定必须发生在把 update 放进会话之前");
    }

    /// `canonical_github_url` 是 fallback 派生的地基：反代前缀剥一层、非 GitHub 返回 None。
    /// 少了这条，胜出线路是反代时会把前缀套两层（`https://gh-proxy.com/https://gh-proxy.com/…`）。
    #[test]
    fn canonical_github_url_strips_proxy_prefixes_only() {
        assert_eq!(
            canonical_github_url("https://github.com/w/x/a.exe"),
            Some("https://github.com/w/x/a.exe")
        );
        assert_eq!(
            canonical_github_url("https://gh-proxy.com/https://github.com/w/x/a.exe"),
            Some("https://github.com/w/x/a.exe")
        );
        assert_eq!(
            canonical_github_url("https://ghfast.top/https://github.com/w/x/a.exe"),
            Some("https://github.com/w/x/a.exe")
        );
        assert_eq!(canonical_github_url("https://gitee.com/w/x/a.exe"), None);
        assert_eq!(
            canonical_github_url("https://gh-proxy.com/https://gitee.com/w/x"),
            None,
            "反代前缀后面必须仍是 GitHub URL（否则会把 Gitee 包拼成 GitHub 线路）"
        );
        assert_eq!(
            canonical_github_url("https://evil.example/https://github.com/w/x"),
            None
        );
    }

    /// 显式选 GitHub 时必须走「三条线路并发择优」，而不是只查官方端点。
    ///
    /// 正控都在函数体里：`GITHUB_LANES` + `tokio::spawn`（真并发）、`is_not_an_upgrade`
    /// （真过滤）、`rewrite_url_for_lane`（真改写）；只把调用名写进 `check_once`、
    /// 函数体却只查官方，这几条会一起红。
    #[test]
    fn explicit_github_checks_every_lane_concurrently_and_rewrites_the_winner() {
        let src = include_str!("updater.rs");
        let once = body_of(src, "async fn check_once(");
        assert!(
            once.contains("requested == \"github\"") && once.contains("check_github_lanes("),
            "显式选 GitHub 必须把三条线路一起查（只查官方就是这次要修的问题）"
        );
        let lanes = body_of(src, "async fn check_github_lanes(");
        assert!(
            lanes.contains("GITHUB_LANES") && lanes.contains("tokio::spawn("),
            "每条线路都必须并发查（串行会把检查时间叠成 3 倍）"
        );
        assert!(
            lanes.contains("fetch_manifest(") && lanes.contains("github_lane_endpoint("),
            "线路端点必须逐条交给 fetch_manifest"
        );
        assert!(
            lanes.contains("is_not_an_upgrade(") && lanes.contains("Version::parse("),
            "候选必须过滤「不高于当前」的旧清单，并按版本/到达先后裁决"
        );
        assert!(
            lanes.contains("rewrite_url_for_lane("),
            "胜出候选的下载 URL 必须改写到同一条线路（否则清单走反代、包还走官方）"
        );
        assert!(
            lanes.contains("LANE_GRACE") && lanes.contains("timeout("),
            "拿到候选后必须有宽限上限：死代理不能把「检查更新」拖满 12s"
        );
        assert!(
            lanes.contains("UPDATE_LANE_TRY")
                && lanes.contains("UPDATE_LANE_WINNER")
                && lanes.contains("UPDATE_LANE_FAILED"),
            "线路尝试必须留下可检索的成败痕迹"
        );
        // 正控：宽限常量本身要落在「有意义」的区间（写成 12s 等于没缩短，写成 0 等于不等）。
        assert!(LANE_GRACE <= std::time::Duration::from_millis(2_000));
        assert!(LANE_GRACE >= std::time::Duration::from_millis(500));
    }

    /// 下载失败必须自动换线，且换线用的是**同一版本**的各线路候选。
    ///
    /// 取消语义不能被这次改动破坏：整个换线循环仍在 `tokio::select!` 的 cancel 里，
    /// 取消后不许继续换下一条。
    #[test]
    fn download_falls_back_to_another_github_lane_on_failure() {
        let src = include_str!("updater.rs");
        let download = body_of(src, "pub async fn updater_download(");
        assert!(
            download.contains("github_fallbacks") && download.contains("UPDATE_LANE_FALLBACK"),
            "下载失败必须顺着备选线路继续，并留下可检索的换线痕迹"
        );
        assert!(
            download.contains("tokio::select!") && download.contains("cancel.notified()"),
            "整个换线循环必须仍被取消包住（取消后不许继续换线）"
        );
        assert!(
            download.contains("st.downloaded = 0") && download.contains("DownloadEvent::Started"),
            "每条线路重新从 0 计并重发 Started，前端才不会把两条线路的字节叠加"
        );
        // 正控：换线循环必须真的按 attempt 数判断「还有下一条」，只写日志不重试会红。
        assert!(
            download.contains("attempt_count")
                && download.contains("for (index, (lane, mut update))"),
            "必须逐条尝试，而不是只记录一次失败就收工"
        );
    }

    /// 会话清理必须连 fallback 一起清：上一版的备用线路不许跟着下一版下载混用。
    #[test]
    fn clear_drops_stale_lane_fallbacks() {
        let src = include_str!("updater.rs");
        let clear = body_of(src, "fn clear(&self)");
        assert!(
            clear.contains("github_fallbacks") && clear.contains(".clear()"),
            "clear() 必须清空 github_fallbacks（否则上一版的备用线路会留在下一版下载里）"
        );
        // 正控：原有职责（update / bytes）不许被这次改动挤掉。
        assert!(
            clear.contains("self.update") && clear.contains("self.bytes"),
            "clear() 仍必须清 update 与 bytes"
        );
    }

    /// auto 命中 GitHub 包时也要派生线路 fallback；Gitee 永远不产生 GitHub 反代线路。
    #[test]
    fn auto_mode_derives_lane_fallbacks_only_for_github_artifacts() {
        let src = include_str!("updater.rs");
        let once = body_of(src, "async fn check_once(");
        assert!(
            once.contains("github_lane_fallbacks")
                && once.contains("source_of_url(")
                && once.contains("Some(\"github\")"),
            "auto 命中 GitHub 包时必须派生各线路 fallback（且只能由 GitHub 包派生）"
        );
        let helper = body_of(src, "fn github_lane_fallbacks(");
        assert!(
            helper.contains("rewrite_url_for_lane(") && helper.contains("GITHUB_LANES"),
            "fallback 只能通过 rewrite_url_for_lane 从同一份清单派生"
        );
        assert!(
            helper.contains("return Vec::new()"),
            "非 GitHub 包（例如 Gitee）必须返回空表，不许造出反代线路"
        );
    }
}

// ---------------- 跨重启更新意图的形状判据（#34） ----------------
#[cfg(test)]
mod intent_tests {
    use super::{
        artifact_matches_source, encode_update_intent, endpoint_for_source, github_lane_endpoint,
        github_lane_of_url, is_valid_update_source, parse_update_intent, rewrite_url_for_lane,
        source_of_url, UpdateIntent, GITHUB_LANES, UPDATE_ENDPOINT_GITHUB,
    };

    /// 取一个顶层函数的函数体（到下一个顶层 `}` 为止；与 `status_tests::body_of` 同口径）。
    fn body_of<'a>(src: &'a str, needle: &str) -> &'a str {
        let at = src
            .find(needle)
            .unwrap_or_else(|| panic!("找不到 {needle} —— 改名/搬家时判据要同步"));
        let rest = &src[at..];
        let end = rest.find("\n    }\n").map(|i| i + 6).unwrap_or(rest.len());
        &rest[..end]
    }

    fn intent(version: &str, stage: &str) -> UpdateIntent {
        UpdateIntent {
            version: version.to_string(),
            stage: stage.to_string(),
        }
    }

    #[test]
    fn update_intent_roundtrips_and_rejects_malformed_values() {
        let raw = encode_update_intent(&intent("5.26.0", "downloading"));
        assert_eq!(
            parse_update_intent(&raw),
            Some(intent("5.26.0", "downloading"))
        );
        // 反例必须成对：只有"全都拒绝"也能让上面那条正例通过，所以下面还要有正控。
        assert_eq!(
            parse_update_intent("{not json"),
            None,
            "坏 JSON 不许变成一条可用更新"
        );
        assert_eq!(
            parse_update_intent(&encode_update_intent(&intent("banana", "available"))),
            None,
            "版本号不合法 ⇒ 失败关闭"
        );
        assert_eq!(
            parse_update_intent(&encode_update_intent(&intent("5.26.0", "installing"))),
            None,
            "阶段越界 ⇒ 失败关闭（installing 尤其不许被恢复）"
        );
        assert_eq!(
            parse_update_intent(&encode_update_intent(&intent("", "available"))),
            None,
            "空版本号不许落库"
        );
        assert_eq!(
            parse_update_intent(&encode_update_intent(&intent("5.26.0", "available"))),
            Some(intent("5.26.0", "available")),
            "正控：合法 available 必须放行，否则上面的拒绝只是恒返回 None"
        );
    }

    /// 判据必须**接在启动路径上**：只写了个恢复函数、`finish_boot` 不调用，等于没做。
    #[test]
    fn restore_is_wired_into_finish_boot_after_state_is_managed() {
        let lib = include_str!("../lib.rs");
        let manage = lib
            .find("app.manage(state.clone());")
            .expect("finish_boot 不再 manage AppState ⇒ 判据锚点要跟着改");
        let restore = lib
            .find("commands::restore_update_intent(app, state.as_ref())")
            .expect("启动路径没有恢复更新意图 ⇒ 重启后任务行仍会消失");
        assert!(
            manage < restore,
            "恢复必须在 manage 之后：它要读 settings 表，也要拿得到 UpdaterSession"
        );
    }

    /// 恢复的是「意图」不是「进度」：不许把相位灌成 installing（那会造一条不可取消的假任务），
    /// 也不许把上一次的字节数带回来（官方整包在内存里，进程一走就没了）。
    #[test]
    fn restart_restore_never_fakes_a_download_in_progress() {
        let src = include_str!("updater.rs");
        let restore = body_of(src, "pub fn restore_update_intent(");
        assert!(
            restore.contains("st.phase = \"idle\".to_string()"),
            "恢复相位只能是 idle"
        );
        assert!(
            !restore.contains("PHASE_INSTALLING") && !restore.contains("\"installing\""),
            "不许恢复 installing 相位：字节已经不在，取消会被永久拒绝"
        );
        assert!(
            restore.contains("st.resumable = true"),
            "恢复标记必须落在全局状态上"
        );
        assert!(
            restore.contains("st.downloaded = 0"),
            "进度必须归零（重下整包）"
        );
        assert!(
            restore.contains("is_not_an_upgrade("),
            "装完/降级后残留的旧意图必须被判为过期，不能凭空造一行"
        );
        assert!(
            restore.contains("session.set_status("),
            "启动恢复必须复用唯一的广播出口，不许另开一处 emit"
        );
    }

    /// 写与清要覆盖全部相位：漏掉 close/cancel 会让"用户已放弃"的更新在重启后又冒出来；
    /// 漏掉 download 则重启后只剩 available、诊断不出用户是否真的点过下载。
    #[test]
    fn intent_is_written_and_cleared_on_every_relevant_transition() {
        let src = include_str!("updater.rs");
        // 写/清意图现在住在 `check_with_source`，两个命令共用它（状态跃迁不分家）。
        let check = body_of(src, "async fn check_with_source(");
        assert!(
            check.contains("save_update_intent(&app, &v, \"available\")"),
            "查到更新必须写意图"
        );
        assert!(
            check.contains("clear_update_intent(&app)"),
            "清单说已是最新必须清意图"
        );
        let download = body_of(src, "pub async fn updater_download(");
        assert!(
            download.contains("save_update_intent(&app, &update.version, \"downloading\")"),
            "用户发起下载必须写意图"
        );
        assert!(
            download.contains("st.resumable = false"),
            "开始下载必须撤掉「待重新下载」行，否则同一份更新出现两行"
        );
        for name in [
            "pub fn updater_close(",
            "pub fn updater_cancel(",
            "pub async fn updater_install(",
        ] {
            let body = body_of(src, name);
            assert!(
                body.contains("clear_update_intent(&app)"),
                "{name} 必须清意图，否则重启后又冒出一条已放弃/已安装的任务"
            );
        }
    }

    /// 来源只按 host 认。path / query 里出现平台名、域名后缀欺骗、明文都不算 ——
    /// 否则一个构造出来的 URL 就能把「同源」骗过去。
    #[test]
    fn update_source_is_decided_by_host_only() {
        assert_eq!(
            source_of_url("https://gitee.com/fwdq/gosslan-releases/releases/download/v1/a.tar.gz"),
            Some("gitee")
        );
        assert_eq!(
            source_of_url("https://github.com/wenzo001/gosslan/releases/download/v1/a.exe"),
            Some("github")
        );
        assert_eq!(source_of_url("http://gitee.com/a"), None, "明文不算可信源");
        assert_eq!(
            source_of_url("https://evil.example/github.com/a"),
            None,
            "path 里出现平台名不算"
        );
        assert_eq!(
            source_of_url("https://gitee.com.evil.example/a"),
            None,
            "后缀欺骗不算"
        );
        assert_eq!(source_of_url("https://example.com/a"), None);
        // 正控：两个端点必须是不同的常量，否则「切源」是假的。
        assert_ne!(endpoint_for_source("gitee"), endpoint_for_source("github"));
        assert_eq!(endpoint_for_source("auto"), None, "auto 不许覆盖配置顺序");
        for source in ["auto", "gitee", "github"] {
            assert!(is_valid_update_source(source), "{source} 必须是合法来源");
        }
        for source in ["GITEE", "", "git hub", "gitee.com"] {
            assert!(!is_valid_update_source(source), "{source} 不该被接受");
        }
    }

    /// 清单与包必须同源：两份清单各有各的 url，混着发时宁可拒绝下载。
    #[test]
    fn artifact_url_must_match_the_manifest_source() {
        assert!(artifact_matches_source(
            "gitee",
            "https://gitee.com/fwdq/x/releases/download/v1/a.exe"
        ));
        assert!(artifact_matches_source(
            "github",
            "https://github.com/wenzo001/x/releases/download/v1/a.exe"
        ));
        assert!(
            !artifact_matches_source("gitee", "https://github.com/w/x/a.exe"),
            "Gitee 清单指向 GitHub 包必须挡下"
        );
        assert!(
            !artifact_matches_source("github", "https://gitee.com/w/x/a.exe"),
            "GitHub 清单指向 Gitee 包必须挡下"
        );
        assert!(!artifact_matches_source("gitee", "http://gitee.com/a.exe"));
    }

    /// GitHub 线路的真值表：官方直连 + 两个「整 URL 拼在域名后面」的反代。
    #[test]
    fn github_lanes_are_official_plus_two_whole_url_proxies() {
        assert_eq!(GITHUB_LANES.len(), 3, "线路表少一条就等于少一条退路");
        assert_eq!(GITHUB_LANES[0].id, "official");
        assert_eq!(GITHUB_LANES[0].prefix, "", "官方直连必须保持 URL 原样");
        assert_eq!(GITHUB_LANES[1].id, "gh-proxy.com");
        assert_eq!(GITHUB_LANES[1].prefix, "https://gh-proxy.com/");
        assert_eq!(GITHUB_LANES[2].id, "ghfast.top");
        assert_eq!(GITHUB_LANES[2].prefix, "https://ghfast.top/");

        assert_eq!(
            github_lane_endpoint(&GITHUB_LANES[0]),
            UPDATE_ENDPOINT_GITHUB,
            "官方线路的端点必须与配置逐字一致"
        );
        assert_eq!(
            github_lane_endpoint(&GITHUB_LANES[1]),
            "https://gh-proxy.com/https://github.com/wenzo001/gosslan/releases/latest/download/latest.json"
        );
        assert_eq!(
            github_lane_endpoint(&GITHUB_LANES[2]),
            "https://ghfast.top/https://github.com/wenzo001/gosslan/releases/latest/download/latest.json"
        );
        // 正控：拼接必须真的用上线路 prefix（否则三条线路会查到同一个端点）。
        assert_ne!(
            github_lane_endpoint(&GITHUB_LANES[0]),
            github_lane_endpoint(&GITHUB_LANES[1])
        );
    }

    /// 改写只对 `https://github.com/` 开头的包 URL 成立：Gitee / 明文 / 别家主机一律拒绝。
    #[test]
    fn rewrite_url_for_lane_only_rewrites_github_https_artifacts() {
        let artifact = "https://github.com/wenzo001/gosslan/releases/download/v1/Gosslan_1.exe";
        assert_eq!(
            rewrite_url_for_lane(artifact, &GITHUB_LANES[0]).as_deref(),
            Some(artifact),
            "官方线路应当原样返回"
        );
        assert_eq!(
            rewrite_url_for_lane(artifact, &GITHUB_LANES[1]).as_deref(),
            Some("https://gh-proxy.com/https://github.com/wenzo001/gosslan/releases/download/v1/Gosslan_1.exe")
        );
        assert_eq!(
            rewrite_url_for_lane(artifact, &GITHUB_LANES[2]).as_deref(),
            Some("https://ghfast.top/https://github.com/wenzo001/gosslan/releases/download/v1/Gosslan_1.exe")
        );
        for bad in [
            "https://gitee.com/fwdq/x/releases/download/v1/a.exe",
            "http://github.com/wenzo001/x/a.exe",
            "https://evil.example/github.com/a.exe",
            "https://github.com.evil.example/a.exe",
            "github.com/wenzo001/x/a.exe",
        ] {
            for lane in GITHUB_LANES {
                assert_eq!(
                    rewrite_url_for_lane(bad, lane),
                    None,
                    "{bad} 在 {} 下不许改写（拼前缀只会得到一个不存在的 URL）",
                    lane.id
                );
            }
        }
        // 正控：合法 URL 必须真的能改写，否则上面一串 None 可以靠「恒返回 None」全绿。
        assert!(rewrite_url_for_lane(artifact, &GITHUB_LANES[1]).is_some());
    }

    /// 线路只按 host 认；明文、path 里出现域名、后缀欺骗都不算。
    #[test]
    fn github_lane_of_url_is_decided_by_host() {
        assert_eq!(
            github_lane_of_url("https://github.com/w/x/a.exe"),
            Some("official")
        );
        assert_eq!(
            github_lane_of_url("https://www.github.com/w/x/a.exe"),
            Some("official")
        );
        assert_eq!(
            github_lane_of_url("https://gh-proxy.com/https://github.com/w/x/a.exe"),
            Some("gh-proxy.com")
        );
        assert_eq!(
            github_lane_of_url("https://www.gh-proxy.com/https://github.com/w/x/a.exe"),
            Some("gh-proxy.com")
        );
        assert_eq!(
            github_lane_of_url("https://ghfast.top/https://github.com/w/x/a.exe"),
            Some("ghfast.top")
        );
        assert_eq!(
            github_lane_of_url("https://www.ghfast.top/https://github.com/w/x/a.exe"),
            Some("ghfast.top")
        );
        assert_eq!(
            github_lane_of_url("http://gh-proxy.com/https://github.com/w/x/a.exe"),
            None,
            "明文线路不算（包会裸奔）"
        );
        assert_eq!(
            github_lane_of_url("https://evil.example/gh-proxy.com/x"),
            None,
            "path 里出现域名不算"
        );
        assert_eq!(github_lane_of_url("https://gitee.com/w/x/a.exe"), None);
    }

    /// 反代 host 属于 **GitHub 源**：清单是 GitHub 时反代包 URL 必须放行，
    /// 而 Gitee 清单指向反代仍是跨源，必须挡下。
    #[test]
    fn proxy_lanes_count_as_github_for_source_matching() {
        for url in [
            "https://gh-proxy.com/https://github.com/wenzo001/gosslan/releases/download/v1/a.exe",
            "https://www.gh-proxy.com/https://github.com/wenzo001/gosslan/releases/download/v1/a.exe",
            "https://ghfast.top/https://github.com/wenzo001/gosslan/releases/download/v1/a.exe",
            "https://www.ghfast.top/https://github.com/wenzo001/gosslan/releases/download/v1/a.exe",
        ] {
            assert_eq!(
                source_of_url(url),
                Some("github"),
                "反代只是 GitHub 包的传输路径：{url}"
            );
            assert!(
                artifact_matches_source("github", url),
                "GitHub 清单 → 反代包必须放行（同源同包，只换线路）"
            );
            assert!(
                !artifact_matches_source("gitee", url),
                "Gitee 清单 → 反代包必须挡下（跨源）"
            );
        }
        assert_eq!(
            source_of_url("http://gh-proxy.com/https://github.com/w/x"),
            None,
            "明文反代不算可信源"
        );
        assert_eq!(
            source_of_url("https://gh-proxy.com.evil.example/https://github.com/w/x"),
            None,
            "后缀欺骗不算"
        );
        // 正控：官方直连仍判 github（反代识别不许把正常 URL 挤掉）。
        assert_eq!(source_of_url("https://github.com/w/x"), Some("github"));
    }

    /// 两个命令都必须走同一个检查实现；指定源必须真的把**单端点**交给官方插件。
    /// 少了这条，"命令注册了但没接线"也能让其它形状判据全绿。
    #[test]
    fn both_check_commands_share_the_single_source_aware_implementation() {
        let src = include_str!("updater.rs");
        // ⚠️ 先切掉测试模块：本判据自己的字面量与注释里也写着这个函数名，
        // 不切的话它们会被数进去（第一版实测 4 vs 1，与 emit 那条形同）。
        let prod = &src[..src.find("#[cfg(all(test, desktop))]").unwrap_or(src.len())];
        assert_eq!(
            prod.matches("async fn check_with_source(").count(),
            1,
            "检查逻辑只许有一个家"
        );
        for cmd in [
            "pub async fn updater_check(",
            "pub async fn updater_check_source(",
            "pub async fn updater_set_source_pref(",
        ] {
            let body = body_of(src, cmd);
            assert!(body.contains("check_with_source("), "{cmd} 必须走唯一实现");
        }
        let once = body_of(src, "async fn check_once(");
        assert!(
            once.contains("endpoint_for_source(") && once.contains("fetch_manifest("),
            "指定源必须走「只查那一个端点」那条，否则拿到的清单不一定来自那个平台"
        );
        // 锚点跟着实现搬家（2026-11-15）：端点覆盖现在住在 `fetch_manifest` 里
        // （`check_once` 只决定「查哪个端点」）⇒ 「只给一个端点」这条判据搬到它身上。
        let fetch = body_of(src, "async fn fetch_manifest(");
        assert!(
            fetch.contains(".endpoints(vec![url])"),
            "查清单时必须只把那一个端点交给官方插件（清单与安装包同源，#34）"
        );
        assert!(
            once.contains("UPDATE_SOURCE_MISMATCH") && once.contains("artifact_matches_source("),
            "同源校验必须接在检查路径上"
        );
    }

    /// 显式选源必须**严格**：GitHub 失败不许偷偷改查 Gitee（2026-11-27 用户口径）。
    /// 换源只能由用户点界面按钮触发；检查与下载两个阶段都没有跨源回落。
    #[test]
    fn explicit_source_is_strict_and_never_falls_back() {
        let src = include_str!("updater.rs");
        let core = body_of(src, "async fn check_with_source(");
        assert!(
            !core.contains("auto_switched_to_gitee"),
            "显式选源失败不许自动切源（旧行为会让用户以为选的是 GitHub、实际拿到 Gitee）"
        );
        assert!(
            !core.contains("is_safe_to_fallback(&e)"),
            "检查阶段不再有回落分支"
        );
        assert!(
            core.contains("check_once(&app, state, &requested).await"),
            "检查必须只查用户选的那一个源"
        );
        // 降级拦截与同源校验仍是硬失败：它们只能由用户显式换源，不能被任何重试绕过。
        assert!(
            body_of(src, "async fn check_with_source(")
                .contains("check_once(&app, state, &requested).await"),
            "只查用户选的源"
        );
    }
}

#[cfg(test)]
mod progress_gate_tests {
    use super::DownloadProgressGate;

    #[test]
    fn channel_progress_merges_chunks_but_keeps_first_percent_and_final_frames() {
        let mut gate = DownloadProgressGate::default();
        let first = gate.push(10, Some(10_000), 0).unwrap();
        assert!(first.started);
        assert_eq!(first.content_length, Some(10_000));
        assert_eq!(first.chunk_length, 10);
        assert!(gate.push(10, Some(10_000), 1).is_none());
        assert!(gate.push(10, Some(10_000), 2).is_none());
        let timed = gate.push(10, Some(10_000), 250).unwrap();
        assert!(!timed.started);
        assert_eq!(
            timed.chunk_length, 30,
            "窗口内 chunk 必须合并，不能逐片发 Channel"
        );
        assert!(gate.push(10, Some(10_000), 251).is_none());
        let percent = gate.push(91, Some(10_000), 252).unwrap();
        assert_eq!(percent.chunk_length, 101, "跨 1% 必须提前发，不等计时器");
        assert!(gate.push(1, Some(10_000), 253).is_none());
        let tail = gate.finish().unwrap();
        assert_eq!(tail.chunk_length, 1, "末帧不能丢在节流窗口里");
        assert!(gate.finish().is_none(), "同一尾帧不能发两次");
    }

    #[test]
    fn stale_snapshots_never_reduce_total_or_emitted_progress() {
        let mut gate = DownloadProgressGate::default();
        gate.push(20, Some(1000), 0).unwrap();
        assert!(gate.push(1, Some(10), 1).is_none());
        let frame = gate.push(1, Some(10), 250).unwrap();
        assert_eq!(
            frame.content_length,
            Some(1000),
            "旧 total 快照不能覆盖新分母"
        );
        assert_eq!(frame.chunk_length, 2);
        let old_clock = gate.push(1, Some(1000), -100);
        assert!(old_clock.is_none(), "乱序旧时钟不能触发一条落后进度");
    }
}
