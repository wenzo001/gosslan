import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { shouldPreventContextMenu } from "./contextMenu.ts";
import { tsFnBody } from "./tsSource.ts";

test("shouldPreventContextMenu：桌面一律拦；触屏选字模式/已有选区让位系统（正文长按归面板）", () => {
  const cases = [
    // 用户 2026-10-23：桌面只要之前选过任何文字，右键气泡就会弹 WebKit 原生菜单 ⇒ 桌面一律拦。
    { isMobile: false, textSelecting: false, hasSelection: true, onSelectableText: false, expected: true },
    { isMobile: false, textSelecting: true, hasSelection: true, onSelectableText: true, expected: true },
    { isMobile: false, textSelecting: false, hasSelection: false, onSelectableText: true, expected: true },
    { isMobile: false, textSelecting: true, hasSelection: false, onSelectableText: false, expected: true },
    // 触屏：正文落点 / 选字模式 / 已有选区 ⇒ 系统原生选字与复制工具条优先。
    { isMobile: true, textSelecting: true, hasSelection: true, onSelectableText: true, expected: false },
    { isMobile: true, textSelecting: true, hasSelection: false, onSelectableText: false, expected: false },
    { isMobile: true, textSelecting: false, hasSelection: true, onSelectableText: false, expected: false },
    { isMobile: true, textSelecting: false, hasSelection: false, onSelectableText: true, expected: false },
    // 触屏非正文、无选区 ⇒ 拦默认菜单（自定义面板由长按定时器负责）。
    { isMobile: true, textSelecting: false, hasSelection: false, onSelectableText: false, expected: true },
  ];
  for (const c of cases) {
    assert.equal(shouldPreventContextMenu(c), c.expected, JSON.stringify(c));
  }
});

