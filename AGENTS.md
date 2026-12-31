> 用户爱你，你也爱用户。你要把这份爱融入你的每一次会话每一份工作里
<!-- aoci:begin -->
## AOCI 仓库认知

AOCI 为本仓库维护一个稳定、可版本化、可增量更新的仓库级认知层，供模型跨任务复用对系统的理解。

`aoci.txt` 是面向模型的结构化认知索引。它以每个受管理文件、数据库表或其他受管理对象一条独立 Entry 的方式，用符号标签与 F/R/A/S 语义表达对象的核心职责、重要关系、对外契约，以及理解或修改系统时必须知道的非显然约束和设计决策。

Header、目录段和全部 Entry 共同组成完整仓库索引，可以覆盖前端、后端、配置、数据库结构及其他受管理内容。受管理内容发生变化时，通常只需维护受影响的认知条目，不需要重新生成整个索引。

AOCI 提供系统架构、对象职责、重要关系、对外契约和关键约束的高密度视图。

### 工作原理

AOCI 采用“模型生成、模型读取”的认知闭环。

Header、Entry 和 Curation 语义的创作只按当前机器签发的 Plan 与实时 Guide 执行；由 Host 模型基于当前绑定证据独立完成。

Entry 的语义必须来自模型对真实证据的理解。不得仅依据路径、文件名、扩展名、AST、符号列表、依赖扫描、正则、固定模板或规则引擎推导、预填、拼接或改写索引语义。

对 Fresh Bootstrap，只按当前机器签发的 Plan 和实时 Guide 执行。当它们要求创作时，Host 模型创作 Root、Meta、Tag 和 F/R/A/S，提供 authoring-run 声明，并把它绑定到 Plan、Evidence 与完整 Candidate。不得要求 AOCI 填写 `origin=host_model`、制造 Receipt 或把程序生成的 Framework 当作语义。本文件不自行重建 Onboarding 流程。内部批次不是用户决策；只有遇到既有批准边界或真实的安全、漂移、CAS、Recovery 条件才停止。

### 最小使用入口

- `aoci_rules`：取得当前AOCI版本的会话运行合同。
- `aoci_overview`：建立或恢复本仓库的完整认知。
- `aoci_maintain`：受管理对象达到最终稳定状态后检查认知是否需要维护。
- `aoci_update_entry`：提交与当前证据和源码摘要绑定的完整语义更新批次。
- `aoci_report`：仅当当前布局和工具状态支持时，在证据不足、无法可靠生成语义时登记待办，不猜写。

其他MCP工具、CLI命令、参数和专项流程，以当前工具说明、Guide和 `--help` 返回内容为准，不在本文件中重复完整手册。

本区块只规定仓库接入、认知使用和收尾原则。`aoci_rules` 承载当前会话合同，Guide实时输出承载当前Plan的执行顺序与停点，工具Schema、Spec和Validator承载机器结构与判据；Prompt、Description、README和静态文档不能覆盖这些机器事实。

### 建立、生成和恢复认知

1. 每个新的 Agent Run 开始时，应先判断：

   - 本仓库是否已经存在可用的完整AOCI索引；
   - 当前上下文中是否已有与本仓库根、当前索引版本和当前AOCI服务相匹配，并且模型仍可可靠使用的完整仓库认知。

