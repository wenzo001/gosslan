// 职责边界：
// - 外部应用设备认证命令层（Phase 2）：深链处理、确认/拒绝、授权清单/撤销。
// - 协议核心在 crate::device_auth；RP 绑定 CRUD 在 crate::db（db/device_auth.rs）。
// ---------------- 外部应用设备认证（2026-11-13，Phase 2） ----------------
//
// Gosslan 是本地设备确认器，不是中心账号方。安全边界（设计文档 §6）：
// - 来源/端点只信 HTTPS 同源 metadata；reqwest 用 Policy::none() **不跟随任何重定向**。
// - 待确认事务内存态、cap 4、过期清除 + 本地 TTL 兜底、复合键 + 代际（#8）；批准与拒绝都
//   **RP 回写 2xx 后**才消费（失败可重试，#1），同一 RP 的多个批准排队依次处理；满载拒新事务
//   不淘汰；拒绝以 `rp_notified` 区分本机已拒绝 / RP 已收到拒绝。
// - RP 私钥的生成/编码/签名都收在 `crypto::RpKey` 能力封装内（#3，INV-P18 延伸）：命令层与
//   协议层只拿公钥面与能力，落库导出只许持久化那一家（db/device_auth.rs）；命令返回值/事件
//   只含公钥面与断言结果，绝不带私钥。
// - 本流程不触好友/传输/身份锚点。

use crate::device_auth as da;
use crate::error_codes;
// 跨域依赖走 `use` 而不是 `crate::db::…` 内联：领域依赖守门只看得见 use 形式，
// 内联全路径会变成「判据看不见的耦合」（该守门有棘轮，不许调大）。
use crate::db::{get_recent_incoming_message_meta, list_friends, list_groups};
use std::future::Future;
use std::sync::atomic::Ordering;

/// 同时待确认事务上限（设计文档 §5：后台只保留有限个）。
const MAX_PENDING_DEVICE_AUTH: usize = 4;
/// RP JSON 响应字节上限（流式累计，防无 Content-Length 的超大响应撑爆内存）。
const MAX_RP_JSON_BYTES: usize = 64 * 1024;
/// RP 网络请求超时。
const RP_TIMEOUT_SECS: u64 = 10;
/// 撤销通知的超时：比常规 RP 请求更短 —— 用户在设置页点「撤销」时等 10 秒是不可接受的，
/// 而撤销**本地已经生效**，通知只是锦上添花，宁可快失败也别拖住界面。
const REVOKE_NOTIFY_TIMEOUT_SECS: u64 = 5;
/// 单次交付携带的消息元事件条数上限。
///
/// 交付是「用户当场拉一次」，不是全量导出 ⇒ 给一个明确上限，
/// 免得一个很长的历史把回写体撑大（回写体有 64KiB 上限的兄弟：MAX_RP_JSON_BYTES 是响应侧）。
const DELIVERY_EVENT_LIMIT: i64 = 50;

// 错误码统一登记在 `error_codes.rs`：那张表由 `src/utils/errors.test.ts` 与前端
// `CODE_RULES` 双向对账，写在本地的私有常量对那条判据不可见，前端也就无法翻成人话。

/// RP 专用 HTTPS 客户端：**不跟随重定向**（防跨域凭据转发 / open redirect / SSRF）。
fn rp_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(RP_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("网络初始化失败：{e}")))
}

/// 把 reqwest 的底层错误归成**可操作**的引导文案（纯函数，可单测）。
///
/// 为什么要分类：生产内网自签证书场景下，用户只看到「授权链接处理失败」这种笼统提示，
/// 无法自查是「证书没装信任库」「域名 host 没解析」「RP 没开机」还是「重定向被拒」。
/// 分类后把引导语 + 原始错误串一起回报（原始串仍带错误码，进日志/console）。
fn describe_rp_network_error(e: &reqwest::Error) -> String {
    rp_network_error_hint(e.is_connect(), e.is_timeout(), &e.to_string())
}

/// 分类核心（**纯函数**，可单测）：按 reqwest 的 `is_connect` / `is_timeout` 与错误串分类。
fn rp_network_error_hint(is_connect: bool, is_timeout: bool, raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let hint = if is_connect {
        "无法连接 RP 服务（检查域名/host 解析、服务是否启动、HTTPS 端口）"
    } else if is_timeout {
        "连接 RP 服务超时（检查网络与防火墙）"
    } else if lower.contains("certificate") || lower.contains("invalid peer") || lower.contains("unknownissuer") {
        "RP 的 TLS 证书不被信任（内网自签证书须把签发 CA 装入系统信任库，且证书 SAN 覆盖实际访问域名）"
    } else {
        "网络请求失败（检查网络与 RP 服务状态）"
    };
    format!("{hint}；底层：{raw}")
}

/// 流式拉取并解析 JSON（累计到上限即中止，与 external_links 导入同口径）。
async fn fetch_rp_json<T: serde::de::DeserializeOwned>(client: &reqwest::Client, url: &str) -> Result<T, String> {
    let mut resp = client.get(url).send().await
        .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("拉取失败：{}", describe_rp_network_error(&e))))?;
    if !resp.status().is_success() {
        // Policy::none() 下 3xx 也走这里 ⇒ 不跟随跨域跳转，直接拒。
        return Err(error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("RP 返回 HTTP {}", resp.status())));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await
        .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("读取失败：{e}")))? {
        if bytes.len() + chunk.len() > MAX_RP_JSON_BYTES {
            return Err(error_codes::coded(error_codes::DEVICE_AUTH_BAD_METADATA, "RP 响应超过大小上限"));
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| error_codes::coded(error_codes::DEVICE_AUTH_BAD_METADATA, "RP 响应不是合法 JSON"))
}

/// 构造 decision 回写请求（**纯函数，不发送**），便于单测校验 `Idempotency-Key` 头。
/// 生产回写与测试校验共用这一处构造，避免「测试构造一套、实际发另一套」。
fn decision_request(
    client: &reqwest::Client,
    url: &str,
    body: &serde_json::Value,
    idempotency_key: &str,
) -> Result<reqwest::Request, String> {
    // reqwest 未开 json feature：手动序列化 + 显式 Content-Type（不引入新依赖特性）。
    client.post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header("Idempotency-Key", idempotency_key)
        .body(body.to_string())
        .build()
        .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("构造回写请求失败：{e}")))
}

/// 回写 decision（approve/deny）到 RP。非 2xx 视为失败。
///
/// `idempotency_key` 作为 `Idempotency-Key` 请求头随每次回写发送，且跨重试**恒定不变**：
/// RP 据此把同一决策的网络重试合并成一次（不重复登记公钥 / 建会话），不再只靠 RP 自己
/// 猜幂等（就绪度审计 §4 idempotency key）。值就是该事务断言里的 `jti`。
/// `client.execute` 与 `RequestBuilder::send` 走同一条 `execute_request`，仍套用
/// `Policy::none()` 的不跟随重定向与超时配置。
async fn post_decision(
    client: &reqwest::Client,
    url: &str,
    body: &serde_json::Value,
    idempotency_key: &str,
) -> Result<(), String> {
    let req = decision_request(client, url, body, idempotency_key)?;
    let resp = client.execute(req).await
        .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("回写失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("RP 回写返回 HTTP {}", resp.status())));
    }
    Ok(())
}

/// 撤销请求构造器（与 decision 同形：JSON body + `Idempotency-Key`）。
fn revoke_request(
    client: &reqwest::Client,
    url: &str,
    body: &serde_json::Value,
    idempotency_key: &str,
) -> Result<reqwest::Request, String> {
    client
        .post(url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header("Idempotency-Key", idempotency_key)
        .body(body.to_string())
        .build()
        .map_err(|e| {
            error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("构造撤销请求失败：{e}"))
        })
}

/// 撤销结果：**本地撤销**与**RP 是否收到通知**是两件事，UI 必须分开说。
#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceAuthRevokeOutcome {
    /// 本地是否置成了撤销态（false = 原本就没有这条绑定）。
    pub revoked: bool,
    /// RP 是否确认收到撤销通知（false = 没提供端点 / 网络失败 / 非 2xx）。
    pub rp_notified: bool,
}

/// 撤销通知的请求体（**纯函数**，便于单测钉住形状）。
///
/// 只回身份与公钥指纹：**不回 seed，也不回断言** —— 撤销不需要证明"我是私钥持有者"，
/// 而回 seed 等于把私钥又发了一次出去（哪怕是发给 RP）。
fn revoke_notify_body(client_id: &str, kid: &str) -> serde_json::Value {
    json!({ "client_id": client_id, "kid": kid })
}

/// 从已校验的 metadata 里取撤销端点。
///
/// `None` = 该 RP 没提供 ⇒ 客户端只做本地撤销（与旧行为一致，不是失败）。
/// 非空但不合规的情况已在 `validate_metadata` 里拒掉了（跨域 / 非 HTTPS）。
fn revocation_endpoint_of(meta: &da::RpMetadata) -> Option<&str> {
    let e = meta.revocation_endpoint.trim();
    if e.is_empty() {
        None
    } else {
        Some(e)
    }
}

/// 撤销编排：**本地状态**与**通知状态**是两件事，分开表达。
///
/// 通知做成可注入的闭包，是为了让「通知失败绝不影响本地撤销」这条语义能被单测钉住：
/// 真连一个 HTTPS 端点需要受信证书（mock 的自签证书过不了校验），而生产代码里
/// 放行无效证书是绝不能做的折衷。
///
/// `revoked` = 撤销**之后**本机这条绑定是不是撤销态（含"本来就已经是撤销态"）。
/// 通知是否要发，由调用方决定（有没有 kid 可报），本函数只负责如实汇报结果。
async fn revoke_with_notify<F, Fut>(revoked: bool, notify: F) -> DeviceAuthRevokeOutcome
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let rp_notified = notify().await;
    DeviceAuthRevokeOutcome {
        revoked,
        rp_notified,
    }
}

/// 尽力通知 RP 撤销：**任何失败都只回 false，不阻断本地撤销**（本地已经生效了）。
async fn notify_rp_revoke(rp_origin: &str, client_id: &str, kid: &str) -> bool {
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(REVOKE_NOTIFY_TIMEOUT_SECS))
        .redirect(reqwest::redirect::Policy::none())
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[device-auth] code={} 撤销通知网络初始化失败：{e}", error_codes::DEVICE_AUTH_NETWORK);
            return false;
        }
    };
    let meta_url = format!("{rp_origin}/.well-known/gosslan-device-auth");
    let meta: da::RpMetadata = match fetch_rp_json(&client, &meta_url).await {
        Ok(m) => m,
        Err(e) => {
            eprintln!("[device-auth] code={} 撤销通知拉取 metadata 失败：{e}", error_codes::DEVICE_AUTH_NETWORK);
            return false;
        }
    };
    if let Err(e) = da::validate_metadata(&meta, rp_origin) {
        eprintln!("[device-auth] code={} 撤销通知 metadata 校验失败：{e}", error_codes::DEVICE_AUTH_BAD_METADATA);
        return false;
    }
    let endpoint = match revocation_endpoint_of(&meta) {
        Some(e) => e.to_string(),
        None => {
            // 该 RP 没提供端点：不是失败，只是"没法通知"，与旧行为一致。
            return false;
        }
    };
    let idem = da::revoke_idempotency_key(rp_origin, client_id, kid);
    // 撤销通知必须报**本地绑定的 client_id**（本函数参数），不是 metadata 里的——RP 改了
    // metadata.client_id 时两者会不同，用错会让 RP 作废不到正确凭证、却回 rp_notified=true
    // （2026-11-20 审计修）。metadata 只用来取撤销端点（并校验同源）。
    let body = revoke_notify_body(client_id, kid);
    let req = match revoke_request(&client, &endpoint, &body, &idem) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[device-auth] code={} 撤销通知构造失败：{e}", error_codes::DEVICE_AUTH_NETWORK);
            return false;
        }
    };
    match client.execute(req).await {
        Ok(resp) if resp.status().is_success() => true,
        Ok(resp) => {
            eprintln!(
                "[device-auth] code={} 撤销通知被拒绝：HTTP {}",
                error_codes::DEVICE_AUTH_NETWORK,
                resp.status()
            );
            false
        }
        Err(e) => {
            eprintln!("[device-auth] code={} 撤销通知失败：{e}", error_codes::DEVICE_AUTH_NETWORK);
            false
        }
    }
}

/// 内部行 → 前端清单条目（**只公钥面**，丢弃 secret_key，INV-P18）。
fn binding_to_info(b: &crate::db::RpBindingRow) -> da::RpBindingInfo {
    let scopes = serde_json::from_str::<Vec<String>>(&b.scopes).unwrap_or_default();
    da::RpBindingInfo {
        rp_origin: b.rp_origin.clone(),
        client_id: b.client_id.clone(),
        display_name: b.display_name.clone(),
        kid: b.kid.clone(),
        public_key: b.public_key.clone(),
        pairwise_subject: b.pairwise_subject.clone(),
        scopes,
        status: b.status.clone(),
        created_at: b.created_at,
        last_used_at: b.last_used_at,
        revoked_at: b.revoked_at,
    }
}

