# Gosslan UI 标准化与 WebView 极致体验落地计划（v2）

> 日期：2026-12-31
> 状态：可执行的落地基线版（替代同日原稿；原稿备份在 `test-results/ui-plan-original-20261231.MD`）
> 适用：Gosslan 所有 UI 开发、性能优化、组件治理、无障碍整改、发布验收
> 关联文档：[design-guidelines.md](./design-guidelines.md)、[design-language/README.md](./design-language/README.md)、[open-source-replacement-matrix.md](./architecture/open-source-replacement-matrix.md)、[perf/README.md](../perf/README.md)

## 0. 结论摘要

### 0.1 三个判断

1. **Winc 快，核心不在“用了 Rust”这一个标签，而在“不用浏览器运行时”这个架构选择。** Rust 提供无 GC、直接原生事件/渲染的能力；Winc 的界面事件与绘制在 Rust 进程内完成，窗口来自 winit，绘制使用同源 CPUI 渲染器；没有 WebView、DOM、CSS 引擎、JS 运行时，也没有跨 IPC 的热路径。它的快来自架构，不是某个库的魔法。
2. **Gosslan 不能变成 Winc，但可以把 WebView 的体验做到“无感等待、稳定帧、处处一致”。** 当前 WebView2 空白窗口的进程树物理下界约 **342 MB**（`perf/mem-tree.mjs`，2026-12-08），长会话实例约 **1050 MB**；CPUI 800×600 空闲窗口约 28 MB。把 WebView 压到原生内存/启动数字既不可能也不必要。我们要做的是：**消除可感知的空白、卡顿、跳变和交互不一致**。
3. **先测量，再优化；先改最高收益的路径，不做大爆炸重构。** 当前本地性能数据大多来自 **dev server + headless Chromium 的合成夹具**，生产 WebView2 烟测只验正确性（43/43），不测帧时间/INP。没有真实基线，任何“更快”都不能算完成。

### 0.2 先做这六件事

| 顺序 | 动作 | 为什么先做 |
|---|---|---|
| 1 | 建立生产 WebView 性能基线；修复过期的 `perf/` 量具；把启动相位、长任务、rAF 间隔、真实会话切换、内存纳入同一份报告 | 没有真实基线，后续优化无法排序、无法验收 |
| 2 | 收紧启动静态闭包：首屏不挂“关着的”异步面板；拆开 `App → ResponsiveLayout → ChatWindow` 带入的次要面板/拓扑/任务看板 | 启动阶段已经能看到约 2.5 MB raw 的静态闭包；这是首屏最大可控成本 |
| 3 | 复测真实会话切换与消息行更新：`MessageItem` 挂载、`groupReaderIds`/`botSenderOf`、行 props/闭包、`v-memo` 是否值得 | 过去实测单行挂载 11–20 ms，已有缓解但**当前生产值未知**；禁止凭感觉加 memo |
| 4 | 处理隐藏聊天与后台派生：桌面 `ChatWindow` 常挂载；全群 TODO 刷新、滚动几何同步、会话列表全量渲染 | 用户在看联系人/收藏/设置时仍在为聊天付成本；是“偶发卡顿”的高概率来源 |
| 5 | 建立组件契约与缺失公共原语：`TextField/TextArea`、`IconButton`、迁入 `ui/` 的 Toggle、必要的 Tooltip、按钮 loading 状态；先加规则再迁页面 | 当前 361 个原生 button vs 70/83/7 个共享按钮、29 个散落 input；不一致来自缺少标准件与契约 |
| 6 | 清理已确认的遗留：Naive UI / `NaiveRoot` / `naiveTheme`、过时架构矩阵、过期 `perf` 字段；建立项目 Skills 与确定性门禁 | 清理可减少维护面与启动包装；Skills 让未来 Agent 自动遵守 |

### 0.3 明确不做

- **不**把 Gosslan 重写成 Rust 原生 UI / CPUI，也不因为 Winc 快就否定 Tauri + WebView。那是产品级重写，不是本计划的优化范围。
- **不**引入整包重型 UI 组件库（Naive UI、Element Plus、Ant Design Vue、PrimeVue、Vuetify 等）替换现有架构；继续 Vue 3 + Tailwind + Reka UI 无样式原语 + `src/components/ui` 自建封装。
- **不**做全站一次性视觉重设计；不为了“统一”强行合并语义不同的业务组件。
- **不**在 P0/P1 引入 Storybook、ESLint 全量重写或 Stylelint 双轨护栏；先复用现有 `designGuards`、`check-ui-runtime`、构建与发布探针，确有缺口再补。
- **不**用 dev 浏览器、mock 数据、合成 div 行的结果冒充生产 WebView 验收；不降低阈值、不删测试、不把“已知缺陷”写成基线。

### 0.4 冲突处理与设计基准

- **Apple HIG 作为全局设计原则**：清晰层级、克制视觉、可预测交互、自然动效、完整状态与无障碍；但**不机械模仿** Apple 外观、不为了 Liquid Glass 而用 Liquid Glass、不把 macOS/iOS 的习惯强套到 Windows 与 Android。
- **冲突优先级**（从高到低）：
  1. 安全性、功能正确性、无障碍、平台兼容性；
  2. 已明确确认的 Gosslan 产品需求与交互决策；
  3. 经审查确认的 Gosslan 设计系统与组件契约；
  4. Apple HIG 全局设计原则；
  5. Reka UI 官方实现规范；
  6. 通用前端工程最佳实践；
  7. 第三方示例与 AI 自由发挥。
- 现有代码与现有文档**不一定正确**；发现冲突/过时规范时先分析原因并修正，不把历史实现自动当最佳实践。涉及重大产品交互变化且无法从上下文判断意图时，先向用户确认。
- 范围允许“主动改善体验”，但必须以真实用户体验和证据为依据，不追求形式统一，也不牺牲操作效率。

---

## 1. Winc / CPUI 对照：哪些能学，哪些不能学

### 1.1 先纠一个事实

Winc README 说“built with Rust and CPUI”，但当前 **dev 分支**的 `winc-app` 实际只依赖 `cpui-render` 与 `cpui-icons`；完整 CPUI 控件框架并不是 Winc 当前 UI 的实现。Winc 的窗口、事件、视图在 `winc-app` 内；CPUI 是同一团队把渲染器拆出后形成的独立 Rust UI 工具包。两者共享渲染/性能方法论，但不能把 CPUI 的 immediate-mode 整帧模型直接当成 Winc 的内部实现。

### 1.2 Winc 真正快在哪里（证据）