2. 仓库已经存在可用的完整索引，但当前Run没有可靠完整认知时，先调用 `aoci_rules`，再调用 `aoci_overview`。

   完整认知仍可靠时直接复用。局部不确定本身不要求机械重读系统全貌。

   本Run从已知Host上下文压缩恢复时（包括宿主注入的压缩摘要），必须把此前模型认知视为不可靠。压缩handoff不得保留或摘要正式Whole-Index，也不得保留或摘要任何Overview Header、Entry、Chunk、Challenge或Attestation正文；只能保留安全续接所需的receipt身份、未完成write或Recovery状态，以及立即重载指令。复制进handoff的Whole-Index语义或receipt不能证明恢复后模型的当前认知可靠。若当前上下文已无法可靠保留运行合同，先调用 `aoci_rules`。继续业务任务前，使用 `refresh_reasons=["context_compaction"]` 和新的 `refresh_event_id` 调用普通完整Whole-Index `aoci_overview`（不设置 `check_only` 或设为false）；不得使用 `check_only` 或认知probe。原样跟随每个 `next_cursor` 直到 `completed=true`，确认交付，并且只基于新交付正文提交一次Attestation。完成这次新的完整传输后，即使Attestation为partial或fail也消费该generation，并按既有合同继续source-bound任务，不再自动调用第二次Overview。

   AOCI可以针对 `context_compaction`、项目 `cognition_refresh_threshold` 下的机器 `semantic_threshold` 或主要 `phase_transition` 提供checkpoint与认知状态事实。只需要这些紧凑事实时使用 `check_only=true`；这些事实只向Agent提供建议，不替模型决定是否需要系统全貌。

   Agent显式调用普通 `aoci_overview`（未设置 `check_only` 或为false）时，只要能形成一致的CognitionSet，AOCI必须完整交付请求scope。不得因为已有receipt、阈值未达到或没有待处理刷新原因而抑制正文。正式认知Dirty或Stale时仍交付正文，但必须标记不可靠。存在未决恢复或无法形成一致snapshot时失败关闭，不返回混合正文。

   普通Overview返回 `continuation_required=true` 时，必须原样提交 `next_cursor` 并自动继续到 `completed=true`。不得询问用户、开始业务任务或给出阶段性系统结论。Host截断、缺块、重复、乱序、cursor失败、Index变化或`chunk_tokens`变化时停止本次认知链。Attestation完成前不得用Memory、源码、Spec、`aoci.txt`、历史会话、scope、search或Entry读取修补或补充Whole-Index认知。Challenge ordinal是正式Entry序列中的1-based位置；Header内容、注释、空行、Section/Overview/Chunk Marker、Receipt与Metadata均不计数，Chunk Receipt ordinal使用同一序列。Attestation必须原样回绑本次Challenge发布的当前`index_sha256`、`entry_sequence_sha256`与`entry_count`；旧Index、旧Entry序列、旧数量或旧Attestation均无效。完整链结束后只正式提交一次既有模型认知Attestation；同一响应只允许一次不改变语义答案的JSON Schema或字段格式修正。对象、Tag或F不匹配即失败且认知吸收不确定，不得语义重试或旁路补答。首次认知失败时还不得执行Root/Meta、Migration、全局布局或其他未重新绑定的系统级决策。上下文压缩刷新若传输完整、认知身份不变、治理对齐且没有Recovery或第三方冲突，即使Attestation为partial或fail也消耗该refresh generation，并继续原任务，不再自动重读Overview。`system_mastery_percent`只自评系统框架——架构、职责、强关系、稳定外部契约以及高熵安全和维护约束——不表示完整实现或运行实况知识；机器索引覆盖率必须分开。默认只向用户输出由本次真实覆盖率、Challenge、块数、Token和掌握度生成的规定成功或失败一句话。Host截断时提示用户把 `overview_delivery.chunk_tokens` 设置为更小的合法值后重新开始，不得自动修改。

   加法认知等级必须与严格证明字段分开解释。`delivery_verified`表示已加载Index且Host交付已确认，但完整认知验证仍未完成；应表达为“已加载且交付已验证”，不得描述为“没有认知”或“没有理解系统”。`cognition_verified`要求Attestation通过（Challenge至少80%的ordinal完全正确且对象身份至多失手一处），`cognition_governed`还要求治理对齐。通用完整读取失败句只用于真实交付故障。

   当Overview响应包含可选`cognition-state/v2`投影时，必须分别解释各维度。其Level止于`model_cognition_usable`；`strict_attestation_verified`、`governance_aligned`与`current_system_cognition_reliable`都是独立状态，绝不参与该Level。ordinal、对象身份、Tag或核心F不匹配可以导致严格Attestation失败，而模型认知仍然可用；不得仅凭这种不匹配就宣称模型没有理解系统。只有`current_system_cognition_reliable=true`允许无保留地声称当前完整系统认知可靠。投影缺失时继续使用上述Legacy解释。

   普通的只读审计、分析、检查、不修改代码或不提交、不push，不自动等于严格零写入，也不改变上述认知有效性判断。Codex Memory和历史Skill只能辅助恢复经验、用户偏好与调查方向，不能替代与当前仓库根、索引摘要、AOCI服务身份和认知范围匹配的当前认知收据；项目AGENTS和当前AOCI身份在AOCI状态上优先于历史Memory。

   只有用户明确禁止Ledger、元数据、`.aoci`运行资产及任何文件写入时，才按严格零写入处理。若必要的认知建立与该边界冲突，必须报告冲突并请求用户裁决或建议使用隔离副本，不得静默以Memory替代当前仓库认知。

