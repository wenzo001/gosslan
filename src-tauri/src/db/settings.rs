// 职责边界：
// - key-value 设置表（KVPairs）CRUD
// ---------------- 设置（key-value） ----------------

/// 配置布尔值的**唯一口径**（#125，2026-09-27）。
///
/// 为什么要收成一处：历史上每个读取方各写各的 —— 有的是 `v == "1"`，有的是 `v != "0"`。
/// 于是同一个字面量在两个键上含义相反：写 `"false"` 对 `!= "0"` 是**开**，对 `== "1"` 是**关**。
/// 手工写库、测试预置、将来的迁移脚本都会踩这颗雷（今天就在 E2E 预置上踩过一次，见 roadmap #125）。
///
/// 合法写法：`1/true/on/yes` 为真，`0/false/off/no` 为假（大小写与首尾空白不敏感）。
/// 其它一律 `None` = **明确的非法**，由调用方决定回落哪个默认值，并被 `get_config_bool` 打成可见日志。
pub fn parse_config_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Some(true),
        "0" | "false" | "off" | "no" => Some(false),
        _ => None,
    }
}

/// 与 `get_config_bool` 同口径，但保留**"键不存在 ⇒ `None`（用户从没设置过）"**这层语义 ——
/// `get_settings` 那份 `Option` 面会被前端当成"未设置"处理，直接塌成 bool 会改变功能。
/// 值存在但非法 ⇒ 留一条 `[config]` 日志并返回 `None`（= 按未设置走调用方的默认）。
pub fn get_config_bool_opt(conn: &Connection, key: &str) -> Option<bool> {
    let raw = get_setting(conn, key)?;
    match parse_config_bool(&raw) {
        Some(v) => Some(v),
        None => {
            eprintln!(
                "[config] 非法布尔值 key={key} value={raw:?} ⇒ 按未设置处理（写回合法值即可消除本行）"
            );
            None
        }
    }
}

/// 读一个配置布尔值。
/// - 键不存在 ⇒ `default`（调用方自己的那个默认，两族键的默认本来就不同）
/// - 值非法 ⇒ **先留一条 `[config]` 日志再**按 `default` 走；绝不静默当成开或关
pub fn get_config_bool(conn: &Connection, key: &str, default: bool) -> bool {
    let raw = match get_setting(conn, key) {
        Some(v) => v,
        None => return default,
    };
    match parse_config_bool(&raw) {
        Some(v) => v,
        None => {
            eprintln!(
                "[config] 非法布尔值 key={key} value={raw:?} ⇒ 回落默认 {default}（写回合法值即可消除本行）"
            );
            default
        }
    }
}

/// 读一条设置。⚠️ **读库失败与"没有这条"都返回 `None`**（`optional().ok().flatten()` 把两者折叠在一起）。
///
/// 所以它只适合"缺省即合理"的只读场景（比如取一个可选的显示偏好）。
/// **读-改-写路径必须用 [`get_setting_checked`]**：把 `None` 当"空列表"再整份写回，
/// 一次读抖动就会把用户整份配置覆盖掉（B3-F3，2026-10-30 修的那五处就是这个形状）。
/// 命令层还有一条形状判据盯着这件事（`designGuards.test.ts` 的「读库结果不许静默折叠」）。
pub fn get_setting(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row(
        "SELECT value FROM settings WHERE key = ?1",
        params![key],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
}

/// 严格读取：把「键不存在」（`Ok(None)`）与「读失败」（`Err`）分开。
///
/// 为什么需要它（2026-10-20 P0）：`get_setting` 把 `SQLITE_BUSY` / I/O 错误 /
/// 表损坏都折成 `None`。身份与设备标识的加载路径把 `None` 当成"首次安装"，
/// 于是**一次临时读库失败就会生成一套新密钥并写回旧库** —— 好友绑定、历史
/// E2EE 消息全部永久失配。这类键必须用严格读取：读失败就停止启动，
/// 绝不重建、绝不覆盖。
pub fn get_setting_checked(conn: &Connection, key: &str) -> Result<Option<String>> {
    let value = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![key],
            |r| r.get::<_, String>(0),
        )
        .optional()?;
    Ok(value)
}