| 机制 | Winc / CPUI 的证据 | 对 Gosslan 的启示 |
|---|---|---|
| **无浏览器运行时** | Winc 为 Rust + winit + CPU 渲染器；macOS 直接写 IOSurface | WebView 的启动、DOM、CSS、合成器成本是物理下界；不要拿原生毫秒数当目标 |
| **按截止时间调度，不空转** | Winc 用 `ControlFlow::WaitUntil`；只有 dirty 且可见才请求重绘；动画跟随刷新间隔 | 事件与视觉更新尽量交给 rAF/截止时间；空闲不轮询、不常驻动画 |
| **只画可见/变化的部分** | Winc 只绘制可见编辑行；CPUI `ui.list` 只构建可见行；100k 行普通滚动 49ms vs list 0.01ms | 虚拟列表必须保留并复测；大列表不要全量 DOM/全量计算 |
| **主线程时间切片** | Winc 搜索首个切片 3ms、后续 8ms；Markdown 布局 4ms 预算，把工作分散到帧间 | 把 Markdown、高亮、排序、富文本解析、折叠等重活切片或移出交互帧；别在点击/输入处理器里一次做到底 |
| **缓存测量/排版结果** | Winc/CPUI 缓存 shape/line/word 结果并有上限；Winc 预览排版有预算 memo | 继续缓存消息高度、文本截断、格式解析；缓存必须有上限和失效条件 |
| **启动做“先可读、后完整”** | Winc 后台并行加载字体/主题/配置/文件，区分 first readable 与 full ready | 启动按“骨架 → 可交互 → 完整数据”分段；不要让 `fullReady` 阻塞首帧 |
| **统一控件与 token** | Winc 用角色化 Palette 和共享控件；CPUI 所有内置控件从同一 Theme 取色、尺寸、动效，焦点环统一 | 视觉一致性必须靠“一个 token 源 + 一套公共控件 + 契约”，不能只靠页面自觉 |
| **有预算和量具** | Winc `xtask/src/bench.rs`：启动 200ms、滚动 p95 2ms、按键 p95 4ms、空闲 50MB；CPUI 有帧预算、trace、帧时间、快照测试 | 预算写成代码和可复跑量具；记录 p50/p95/max、慢帧；不要只做一次性报告 |
| **统一风格检查** | CPUI 有 pixel-reference 快照与测试；Winc 有帧日志/慢帧计数 | 关键页面和控件要有轻量视觉/交互基线；避免“测试全绿但视觉跑偏” |

> 诚实边界：Winc README 的“95ms 冷启动 / 1ms 按键到帧 / 0.6ms 滚动”是 macOS 上的时点数据；仓库里可复跑的预算更宽（200ms / 4ms / 2ms），且当前检出中没有看到 CI 调用 benchmark。它们是“工程预算”的参考，不是 Gosslan 的验收数字。CPUI 的 offscreen 0.1ms 帧也不包含窗口呈现成本，其文档明确说真实窗口会慢数倍。

### 1.3 不能迁移的部分

- **CPU 光栅器、字形/排版引擎、平台 surface、像素级 damage diff、像素 copy 滚动**：WebView 已经拥有栅格化、文本 shaping、合成与层失效；在 JS/WASM 重做只会重复浏览器且失去原生文本质量/无障碍。
- **immediate-mode 整棵树每帧重建、帧内 rebuild until settled**：Vue 是 retained DOM + 异步调度；整树重建会造成 DOM churn/GC。应做 keyed 局部更新，而不是模仿 immediate mode。
- **“一帧内保证提交”**：浏览器有异步 style/layout/paint/composite；我们要定义并测量用户感知的“下一帧反馈”，同时显式呈现 loading/committed 状态。
- **Winc 的绝对内存/启动数字**：WebView2 的物理下界已在上面实测；不要把“≤30MB”之类目标写进 Gosslan。

---

## 2. 当前事实：先承认已经做对的，再列真问题

### 2.1 技术栈与资产（2026-12-31 现读）

- Vue 3.5 + TypeScript + Vite；Tauri v2；桌面 WebView2 / WKWebView，移动 Android WebView / iOS WKWebView。
- Tailwind CSS 3.4 + `src/style.css` 的 `--gosslan-*` 语义变量；`tailwind.config.js` 有字号/颜色/`desktop:`/`coarse:` 变体。
- 交互与无障碍原语：**Reka UI 2.11**（约 30 个组件/模块使用：Dialog、DropdownMenu、ContextMenu、Popover、HoverCard、Select、Switch、Slider、RadioGroup、Toast、FocusScope 等）。
- 公共组件：`src/components/ui/` 共 21 个 `.vue`；全仓 136 个 `.vue`。图标统一走 `lucide-vue-next` + `<Icon>` 注册表。
- 自研：`BaseModal`、`ConfirmDialog`、`OverlayScroll`、`ImageLightbox`、`VirtualList` 等；Reka 不是整包成品 UI，而是可访问原语底座。

### 2.2 已经做对的部分（必须保留，不要推倒重来）

- 已有严格设计/交互护栏：`src/utils/designGuards.test.ts` 覆盖原生 select、Lucide 直接 import、圆角、危险/取消/描边按钮、焦点环、触控热区、滚动稳定、安全区等；这不是“没做标准”，是**标准的执行层**。
- 启动已有 `startupPhases`：`imported → coreReady → routeReady → fullReady`；有内联主题脚本、首屏骨架、lazy panel、冷/热启动分界。
- `VirtualList` 已是 **@tanstack/vue-virtual**；有随速度/视口调整的 overscan、切会话首帧收紧、布局读取合批（`usePreviewColumns`）、保引用防全量 patch（`messageListEqual`/`preserveDeliveryStatus`）、TanStack 锚定和跳转收敛。
- 已有 11 台手动性能量具（长会话、输入延迟、虚拟化自证、内存、缩放、降速、后台、堆、泄漏形状、进程树、CI 账单）；生产 WebView2 滚动烟测当前 43/43 通过（正确性/几何/资源，不是性能）。
- 多窗口、IPC 进度节流、后端缩略图、UI 状态错误分支等已经做了大量工程工作。不能为了“标准化”破坏这些。

### 2.3 当前性能风险（按优先级，来自代码审计）

> 以下是**待用生产 WebView 量具确认的候选**；“风险”不等于“已测出卡顿”。每项都必须先量后改。

