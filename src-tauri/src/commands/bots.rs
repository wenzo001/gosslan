// 职责边界：
// - 通知机器人（Webhook bot）的**命令层**：注册 / 列表 / 状态 / 删除 / 取件 / 收件箱。
//   服务端在独立仓库 `wenzo001/gosslan-relay-server`（`server.mjs` + `notify.mjs`），
//   部署与接口契约见该仓库 `README-v7-notify.md`；主仓的完整使用说明见
//   `docs/notify-bot-guide.md`。
//
// ## 三条不可让步的顺序/边界（判据钉着）
//
// 1. **先落本地、再 ACK**：取到的事件必须先写进本地收件箱（事务提交成功）才 ACK；
//    否则「ACK 成功但本地没存」= 消息永久丢失。
// 2. **按 `event_id` 幂等**：重复投递不重复显示（收件箱写入返回 false 时只 ACK 不追加）。
// 3. **密钥不进日志/诊断/列表响应**：`client_token` 只在存储与请求头里出现；
//    列表接口只回公钥面（没有公钥，就回「不可见」的字段一律不出现）。
// ---------------- 通知机器人（Webhook bot） ----------------

// ⚠️ `commands.rs` 已经 import 了 `serde::{Deserialize, Serialize}` / `Arc` / `Duration`
//    （这些模块是被 `include!` 进同一个模块的 ⇒ 同名 import 会撞）⇒ 这里不再重复导入。
// ⚠️ `State` / `db` 也已经在 `commands.rs` 里导入了 ⇒ 这里不再重复。
use crate::db::{BotImage, BotInboxEntry, BotRecord, BotTarget};
// 机器人代发群消息要带「这条是机器人发的」标记（2026-12-03：标记随消息过线，
// 主人与群友看到的一样）。标记的形状与合成都在 protocol 层一处 ⇒ 这里只 import。
use crate::protocol::{bot_marker, BotMark};

/// 取件/注册用的 HTTP 超时（秒）。短一点：拉件是后台行为，卡住就下一轮。
/// 服务端长轮询最多挂 15s ⇒ HTTP 超时要留足余量（否则每次空轮都超时报错）。
const BOT_HTTP_TIMEOUT_SECS: u64 = 25;
/// 机器人名字上限（显示用）。
const BOT_NAME_MAX: usize = 60;

// ---------------- 纯逻辑（可单测） ----------------

/// 服务地址规范化：http / https 都接受（内网可按 IP 直连 59994）。
///
/// 服务端 59994 默认就是明文 HTTP，且通知服务的取舍是「可信网络 / 内网直连」，
/// 因此 http 与 https 都接受；公网部署应由 nginx 反代终结 TLS（见使用说明）。
pub fn normalize_bot_server(input: &str) -> Result<String, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_SERVER_INVALID,
            "请填写通知服务地址，例如 http://你的服务器:59994",
        ));
    }
    // 审计：用**标准 URL parser**（此前是字符串 split，userinfo / 非法端口 /
    // query / fragment 都能混过去，甚至 `https://user:pass@evil.com` 被当成合法）。
    let parsed = url::Url::parse(raw).map_err(|_| {
        crate::error_codes::coded(
            crate::error_codes::BOT_SERVER_INVALID,
            "通知服务地址不是合法 URL（要带 http:// 或 https://）",
        )
    })?;
    // 只接受 http/https：服务端 59994 默认明文 HTTP，允许内网按 IP 直连；
    // 公网部署要用 HTTPS 反代（见 `docs/notify-bot-guide.md`）。其它 scheme 一律拒绝。
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_SERVER_INVALID,
            "通知服务地址必须带 http:// 或 https://",
        ));
    }
    // 只接受「scheme://host[:port]」这一种形状 ⇒ 不接受 userinfo / query / fragment /
    // 路径里带东西（服务端地址是根，endpoint 由客户端按 bot_id 拼）。
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || parsed.path() != "/"
    {
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_SERVER_INVALID,
            "通知服务地址只能写 scheme://主机[:端口]（不要带路径 / 参数 / 账号密码）",
        ));
    }
    if parsed.host_str().map(|h| h.is_empty()).unwrap_or(true) {
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_SERVER_INVALID,
            "通知服务地址缺少主机名",
        ));
    }
    // Url::parse 会拒绝非法端口（>65535），这里拿 origin 作为归一化结果（去掉尾斜杠）。
    Ok(parsed.origin().ascii_serialization())
}

/// 外部发送者用的 endpoint（给用户复制的那条）。
/// 外部发送者用的 endpoint（认证 token 就在 URL 路径里，一条 curl 可发）。
pub fn bot_hook_endpoint(server_url: &str, send_token: &str) -> String {
    format!("{}/publish/{send_token}", server_url.trim_end_matches('/'))
}

/// 把失败原因写进 bot.last_error（详情页可见）。供 spawn_blocking 内调用，
/// 与后台取件失败那处同口径：原因截断 200 字，机器人已不存在则静默跳过。
fn write_bot_last_error(
    conn: &rusqlite::Connection,
    bot_id: &str,
    reason: &str,
) -> Result<(), String> {
    let mut rec = match db::load_bot(conn, bot_id) {
        Ok(Some(r)) => r,
        _ => return Ok(()),
    };
    rec.last_error = Some(reason.chars().take(200).collect());
    db::save_bot(conn, &rec).map_err(|e| format!("记录机器人错误失败：{e}"))
}

/// 机器人状态：只允许这三个。
pub fn normalize_bot_status(raw: &str) -> Result<&'static str, String> {
    match raw.trim() {
        "active" => Ok("active"),
        "paused" => Ok("paused"),
        "revoked" => Ok("revoked"),
        _ => Err(crate::error_codes::coded(
            crate::error_codes::BOT_BAD_STATUS,
            "机器人状态只支持 active / paused / revoked",
        )),
    }
}

// ---------------- 视图（**不含任何密钥**） ----------------

/// 机器人列表项（前端拿到的形状）。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BotView {
    pub bot_id: String,
    pub name: String,
    pub server_url: String,
    pub scope: String,
    pub do_not_disturb: bool,
    /// 外部发通知的完整 URL（资料页展示/复制用）。
    pub publish_url: String,
    /// 用户可编辑的头像（SVG data URL；空 = 种子默认脸）。
    pub avatar: String,
    pub target: BotTarget,
    pub status: String,
    pub created_at: i64,
    pub last_event_at: Option<i64>,
    pub last_error: Option<String>,
    pub pending: u32,
    pub failed: u32,
}

impl From<&BotRecord> for BotView {
    fn from(r: &BotRecord) -> Self {
        BotView {
            bot_id: r.bot_id.clone(),
            name: r.name.clone(),
            server_url: r.server_url.clone(),
            scope: if r.scope.is_empty() {
                if r.target.kind == "group" {
                    "group".into()
                } else {
                    "personal".into()
                }
            } else {
                r.scope.clone()
            },
            do_not_disturb: r.do_not_disturb,
            publish_url: r.publish_url.clone(),
            avatar: r.avatar.clone(),
            target: r.target.clone(),
            status: r.status.clone(),
            created_at: r.created_at,
            last_event_at: r.last_event_at,
            last_error: r.last_error.clone(),
            pending: r.pending,
            failed: r.failed,
        }
    }
}

/// 创建机器人后的返回值：**`send_token` 只在这里出现一次**（之后列表里不再回显）。
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct BotCreatedView {
    pub bot: BotView,
    /// 外部发送者用的发送 token（一次性）。
    pub send_token: String,
    /// 外部发送者用的 endpoint（可复制）。
    pub endpoint: String,
}

const BOT_LIST_CACHE_MS: i64 = 1_000;

#[derive(Default)]
struct BotListCacheState {
    generation: u64,
    value: Option<(i64, Vec<BotView>)>,
}

impl BotListCacheState {
    fn cached(&self, now: i64) -> Option<Vec<BotView>> {
        self.value.as_ref().and_then(|(at, views)| {
            (now.saturating_sub(*at) < BOT_LIST_CACHE_MS).then(|| views.clone())
        })
    }

    fn store_if_current(&mut self, generation: u64, now: i64, views: Vec<BotView>) {
        if self.generation == generation {
            self.value = Some((now, views));
        }
    }

    fn invalidate(&mut self) {
        self.generation = self.generation.saturating_add(1);
        self.value = None;
    }
}

struct BotListCache {
    gate: tokio::sync::Mutex<()>,
    state: std::sync::Mutex<BotListCacheState>,
}

static BOT_LIST_CACHE: std::sync::OnceLock<BotListCache> = std::sync::OnceLock::new();

fn bot_list_cache() -> &'static BotListCache {
    BOT_LIST_CACHE.get_or_init(|| BotListCache {
        gate: tokio::sync::Mutex::new(()),
        state: std::sync::Mutex::new(BotListCacheState::default()),
    })
}

fn invalidate_bot_list_cache() {
    bot_list_cache()
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .invalidate();
}

fn publish_bot_change(app: &tauri::AppHandle, bot_id: &str) {
    invalidate_bot_list_cache();
    let _ = app.emit("bot-changed", serde_json::json!({ "bot_id": bot_id }));
}

// ---------------- HTTP（与服务端对话） ----------------

/// 通知服务请求错误的安全文本：`reqwest::Error` 的 Display 会带完整 URL，
/// 而 bot 的 URL 路径里含 `client_token`；写日志/落 `last_error`/回前端前必须去掉 URL。
fn bot_http_error_text(e: reqwest::Error) -> String {
    e.without_url().to_string()
}

fn bot_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(BOT_HTTP_TIMEOUT_SECS))
        // URL 路径里带 client_token，禁止跟随重定向，避免凭据被转发到其他来源。
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| {
            crate::error_codes::coded(
                crate::error_codes::BOT_HTTP_FAILED,
                format!("HTTP 客户端初始化失败：{e}"),
            )
        })
}

/// 极简协议：服务端只生成两把 token + publish_url（认证在 URL，不用 header）。
#[derive(Deserialize)]
struct ServerBotCreated {
    #[serde(default)]
    bot_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    target: BotTarget,
    send_token: String,
    client_token: String,
    #[serde(default)]
    publish_url: String,
}

#[derive(Deserialize, Clone)]
#[allow(dead_code)] // 服务端信封里的字段（schema / created_at）本仓只读其中一部分。
struct ServerEnvelope {
    #[serde(default)]
    schema: String,
    /// 字段名是 `id`，旧版是 `event_id` —— 两个都收（本地统一用 event_id）。
    #[serde(alias = "id")]
    event_id: String,
    #[serde(default)]
    text: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    format: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    images: Vec<BotImage>,
    #[serde(default)]
    created_at: String,
    /// 群机器人管理指令（服务端只透传，白名单在客户端）。
    #[serde(default)]
    action: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct ServerPullResponse {
    #[serde(default)]
    events: Vec<ServerEnvelope>,
}

/// 从服务端错误响应里取一句可读的原因（不把内部细节/路径泄给用户）。
fn server_error_text(body: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(m) = v.get("message").and_then(|x| x.as_str()) {
            return m.to_string();
        }
        if let Some(e) = v.get("error").and_then(|x| x.as_str()) {
            return e.to_string();
        }
    }
    if body.trim().is_empty() {
        "服务端未说明原因".to_string()
    } else {
        body.chars().take(200).collect()
    }
}

