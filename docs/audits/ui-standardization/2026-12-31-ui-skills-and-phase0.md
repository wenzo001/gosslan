# Gosslan UI Skills 落地与 Phase 0 执行记录（2026-12-31）

状态：**进行中**。本轮完成了三个项目 Skills、`perf/` 量具修复、关闭态异步面板按需挂载、Naive UI 清理与架构矩阵同步；**尚未完成**生产 WebView 性能基线和 Phase 1/2 的组件标准化项。下文明确区分已证事实与未验证边界。

## 0. 范围与环境

- 基线提交：`main` @ `61318571`（v7.30.1）；本批以 `Version-Bump: patch` 落到 7.30.2，提交见 `git log`。审查时工作区不干净，不声称 clean checkout。
- 环境：Windows NT 10.0.26300.0；Node v26.15.0；npm 11.21.3。
- 证据等级沿用 `gosslan-ui-audit`：E0/E1 静态、源码/构建产物与单测；E2 开发探针（Vite dev + 系统浏览器，无 Tauri CSP）；E3/E4 生产 WebView / 真机。**E2 与 E1 不得当成生产性能或屏幕阅读器结论。**
- 本轮没有重做生产 WebView 的启动延迟、帧时间、INP 或进程内存基线；唯一涉及生产 WebView 的动作是清理后的滚动正确性烟测（结果见 §4）。

## 1. 三个项目 Skills

### 1.1 存放位置与自动发现

- 初版误放在 `.agents/skills/`；`git check-ignore -v` 证实 `.gitignore:40` 忽略了整个 `.agents/`，该位置不会随仓库追踪。已移至 `.dsh/skills/`（`git check-ignore` 无命中，可提交）。
- 当前会话的技能目录已自动出现三项；以 `skill` 工具加载成功，复核返回的 base directory 为 `.dsh/skills/gosslan-ui-audit`。`AGENTS.md` 的注入内容也已更新。
- `AGENTS.md` 新增「项目 UI Skills」：说明三个技能的触发范围、先加载 Skill 再读规范原文、公共组件契约、性能证据边界、冲突处理、与通用技能的分工，以及新增/修改后重做发现与场景验证。

### 1.2 文件与体量

| Skill | 文件 | Bytes | Words |
|---|---|---:|---:|
| `gosslan-ui-standard` | `SKILL.md` | 16,596 | 2,269 |
| | `references/component-map.md` | 6,113 | 806 |
| | `references/verification-map.md` | 4,527 | 579 |
| `reka-ui-best-practices` | `SKILL.md` | 13,625 | 1,759 |
| | `references/primitive-selection.md` | 6,661 | 773 |
| | `references/repo-pitfalls-and-verification.md` | 6,557 | 800 |
| `gosslan-ui-audit` | `SKILL.md` | 13,485 | 1,638 |
| | `references/audit-protocol.md` | 9,036 | 1,087 |
| | `references/report-template.md` | 4,362 | 615 |

三个 `SKILL.md` 均小于 20 KB，frontmatter 只有 `name` 与触发型 `description`；细节下沉到 references，符合 `writing-skills` 的渐进披露约束。三份参考文件在 Skill 正文中以相对路径链接。

### 1.3 场景复测（入口有效性，不等同产品行为证明）

三场只读场景均由独立子 Agent 执行；没有修改产品代码。对照基线与带 Skill 的回答，用于验证「Skill 能不能让 Agent 在实际任务里查到并采用该查的东西」，不是产品运行证据。

- **UI 标准（FavoritePanel 增加“重命名笔记”内联表单）**：基线轮直接建议手写原生 `input` + `.gosslan-field`，没有给出 UI 运行时探针；带 Skill 轮把 `.gosslan-field` 明确记为**有记录的例外**并列出补齐共享 `TextField` 的后续项，同时覆盖状态/ARIA/焦点、中英 locale、`node scripts/check-ui-runtime.mjs --only=favorites`，并声明生产 WebView 未证。
- **Reka（GroupTasksBoard 搜索式成员选择器）**：带 Skill 轮先核对已安装 2.11.0 的 exports（无 `CommandRoot`），采用 `Combobox`/`Popover` 组合、空值 sentinel、`:modal=false`、触发器与 `ComboboxEmpty` 的版本差异，并列出组件/交互测试（明确不做拼音搜索）与真机未证边界。基线轮的逐条对照文本未完整留档，本记录不把它当作量化差异。
- **审计（聊天输入区）**：带 Skill 轮按 E0–E4 分级，记录 revision/dirty 状态，区分静态发现与运行时证据，拒绝把静态扫描说成性能结论或屏幕阅读器结论，并按 `report-template.md` 输出结论、证据、未证项与签核结构。