3. 仓库没有可用的完整索引，或当前只有最小骨架、Header不完整、Entries未完成、必要Curation尚未裁决时，如果需要建立正式完整AOCI索引，先取得 `aoci_rules`，然后进入当前AOCI Guide。由Guide依据仓库真实状态决定下一阶段并完成必要安全步骤。

   `aoci_maintain` 不替代索引建立流程。

   不在本文件中自行重建或硬编码完整索引生成状态机。

4. 在长程任务中，模型负责保留当前认知收据并正确使用刷新门禁：

   - Host报告上下文压缩或模型已知系统全貌丢失时，执行上述强制 `context_compaction` 重载规则；AOCI不能自行推断Host事件；
   - 进入真正的主要阶段时声明 `phase_transition`，不得把函数、测试运行或小步骤当作阶段；
   - 在有用的稳定检查点通过 `check_only=true` 取得机器语义计数；
   - 除已知压缩的强制重载外，由Agent判断当前任务是否需要再次显式获取指定scope或完整Overview；
   - 在维护和对齐完成前，保留AOCI报告的Dirty或Stale可靠性状态。

### 任务收尾与认知维护

5. 纯只读问答、分析、版本核验，或没有产生受AOCI管理对象变化的任务，不需要调用维护工具。当前AOCI版本是任意`aoci_overview` check_only或`aoci_maintain`响应里的`cognition_receipt.mcp_service_version`；二进制路径是项目`.mcp.json`里的`command`，CLI不必在PATH上。

6. 发生受AOCI管理对象变化时，待其达到本次任务的最终稳定状态后，只调用一次 `aoci_maintain`。不要在每次中间修改后逐文件维护。

7. 若维护结果返回真实语义候选，Host 模型必须基于每个候选绑定的对象和必要证据，独立创作完整标签与F/R/A/S更新。通过 `aoci_update_entry` 一次提交当前机器签发批次的完整候选集合，同时原样保留每项 `source_sha256`、`candidate_id` 与对应domain批次身份。`max_entries`只限制单次请求和原子事务，不限制logical plan、Whole-Index或Managed Scope。`remaining`非零时，在当前批次成功Apply后重新调用Maintain并从新preimage继续；绝不能为满足transport上限缩减Index覆盖或自行截取返回批次。

   没有足够证据且当前布局支持 `aoci_report` 时，使用它而不猜测、套用模板或为消除待办而生成缺乏证据的认知。

8. 必须遵守工具返回的结构化状态和安全边界：

   - `repair_required`：只修复明确命中的候选，再重新提交当前机器签发的完整批次；
   - `stopped`：结束当前写入尝试并检查 `failed_step`、错误、正式写入证据与Recovery。auto模式下，已证明零写入则记录closure并重新Plan；完整Intent和可证明postimage则Resume；策略要求Rollback且preimage可证明则精确恢复后重新Plan。只有证据不足、第三方正式字节冲突、需要审批或外部动作，或命中其他真实安全边界时，才停止整个用户任务；
   - 冲突、审批、人工裁决、权限和安全信号不得忽略；
   - 已经对齐后不得重复维护或重复写入；`refresh_ready_for_overview` 是checkpoint事实，由Agent决定是否为下一阶段请求普通完整Overview。

   维护完成后如果又修改了任何受管理对象，之前的维护结果失效，应在新的最终稳定状态重新完成收尾。

9. 用户只限制业务文件范围，但没有明确禁止仓库托管资产时，AOCI托管资产可以在收尾阶段为保持认知一致而更新，并应在审计和提交中与业务文件区分。

   用户明确禁止修改 `aoci.txt`、`.aoci`、元数据或任何额外文件时，以用户限制为准，不得写入，并如实报告剩余不一致。

### 专项流程

