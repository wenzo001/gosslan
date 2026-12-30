//! SQLite 存储层：本地聊天记录、好友关系、群组、离线队列与配置。
//! 使用 rusqlite（bundled，自带 SQLite 源码，跨平台零配置）。
//! 数据库迁移由 PRAGMA user_version 驱动，见 `run_migrations()` / `MIGRATIONS` 数组。

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, params_from_iter, Connection, OpenFlags, OptionalExtension, Result};

use crate::private_fs::restrict_to_owner;
use crate::state::{
    Conversation, Favorite, Friend, Group, GroupFile, GroupFileRecipient, MessageRecord,
    TransferInfo,
};

/// 当前数据库版本。每次 schema 变更递增一次，并在 `MIGRATIONS` 数组末尾追加一个 step。
///
/// ⚠️ **只有"SCHEMA 表达不了的事"才配一个 step**（加列、回填、清孤儿行、**删**被取代的索引）。
/// 建表 / 建索引不需要 step：`init()` 在版本分支**之前**跑 `execute_batch(SCHEMA)`，
/// 而 SCHEMA 全是 `IF NOT EXISTS` ⇒ 新老库每次启动都会被补齐。
/// 同一条索引同时写在 SCHEMA 与 MIGRATIONS 里 = 两个家（历史上有过，v8→v9 起收敛）。
pub const DB_VERSION: u32 = 21;

/// 迁移 step：(from_version, to_version, 迁移闭包)。
struct Migration {
    from: u32,
    to: u32,
    description: &'static str,
    run: fn(&Connection) -> Result<()>,
}

/// 小工具：安全地读 `pragma_table_info` 判断某表是否有某列。
fn column_exists(conn: &Connection, table: &str, col: &str) -> Result<bool> {
    let exists: bool = conn
        .prepare(&format!(
            "SELECT COUNT(*) FROM pragma_table_info('{}') WHERE name = ?1",
            table
        ))
        .and_then(|mut s| s.query_row([col], |r| r.get::<_, i64>(0)))
        .map(|n| n > 0)?;
    Ok(exists)
}

/// 加一列（幂等）：**先问，再改**；返回"这次真的加了"。
///
/// 读不到 schema 时直接报错，**不许**当成"列已存在"跳过（审计 B3-F1）：
/// 那样 DDL 不执行、步骤却报成功、`user_version` 照样前进 ⇒ 列永久缺失，
/// 而且此后的启动不会再跑这一步。`pragma_table_info('不存在的表')` 返回 0 行、
/// 不报错，所以"只判列存在"这条兜不住建表失败。
fn ensure_column(conn: &Connection, table: &str, col: &str, ddl: &str) -> Result<bool> {
    // 表本身不在 ⇒ 这一步无事可做。真机不会走到这里（`init` 先 `execute_batch(SCHEMA)`，
    // 19 张表都在）；这一条是给"在只含部分表的合成老库上重放迁移"的用例准备的
    // （`migration_tests::a_failing_migration_step_rolls_back_…`，与 v11→v12 同一个理由）。
    // 注意它判的是**表存不存在**，不是"读不到 schema"：后者仍然在下一句上抛。
    let table_exists: bool = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [table],
        |r| r.get::<_, i64>(0),
    )? > 0;
    if !table_exists {
        return Ok(false);
    }
    if column_exists(conn, table, col)? {
        return Ok(false);
    }
    conn.execute(ddl, [])?;
    Ok(true)
}

/// 读库的 schema 版本。全仓唯一一处拼这句 SQL 的公开入口（读失败要能被调用方看见）。
pub fn user_version(conn: &Connection) -> Result<u32> {
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    u32::try_from(v).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, v))
}

/// 本次进程里迁移走过的`(from, to)`；`None` = 没迁移。
///
/// 只给启动留痕用：迁移发生在 logger 就绪之前，那几行 `eprintln!` 在打包版里没人读得到
/// （审计 B3-F1 第二半）⇒ 由 `BOOT_DB_STATE` 把它带进日志。
static LAST_MIGRATION: std::sync::Mutex<Option<(u32, u32)>> = std::sync::Mutex::new(None);

/// 见 [`LAST_MIGRATION`]。
pub fn last_migration() -> Option<(u32, u32)> {
    *LAST_MIGRATION.lock().unwrap_or_else(|e| e.into_inner())
}

/// `init()` 的失败分类 —— **必须是有类型的**，不许让调用方按错误字符串猜。
///
/// 协议层已经在这上面摔过一次：`decode_frame` 用 `unknown variant` 前缀分类，结果把
/// "未知嵌套枚举值"也误判成"未知帧类型"，整条消息被吞（INV-P24 第 2 条，v4.22.34 才修掉）。
/// 启动期的降级判定是同一类判断，所以一开始就给它一个类型。
#[derive(Debug, thiserror::Error)]
pub enum InitError {
    /// 数据文件的 `user_version` 比本机 `DB_VERSION` 新 ⇒ **本机程序比数据旧**。
    /// 唯一正确的处置是拒绝打开（AI_RULES 的"能升不能毁"红线），但必须给用户
    /// 可读、可行动的解释（`downgrade_message`），不能只是一个错误。
    #[error("{}", downgrade_display(*current))]
    Downgrade { current: u32 },
    /// 迁移前备份失败或校验不通过。**原库未改动**，备份文件保留供诊断。
    #[error("迁移前备份失败/校验不通过（原库未改动）：{path}: {reason}")]
    Backup { path: String, reason: String },
    /// 建表/内容层 DDL 事务失败并**已整体回滚**（审计 DB-01）。
    /// 与 `Sqlite` 分开：这里是"库能开、但这批 DDL 没落成"，原库仍是启动前的形状。
    #[error("建表/内容层 DDL 事务失败（已整体回滚）：{reason}")]
    SchemaMigrate { reason: String },
    /// 其它 SQLite 错误（打不开、迁移失败……）。
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
}

/// 日志用的**单行**技术描述（降级那句长文案由 `InitError::downgrade_message` 给人看）。
fn downgrade_display(current: u32) -> String {
    format!(
        "DB user_version={current} > app DB_VERSION={DB_VERSION}: \
         数据来自更新的版本，拒绝降级打开（未执行任何迁移）"
    )
}

impl InitError {
    /// 给用户看的错误码（日志与原生弹窗共用；便于支持人员按码检索）。
    pub fn code(&self) -> &'static str {
        match self {
            InitError::Downgrade { .. } => "DB_DOWNGRADE",
            InitError::Backup { .. } => "DB_BACKUP_FAILED",
            InitError::SchemaMigrate { .. } => "SCHEMA_MIGRATE_FAILED",
            InitError::Sqlite(_) => "DB_OPEN_FAILED",
        }
    }

    /// 启动失败时给人看的完整说明。**每一种都以"原文件未被删除/覆盖"为边界**，
    /// 并把数据目录、日志目录写进去 —— 此刻应用还没有可用的后端状态，
    /// 用户唯一能做的就是把这两处保留下来。
    pub fn user_message(&self, app_data: &Path) -> String {
        let code = self.code();
        let body = match self {
            InitError::Downgrade { current } => Self::downgrade_message(*current),
            InitError::Backup { path, reason } => format!(
                "数据库升级前的备份失败，已中止启动。\n\
                 原数据库没有被修改。\n\
                 备份文件：{path}\n\
                 原因：{reason}\n\
                 \n\
                 ---\n\
                 Gosslan could not create/verify a pre-migration backup, so it stopped \
                 BEFORE writing anything. Your original database is unchanged."
            ),
            InitError::SchemaMigrate { reason } => format!(
                "初始化/升级本地数据库表结构失败，已中止启动。\n\
                 这一批建表语句在同一个事务里，失败后已整体回滚 —— 数据库仍是启动前的形状，\
                 没有留下半套表。\n\
                 原因：{reason}\n\
                 \n\
                 ---\n\
                 Gosslan could not apply its schema in one transaction and stopped. \
                 The whole DDL batch was rolled back, so the database is still in its \
                 pre-startup shape."
            ),
            InitError::Sqlite(e) => format!(
                "无法打开或初始化本地数据库，已停止启动：{e}\n\
                 原数据库文件没有被删除，也没有被替换。\n\
                 \n\
                 ---\n\
                 Gosslan could not open or initialize its local database and stopped. \
                 The original database file was NOT deleted or replaced."
            ),
        };
        format!(
            "{body}\n\n错误码：{code}\n数据目录：{}\n日志目录：{}\n\
             请先把整个数据目录复制一份保留，再导出诊断信息，不要删除或覆盖其中的文件。",
            app_data.display(),
            app_data.join("logs").display()
        )
    }

    /// **只有降级这一种情况**给人看的那句话（启动期原生对话框与日志共用这一份文案）。
    ///
    /// 刻意不做成"每种错误各自配一句人话"的形状：其它 SQLite 错误没有
    /// "该升级还是该修文件"这种可行动作，硬凑一句反而把用户支到错误方向 —— 类型上直接
    /// 不给"把降级文案套到别的错误上"的机会，比写一条测试去禁止它更省事。
    ///
    /// 中英各一句不是敷衍：此刻数据库还没打开，读不到用户存的 `language` 偏好，
    /// 而这个弹窗必须在 webview 之外显示（应用已经没有可用的后端状态了）——
    /// 所以两种语言都给，而不是猜一种。
    pub fn downgrade_message(current: u32) -> String {
        format!(
                "本机 Gosslan 比这份数据旧，无法打开。\n\
                 数据版本 v{current}，本机支持到 v{DB_VERSION}。\n\
                 \n\
                 你的聊天记录没有被修改（迁移在写入任何数据之前就已中止）。\n\
                 请升级到不低于创建这份数据的 Gosslan 版本后再打开；\n\
                 如果必须留在当前版本，请先从更新版本里导出的备份恢复。\n\
                 \n\
                 --- \n\
                 This Gosslan build is older than the data file \
                 (data v{current}, this app supports up to v{DB_VERSION}), so it refuses to open it.\n\
                 Your messages were NOT modified — the check runs before any write.\n\
                 Install a Gosslan version at least as new as the one that created this data."
        )
    }
}

