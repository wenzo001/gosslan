// 职责边界：
// - 设置持久化（get/set_settings）
// - 语言切换、蓝牙权限、恢复默认
// ---------------- 应用偏好设置（本地持久化） ----------------

/// 应用偏好：外观、网卡选择等。持久化到本地 SQLite，重启后恢复。
#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub theme_color: Option<String>,
    pub font_family: Option<String>,
    pub dark_mode: Option<bool>,
    /// 外观模式："system" | "light" | "dark"。缺省视为 "system"（跟随系统）。
    /// 与 `dark_mode` 的关系：`appearance_mode` 是**用户意图**，`dark_mode` 是**解析后的结果**
    /// （跟随系统时由前端按系统偏好解析后回写），二者同时持久化，互不冲突。
    pub appearance_mode: Option<String>,
    /// 桌面通知开关（缺省视为开启——否则用户会漏消息且不知道有开关）。
    pub notify_enabled: Option<bool>,
    /// 通知是否显示消息正文（隐私：关掉后只显示"收到新消息"，锁屏/通知中心不泄内容）。
    pub notify_show_content: Option<bool>,
    /// 群任务截止提醒（ADR-0026 S5；缺省视为开启）。
    ///
    /// 与通知总开关分开：用户可能只想关掉任务到期提醒，而保留聊天消息通知。
    pub todo_reminder_enabled: Option<bool>,
    /// 强提醒到达时是否播放系统通知声音（缺省开）。声音由**操作系统通知通道**播放，
    /// 因此系统静音 / 勿扰 / 通知关闭时天然不响，应用不另造播放器。
    pub remind_sound: Option<bool>,
    /// 强提醒到达时是否振动（缺省开；仅支持振动的设备/平台生效）。
    pub remind_vibrate: Option<bool>,
    /// 逐群免打扰：JSON 对象，key 为 group_id，value 为 boolean。
    pub group_dnd: Option<String>,
    /// 界面语言："zh-CN" | "en-US"。缺省视为 "zh-CN"。
    pub language: Option<String>,
    pub bind_ip: Option<String>,
    /// 聊天显示样式 JSON：{"preset":"classic","fontSize":"md","compact":true}
    pub chat_style: Option<String>,
    /// 对端样式表 JSON（device_id -> style JSON）。仅由后端在收到 ChatStyle 消息时写入，
    /// 前端只读；save_settings 忽略该字段。
    pub peer_styles: Option<String>,
    /// 中继授权策略："off" | "friends" | "allowlist" | "all"。
    ///
    /// 缺省/脏值 = `all` —— **与今天的行为完全一致**（多跳转发一直是无条件的）。
    /// 为什么默认不是更"安全"的 off：跨跳投递（A—B—C 且 A/C 无直连）依赖中间节点转发，
    /// 默认关掉会让已有拓扑静默丢消息（红线 §8.1 #3：不得在重构里顺手改变传播语义）。
    /// 想限制中继的用户在设置里显式选择。见 `mesh/relay_policy.rs` 与 ADR-0016。
    pub relay_policy: Option<String>,
    /// 中继白名单（JSON 字符串数组，`allowlist` 策略用）。
    pub relay_allowlist: Option<String>,
}

/// e2ee_enabled 键保留在 reset 链中仅为清理 v0.10.0 及更早版本的残留值；
/// v0.11.0 起 E2EE 恒开、不可关闭，该键不再被读写。
pub(crate) const SETTINGS_KEYS: [&str; 17] = [
    "theme_color",
    "font_family",
    "dark_mode",
    "appearance_mode",
    "notify_enabled",
    "notify_show_content",
    "todo_reminder_enabled",
    "remind_sound",
    "remind_vibrate",
    "group_dnd",
    "language",
    "bind_ip",
    "chat_style",
    "e2ee_enabled",
    "lan_enabled",
    "relay_policy",
    "relay_allowlist",
];