| 编号 | 风险 / 证据 | 影响 | 建议的验证 |
|---|---|---|---|
| P0-1 | **启动静态闭包过大**：`App` 静态引入 `ResponsiveLayout → ChatWindow`；`ChatWindow` 直接静态引入 `GroupTasksPanel`、`GroupMemberPanel`、`GroupFilesPanel`、`BotDetailModal`、`ForwardModal`、`MergeCardModal` 等，其静态下游再带入 `GroupTasksBoard`/拓扑。当前 dist 的 App 入口 chunk 约 607KB、vendor 559KB；审计静态闭包约 29 个 chunk / 2.51MB raw / 834KB gzip，App preload 依赖里已出现 topology、GroupTasksBoard | 首屏下载/解析/评估变慢；中等设备更明显 | 生产 WebView2 记录资源 timing、`imported/coreReady/routeReady/fullReady`、首次聊天内容可见时间；对比拆包前后 |
| P0-2 | **关闭的异步面板仍在首屏挂载**：`SettingsPanel`、`ChatSearchDialog`、`ShareDirectory` 用 `lazyPanel` 但无条件渲染，`:open` 只控制内部显示；async 组件会在首屏渲染路径触发加载 | 首屏多拉设置/搜索/分享 chunks，挤占启动带宽与主线程 | 记录首屏请求列表；改为打开时才挂载/加载后测资源与动画 |
| P0-3 | **桌面聊天常驻隐藏**：`keepChatMounted` 桌面恒真，`v-show` 隐藏整个 `ChatWindow`；收消息仍走 reconciliation、watcher、虚拟列表与 store 读取 | 用户在联系人/收藏/设置时仍为聊天主题付费；消息突发时“背景卡顿” | 注入消息，比较聊天可见/隐藏/暂停三种状态的主线程时间与更新次数 |
| P0-4 | **会话切换的真实行成本**：`VirtualList` 注释记录切会话首帧曾挂 22 行、单行 `MessageItem` 挂载约 11–20ms；现已用 tight overscan=2 + `deferLayoutReadsFor` 缓解，但**没有当前生产实测**；`usePreviewColumns` 曾出现 93–406ms patch | 切会话“顿一下”、首帧空白/跳变 | 真实 20–100 条消息、冷/热会话、生产 WebView2 trace；记录首帧、行挂载数、长任务、onUpdated |
| P0-5 | **滚动几何双路径**：`OverlayScroll.onScroll` 同步 `sync()` 读尺寸/写 thumb，`VirtualList.onScroll` 再用 rAF 做几何计算；`measureRowRef` 还会 `getBoundingClientRect()` | 滚动时出现重复读/强制布局，帧预算被吃掉 | 逐帧 trace layout/recalc/style 次数；测 60/120Hz 与慢速/快速滚动 |
| P0-6 | **会话列表未虚拟化**：`ConversationList` 用 `v-for` + `TransitionGroup` 渲染全部会话；`v-memo` 只省 patch，不省 DOM 节点 | 500–2000 会话时首屏、切换、滚动成本随 N 增长 | 造 500/1000/2000 会话，记录挂载时间、DOM 数、long task、内存；再决定窗口化范围 |
| P0-7 | **全群 TODO 反复全量刷新**：`refreshConversations` 与 todo/todo_update 批次都会触发 `refreshOpenTodos()`；后者读所有群 todo 行并在主线程 fold | 群/任务多时，收一条任务或刷新会话就做 O(全部群) 工作 | 记录 `getGroupTodoMessages` 次数、行数、fold 时长；测试只刷新活跃/变更群的增量方案 |
| P0-8 | **每行携带较重机制**：每行挂 `PopoverRoot`，每行 watcher/条件 ResizeObserver；模板每行调用 `chat.groupReaderIds()` 构建 Set、`botSenderOf()` 两次 | 行挂载与重渲染成本被放大，切换/收消息更易掉帧 | 记录每行调用/挂载/更新成本；对比按需挂 Popover、预计算 per-conv 映射后的差异 |
| P0-9 | **页面已“就绪”但数据未就绪**：`App.init()` 后 `chat.init()` 顺序执行；骨架在 `routeReady` 撤除；`chat.init` 注册约 39 个监听后再并行刷新九份数据 | 用户先看到骨架、再看到空壳、再看到内容；首次输入可能落在未完成初始化窗口 | 记录 `fullReady`、首条会话内容、首次输入响应；评估安全的并行化与“骨架不撤空壳” |
| P0-10 | **卡顿不可见**：`uiStall` 只记录 ≥2s long task；没有 50–500ms 的 INP/长任务/掉帧记录 | 用户感觉卡，但日志/指标没有证据；无法定位 | 在诊断/探针中加 50–500ms long task、rAF gap、交互延迟记录（本地优先，不上传） |
| P0-11 | **`perf/` 量具过期**：`perf/vlist.ts`/`probe.mjs` 仍找 `#perf-root .overflow-y-auto`，当前滚动容器是 OverlayScroll；`offsetsRebuilds` 是旧前缀和实现公式；dev probe 的 `runPerf` 用 300 个普通 div 行，不是 `MessageItem` | 旧数字会误导；无法证明当前真实体验 | 先修量具：选择器、字段口径、真 `ChatWindow` 行夹具；旧的 2026-10 README 数字不得作为当前基线 |

### 2.4 当前一致性风险（来自静态审计）

静态扫描全仓 136 个 `.vue`：原生 `<button>` 361 个 vs `PrimaryBtn` 70 / `SecondaryBtn` 83 / `DangerBtn` 7；原生 `input` 30、`textarea` 6；`title=` 563 处、Tooltip 原语 0。**这些不是都要替换**（行内图标按钮、列表行、文本域、`title` 截断兜底等是合理例外），但说明标准件覆盖仍不完整。

| 编号 | 问题 / 例子 | 判断 |
|---|---|---|
| C-1 | 至少 10 处 `Primary` 外观仍手写（如 `MemberCardBody.vue`、`TodoDetailFields.vue`、`ChatWindow.vue`），存在 padding、hover、ripple 不一致；现行护栏管了 danger/cancel/outline，却没管 primary | **P1 补 `PrimaryBtn` 护栏 + 逐处迁移**；允许真正特殊的全宽/行内主按钮登记例外 |
| C-2 | 公共层只有 `SearchField`，没有通用 `TextField/TextArea`；约 29 个 input 散落在业务页，height `h-9`/`h-10`、label/error 处理不一致 | **P1 加 `TextField/TextArea` 契约与基础变体**；先迁高流量表单，保留特殊字段 |
| C-3 | `SettingsToggle` 放在 `components/settings/` 却被用 16 次；Bot DND 用原生 checkbox；`SharePanel` 有手写 checkbox、`ResetSection` 有手写 radio | **P1 把 Toggle 升为公共件并统一二元控件**；保留有业务语义的特殊输入 |
| C-4 | 没有公共 Tooltip；图标按钮的提示常只靠原生 `title`（`ChatHeader` 等） | **P1 先为图标按钮/快捷键提示引入 Tooltip**；截断兜底继续用 `title`，不要无差别替换 563 处 |
| C-5 | 共享按钮没有 `loading`/`aria-busy` 契约，只有 8 处调用方手嵌 Spinner；其余靠 opacity/换文案 | **P1 给 Button 契约加 `loading`**；统一 pending 语义，保留各业务禁用条件 |
| C-6 | `naive-ui` 仍在依赖里，`NaiveRoot` 仍包所有窗口，`naiveTheme` 仍在；实际只剩 `NConfigProvider`/`darkTheme`，没有 Naive 控件；`open-source-replacement-matrix.md` 仍写“滚动条用 Naive Scrollbar” | **P1 确认后清理**并更新架构矩阵；这不只是减包，更是去掉“两套主题”的心理负担。**2026-12-31 已落地**：删除 `naive-ui`/`NaiveRoot.ts`/`naiveTheme.ts` 与 boot 包装；架构矩阵与 `density-and-scroll.md` 已改为自研 `OverlayScroll` 口径；证据见执行记录 |
| C-7 | 重复/过期文档与测试：`perf/README` 部分数字早于 TanStack 迁移；旧前缀和字段仍留在量具里 | **P0/P1 修量具与文档口径**；保留历史事实但明确标“过期，不可引用”。**2026-12-31 量具已修**：滚动容器选择器改 `.n-scrollbar-container`、移除 `offsetsRebuilds`、加防漂移测试（9 pass）；旧 README 数字仍需在专门批次中逐项标注/重测，不冒充当前基线 |

---

## 3. “WebView 极致体验”的定义与预算

### 3.1 四个体验属性

1. **即时（Immediate）**：点击/按键/悬停在一帧内有可感知反馈；没有“点了没反应”。
2. **连续（Continuous）**：滚动、动画、图片加载、收消息不会出现肉眼可见的跳帧、长停顿或布局抖动。
3. **可信（Perceived）**：骨架尺寸正确、内容先于数据就位；没有白屏→空壳→内容的三段闪；错误/空态有出口。
4. **一致（Consistent）**：相同语义控件在不同页面尺寸、间距、状态、键盘/焦点行为一致；不是“看起来像”而是共享 token/契约/测试。

### 3.2 测量协议（先于预算）