/// 读/建绑定并签断言（**非命令 helper**：私钥在此本地解码使用，命令体只拿回断言串）。
///
/// 返回 (assertion, 公钥面清单条目, 批准 claims)。link 首绑生成 RP 专属密钥；已有 active
/// 绑定幂等复用；撤销态绑定不许静默覆盖（须先在 RP 解绑）。authenticate 必须有 active 绑定。
fn prepare_assertion(
    conn: &rusqlite::Connection,
    pending: &da::PendingDeviceAuth,
    allow_nickname: bool,
    now_ms: i64,
    my_device_id: &str,
    allowed_scopes: &[String],
) -> Result<(String, da::RpBindingInfo, serde_json::Value, Option<serde_json::Value>), String> {
    let meta = &pending.meta;
    let req = &pending.request;
    let origin = &pending.rp_origin;
    let existing = crate::db::get_binding(conn, origin, &meta.client_id)
        .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("读取绑定失败：{e}")))?;

    // 首绑（本机从未与这个 RP 建立绑定）：生成 RP 专属密钥 + 稳定 pairwise subject 并落库。
    // 2026-11-19 产品决策：先登录后绑定 —— authenticate/sync 无绑定时也走这里，不再报
    // NO_BINDING。第三方拿到断言里的稳定 subject：有账号则按 subject 登录，没账号则用
    // subject（+ 用户批准的昵称）快速注册。subject 每 RP 独立且稳定，重复调用幂等复用。
    //
    // ⚠️ 安全边界（不可破）：
    // - 只处理 `existing == None`（从没绑过）。**撤销态 / 中间态仍走各自分支报错**，撤销不会
    //   被"自动重绑"悄悄绕过（否则撤销形同虚设）。
    // - subject 是**稳定身份主键**，第三方必须用它关联账号；昵称只是可选展示字段，绝不能
    //   用来匹配已有账号（否则任何人改个昵称就能冒充他人登录）。见接入指南。
    let first_bind = || -> Result<crate::db::RpBindingRow, String> {
        // 私钥的生成/编码/落库都在 crypto 能力封装 + 持久化路径内（#3）：
        // 命令层只拿公钥面（public_b64/kid/subject）与能力 `key`，绝不触碰 secret 字节。
        let (key, public_b64, kid, subject) = da::generate_rp_key();
        // 这个字段对外是 RpBindingInfo.scopes（授权范围），必须存 requested_scopes。
        // 过去误存 requested_claims（device_subject 等），前端清单里显示的"scopes"名实不符
        // （2026-11-20 审计修）。allowlist 的 claims 从 metadata 现取，不依赖这里。
        let scopes = serde_json::to_string(&req.requested_scopes).unwrap_or_else(|_| "[]".into());
        crate::db::insert_rp_binding(
            conn, origin, &meta.client_id, &meta.display_name,
            &key, public_b64, kid, subject, scopes, now_ms,
        )
        .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("写入绑定失败：{e}")))
    };

    let row = match (req.action.as_str(), existing) {
        ("link", Some(b)) if b.status == "revoked" => {
            return Err(error_codes::coded(error_codes::DEVICE_AUTH_BINDING_EXISTS, "该应用已有撤销态绑定，须先在其账号页解绑再重新绑定"));
        }
        // 已有绑定（active / pending_registration / registration_failed）一律复用同一密钥，
        // 不重复 insert。首绑分叉修复后：回写失败落 registration_failed 的重试、以及幂等
        // 重绑都走这里，签名后由回写结果再决定激活（见 activate_binding）。
        ("link", Some(b)) => b,
        ("link", None) => first_bind()?,
        ("authenticate", Some(b)) if b.status == "active" => {
            crate::db::touch_last_used(conn, origin, &meta.client_id, now_ms)
                .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("更新绑定失败：{e}")))?;
            b
        }
        // 登记失败（RP 回写网络失败）后可复用密钥重试（2026-11-20 审计修）：首绑回写失败落
        // registration_failed 后，用户点重试必须能重新签名回写，否则被 NO_BINDING 永久锁死。
        // 但 pending_registration（RP 还没回写激活）仍拒绝 —— 未登记的绑定不能拿来登录，
        // 否则撤销/登记语义被绕过（保留原安全边界，见 authenticate_rejects_pending_registration_binding）。
        ("authenticate", Some(b)) if b.status == "registration_failed" => b,
        ("authenticate", Some(b)) if b.status == "pending_registration" => {
            return Err(error_codes::coded(error_codes::DEVICE_AUTH_NO_BINDING, "绑定尚未完成 RP 登记，请重新绑定或重试"));
        }
        ("authenticate", Some(_)) => {
            return Err(error_codes::coded(error_codes::DEVICE_AUTH_BINDING_REVOKED, "绑定已撤销，请重新绑定"));
        }
        // 先登录后绑定：从没绑过也允许 authenticate，自动生成 RP 专属密钥 + 稳定 subject。
        // 第三方据此登录（有账号按 subject 找）或快速注册（无账号按 subject 建号）。
        ("authenticate", None) => first_bind()?,
        // `sync` = 申请一次数据交付。与 authenticate 同一套：无绑定也自动首绑（先登录后绑定），
        // 复用同一把密钥签断言与交付数据。
        ("sync", Some(b)) if b.status == "active" => {
            crate::db::touch_last_used(conn, origin, &meta.client_id, now_ms)
                .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("更新绑定失败：{e}")))?;
            b
        }
        // 同上：只有 registration_failed 可复用重试；pending_registration 仍拒绝。
        ("sync", Some(b)) if b.status == "registration_failed" => b,
        ("sync", Some(b)) if b.status == "pending_registration" => {
            return Err(error_codes::coded(error_codes::DEVICE_AUTH_NO_BINDING, "绑定尚未完成 RP 登记，请重新绑定或重试"));
        }
        ("sync", Some(_)) => {
            return Err(error_codes::coded(error_codes::DEVICE_AUTH_BINDING_REVOKED, "绑定已撤销，请重新绑定"));
        }
        ("sync", None) => first_bind()?,
        _ => return Err(error_codes::coded(error_codes::DEVICE_AUTH_UNSUPPORTED, "不支持的动作")),
    };

    // jti = 事务幂等键：重试复用同一个值，不每次换新（见 sign_assertion / post_decision）。
    let assertion = da::sign_with_binding(
        &row.secret_key, &row.kid, &row.pairwise_subject, meta, req, now_ms / 1000,
        &pending.idempotency_key,
    )?;

    // 批准 claims：subject/公钥恒在断言里；昵称仅用户主动允许且 RP 请求时才共享。
    let mut claims = serde_json::Map::new();
    if allow_nickname && req.requested_claims.iter().any(|c| c == "nickname") {
        if let Some(nick) = crate::db::get_setting(conn, "nickname") {
            claims.insert("nickname".into(), json!(nick));
        }
    }
    // 交付数据：**只在 sync 动作且用户实际勾选了 scope 时才有**。
    // 三重收窄：请求了什么 ∩ 用户允许了什么 ∩ allowlist 里的 ⇒ 少一项都不交付。
    let data = if req.action == "sync" {
        Some(build_delivery_data(
            conn,
            &req.requested_scopes,
            allowed_scopes,
            my_device_id,
            &row.pairwise_subject,
        )?)
    } else {
        None
    };
    Ok((assertion, binding_to_info(&row), serde_json::Value::Object(claims), data))
}

/// 组装交付数据（**只含被请求且被允许的 scope 对应的键**）。
///
/// 三条硬约束：
/// ① **没有请求就没有键** —— 不是「键在、值为空」。RP 侧按存在性判断要不要读。
/// ② **正文永远不在**（裁决 2026-11-15）：事件只给 conv/sender/kind/ts/seq。
/// ③ **好友只给 device_id + 昵称**：公钥、在线态等都不给（最小披露）。
fn build_delivery_data(
    conn: &rusqlite::Connection,
    requested_scopes: &[String],
    allowed_scopes: &[String],
    my_device_id: &str,
    subject: &str,
) -> Result<serde_json::Value, String> {
    let granted: Vec<&str> = requested_scopes
        .iter()
        .filter(|sc| allowed_scopes.iter().any(|a| a == *sc))
        .map(|s| s.as_str())
        .collect();

    let mut data = serde_json::Map::new();
    data.insert("subject".into(), serde_json::json!(subject));

    if granted.contains(&"friends.read") {
        let rows = list_friends(conn)
            .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("读取好友失败：{e}")))?;
        let friends: Vec<serde_json::Value> = rows
            .iter()
            .map(|f| serde_json::json!({ "device_id": f.device_id, "nickname": f.nickname }))
            .collect();
        data.insert("friends".into(), serde_json::Value::Array(friends));
    }
    if granted.contains(&"events.metadata") {
        let rows = get_recent_incoming_message_meta(conn, my_device_id, DELIVERY_EVENT_LIMIT)
            .map_err(|e| {
                error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("读取消息元事件失败：{e}"))
            })?;
        let events: Vec<serde_json::Value> = rows
            .iter()
            .map(|m| {
                serde_json::json!({
                    "conv_id": m.conv_id,
                    "sender_id": m.sender_id,
                    "kind": m.kind,
                    "ts": m.ts,
                    "seq": m.seq,
                    // 通知性两位：@ 了我 / 会弹通知。**仍不含正文**。
                    "mentions_me": m.mentions_me,
                    "notifies": m.notifies,
                })
            })
            .collect();
        data.insert("events".into(), serde_json::Value::Array(events));
    }
    if granted.contains(&"groups.read") {
        // 群列表（用户 2026-11-15「群列表 要开」）：**只有 id / 群名 / 成员数**。
        //
        // 刻意**不给**的：成员明细（= 好友集合的子集，已由 friends.read 单独授权 ⇒
        // 这里再给一遍就是「一个 scope 偷渡另一个 scope 的内容」）、群密钥、任何消息正文。
        let rows = list_groups(conn)
            .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("读取群列表失败：{e}")))?;
        let groups: Vec<serde_json::Value> = rows
            .iter()
            .map(|g| {
                serde_json::json!({
                    "group_id": g.id,
                    "name": g.name,
                    "member_count": g.members.len(),
                })
            })
            .collect();
        data.insert("groups".into(), serde_json::Value::Array(groups));
    }
    Ok(serde_json::Value::Object(data))
}

/// 处理授权深链：解析 → 拉 metadata/请求 → 校验 → 存待确认 → 唤起主窗并 emit 确认页数据。
#[tauri::command(async)]
pub async fn device_auth_handle_link(
    state: State<'_, Arc<crate::state::AppState>>,
    url: String,
) -> Result<da::DeviceAuthPrompt, String> {
    handle_device_auth_link(&state.inner().app, url).await
}

/// 深链回调 / 冷启动用：spawn 处理，失败留痕（不阻断启动/前台）。
///
/// 唯一的调用点都在 `lib.rs` 的 `#[cfg(desktop)]` 里（单实例转发 / `on_open_url` / 冷启动
/// argv）⇒ 移动端暂时没人调。**保留入口而不是 cfg 掉**：移动端链接交接是下一阶段要接的
/// 骨架（契约文档 §6/§10），到那天由插件的 mobile 回调调它，而不是重新写一份。
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn spawn_device_auth_link(app: tauri::AppHandle, url: String) {
    tauri::async_runtime::spawn(async move {
        if let Err(e) = handle_device_auth_link(&app, url).await {
            eprintln!("[device-auth] 深链处理失败：{e}");
        }
    });
}

/// 从启动参数里挑出授权深链（冷启动唤起）；认 gosslan:// 与 http(s) app link 形态。
/// 解析合法性留给 `handle_device_auth_link`（这里只做粗筛，避免把普通启动参数当深链）。
/// 2026-11-20 审计修：解析层已支持 http（用户要的内网 IP:端口 / localhost 接入），但粗筛
/// 过去只认 https ⇒ 应用没运行时点 http 授权链接冷启动会漏掉。http 同样用 `/authorize/`
/// 路径限定，不会把普通 http 参数误当深链。
#[cfg_attr(not(desktop), allow(dead_code))]
pub fn authorize_link_from_args(args: &[String]) -> Option<String> {
    args.iter().skip(1).find(|a| {
        a.starts_with("gosslan://authorize/")
            || ((a.starts_with("https://") || a.starts_with("http://")) && a.contains("/authorize/"))
    }).cloned()
}