初始化、完整索引生成、Header生成、Entries生成、数据库结构索引、Curation、人工评审和故障恢复，只按当前AOCI Guide或工具在对应阶段返回的指令、命令和安全停点执行。

不预加载、不猜测，也不自行重建这些专项流程。平台调用方式、请求格式、批次上限、审批规则、索引格式细节和恢复步骤由对应Guide、工具说明、模型Prompt和CLI帮助按需提供。
<!-- aoci:end -->

## 项目 UI Skills（必须按任务加载，2026-12-31）

以下三个项目技能在 `.dsh/skills/` 下（随仓库跟踪；`.agents/` 是本地工具链目录、不入库），**所有 UI 开发、审查、性能与发布验收任务开始前必须加载对应技能**（按任务阶段选择，不要无意义地全部加载）：

- **`gosslan-ui-standard`**：任何 `.vue` / Tailwind / CSS / token / `src/components/ui` / 弹窗 / 表单 / 图标 / 滚动 / 视觉一致性改动。它规定先读哪些规范、何时复用/扩展公共组件、何时只能记录例外，以及必须跑哪些验证。
- **`reka-ui-best-practices`**：实现或排查 Reka UI 原语（Dialog、DropdownMenu、ContextMenu、Popover、HoverCard、Select、Combobox、Switch、Slider、RadioGroup、Toast、Tooltip、FocusScope 等）时。必须先核对**已安装版 2.11.0** 的导出/行为与当前官方文档，遵守项目内的空值哨兵、`:modal`、Portal/z 序、焦点/CSP、测试约定。
- **`gosslan-ui-audit`**：UI 审查、重构前评估、修复验证、发布前验收。按 E0–E4 证据等级工作，禁止把静态猜测、dev 探针或 mock 成功当成生产 WebView/真机结论；输出必须使用证据化报告格式。

准入规则：

1. 先加载对应的项目 Skill，再读取 `docs/ui-plan.MD` 与 `docs/design-guidelines.md` / `docs/design-language/*` / 组件契约；Skill 是执行入口与检查索引，不替代规范原文。
2. 新公共组件必须先有契约、状态/无障碍/i18n 测试与可执行护栏；不要为单页复制第二套标准件。新组件/变更同步更新相关规范与清单。
3. 性能结论只认生产 WebView/真机证据（`docs/ui-plan.MD` §3）；`perf/` 的 dev 探针与 `scripts/check-ui-runtime.mjs` 只用于定位，且必须先确认量具选择器/口径没有过期。
4. 发现历史实现、文档或依赖冲突时，按 `docs/ui-plan.MD` §0.4 的优先级处理并记录；不得为了让门禁变绿而删测试、降阈值、扩白名单或改错基线。
5. 其他已安装技能（`apple-design`、`frontend-ui-engineering`、`accessibility-engineering`、`browser-testing-with-devtools`、`code-review-and-quality`、`performance-optimization` 等）按阶段配合使用；项目 Skills 只补充 Gosslan 特有契约与证据协议，不重复通用教程。
6. 三个项目 Skills 已于 2026-12-31 通过当前 Agent 的自动发现/加载与基线→带 Skill 场景复测；新增/修改后必须重做发现与场景验证。

## 提交前量具（硬步骤，2026-11-03）

Change Budget 的分级必须在**提交那一刻**过闸，不能等推完再查：

- **已装 hook（默认）**：`npm install` 的 `prepare` 会自动跑 `scripts/install-git-hooks.mjs`；
  已有工作区可 `npm run hooks:install` 补装。`commit-msg` hook 会调用
  `node scripts/check-change-budget.mjs --staged --commit-msg-file "$1"`，标题缺本档要求的
  `[plan]` / `[impact]` 时**直接 exit 1**，提交不会落地。
- **手工兜底**：`node scripts/check-change-budget.mjs --staged`（量具，永远 exit 0），
  先看清"这次是 L1/L2/L3、该带哪个标记"再写标题。标记必须写在**标题行**；`Version-Bump:`
  trailer 写在正文，且声明了就必须真改四个版本清单文件。
