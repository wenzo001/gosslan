# Gosslan E2EE v2 — 交接（2026-12-20）

## 当前进度

目标仍为 active。Plan 6 已接通签名群资料同步，见 [计划及边界](plans/2026-12-20-e2ee-v2-group-state-sync.md)。群钥仍走旧版路径，不能据此显示 v2 保护。下一步是群密钥 epoch、分发和离线重封，随后处理会话认证、防降级及保护级别 UI。

## 工作区

- **继续在这里：** `D:\fwd\code\gosslan-e2ee-v2`
- 分支：`feat/e2ee-v2-clean`
- Plan 6 起点为 `05991e16`，接手时先核对当前分支、HEAD 和本地改动。
- 该 worktree 干净，只含本任务提交（从基线 55e5dde9 重放）。
- **不要在主 checkout `D:\fwd\code\gosslan` 上继续/提交/还原**：它的分支为 `feat/e2ee-v2-group-authority`，HEAD 已到 `811f551f`，含其他会话提交和约 21 个未提交修改（前端、文件、protocol 等）。不要把那些脏文件带进本任务，也不要回滚它们。
- 旧验证 worktree `D:\fwd\code\gosslan-verify-e2ee` 停在旧提交 `45bcf157`，只作历史验证参考。
- worktree 的 `node_modules`/`dist` junction 指向主 checkout，不要通过这些链接写入。Rust 验证设置 `CARGO_TARGET_DIR=D:\fwd\code\gosslan-e2ee-v2\src-tauri\target`，在 worktree 运行 `node scripts/verify.mjs --group rust`。

## 已批准的产品决定（用户确认）

1. 自动分级并显示保护级别：旧/混合版本仍可聊天；只有双方/全群证明 v2 才显示新保护；旧版/混合显示旧版保护；**不强制升级**。
2. 本轮范围：关键安全修复 v2；完整 Double Ratchet/MLS 与强制安全码核验不在本轮。
3. v2 群只有**群主**能签群状态/密钥变更；管理员在 v2 群不能单方面加人/踢人/改名/换钥。旧 v1 群保持旧行为。
4. 普通成员退群立即在本地生效；群主离线时群继续旧 epoch，界面应显示等待群主换钥；不能谎称已撤销旧 key。
5. 新成员历史行为保持（当前成员可用当前 key 重封历史页）；不声称 join secrecy。

## 文档

- 设计：`docs/superpowers/specs/2026-12-18-e2ee-v2-design.md`
- Plan 1：`docs/superpowers/plans/2026-12-18-e2ee-v2-group-authority.md`
- Plan 2：`docs/superpowers/plans/2026-12-18-e2ee-v2-group-state-model.md`
- Plan 3：`docs/superpowers/plans/2026-12-18-e2ee-v2-member-attestation-exchange.md`
- Plan 4：`docs/superpowers/plans/2026-12-18-e2ee-v2-group-state-store.md`
- Plan 5：`docs/superpowers/plans/2026-12-18-e2ee-v2-group-state-wire.md`
- Plan 6：`docs/superpowers/plans/2026-12-20-e2ee-v2-group-state-sync.md`
- SDD ledgers：worktree 的 `.superpowers/sdd/<plan-slug>/progress.md`（ignored）
- 旧报告只覆盖 Plan 1，已过时：`D:\fwd\code\gosslan\test-results\e2ee-v2-review-2026-12-18\implementation-report.md`；**本交接最重要**。

## 已完成

### Plan 1 — 群权限与退群换钥
- `db/groups.rs::apply_group_gossip_snapshot`：已知群里非管理员不再通过自报成员表增员；返回 `applied:true` 只表示消息合法继续，不写 DB。
- `commands/groups.rs::rotate_group_key_for_remaining`：`group_remove_member` 和 `handle_group_member_left` 共用换钥路径。
- `group_membership.rs`：普通成员收到 `GroupMemberLeft` 不轮换；**仅群主 creator** 且成员变化时才轮换（管理员直接 `group_remove_member` 仍按 v1 旧行为）。
- 测试：`gossip_non_manager_cannot_grow_a_known_groups_member_list`、`member_left_rotates_only_when_changed_and_local_is_creator`、`member_left_and_member_removed_share_one_rotation_path`。