/// 深链入口核心逻辑（命令 / 深链回调 / 冷启动共用）。从 AppHandle 取状态。
pub async fn handle_device_auth_link(app: &tauri::AppHandle, url: String) -> Result<da::DeviceAuthPrompt, String> {
    let s = app.state::<Arc<crate::state::AppState>>().inner().clone();
    let link = da::parse_authorize_link(&url)?;
    let client = rp_client()?;

    let meta_url = format!("{}/.well-known/gosslan-device-auth", link.rp_origin);
    let meta: da::RpMetadata = fetch_rp_json(&client, &meta_url).await?;
    da::validate_metadata(&meta, &link.rp_origin)?;

    let req_url = meta.request_endpoint.replace("{request_id}", &link.request_ref);
    let req: da::RpRequest = fetch_rp_json(&client, &req_url).await?;
    if req.request_id != link.request_ref {
        return Err(error_codes::coded(error_codes::DEVICE_AUTH_BAD_REQUEST, "request_id 与链接引用不一致"));
    }
    let now_ms = crate::db::now_ms();
    // 本地 TTL 兜底：取 RP expires_at 与「插入后固定上限」的较早者。
    let expires_at_ms = da::clamp_pending_expiry(da::validate_request(&req, &meta, now_ms)?, now_ms);

    let generation = s.device_auth_generation.fetch_add(1, Ordering::Relaxed) + 1;
    let key = da::pending_key(&link.rp_origin, &meta.client_id, &req.request_id);
    // 同一个 RP 上次是否允许共享昵称（记忆）：确认页开关默认值用。
    // 读失败折叠成 false（= 首次语义「不共享昵称」，用户可改）。
    let remembered_nickname = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        crate::db::load_nickname_memory(&dbc, &link.rp_origin).unwrap_or(false)
    };
    // 幂等键（jti）：**跨重启复用**（D1「jti 持久化重试复用」）。
    // 为什么必须落库：应用在用户点「同意」之前被关掉/重启过的话，用户重新点同一个链接时
    // 若新生成了 jti，RP 侧会看到**两笔不同的决策**（断言的 jti 变了 ⇒ 一次性消费那条链
    // 当成第二笔事务）。所以这里先查库里记住的那个；没有才新建，并立刻记住。
    // ⚠️ 读失败**上抛**（不折叠成「没有」）：读不到就没法保证「重试是同一笔」，
    // 与「读失败 ≠ 没这条」同口径（B1-F7）。
    let idempotency_key = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        match crate::db::load_pending_idempotency(&dbc, &key, now_ms) {
            Ok(Some(k)) => k,
            Ok(None) => {
                let fresh = uuid::Uuid::new_v4().to_string();
                crate::db::save_pending_idempotency(&dbc, &key, &fresh, expires_at_ms)
                    .map_err(|e| {
                        error_codes::coded(
                            error_codes::DEVICE_AUTH_NETWORK,
                            format!("记住本次事务的幂等键失败：{e}"),
                        )
                    })?;
                fresh
            }
            Err(e) => {
                return Err(error_codes::coded(
                    error_codes::DEVICE_AUTH_NETWORK,
                    format!("读取上次事务的幂等键失败：{e}"),
                ))
            }
        }
    };
    // 快捷授权要用请求范围做「是否 ⊆ 上次授权」的判定；req/meta 马上被 move 进 pending，先拷。
    let requested_scopes = req.requested_scopes.clone();
    let request_id_owned = req.request_id.clone();
    let client_id_owned = meta.client_id.clone();
    let rp_origin_owned = link.rp_origin.clone();
    let pending = da::PendingDeviceAuth {
        meta,
        request: req,
        rp_origin: link.rp_origin,
        expires_at_ms,
        generation,
        remembered_nickname,
        // 每个事务生成一次（重启后复用同一个值）：prepare 的 jti 与 post 的 Idempotency-Key
        // 都读它 —— 见上面那段说明。
        idempotency_key,
    };
    // 重复深链去重：同一 key 已有一条 live 的同事务待确认项 ⇒ 只刷新窗口、不重复 emit，
    // 保住前端用户正在修改的勾选（见 is_duplicate_live_pending 注释）。
    // 不同 request_id = 真正的新登录，照常替换 + emit。
    //
    // duplicate 时返回**map 里现存那条**的 prompt（与后续 approve 同源）；只有真正新事务
    // 才用刚拉到的 pending 生成 prompt。这样 emit 出去的与 approve 读到的永远同一份。
    let fresh_prompt = pending.prompt();
    let (emit, prompt) = {
        let mut map = s.device_auth_pending.lock().unwrap_or_else(|e| e.into_inner());
        let duplicate = map
            .get(&key)
            .is_some_and(|existing| is_duplicate_live_pending(existing, &pending, now_ms));
        if duplicate {
            (false, map.get(&key).map(|p| p.prompt()).unwrap_or_else(|| fresh_prompt.clone()))
        } else {
            // 满载返回明确错误（不淘汰、不顶掉已有确认页）；返回 Err 时下面的 emit 不执行。
            admit_pending(&mut map, key, pending, now_ms, MAX_PENDING_DEVICE_AUTH)?;
            (true, fresh_prompt)
        }
    };
    // ===== 快捷授权（2026-11-23）：同设备同 RP 24h 内批准过且范围没变大 ⇒ 自动批准 =====
    //
    // 用户诉求：同一应用短期内再次授权不要每次都点确认。裁决是纯函数（quick_auth_verdict），
    // 走的批准路径与用户手点**同一个家**（approve_device_auth_core）——台账/幂等/绑定激活
    // 一字不差。失败（RP 没起来等）⇒ 回退确认页，绝不静默吞。
    // ⚠️ 自动路径**不弹确认窗、不抢焦点**（用户可能正在别的应用里操作），只发一条 toast；
    // 也不再 emit device-auth-request（prompt.auto_approved=true 让粘贴入口那条链路同样不弹）。
    let auto_verdict = if emit {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        match crate::db::get_binding(&dbc, &rp_origin_owned, &client_id_owned) {
            Ok(binding) => {
                let granted = binding
                    .as_ref()
                    .and_then(|b| serde_json::from_str::<Vec<String>>(&b.scopes).ok())
                    .unwrap_or_default();
                Some(da::quick_auth_verdict(
                    binding.as_ref().map(|b| b.status.as_str()),
                    &granted,
                    &requested_scopes,
                    binding.as_ref().and_then(|b| b.last_used_at),
                    now_ms,
                ))
            }
            // 读失败 ⇒ 按确认页处理（授权裁决宁保守，**不折叠成自动批准**），但具名留痕。
            Err(e) => {
                eprintln!("[device-auth] code=DEVICE_AUTH_QUICK_VERDICT_READ_FAILED 读绑定失败，回退确认页：{e}");
                None
            }
        }
    } else {
        None
    };
    if emit && auto_verdict == Some(da::QuickAuthVerdict::Auto) {
        // granted 范围用绑定的（自动批准交付的就是上次批的那份）。
        let granted = {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            match crate::db::get_binding(&dbc, &rp_origin_owned, &client_id_owned) {
                Ok(Some(b)) => serde_json::from_str::<Vec<String>>(&b.scopes).unwrap_or_default(),
                Ok(None) => Vec::new(),
                Err(e) => {
                    eprintln!("[device-auth] code=DEVICE_AUTH_QUICK_GRANT_READ_FAILED 批准时读绑定失败：{e}");
                    Vec::new()
                }
            }
        };
        match approve_device_auth_core(
            s.clone(),
            rp_origin_owned.clone(),
            client_id_owned.clone(),
            request_id_owned.clone(),
            remembered_nickname,
            granted,
        )
        .await
        {
            Ok(outcome) => {
                // 自动批准不抢焦点：主窗还在时只 emit toast；只有它已被关窗回收（不存在）
                // 才重建并把 toast 暂存给前端就绪后补发（新建 WebView 会丢实时事件）。
                #[cfg(desktop)]
                {
                    let window_missing = s
                        .app
                        .get_webview_window(crate::tray::MAIN_WINDOW_LABEL)
                        .is_none();
                    if window_missing && crate::tray::show_main_window(&s.app) {
                        crate::pending_ui::queue_device_auth_auto_approved(
                            &outcome.display_name,
                            &outcome.rp_origin,
                        );
                    } else {
                        let _ = s.app.emit(
                            "device-auth-auto-approved",
                            &serde_json::json!({
                                "display_name": outcome.display_name,
                                "rp_origin": outcome.rp_origin,
                            }),
                        );
                    }
                }
                #[cfg(not(desktop))]
                {
                    if let Some(w) = s.app.get_webview_window(crate::WINDOW_MAIN) {
                        let _ = w.show();
                        let _ = w.set_focus();
                    }
                    let _ = s.app.emit(
                        "device-auth-auto-approved",
                        &serde_json::json!({
                            "display_name": outcome.display_name,
                            "rp_origin": outcome.rp_origin,
                        }),
                    );
                }
                // 返回值只被「粘贴入口」的 store.handleLink 用；auto_approved=true 让它不 setPending。
                let mut p = prompt;
                p.auto_approved = true;
                return Ok(p);
            }
            Err(e) => {
                // 自动批准失败（RP 离线等）⇒ 回退确认页，让用户手点（可重试可见）。
                eprintln!("[device-auth] code=DEVICE_AUTH_QUICK_APPROVE_FAILED 自动批准失败，回退确认页：{e}");
            }
        }
    }
    // 关窗进托盘后主窗口可能已被回收（整棵 WebView 退出）：show_main_window 会把主窗重建，
    // 重建期间事件会丢 ⇒ 确认页挂载时用 `device_auth_get_any_pending` 补拉这条已入队事务。
    #[cfg(desktop)]
    crate::tray::show_main_window(&s.app);
    #[cfg(not(desktop))]
    if let Some(w) = s.app.get_webview_window(crate::WINDOW_MAIN) {
        let _ = w.show();
        let _ = w.set_focus();
    }
    if emit {
        let _ = s.app.emit("device-auth-request", &prompt);
    }
    Ok(prompt)
}


/// 重复深链判定（**纯函数**，可单测）：同 key 已有一条未过期、同 request_id 的待确认事务
/// ⇒ 视为系统/浏览器重试，**不再重复 emit**。
///
/// 为什么要去重：`handle_device_auth_link` 每收到一次深链都会 emit `device-auth-request`，
/// 而前端确认页每次收到事件都把昵称开关与 scope 勾选重置为服务端默认值。若同一笔事务因
/// 重试到达两次，用户正在修改的勾选会被静默清掉 —— 这就是「授权页异常重复展示」。
/// 代际守卫只防异步回填复活旧事务，不防重复 emit，故在 emit 这一层单独去重。
///
/// 边界：不同 request_id（真正的第二次登录）**不算重复**，照常 emit 新确认页。
fn is_duplicate_live_pending(
    existing: &da::PendingDeviceAuth,
    incoming: &da::PendingDeviceAuth,
    now_ms: i64,
) -> bool {
    existing.expires_at_ms > now_ms
        && existing.request.request_id == incoming.request.request_id
        && existing.rp_origin == incoming.rp_origin
        && existing.meta.client_id == incoming.meta.client_id
}

/// 取（或建）同一 RP 的排队锁（#1）：同 RP 的多个批准依次处理，不同 RP 并行。
fn rp_queue_lock(
    locks: &std::sync::Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    queue_key: &str,
) -> Arc<tokio::sync::Mutex<()>> {
    locks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(queue_key.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// 待确认队列**准入**（纯逻辑，便于单测）：先惰性清理过期项，再判断能否接纳新事务。
///
/// 满载时**拒绝新事务并留 `code=` 日志**，绝不静默淘汰最老一条 —— 旧写法会把用户正在看的
/// 确认页顶掉，且没有任何反馈（就绪度审计 §3.3 队列边界）。同键重插（同一事务重新发起）
/// 不占新槽位，始终允许：它只替换，不把别的事务挤出去。
fn admit_pending(
    map: &mut std::collections::HashMap<String, da::PendingDeviceAuth>,
    key: String,
    pending: da::PendingDeviceAuth,
    now_ms: i64,
    max: usize,
) -> Result<(), String> {
    map.retain(|_, p| p.expires_at_ms > now_ms);
    if !map.contains_key(&key) && map.len() >= max {
        let err = error_codes::coded(error_codes::DEVICE_AUTH_BUSY, "暂不能处理，请稍后重试（待确认事务已达上限）");
        eprintln!("[device-auth] {err}");
        return Err(err);
    }
    map.insert(key, pending);
    Ok(())
}

/// 读取待确认事务并**在读取时清理到明确终态**：过期项直接移除（不再无限期挂内存），
/// 返回该键当前有效的事务克隆，不消费。缺失/过期分别给明确错误码（就绪度审计 §4 最大 TTL）。
///
/// `missing_code` 由调用方给：批准/拒绝路径沿用 `DEVICE_AUTH_REPLAYED`，确认页拉取沿用
/// `DEVICE_AUTH_NOT_FOUND`，保持既有语义。
fn read_live_pending(
    map: &std::sync::Mutex<std::collections::HashMap<String, da::PendingDeviceAuth>>,
    key: &str,
    now_ms: i64,
    missing_code: &'static str,
    missing_msg: &str,
) -> Result<da::PendingDeviceAuth, String> {
    let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
    if map.get(key).is_some_and(|p| p.expires_at_ms <= now_ms) {
        map.remove(key);
        return Err(error_codes::coded(error_codes::DEVICE_AUTH_EXPIRED, "事务已过期"));
    }
    map.get(key)
        .cloned()
        .ok_or_else(|| error_codes::coded(missing_code, missing_msg))
}

/// 批准编排收尾：按 RP 回写结果迁移首绑状态。整笔成功（内含 post 2xx）才把「待登记」推进到
/// active；任何失败/超时落 registration_failed（保留同一密钥、可重试、不重复 insert）。
///
/// 为什么单独一步：DB 写要 `spawn_blocking`，且必须在 `run_approval` 给出最终结局之后，
/// 才能把「post 成功」和「active」严格绑定（就绪度审计 §3.2 目标不变式）。
async fn settle_binding_after_post(
    s: Arc<crate::state::AppState>,
    rp_origin: String,
    client_id: String,
    post_ok: bool,
) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let r = if post_ok {
            crate::db::activate_binding(&dbc, &rp_origin, &client_id)
        } else {
            crate::db::mark_registration_failed(&dbc, &rp_origin, &client_id)
        };
        r.map(|_| ()).map_err(|e| {
            error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("绑定状态迁移失败：{e}"))
        })
    })
    .await
    .map_err(|e| {
        error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("绑定状态迁移任务中断：{e}"))
    })?
}

/// 排队拿到锁后**复核**事务仍在且代际一致（#1/#8）：被消费/清数据/同键重插 ⇒ 放弃旧批准。
/// 只克隆不消费——消费要等 RP 回写 2xx 之后（见 `consume_pending_if`）。
fn recheck_pending(
    map: &std::sync::Mutex<std::collections::HashMap<String, da::PendingDeviceAuth>>,
    key: &str,
    generation: u64,
    now_ms: i64,
) -> Result<da::PendingDeviceAuth, String> {
    let map = map.lock().unwrap_or_else(|e| e.into_inner());
    let p = map.get(key).ok_or_else(|| {
        error_codes::coded(error_codes::DEVICE_AUTH_REPLAYED, "事务已消费或不存在")
    })?;
    if p.generation != generation {
        return Err(error_codes::coded(error_codes::DEVICE_AUTH_REPLAYED, "事务代际已变更"));
    }
    if p.expires_at_ms <= now_ms {
        return Err(error_codes::coded(error_codes::DEVICE_AUTH_EXPIRED, "事务已过期"));
    }
    Ok(p.clone())
}

/// RP 回写 2xx 后**才真正消费**事务（#1）：仅当键仍在且代际一致才移除（防误删新事务）。
/// 返回是否真的消费了一条。POST 失败时调用方不调它 ⇒ 事务保留可重试态。
fn consume_pending_if(
    map: &std::sync::Mutex<std::collections::HashMap<String, da::PendingDeviceAuth>>,
    key: &str,
    generation: u64,
) -> bool {
    let mut map = map.lock().unwrap_or_else(|e| e.into_inner());
    match map.get(key) {
        Some(p) if p.generation == generation => {
            map.remove(key);
            true
        }
        _ => false,
    }
}

/// 批准的可重试编排（#1）：排队 → 复核 → 签名(prepare) → 回写 RP(post) → **2xx 后才消费**。
/// prepare/post 注入为闭包，便于单测用桩替换签名与网络（不依赖 AppState/真实 RP）。
/// post 失败 ⇒ 直接返回 Err 且**不消费**事务（保留可重试态，不丢事务、不假授权）。
#[allow(clippy::too_many_arguments)] // 状态引用 + 注入的 prepare/post 闭包：打包成结构体反而把可单测的编排藏起来
async fn run_approval<PF, QF>(
    map: &std::sync::Mutex<std::collections::HashMap<String, da::PendingDeviceAuth>>,
    locks: &std::sync::Mutex<std::collections::HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    key: &str,
    generation: u64,
    queue_key: &str,
    now_ms: i64,
    prepare: impl FnOnce(da::PendingDeviceAuth) -> PF,
    post: impl FnOnce(serde_json::Value) -> QF,
) -> Result<(), String>
where
    PF: Future<Output = Result<serde_json::Value, String>>,
    QF: Future<Output = Result<(), String>>,
{
    let lock = rp_queue_lock(locks, queue_key);
    let _guard = lock.lock().await;
    let pending = recheck_pending(map, key, generation, now_ms)?;
    let body = prepare(pending).await?;
    post(body).await?;
    consume_pending_if(map, key, generation);
    Ok(())
}

/// 清数据时一并清掉设备认证待确认事务并推进代际（#8）：清库路径（`clear_all_data`）必须调它，
/// 否则清完数据后旧确认页/排队批准仍能复活已清事务。代际 +1 让任何在途批准对账失败。
pub fn clear_device_auth_pending(
    map: &std::sync::Mutex<std::collections::HashMap<String, da::PendingDeviceAuth>>,
    generation: &std::sync::atomic::AtomicU64,
) {
    map.lock().unwrap_or_else(|e| e.into_inner()).clear();
    generation.fetch_add(1, Ordering::Relaxed);
}