- **只在生产 WebView**：release 构建 + 嵌入 dist + 真实 WebView2/WKWebView/Android；开发浏览器与合成夹具只用于定位，不作为验收。
- **参考环境**：至少一台 Windows 参考机（WebView2）、一台 macOS、一台 Android 真机；记录硬件/OS/WebView 版本/分辨率/刷新率/亮暗/语言/缩放。**未测设备写“未验证”，不能用模拟结果代替。**
- **场景**：冷启动、热启动、切回已缓存会话、冷会话首屏、收消息突发（10–100 条）、快速滚动 120 帧、搜索输入、打开/关闭弹窗、图片会话滚动、窗口缩放、主题切换、低端设备（4× CPU throttle 只作参考，不替代真机）。
- **指标**（每次记录 p50/p95/max + 样本数 + 慢事件计数）：
  - 启动：`imported / coreReady / routeReady / fullReady`、骨架出现/撤除、首次会话内容可见、首次输入可响应、首屏资源请求数与字节。
  - 交互：pointer/键到可见反馈、长任务 ≥50ms 的数量/时长、`PerformanceObserver('event')`/INP（可用时）。
  - 帧：rAF 间隔分布、长帧 >25ms（60Hz）/ >16ms（120Hz）数量、掉帧率。
  - 渲染：style/layout/paint 次数与耗时（trace）、强制回流次数、DOM 节点/监听器/定时器。
  - 业务：会话切换时间、消息行挂载/更新数、`getGroupTodoMessages` 次数/行数、IPC 次数/字节/耗时、图片解码/预览请求。
  - 资源：`perf/mem-tree.mjs` 整树、renderer/GPU、JS 堆；空闲 30s 后回落；多批次留存量。
- **取样**：同一机器、同一构建、同一 DB 夹具；连续 3–5 次，报告分布而不是单次最好值；优化前后成对比较。
- **预算制定法**：先测基线，再按 CPUI/Winc 的工程思路，以 **2× 最差 p95** 加安全余量制定预算（保留硬上限）；预算写成代码/文档中的数字并记录制定日期与设备。**不在没有基线时编造“已达成”的目标。**

### 3.3 初始建议预算（Phase 0 后校准，未测前只算目标）

> 这些是面向 WebView 的**起始预算建议**，不是已达成数据；Phase 0 测完后必须重写成可验收数字。

| 维度 | P0 底线（不可退化） | P1 目标（极致） | 说明 |
|---|---|---|---|
| 输入 → 可见反馈（桌面参考机） | p95 ≤ 50ms、p99 ≤ 100ms；无 ≥100ms 主线程阻塞 | p95 ≤ 33ms（约两帧内）、p99 ≤ 66ms | 不含网络/数据库的纯前端路径单列；含 IPC 另记 |
| 连续滚动 | p95 rAF 间隔 ≤ 1.25×刷新间隔（60Hz ≤21ms / 120Hz ≤11ms）；无 ≥50ms long task；>25ms 长帧 <1% | p95 ≤ 刷新间隔 + 2ms；长帧 <0.2% | 用真实 ChatWindow/图片会话，不用空 div |
| 会话切换 | 已缓存会话首帧 ≤100ms；冷会话骨架 ≤50ms 出现、内容 ≤300ms（本地 DB） | 在上述基础上较基线再降 ≥30% | 冷暖分开、真 `MessageItem`、记录挂载行数 |
| 启动 | 无白屏/空白壳；骨架可见 ≤1s；`routeReady` ≤2s；首次聊天内容 ≤2.5s；`fullReady` ≤3s（参考机，冷启动） | 骨架 ≤500ms；`routeReady` ≤1s；首次内容 ≤1.5s；`fullReady` ≤2.5s | 若基线不同，按 2× worst p95 校准后写入；启动预算不等于所有设备 |
| 空闲/后台 | 空闲无周期绘制/无无关轮询；隐藏窗口不持续做可见聊天的工作 | 隐藏 ChatWindow 的更新成本接近 0；恢复后状态一致 | 保留未读/已读/通知语义，不能靠“暂停收消息”作弊 |
| 内存 | 记录空白 WebView2 地板；长会话/图片会话增量不持续增长；空闲 30s 明显回落 | 长会话与图片滚动增量相对基线下降 ≥30%（做不到则登记研究项） | 342MB 地板不能压到 CPUI 的 28MB；不承诺做不到的总量 |
| 低端设备 | 4× CPU throttle 下无 ≥100ms 长任务；功能可用 | 连续滚动 ≥30fps（合成降速参考，不替代真机） | 旧 dev 夹具 4× 降到约 18fps；需用真实聊天复测 |
| 一致性 | 公共控件覆盖主要语义；同一控件跨页面无视觉/键盘差异 | 未登记的标准件绕过为 0；公共组件状态矩阵通过 | 例外必须有理由与记录 |

### 3.4 验收边界

- 未在生产 WebView 测到的，不得写“通过”；只能写“dev 探针通过 / 真机未验证”。
- 性能数字必须附样本数、环境、构建、trace/JSON 证据；单次最好值不算。
- 不以“视觉统一”为由牺牲交互效率/性能；也不以“性能”为由绕开无障碍/错误状态/功能闭环。

---

## 4. 工作流 A：WebView 性能工程（核心）

### A0（P0）建立真实测量能力

1. **修 `perf/`**：把 `perf/vlist.ts`、`perf/probe.mjs` 的选择器改到当前 OverlayScroll 视口；删除或重定义依存于旧前缀和的 `offsetsRebuilds`；用真实 `MessageItem`/`ChatWindow` 夹具补齐“切会话/真实行”测量。旧 README 数字保留但标注历史。
2. **扩生产 WebView2 烟测**（在 `scripts/check-ui-scroll-win.mjs` 的 release dist + CSP + 真 IPC 路径上，不新建另一套应用）：
   - 从 `window.__gosslan_startup_phases__` 读取启动相位；
   - `PerformanceObserver('longtask')`/rAF 记录长任务与帧间隔；
   - 真实会话切换、真实消息行、滚动、打开/关闭面板；
   - 输出 JSON 工件并上传；失败只针对确定性的预算/正确性，不针对机器抖动。
3. **WKWebView/Android**：至少建立可重复的启动/滚动/切换采集方案；若平台工具无法自动化，明确列为“未验证”，并安排真机手动验收。
4. **建立基线报告**（`docs/audits/ui-standardization/` 或 `test-results/` 临时审计目录）：记录设备、构建、样本、p50/p95/max、资源 timing、内存/进程树、已知缺口。**这是 Phase 1 的唯一排序依据。**

### A1（P0）启动与首屏

- **审计浏览器加载闭包**：以生产构建的实际资源请求为准，而不是只看源码 import。拆开 `App/ResponsiveLayout/ChatWindow` 的静态闭包；把不会首屏显示的 `GroupTasksBoard`、`GroupTasksPanel`、`GroupFilesPanel`、`GroupMemberPanel`、`BotDetailModal`、`ForwardModal`、`MergeCardModal`、拓扑等改为按需加载（动态 import + 按需挂载）；对错误/加载态保留现成组件。
- **关着的 async 面板不要挂**：`SettingsPanel/ChatSearchDialog/ShareDirectory` 用 `v-if="open"` 渲染（或等价门控）并验证打开动画、焦点、返回键、Escape；`AddFriendModal/GroupCreateModal` 评估是否也异步加载。不能为了首屏删掉已有打开/关闭动效而不验证。
- **启动顺序**：区分 `app.init()` 与 `chat.init()` 的依赖；能在不破坏错误恢复/未读/权限前提下并行的读取要并行；`routeReady` 不能撤掉一个随后露出空白壳的骨架；记录“骨架→首屏内容→可交互”的时间线。
- **字体/首帧**：保留内联主题与首屏骨架；避免 FOUT/字体换行导致首帧布局跳动；字体相关预算和测量进入基线。
- **验收**：生产 WebView2 资源 timing + 启动相位；拆包前后同机同 DB 对比；功能回归（启动错误/权限/版本不匹配/恢复提示）全部保留。