/// 把「变了的键」读成前端可以直接应用的一小块快照（键名与 `Settings` 的 camelCase 一致）。
///
/// 为什么要有它：`settings-changed` 以前是无载荷事件，接收方只能整份重拉
/// （`get_settings` + `get_device_info` + `get_share_dir`）。带上这一小块之后，
/// 另一个窗口**零 IPC** 就能把界面改对 —— 用户要求"界面响应速度高于一切"，
/// 跨窗口这条路径同样适用。
///
/// **调用约定**：请在**持有 db 锁时**调用，把结果交给
/// `AppState::notify_settings_changed(changed, origin, values)` —— 那里刻意不再自己加锁
/// （std Mutex 不可重入，否则与持锁调用点死锁）。
///
/// 只处理"值能放进 `Settings` 形状里"的键；`nickname`/`avatar`/`shareDir`/`downloadsDir`
/// 不在 `Settings` 里（它们是资料/目录），前端看到这些键会各自做一次**定向**重拉。
pub fn settings_patch_values(db: &rusqlite::Connection, changed: &[&str]) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for key in changed {
        match *key {
            "themeColor" => {
                map.insert(key.to_string(), json!(db::get_setting(db, "theme_color")));
            }
            "fontFamily" => {
                map.insert(key.to_string(), json!(db::get_setting(db, "font_family")));
            }
            "darkMode" => {
                map.insert(
                    key.to_string(),
                    json!(db::get_config_bool_opt(db, "dark_mode")),
                );
            }
            "appearanceMode" => {
                map.insert(
                    key.to_string(),
                    json!(db::get_setting(db, "appearance_mode")),
                );
            }
            // 通知两项的缺省是**开**（与 `get_settings` 同口径），否则"没设置过"会被应用成关闭
            "notifyEnabled" => {
                map.insert(
                    key.to_string(),
                    json!(db::get_config_bool(db, "notify_enabled", true)),
                );
            }
            "notifyShowContent" => {
                map.insert(
                    key.to_string(),
                    json!(db::get_config_bool(db, "notify_show_content", true)),
                );
            }
            // 任务截止提醒同样缺省开（与 get_settings 同口径）。
            "todoReminderEnabled" => {
                map.insert(
                    key.to_string(),
                    json!(db::get_config_bool(db, "todo_reminder_enabled", true)),
                );
            }
            // 强提醒声音/振动缺省也是**开**（与 get_settings 同口径）
            "remindSound" => {
                map.insert(
                    key.to_string(),
                    json!(db::get_config_bool(db, "remind_sound", true)),
                );
            }
            "remindVibrate" => {
                map.insert(
                    key.to_string(),
                    json!(db::get_config_bool(db, "remind_vibrate", true)),
                );
            }
            "groupDnd" => {
                map.insert(key.to_string(), json!(db::get_setting(db, "group_dnd")));
            }
            "language" => {
                map.insert(key.to_string(), json!(db::get_setting(db, "language")));
            }
            "bindIp" => {
                map.insert(key.to_string(), json!(db::get_setting(db, "bind_ip")));
            }
            "chatStyle" => {
                map.insert(key.to_string(), json!(db::get_setting(db, "chat_style")));
            }
            "peerStyles" => {
                map.insert(
                    key.to_string(),
                    json!(db::get_setting(db, "chat_peer_styles")),
                );
            }
            "relayPolicy" => {
                map.insert(key.to_string(), json!(db::get_setting(db, "relay_policy")));
            }
            "relayAllowlist" => {
                map.insert(
                    key.to_string(),
                    json!(db::get_setting(db, "relay_allowlist")),
                );
            }
            "retentionDays" => {
                map.insert(key.to_string(), json!(db::get_setting(db, RETENTION_KEY)));
            }
            "maxBytes" => {
                map.insert(key.to_string(), json!(db::get_setting(db, MAX_BYTES_KEY)));
            }
            // nickname/avatar/shareDir/downloadsDir：不在 `Settings` 形状里，前端定向重拉。
            _ => {}
        }
    }
    serde_json::Value::Object(map)
}

/// appearance_mode 的合法取值：脏值一律忽略（宁可回落"跟随系统"，也不要写进库）。
const APPEARANCE_MODES: [&str; 3] = ["system", "light", "dark"];

/// language 的合法取值：脏值一律忽略（回落"跟随系统"）。
/// "system" = 前端按系统语言决定（zh* → 中文，其余 → 英文）。
const LANGUAGES: [&str; 3] = ["system", "zh-CN", "en-US"];

/// relay_policy 的合法取值（与 `mesh::relay_policy::RelayPolicy::as_str` 一一对应）。
const RELAY_POLICIES: [&str; 4] = ["off", "friends", "allowlist", "all"];

