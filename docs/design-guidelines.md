# Gosslan 视觉与交互规范（UI Design Guidelines）

> Version: 1.3 · 2026-10-24  
> 依据：Apple Human Interface Guidelines 与 WWDC25「Get to know the new design system」  
> 的 **Shape & Concentricity**、语义色与交互态取向（iOS 26 / Liquid Glass 时代）。
>
> **强制条款**：**后续所有新功能，如果没有特殊要求，一律按本规范执行**；  
> code review 时按本文末尾的自查清单核对。要偏离必须显式说明理由并写进改动描述。

---

## 0. 三条总原则（与上面对齐）

1. **形状表达密度与层级**，不是装饰。同一层级用同一档圆角；不要到处都圆。
2. **同心**：嵌套面的内圆角必须与外圆角同源（见 §2.3）。不允许内角被夹扁或外翻。
3. **系统拥有窗口形状**：应用**不自己画窗口圆角**（见 §5）。

---

## 1. 圆角规范

### 1.1 三类形状（先选类，再选值）

| 形状                    | 用在哪                   | 本应用对应                  |
| --------------------- | --------------------- | ---------------------- |
| **固定半径**              | 紧凑、密集的控件（默认选择）        | 列表行、导航项、按钮、菜单项、气泡      |
| **胶囊 `rounded-full`** | 半径 = 高度一半；高强调、需要"可点"感 | 头像、在线状态点、未读徽标、圆形图标按钮   |
| **同心**                | 嵌套面：内圆角 = 外圆角 − 内外间距  | 菜单项在菜单里、格子在选择器里、卡片在面板里 |

> Apple 对 macOS 的补充：**小/中等密度的控件保持圆角矩形即可**，不必强行胶囊化。  
> 因此本应用**没有**把普通按钮改成胶囊——这是有意保留，不是遗漏。

### 1.2 圆角梯度（唯一来源：`src/style.css`）

> **2026-11-20 更正**：下表数值此前停留在 Pulse 改版前的旧梯度（4/6/8/12/16），与
> 唯一事实源 `src/style.css` 的实际 token（6/8/10/14/20）不符，已据实同步。
> 完整梯度现为 **6 / 8 / 10 / 14 / 20**，另有输入外壳专用 `--gosslan-radius-2xl`=22px。
> 统一标准见 [`docs/COMPACT-STANDARD.md`](COMPACT-STANDARD.md)。

| Token                   | 值      | 用途                             |
| ----------------------- | ------ | ------------------------------ |
| `--gosslan-radius-xs`   | 6px    | 内联小色块：@提及、行内代码、搜索高亮            |
| `--gosslan-radius-sm`   | 8px    | 紧凑控件：下拉项、工具条按钮、小徽标            |
| `--gosslan-radius-md`   | 10px   | 标准控件：列表行、导航项、菜单容器、输入框、设置行   |
| `--gosslan-radius-lg`   | 14px   | 浮层与卡片：弹层、设置分组、代码卡片            |
| `--gosslan-radius-xl`   | 20px   | 大面板：模态、资料卡、品牌底盘              |
| `--gosslan-radius-2xl`  | 22px   | 输入外壳专用（与内部 8px 内距保持同心）        |
| `--gosslan-radius-pill` | 9999px | 胶囊（等同 `rounded-full`）          |

语义别名（保留旧名，值统一来自上表）：`--gosslan-avatar-radius`=pill、`--gosslan-item-radius`=md、`--gosslan-bubble-radius`=20px（= xl）。

**用法**：一律写 `rounded-[var(--gosslan-radius-md)]`，不要写 `rounded-lg` 这类 Tailwind 字面值——  
字面值无法全局调，也看不出"这一档是给谁用的"。方向变体同理：`rounded-t-[var(--gosslan-radius-md)]`。

### 1.3 同心公式（最容易出错的一条）

```
内圆角 = 外圆角 − 内外间距          （结果 < 0 时取 0）
```

> 举例一律用 token + 公式表达，不写会漂移的字面 px（数值以 §1.2 表为准）。

| 场景        | 外                | 间距        | 内（正确）                              |
| --------- | ---------------- | --------- | ------------------------------------ |
| 右键菜单项在菜单里 | 菜单容器 `radius-lg` | `p-1` 4px | `calc(radius-lg − 4px)`              |
| 表情格子在面板里  | 面板 `radius-xl`   | `p-2` 8px | `calc(radius-xl − 8px)`              |
| 代码卡片在气泡里  | 气泡 `bubble-radius` | 0（卡片贴边） | 与气泡同档，仅上方成角 `rounded-t-[…]`       |

> 若容器设了 `overflow-hidden`，子元素不画圆角也可以（容器会裁）；但只要子元素自己画了圆角，  
> 就必须按公式取值——否则会出现 Apple 明确禁止的"**内角外翻**"（内比外还圆）。

### 1.4 文字与图标的"视觉对齐"（光学对齐）

排版盒对齐 ≠ 看起来对齐。**半行距会把文字墨迹往下推**：
`font-size: 11px` 的行盒在 `line-height: 1.5` 时是 16.5px，墨迹顶边落在行盒顶下方约 **3.7px**
（中英文同样存在，实测 3.0–4.0px）。当文字与一个**图标/头像并排**时，这个偏移就会读作"文字低了一截"。

规则：

- 并排的图标与文字，**行盒顶 = 图标顶**（flex 行默认就是如此，不要额外加 `items-center` 去"居中"文字行）。
- 需要"贴顶"时，用 **`leading-none`**（行盒 = 字号）消除半行距，而不是用负 margin 硬拽。
- 改行高必然改变行盒高度 → **同时把高度估算法里的常量改掉**（`utils/messageHeight.ts`），
  否则虚拟列表会错位。示例：群聊昵称行 `leading-none`(11) + `mb-[7px]` = 18 = `NICKNAME_ROW` ✓。

### 1.5 红线

- ❌ 新增字面值圆角（`rounded-lg` / `border-radius: 8px`）——必须用 token。
- ❌ 内圆角 ≥ 外圆角（外翻）。反例（本次已修）：菜单容器 8px + `p-1`，菜单项却用 6px。
- ❌ 给**窗口根容器**加圆角（见 §5）。
- ❌ 同一层级混用不同档位（例如列表里既有 6px 又有 8px 的同类行）。

---

## 2. 交互态规范（hover / press / focus）

iOS 的取向：**hover 必须克制**（只做轻微加深/提亮，**不做位移与缩放**——密集列表里位移会让"行在跳"），  
而且**必须有 press 态**，否则按下去像没反应。

| 态         | 规则                           | 实现                                                                        |
| --------- | ---------------------------- | ------------------------------------------------------------------------- |
| **hover** | 中性面加深；危险/警告用语义 token         | `hover:bg-[var(--gosslan-hover)]`、`hover:bg-[var(--gosslan-danger-soft)]` |
| **press** | 全局统一压暗/提亮，不需要逐个写             | `src/style.css` 的 `button:active` / `[role=button]:active` 全局规则           |
| **focus** | 见 §2.4：**非文本控件**用键盘焦点环；**文本输入类**用边线变色 | 全局规则 + `--gosslan-focus-ring`                                             |

### 2.4 焦点提示：文本输入类不许画外圈方框

用户 2026-09-16 反馈：「整个应用的输入框在焦点态会默认有个主题色的方框，很难看」。
根因是全局焦点环的选择器里含 `input` / `textarea` / `select` / `[contenteditable]` ——
浏览器对**文本类控件**一律把 `:focus-visible` 判成"永远成立"（**点一下就成立**，不需要键盘
Tab），于是每次点击输入框都会冒出一个 2px 的外圈方框。消息输入框尤其难看：它的矩形只是
卡片里一块**透明的编辑区**（不是整张卡片），框出来像卡片内部浮着一个方框。

规则（两条分开，判据由 `designGuards.checkTextFieldFocusRing` 守着）：

| 控件 | 焦点提示 | 实现 |
|---|---|---|
| `button` / `a` / `[tabindex]`（非文本控件） | 键盘焦点环（`:focus-visible`） | `:where(button, a, [tabindex]):focus-visible { outline: … }` |
| `input` / `textarea` / `select` | **边线变主题色** | `input:focus, textarea:focus, select:focus { border-color: … }` |
| 消息输入框（`div[contenteditable]`） | **卡片边框**变主题色 | `.gosslan-composer:focus-within { border-color: … }` |

- 文本输入类**不得**出现在全局 `:focus-visible` 选择器里（含 `:where()` 的写法也算）。
- 焦点提示一律画在**边线**上，与既有的 `focus:border-[var(--gosslan-primary)]` 同一套观感。
- **本来没有边框**的字段（弹窗输入框、过滤条那种自带底色的）自己补一个**常驻的**
  `border border-transparent`，就能吃到上面那条全局规则 ——
  不要等聚焦时才加边框（会改尺寸、文字跳一下），也不要再画外圈方框。
- **去掉外圈方框 ≠ 可以没有焦点提示**：WCAG 2.4.7 要求可见焦点，别顺手把替代提示一起删了。
  这条由 `designGuards.checkTextFieldFocusRing` 守着（改坏即报）。

### 2.1 允许的 hover 取值（白名单）

- 中性面：`--gosslan-hover`（面板/列表/菜单项通用）
- 列表与侧栏的专用层：`--gosslan-list-hover`、`--gosslan-rail-hover`（保持三档灰阶层次，不要混用）
- 语义：`--gosslan-danger-soft`、`--gosslan-warning-soft`
- 彩色面上的"提亮"蒙层：`hover:bg-white/15`、`hover:bg-white/20`、`hover:bg-black/5`（**仅限**彩底/图片上的覆盖层）
- 不透明度类：`hover:opacity-80/90/100`（用于图标按钮，不得用于整行）

### 2.2 红线

- ❌ 写死颜色：`hover:bg-[#e81123]`、`hover:bg-red-500/10`、`hover:text-amber-500`（本次已全量替换为语义 token）
- ❌ 只有 hover 没有 press（全局规则已兜底，但自定义组件不得用 `filter` 以外的方式覆盖掉它）
- ❌ hover 做 `translate` / `scale` / 阴影大幅变化

### 2.3 触摸与触觉（"原生手感"）

WebView 默认自带"网页感"，来源就四件事，`src/style.css` 的「原生手感基线」已逐条处理：

| 网页感来源 | 处理方式 |
|---|---|
| 点击时闪一块半透明高亮（Android 最明显） | `-webkit-tap-highlight-color: transparent` |
| 双击缩放判定吃掉首次点击的即时反馈 | `touch-action: manipulation`（**保留捏合缩放**，不禁用缩放本身） |
| 内容滚到头还把整页拖出去再弹回来 | `overscroll-behavior: none`（页面）/ `contain`（滚动容器） |
| hover 的过渡把"按下"拖慢约 150ms | `:active` 里 `transition-duration: 0s` → **按下瞬时、松手平滑** |

**按下反馈的两条铁律**（对应 iOS 的 "press feedback on touch-down"）：

1. **按下必须立即变色**，不能等过渡跑完；松手再平滑回落（`transition-duration` 只在 `:active` 归零）。
2. **`<div>` 形态的可点行同样要有反馈**：本仓约定「写了 `cursor-pointer` 就是可点」，全局规则已覆盖。

**触觉（`src/utils/haptics.ts`）** —— 按 Apple 的触觉词汇与时机，**不是每个点击都给**：

| 时机 | 类型 | 依据（Apple 对应） |
|---|---|---|
| 发送消息 | `light` | 按下即反馈，不等网络结果 |
| 切换会话 | `selection` | 离散选择变化（UISelectionFeedbackGenerator） |
| 长按菜单弹出 | `heavy` | 菜单出现时的重反馈 |
| 成功 / 警告 / 失败 | `success` / `warning` / `error` | 语义结果（对应两段 / 两段 / 三连震） |

平台限制（**不要把它当成 iOS 级触觉**）：

- Android WebView：走 `navigator.vibrate`，**需在 AndroidManifest 声明 `VIBRATE` 权限**；
  粒度只有时长/节奏，拿不到 iOS 的 light/medium/heavy 质感。
- iOS（WKWebView）：**不支持** `navigator.vibrate` → 自动 no-op；真触觉须走原生
  `UIFeedbackGenerator`（Tauri 插件或平台代码，属后续项）。
- 桌面：无此 API → no-op。`prefers-reduced-motion` 下也不触发。

**动效令牌**：`--gosslan-ease`（强 ease-out：起步快、收尾稳，比 Tailwind 默认的 standard
曲线更"跟手"）、`--gosslan-duration-fast`(150ms，轻反馈) / `--gosslan-duration`(240ms，结构性变化)。
Tailwind `.transition` 系列的曲线由本文件统一覆盖。

**点按目标**：触屏上小于 44px 的独立小按钮加 `class="tap-safe"`——只在**垂直**方向扩到 44px，
横向不扩（横向相邻控件彼此会抢点击）。

### 2.5 禁用态：机制是一档 α，不是四个数（2026-10-24 收口）

**先量语义，再决定收什么**（现算，别抄这里的数字）：

```bash
grep -roEn "disabled:[a-z0-9_-]+" src --include="*.vue" | sed 's/.*disabled://' | sort | uniq -c
grep -n ":disabled" src/style.css
```

实测结论（2026-10-24）：**全仓禁用态没有一处按颜色表达** —— 模板里只有
`disabled:opacity-*`（40/50/60 三档）与一条 `disabled:cursor-not-allowed`，
`style.css` 三条 `:disabled` 规则里只有 `cursor` + `opacity`。
⇒ 禁用态的"设计令牌"是**透明度**，不是"成对的禁用前景/填充/边框色"。
凭空补一套 `--gosslan-*-disabled` 颜色 token 会变成第二个家（没人消费、也没人守），**不加**。
将来若真出现按颜色表达的禁用样式，那时再连同 `DISABLED_CONTRAST_CONTRACT` 的新行一起加。

**CSS 侧已收进一个家**：`--gosslan-disabled-alpha`（控件档）与
`--gosslan-disabled-alpha-field`（字段档，input/textarea/select 的 disabled 与 readonly ——
里面是用户数据，压到控件档就等于把正文压成次级文字）。两档按**用途**分，不按外观分。
值与收家前逐字相同，观感零变化。

⚠️ **`.dark` 故意不覆盖 α**。暗色不是"再淡一点"，理由要拿读数说：
`tokenContrast.test.ts` 打印的六行合成对比度表里，暗色每一档都 ≥ 亮色
（主色实底 2.72 vs 2.25、菜单条目 3.91 vs 3.41、字段 6.89 vs 4.76）⇒
没有一档需要暗色单独抬 α。真要加覆盖时不必改判据：α 用 `var()` 写，
`disabledOpacityFromRule` 会按主题各自的 scope 现解（这条已用变异钉住：
token 按到 0.15 ⇒ 菜单那行立刻红；token 定义删掉 ⇒ 报「这行从没被算过」而不是继续绿）。

**还剩的那一刀（下一片，不在本次）**：模板里 29 处 `disabled:opacity-*` 的字面档位。
它不是纯改类名 —— 三处量具按现在的写法读 α：`disabledOpacityFromClasses`（正则
`disabled:opacity-(\d{1,3})`）、护栏 56 的分母与"只许现有 4 档"棘轮、以及 CDP 探针里
量禁用绑定的那几段。要么三处一起搬，要么一片都不搬；只改样式不改判据 = 把护栏读空。

⚠️ **这一刀不等于"把 29 处并成一档"**（2026-10-24 现算分布，口径就是上面第一条命令）：
`-40` 12 处、`-50` 15 处、`-60` 2 处。`-50` 那 15 处与 `--gosslan-disabled-alpha` 同值，
搬过去是观感零变化；但把 `-40` 和 `-60` 也拉进同一令牌，就是 12 处变淡一档、
2 处变深一档 —— 正是"批量替换造成对比度/状态可识别性退化"那一类。⇒ 下一片的正确形状是
**按档命名**（`-40` 那一组有 12 个消费者，是一个真实的档，不是噪声），
不是"收成一条"。收成一条要先有人拍板改观感。

**红线**

- ❌ 在 `.vue` 或 `style.css` 里为禁用态新写第 5 档透明度（护栏 56 的棘轮会红，那是有意的）。
- ❌ 在 `style.css` 的 `:disabled` 规则里写字面 `opacity:` 数字（护栏 56 的第二条判据抓这个）。
- ❌ 把 α 手抄进 `DISABLED_CONTRAST_CONTRACT`：契约每行声明自己 α 的**家**并现取。

