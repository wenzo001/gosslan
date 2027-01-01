# 稳定版验证覆盖矩阵（AUTOMATED / SIMULATED / MANUAL-HARDWARE）

> 建立于 2026-09-25，产物归属 `CHANGELOG.md` §5/§6（M-5）。
> 存在理由只有一条：**总指令§十要求「绝不能把没有测试伪装成 PASS」**。
> `docs/acceptance/1.0-release.md` 列了 22 条 P0 但**一个状态都没有** —— 那不算清单，算愿望列表。
>
> 三档定义（不许混用）：
> - **AUTOMATED** —— CI 或本地门禁里真的跑，红了会拦。
> - **SIMULATED** —— 只在同一进程内的夹具/假对端里跑过。**它证明机制，不证明进程。**
> - **MANUAL-HARDWARE** —— 只能真机或人眼看。必须写出**可观测判据**（看哪个界面、抓哪个日志前缀、期望什么），
>   否则这一格等于没写。
>
> 证据列写的是**具体名字**（测试名 / 判据脚本 / 用例标签），不是"有测试"。
>
> ★ **但证据列里凡「N 条用例」都只是当天读数，没有任何判据管得住**（判据 C 只管 E2E 轮次的断言数）。
> 2026-09-27 逐格复算时发现两格已经变了（`mesh/`、`migration_tests.rs` ⇒ 已改成只给命令），
> 当天还对得上的那几格（`discovery.rs` / `transport.rs` / `commands/relay.rs` / `cascade_tests.rs`）**同一条规矩**：
> 下次动它们时换成命令，**不要回填一个新数**。复跑形状：`grep -rEc "#\[(tokio::)?test\]" <路径>`。
> 同一次复算还抓到一格点名的**测试标签已经不存在**（见下面第 9 行那条改口）—— 名字比数更容易死，因为数变了顶多看着不对，
> 名字死了就是一条指不到东西的证据。

## 双实例 E2E 的轮次账（断言条数**只写在这一处**）

`check-doc-numbers.mjs` 判据 C 现算每轮条数并与下面这几行对账 —— 归堆范围是 `scripts/e2e-multi-instance.mjs`（还没拆的块）
**加** `scripts/e2e/rounds/*.mjs`（已拆的族：每册一整册就是那一轮，归属读册里那行 `export const MODE = "…"`）。
2026-10-07 harness 按族拆完之后改成这两路；同一 MODE 若同时出现在驱动与某一册，判据直接红（半搬状态）。
2026-09-26 之前这些数字散在十几段叙述里，加一条判据要改 11 处 —— 那是漂移的制造机而不是防漂移，
所以按判据 C 自己的建议收成一份：**要改就只改这里，叙述性行子里不再抄数字。**

> ★ **跑这些轮次的二进制前提（2026-11-18）：带不带 `bluetooth` 特性都能跑，因为播种会把蓝牙关掉。**
> 这一条以前没有明确口径，踩过一次很难诊断的坑：`src-tauri/target/release/gosslan` 是**裸二进制**
> 而不是 `.app`，没有 `Contents/Info.plist`；而桌面端蓝牙偏好缺省是**开**
> （`db::get_bt_enabled`：有蓝牙就默认开），前端 `init()` 会在启动 2 秒后自动把它拉起来
> ⇒ 一碰 CoreBluetooth，macOS 的 TCC 发现拿不到 `NSBluetoothAlwaysUsageDescription`
> 就**直接 SIGABRT 整进程消失**（崩溃报告在 `~/Library/Logs/DiagnosticReports/gosslan-*.ips`）。
> 症状极具误导性：日志停在「蓝牙通道切换：已停止 → 开启」那一行，之后零输出、零出站请求，
> 看起来完全像「应用正常启动然后什么都不做」—— 于是所有轮次一起卡到超时。
> **现在的做法**：公共播种步（`scripts/e2e/core.mjs` 的 `seedPair`）往两台实例的 `settings` 里写
> `bt_enabled='0'`，前端 `ensureBluetoothOn` 在 `if (!ch.preferred) return;` 处就退出，蓝牙栈从不启动。
> 好处是**一条产品码都不用动**，而 #126 那条门禁（测的那份必须就是发的那份）可以继续用
> **带 `bluetooth` 特性**的二进制跑 E2E —— 不必退回默认特性。
> 复现这个坑：`E2E_BLE_ALLOW_START=1 node scripts/e2e-multi-instance.mjs --round=bot`（必红 + 落崩溃报告）。
> ⚠️ 两个边界：① 这一轮只保证**局域网 TCP**那条路不被蓝牙干扰，**BLE 传输本身从未被 E2E 覆盖**
> （它需要两台真机与系统授权，属人工 Smoke）；② 别把 `bt_enabled='0'` 当成产品行为 ——
> 它只活在 E2E 的夹具里，真实安装仍是「有蓝牙就默认开」。

> ★ **#145（2026-09-28）：每档"该红几条"不再是文字，改由机器基线记账。**
> 反证档 / 判据自查档的**退出码 + 报红条数 + 结论总数**存在 `scripts/fixtures/selfproof-baseline.json`，
> 核对：`npm run selfproof:check`（改了判据 / 夹具 / harness 之后跑；跑满全档本机实测一次 **820.2 秒**
> （2026-09-28，20 档，二进制已就位、不含编译。我原先在此处写的"约 30–45 分钟"是**没测过的估计**，
> 实测比它短一半以上 ⇒ 时长只当量级，别当基线抄），
> **档数不在这里抄** —— 那条命令第一行就打印它现数的分母；
> 单档 `node scripts/check-selfproof-baseline.mjs --only=<档名>`），重新生成：`npm run selfproof:sync`
> （**只在全档跑齐且每档符合自己口径时才写** —— 反证档跑成全绿会拒写，而不是把洞烘进基线）。
> 下面正文里那些"实测 9/36""恰好 1 条红"因此是**当时那一次观测的记录**，不是要人回填的契约：
> 数字漂了以基线为准，改的是文字而不是记忆。
> 两点边界，别读成"反证全都有锁了"：① 本工具**不进任何门禁层**（成本），所以它红的时候没人拦停，
> 是量具而不是闸门；② 它只覆盖脚本名以 `selfproof` 结尾的那些档（分母同上，由命令自己打印），
> **env 旋钮类反证不在里面**
> （如 `E2E_NO_CAPTURE=1`、`E2E_NO_ROUTED=1` —— 那些由各档自己的当场双面实测记账）。


- 默认轮 18 条断言 —— 反向：`--negative`（收件人换幽灵 id）
- 脏前缀轮 22 条断言 —— 反向：`--fault=poison-part-lie`
- 续传轮 23 条断言 —— 反向：`--fault=resume-prefix-lie`
- 杀进程轮 25 条断言 —— 反向：`--fault=kill-mid-lie`
- 冻结轮 24 条断言 —— 反向：`--fault=peer-freeze-lie`
- 磁盘轮 24 条断言 —— 反向：`--fault=recv-readonly-lie`
- 改小轮 26 条断言 —— 反向：`--fault=src-shrunk-lie`
- 多文件轮 29 条断言 —— 反向：`--fault=multi-file-lie`
- 改口轮 24 条断言 —— 反向：`--fault=recv-dir-rotted-lie`
- 停滞轮 25 条断言 —— 反向：`--fault=stall-mid-lie`
- 发送端被杀轮 26 条断言 —— 反向：`--fault=sender-kill-mid-lie`
- 群聊轮 37 条断言（现算口径，复跑 `--round=group`）—— 反向：`--round=group-lie`（其中一条是 2026-10-13 真机第 7 条的**群聊那一半**：
  `A 侧这几条群消息的终态必须由对端 GroupAck 点亮进真库`。为什么这一条值一轮判据 —— 现场是用户那份库（只读现算，未写一字节）：
  `group_outbox` **0 行**，而 **16 条群消息**（9 text + 5 todo_update + 1 todo + 1 reaction）永远停在 `status='sent'`，
  对端自己的已读标记 `group_reads.last_read_ts` 却已经落在这批消息**之后** ⇒ 队列行是被 **GroupAck** 删的
  （清扫器判失败会同时把 status 写成 `failed`，见 `finalize_expired_message`），也就是**对面真收到了**，缺的只是本机这一次落库。
  旧形状里 `handle_group.rs` 的 GroupAck 臂只「删队列 + emit 前端事件」，前端 `onMessageAcked` 在内存里 advance 一次
  ⇒ **一重启就退回单勾**，用户读成「手机端收不到」；而本仓的不变量是「消息状态的唯一真相源是 `messages.status`」（INV-006/P15）。
  ★ 这一条同时暴露既有那条「不许被判成 failed」的半个守卫性质：它禁的是 `failed`，对「停在 `sent` 不动」完全无感
  ⇒ 补的是同一条队列的**另一半**读数，不是把同类检查再做一遍。
  修法口径逐字照抄 1:1 那一臂的 `db::set_message_status(&dbc, &msg_id, "delivered")`（它的 WHERE 自带「只前进不回退」，
  所以第二个成员的 Ack 不会把已 `read` 的行退回 `delivered`），配一条形状判据
  `group_ack_advances_sender_message_status_like_dm_ack_does` —— 带**阳性对照**：先断言 1:1 那一臂这次写入还在，
  否则在「两边都没有」的世界里判据会假绿。
  ★ 三面实测（同一份判据）：旧二进制 ⇒ **恰好 1/37 红**，实际值就是用户库里那个形状 `预期 6 行全部前进过 sent / 实际 ["sent","sent","sent","sent","sent","sent"]`（`/private/tmp` 那份跑完后已搬进 `test-results/run-2026-10-13T11-00-05-132Z`，其余 36 条照绿 ⇒ 红只来自这一次缺的写入）；新二进制 ⇒ **37 条全绿**（`run-2026-10-13T11-01-19-596Z`）；反向 `--round=group-lie` ⇒ `9/37`（见下）。
  +2 是 #103 的线级那一半：同一条管道上排两封，一封明文带 `mentions:[B]`、一封**没带这个键**，读的是 **B 自己日志**里那两行 `mentions=1 / mentions=none` ⇒ 判的是"名单穿过 seal→网络→解密→解析 到达了对端进程"。
  ⚠️ 2026-11-18 修掉一处**判据漂移**：这几条过去把 `msg=<id> mentions=1` 当**相邻子串**去数，而产品 11-09 在两者之间插了 `kind=text`（`b6e01c04`）⇒ 产品一字没错、日志里三态全对，判据却恒红 4 条（`npm test` 和单测都看不见，只有 `verify:e2e` 抓得到）。现在走 `scripts/e2e-logtail.mjs` 的 `countLogFields`：按 token 取值、不管中间字段顺序，产品再加字段也不会误伤。反向口径不变：`group-lie` 仍 9 红、`group-targets-lie` 仍 1 红（实测复跑）。+3 是 #122 的落点那一半：夹具自查 1 条（红要能归因：镜像函数数成 0 条时，下一条的红得算在夹具头上）+ 正向 1 条（B 日志 `mentions=1 targets=1`）+ 只带名单的对照 1 条（`mentions=1 targets=none` ⇒ 今天线上 4.30.x 对端的原样形状，落点必须是「不知道」而不是「空落点」）。⚠️ 反向那一趟的红数**仍是 9**（2026-10-13 复跑实测 `9/37`，`test-results/run-2026-10-13T11-01-33-639Z`）：这几条读的是真 id、不走 `want()`，翻 id 翻不到它们 —— 别把它们算进反向红数，也别改成走 `want()`；新加那条同理（它读 `aSeededIds` 那份真 id ⇒ 反证档里照绿）。★ 那三条落点判据有**自己专用的反证** `--round=group-targets-lie`：
它只把线上明文里的 `mention_targets` 键摘掉（拓扑/时序/名单/正文全都与正向档一字不差），期望**恰好 1 条红**
（正向那条），夹具自查与"只带名单"对照照旧绿 —— 需要它正是因为 `group-lie` 翻 id 对这三条永远够不到。
同所有 `-lie` 档：**不进任何门禁层**。
- 丢首 Ack 轮 39 条断言（`--round=group-ackdrop`）：复用群聊拓扑，只在接收端丢弃首条 GroupAck；同一 `msg_id` 的重复副本必须从持久化快路径补 Ack，发送队列清空，且数据库仍恰好一行。反向证明见 `GOSSIP_ACK_FAULT_DROPPED` 与 `GOSSIP_DUPLICATE_ACK` 两条具名读数。
- 链式轮 25 条断言 —— 反向：`--round=gossip3-lie`（三实例，跑在**发版前**那一层 `npm run verify:release`，日常本地层不收）
- 补递轮 23 条断言 —— 反向：`--round=gossip-late-lie`（#77 晚到成员补递；同一族三实例拓扑、启动时序相反，也只挂在**发版前**那一层。⚠️ 原本 24 条、撤掉一条：那条「C 侧从来没有与 A 的建链行」把**某一瞬间的读数**当判据，而同机局域网迟早互达 ⇒ 换个时刻跑就从 0 变 1；详见 roadmap §12.7）
- 关发现轮 26 条断言 —— 反向：`--round=lanoff-lie`（#95 之后这一轮把「关了就真的不监听」也钉住了：`tcpOpen` 三条读数=开时连得上 / 闲口连不上 / 关时连不上，第三条缺前两条就是半个守卫）（#89：判"把局域网发现关掉之后，对端再也学不到我"。
- 任务轮 49 条断言 —— 反向：`--round=task-lie`（第二阶段 §22：一条任务「A 创建 → 被指派的 B 收到 → 改成完成 → 归档 → 重开」跨两个真实进程，载荷字段对齐 `TodoPayload`、按 seq 定序；**发起方已换成两侧**（B 自己建 `todo-e2e-2` 再自己改成 done ⇒ A 这一侧的落库行只可能来自 B 真投递，`creator` 这条授权输入也被读到了），另有一步专判「重启之后这六条状态行不退、已 Ack 的队列不被点亮成二次投递」，还有一步是 §28「正在任务同步时退出」那一格（对端整个缺席时把两条任务入队 → **发送端被 SIGKILL** → 再起两端：缺席期与崩溃后队列行都必须是 2 行、崩溃不许把「已入队」抹掉，重启后必须自己送到对端并被 GroupAck 清干净 —— 文件族⑩ 已证的同一件事，群任务这一族以前没有判据）。⚠️ 两格刻意**不**在本轮判，别读成已覆盖：徽标那个数字是前端 store 算的（库里没有这一格，本轮判的是它的输入），而"发起方自己发完立刻看到"在 harness 里是循环论证（应用没有"自己执行一次动作"的入口，两侧那一行都是预置写的）—— 后者要靠内核自 emit 留的那行痕迹补。
  这一轮**故意带着 `GOSSLAN_AUTOSTART=1` 跑** —— 要证的正是那个强制联网的环境变量不许越过用户显式写的"关"；
  三条腿：开着先学到 → 关掉后 announce 计数一字不涨（且它自己日志里 `discovery_started` 为 0）→ 翻回开又涨回来。
  ⚠️ 边界：这一轮**只判"不再广播"**。"关掉之后还不该接受拨入"那半句没有被证明 —— 第一次跑时
  `tcpOpen(端口)` 在关着的实例上回了 true，而两种解释（产品的 TCP 监听不受这个键管 / 上一轮报错留下的旧进程占着口）
  当场分不开 ⇒ 归因不清的读数不当判据，另立 #95 用一次干净复跑定死）
  - **★ #95 已落地，别当它还开着**：干净复跑之后是**三条读数各设断言** —— 键为「关」时监听口连不上（这才是要的答案）、
    翻回「开」时同一口连得上（正向对照）、本轮谁也没占的那个闲口连不上（**探针自己的负对照**，
    缺它则前两条都可能是半个守卫：一个永远回 true 的探针能让"开=连得上"假绿、让"关=连不上"看着像环境问题）。
    落点：`scripts/e2e/rounds/lanoff.mjs` 里 `openWhileOff` / `openWhenOn` / `probeControl` 三条 `check`（2026-10-07 起关发现轮自成册）。
    ⚠️ 它先被判错过一次，原因是**探针放错了窗口**（量在"翻回开、重起 B"之后 ⇒ 出现三个读数互不相容的假矛盾）；
    「归因不清」与「探针读错了对象」在报告里长得一模一样，区别只有读数钉没钉在事件窗口上。

- 建群崩溃轮 26 条断言 —— 反向：`--round=groupcrash-lie`（#121：§28「链路失效」那一族里今天做得成的那一格。⚠️ 它**刻意不是**「重启后不许留下半个群」那种形状 —— 真实建群路径四张写在同一个事务里，那句永远绿（半个守卫）。钉的是投递那一半：群只长在 A 的盘上 → 只起 A、对端缺席 15s → 真 SIGKILL → 死透后再等 10s → 再起两端 ⇒ B 必须**自己**学到这个群，而那份「没送到」的重试登记是**进程内**的表、已被这次崩溃抹掉 ⇒ 证明的是「群名册才是事实源、链路活着就重递」，不是「内存缓存活下来了」。反向照 group-lie 的先例：**等待用真 id、判据读翻过的 id**）

