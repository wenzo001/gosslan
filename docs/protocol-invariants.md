# Gosslan Protocol & Reliability Invariants

> Version: 1.0
>
> 本文件定义 Gosslan 网络、消息、ACK、Outbox、Gossip、E2EE、身份和持久化必须长期保持的系统不变量。
>
> 修改协议或网络核心代码时必须阅读。

---

## 1. Message Identity

### INV-P01 — Stable Message ID

可靠消息必须具有稳定的业务 `msg_id`。

同一消息经过：

```text
Direct
Gossip
Relay
Retry
Outbox
Reconnect
```

不得因为传输路径变化而变成不同业务消息。

- 钩子：`db::tests::message_dedup_by_unique_msg_id` `db::tests::direct_and_gossip_same_msg_id_persist_single_row` `db::tests::outbox_identity_is_msg_id_not_payload` `db::tests::concurrent_same_msg_id_has_exactly_one_winner`

### 验证

```text
A → B direct
A → Gossip → B
A → outbox → B
```

最终 B 必须只产生一个业务消息。

---

## 2. Idempotency

### INV-P02 — Duplicate Delivery Is Safe

同一 `msg_id` 重复到达：

```text
DB: 不重复
UI: 不重复
Notification: 不重复
Read state: 不回退
ACK: 可重复发送
```

- 钩子：`db::tests::repeated_delivery_of_same_msg_id_yields_single_side_effect` `db::tests::unread_and_event_fire_only_for_the_winning_insert` `db::tests::group_msg_id_duplicate_counts_unread_and_event_once` `db::tests::late_ack_never_regresses_a_read_message`
- **Gossip 重复副本仍必须补 Ack**：Mesh 与业务两层重复路径都先核对已存行的 `sender_id + conv_id + receiver_id`，
  匹配才补 GroupAck/ChatAck；只查 `msg_id` 可能把另一会话的同名消息误确认。DB 错误、身份不匹配、验签失败、
  非成员或目标不是本机一律零 Ack；重复路径不得再 emit、计未读或改摘要。
- 钩子：`db::tests::receipt_identity_returns_the_full_durable_identity` `network::transport::tests::receipt_identity_requires_the_same_sender_and_conversation` `tests::duplicate_receipts_are_wired_through_the_checked_identity_fast_path` `e2e:group-ackdrop 首 Ack 丢弃后重复副本补 Ack`

### 推荐测试

```text
receive(msg)
receive(msg)
receive(msg)

assert database_count(msg_id) == 1
assert ui_count(msg_id) == 1
```

---

## 3. ACK

### INV-P03 — ACK Means Durable Receive

ACK 只有在接收方完成项目定义的“接收确认”后才能发送。

不能把：

```text
socket write
```

等价为：

```text
message delivered
```

- 钩子：`db::tests::message_and_outbox_are_written_atomically` `db::tests::ack_from_non_recipient_is_rejected` `db::tests::ack_sender_check_uses_group_file_owner` `db::tests::repeated_ack_is_idempotent` `network::transport::tests::direct_open_rejects_corrupt_and_tampered_payloads` `network::transport::tests::plaintext_payload_is_rejected` `db::tests::failed_decrypt_leaves_msg_id_free_for_the_later_good_copy`
- ⚠️ **这些钩子各管一半，别读成"整条已被证明"**：上列后三条证明的是**接收侧前件** —— 密文损坏 / 被篡改 / 明文载荷都必须被 `open_direct_content` 拒收，且拒收后 `msg_id` 仍然空闲（⇒ 没落库）。而"于是也不发 Ack"这后半句今天**只由控制流保证**：`transport.rs` 的 `Message::ChatMessage` 臂里解密失败就是 `else { return; }`，Ack 那句在同一个臂的更后面，中间没有可注入的判定函数。
- ⚠️ **前四条里的三条判的是群文件回执，不是 1:1**（2026-10-31 对账）：`ack_from_non_recipient_is_rejected` / `repeated_ack_is_idempotent` / `ack_sender_check_uses_group_file_owner` 三个用例的效果全落在
  `update_group_file_recipient`（`group_files` 那一族，见用例体里的 fixture）⇒ 它们证明的是「群文件回执不许外人伪造 / 幂等 / 只认群文件所有者」，**不能**拿来当 1:1 `ack_delivered` 的接收方校验证据。
  1:1 这边今天唯一真调 `ack_delivered` 的行为用例是 `db::cascade_tests::a_late_ack_cannot_promote_a_cancelled_message`（迟到回执不许把已取消的改回已读）；**"1:1 的非收件人 / 发送者校验"没有专属行为用例**，只有 `ack_delivered` 的 SQL 条件与
  `message_and_outbox_are_written_atomically` 的落库原子性。读这条 INV 时别把四条钩子摊平读成"发送侧与接收侧都已被行为证明"。
  为什么没有行为用例（写清楚，免得下一个人重复调查）：本仓的 state **接不进测试夹具，而且原因不是"没装 MockRuntime"** —— `state.rs:1062-1063` 的 `AppState { pub app: AppHandle, … }` 里那个**裸 `AppHandle` 是具体 Wry 运行时**：结构体自身声明的是 `AppHandle<R: Runtime>`（`tauri-2.11.5/src/app.rs:386`），默认运行时由它上面那行 `#[default_runtime(crate::Wry, wry)]`（同文件 `:384`）展开成 `AppHandle<Wry>`，**不是** `pub type AppHandle` 那种可直接替换的别名；而 `AppState` 只有 `AppState::init(app: AppHandle)` 这一个构造器（`state.rs:1838`），`Cargo.toml` 里**有** `[dev-dependencies]`（`src-tauri/Cargo.toml:194-196` 的 `tempfile`），但那只解决临时目录，改变不了上面那个类型事实。⇒ **单开 `tauri` 的 `test` feature / 换用 `MockRuntime` 也接不进来**（`AppHandle<MockRuntime>` 与 `AppHandle<Wry>` 是两个不同类型），所以既实例化不了 state，也拿不到 `try_send` 需要的链接；全仓没有任何测试调用过 `handle_message`。要补这条，先补的是"能在测试里造出 AppState 并发出可捕获的出站帧"这件基础设施，不是再加一条断言。

### 发送方

```text
queued
→ sending
→ waiting_ack
→ delivered
```

### 无 ACK

```text
waiting_ack
→ reconnect / retry
```

而不是立即：

```text
failed
```

---

## 4. Outbox

### INV-P04 — Outbox Is Reliability Boundary

发送可靠消息：

```text
BEGIN
  insert message
  insert outbox
COMMIT
```

然后才允许：

```text
network attempt
```

ACK 到达：

```text
delete outbox
```

- 钩子：`db::tests::message_and_outbox_are_written_atomically` `db::tests::outbox_offline_queue_dedup_and_delete` `tests::the_outbox_retry_decision_has_exactly_one_judge_and_one_caller` `tests::outbox_sweeper_emits_only_after_db_write_succeeds`
- **2026-11-27 例外（产品裁决）**：离线对端的 outbox 行**不再按 7 天判死**，一直保留到
  真正 ACK。因此「outbox 必然排空」只对「可达但超时」与「对端重新上线」成立；
  永久离场节点的行会一直留着（`OUTBOX_FLUSH_BATCH` 分批补发，队列上界靠人工清理兜底）。
  钩子：`db::offline_queue_tests::offline_peer_is_held_while_reachable_peer_fails_at_deadline`
  （7 天后仍为 `false`）、`group_outbox_expiry_is_per_row_not_per_message`。

### 绝对禁止

```text
send() == Ok
→ delete outbox
```

---

## 5. Crash Safety

### INV-P05 — Process Crash Must Not Lose Queued Message

以下场景：

```text
write outbox
process crash
restart
```

重启后必须仍能发现：

```text
pending outbox
```

并尝试补发。

- 钩子：`db::tests::pending_read_survives_restart` `content::store::tests::failure_persists_resumable_or_terminal` `e2e:L-B 故障注入：两端重启后仍正确`

---

## 6. Retry

### INV-P06 — Retry Must Be Idempotent

重试不得生成新的业务消息 ID。

```text
retry(msg_id)
```

不是：

```text
create_new_message()
```

- 钩子：`db::tests::duplicate_transfer_id_offer_is_idempotent` `content::policy::tests::resume_only_from_chunk_boundaries` `network::file::tests::unknown_attempt_count_is_not_a_death_sentence` `network::file::tests::a_full_length_part_without_rename_is_not_progress` `e2e:故障注入判据③` `e2e:故障注入判据⑧`

### 界面上的「重发」回归同 id 重投（2026-10-25）

2026-09-25 曾把 `resend_message` 删掉、界面重发改走 `chat.send`（新 `msg_id`）；那条记录当时如实
写下了"INV-P06 在 UI 路径上不成立"。2026-10-25 起**已改回同 id 重投**，因为它正是本轮需求
「重试必须复用稳定消息身份」的全部意义：半开链路上 Ack 丢失时，新 `msg_id` 会让对端多收一条。

今天的两条入口（都不生成新业务消息 id）：

- 1:1：`resend_message` 只接受 `failed` / `cancelled`，**复用原 `msg_id` / `ts` / `seq`**；
  接收端按 `msg_id` 去重，重复到达只会再回一次 Ack。入队与置 `sending` 在
  `db::requeue_message_for_resend` 的**一个事务**里（`INSERT OR IGNORE` + 条件 UPDATE）。
- 群：`resend_group_delivery` 只把台账里的 `cancelled` 行重置为 pending（`msg_id` 不变），
  已 delivered/failed 的成员不动；`no_ledger`（升级前发出的历史消息）才退回整条重发。

界面上那一下**先过二次确认**（2026-10-26，负责人："点了之后要有二次确认，确认后要在后台任务里看到这条重新发送"）：
确认之后才 `markResending(msg_id)` 并让任务中心那一行说"重发中"，点「取消」则一条命令都不发；
`sending` 那一格的回执上另有一颗取消键，走的是右键/长按菜单里那个**同一个** `doCancelSend`。
这一格不改上面任何一条规则（还是同 id 重投），只是把"点了没反应"的观感换成"确认了才动手、动手了看得见"。
判据：`src/utils/retrySend.test.ts` 两条（按 `<MessageReceipt …/>` 元素切块，不是整文件 includes）+
CDP `--only=resend`、`--only=delivery` 的真渲染读数。

两条用真事故换来的规则仍然必须连实现一起保留：

1. **先密封再入队**：`messages` 存的是**明文**，直接把库内 content 上线就没有 `enc1:` 前缀 ⇒
   接收端 `open_direct_content` 拒收（不落库、不 Ack）⇒ 重发静默变 no-op，
   稍后又被清扫器判 failed（用户看到「点重发没反应」）。`ts`/`seq` 同理必须沿用原记录：
   `seq: 0` 会让接收端把重发消息排到会话最前（排序按 seq，INV-P09），两端顺序分裂。
   —— 两侧都能「正常加密」，普通单测测不出来。
2. **所有可失败步骤通过之后才置 `sending`**：旧顺序先 `set_message_status("sending")`
   再判群聊 / 取公钥 / 密钥交换 / 加密，失败路径不回滚 ⇒ 状态永久卡 `sending`，
   而重发入口的守卫又把它挡死 ⇒ 这条消息**永远发不出去**，outbox 也从未写入。
   现在的顺序是：校验原记录与状态 → 取钥 → 重密封并重签 → 一个事务入队+置 sending。

- 钩子：`db::resend_requeue_tests::failed_and_cancelled_come_back_to_sending_with_a_queue_row`
  `db::resend_requeue_tests::terminal_and_in_flight_states_are_refused_without_writing`
  `db::resend_requeue_tests::an_existing_queue_row_is_reused_not_duplicated`
  `db::resend_requeue_tests::an_unknown_message_writes_nothing`

---

## 7. Gossip

### INV-P07 — Gossip Must Converge

Gossip 消息允许多路径到达。

必须：

```text
TTL bounded
dedupe bounded
fanout bounded
```

禁止无限传播。

- 钩子：`mesh::router::tests::zero_ttl_is_dropped` `mesh::router::tests::broadcast_with_ttl_one_delivers_without_forwarding` `gossip_engine::tests::bloom_and_lru_dedup` `network::transport::tests::business_duplicate_still_enters_the_propagation_layer`

---

## 8. Gossip + Direct

### INV-P08 — Direct and Gossip Are Same Logical Message

如果：

```text
Direct(ChatMessage)
```

和：

```text
Gossip(ChatMessage)
```

同时到达：

```text
one DB row
one UI message
one logical delivery
```

- 钩子：`db::tests::direct_and_gossip_same_msg_id_persist_single_row` `network::transport::tests::gossip_propagation_layer_stays_independent_of_local_persistence`

---

## 9. Ordering

### INV-P09 — Transport Ordering Is Not Application Ordering

不能假设：

```text
TCP order == global message order
```

因为 Gosslan 同时存在：

```text
Direct
Gossip
Outbox
Relay
```

最终排序必须使用项目定义的消息时间/序列/稳定排序策略。

不得用“最后收到的”作为业务真相。

- 钩子：`db::tests::conversation_clock_is_monotonic` `db::tests::latest_page_breaks_seq_ties_by_id_exactly_like_the_ascending_query` `db::tests::late_ack_never_regresses_a_read_message`

---

## 10. E2EE

### INV-P10 — Ciphertext Must Not Become Plaintext Silently

如果：

```text
ciphertext
+
missing key
```

必须：

```text
observable failure
```

不得：

```text
decrypt failed
→ show plaintext
```

也不得：

```text
decrypt failed
→ silently drop
```

- 钩子：`network::transport::tests::plaintext_payload_is_rejected` `network::file::tests::tampered_chunk_fails_to_decrypt` `db::tests::own_sent_row_keeps_plaintext_selectable_by_sender`

---

## 11. Key Changes

### INV-P11 — Public Key Change Is Security-Relevant

如果发现：

```text
device_id 相同
public_key 不同
```

不能静默覆盖后继续发送。

必须明确决定：

```text
accept
reject
re-key
warn
```

当前实现若尚未具备完整 key rotation，应记录为已知限制，而不是让 AI 自行决定。

- 钩子：`tests::friend_identity_anchor_has_one_binding_rule` `db::tests::update_friend_pubkeys_never_overwrites_a_bound_key` `guards:身份锚点的打标点必须留在 handle_message 的 Hello 分支` `guards:打标必须排在` `network::transport::tests::gossip_anchor_ignores_unverified_announced_keys` `network::transport::tests::friend_accept_only_lands_when_we_asked_or_already_friends` `tests::network_friend_accept_must_prove_we_asked_first` `network::transport::tests::complete_identity_bundle_never_mixes_friend_and_peer_keys` `network::transport::tests::effective_x25519_prefers_the_friend_anchor` `tests::identity_consumers_share_the_anchored_resolver`

### 现在的决定（2026-09-13 实装，用户真机反馈后）

| 绑定来源 | 公钥不一致时 | 理由 |
|---|---|---|
| **好友表**（`friends.ed25519_pubkey`，用户显式建立的关系） | **硬拒** Hello + 在聊天里插一条系统提示 | 这是唯一一条"用户亲自建立过"的信任；静默换钥等于把中间人攻击变成默认行为 |
| **内存 `peers` 表**（广播里学来的公钥，**未经验签**） | **同样硬拒**，但删好友 / 收到 `FriendRemove` 时会**解除绑定**（`forget_peer_identity`） | 广播公钥本来就没有任何可信度，它不该变成"永久枷锁" |

**用户可行动路径**（提示里必须写出来，否则等于把用户扔在原地）：
`删掉该好友 → 重新添加`（聊天记录保留、**不需要重启**）。

### 读侧同一把尺子 + 网络路径的「同意」必须先有我们的申请（2026-10-29 全仓审计）

上面那条管"绑下去那一刻可不可信"，但**读**锚点时还有两个洞，2026-10-29 审计逐条实读过：

1. **Gossip 锚点不过滤 `keys_verified`**（SEC-03）：Hello 那条早就在过滤
   （`bound_ed25519_from_peer`），而 `gossip.rs` 的 `peer_anchor` 直接读 `peers` 的两把钥匙。
   同一条身份、两条路径、两套标准 ⇒ 一份**未签名**的 UDP announce 就能把攻击者的公钥
   塞进 `peers`，随后用自己私钥签一条 `sender_id = 某好友` 的信封，锚点比对即通过：
   聊天库里出现"好友发的"伪造消息，且真实好友的 Hello 之后会被判「密钥不符」而再也连不上。
   现在两条路径共用 `verified_peer_anchor`：未验签条目等同**不认识**，回落到 `friends`
   表那份持久锚点 ⇒ 只靠中继、从未直连的好友照旧能收消息。
3. **同一用途的身份束不能跨表拼装**（2026-11-27 F-02）：已绑定好友的 X25519 锚点优先于 peers 缓存；
   安全码必须同时使用 friends 的 X25519 + Ed25519，缺一把就返回“算不出”，不能拼 `friends.X + peers.Ed`。
   群密钥发送、待发补发、收端解封与文件链统一走 `resolve_effective_x25519`；DB 读错不得回落缓存。
   冲突仍保留好友锚点并走既有密钥变化提示，确认前绝不覆盖。
4. **网络路径的 `FriendAccept` 只校验"from 是链路对端、to 是本机"**（SEC-01）：`to` 的值
   在 Hello 里就回给了对端 ⇒ 任何能连上来的节点发一条 `{type:friend_accept, from, to}`
   就能把自己写进 `friends` 表，等价于**对端自助获得本机信任**（文件接收、共享目录、
   内容寻址、中继电路都以 `friends` 为输入）。用户点"同意"那条命令路径本来就查了 pending，
   漏的是网络这条 —— 两条路径共用一个落库入口，其中一个不查。
   现在 `apply_friend_accept` 先问 `friend_accept_is_expected(was_friend, has_pending_out)`：
   **已是好友**（重复投递/幂等重放）或**我方发出过申请、正等回执**（`pending_out_requests`）
   才落库；否则只留 `code=FRIEND_ACCEPT_UNSOLICITED` 痕迹。
   ⚠️ 方向别搞反：`pending_requests` 是**入站**（别人求我）那张表，拿它判这条会把合法同意全拒掉。
   ⚠️ 已知边界：`pending_out_requests` 是**内存态**，进程重启后空的 ⇒ 重启后才到达的"首次同意"
   会被拒。自愈路径是对方会重发申请、用户重按同意（走命令路径），不会永久卡死。

### 反过来的一面：这把锚点**是被谁写进去的**（2026-09-22 实装）

上表管"绑好之后不一致怎么办"，这条管"绑下去的那一刻可不可信"。`update_friend_pubkeys`
只填空、首写者永久胜出 ⇒ **写入侧的信任等级决定锚点本身**，而这此前是不对称的：
`upsert_peer` 要求 `peers.keys_verified`（只有验签通过的 Hello 能打上），而三条"成为好友"
的路径（直连 `FriendAccept` / 跨跳 Gossip `FriendAccept` / 本机点同意）读**同一张 `peers` 表**
却不过这道闸 ⇒ 一次伪造的 UDP announce 抢先把 `friends.ed25519_pubkey` 填上，就是永久的。

- 现在的规则（判据只有一份：`FriendKeySnapshot::capture` + `acceptable_friend_keys`；前者在 2026-10-21 P0-01 之前的旧名是 `peer_keys_trusted`，早改名了）：
  **`x25519`（加密钥匙）照旧早绑** —— 晚了就是"首次加密发送失败"，而 Gossip 那处补齐以
  "这一封能解密"为持有证明；**`ed25519`（身份锚点）只认被证明过的来源**。
- 为什么要收紧写入侧：锚点此后有三个消费者 —— Hello 验签（INV-P21）、安全码、
  **公网中继的准入判据**（`list_bound_friend_identities` 只看它非空，ADR-0020 称那把钥匙
  为"整个设计的支点"）。绑错的后果从"消息被加密给攻击者"扩到"我们主动跨公网给对方建电路"。
- 留 NULL 不是死路，但**自愈的机制只有一处**：验签通过的 Hello 最终都会落进
  `handle_message` 的 Hello 分支，那里在 `upsert_peer` **之后**调 `mark_peer_keys_verified`
  （TCP 入站 / 出站拨号 / BLE 三条 transport 共用这一个写入点）。
  ⚠️ 别把这句话理解成"`upsert_peer` 会自己打标"——它不会，它新建条目时**恒标
  `keys_verified: false`**（`announce` 与 Hello 共用同一个函数，必须保守）；握手处那三次打标
  也只覆盖"`peers` 条目已经由 announce 建好"的情形，条目还不存在时那次调用是空操作。
  2026-09-22 补上 Hello 分支这一处之前，出站拨号与蓝牙**第一次**连上的好友整个会话都绑不上
  锚点（安全码算不出、中继永不准入，且没有任何报错）—— 收紧来源必须同时把打标点补齐，
  否则就是把安全改动做成可用性回退。次序也是判据的一部分：打标在 `upsert_peer` 之前 = 空操作。