/// 把前端**解析后**的界面语言推给后端。
///
/// 两个用途：
/// 1. 重建 macOS 菜单栏 —— 原生控件的文案不归 WebView 管；
/// 2. **后端自己生成的文案**（群成员变更 / 文件下载 / 托盘提示 / 窗口标题）按它选语言
///    （见 `AppState::is_zh`）。「跟随系统」的解析规则只在前端有一份，后端的兜底判断在
///    Windows 上恒为「否」—— 用户 2026-09-16 实测的「加群提示是英文」就是这个缺口。
///
/// 前端在**启动完成**与每次切换语言时各推一次（启动那次在 `app.init()` 里，不能被
/// `if (has("language"))` 挡住：从没改过语言的用户库里根本没这个键）。
///
/// 非 macOS 平台下菜单模块整体不编译，所以这里必须 cfg 掉那部分（保留命令本身，
/// 让前端调用在其它平台也能拿到 Ok —— 前端不需要按平台分支）。
#[tauri::command(async)]
pub fn set_ui_language(
    app: tauri::AppHandle,
    state: State<'_, Arc<AppState>>,
    lang: String,
) -> Result<(), String> {
    // 先记下解析结果：它同时是 macOS 菜单、托盘菜单与后端文案的语言依据。
    state.set_ui_language_hint(&lang);
    #[cfg(target_os = "macos")]
    {
        crate::menu::apply(&app, crate::menu::UiLang::parse(&lang)).map_err(|e| e.to_string())?;
    }
    // 托盘菜单/tooltip 只在启动时按当时语言建一次 ⇒ 切换语言后在这里重建，
    // 否则英文界面会一直挂着中文托盘菜单（Windows / macOS 都有托盘）。
    #[cfg(desktop)]
    {
        crate::tray::refresh_for_language(&app);
        // 原生窗口标题也跟语言：中文「小院儿」/ 英文 "Gosslan"。
        // `tauri.conf.json` 里的静态标题是英文默认值；启动与每次切换语言都会推一次，
        // 所以重启后第一次 `set_ui_language` 就会把中文环境改回「小院儿」。
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.set_title(&state.display_name());
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = &lang;
    }
    // ⚠️ 这里**刻意不发** `settings-changed`。
    //
    // 以前它发（无载荷、广播），于是形成过一个**事件乒乓**：另一个窗口收到 → 重拉设置 →
    // `applySettingsSnapshot` 结尾无条件 `pushUiLanguage()` → 又调回这条命令 → 再发一次
    // ⇒ 两个窗口互相触发，高频 IPC 环（"界面响应速度高于一切"最怕这个）。
    // 语言变更的**事实来源**是 `save_settings`（前端每次切语言都会调它，patch 里带
    // language 的值），所以这条命令不负责广播，只做上面两件事。
    let _ = &app;
    Ok(())
}

/// 申请 Android 的运行时权限（「附近的设备」：蓝牙扫描/连接/广播 + 附近的 WiFi 设备）。
///
/// 为什么要有这条命令：Android 12+ 把这些权限都拆成**运行时**权限，不申请的话
/// 局域网发现收不到组播、蓝牙通道也打不开 —— 用户第一次装完必须手动去系统设置里开，
/// 体验很差。现在 App 启动时前端调一次（系统弹框），被拒时提示"去系统设置打开"。
///
/// 非 Android 平台是**空操作**（这些权限在 macOS/iOS/Windows 上不存在或安装即授予）。
#[tauri::command(async)]
pub fn request_ble_permissions() -> Result<(), String> {
    #[cfg(all(target_os = "android", feature = "bluetooth"))]
    {
        return crate::transport::ble_android::request_permissions();
    }
    #[cfg(not(all(target_os = "android", feature = "bluetooth")))]
    {
        Ok(())
    }
}

/// 前端把 JS 异常 / 未处理的 Promise 拒绝送到后端日志。
///
/// 为什么需要它：界面上"点了没反应"最常见的原因就是**一次 JS 异常**
/// （在渲染或事件处理里抛出后，整个交互看起来就死了），而前端异常此前**不留任何痕迹** ——
/// 用户只能描述成"卡住了"，我们无从下手。现在它会出现在「运行日志」里，可以复制给我们。
///
/// ⚠️ 这一行必须带 `code=`：同族的 `report_frontend_slow_op` 写的是 `code=SLOW_OP`，
/// 这里原先只有 `[前端 kind]` 前缀 ⇒ 按码筛日志时前端异常整族都筛不出来
/// （闭环矩阵 F-OBS-010 记的就是这处不一致）。`kind` 是前端给的来源标签，留在同一行里。
pub(crate) fn frontend_error_line(kind: &str, text: &str) -> String {
    format!("code=FRONTEND_ERROR kind={kind} {text}")
}