- 续发轮 39 条断言（这格不归判据 B 管：判据 C 明写"删掉标签等于绕过"⇒ 文档必须带这个现算数，加/删断言要同一次改这里；现算口径 `node scripts/check-doc-numbers.mjs` 自己打印每一轮当前条数）—— 反向：`--round=posttext-lie`（§三 点名的「大文件之后继续发送普通消息」与 §五 那张"文件层不许拖垮消息层"。默认轮的顺序是**先文本再文件**，所以"一份文件走完之后再投一条"这句话今天才有判据：同两个实例、同一条已建立的链路，在 J2 收尾之后往 A 的 outbox 塞一条普通文本，判到 B 侧恰好落一条（既不卡死也不重复）、明文解得回来、A 侧 outbox 由**对端 Ack** 删除、状态前进过 sending，再加一条 P7 形状 —— 续发这条不许把刚完成那份的终态从 `done` 改回去。**同一轮还排上了那条群消息**（§三 那句「群同步是否仍然正常」以前和这句话是两件事：群相关的轮次跑自己的档位，从不与这条旅程合流）：J2、J3 都收尾之后才往 A 的 `group_outbox` 塞一条群消息 ⇒ 判到 B 侧那个群会话恰好落一条（既不卡死也不重复投）、明文解得回来、那一行的 `conv_id` 就是群会话（同一行不可能既属群又属 1:1 ⇒ 这条同时排除了串会话）、A 侧队列行被送达回收。群走的是 `flush_group_outbox` 那条**独立队列**（靠心跳冲，不靠下一次建链）⇒「文件层没拖垮 1:1」推不出「也没拖垮群同步」，这一格必须自己有判据。反向只翻判据读的三份值（1:1 的期望明文 + 读台账用的 transfer_id + 群那条读的会话 id），预置与时序一字不动 ⇒ 恰好 6 条红；而「群队列被回收」那条读的是**真 msg_id** ⇒ 反证档里它照绿，这就是「红来自断言本身、不是链路没跑」的对照。**J5 再把 §三 点名的「快速连续发送」补上**：五条**一次性**写进 A 的 `messages` + `outbox`（逐条写会变成五次串行往返，测不到同一批内部的相互影响），判六条 —— 各恰好落一行（不丢、不重复投）／**明文逐条对上**（同批连发最贵的破坏是串味）／五条同属一条 1:1 会话／outbox 全被对端 Ack 回收／五条状态都前进过 sending／这几条不许把前面那份文件的 `done` 带回去。⚠️ 刻意**不判到达顺序**：产品口径是「Ack 可以乱序」（`src/utils/messages.test.ts:558` 那条 L2 用例写的就是这件事），把 FIFO 写成判据会把一条允许的行为判成缺陷。这一格以前的全部证据只有那条 L2 用例，它判的是乐观态与 Ack 回收 —— 「N 条真过线」从没被一次跨进程跑证过。反向再多翻一处（连发第 3 条那格的期望明文）⇒ 恰好 6 条红。复跑 `npm run test:e2e:posttext` / `npm run test:e2e:posttext-selfproof`）
- 群文件轮 28 条断言 —— 反向：`--round=gfile-lie`（§七-4「文件 + 群聊」的跨实例那一半。此前这里只有 Rust 单元用例，而单元用例判的是纯函数 ——「密封文件密钥」「解封」「落盘」各自正常，从没证明过**一次真的跨设备投递能落到对端磁盘上**。形状：A 只把货备在自己盘上（群文件行 + 该成员 pending + 源文件 + 群密钥封装过的文件密钥），B 完全不知情地上线 ⇒ 生产 `flush_pending_group_files` 走 Offer→Chunk→Done 把整条流投完，判到 **B 落盘那份文件的 sha256 逐字节等于源** + 对端自己那条 `completed` 回执 + 气泡只出现在群会话里（不串到 1:1）+ 没有残留 `.part`。★ 密封那一步**必须走生产 crypto**：入口是 `cargo run --example e2e_peer -- --gfk <群密钥 b64>`，它用 `crypto::seal_symmetric` 现封一个随机 file_key 并自检解封；JS 侧**不复刻线格式**（复刻了就只能证明"两份实现自洽"，证明不了和真实现一致）。反向只翻判据读的那份摘要（不改任何生产写盘），所以红恰好落在"读到的是不是真落盘那份"两条上，其余 26 条照绿 —— 这既是反证也是"这轮不是靠基础设施噪声变红"的对照。复跑：`npm run test:e2e:gfile` / `npm run test:e2e:gfile-selfproof`）
- 单聊表情轮 24 条断言 —— 反向：`--round=dmreaction-lie`（需求汇总三点名「群聊 + 1:1 都要」表情回应，而 1:1 这一半此前只有单元级判据：位图门控、载荷校验、前端接线各自绿，**两个真实进程之间送一条静默事件**从没被判过。形状：先把 B 侧那条会话摆成静止态（摘要一句哨兵 + 时间戳一个定值），再往 A 的 outbox 塞一条 kind=reaction，判六条 —— B 侧恰好落一条／那一行的 kind 仍是 reaction（新枚举个变体真的被对端解析并落库）／静止态确实成立（不成立则下面两条是在判一个不存在的行）／时间戳没被顶上去／摘要仍是那句哨兵（没被载荷那段 JSON 覆写）／A 侧队列行被对端 Ack 回收。★ 为什么钉 last_msg + last_ts 而**不是** unread：这两列只有 `touch_conversation` 会写，而同一句写顺带把 unread+1，静默分支走的是 `ensure_conversation`（INSERT OR IGNORE，一个字节都不碰）⇒ 钉住这两列就等于钉住「没走那条会顶会话的路」；unread 判不得 —— B 是带界面的活进程，界面对打开着的会话本来就会清未读（本轮第一次跑就是被这一点判红的：实测 unread=0、同一句 UPDATE 写的摘要哨兵却保住了）。⚠️ 判不到的两半按 §十五 记未验证、不写 PASS：发送侧门控（`dm_allowed_by_features` 在 send_message 里面，harness 没有「让应用执行一条命令」的入口）与「折叠成一枚胶囊」（前端折叠，DB 里没有那一格）。反向只翻判据读的那两份期望值（时间戳 + 摘要），预置与时序一字不动 ⇒ 恰好 2 条红，而读真 msg_id 的那三条照绿。复跑 `npm run test:e2e:dmreaction` / `npm run test:e2e:dmreaction-selfproof`）
- 自定义表情轮 24 条断言 —— 反向：`--round=sticker-lie`（真实双进程验证 `file_outbox.sticker` → `FileOffer.sticker` → 接收台账 → `FileDone` 全文链路：B 恰好落一条 image/subtype=image/sticker=true 消息、源摘要一致、接收台账 done 且 sticker=1、A 侧 done 且 outbox 清零、最终路径不是 `.part`。反向只翻期望摘要，预置与时序不变 ⇒ 恰好 2 条红。复跑 `npm run test:e2e:sticker` / `npm run test:e2e:sticker-selfproof`）
- 自定义表情 DOM 探针（`node scripts/check-ui-runtime.mjs --only=stickers`）—— 12 条断言：首次 open=true 挂载即加载、最新加入排序、点击直发、页签方向键、右键菜单、移到最前、删除、reaction 模式隔离、透明表情气泡比例，以及 2026-12-01 新增的**hover 预览会补读原图**（`thumb=false` + 原 mime 建 blob ⇒ GIF 动；只读首帧缩略图时判据为红）与 blob src 断言；与既有 `emoji` / `emojiscroll` 段同场复跑。⚠️ 该层是 Chromium dev probe，不替代 WKWebView/WebView2/Android 真机验收。
- 内容拉取轮 40 条断言 —— 反向：`--round=contentpull-lie`（真机第 7 条那条**入站自死锁**：B 缺的 N 份内容按 cid 向 A 拉，而服务侧曾在**自己的入站循环里** await 整条握手 —— 对端的 FileAccept 又只能由这条被堵住的循环读回来 ⇒ 每次必走满 15 秒、这一单永远取不回来，期间同链路的群聊/单聊/心跳全部进不来。这条管道以前在跨实例层面是**零判据**：既有各轮的「文件」全走发送侧主动 offer（`file_outbox` → flush），与「请求侧按 cid 拉、服务侧回发」只有收尾代码相同、入口完全不同。形状：A 的盘上有 N 份完整字节（`content_transfers` 那行有 `path` = 「拥有即授权」的原料），B 逐份留一行 `receive / incomplete / path NULL / 退避已到点`（**复刻真机卡住那 14 行的形状**）⇒ 上线后由生产侧的 Hello 臂与心跳臂自己发出真帧，harness 不伪造任何一帧。判的是：每份落盘文件的 sha256 等于它自己的 cid（串味与半份都跑不掉）／两张台账**同时**收口（B1：`content_transfers` 到 complete 且写入 path，不许一边 `done` 一边 `incomplete`）／不留 `.part` 且这一族不再有可恢复行（否则下次建链还重取一遍）／A 侧针对这批 transfer 的 offer 满额超时 0 行而每一单都有一条 `accept RECEIVED`／**「对端确实答了、而服务方一条都没读到」这一对确定性读数**（B 侧每一单在接收目录里都留了脚印 ⇒ 它在建起接收器的那一刻就发过 FileAccept；A 侧读到 accept 的行数才是「入站有没有被自己的握手占住」的真读数 —— 旧行为里这一对必然是「12 对 0」）／那条 B→A 文本的内容与方向对（服务期间聊天这条管道整条走得通；它的落库耗时**只如实打印、不设判据**，原因见下面那条被实测推翻的形状）／到位之后再等两个心跳周期不许有重复请求（钉的就是本轮新加的那个心跳臂 —— 已完成的行若还被 `list_resumable_for_peer` 捞回去，表现从「永远转圈」变成「每 5 秒再转一次」）／队列有界的溢出留痕／**「本机没有那一单」那一支**（第 N+1 个 cid 是现造的随机 32 字节、盘上根本不存在，A 侧也故意不写那一行 ⇒ `find_source` 必然取不到）：服务方必须明着说一句「本机没有该内容」，B 侧那一行**不许**被写成 complete 且盘上不许出现假文件，而且这个永远取不到的 cid **只该消耗自己的 attempts 退避** —— 不许把同对端其余各单卡住。★ 这一支是同一个洞的**另一头**（他日志里那句 `ContentRequest：本机没有该内容 cid=b9e8df92…` 走的就是它），此前跨实例零判据；只判「有没有留痕」会漏掉最贵的那种死法：静默不回 = 对端永远等 = 界面永远转圈，而日志上干干净净。反向档里这两条读的都是真 id ⇒ 照绿（红数仍恰好 2）。★ 第二轮（断线那一格）刻意一次灌 **4 份 40 MB**：要杀在"第一份在飞、队列里还排着没开工的"那一刻，单发 2 MB 十几毫秒就传完了抓不住窗口（回环实测一份 40 MB ~0.3s）。⚠️ 那一格的第一条判据是**前置**性质的："服务方必须腾出手开始服务第二批"——旧二进制就是红在这里，且红了就当场收住不再往下杀（所以旧的那一趟只执行到 30 条，别把 30 读成"少了一条断言"）；这条判据刻意**不**写成 `waitFor`：那会以「超时（180000ms）等 …」抛出去，报得像基础设施坏了。★ 第一份刻意给到 40 MB：溢出是「提交比服务快」的结果，窗口必须由**实测的服务耗时**撑开（回环 100 MB 实测 ~0.78s ⇒ 40 MB ~0.3s，而那 N-1 次提交只是两次查库 + 一次 try_send），不是碰运气。旋钮 `E2E_PULL_N` / `E2E_PULL_BIG_MB` / `E2E_PULL_MB`，⚠️ **份数必须 > 每对端队列上限 8** 才量得到溢出那格（调低于上限时判据自己会红，红的是档位不是产品）。★ 三面实测（同一份判据）：旧行为 = 从 abb99f8 现编的那份二进制（`GOSSLAN_E2E_BIN=/tmp/old-target/release/gosslan`；那棵树的产品码逐字节等于 HEAD，只有 harness 换成新册）⇒ **9/30 报红**（`test-results/run-2026-10-13T13-06-15-658Z`：12 份一份都没取回 · B 侧 12/12 已应答而 A 侧读到 accept **0 行** · 23 行满额超时 · `.part` 12 个 · 可恢复 12 行 · 那条「永远取不到的 cid 不许卡住其余各单」也红）；新行为 ⇒ **32 条全绿**（`run-2026-10-13T13-05-25-808Z`：从建链到 12 份全部到位 **4807 ms**、溢出留痕 1 行、重投行 16→16 之后再不增长、**服务方半路被杀之后第二批 4 份 40 MB 由新连接 15.4s 取完**）；反向 `--round=contentpull-lie` ⇒ **恰好 2/32 红**（`run-2026-10-13T13-13-57-617Z`：红的正是被翻掉那两份输入所读的两格，其余 12 条照绿，而它的「实际」列里印着真相 `读数 ["complete"]` ⇒ 红来自断言本身，不是链路没跑）。更早那三趟（判据还是 27 条时）的记录仍在 `run-2026-10-13T10-17-34-075Z` / `…10-22-10-331Z` / `…10-22-46-198Z`。★ **2026-11-02 深夜补进去的四格（36 → 40）判的是「补拉的回程不许在私聊里多一张卡」那一族**（用户报「群任务的图片从别人的私聊再发我一份」）：① B 侧 `messages` 里不许有 `file-<tid>` 且 `conversations.last_msg` 不许被这 N 单改写；② 留痕 `code=CONTENT_PULL_REFOLDED` ≥ 1 行（**不判 ≥N**：那行有 60s 节流，要 N 行就是把量具的节流当产品要求）；③ **反照常落卡**——现入队一单本机从没请求过的普通 1:1 文件（A 的 `file_outbox` → 心跳 flush），B 侧必须照常落卡与预览；④ A-16 那一单带 `group_id`，拉回后同样不许有私聊卡（服务侧只认 cid、不看 group_id ⇒ 群任务图片走的就是这条 1:1 通道）。这四格第一次跑就抓出一个真缺陷：5.16.28 只在两个界面命令里登记 cid，**漏了 `retry_incomplete_content` 这条心跳自动重投**（`Message::ContentRequest` 构造点有三处），而用户报的那一格走的正是自动那条 ⇒ 补上第三处登记（5.16.34）。两面变异各红 3/40 与 1/40、绿轮 40/40，逐格读数与 `run-*` id 在 `AOCI 认知层` §4.0bs。
⚠️ **一条被实测推翻的判据形状**（记下来防再犯）：这一轮第一版把「入站被占死多久」写成"A 进入第一次服务后 30 秒内那条文本要落进 A 的库"，在旧二进制上量到 **5300 ms ⇒ 假绿**；更早一版把它放在停机预置里，量到 **1 ms ⇒ 也是假绿**。两个成因都是真的：① B 的 Hello 臂里 `flush_outbox` 排在 `retry_incomplete_content` **之前** ⇒ 停机写好的那条文本天生排在所有请求前面，量到的是"帧到达的先后"；② 本机同时有 LAN 与 Routed **两条**链路，两条 reader 循环各堵各的 15 秒，链路一抖就双双走进「同一个 transfer_id 被两次注册、后一次把前一次的等待者踩掉」那条死法 ⇒ 15 秒的等待塌成一串**瞬时**失败（实测同一秒内 `offer SENT` 与 `offer TIMEOUT/REJECTED` 成对刷屏）。⇒ 这条路径上墙上时间不是可靠判据。
⚠️ 这一格覆盖的是 `ContentRequest` 的**服务侧与入站并发**那一条管道；「本机没有该内容」那一支（请求打到了一个并不持有字节的对端）由 Rust 侧用例判，跨实例这一轮不判。复跑 `npm run test:e2e:contentpull` / `npm run test:e2e:contentpull-selfproof`）

- 群历史手动补齐入口（同日追加：老成员自己点一下）—— 判据是**四格裁决 + 一条接线链**：
  `decide_manual_sync` 的 (有无群 / 在飞 / 候选数) 三种读数必须落到 `started`／`already_running`／
  `no_source`／`no_group` 四个互斥结局之一，且 `no_group` 压过"在飞"；接线链由 `storeContract.test.ts`
  里那条"emit 必须有调用方接住，一路到命令名"判（自带"摘掉调用方那一行"的非空转对照），
  重放行为由 `group_history_db_tests` 里 `applying_the_same_page_twice_inserts_once` 与
  `a_second_full_pass_fills_the_hole_and_touches_nothing_already_there` 判（自己最全 ⇒ 补 0 条不动一行；
  中间缺一条 ⇒ 补上且已有那条逐字不动）。
  ⚠️ **跨进程这一格没有判据**（如实登记，别读成"手动同步已端到端验证过"）：harness 造不出
  "应用自己执行一次 IPC 命令"那一跳，与 §六 那条横幅、以及本文件前面"跨实例建群那一半仍缺"是同一条边界。
  真机可观测判据：点群聊头部最后一枚低调图标 ⇒ ① 图标变转圈、`aria-label` 那句"从群里补齐历史消息"读得到；
  ② 顶部出现"正在同步群消息，已收到 N / M 条"那条横幅并随页数前进；③ 跑完后本机缺的那几条出现在时间线里、
  显示时间仍是**当初发送的时刻**（不是"刚刚"）；④ 自己已经最全时再点一次 ⇒ 条数不变、不出现第二条重复消息；
  ⑤ 群里没人在线时点 ⇒ 有一句"等有人在线时会自动补上"，且有人上线后 60 秒内自动开始搬、不需要再点。
  复跑 `node scripts/check-test-manifest.mjs --only rust` 数这一族的用例名（本轮新增三条，见
  `AOCI 认知层` §六·补）

- 公网中转轮 41 条断言 —— `--round=relay`（含同地址更换口令、中继权限关闭与恢复后的补发，实跑以断言账本为准）。
  拓扑：A（LAN 显式关闭、仅配中转）→ 模拟 GSRL1 盲中继 → B（LAN + 中转）→ LAN → C（LAN、未配中转）。
  三段真实进程：A/B 两端都主动连服务器，按已验证 device_id 字典序分出互补 V2 角色；B 通过显式回环端点拨 C，禁用 UDP 发现；
  A/C 无直连。判据钉：A/B 双方日志出现 `path=relay` 建链、B 出站为 `path=routed`、C 入站为 `path=lan`，两端均为回环地址、A/C 无任何建链记录、
  模拟服务器记录到同通道配对、A↔B 双向文本 + Ack、A→B→C / C→B→A 跨跳文本 + ChatAck 清队列、
  A→B 文件 SHA-256 与终态；反例覆盖关闭中转后 A/B 不通、重新开启自动恢复、B 退出后 A/C 不通、
  B 先连 A 后连 C 时原消息补发一次并收到回执、中转服务器重启后重新配对并继续双向收发。发送侧一部分素材为停机 SQLite 预置
  （跨跳信封由 Node 按协议线格式签名/加密），入队补发/配对/V2 握手/转发/落库/回执由生产进程完成；
  群业务、30 好友压力与正式发布包不在本轮内。
- 好友申请轮 28 条断言 —— 反向：`--round=friendreq-lie`（第三轮审计 A4 里**能被磁盘上的事实表达**的那一半，
  2026-10-31 新增）。形状：停机往 B 的 `settings` 写一行 `friend_req:<本轮铸的一个陌生 id>` = 那条申请的 JSON
  （`note` 与 `put_friend_request` 写的同一份形状），**只起 B 一台**，跑两次真实启动
  （`launch → 读 → stopOne → 再 launch → 再读`）。判三件事：那一行跨两次启动**逐字不变**（恢复不删、不改写、
  不覆盖，也不复制成第二行）；恢复臂每次都真跑（磁盘日志里「重启恢复 1 条待处理好友申请」在本轮两个启动窗口里
  **各 1 次** —— 计数按窗口判而不按累计判，因为 `launch()` 前那趟 `stashLogs` 会把旧档整份移走）；
  而它**不走**通知那一路（「收到好友申请 peer=」/「收到跨跳好友申请」0 次 —— 这就是用户那句
  「重启恢复时不重复弹出好友申请通知或弹窗」的机器形状，机制是"填回内存 ⇒ 下一份补发的 first_sighting 为假"）。
  ⚠️ **这一轮不判真实好友申请链路，两件事必须分两句说**：发送侧那本「待发申请」`pending_out_requests`
  是**进程内 HashMap、不落库** ⇒ 停机写库造不出一份真申请，而进程外拼帧属于本次明令禁止的「新增自动化注入机制」；
  「A 点添加 → B 收到 → B 点同意 → A 收到回执并建会话」那一半落在**真机双实例验收**里（要看的三件事写在
  `AOCI 认知层` §4.0bk 末段：① 申请人重启后那条申请还在且不重复弹通知；
  ② 同意后**两侧**都出现空会话、来回各发一条后摘要正确；③ 拒绝/同意后库里 `friend_req:` 行确实消失。
  立案在 audit 册 §13 第 7 项，本文件没有 A10 那一行，别照着找），
  谁都不许把它读成「好友申请全证过了」。预置那个陌生 id 不是偷懒而是必须：`is_actionable_request`
  只有一句 `!friend_ids.contains(req.from)`，而公共播种步让两台实例互为好友 ⇒ 拿真对手 id 预置会被首屏那次
  `get_pending_requests` 当陈旧行**连库里的行一起删** ⇒ 下面每一格都红在过滤器上而不是红在恢复上。
  反向只把判据去库里读的那个 id 换成不存在的值（预置、时序一字不动）⇒ 读 B 库那两条必须报红，
  夹具自查与两条日志计数照常绿。
- 机器人轮 33 条断言（`check-doc-numbers` 的**静态口径**：公共步骤 18 + 本册 15；实跑一轮记
  **34** 条 —— 差的那一条是端口自检，它的断言名是模板串，静态口径按 `check("` 数调用点、数不到它。
  这个差与其它各轮同源，不是本册漏登记）—— 反向：`--round=bot-lie`（2026-11-18 测试体系审查补的那一格，
  **v7 产品核心那条链第一次有跨进程判据**）。为什么必须补：`grep -c bot scripts/e2e-multi-instance.mjs`
  在此之前是 **0**，而 7.0→7.1.10 的全部提交都在机器人上；`bots.rs` 那 13 条只覆盖纯函数
  （服务地址规范化）与 DB 往返（收件箱幂等、投递成功后才 ack），而「后台 worker 真的随应用起来了」
  「落 messages 与落 bot_inbox 在同一事务里都成立」「ack 之后服务端队列真的清空」这三件事
  **单测一条都看不见**。形状：停机往 A 的 `settings` 写一行 `bot:<本轮铸的 id>`（与 `bot_create`
  落库逐字段同形：`serverUrl` 指向本地通知服务、`target.kind=inbox`、`status=active`），
  起 v7 通知服务（**兄弟仓的 `notify.mjs` 真实现**，本册只套一层最小 http 宿主），
  再 `publish` 一条 Markdown 正文，等客户端自己的后台轮询把它取走。判据的骨架是服务端那一个
  计数器 `queued 0 → 1 → 0`（publish 前 0 / publish 后恰好 1 / ack 后回 0 —— 少任何一环它都变不了），
  外加落库五条（`botmsg-md-<event_id>` 前缀 = Markdown 渲染契约 / `conv_id` 与 `sender_id` 都是
  `bot:<id>` / 正文逐字不截断 / **不在** `outbox`（机器人消息不上可靠发送队列）/ `bot_inbox` 里有这条 event）、
  会话列表那条（`last_msg` 是刚收到的正文）、`ack` 之后再拉 0 条，以及 A 侧日志里那行
  「收到机器人通知」带这个 bot id。反向档只翻 msg_id 前缀这一条期望 ⇒ 恰好 1 条红、其余照绿。
  ⚠️ 边界两句：① 这一轮**依赖兄弟仓**在默认相对路径（`../gosslan-relay-server`，可
  `GOSSLAN_RELAY_SERVER_DIR` 覆盖），找不到就红、不静默跳过；② 它判的是**本机取件与落库**，
  群机器人「代发进群」那一半不在这里（那要两个真实进程 + 群密钥，属群文件/群聊那一族）。