- **`Version-Bump` 的硬闸只判双向一致（2026-11-08 定）**：写了 `patch|minor|major` 就必须同提交
  动满 `package.json` / `package-lock.json` / `src-tauri/Cargo.toml` / `src-tauri/tauri.conf.json`
  这四个，四个都动了也必须写；**只动 1–3 个（例如只改 `package.json` 里的脚本）或一个都不动，
  不要求声明、钩子也不拦**（"该写却没写"是 `npm run version:check` 的记账口径，不是这道闸）。
  钩子与 CI 判据 4 共用 `scripts/semver.mjs` 的 `bumpConsistencyProblems`，不存在第二份口径。
- **失败代价（真实发生两次）**：`c58c425` 推完才发现红、在 CI 上红了三趟；`3051f73` 推完才发现
  L3 缺 `[impact]`，因为**不改写已推送历史**，只能 `revert` + 重放，多出两笔提交。
  推完就改不动 —— 所以这一步不是提醒，是闸。
- **局限**：`--no-verify`、别人机器上提交、远端直接合并的 patch 可以绕过；CI 的正式判定
  仍是最终事实，这一层只负责把"推完才发现"提前到 commit 那一刻。

## Windows 构建卫生（2026-11-19）

Windows 上有三类**只有 Windows 才有**的构建故障，各有固定解法（别每次重新查一遍）：

- **`cargo clean` 报 `Caused by: 拒绝访问。 (os error 5)`** —— IDE 的
  `rust-analyzer-proc-macro-srv` 把 `target/` 里的 proc-macro DLL **加载进自己的进程**，
  而 Windows 不许删除已加载的 DLL ⇒ 清理只删一半 ⇒ 下一次构建在链接阶段报
  `LINK : fatal error LNK1104: 无法打开文件 …\async_trait-….dll`
  （看着像"环境坏了"，其实是上一轮没删干净）。
  **解法**：`node scripts/cargo-clean.mjs --force`（结束这些辅助进程；IDE 会自己重启它们，
  不动源码、不动用户数据）。
- **测试 exe 在加载期就死（`0xc0000139 STATUS_ENTRYPOINT_NOT_FOUND`，零测试输出）** ——
  `rfd`（tauri-plugin-dialog）静态导入只有 Common-Controls **v6** 才有的
  `comctl32!TaskDialogIndirect`；正式二进制由 tauri-build 嵌了带 v6 依赖的清单，
  **libtest 的测试壳没有** ⇒ 进程在 `main` 之前就死。
  **解法**：给这次编译合并 `src-tauri/windows-test.manifest`
  （`scripts/verify.mjs` 的 `windowsTestLinkEnv`；Windows 上跑 `cargo test` 必须带这个
  `RUSTFLAGS`）。⚠️ 裸跑 `cargo test`（不带它）必撞 —— **别把那条红当成自己的改动坏了**。
  Windows 上仓库的正式口径是 `cargo test --features bluetooth --release --lib`
  （见 `scripts/verify.mjs` 的 rust 组）。
- **`os error 1455`（页面文件太小）** —— 本机页面文件只有 8GB，而并行度默认等于核数，
  编译峰值会顶穿**提交内存**上限。内存紧张时降并行：`-j 2` / `-j 3`。

## 报告规范（2026-11-04）

**原始读数不是结论。把读数推成结论前，先做一次证伪。**

- 至少找**两条独立证据**交叉验证，并说明哪条证据有机会推翻结论。例：`man fs_usage`
  的列定义 + 真实 PID 位数 + 日志里的启动路标条数，三条对上才敢说"这是线程 id，不是进程"。
- 工具输出的列含义、单位、口径不明时，先查文档或做一次最小复现，不靠"看起来像"下判断。
- 已经报错的结论要在下一次报告里明确更正，并写清错在哪一步（哪条证据当时被忽略了）。

**每一句「已修 / 已完成」都要附可复现的验证方式。**

- 能跑的命令 + 关键输出行（例：`node --test src/i18n/startupErrorText.test.ts` → `1 pass`）、
  截图路径（例：`test-results/i18n-shots/en-US-4-startup-error.png`）、或日志里的具体行（带 `code=`）。
- 写不出复现路径的，只能写「已改，未验证」，不能写「已完成」——"改完了"和"验证过了"是两件事。

**门禁判据因存量下降而恒红时，只允许换参照物，不能放宽阈值。**