// ---------------- 命令 ----------------

/// 注册一个机器人（客户端去服务端注册 ⇒ 拿一次性密钥 ⇒ 落本地）。
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)] // 新增 scope / dnd 两个可选参数，参数面本来就是命令入口契约
pub async fn bot_create(
    state: State<'_, Arc<AppState>>,
    name: String,
    scope: String,
    target_group_id: Option<String>,
    target_group_name: Option<String>,
    server_url: String,
    do_not_disturb: Option<bool>,
) -> Result<BotCreatedView, String> {
    let server = normalize_bot_server(&server_url)?;
    let bot_name: String = name.trim().chars().take(BOT_NAME_MAX).collect();
    if bot_name.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_NAME_REQUIRED,
            "请给机器人起个名字",
        ));
    }
    // 审计：未知 scope **拒绝**，不能静默当成个人机器人
    // （否则前端传错值会建出一个用户没预期的机器人）。
    let scope_norm = match scope.trim() {
        "group" => "group",
        "personal" | "inbox" => "personal", // inbox = v5 旧名，兼容
        _ => {
            return Err(crate::error_codes::coded(
                crate::error_codes::BOT_TARGET_INVALID,
                "机器人作用域只能是 personal（个人会话）或 group（群）",
            ))
        }
    };
    let target = match scope_norm {
        "personal" => BotTarget {
            kind: "inbox".into(),
            group_id: None,
            group_name: None,
        },
        "group" => {
            let gid = target_group_id.clone().unwrap_or_default();
            if gid.trim().is_empty() {
                return Err(crate::error_codes::coded(
                    crate::error_codes::BOT_TARGET_INVALID,
                    "请选择要投递到的群",
                ));
            }
            BotTarget {
                kind: "group".into(),
                group_id: Some(gid.trim().to_string()),
                group_name: target_group_name.clone(),
            }
        }
        _ => {
            return Err(crate::error_codes::coded(
                crate::error_codes::BOT_TARGET_INVALID,
                "投递目标只支持 personal（个人会话）或 group（群）",
            ))
        }
    };

    // 群机器人只有群主/管理员能创建（前端隐藏不算权限，命令 fail-closed）。
    if scope_norm == "group" {
        let s = state.inner().clone();
        let gid = target.group_id.clone().unwrap_or_default();
        let me = s.device_id.clone();
        let allowed = tokio::task::spawn_blocking(move || -> Result<bool, String> {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            let g = db::get_group(&dbc, &gid).ok_or("群不存在")?;
            Ok(g.creator == me || g.admins.contains(&me))
        })
        .await
        .map_err(|e| format!("权限检查中断：{e}"))??;
        if !allowed {
            return Err(crate::error_codes::coded(
                crate::error_codes::BOT_TARGET_INVALID,
                "只有群主或管理员可以在群里添加机器人",
            ));
        }
    }

    let client = bot_client()?;
    // `POST /v1/bots`，body 只带 name/scope/group_id —— 不需要引导令牌/请求头。
    let body = serde_json::to_string(&serde_json::json!({
        "name": bot_name,
        "scope": scope_norm,
        "group_id": target.group_id.clone().unwrap_or_default(),
    }))
    .map_err(|e| format!("请求体序列化失败：{e}"))?;
    let resp = client
        .post(format!("{server}/v1/bots"))
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await
        .map_err(|e| {
            crate::error_codes::coded(
                crate::error_codes::BOT_CREATE_FAILED,
                format!("连不上通知服务：{e}"),
            )
        })?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_CREATE_FAILED,
            format!("注册失败（{status}）：{}", server_error_text(&text)),
        ));
    }
    let created: ServerBotCreated = serde_json::from_str(&text).map_err(|e| {
        crate::error_codes::coded(
            crate::error_codes::BOT_CREATE_FAILED,
            format!("服务端返回的机器人信息无法解析：{e}"),
        )
    })?;

    let now = db::now_ms();
    // 服务端只给两把 token；bot_id 本地从 send_token 派生（稳定且唯一）。
    let bot_id = if created.bot_id.is_empty() {
        format!(
            "bot_{}",
            created.send_token.chars().take(16).collect::<String>()
        )
    } else {
        created.bot_id.clone()
    };
    let record = BotRecord {
        bot_id: bot_id.clone(),
        name: if created.name.trim().is_empty() {
            bot_name
        } else {
            created.name
        },
        scope: scope_norm.to_string(),
        do_not_disturb: do_not_disturb.unwrap_or(false),
        avatar: String::new(), // 默认种子脸；用户可在详情页改
        publish_url: if created.publish_url.is_empty() {
            bot_hook_endpoint(&server, &created.send_token)
        } else {
            format!("{}{}", server, created.publish_url)
        },
        server_url: server.clone(),
        client_token: created.client_token.clone(),
        target: if created.target.kind.is_empty() {
            target
        } else {
            created.target
        },
        status: "active".into(),
        created_at: now,
        last_event_at: None,
        last_error: None,
        pending: 0,
        failed: 0,
    };
    let view = BotView::from(&record);
    // 落库：写库失败 ⇒ 服务端那个机器人也一并撤销（别留一个孤儿机器人）。
    let s = state.inner().clone();
    let app = s.app.clone();
    let conv_id_for_new = if scope_norm == "personal" {
        Some(format!("bot:{}", bot_id))
    } else {
        None
    };
    let bot_name_for_conv = record.name.clone();
    let persist = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::save_bot(&dbc, &record).map_err(|e| format!("保存机器人失败：{e}"))?;
        // 个人机器人当场进会话列表（像联系人一样），哪怕还没收到第一条通知。
        if let Some(cid) = conv_id_for_new {
            db::ensure_conversation(
                &dbc,
                &cid,
                "single",
                &format!("{} · 机器人", bot_name_for_conv),
                None,
            )
            .map_err(|e| format!("创建机器人会话失败：{e}"))?;
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("保存任务中断：{e}"))?;
    if let Err(e) = persist {
        // 尽力撤销：服务端留着这个机器人而本机没有记录 ⇒ 用户再也找不回来。
        let _ = client
            .delete(format!("{server}/v1/bots/{}", created.client_token))
            .send()
            .await;
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_CREATE_FAILED,
            e,
        ));
    }

    publish_bot_change(&app, &bot_id);
    // ⚠️ 发送密钥**只在这里返回一次**：之后列表接口不再回显（前端要用户当场复制）。
    Ok(BotCreatedView {
        bot: view,
        send_token: created.send_token.clone(),
        endpoint: if created.publish_url.is_empty() {
            bot_hook_endpoint(&server, &created.send_token)
        } else {
            format!("{}{}", server, created.publish_url)
        },
    })
}

/// 机器人列表（**不含任何密钥**）。
#[tauri::command(async)]
pub async fn bot_list(state: State<'_, Arc<AppState>>) -> Result<Vec<BotView>, String> {
    let cache = bot_list_cache();
    let _gate = cache.gate.lock().await;
    let now = crate::logging::now_ms();
    let (cached, generation) = {
        let state = cache.state.lock().unwrap_or_else(|e| e.into_inner());
        (state.cached(now), state.generation)
    };
    if let Some(views) = cached {
        return Ok(views);
    }
    let s = state.inner().clone();
    let records = tokio::task::spawn_blocking(move || -> Result<Vec<BotRecord>, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::list_bots(&dbc).map_err(|e| format!("读取机器人列表失败：{e}"))
    })
    .await
    .map_err(|e| format!("读取任务中断：{e}"))??;
    let views: Vec<BotView> = records.iter().map(BotView::from).collect();
    cache
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .store_if_current(generation, crate::logging::now_ms(), views.clone());
    Ok(views)
}

/// 免打扰（只影响系统通知/任务栏闪烁，不影响进会话与未读角标）。
#[tauri::command(async)]
pub async fn bot_set_dnd(
    state: State<'_, Arc<AppState>>,
    bot_id: String,
    enabled: bool,
) -> Result<BotView, String> {
    let s = state.inner().clone();
    let app = s.app.clone();
    // 字段级更新：一次 spawn_blocking 内持锁读改写，不与轮询统计互相覆盖。
    let bid = bot_id.clone();
    let record = tokio::task::spawn_blocking(move || -> Result<Option<BotRecord>, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::set_bot_dnd(&dbc, &bid, enabled).map_err(|e| format!("保存机器人失败：{e}"))
    })
    .await
    .map_err(|e| format!("保存任务中断：{e}"))??;
    let Some(record) = record else {
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_NOT_FOUND,
            "机器人不存在",
        ));
    };
    publish_bot_change(&app, &bot_id);
    Ok(BotView::from(&record))
}

