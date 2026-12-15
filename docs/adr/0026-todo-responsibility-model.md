# ADR-0026: 群任务责任模型 —— 五态不变、加字段与事件、patch 语义

- Status: **Accepted**（2026-12-14，用户拍板：状态保持五态、加字段+投影、事件由后端生成、旧任务不迁移进待接手、编辑权维持全员）
- Date: 2026-12-14
- Owners: Gosslan
- 相关：`docs/protocol-invariants.md` 的 INV-P24（整份重建类载荷的“没带=沿用”）、
  INV-P29（任务编号）、ADR-0008（显式状态机边界）、ADR-0009（Rust/TS 契约）、
  `docs/adr/0022`（Android 后台承诺的边界）、
  `C:/Users/lhcz-fu/.codex/visualizations/2026/12/14/01a272b8-cea7-7b41-9d25-340ed1f1939e/group-task-redesign-preflight.md`

---

## 1. 背景

群任务是 **LWW 寄存器**：一条任务 = 一串 `todo` / `todo_update` 消息，客户端折叠时取
`(seq, msg_id)` 最新的一份定义（`src/utils/todos.ts::foldTodos`）；后端另有
`commands::latest_todo_def` 取同一份最新定义用于判权。没有任务专表，新增字段只活在
消息 `content` 的 JSON 里。

现有模型只有五态手选状态（`todo / doing / overdue / impossible / done`）和扁平
`assignees`。新需求要区分主负责人 / 协作人 / 验收人、要“待验收/待决策/待接手”这类阶段、
要截止日期和定向通知。但本仓的 **mesh 没有服务器、没有强制升级**（INV-P24），
旧客户端会把不认识的 `status` 值回落成 `todo`，并在任何一次编辑时把整份定义以旧值写回。

因此不能新增 `status` 枚举值，也不能要求旧任务迁移。

## 2. 决策

| 决策点 | 取定的形状 | 为什么 |
|---|---|---|
| `status` | **保持五态不动** | 旧客户端会回落到 `todo` 并写回；新增枚举值等于让旧端静默改坏新状态 |
| 阶段 | 由 `todoStage` 投影派生（`unclaimed/doing/blocked/review/done/closed/legacy_overdue`），**不落库** | 阶段是“当前要谁做什么”的视图语义，不是新的生命周期枚举；符合 ADR-0008 规则 5（UI 状态不是事实源） |
| 责任字段 | 新增 `owner_id: Option<String>`、`reviewer_ids: Vec<String>`；`assignees` 继续承载协作/执行参与者 | 旧字段语义不变；角色可以重叠 |
| 截止 | 新增 `due_at: Option<String>`（`YYYY-MM-DD` 日历日，复用 `related_on` 的校验口径） | 不存时间戳，避免跨时区变成前一天/后一天；提醒时间由本机策略决定（默认 09:00） |
| 新旧边界 | 新增 `model: String`：创建时写 `"v2"`，更新沿用；键缺失 = 旧版 | 旧任务不进「待我接手」、不参与验收/阻塞/决策；“新规只对升级后新建生效” |
| 事件 | 新增 `event: Option<TodoEventCtx>`，由**后端**按动作生成（客户端不能自报） | 通知收件人需要确定性的“这次发生了什么”；客户端 diff 在离线补发/乱序/多端并发下不可靠 |
| 原因 | 统一 `event.note`（按事件必填），不新增 `block_reason/close_reason/review_note` 等字段 | 用户 2026-12-14 拍板“原因统一用 event_note，随每次 update 存一条” |
| 冗余布尔 | **不新增** `needs_review`、`review_state`、`decider_id` | `reviewer_ids` 非空即需验收；当前验收态由最近事件派生；决策责任 = `creator`（主负责人抄送） |
| 权限 | `may_change_todo` 与“真人任务全员可编辑”不动；新增**动作级**转移校验 | 用户拍板“编辑权维持全员；角色只决定投影与通知，状态转移加后端校验” |
| 更新语义 | `update_group_todo` 改为 **patch**：`None` = 不改，`Some` = 覆盖 | 现状 `title/assignees/status` 必填整值，会互相整份覆盖；这是文档第 3 节“字段级合并”的落地 |
| Android 提醒 | 进程存活期（含现有前台服务期）内提醒 + 下次启动补偿；不写 `WorkManager/AlarmManager` | 用户 2026-12-14 接受平台边界；与 ADR-0022 的“条件承诺”同一口径 |

