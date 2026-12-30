import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

/**
 * 搜索的三处口径（用户 2026-11-20 一次性提的 5 件事）：
 *
 * ① **搜索结果页要分得清「人」与「消息」**：
 *    「我搜索的那个关键词…一个用户名是 15，然后很多聊天里面也有 15，
 *      我没法判断这条 15 是到底是这个用户的窗口，还是说那个消息的哪些消息窗口」
 *    ⇒ 人名命中与消息命中必须有**两个带图标的分区标题**，且每行挂一枚**类型徽标**。
 * ② **点结果跳进聊天后要闭环**：搜索界面关掉之后，**聊天界面搜索框里的词要清掉**
 *    （留着会让人以为还在搜这个）。
 * ③ **通讯录里的搜索是下拉过滤**，回车**不弹窗**（弹窗是「消息」页搜索的语义）。
 * ④ **消息列表里的搜索既能搜人也能搜全库消息**（弹窗里两样都有）。
 * ⑤ **搜索框内容能快速清除**。
 *
 * 这一份是**源码形状**守卫（不跑浏览器）：它钉的是"这些入口/出口都存在且接对了"，
 * 形状对了但行为坏了由运行时探针（`check-ui-runtime.mjs` 的 search 段）兜底。
 */

const read = (rel: string) =>
  readFileSync(fileURLToPath(new URL(rel, import.meta.url)), "utf8");

const dialogSrc = read("../components/search/ChatSearchDialog.vue");
const listSrc = read("../components/ConversationList.vue");
const composableSrc = read("../composables/useSearchKeyword.ts");
const layoutSrc = read("../layouts/ResponsiveLayout.vue");
const zhSrc = read("../i18n/locales/zh-cn.ts");
const enSrc = read("../i18n/locales/en-us.ts");
/** 全局搜索的 provider 注册表与它在 store 里的唯一动作口（见文件末尾那组判据）。 */
const registrySrc = read("./globalSearch.ts");
const storeSrc = read("../stores/useChatStore.ts");

test("搜索结果页：「人」与「消息」是两个带图标的分区（用户分不清哪条是哪条）", () => {
  // 两个分区标题：人（user-round）与消息（message-circle）。
  // ⚠️ 判据认的是「图标 + 标题」成对出现，不是泛泛地找标题 —— 少一个图标就分不清了。
  assert.match(
    dialogSrc,
    /<Icon\s+name="user-round"[^>]*\/>\s*\n?\s*\{\{ t\("search\.peopleSection"\)\s*\}\}/,
    "人名分区必须有 user-round 图标 + 标题",
  );
  assert.match(
    dialogSrc,
    /<Icon\s+name="message-circle"[^>]*\/>\s*\n?\s*\{\{ t\("search\.messagesSection"\)\s*\}\}/,
    "消息分区必须有 message-circle 图标 + 标题（原来这一区完全没有标题）",
  );
  // 消息分区的标题只在真的有消息命中时才出现（不能空挂一个标题）。
  assert.match(
    dialogSrc,
    /v-if="groups\.length"[\s\S]{0,400}search\.messagesSection/,
    "消息分区标题必须挂在 groups.length 上（没有命中就不该挂标题）",
  );
});