### A2（P0 测量，P1 修复）会话切换与消息行

- 先测真实会话切换：分别测“已缓存整页”“冷会话”“切回会话”“收消息突发”。记录真实挂载行数、首帧时间、`MessageItem` mount/update 次数、长任务、可见行与 overscan。
- 已有缓解（tight overscan=2、`deferLayoutReadsFor`、保引用）继续保留并纳入基线；**不要重复加一层 memo**。
- 可做的候选实验（按测量结果决定）：
  - 稳定行 props/事件处理器，避免每个渲染周期生成新对象/闭包导致所有可见行重 patch；
  - 把每行重复计算的映射（`groupReaderIds()`、`botSenderOf()` 等）提升为会话级 computed/Map；
  - 按需挂载 `PopoverRoot` 等重机制；拆分超长 `MessageItem` 中不常变化的分支；
  - 只有在 `onUpdated` 次数和 VDOM patch 成本证明有效时，才讨论 `v-memo`/`shallowRef` 等局部优化；每次实验都要有前后读数。
- **验收**：真实切换 p95 与长任务、切会话首帧 DOM/行数；不得以“代码看起来更优”关闭问题。

### A3（P0 测量，P1 修复）滚动路径与布局

- 用 trace 量化每帧的 Layout/RecalcStyle/脚本时间；合并 `OverlayScroll` 的 scroll 同步与 `VirtualList` 的 rAF 几何计算，明确**每帧只有一个几何 owner**；避免在 scroll handler 里写后读/读后写造成的强制回流；跳过未变化的 reactive thumb 写入。
- 保留 TanStack 虚拟化/动态测量/锚定；不要在未测之前换回手写实现。
- CSS/阴影：全屏层级允许阴影但不要每行堆重阴影；已禁止 `backdrop-filter`，继续守住；仅对 `transform/opacity` 做动画；对 `content-visibility` 的使用要有真实收益与可达性/查找兼容性验证。
- **验收**：滚动 trace、长帧计数、滚动期间消息到达不出现连续掉帧；外层与内层滚动行为不变。

### A4（P1）隐藏聊天与后台工作

- 验证桌面 `ChatWindow` 隐藏时仍付出多少成本；优先**暂停不可见聊天的视图更新/重派生**（不是停止收消息/丢未读/丢已读）。可以用“数据仍更新、视图聚合/延迟 patch”的模型，但必须保留未读、@、通知、回执、搜索等语义。
- 恢复可见时一次性对齐最新快照；验证不会因暂停导致消息丢失、未读不清、虚拟列表位置错乱或重复回执。
- 同样检查其他隐藏页（Topology、GroupTasksBoard、Settings）和定时器；空闲 5s 内无多余帧。
- **验收**：隐藏/可见/恢复三态对比；长时间隐藏后内存/节点不增长；未读/已读/通知回归测试。

### A5（P1）大列表与派生数据

- **会话列表**：先测 500/1000/2000 会话；若无明显问题可延后，若成本随 N 增长则引入窗口化/虚拟化（保留拖拽、选中、TransitionGroup 的视觉/键盘行为）。不能凭“列表看起来长”就改。
- **全群 TODO**：测 `refreshOpenTodos()` 的 IPC 行数、fold 时间与触发频率；将“会话列表刷新”和“任务批次”触发的全量读改为活跃群/变更群的增量，保留未读徽标一致性。单飞/合并已有逻辑继续用。
- **其他派生**：按同样方式检查 `ConversationList` 排序/高亮、收藏分页、任务看板归档行；优先改“每次全量”的派生，不先动已正确虚拟化的列表。

### A6（P1/P2）内存与图片

- 现状：WebView2 空白窗口 342MB 地板，长会话 1050MB；58 图会话滚动整树 +228MB，后端缩略图降低了 IPC/解码字节但**没有**降低 WebView 渲染内存（渲染器仍 +128MB）。
- 行动：
  - 使用 `perf/mem-tree.mjs` 做改前/改后按角色归因；关注 renderer/GPU 与共享内存，而不是只看 JS 堆。
  - 检查滚动后光栅/合成层与分配器高水位；验证“减少滚动区域复杂度/层数/阴影/图片并发”等假设，逐项量测。
  - 保持后端缩略图、缓存上限、释放时机；不要为了降数字破坏图片清晰度/预览体验。
  - 内存优化没有把握时，**登记为研究项并给出数据**，不虚假宣称“已解决”。

### A7（P1）事件/IPC/空闲

- 关键热路径事件（消息、文件进度、已读、文件完成、更新器状态）检查合并/flush 频率与 payload；保持现有进度节流，避免每个进度事件都触发全量列表刷新。
- 高频副作用改为 rAF/批次；空闲时不跑无意义定时器/动画；隐藏窗口不重绘。
- 关键 IPC 记录调用次数、p95 耗时、payload 字节；禁止用“感觉卡”当判断依据。
- 长任务诊断：`uiStall` 的 2s 阈值只用于“卡死提示”，另加本地 50–500ms 长任务/掉帧的诊断采样（有界环形缓冲/日志限流，默认不上传）。

---

## 5. 工作流 B：设计系统与组件契约

### B1 三阶段落地，不推倒重来

1. **冻结 token**：颜色/语义、字号/行高、间距、圆角、控件高度、图标尺寸、边框/阴影、透明度、动效时长/缓动、层级、安全区、触控热区、平台差异。保留现有 `--gosslan-*` 与 Tailwind 字号/变体；合并语义重复的 token，**不要为完整而造无使用的变量**。
2. **公共组件先立契约，再迁页面**：`src/components/ui/` 仍是唯一公共层；每个公共组件有用途/变体/状态/交互/无障碍/响应式/动效/性能/测试契约。契约优先由类型、实现、测试表达，文档只保留非显然规则。
3. **再全仓审计与迁移**：按 C 节风险排序，不按文件目录平均铺开。每个批次跑相关测试 + 真实界面验证；不允许一次性替换后才发现回归。

### B2 公共组件清单与优先级

| 组件/能力 | 现有状态 | 决定 | 优先级 |
|---|---|---|---|
| `PrimaryBtn / SecondaryBtn / DangerBtn` | 已有；无 loading；Primary 仍被手写绕过 | 增加 `loading`/`aria-busy`（保留 disabled 语义）；补 primary 护栏 | P1 |
| `TextField / TextArea` | 缺失；29 个散落 input / 6 个 textarea | **新增**：标签/占位/错误/禁用/尺寸（至少 compact/default）与焦点/边框契约；不要强制覆盖特殊搜索/多行编辑器 | P1 |
| `IconButton` | 大量原生图标按钮 | **新增**：统一可访问名称/热区/hover/focus；必须传 `aria-label`，图标由 `Icon` 提供 | P1 |
| `SettingsToggle` | 在 `settings/`，16 次使用 | 迁入 `ui/` 并保持向后兼容 re-export；统一 Reka Switch；检查原生 checkbox/手写 checkbox/radio 的合理例外 | P1 |
| `Tooltip` | 缺失，563 个 `title` | **先做图标按钮/快捷键提示场景**；截断 `title` 保留；不批量替换 | P2 |
| `SearchField` | 已有 | 保留；确认与 TextField 的职责边界，不强行合并 | — |
| `BaseModal / ConfirmDialog / ActionSheet / ImageLightbox / EmojiPicker / ContextMenu` | 已有且承担复杂语义 | 保留并补契约/测试；不把它们改成通用万能组件 | — |
| `StatusBlock / Spinner / Skeleton` | 已有 | 保留；统一 loading/empty/error 的语义与尺寸 | — |