### Plan 2 — 纯协议 model（`src-tauri/src/e2ee_v2.rs`）
- `MemberV2Attestation`、`GroupKeyWrapV2`、`GroupStateV2`、`GroupStateEnvelopeV2`。
- `sign_member_v2` / `verify_member_v2_attestation`；`sign_group_state` / `verify_group_state_envelope`（域分离，覆盖整份状态）。
- `validate_group_state_v2`、`creator_ed25519_from_state`、`accept_group_state_after(local, candidate)`：
  - 只有当前 creator 可签；旧 creator 可签一次 transfer，之后只能新 creator 签；
  - `state_version` 严格递增，`key_epoch` 不回退（clock 不用于排序）；
  - 每个成员恰好一份有效 v2 自证；现有成员 Ed25519 公钥不可变；
  - admins 只是数据，不是 signing authority。
- 19 个单测。

### Plan 3 — 成员能力自证交换与持久化
- `Hello` 新增可选 `v2_attestation: Option<MemberV2Attestation>`；**旧 `hello_signing_bytes` 完全未变**，旧端按未知 serde 字段忽略。
- `build_signed_hello` 填 `sign_member_v2(&identity, device_id, MEMBER_V2_VERSION, 0)`。
- Hello 验签通过且 peer entry 已 `keys_verified` 且 ed25519 匹配后，才验/存自证；无效/不匹配只记 `V2_ATTESTATION_REJECTED` / `V2_ATTESTATION_PEER_UNVERIFIED`，不拒绝 Hello。
- `db/settings.rs`：`get_peer_v2_attestation` / `set_peer_v2_attestation`，settings key `v2att:{device_id}`；无 schema migration。
- BLE Hello 回归已修：`HELLO_PEEK_MAX_BYTES = HELLO_AVATAR_MAX_BYTES(2048)+2048 = 4096`，测试用最大头像 + 真签名 Hello（2819 bytes）。
- 注意：**只是可选自证字段，不是完整签名握手**；`protocol_version`/`content_features` 仍不参与签名（旧漏洞仍存在）。

### Plan 4 — 群状态 KV 存储与严格接收
- `src-tauri/src/db/group_state_v2.rs`（include 进 `db.rs`，`all_db_src()` 已登记）：
  - `get_group_state_v2(conn, gid) -> Result<Option<GroupStateEnvelopeV2>, String>`：缺失 = Ok(None)；坏 JSON/签名/结构 = Err，**不会**当归首次状态。
  - `set_group_state_v2(conn, &envelope)`：settings key `gsv2:{group_id}`；仅存储，调用者先验证。
  - `accept_group_state_v2(conn, candidate)`：有 local 用 `accept_group_state_after(Some(local), ...)`；无 local 要求 legacy `groups` 行存在，creator 相等、members/admins 排序集合相等、`issuer==state.creator`，再过 `accept_group_state_after(None, ...)`；全过才写（单一 UPSERT）。
  - 13 个 DB 测试。已知非阻塞：无 write-failure 注入；bootstrap 未在 DB 层校验 `issuer_ed25519` 对 creator 自证绑定（Plan 5 builder 已绑）；五个函数有过渡 `#[allow(dead_code)]`。

### Plan 5 — 群状态消息、构造器与接收路径
- `protocol.rs`：`Message::GroupStateV2 { envelope: GroupStateEnvelopeV2 }`，tag `group_state_v2`；旧客户端 -> `Message::Unknown`。
- `network/dispatch.rs`：归 Normal 控制类（同 GroupKey，不是 bulk）；group family count 15→16（总 47）。
- `network/transport/handle_group.rs` 新臂：
  - `envelope.issuer == peer_id` 否则 `GROUP_STATE_V2_SENDER_MISMATCH`；
  - 短 DB 锁内 `db::accept_group_state_v2`；
  - 成功才 emit `groups-updated`（锁释放后）；失败 warn `GROUP_STATE_V2_REJECTED ...`；
  - 无 await/Ack/GroupKey/group-table 写/发送。
