// 职责边界：
// - 聊天历史搜索（search_chat_history —— 全仓唯一一份搜索 IPC，
// -   旧的 search_messages「按会话摘要」那条因零调用点已删，见 CHANGELOG 4.29.41）
// - 搜索结果结构体（ChatSearchMessage/ChatSearchGroup）
// - ⚠️ 原混在 favorites.rs 里，因功能域独立而拆出
/// 「搜索聊天记录」结果页的一条命中。
#[derive(Serialize)]
pub struct ChatSearchMessage {
    pub msg_id: String,
    pub sender_id: String,
    pub sender_name: String,
    pub kind: String,
    pub content: String,
    pub ts: i64,
}

/// 按会话分组的命中（结果页左栏一个会话一行，右栏是它的命中消息）。
#[derive(Serialize)]
pub struct ChatSearchGroup {
    pub conv_id: String,
    pub name: String,
    /// single | group（前端据此决定是否显示发送者昵称）
    pub kind: String,
    pub avatar: Option<String>,
    /// 该会话在**当前筛选条件**下的命中总数（微信式「共 N 条相关聊天记录」）。
    pub total: i64,
    pub latest_ts: i64,
    /// 命中消息（时间倒序；受 `SEARCH_HISTORY_PER_CONV` 限制）。
    pub messages: Vec<ChatSearchMessage>,
}

/// 每个会话在结果页里最多展开多少条命中。用户真正要的是"扫一眼找到那条"，
/// 单个会话几百条既没人看也吃内存；点「进入聊天」才是继续翻的地方。
const SEARCH_HISTORY_PER_CONV: usize = 60;
/// 结果页最多返回多少个会话（左栏列表长度）。
const SEARCH_HISTORY_MAX_CONVS: i64 = 50;
/// 一次检索从库里取回的最大命中数（分组前的硬上限，防全表大结果）。
const SEARCH_HISTORY_MAX_HITS: i64 = 2000;

/// 搜索聊天记录（跨会话，按会话分组）。
///
/// 这里给的是**结果页**的数据形态 —— 每个会话的命中总数 + 命中消息列表（含发送者），
/// 并支持微信搜索页那两个筛选：发送人、日期区间。
/// （曾经还有一条更粗的 `search_messages`：只回"哪些会话命中"。它没有任何调用点，
///   已于 4.29.41 删除 —— 两份搜索查询共用 `escape_like`，留着就是第二条会漂移的平行实现。）
///
/// 为什么是 `async` + `spawn_blocking`（10-22 审计 R-18 的一处，与 `helpers.rs::copy_file` 同一条修法）：
/// `#[tauri::command(async)]` 挂在**同步 fn** 上不是豁免 —— 宏把整个函数体放进
/// `async_runtime::spawn` 的 future 里，跑的是 tokio **worker**（`blocking_commands_run_off_the_main_thread`
/// 那条规则式守卫的自述也是这句）。而这条命令是**一次带 LIKE 的全表扫描**（最多 2000 命中）
/// 再加一轮批量点查，两段都持 db 那唯一一条连接的锁。
/// 搜索框每敲一个字就打一次它 ⇒ 它同时是两种症状的来源：**打字发涩**（前端等回）与
/// **全应用等锁**（其它读排在同一条 db 锁后面）。修法只换执行线程，签名与错误出口一字未改。
#[tauri::command(async)]
pub async fn search_chat_history(
    state: State<'_, Arc<AppState>>,
    keyword: String,
    sender_id: Option<String>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
) -> Result<Vec<ChatSearchGroup>, String> {
    let s = state.inner().clone();
    tokio::task::spawn_blocking(move || {
        search_chat_history_blocking(s, keyword, sender_id, since_ms, until_ms)
    })
    .await
    .unwrap_or_else(|e| Err(format!("聊天记录检索被线程池中断: {e}")))
}

