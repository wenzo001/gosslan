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
| 历史拉取（`group_history.rs`） | 不 emit `message-received` | 不适用 |

接收侧：`handle_messaging_arm` 读取 `ChatMessage.delivery_origin` 映射为事件的 `delivery`；
`gossip.rs` 在解析明文后用 `env.trusted_delivery_label()`（验签通过才认）写入 `IncomingMessage.delivery`。
验签失败/字段缺失 ⇒ 来源位视为不可信（`None`），消息仍按原逻辑落库（来源位不参与落库与去重）。

## 4. 兼容性证据与版本策略

- **旧端读新帧**：`Message`/`GossipEnvelope` 的 serde 均无 `deny_unknown_fields`；测试
  `b5_delivery_origin_wire_serde_and_legacy_compat` 用不含新字段的旧 JSON 解码为 `None`，并用
  「旧端镜像结构（无新字段）」成功反序列化带 `delivery_origin` 的新帧。Gossip 载荷为加密内容，
  来源位在信封外层字段上，旧端代码路径不使用它。
- **新端读旧帧**：缺字段 ⇒ `None` ⇒ 走旧启发式（不回归）。
- **签名兼容**：`signing_bytes` 字段列表未变；`b5_envelope_delivery_origin_is_authenticated`
  证明改写来源位不改 `message_id`/`sender_sig`，篡改来源位或用他人私钥伪造 `origin_sig` 均判不信任。
- **版本策略**：不升 `PROTOCOL_VERSION`、不做能力门控——字段可选且旧端忽略，属向后兼容扩展；
  新旧混跑行为见上表。若未来要强制（例如拒绝无来源位帧），再走协议版本升级。
- **回滚**：读取侧忽略来源位（改回只走时间窗）即可回到旧行为，收发双方均无需数据迁移；
  写入侧字段保留也不影响旧逻辑。**无 DB 迁移**。

## 5. 测试

- `protocol::tests::b5_envelope_delivery_origin_is_authenticated`（签/验/篡改/重写/不改变旧签名）
- `protocol::tests::b5_delivery_origin_wire_serde_and_legacy_compat`（新旧 JSON 双向兼容）
- 前端既有 `isStaleTodoEvent` 三态单测（live / backfill / 缺省）与通知行为测试继续适用。