## 3. 字段定义

```rust
// protocol.rs
pub struct TodoPayload {
    // …既有字段不变…
    #[serde(default)] pub owner_id: Option<String>,
    #[serde(default)] pub reviewer_ids: Vec<String>,
    #[serde(default)] pub due_at: Option<String>,   // "YYYY-MM-DD"
    #[serde(default)] pub model: String,            // "" = 旧版；"v2" = 责任模型
    #[serde(default)] pub event: Option<TodoEventCtx>,
}

pub struct TodoEventCtx {
    pub event_type: String,          // 白名单见 TODO_EVENT_TYPES
    pub note: String,                // 原因/说明；上限 MAX_TODO_NOTE_LEN
    pub prev_owner_id: Option<String>,
    pub prev_assignees: Vec<String>,
    pub prev_reviewer_ids: Vec<String>,
}
```

- 三态读取（与 `related_on` / `tags` / `linked_from` 同一口径）：
  **键缺失 = 没说（沿用）**；`null` / 空串 / 空数组 = 明确清空；合法值 = 覆盖。
- `event`：键缺失 = 沿用上一条定义的事件；对象 = 覆盖。普通编辑（只改标题/描述/图片/
  标签/优先级/类型）**不产生新事件**，由后端保留 `def.event`。
- `model`：只由创建写；更新沿用；读取端缺键时按 `""`（旧版）处理，并由 carry 保住已知值。
- 新建过渡默认（S3 UI 之前）：未传 `owner_id` ⇒ 取**第一个指派人**当主负责人（否则升级后
  每条新任务都会变成全群「待我接手」）；显式传空串 ⇒ 故意不设负责人；机器人任务不进入
  人工责任模型（`model` 保持空串）。

## 4. 阶段派生

唯一实现：`src/utils/todoStage.ts::todoStage()`；Rust 侧只保留**动作合法性**判定所需的
最小镜像（`commands/group_files.rs::todo_stage_of` + `apply_todo_action`），阶段/动作门控
由 `src/utils/todoStage.test.ts` 与 `commands::todo_action_matrix_tests` 各自钉住。

| 阶段 | 条件 | 下一步责任 |
|---|---|---|
| `unclaimed` | `model=="v2"` 且无 owner 且非终态且事件不是 blocked/review | 群成员（接手） |
| `blocked` | 非终态且 `event.type=="blocked"` | `creator`（决策；owner 抄送） |
| `review` | 非终态且 `event.type=="review_requested"` 且 `reviewer_ids` 非空 | `reviewer_ids`（任一） |
| `doing` | 其余非终态 | `owner_id`，无则 `assignees` |
| `done` / `closed` | `status=="done"` / `"impossible"` | — |
| `legacy_overdue` | `status=="overdue"`（只可能是旧数据） | 旧版行为 |
| 归档 | 仍由 `isEffectivelyArchived` 单独判，不进阶段枚举 | — |

`status=="overdue"` 不再由新建/编辑写入；它只为旧数据保留显示与筛选。

## 5. 动作与转移

动作是 `update_group_todo` 的新可选参数 `action`；后端在一个纯函数里校验
「阶段 × 角色 × 动作」，非法转移返回可读错误码。**权威在 Rust**，TS 只做按钮门控镜像。

| 动作 | 起点 | 允许谁 | 写入 |
|---|---|---|---|
| `take` | unclaimed | 任意群成员 | `owner_id=actor`，event=taken |
| `assign` | 非终态 | 任意群成员（维持现有编辑权）；**移除仍在群里的验收人**仅 creator/群主/管理员 | 改 owner/assignees/reviewers/due；doing/unclaimed 按 diff 生成 assigned/reassigned/due_changed；review 换验收人生成新的 review_requested，只改负责人/验收人（集合不变）与 blocked 改派保留原事件、阶段不动；review/blocked 期间改期被拒 |
| `change_due` | doing / unclaimed | owner / creator / 群主 / 管理员 | `due_at`（允许清空）+ note 必填，event=due_changed；待验收/待决策请走 decide 或先处理阶段 |
| `block` | doing / unclaimed | owner / assignees / creator | note 必填，event=blocked |
| `decide` | blocked | creator（群主/管理员可代） | event=decided；可同时改 owner/due |
| `submit_review` | doing | owner / assignees | event=review_requested |
| `approve` | review | `reviewer_ids` 任一 | `status=done` + done_at，event=review_approved |
| `reject` | review | `reviewer_ids` 任一 | note 必填，event=review_rejected，status 保持 doing |
| `complete` | doing / unclaimed 且 `reviewer_ids` 为空 | 任意群成员（维持现状） | `status=done`，event=completed |
| `close` | 非终态 | creator / owner / 群主 / 管理员 | note 必填，`status=impossible`，event=closed |
| `reopen` | done / closed | 现有成员窄档 | `status=todo`（有 owner 则 doing），清 done_at/archived，event=reopened |
| `archive` / `restore` | 现有规则 | 现有成员窄档 | 不变；不写 event |