- `e2ee_v2.rs::build_owner_group_state_v2(...)`（纯函数，**无生产调用点**）：
  - `group.creator == issuer` 且 `identity.ed25519_public_b64()` == 已验证 creator attestation 的 key；
  - 当前每个成员恰好一份有效自证，不准非成员/重复；
  - `state_version = local+1`（首份=1，checked_add），`key_epoch` 保持，`key_wraps=[]`；
  - 用当前 `Group` roster/name/admins；签完 validate；local Some 时再 `accept_group_state_after(Some(local), &env)?` 自检；
  - 可能未来 caller 要把 `local` 从 `get_group_state_v2` 取，不能信随便给的值。
- 测试：builder/guards/协议/DB 等，最终完整 Rust verify 全绿。

### Plan 6 — 群主直连同步与原子应用

- 前面 Plan 4–5 的说明记录当时行为。现在由 `prepare_owner_group_state_v2` 调用纯构建器，要求全员有匹配身份的自证。建群发钥、改名、名单或管理员变更、转让和重连会触发投递。心跳重试按成员和群隔离。
- `apply_direct_group_state_v2` 只接受本机仍在群中的 epoch 0、空封装资料。只从直连签发者接收，绑定已验证 Hello 和本机身份。落库时群资料、已有会话标题、离群者待发清理、快照和转让记录一起提交。旧版邀请仍是增员前提。
- 原群主签署转让。已有锚点的离线成员可验证新群主附带的最多 8 份连续转让证明。无锚点、缺链或新成员未参加旧转让时不依靠附件建立信任。没有远端持久化回执，不能保证所有离线成员已收敛。
- 已针对独立复审提出的旧自证、退群后迟到快照和离线交接问题补充校验。尚无跨设备、BLE 或中继实测，Plan 5 的审查结论不覆盖这些改动。

### Plan 6 复验

- 在本工作树运行 `node scripts/verify.mjs --group rust`，fmt、Clippy、Release 单测与测试清单 4/4 通过，`2080 passed; 0 failed; 3 ignored`。Windows 清单 2083 条，macOS 按源码门控推导为 2110 条。跨平台清单核对不能代替在 macOS 上运行。
- 重点看 `offline_member_requires_a_continuous_signed_transfer_chain`、`direct_sync_roundtrips_and_rejects_unknown_keys_epochs_or_departed_members`、`signed_snapshot_updates_members_admins_creator_and_title_atomically` 和 `group_state_v2_builder_is_pure_and_wired_to_owner_sync`。
- `python scripts/verify-guards.py --list` 命中 300/300 个唯一锚点。带 Windows 测试清单，在隔离副本运行 `python scripts/verify-guards.py --only '心跳路径退回'`，1/1 条故障注入命中预期报错并恢复原字节。

### AOCI 阻塞记录（2026-12-20）

按用户决定，旧索引单独处理，本提交不更新正式索引或 Baseline。工作树内的 `aoci_maintain` 返回 `status=stopped`、`result=blocked`、`included=0`、`remaining=95`，含 81 个过期对象与 14 个缺项。另有孤儿候选 `code:skills-lock.json`，无未决事务、恢复或第三方字节冲突。

用 `aoci index agent guide --agent codex --json` 可复查 `observed_pending`，用 `aoci scope status --json` 查看 3 个新增和 17 个变化的观察项。20 项均为前端测试，17 个原文件的基线 SHA-256 与 `0e6cd6d2` 一致，另外 3 个当时尚不存在。与任务起点 `55e5dde9` 比较这 20 项无差异。此处只核实来源，未确认观察项、移除孤儿或提交语义批次。后续单独维护时应重新读取实时 Guide。

## Plan 1–5 历史验证证据

- 最近一次（`2bb95cf7`）在 worktree 运行 `CARGO_TARGET_DIR=D:\fwd\code\gosslan\src-tauri\target node scripts/verify.mjs --group rust`：
  - fmt ✅，clippy `-D warnings --features bluetooth --all-targets` ✅；
  - **2072 passed, 0 failed, 3 ignored**；
  - baseline Windows 2075 / macOS 2102，清单守卫 ✅；
  - group 4/4 passed。
