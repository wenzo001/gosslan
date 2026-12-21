# Gosslan E2EE v2 — ChatGPT 工作交接与继续（2026-12-21）

## 状态

ChatGPT 的 Codex Desktop 会话（thread `01a293a1-c777-7892-85cb-a206bddd70b6`）从本仓库上一份交接继续。它先提交了 **Plan 6**（`6c46f082`，群主签名群资料同步 + 首次锚定/转让链 + 原子应用），随后做了 **Plan 7 的未提交候选实现**（群钥 epoch、离线重封、退群/重邀、逐成员封装、TCP `session_v2` 草案、UI 确认等）。它在额度耗尽前被用户要求停下、写完整后续方案；后续方案只在聊天工具状态里写了一个不完整的草稿，**没有落盘**。本文件是接手后的真实状态。

**已完成候选已保全为本地提交：**

- `063e3bea` — `wip: preserve ChatGPT group key lifecycle candidate [impact]`：40 个文件（含新增 `src-tauri/src/network/transport/session_v2.rs`）的原始未提交状态，未改内容。
- `3fe79e9d` — `test: add Plan 7 candidate tests to baselines [plan]`：把 9 个新测试加入 Windows/macOS 基线。
- `f00b0ee3` — `fix: reject stale owner group key grants [impact]`：接手后修复一个 Critical（见下）。
- `5752b6df` — `fix: stop legacy rename overwriting signed group state [plan] [impact]`：接手后修复 legacy 改名覆盖已接受签名状态的群名（见下）。
- `dd98bb5d` — `fix: enforce owner-only group changes after v2 state [impact]`：有签名状态后，非 owner 的 legacy key grant 与管理员改名/加人/移人命令被拒绝；v2 管理员只保留数据。
- `e75a48b9` — `fix: refuse legacy owner transfer after signed v2 state [impact]`：有 gsv2 状态但成员自证不全时，禁止静默退回旧转让（会把新群主锁死）；事务回滚保留原 creator。
- `c902eaeb` — `fix: fall back to legacy while signed group state is not active [impact]`：新增 `group_v2_active`（成员/管理员/creator/name/key_epoch/v2_members 与当前状态完全匹配且每个其他成员有当前有效自证）；仅当 active 时执行 v2 的 owner-only grant/命令与 legacy rename 禁入；inactive/混合群回退 legacy 管理与旧版改名，避免“已有 gsv2 + 成员降级”卡死。`sign_group_transfer_v2` 在已有 state 且证明不全时仍拒绝转让（不会伪造/回滚 creator）。
- `9875c6b9` — `fix: reject legacy key and gossip snapshots while v2 active [impact]`：v2 active 时拒绝 grant-less 旧 `GroupKey` 快照、拒绝 group gossip 名册/群名快照、拒绝 legacy `GroupCreatorChanged`；inactive/混合群仍走旧版。旧 `GroupMemberRemoved`/`GroupMemberLeft` 故意未封堵（等待签名移除流程，否则在线移除/退群会断）。active v2 transfer 的 signed-state 路径仍需补回群内系统提示/replay 副作用。
- `c8c7e7ed` — `fix: restore owner-change notice for signed v2 transfers [plan] [impact]`：signed `GroupStateV2` 首次把 creator 改成新群主时，补回群内“群主已变更”系统消息和 pending recall 重放；重放/无变化不重复；旧版 creator 帧继续被 active v2 拒绝。
- `4401f4c6` — `feat: show group v2 protection level [plan] [impact]`：新增 Tauri command `get_group_protection_level`（`group_v2_active` → `"v2"`/`"legacy"`，Err 为带码错误）；GroupMemberPanel 群名旁显示「新版保护（v2）/旧版保护/保护级别未知」小徽章（只读、不阻塞发送）；中英文 i18n、api、查询失效和前端测试；未在真实 Tauri 窗口目视验收。
- 当前验证：代码 `4401f4c6` 上代理跑了完整 release lib **2108 passed, 0 failed, 3 ignored**（基线 2111），fmt/clippy all-targets/`cargo check --all-targets --features bluetooth`、`check-test-manifest` 通过；`LANG=en_US.UTF-8 LC_ALL=en_US.UTF-8 npm test` **2752 passed**、`npm run typecheck:test`、`npm run build` 通过。此前 `cf61b0df` 的 `node scripts/verify.mjs --group rust` 为 4/4、2106 passed；`4401f4c6` 未再跑 verify.mjs 包装层。
- 2026-12-21 深度进度/验收/死路审查：`test-results/e2ee-v2-review-2026-12-18/AUDIT-2026-12-21.md`（主目录临时报告目录）。结论：方向没偏，但距离用户验收仍远；保护级别/混合群降级、离线与多跳恢复、旧端治理收口是下一步。
- 本仓库仍是 **active，不能合并/发布/验收为完整 E2EE v2**。没有 merge/push 授权。