- 守卫：`friend_identity_anchor_has_one_binding_rule`（三处 accept 都走同一 helper、
  `upsert_peer` 那道闸不许拆、Gossip 那处只准绑 x25519、**打标点的数量与"在 `upsert_peer`
  之后"这条次序**）+
  `accept_binds_encryption_key_but_defers_unverified_anchor`（两列的差别与 NULL 自愈）。
  两条非空转用例登记在 `scripts/verify-guards.py`：删掉打标点、以及把打标挪到 `upsert_peer`
  之前（换序不改计数，只有次序断言会响）。

### 为什么原来"必须重启"（真机 2026-09-13，已修）

对方重装应用 → 换了密钥 → 用户按提示删好友 → `friends` 表那一行确实没了，
但 `verify_hello` 的绑定还有**第二条腿**（内存 `peers` 表里那条广播学来的旧公钥），
于是 Hello 继续被硬拒 ⇒ 消息与好友请求都进不来；**只有重启**（内存清空）才回落到 TOFU。
修法：**解除关系就解除身份绑定**（`network::transport::forget_peer_identity`，
在 `remove_friend` 与 `FriendRemove` 两条路径上都调；只清身份，不动链路）。

### 待办（现状与剩余，2026-11-01 复核订正）

> 原文这一节的标题是「尚未实装」，已过期：下列两条现在都已有实现，缺的只是各自描写的最后一段。

1. **非好友的绑定冲突留痕** —— **部分实装**：Hello 验签通过后统一走
   `network::transport::peer_registry::record_key_rotation_candidate`（`handshake.rs:94`）登记候选，
   好友侧由横幅 + 确认弹窗处理（`friend.keyRotated.banner/syncTitle/syncBody/syncItem1/syncItem2`）。
   **仍未做**：非好友的「按验签结果自动替换」——今天仍按原规则硬拒，只是留下候选记录。
2. **重新配对入口** —— **以横幅+确认弹窗形式落地**（`ChatWindow.vue:1731` 起，动作「同步新密钥 / 删除好友」）；
   **仍未做**：把**旧/新指纹并排**给用户看（`3F2A… → 91C4…`）——现有文案只给名字与两条判断理由，
   不含指纹，所以"现场核对"仍需用户自己另外找地方比对。

---

## 12. Identity

### INV-P12 — Device Identity Persistence

重启不能随机产生新身份。

身份数据：

```text
device_id
identity private key
identity public key
```

必须保持一致，除非用户显式重置身份。

- 钩子：`state::tests::device_id_is_persisted_once_and_never_rederived_on_restart` `db::migration_tests::migration_preserves_identity_data` `mesh::manager::tests::forget_identity_clears_keys_but_keeps_the_connection` `db::tests::friend_add_and_pubkey_persistence`
- ⚠️ **分工写清楚**（2026-10-31 补）：后三条分别证明「库迁移不换身份」「忘记对端身份不动本机连接」「好友公钥持久化」——
  它们都**不是**本机 `device_id` 在重启后不变的直接证据；那一条由第一条（TST-08，5.15.55）证：同一份库第二次启动拿到同一个 id，
  且改库里的值会原样读回（区分「读库」与「重算」）。

---

## 13. Protocol Version

### INV-P13 — Protocol Evolution Must Be Explicit

协议发生不兼容变化时必须：

```text
version bump
+
compatibility decision
+
ADR
```

禁止：

```text
旧客户端收到新消息
→ panic
→ crash
→ silently corrupt state
```

未知扩展应在协议允许的情况下安全忽略。

- 钩子：`tests::unknown_wire_frame_is_tolerated_after_auth` `discovery::routed::tests::device_id_is_optional_and_backward_compatible` `db::migration_tests::migration_fresh_db_gets_latest_version`
- 当前实例（2026-10-24，PERF-02）：`ShareTreeResponse` 增加 `truncated: bool` 并标
  `#[serde(default)]` ⇒ 旧端缺字段按 `false` 解（判据
  `share_tree_response_without_truncated_is_legacy_false`）。同一轮把命令返回形状从裸数组改成
  `{ entries, truncated }`，那是**命令契约**而非线上协议：前端 `parseIpcValue(shareTreeSchema, …)`
  对旧形状直接报错，不允许静默读到 `undefined`。

---

## 14. Persistence

### INV-P14 — DB Is Not Cache

消息、好友、身份、outbox 等持久化数据不能只存在：

```text
Pinia
memory
peer map
```

如果数据定义为 durable：

```text
SQLite must be source of truth
```

- 钩子：`db::tests::pending_read_survives_restart` `db::tests::gfile_transfer_record_persists_local_path` `content::store::tests::failure_persists_resumable_or_terminal`

---

## 15. Event / UI

### INV-P15 — Event Is Notification, Not Durable Storage

Tauri event：

```text
Rust → Vue
```

是通知机制，不是数据库。

如果事件丢失：

```text
UI should be able to rehydrate from DB / command
```

不能因为一次 event 丢失而导致永久状态丢失。

- 钩子：`guards:常驻窗口（设置窗口重新显示必须刷新环境数据）` `src/api/events.test.ts#每个 Rust 事件都必须有前端消费者` `db::tests::pending_read_survives_restart`

---

## 16. Error Handling

### INV-P16 — Errors Must Have Semantics

错误至少区分：

```text
recoverable
retryable
permanent
user_action_required
security_related
```

禁止统一：

```text
Err → failed
```

- **今天真正被守的那半句（2026-10-29 把口径写实）**：上面五档**不是**按字面在 163 条命令上铺开的类型，
  而是两件各有其家的事 ——
  ① **内部收尾判断**本来就是结构化的：`file::send_retry_verdict` 吃的是 `SendFileError{retryable, cancelled}`
     两个布尔（不是字符串），台账落库走 `content::model::FailReason` 九档；
  ② **界面按语义分支的那几处**必须按**码**分支，不许按中文文案分支：码住在 `src-tauri/src/error_codes.rs`
     （唯一的写法是 `error_codes::coded(...)`，形状 `code=<大写蛇形> 给人看的那句话`），
     前端 `src/utils/errors.ts::CODE_RULES` 读它并**先于**正则匹配；码对界面不露出（会被摘掉）。
     今天在册的码：`E2EE_PUBKEY_MISSING`、`PORT_IN_USE`。
     为什么不铺开：OS / 第三方库的串我们不产码，那一族**只能**按签名认（`RULES` 与 `TECHNICAL` 是兜底，
     不是分类器）；把 356 个 `return Err(` 逐点判成五档，会造出一份"为了凑档位而写的第二份自由文本"。
 ③ **落库那一侧：状态不拆档，原因必须有码**（2026-10-29 负责人选定，同日落地 DB v14→v15）。
     「禁止 `Err → failed`」不当字面执行 —— 不新建 `failed_pubkey` / `failed_timeout` 这种状态档，
     因为 `messages.status` 那套终态门（硬终态不可逆 + 软终态不被迟到写撤销 + 清扫器的谓词 +
     前端 `furthestStatus` / `promoteOnPeerRead` 那六七个比较）是一个**档位集合**，加一档要改的
     地方比加一列多得多，且每加一档都是把这些守卫重走一遍的风险。
     做法是给同一行加一列 `fail_code TEXT`（可空）：**`status` 说结局，`fail_code` 说原因**。
     - 词表只有一个家：`error_codes::MESSAGE_FAIL_CODES`。**档位清单不在这里抄**（抄一份就必然腐烂：
       这条从前写"当前四格"，而 5.15.31/32/35 三批已经把它加到 16 格，中间没人看得见它说假话）。
       要看现在的档位就现读：`grep -n "MESSAGE_FAIL_CODES" -A 20 src-tauri/src/error_codes.rs`。
       文案在 `src/utils/fileFailReason.ts`，两侧**双向**对账（`node --test src/utils/fileFailReason.test.ts`）。
     - 写只有两扇门：带原因的失败走 `db::set_message_failed(msg_id, code)`（`status` 与 `fail_code`
       同一次写落地）；通用的 `set_message_status` 推进任何状态时**把码归零** —— 守卫只有一份，
       否则一条重发后又失败的气泡会被界面念出**上一次**的原因。
     - `NULL` 是一个要说出口的状态：v15 之前的老行、以及原因**还没被配成码**的那一些，都读回 `NULL`
       ⇒ 界面回落通用文案。文件传输那一族的码自 5.15.31（1:1 的过期/放弃）、5.15.32（群文件的六种）、
       5.15.35（接收收尾的四种）起也进这一列；其余**只活在 `file-failed` 事件里**的码家在
       `logging.rs::FAIL_CODE_*`（1:1 接收七格 / 中继收发两族）—— 它们的形状是"当场说得出、重启就忘"，
       原因是 `file-<tid>` 气泡行**落盘成功之后**才插，收失败的单没有行可写。
       **不回填**：猜出来的码会被当成事实念给用户，比"说不清"更坏。
     - 只在 `status = 'failed'` 时读：迟到的 Ack 能把一条判过失败的消息推进成 `delivered`
       （`ack_delivered` 的谓词不排 `failed`），那一行上留着的旧码届时不许上屏。
- 钩子：`src/utils/errors.test.ts` `guards:用户取消不得记成失败`
  （同册另有三条与本条相关：「码优先：后端换了那句人话的说法，档位不许跟着换（带反向对照）」、
  「码只给我们看：任何一档都不许把 `code=…` 带上屏」、
  「跨语言契约：错误码两侧同源」—— 后者双向对账，前端读了后端不产出的码 ⇒ 红，
  后端定了码却没人用 ⇒ 也红，并带"一个不存在的码必须数到 0 次引用"的阳性对照）
  落库那一侧的钩子：`db::fail_code_tests` 五条（两扇门的分工、迟到写改不动已判失败的行、
  清扫器自带原因、**四个读取口都带上这一列**、码的形状是契约）+
  `migration_tests::v14_to_v15_adds_nullable_fail_code_without_backfilling` +
  `src/utils/fileFailReason.test.ts` 若干条（条数以该文件现读为准；至少含：后端数组↔前端表双向对账、
  无码时的通用回落、以及"tooltip 真的读了 `fail_code`"那条源码锚点带正控）

---

## 17. File Transfer

### INV-P17 — File Chunks Must Be Verifiable

文件分片必须能够：

```text
identify
order
dedupe
validate
reassemble
```

不能仅依赖：

```text
arrival order
```

**续推论（2026-09-22 跨网真机：160MB 永远停在 0%）**：`order` 这条对**续传**同样成立，而且
它有两个方向，只做一半必然出错 ——

1. **接收端是"我有什么"的唯一权威，每一次 `FileOffer` 都必须把真实位置答出去。**
   发送端的重试一律从 `from_bytes = 0` 起步（`flush_pending_files` 走的是不带位置的
   `send_file_from_path`），它只能靠 `FileReject.received` 知道该从哪儿续。
   判据只许一份：`file::decide_offer`（`has_active` 时用内存 `received`，否则用 `.part` 长度）。
   历史上这里是两套规矩 —— 没有活跃接收器才比对前缀、有活跃接收器一律裸 `Accept` ⇒
   接收端把已收前缀当"迟到的重复片"静默丢掉，发送端**每一轮都重传一遍已收部分**，
   慢链路上永不收敛，而且全程不报错。
2. **段号必须与发送端的"按段从 `seq = 0` 重编"对齐，但只在续传段归零。**
   归零少了 ⇒ 新数据被判重复片丢掉（差一截、不报错）；归零无条件做 ⇒ 上一轮 attempt
   还在排空的分片（队列 1024 槽 ≈ 262MB，丢 future 不排空队列）会被判成「跳号」
   ⇒ `Err(文件分片顺序错误)` ⇒ 整单死。两个方向都有单测钉住（`decide_offer` 三条用例 +
   `verify-guards.py` 两条变异用例）。
3. **但"我有什么"这个数有上限：`.part` 长度 ≥ size 不算进度**（2026-09-26 A-12）。
   `FileReject.received ≥ size` 在发送端读作「对方已完整收下」⇒ 记 `done` 并**删掉队列行**，
   此后**再也没人重试**。一个帧同时承载"完成"与"进度"两种话时，"字节齐但没有成品"
   （上一次收尾 `rename` 失败：目录只读 / 磁盘满 / 进程被杀在半步）就会被当成交付完成 ——
   这与"接收端真实进度"和"rename 才算完成"两条同时冲突，取舍是：**台账 `done` 是唯一能点亮
   「已收完」的事实**，≥ size 的磁盘前缀一律按 0 处理 ⇒ 重新整份收，走真实的哈希校验与真实的 rename。
   **不补做那次 rename**：没成品的 `.part` 内容未经校验（脏前缀注入证明过它可以是随机字节）。

- 钩子：`network::file::tests::receiver_hash_mismatch_fails` `file_relay::tests::chunks_stream_to_disk_and_completion_hands_back_a_path` `guards:中继收文件的哈希必须对组装后的明文算`

---

## 18. Security Boundary

### INV-P18 — Private Key Never Crosses UI Boundary

禁止：

```text
Rust private key
→ Tauri invoke result
→ JS
```

前端只能获得完成 UI 所需的公开信息或状态。

- 钩子：`scripts/check-key-boundary.mjs` `guards:私钥边界：给 Identity 补一行 derive`
  —— 判据 A 钉住"任何可序列化类型都不许带密钥字段"（命令返回值与 emit 载荷都要求 `Serialize`，
  所以一条判据同时盖住两个出口）；判据 B 钉住"命令不许把密钥放在交出值的位置"，并要求
  `generate_handler!` 里每条命令都能被扫到；
  **判据 C（2026-10-29 补，B-1a 的 X25519 那一半已落地）**钉住"落点边界"：`Identity.x25519_secret`
  字段是**私有的**，只许在 `crypto.rs` 内部被读；两个 base64 导出器只许被持久化那一家（`state.rs`）调用；
  ECDH 的唯一出口是 `Identity::dh()`（它逐字转发 `shared_secret`，线格式零差异）。
  这条把"两步搬运"里 X25519 那一半从"文本判据抓不住"变成"**编译不过**"。
  **Ed25519 那一半（5.15.45 已落地）**：`ed25519_signing` 也是**私有字段**了；对外只剩
  `Identity::signer()` 交出的 `crypto::IdentitySigner` —— 拿到它只能 `sign(..)` 与读公钥，
  拿不到私钥本身。中继拨号跨 `spawn` 传的由 owned `SigningKey` 换成了它（线格式零差异：
  签名算法、被签字节、公钥来源都没动）。判据 C 同步扩到这一半（字段只许在 `crypto.rs` 内被读、
  且不许再被写回 `pub`），外部变异（把字段改回 `pub`）当场点名红。
  ⇒ 至此 INV-P18 两半（X25519 ECDH / Ed25519 签名）都从"靠人记得"变成"编译不过 + 有判据"。


---

## 19. Logical Ordering

### INV-P19 — Per-Conversation Logical Sequence

同一会话内的消息排序使用本地维护的逻辑序号 `seq`，不使用墙上时钟，也不猜测对端时钟。

- 发送：`seq = local_clock + 1`，并持久化 `conversation_clocks`。
- 接收：`seq = max(1, received_seq)`，并推进本地时钟。
- 排序：`seq ASC, id ASC`。
- 群聊清空边界：记录清空时的 `seq`，`seq <= boundary` 的旧消息不再回灌。

禁止：

```text
sender_wall_clock 直接决定消息顺序
receiver 纠正/猜测 sender 时钟
```

- 钩子：`db::tests::conversation_clock_is_monotonic` `db::tests::clear_boundary_blocks_old_group_messages` `db::tests::latest_page_breaks_seq_ties_by_id_exactly_like_the_ascending_query` `network::file::tests::group_receive_rejects_gap_but_ignores_duplicate_seq` `network::file::tests::group_chunk_seq_rule_has_exactly_one_home`

---

## 20. Transport Priority

### INV-P20 — Chat Must Not Be Starved By Bulk Transfers

每条 TCP 连接同时维护：

```text
priority 通道：聊天 / Gossip / Ack / 回执 / 好友群控制 / 心跳 / Hello / 文件握手
bulk 通道：FileChunk / GroupFileChunk / RelayChunk / FileDone / GroupFileDone
```

文件终止帧必须和分片同属 bulk 通道，保证 `Offer → Chunk... → Done` 的协议顺序不被破坏。

禁止：

```text
大文件分片占满唯一队列，导致聊天消息长时间排队
```

- 钩子：`network::dispatch::tests::stress_mixed_priorities_no_starvation` `network::dispatch::tests::file_chunk_is_low_priority` `network::dispatch::tests::ack_is_high_priority` `network::dispatch::tests::ble_yield_fragments_allows_preemption`

---

## 21. Handshake Identity

### INV-P21 — Peer Identity Authenticated Before Link

TCP 链路建立**之前**，必须先用密码学手段确认对端确实是 `peer_id` 本人。

`Hello` 必须携带：

```text
nonce  : 每次握手新生成的随机串（防重放）
sig    : Ed25519 签名，覆盖 device_id | tcp_port | nonce | x25519_pubkey | ed25519_pubkey
```

接收方校验规则：

```text
friends / peers 中已绑定该 device_id 的 Ed25519 公钥？
    ├── 是 → 自报公钥必须等于绑定公钥，且 sig 必须用该公钥验证通过
    └── 否 → TOFU：sig 必须用 Hello 自报的 ed25519_pubkey 验证通过
校验失败 → 直接丢弃连接，且不得把 peer_id 写入 links / priority_links
```

原因：`handle_message` 中大量**明文控制消息**（`GroupMemberRemoved` / `GroupRename` /
`FriendRemove` / `FriendAccept` / `ReadReceipt` / `Heartbeat` / `UserInfo`）只做
`from == peer_id` 绑定校验。若 `peer_id` 可冒充，这些消息即可被伪造 —— 例如冒用群主
`device_id` 发送 `GroupMemberRemoved` 可让受害者本地删除整个群。

禁止：

```text
未经验签就把 Hello 自报的 device_id 当作链路身份
为「兼容旧版本」保留无签名的 Hello 分支
```

- 钩子：`network::transport::tests::hello_auth_accepts_bound_identity` `network::transport::tests::hello_auth_rejects_attacker_declaring_own_key` `network::transport::tests::hello_auth_rejects_forged_sig_with_victim_pubkey` `network::transport::tests::hello_auth_rejects_missing_signature_and_tampering` `network::transport::tests::announced_attacker_key_cannot_bind_and_impersonate` `network::transport::relay_wiring_tests::negotiation_fails_closed_when_identity_does_not_match`

---

## 22. Invariant Exceptions

### INV-P22 — Exceptions Must Be Registered

上面 21 节的不变量默认是**无条件**的。若某条代码路径**必须**偏离它，必须**同时**做两件事：

```text
① 在代码处留标记：  // INV-EXCEPTION: INV-PXX — <为什么必须破例>
② 在本节登记：      不变量 id + 理由 + 引入出处
```

两件事缺一不可，由 `scripts/check-invariant-exceptions.mjs` **双向**校验：
代码标了而本节没登记 ⇒ FAIL；本节登记了而代码没标 ⇒ FAIL。

- 钩子：`scripts/check-invariant-exceptions.mjs` `guards:自聊消息必须留在本地`

### 为什么必须有这一节（2026-09-16）

「和自己聊天」（提交 `7c03341`）是一处正当的例外：收发双方都是本机，所以它不进 outbox、
不广播、不做 E2EE。**这些决定都是对的，理由也写得很清楚** —— 落在三个地方：

| 落点 | 性质 |
|---|---|
| `src-tauri/src/commands.rs` 里 `insert_self_message` 的文档注释 | 局部注释 |
| `scripts/verify-guards.py` 的「自聊消息必须留在本地」用例 | 护栏 |
| `src/utils/selfChat.ts` 的文件头 | 局部注释 |

而 AI 的必读清单（`AI_PROJECT_HANDOFF.md`）只指向**本文件**与 `AI_RULES.md` ——
**这两份都没提这个例外**。于是产生一条非常具体的误修路径：

```text
AI 读到 INV-P04「发送可靠消息 → insert message + insert outbox」
        ↓
看到 insert_self_message 只调了 insert_message、没有 outbox
        ↓
按文档判定这是 bug，并按文档「修」它
        ↓
自聊消息进入 outbox ⇒ 永远等不到对端 Ack ⇒ flush_outbox 每次心跳都重发
        ↓
「outbox 必然排空」被真的破掉 —— 而这次回归是「照文档修」造成的
```

