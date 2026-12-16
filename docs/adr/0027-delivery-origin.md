# ADR-0027: 消息传输来源标记（delivery_origin: live / replay）

- Status: **Accepted**（2026-12-15，按 2026-12-15 发布阻塞治理方案「B5」批准的方向实施）
- Date: 2026-12-15
- Owners: Gosslan
- 相关：B5（实时/补发来源识别，`src/utils/todoStale.ts`）、`src-tauri/src/protocol.rs`、
  `src/stores/chat/notifications.ts`、`docs/protocol-invariants.md`

## 1. 背景

群任务事件通知的陈旧门（`isStaleTodoEvent`）原本用「发送方 `ts` 与本机当前时间差 > 10 分钟」
判断事件是否为离线补发/重放。该做法有两个结构性缺陷：

- 对端时钟慢/快 → 实时事件被误判陈旧 ⇒ 漏通知；
- 接收端无法区分「本次实时发送」与「从 outbox 重发/离线补发」，只能猜。

上一轮已在前端/Rust 本机事件上加 `delivery: "live" | "backfill"`，但**跨设备**实时/补发仍无来源位
（零协议边界内无法可靠区分，已记录于方案 §18.3）。本 ADR 在协议上增加一个显式、可认证的来源标记。

## 2. 决策

新增枚举 `DeliveryOrigin { Live, Replay }`（线上字符串 `live` / `replay`），出现在两处：

1. **Gossip 信封**（群聊与单聊的实际投递路径）：`GossipEnvelope` 增加可选字段
   `delivery_origin` 与 `origin_sig`（均 `#[serde(default, skip_serializing_if = "Option::is_none")]`）。
   - `origin_sig` = 发送方 Ed25519 对 `"gosslan-delivery-origin-v1\0{message_id}\0{sender_id}\0{origin}"`
     的签名，用信封里的 `sender_ed25519` 验签。
   - **不改变** `GossipEnvelope::signing_bytes()`（旧字段列表）、`message_id` 或旧 `sender_sig`：
     旧端的验签与去重键完全不受影响；旧端 serde 忽略未知键。
   - 因此 outbox/群补发可对**同一信封**改写来源位并重签 `origin_sig`，`message_id`/payload/
     `sender_sig` 保持不变（幂等身份不变）。
2. **直连 ChatMessage 帧**（outbox 直连补发路径）：`Message::ChatMessage` 增加可选字段
   `delivery_origin`。旧 JSON 缺该键可解析为 `None`；旧端结构忽略未知键。直连帧处在已通过
   hello 身份认证的 P2P 链路上，与既有 `ts`/`seq`/`lang` 元数据同一信任层。
3. **中继缓存补递证明**（`GossipEnvelope.relay_replay`，2026-12-15 目标二补齐）：表达的是
   「**本次传递**经过中继缓存补递/已验证 replay 的转发」，与发送方原始 `delivery_origin`
   分离。结构为 `{ relay_id, sig }`，由执行本次补递的**当前链路对端**用自身 Ed25519 私钥对
   `"gosslan-relay-replay-v1\0{message_id}\0{sender_id}\0{relay_id}\0replay"` 签名：
   - 绑定 `message_id`、原发送方身份 `sender_id`、签名者身份 `relay_id` 与补递状态 `replay`；
   - 只随帧传递、不落库；可选字段，旧端忽略未知键；不参与旧 `signing_bytes` / `message_id` /
     `sender_sig`，也不覆盖发送方 `delivery_origin` / `origin_sig`；
   - 接收侧必须用**当前已认证链路对端**（`peers` 中 `keys_verified` 的 ed25519 公钥）验签，
     且要求 `relay_id == 链路对端 id`；不信信封自报公钥，也不能只看字段格式。
   - 写入点：中继缓存补递（`replay_group_frames_once`）发出前由缓存持有者签名；普通转发
     （`handle_gossip`）只对**已验证**的中继补递证明/已验证 replay 状态用本机身份逐跳重签，
     无效或非本链路对端签的证明在转发副本中清除；发送方来源位原样保留、中继不得伪造或覆盖。
   - 来源判定优先级（接收端）：有效中继 replay 证明 **或** 有效发送方 `replay` 标记 ⇒
     `backfill`；有效发送方 `live` 且无有效中继 replay 证明 ⇒ `live`；缺失/旧版本/无效证明
     ⇒ 忽略无效部分，若发送方也无有效来源位则按旧 10 分钟时间窗处理，**绝不把缺省或无效证明
     当 live**。无效证明不会导致消息丢弃或拆链。