`event.prev_owner_id / prev_assignees / prev_reviewer_ids` 由后端从 `def` 快照写入，
只服务**通知收件人计算**，不参与展示与折叠判权。

## 6. 兼容与回滚

- 旧客户端读新载荷：忽略未知键；下一次编辑整份重发丢键 ⇒ 新端读取按“没带=沿用”保住
  （前端 `carryAbsentTodoFields` + Rust `latest_todo_def` 两处同批改）。
- 旧客户端写 `status`：仍只可能是五态合法值；新阶段靠字段派生，不会被写坏。
  旧客户端/脚本在 v2 终态任务上用裸 `status` 恢复时，后端按 `reopen` 语义补齐（清退群责任人、
  reopened 事件、清归档位），不是只改字段。旧客户端把 doing/blocked 写回五态时**不会**清掉
  `review_requested`/`blocked` 事件（阶段仍按事件派生）—— 老端可能显示已改、新端仍显示待验收/待决策，
  这是防旧端绕过验收/决策的已知限制。
- 旧客户端仍可直接把待验收任务标完成（绕过验收）：**已知限制**，新端只在历史与提示里
  记录；要收紧需能力位/群内升级门控，不在本 ADR 范围。
- 旧任务（无 `model`）：不进待接手、不参与验收/阻塞/决策；详情显示「责任待确认」。
- 回滚（本机灰度开关）：只收起「我的任务」入口、新表单角色字段与截止提醒，不删数据/不改协议；
  **已有 v2 任务的动作条保留**（否则 review/blocked/unclaimed 的在途任务会没有通过/退回/决定/接手入口）。
  旧五态控件在本机重新出现，两套入口都能推进任务；已经写入的角色/截止字段仍可被旧端 carry 保住。
- 并发：patch 合并只解决**顺序编辑**（A 改标题、B 后改验收人）时缺格沿用；多端在互未收到对方更新前
  同时编辑，仍是整份 LWW 寄存器，后写者覆盖先写者（与既有消息 LWW 同一边界）。跨端并发冲突检测不在本 ADR 范围。
- 退群责任：历史指派/负责人/验收人退群后不阻塞与它无关的编辑/动作；重新打开/决定时可清理；
  读取端尚未派生「责任待确认」（v2 负责人退群仍显示原名，待接手视图不接管）。下一迭代补。
- 无 DB 迁移：字段在消息 JSON 内，备份导入导出随消息往返。

## 7. 后果

- 前端多一个“阶段投影”层与一个跨群个人视图；后端多一张动作转移表与 patch 合并。
- 两条沿用实现（TS/Rust）仍是双份，必须同批改；跨语言契约测试扩到新事件表与 `model`。
- 通知从“消息驱动”变成“消息 + 事件上下文”，但消息 kind 不新增（`todo_update` 仍是 Silent）。
- 截止提醒不承诺进程被杀后的系统级提醒；设置页文案必须如实（ADR-0022 的同一口径）。

## 8. 判据（实施时落地）

- 前端：`todos.test.ts`（三态/沿用/可选状态）、`todoStage.test.ts`（阶段矩阵）、
  `todoNotify.test.ts`（收件人矩阵）、`messageKinds.test.ts`（跨语言事件表对账）、
  `storeContract.test.ts`（新参数转发）。
- 后端：`protocol_tests.rs`（serde/校验）、`commands::tests`（动作矩阵 + `latest_todo_def`
  新字段沿用 + lane 不夹带）、`lib_delivery_shape_tests.rs`（如有新命令）。
- 全量：`npm run verify:full`、`cargo test --features bluetooth --release --lib`。