**结论：局部注释不能替代规范文档。** 同一条知识，写在实现旁边对读实现的人有用、
对读不变量的人没用；而 AI 读的是不变量。

同理，**例外不是"不变量可以随便破"的借口**：每条例外都必须能回答「为什么没有别的做法」。
本节只登记**确实偏离了**的不变量 —— 例如自聊不广播、不做 E2EE 就**不是**例外，
因为 INV-P07 只要求 TTL/去重/扇出有界、INV-P10 只管"解密失败不得静默退明文"，
两者都没被违反，硬登记进来反而是把例外机制用坏。

<!-- BEGIN EXCEPTION REGISTRY -->

| 不变量 | 例外 | 理由 | 引入 |
|---|---|---|---|
| INV-P03 | 自聊不经过 `queued → sending → waiting_ack → delivered`，落库即终态 `read` | 本机既是发送方也是接收方，不存在"在途"阶段，没有可等待的 ACK | `7c03341`（2026-09-16） |
| INV-P36 | `commands/logs.rs` 的群任务窗标题读用宽松 `get_group`（含锁忙分支） | 标题是**装饰性**字段：读不到就留空，绝不能为它牺牲一次用户动作（开窗本身不依赖群名）。判据 `cosmetic_title_read_cannot_abort_the_window` 钉住"不许因为读不到而失败" ⇒ 这里要的是"照开"，不是"报错"。 | 5.16.32 |
| INV-P36 | `commands/relay.rs::load_relay_runtime` 把 server/token 读失败折成"不启用" | 该函数跑在**拨号循环**里，没有界面能承接错误；口径是 fail-closed（脏数据 ⇒ 不建链路而不是带病建）。理由原样写在函数注释里，并被折叠判据登记为豁免。 | 5.16.32 |
| INV-P36 | `commands/channel.rs` 的运行态快照把端点列表读失败折成 0 | 这一格是同步、非 `Result` 的**只读诊断**计数（设置页/加好友页那个"还开着几条跨网通道"）；折成 0 不改任何行为，且已带 `code=ROUTED_ENDPOINTS_READ_FAILED` 留痕 ⇒ 事后查得到。 | 5.16.32 |
| INV-P36 | `commands/group_announcements.rs` 群名读失败折成空串后写会话行 | 下游 `db/conversations.rs` 对 `kind=='group'` 先从 `groups` 表查真名、UPDATE 分支再走 `name = CASE WHEN conversations.kind='group' THEN conversations.name ELSE excluded.name END` ⇒ 这一次折叠**写不坏**会话名（逐行复读确认）。 | 5.16.32 |
| INV-P36 | `commands/mobile_picker.rs::get_pending_requests` 好友表读失败折成空 ⇒ 不删任何申请 | 折叠方向是**多留不误删**：读不到好友只会让"该消失的申请还留着"，与"该删的被删了"相比是安全侧。 | 5.16.32 |
| INV-P04 | `insert_self_message` 走 `db::insert_message`，**不**写 outbox | outbox 的唯一出队条件是收到对端 Ack。自聊没有收件人、永远等不到 Ack ⇒ 那一行永远留在库里，被每次心跳/建链的 `flush_outbox` 反复重发，反而把「outbox 必然排空」破掉 | `7c03341`（2026-09-16） |

<!-- END EXCEPTION REGISTRY -->

### 自聊的完整边界（一处理由，多处套用）

```text
msg_id     前缀 self-（日志/排障时一眼与网络消息的哈希 id 区分）
conv_id    = sender_id = receiver_id = 本机 device_id
status     落库即 read（见上表 INV-P03 例外）
outbox     不写（见上表 INV-P04 例外）
gossip     不发（非例外：INV-P07 不要求广播；且 sender == 自己 会在 handle_gossip 早退）
E2EE       不做（非例外：INV-P10 管的是"解密失败不得退明文"；自聊没有密文）
内容类型   仅 text / code（用户 2026-09-16 明确「先只支持文本」）
unread_inc 0（自己发的不该让自己有未读）
```

禁止：

```text
新增一条偏离不变量的代码路径而不登记例外
用「这是特例」代替理由 —— 每条例外都要能说出为什么没有别的做法
把没被违反的不变量也登记进来充数（会让例外机制失去意义）
```

---

# 22. Invariant Change Procedure

如果一个新需求必须违反现有 invariant：

AI 不得直接修改。

必须先：

```text
1. 指出冲突
2. 说明为什么当前 invariant 不再成立
3. 给出新 invariant
4. 说明迁移策略
5. 增加回归测试
6. 新增/更新 ADR
7. 再修改实现
```

---

## 23. BLE Fragmentation Budget

### INV-P23 — One Budget, One Place

BLE 上「一片能装多少字节」这件事，三个平台有三种输入：

```text
central 侧       btleplug 协商出的 ATT MTU          → 要减 ATT 头（3）
外设侧 macOS     CoreBluetooth maximumUpdateValueLength
外设侧 Windows   WinRT MaxNotificationSize          → 本身已是载荷，不减
外设侧 Android   等价协商结果
```

**输入语义可以不同，但常量与换算必须只有一份**：唯一定义点在
`transport/ble_framing.rs`，由 `scripts/check-ble-constants.mjs` 守门（判据 A：六个规范名字
各有且仅有一处定义；判据 B：BLE 领域内不许用匿名常量重述受保护字面量）。

约束：

```text
每片载荷 = min(该链路的载荷预算, GATT_MAX_ATTR_LEN = 512)
    central 侧：  载荷预算 = 协商 MTU − ATT_HEADER_LEN(3)
    peripheral 侧：载荷预算 = 对端声明的通知长度（**不再减** ATT 头）
非法/过小输入（装不下 6 字节分片头）→ 退回 DEFAULT_PAYLOAD_BUDGET(20)，**绝不返回 0**

单条消息         ≤ MAX_BLE_MESSAGE_BYTES (512 KiB)
单条消息的分片数 ≤ MAX_BLE_CHUNKS_PER_MESSAGE (8192)
同时进行的未完成消息 ≤ MAX_INFLIGHT_MESSAGES (8)
未完成消息 TTL    = PARTIAL_TTL_MS (30s)
```

**两侧必须能互相推回去**（`both_sides_agree_on_the_same_link_budget`）：

```text
协商 MTU m --att_payload_budget--> 载荷 b --告知对端--> notify_payload_budget(b) == b
```

末尾那个 `== b` 成立**正是因为外设侧不再减 ATT 头**。若有人给外设侧也减一次，
这条立刻红 —— 而真机症状只是「某台设备收不到消息」，没有这条测试极难定位。

- 钩子：`scripts/check-ble-constants.mjs` `transport::ble_framing::tests::both_sides_agree_on_the_same_link_budget` `transport::ble_framing::tests::notify_payload_budget_clamps_and_never_returns_zero`

### 为什么单列成一条不变量

CHANGELOG `4.18.7 → 4.18.10` **连着四个版本**修同一个分片预算问题：

| 版本 | 标题 |
|---|---|
| 4.18.7 | 分片预算没减 ATT 头 ⇒ 多分片帧写不出去（好友申请永远发不出） |
| 4.18.8 | 写入失败日志补上帧长（**上一版修复生效但不够**） |
| 4.18.9 | 每片 514 字节 > AOSP 硬上限 512 ⇒ 多分片帧永远发不出去 |
| 4.18.10 | 外设启动失败的原因被丢掉 |

根因不是某一行写错，而是**同一个概念在多个地方各算一遍**，且**数值恰好一致所以不报错**。
2026-09-16 收敛之前，macOS 外设侧自己留着 `const DEFAULT = 20` / `const MAX = 512`
（匿名、靠注释解释语义），Windows 侧走共享函数 —— 于是 `transport/bluetooth.rs` 里那句
「**外设侧用的是同一个函数**」只对 Windows 成立。

禁止：

```text
在 ble_framing.rs 之外重新定义 GATT_MAX_ATTR_LEN / ATT_HEADER_LEN /
    BLE_DEFAULT_MTU / DEFAULT_PAYLOAD_BUDGET
在 ble_framing.rs 之外重新实现 att_payload_budget / notify_payload_budget
给外设侧再减一次 ATT 头（会与 central 侧推出两个不同的数）
让任一换算返回 0
```

---

## 24. Cross-Version Graceful Degradation

### INV-P24 — 版本不同必须降级，不许炸也不许装

Gosslan 是**没有服务器、没有强制升级通道**的 mesh：网里同时存在多个版本是常态。
一旦"新旧共存"这件事没被当成约束，最坏结果不是"某个功能不可用"，而是
**老设备跟新设备彻底连不上**（今天就是这样，见下面"现状"）。

四条硬判据：

```text
1. 未知帧不得成为连接错误            —— 收到不认识 type 的帧 ⇒ 忽略 + 节流记日志，
                                        绝不 panic、绝不拆链、绝不因此丢 ACK 语义
2. 未知内容不得成为裸 JSON            —— 渲染层必须有兜底：识别不了的 kind/载荷
                                        ⇒「不支持的消息类型，升级后可查看」+ 可展开原文
3. 新字段必须可缺省                  —— 加字段 = 老对端不发它 ⇒ 读侧必须有默认值。
                                        把字段改成必填 = breaking，必须走 ADR-0007
4. 新能力必须先协商再用              —— 发送方只在对端声明支持（protocol_version /
                                        capability）时才允许发新帧或新语义；
                                        门控失败 ⇒ 退回旧行为，而不是"发了再说"
```

**灰度顺序（不可颠倒）**：

```text
第一步：全网铺开"能识别 Unknown + 会报告自己版本"的版本
   ↓（这一步没有它，后面所有新帧都会拆老链路）
第二步：才允许引入新帧 / 新语义
   ↓
第三步：某个旧版本线确认没人用了，才删它的 legacy 分支（删也要写进 ADR）
```

对端版本**高于**本机时，用户看到的必须是可解释的状态（会话/联系人详情一条说明 +
隐藏诊断面板里的对端版本），不是错误弹窗、不是静默失败、不是转圈。
对端版本**低于**本机最低支持版本时：拒绝建链并给出"对方需要升级"的具体对象是谁 ——
不共享密钥、不半连不猜。

**为什么这条曾经是硬规则而不是洁癖**：`Message` 是
`#[serde(tag = "type")]` 且原本**没有**兜底变体；`read_frame` 把反序列化失败
转成 `io::Error(InvalidData)`，reader 循环按连接错误处理 ⇒ 拆链 ⇒ 重连后同一帧再拆，
形成无限循环。也就是说：在 v4.22.27 之前上线任何"新帧类型"，老设备与它**连不上**，
而不是"看不懂这一条"。`ADR-0007` 记录的正是把它从 Proposed 落到实处的决定。

**落地进度（别重复造，也别拿旧事实当现状）**：

```text
第 1 条 未知帧降级        ✅ v4.22.27  decode_frame ⇒ Message::Unknown，链路保持
                            守卫 unknown_wire_frame_is_tolerated_after_auth
第 4 条 的前提：会报版本   ✅ v4.22.28  Hello 带可选 protocol_version / app_version
                            （不进签名材料）；写入点只有一个 = 验签后的 Hello，
                            TCP 与 BLE 共用；节点离线时与 peer_content_features 同点回收
第 2 条 未知内容不显示裸 JSON ✅ v4.22.33  判据统一走 `is_known_kind` / `isKnownKind`
                            （只能查 `WIRE_KINDS`，不许维护第二份清单；`kindClass` 对未知值
                            回落 Bubble，用它判"认识"会永远判成认识）
                            覆盖：会话列表与通知文案（Rust `preview_text` + 前端 `previewText`，
                            两侧文案由 messageKinds.test.ts 机器比对）、时间线气泡
                            （`UnsupportedKindBubble`：可解释说明 + 主动展开才给原文）、
                            引用片段、搜索命中行、收藏列表、虚拟列表高度估算。
                            ✅ 另一半 v4.22.34：`ChatMessage.kind` 从 `MsgKind` 改回 `String`。
                            在此之前**单聊根本走不到兜底** —— 未知 kind 会让整帧解析失败并被
                            Unknown 降级丢弃（消息连库都进不了，双方都看不见「看不懂」）。
                            现在单聊与群聊两条路径都会落到占位气泡上。
第 3 条 新字段可缺省 ✅ 自定义表情沿用 `kind="image"`，只在 `FileOffer` / `RelayFileOffer` /
                            `GroupFileOffer` 增加 `sticker: bool = false`，并把标记持久化到
                            `file_transfers` / `file_outbox` / `group_files`。老端缺省按普通图片处理，
                            新端按透明表情气泡渲染；重启、续传、群聊与中继均不得丢标记。
                            判据：协议反序列化缺省测试、传输台账列迁移测试、端到端收发测试。
第 3 条 新字段可缺省 ✅ 本轮（[Unreleased]，未发版）第一个"带语义的可选字段"落地：群聊明文新增
                            `mentions`（这条文本 @ 了谁的设备 id）+ `mention_targets`（每条 @ 的落点，#122）。**三态不许压成两态** ——
                              · 缺键 ⇒ 对端是不认识这个字段的版本 ⇒ 读侧退回按昵称判；
                              · 空数组 ⇒ 对端明确回答"这条谁都没 @" ⇒ **不许**退回。
                            压成一态的破法特别隐蔽：界面全绿，只有"改过名字"与"两个人同名"
                            两种场景静默判错，正是这一格原来判不到根的那个形状。
                            判据：编解码两侧各有具名用例（protocol 层 gossip_plaintext /
                            parse_gossip_plaintext 两组，含"错误形状判成缺失"与"正文一字节不改"），
                            前端判定在 `messages.test.ts` 那组，投递形状在 state 层一条 flatten 用例；
                            另有 4 条注入用例（标签 `mention-identity`）证明它们都会红。
                            发送侧只 `text` 带（`code`/`merge` 里的 @名字不算点名）。
                            **两份信息的落库待遇不一样，这条是 2026-09-28 拆开的**：
                              · `mentions`（名单）仍**不写进消息行**，但「有人@我且未读」由
                                `mention_receipts` 与消息同事务持久化；打开会话即清除，重启只恢复
                                未读提醒，不重放历史提及。
                              · `mention_targets`（落点）**落库**（`messages.mention_targets`，
                                迁移 v10→v11）—— "正文里哪一段算谁"是**那句话自己的历史事实**，
                                不落库就等于重启后同一句话换了意思（同名两个人重新互相点亮）。
                                可空、无回填：老行 = NULL = 不知道 ⇒ 仍按昵称兜底，
                                所以这次迁移对既有行为是**纯增量**（判据：
                                `migration_tests::v10_to_v11_adds_mention_targets_column_without_touching_existing_rows`
                                钉"加列不许动到既有行一个字节"）。
                                ⚠️ 库里那一列的解码与线上那一份**共用同一个函数**
                                （`protocol::mention_targets_from_value`）—— 写成两处就是两个答案，
                                而"重启前后同一条消息不同意思"正是这一格要消灭的东西。
                            ✅ 2026-12-03 又一个"带语义的可选字段"：群聊明文新增 `bot`
                            （`{ id, name, md }`）——「这条是机器人代发的」。机器人以**主人身份**上线，
                            而这个事实原先只写在主人本地的 `local_id` 里、**不进线格式** ⇒ 群里其他人一律看成
                            主人发的（用户 2026-12-03 实报：主人与群友看到的不一样）。
                              · 缺键 ⇒ 对端是不认识这个字段的版本 ⇒ 按普通群消息处理（与旧行为逐字一致）；
                              · 落库复用既有列 `messages.local_id`
                                （`bot[-md]:<botId>#<unique>[#<base64url(name)>]`），**不改表结构**；
                                群历史同步同样带（`GroupHistoryItem.bot`），否则新成员拉到的那一屏
                                又变成主人发的。
                              · 名字要编码进标记：机器人是主人的私产，别人的本机没有它的资料，
                                不带名字他们只能看见一个泛泛的「机器人」，两端显示的名字就不一样。
                            判据：协议层 `bot_marker` / `parse_bot_marker` 往返用例（含中文与 `#`、
                            老标记没有名字段仍能解析）、明文带与不带各一条、
                            前端 `utils/botMarker.ts` 的往返用例，以及 `botMessage.test.ts` 里那条
                            「标记必须过线」的跨语言形状判据。
                            ⚠️ **身份不许从 `local_id` 反推**：`local_id` 在群文件/提醒那条链上是
                            **前端可控的入参**（`commands/group_files.rs`），从它反推等于让任意成员都能把
                            消息伪装成「某个机器人发的」⇒ 标记只走发送侧代码路径（机器人投递显式传 `bot`）。
                            ⚠️ 这条标记在群内**无法被验证**（机器人是主人的私产，别人的本机查不到）⇒
                            它是**自报的展示信息**，与昵称同级：能骗到「这是某个机器人发的」，
                            骗不到「这是主人本人发的」（那个本来就骗不到，身份是签名过的）。
                            要让它可验证，得让机器人成为**群里公开登记的实体**（群成员表里能查到
                            「本群有机器人 X，主人是 Y」）—— 那是另一个产品决定，本轮没做。
第 4 条 门控本身           ✅ v4.22.39  机制 = Hello 的 capability 位（**不是** protocol_version：
                            V1 期间新增的 kind 已经证明"V1 内部并不单调"，版本号当能力清单用会骗人）
                              · 唯一判据 `protocol::dm_allowed_by_features`（1:1 发送口）+ 唯一映射表 `kind_required_feature`；群侧受众另走 `kind_audience`
                                `kind_required_feature`（源守卫各判"只许一处"）
                              · 发送侧接线在 `commands/chat.rs::send_message`，且刻意排在
                                公钥探测之前（不该为一个根本不会发的东西白探测 1.2s）
                              · 未知即不支持：从没交换过 Hello / 已离线 ⇒ 位图按 0 处理（**决策**方向）
                                但"不知道"与"它自己声明过缺位"分两句说：入口 `kind_blocked_hint`
                                收 `Option<u32>`（缺条目=未知）。两张表都是内存态、重启即空、
                                离线即被 sweep ⇒ 缺条目通常只代表对方此刻不在线，一律说成
                                "版本较旧"是对用户作假指控（他会去催升级，而要做的只是等上线）
                            第一个被门控的东西不是假想的：`kind:"merge"` 是 V1 期间（9b26006）
                            才加的，v4.8.2 / v4.18.10 / v4.20.0 的 `MsgKind` 里没有它 ⇒
                            那些实例收到会**整帧丢掉**（第 2 条只修了我们这一侧），
                            发送方只会看到"发送失败"。
                            ⬜ 残留（见待办）：群聊发送口**刻意不门控**（成员能力不齐、且 gossip 是
                            fire-and-forget）—— 老成员那边依旧只退化成原始文本，v4.24.0 起发送方
                            会收到一条受众预告（只提示、不拦），所以不再是"静默看不见"；
                            离线对端"未知即不支持"的代价是发不出去而不是延后判断 ——
                            要变成 outbox flush 期降级
                            （那时才第一次真的知道对方能力）需要载荷可改写，是另一件事。