局限：三场都是**只读计划模拟**，没有实现并运行对应功能；无法证明所有后续 UI 任务都会自动加载 Skill。Skill 中引用的历史功能入口会随代码演化漂移，因此本轮又把已发生变化的 Naive 清理、`perf/` 口径修正同步回了 Skill 参考文件。

## 2. 已落地的方案项

### 2.1 P0：修复过期的 `perf/` 量具

问题（静态事实）：VirtualList 已由 `OverlayScroll` 承载，真正的滚动视口是 `.n-scrollbar-container`；量具仍查询已退役的 `.overflow-y-auto`。旧 `offsetsRebuilds` 又是绑定旧前缀和实现的推导字段，不再是当前虚拟列表的测量口径。

改动：

- `perf/probe.mjs`、`perf/vlist.ts`：滚动容器选择器改为 `#perf-root .n-scrollbar-container`，并更新注释。
- `perf/vlist.ts`、`perf/run.mjs`：移除旧 `offsetsRebuilds` 字段/聚合，churn 输出改用实际存在的 `estimateCalls`；更新相关说明。
- `perf/probe.test.mjs`：新增防漂移断言，确保量具不再引用旧选择器或旧字段，同时断言 `OverlayScroll.vue` 仍存在 `class="n-scrollbar-container"` 这个稳定视口契约。
- `perf/README.md`：顶部增加 2026-12-31 口径修正；明确 2026-10 起的旧数字只作历史，不能当当前量具输出或基线；指出 perf 测试不在 `npm test` 匹配内，需单独运行。

验证：`node --test --experimental-strip-types --disable-warning=ExperimentalWarning perf/probe.test.mjs` → **9 pass / 0 fail**。

未完成：`perf/README.md` 中仍有大量旧实现时期的表格/结论，只是顶部加了总警示，未逐项重写；本轮也没有用修复后的量具重新采生产 WebView 数据。`perf/probe.test.mjs` 尚未接入 CI 或 `npm test`。

### 2.2 P0：关闭态异步面板按需挂载

`src/layouts/ResponsiveLayout.vue`：

- `SettingsPanel`、`ShareDirectory` 改为 `v-if="<open>"` 才挂载。它们此前虽然由 `lazyPanel`（`defineAsyncComponent`）异步加载，但无条件渲染、仅靠 `:open` 隐藏，首屏仍会挂载组件并触发 chunk 加载。
- `ChatSearchDialog` **保持原挂载方式**，不加 `v-if`。实测加 `v-if` 后 `--only=search` 的 full-app 用例失败：路由已经切到 `/favorites/:id`，页面仍残留一个显示“搜索失败”的搜索弹窗。根因未定位前保留既有挂载，不用修改探针来掩盖问题；代码内已注释这一例外。
- 该改动只改变**何时挂载**，不改变 App 入口的静态预载闭包（见 §2.4 的实测：gating 前后都是 32 文件 / 2519 KB raw / 835 KB gzip）。

验证：`--only=search,settingsmobile,share,overlay` 最终 **97/97** 绿（详见 §4）。

### 2.3 P1：清理 Naive UI 与过时架构矩阵

前置确认：全仓源码中 `naive-ui` 只剩 `NaiveRoot.ts`（`NConfigProvider` + `darkTheme`）与 `naiveTheme.ts`；没有任何 Naive 控件在用。`naive-ui` 的组件样式依赖 css-render 在运行期注入 `<style>`，与生产 `style-src 'self'` 约束冲突。

改动：