---

## 3. 配色规范

1. **语义色优先**，且必须同时提供浅/深两套（本应用：`:root` + `.dark`）。

### 3.1 语义色总表

| Token                    | Light                 | Dark                   | 用途                  |
| ------------------------ | --------------------- | ---------------------- | ------------------- |
| `--gosslan-danger`       | `#df3146`             | `#df3146`              | **填充档**：危险按钮实底、未读徽标底、错误 toast。⚠️ 这一档**上面永远压着白字**，所以它和文字档受同一条 4.5 约束：2026-09-26 无障碍实测系统红 `#ff3b30` 只有 **3.55**（暗色 `#ff5548` **3.16**，hover 混白后更低）⇒ 压深一档；2026-11-07 pulse 改取更贴画板的 `#df3146`，白字 **4.50**（`#d43d43` 是 4.62 但偏画板更远）。不承担白字的填充（`--gosslan-warning`）仍保持系统色 |
| `--gosslan-danger-ink`   | `#b0170d`             | `#ff5548`              | **文字/图标档**：删除、失败、错误提示（系统红当文字只有 3.55，不够 4.5；软底落在 panel/list/chat/card 四档都钉在契约表里） |
| `--gosslan-danger-soft`  | `rgba(223,49,70,.12)` | `rgba(223,49,70,.18)`  | 危险的浅底 hover         |
| `--gosslan-warning`      | `#ff9500`             | `#ff9f0a`              | **填充档**：警告实底（Apple 系统橙） |
| `--gosslan-warning-ink`  | `#b96e00`             | `#ff9f0a`              | **图标档**：群主皇冠、文件夹图标、状态图标（琥珀当图标只有 2.20，连图形档 3.0 都不到；**不要拿它当文字**） |
| `--gosslan-warning-text-ink` | `#8a5200`          | `#ff9f0a`              | **文字档**：逾期/阻塞提示、慢速横幅、版本提醒（同一色相再压一档；非软底 5.00–6.39，`warning-soft` 软底 4.66–5.79） |
| `--gosslan-warning-soft` | `rgba(255,149,0,.12)` | `rgba(255,159,10,.18)` | 警告的浅底 hover         |
| `--gosslan-success`      | `#10b981`             | `#30d158`              | **填充/状态点**：在线点、已读勾、进度条 |
| `--gosslan-success-ink`  | `#047857`             | `#30d158`              | **绿色文字**（绿在浅底天然难达标，必须比状态点深一档） |
| `--gosslan-success-soft` | `rgba(16,185,129,.12)`| `rgba(48,209,88,.18)`  | 绿色的浅底（「已启用」徽标等） |
| `--gosslan-status-offline`| `#8e8e93`            | `#8e8e93`              | 离线状态点（Apple systemGray；中性，不是错误、也不是禁用） |
| `--gosslan-accent-ink`   | 主题色 72% + 28% 黑   | 主题色 72% + 28% 白    | **主题色当文字/图标用**的版本 |
| `--gosslan-field`        | `#f3f5f8`             | `#2a3a52`              | 输入类控件底（搜索框），须与所在栏拉开一档 |
| `--gosslan-card` / `-ink` / `-line` | `#e0e4e9` / `#0f172a` / `rgba(0,0,0,.06)` | `#1c2434` / `#e2e8f0` / `rgba(255,255,255,.08)` | 中性卡片气泡（文件 / 代码 / 无类型兜底）；亮色比画布（≈`#eaeef2`）深一档 |
| `--gosslan-text-2`       | `#475569`             | `#94a3b8`              | 次要文字：说明文案、会话摘要、辅助图标（11~13px 小字按正文 4.5 判） |
| `--gosslan-placeholder`  | `#5f6b7a`             | `#94a3b8`              | 输入框占位符（**只准落字段底**：field 4.97 / chat 4.87 / list 4.95；caption 4.40、card 4.25 不达标） |
| `--gosslan-hud`          | `rgba(38,38,38,.9)`   | `rgba(72,72,74,.92)`   | Toast 底（与主题色解耦的中性 HUD，白字） |

> **填充档与文字/图标档成对**是这张表的主线（`danger` / `-ink`、`warning` / `-ink`、
> `success` / `-ink`）。改色时先问「这一处是 fill 还是 ink」，再选列。
> 一张表扛不住两条判据时**拆档**：warning 的图标判 3.0、文字判 4.5，所以 2026-11-06 拆成
> `--gosslan-warning-ink`（图标）与 `--gosslan-warning-text-ink`（文字），图标不跟着压深。

**亮色层级（2026-11-06 方案 A）**：chrome 面（NavRail / TitleBar / SettingsWindow，共用
`glass-1` `.52`）实测 **244**，列表底 **234**，聊天画布（16% 薄纱合成）≈ **238**，
卡片 `--gosslan-card` **#e0e4e9（≈229）**，对方气泡 `#aab5c2`。卡片与对方气泡都比画布**深**——
观感上卡片从「浮起的白卡」变成「下陷的凹槽」，这是有意的层级选择：亮色版以画布为基准，
凹槽承载内容，不再和画布争同一层高度。（chrome 的 `.82 → .52` 是三个 chrome 面**整体**变透，
不只移动端 TabBar；描边 `.52 → .72` 同步补回轮廓。）

### 3.2 三条硬约束

1. **品牌色只作填充，当文字用必须走 `--gosslan-accent-ink`。**
   `text-primary` 在面板上只有 3.98（暗）/ 3.68（亮），够不到正文 4.5。
   ⚠️ 暗色档**不能**写成 `.dark { --gosslan-primary: … }`——主色是用户可选、由 `applyTheme`
   以 **inline style 写在 `<html>` 上**，inline 优先级高于任何选择器；只能 `color-mix` 派生独立 token。
2. **填充与文字分开取档。** 绿/橙/红这类高饱和色，"当状态点"和"当文字"需要的亮度不同
   （`#10b981` 在白底只有 2.5）。新增一处彩色文字前先问：这是 fill 还是 ink？
3. **暗色分层靠明度，且不允许倒置**：
   `app-bg #0b1220 < chat/bg #0f172a < caption/rail #16202f < list/panel #1e293b < list-active #334155`。
   **任何"浮在另一层之上"的面必须比它亮**（浮层、输入框、卡片、toast 都适用）——
   暗色下"与底色同值"等于这个元素不存在（本项目踩过 4 次：搜索框、毛玻璃菜单、边框、toast）。

### 3.3 可读性护栏（改色必测）

- 文字与底 ≥ **4.5:1**（含 11px 小字）；图形 / 图标 / 状态点这类非文字 ≥ **3:1**
  （`utils/chatStyle.ts` 已有气泡的运行时校验，不要绕过）。
- **自动化护栏**：`utils/tokenContrast.ts` + `tokenContrast.test.ts` 直接读 `src/style.css`，
  按**契约表**逐对核算 `:root` 与 `.dark`。契约里每条都标注了它对应界面上的哪个组合（`why`）与适用档位。
  → **改 token 值、或新增 token 忘了在 `.dark` 成对定义，`npm test` 立刻变红。**
  契约表只收「必须达标」的组合；有意低于标准的一律不写进去，而是登记在下面的「已知偏差」。
- **禁用态是单独一类**（`DISABLED_CONTRAST_CONTRACT`，同一个文件里）：它不走颜色档，走**整元素 `opacity`**
  ⇒ `contrast(αF+(1-α)B, αG+(1-α)B)` 随 α→0 **单调趋于 1**：实底控件被拉淡时是**填充与标签一起消失**，
  不是"淡一点"。所以每行的 α 从它自己的家现取（组件里的 `disabled:opacity-N`、`style.css` 里那条禁用规则），
  **手抄一个数进去就等于假护栏** —— 有人把 50 改成 30 时它照样绿。
  ⚠️ WCAG 1.4.3 把 inactive 控件**明文豁免**，所以下表那些行是"本项目自己定的、不许继续变淡的下限"，
  不是合规线；真要修得换机制（专用禁用填充档 + 成对前景），见偏差表最后一行。
- 量测方式：Brave 无头截图 + Pillow 取像素，或直接算 WCAG 比值
  （`0.2126R+0.7152G+0.0722B` 线性化后 `(L1+0.05)/(L2+0.05)`）。
  **别靠肉眼判断"应该够亮"**——本项目已多次只用推理就误判。

**已知偏差（有意不达标，逐条记明理由）**

| 组合 | 实测 | 为何不拉到达标 |
|---|---|---|
| 在线绿点 `--gosslan-success` `#10b981` on 白底 | 2.54 | Apple 自家 `systemGreen #34C759` on white 只有 2.22 —— **已经比 Apple 更亮**。拉到 3:1 需要显著更深，绿点就不再是"在线"的语义色。离线点则已提到 systemGray（3.26 on 面板） |
| 亮色边框 `--gosslan-border` on 面板 | 1.23 | 亮色**靠阴影表达层级**，分隔线本就该淡（Apple 亮色分隔线同量级）。暗色没有有效阴影，才需要把边框拉到 1.64 —— 两套外观的判据不同，不要互搬 |
| **禁用态整元素 opacity**（实底按钮 α=0.50、无底文字钮 α=0.40、菜单条目 α=0.50） | 主色按钮 2.25（亮）/ 2.72（暗）、危险按钮 2.12 / 2.92、多选工具栏文字钮 2.55 / 3.41、批量删除钮 1.98 / 1.74、菜单条目 3.41 / 3.91 —— 未禁用时分别是 6.30 / 6.74、4.62、17.85、5.48、17.85 | 两层理由留着它：**① WCAG 1.4.3 明文豁免 inactive 控件**，"禁用就该看起来禁用"是真的；**② 机制本身选错了，调 α 救不回来** —— 整元素 opacity 把填充与前景一起拉向同一个背后的面，`contrast(αF+(1-α)B, αG+(1-α)B)` 随 α→0 单调趋于 1，正解是给实底控件配**一对**禁用档（填充 + 成对前景），像 `--gosslan-on-primary` 那样成对判。这会改到约 30 个控件的观感，而现有 α 有 4 档、散在 32 处声明里（2026-10-24 之后：`style.css` 那 3 条已收进 `--gosslan-disabled-alpha` / `-alpha-field`，模板那 29 处 `disabled:opacity-*` 仍是字面档 —— 逐档分布见 §2.5）**没有收成一套禁用色档** ⇒ 交负责人单独拍板。眼下先钉两件事：`DISABLED_CONTRAST_CONTRACT` 按各行真实 α 量比值（再往淡调就红），`designGuards` 第 56 条把"别再多一档"钉住（棘轮，因为多加一档是静默漂移） |

★ **撤销过一条"已知偏差"（2026-09-26）**：这一族里原本还有一行「亮色 `--gosslan-danger` 填充档白字 3.55 ——
Apple 的计数徽标同样如此，属短数字+高强调的既有取舍」。**它被推翻并改成了判据**，理由三条：
① 徽标里的数字是**信息载体**（有几个没读、有几个任务），读不出就等于没有提醒，不是纯装饰；
② Apple 自己也这么干不构成理由 —— 本项目的契约是自己定的 4.5，不能拿别人的破绽当自己的依据；
③ 实测压深到 `#d43d43` 后白字 **4.62**，观感只是"红得沉一档"，仍是原生红，没有牺牲辨识语义。
⇒ 现在 `tokenContrast` 的契约表里 `#ffffff on --gosslan-danger` 与 `#ffffff on --gosslan-danger-hover`
两档（亮/暗各二）都是**会红的判据**，不再是注释里的取舍。hover 的方向也一并纠正：原来 `color-mix` 朝白混
（实测把白字从 3.55 再拖到 **3.11**，混出来是 `#ff584f`），现在朝暗混（混出 `#bb363b`，白字 **5.67**）。

### 3.4 原生控件跟随外观

`:root` 写 `color-scheme: light`、`.dark` 写 `color-scheme: dark`。缺了它，
`<select>` 在暗色下仍弹白底白字下拉、滚动条与取色器永远是浅色（"主题没关联上"最典型的破绽）。

**品牌色可被用户改**（`--gosslan-primary`），所以任何地方都不要硬编码主题蓝；
需要"跟随主题色"的派生色用 `color-mix(in srgb, var(--gosslan-primary) …)`（见 `--gosslan-accent-ink`）
或 `utils/chatStyle.ts` 里已有的派生函数（它们自带对比度校验）。

### 3.5 阴影标准（2026-12-16 按 Apple 标准统一）

**阴影只表达“浮在内容之上”的高度，不做装饰；in-flow 表面用明度 + 1px 内描边分层，不投外阴影。**
唯一出口是 `style.css` 的四枚 token（亮/暗成对）：

- `--gosslan-surface-chrome-shadow`: `0 0 0 0 transparent` —— `.surface-chrome`（标题栏 / 侧栏 / 设置侧栏 /
  底部 TabBar）只留 1px 内描边，不再投外阴影（此前标题栏下方漏出一块 24px 阴影）。
- `--gosslan-shadow-control`: 小控件（开关滑块 / 滑杆拇指 / 分段选中块）的极小投影。
- `--gosslan-surface-float-shadow`: `.surface-float`（菜单 / Popover / Emoji / Toast / 悬浮提示）轻浮起一档。
- `--gosslan-surface-modal-shadow`: `.surface-modal`（Dialog / ActionSheet / 图片预览）更大范围、更柔和的投影。

**其它约定**：
- 卡片（如 `SettingsGroup`）、头部按钮、行内状态胶囊不投外阴影（hover 也不做抬升/加阴影）；
- 浮层的阴影只由 `.surface-*` 提供，组件里不要重复写 `shadow-[var(--gosslan-surface-*-shadow)]`（会覆盖/冲突）；
- 圆环 / 裁切描边（在线点 `0 0 0 2px`、选中态 3px 引导条、聚焦环）属于“描边”不是“浮起阴影”，可继续走 `box-shadow`；
- 覆盖在图片/灯箱暗色蒙层上的控件属于媒体蒙层语境，阴影只用于保证白图上的可读性。

---

## 4. 骨架屏（首屏）同步规则

`index.html` 的内联骨架样式跑在 bundle 之前，**无法引用 CSS 变量**，因此它是**唯一**允许写字面值的地方：

- 骨架用到的圆角/底色必须在注释里注明对应的 token，**改 token 时同步这里**；
- 骨架**不画窗口圆角**（与 §5 一致），否则启动瞬间会看到"角落跳一下"；
- 骨架的三栏宽度/高度必须与真实布局一致（参见该文件内已有注释）。

---

## 5. 窗口与系统边界（本次修复的根因）

**窗口形状由系统 / 窗口外壳负责，页面内容不自绘。**

- Windows：DWM 提供圆角（`tauri.conf.json` 的 `shadow: true`…）；**最大化时系统不再圆角**。
- macOS：所有窗 `decorations:false` 后由 `macos_window.rs::apply_rounded_corners` 在 contentView
  layer 上裁 **R=20px**（与 `--gosslan-radius-xl`、`--gosslan-caption-inset` 同源；标题栏 40 /
  头像 28 ⇒ d=6、20−14=6 严格同心）。圆角曲线取 Apple **continuous corners**（`kCACornerCurveContinuous`，
  squircle 而非 circular 圆弧）并 `invalidateShadow()` 让系统窗口阴影重算。本机 macOS 27.3 AppKit 默认窗角
  16pt 小于 20，若不把窗口设为非不透明 + 透明底，系统那圈底色会盖住 20pt 裁切（可见仍是 16）——故此命令
  用公开 `setOpaque(false)` + `clearColor`（**不是** `macos-private-api`），主窗 / 设置 / 日志 / 群任务 /
  预览五扇窗统一调用。窗口底部的系统阴影是 macOS 标准窗口阴影（与原生 NSWindow 同形同强度），保留。

因此**不要给页面根容器加 `rounded-xl`**：应用再画一层，就会与窗口外壳边界错位——容器圆角之外那圈  
露出 `body` 底色（亮色 `#f1f2f6` ≈ 白），表现为"窗口角上有一道白缝"，hover 成红色后尤其刺眼。  
同理，窗口内的**标题栏按钮不要自己画圆角**：让它被窗口边界裁切，曲线才唯一。

> 这条同时满足 iOS 的"窗口/面板边缘由系统或容器统一负责"取向，也避免了 §1.3 的同心外翻问题。