/// 暂停 / 恢复 / 撤销。
///
/// 撤销**不可逆**（要重新创建）⇒ 撤销时同时清掉本机的取件凭证。
#[tauri::command(async)]
pub async fn bot_set_status(
    state: State<'_, Arc<AppState>>,
    bot_id: String,
    status: String,
) -> Result<BotView, String> {
    let next = normalize_bot_status(&status)?;
    let s = state.inner().clone();
    let app = s.app.clone();
    // 读机器人：进阻塞池（等 DB 锁不该占住 tokio worker —— R-18 棘轮）。
    let record = {
        let sd = s.clone();
        let bid = bot_id.clone();
        tokio::task::spawn_blocking(move || -> Result<Option<BotRecord>, String> {
            let dbc = sd.db.lock().unwrap_or_else(|e| e.into_inner());
            db::load_bot(&dbc, &bid).map_err(|e| format!("读取机器人失败：{e}"))
        })
        .await
        .map_err(|e| format!("读取任务中断：{e}"))??
    };
    let Some(mut record) = record else {
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_NOT_FOUND,
            "机器人不存在",
        ));
    };
    // 极简协议：服务端只有 DELETE（撤销）= hook 立即失效；
    // pause/resume 只是本机开关（轮询时不拉 paused 的机器人），不再问服务端。
    if next == "revoked" {
        // 撤销 = 远端撤回 hook，和 bot_delete 一样会影响群里其他人 ⇒ 群机器人必须群主/管理员
        // 才能撤销（2026-11-20 审计：过去只有 bot_delete 有这道校验，set_status 可绕过）。
        // 群已解散/已退群 ⇒ 机器人无归属，允许清理本地记录（与 bot_delete 同口径）。
        if record.target.kind == "group" {
            if let Some(gid) = record.target.group_id.clone() {
                let sd = s.clone();
                let me = sd.device_id.clone();
                let allowed = tokio::task::spawn_blocking(move || -> Result<bool, String> {
                    let dbc = sd.db.lock().unwrap_or_else(|e| e.into_inner());
                    Ok(match db::get_group(&dbc, &gid) {
                        Some(g) => g.is_manager(&me),
                        None => true,
                    })
                })
                .await
                .map_err(|e| format!("权限检查中断：{e}"))??;
                if !allowed {
                    return Err(crate::error_codes::coded(
                        crate::error_codes::BOT_TARGET_INVALID,
                        "只有群主或管理员可以撤销群机器人",
                    ));
                }
            }
        }
        let client = bot_client()?;
        let resp = client
            .delete(format!(
                "{}/v1/bots/{}",
                record.server_url, record.client_token
            ))
            .send()
            .await
            .map_err(|e| {
                crate::error_codes::coded(
                    crate::error_codes::BOT_STATUS_FAILED,
                    format!(
                        "连不上通知服务，撤销失败（本地已保留，可重试）：{}",
                        bot_http_error_text(e)
                    ),
                )
            })?;
        if !resp.status().is_success() {
            return Err(crate::error_codes::coded(
                crate::error_codes::BOT_STATUS_FAILED,
                format!(
                    "服务端拒绝撤销（HTTP {}），本地已保留，可重试",
                    resp.status()
                ),
            ));
        }
    }
    record.status = next.to_string();
    // 撤销：清 token 前先记墓碑 ⇒ 后台能清掉服务端残留的孤儿消息（本机再也不会拉这个 token）。
    let tombstone = if next == "revoked" && !record.client_token.is_empty() {
        Some((record.client_token.clone(), record.server_url.clone()))
    } else {
        None
    };
    if next == "revoked" {
        // 撤销后不再保留取件凭证（它已经没有用途，留着只是风险）。
        record.client_token.clear();
    }
    let view = BotView::from(&record);
    let rec = record.clone();
    let conv_to_drop = if next == "revoked" && rec.target.kind != "group" {
        Some(format!("bot:{}", rec.bot_id))
    } else {
        None
    };
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::save_bot(&dbc, &rec).map_err(|e| format!("保存机器人状态失败：{e}"))?;
        if let Some((token, url)) = tombstone {
            db::add_bot_tombstone(&dbc, &token, &url)
                .map_err(|e| format!("记录撤销墓碑失败：{e}"))?;
        }
        if let Some(cid) = conv_to_drop {
            // 撤销状态与墓碑都已落库；个人会话行只是残留清理，删不掉不回滚撤销结果。
            if let Err(e) = db::delete_conversation(&dbc, &cid) {
                s.logger.warn(
                    "bot",
                    format!(
                        "code=BOT_CONV_DELETE_FAILED bot={} conv={cid} err={e}",
                        rec.bot_id
                    ),
                );
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("保存任务中断：{e}"))??;
    publish_bot_change(&app, &bot_id);
    Ok(view)
}

/// 取回机器人的发送链接（兼容旧记录：早期 BotRecord 没存 publish_url）。
///
/// 服务端按 client_token 能查回 send_token ⇒ 旧机器人不用撤销重建也能在详情页拿到链接。
#[tauri::command(async)]
pub async fn bot_get_publish_url(
    state: State<'_, Arc<AppState>>,
    bot_id: String,
) -> Result<String, String> {
    let s = state.inner().clone();
    let bid = bot_id.clone();
    let (server, client_token) =
        tokio::task::spawn_blocking(move || -> Result<(String, String), String> {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            let rec = db::load_bot(&dbc, &bid)
                .map_err(|e| format!("读取机器人失败：{e}"))?
                .ok_or_else(|| {
                    crate::error_codes::coded(crate::error_codes::BOT_NOT_FOUND, "机器人不存在")
                })?;
            Ok((rec.server_url, rec.client_token))
        })
        .await
        .map_err(|e| format!("读取任务中断：{e}"))??;
    if client_token.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_NO_CREDENTIAL,
            "这个机器人已被撤销",
        ));
    }
    let client = bot_client()?;
    let url = format!("{}/v1/bot/{}", server.trim_end_matches('/'), client_token);
    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| {
            format!(
                "连不上通知服务：{}",
                bot_http_error_text(e)
            )
        })?;
    if !resp.status().is_success() {
        return Err(format!(
            "通知服务没找到这个机器人（HTTP {}）",
            resp.status()
        ));
    }
    let body: serde_json::Value = serde_json::from_str(&resp.text().await.unwrap_or_default())
        .map_err(|e| format!("解析通知服务响应失败：{e}"))?;
    let path = body
        .get("publish_url")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if path.is_empty() {
        return Err("通知服务没返回发送链接".into());
    }
    Ok(format!("{}{}", server.trim_end_matches('/'), path))
}

/// 群机器人在前端执行白名单 action（建任务）失败时回报原因，写进 last_error 让详情页可见。
/// db 读写放 spawn_blocking（不占 tokio worker，符合 R-18 棘轮）。
#[tauri::command(async)]
pub async fn bot_report_action_error(
    state: State<'_, Arc<AppState>>,
    bot_id: String,
    reason: String,
) -> Result<(), String> {
    let s = state.inner().clone();
    let app = s.app.clone();
    let bid = bot_id.clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        write_bot_last_error(&dbc, &bid, &reason)
    })
    .await
    .map_err(|e| format!("记录任务中断：{e}"))??;
    publish_bot_change(&app, &bot_id);
    Ok(())
}

/// 用户编辑机器人名字 / 头像（2026-11-17）。
///
/// 字段级更新：一次 `spawn_blocking` 内持锁读-改-写，不与轮询统计互相覆盖；
/// 个人机器人同时更新会话表的名字/头像 ⇒ 会话列表立即跟着变（群机器人没有个人会话）。
#[tauri::command(async)]
pub async fn bot_set_profile(
    state: State<'_, Arc<AppState>>,
    bot_id: String,
    name: String,
    avatar: Option<String>,
    server_url: Option<String>,
) -> Result<BotView, String> {
    let s = state.inner().clone();
    let app = s.app.clone();
    let clean_name: String = name.trim().chars().take(BOT_NAME_MAX).collect();
    if clean_name.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_TARGET_INVALID,
            "机器人名字不能为空",
        ));
    }
    let bid = bot_id.clone();
    let view = tokio::task::spawn_blocking(move || -> Result<BotView, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let mut rec = db::load_bot(&dbc, &bid)
            .map_err(|e| format!("读取机器人失败：{e}"))?
            .ok_or_else(|| {
                crate::error_codes::coded(crate::error_codes::BOT_NOT_FOUND, "机器人不存在")
            })?;
        rec.name = clean_name;
        if let Some(a) = avatar {
            rec.avatar = a.chars().take(8192).collect();
        }
        // 地址也可改（用户 2026-11-17）：同样走标准 URL 校验，拒 userinfo/query/fragment。
        // ⚠️ 换服务地址不等于迁移 token —— 新服务上得先建同名机器人，否则取件会 401；
        //    bot_id 创建后**永不改变**（它是会话 id 的一部分，改了会丢历史）。
        if let Some(u) = server_url {
            if !u.trim().is_empty() {
                let normalized = normalize_bot_server(&u)?;
                // 链接联动（用户 2026-11-17）：换了服务地址，发送链接的 origin 也要跟着换，
                // 否则详情页还显示旧域名、复制出去的地址连不上新服务。
                if let Some(pos) = rec.publish_url.find("/publish/") {
                    let path = rec.publish_url[pos..].to_string();
                    rec.publish_url = format!("{}{}", normalized.trim_end_matches('/'), path);
                }
                rec.server_url = normalized;
            }
        }
        db::save_bot(&dbc, &rec).map_err(|e| format!("保存机器人资料失败：{e}"))?;
        if rec.target.kind != "group" {
            db::update_conversation_profile(
                &dbc,
                &format!("bot:{bid}"),
                &rec.name,
                if rec.avatar.is_empty() {
                    None
                } else {
                    Some(&rec.avatar)
                },
            )
            .map_err(|e| format!("更新机器人会话资料失败：{e}"))?;
        }
        Ok(BotView::from(&rec))
    })
    .await
    .map_err(|e| format!("保存任务中断：{e}"))??;
    publish_bot_change(&app, &view.bot_id);
    Ok(view)
}

/// 删除机器人（**先远端撤销、成功后才清本地**）。
///
/// 审计：此前「本地先删、远端撤销尽力而为并吞掉失败」⇒
/// 远端 token 可能仍有效（谁拿着旧 hook 还能发），而本地已经没有记录了，
/// 用户既看不到也重试不了。现在顺序反过来：远端失败 ⇒ 报错 + 本地保留 ⇒ 可重试。
#[tauri::command(async)]
pub async fn bot_delete(state: State<'_, Arc<AppState>>, bot_id: String) -> Result<(), String> {
    let s = state.inner().clone();
    let record = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::load_bot(&dbc, &bot_id).map_err(|e| format!("读取机器人失败：{e}"))?
    };
    let Some(rec) = record else {
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_NOT_FOUND,
            "机器人不存在",
        ));
    };

    // 群机器人：只有群主/管理员能删（用户 2026-11-18；前端隐藏不算权限，命令 fail-closed）。
    if rec.target.kind == "group" {
        if let Some(gid) = rec.target.group_id.clone() {
            let sd = s.clone();
            let me = sd.device_id.clone();
            let allowed = tokio::task::spawn_blocking(move || -> Result<bool, String> {
                let dbc = sd.db.lock().unwrap_or_else(|e| e.into_inner());
                // 群已不存在（解散/被移出）：机器人已无归属，允许清理本地记录；
                // 群还在时才要求群主/管理员。
                Ok(match db::get_group(&dbc, &gid) {
                    Some(g) => g.is_manager(&me),
                    None => true,
                })
            })
            .await
            .map_err(|e| format!("权限检查中断：{e}"))??;
            if !allowed {
                return Err(crate::error_codes::coded(
                    crate::error_codes::BOT_TARGET_INVALID,
                    "只有群主或管理员可以删除群机器人",
                ));
            }
        }
    }

    // ① 先撤销远端（真正的「hook 失效」裁决方）。失败 ⇒ 报错，本地**不删**，可重试。
    if !rec.client_token.is_empty() {
        let client = bot_client()?;
        let resp = client
            .delete(format!("{}/v1/bots/{}", rec.server_url, rec.client_token))
            .send()
            .await
            .map_err(|e| {
                crate::error_codes::coded(
                    crate::error_codes::BOT_STATUS_FAILED,
                    format!(
                        "连不上通知服务，未能撤销 hook（本地记录已保留，可重试）：{}",
                        bot_http_error_text(e)
                    ),
                )
            })?;
        // 404/401 = 服务端已经没有这个机器人（被删过 / 服务端重建丢了状态 / token 失效）。
        // 删除是幂等的：「远端不存在」已经达成撤销目标，必须继续清本地，
        // 否则这条记录永远删不掉（线上 7.1.2 用户 2026-11-18 报的正是这个）。
        let st = resp.status();
        let already_gone =
            st == reqwest::StatusCode::NOT_FOUND || st == reqwest::StatusCode::UNAUTHORIZED;
        if !st.is_success() && !already_gone {
            return Err(crate::error_codes::coded(
                crate::error_codes::BOT_STATUS_FAILED,
                format!("通知服务拒绝了撤销（HTTP {st}），本地记录已保留，可重试"),
            ));
        }
    }

    // ② 远端确认撤销后才清本地：记录 + 收件箱 + 个人会话（与 set_status(revoked) 同口径）。
    let is_personal = rec.target.kind != "group";
    let sd = s.clone();
    let bid = bot_id.clone();
    // 墓碑：万一删除前已有消息入队（或服务端清队列有延迟），记下 token 让后台清孤儿。
    let tomb_token = rec.client_token.clone();
    let tomb_url = rec.server_url.clone();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let dbc = sd.db.lock().unwrap_or_else(|e| e.into_inner());
        db::delete_bot(&dbc, &bid).map_err(|e| format!("删除机器人失败：{e}"))?;
        db::clear_inbox(&dbc, &bid).map_err(|e| format!("清空收件箱失败：{e}"))?;
        db::add_bot_tombstone(&dbc, &tomb_token, &tomb_url)
            .map_err(|e| format!("记录删除墓碑失败：{e}"))?;
        if is_personal {
            // 机器人记录、收件箱与墓碑都已落库；个人会话行只是残留清理，
            // 删不掉不回滚删除操作，但必须留痕以便排查"会话列表还挂着一个已删机器人"。
            let conv = format!("bot:{bid}");
            if let Err(e) = db::delete_conversation(&dbc, &conv) {
                sd.logger.warn(
                    "bot",
                    format!("code=BOT_CONV_DELETE_FAILED bot={bid} conv={conv} err={e}"),
                );
            }
        }
        Ok(())
    })
    .await
    .map_err(|e| format!("删除任务中断：{e}"))??;
    publish_bot_change(&s.app, &bot_id);
    Ok(())
}