fn search_chat_history_blocking(
    s: Arc<AppState>,
    keyword: String,
    sender_id: Option<String>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
) -> Result<Vec<ChatSearchGroup>, String> {
    // 关键词长度保护（UTF-8 安全截断）
    let keyword: String = keyword.chars().take(MAX_SEARCH_LEN).collect();
    if keyword.trim().is_empty() {
        return Ok(Vec::new());
    }
    let sender = sender_id.filter(|v| !v.is_empty());

    let hits = {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        db::search_history(
            &dbc,
            &keyword,
            sender.as_deref(),
            since_ms,
            until_ms,
            SEARCH_HISTORY_MAX_HITS,
        )
        .map_err(|e| e.to_string())?
    };

    // 分组（保持查询的 ts DESC 顺序 ⇒ 组内消息与左栏顺序都是"最新在前"），
    // 同时收集唯一发送者集合，供元数据批量预取。
    let mut order: Vec<String> = Vec::new();
    let mut grouped: std::collections::HashMap<String, Vec<db::ChatSearchHit>> =
        std::collections::HashMap::new();
    let mut sender_ids: Vec<String> = Vec::new();
    for h in hits {
        if !grouped.contains_key(&h.conv_id) {
            order.push(h.conv_id.clone());
        }
        if !sender_ids.contains(&h.sender_id) {
            sender_ids.push(h.sender_id.clone());
        }
        grouped.entry(h.conv_id.clone()).or_default().push(h);
    }

    // 元数据批量预取（审计 2.1c）：旧形状每个会话 conversation_meta()、每条命中
    // sender_display_name() 各抢一次 db 锁 —— 50 会话 × 60 条命中 ≈ 3000 次锁往返，
    // 库越大越卡。现在 db 一把锁查齐全部点查，peers 一把锁补非好友昵称（两锁不叠加）。
    let conv_list: Vec<String> = order
        .iter()
        .take(SEARCH_HISTORY_MAX_CONVS as usize)
        .cloned()
        .collect();
    let meta = SearchMeta::prefetch(&s, &conv_list, &sender_ids);

    let mut out = Vec::new();
    for conv_id in order.into_iter().take(SEARCH_HISTORY_MAX_CONVS as usize) {
        let Some(list) = grouped.remove(&conv_id) else {
            continue;
        };
        let total = list.first().map(|h| h.total).unwrap_or(0);
        let latest_ts = list.first().map(|h| h.ts).unwrap_or(0);
        let (name, kind, avatar) = meta.conv_meta(&conv_id);
        let messages = list
            .into_iter()
            .take(SEARCH_HISTORY_PER_CONV)
            .map(|h| ChatSearchMessage {
                sender_name: meta.sender_name(&h.sender_id),
                msg_id: h.msg_id,
                sender_id: h.sender_id,
                kind: h.kind,
                content: h.content,
                ts: h.ts,
            })
            .collect();
        out.push(ChatSearchGroup {
            conv_id,
            name,
            kind,
            avatar,
            total,
            latest_ts,
            messages,
        });
    }
    Ok(out)
}

/// 会话/发送者元数据的批量预取缓存。
///
/// 语义与原 `conversation_meta` / `sender_display_name` 逐条版本完全一致：
/// 会话名/头像/类型（群读 groups、单聊读好友、自聊读本机）；
/// 发送者名（自己→昵称，好友→好友昵称，其它→peers 昵称，都 miss→设备 id 前 8 位）。
struct SearchMeta {
    conv: std::collections::HashMap<String, (String, String, Option<String>)>,
    sender: std::collections::HashMap<String, String>,
}

impl SearchMeta {
    fn prefetch(s: &AppState, conv_ids: &[String], sender_ids: &[String]) -> Self {
        let nickname = s.nickname.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let mut meta = {
            let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
            prefetch_meta_from_db(
                &dbc,
                &s.device_id,
                &s.self_display_name(),
                s.self_avatar(),
                &nickname,
                conv_ids,
                sender_ids,
            )
        };
        // 非好友（群内陌生人 / 已删好友）回落 peers 昵称 —— db 锁已释放，两锁不叠加。
        {
            let peers = s.peers.lock().unwrap_or_else(|e| e.into_inner());
            for sid in sender_ids {
                if meta.sender.contains_key(sid) {
                    continue;
                }
                if let Some(p) = peers.get(sid) {
                    if !p.nickname.is_empty() {
                        meta.sender.insert(sid.clone(), p.nickname.clone());
                    }
                }
            }
        }
        Self {
            conv: meta.conv,
            sender: meta.sender,
        }
    }

    fn conv_meta(&self, conv_id: &str) -> (String, String, Option<String>) {
        self.conv
            .get(conv_id)
            .cloned()
            .unwrap_or_else(|| (conv_id.to_string(), "single".to_string(), None))
    }

    /// 发送者的显示名；预取也 miss（预取列表不该漏，防御）→ 设备 id 前 8 位。
    fn sender_name(&self, sender_id: &str) -> String {
        self.sender
            .get(sender_id)
            .cloned()
            .unwrap_or_else(|| sender_id.chars().take(8).collect())
    }
}