/// 取某条待确认事务的确认页数据（前端弹窗打开时拉一次）。复合键定位（#8）。
#[tauri::command(async)]
pub async fn device_auth_get_pending(
    state: State<'_, Arc<crate::state::AppState>>,
    rp_origin: String,
    client_id: String,
    request_id: String,
) -> Result<da::DeviceAuthPrompt, String> {
    let s = state.inner().clone();
    let key = da::pending_key(&rp_origin, &client_id, &request_id);
    tokio::task::spawn_blocking(move || {
        let pending = read_live_pending(
            &s.device_auth_pending,
            &key,
            crate::db::now_ms(),
            error_codes::DEVICE_AUTH_NOT_FOUND,
            "待确认事务不存在或已清除",
        )?;
        Ok(pending.prompt())
    })
    .await
    .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("读取任务被中断：{e}")))?
}

/// 冷启动/关窗重建后补拉：返回当前仍有效、代际最新的待确认事务（没有则 `None`）。
/// 确认页挂载时调用 —— 主窗口被关窗回收后由深链唤醒的场景里，`device-auth-request` 事件
/// 可能发在页面注册监听之前而丢失，必须靠这一条补上。
#[tauri::command(async)]
pub async fn device_auth_get_any_pending(
    state: State<'_, Arc<crate::state::AppState>>,
) -> Result<Option<da::DeviceAuthPrompt>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || {
        let now = crate::db::now_ms();
        let mut map = s
            .device_auth_pending
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.retain(|_, p| p.expires_at_ms > now);
        Ok(map.values().max_by_key(|p| p.generation).map(|p| p.prompt()))
    })
    .await
    .map_err(|e| {
        error_codes::coded(
            error_codes::DEVICE_AUTH_NETWORK,
            format!("读取待确认事务被中断：{e}"),
        )
    })?
}

/// 用户批准（可重试，#1）：排队 → 复核 → 读/建绑定并签名 → 回写 RP → **2xx 后才消费**事务。
/// 同一 RP 的多个批准排队依次处理（不是单飞拒绝）；POST 失败保留可重试态（不丢事务、不假授权）。
/// 首绑在 prepare 只落 `pending_registration`，整笔成功（含 RP 2xx）后才 `active`（见下方收尾）。
///
/// `allowed_scopes` = 用户在确认页**实际勾选**的交付范围（scope）。
/// 缺省 = 空 = **什么都不交付**（fail closed）：旧前端不传这个参数时，`sync` 事务拿不到数据
/// （RP 重试即可），而 `link` / `authenticate` 完全不受影响。
/// 这也是「scope 只对本次事务有效」的实现方式 —— 它从不落库。
#[tauri::command(async)]
pub async fn device_auth_approve(
    state: State<'_, Arc<crate::state::AppState>>,
    rp_origin: String,
    client_id: String,
    request_id: String,
    allow_nickname: bool,
    allowed_scopes: Option<Vec<String>>,
) -> Result<da::DeviceAuthOutcome, String> {
    let s = state.inner().clone();
    let granted_scopes = allowed_scopes.unwrap_or_default();
    approve_device_auth_core(s, rp_origin, client_id, request_id, allow_nickname, granted_scopes).await
}

/// 批准的**核心**（命令壳与快捷授权共用）：签名断言 → 回写 RP → 落绑定 → 记昵称。
/// 抽出来是因为快捷授权（2026-11-23）要走**同一条批准路径**——自动批准与用户手点
/// 必须一字不差（台账/幂等/绑定激活全在同一处），否则就是两套语义。
async fn approve_device_auth_core(
    s: Arc<crate::state::AppState>,
    rp_origin: String,
    client_id: String,
    request_id: String,
    allow_nickname: bool,
    granted_scopes: Vec<String>,
) -> Result<da::DeviceAuthOutcome, String> {
    let my_device_id = s.device_id.clone();
    let key = da::pending_key(&rp_origin, &client_id, &request_id);
    let queue_key = da::rp_queue_key(&rp_origin, &client_id);
    // 先读一次（不消费，顺带清理过期）：拿代际 / meta / 幂等键。真正的消费在 RP 2xx 之后。
    let (generation, meta, idempotency_key) = {
        let p = read_live_pending(
            &s.device_auth_pending, &key, crate::db::now_ms(),
            error_codes::DEVICE_AUTH_REPLAYED, "事务已消费或不存在",
        )?;
        (p.generation, p.meta.clone(), p.idempotency_key.clone())
    };

    let s_db = s.clone();
    let decision_url = meta.decision_endpoint.replace("{request_id}", &request_id);
    let approval = run_approval(
        &s.device_auth_pending,
        &s.device_auth_rp_locks,
        &key,
        generation,
        &queue_key,
        crate::db::now_ms(),
        move |pending| async move {
            let prepared = tokio::task::spawn_blocking(move || {
                let dbc = s_db.db.lock().unwrap_or_else(|e| e.into_inner());
                prepare_assertion(
                    &dbc,
                    &pending,
                    allow_nickname,
                    crate::db::now_ms(),
                    &my_device_id,
                    &granted_scopes,
                )
            })
            .await
            .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("签名任务被中断：{e}")))??;
            let (assertion, info, claims, data) = prepared;
            let mut body = json!({
                "decision": "approve",
                "key_id": info.kid,
                "public_key": info.public_key,
                "device_subject": info.pairwise_subject,
                "claims": claims,
                "assertion": assertion,
            });
            // 交付数据**只在 sync 动作下出现**（prepare 里决定）；没有就**不加这个键**
            // （不是加个 null）—— RP 侧按存在性判断。
            if let Some(d) = data {
                body["data"] = d;
            }
            Ok(body)
        },
        move |body| async move {
            let client = rp_client()?;
            // Idempotency-Key 与断言 jti 同源：重试发同一个值，RP 可合并重复回写。
            post_decision(&client, &decision_url, &body, &idempotency_key).await
        },
    )
    .await;

    // 严格绑定「post 2xx」与「active」：整笔成功才激活首绑，失败/超时落 registration_failed。
    // run_approval 为 Ok 即代表回写 2xx 且已消费；为 Err 则事务保留可重试态。
    let post_ok = approval.is_ok();
    if let Err(e) = settle_binding_after_post(
        s.clone(), rp_origin.clone(), meta.client_id.clone(), post_ok,
    ).await {
        eprintln!("[device-auth] {e}");
    }
    approval?;

    // 记住「这个 RP 上次是否共享了昵称」⇒ 下次确认页按上次的选择预置开关。
    // ⚠️ 必须在 **post 成功之后**才记（失败那笔不算数，用户可能还会改主意）。
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 昵称选择按 RP 记住（用户 2026-11-17）：下次确认页按上次的选择预置。
        if let Err(e) = crate::db::save_nickname_memory(&dbc, &rp_origin, allow_nickname) {
            eprintln!("[device-auth] code=DEVICE_AUTH_NICKNAME_MEMORY_SAVE_FAILED：{e}");
        }
    }

    // 事务进终态（RP 已 2xx、绑定已激活）⇒ 删掉记住的幂等键：
    // 这一笔已经落地，留着它只会让「同一笔事务」在库里还留着钥匙（终态清理）。
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = crate::db::delete_pending_idempotency(&dbc, &key) {
            eprintln!("[device-auth] code=DEVICE_AUTH_IDEM_DELETE_FAILED：{e}");
        }
    }

    Ok(da::DeviceAuthOutcome {
        decision: "approved".into(),
        rp_origin,
        client_id: meta.client_id.clone(),
        display_name: meta.display_name.clone(),
        rp_notified: true,
    })
}

/// 拒绝回写的 **settlement**（纯函数，便于单测）：返回「是否消费事务」与上报给前端的结果。
///
/// 只有 RP 2xx 确认收到拒绝（`rp_notified=true`）才消费事务；失败保留可重试态，前端据
/// `rp_notified=false` 显示重试入口。`decision` 恒为 `denied`（保持既有兼容语义）。
/// 把「消费决策」抽成纯函数，是为了让「失败可重试」这条语义能被单测直接钉住，而不依赖 AppState。
fn settle_deny(
    pending: &da::PendingDeviceAuth,
    rp_origin: String,
    rp_notified: bool,
) -> (bool, da::DeviceAuthOutcome) {
    let outcome = da::DeviceAuthOutcome {
        decision: "denied".into(),
        rp_origin,
        client_id: pending.meta.client_id.clone(),
        display_name: pending.meta.display_name.clone(),
        rp_notified,
    };
    (rp_notified, outcome)
}

/// 用户拒绝：读事务（不消费）→ 回写 deny → **仅 RP 2xx 后才消费**，并上报回写结果。复合键定位（#8）。
///
/// 旧实现先 remove 再丢弃回写结果，恒回 `decision: "denied"`：本机已拒绝 / RP 已收到拒绝
/// 不可区分、失败无重试。现在 `rp_notified=false` 表示「本机已拒绝、RP 未收到」，事务保留可重试，
/// 前端据此显示重试入口；`decision` 保持 `denied` 兼容语义不变（就绪度审计 §4 拒绝可观察）。
#[tauri::command(async)]
pub async fn device_auth_deny(
    state: State<'_, Arc<crate::state::AppState>>,
    rp_origin: String,
    client_id: String,
    request_id: String,
) -> Result<da::DeviceAuthOutcome, String> {
    let s = state.inner().clone();
    let key = da::pending_key(&rp_origin, &client_id, &request_id);
    // 队列读 + 时钟读数本身是内存操作（不碰 SQLite），但命令体里出现 `db::` 这个时钟别名
    // 会让 R-18「重活留在 tokio worker 上的命令只许降」把它算成重活命令。该判据指定的补救
    // 是进阻塞池，不是调大上限；与同文件 `device_auth_list_bindings` / `settle_binding_after_post`
    // 保持同一形状。真实收益：`read_live_pending` 要抢的 std Mutex 可能正被并发的确认页操作持有。
    let read_s = s.clone();
    let read_key = key.clone();
    let pending = tokio::task::spawn_blocking(move || {
        read_live_pending(
            &read_s.device_auth_pending,
            &read_key,
            crate::db::now_ms(),
            error_codes::DEVICE_AUTH_REPLAYED,
            "事务已消费或不存在",
        )
    })
    .await
    .map_err(|e| {
        error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("读取待确认事务任务中断：{e}"))
    })??;
    let generation = pending.generation;
    let idempotency_key = pending.idempotency_key.clone();
    let decision_url = pending.meta.decision_endpoint.replace("{request_id}", &request_id);

    // 保留并上报回写结果，不再 `let _ =` 丢弃。网络初始化失败也归到「未收到」，不阻断本地拒绝。
    let post_result = match rp_client() {
        Ok(client) => {
            post_decision(&client, &decision_url, &json!({"decision": "deny"}), &idempotency_key).await
        }
        Err(e) => Err(e),
    };
    let notified = post_result.is_ok();
    if let Err(e) = &post_result {
        eprintln!("[device-auth] code={} 拒绝回写失败，本机已拒绝、RP 未收到：{e}", error_codes::DEVICE_AUTH_DENY_NOTIFY_FAILED);
    }
    let (should_consume, outcome) = settle_deny(&pending, rp_origin, notified);
    // 只有 RP 确认收到拒绝才消费；失败保留可重试态（前端显示重试入口，重试复用同一幂等键）。
    if should_consume {
        consume_pending_if(&s.device_auth_pending, &key, generation);
        // 事务进终态 ⇒ 记住的幂等键也删掉（终态清理：不该给同一笔事务留一把「还能用」的钥匙）。
        {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(e) = crate::db::delete_pending_idempotency(&dbc, &key) {
                eprintln!("[device-auth] code=DEVICE_AUTH_IDEM_DELETE_FAILED：{e}");
            }
        }
    }
    Ok(outcome)
}

/// 已授权应用清单（含撤销态，前端可管理）。
#[tauri::command(async)]
pub async fn device_auth_list_bindings(
    state: State<'_, Arc<crate::state::AppState>>,
) -> Result<Vec<da::RpBindingInfo>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        let rows = crate::db::list_bindings(&dbc)
            .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("读取授权清单失败：{e}")))?;
        Ok(rows.iter().map(binding_to_info).collect())
    })
    .await
    .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("读取任务被中断：{e}")))?
}

/// 撤销某 RP 绑定：**本地立即生效**，随后尽力通知 RP（`revocation_endpoint`）。
///
/// 顺序刻意是「先本地、后通知」：网络不通、RP 没提供端点、RP 返回 5xx，都不能让用户
/// "点了撤销却还是已授权"。通知失败只体现在 `rp_notified=false`，界面据此提示可重试。
#[tauri::command(async)]
pub async fn device_auth_revoke(
    state: State<'_, Arc<crate::state::AppState>>,
    rp_origin: String,
    client_id: String,
) -> Result<DeviceAuthRevokeOutcome, String> {
    let s = state.inner().clone();
    let (origin, cid) = (rp_origin.clone(), client_id.clone());
    // ① 本地：先读这一行（要 kid、也要知道撤销前的状态），再置撤销态。
    //    两步在同一个阻塞任务里，避免中间态被其它命令看到。
    //
    //    `revoke_binding` 只改 `active` 的行 ⇒ 已经撤销过的行会返回 false。
    //    但那种情况**仍然要通知 RP**：那正是「第一次通知失败、用户来重试」的场景。
    //    所以撤销态 = 「这次改动了」或「本来就是撤销态」。
    // 撤销授权 ⇒ 这个 RP 的「上次共享了昵称」记忆一并清掉（不该再按上次预置开关）。
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = crate::db::save_nickname_memory(&dbc, &rp_origin, false) {
            eprintln!("[device-auth] code=DEVICE_AUTH_NICKNAME_MEMORY_CLEAR_FAILED：{e}");
        }
    }
    let (revoked, kid) = tokio::task::spawn_blocking(move || {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 只读 kid/status 的轻量查询：**绝不解密 secret_key**。异机封的密钥库信封在这台
        // 机器上解不开（DPAPI/Keystore 绑设备），若走 get_binding 会在本地撤销之前 Err
        // 返回，导致「历史绑定能显示、删不掉」（2026-11-19 真机事故）。
        let meta = crate::db::get_binding_meta(&dbc, &origin, &cid).map_err(|e| {
            error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("读取绑定失败：{e}"))
        })?;
        let kid = meta.as_ref().map(|m| m.kid.clone());
        let was_revoked = meta.as_ref().map(|m| m.status == "revoked").unwrap_or(false);
        let changed = crate::db::revoke_binding(&dbc, &origin, &cid, crate::db::now_ms())
            .map_err(|e| error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("撤销失败：{e}")))?;
        Ok::<_, String>((changed || was_revoked, kid))
    })
    .await
    .map_err(|e| {
        error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("撤销任务被中断：{e}"))
    })??;

    // ② 通知：有 kid 就报（本地已撤销 ⇒ 这把公钥该在对方那边作废）。
    //    没有 kid = 本机压根没有这条绑定，没什么可报的。
    let outcome = match kid {
        Some(k) => {
            revoke_with_notify(revoked, || notify_rp_revoke(&rp_origin, &client_id, &k)).await
        }
        None => revoke_with_notify(false, || async { false }).await,
    };
    Ok(outcome)
}