```

用户可见状态也已就位（v4.22.35）：判定只在 `protocol::peer_protocol_is_newer` 一处，
结论随好友记录下发（`Friend::peer_version_newer`）—— 单聊头部一个不抢戏的标记、
联系人详情一整句"对方的 Gosslan 比本机新，部分新类型消息需升级本机后才能查看"。
`None`（老实例没报版本）一律判"不高"：既不猜成 0 也不猜成 1，所以不会满屏误报。

诊断入口同样在：隐藏诊断面板「版本互通」格显示本机协议/应用版本 + 每个已知对端的**声明**
（老端如实显示"未声明"，不替它猜版本号）；`忽略未知帧类型` 那条日志同样带上对端声明，
"谁版本高"从此有据可查而不是靠倒推。

同一条诉求在**本地数据**那一侧（用户原话里的"数据库版本升级"）已于 v4.22.36 闭合：
降级仍然拒绝启动（红线不变），但拒绝变成了一句可读、可行动的原生提示，且判定挪到了
任何写操作之前。规则本文归 `AI_RULES.md` §13，这里只记进度，不重复写第二份。

不适用（别过度实现）：只加字段、不改语义、且老代码会忽略未知字段的变更 ⇒ 兼容，
不需要 `protocol_version` bump，也不需要 legacy 分支。

**⚠️ 上面那句只说了半个方向**（2026-09-30 复审群任务那三个新字段时抓到的）：
"老代码忽略未知字段"保证的是**老读新**兼容；反过来**新读老**、而且是"写回"的时候不兼容 ——
本仓的定义类数据是**从库里整份重建载荷再发出去**的 LWW 寄存器（群任务、收件人快照都是这一族），
老对端的结构体里根本没有新字段，它写回来的那份载荷就**缺这三个键**，
`serde(default)` 把"没带"读成默认值 ⇒ 老对端改一次状态，就把新字段抹回默认。
mesh 没有服务器也没有强制升级 ⇒ 混合版本是常态，不是边角。

⇒ 规矩：**凡是"整份重建再发出"的更新，新增字段必须能区分"没带"与"就是默认值"**。
落地成两条：① 没说的格子**沿用这条记录已知的值**，说了的照常覆盖
（前端 `src/utils/todos.ts::carryAbsentTodoFields` / 后端 `commands::latest_todo_def` ——
两个家，改动必须同批改，跨语言契约那条用例钉着）；
② **绝对坐标类字段**（创建那一刻定死、之后不许被任何编辑改走的，如群任务编号）
只认创建那一条（`kind='todo'`）说过的值 ⇒ 一份写着 `0` 的更新不许把它抹没。
"抹过就没了"的补救不在本条范围：要恢复就得另存一份按 id 的号，那是第二个事实来源，
按 §十五 先不动。

**2026-12-14 追加（ADR-0026）**：责任模型又加了五格 —— `owner_id` / `reviewer_ids` /
`due_at` / `model` / `event`。它们走**同一条**“没带=沿用”规矩，且必须同时落在两个沿用实现里
（前端 `carryAbsentTodoFields` / Rust `latest_todo_def`）；`model` 是“旧任务不迁移进待接手”的
判据，`event` 只在最新一份没带时沿用上一条动作上下文。三态（缺失/明确清空/覆盖）的语义
与 `related_on` / `tags` 一致，判据见 `src/utils/todos.test.ts` 的「责任模型字段」与
`commands::tests::latest_todo_def_carries_responsibility_fields_and_model`。

真实后果（写在这里是为了下次别把它当"界面小问题"）：类型回「普通任务」、优先级回「常规」
（详情里那枚认领按钮跟着消失）、固定编号变成没号 —— 而**后端那份被抹平的 def 还是判权的输入**，
所以症状会是"某些人忽然少了几个按钮"这种查不出根因的形状。

判据：前端 `src/utils/todos.test.ts` 四条（没带沿用 / 显式仍覆盖 / 只认创建号 / 认领按钮那一格），
后端 `commands::tests::latest_todo_def_carries_fields_the_newest_payload_never_stated`（真实 SQLite 夹具），
外加一条跨语言契约钉住后端那三步还在。红绿各跑过：删掉后端沿用那三步 ⇒ 恰好后端那条红；
写这五条用例之前它们全红（缺格沿用还没实现）。

- 钩子：`guards:未知帧类型必须降级而不是拆链` `guards:Hello 必须声明本机版本` `tests::unknown_wire_frame_is_tolerated_after_auth` `src/utils/versioning.test.ts` `commands::tests::latest_todo_def_carries_fields_the_newest_payload_never_stated` `src/utils/todos.test.ts#老对端的更新不许把优先级与类型抹回默认` `src/utils/todos.test.ts#跨语言：后端也必须沿用没说的三格`

---

## 25. Lock Scope

### INV-P25 — 发射事件不得持有 db 锁

**规则**：`AppState.db` 那把 `Mutex<Connection>` 的**存活期内不许出现任何 `emit`，也不许调用"自己还会取这把锁"的函数**。
写库要用 `{ … }` 圈住（或 `drop(dbc);`），事件放到圈外再发；要调自锁 helper 就先结束守卫，
需要继续写库再重新 `let dbc = …`（先例：`network/transport/group_file.rs` 那段带注释的 `drop(dbc);`）。

**为什么是硬规矩而不风格**：生产环境只有一条 SQLite 连接，前端每个 IPC 命令都抢同一把锁。
锁内 emit 的完整链条是：后端发事件 → WebView 监听器立刻回一次 IPC → 那次 IPC 阻塞在
还没释放的锁上 → **用户看到"出错那一刻界面整个冻一下"**。事件越是紧跟着一次刷新，
冻得越明显，所以文件失败路径（`file-failed` ⇒ 前端立刻 `list_transfers`）是重灾区。

**判据在哪跑**：`scripts/check-lock-scope.mjs`（`npm run verify` 快速层，CI frontend 组）。
它把全部取锁点逐处扫一遍（**条数不在本文档写死**，由脚本每次实算打印），分四类判：guard 绑定（活到块结束或 `drop`）、`if let` 条件与实参位置的
语句级临时量（活到本语句结束）、以及"判不出作用域"——第三类**直接红**，因为一个会因看不懂
而静默放过的守卫比没有守卫更坏；第四类是**持锁调用自锁 helper**（先全仓收一遍"函数体里出现 db 取锁"的名字，
再在每个 guard 存活期内找对这些名字的调用）。判据本身带夹具自证（`--self-test`，段数由它自己打印），
且正反两半都要能判出来：未修的那份树（HEAD `3d4bd02`）判红并点名两处，修完的树判绿。

**持锁调用自锁 helper 比锁内 emit 狠一个量级**（这条是 2026-10-18 补的，起因是真机 J2 连红 21 轮）：
`std::sync::Mutex` **不可重入** ⇒ 守卫活着时调一个内部又 `state.db.lock()` 的函数 = **同一线程二次取锁**，
持锁者就是等待者，没有线程在写库、也没有线程在等库，那一帧**永久 park**。接收端读者任务停在这一帧上，
于是那条电路收不到帧、不回 `FileCompleteAck`，发送侧台账 60 s 内收不了口，**只有重启才恢复**。
现场读数（带符号的 release 件 `/usr/bin/sample` 两拍同形）：
`reader_loop → handle_message → handle_file_messages → resolve_nickname → DbLock::lock → __psynch_mutexwait`，
等待 6 条、执行中的 sqlite 帧 0、`fsync/write` 0。`db 持锁观测` 之所以 0 行，是因为那条只在**持有结束**时
才产一行，而这次持有永不结束。

**边界（这条规矩不管什么）**：

* 只管 db 那把锁。`peers` / `file_receivers` / `relay` 等 Mutex 没有被前端 IPC 抢，
  把它们一起管需要逐个论证"谁在抢它"，那是另一件事。
* 跨函数的 emit 看不见。缓解靠命名纪律：**会 emit 的一律叫 `emit*`**（现状如此，
  `emit_failed` 是唯一 helper）。
* 条件式临时量按 `edition = "2021"` 判（析构在块之前）。**升 2024 时这一半判据必须改成块级**，
  否则假绿 —— 这是脚本头部判据 B 里那条警告的文档版。
* **第四类认不出两件事**（写清楚免得把它当全集）：① 把守卫**当参数传下去**、被调方在自己的作用域里
  再调自锁 helper —— 存活期只算到当前函数的当前块；② 内部取锁但字段名不叫 `db*`（例如 `&DbLock`
  换了名）或藏在宏展开里 —— 自锁集合按"函数体里有没有 `db….lock(`"认。
* **第四类只判 guard 绑定**，不判语句级临时量：本语句内的调用按 Rust 求值顺序理论上仍可能二次取锁，
  实测本仓 0 例 ⇒ 未纳入。

**为什么 2026-09-25 才立**：纪律本身早就写在 `network/transport.rs:90`，但那天补接收侧静默回收时，
`fail_taken_receive` 仍然写成"写库 + emit 连着两行"——同一个函数体里两条相邻语句，逐行 review
谁都看不出毛病，只有全局扫才看得见。同一批还扫出中继收文件失败分支 3 处同样的形状。
**注释管不住新写的分支**，所以从这天起它是一条有机器判据的不变量。

- 钩子：`scripts/check-lock-scope.mjs` `guards:db 锁作用域守卫必须抓得住`

---

## 26. Terminal State

### INV-P26 — 有磁盘证据的状态不可被降级

`file_transfers.status` 今天有 31 个生产调用点（现数与计数口径见
`docs/ARCHITECTURE-MAP.html` 的 `file_transfers` 行；全部写入都经 `upsert_transfer` 的闸门），
所以"谁能写什么"必须由**写入口**保证，而不是靠每个调用点自觉。

规则只有一条：**`done` 不许被改写成别的状态**。状态、进度、路径三个字段走的是同一条
`ON CONFLICT DO UPDATE`，闸门加在语句上就一起生效（`db/file_transfer.rs::upsert_transfer`）。
队列判死走 `mark_queued_transfer_failed`，合法集合同样是"非 done"。

为什么只有 `done`：它是唯一带**磁盘证据**的状态（长度对 + sha256 对 + `sync_all()` 之后才 rename）。
`sent` 只证明字节写出去了、没有送达证据；`failed` / `cancelled` 更不是终点 ——

> **`failed` 必须还能改回 `active`**：`retry_incomplete_content` 复用同一个 `transfer_id`
> 发 `ContentRequest`（`network/transport.rs:919`；2026-10-07 函数级拆分后这个函数**没搬**，
> 它唯一的调用点搬进了 `network/transport/handle_identity.rs:103`，复跑
> `grep -rn "retry_incomplete_content(" src-tauri/src --include=*.rs`）。把 `failed` 一起钉死的后果是
> "一判死就永远停在失败，而字节其实还在流" —— 那恰好是本条要修的缺陷的反面。
> 反向判据：`cascade_tests::a_failed_row_can_be_reactivated_by_the_next_attempt`。

配套的两条口径：

* **同一个关注点只有一个家**：除 `db/file_transfer.rs` 之外不许再出现直接
  `UPDATE file_transfers SET status`（守卫 `cascade_tests::terminal_status_writes_have_one_home`）。
  有第二个家时，"改一个忘一个"是常态 —— 本仓 §9 那族平行实现反复就是这个形状。
* **文件队列的终态只有一个出口**：`db::finalize_file_failure(conn, transfer_id, end)`，`end ∈ {Expired, GiveUp, Cancelled}`。三份各写一遍的时期，同一条规矩只在两处成立、`done` 闸门只装在两扇门上（2026-09-25 合并，实测到的漂移全写在函数注释里）。取消与失败的口径差别也在这里定：`cancelled` 写 `file-` + `gfile-`（取消整条消息），超时/放弃只写 `file-`（一个收件人没收到不代表群消息失败）。
* **把行踢出重试集合的那一步必须排最后**：`mark_file_outbox_{failed,cancelled}` 与
  `delete_*_outbox_by_msg_id` 一跑，这一行就再也扫不到（三条队列查询只认 pending/sending），
  前面任何一步失败都永久无人补 —— 症状是气泡停在「发送中」且不再有任何人来修它。
  这条在审计 A3 时只对 `finalize_expired_file` 立了规矩，但**同形状的收尾当时有三份**
  （`fail_file_job` / `cancel_file_transfer` 各抄了一份，顺序都是错的），点名式守卫看不见
  没被点名的那些 ⇒ 2026-09-25 判据升级成自动扫（结构式，不是清单）：
  `lib.rs::every_finalize_path_defers_the_destructive_write`。
* **两个失败口径不许合并**：`file_outbox.status` 的 `failed` = **自动**判死（超时 / 重试耗尽 /
  接收方不可达），`cancelled` = 用户主动取消。三条队列查询只认 `pending` / `sending`，
  所以两者在功能上等价 —— 但台账不等价，混用之后"这一单为什么失败"就查不动了。
  判据：`cascade_tests::cancelled_file_outbox_rows_are_never_requeued` +
  `a_user_cancel_is_not_recorded_as_a_failure`。
* **emit 由写库结果门控**（与 INV-P15 / 审计 A3 同一口径）：已经 `done` 的行没被改动，
  就不该为它发 `file-failed`。为一个躺在下载目录里能打开的文件弹"传输失败"是谎话。

**用户主动取消是第二个不可降级条件（2026-10-23 B1）**：`done` 的证据在磁盘上，
而 `cancelled` 的证据是**用户这个动作本身** —— 它一旦成立，就不该被一个更晚到达的
异步写推翻。这一格以前只能靠"谁最后写"决定，所以真机形状是：按了取消 → 界面闪一下
"已取消" → 上一轮 attempt 的进度回来又变成"发送中 92%"。落法：

* 台账加一列 `file_transfers.cancel_terminal`（迁移 v11→v12，**只由**主动取消置位），
  `upsert_transfer` 的闸门扩成 `status <> 'done' AND cancel_terminal = 0`。
* 墓碑**只属于主动取消**：`Expired` / `GiveUp`（自动判死）不置位 ⇒ 上面那条
  "failed 必须还能改回 active"一字未动。已 `done` 的行也不置位（它没有被取消这回事，
  而 `changed` 在这一格可以是 true —— `upsert_transfer` 被 `done` 挡住时返回 Ok 且改 0 行）。
* 投递侧的取消退出是**第三种**错误种类（`SendFileError::cancelled` ⇒ `RetryVerdict::Cancelled`），
  不再复用 `permanent`：取消不许进重试队列，也不许顺着 `GiveUp` 落 `failed`。
* 取消槽位（`file_send_cancels`）的登记与回收只有一个家
  （`network/file::install_cancel_slot`），且登记排在**任何慢步骤之前**
  （整文件哈希 / 群发并发闸排队 / Offer 等待）—— 否则那段时间的取消静默丢掉。
* **群收件人行与群文件行的 `cancelled` 同样是硬终态**（2026-10-23 B2）：
  `group_file_recipients` **不需要新列** —— 这张表里只有用户主动取消会写 `cancelled`
  （自动路径写的是 `failed` / `pending`），所以状态本身就是墓碑。三处必须同时成立，
  少一处就是"界面上取消了、链路上照样发完"：
  · 成员行的 `update_group_file_recipient` 带 `AND status <> 'cancelled'`（晚到的进度与
    迟到的 ACK 改不动它），而"这一格不存在"仍然**继续报错** —— 两种"改 0 行"不许合并成
    一条错误，否则取消之后的每一笔晚到写都会在生产日志里留一条假故障；
  · `upsert_group_file_receive`（同一单再进来一次的复位入口）只放过 `completed` **与 `cancelled`**；
  · 投递入口 `dispatch_group_file_to_peer` 在**拿并发闸许可之前**先看闸门，且两头都读
    （整单 `is_group_file_cancelled` + 这一格 `is_group_file_recipient_cancelled`）——
    闸门排在 `acquire().await` 之后时，排队期间发生的取消会照常把整份文件发出去。
  投递摘要的 `waiting` 从此排除 `cancelled` 并新增 `cancelled` 一格（四格互斥、求和等于 `total`）：
  已取消的成员**再也不会收**，把他们算进"待上线"就是那句「M 人待上线」永远挂着。

**取消要通知到对端（2026-10-23 B3）**：上面那三条都只让**本机**停手。对端不知道，
于是"我按了取消，对面还在往这条链路上灌分片，直到它自己的 deadline 或队列判死"——
这不是"取消"，是"本机放弃"。落法：

* 新帧 `FileCancel { transfer_id, from }`（线格式 tag `file_cancel`，**High 优先级**：
  它要打断的正是一条占着 Low 队列的分片流，排在分片后面就等于没有这条帧）。
* 能力位 `CONTENT_FEATURE_FILE_CANCEL`（`1 << 8`）：发送方**只在对端声明过这一位时**才发
  （INV-P24 第 4 条）。老端收到它会折成 `Message::Unknown` 安静忽略（第 1 条，v4.22.27 起），
  所以"没声明就不发"是**确定行为**，不是猜对方解析器。
* **两个入口一个家**：`commands::files::apply_local_cancel` 是"本机按已取消收尾"的唯一实现，
  用户点取消（IPC）与对端发来的 `FileCancel`（`transport/handle_file` 的那条臂）都走它。
  臂体里不许再抄一份终态/emit —— 两处各写一遍就是这批之前那四条墓碑注释撒谎的同一种形状。
* **认人**：帧里的 `from` 必须同时等于"台账里这一单的对端"与"当前链路的对端"；
  `transfer_id` 不是秘密，不认人的话链路上任何一台设备都能凭一个猜到的 id 打死别人的传输。
* 通知失败（离线/队列满）**不回滚取消**：本机已经停了手，对方还有自己的 deadline 兜着；
  日志里记一条"没送出去"，台账照旧是 `cancelled`。

**群文件的「接收侧取消」也是真取消（2026-10-23 B3b）**：在这之前，对一条「别人发给我的群文件」
按取消只 emit 了一个 `file-cancelled` —— 界面显示已取消，接收器还在写 `.part`、下一次 Offer 还会
把它拉起来。这比「没这个功能」更糟：**界面在撒谎**。落法：

* 取消入口的第 0 步先认「这是不是别人发给我的群文件」（`file_transfers` 里没有、`group_files` 里
  的那个发送者不是本机）；是就整段走 `cancel_group_receive_side`：摘接收器 → 删 `.part` →
  气泡 `gfile-` 写 `cancelled` → **最后**才把整单行落 `cancelled`（写序与
  `every_finalize_path_defers_the_destructive_write` 同一条：面向用户的写在前，踢出补发集合的写在最后）。
* 群接收的 `.part` **必须删**：那是「失败要保留、取消不许留」的分界 —— 留着的话下一次 Offer
  会把它当续传前缀（用户眼里的「取消了它自己又开始传」）。
* 新帧 `GroupFileCancel { transfer_id, group_id, recipient, from }`（tag `group_file_cancel`，
  High 优先级、复用同一位能力位）：接收方→发送方 =「这一格我不收了」；发送方→该成员 =「这一格停了」。
  **只影响这一格**：发送方那侧只点亮 `(transfer_id, 该成员)` 的槽位、只把那一行落 cancelled，
  整单那一对（`signal_cancel_slots` / `cancel_group_file_recipients`）一个字都不许碰 ——
  否则一个成员退出会让其余成员一起停。认人也只认本人：`recipient` 必须等于发帧那台设备。

**消息的取消与文件同一条仲裁（2026-10-23 B4 后半）**：`cancel_message` 在同一个事务里把
`messages.status` 写 `cancelled` 并删掉那条 `outbox` 行。「取消是硬终态」在这里不靠新闸门，
靠的是 `ack_delivered` 早就有的那条前置判据：**队行行还在不在**。行被删掉之后晚到的 Ack
命中不到 ⇒ 返回 false、状态停在 `cancelled`；只改状态不删行则下一轮 flush 照样把它发出去
（界面说已取消、对方照样收到）。文件那侧的 `cancel_terminal` 墓碑与这一条是同一件事的两种材质：
文件靠"不许被晚到的写降级"，消息靠"晚到的确认找不到可确认的行"。

**群消息的成员级台账是本条在群里的落法（2026-10-25）**：1:1 用"删掉队列行"证明取消；
群消息不能删 —— 删完就回答不了"谁已收、谁没收到"，取消剩余成员与按成员补发都会失去依据。
所以 `group_outbox` 改为四态（`pending | delivered | cancelled | failed`，迁移 v13），
仲裁仍是**行状态**，语义按条逐格：

* Ack 只在原行是 `pending` 时把消息状态推到 `delivered`；原行已是 `cancelled/failed` 时
  只记台账（`LateApplied`），**不**把 `partial_cancelled` 翻回 `delivered`。
* 取消只把剩余 `pending` 行置 `cancelled`：有成员已收 ⇒ 消息落 `partial_cancelled`，
  已 `delivered` 的行保持不动。已 `delivered` 的消息仍按"整条已送达"拒绝取消。
* 补发只把 `cancelled` 行重置为 `pending`（并刷新 `created_at`，否则清扫器会立刻把旧行判死）；
  `delivered` / `failed` 是证据或已放弃，不得复活；`no_ledger`（升级前发出的历史消息）才退回整条重发。
* `delivered` 墓碑只在「没有其它非 delivered 行、且消息不是 cancelled/partial_cancelled/failed」
  时立即清理；已取消/已失败消息保留它，用来显示「对方已收到」并挡住"整条重发"的误判。
* 清扫器逐行放弃只把 `pending` 置 `failed`（不删行）；整条消息只有在没有任何
  delivered/cancelled 行时才落 `failed`。

- 钩子：`db::cascade_tests::direct_message_lifecycle_policy_matches_sql_guards`
  `db::cascade_tests::group_message_lifecycle_policy_matches_ledger_sequences`
  `db::cascade_tests::read_only_ledger_projection_keeps_each_ledgers_terminal_policy`
  `db::cascade_tests::cancelling_a_group_message_marks_every_member_row_and_survives_a_late_ack`
  `db::cascade_tests::partially_delivered_group_message_can_cancel_the_rest_then_resend`
  `db::cascade_tests::a_late_ack_after_sweeper_failure_only_updates_the_ledger`
  `db::cascade_tests::delivery_summaries_only_list_messages_with_unfinished_rows`
  `db::migration_tests::v12_to_v13_adds_group_outbox_status_and_partial_index`