- E2EE v2 多节点轮 264 条断言（`check-doc-numbers` 静态口径 = 公共 18 + 本册 246；本册自带起机/预置、
  不走双实例公共步骤，实跑一轮是 246 条：01–08 核心 75 条 + 11 转让提示唯一性哨兵 1 条 + 12 换钥重封 6 条 +
  13 两轮轮换/乱序/重复 14 条 + 23 重复状态/事件 9 条 + 22 长离线旧状态 9 条 + 20 失钥 6 条 +
  14 群文件轮换续传 10 条 + 15 群文件移除取消 9 条 + 16 状态写库后 ACK 丢失 10 条 + 27 群状态 ACK/持久 pending/稳定链路丢首帧心跳复送 4 条 + 17 入队提交后发送者崩溃 7 条 +
  18 接收事务提交前/后崩溃 11 条 + 19 单条 outbox/gfk 损坏隔离 9 条 + 21 本地设备身份真实更换 12 条 +
  25 旧库升级/全员 v2/重启/旧版兼容读 6 条 + 24 30 成员规模/心跳/队列/带宽 4 条 +
  26 旧群主陈旧名册/主动退群回落与合法重邀 18 条（含审计 finding #3 的前成员历史保留与当前成员换身份缺口：
  D 发两条 K2 历史后被移除/轮换 K3、离线 C 经真实群历史同步取回各恰一次且 sync=done；B 的当前身份锚点
  改成另一把钥后其历史行仍被硬闸拒绝、m30 不落库且盘上 gap 非 done/pending、D 的旧历史不被连带丢掉）。
  28 签名退群证明（2026-12-25 发布阻塞项）8 条：管理员/普通成员的无证明转告、伪造证明、目标本人无证明
  直连全部被拒且零成员变更；合法 D 证明被 A 按当前成员自证公钥/邀请批次/状态版本/幂等 event 验签接受
   → 移除 D、轮换 K281→K282、发布 v2；同 event_id 重放幂等不重复轮换；在线 B/C 收敛、D 不复活；
  转让 A→B 后新群主 B 仍按当前状态/邀请批次验证并处理 C 的合法退群证明（移除 C/K282→K283/v+1、AB）。
  29 同一签名状态重送恢复群钥（2026-12-25 duplicate-state key recovery）10 条：A 群主离线、B 持有
  v8/K8；C 也有 v8 但 `gk:` 缺失（②）或被换成错误 32 字节钥且 epoch 写错（③），且只连 B。B 的 Hello
  转发同一 v8 时，C 必须先验签并从本机 key_wrap 解封/安装规范 K8（`GROUP_STATE_V2_KEY_RECOVERED`
  先于 `GROUP_STATE_ACK_SENT`、等待中任何 ACK 出现时 gk 已为 K8 ⇒ 无假 ACK），不能像旧实现那样同状态
  先 `Ok(false)` 再 ACK；恢复不改 v8 字节/state_version/名册/群名/管理员/提示，错误钥退役、epoch 校正。
  恢复后 C 用 K8 收/发文本与群文件（sha256 匹配、无 `.part`）；错误钥期间排队的 B→C 消息/群文件与
  C→B 待发消息走既有投递路径补齐（证明错误 `gk:` 不会把 K8 封好的队列误判损坏）；最后 C 再重启，
  持久 K8 仍有效、不再触发恢复（KEY_RECOVERED=0）、新消息仍可读。
  其中 20 保留
  1 条**严格断言**（gsv2 在而当前 `gk:` 缺失时 `group_v2_active` 不得为 true ⇒ 保护级别只能是 `unknown`，
  绝不假报 `v2`；同时管理权威仍在签名状态，见下），治理权威/保护能力拆分后该断言通过。
  21 的 12 条是**身份感知 fail-closed 严格断言**（2026-12-22 修复后全绿）：A 身份已换不得假报 v2 / 不得静默保留
  群主权威 / 显式换钥后新身份消息（含重连群历史补拉）仍被拒 / 新身份群主 legacy GroupKeyGrant 被拒（群钥、epoch、
  已接受 state 均不变）。
  **25（6 条，全绿）**旧库边界：旧二进制不可得，故用 pre-v2 最后一版（`2ed34cd7^`，DB_VERSION=17）的真实
  SCHEMA 生成四份确定性旧库（旧身份/3 好友/旧群 G25+4 成员+管理员 B/2 条旧消息/K251/epoch1，无 gsv2/v2att），
  由当前真实进程执行 v17→v20 迁移并启动（`BOOT_DB_STATE migrated=v17→v20`、`user_version=20`、v18/v19 新列、
  迁移前 v17 备份）；旧数据逐字段保留、保护级别诚实=legacy（不伪造 gsv2）；全员 v2 时真实 Hello 让四端接受
  A 签名的 v1/epoch2/K252、active、K251 退役、新消息恰一次、旧消息不变；重启后封套与 3 条消息逐字段稳定；
  最后在升级库副本上重放旧 v17 SCHEMA + 旧版显式列查询（26 表/旧列全在、行数与 `user_version=20` 不变）。
  **不覆盖**：旧二进制本体运行、旧协议互通、旧端实际 UI/降级交互（本工作树无旧二进制）。
  **24（4 条：4/4 PASS，2026-12-24 心跳修复后）**规模边界：30 名成员（4 个真实 release app 进程 A–D + 26 个独立协议对端：
  各自真密钥/真签名 Hello/真 TCP 链路/每 5s 真 Heartbeat，逐帧计数；**不是** 30 个完整 GUI，本机实测起 6 个
  真实 app 时第 6 个 WebView2 主窗 120s 未完成），5 个 30 人共享群 + 1 个 4 人交付群全部 v2 active；
  22s 稳态窗口内 4 个真实节点发给 26 个对端 **`group_key` 增量 = 0**（修复前每轮 fake 心跳每对端 5 帧 =
  5 个共享群各 1 帧；窗口内 5 轮/520 心跳 ⇒ 若全量重发应产生 2,600 帧，实测比值 0；`keyBytes=0`、
  `keyKiB=0`，仅 480–482 帧 gossip，全部接收方窗口总流量 0.35 MiB，修复前 2,080 帧/2.89 MiB 与
  2,600 帧/3.6 MiB）：`run-2026-12-24T11-57-48-408Z` 单独跑 4/4 PASS（`11-59-03-053Z` 的 25,24 顺序跑
  中 24 同样 4/4 PASS，22,014ms/520 fake 心跳/0 帧/0.35 MiB）。心跳路径现只做
  `retry_unconfirmed_group_keys`（已入队未确认的群钥有界复送一次）+ `flush_pending_group_keys`
  （失败/离线待发）；整份 `requeue_group_keys_for_peer` 仍在拨号建链与 Hello。其余 3 条绿：
  104 条连接心跳持续、无饱和日志、窗口内热写普通消息四端各恰 1 行且 outbox 清空、4 节点×6 群
  end active。窗口前 7s 的初始 Hello 发钥 + 第一次心跳复送属于「初始同步收尾」而非稳态窗口。
  未用 30 个完整进程，不覆盖 30 个 GUI 的 CPU/内存与真实 BLE/广域网带宽上限。
  **09 未覆盖**：无 BLE 硬件/真实中继服务；`chain.mjs` 是旧版 `gossip3` 轮且自述同机三实例无法保证
  A↔C 无直连（LAN discovery 关不掉），不能冒充 v2/BLE 多跳。08 已覆盖的「C 只配 B 端点、A/D 离线时由
  非群主 B 转发已签名状态并重启续行」是 TCP 上的一跳成员转发；BLE/多跳中继恢复仍明确未验证。
  修复前完整 `--round=e2ee-v2` 复跑两次均在**既有**场景 16/18 的时序抖动处提前中止
  （`run-2026-12-24T11-13-16-472Z`：18 的 `DUP_ACK` 日志读早；`run-2026-12-24T11-21-31-214Z`：16 的 ACK_FAULT
  未触发；旧 188 条断言未改，24/25 在整轮里 NOT-RUN，不是新增代码所致）。**两处根因已于 2026-12-24 晚间定位并
  在 harness 修掉（产品码未改）**：16 的进程级一次性 `GOSSLAN_E2E_DROP_FIRST_GOSSIP_ACK` 被**旧群中继缓存补递**
  抢先消费（`11-21-31`：A 重启 1s 内收到 8 条旧群消息并 `补递群消息 peer=B 条数=2`，B 的 `DROPPED` 落在
  `g-e2e-v2-mixed` 的 135ad… 上，m16 的 ACK 正常送达）；18 的 `GOSSIP_DUPLICATE_ACK` 只在 B **内存去重集**
  已有 m18b 时记录，B 重启后的第一次重发走「DB 已有行」静默去重 + Ack，`11-13-16` 的 `DUP_ACK` 实际到
  11:21:14 才由 C 的中继回放触发（断言读在 11:21:14 前，随后终局又复用旧变量 `dupAck=0`）。现在故障窗口只对
  这两个场景临时 `relay_policy=off`（取证后恢复默认；19A 依赖中继/历史同步的恢复路径不受影响），配**有界重试**
  （最多 4 次；日志 DROPPED 落在别的 msg 上立即停机重发目标消息，用尽仍按缺失判红，不掩盖）和**确定性真实
  重发**（B 在线时停 A、按原 payload 重置 pending/本地 sent 再启动 A ⇒ B 内存去重必记 `DUP_ACK`），读日志前
  均有界 `waitFor`。证据：`--scenario=16,18` `run-2026-12-24T13-43-37-807Z` **21/21 PASS**；
  `run-2026-12-24T13-47-11-529Z` 完整轮 16 **10/10 PASS**、18 **11/11 PASS**（18B 第 1 次 DROPPED 被旧 msg
  45424d1d… 抢先、第 2 次重试命中 m18b，正是重试要兜住的形状），但该轮 19A 因**中继被永久关掉**改变了 C 的
  恢复路径（C 从 B 历史同步拿到 mBad，历史同步不发 GroupAck，A 的 failed 行无人提升）而在 19 超时；已改为
  故障窗口结束即恢复默认中继策略后重跑完整轮：**`run-2026-12-24T14-02-33-087Z` 198/198 PASS（887.6s，24 步）**
  ——16 10/10、18 11/11（本轮两次故障尝试均第 1 次命中目标 m16/m18b）、19 9/9、21 12/12、25 6/6、24 4/4；
  证据/边界见 `e2ee-full-round-report.md`。
  修复前目标场景实跑：25 于 `run-2026-12-24T11-59-03-053Z` 6/6 PASS（包含真实 Hello 投递 v2 状态/群钥、
  重启、旧库升级），24 于 `run-2026-12-24T11-57-48-408Z` 4/4 PASS、同顺序跑再 4/4 PASS；`--round=groupcrash`
  `run-2026-12-24T12-01-22-273Z` 26/26 PASS（A 崩溃后重启，仅靠拨号建链/Hello 的整份重登记让 B 自己学到群钥，
  证明去掉心跳全量重发后离线/重连恢复仍成立）；
  `scripts/e2e/rounds/e2ee-v2.mjs` +
  `scripts/e2e/e2ee-v2-fixtures.mjs`；`npm run test:e2e:e2ee-v2`，反向自证 `--round=e2ee-v2 --lie`
  只翻 01 的一条期望明文）。
  A=群主 / B=管理员 / C,D=普通成员，四个独立实例库/身份/队列：01 四端在线、A 签名的 v1 群状态经真实
  `GroupStateV2` 投递并被 B/C/D 验签解封（名册/creator/管理员/key_epoch/`v2att`/`group_v2_active`
  镜像逐端断言）+ A、C 各发一条群消息四端各恰一行 + GroupAck 回收队列；02 群主离线时 B/C/D 互发落库、
  给 A 的行留 pending、A 重启后补齐且不重复；03 普通成员 C 在群主离线时退群（本地删除用夹具表达）、
  B/D 名册先降级非 active，A 回来后收到 C 的 `GroupMemberLeft` → 移除 C、K1→K2、epoch 2、发布
  state_version=2，B/D 接受后恢复 active，C 无群无钥且解不开新消息；04 D 离线时被移除并轮换
  （夹具写 A 侧提交结果与 `gsv2-left-pending:D`），D 回来经 A 的 Hello 臂重投签名移除状态 →
  真删库、回 `GroupStateAck` 清 `gsv2-left-pending`、`gsv2-floor=2`、无 K4，重启 A 后不再重投仍不复活；
  05 群主用新邀请把已移除 D 加回（`gk-invite`/`gk-seen` 推进、真实 `GroupKeyGrant` + `GroupStateV2`
  收敛到 v3、重获 K4、旧移除 pending 已由 ACK 清空、D 经历史同步补回 m6 恰一行、D 用 K4 发新消息
  四端恰一行、无幽灵）；06 群主 A→B 转让发生在
  C/D 离线时（B 接受旧主签名状态、B 改名签发下一版、C/D 重连沿 T1 链接收、B/C/D 收到新群主提示）；
  07 连续转让 A→B→C（旧群主 A/旧成员 D 在第二跳离线后重连，四端沿 `[T1,T2]` 链追平到 C 签发状态，
  两跳验签/issuer 衔接/版本严格递增）；08 成员转发已签名群状态（群主 A 移除 D 并轮换 K41→K42 后离线；
  C/D 离线时 B 持有 A 签名的 v2；之后 A/D 进程停止、C 的 `routed_endpoints` 仅配 B，C 只连 B 重连 →
  B 以已落库封套原样转发（不签发、不推进版本），C 凭本地 v1 锚点验证 A 签名/版本/epoch 并解封 K42、
  恢复 active；C 读 B 用 K42 发的新消息（K41 解不开/K42 解得开），重启后状态不回退并继续收发；B/C 日志
  分别命中 `GROUP_STATE_V2_FORWARDED` 与 `GROUP_STATE_V2_FORWARD_ACCEPTED`）；10 混合/旧端（旧 Gossip
  信封自报 creator 被拒且消息仍恰一次、C 缺 v2att 时只降实际保护能力 `group_v2_active=false`、
  管理权威仍在签名状态（旧通道不再同步 A 的本地新名、旧管理员不得扩权）、A 的改名不能签成 v2 状态、
  C 升级重连后 A 重新签发 v2 并四端 active）。
  26 审计 Critical #1（旧群主归来按陈旧名册写回自愿退群者）：A 离线时 C 主动退群并停机——夹具复刻
  `leave_group` 本地删除并在删除前保存 C 本人 Ed25519 签名的原始退群证明（`gsv2-leave-self`，绑定
  group_id/device_id/邀请批次 0/状态版本 1/随机 event_id）；退群控制帧由持有 C 真实 device_id/Ed25519
  的协议对端完成真实签名 Hello 后经真实 TCP 发出（带该原始证明）。B/D 的真实
  `handle_group_member_left` 按已接受 v1 状态里 C 的自证公钥验签、移除成员、持久化原始证明与
  `gsv2-departed:{G26}`=[C]（真实 handler 落 `GROUP_DEPARTED_RECORDED`），已接受签名状态仍是含 C 的 v1
  ⇒ 非 active。A 回来按陈旧名册 A,B,C,D/K1 在 Hello 重发 legacy `GroupKeyGrant`：B/D 的
  `apply_group_key_snapshot` 在零写入前整笔拒绝，各落 `GROUP_STALE_GRANT_REJECTED`，并把持久化的
  **原始证明**原样用 `GroupMemberLeft`（TCP 对端=B/D、from=C、proof=C 原始签名）回告 A；接收端校验
  「v2 治理权威 + 转告者当前成员 + 被转告者当前非群主成员 + 证明签名/群与设备绑定/当前邀请批次/
  状态版本/event 幂等」；A 真实处理转告（`GROUP_MEMBER_LEFT_RELAY_ACCEPTED`）→ 移除 C、K1→K2、epoch2、
  发布 state_version=2、K1 retired；A/B/D 收敛 active 且封套一致、状态/wraps/v2_members 只覆盖 A,B,D、
  B/D departed 清空。C 停机与重启后均无群/无钥/0 行，库+WAL+日志无 K2 与明文，K1 解不开 K2 消息。
  合法路径：群主先处理退群并发布不含 C 的 v2 后，按既有 `gk-invite`（A gk-invite:C=1、C gk-seen=1）重邀 C，
  四端收敛 v3（A,B,C,D/K2/epoch2/active），C gk-left 清除并用 K2 发 m27 四端各恰 1 行——移除后重邀（05）
  的 `gk-invite`/`gk-seen` 路径未改。随后 C 停机（C 已重邀为当前成员、`gk-invite:C=1`），把 C 第一次
  退群（v1、批次 0）签的另一份旧批次证明从 C 真实身份重放到 A：签名/群/设备/当前成员都合法，但
  `invitation_number=0` ≠ 当前 `gk-invite:C=1` ⇒ A 以 `GROUP_MEMBER_LEFT_PROOF_REJECTED`（含
  `invitation batch`）拒绝；A 仍 v3/ABCD/K2/epoch2/同一封套/active、无额外移除/轮换/发布。
  边界：`leave_group` IPC 本体仍用夹具；群主在收到退群事实前主动另签一版含陈旧名册的更高
  签名状态已被 `accept_group_state_v2` 的 departed 门拒绝（`473ffb12`），不再把已登记退群者写回。
  ✅ 转让提示唯一性哨兵（11，已由 `7f8b4482` 修复，保留强断言）：群主转让时每个接收端各自落库「新群主」
  系统消息，群历史同步按确定性事件 id 去重；两次转让后每端「新群主」提示 ≤2 条（每事件至多 1 条）且
  id 互不重复。群创建/加人/踢人/退群/转让/改名的 Tauri IPC 命令本体仍不可进程外驱动（夹具写其结果，
  与现有 harness 同边界）；管理员 UI 未覆盖；群文件的换钥重封与移除取消由 14/15 的真实进程覆盖（见下）；
  08 的成员转发走本机 TCP（BLE / 多跳转发路径仍未实测）。
  12 换钥时未发送群消息重封：A/C/D 离线、B 用 K61 把消息写进 outbox；A 移除 D 并 K61→K62 轮换后，
  在线 B 接受 v2 时由产品 `install_group_key_in_tx` 把自己的 pending outbox 重封到 K62（`group_reseal`）；
  A 用 K62 读到重封副本，C 重连后读同一条恰一次；D 拿不到 K62（K61 解不开新消息），重连后被签名移除
  状态清库且 0 行。13 两次轮换 + 乱序/重复/旧密文：B 排队 m13a(seq40)/m13b(seq41) 跨 K81→K82→K83
  连续重封；乱序用只存在于 outbox 的 K82 旧排队探针 Q(seq30)（不经历史同步）证明它晚于 seq70 的
  m13new 落库；旧密文探针 Y 先 K82 密文（payload/reseal 都 K82）到 K83 的 C → `no_plaintext` 不落库/
  不 Ack，再换同 message_id 的 K83 reseal → 恰 1 行；已 delivered 的 m13a/m13b/Q/Y 重放两次（C 存活
  mesh 去重、C 重启落库去重）行/ts/未读/时钟不变、Ack 不损坏；D 被清库且 0 行。23 同一状态/事件重复
  送达：C 先持 v2 后 B 每轮重启 Hello 都把同一份 A 签名 v2 原样转发（B 日志 `GROUP_STATE_V2_FORWARDED`
  每轮 ≥1），C/B 的 state/系统提示/消息行/未读不变，A/B/C 移除类提示各 ≤1、id 唯一；D 第一次收到
  v2 移除状态真删库/floor=2 后回 `GroupStateAck`，A 清 `gsv2-left-pending` 并记 confirmed=2、D 再上线
  不再重投（`REMOVAL_SENT` 仍=1、无 `REMOVAL_REJECTED`；floor=2/gk-epoch 保持 1、不二次轮换）；
  重邀 D 时 pending 已由 ACK 清空（`PENDING_OBSOLETE` 无待作废项=0）、四端收敛 v3/K72/epoch2、D 用 K72 发消息四端
  各恰一次。边界补充：12/13/23 的移除/轮换仍由夹具写 A 的落库结果（IPC 不可进程外驱动）；13 的 Q/Y
  是只有 `group_outbox` 行、无本机 messages 行的签名待发探针帧（由真实 B 进程 flush/重签 reseal，
  C 真实解密/去重/Ack）；历史同步是真实恢复路径，12/13 的断言不把历史同步恢复当作重复落库。
  22 长离线成员收到多份旧状态：D 离线期间状态推进到 v4（AD/K223/epoch3/改名），B 停在被取代的 v2
  （ABCD/K221）、C 停在 v3（ACD/K222）；D 回来后先只连 B 收到 v2、再只连 C 收到 v3（两份都已不是
  当前），最后连 A 收到当前 v4（A/D 的 state 均逐字等于 v4 封套、K1/K2 退役、groups1/members2/
  无 B/C 幽灵）。到 v4 后再让 B/C 重放 v2/v3：D 日志 `GROUP_STATE_V2_REJECTED` 各 ≥1，D 的
  state/群钥/名册/系统提示/消息/未读与 v4 基线逐字不变；A 重连重投同一 v4 幂等；最后用 K223 发
  m22 → A/D 各恰 1 行、outbox delivered、K222 解不开/K223 解得开。边界：v2/v3 是 A 签名的夹具
  历史封套（B/C 只原样转发，不签发），v4 由真实 A 进程在 Hello 时发布；D 对旧状态是"严格递增
  接受、当前之后重放才拒绝"（产品没有未来版本，不能要求 D 在 v4 到达前就丢弃 v2/v3）。
  20 失钥（gsv2 在、当前 `gk:` 缺失）：非群主 B 删 `gk` 重启 → 真实 Hello 里 A 的 `GroupKeyGrant`
  自动补回 K201（B 的 gsv2 仍 v1、active），A 用 K201 发 m20a 四端各 1 行；群主 A 删 `gk` 重启 →
  日志 `GROUP_STATE_V2_PREPARE_FAILED … cannot roll back group epoch`、拒绝 B/C/D 的 legacy grant
  （`GROUP_SYNC_REJECTED`），gsv2/gk-epoch/名册/群钥全部不变、不发布无钥状态、不降级；预置待发群
  文件 T20 的 3 个 recipient 在 ≥6s 心跳重试后仍 pending、group_files 仍 pending、file_transfers
  被启动恢复标 failed（`TRANSFER_INTERRUPTED_RECOVERED active→failed`），B/C/D 0 行/无 .part；
  恢复：夹具复刻群主 `group_remove_member` 已提交事务（移除 D、K201→K202/epoch2、v2 ACD），真实
  进程完成发布/验签/解封/移除通知，A/B/C 收敛 v2/K202/active、D 清库/floor2，A 用 K202 发 m20b
  A/B/C 各 1 行（K201 解不开/K202 解得开）——不需要删库，但群主侧无就地恢复（需管理轮换/成员变更
  或外部修 DB），且旧 `gfk` 用丢失的旧群钥封装，轮换后不可恢复（本场景未把旧 T20 当恢复目标）。
  ✅ **严格断言（治理权威/保护能力拆分后通过）**：`db::group_v2_active`（及 `v2Mirror`）现在要求
  本机持有有效当前群钥（`gk:` 32 字节 base64、未退役）；A 失钥现场 gsv2/名册/epoch/全员自证吻合、
  `gk=null`，判据 active=false ⇒ `get_group_protection_level` 报 `"unknown"`（有签名治理权威但不是
  完整保护能力，绝不报 `"v2"`）；同时 `db::group_v2_authority` 仍为 true，管理权不因缺钥/缺证明/
  名册漂移/群名漂移交还旧管理员，旧改名/旧快照/群消息信封仍被签名权威挡住。验收要求"缺当前群钥
  不得假报 v2"由该严格断言钉住，不放宽成 legacy 期望。
  14 群文件多分片 + 中途强杀 + 真实退群轮换 + 前缀续传（10 条）：A 预置 32 MiB/128 片 T14（B/C/D 收件人，
  已提交落库含 group_files/recipients/file_transfers/gfk/发送气泡）；C 收完整份；D 在 `.part` 中途（0<len<size）
  被 SIGKILL 截断；停 B 并复刻 `leave_group` 本地删除（gk-left=A/K141 retired/floor=1）后重启，B 收到 A 的
  真实 legacy GroupKey 回 `GroupMemberLeft`，A 的 `handle_group_member_left` → `remove_group_member` 取消 B 的
  pending 收件人行、`rotate_group_key_for_remaining` 随机生成 K142（K141→K142/epoch2）、`install_group_key_in_tx`
  把 `gfk:T14` 从 K141 重封到 K142（同把 32B fileKey），发布 v2（ACD）——A/C 收敛 active；轮换前/后分别用
  K141/K142 解 `gfk` 得同一 fileKey（另一把解不开），密封值已变；D 重启后经真实 Hello 接受 v2/K142，带新轮次
  Offer 用磁盘前缀回 `GroupFileResume(n)`，A 日志「群文件本轮发送完成 … from=n(>0) sent_this_round=size-n」恰 1 行
  （D 的 from=0 完成行 0 条），D 落盘 sha256=源、无 `.part`、recipient completed/气泡 delivered 恰一次；
  A 的 T14 收件人恰 3 行=B cancelled/C completed/D completed，父记录 completed、file_transfers done、
  B 未收到最终文件且从未有完成行。边界：32 MiB 源文件与发送气泡/群文件行是停机落库（发送 IPC 不可进程外驱动）；
  B 的退群本地删除是夹具，轮换/重封/续传/校验全由真实进程完成；强杀 D 用 SIGKILL（Windows TerminateProcess）。
  15 接收中成员被移除（9 条）：T15（32 MiB，B/C/D）首轮 B 在 `.part` 中途被 SIGKILL；C/D 收完整份（sha 匹配）；
  A 的 B 行断线后回 pending；停 B 并复刻 `leave_group/delete_group`（清群/成员/消息/群钥/gsv2/group_files/
  recipients/gfk、floor=1、gk-left=A、K151 retired；**盘上 `.part` 保留**、file_transfers 镜像留给启动恢复）；
  四端重启（B 主动连 A）后 B 的 `GroupMemberLeft` 真实走 `handle_group_member_left` → `remove_group_member`
  → `cancel_departed_file_recipients`：A 的 B row 从 pending 落 cancelled 并保持、group_files 父记录 completed、
  A→C/D completed、file_transfers done/气泡 delivered；B 重启后保持无群无钥/floor1、group_files/recipients/
  气泡 0 行、file_transfers 落 failed（启动恢复 TRANSFER_INTERRUPTED_RECOVERED）、无最终文件；稳定 ≥10s
  （≥2 心跳）后 B 的 `.part` 长度与强杀时相等、mtime 未变、A 全部历史日志无 B 的完成行——**只承诺不再给后续
  分片/不落最终文件，不承诺撤回已写入 B 盘的 `.part` 前缀**；C/D 各 1 个最终文件 sha256=源、无 `.part`、
  各 1 行 completed recipient、各 1 条 delivered 气泡、file_transfers done（恰一次）。
  16 群状态已写库但 ACK 丢失（10 条；产品事实：`GroupStateV2` 没有回执帧，不能凭空造一个）：A 提交移除 D/K161→K162/
  epoch2/改名/v2 且 B/C 真实 Hello 验签接受（B/C 的 gsv2 与 A 逐字同一封套）；B 落库 m16 后首份 GroupAck 被产品自带
  fault `GOSSLAN_E2E_DROP_FIRST_GOSSIP_ACK=1` 丢弃（B 日志 `GOSSIP_ACK_FAULT_DROPPED`）。⚠️ 该 fault 是**进程级
  一次性**的「第一份 Gossip 回执丢弃」：旧群中继缓存/其他 LAN 节点会在重连时补递旧群信封，先到就会抢走 fault
  （`run-2026-12-24T11-21-31-214Z` 全轮实测 `DROPPED` 落在 mixed 的 135ad… 上、等 m16 的 30s 超时）。故障窗口
  因此临时 `relay_policy=off`（只关替别人转发/记住旧群信封；取证后恢复默认），并最多重试 4 次：日志 DROPPED
  若落在别的 msg 上就立刻停机、按原 payload 重设 A 的 m16→B pending / 本地 sent 再由真实 outbox 重发；用尽仍
  无 DROPPED(m16) 按缺失判红。**先停 A/B 再只读盘**——不在
  活进程上跨「Hello 触发的立即重发可能已到达的第二份 ACK」窗口读 A 的 outbox/本地状态（2026-12-21 全轮 16 红的竞态
  根因就是两次读落在 ACK 前后）；停机后确认 B 落库 1 行/未读+1/v2 active、A/B 已停机、C 尚无 m16 行；随后按原 payload
  把 A 的 m16→B 行重置回 pending、A 本地退回 sent（同 18B：fault 后立即重发可能抢先收尾，故确定性重建「发送侧未获
  ACK」盘面）。A 重启、C 上线收 m16；B 重连（去掉 fault 开关）后 A 的第一次重发走「DB 已有该行」的静默去重 + Ack
  （不写 DUP_ACK）；故再停 A、按原 payload 重置 m16→B pending / 本地 sent 并重启（B 保持在线、内存里已有 m16）⇒
  **真实重发**触发 `GOSSIP_DUPLICATE_ACK(msg=m16)`（有界 `waitFor`）并重新 Ack 收尾：A 的 B 行 delivered、
  A 本地 delivered、B 仍 1 行且未读不变、**本次重连日志** `GOSSIP_DUPLICATE_ACK(msg=m16)`≥1；A 重启后 Hello 把同一 v2
  原样重投（B 日志 `GROUP_STATE_V2_FORWARDED`），A/B/C 的 state 逐字不变、系统提示集合不变（无重复移除/改名提示）、
  K161 退役/K162 当前、pending[D] 仍为 [G16]（D 离线未 ACK）；D 第一次上线收到同一移除状态真删库/floor=2 后
  回 `GroupStateAck`，A 收下匹配 ACK 清 pending[D] 并记 confirmed=2；D 第二次上线不再重投（`REMOVAL_SENT` 仍=1、
  无 `REMOVAL_REJECTED`）也不二次轮换/复活。边界：A 的移除/轮换/改名是停机复刻已提交结果，m16 为同形停机写入；
  首份群消息 ACK 真被产品 fault 丢弃，「发送侧未确认」盘面在停机后按原 payload 重建；状态重投、验签、消息落库/去重/
  Ack/移除均由真实进程完成。**该场景的 fault 仍只丢状态变更后那条群消息的真实回执；群状态自身的 ACK、持久 pending
  与稳定链路丢首帧后的心跳复送由 27 覆盖（见下）。**
  27 审计 finding #4（群状态 ACK + 持久 pending，4 条）：四端真实 Hello 接受 G27 v1 后，B/C/D 提交即回
  `GroupStateAck`（接收端 `GROUP_STATE_ACK_SENT`，仅 `apply_direct_group_state_v2` 的 `Ok(true)`/幂等 `Ok(false)`），
  A 的持久 `gsv2-ack:{peer}` 水位 B/C/D=1 且 G27 pending 清空；C/D 停机保持 A↔B 稳定链路，D 真实身份协议对端
  发带 D 真实私钥签名的原始证明的 `group_member_left` → A 真实验签/移除 D、K271→K272、签发 v2，A 以 `GOSSLAN_E2E_DROP_FIRST_GROUP_STATE_V2=G27@2@B`
  丢弃首条 G27@v2@B 状态帧：B 仍 v1，A 的 pending G27=version2/attempts=1/next_retry_at 落盘，A 日志
  `GROUP_STATE_V2_FAULT_DROPPED` 恰 1；不重启 A/B，B 下一轮心跳触发 A `retry_group_states_v2` 复送同一 v2
  （`GROUP_STATE_V2_RETRY trigger=heartbeat`），B 提交并回 ACK，A `GROUP_STATE_ACK_ACCEPTED` 清 pending、
  confirmed=2，A/B 同一封套 v2/ABC/K272/epoch2/active；A/B PID 不变且 DROP 仅 1 次 ⇒ 恢复不是重连 Hello。
  持久 pending 跨重启/重开、错群/错版本/错 peer ACK 忽略、迟到旧 ACK 只推进水位、无 ACK 老端 3 次后停止
  心跳复送（仍保留 pending 不静默清）、瞬时 apply 失败不 ACK 且同帧重试提交等行为半边由
  `db::group_state_v2_tests::group_state_ack_*` / `group_state_retry_is_bounded_*` / `group_state_apply_transient_*`
  与 `network::transport::tests::group_state_ack_is_only_for_ok_true_or_idempotent_ok_false` 覆盖。
  28 签名退群证明（8 条；2026-12-25 发布阻塞项）：管理员 B（停机后用真实身份协议对端）向 A（群主）与 D
  （普通成员）无证明转告 C 退群 → 两端均 `GROUP_MEMBER_LEFT_RELAY_REJECTED reason=missing_proof`，
  C 仍在名册、state v1/封套/K1/epoch1 不变；普通成员 C 用自己私钥伪造 `device_id=D` 的证明 → A 按已接受
  状态里 D 的自证公钥验签拒绝；D 本人无证明直连 A → `PROOF_REJECTED reason=missing_proof`。以上全部零成员
  变更/零轮换/零状态推进。随后 D 用真实私钥签合法证明（群/设备/邀请批次 0/状态版本 1/随机 event_id）直连
  A → A 校验通过：移除 D、K281→K282、epoch2、发布 v2（ABC；wraps/v2_members 均 ABC）、K281 retired、
  系统消息落库、原证明与 event_id 落库、`GROUP_MEMBER_LEFT_PROOF_ACCEPTED(owner=true)`；同证明/同 event
  重放 → `GROUP_MEMBER_LEFT_DUPLICATE`、A 封套/K282/epoch2/名册逐字不变、applied 仍 1 条；在线 B/C 接受
  v2 收敛 active，已退群 D 重启仍无群/无钥/floor=1/gk-left=A/库+WAL 无 K282；随后 A→B 转让（v3，
  issuer=A/creator=B）经真实 Hello 被 B/C 接受（A/B/C 同一 B 签发状态/K282/epoch2/active），C 用 B 的当前
  邀请批次（gk-invite:C=0）与状态版本签证明直连新群主 B → B 作为 creator 验签并移除 C、K282→K283、
  epoch3、发布 v+1（AB，issuer=B），A 接受同一封套 active、C 不在名册/wraps/v2_members。行为半边：
  `db::group_state_v2_tests::signed_leave_proof_*` / `old_batch_leave_proof_*` / `leave_proof_store_*` /
  `self_leave_proof_*` 与 `e2ee_v2::leave_proof_tests::*` 覆盖证明字段绑定、邀请批次失效、event 幂等、
  转让后新群主处理与持久化；源码守卫钉住 handler 必须在移除/换钥前验证明且无证明分支提前返回。
  29 同一签名状态重送恢复群钥（10 条；2026-12-25 duplicate-state key recovery）：A 在 C/D 离线时把群推进到
  v8/K8/epoch8（停机复刻已提交移人+轮换），B 经真实 Hello 接受；B 停机期间 C 只连 A 接受同一 v8（确保 B
  尚未向 C 转发过 v8）。随后 A 离线、B 带 `routed_endpoints=[C]` 重启、C 带 `routed_endpoints=[B]` 重启：
  ② C 的 `gk:` 被删（`gk-epoch` 仍 8）只连 B → B 的 Hello 原样转发同一 v8（`GROUP_STATE_V2_FORWARDED`），
  C 验签并从已验签状态的本机 key_wrap 解封/安装 K8（`gk=K8` 规范 base64、epoch 8、K8 未退役、active），
  日志 `GROUP_STATE_V2_KEY_RECOVERED` 早于 `GROUP_STATE_ACK_SENT`（等待条件每轮检查“ACK 出现时 gk 已为 K8”
  ⇒ 旧实现同状态先 `Ok(false)` 再 ACK 的假 ACK 会直接报红）；B 持久 `gsv2-ack:C` confirmed=8/pending 清空
  且有 `GROUP_STATE_ACK_ACCEPTED`；状态字节/state_version/名册/管理员/群名/提示逐字不变。B 用 K8 发 m29a
  → C 落库明文、K1 解不开而 K8 解得开（真恢复不是回填字符串）。③ C 停机被换成错误 32 字节 `gk:` 且
  `gk-epoch=7`；期间 B 的 K8 消息 m29b/群文件 T29a 与 C 的待发消息 m29c 入队。C 重启只连 B → 同一 v8 重送
  把 gk 换回 K8、epoch 校正为 8、错误钥退役、K8 未退役，状态表面逐字不变；排队 m29b/m29c 与 T29a（落盘
  sha256=源、无 `.part`）走既有投递路径成功，错误钥解不开 m29b 而 K8 解得开。④ C 用恢复的 K8 新发消息
  m29d 与群文件 T29b 到 B（B 落库明文/文件 sha 匹配/无 `.part`，C 侧完成行符合预期）。⑤ C 再重启：持久
  K8/v8 仍有效、本次启动 `GROUP_STATE_V2_KEY_RECOVERED=0`（有效钥下同一 v8 走幂等 `Ok(false)`）、仍
  `ACK_SENT`，B 新发的 m29e 仍可读、既有 T29a 最终文件仍在且 sha256=源。行为半边另由
  `db::group_state_v2_tests::duplicate_state_with_valid_current_key_is_idempotent_and_writes_nothing` /
  `duplicate_state_recovers_missing_current_key_without_changing_state_or_roster` /
  `duplicate_state_replaces_wrong_32_byte_key_retires_it_and_restores_epoch` /
  `duplicate_state_key_recovery_write_failure_is_err_and_retryable` /
  `duplicate_state_wrong_key_recovery_preserves_k1_sealed_outbox_and_gfk` 覆盖：有效钥幂等零写入、
  缺钥/错钥/错 epoch 恢复精确 K1、状态/名册/提示不变、错误钥退役、恢复失败 Err/回滚/不 installed（上层
  不 ACK）、错误 `gk:` 下待发 outbox/gfk 用恢复钥重封而不被误判损坏。
  30 邀请批次随签名状态/转让链传递（8 条；2026-12-25 invite-batch transfer）：C 以批次 0 合法退群 → A
  移除 C、轮换 K301→K302、发布 v2（ABD）；A 显式重邀 C（gk-invite:C 0→1）→ C 上线经真实 Grant(1)/v3
  收敛，A/B/C/D 接受的 v3 带 invite_batches（ABCD，C=1），B 从 0→1 补种本机账本；停机复刻 A→B 转让
  （v4，issuer=A/creator=B，invite_batches 仍 C=1）→ A/B/D 收敛，B 重启后仍为 v4/creator=B/active 且
  gk-invite:C=1；离线 C（本地 v3/creator=A/gk-seen:A=1）先发旧批次 0 的签名退群证明 → B 作为新群主
  留 PROOF_REJECTED(reason=invitation batch 0 is not current (1))、状态/名册/K/轮换全不变；同链路再发
  当前批次 1 的证明 → B 接受并移除 C、K302→K303、epoch3、发布 v+1（ABD，issuer=B），A/D 收敛 active。
  行为半边：`db::group_state_v2_tests::transfer_carries_current_invite_batches_to_new_owner_and_gates_leave_proofs`
  / `accepting_states_seeds_invite_batches_without_lowering_and_legacy_states_fall_back` 与
  `e2ee_v2::tests::invite_batches_are_member_scoped_signed_and_optional_for_old_states` /
  `build_owner_group_state_v2_carries_invite_batches_for_every_current_member` 覆盖旧格式兼容、成员键限制、
  签名覆盖、转让链保留、接受补种只升不降与旧证明拒绝；JS 夹具 `buildOwnerGroupState`/`makeTransferEnvelope`
  仅非空时按 `clock` 后+BTreeMap 字典序写 `invite_batches`（旧夹具签名不变）。
  17 发送者入队提交后立刻崩溃（7 条）：停机同形写入消息行+逐成员 pending outbox（`persist_message_and_outbox` 的
  提交结果）且 A 从未运行 ⇒ 四端重启后 m17a 各恰 1 行、A 本地 delivered、outbox 收尾、B/C/D 未读各 +1，A 再重启
  不重复；随后再入队 m17b/m17c，A+B 在线、C/D 离线，B 收到 m17b 后把 A **真 SIGKILL**：杀后从盘上读回 m17b/m17c
  消息行与对 C/D 的 pending 行、B 恰 1 行；A 重启、C/D 上线后两消息四端各恰 1 行、A→B/C/D 全部收尾、未读各 +2；
  A 再重启后行/ts/status/seq 逐字不变、未读不变、outbox 无 pending/failed。边界：没有 IPC 发送入口，入队提交与
  首次投递之间的崩溃用停机同形库表达；SIGKILL、WAL 恢复、补发/去重/Ack 是真进程。
  18 接收者崩溃在接收事务提交前/后（11 条）：G18 首轮真实收完 m18a 后停机把 B 的库整体回滚到 pre-receive 快照
  （m18a 0 行、未读/时钟回到基线、last_msg 无残留；A 的 B 行按同一时间线重置 pending）→ 重启重投后完整应用恰一次
  （1 行、未读 +1、时钟推进到 max(基线,seq)、last_msg=m18a），无半条消息/重复；新群 G18B 上 B 带 Ack fault 启动，
  **故障窗口同样临时 `relay_policy=off` + 有界重试**（最多 4 次；DROPPED 落在别的 msg 上立刻停机按原 payload
  重置 m18b→B 重发；`run-2026-12-24T13-47-11-529Z` 全轮实测第 1 次被旧 msg 45424d1d… 抢先、第 2 次命中 m18b，
  证明重试必要且有效），真实落库 m18b 后目标 Ack 被丢、随即真 SIGKILL；停机把 A 的 m18b→B 行按原 payload 重建
  pending（fault 后 Hello 触发的立即重发可能已抢先收尾，故确定性重建"发送侧未获 ACK"现场），A/B 重启重发 →
  B 去重（仍 1 行、未读/时钟不再推进）；B 重启后的第一次重发是 DB 已有行的静默去重 + Ack（不写 DUP_ACK），故再停
  A 按原 payload 重置 pending / 本地 sent 并重启（B 在线、内存已有 m18b）⇒ 真实重发触发 `GOSSIP_DUPLICATE_ACK`
  （有界 `waitFor`）并重新 Ack → A 行 delivered；取证后恢复默认中继策略，C/D 上线后两群终局四端各 1 行、B 未读各 +1、
  G18B 的 B 未读 +1/时钟=max(基线,seq)。边界：首轮/第二轮的消息+outbox 是停机同形写入；接收事务、投影、去重、
  Ack、SIGKILL/WAL 恢复由真实进程完成；"提交前崩溃"用 WAL/主库快照整体回滚表达（未做事务窗口内的真杀）。
  19 单条 outbox/gfk 损坏隔离（9 条）：19A 只把 `mBad→C` 的 group_outbox payload 改成非法 JSON → 真实 flush 日志
  `GROUP_OUTBOX_PAYLOAD_CORRUPT peer=C … outbox_id=… 隔离损坏版本` **恰 1 条**（隔离出 pending 队列后不再重试）、
  同批排在坏行之后的 mGood 仍送达 C、mBad 仍送达 B/D；C 经真实群历史同步拿到同一 msg_id 完整信封并恰落 1 行 →
  迟到 GroupAck 把台账收尾（A 的 mBad/mGood 无 pending/failed；四端各 1 行；B/D 未读 +2、C +1..+2——历史同步恢复
  不保证计未读）。19B 只把 `gfk:T19bad` 改成损坏文本 → 坏 gfk 存在时 T19ok 仍四端完整送达（sha 匹配/无 .part/
  completed/delivered/tf done）；T19bad 的 recipients 保持未完成、接收端只有历史同步来的占位行（无 completed
  recipient/无最终文件/无 .part）、A 无 T19bad 完成日志、`file_transfers` 被启动恢复落 failed + `TRANSFER_INTERRUPTED_RECOVERED`；
  随后 B 停机复刻 `leave_group` → 真实 `GroupMemberLeft` 触发 A 的 `handle_group_member_left` → 移除 B、取消 B 的
  pending 行、随机轮换 K19F1→K19F2/epoch2/v2 ACD、`install_group_key_in_tx` 跳过坏 gfk 而把 `gfk:T19ok` 重封到新钥
  （解出同一 fileKeyOk、旧钥解不开）、坏 gfk 原样保留；修复：停机把 `gfk:T19bad` 用当前新钥重新封装成同一把
  fileKeyBad（只改这一行）→ 重启 A/C/D 后 T19bad 补投完成（C/D 最终文件 sha 匹配、recipient completed/tf done/
  气泡 delivered；A 3 行 B cancelled/C,D completed），T19ok 在 C/D 不重传；B 退群前收到 T19ok，退群后按确认文案清库、清掉无引用的群文件及残片。边界/未覆盖：两条消息与两条群文件是
  停机同形落库；产品的"修复"只有历史同步自动恢复（outbox）与手改 gfk 这一行（无修复 IPC）；损坏 gfk 没有具名日志码、
  recipient 不会落 failed 终态（仅 `file_transfers=failed` 可见），已作为残余缺口记录在报告里，未放宽任何断言。
  21 本地设备身份真实更换（12 条，**身份感知 fail-closed 严格断言；2026-12-22 修复后 12/12 PASS**）：本地身份 =
  settings 的 `x25519_secret`/`ed25519_secret`（`device_id` 只是标签）；产品没有身份轮换 IPC，
  `load_or_create_identity` 只在空库首装生成一次。夹具边界：停机只把 A（群主）的两条 secret 覆写成全新 32 字节钥
  （等价于把另一套身份私钥恢复进仍保留群数据的库），device_id/groups/gsv2/gk/gk-epoch/v2att/friends/messages 原样
  不动；旧状态给 A 的 key_wrap 旧 x25519 可解出 K211、新钥解不开。① 基线 G21 v1/K211/ABCD 四端 active，旧 A
  身份签的 m21a 四端各 1 行；② 换钥后重启（对端 friends 仍锚定旧公钥）：A 打出 `IDENTITY_LOADED source=persisted`
  （不生成新钥、不拒启），B/C/D 各自日志 ≥1 条「拒绝未通过身份认证的 Hello」且含 A 的 device_id（公钥与已绑定身份
  不符/可能重装），A 新身份签的 m21b（sender_ed25519=新公钥）在 B/C/D 0 行、A 的 3 条 outbox 仍 pending、四端已接受
  gsv2 仍逐字旧 v1/K211/epoch1/ABCD；身份感知严格断言：A 本机 `v2Mirror`（`group_v2_active` 镜像，要求本机当前
  Ed25519 == 状态里 `me` 的已验签自证）inactive 且 why 含 `self proof key != local identity`；`v2Authority`
  （`group_v2_authority_state` 镜像，同样要求本机自证吻合）false 且 why 含 `local identity key != state self proof`
  —— 生产侧 `group_v2_authority_state` 对身份不符返回 Err，`get_group_protection_level` 带
  `GROUP_PROTECTION_LEVEL_READ_FAILED` 错误码（前端 unknown，不假报 v2 也不静默降 legacy）；管理门控（rename/add/
  remove/appoint/remove-admin/transfer 及旧版改名/移除/转让帧）同样 fail closed。③ 朋友层显式换钥（夹具=用户确认
  后的 `sync_friend_keys→replace_friend_pubkeys` 落库形状）并重启：A 新 Hello 被接受、B/C/D 落库 A 新 v2att ⇒ 对端
  `v2Mirror` 因 v2att/friend anchor 与旧状态自证不符而 inactive，未换身份的 B/C/D 治理权威仍 true；A 真实尝试
  `prepare_owner_group_state_v2` 被拒（`GROUP_STATE_V2_PREPARE_FAILED(G21)`，err=candidate issuer key does not match
  the local creator key）；朋友层显式换钥后 B/C/D 仍拒绝 A 用新 ed25519 签的 m21b：实时入口 `handle_gossip` 的 v2
  发送者准入（`env.sender_ed25519` 必须等于状态成员自证）日志 `GROUP_ENVELOPE_V2_SENDER_MISMATCH`，重连群历史
  补拉同样按当前 v2att/friends 证据过滤（`GROUP_HISTORY_V2_SENDER_MISMATCH`），最终 B/C/D m21b 0 行、未读不变、
  A→B/C/D outbox 仍 pending、m21a 仍四端各 1 行。④ 夹具按 `buildOwnerGroupState` 同形把新身份 A 签的
  v2/K212/epoch2 写进 A 的 gsv2/gk/gk-epoch，真实 A 进程经 Hello 发布 → B/C/D 各自 `GROUP_STATE_V2_REJECTED(G21)`
  且 reason 同上，已接受 gsv2 仍逐字旧 v1；同一次 Hello 的新身份 legacy `GroupKeyGrant(K212, epoch2)` 也被拒
  （`apply_group_key_snapshot` 绑定发送者当前 Ed25519 与状态 creator 自证失败，`GROUP_SYNC_REJECTED(G21)`）：
  B/C/D gk 仍 K211、gk-epoch=1、无 epoch2/K212 的 gk-observed、K211 未退役。恢复路径结论：朋友层可经产品既有
  「确认换钥」恢复链路；**群层无身份迁移/重锚**——原身份重签被拒、新身份签的 v2 与 legacy grant 均被旧成员拒，
  只能恢复原身份密钥/整库备份，或重建群后用新身份重新邀请成员（管理 IPC 不可进程外驱动，未实测）；不要读成
  "身份更换已安全支持"。