**窗口顶部一律自绘（用户 2026-09-17：「新窗口用的是系统样式？标题栏与内容有明显界限」）。**

- **所有应用自己的窗口**（主窗口 + 设置 / 日志 / 群任务）都是 `decorations:false`，
  顶部那条 caption 由前端画（`src/components/TitleBar.vue`），底色是 `--gosslan-caption`
  ⇒ 与内容同属一套配色，不会出现系统标题栏那种改不了的撞色接缝。
- 辅助窗口用 `src/components/window/AuxWindowShell.vue` 套壳（它同时负责 1px inset ring）；
  **不要把系统标题栏与自绘标题栏叠成两层**。日志窗口因为兼移动端整页形态，直接用 `TitleBar`。
- 小窗口（设置 / 日志）**不给最大化**：builder 上 `.maximizable(false)`，caption 传
  `:show-maximize="false"`；macOS 原生绿灯由 `use_native_titlebar` 按 `MAXIMIZABLE_WINDOWS`
  显式 `setEnabled(false)`（borderless 阶段 tao 的 `.maximizable(false)` 打不到 zoom button）。
  群任务 / 预览窗允许最大化。所有窗都可调整大小 / 最小化 / 关闭。
- **任何内容浮层都不许盖住 caption（用户 2026-09-30：「图片预览独立窗口会遮住头部标题栏
  关闭最小化那块，应该只在下面内容区，标题栏优先度最高」）**：`TitleBar` 自带 `z-[85]` ——
  高于弹窗 `65` / 右键菜单 `70` / 操作面板与图片预览 `80`，只有 Toast（`90`，`pointer-events-none`）
  允许浮在它上面（失败提示被压住等于没有反馈）。完整阶梯只写在 `src/components/BaseModal.vue`
  那段注释里，**新增浮层请把层级留在 80 及以下**：超过 85 会被设计判据 ㉕
  （`src/utils/designGuards.test.ts`，从源码现算，不抄数字）当场判红。
- **唯一例外：外部链接窗口**保留系统标题栏 —— 它加载的是第三方网页，我们自己的文档不在那个窗口里，
  套自绘栏只能改用 iframe 包一层（大量站点有 `X-Frame-Options`，会直接白屏）。

**独立窗口（设置 / 日志 / 群任务）的位置与尺寸：跟随主窗口，且必须用物理像素。**

- **参照物是主窗口，不是屏幕**：子窗口装不下就按主窗口缩（两侧留 24 逻辑像素），位置在主窗口
  外框内居中。主窗口是可缩放的 —— 按屏幕算会让子窗口比主窗口还大、还离它很远。
- **禁止把几何交给 `WebviewWindowBuilder::position/inner_size`**：它们只有**逻辑**坐标，`tao`
  创建窗口时会按"逐个显示器试算"换算，多屏不同缩放时会**选错屏**（`tao` 的
  `available_monitors().find_map(..)`，一个都没命中就退回主屏 `CW_USEDEFAULT`）。
  正确做法：`.visible(false)` 创建 → `build()` 之后用 `set_size` / `set_position` 下发物理值 → 再 `show()`。
- 常驻窗口（关闭即隐藏）每次打开要**重新居中**，否则主窗口被拖到另一块屏后，它留在原地。

实现与护栏：`src-tauri/src/commands.rs` 的 `aux_window_geometry` / `apply_aux_geometry`，
以及 `lib.rs` 的 `aux_window_open_is_singleton_serialized_and_resident`。

---

## 6. 自查清单（提交前逐条打勾）

- [ ] 新增/修改的圆角全部用 `--gosslan-radius-*` token，没有字面值
- [ ] 嵌套面按 §1.3 公式取内圆角（内 < 外）
- [ ] hover 只用 §2.1 白名单里的值；没有硬编码十六进制
- [ ] 交互元素有 press 反馈（全局规则已覆盖，确认没有被 `filter`/背景覆盖掉）
- [ ] **焦点提示按 §2.4**：文本输入类用**边线变色**（不画外圈方框），非文本控件保留键盘焦点环
- [ ] 新增的可点元素要么是 `<button>`，要么带 `cursor-pointer`（否则按下去没反应）
- [ ] 关键动作按 §2.3 给了对应触觉，且**没有每个点击都给**
- [ ] 触屏上小于 44px 的独立小按钮加了 `tap-safe`
- [ ] 新增动效使用 `--gosslan-ease` 与时长令牌，没有另写曲线
- [ ] 危险/警告色用语义 token，且浅深两套都定义了
- [ ] 彩色**文字**走 `*-ink` 档（`--gosslan-accent-ink` / `--gosslan-success-ink`），没有直接用 `text-primary` 或填充色
- [ ] **深色下每个浮起的面都比它所在层亮**（浮层 / 输入框 / 卡片 / toast 不得与底色同值）
- [ ] 改过 token 值的话，`index.html` 骨架里对应的 `--boot-*` 已同步（§4）
- [ ] 没有给窗口根容器或标题栏按钮加圆角
- [ ] 新增的辅助窗口用 `AuxWindowShell`（或直接 `TitleBar`）拿顶部 chrome，**没有自绘第二层标题栏**；
      小窗口没有最大化入口（`.maximizable(false)` + `:show-maximize="false"`）
- [ ] **字号取自 §8 的五档标尺（≥11px），字重只用 400/500/600**
- [ ] **交互先改 UI 再 `await`（§9）；数据未到渲染骨架，不闪"空态"；异步路径必有终态**
- [ ] 若改了 token 或布局尺寸，`index.html` 骨架同步更新
- [ ] 布局尺寸变了的话，同步 `utils/previewMetrics.ts` / `messageHeight.ts`（虚拟列表估算）
- [ ] **图标按钮补了 `aria-label`**（只有 `title` 不算——那是工具提示；§10.2）
- [ ] **每个 `<img>` 都有 `alt`**：装饰性写 `alt=""`，内容图写真描述（§10.2）
- [ ] **没有把操作藏在 hover 后面**：触屏与键盘是两个独立缺口 —— 凡用 `group-hover:*` / `opacity-0` 揭示的元素都加了 `.hover-reveal` / `.hover-reveal-op`（触屏常显），而**新的**"悬停才现的操作"应走 `.kb-reveal`（常驻布局 + 聚焦显形，别用 `hidden` 把可聚焦性一起删掉）（§10.3）
- [ ] 新增毛玻璃（`backdrop-filter`）时确认在 `prefers-reduced-transparency` 下有回退（§10.1）
- [ ] **新写的平台/输入能力判定没落在视图层**：纯样式差异用 CSS 媒体查询，UA 与"能不能悬停"引 `utils/platform.ts`，移动布局用 `useAppStore.isMobile`（§10.3.1，㉟ 守着）
- [ ] 错误提示走 `app.toastError(e, "…")`，没有自己拼 `：${e}`（§9.5）

---

## 7. 本次审计结论（2026-09-10）

已修复：

1. **窗口角白缝**（根因 + 修法见 §5）：根容器 `rounded-xl` 与系统圆角错位；已移除，并同步去掉骨架里的 `12px`。
2. **硬编码危险色**：`#e81123`（关闭键）、`red-500/600`、`amber-500` 等 61 处 → 语义 token（浅深两套）。
3. **同心外翻**：右键菜单项 6px → 4px、表情格子 6px → 4px、代码卡片顶部 8px → 6px。
4. **缺 press 态**：新增全局压暗/提亮规则 + 键盘焦点环。
5. **圆角双词汇表**：99 处 Tailwind 字面圆角类 → token（值 1:1，**零观感变化**，已用产物 CSS 实测核对）。

已知偏差（有意保留，后续按需处理）：

- 高强调按钮未改胶囊（Apple 对 macOS 中等密度控件允许保持圆角矩形）。
- `ConversationList` 的加号下拉菜单项没有圆角（容器 `overflow-hidden` 会裁，功能上正确），  
  若要 hover 有"胶囊项"质感，可补 `rounded-[var(--gosslan-radius-xs)]`。
- 骨架屏仍是字面值（受限于 CSS 变量不可用，见 §4）。

### 7.1 第二轮审计（同日晚）

| 发现 | 处理 |
|---|---|
| **左右两栏头部分隔线不齐**：左栏列表头是 `px-3 py-2` + `h-9` 搜索框 = **52px 且无底边线**，右栏 `ChatHeader` 是 **56px + `border-b`** | 左栏改用同一个 `--gosslan-header-h` + 同款 `border-b` → 分隔线合为一条（渲染实测：两栏同在 y=93.00、亮度一致） |
| 圆角字面值残留 1 处（`MessageCodeBubble` 组件内的 `border-radius: 0 0 8px 8px`） | 改用 `--gosslan-radius-md` |
| 排版散值：`8/9/10px`（低于最小正文档）、`13.5px`（半步值）共 20 处 | 收进标尺：→ `11px` / `13px`（见 §8） |
| **交互审计**：全量核对 store 的 `await api.*`，多数已是乐观更新（`send` 先插 `tmp-*`、`openConversation` 先切 `activeConv`、`removeFriend`/`deleteConversation` 先改本地） | 确认合规；`sendFileTo` 不加乐观气泡是**有意例外**（见 §9.3） |
| **切会话会先闪一句"暂无消息"**（`messages[convId]` 未加载完时是空数组 → 走了空态分支） | 新增加载骨架 + `loadMessages` 失败终态 → 渲染过渡态而非空态（§9.2、§9.4） |

### 7.2 第三轮审计：深色模式全局校准（同日晚）

主题：**主题关联性**（暗色不能是"浅色变量翻一遍"）+ **文字可读性**（实测比值，不靠感觉）。

| 发现 | 处理（改前 → 改后对比度） |
|---|---|
| **11 处硬编码状态色**：`bg-emerald-500` / `bg-neutral-400`（在线点，7 处）、`text-emerald-500/600`、`bg-emerald-500/10` | 收敛到 `--gosslan-success` / `--gosslan-success-ink` / `--gosslan-success-soft` / `--gosslan-status-offline`。绿色文字 **3.88 → 7.24**（暗）/ **3.77 → 5.48**（亮） |
| **`text-primary` 当文字用**（8 处）：面板上只有 3.98（暗）/ 3.68（亮） | 新增 `--gosslan-accent-ink`（`color-mix` 派生：亮色 −28% 黑、暗色 +28% 白）→ **5.90**（暗）/ **6.30**（亮） |
| **暗色危险色文字** `#ff453a` 在列表底上 4.29 | → `#ff5548`，**4.63**（兼顾"白字压红底"的未读徽标：3.16） |
| **暗色搜索框与列表栏同值**（panel = list = `#1e293b`，对比 **1.00** = 输入框消失） | 新增 `--gosslan-field`（暗 `#2a3a52`）→ **1.27** |
| **暗色毛玻璃浮层与列表栏同值**（`rgba(30,41,59,.85)` 复合后 1.00，右键菜单/表情面板等于隐形） | `--gosslan-panel-frost` → `rgba(48,62,88,.9)`，复合 **1.32** |
| **暗色组件边框过淡**（贴列表 1.28，输入框/按钮的边"看不见"） | `--gosslan-border` → `#3a4a66`，**1.64**；`--gosslan-divider` 保持更淡（分隔线是分栏、边框是控件） |
| **暗色 toast 与画布糊在一起**（1.15；亮色下是深灰 HUD，暗色下也深就"沉下去"了） | 新增 `--gosslan-hud`（暗色抬亮一档中性灰）→ **1.81**，白字仍有 9.1:1 |
| **原生控件不跟主题**：`<select>` 暗色下弹白底下拉、滚动条/取色器永远浅色 | 补 `color-scheme: light/dark` |
| **中性卡片气泡色写死在组件里**（`#1c2434` / `#eeeef0`） | 收敛到 `--gosslan-card` / `-ink` / `-line`（**值 1:1，零观感变化**，仅"脱离主题"变"跟随主题"） |
| **代码块工具栏文字亮色不达标**（`rgba(0,0,0,.4)` 在 `#eaeef3` 上 2.79） | 提到 `.55` → **4.59** |

**已知偏差（有意保留）**：

- ~~未新增"跟随系统"外观（需贯通 `darkMode: bool` 的后端契约 → 属功能变更，不在本次范围）。~~
  **已修复（2026-09-10 第五轮）**：外观改为三态 `system / light / dark`，默认跟随系统；
  新增后端键 `appearance_mode`（与既有 `dark_mode` 并用：前者是用户意图、后者是解析结果），
  旧数据按 `gosslan.dark` 迁移为显式模式，`index.html` 骨架判定同步。详见 §10.4 与 CHANGELOG。
- 未读徽标（白字 on `--gosslan-danger`）两套主题都约 3.5——Apple 的计数徽标同样如此，
  属"短数字 + 高强调"的既有取舍，未改；正文位置一律走 `-ink` 档（见 §3.3 偏差表）。
- 亮色危险色**文字**：第四轮 `#cc2418` → 2026-11-06 卡片底压深（`#eeeef0` → `#e0e4e9`）后
  卡片档只剩 4.29，先压到 `#c52115`（4.56），复核发现 `danger-soft` 落在 **chat 4.45 / card 3.92**
  仍不达标，最终压到 **`#b0170d`**（卡片 5.53 / 软底 chat 5.39 / 软底 card 4.75）。
  契约表把 `danger-soft` 的 bgOver 从只写 panel 补到 **panel + list + chat + card** 四档。
- 警告图标档同因再压到 `#b96e00`（卡片 3.11）；但 11px 警告**文字**判 4.5，2026-11-06 拆出
  `--gosslan-warning-text-ink: #8a5200`（非软底 5.00–6.39、软底 4.66–5.79），
  图标继续用 `#b96e00`，不跟着压深。（见 §7.3 与 §11 历史）

### 7.3 第四轮审计：亮色（白天）模式可读性校准（同日晚）

主题：把第三轮的**暗色**校准对称地做一遍到**亮色**。方法与第三轮同源（逐对算 WCAG），
但**判据按亮色的实际形态取**，不照搬暗色结论。

| 发现 | 处理（改前 → 改后） |
|---|---|
| **`--gosslan-text-2` 当小字不达标**：说明文案 / 会话摘要 / 占位符大量用 11~13px，落在卡片底 **4.11**、列表底 **4.34** | → Slate-600 `#475569`（按项目既有灰阶**下走一档**）：卡片 **6.54** / 列表 **6.92** / 面板 **7.58** |
| **`--gosslan-danger` 被当文字用**：11px 的「发送失败」、删除按钮、「[有人@我]」、错误提示落在 **3.06~3.55** | 新增 `--gosslan-danger-ink: #cc2418`（面板 **5.48** / 列表 **5.00** / 卡片 **4.73**）；**填充档 `#ff3b30` 不动**（未读徽标 / 危险实底 / hover 底） |
| **`--gosslan-warning` 被当图标用**：群主皇冠、文件夹图标只有 **2.20**，连图形档 3.0 都不到 | 新增 `--gosslan-warning-ink: #c67600`（面板 **3.50** / 列表 **3.20** / 卡片 **3.02**）；填充档 `#ff9500` 不动 |
| **`--gosslan-status-offline` 太淡**：`#a3a3a3` 在白底 **2.52**，低于图形档 | → Apple `systemGray` `#8e8e93`（面板 **3.26**），并与暗色档**同值**（同一个"离线"语义两套外观同一个灰） |
| 共 **20 处** `text-[var(--gosslan-danger/warning)]` 分散在 11 个文件 | 全部改走 `-ink` 档；`bg-[var(--gosslan-danger)]` 等 10 处**填充**用法原样保留 |
| 气泡配色（自己/对方、明暗 × 全主题、@提及） | **已由 `chatStyle.test.ts` 长期覆盖 ≥4.5，本轮无需改动**（亮色自己气泡本就是"浅底深字"，不是白字压主题色） |

**同时新增护栏**：`utils/tokenContrast.ts` + 测试（读真实 `style.css` 核算契约表，测试数 114 → **121**）。

**这轮**校验方式：`npm test` 121/121、全库 `.vue` 分支链扫描干净，
并用无头浏览器渲染"改前/改后"双栏逐像素采样，确认实际渲染色 == 设计值
（改前 `#ff9500`/`#ff3b30`，改后 `#c67600`/`#cc2418`）。

### 7.4 第五轮：Apple HIG 2026 审计后的 P0 修复（同日晚）

