# Gosslan AI Engineering Index

> **入口只有一份**：[`AI_PROJECT_HANDOFF.md`](../AI_PROJECT_HANDOFF.md)（2026-10-21 重写）。
> 本文只做"文档地图"的备查索引，**不要从这里开始读**。

## 阅读顺序（动手前）

1. `AI_RULES.md` —— 工程宪法（不变量 / 禁止事项 / 强制流程 / §35 何时必须停）
2. `docs/protocol-invariants.md` —— 动协议、网络、加密、DB、会话归属时
3. `docs/migration-ledger.md` —— 改一个关注点之前，确认"哪个家在跑数据"
4. `docs/domains.data.mjs` —— 确认改动落在哪个领域（`check-domain-map.mjs` 守门）

## 按需文档（碰到对应领域再读）

| 文档 | 角色 |
|---|---|
| `docs/VERSIONING.md` | 版本号强制规则（发版/提交前必读） |
| `docs/design-guidelines.md` | UI 规范（圆角 / hover / 配色 / 字号令牌） |
| `docs/ARCHITECTURE-MAP.html` | 架构与接口契约图（判"方向对不对"，数字现算） |
| `docs/large-file-split-plan.md` | 大文件拆分计划（护栏锚点风险、下刀顺序） |
| `docs/acceptance/stability-smoke-matrix.md` | 验证覆盖矩阵（判"有没有被测过"） |
| `docs/acceptance/1.0-release.md` | 门禁步数对账的**活文档**（受 `check-doc-numbers.mjs` 管） |
| `docs/adr/` | 架构决策记录（0007 版本化 / 0014 选路 / 0015 BLE / 0020 中继 / 0022 安卓后台承诺…） |
| `docs/aoci-usage.md` | AOCI 认知层工具手册（约束本体在 `AGENTS.md`） |
| `docs/architecture/rc-5.0-report.md` | 5.0 发布候选验收报告（问题清单 / 矩阵 / 结论） |
| `docs/notes/audit-fix-report-2026-10-24.md` | 2026-10-24 审计 18 条缺陷的处置、影响与验证读数（B1–B19） |
| `docs/notes/full-repo-audit-2026-10-29.md` | 2026-10-29 全仓库深度审计：52 条发现（安全 12 / 功能 6 / 稳定性 8 / 重复 16 / 测试 10）、36 条 INV-P 逐条规范对账、修复顺序建议；证据在 `audit-context/` |
| `docs/notes/reka-ui-adoption-audit-2026-11-13.md` | Reka UI 采用现状复核、尚需评估的控件、与 Gosslan 设计目标的匹配度、最佳实践与分阶段计划（只读源码审计，未改业务代码） |
| `docs/notes/external-auth-share-readiness-audit-2026-11-14.md` | 外部快捷认证、内置外链浏览器与网页分享闭环的就绪度审计、风险分级、产品边界和分阶段接入计划（只读源码审阅，未运行测试/真机验收）。⚠️ **带日期的快照**：其中多项此后已按 `external-auth-integration-contract` 调整，判现状一律读那一份 |
| `docs/notes/system-share-target-design-2026-11-15.md` | **系统分享目标**（从别的应用分享到本机）的协议、读取端与平台骨架 —— 为什么协议是「写文件」（扩展与主应用是两个进程）、落地区协议 v1（目录/文件名/JSON/限额/TTL）、读取端把落地区当不可信输入的六道校验（内容与深链**同一把尺子**）、先入队后删文件的顺序、触发时机（启动 + 窗口聚焦）、macOS Share Extension 与 Windows MSIX 的骨架（未编译未验收） |
| `docs/notes/open-extension-api-design-2026-11-15.md` | **开放接口设计稿（未实现，待裁决）**：好友同步 / 定向分享 / 事件推送 —— 通道模型（RP 连不到本机 ⇒ 只有出站 POST 与深链两种）、scope 与 claim 分层（默认全关、未知 scope 整笔拒）、四组接口契约（好友同步载荷不含公钥、定向分享必须用户点确认且目标 fail-closed、事件分「元数据 / 正文」两档）、授权关系先走内存态以避开 SQLite schema 红线、4 条待裁决点（好友边界解锁、是否免确认直发、正文能否外送、「消息同步」是显示还是注入） |
| `docs/notes/platform-keychain-free-path-2026-11-15.md` | **平台密钥库的免费路径与三平台成本表（Windows DPAPI 与 Android Keystore 已实现于 2026-11-15，macOS 暂缓等签名；实现见 `src-tauri/src/rp_key_store.rs`）** —— 纠正「卡在付费证书」的口径：**只有 macOS 需要签名**，Windows（DPAPI）与 Android（Keystore）零成本即可做；macOS 用**免费 Apple Development 证书**即可让 Keychain 的 DR 稳定（不再每次弹授权框），付费的 Developer Program 买的是公证与分发；另给「维持现状 + 导出/恢复」「口令派生加密文件」两条零成本替代路径，以及迁移的三步硬约束（写新 → 验签成功 → 才删旧；密钥库不可用时拒绝签名，绝不回落明文） |
| `docs/notes/rp-key-export-recovery-design-2026-11-15.md` | **已按本文实现（客户端）**：RP 绑定密钥的导出/恢复 —— 文件格式 v1（Argon2id + XChaCha20-Poly1305、头部作 AAD 防降级）、冲突矩阵（不覆盖不同公钥、不复活已撤销）、原子性、与平台密钥库迁移的**先后顺序**（先密钥库 → 再导出 → 最后抹明文）、10 条验收判据 |
| `docs/notes/app-name-and-searchability-2026-11-15.md` | 应用名（中文「小院儿」/ 英文 Gosslan）的**七处资源清单**与各平台可搜索性：Mac/Windows 两个名字都能搜到（机制不同），Android/iOS 是单值标签做不到、以及为什么不采用「第二图标」与「中英混排名」 |
| `docs/notes/bot-group-actions-2026-11-17.md` | **群机器人群管理能力**：第三方通过 Webhook 正文 `action` 触发（白名单只开 create_todo）、机器人代发（网关身份 + 来源前缀、线格式不动）、双重权限复核、危险操作排除、失败兜底 |\n| `docs/notes/external-integration-ux-audit-2026-11-16.md` | 外部接入的**用户操作审计**：登录与分享两条路各要用户点几下、哪一步可省哪一步必须保留；**分类接入**的结论（登录/数据/分享三类独立、接入方可只接一类，速查表在接入指南 §0.2）。⚠️ **带日期快照**：其「按 RP 记忆预勾」方案 2026-11-17 被「请求 scope 默认全勾、一键允许」取代，2026-11-20 该死代码已清理（昵称记忆 `nickname_default` 仍在用）；当前交互以 `external-integration-guide-2026-11-14.md` 顶部更新块与文档内更正块为准 |
| `docs/notes/topology-phase2-decision-2026-11-16.md` | 「我的网络」**阶段 2 决策记录**：布局策略（确定性分档网格，不用力模拟）/ 稳定 seed 与局部解碰撞的取舍 / **拖拽位置持久化**（settings 表 `topology_layout_v1`，本机偏好不进协议，只存拖过的节点，读失败不折叠）/ 性能预算实测（500 节点 0.051ms）/ 判据与反证\n| `docs/notify-bot-guide.md` | **通知机器人唯一权威使用说明与接入文档**：服务端部署（单进程 59993/59994、环境变量、PM2、防火墙、HTTPS 反代）/ 客户端新建机器人（地址形状、http 与 https、两处入口、一次性 token）/ 发送通知（GET/POST/PUT、参数与 8192 字符上限、群机器人 action 白名单）/ 创建失败与收发异常的排查表、诊断命令、复跑自检、信任边界、旧协议已删除说明\n| `docs/notes/a11y-full-audit-2026-11-16.md` | **全量无障碍静态审计**：11 个维度（按钮可访问名 / img alt / truncate title / 焦点环 / Tab 顺序 / 键盘出口 / 进度语义 / 加载态文字等价物等）在 124 个 `.vue` 上的实测结果（全 0 缺口）；本轮新增的两条判据（`findPositiveTabindex` / `findClickableWithoutKeyboard`）及**反例自证**；明确边界：真浏览器/读屏实测 `NOT RUN` |
| `docs/notes/product-journeys-2026-11-20.md` | **产品三旅程验收基线与只读走查**：首次添加 / 离线投递 / 文件完整性三条旅程的分步现状（用户动作数 + `file:line` 快照）、19 条缺口按 A/B/C 分档（A 档=主路径低成本：接受后引导、拒绝反馈、失败终态 toast、完整性「已验证」信号）；扩展功能未发现旅程阻塞项（README 分层另行决策）；4b notes 状态一致性 sweep（修正 platform-keychain 索引漂移一处）；静态走查，UI 实测 `NOT RUN` |
| `docs/notes/file-library-design-2026-11-21.md` | **文件怎么找（J3-6）决策记录，已实施**：用户 2026-11-21 晚拍板「不要文件入口、不要聚合视图，就是聊天里/群文件里右键打开文件所在的文件夹，跟微信类似」。落地=文件消息右键 →「打开所在目录」（`MessageContextMenu` emit → `useMessageFile.revealFile` → `utils/localFile::revealLocalFile`，桌面 `revealItemInDir`，Android/iOS 返回 unsupported 且不显示入口）+ 群文件面板 N6-3 既有同款；入口可见性只由「本地真有文件」决定（不给灰项）。**明确作废**：主导航第五格文件库、跨会话聚合列表、托管目录（落盘路径不动） |
| `docs/notes/webhook-simple-protocol-v7-2026-11-17.md` | **极简通知协议的设计与取舍记录（已实施）**：一个进程复用 59994、认证在 URL、GET/POST/PUT 等价、离线留存 7 天与队列上限；明确列出有意去掉的 Authorization / HMAC / 幂等键 / 租约重投及代价，以及 59993 盲中继不动的 Frozen 边界 |
| `docs/notes/network-topology-visualization-plan-2026-11-16.md` | 网络拓扑可视化改进方案：现有放射布局与去中心化目标的冲突、当前数据能证明/不能证明的关系、邻域图到真实 Mesh 图的分阶段交付、状态边界与验收清单（**阶段 0/1 已实施**，见下一条） |
| ~~旧协议文档（已清理）~~ | 旧 `/v1/hooks/...` + Authorization 头 + 59995 独立进程那一套已全部删除；相关方案、审计、部署、接入稿一并清理，旧机器人需重建。现状与迁移方式见 `docs/notify-bot-guide.md` |
| `docs/notes/network-topology-semantics-2026-11-16.md` | 「我的网络」的**语义表 / 现有字段覆盖表 / 「不可推断关系」清单**（阶段 0 交付物）：每种线的数据来源与禁止暗示、今天**给不了**的字段（远端 peer-peer 边、中间节点身份、边的观测时间）、前端不许做的九件事；阶段 1 的落地对照表 |
| `docs/notes/external-app-device-auth-design-2026-11-13.md` | 设备快捷认证/绑定的**设计稿**（2026-11-13 草案，正文保留当时的方案与取舍）：威胁模型、事务与绑定状态机、claim 最小披露、双方案对比与分阶段计划。**现状读活契约那一份**；本稿已按原地实现，头部的状态横幅写明这条边界 |
| `docs/notes/external-auth-integration-contract-2026-11-14.md` | 外部 RP 集成的**活契约**：术语口径、三层状态机及当前差距、双边撤销、密钥保护、外链/深链边界、RP mock 的限制、错误码口径、版本化约定、可勾选的发布准入清单（未验收项一律 `NOT RUN`） |
| `docs/notes/external-integration-guide-2026-11-14.md` | **给外部接入方看的**接入指南：设备快捷认证（元数据/事务/决策回写字段表、JWS 断言校验步骤、幂等与撤销）与分享到会话（`gosslan://share?…` 参数与限额、用户确认语义、不支持清单）、**没有签名包时的两条粘贴自测入口**、接入自测清单、**错误码与用户可见文案附录**、NOT RUN 边界 |
| `docs/notes/reuse-and-component-audit-2026-11-13.md` | 组件库与公共能力复审：Todo 日历组件化评估、超时/码点计数等重复项、合理自研边界、最佳实践与分阶段方案（只读审计，未改业务代码） |
| `docs/notes/feature-closure-async-audit-2026-11-13.md` | 功能状态闭环与异步任务审计：乐观更新、进度可视化、取消/撤回/恢复边界、已证实风险及分阶段改进计划（只读源码审阅，未运行测试） |
| `docs/notes/send-cancelled-rca-2026-11-01.md` | 发送端台账假「已取消」根因分析（E2E 判据⑩ `A=cancelled`）：七次同形复现的日志证据链、两个发送家并发 + 取消槽位被顶替的机制、墓碑把真 `done` 静默挡死的锁死层、排除清单、最小修复方案与影响面 —— **只分析，未改码** |
| `docs/notes/layout-check-2026-11-04.md` | 排版核查截图清单：群文件成功态、独立群管理面板的中英截图（`docs/assets/layout-check-2026-11-04/`）、夹具 SQL 与「未覆盖 + 原因」 |
| `docs/templates/` | `BUG_FIX.md` / `ADR.md` |