- 好友申请**真链路**（审计 A10，2026-10-31 深夜双实例实测；**与上面那一轮是两件事**，那一轮是数据库预置恢复）：
  两台隔离 HOME 各自真起（`/tmp/a10-a`=实例 97、`/tmp/a10-b`=实例 98），LAN 建链后**只走界面**——
  A：通讯录空态「添加好友」→ 模态自己扫到 B 那一行 → 按行内「加好友」（AX `hitCount=1 presses=1`）。
  B：`17:47:02 info [friend] 收到跨跳好友申请 peer=gosslan-a4946d607ad3c-i97 nickname=Eager Gecko OYV`，
  并把这一条落进 `settings.friend_req:…-i97` ⇒ **这一行是真帧写的，不是手写的**。徽标 `通讯录，1 条好友申请`（派生量）。
  A 的补发落在 5 s 与 30 s 两档（`friend_request_flush_decision` 那道 `MIN_INTERVAL_MS = 30_000` 下限**只管第二份起**，首一份因为上次补发时刻还是 0 而直接放行），B 打 `重复的好友申请（已忽略通知）` ×2 ⇒ 「重启/重复不重复弹通知」那条闸
  **在真实到达路径上也亮过**，不再只有预置那一臂的读数。
  B 点「同意」（`presses=1`）⇒ B `17:48:07 [FRIEND] 补发好友同意回执 peer=…（第 1 次）`
  ⇒ A `17:48:06 收到跨跳好友同意` + `17:48:08 重复的好友同意（已忽略）`。
  **两侧库各自 `friends=1 / conversations=1`、`last_msg=NULL`** ⇒ 用户那句「两端自动创建会话、不需要先发消息」
  第一次两端都有凭据（以前只有同意那一侧）；重复的回执没造出第二行会话。
  两台各自 Cmd+Q 优雅退出再启动 ⇒ 会话仍在（两侧都是 `…/single/<对端昵称>/last_msg=NULL/unread=0`）、
  `friend_req` 两侧都是 0、导航回到裸「通讯录」（AX 就绪 `itemCount=17` 之后读的；第一次 `itemCount=0` 那回作废）。
  ★ 这一趟顺带**否证**了预置那一轮留下的怀疑：预置行 `x25519_pubkey`/`ed25519_pubkey` 双双 NULL 才导致回执发不出去，
  ⇒ 那是**夹具形状**，不是产品丢公钥；真链路上两侧 `select count(*) from friends where x25519_pubkey is null` 都是 0。
  ⚠️ 边界：这一跑是 macOS 单机 + 局域网/跨跳 gossip 那一臂，BLE、中继、跨网那一臂未跑；
  且模态里那一行是**扫描出来的**——界面没有"手填对端地址"这条路，所以"扫不到就没法加"这件事本身也是产品行为。