- `package.json` / `package-lock.json`：`npm uninstall naive-ui`，输出 `removed 19 packages`；不再依赖 `naive-ui`。
- 删除 `src/components/ui/NaiveRoot.ts`、`src/components/ui/naiveTheme.ts`；`src/boot/boot.ts` 去掉 `NConfigProvider` 包装与 `defineComponent/h` 导入，直接 `createApp(root)`。
- `docs/architecture/open-source-replacement-matrix.md`：滚动条行由「Naive Scrollbar」更正为自研 `OverlayScroll`（原生 DOM 滚动 + `ResizeObserver` + `scrollbarAxisGeometry`，保留 `n-scrollbar-*` 稳定类名），并登记 2026-12-31 删除；依赖清单改为现读。
- `docs/design-language/density-and-scroll.md` §4：改为第五版口径，删除 naive token/CSP 前提段落，保留 flex 高度链路与滚动交互约束。
- 同步更新三个项目 Skill 中指向 Naive/旧矩阵/旧 perf 口径的参考文字，避免 Skill 自己变成过期事实源。

验证：

- 构建后 `dist/assets/*.js` 中 `NConfigProvider` 0 命中；仅历史更新说明文本（`releaseNotesSource-*.js`）中保留 `naive-ui` 字符串。源码中也不再有 Naive 导入。
- `platform.test.ts` **24/24**；`npm test` **2789 pass / 0 fail**；`vitest` **18 文件 / 177 pass**；`typecheck:test` 退出 0；`designGuards.test.ts` **412 pass**；`npm run build` 通过。
- 启动预载闭包见 §2.4，从 32 文件 / 2519 KB raw / 835 KB gzip 降到 31 文件 / 2261 KB raw / 755 KB gzip。

未验证：没有测量生产 WebView 的冷启动时间、进程内存或帧时间，因此只能声称**静态预载闭包减少**，不能声称“启动速度提升 N ms”。生产滚动正确性烟测见 §4。

### 2.4 启动预载闭包（同一统计口径）

口径：读取构建产物 `dist/assets/main-*.js` 的 `__vite__mapDeps` 与 App 动态入口预载列表，汇总其中文件大小；gzip 为 Node `zlib.gzipSync` 的单次结果。它统计的是**静态预载闭包**，不是完整下载体积、解析/执行时间或启动延迟。

| 状态 | 文件数 | Raw KB | Gzip KB | 说明 |
|---|---:|---:|---:|---|
| 基线（v7.30.1 工作区，gating 前） | 32 | 2519 | 835 | 含 `topology-C96wuF54.js` |
| Settings/Share `v-if` 后、ChatSearch 保持挂载 | 32 | 2519 | 835 | gating 不改变静态闭包 |
| 异步 GroupTasksPanel 实验（**已回退，未落地**） | 32 | 2390 | 801 | `GroupTasksBoard` 从 App preload 消失 |
| 当前（Naive 清理 + gating） | 31 | 2261 | 755 | `topology-*` 不再在 App preload 闭包；vendor 文件约 559→475 KB raw |

边界：Naive 清理前列表包含 `topology-C96wuF54.js`，清理后 App 预载闭包不再包含 `topology-*`（该 chunk 仍存在于 `dist/assets`，供异步拓扑图使用）；这一变化已按构建产物核对。上表不包含任何生产 WebView 性能结论。

### 2.5 已测量但回退的实验：异步拆 GroupTasksPanel

曾将 `ChatWindow.vue` 的 `GroupTasksPanel` 改为 `defineAsyncComponent` + `v-if="tasksOpen"`。同口径预载闭包从 32 / 2519 / 835 变为 32 / 2390 / 801（`GroupTasksBoard` 从 App preload 消失），证明是有效方向。

回退原因：没有加载/失败态（首次打开可能短暂空白）；现有运行时探针直接挂 `GroupTasksBoard`，没有覆盖从 `ChatWindow` 打开任务面板的异步路径；未验证生产 WebView。为避免把未验证的 UX 回归带进本批，已恢复 `ChatWindow.vue` 原样。

下一步若重做：为面板增加真实加载/失败态，补 ChatWindow 入口的运行时探针（打开、关闭、失败重试、移动端 fallback），再做生产 WebView 验证。

### 2.6 生产滚动烟测的三个假红修复（验证工具，不是产品行为改动）

在生产 WebView2 上跑 `npm run test:ui-scroll:win`（清理后代码、125% 显示缩放）时，连续暴露了三处**验证脚本自身**的问题：