**不新增**：通用 `Card/List/Form` 大一统封装、只为“目录完整”的组件、把所有原生控件机械换成 Reka。Reka 用来解决可访问交互，样式与产品语义留在自建层。

### B3 Reka UI 使用规范（版本锚定）

- 以当前安装的 Reka UI 2.x 与 WAI-ARIA APG 为准；升级版本前先读 release notes 并复跑相关交互探针。
- 用原语处理键盘/焦点/roving focus/Portal/碰撞/关闭语义；不重复手写 `role=menu`、焦点循环、点外部关闭；除非现有原语确实不覆盖（记录理由）。
- 受控/非受控、`asChild`、`Portal/Teleport`、`z` 层级、`Esc`/返回键、焦点归还必须有测试；弹窗必须有可访问标题（`DialogTitle`，视觉隐藏时用 `sr-only`）。
- 不用 Reka 替代原生 input/textarea 的基本输入能力；不因“用了 Reka”而添加不必要的 Provider/组件层。
- 生产 CSP 仍是硬约束：不引入运行时注入 `<style>` 的库/组件。

### B4 护栏升级

- 在现有 `designGuards.test.ts` 上扩展，优先用 `@vue/compiler-sfc`/AST 读组件结构，减少容易误判的文本正则；但不要为了 AST 重写所有已有效的护栏。
- 新增规则候选：
  - Primary 外观的 `<button>` 绕过 `PrimaryBtn` → 报，例外登记（全宽行、特殊业务按钮）；
  - 公共表单字段绕过 `TextField/TextArea` → 报，例外登记（搜索框、文本域编辑器、特殊受控字段）；
  - 公共按钮缺 loading 时的自绘 Spinner → 提示/拦截（按组件契约）；
  - 图标按钮缺可访问名称、tooltip 语义；
  - 新组件必须登记契约/测试，不留“孤儿组件”。
- 所有例外集中登记（组件/文件/理由/期限），不靠散落注释或放宽全局阈值。护栏必须带正反例自证，避免空转。

### B5 清理与文档同步

- **Naive UI**：确认无静态/动态引用、无主题依赖后，删除 `naive-ui`、`NaiveRoot.ts`、`naiveTheme.ts` 与 `boot.ts` 包装；跑启动/内存/主题测试；更新 `open-source-replacement-matrix.md`（滚动条当前是自研 OverlayScroll）。**2026-12-31 已执行**：`npm uninstall` 报 removed 19 packages；四文件删除/boot 去包装；`platform.test.ts` 24/24、构建与预载闭包已复测；`open-source-replacement-matrix.md` 与 `density-and-scroll.md` 已更新。生产 WebView 启动/内存复测尚未在本轮重跑，列作未证边界。
- 清理 `NoteImage` 这类已删除组件的残留引用/死代码；更新 `perf/README` 的过期数字口径；保留历史事实但加“已过期，不可引用”。
- 新增长期规则写回 `design-guidelines.md`/`design-language/`，本计划只负责落地；不要把计划文档变成唯一规范源。

### B6 组件验证环境（Storybook 决策）

- **当前决定：不在 Phase 0/1 引入 Storybook。** 现有 `check-ui-runtime.mjs`、`designGuards`、Vitest/@vue/test-utils 与生产 WebView 烟测已能覆盖关键行为；Storybook 会引入额外依赖、构建与 CSP/样式隔离问题，且容易和真实 Tauri 壳产生差异。
- 若 Phase 2 需要组件目录/独立展示，先做一个 **dev-only 轻量 Playground**（复用现有 Vite/Tailwind 与探针；不进入生产构建/体积），覆盖组件状态、主题、尺寸、zh/en、键盘/焦点、错误/空态。
- 只有确认轻量方案无法满足展示/协作需求，才评估 Storybook，并提交收益/成本/隔离方案后再引入。

---

## 6. 工作流 C：全仓 UI 一致性审计与功能闭环

### C1 审计范围与方式

- 全量资产清单：公共基础组件、业务复合组件、页面级组件、Reka 原语使用、原生控件、手写交互、组件依赖/引用、token 使用、重复实现、废弃组件/依赖、平台特殊场景。
- 使用自动扫描得到分母（组件/原生控件/绕过/title/事件），再由人工按风险抽样与真实交互确认；**不能仅凭静态统计判断“好/坏”**。
- 审计维度：实现一致性、视觉一致性、交互一致性、UX/Apple HIG（按平台适配，不机械套 macOS/iOS）、性能/边界。
- 记录真实运行证据：截图、DOM/Computed Style、键盘/触控/滚动操作、多窗口、深/浅主题、zh/en、缩放、错误/空/加载态。无法自动判断的写人工结论与未验证边界。

### C2 问题治理顺序

1. 基础组件/设计系统本身的问题（契约缺失、共享件缺陷）。
2. 全局 token/主题问题。
3. 重复组件与标准件绕过（Primary、TextField、Toggle、loading）。
4. 交互/焦点/无障碍问题。
5. 页面视觉/布局不一致。
6. 性能/边界（按 A 节测量排序）。
7. 废弃代码/依赖/过期文档（Naive、perf、matrix）。

每一批改动都要：列出受影响调用点 → 先写/更新契约与反例 → 改代码 → 相关组件测试 + 真实界面验证 → 回归相关业务闭环 → 记录证据。不要一次大范围替换。

### C3 功能完整性（最高优先级，原 13 章压缩保留）

- 不允许因 UI 标准化/性能重构丢失入口、快捷键、右键/长按、状态反馈、数据/协议/跨平台能力。
- 修改前先建立功能基线：页面/窗口/入口/操作/状态转换/跨页面联动/正常与异常路径/已有缺陷；区分原有缺陷与本次回归。
- 每项必测链路：入口 → 理解 → 发起 → 后端正确执行 → 状态反馈 → 结果正确展示 → 数据保存/同步 → 继续操作；失败还要验证反馈、状态一致、重试/取消/返回/恢复。
- Mock/组件单测不能代替真实业务闭环；真实设备/平台无法验证的，明确写未验证，不得用模拟通过代替。
- 不得通过删测试、降标准、扩白名单、隐藏问题、改错基线获得通过；功能不完整或体验严重退化，都不算验收。

---

## 7. 工作流 D：自动化检查与质量门禁

### D1 复用现有体系

- 保留并完善：`npm test`（含 `designGuards`、契约/行为测试）、`npm run verify:full`、`npm run test:ui-runtime --only=...`、`npm run test:ui-scroll:win*`、`perf/*`、生产 WebView2 烟测、CI `Verify`/发布门禁。
- 不为同一规则再建一套 ESLint/Stylelint 规则；先扩现有护栏。确需 ESLint/Stylelint 时用于现有系统难覆盖的语法/样式层，并避免与 `designGuards` 重复报警。

### D2 分层门禁