/// 移除某 RP 的**本地绑定行**（物理删除，任意状态）：让「能绑也能解、所有状态可结束」闭环。
///
/// 与 `device_auth_revoke` 的分工：
/// - `revoke` 对 active 授权生效、保留审计痕迹、尽力通知 RP 作废公钥；
/// - `remove` 是本地彻底清理，用于中间态（pending_registration / registration_failed）、
///   脏 status、以及「对方已解绑、本机还留痕迹」的撤销态。
///
/// 安全不变量：
/// - **绝不解密 secret_key**：删行只需主键定位 ⇒ 密钥库打不开照样能清理；
/// - 本地移除立即生效，不依赖网络；RP 侧的作废由用户在该应用账号页完成（界面文案明确）；
/// - 移除后同一 RP 可重新走完整绑定流程（生成新密钥，kid 全新）。
#[tauri::command(async)]
pub async fn device_auth_remove_binding(
    state: State<'_, Arc<crate::state::AppState>>,
    rp_origin: String,
    client_id: String,
) -> Result<bool, String> {
    let s = state.inner().clone();
    let (origin, cid) = (rp_origin.clone(), client_id.clone());
    // 该 RP 的「上次共享了昵称」记忆一并清掉，避免移除后残留偏好。
    {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        if let Err(e) = crate::db::save_nickname_memory(&dbc, &rp_origin, false) {
            eprintln!("[device-auth] code=DEVICE_AUTH_NICKNAME_MEMORY_CLEAR_FAILED：{e}");
        }
    }
    tokio::task::spawn_blocking(move || {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        crate::db::remove_binding(&dbc, &origin, &cid).map_err(|e| {
            error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("移除绑定失败：{e}"))
        })
    })
    .await
    .map_err(|e| {
        error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, format!("移除任务被中断：{e}"))
    })?
}

#[cfg(test)]
mod device_auth_cmd_tests {
    use super::*;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use std::collections::HashMap;
    use std::sync::atomic::AtomicU64;
    use std::sync::{Arc, Mutex};

    const ORIGIN: &str = "https://app.example.com";
    const CLIENT: &str = "com.example.product";