fn prefetch_meta_from_db(
    dbc: &rusqlite::Connection,
    device_id: &str,
    self_name: &str,
    self_avatar: Option<String>,
    nickname: &str,
    conv_ids: &[String],
    sender_ids: &[String],
) -> SearchMeta {
    let mut conv = std::collections::HashMap::new();
    let mut sender = std::collections::HashMap::new();
    let mut friend_ids: Vec<String> = conv_ids
        .iter()
        .filter(|id| id.as_str() != device_id && !id.starts_with("group:"))
        .cloned()
        .chain(
            sender_ids
                .iter()
                .filter(|id| id.as_str() != device_id)
                .cloned(),
        )
        .collect();
    friend_ids.sort();
    friend_ids.dedup();
    let group_ids: Vec<String> = conv_ids
        .iter()
        .filter_map(|id| id.strip_prefix("group:").map(str::to_string))
        .collect();
    if !friend_ids.is_empty() {
        let marks = std::iter::repeat("?").take(friend_ids.len())
            .collect::<Vec<_>>()
            .join(",");
        if let Ok(mut stmt) = dbc.prepare(&format!(
            "SELECT device_id, nickname, avatar FROM friends WHERE device_id IN ({marks})"
        )) {
            if let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(friend_ids.iter()), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            }) {
                for row in rows.flatten() {
                    let (id, name, avatar) = row;
                    if sender_ids.contains(&id) {
                        sender.insert(id.clone(), name.clone());
                    }
                    if conv_ids.contains(&id) {
                        conv.insert(id, (name, "single".into(), avatar));
                    }
                }
            }
        }
    }
    if !group_ids.is_empty() {
        let marks = std::iter::repeat("?").take(group_ids.len())
            .collect::<Vec<_>>()
            .join(",");
        if let Ok(mut stmt) = dbc.prepare(&format!(
            "SELECT id, name FROM groups WHERE id IN ({marks})"
        )) {
            if let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(group_ids.iter()), |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            }) {
                for row in rows.flatten() {
                    let (id, name) = row;
                    conv.insert(format!("group:{id}"), (name, "group".into(), None));
                }
            }
        }
    }
    for id in conv_ids {
        if conv.contains_key(id) {
            continue;
        }
        if id == device_id {
            conv.insert(id.clone(), (self_name.into(), "single".into(), self_avatar.clone()));
        } else {
            let kind = if id.starts_with("group:") {
                "group"
            } else {
                "single"
            };
            conv.insert(id.clone(), (id.clone(), kind.into(), None));
        }
    }
    for sid in sender_ids {
        if sid == device_id {
            sender.insert(sid.clone(), nickname.into());
        }
    }
    SearchMeta { conv, sender }
}

#[cfg(test)]
mod search_meta_batch_tests {
    use super::prefetch_meta_from_db;
    use rusqlite::Connection;

    #[test]
    fn batched_search_meta_matches_point_lookups_with_two_in_queries() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(crate::db::SCHEMA).unwrap();
        conn.execute_batch(
            "
            INSERT INTO friends(device_id,nickname,avatar,added_at)
              VALUES ('friend','好友','avatar',1),('stranger','陌生人',NULL,1);
            INSERT INTO groups(id,name,creator,created_at)
              VALUES ('g','群名','me',1),('unused','没命中','me',1);
        ",
        )
        .unwrap();
        let convs = vec![
            "me".into(),
            "friend".into(),
            "group:g".into(),
            "missing".into(),
            "group:gone".into(),
        ];
        let senders = vec![
            "me".into(),
            "friend".into(),
            "stranger".into(),
            "unknown".into(),
        ];
        let meta = prefetch_meta_from_db(
            &conn,
            "me",
            "我",
            Some("self-avatar".into()),
            "昵称",
            &convs,
            &senders,
        );
        assert_eq!(
            meta.conv_meta("me"),
            ("我".into(), "single".into(), Some("self-avatar".into()))
        );
        assert_eq!(
            meta.conv_meta("friend"),
            ("好友".into(), "single".into(), Some("avatar".into()))
        );
        assert_eq!(
            meta.conv_meta("group:g"),
            ("群名".into(), "group".into(), None)
        );
        assert_eq!(
            meta.conv_meta("missing"),
            ("missing".into(), "single".into(), None)
        );
        assert_eq!(
            meta.conv_meta("group:gone"),
            ("group:gone".into(), "group".into(), None)
        );
        assert_eq!(meta.sender_name("me"), "昵称");
        assert_eq!(meta.sender_name("friend"), "好友");
        assert_eq!(meta.sender_name("stranger"), "陌生人");
        assert_eq!(meta.sender_name("unknown"), "unknown");
        let src = include_str!("chat_search.rs");
        let body = src
            .split("fn prefetch_meta_from_db(")
            .nth(1)
            .unwrap()
            .split(
                "
}
",
            )
            .next()
            .unwrap();
        assert!(
            !body.contains("db::get_group"),
            "批量预取不许退回重型 get_group"
        );
        assert_eq!(body.matches(" WHERE device_id IN (").count(), 1);
        assert_eq!(body.matches(" WHERE id IN (").count(), 1);
    }
}