**非空转证明**：`verify-guards` 变异用例 —— 摘掉 `WHERE status <> 'done'` ⇒ 正向判据红；
照本条落地前的建议把集合写成 `NOT IN ('done','failed','cancelled')` ⇒ 反向判据红；
去掉 `AND cancel_terminal = 0` ⇒ 晚到的进度写复活已取消的行（正向）；
把墓碑条件放宽成 `if changed` ⇒ 自动判死的行被盖上墓碑、续传的门被关掉（反向）；
去掉 `&& !already_done` ⇒ 已送达的行被盖上取消墓碑；
`mark_file_outbox_sending` 的 `Ok(n > 0)` 改成恒真 ⇒ 抢占回报失真（快照竞态复活）；
`send_retry_verdict` 里取消那一格短路 ⇒ 取消被重试上限改写成失败；
对端取消的臂体里自己补一次 emit ⇒ 形状判据报「收尾里的 emit 出现第二个家」；
把按成员取消那条 UPDATE 的状态过滤摘掉 ⇒ 已收完的成员被改成已取消（幂等那一格先红）；
把 `FileCancel` 从 High 摘到普通档 ⇒ 优先级判据红（它排在了要停掉的分片后面）；
`content_features()` 漏声明这一位 ⇒ 帧永远发不出去，而其余门禁全绿；
群文件那一族另加五条：去掉成员行的 `AND status <> 'cancelled'` / 去掉群文件行的
`AND status <> 'completed'` / 把"只动未到终态成员"放宽成"除 completed 都动" /
把接收会话的复位退回只放过 completed / 把投递入口那道闸门短路成恒不成立
（最后一条只有**位置 + 短路**这对判据抓得到，数量判据看不见顺序变化）。

- 钩子：`guards:upsert_transfer 的「done 不可降级」闸门不得被摘掉` `db::cascade_tests::a_completed_transfer_row_is_never_downgraded` `db::tests::complete_ack_failure_cannot_downgrade_completed` `db::cascade_tests::a_user_cancelled_transfer_is_never_revived_by_a_late_write` `db::cascade_tests::a_cancel_on_an_already_done_transfer_writes_no_tombstone` `db::cascade_tests::claiming_an_outbox_row_reports_whether_it_was_actually_claimed` `network::file::tests::a_user_cancel_never_enters_the_retry_queue_and_is_not_a_failure` `tests::cancel_slot_has_exactly_one_home` `db::group_file_delivery_tests::a_cancelled_recipient_row_is_a_hard_terminal` `db::group_file_delivery_tests::cancelling_a_group_file_touches_only_the_members_that_are_not_terminal` `db::group_file_delivery_tests::a_cancelled_group_file_is_not_requeued_by_the_offline_or_sweep_paths` `db::group_file_delivery_tests::group_file_row_cancel_does_not_downgrade_completed` `tests::group_file_cancel_gate_is_checked_before_the_permit`

### INV-P27 — 「用户在看这个会话」只有一个口径，抑制必须共用它

凡是**因为"用户正在看这个会话"而抑制某个提醒**的地方 —— 「有人@我」红点、标记已读、系统通知、
（将来若有）角标降噪 —— 判的必须是**同一份**可见性口径，不许各取一个条件子集。

这条不是洁癖，是 2026-09-28 实测到的缺陷形状：同一件事在 `useChatStore` 里当时写了三份，
各取的条件不同 ——

| 抑制的是什么 | 当时取的条件 | 强弱 |
|---|---|---|
| 系统通知 | `!document.hidden && document.hasFocus() && 正是这个会话` | 严 |
| 标记已读 | `!document.hidden && app.chatVisible` | 严 |
| 「有人@我」红点 | **只比 `activeConv`** | ★ 最弱 = 缺陷 |

最弱那一条为什么一定是错的：**"会话开着"不等于"有人在看"**。桌面端有一条刻意对齐微信桌面版的行为 ——
启动时**自动打开最近的那个会话**（`layouts/ResponsiveLayout.vue` 里那条 watch）。
于是"窗口在后台 + 那个会话被自动开着"是常态而不是边缘情况：
此时收到的 @ 按已读那条正确地不判已读，却按红点那条**不亮红点**
⇒ 用户回到窗口只看到「N 条未读」，**看不出自己被 @ 过，必须点开那个群才知道** ——
而这恰好是这条提醒存在的唯一理由。
★ **本条只管"该不该抑制"**；错过事件后的恢复由 durable mention receipt 负责：实时 @ 与消息同事务写入
`mention_receipts`，打开/标记已读同事务清除；启动监听就绪后只恢复未清除 receipt，不重放历史 @，也不重放系统通知。

规则：

* **口径只有一个家**：`useChatStore::chatViewerLooking()`。消费者只许调用它，不许在自己的条件里
  重写 `!document.hidden && app.chatVisible` 这个组合（组合出现 >1 次即判红，见钩子）。
  两处各写一遍，迟早只改一处 —— 本仓 §9 那族平行实现反复就是这个形状。
* **纯判定不许自己读 DOM**：摄入层的规则住在 `utils/messages.ts::freshMentionedConvs`，
  可见性由调用方以 `activeVisible` 传进来。这样这一半在没有 store、没有窗口的环境里也能被测到，
  也不会让第二条依赖漏进 `messages.ts`。
* **缺省值只能选"更安静"的那一侧**：`activeVisible` 缺省为 `true`（= 沿用修复前的"开着就抑制"），
  所以忘记传参**不会**凭空多出一类打扰；"没人忘记传"是靠下面那条反证用例与接缝守卫守的，
  不是靠缺省值报警。

⚠️ 边界（这几句要一起读，否则会被推成没写过的结论）：

* 本条只管**抑制**。气泡里高亮的那串 `@名字` 仍是当时发出去的原文，不随可见性、也不随改名回写
  （INV-P24 第 3 条）。
* 红点的**抑制判定**仍是摄入时刻的一次性判断；持久恢复只读未清除 receipt，历史行不回填。
* "用户真的在看"**不等于**"消息已送达"；送达状态另有自己的证据链，两者不许互相顶。

判据与反证（四条各测一件事，去掉任何一条都会有一种坏法静默通过）：

| 观察点 | 必须看到 |
|---|---|
| 会话开着但没在看（窗口在后台／被整页浮层盖住）时收到 @ | 红点**必须亮**（这次修的那一半） |
| 会话开着且真在看时收到 @ | 红点**不许亮**（反向对照：不许把抑制整条放开） |
| 调用点不再把可见性传进纯函数 | 接缝守卫报红（退回"开着就等于看着"） |
| 已读那条把条件手写回去、口径分出第二个家 | 形状守卫报红（那个组合出现 2 次） |
| 启动监听前/中/快照前/后到达 @ | durable receipt 恰好恢复一次；历史 @ 不点亮；重复投递不重复 |
| 监听失败 | `eventBridgeOk=false` 保持降级，初始快照与 receipt 恢复仍执行 |

- 钩子：`src/utils/messages.test.ts#用户其实没在看` `src/utils/messages.test.ts#仍然不点亮` `src/utils/designGuards.test.ts#只许走 messageMentionsMe` `src/utils/channelState.test.ts#聊天视图真的可见` `db::tests::mention_receipt_is_atomic_idempotent_and_cleared_on_read` `src/utils/storeContract.test.ts#启动提及恢复必须先于 initialized，last 恢复必须避开深链`

### INV-P28 — 摘表与判据必须同一次持锁，收尾只吃已摘出来的那一件

凡是"按某个条件把东西从**内存表**里摘出来、再对它做收尾（写库 / emit / 改名 / 记台账）"的地方，
**判据与 `remove` 必须在同一次持锁里完成**；收尾一律在锁外，且只使用已经摘出来的那一份。

这条不是风格。本仓**四次**撞上同一个形状（每次单独修一半，于是下一次又来）：

| 犯案点 | 旧形状 | 用户看到什么 |
|---|---|---|
| 单聊超时回收 | 先快照一批 id，再逐个收尾 | 快照与收尾之间挤进新 `FileOffer` ⇒ 把正在收的那一单判死 |
| 群文件断链 | 锁内 `collect()` 出 id、锁外 `fail_group_file_chunk` | 同上（`fail_group_file_chunk` 连归属都不核对） |
| 单聊断链 | 锁内 `collect()` 出 id、锁外逐个 `fail_receive` | `peer_id` 核对挡住了"别人的"，挡不住**同 peer 同 transfer_id 的新 attempt** ⇒ 多等一轮重试 |
| 群断链（`5a0cfcc` 自己引入）| 已经原子摘了，循环却写 `for (tid, _r) in taken` —— **摘出来的那份被丢掉**，只调 finalize 那一半 | 群收件人的**内容台账** `record_failure ⇒ Incomplete` 没人写 ⇒ 行停在 `Active`，重取改走「Active 超 60s」那条兜底，退避口径变了、多等一轮。**这一条五层门禁 + 护栏 200 条整跑全绿，是评审抓到的** |

规则：

* **一个家**：摘取动作只许住在 `take_*` 这一族里 —— `take_stalled_receive` /
  `take_stalled_group_receive` / `take_receives_for_peer` / `take_group_receives_for_peer`。
  新增同类逻辑要么调它们，要么照它们的形状另写一条判据，不许在调用点重排"先看后摘"。
* **收尾函数成对存在**：每个 `take_*` 配一个 `fail_taken_*`，签名里带**已摘出来的那份**（`&FileReceiver`），
  这样"拿 id 回头再查表"在类型上就走不通。
* ⚠️ 但"成对存在"不等于"被调用"：`take_*` 返回的那一份**必须在调用点被用完**。下划线前缀的绑定
  （`for (x, _y)`）在 Rust 里是"我故意不用"，编译器与 clippy 都不响 ⇒ 本条的第四次就是这么犯下的。
  ⇒ 判据要钉**带实参的调用形状**（`fail_taken_group_receive(&state, &r)`），钉函数名存在性会被注释喂饱。
* ⚠️ 边界：本条管的是**内存表**的摘取原子性，不管 db 锁的作用域（那是 INV-P25：发射事件不得持 db 锁）；
  也不管终态本身能不能被降级（那是 INV-P26）。三条常常在同一处代码里同时出现，所以必须分开判。
* 与 INV-P26 的分界说清：断链/超时**允许**把一次传输记成可恢复的失败（`Incomplete`，建链时自动重取），
  那不是"降级终态"；被禁止的是把已经落盘成功的收件人状态改回去。

判据（三条各钉一件事；都是读源码文本的形状判据 —— 这段吃 `AppState`，本仓没有能驱动它的行为夹具，
硬凑 mock 只会得到假绿）：

| 判据 | 钉住什么 | 去掉修好的代码会不会红（2026-09-29 各跑一趟单点变异，每次只红对应那一条） |
|---|---|---|
| `peer_offline_group_cleanup_takes_before_finalizing` | 群侧三件事一起钉：① 必须走 `take_group_receives_for_peer(`；② 摘出来的那份必须被用完 —— 必须有 `fail_taken_group_receive(&state, &r)`、不许出现 `for (tid, _r) in taken`；③ 不许退回快照 id 的旧写法。断言一律钉**调用形状**：只写函数名会被上面点名 helper 的注释满足 ⇒ 半个守卫（第一次变异实测就是这么让第一条放行的）。窗口取「到下一个函数头为止」，另有一条**反空转闸**：盖不到 `finalize_failed_group_receive` 那一行就直接炸 | 三趟变异各红对应那一条：改回「锁内 `collect()` ⇒ 逐个收尾」红第 ①/③；删掉 `fail_taken_group_receive(&state, &r)` 那行红第 ②；**同一份断言在 `1a37376` 之前的 HEAD 上也直接红** ⇒ 咬的是真实犯过的形状。配套护栏用例「群断链收尾必须吃掉原子摘出来的那一份」（CASES 200 → 201）已过「改坏即 FAIL、恢复即 PASS」 |
| `single_peer_offline_cleanup_also_takes_before_finalizing` | 单聊侧同一族规则（★ 专防"只修一个面"） | 把 `fail_receives_for_peer` 改回「快照 id ⇒ 逐个 `fail_receive(state, …)`」⇒ 恰好这一条红，另两条绿 |
| `completed_guard_reads_recipient_status_in_the_handler` | 终态保护必须在**生产 handler** 里真的读收件人状态，不许只活在测试的模拟里 | 护栏用例「群文件 completed 的终态保护必须真读库」把那句 `.any(…)` 注入成常量 `.any(\|_\| false)` ⇒ 改坏即 FAIL、恢复即 PASS |

复跑（改 `transport.rs` / `file.rs` 后单跑再还原，护栏那两条自己注入并还原）：
`cargo test --lib group_receive_atomicity_tests` · `python3 scripts/verify-guards.py --only "completed 的终态保护"` ·
`python3 scripts/verify-guards.py --only "群断链收尾必须吃掉"`（都在仓库根目录起跑）。

- 钩子：`network::file::group_receive_atomicity_tests::peer_offline_group_cleanup_takes_before_finalizing` `network::file::group_receive_atomicity_tests::single_peer_offline_cleanup_also_takes_before_finalizing` `network::file::group_receive_atomicity_tests::completed_guard_reads_recipient_status_in_the_handler`


---

## 29. Group Todo Numbering

### INV-P29 — 群任务编号 = 类型字母 + 组内永久递增数字，短码只是显示态

用户 2026-09-30 定的八条，收敛成他原文那句"最终规则"：

> 群任务编号 = 当前类型字母 + 永久递增数字；数字从 1 开始、唯一、删除/归档后永不复用；
> 类型变化只改字母，优先级完全独立；数字超过 4 位时紧凑界面默认只显后四位，
> 并且必须能让用户看到完整编号。

**"唯一"的范围先写清楚**（这句是刻意留的，因为"全局"能被读成两种）：数字是**群内全局**唯一 ——
一个群内三种类型共用同一条序列（所以会出现 `R1 / B2 / T3 / R4 / B5` 这种穿插），
每个群各自从 1 起。这与"每个群任务都是从 1 开始、之后所有任务编号顺延"是同一句话，
也让口头引用（"看板上 B12 那条"）在本群内唯一可解。

| # | 规则 | 今天靠什么成立（不是靠谁记得） |
|---|---|---|
| 1 | 编号 = 字母 + 数字（`R` 需求 / `B` 缺陷 / `T` 任务） | 字母表 `TODO_CATEGORY_LETTER` 与算码函数 `todoCode` 只在 `src/utils/todos.ts` 一处；数字侧由 `db::todo_number_tests::numbers_start_at_one_and_increment_within_the_group` 钉 |
| 2 | 数字从 1 起、唯一、只增、删除/归档都不回收 | 分配口只有一处 `db::next_todo_number` = 高水位 +1；高水位两个来源取大（`settings` 里那份 + 扫过的载荷里最大号，Lamport 式"见过就要躲"）⇒ `numbers_are_not_reused_after_messages_are_deleted` 与 `peer_allocated_numbers_are_avoided` 各钉一半 |
| 3 | 改类型只换字母、数字一字不动 | **字母不落库、不上线**，由当前 `category` 现推 ⇒ 根本没有"改类型的迁移"这件事；`todos.test.ts#改类型只换字母` 钉住 |
| 4 | 优先级不参与编号 | 编号只读 `category` + `number` 两格；反向判据 `todos.test.ts#优先级怎么改都不进编号`（连改三档，码一字不动） |
| 5 | 数字超过 4 位时紧凑界面只显后四位 | `TODO_CODE_DIGITS` + `todoCode().label`；卡片与看板两格都只取 `label`，位数规则不在界面里重算（㉖ 那条判据钉"界面里不许出现 TODO_CODE_DIGITS"） |
| 6 | 缩短时必须让用户知道"这不是全码" | PC 悬停 `title`（`todo.codeShortTip` 那句）；读屏的 `aria-label` **永远给全码**；移动端点卡片进详情 —— **详情标题不是紧凑界面，写的就是全码**（规则 7 那一格） |
| 7 | 短码只是视觉，库/同步/引用一律用完整编号 + 内部 id | 线上载荷里只有 `pub number: i64`（完整数字），**没有 `letter` 这一格**（判据直接扫 `protocol.rs`）；所有引用键是 `todo_id` |
| 8 | 多人同时发起不冲突 | 撞号由折叠层确定性收敛：`resolveTodoNumbers` 先按原号分组，组内 `todo_id` 小的保号、其余**让到最大号之后**（`max+1、max+2…`，不级联），是纯函数 ⇒ 各端拿到同一批定义必然算出同一套号，**不需要仲裁帧**；判据 `todos.test.ts#撞号时两端算出同一套号…`（含"顺序无关"）与 `#同一号撞了三个人…` |

**为什么字母坚决不存进库里**（这条如果被"顺手优化"成存字符串，规则 3 就会变成一次数据迁移）：
存了 `R12` 之后，"需求改成缺陷"要改所有已同步的事件、要和老对端争夺同一格、要在折叠里再判一次谁赢 ——
那是把同一件事写成两个事实来源。字母能由类型现推，所以它**只能是显示态**。

**这条不管的事**（别把它读成"号永远不会变"）：只有**撞号的那条**让号，而且让到**最大号之后**——
没撞号的号一个都不动，也不存在"后面的号被一起推走"。这条以前是**级联顺延**（用户 2026-10-27 实测
"别人一建任务，我的 #3 变 #4"），现已改成不级联；`todos.test.ts#别人的新任务到达后，已经显示过的号一个都不漂移`
是这条的反向判据（旧实现下它红）。撞号那两条在各自库里的载荷
仍写着当初分配的号（不改写已同步的事件），但**每一端的显示与引用都用折叠后的那一套号** ⇒ 界面与
口头引用一致；要按号查库请先看折叠结果，主键永远是 `todo_id`（规则 7）。

**清除聊天记录不会把号清零**：高水位是 `settings` 里的 `todo_num:<群>` 那一行，而
`clear_all_data` 那句只删 `key LIKE 'gk:%'` ⇒ 清了记录再建任务照样避开用过的号（规则 2）。
⚠️ 这条判据跑的是**测试里重抄的那段 SQL**（`db::tests::clear_all_data_sql_deletes_and_preserves`），
不是生产函数本身 —— 那是这条用例原有的边界，别把它读成"改了生产 SQL 也会红"。

**没号那一档**：4.31.14 之前对端建的任务载荷里根本没有 `number` ⇒ `todoCode` 返回 null、三处界面
那一格一律留空（看板留的是**占位**，不让标题列左右跳）。宁可什么都不显示，也不按顺序补一个号 ——
补出来的号会随集合变，正是规则 2 要防的形状（`legacy_payload_without_number_still_parses_as_zero`）。

复跑（都在仓库根目录）：`npm test`（`src/utils/todos.test.ts` 里那几条 + `src/utils/designGuards.test.ts`
㉖ + `src/utils/channelState.test.ts` 的"卡片实时状态/编号同源"）·
`cargo test --lib todo_number_tests`（在 `src-tauri/` 下）· `node scripts/check-invariant-hooks.mjs`。

- 钩子：`db::todo_number_tests::numbers_start_at_one_and_increment_within_the_group` `db::todo_number_tests::numbers_are_not_reused_after_messages_are_deleted` `db::todo_number_tests::peer_allocated_numbers_are_avoided` `db::todo_number_tests::legacy_payload_without_number_still_parses_as_zero` `db::tests::clear_all_data_sql_deletes_and_preserves` `src/utils/todos.test.ts#改类型只换字母、数字一字不动` `src/utils/todos.test.ts#优先级怎么改都不进编号` `src/utils/todos.test.ts#超过 4 位只留后四位并标出被缩短` `src/utils/todos.test.ts#撞号时两端算出同一套号` `src/utils/todos.test.ts#同一号撞了三个人` `src/utils/todos.test.ts#别人的新任务到达后，已经显示过的号一个都不漂移` `src/utils/todos.test.ts#实时表给的是当前状态` `src/utils/designGuards.test.ts#群任务编号只有一个家` `src/utils/channelState.test.ts#群任务三处外显同源`

---

## 30. Frontend Self-Consistency

### INV-P30 — 前端派生状态：唯一事实源 + 引用必须命中

**这条为什么单开一节**：§1–§29 讲的是**协议与可靠性**（一条消息在网络里的生死）。
本节讲另一类东西：**同一份语义在多处被实现时，其中一处漏了会怎样**。它们不碰网络，
但同样会让用户看到"界面在说谎"，且**同样会静腐烂** —— 今天三次都是靠审计而非门禁发现的。

2026-10-03 一次只读审计在 `presentation` 域连打三个补丁（Change Budget 判据 3 果然拦下，
理由是 4.18.7→4.18.10 那种"每个补丁都很小、但它们在互相修"的标准犯案形态）。收敛如下：