- Plan 5 final whole-branch review：**Ready to merge: Yes**，无 Critical/Important。仅 minor：`handle_group.rs` 文件头注释清单旧、no-call-site guard 未扫所有模块（grep 无生产调用）。
- Plan 1–4 每个都过 final review、修过 findings、完整 rust gate；Plan 1 双实例群聊 E2E 37 断言在全绿时通过（运行在 final creator-only 修正前，且不覆盖退群/多管理员，不能当最终退群 E2E）。
- 未验证/未做：前端/Android/macOS 构建、多端/离线/BLE/中继退群换钥、任何 Plan 5 自动发送（没有），以及 group 表/密钥应用。

## 下一步（尚未做）

1. **多端验证与收敛**
   - 真实双端验证首份状态、混合群、离线成员恢复、旧群主离线、跨多次转让和退群。考虑持久化回执，并明确超过转让链上限时的恢复流程。
   - 旧版控制帧仍可改写群表。启用 v2 保护前必须同时限制旧入口，不能只信一份已收到的签名快照。
2. **群密钥 epoch 与旧路径**
   - `key_epoch` 未用于选 key；`get_group_key` 仍只有 old single `gk:{gid}`。
   - 需要新旧 `GroupKey`/`GroupStateV2` 分流，按保护级别切换；旧 v1/混合群不能显示 v2。
   - 群主离线退群：Plan 1 只在 creator 收通知时轮换；等待/待处理状态 UI 未做。
   - 旧 `group_outbox` 不重封、`gfk:{tid}` 群文件 key 不重封、心跳 O(peers×groups) 全量密钥重发：都没做。
   - 当前 builder `key_wraps: []`；没有生成/解封 key wrap 的代码。
3. **v2 会话/AEAD/AAD/防降级**
   - 没有签名记录层、没有 HKDF direction/purpose、没有 AEAD AAD。
   - `protocol_version`/`content_features` 仍 unsigned，不能做安全开关。
   - 旧直接 `ChatMessage`/`GroupKey` 控制帧无逐帧认证的问题仍在（Plan 1–5 未修）。
4. **其他后续**
   - UI 保护级别/“等待群主轮换”状态；群文件 key 重封；离线密钥收敛；前向保密（Double Ratchet/MLS）；强制安全码核验。

## 操作注意事项

- 只在 clean worktree 提交；不要 stage/回滚主 checkout 的脏文件。
- Change Budget hook 要求提交标题带 `[plan]` 或 `[impact]`；改协议/敏感代码常判 L3，用 `[impact]` 并写 Impact Report。不要 `--no-verify`。
- 新 Rust 测试名要加进 `src-tauri/test-baseline.windows.txt` 和 `test-baseline.macos.txt`。`node scripts/check-test-manifest.mjs --update` 只更新本机，`--sync-baselines` 同步 macOS，在 worktree 做。新增 `include!` 分册要登记 `all_db_src()` 等 source-view。
- 改了源码锚点后跑 `python scripts/verify-guards.py --list`；Plan 3 曾因插入代码破坏旧 guard 锚点。
- Windows 测试环境：
  - `CARGO_TARGET_DIR=D:\fwd\code\gosslan-e2ee-v2\src-tauri\target`
  - `RUSTFLAGS="-C link-arg=/MANIFEST:EMBED -C link-arg=/MANIFESTINPUT:D:\fwd\code\gosslan-e2ee-v2\src-tauri\windows-test.manifest"`
  - PATH 加 Windows Kits 的 mt.exe 目录（如 `C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64`）
- 构建器的生产接线由 `group_state_v2_builder_is_pure_and_wired_to_owner_sync` 守卫。
- 旧 `test-results/.../implementation-report.md` 只写 Plan 1，已过时；以本交接为准。
- 目标仍 active，不应标 complete；真正完成要等剩余项实现、独立复审和完整验收。