**缺省语义**：`None` = 旧发送方/未带标记 ⇒ 接收端按旧口径（10 分钟时间窗），**绝不推断为 live**。
Rust 侧发送构造处必须显式填写（结构体初始化无默认值，漏填编译失败）。

**本机事件映射**：`live` ⇒ `delivery:"live"`（通知陈旧门不做发送方时钟比较）；
`replay` ⇒ `delivery:"backfill"`（仍走 10 分钟陈旧窗口，**不是无条件静默**）；
缺省 ⇒ 不写 `delivery` 键（旧口径）。重复帧仍由 `msg_id` 幂等吞掉，不产生第二次通知。

## 3. 发送路径分类（唯一口径）

| 发送路径 | 位置 | 来源 |
|---|---|---|
| 单聊即时发送（`send_message`） | `src-tauri/src/commands/chat.rs` | 信封 `Live` |
| 群消息首次发送（`send_group_payload`） | `src-tauri/src/commands/window.rs` | 信封 `Live`（写入 `group_outbox` 的行在补发时改写） |
| outbox 直连补发（`flush_outbox`） | `src-tauri/src/network/transport/outbox_flush.rs` | ChatMessage 显式改写 `Replay` |
| 单聊跨跳补发（`flush_outbox_via_relay`） | 同上 | 信封改写 `Replay`（重签 `origin_sig`） |
| 群 outbox 补发（`flush_group_outbox`） | 同上 | 信封改写 `Replay` |
| 手动重发（`resend_message` / 群按成员补发） | `src-tauri/src/commands/chat.rs` | 信封 `Replay` |
| 直连 ChatMessage 入队副本（`send_message`/`resend_message` 存储用） | `src-tauri/src/commands/chat.rs` | `None`（只会在补发时发出，届时显式改写 `Replay`） |
| 中继缓存补递（`replay_group_frames_once`） | `src-tauri/src/network/transport/gossip.rs` | 保留发送方来源位；由缓存持有者写并签 `relay_replay`（本机 id） |
| 普通转发（`handle_gossip` fan-out） | `src-tauri/src/network/transport/gossip.rs` | 已验证中继证明/Replay 状态用本机身份逐跳重签 `relay_replay`；无效证明清除；发送方字段不动 |
| 历史拉取（`group_history.rs`） | 不 emit `message-received` | 不适用 |

接收侧：`handle_messaging_arm` 读取 `ChatMessage.delivery_origin` 映射为事件的 `delivery`；
`gossip.rs` 用当前已认证链路对端公钥验证 `relay_replay` 得到 `relay_replay_verified`，
再用 `trusted_delivery_label_with_relay(relay_replay_verified)` 合并发送方来源位与中继证明。
验签失败/字段缺失 ⇒ 来源位视为不可信（`None` 或仅保留仍有效的发送方来源位），消息仍按原逻辑
落库（来源位不参与落库与去重）。

## 4. 兼容性证据与版本策略

- **旧端读新帧**：`Message`/`GossipEnvelope` 的 serde 均无 `deny_unknown_fields`；测试
  `b5_delivery_origin_wire_serde_and_legacy_compat` 用不含新字段的旧 JSON 解码为 `None`，并用
  「旧端镜像结构（无新字段）」成功反序列化带 `delivery_origin` / `relay_replay` 的新帧。
  Gossip 载荷为加密内容，来源位/中继证明在信封外层字段上，旧端代码路径不使用它。
- **新端读旧帧**：缺 `delivery_origin`/`origin_sig`/`relay_replay` ⇒ `None` ⇒ 走旧启发式（不回归）。
- **中继证明与发送方隔离**：`relay_replay` 不参与发送方 `signing_bytes`/`origin_sig`，也不覆盖
  发送方来源位；篡改 `message_id`/`sender_id`/`relay_id`/签名或冒充其他链路身份均验签失败，
  仅忽略证明（不丢消息、不拆链），仍按有效发送方来源位或旧时间窗处理。