/// 拉一次件并投递（**先落本地、再 ACK**）。
///
/// 返回本次取到/投递/失败的数量。前端与后台 worker 都调它。
#[tauri::command(async)]
pub async fn bot_pull_once(
    state: State<'_, Arc<AppState>>,
    bot_id: String,
) -> Result<BotPullOutcome, String> {
    let s = state.inner().clone();
    pull_bot_once(&s, &bot_id, 0).await // 手动「立即取件」不等待
}

/// 拉一次件并投递（**先落本地、再 ACK**）—— 命令与后台轮询 worker 共用的内核。
///
/// 为什么要拆成内部函数：后台 worker 不走 Tauri 命令通道，拿不到 `State`；
/// 两边共用同一份内核 ⇒ 「手动立即取件」与「自动轮询」的语义**必然一致**
/// （顺序反了 = 消息永久丢失，这是这一族最贵的错）。
async fn pull_bot_once(
    s: &Arc<AppState>,
    bot_id: &str,
    wait_secs: u64,
) -> Result<BotPullOutcome, String> {
    let s = s.clone();
    let bot_id = bot_id.to_string();
    // 读机器人：进阻塞池（R-18）。
    let record = {
        let sd = s.clone();
        let bid = bot_id.clone();
        tokio::task::spawn_blocking(move || -> Result<Option<BotRecord>, String> {
            let dbc = sd.db.lock().unwrap_or_else(|e| e.into_inner());
            db::load_bot(&dbc, &bid).map_err(|e| format!("读取机器人失败：{e}"))
        })
        .await
        .map_err(|e| format!("读取任务中断：{e}"))??
    };
    let Some(record) = record else {
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_NOT_FOUND,
            "机器人不存在",
        ));
    };
    if record.status != "active" {
        return Ok(BotPullOutcome::default());
    }
    if record.client_token.is_empty() {
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_NO_CREDENTIAL,
            "这个机器人已被撤销，没有取件凭证",
        ));
    }
    let client = bot_client()?;
    // GET /pull/<client_token>?wait=N，认证在 URL，不要 header/body。
    // 后台轮询传 15（长轮询：新消息一到立刻返回）；手动取件传 0（立即返回）。
    let pull_url = if wait_secs > 0 {
        format!(
            "{}/pull/{}?wait={}",
            record.server_url, record.client_token, wait_secs
        )
    } else {
        format!("{}/pull/{}", record.server_url, record.client_token)
    };
    let resp = client.get(&pull_url).send().await.map_err(|e| {
        crate::error_codes::coded(
            crate::error_codes::BOT_PULL_FAILED,
            format!("取件失败：{}", bot_http_error_text(e)),
        )
    })?;
    let st = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !st.is_success() {
        return Err(crate::error_codes::coded(
            crate::error_codes::BOT_PULL_FAILED,
            format!("取件被拒（{st}）：{}", server_error_text(&text)),
        ));
    }
    let pulled: ServerPullResponse = serde_json::from_str(&text).map_err(|e| {
        crate::error_codes::coded(
            crate::error_codes::BOT_PULL_FAILED,
            format!("取件结果无法解析：{e}"),
        )
    })?;

    let mut outcome = BotPullOutcome {
        pulled: pulled.events.len() as u32,
        do_not_disturb: record.do_not_disturb,
        ..Default::default()
    };
    for ev in pulled.events {
        // ① 先落本地（收件箱；群目标还要真的发出去）—— 落库失败**不 ACK**。
        let entry = BotInboxEntry {
            event_id: ev.event_id.clone(),
            text: ev.text.clone(),
            format: if ev.format.is_empty() {
                "text".into()
            } else {
                ev.format.clone()
            },
            source: ev.source.clone(),
            images: ev.images.clone(),
            received_at: db::now_ms(),
            state: "received".into(),
            action: ev.action.clone(),
        };
        let delivered = deliver_event(&s, &record, &entry).await;
        // ② 落库/投递成功才 ACK；失败 ⇒ NACK（可重试）⇒ 服务端会在租约到期后重投。
        let ok = delivered.is_ok();
        if !ok {
            outcome.failed += 1;
            if let Err(e) = &delivered {
                s.logger.info(
                    "bot",
                    format!("投递失败 event={} err={}", entry.event_id, e),
                );
            }
        } else {
            outcome.delivered += 1;
        }
        // 极简协议：只有投递成功才 `GET /ack/<client_token>/<event_id>`；
        // 失败**不 ack** ⇒ 服务端继续留存，下一轮还能取到（本地 event_id 幂等挡重复）。
        // 没有 nack / 租约 / 幂等键 —— 按用户 2026-11-17 的简化决定。
        if ok {
            let ack_url = format!(
                "{}/ack/{}/{}",
                record.server_url, record.client_token, entry.event_id
            );
            match client.get(&ack_url).send().await {
                Ok(resp) if resp.status().is_success() => {}
                Ok(resp) => {
                    // ack 失败不是灾难：服务端留存 ⇒ 下轮重投，本地幂等挡重复。
                    s.logger.info(
                        "bot",
                        format!(
                            "event={} ack 未确认（HTTP {}），下轮靠本地幂等兜底",
                            entry.event_id,
                            resp.status()
                        ),
                    );
                }
                Err(e) => {
                    s.logger.info(
                        "bot",
                        format!(
                            "event={} ack 未确认（{}），下轮靠本地幂等兜底",
                            entry.event_id,
                            bot_http_error_text(e)
                        ),
                    );
                }
            }
        }
    }
    // 字段级回写统计（审计）：持锁读最新记录再改统计字段，
    // 不覆盖期间用户改的 DND / 状态；没取到事件也不推进 last_event_at。
    {
        let sd = s.clone();
        let bid = bot_id.clone();
        let pulled = outcome.pulled;
        let failed = outcome.failed;
        let last_ev = if pulled > 0 { Some(db::now_ms()) } else { None };
        let last_err = if failed > 0 {
            Some(format!("{failed} 条投递失败"))
        } else {
            None
        };
        let stats_changed = tokio::task::spawn_blocking(move || -> Result<(bool, bool), String> {
            let dbc = sd.db.lock().unwrap_or_else(|e| e.into_inner());
            let changed = db::update_bot_poll_stats(&dbc, &bid, pulled, failed, last_ev, last_err)
                .map_err(|x| format!("保存机器人统计失败：{x}"))?;
            let dnd = db::load_bot(&dbc, &bid)
                .map_err(|x| format!("读取机器人免打扰状态失败：{x}"))?
                .map(|bot| bot.do_not_disturb)
                .unwrap_or(false);
            Ok((changed, dnd))
        })
        .await;
        match stats_changed {
            Ok(Ok((changed, dnd))) => {
                outcome.do_not_disturb = dnd;
                if changed {
                    publish_bot_change(&s.app, &bot_id);
                }
            }
            Ok(Err(e)) => s.logger.warn("bot", e),
            Err(e) => s.logger.warn("bot", format!("机器人统计任务中断: {e}")),
        }
    }
    Ok(outcome)
}

/// 一次取件的计数。
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct BotPullOutcome {
    /// 服务端这次给了多少条。
    pub pulled: u32,
    /// 本地成功落盘/发出多少条。
    pub delivered: u32,
    /// 失败多少条（已 NACK，服务端会重投）。
    pub failed: u32,
    /// 事件通知使用的权威免打扰快照；与统计回写同一把 DB 锁读出，不交给前端点查。
    #[serde(skip)]
    pub do_not_disturb: bool,
}