| 层 | 内容 | 触发 | 原则 |
|---|---|---|---|
| Fast/PR | 类型检查、相关 Vitest、`designGuards` 子集、受影响 UI 的运行时探针；不跑全量重活 | 每次 PR/本地提交前 | 分钟级；不阻塞无关改动 |
| Full/CI | `verify:full`、全量测试、构建、清单/护栏；生产 WebView2 correctness smoke | 主干/标签 | 确定性形状/契约/泄漏/无障碍硬失败 |
| Perf lane | 生产 WebView 启动/交互/滚动/切换/内存；同一参考机、release 构建、真实夹具；保存 trace/JSON | 版本候选/夜间/发布前 | 预算超标阻止发布；机器抖动不作为单元测试红灯 |
| Release | 功能闭环 + visual/interaction/a11y + 性能对比 + 跨平台 + 未验证清单 | 发版 | 独立复核；没有证据不得放行 |

### D3 性能预算门禁规则

- 预算按第 3 节制定，写入脚本/文档；记录设备、构建、样本数、p50/p95/max。
- 同一机器/构建成对比较；运行 3–5 次，取分布；不取单次最好值；基准和阈值都保留历史。
- 形状/泄漏/无障碍/静态契约是硬门禁；性能预算在可重复的专用 lane 里判，避免共享 CI 抖动造成假红；**但预算超标仍是发布阻断项**。
- 任何放宽阈值、增加白名单、跳过场景都必须有负责人、原因、到期复核；不允许为了让测试绿而改错误基线。

### D4 最低新增检查清单

- 生产 WebView2 性能 trace（启动相位/资源/长任务/rAF/切换/滚动）；WKWebView/Android 至少一份可复跑方案或明确未验证。
- `perf/` 修复：滚动选择器、真实行夹具、删除过期公式；`perf/README` 标注历史/当前口径。
- 组件契约测试：新增 TextField/TextArea、IconButton、Toggle、loading；键盘/焦点/ARIA/禁用/加载/空错误态。
- 视觉基线：至少高流量页面 × 亮/暗 × zh/en × 正常缩放的关键状态；避免把错误视觉当基线。
- 无障碍：在运行时探针中加 axe-core 或等价规则（按实际依赖评估），并保留人工键盘/焦点/读屏检查。
- 诊断：50–500ms long task/掉帧采样，限流、默认不上传。

---

## 8. 工作流 E：项目 Skills 与文档

### E1 三个项目专属 Skills（作为入口/索引，不复制规范）

1. **`gosslan-ui-standard`**（所有 UI 开发/修改/重构）
   - 触发：改 `.vue`、样式、token、公共组件、布局。
   - 内容：先读 `design-guidelines.md` 与相关 `design-language/*`；先查 `components/ui` 与契约表；新组件先定契约；选择 Reka 原语而非手写交互；遵循 token/图标/i18n/性能预算；完成后跑哪些检查。
2. **`reka-ui-best-practices`**（公共交互组件 / Reka 任务）
   - 触发：涉及 Dialog/DropdownMenu/Popover/Select/Switch/Slider/Toast/FocusScope 或新增交互组件。
   - 内容：锚定已安装版本与官方文档；原语选择/组合/`asChild`/受控与 Portal/层级/焦点/键盘/ARIA；CSP 约束；测试要求；常见禁止模式。
3. **`gosslan-ui-audit`**（UI 审查/重构/发布验收）
   - 触发：审查、重构、发布前。
   - 内容：审计协议、证据要求、组件/token/视觉/交互/a11y/性能检查、真实界面/真机边界、输出模板、反例自证；不得以静态统计代替真实体验。

- 更新 `AGENTS.md`（或实际项目级规则入口）：所有 UI 任务先加载 `gosslan-ui-standard`；Reka 相关加载第二项；审查/发布加载第三项。创建后用 Agent 实际发现/加载验证，不能只放文件。
- 可复用本会话已安装的 `frontend-ui-engineering`、`apple-design`、`accessibility-engineering`、`browser-testing-with-devtools`、`code-review-and-quality`、`performance-optimization`、`source-driven-development`；项目 Skills 聚焦 Gosslan 特有契约与入口，避免重复教程。

### E2 文档治理

- 长期规范：`design-guidelines.md`（视觉/交互/排版/动效/性能预算）、`design-language/`（设计语言与术语）、`open-source-replacement-matrix.md`（库选择与替代记录）、本计划（落地路线与验收）。
- 本计划批准后，把长期有效的性能预算/测量协议沉淀到 `design-guidelines.md` 新章节（或独立 architecture 文档），避免计划文档成为唯一真相源。
- 临时审计报告/截图/性能对比放 `test-results/audits/ui-standardization/` 或项目约定的临时审计目录；完成后可删除，不进入正式规范。
- 不新增大量互相重复的说明文档；更新时优先改唯一来源。

---

## 9. 分阶段落地路线

> 时间为粗略工作量估计，不是承诺；顺序以 Phase 0 测量结果为准。每阶段结束都要能独立验收、可回退。

### Phase 0：测量与基线（约 3–5 天）

- 做：修 `perf/`；扩生产 WebView2 性能 trace（启动相位/资源/长任务/rAF/真实切换/滚动/内存）；跑真实参考机；建立基线报告；盘点组件/契约/原生控件分母；确认 P0 清单；备份当前 `ui-plan`（已做）。
- 不做：大规模改视觉/组件/主题；不先改性能代码。
- 退出标准：一份可复跑的基线；每项 P0 有数据与场景；预算表按基线校准；未验证平台/设备列明。

### Phase 1：启动与交互硬伤（约 1–2 周）

- 做：按基线落地 A1（启动闭包/关着的面板/启动顺序）；A2 的真实切会话实验与必要修复；A3 滚动几何单一 owner；A4 隐藏聊天暂停/降载；A5 的 TODO/会话列表按测量结果决定；修 `uiStall` 可观测性。
- 不做：全仓组件迁移；不引入 Storybook/新框架。
- 退出标准：生产 WebView 的启动/切换/滚动/隐藏聊天的前后对比；P0 底线达标或有明确边界；功能/错误/无障碍回归通过。

### Phase 2：组件标准与高频一致性（约 2–3 周）

- 做：B1 token/契约；B2 的 TextField/TextArea、IconButton、Toggle、loading；B3 Reka 审查；B4 护栏扩展；B5 Naive UI 清理与文档修正；迁移高流量页面（聊天输入/设置/收藏/任务等），不要全仓一次替换。
- 不做：无差别 Tooltip 化；无差别替换所有原始 button/input；不强行合并特殊组件。
- 退出标准：公共契约/组件测试/静态护栏通过；主要页面标准件覆盖率与例外表；Naive 清理完成；生产性能不退化。

### Phase 3：全仓审计与门禁固化（约 1–2 周）

- 做：全页面/窗口/弹窗/状态审计；视觉/交互/a11y/性能验证；项目 Skills 落地并验证可加载；D 节门禁接 CI（快/全/性能/发布分层）；独立审查；更新长期文档。
- 退出标准：第 10 节验收；未解决项有负责人/原因/风险；最终报告包含真实测量与未验证边界。

### 持续

- 每次 UI 改动先查契约/护栏；性能预算随版本对比；每季度审查例外/白名单/依赖；不要把本计划完成后又回到“加一个组件就上线”。

---

## 10. 最终验收标准（Definition of Done）

### 10.1 功能与业务