主题：**可达性 / 系统跟随 / 错误恢复**。前三轮把"看得见的颜色"校准得不错，
本轮补的是前三轮**照不到的三类**：能用鼠标的人之外的人、系统的辅助功能开关、以及出错时的反馈。

| 发现 | 处理 |
|---|---|
| **触摸端删不掉会话**：删除键 `hidden + group-hover:flex`，Android 无 hover → 永远不显示 | 新增 `.hover-reveal`（`@media (hover: none)` 下常显），并把"CAA 不能只靠悬停"写进 §10.3 |
| **读屏收不到失败**：toast 无 live region；错误只停留 3s | `role="status"` + `aria-live="polite"` + 每条 `aria-atomic`；错误停留 **3s → 6s** |
| **错误文案 = 原始异常**：31 处 `toast(\`…：${e}\`)` | 统一走 `app.toastError(e, "…")` → `utils/errors.ts` 收敛（原文只进 console） |
| **图标按钮无名**：60 余处只有 `title` | 补 `aria-label` **31 个**；新增护栏 `utils/a11yLabels.ts`（全库扫描，§10.2） |
| **发送状态读屏不可见**：回执是纯图标 | 回执容器 `role="img"` + 可访问名 |
| **列表行键盘不可达**：`<div class="cursor-pointer">` | 补 `tabindex` + `role="button"` + Enter/Space（焦点环复用既有全局规则） |
| **未适配降低透明度 / 提高对比度** | 两段媒体查询（§10.1），**必须放文件末尾**否则被后面的 `.glass`/`.frost` 覆盖 |
| **`.tap-safe` 定义了却 0 处使用** | 给 **15 处**独立小图标按钮补上（24~32px）；**判据是"垂直方向有没有紧邻另一个可交互元素"**——导航栏图标栈、输入区工具栏**刻意不加**（会抢走相邻按钮 / 正文区的点击，§2.3） |
| **17 处 `<img>` 全无 alt** | 装饰性头像 15 处 `alt=""`、内容图片 2 处给真实描述（§10.2.1）；护栏同步扩展到 `<img>` |
| **不跟随系统外观** | 三态 `system/light/dark`（§10.4），旧数据迁移不丢偏好 |

**校验方式**：`npm test` 144/144（新增 errors 8 例 + a11yLabels 12 例（按钮 + 图片，均含全库扫描）+ templateBranches 3 例）、
`vue-tsc` 0 错误、`cargo check` 0 error/0 warning；降级 CSS **用无头浏览器读计算值实测**
（`backdrop-filter: none`、`.glass` 背景 `rgba(0,0,0,0.62)`、`.hover-reveal` 的 `display: flex`
证明 `!important` 压过 Tailwind 的 `hidden`、`--gosslan-border: #94a3b8`）——这类"写对了但被覆盖"
的问题靠读代码判断不出来。

---

## 8. 排版标尺（Text Styles）

按 Apple HIG 的**语义档位**映射（Subheadline / Body / Footnote / Caption1 / Caption2），
**不允许随手写中间值**：

| token | 值 | Apple 档位 | 用在哪 |
|---|---|---|---|
| `--gosslan-text-title` | 15px | Subheadline | 会话标题、群名（最大一级） |
| `--gosslan-text-body` | 14px | Body | 消息正文（= `--gosslan-msg-size`，**用户在设置里可改**） |
| `--gosslan-text-callout` | 13px | Footnote | 列表行标题、输入框、次级正文 |
| `--gosslan-text-footnote` | 12px | Caption1 | 摘要、引用块、辅助说明 |
| `--gosslan-text-caption` | 11px | Caption2 | **正文最小可用字号**：昵称、时间、徽标 |

现有代码里用 Tailwind 名的对应关系：`text-sm` = body(14)、`text-xs` = footnote(12)。

**红线**

- ❌ 字号不在五档内。本次审计已把 `8px / 9px / 10px → 11px`、`13.5px → 13px` 全部收进标尺。
- ❌ 小于 11px 的正文（那是 Apple 的最小正文档；徽标里的数字同样按 11px 处理）。
- ❌ 用 Bold/Black 做正文或列表强调——只用 **Regular(400，默认) / Medium(500) / Semibold(600)**。
- ❌ 负 letter-spacing。
- ❌ 字号随窗口宽度缩放（不要 `vw` 字号）。
- ⚠️ 改字号必须同步行高（成对：11↔16 / 12↔20 / 13↔20 / 14↔22 / 15↔24）以及相关高度估算常量。

**合规现状（本次审计）**：字重只有 medium/semibold 两级 ✓；未使用 tracking 负值 ✓；
`--gosslan-msg-size` 被设置页覆盖属于**有意例外**（用户的阅读偏好优先于标尺）。

### 8.1 提示行（系统消息 / 已撤回）

时间线里有一类**不是消息**的条目：消息撤回、文件被下载、群成员变更（加入 / 移出 / 退群 /
群主转让）。微信式的形态是**居中一行小灰字**，与"一条普通消息"必须一眼可分：

| 性质 | 值 | 为什么 |
|---|---|---|
| 字号 / 颜色 | `text-xs`(12) + `--gosslan-text-2` | 状态行不是内容，不能和正文抢注意力 |
| 宽度 | **通栏**（`px-4 text-center`） | 放进消息行会被 `max-w-[72%]` 挤偏，"居中"看着还是像消息 |
| 头像 / 气泡 / 昵称行 | **都没有** | 有头像就成了一条消息；有气泡会让人以为能点开/复制 |
| 交互 | 无右键 / 无长按 / 无表情回应 | 没有可操作内容 |

**判定只有一个来源**：`src/utils/messageKinds.ts` 的 `TIP_KINDS` / `isTipKind()`。
`MessageItem.vue`（渲染）与 `messageHeight.ts`（虚拟列表估高）都必须读它 ——
两边各写一份 `kind === "system"` 就会漏掉 `recalled`，估高与渲染差一行即互相遮挡。
守护测试：`src/utils/messageKinds.test.ts`「提示行的判定只有一个来源」。

### 8.2 点名（@）的视角规则（用户 2026-09-26 提，#85）

**同一条消息里同一个 @，自己看和别人看不一样**：

| 谁在看 | 看到什么 | 为什么 |
|---|---|---|
| 被点到的本人 | **`@你`**，且**加重**（`.mention-token--self`） | 名字对自己没有信息量，"在叫我"才是；扫一眼就要能分出来 |
| 其他人 | 仍然是 `@张三` | 别人需要知道点的是谁，折成"你"就废了 |

规则只有**一个来源**：`src/utils/linkify.ts` 产出 `kind: "mention" | "mention-self"`，
渲染端（消息气泡与内容详情弹窗两处）按 kind 挂类名，**不在组件里再比一次名字**。

⚠️ 一条写过的判据差点埋掉的坑：**同前缀昵称**。`张三` 是自己、`张三丰` 是别人时，
`@张三丰` 必须还是 `@张三丰`，不能被前缀匹配折成 `@你` —— 这条有专门用例钉住
（`linkify.test.ts`「@张三丰 @张三」那组）。

**修饰类必须有定义**（本轮新加的护栏）：`designGuards::findModifierClassWithoutStyle`
扫全部 `.vue`，凡是模板上挂了含 `--` 的修饰类而全局 `style.css` 与本文件 `<style>` 里都没有定义 ⇒ 报红。
理由：这类退化的形态是**界面静默变朴素** —— 渲染不报错、类型不报错、测试不报错，
只有用户看得见"高亮没了"。

覆盖面是**模板 class 属性上写死的类名**，三种真实绑定写法各认一处：静态 `class="a b--c"`、
对象 `:class="{ 'b--c': x }"`、三元与数组 `:class="ok ? 'b--c' : ''"` / `:class="['b--c']"`。
**不覆盖在脚本里拼出来的类名**（`:class="[rowLevelBg(r.level)]"` 那类函数返回值）—— 静态扫不出来。
这一格"到底认出了几枚"不写进文档（写了就会漂），由 `designGuards.test.ts`
「全库扫到的修饰类清单要非空转」现算：少于下限即红，红消息里直接打印认出的清单。

⚠️ **这条护栏第一版就漏过一枚**：它当时只认静态与对象两种写法，而筛选 chip 的选中态
（`.gosslan-filter-chip--on`，`ChatSearchDialog.vue`）写的是三元形式 ⇒ 那枚类挂上去也没人守，
且全库扫描**照样绿**（因为该类的定义本来就在）。是"把文档里的枚数拿去现算"这一步抓到它的，
不是那条判据自己报的 —— 通用一条：**判据的覆盖面要靠现算输入清单来核，不能只信判据没红**。
两处实测（都一正一反）：把 `.mention-token--self` / `.gosslan-filter-chip--on` 的定义改名
⇒ 全库扫描各自立刻报红并指到用法行；撤掉即绿。

### 8.3 消息气泡的内边距与行距（2026-10-24 拍板：6px 单侧是有意选择）

iMessage 升级指令给的初始基线是「水平约 12px、垂直约 7–8px」。**实现取 `py-1.5` = 6px 单侧
（两侧合计 12px），并且这条就是验收基线** —— 不是"待修偏差"，之后不许再按 7–8px 判不合格。

理由（同一次收紧的上下文见 `previewMetrics` 里 `TEXT_LINE_RATIO` 的注释）：正文行高已经
从 1.625 收到 1.5、同组行距收到 4px，纵向密度靠这两档在调；再把内边距抬到 7–8px，
单行气泡就从 ~34px 变 ~36–38px，正好回到指令里要点名避免的"上下间距过大"。
可读性那一半不受影响：6px 不改变字号、行高与对比度，本次修的是配色（§3.3），不是密度。

| 形态 | 水平 | 单侧纵向 | 高度的唯一家 | 谁在守 |
|---|---|---|---|---|
| 文本气泡 | `px-3`（12） | `py-1.5`（6） | `previewMetrics.TEXT_BUBBLE_PADDING`（**12 = 两侧合计**） | `designGuards.checkBubbleMetricsCoupling` |
| 合并转发卡 | `px-3`（12） | `py-2`（8） | `messageHeight.MERGE_CARD`（96） | `designGuards.checkMergeCardHeightCoupling` |
| 文件卡 | `px-3`（12） | `py-2.5`（10） | 按内容行展开，无固定高度常量 | —— |

**为什么不统一纵向**：三条的**水平**都是 12px（同一套左右对齐口径），纵向由内容形态决定 ——
文本是行盒、合并卡有 96px 固定高度契约、文件卡是多行块。这正是「统一设计令牌，
不统一内容形态」；把它拉平成一份常量反而是把三种形态的业务绑到一起。

⚠️ **行距不是内边距，别混进这一档**：同组 4px / 换组 10px。4px 的家是
`messageHeight.GAP_BASE`，换组多出的 6px 是 `messageKinds.MSG_GAP_NEW`（同组是
`MSG_GAP_TIGHT` = 0）；渲染端对应 `MessageItem.vue` 的 `pb-1` 与组首 `pt-1.5`。
改任何一档必须同时改渲染与估高两侧，否则虚拟列表按旧值留空、相邻消息遮挡 ——
两侧的等式由运行时探针 `rowpair` 段在真浏览器里量（同组气泡左缘极差 ≤ 1px）。

---

## 9. UI 优先：不可阻断渲染

**规则：交互事件首先更新 UI，所有 IO 异步且不阻断渲染。数据可以晚到，界面不能等。**

1. **点击 → 同帧出反馈。** 按下有 press（§2.3），选中态/打开态**同步**改，不要 `await` 之后再改。
   范例：`openConversation` 第一行就是 `activeConv.value = id`，之后才异步取消息。
2. **数据未到时渲染"过渡态"，不是"空态"。** 切会话时 `messages[convId]` 还不存在 →
   渲染加载骨架（`ChatWindow` 的 `messagesLoading`），**绝不能先闪一句"暂无消息"**。
3. **乐观更新 + 失败回滚。** 本地状态先改，IPC 失败再回滚并提示。
   范例：发送消息先插入 `tmp-*` 气泡；删除好友先移除行、失败再加回。
   **有意的例外**：文件/图片发送**不加**手工乐观气泡——后端会在返回前同步 emit 完整元数据，
   手工拼的"只有文件名"的记录会与真实记录按 `msg_id` 去重竞态而丢元数据（见 `sendFileTo` 注释）。
4. **异步路径必须有终态。** 成功或失败都要落到一个可渲染的状态，
   否则骨架/加载指示器会永久停留（`loadMessages` 的 `catch` 就是这个作用）。

**性能配套**：反馈只用 paint 级属性（`filter` / 背景色 / `transform`），不触发重排；
长列表一律走 `VirtualList`；语法高亮等重活不得放在点击的同步路径上。

### 9.5 错误提示：走统一出口，不要自己拼异常

失败反馈一律 `app.toastError(e, "发送失败")`，**不要**写 ``toast(`发送失败：${e}`)`` 或 `toast(String(e))`。

原因：IPC 抛出的是 Rust 的 `Err(String)` 原文，可能含 device_id、也可能是 `os error 2` 这类英文库错误。
`utils/errors.ts` 会把它收敛成「能读懂 + 可行动」的一句话（并保证原文进 console、不丢排查线索）。
⚠️ 它**刻意不覆盖**已经写好的中文说明（本项目 Rust 侧大量如此，如「对方不是好友，请先扫描添加好友」）
——"一律换通用文案"会把有用信息抹掉，那是另一种错误。

---

## 10. 系统与辅助功能跟随（2026-09-10 第五轮审计新增）

**总原则：跟随系统，而不是要求用户去改 App 的开关。** Apple 2026 版 HIG 把
*Flexibility*（适应不同环境与需求）重新列为设计原则，并明确要求 Liquid Glass 适配
「降低透明度 / 提高对比度」（macOS 27 另有 "Show Borders"）。以下三条为**硬规则**。

### 10.1 辅助功能媒体必须响应

| 系统设置 | 本项目必须做的事 | 实现位置 |
|---|---|---|
| 降低透明度 | 毛玻璃退化为**不透明实底**并去掉 `backdrop-filter` | `style.css` 末尾的 `prefers-reduced-transparency` 块 |
| 提高对比度 | **边界类** token 提档（`border` / `divider` / `hover` / `window-ring`） | `style.css` 末尾的 `prefers-contrast` 块 |
| 减弱动态效果 | 关掉过渡与动画；**JS 驱动的动画必须自己读 `matchMedia` 判断**（CSS 块管不到 JS） | `prefers-reduced-motion` 块 + 动效代码 |

两条注意：

1. **只动表面与边界，绝不在这些媒体查询里改文字色** —— 文字可读性由 `utils/tokenContrast.ts`
   的契约表在亮/暗下逐对保证，在这里改会绕过那道护栏。
2. ⚠️ **这些块必须放在 `style.css` 最末尾**：`.glass` / `.frost` 的定义在文件中更靠后，
   CSS 同优先级下"后定义者胜"，写在前面会被**直接覆盖**（首版即踩，已用无头浏览器实测确认）。

### 10.2 可访问名是准入项（不再是"有 title 就行"）

图标按钮**必须**有 `aria-label`；`title` 只是鼠标工具提示，触屏与读屏都不保证读得到。
两者可以并存（各服务一种输入方式）。

- **护栏**：`utils/a11yLabels.ts` + `a11yLabels.test.ts`（`npm test` 会扫描 `src` 下全部 `.vue`），两组断言：
  - `findUnlabeledButtons` —— 报"纯图标且没有任何名字来源"的 `<button>`；
  - `findUnnamedImages` —— 报"没有 alt"的 `<img>`。
  **新增无名按钮或漏写 alt 都会让测试变红。**
- 组件若自身只有图形（如 `SettingsToggle`），把名字做成**必填 prop**（`label`），
  让"无名开关"在编译期就过不去，而不是靠自觉。
- 纯图标状态（如消息回执的转圈/绿勾）用 `role="img"` + 可访问名 —— 否则读屏用户
  完全不知道消息发出去了没有。

> ⚠️ 护栏的已知盲区：内部含 `{{ 表达式 }}`（如未读徽标、默认头像的 emoji）的按钮会被当作"有文本"而跳过。
> 导航栏的「聊天 / 通讯录」正是这类，它们的名字会退化成裸数字，**仍需人工判断**。

### 10.2.1 图片 alt：装饰性与内容要分开

判据是「**出现过** `alt` 属性」而不是「`alt` 非空」——`alt=""` 是 HTML 规范里
"这是装饰、读屏请跳过"的**正确**写法，真正要禁的是"忘记写 alt"。

