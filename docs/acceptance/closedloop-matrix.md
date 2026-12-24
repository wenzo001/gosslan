# 闭环审计矩阵与结论（2026-10-26）

> 本文由 `closedloop-matrix`（六格矩阵与错误链表）与 `closedloop-audit`（全项目审计结论）合并而成，
> 两份原时点文档已删除；硬数字由 `scripts/check-doc-numbers.mjs` 判据 G 现算对账。

## 一、六格矩阵

审计基线 HEAD `6ca07ca5`（**基线 ≠ 当前 tip**：当前 tip 用 `git rev-parse --short HEAD` 现读）。取值：`PASS` / `PARTIAL` / `FAIL` / `UNVERIFIED` / `BLOCKED` / `不适用(理由)` / `待审`。
**不适用 ≠ 通过；UNVERIFIED 与 BLOCKED 不计入通过率。** 每格必须有证据指针（`path` + 符号），行号会漂，落笔时已按该 HEAD 复核。

域轴说明：`domains.data.mjs` 的 11 域**不是完整文件分区**——`commands/` 是登记的装配层、`presentation` 覆盖整个 `src/`（见 findings 的 B1-K1）。因此这里的域是**业务语义分类**。

## 一、已走完六格的行

| FID | 动作 | 可执行 | 可打断 | 可恢复 | 可感知 | 可验证 | 可诊断可追溯 | 总判级 |
|---|---|---|---|---|---|---|---|---|
|F-MSG-014|取消一条还在排队的 1:1 消息|PASS `chat.rs:98-126` 校验发起者/会话/自聊，结构化返回 `MessageCancelResult{outcome,delivered,remaining,was_written}`|PASS 终态由**数据库**裁定：`db::MessageCancelOutcome` 三态 `Cancelled/AlreadyDelivered/NotFound`（`chat.rs:136-155`）⇒ 取消与送达竞态有唯一赢家，且竞态输了说「已经传完」|待审（取消即终态；崩溃窗口未查）|PASS `cancelFeedback.ts` 六档人话 + `cancelFeedback.test.ts:31/35/42/49/53/57` 逐条钉| PASS（2026-11-02 复核）命令结局**已被 Rust 测试覆盖**（原句「未查」作废）：`db/cascade_tests.rs` 三条各自钉住一个可观测后果 —— `cancelling_a_queued_message_drops_its_outbox_row_and_marks_it_cancelled`（队列行必须删，否则下一轮 flush 照样发出去）、`cancelling_an_already_delivered_message_reports_it_and_changes_nothing`（已送达不许被降级 + `not_found`）、群侧 `GroupMessageCancelOutcome` 三态另有 4 条。命令层只做归属校验与结局映射（`chat.rs::cancel_message`） |**PASS（2026-11-02 订正，原 FAIL 已过期）** 1:1 结局现在落 `code=DM_CANCEL msg_id=… outcome=… was_written=…`（`chat.rs:192`；群侧 `GROUP_CANCEL` 同处），判据 `lib_file_tests.rs:26` 钉住该码。原引的 `db/messages.rs:729/732` 行号已漂到 `set_message_status_with_code`（返回 `Result`，不再静默返回）|**PARTIAL**|
|F-MSG-015|取消一条群消息（按成员台账取消剩余成员）|PASS `chat.rs:130-133` 走 `cancel_queued_group_message`|PASS `partial_cancelled` 是一等结局；`delivered/remaining` 按成员算|待审|PASS `messageCancelNotice(res)` `TaskCenter.vue:168-174`，文案与气泡菜单共用一份| PARTIAL（2026-11-02 复核，**原引用有误已订正**）群侧取消的**机器判据**在 `db/cascade_tests.rs` 的四条 `GroupMessageCancelOutcome` 用例（`Cancelled{delivered,remaining}` / `PartiallyCancelled` / `AlreadyDelivered` / `NotFound`），不是原先写的 `-lie` 轮次 —— 那六轮（`poison-part-lie` / `resume-prefix-lie` / `kill-mid-lie` / `peer-freeze-lie` / `recv-readonly-lie` / `src-shrunk-lie`）是**文件传输的故障注入反向轮**，与群消息取消无关。**跨进程那半仍缺**：`stability-smoke-matrix.md` 自己就写着「离线成员上线后不该再收到」「已收成员必须仍显示已收到」两格只能人工，本机造不出来 |PASS `code=GROUP_CANCEL msg_id=… delivered=… remaining=…`（`chat.rs:171-178`）——**同函数内 1:1 与群不对称，正是 B1-F1 的证据**|**PARTIAL**|
| F-PRE-003 | 任务中心：行的生成与八个动作 | PASS 八个 `OperationAction` 全部映射到今天就存在的命令（`taskCenter.ts:44-64`），文件头第 3 条明确「动作只能是对已经存在的命令的引用——界面上一个点了什么都不会发生的按钮，比不给按钮更糟」 | PASS 取消下发动作真调命令（`TaskCenter.vue:142-159` `runAction` 一处 `busy` 门 + `try/catch/finally`，杜绝重复提交与卡住的按钮态） | 不适用(理由)：本层刻意**只出未完成任务**（`taskCenter.ts:19-21`），终态由气泡与 toast 说话；无历史视图是登记的边界而非缺失 | PASS 状态归一三档 `queued/running/blocked` + `blockedReason` 九个稳定短码，**未知码不上屏机器码**（`transferState.ts:62-82` 注释与实现一致） | PASS `taskCenter.test.ts`（含 `:341` `update_download` 行、`:349` 七档 phase 遍历） | ~~**FAIL** 取消结局不留痕（并入 **B1-F1**）~~ **已收口（5.16.38）**：`code=CONTENT_CANCEL` 两条结局各一行（outcome=no_live_rows / 真取消带 stopped+ledger_committed），判据 `every_cancel_channel_leaves_a_named_outcome` 第 5 格钉住；另边界注释已过期（**B1-F2**，`message_delete.rs` 文件头今天已改对） | **PARTIAL** |
| F-PLF-007 | 取消一次更新下载 | PASS `updater_cancel` 存在且被调用（`TaskCenter.vue:236-240`），取消后 `refreshUpdaterStatus()` 回真源补拉 | **PARTIAL** 不可逆边界**存在但无守卫**：`installing` 相位拒绝（`updater.rs:354-362`）依赖两处手抄字面量 ⇒ **B1-F3** | 不适用(理由)：更新器状态纯内存、检查与下载均用户主动，重启重走成本为一条命令 ⇒ 记 **B1-K2** 保留 | PASS 失败会抛进 `runAction` 的 `catch → toastError`（我第一轮误判为「无条件成功」，已撤回） | **FAIL**（2026-11-02 复核，结论不变、理由订正）「唯一断言」已不准确：现在至少三条源码级判据（安装交棒 BEGIN 在 `install` 之前、DONE 在其后、重启标记紧邻 `restart`；取消两结局计数），但**全部是 `include_str!` + 文本/顺序匹配，没有一条调用被测命令** ⇒ **B1-F3** 仍成立 | **PASS（2026-11-02 订正，原 FAIL 已过期）**「词表无 `UPDATER_CANCEL`」不再成立：`commands/updater.rs:364/387` 两种结局各一行（refused_installing / cancelled），判据 `lib_file_tests.rs:49` 按全串 `code=UPDATER_CANCEL outcome=` 计数为 2（只认码名前缀会把 `…_X` 也数进来，注释里记着这个坑）。同族其余取消通道（消息 / 文件 / 内容拉取 / 群历史）也各有码与判据 ⇒ B1-F1 在更新这条通道上已收口 | **PARTIAL** |
|F-PRE-011|改设置（主题 / 语言 / 中继策略 / 允许列表 / 通知开关 / 聊天样式）|PASS setter 先视觉生效再 `persistSoon()`（`useAppStore.ts:638-639`，连续拖动用去抖、非连续直写）|不适用(理由)：去抖合并不是「取消」语义，`cancel` 丢弃待执行已由 `defer.test.ts:87` 钉住|**PARTIAL** 时序风险已兜住（`:846-854` 两个 flush 出口 + `defer.test.ts:104`），但**写入真失败时无回滚**；且 flush 出口本身在 Tauri 窗口销毁下是否触发**无凭据**|**PARTIAL** 失败无任何提示；界面恒显「已应用」| PASS（2026-11-02 收口）「失败这一路零测试」不再成立：①命令层所有写统一走 `persist_setting`/`remove_setting`（5.16.49，比例判据守着唯一通道、失败日志带 key + `SETTINGS_WRITE_FAILED`）；②本批补底层行为 `settings_write_failure_is_an_error_not_a_silent_noop` —— 目标表不存在时 `db::set_setting` 必须报错（返回 `Ok` 等于「界面弹了已保存而一个字没写」）。变异反证：把 `set_setting` 改成吞错误 ⇒ 红 |**PASS（2026-11-02 订正，原 FAIL 已过期）** 留痕已落：设置写失败弹 toast 并走 `logFrontendError` 记 `code=SETTINGS_PERSIST_FAILED`（`useAppStore.ts:558`），判据 `designGuards.test.ts:6346`「设置落库失败必须上屏（B1-F4）」禁空 catch、要求词典两向与留痕句|**PARTIAL**|
| F-MSG-020 | 群消息发送与成员级投递（含部分成功与迟到 ACK） | PASS 一条群消息按成员各一行（`db/group_offline_queue.rs:7` `insert_group_outbox`） | PASS `cancel_queued_group_message` 七种结局，按**台账行**而非消息状态判定，已 delivered 的行不动（`:103-117` 注释与枚举） | PASS 逐行过期：在线成员的行独立放弃、离线继续按 7 天保留（INV-P04）；**迟到 Ack = `LateApplied` 只记账、不许把 cancelled 提成 delivered**（`:48` + `cascade_tests.rs:1188-1203`；failed 行上的迟到 Ack 同理 `:1336-1339`）；delivered 墓碑在 cancelled/failed 时**故意保留**，用来挡住"整条重发"的误判（`:81-83`） | PASS `group-delivery-changed` 在 Applied / LateApplied / 过期三处都发（`handle_group.rs:82-92`），注释写明「少了这一条，气泡的『已收到 2/5』会停在旧数字」；部分成功有 `partial_cancelled` 与 `someDelivered` | PASS 具名 DB 测试（`cascade_tests`）+ `group` 37 / `groupcrash` 26 轮（**新鲜度待比对**） | PASS `OUTBOX_EXPIRED action=partial-failed delivered=… cancelled=…`、`OUTBOX_ROW_DROP_FAILED`、`OUTBOX_OFFLINE_HELD`、`GROUP_CANCEL`，且行改成 failed 而非删掉——**删掉就再也说不清"谁没收到"**（`outbox_sweep.rs:249`） | **PASS** |
| F-MSG-030 | 1:1 消息接收与回执（"已送达"= 对端已持久化） | PASS `insert_message_if_new` 三态裁决首次/重复，不先查后写（`handle_messaging.rs:109-131`） | 不适用(理由)：接收是被动事件，无取消语义；发送侧的取消是 F-MSG-014 | PASS 解密失败**既不落库也不 Ack** ⇒ 发送方 outbox 保留 ⇒ 补发时用最新公钥重新密封且 `msg_id` 不变（`:91-98`，含 P0-2 的原始故障形态记录）；重复投递仍回 Ack（`:63-71`） | PASS 发送端超时后收到 `message-failed`；接收端按设计不显示不可解密内容 | PASS `dispatch_tests` 覆盖去重三态；Gossip 并发下未读与 `message-received` 各只一次（`:110-111` 注释所指） | **PARTIAL** 重复投递有痕（`:66-69` 专门区分"没收到"与"收到了但 ACK 丢了"）；~~解密失败零记录 ⇒ B1-F5~~ **已收口**：`code=DIRECT_OPEN_FAILED` + 5s 节流（`handle_messaging.rs:171-178`），不 Ack / 不落库的语义未变；判据并进了 `decrypt_failure_returns_before_any_ack_can_be_sent`（5.16.39 补的两条断言） | **PARTIAL** |
|F-MSG-040|撤回一条自己发的消息（1:1 与群共用同一命令）|PASS 判定走**单一** `protocol::recall_verdict(发送者, 我, kind, 会话, 对端, ts, now)`（`commands/chat.rs:345-353`），不是各处分头比；自聊直接拒；已撤回走幂等 `Ok(())`（`:358-360`）|不适用(理由)：撤回本身是不可逆动作，不该有"取消撤回"；它的中断边界是"帧已发出即不可撤"，这一条要在文案里说实话|**FAIL** 账本（`group_recalled_messages`）与物化（`UPDATE messages`）是**两笔独立写且都 `.ok()`**（`:373-374`），而幂等短路只看账本 ⇒ 账本成功/物化失败后重试也被短路，且**无启动对账** ⇒ 永久分裂 ⇒ **B1-F6**|PARTIAL 当次直接改缓存（`useChatStore.ts:2821-2827`）看起来成功；**重开会话走 DB 重查时正文复现**| PASS（2026-11-02 收口）「两笔写失败」不再是空白：B1-F6 已把墓碑/物化/会话预览并成**一笔事务**，本批补了**原子性判据** —— 抽掉第三步要写的父表造出「最后一步必失败」，断言**墓碑没被留下**、消息行一字未改（半成品状态一条都不许可见）。判据 `a_failed_recall_write_leaves_no_tombstone_behind`；变异反证：把事务拆成两笔提交 ⇒ 红并报「墓碑被提前提交了，重试永远补不上物化」，还原 `cmp` 相同 |**PASS（2026-11-02 订正，原 FAIL 已过期）** 两处 `.ok()` 已收成一笔事务 `db::apply_recall`（墓碑 + 物化 + 预览），失败经 `??` 上抛并带「撤回写入本机数据库失败（未生效，可重试）」；`files_tests.rs` 判据钉住「三个调用点只许调 `apply_recall`」且物化后紧跟预览重算 ⇒ B1-F6 收口|**PARTIAL**|
|F-FIL-001|发送一个文件（分片 / 校验 / 进度 / 取消 / 重试上限 / 磁盘满）|PASS 入口命令 + 分片循环；重试耗尽以 `FileJobEnd::GiveUp` 表达（「重试耗尽 / 明确不可重试的错误（发送侧放弃）」，`db/file_transfer.rs:121-122`）；进度落点 250ms 节流防 IPC 风暴（`handle_file.rs:387`）|PASS `file_send_cancels` oneshot 槽位，chunk loop `select!` 到即走 `Cancelled` 出口；**用户取消与对端取消共用同一条终态收尾** `apply_local_cancel`（`commands/files.rs:776-800`），`by` 只进日志、不新增状态列；群文件按前缀点亮**所有**在途槽位|PARTIAL 失败/超时/断链都能收口；**盘满这一格不自愈到"可续传"反而更糟** ⇒ **B2-F1**|**FAIL** 盘满时只说通用失败，说不出"空间不足"、也不提示"取消可释放空间" ⇒ **B2-F1**|PASS 10 组故障注入轮（dirty `.part`、崩溃后部分写、只读目录、改名失败、源缩小、同名多文件、100MB 中途停、发送方崩溃）+ 每轮 `-lie` 反向对照|PARTIAL 有通用错误串与 `ACK_STAGE_CHUNK_ABORTED` 等阶段名；**无 disk_full 具名码** ⇒ **B2-F1**；2026-11-02 补：发送前的**拒绝**（与自己聊、不是好友、不是普通文件）已配 `code=FILE_REJECTED action=send reason=self_chat_unsupported\|not_friend\|not_regular_file`（判据 `file_command_rejections_are_traced_not_silent`）。**disk_full 仍无具名码**（B2-F1 不变）|**PARTIAL**|
| F-FIL-002 | 接收一个文件（`.part` 续传 / TTL / 失败 / 取消 / 配额） | PASS 准入有闸：`inbound_quota_verdict` 按并发数与声明大小判定，超限打 warn 并拒（`network/file/receive.rs:112-117`）；续传只从**分片边界**起（`content/policy.rs:28-32`，半片必须重传否则哈希对不齐） | PASS `cancel_receive` 摘接收器 + **删 `.part`**，并记 `Cancelled ⇒ Rejected`（终态不自动重取），注释写明若不这样会「取消了又自己开始」（`receive.rs:923-936`） | PASS 写失败即 `fail_receive` + **回否定确认**，让发送端立刻停（`handle_file.rs:416-442`，注释记着旧行为"判死但谁也不告诉"导致整份空灌 5 次）；`FileDone` 按轮次 `done_is_current` 丢掉上一轮残留帧；启动把在途 `active` 落 `failed`（`db/file_transfer.rs:107`） | PASS 失败/取消/部分成功都由气泡与任务中心说；进度 500ms 落库、250ms 上报 | PASS `kill`/`freeze`/`disk`/`resume`/`stall` 等轮次 + `logger_persists_to_file_and_rotates` 一族 | PARTIAL 错误分支有具名码（`ACK_STAGE_*`）；缺 disk_full 分类 ⇒ **B2-F1** | **PARTIAL** |
| F-FIL-003 | 群文件按成员投递与台账 | PASS 群文件是**另一本账**（`group_files` / `group_file_recipients`），不在 `file_transfers` 里硬插幽灵行（`db/file_transfer.rs:186-191` FUNC-03 记着旧缺陷） | PASS 取消时本机为发送方按成员落 `cancelled`（`files.rs` 第 4 步）；接收侧单独分支处理，注释写明不处理会出现「界面显示已取消而接收器还在写 `.part`」的谎话（`:790-797`） | PASS 群文件 ACK 账本**持久化**，进程重启后由 30s tick 的 `replay_pending_group_file_acks` 补落终态（`outbox_sweep.rs:106-109`：这就是"跨进程恢复"的出口）；`sending` 行 10min 回 pending、7d 收尾 | PASS 群文件投递摘要 + `group-delivery-changed`；`some_delivered` 表达部分成功 | PASS `gfile` 28 断言的轮次（**新鲜度待比对**）+ `groupcrash` | PASS `FILE_OUTBOX_*` / `GROUP_CANCEL_*` 一族具名码 | **PASS** |
| F-CNT-001 | 按 cid 取回内容（缩略图/图片等） | PASS 有 `content_transfers` 台账与 `retry_content` / `cancel_content` 两条命令 | PASS 取消失真调命令，前端按结果分支（`TaskCenter.vue:217-228` 看 outcome 才选 kind） | PASS **有界退避**：`MAX_CONTENT_RETRIES=8`，2/4/8/16/32/60/60/60s 封顶，超限落 `Rejected` 终态不再自动重试（`content/policy.rs:11-26,76-92`），注释给了 Android 后台耗电与 OOM 的真机理 | PASS 任务中心有进度与 `blockedReason`（`retry_exhausted` / `waiting_retry` / `no_source` 等九个稳定短码） | PASS `contentpull` 40 断言轮 + `utils/taskCenter.test.ts` | PARTIAL **前半已过期（5.16.35，§4.0bt）**：`get_content_transfers` 现在把 `store::list` 的错误**上抛**并打 `code=CONTENT_LIST_READ_FAILED`（界面侧 `.catch(() => [])` 行为不变，但这一跳可查）；同一批还收口了 `store::get`（续传偏移）与 `list_resumable_for_peer`（心跳补拉清单）两处同族折叠 —— 它们当初**不被那把锚在 `db::` 前缀的棘轮看见**。剩下的只有"怪枚举文本在任务中心显示成「排队中」"那一格口径（§4.0bt 末段，待拍板） | **PARTIAL** |
| F-PST-001 | 数据库迁移 / 迁移前备份 / 降级拒绝 / 迁移失败 | PASS `run_migrations` 由 `user_version` 驱动，14 个步骤（`db.rs:265-284`） | PASS **降级直接拒绝**并明确「未执行任何迁移」（`db.rs:69-74`）；迁移前必须先做备份，备份失败就**在写任何东西之前停住**（`InitError::Backup` 文案 `:94-103`） | PASS DDL 单事务、失败整体回滚（`SchemaMigrate` 文案 `:104-114` + `migration_tests` 的 rollback 用例）；崩溃落在"步骤提交后、版本号前进前"这一窗口可被**幂等重跑**覆盖（各步都先 `column_exists` / `IF NOT EXISTS`）；空库旁有迁移备份时**不按首次安装生成新身份**（`state.rs:1763-1764`） | PASS 四种失败各有**有类型**的错误与 `code()`（`DB_DOWNGRADE` / `DB_BACKUP_FAILED` / `SCHEMA_MIGRATE_FAILED` / `DB_OPEN_FAILED`），文案双语、写明"原件未被删除/覆盖"、给出数据目录与日志目录、并让用户先复制数据目录（`db.rs:76-130`） | PASS `migration_tests` 覆盖回滚、降级拒绝、shape 恒等（`fresh_schema_alone_has_exactly_the_migrated_shape`）、以及「迁移加的列上的索引不许写进 SCHEMA」 | **PARTIAL** 4/14 步把「读 schema 失败」当跳过并继续前进版本，且迁移期只有 `eprintln!`（打包后不可见）、`BOOT_DB_STATE` 不记 `user_version` ⇒ **B3-F1** | **PARTIAL** |
|F-PST-002|缓存清理与 VACUUM|PASS 策略由 `retention_days`(3/7/30，None=永久) + `max_bytes` 组成，最旧优先（`storage/cache_cleaner.rs:55-92`）|PASS VACUUM 有**预算**且预算为 0 时中止并保持库完好（`vacuum.rs:113`、测试 `budget_zero_aborts_and_leaves_the_database_intact` / `an_abort_lands_close_to_the_budget`）|PASS 删除是**缓存语义**：文件没了由内容台账重新校验磁盘哈希决定是否重取（此条我**未逐行读到**，标待复验，不写成已证）；符号链接**显式跳过**（`walk_files`，`cache_cleaner.rs:101-110`，记着 2026-09-23 那条"跟随软链=永久删除"的数据丢失先例）|PASS 设置里有缓存策略与"立即清理"入口，清理结果回显（`channel.rs` 的 `get_cache_info` / `clean_cache_now` / `set_cache_policy`）| PASS（2026-11-02 复核）「细节覆盖待 B4 对账」**已过期**：`channel.rs` 有 4 条真空测试 —— `vacuum_only_when_the_freed_bytes_are_worth_rewriting_the_db`（阈值边界：0 删不 VACUUM、差 1 字节不 VACUUM、等于/远超才做）、`vacuum_note_keeps_wait_and_execution_apart`（**等锁**与**执行**两段时间在句子形状里分开 —— 处置相反）、`an_aborted_vacuum_never_reads_as_a_failure`（预算中止不算失败）、`vacuum_execution_timer_starts_after_the_lock_is_held`（执行计时从拿到锁才开始）。并发闸 `code=CACHE_CLEAN_ALREADY_RUNNING` 是**命令内分支**（要 AppState + 并发），只做了留痕、没有自动化用例 —— 这一点如实留着 |PARTIAL 清理有 `CACHE_CLEAN_ALREADY_RUNNING` 一类码；细节覆盖待 B4 对账|**PASS**|
| F-PST-003 | 崩溃后启动对账（上一进程残留） | PASS 启动跑四条：文件队列 `sending→pending`、孤儿 `sending→failed`、在途接收 `active→failed`、发送侧孤儿 `pending→failed`（`state.rs:1786/1799/1817/1832`） | 不适用(理由)：启动对账不是用户动作 | PASS 四条**各自带具名失败日志**，失败时明确写"可能仍显示发送中/接收中，需人工关注"（`state.rs:1792-1795/1808-1811/1823-1826`）；落 `failed` 而不是删行 | PASS 对账后的结果由气泡与任务中心照旧表达 | PASS 有 `startup_safety_tests` 与 `lib_startup_config_tests` | PASS `OUTBOX_ORPHAN_RECOVERED` / `TRANSFER_INTERRUPTED_RECOVERED` / `FILE_OUTBOX_RECOVERED` / `FILE_TRANSFER_ORPHAN_RECONCILED` 四个具名码，各带 count | **PASS** |
| F-OBS-004 | 单连接与取锁纪律（全局正确性机制） | PASS 全仓**单条** SQLite 连接（`state.rs:1063` 的 `DbLock`），`db_hold.rs:484-513` 有自守卫禁止退化回裸 `Mutex<Connection>` | 不适用(理由)：非用户动作 | PASS 阻塞池纪律（INV-P34）+ 四条启动对账都在锁外 emit | 不适用(理由)：非用户动作 | PASS `check-lock-scope.mjs` 五条判据（含"判不了就算 FAIL"）逐取锁点判，且有夹具自证 | **PARTIAL** 脚本自述盲区（`check-lock-scope.mjs:57-73`）：非 `emit*` 名字的跨函数 emit、`&dbc` 传参、改名逃离 `db*` 的锁、宏生成码、以及其余 ~55 把锁的争用对**全部不在视野**（属另一轮） | **PARTIAL** |
| F-PLF-008 | 更新链：检查 → 下载 → 校验 → 安装 → 重启（含取消） | PASS 六个命令都在注册表里（`updater.rs` 12 处命令属性）；取消后 `refreshUpdaterStatus()` 回真源补拉（`TaskCenter.vue:236-240`） | **PARTIAL** 取消在 `installing` 相位被拒（`updater.rs:354-362`），但这条**不可逆边界只有文本断言守着** ⇒ **B1-F3** | 不适用(理由)：更新器状态纯内存、无持久化（**B1-K2**），检查与下载都是用户主动动作，重启重走成本为一条命令 | PASS 失败会抛进 `runAction` 的 `catch → toastError`（`TaskCenter.vue:154-155`）；`InstallingPhase` 的 `Drop` 防止命令 future 被丢弃后相位永久停在 `installing`（`updater.rs:379-390`）——那会让取消永远被拒、界面永远转圈 | PASS `updaterManifest.test.ts` 断言每个平台条目都带签名；`install_phase_is_not_cancellable` 是文本断言（见 B1-F3） | **PARTIAL** `code=` 只有 `UPDATER_DOWNGRADE_BLOCKED` / `UPDATER_INSTALL_ABORTED` / `UPDATER_INSTALL_FAILED`，取消与下载失败无码 ⇒ 并入 **B1-F1** | **PARTIAL** |
| F-OBS-005 | 更新包完整性与签名 | PASS 由 `tauri-plugin-updater 2.14` 原生校验（`src-tauri/Cargo.toml:92`） | 不适用(理由)：非用户动作 | 不适用(理由)：同上 | PASS 签名类失败被单独归类并成人话（`src/updater/service.ts:71` 把 `签名/signature/verify` 归成一档） | PASS 三重凭据：① `tauri.conf.json` 的 `plugins.updater.pubkey`（minisign 公钥）与 `latest.json` 端点；② `scripts/updaterManifest.test.ts:38` 断言每个平台 `signature.length > 20`；③ CI 的 tag-only preflight 逐项校验私钥（长度 348、base64 合法、以 `untrusted comment:` 开头、私钥与密码配套），错一样就 `::error` 并停（`.github/workflows/build-macos.yml:54-93`） | PASS 失败分类到「签名」这一档后有专门文案 | **PASS** |
| F-IDL-001 | 好友公钥的学习、轮换与安全码核验 | PASS `update_friend_pubkeys`（只填空）/ `replace_friend_pubkeys`（显式确认后覆盖）/ `get_safety_number` 三条命令都在注册表里 | 不适用(理由)：密钥接受/拒绝不是「取消」语义；用户拒绝的手段是不同步并删好友 | PASS 只填空的 `COALESCE` 写法令一次伪造广播最多抢填一次而**不能永久改写**（`db/friends.rs:40-63` 的理由成立）；轮换闭环读完：候选必须**已被观察到**（`pending_key_rotations`）、必须仍是好友、**必须用户确认**——注释写明「自报公钥来自网络，自动覆盖等于任何同 ID 的广播都能冒充好友（**E2EE 被击穿**）；候选已通过**新私钥的 Hello 自验签**再加用户确认才允许覆盖」，且同步后**忘掉内存 peers 的旧绑定**（`forget_peer_identity`），下次 Hello 以新密钥验签通过、收发恢复；代价是「错钥匙会一直错到删好友」——**这是有意的**，不是缺陷 | PASS 新候选会登记为 `PendingKeyRotation` 并 emit `friend-key-changed`，只对好友生效、同候选去重（`network/transport/peer_registry.rs:39-51`；`lib_friend_identity_tests.rs:423-429` 有断言），前端弹「同步新密钥 / 删除好友」横幅（`src/stores/useChatStore.ts:150`） | PASS `lib_friend_identity_tests` 有源码断言族、`peer_state_tests.rs:47` 钉住 peers→friends 的回退顺序 | PARTIAL 换钥有事件但无具名 `code=`；**而分叉窗口内的解密失败完全无记录**（并入 B1-F5）⇒ 分叉本身另有残余见 **B1-K4** | **PARTIAL** |
|F-PST-004|删除会话 / 清除聊天数据|PASS 两个命令都在注册表；删会话有**二次确认弹窗**（`src/components/ConversationList.vue:318-328` 的 `confirmDeleteConv` 读 `pendingDelete`），成功/失败都有 toast|不适用(理由)：删除是原子的用户意图；它的中断处理是**先取消在途发送**（`commands/chat.rs:1383-1386`）|PASS 单会话：乐观移除**带回滚**（`src/stores/useChatStore.ts:2113-2132`，失败 `throw e` 恢复会话行与消息缓存）；群会话写**删除边界**（逻辑时钟，不是墙上时钟）使他人历史重放不得回灌（`chat.rs:1390-1394`）|PASS 成功 toast 带会话名；清空数据有删除行数日志（`favorites.rs:560-563`），且**故意不用大事务**以免握锁数秒把设置窗口卡死（`:523-527`）| PASS（2026-11-02 收口）清表清单与 schema 现在**双向对账**：从 `db.rs` + `content/store.rs` 现解析全部表名，每张表必须在「整表清 / 局部清（settings、conversation_clocks）/ 显式豁免（friends、favorites，各带理由）」之一；清单里点名而 schema 没有的表也红。判据 `clear_chat_data_covers_every_table_or_says_why_not`（B3-F2 的修法）。**已收口**：两张台账表（`group_file_acks` / `group_recalled_messages`）在清单里，`content_transfers` 也不再漏（它建在 store.rs，原先按 db.rs 数表看不见） |PARTIAL（2026-11-02 部分收口）清数据「记录已清但部分文件没删掉」这一结局现在带 `code=FAVORITE_REJECTED action=clear_data reason=partial_fs_error`；**删除成功仍无具名码**（成功路径本就不是诊断缺口），两张台账表不被清的 **B3-F2** 仍未动|**PARTIAL**|
| F-MSG-050 | 已读回执（1:1 与群）与未读清零 | PASS `mark_read` 把 6 段 db 读写各自进阻塞池，网络等待留在锁外（`commands/chat.rs:1246-1248` 记着 R-18 与 A-14 的教训） | 不适用(理由)：已读是单向通知，没有取消语义；重复调用由 `upsert_pending_read` 的 **max 语义**吸收 | PASS `pending_reads` **持久化**（`:1293-1300` 注释明写「进程重启后内存丢失时可从 DB 恢复」）；`try_send` 不论成败都保留 pending（`:1281-1287` 写明「Ok 只代表进了 mpsc，不代表 write_frame 成功」）；自聊直接短路，避免留一条永远排不掉的回执（`:1260-1265`） | PASS 发送方气泡回执随 `read_receipts` 与事件更新；未读清零同步在库与界面 | PASS `read_receipt.rs` + `read_receipt_tests` 覆盖协议侧；**未读徽标的上屏本轮拿到真渲染读数**：`--only=convbadge` ⇒ **9/9 绿**，含一条反向对照「三态全清时名字恰好等于群名、零枚徽标（证明①不是恒过）」 | PARTIAL 持久化那笔 `upsert_pending_read(...).ok()` 会吞失败 ⇒ 重启后丢一条已读；并入 **B4-F1** | **PARTIAL** |
| F-PRS-001 | 节点发现、启停与连接/重连 | PASS `start_network` / `stop_network` / `set_channel_enabled` 等命令在注册表；启停返回**新的运行状态快照**（`src/api/index.ts:106-110` 注释：发起窗口零额外 IPC） | PASS `network::start` 那批连接/监听任务有**显式 `stop()` + `await_tasks()`** 生命周期（`worker_supervisor.rs:13-14` 正是以"重启会把用户关掉的局域网又弄起来"为由把它们排除在监督外）；`transport` 用 `watch` 关闭并 `break` 退出 | PASS 心跳 5s、连接超时 5s、握手超时 5s；局域网自启退避**有测试**（`network/mod.rs:484` `lan_autostart_backoff_grows_then_caps_at_thirty_seconds`） | PASS 运行状态只有**一个快照** + 一个带载荷的事件（`src/api/events.test.ts` 有同名回归「运行状态只能有一个快照 + 一个带载荷的事件」） | PASS 有 `lanoff` 26 轮（关局域网后行为）+ `dial`/`handshake`/`listen` 测试族；**真实多网卡组合 BLOCKED**（本机无法构造） | PARTIAL 掉线/不可达有 `OUTBOX_OFFLINE_HELD` 一类具名码；链路侧码需在 B4 全量对账 | **PARTIAL** |
| F-OBS-006 | 常驻后台任务的监督（worker supervisor） | 不适用(理由)：非用户动作 | 不适用(理由)：非用户动作 | PASS 每 10s 判 `is_finished`、同一 worker 重启上限 `MAX_RESTARTS`，超限只留 `WORKER_GIVEUP` 并要求重启应用（`src-tauri/src/worker_supervisor.rs:18-20`）；`verdict()` 是纯函数（`:85-86`），名单单一事实源 `RESIDENT_WORKERS`（`lib.rs:463` 一处注册） | PARTIAL 用户看不到这一层；只有日志/诊断包可查——这与"界面一切正常、没有任何信号"的原始缺陷相比已是**有信号**，但信号不在界面上 | PASS `verdict` 纯函数 + 源码断言钉住 5 个启动点（`:325-329`） | PASS `WORKER_GIVEUP` + error 行；且它防备的正是"循环体 return/break"那一格 \| **PARTIAL** 名单只有 5 个，第 6 个常驻循环（每小时 `.part`/中继/停滞接收器清扫）既不在名单、也不在"刻意不碰"的登记里 ⇒ **B4-F2** | **PARTIAL** |
| F-RTG-002 | 中继转发授权与会合（跨网段/跨中继） | PASS 四条策略 `off` / `friends` / `allowlist` / `all`，默认 `all` 是为了**不改变传播语义**（`src-tauri/src/mesh/relay_policy.rs:1-17` 写明理由并落 ADR-0016）；三条判据（目标不转发 / TTL / 授权）收在纯函数 `should_forward` 里 | 不适用(理由)：转发是**逐信封**判定，停用即策略改 `off`；没有「取消某一封信」的语义 | PASS 会合占空比被钉成**两条不等式用例**（`network/transport/relay.rs:550` `relay_window_covers_round_period`）：① 窗口 ≥ 2×轮周期（否则两端相位互补时每一轮都错开、永久配不上）；② 窗口 +5 < 服务器 `WAIT_TIMEOUT_MS`(30s)（否则服务器主动关闭会被读成 EOF，被归类成口令/版本不匹配的**假指控**）。两条都写清了失败形态 | PASS 设置里可选策略；`relay.connected` 进运行快照；N 中继的计数曾被 `file_relay.rs:11-17` 记录为**永远 0**（读的是已删的 `active_sends`），现改为数 `path_kind == Relay` 的活跃链路 ⇒ 界面那句从此是真话 | PASS `should_forward` 有 **12** 个真值表用例（`relay_policy.rs:213-481`）+ 占空比用例 + `relay_tests` / `route_tests` | PARTIAL **relay/mesh 家族 0 个具名 `code=`**（实测 grep 为空），只有 3 处自由文本日志；而 `Rejected`（口令/版本不匹配）与超时恰恰是「为什么连不上」最常要查的 ⇒ 与 B1-F1 同族，此处只登记不另立案 | **PARTIAL** |
| F-PLF-009 | 平台外壳：托盘 / 系统通知 / 退出与重启 | PASS 托盘四项（显示 / 免打扰 / 重启 / 退出，`src-tauri/src/tray.rs:434-520`）+ macOS 菜单经 `menu://*` 桥到前端（`src/api/index.ts:992-1009`） | 不适用(理由)：托盘与通知不是取消语义；「退出」是不可逆动作，其边界由 `app.exit(0)` 定义 | PASS 退出顺序有注释修正过：原实现是「spawn 里 await `network::stop` 之后才 exit」，现正常路径仍走 `app.exit(0)`（让插件有机会保存窗口状态），另有守卫覆盖 exit 收尾（`tray.rs:476-491`）；重启走 `process::restart` 一族 | **FAIL** 通知**从不查询系统权限**（全仓 `is_permission_granted` 零命中），且发送失败多为 `let _ =` ⇒ 系统关掉通知后开关仍是「开」、用户收不到也查不到 ⇒ **B4-F3** | PASS `lib_startup_config_tests.rs:251-263` 钉住「渲染层完全卡死时必须发系统通知」与 `notify_enabled` 同键；`lib_window_tests.rs:994` 同类断言 | PASS（2026-11-02 复核，**原句已过期**）通知失败不是「无码无记录」：`notifications.rs::log_result` 写 `code=NOTIFY_SEND_FAILED`、权限闸写 `code=NOTIFY_PERMISSION_DENIED`，且早有判据（`notifications.rs` 内 `body_of(…"fnlog_result(")` 那条）钉住。托盘/退出侧仍是「有日志但无码」—— 那半照旧 PARTIAL，不属于本格这次能收的范围 | **PARTIAL** |
|F-PRE-012|设置 11 节分域验收（profile / general / notifications / appearance / network / files / storage / storageFiles / security / about / reset）|PASS 11 节都在 `src/router/settings.ts` 的 `SETTINGS_SECTIONS` 里且深链可达；**每节的写入通道逐个点过**：网络用 `app.setChannelEnabled` / `setRelayPolicy` / `toggleRelayAllowlist` / `startNetwork` + `api.*`（失败走 `toastError`）；外观/语言/中继开关走共用 `persistSettings`；文件/存储用专用命令（`setDownloadsDir` / `setCachePolicy` / `cleanCacheNow` / `exportChatText`）；重置用 `app.resetDefaults` + `chat.clearAllData`，**各有 App 内确认框**且自己接住异常（`ResetSection.vue:29-40,49-56` 记着"原实现用 window.confirm，样式与 App 脱节"）|不适用(理由)：设置项不是可中断的长任务|PARTIAL 共用通道失败静默（**B1-F4**）；专用命令会把错误上屏|PARTIAL 同上——外观/语言/中继这几项失败时界面仍显"已应用"；重置/清空有二次确认|PASS 三条现成回归都在 `src/api/events.test.ts`：「设置变更事件两端都在」「每个改设置的后端命令必须传 `origin`」「`settingsDirty` 回灌守卫不得复活」（我跑过该文件，17/17）| PARTIAL（2026-11-02 再收一层）B1-F4 那半早已落地；本次把 13 处写设置 + 1 处删设置**统一**走 `persist_setting` / `remove_setting`：失败时日志带 `code=SETTINGS_WRITE_FAILED key=…` / `code=SETTINGS_RESET_FAILED key=…`，给用户的文案也点名是哪一格（以前只有一句 `database is locked`，既不知道哪一格、日志里也没有）。判据 `settings_writes_go_through_the_named_code_helper`：唯一允许直调 `db::set_setting` / `db::delete_setting` 的位置是两个 helper 体内（比例判据 + 剥注释） |**PARTIAL**|
|F-GRP-001|群管理：建群 / 邀请 / 移除成员 / 移交群主 / 改名 / 退群|PASS 六个命令都在注册表；**出站授权**逐个读过：`group_add_member` / `group_remove_member` / `transfer_group_creator` / `rename_group` 都判 `group.creator != s.device_id` 并各自给中文原因（`commands/groups.rs:190-192` 等）|不适用(理由)：群管理是即时命令，没有可中断的长任务；被移出的成员由 `GroupMemberRemoved` 帧告知|PASS **入站也授权**：`handle_group_rename` 里 `g.creator == from` 才接受并注明「只接受群创建者的改名」（`network/transport/group_membership.rs:6-20`），外层还有 `from != peer_id` 的防冒充判据（`handle_group.rs:129-131`）；成员变化后 `resend_group_key_to` 重发群密钥|PASS `groups-updated` 事件刷新界面；被移出/群主变更各有独立帧（`GroupMemberRemoved` / `GroupCreatorChanged` / `GroupMemberLeft`）| PASS（2026-11-02 收口）授权**两半都有判据**：存储层早有行为测试（`group_name_only_updates_for_the_recorded_creator`、`set_group_creator_updates_creator_only`）；命令层新增**顺序判据** `group_management_authorization_is_checked_before_the_write` —— 改名/转让群主/退群三条越权闸必须在写调用**之前**，转让另要求「不许转给自己」「目标必须是成员」也在写之前。变异反证：把「只能转让给群成员」挪到写库之后 ⇒ 红并报「必须在写库之前」。⚠️ 命令层是**形状**判据（拿不到 AppState），语义由存储层那两条行为测试兜住 |PARTIAL ~~改名后 `db::rename_group(...).ok()` 吞掉写失败~~ **两处调用点今天现读都是 `if let Err(e)` + 留痕**（`group_membership.rs:23` 走 `log_write_failure`；`transport.rs:1472` 走 `code=GROUP_SYNC_WRITE_FAILED`）。~~群管理路径无具名 code=~~ 也过期：群读那一族今天有 6 个码（§4.0bu 那批）+ `GROUP_SYNC_WRITE_FAILED`。仍然成立的是**界面侧不区分「改名失败」与「改名成功」**：写失败只进日志，群名照旧显示旧值 ⇒ 与 §4.0bq A 档同一次拍板|**PARTIAL**|
| F-FIL-004 | 共享目录浏览与下载（含中继兜底） | PASS `ShareTreeRequest/Response` + `ShareFileRequest` 两个方向都在注册表；**服务方双好友判定**：既要求「声称的 requester 是我好友」又要求「提出这条链路的对端也是我好友」（`network/transport/handle_share.rs:303-312`，注释记着"`from` 自报可伪造"）；请求方无链路时会尝试中继，**没有任何邻居接住就返回 Err**（`commands/share.rs:199-206`，注释记着旧实现 A1：返回 Ok、界面留一条"你正在下载"而请求从未离开本机） | 不适用(理由)：请求本身是即时帧；真正的传输阶段走标准文件通道，取消归 `cancel_file_transfer`（F-FIL-001/002） | **PARTIAL** 请求发出后若对端始终不推流，聊天里那句「你正在下载…」不会被收回（请求侧无 pending/超时）；但**没有卡住的进度条**——任务中心只列真实传输 → 属文案级瑕疵 | PASS 服务方那条提示用「请求下载」而**不是**「下载了」，理由写在 `handle_share.rs:329-331`：此刻尚无任何成功证据，写成完成时态就是一句可能被证伪的陈述 | PASS **路径安全有三道**：① 服务方 `canonicalize` 两侧后判 `starts_with` + `is_file()`（`:320-325`，这正是"词法前缀不是沙箱"的正解）；② 接收侧文件名一律过 `safe_file_name`（只允许 basename，拒 `/`、`\\`、`.`、`..`、NUL，`file/share_walk.rs:307-316`）；③ `transfer_id` 也被白名单化 `[A-Za-z0-9_-]{1,64}`，注释写明它会被拼进落盘路径且 `File::create` 会截断（`:318-335`）。有穿越用例（`commands/logs_tests.rs:765`） | PARTIAL share 侧无具名 `code=`（并入 B1-F1 族），但 A1 那类"假成功"已被明确修掉 | **PARTIAL** |
|F-OBS-007|日志面（19 条）与辅助窗口生命周期|PASS 读/清/位置/上次退出/诊断包/前端心跳与慢操作上报都在注册表；**开窗命令全部 `#[tauri::command(async)]`**（`commands/logs.rs:662/741/808/1114/1158/1275`）|不适用(理由)：读日志与开窗都不是可中断的长任务|PASS 开窗走**单一入口** `ensure_aux_window`（单例 + 串行创建，注释记着「连点会出怪事」的来源）；四个 `open_*` 是**同一范式**（读了 `open_settings_window` 本体）：几何按主窗口算（`aux_window_geometry`）、`AUX_WINDOWS_RESIDENT` 决定常驻还是销毁、各自加载自己的入口（`settings.html`）——注释引着用户 2026-09-12 的原话「PC 端的设置页面可以按照这种布局，弹一个单独的窗口」（参考图是左侧窄导航 + 右侧内容）；常驻/销毁逐窗登记（常驻＝群任务/预览/外链，销毁＝设置/日志）；`decorate_aux_window` **只把 AppKit 那几行投回主线程**、命令本身不跑主线程（`:240-261` 同时解释了 macOS 的 AppKit 约束与 Windows「建 WebView2 会在调用线程泵消息 ⇒ IPC 重入 ⇒ 主线程永久挂死」，并记下 2026-09-20 真机"点设置整个界面无响应只能杀进程"）；`run_on_main_thread` 只入队，而 CreateWindow 走同一队列**且先入队** ⇒ 拿到 `ns_window()` 时不可能为空|PASS 日志窗口 + `get_log_locations` 给出三条真实路径（多实例 `gosslan-1.log`），注释写明"前端不许自己拼——差一个数字就是别人的日志"；诊断包导出回报 `redactions` 次数|PASS `logs_tests` 有路径穿越与 `sanitize_file_name` 用例（`:765`）；`lib_window_tests` 有窗口源码断言|PASS（2026-11-02，5.16.44 收口）`Logger::clear()` 清完内存环与两份文件后**写一行 `code=LOGS_CLEARED` 并落盘** ⇒ 用户清过日志再报障时支持侧看得出「本来可能有东西」；崩溃现场文件仍不参与轮转、也不被 clear 删除。判据 `logger_clear_empties_memory_but_leaves_a_marker`（断言清空后**恰好剩一行**且落盘含该码）。注：本格原引用的 `logging.rs:929-936` 是旧行号，以函数名为准（行号会漂）|**PASS**|
|F-OBS-008|外链（导入 / 导出 / 清理）|PASS 6 条命令在注册表；URL 导入由**后端**拉取（注释写明是为了避开 WebView 的 CORS），导入前 `validate_external_url` 只放 http/https 且 host 非空（`commands/external_links.rs:41-48`，注释记着"等于把一条本机攻击面交给用户随手粘贴的字符串"）|不适用(理由)：一次拉取，10s 超时就是它的中断边界|PASS 三重收口：**10s 超时** + **重定向限 3** + **流式累计截断**（`content_length` 预检之外，还有逐块累加、超 256KB 立即中止，注释写明"不能先 `bytes()` 再量大小 —— 没有 Content-Length 的服务端可以先把几个 GB 拉进内存"）；上限：20 条链接 / 32 字符名 / 256KB 导入|PASS 所有失败都是具体中文 Err（HTTP 状态码、超限多少、非 UTF-8）；导出回报真实路径供移动端交给系统保存框|PASS 删除闸是**纯函数** `is_export_artifact_path`（`external_links.rs:297-308`）：要求**父目录恰好等于** `cache/exports` + 文件名形状 + 不含 `..`，并明确写下"不能用 `Path::starts_with` 当安全闸：`cache/exports/../../x` 也会通过"| PARTIAL（2026-11-02 部分收口）外链的四类失败/拒绝已配码：`code=LINK_ACTION_REJECTED action=clean_export reason=outside_export`（**安全信号**：让本机删导出目录外的文件）、`action=import reason=http_status\|too_large`（两处超大中止：Content-Length 预检 + 流式累计）。判据 `link_and_profile_failures_carry_named_codes`。剩余：`导入文件读取失败/不是 UTF-8/线程池中断` 仍是自由文本 |**PARTIAL**|
|F-PLF-010|文件另存 / 复制 / 剪贴板 / 预览（helpers 面）|PASS 7 条命令在注册表；`save_media_as` 的 `destination` 来自用户从系统另存框选出的完整路径，**不是**把远端文件名拼进去|不适用(理由)：单次文件操作；大文件另存进阻塞池|PASS msg→本地路径的解析**只有一处** `resolve_media_path`（`commands/helpers.rs:159-163` 明写"安全边界必须只有一处"），并给出 `Present` / `Unknown` / `Gone` 三态、各自返回具体 Err；Android `content://` 复用 `copy_file` 已验证的 ContentResolver 分支|PASS 失败都是具体 Err；`media_present` 对未知行返回 true（已登记的宽松口径）| PARTIAL（2026-11-02 部分收口）另存的**字节通道**现在三条：超限拒绝不留半截（原有）、`save_data_file_writes_exact_bytes_and_never_leaves_a_half_file`（写出的字节逐一相同含 NUL / 非法 base64 在写前失败 / 目录不存在必须报错——返回 `Ok` 就是「界面说已保存而磁盘上没有」）。变异反证：把 `fs::write` 的错误吞掉 ⇒ 红。**仍缺**：`resolve_media_path` 只有**源码形状**用例（`in_flight_media_is_not_reported_as_deleted` 钉住 `file_receivers` / `group_file_receivers` / 「仍在接收」三件事），没有**行为级**用例（吃 `&AppState`，要造 DB 状态，而本仓现无测试用 AppState 构造器）（2026-11-02 订正：原句「没有独立用例」会被读成一条都没有）；它的安全半边 `path_under_any` 已有含 `downloads_evil` 前缀绕过的反例测试 |PARTIAL 无具名 `code=`（并入 B1-F1 族）|**PARTIAL**|
| F-MSG-001 | 发送一条消息（text/code/file/merge/reaction/remind/remind_ack/recall/render） | PASS 自聊在最前面分流（下面的好友/公钥/加密/outbox 对自聊都不成立）；kind 白名单 + **逐类载荷预校验**（merge/reaction/remind/remind_ack/recall/render 各调 `parse_*_payload`，注释：畸形载荷不该变成对端一条折不出来的事件）；`remind`/`remind_ack`/`recall`/`render` 还要**目标真实性**（否则对方点开通知会定位到幽灵消息）；好友检查在公钥查找之前 | 不适用(理由)：发送是单次提交；"还没送出去时改主意"归 F-MSG-014（排队中取消）与 F-FIL-001（文件） | PASS **消息行 + 离线队列在同一 `unchecked_transaction`**（`db/messages.rs:47-73`）⇒ 发送侧"有消息没队列"的崩溃窗口是关的；`msg_id` 取自 Gossip 信封、本地/Gossip/outbox **三处同一个** ⇒ 接收方跨路径去重（防建链竞态窗口的重复投递）；**先入队再投递**（INV-003），注释记着旧顺序下心跳 `flush_outbox` 的竞态 | PASS 对端能力位不足时**不发**并给可照做的人话（`kind_blocked_hint`），且区分"不知道（多半只是离线）"与"它自己声明过不支持"，避免把离线说成"版本较旧"的**假指控**；静默事件（表情回应等）不顶会话、不改预览，注释写明漏掉的症状是"回个表情把会话顶到最前、摘要变成一段 JSON" | PASS `dm_required_features` / `dm_allowed_by_features` 是**唯一**判据（1:1 侧额外要求对端具备"能吃任意 wire kind"的声明位）；`dispatch_tests` + `outbox_tests` + default/poison 轮覆盖 | PARTIAL 失败都以具体 Err 返回；但 `sending→sent→delivered→read` 的**转移本身没有具名码**（并入 B1-F1 族） | **PARTIAL** |
|F-MSG-060|首屏读取与历史分页（`get_messages` / `get_latest_messages` / `get_conversations`）|PASS 三处都在 `spawn_blocking` 里（注释：标了 `(async)` 的同步 fn 仍跑在 tokio worker 上，留在 worker 等锁就是拿稀缺资源换排队位置）；`limit` 夹到 1..500、`offset` 取非负|不适用(理由)：纯读操作|PASS 只读，不产生需要恢复的状态；一次失败在下次成功读时自愈|**FAIL** 三处都是 `db::…().unwrap_or_default()` ⇒ 读失败变成**空页/空列表**；会话列表整个消失时最像「数据被清空了」⇒ **B1-F7**| PASS（2026-11-02 补上判据）**行为 + 接线两半都钉住**：库坏了（表都不在）时 `db::get_messages` 必须 `Err`（不许折成 `Ok(vec![])` —— 那会被画成「一条记录都没有」）；命令层必须包成 `消息页读取失败: …` 且体内不得出现 `unwrap_or_default()`。判据 `broken_db_reading_messages_is_an_error_not_an_empty_page`（行为 + 源码位置两半） |**PASS（2026-11-02 订正，原 FAIL 已过期）** 三处都已 `?` 上抛并带中文前缀（如 `get_conversations` → 「会话列表读取失败」，`chat.rs:1227`），不再 `unwrap_or_default`；判据 `broken_db_reading_messages_is_an_error_not_an_empty_page` 钉住「库坏了必须 Err」|**PARTIAL**|
|F-FRN-001|好友申请：发送 / 同意 / 拒绝 / 删除|PASS 发送侧先挡「空 / 自己」；**同意路径只有一份实现**（`commands/mobile_picker.rs:363-371` 说明两个入口都要走它，否则会造出「我这儿有他、他那儿没我」的**单边好友关系**——用户 2026-09-12 实测过）|不适用(理由)：申请与同意都是即时消息，没有「取消」语义；拒绝即终止|PASS **先登记再发**：好友申请没有回执，链路一抖就静默丢、而界面照样显示「已发送」（2026-09-12 真机复现过）⇒ 登记后由建链/Hello 补全时重发；`or_insert` 保证连点几次**不重置**补发间隔；`FriendAccept` 也有**唯一**发送实现 + `flush_pending_friend_accept` 重发路径（注释："两处各写一份的话，重发的那份迟早会漏掉定向/重签/加密"）|PASS **缺对端公钥时绝不静默**：warn 一行 + 返回 Err，并写明后果（本地已加好友但回执发不出 ⇒ 单边成立）；同意/拒绝后清 pending|PARTIAL（2026-11-02 订正）**自动化轮次仍无**，但「跨进程始终没有证据」已过期：2026-10-31 深夜有双实例真机读数 —— A 走界面加好友 → B 收**真帧** `收到跨跳好友申请` → B 同意 → A 收 `收到跨跳好友同意`，两侧库各 `friends=1 / conversations=1`，重启后仍在、`friend_req:` 行清空（`docs/acceptance/stability-smoke-matrix.md` 第 135 行起的「好友申请真链路」）。缺的最高一档是**可回归的自动化**轮次（§13 第 7 项，是否给待发队列加注入钩子待拍板）⇒ 仍 PARTIAL| PARTIAL（2026-11-02 复核：原句「有 warn 但无具名 code=」**已过期**）本族今天已有一批具名码：`FRIEND_ACCEPT_UNSOLICITED`、`FRIEND_REQUEST_AVATAR_DROPPED`、`PENDING_REQUESTS_FULL`、`FRIEND_REQUEST_RESTORE_FAILED`，本次再补 `FRIEND_AUTO_ACCEPT_FAILED` / `FRIEND_ACCEPT_RETRY_FAILED` / `FRIEND_ACCEPT_RETRY_EXHAUSTED`（判据 `friend_accept_failures_carry_named_codes`）。仍无码的：申请**发送**侧的下游失败与「拒绝」回执补发的终局（后者本身是 F-FRN-003 的语义缺口） |**PARTIAL**|
|F-GRP-002|群公告与群任务（创建 / 改状态 / 改结构 / 归档 / 删除 / 公告列表）|PASS 标题长度、状态白名单、**指派人必须是群成员**（`check_todo_assignees`）都校验；优先级/类型只在**给了值**时校验并覆盖，只改状态不会把优先级重置成「常规」；**类型非法时明确拒绝、不静默回落**——注释写明「静默回落会让『界面给出一个后端不认的值』变成一条悄悄存成普通任务的需求，而用户看不出自己选错了」；`custom_category`/`custom_icon` 只在 `category=custom` 时保留、其余由服务端清空|不适用(理由)：都是即时定义消息（LWW per `todo_id`），没有取消语义；删除用显式 `deleted` 标志|PASS **鉴权三档**（`commands/group_files.rs:463-477`）；**`todo_id` 用随机 `todo-<uuid>` 而不是创建事件的 msg_id**——因为后续每次改都是「重新发一份定义」、必须引用同一个键，而 msg_id 每次都会变：todo 创建者或群主全权；**被指派人只能改状态与指派人、不能改结构**（标题/描述/图片/删除）；其余无权。**`creator` 与 `done_at` 都不从参数来**：前者服务端从库里最新定义回填（否则传别人的 creator 就能改别人的任务），后者在**首次**完成时记权威时间戳、重复保存沿用原值（否则改个标题就重置 7 天归档计时，且客户端可伪造完成时间绕过自动归档）；LWW 语义使乱序到达也收敛|PASS 群任务有独立窗口与任务板；徽标**只由前端 `utils/todos.ts::foldTodos` 折叠一份**，后端只回 `kind IN ('todo','todo_update')` 的原始行（注释：用内存缓存算徽标会让「没缓存的群没有数字」，那是假状态）|PARTIAL（2026-11-02 订正）**群待办不再算零证据**：ghsync 轮（41 断言）断言群任务行跨实例落地（kind=todo、todo_id 与编号原样），重连补拉那半另判了离线期间新增的任务；但那走的是**历史补拉**，不是在线广播。**公告**的跨实例投递仍零证据（群轮与 ghsync 轮都没种公告）| PARTIAL（2026-11-02 部分收口）本行的**拒绝**族已配码：指派了非成员、改任务的四类越权、非终态归档 ⇒ `code=GROUP_ACTION_REJECTED group=… action=todo\|todo_edit reason=not_member\|not_authorized\|state_refused`（`commands/group_files.rs::reject`，判据 `group_command_rejections_are_traced_not_silent` 逐对断言 9 处）。**输入格式校验**（空标题/超长/非法状态值）刻意不记日志 —— 那是用户当场看得懂的反馈。剩下的无码面是发送内核自身的失败臂 |**PARTIAL**|
| F-MSG-070 | 聊天记录搜索（关键词 / 发送者 / 时间范围） | PASS 关键词按字符截断、空词直接返回空；`sender`/`since`/`until` 都是可选过滤；命中数与会话数各有上限（`SEARCH_HISTORY_MAX_HITS` / `MAX_CONVS`） | 不适用(理由)：只读查询 | PASS **没有 SQL 注入面**：`?1..?5` 全参数化，唯一的插值是从编译期 `WIRE_KINDS` 派生并逐项加引号的 kind 清单（`protocol.rs:552-560`），不是用户输入；`escape_like` 依次转义 `\\`、`%`、`_`（`db/messages.rs:1291-1295`）⇒ 用户输入的 `%`/`_` 是字面量而不是通配 | PASS 结果按 `ts DESC` 分组，组内与左栏顺序一致；元数据批量预取（旧形状 50 会话 × 60 命中 ≈ 3000 次锁往返，注释记着） \| PASS **范围钉在「仍在会话列表里的会话」**上（`conv_id IN (SELECT id FROM conversations)`），注释写明：删除级联收口之前入库的孤儿历史不该出现在搜索里——「点又点不开，还挤占共 N 条」；`system` 与静默类（表情回应/撤回）默认不可搜 | PASS（2026-11-02 复核，**原 PARTIAL 理由用错了尺子**）搜索是**本机读**（本行自己的备注也这么写），所以「跨实例无证据」不是它的缺口。机器凭据齐：DB 三条 —— `search_history_filters_sender_time_and_excludes_system`、`search_history_treats_like_wildcards_as_literals`、`search_history_skips_orphan_conversations`；前端两条文件 —— `chatSearch.test.ts` / `chatSearchQuery.test.ts`（纯函数）| PARTIAL 无具名 `code=`；但错误是 `?` 向上而非折叠成空（比 F-MSG-060 好） | **PASS** |
|F-MSG-004|重发一条失败/被取消的消息（复活）|PASS 前端拦截：重发前有**二次确认**（`3e3ddac1`）；命令层先校验归属/会话/kind，**群消息直接拒**（"请用按成员补发"）、自聊直接拒|PASS 发送中再次点击由状态机与 `pendingAcks` 挡住（不重复提交）；**复用原 `msg_id`/`ts`/`seq`** ⇒ 若上次其实送到只是 Ack 丢了，对方只会再回一次 Ack、界面不多一条（注释：走 `send_message` 会生成新 id/新 seq，就变成"再发一条新消息"，恰好在最需要幂等的那一刻失去幂等——用户 2026-10-25 的原话是"重试必须复用稳定消息身份"）|PASS **状态门只允许 `failed` / `cancelled` 复活**（`db/messages.rs:1297-1301`）：`sending`/`sent` 已在路上，`delivered`/`read`/`recalled` 是不可逆硬终态——注释写明「一条已送达的消息被『重发』会让对端收到第二条完全相同的情绪，而库里的 seq 还是旧的」；有 `resend_requeue_tests` 用例族|PASS 失败档给「可重发」入口，终态档不给（`MessageReceipt` 按 `resendChannel` 门控）| PASS（2026-11-02 收口）三步顺序有判据：`resend_seals_before_it_enqueues_and_marks_sending` —— 密封必须在 `requeue_message_for_resend`（入队 + 置 sending 一笔事务）**之前**，且**密封之前不许出现写 sending**（旧 bug 的形状：失败不回滚 ⇒ 永久卡 sending、outbox 从未写入 ⇒ 重发入口的守卫把它挡死）。变异反证：在密封前插一句 `"sending"`（可编译）⇒ 红并报「又回到失败后永久卡住的旧形状」。DB 侧另有 `resend_requeue_tests` 四条（失败/取消回到 sending、终态与在途被拒且不写、已有队列行复用、未知消息不写） |PARTIAL 复活/重发无具名码（并入 B1-F1 族）|**PARTIAL**|
|F-GRP-003|建群与群密钥分发|PASS 群名按字符截断并要求非空；成员先过滤空/自己、再 `sort`+`dedup`（结果确定）；**逐个校验必须是好友**；自己总会被补进成员表；群行 + 成员行 + 群密钥（`settings gk:{id}`）+ 会话行**同一事务**提交|不适用(理由)：建群是本地事务，邀请是消息|PASS 建群**只提交本地状态**、分发由 `distribute_group_key` 另走一条命令；**拨号建链/Hello 时 `requeue_group_keys_for_peer` 会把「该对端在其中的每个群」重新排进待发**（`network/transport/pending_keys.rs`），再由 `flush_pending_group_keys` 重发；心跳只做 `retry_unconfirmed_group_keys`（一次有界复送）+ pending 补发，不再每 5s 全量重发（验收 §8.9 / 场景 24）⇒ 建群时不在线的成员上线后可补齐；公钥解析是 `peers` 优先、`friends` 回落（`resolve_member_x25519` 的注释记着：friends 缺公钥曾导致 GroupKey 被静默跳过）|PARTIAL 分发逐成员「取不到公钥/算不出共享密钥/加密失败就 `continue`」，且函数**恒返回 `Ok(())`**、不区分成功几个 ⇒ 创建者看不到「N/M 成员已收到」；自愈路径存在，所以判 PARTIAL 而不是 FAIL| PARTIAL（2026-11-02 部分收口）「建群/分发的部分成功」现在有形状判据：`create_group_commits_its_rows_together_and_keeps_io_out_of_the_transaction` —— 群行 / 成员行 / 群密钥 / 会话行**恰好一笔事务**，「成员必须是好友」的校验在事务**之前**，且事务窗口里不许出现 `try_send` / `distribute_group_key` / `.await`（持锁做网络 I/O 会堵住全机读命令）。变异反证：把成员行那条 SQL 改名（可编译）⇒ 红并报「少一样就会留下半建成的群」。**仍缺**：跨进程的「分发成功」本身（要两台真机/两实例看对端是否解得出），与群轮已覆盖的 37 断言不是同一件事 |PASS（2026-11-02，5.16.44 收口）群密钥扇出的**两个**调用点（`distribute_group_key` / `resend_group_key_to`）各 3 个可失败臂（没公钥 / DH 失败 / 密封失败）都写 `code=GROUP_KEY_MEMBER_SKIPPED group=… member=… reason=…`（按原因限流 60s；真打出来的那一行带成员）。判据 `group_key_fanout_never_skips_a_member_silently` 是**比例判据**（码数 = 扇出点 × 3，删任一臂的留痕即红，变异实测 5 vs 6）。~~被跳过的成员没有日志~~ 这句已过期|**PARTIAL**|
|F-GRP-004|群公告：发布 / 删除 / 活动公告列表|PASS 仅群主（`g.creator != 我` 直接拒，口径与 `handle_group_rename` 逐字同构）；公告内容非空 + 长度上限|不适用(理由)：公告是即时卡片消息；删除用**墓碑**而不是删行|PASS 删除发 `announcement_delete`（Silent）墓碑，全端按 `ann_id` 折叠 ⇒ 与其它群消息走同一条 LWW/折叠管线，晚到也能收敛；**接收端强制 owner-only**：`gossip.rs:965-986` 校验 `g.creator == env.sender_id` 才接受——注释记着这是个真修过的洞（「接收侧原先没有任何检查 ⇒ 任何持群密钥的成员构造一条 announcement 就能改掉所有人的公告横幅」）|PASS 横幅折叠规则与 `ChatWindow.vue` 一致；**群主离线时发不了**——注释写明「无中心即无中心授权，不做『降级为任何人可发』」（见 B1-K6）|PARTIAL 有群轮次与消息族测试；**公告的跨实例投递仍零证据**（早期探测结论，本轮未补轮次）| PARTIAL（2026-11-02 部分收口）发布/删除公告的**越权拒绝**已配码：`code=GROUP_ACTION_REJECTED action=announcement\|announcement_delete reason=not_owner`；「丢弃非群主公告」那处原 warn 保留。判据同上（9 处逐对断言）。公告链路其余失败臂仍无码 |**PARTIAL**|
|F-PLF-011|资料与设备信息（昵称/头像/网卡枚举/设备信息）|PASS 昵称按字符截断；**头像按解码后字节数**限到 `MAX_AVATAR_BYTES` 并直接拒（注释写明理由：防止超大 base64 落库 / **撑爆 UDP 广播**）；落库进阻塞池|不适用(理由)：保存资料是单次写 + 一次广播|PASS 顺序是「先落库 → 再更新内存 → 再广播」；广播**锁内只做取 + 克隆、绝不 await**——注释记着原写法「`lock().await` 后就地 `tx.send().await`」在半开 TCP / 休眠 / 写缓冲满时会让 `send().await` 挂起，而它**握着全局 links 锁** ⇒ 所有 `try_send`、心跳、`get_peers`、`mark_peer_offline` 全被堵死|PASS 超限给具体人话（「头像过大，请压缩到 2MB 以内」）；写入失败 `?` 向上| PASS（2026-11-02 收口）「超限必须拒」有判据了：`avatar_size_gate_is_fail_closed_and_boundary_exact` —— ①data URL 前缀要剥掉（否则合法头像被误拒）；②**非法 base64 必须 fail-closed 到 `usize::MAX`**（变成 0 就等于把坏输入当小图写进库、还撑爆 UDP 广播）；③边界是 `>`：正好上限允许、多 1 字节拒绝。变异反证：把 `unwrap_or(usize::MAX)` 改成 `unwrap_or(0)` ⇒ 红。另：资料推送失败的两个出口已有 `PROFILE_PUSH_CLOSED` / `PROFILE_PUSH_TIMEOUT`（5.16.50） |PARTIAL（2026-11-02 部分收口）资料变更推送的两个失败出口已配码：`code=PROFILE_PUSH_CLOSED`（链路已关闭）与 `code=PROFILE_PUSH_TIMEOUT`（500ms 超时跳过该链路）—— 排查「对方怎么还是旧名字」时可直接按码筛。头像过大仍只是输入校验（不记日志）|**PARTIAL**|
| F-PLF-012 | 窗口注意 / 抖动 / 未读角标 / 桌面通知 | PASS 四个命令都在注册表；`shake_window` 是 **async**（要睡 45ms×7），偏移序列有界（三个来回 + 回位），末尾**一定回到起点**；`notify_desktop` 整段进阻塞池——读语言要抢唯一那条 db 连接，而系统通知 API（Windows toast / macOS NSUserNotificationCenter / Linux D-Bus）**会等系统组件**，注释：这正是「消息一到就卡住别的命令」的形状；`action_label` 缺省按语言补（「跟随系统/未设置一律回落中文」），因为 macOS 的 action 按钮是点击捕获的承重件、文案不能空 | 不适用(理由)：都是"提醒"类动作，没有可中断语义 | PASS `shake_window` **失败静默**并写明理由（个别 WM/远程会话 `set_position` 无效，而抖动只是提醒，不该打断收消息）；`set_unread_badge` **幂等**（同值重复调用无副作用）且失败静默；`notify_desktop` **再判一次总开关**（「后端也能独立触发通知，不能只依赖前端状态」） | PASS 平台策略收成**纯函数** `attention_request`（`commands/network.rs:271-281`）：macOS 只在 `urgent` 时 `Critical`（Dock 持续弹跳，普通消息配不上），Windows/其它一律闪任务栏（窗口回前台自动停）——口径直接引自用户 2026-09-29 原话；**三腿在 macOS 上一次 `cargo test` 全判**（治 cfg 盲区）；`urgent` 由前端 `utils/notifyUrgency.ts` 判（只有前端看得见内容） | PASS 有 `attention_request` 三腿单测；`set_unread_badge` 的 async + spawn_blocking 有审计条目（2.2j：逐像素混图标在主线程会卡 UI 事件循环） | PARTIAL 提醒类失败都静默（**有意的**），所以没有码也不算缺口；但 `notify_desktop` 返回 false 只表达"应用开关关了"，**表达不了"系统权限关了"** ⇒ 并入 **B4-F3** | **PARTIAL** |
|F-OBS-009|导出聊天文字（Markdown 单文件）|PASS 目标是用户的另存路径（空路径直接拒）；整段进 `spawn_blocking`，**db 锁只包住 `collect_sections`**，渲染几十万条 + 写盘都在锁外（注释：不能让一次导出把消息落库卡住）|不适用(理由)：低频「自救」操作（磁盘满 / 换机），不是可中断的长任务|PARTIAL **已知限制如实写在代码里**：单连接架构下读全库必须持锁，分批读要引入读连接/池 = 架构级改动，判定「收益不抵风险」；导出本身只读、失败 `?` 向上|PASS 返回 `{conversations, messages, path}` 真实计数；**刻意不产出 HTML**（模块注释：避免对端消息在本机浏览器里执行）；媒体只保留文件名；时区偏移由前端给（不引时区库），**夏令时导致的 1 小时偏差写进了模块注释**| PASS（2026-11-02 复核）导出**已有行为测试**（原句「本轮未读其测试」作废）：`export.rs` 的 `rendered_markdown_contains_sections_and_headers` 钉了标题/分节/时间戳/条数统计，并明确断言空会话写「（本会话没有文字记录）」而不是留一个空白标题；`message_body_survives_broken_metadata` 钉住畸形载荷按 `[图片]/[文件]/[system]` 降级 |PARTIAL 无具名 `code=`（并入 B1-F1 族）|**PARTIAL**|
|F-PRE-014|收藏（列表 / 添加 / 移除 / 预览）|PASS 收藏源必须在**本机存在**（`get_favorite_source` 取不到就报「要收藏的消息不在本机」）；预览有 `max_bytes` 上限且再夹到 15MB|不适用(理由)：增删收藏是即时单条操作|PASS **添加幂等**：已收藏过直接返回原条目，注释写明理由「不重复复制文件（那会给磁盘留下无人引用的垃圾）」；预览路径走与 helpers 同一个 `MediaPath` 三态解析（`Present`/`Unknown`/`Gone`），不存在就报错而不是返回空|PASS 溢界返回 `TOO_LARGE`（前端可据此提示），不是空内容；移除与列表各自返回具体错误| PASS（2026-11-02 复核）三层都有具名凭据：①**DB**：`favorites_tests` 的插入/列表/删除/幂等、`favorite_content_rewrites_only_the_path`、撤回交互两条（含本批新增的 `a_favorite_survives_recall_of_the_original_message`）；②**前端状态与路由**：`designGuards` 里收藏页 active 先于 useBackLayer、预览不缓存裸 objectURL、列表是普通一级 tab、详情走 `/favorites/:favId`；③**跨模块常数**：`imageBytes.test.ts` 钉住 `filePreview.ts` / `favoritePreview.ts` / `MergeCardModal.vue` 三处字节上限是同一个数，`mediaAvailability.test.ts` 把同一条「存在性」规则套在这两个预览模块上| PARTIAL（2026-11-02 部分收口）收藏的**失败与拒绝**已配码：源文件已被清理、复制失败 ⇒ `code=FAVORITE_REJECTED action=add reason=source_gone\|copy_failed`；列表读取仍走原来的失败上抛（5.16.41）。判据 `favorite_failure_paths_are_traced_not_silent`（10 处逐对断言） |**PARTIAL**|
|F-MSG-061|会话读取与轻写入（`ensure_conversation` / `set_conversation_pinned` / `get_conv_link` / `get_message_count`）|PASS 群名只认 `groups` 表（取不到就报「群不存在」，不走前端拼的名字）；自聊取本机资料（否则回落成 device_id 原文）；都在 `spawn_blocking` 里且不跨 await 持锁|不适用(理由)：单条读或单条写|PASS **在线态由活链路判定**：先 `has_link` + `inbound_path_kind`，缓存 `conv_link` 只作回落 ⇒ 不会拿过期缓存说「在线」（这正是 `peer_offline` 那条「前端拿到的 peers 是发现过的邻居，按它判会把刚掉线的对端说成在线」的反面做法）；置顶写入错误 `?` 向上|PARTIAL `get_message_count` 返回 `Ok(db::count_messages(...))`，而后者内部 `unwrap_or(0)`（`db/messages.rs:90-97`）⇒ 读失败会显示「共 0 条」⇒ **B1-F7**（这一处的折叠在 db 层，改命令层无效）| PASS（2026-11-02 复核）「本轮未逐条读」已补读：`conversation_unread_and_mark_read`（未读与标记已读）、`conversation_clock_is_monotonic`（会话时钟只前进）、`latest_page_breaks_seq_ties_by_id_exactly_like_the_ascending_query`（翻页按 seq 并列时的稳定序）、`late_ack_never_regresses_a_read_message`（迟到 Ack 不回退已读）；`ensure_conversation` 作为夹具被上述用例与 `delete_messages` 族大量调用 |PARTIAL 无具名 `code=`（并入 B1-F1 族）|**PARTIAL**|
|F-CNT-002|按 cid 重取内容（请求 / 取消）|PASS 从消息载荷取 cid/name/size，**缺 cid 时明确报**「这条内容没有内容指纹（对方版本较旧）」而不是静默失败；另有 `request_content_by_cid` 服务合并转发卡片（卡片是快照、对端没有原始消息行），其**网络行为与授权规则与 `request_content` 完全一致**——服务端只认 cid（`find_source`），「好友、或该内容所属群的成员，拥有即授权」⇒ **没有第二套授权路径**|PASS `cancel_content_fetch` 走统一终态出口，前端按 outcome 分支（`TaskCenter.vue:217-228` 看结果才选 kind）|PASS **能力协商**：只给在 Hello 里声明了 `CONTENT_FEATURE_PULL` 的对端发拉取帧，旧端返回 `Ok(false)`（「不打扰、不报错」）；**手动重取也续传**——先读统一状态里的 `transfer_id` / 已收字节再补；长期取不到有 8 次退避后 `Rejected` 的封顶（F-CNT-001）|PASS 三态各有明确含义：`Ok(true)` 已发出 / `Ok(false)` 对方版本不支持 / `Err` 硬失败；「拥有即授权」（对方无需确认，ADR-0019 Phase 3）是写明的模型|PASS `contentpull` 40 断言轮 + `content/policy.rs` 单测|PARTIAL **后半已过期（5.16.35，§4.0bt）**：续传状态查询失败不再无痕 —— `request_content` 与 `request_content_by_cid` 各按 `match` 分档，折成"从头取"时打 `code=CONTENT_RESUME_READ_FAILED`。仍成立的是"这条路径没有具名码族里的**界面**分支"（用户看不到提示，只在日志里）⇒ 与 §4.0bq 的 A 档同一次拍板；2026-11-02 补：取消/重取的**缺内容指纹**拒绝也配了码 —— `code=FILE_REJECTED action=cancel_content\|request_content reason=no_cid`|**PARTIAL**|
| F-FRN-002 | 好友列表与待处理申请（读取面） | PASS `get_friends` 把 links/peers/peer_versions 三份快照 + 好友全表读 + 逐行富化全放进阻塞池（`links` 用 `try_lock`，在阻塞线程同样合法） | 不适用(理由)：纯读 | PASS **在线判定只认非空 link Vec**（与 `sweep_peers` / `has_link` 同口径），注释写明理由「残留的空 key 会让好友**永久显示在线**」且「根因已在 reader_loop 修掉，这里是防线」；**待处理申请虽是内存态，但请求方有 `pending_out_requests` 在建链/Hello 时重发**（F-FRN-001）⇒ 重启后能重建，不是单边丢失 | PASS 在线/离线与「是否好友」分开表达；非好友的密钥冲突不进聊天界面（`lib_friend_identity_tests.rs:423-425` 有断言） | PARTIAL（2026-11-02 订正）「仍无 E2E 轮次」只对**自动化**成立：2026-10-31 双实例真机读数已证两侧好友表与会话行（`friends=1 / conversations=1`，重启后仍在），见验收矩阵「好友申请真链路」。读取面本身另有 `lib_friend_identity_tests`；缺的仍是可回归的自动化（同 F-FRN-001） | PARTIAL 行为一字未变（读失败 ⇒ 已加好友的旧申请还会露一次，下次调用自愈），但今天它是**有理由的登记豁免、不是无痕折叠**：代码带 `INV-EXCEPTION: INV-P36`、登记在例外表、由 `check-invariant-exceptions.mjs` 双向判，折叠方向是「多留不误删」。剩下要不要上抛 + 界面文案 ⇒ 与全项目审计册 §4.0bq 的 A 档同一次拍板 | **PARTIAL** |
|F-FIL-005|文件写入 / 删除 / 用系统应用打开|PASS 另存图片只接受 image/*（按解码后字节限），文件名是 `image-{uuid}.{ext}`（**不含任何远端输入**）并落在下载目录|不适用(理由)：单次文件操作|PASS `delete_file` **只允许删下载目录内的文件**（两侧 canonicalize 后按**路径分量**比）；`open_file_native` 把信任边界收到**对象**：必须与台账里那条路径一致，台账未建立时**只放行本机发出的消息**（对端写不了 `sender_id`），无 owner 的只剩收藏入口且只允许 `favorites_dir`——注释写明「只校验『落在托管目录内』挡不住『托管目录内的任意文件』，对端先前投递的 `.command`/`.app` 也算」（SEC-01/SOL-01）|PASS 拒绝有**两条不同的用户文案**（"这个文件不属于这条消息" / "无法确认这个文件属于本应用"）；并记着 Windows 的坑：边界判定用 canonical、**打开用原始路径**——`ShellExecuteW` 不支持 `\?\` 前缀，"顺序不能反，反了就是安全了、但你最常按的那个按钮在 Windows 上死了"|PASS `files_tests` 对 `path_under_any` 有 3 个用例，含 `/app/data/downloads_evil/x.png` **必须被拒**（分量比对 vs 字符串前缀的分水岭）；`ledger_path_owns` / `transfer_id_of_owner` 同族|PASS **拒绝时用具名码并留痕**：`code=OPEN_PATH_UNBOUND` / `code=OPEN_PATH_NOT_OWNED`，日志带 `file=` 与 `owner=`，并写明「真机有没有合法用例被这条挡住，只有那条日志知道」；2026-11-02 补：`delete_file` 的越界拒绝也具名留痕 —— `code=FILE_REJECTED action=delete reason=outside_downloads`（**安全信号**：有人让本机删下载目录外的文件）|**PASS**|
| F-GRP-005 | 群内消息操作：表情回应 / 置顶 / 撤回 / 渲染切换 | PASS 都要求目标非空；回应只接受本应用已知的 `[名字]` 表情 token（`is_valid_emoji_token`，避免任意字符串落库/超长内容进广播） | 不适用(理由)：回应是静默事件；撤回本身不可再撤 | PASS **回应走与普通群消息完全相同**的可靠管道（E2EE + outbox + GroupAck + 幂等去重 + 离线补发），只是接收端不计未读、不改预览、不弹通知——注释写明「否则『回个表情』会和发一条消息一样吵闹」；置顶是 LWW 折叠；撤回与 1:1 同形（账本+物化两笔 `.ok()` ⇒ B1-F6 族） | PASS **权限按可逆性分档**：置顶**任意群成员**（「置顶错了再取消即可，不必引入管理员角色」）；撤回**仅原作者**（「不做群主撤他人——那需要引入管理员角色，而没有中心权威就没有中心授权」）；并记着一个已修的 bug：置顶原先返回 `()` ⇒ 事件进不了前端 store ⇒ 折叠 `foldPinned` 看不到、要重进会话才刷新 | PASS 有 `reaction` 20 断言轮（CDP）与键盘出口探针 | PARTIAL 无具名 `code=`；撤回那两笔 `.ok()` 并入 B1-F6 族 | **PARTIAL** |
| F-PLF-013 | 窗口原语（最小化 / 最大化 / 是否最大化 / 关闭 / 原生标题栏按钮） | PASS 六个命令（desktop + mobile 两份桩）都在注册表；`window_toggle_maximize` 先判"这个窗**打算**可最大化吗"再动手 | 不适用(理由)：窗口原语是即时动作 | PASS **关闭语义按窗口分档**：主窗口 = **隐藏**（托盘语义，关窗 ≠ 退出，与 `tray.rs` 的 CloseRequested 一致）；辅助窗口 = `close()`，但"关了是藏还是销毁"由各自的 `AUX_*_RESIDENT` 决定，常驻那几扇已由 `install_hide_on_close` 拦下 | PASS 最大化判据**换掉了会撒谎的 API**：`is_maximizable()` 在 macOS Borderless 窗上恒假 ⇒ 改成显式白名单 `MAXIMIZABLE_WINDOWS`（含义是"我们打算让它可最大化"，与平台能力分开），白名单与 `logs.rs` 的 builder 由 `window_maximizable_matches_builder` 测试**交叉核对**；`window_is_maximized` 仍读 tao 真值（并说明 Borderless 下靠 `is_zoomed()` 比对 frame 与 visibleFrame） | PASS `window_maximizable_matches_builder` 交叉核对 + `lib_window_tests` | 不适用(理由)：窗口原语失败静默是设计（`let _ =`，不影响业务结果），没有"事后追溯某次最小化"的需求 | **PASS** |
| F-PRS-002 | 节点表读取 / 应用前台状态 / 运行诊断 | PASS `get_peers` 排序后返回并在命令里补 `Peer::link`；`set_app_active` 用**原子交换**作唯一判据（只对真翻转做事）；诊断命令只读 | 不适用(理由)：读操作或单次状态翻转 | PASS `set_app_active` 从后台回前台会**额外 wake 一次扫描**（立刻补一轮，不等完 30s 慢周期）；BLE 节奏 5s/30s 切换且「进程被杀则扫描随进程消失，无需额外代码」；热路径纪律：日志落盘搬进阻塞池，而**原子交换留在 await 侧**（它是判据，不能排到池子后面）；同一函数里还记着一个 clippy 1.98 的坑（非 bluetooth 构建下"提前 return"会成末语句触发 `needless_return`） | PASS **链路类型只在命令里补、事件里恒 `None`**（`links` 是异步锁，节点推送是同步上下文），而界面**只认「字段存在且是 bluetooth」**：以前用 `ip \|\| 蓝牙直连` 反推会把同一 Tailscale 网段（Routed）的设备也标成蓝牙直连（用户 2026-09-12 实测）——这是「别用一个事实反推另一个事实」的现场 | PASS（2026-11-02 复核）`RuntimeDiag` 的**字段面有机器对账**：`src/api/events.test.ts:506`「RuntimeDiag：Rust 字段与 TS interface 必须逐字对应（camelCase 换算现算）」（`BackgroundDiag` 在 `:524` 另有一条），另有诊断面板探针；这一格不再只是「有 lib_tests」| PARTIAL 无具名 `code=`；但诊断命令本身就是诊断出口，缺口小于业务命令。另：同族的 `get_topology` **无 UI 入口**（契约测试里是显式例外），其中继计数虽已从「永远 0」修成正确值，却没人看得到 ⇒ **B4-F5** | **PARTIAL** |
|F-PRE-015|读取设置 / 恢复默认设置|PASS `get_settings` 返回**显式 14 字段**（`theme_color`…`peer_styles`），不是整表 dump ⇒ `gk:{id}` 群密钥与身份私钥根本不在交出值里（INV-P18 的边界由类型形状保证）|不适用(理由)：读操作 / 一次批量删键|PASS **恢复默认用显式键清单而不是清空整表**：保留 device_id / x25519_secret / ed25519_secret / 好友 / 聊天记录；**刻意清掉中继口令**（`RELAY_TOKEN_KEY`）并写明理由「留着它比清掉更糟——机器上仍存着一个通往公网的准入口令，而界面上已经看不到这个功能在哪儿配的」；删完**同步重置内存缓存**（relay policy 回默认 All + 热设置缓存失效），否则「用户点了恢复默认、行为却还是旧的限制策略（要重启才生效）」|PASS 缺省值有合理兜底（`notify_enabled` / `notify_show_content` 缺省 `Some(true)`）；恢复默认后向**其它窗口**广播变更（发起窗口已自行应用，不回发）| PASS（2026-11-02 补上判据）「恢复默认**立即生效**」由顺序判据钉住：逐键删 → 中继策略回默认 → 热路径缓存失效 → **最后**才广播 `"*"`。任何一步被删或挪到广播之后 ⇒ 红并打印四步的实际位置。判据 `reset_settings_refreshes_memory_before_broadcasting`；失败路径另有点名 key 的 `SETTINGS_RESET_FAILED`（5.16.49） |PARTIAL（2026-11-02 部分收口）恢复默认逐键删除时，失败会点名 `code=SETTINGS_RESET_FAILED key=…`（以前只知道「恢复默认失败」）；读取侧仍按 5.16.41 的 A 档上抛（设置页已有内联错误块 + 重试）|**PARTIAL**|
|F-PLF-014|另存复制 / 剪贴板文件 / 媒体预览读取|PASS `copy_file` 有 Android `content://` 分支；`copy_file_to_clipboard` 先判文件存在；`read_file_preview` 经 `resolve_media_path` 三态解析|不适用(理由)：单次文件/剪贴板操作|PASS 三处都挪进阻塞池并写明理由：`copy_file` 是**任意大小**（600 MB 会把一个 worker 按在磁盘复制上数秒）；**剪贴板是系统级独占资源**（别的程序开着要等，Windows 还带 10 次重试）；预览的 `canonicalize`+`read` 可能落在慢盘/网络盘。`copy_file` 的注释还顺带更正了一条普遍误解——**`#[tauri::command(async)]` 挂在同步 `fn` 上不是豁免**（宏把函数体放进 `spawn` 的 future，跑的是 tokio worker），并引到 tauri-macros 2.6.3 / tauri 2.11.5 的具体行号|PASS 预览有 `max_bytes` 且夹到 15MiB；`TOO_LARGE` 与「文件不存在」各有前端回退（回退文件卡片 / 渲染成「已清理」占位），不是空白也不是错误弹窗| PASS（2026-11-02 收口）三块各有判据：①**媒体存在性的极性**——`media_presence_is_false_only_when_gone`（只有能确定 `Gone` 才说 false；`Unknown` 必须按「可能还在」，否则会把一次查询失败画成「文件没了」），并断言命令真的调那条唯一映射；②**另存的上限**——`save_data_file_rejects_oversized_payload_after_decode` + `save_data_file_writes_exact_bytes_and_never_leaves_a_half_file`；③**剪贴板路径**——`src/utils/clipboard.test.ts`。变异反证：把极性翻反 ⇒ 红并报「Unknown 不许当成「没了」」| PARTIAL（2026-11-02 部分收口）媒体预览的失败已配码：`code=FAVORITE_REJECTED action=preview reason=file_gone\|too_large`、`action=content_preview reason=content_missing\|store_read_failed\|path_escape\|file_gone\|too_large`（**路径越权是安全信号，必须进日志**）。另存/剪贴板仍是具体中文原因、无码 |**PARTIAL**|
| F-GRP-006 | 退群 / 群列表 / 待办图片落盘 | PASS 退群要求**群主先转让**（否则该群永久失去管理权）；待办图片只接受 raw body + **按 magic bytes 白名单**（`sniff_media_ext` 读首 16 字节，只放 jpg/png/gif/webp/bmp）——改名的 `.command` 混不进来 | 不适用(理由)：退群是一次本地清理 + 一轮通知 | PASS 退群**先通知其余成员、再删本地记录**（成员表要在删除前取）；离线成员的 `GroupMemberLeft` 会丢，但注释说明**成员表会随后续群消息（Gossip group_members / GroupKey）自愈**；本地清理复用「被移出群」同一条路径 `db::delete_group` | PASS 待办图片有大小闸（`todo_image_size_guard`）+ 格式闸，错误文案具体（"图片数据为空"/"只支持粘贴图片"）；写盘进阻塞池（几 MB 截图不卡 async runtime） | PARTIAL 有 `todos` 单测与群轮次；退群/被移出的跨实例行为仍缺轮次 | PARTIAL 退群时 `DELETE FROM settings WHERE key = 'gk:…'` 是 `let _ =`（失败则留下孤儿群密钥，与 B3-F2 同族）；无具名 `code=` | **PARTIAL** |
|F-OBS-010|前端健康：心跳 / 慢操作 / 前端异常|PASS 心跳是**唯一**允许每秒一次的 IPC，且**不进前端的 invoke 追踪表**（否则自我递归）；`current_op` 截到 120 字符|不适用(理由)：都是即时上报|PASS 看门狗靠心跳时戳 + `active` 判渲染层是否卡死；慢操作**只写一行日志、不回传事件**（避免形成回环）|PASS `log_frontend_error` 的理由写得很实：「界面『点了没反应』最常见的原因就是**一次 JS 异常**，而前端异常此前**不留任何痕迹**」——所以它是一条**现成的落点**（B1-F4 / B1-F5 的修法可以直接用它，不必新造通道）；文本截到 2000 字符|PASS 有心跳/看门狗断言（`lib_window_tests.rs:994`「渲染层完全卡死时必须发系统通知」）|PASS（2026-11-02，5.16.44 收口）同族两个命令现在都带码：`report_frontend_slow_op` → `code=SLOW_OP`；`log_frontend_error` → `code=FRONTEND_ERROR kind=…`（`commands/settings.rs::frontend_error_line`，判据 `carries_a_named_code_so_the_whole_family_is_filterable`）。复跑：`grep -n 'code=FRONTEND_ERROR' src-tauri/src/commands/settings.rs`|**PASS**|
|F-PRE-016|界面语言切换 / 聊天样式广播|PASS `set_ui_language` 先记 hint（macOS 菜单与后端文案的依据），非 macOS 下菜单模块整体不编译但**命令保留**（前端不必按平台分支）；`broadcast_chat_style` 广播给所有已连节点|不适用(理由)：单次状态广播|PASS `set_ui_language` **刻意不发 `settings-changed`**——注释记着一个被修掉的**事件乒乓**：另一窗口收到 → 重拉设置 → `applySettingsSnapshot` 结尾无条件 `pushUiLanguage()` → 又调回这条命令 → 再发一次；`broadcast_chat_style` 同 `update_profile` 的纪律：**锁内只克隆发送端、发送在锁外**（否则一条拥塞链路就能握着全局 links 锁把整个网络层含看门狗拖死）|PASS 大载荷的风格帧按**唯一分类表**降级为 `Low`、不占聊天道；语言切换即时反映到菜单|PARTIAL（2026-11-02 部分收口）**语言那半有判据**：`set_ui_language_stays_silent_to_avoid_the_event_ping_pong` —— 该命令只做两件事（记 hint + macOS 菜单），命令体里**不许**出现 `notify_settings_changed` / `settings-changed` / `.emit(` / `app.emit`；语言变更的事实来源是 `save_settings` 的 patch（否则两个窗口互相触发＝高频 IPC 环）。变异反证：命令体里塞回 `"settings-changed"` ⇒ 红。**仍缺**：语言/样式的**跨进程**行为要轮次（两个实例切语言看另一侧是否跟随），本机单实例造不出来；**样式那半**也有判据了：`chat_style_broadcast_sends_outside_the_links_lock` —— `links` 锁的那个块必须在发送循环之前结束（否则一条拥塞链路握着全局锁会拖死网络层与看门狗），且单条失败不得打断其余（`let _ = tx.send`，best-effort）。变异反证：把锁 guard 提到循环外 ⇒ 红|PARTIAL 无具名 `code=`（并入 B1-F1 族）|**PARTIAL**|
|F-OBS-011|一键重启 / 上一轮退出原因 / 测试通知|PASS `restart_app` 立即返回（"前端等不到——进程会重启"），真正收尾在独立线程；`get_previous_exit` **不做文件 IO**、直接返回启动时缓存的报告（"启动路径不该再等一次磁盘"）；`send_test_notification` 显式忽略总开关（用户显式要试）并**如实返回失败原因 + 平台提示**|不适用(理由)：重启是进程级动作、其余是读取|PASS 重启复用托盘同一个入口 `restart::request_restart`（有界收尾 → 销毁单实例锁 → 重启），与「重启与单实例」那条既有纪律一致；上一轮退出原因在启动时已落定，读取零成本|PASS 测试通知的注释点明它的存在意义：「Windows 上通知失败可能完全静默（未注册 AUMID / 专注助手 / 系统里关掉），没有这个入口用户只能描述『收不到』」——但**系统静默丢弃时 `show()` 仍返回 `Ok`**，于是最需要它说话的那一格会说"已发送"（**B4-F3** 的精确缺口）| PASS（2026-11-02 复核）三段都有具名凭据：①**重启链**=`restart_destroys_lock_and_marks_exit_before_reexec`（先毁锁、标记退出、再 re-exec）；②**上一轮退出原因**=`previous_run_report_extracts_panic_and_ble_marker`（从两份日志里抽出 panic 与 BLE 标记）；③托盘/看门狗另在 `lib_window_tests` 断言族里 |PARTIAL 重启与测试通知都无具名 `code=`（测试通知失败有 warn 文案）|**PARTIAL**|
|F-MSG-002|发群消息（text / code / merge / 群强提醒）|PASS kind 白名单 + merge 载荷预校验；`mentions` 是**三态**：缺省=不发这个键（接收端按昵称兜底）/ 空数组=明确回答「谁都没 @」/ 有值=点名，上限 64|不适用(理由)：单次提交；未送出前取消归 F-MSG-014|PASS 群强提醒**只提醒 actors 点名的成员、绝不默认全群**：群帧共享群密钥 + gossip 广播，物理上人人收到同一帧，但**只有 actors 设备允许触发提醒与回执**；而且**出帧前的受众校验是承重件**——目标消息必须是本群真实一行、`actors` 按**现读成员**劈分、**没有有效受众一律拒发**（注释原文）|PASS 拒发有具体原因；`mentions` 不落库的理由指到 `state::MessageRecord.mention_targets` 字段文档（单处说明，不重复）|PARTIAL 有 group 37 轮与消息族测试；**群强提醒的受众劈分没有跨实例轮次**| PARTIAL（2026-11-02 部分收口）群强提醒的两类拒绝已配码：`code=GROUP_ACTION_REJECTED action=remind\|remind_ack reason=target_missing\|not_member`（4 处）。发送内核与分片投递的失败臂仍无码（B1-F1 族剩下的部分） |**PARTIAL**|
|F-FIL-006|文件发送统一入口 / 传输表读取|PASS `send_file_auto` 是薄包装，统一走 `send_file`（注释：直连 + 离线队列，「只要好友最终上线，文件就会在连接事件触发时自动补发，不再依赖不可达的中继路径」）；`send_file` **已不再是 IPC 入口**——注释记着门面收口的过程：「两条入口并存的后果是『没人调的那条不会跟着主路径一起改』…**删掉注册后编译器立刻指出 `send_file_auto` 是它唯一的调用者**，那份『第二条入口』的账也因此第一次被算清」|不适用(理由)：发送入口是单次提交，取消归 F-FIL-001|PASS `get_transfers` 整读进阻塞池，并再次点明「挂在同步 fn 上的 `#[tauri::command(async)]` 不是豁免」（INV-P34 推导在 `helpers.rs`）；**DB-03 之后 `list_transfers` 本身是有界的**（未完成 + 最近 N 条终态），所以不再随历史行数线性变慢|PARTIAL `get_transfers` 用的是 `db::list_transfers(...).unwrap_or_default()` ⇒ 读失败会显示"没有传输"，与 B1-F7 同族（此处只读展示，自愈）|PASS 有 10 组文件故障注入轮 + `-lie` 反向对照|PARTIAL 无具名 `code=`（并入 B1-F1 族）；2026-11-02 补：发送拒绝族已配码（见 F-FIL-001），传输表读取失败仍按 5.16.41 上抛给界面|**PARTIAL**|
|F-FRN-003|同意 / 拒绝好友申请|PASS 先要求该申请**确实还在待处理列表**里（否则报"好友申请不存在或已处理"），避免对过期 UI 动作|不适用(理由)：单次决策|PASS 同意走**唯一**实现 `accept_friend_request`（落库→回执→清 pending→通知 UI）；回执发送失败时**记一行并保留登记待补发**（"已登记待补发"），然后才 `forget_pending_request` + emit。拒绝：回执尽力而为，但**绝不因此阻塞本地清理**——注释写明理由「否则『拒绝』发不出去会导致 pending 不被删除、申请『清掉又冒出来』」|PASS 同意/拒绝各自 emit 独立事件；失败有具体日志|PARTIAL（2026-11-02 订正）自动化仍无，但跨进程手工读数已有：2026-10-31 双实例真机 A 加 → B 同意 → A 收回执，且**同意后 `friend_req:` 两侧清空**（重启后仍为 0），见验收矩阵「好友申请真链路」。保留 PARTIAL 只因它不可回归（§13 第 7 项）|PARTIAL（2026-11-02 补留痕，语义缺口不变）本地放弃补发的那一刻现在有 `code=FRIEND_ACCEPT_RETRY_EXHAUSTED peer=…`，并点名「对方那条 pending 申请可能仍挂着」⇒ 支持侧能直接对上用户症状。**语义那半仍开着**：对端没有「被拒」终态，可能在建链/Hello 时反复重发（P3，未立案）；2026-11-02 复核：同意/拒绝时「申请已不在待处理表」**刻意仍未配日志码** —— 该命令是 `(async)` 贴同步 fn，重活棘轮把写日志算重活（上限 31 不动）；等它改成 async + spawn_blocking 再补|**PARTIAL**|
| F-FIL-007 | 手动取消一条没传完的文件（1:1 与群共用） | PASS 一个入口同时覆盖发送中与接收中；结果里带 `notified_peer` | PASS 本机收尾走 `apply_local_cancel`（与「对端取消」共用同一条终态路径） | PASS **顺序即语义**：通知名单必须在收尾**之前**读——`apply_local_cancel` 会把成员行落成 cancelled，之后再看就只剩「已经取消的」，**谁都收不到通知**；通知只在**对端声明了 `CONTENT_FEATURE_FILE_CANCEL`** 时才发（INV-P24 第 4 条），老端不发 ⇒ 它那边行为与今天完全一致（继续收发到自己的 deadline）。三种通知形状（1:1 / 群·我方发送 / 群·我方接收）**只读一次台账**分清，且**刻意放在 `apply_local_cancel` 之外**——那函数也被「对端已取消」复用，写进去会造成「收到取消 → 又回一条取消」的回声 | PASS `notified_peer` 回填后界面能说「对方可能仍在继续」——这正是"取消只是本机停手"这一语义的诚实表达；取消记 `cancelled` 而非 `failed` | PASS 10 组文件故障注入轮覆盖取消路径；`cancelFeedback` 六档文案有 6 条断言 | PASS 取消路径有具名码族（`FILE_CANCEL_LIST_FAILED` / `CANCEL_COMMIT_FAILED`），且失败分支留痕 | **PASS** |
| F-CNT-003 | 取消内容取回 | PASS 空 `cid` 直接拒（"这条内容没有内容指纹，无法取消"）；SQLite 读写与 `.part` 删除都在阻塞池 | PASS 取消走统一终态出口，不会只改界面 | PASS 返回**三字段结构化结果** `{already_done, stopped, ledger_committed}`——`stopped>0` 说明本机确实有一路在收；`ledger_committed=false` 时界面该说「本机已停止、状态待刷新」（而不是谎报已完成） | PASS 三态各有对应文案（前端按 outcome 分支，`TaskCenter.vue:217-228`） | PASS `contentpull` 40 断言轮 + `cancelFeedback` 六档断言 | PARTIAL 无具名 `code=`；台账写的失败经 `ledger_committed` 表达但**日志里没有对应一行**（并入 B1-F1 族） | **PARTIAL** |
|F-FRN-004|删除好友|PASS 删前**先取消在途发送**——注释写明"否则 outbox 删了、发送任务却可能把 transfer 写回 active"|不适用(理由)：关系解除是即时决定|PASS 顺序与语义都写清了：先解关系（这次调用的事实），再顺带清 file_outbox / 样式缓存（失败不阻断，因为是缓存）；**`fail_pending_messages_for_peer` 是 D5-A（用户 2026-10-25 拍板）**：关系没了，还挂在补发队列里的消息永远没人收 ⇒ 一起清队列并落 **`failed` 而不是 `cancelled`**（"用户取消的是『我不发了』，这里是『发不成了』"）；清理失败**必须留痕**，否则那些消息会永远停在「发送中」而日志里一个字都没有|PASS 落 failed 后气泡与任务中心都会说话；聊天记录**保留**，对方仍出现在扫描列表可重新添加| PASS（2026-11-02 收口）级联范围与顺序都有判据：存储层 `removing_a_friend_forgets_its_chat_style`（样式缓存按 device_id 摘掉）；命令层新增 `removing_a_friend_cancels_before_deleting_and_forgets_identity` —— **先取消在途发送再删好友行**（反过来发送任务会把 transfer 写回 active），且文件补发队列/待发消息落 failed/失败留痕 `REMOVE_FRIEND_OUTBOX_FAILED`/内存身份 `forget_peer_identity` 缺一即红。变异反证：把取消挪到删除之后 ⇒ 红并报「顺序反了」 |PARTIAL 清理失败有 `logger.error`（friend 域）但无具名 `code=`|**PARTIAL**|
| F-PLF-015 | 媒体存在性 / base64 另存 / 剪贴板文件路径 | PASS `media_present` 每条媒体气泡都会问一次，仍进阻塞池（审计 R-18）；`save_data_file` 有 Android `content://` 分支；`read_clipboard_file_paths` 区分「真实文件」与「位图」 | 不适用(理由)：单次检查/写入/读取 | PASS 三处都挪出 worker 且理由不同：媒体检查是**每条气泡都问**、另存是无上限整文件写、剪贴板读**每按一次 Ctrl+V 打一次**（且可能被别的程序占住）。`read_clipboard_file_paths` 读不到（格式不符/被占用）一律按「无文件」处理，前端回退到图片粘贴分支 | PASS **`media_present` 的极性是刻意不对称的**：只有能确定「文件已被删除」才返回 `false`；查不到（如尚未落库的乐观消息）一律按「存在」——注释写明「绝不能把在途消息误标成已清理」。这与 B1-F7（把未知折叠成空）方向相反，而**这里的方向是对的**：假阴性（把在途说成已清理）比假阳性更糟 \| PARTIAL `save_data_file` 明确写着**体积没有上限**（「前端解多大我们就写多大」）——用户自选文件场景下可接受，但属登记的开放面 | PASS `helpers_tests` 覆盖同族纯函数；`resolve_media_path` 三态有断言 | PARTIAL 无具名 `code=`（并入 B1-F1 族） | **PARTIAL** |
| F-PRE-004 | 任务中心「消息还没送到对端」行读取 | PASS 有界读（`MESSAGE_OPS_LIMIT`），db 读取进阻塞池 | 不适用(理由)：纯读 | PASS **错误是 `??` 往上抛，不是折叠成空**——与 `get_transfers`（`unwrap_or_default`）形成对照，说明本仓对"读失败该怎么办"没有统一教条，而是逐处按"哪种错更贵"定 | PASS `peer_offline` 在**锁外**用 `has_link(peer).await` 补：链路是内存里的事实，而前端拿到的 `peers` 是"发现过的邻居"、按它判会把刚掉线的对端说成在线（用户看到的是一句假的"发送中"）——注释原文 \| PASS 返回结构里带 `can_cancel` / `some_delivered` 等字段，前端不必自己推 | PASS（2026-11-02 收口）「读失败必须变 Err」有判据了：`broken_db_reading_pending_message_ops_is_an_error` —— 库坏了（表都不在）时 `db::list_pending_message_operations` 必须 `Err`（返回 `Ok([])` 会被画成「没有等待投递的消息」），命令层必须保持 `??` 上抛且体内无 `unwrap_or_default()`。变异反证：让该函数无条件返回空 ⇒ 红并打出 `Ok([])`（第一次的变异用 `SELECT 1` 探测，在空库上本来就成功 ⇒ **探针没生效**，不算反证，已重做）| PARTIAL 无具名 `code=`（并入 B1-F1 族） | **PARTIAL** |
|F-GRP-007|群读取面（群列表 / 群已读名单）|PASS 两条都在阻塞池里读|不适用(理由)：纯读|PASS 只读，失败在下一次成功读时自愈|**FAIL** 两条都是 `db::…().unwrap_or_default()` ⇒ 读失败时**整个群列表消失**（与"会话列表消失"同档的假陈述）、已读名单变空 ⇒ **B1-F7**（后来扩进去的两处）| PASS（2026-11-02 收口）「读失败必须变 Err」有判据了（与 F-MSG-060 同一条 B1-F7 口径）：`broken_db_reading_groups_is_an_error_not_an_empty_list` —— 库坏了时 `db::list_groups` 必须 `Err`（`Ok(vec![])` 会被画成「群全没了」），命令层必须包成 `群列表读取失败: …` 且体内无 `unwrap_or_default()`。群已读名单那半在 5.16.41 已改成逐群 Err + 界面横幅（5.16.43） |**PASS（2026-11-02 订正，原 FAIL 已过期）** 群列表失败上抛（`groups.rs:184`「群列表读取失败」）；已读名单失败上抛 `Err` 并打 `code=GROUP_READS_LIST_READ_FAILED`（`groups.rs:204-210`，带节流键）；判据 `broken_db_reading_groups_is_an_error_not_an_empty_list` 钉住「库坏了必须 Err」|**PARTIAL**|
| F-PRS-003 | 通道启停 / 缓存策略与立即清理 | PASS `set_channel_enabled` 开局域网时**沿用用户已选网卡**（`start_from_prefs`，注释：不再硬编码 0.0.0.0），关时走 `network::stop`；返回**新的运行快照**（发起窗口零额外 IPC） | 不适用(理由)：开关是即时动作 | PASS 蓝牙显式开启成功会**清掉「上次崩溃后的自动暂停」**（区分"用户决定再用"与"崩溃自动暂停"）；`clean_cache_now` 的文件遍历/删除在阻塞池，且**绝不持全局 db 锁做**——注释记着旧形状的后果「用户点一下『立即清理』，整个应用冻住」 | PASS 清理前先读策略、清理后用 `CleanupReport` 回报；失败记 `logger.error` 并返回 Err；文档写明**不删聊天文字**、被清媒体在历史里将无法再打开（`media_present` 据此显示「已清理」占位） | PASS `retention_removes_expired_only` 等真库测试 + `lan_autostart_backoff` 测试 | PARTIAL `db::set_lan_enabled(...).ok()` 是尽力而为（写失败时"这次起来了、下次不会自启"，无痕）；清理侧有 `CACHE_CLEAN_*` 一族码但无统一入口码 | **PARTIAL** |
| F-PRE-017 | 外链增改 / 收藏删除 | PASS 外链添加有数量上限（20）与 URL 规范化；收藏删除对"已不在收藏里"**幂等返回 Ok** 不报错 | 不适用(理由)：单条记录的增删 | PASS **外链的读-改-写必须在同一把 db 锁里**——注释写明理由「规范化判据要看**当前列表**，搬出来就是另一份读、另一个答案」；**收藏删除的顺序是算过代价的**：先删记录、再删副本文件，因为「先删文件而删记录失败，会留下一条**打不开**的收藏（比『删了记录但文件没删掉』差得多——后者只占磁盘，用户看不见）」；删文件只允许在收藏目录内（canonicalize + `starts_with`），失败只记日志不回滚记录 | PASS 添加返回**更新后的完整列表**（前端不用再拉一次）；越界与规范化失败都返回具体原因 | PASS 有 `favorites_tests`（含撤回与收藏交互）；外链有 `updaterManifest` 同族的纯函数测试 | PARTIAL 无具名 `code=`（并入 B1-F1 族） | **PARTIAL** |
| F-RTG-003 | 跨子网端点 / 中继配置 | PASS `add_routed_endpoint` 的 `device_id` **可省略**（身份由 TCP 握手学来：`IP:PORT → TCP → Hello → Node ID → Identity`，注释称之为「少配置」）；地址接受 `ip` 或 `ip:port`（省端口按标准端口补全），**只收 IPv4** 并写明原因（监听侧绑的是 `Ipv4Addr`，IPv6 拨出去也连不上）；中继口令有长度上限（128）与"最长口令仍塞得进服务器行"的用例 | 不适用(理由)：单条配置写入 | PASS 两处都是**读-改-写整段在同一把 db 锁里**（新增/去重判据要看当前列表）；端点**按地址去重**、不看是否带 `device_id`（"一个地址只对应一个端点"） | PASS 越界/规范化失败返回具体原因；配置变更走既有的设置事件广播 | PASS 端点解析与口令校验各有纯函数测试 | PARTIAL 无具名 `code=`；`check_relay_server` 的失败分类本轮未读 | **PARTIAL** |
| F-PLF-016 | 更新链内部：检查 / 下载 / 状态 / 安装 / 关闭 | PASS `updater_download` 用 **`compare_exchange(false,true)`** 挡并发（第二次直接报「更新已在下载」）；下载前 `update.timeout = DOWNLOAD_TIMEOUT`（有界） | 不适用(理由)：下载的取消归 `updater_cancel`（F-PLF-007） | PASS **取消句柄是闭环的**：download 里登记 `Notify`，`updater_cancel` 取走并 `notify_one`（两者我分别读过）；安装相位的 future 被丢弃由 `InstallingPhase` 的 `Drop` 收尾，避免相位永久停在 `installing`（那会让取消永远被拒、界面永远转圈）；状态机 `idle→checking→downloading→ready→installing` 与 `failed/cancelled/unsupported` 全在内存 | PASS 进度经 `Channel` 推送并节流（`last_emit_ms`）；每次相位变化都 `set_status` 并广播；`downloaded/total` 逐块更新 | PASS `src/utils/updater.test.ts` 六条（发现新版本进 available / 手动无更新给 up-to-date、自动静默 idle / 离线与网络失败手动可读、自动不弹窗 / 超时在时限内结束 / 重复点击单飞只发一次 / 进度累加完成后 ready）；Rust 侧另有 `updater_marks_the_handoff_in_the_crash_file_before_it_leaves`（交接前在崩溃现场留标记） | PARTIAL `updater_status` 是**唯一真相源**（设置窗与任务中心首帧都靠它补拉），但**没有具名 `code=`**；`updater_check` 只给**降级被拒**一个具名码（`UPDATER_DOWNGRADE_BLOCKED`，版本号解析失败按「不升级」失败关闭），网络/清单失败仍是裸 `Err → phase=failed + error`；`updater_install` **失败可重试**（`take` 出来的 update/bytes 在验签/解包/复制失败时原样放回；`spawn_blocking` 被中断那一格单独留 `code=UPDATER_INSTALL_FAILED`，因为它已随闭包 drop、重试覆盖不到）；`updater_close` 在安装期间**不可达**——`service.ts:227` 的 `dismiss()` 在 downloading/installing 直接 return ⇒ 不可逆边界实际是**三道**（前端 dismiss / Rust cancel / Rust close 无入口），B1-F3 表里那句「两道保证」应读作下限 | **PARTIAL** |
| F-GRP-008 | 待办图片：元数据 / 落盘 / 投递 | PASS 体积闸放在**元数据命令**里，因为 Android 选图 / 桌面粘贴 / 桌面拖入三条入口最终都要经过它——「唯一能一次覆盖三条路的落点」（注释原文）；`save_todo_image_bytes` 只收 raw body 并按 **magic bytes** 白名单 | 不适用(理由)：单次读元数据/写盘 | PASS 登记的是**用户原路径**且落在 `media_dirs` 之外 ⇒ 缓存清理（只删那三个目录）**动不到用户的原始文件**；同一件事在投递时由 `send_todo_image` 的 `record_local` 按 cid+peer+direction upsert，**不重复记账**（注释点名「同一行」） | PASS 文件名 `image-{uuid}` 不含远端输入；失败文案具体（「不是文件」/「读取文件失败」） \| PASS 有条目化理由指到用户 2026-09-21 的真实反馈（「新增群任务时图片无法预览」）——说明这条不是凭空设计；哈希与写盘都在阻塞池 | PARTIAL 有 `todos` 单测；待办图片跨实例投递仍缺轮次 | PARTIAL 无具名 `code=`；但注释明确「同一条法不能『有界就例外』」，即体积闸与线程池纪律不可因"有界"而豁免 | **PARTIAL** |
| F-GRP-009 | 当前生效的群公告（会话列表 📢 标记的数据源） | PASS 一条 SQL 捞出全部 `announcement` / `announcement_delete` 且 `conv_id LIKE 'group:%'`，按 `(seq, msg_id)` 排序 | 不适用(理由)：纯读 | PASS **为什么不复用前端缓存**写得明白：「前端不能从 `chat.messages` 折叠 —— 那是 ~4 个会话的 LRU 缓存，列表要覆盖**全部**群」（否则"没缓存的群没有标记"就是假状态）；折叠规则与 `ChatWindow.vue` 一致：每群保留最后一条公告、墓碑按 `ann_id == 公告的 msg_id` 命中 | PASS 群聊历史一长就是几百行，且挂在会话打开刷新链上 ⇒ 整段进阻塞池（否则公告扫描会排队别的命令） | PARTIAL 有群轮次；**公告的跨实例投递仍零证据**（同 F-GRP-004） | PARTIAL SQL 错误经 `map_err` 向上（不折叠成空）；但无具名 `code=` | **PARTIAL** |
| F-PLF-017 | 设置窗关闭 / 辅助窗预热 | PASS `close_settings_window` 用 `close()` 直接销毁（设置窗是**关闭即销毁**，`AUX_WINDOWS_RESIDENT=false`），且标题栏关闭键走**同一条路**（`window_close` → `close()`）；移动端桩存在的原因写明：`generate_handler!` 无条件列出，桌面专属命令必须有对应物否则移动端编译不过 | 不适用(理由)：单次窗口动作 | PASS `prewarm_aux_windows` **刻意不自己查窗口存在性**——`ensure_aux_window(reveal=false)` 的快路径就是"已存在⇒返回、什么都不做"，自己写一次 `get_webview_window` 判存在**正是本仓库那条护栏禁止的形状**（并发下会开出第二个窗口），"而且这里连必要性都没有"；预热与真正打开**共用同一份构造** `ensure_preview_window`（注释：两份 builder 会让"预热出来的窗口和真正打开的不一样"这种缺陷查不出来） | PASS 预热失败`let _=` 是有意的：「失败不影响后续真正打开（那时的错误才是用户需要看到的）」 | PASS `lib_window_tests` 有窗口源码断言族 | 不适用(理由)：窗口预热失败静默是设计，且真正打开时会再报一次错 | **PASS** |
|F-PRS-004|网络诊断快照|PASS 六个 mutex 快照 + 蓝牙事实 + 数据库文件读数，**整段进阻塞池**（注释：面板每条判据都必须是"此刻"的，但采集不许占住 worker——"不在热路上但会卡住别人"）|不适用(理由)：纯读|PASS **两类事实互不冒充**：`mode`/`bound_ip`/`tcp_listen`/`udp_port` 只描述局域网，蓝牙在 `bluetooth` 里独立描述——注释记着「纯蓝牙用户不会再看到『整机 offline』（用户 2026-09-13 的反馈）」；「最近事件」已并进运行日志、这里不再返回（单一事实源）|PASS 三态 `auto/manual/offline` 分明，并区分 **`actual_bound_ip`（auto 模式下 Discovery 实际绑的真实 LAN IP）与配置地址**（`tcp_listen` 仍用配置地址）——不把"配置的"当"实际的"| 不适用(理由)：诊断面板只在**开发者入口**（用户侧没有正式入口）是**产品取舍**，不是「可验证」的缺口；面板数据形状另有 `lib_tests` 断言。按本册口径「不适用 ≠ 通过」，不计入通过率 —— 若以后要给用户正式入口，这一格要重新按新入口验 |PARTIAL 诊断命令本身是诊断出口，无 `code=` 需求；但"读失败"路径本轮未读到|**PARTIAL**|
|F-FIL-008|共享根 / 接收目录设置|PASS 两者都要求 `is_dir()`（目录存在）；路径来自原生目录选择器|不适用(理由)：单次设置|PASS **macOS 安全作用域书签与路径一起落库**（`user_dirs::store`），注释写明「沙盒里书签是重启后唯一还带权限的来源」；且**书签建不出来不让动作失败**（未沙盒构建会失败，而那时路径本来就能用）；落库成功后才更新内存值|PASS 目录不存在有明确文案；后续新接收的文件落到新目录|PARTIAL 有 `user_dirs` 相关测试；书签在沙盒构建下的真实行为属**真机/签名构建**范畴（本轮 BLOCKED）| PARTIAL（2026-11-02 部分收口）共享目录两条命令的**拒绝与失败**已配码（此前整族 0 个 `code=`）：`code=SHARE_REJECTED action=tree reason=not_friend\|timeout`、`action=download reason=not_friend\|no_route`（`download/no_route` 正是 2026-09-23 A1 的旧形状：请求从未离开本机）。判据 `share_command_failures_carry_named_codes`。剩余：书签在沙盒构建下的真实行为仍属真机范畴 |**PARTIAL** ★ **一条产品问题**：`set_share_dir` 只校验"是目录"，**指向 `/` 或家目录也会通过** ⇒ 好友即可通过 `ShareTreeRequest` 浏览整盘。这是"用户显式选择"的边界，不是越权；但**界面上没有任何"这个目录范围很大"的提醒**，已列入待拍板|
| F-GRP-010 | 群投递摘要 / 群历史手动同步与取消 | PASS `get_group_delivery_summaries` 对非群会话直接返回空；只取**仍有非 delivered 行**的消息 ⇒ 结果天然很小；返回 `{delivered, pending, cancelled, failed}` 四计数 | PASS 历史同步是**协作式取消**：当前页处理完就停、**已拉到的部分保留**；手动同步与取消都返回**裁决短码**（`started`/`already_running`/`no_source`/`no_group` 与 `requested`/`not_running`/`no_group`） | PASS 两条命令**都不等结果**——注释写明「等结果就等于把『点了没反应』变成『点了卡住』（这条需求的最后半句是『别让用户感觉到卡顿』）」；终态由后台那一趟通过 `group-history-progress` 的 `cancelled` 相位发出 | PASS 前端只认短码、不猜语义（与 `cancelFeedback` 同族的做法）；已拉到的部分不会因取消而回滚 | PASS `group` 轮次 + `ghsync` 轮；`historyerr`/`todopick` 等 CDP 段覆盖错误面 | PARTIAL 短码是"结论型返回"的正面样本，但没有具名 `code=` 进日志（并入 B1-F1 族） | **PARTIAL** |
| F-GRP-011 | 渲染切换 / macOS 窗口圆角 / 群文件投递摘要 | PASS `set_message_render` 的校验与 `send_message` 里那条 render 分支**逐条同构**（归属/会话/kind/已撤回），不是第二套判据 | 不适用(理由)：单次切换/绘制/读取 | PASS `apply_macos_window_shape` **必须在 WebView 加载完成后调**（前端 `onMounted`）：注释写明「setup 阶段设会被 wry 替换 contentView 丢失」，非 macOS 为无操作；`get_group_file_delivery_summary` 返回 Option（没有台账就是 None，不造假数据） | PASS 拒绝理由具体（"只有文本/代码消息可以切换渲染"/"已撤回的消息不能切换"）；圆角与背景色跟随主题 | PASS 有 `rowpair`/`msgovf` 等 CDP 段覆盖渲染呈现；`route_tests` 覆盖群文件摘要 | PARTIAL 三条都无具名 `code=` | **PARTIAL** |
|F-PLF-018|移动端所选文件导入（`content://` → 真实路径）|PASS 非 `content://` 一律原样返回（桌面本来就是真实路径）；Android URI 经 `tauri-plugin-fs`（Android 侧走 ContentResolver）复制到 `cache/imports/.incoming-<uuid>`，再把**真实路径**交回原发送链|不适用(理由)：单次导入复制|PASS **平台差异只在边界处理**：注释写明「后面的图片预览、缩略图、断点重传全都不用改」；整文件复制是 O(体积) 同步 I/O ⇒ 离开 async worker（600MB 复制会占住一个）|PASS 失败文案具体（"打不开所选文件"）；根因记录到用户 2026-09-12 安卓真机实测（"文字能发、代码能发，但发附件/图片总是失败"），并指出插件里 `FilePickerUtils.getPathFromUri` 是**没人调用的死代码**|PARTIAL 有 `mobile_picker` 相关测试；**Android 真机路径本轮 BLOCKED**| PARTIAL（2026-11-02 部分收口）**导入失败与转码降级**已配码：`code=HEIC_TRANSCODE_NULL`（Kotlin 返回 null，保留原文件）、`code=HEIC_TRANSCODE_FAILED`（JNI 调用失败）；同意好友那两条链的路由错误复用 `E2EE_PUBKEY_MISSING`（返回值与日志**两个通道都有码**）。判据 `mobile_picker_failures_carry_named_codes` |**PARTIAL**|
|F-PLF-019|目录读取 / 打开接收目录 / 密钥轮换查询|PASS 三个 getter 是薄读取（`get_share_dir` 返回 `Option`，未设置就是 `None`，不编默认路径）；`get_friend_key_rotations` 一次内存快照 + 每个候选一次好友点查|不适用(理由)：纯读|PASS `open_downloads_dir` 的打开动作走 **`open_dir_native` 唯一门面**——注释写明「macOS 的沙盒**禁止 fork** `/usr/bin/open`，旧实现在那条路上**点了没反应又不留日志**（FUNC-01）」；且先 `create_dir_all` 再打开（目录被删也能打开）；`get_friend_key_rotations` **只返回仍是好友的条目**——「删除好友后横幅必须立刻消失」|PASS **这一族有具名码**：打开失败 `code=OPEN_DIR_FAILED`、建目录失败 `code=OPEN_DIR_CREATE_FAILED`，前端拿到的仍是可显示字符串| PASS（2026-11-02 复核）三条命令里确实没有错误面可验：共享根 / 接收目录 getter 是内存字段直读（设置错误由设置页那条链负责，已有 A 档错误块）；密钥轮换查询在 `lib_friend_identity_tests` 有**源码实质断言**（逐句读 `get_friend_key_rotations` 函数体 + 候选写入的两个前置条件） |PASS 失败路径带具名码并留痕（同族里少见的正例）|**PARTIAL**|
| F-PRS-005 | 网卡枚举（设置里的网卡选择器） | PASS 一次 `getifaddrs(3)` 系统调用（VPN/容器网卡多时可慢）进阻塞池 | 不适用(理由)：纯读 | PASS **明确拒绝把失败摊成空列表**：注释写明「回 Result 而不是把失败摊成空列表：**空列表在界面上读起来就是『这块机器没有网卡』**」——这正是 B1-F7 立案的同一个理由，而这里做对了 | PASS 过滤规则有依据：排除回环；`is_lan` = **有广播地址**（真实 LAN 的标志）+ 非 link-local + 非 VPN 段；`is_virtual_ip` 覆盖 198.18/19（基准测试段）、100.64/10（CGNAT/Tailscale）、169.254/16（link-local） | PARTIAL 有 `is_virtual_ip` 单测；真实多网卡组合 BLOCKED | PASS 失败经 Result 返回，不折叠 | **PASS** |
| F-CNT-005 | 按 cid 读内容预览（合并转发图 / 待办描述图） | PASS cid 即 sha256（content store 主键）；两条取回路径：① `find_local_path`（已登记本机副本）；② 回落 `find_source` + 安全校验（downloads 下或本机自发内容）；上限夹到 15MiB | 不适用(理由)：纯读 | PASS **锁序纪律**：db 锁内**只做两个索引点查**；`canonicalize` 是文件系统操作（网络盘/慢盘可挂任意久），**绝不放在锁持有期间**——注释记着旧形状「持 db 锁等 IO，还构成 **db → downloads_dir 的锁序耦合**（审计 2.1d）」 | PASS `find_source` 返回 `Ok(None)` 时报「内容不存在」而不是空内容；安全边界与 `read_file_preview`/`resolve_media_path` 同口径（单一家） | PASS 有 `content` 侧测试与 `contentpull` 36 轮 | PARTIAL 无具名 `code=` | **PARTIAL** |
| F-PRE-018 | 收藏列表 / 外链删除 / 缓存信息与策略 | PASS 四条都是薄读或单条写；`remove_external_link` 只在**真删掉**时才写库（按 id 匹配，未命中不落盘） | 不适用(理由)：单条读写 | PASS `list_favorites` 一次全表读 + **每行一次 stat** 填 `available`——前端据此把"副本不在了"渲染成「已清理」占位，**而不是让用户点开才发现打不开**；纯文本/代码没有副本，按"可用"处理（"它没有可丢的东西"）；`get_cache_info` 是媒体目录**递归 walk** + stat 数据库文件，挂在设置页"打开设置就打" ⇒ 必须离开 worker | PASS 缓存策略的 `None`/`0` 明确表示"不限制"；读取失败经 `?`/`map_err` 向上（不折叠成空） | PASS 有 `favorites_tests` 与缓存清理测试族 | PARTIAL 无具名 `code=` | **PARTIAL** |
| F-PLF-020 | 四个开窗命令（日志 / 群任务 / 图片预览 / 外链） | PASS 四条都是 `#[tauri::command(async)]` 且都走 `ensure_aux_window`；`open_group_todos_window` 的 `group_id` **跨窗口当指令用** ⇒ 先夹紧（非空、≤40、`[A-Za-z0-9_-]`）；`open_image_preview` 先 `validate_preview` | 不适用(理由)：单次开窗 | PASS **"先写当前值，两条路都读它"** 的模式解决了「新建窗口的第一条事件必然发丢」：已开着 ⇒ 定向 emit（`preview-gallery` / `group-todos-target`）叫它重取；刚新建 ⇒ 挂载时自己 `get_image_preview_gallery` / 读暂存上下文——注释写明「两条路都读同一份**当前值**，所以谁先到都一样，**不存在『丢一次点击』**」；`open_link_window` 是**唯一保留系统标题栏**的窗口（加载远端页面，套自绘标题栏要 iframe，而大量站点 `X-Frame-Options` 会直接白屏），关闭即隐藏 | PASS ①「第一次点没反应」这个用户可见症状被上面那条模式正面解决；②`open_log_window` 再次记录 Windows「建 WebView2 会在调用线程泵消息 ⇒ 与 IPC 重入 ⇒ 主线程永久挂死」（2026-09-20 真机），并说明为什么不再需要"整个命令搬回主线程" | PASS `lib_window_tests` 有窗口源码断言族；`get_image_preview_gallery` 与 emit 两条路读同一份值 | 不适用(理由)：开窗失败由各自命令返回 Err，另有 `lib_window_tests` 钉形状 | **PASS** |
| F-OBS-002 | 前后端契约双向对账（161 命令 / 事件面） | PASS 门面唯一：`IPC 只能从 src/api 门面走`（含「6 条命令在 api 上根本没有包装」的回归） | 不适用(理由)：这是判据不是用户操作 | 不适用(理由)：同上 | 不适用(理由)：同上 | **PASS（我实跑）** `node --test src/api/events.test.ts src/utils/mapContract.test.ts` ⇒ **EXIT=0，17/17**；另独立 `comm` 复算：注册 161 / 去重调用名 160，孤儿仅 `get_topology`（`events.test.ts:375` 自declare 无 UI 入口） | PASS 命令名与注册表逐条对账、「门面之下不许留没人引用的包装」都是现成判据 | **PASS** |
| F-OBS-003 | 诊断面：错误分类 / 上限 / 脱敏 / 访问控制 | 不适用(理由)：非用户动作 | 不适用(理由)：同上 | PASS 单文件 512 KB 轮转（`logging.rs:140/1070`），有真文件读写测试 `logger_persists_to_file_and_rotates:1715` | 部分：日志窗口有独立 entry（`logs.html` + `src/entries/logs.ts`），用户可查 | **已证**（上两行测试名 + 我跑通的对账族） | **PARTIAL** 具名 `code=` 共 **87** 个、日志调用 363 处（error 81 / warn 129 / info 153），覆盖面广；但**关键操作结局缺码**（B1-F1）；脱敏是形状级（`diagnostics.rs:19-22`，作者自述并保留文件名/大小以便查传输故障）⇒ 隐私与可查性是**登记过的取舍** | **PARTIAL** |
|F-MSG-071|本地批量删除消息（多选 → 删除，微信语义只删本机）|PASS `commands/favorites.rs:284-311` 是 `#[tauri::command(async)]`；上限 500 条（`MAX_DELETE_BATCH`，理由写明：整批一个事务会长期握住单连接的那把 db 锁）、空列表直接返回 0；`db/message_delete.rs:23-59` 只删 `KindClass::Bubble`，Silent（回应/撤回/置顶）与 Card（公告/任务/投票）不在可删范围——注释称之为「第二道闸门」|不适用(理由)：不可逆动作没有「取消」，只有事前二次确认（`ChatWindow.vue:1441` 的 `doBatchDelete` 由 `confirmBatchDelete` 驱动）与**事后无撤销**（硬删）|PASS 一个事务里删 `messages` + 连带的 `outbox` / `group_outbox`，再按剩余条数重算会话摘要与未读（`MIN(unread, remaining)`），任一步失败整体回滚；`useChatStore.deleteMessages` 乐观移除、失败按旧快照回滚（注释写明不能让界面停在「看起来删掉了、刷新又回来」）|PASS 成功 toast 带实际删除条数；失败走 `toastError`| PASS（2026-11-02 收口）三件事都有具名用例：`delete_messages_clears_outbox_and_recomputes_summary`（单聊 outbox + 摘要重算 + 未读收敛）、`delete_messages_clears_group_outbox_rows_for_every_member`（**群补发另一张表**，本批新增）、`delete_messages_refuses_non_bubble_kinds`（Silent/Card 不可删）+ `delete_messages_with_empty_input_is_noop`。变异反证：删掉 `DELETE FROM group_outbox` 那一句 ⇒ 红并报「下一次 flush 会推给成员」 |PARTIAL 只有一行 `info`（「本地删除消息 N 条（不影响对方）」）+ 失败向上抛；无具名 `code=`|**PARTIAL** ★ 两处值得记：① ~~`message_delete.rs:2` 文件头写「**标记 `deleted_at` 而非硬删**」，而实现是 `DELETE FROM messages` ⇒ 注释在撒谎（同 B1-F2 的注释漂移族）~~ **本批已改成实话**（硬删 + 只删 Bubble + 写明本仓没有软删列）；② 失败回滚是「用旧数组整体替换」`messages.value[convId]`，await 窗口内新到的消息会从界面消失到下次刷新（极窄，与 Ack 乐观竞态同族，本轮不立案）|
|F-PRE-020|收藏一条消息 / 收藏列表 / 副本预览|PASS `add_favorite` 幂等（先按 `msg_id` 查，命中直接返回原条目，不重复复制文件）；图片/文件复制进 `favorites_dir`，文件名只用 `{id}.{白名单扩展名}`（`favorite_copy_name`，扩展名只留 ASCII 字母数字、限长 10）；复制进阻塞池；`read_favorite_preview` 上限 15 MB|不适用(理由)：单条写入|PASS 复制失败 `?` 向上、不留半条记录；插入竞态（`inserted == false`，另一条先落库）会把这次多复制出来的副本删掉再返回已有条目（`favorites.rs:184-198`）；副本路径解析**比原消息更严**：只许落在收藏目录内、没有「本机发出的消息」豁免（`resolve_favorite_media_path:13-39`）|PASS 副本丢失时 `list_favorites` 逐行 stat 填 `available`，界面渲染成「已清理」占位而不是点开才发现；收藏数上限有 toast| PASS（2026-11-02 收口）收藏与撤回的交互现在有具名用例。原有：`favorite_insert_list_delete_and_idempotency`（同一条再收藏是幂等命中）、`favorite_content_rewrites_only_the_path`、`recall_is_idempotent_and_materializes_content`、`recall_recorded_before_the_message_arrives_still_applies`；本批补**跨两族的那一格** `a_favorite_survives_recall_of_the_original_message` —— 撤回原消息后收藏仍在（独立副本）。变异反证：让 `apply_recall` 顺手删 `favorites` ⇒ 红并报「那是独立副本」，还原 `cmp` 相同 |PARTIAL 无具名 `code=`；成功有 `info`（「已收藏消息 kind=… msg_id=…」）|**PARTIAL**|

|F-GRP-030|群待办徽标读取 / 任务窗口上下文 / 定向展开 / 待办描述图片|PASS `get_group_todo_messages` 只取 `kind IN ('todo','todo_update')` 的原始行（注释写明为什么不用内存缓存：会话缓存有上限，冷群没缓存 ⇒ 徽标就是假状态）；群数上限 400（护栏，截断方向＝少算几个群）；`request_group_todo_focus` 对 group_id / todo_id 分别夹紧（≤40 / ≤80、`[A-Za-z0-9_-]`）；`send_todo_image` 复用 `send_group_file` 管线（`scope=todo`，不进时间线、不弹气泡）|不适用(理由)：读内存 + 单次投递|PASS 定向展开是「写暂存 + 挂载时取走」两条互补路径（窗口未建好 / 已打开都能命中；注释记着 `launchAuxWindow` 单飞时命令根本不会被调用那个洞）|PASS 徽标来自后端原始行而不是内存缓存；窗口复用后靠 `group-todos-target` 定向通知重读| PASS（2026-11-02 复核）原句「未读到 `get_todo_messages_for_conns` 与折叠的具名用例」**已过期**：DB 侧 `db/todo_reads_tests.rs` 四条（只取 todo 类、不是分页读、ascending seq 且带 mention_targets、**按会话分开**），另 `db/messages.rs` 内一条钉「自己那份 SELECT 最容易漏」；折叠侧在前端 `utils/todos.test.ts`（畸形载荷不抛错、未知状态回落待办、墓碑不列、LWW 取版本最大、todo 与 todo_update 同一条定义） |PARTIAL 无具名 `code=`；`get_group_todo_messages` 的读库失败被 `unwrap_or_default()` 折叠成空 ⇒ 徽标全变 0（正是它注释里说的「假状态」），并入 **B1-F7**|**PARTIAL**|
|F-RTG-004|中继配置读取 / 保存前真拨一次 / 跨子网端点增删|PASS `check_relay_server` **不改任何配置**（注释：「判这地址能不能用是瞬时事」），失败分三档并列出试过的端口；`get_relay_config` 缺省＝关（必须显式开启）；端点地址先规范化再存（「加进去了却删不掉」的反面）；删除时把库里脏数据**再规范化一次**比对（用户反馈过的裸 IP 案例）|不适用(理由)：单次读 / 探测|PASS 中继保存三条 `set_setting` **全量写**（没有读-改-写，不存在覆盖风险）；端点增删整段在同一把 db 锁里（判据要看当前列表）|PASS 探测失败给三档原因；口令**只记长度**（日志会被导出、也可能被截图）| PASS（2026-11-02 复核）「probe 三档未逐条读」**已过期**：`probe_splits_the_two_server_fates` 用**真 loopback 监听**（不是 mock —— 判据本身就是「对端关没关 socket」）分开 `rejected`（首行后被立刻关）/ `held`（挂在等待表）/ `unreachable`（没人监听，loopback 立刻 RST 不依赖超时）；端点归一化侧有 `load_relay_runtime` 的用例（默认端口≠LAN 端口、`not-an-ip`、口令混空白一律 None） |PARTIAL 探测有 `kind/tried/token_len` 日志；读失败折叠成空 ⇒ 显示为空，且端点**增删会写回空+新条目** ⇒ **B3-F3**|**PARTIAL**|
|F-PRE-019|外链列表 / 修改一条外链|PASS 上限 20；规范化判据在**同一把锁**里看当前列表（「搬出来就是另一份读、另一个答案」）；`update` 按 id 匹配，规范化时用 `Some(&id)` 把自己排除在重名判据外|不适用(理由)：单条记录写入|PASS 先算规范化值（不可变借用）再取可变引用落值；写回整份列表；`remove` 删 0 条就不写（幂等）|PASS 返回更新后的完整列表（前端不用再拉一次）；非法 / 重名给具体原因| PASS（2026-11-02 收口）输入闸是纯函数，两种形状都钉住：`url_validation_rejects_every_shape_the_ui_can_send`（空/纯空白/`ftp:`/`javascript:`/`file:`/`http://` 一律拒 —— **scheme 不设限等于把任意协议丢给 OS**；http(s) 允许、两端空白 trim）、`normalize_rejects_bad_names_and_duplicate_urls_but_spares_self_on_edit`（空名、超长名、规范化后重复的 URL、编辑自己那条不算重复、名称 trim）。变异反证：把 `ftp` 加进允许的 scheme ⇒ 红并报「这个形状必须被拒」 |PARTIAL 无具名 `code=`；`add`/`update` 两处的读失败折叠 + 写回 ⇒ **B3-F3**|**PARTIAL**|
|F-PLF-021|网络启停 / 附近节点探测 / 窗口聚焦 / 权限申请 / UI 语言 / 聊天样式广播|PASS 起停都返回 `RuntimeSnapshot` 并广播（「一件事只有一份前端状态」）；`search_nearby_peers` 只等 2 s 且同时触发一次 BLE 立刻扫描（真机「蓝牙搜不到」的真因是周期错开）；`focus_window` 先按 `dark_mode` 设窗口底色再 show（冷启动白闪）；`request_ble_permissions` 非 Android 空操作；`set_ui_language` **刻意不发** `settings-changed`（曾造成两窗事件乒乓）|不适用(理由)：单次动作；唯一长动作是有界的 2 s 等待|PARTIAL `start_network` / `stop_network` 都是「先起停网络 → 再写 `lan_enabled`」，而写库失败会 `?` 直接返回、**跳过快照广播** ⇒ 网络其实已停、其它窗口仍显示「运行中」直到下次刷新（罕见写库失败，与 B1-F4 同族，不新立案）|PASS 起停回快照 + 广播；附近节点返回的就是当前节点表| PARTIAL（2026-11-02 部分收口）**网络启停**这半有判据了：`network_start_and_stop_persist_after_the_action_and_do_not_echo` —— 先起/停网络再落开关（反过来动作失败时库里已写着新状态）、快照必须在动作之后构建、广播必须排除发起窗口（防回声）。变异反证：把 `set_lan_enabled` 挪到 `network::start` 之前 ⇒ 红并打印两处位置。**仍缺三项**（2026-11-02 订正：原写四项，其中「UI 语言」那项已有判据 `set_ui_language_stays_silent_to_avoid_the_event_ping_pong`，见 F-PRE-016）：附近节点探测 `search_nearby_peers` / 窗口聚焦 `focus_window` / 权限申请 `request_ble_permissions` 各缺一条具名用例（E2E「关发现轮」验的是 Discovery，与这几条命令不是同一层；三者都吃 `AppState` 或平台句柄，现无测试用 AppState 构造器） |PARTIAL 无具名 `code=`；`focus_window` 的四个 `let _` 把 show/focus 失败吞掉（「通知点了没反应」在日志里查不到）★ 另记：`broadcast_chat_style` 直接 `tx.send().await`，**没走** `send_over_order` 的 `SEND_QUEUE_FULL_TIMEOUT` ⇒ 对端写不动时会卡到看门狗收链；调用点是 `void … .catch()`，用户无感，故不立案|**PARTIAL**|
|F-GRP-031|群文件面板 / 群公告删除 / 共享目录树|PASS `list_group_files` 先把 DB 行取全**立即放锁**再做 N 次 stat（注释：持锁做 stat 会堵整条消息链路落库）；自己发的文件按磁盘判原件（不参与 recipients）；`delete_group_announcement` 仅群主、发**墓碑**不删行（与接收端 owner-only 校验对齐）；`request_share_tree` 先验好友、有直连精确发、无直连借一跳中继|PASS `request_share_tree` 有 10 s 超时；发送失败与超时都会把 pending 那条 oneshot 移除（不留悬挂条目）|PASS 共享树超时返回人话错误；群文件面板的信封状态按磁盘真相判（`local_path_state`），不是只看 DB|PASS 群文件面板分 local / receiving / failed / remote 四档；公告删除全端折掉横幅|PASS（2026-11-02 复核）三块分别有凭据：①群公告删除的**越权**由 5.16.45 的配对判据钉住（`group_command_rejections_are_traced_not_silent` 里的 `announcement_delete/not_owner`）；②群文件面板由 `group` 轮（37 断言）覆盖，服务侧的 `ShareFileRequest` 臂另有**有界队列**判据（`lib_file_tests.rs::share_file_requests_go_through_the_bounded_queue`）；③共享目录树的路径闸是 `path_under_any`，`files_tests.rs` 里含 `downloads_evil` 前缀绕过形状的反例。**跨实例的公告投递**仍无轮次（与 F-GRP-004 同一条，属 BLOCKED 那族）| PARTIAL（2026-11-02 部分收口）共享目录那半已配码（见 F-FIL-008）。本行原先点名的两处折叠仍在：`get_group_file_recipient_status(...).unwrap_or_default()` 与 `summary=None → (0,0)` 把读失败显示成「尚未登记 / 0 投递」（非破坏性折叠，同 B1-F7 那一族，**未改**） |**PARTIAL**|
|F-OBS-012|诊断包导出 / 运行时诊断 / 默认昵称 / 预览相册|PASS `export_diagnostics_bundle` 读三份文件 + 脱敏 + 写盘整块进阻塞池并等待；HOME 拿不到只少脱一类不阻断；`get_runtime_diag` 四个 COUNT 进阻塞池（INV-P34 注释）；`default_nickname` 只派生不写库|不适用(理由)：单次读 + 写一个文件|PASS 导出失败返回错误；诊断面不写库、不改状态|PASS 导出返回 `BundleSummary`；诊断面板与命令读同一份 `RuntimeDiag`| PASS（2026-11-02 复核）「未读到脱敏用例」**已过期**：`diagnostics.rs` 有两条 —— `redact_masks_the_four_shapes_seen_in_real_logs`（真机里现读到的那四类形状逐类打掉）与 `redact_keeps_the_triage_signal`（**不误伤排障要用的数字**，如 `bytes=379`；这正是「形状级脱敏」而不是语义 PII 猜测的理由）。文件名/大小故意保留，包头部会告知用户 |PARTIAL `runtime_counts` 每条查询 `unwrap_or(-1)`（未知用 -1 而不是 0，方向对），但 `spawn_blocking` 的 join 失败也被折成同一组 -1 哨兵——前端若把 -1 当数字会显示负数；无具名 `code=`|**PARTIAL**|
## 二、状态机与跨层一致性（逐转移）

**读法**：每张表只写**读到过证据**的转移；没读到的写「待核」，不猜。列的含义：**唯一写入方**指"谁能决定这个状态"（多处都能写就必须写清谁有最终裁定权）；**落库时点**指崩溃后靠什么恢复。

### 2.1 1:1 消息

| 转移 | 触发 | 唯一写入方 | 落库时点 | 网络副作用 / ACK 语义 | 并发与重复 | 用户可见 | 证据 |
|---|---|---|---|---|---|---|---|
| （无）→ `sending` | 用户点发送 | `send_message` | **消息行 + outbox 同一事务**（`db/messages.rs:53`） | 尚未发出；先入队再投递（INV-003） | 同 msg_id 由 `INSERT OR IGNORE` 幂等 | 气泡"发送中" | `chat.rs:745-789` |
| `sending` → `sent` | `try_send` 成功（进了 mpsc） | 发送侧 | outbox 行仍在 | **`sent` ≠ 对端收到**：只代表进程把帧交给 writer | — | 气泡按"已发出"画 | 注释 `chat.rs:740-744` |
| `sent` → `delivered` | 对端 `Ack` | `handle_messaging` 的 Ack 臂 | 删 outbox 行 | **对端落库之后才 Ack** ⇒ `delivered`＝对端已持久化（`handle_messaging.rs:91-98`） | 重复 Ack 幂等；迟到 Ack 见 6.2 | 双勾 | 同上 |
| `delivered` → `read` | 对端 `ReadReceipt` | 读回执臂 | `read_receipts` | 回执本身也带 pending 兜底（见 F-MSG-050） | — | 双勾变色 | `chat.rs:1244-1300` |
| `sending`/`sent` → `failed` | outbox 期限到 | `outbox_sweep`（**写库成功才 emit**） | 置 failed + 删行 | 只有写成功才 emit `message-failed`；失败则保留行下轮重试（注释："绝不界面说失败、行还在、又重发"） | 离线保留 7d（INV-P04），可达 120s | 气泡失败 + 可重发 | `outbox_sweep.rs:185-206` |
| `sending` → `cancelled` | 用户取消 | `cancel_message`（**数据库裁定**竞态） | 单事务 | 群分支额外 emit | `AlreadyDelivered` 时拒绝并说"已经传完" | 六档人话（`cancelFeedback`） | `chat.rs:136-155` |
| 任态 → `recalled` | 撤回 | `recall_message` | 账本 + 物化**两笔独立写**（缺事务） | 帧先发后物化 | 幂等短路只看账本 | 正文清空 | **B1-F6** |

**终态**：`delivered` / `read` / `recalled` / `cancelled` / `failed`（`messages.rs:731`、`offline_queue.rs:375` 有终态守卫，不回退）。

### 2.2 群消息（成员级）

| 转移 | 触发 | 唯一写入方 | 落库 | 语义 | 证据 |
|---|---|---|---|---|---|
| （无）→ 每成员一行 `pending` | 发送 | `insert_group_outbox` | 与消息同批 | 一条群消息 = 每成员一行 | `db/group_offline_queue.rs:7` |
| `pending` → `delivered` | 成员 `GroupAck` | `ack_group_delivered` | 单事务；delivered 墓碑按条件删 | 只有 `prior == pending` 才把**消息**推到 delivered | `:49-101` |
| 迟到 Ack（行已 cancelled/failed） | 成员 Ack | 同上 | 只改行 | `LateApplied`：**绝不把 cancelled 提成 delivered**（有测试） | `cascade_tests.rs:1188-1203` |
| `pending` → `cancelled` | 用户取消剩余成员 | `cancel_queued_group_message` | 单事务 | 已 delivered 的行不动；有 pending 才能取消 ⇒ 可能落 `partial_cancelled` | `:103-117` |
| 行 → `failed` | 逐行过期 | `outbox_sweep` | 行标 failed（**不删**） | 删了就再也说不清"谁没收到"；`delivered>0/cancelled>0` 时**不折消息为 failed** | `outbox_sweep.rs:246-311` |
| 全行放弃且无人收到 | 期限到 | `finalize_expired_message(group=true)` | 单事务 | 写成功才 emit `message-failed` | `:340-359` |

### 2.3 文件传输

| 转移 | 触发 | 唯一写入方 | 落库 | 语义 | 证据 |
|---|---|---|---|---|---|
| （无）→ `pending`/`active` | 发起/接受 | 发送/接收侧 | `file_transfers` | 群里另有 `group_files`/`group_file_recipients` 一本账（FUNC-03 记着幽灵行旧缺陷） | `db/file_transfer.rs:186-191` |
| 任态 → `done`/`failed`/`cancelled` | 唯一终局出口 | **`finalize_file_failure`**（顺序：气泡→台账→关队列） | 单事务 | `done` **不降级**；`failed` 可被下一轮重新激活（有测试） | `db/file_transfer.rs:23-34,120-180` |
| 写盘失败（含盘满） | chunk 写错 | `fail_receive` + 回否定确认 | — | 立即告诉发送端停；但**盘满这一档不分类、且保留 `.part`** | **B2-F1** |
| 用户取消 | 点取消 / 对端 `FileCancel` | **`apply_local_cancel`（两者共用）** | 单事务 | 点亮所有在途槽位 → 停接收 → 落库 → emit；`by` 只进日志 | `commands/files.rs:776-800` |

### 2.4 其余有生命周期的对象

| 对象 | 状态与出口 | 持久化 | 备注 |
|---|---|---|---|
| `outbox` / `group_outbox` / `file_outbox` | 行只在 Ack/GroupAck 后删；否则按期限或次数收口 | 三张表 | 发送侧崩溃窗口由"消息+队列同事务"关闭 |
| 内容取回 `content_transfers` | `queued/active/verifying → complete / rejected / incomplete` | 表 + 磁盘 | 8 次退避后 `Rejected`（终态，不再自动重取）；`incomplete` 是"还能再取" |
| 更新器 | `idle/checking/downloading/ready/installing/failed/cancelled/unsupported` | **无（纯内存）** | 重启即丢；`installing` 不可取消（**B1-F3** 边界无守卫） |
| 任务中心 | `queued/running/blocked`（**派生**，无自有状态） | 无 | 只列未完成；状态由三张台账现读（F-PRE-003） |

---

## 三、缺失测试与故障注入计划

### 3.1 现有注入能力（实测，不是转述）

10 类故障 × `_lie` 反向对照：脏 `.part`、续传前缀复用、**部分写后崩溃（SIGKILL）**、对端冻结（SIGSTOP→超时）、接收目录只读（盘满近似）、改名失败、源缩小竞态、同名多文件、100MB 中途停滞、**发送方中途崩溃**。另有 `groupcrash` / `gossip-late` / `lanoff` / `task` 等轮次。**每一轮都读真二进制、真 TCP、真 SQLite 行、真 sha256**。

### 3.2 **没有**注入能力的类别（这正是缺的测试）

| 缺的注入 | 为什么重要 | 最小可行做法 |
|---|---|---|
| **用户取消经 IPC** | 5 条取消通道的"取消 vs 完成"竞态只能靠真取消触发 | 在 `group`/`gfile` 轮里加一步：发送中途调 `cancel_message`/`cancel_file_transfer`，断言终态是 `cancelled` 且**不被迟到 Ack 改写** |
| **重复 / 乱序 / 迟到帧** | 去重与 `LateApplied` 只有单测，没有跨进程证据 | 用代理重放同一帧两次、把 Ack 延迟到超时之后 |
| **DB busy / 写失败** | **B4-F1** 与 **B1-F6** 都只在"写失败"时才现形 | 在隔离库里加一个一次性失败注入（如 `PRAGMA` 触发 busy），断言落 failed 或重试，而不是静默 |
| **任意点崩溃**（而非定时 kill） | "提交前/后"窗口是状态机正确性的核心 | 在 `insert_message_and_outbox` 前后各插一个 kill 点，断言重启后要么有消息有队列、要么都没有 |
| **盘满的真实形态** | 只读目录只是近似；**B2-F1** 要的是 ENOSPC | 小容量挂载或 `ulimit -f`，断言 `.part` 被删且界面说"空间不足" |
| **网络分区 / 丢包 / 限速** | 现在只有"冻结"这一种 | `pfctl`/`tc` 在隔离网段做 10% 丢包 |
| **时钟漂移** | 消息排序依赖 `seq`，但"时钟钳制"路径没被测 | 把一端系统时间拨快/拨慢 |

### 3.3 前端行为面（这一层原本完全没有）

- 现状：132 册前端测试里 **69 册是读源码文本**；**零组件渲染、零 store 状态转移**。
- 本轮已跑：`--only=convbadge` ⇒ **9/9 绿**（含反向对照）。
- **建议补的段**（按价值排）：① 改设置失败（B1-F4）——注入 `saveSettings` 失败，断言状态行出现且不刷屏；② 撤回后重开会话（B1-F6）——断言正文不"复活"；③ 取消竞态（B1-F1）——断言"已经传完"而不是"已取消"；④ 通知权限被拒（B4-F3）——断言设置页显示"系统已关闭"。
- **纪律**：每段必须配一条反向对照（改坏必须红），否则又是一条空转判据。

## 四、FID → 命令映射（覆盖度的唯一可辩护口径）

**先说结论：我试过三个口径，前两个都不成立。**
① 按"该命令的定义文件是否被本审计文档提及" ⇒ 会得到 **161/161 = 100%**——因为我把缺口模块名写进了文档，**指标被我自己的缺口表污染**；
② 按"命令名是否出现在矩阵里" ⇒ 只有 **19/161 = 12%**——而 `cancel_message` 明明审过（F-MSG-014），只因行内写的是行为描述而没出现名字；
③ 下表按"**我到底读了什么**"分级，只有 A 级计入覆盖。

**分级定义**：**A = 读过函数体或关键分支**（能说出它怎么决定终态/怎么失败）｜**B = 只读过签名、调用点或结构形状**（知道它存在、参数与所在链路，但没读它内部）｜**C = 只在 `grep pub fn` 里见过名字**。

### A 级（计入覆盖）——**机器可数的清单**

下面这份清单是"我读过函数体或关键分支"的命令，**由脚本与 161 条注册表求交并报出拼错的名字**（不是手抄计数）：

```text
get_group_todo_messages
get_group_todos_context
send_todo_image
request_group_todo_focus
take_group_todo_focus
list_group_files
delete_group_announcement
list_external_links
update_external_link
check_relay_server
get_relay_config
list_routed_endpoints
remove_routed_endpoint
start_network
stop_network
search_nearby_peers
request_ble_permissions
request_share_tree
export_diagnostics_bundle
get_runtime_diag
set_ui_language
broadcast_chat_style
focus_window
default_nickname
resend_group_delivery
get_image_preview_gallery
updater_check
updater_install
updater_close
updater_status
delete_messages
add_favorite
read_favorite_preview
open_link_window
open_image_preview
open_group_todos_window
open_log_window
set_cache_policy
get_cache_info
remove_external_link
list_favorites
read_content_preview
open_settings_window
list_interfaces
get_content_transfers
get_topology
notify_desktop
request_content_by_cid
get_device_info
get_friend_key_rotations
open_downloads_dir
get_share_dir
get_downloads_dir
import_picked_file
get_group_file_delivery_summary
apply_macos_window_shape
set_message_render
cancel_group_history
sync_group_history_now
get_group_delivery_summaries
set_downloads_dir
set_share_dir
get_runtime_snapshot
sync_friend_keys
send_group_todo
get_discovery_diag
prewarm_aux_windows
close_settings_window
list_active_group_announcements
save_todo_image_bytes
todo_image_meta
updater_download
save_relay_config
add_routed_endpoint
remove_favorite
add_external_link
clean_cache_now
set_channel_enabled
get_group_reads
get_groups
get_pending_message_operations
read_clipboard_file_paths
save_data_file
media_present
remove_friend
cancel_content_fetch
cancel_file_transfer
respond_friend_request
set_unread_badge
request_attention
shake_window
set_native_titlebar_buttons_hidden
window_close
window_is_maximized
window_toggle_maximize
window_minimize
get_transfers
send_file_auto
resend_message
send_group_message
cancel_message
recall_message
mark_read
send_message
get_messages
get_latest_messages
get_conversations
ensure_conversation
set_conversation_pinned
get_conv_link
get_message_count
search_chat_history
save_settings
reset_settings
get_settings
updater_cancel
update_profile
copy_file
copy_file_to_clipboard
read_file_preview
save_media_as
delete_file
open_file_native
save_outgoing_image
download_shared_file
send_group_file
request_content
delete_conversation
clear_all_data
get_safety_number
get_peers
set_app_active
send_friend_request
get_friends
get_pending_requests
create_group
distribute_group_key
group_add_member
group_remove_member
transfer_group_creator
rename_group
leave_group
update_group_todo
send_group_announcement
pin_group_message
send_group_reaction
recall_group_message
get_logs
clear_logs
get_log_locations
export_external_links
cleanup_external_links_export
import_external_links_file
import_external_links_from_url
ui_heartbeat
report_frontend_slow_op
log_frontend_error
get_previous_exit
restart_app
send_test_notification
export_chat_text
```

计数与校验（复跑即可；若我写错一个名字，它会出现在 `NOT-IN-REGISTRY` 里）：

```bash
python3 - <<'EOF'
import re
doc=open("docs/notes/closedloop-matrix-2026-10-26.md").read()
sec=doc.split("### A 级（计入覆盖）")[1].split("```text")[1].split("```")[0]
mine=[w for w in sec.split() if w]
lib=open("src-tauri/src/lib.rs").read()
m=re.search(r"generate_handler!\s*\[(.*?)\]\s*\)", lib, re.S)
reg={e.strip().split("::")[-1] for e in m.group(1).split(",") if e.strip()}
print("A-level listed:", len(mine), "unique:", len(set(mine)))
print("NOT-IN-REGISTRY:", [w for w in mine if w not in reg] or "none")
print("coverage:", len(set(mine)&reg), "/ 161")
EOF
```

### B 级（不计入覆盖，只说明链路形状）

`save_settings`（读了前端 `persistSettings` 与它的 catch，没读 Rust 侧）· `open_settings_window`/`open_log_window`/`open_group_todos_window`/`open_image_preview`/`prewarm_aux_windows`/`open_link_window`（读了 `#[tauri::command(async)]` 形状与 `ensure_aux_window` 的纪律，没读各自函数体）· `save_media_as` · `copy_file` · `save_data_file` · `start_network`/`stop_network`/`set_channel_enabled`/`get_runtime_snapshot`（只在快照与事件契约里见过）· `get_relay_config`/`save_relay_config`/`check_relay_server`/`list_routed_endpoints`/`add_routed_endpoint`/`remove_routed_endpoint`（只在设置页调用面见过）· `send_file_auto` · `request_share_tree` · `export_diagnostics_bundle` · `reset_settings` · `delete_messages` · `sync_friend_keys`/`get_friend_key_rotations`。

### C 级（仍未审）——**现算，不是手抄**

下面这份清单由脚本从 161 条注册表减去 A 级清单得到；**审完一个就往 A 级清单里搬一个**，下次重算自动缩短：

```bash
python3 - <<'EOF'
import re
sec=open('docs/notes/closedloop-matrix-2026-10-26.md').read().split('### A 级（计入覆盖）')[1].split('```text')[1].split('```')[0]
mine={w for w in sec.split() if w}
lib=open('src-tauri/src/lib.rs').read()
m=re.search(r'generate_handler!\s*\[(.*?)\]\s*\)', lib, re.S)
reg=[e.strip().split('::')[-1] for e in m.group(1).split(',') if e.strip()]
rest=sorted(set(reg)-mine)
print(len(rest), '条仍未审:'); print(' '.join(rest))
EOF
```

**当前仍未审（0 条）**：161 条注册命令全部进过 A 级清单，脚本求交为空。

⚠️ **「0 条未审」只说明命令面读完，不说明闭环做完**——矩阵 92 行里仍有 77 行是 PARTIAL。
> **今天（5.16.38）两件事要一起读，别逐行改：**
> ① **ID 唯一性第一次有机器判据**。现算发现三个 ID 各被两行不同的动作族共用（`F-MSG-060` 首屏读取 vs 本地批量删除 · `F-PRE-018` 外链/缓存 vs 收藏动作 · `F-OBS-007` 日志面 vs 诊断包导出）⇒「引用 F-MSG-060 那一格」从写下那天起就是歧义的。后出现的三行已换新 ID：**`F-MSG-071` / `F-PRE-020` / `F-OBS-012`**（现读全仓零引用 ⇒ 重编号不打断指针）。判据：`scripts/check-doc-numbers.mjs` 新增**判据 G**（行数 / 不同 ID 数 / 总判 PARTIAL+FAIL 三者现算，并回对账本册与 `closedloop-audit` 里那两句手写数；声明被删掉也算红）。
> ② **本表有 15 行的理由列写着同一句**「' + BOIL + '」，而 **B1-F1 已于 5.16.38 收口**（按注册表现数是 **5 道可取消的命令、6 个具名码**，读法与判据见 `closedloop-findings-2026-10-26.md` 的 B1-F1 那节）。这 15 句**今天不逐行重写**：它们是 10-26 当时的状态，批量替换会让 15 格变成 15 份新的手抄。复跑数这 15 行：
> ```bash
> grep '^| F-' docs/notes/closedloop-matrix-2026-10-26.md | grep -c 'PARTIAL 无具名 `code=`（并入 B1-F1 族）'   # 现数 15
> ```
> ⚠️ 命令**必须先挑出以 `| F-` 开头的表行**：整文件 grep 会把上面这段说明自己引用的那句也数进去（今天实测 15 → 17），这正是本仓点过名的「判据读到判据自己的注释」那一族。读代码能回答的是「这条路径存不存在、失败怎么处理」，回答不了「界面上真按下那个按钮时，后端有没有被调到」。

## 五、读数

现算（命令：`grep -cE '^\| F-.*\*\*(PASS|PARTIAL)\*\*' docs/notes/closedloop-matrix-2026-10-26.md` ⇒ **92**；把 `(PASS|PARTIAL)` 换成 `PASS` ⇒ **13**、换成 `PARTIAL` ⇒ **79**）：已走完六格 **92** 行，其中 **PASS 13**、**PARTIAL 79**；另有若干行含「不适用(理由)」的格（不适用≠通过，也不计入这两档）。⚠️ 两个坑：① **不要用** `grep -c '^| F-'`——本文件第四节的「FID → 命令映射」表同样以 `| F-` 开头，会把两表相加（实测报 45）；② **不要用** 要求判级格正好收尾的 `\| \*\*PASS\*\* \|$`——F-FIL-008 那一行的判级格里还接了一段 ★ 说明，会被漏掉（差一行）。立案 **16** 条（P2 十 / P3 六），保留 **6** 条，撤回 **6** 条。

**本文件的引用不受任何守卫保护**（实况见主报告「我自己的两处错」第 2 条：`check-doc-citations.mjs` 管 `file:line` 的那条只吃 `LIVE_DOCS` 那 8 份，`docs/notes/**` 不在内）。所以行号会随改动静默腐烂。二选一，**本审计不新建脚本**（按仓里「新判据先找现成的家」与自己编的规矩要撤）：

- 要它长期不腐烂 ⇒ 由你把主报告名加进 `check-doc-citations.mjs` 与 `check-doc-numbers.mjs` 的 `LIVE_DOCS`（各 1 行改动），代价是每次改代码都可能顶红快速层第 9 步；
- 不加 ⇒ 接受这是一份**带日期的快照**，与本仓对 `docs/notes/*-<日期>.md` 的既有立场一致，复核时按下方命令现验：

```bash
# 现验本矩阵引用的 path:line 是否还在真文件真行范围内（只读，逐条打印越界项）
node -e '
const fs=require("fs"),p=require("path");
const txt=fs.readFileSync("docs/notes/closedloop-matrix-2026-10-26.md","utf8");
const bad=[];
for(const m of txt.matchAll(/(?:^|[^\/\w])((?:src|scripts|docs)[\w\/.-]*?\.(?:rs|ts|vue|mjs|json|md)):(\d+)/g)){
  const f=p.resolve(m[1]); let n=0; try{n=fs.readFileSync(f,"utf8").split("\n").length}catch{bad.push(m[1]+" (文件不存在)");continue}
  if(+m[2]>n||+m[2]<1) bad.push(m[1]+":"+m[2]+" 超出 "+n+" 行");
}
console.log(bad.length?"✗ "+bad.length+" 处失效：\n  "+bad.join("\n  "):"✓ path:line 引用全部有效");
'
```

**这 8 行不等于 B1 审完。** B1 的分母是 161 条命令里挂到 messaging / presentation 的那一部分 + 392 个触发挂点去重后的动作数，已枚举出动作族（消息右键 17 项、气泡 12 项、会话菜单 3 项、好友菜单 3 项、头部导航 7 项、编辑器 6 项、任务中心 8 项、群命令 11 项、收藏 9 项、通道与缓存 9 项），下表是**剩余待审队列**。

## 六、还剩什么没做（命令面已清零，缺口在行为级证据）

161 条注册命令**全部**进过 A 级清单。剩下的不是「没读的命令」，而是**读代码读不出来的那一层**：

| 缺口 | 现状 | 补它要什么 |
|---|---|---|
| 真渲染绑定（界面动作 ↔ 后端落点） | 只有 `convbadge` 一段 CDP 探针拿到真渲染读数（9/9，含反向对照），其余 UI 触发挂点没有运行时证据 | 按动作族补 CDP 段；基础设施已有 67 段 |
| 跨平台 | macOS 为主；**Windows / Android 的功能闭环仍 BLOCKED**（Windows 崩溃取证已有读数，5.14.5） | 真机 |
| 部分成功的终态 | `some_delivered`、群文件 `local/receiving/failed/remote`、任务中心三档——代码分档清楚，但缺「真的只送达一半」的注入读数 | E2E `-lie` 轮次已有先例 |
| 恶意输入形状 | 夹紧规则读到了（ID ≤40/80、批量 ≤500、预览 ≤15 MB、外链 ≤20、群数 ≤400），**但没有注入验证**（越界 ID、超长名、`../`） | 隔离库 / 单测注入 |
| 真机权限与系统交互 | 通知权限（B4-F3）、macOS 安全作用域书签、蓝牙权限 | 真机 + 签名构建 |

## 七、错误链表（六项标准里「可诊断」的专用视图）

| 错误路径 | 产生 | 分类记录 | 安全处理 | 用户反馈 | 诊断查询 | 恢复或终止 | 留痕 | 判级 |
|---|---|---|---|---|---|---|---|---|
| 1:1 消息取消竞态（已送达） | ✓ | **✗ 无码无日志** | ✓ DB 单一裁定 | ✓ 六档人话 | **✗** | ✓ | **✗** | FAIL（B1-F1） |
| 群消息取消 | ✓ | ✓ `GROUP_CANCEL` | ✓ 台账按成员 | ✓ | ✓ | ✓ | ✓ | PASS |
| 取消更新（installing） | ✓ | **✗ 文本断言代替行为断言** | 部分（字面量耦合） | ✓ | **✗** | ✓ 拒绝并保留现场 | **✗** | FAIL（B1-F3） |
| 设置落库失败 | ✓ | **✗ 零记录** | **✗ 界面不回滚** | **✗** | **✗** | ✗ 静默回旧值 | **✗** | FAIL（B1-F4） |
| 崩溃留下 sending/active 行 | ✓ | ✓ 四条启动对账各带具名失败码（`state.rs:1786/1799/1817/1832`，如 `OUTBOX_ORPHAN_RECOVERED` / `TRANSFER_INTERRUPTED_RECOVERED`） | ✓ | 部分（落 failed 后气泡说话） | ✓ | ✓ | ✓ | **PASS**（这是本仓做得最好的一族） |
| Worker 高亮失败 | ✓ | ✓ `onerror` 全量降级主线程（`codeHighlight.ts:62-69`） | ✓ | 不适用(理由)：降级对用户是无感的正确行为 | 待审 | ✓ | 待审 | 待审 |
| 读配置失败后写回（外链 / 跨子网端点） | ✓ | **✗ 被折叠成空、无日志** | **✗ 覆盖旧列表**（只剩新加那条） | **✗ 界面显示「已保存」** | ✗ | ✗（只能手动重新填一遍） | 只有一行「保存成功」 | **FAIL（B3-F3）** |

### 同日补注：`commands/group_file_dispatch.rs` 的「0 个 `code=`」**不是缺口**

扫"整族无码"时它是最后一个命中（14 个 `Err(`、0 个 `code=`），读实现后确认**不该补**：

- 它用的是**结构化错误类型** `GroupFileSendErr::{Cancelled, Retryable, Unrecoverable}` ——
  这正是 INV-P16 的窄口写法（按"能不能重试/是不是用户取消"分类，而不是按中文串猜）；
- 落库/事件那半由 `persistable_group_fail_code` 映射进 `messages.fail_code` 与 `file-failed` 载荷；
- 在这里再写一行 `code=` 日志只会**重复分类**，并按分片重试的次数刷屏。

⇒ 下一次"整族 0 个 code="的扫描把它排除掉，别当新缺口重做（这是本行的口径补充，不是改判）。

## 2026-11-02 复核：F-FIL-001 / F-FIL-002 的「盘满不分类」已经落地（B2-F1）

本册 10-26 给 `F-FIL-002` 的总判是 PARTIAL，理由只有一条：「缺 disk_full 分类 ⇒ **B2-F1**」。
**这条理由已过期** —— 现读三条链都在：

- `network/file/receive.rs::write_chunk`（`:1028-1041`）：`write_all` 失败时走
  `logging::classify_write_failure(&e)` ⇒ 盘满归 `FAIL_CODE_DISK_FULL`、其余归
  `FILE_RECEIVE_WRITE_FAILED`，**OS 原文只进日志**（5.15.35 的形态）。
- `network/file/receive.rs::fail_taken_receive`（`:1187-1206`）：`reason == FAIL_CODE_DISK_FULL` 时
  **删 `.part`** 并留 `FILE_DISK_FULL` 错误行 —— 正是 B2-F1 要求的「该档删续传前缀」（5.15.51）。
- 前端：`src/utils/fileFailReason.ts` 的 `DISK_FULL → file.diskFull`，中英词典两条都在；
  `useChatStore::onFileFailed` 用它拼 toast ⇒ 用户当场看到「磁盘空间不足…请释放后重试」。

群侧另有一条**刻意**的反向口径（不是缺口）：`group_file.rs::persistable_group_fail_code` 的用例断言
盘满**不进**群文件落库词表 —— 可行动文案由 `file-failed` 事件族负责，气泡按通用文案落库。

⇒ 本册这两行的 PARTIAL 只该读成「10-26 当时的状态」；按今天现读，B2-F1 已收口。

### 同批复核：另外三行逐条现读（2026-11-02）

| 行 | 10-26 写的 | 今天现读 |
|---|---|---|
| `F-MSG-040`（撤回） | 「两处 `.ok()` 无任何日志 ⇒ B1-F6」 | **前半已不成立**：`commands/chat.rs:397-407` 现在把「墓碑 + 物化 + 会话预览」交给 `db::apply_recall` **一笔事务**，错误 `map_err` 上抛（注释就写着 B1-F6）。仍成立的是「没有具名 `code=` 日志」——那一族按 10-26 计。 |
| `F-PRE-011`（改设置） | 「`catch {}` 不记日志 ⇒ B1-F4」 | **前半已收口**（5.15.53）：`useAppStore.ts:550` 的 catch 里是 `toast(t("settings.toast.saveFailed"), "error")` + `console.warn("[settings] …")`，判据 `设置落库失败必须上屏（B1-F4）`（`src/utils/designGuards.test.ts:6074`）另钉两向 —— 不许退化回空 catch、那个 key 两册词典都得有。**我第一遍把这一格判成"仍成立"，读串了符号**（见下方「更正」）。真还缺的是「留痕」那一半 ⇒ 本批补 `logFrontendError` 进运行日志。 |
| `F-FIL-001`（发送文件） | 「有通用错误串与 `ACK_STAGE_*`；无 disk_full 具名码 ⇒ B2-F1」 | **按今天读：发送侧仍用 `ACK_STAGE_*` + 自由串，但接收侧的盘满已归类**（见上一节）。这一格要不要跟着翻，取决于"盘满分类"是指接收侧还是含发送侧 —— 本册口径是**接收**，故与 `F-FIL-002` 同结论。 |

采样方法（可复跑）：从本册 77 行 `PARTIAL/FAIL` 里挑与近三版改动重合的行，逐行打开它引用的符号现读，
不按印象改判。今天这一批四行里：**两行完全收口（F-FIL-002、F-PRE-011 的上屏半）、一行前半过期（F-MSG-040）、
一行的口径要说清（F-FIL-001 按接收侧）**。

#### 更正：F-PRE-011 第一遍被我判成「仍成立」，那是读串了同一个文件里的两个 catch（2026-11-02 同日）

那一行**最初写的是"仍成立"**，依据是我在 `useAppStore.ts` 里看到 659 行确实有一个 `.catch(() => {`。
现读那句属于 `api.broadcastChatStyle(...)`（聊天样式广播：无连接节点时刻意静默，理由就写在它下面两行的注释里，
本册 `F-PLF-021` 行也已经把它判为"用户无感，故不立案"），**不是设置落库那条路**。
设置落库的 catch 在 550 行，从 5.15.53 起就有 toast + console 线索，并由 `designGuards.test.ts` 钉着。

⇒ 这条错的形状值得留着：**同一个文件里两个 `catch` 长得很像、行号又挨着，就会串行**。
判"某条链是否还静默"要打开的是**那条链自己的函数体**（这里以 `async function persistSettings()` 为锚），
不是"这个文件里还有没有空 catch"。复跑凭据：`npm test` 里 `设置落库失败必须上屏（B1-F4）` 这条。

**当时漏掉的真缺口（本批已补）**：toast 只解决"当时看见"，`console.warn` 却到不了日志文件 ——
本仓没有任何把前端 console 转进后端日志的钩子（现读：`src-tauri/src/` 里 `console` 只剩 `main.rs` 那句
"别开 Windows 控制台窗口"的注释，`src/` 里也没有 `console.warn =` 这类改写）。
所以 10-26 审计里这一格的 `可诊断可追溯 = FAIL` **确实还没被 5.15.53 覆盖到**：
诊断包读的就是后端日志，那里没有这一笔。修法用现成的家 —— `api.logFrontendError`
（后端 `commands/settings.rs::log_frontend_error` 写成 `logger.warn("ui", "[前端 settings-save-failed] …")`，
带 `code=SETTINGS_PERSIST_FAILED`），同文件蓝牙那一格就是这个形状。

### 2026-11-02 复核：F-PST-001 的 B3-F1（迁移「读 schema 失败当跳过」）两半都已过期

10-26 写的是「4/14 步把『读 schema 失败』当跳过并继续前进版本，且迁移期只有 `eprintln!`（打包后不可见）」。
现读两半都不成立：

- **失败不会再被吞**：`db::run_migrations` 现在是 `(step.run)(conn)?;` 之后才 `pragma_update(user_version)`
  —— 任何一步失败都会上抛，版本号**不会**先走；`init()` 里 `let current: u32 = user_version(&conn)?;`
  同样上抛（注释写明「读不到就中止」）。
- **迁移进度进得来日志**：`LAST_MIGRATION`（`db.rs:80`）在开跑前记 `(current, DB_VERSION)`，
  `state.rs:2031` 把它带进 `code=BOOT_DB_STATE …` 那行（`db.rs:79` 的注释直接写着「审计 B3-F1 第二半」）。

⇒ 这一行的 PARTIAL 只该读成「10-26 当时的状态」；按今天现读，B3-F1 已收口。

### 2026-11-02 复核：F-PRE-019 的 B3-F3（配置读失败折叠 + 写回）已过期

10-26 写的是「`add` / `update` 两处的读失败折叠 + 写回 ⇒ B3-F3」。现读 `commands/external_links.rs`
三处读取都是 `db::get_setting_checked(...).map_err(|e| format!("读取外链列表失败: {e}"))?`
—— 读失败直接上抛，不会再以空列表为底写回。

**当时登记成"仍成立的一处"其实是五处，而且其中一处真是数据丢失**（2026-11-02 同日更正，见下节）：
我那一句写的是「`network/transport.rs:455` 的路由端点拨号循环仍是 `db::get_setting(...).unwrap_or_default()`，
它不写回、下一轮自愈 ⇒ 只是诊断缺口」。分母是错的 —— 我用一条**单行** `grep` 数的，抓不到跨行的写法，
漏了 2 处；把判据的面从 `commands/` 扩到网络层之后，现数是 **5 处**。其中
`network/transport/handle_messaging.rs` 的 `chat_peer_styles` 就是**读-改-写整表**：读失败折成空表后
插入这一条再整表写回 ⇒ 一次抖动把所有已知对端的聊天样式抹掉只剩一个 —— 与外链那两格同形状，不是我说的"只是诊断缺口"。
另一处最坏：`pending_keys.rs` 里 `list_groups` 折成"找不到这个群"后被归进 `GroupKeySendErr::Fatal`
（口径＝"重试无意义"）⇒ 一次 `SQLITE_BUSY` 让那个群的密钥永久不再补发。

**⇒ 五处已在 5.16.24 一并收口**（修法逐处不同：拨号循环＝留痕并跳过本轮、样式表＝读失败就不写回、
群密钥＝新增可重试档 `DbUnreadable`），判据的面与豁免口径一起改；反证与读数在 CHANGELOG 同一节。
本册 `F-PRE-019` 那行右侧的 PARTIAL 因此只该读成"10-26 与 11-02 上午的状态"。

## 二、全项目审计结论

> ## ★ 最终结论（一句话版）
>
> **分母要说清**：**读过的命令 161 条 / 161 条 = 100%**（A 级＝读过函数体或关键分支）；矩阵按**动作族**记 **92 行**，其中 **13 行六格齐（PASS）/ 79 行主流程可用但有具体缺陷（PARTIAL）/ 行级 FAIL 0**。行数少于命令数是因为一行覆盖多个命令（例如「群成员级投递」横跨收发两侧与清扫器）。
> **没有发现会丢消息或文件的缺陷**；**唯一会丢的是用户配置**（外链 / 跨子网端点，读失败折叠后写回，B3-F3；触发罕见）。**共发现 16 条该修的问题**（P2 十 / P3 六），其中 **5 条是同一个缺口**——「出了事没人说、事后查不到」。
> **最该先修的两条**：① 更新时间不可逆边界只靠手抄字面量 + 一条从不调用被测命令的文本断言（B1-F3）；② 撤回的账本与正文两笔独立写，失败后重试会被幂等短路挡死、无启动对账（B1-F6）。
> **读到哪一步**：**161 条命令全部读过函数体或关键分支**（清单在矩阵第四节，脚本现算），但**读完 ≠ 闭环**——77 行仍是 PARTIAL。缺的不是命令覆盖，而是**行为级证据**：界面动作只有 1 段 CDP 探针（9/9 绿），**WKWebView / Windows / Android 仍 BLOCKED**。

六格矩阵与错误链表见本文件第一节、`closedloop-findings-2026-10-26.md`（立案 16 / 保留 6 / 撤回 6）、`closedloop-claims-2026-10-26.md`（注释承诺 ↔ 机器凭据对账）。

**覆盖度实测（结论：161/161 的命令有六格结论；未审清单由脚本现算为空）**。
我试过三个口径，前两个都不成立：① 按"命令的定义文件被文档提过" ⇒ 会得到 **161/161 = 100%**，因为**我把缺口模块名写进了本文**，指标被自己的缺口表污染；② 按"命令名出现在矩阵里" ⇒ 只有 **12%**，但 `cancel_message` 明明审过却没出现名字。
⇒ 唯一可辩护的是**逐命令分 A/B/C 三级**（A＝读过函数体或关键分支；B＝只读签名/调用点；C＝只见过名字），完整分级表在 `closedloop-matrix-2026-10-26.md` 的「四、FID → 命令映射」。读数：**A 级 161 条（全部）**，矩阵 92 行里其余讲的是**行为族**（如"群成员级投递"横跨收发两侧、多张表与清扫器）——它们比单条命令大，但不能拿来充命令数。

基线：main、HEAD `6ca07ca5`、开工时 `git status --porcelain | wc -l` = 0（此后本机另一会话在同一棵树里推进 5.14.x ⇒ **我的数字一律按 HEAD 测、不按工作树测**）、开工当时最新 tag v5.14.2。

> **审计基线 ≠ 当前 tip**：本报告所有分母按 `6ca07ca5` 测。当前 tip 用 `git rev-parse --short HEAD` 现读（2026-10-27 复跑时为 `ea279278`，版本 5.14.9，未 push），最新 tag 用 `git tag --sort=-creatordate | head -1` 现读（`v5.14.7`）。

**进度声明**：矩阵已走完 **92** 行（现算：`grep -cE '^\| F-.*\*\*(PASS|PARTIAL)\*\*' docs/notes/closedloop-matrix-2026-10-26.md` ⇒ 92；同法只换词得 PASS 13 / PARTIAL 79），行级 FAIL 0。**A 级命令 161/161 = 100%**（读过函数体或关键分支；完整清单与求交脚本在矩阵第四节），**未审 0 条**（现算清单同节）。覆盖 B1 消息与呈现、B2 文件与传输、B3 持久化、B4 可观测性与更新链、以及平台外壳与身份/好友/群管理的主要命令。

---

## 一、方法

六项逐格：可执行 / 可打断 / 可恢复 / 用户可感知 / 可验证 / **可诊断可追溯**。取值 `PASS / PARTIAL / FAIL / UNVERIFIED / BLOCKED / 不适用(理由)`；**不适用 ≠ 通过，UNVERIFIED 与 BLOCKED 不计入通过率**。

错误路径按链审：产生 → 分类与记录 → 安全处理 → 用户反馈 → 诊断查询 → 恢复或安全终止 → 结果留痕（矩阵最后一节就是这张表）。

立案要过两道门。**门一 · 断链证明**：先把链上所有兜底逐一证伪（启动四条对账、带结论的事件类、去抖 flush 出口、`-lie` 反向轮次、后端二次校验、插件原生校验）。**门二 · 修改必要性**：收益落在哪档优先级、感知频率、爆炸半径、会不会引入新风险；结论三选一 **修 / 不修（写理由）/ 换更小的修法**，「不修」是一等结论。

---

## 二、我自己抓到的五处假读数（比结论更重要）

1. **把「守卫会替我盯着」当成凭据。** 我写过"落 `docs/notes/` 会被 `check-doc-citations.mjs` 现算核对行号"。读它的选择逻辑后：管 `file:line` 的那条只吃硬编码 **8 份** `LIVE_DOCS`，`docs/notes/**` 不在内，而且对**带日期的历史快照是故意不管**的。⇒ **这几份审计文档里的行号没有任何机器保护，会静默腐烂。** 正解不是新建脚本（违背"新判据先找现成的家"，也违背"自己编的规矩要撤"），而是二选一：接受快照过期，或把主报告加进 `LIVE_DOCS`（1 行，你定）。
2. **把分项加起来当总量。** 我发布过"201 处命令属性"，那是 48+153 推出来的，而 48 来自一条被我 `head` 截断、又被 `sed` 归一过的 `uniq -c`。直接测真值：**207**（54 裸形 + 153 `(async…)`），松 grep 命中 **209** 行 = 207 + 2 处注释文字提及。
3. **锚定闭合括号的检索。** `#[tauri::command]` 这个写法漏掉 **153/207 ≈ 74%** 的 `(async…)` 形，直接造出"`chat.rs` 有 0 条命令"的假 0（实际 19 条）。
4. **`sed` 贪婪 + 后缀匹配。** `sed 's/.*"//'` 把事件名吃干净、`wc -l` 报假 1（真值 21）；用 `endsWith("state.rs")` 判领域归属时实际命中的是 `peer_state.rs` —— 后缀匹配是假归属的常见来源。
5. **读错了层。** 我 grep `updater.rs` 没找到 `signature|verify`，差点报"更新包不校验签名"。实际校验在 `tauri-plugin-updater 2.14` 原生实现里（`src-tauri/Cargo.toml:92`），公钥在 `tauri.conf.json` 的 `plugins.updater.pubkey`，`scripts/updaterManifest.test.ts:38` 断言每个平台条目都带签名，CI 还有 tag-only 私钥 preflight（长度 348 / base64 合法 / 以 `untrusted comment:` 开头 / 密码配套，错一样就 `::error` 停，`.github/workflows/build-macos.yml:54-93`）。**这是本轮最贵的一课：机制常常住在你没想到的那一层。**

另有一次反向打脸：子代理给的"全仓零磁盘空间检查"是错的（`statvfs`/`GetDiskFreeSpace`/`ENOSPC` 都命中），但那几处全在 `logging.rs`，且是 ADR-0015 §2「零新增 crate」逼出来的错误码识别 ⇒ 结论仍成立，**理由完全不同**（见 B2-F1）。

---

## 三、全量分母（按 HEAD 现算）

161 条注册命令（`generate_handler!`）／**207** 处命令属性（54 裸形 + 153 `(async…)`；松 grep 209 行 = 207 + 2 处注释提及）／159 个前端 invoke 名（另有 160 个去重值的复算，差值来自多行 `invoke(` 写法）／**392** 个 UI 触发挂点（click 297 / select 37 / keydown 37 / contextmenu 6 / input 3 / dblclick 2 / change 1）／96 个 `.vue`／20 张表、schema **14** 版／Rust 发 **21** 种事件、前端 listen 31 个去重名／**260** 处 `tokio::spawn`/`spawn_blocking`（含 `async_runtime::spawn` 与 `thread::spawn` 为 307）、5 个受监督常驻 worker、**2 处不受监督**／`AppState` **61** 处锁、SQLite **单连接**／具名 `code=` **87** 个、日志调用 **363** 处（error 81 / warn 129 / info 153）／**54** 个超时·期限·TTL·退避类常量／`log_throttled` **27** 处调用／前端 132 册测试（**69 册是读源码文本**）、Rust **1172** `#[test]` + 58 `#[tokio::test]`（按基线 `6ca07ca5` 计；**当前 tip 现算 1185**，因为后续提交新增了用例——`git grep -c '#\[test\]' HEAD -- 'src-tauri/src' | awk -F: '{s+=$NF} END{print s}'`；这类数字随提交单调增长，对账时按「不小于基线」读，不要按相等读）、CDP 探针 67 段、E2E 21 轮、护栏 268 例。⚠️ **「Rust 1185」是 `#[test]` 属性个数的 grep 读数，不是 `cargo test` 的用例数**——后者见 CHANGELOG 5.14.9 的运行读数（`--features bluetooth --lib` 1232 passed / 1 ignored），两者口径不同，不要互相校验。

**这些数一律按提交内容测，不按工作树测。** 这条纪律来自当时的实况：工作树被并行会话改着时，按工作树量 `#[test]` 得 1178、按基线 `HEAD`（`6ca07ca5`）量得 1172；现在工作树干净（与 tip 一致）。凡分母都跑 `git grep … HEAD -- <路径>`。

**我实跑过的凭据**（不是转述）：
- `node --test src/api/events.test.ts src/utils/mapContract.test.ts` ⇒ **EXIT=0，17/17**。
- `node scripts/check-domain-map.mjs` ⇒ **EXIT=0**（"每个源文件都有归属"）。
- `node scripts/check-doc-citations.mjs` ⇒ **EXIT=0**；`node scripts/check-doc-numbers.mjs` ⇒ **EXIT=0**（并独立印出护栏 268 条）。
- `comm` 独立复算命令可达性：注册 161 / 调用名 160，**唯一无 UI 入口 = `get_topology`**（`src/api/events.test.ts:375` 自己声明无 UI 入口）。

---

## 四、结论摘要

**13 条 PASS**：窗口原语（最大化判据换成不撒谎的白名单）／文件写入/删除/打开（信任边界到对象、拒绝带具名码）／聊天记录搜索（无注入面、范围钉在会话列表）／群成员级投递（含部分成功与迟到 Ack）／群文件成员台账与重启重放／缓存清理与 VACUUM／崩溃后启动四条对账／更新包完整性与签名／前后端契约双向对账。**79 条 PARTIAL**，行级 FAIL 0。

**立案 16 条**（P2 十 / P3 六）：
- **P2** B1-F3 不可逆操作的取消边界只靠 12 处手抄字面量 + 一条从不调用被测命令的文本断言
- **P2** B1-F4 设置落库失败不上屏也不留痕（含中继策略 / 允许列表 / 语言 / 通知开关；绑定网卡走独立命令，不含在内）
- **P2** B1-F5 1:1 收端解密失败双端零记录
- **P2** B1-F6 撤回的账本与物化两笔独立写可永久分裂
- **P2** B2-F1 盘满不分类 + 续传前缀反把盘锁死
- **P2** B4-F1 59 处写库结果被 `.ok()` 丢弃，其中四处托着明确承诺（撤回 / 文件重试 / 已读×2）
- **P2** B4-F3 通知从不查系统权限、发送失败被丢弃 ⇒ 开了却收不到且无交代
- **P2** B4-F4 探针 `--only=` 打错名字 = 一段不跑、打印「0/0 条判据绿」、退 0（验证层假绿）
- **P2** B1-F7 首屏三处主读把「读库失败」折叠成「空」——会话列表整个消失时最像「数据被清空了」
- **P3** B1-F1 取消类操作结局普遍不留痕
- **P2** B3-F3 五处「读失败折叠成空 + 紧接着写回」会把整份外链 / 跨子网端点覆盖掉
- **P3** B1-F2 任务中心边界注释与代码不一致
- **P3** B3-F1 迁移 4 步 skip 仍推进版本
- **P3** B3-F2 「清除聊天数据」的清表清单是手抄的 15/20，两张台账表被留下且无守卫
- **P3** B4-F2 第 6 个常驻循环（每小时清扫）既不在监督名单、也不在"刻意不碰"登记里

**一条模式观察（比逐条缺陷更有用）**：16 条立案里有 **5 条**属于同一类——**「可诊断可追溯」这一格系统性偏弱**：取消结局不留痕（B1-F1）、设置写入失败零记录（B1-F4）、解密失败零记录（B1-F5）、59 处写库结果被 `.ok()` 丢掉（B4-F1）、通知失败被丢弃（B4-F3）。这不是 5 个互不相干的 bug，而是**同一个缺口在五个出口上的投影**：本仓对"失败**本身**"留痕做得很好（87 个具名码、四条启动对账各带失败码），但对"**正常结局**"与"**被吞掉的次要写**"几乎不留痕。修复时应当成一条线来做（统一"结局也要有码 + 写库结果不许静默丢"），而不是当 5 个独立补丁。

**保留为有意取舍 6 条**（附理由，不修）：命令层不在业务域内（登记过的装配层豁免 + Phase 7，B1-K1）／更新器状态纯内存（B1-K2）／协议无发送方放弃帧靠每小时清扫（B1-K3）／好友公钥有两套读取次序但分叉期有换钥横幅兜底（B1-K4）／同一状态在气泡与任务中心两种读法（B1-K5）／群主离线时发不了群公告（B1-K6）。

**撤回 6 条**：第一轮"严重缺陷"候选里六条被注释中已存在的兜底证伪，逐条记在 findings 末段「不要重复立案」。**这是本份审计里最该被读到的一段。**

---

## 五、横切：同一件事有几套实现

| 机制 | 现算实例数 | 是否单一事实源 | 判断 |
|---|---|---|---|
| 错误码词表 | **87** 个具名 `code=` | **是**（同一形状，支持人员按键检索） | 好，但**覆盖面不均**：`relay`/`mesh` 整个家族 **0 个码**（实测），而「连不上中继」正是最常要查的；关键操作结局也没码（B1-F1） |
| 日志节流 | **27** 处 `log_throttled(...)` | **是**（一个函数 + 各自一个键） | 好。新增日志必须走它，否则垃圾帧能刷满日志 |
| 超时/期限/TTL | **54** 个常量（outbox 三档 deadline、`.part` 24h、群密钥 2h、离线保留 7d、内容退避上限 60s、看门狗 45s…） | 否，但**语义各不相同** | 不建议合并：四种不同失败语义（消息保留 vs 文件重试 vs 密钥 TTL vs 健康检查），压成一个数只会把语义搞丢 |
| 重试 | 4 类：内容取回（**有界退避** 8 次后 `Rejected`）／outbox（**按期限**）／file_outbox（**按次数**）／worker supervisor（**重启上限 5** 后 `WORKER_GIVEUP`） | 否 | 不建议合并（同上）。但**四类都有上限**，没有无界热重试 —— 逐个读到 |
| 取消 | **5** 条通道（消息 / 文件 / 内容 / 群历史 / 更新） | 机制上**文件侧已合并**（`apply_local_cancel` 同时服务用户取消与对端取消，`by` 只进日志、不新增状态列） | 机制好；**结局留痕**不齐（B1-F1） |
| 状态映射（同 status 两读法） | 3 处：气泡 / 任务中心 / 消息 | **是刻意的**（`src/utils/taskCenter.ts:137-148` 明写"两种读法是语义，不是漂移"；现算 `isLiveTransferStatus` 的 10 个引用只落在 `taskCenter.ts` 与其测试两个文件） | 好。不许在组件里再推一遍 |
| 事件重同步 | 2 类：只带 id（回库重查活跃会话）/ 带结论（直接盖缓存，含后台会话） | **是**（`src/api/index.ts:936-943` 写明分类与当年代价） | 好。这是被修过的历史缺陷（后台会话曾什么都不更新），别再"重新发现" |

---

## 六、自研机制能不能换成熟依赖（含维护状况）

结论：**不建议换任何一套**。（甲）每套都很小；（乙）都被本仓判据钉着；（丙）都带域内语义。

| 候选 | 现状 | 成本与收益 | 结论 |
|---|---|---|---|
| `tokio_util::sync::CancellationToken` 替 `file_send_cancels` 槽位表 | tokio-util **已在 `Cargo.lock`**（传递依赖，命中 1 处），未声明为直接依赖 | 收益：少一段自研注册表。成本：本仓取消是**按 `transfer_id` 前缀批量命中**（群文件每成员一条在途流），`CancellationToken` 按树/子令牌组织、不提供"按前缀取一组槽位"；等价改造要重推登记键与群侧调用点并重发判据。**维护事实**：`CancellationToken` 早期实现有引用环内存泄漏，0.7.2 修复 ⇒ 要用就得钉 `>=0.7.2` | **不换** |
| `backoff` 类 crate 替 `content/policy.rs` | 20 行 + 真值表测试（`backoff_is_monotonic_and_capped` 等） | crate 解决的是同一个 20 行；真正决定行为的（8 次上限、60s 封顶、失败原因分档）仍要自己写 | **不换**（为 20 行加依赖，违背 ADR-0015 §2） |
| `statvfs` 做磁盘空间预检 | 本仓**明确拒绝**（`src-tauri/src/logging.rs:132-136`：要新依赖），改用错误码识别 | 不需要新依赖也能解决——复用已有分类器（B2-F1） | **不换依赖** |
| vitest/jsdom 替"零依赖 CDP 探针" | 探针 67 段，真 `vite dev`、真 DOM、真输入管线；仓里写明不引 playwright | 换等于把 67 段真渲染判据作废。缺的行为凭据应**补成探针段** | **不换** |

**诚实边界**：tokio-util 的版本线与泄漏修复来自公开资料（见文末来源），我**没有**跑 `cargo tree -i tokio-util` 核实际解析版本；"已在树里"是 `Cargo.lock` 的 grep 读数。真要据此决策需补一次解析。

---

## 七、大白话：哪儿做得有问题，我要怎么改

**先把好话说清楚**：这仓的恢复能力比大多数产品强。崩溃后启动跑四条对账、每条带具名错误码；群消息按成员逐行记账，某成员离线不拖累别人，超时后行标 `failed` 而不是删掉——**"谁没收到"永远查得清**；迟到的确认只记账、不会把"已取消"偷偷改成"已送达"（有测试钉住）；文件取消是真把发送循环打断，不是只藏进度条；数据库打不开时宁可停在一个说清原因、告诉你数据在哪、让你先复制的对话框里。**我原以为是缺陷的九条，六条查完发现是作者故意这么设计的，理由就写在注释里。**

**但有几条判断规则，是这仓反复做对、而且别处可以直接照抄的**（我把它们单列，因为它们比具体缺陷更耐久）：

1. **权限按"可逆性"分档**，不是一刀切收紧：置顶任意群成员都能做（"置顶错了再取消即可，不必引入管理员角色"）；撤回仅原作者；改名与公告仅群主（"没有中心权威就没有中心授权"）。
2. **读失败怎么折叠，按「哪种错更贵」逐处定**：首屏三处与群列表折叠成空（⇒ **B1-F7 立案**，因为用户会当成「确实没有」）；`media_present` 折叠成「存在」（把在途消息说成已清理比多显示一条更糟）；`get_pending_message_operations` 与 `list_interfaces` 直接抛错——后者注释写得最直白：「空列表在界面上读起来就是『这块机器没有网卡』」。**同一仓三种并存，而且三种都对**——所以修法不能是「统一风格」，只能是「逐处说得出哪种错更贵」。
3. **写顺序就是语义**：撤回收尾前必须先读"还能通知谁"（收尾会把成员行落成 cancelled）；共享收尾函数里不许带通知（会造成"收到取消又回一条取消"的回声）；读-改-写的判据依赖当前列表时必须同一次锁；删主记录先于删附属文件（"留下打不开的收藏"比"文件多占点盘"糟）。
4. **信任边界收到"对象"，不是收到目录**：`open_file_native` 不满足于"在托管目录内"，还要与台账里那条路径一致——因为对端先前投递的 `.command` / `.app` 也在托管目录里。
5. **别用一个事实反推另一个事实**：`Peer::link` 只在命令里补（事件里恒 `None`），界面只认"字段存在且是 bluetooth"——以前用 `ip || 蓝牙直连` 反推，把同一 Tailscale 网段的设备也标成蓝牙直连。
6. **静默事件也走完整可靠管道**：表情回应不计未读、不改预览、不弹通知，但 E2EE / outbox / GroupAck / 幂等 / 离线补发一样不少。
7. **密钥边界靠类型形状**：`get_settings` 返回显式字段而不是整表 dump，`gk:*` 根本进不了交出值。
8. **判据要换掉会撒谎的 API**：`is_maximizable()` 在 macOS 无边框窗上恒假 ⇒ 换成显式白名单，并让测试与 builder 交叉核对。
9. **格式按 magic bytes 判、不认扩展名**：待办图片只放 jpg/png/gif/webp/bmp，改名的 `.command` 混不进来。

真正有问题的是**十六件**。前八件是「用了会踩到」的，后八件更偏「出了事查不到」和「将来会静默坏掉」。**核心仍然不是"数据会坏"**——唯一会丢的是配置（第 16 条）。

1. **「安装中途不许取消」这道门是纸糊的（P2）。** 这个词手抄 12 遍（后端 2、前端 10），跨进程传的是裸字符串，唯一"守卫"的测试只是读源码文本看两个字符串在不在——**从没真的调用过一次取消**。改法：后端提一个常量（改错立刻编译不过）+ 补一条真调用的测试。
2. **改设置没存进去，不提示也不留痕（P2）。** 吞掉的含中继策略、允许列表、语言与通知开关——前两项会改变网络行为。关窗前补写一次的兜底是有的，但"写入真失败"这一路没有记录。改法：先在 catch 里补一条记录（零界面变化）；要不要上屏建议用状态行、别用 toast（拖动取色器时会刷屏）。
3. **对方消息解不开时两边都没记录（P2）。** 不落库、不回确认是对的（不确认才会重发，重发会用新公钥重新加密），但**一条日志都不打**，而同函数的"重复消息"分支专门留痕区分"没收到"和"收到了但确认丢了"。改法：补一条**带节流**的具名记录。
4. **撤回可能永久分裂（P2）。** 本地要写两样（账本 + 清正文），两笔独立写、错误都被丢掉；而"撤回过没有"只查账本。于是"账本成功、清正文失败"之后，再点撤回会被短路返回成功，永远补不上，重启也不修——界面当下像撤回了，重开会话正文又回来。改法：两笔进同一事务 + 幂等看两样 + 别丢错误。
5. **磁盘写满说不清原因，而且"保留续传前缀"这条好意会把盘锁死（P2）。** 自动失败刻意保留半截文件当续传起点——断链场景完全正确，盘满时正好相反：半截文件继续占空间，重试第一片又满。用户唯一解法是手动取消（那会删半截），但界面看不出该这么做。改法：**不引新依赖**，复用已有的磁盘满错误码识别，单列一档并删掉那半截。
6. **取消之后的结局，除群消息外都不留痕（P3）。** 失败本身有码，但"取消成功 / 对方其实已收到 / 这一单已不存在"三种结局一条不写。用户说"我点了取消对方还是收到了"时没有证据。改法：只补"竞态与被拒"两类。
7. **任务中心边界注释过期（P3）。** 注释写"只有四种任务"，代码是六种，第五种已经有测试。危险不是现在行为错，是下一个人拿注释当规格把它删掉。改法：改注释，删掉"只有四种"这种手抄计数。
8. **迁移有 4 步把"读不到表结构"当成"这一步跳过"（P3）。** 跳过之后版本号照常前进，那几列可能永久缺失；而这条输出走 `eprintln!`——打包后没人看得到，启动留痕里也不记数据库版本号。可达性窄，但模式是错的。改法：读不到就中止启动 + 启动留痕补版本号。

**后八件（同样要修，但用户平时不容易直接踩到）**：

9. **读库失败被当成"空"（P2）。** 会话列表、消息历史、群列表、群待办徽标、群文件的"0 人投递"——一次读失败就显示成"你真没有"，用户分不清"我没有"和"这次没读出来"。改法：这几处把 `unwrap_or_default()` 换成 `?`。
10. **清除数据只清了 20 张表里的 15 张（P3）。** 两张台账表被留下，界面只说"已清除"。改法：清单加双向守卫（多一张没登记 ⇒ 红；少清一张 ⇒ 也红）。
11. **59 处"写库失败就丢掉"（P2）。** 其中 4 处托着明确承诺：撤回、文件重试、"已读"两处——丢一次会让界面永远停在"发送中"或让已读重启后消失。改法：只修这 4 处，再加一条"只许降"的计数棘轮，其余 55 处不动。
12. **第 6 个常驻循环没人看（P3）。** 每小时的清扫循环既不在监督名单、也不在"刻意不碰"的登记里。改法：登记一段注释（它能自愈，所以不是 P2）。
13. **通知不看系统权限（P2）。** 系统把通知关了，点"测试通知"仍然说"已发送"。改法：三处失败补具名码 + 设置页直接显示系统权限状态。
14. **探针打错段名 = 假绿（P2，验证层）。** `--only=` 写错名字会打印"0/0 条判据绿"并退 0——**测试没跑，看起来却是绿的**。修复已在另一会话的未提交改动里，我不重复写，只做两向验收（错名字退 2 / 对名字真跑出 N>0）。
15. **`get_topology` 修好了却没有入口（P3）。** 命令实现是对的，但界面上没有任何地方会调它，测试里还专门为它开了一条"无 UI 入口"的豁免。要么接进界面（**这是新功能，要你拍板**），要么删掉——不建议维持现状。
16. **读配置失败后把列表写回去 = 配置被覆盖（P2）。** 外链和跨子网端点的增/改/删都是"读全表 → 改 → 写全表"，而读失败被折叠成空 ⇒ 写回去就只剩刚加的那一条。触发条件是罕见的读错误，但**一旦发生就不可逆**，日志里还只有一行"保存成功"。改法：5 个 `?`，让读失败中止这次写。

**另有几件"看着像问题、其实不用动"（完整六条见第四节 B1-K1…K6）**：命令层不属于任何业务域（登记过的装配层豁免，硬塞进去会让正当引用全变违规）；更新器状态纯内存（重启重走一次只要一条命令）；协议没有"发送方放弃"帧、靠每小时清扫（作者写明治的是永久泄漏不是界面转圈）；同一状态在气泡与任务中心两种读法（写进注释的语义，两处都只有一个函数）。

---

## 八、必须回答的六问

（逐条覆盖全部 **16 条**立案，不只是早期那几条。）

**1）哪些功能会丢数据、永久卡住或无法恢复？**
- **会永久不一致（不是丢数据）**：撤回（**B1-F6**，账本与正文分裂后无自愈路径）；迁移（**B3-F1**，被跳过的一步永久缺列）。
- **会丢用户配置（罕见触发）**：外链 / 跨子网端点的**增改删**在读配置失败时会把整份列表覆盖成「空 + 新条目」（**B3-F3**）。触发条件是罕见的读错误（不是并发、不是竞态），但一旦发生就不可逆，而日志里只有一行「保存成功」。
- **会永久卡住**：**主链上无**。每条都有出口：消息 120s 无 Ack 落 failed、离线保留 7d；文件 30min 期限 + 按次重试；内容取回 8 次后终态 `Rejected`；worker 重启超限 `WORKER_GIVEUP` 要求重启应用。**没有发现无界热重试。**
  ⚠️ 但有一格**卡到下次重启为止**：`files.rs:575` 的 `mark_file_outbox_pending(backoff)` 若写失败，行留在 `sending`，而捞取只认 `pending` ⇒ 这条传输停在"发送中"直到重启（**B4-F1** 四个托着承诺的写之一）。
- **明确不丢数据**：数据库打不开 / 迁移失败 / 备份失败 / 降级——四种都停在启动前，原件不动，并告知数据目录（`src-tauri/src/db.rs:76-130`）。这是本仓最硬的一处。

**2）哪些操作表面成功但真实结果尚未确认？**
首屏读失败被折叠成空（**B1-F7**：会话列表或历史看起来「没有」了，用户无法区分「我真没有」与「这次没读出来」）／撤回（**B1-F6**，界面改缓存、重开会话正文复现）／改设置（**B1-F4**，界面已应用、库没写、重启回滚）／盘满时的失败（**B2-F1**，说了"失败"但说不出为什么）／删会话与清空（**B3-F2**，清表清单手抄 15/20，两张台账留下；界面只报"已清除"）。
注：传输 `sent` 在气泡上按完成画**不算**这一类——任务中心把同一状态算作"等对方确认"，另一方视图说得清，属双视图语义（B1-K5）。

**3）哪些失败对用户不可见、或发生后无法查询？**
解不开对方消息（**B1-F5**，双端无记录）／取消的结局（**B1-F1**，四条通道无码）／设置写入失败（**B1-F4**，无提示无记录）／磁盘满（**B2-F1**，落成通用失败）／迁移被跳过（**B3-F1**，只有 `eprintln!`）／**通知被系统关掉后全部丢弃**（**B4-F3**，从不查权限）／**59 处写库结果被 `.ok()` 丢掉**（**B4-F1**，其中四处托着承诺）／中继连不上（relay/mesh 家族 **0 个具名码**，只登记在矩阵里）。
首屏三处主读的错误（**B1-F7**，`unwrap_or_default` 连日志都不留）／其余 87 个具名码覆盖的路径可查。

**4）哪些任务无法有效取消，或取消后仍有后台工作？**
- **没有"取消不动"的通道**：消息按数据库裁定（竞态输了会说"已经传完"）、文件用 oneshot 打断 chunk 循环并回否定确认、内容取回走状态机、更新有 `installing` 硬边界、群消息按成员台账逐条取消。
- 但 **B1-F3** 让"安装中不可取消"这道边界将来可能**静默失效**（唯一断言只匹配源码文本、从不调用命令）。
- **取消后仍有后台工作（有意）**：`.part`/中继/停滞接收器每小时清扫（对方孤儿流最长 1h 才回收）；群历史 60s 清扫。两处都不在 worker 监督名单（`src-tauri/src/worker_supervisor.rs:13-17` 列了排除理由）；而**每小时那个循环连"刻意不碰"的登记都没有**（**B4-F2**）。

**5）哪些错误缺少明确原因、恢复入口或可追溯记录？**
第 3 问那些。**缺"恢复入口"的只有两条**：B1-F6（撤回分裂后重试被幂等短路挡死）与 B3-F1（迁移跳过不可自愈）。其余是"能自愈但没有证据"或"根本没留痕"。
另有一类**系统性**的：B1-F1 / B1-F4 / B1-F5 / B4-F1 / B4-F3 是**同一个缺口在五个出口的投影**——对"失败本身"留痕很好（87 个码、四条启动对账各带码），对"**正常结局**"和"**被吞掉的次要写**"几乎不留痕。

**6）哪些修复值得做、哪些应保留、哪些需要你决策？**
值得做：见第九节（8 步，按 稳定>流畅>正确 排）。保留（不修，附理由）：第四节 B1-K1…K6。需要你拍板：第十节 6 项（含强提醒无限次这个产品决定）。

## 九、修复路线（按 稳定 > 流畅 > 正确 > 原生 > 安全 > 可维护）

| 顺序 | 条目 | 为什么排这儿 | 依赖 / 并行边界 |
|---|---|---|---|
| 1 | **B1-F3**（常量 + 真调用测试） | 唯一守着**不可逆操作**的边界，且把"文本证明"升级成"行为证明"，不新增运行时风险 | 独立；只碰 `updater.rs` + 一条测试 |
| 2 | **B1-F6**（撤回两笔进一个事务 + 幂等看两样） | 唯一**永久不一致**且无自愈的用户动作 | 独立；`db/recalls.rs` + 3 个调用点 |
| 3 | **B1-F4**（先补记录） | 影响"改了设置没生效"这类跨重启困惑；先可查，再谈可见 | 不被前两步阻塞；"可见"那半需你定 |
| 4 | **B1-F1**（补两类结局码） | 让"我点了取消"可被事后核对 | 与第 1 步同文件族，可并行 |
| 5 | **B2-F1**（盘满分档 + 该档删 `.part`） | 特定场景显著退化；修法纯复用 | 独立；`receive.rs` + `FileJobEnd`（编译器点名所有 match） |
| 6 | **B1-F5**（节流记录） | 安全相关事件不可查 | 独立；一处 logger + 一个节流键 |
| 7 | **B3-F1**（读失败即中止 + 启动留痕补版本号） | 可达性窄，但"半迁移状态"是硬风险 | 独立；`db.rs` 4 处 + `state.rs` 1 行 |
| 7b | **B3-F2**（清表清单加双向守卫） | 只是清理不彻底 + 行累积，不丢数据 | 独立；一处 + 一条判据 |
| 3b | **B1-F7**（首屏三处 `unwrap_or_default` 换 `?`） | **三行**，换掉一次「看起来数据没了」的假陈述；前端错误分支已经存在 | 独立；`chat.rs` 三行 |
| 8 | **B1-F2**（改注释） | 顺手，零代码 | 任意时刻 |
| 8b | **B4-F1**（四处托着承诺的写不许静默失败 + 一条只许降的棘轮） | 它把「界面永远发送中直到重启」与「已读重启后丢」两条都收口；其余 55 处不动，风险最小 | 独立；4 处调用点 + 1 条判据 |
| 8c | **B4-F3**（通知失败补码 + 设置页显示系统权限） | 用户开了却收不到且无交代；修法不新增依赖（插件已在树里） | 独立；3 处 `let _` + 一处状态行；真机读数属 BLOCKED 补证 |
| 8d | **B3-F2**（清表清单加双向守卫） | 只是清理不彻底 + 行累积、不丢数据，但守卫便宜 | 独立；一处 + 一条判据 |
| 8e | **B4-F4**（探针 `--only` 假绿） | **已在隔壁会话的未提交改动里**，我不另写以免冲突；我只做验收：不认识的名字必须退 2、正确名字必须跑出 N>0 | 等其落地后两向都验 |
| 8f | **B4-F2**（第 6 个常驻循环登记） | 零行为变化，只把「未知」变成「登记」；根治是加一条「每个无限 loop 必须出现在监督名单或豁免里」的判据 | 独立；一段注释（可选再加一条判据） |
| 8g | **B3-F3**（五处读失败不许折叠后再写回） | 只改 5 个 `?`；它把「显示错」从持久层挡回去，快乐路径行为不变 | 独立；`external_links.rs` 3 处 + `routed.rs` 2 处 |

每一步的验收都必须做到本仓那条规矩：**新判据要能红**（摘掉修复 ⇒ 判据必须红），否则只是又种了一条空转判据。

---

## 十、需要你拍板（只读阶段我不动手）

1. **B1-F3 的第三刀**：`UpdaterStatus.phase` 要不要从裸 `string` 收成有限取值？（收则前端 10 处引用被编译器逐一检查——这正是收益，但要动 IPC 类型。）
2. **B1-F4 的可见性**：设置写入失败要不要上屏？我建议状态行、不建议 toast；"中继策略 / 绑定网卡"这类要不要单独定更严的要求？
3. **给 B1 动作补 CDP 探针段**：算新增判据、占维护预算。要不要开、先开哪几条？（我建议先开"改设置失败"与"撤回后重开会话"。）
4. **审计文档要不要进 `LIVE_DOCS`**：进则行号被机器盯住（但每次改代码都可能顶红快速层第 9 步）；不进则接受它是带日期的快照。
5. **群任务是「单一共享状态」**：任一被指派人都能把状态置为完成，而且**对全体生效**（不是每人一行的完成标记）。这是刻意的三档鉴权口径，但值得你确认一次：如果产品语义其实是「各人各自打勾」，那要改成每人一行。
6. **强提醒（remind）没有节流**：`remind` 只是一个消息 kind（`commands/chat.rs:533-564` 只做载荷校验），我查遍全仓没找到任何冷却/频率限制，而它的语义是**绕过免打扰的强提醒**。好友之间是否要限次（如 N 分钟一条）是产品决定，我不擅自加。
6b. **共享根可以指向 `/` 或家目录**：`set_share_dir` 只校验「是目录」，所以用户从选择器里选一个很宽的目录就能让好友通过 `ShareTreeRequest` 浏览整盘。这是「用户显式选择」的边界、不构成越权，但**界面上没有任何「这个目录范围很大」的提醒**。要不要加提示、或者对根目录/家目录做软拦，是产品决定。
7. **E2E 与全量护栏都不在提交门禁里**：21 轮真进程 E2E 一次都不在 CI，全量护栏（268 例）只在 schedule/dispatch 跑。要不要点名把某几轮接进去？（涉及时长与 Windows 腿 #47。）

---

## 十一、可复跑验收清单

```bash
git rev-parse --short HEAD                                        # 证据归属哪一版
git status --porcelain | wc -l                                    # 除本审计文档外，别的改动不是我的
node --test src/api/events.test.ts src/utils/mapContract.test.ts  # 契约层：应 17/17、EXIT=0
grep -rhoE '#\[tauri::command(\(async[^)]*\)|\])' src-tauri/src | wc -l   # 207（勿用闭合括号单形）
grep -rn '#\[tauri::command' src-tauri/src | wc -l                # 209 = 207 + 2 处注释提及
grep -rhoE 'code=[A-Z0-9_]+' src-tauri/src | sed 's/code=//' | sort -u | wc -l   # 87
grep -rln readFileSync src --include='*.test.ts' | wc -l          # 69（静态锚点测试册数）
git grep -c '#\[test\]' HEAD -- 'src-tauri/src' | awk -F: '{s+=$NF} END{print s}'  # 基线 1172；HEAD 前进后只会更大
grep -c '^| F-' docs/notes/closedloop-matrix-2026-10-26.md        # 20
grep -c '^| F-.*| \*\*PASS\*\* |$' docs/notes/closedloop-matrix-2026-10-26.md     # 6
grep -c '^| F-.*| \*\*PARTIAL\*\* |$' docs/notes/closedloop-matrix-2026-10-26.md  # 14
node scripts/check-doc-citations.mjs                              # EXIT=0（但不覆盖本审计四份，见第二节①）
GOSSLAN_PROBE_PORT=5321 node scripts/check-ui-runtime.mjs --only=convbadge   # 9/9（段名必须用小写现解析值，见 B4-F4）
```

结论级验收（实施时）：B1-F3 第 1 刀必须让"改错字面量"变成**编译失败**而不是测试红；其余每条都要一次单点变异自证。

---

## 十二、取证边界

**AOCI 不可用**：其 MCP 服务在本会话未连接（`mcp_list` 关键字 `aoci` 返回 0 工具），`aoci_rules`/`aoci_overview` 不可调，只读边界也不许写 `.aoci`。全部认知来自源码直读，**没有用 Memory 冒充仓库当前认知**；无受管对象变化 ⇒ 收尾不调 `aoci_maintain`。

**没跑的层**：`npm run build`（写 `dist/`）、任何 `verify*` 层（写 `target/`，上次冷编回涨 4.7G）、多实例 E2E（要 cargo 产物、起真进程写真实数据目录、几十分钟、与同树冲突）。**CDP 探针本轮跑到了（第一次）**：在 HEAD 的隔离 worktree（`/tmp/gosslan-probe`，`node_modules` 软链，跑完删除）里执行
`GOSSLAN_PROBE_PORT=5321 node scripts/check-ui-runtime.mjs --only=convbadge` ⇒ **9/9 判据绿**，含反向对照「三态全清时名字恰好等于群名、零枚徽标」。引擎与来源都是探针自己打印的：`Chrome/153.0.8010.12`、`playwright 缓存（Chrome for Testing）`——**不是** WKWebView/WebView2（那一半仍 BLOCKED）。
两条环境实测：① 首次误用 `--only=ConvBadge` 得到「0/0 条判据绿 + 退 0」⇒ 已立案 **B4-F4**（当时 HEAD 无段名校验；该修复已随并行会话提交落地，复验：错名 `--only=convbadgeX` ⇒ **EXIT=2** 并列出 70 个合法段名）；② 端口 5299 被另一个 node 进程占着（`lsof` 读到 PID 35519），**我没动它**，换端口跑完。已知量具自己红的两段（`docs/stability-roadmap.md:512`：accent 2 格 + scroll 段间污染 5 格，整跑 1368/1375）属工具基线，不算被审功能 FAIL。

**BLOCKED**（补什么才能升级）：WKWebView / WebView2 真渲染、Windows / Android / HarmonyOS 行为、多网卡组合、真磁盘满、三实例链式。

---

## 十三、依赖与事实来源

- `CancellationToken` 属 `tokio-util` 0.7 线；其早期实现的引用环内存泄漏在 0.7.2 修复：（社区资料，2026-01）— 我未在本机核解析版本，见第六节"诚实边界"。
- tokio 主库发布节奏与 LTS 策略（每月 1–2 次 minor）：[Releases · tokio-rs/tokio](https://github.com/tokio-rs/tokio/releases)。