### 其余带日期的笔记（2026-12-01 补齐索引）

> 这些此前没有任何入口（索引只覆盖了 33 篇）。一篇一行，按路径排序；它们记的是**当时的取证与结论**，判现状仍以代码与活文档为准。

| 文档 | 角色 |
|---|---|
| `docs/notes/android-signing.md` | Android 签名：两把钥匙与 CI 配置（2026-10-21） — 1. 准备发行版 keystore（如果还没有，就用本机那份）： |
| `docs/notes/aoci-deviation-2026-11-05.md` | AOCI 既有偏差登记（2026-11-05） — 当前 AOCI 版本的治理路径（aocimaintain → 模型作者化 → 原子 Apply）要求先对齐 才允许继续：governancealigned=false 会挡住后续任何 authoring，而 check … |
| `docs/notes/async-cycles-leaks-audit-2026-10-23.md` | 异步链路审计：循环依赖 / 死循环 / 泄露（2026-10-23） — 范围：src-tauri/src（Rust 后端）与 src（Vue 前端）。本轮是只读取证，不改行为； 修复排在计划的 A1–A4 批次，每条都要配判据。基线 ec6c935（5.5.24）。 |
| `docs/notes/audit-closure-2026-11-13.md` | 全项目审计 · 代码可验证项关闭记录（2026-11-13） — 触发点存在；把拒绝逻辑或验签打标删掉，该测试会红。 |
| `docs/notes/btleplug-patches-2026-10-25.md` | vendored btleplug CoreBluetooth 补丁索引（2026-10-25） — 这份文件是升级 btleplug 时的重放清单：src-tauri/vendor/btleplug 不是上游原样， 里面有若干 // GOSSLAN PATCH 标注的改动。重新 vendor / 升级版本时逐条对照； … |
| `docs/notes/chat-scroll-audit-2026-10-27.md` | 聊天长列表滚动体验 · 审计与修复报告（2026-10-27） — src/utils/{messageHeight,listBuffer,scrollIntent,previewMetrics,scrollRestore,messages}.ts、src/stores/useChatS… |
| `docs/notes/closedloop-audit-2026-10-26.md` | Gosslan 全项目业务闭环、功能完整性与可恢复性审计 — 配套文件：closedloop-matrix-2026-10-26.md（六格矩阵 + 错误链表）、closedloop-findings-2026-10-26.md（立案 16 / 保留 6 / 撤回 6）、close… |
| `docs/notes/closedloop-claims-2026-10-26.md` | 闭环审计 · 注释承诺 ↔ 机器凭据对账表（B1） — 为什么要这张表：本仓把大量设计决定与安全边界写在行内注释里。第一轮我按「读到代码像缺陷」立案，九条里六条被注释里已存在的兜底证伪（见 closedloop-findings-2026-10-26.md 末段）。所以真正决… |
| `docs/notes/closedloop-findings-2026-10-26.md` | 闭环审计 · 发现清单（B1 进行中） — HEAD 基线：6ca07ca5（本文件内所有 path:line 均按此 HEAD 复核过；行号会随改动漂移，引用前请重开文件）。 判级口径见 closedloop-audit-2026-10-26.md。每条发现都必… |
| `docs/notes/closedloop-matrix-2026-10-26.md` | 闭环审计 · 矩阵（B1 进行中） — 审计基线 HEAD 6ca07ca5（基线 ≠ 当前 tip：当前 tip 用 git rev-parse --short HEAD 现读）。取值：PASS / PARTIAL / FAIL / UNVERIFIED /… |
| `docs/notes/component-reuse-adr-2026-11-13.md` | 组件复用与共享原语 ADR（2026-11-13） — 承接两份审计：docs/notes/reuse-and-component-audit-2026-11-13.md、 docs/notes/reka-ui-adoption-audit-2026-11-13.md。本文把… |
| `docs/notes/crash-verdict-fix-handover-2026-11-13.md` | 交接：上一轮收尾判定的三处缺陷（2026-11-13，5.22.0 真机报告） — 本文写给接手改代码的人，不需要读过上一个会话。内容分两半： 前半是这次真机崩溃的取证结论（哪些已定、哪些没定），后半是已经 review 过、可以直接落地的三处修法， 含陷阱、验收夹具、门禁与不许扩大的半径。 |
| `docs/notes/csp-candidate-2026-10-16.md` | CSP 候选与代价（2026-10-16，**只写不改**） — 负责人选"单独一轮再上"。这份是那一轮的起点材料。src-tauri/tauri.conf.json 现读仍是 "csp": null， 本文不落任何配置改动。 |
| `docs/notes/design-decision-ledger.md` | 设计决策台账（2026-11-13 起） — 状态均为 待决（needs-user-signoff）——改全局观感，须用户确认视觉后才迁入强制规范。 |
| `docs/notes/device-selfcheck-2026-11-02.md` | 设备自查清单（2026-11-02） — 1. 双实例启动：正常打开应用；再开一份时用 --instance 2（或设 GOSSLANINSTANCE=2）。 预期：两份都能进主界面，设备名/会话不串。 2. 加好友：A 搜索到 B → 发送申请；B 点同意。 … |
| `docs/notes/diagnostics-where-logs-are-2026-10-20.md` | 日志在哪里 · 崩溃后怎么收集 — 面向用户的一页说明。不需要开发者工具、不需要开发者模式：所有条目都来自生产构建（release）实际写在磁盘上的东西。 |
| `docs/notes/feature-closure-ledger-2026-11-13.md` | 功能级异步闭环台账（2026-11-13） — 承接 docs/notes/feature-closure-async-audit-2026-11-13.md 阶段一。对每个用户可发起的长流程 登记七项字段：状态机 / 真值源 / 用户反馈 / 反向动作 / 恢复能力… |
| `docs/notes/full-project-audit-2026-11-13.md` | Gosslan 全项目只读审计与最佳实践计划 — 建议：有条件通过工程设计评审；不把本结论当作当前版本发布签字。 |
| `docs/notes/group-file-ledger-backfill-2026-10-16.md` | 群文件台账补账：可行性与那一格启动陷阱（2026-10-16） — 背景：群收尾那一格曾把三张台账包进一个忘了 tx.commit() 的事务（2de9264， 判据后补在 libfiletests.rs，见 docs/archive/audit/ledger-2026-10-16.md… |
| `docs/notes/group-history-sync-2026-10-16.md` | 群信息同步：新成员自动拿到群里的聊天与群任务（2026-10-16） — 负责人一句话需求（原话，含其中打包的几条硬不变量）： |
| `docs/notes/handover-2026-11-09.md` | 交接文档：5.20.4 发布、历史改写与 AOCI / 安卓遗留（2026-11-09） — 一句话现状：5.20.4 已发布且资产齐全；为消掉 version:check 红，main 的历史被压成一笔并 force push 过一次，发布 tag v5.20.4 仍钉在原提交上（tree 与新 main 的发… |
| `docs/notes/identity-key-threat-model-2026-10-24.md` | 身份私钥的威胁模型（2026-10-24，审计 SEC-09 决策记录） — 不引入 keyring 依赖，保持"私钥 base64 存 SQLite + 文件权限收紧"的现状， 把威胁模型写清楚。触发重新评估的条件见 §五。 |
| `docs/notes/memory-liveness-audit-2026-10-21.md` | 内存安全与流程活性全项目审计（2026-10-21） — --- |
| `docs/notes/narrow-glass-strips-5.18.34.md` | 窄窗流动背景「白条」缺陷（只存在于 5.18.34） — 修复提交是 66d38da9，已包含在 main（4ee9a1f1，package 版本 5.18.35）。 当前最新 tag 仍是 v5.18.34，所以线上 5.18.34 用户会看到它，5.18.35 发版即消失。 |
| `docs/notes/probe-reds-triage-2026-11-09.md` | 全量 UI 探针 47 条既有红的归因分诊（2026-11-09） — 明确否掉「把整段塞进 DOM 再让 CSS 裁」）。因此 scrollHeight > clientHeight 永不成立、 渐变遮罩也不再是信号 —— 两条判据都在验旧机制。 |
| `docs/notes/scroll-restore-anchor-2026-10-26.md` | 聊天阅读位置恢复：从像素到消息锚点（2026-10-26） — 用户报「离开再回来不是当时那一屏」。本轮用真 ChatWindow + 真 store + 混合高度消息复现： 旧实现（只存 scrollTop）在 50 条混合消息里，离开时上沿是 m-scroll-5 @ -21.5… |
| `docs/notes/three-machine-test-2026-11-04.md` | 三机实测清单 — 5.18.34 正式包（2026-11-06） — 包：正式 release <https://github.com/wenzo001/gosslan/releases/tag/v5.18.34> （已 publish、已建 tag，latest.json 已指向 5.1… |
| `docs/notes/tray-hover-message-list-design-2026-11-21.md` | 托盘悬停消息列表（QQ 式）设计稿 — 1. Windows 没有「任务栏图标 hover 弹出消息列表」这个系统能力。任务栏 hover 出的 是系统自己的缩略图预览，应用只能往里塞缩略图工具栏按钮（最多 7 个、只能是小图标）， 塞不了列表。QQ 那个列表… |
| `docs/notes/ui-pulse-redesign/change-budget-acceptance-2026-11-07.md` | Change Budget 判据 3 · 负责人接受记录（2026-11-07） — 本批合入 main 前，node scripts/check-change-budget.mjs --range origin/main..HEAD 的唯一红项是 判据 3「重复犯案」。按负责人 2026-11-07 的… |
| `docs/notes/ui-pulse-redesign/decision-longpress-2026-11-07.md` | 决策：触屏长按正文 = 先弹面板，「选择文字」再进原生选字 — 实现方式：shouldStartLongPress 命中 .gosslan-selectable 直接返回 false； @media (pointer: coarse) 里把 .gosslan-selectable 显… |
| `docs/notes/ui-pulse-redesign/device-acceptance-checklist.md` | 真机验收清单（5.18.78） — 1. 打开应用 → 左下角/标题栏进「设置」→「关于」。 2. 在「关于」里找到版本号，应该是 5.18.78。 3. 不是这个版本 → 先升级，否则下面几项的结论对不上号。 |
| `docs/notes/ui-pulse-redesign/requirements-audit-2026-11-07.md` | 需求 vs 实现 vs 设计稿 · 全量对账（2026-11-07） — --- |
| `docs/notes/ui-pulse-redesign/review-2026-11-09.md` | 5.19.24 批次 review（2026-11-09） — 范围：v5.19.23..HEAD（配色算法与场景普查、emoji 胶囊四态、托盘未读红、页脚版本号三条、 群任务默认页签、崩溃取证分类）。结论分三类：修了什么 / 记账了什么 / 没发现问题。 |
| `docs/notes/ui-pulse-redesign/tasks.md` | UI Pulse 重构 · 任务台账 — A③ 的 TabBar 是「继承变量」，不是漏改（证据链，三处都能现查）： |
| `docs/notes/ui-pulse-review-2026-11-07/plan.md` | UI Pulse 审查后续可执行计划（2026-11-07） — 配套报告：docs/notes/ui-pulse-review-2026-11-07/report.md 基线：353a634d，审查 worktree /Users/wendongfu/Documents/code/g… |
| `docs/notes/ui-pulse-review-2026-11-07/report.md` | UI Pulse 重构独立审查报告（8130a4ee..353a634d） — 分级口径：Blocker = 用户能稳定撞到且界面不可用；Major = 每次/常见路径可见的回归或守卫失效；Minor = 局部偏差、可记账。 |
| `docs/notes/unslop-review-2026-11-06/light-surface-diagnosis.md` | 亮色表面诊断：到底是阴影、玻璃，还是别的东西 — 不是阴影。 主要不舒服来自"别的东西"——色雾 + 16% 薄纱把 92% 视口的画布压成灰蓝（#eaeef2），并因此把同屏六个"白/灰"面（5 个不同值：237 / 234 / 251 / 246 / 255）拉成多… |
| `docs/notes/unslop-review-2026-11-06/plan.md` | 改造方案（草案）与 Gosslan 专属约束 — --- |
| `docs/notes/unslop-review-2026-11-06/report.md` | gosslan × unslop 只读审查（2026-11-06） — 1. 不是重灾区，属于 unslop 的「light slop / polish mode」。 4px 网格、字号阶梯、字重（400/500/600）、图标集（统一 stroke 1.5，16/18px）、无 UI em… |
| `docs/notes/windows-crash-capture-2026-10-16.md` | Windows 闪退现场取证（2026-10-16） — 为什么先写这份：用户报的形状是 —— 整晚只开着、不发消息也不操作，不崩；崩发生在 收/发消息时，或者他在操作别的应用时，而且可能连带把别家 WebView2 应用一起搞崩。 这个形状在 macOS 上无法复现，也没法靠… |
| `docs/notes/windows-freeze-observability-2026-11-02.md` | Windows 假死取证：新增读数与日志（2026-11-02） — logs/gosslan-crash.log 的 >>> code=HANG ... 现在额外带： |
| `docs/notes/macos-diagnostics-parity-2026-12-06.md` | **macOS 诊断能力对齐**：审核"非本机提交"批次时发现的三类"绿但空转"（`sample_cheap` 在 macOS 返回空、`watchdog_tick` 整函数只对 Windows 编译、`panic_stack` 非 Windows 写死 `frames=0`）与修法 —— mach/libproc 原生读数（零新依赖）、内核压力等级参与压力判据、WebKit 子树与 top-N、`backtrace()` + `_dyld_get_image_header(0)` 的栈偏移、`~/Library/Logs/DiagnosticReports/*.ips` 只读采集；含真机读数、注入验证与仍存在的边界（BLE 外设无真链路、Linux 无栈帧） |
| `docs/notes/windows-minimal-permission-2026-10-15.md` | Windows / X-Lite 局域网连通性：最小权限方案与现场分型 — 生成：2026-10-15 全链路稳定性审计（问题 B 这一族）。 适用：Gosslan 桌面版 Windows 构建（含精简系统镜像，例如各种 "X-Lite"）。 |

## 历史档案（不要通读）

- `CHANGELOG.md` —— 版本历史与已修 bug 根因（查"这里以前修过什么"）
- `docs/stability-roadmap.md` —— 稳定版工作地图 + 漂移事故台账（按节查）
- `docs/version-ledger.md` —— `npm run version:ledger` 生成，**别手改**
- `docs/audit/`、`docs/notes/` —— 带日期的审计证据与排障记录
- `docs/archive/` —— 已归档的架构复审、旧计划、旧验收记录（2026-10-21 清理时移入）

## 已删除（2026-10-21）

- `AI_TASK_HANDOFF_20261012.md`（被 `AI_PROJECT_HANDOFF.md` 取代）
- `docs/ARCHITECTURE-EXPLAINED.md`（自标 v4.2.7 快照，行号全漂）
- `docs/P1-image-out-of-sqlite-overview.md`（零引用的交付说明）
- `docs/strong-reminder-plan.md`（被 `docs/acceptance/strong-reminder-final.md` 取代）

## Rule

If a document conflicts with executable code or tests, do not silently choose one. Report the conflict and determine whether the documentation or implementation is stale.