| 类型 | 写法 | 例 |
|---|---|---|
| 装饰性头像（旁边已有姓名，或所在行已有可访问名） | `alt=""` | 会话行 / 好友行 / 申请行 / 成员列表里的头像 |
| 默认头像（emoji 小动物，#32） | `aria-hidden="true"` | 与上一行同口径：图形是装饰，人名由旁边的文本承载。判据 `designGuards::findAvatarFaceWithoutAriaHidden` 扫全部 `.vue` |
| 内容图片（图片本身就是信息） | 真实描述 | 消息内图片 `alt="图片消息"`；预览用 `:alt="current?.name \|\| '图片预览'"` |

❌ 不要给装饰性头像写人名 —— 读屏会把同一个名字念两遍（一次来自行标签、一次来自 alt）。

**默认头像长什么样（#32，2026-09-27）**：没上传头像时不再是「按昵称截字」，而是
**emoji 小动物 × 逐对挑过的背景色**（`src/utils/avatarSeed.ts`；表情清单与组合表条数一律现算 —— `AVATAR_PAIRS.length === AVATAR_EMOJIS.length × 3`，本文不抄数字。复跑：`node --experimental-strip-types -e "import('./src/utils/avatarSeed.ts').then((m) => console.log(m.AVATAR_EMOJIS.length, m.AVATAR_PAIRS.length))"`。2026-10-26 按负责人要求把适合做头像的小动物补齐，清单里含蛇）。
种子是**设备 id / 群 id**，不是昵称 —— 两条理由都不会自己守住：昵称可改（改一次换一张脸）、
昵称也能撞（两个人同名就同脸）。现算的额外好处是**不新增跨设备同步字段**：
任何一端拿到同一个 id 就复算出同一张脸，换设备、重装、清缓存都不变。
用户也可以在资料页手动挑一个表达式 + 背景色，或点「随机一个」（`AvatarPresetDialog`）；
选项集与随机算法同源（`AVATAR_EMOJIS` / `AVATAR_BACKGROUNDS`），确认后编码成一张
SVG data URL 走既有头像图片通道 —— 同样不新增协议字段或数据库列。
字母那条路已由 `designGuards::findRetiredLetterAvatarUsage` 判成「不许复活」。

### 10.3 悬停不能是唯一入口（触屏与键盘是**两个**缺口）

**触屏那一半**：任何用 `group-hover:*` 或 `opacity-0` 揭示的元素，都必须同时加 `.hover-reveal`（显示）
或 `.hover-reveal-op`（不透明）——这两个类在 `@media (hover: none)` 下退化为常显。

真实事故：会话行的删除键写成 `hidden` + `group-hover:flex`，**Android 上永远不显示**
——桌面能删、手机删不掉（见 §7.4 / CHANGELOG）。同层的"删除好友"因为有长按兜底才幸免。

**键盘那一半（2026-10-10 补，roadmap N19）**：`display:none` 是**连可聚焦性一起去掉**的，
所以"悬停才现"若用 `hidden` 来藏，键盘用户既 Tab 不到、也回车不了 —— 这与触屏无关，
`.hover-reveal` 那一家也救不了它（它只在无 hover 的设备上把 display 改回 flex）。
新写的"悬停才现的操作"请走 **`.kb-reveal`**（`style.css`）：

- 元素**常驻布局**、按 `opacity` 藏，`悬停 / :focus-visible / :focus-within / .kb-reveal-on` 任一条成立就显形；
- `pointer-events` 必须跟着开合 —— 常驻之后不关掉，那颗看不见的按钮会吃掉它位置上原本的点击；
- 带它的元素必须本就脱开文档流（`absolute`）或处在自适应宽的行里，否则"常驻"会改排版；
- 触屏兜底同写在 `@media (hover: none)` 里，且 **opacity 与 pointer-events 两条都要放开**
  （只放 opacity = 看得见却点不着）；
- 揭示靠父级的 hover 组名（`.group/msg`、`.group/pin`）——**新增一个 hover 组就要在那里补一行**，
  漏了不报错，只是键盘与悬停都看不见（正是本条要防的"写对了但不起作用"）。
- 操作本身请用真 `<button type="button">`。**不要**用 `span role="button"`：role 只让读屏念出"这是按钮"，
  **不给可聚焦性**；它嵌在另一个 `<button>` 里还属不合法的交互嵌套（`designGuards` ⑥ 2026-10-10 起会报这一型）。
  做成同级兄弟，别靠 role 伪装。

配套：触屏上小于 44px 的独立小按钮加 `tap-safe`（见 §2.3）。注意该规则 2026-09-10 之前
**定义了但全库 0 处引用**，属"护栏写了没人用"的典型，code review 时一并核对。

### 10.3.1 平台与输入方式只有一个家（roadmap N11）

本仓的原生体验做法是**通用层 + 各端薄壳**，所以"这台是什么 / 能不能悬停"这类判断**不许在视图层各算一遍**
——散写的 `isMac` / UA 分支会一处一处长成没法维护的分支网（约束里明写的那条）。三个家，按顺序问：

1. **纯样式差异 ⇒ 让 CSS 自己表达**：`@media (hover: none)`、`@media (pointer: coarse)`、
   `env(safe-area-inset-*)`、`prefers-reduced-motion` / `reduced-transparency` / `contrast`。
   这一族已经在 `style.css` 里，**不要往组件里搬**。
2. **平台与输入能力（UA、有没有真悬停）⇒ `utils/platform.ts`**：每个判定都是"纯函数 + 运行时常量"成对
   （`isMacUA`/`isMac`、`isIOSUA`/`isIOS`、`isAndroidUA`/`isAndroid`、`canHoverByMedia`/`canHover`），
   纯函数那一半是为了能在 Node 里单测。判悬停必须走媒体查询**而不是 UA**：窄窗口的桌面仍是 hover 设备，
   宽屏的手机不是。
3. **布局模式（要不要走移动那一套）⇒ `useAppStore` 的 `isMobile`**：那份是"平台优先、宽度兜底"，
   顺序是 Android 首启事故换来的（见 `platform.ts` 的 `resolveMobileLayout` 注释），别在组件里另算一份宽度。

由 `designGuards` ㉟ 守着：视图层出现 `matchMedia(`、`navigator.userAgent|platform|appVersion|maxTouchPoints`、
`@tauri-apps/plugin-os` 即报（注释里的提及不算；`navigator.clipboard` 这类**不是平台判定**的 API 不在名单里）。

### 10.4 外观三态：跟随系统是默认

- 用户意图存 `settings.appearance_mode`（`system` | `light` | `dark`），
  `settings.dark_mode` 是**解析后的结果**（跟随系统时由前端按系统偏好算出后回写），二者并存不冲突。
- store 里 `dark` 是 **computed**（`system → 系统偏好，否则强制值`）：既有 `app.dark` 读取处零改动，
  写入统一走 `applyAppearance()` 这一个出口。
- **`index.html` 的骨架判定必须与 store 完全一致**（骨架先于 bundle 执行，不一致就会看到
  "骨架浅色 → 界面深色"闪一下）。改外观逻辑时两处一起改。
- 强制模式下系统外观变化**不得**影响界面；跟随模式下系统变化要**即时**生效（监听 `prefers-color-scheme`）。

---

## 11. 原生体验：目标 / 结构性账 / 验收口径（2026-10-09 并入本文件）

> **这一节的交互规则已经有不变量家了**：`docs/protocol-invariants.md` 的 **INV-P31** ——
> 悬停揭示必须有非悬停可达路径、小尺寸热区（连同 `tap-safe` 只撑垂直方向这条量程边界）、
> 关闭之后的两个终态（DOM 撤净 + 焦点归还）、以及「先证帧在出再谈还剩没剩」那条量具纪律。
> 这一节继续讲怎么做；**规则本身以 INV-P31 为准**，同一句规矩不在两处各写一遍，
> 否则两处会各自漂（本仓为这件事真翻过车）。

> **为什么不新开 `docs/native-experience-standard.md`**：本文件 §1–§10 已经是原生体验的"公共层"
> （token、交互态、动效令牌、无障碍、窗口边界）。另起一份只会造出**第二个真源**——
> 本仓在"同一个关注点有两个家"上付过真实代价（`AI_PROJECT_HANDOFF.md` 第 4、5 条前面那段）。
> **任务清单也不另建**：原生体验的格子在 `CHANGELOG.md` §12.6.1（N1–N8，已拆出 #127–#130）；
> **性能基线在 `perf/README.md`**（那一节开头是"量具自检"，先读它再读任何数字）。

### 11.1 目标与非目标

| 目标（做对了才算） | 非目标（明确不做） |
|---|---|
| 反馈即时：按下同帧变色（§2.3 两条铁律） | 换 UI 框架 / **并行**引入两套互不相通的动画系统（按 §11.3.6 分界线引入 `motion-v` 属允许范畴） |
| 滚动与列表不抖、不闪、不空（§11.2） | 复刻 iOS 外观（胶囊按钮、大圆角、玻璃拟态铺满） |
| 触摸、鼠标、键盘三条输入路径都能走完（§2.4、§10.2、§10.3） | 为"原生感"加没有信息量的动效、粒子、视差 |
| 平台习惯走系统开关（§10.1、§10.4），且这类判定只有一个家（§10.3.1），不要求用户改 App 设置 | 为视觉效果碰协议 / 加密 / DB / IPC / 消息状态机 |
| 长会话在低端设备仍可用（`perf/README.md`） | 宣称没跑过的平台已通过（一律记 UNVERIFIED） |

### 11.2 列表与滚动：**虚拟化的输入必须现读，不许只在挂载时读一次**

这是原生体验里唯一"结构性"的一条：流畅度不是靠加过渡买来的，是靠不渲染不该渲染的东西、
不重算不该重算的东西。**输入坏一次，整页的流畅度判断全部失真。**

- 规则：`viewport`（可视区高度）这类输入**必须由 `ResizeObserver` 跟着容器真实尺寸更新**。
  只有 `onMounted` + `window` resize 是两个不够的读取点 —— 移动端软键盘弹出、断点切成整页形态、
  常驻辅助窗口重新显示、面板开合挤压布局，这四类路径**都不发 `window:resize`**。
  旧值偏大 ⇒ 整表被算成"可见"（全量渲染）；旧值偏小 ⇒ 滚到下方出现空白。**两个方向都是缺陷。**
- 尺寸读不到 0 时**不写入**（常驻窗口关闭即隐藏 / `display:none`），保留上一个可用值 ——
  与 `VirtualList` 的测量入口拒绝 0 高度是同一个失败方向（写 0 会让整列塌到顶部）。
- **量具必须自证它真的动过**：`perf/probe.mjs` 现在在采数前打印 `scrollerReal`
  （写一次 `scrollTop` 读不回同样的值就是容器根本不是滚动容器）。这条不是抽象洁癖：
  它坏过整整一次，症状是"帧间隔 p50 = 16.7ms 满帧"，而 16.7ms 正是**一个什么都不做的空闲帧**；
  同期那句"估算调用数 0 ⇒ 稳态滚动不重算 ✓"也是假的 —— **调用数为 0 是因为没滚过**。
  复跑：`node perf/probe.mjs 9223`（三步启动法见 `perf/README.md`）。

### 11.3 动效：反馈要短、状态要真、动画不许改变布局

#### 11.3.1 硬约束

1. **反馈可以立刻画，状态必须等真实回执**：发送中的 spinner 可以立刻出现，
   「已送达 / 已读」必须等后端事件；不许用动画掩盖失败（§9.3、§9.5）。
2. **虚拟列表行内禁止入场动画与改变布局的动画**：消息行会被回收/复用，
   行内动画会打断滚动与高度测量（`VirtualList` 的 `offset` 依赖真实 DOM 高度）。
3. **动画不得改变可点击热区**：`transform: scale()` 只做视觉缩放，不改布局；
   按下反馈不能改变行高或把相邻元素推开。
4. **减弱动态效果必须双通道**：CSS 过渡由 `prefers-reduced-motion` 关；
   JS 驱动的动画必须自己读 `matchMedia("(prefers-reduced-motion: reduce)")` 并按无动画路径执行。

#### 11.3.2 档位令牌

| token | 值 | 用在哪 |
|---|---|---|
| `--gosslan-ease` | 强 ease-out | 所有过渡的曲线（Tailwind `.transition` 由 `style.css` 统一覆盖） |
| `--gosslan-ease-spring` | 轻回弹 cubic-bezier | 按下 / 选中 / 浮层出现这类**短促**变化 |
| `--gosslan-duration-fast` | 150ms | 轻反馈（hover / press / 小元素） |
| `--gosslan-duration` | 240ms | 结构性变化（浮层、面板、页面转场） |

仍然**只有两个时长档**。页面转场复用 `--gosslan-duration`，不新增「页面切换 200–320ms」档；
`--gosslan-ease-spring` 只用于短促变化，禁止用在超过 300ms 或位移很大的页面转场上（会晕）。

#### 11.3.3 取值上限

- 按下反馈：100–140ms，缩放不小于 0.9（再小像"按塌了"）。
- 浮层进出：160–260ms；遮罩淡入可以比卡片略慢。
- 页面转场：240ms；只做 `transform` + `opacity`，不做 `width` / `height` / `top`。
- 进度条：用 `transform: scaleX()`，不用 `width`；时长 200–300ms、`ease-out`。

#### 11.3.4 reduced-motion 双通道

CSS 侧：`src/style.css` 末尾的 `@media (prefers-reduced-motion: reduce)` 必须覆盖
`.page-slide*`、`.settings-swap*`、`.gosslan-dialog-*`、`.receipt-slot-appear`、`.gosslan-toast`、
`.unread-badge`、`.nav-glyph*`。

JS 侧：任何 WAAPI / `requestAnimationFrame` / 库驱动的动画必须先读媒体查询；
今天没有 JS 驱动的装饰性动画，新增时按这条执行。

#### 11.3.5 跨端差异

- 桌面：hover 有反馈、press 有缩放；键盘焦点用 `:focus-visible`。
- 移动：没有 hover，press 必须即时；底部导航选中态用「图标 + 药丸底 + 主题色」，
  不用仅靠颜色变化区分。
- iOS 边缘侧滑尚未接管（见 `docs/architecture/routing-and-navigation.md` R7）；
  Android 物理返回由路由历史驱动。

#### 11.3.6 依赖政策

**默认纯 CSS；CSS 做不到的三类才用 `motion-v`。**

用户 2026-10-22 裁决重新引入 `motion-v@2.8.0`（MIT；精确版本，不用 `^`）。同机
`npm run build` 实测：`motion` 拆成独立 chunk 后 gzip 51.02 KB（vendor 从 114.15 回到 114.56）；
这笔成本用户已明确接受。使用边界：

1. **共享布局指示器**：侧栏 / 底栏的选中药丸（`layoutId`）。
2. **列表 FLIP 重排**：群任务看板行在状态分组间移动（`layout` + `layoutId`）。
3. **手势驱动的连续动画**：灯箱拖拽/缩放的 `useMotionValue`。

其余全部继续用 CSS + 令牌（按钮、浮层、页面转场、Toast、徽标、回执、进度条）。

**硬约束**：

- 业务组件**不得直接 import `motion-v`**，统一走 `src/utils/motion/`（设计护栏扫描直连）。
- 每处 JS 动画必须有 `useReducedMotion()` 分支；reduce 档退化为无动画或即时到位。
- `VirtualList` 行内禁止 `layout` 与入场动画（会触发高度重算）。
- 同屏 `motion` 组件数超过 50 时必须拆虚拟化。
- 依赖登记在 `AOCI 认知层` §3；回滚点 = 移除两个首批使用提交 + 依赖两行。

现算：`node -e "const d=require('./package.json');console.log(Object.keys({...d.dependencies,...d.devDependencies}).filter(k=>/motion|gsap|anime|framer/i.test(k)))"` 应得到 `["motion-v"]`（只允许这一套）。

其余两条仍然有效：

- **主题色相关的规则必须写在顶层**（判据 ㉚ `findNestedThemeRuleIssues`）：`::selection` 与 `accent-color`
  一旦被写进别的规则的括号里（例如 `input,textarea,…{ … }`），原生 CSS 嵌套会把它们编译成**后代**选择器
  （`input ::selection` / `[contenteditable=""] progress`）⇒ 整条匹配不到任何东西。
  这种写法**源码里看得见、判据扫得到、界面上没有** ⇒ 这一族只能判**嵌套深度**，
  而且核对要读 `dist/assets/*.css`（读 `src/style.css` 不足以证明它生效）。