/// 把一条事件投递到目标（收件箱 or 群）。
async fn deliver_event(
    s: &Arc<AppState>,
    record: &BotRecord,
    entry: &BotInboxEntry,
) -> Result<(), String> {
    // 审计：服务端契约写了 images，但客户端首版**没有**附件下载/校验/渲染链路。
    // 不能假装支持（把 metadata 当图片），也不能 NACK（会无限重投）⇒
    // 明确在正文里告知「图片未随通知送达」，并照常 ACK。
    let mut normalized = entry.clone();
    if !entry.images.is_empty() {
        let n = entry.images.len();
        normalized.text = format!(
            "{}\n\n⚠️ 这条通知附带 {n} 张图片，当前版本**不支持图片通知**；请让发送方改用文字描述。",
            entry.text
        );
    }
    let entry = &normalized;
    match record.target.kind.as_str() {
        "inbox" | "personal" => {
            // 个人机器人 = 本机假身份会话。消息落 messages + 会话列表，
            // sender_id = conv_id = `bot:<id>` ⇒ **不写 outbox** ⇒ 不上网络、不跨设备。
            let bot_id = record.bot_id.clone();
            let bot_name = record.name.clone();
            let e = entry.clone();
            let sd = s.clone();
            let emitted = tokio::task::spawn_blocking(
                move || -> Result<Option<crate::state::MessageRecord>, String> {
                    let dbc = sd.db.lock().unwrap_or_else(|e| e.into_inner());
                    // ⚠️ 审计：去重标记、消息行、会话行必须**同一事务**。
                    // 此前 append_inbox 成功但消息写失败时，重投会命中「已去重」直接 ACK
                    // ⇒ 聊天消息永久缺失（用户永远看不到那条通知）。
                    let tx = dbc
                        .unchecked_transaction()
                        .map_err(|x| format!("开启机器人投递事务失败：{x}"))?;
                    if !db::append_inbox(&tx, &bot_id, &e)
                        .map_err(|x| format!("写入收件箱失败：{x}"))?
                    {
                        return Ok(None);
                    }
                    let conv_id = format!("bot:{bot_id}");
                    // msg_id 前缀携带 format（messages 表 schema 属 Frozen Core 不能加列）：
                    // `botmsg-md-*` = Markdown 正文，其它 = 纯文本。前端据此选渲染方式。
                    let msg_id = if e.format == "markdown" {
                        format!("botmsg-md-{}", e.event_id)
                    } else {
                        format!("botmsg-{}", e.event_id)
                    };
                    let ts = e.received_at;
                    let seq: i64 = tx
                        .query_row(
                            "SELECT COALESCE(MAX(seq), 0) + 1 FROM messages WHERE conv_id = ?1",
                            rusqlite::params![conv_id],
                            |r| r.get(0),
                        )
                        .unwrap_or(1);
                    // 审计：消息体必须存**全文**（服务端已限 8192 字节），
                    // 会话列表的「显示几行」交给 UI 的 line-clamp —— 不能在落库时截断，
                    // 否则用户永远看不到全文（此前截 240 字且无全文入口）。
                    let content: String = e.text.clone();
                    let rec = crate::state::MessageRecord {
                        id: 0,
                        msg_id: msg_id.clone(),
                        conv_id: conv_id.clone(),
                        sender_id: conv_id.clone(),
                        receiver_id: sd.device_id.clone(),
                        kind: "text".into(),
                        content,
                        ts,
                        seq,
                        status: "delivered".into(),
                        mention_targets: None,
                        local_id: Some(msg_id),
                        fail_code: None,
                    };
                    // ⚠️ 只写本地消息表，**不**写 outbox（Frozen Core 红线，勿加可靠发送队列）。
                    // 消息 + 会话投影走**同一个入口**（F4）：投影与消息在同一笔事务里，
                    // 要么一起成、要么一起不成（以前是两次独立写，投影失败只留一行 warn）。
                    let projection = db::ConversationProjection::Touch {
                        kind: "single",
                        name: format!("{} · 机器人", bot_name),
                        avatar: None,
                        preview: rec.content.clone(),
                        unread_inc: 1,
                    };
                    db::persist_message_and_project_in_tx(&tx, &rec, &projection)
                        .map_err(|x| format!("写入机器人消息失败：{x}"))?;
                    // 三处全成功才提交 ⇒ 任何一步失败整体回滚，重投能重新走完整路径。
                    tx.commit()
                        .map_err(|x| format!("提交机器人投递事务失败：{x}"))?;
                    Ok(Some(rec))
                },
            )
            .await
            .map_err(|x| format!("写入任务中断：{x}"))??;
            // ⚠️ 必须 emit `message-received`：**只有** `bot-inbox-updated` 的话消息虽然
            // 落了库，已打开的聊天窗口不会插入新气泡（要手动切走再切回才看得到）。
            // 载荷是完整的 MessageRecord（与正常入站消息同形）；前端 onMessage 只把它
            // enqueue 进内存队列，不会重复写库。
            if let Some(rec) = emitted {
                let _ = s.app.emit("message-received", &crate::state::DeliveredMessageEvent { record: &rec, delivery: crate::state::MESSAGE_DELIVERY_LIVE, origin_ts: None });
            }
            Ok(())
        }
        "group" => {
            // 审计：群消息按 event_id 幂等 —— ACK 丢失导致租约重投时，
            // 同一条不能重复发进群。去重记录**独立于可裁剪的 inbox**（固定 200 条窗口）。
            let already = {
                let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                db::was_delivered(&dbc, &record.bot_id, &entry.event_id)
                    .map_err(|x| format!("检查群消息去重失败：{x}"))?
            };
            if already {
                s.logger.info(
                    "bot",
                    format!("群消息 event={} 已投递过，跳过重投", entry.event_id),
                );
                return Ok(());
            }
            // 目标是否还能投递：群被删/已离群 ⇒ **停投并报错**，不悄悄改投别的会话。
            if !record.target.is_deliverable() {
                return Err("群目标已失效（没有群 id）".into());
            }
            let group_id = record.target.group_id.clone().unwrap_or_default();
            // 正文就是内容本身：来源已由气泡的头像 / 昵称 / 「机」字角标表达（用户 2026-11-18：
            // 「消息里别带机器人的名字，直接显示内容」）。历史消息里的旧前缀由前端展示层剥掉。
            let content = entry.text.clone();
            let sd = s.clone();
            let gid = group_id.clone();
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                let dbc = sd.db.lock().unwrap_or_else(|e| e.into_inner());
                let group = db::get_group(&dbc, &gid).ok_or("群不存在")?;
                if !group.members.iter().any(|m| m == &sd.device_id) {
                    return Err("你已不在这个群里".to_string());
                }
                Ok(())
            })
            .await
            .map_err(|e| format!("校验群失败：{e}"))??;
            // `local_id` 记下「这条是哪个机器人代发的」：机器人被删/退群后，
            // 历史消息仍能留在发送方侧（用户 2026-11-18）。不改表结构，也不进线格式。
            // `bot-md:` = markdown 正文（前端按富文本渲染），`bot:` = 纯文本；两者都带 botId 供归因。
            // ⚠️ **必须带上 event_id**：`messages.local_id` 是 UNIQUE 索引，用常量标记时
            // 第二条消息会撞唯一键被丢弃（投递却被当成成功并 ACK 服务端）⇒ 机器人只能收到
            // 第一条、之后全丢、手动拉取也救不回来（用户 2026-11-18 报的正是这个）。
            // ⚠️ 名字也带上（第三段 base64url）：群友本地没有这个机器人的资料，
            // 不带名字他们只能看见一个泛泛的「机器人」，两端显示就不一样
            // （用户 2026-12-03：「应该是我和所有的群友看到的应该是一样的」）。
            let bot_mark = BotMark {
                id: record.bot_id.clone(),
                name: record.name.clone(),
                md: entry.format == "markdown",
            };
            let bot_marker = bot_marker(&bot_mark, &entry.event_id);
            let sent = send_group_payload(
                s,
                &group_id,
                "text",
                content,
                None,
                Some(&bot_marker),
                None,
                Some(&bot_mark),
            )
            .await
            .map(|_| ())
            .map_err(|e| format!("发进群失败：{e}"));
            if sent.is_ok() {
                // **只在真发出去之后**记去重标记；失败不留标记 ⇒ 重投能重试。
                let sd = s.clone();
                let bid = record.bot_id.clone();
                let eid = entry.event_id.clone();
                let eid_for_log = eid.clone();
                let marked = tokio::task::spawn_blocking(move || -> Result<(), String> {
                    let dbc = sd.db.lock().unwrap_or_else(|e| e.into_inner());
                    db::mark_delivered(&dbc, &bid, &eid)
                        .map(|_| ())
                        .map_err(|e| format!("记录群消息去重失败：{e}"))
                })
                .await;
                if let Err(e) = marked {
                    // 已发出但去重没记上 ⇒ 重申风险可观测（不能假装 exactly-once）。
                    s.logger
                        .error("bot", format!("event={eid_for_log} {e}：去重记录失败"));
                }
                // ★ Webhook action（建任务）必须与投递幂等**同一单元**（2026-11-20 审计修）：
                // 过去 emit 在发消息之前，若发消息失败 → 返回 Err → 服务端重投 → action 再 emit
                // ⇒ 群里重复建任务。现在整段在本 `if sent.is_ok()` 内（消息真发出才建任务）：
                //   · 发消息失败 ⇒ 不进这里、返回 Err ⇒ 重投重试，不会重复建任务；
                //   · 发消息成功 ⇒ emit 一次，随后函数返回 Ok(ACK)，服务端不再重投 ⇒ 不会重复。
                // ⚠️ 条件必须是「消息发出」而非「去重也记上」：去重 mark 失败时本函数仍返回 Ok
                // （已 ACK、不会重投），若把它当门槛就会让任务永久丢失（2026-11-20 自审修）。
                if let Some(action) = entry.action.as_ref() {
                    let kind = action.get("type").and_then(|v| v.as_str()).unwrap_or("");
                    if kind == "create_todo" {
                        // 双重校验：机器人 scope=group + 本机仍是该群管理员（权限撤销后立即失效）。
                        let permitted = {
                            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
                            match db::get_group(&dbc, &group_id) {
                                Some(g) => g.is_manager(&s.device_id),
                                None => false,
                            }
                        };
                        if permitted {
                            let title = action
                                .get("title")
                                .and_then(|v| v.as_str())
                                .filter(|t| !t.trim().is_empty())
                                .map(|t| t.chars().take(120).collect::<String>())
                                .unwrap_or_else(|| entry.text.chars().take(60).collect());
                            // 发内部事件让前端调既有 send_group_todo（不复制建任务逻辑）。
                            // 带 botId：前端建任务失败时据此把原因写回 last_error（详情页可见）。
                            let _ = s.app.emit(
                                "bot-group-action",
                                serde_json::json!({
                                    "type": "create_todo",
                                    "groupId": group_id,
                                    "title": title,
                                    "botName": record.name,
                                    "botId": record.bot_id,
                                }),
                            );
                            s.logger.info(
                                "bot",
                                format!("群机器人 {} 触发建任务：{title}", record.bot_id),
                            );
                        } else {
                            // 权限被拒不能只写日志（用户只会看到「没建成」却不知为什么）：写 last_error。
                            let sd = s.clone();
                            let bid = record.bot_id.clone();
                            let wrote =
                                tokio::task::spawn_blocking(move || -> Result<(), String> {
                                    let dbc = sd.db.lock().unwrap_or_else(|e| e.into_inner());
                                    write_bot_last_error(
                                        &dbc,
                                        &bid,
                                        "建任务被拒：本机已不是该群管理员",
                                    )
                                })
                                .await;
                            if matches!(wrote, Ok(Ok(()))) {
                                publish_bot_change(&s.app, &record.bot_id);
                            }
                            s.logger.info(
                                "bot",
                                format!("群机器人 {} 的建任务被拒（已非管理员）", record.bot_id),
                            );
                        }
                    }
                }
            }
            sent
        }
        _ => Err("投递目标类型不认识".into()),
    }
}