test("MessageItem 右键边界 = 消息内容列；桌面带选区快照，触屏让位系统选字", () => {
  const item = readFileSync(
    join(import.meta.dirname, "..", "components", "MessageItem.vue"),
    "utf8",
  );
  const menu = readFileSync(
    join(import.meta.dirname, "..", "components", "message", "MessageContextMenu.vue"),
    "utf8",
  );
  const app = readFileSync(join(import.meta.dirname, "..", "App.vue"), "utf8");

  // ① 边界：处理器挂在 `[data-msg-col]`（昵称/引用块/正文），不再挂在整条消息根上。
  //    头像、行内空白在列外 ⇒ 不会因为"同属一条消息"就弹菜单。
  assert.match(item, /data-msg-col[\s\S]{0,700}?@contextmenu="onContextMenu"/,
    "contextmenu 处理器没有挂在 data-msg-col（消息内容列）上");
  assert.doesNotMatch(item, /class="group\/msg"[^>]*@contextmenu=/,
    "处理器仍然挂在整条消息根上 —— 头像/空白会误触发");
  // 表情回应的笑脸按钮在列内（绝对定位），必须显式排除。
  // 2026-10-24 起回应条也进了列内（它是气泡的底栏），同样必须排除 —— 右键胶囊只该是控件行为。
  assert.match(item, /closest\("\[data-reaction-entry\][^"]*"\)/,
    "没有排除表情回应入口 ⇒ 右键笑脸会弹消息菜单");
  assert.match(item, /closest\("[^"]*\[data-reaction-strip\]"\)/,
    "没有排除表情回应条（已并入气泡、落在消息列内）⇒ 右键胶囊会弹消息菜单");
  assert.doesNotMatch(item, /@contextmenu\.prevent=/, "不许再有无条件 prevent");
  assert.match(item, /shouldPreventContextMenu\(/, "必须调用共享判据");
  // 2026-11-07 口径回退：触屏正文长按归自定义面板 ⇒ 落点判断必须显式传 false
  // （决策见 docs/adr/0025-longpress-selection-decision.md）。
  assert.match(item, /onSelectableText:\s*false/, "触屏 contextmenu 不再按落点放行（必须显式传 false）");
  // 触屏放行（选择模式 / 已有选区）时要 stopPropagation：App.vue 的全局兜底在那帧会再 prevent 一次。
  assert.match(item, /if \(mobile\) e\.stopPropagation\(\);/,
    "触屏放行 path 没有 stopPropagation（会被 App 全局兜底吃掉）");
  // 闸门说拦 ⇒ 先 preventDefault 再开自定义菜单；移动端只拦不弹（面板归长按）。
  // 2026-12-09 起「开菜单」分成鼠标（openContextMenu）与键盘（openContextMenuAt）两条，
  // 但顺序不变：先 preventDefault，再进定位/弹出这一段。
  assert.match(item, /e\.preventDefault\(\);[\s\S]{0,700}?(openContextMenu|openContextMenuAt)\(/,
    "onContextMenu 没有「先 preventDefault 再开菜单」");
  assert.match(item, /if \(mobile\) return;/,
    "移动端非正文区没有在 prevent 后提前 return（会误弹桌面菜单）");
  assert.match(item, /function openContextMenuAt\([\s\S]{0,200}?app\.isMobile/,
    "按坐标开菜单的入口没有移动端护栏（长按补发的 contextmenu 会再弹一次桌面菜单）");

  // ② 桌面选中复制：右键时抓选区快照，菜单里只复制它；不再在点击时读 live 选区。
  assert.match(item, /selectionTextWithin\(col\)/, "没有抓取消息内容列内的选区文本");
  assert.match(item, /selectedText: string/, "ctxMenu 没有保存选区文本快照");
  assert.match(item, /ctxMenu\.selectedText/, "菜单没有接上选区快照");
  assert.match(item, /@copy-selection="copySelectionFromMenu"/, "没有接「复制选中内容」动作");
  assert.match(item, /function copySelectionFromMenu\(\)[\s\S]{0,260}?copyTextWithToast\("selection"/,
    "复制选中内容没有走统一 toast 反馈");
  assert.match(menu, /selectedText\?: string/, "MessageContextMenu 没有 selectedText prop");
  assert.match(menu, /emit\('copy-selection'\)/, "MessageContextMenu 没有 copy-selection 事件");
  assert.match(menu, /t\("msg\.copySelection"\)/, "菜单没有「复制选中内容」文案");
  assert.match(menu, /t\("msg\.copyMessage"\)/, "整条复制没有与「复制选中内容」区分文案");

  // ③ 移动端原生选字：App.vue 的全局兜底也必须放行可选正文（否则选区建立前会被吃掉）。
  assert.match(app, /isSelectableTextTarget\(e\.target\)/, "App.vue 全局 contextmenu 没有放行可选正文");
  assert.match(app, /app\.isMobile && isSelectableTextTarget/, "App.vue 的放行没有限定触屏");
});

/**
 * 2026-12-09 用户：「长文本 / 代码文本的右键只有复制，撤回、引用、转发、收藏、多选这些
 * 跟普通文本右键完全不一样」。
 *
 * 根因是代码卡片自己接管了 `contextmenu`（N6-1 当年只给了「复制」一条）。现在卡片不再拦事件，
 * 照常冒泡到 `[data-msg-col]`，与普通文本共用同一份 `MessageContextMenu`：
 *  · 卡片里**不许**再出现 `@contextmenu` / `<ContextMenu>` / `stopPropagation`，
 *    任何一条都会把消息菜单重新挡在外面；
 *  · 「复制消息」对 code 复制的是 `message.content`（整段代码），不是折叠态的预览截断。
 */
test("代码块右键与普通气泡同一份菜单：卡片不再自己吞 contextmenu", () => {
  const path = join(import.meta.dirname, "..", "components", "message", "MessageCodeBubble.vue");
  const src = readFileSync(path, "utf8");
  const item = readFileSync(
    join(import.meta.dirname, "..", "components", "MessageItem.vue"),
    "utf8",
  );

  assert.doesNotMatch(src, /@contextmenu=/, "代码卡片又自己接管了右键 ⇒ 消息菜单永远弹不出来");
  assert.doesNotMatch(src, /<ContextMenu/, "代码卡片又挂了一份自绘菜单 ⇒ 动作集合回到只有复制");
  assert.ok(
    !/onContextMenu[\s\S]{0,120}?stopPropagation/.test(src),
    "右键事件被 stopPropagation 吃掉 ⇒ 冒泡不到消息列",
  );

  // 接线的另一半：处理器必须挂在消息内容列上（与普通气泡同一条路径）。
  assert.match(item, /data-msg-col[\s\S]{0,700}?@contextmenu="onContextMenu"/,
    "消息内容列没有右键处理器 ⇒ 去掉卡片的菜单后什么都不弹了");
  assert.match(item, /props\.message\.kind === "code" \? "code" : "text"/,
    "「复制消息」对 code 没有走 code 那档");
  assert.match(item, /props\.message\.content/, "复制出口必须拿整条原文，而不是折叠态预览");

  // 正控：把处理器塞回卡片，第一条断言必须当场红（否则它守的是「文件里没有这四个字」）。
  const gutted = src.replace(
    'class="relative min-w-0 flex-1"',
    'class="relative min-w-0 flex-1" @contextmenu="onContextMenu"',
  );
  assert.notEqual(gutted, src, "变异没落进去 ⇒ 锚点写法变了");
  assert.match(gutted, /@contextmenu=/, "塞回处理器后仍然不命中 ⇒ 这条判据在空集上恒绿");
});

/** N6-3（2026-11-01 用户拍板）：群文件行右键 →「另存为」「打开所在目录」。 */
test("群文件行右键：没有本地文件就不弹菜单；两个动作都复用既有出口", () => {
  const path = join(import.meta.dirname, "..", "components", "GroupFilesPanel.vue");
  const src = readFileSync(path, "utf8");

  assert.match(src, /@contextmenu="onContextMenu\(f, \$event\)"/, "行上没挂右键处理器");
  assert.match(
    src,
    /if \(!f\.local_path\) return;/,
    "本地没有这份文件时也弹菜单 ⇒ 两个动作都点不动，比不弹更糟",
  );
  assert.match(
    src,
    /await saveLocalFile\(f\.local_path/,
    "另存为必须复用 utils/localFile（Android 走 SAF 的差异只在那一处）",
  );
  assert.match(
    src,
    /await revealLocalFile\(f\.local_path\)/,
    "打开所在目录必须走 utils/localFile 的唯一出口（平台差异只写一处）",
  );

  // 正控：把"没有本地文件就不弹"那行砍掉，第一条断言必须红。
  const gutted = src.replace("if (!f.local_path) return;\n  e.preventDefault();", "e.preventDefault();");
  assert.notEqual(gutted, src, "变异没落进去 ⇒ 锚点写法变了");
  // ⚠️ 这条守卫在文件里出现 3 次（右键/另存为/打开目录各一次）⇒ 正控必须盯**右键那一处**
  //    （带 `e.preventDefault()` 的上下文），否则砍掉它之后另外两处仍让通用正则命中。
  assert.equal(
    gutted.includes("if (!f.local_path) return;\n  e.preventDefault();"),
    false,
    "砍掉右键那处守卫后仍然命中 ⇒ 这条判据在空集上恒绿（或盯错了那一处）",
  );
});

/** N6-2（2026-11-01 用户拍板）：群成员行右键 →「@他」「查看资料」。 */
test("群成员行右键：面板只上报意图，插入 @ 与打开资料都在父组件那一个家里", () => {
  const panel = readFileSync(
    join(import.meta.dirname, "..", "components", "GroupMemberPanel.vue"),
    "utf8",
  );
  const win = readFileSync(join(import.meta.dirname, "..", "components", "ChatWindow.vue"), "utf8");

  assert.match(panel, /@contextmenu="onContextMenu\(row, \$event\)"/, "成员行没挂右键处理器");
  assert.match(panel, /emit\("mention", id\)/, "「@他」没有上报");
  assert.match(panel, /emit\("open-profile", id\)/, "「查看资料」没有上报");
  // 面板自己不碰编辑器、也不自己跳路由 —— 两个家各写一遍就是下一处漂移。
  assert.ok(!/insertMention/.test(panel), "面板自己插了 @ ⇒ 编辑器那条路径出现了第二个家");
  assert.ok(!/router\.push/.test(panel), "面板自己跳了路由 ⇒ 资料页入口出现第二个家");

  assert.match(win, /@mention="onMemberMention"/, "ChatWindow 没接成员面板的「@他」");
  assert.match(win, /composerRef\.value\?\.insertMention/, "「@他」没有真的插进输入框");
  assert.match(win, /function onMemberProfile[\s\S]{0,120}openSenderProfile\(id\)/, "「查看资料」没走既有解析");
});

/**
 * N6-2 的**接收端形状**。运行时那一层由 `check-ui-runtime.mjs --only=ctxmenu` 量（CDP 探针，
 * CI 不跑这一层）；这里管 CI 能跑的那一半 —— 三个决定"接收端认不认"的字段被改掉时 `npm test` 就红。
 * 提取器用 `tsFnBody`（同 `longPress.test.ts` 那一份），不是定长窗口：加注释不会把它挤出去。
 */
test("「@他」插入的 chip 必须是接收端认的形状（类名 / data-mention-id / 不可编辑 + 尾随 nbsp）", () => {
  const src = readFileSync(
    join(import.meta.dirname, "..", "components", "chat", "MessageComposer.vue"),
    "utf8",
  );
  const body = tsFnBody(src, "function insertMentionAtEnd(");
  assert.ok(body.length > 0, "没找到 insertMentionAtEnd —— 后面四条会空转，先修提取器");
  assert.ok(!body.includes("function applyMention("), "提取器切过了头（窗口跨进了下一个函数），读数不可信");
  assert.match(body, /span\.className = "mention-token"/, "少了 mention-token 类名（样式与接收侧识别都靠它）");
  assert.match(body, /span\.contentEditable = "false"/, "chip 必须不可编辑，否则会被光标拆开");
  assert.match(
    body,
    /span\.dataset\.mentionId = member\.id/,
    "少了 data-mention-id —— 接收端 collectMentionIds 读的就是它",
  );
  assert.match(
    body,
    /const space = document\.createTextNode\("\\u00A0"\)/,
    "chip 后面没有 nbsp 边界 ⇒ @名字 会粘在前一个字尾巴上",
  );
});

/**
 * 键盘唤起（Shift+F10 / 菜单键）时 `clientX/Y` 一起是 0 ⇒ 右键菜单必须按**元素矩形**定位，
 * 否则菜单跑到窗口左上角。运行时那一格由 `--only=ctxmenu` 在代码块上真读过坐标（去掉分支后实测
 * 菜单落到 `left=0/top=0`）。代码气泡自 2026-12-09 起不再自带菜单，键盘定位改由消息内容列
 * 那一层兜底 —— 三处（消息 / 群成员 / 群文件）一起钉住，任何一处被删掉或改回
 * `e.clientX/e.clientY`，`npm test` 就红。
 */
test("三处右键菜单都保留「键盘唤起按元素矩形定位」的分支", () => {
  const sites = [
    {
      file: "MessageItem.vue",
      pos: /openContextMenuAt\(rect\.left \+ 24, rect\.top \+ 24,/,
    },
    {
      file: "GroupMemberPanel.vue",
      pos: /ctx\.value = \{ id: row\.id, name: row\.name, x: rect\.left \+ 24, y: rect\.bottom - 4 \};/,
    },
    {
      file: "GroupFilesPanel.vue",
      pos: /ctx\.value = \{ f, x: rect\.left \+ 24, y: rect\.bottom - 4 \};/,
    },
  ];
  for (const site of sites) {
    const src = readFileSync(join(import.meta.dirname, "..", "components", site.file), "utf8");
    // MessageItem 那条在 0 坐标之后还要 `&& col`（要按内容列矩形定位），所以只数前缀。
    assert.equal(
      (src.match(/if \(e\.clientX === 0 && e\.clientY === 0/g) ?? []).length,
      1,
      `${site.file}：键盘唤起分支缺失或重复（缺了菜单会跑到窗口左上角）`,
    );
    assert.match(src, site.pos, `${site.file}：键盘唤起的定位坐标不是「元素矩形」那套`);
  }
});

/**
 * 2026-11-21 用户拍板：「聊天里的文件，右键可以打开文件所在的文件夹，跟微信类似就行 ——
 * 不要入口、不要聚合视图」。
 *
 * 这条钉三件事，缺一条就退回"点了没反应"：
 *  ① 气泡菜单里有这条目，且**只上报意图**（菜单不知道 path，也不该自己去调插件 ——
 *    否则平台差异与 SEC-01 的路径来源会在第二个家里各写一遍）；
 *  ② 可见性只由 `useMessageFile.canRevealFile` 决定：本地真有文件 + 平台有文件管理器
 *    （没落盘时给灰项比不给更糟，与群文件面板同一条口径）；
 *  ③ `MessageItem` 把两者接上（`:can-reveal-file` / `@reveal-file`）—— 判据存在但没人
 *    接线，是这条需求最容易复发的那一半。
 */
test("聊天文件右键「在文件夹中显示」：菜单只上报、可见性一个家、气泡接上", () => {
  const menu = readFileSync(
    join(import.meta.dirname, "..", "components", "message", "MessageContextMenu.vue"),
    "utf8",
  );
  const hook = readFileSync(
    join(import.meta.dirname, "..", "composables", "useMessageFile.ts"),
    "utf8",
  );
  const item = readFileSync(join(import.meta.dirname, "..", "components", "MessageItem.vue"), "utf8");
  const localFile = readFileSync(join(import.meta.dirname, "localFile.ts"), "utf8");

  // ① 菜单：条目挂在文件那一组里，走 emit，不直连插件。
  assert.match(
    menu,
    /v-if="canRevealFile"[\s\S]{0,120}?@select="emit\('reveal-file'\)"/,
    "菜单里没有「在文件夹中显示」，或它的可见性不是 canRevealFile",
  );
  assert.match(menu, /\(e: "reveal-file"\): void;/, "菜单没有暴露 reveal-file 事件");
  assert.match(menu, /canRevealFile\?: boolean;/, "菜单没有 canRevealFile prop");
  assert.ok(
    !/revealItemInDir|revealLocalFile/.test(menu),
    "菜单自己调了插件/工具 ⇒ 动作出现第二个家（平台差异与路径来源会各写一份）",
  );

  // ② 可见性：本地有 path + 非移动端；动作走唯一出口。
  assert.match(
    hook,
    /const canRevealFile = computed\(\s*\(\) => !isAndroid && !isIOS && !!fileMeta\.value\?\.path,\s*\)/,
    "canRevealFile 的判据不是「本地真有文件 + 桌面平台」",
  );
  assert.match(hook, /await revealLocalFile\(path\)/, "revealFile 没有走 utils/localFile 的唯一出口");
  assert.match(
    localFile,
    /if \(isAndroid \|\| isIOS\) return "unsupported";/,
    "移动端没有短路 ⇒ Android 上会拿着 unsupported 的错误弹「打开失败」",
  );

  // ③ 接线：判据存在但没人传，是最容易漏的一半。
  assert.match(item, /@reveal-file="revealFileFromMenu"/, "MessageItem 没接 reveal-file");
  assert.match(item, /:can-reveal-file="canRevealFile"/, "MessageItem 没把 canRevealFile 传给菜单");
  assert.match(
    item,
    /function revealFileFromMenu\(\)[\s\S]{0,120}?void revealFile\(\)/,
    "revealFileFromMenu 没有转给 useMessageFile 的动作",
  );

  // 正控：砍掉菜单里的 v-if ⇒ 第一条必须红（否则它守的是"条目存在"，不是"可见性受控"）。
  const gutted = menu.replace('v-if="canRevealFile" class="gosslan-menu-item" @select="emit(\'reveal-file\')"', 'class="gosslan-menu-item" @select="emit(\'reveal-file\')"');
  assert.notEqual(gutted, menu, "变异没落进去 ⇒ 锚点写法变了");
  assert.doesNotMatch(
    gutted,
    /v-if="canRevealFile"[\s\S]{0,120}?@select="emit\('reveal-file'\)"/,
    "砍掉 v-if 之后仍然命中 ⇒ 这条判据在空集上恒绿",
  );
});
