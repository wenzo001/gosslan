import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

/**
 * 弹窗与「我的网络」的 Apple HIG 体验判据（2026-12-17）。
 * 静态形状扫源码；交互行为与布局由 `check-ui-runtime.mjs` 的
 * groupadmin / topology / namecap / friendfilter / friendstable 段兜底。
 */
const read = (rel: string) => readFileSync(join(import.meta.dirname, "..", rel), "utf8");

test("添加好友：有搜索无匹配的空态，待处理申请用带文字的同意/拒绝", () => {
  const src = read("components/AddFriendModal.vue");
  assert.match(src, /filteredPeers\.list\.length === 0/, "搜索无匹配必须走独立分支（不能留白）");
  assert.match(src, /t\(['"]friend\.add\.noMatch['"]\)/, "搜索无匹配要有明确空态标题");
  assert.match(src, /t\(['"]friend\.add\.noMatchHint['"]\)/, "空态要给下一步（换关键词/清空）");
  assert.match(src, /t\(['"]common\.agree['"]\)/, "同意申请按钮要有可见文字，不只图标");
  assert.match(src, /t\(['"]common\.reject['"]\)/, "拒绝申请按钮要有可见文字，不只图标");
  // 反例自证：把 noMatch 分支摘掉必须判红
  const gutted = src.replace("filteredPeers.list.length === 0", "false");
  assert.notEqual(gutted, src, "锚点漂了");
  assert.ok(!/filteredPeers\.list\.length === 0/.test(gutted), "摘掉空态分支后判据还绿 ⇒ 在空转");
});

test("添加好友：弹窗高度三档一致，列表按首次发现顺序稳定不插队", () => {
  const src = read("components/AddFriendModal.vue");
  const fixedHeights = src.match(/h-\[min\(400px,56vh\)\]/g) || [];
  assert.equal(fixedHeights.length, 3, "加载 / 空态 / 列表三档都必须共用同一固定高度");
  assert.match(src, /stableDiscoveryOrder\(/, "列表必须按首次发现顺序排");
  assert.match(src, /discoveryRank/, "必须维护首次发现序号");
  assert.match(src, /first_seen/, "同批新设备优先按后端 first_seen 排");
  assert.ok(!/sortPeersForAdd/.test(src), "渲染层不许再按好友/链路/最近活跃动态重排");
  // 反例自证：少掉一档固定高度必须被计数判据抓到
  const missing = src.replace(/h-\[min\(400px,56vh\)\]/, "");
  assert.equal((missing.match(/h-\[min\(400px,56vh\)\]/g) || []).length, 2, "缺一档高度能被数出来");
  // 反例自证：换回旧排序名必须被字符串判据抓到
  assert.equal(/stableDiscoveryOrder\(/.test(src.replace("stableDiscoveryOrder(", "sortPeersForAdd(")), false);
});

test("创建群聊：读取三态（加载/失败/空）与搜索、创建中状态齐备", () => {
  const src = read("components/GroupCreateModal.vue");
  assert.match(src, /chat\.friendsLoaded/, "必须区分『还没读到』与『确实没有好友』");
  assert.match(src, /chat\.friendsError/, "必须接住好友读取失败，不能画成空列表");
  assert.match(src, /kind="loading"[\s\S]{0,160}group\.loadingFriends/, "加载态走统一 StateBlock");
  assert.match(src, /kind="error"[\s\S]{0,220}group\.create\.loadFail/, "失败态要有重试");
  assert.match(src, /SearchField/, "好友多时提供搜索（长列表可收敛）");
  assert.match(src, /group\.creating/, "创建中要有文字 + Spinner 反馈");
  assert.match(src, /group\.selectedCount/, "已选人数要实时回读");
  assert.match(
    src,
    /showFriendSearch = computed\(\(\) => chat\.friends\.length > 6 \|\| friendQuery\.value\.trim\(\)\.length > 0\)/,
    "好友变少但仍有搜索词时必须保留输入框，否则用户清不掉过滤",
  );
  // 反例自证：去掉 friendsError 分支必须被同一条判据抓到
  assert.match(src, /chat\.friendsError/, "前提：错误分支存在");
  const gutted = src.replaceAll("chat.friendsError", "null");
  assert.notEqual(gutted, src, "锚点漂了");
  assert.ok(!/chat\.friendsError/.test(gutted), "去掉错误分支后判据还绿 ⇒ 在空转");
});

test("输入区稳定：CharCounter 幽灵占位零位移，回复计数收进发送列、描述自增高封顶 8 行", () => {
  // 全局：CharCounter 空值时也渲染（用 CSS ::before 幽灵占位），不再 v-if 突然出现
  const counter = read("components/ui/CharCounter.vue");
  assert.ok(!/<span\s+v-if="text"/.test(counter), "CharCounter 根节点不许再用 v-if 跟着内容出现");
  assert.match(counter, /data-ghost/, "空态必须给幽灵占位字");
  assert.match(counter, /\.ghost-space::before[\s\S]{0,120}content:\s*attr\(data-ghost\)/, "幽灵占位走 CSS ::before（textContent 仍为空）");
  assert.match(counter, /visibility:\s*hidden/, "幽灵只占位不可见");
  // 反例自证：删掉 ::before 幽灵规则必须被同一条判据抓到
  const noGhost = counter.replace(/\.ghost-space::before[\s\S]*?\}/, "");
  assert.notEqual(noGhost, counter, "锚点漂了");
  assert.ok(!/\.ghost-space::before/.test(noGhost), "删掉幽灵规则后判据还绿 ⇒ 在空转");

  const fields = read("components/TodoDetailFields.vue");
  assert.ok(
    !/<div[^>]*v-if="replyDraft"[^>]*>\s*<CharCounter/.test(fields),
    "回复读数不许再用 v-if 跟着首个字出现",
  );
  assert.match(
    fields,
    /<div class="flex shrink-0 flex-col items-end gap-1">\s*<button[\s\S]{0,600}<\/button>\s*<CharCounter :text="replyDraft" :max="MAX_TODO_REPLY_CHARS" \/>/,
    "回复字数必须收在发送按钮下方同列（不额外占一行）",
  );
  assert.ok(!/flex h-5 items-center justify-end/.test(fields), "不许留 h-5 固定空行把下方模块顶出大空位");

  const board = read("components/GroupTasksBoard.vue");
  assert.match(
    board,
    /useAutoGrowTextarea\(draftDescEl, \(\) => draft\.value\?\.description, \{ minRows: 6, maxRows: 8 \}\)/,
    "任务描述必须 6–8 行封顶（超过在框内滚动）",
  );
  assert.ok(
    !/useAutoGrowTextarea\(draftDescEl[\s\S]{0,120}POSITIVE_INFINITY/.test(board),
    "任务描述不许再无限长高",
  );
});

test("全局长文本默认折叠：统一组件按 3/5/7 行截断，关键渲染面都接入", () => {
  const util = read("utils/clampedText.ts");
  assert.match(util, /compact:\s*3/, "次级信息 3 行档");
  assert.match(util, /standard:\s*5/, "常规正文 5 行档");
  assert.match(util, /primary:\s*7/, "主要内容 7 行档");
  assert.match(util, /exceedsClampLines/, "超行判定走纯函数");

  const clamped = read("components/ui/ClampedText.vue");
  assert.match(clamped, /-webkit-line-clamp:\s*var\(--clamp-lines\)/, "折叠必须按 CSS 行数（不按视口猜字符）");
  assert.match(clamped, /overflow:\s*hidden/, "折叠态裁掉超出行");
  assert.match(clamped, /aria-expanded="expanded"/, "展开/收起必须暴露 aria-expanded");
  assert.match(clamped, /common\.expandShort/, "尾部蓝色操作走统一文案（展开）");
  assert.match(clamped, /common\.collapse/, "展开后同位置可收起");
  assert.match(clamped, /ResizeObserver/, "窄窗换行变多要重新判断是否折叠");

  const fields = read("components/TodoDetailFields.vue");
  assert.match(fields, /<ClampedText[\s\S]{0,240}importance="primary"/, "任务描述用 7 行档");
  assert.match(fields, /<ClampedText :text="r\.text" importance="standard"/, "回复用 5 行档");
  assert.match(fields, /<ClampedText[\s\S]{0,200}importance="compact"/, "操作记录用 3 行档");
  const panel = read("components/GroupMemberPanel.vue");
  assert.match(panel, /<ClampedText[\s\S]{0,180}currentAnnouncement\.text/, "群公告面板正文接默认折叠");
  const fav = read("components/FavoritePanel.vue");
  assert.match(fav, /<ClampedText[\s\S]{0,180}active\.content/, "收藏正文接默认折叠");
  const merge = read("components/message/MergeCardModal.vue");
  assert.match(merge, /<ClampedText/, "合并转发条目接默认折叠");
});

test("超长文本弹窗：固定内容高度、更舒适阅读留白、复制按钮固定底部", () => {
  const src = read("components/message/MessageContentModal.vue");
  assert.match(src, /:width="kind === 'code' \? 'max-w-4xl' : 'max-w-2xl'"/, "文本弹窗收窄成阅读列宽度");
  const fixed = src.match(/h-\[min\(56vh,520px\)\]/g) || [];
  assert.equal(fixed.length, 2, "文本与代码内容区都必须固定高度（不随内容弹跳）");
  assert.ok(
    !/<OverlayScroll[^>]*h-\[min\(56vh,520px\)\]/.test(src),
    "固定高度不能挂在 OverlayScroll 宿主上（其自带 height:100% 会覆盖）",
  );
  assert.match(src, /<template #footer>/, "复制按钮放进 BaseModal footer（固定底部不随内容滚走）");
  assert.match(src, /mx-auto w-full max-w-\[40rem\] px-2/, "文本内容增加两侧留白");
  assert.ok(!/max-h-\[70vh\]/.test(src), "旧的内容驱动高度 max-h-[70vh] 必须移除");
  // 反例自证：把固定高度改回 max-h 必须被同一条判据抓到
  const broken = src.replace(/h-\[min\(56vh,520px\)\]/g, "max-h-[70vh]");
  assert.equal((broken.match(/h-\[min\(56vh,520px\)\]/g) || []).length, 0, "改回 max-h 后不应再有固定高");
});

test("群任务帮助讲解个人标记：各角色可用、仅我可见、不改共享状态", () => {
  const help = read("components/GroupTasksHelp.vue");
  assert.match(help, /todo\.help\.personalMarkTitle/, "帮助弹窗要有个人标记说明块");
  assert.match(help, /todo\.help\.personalMark/, "帮助弹窗要引用个人标记正文");
  const zh = read("i18n/locales/zh-cn.ts");
  assert.match(zh, /"todo\.help\.personalMark": "[^"]*发起人[^"]*执行人[^"]*验收人/, "正文要说明各角色都能用");
  assert.match(zh, /"todo\.help\.personalMark": "[^"]*不会改变任务状态[^"]*看不到/, "正文要说清仅本机、不改共享状态");
});

test("我的网络：分段/搜索/首帧加载/陈旧提示/跟随主题的画布", () => {
  const src = read("components/NetworkTopology.vue");
  assert.match(src, /<SegmentedControl/, "视图与筛选统一走 SegmentedControl（键盘与读屏才可靠）");
  assert.match(src, /<SearchField/, "列表视图提供搜索");
  assert.match(src, /initialLoading/, "首帧未读完要显示加载态，不画成空场");
  assert.match(src, /topology\.staleHint/, "刷新失败但保留旧视图时要明确告知数据时效");
  assert.match(src, /MutationObserver/, "切换主题/暗色要重绘画布（不能停在旧配色）");
  assert.match(src, /function linkPaint\(/, "路径颜色必须从当前主题令牌现算");
  assert.ok(
    !/rgba\(59,|rgba\(124,|rgba\(168,|rgba\(245,|rgba\(148,/.test(src),
    "画布路径颜色不许再写死 rgba 常量（暗色/主题切换不会跟着变）",
  );
  // 反例自证：把一处写死颜色塞回去必须被同一条判据抓到
  const hardcoded = src.replace("return { color: p.primary, dash: null, width: 1.6 };", 'return { color: "rgba(59,130,246,.75)", dash: null, width: 1.6 };');
  assert.notEqual(hardcoded, src, "锚点漂了");
  assert.match(hardcoded, /rgba\(59,/, "写死颜色必须命中判据");
});

test("搜索/过滤结果统一关键字高亮：命中片段可见、走同一 token 与语义 mark", () => {
  const comp = read("components/ui/HighlightText.vue");
  assert.match(comp, /highlightSegments/, "高亮组件复用 highlightSegments（与日志/聊天搜索同一匹配口径）");
  assert.match(comp, /<mark/, "命中片段使用语义 <mark>，不能只靠颜色");
  assert.match(comp, /bg-\[var\(--gosslan-primary-light\)\]/, "底色与聊天搜索/日志高亮同 token");
  assert.match(comp, /text-\[var\(--gosslan-text\)\]/, "文字与正文同 token（亮暗/主题可读）");
  assert.ok(!/\bv-html=/.test(comp), "高亮组件不许新增 v-html sink");

  // 每个带关键字过滤面的结果行都必须把「当前过滤词」交给 HighlightText。
  const surfaces: Array<[string, string]> = [
    ["components/FavoritePanel.vue", ':text="row.title" :keyword="query"'],
    ["components/FavoritePanel.vue", ':text="row.subtitle" :keyword="query"'],
    ["components/FavoritePanel.vue", ':text="String(active.content ?? \'\')" :keyword="query"'],
    ["components/FavoritePanel.vue", ':text="displayName(active)" :keyword="query"'],
    ["components/FavoritePanel.vue", ':text="it.sender" :keyword="query"'],
    ["components/ConversationList.vue", ':text="h.name" :keyword="query"'],
    ["components/ConversationList.vue", ':text="h.sub" :keyword="query"'],
    ["components/ConversationList.vue", ':text="s.label" :keyword="query"'],
    ["components/GroupMemberPanel.vue", ':text="f.nickname" :keyword="addFriendQuery"'],
    ["components/GroupCreateModal.vue", ':text="f.nickname" :keyword="friendQuery"'],
    ["components/AddFriendModal.vue", ':text="p.nickname" :keyword="query"'],
    ["components/AddFriendModal.vue", ':text="peerAddress(p)" :keyword="query"'],
    ["components/NetworkTopology.vue", ':text="item.label" :keyword="listQuery"'],
    ["components/message/ForwardModal.vue", ':text="c.name" :keyword="query"'],
    ["components/SharePanel.vue", ':text="c.name" :keyword="query"'],
    ["components/ShareDirectory.vue", ':text="event.rootPath || \'/\'" :keyword="deferredHistoryQuery"'],
    ["components/ShareDirectory.vue", ':text="item.path" :keyword="deferredHistoryQuery"'],
    ["components/search/ChatSearchDialog.vue", ':text="p.sub" :keyword="localKeyword"'],
    ["components/search/ChatSearchDialog.vue", ':text="f.sub" :keyword="localKeyword"'],
    ["components/search/ChatSearchDialog.vue", ':text="td.sub" :keyword="localKeyword"'],
    ["components/chat/MessageComposer.vue", ':text="m.name" :keyword="mentionKeyword"'],
  ];
  for (const [rel, needle] of surfaces) {
    const flat = read(rel).replace(/\s+/g, " ");
    assert.ok(
      flat.includes(`<HighlightText ${needle}`),
      `${rel} 的结果行缺少关键字高亮：期望 <HighlightText ${needle}`,
    );
    assert.ok(flat.includes("HighlightText"), `${rel} 必须引入 HighlightText`);
  }
  // 反例自证：从收藏列表撤掉高亮必须被上面的判据抓到
  const fav = read("components/FavoritePanel.vue");
  const stripped = fav.replace('<HighlightText :text="row.title" :keyword="query" emoji />', "{{ row.title }}");
  assert.notEqual(stripped, fav, "反例锚点没命中：收藏标题高亮行变了");
  assert.ok(
    !stripped.includes('<HighlightText :text="row.title" :keyword="query"'),
    "撤掉收藏标题高亮后判据仍绿 ⇒ 锚点空转",
  );
});