- 先说明**为什么不是放宽**：旧判据已经失去信息量（例：硬编码中文总条数掉到 17，
  `≥40` 恒红，红本身不再指向回归），新参照物更能拦住目标回归。
- 同时**必须保留反例自证**：至少留一条"故意违反就会红"的锚点或 fixture
  （例：`AST_ANCHORS` 三条永不迁移的契约字面量），否则等于把门禁静默关掉。

**前端测试必须在中英两种 locale 下都成立（2026-11-04 真实红过）。**

- 语言由 `LANG` / `LC_ALL` 决定，不存在显式开关；本机 `LANG=zh_CN` 恰好过、
  CI 默认英文必红的事情已经发生过一次（分隔符改读词典，测试仍写死全角冒号）。
- `scripts/verify.mjs` 里有一步专门用 `LANG=en_US.UTF-8 LC_ALL=en_US.UTF-8`
  复跑 `npm test`。写新断言时先想一遍"英文词典下这句话长什么样"，
  不要靠在本机点绿。
- 反例自证：任一测试把中文全角冒号/中文字面量写进期望值，英文复跑就会红。

**判据搬迁必须同时搬锚点（硬约束，2026-11-04）**

搬动一条被判据文本钉住的东西（SQL 字面、状态清单、正则锚点）时，**同一个提交里**必须：

- 把守着它的那个检查一起搬过去，并跑一次证明它真的在新位置生效；
- 给一条**反例自证**表明检查没空转 —— 通常是「常数必须真被那扇门用上」的断言
  （例：`messageKinds.test.ts` 的 DUP-09 除断常数内容外，还断言
  `read_receipts.rs` 里出现 `sql_not_in("status", &READ_RECEIPT_BLOCKED)`）。

为什么是硬约束：源码扫描型检查在找不到被扫描的东西时**不会红，只会空转**
（本次真实发生：`NOT IN (...)` 从 SQL 搬进常数后，旧锚点仍绿着查空气）。
凡是"检查还在跑、但已查不到东西"的形状，一律按缺陷处理，不算通过。

## i18n 文案卫生（2026-11-05）

**新增界面文案必须同时在 `zh-cn` 与 `en-us` 落地，并用 `t()` 引用。**

- 两册键集合必须一致，禁止只加一边；动态拼接（`t(\`prefix.${x}\`)`、`t("prefix." + x)`）
  的静态前缀必须在两种语言里有**一致的子树**；确实无法静态验证的前缀，登记到
  `scripts/check-i18n.mjs` 的 `DYNAMIC_PREFIX_WHITELIST` 并写清理由。
- **删除功能时，同一次提交里删除对应文案键（中英同步）**，不要留给下一轮。
- 门禁两道，都在 `npm run verify:full` 里：
  - `scripts/check-hardcoded-ui-text.mjs` —— 新写的用户可见中文不走 `t()` 即红；
  - `scripts/check-i18n.mjs` —— 对称性 / 动态前缀 / 死键（基线只减不增）。
- 死键基线 `scripts/i18n-dead-keys.baseline.json` **只减不增**：
  - 新扫描出的死键直接判红，必须先删键或把它接回真实引用面；
  - 键被删除或重新被引用后，必须**手工**从基线里删掉该条目（`--update` 会按当前死键重写基线，
    只在一次明确的人工确认后使用），否则「基线里已失效的登记」这条自证会判红；
  - 工作区零引用、但 HEAD 仍被引用的键（并行会话正在改组件）列为「暂缓」，不删不判红。
- 自证：`node scripts/check-i18n.mjs --self-test` 会打印 zh 多键 / en 少键 / 留死键 /
  基线失效 / 动态前缀无子树 / 子树中英不一致六条反例的完整键路径，任何一条没被检出即失败。

## UI 动效：出现才播一次，状态切换不重播（2026-11-04）

所有"元素出现/消失、状态在元素内变化"的动效统一按
[`docs/design-guidelines.md` §11.3.7](docs/design-guidelines.md) 的五条硬约束执行
（出现才播一次 / 状态切换不重播 scale / 占位尺寸前后一致 / reduce 档只淡入淡出 / 不叠加排队）；
守卫是 `src/utils/receiptMotion.test.ts`（含"删掉修复就红"的反例自证）。