- 动画完成 ≠ 业务完成：反馈可以立刻画，状态必须等真实回执（§9.3 乐观更新 + 失败回滚），
  不许用动效掩盖失败（§9.5 错误统一出口）。

#### 11.3.7 出现 vs 状态切换：动画的五条硬约束（2026-11-04 用户全局原则）

适用于**所有**"元素出现/消失、状态在元素内变化"的动效，不限于消息气泡。
真实事故样本：消息回执图标（发送中 → 已送达 → 已读）此前用
`<Transition mode="out-in"> + :key="state"`，每次状态变化先摘掉旧节点（占位宽度塌成 0）
再挂新节点并重播 `scale(0.55)` ⇒ 用户看到"缩一下再弹回来、气泡还跟着抖"。

1. **出现才播一次**：元素从无到有可以有入场动画（可轻微缩放/淡入），但**只随节点第一次
   挂载播一次**。虚拟列表回收/滚动复用**不算**"从无到有"——行内一次性动画必须由
   `computeEnteringId()` 这类"资格现算"决定（见 §11.3.1 第 2 条与 `.gosslan-msg-enter`）。
2. **状态切换不重播**：已存在的元素在状态间变化时，只做平滑互补过渡（透明度交叉淡入 /
   极短位移），**禁止**整体重播 scale / enter 动画。实现上：状态层**常驻**叠在同一个
   固定占位里、用 `[data-active]` 改透明度；**不许**用 `:key` 绑定状态重建节点。