- 窗口状态（审计 A7，同一晚补的两条实测更正）：Cmd+Q 才写盘、文件存**物理像素**（本机点 ×2，实测 300,200,800,640
  → 文件 `1600×1280 @600,400`；**那个 640 是读回来的、不是我设进去的** —— 那趟设的是 800×600，被抬到 640，
  因为 `src-tauri/tauri.conf.json:28` 主窗声明了 `minHeight: 640` / `minWidth: 360` ⇒ 那是**产品下限**，
  别拿 640 当"我设的那个数"去对量纲）。**恢复会做一次"夹回屏内"**：`Finder → bounds of window of desktop = 0,0,1470,956`，
  i96 存的是 `x=1280`（点 640，右缘 1664 越界）⇒ 重启读到 **446**，与 `1470−1024` 精确吻合；i95（1100 ≤ 1470）
  与另一趟（1317 ≤ 1470）都**一字不差**地恢复。夹取后再重启再读，第 6/14/24/34 秒四个时刻同读数 ⇒ 稳定自洽，不是竞态。
  各实例分文件不互相覆盖：`.window-state-i95.json` 与 `i96` 两份 sha 不同、内容各是各的数。
  仍未证：1× 外接屏 / 多显示器 / Windows(WebView2) 那一腿的真窗口几何。
- 群历史轮 41 条断言 —— 反向：`--round=ghsync-lie`（2026-10-16 需求「新进群的人自动拿到群里的聊天与群任务」里
  **只有第二个真实进程才能证明**的那一半。形状：A 预置成手里有全部四条历史（两条正文 + 一条群任务 + 一条图片卡片），
  B 预置成"刚入群、关于这一群一格历史都没有、连会话行都没有"，唯一的动作是往 B 的 `settings` 写那一枚
  `ghsync:group:<gid> = {"status":"pending"}` —— 那正是 `note_new_membership` 在真入群时写的同一份形状；
  **入群那一帧本身是群主的 IPC 命令，进程外造不出**（这条边界与本文件行 18 那句"跨实例建群那一半仍缺"是同一条），
  而写进标记之后**每一帧都由生产码自己发**：摘要问答（`limit=0`）→ 按"最早→最全→id 定序"挑中 A →
  **第二阶段（2026-10-27 增）判「老成员重连补拉」**：B 同步收口后停机 → A 在它离线期间再发一条群任务 →
  B 重启；它这一步**没有任何 pending 标记**（老成员不会被清扫任务扫到），全靠 Hello 时向 A 问一份摘要发现
  "A 比我全"才写 pending 并补拉 ⇒ 判到那条任务落地、历史正好多一条（幂等）、日志有「重连补拉」、
  收口后标记回到 done。这一格正是用户那句"在线的人自动把任务同步给刚上线的人"；→
  `(seq,id)` 游标分页 → 群密钥解封 → 幂等落库 → 标记收口。判据重心放在**保真**那几格，因为它们恰恰是
  单元层判过、跨进程却第一次有读数的：显示时间必须是 A 当初发那条的时刻（照抄实时接收那句 `now_ms()` 就全变"刚刚"）、
  图片卡片里 A 的本机路径必须被剥掉（带着它 B 会去预览一个本机不存在的路径，而库里那行看着完全正常）、
  群任务那行 `kind=todo` 与载荷里的编号原样、B 的会话行由这次聊天活动建出来但**未读为 0**、
  B 的 `conversation_clocks` 必须被抬到历史之后（否则它自己下一条排到刚同步来的旧消息前面）、
  标记从 pending 收成 done。另有三条"不是 B 自己造出来的"归因：A 日志里有「交出一页」、
  B 日志里有「同步收口」、而 **A 自己没有「收口」那一行**（A 的标记是 done ⇒ 老成员不该被这轮扫到、也不该反着拉）。
  **2026-10-31（审计 A1）加三格**：这一轮一直在 `SELECT ... last_msg, last_ts` 却只断言 `unread===0`，
  而 A1 要判的恰恰是那两个字段 ⇒ 补成"B 那一行的排序键 = 库里真实末条（按 `seq` 现算，口径同
  `db/conversations.rs` 的 `newest_message_for_summary`）自己的 `ts`"、"预览 = 那一行 kind 的人话标签
  （期望值从 `protocol::preview_text` 现解析，不手抄第二份 kind→文案表；TS/Rust 两侧标签另有 DUP-12 那格对账）"、
  以及第二阶段补拉后"排序键挪到那条新落库的真实末条上"（这一格判的是重复补齐不产生错误排序，
  比的是排序键的推进，不再抄一次任务卡片的文案）。
  ★ 反向档**等待用真 id、判据读翻过的 id**（口径照 `--round=groupcrash`）：生产照样搬到位，判据去看那套必然不存在的 id
  ⇒ 红了只可能是「判据读的那一格」，而不是应用没起来。实测两面（本轮自己那一步 14 条，其余 18 条是它复用的基础旅程）：
  正向 `test-results/run-2026-10-16T06-13-46-944Z` ⇒ **本步 14 条全绿**（该步 64s；那一趟整层报 3 条红，
  三条全在基础旅程的文件那一格 `A 侧 file_outbox / send 终态 / 进度`，**与本轮无关且早于本轮** ——
  同形红见 `run-2026-10-15T14-05-11-097Z` 与 `run-2026-10-15T14-31-11-739Z`，本机今天跑任何一轮都会带上它们）；
  反向 `test-results/run-2026-10-16T06-16-45-936Z` ⇒ **本步恰好 5 条红**（presence／保真／显示时间／群任务／卡片那五格，
  它们正是读 `msg_id` 的五格），其余 9 条（三条夹具自查 + 会话行 + 时钟 + 标记 + 两侧日志 + A 不反拉）照绿
  ⇒ 非空转与归因同时成立（那一趟整层 8 条红 = 本步 5 + 上面那 3 条旧账）。
  ⚠️ 两处如实登记的边界：① 这一轮**不判**界面上那条横幅（横幅活在 webview 的 store 里、不落库也不进日志，
  归 Smoke/运行时探针那一层，见本文件顶部说明）；② 起跑靠 B 侧那把 **60 秒一轮**的清扫任务（入群钩子在本轮造不出来），
  所以等待给到 240s、本步实测 64s —— 把等待压小会让红落在时钟上而不是产品上。挂在**发版前**那一层
  `npm run verify:release`（同 gossip3 / gossip-late / 任务轮那一族），日常本地层不收。复跑 `npm run test:e2e:ghsync` /
  `npm run test:e2e:ghsync-selfproof`）。
  ★ 同日加上"每个成员自己点一下"那颗手动按钮之后（`sync_group_history_now`，4.44.1），这一轮**用重编过的
  release 二进制原样重跑过两面**，证明手动那一格没把自动那趟碰坏：正向
  `test-results/run-2026-10-16T10-59-13-611Z` ⇒ 本步 14 条**全绿**、整层 3 条红仍是那三条旧账；
  反向 `test-results/run-2026-10-16T11-01-31-759Z` ⇒ 本步恰好 5 条红、其余照绿。
  ★ 发版前又跑了一对，覆盖的是**要打包那份字节**（`fdc59b1`，4.44.3；这一笔把"群密钥还在路上"那一路
    不再弹"同步未完成"）：正向 `test-results/run-2026-10-16T13-25-09-717Z` ⇒ 本步 14 条 0 红；
  `test-results/run-2026-10-16T13-27-32-204Z` ⇒ 本步恰好 5 条红。两趟整层各 3 条红都是同一族旧账。
  ⚠️ 这一对跑在 `git worktree` 的同一份检出里（本机主工作树当时被另一路在制品占着、编不出干净二进制），
    产物已复制回本仓 `test-results/`；两份 `summary.json` 的 `binary` 那格写的仍是 `/private/tmp/gs-gh/…`
    —— 那是那次检出的路径，不是另一份代码。复跑：在干净检出里 `npm run test:e2e:ghsync`（前置同上）。
  **手动那一格本身在这一层没有判据**（harness 造不出"应用自己执行一次 IPC 命令"那一跳，与本文件前面
  "跨实例建群那一半仍缺"是同一条边界）⇒ 它的证据全在单测与接线判据那两格里，真机五条可观测判据写在上面）

§十六 要的 `screenshots/` 现在真的有了：每轮两张全屏 PNG（链路建立后 / 两端重启后），
`summary.json.shots` 记相对路径、`summary.html` 内嵌图集；判据**只钉「落盘且不是空图」**，
而"不是空图"的口径是 **PNG 结构成立**（签名 + IHDR 宽高 > 0），体积只留一条挡桩文件的下限。
★ 这条口径是**被推翻一次之后改的**：第一版按体积定阈值（200 KiB，本机满屏时 1.77 / 1.93 MB），
桌面接近空白时同一台机器只截出 ~104 KB ⇒ 每一轮 E2E 在起跑前被自己的"先修判据再跑轮"拦停 ——
**红的是判据不是产品**。体积随屏幕内容摆两个数量级，不能当主判据；结构可以。
「界面长什么样对不对」不在判据里 —— 那一半仍按 §12.6 记结构级 / MANUAL。反证：`E2E_NO_CAPTURE=1` ⇒ 默认轮恰好 1 条红。

⚠️ 这里只声明"反向模式按设计会红"，**不声明红几条**。红几条取决于当时翻掉了哪个期望值，
写成常数就是第二个事实源（#64 之前那些「lie 恰好 1/22 报红」的分母，加一条断言后全要重算）。


## P0 地基（1–15）

| # | 验收项 | 等级 | 证据 | 缺口 |
|---|---|---|---|---|
| 1 | 局域网发现（多网卡/虚拟网卡不误判） | SIMULATED | `network/discovery.rs` 15 条用例 | 真实网卡组合无自动化 → Smoke-1 |
| 2 | 好友请求/接受/删除/重加，两端最终一致 | SIMULATED | `friendRequests.test.ts`、`commands/` 相关用例 | **无跨进程一致性证明** → J4 |
| 3 | 在线/离线（断链 ≠ 删节点） | SIMULATED | `mesh/` 全部用例（★ 条数**不抄**：这一格原先手写 79，2026-09-27 现算已变 —— "某目录 N 条用例"这种数没有任何判据管得住，判据 C 只管 E2E 轮次断言数。复跑 `grep -rEc "#\[(tokio::)?test\]" src-tauri/src/mesh`） | 同上 |
| 4 | 双向文本 + `msg_id` 幂等 | **AUTOMATED** | `e2e-multi-instance.mjs` J1（B 侧恰好一条 + `messages.msg_id UNIQUE`） | Windows 腿未跑 |
| 5 | Outbox → Ack，Ack 只代表已持久化 | **AUTOMATED** | J1「A 侧 outbox 被 Ack 清空」+ `cascade_tests` | 反例（DB 错不得 Ack）只有进程内用例 |
| 6 | 离线持久化与自动重发（离线 ≠ 2 分钟失败） | SIMULATED | `db/offline_queue.rs`、`fail_reason_separates_retryable_from_terminal` | 真离线对端的补发未跨进程 → J1n |
| 7 | 网络恢复后不丢不重 | **部分 AUTOMATED** | J1「两端重启后仍只有一条 / outbox 不复活」+ **故障注入** `--fault=poison-part`（接收侧脏 `.part` 前缀 → 第 1 次 attempt 整体校验失败 → outbox 重试补齐，2 连绿） | 只覆盖 LAN 路径 + 优雅重启 + 接收侧脏前缀 + **接收中 SIGKILL（杀进程轮 1 连绿、lie 按设计报红）**+ **对端失联后解冻自愈（冻结轮 lie 按设计报红）**；**「断链」单机无 root 不可自动**（造不出"只断一条链路"，用中继伪造会被 route 优先级绕过 ⇒ 跑出来是假绿）；**重复帧 / 乱序帧要分层读，别当成"没测"**：L2 层 **AUTOMATED** 且点得出真测试（`file_relay.rs duplicate_chunk_is_ignored_not_double_counted`、`network/file.rs chunk_seq_rule_only_rejects_real_gaps`、`group_receive_rejects_gap_but_ignores_duplicate_seq`（**2026-09-29 换过规格**：群侧原来把重复/迟到片当致命，与单聊那份规则不一致 ⇒ 群里经中继扇出送到的重复片会打死整单；现在群侧直接调同一个纯函数 `chunk_seq_decision`。⚠️ 这条用例以前钉的是**测试自己抄的一份镜像**（夹具里重写 `seq != next_seq`），生产侧改坏它照样绿；现已改成调生产函数，另加一条结构判据 `group_chunk_seq_rule_has_exactly_one_home` 钉"不许有第二个家"）、`transport/ble_framing.rs out_of_order_chunks_still_complete` + `duplicate_and_partial_do_not_complete`、`network/file.rs stale_attempt_frames_are_filtered_but_legacy_frames_never_are`）；L5 帧级伪造判为**不可自动**（往对端塞一帧 = 伪造 E2EE 封装与签名，生产码路径不走 ⇒ 假绿）→ A-2 |
| 8 | 已读回执与送达状态 | SIMULATED + 人工 | `storeContract.test.ts` 已读判据、`applyConversationSnapshot` | 移动端群已读「不见了」= #30，**未定位** → Smoke-4 |
| 9 | 失败可见且可重试（重发必须重新加密） | SIMULATED | ★ **这一格点名的证据名字今天已经不在了**：原先写 `resend_reseals_before_enqueue` 等护栏 —— 那条护栏是随 `resend_message`/`cancel_send` 那批"注册了但前端零引用"的命令一起**退役**的（0-A3，`ARCHITECTURE-MAP.html` 那张卡写明"那两条不变量没有丢，改记在 `protocol-invariants.md` §6 例外"）。现在真在跑的同一条不变量是 Rust 用例 **`reseal_with_current_receiver_key_recovers_where_retry_cannot`**（钉的是：接收方换身份后 outbox 里那份旧密文**重发多少次都解不开**、必须由持有明文的发送方用**当前**公钥重封；缺明文或缺公钥时一律 `None` ⇒ **绝不伪造内容**）。复跑：`cargo test --features bluetooth --lib reseal_with_current_receiver`（★ 这条命令的过滤词打空时 `cargo test` 仍会退 0，所以要看它打印的 `1 passed`，别只看退出码） | 见 `protocol-invariants.md` §6 例外（界面上的「重发」= 重发一条新消息，新 `msg_id`）；**"界面重发"这条路径本身没有跨进程判据** |
| 10 | E2EE 身份锚定，未验签不建信任 | SIMULATED | `friend_identity_anchor_has_one_binding_rule`、INV-P21 用例 | 真实冒名建链未跨进程测 |
| 11 | SQLite 持久化 + 重启恢复（含在途队列） | **部分 AUTOMATED** | J1 重启断言 + `migration_tests.rs` 全部用例（★ 条数不抄，原先手写 19 条已变 —— #59/#60/#61 三格都是往这个文件里加断言的；复跑 `grep -cE "#\[(tokio::)?test\]" src-tauri/src/db/migration_tests.rs`）+ `fresh_schema_alone_has_exactly_the_migrated_shape` + **建群崩溃轮**（#121：群只长在 A 的盘上 → 真 `SIGKILL` 发送端（那份「没送到」的重试登记 `pending_group_keys` 是**进程内**的表，必然被抹掉）→ 再起两端 ⇒ B 必须**自己**学到这个群、成员恰好 2 位、密钥与 A 那份逐字节相同、且不凭空多出会话行） | 迁移**中途失败**不可恢复 → J7 |
| 12 | 图片/文件消息（多选并发不丢件） | **部分 AUTOMATED** | J2 已 **4 连绿**（另：脏前缀注入轮 **2 连绿** + `--fault=poison-part-lie` 反向按设计报红）（1 MB：只有 rename 后出现最终名 + 字节数 + sha256 + 发送侧 `sent → done`（必须等对端 `FileCompleteAck`）+ 接收侧 `done` + 无 `<tid>.part` 残留 + `file_outbox` 收尾删除） | 只覆盖单文件；**尺寸阶梯已按形状进本地层**（1 KB 单片 / 10 MB 多片带零头，各跑整趟默认轮、实测全绿，10 MB 整轮 11.2s；10 KB 与 1 KB 同形状由前者代表，100 MB 及以上不进本地层、由杀进程轮 100 MB 代偿）⇒ A-3 只剩**错 size** 一格**同日已补齐**（两层各一条：写盘**之前**的 chunk 级上限 `chunk_exceeds_declared` —— 恰好填满=放行 / 超一字节=拒 / 已收满再来片=拒 / size=0 不写字；加上收尾层原本就有的"字节数与声明不符 ⇒ 不算成功"。⚠️ 这条判据以前内联在吃 `AppState` 的 `write_chunk` 里所以一直没测试，见路线图 L-C 那格的 ⚠️）（⚠️ 这句以前连着写"并发未做"，与本行末尾自相矛盾 —— 并发多文件已由注入⑤覆盖，只是那条时序是"同 peer 串行 flush"）。**「目标目录变化」的另一半已做**：整个目录被删走 ⇒ 接收句柄挂在被 unlink 的 inode 上、写入与 fsync 照旧成功 ⇒ **只剩最后一次 rename 能发现成品无处安放**，由 L2 `network/file.rs::rotted_receive_directory_finishes_failed_never_done` 钉住（判据：必须 Err + 台账只能 `failed` 且不带路径 + 不许出现成品文件；已用"把 rename 失败吞掉就算成功"变异证明会报红）。它与本行末尾那条注入⑧不是重复 —— ⑧ 是目录仍在但不可写（`EACCES`、两个真实进程），这条是目录消失（`ENOENT`、生产单聊收尾函数）。**已做**：接收端写不进去（磁盘轮 1 连绿、lie 按设计报红 ⇒ 队列 5 次内 GiveUp、台账非 done、盘上零残留）；⚠️ 但**接收方自己完全无感**（offer 期只记日志、不写库不发事件）→ A-10。**已做**：收到一半才收尾失败（改口轮 lie 按设计报红 ⇒ .part 必须真被续写过、A 侧终态明确、attempts ≤ 5、接收侧台账不假 done）；★ 同一轮实测照出 **A-12** 并已修（修前实测 `A {status:gone, aT:done} / B=failed / .part=整份 / final 不存在`）：判据改成**字节数够 ≠ 收完、也 ≠ 进度**，那份没有成品的 `.part` 不再被报成 `received = size`（一个帧承载两个含义是这一格的病根）⇒ 发送侧只能落到 `failed`，交叉自洽那条已按原口径加回断言，另加一条防它变成永远为真的空转判据。**已做**：入队后源文件被改小（改小轮 3 连绿、lie 按设计报红 ⇒ offer 按截断后的真 size、落地字节+hash 与新源一致、两侧同 done、盘上只留终名那一份）；⚠️ 同一轮照出**发送侧的 size 没人更正**（实测 A 气泡/台账仍写入队时那份、B 写真实那份）→ A-11，**已于 5.0.31 修复**（A 气泡/台账按实发字节回填；`src-shrunk` 26/26 ×2 并补两条断言）。**已做**：连续多文件 + 其中两单同名（多文件轮 lie 按设计报红 ⇒ 三单各自 done、同名落成两个不同路径、落地内容多重集合 == 源内容多重集合、无 `.part`）；✅ 两个 offer 都在任一次 rename 之前到达的交错已于 2026-10-19 用**三实例**补上（multi-file 第二步：两个发送者同时发同名文件给一个接收者 ⇒ 两单各自 done、落地两个不同路径、内容多重集合等于两源、无 `.part`）；同 peer 串行那一半仍由原步骤判着 |
| 13 | 通知（尊重开关、失败可观察） | MANUAL-HARDWARE | — | 见 Smoke-3 |
| 14 | Win/mac/Android 三端构建与基本稳定 | **AUTOMATED**（构建层） | `verify.yml` 3 job（现算 `python3 -c` 读 `jobs:` 的顶层键 ⇒ `frontend` / `rust` / `android`）+ `build*.yml` **条数不抄**（★ 这里原先写"三个"，#36 那档内置 WebView2 落地后已多一条；复跑 `ls .github/workflows/` ⇒ 除 `verify.yml` 之外都算出包路径，**其中 `build-windows-webview2.yml` 只挂手动触发 ⇒ 它不在"自动"里，别把它算成绿**） | 构建≠运行；**三端都没跑过应用实例**；手动那档从未被点过（#36 剩的那半） |
| 15 | 两台以上真实设备联调 | MANUAL-HARDWARE | 用户真机自测 | 同机双实例已跑绿 **J1 文本 + J2 文件 + 两格故障注入**（默认轮 5 连绿；脏前缀轮 2 连绿；续传轮 1 连绿；`--negative`、`--fault=poison-part-lie`、`--fault=resume-prefix-lie` 三个反向模式都按设计报红），真机仍要人 → Smoke-5 |