/// 启动期四张业务表的存在性探针。只判“有没有行”，不在启动路径上全表 COUNT。
pub fn boot_data_presence(conn: &Connection) -> Result<(bool, bool, bool, bool)> {
    conn.query_row(
        "SELECT
            EXISTS(SELECT 1 FROM messages LIMIT 1),
            EXISTS(SELECT 1 FROM friends LIMIT 1),
            EXISTS(SELECT 1 FROM conversations LIMIT 1),
            EXISTS(SELECT 1 FROM groups LIMIT 1)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
}

/// 找同目录下**最近的**迁移前备份（`<stem>.pre-v…-to-v….db`）。
///
/// 用途：主库看起来是空的（文件不存在 / 0 字节）时，若旁边还有一份可用的
/// 迁移备份，**绝不能把它当成首次安装去生成新身份** —— 那正好会把"崩溃后
/// 主库丢失、备份还在"变成一次不可逆的身份切换。调用方应中止启动并提示恢复。
pub fn find_recovery_backup(db_path: &Path) -> Option<std::path::PathBuf> {
    migration_backups_newest_first(db_path)
        .ok()?
        .into_iter()
        .next()
}

/// 本库的迁移前备份（`<stem>.pre-v…-to-v….db`），**按 mtime 从新到旧**。
///
/// `find_recovery_backup` 与 `sweep_old_backups` 共用这一份口径（DB-02）：两处各写一套
/// 排序时，清扫有可能删掉"恢复时本会选中的那一份"，而 `find_recovery_backup` 只会安静地
/// 退回次新的一份 —— 数据没丢，但排查方向会被带偏，而且没人会发现。
fn migration_backups_newest_first(db_path: &Path) -> std::io::Result<Vec<std::path::PathBuf>> {
    let Some(parent) = db_path.parent() else {
        return Ok(Vec::new());
    };
    let Some(stem) = db_path.file_stem().and_then(|s| s.to_str()) else {
        return Ok(Vec::new());
    };
    let prefix = format!("{stem}.pre-v");
    let rd = match std::fs::read_dir(parent) {
        Ok(rd) => rd,
        // 目录不存在 = 还没有任何备份（`db_path` 只有文件名时 parent 是空串，同样落到这里）。
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut found: Vec<(SystemTime, std::path::PathBuf)> = Vec::new();
    for entry in rd {
        let entry = entry?;
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        // 先做纯字符串匹配再 stat：同目录可能有大量缓存文件。
        if !name.starts_with(&prefix) || !name.contains("-to-v") || !name.ends_with(".db") {
            continue;
        }
        if !path.is_file() {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(UNIX_EPOCH);
        found.push((mtime, path));
    }
    // mtime 相同（同一时间粒度内两份）时按文件名兜底：备份名里带纳秒时间戳，
    // 等长数字串的字典序与数值序一致。
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    Ok(found.into_iter().map(|(_, p)| p).collect())
}

/// 启动恢复：把**既不在单聊 outbox、也不在群 outbox** 的 `sending` 消息落终态。
///
/// 覆盖的是崩溃窗口，不是正常发送：`insert_message_and_outbox` 是同一事务，
/// 正常入队不会出现"有消息没队列行"；只有进程在极窄窗口里死掉、或历史版本
/// 的收尾顺序把队列行先删了，才会留下这种行。没有这一步，它们会永远显示"发送中"
/// 且没有任何清扫器能再看见（sweeper 只扫 outbox 表）。
///
/// ⚠️ **文件管线的消息必须排除**：`file-{transfer_id}`（1:1）与 `gfile-{transfer_id}`
/// （群文件）的 `sending` 由 `file_transfers` / `group_files` 表管理，**从不写**这两张
/// outbox 表。不排除就会在每次启动把"正在传/待补发的文件"误判成失败（群文件发送与
/// 接收两侧的卡片都以 sending 起步）。前缀是 `commands/files.rs` 与
/// `network/transport/group_file.rs` 的建记录口径，改动那边要同步这条谓词。
///
/// 置 `failed` 而不是 `sent`：没有 Ack/队列行就没有送达证据，诚实地说"这次没成"。
/// 接收端按 `msg_id` 幂等，用户重发也不会重复入库。
///
/// `fail_code` 一起写：这一族的失败**只有本机知道原因**（对端从没收到过，不可能回什么），
/// 不落在行上就等于"重启之后连本机也不记得了"（DB v14→v15，界面据此说人话）。
pub fn recover_orphan_sending_messages(conn: &Connection) -> Result<usize> {
    let changed = conn.execute(
        "UPDATE messages SET status = 'failed', fail_code = ?1
          WHERE status = 'sending'
            AND msg_id NOT LIKE 'file-%'
            AND msg_id NOT LIKE 'gfile-%'
            AND NOT EXISTS (SELECT 1 FROM outbox o WHERE o.msg_id = messages.msg_id)
            AND NOT EXISTS (
                SELECT 1 FROM group_outbox g
                 WHERE g.msg_id = messages.msg_id AND g.status = 'pending'
            )",
        params![crate::error_codes::SEND_ORPHAN_AT_START],
    )?;
    Ok(changed)
}

/// 执行迁移（**只在 `current <= DB_VERSION` 时**被调用，见 `init` 里唯一的降级判定）。
fn run_migrations(conn: &Connection, current: u32) -> Result<()> {
    if current == DB_VERSION {
        return Ok(());
    }
    // 先记下来再跑：中途失败时"走到哪一版"同样要能被 BOOT_DB_STATE 读出来。
    *LAST_MIGRATION.lock().unwrap_or_else(|e| e.into_inner()) = Some((current, DB_VERSION));
    for step in MIGRATIONS.iter() {
        if step.from >= DB_VERSION {
            break;
        }
        if step.from < current {
            continue;
        }
        eprintln!(
            "[gosslan-db] running v{}→v{}: {}",
            step.from, step.to, step.description
        );
        (step.run)(conn)?;
        conn.pragma_update(None, "user_version", step.to)?;
    }
    Ok(())
}

/// **SCHEMA 表达不了、又必须每条启动路径都拿到**的形状，集中在这一个地方补。
///
/// 为什么存在：`init()` 里 `execute_batch(SCHEMA)` 跑在迁移**之前**，所以任何
/// "建在只有迁移才会加的列上"的对象都进不了 SCHEMA —— 老库那一刻还没那一列，
/// 写进去会让 `init()` 直接失败（`no such column: seq`，2026-09-25 真撞过一次，
/// 判据是 `migration_tests::index_on_a_migration_added_column_must_not_live_in_schema`）。
///
/// 为什么**两条分支都要经过**：全新库走 `is_fresh` 不重放迁移，而会话内排序的
/// 热查询（`db/messages.rs` 按 `(conv_id, seq)`）没有这条索引就是全表扫 ——
/// 那比"少一条日志"严重得多。判据是恒等的：
/// `migration_tests::fresh_schema_alone_has_exactly_the_migrated_shape`
/// 逐条比对「SCHEMA + 这里」与「SCHEMA + 整条迁移链」的 `sqlite_master` 形状。
///
/// 加进来的每一条都必须是**幂等**的（`IF NOT EXISTS` / 先判存在），因为老库那条分支
/// 已经由迁移建过一遍。
fn ensure_post_schema_shape(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_messages_conv_seq ON messages(conv_id, seq);
         -- 按 (会话, kind) 取某类消息（群任务徽标要用：只想要 todo/todo_update 那几十条）。
         -- 没有它时 `WHERE conv_id=? AND kind IN (...)` 会退化成本会话的**全行扫**，
         -- 而这个查询排在全局那一把 `Mutex<Connection>` 后面 —— 大群会冻住整个 UI。
         -- 与上面那条同理由放在这里（幂等、每次开库确认一次），不再动版本号。
         -- 它让 messages 长出第三个索引，因此 `hot_tables_carry_exactly_the_intended_indexes`
         -- 的期望值跟着从 2 改 3，写放大的实测数字记在那条判据的注释里。
         CREATE INDEX IF NOT EXISTS idx_messages_conv_kind ON messages(conv_id, kind);
         -- 持久本地身份（v13→v14）。迁移分支在 v13→v14 里建同一条（SQL 逐字相同）。
         -- 唯一：列表 key 重复会让两行互相覆盖测量/复用 DOM。
         CREATE UNIQUE INDEX IF NOT EXISTS idx_messages_local_id ON messages(local_id);
         -- 群 outbox 的待发扫描只走 pending：墓碑（delivered/cancelled/failed）不该被
         -- 5s 心跳当成积压。部分索引的 SQL 与迁移 v12→v13 逐字相同（形状测试比对原文）。
         CREATE INDEX IF NOT EXISTS idx_group_outbox_pending ON group_outbox(created_at) WHERE status = 'pending';",
    )?;
    Ok(())
}

/// 群孤儿清理 —— **谓词只有这一份**，v7 与 v10 共用（两处各写一份就是本仓反复付学费的漂移形状）。
///
/// 双锚：群不在 `groups` **且** 会话不在 `conversations` 才算孤儿。单用
/// `NOT IN conversations` 是数据事故 —— 用户删群会话是合法操作（`delete_conversation`），
/// `groups` 行还在，那样会把一整段在册群的历史不可逆清空。
///
/// 谓词必须锚 `group_id` / `substr(conv_id, 7)`，不能锚 `id`：那几张表的 `id` 是自增行号
/// （`group_reads` / `pending_group_reads` 干脆没有 `id` 列），两个域永不相交 ⇒ 锚 `id` 的
/// 实际后果是"两条删在册群数据、两条报错被吞"（#60，判据
/// `migration_tests::v7_orphan_cleanup_keeps_live_group_rows_and_drops_true_orphans`）。
///
/// 返回失败语句的错误而不自己吞：调用方决定日志口径（v7 与 v10 都是"尽力清理、不拦启动"）。
fn sweep_group_orphans(conn: &Connection) -> Vec<String> {
    let orphan_group = "group_id NOT IN (SELECT id FROM groups) \
         AND ('group:' || group_id) NOT IN (SELECT id FROM conversations)";
    let orphan_conv = "substr(conv_id, 7) NOT IN (SELECT id FROM groups) \
         AND conv_id NOT IN (SELECT id FROM conversations)";
    [
        format!("DELETE FROM messages WHERE conv_id LIKE 'group:%' AND {orphan_conv}"),
        format!("DELETE FROM group_outbox WHERE {orphan_group}"),
        format!("DELETE FROM file_outbox WHERE group_id IS NOT NULL AND {orphan_group}"),
        format!("DELETE FROM group_reads WHERE {orphan_group}"),
        format!("DELETE FROM pending_group_reads WHERE {orphan_group}"),
        format!(
            "DELETE FROM group_recalled_messages WHERE conv_id LIKE 'group:%' AND {orphan_conv}"
        ),
        format!("DELETE FROM pending_group_recalls WHERE conv_id LIKE 'group:%' AND {orphan_conv}"),
    ]
    .iter()
    .filter_map(|sql| conn.execute(sql, []).err().map(|e| format!("{sql} ⇒ {e}")))
    .collect()
}

/// v7/v10 的孤儿清理是**尽力而为**（失败不拦启动），代价是 `user_version` 照常前进 ⇒
/// 失败的那几条语句**永不重放**（审计 P2 #23）。这里落一个设置键当"欠账"：
/// 每次启动检查并补跑，清干净了才删键。
///
/// 语义仍然是"不拦启动"——读键失败/补跑失败都只留通知，绝不把 `init` 变成 Err。
const GROUP_ORPHAN_RETRY_KEY: &str = "db.migration.group_orphans_pending";

fn mark_group_orphan_cleanup_pending(conn: &Connection) {
    if let Err(e) = set_setting(conn, GROUP_ORPHAN_RETRY_KEY, "1") {
        eprintln!("[gosslan-db] 无法记录孤儿清理欠账（下次启动不会自动重试）：{e}");
    }
}

/// 上一轮没清干净时，启动阶段补跑一次（幂等：谓词与 v7/v10 同一份）。
fn retry_pending_group_orphan_sweep(conn: &Connection, notices: &mut Vec<String>) {
    if get_setting(conn, GROUP_ORPHAN_RETRY_KEY).is_none() {
        return;
    }
    let failures = sweep_group_orphans(conn);
    if failures.is_empty() {
        if let Err(e) = conn.execute(
            "DELETE FROM settings WHERE key = ?1",
            params![GROUP_ORPHAN_RETRY_KEY],
        ) {
            notices.push(format!(
                "code=DB_ORPHAN_CLEANUP_DONE_BUT_KEPT 孤儿清理已补跑成功，但欠账键没删掉（下次会再跑一遍）：{e}"
            ));
        } else {
            notices.push("孤儿清理：上一轮未完成的存量清理已补跑成功".to_string());
        }
    } else {
        notices.push(format!(
            "code=DB_ORPHAN_CLEANUP_PENDING {} 条语句仍未成功（下一次启动再试）：{}",
            failures.len(),
            failures.join("；")
        ));
    }
}

const MIGRATIONS: &[Migration] = &[
    // v1 → v2：friends 加公钥列
    Migration {
        from: 1,
        to: 2,
        description: "friends 加 x25519_pubkey / ed25519_pubkey",
        run: |conn| {
            let tx = conn.unchecked_transaction()?;
            for (col, sql) in [
                (
                    "x25519_pubkey",
                    "ALTER TABLE friends ADD COLUMN x25519_pubkey TEXT",
                ),
                (
                    "ed25519_pubkey",
                    "ALTER TABLE friends ADD COLUMN ed25519_pubkey TEXT",
                ),
            ] {
                ensure_column(&tx, "friends", col, sql)?;
            }
            tx.commit()?;
            Ok(())
        },
    },
    // v2 → v3：messages 加 seq + 回填 + 索引。
    // ⚠️ 索引必须留在这条迁移里（建列**之后**）：SCHEMA 跑在迁移之前，
    //   把 `idx_messages_conv_seq` 写进 SCHEMA 会让没有 seq 列的老库直接开不起来。
    //   判据测试：`migration_tests::index_on_a_migration_added_column_must_not_live_in_schema`。
    Migration {
        from: 2,
        to: 3,
        description: "messages 加 seq 列 + 回填 + idx_messages_conv_seq",
        run: |conn| {
            let tx = conn.unchecked_transaction()?;
            let added = ensure_column(
                &tx,
                "messages",
                "seq",
                "ALTER TABLE messages ADD COLUMN seq INTEGER NOT NULL DEFAULT 0",
            )?;
            // 回填只在**这次真的加了列**时做：列早就存在的话回填会把已有 seq 重算一遍。
            if added {
                tx.execute(
                    "UPDATE messages SET seq = (SELECT COUNT(*) FROM messages m2 WHERE m2.conv_id = messages.conv_id AND (m2.ts < messages.ts OR (m2.ts = messages.ts AND m2.id <= messages.id)))",
                    [],
                )?;
            }
            tx.execute(
                "CREATE INDEX IF NOT EXISTS idx_messages_conv_seq ON messages(conv_id, seq)",
                [],
            )?;
            tx.commit()?;
            Ok(())
        },
    },
    // v3 → v4：conversations 加 pinned
    Migration {
        from: 3,
        to: 4,
        description: "conversations 加 pinned 列",
        run: |conn| {
            let tx = conn.unchecked_transaction()?;
            ensure_column(
                &tx,
                "conversations",
                "pinned",
                "ALTER TABLE conversations ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0",
            )?;
            tx.commit()?;
            Ok(())
        },
    },
    // v4 → v5：group_files 加 scope / todo_id
    Migration {
        from: 4,
        to: 5,
        description: "group_files 加 scope / todo_id 列",
        run: |conn| {
            let tx = conn.unchecked_transaction()?;
            for (col, default) in [("scope", "'chat'"), ("todo_id", "''")] {
                ensure_column(
                    &tx,
                    "group_files",
                    col,
                    &format!(
                        "ALTER TABLE group_files ADD COLUMN {col} TEXT NOT NULL DEFAULT {default}"
                    ),
                )?;
            }
            tx.commit()?;
            Ok(())
        },
    },
    // v5 → v6：outbox 清重复 + 唯一索引
    Migration {
        from: 5,
        to: 6,
        description: "outbox 清重复行 + 建 idx_outbox_msg_id 唯一索引",
        run: |conn| {
            let tx = conn.unchecked_transaction()?;
            tx.execute(
                "DELETE FROM outbox WHERE id NOT IN (SELECT MIN(id) FROM outbox GROUP BY msg_id)",
                [],
            )?;
            tx.execute(
                "CREATE UNIQUE INDEX IF NOT EXISTS idx_outbox_msg_id ON outbox(msg_id)",
                [],
            )?;
            tx.commit()?;
            Ok(())
        },
    },
    // v6 → v7：清除历史孤儿群消息与投递残留（2026-09-19 删除级联收口）。
    // 旧版 delete_group / leave_group 不删 messages 等表，退群成员库里留着
    // 一整段搜得到、点不开的历史；delete_conversation 也不清 outbox/file_outbox。
    // 新代码已同事务收口，这里把**存量**垃圾清掉（只清群行已不确定的数据，
    // 保守口径：groups 表里没有的 group_id ⇒ 一定是孤儿）。
    Migration {
        from: 6,
        to: 7,
        description: "清理历史孤儿群消息与投递/回执残留",
        run: |conn| {
            // 谓词见 `sweep_group_orphans`（双锚、必须锚 group_id，理由写在那里）。
            // 与 v3-v5 同风格：尽力清理、eprintln 容错，绝不 `?` 上抛把 db::init 变成 Err
            // 让应用起不来。清不干净的那几条会记一笔欠账，由每次启动的补跑接着清。
            let failures = sweep_group_orphans(conn);
            if !failures.is_empty() {
                // 迁移动不了这几条就记一笔欠账：`user_version` 会照常前进，这条迁移
                // 不会再重放 —— 只能靠启动时补跑（见 `retry_pending_group_orphan_sweep`）。
                mark_group_orphan_cleanup_pending(conn);
            }
            for err in failures {
                eprintln!("[gosslan-db] v7 孤儿清理跳过一条语句（不影响启动）：{err}");
            }
            Ok(())
        },
    },
    // v7 → v8：sweeper 三条队列的 created_at 索引（2026-09-19 自审建议#4）。
    // sweeper 每 30s 按 created_at 扫三张表；离线保留窗改为 7 天后行数会显著变多，
    // 无索引就是每 tick 三次全表扫。软失败：建不动索引不拦启动（下次再来）。
    Migration {
        from: 7,
        to: 8,
        description: "outbox/group_outbox/file_outbox 建 created_at 索引（sweeper 扫描成本）",
        run: |conn| {
            for sql in [
                "CREATE INDEX IF NOT EXISTS idx_outbox_created ON outbox(created_at)",
                "CREATE INDEX IF NOT EXISTS idx_group_outbox_created ON group_outbox(created_at)",
                "CREATE INDEX IF NOT EXISTS idx_file_outbox_created ON file_outbox(created_at)",
            ] {
                if let Err(e) = conn.execute(sql, []) {
                    eprintln!("[gosslan-db] v8 索引跳过一条（不影响启动）：{e}");
                }
            }
            Ok(())
        },
    },
    // v8 → v9：删掉两条**已被取代**的索引（0-B）。
    //
    // 为什么这必须是迁移而不是 SCHEMA：`CREATE INDEX IF NOT EXISTS` 只会建不会删，
    // 而这两条留着就是热写路径上白付的写放大 ——
    // ① `idx_outbox_msg_id`（v5→v6 建的唯一索引）与 `outbox.msg_id` 的**内联 UNIQUE**
    //    是同一件事的两份。约束的权威是内联那个（`sqlite_autoindex` 一直在守），
    //    这条测试会证明删掉索引后重复插入仍然被挡。
    // ② `idx_file_outbox_peer(peer_id, status)` 是新的
    //    `idx_file_outbox_peer_due(peer_id, status, next_attempt_at)` 的严格前缀。
    // 软失败：删不动不拦启动（它们留着只是慢一点，不是错）。
    Migration {
        from: 8,
        to: 9,
        description: "删掉被取代的 idx_outbox_msg_id / idx_file_outbox_peer（写放大）",
        run: |conn| {
            for sql in [
                "DROP INDEX IF EXISTS idx_outbox_msg_id",
                "DROP INDEX IF EXISTS idx_file_outbox_peer",
            ] {
                if let Err(e) = conn.execute(sql, []) {
                    eprintln!("[gosslan-db] v9 删冗余索引跳过一条（不影响启动）：{e}");
                }
            }
            Ok(())
        },
    },
    // v9 → v10：把 v7 那段孤儿清理**再跑一遍**（#61，用户 2026-09-26 拍板＝加一次清理）。
    //
    // 为什么需要重跑而不是"修好 v7 就完了"：迁移链按 `user_version` 前进，
    // **已经跨过 v7 的老库永远不会重放它** —— 那批"群早就不在册、待发已读回执还活着"的行
    // 就留在库里。用户可见后果：那个设备每次上线，本机都会给它发一条
    // `GroupReadReceipt`（"我在一个我并不存在的群里读到了某时刻"），而对端只能照单收下。
    //
    // 谓词与 v7 同一份（`sweep_group_orphans`），双锚 ⇒ 重跑对已经干净的库是纯空操作，
    // 对"群仍在册但会话被用户删掉"的库一个字节都不动（这条反向断言在判据里）。
    // 同 v7 的容错口径：尽力清理、清不动只留痕，绝不把 `init` 变成 Err。
    Migration {
        from: 9,
        to: 10,
        description: "重跑群孤儿清理（补上坏版本 v7 漏掉的存量）",
        run: |conn| {
            let failures = sweep_group_orphans(conn);
            if !failures.is_empty() {
                // 迁移动不了这几条就记一笔欠账：`user_version` 会照常前进，这条迁移
                // 不会再重放 —— 只能靠启动时补跑（见 `retry_pending_group_orphan_sweep`）。
                mark_group_orphan_cleanup_pending(conn);
            }
            for err in failures {
                eprintln!("[gosslan-db] v10 存量清理跳过一条语句（不影响启动）：{err}");
            }
            Ok(())
        },
    },
    // #122 第二段：@ 的**落点**（`mention_targets`）以前只活在一次投递里 ⇒ 重启读历史又退回
    // 按昵称判，群里同名两个人重新互相点亮。这一列是"SCHEMA 表达不了的事"里的那一类：
    // 新库由 SCHEMA 直接带上，而**已经在用的库**那句 `CREATE TABLE IF NOT EXISTS` 根本不会执行，
    // 所以只有迁移能给老库补上它（判据：`migration_tests::v10_to_v11_adds_mention_targets_column_without_touching_existing_rows`）。
    // 可空、**不回填**：老行没有落点就是"不知道"，呈现层继续按昵称兜底 ——
    // 回填成 `'[]'` 会把历史上每一条 @ 都判成"谁都没 @ 我"，那是把缺数据读成权威结论（INV-P24）。
    Migration {
        from: 10,
        to: 11,
        description: "messages 加 mention_targets 列（@ 的落点活过一次重启）",
        run: |conn| {
            // 先数一遍再决定加不加：`ALTER ... ADD COLUMN` 撞到已有列会直接 Err，
            // 而迁移报错 = 启动被拒 = 用户打不开应用。代价不对称，这里宁可多四行。
            let has: bool = conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('messages') WHERE name = 'mention_targets'",
                [],
                |r| r.get::<_, i64>(0),
            )? > 0;
            if !has {
                conn.execute("ALTER TABLE messages ADD COLUMN mention_targets TEXT", [])?;
            }
            Ok(())
        },
    },
    // v11 → v12：主动取消的终态墓碑。只有它能让一条 cancelled 行拒绝后续
    // progress/attempt/续传的复活；自动超时/放弃不置位，断点续传仍可用。
    // 判据：send 方向取消后 upsert active 不生效；自动 failed 仍可复活
    // （`cascade_tests::a_user_cancelled_transfer_is_never_revived_by_a_late_write`）。
    Migration {
        from: 11,
        to: 12,
        description: "file_transfers 加 cancel_terminal 列（用户/对端主动取消的终态墓碑）",
        run: |conn| {
            // ⚠️ 先问"这张表在不在"，再问"这一列在不在"：`pragma_table_info('不存在的表')`
            // 返回**空结果**而不是报错，所以只判列的话这一步会拿着 false 去 ALTER，
            // 撞出 "no such table: file_transfers" ⇒ 迁移报错 = 启动被拒 = 用户打不开应用。
            // 真实场景里 `init` 先 apply SCHEMA 再跑迁移，表一定在；这条不是为真机加的，
            // 是被 `migration_tests::a_failing_migration_step_rolls_back_completely_and_never_advances_the_version`
            // 抓到的（它直接 run_migrations，喂的是一份没有 file_transfers 的老库形状）。
            let table: bool = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'file_transfers'",
                [],
                |r| r.get::<_, i64>(0),
            )? > 0;
            if table && !column_exists(conn, "file_transfers", "cancel_terminal")? {
                conn.execute(
                    "ALTER TABLE file_transfers ADD COLUMN cancel_terminal INTEGER NOT NULL DEFAULT 0",
                    [],
                )?;
            }
            Ok(())
        },
    },
    // v12 → v13：群消息的**每成员投递台账**。Ack 从“删行”改为“置 delivered”，
    // 取消从“删光”改为“pending → cancelled”，从而能表达部分送达、按成员补发与迟到 Ack。
    // 新列默认 pending 只对**迁移后仍在队列里的行**有语义；历史上已 Ack 被删掉的行
    // 无法重建（见计划 §5.4），不得回填猜测。
    Migration {
        from: 12,
        to: 13,
        description: "group_outbox 加 status 列（pending/delivered/cancelled/failed）",
        run: |conn| {
            let table: bool = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'group_outbox'",
                [],
                |r| r.get::<_, i64>(0),
            )? > 0;
            if table {
                if !column_exists(conn, "group_outbox", "status")? {
                    conn.execute(
                        "ALTER TABLE group_outbox ADD COLUMN status TEXT NOT NULL DEFAULT 'pending'",
                        [],
                    )?;
                }
                // ⚠️ 这条索引必须留在这里（不能进 SCHEMA）：老库走到这一步之前 status 列
                // 还不存在，SCHEMA 阶段建索引会直接启动失败。fresh 分支不重放迁移，
                // 由 `ensure_post_schema_shape` 建同一条（两处 SQL 必须逐字相同，形状测试比对原文）。
                conn.execute_batch(
                    "CREATE INDEX IF NOT EXISTS idx_group_outbox_pending ON group_outbox(created_at) WHERE status = 'pending';",
                )?;
            }
            Ok(())
        },
    },
    // v13 → v14：messages 加 local_id（持久本地身份）。
    // 老行回填 msg_id（全局唯一、天然稳定）；新行由插入 SQL 的 COALESCE 保证非空。
    // 索引与迁移分开写两处（迁移 + ensure_post_schema_shape），SQL 必须逐字相同。
    Migration {
        from: 13,
        to: 14,
        description: "messages 加 local_id 并回填 msg_id",
        run: |conn| {
            let table: bool = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'messages'",
                [],
                |r| r.get::<_, i64>(0),
            )? > 0;
            if table {
                if !column_exists(conn, "messages", "local_id")? {
                    conn.execute("ALTER TABLE messages ADD COLUMN local_id TEXT", [])?;
                }
                conn.execute(
                    "UPDATE messages SET local_id = msg_id WHERE local_id IS NULL OR local_id = ''",
                    [],
                )?;
                conn.execute_batch(
                    "CREATE UNIQUE INDEX IF NOT EXISTS idx_messages_local_id ON messages(local_id);",
                )?;
            }
            Ok(())
        },
    },
    // v14 → v15：messages 加 fail_code（这一行上一次被判失败的原因码）。
    //
    // **不回填**：v14 之前没有任何地方记过原因，回填只能靠猜（"大概是重试耗尽"），
    // 而猜出来的码会被界面当成事实念给用户。所以老行保持 NULL，含义写进契约：
    // **NULL = 这一格没记过原因**（老数据，或原因本身是自由文本）。
    // 也**不加索引**：它只随行读回，从不按码查（与 `mention_targets` 同一待遇）。
    Migration {
        from: 14,
        to: 15,
        description: "messages 加可空 fail_code（失败原因码，不回填）",
        run: |conn| {
            let table: bool = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'messages'",
                [],
                |r| r.get::<_, i64>(0),
            )? > 0;
            if table && !column_exists(conn, "messages", "fail_code")? {
                conn.execute("ALTER TABLE messages ADD COLUMN fail_code TEXT", [])?;
            }
            Ok(())
        },
    },
    // v15 → v16：`message_render.lang`（代码消息的显式语言）。
    //
    // **不回填**：v16 之前没有任何地方记过语言 ⇒ 老行保持 NULL，含义是"未指定"，
    // 接收端按内容自动识别（与现状完全一致）。也**不加索引**：它只随行读回。
    Migration {
        from: 15,
        to: 16,
        description: "message_render 加可空 lang（代码语言，不回填）",
        run: |conn| {
            // `ensure_column` 自带「表不在就无事可做 / 列已在就跳过」，重复执行安全。
            ensure_column(
                conn,
                "message_render",
                "lang",
                "ALTER TABLE message_render ADD COLUMN lang TEXT",
            )?;
            Ok(())
        },
    },
    // v16 → v17：把历史消息里已经存在的 `tags` 回填进关联表与候选池。
    //
    // 表与索引都在 SCHEMA 里（新老库启动即补齐），这个 step 只做 SCHEMA 表达不了的回填：
    // 混合版本期间，旧库可能已经从"新对端"收到过带 `tags` 的 todo 消息，但当时没人理解这个字段。
    // 按 (ts, id) 重放一遍即可幂等重建；没有这类消息时是空操作。
    Migration {
        from: 16,
        to: 17,
        description: "回填群任务标签关联与候选池（从历史 todo 消息）",
        run: |conn| rebuild_todo_tags_from_messages(conn),
    },
    Migration {
        from: 17,
        to: 18,
        description: "文件与群文件台账增加自定义表情标记",
        run: |conn| {
            let tx = conn.unchecked_transaction()?;
            ensure_column(
                &tx,
                "file_transfers",
                "sticker",
                "ALTER TABLE file_transfers ADD COLUMN sticker INTEGER NOT NULL DEFAULT 0",
            )?;
            ensure_column(
                &tx,
                "file_outbox",
                "sticker",
                "ALTER TABLE file_outbox ADD COLUMN sticker INTEGER NOT NULL DEFAULT 0",
            )?;
            ensure_column(
                &tx,
                "group_files",
                "sticker",
                "ALTER TABLE group_files ADD COLUMN sticker INTEGER NOT NULL DEFAULT 0",
            )?;
            tx.commit()
        },
    },
    // v18 → v19：表情库区分「运行时文件」与「导入原件」。宽进严出后 JPEG/BMP/TIFF/HEIC
    // 会归一化成 WebP；NULL 表示老数据原件就是 path，不能回填猜测。
    Migration {
        from: 18,
        to: 19,
        description: "custom_stickers 加 original_path（原件与归一化运行时分存）",
        run: |conn| {
            ensure_column(
                conn,
                "custom_stickers",
                "original_path",
                "ALTER TABLE custom_stickers ADD COLUMN original_path TEXT",
            )?;
            Ok(())
        },
    },
    Migration {
        from: 19,
        to: 20,
        description: "共享归档永久下载账本 + 回填已有下载事件",
        run: |conn| {
            crate::content::store::backfill_download_events(conn)?;
            Ok(())
        },
    },
    // v20 → v21：个人记录需要把「收藏 / 笔记 / 发给自己」分清楚。
    //
    // 上一轮实现只用 favorites.conv_id 猜来源，无法表达「一条自聊消息既属于发给自己，
    // 又被用户主动收藏」。`origin` 记来源域，`favorited` 记是否进入收藏分类；取消收藏
    // 只清后者，自聊归属仍在。老库里的自聊收藏在 v0.3 之前只可能是用户主动收藏，因此
    // 保留 favorited=1；笔记是上一轮新增的独立条目，归入笔记且不算收藏。
    Migration {
        from: 20,
        to: 21,
        description: "favorites 增加 origin/favorited（区分收藏、笔记与自发自收）",
        run: |conn| {
            ensure_column(
                conn,
                "favorites",
                "origin",
                "ALTER TABLE favorites ADD COLUMN origin TEXT NOT NULL DEFAULT 'favorite'",
            )?;
            ensure_column(
                conn,
                "favorites",
                "favorited",
                "ALTER TABLE favorites ADD COLUMN favorited INTEGER NOT NULL DEFAULT 1",
            )?;
            // 迁移测试会直接喂只有部分早期表的库（不是每次启动都先跑 SCHEMA）：
            // 表不在时这一步就是无事可做，不能因为 UPDATE 撞 no such table 拦住启动。
            let has_favorites: bool = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='favorites'",
                [],
                |r| r.get::<_, i64>(0),
            )? > 0;
            if has_favorites {
                conn.execute(
                    "UPDATE favorites SET origin='note', favorited=0
                      WHERE conv_id='' AND id=msg_id",
                    [],
                )?;
                let has_settings: bool = conn.query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='settings'",
                    [],
                    |r| r.get::<_, i64>(0),
                )? > 0;
                if has_settings {
                    conn.execute(
                        "UPDATE favorites SET origin='self'
                          WHERE conv_id=sender_id
                            AND conv_id=(SELECT value FROM settings WHERE key='device_id')",
                        [],
                    )?;
                }
            }
            Ok(())
        },
    },
];