1. **CSP 判据依赖了被我们删掉的 Naive 副作用**：旧判据读 `window.__scrollSmoke.violations`，等待启动期出现一条 `style-src` 的 inline 违规；此前这条违规来自 Naive 的 css-render 注入。Naive 移除后启动期没有任何运行期样式注入，`cspViolations` 为空，判据失败（`actual []`）。这不是“产品不再受 CSP 约束”，而是**判据自身失效**。已改为探针用 `document.createElement("style")` 主动注入一个内联样式并等待 `securitypolicyviolation`，仍判 `directive` 以 `style-src` 开头且 `blocked === "inline"`；`report.cspProbe` 记录 `added/total`。判据逻辑：若 CSP 为空，探针不会产生违规，判据仍会红（本轮未另做“无 CSP”运行负控；最终 E3 实测见 §4）。
2. **125% 缩放下的窗口尺寸换算错误**：`resizeMainWindow` 用 `devicePixelRatio` 乘 360×640，再交给 Win32 `MoveWindow`；本机 125% 下实际把客户区搬到 450×802 CSS px（`moved 464x838 at scale 1.25`），`is-mobile` 已为 true，但 `innerHeight <= 700` 永不满足而超时。这是**验证脚本的既有 DPI 假设**，不是本轮改动引入。已改为先用当前 `GetClientRect` 与当前 `innerWidth/innerHeight` 的实时比值求 Win32/CSS 比例，再按目标尺寸计算 outer window；不再把 `devicePixelRatio` 当 Win32 缩放系数。
3. **嵌套任务详情在入场过渡中间态被测量**：修正 DPI 后第二次运行到短窗详情时为 **42/43**，唯一失败是“nested task detail remains inside viewport”：刚挂载时读到第二层 dialog 的 `bottom=649.6`、`viewH=642`（越界 7.6px）；但随后同一卡片的滚动/几何判据通过，落定后的截图也显示卡片在视口内。这是把动画中间态当成最终布局。已改为连续两次 `getBoundingClientRect()` 读数完全相同的落定态才判，**没有放宽 ±1px 的边界**。修复后第三次运行 **43/43**。

以上三处都改的是 `scripts/check-ui-scroll-win.mjs`（验证工具），不是产品界面代码。`npm run test:ui-scroll:win:selfproof` 更新后 **30/30** 通过（改写 resize 负控、新增 CSP 主动注入接线控、新增“任务详情等落定再量”控；保留 Win32 不改 ACL 的约束）。最终生产烟测结果见 §4。

## 3. 验证命令与结果

除特殊说明外，均在本机 Windows 仓库根目录执行。

| 命令 | 结果 | 证据等级/说明 |
|---|---|---|
| `npm test` | **2789 pass / 0 fail** | Node 测试；不含 `.spec.ts` 与 `perf/probe.test.mjs` |
| `npm run test:unit:vue` | **18 files / 177 tests passed** | Vitest + happy-dom |
| `npm run typecheck:test` | 退出 0 | `vue-tsc -p tsconfig.test.json` |
| `node --test --experimental-strip-types --disable-warning=ExperimentalWarning src/utils/designGuards.test.ts` | **412 pass / 0 fail** | 静态/结构护栏 |
| `node --test --experimental-strip-types --disable-warning=ExperimentalWarning src/utils/platform.test.ts` | **24 pass / 0 fail** | 含滚动条原生内核与反例自证 |
| `node --test --experimental-strip-types --disable-warning=ExperimentalWarning perf/probe.test.mjs` | **9 pass / 0 fail** | 需单独运行，不在 `npm test` |
| `node scripts/check-ui-runtime.mjs --only=search,settingsmobile,share,overlay` | **97/97 绿** | E2：Vite dev + 系统浏览器；不是生产 WebView/CSP 证据 |
| `npm run test:ui-scroll:win:selfproof` | **30/30** | E1 静态/结构自证；覆盖 Win32 不改 ACL、live DPI resize、CSP 主动注入与动画落定等待接线 |
| `npm run test:ui-scroll:win` | **43/43 PASS**（最终构建） | E3 正确性/几何/CSP/IPC 烟测；不测帧时间/INP/启动/内存 |
| `npm run build` | 通过 | 生成本轮最终 `dist` |