| # | 规则 | 今天靠什么成立（不是靠谁记得） |
|---|---|---|
| 1 | 同一份语义的每个派生状态**只有一个家** | `markFriendsOnlineFrom` 是 `online` 判定的唯一实现，`useChatStore` 两个调用点都调它（`channelState.test.ts` 钉住"必须恰好 2 处调用"）；`sendToBackend` 是单聊/群聊 invoke 分流的唯一实现（`retrySend.test.ts` 钉住） |
| 2 | 界面引用的 `t()` key 必须在**中英两侧**都存在 | `src/i18n/index.test.ts` 扫全仓 `t("字面量")` 调用点；`t()` 的回落是 `dict[key] ?? key`，所以缺 key 不是报错而是**把裸 key 显示给用户** |
| 3 | 重发**复用**失败那条气泡，不新建第二条 | `send(..., retryOfMsgId)` 原地把 failed 转回 sending；`appendLocalOnly` 把 `tmp-*` 视为只在内存，每次 `loadMessages` 重新追加 ⇒ 不复用就是**永久**两条 |
| 4 | 派生值不许粘住上一轮结果 | `markFriendsOnlineFrom` 每次全量重算（`friendOnline.test.ts` 有"回落成离线"那一条） |
| 5 | 同一份判据不许被抄成两份 | AI_RULES §32；上面三条的护栏都额外钉住"实现搬家时判据跟着搬"（形状断言扫源码，不扫运行时） |

**为什么第 1 条要单独钉"必须恰好 2 处调用"**：只钉"判定含 `linkedIds`"是不够的 ——
有人把某个调用点改回自己算 `online`，那条断言照样绿。**数调用点个数**才关得住第二个家。

**这条不管的事**：后端派生状态的权威口径（如 `friend_is_online` 的三层条件）不在本节 ——
那是 §1–§29 的事。本节只管"前端那一侧不许自己长出第二个家"。

- 钩子：`src/utils/friendOnline.test.ts` `src/utils/retrySend.test.ts` `src/i18n/index.test.ts` `src/utils/channelState.test.ts#链路徽标/在线状态必须实时`

---

### INV-P31 — 表现层交互：可达性、热区、关闭收尾，和"量具先自证"

**这条为什么单开一节**：INV-P30 已经把"同一份语义多处实现"收进一个家；但**交互层**还散着
若干条各自踩过坑、却没人当不变量写的规则（散在 `docs/design-guidelines.md` §11 与
`CHANGELOG.md` §12.6.1 的 N 系列行里）。2026-10-10 原生体验领域 F/G/H 补测时，
`presentation` 域的修补形状提交又一次凑满 Change Budget 判据 3 的窗口（现算：
`node scripts/check-change-budget.mjs` ⇒ 「presentation 3 次」）⇒ 按判据要求收敛到这里。
**同一格第二次触发在 2026-10-24**（聊天界面那一轮把「presentation」连打 4 次修补，判据 3 现算再次报红）：
第 7、8 两条就是那次收敛进来的 —— 那 4 次修补的共同点不是"改动大"，而是**同一类核对没有家**
（按档生效的属性只读了第一档、动效没人在测量那一侧设闸）。表格条数不写在这里：数它＝又一处会漂的抄件。

| # | 规则 | 今天靠什么成立（不是靠谁记得） |
|---|---|---|
| 1 | 靠悬停揭示出来的操作，必须有一条**非悬停**也能用的路径 | 触屏那一半：`.hover-reveal` / `.hover-reveal-op` 定义在 `@media (hover: none)` 内（`style.css:575-582`），`designGuards` ① 扫「用了 `group-hover` / `opacity-0` 却没带兜底类」；键盘那一半**还欠着**（roadmap N19：`hover: hover` 设备上 Tab 到的是隐形元素），当前替代入口是消息右键菜单 `ContextMenu.vue`（自带完整键盘模型） |
| 2 | 小尺寸可交互元素必须有热区扩展，且**必须知道这把尺子量不到哪一半** | `designGuards` ⑧ `findSmallTapTargets`（量程 2026-10-10 起含 `h-4`/`w-4`）+ 真实树那条「`src` 下所有小尺寸可交互元素都带 `tap-safe`」恒绿。⚠️ `.tap-safe` 是 `inset: -8px 0` —— **只撑垂直方向**，横向热区仍等于可见盒；16px 那颗加完也只有 32px 高，够不着 HIG 的 44pt |
| 3 | 「关闭之后」有两个必须同时成立的终态：**DOM 撤净** + **焦点还给触发它的那个元素**，而且只有 `BaseModal` 这一个家 | 26 个调用方共用这一个外壳 ⇒ 时机只能是 `@after-leave`（早一步 `Dialog` 还挂着，Headless UI 的 FocusSentinel 会把焦点抢回弹窗内），且只在 `activeElement` 真落到 `body` 时才 `focus({ preventScroll: true })`（不还焦点 = 键盘用户 Tab 序列从头开始；顺手滚页 = 违反约束 7）。判据：`node scripts/check-ui-runtime.mjs --only=overlay` 共 32 条，其中三条钉 Esc / ✕ / 生产形状宿主 |
| 4 | 判「关掉之后还剩没剩」之前，**量具必须先自证被测的那件事确实在发生**，并且**自证里不许有被吞掉的输入** | `scripts/check-ui-runtime.mjs` 的 `boot()` 里那条「量具在出帧」（泵 6 次 `captureScreenshot` 这段时间 rAF ≥ 2 次 ⇒ 这一条红是**量具红不是产品红**）+ 所有"关掉之后"的读数统一走 `readAfterClose()`；`perf/latency.mjs` 用同一套路（出帧自证 + 100 ms 长任务灵敏度对照，两条都过才报数）。根因写死在这：`--headless=new` 的页面 `visibilityState=hidden`、静止不出帧，而 Headless UI 的过渡收尾靠两层 `requestAnimationFrame` ⇒ 不泵帧就永远看见"还剩一层"（roadmap N13 就是这么被证伪的）。**这台量具自己坏过的五种形状（2026-10-10 记，都在"自证"这一侧；完整清单在 `perf/README.md`）**：① 泵帧的 `captureScreenshot` 被 `catch` 掉不计数 ⇒ "泵了 6 次"其实是"一次都没泵成"，于是自证那条红得莫名其妙 —— **吞掉自己判据的输入 = 造假红，与吞掉产品缺陷同罪**，所以失败次数必须一起打印；② 用**一次性** `rafPing` 去证明"这段时间在出帧" ⇒ 没人排队 rAF 时差值恒 0，把"没人排队"误报成"页面冻住"，所以计数器必须是**持续的**且 `frameStart` 清零、`frameStop` 直接返回窗口内帧数；③ **读时机读晚了** —— 过渡类名只在过渡期间挂着，落定之后去读计算时长会读回 `0s`，于是把**生效的仿真判成空转**（这一条连着红了两轮，最后撤的是判据的读法而不是产品）；④ **自证的期望值凭想象写死** —— 同日 E 组第一版把落点建在面板上、断"普通档 ≥1ms"，而落定态的普通档本来就是 `0s` ⇒ 红的是我编的那条规矩。出口不是放宽阈值，是换一个**恒被系统偏好作用到的节点**当落点（`body` 上那条 `!important` 两用都能现读到差），并把这台量具读不到的那一半**降级成打印读数** —— 别把量具的形状升级成产品判据。⑤ **收尾屏障只装在一个段里** —— 2026-10-24 实测：`overlay` 那段早就按“不泵帧就读到停在中途的壳”这套走，但 `todopick` 那段“关掉之后”是裸 `sleep(200)` 读数 ⇒ 同一棵树上隔离跑（机器空）绿、全量跑（机器忙）红，看着像产品偶发不收起。先把产品排掉：`TodoPickField.pick()` 是先 `open=false` 再 emit，而 emit 已被读到 ⇒ 关闭这一步确实发生了。修法不是放宽阈值，是把那道泵帧屏障从段内私有升成共用的一个家（`pumpFrames`），“关掉之后”的读数一律吃泵帧后那份，且“只等不泵／泵帧后”**两份都打印**、截图失败次数一起打。它不构成放宽：屏障只能给收尾时间，永远不关的东西泵十帧仍在那儿。反向自证在同一段里现成 —— `menu()` 这趟既报了 present=true（菜单开着那两格）又报了 present=false（收起这格），两向都有读数，不是恒真判据。 教训与②③同形：**探针报"某样东西不存在"之前，先证"我读的那一刻它本该在"**；而"它本该有的值"要来自实读，不来自我对实现的想象 |
| 5 | 凡靠 CSS 表达的东西，核对要读**编译产物**，读 `src/style.css` 不足以证明它生效 | 已核过的一例：`prefers-reduced-motion` 在 `dist/assets/boot-*.css` 里就一条全局块（`*,*:before,*:after` 三个时长压到 `.01ms`），且该产物 mtime 晚于最后一次 `src/style.css` 提交 ⇒ 才敢写"生效"。历史代价见 `design-guidelines.md` §11.6（N7 那格"写了没生效"就是只读了源码） |
| 6 | 表现层改动**不许改业务语义**：不许用动画掩盖失败、不许为动效碰状态机 | 这是总指令约束 5/6/7 在 UI 层的落地口径。可执行的那一半：这一类改动只许落在 UI 层文件（组件 / `style.css` / 探针），且**必须附一次反向对照**（摘掉改动 ⇒ 恰好对应那几条判据红），没有对照就不许写"已修" |
| 7 | 凡**按明暗档分别生效**的属性，契约行与真实渲染都必须**逐档各读一次**，且每档读那一档自己解析出来的值 —— 不许复用亮档那一份，也不许从 class 串里"取第一个 token" | 两半各有家：`src/utils/tokenContrast.ts` 的契约表 + `tokenContrast.test.ts`（暗档＝亮档合并 `.dark` 后重解析，`unresolved` 必须为 0）；`scripts/check-ui-runtime.mjs` 的 msgovf 段挂**真禁用按钮**读回计算样式，与契约行逐档对账（含"切档真的生效"与"跑完回到进页面那一档"两格）。这一条防的两种形状都实测过：① 契约只取第一个填充 token ⇒ `dark:bg-[…]` 那半**根本没被读**，暗色换成别的档两面都看不见；② 切档写成 `s.dark = true`（它是 computed，赋值不报错也不生效）⇒ 14 格读数全等却全绿。非空转凭据：给 `PrimaryBtn` 追加一发 `dark:bg-[var(--gosslan-primary-hover)]` ⇒ 运行时 **66/67 只红暗档那一格**、node 侧 **19/19 照旧绿** —— 同一棵树同一次漂移，只有"逐档"这一半看得见它 |
| 8 | 动效**不许参与虚拟列表的高度测量与滚动锚**：入场只碰 `transform`/`opacity`，"要不要播"的资格由**当下事实**现算，不缓存成旧状态 | 家分三处：`check-ui-runtime.mjs` 的 vlist 段（含 prepend 20 条后同一 key 仍留在视口同一位置那格）；msgovf 段的动效属性扫描（消息区里被动画到的属性只许 `transform`/`opacity`）＋"行盒等高"那一格（证明入场没把行高撑开）；资格判定收进零依赖模块并带真值表。这一条防的是"用动画位置/尺寸做入场"——那会改测量结果，症状是滚动跳动而不是编译错误 |

**为什么第 2 条要把"尺子买不到哪一半"写进不变量**：只钉「必须有 `tap-safe`」会让人以为
44pt 已经达标 —— 实测这把尺子的量程当初只到 `h-5..h-8`（16px 整档看不见），且它撑的是
垂直方向。**量具的能力边界和被量对象一起写，才不会把"守卫生了绿"读成"体验过了"**。

**这条不管的事**：具体某个组件该不该用悬停揭示（那是产品决定，例：消息行的表情入口在桌面
靠悬停是用户 2026-09-30 明确要的，见 `MessageItem.vue:971-977`，本条不许反过来改它）；
安全区底部内距的逐页布局（roadmap N16，静态守面已落地、真机避让仍未测）、WebView 版本兼容（N18）—— 那些格子还没走完，
不是不变量。本条的文字口径（悬停不是唯一入口、减少动效那几节）在 design-guidelines §11.6 / §11.9，
那是**给人读的散文，不是可跑钩子** ⇒ 不写进下面那一行（`check-invariant-hooks.mjs` 只认
::/test.ts/scripts/guards:/e2e:/smoke:/NONE 六种形态，文档路径会被判成"绑了个不会跑的东西"）。

- 钩子：`src/utils/designGuards.test.ts`（① 悬停揭示兜底、⑧ 小尺寸热区）`src/utils/tokenContrast.test.ts`（第 7 条的契约那一半：明暗各自重解析）`scripts/check-ui-runtime.mjs`（overlay 段、caption 段层级与命中、msgovf 段的逐档绑定与动效属性扫描、vlist 段的测量与滚动锚）

---

# 27. Required Test Matrix

核心消息功能至少覆盖：

| Scenario | Expected |
|---|---|
| Direct | 1 message |
| Gossip | 1 message |
| Direct + Gossip | 1 message |
| Duplicate | 1 DB row |
| ACK lost | Outbox remains |
| TCP half-open | Outbox remains |
| Peer offline | Outbox remains |
| Reconnect | Message delivered |
| App restart | Outbox recovered |
| Receiver restart | Duplicate safe |
| Key missing | Visible failure |
| Key changed | Security-relevant handling |
| Gossip TTL exhausted | Stop forwarding |
| Big file + chat burst | Chat delivered promptly |
| File chunk order | Chunk N before Done |
| Group clear boundary | seq <= boundary blocked |
| Clock skew | Ordering/read state unaffected |
| BLE chunk budget（两侧） | `peripheral` 与 `central` 推出同一个数（INV-P23） |
| 收到未知 type 的帧（INV-P24） | 忽略 + 记日志，**链路保持**、其它消息照常 |
| 老版本对端 + 新帧能力 | 发送方按对端版本门控 ⇒ 退回旧行为，不产生无法解析的帧 |
| 对端版本更高 | 界面给出可解释状态，不是错误弹窗/裸 JSON/永久转圈 |
| 老端 Hello（不带版本字段） | 照常建链；面板/日志显示「未声明」，不猜成版本 1 |
| 晚到的失败判定落在已 done 的传输行（INV-P26） | 状态/进度/路径三样都不许变，且不发 `file-failed` |
| 同一 transfer_id 的新一轮续传落在 failed 行（INV-P26 反向） | 必须能改回 active，否则断点续传停在旧终态 |
| 锁内 emit（INV-P25） | `check-lock-scope.mjs` 扫全部取锁点为 0；判不出作用域的那一处**直接红**，不算通过 |
| 持 db 守卫时调用内部又取 db 锁的 helper（INV-P25 第四类） | 同一判据扫全仓为 0；未修的那棵树（HEAD `3d4bd02`）**判红并点名两处**；`drop(dbc);` 后再调用则放过（夹具一正一反） |
| 会话开着但用户没在看时收到 @（INV-P27） | 「有人@我」红点**必须亮**；同时**不许**判已读（两条判的是同一份口径） |
| 会话开着且真在看时收到 @（INV-P27 反向） | 红点**不许亮** —— 这条存在的唯一意义是让"顺手把抑制整条放开"变红 |
| 老对端整份重建载荷、没带新增的三格（INV-P24） | 前后端都**沿用这条记录已知的值**；显式带了的照常覆盖（钉两个家：`carryAbsentTodoFields` 与 `latest_todo_def`） |
| 一份更新把固定编号写成 0（INV-P24 反向） | 编号**不许被任何更新抹掉** —— 只认创建那一条说过的号；这条存在的意义是让"顺手把 def 里的号发回去"变红 |
| 对端下线的接收收尾（INV-P28） | 群侧与单聊侧都必须"判据与摘表同一次持锁"，收尾只吃已摘出的那一份 ⇒ 摘取动作走 `take_*` 那一族 |
| 把它改回「锁内 collect 出 id ⇒ 锁外逐个收尾」（INV-P28 反向） | 群侧与单聊侧那两条形状判据**各红自己那一条**；只红一边＝另一个面又被漏掉，那正是本条要防的形状 |
| 两人同时发起群任务、各自分到同一个号（INV-P29） | 折叠后每一端都必须给出**互不相同且只增**的号（小的保号、其余顺延），且把定义换个顺序喂进来结果一致；卡片/看板/详情三处显示的是同一套号 |
| 把编号改成「按当前显示顺序数 1..N」或把字母写进载荷（INV-P29 反向） | `designGuards` ㉖ 与 `channelState` 那条外显同源判据**各红自己那一条**⇒ 位置序号不能当编号、字母只能是显示态 |
| 前端某个调用点改回自己算 `online`（INV-P30 反向） | `channelState` 那条"必须恰好 2 处调用"计数判据变红 ⇒ 第二个家不许长出来 |
| 某处 `t()` 引用了中英两侧都不存在的 key（INV-P30 反向） | `i18n/index.test.ts` 点名 `xx 缺 key（文件:行）` ⇒ 裸 key 上屏在合入前就被拦 |
| 把重发改回「新建一条乐观记录」（INV-P30 反向） | `retrySend.test.ts` 三条判据变红（形状断言 + 调用点计数 + 后端前提对账）⇒ 失败那条永远删不掉，两条一样的文字 |
| 把某处悬停揭示的兜底类摘掉，或把 16px 的可交互元素写成不带 `tap-safe`（INV-P31 反向） | `designGuards` ① / ⑧ **各红自己那一条**；真实树那条「所有小尺寸可交互元素都带 `tap-safe`」变红 ⇒ 尺子量程放宽之后不再空转（2026-10-10 实测：摘掉 `tap-safe` ⇒ 122 pass / 1 fail，红的恰好是这一条） |
| 弹窗关完之后不还焦点，或把「关掉之后还剩没剩」的判定挪到不泵帧的读法上（INV-P31 反向） | overlay 段那三条焦点判据变红（摘掉 `@after-leave` 实测 29/32）；而「量具在出帧」那条会先把不泵帧的读法判成**量具红** ⇒ 不会再出现第二次把冻结页面读成产品缺陷 |
| 一台机器上第二次启动应用（正常使用，INV-P32） | 第二个进程**不许**建窗、**不许**起第二份后台，只能把已经开着的那扇主窗叫到前台（出口判定 `allow_second_instance_launch` ⇒ 动作 `show_main_window`）；同一条链路上同一条好友申请不许被两边各弹一次 |
| 显式声明多开（开发/测试那一臂，INV-P32 反向之一） | 带 `GOSSLAN_INSTANCE` 或 `GOSSLAN_AUTOSTART=1` ⇒ 放行第二实例；把判定改宽成"恒放行"或去掉显式声明这一格 ⇒ 真值表那条判据红（`tests::second_instance_exit_is_only_the_dev_multi_open` 双向钉：无变量⇒拦 / 带变量⇒放行 / `AUTOSTART` 非 `1` 不算放行） |
| 把注册处的出口判定丢掉、或整个删掉单实例注册（INV-P32 反向之二） | `guards:第二次启动` 那条注入（把 `if !allow_second_instance_launch(..)` 换成 `if false {`）红在"守卫必须走那个纯函数出口判定"上；`tests::second_launch_focuses_the_running_app_instead_of_duplicating_it` 红在它其中一格断言"注册处必须调 `crate::tray::show_main_window(`" |
| 把注册处的 `cfg` 改成含移动端（INV-P32 反向之三） | 依赖解析阶段就断（上游没有 android/ios 那条 target，不是静默）；同一条判据还钉"注册处那串 `cfg` 字面量恰好是三家桌面"。⚠️ 已知不足：**只把 `Cargo.toml` 那一节的平台清单改宽**今天不会红（判据只要求"这条依赖存在"），一致性靠注释 + 移动端构建 —— 见 INV-P32 规则 3 |
| dev 构建与已安装那份同时开着（INV-P32 的边界，不是判据） | 今天**仍是两个进程** —— 插件按"同一个可执行文件/应用标识"分组，不同 bundle 之间不去重；正常使用遇不到，双实例调试与真机验证会照原样出现，别把本条读成已解决 |
| 同一条好友申请在同一进程里到达第二次（INV-P33） | 只有第一次弹系统通知；第二次照发 `friend-request` 事件 + 一行「重复的好友申请（已忽略通知）」日志，**不弹通知** |
| 同一条好友同意在同一进程里到达第二次（INV-P33） | 只有"从不是好友变成好友"那一次弹；第二次 `was_friend=true` ⇒ 不弹，`friend-accepted` 事件照常发 |
| 把首次判定硬编码（`friend_request_arrival_decision(true)`）或写反成 `is_some`（INV-P33 反向） | `tests::every_friend_request_path_notifies_only_on_first_sighting` 红，且 `guards:好友申请的通知只在第一次到达时弹` 那条注入把同一份判据再红一次；把 `if was_friend` 门控摘掉 ⇒ 同意那一支的形状断言红 |
| 接收端**重启后**又收到同一条申请（INV-P33 的边界，不是判据） | **2026-10-31 起不再弹**：申请已落库（A4，`put_friend_request` / `list_friend_requests`），启动时 `restore_pending_requests`（`lib.rs:384`）把它端回内存表 ⇒ 去重判据「本机是否已握着这条」看得到 prior ⇒ 走 `SilentRefresh`。原文那句「只活在内存里（库里没有那张表）」已过期。**库里没有那一行时仍会弹**（清过数据 / 首次到达），那是对的 |
| 大文件的 GB 级慢活跑在哪条线程上（INV-P34） | 登记在册的十二处（单聊收尾、群收尾、续传前缀校验、中继发送前整份哈希、中继重组含完成片 fsync、中继接收整份校验、中继落盘、另存为整文件复制、收藏整文件复制、待办图整图哈希、清除数据的整树删除、群台账一次性补账的整文件哈希）必须整体在**阻塞线程池**里跑 ⇒ 传输期间开设置窗 / 拖窗口照常。本条不承诺"传得更快"，只承诺"不钉住 tokio worker"（同一个 runtime 上还排着所有 `#[tauri::command(async)]`） |
| 把其中任意一处写回成就地调用（INV-P34 反向之一） | 对应那条具名判据红：`tests::receive_finalize_slow_work_happens_outside_the_receiver_lock` / `tests::group_receive_finalize_slow_work_runs_off_the_async_worker` / `tests::resume_prefix_hash_runs_off_the_async_worker` |
| 把 `spawn_blocking` 交出去但把线程池的 `Err` 伪装成 `Ok`（INV-P34 反向之二） | `tests::resume_prefix_hash_runs_off_the_async_worker` 红在"结果必须在续传臂内被接住"那一格 —— 假装成功会**回 Accept 却没注册接收器**，整单静默死掉 |
| 把被交出去的那份活儿删掉（INV-P34 反向之三，最短的消红路径） | 同一批判据的反面那格红（收尾三件慢活 / 逐块喂校验器必须还在原函数里）；挪走 ≠ 删掉 |
| 中继链上那四格慢活（4.40.4 起为判据，不再是边界） | 四格各钉"包进池子 + 紧跟 `.await` + 旧写法没回来"，由 `tests::relay_file_lifecycle_slow_work_runs_off_the_async_worker` 逐格点名；`tests::whole_file_slow_work_never_runs_on_an_async_worker` 再把全仓的**家清单**钉成登记的那几册 |
| 新增一处慢活却没包（INV-P34 分母正向） | 分母那条红：现算处数与登记不符 ⇒ 逼作者二选一（搬进池子 / 登记并说明），不许默默多一格 |
| 包了 `spawn_blocking` 但把 JoinHandle 丢了（INV-P34 分母的**盲区**，不是判据） | 分母那条**看不见**（它只判"这活不在 worker 上"），只有按格点名的那条红 —— 变异实测过：点守卫红、分母仍绿。这一格留在账上，别把分母读成"什么都管" |