    fn test_db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE rp_device_bindings (
                rp_origin TEXT NOT NULL, client_id TEXT NOT NULL, display_name TEXT NOT NULL,
                kid TEXT NOT NULL, public_key TEXT NOT NULL, secret_key TEXT NOT NULL,
                pairwise_subject TEXT NOT NULL, scopes TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'active', created_at INTEGER NOT NULL,
                last_used_at INTEGER, revoked_at INTEGER, PRIMARY KEY (rp_origin, client_id));
             CREATE UNIQUE INDEX idx_rp_bindings_kid ON rp_device_bindings(kid);
             CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT);",
        )
        .unwrap();
        conn
    }

    /// 带好友与消息的内存库（交付数据的形状判据用）。
    ///
    /// 表结构只保留读口真正用到的列：这样「读口多读了哪一列」会当场炸，
    /// 而不是悄悄多带一个字段出去。
    fn test_db_with_data() -> rusqlite::Connection {
        let conn = test_db();
        conn.execute_batch(
            "CREATE TABLE friends (device_id TEXT, nickname TEXT, avatar TEXT, added_at INTEGER);
             CREATE TABLE messages (id INTEGER PRIMARY KEY, conv_id TEXT, sender_id TEXT,
               kind TEXT, ts INTEGER, seq INTEGER, mention_targets TEXT);
             CREATE TABLE groups (id TEXT, name TEXT, creator TEXT, created_at INTEGER);
             CREATE TABLE group_members (group_id TEXT, device_id TEXT);
             CREATE TABLE group_admins (group_id TEXT, device_id TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO friends (device_id, nickname, avatar, added_at) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params!["peer-1", "阿青", "a1", 1_i64],
        )
        .unwrap();
        // 一条**收到的**（sender ≠ 本机）与一条**本机发的**（不该出现在交付里）。
        conn.execute(
            "INSERT INTO messages (id, conv_id, sender_id, kind, ts, seq, mention_targets)
             VALUES (1, 'c1', 'peer-1', 'text', 100, 1, NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (id, conv_id, sender_id, kind, ts, seq, mention_targets)
             VALUES (2, 'c1', 'my-device', 'text', 200, 2, NULL)",
            [],
        )
        .unwrap();
        // 一条**@ 了本机**的（mentions_me = true）。
        conn.execute(
            "INSERT INTO messages (id, conv_id, sender_id, kind, ts, seq, mention_targets)
             VALUES (3, 'c1', 'peer-2', 'text', 300, 3, '[{\"id\":\"my-device\",\"name\":\"me\",\"n\":1}]')",
            [],
        )
        .unwrap();
        // 一条**静默类**的（reaction ⇒ 不弹通知）。
        conn.execute(
            "INSERT INTO messages (id, conv_id, sender_id, kind, ts, seq, mention_targets)
             VALUES (4, 'c1', 'peer-1', 'reaction', 400, 4, NULL)",
            [],
        )
        .unwrap();
        // 一个群（groups.read 的交付源）：两个成员。
        conn.execute(
            "INSERT INTO groups (id, name, creator, created_at) VALUES ('g1', '小院', 'peer-1', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO group_members (group_id, device_id) VALUES ('g1', 'peer-1')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO group_members (group_id, device_id) VALUES ('g1', 'peer-2')",
            [],
        )
        .unwrap();
        conn
    }

    fn pending(action: &str, claims: Vec<String>) -> da::PendingDeviceAuth {
        let meta = da::RpMetadata {
            protocol_version: "1".into(),
            client_id: CLIENT.into(),
            display_name: "示例".into(),
            issuer: ORIGIN.into(),
            request_endpoint: format!("{ORIGIN}/api/device-auth/requests/{{request_id}}"),
            decision_endpoint: format!("{ORIGIN}/api/device-auth/requests/{{request_id}}/decision"),
            poll_endpoint: String::new(),
            // 默认不提供撤销端点（老 RP 不实现双边撤销时，客户端只做本地撤销）。
            revocation_endpoint: String::new(),
            // 默认不提供分享回执端点（老 RP 没实现定向分享回执时，分享行为与旧行为一致）。
            share_receipt_endpoint: String::new(),
            supported_actions: vec!["link".into(), "authenticate".into(), "sync".into()],
            supported_claims: vec!["device_subject".into(), "device_public_key".into(), "nickname".into()],
        };
        let request = da::RpRequest {
            protocol_version: "1".into(),
            request_id: "req-1".into(),
            client_id: CLIENT.into(),
            issuer: ORIGIN.into(),
            display_name: "示例".into(),
            action: action.into(),
            account_hint: String::new(),
            requested_claims: claims,
            // 默认不请求任何交付范围（scope 只在 sync 动作下非空）。
            requested_scopes: Vec::new(),
            challenge: URL_SAFE_NO_PAD.encode([7u8; 32]),
            expires_at: "2099-01-01T00:00:00Z".into(),
        };
        da::PendingDeviceAuth {
            meta, request, rp_origin: ORIGIN.into(),
            expires_at_ms: 4_000_000_000_000, generation: 1,
            idempotency_key: "idempotency-key-for-test".into(),
            remembered_nickname: false,
        }
    }

    /// 首绑分叉判据（P1，名字沿用基线不许改）：prepare 后**只能**是 `pending_registration`，
    /// 只有模拟 RP 回写 2xx 成功（activate_binding）之后才是 `active`。
    #[test]
    fn link_creates_active_binding_and_signs() {
        let conn = test_db();
        let p = pending("link", vec!["device_subject".into(), "device_public_key".into()]);
        let (assertion, info, _claims, _) = prepare_assertion(&conn, &p, false, 1_000, "my-device", &[]).unwrap();
        assert_eq!(info.status, "pending_registration", "回调前绝不提前写 active");
        assert!(!info.public_key.is_empty());
        assert_eq!(assertion.split('.').count(), 3, "JWS 三段");
        let b = crate::db::get_binding(&conn, ORIGIN, CLIENT).unwrap().unwrap();
        assert_eq!(b.status, "pending_registration", "DB 行回调前也必须是待登记");
        // 模拟 RP 回写 2xx 成功后才激活。
        assert!(crate::db::activate_binding(&conn, ORIGIN, CLIENT).unwrap());
        let b = crate::db::get_binding(&conn, ORIGIN, CLIENT).unwrap().unwrap();
        assert_eq!(b.status, "active", "回写成功后才 active");
    }

    #[test]
    fn link_is_idempotent_reuses_key() {
        let conn = test_db();
        let p = pending("link", vec!["device_subject".into()]);
        let (_, info1, _, _) = prepare_assertion(&conn, &p, false, 1_000, "my-device", &[]).unwrap();
        let (_, info2, _, _) = prepare_assertion(&conn, &p, false, 2_000, "my-device", &[]).unwrap();
        assert_eq!(info1.kid, info2.kid, "重复 link 复用同一密钥，不静默轮换");
        assert_eq!(info1.pairwise_subject, info2.pairwise_subject);
    }

    /// 先登录后绑定（2026-11-19 产品决策）：authenticate 无绑定也成功，自动首绑出稳定 subject。
    /// 第三方拿这个 subject 登录（有账号）或快速注册（无账号）—— 昵称绝不能当账号主键。
    #[test]
    fn authenticate_without_binding_first_binds_with_stable_subject() {
        let conn = test_db();
        let p = pending("authenticate", vec!["device_subject".into()]);
        let (assertion, info, _claims, _) =
            prepare_assertion(&conn, &p, false, 1_000, "my-device", &[]).unwrap();
        assert_eq!(info.status, "pending_registration", "回调前绝不提前写 active");
        assert!(!info.pairwise_subject.is_empty(), "断言必须有稳定 subject 供 RP 建号/登录");
        assert!(!info.public_key.is_empty());
        assert_eq!(assertion.split('.').count(), 3, "JWS 三段");
        // 首绑后、RP 还没回写激活（pending_registration）时再 authenticate 必须拒绝 ——
        // 否则一个没在 RP 登记过的绑定就能直接登录，撤销/登记语义会被绕过。
        let err = prepare_assertion(&conn, &p, false, 1_500, "my-device", &[]).unwrap_err();
        assert!(err.contains("DEVICE_AUTH_NO_BINDING"), "未激活不得登录：{err}");
        // 模拟 RP 回写 2xx 后才 active；再 authenticate 复用同一 subject/key（RP 认得出同一用户）。
        assert!(crate::db::activate_binding(&conn, ORIGIN, CLIENT).unwrap());
        let (_, info2, _, _) =
            prepare_assertion(&conn, &p, false, 2_000, "my-device", &[]).unwrap();
        assert_eq!(info2.pairwise_subject, info.pairwise_subject, "subject 必须稳定，幂等复用首绑");
        assert_eq!(info2.kid, info.kid, "密钥不许每次重新生成");
    }

    #[test]
    fn authenticate_after_link_succeeds() {
        let conn = test_db();
        prepare_assertion(&conn, &pending("link", vec!["device_subject".into()]), false, 1_000, "my-device", &[]).unwrap();
        // 首绑要 RP 回写 2xx 后才 active；authenticate 必须有 active 绑定。
        assert!(crate::db::activate_binding(&conn, ORIGIN, CLIENT).unwrap());
        let (assertion, info, _, _) =
            prepare_assertion(&conn, &pending("authenticate", vec!["device_subject".into()]), false, 2_000, "my-device", &[]).unwrap();
        assert_eq!(info.status, "active");
        assert_eq!(assertion.split('.').count(), 3);
    }

    #[test]
    fn revoked_binding_blocks_link_and_authenticate() {
        let conn = test_db();
        let link = pending("link", vec!["device_subject".into()]);
        prepare_assertion(&conn, &link, false, 1_000, "my-device", &[]).unwrap();
        // 撤销只允许 active：先把待登记绑定激活（模拟回写 2xx），再撤销。
        assert!(crate::db::activate_binding(&conn, ORIGIN, CLIENT).unwrap());
        crate::db::revoke_binding(&conn, ORIGIN, CLIENT, 2_000).unwrap();
        let err = prepare_assertion(&conn, &link, false, 3_000, "my-device", &[]).unwrap_err();
        assert!(err.contains("DEVICE_AUTH_BINDING_EXISTS"), "撤销态不许静默覆盖");
        let err = prepare_assertion(&conn, &pending("authenticate", vec!["device_subject".into()]), false, 3_000, "my-device", &[]).unwrap_err();
        assert!(err.contains("DEVICE_AUTH_BINDING_REVOKED"));
    }

    #[test]
    fn nickname_only_when_allowed_and_requested() {
        let conn = test_db();
        crate::db::set_setting(&conn, "nickname", "小院").unwrap();
        let p = pending("link", vec!["device_subject".into(), "nickname".into()]);
        let (_, _, claims_off, _) = prepare_assertion(&conn, &p, false, 1_000, "my-device", &[]).unwrap();
        assert!(claims_off.get("nickname").is_none(), "默认不共享昵称");
        let (_, _, claims_on, _) = prepare_assertion(&conn, &p, true, 2_000, "my-device", &[]).unwrap();
        assert_eq!(claims_on.get("nickname").unwrap().as_str().unwrap(), "小院");
    }

    // ---------------- P1 首绑状态机：pending_registration → active，失败落 registration_failed ----------------

    /// 回写失败落 registration_failed 后重试：复用同一密钥、不重复 insert，回写成功才 active。
    #[test]
    fn registration_failed_retry_reuses_key_and_can_activate() {
        let conn = test_db();
        let p = pending("link", vec!["device_subject".into()]);
        let (_, first, _, _) = prepare_assertion(&conn, &p, false, 1_000, "my-device", &[]).unwrap();
        assert_eq!(first.status, "pending_registration");
        assert!(crate::db::mark_registration_failed(&conn, ORIGIN, CLIENT).unwrap());
        assert_eq!(
            crate::db::get_binding(&conn, ORIGIN, CLIENT).unwrap().unwrap().status,
            "registration_failed"
        );
        // 重试：复用同一密钥，仍能签名（不会因中间态被当成新首绑重复 insert）。
        let (_, retry, _, _) = prepare_assertion(&conn, &p, false, 2_000, "my-device", &[]).unwrap();
        assert_eq!(retry.kid, first.kid, "重试复用同一密钥");
        assert_eq!(retry.pairwise_subject, first.pairwise_subject);
        // 这次回写成功才激活。
        assert!(crate::db::activate_binding(&conn, ORIGIN, CLIENT).unwrap());
        assert_eq!(crate::db::get_binding(&conn, ORIGIN, CLIENT).unwrap().unwrap().status, "active");
        assert_eq!(crate::db::list_bindings(&conn).unwrap().len(), 1, "重试不重复 insert");
    }

    /// 冷启动粗筛必须认 http 授权深链（内网 IP:端口 / localhost，2026-11-20 审计修）。
    #[test]
    fn authorize_link_from_args_accepts_http_and_rejects_plain_urls() {
        let https = super::authorize_link_from_args(&[
            "gosslan".into(), "https://app.example.com/authorize/req-1?origin=x".into()]);
        assert!(https.is_some(), "https app link 应识别");
        let http = super::authorize_link_from_args(&[
            "gosslan".into(), "http://127.0.0.1:59995/authorize/req-2?origin=x".into()]);
        assert!(http.is_some(), "http 内网授权深链应识别（冷启动）");
        let scheme = super::authorize_link_from_args(&[
            "gosslan".into(), "gosslan://authorize/req-3?origin=x".into()]);
        assert!(scheme.is_some(), "gosslan:// 自定义协议应识别");
        let plain = super::authorize_link_from_args(&[
            "gosslan".into(), "http://127.0.0.1:59994/publish/token".into()]);
        assert!(plain.is_none(), "普通 http 参数（非 /authorize/）不能被误当深链");
    }

    /// 先登录后绑定（authenticate/sync）首绑回写失败后，原事务重试不得被 NO_BINDING 锁死
    /// （2026-11-20 审计修：这两个 action 的中间态分支过去直接报错，只有 link 会复用密钥）。
    #[test]
    fn authenticate_sync_registration_failed_retry_reuses_key() {
        for action in ["authenticate", "sync"] {
            let conn = test_db();
            let p = pending(action, vec!["device_subject".into()]);
            let (_, first, _, _) = prepare_assertion(&conn, &p, false, 1_000, "my-device", &[]).unwrap();
            assert_eq!(first.status, "pending_registration", "{action} 首绑落待登记");
            assert!(crate::db::mark_registration_failed(&conn, ORIGIN, CLIENT).unwrap());
            // 重试：中间态复用同一密钥签名，不报 NO_BINDING、不重复 insert。
            let (_, retry, _, _) = prepare_assertion(&conn, &p, false, 2_000, "my-device", &[]).unwrap();
            assert_eq!(retry.kid, first.kid, "{action} 重试复用同一密钥");
            assert_eq!(crate::db::list_bindings(&conn).unwrap().len(), 1, "{action} 重试不重复 insert");
            assert!(crate::db::activate_binding(&conn, ORIGIN, CLIENT).unwrap());
        }
    }

    /// 只有中间态能推进到 active；已 active 幂等、已撤销不许被复活。
    #[test]
    fn activate_binding_only_promotes_intermediate_states() {
        let conn = test_db();
        prepare_assertion(&conn, &pending("link", vec![]), false, 1_000, "my-device", &[]).unwrap();
        assert!(crate::db::activate_binding(&conn, ORIGIN, CLIENT).unwrap());
        assert!(!crate::db::activate_binding(&conn, ORIGIN, CLIENT).unwrap(), "已 active 幂等");
        crate::db::revoke_binding(&conn, ORIGIN, CLIENT, 3_000).unwrap();
        assert!(!crate::db::activate_binding(&conn, ORIGIN, CLIENT).unwrap(), "撤销态不许复活");
        assert_eq!(crate::db::get_binding(&conn, ORIGIN, CLIENT).unwrap().unwrap().status, "revoked");
    }

    /// 失败态只从 pending_registration 落，不许把 active 回退。
    #[test]
    fn mark_registration_failed_only_affects_pending() {
        let conn = test_db();
        prepare_assertion(&conn, &pending("link", vec![]), false, 1_000, "my-device", &[]).unwrap();
        assert!(crate::db::mark_registration_failed(&conn, ORIGIN, CLIENT).unwrap());
        assert!(!crate::db::mark_registration_failed(&conn, ORIGIN, CLIENT).unwrap(), "已是失败态幂等");
        crate::db::activate_binding(&conn, ORIGIN, CLIENT).unwrap();
        assert!(!crate::db::mark_registration_failed(&conn, ORIGIN, CLIENT).unwrap(), "active 不许回退");
        assert_eq!(crate::db::get_binding(&conn, ORIGIN, CLIENT).unwrap().unwrap().status, "active");
    }

    /// 撤销只允许 active：待登记 / 登记失败的绑定不许被撤销。
    #[test]
    fn revoke_binding_only_allows_active() {
        let conn = test_db();
        prepare_assertion(&conn, &pending("link", vec![]), false, 1_000, "my-device", &[]).unwrap();
        assert!(!crate::db::revoke_binding(&conn, ORIGIN, CLIENT, 2_000).unwrap(), "待登记不许撤销");
        assert_eq!(
            crate::db::get_binding(&conn, ORIGIN, CLIENT).unwrap().unwrap().status,
            "pending_registration"
        );
        crate::db::activate_binding(&conn, ORIGIN, CLIENT).unwrap();
        assert!(crate::db::revoke_binding(&conn, ORIGIN, CLIENT, 3_000).unwrap(), "active 才允许撤销");
        assert_eq!(crate::db::get_binding(&conn, ORIGIN, CLIENT).unwrap().unwrap().status, "revoked");
    }

    /// 解绑解耦判据（P0，2026-11-19 真机事故）：secret_key 是一串**打不开的异机信封**时，
    /// get_binding（会解密）必须失败，而 get_binding_meta（不解密）必须照样拿到 kid/status。
    /// 撤销命令正是靠后者做到「密钥库打不开也能本地撤销」。
    #[test]
    fn revoke_meta_reads_kid_without_opening_foreign_keystore_envelope() {
        let conn = test_db();
        let p = pending("link", vec!["device_subject".into()]);
        prepare_assertion(&conn, &p, false, 1_000, "my-device", &[]).unwrap();
        crate::db::activate_binding(&conn, ORIGIN, CLIENT).unwrap();
        // 把 secret_key 换成一台「别的机器」封的信封（本机打不开）。
        conn.execute(
            "UPDATE rp_device_bindings SET secret_key = ?1 WHERE rp_origin = ?2 AND client_id = ?3",
            rusqlite::params!["gsk1.dpapi.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", ORIGIN, CLIENT],
        ).unwrap();
        // 解密路径必须失败（fail closed，不回落明文）。
        assert!(crate::db::get_binding(&conn, ORIGIN, CLIENT).is_err(), "异机信封不能解密");
        // 轻量元数据路径必须照样读到 kid + status —— 这是撤销能本地生效的关键。
        let meta = crate::db::get_binding_meta(&conn, ORIGIN, CLIENT).unwrap().unwrap();
        assert!(!meta.kid.is_empty());
        assert_eq!(meta.status, "active");
    }

    /// 全状态可结束判据：remove_binding 对 active / pending_registration / registration_failed /
    /// revoked / 脏 status 一律物理删除；不存在的行返回 false（幂等）。
    #[test]
    fn remove_binding_deletes_every_status() {
        for status in ["active", "pending_registration", "registration_failed", "revoked", "legacy_dirty"] {
            let conn = test_db();
            let p = pending("link", vec!["device_subject".into()]);
            prepare_assertion(&conn, &p, false, 1_000, "my-device", &[]).unwrap();
            conn.execute(
                "UPDATE rp_device_bindings SET status = ?1 WHERE rp_origin = ?2 AND client_id = ?3",
                rusqlite::params![status, ORIGIN, CLIENT],
            ).unwrap();
            assert!(crate::db::remove_binding(&conn, ORIGIN, CLIENT).unwrap(), "{status} 应能移除");
            assert!(crate::db::get_binding_meta(&conn, ORIGIN, CLIENT).unwrap().is_none(), "{status} 移除后不应残留");
            // 幂等：再删一次返回 false。
            assert!(!crate::db::remove_binding(&conn, ORIGIN, CLIENT).unwrap());
        }
    }

    /// 生产网络错误分类判据：证书/连接/超时/其它各给可操作引导，且保留底层错误串。
    #[test]
    fn rp_network_error_hint_classifies_and_keeps_raw() {
        let cert = rp_network_error_hint(false, false, "invalid peer certificate: UnknownIssuer");
        assert!(cert.contains("证书不被信任") && cert.contains("UnknownIssuer"));
        let conn = rp_network_error_hint(true, false, "connection refused");
        assert!(conn.contains("无法连接 RP 服务") && conn.contains("connection refused"));
        let timeout = rp_network_error_hint(false, true, "operation timed out");
        assert!(timeout.contains("超时"));
        let other = rp_network_error_hint(false, false, "some error");
        assert!(other.contains("网络请求失败") && other.contains("some error"));
    }

    /// 重复深链去重判据（纯函数）：同 request_id + live ⇒ 重复；不同 request_id / 过期 / 跨 RP ⇒ 不重复。
    #[test]
    fn duplicate_live_pending_detects_same_transaction_only() {
        let base = pending("link", vec![]);
        let mut same = pending("link", vec![]);
        same.request.request_id = base.request.request_id.clone();
        assert!(is_duplicate_live_pending(&base, &same, 1_000), "同 request_id ⇒ 重复");

        let mut different = pending("link", vec![]);
        different.request.request_id = "req-2".into();
        assert!(!is_duplicate_live_pending(&base, &different, 1_000), "不同 request_id = 新事务");

        let mut expired = base.clone();
        expired.expires_at_ms = 500;
        assert!(!is_duplicate_live_pending(&expired, &same, 1_000), "过期项不算 live");

        let mut cross_rp = same.clone();
        cross_rp.rp_origin = "https://other.example.com".into();
        assert!(!is_duplicate_live_pending(&base, &cross_rp, 1_000), "跨 RP 不算重复");
    }

    /// get_binding 中间态不许被当成 active 直接签名发断言（就绪度审计 §3.3）。
    #[test]
    fn authenticate_rejects_pending_registration_binding() {
        let conn = test_db();
        prepare_assertion(&conn, &pending("link", vec![]), false, 1_000, "my-device", &[]).unwrap();
        let err = prepare_assertion(
            &conn,
            &pending("authenticate", vec!["device_subject".into()]),
            false,
            2_000,
            "my-device",
            &[],
        )
        .unwrap_err();
        assert!(err.contains("DEVICE_AUTH_NO_BINDING"), "未完成登记的绑定绝不能签名发断言");
        assert!(err.contains("登记"), "错误信息要点明「尚未完成 RP 登记」");
    }

    // ---------------- P2 队列满载：拒新事务、不淘汰、不顶掉已有确认页 ----------------

    /// 待确认事务的**幂等键跨重启复用**（D1「jti 持久化重试复用」）。
    ///
    /// 为什么这条重要：应用在用户点「同意」之前被重启过，用户重新点同一个链接时，
    /// 若新生成了 jti，RP 侧会看到**两笔不同的决策**（断言 jti 变了 ⇒ 一次性消费那条链
    /// 当成第二笔事务）。所以幂等键要落库、并在事务进终态时删掉。
    #[test]
    fn pending_idempotency_survives_a_restart_and_is_cleaned_on_terminal_state() {
        let conn = test_db();
        let key = "https://rp.example\u{1f}cid\u{1f}req-1";
        let now = 1_700_000_000i64;
        // 第一次进来：还没有 ⇒ None（不是读失败）。
        assert_eq!(
            crate::db::load_pending_idempotency(&conn, key, now).unwrap(),
            None
        );
        crate::db::save_pending_idempotency(&conn, key, "idem-1", now + 60_000).unwrap();
        // 「重启」后再进来 ⇒ 拿回**同一个** jti（跨重启复用，不是新生成一个）。
        assert_eq!(
            crate::db::load_pending_idempotency(&conn, key, now)
                .unwrap()
                .as_deref(),
            Some("idem-1")
        );
        // 事务进终态（批准/拒绝）⇒ 删掉 ⇒ 再读就是没有。
        crate::db::delete_pending_idempotency(&conn, key).unwrap();
        assert_eq!(
            crate::db::load_pending_idempotency(&conn, key, now).unwrap(),
            None
        );
        // 过期 ⇒ 视为没有，且**顺手清掉**（终态清理：过期的事务不留残迹）。
        crate::db::save_pending_idempotency(&conn, key, "idem-2", now - 1).unwrap();
        assert_eq!(
            crate::db::load_pending_idempotency(&conn, key, now).unwrap(),
            None
        );
        assert_eq!(
            crate::db::get_setting(&conn, &crate::db::idempotency_setting_key(key)),
            None,
            "过期的那条必须被删掉，不能留在库里"
        );
    }

    /// 批准与拒绝两条**终态**路径都要删掉记住的幂等键。
    ///
    /// 形状判据（不是行为判据）：命令层那两处各调一次 `delete_pending_idempotency`。
    /// 少一处 ⇒ 那一笔事务在库里还留着一把「还能用」的钥匙（RP 侧会把它当新事务）。
    #[test]
    fn the_terminal_paths_delete_the_remembered_idempotency_key() {
        let src = include_str!("device_auth.rs");
        // ⚠️ 先切掉测试模块：本判据自己的字面量与注释里也写着这些函数名，
        // 不切的话它们会被数进去（尺子把自己也数了 ⇒ 恒多一条）。
        let prod = &src[..src.find("mod device_auth_cmd_tests").unwrap_or(src.len())];
        assert!(
            prod.contains("load_pending_idempotency("),
            "创建事务时必须先查库里记住的幂等键（跨重启复用）"
        );
        assert_eq!(
            prod.matches("delete_pending_idempotency(").count(),
            2,
            "批准与拒绝两条终态路径都要删掉记住的幂等键"
        );
    }

    /// 确认页要带上「同一个 RP 上次对昵称的选择」⇒ 开关按记忆预置。
    #[test]
    fn the_prompt_carries_the_nickname_memory_of_the_same_rp() {
        let meta = da::RpMetadata {
            protocol_version: "1".into(),
            client_id: "cid".into(),
            display_name: "应用".into(),
            issuer: "https://rp.example".into(),
            request_endpoint: "https://rp.example/req/{request_id}".into(),
            decision_endpoint: "https://rp.example/dec/{request_id}".into(),
            poll_endpoint: String::new(),
            revocation_endpoint: String::new(),
            share_receipt_endpoint: String::new(),
            supported_actions: vec!["login".into()],
            supported_claims: vec!["device_subject".into()],
        };
        let request = da::RpRequest {
            protocol_version: "1".into(),
            request_id: "req-1".into(),
            client_id: "cid".into(),
            issuer: "https://rp.example".into(),
            display_name: String::new(),
            action: "login".into(),
            account_hint: String::new(),
            requested_claims: vec!["device_subject".into()],
            requested_scopes: vec!["friends.read".into()],
            challenge: "c".into(),
            expires_at: "2099-01-01T00:00:00Z".into(),
        };
        let pending = da::PendingDeviceAuth {
            meta,
            request,
            rp_origin: "https://rp.example".into(),
            expires_at_ms: 1_800_000_000_000,
            generation: 1,
            remembered_nickname: true,
            idempotency_key: "idem".into(),
        };
        let prompt = pending.prompt();
        assert!(prompt.nickname_default, "确认页要带上上次对昵称的选择");
    }

    /// 昵称记忆**只在 post 成功之后**写（失败那笔不算数：用户可能还会改主意）。
    #[test]
    fn the_nickname_memory_is_written_only_after_the_post_succeeded() {
        let src = include_str!("device_auth.rs");
        let prod = &src[..src.find("mod device_auth_cmd_tests").unwrap_or(src.len())];
        let save_at = prod
            .find("save_nickname_memory(")
            .expect("批准路径没有写昵称记忆");
        let post_ok = prod.find("approval?").expect("批准路径没有 approval?");
        assert!(
            post_ok < save_at,
            "昵称记忆必须写在 `approval?` 之后（post 失败时不能记）"
        );
    }

    #[test]
    fn admit_pending_rejects_when_full_without_evicting() {
        let mut map: HashMap<String, da::PendingDeviceAuth> = HashMap::new();
        for i in 0..2 {
            let mut p = pending("link", vec![]);
            p.request.request_id = format!("req-{i}");
            map.insert(da::pending_key(ORIGIN, CLIENT, &format!("req-{i}")), p);
        }
        let oldest_key = da::pending_key(ORIGIN, CLIENT, "req-0");
        let new_key = da::pending_key(ORIGIN, CLIENT, "req-new");
        let mut new_p = pending("link", vec![]);
        new_p.request.request_id = "req-new".into();
        let err = admit_pending(&mut map, new_key.clone(), new_p, 1_000, 2).unwrap_err();
        assert!(err.contains("DEVICE_AUTH_BUSY"), "满载必须返回明确错误码");
        assert!(err.contains("暂不能处理"), "须含「暂不能处理，请稍后」语义");
        assert_eq!(map.len(), 2, "满载不淘汰、不插入新事务");
        assert!(map.contains_key(&oldest_key), "最老一条不许被静默淘汰（用户已有确认页不被顶掉）");
        assert!(!map.contains_key(&new_key), "被拒绝的新事务不许入库");
    }

    #[test]
    fn admit_pending_allows_same_key_reinsertion_when_full() {
        let mut map: HashMap<String, da::PendingDeviceAuth> = HashMap::new();
        for i in 0..2 {
            let mut p = pending("link", vec![]);
            p.request.request_id = format!("req-{i}");
            map.insert(da::pending_key(ORIGIN, CLIENT, &format!("req-{i}")), p);
        }
        let key = da::pending_key(ORIGIN, CLIENT, "req-0");
        let mut reissue = pending("link", vec![]);
        reissue.request.request_id = "req-0".into();
        reissue.generation = 9;
        admit_pending(&mut map, key.clone(), reissue, 1_000, 2).unwrap();
        assert_eq!(map.len(), 2, "同键重插只替换、不占新槽位");
        assert_eq!(map.get(&key).unwrap().generation, 9, "重插以新事务替换旧值");
    }

    #[test]
    fn admit_pending_cleans_expired_before_cap_check() {
        let mut map: HashMap<String, da::PendingDeviceAuth> = HashMap::new();
        for i in 0..2 {
            let mut p = pending("link", vec![]);
            p.request.request_id = format!("req-{i}");
            if i == 0 {
                p.expires_at_ms = 500; // 早于 now_ms=1_000 ⇒ 已过期
            }
            map.insert(da::pending_key(ORIGIN, CLIENT, &format!("req-{i}")), p);
        }
        let new_key = da::pending_key(ORIGIN, CLIENT, "req-new");
        let mut new_p = pending("link", vec![]);
        new_p.request.request_id = "req-new".into();
        admit_pending(&mut map, new_key.clone(), new_p, 1_000, 2).unwrap();
        assert!(!map.contains_key(&da::pending_key(ORIGIN, CLIENT, "req-0")), "过期项被惰性清理");
        assert!(map.contains_key(&new_key), "腾出槽位后新事务可接纳");
        assert_eq!(map.len(), 2);
    }

    // ---------------- P2 本地 TTL 兜底：读取时清理到明确终态 ----------------

    #[test]
    fn read_live_pending_reaps_expired_and_keeps_live() {
        let map = Mutex::new(HashMap::new());
        let live_key = da::pending_key(ORIGIN, CLIENT, "req-live");
        let dead_key = da::pending_key(ORIGIN, CLIENT, "req-dead");
        {
            let mut m = map.lock().unwrap();
            let mut live = pending("link", vec![]);
            live.request.request_id = "req-live".into();
            m.insert(live_key.clone(), live);
            let mut dead = pending("link", vec![]);
            dead.request.request_id = "req-dead".into();
            dead.expires_at_ms = 500; // 已过期
            m.insert(dead_key.clone(), dead);
        }
        let err = read_live_pending(&map, &dead_key, 1_000, error_codes::DEVICE_AUTH_NOT_FOUND, "不存在").err().unwrap();
        assert!(err.contains("DEVICE_AUTH_EXPIRED"));
        assert!(!map.lock().unwrap().contains_key(&dead_key), "过期项读取时清理到明确终态，不再无限期挂着");
        let p = read_live_pending(&map, &live_key, 1_000, error_codes::DEVICE_AUTH_NOT_FOUND, "不存在").unwrap();
        assert_eq!(p.request.request_id, "req-live");
        assert!(map.lock().unwrap().contains_key(&live_key), "读取不消费事务");
        let err = read_live_pending(&map, "missing", 1_000, error_codes::DEVICE_AUTH_NOT_FOUND, "不存在").err().unwrap();
        assert!(err.contains("DEVICE_AUTH_NOT_FOUND"), "缺失按调用方给的码");
    }

    // ---------------- P2 幂等键 + P1 拒绝可观察 ----------------

    /// 回写请求真的带 `Idempotency-Key` 头，且同一幂等键重试时该头恒定（行为级，非源码判据）。
    #[test]
    fn decision_request_carries_idempotency_key_header() {
        let client = reqwest::Client::builder().build().unwrap();
        let body = json!({"decision": "deny"});
        let url = "https://app.example.com/api/device-auth/requests/req-1/decision";
        let req = decision_request(&client, url, &body, "idem-abc-123").unwrap();
        assert_eq!(
            req.headers().get("Idempotency-Key").unwrap().to_str().unwrap(),
            "idem-abc-123",
            "回写必须带 Idempotency-Key 头（P2 幂等键）"
        );
        assert_eq!(req.headers().get(reqwest::header::CONTENT_TYPE).unwrap(), "application/json");
        // 同一幂等键重试 ⇒ 头一致，RP 可据以合并重复回写。
        let req2 = decision_request(&client, url, &body, "idem-abc-123").unwrap();
        assert_eq!(req.headers().get("Idempotency-Key"), req2.headers().get("Idempotency-Key"));
    }

    // ---------------- 双边撤销：请求形状 + 编排语义 ----------------

    /// 撤销通知的请求形状：POST、JSON 体 `{client_id, kid}`、`Idempotency-Key` 头。
    ///
    /// 判据点：**体里只有身份与公钥指纹** —— 出现 `secret_key` / `seed` / `assertion`
    /// 就意味着撤销把私钥又发了一次出去（撤销不需要证明"我是私钥持有者"）。
    #[test]
    fn revoke_request_shape_carries_only_identity_and_kid() {
        let client = reqwest::Client::builder().build().unwrap();
        let body = revoke_notify_body("com.example.product", "kid-1");
        let url = "https://app.example.com/api/device-auth/revoke";
        let idem = da::revoke_idempotency_key(ORIGIN, "com.example.product", "kid-1");
        let req = revoke_request(&client, url, &body, &idem).unwrap();

        assert_eq!(req.method(), reqwest::Method::POST);
        assert_eq!(req.url().as_str(), url);
        assert_eq!(req.headers().get(reqwest::header::CONTENT_TYPE).unwrap(), "application/json");
        assert_eq!(req.headers().get("Idempotency-Key").unwrap().to_str().unwrap(), idem);

        let raw: &[u8] = req.body().unwrap().as_bytes().unwrap();
        let parsed: serde_json::Value = serde_json::from_slice(raw).unwrap();
        assert_eq!(parsed["client_id"], "com.example.product");
        assert_eq!(parsed["kid"], "kid-1");
        let keys: Vec<&str> = parsed.as_object().unwrap().keys().map(|k| k.as_str()).collect();
        assert_eq!(
            keys.len(),
            2,
            "撤销通知体只允许两个字段，实际：{keys:?}（多出来的可能是私钥/断言）"
        );
    }

    /// 撤销编排：**通知失败绝不影响本地撤销**（这是"先本地、后通知"的全部意义）。
    ///
    /// 这条是最容易被后来的改动踩坏的：一旦有人把顺序换成"先通知、成功才本地撤销"，
    /// 网络不通时用户就会"点了撤销却还是已授权"。
    #[tokio::test]
    async fn revoke_notify_failure_never_blocks_local_revoke() {
        let out = revoke_with_notify(true, || async { false }).await;
        assert!(out.revoked, "本地撤销必须已经生效");
        assert!(!out.rp_notified, "通知失败只能体现在 rp_notified=false");

        // RP 明确 2xx 确认 ⇒ rp_notified=true。
        let out = revoke_with_notify(true, || async { true }).await;
        assert!(out.revoked);
        assert!(out.rp_notified);

        // 本机压根没有这条绑定 ⇒ 没有任何可报的东西，调用方根本不该走到通知这一步。
        let out = revoke_with_notify(false, || async { false }).await;
        assert!(!out.revoked);
        assert!(!out.rp_notified);
    }

    /// **重试路径**：本地早就是撤销态时，仍要能再通知一次 RP。
    ///
    /// 这是「第一次通知失败（网络断）⇒ 用户过会儿重试」的场景。
    /// `revoke_binding` 只改 `active` 的行 ⇒ 已撤销的行让 UPDATE 返回 0 行；
    /// 如果把那当成"没东西可撤"就跳过通知，用户将**永远无法补发**这次撤销。
    #[tokio::test]
    async fn already_revoked_binding_still_notifies_rp() {
        // 编排层：revoked=true（本地已是撤销态）+ 通知成功 ⇒ 两边都成立。
        let out = revoke_with_notify(true, || async { true }).await;
        assert!(out.revoked, "本地早已是撤销态");
        assert!(out.rp_notified, "重试必须真的再发一次通知");
    }

    /// 交付数据的**形状**判据（最要紧的一条）：
    ///
    /// ① 没被允许的 scope ⇒ **没有那个键**（不是"空数组"）；
    /// ② 好友载荷**没有公钥**；
    /// ③ 事件载荷**没有正文**（裁决 2026-11-15：正文不外送）；
    /// ④ 事件只含**收到的**消息（本机自己发的不算）。
    #[test]
    fn delivery_data_carries_only_granted_scopes_and_no_content() {
        let conn = test_db_with_data();
        let requested = vec!["friends.read".to_string(), "events.metadata".to_string()];

        // 用户只勾了 friends.read。
        let data = build_delivery_data(
            &conn,
            &requested,
            &["friends.read".to_string()],
            "my-device",
            "sub-1",
        )
        .unwrap();
        assert!(data.get("friends").is_some(), "被允许的 scope 必须交付");
        assert!(
            data.get("events").is_none(),
            "没被允许的 scope 不得交付（不是空数组，是没有这个键）"
        );
        assert_eq!(data.get("subject").unwrap(), "sub-1");

        let friends = data.get("friends").unwrap().as_array().unwrap();
        assert_eq!(friends.len(), 1);
        let f = &friends[0];
        assert_eq!(f.get("device_id").unwrap(), "peer-1");
        assert!(f.get("nickname").is_some());
        assert!(f.get("public_key").is_none(), "好友载荷不得含公钥");
        assert!(f.get("ed25519_pubkey").is_none(), "好友载荷不得含公钥");

        // 只勾 events.metadata。
        let data2 = build_delivery_data(
            &conn,
            &requested,
            &["events.metadata".to_string()],
            "my-device",
            "sub-1",
        )
        .unwrap();
        assert!(data2.get("events").is_some());
        assert!(data2.get("friends").is_none());
        let events = data2.get("events").unwrap().as_array().unwrap();
        assert_eq!(events.len(), 3, "只有收到的消息才算（sender ≠ 本机）");
        for ev in events {
            assert_eq!(ev.get("conv_id").unwrap(), "c1");
            assert!(ev.get("kind").is_some());
            assert!(ev.get("content").is_none(), "事件载荷绝不能含正文");
            assert!(ev.get("body").is_none(), "事件载荷绝不能含正文");
            // 通知性两位必须都在（@ 了我 / 会弹通知）。
            assert!(ev.get("mentions_me").is_some(), "事件载荷缺 mentions_me");
            assert!(ev.get("notifies").is_some(), "事件载荷缺 notifies");
        }
        // @ 了本机的那条：mentions_me = true。
        let mentioned = events
            .iter()
            .find(|e| e.get("sender_id").unwrap() == "peer-2")
            .expect("应有 peer-2 那条");
        assert_eq!(mentioned.get("mentions_me").unwrap(), true);
        assert_eq!(mentioned.get("notifies").unwrap(), true);
        // 普通文本：没提及，但会弹通知。
        let plain = events
            .iter()
            .find(|e| e.get("sender_id").unwrap() == "peer-1" && e.get("kind").unwrap() == "text")
            .expect("应有 peer-1 的文本那条");
        assert_eq!(plain.get("mentions_me").unwrap(), false);
        assert_eq!(plain.get("notifies").unwrap(), true);
        // 静默类（reaction）⇒ 不弹通知。
        let silent = events
            .iter()
            .find(|e| e.get("kind").unwrap() == "reaction")
            .expect("应有 reaction 那条");
        assert_eq!(silent.get("notifies").unwrap(), false);

        // 一个都没勾 ⇒ 只有 subject，什么都不交付。
        let data3 = build_delivery_data(&conn, &requested, &[], "my-device", "sub-1").unwrap();
        assert!(data3.get("friends").is_none());
        assert!(data3.get("events").is_none());
        assert!(data3.get("subject").is_some());
    }

    /// `groups.read`（用户 2026-11-15「群列表 要开」）：只给 id / 名称 / 成员数。
    ///
    /// 三条硬约束：① 没勾就没有 `groups` 键；② **没有成员明细**（成员 ≈ 好友子集，
    /// 已由 friends.read 单独授权 ⇒ 这里给一遍就是偷渡）；③ 没有任何密钥。
    #[test]
    fn groups_read_delivers_only_id_name_and_member_count() {
        let conn = test_db_with_data();
        let requested = vec!["groups.read".to_string(), "friends.read".to_string()];

        // 只勾 groups.read ⇒ 只有群列表。
        let data = build_delivery_data(
            &conn,
            &requested,
            &["groups.read".to_string()],
            "my-device",
            "sub-1",
        )
        .unwrap();
        assert!(data.get("groups").is_some(), "被允许的 scope 必须交付");
        assert!(data.get("friends").is_none(), "没被允许的 scope 不得交付");
        let groups = data.get("groups").unwrap().as_array().unwrap();
        assert_eq!(groups.len(), 1);
        let g = &groups[0];
        assert_eq!(g.get("group_id").unwrap(), "g1");
        assert_eq!(g.get("name").unwrap(), "小院");
        assert_eq!(g.get("member_count").unwrap(), 2);
        assert!(g.get("members").is_none(), "群载荷不得含成员明细");
        assert!(g.get("creator").is_none(), "群载荷不得含创建者明细");
        assert!(
            !g.as_object().unwrap().keys().any(|k| k.contains("key")),
            "群载荷不得含任何密钥字段"
        );

        // 没勾 ⇒ 连键都没有（不是空数组）。
        let none = build_delivery_data(&conn, &requested, &[], "my-device", "sub-1").unwrap();
        assert!(none.get("groups").is_none(), "没勾就不许有 groups 键");
    }

    /// 与 authenticate 同一套「先登录后绑定」：sync 无绑定也自动首绑，且只在用户确认页
    /// 勾选 scope 后交付数据（交付内容见 build_delivery_data 的判据，这里只钉绑定与断言形状）。
    #[test]
    fn sync_without_binding_first_binds_and_signs() {
        let conn = test_db();
        let (assertion, info, _claims, data) = prepare_assertion(
            &conn,
            &pending("sync", vec!["device_subject".into()]),
            false,
            1_000,
            "my-device",
            &[],
        )
        .unwrap();
        assert_eq!(info.status, "pending_registration", "回调前绝不提前写 active");
        assert_eq!(assertion.split('.').count(), 3, "JWS 三段");
        // 交付数据的 subject 必须与绑定 subject 一致（RP 用它关联账号）。
        let data = data.expect("sync 必须产出交付数据");
        assert_eq!(data.get("subject").and_then(|v| v.as_str()), Some(info.pairwise_subject.as_str()));
    }

    /// 撤销端点的解析：空串 = 该 RP 没提供（老 RP 兼容，不是失败）。
    #[test]
    fn revocation_endpoint_absent_is_not_a_failure() {
        let mut meta = da::RpMetadata {
            protocol_version: "1".into(),
            client_id: CLIENT.into(),
            display_name: "示例".into(),
            issuer: ORIGIN.into(),
            request_endpoint: format!("{ORIGIN}/api/device-auth/requests/{{request_id}}"),
            decision_endpoint: format!("{ORIGIN}/api/device-auth/requests/{{request_id}}/decision"),
            poll_endpoint: String::new(),
            revocation_endpoint: String::new(),
            share_receipt_endpoint: String::new(),
            supported_actions: vec!["link".into()],
            supported_claims: vec!["device_subject".into()],
        };
        assert_eq!(revocation_endpoint_of(&meta), None);

        // 空白也当"没提供"（metadata 由对方生成，可能带尾随空白）。
        meta.revocation_endpoint = "   ".into();
        assert_eq!(revocation_endpoint_of(&meta), None);

        let expect = format!("{ORIGIN}/api/device-auth/revoke");
        meta.revocation_endpoint = expect.clone();
        assert_eq!(revocation_endpoint_of(&meta), Some(expect.as_str()));
    }

    /// 拒绝 settlement（P1）：本机已拒绝 / RP 已收到拒绝可区分，且失败保留可重试态。
    #[test]
    fn settle_deny_distinguishes_local_denial_from_rp_ack() {
        let map = Mutex::new(HashMap::new());
        let key = da::pending_key(ORIGIN, CLIENT, "req-1");
        map.lock().unwrap().insert(key.clone(), pending("link", vec![]));

        // RP 未收到拒绝：本机已拒绝、不消费事务（可重试），前端据 rp_notified=false 显示重试入口。
        let (consume_fail, out_fail) = settle_deny(&pending("link", vec![]), ORIGIN.into(), false);
        if consume_fail {
            consume_pending_if(&map, &key, 1);
        }
        assert!(!consume_fail, "RP 未收到 ⇒ 不消费");
        assert!(map.lock().unwrap().contains_key(&key), "失败必须保留可重试态");
        assert_eq!(out_fail.decision, "denied", "保持既有 decision 兼容语义");
        assert!(!out_fail.rp_notified, "前端据此显示重试入口");

        // RP 2xx 确认收到拒绝：消费事务（一次性），rp_notified=true。
        let (consume_ok, out_ok) = settle_deny(&pending("link", vec![]), ORIGIN.into(), true);
        if consume_ok {
            consume_pending_if(&map, &key, 1);
        }
        assert!(consume_ok, "RP 已收到 ⇒ 消费");
        assert!(!map.lock().unwrap().contains_key(&key), "成功后一次性消费");
        assert_eq!(out_ok.decision, "denied");
        assert!(out_ok.rp_notified);
        assert_eq!(out_ok.client_id, CLIENT);
        assert_eq!(out_ok.rp_origin, ORIGIN);
    }

    // ---------------- #1 可重试批准 + 同 RP 排队 ----------------

    /// 反例自证（#1 核心）：RP 回写失败时**绝不消费**事务 —— 保留可重试态，不丢事务、不假授权。
    /// 把「先消费再回写」的旧写法搬回来，这条立刻红。
    #[tokio::test]
    async fn approve_keeps_pending_retryable_on_post_failure() {
        let map = Mutex::new(HashMap::new());
        let locks = Mutex::new(HashMap::new());
        let p = pending("link", vec!["device_subject".into()]);
        let key = da::pending_key(ORIGIN, CLIENT, "req-1");
        map.lock().unwrap().insert(key.clone(), p.clone());
        let err = run_approval(
            &map, &locks, &key, p.generation, &da::rp_queue_key(ORIGIN, CLIENT), 1_000,
            |_| async { Ok(json!({"decision": "approve"})) },
            |_| async { Err(error_codes::coded(error_codes::DEVICE_AUTH_NETWORK, "回写失败")) },
        ).await.unwrap_err();
        assert!(err.contains("DEVICE_AUTH_NETWORK"));
        assert!(map.lock().unwrap().contains_key(&key), "POST 失败必须保留可重试态，不丢事务");
    }

    /// RP 回写 2xx 后**才**消费事务（一次性，防重放）。
    #[tokio::test]
    async fn approve_consumes_pending_only_after_post_success() {
        let map = Mutex::new(HashMap::new());
        let locks = Mutex::new(HashMap::new());
        let p = pending("link", vec!["device_subject".into()]);
        let key = da::pending_key(ORIGIN, CLIENT, "req-1");
        map.lock().unwrap().insert(key.clone(), p.clone());
        run_approval(
            &map, &locks, &key, p.generation, &da::rp_queue_key(ORIGIN, CLIENT), 1_000,
            |_| async { Ok(json!({"decision": "approve"})) },
            |_| async { Ok(()) },
        ).await.unwrap();
        assert!(!map.lock().unwrap().contains_key(&key), "RP 2xx 后才消费事务");
    }

    /// 代际对账（#8）：事务被同键重插（代际推进）后，旧在途批准必须放弃，且不消费现有事务。
    #[tokio::test]
    async fn approve_rejects_stale_generation() {
        let map = Mutex::new(HashMap::new());
        let locks = Mutex::new(HashMap::new());
        let p = pending("link", vec!["device_subject".into()]); // generation = 1
        let key = da::pending_key(ORIGIN, CLIENT, "req-1");
        map.lock().unwrap().insert(key.clone(), p.clone());
        let err = run_approval(
            &map, &locks, &key, 0, &da::rp_queue_key(ORIGIN, CLIENT), 1_000,
            |_| async { Ok(json!({})) },
            |_| async { Ok(()) },
        ).await.unwrap_err();
        assert!(err.contains("DEVICE_AUTH_REPLAYED"));
        assert!(map.lock().unwrap().contains_key(&key), "代际不符不许消费现有事务");
    }

    /// 清数据后在途批准对账失败（#8）：清表 + 推进代际 ⇒ 排队中的批准不再回写已清事务。
    #[tokio::test]
    async fn approve_after_data_cleared_is_rejected() {
        let map = Mutex::new(HashMap::new());
        let locks = Mutex::new(HashMap::new());
        let gen = AtomicU64::new(1);
        let p = pending("link", vec!["device_subject".into()]);
        let key = da::pending_key(ORIGIN, CLIENT, "req-1");
        map.lock().unwrap().insert(key.clone(), p.clone());
        clear_device_auth_pending(&map, &gen);
        assert!(map.lock().unwrap().is_empty());
        let err = run_approval(
            &map, &locks, &key, p.generation, &da::rp_queue_key(ORIGIN, CLIENT), 1_000,
            |_| async { Ok(json!({})) },
            |_| async { Ok(()) },
        ).await.unwrap_err();
        assert!(err.contains("DEVICE_AUTH_REPLAYED"), "清数据后在途批准必须对账失败");
    }

    /// 同一 RP 的多个批准**排队依次处理**（#1，用户选定排队而非单飞拒绝）：
    /// 两条事务并发批准，回写期间在途数恒为 1（绝不重叠）。把排队锁去掉即红。
    #[tokio::test]
    async fn same_rp_approvals_serialize() {
        use std::sync::atomic::AtomicUsize;
        let map = Mutex::new(HashMap::new());
        let locks = Mutex::new(HashMap::new());
        let inflight = Arc::new(AtomicUsize::new(0));
        let max_seen = Arc::new(AtomicUsize::new(0));
        for rid in ["req-a", "req-b"] {
            let mut p = pending("link", vec!["device_subject".into()]);
            p.request.request_id = rid.into();
            map.lock().unwrap().insert(da::pending_key(ORIGIN, CLIENT, rid), p);
        }
        let qk = da::rp_queue_key(ORIGIN, CLIENT);
        let key_a = da::pending_key(ORIGIN, CLIENT, "req-a");
        let key_b = da::pending_key(ORIGIN, CLIENT, "req-b");
        let make_post = || {
            let inf = inflight.clone();
            let mx = max_seen.clone();
            move |_| {
                let inf = inf.clone();
                let mx = mx.clone();
                async move {
                    let n = inf.fetch_add(1, Ordering::SeqCst) + 1;
                    mx.fetch_max(n, Ordering::SeqCst);
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    inf.fetch_sub(1, Ordering::SeqCst);
                    Ok(())
                }
            }
        };
        let (a, b) = tokio::join!(
            run_approval(&map, &locks, &key_a, 1, &qk, 1_000,
                |_| async { Ok(json!({})) }, make_post()),
            run_approval(&map, &locks, &key_b, 1, &qk, 1_000,
                |_| async { Ok(json!({})) }, make_post()),
        );
        a.unwrap();
        b.unwrap();
        assert_eq!(max_seen.load(Ordering::SeqCst), 1, "同一 RP 的批准必须依次处理，绝不重叠");
        assert!(map.lock().unwrap().is_empty(), "两条都成功后都消费");
    }

    /// 复合键防撞（#8）：不同 RP 复用同一 request_id 不许互相顶掉。
    #[test]
    fn pending_key_is_composite_and_collision_safe() {
        let k1 = da::pending_key("https://a.example", "client", "req-1");
        let k2 = da::pending_key("https://b.example", "client", "req-1");
        assert_ne!(k1, k2, "不同 RP 同 request_id 不许撞键");
        assert_eq!(k1, da::pending_key("https://a.example", "client", "req-1"));
        assert_ne!(
            da::rp_queue_key("https://a.example", "c1"),
            da::rp_queue_key("https://a.example", "c2")
        );
    }

    /// 清数据助手：清空待确认事务并推进代际（#8）。
    #[test]
    fn clear_device_auth_pending_empties_and_bumps_generation() {
        let map = Mutex::new(HashMap::new());
        let gen = AtomicU64::new(5);
        map.lock().unwrap().insert(da::pending_key(ORIGIN, CLIENT, "req-1"), pending("link", vec![]));
        clear_device_auth_pending(&map, &gen);
        assert!(map.lock().unwrap().is_empty());
        assert_eq!(gen.load(Ordering::Relaxed), 6, "清数据推进代际，让在途批准对账失败");
    }

    /// 接线判据（#8）：清库路径必须真的调清设备认证待确认事务 —— 删掉那行调用，这条即红。
    #[test]
    fn clear_all_data_wires_device_auth_pending_clear() {
        let src = include_str!("favorites.rs");
        assert!(
            src.contains("clear_device_auth_pending(&s.device_auth_pending, &s.device_auth_generation)"),
            "清库路径必须清设备认证待确认事务（#8），否则清完数据旧确认页仍能复活已清事务"
        );
    }
}