**工作目录：** `D:\fwd\code\gosslan-e2ee-v2`；分支 `feat/e2ee-v2-clean`。
主 checkout `D:\fwd\code\gosslan` 有其他会话的 21 个未提交修改和另外提交，**不要在那里编辑/提交/清理**。

## ChatGPT 的 Plan 6（已提交）

看 `docs/superpowers/plans/2026-12-20-e2ee-v2-group-state-sync.md` 与 `git show 6c46f082`。提交 6c46f082 包含群主签名群资料同步、首次锚定、转让链、原子应用等；这是 WIP 的基线。此前的 Plan 1–5 已在前一份交接 `HANDOFF-E2EE-V2-2026-12-20.md` 记录。

## ChatGPT 的 Plan 7 候选（已 WIP 提交，不是已验收代码）

相对 `6c46f082` 的主要变化（看 `git diff 6c46f082..063e3bea` 与 `git show --stat 063e3bea`）：

- `db/groups.rs` / `commands/groups.rs` / `group_membership.rs`：密钥 epoch、安装事务、换钥时重封/撤销、退群与重邀记录、旧版/签名群钥处理等。
- `db/group_offline_queue.rs` / `outbox_flush.rs`：旧群消息换钥重封；坏行隔离。
- `db/group_state_v2.rs` / `crypto.rs`：逐成员密钥封装、`derive_v2`、`wrap_group_v2`/`unwrap_group_v2`、签名状态接管等。
- `protocol.rs` / `protocol_tests.rs`：`GroupKeyGrant` 等新字段。
- `commands/group_announcements.rs` / `group_file_dispatch.rs` / `group_pull.rs`：群文件密钥重包与撤销。
- `network/transport/session_v2.rs` + transport/dial/queue_policy 等：**TCP-only v2 会话/记录层草案**；没有全路径验证。
- `src/api/index.ts`、`src/stores/useChatStore.ts`、i18n、storeContract tests：仅旧重邀确认等有限 UI；保护级别、等待轮换、失败恢复 UI **仍未完成**。
- `docs/ARCHITECTURE-MAP.html` 共 2 行可能只是派生更新；需要时按仓库守卫处理。

ChatGPT 会话日志里最后一次完整 debug 测试（`plan7-debug7.log`）为 2089 passed/3 ignored；它未完成最终 Clippy/双平台清单/跨端动态验证。

## 接手后已做

### 修复 Critical：旧 owner-signed `GroupKey` 可回滚 `GroupStateV2` 的 key epoch

`takeover-review` 在 `3fe79e9d` 发现：先由签名 `GroupStateV2` 安装 K3/epoch3 后，延迟到达的 owner-signed legacy `GroupKeyGrant` K2/epoch2 可绕过 owner 分支的 epoch 检查，`install_group_key_in_tx` 会 retire K3、epoch 增到 4，使后续真实状态也被拒。

已在 `f00b0ee3` 修：`apply_group_key_snapshot` 对所有 sender（包括 owner）用
`max(gk-epoch, stored v2 state.key_epoch)` 作为 floor，检查 grant 的 key epoch 与同 epoch key 连续性；新增回归测试 `stale_owner_group_key_grant_cannot_roll_back_a_signed_v2_key` 覆盖 K3/epoch3 → K2/epoch2 和 K2/epoch3 拒绝、K3 重发、K4/epoch4 前进。复审接受。全量 Rust 组见上。