/// 孤儿消息兜底（用户 2026-11-17）：本机已删但服务端 token 还在时，
/// 第三方发给它的消息会在服务端积压 7 天没人取。这里用墓碑 token 把残留**全部 ACK 丢弃**
/// （只删服务端队列，本机不投递不入队），清到空 ⇒ 墓碑自删。
/// 返回本轮丢弃的条数。
async fn purge_tombstoned_events(s: &Arc<AppState>) -> u32 {
    let tombstones: Vec<db::BotTombstone> = {
        let sd = s.clone();
        match tokio::task::spawn_blocking(move || -> Result<Vec<db::BotTombstone>, String> {
            let dbc = sd.db.lock().unwrap_or_else(|e| e.into_inner());
            db::list_bot_tombstones(&dbc).map_err(|e| format!("读取墓碑失败：{e}"))
        })
        .await
        {
            Ok(Ok(v)) => v,
            _ => return 0,
        }
    };
    if tombstones.is_empty() {
        return 0;
    }
    let Ok(client) = bot_client() else { return 0 };
    let mut dropped = 0u32;
    for t in tombstones {
        let url = format!(
            "{}/pull/{}",
            t.server_url.trim_end_matches('/'),
            t.client_token
        );
        let events: Vec<serde_json::Value> = match client.get(&url).send().await {
            Ok(r) if r.status().is_success() => {
                let body: serde_json::Value =
                    serde_json::from_str(&r.text().await.unwrap_or_default()).unwrap_or_default();
                body.get("events")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default()
            }
            // 401 = 服务端 token 已被删（正常收敛）⇒ 墓碑可以清掉。
            Ok(r) if r.status() == reqwest::StatusCode::UNAUTHORIZED => {
                let sd = s.clone();
                let tok = t.client_token.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let dbc = sd.db.lock().unwrap_or_else(|e| e.into_inner());
                    db::remove_bot_tombstone(&dbc, &tok)
                })
                .await;
                continue;
            }
            _ => continue, // 网络抖动 ⇒ 下轮再试，不误删墓碑
        };
        for ev in &events {
            let id = ev.get("id").and_then(|v| v.as_str()).unwrap_or("");
            if id.is_empty() {
                continue;
            }
            let ack = format!(
                "{}/ack/{}/{}",
                t.server_url.trim_end_matches('/'),
                t.client_token,
                id
            );
            if client
                .get(&ack)
                .send()
                .await
                .map(|r| r.status().is_success())
                .unwrap_or(false)
            {
                dropped += 1;
            }
        }
        // 这个 token 已清空 ⇒ 删墓碑（下次不再拉）。
        if events.is_empty() {
            let sd = s.clone();
            let tok = t.client_token.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let dbc = sd.db.lock().unwrap_or_else(|e| e.into_inner());
                db::remove_bot_tombstone(&dbc, &tok)
            })
            .await;
        }
    }
    dropped
}