3. **占位稳定**：过渡期间元素占位尺寸与父容器布局不变。判据是**前后
   `getBoundingClientRect()` 一致**，不是"看起来差不多"。所以状态层必须在固定尺寸的
   占位里绝对定位叠放；不同状态图标本身的墨迹大小可以不同，**占位不许跟着变**。
   消息状态图标的**占位列宽 16px 为固定契约**（`.receipt-slot` 的 `h-4 w-4`，由
   [`receiptMotion.test.ts`](file:///Users/wendongfu/Documents/code/gosslan/src/utils/receiptMotion.test.ts)
   钉住）—— 不要为了"看着更松/更紧"来回改这个数，它同时决定气泡宽度是否跳动。
4. **可降级**：`prefers-reduced-motion: reduce` 下只保留淡入淡出，**不做缩放/位移**
   （见 §11.3.4 / §14.10 的 reduce 清单）。
5. **不叠加**：同一元素同一时刻只有一个入场动画；状态快速连变要能被后续状态**就地打断并
   收敛**，不许排队重播。CSS `animation` 只随节点插入触发 ⇒ 天然满足；JS 动画必须先
   `cancel()` 上一段再起新的一段。

**可执行守卫**：状态切换类动效的形状由
[`src/utils/receiptMotion.test.ts`](file:///Users/wendongfu/Documents/code/gosslan/src/utils/receiptMotion.test.ts)
钉住（`data-receipt-state` 常驻层、固定 16×16 占位、`.receipt-layer` 只许 opacity 过渡、
`.receipt-slot` 自身不许带动画、reduce 档用无 `transform` 的淡入）。它带一条**反例自证**：
把旧写法（Transition + key + enter scale）喂进同一个判定函数必须逐条报红 ⇒ 删掉修复会红。

实现模板（照抄即可，别自己发明换节点写法）：

```html
<span class="slot relative flex h-4 w-4 shrink-0 items-center justify-center"
      :class="{ 'slot-appear': appear }">
  <span class="layer" :data-active="state === 'a'" aria-hidden="true">…</span>
  <span class="layer" :data-active="state === 'b'" aria-hidden="true">…</span>
</span>
```

```css
.slot-appear { animation: in 200ms var(--gosslan-ease-spring) }  /* 只在挂载时播一次 */
.layer { position: absolute; inset: 0; opacity: 0; transition: opacity 140ms var(--gosslan-ease) }
.layer[data-active="true"] { opacity: 1 }
@media (prefers-reduced-motion: reduce) { .slot-appear { animation: fade 120ms var(--gosslan-ease) } }
```

#### 11.3.8 同类动画清点表（2026-11-04 只读排查，同日补录 2 项漏列）

口径：状态切换**是否重播**一次性进场动画、是否引起**布局位移**。只列"元素出现/消失、
状态变化"这一类；按压反馈、悬浮变色不算。

**项数不写死**：以本表实际数据行为准（写死数字就会随着加行漂，同 §8.2 那条教训）。
2026-11-04 现算 = **16 行**（初版 14 行，另有 2 项漏列已在当日补上：浮层 popover 与下拉菜单）。
2026-11-05 补 1 行「回到最新按钮」⇒ 现算 **17 行**。
文件路径按 2026-11-04 的真实目录记录（组件已按 `message/` `conversation/` `chat/` 分层，
`ResponsiveLayout.vue` 在 `layouts/`，`designGuards.test.ts` 在 `utils/`）。

| 项 | 动画来源（文件:行） | 状态切换重播？ | 布局位移？ | 风险 |
|---|---|---|---|---|
| 消息状态图标 | 原 `<Transition mode="out-in"> + :key="state"`；已改为常驻层 + opacity（[MessageReceipt.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/message/MessageReceipt.vue#L347-L399)、[style.css](file:///Users/wendongfu/Documents/code/gosslan/src/style.css#L802-L830)） | 原：每次都重播 `scale(0.55)`；**已修**为不重播 | 原：`out-in` 空档宽度塌成 0 ⇒ 气泡跳；**已修**为固定 16×16 | 已修 |
| 未读点 / 未读数徽标 | `@keyframes gosslan-badge-pop`（[style.css](file:///Users/wendongfu/Documents/code/gosslan/src/style.css#L848-L855)）+ [UnreadBadge.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/UnreadBadge.vue#L53-L60)；使用点 [ConversationListItem.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/conversation/ConversationListItem.vue#L204)、[ChatHeader.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/chat/ChatHeader.vue#L100) | 否：计数只改文本、不重建节点；`0→>0` 是挂载（出现，播一次=正确） | 否（`h-4 min-w-4` 固定高） | 低 |
| 任务中心状态/进度 | `scaleX` + `transition-transform`（[TaskCenter.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/TaskCenter.vue#L430-L436)），`animate-pulse` 带 `motion-reduce:animate-none`（436） | 否（进度是连续值，不是进场） | 否（`h-1` 占位固定，`scaleX` 不参与布局） | 低 |
| 连接/在线指示灯 | 类切换底色（[ConversationListItem.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/conversation/ConversationListItem.vue#L199-L201)、[FriendListItem.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/conversation/FriendListItem.vue#L117)、[ChatHeader.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/chat/ChatHeader.vue#L141)） | 无动画（瞬时换色，不重播） | 否（固定小圆点） | 低 |
| 发送按钮 / 录音按钮 | 仅 `transition`（颜色/背景）[MessageComposer.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/chat/MessageComposer.vue#L1064-L1068)；**录音按钮未找到**（2026-11-04 `src/` 全库 grep `MediaRecorder`/`getUserMedia`/"录音" = 0 命中） | 否 | 否 | 低 |
| Toast | `ToastRoot :key="toast.id"` + `data-state` 关键帧（[ToastList.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/ToastList.vue#L26-L30)、[style.css](file:///Users/wendongfu/Documents/code/gosslan/src/style.css#L832-L846)） | 每条新 toast 都是新节点 ⇒ 播一次（正确） | 否（`fixed` 容器，`scale` 只走 transform） | 低 |
| 抽屉/面板开合 | `[data-state="open"]` 关键帧（translate/scale，[style.css](file:///Users/wendongfu/Documents/code/gosslan/src/style.css#L1682-L1698)） | 开合各播一次（state 只在开合时变） | 否（`transform` / overlay） | 低 |
| 浮层淡入淡出（表情面板 / 消息时间 / 回应明细 / 附件菜单） | `.gosslan-popover-in`（[style.css](file:///Users/wendongfu/Documents/code/gosslan/src/style.css#L978-L986)）+ 使用点 [MessageItem.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/MessageItem.vue#L1754) | 否：**`opacity` 单属性**过渡，`data-state` 只随开关变，元素由 Presence 生命周期管理、不重建节点 | 否（只动 `opacity`；`transform` 属于 floating-ui 定位层，碰了会错位） | 低 |
| 右键 / 下拉菜单 | `.gosslan-menu[data-state="open"]`（[style.css](file:///Users/wendongfu/Documents/code/gosslan/src/style.css#L1487-L1491)）+ 使用点 [ContextMenu.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/ContextMenu.vue#L83)、[FriendContextMenu.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/conversation/FriendContextMenu.vue#L8)、[GroupTasksBoard.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/GroupTasksBoard.vue#L1720)、[TodoPickField.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/TodoPickField.vue#L87) | 否：**`opacity` 单属性**、开合各播一次，不重建节点 | 否（`min-width: 168px` 固定，`opacity` 不参与布局） | 低 |
| 骨架与加载态 | `boot-breathe` 无限循环（[skeleton.css](file:///Users/wendongfu/Documents/code/gosslan/src/boot/skeleton.css#L220) 及 241-249）、`boot-hide` 的 opacity 过渡（[skeleton.css](file:///Users/wendongfu/Documents/code/gosslan/src/boot/skeleton.css#L70-L73)）、`.spinner-icon` 旋转（[style.css](file:///Users/wendongfu/Documents/code/gosslan/src/style.css#L1473)） | 循环类，非入场；不存在"重播" | 否 | 低 |
| 列表项增删 | 消息行**禁止**逐项进场（[designGuards.test.ts](file:///Users/wendongfu/Documents/code/gosslan/src/utils/designGuards.test.ts#L5186)）；motion-v 只用于**移动端底栏**共享布局药丸（[ResponsiveLayout.vue](file:///Users/wendongfu/Documents/code/gosslan/src/layouts/ResponsiveLayout.vue#L1105-L1168) 的 1105/1126/1149/1168、[GroupTasksBoard.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/GroupTasksBoard.vue#L1320)）；**桌面 rail 已改为常驻节点 + CSS transform**（[NavRail.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/NavRail.vue)、§11.3.9） | 否 | 药丸只动 `transform`，不推列表 | 低 |
| 设置分区切换 | 默认（同时）模式的 `<Transition name="settings-swap">` + 退场层绝对定位（[SettingsWindow.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/SettingsWindow.vue#L236-L268)、[style.css](file:///Users/wendongfu/Documents/code/gosslan/src/style.css#L1652-L1671)） | 否：不再 `out-in`、不做位移，只做 opacity 交叉淡入 | 否：新面板立即在流里占住最终高度，旧面板绝对定位淡出 | 已修（2026-11-04） |
| 整页进场（移动端下钻/返回） | `page-slide*`（[ResponsiveLayout.vue](file:///Users/wendongfu/Documents/code/gosslan/src/layouts/ResponsiveLayout.vue#L1194-L1204) 的 1194/1199/1204、[SettingsPanel.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/SettingsPanel.vue#L197)、[LogViewer.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/LogViewer.vue#L480)、[FavoritePanel.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/FavoritePanel.vue#L819)） | 整页导航语义，播一次（正确） | `transform` 不参与布局 | 低 |
| 图片灯箱 | 开场/收场 **FLIP**：纯 `transform`（`scaleX/scaleY` + 中心对齐平移，映射只由 [imageZoom.ts](file:///Users/wendongfu/Documents/code/gosslan/src/utils/imageZoom.ts) 算）+ 外壳 `opacity` 的 `<Transition>`（[ImageLightbox.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/message/ImageLightbox.vue#L180-L330)、[#L546-L553](file:///Users/wendongfu/Documents/code/gosslan/src/components/message/ImageLightbox.vue#L546-L553)，带 `motion-reduce:transition-none`）。桌面与移动**同一组件、同一条 store 路径**（`useImagePreview`），覆盖层在窗口内按视口定位 | 打开：覆盖层从被点缩略图**放大**展开一次；翻图（`index` 变化）不重播；`prefers-reduced-motion` 不缩放、只淡入 | 否：不写 `left/top/width/height`，不重排；位移只由 transform 表达 ⇒ 不存在横向滑动（"向右滑一下"那种布局补间已无入口） | 已修（2026-11-05 拍板 B：删独立预览窗，桌面统一走覆盖层） |
| 回到最新按钮 | 只在可见时挂 `.gosslan-back-to-latest` 的 fade（[BackToLatestButton.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/chat/BackToLatestButton.vue)、[style.css](file:///Users/wendongfu/Documents/code/gosslan/src/style.css#L1007)）；可见性由 [backToLatest.ts](file:///Users/wendongfu/Documents/code/gosslan/src/utils/backToLatest.ts) 的**现算几何**驱动，不跟 `pinned` 的陈旧值。**位置恒定**（2026-11-08）：`bottom` 只吃 `calc(1rem + bottomOffset)`，不读滚动位置、不量分割行；11-06 那套"逐级上移避让"已删除（运行时探针 `--only=backjump` 实测连滚 0→800px 时 `top` 曾出现 `372→336→300→372`，唯一值 3 个、跨度 72px） | 否：可见状态内的重渲染不重挂 fade 类；每次"从无到有"播一次 | 否（`absolute` 浮层，不推列表）；贴底时 `pointer-events: none` + `opacity-0`，热区只有 36×36 本体（不挂 `tap-safe`、无 `::after` 扩热区） | 已修（2026-11-05 热区；2026-11-08 位置恒定 —— 探针 `--only=backjump` 判据：整条滚动序列唯一值必须只有 1 个） |
| 新消息进场 / 抖动 / 任务闪烁 | `.gosslan-msg-enter`：类名绑在消息行自己的根节点上（[MessageItem.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/MessageItem.vue#L1679)），资格由 `computeEnteringId()` 在会话层现算（[ChatWindow.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/ChatWindow.vue#L1287)）后经 `:enter` 传进去 —— **不许**再用父层透传 `class`：该组件是 fragment 根，透传的 class 落不到元素上，还会每次渲染打一条 `Extraneous non-props attributes` 警告（2026-11-21 修，动效此前从未生效）；`.gosslan-shake`（[ChatWindow.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/ChatWindow.vue#L1715)）、`.todo-row-flash`（[GroupTasksBoard.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/GroupTasksBoard.vue#L1214) 与 #L1323） | 否（各自按触发播一次） | 否（只 `opacity`/`transform`） | 低 |
| 图片骨架 | 定宽 `w-52` + **稳定外框**（[MessageImageBubble.vue](file:///Users/wendongfu/Documents/code/gosslan/src/components/message/MessageImageBubble.vue#L136-L167)） | 否 | 有 w/h 的消息：预留 == 真实高；**无尺寸的旧消息固定 288 外框**，解码完成不再收缩（代价：横图在框内上下留白）。无法推算比例的类别见 §11.3.9 末尾 | 已修（2026-11-04） |

补录两项的判据（2026-11-04 只读）：`src/**/*.css` 全量 `animation:` 枚举 33 处，除循环/spinner 类之外，
只有 `.gosslan-popover-in` 与 `.gosslan-menu[data-state]` 这两组"出现/消失"动效未进初版表；两者都只动
`opacity`、都不重建节点，因此风险低，但**遗漏本身是这张表的缺陷**，已补。

**图片灯箱那行的运行时判据（2026-11-05）**：`node scripts/check-ui-runtime.mjs --only=imgzoom`
逐帧量被点缩略图与查看器图的实际矩形/`transform` —— 首帧 ≈ 缩略图矩形、水平位移恒为 0、
宽度单调增大、关闭最后一帧 ≈ 缩略图矩形、reduce 档不缩放、冷/热态真鼠标连点 3 次必开 3 次。
反例自证见该段注释（把 FLIP 或 `loaded` 门控改回去，对应判据必红）。

**为什么桌面不做"窗口级补间"（2026-11-05 实测结论，随后整条路径删除）**：窗口级的做法是
"先以缩略图矩形建窗，再 160–200ms 把 position+size 补到目标"。数学部分当时实现过并单测过
（端点精确 / 单调 / 钳制 / 时长兜底 / DPR 只乘一次 / 撕裂检测），但 macOS 实测不通过：

- 探针用**生产同一条**逐帧驱动跑真窗口，4 轮开/关：`end_error_px=0/1`（终点精确）、`monotonic=true`；
- 但 `max_tick_ms=20`（一帧预算 16ms ⇒ ~50fps，掉帧），单帧最大位移 240–282px；
- 且 8 次补间里有 **2 次** `skew_reads=1` —— "位置已动、尺寸还没落"的中间帧。
  这是 tao 的结构性后果（`set_outer_position` 与 `set_inner_size` 是两条 main-queue 派发），
  不是参数没调好。

判定标准是"看起来稳、不晃"，一次不同步的中间帧就是一次撕裂 ⇒ 用户 2026-11-05 拍板 B：
桌面端改为**应用内覆盖层**，与移动端共用同一组件与同一条 FLIP。窗口补间的生产代码、常量、
埋点与探针已随该方案**整条删除**（`previewHosting.test.ts` 有一条反空转扫描，防止它复活）。

### 11.3.9 桌面一级导航：指示条与内容共用一条时间轴

用户 2026-11-04 反馈：「点消息/通讯录时，内容已经切过去了，左边药丸才滞后滑过去」。根因是
**指示条用 motion-v 共享布局弹簧（~250ms）**，而左列内容在同一个 tick 里已经硬切换完 ⇒
两者不在一条时间轴上。约束如下：

- **同一组常量**：药丸位移（`.rail-active-pill` 的 `transition`）与左列内容淡入
  （`.conv-view-fade-a/-b` 的 `animation`）都只读 `--gosslan-nav-switch-duration` /
  `--gosslan-nav-switch-ease`（[style.css](file:///Users/wendongfu/Documents/code/gosslan/src/style.css)）。**不许**分别在两处写字面量。
- **常驻节点**：药丸是 rail 容器里的**一个**节点，位置由 `translateY(index × 52px)` 表达；
  不用 `v-if` 按选中项重建、不用共享布局弹簧。切到不在 rail 上的状态（`me`）时只把 `opacity` 归零。
- **快速连点就地收敛**：CSS transition 以**当前计算值**为起点改目标，不排队补播中间项。
- **reduce 档**：药丸 `transition: none`（直接落位）；内容淡入同样受仓库全局的
  `animation-duration: 0.01ms !important` 约束，观感等同瞬时 —— 这一档只保证"没有位移/缩放"。
- 移动端底栏药丸仍是 motion-v `layout-id`（整页 push/pop 语义下不存在"指示条与内容分离"）；
  若将来移动端也出现同类反馈，用同一组常量改它，而不是另起一套时长。

**图片比例无法推算的类别**（固定 288 外框，不做近似）：

1. **没有 `width`/`height` 元数据的旧消息**：载荷里只有 `src`，比例只能靠解码后的
   `naturalWidth/naturalHeight` 才知道；解码前任何"估算"都是猜。
2. **后端读不出文件头的格式**（例如 HEIC 等容器，`content` 里的 w/h 缺失）：与第 1 类同形。
   这两类在解码完成前**无法**得到比例 ⇒ 保留固定外框（`IMAGE_BUBBLE_HEIGHT`）保证
   `boundingClientRect` 前后一致；代价是横图在框内上下留白（稳定优先于紧凑，用户 2026-11-04 裁决）。

### 11.4 平台分层：**这一条目前是"待收口"，不是"已生效的规矩"**

现状（先记账，别写成已经做完了）：`src/utils/platform.ts` 是平台判定的**命名出口**
（`isMac` / `isAndroid` / `isIOS` / `resolveMobileLayout`），但**组件里散写这三个标识符的文件不止一个**
⇒ "所有平台分支都走这一个家"**今天不成立**。

- 计数**不在这里写数字**（写了就会漂，而且本文件 §8.2 已经记过一次"判据覆盖面要靠现算核对"的教训）。
  现算口径固定为：`grep -rlE '\b(isMac|isIOS|isAndroid|isWindows|isMobile)\b' src/components --include="*.vue" | wc -l`
  （**`--include` 必须加引号**，不加引号在 zsh 下会被 glob 吞掉、报 `no matches found`，那条空结果不是"搜过没有"）。
- 收口方向（属可维护性 + 原生体验，按优先级排在稳定/流畅之后，**不在本轮顺手做**）：
  新增交互一律不自己判断平台，先问 CSS 能不能表达（`@media (hover: none)`、`env(safe-area-inset-*)`、
  `prefers-*`），不能表达才走 `utils/platform.ts`；已散写的那几处等一次专门的收口改动
  （散写点搬家会动到 §11.2 那条量具和窗口生命周期，必须单独一次可回滚的改动 + 单独一次门禁）。
- 公共层（不随平台变）：§1 圆角、§2 交互态、§3 配色、§8 排版、§9 UI 优先、§10 无障碍与系统跟随。
- 适配层（只在真实需要时存在，且必须是**有名字的一处**）：`utils/platform.ts`（判定）、
  `utils/haptics.ts`（触觉，§2.3 含三端能力差异）、`env(safe-area-inset-*)`（安全区）、
  `components/TitleBar.vue` + `components/window/AuxWindowShell.vue`（窗口 chrome，§5）、
  `composables/useBackLayer.ts`（Android 返回层；iOS 侧滑 wry 未开 ⇒ 页内返回按钮，那条注释是准的）。

### 11.5 验收口径：每一项要么挂得上复跑命令，要么明写未测量

| 维度 | 今天的判据（**可复跑**） | 今天测不到的（不许从这里读出结论） |
|---|---|---|
| 流畅度 | `perf/probe.mjs` 的 `scrollerReal` + `virtualizationOK` 双真，再 `perf/run.mjs` 的 `longFramesOver50ms` 与 p95；**§八 那句「无布局跳跃」现在也有现算判据了** —— `PERF_ONLY=resize node perf/run.mjs`（量具五，目标页要带 `&fit=1`）：2026-10-10 现读 900→560→900→1200 四档里阅读态锚点行与它的亚像素偏移全同、`scrollTop` 一字未变，贴底态三档 `bottomGap` 恒 0 | **真机 60Hz/高刷设备上的实际帧表现**；**低端设备目前只有同机模拟降速的数**（量具六：4× p50 54.9、6× p50 77.4 ms、长帧 149/150 ⇒ 没有任何自适应降级，掉帧按 CPU 线性放大），低端 Android / 低功耗 macOS **实机仍未测**；**撤掉 CDP 视口覆写（回到真实窗口尺寸）那一态没读到**（`afterClearVp.landed=false`）；WKWebView / WebView2 / Android 的缩放锚定行为未测 |
| 结构性成本 | 同上的 `offsetsRebuilds`（整表前缀和重算次数）——**它现在是"每帧一次"这一格开着** | 10 万档（`run.mjs` 180s 超时没跑完，归因未定，见 `perf/README.md`） |
| 响应性 | §2.3 按下瞬时 + `:active` 里 `transition-duration: 0s`（由 `designGuards` 守着）；§9.1 点击同帧改 UI；**输入到首帧的毫秒数现在有量具了** —— `perf/latency.mjs`（CDP 真鼠标 → 真实 `BaseModal` 面板第一次带上计算样式那一帧），2026-10-10 基线 p50 15.5 / p95 17.4 ms、reduce 档 p50 14.5 / p95 15.6 ms | **真机 WebView**（WKWebView / WebView2 / Android）的输入到首帧：未测；且这台量具**分辨率就是一个采样帧**（≈16.7 ms）⇒ 不许拿它论证一帧之内的快慢，也不含网络与数据库 |
| 稳定性 | `npm test`（含 `tokenContrast` / `a11yLabels` / `popupRegistry` / `VirtualList` 卸载出口那条护栏）+ `verify-guards.py` | 长时间运行：**600 步滚动已有数**（`PERF_ONLY=mem node perf/run.mjs 20000` ⇒ 堆 7.12 → 7.48 MB、DOM 元素第二轮不再长、`JSEventListeners` 恒 8），**小时级长跑、真图 / Blob-ObjectURL、Detached DOM 三格仍未测**；长跑那一头已从「两个端点」扩成**中间序列**（`PERF_MEM_STEPS=3000 PERF_MEM_BLOCK=500`，每 500 步一采）：2026-10-10 现读 6000 步里堆 7.15–7.26 MB、DOM 元素恒 108、`JSEventListeners` 十二个点全是 8 ⇒ 四类计数无一条上行。§七 第 7 项「后台 / 重新显示」这一态现在有数了 —— `node perf/background.mjs`（量具七，读**真实应用页**，阳性对照＝开跑先要求看到 `delay=5000` 且回调含 `Topology` 的注册，看不到就退 1 判读数作废）：2026-10-10 现读前台 20 s 内那条 5 秒刷新 **4 次＝一条不差**，隐藏 330 s 内只有 **16 次**（前 60 秒仍满速 12 次，**节流落在隐藏后 60–120 秒之间**，之后每分钟 1 次），回到前台又 4 次；两把独立尺（页内 shim 次数 / CDP 异常条数）逐档相等 4/4、16/16、4/4；整段隐藏期本页脚本总时长 **5 ms**、`JSEventListeners` 恒 58 ⇒ 给那条刷新补 `document.hidden` 门的收益是**有上界**的（最多那 12 次），这条判定不再是「常识」；⚠️ **这一态只有 Chromium 一个引擎**：WebView2 未实跑、WKWebView / Android WebView 的后台定时器策略一条证据都没有，且「另开标签模拟隐藏」≠ 窗口最小化 ≠ 移动端切后台 |
| 无障碍 | §10 四条（可见焦点、可访问名、hover 不是唯一入口、系统三开关）各有判据 | 读屏软件真机播报（NVDA/VoiceOver）：未测；`::selection` 那一格见 `CHANGELOG.md` §12.6.1 的 N7 |
| 资源开销 | `npm run build` 后现量 dist，**两个口径一起报别混**：`du -sk dist`（按文件系统块，2026-10-10 = 2828 KB）与「逐文件字节求和」（同一天 = 2,479,504 B ≈ 2.4 MB），两者差约 15% 是块大小不是体积涨了；chunk 直接引 vite 自己那行打印（十进制 kB + gzip），别自己换算成 KiB（同一个 main chunk 是 `297.66 kB / gzip 90.09 kB`，换算成 KiB 就变成 291 —— 那不是回归，那是单位）。依赖数现读 `package.json`：`node -e "const p=require('./package.json');console.log(Object.keys(p.dependencies).length, Object.keys(p.devDependencies).length)"`（2026-10-10 = **13 9**；⚠️ 这里必须用 `Object.keys(...).length` —— `dependencies` 是对象不是数组，写 `p.dependencies.length` 会印 `undefined undefined`，这条命令本身就被这样抓出来过一次） | Windows / Android 安装包体积（出包机不在本机） |

**当前真数（2026-10-10 现跑，跑法见上面两行）**：`npm test` **869 例 0 失败**（同日 earlier 861 ⇒ 本轮 N16 与 N22 各加 4 条静态判据，两条改动都动过应用码）；内存与长时运行那一格也不再是空的：`PERF_ONLY=mem node perf/run.mjs 20000` 现读 **600 步滚动堆 7.12 → 7.48 MB、DOM 元素 60 → 120 后第二轮没再长、`JSEventListeners` 恒为 8**（只到 600 步，小时级长跑与真图/ObjectURL 那一半仍未测；复跑命令与口径在 `perf/README.md` 量具四那一节）；
缩放不跳位那一格也不再是空的：`PERF_ONLY=resize node perf/run.mjs 20000`（量具五，2026-10-10 两跑）阅读态四档锚点 `m-19898 @ -154px` 全同、`scrollTop` 恒 2532531，贴底态 `bottomGap` 恒 0 —— 复跑命令与两处未测的边界在 `perf/README.md` 量具五那一节，工单是 roadmap N28；
生产构建 `dist` 按块 **2828 KB** / 按字节 **2.4 MB**，最大单个 chunk 是入口那份（vite 打印 **297.66 kB，gzip 90.09 kB**，19 个 js 合计 973 KiB）；
依赖 **13 运行时 + 9 开发 = 22 项**，**动画库 0 项**（现算：那 13 项里没有任何动效库 —— 复跑就是把上面那行列名单的命令改成打印名字）。
⚠️ chunk 的**文件名带 hash，别抄文件名**，要引用就引"跑 `npm run build` 后看 vite 打印那几行"。
⚠️ 这一段自己就是"数字会当天漂"的现场：它原先写的是 855 例、且响应性那格写着"没有量具，记未测量" ——
两处都在 2026-10-10 这天被现跑的数与 `perf/` 第三台量具推翻，所以口径改成**只报命令 + 报数并注明是哪天现量的**。

### 11.6 禁止事项（汇总本文件已有的红线，不新立规矩）

1. 不为视觉碰协议 / 加密 / DB 结构 / IPC 契约 / 消息状态机 / 传输 / 群同步（`AI_RULES.md`、`docs/protocol-invariants.md`）。
2. 不删、不跳、不降、不伪造判据；**静态源码断言不等于真实界面通过**（§11.5 那一列"测不到的"就是这么来的）。
3. 不给窗口根容器或标题栏按钮画圆角（§5）；不让浮层盖住 caption（§5 的 z 阶梯，超过 85 会被判红）。
4. 不把操作藏在 hover 后面（§10.3 真实事故：Android 上永远不显示）。
5. 不在辅助功能媒体查询里改文字色（§10.1：那会绕过 `tokenContrast` 的契约表）。
6. 改字号/行高必须同步行高配对与高度估算常量（§1.4、§8）——**否则虚拟列表错位**，这一条与 §11.2 是同一件事的两面。
7. 动画不许成为操作的前置条件，也不许在 `prefers-reduced-motion` 下留下没有反馈的死角。

### 11.7 例外怎么记（沿用本文件既有格式）

例外必须写全三样：**这是哪一条的例外 / 为什么它是例外 / 什么时候这条例外失效**。
现存的三例：`sendFileTo` 不加手工乐观气泡（§9.3，后端会先 emit 完整元数据）、
骨架屏允许字面值（§4，跑在 bundle 之前读不到 CSS 变量）、`--gosslan-msg-size` 允许偏离五档标尺
（§8，用户阅读偏好优先于标尺）。**新增例外照这个格式，不许只写"这里特殊"**。

### 11.8 回归要求（改动半径决定要跑哪一层）

| 动了什么 | 至少要跑 |
|---|---|
| token / 配色 | `npm test`（`tokenContrast` 读真实 `style.css`）+ `index.html` 骨架同步（§4） |
| 列表 / 滚动 / 虚拟列表 | `node perf/probe.mjs`（两个自检都必须 true）；动了估高还要 `messageHeight` 那组用例 |
| 浮层 / 弹窗 / 键盘 | `npm run test:ui-runtime`（仓内 CDP 探针，真键盘事件 + 真 DOM，见 `CHANGELOG.md` §12.6.1 那条改写） |
| 窗口 / 辅助窗口几何 | `npm test` + `verify-guards.py`（`aux_window_*` 那几条锚点） |
| 源文件搬家 / 大改 | `python3 scripts/verify-guards.py --list`（秒级、不注入）——**锚点会被搬家静默弄死** |

### 11.9 弹窗关闭之后：**先证帧在出，再谈"还剩没剩"**（2026-10-10 两轮实测）

浮层的关闭验收要写成**命中测试**（同一个坐标再真点一次，打不打得到底下的东西），不是 class、
也不是"面板 opacity 是 0" —— 这条不变。但同一格上还挂过一条**已被证伪的结论**，值得留在文档里：

> 一版登记为 P1 的「✕ 关完之后 portal 里留一层看不见但吃掉点击的浮层」（四处现场都复现，
> 包括生产形状的宿主），**不是应用的行为**：headless 探针页 `visibilityState=hidden`、静止时
> 不出帧，而 Headless UI 的过渡收尾要靠 `disposables.nextFrame`（两层 `requestAnimationFrame`）
> ⇒ 离开过渡永远停在第一步，类名停在 `leave-from`（`opacity-100 scale-100`），壳一直挂着。
> 泵帧之后同一批现场全部 `dlg=0`。**`BaseModal.vue` 一字未改。**

所以本节的规则（新立浮层时适用，与层级阶梯 ㉕ 同层，`BaseModal` 是唯一的外壳）：

- **关闭的验收按"同一个坐标再真点一次，打不打得到底下的东西"写**，不按"看得见吗"写。
  看不见却还接得住点击的层，自查最难，用户读到的症状是"点了没反应"。
- **读"关掉之后"之前，先让量具自证在出帧。** 凡靠 CSS 过渡收尾的组件（Headless UI 的
  `TransitionChild` / `TransitionRoot`、Vue 的 `<Transition>`、WAAPI）都要两帧才收尾；页面冻住时
  读到的是**停在中间的壳**——那是量具的形状，不是界面的形状。探针里的落点：`boot()` 那条
  「量具在出帧」（泵 6 次 `captureScreenshot` 期间 rAF ≥ 2 次；这条红是**量具红**，不是产品红）
  与 `readAfterClose()`（先泵帧再读），见 `scripts/check-ui-runtime.mjs` 的 `runOverlay`。
- **焦点要还回去**（N14，2026-10-10 已修）：关完之后 `document.activeElement` 要回到打开它的那个元素。
  外壳里唯一的落点是 `BaseModal` 的 `@after-leave` + `nextTick` —— 早一步 `Dialog` 还挂着，
  它自己的 FocusSentinel 会把刚设的焦点抢回弹窗内部；且只在焦点确实掉到 `body` 时才还，
  带 `preventScroll: true`（归还焦点不许顺手把底下那页滚走 —— 约束 7）。
- 关闭有两条实现路径（Headless UI 自己那条 vs 宿主直接翻 `open`），**两条都要量**。
  上一版正是拿"两条路径结果不同"当成了产品结论；实测差别其实不在谁发起关闭，
  在**读的那一瞬间帧出没出**。

**仍未尽的一半**：真机（WKWebView / WebView2 / Android）上"关闭那一刻窗口正好被遮挡 ⇒ rAF 停"
会不会留下同样的中间态、以及窗口重新显示时它会不会自愈，**未实测**；人工步骤归 Smoke-11。

## 12. 导航与层级（R1–R7）

完整路由表、状态派生与验证记录见 `docs/architecture/routing-and-navigation.md`。这里只留必须记住的七条：

- **R1 逐级下钻、逐级返回**：返回目标 = 进入来源（`router.back()`），不是硬编码页面。
- **R2 上层界面一定能返回**：页内返回控件 / `Esc` / `⌘[` / `Ctrl+[` / `Alt+←` / Android 物理返回，至少有一条。
- **R3 桌面端也要有「上一级」**：好友资料、收藏详情、设置二级在桌面端同样要有显式返回。
- **R4 模态与下钻区分**：模态用「完成 / 取消 / 关闭」，不占用路由返回语义；下钻页用「返回」。
- **R5 不跨级跳转；标题由路由 meta 提供**：移动端 `MobilePageFrame` 不再手传字面量标题。
- **R6 返回时恢复离开时的状态**：每会话滚动位置、输入草稿、焦点。
- **R7 平台差异显式声明**：iOS 边缘侧滑未接管靠页内返回；Android 物理返回必须能一路退到退出应用。

**路由与浮层的边界**：页面级进 router；弹窗 / 菜单 / 灯箱继续用 `useBackLayer` 的手工栈。
两套都听 `popstate`，顺序已在 Chromium 实测（开弹窗 → 返回 → 只关弹窗、路由不变）；
Tauri WebView 真机仍未测。

## 13. 性能编码禁令

完整清单与已修/未做项见 `AOCI 认知层`。三条铁律：

1. **模板里不调 O(n) 函数**：`v-for` 行内最多一次查表；`memberProfile(id)`、`nicknameOf(id)`、`rowTitle(f)` 这类先在 `computed` 里算成行数据。
2. **长列表必须有上界或虚拟化**：可变长集合要有 `MAX_*` 常量；虚拟列表行内禁止入场动画与改变布局的动画。
3. **IPC 不在 `watch` 的数组 getter 里**：`watch(() => [a, b, c])` 的依赖一变就发一次请求；「消息条数」不许进链路查询的依赖。

**依赖决策**：默认纯 CSS；引动画/UI 库必须给出「哪个具体交互现有方案做不到」的证据 + 同机产物增量。
2026-10-22 用户裁决引入 `motion-v@2.8.0`：只用于共享布局指示器、列表 FLIP、手势连续动画三类；
图片缩略图不做 layout 补间（解码后的高度变化只瞬时落定，切会话由消息列整列淡入）；
同机产物增量见 §11.3.6。业务组件不得直连，必须走 `src/utils/motion/`。


## 14. 交互反馈规范（按钮 / 浮层 / 转场 / 消息 / 表单 / 通知 / 手势）

> 本节只收「用户操作 → 应该看到什么」这一层。令牌、红线、导航层级与性能禁令已分别在
> §11.3 / §12 / §13；这里不重复，只把散落的交互口径收成可直接执行的条文。

### 14.1 按钮与图标

五态：rest / hover / press / focus / disabled / loading。

- **press 统一 `scale(0.97)`**（全局 `:where(button…)`，见 `src/style.css`），100–140ms；
  按下必须同帧有反馈，不能等异步。
- **disabled**：`cursor: not-allowed`，不响应 press；**loading**：按钮保持原尺寸，
  内部换 `Spinner`（`src/components/ui/Spinner.vue`）并带 `aria-busy`，禁止把按钮缩成一个转圈。
- 图标按钮必须有 `aria-label`（§10.2）；热区不小于 44px（§2.3）。
- 图标规格：rail 22px / 移动底栏 20px，线宽 1.9、选中 2.35；四枚导航图标只走
  `src/components/ui/NavIcon.vue`（不直连 lucide）。
- 发送（主按钮，实心）/ 附件（图标按钮）/ 更多（图标按钮 + 菜单）三档的禁用条件必须由
  业务状态决定，不许只靠视觉置灰。

### 14.2 页面与面板转场

- 移动端进入：`gosslan-dialog-page-in`（`translateX(100%) + opacity 0.4 → 0`）。
- **返回必须是相反过渡**：`gosslan-dialog-page-out` 向右退出；列表↔聊天由
  `ResponsiveLayout` 的对称 `translate` 完成（两侧一起动，不露出底色）。
- 桌面端页面切换：`.page-slide` / `.settings-swap`，只动 `transform` + `opacity`，240ms。
- 面板内切换：设置分区用 `.settings-swap`；消息回执用 `.receipt-swap`。
- 禁令：转场期间不得阻塞输入与发送；不得改变 `width/height/top/left` 等布局属性；
  虚拟列表行内不得加转场。

### 14.3 导航选中态（rail 与底栏共用一份）

三通道同时成立：**图标描边加粗（1.9 → 2.35）+ 药丸底（`color-mix(primary 13%)`）+ 主色图标**。
药丸由 `motion-v` 的共享布局动画在两项之间移动（`layout-id`），弹簧 220ms；reduce 档即时到位。
不允许只用颜色变化区分选中。桌面 rail 与移动底栏必须走同一个 `NavIcon` 出口。

### 14.4 浮层：弹窗 / 抽屉 / 菜单 / Tooltip / Popover

- 居中弹窗：`gosslan-dialog-pop-in`（`translateY(8px) scale(0.96)`，240ms）。
- 底部抽屉：`gosslan-dialog-sheet-in`（`translateY(100%)`，240ms）；关闭 180ms。
- 菜单：`.gosslan-menu[data-state="open"]` 140ms 淡入；**只动 opacity**，不碰 floating-ui 的定位 transform。
- Tooltip 继续用原生 `title`（平台原生反馈；不建自研 Tooltip）。
- **关闭通道矩阵**：

| 通道 | 弹窗 | 抽屉 | 菜单 | 灯箱 |
|---|---|---|---|---|
| ✕ / 取消 | 有 | 有 | — | 有 |
| `Esc` | 有 | 有 | 有 | 有 |
| 点击外部 | 有（遮罩可点） | 有（遮罩可点） | 有 | 有 |
| Android 物理返回 | 先关浮层 | 先关浮层 | 先关菜单 | 先关灯箱 |
| 页内返回 | 下钻页用 | — | — | — |

遮罩可点击关闭；Toast / 拖拽提示层 `pointer-events-none`。z 阶梯沿用既有阶梯，新增浮层 ≤80
（Toast 的 z 档是唯一例外，见 `ToastHud.vue`）。

### 14.5 消息反馈

- 发送五态：`sending`（单勾 + 小 spinner）/ `sent`（单勾灰）/ `delivered`（双勾灰）/
  `read`（双勾主题色）/ `failed`（红叉 + 可点重发）。五态都必须在 `MessageReceipt.vue`，
  不许在别的组件再画一套。
- 状态切换用 `.receipt-swap`（120/200ms），不改变行高。
- 新消息到达：未读徽标 `gosslan-badge-pop` 只在挂载时播放，数字变化不重播；
  新消息本身不得在虚拟列表行内加入场动画。
- 切换会话：同帧切换视图（§9.1），不等待转场；引用/转发草稿必须随会话清理。
- 建群 / 重命名 / 删除：成功走 `app.toast`（success/info），失败走 `app.toastError`；
  删除失败必须回滚（§9.3）。撤回/删除的提示行规范见 §8.1。
- 每会话草稿与滚动位置恢复见 `docs/architecture/routing-and-navigation.md` §6。

### 14.6 图片与文件传输

- 缩略图：骨架屏 §4；长列表 `<img>` 必须 `loading="lazy" decoding="async"`（反模式 #1）；
  例外只有灯箱大图与「自身 @load 前 display:none」的消息图（组件内有 `img-eager-ok` 标记）。
- 灯箱：打开/关闭用 `gosslan-dialog-fade-*`；缩略图**不做 layout 补间**——图片解码后高度会从骨架高度变成真实高度，
  补间会表现成「从底部往上拉伸」。切会话的动效统一交给消息列一次很短的整列淡入；
  手势缩放/拖拽走 `useMotionValue`，reset 用 spring。
- 进度条：`transform: scaleX()`（不用 width），200–300ms ease-out；六态映射的唯一家是
  `src/utils/transferState.ts`，未知态绝不显示成完成。
- 图片懒加载与灯箱 eager 的边界见 §13 与反模式文档 §4。

### 14.7 表单与设置控件

- 输入框聚焦 §2.4（透明焦点，不画外圈方框）；disabled / readonly 统一降透明度 + `not-allowed`。
- 搜索三态：搜索中（`Spinner` + 文案）/ 空结果 / 失败（含重试入口）。
- **两处搜索框的分工**（2026-11-20 用户口径）：
  - **通讯录**视图：只过滤通讯录里的人名（字面 / 全拼 / 首字母），结果以**下拉浮层**呈现，
    点一条直接进那个会话；**回车不弹窗**（弹窗是「消息」页搜索的语义）；列表本体保持浏览态，
    不被搜索结果替换（分组与滚动位置都不被换掉）。
  - **消息**视图：回车进「**全局搜索**」结果页（2026-12-01 起语义从"只搜聊天记录"扩成全库检索），
    那里**人名、收藏、任务、消息**四类命中各有自己的带图标分区；点人员进会话、点收藏进收藏详情、
    点任务进任务所在群并定位到那条、点消息跳到该条。
  - 搜索框内容都能**快速清除**：有内容时出现 × 按钮，清空后焦点回到输入框（可立刻改词重搜）。
- **搜索结果页要分得清「人」与「消息」**（用户 2026-11-20：「一个用户名是 15，很多聊天里也有 15，
  我没法判断这条 15 是这个用户的窗口，还是说那个消息的哪些消息窗口」）：
  每类命中各给一个**带图标的分区标题**（人员 = `user-round`、收藏 = `star`、任务 = `list-todo`、
  消息 = `message-circle`），分区标题只在该类真有命中时挂；
  人名行再挂一枚**类型徽标**（好友 / 群成员 / 群聊）；右栏头部自报身份
  （当前会话名 + **该会话**的命中数，而不是全库总数）。
  本地三类的匹配口径统一在 `src/utils/globalSearch.ts` 的 provider 注册表里（加一类可搜对象只改注册表，
  不改面板），消息仍走后端 SQL 的逐句命中 + 分页 + 发送人/日期筛选。
- 开关 / 滑块 / 选择器：Reka 原语 + `aria-valuetext`；动效 150ms ease，不做弹性回弹。
- 保存成功 / 失败 / 复制成功：走 `app.toast` / `app.toastError`；复制成功 1500ms 复位。

### 14.8 通知与角标

- Toast：错误 6s、其余 3s；同 kind + 文案复用 id；堆叠上限 3；退出 160ms。
- 未读角标：唯一实现是 `UnreadBadge.vue`；数字去抖与单一事实源见既有判据。
- **点系统通知的落点**（2026-12-01）：直接落在通知里那条消息所在的会话，不许"先到对方、又跳回原群"。
  store 只负责切会话，路由由布局层跟着推（`openConversation` 事件）—— 只改 `activeConv` 不改 URL 时，
  后续任何一次数据刷新都会让 `路由 → 会话` 的 watcher 按旧 URL 把会话拉回去。判据：`--only=notifnav`。
- 面板三态：loading / empty / error 统一走 `src/components/ui/StateBlock.vue`（`kind` 三态 + `compact`）；
  loading 用 `Spinner`，empty/error 用对应图标与重试入口。

### 14.9 移动端手势与反馈

- 触摸基线 §2.3（`touch-action` / overscroll / tap-highlight / `:active` 归零）。
- 长按 450ms + 位移阈值 + 吞 click；触觉不是唯一通道（必须有视觉反馈）。
- 底部抽屉：下拉超过阈值关闭，否则回弹；回弹 ≤220ms，reduce 档即时。
- Android 物理返回消费优先级：**路由 > 浮层手工栈 > 退出应用**。
- iOS 边缘侧滑未接管（routing R7），靠页内返回。

### 14.10 减弱动态效果

CSS 侧：`src/style.css` 末尾的 `@media (prefers-reduced-motion: reduce)` 必须覆盖
`.page-slide*`、`.settings-swap*`、`.gosslan-dialog-*`、`.receipt-slot-appear`、`.gosslan-toast`、
`.unread-badge`、`.nav-glyph*`、`.spinner-icon`、全局按压。

JS 侧：`motion-v` 动画必须用 `useReducedMotion()`；reduce 档把 spring 换成 `duration: 0`
或直接 `set()`，不允许继续播放位移动画。

**新增动效类名必须同步进 reduce 块**，否则本文件 §11.3.4 的承诺就是假的。

### 14.11 与既有章节的边界（防第二个真源）

令牌 / 取值上限 → §11.3；导航与层级 → §12；性能禁令 → §13；状态保持 → routing 文档 §6；
系统辅助功能 → §10。本节只描述「操作 → 反馈」，不复制上述内容。

### 14.12 回归与验收

```bash
npm test
npm run build
node scripts/check-ui-runtime.mjs --only=overlay
node scripts/check-ui-runtime.mjs --only=lightbox
```

新增动效必须同时给出 reduce 档的非动效通道（文字 / 图标 / `aria-busy`），
不能只靠 CSS 的 `animation: none` 把反馈一起关掉。

### 14.13 历史规格出处（指针，不搬运）

- 选中态演变与图标尺寸：`AOCI 认知层`。
- Tooltip 不迁的理由：`AOCI 认知层`。
- 滚动锚定五类交互：`AOCI 认知层`。
- 长按 / 骨架 / lightbox：`AOCI 认知层`、§4、同上。
- 角标口径：`AOCI 认知层`。

### 14.14 滚动容器与滚动条

- **原生 CSS 滚动条**：8px 轨道 + 4px 实际滑块，颜色走 `--gosslan-text-2`；
  不在 macOS 恢复系统 overlay（overlay 默认滚动才浮出，用户会以为没有滚动条）。
  Chromium / Android / Windows / Linux 常显；iOS WKWebView 的系统 overlay 策略不由页面 CSS 决定
  （不做 JS 自绘滚动条换取性能）。
- **不用 JS 自绘滚动条**：原生滚动条由合成器处理，长列表滚动不产生额外 JS 工作。
- 列表/消息/面板滚动容器统一 `scrollbar-gutter: stable`，滚动条出现时内容不横向跳；
  居中内容（设置/资料/移动整页）加 `.scrollbar-both`（`stable both-edges`），
  视觉中心不被右侧滚动条推偏。
- 禁止 `scrollbar-width: none` / `::-webkit-scrollbar { display: none }` 之类"藏滚动条"的写法；
  要弱化只能调低滑块对比度，不能让它消失。
- 页面转场退场中的壳必须 `pointer-events: none`：否则它还在 240ms 滑出时，
  底下已出现的 TabBar 会接不到点击（移动端「点底栏没反应」的根因之一）。