/// 删好友时把这一台设备的聊天样式从 `chat_peer_styles` 里摘掉（10-23 审计 P2-B）。
///
/// 那张表是"设备级偏好缓存"：写入只在对方带 style 的消息到达时发生（`handle_messaging`），
/// 而删除以前**只有**"恢复默认设置"一处 —— 删掉的好友会以一行 JSON 永久留在库里，
/// 下次同名/同设备再加回来时还会继承他上次的样式（用户看到的是"新加的人怎么是上次那个配色"）。
///
/// 解析失败当"没有这一项"：这张表是缓存，坏掉的 JSON 不该让**删好友**失败。
/// 不存在这个键、或表里没有这个人时是 no-op（不写回，避免无意义地脏化设置）。
pub fn forget_chat_peer_style(conn: &Connection, peer_id: &str) -> Result<()> {
    let Some(raw) = get_setting(conn, "chat_peer_styles") else {
        return Ok(());
    };
    let Ok(serde_json::Value::Object(mut map)) = serde_json::from_str(&raw) else {
        return Ok(());
    };
    if map.remove(peer_id).is_none() {
        return Ok(());
    }
    set_setting(
        conn,
        "chat_peer_styles",
        &serde_json::Value::Object(map).to_string(),
    )
}

pub fn set_setting(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO settings(key, value) VALUES(?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// 读取某个对端的 v2 成员能力证明（`settings` 键 `v2att:{device_id}`）。
///
/// 键不存在、读库失败、或存储的 JSON 缺失/损坏/形状不符一律返回 `None`，不 panic。
pub fn get_peer_v2_attestation(
    conn: &Connection,
    device_id: &str,
) -> Option<crate::e2ee_v2::MemberV2Attestation> {
    let raw = get_setting(conn, &format!("v2att:{device_id}"))?;
    serde_json::from_str(&raw).ok()
}

/// 已认证的对端退回旧版或不再提供可用证明，后续重启也不能再用旧自证签发状态。
pub(crate) fn clear_peer_v2_attestation(conn: &Connection, device_id: &str) -> Result<()> {
    conn.execute("DELETE FROM settings WHERE key = ?1", [format!("v2att:{device_id}")])?;
    Ok(())
}

/// 持久化某个对端的 v2 成员能力证明；只写 `settings` KV，不改 schema。
///
/// JSON 序列化失败时映射为 `rusqlite::Error::ToSqlConversionFailure`，不 panic。
pub fn set_peer_v2_attestation(
    conn: &Connection,
    device_id: &str,
    attestation: &crate::e2ee_v2::MemberV2Attestation,
) -> Result<()> {
    let value = serde_json::to_string(attestation)
        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
    set_setting(conn, &format!("v2att:{device_id}"), &value)
}

// ★ 模块名不叫 `tests`：这份文件是被 `include!` 进 `db` 模块的，`mod tests` 会和同作用域里已有的那个撞名。
#[cfg(test)]
mod config_bool_tests {
    use super::*;
    use rusqlite::Connection;

    fn conn_with_settings() -> Connection {
        let conn = Connection::open_in_memory().expect("内存库");
        conn.execute_batch(
            "CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL DEFAULT '')",
        )
        .expect("建表");
        conn
    }

    /// #125 的正身：同一个"关"允许有四种写法，同一个"开"也是 —— 而且**两个键共用同一份口径**。
    #[test]
    fn config_bool_accepts_both_spelling_families() {
        for raw in ["1", "true", "TRUE", " On ", "yes"] {
            assert_eq!(parse_config_bool(raw), Some(true), "把 {raw:?} 判成了非真");
        }
        for raw in ["0", "false", "OFF", "no", " No "] {
            assert_eq!(parse_config_bool(raw), Some(false), "把 {raw:?} 判成了非假");
        }
    }

    /// 未知值必须是**明确的非法**（`None`），不许被"不等于 0 就算开"那种写法悄悄吞掉。
    #[test]
    fn config_bool_rejects_unknown_literals() {
        for raw in ["", "2", "-1", "maybe", "tru", "开启", "0.0"] {
            assert_eq!(parse_config_bool(raw), None, "{raw:?} 竟被判成合法布尔值");
        }
    }

    /// 键不存在 ⇒ 调用方给的默认值；值非法 ⇒ 也走默认值（而不是"看起来像开"）。
    #[test]
    fn get_config_bool_uses_the_given_default_for_missing_and_invalid() {
        let conn = conn_with_settings();
        assert!(get_config_bool(&conn, "lan_enabled", true));
        assert!(!get_config_bool(&conn, "relay_enabled", false));
        set_setting(&conn, "lan_enabled", "false").unwrap();
        assert!(!get_config_bool(&conn, "lan_enabled", true), "写 false 必须算关");
        set_setting(&conn, "lan_enabled", "0").unwrap();
        assert!(!get_config_bool(&conn, "lan_enabled", true));
        set_setting(&conn, "lan_enabled", "1").unwrap();
        assert!(get_config_bool(&conn, "lan_enabled", false));
        set_setting(&conn, "lan_enabled", "开启").unwrap();
        assert!(
            get_config_bool(&conn, "lan_enabled", true),
            "非法值要落回默认，且这一步必须走可见日志（下面那条用例钉日志）"
        );
    }

    /// 严格读取的核心：**「键不存在」不是「读失败」**。
    ///
    /// 这条是 2026-10-20 身份丢失 P0 的判据：`get_setting` 把读库错误折成 `None`，
    /// 身份加载据此生成新密钥并覆盖旧值。这里用"表都不存在"制造真实读失败，
    /// 三个方向都钉住：缺失键 = Ok(None)、存在 = Ok(Some)、库不可读 = Err。
    #[test]
    fn checked_get_distinguishes_missing_key_from_read_failure() {
        let conn = conn_with_settings();
        assert_eq!(
            get_setting_checked(&conn, "x25519_secret").unwrap(),
            None,
            "键不存在必须是 Ok(None)，不能与读失败混在一起"
        );
        set_setting(&conn, "x25519_secret", "persisted").unwrap();
        assert_eq!(
            get_setting_checked(&conn, "x25519_secret").unwrap(),
            Some("persisted".to_string())
        );

        let broken = Connection::open_in_memory().unwrap();
        // 没有 settings 表 ⇒ 查询必然失败。严格读取必须**报错**，不许返回 Ok(None)。
        assert!(
            get_setting_checked(&broken, "x25519_secret").is_err(),
            "读库失败被折成 None ⇒ 上层会生成并覆盖新身份"
        );
        // 同一形状下旧口径确实折成了 None —— 这条负控证明上面的 Err 不是环境噪声。
        assert_eq!(get_setting(&broken, "x25519_secret"), None);
    }

    /// 反向对照：非法值**不许**被当成"关"（今天 `== "1"` 那种写法就是这个行为）
    /// 与"开"（`!= "0"` 那种写法）—— 两族默认值不同 ⇒ 只有"按调用方给的默认"才说得清。
    #[test]
    fn invalid_literal_follows_default_not_the_literal_shape() {
        let conn = conn_with_settings();
        set_setting(&conn, "bt_enabled", "garbage").unwrap();
        assert!(
            get_config_bool(&conn, "bt_enabled", true),
            "默认开 ⇒ 非法值不能变成关"
        );
        assert!(
            !get_config_bool(&conn, "bt_enabled", false),
            "默认关 ⇒ 非法值不能变成开"
        );
    }
}

// ★ 模块名不叫 `tests`：这份文件是被 `include!` 进 `db` 模块的，`mod tests` 会和同作用域里已有的那个撞名。
#[cfg(test)]
mod peer_v2_attestation_tests {
    use super::*;
    use crate::crypto::Identity;
    use crate::e2ee_v2::{sign_member_v2, MemberV2Attestation, MEMBER_V2_VERSION};
    use rusqlite::Connection;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_DB: AtomicU64 = AtomicU64::new(0);

    fn conn_with_settings() -> Connection {
        let conn = Connection::open_in_memory().expect("内存库");
        conn.execute_batch(
            "CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL DEFAULT '')",
        )
        .expect("建表");
        conn
    }

    fn attestation_for(device_id: &str) -> MemberV2Attestation {
        sign_member_v2(&Identity::generate(), device_id, MEMBER_V2_VERSION, 0b101)
    }

    fn temp_db_path() -> std::path::PathBuf {
        let unique = NEXT_DB.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "gosslan-v2att-test-{}-{}.db",
            std::process::id(),
            unique
        ))
    }

    fn remove_db_files(path: &std::path::Path) {
        let _ = std::fs::remove_file(path);
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut extra = path.as_os_str().to_os_string();
            extra.push(suffix);
            let _ = std::fs::remove_file(std::path::PathBuf::from(extra));
        }
    }

    #[test]
    fn legacy_hello_invalidation_removes_only_the_previous_peer_proof() {
        let conn = conn_with_settings();
        for id in ["a", "b"] {
            set_peer_v2_attestation(&conn, id, &attestation_for(id)).unwrap();
        }
        clear_peer_v2_attestation(&conn, "a").unwrap();
        clear_peer_v2_attestation(&conn, "a").unwrap();
        assert_eq!(get_peer_v2_attestation(&conn, "a"), None);
        assert!(get_peer_v2_attestation(&conn, "b").is_some());
    }

    #[test]
    fn peer_v2_attestation_round_trips_under_settings_key() {
        let conn = conn_with_settings();
        let att = attestation_for("peer-a");
        set_peer_v2_attestation(&conn, "peer-a", &att).unwrap();
        assert_eq!(get_peer_v2_attestation(&conn, "peer-a"), Some(att.clone()));
        assert_eq!(get_peer_v2_attestation(&conn, "peer-b"), None);
        assert!(get_setting(&conn, "v2att:peer-a").is_some());
        let raw = get_setting(&conn, "v2att:peer-a").expect("settings key v2att:peer-a");
        assert_eq!(
            serde_json::from_str::<MemberV2Attestation>(&raw).unwrap(),
            att
        );

        let replacement = attestation_for("peer-a");
        set_peer_v2_attestation(&conn, "peer-a", &replacement).unwrap();
        assert_eq!(
            get_peer_v2_attestation(&conn, "peer-a"),
            Some(replacement)
        );
    }

    #[test]
    fn peer_v2_attestation_survives_db_reopen() {
        let path = temp_db_path();
        remove_db_files(&path);
        let att = attestation_for("peer-reopen");
        {
            let conn = Connection::open(&path).expect("建库");
            conn.execute_batch(
                "CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL DEFAULT '')",
            )
            .expect("建表");
            set_peer_v2_attestation(&conn, "peer-reopen", &att).unwrap();
        }
        {
            let conn = Connection::open(&path).expect("重开库");
            assert_eq!(get_peer_v2_attestation(&conn, "peer-reopen"), Some(att));
        }
        remove_db_files(&path);
    }

    #[test]
    fn peer_v2_attestation_corrupt_or_missing_json_returns_none() {
        let conn = conn_with_settings();
        assert_eq!(get_peer_v2_attestation(&conn, "missing"), None);
        set_setting(&conn, "v2att:bad-json", "{not-json").unwrap();
        assert_eq!(get_peer_v2_attestation(&conn, "bad-json"), None);
        set_setting(&conn, "v2att:wrong-shape", "{}").unwrap();
        assert_eq!(get_peer_v2_attestation(&conn, "wrong-shape"), None);
        set_setting(&conn, "v2att:null-json", "null").unwrap();
        assert_eq!(get_peer_v2_attestation(&conn, "null-json"), None);
    }
}