/// 后台轮询 worker：**每个启用中的机器人**定时去服务端取件。
///
/// ## 为什么必须有它
///
/// 通知机器人的意义是「外部系统发一条 ⇒ 本机自动收到」。若只靠设置页那个
/// 「立即取件」按钮，用户得自己想起来去点 —— 那不叫通知，叫手动查收。
///
/// ## 边界
///
/// - **只在应用运行时**（进程内 tokio 任务 ⇒ 应用退出即停）；
/// - 只拉 `status == "active"` 的机器人（暂停/撤销的不打扰）；
/// - 拉取失败**不重试轰炸**：记一条日志，等下一个周期（服务端本身有租约重投，
///   客户端这边失败最坏是「这一轮没拿到，下一轮拿到」）；
/// - 一轮里**一个机器人失败不影响其它**（逐个 catch，不让一个坏机器人卡住整轮）。
///
/// ## 为什么不进 `RESIDENT_WORKERS`（受监督）
///
/// 受监督的 worker 死了会被拉起（`code=WORKER_DEAD`）。本 worker 死了的代价是
/// 「通知不再自动进来」—— 用户仍可手动「立即取件」，而且**没有任何数据会坏**。
/// ⇒ 登记成「刻意不监督」，理由写清楚（判据要求每条登记都带理由）。
pub fn spawn_bot_poller(state: &Arc<AppState>) -> tauri::async_runtime::JoinHandle<()> {
    let st = state.clone();
    tauri::async_runtime::spawn(async move {
        // 第一轮不立刻跑：刚启动就去打扰服务端（应用刚起来时还没什么通知）。
        tokio::time::sleep(Duration::from_secs(BOT_PULL_FIRST_DELAY_SECS)).await;
        // 这一行是「为什么收不到机器人通知」的第一个分岔点：有它 ⇒ 轮询任务真跑起来了；
        // 没有它 ⇒ 任务根本没起来（setup 没调到 / 任务一开始就死了），与「取件失败」是两回事。
        st.logger.info(
            "bot",
            "取件轮询已启动（首轮延迟已过，此后长轮询 + 2s 间隔）".to_string(),
        );
        // 启用中的数量**变化时**才记一行。每 2s 记一次会把这个 target 淹掉，而排障只需要知道
        // 「读到几个」以及「这个数什么时候变过」——0 个 = 记录没读到或被停用。
        let mut last_active: Option<usize> = None;
        loop {
            // 列出机器人：进阻塞池（DB 访问不该占住 tokio worker —— R-18 棘轮）。
            let bots = {
                let sd = st.clone();
                match tokio::task::spawn_blocking(move || -> Result<Vec<BotRecord>, String> {
                    let dbc = sd.db.lock().unwrap_or_else(|e| e.into_inner());
                    db::list_bots(&dbc).map_err(|e| format!("读取机器人列表失败：{e}"))
                })
                .await
                {
                    Ok(Ok(list)) => list,
                    Ok(Err(e)) => {
                        st.logger
                            .error("bot", format!("轮询：读取机器人列表失败：{e}"));
                        Vec::new()
                    }
                    Err(e) => {
                        st.logger.error("bot", format!("轮询任务中断：{e}"));
                        Vec::new()
                    }
                }
            };
            // 先清孤儿消息（本机已删但服务端残留的 token）——不让它们在服务端积压。
            let active = bots
                .iter()
                .filter(|r| r.status == "active" && !r.client_token.is_empty())
                .count();
            if last_active != Some(active) {
                st.logger.info(
                    "bot",
                    format!(
                        "取件轮询：本轮可取的机器人 {active} 个（库里共 {} 个记录）",
                        bots.len()
                    ),
                );
                last_active = Some(active);
            }
            let purged = purge_tombstoned_events(&st).await;
            if purged > 0 {
                st.logger
                    .info("bot", format!("已丢弃 {purged} 条已删除机器人的孤儿通知"));
            }
            // 并发拉取（用户 2026-11-18）：串行时长轮询会把每个机器人的 15s 窗口排成队，
            // 后面的机器人要等前一个超时才轮到 —— 表现正是「个人机器人秒收、群机器人要手动拉」。
            // 每个机器人各自挂一条长轮询（纯 IO 等待，几乎不吃 CPU），新消息立即唤醒。
            let mut pulls = tokio::task::JoinSet::new();
            for rec in bots {
                if rec.status != "active" || rec.client_token.is_empty() {
                    continue;
                }
                let sd = st.clone();
                let bid = rec.bot_id.clone();
                pulls.spawn(async move {
                    let outcome = pull_bot_once(&sd, &bid, BOT_LONG_POLL_SECS).await;
                    (bid, outcome)
                });
            }
            while let Some(joined) = pulls.join_next().await {
                let Ok((bid, outcome)) = joined else { continue };
                let sd = st.clone();
                match outcome {
                    Ok(o) if o.delivered > 0 => {
                        sd.logger.info(
                            "bot",
                            format!(
                                "收到机器人通知：bot={} 投递={} 失败={}",
                                bid, o.delivered, o.failed
                            ),
                        );
                        // 通知前端刷新收件箱（界面自己会去重读）。
                        // 载荷带**条数**：系统通知只给「有新机器人消息」的摘要，
                        // **不放正文与图片**（正文是外部来的不可信内容，见计划 §1.4）。
                        let _ = sd.app.emit(
                            "bot-inbox-updated",
                            serde_json::json!({ "bot_id": bid, "count": o.delivered, "do_not_disturb": o.do_not_disturb }),
                        );
                    }
                    Ok(_) => {}
                    Err(e) => {
                        // 失败不轰炸：日志 + 把原因写进 bot.last_error（详情可见）。
                        // 否则用户只会「一直收不到」却不知道为什么（审计 P2）。
                        sd.logger
                            .info("bot", format!("轮询取件失败 bot={bid}：{e}"));
                        let sd2 = sd.clone();
                        let bid2 = bid.clone();
                        let reason = e.clone();
                        let error_saved =
                            tokio::task::spawn_blocking(move || -> Result<bool, String> {
                                let dbc = sd2.db.lock().unwrap_or_else(|x| x.into_inner());
                                let mut rec = match db::load_bot(&dbc, &bid2) {
                                    Ok(Some(r)) => r,
                                    _ => return Ok(false),
                                };
                                let reason = reason.chars().take(200).collect::<String>();
                                let changed = rec.last_error.as_deref() != Some(reason.as_str());
                                rec.last_error = Some(reason);
                                db::save_bot(&dbc, &rec)
                                    .map_err(|x| format!("记录轮询错误失败：{x}"))?;
                                Ok(changed)
                            })
                            .await;
                        if matches!(error_saved, Ok(Ok(true))) {
                            publish_bot_change(&sd.app, &bid);
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(BOT_PULL_INTERVAL_SECS)).await;
        }
    })
}

/// 长轮询等待上限（秒）：队列空时服务端挂起请求，新消息一到立即返回。
const BOT_LONG_POLL_SECS: u64 = 15;

/// 两轮之间的间隔（秒）。长轮询已把「消息到 → 客户端知道」压到秒级，
/// 这里只需在长轮询返回后快速再挂下一轮（不是消息延迟的来源）。
///
/// 历史：此前是 60 秒纯轮询，用户报「curl 发了但收到很慢」⇒ 改长轮询 + 短间隔。
/// 原 60 秒的理由（通知时效通常「分钟内」、链路走公网）已不再适用。
/// （自托管服务可能远在另一台机器）⇒ 再快也没有数量级收益，反而给对方添压力。
const BOT_PULL_INTERVAL_SECS: u64 = 2;
/// 启动后**第一轮**之前先等这么久（秒）：应用刚起来时没什么可取，别一上来就打扰。
const BOT_PULL_FIRST_DELAY_SECS: u64 = 20;

// ---------------- 判据 ----------------

#[cfg(test)]
mod bot_cmd_tests {
    use super::*;

    fn test_db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);")
            .unwrap();
        conn
    }

    fn sample_bot() -> BotRecord {
        BotRecord {
            bot_id: "bot_1".into(),
            name: "CI 通知".into(),
            scope: "personal".into(),
            do_not_disturb: false,
            avatar: String::new(),
            publish_url: "https://hooks.example.com/publish/token".into(),
            server_url: "https://hooks.example.com".into(),
            client_token: "super-token".into(),
            target: BotTarget {
                kind: "inbox".into(),
                group_id: None,
                group_name: None,
            },
            status: "active".into(),
            created_at: 1,
            last_event_at: None,
            last_error: None,
            pending: 0,
            failed: 0,
        }
    }

    /// 群 action 失败写 last_error：只改这一个字段，不清统计、机器人不存在时静默跳过。
    #[test]
    fn action_error_writes_only_last_error() {
        let conn = test_db();
        db::save_bot(&conn, &sample_bot()).unwrap();
        write_bot_last_error(&conn, "bot_1", "建任务失败：群已解散").unwrap();
        let got = db::load_bot(&conn, "bot_1").unwrap().unwrap();
        assert_eq!(got.last_error.as_deref(), Some("建任务失败：群已解散"));
        // 其它字段不动（尤其不能把 pending/failed/状态清掉）。
        assert_eq!(got.status, "active");
        assert_eq!(got.failed, 0);
        assert_eq!(got.pending, 0);
        // 机器人不存在 ⇒ 静默跳过，不报错（避免把已删记录 resurrect）。
        assert!(write_bot_last_error(&conn, "missing_bot", "x").is_ok());
        assert!(db::load_bot(&conn, "missing_bot").unwrap().is_none());
    }

    #[test]
    fn stale_bot_list_read_cannot_refill_after_invalidation() {
        let mut state = BotListCacheState::default();
        let generation = state.generation;
        let views = vec![BotView::from(&sample_bot())];
        state.invalidate();
        state.store_if_current(generation, 1, views.clone());
        assert!(state.value.is_none(), "失效前的旧 DB 读不得回填新缓存");
        let current = state.generation;
        state.store_if_current(current, 1, views);
        assert!(state.value.is_some(), "当前代读仍可正常回填");
    }

    #[test]
    fn poll_stats_report_only_visible_changes() {
        let conn = test_db();
        let mut rec = sample_bot();
        rec.pending = 3;
        rec.failed = 2;
        rec.last_error = Some("旧错误".into());
        db::save_bot(&conn, &rec).unwrap();

        assert!(db::update_bot_poll_stats(&conn, "bot_1", 0, 0, None, None).unwrap());
        assert!(!db::update_bot_poll_stats(&conn, "bot_1", 0, 0, None, None).unwrap());
        assert!(db::update_bot_poll_stats(&conn, "bot_1", 1, 1, Some(10), None).unwrap());
        assert!(!db::update_bot_poll_stats(&conn, "bot_1", 1, 1, Some(10), None).unwrap());
    }

    /// 审计：URL parser 必须挡住 userinfo / query / fragment / 非法端口 / 路径。
    #[test]
    fn server_url_rejects_tricky_shapes() {
        for bad in [
            "https://user:pass@hooks.example.com", // userinfo（凭证会被塞进 URL）
            "https://hooks.example.com?token=abc", // query（密钥会进日志）
            "https://hooks.example.com/#frag",     // fragment
            "https://hooks.example.com:99999",     // 非法端口
            "https://hooks.example.com/v1/hooks",  // 带路径（endpoint 由客户端拼）
            "not-a-url",                           // 没 scheme
            "ftp://hooks.example.com",             // 不支持的协议
        ] {
            assert!(
                normalize_bot_server(bad).is_err(),
                "危险地址不该通过：{bad}"
            );
        }
        // 合法带端口 / IPv6 回环仍要过
        assert!(normalize_bot_server("https://hooks.example.com:8443").is_ok());
        assert!(normalize_bot_server("http://[::1]:59994").is_ok());
    }

    /// 服务地址接受 http/https（内网可直连 IP）；危险形状仍一律拒绝。
    #[test]
    fn server_address_accepts_http_and_https() {
        assert_eq!(
            normalize_bot_server("https://hooks.example.com/").unwrap(),
            "https://hooks.example.com"
        );
        // 回环 http 可直连
        assert_eq!(
            normalize_bot_server("http://127.0.0.1:59994").unwrap(),
            "http://127.0.0.1:59994"
        );
        assert_eq!(
            normalize_bot_server("http://localhost:59994").unwrap(),
            "http://localhost:59994"
        );
        // 非回环 http（内网 IP:端口）也放行 —— 服务端 59994 默认就是明文 HTTP
        assert_eq!(
            normalize_bot_server("http://192.168.1.10:59994").unwrap(),
            "http://192.168.1.10:59994"
        );
        // 但危险形状仍然拒绝
        assert!(normalize_bot_server("ftp://hooks.example.com").is_err());
        // 缺协议 / 空 / 垃圾
        assert!(normalize_bot_server("").is_err());
        assert!(normalize_bot_server("hooks.example.com").is_err());
        assert!(normalize_bot_server("https://").is_err());
    }

    /// 外部发送者拿到的 endpoint 与状态取值。
    #[test]
    fn endpoint_and_status_normalization() {
        // 认证在 URL 路径里，一条 curl 可发（GET/POST/PUT 都兼容）。
        assert_eq!(
            bot_hook_endpoint("https://hooks.example.com/", "tok_x"),
            "https://hooks.example.com/publish/tok_x"
        );
        assert_eq!(normalize_bot_status("active").unwrap(), "active");
        assert_eq!(normalize_bot_status("paused").unwrap(), "paused");
        assert_eq!(normalize_bot_status("revoked").unwrap(), "revoked");
        assert!(normalize_bot_status("deleted").is_err());
    }

    /// 列表视图**不含任何密钥**。
    #[test]
    fn the_list_view_carries_no_secret() {
        let rec = sample_bot();
        let view = BotView::from(&rec);
        let json = serde_json::to_string(&view).unwrap();
        assert!(!json.contains("super-token"), "列表里不许出现取件凭证");
        assert!(!json.contains("clientToken"), "列表里不许出现取件凭证字段");
        assert!(json.contains("bot_1"));
    }

    /// 存储：存 → 读 → 列 → 删；收件箱**按 event_id 幂等**。
    #[test]
    fn storage_round_trips_and_the_inbox_is_idempotent() {
        let conn = test_db();
        let rec = sample_bot();
        crate::db::save_bot(&conn, &rec).unwrap();
        let got = crate::db::load_bot(&conn, "bot_1")
            .unwrap()
            .expect("机器人应能读回");
        assert_eq!(got.name, "CI 通知");
        assert_eq!(got.client_token, "super-token");
        assert_eq!(crate::db::list_bots(&conn).unwrap().len(), 1);

        let entry = crate::db::BotInboxEntry {
            event_id: "evt_1".into(),
            text: "构建完成".into(),
            format: "markdown".into(),
            source: "CI".into(),
            images: vec![],
            received_at: 1,
            state: "received".into(),
            action: None,
        };
        assert!(crate::db::append_inbox(&conn, "bot_1", &entry).unwrap());
        // 重复投递（租约到期重投）⇒ 不重复显示
        assert!(!crate::db::append_inbox(&conn, "bot_1", &entry).unwrap());
        assert_eq!(crate::db::load_inbox(&conn, "bot_1").unwrap().len(), 1);

        crate::db::delete_bot(&conn, "bot_1").unwrap();
        assert!(crate::db::load_bot(&conn, "bot_1").unwrap().is_none());
        assert!(crate::db::load_inbox(&conn, "bot_1").unwrap().is_empty());
    }

    /// **先落本地、再 ACK**：ACK 调用必须在投递（落库/发群）之后。
    ///
    /// 顺序反了 = 「ACK 成功但本地没存」⇒ 消息永久丢失（这是这一族最贵的错）。
    #[test]
    fn the_ack_happens_after_the_local_delivery() {
        let src = include_str!("bots.rs");
        let prod = &src[..src.find("mod bot_cmd_tests").unwrap_or(src.len())];
        let deliver = prod
            .find("deliver_event(&s, &record, &entry)")
            .expect("没有调用投递函数 ⇒ 事件被直接 ACK 掉了");
        let ack = prod
            .find("client.get(&ack_url)")
            .expect("没有 ACK 调用（GET /ack/<client_token>/<id>）");
        assert!(deliver < ack, "ACK 必须写在投递之后（先落本地、再 ACK）",);
    }

    #[test]
    fn personal_bots_never_enter_the_network_outbox() {
        let src = include_str!("bots.rs");
        let prod = &src[..src.find("mod bot_cmd_tests").unwrap_or(src.len())];
        let at = prod
            .find("\"inbox\" | \"personal\" =>")
            .expect("没有个人投递分支");
        let personal = &prod[at..];
        // 2026-12-03（F4 收敛）：个人 bot 的落库锚点从 `db::insert_message(` +
        // `db::touch_conversation(` 搬到**同一个入口** `db::persist_message_and_project_in_tx(`
        // （消息与会话投影同一事务）。锚点跟着搬，但**判据的原意一字不改**：
        //   · 消息必须落本机 messages 表
        //   · 必须有会话行
        //   · 绝不能写 outbox（Frozen Core 红线）
        // ⚠️ 断言串**不要**带尾随 `(`：源码守卫按括号配对抹除内联 `#[cfg(test)]` 模块，
        // 字符串里一个落单的 `(` 会让配对错位、抹除失败 ⇒ 这行断言本身被当成生产调用点。
        assert!(
            personal.contains("db::persist_message_and_project_in_tx"),
            "个人 bot 消息必须落本机 messages 表（走消息落库单入口）"
        );
        assert!(
            !personal.contains("insert_message_and_outbox"),
            "个人 bot 绝不能写 outbox（Frozen Core 红线）"
        );
        // 会话行由入口内的投影保证 —— 锚点跟着入口一起搬。
        assert!(
            personal.contains("ConversationProjection::Touch"),
            "个人 bot 必须有会话行"
        );
    }

    #[test]
    fn group_bot_creation_checks_group_admin() {
        let src = include_str!("bots.rs");
        let prod = &src[..src.find("mod bot_cmd_tests").unwrap_or(src.len())];
        let at = prod
            .find("只有群主或管理员可以在群里添加机器人")
            .expect("没有群权限校验");
        assert!(
            prod[..at].contains("g.creator == me || g.admins.contains(&me)"),
            "群权限判定错了"
        );
    }

    #[test]
    fn bot_list_cache_expires_and_rejects_stale_generation() {
        let mut state = BotListCacheState::default();
        let views = vec![BotView::from(&sample_bot())];
        state.store_if_current(0, 100, views.clone());
        assert_eq!(state.cached(100).unwrap().len(), 1);
        assert!(state.cached(100 + BOT_LIST_CACHE_MS).is_none());

        let generation = state.generation;
        state.invalidate();
        state.store_if_current(generation, 200, views);
        assert!(state.value.is_none(), "失效前的旧 DB 读不得回填新缓存");
    }

    #[test]
    fn bot_list_cross_window_calls_share_one_backend_cache() {
        let src = include_str!("bots.rs");
        let prod = &src[..src.find("mod bot_cmd_tests").unwrap_or(src.len())];
        let start = prod
            .find("pub async fn bot_list(")
            .expect("缺机器人列表命令");
        let rest = &prod[start..];
        let end = rest.find("/// 免打扰").expect("列表命令边界漂移");
        let list = &rest[..end];
        let gate = list
            .find("let _gate = cache.gate.lock().await;")
            .expect("跨窗口并发列表必须持有单飞闸直到 DB 读完成");
        let db_read = list.find("db::list_bots(").expect("缓存未命中必须真读库");
        assert!(gate < db_read, "单飞闸必须在 DB 读之前取得");
        assert!(
            !list[gate..db_read].contains("drop(_gate)"),
            "DB 读完成前不得释放单飞闸"
        );
        assert!(list.contains("state.cached(now)"), "缓存命中必须走统一状态");
        assert!(
            list.contains("store_if_current(generation"),
            "旧 DB 读不得在失效后回填缓存"
        );
        assert_eq!(
            prod.matches("publish_bot_change(&").count(),
            9,
            "创建/DND/状态/动作错误/资料/删除/轮询统计/轮询错误九条写路径必须广播"
        );
    }

    #[test]
    fn polling_writes_invalidate_and_broadcast_visible_bot_changes() {
        let src = include_str!("bots.rs");
        let prod = &src[..src.find("mod bot_cmd_tests").unwrap_or(src.len())];
        let pull_start = prod
            .find("async fn pull_bot_once(")
            .expect("缺单次取件函数");
        let pull_end = prod[pull_start..].find("/// 一次取件的计数").unwrap() + pull_start;
        let pull = &prod[pull_start..pull_end];
        let write = pull.find("db::update_bot_poll_stats(").unwrap();
        let publish = pull.find("publish_bot_change(&s.app").unwrap();
        assert!(write < publish, "统计写成功后才允许失效列表缓存并广播");
        assert!(
            prod.contains("fn publish_bot_change("),
            "缺统一失效与广播出口"
        );
        assert!(
            prod.contains("invalidate_bot_list_cache();"),
            "统一出口必须失效后端缓存"
        );
        assert!(
            prod.contains("emit(\"bot-changed\""),
            "统一出口必须广播给所有 Query 消费者"
        );

        let poll_start = prod
            .find("pub fn spawn_bot_poller(")
            .expect("缺轮询 worker");
        let poll_end = prod[poll_start..].find("/// 长轮询等待上限").unwrap() + poll_start;
        let poll = &prod[poll_start..poll_end];
        assert!(
            poll.contains("publish_bot_change(&sd.app"),
            "轮询错误写库后必须失效列表缓存并广播"
        );
    }

    #[test]
    fn dnd_is_a_local_preference_command() {
        let src = include_str!("bots.rs");
        let prod = &src[..src.find("mod bot_cmd_tests").unwrap_or(src.len())];
        assert!(prod.contains("pub async fn bot_set_dnd("), "缺免打扰命令");
        assert!(
            prod.contains("db::set_bot_dnd("),
            "免打扰必须走字段级原子更新（同一把锁内读改写，不与轮询统计互相覆盖）",
        );
    }

    #[test]
    fn http_errors_never_expose_client_token_and_redirects_are_disabled() {
        let src = include_str!("bots.rs");
        let prod = &src[..src.find("mod bot_cmd_tests").unwrap_or(src.len())];
        assert!(
            prod.contains(".redirect(reqwest::redirect::Policy::none())"),
            "带 client_token 的 URL 必须禁止重定向"
        );
        let helper = prod
            .find("fn bot_http_error_text(")
            .expect("缺 URL 脱敏错误文本函数");
        let helper_end = prod[helper..]
            .find("\n}\n")
            .map(|i| helper + i)
            .expect("bot_http_error_text 函数体未闭合");
        assert!(
            prod[helper..helper_end].contains("without_url()"),
            "reqwest 错误文本必须去掉包含 client_token 的 URL"
        );
        assert!(
            prod.matches("bot_http_error_text(e)").count() >= 5,
            "带 token 的取件/撤销/删除/查询地址错误都必须经过脱敏"
        );
        assert!(
            !prod.contains("ack 未确认（{other:?}"),
            "ack 失败日志不得直接打印含 token URL 的 reqwest Debug"
        );
    }

    #[test]
    fn bot_inbox_event_carries_dnd_snapshot_from_the_stats_write_lock() {
        let src = include_str!("bots.rs");
        let prod = &src[..src.find("mod bot_cmd_tests").unwrap_or(src.len())];
        let update = prod.find("db::update_bot_poll_stats(&dbc, &bid").unwrap();
        let snapshot = prod.find("let dnd = db::load_bot(&dbc, &bid)").unwrap();
        let payload = prod.find("\"do_not_disturb\": o.do_not_disturb").unwrap();
        assert!(
            update < snapshot && snapshot < payload,
            "DND 必须与统计回写同一锁读出并随事件交付"
        );
        let outcome = super::BotPullOutcome {
            pulled: 1,
            delivered: 1,
            failed: 0,
            do_not_disturb: true,
        };
        let json = serde_json::to_value(outcome).unwrap();
        assert!(
            json.get("doNotDisturb").is_none(),
            "内部快照不得改变手动取件 API"
        );
    }

    /// 后台轮询 worker 存在，且**已接线**（不是「有个函数但没人调」）。
    ///
    /// 为什么这条重要：通知机器人的价值是「外部发一条 ⇒ 本机自动收到」。
    /// 只靠设置页那个「立即取件」按钮 ⇒ 用户得自己想起来去点 ⇒ 那不叫通知。
    #[test]
    fn the_polling_worker_exists_and_is_wired() {
        let src = include_str!("bots.rs");
        let prod = &src[..src.find("mod bot_cmd_tests").unwrap_or(src.len())];
        assert!(
            prod.contains("pub fn spawn_bot_poller("),
            "没有后台轮询 worker（通知要能自动进来）",
        );
        assert!(
            prod.contains("pull_bot_once(&sd, &bid, BOT_LONG_POLL_SECS)"),
            "轮询 worker 必须走与「立即取件」**同一个**内核（顺序反了 = 消息永久丢失）",
        );
        // 2026-11-17：长轮询已接线 —— 服务端队列空时挂起，新消息立即唤醒返回。
        // 拆掉任一环（URL 的 wait 参数 / 15s 上限 / 短间隔 / 超时余量）都会让「curl 收到很慢」复发。
        assert!(
            prod.contains("/pull/{}?wait={}"),
            "后台取件没带 wait 参数 ⇒ 退回 60s 纯轮询，外部发通知要等很久",
        );
        assert!(
            prod.contains("const BOT_LONG_POLL_SECS: u64 = 15;"),
            "长轮询上限丢了（须小于服务端 15s 上限与客户端 HTTP 超时）",
        );
        assert!(
            prod.contains("const BOT_PULL_INTERVAL_SECS: u64 = 2;"),
            "长轮询返回后必须快速再挂下一轮，否则仍要空等 60s",
        );
        assert!(
            prod.contains("const BOT_HTTP_TIMEOUT_SECS: u64 = 25;"),
            "HTTP 超时必须大于长轮询等待上限，否则每轮空转都报超时",
        );
        assert!(
            prod.contains("bot-inbox-updated"),
            "收到通知后必须通知前端刷新收件箱",
        );
        // lib.rs 里真的启动了它（否则是「有个函数但没人调」）。
        let lib = include_str!("../lib.rs");
        assert!(
            lib.contains("commands::spawn_bot_poller(&state);"),
            "轮询 worker 没有在 lib.rs 的 setup 里启动 ⇒ 通知不会自动进来",
        );
    }

    /// 轮询的边界：只拉 `active` 的机器人；失败不轰炸（等下一轮）。
    #[test]
    fn the_polling_only_touches_active_bots_and_never_spams_retries() {
        let src = include_str!("bots.rs");
        let prod = &src[..src.find("mod bot_cmd_tests").unwrap_or(src.len())];
        let worker = prod
            .find("pub fn spawn_bot_poller(")
            .expect("没有轮询 worker");
        let body = &prod[worker..];
        assert!(
            body.contains("rec.status != \"active\""),
            "只拉启用中的机器人（暂停/撤销的不该被打扰）",
        );
        assert!(
            body.contains("Err(e) =>"),
            "单个机器人失败要被 catch（一个坏的不许卡住整轮）",
        );
        // 失败只记一条日志，不在同一轮里立刻重试（记在 Err 分支里的 logger 之后没有 sleep/retry）。
        assert!(
            !body.contains(
                "BOT_PULL_INTERVAL_SECS).await;
            for rec in bots"
            ),
            "轮询节奏写错了（不该在循环里套两遍 sleep）",
        );
    }

    /// 撤销会清掉取件凭证（留着只是风险）。
    #[test]
    fn revoking_clears_the_client_credential() {
        let src = include_str!("bots.rs");
        let prod = &src[..src.find("mod bot_cmd_tests").unwrap_or(src.len())];
        let revoke = prod
            .find("record.client_token.clear()")
            .expect("撤销后没有清掉取件凭证");
        let status = prod.find("if next == \"revoked\"").expect("没有撤销分支");
        assert!(status < revoke, "清凭证必须挂在撤销分支里");
    }

    /// Webhook action（建任务）的 emit 必须在「消息发出」之后、且不以去重记录成功为门槛
    /// （2026-11-20 自审发现的回归：挂在 mark_ok 上会让去重失败时任务永久丢失）。
    #[test]
    fn webhook_action_emits_after_send_not_after_dedup_mark() {
        let src = include_str!("bots.rs");
        let prod = &src[..src.find("mod bot_cmd_tests").unwrap_or(src.len())];
        let send_at = prod
            .find("if sent.is_ok()")
            .expect("找不到消息发送成功分支");
        let emit_at = prod
            .find("\"bot-group-action\"")
            .expect("找不到 action emit");
        assert!(
            emit_at > send_at,
            "建任务 emit 必须在消息发出成功分支内（否则发消息失败重投会重复建任务）"
        );
        // 不能以去重标记成功为门槛：mark 失败仍 ACK、不会重投，门槛会让任务丢失。
        assert!(
            !prod.contains("mark_ok"),
            "不许用去重 mark 成功当 action emit 门槛"
        );
        // 但也不能在 mark 之前就 emit（那会回到老bug）——靠上面的 send_at < emit_at 保证在 sent 块内。
        let delivered_at = prod.find("mark_delivered(&dbc").expect("找不到去重标记");
        assert!(delivered_at > send_at, "去重标记必须在发送成功之后");
    }
}