## 仍未解决（从 ChatGPT 子代理最终复审的 4 P1/P2 中，接手复查在 3fe79e9d 后确认）

见 `takeover-review` 报告（可查看 subagent 输出，收件箱/聊天记录）：

1. **旧版 `GroupRename` 可覆盖已接受签名群状态的群名** —— **已修**（`5752b6df` + `c902eaeb`）：仅当 `group_v2_active` 为 true 时拒绝 legacy rename；inactive/混合群允许旧版改名回退。**仍需处理**：旧版 `GroupCreatorChanged`、管理员/成员增删、`GroupMemberLeft` 等 legacy 治理路径仍未检查 v2 active；保护级别 UI 仍未展示。
2. **管理员重邀死路** —— **已按产品决定收束**（`dd98bb5d`）：v2 群（`gsv2` 存在）中非 owner 的 `GroupKeyGrant` 被 `apply_group_key_snapshot` 拒绝，`rename_group`/`group_add_member`/`group_remove_member` 在非 owner 时返回既有 owner-only 错误；admin 现在是纯数据，不再承诺 v2 admin 能管理。**仍需**：前端/文案对 v2 管理员权限要改成“仅群主”，owner 回退旧版、same-key legacy 重邀仍需验证/修复。
3. **普通恶意成员可伪造 `grant.creator=self`**：首次收到普通成员的签名补发时 bootstrap 仍信任 sender 为 creator（无带外锚）。至少记录 TOFU 限制或增加 owner 锚；需补测试/产品说明。
4. **Legacy signed `GroupKey` 快照可把已退出成员加回**：非 owner 处理退群后，延迟的 owner grant 仍带旧 roster；需要显式移除水位/重邀证明。
5. **旧 `GroupKeyGrant` 与同 key 场景可回退 roster/observed 等**（复审批准 f00b0ee3 时留的非阻塞 note：`current_key != Some(key)` 门控导致同 key stale grant 仍被接受，但不再回滚 key/epoch；后续需把 epoch floor 同样用于同-key 证明）。
6. **grant-less legacy `GroupKey`/治理帧**：`apply_group_key_snapshot` 的 `grant: None` 路径仍未在有 `gsv2` 时封堵；旧 `GroupCreatorChanged` / `GroupMemberRemoved` / `GroupMemberLeft` 也仍未检查 `gsv2`。当前发送者都会签 grant，但旧客户端或合成帧可改 roster/creator。
7. **`session_v2` TCP 草案未端到端验证**；没有全路径防护、兼容策略和 UI。
8. **protected level UI / 等待群主轮换 / 管理员 v2 禁用/重邀提示** 仍未完整；既有 owner-only 错误文案仍写“群主或管理员”，对 v2 有误导。

ChatGPT 会话里 ChatGPT 子代理还报过一些早期 P0/P1（转让链、旧数据离群、Hello 能力持久化等）；6c46f082 与 WIP 中部分已修（详见 ChatGPT 子代理报告并核对当前代码），不要假定已全部解决。

## 继续工作建议

- 先把 **旧版控制帧覆盖已签名状态**（#1）与 **admin/legacy re-invite 死路**（#2）做成有回归测试的修复。
- 再处理 #4/#5 的 legacy roster 回滚与同-key 证明。
- 检查 `session_v2` 是否是真正接通 v2 握手/记录层且不影响 v1；当前未全路径验证，不能当完成。
- 审计所有 `superpowers` 设计中的验收项：保护级别 UI、离线密钥包、换钥事务、文件重封、重邀、回滚、双端/断网恢复。
- 运行至少 `node scripts/verify.mjs --group rust`；新增 Rust 测试要更新两平台 baseline；验证 guard 锚点 `python scripts/verify-guards.py --list`。
- 不提交/清理主 checkout 的其他会话改动。没有 push/merge 授权。

**当前不是可验收状态；这是一份可继续的 WIP。下一位请先 `git show f00b0ee3`、`git diff 6c46f082..HEAD --stat` 并读 Chatgpt 会话 / Plan 7 日志。**