## P0 mesh 本体（16–22）

| # | 验收项 | 等级 | 证据 | 缺口 |
|---|---|---|---|---|
| 16 | 多路径 + 单条有序字节流钉住单链路 | SIMULATED | `transport.rs` 95 条用例含 `both_sides_agree_on_the_same_link_budget` | 真实断链切换未跨进程 → A-2 |
| 17 | 中继转发 + 授权真的管到数据面 | SIMULATED | `commands/relay.rs` 8 条 + `relay_wiring_tests` | token **值**不得入日志/事件：有源码护栏，**无日志级断言** → A-2 |
| 18 | 群聊/群文件/群任务/@提及 | 群聊文本族 **AUTOMATED**（2026-09-26 起）+ 多跳转发与晚到补递族 **AUTOMATED**（2026-09-27 起：`--round=gossip3` / `--round=gossip-late`，都挂在发版前那一层）+ **群任务族与 @ 存储侧 AUTOMATED**（2026-09-27 起：任务轮 + 群聊轮那条 @ 正文）/ 其余 SIMULATED | `todos.test.ts` 22、`group_files` 相关；**群聊轮**（条数只写在本文件顶部「轮次账」；两个真实进程：两端预置群 → A 排「正文/撤回/第二条正文/**一句 @**/**一条只带身份号**/**一条旧形状不带该键**」→ 对端上线后由 `flush_group_outbox` 补发 → 判「各只落一行 + 明文真解得开 + 落的是群会话 + **@ 那串字节在对方库里逐字等于原文、既没被换成「@你」也没被规范化成 device id** + GroupAck 把队列清成 0 + 撤回物化 `kind=recalled` 且不删行 + @ 名单跨进程送达（带名单那条在对端解出 `mentions=1`、没带键那条解出 `none` 而不是 0）+ **落点同一条管道各钉一次（#122 第二段：名单+落点都带那条解出 `targets=1`；只带名单没有落点那条解出 `targets=none` = 今天线上老对端的原样形状，必须停在"不知道"而不是"空落点"；外加一条夹具自查让红能归因）**+ 群消息一条都不许串进 1:1」；反向 `--round=group-lie` 只翻判据读的 id ⇒ 9 条红、其余与 id 无关的保持绿） | ⚠️ 这一轮证明的是**接收侧的跨实例收敛**，不证明"发送内核自己怎么组信封"（群 payload 不做 re-seal（`network/transport/outbox_flush.rs`：`flush_outbox` 每条补发前调 `reseal_for_send`，`flush_group_outbox` 不调），所以信封由 harness 自制）。仍**无自动化**：群文件端到端（只有 `group_files` 单元判据）、公告跨实例、群已读回执点亮，以及「@你」在**真界面上长什么样**（库里存真实昵称已钉住，替换发生在渲染层）—— 这句今天**改准成两半**：**浏览器内那一半已判**（探针第三段：同一句 @ 在「我」的视角换成 i18n 那个自我标签且 `.mention-token--self` 恰好一个、对端视角仍是名字原文）；**真 WKWebView / WebView2 那一半仍未判** ⇒ 仍归 Smoke-11 人工，不许写成"全验过"。**三个实例的群收敛（gossip 多跳）已于同日 #75 补上**（`--round=gossip3`，跑在 `npm run verify:release` 发版前那一层；判的是"A 从没直发给 C ⇒ C 靠中间人扇出收敛"，⚠️ 它**不**判"晚到的成员能不能补到"——那一格已由同日 #77 的 `--round=gossip-late` 补上）。**同日 #103 也结掉**：「有人@我」那枚红点不再按昵称判 —— 群聊明文新增三态字段 `mentions`（被 @ 者的设备 id），自动化判据在三层：单元（`messages.test.ts` 改名后仍亮 / 同名两人不再一起亮 / 缺键才兜底 / 空名单不兜底 / @所有人 与 id 互不干扰 等 8 条 + `protocol.rs` 编解码三态）、护栏（4 条注入用例 `--only=mention-identity`）、**跨进程**（群聊轮那两条：对端自己日志里 `mentions=1` 与 `mentions=none` 各一行）。⚠️ 两句边界：① 改的是**判定**，正文里那串 `@名字` 一个字节没动 ⇒ 上面"逐字等于原文、也没被规范化成 device id"那条判据依然成立（新名单是**旁边**一个独立字段）；② 跨进程那一腿判到的是**线级送达**（名单确实穿过加密到达对端进程），**不是那枚红点** —— 未读提醒由 `mention_receipts` 持久化，打开会话清除，重启恢复；徽标本身不重放历史。**这一环 09-27 深夜补上了它的最后一半**：
运行时探针第四段判的是「store 说亮了 ⇒ 界面上真看得见、整行的 accessible name 里真有那句@我」，
同一段还带三态全清的反向对照与「单聊不许出现任务数」那条 ⇒ #117 剩下的只有**真 WKWebView / WebView2**
那一层（仍归 Smoke-11 人工，别读成已收口）。，人工补一格：群里放两个同名成员，@ 其中一个，另一个不该亮 —— ⚠️ **这一格今天只对「红点」成立**：#103 改的是**判定层**（`messageMentionsMe` 走 `mention_ids`）。**呈现层是另一件事**：高亮与「@你」标签仍按我自己的昵称匹配正文里那串名字（`useMentionContext.ts:36-39` 的输入就是 `device.nickname`），而 id 是一份**名单**、定位不到「正文里哪一段 @ 是谁」⇒ 这一半已于 2026-09-28 落地为**带落点的提及**（协议新增 `mention_targets`：`{id, name, n}`，`n` = 该昵称在正文里第几次以 `@昵称` 出现；刻意不用字符偏移 —— Rust 按字节、JS 按 UTF-16，偏移跨语言传必错）⇒ **同名两人的高亮现在按身份判**，两边各自独立可测（`linkify.test.ts` 三条用例 + Rust 侧 `build_mention_targets` 三条 + 那条多段接缝判据把「发送侧算落点 → emit → 气泡收下」三段钉住）。⚠️ **边界（2026-09-28 拆成两半，别再合着写）**：名单 `mention_ids` 仍**不写进消息行**，但未读提醒会写入 `mention_receipts`（重启恢复，打开即清，不重放历史）；
而**落点 `mention_targets` 已经落库**（`messages.mention_targets`，迁移 v10→v11，可空、无回填）⇒
"重启后读历史又退回按昵称判"这半句**已经不成立**，现在成立的是"老行没有那一列的值 = 不知道 ⇒ 仍按昵称兜底"。
所以这一格要按层记成「当次投递：机器已判 / **重启后的历史：机器已判（库里读回来，单元层三条具名用例）** /
重启后**界面上真的按库里那份标**：仍无端到端判据 / 真 WebView：Smoke-11」，别一次记成「全过」。 ★ **2026-09-28 这两行各补一格（都在本行范围内）**：① 群里发完「显示两条自己发的」根因是**内存里同一个 msg_id 被插了第二份** —— 一条真实记录有两条到达路径（后端为跨窗口同步加的自 emit、以及 `invoke` 的返回值），而那次「乐观占位→真实记录」的替换原来是**按位置**做的。判据收在 `messages.test.ts` 的 `replaceOptimistic` 那几条 + `designGuards.test.ts` ㉑（形状锁，带「坏形状必须被抓到」的对照）；等级仍是 SIMULATED —— **真机上还出现两条与否只有他能判**（已发验证请求）。
② 群文件一次投递失败的**终态**不再停在「发送中」：能补发的回 pending（下次心跳/重连自己走）、永远给不了货的记 failed、用户取消记 cancelled；判据在 `commands/group_file_dispatch_tests`（含一条内存 SQLite 上「sending 对补发查询不可见、回到 pending 后可见」的行为断言）。⚠️ **「离线成员先 pending、重连后自己补上」这一格没有任何跨进程判据** ⇒ 仍归本行人工，别读成已验。
③ 2026-10-23（取消/撤回全链路第 1 批）：**用户主动取消**成为第二个不可降级终态（INV-P26 新增那一格）—— 台账有 `cancel_terminal` 墓碑列（迁移 v11→v12），晚到的进度/attempt/done 写都改不动已取消的行；自动判死（超时/重试耗尽）**不**盖墓碑，续传照旧能救回来。机器已判：墓碑挡住晚到写（正）与自动判死仍可复活（反）、已 `done` 的行不被盖成已取消、抢占队列行的回报失真（快照竞态）、取消优先于重试预算、取消槽位只有一个家 —— 8 条具名用例 + 5 条变异用例（`verify-guards --only terminal-state`）。⚠️ **仍未有跨进程判据的两格**（归本行人工，别读成已验）：① 真机上取消一条**在途**发送，对面是否真的停止收字节（协议里没有 Cancel 帧，那是第 3 批 B3 的事 —— 今天取消只保证**本机**不再重发、界面不再自己活过来）；② 取消后**重启**这一单仍显示「已取消」且传输面板不再把它列进进行中。
④ 同日第 2 批（B2）把同一口径推到**群文件的按成员台账**：取消一条群文件 ⇒ 未到终态的成员全部落 `cancelled`（`completed`/`failed` 各说各的事，一行都不动），并且三处复活入口（离线补发查询 / 重建接收会话的复位 / stale-sending 清扫）都看不见这些行，投递入口还在**拿并发闸许可之前**先看一道闸门。机器已判：6 条具名用例 + 6 条变异用例（含那条位置判据的 `if false` 短路反控）。⚠️ **本行新增的人工两格**：③ 群里 3 个成员、1 个离线时取消，之后让那个离线成员上线 —— 他**不该**再收到这份文件（跨进程才证得到，harness 里没有这一轮）；④ 已收完的成员那一格必须仍是「已收到」，摘要那句要从「M 人待上线」变成「K 人已取消」，界面上真长什么样只有他能判。⑤ 同日第 3 批（接收侧本地取消 B3a + 统一任务中心 T1）：**接收未完成**的行也取消得动 —— 本机停掉接收器、删掉那份 `.part` 前缀、台账落 `cancelled`（内容台账记一条 `cancelled` 失败原因，`policy` 那格判据钉住「已取消不再自动重取」）。同时把散在四处的进度并成一张任务表（文件收发 / 按 cid 取内容 / 消息补发 / 群历史），**只列未完成**、`sent`（字节已写出、等对方回执）算还在等并且可取消，卡住那行说得出稳定短码与能点的动作。机器已判：`taskCenter.test.ts` 13 条 + `pillAnchor.test.ts` 6 条（拖到四角与点按的分界、越界夹回）、`i18n/index.test.ts` 新增那条「查表出来的 key 两册都有」（现读 92 个 key、下限 60、摘掉一条文案做过一次变异实测会红）。⚠️ **本行仍欠的人工两格**：其一，真机上两台设备之间取消一条正在接收的文件 —— `FileCancel` 帧已经落地（`CONTENT_FEATURE_FILE_CANCEL` 门控；发送方取消也发、接收方取消也发；对端取消与用户取消共用 `apply_local_cancel` 一个收尾家），但「对面真的停了」**还没有跨进程判据**（单测与形状判据只证明帧发得出、臂接得住、优先级压得过）；其二，药丸拖到四个角的跟手与吸附**只到浏览器输入管线那一层**（复跑：`node scripts/check-ui-runtime.mjs --only=opscenter`，18 条，含 `cdp.drag()` 那件新量具零件、一发对角反向对照与两次可逆单点变异）；WKWebView / WebView2 里的手感仍属 Smoke-11 那一格的人工范围。
 |
| 19 | 删除一致性（不留幽灵数据） | SIMULATED | `db/cascade_tests.rs` 14 条 | 跨窗口/重启后的残留未测 → J7 |
| 20 | 蓝牙近场加入（预算同口径、大帧不静默丢） | SIMULATED + MANUAL-HARDWARE | `check-ble-constants.mjs`、`ble_framing` 10 条 | **真实 BLE 无硬件不可自动化** → Smoke-2 |
| 21 | 跨版本优雅降级（INV-P24） | SIMULATED | `unknown_wire_frame_is_tolerated_after_auth`、`messageKinds.test.ts` | 「新旧安装包互发」= MANUAL-HARDWARE → Smoke-6 |
| 22 | 大文件进行时聊天/控制帧不被饿死 | SIMULATED | P3 字节封顶用例、优先级队列用例 | 真并发下的时序无跨进程证明 → A-3 |

## 消息呈现族（23–23）

| # | 验收项 | 等级 | 证据 | 缺口 |
|---|---|---|---|---|
| 23 | 表情回应（群 + 1:1，同一表情多人聚合、能看谁点的与谁最后追加） | **部分 AUTOMATED** | 跨实例：`--round=dmreaction`（B 侧恰好落一条 + `kind` 仍是 `reaction` + 会话 `last_msg`/`last_ts` 一字未动 + A 侧队列由对端 Ack 回收）与群聊轮 `--round=group` 那条 reaction 族；折叠与聚合：`utils/reactions.test.ts`（LWW 折叠、按 `(seq,msg_id)` 排、`ROSTER_VISIBLE` 折 +N）；线上形状：`protocol_tests.rs`（载荷校验、门控位图、"群侧不许被 1:1 门控污染"）；接线：`dmReaction.test.ts` | 四格明写未自动化：① **「折叠成一枚胶囊 + 谁最后追加」是渲染层**，DB 里没有那一格 ⇒ 只有 TS 用例与运行时探针级证据；② **1:1 发送侧门控** harness 判不到（`dm_allowed_by_features` 在 `send_message` 里面，进程外没有"让应用执行一条命令"的入口）⇒ 只有源码护栏 + 单元用例；③ **真机观感**（名单浮层位置、「+N」可读性、移动端 450ms 长按）= MANUAL，本机锁屏未跑 → Smoke-11；④ **输入框那一支的两个浮层都没走 Teleport**（`MessageComposer` 挂的 `<EmojiPicker>` 不传 `placement` ⇒ 默认往上长 `absolute bottom-full`；输入 @ 那张候选列表同理 `absolute bottom-full max-h-44`），两块都留在输入框卡片里面。静态能算的是：表情面板本体固定 300px 高 + 8px 间距 ⇒ 要按钮上方约 310px，@ 候选列表约 184px。**静态算不到的是「键盘在不在」**：表情面板一打开就把焦点从编辑区移进自己的网格里（`EmojiPicker` 那份 `restoreFocusTo` + 首个格子），软键盘通常随之收起 ⇒ 它更可能是安全的；而 @ 候选列表开着的时候键盘**一定还在** ⇒ 真正该量的是它那 184px。但「焦点离开输入框 ⇒ IME 收起」是设备行为，本机（桌面 headless）判不了。★ **2026-10-10 把这一格欠的那一半补上了**：运行时探针新增一段 `--only=inputpanel`（20 条）， **第一次把 `MessageComposer` 挂进真实布局壳**（卡片压到视口底部）量这两张「往上长」的面板 —— 表情面板：真点击之后挂在卡片里面（不是单独挂的那一份）、整个在视口内、底边落在按钮顶边之上、 中心那一点归它自己接、外加两次可逆单点变异（① 把输入框卡片本身改成 `overflow:hidden` ⇒ 中间层裁切必须被报出来 **而此时 `inViewport` 仍为真** ⇒ 证明裁切那条不是视口那条的别名；② 把面板整块推到视口外 ⇒ `inViewport` 翻假）； @ 候选列表：必须**真输入一个 @** 才浮出（换一个普通字符就必须不出现，这是反空转）、在卡片上方且在视口内、 方向键 + 回车真选中（编辑器里落下带 `data-mention-id` 的 token）、再按回车把这条发出去且**载荷里带 `mentionIds`** （DOM 上只有 token，名单在载荷里 ⇒ 夹具为此补了 `onSend`）、发完输入框清空且列表不残留。 复跑：`node scripts/check-ui-runtime.mjs --only=inputpanel`；整段两台引擎各 212/212（CfT 153 / Brave 155，现跑）。 ⇒ 这一格里**仍然归本行人工**的只剩一句：软键盘在不在、那 184px 会不会被键盘顶掉（设备行为，桌面 headless 判不了） → Smoke-11（人工要验的那张仍是 @ 候选列表）。★ 2026-11-09（5.20.8）：**输入卡与键盘之间多出安全区的空隙**已修（Android resize 后补量恒 0、键盘弹起只留 8px），真机复测仍归本行。 |

## 组合面对账（总任务 §七-4 点名的那 14 条：A+B，而不是"A 绿 + B 绿"）

口径：每行只写**判据在哪个具名入口、哪一层、进不进远端 CI**，不写条数（条数由该入口自己打印）。
列里的名字**只写仓里真存在的东西**，并且分两种标法：`单元真名：`= 带 `#[test]` 的用例、`护栏「」`= `scripts/verify-guards.py` 里的用例名。
⚠️ 这一版是分两种写完之后**回查过**的：第一次落笔时我把一份"按关键词 grep 出来的函数名清单"当成了测试名单，于是 `retry_incomplete_content`、`reseal_for_send`、`mark_peer_keys_verified` 这类**生产函数**、甚至 `peer_offline_after_tail` 这种**grep 不到的名字**都混进了"判据"那一列 —— 回查（读每个名字上方的属性行）抓到 9 个，全部改掉。

| 组合 | 判据在哪（具名） | 层 | 进远端 CI？ | 状态 |
|---|---|---|---|---|
| 聊天 + 文件 / 大文件 + 普通消息 | ⚠️ **2026-09-29 就地改直**：这一格原来写"传完文件后同一对进程继续发文本并判落库"，**而那句话在代码里不存在**。默认轮真判的是这份传输本身：B 侧字节数与发送端一致、B 侧 sha256 与源文件一致（INV-P17 分片可验证）、A 侧 `file_outbox` 行被收尾删除、A 侧 send 记录终态是 done（不是「写完 socket」的 sent）、B 侧同一条传输只记一次、接收目录无 `.part` 与改名副本残留，再加 L-B 那一步的重启幂等。复跑：`grep -oE 'check\("[^"]*"' scripts/e2e-multi-instance.mjs` 逐条读名字，含「文本 / 普通消息 / 续发」的默认轮判据一条也没有。档位两步 `--size=0.001` 与 `--size=10` 是真的 | **2026-09-29 补齐**：续发轮 `--round=posttext` 判的就是这句话（J2 收尾之后往 A 的 outbox 塞一条普通文本 ⇒ B 侧恰好落一条、明文解得回来、A 侧 outbox 由对端 Ack 删除、状态前进过 sending、刚完成那份终态仍是 `done`）；反向档 `posttext-lie` 该红几条**由 `npm run selfproof:check` 现打印**（基线那一格是契约，手抄迟早变假 —— J6 加进来之后它已经在等一次重新挣得）。默认轮本身仍只判传输与重启幂等（那句话以前是许愿，已删） | 本地 E2E 层（默认轮判传输；续发轮判"传完之后"） | ❌（远端 verify 只跑 frontend / rust / android 三组） | AUTOMATED-LOCAL（含 600MB 档实测一次，见下方那一格） |
| 聊天 + 群聊 | 群聊轮 `--round=group` 里那条"群消息一条都不许串进 1:1" | 本地 E2E 层 | ❌ | AUTOMATED-LOCAL |
| 文件 + 群聊 | 单元真名：`group_file_keys_distinct_across_transfers`、`group_file_recipient_states_persist`、`list_group_files_scoped_and_newest_first`、`group_file_progress_averages_online_members`（离线成员不摊进进度）＋ **跨实例那一半 2026-09-29 起有判据**：`--round=gfile`（A 只把货备在自己盘上，B 上线后由生产 `flush_pending_group_files` 投完，判到 B 落盘那份的 sha256 等于源；条数见下方轮次账） | 单元 + 双实例轮次 | ✅ rust job（单元）/ 本地专项层（轮次，远端不跑） | AUTOMATED |
| 文件 + 消息（同一条链路混排） | `bulk_messages_are_only_large_chunks`、`frame_roundtrip_large_payload`、`roundtrip_across_sizes_and_mtus` | 单元 | ✅ | AUTOMATED |
| 文件 + reconnect（断链不误杀其它传输，P1） | 护栏「断链清理必须在确认这个 peer 真的一条链路都不剩之后」「接收器回收必须走判据与摘表同一次持锁的 take_*」；单元真名：`stalled_receiver_is_reclaimed_only_after_the_idle_window` | 护栏 + 单元 | 单元 ✅；护栏在本地/全量层 | AUTOMATED |
| 文件 + sync（乱序/重复分片、断点续传） | 单元真名：`large_gossip_payload_downgrades_to_low`、`worth_replaying_requires_ttl_to_survive_one_more_hop`；护栏「中继收文件的哈希必须对组装后的明文算」「幂等 accept 时必须重置段号」「重复 FileDone 的『本机没这份文件』出口不许退回静默」 | 护栏 + 单元 | 同上 | AUTOMATED |
| task + group | 群任务轮 `--round=task`（反证 `--round=task-lie`）；Rust：`todo_commands_log_identity_only_after_the_send_succeeded`、`tasks_window_uses_one_fixed_label_cross_checked_with_frontend`；渲染侧＝运行时探针任务段；★ 同日新增的两格（任务**类型**、需求**认领**）今天**只到单元层** —— 窄档三次单点变异各红对应那一条断言（归档 961 / 还原 988、995、认领 999、1029），类型表另有一条跨语言守卫（表体与缺省值，含两条阳性对照）。**跨实例这一格没判**：任务轮的载荷字段对齐没带 `category`，认领那条窄档也没穿过两个真进程；角标在列表里读不读得出来、认领按钮落在哪儿属真机观感，同样没判 ⇒ 这两格不许读成已覆盖 | 本地 E2E + 单元 + 浏览器内 | 单元 ✅ | AUTOMATED-LOCAL |
| notification + unread | 徽标渲染＝运行时探针的会话行段（`npm run test:ui-runtime`）；**真系统通知与点击跳转＝Smoke-3，人工** | 浏览器内 / 人工 | 探针在本地层 | SIMULATED（最后一公里人工） |
| identity + friend（换身份不污染旧关系） | ⚠️ **2026-09-29 就地改直：上一版把这一格判成"强度只是护栏级的"，是低估**。按 §四-A 逐条对上、每条都当场读过名字上方的属性行（`#[test]` / `#[tokio::test]`）：唯一性与形状 `generated_id_keeps_the_one_prefix_and_length`、`empty_attributes_still_yield_valid_distinct_ids`；**指纹碰撞那次真机事故的正向回归** `identical_attributes_still_produce_different_ids`（属性逐字相同的两台连导两百次不许撞）；历史前缀就地迁移 `legacy_dev_prefix_is_stripped_exactly_once`；身份变化不污染旧关系 `identity_merge_never_overwrites_existing_keys`、`forget_identity_clears_keys_but_keeps_the_connection`、`removing_a_friend_also_drops_the_in_memory_identity_binding`、`friend_identity_anchor_has_one_binding_rule`；旧身份不许被复用或伪造 `hello_auth_accepts_bound_identity`、`hello_auth_rejects_forged_sig_with_victim_pubkey`、`announce_rejects_forged_signature_with_victim_pubkey`、`negotiation_fails_closed_when_identity_does_not_match`、`update_friend_pubkeys_never_overwrites_a_bound_key`、`gossip_trust_for_known_friend_never_tofus`、`new_peer_entry_respects_friend_key_anchor`；旧会话与旧记录不被身份同步删掉 `existing_conversation_survives_group_relation_sync`、`migration_preserves_identity_data`、`clear_all_data_sql_deletes_and_preserves`（清空业务数据后 device_id 与好友仍在）；昵称后缀 `default_nickname_is_deterministic_and_looks_right`、`different_devices_get_different_suffixes`。护栏两条也核到过：「身份锚点的打标点必须留在 handle_message 的 Hello 分支」「打标必须排在 upsert_peer 之后」（形状是 `name=`，不是 `Case("…`）。`acceptable_friend_keys` / `mark_peer_keys_verified` 仍是**生产函数**、没有以自己名字命名的行为用例，那句保留。⚠️ §四-A 另有**三条今天不成立**，别读成"已覆盖"：①「用户自定义 3 位后缀」全仓只命中 `device.rs` 里那句长度注释（复跑 `grep -rn 自定义.*后缀 --include='*.rs' --include='*.ts' --include='*.vue' .`，只有一行）⇒ **没有实现入口**，属"计划中的扩展点"；②「初始化时**重新生成**」与代码里的要求恰好相反（`state.rs` 那段：只认已持久化的值、没有才生成一次），而"重启不再派生"这一分支没有以自己名字存在的用例，现有覆盖只到 settings 读写与迁移不丢；③「同 ID 不同密钥 ⇒ 提示换新 ID」= ADR-0021 切片 2 **未实现**（`state.rs` 那段注释自己写着）⇒ 已经撞上号的两台今天没有自愈路径 | 单元 + 护栏 | 单元 ✅（rust job）；护栏在本地/全量层，远端不跑 | **AUTOMATED（单元级，比上一版记的强）**；跨实例那一半仍缺 —— harness 认得的轮次（`grep -oE 'ROUND === "[a-z0-9-]+"' scripts/e2e-multi-instance.mjs` 现取）里没有 identity / friend 轮 |
| Bluetooth + LAN | `ble_only_link_must_not_start_a_hopeless_large_file`、`ble_start_does_not_block_on_the_peripheral_state_wait`；**真机 BLE 收发＝Smoke-2，人工**（同机 peripheral 的广播不会回喂本机 central，实测） | 单元 + 人工 | ✅（本地层那份二进制也带 `--features bluetooth`，见 `scripts/verify.mjs` 里 build 那一步） | SIMULATED |
| LAN + 中继/routed | `unhealthy_lan_does_not_block_healthy_routed`、`route_order_plus_send_delivers_on_healthy_link_after_lan_degraded`；跨实例关局域网轮 `--round=lanoff`（反证 `lanoff-lie`） | 单元 + 本地 E2E | 单元 ✅ | AUTOMATED-LOCAL；"断一条链路看谁接管"已判为**单机不可自动**（routed 与 LAN 共用同一个 TCP 监听口） |
| 多连接 + 大文件（队列内存封顶，P3） | 护栏「链路队列必须按字节封顶：折算槽数不许被换成常量深度」「链路队列的字节预算必须真的参与折算」；`inflight_cap_blocks_state_flood`、`never_awaits_while_holding_the_links_lock` | 护栏 + 单元 | 单元 ✅ | AUTOMATED |
| 大文件 + 群同步（§三 点名的 600MB+ 那一格） | **旅程轮现跑的档位只有 `--size=0.001` 与 `--size=10`**（复跑 `grep -n -- '--size=' scripts/verify.mjs`）；**100 MB 那一档在自动化里是有的，但只出现在三个故障窗口轮**（`E2E_KILL_MB` / `E2E_SENDKILL_MB` / `E2E_STALL_MB` 默认都是 100 ⇒ 接收中被杀 / 发送中被杀 / 字节在飞时冻住对端），而**这三条都不判"传完之后聊天与群同步照常"**；形状最近的判据是 `group_rows_survive_the_link_flap_window_that_kills_single_chats` 与群密钥重递那一族 | 本地 E2E（故障轮）+ 单元 | 单元 ✅ | **2026-09-29 就地改直（群同步那一半已落地）**：续发轮的 J4 在 J2（文件）与 J3（1:1 续发文本）都收尾之后才往 A 的 `group_outbox` 排一条群消息 ⇒ 判到 B 侧那个群会话恰好落一条 + 明文解得回来 + 那一行的 `conv_id` 就是群会话 + A 侧队列行被送达回收；600 MB 档按**含 J4、但还没有 J5 的那一版**整跑复证过（复跑 `E2E_FILE_MB=600 npm run test:e2e:posttext` ⇒ **今天这一整轮已在 600 MB 档重跑过一遍并全绿**，条数与每步用时都由那一轮自己打印、这里不抄；口径变化要说清：更早那一趟只有 28 条，缺的正是后来加的 J5 那六条「快速连续发送」⇒ 那六条现在也在这个档位上过了一次）。⇒ 旧那句"没有任何自动化层"里挂在下面的**时长理由就此撤回**：600 MB 这一档跑得完，缺的从来是判据不是时间。⚠️ **「跨实例建群」那一半：2026-09-29 补上了一格，但不是整格**。续发轮新增的 J6 判的是「600 MB 传完之后**新建**的群也要能送达」——坏状态用磁盘可表达的等价形式造（群只长在 A 的盘上、B 一无所知），判到 B 重启后认得这个群、成员数对、群密钥逐字节相同、会话行不多不少。而 `create_group` / `distribute_group_key` 本身是 Tauri IPC 命令，harness 从进程外写不出那条密钥分发帧 ⇒ **「群主在传完大文件的同时正常建群、密钥随生产路径分发」那一半仍属真机 / 第二设备层**，不许记成已覆盖。另：J6 加进来之后 600 MB 档在 2026-09-29 那一趟**含 J6 整轮重跑并全绿**（现读那一轮的结论行「✅ 多实例 E2E 全绿（39 条断言）」、裸退码 0，J6 那五条都在里面，含「前置成立：B 上线前对这个群零行可知」这条对照物）⇒ 这一格不再挂着「等跑完」那句话。反向档 `posttext-selfproof` 的契约同批重新挣得：`--only=posttext-selfproof --sync` 报「总数 34→39、红 6→10」，而**单档重跑第二次仍是 10/39** ⇒ 这个红数是可重复观测，之前那句「单次采样、重复性未证」按实测撤销。 |
| A + B + C（文件在途 + 群同步 + 进程被杀） | `--round=groupcrash`（群只长在发送端盘上 → SIGKILL → 再起两端：对端自己学到这个群、密钥逐字节相同、不多出会话行）+ 反证 `groupcrash-lie` | 本地 E2E 层 | ❌ | AUTOMATED-LOCAL |

**600MB 那一档今天真量了一次（2026-09-29，一次性证据、不接进任何门禁层）**：复跑
`E2E_FILE_MB=600 node scripts/e2e-multi-instance.mjs` ⇒ 退码 0，条数与每步用时由脚本自己打印（结论行形如「✅ 多实例 E2E 全绿（N 条断言）」）。
这一档判到的是**传输本身与重启幂等**：B 侧字节数与 sha256 都等于源、双端终态 `done`（不是"写完 socket"的 sent）、
A 侧 `file_outbox` 行被收尾删除、同一条传输只记一次、接收目录无 `.part` 与改名副本、重启后不复活已 Ack 的行。
⚠️ 它**没有**判"传完之后普通消息 / 建群 / 群同步照常"—— 上面第一行原来写着那条，实测之下那句话在代码里不存在，已就地改直。
⇒ 于是 §三 点名这一格的结论换成一个更准的形状：**缺的不是把档位从 10MB 提到 600MB（那一换挡几乎不花时间），
缺的是"传完之后同一对进程续发一条普通消息并判落库"这条判据本身**（任何尺寸都没有）。
旧的"600MB 以上因为时长所以不做"那句理由就此撤回：600MB 那一趟整轮跑完的时长远低于门禁里任何一层
（要引用就现读那一趟自己打印的行，别抄进本文档）。
⇒ **当天稍后这一格就按这个结论补上了**：`--round=posttext` 落地，并当场在 600MB 档跑过一遍
（复跑 `E2E_FILE_MB=600 node scripts/e2e-multi-instance.mjs --round=posttext` ⇒ 退码 0）
⇒ 「600MB 传完之后普通消息 / 文件消息 / **群同步**照常」这一半不再靠推断（群同步那一半由同一轮的 J4 兜住，档位复证见上一行）。⚠️ **仍缺的那一半换成更准的一句**：
群聊**创建**在 600MB 档没有判据 —— 原因不是时长也不是档位，是 `create_group` 与 `distribute_group_key` 是 Tauri IPC 命令，harness 从进程外写不出那一条群密钥分发帧（与本节第一行末那句同一个原因）。⚠️ 这一句今天收窄：它原来连「群同步」一起否掉，而群同步那一半已由同一轮的 J4 判到 ⇒ 照抄会让本节自己前后矛盾
⇒ 别把这一格读成"§三 全闭合"。

★ 这张表**不许读成「CI 覆盖组合面」**：远端只有 unit / lint / clippy / rust 测试 / android 检查与三份出包流水线，**双实例轮一条都不在远端**（复跑：`grep -n "verify.mjs --group" .github/workflows/verify.yml`）。
凡标 `AUTOMATED-LOCAL` 的行，这层保护只在有人本机跑 `npm run verify:e2e` 时存在——这正是 §七-4 要的那类组合目前唯一断在哪里的地方。

**2026-11-02 P6 本机取证**：release 二进制按当前源码重编后跑
`node scripts/e2e-multi-instance.mjs` ⇒ **默认轮 18 条断言全绿**、退码 0；报告在
`test-results/run-2026-11-02T16-09-25-479Z/summary.html`。Windows 渲染层卡死与
Android 真机仍 **BLOCKED**（本机无对应设备）；采集步骤见
`AOCI 认知层`。

## 平台 / 硬件 Smoke 清单（这些永远不许出现在"绿"里）

| 编号 | 项目 | 可观测判据（用户本机） | 最近一次人工验收 |
|---|---|---|---|
| Smoke-1 | 多网卡/VPN/虚拟网卡下的发现 | 抓 `diag/discovery_started: … multicast_iface=`；期望出口是被评分选中的 LAN 网卡，不是 VPN/TAP | 未做（本轮） |
| Smoke-2 | BLE 真实收发（三端） | 日志 `[ble]` 前缀：peripheral 广播出去 → 对端 `+conn … path=Bluetooth`。⚠️ **这一格原先写的期望文本永远不可能出现**：它写的是 `path=Ble`，而那行日志用的是 `PathKind` 的 **Debug** 格式（`"+conn peer={peer_id} ep={endpoint} path={path:?}"`），变体名是 `Bluetooth` ⇒ 拿 `Ble` 去真机上找会误判成"BLE 链路没建起来"。复跑两条现算：`grep -n "enum PathKind" -A 12 src-tauri/src/mesh/path.rs`（看变体名）与 `grep -n '"+conn peer="' src-tauri/src/network/transport.rs`（看那行怎么拼）。★ **对照一条我差点误改的**：Smoke-1 那条判据写 `diag/discovery_started: …`，在源码里 grep 整串是 **0 命中**，但它是对的 —— 那一行是 `format!("diag/{kind}: {detail}")` **运行时拼出来的**（`state.rs`），字面量本来就不会整串出现在码里。⇒ **逐格 grep 之前先分清"整串字面量"还是"拼出来的"**，否则会把"存在"筛成"不存在"；大文件不得走 BLE（16 MiB 那道闸今天仍在：`file.rs` 里 `refuse_reason_for_best_link`，常量注释写明取值理由 —— 阈值这条复算仍成立） | 未做 |
| Smoke-3 | 系统通知 + 点击跳转 | 后台收消息应出通知；点击后主窗口跳到该会话；关开关后**不得**出通知 | 未做 |
| Smoke-4 | 移动端群已读可见性（#30） | 群消息气泡下方应出现已读人数，点开浮层不超出屏幕右缘 | 用户已确认「已读在」；根因未定位 |
| Smoke-5 | 两台以上真设备联调（J1/J2/J4 全走一遍） | 用 `test-results/run-*/summary.html` 同样的断言清单手工走 | 未做 |
| Smoke-6 | 新旧安装包互发（INV-P24） | 旧→新、新→旧各发：文本/文件/未知 kind；期望「不支持的消息类型，升级后可查看」而非裸 JSON | 未做 |
| Smoke-7 | 移动端首屏与转屏（#27） | 冷启动权限弹框盖住 WebView 后，骨架结束**不得**出现桌面导航栏；转屏布局跟随 | 修复已提交 `48345bf`，**真机未证** → **2026-09-29 用户自报真机已通过**（人工验收，不是机器判据：形状那一半仍由 designGuards 两条守着，本行等级仍停在「真机靠人眼」，只是这一次人眼报告是绿的）。★ 2026-09-29 现读补一句，避免下一个人把这格当成「完全没判据」：**形状那一半已有机器判据**（`src/utils/designGuards.test.ts` 两条——「布局级断点必须叠加 `desktop:` 变体（移动端视口会说谎）」按表逐文件查那批结构级断点，外加「`desktop:` 变体必须在 tailwind 里注册」钉住选择器必须是 `html:not(.is-mobile)`，与 `useAppStore.applyIsMobile()` 写的那个类同名才对得上）。⇒ 这两条判的是「源码形状不再可能让手机当桌面用」，**不判真机首屏** ⇒ 本行等级仍不动，人工那一半照旧。 |
| Smoke-8 | macOS 沙盒书签 / Android 厂商后台限制 | 收到文件写进自选目录不报错；重启后仍可写（书签回读成功） | 未做 |
| Smoke-9 | **两台真实设备经中继互发**（LAN/Routed 两条直连都不可达） | 两端设置页填同一台中继服务器 + 口令（保存时那次真拨应显示通过）；拔掉直连可达性后发一条文本 + 一个文件，期望：两侧日志出现 `[relay] 电路已建立 peer=… server=…`，消息落库且 `msg_id` 只有一条，文件收完 sha256 等于源，通道图标显示「中继」而不是「局域网」，且**日志与事件里不得出现口令值** | ✅ **2026-09-29 用户自报：两台真设备经中继互发已通过**（这条以前只能写「单机做不出来」⇒ 它一直是矩阵里最重的一格人工欠账：`relay.rs:104` 会跳过已有任何链路的对端，同机 LAN 必连得上）。仍是**人工验收，无机器判据**；日志侧的期望（`[relay] 电路已建立`、`msg_id` 只一条、sha256 等于源、通道图标显示「中继」、口令值不许出现在日志与事件里）由用户自报覆盖，本仓没有可复跑的跨网双机自动化。`relay.rs:104` 会跳过"已有任何链路"的对端，同机 LAN 一定连得上 ⇒ 需要真被封的直连，见 roadmap §12.7） |
| Smoke-10 | **同进程两扇窗之间的回送**（#97：自己发的群任务当场出现在主聊天窗） | 在群聊里点任务图标新建一条任务 ⇒ **不退出会话、不重进**，主聊天窗时间线底部应立刻出现那张任务卡片。失败长这样：卡片只在群任务看板那扇窗出现，主窗要切走再切回来才看到 | 未做。⚠️ 这一格**没有行为级判据**。现在锁住的是它上游的几段形状（都判不了"另一扇窗当场出现那张卡片"）：Rust 侧 `lib.rs::group_send_kernel_emits_to_own_windows_after_commit_outside_the_lock`（emit 必须晚于 commit 且在锁作用域之外）；`storeContract.test.ts` 的「返回 MessageRecord 的每条命令，调用点必须 enqueueMessage」（记录进没进 store，#82 就是漏了这一行）；`messageKinds.test.ts` 的「时间线可见性逐项判决表」与「过滤只有一份判据，且 todo 卡片真的在渲染链里」（进了 store 会不会被过滤掉、有没有人渲染它）。跨窗事件不在浏览器探针的能力范围内 ⇒ 最后一公里仍只能人眼看 |
| Smoke-11 | 真 WebView 里的键盘出口（#92，原生感走查 N1/N2） | 表情面板：点表情按钮后焦点应落在第一格，←→ 逐格、↑↓ 整行（八列一步），Enter/空格塞进输入框，Esc 关闭且**焦点还给表情按钮**。搜索弹窗：⌘K 或 ⌘F 打开 → 输关键词 → ↑↓ 移动高亮 → 回车进的必须是**高亮那一条**而不是第一条 | 浏览器内（Chromium 真按键，`vite dev` + CDP，未给仓库加任何测试依赖）**三处都实测到了**：表情面板＝打开焦点落第一格（214 格）/ ←→ 逐格 / ↑↓ 整行（COLS=8）/ 首格再按左键不越界不丢焦点 / Esc 关闭且焦点**还给触发按钮** / Enter 与空格各一次 emit 且 click 与 emit 一一对应；搜索弹窗＝↑↓ 移动 `aria-current`（1→2→1→0，越界钳在 0）、走到第 3 行按回车 ⇒ **emit 恰好一次且载荷就是高亮那条（msgId=m2，不是 m0）**、弹窗随之关闭。⚠️ 两条口径边界：① 这是**浏览器内**，WKWebView / WebView2 一律未证；② 反向对照也做过——探针第一次派发 Enter 时没带 `text`，结果 0 次激活（假红），说明这一格判据不是恒过。★ **2026-09-27 浏览器那一半从"一次人肉实测"换成仓内可重跑入口**：`scripts/check-ui-runtime.mjs`（`npm run test:ui-runtime`，已接进本地层 `npm run verify:e2e`）；**判据条数不抄在这里**，跑一次由探针自己打印。
      **同日晚加了第三段＝任务卡片本体**（#97 那一格由「渲染层零断言」换成运行时断言）：标题真在 DOM 里 / 载荷内部字段名（`todo_id`、`done_at`）一个都不许外露 / 传实时表 ⇒ 状态胶囊换档 / 同一句 @ 在「我」与「对端」两种视角下换标签 / 缩略图 `role=button`+`tabindex=0` 且按 Enter 真把**那份统一预览**打开（`open=true`、`source=task-card:<id>`）/ 底部入口 emit 的是**这条**的 todo_id。两把非空转同样是「改回旧坏样子」：摘掉卡片的 `clickable` ⇒ 恰好那两条红；把「查实时表」改回「只读快照」 ⇒ 恰好那一条红。⚠️ 修夹具时自己踩的坑也记在这里：把 props 对象提到渲染函数外面求值一次 ⇒ `open` 被冻住、表情面板整块不渲染 ⇒ **改夹具要跑全量三段，别只跑新写的那一段**。两把非空转是**把修好的地方改回旧坏样子**跑出来的 —— 组件里 COLS 8→7 ⇒ 恰好"↓ 走整行"与"↓ 之后 x 不变"两条红、其余 11 条绿；把"回车开高亮那条"改回"固定开第一条" ⇒ 恰好那条红，报错直接印出 msgId=m0 而高亮在 index 2。⚠️ 这一行的等级**没往上改**：它钉的是真 WebView，上面那些仍只到浏览器内 |
      **同日深夜加了第四段＝会话行那两枚徽标（#88 与 #117 的最后一环）**：store 说「这个会话有人@我」之后，
      界面到底得不得到 —— 三件事各自的条件都要判（未读那句 / 有人@我那句 / 与我相关的任务数那句都必须出现在
      **整行的 accessible name** 里；`role=button` 一带 `aria-label` 就把后代折叠掉，这是 2026-09-26 用系统控件树
      实测到的形状），外加两枚数字徽标各自可见、三态全清时名字恰好等于群名且零枚徽标（反向对照，
      防「永远都把三句拼进去」那种写法混过去）、以及单聊行不许出现「与我相关的任务数」。
      **边界**：这一段判的是「亮了以后看不看得见、念不念得到」，**不判**「该不该亮」（那是单元与跨进程那两层）；
      真 **WKWebView（macOS）**这一层从今天起有仓内本地入口 **`npm run verify:ax`**（`scripts/check-ui-runtime-ax.mjs`：
      自己起隔离实例、读到控件树挂上为止，判「有 AXWebArea / 节点数 ≥ 15 / 带可访问名字 ≥ 5 / 可操作控件 ≥ 5」，
      反证 = 指到一个没有 WebView 的进程必须四条全红）。
      ⚠️ 它**不判键盘出口** ⇒ Smoke-11 本行仍归人工；也**有意不进任何门禁层**（要辅助访问权限 + 人类 GUI 会话 +
      只有 macOS 这一条腿）⇒ 本行状态记作 **MANUAL-LOCAL**。**WebView2（Windows）的生产态滚动已有独立入口，但尚未实跑。**
      ★ **2026-09-28 上面那句"不判该不该亮"在 macOS 这半边第一次有了直接读数**（入口：
      `GOSSLAN_AX=1 npm run test:e2e:group`，群聊轮里那条 @ 走心跳补递，界面无障碍树读到
      `E2E-Group，7 条未读，[有人@我]`）⇒ "该亮 ⇒ 真界面上亮"在真 WKWebView 上证到一次；
      **同一轮开机那一秒投的那条不亮** ⇒ 那格是"启动窗口错过那一次 emit"。2026-11-27 F-03 已改为
      durable mention receipt：消息同事务登记、打开/已读同事务清除，监听就绪后恢复未清除 receipt；
      历史 @ 不回填、系统通知不重放。机器层已覆盖，真 WKWebView/WebView2 的启动时序仍归人工复测。
| Smoke-12 | **已经在用的老库升到 v11**（#122 第二段那条迁移的真机验证） | 拿一个**升级前就有真实聊天/群历史**的实例装新版本，第一次启动看四件事：① 能进主界面（迁移报错会让启动直接失败，不会静默）；② 历史条数一条不少（重点看群里那些老消息）；③ 老消息里那句 `@张三` 仍照常显示（老行那一列是空的 = 不知道 ⇒ 按昵称兜底，这是**设计如此**，不是坏了）；④ 新收发一条 @ 到重名的人，重启之后**仍只对被点名那个人亮**。⚠️ 什么算真故障：启动失败 / 历史少一条 / 老行的落点被读成「这条谁都没 @」（那说明 `NULL` 被当成空数组，是 INV-P24 的反面）。**为什么只能人工**：三层门禁的双实例轮**每轮都把用户现有库整个挪走**（`e2e-multi-instance.mjs` 起跑前 `renameSync(i.db, …)`，收尾再还原）⇒ 应用永远看到空目录 ⇒ 走 `is_fresh` 分支 ⇒ **整条迁移链一行都不执行**。今天为这一格存在的机器判据只有一条单元级的（`migration_tests::v10_to_v11_adds_mention_targets_column_without_touching_existing_rows`，手抄一张 v10 的表 + 真跑 `run_migrations`），**"真用户库 + 真数据 + 真启动"没有自动化覆盖** ⇒ 不许把"三层都绿"读成"升级路径已证"。 | **未做**（等用户本机走一遍；版本号 ≥ 4.31.2） |
| Smoke-13 | 桌面窗口 chrome 与浮层层级（预览遮罩 × 标题栏 / 表情入口 / 任务编号列） | ① 独立预览窗口开着图时，标题栏那一条 ✕ / − 与整窗唯一拖拽区**必须看得见也点得着**；② 悬停一条**多行**消息，那颗「添加表情回复」应贴着气泡底边、比从前小一圈且不误触相邻项；③ 看板与聊天卡片上那串编号：类型字母跟着当前类型（需求改成缺陷 ⇒ `R` 变 `B` 而数字不变），数字超过 4 位时列表里只显后四位、悬停或进详情看得到完整码。**机器已判到的那一半只到浏览器内**（`scripts/check-ui-runtime.mjs`，入口 `npm run test:ui-runtime`，分段跑 `--only=caption` / `--only=reaction` / `--only=task`）：caption × 遮罩＝`elementFromPoint` 在标题栏中点命中标题栏，且带可逆反面对照（把层级按回修之前 ⇒ 同一个点被遮罩吃掉）；表情入口＝真 `Input.dispatchMouseEvent` 悬停后量到 24×24、底边与气泡那一列差 0px、`tap-safe` 仍在；任务编号＝类型 bug、号 12345 时可见文本恰为 `B2345`，`title` 与 `aria-label` 都含 `B12345`，不传实时表时那一格一个字都不出现。⚠️ 等级没有往上改：真 WKWebView 的**窗口遮挡与 hover、WebView2 一律未证**（那两样读的是几何与命中，控件树里没有）。**编号那一格已经从「浏览器内」升级成真窗口读数**：`node scripts/check-ui-runtime-ax.mjs --fixture todo` ⇒ 真 App 的控件树里读到 `AXStaticText=R2345` 与 `AXGroup=任务编号 R12345`（各 1 个）；反面对照档 `--fixture todo-nonumber` ⇒ 带编号字样的名字 **0 个** ⇒ 那两条不是探针自己造的。夹具是**读数前置、有意不判红**（`scripts/axTodoFixture.mjs` 两档 + 五条用例：载荷键集合现读自 `protocol.rs` 的 `TodoPayload`，生产加字段而夹具没跟上就红；参数只认空格写法，`--fixture=todo` 会被拒跑而不是被静默忽略）。 | 未做（三处的**观感**仍等你本机看一眼；编号那一格今天已有真窗口读数，遮挡与 hover 仍只有浏览器内） |
| Smoke-15 | **F-06 Windows WebView2 生产态滚动** | `npm run test:ui-scroll:win`：真实 release exe（内嵌 `dist/`、Tauri CSP）、smoke 配置下的临时 app 数据目录、两个 `GOSSLAN_INSTANCE` 隔离实例与独立 WebView2 UDF；经 IPC 交好友/建群/种长会话、任务、群文件；量首尾可达、意外横条、嵌套浮层裁切、rail/thumb 几何与 360×640 矮窗。`npm run test:ui-scroll:win:selfproof` 对 dev 空 CSP、源码入口、百分比高度回退、rail 降层做反例自证 | **NOT RUN**（2026-11-27 在 macOS 编写，未启动 Windows GUI）；Windows `build.yml` 已接入口并上传 `test-results/ui-scroll-win/**`，但尚无运行读数。移动软键盘、实体 line-mode 滚轮、ARM64/多屏 DPI 明列 `NOT RUN`，不进入通过结论 |

## 2026-11-28 跨端性能与平台行为验收（v7.6.0）

这一节登记 PEF-01～PEF-22 与 macOS 专项优化后的**真实证据边界**。单测、Chromium 开发探针、
Windows self-proof 与四平台编译各自只证明注明的层次，任何一项都不能替代真 WebView 或真机读数。

本轮按实施前确认的“高置信全量”执行：PEF-12/14/15/19 与 App Nap 属于缺少生产读数的条件项，
保留现状并移到测量后二期；PEF-16 只保留已存在的稳定空数组，不做全仓统一重构。Backup v2 本轮收口独立只读快照与共享 I/O 锁，流式加密留待后续专项。

| 项目 | 可复跑入口 | 当前证据与未覆盖边界 |
|---|---|---|
| 启动分段与按需页面 | `npm test` 中的 `startupPhases`、`startupContract`；`npm run build` | 机器判据覆盖阶段顺序、骨架撤除、更新检查不挡首屏与重页面懒加载；WKWebView/WebView2 冷启动耗时和首帧观感仍为 **NOT RUN** |
| 滚动、锚点与 CSP | `npm run test:ui-runtime`；`npm run test:ui-scroll:win:selfproof` | Chromium 开发探针覆盖滚动几何、历史前插锚点、宽度重测与阅读锚点；`listmetrics` 11/11、`panefade` 8/8（含反面对照）；self-proof 覆盖 Windows smoke 的隔离、CSP、入口、时间线真实首尾、群文件内层滚动器、overlay 轨道宿主几何、Win32 短窗口缩放与布局反例（27/27 controls，沿用 main 上 CI 实证的那份 harness）。**self-proof 不是本机 Windows 生产 WebView2 实跑**；origin/main 记录的 CI 读数为 x64 `PASS: 42/42 checks`（run 46165515734），Windows 真机人工验收仍为 **NOT RUN** |
| 历史前插与悬浮输入区 | `npm run test:ui-runtime -- --only=scrollhist`；`npm run test:ui-runtime -- --only=composerfloat` | 两段各 6/6 通过：原地 splice 前插仍按变化前消息身份恢复；390/360px 亮暗与特效档位下末条消息不被输入卡遮挡，反面对照成立 |
| 回执隐藏动画与空闲 CPU | `npm run test:ui-runtime -- --only=ambient` | 非当前回执层 spinner 停止后全局运行动画 12→3；空闲 30s TaskDuration 116ms（0.39%），关闭档 47ms（0.16%）；动效段 33/33，含滚动与反面对照 |
| 消息高度与预览竞态 | `npm test` 中的 `filePreview`、`messageHeight`、`singleFlight` | 机器覆盖旧请求不得回填新缓存、共享 object URL 不得被误撤销、布局键变化与单飞换代；真实长会话帧率仍为 **NOT RUN** |
| 群列表 / 群已读 / 群任务 / 搜索批量化 | `cargo test --features bluetooth --lib` | Rust 用例覆盖批量结果语义、错误隔离、排序与空输入；Windows/Android 真机 IPC 耗时为 **NOT RUN** |
| 群文件事件归属 | `npm run test:ui-runtime -- --only=files` | headed Chromium 17/17：有归属事件只刷新对应群，无载荷事件不抛错且不盲刷，失败保留旧清单并可恢复 |
| 全局搜索（四类命中）与通知落点 | `npm run test:ui-runtime -- --only=search,notifnav` | `search` 29/29：收藏与任务命中各出分区、点击的载荷分别是 favId / convId+msgId；`notifnav` 2/2：在群里点通知后路由与 activeConv 都到目标会话，**再触发一次数据刷新仍不回跳**（把 emit 注掉即双红，已实测）。⚠️ 真实系统通知链路（Windows WebView2 / macOS 通知中心）仍为 **NOT RUN** |
| 群成员面板（在线排序 / 添加成员 / 矮窗） | `npm run test:ui-runtime -- --only=groupadmin` | 7/7：在线优先的实际行序、点「添加成员」开的是独立弹窗且候选在视口内、矮窗 560 高下仍有 ≥2 行成员可见（用 `elementFromPoint` 判可见）、公告默认收起可展开；角色权限三档照旧 |
| 三端 UI 审计（溢出 / 遮挡 / 可点性） | `npm run test:ui-runtime -- --only=audit3` | 37/37：1280 / 768 / 390 三档各过聊天、通讯录、收藏、设置、搜索，判整页不横向溢出 + 可见可点元素中心点命中自身；成员面板单独只审面板子树；含「小浮层盖住真实按钮必须判红」的反例自证与整屏视图切换的排除 |
| 更新下载进度合并 | `cargo test --features bluetooth --lib` 中 updater 用例 | 机器覆盖首帧、时间/百分比合并、尾帧冲刷与非递减总量；真实慢网与系统下载面板为 **NOT RUN** |
| 全量备份独立快照与 I/O 锁 | `cargo test --features bluetooth --lib` 中 backup 用例 | 机器覆盖 v1/v2 往返、表情媒体、Windows 路径与共享锁接线；真实大库并发导入/导出与断电恢复为 **NOT RUN** |
| macOS 通知权限 | `cargo test --features bluetooth --lib` 中 notifications 用例 | 机器覆盖未询问 / 拒绝 / 授权映射、异步回调、冷缓存等待、世代防旧回填与回前台失效接线；真实系统授权弹窗、通知点击跳转为 **NOT RUN** |
| Finder 文件粘贴与书签 | Rust 单测 + macOS 本机手工 Smoke | 机器覆盖纯函数与接线；Finder 复制文件后粘贴、移动目录、重启后仍可写、替换目录后旧访问释放均为 **NOT RUN** |
| HEIC/HEIF 转 JPEG | `cargo test --features bluetooth --lib` 中 `macos_heic` 用例 | ImageIO 用例覆盖真实 HEIC、EXIF 方向、最长边 2048px、ISO BMFF 品牌校验、损坏/伪装输入、缓存复用与原文件保留；缓存命中不重编码有反例自证；真实 Finder HEIC 粘贴 / 拖拽与 WKWebView 内存峰值为 **NOT RUN** |
| macOS 红绿灯布局 | Rust 单测 + macOS 本机手工 Smoke | 机器覆盖「禁止手动改三颗键 frame / 不挂 resize 重排观察者」（位置交回 AppKit 原生固定标准位，所有窗一致）；真实多显示器、1× 外接屏与全屏切换观感为 **NOT RUN** |
| 四平台发布构建 | GitHub Actions `build.yml` | 以本版 tag 对应的工作流运行和资产清单为最终事实；未全绿前不得写 PASS |

复跑完整工程门禁：`npm run verify:full`。发布前还必须现跑 `npm run verify:release`，
并核对 tag、Release 资产、updater manifest 与 Gitee 同步结果；本表中的 **NOT RUN** 不得因编译通过而消除。

### 2026-11-29 rebase 到远端 main 之后复跑（含负载边界）

远端 `main` 这中间并进了 Windows 生产 smoke 的 16 笔热修（merge `c57b01ec`）。本轮按
「commit → rebase → 重编 → 重测」的顺序复跑，下面每一条都是本次实跑读数：

| 层 | 可复跑入口 | 实测读数 |
|---|---|---|
| 全量工程门禁 | `npm run verify:full` | 31/37 步通过（706.6s）；Rust 单测 `1877 passed / 0 failed / 4 ignored`；护栏非空转 315.0s；Android aarch64 + armv7 ×（默认 / bluetooth）均 0 warning |
| Windows smoke 结构自证 | `npm run test:ui-scroll:win:selfproof` | `PASS static/structural self-proof: 27/27 controls`；沿用 main 上 CI 实证的那份 harness，本轮未改它 |
| Mac 产物 | `npm run dist:mac` | 出 `Gosslan.app` 与 `Gosslan_7.6.0_aarch64.dmg`（7.95 MB；aarch64 release 的 bundle 目录，构建产物不入仓） |
| 双实例跨进程 | `npm run test:e2e:multi-instance` | 7 步 / 18 断言全 PASS（送达 + Ack 回收、1 MB 文件两端 sha256 一致、重启不二次投递）。**这一条同时是 macOS 通知 bundle 门的实测**：修之前 25 步全卡在「等 TCP 可连」的 ~61.5s 超时 |
| 群 / 群文件 / 表情 / 回应轮次 | `test:e2e:group`、`:group-ackdrop`、`:gfile`、`:sticker`、`:dmreaction` | 均 exit 0（group 37 条 ✅、group-ackdrop 39 条 ✅、sticker 24 条 ✅） |
| 轮次自证（lie 档） | `test:e2e:group-selfproof`、`test:e2e:gfile-selfproof` | 均 exit 1，且红的正是预期那几条（撤回必须物化 + G-Set 留行、群文件逐字段与盘上 sha256）⇒ 这些门禁不是空转 |
| 发版层 | `npm run verify:release` | `--group release` 4 步通过（158.3s） |

**四平台 CI（推送后实跑）**：`338e52a4` 的 Verify run 46222838907 **success**、Build macOS / Android / Linux 均 success；
Windows 生产滚动 smoke 在上一笔同内容树 `a89c2eac` 的 run 46220623166 已 **success**（这一轮 Windows job 仍在跑，
x64 生产 smoke 的 PASS 读数由此前那一次给出）。首推曾红两处并已定位修掉：CI 工具链自动升到 rustc/clippy 1.100.1
后 `clippy::needless_bool` 命中 HEIC 校验尾判（本机是 1.98 看不见，已用 1.100.1 复跑证明 0 error）；
文档引用对账引了 `src-tauri/target/...` 构建产物路径（CI 上没有该目录 ⇒ 改为不引产物路径）。

**没收口的一格（负载下的测量，判据不动）**：`npm run test:ui-runtime -- --only=ambient`
在本机 `load ≈ 5` 时首趟滚动样本红 —— `drift#1 long=11 / p50=50ms / max=83ms`，同轮对照组
`off#1 long=0 / p50=17ms`，而第 2、3 趟 drift 已回到 `p50=18 / 17ms`；空闲 CPU 复测
`102ms / 0.34%` 过。该判据只看第一趟 ⇒ 这一格当前状态是**待机器安静后复测**，
不能写成已通过；把判据改成"取中位样本"属于放宽阈值，本轮不做。

**本轮修掉的三处探针测量口径**（红的是量具，不是产品）：剪贴板替身读不出
`ClipboardItem` 的载荷、文件卡片提示行的 `· ` 前缀导致等值漏检、键盘 PageDown 趟在
没有 rAF 帧时读数缺 `moved` 键。第三处修完 `--only=scrollinput` 段 exit 0；修前全量探针
读数为 `2473 绿 / 3 白名单内 UNSUPPORTED / 白名单外 1`。

### 2026-11-29 自定义表情“宽进严出”（v7.6.1）

| 项目 | 可复跑入口 | 实测证据与边界 |
|---|---|---|
| 常见格式导入 | `cargo test --features bluetooth sticker` | 13 条通过；JPEG/BMP/TIFF 能解码并归一化为 WebP，SVG 拒绝；GIF/WebP 保留原动画 |
| 原件与运行文件分存 | Rust 单测 + Backup v2 roundtrip | `custom_stickers.original_path`（DB v19）区分原件与 WebP；备份 tar 增加可选 `stickers/<cid>.runtime.enc`；v18 旧库恢复仍通过 |
| HEIC/HEIF | macOS ImageIO + Rust 单测 | macOS 走刚完成的 HEIC→JPEG 转换后再归一化；Windows/Android 明确拒绝，不假装支持 |
| 前端入口 | `npm test` + `npm run build` | 文件选择器开放 png/jpg/jpeg/gif/webp/bmp/tif/tiff/heic/heif；前端测试与构建通过 |
| 全量 Rust | `cargo test --features bluetooth --lib` | 1878 passed / 0 failed / 4 ignored |

## 这张表怎么维护（否则三周内又会漂）

1. **新写一条测试就改一行**：等级列只能向上走（MANUAL→SIMULATED→AUTOMATED），不许静默降级。
2. 等级为 `AUTOMATED` 的必须能填出**具体测试名或用例标签**；填不出来就写 SIMULATED。
3. §8 阶段 A 之后，Smoke 清单里的判据应逐步被 harness 接管，接管的判据整行搬到矩阵里。
4. 每次宣布「稳定版完成」前，此表必须**逐格有值**，且 `AUTOMATED` 格全部在 CI 真跑。⚠️ 这句原先写的是「当前只有第 14 行满足」——**那个「第 14 行」指表里编号 `| 14 |` 那一格（三端构建），不是文件第 14 行**：按行号读会读错，而且插一行就把这种说法作废了 ⇒ 改成现读口径：`verify.yml` 里 CI 跑的是 `node scripts/verify.mjs --group frontend` 与 `--group rust` 两组，**跨进程 harness（`--group local`）不在 CI** ⇒ 凡证据是 `e2e-multi-instance.mjs` 的那些行（`| 4 |`、`| 5 |` 等），等级虽为 AUTOMATED、真跑的也只有本机。每次宣布稳定版前要现读 `verify.yml` 再判，不许照抄。
⑥ 2026-10-23（B3b）：**群文件的接收取消**不再只是 emit —— 第 0 步认出「别人发给我的群文件」，摘接收器、删 `.part`、气泡落 cancelled，再给发送方发 `GroupFileCancel`（按成员、只影响这一格）；发送方收到后只点亮那一格的槽位、只动那一行。机器已判：3 条 Rust（单格取消只动 pending/sending / 帧往返 / 路由与臂位置 + 只碰单格）+ 1 条变异。⚠️ 人工那一格仍是：两台真机之间「对面真的停了」。
⑦ 2026-10-23（B4 后半 + B5）：**排队中的消息**可取消（同事务删 outbox + 状态 cancelled；晚到的 Ack 因命中不到队列行而不会把它提成已送达）；**更新下载**有了可查询状态（`updater_status` + `updater-status` 事件；任务中心列 downloading、设置窗重开按后端快照恢复、installing 不可取消）。机器已判：Rust 6 条（3 条消息取消 + 3 条更新状态形状）、前端 6 条（两条通道 + 更新读模型 3 条 + store 直写形状）；`verify-guards` Case 258。⚠️ 人工两格：真机上「按取消 → 回执停在已取消」与「关设置窗 → 下载继续 → 重开看到进度」。