test("全局搜索（新 A）：收藏是第三个带图标分区，点命中 emit open-favorite 跳收藏详情", () => {
  // 用户要的是「消息 / 人员 / 收藏」全局可搜。收藏分区与人员/消息同款：图标 + 标题成对。
  assert.match(
    dialogSrc,
    /<Icon\s+name="star"[^>]*\/>\s*\n?\s*\{\{ t\("search\.favoritesSection"\)\s*\}\}/,
    "收藏分区必须有 star 图标 + 标题",
  );
  // 收藏分区标题只在真有命中时出现（不能空挂一个标题）。
  assert.match(
    dialogSrc,
    /v-if="favoriteHits\.length"[\s\S]{0,400}search\.favoritesSection/,
    "收藏分区标题必须挂在 favoriteHits.length 上（无命中不挂标题）",
  );
  assert.match(dialogSrc, /data-favorite-hit/, "收藏命中行必须有 data-favorite-hit 钩子");
  assert.match(
    dialogSrc,
    /function openFavorite\(favId: string\)[\s\S]{0,200}emit\("open-favorite", favId\)/,
    "点收藏命中必须 emit open-favorite（父组件跳 /favorites/:id）",
  );
  // 点收藏结果也要清会话列表搜索词（与人员/消息/进入聊天同闭环）⇒ 现在应有 ≥4 处 clear。
  const clears = (dialogSrc.match(/clearSearchKeyword\(\);/g) ?? []).length;
  assert.ok(clears >= 4, `收藏跳转也要清搜索词（现在只有 ${clears} 处，应 ≥4）`);
  // 父组件接对了：@open-favorite → onOpenFavorite → router.replace 到 favorite 路由
  // （离开 /search 即 searchOpen=false ⇒ 弹窗随导航自动关，与人员/消息跳转同范式）。
  assert.match(layoutSrc, /@open-favorite="onOpenFavorite"/, "父组件必须接 @open-favorite");
  assert.match(
    layoutSrc,
    /function onOpenFavorite\(favId: string\)[\s\S]{0,200}(?:replaceRoute\(router, |router\.replace\()\{ name: "favorite"/,
    "onOpenFavorite 必须 router.replace 到 /favorites/:id",
  );
  // 中英两份文案都得有收藏分区标题（en 端不许空白）。
  for (const src of [zhSrc, enSrc]) {
    assert.match(src, /"search\.favoritesSection":/, "i18n 必须有 search.favoritesSection");
  }
  // 弹窗标题语义对齐按钮（titlebar.search 本就是「全局搜索」），不再是「搜索聊天记录」。
  assert.match(zhSrc, /"search\.title": "全局搜索"/, "zh 弹窗标题应为「全局搜索」");
  assert.match(enSrc, /"search\.title": "Global Search"/, "en 弹窗标题应为 Global Search");
});

test("搜索结果页：人名行有类型徽标（好友 / 群成员 / 群聊）", () => {
  // 徽标文案必须是三种类型的映射，不许只写一种。
  for (const key of ["search.kindFriend", "search.kindMember", "search.kindGroup"]) {
    assert.ok(dialogSrc.includes(`t("${key}")`), `人名行缺类型徽标文案：${key}`);
  }
  assert.match(
    dialogSrc,
    /function peopleKindLabel\(/,
    "类型徽标必须收在一个函数里（不许在三处各写一遍）",
  );
  // 徽标要真的挂在人名行上。
  assert.match(
    dialogSrc,
    /peopleKindLabel\(p\.kind\)/,
    "人名行必须挂上类型徽标",
  );
});

test("搜索结果页：右栏自报身份（当前会话名 + 该会话的命中数）", () => {
  // 右栏只写全局总数时，用户分不清"这些消息是谁说的"。
  assert.match(
    dialogSrc,
    /activeGroup\.name/,
    "右栏头部必须显示当前会话名",
  );
  assert.match(
    dialogSrc,
    /search\.header[\s\S]{0,120}activeGroup\?\.total/,
    "右栏头部的命中数必须是**该会话**的（不是全库总数）",
  );
});

test("跳转闭环：点搜索结果跳进聊天后，聊天界面搜索框里的词要清掉", () => {
  // 清空出口必须是**唯一**的一份（模块级单例），不然清的是另一处 state。
  assert.match(
    composableSrc,
    /export function clearSearchKeyword\(\)/,
    "搜索词必须有一个明确的清空出口",
  );
  assert.match(
    composableSrc,
    /const keyword = ref\(""\)/,
    "搜索词必须是模块级单例（局部 ref 没法从搜索弹窗那边清掉）",
  );
  // 三条跳转路径都要清：人名结果 / 某条命中 / 「进入聊天」。
  const clears = (dialogSrc.match(/clearSearchKeyword\(\);/g) ?? []).length;
  assert.ok(clears >= 3, `三条跳转路径都要清搜索词（现在只有 ${clears} 处）`);
  // 会话列表卸载时也要复位（模块级单例会跨挂载存活）。
  assert.match(
    listSrc,
    /onUnmounted\([\s\S]{0,400}clearSearchKeyword\(\)/,
    "会话列表卸载时必须复位搜索词（模块级单例跨挂载存活）",
  );
});

test("通讯录的搜索是下拉过滤：回车不弹搜索结果页", () => {
  // 回车在通讯录视图下走的是"打开下拉里高亮的那一条"（按行语义分流：好友=资料、群成员=群聊），
  // **不是** emit('search-history')。
  assert.match(
    listSrc,
    /if \(props\.view === "contacts"\) \{\s*\n?\s*openContactHit\(\);\s*\n?\s*return;/,
    "通讯录视图下回车必须打开下拉候选，不许落到 search-history（那是弹窗路径）",
  );
  // 「只有消息视图才弹窗」按**语义**判：回车分支里，弹窗那条路必须落在 contacts 早退**之后**。
  const enterBody = listSrc.slice(
    listSrc.indexOf("function onSearchEnter"),
    listSrc.indexOf("function openContactHit"),
  );
  assert.ok(
    enterBody.includes('emit("search-history"'),
    "回车分支里必须有弹窗那条路（消息视图用）",
  );
  assert.ok(
    enterBody.indexOf('props.view === "contacts"') < enterBody.indexOf('emit("search-history"'),
    "通讯录的早退必须排在弹窗之前（否则通讯录回车也会弹窗）",
  );
  // 下拉必须真的存在（Popover + 候选列表）。
  assert.match(listSrc, /<PopoverRoot/, "通讯录搜索必须有下拉浮层（Popover）");
  assert.match(
    listSrc,
    /data-contact-hit/,
    "下拉候选必须可点（每行一个 data-contact-hit）",
  );
  // ⚠️ 点击必须把**行号**传进 openContactHit：contactActiveIdx 只有键盘 ↑↓ 才写，
  //   鼠标点击路径不传行号的话恒为 -1 ⇒ 点第 N 行永远打开第 1 行
  //   （2026-11-20 review #1 的真实 bug，探针当时只覆盖键盘/输入路径所以没红）。
  assert.match(
    listSrc,
    /@click="openContactHit\(hi\)"/,
    "鼠标点击必须把行号传进 openContactHit（不传 ⇒ 恒开第一条）",
  );
  assert.match(
    listSrc,
    /function openContactHit\(idx\?: number\)/,
    "openContactHit 必须接受行号入参（缺省回落键盘高亮）",
  );
  // 无命中按回车要有反馈（不是静默 return）。
  assert.match(
    listSrc,
    /if \(!hits\.length\) \{[\s\S]{0,200}app\.toast\(/,
    "无命中按回车必须给反馈（静默 return 让人分不清坏了还是没这个人）",
  );
});

test("搜索下拉的落点按行语义分流：好友=资料页、群成员=所属群聊、选择后清词", () => {
  // 用户 2026-12-17：「通讯录搜索里搜一个人…点底下那个开发群的那个人应该跳到群聊界面，
  // 点上面通讯录名字应该跟通讯录里点这个人一样，右边展示他的信息」。
  // 同一份下拉里两种行必须落到不同出口：
  assert.match(listSrc, /kind: "member", convId: `group:\$\{g\.id\}`/, "群成员命中必须绑定所属群会话 id");
  const hitBody = /function openContactHit\(idx\?: number\) \{([\s\S]*?)\n\}/.exec(listSrc)?.[1] ?? "";
  assert.ok(hitBody.length > 0, "openContactHit 函数体锚点缺失");
  assert.match(
    hitBody,
    /if \(hit\.kind === "member" && hit\.convId\) \{[\s\S]{0,260}emit\("open-chat", \{ convId: hit\.convId, msgId: "", fromContacts: true \}\);/,
    "群成员行必须 emit open-chat 进入群聊（不是落回资料页）",
  );
  assert.match(hitBody, /emit\("open-friend", friend\)/, "好友/自己行必须仍 emit open-friend 打开资料页");
  // 好友分支不能误发 open-chat：把成员分支的 if 条件改成永假后，emit("open-chat") 不该再被命中。
  const noMemberBranch = hitBody.replace('if (hit.kind === "member" && hit.convId)', "if (false)");
  assert.notEqual(noMemberBranch, hitBody, "反例锚点没命中：群成员分流条件变了");
  assert.ok(
    !/if \(hit\.kind === "member" && hit\.convId\) \{[\s\S]{0,260}emit\("open-chat"/.test(noMemberBranch),
    "把群成员分支关掉后判据仍绿 ⇒ 锚点空转",
  );
  // 选完清词：否则跳到资料/群聊后输入框残留关键词，返回时浮层又弹回来。
  assert.match(hitBody, /closeContactDrop\(\);\s*\n\s*clearSearchKeyword\(\);/, "选择后必须先收浮层并清搜索词");
  // 反例自证：把清词那行摘掉必须让这条判据红。
  const noClear = hitBody.replace("clearSearchKeyword();", "");
  assert.notEqual(noClear, hitBody, "反例锚点没命中：clearSearchKeyword 行变了");
  assert.ok(!/clearSearchKeyword\(\)/.test(noClear), "摘掉清词后判据仍绿 ⇒ 锚点空转");
});

test("消息搜索框：点搜索框自己不算外点（最近搜索下拉不闪退，外点仍收起）", () => {
  // 2026-12-18 用户：通讯录点群成员进群后，再点消息列表搜索框，最近搜索下拉闪一下就没。
  // 根因：PopoverAnchor 不是 PopoverTrigger，focusin/pointerdown 落在搜索框输入框上会被
  // Reka 当成 interact-outside → 刚由 focus 打开的浮层当场 dismiss。
  assert.match(listSrc, /data-search-anchor/, "搜索框外壳要有锚点标记");
  assert.match(
    listSrc,
    /@interact-outside="onDropInteractOutside"/,
    "PopoverContent 必须接 interact-outside，拦住搜索框自身的误判",
  );
  const body = /function onDropInteractOutside\(ev: Event\) \{([\s\S]*?)\n\}/.exec(listSrc)?.[1] ?? "";
  assert.ok(body.length > 0, "onDropInteractOutside 函数体锚点缺失");
  assert.match(body, /target\?\.closest\?\.\("\[data-search-anchor\]"\)/, "只放行搜索框外壳内的交互");
  assert.match(body, /ev\.preventDefault\(\)/, "搜索框自身交互必须 preventDefault，否则下拉被当场关掉");
  // 反例自证：摘掉 preventDefault 后，上面那条判据必须红。
  const noPrevent = body.replace("ev.preventDefault();", "");
  assert.notEqual(noPrevent, body, "反例锚点没命中：preventDefault 行变了");
  assert.ok(!/ev\.preventDefault\(\)/.test(noPrevent), "摘掉 preventDefault 后判据仍绿 ⇒ 锚点空转");
  // 延迟镜像保护：清词后切视图时，不能让旧 query 把空下拉重新弹开。
  assert.match(
    listSrc,
    /watch\(\s*\(\) => \[props\.view, query\.value\.trim\(\)\] as const,[\s\S]{0,260}if \(!keyword\.value\.trim\(\)\) \{[\s\S]{0,80}closeContactDrop\(\);[\s\S]{0,40}return;/,
    "下拉开关必须认输入框当前值，防旧 query 在切视图瞬间闪开空面板",
  );
});

test("通讯录：搜索结果只进下拉，列表本体不被替换（浏览态保持）", () => {
  // 2026-11-20 之前：搜索时整列被平铺结果替换（friendGroups 返回 []）⇒ 浏览上下文被换掉。
  assert.ok(
    !/query\.value\.trim\(\) \? \[\] : groupByInitial/.test(listSrc),
    "通讯录的分组浏览态不许再因搜索而清空（结果只进下拉）",
  );
  assert.match(
    listSrc,
    /groupByInitial\(allFriends\.value/,
    "分组必须按**全量**通讯录算（与过滤后的候选列表分开）",
  );
});

test("搜索框能快速清除（清除按钮 + 焦点回到输入框）", () => {
  // 2026-12-17：8 处搜索框收编为 SearchField；锚点从「会话列表内联 input」搬到共享组件 + 列表接线。
  const fieldSrc = read("../components/ui/SearchField.vue");
  assert.match(
    fieldSrc,
    /v-if="props\.showClear && props\.modelValue"[\s\S]{0,500}@click="clear"/,
    "统一搜索框必须有清除按钮（有内容才出现）",
  );
  assert.match(
    fieldSrc,
    /:aria-label="props\.clearLabel \|\| t\('search\.clear'\)"/,
    "清除按钮必须有 aria-label（图标按钮的可访问名）",
  );
  assert.match(
    fieldSrc,
    /function clear\(\) \{[^{}]*inputRef\.value\?\.focus\(\);/,
    "清空后焦点要回到输入框（可以立刻改一个词重搜）",
  );
  assert.match(listSrc, /<SearchField[\s\S]{0,1400}@clear="clearSearchInput"/, "会话列表搜索框必须接统一 SearchField 的清除事件");
  assert.match(
    listSrc,
    /function clearSearchInput\(\)[\s\S]{0,300}searchField\.value\?\.focus\(\)/,
    "列表侧清空同样要把焦点还给输入框",
  );
  // 反例自证：摘掉共享组件里那行 focus，上面的锚点必须找不到。
  const noFocus = fieldSrc.replace(
    /(function clear\(\) \{[^{}]*?)inputRef\.value\?\.focus\(\);/,
    "$1",
  );
  assert.notEqual(noFocus, fieldSrc, "反例锚点没命中：SearchField.clear 的 focus 行变了");
  assert.ok(!/function clear\(\) \{[^{}]*inputRef\.value\?\.focus\(\);/.test(noFocus), "摘掉 focus 后判据仍绿 ⇒ 锚点空转");
});

test("标题栏左上角搜索按钮：直接弹出全局搜索弹窗（不再去聚焦页面内联搜索框）", () => {
  assert.match(
    layoutSrc,
    /:title="t\('titlebar\.search'\)" :aria-label="t\('titlebar\.search'\)"\s*\n?\s*@click="openGlobalSearch"/,
    "标题栏搜索按钮必须绑 openGlobalSearch（不能回到 focusSearch 去聚焦左栏输入框）",
  );
  const fnAt = layoutSrc.indexOf("function openGlobalSearch()");
  assert.ok(fnAt > 0, "缺 openGlobalSearch 函数");
  const fnEnd = layoutSrc.indexOf("\n}", fnAt);
  const fn = layoutSrc.slice(fnAt, fnEnd > fnAt ? fnEnd : fnAt + 300);
  assert.match(fn, /pushRoute\(router, \{ name: "search" \}\)/, "点击后必须直接进 /search 全局搜索弹窗");
  assert.doesNotMatch(fn, /listSearchVisible|focusSearch|emitAction/, "全局搜索按钮不得再分流去聚焦内联搜索框");
  // 反例自证：绑回 focusSearch 必须被上面的锚点抓住。
  const old = layoutSrc.replace(
    /(@click=")openGlobalSearch(")/,
    '$1focusSearch$2',
  );
  assert.notEqual(old, layoutSrc, "反例锚点没命中：标题栏搜索按钮的点击绑定变了");
  assert.doesNotMatch(
    old,
    /:title="t\('titlebar\.search'\)" :aria-label="t\('titlebar\.search'\)"\s*\n?\s*@click="openGlobalSearch"/,
    "反例自证：绑回 focusSearch 后判据仍绿 ⇒ 空转",
  );
});

test("全局搜索入口兜底：收藏页 / 链接视图 / 移动端聊天页也能打开搜索页", () => {
  assert.match(
    layoutSrc,
    /function focusSearch\(\)[\s\S]{0,900}pushRoute\(router, \{ name: "search" \}\)/,
    "focusSearch 在左栏搜索框不可用时必须回退到 /search（否则收藏页/链接页/移动端聊天页按 ⌘K 无反应）",
  );
  assert.match(layoutSrc, /const listSearchVisible =/, "是否聚焦列表搜索框要有显式判据");
  const stripped = layoutSrc.replaceAll(
    'if (route.name !== "search") void pushRoute(router, { name: "search" });',
    "",
  );
  assert.notEqual(stripped, layoutSrc, "反例锚点没命中：focusSearch 的 /search 兜底行变了");
  assert.ok(
    !/function focusSearch\(\)[\s\S]{0,900}pushRoute\(router, \{ name: "search" \}\)/.test(stripped),
    "摘掉兜底后判据仍绿 ⇒ 锚点空转",
  );
});

test("反例自证：撤掉任一入口都必须被上面这些判据抓到", () => {
  // ① 去掉人名分区的图标 ⇒ 上面第 1 条必须红。
  const noIcon = dialogSrc.replace(
    /<Icon\s+name="user-round"[^>]*\/>/,
    "",
  );
  assert.notEqual(noIcon, dialogSrc, "反例自证：user-round 图标没被替换到，锚点已漂");
  assert.ok(
    !/<Icon\s+name="user-round"[^>]*\/>\s*\n?\s*\{\{ t\("search\.peopleSection"\)\s*\}\}/.test(noIcon),
    "去掉人名分区图标后判据竟然还绿 ⇒ 这条判据在空转",
  );

  // ② 去掉消息分区标题 ⇒ 第 1 条必须红。
  const noMessagesSection = dialogSrc.replace('t("search.messagesSection")', '"消息记录"');
  assert.notEqual(noMessagesSection, dialogSrc, "反例自证：消息分区标题没被替换到");
  assert.ok(
    !/search\.messagesSection/.test(noMessagesSection),
    "去掉消息分区标题后判据竟然还绿 ⇒ 这条判据在空转",
  );

  // ③ 把「回车弹窗」的守卫去掉 ⇒ 通讯录那条必须红。
  const enterAlwaysModal = listSrc.replace(
    /if \(props\.view === "contacts"\) \{\s*\n?\s*openContactHit\(\);\s*\n?\s*return;/,
    "",
  );
  assert.notEqual(enterAlwaysModal, listSrc, "反例自证：通讯录回车分支没被替换到");
  assert.ok(
    !/if \(props\.view === "contacts"\) \{\s*\n?\s*openContactHit\(\);\s*\n?\s*return;/.test(enterAlwaysModal),
    "撤掉通讯录回车分支后判据竟然还绿 ⇒ 这条判据在空转",
  );
});

/**
 * 全局搜索的 **provider 注册表**（方案 §2.5）。
 *
 * 用户 2026-12-01：「把这三处补完」——其中第 2 处是"加一类可搜对象不该再改搜索面板"。
 * 这一组钉的是架构本身：注册表存在、三类 provider 都在、面板真的**消费**注册表
 * （而不是又回到自己算一遍）。
 */
test("全局搜索注册表：三类 provider 都在，且面板是从注册表取命中而不是自己算", () => {
  for (const scope of ["people", "favorites", "todos"]) {
    assert.match(registrySrc, new RegExp(`key: "${scope}"`), `注册表里必须有 ${scope} provider`);
  }
  assert.match(registrySrc, /export const GLOBAL_SEARCH_PROVIDERS/, "注册表必须是可枚举的唯一出口");
  assert.match(registrySrc, /export function runGlobalSearch\(/, "必须有一个统一跑全部 provider 的入口");
  // 面板侧：三类命中都从 `hitsOfScope` 派生（自己再算一遍就等于注册表形同虚设）。
  for (const scope of ["people", "favorites", "todos"]) {
    assert.match(
      dialogSrc,
      new RegExp(`hitsOfScope\\(globalHits\\.value, "${scope}"\\)`),
      `面板的 ${scope} 分区必须消费注册表结果`,
    );
  }
  // 消息不走 provider（后端 SQL 的异步两栏结果页），这条分界要写死在注册表注释里，避免后人硬塞。
  assert.match(registrySrc, /消息（messages）\*\*不是\*\* provider/, "注册表必须写明消息为何不在 provider 体系内");
});

test("全局搜索：任务分区有图标标题、点命中走 open-conversation（带 msgId 定位）", () => {
  assert.match(
    dialogSrc,
    /<Icon\s+name="list-todo"[^>]*\/>\s*\n?\s*\{\{ t\("search\.todosSection"\)\s*\}\}/,
    "任务分区必须是 list-todo 图标 + 标题（与人员/收藏同款分区形态）",
  );
  assert.match(dialogSrc, /v-if="todoHits\.length"/, "任务分区标题必须挂在 todoHits.length 上（无命中不挂标题）");
  assert.match(dialogSrc, /data-todo-hit/, "任务命中行必须有 data-todo-hit 钩子（探针要能定位）");
  assert.match(
    dialogSrc,
    /function openTodo\(hit: TodoHit\)[\s\S]{0,200}emit\("open-conversation", \{ convId: hit\.convId, msgId: hit\.msgId \}\)/,
    "点任务命中必须 emit open-conversation 并带上 msgId（只进群不定位 = 还得用户自己找）",
  );
  // 打开面板时补读一次任务表（否则第一次打开全局搜索永远搜不到任务）。
  assert.match(
    dialogSrc,
    /chat\.refreshOpenTodos/,
    "打开时必须补读一次任务行（groupTodoRows 平时只有徽标那条路会填）",
  );
  assert.match(storeSrc, /refreshOpenTodos,\s*\n/, "store 必须把 refreshOpenTodos 暴露出来（面板不能直接摸 module）");
  for (const src of [zhSrc, enSrc]) {
    for (const key of ["search.todosSection", "search.todoOpen"]) {
      assert.match(src, new RegExp(`"${key}":`), `i18n 必须有 ${key}`);
    }
  }
});

test("收藏搜索：文件/图片按载荷里的原始文件名入索引与展示，不用副本路径 uuid", () => {
  assert.match(
    registrySrc,
    /parseFileMeta\(f\.content\)\?\.name/,
    "收藏的文件/图片命中必须从 content.name 取用户原名作为索引与标题",
  );
  assert.match(
    registrySrc,
    /title: f\.edit\?\.title \|\| fileName \|\| body/,
    "命中标题优先编辑稿标题，其次直接显示文件原名，最后才是摘要正文",
  );
  // 反例自证：把文件名从标题链里摘掉（只剩编辑稿/正文）必须被这条判据抓住。
  const withoutFileName = registrySrc.replace(
    /title: f\.edit\?\.title \|\| fileName \|\| body/,
    "title: f.edit?.title || body",
  );
  assert.notEqual(withoutFileName, registrySrc, "反例锚点没命中：收藏命中标题链形状变了");
  assert.doesNotMatch(
    withoutFileName,
    /title: f\.edit\?\.title \|\| fileName \|\| body/,
    "反例自证：摘掉原文件名后判据仍绿 ⇒ 空转",
  );
  assert.doesNotMatch(
    registrySrc,
    /f\.media_path\?*\s*\.split|f\.media_path \? .*split/,
    "不许拿收藏副本路径（{收藏id}.{ext}）的 basename 当文件名/索引",
  );
  // 反例自证：回到拿 media_path basename 当文件名时必须被抓住。
  const broken = registrySrc.replace(
    /parseFileMeta\(f\.content\)\?\.name/,
    "(f.media_path ? (f.media_path.split(/[\\\\/]/).pop() ?? '') : '')",
  );
  assert.notEqual(broken, registrySrc, "反例锚点没命中：favorites provider 取名字的方式变了");
  assert.doesNotMatch(broken, /parseFileMeta\(f\.content\)\?\.name/, "反例自证：换回副本路径后判据仍绿 ⇒ 空转");
});

test("反例自证：把任务分区从注册表摘掉，面板那条判据必须红", () => {
  const noTodoScope = dialogSrc.replace('hitsOfScope(globalHits.value, "todos")', "todoHitsRaw");
  assert.notEqual(noTodoScope, dialogSrc, "反例自证：todos 的 hitsOfScope 没被替换到，锚点已漂");
  assert.ok(
    !/hitsOfScope\(globalHits\.value, "todos"\)/.test(noTodoScope),
    "摘掉后判据竟然还绿 ⇒ 这条判据在空转",
  );
});