/// 建表脚本 —— 表结构的**唯一真源**（另有一张 `content` 表由
/// `content/store.rs::ensure_schema` 建）。曾经另有一份手写 `schema.sql` 自称"与本文件一致"，
/// 实测两边表名集合不等而全仓没有一行代码读它 ⇒ 2026-09-26 退役。要再留一份"给人看的 DDL"，
/// 先回答"谁机器核对它一致"。
pub const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS friends (
    device_id TEXT PRIMARY KEY,
    nickname  TEXT NOT NULL,
    avatar    TEXT,
    x25519_pubkey  TEXT,
    ed25519_pubkey TEXT,
    added_at  INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS conversations (
    id        TEXT PRIMARY KEY,
    kind      TEXT NOT NULL,           -- 'single' | 'group'
    name      TEXT NOT NULL,
    avatar    TEXT,
    last_msg  TEXT,
    last_ts   INTEGER,
    unread    INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER,
    -- 本机置顶（纯本地偏好，不广播不同步）：列表排序时优先于 last_ts
    pinned    INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS messages (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    msg_id      TEXT UNIQUE NOT NULL,
    conv_id     TEXT NOT NULL,
    sender_id   TEXT NOT NULL,
    receiver_id TEXT NOT NULL,
    kind        TEXT NOT NULL,          -- text | code | image | file | system
    content     TEXT NOT NULL,
    ts          INTEGER NOT NULL,
    seq         INTEGER NOT NULL DEFAULT 0,
    status      TEXT NOT NULL DEFAULT 'sent',
    -- @ 的落点（JSON 数组 `[{id,name,n}]`，见 `protocol::MentionTarget`）。
    -- **可空，NULL = 不知道**（老行 / 老对端 / 这一列写坏了）⇒ 呈现层按昵称兜底。
    -- 不加索引：它只随行读回，从不按内容查（热查询仍走 `idx_messages_conv_seq`）。
    mention_targets TEXT,
    -- **持久本地身份**（v13→v14）：乐观气泡在服务端 msg_id 到达之前就要有一个稳定 key；
    -- 列表（VirtualList）按它做 Vue key，服务端 id 到达后只更新字段、不换 key。
    -- 老行由迁移回填 msg_id；新行由插入 SQL 的 COALESCE(?local_id, msg_id) 保证非空。
    local_id TEXT,
    -- **上一次判失败的原因码**（v14→v15，稳定大写蛇形，词表见 `error_codes::MESSAGE_FAIL_CODES`）。
    -- 可空，且 **NULL 是有含义的**：这一格没记过原因（v15 之前的老行，或原因只是自由文本）。
    -- 只在 `status = 'failed'` 时被读：Ack 迟到可以把 failed 推进成 delivered（`ack_delivered`
    -- 的谓词不含 failed），那一行上留着的旧码此时不该上屏。
    -- 不加索引：只随行读回，从不按码查（与 `mention_targets` 同一待遇）。
    fail_code TEXT
);
CREATE INDEX IF NOT EXISTS idx_messages_conv ON messages(conv_id, ts);
CREATE TABLE IF NOT EXISTS mention_receipts (
    msg_id     TEXT PRIMARY KEY,
    conv_id    TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    cleared_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_mention_receipts_active
    ON mention_receipts(conv_id, created_at) WHERE cleared_at IS NULL;
-- ⚠️ `idx_messages_conv_seq` **不在这里**，而且不能放进来：`seq` 是迁移 v2→v3 才加到
-- `messages` 上的列，而 `execute_batch(SCHEMA)` 跑在迁移**之前** ⇒ 老库里这句会
-- `no such column: seq` 直接让 `init()` 失败（用户打不开自己的库）。
-- 它的家在 `ensure_post_schema_shape`（两条分支都经过：老库由 v2→v3 在建列之后建，
-- 新库不重放迁移、由那个函数补）—— 顺序是语义，不是风格问题。
-- 判据测试：`migration_tests::index_on_a_migration_added_column_must_not_live_in_schema`
-- + `migration_tests::fresh_schema_alone_has_exactly_the_migrated_shape`。

-- 每会话逻辑时钟（Lamport 风格，单调递增）。消息排序与群聊清空边界都以此为准，
-- 不使用发送方或接收方的墙上时钟。
CREATE TABLE IF NOT EXISTS conversation_clocks (
    conv_id TEXT PRIMARY KEY,
    seq     INTEGER NOT NULL
);

-- 撤回的**权威集合**（G-Set，只增不减）。`messages` 行的 content 置空 / kind='recalled'
-- 只是它的**物化视图** —— 两者都必需：撤回事件可能先于被撤回消息到达
-- （Gossip 泛洪与 outbox 直发是两条无顺序保证的路径），只靠 UPDATE 会打到 0 行，
-- 随后消息正常落库 ⇒ 撤回失效。落库前查这张表即可解决「先撤后到」。
CREATE TABLE IF NOT EXISTS group_recalled_messages (
    conv_id     TEXT NOT NULL,
    msg_id      TEXT NOT NULL,
    recaller_id TEXT NOT NULL,
    seq         INTEGER NOT NULL,
    PRIMARY KEY (conv_id, msg_id)
);
-- 判定"这条消息是否已被撤回"只给 msg_id（`is_recalled`），PK 的前缀是 conv_id 用不上
-- ⇒ 每次群收件都要全表扫这张**只增不减**的 G-Set。这条索引在收件热路径上。
CREATE INDEX IF NOT EXISTS idx_group_recalled_msg ON group_recalled_messages(msg_id);

CREATE TABLE IF NOT EXISTS pending_group_recalls (
    conv_id       TEXT NOT NULL,
    target_msg_id TEXT NOT NULL,
    recaller_id   TEXT NOT NULL,
    event_id      TEXT NOT NULL,
    seq           INTEGER NOT NULL,
    envelope_json TEXT NOT NULL,
    received_at   INTEGER NOT NULL,
    expires_at    INTEGER NOT NULL,
    attempts      INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL,
    PRIMARY KEY (conv_id, target_msg_id, recaller_id)
);
CREATE INDEX IF NOT EXISTS idx_pending_group_recalls_group
    ON pending_group_recalls(conv_id, received_at);
CREATE INDEX IF NOT EXISTS idx_pending_group_recalls_expiry
    ON pending_group_recalls(expires_at);

-- 代码/文本消息渲染切换的 LWW 状态：只存最后一次生效的 (seq, mode, lang)。
-- `messages.kind` 是它的物化视图；用独立表而不是给 messages 加列，避免老库迁移。
-- `lang` 是代码消息的显式语言；NULL = 未指定（接收端按内容自动识别，旧语义）。
CREATE TABLE IF NOT EXISTS message_render (
    msg_id TEXT PRIMARY KEY,
    seq    INTEGER NOT NULL,
    mode   TEXT NOT NULL,
    lang   TEXT
);

CREATE TABLE IF NOT EXISTS groups (
    id         TEXT PRIMARY KEY,
    name       TEXT NOT NULL,
    creator    TEXT NOT NULL,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS group_members (
    group_id  TEXT NOT NULL,
    device_id TEXT NOT NULL,
    PRIMARY KEY (group_id, device_id)
);

-- 群管理员（≤3，不含群主）：群主权威任免，随 GroupKey 同步到各成员本机。
CREATE TABLE IF NOT EXISTS group_admins (
    group_id  TEXT NOT NULL,
    device_id TEXT NOT NULL,
    PRIMARY KEY (group_id, device_id)
);

-- 群成员已读位置：每个成员只保留读到的最大时间戳
CREATE TABLE IF NOT EXISTS group_reads (
    group_id      TEXT NOT NULL,
    reader_id     TEXT NOT NULL,
    last_read_ts  INTEGER NOT NULL,
    PRIMARY KEY (group_id, reader_id)
);

-- 离线补发队列：发给离线/未连接好友的消息
CREATE TABLE IF NOT EXISTS outbox (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    msg_id     TEXT NOT NULL UNIQUE,
    peer_id    TEXT NOT NULL,
    payload    TEXT NOT NULL,          -- 序列化后的 Message JSON
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_outbox_peer ON outbox(peer_id);
CREATE INDEX IF NOT EXISTS idx_outbox_created ON outbox(created_at);

-- 群消息离线补发队列：同一 msg_id 需按成员各自维护投递状态。
CREATE TABLE IF NOT EXISTS group_outbox (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    msg_id     TEXT NOT NULL,
    group_id   TEXT NOT NULL,
    peer_id    TEXT NOT NULL,
    payload    TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    -- 每成员投递台账（迁移 v12→v13）：pending | delivered | cancelled | failed。
    -- Ack 不再删行：删行后无法回答“谁已收/谁没收”，也无法按成员补发。
    status     TEXT NOT NULL DEFAULT 'pending',
    UNIQUE(msg_id, peer_id)
);
CREATE INDEX IF NOT EXISTS idx_group_outbox_peer ON group_outbox(peer_id);
CREATE INDEX IF NOT EXISTS idx_group_outbox_group ON group_outbox(group_id);
CREATE INDEX IF NOT EXISTS idx_group_outbox_created ON group_outbox(created_at);

CREATE TABLE IF NOT EXISTS file_transfers (
    id         TEXT PRIMARY KEY,
    peer_id    TEXT NOT NULL,
    name       TEXT NOT NULL,
    size       INTEGER NOT NULL,
    direction  TEXT NOT NULL,          -- 'send' | 'receive'
    status     TEXT NOT NULL,          -- 'pending'|'active'|'done'|'failed'|'sent'|'cancelled'（sent=send 侧已写出但无对端回执；cancelled=用户/对端主动取消）
    path       TEXT,
    progress   REAL NOT NULL DEFAULT 0,
    -- 1 = 用户/对端主动取消，终态墓碑：之后的进度/attempt/续传不得把 status 写回 active/done。
    -- 自动超时/重试耗尽仍是 0（保留断点续传的复活能力）。迁移 v11→v12 补列。
    cancel_terminal INTEGER NOT NULL DEFAULT 0,
    sticker    INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
-- 传输面板首屏是 `ORDER BY created_at DESC` —— 零索引时每次打开都要全表扫 +
-- 临时 B-tree 排序，而行数是只增的（历史传输不删）。
CREATE INDEX IF NOT EXISTS idx_file_transfers_created ON file_transfers(created_at DESC);
-- DB-03：`list_transfers` 只回「未完成 + 最近 N 条终态」，两条腿各用一条索引。
-- 终态那条走上面的 `idx_file_transfers_created`（按序扫、凑够 N 条就停）；
-- 未完成那条必须**自己有一条**：`status IN ('pending','active')` 不在任何索引里，
-- 否则每次读都要把只增的历史表整扫一遍才能捞出那几行。
-- 部分索引（partial index）的谓词与查询里的谓词逐字一致，SQLite 才肯用它。
CREATE INDEX IF NOT EXISTS idx_file_transfers_open ON file_transfers(created_at DESC)
    WHERE status IN ('pending','active');

-- 文件离线投递队列：断线后重启可恢复，重连后自动补发。
CREATE TABLE IF NOT EXISTS file_outbox (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    transfer_id     TEXT NOT NULL UNIQUE,
    peer_id         TEXT NOT NULL,
    group_id        TEXT,
    local_path      TEXT NOT NULL,
    name            TEXT NOT NULL,
    size            INTEGER NOT NULL,
    status          TEXT NOT NULL DEFAULT 'pending',  -- 'pending' | 'sending' | 'failed' | 'cancelled'（后者=用户主动取消，见 INV-P26）
    attempts        INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL,
    sticker         INTEGER NOT NULL DEFAULT 0,
    created_at      INTEGER NOT NULL
);
-- 取某 peer 待投递的文件是「每次建链 / 每次心跳」都跑一遍的读：判据是
-- peer_id + status + `next_attempt_at <= now`。原先的 (peer_id, status) 只能定位到
-- "这个 peer 的所有待发行"，时间窗还得逐行回表比 ⇒ 把 next_attempt_at 收进第三列。
-- ⚠️ 被它取代的旧 `idx_file_outbox_peer` **不在这里**（SCHEMA 造不出"删"），
-- 由迁移 v8→v9 一次性删掉；两处都写会变成每次启动"建了又删"。
CREATE INDEX IF NOT EXISTS idx_file_outbox_peer_due ON file_outbox(peer_id, status, next_attempt_at);
CREATE INDEX IF NOT EXISTS idx_file_outbox_created ON file_outbox(created_at);

-- 群文件：一个 transfer_id 对应一个群文件。
-- 每个群成员的投递状态在 group_file_recipients 中独立维护（DB 是最终状态来源）。
CREATE TABLE IF NOT EXISTS group_files (
    transfer_id TEXT PRIMARY KEY,
    group_id    TEXT NOT NULL,
    sender_id   TEXT NOT NULL,
    name        TEXT NOT NULL,
    size        INTEGER NOT NULL,
    sha256      TEXT NOT NULL,
    status      TEXT NOT NULL DEFAULT 'pending',  -- 'pending' | 'sending' | 'completed' | 'failed' | 'cancelled'（后者=用户主动取消整条群文件，B2 的硬终态，见 INV-P26）
    created_at  INTEGER NOT NULL,
    scope       TEXT NOT NULL DEFAULT 'chat',      -- 'chat' | 'todo'
    todo_id     TEXT NOT NULL DEFAULT '',
    sticker     INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_group_files_group ON group_files(group_id);

-- 群文件 per-recipient 投递状态：同一 (transfer_id, recipient_id) 唯一
CREATE TABLE IF NOT EXISTS group_file_recipients (
    transfer_id  TEXT NOT NULL,
    recipient_id TEXT NOT NULL,
    status       TEXT NOT NULL DEFAULT 'pending',  -- 'pending' | 'sending' | 'completed' | 'failed' | 'cancelled'（后者=用户取消这一格；这张表**不需要墓碑列**：只有主动取消会写 cancelled，状态本身就是墓碑）
    progress     REAL NOT NULL DEFAULT 0,
    updated_at   INTEGER NOT NULL,
    PRIMARY KEY (transfer_id, recipient_id)
);
CREATE INDEX IF NOT EXISTS idx_group_file_recipients_status
    ON group_file_recipients(transfer_id, status);
-- 离线投递定向查询：peer 上线时按 recipient 精确取其 pending 群文件
CREATE INDEX IF NOT EXISTS idx_group_file_recipients_recipient
    ON group_file_recipients(recipient_id, status);

-- 群文件 ACK 的**持久化账本**（2026-10-21）。
-- 为什么需要这张表：ACK 帧是**一次性**的（对端不会为同一条 transfer 再发第二遍），
-- 而落库可能失败（SQLITE_BUSY / 磁盘满 / 进程被杀）⇒ 一条**已经送达**的群文件会永远停在 sending。
-- 现在先把"收到过这条 ACK"落一行，再做状态收尾；收尾失败 ⇒ 这一行留着，
-- 由进程级清扫器（network/transport/outbox_sweep.rs）重放 ⇒ **跨进程也能恢复**。
-- 老库没有这张表：SCHEMA 每次启动都会跑一遍（IF NOT EXISTS）⇒ 自动补齐，历史数据一行不动；
-- 协议帧与消息格式**一个字都没改** ⇒ 老 peer 与新版本互操作不变。
CREATE TABLE IF NOT EXISTS group_file_acks (
    transfer_id  TEXT NOT NULL,
    recipient_id TEXT NOT NULL,
    group_id     TEXT NOT NULL,
    success      INTEGER NOT NULL DEFAULT 0,   -- 1 = 对端收成功，0 = 对端失败
    received_at  INTEGER NOT NULL,
    attempts     INTEGER NOT NULL DEFAULT 0,   -- 重放次数（超上界 ⇒ 落 failed 终态，不许永久挂起）
    last_error   TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (transfer_id, recipient_id)
);
-- 重放查询：按收到时间取最早的一小批（每 tick 一批，不做全表扫）
CREATE INDEX IF NOT EXISTS idx_group_file_acks_received ON group_file_acks(received_at);

-- 待发已读回执：进程重启后从 DB 恢复，避免 ReadReceipt 丢失
CREATE TABLE IF NOT EXISTS pending_reads (
    peer_id       TEXT PRIMARY KEY,
    last_read_ts  INTEGER NOT NULL
);

-- 待发群已读回执：成员离线/链路不可用时暂存，建链/心跳时补发。
CREATE TABLE IF NOT EXISTS pending_group_reads (
    group_id      TEXT NOT NULL,
    peer_id       TEXT NOT NULL,
    last_read_ts  INTEGER NOT NULL,
    PRIMARY KEY (group_id, peer_id)
);
CREATE INDEX IF NOT EXISTS idx_pending_group_reads_peer ON pending_group_reads(peer_id);

-- 收藏（微信式）：**独立本地存储**，不随会话删除、不随消息清理消失。
--
-- 为什么是独立表而不是像置顶/待办那样发一条 kind='pin' 的静默消息：那些是"消息的派生状态"，
-- 随消息生命周期走；收藏是"用户对某条内容的**独立副本**"——原消息被删、会话被删、
-- 本机存储清理之后，收藏仍要能打开。所以这里存 content 快照，并把媒体**复制**一份到
-- 收藏专用目录（`media_path`），副本路径已改写进 `content.path`。
--
-- UNIQUE(msg_id)：同一条消息重复收藏是幂等的（INSERT OR IGNORE），不会攒出两条。
-- Only paths written by the managed-copy pipeline are eligible for reclamation.
CREATE TABLE IF NOT EXISTS managed_copies (
    path TEXT PRIMARY KEY,
    digest TEXT NOT NULL,
    bytes INTEGER NOT NULL,
    retired INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS managed_digest ON managed_copies(digest,bytes);
-- 引用检查按消息正文里的 path 走表达式索引，避免 5 万条消息 × 200 个附件反复全表扫
-- （P1-09）。谓词/表达式必须与查询逐字一致，SQLite 才会选中这条部分索引。
CREATE INDEX IF NOT EXISTS idx_messages_media_path ON messages(
    CASE WHEN json_valid(content) THEN json_extract(content,'$.path') END
);
CREATE INDEX IF NOT EXISTS idx_file_outbox_local_path ON file_outbox(local_path);
CREATE INDEX IF NOT EXISTS idx_file_transfers_path ON file_transfers(path);
CREATE TRIGGER IF NOT EXISTS retire_message_file AFTER DELETE ON messages
WHEN OLD.kind IN ('image','file') AND json_valid(OLD.content)
BEGIN
    UPDATE managed_copies SET retired=1 WHERE path=json_extract(OLD.content,'$.path');
END;
CREATE TRIGGER IF NOT EXISTS retire_recalled_file AFTER UPDATE OF kind ON messages
WHEN NEW.kind='recalled' AND OLD.kind IN ('image','file') AND json_valid(OLD.content)
BEGIN
    UPDATE managed_copies SET retired=1 WHERE path=json_extract(OLD.content,'$.path');
END;

CREATE TABLE IF NOT EXISTS history_cleanup (
    conv_id TEXT PRIMARY KEY,
    through_id INTEGER NOT NULL,
    boundary INTEGER NOT NULL
);
-- 本次清理任务冻结的候选附件路径：回收结果只按这份清单统计，不混入其他会话的
-- retired 行；任务未完成时保留，重启后据此继续核账与回收（P0-03）。
CREATE TABLE IF NOT EXISTS history_cleanup_files (
    conv_id TEXT NOT NULL,
    through_id INTEGER NOT NULL,
    path TEXT NOT NULL,
    PRIMARY KEY (conv_id, through_id, path)
);
-- 受管文件的文件身份（卷序列号+文件索引 / dev+ino）。删除前必须与登记一致，
-- 防止同名新文件在旧路径上被误删；旧数据没有记录时按摘要/大小核验后回填。
CREATE TABLE IF NOT EXISTS managed_reclaim (
    path TEXT PRIMARY KEY,
    file_identity TEXT NOT NULL DEFAULT '',
    updated_at INTEGER NOT NULL DEFAULT 0
);
-- 可恢复隔离日志：先把文件移入隔离区，再复核引用并物理删除；中途崩溃/删除失败时
-- 这一行保留，重启后据此补完或按新增引用还原。
CREATE TABLE IF NOT EXISTS reclaim_quarantine (
    path TEXT PRIMARY KEY,
    quarantine_path TEXT NOT NULL,
    file_identity TEXT NOT NULL DEFAULT '',
    digest TEXT NOT NULL,
    bytes INTEGER NOT NULL DEFAULT 0,
    state TEXT NOT NULL DEFAULT 'moving',
    updated_at INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS personal_records (
    msg_id TEXT PRIMARY KEY,
    title TEXT NOT NULL DEFAULT '',
    body TEXT NOT NULL DEFAULT '',
    revision INTEGER NOT NULL DEFAULT 1,
    edited_at INTEGER NOT NULL,
    removed INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS favorites (
    id           TEXT PRIMARY KEY,              -- uuid：删除/预览都按它定位
    msg_id       TEXT NOT NULL,
    conv_id      TEXT NOT NULL,
    sender_id    TEXT NOT NULL,
    kind         TEXT NOT NULL,                 -- text | code | image | file
    content      TEXT NOT NULL,                 -- 收藏时的快照（媒体已改写成副本路径）
    ts           INTEGER NOT NULL,              -- 原消息时间
    favorited_at INTEGER NOT NULL,              -- 收藏时间（列表排序键）
    media_path   TEXT,                          -- 收藏副本绝对路径（仅 image/file）
    media_size   INTEGER NOT NULL DEFAULT 0,
    -- 来源域（v20→v21）：favorite=聊天收藏，note=独立笔记，self=发给自己。
    -- 与 favorited 分开：自聊消息被主动收藏后 origin 仍是 self，同时进入两个分类。
    origin       TEXT NOT NULL DEFAULT 'favorite',
    favorited    INTEGER NOT NULL DEFAULT 1
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_favorites_msg  ON favorites(msg_id);
CREATE INDEX        IF NOT EXISTS idx_favorites_time ON favorites(favorited_at DESC);
CREATE INDEX        IF NOT EXISTS idx_favorites_media_path ON favorites(media_path);
-- 收藏里的“间接附件”（合并转发条目、任务卡图片等按 cid 取字节的内容）在收藏成功时
-- 独立复制进收藏目录，记录在此表。读取时优先内容台账；原消息/内容台账清理后仍可按
-- cid 从这里的收藏副本读出。favorite_id 随收藏删除一并清理。
CREATE TABLE IF NOT EXISTS favorite_content_refs (
    favorite_id TEXT NOT NULL,
    cid         TEXT NOT NULL,
    path        TEXT NOT NULL,
    size        INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (favorite_id, cid)
);
CREATE INDEX IF NOT EXISTS idx_favorite_content_cid ON favorite_content_refs(cid);
CREATE INDEX IF NOT EXISTS idx_favorite_content_path ON favorite_content_refs(path);
-- 收藏记录被显式删除时，它持有的受管副本才进入可回收流程。取消自聊收藏只是把
-- favorited 置 0，不删除 favorites 行，因此不会触发这条触发器。
CREATE TRIGGER IF NOT EXISTS retire_favorite_file AFTER DELETE ON favorites
WHEN OLD.media_path IS NOT NULL
BEGIN
    UPDATE managed_copies SET retired=1 WHERE path=OLD.media_path;
END;

CREATE TABLE IF NOT EXISTS custom_stickers (
    id            TEXT PRIMARY KEY,
    sha256        TEXT NOT NULL UNIQUE,
    path          TEXT NOT NULL,
    thumb_path    TEXT NOT NULL,
    name          TEXT NOT NULL,
    mime          TEXT NOT NULL,
    width         INTEGER NOT NULL,
    height        INTEGER NOT NULL,
    frame_count   INTEGER NOT NULL DEFAULT 1,
    size          INTEGER NOT NULL,
    sort_at       INTEGER NOT NULL,
    source_msg_id TEXT,
    original_path TEXT
);
CREATE INDEX IF NOT EXISTS idx_custom_stickers_sort ON custom_stickers(sort_at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_custom_stickers_path ON custom_stickers(path);
CREATE INDEX IF NOT EXISTS idx_custom_stickers_original_path ON custom_stickers(original_path);

-- 群任务标签（2026-11-05）：当前关联 + 历史候选池。
--
-- 主键 (todo_id, tag) 就是唯一约束：同一个任务重复挂同一个标签会被 SQLite 直接拒掉
-- （载荷归一化已经先去重，这里是最后一道闸；反例自证见 migration_tests）。
-- 候选池按 group 维度独立：移除标签只删关联行，不删池；池按 last_used_at 自动清理。
CREATE TABLE IF NOT EXISTS todo_task_tags (
    group_id   TEXT NOT NULL,
    todo_id    TEXT NOT NULL,
    tag        TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (todo_id, tag)
);
CREATE INDEX IF NOT EXISTS idx_todo_task_tags_group ON todo_task_tags(group_id);

CREATE TABLE IF NOT EXISTS todo_tag_pool (
    group_id     TEXT NOT NULL,
    tag          TEXT NOT NULL,
    use_count    INTEGER NOT NULL DEFAULT 0,
    last_used_at INTEGER NOT NULL,
    PRIMARY KEY (group_id, tag)
);
CREATE INDEX IF NOT EXISTS idx_todo_tag_pool_recent ON todo_tag_pool(group_id, last_used_at DESC);

-- 外部应用设备认证（2026-11-13，external-app-device-auth Phase 2）：RP 专属绑定。
--
-- 每个 RP（rp_origin + client_id）一条独立绑定：RP 专属 Ed25519 登录密钥（与 P2P 身份密钥
-- 分开，避免跨站关联）+ pairwise 随机 subject。secret_key 与身份密钥同一保护类（本地 SQLite
-- + 0700 目录，无系统 Keychain，限制见设计文档 §3.1）；**绝不**经命令/事件序列化到前端
-- （INV-P18：内部行结构不 derive Serialize，前端清单只拿公钥面）。撤销只置 status/revoked_at，
-- 不静默删密钥；旧公钥须由 RP 账号页撤销，重装/清数据后需重新显式绑定。
CREATE TABLE IF NOT EXISTS rp_device_bindings (
    rp_origin        TEXT NOT NULL,
    client_id        TEXT NOT NULL,
    display_name     TEXT NOT NULL,
    kid              TEXT NOT NULL,
    public_key       TEXT NOT NULL,
    secret_key       TEXT NOT NULL,
    pairwise_subject TEXT NOT NULL,
    scopes           TEXT NOT NULL,
    status           TEXT NOT NULL DEFAULT 'active',
    created_at       INTEGER NOT NULL,
    last_used_at     INTEGER,
    revoked_at       INTEGER,
    PRIMARY KEY (rp_origin, client_id)
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_rp_bindings_kid ON rp_device_bindings(kid);

-- 共享归档下载账本（v20）。只存相对路径与身份快照，不存 IP 或本机绝对路径。
-- status: owner sent/confirmed；downloader received/completed_unconfirmed/confirmed/rejected/abandoned。
CREATE TABLE IF NOT EXISTS share_download_events (
    event_id        TEXT PRIMARY KEY,
    role            TEXT NOT NULL,
    peer_id         TEXT NOT NULL,
    peer_nickname   TEXT NOT NULL,
    transfer_id     TEXT NOT NULL UNIQUE,
    plan_id         TEXT NOT NULL,
    root_path       TEXT NOT NULL,
    manifest_sha256 TEXT NOT NULL,
    sha256          TEXT NOT NULL,
    size            INTEGER NOT NULL,
    format_version  INTEGER NOT NULL,
    status          TEXT NOT NULL,
    attempt_id      TEXT NOT NULL,
    started_at      INTEGER NOT NULL,
    completed_at    INTEGER,
    receipt_id      TEXT,
    ack_id          TEXT
);
CREATE INDEX IF NOT EXISTS idx_share_events_role_time ON share_download_events(role,started_at DESC);
CREATE INDEX IF NOT EXISTS idx_share_events_peer ON share_download_events(role,peer_id,started_at DESC);
CREATE INDEX IF NOT EXISTS idx_share_events_status ON share_download_events(role,status,started_at DESC);
CREATE TABLE IF NOT EXISTS share_archive_entries (
    event_id TEXT NOT NULL,
    path TEXT NOT NULL,
    is_dir INTEGER NOT NULL,
    size INTEGER NOT NULL,
    mtime_ms INTEGER NOT NULL,
    sha256 TEXT,
    PRIMARY KEY(event_id,path)
);
-- 完成回执 outbox：只有有效终态 Ack 或用户放弃才收敛，不自动过期。
CREATE TABLE IF NOT EXISTS share_receipt_outbox (
    receipt_id TEXT PRIMARY KEY,
    event_id TEXT NOT NULL UNIQUE,
    peer_id TEXT NOT NULL,
    payload TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt_at INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    last_error TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_share_receipt_due ON share_receipt_outbox(status,next_attempt_at);
-- 手动删除后的最小墓碑：迟到/重放回执仍可得到 deleted，不恢复历史。
CREATE TABLE IF NOT EXISTS share_event_tombstones (
    event_id TEXT PRIMARY KEY,
    receipt_id TEXT,
    deleted_at INTEGER NOT NULL
);
"#;

/// 迁移前备份的保留份数（含本次刚生成的那一份）。
///
/// 3 份够覆盖"连续两次升级都出问题、要回头看上一版"的场景；再多只是在磁盘上堆积
/// **完整消息库 + 身份密钥**的副本（审计 DB-02）。迁移是低频事件，所以取小不取大。
const MAX_MIGRATION_BACKUPS: usize = 3;

/// 迁移备份清扫失败（审计 DB-02）。
///
/// **不中止启动**：库和备份都还在，删不掉的是旧副本 —— 那是磁盘/权限问题，不该把用户
/// 拦在应用外面。但必须带码落日志：否则"备份越堆越多"这件事在日志里完全看不见。
#[derive(Debug, thiserror::Error)]
#[error("迁移备份清扫失败：{path}: {reason}")]
pub struct BackupSweepError {
    path: String,
    reason: String,
}

impl BackupSweepError {
    /// 给日志与支持人员检索的错误码。
    pub fn code(&self) -> &'static str {
        "BACKUP_SWEEP_FAILED"
    }
}

/// 启动/迁移后的**统一清扫**：补齐历史备份的 `0600`，并把超出保留份数的旧备份删掉。
///
/// 5.0.22–5.0.25 创建的备份可能是 `0644`（B6 只保证新备份是 `0600`），里面含身份密钥与
/// 全部消息，所以先统一收紧再谈删。只匹配本库的 `<stem>.pre-v…-to-v….db`，不碰同目录
/// 其它文件/目录。
///
/// 返回删掉的份数（日志用）。某一份删不掉不会让后面可删的继续留着：走完全部候选，
/// 最后报第一处失败 —— 一次清零比每次启动都剩同一批更有用。
fn sweep_old_backups(db_path: &Path) -> std::result::Result<usize, BackupSweepError> {
    let backups = migration_backups_newest_first(db_path).map_err(|e| BackupSweepError {
        path: db_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .display()
            .to_string(),
        reason: format!("扫描备份目录: {e}"),
    })?;
    for p in &backups {
        restrict_to_owner(p);
    }
    let mut removed = 0usize;
    let mut first_err: Option<BackupSweepError> = None;
    for p in backups.into_iter().skip(MAX_MIGRATION_BACKUPS) {
        match std::fs::remove_file(&p) {
            Ok(()) => removed += 1,
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(BackupSweepError {
                        path: p.display().to_string(),
                        reason: format!("删除过期备份: {e}"),
                    });
                }
            }
        }
    }
    first_err.map_or(Ok(removed), Err)
}

/// `gosslan.db` → `gosslan.db-wal` / `gosslan.db-shm`（不能用 `with_extension`，会吃掉 `.db`）。
fn sidecar_path(path: &Path, suffix: &str) -> std::path::PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    std::path::PathBuf::from(s)
}

/// 迁移前一致性快照 + 可验证判据（数据安全优先）。
///
/// 为什么用 `VACUUM INTO` 而不是复制主文件：WAL 模式下已提交数据可能还在 `-wal` 里，
/// 直接 `fs::copy` 主文件（或连同 `-wal/-shm` 一起）不是原子快照。`VACUUM INTO` 由
/// SQLite 自己开读事务，把**已提交状态**写成一个独立单文件；随后用只读连接校验
/// `integrity_check=ok`、迁移前版本、业务表数，三者任一不满足就中止迁移并保留原库。
///
/// 备份名带进程 id + 纳秒时间戳：失败重试不会覆盖上一份可用备份。**不在这里删除旧备份** ——
/// 保留策略统一由 `sweep_old_backups`（`MAX_MIGRATION_BACKUPS`）在启动路径上裁决，
/// 否则"谁在什么时候删"会散成好几处口径。
fn backup_before_migration(
    conn: &Connection,
    db_path: &Path,
    from_version: u32,
    expected_tables: i64,
) -> std::result::Result<(), InitError> {
    let parent = db_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = db_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("gosslan");
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let backup = parent.join(format!(
        "{stem}.pre-v{from_version}-to-v{DB_VERSION}-{}-{stamp}.db",
        std::process::id()
    ));
    let backup_str = backup.to_string_lossy().to_string();
    let fail = |reason: String| InitError::Backup {
        path: backup_str.clone(),
        reason,
    };
    conn.execute("VACUUM INTO ?1", [backup_str.as_str()])
        .map_err(|e| fail(format!("VACUUM INTO: {e}")))?;
    // 备份是完整副本（含身份密钥与消息），权限不得比原库宽。
    restrict_to_owner(&backup);
    let check = Connection::open_with_flags(&backup, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|e| fail(format!("打开备份: {e}")))?;
    let integrity: String = check
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .map_err(|e| fail(format!("integrity_check: {e}")))?;
    if integrity != "ok" {
        return Err(fail(format!("integrity_check 结果不是 ok：{integrity}")));
    }
    let version: u32 = check
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| fail(format!("读取备份版本: {e}")))?;
    if version != from_version {
        return Err(fail(format!(
            "备份 user_version={version}，迁移前应为 {from_version}"
        )));
    }
    let tables: i64 = check
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| fail(format!("统计备份表数: {e}")))?;
    if tables != expected_tables {
        return Err(fail(format!(
            "备份业务表数={tables}，迁移前为 {expected_tables}"
        )));
    }
    eprintln!(
        "[gosslan-db] pre-migration backup ok: {backup_str} \
         (v{from_version}→v{DB_VERSION}, tables={tables}, integrity=ok)"
    );
    Ok(())
}

/// DDL 阶段的错误分类：**格式问题**（文件不是数据库 / 库损坏）仍按 `Sqlite` 报，
/// 只有"库是好的、但这批 DDL 没写成"才是 `SchemaMigrate`。
///
/// 为什么要分：损坏库的既有判据（`a_corrupt_database_is_rejected_and_left_byte_for_byte_untouched`）
/// 与启动文案都认 `InitError::Sqlite`；如果一律包成 `SchemaMigrate`，用户会看到
/// "表结构事务失败"这种指错方向的提示，而实际是文件根本不是数据库。
fn ddl_error(stage: &str, e: rusqlite::Error) -> InitError {
    let format_problem = match &e {
        rusqlite::Error::SqliteFailure(code, _) => matches!(
            code.code,
            rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt
        ),
        _ => false,
    };
    if format_problem {
        InitError::Sqlite(e)
    } else {
        InitError::SchemaMigrate {
            reason: format!("{stage}: {e}"),
        }
    }
}

/// 把「基础 schema + 内容层 schema」作为**一个** DDL 事务应用（审计 DB-01）。
///
/// 旧实现是两句独立的 `execute_batch`：第一句建完全部表、第二句失败（磁盘满，或两次调用
/// 之间被 kill）时，库里就留下"一半新、一半旧"的形状 —— 下次启动既不算 fresh（数表 > 0），
/// 也未必还能按旧版本重放迁移，只能人工恢复。`SCHEMA` 与 `ensure_schema` 里都只有
/// `CREATE ...` / `ALTER TABLE`，没有 `PRAGMA journal_mode` 那类不能进事务的语句。
///
/// `ddl` 在生产路径恒为 `SCHEMA`；这个参数只为回归用例留一个注入点 —— 不给注入点，
/// "整批回滚"就只能靠人相信（用例会喂一份中途会失败的 DDL）。
fn apply_base_schema_atomically(
    conn: &Connection,
    ddl: &str,
    fresh_version: Option<u32>,
) -> std::result::Result<(), InitError> {
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| ddl_error("开启 DDL 事务", e))?;
    tx.execute_batch(ddl)
        .map_err(|e| ddl_error("基础 schema", e))?;
    crate::content::store::ensure_schema(&tx).map_err(|e| ddl_error("内容层 schema", e))?;
    // 全新库的 `user_version` 必须和建表在**同一个事务**里（审计 DB-01 复审）：
    // 崩在"表建完、版本还没写"之间，下次启动会看到 current=0 + 表齐全 ⇒ 判成老库、
    // 先备份再重放整条迁移链。写进事务之后只有"全有"与"全无"两种形状。
    if let Some(version) = fresh_version {
        tx.pragma_update(None, "user_version", version)
            .map_err(|e| ddl_error("写入初始版本", e))?;
    }
    tx.commit().map_err(|e| ddl_error("提交 DDL 事务", e))?;
    Ok(())
}

/// 打开（或创建）数据库并执行迁移 —— **测试便捷入口**（生产走 [`init_with_notices`]，
/// 因为它需要把启动期诊断串交给 logger）。
///
/// `#[cfg(test)]`：留一个不带诊断串的签名只会让未来的生产调用点悄悄丢掉那几条日志。
#[cfg(test)]
pub fn init(path: &Path) -> std::result::Result<Connection, InitError> {
    init_with_notices(path).map(|(conn, _)| conn)
}

/// 同 [`init`]，另外把"启动阶段只能排队、等 logger 就绪后再写"的诊断串带出来。
///
/// 审计 DB-02 复审：备份清扫失败原来只 `eprintln!` —— 打包后的 Windows 没有控制台，
/// 那条 `code=BACKUP_SWEEP_FAILED` 在生产里等于没写。现在由调用方（`state.rs`）
/// 在 `Logger::new` 之后用 `logger.warn` 落盘。
pub fn init_with_notices(path: &Path) -> std::result::Result<(Connection, Vec<String>), InitError> {
    let mut startup_notices: Vec<String> = Vec::new();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let conn = Connection::open(path)?;
    // 先收紧主库权限：SQLite 之后新建的 `-wal/-shm` 会沿用主库的权限位。
    restrict_to_owner(path);
    // 备份 / VACUUM / 其它进程短暂持锁时不要立刻 SQLITE_BUSY；5s 内排队等待。
    // 这不是"把锁竞争藏起来"：等待有上界，超时仍返回错误，调用方照常进入错误态。
    conn.busy_timeout(Duration::from_secs(5))?;
    // S13: 数据库版本高于当前程序 — 说明用户从更新版本的 App 降级了，旧代码不认识新
    // schema，继续使用会导致数据损坏。**拒绝继续，不降级、不删除。**
    //
    // ★ 位置是**语义的一部分**：必须早于下面任何一句写操作。`execute_batch(SCHEMA)`
    //   看着是 `CREATE TABLE IF NOT EXISTS`（对老表无害），但它确实写文件，而且一旦先跑它，
    //   "你的数据没有被改动"这句提示就成了谎话。全仓只允许这一处降级判定。
    // ⚠️ 读失败**不许**折叠成 0：那等于把"读不到 schema"当成"最老的库"，整条迁移链会被重放，
    // 而每一步的"先问再改"在这种状态下同样不可信（审计 B3-F1 的同族）。
    let current: u32 = user_version(&conn)?;
    if current > DB_VERSION {
        let err = InitError::Downgrade { current };
        eprintln!("[gosslan-db] FATAL: {err}");
        return Err(err);
    }
    // ★ 数表必须发生在 `execute_batch(SCHEMA)` **之前**：SCHEMA 会建出全部 19 张表，
    //   之后再数就区分不了"全新库"与"老库"—— 那正是本仓曾经的样子（`is_fresh` 恒为假，
    //   于是全新库把整条迁移链重放一遍：9 行假的「running v1→v2…」日志、v7 两条
    //   "孤儿清理跳过一条语句"的告警、以及先建 `idx_outbox_msg_id` 再在 v8→v9 删掉它）。
    // ⚠️ 读失败**不许**折成 0（审计 B3-F1 同族第四处，发版前 review 抓到）：折 0 会让
    // `is_fresh` 在"读不到 schema"时成立 ⇒ **跳过整条迁移链**并直接写 `DB_VERSION`
    // （老库的列永久缺失，而版本号宣称已是最新）。读不到就中止，与上面那句 user_version 同口径。
    let pre_table_count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
        [],
        |r| r.get(0),
    )?;
    // 判据：`user_version` 没写过 **且** 一张业务表都没有。只看前者会把
    // "老库（v1/v2 时代根本不存在 user_version）"误判成新库 ⇒ 那条库的形状就永远补不回来。
    let is_fresh = current == 0 && pre_table_count == 0;

    // **迁移前保护**：已有库且需要前进 schema 时，先在**任何写操作之前**做一致性快照。
    // 这里位于 `execute_batch(SCHEMA)` 之前是语义的一部分：备份失败就中止，原库一个字节
    // 都不改；不许带着"备份没成功"继续往下迁移。
    if !is_fresh && current < DB_VERSION {
        backup_before_migration(&conn, path, current, pre_table_count)?;
    }

    // 迁移备份的统一清扫（审计 DB-02）：补齐历史备份的 0600，只保留最近
    // `MAX_MIGRATION_BACKUPS` 份。放在备份之后 = 一次调用同时覆盖"启动时清理历史积压"
    // 与"本轮迁移后清理刚多出来的那份"。
    // **失败不中止启动**：库与备份都还在，删不掉的只是旧副本（磁盘/权限问题），
    // 不该把用户拦在应用外面；但必须带码落日志，否则"备份越堆越多"在日志里看不见。
    match sweep_old_backups(path) {
        Ok(0) => {}
        Ok(n) => startup_notices.push(format!(
            "迁移备份清扫：删除 {n} 份过期备份（保留 {MAX_MIGRATION_BACKUPS} 份）"
        )),
        Err(e) => startup_notices.push(format!(
            "code={} {e} —— 旧迁移备份可能继续堆积，下一次启动会再试",
            e.code()
        )),
    }

    // DB-01：基础 schema 与内容层 schema 必须在**同一个事务**里落地 —— 分开跑时，
    // 第二段失败会留下半套表（既不是 fresh 也不再是旧版本形状），只能人工恢复。
    // 全新库的 `user_version` 也并进这个事务（复审：两笔写之间的崩溃会造出"表齐全但 version=0"）。
    apply_base_schema_atomically(&conn, SCHEMA, is_fresh.then_some(DB_VERSION))?;

    if !is_fresh {
        run_migrations(&conn, current)?;
    }
    // **两条分支都要经过**这里：有形状是 SCHEMA 表达不了的（见 `ensure_post_schema_shape`），
    // 而 fresh 分支不重放迁移 —— 这个函数就是那笔差额，缺了它新安装会少一条热查询索引。
    ensure_post_schema_shape(&conn)?;
    // P2 #23：上一轮迁移里没清干净的孤儿（v7/v10 是尽力而为、失败不拦启动）在这里补跑。
    retry_pending_group_orphan_sweep(&conn, &mut startup_notices);

    // `messages.status` 是**迁移补的列**（v1 形状没有它）⇒ 依赖它的索引绝不能放进 SCHEMA 或
    // `ensure_post_schema_shape`：那一层在老库上跑在迁移**之前**，实测会以
    // 「no such column: status ⇒ 老库打不开」的形态炸掉启动
    // （`index_on_a_migration_added_column_must_not_live_in_schema`）。
    // 迁移跑完之后按列存在性建一次（幂等）。
    // ⚠️ 这里也不许把读失败折成 false（审计 B3-F1 同族）：那会静默少建一条热查询索引，
    // 而这个函数跑在迁移**之后** —— 读不到 schema 就说明库已坏，停在启动前更诚实。
    if column_exists(&conn, "messages", "status")? {
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_messages_sending ON messages(ts) WHERE status = 'sending';",
        )?;
    }
    // 每次启动都把会话时钟同步到「该会话已有最大逻辑序号」
    conn.execute(
        "INSERT INTO conversation_clocks(conv_id, seq)
         SELECT conv_id, MAX(seq) FROM messages GROUP BY conv_id
         ON CONFLICT(conv_id) DO UPDATE SET seq = MAX(conversation_clocks.seq, excluded.seq)",
        [],
    )?;
    // 开启 WAL，提升并发读写
    conn.pragma_update(None, "journal_mode", "WAL").ok();
    // 已有侧车可能带着历史安装的 0644；补收紧一次（新建侧车已继承主库 0600）。
    restrict_to_owner(&sidecar_path(path, "-wal"));
    restrict_to_owner(&sidecar_path(path, "-shm"));
    // NORMAL：牺牲极小崩溃一致性换取更高写入吞吐（500-1000 节点高频落库场景）
    conn.pragma_update(None, "synchronous", "NORMAL").ok();
    conn.pragma_update(None, "foreign_keys", "ON").ok();
    // 审计 P2 #24：`.ok()` 吞掉的哑雷。当前 schema 没有 FK 约束 ⇒ 影响有限，
    // 但"写着 ON 实际没开"会在将来加 FK 的那天变成静默不生效（本仓已有读回校验的先例：
    // 下面是 journal_mode / synchronous）。同样读回实际值，失败进启动通知。
    let fk_on: i64 = conn
        .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
        .unwrap_or(-1);
    if fk_on != 1 {
        startup_notices.push(
            "code=DB_FOREIGN_KEYS_OFF（期望 1）—— 外键约束未生效；当前 schema 未声明外键，暂不影响数据"
                .to_string(),
        );
    }

    // 这两个 PRAGMA 决定"掉电会丢多少"，失败**不能静默**：库放在 SMB/NFS/同步盘、或有
    // 第二个连接时 `journal_mode=WAL` 会失败，而 DELETE 日志 + `synchronous=NORMAL`
    // 是 SQLite 明确警告**可能损坏**的组合（不只是回滚最近事务）。读回实际值：
    // · WAL 没生效 ⇒ 把 synchronous 提到 FULL（宁可慢，也不拿"已提交却损坏"的库去换）；
    // · 两者都不对 ⇒ 至少让 `code=DB_DURABILITY_DEGRADED` 出现在启动日志里。
    let journal: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap_or_default();
    let sync_level: i64 = conn
        .query_row("PRAGMA synchronous", [], |r| r.get(0))
        .unwrap_or(-1);
    if !journal.eq_ignore_ascii_case("wal") {
        // ⚠️ 这一句的**结果也要读回**（§4.0bb 缺口⑤）：原先 `.ok()` + 一句「已把 synchronous
        // 提到 FULL」—— 万一它没设上，那条通知就是**假的**，而掉电损坏风险正好落在这里。
        let _ = conn.pragma_update(None, "synchronous", "FULL");
        let raised: i64 = conn
            .query_row("PRAGMA synchronous", [], |r| r.get(0))
            .unwrap_or(-1);
        if let Some(n) = durability_after_wal_failure(&journal, raised) {
            startup_notices.push(n);
        }
    } else if sync_level != 1 {
        startup_notices.push(format!(
            "code=DB_DURABILITY_DEGRADED synchronous={sync_level}（期望 1=NORMAL）"
        ));
    }
    Ok((conn, startup_notices))
}

/// WAL 没开成时的那一句（纯函数，真值表在 `startup_safety_tests`）。
///
/// `raised` 是**读回**的实际值（0=OFF / 1=NORMAL / 2=FULL / 3=EXTRA）——
/// 只有真的到了 FULL 才允许说「已提到 FULL」，否则必须说「没能提上去、掉电可能损坏」。
fn durability_after_wal_failure(journal: &str, raised: i64) -> Option<String> {
    // ⚠️ 三档而不是两档（发版前 review）：
    //  · 读回失败（-1）**不等于**"没提上去"——读不到就说读不到，别凭空下结论；
    //  · 3 = EXTRA 比 FULL 更耐久，判 `>= 2` 而不是 `== 2`。
    if raised < 0 {
        Some(format!(
            "code=DB_DURABILITY_UNKNOWN journal_mode={journal}（期望 wal）—— 读不回 synchronous：既没开成 WAL、也没法确认是否提到 FULL；掉电风险未知，请把库移回本地盘"
        ))
    } else if raised >= 2 {
        Some(format!(
            "code=DB_DURABILITY_DEGRADED journal_mode={journal}（期望 wal）⇒ 已把 synchronous 提到 {}：写入变慢，但不会出现「已提交却被回滚/损坏」",
            if raised >= 3 { "EXTRA" } else { "FULL" }
        ))
    } else {
        Some(format!(
            "code=DB_DURABILITY_NOT_RAISED journal_mode={journal} synchronous={raised}（期望 2=FULL 或 3=EXTRA）—— 既没开成 WAL、也没能把 synchronous 提上去：掉电可能损坏，请把库移回本地盘"
        ))
    }
}

#[cfg(test)]
mod startup_safety_tests;

#[cfg(test)]
mod message_projection_tests;

include!("db/settings.rs");

include!("db/clocks.rs");

include!("db/group_delete_boundary.rs");

include!("db/friends.rs");

include!("db/groups.rs");

include!("db/group_state_v2.rs");

include!("db/message_lifecycle.rs");

include!("db/messages.rs");

include!("db/message_projection.rs");

include!("db/conversations.rs");

include!("db/conversation_consistency.rs");

include!("db/message_delete.rs");

include!("db/offline_queue.rs");

include!("db/group_offline_queue.rs");

include!("db/file_transfer.rs");
pub(crate) mod share_archive {
    include!("db/share_archive.rs");
}

include!("db/file_offline.rs");

include!("db/group_files.rs");

include!("db/read_receipts.rs");

include!("db/favorites.rs");
include!("db/stickers.rs");

include!("db/recalls.rs");
include!("db/pending_recalls.rs");
// 群历史同步的两半：服务端分页取数 + 新成员侧幂等落库（2026-10-16 需求）
include!("db/group_history.rs");
include!("db/todo_tags.rs");
include!("db/device_auth.rs");
include!("db/bots.rs");

#[cfg(test)]
mod cascade_tests;
#[cfg(test)]
mod migration_tests;
#[cfg(test)]
mod read_receipts_tests;
#[cfg(test)]
mod todo_reads_tests;
