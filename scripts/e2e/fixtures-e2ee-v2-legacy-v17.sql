-- E2EE v2 migration fixture (scenario 25): verbatim `SCHEMA` of src-tauri/src/db.rs at
-- 2ed34cd7^ (DB_VERSION = 17), i.e. the last pre-E2EE-v2 schema. Used to build deterministic
-- old-version DBs; the current release binary must migrate them v17→v20 and preserve old data.
-- Do not "modernize" this file: it is the old shape, intentionally missing v18/v19 columns.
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
    todo_id     TEXT NOT NULL DEFAULT ''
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
    media_size   INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_favorites_msg  ON favorites(msg_id);
CREATE INDEX        IF NOT EXISTS idx_favorites_time ON favorites(favorited_at DESC);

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