- [ ] 所有当前功能入口/操作/快捷键/右键/长按/状态反馈保留或有经确认的改进。
- [ ] 重点业务闭环（聊天、文件、群任务、搜索、设置、通知、多窗口、重连）走真实业务验证，不靠 mock 成功。
- [ ] 正常/异常/边界/快速操作/低端设备场景有记录；原有缺陷与本次回归已区分。
- [ ] 真实设备无法验证的明确标注原因和剩余风险。

### 10.2 性能

- [ ] 生产 WebView 基线/前后对比（启动、切换、滚动、交互、内存）有可复跑证据。
- [ ] 第 3 节 P0 底线全部达标；P1 目标有量化结果或明确未达成原因。
- [ ] 无 ≥50ms 长任务侵入核心滚动/输入路径（P1 目标）；低端/4× 降速有数据。
- [ ] 无未解释的内存/监听器/DOM 持续增长；WebView2 地板的限制被如实记录，不承诺原生数字。
- [ ] `perf/` 与生产 WebView 烟测口径对齐，旧过期数字不再被引用。

### 10.3 一致性与体验

- [ ] 公共组件契约、状态矩阵、键盘/焦点/ARIA 测试通过。
- [ ] 主要页面标准件绕过为 0（例外有登记）；无未经批准的视觉回归。
- [ ] 弹窗、菜单、选择、开关、按钮 loading/disabled/error 行为跨页面一致。
- [ ] Apple HIG/平台习惯审查完成；未机械套用 macOS/iOS 习惯到 Windows/Android。
- [ ] 组件 Playground/验证环境（若建立）不进入生产体积。

### 10.4 工程与治理

- [ ] 确定性 UI 门禁、全量 `verify`、性能预算门禁均可在真实入口运行并发现对应违规。
- [ ] 项目 Skills 能被当前 Agent 正确发现/加载；`AGENTS.md` 已更新。
- [ ] 文档唯一来源明确；过时文档/依赖/组件已清理或登记。
- [ ] 独立审查（Apple/交互、组件架构、Reka/a11y、性能、测试/门禁、跨平台）基于真实代码/运行结果完成。
- [ ] 不存在通过删除测试、降低门槛、扩大白名单、伪造基线或隐藏失败获得通过的情况。

---

## 11. 交付物与执行顺序

最终交付不止报告，而是：

1. 当前 UI/性能架构与真实基线报告（含 Winc/CPUI 对照结论与 WebView 物理边界）。
2. 修订后的设计 token/组件契约/公共组件资产清单与例外表。
3. 按 Phase 落地的性能优化与组件整改（每批带前后证据）。
4. 新增/更新的 Skills、`AGENTS.md`、规范文档与过时文档修正。
5. 分层自动化门禁（快/全/性能/发布）与可复跑命令。
6. 视觉/交互/无障碍/性能/功能回归结果、未验证边界与剩余风险。

**执行纪律**：先理解，再测；先测量，再优化；先契约，再迁移；每批验证，不一次铺开；不为了形式统一牺牲功能、性能或可访问性；功能完整性与真实用户体验是最终标准。

---

## 附录 A：Winc / CPUI 参考与事实核查

- Winc: https://github.com/DEEIX-AI/Winc （dev 分支检出于 2026-12-31）
  - README：Rust + CPUI；公布指标与构建/运行说明；当前 dev 的 `winc-app` 依赖 `cpui-render`/`cpui-icons`，不是完整 CPUI 控件框架。
  - `xtask/src/bench.rs`：启动 200ms、滚动 p95 2ms、按键到帧 p95 4ms、空闲 50MB 等预算（benchmark 为开发者调用，当前检出未见 CI 强制）。
  - `app/winc/events.rs`：`ControlFlow::WaitUntil`、按需 redraw；`app/animation.rs`/`lifecycle/window.rs`：刷新节奏；`lifecycle/damage.rs`：局部 damage；`view/editor/area.rs`：可见行绘制；搜索/Markdown 时间片；`winc-theme`/`view/controls.rs`：统一主题/控件。
- CPUI: https://github.com/DEEIX-AI/cpui
  - `README.md`：原生 CPU UI 框架；空闲 28MB；即时模式；40+ widgets；同一主题/焦点环。
  - `docs/design.md`：帧模型、只画变化、稳定帧零分配、组件标识。
  - `docs/performance.md`：预算表、2× worst p95 制定法、可见行列表、`CPUI_TRACE`/帧 trace。
  - `docs/theming.md`：所有内置 widget 从 Theme 取值，同高/同焦点环/同动效来源。
- 重要边界：Winc/CPUI 的指标是 macOS/特定版本的时点实测；不能直接作为 Gosslan 验收值。Gosslan 仍坚持 Vue/WebView 路线，只迁移工程原则。

## 附录 B：Gosslan 现行证据与命令索引

- 视觉/交互规范：`docs/design-guidelines.md`（0–14 章）；`docs/design-language/*`；`docs/architecture/open-source-replacement-matrix.md`（Naive 滚动条行已于 2026-12-31 更正为自研 OverlayScroll）。
- 护栏：`src/utils/designGuards.test.ts`（静态/结构/反例自证）；`src/utils/*.test.ts`、`src/components/**/*.spec.ts`。
- 运行时探针：`scripts/check-ui-runtime.mjs`（`--only=favorites,a1a3,fieldcontrast` 等）；`scripts/check-ui-scroll-win.mjs`（生产 WebView2 正确性/几何/资源）；`scripts/check-ui-scroll-win.mjs --selfproof`。
- 性能量具：`perf/README.md`（11 台；旧数字口径仅作历史）；`perf/run.mjs`、`perf/latency.mjs`、`perf/mem-tree.mjs`、`perf/heapDelta.mjs`、`perf/background.mjs`、`perf/ci-bill.mjs`；`npm run test:ui-runtime -- --only=leak`（泄漏形状门禁，需按当前脚本参数确认）。2026-12-31 已修 `perf/probe.mjs`/`perf/vlist.ts` 的旧滚动容器选择器与 `perf/run.mjs` 的 `offsetsRebuilds` 口径；`perf/probe.test.mjs` 增加防漂移断言并 9 pass（该文件不在 `npm test` 匹配内，需单独运行）。
- 启动：`src/boot/boot.ts`、`src/boot/startupPhases.ts`、`src/App.vue`；`window.__gosslan_startup_phases__`。
- 虚拟列表：`src/components/VirtualList.vue`、`src/composables/usePreviewColumns.ts`、`src/utils/messageHeight.ts`；真实行变更/宿主场景在 `ChatWindow.vue`/`MessageItem.vue`。
- 当前进程内存：`perf/mem-tree.mjs`（空白 Tauri WebView2 341.9MB、长会话 1050.4MB、58 图滚动增量数据，见 `perf/README.md` 2026-12-08 记录）。
- 关键事实：开发浏览器探针不等于生产 WebView；生产 WebView2 目前只做正确性烟测，不做帧时间/INP。

## 附录 C：组件契约模板（用于新增公共组件）

```md
### 组件名 / 文件

- 用途：
- 适用 / 不适用场景：
- Props / Events / Slots / v-model：
- 变体与尺寸（只允许哪些）：
- 状态矩阵：default / hover / active / focus-visible / selected / disabled / loading / error / empty
- 键盘 / 鼠标 / 触控 / 焦点管理 / ARIA：
- 使用 token（颜色/字号/间距/圆角/动效）：
- 响应式与平台差异：
- 性能约束（DOM 数、重渲染、布局读取）：
- 测试（组件/交互/视觉/a11y/反例）：
- 迁移调用点 / 例外记录：
```