#[tauri::command(async)]
pub fn log_frontend_error(state: State<'_, Arc<AppState>>, kind: String, text: String) {
    let text: String = text.chars().take(2000).collect();
    state
        .inner()
        .logger
        .warn("ui", frontend_error_line(&kind, &text));
}

#[cfg(test)]
mod frontend_error_line_tests {
    use super::frontend_error_line;

    #[test]
    fn carries_a_named_code_so_the_whole_family_is_filterable() {
        let line = frontend_error_line("unhandledrejection", "boom");
        assert!(line.starts_with("code=FRONTEND_ERROR "), "缺 code= ⇒ 按码筛日志筛不到前端异常：{line}");
        assert!(line.contains("kind=unhandledrejection"), "kind 丢了就分不清来源：{line}");
    }
}

#[cfg(test)]
mod group_dnd_tests {
    use super::valid_group_dnd;

    #[test]
    fn accepts_only_bounded_boolean_maps() {
        assert!(valid_group_dnd(r#"{"g1":true,"g2":false}"#));
        assert!(!valid_group_dnd("[]"));
        assert!(!valid_group_dnd(r#"{"g1":"true"}"#));
        assert!(!valid_group_dnd(r#"{"":true}"#));
    }
}

/// ADR-0026 S5：截止提醒开关的默认值与“恢复默认会清掉它”必须在同一张表里。
#[cfg(test)]
mod todo_reminder_setting_tests {
    use super::*;

    #[test]
    fn todo_reminder_defaults_on_and_is_cleared_by_reset() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);")
            .unwrap();
        // 没设置过 ⇒ 默认开（与 get_settings 的 `.or(Some(true))` 同口径）。
        assert!(crate::db::get_config_bool(&conn, "todo_reminder_enabled", true));
        assert!(
            SETTINGS_KEYS.contains(&"todo_reminder_enabled"),
            "恢复默认会按 SETTINGS_KEYS 逐键删除；漏了它就会留下旧偏好"
        );
        // 设置成 0 ⇒ 读回 false（直接插表，避免与“设置写入必须走 persist_setting”的判据冲突）。
        conn.execute(
            "INSERT INTO settings(key, value) VALUES('todo_reminder_enabled', '0')",
            [],
        )
        .unwrap();
        assert!(!crate::db::get_config_bool(&conn, "todo_reminder_enabled", true));
    }
}

#[tauri::command(async)]
pub async fn get_settings(state: State<'_, Arc<AppState>>) -> Result<Settings, String> {
    let s = state.inner().clone();
    // 十三次单行查询 + 一次 db 锁：整段进阻塞池（审计 R-18；`(async)` 贴同步 `fn` 只是搬到 worker）。
    tokio::task::spawn_blocking(move || -> Result<Settings, String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        Ok(Settings {
            theme_color: db::get_setting(&dbc, "theme_color"),
            font_family: db::get_setting(&dbc, "font_family"),
            dark_mode: db::get_config_bool_opt(&dbc, "dark_mode"),
            appearance_mode: db::get_setting(&dbc, "appearance_mode"),
            // 通知默认开启、默认显示正文：缺省时按 `Some(true)`，旧记录与未设置都能有合理行为。
            notify_enabled: db::get_config_bool_opt(&dbc, "notify_enabled").or(Some(true)),
            notify_show_content: db::get_config_bool_opt(&dbc, "notify_show_content").or(Some(true)),
            todo_reminder_enabled: db::get_config_bool_opt(&dbc, "todo_reminder_enabled")
                .or(Some(true)),
            remind_sound: db::get_config_bool_opt(&dbc, "remind_sound").or(Some(true)),
            remind_vibrate: db::get_config_bool_opt(&dbc, "remind_vibrate").or(Some(true)),
            group_dnd: db::get_setting(&dbc, "group_dnd"),
            language: db::get_setting(&dbc, "language"),
            relay_policy: db::get_setting(&dbc, "relay_policy"),
            relay_allowlist: db::get_setting(&dbc, "relay_allowlist"),
            bind_ip: db::get_setting(&dbc, "bind_ip"),
            chat_style: db::get_setting(&dbc, "chat_style"),
            peer_styles: db::get_setting(&dbc, "chat_peer_styles"),
        })
    })
    .await
    .map_err(|e| format!("设置读取被线程池中断: {e}"))?
}

/// 设置写/删失败必须说清楚**是哪一格**，并留一行带码的日志。
///
/// 以前每处都是 `db::set_setting(..).map_err(|e| e.to_string())?` —— 用户看到的是
/// 「database is locked」，支持侧日志里一行都没有，也不知道是 11 节里的哪一格没存上。
/// 一个码 + `key` 字段（同族多格共用一个码，由 key 定位），与 `GROUP_ACTION_REJECTED` 同口径。
fn persist_setting(
    s: &AppState,
    dbc: &rusqlite::Connection,
    key: &str,
    value: &str,
) -> Result<(), String> {
    db::set_setting(dbc, key, value).map_err(|e| {
        s.logger
            .warn("settings", format!("code=SETTINGS_WRITE_FAILED key={key}：{e}"));
        format!("设置项「{key}」没存上：{e}")
    })
}

/// 恢复默认时逐键删除，同样要说得清是哪一格没清掉。
pub(crate) fn remove_setting(s: &AppState, dbc: &rusqlite::Connection, key: &str) -> Result<(), String> {
    db::delete_setting(dbc, key).map_err(|e| {
        s.logger
            .warn("settings", format!("code=SETTINGS_RESET_FAILED key={key}：{e}"));
        format!("恢复默认时设置项「{key}」没清掉：{e}")
    })
}

fn valid_group_dnd(value: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(value)
        .map(|value| value.as_object().is_some_and(|map| {
            map.len() <= 512 && map.iter().all(|(id, enabled)| {
                !id.is_empty() && id.chars().count() <= 128 && enabled.is_boolean()
            })
        }))
        .unwrap_or(false)
}

#[tauri::command(async)]
pub async fn save_settings(
    state: State<'_, Arc<AppState>>,
    window: tauri::WebviewWindow,
    settings: Settings,
) -> Result<(), String> {
    let s = state.inner().clone();
    // 写库 + 回读 patch + 回读 relay 缓存整段进阻塞池（审计 R-18：这条是"点设置保存"那一下，
    // 而它一持就是十几次 `db::set_setting`）。广播留在 await 之后 —— 发事件不该占着 db 锁。
    let (changed, patch) = tokio::task::spawn_blocking(move || -> Result<(Vec<&'static str>, serde_json::Value), String> {
        let dbc = s.db.lock().unwrap_or_else(|e| e.into_inner());
        // 一边写一边记"哪些键真的被这次调用写了" —— 事件只带这一小块（见 `SettingsPatch`）。
        let mut changed: Vec<&str> = Vec::new();
        if let Some(v) = settings.theme_color {
            persist_setting(&s, &dbc, "theme_color", &v)?;
            changed.push("themeColor");
        }
        if let Some(v) = settings.font_family {
            persist_setting(&s, &dbc, "font_family", &v)?;
            changed.push("fontFamily");
        }
        if let Some(v) = settings.dark_mode {
            persist_setting(&s, &dbc, "dark_mode", if v { "1" } else { "0" })?;
            changed.push("darkMode");
        }
        if let Some(v) = settings.appearance_mode {
            if APPEARANCE_MODES.contains(&v.as_str()) {
                persist_setting(&s, &dbc, "appearance_mode", &v)?;
                changed.push("appearanceMode");
            }
        }
        if let Some(v) = settings.notify_enabled {
            persist_setting(&s, &dbc, "notify_enabled", if v { "1" } else { "0" })?;
            // 热路径缓存同步（is_zh/notify 同一套纪律，审计 2.1i）
            s.cache_notify_enabled(v);
            changed.push("notifyEnabled");
        }
        if let Some(v) = settings.notify_show_content {
            persist_setting(&s, &dbc, "notify_show_content", if v { "1" } else { "0" })?;
            changed.push("notifyShowContent");
        }
        if let Some(v) = settings.todo_reminder_enabled {
            persist_setting(
                &s,
                &dbc,
                "todo_reminder_enabled",
                if v { "1" } else { "0" },
            )?;
            changed.push("todoReminderEnabled");
        }
        if let Some(v) = settings.remind_sound {
            persist_setting(&s, &dbc, "remind_sound", if v { "1" } else { "0" })?;
            changed.push("remindSound");
        }
        if let Some(v) = settings.remind_vibrate {
            persist_setting(&s, &dbc, "remind_vibrate", if v { "1" } else { "0" })?;
            changed.push("remindVibrate");
        }
        if let Some(v) = settings.group_dnd {
            if valid_group_dnd(&v) {
                persist_setting(&s, &dbc, "group_dnd", &v)?;
                changed.push("groupDnd");
            }
        }
        if let Some(v) = settings.language {
            if LANGUAGES.contains(&v.as_str()) {
                persist_setting(&s, &dbc, "language", &v)?;
                // 热路径缓存同步（is_zh 零锁读，审计 2.1i）
                s.cache_lang_pref(&v);
                changed.push("language");
            }
        }
        if let Some(v) = settings.bind_ip {
            persist_setting(&s, &dbc, "bind_ip", &v)?;
            changed.push("bindIp");
        }
        if let Some(v) = settings.chat_style {
            persist_setting(&s, &dbc, "chat_style", &v)?;
            changed.push("chatStyle");
        }
        // 中继授权：脏值一律忽略（宁可维持现状，也不要写进库让传播语义变得不可预期）
        if let Some(v) = settings.relay_policy.as_deref() {
            if RELAY_POLICIES.contains(&v) {
                persist_setting(&s, &dbc, "relay_policy", v)?;
                changed.push("relayPolicy");
            }
        }
        if let Some(v) = settings.relay_allowlist.as_deref() {
            // 只接受合法 JSON 数组：写进脏值会让 RelayConfig::parse 静默退化成空表，
            // 用户会看到"白名单明明填了却不生效"。
            if serde_json::from_str::<Vec<String>>(v).is_ok() {
                persist_setting(&s, &dbc, "relay_allowlist", v)?;
                changed.push("relayAllowlist");
            }
        }
        // patch 在**持锁时**读好（见 settings_patch_values 的调用约定：那边不再自己加锁，
        // 否则与这里仍持有的锁死锁）。
        let patch = settings_patch_values(&dbc, &changed);
        // 回读一遍写进内存缓存（转发路径热读，不能每次去锁 SQLite）。
        // ⚠️ 先放掉 DB 锁再更新缓存：避免与转发路径形成锁顺序纠缠。
        let relay = crate::mesh::relay_policy::RelayConfig::parse(
            db::get_setting(&dbc, "relay_policy").as_deref(),
            db::get_setting(&dbc, "relay_allowlist").as_deref(),
        );
        drop(dbc);
        s.set_relay_policy_config(relay);
        Ok((changed, patch))
    })
    .await
    .map_err(|e| format!("设置保存被线程池中断: {e}"))??;
    // 只把**变了的键**发给**另一个窗口**（发起窗口自己已经应用过了，不回发）。
    state.notify_settings_changed(&changed, Some(window.label()), patch);
    Ok(())
}

/// 恢复默认设置：只清非身份偏好；昵称、头像、身份、好友与聊天明确保留。
#[tauri::command(async)]
pub fn reset_settings(
    state: State<'_, Arc<AppState>>,
    window: tauri::WebviewWindow,
) -> Result<(), String> {
    crate::commands::reset_nonidentity_settings(state.inner(), window.label())
}

/// 广播本机聊天样式到所有已连接节点（样式变更即调用，对方设备与好友同步收到）。
#[tauri::command]
pub async fn broadcast_chat_style(
    state: State<'_, Arc<AppState>>,
    style: String,
) -> Result<(), String> {
    let s = state.inner();
    let msg = Message::ChatStyle {
        from: s.device_id.clone(),
        to: None,
        style,
    };
    // 同 update_profile：锁内只克隆发送端，发送在锁外做 —— 否则一条拥塞链路
    // 就能握着全局 links 锁把整个网络层（含自愈用的看门狗）拖死。
    let targets = {
        let links = s.links.lock().await;
        links
            .values()
            .flatten()
            .map(|link| {
                // 分类表唯一来源：内联大载荷的风格帧降级 Low，不占聊天道
                use crate::network::dispatch::MessagePriority::*;
                match crate::network::dispatch::message_priority(&msg) {
                    High => link.high.clone(),
                    Normal => link.normal.clone(),
                    Low => link.low.clone(),
                }
            })
            .collect::<Vec<_>>()
    };
    for tx in &targets {
        let _ = tx.send(msg.clone()).await;
    }
    Ok(())
}