未运行：`npm run verify:full`（本轮只跑了上表的定向门禁）；完整验证应在上游推送/发版前执行。`perf/probe.test.mjs` 也没有接入现有 CI 门禁。

## 4. 生产 WebView2 滚动烟测

最终结果：**PASS 43/43**（报告：`test-results/ui-scroll-win/run-2026-12-31T12-41-57-711Z/report.json`，`test-results/` 被 `.gitignore` 忽略、仅本机工件）。

- 构建：两套 smoke exe 均由最终 7.30.2 源码（含 Naive 清理、gating、版本与 CHANGELOG 更新）通过 `npm run test:ui-scroll:win` 重编；修复第 3 个问题后，用 `GOSSLAN_SCROLL_EXE_A/B` 复用同一对 exe 只重跑验证逻辑，避免无意义重编。
- 环境：WebView2 `fileVersion=7.30.2`、浏览器 `Edg/159.0.4402.78`、协议 1.3；Windows 桌面、显示缩放 125%。
- 窗口：`shortResize = "moved 374x678 at scale 1x1 (dpr 1.25)"` → `shortWindow = { width: 360, height: 642, mobile: true }`（目标窄窗达成）。
- CSP：`cspProbe.added` 记录 2 条 `style-src-elem / inline` 违规，说明运行期内联 `<style>` 确实被生产 CSP 拦截；`production boot has no frontend exception`、`production external dist CSS is loaded`、`runtime resources come from dist` 同轮通过。
- 覆盖：启动/隔离数据库、长会话首尾可达与滚轮真实滚动、群文件与嵌套菜单、群任务帮助弹窗、窄窗任务看板与嵌套详情、滚动条几何、IPC 种子与两个实例等 43 条，全部 PASS。
- 边界：脚本明确列出未跑 Android/iOS 软键盘与物理键盘遮挡、高分辨率/行模式鼠标滚轮、Windows ARM64 与多显示器 DPI。**43/43 不是性能通过**：没有测帧时间、长任务、INP、启动延迟或进程内存。
- 失败留档：第一次 26/27（CSP 判据 + DPI 缩放）、第二次 42/43（动画中间态），两次失败原因与修复均记录在 §2.6，没有删减判据或放宽边界来获得通过。

## 5. 明确未完成 / 未验证

1. **生产 WebView 性能基线（P0）**：启动阶段（`window.__gosslan_startup_phases__`）、真实会话切换、消息行更新、滚动帧/长任务/INP、进程内存、IPC/空闲基线均未在本轮重测；`docs/ui-plan.MD` §3 的预算仍只是待校准目标。
2. **真实会话与消息行成本**：没有新的 E3/E4 数据证明 `MessageItem`、隐藏聊天（`keepChatMounted`）、`OverlayScroll` + `VirtualList` 双几何路径的实际成本。
3. **组件标准（Phase 2）**：共享 `TextField`/`TextArea`、Button `loading`/`aria-busy`、Tooltip、PrimaryBtn 护栏等尚未落地；本轮只完成清理与基础设施项，未做大规模组件迁移。
4. **ChatSearchDialog 按需挂载**：例外保留，根因未定位。
5. **异步 GroupTasksPanel**：已回退，未落地。
6. **文档**：`perf/README.md` 只有顶部口径警示，历史段落未逐项清理；`docs/ui-plan.MD` 的 Phase 0 生产基线仍未完成。
7. **真机/其他平台**：macOS、Linux、Android、iOS 未在本轮验证；生产 WebView 只做了 Windows 滚动正确性烟测（43/43，不含性能指标）。

## 6. 下一步建议顺序

1. 按 `docs/ui-plan.MD` A0 在**生产 WebView2** 建立可复跑的启动、会话切换、滚动、内存基线；先验证量具，再引用数字。
2. 为 ChatSearchDialog 定位 `v-if` 失败根因；为异步 GroupTasksPanel 设计加载/失败态与 ChatWindow 入口探针后再落地。
3. 把 `perf/probe.test.mjs` 接入合适门禁（或明确其本地量具定位），逐批清理 `perf/README.md` 过时段落。
4. 进入 Phase 2 公共组件标准化：先 `TextField/TextArea`、Button loading、Tooltip、PrimaryBtn 护栏，再迁移高流量调用点；每项按 Skills 的契约/测试/运行时/生产边界交付。