- **多跳混跑**：普通中继对已验证 replay 状态用自身身份逐跳重签 `relay_replay`；旧版中继不签
  也不会把已带发送方 `replay` 标记的消息降为 `live`（发送方标记随原始信封透传），但旧版中继
  缓存补递发送方 `live` 消息时不会附带中继证明 ⇒ 该场景仍按旧时间窗/发送方 `live` 语义，
  无法识别（能力边界，见 §6）。
- **签名兼容**：`signing_bytes` 字段列表未变；`b5_envelope_delivery_origin_is_authenticated`
  证明改写来源位不改 `message_id`/`sender_sig`，篡改来源位或用他人私钥伪造 `origin_sig` 均判不信任。
- **版本策略**：不升 `PROTOCOL_VERSION`、不做能力门控——字段可选且旧端忽略，属向后兼容扩展；
  新旧混跑行为见上表。若未来要强制（例如拒绝无来源位帧），再走协议版本升级。
- **回滚**：读取侧忽略来源位（改回只走时间窗）即可回到旧行为，收发双方均无需数据迁移；
  写入侧字段保留也不影响旧逻辑。**无 DB 迁移**。

## 5. 测试

- `protocol::tests::b5_envelope_delivery_origin_is_authenticated`（签/验/篡改/重写/不改变旧签名）
- `protocol::tests::b5_delivery_origin_wire_serde_and_legacy_compat`（新旧 JSON 双向兼容，
  含 `relay_replay` 可选与旧端忽略未知键）
- `protocol::tests::b5_relay_replay_is_link_peer_bound_and_classifies_origins`（中继证明绑定
  `message_id`/发送方/签名者/replay；链路对端验签、冒充身份、错误签名、篡改字段；live 首次
  投递、发送方 replay、中继缓存补递优先 backfill、无效证明兼容回退、多跳逐跳重签）
- `protocol::tests::b5_relay_replay_preserves_sender_signature_and_dedups`（中继改写不改变
  发送方 `message_id`/`sender_sig`/`origin_sig`；同消息去重只消费一次）
- `network::transport::tests::b5_relay_replay_is_signed_on_replay_and_reforwarded_only_when_verified`
  （源码形状：缓存补递签证明、基于已认证链路对端验签、转发重签/清无效、直连/跨跳/群 outbox
  补发显式标 Replay）
- 前端既有 `isStaleTodoEvent` 三态单测（live / backfill / 缺省）与通知行为测试继续适用。

## 6. 限制与回滚

- **不宣称识别所有网络延迟**：中继证明只覆盖「本机/对端运行带此实现的中继且按缓存补递/
  已验证 replay 重签」的路径；旧版中继、未签证明的缓存补递、恶意中继故意省略证明或直接
  重放原始 live 信封、以及物理链路层延迟/发送方时钟偏差，都不能被本机制可靠区分，仍沿用
  旧时间窗或发送方来源位语义。
- **兼容证据的边界**：旧端兼容性由「新旧 JSON 双向解析 + 旧端镜像结构忽略未知键」的测试证明，
  **未做真实旧版本二进制与新版本混跑的端到端互通验证**；对外表述以此为限。
- **信任边界**：接收端只信当前已认证链路对端签的中继证明；不信任信封自报公钥或其它节点的
  声明，也不把中继证明当作发送方原始来源的替代。发送方 `delivery_origin`/`origin_sig` 始终
  用 `sender_ed25519` 验证，中继无法伪造/覆盖发送方签名。
- **回滚**：读取侧忽略 `relay_replay`（退回仅用发送方 `delivery_origin` 或旧时间窗），或
  关闭发送侧写入即可回到旧行为；字段可选、无 DB 迁移、无 `PROTOCOL_VERSION` 升级。收发双方
  混跑时旧端忽略未知 `relay_replay` 字段，新端读旧帧缺省 `None`，不会丢消息/拆链。