---

### INV-P32 — 一台机器上正常使用只许有一个实例（多开只在测试里）

**这条为什么单开一节**（用户 2026-10-14 原话）：「正常使用的时候一般就只能有一个实例；
点 Windows 的通知不许产生新的实例，而是把已经打开的那个回显出来；
其它操作也不许产生实例 —— 但测试的时候可以有多实例去测功能」。
起因不是理论问题：他真机看到"点了加好友弹窗又弹出另一个聊天主框、等于同时开了两个程序"。
逐行核对的结论是**一个进程内造不出第二个主框**（`main` 只来自 `tauri.conf.json` 那一份声明，
`WebviewWindowBuilder` 只有 `commands/logs.rs` 五处辅助窗在用，前端 0 处 `new WebviewWindow`）
⇒ 看到两扇主框只能是**两个进程**。两个进程各自持有：一份主窗、一枚托盘图标、
一个数据库句柄、一份 mesh 身份 —— 于是同一条好友申请会被两边各弹一次通知，
"弹窗很多个"与"两个程序"其实是同一个根的两截。

| # | 规则 | 今天靠什么成立（不是靠谁记得） |
|---|---|---|
| 1 | 第二个进程不许建窗、不许起第二份后台，只能把已有的主窗叫到前台 | 单实例插件注册在 `lib.rs`；`tests::second_launch_focuses_the_running_app_instead_of_duplicating_it` 钉"注册处必须调 `show_main_window`"，`guards:第二次启动` 那一条注入钉"不许绕过出口判定" |
| 2 | 多开只允许出现在开发/测试里，且必须显式声明 | 出口是一个纯函数 `allow_second_instance_launch`，只认 `GOSSLAN_INSTANCE` / `GOSSLAN_AUTOSTART=1`；真值表判据 `tests::second_instance_exit_is_only_the_dev_multi_open` 双向钉（无变量⇒拦 / 带变量⇒放行 / `AUTOSTART` 非 `1` 不算放行） |
| 3 | 这条守卫不许顺手把移动端构建弄坏 | 注册处（`allow_second_instance_launch` 那个判定块，在 `lib.rs`）带 `#[cfg(all(desktop, any(target_os = "macos", windows, target_os = "linux")))]`，依赖声明在 `Cargo.toml` 的 `[target.'cfg(any(target_os = "macos", windows, target_os = "linux"))'.dependencies]` 那一节。⚠️ **这条判据今天钉的是两件事**：注册处那串 `cfg` 字面量恰好是这三家桌面 + `Cargo.toml` 里**有**这条依赖；它**不**逐字比对两边清单是否同构 ⇒ 只把依赖那一节的平台清单改宽，这条判据不会红（"必须同一组"今天是写在 Cargo.toml 注释与注册处上方的警告里）。真会把宽改判红的是移动端编译门禁那一腿（上游只支持这三家桌面） |

**边界（如实写下，别当成已解决）**：插件按"同一个可执行文件/应用标识"分组，
所以**不同 bundle 之间不去重** —— 同时跑 dev 构建与已安装的那份，仍然是两个进程。
正常使用不会遇到（用户只有一个 .app / 一个安装包），但双实例调试与真机验证时如果两边都开着，
症状会照原样出现。这一格要么由负责人决定"按 app identifier 也互斥"，要么留作已知边界。

- 钩子：`tests::second_launch_focuses_the_running_app_instead_of_duplicating_it` `tests::second_instance_exit_is_only_the_dev_multi_open` `guards:第二次启动`
- 反向：把注册处的出口判定改宽成恒放行 ⇒ 真值表那条红；把注册整个删掉或改成无条件 ⇒
  `guards:第二次启动` 那条注入红在"守卫必须走那个纯函数出口判定"上；
  把 `cfg` 改成含移动端 ⇒ 依赖解析阶段就断（不是静默）。

---

### INV-P33 — 重复到达的好友申请 / 好友同意，同一进程内不许重复弹系统通知

**这条为什么单开一节**（用户 2026-10-14 真机原话）：「群内加好友就会弹出很多个……多条连续加好友的
弹窗也有问题」。它当时是被当成"界面 bug"报上来的，实际是**幂等判据缺失**：
好友申请与同意回执都是**没有 ACK 的定向帧**，发送方会在每次建链补全与每轮心跳时补发，
而每份补发必须是**新的 `message_id`** 的信封（复用旧 id 会被对端两层去重直接丢弃 ——
那正是"丢了没人知道"的前提）。于是接收侧的两层帧去重
（`MeshRouter::on_receive(frame_id)` + `GossipEngine::is_new(message_id)`）**结构上看不见"重复"**，
每一份补发都被当成第一次 ⇒ 各弹一条系统通知。

**所以幂等只能判在"本机是否已经握着这一条"上，判在帧 id 上是判不住的** —— 这是本条的核心，
也是它和 INV-P02（同一消息不得因传输路径变化变成两条）不重合的地方：P02 管"业务身份"，
本条管"同一业务身份第二次到达时，用户侧的副作用该不该再来一次"。

| # | 规则 | 今天靠什么成立（去重键与通知边界，逐个指到实物） |
|---|---|---|
| 1 | 申请：系统通知只许由"本机第一次握着这条申请"点亮 | 键 = `pending_requests.insert(from)` 返回的**旧值**（`network/transport/handshake.rs:364`，`None`=第一次）；判定经纯函数出口 `friend_request_arrival_decision`（`:339`，调用点 `:374`）；通知只在 `Notify` 那一支（`:387` 的 `show_click_if_enabled`）。直连与跨跳两个到达点共用这一个家（`network/transport/handle_identity.rs:188` / `network/transport/gossip.rs:501`） |
| 2 | 同意：系统通知只许由"这一次真的从不是好友变成好友"点亮 | 键 = **持久**好友表：`db::get_friend(..).is_some()` 在 `add_friend` **之前**取值（`network/transport/handshake.rs:292`–`301` 的 `was_friend`），门控在 `:307`，通知在 `:314`；两个到达点同样共用这一个家（`network/transport/handle_identity.rs:210` / `network/transport/gossip.rs:523`） |
| 3 | 首次判定不许硬编码、不许写反 | 判据的输入只许是 `insert` 的返回值。把 `prior.is_none()` 写成恒 `true` ⇒ 回到刷屏；写成 `is_some` ⇒ 变成"首次不弹、重复才弹"，两种都静默 ⇒ `tests::every_friend_request_path_notifies_only_on_first_sighting` 认这两种形状（它同时数调用点：两个到达点只许有一个家、通知只许有一个发起点） |
| 4 | 频率那一半在**发送侧**：补发必须有最小间隔 | `friend_request_flush_decision`（`network/transport/handshake.rs:443`）+ 调用处的 `const MIN_INTERVAL_MS: i64 = 30_000;`（`:468`），挂在建链与每轮心跳（`network/transport/handle_identity.rs:98`、`:136`）。接收侧门控挡得住刷屏，挡不住"一条没人应答的申请每 5 秒向整个网洪泛一份新信封" ⇒ 两半都要，只做接收侧仍会把 BLE 链路刷满 |
| 5 | `emit` 每次都发**不算违反本条** | 事件是"请界面重拉一次"的幂等信号，不是用户可见的通知；漏发会让"首次那个 emit 恰好没被界面收到"时列表永不刷新（`network/transport/handshake.rs:304`–`306`、`:371`–`372`）。本条只约束**系统通知**那一路（`notifications.rs` 的 `show_if_enabled` / `show_click_if_enabled`，两者都已带后端开关与错误可见） |
| 6 | 已经是好友的人再发申请，不许落到"通知"那一支 | `apply_friend_request` 进门先走 `auto_accept_if_already_friend`（`network/transport/handshake.rs:361`）⇒ 关系直接收敛成同意，不插 pending、不弹"请求添加你为好友" |

**边界（如实写下，别当成已解决 —— 这一格是本条现在唯一不成立的地方）**：
规则 1 的键是**内存态**。`pending_requests` 是 `Mutex<HashMap>`（`state.rs:1076`，构造处 `state.rs:1472`
给的是空表），而库里**没有对应的表**（`CREATE TABLE` 清单里既没有 `friend_requests` 也没有
`pending_requests` —— 可复跑：`grep -rn "CREATE TABLE" src-tauri/src --include="*.rs"`）。
发送侧那份登记同样只在内存里（`state.rs:1102`）。于是：

- **接收端重启**后内存表是空的，而只要发送端没重启、它对那条申请仍在补发 ⇒
  同一条申请会被判成"第一次见到"，**再弹一次通知**。
- 同意那一支**没有**这个问题：它的键在 `friends` 表里，重启还在。

⇒ 所以本条的可信范围只到**同一进程生命周期内**；把它写成跨重启的不变量就是假话。
今天它造成的实际体感有限（重启后「新的朋友」列表本身也是空的 —— `get_pending_requests` 读的就是
那份内存 ⇒ 通知与界面口径一致，不是"已经处理完又弹一条"），但"重复通知"确实在跨重启这一维复发。
要收口只有两条路：把申请持久化（连带迁移与旧库补列），或按申请人 id 记一条持久的"已通知过"痕迹。
**两者都属应用码改动，本轮按边界没动**，留待负责人拍板。
另：两个进程各弹一次是 INV-P32 那条边界（不同 bundle 之间不去重）的下游症状，不在这里重复记。

- 钩子：`tests::every_friend_request_path_notifies_only_on_first_sighting` `tests::every_friend_accept_path_forgets_the_pending_request` `network::transport::tests::friend_request_arrival_notifies_only_the_first_time` `network::transport::tests::pending_friend_request_reflush_is_spaced_not_per_heartbeat` `guards:好友申请的通知只在第一次到达时弹` `guards:待发好友申请的补发必须有间隔` `guards:两条 FriendAccept 路径走同一个家`
- 反向：把 `friend_request_arrival_decision(prior.is_none())` 改成恒 `true` ⇒ 具名用例红，
  `guards:好友申请的通知只在第一次到达时弹` 那条注入再把同一份判据红一次（改坏即 FAIL、恢复即 PASS）；
  把 `const MIN_INTERVAL_MS` 改成 `0` ⇒ `guards:待发好友申请的补发必须有间隔` 红在"间隔"那一格；
  把 `if was_friend` 的门控摘掉 ⇒ `tests::every_friend_accept_path_forgets_the_pending_request`
  里那格 `was_friend` + `show_if_enabled` 的形状断言红。
  ⚠️ **本条判据的已知不足**：同意那一支今天**只有形状断言，没有专属注入 Case**
  （`guards:两条 FriendAccept 路径走同一个家` 的注入打的是"少一条消费者"与"家里不清 pending"，
  都不碰 `was_friend` 门控）⇒ 摘掉门控在本地单测会红，但注入层没有独立一条证明它会红。

---

### INV-P34a — 一次系统调用级的元数据查询**不是**慢活（余量预检可以留在 async 路径）

**这条为什么单开**：INV-P34 管的是"GB 级慢活"（整份哈希、整份 fsync、整份复制）——
那些的耗时随文件大小线性长，放在 async 路径上会把 tokio worker 钉死。2026-10-27 的
接收前**卷余量预检**（`storage/disk_space.rs`）要问一句"这个卷还装不装得下这一单"，
它在 `admit_inbound` 里，而 `admit_inbound` 被 async 路径同步调用
（`network/file/receive.rs`、`network/transport/{group_file,relay_file}.rs` 四条入口共用）。

**口径（判据的事实依据，不是推测）**：那一次查询是**一次系统调用**
（unix `statvfs` / Windows `GetDiskFreeSpaceExW`），量级是**微秒**，
**不读文件内容、不做整份哈希、不 fsync、不随文件大小增长** ⇒ 不属于 INV-P34 管的
"GB 级慢活"。它留在 async 路径上是安全的。

⚠️ **反过来读这条才是重点**：如果哪天余量查询变成"遍历目录统计占用"或"读配额文件"，
它就**立刻**变成慢活，必须搬进阻塞线程池并登记进 INV-P34 的家清单。
判据（`tests::inbound_space_preflight_tests::inbound_admission_preflights_the_disk_space_with_the_right_folding`）
钉住"预检调用的是 `verdict_for(`（一次系统调用）"，而不是任何目录遍历。

**边界（如实写下，别当成已解决）**：本条只回答"允许留在 async 路径"，**不回答**
"预检准不准"——余量是 TOCTOU（查完到写之间会变），所以写失败兜底
（保留 `.part` + 台账 failed + 回 `Ack(false)`）必须原样保留，那才是最终防线。
另：Windows 那一半在本机**编不出来**（`#[cfg(target_os = "windows")]`），
只有 Windows CI 会验；本仓为此把"卷根解析"抽成**不依赖 Windows API 的纯函数**
（`volume_root_of`），让 mac 上的单测也能钉住它（2026-10-27 落地时实测抓到过一次真缺陷：
`C:\` 被截成 `C:`，而 `GetDiskFreeSpaceExW` 只认 `C:\` ⇒ 预检恒放行、形同没有）。

- 钩子：`tests::inbound_space_preflight_tests::inbound_admission_preflights_the_disk_space_with_the_right_folding` `storage::disk_space::tests::space_verdict_folds_headroom_into_the_decision` `storage::disk_space::tests::volume_root_is_parsed_for_drive_and_unc_paths` `storage::disk_space::tests::available_bytes_is_readable_for_a_real_dir`
- 反向：把预检从 `admit_inbound` 里删掉 ⇒ 钩子第一条红；把「读不到 ⇒ 放行」拆成
  独立分支（`Unknown => return Err(..)`）⇒ 同一条红（**误拒的代价远大于误放**：
  权限受限的目录会永远收不下文件）；把水位从折叠里去掉（`available >= needed`）
  ⇒ `space_verdict_folds_headroom_into_the_decision` 红（写满之后连 `.part` 都删不掉）；
  把卷根解析改成 `C:`（少尾反斜杠）⇒ `volume_root_is_parsed_for_drive_and_unc_paths` 红；
  把「定位不到卷 ⇒ 放行」那条改成「定位不到也拒绝」⇒ `available_bytes_is_none_when_the_volume_cannot_be_located` 红。

### INV-P34 — 文件生命周期的 GB 级慢活只许在阻塞线程池里跑（不许钉住 tokio worker）

**这条为什么单开一节**：它不是从理论来的，是从**同一个根因被修了三次、第四次一次收四家**来的 ——
4.39.3 收单聊收尾、4.40.1 收群收尾、4.40.3 收续传前缀校验，每一次都是有人重新发现"还有一个家"；
4.40.4 不再一家一家追，而是把中继链上剩下的四家一次搬完，并加一条**按形状扫全仓**的分母判据。
负责人报的原始现象是「发送或接收图片、大文件时，接收端界面卡死或部分功能失效」（问题 A）。
它的后半根本不在前端：本应用只有**一个 tokio runtime**，`#[tauri::command(async)]` 的开窗命令
与网络任务排在同一个调度池里 ⇒ 一段 GB 级的 SHA-256 / `sync_all()` / `rename` 在 async 路径上
跑多久，界面就"点了没窗"多久。这种失败**瞬时、自愈、无日志**，是最难归因的一类，
而 2026-10-14 那条真机记录（3.x GB 收尾期间 Windows 窗口操作全失灵）已经把它钉成了事实。

| # | 规则 | 今天靠什么成立（逐个指到实物） |
|---|---|---|
| 1 | 登记在册的十二处慢活必须**整体**交给阻塞线程池，不许留在 async 路径上 | 单聊收尾 `finish_receiver_into` 与群收尾 `finish_group_receive_into` 由 `tests::receive_finalize_slow_work_happens_outside_the_receiver_lock`、`tests::group_receive_finalize_slow_work_runs_off_the_async_worker` 钉；续传前缀校验 `file::resume_receive` 由 `tests::resume_prefix_hash_runs_off_the_async_worker` 钉（调用点在 `network/transport/handle_file.rs` 的 `from_bytes > 0` 那一臂）；中继链那四格由 `tests::relay_file_lifecycle_slow_work_runs_off_the_async_worker` 一格一条钉（发送前哈希、完成片 fsync、整份校验、落盘）；4.40.5 又收三格：另存为 `commands::copy_file`、收藏 `commands::add_favorite`、待办图元数据 `commands::todo_image_meta` —— 它们原先是**同步 fn 挂 `#[tauri::command(async)]`**，曾被判成'已在池外'（见下面那条更正），现由分母判据按形状盯着；4.40.6 收第十一格 —— 设置里「清除数据」对 `cache_dir`/`downloads_dir`/`favorites_dir` 的整树删除（`commands/favorites.rs` 的 `clear_all_data` 下半段，抽成同步 helper `clear_dir_contents` 后由 `spawn_blocking` 驱动）。**同一函数里上半段的库删除早就是分批 + yield_now 的**（那段注释记着负责人实测「点清除数据→设置窗口卡死」），下半段却就地做 —— 同一条根因在同一个函数里被修了一次、留了一次。4.40.9 登记**第十二格**（它不是「复发」，是新写的活落笔就在池里）：群台账一次性补账的整份哈希 `network/file/ledger_backfill.rs::run_group_ledger_backfill` 由 `network::file::gfile_ledger_backfill_tests::group_ledger_backfill_hashes_off_the_async_worker` 按格钉三件事 —— 哈希那一处在 `spawn_blocking` 闭包里、闭包外紧跟 `.await`、且**全册只有这一处**整文件哈希（钉处数是为了拦「把这处搬去握着 `state.db` 锁算」那种新形状：GB 级哈希握着库锁几秒 = 消息收发和所有读库命令一起挨饿）。同一条用例还钉了那三张表的 `tx.commit()` —— 补账写的正是与 4.40.8 同一组台账，而这一轮是新写的那份**当场被这条判据抓红**（正向用例第一次跑就报「recipient 仍是 sending」，改法与群收尾那一格同一句） |
| 2 | 判据要按**位置**钉，只数出现次数不算钉住 | 第三条判据同时断言"交出点在续传臂的起点与 `else` 臂之间"——把那一行整体挪出循环/挪到别的臂，出现次数一点不变（4.40.2 那条"现取 socket"的判据就是这么被抓出半空的） |
| 3 | 交出执行上下文**不等于**可以丢掉那份活儿 | 被交出去的那一段必须还在原地做完整的事（收尾的校验 + fsync + rename；续传的**逐块**喂校验器）。把哈希换成空的是最短的"消红"路径，各条判据的反面那格专门拦它 |
| 4 | 线程池的结果不许被吞 | `JoinHandle` 的 `Err` 必须落成 `Err` 走既有拒绝出口。写成 `unwrap_or(Ok(..))` 会**回 Accept 却没注册接收器** ⇒ 整单静默死掉，比原 bug 更糟 |
| 5 | 慢活不许持接收表的锁（这一半不由本条管） | 由 INV-P28 负责（摘表与判据同一次持锁、收尾只吃已摘出的那份）；本条只管"在哪条线程上跑"，两条判据互补不重叠 |
| 6 | **家清单**是法条的一部分：新增一处慢活不许悄悄出现 | `tests::whole_file_slow_work_never_runs_on_an_async_worker` 遍历生产码（跳 `gen/` 与 `*_tests.rs`），对每个**跑在池上的体**用一条词法判据（体起点认两种：`async fn`，以及紧贴 `#[tauri::command(async)]` 的同步 `fn`）「慢活调用前面最近的 `spawn_blocking(` 与它之间不许出现 `.await`」，清单里那 10 个名字（现算看 `lib_relay_data_tests.rs` 的 `PRIMITIVES`）里 `std::fs::copy(` 是 4.40.5 补的（整份复制随文件大小线性长），而 `std::fs::read(` **故意不进**—— 它与'读一份 8 KB 配置'字面同形，数进来等于把尺子稀释成噪声；预览那三格的有界性由同一体内的 `max_bytes.min(15 MiB)` 保证，那是**契约**不是尺子。并把**现算处数**（5.15.10 起 19；此前这里写的是 17，而判据在同一轮里已经先到 18 —— 2026-10-29 审计 P34 复核的就是「法条上的数没跟着判据走」这一格）与**落在哪几册**（12）都钉成登记值（判据自己打印分母，另有"文件数 > 100"的阳性对照拦"尺子空转"） |

**更正（2026-10-15，读过锁定版本源码后推翻本条此前的一句依据）**：`#[tauri::command(async)]` 挂在**同步 fn** 上**不是**豁免 —— 宏对 `ExecutionContext::Async` 一律生成 `respond_async_serialized(async move { 函数(...) })`（tauri-macros 2.6.3 那份 wrapper.rs 的第 249 行），那个 future 由 `async_runtime::spawn` 投递（tauri 2.11.5 那份 mod.rs 的第 375 行）⇒ 命令体跑在 **tokio worker**，不是阻塞线程池。宏里那句 `kind = "sync_threadpool"` 只是 tracing 标签，别据它推执行上下文。本仓 `lib_window_tests.rs:225` 那条守卫自己的依据句写的正是同一事实，4.40.4 却反过来拿它当例外，于是漏掉三格（收藏/另存为/待办图）。

**边界（如实写下，别当成已解决）**：十二处家今天都在池子里了，但**这条法仍有两处买不到的地方**，都由 4.40.4 那次变异实测确认、不是推测：
① 分母判据认的是**名字** —— 以后新增一类"同步 helper 里藏着整份慢活"（新的函数名），不在那份清单里就看不见 ⇒ 加名字时要连同台账第 13 行一起说一句；
② "包进了池子但不等它"（丢掉 JoinHandle）分母**判绿**，只有按格点名那条判据红 —— 两次单点变异各红一条，正是为了把这个差别留在纸面上。
登记项 ⑦ 的形状**已由 crate 源码判定，不再标"未证实"**：预览那一族实际是**三格一家**，不是 `read_file_preview` 单独一格——`commands/helpers.rs:189`（`read_file_preview`）、`commands/favorites.rs:239`（`read_favorite_preview`）、`commands/favorites.rs:303`（`read_content_preview`），三格同一条 15 MiB 封顶，现算 `grep -rn "max_bytes.min(15 \* 1024 \* 1024)" src-tauri/src --include="*.rs"`。**后端那一半**归本条管：体在 worker 上跑、且被同一体内的 15 MiB 上限管住 ⇒ 不是"界面线程上的整份慢活"这一形状（尺子按形状不数 `std::fs::read(`，见台账第 13 行第 ③ 条盲区）。**前端那一半**由 tauri 2.11.5 那份 ipc 下的 protocol.rs 第 392 到 405 行判定：响应体是原始字节时，macOS 与 iOS **无条件**走"把响应序列化进一段 JS 源码再 eval"那条道，序列化形状由同那份 crate 的 ipc 下 mod.rs 第 133 到 140 行决定（**一字节一个十进制数**），只有非 mac/ios 且自定义协议未被前端上报为 blocked 时才走 Channel、前端直接拿 ArrayBuffer；所以前端必须在 `src/utils/filePreview.ts:142`、`src/utils/filePreview.ts:180`、`src/utils/filePreview.ts:219` **三个归一点**各写一遍 `new Uint8Array(raw)`。本机 V8 的量级下界读数记在 CHANGELOG 4.40.5 的审计第六轮那一节。**这一格还剩两半没量**：① 真机 JavaScriptCore 的同一读数；② 那段源串被交给 webview 的那一步在主线程花多久（本轮既没证实也没推翻）。别把本条读成"全仓再无慢活钉在界面线程或 worker 上"。

- 钩子：`tests::receive_finalize_slow_work_happens_outside_the_receiver_lock` `tests::group_receive_finalize_slow_work_runs_off_the_async_worker` `tests::resume_prefix_hash_runs_off_the_async_worker` `tests::relay_file_lifecycle_slow_work_runs_off_the_async_worker` `tests::whole_file_slow_work_never_runs_on_an_async_worker`
- 反向：把任一处写回成就地调用 ⇒ 对应那条红；把交出的动作挪到别的臂/别的函数 ⇒ 位置那格红；
  把线程池的 `Err` 伪装成 `Ok` ⇒ 假成功那格红；删掉被交出去的那份活儿 ⇒ 反面那格红；
  包了却不 `.await` ⇒ 按格点名那条红、分母那条绿（盲区，实测）；在已登记的册里新增一处没包的慢活 ⇒ 分母红在处数与 offenders 两处；在一台同步命令（挂 `command(async)`）里新增整份复制/哈希 ⇒ 分母红在 offenders 那一格（4.40.5 实测：把 `copy_file` 退回旧形状，只红 1 处且点名 `commands/helpers.rs [std::fs::copy(`）。
  ⚠️ **不许**为了消红去改这三条判据的锚点形状，也不许去改 Change Budget 的领域映射或窗口大小 ——
  这条不变量存在的意义就是"下一个家必须被同一族判据当场抓住"，而不是让窗口清掉。

---

## 31. Conversation Ownership（群聊 / 单聊的归属）

### INV-P35 — 会话归属只来自目标，不来自发送者

群信封的会话键只能由 `group_id` 决定（`group:{gid}`）；`sender_id` 是「谁说的」，不是「说在哪个会话」。
只有单聊才用 `sender_id` 做会话键。目标缺失或空白时必须**丢弃并留痕**，不许回退成 `group:` 空群会话，
也不许回退成发送者的单聊。

为什么它是协议级的：同一条群消息会经直连 Gossip、第三方转发、离线补发、历史同步四条路径到达，
四条都必须落到同一个 `conversations.id`。其中任意一条按发送者归属，用户就会在**个人聊天**里看到
本来只属于群的内容（2026-10-20 修的就是这个形状），而且 `unread` / `last_msg` / 列表排序会一起被改写 ——
那不是渲染问题，是数据写错了会话。

- 唯一定义点：`network/transport/gossip.rs::inbound_conversation`（`member_notices` 另有一处只用于群系统提示文本）。
- 钩子：`network::transport::tests::inbound_conversation_group_never_uses_sender` `network::transport::tests::inbound_conversation_rejects_missing_or_blank_group_target` `network::transport::tests::inbound_conversation_chat_and_group_are_disjoint` `network::transport::tests::real_db_keeps_group_and_dm_conversations_isolated` `network::transport::tests::handle_gossip_takes_conversation_only_from_the_single_definition` `src/utils/messages.test.ts#群消息只更新群会话` `src/utils/messages.test.ts#多个群 + 单聊同批到达`
- 反向：把群分支改成 `conv_id = sender_id`、或缺目标时回退单聊 ⇒ 前两条真值表红；把 `handle_gossip` 里的
  `let conv_id = target.conv_id;` 换成 `env.sender_id` ⇒ 结构那条红（实测 exit 101，报「会话键必须原样取自 …」）。
  三条一起才管住"函数对、接线错"这种最危险的形状。

---

### INV-P36 — 读库失败不许折成「没有数据」（折叠即假陈述）

`db::get_*` / `db::list_*` 有两类签名：返回 `Option`/`Result` 的**严格读**，和把 SQL 错误
一起折成 `None` / 空集合的**宽松读**。本条不变量管的是一个语义事实，而不是一份函数名单：

> ⚠️ **"名单"这两个字今天被自己咬到过一次**（5.16.35）：这条族的成员不是「名字带 `db::` 的读」，
> 而是「**吃连接句柄、返回 `rusqlite::Result` 的读**」——`content::store::list` / `store::get` /
> `list_resumable_for_peer` 三处同样是库读，当初锚在 `db::` 前缀的那把棘轮一处都数不到它们。
> 判族按签名，不按名字前缀。

> **「这一行不存在」与「这一次没读出来」是两个不同的值，绝不允许被折叠成同一个。**

宽松读折出来的那个值会被下游当成事实使用 —— 于是界面画成"你好友一个人也没有"（还会把空态文案
切成「还没有好友」）、任务中心画成"今天没有传输"、群成员面板画成"谁都没读过"、中继配置页画成
"你还没配服务器"。这些都不是渲染问题：**系统在用一次 IO 失败生成一句关于用户数据的断言**。

为什么它是协议级而不是实现细节（三个理由，都是这半年真踩到的）：

1. **它写得出假的持久状态。** 通道开关偏好那格（`db/group_delete_boundary.rs`）原本是
   `if get_setting(..).is_none() { set_..(conn, true).ok(); }` —— 读抖动走进了"首次安装"那一格，
   于是**用户显式关掉的局域网/蓝牙被永久改成开**。这不是显示错，是配置被覆盖。
   同形状还有一处更隐蔽的：`handle_messaging.rs` 的 `chat_peer_styles` 是**读-改-写整表**，
   折成空表后写回 ⇒ 所有已知对端的聊天样式被抹掉只剩一条。
2. **它会把"可重试"判成"永久放弃"。** `db::list_groups` 的错误折成空列表后，群密钥 fan-out
   找不到群 ⇒ 归进 `GroupKeySendErr::Fatal`（口径＝重试无意义）⇒ 一次 `SQLITE_BUSY`
   让那个群的密钥**永久**不再补发，成员此后每一条群消息都解不开。
3. **它让事后无从归因。** 折叠是瞬时的、会自愈的：用户报「重启后设置变回去了」「图片一直不发」时，
   日志里那一条都没有 ⇒ 只能等新一次抖动碰巧被人看见。

**口径（谁有权解释这两个值）**：

- 需要区分的一律走严格读取：`db::get_setting_checked`（`Ok(None)` = 键真的不存在）与
  `db::get_group_checked`（同理，且它把 `get_group` 内部**第二层**折叠也分开了 —— 成员查询错误
  原本折成空 `Vec`，于是"群存在但成员读不出"与"这个群没人"不可分）。
- 宽松读可以保留（调用点确实不关心区别时），但**必须在本跳留一行痕迹**：走
  `crate::logging::log_throttled` + 一个具名 `code=`（先例：`code=GROUP_LIST_READ_FAILED`、
  `code=FRIENDS_LIST_READ_FAILED`、`code=TRANSFER_LEDGER_READ_FAILED`），
  节流键按调用点分开，否则两处互相把对方的 5 分钟压掉。
- **读-改-写整表的那一族**：读失败就不写回。折叠值写回＝用一次 IO 失败覆盖用户数据，
  这一条不给豁免（外链端点、路由端点、`chat_peer_styles` 都按此收口）。
- 有意折叠的每一处都要在例外登记里写清理由（`mobile_picker.rs` 的折叠方向是"多留不误删"，
  `load_relay_runtime` 是 fail-closed + 有判据），代码侧同步打 `INV-EXCEPTION: INV-P36` 标记。

- 钩子：`src/utils/designGuards.test.ts#主读不许把读库失败折叠成空` `src/utils/designGuards.test.ts#读库折叠总量是棘轮` `src/utils/designGuards.test.ts#设置落库失败必须上屏` `db::tests::unreadable_channel_pref_never_overwrites_the_explicit_choice` `db::group_read_strictness_tests::missing_group_and_failed_read_are_different_values`
- 反向（每条都实测过红）：把 `get_lan_enabled` 退回 `get_setting(..).is_none()` ⇒
  `unreadable_channel_pref_never_overwrites_the_explicit_choice` 红在「读失败时把默认值写回了库」；
  把 `db::get_group` 的严格版换回 `.ok()?` ⇒ 同一族的 `missing_group_and_failed_read_are_different_values` 红；
  删掉 `persistSettings` 里的 `logFrontendError` 一句 ⇒ `设置落库失败必须上屏` 红；
  往任意 `commands/*.rs` 塞一行 `db::list_x(&c).unwrap_or_default()` ⇒ `读库折叠总量是棘轮` 红在
  「超过棘轮上限」。四条合起来管住"文档说必须、底下没东西在跑"。
- 边界（诚实算）：本条现在管得住的是**读→用**这条链（有棘轮封数量、有具名码封归因）。
  仍等拍板的是界面口径：A 档那 6 格今天只补了留痕，用户看到的仍是"空"——
  要不要改成上抛 + 界面错误态（以及每格文案）由负责人定；C 档 4 处（`commands/groups.rs` 的
  群密钥 fan-out 跑 0 次而命令返回 `Ok(())`）分岔是"当场失败打断用户"还是"留痕 + 靠
  `DbUnreadable` 补发档兜住"。这两件都在 `AOCI 认知层` §4.0bq。

---

## 37. 好友申请：出站持久化与「撤回 vs 同意」

### INV-P37 — 撤回是协议状态迁移，不是一次本地点击

好友申请有三份状态，缺一份就会出现"用户点了取消，对方还在弹申请"：

```text
入站  friend_req:<peer>      —— 已存在（本轮之前就有了）
出站  friend_out:<peer>      —— 新增：等待对方同意 / 已撤回
同意  friend_acc:<peer>      —— 新增：待补发的同意回执
墓碑  friend_req_wd:<peer>   —— 新增：撤回后挡住迟到的重复申请
```

**帧位置**：撤回是**新增 `GossipKind`**（`FriendRequestWithdraw` / `FriendRequestWithdrawAck`），
不是消息 `WIRE_KINDS` 里的一档。原因：好友申请走 gossip（跨跳），`GossipEnvelope.kind` 才是
这条链路的帧类型；往消息 kind 表里塞一个伪 kind 既不经过 `Message::Chat` 的校验，也对不上实际线格式。

**仲裁规则（唯一一条）**：

```text
同意 与 撤回 共用同一把 DB 锁（state.db Mutex）+ 各自一个 SQLite 事务，互斥串行：
  accept  = db::accept_pending_friend_request    （查申请 → 写好友 → 建会话 → 删申请，一事务）
  withdraw = db::withdraw_pending_friend_request  （查好友 → 查申请 → 删申请 + 写墓碑，一事务）
先提交者赢，后到者拿到的必须是三态之一：
  同意先赢 ⇒ 撤回方收到 FriendRequestWithdrawAck{outcome:already_friends} ⇒ 界面「已同意」
  撤回先赢 ⇒ 同意方 accept 返回 NotPending + 明确错误 ⇒ 界面「对方已撤回」

好友关系是**单调的既成事实**：只要任一侧已把好友写进库，撤回一律让位（AlreadyFriend），
绝不再删好友；撤回只能删除"尚未被处理"的申请。否则同一时刻各按一边时会出现
"我撤回了，但你那边已经加了我"的双边不一致。
```

不允许按"双方各自以为成功"收口：撤回方只有在收到 `withdrawn` 回执后才把界面切成**已确认的「已撤回」**；
回执没到（对端老版本 / 离线）必须显示「已撤回（未确认）」并说明对方可能仍看到申请。

**旧客户端安全**（INV-P24 的落地）：

```text
1. 老端没有这个 GossipKind 变体 ⇒ serde 报 unknown variant ⇒ decode_frame 降级成
   Message::Unknown ⇒ 丢弃整帧；不断链、不重投（行为用例：
   an_old_client_drops_an_unknown_gossip_kind_instead_of_breaking_the_link）
2. 发送侧按 CONTENT_FEATURE_FRIEND_WITHDRAW 门控；对端明确未声明 ⇒ 一条都不发，
   停在本机并把 `withdraw_confirmed=false` 如实写进库；还没学到能力位 ⇒ 先排队，
   Hello 学到后再由 flush 决定（不会对老端反复发它不认识的帧）
3. 撤回帧本身有 7 天窗口 + 30 次上限，只在有链路时按 30s 间隔补发；窗口跨重启
```

**持久化与重启**：`restore_pending_outbound` 与 `restore_pending_requests` 同一时机调用，
只填表不 `emit`；`pending_out_accepts` 的 2 分钟窗口用尽的行在恢复时删除，不让过期补发复活。
"清除数据"必须同时清 `friend_out:` / `friend_acc:` / `friend_req_wd:` 三族。

- 钩子：`db::friend_request_store_tests::an_outgoing_request_survives_a_write_then_read_and_keeps_its_request_id`
  `db::friend_request_store_tests::outgoing_and_withdrawn_families_do_not_touch_lookalike_or_other_keys`
  `db::friend_request_store_tests::mismatched_outgoing_rows_are_skipped`
  `db::friend_request_store_tests::withdrawn_tombstone_survives_a_write_then_read`
  `db::friend_request_store_tests::withdraw_wins_then_accept_gets_not_pending_and_writes_no_friend`
  `db::friend_request_store_tests::accept_wins_then_withdraw_yields_already_friend_and_keeps_the_relationship`
  `db::friend_request_store_tests::a_repeated_accept_reports_already_friend_without_duplicating_the_row`
  `db::friend_request_store_tests::a_withdraw_with_a_different_request_id_does_not_remove_the_current_request`
  `protocol_tests::friend_withdraw_kinds_are_new_gossip_variants_and_the_bit_is_advertised`
  `lib_delivery_shape_tests::an_old_client_drops_an_unknown_gossip_kind_instead_of_breaking_the_link`
  `lib_delivery_shape_tests::a_peer_that_never_advertised_withdraw_gets_no_replays`
- 反向（每条都应实测变红）：把同意退回"先 add_friend 再删申请"两段 ⇒ 撤回先赢时同意仍能写进好友；
  去掉墓碑 ⇒ 迟到的重复申请重新弹；删掉能力位门控 ⇒ 老端收到不认识的帧；
  把出站只留内存 ⇒ 重启后 `pending_out_requests` 与界面同时清空。

---

## 38. 中继文件收件回执（**只做可观测**）

### INV-P38 — 回执只增加读数，不改变任何状态

中继文件（A 经 C 推给 B）在 B 落盘成功后，B 回一帧
`GossipKind::FileRelayReceipt`（定向、明文，payload `{"transfer_id","sha256"}`）。
发送方 A 收到后只做两件事：记一条 `code=RELAY_FILE_RECEIPT` 日志、广播
`relay-file-receipt` 前端事件。

```text
不允许把「没收到回执」写成失败判据（2026-11-03 定）：
  · 老端没有这个变体 ⇒ 整帧降级 Message::Unknown 丢弃（与 INV-P37 同一形状）；
  · 发送侧按 CONTENT_FEATURE_FILE_RECEIPT (1 << 11) 门控，老端一条都不发；
  · 回执丢了不重投、不置失败、不弹提示 —— 状态与今天完全一致。
```

- 帧位置：新增 `GossipKind` 变体，不进消息 `WIRE_KINDS`（理由与 INV-P37 的「帧位置」同）。
- 钩子：`protocol::tests::chat_ack_and_read_receipt_plaintext_directed_envelope_integrity`
  （含本变体的验签/明文往返 + `content_features()` 必须声明该位）。
- 反向：把发送侧门控删掉 ⇒ 老端开始收到 `Message::Unknown`；把接收侧门控删掉 ⇒ 每次落盘都多一帧。
