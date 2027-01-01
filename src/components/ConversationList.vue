<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import { currentLocale, t } from "@/i18n";
import { computed, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import { useRouter } from "vue-router";
import { pushRoute } from "@/router/navigation";
import { useQueryClient } from "@tanstack/vue-query";
import { useBotsQuery } from "@/composables/useBotsQuery";
import { invalidateBots } from "@/utils/botsQuery";
import { useEventListener } from "@vueuse/core";
import {
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuPortal,
  DropdownMenuRoot,
  DropdownMenuTrigger,
  PopoverAnchor,
  PopoverContent,
  PopoverPortal,
  PopoverRoot,
} from "reka-ui";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import { clearSearchKeyword, useSearchKeyword } from "@/composables/useSearchKeyword";
import { addRecentSearch, useRecentSearches } from "@/composables/useRecentSearches";
import { hitsOfScope, runGlobalSearch, type GlobalSearchAction, type GlobalSearchContext } from "@/utils/globalSearch";
import { useExclusivePopup } from "@/composables/useExclusivePopup";
import { useImeEnterGuard } from "@/composables/useImeEnterGuard";
import ConversationListItem from "@/components/conversation/ConversationListItem.vue";
import FriendListItem from "@/components/conversation/FriendListItem.vue";
import FriendContextMenu from "@/components/conversation/FriendContextMenu.vue";
import BotContactMenu from "@/components/conversation/BotContactMenu.vue";
import BotDetailModal from "@/components/BotDetailModal.vue";
import ConversationContextMenu from "@/components/conversation/ConversationContextMenu.vue";
import ConfirmDialog from "@/components/ui/ConfirmDialog.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import SearchField from "@/components/ui/SearchField.vue";
import HighlightText from "@/components/ui/HighlightText.vue";
import UnreadBadge from "@/components/UnreadBadge.vue";
import SelfAvatar from "@/components/SelfAvatar.vue";
import AvatarBox from "@/components/ui/AvatarBox.vue";
import appMark from "@/assets/app-mark.png";
import { api, APP_ACTION, onAction } from "@/api";
import { groupByInitial } from "@/utils/nameGroup";
import { pinyinMatch } from "@/utils/pinyinMatch";
import { isSelfConversation, selfFriendOf } from "@/utils/selfChat";
import { formatBytes } from "@/utils/format";
import { MAX_SEARCH_KEYWORD_CHARS } from "@/utils/validation";
import { formatQueueCount } from "@/utils/queueCount";
import { createInitScope } from "@/utils/initScope";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { isMac } from "@/utils/platform";
import { dropPointToCss } from "@/utils/dropPoint";
import { POPOVER_EDGE } from "@/utils/popoverBounds";
import { useDropSend, type DropTarget } from "@/composables/useDropSend";
import DropSendConfirm from "@/components/chat/DropSendConfirm.vue";
import type { BotView, Conversation, Friend, HistoryCleanupPreview, HistoryCleanupResult } from "@/types";
// 主界面版本号：唯一数据源就是 package.json（与设置「关于」同一个 import），不许第二处手写。
import { version } from "../../package.json";

const props = defineProps<{
  view: "chats" | "contacts";
  /** 正在查看资料的好友 ID：通讯录里对应好友高亮 */
  activeFriendId?: string | null;
  /** 「新的朋友」页是否在右侧打开（列表项高亮） */
  requestsActive?: boolean;
}>();
const emit = defineEmits<{
  (e: "update:view", v: "chats" | "contacts"): void;
  (e: "open-add-friend"): void;
  (e: "open-group"): void;
  (e: "open-friend", f: Friend): void;
  (e: "open-requests"): void;
  /** 在搜索框里按回车 → 打开「搜索聊天记录」结果页（微信式分工：输入即过滤，回车进结果页） */
  (e: "search-history", keyword: string): void;
  /** 点搜索建议直接进会话（msgId 为空 = 只进会话；带 msgId = 定位到该消息）。 */
  (e: "open-chat", payload: { convId: string; msgId: string; fromContacts?: boolean }): void;
  /** 点收藏建议直接进收藏详情。 */
  (e: "open-favorite", favId: string): void;
  /** 移动端顶栏本人头像 → 打开资料页（桌面端该入口在标题栏）。 */
  (e: "open-profile"): void;
}>();

const app = useAppStore();
const router = useRouter();
const chat = useChatStore();

/**
 * 页脚右端那一行版本号。
 * 形态按用户 2026-11-07 定的口径：小字、最浅可用一档、纯展示（不参与点击）。
 * 值只能是 `package.json` 的 version —— 判据 `src/utils/appVersion.test.ts` 会红在
 * "第二个手写版本号"上；改版本时只跑 `npm run version:set`，不要来这里改。
 */
const appVersion = `v${version}`;

/**
 * 「一次都没读到 且 有失败记录」⇒ 错误档（INV-P36：读失败不许画成空态）。
 * 成功过就不算错误档 —— 与 `utils/todos.ts` 的 `todoRowsLoadState` 同一条口径，
 * 免得同一类状态在两个组件里各判一遍、日后互相说反话。
 */
const friendsLoadFailed = computed(
  () => chat.friends.length === 0 && !chat.friendsLoaded && Boolean(chat.friendsError),
);

/**
 * 左栏也接拖拽发送（负责人 2026-10-29）：拖着文件停在**某一行**上就高亮那一行，
 * 松手弹同一个确认框，确认后发给**那一行**的会话（不是当前打开的会话）。
 *
 * 用 Tauri 的原生拖拽事件：HTML5 drag 在 WebView 里拿不到真实路径。
 * 与 ChatWindow 各订阅一份互不干扰 —— 两处命中区几何上不相交（左栏 / 右侧面板），
 * 每处只判自己的矩形（群任务表单那套 `boardDropActive` 的让位逻辑也不用改）。
 */
const listRoot = ref<HTMLElement | null>(null);
const dropRowId = ref<string | null>(null);
const drop = useDropSend();
/** 模板只解包**顶层** ref ⇒ 解构出来（`drop.body` 在模板里会拿到 ComputedRef）。 */
const dropPending = drop.pending;
const dropBody = drop.body;
const dropItems = drop.items;
const dropScope = createInitScope();
/** 一次拖放读元数据期间（pending 尚未落值）不接收第二次拖入，避免静默替换清单。 */
let dropStaging = false;

/** 这一行能不能接文件：好友单聊 / 群聊（与聊天面板同一口径；自聊不收附件）。 */
function canDropOnConv(convId: string): boolean {
  return convId.startsWith("group:") || friendById.value.has(convId);
}

/**
 * 事件里的位置 → 命中的会话行（不认识就返回 null）。
 * 量纲换算只在 `utils/dropPoint` 一处（macOS 的点不除 DPR，Windows 的物理像素要除）。
 */
function convRowAt(pos: { x: number; y: number }): string | null {
  const el = listRoot.value;
  if (!el) return null;
  const { x, y } = dropPointToCss(pos, { mac: isMac, dpr: window.devicePixelRatio || 1 });
  for (const row of el.querySelectorAll<HTMLElement>("[data-conv-row]")) {
    const r = row.getBoundingClientRect();
    if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) {
      const id = row.dataset.convRow ?? "";
      return id && canDropOnConv(id) ? id : null;
    }
  }
  return null;
}

/** 确认框正文：发到这一行；群聊说清楚有多少成员。 */
function dropTargetFor(convId: string): DropTarget {
  if (convId.startsWith("group:")) {
    const gid = convId.slice("group:".length);
    const n = chat.groups.find((g) => g.id === gid)?.members.length ?? 0;
    const name = chat.conversations.find((c) => c.id === convId)?.name ?? "";
    return { convId, body: t("chat.dropConfirmGroup", { name, n }) };
  }
  const name = chat.conversations.find((c) => c.id === convId)?.name ?? "";
  return { convId, body: t("chat.dropConfirmPeer", { name }) };
}

/** 确认发送前复核冻结目标仍有效：失效则保留清单、不发送也不改投当前会话。 */
function confirmDrop() {
  const batch = drop.pending.value;
  if (!batch) return;
  if (!chat.conversations.some((c) => c.id === batch.target.convId)) {
    app.toast(t("msg.forwardTargetGone"), "error");
    return;
  }
  drop.confirm();
}

onMounted(() => {
  if (app.isMobile) return; // 拖拽是桌面端行为
  void getCurrentWebview()
    .onDragDropEvent((event) => {
      const p = event.payload;
      if (p.type === "enter" || p.type === "over") {
        dropRowId.value = convRowAt(p.position);
        return;
      }
      if (p.type === "drop") {
        const id = dropRowId.value;
        dropRowId.value = null;
        if (!id || p.paths.length === 0) return;
        // 确认框还开着（或上一批还在读元数据）时，第二次拖入不得替换待发送清单与目标。
        if (dropStaging || dropPending.value) return;
        dropStaging = true;
        void drop.stage(p.paths, dropTargetFor(id)).finally(() => {
          dropStaging = false;
        });
        return;
      }
      dropRowId.value = null; // leave
    })
    .then((un) => dropScope.onDispose(un));
});
/** 页脚任务入口上的未完成数：与面板同一份读模型（`chat.operations`），不另算。 */
const taskCount = computed(() => chat.operations.length);
/** 只给眼睛看的上限（999 本身照常，1000 起 `999+`）；无障碍标签仍读真实条数。 */
const taskCountLabel = computed(() => formatQueueCount(taskCount.value));
/** 回车打开搜索页之前的输入法守卫（见 composable 注释） */
const ime = useImeEnterGuard();

// 输入框只当"搜索入口"：打字**不改列表**、不查消息（用户 2026-09-12 明确要求），
// 回车才打开「搜索聊天记录」弹窗。`query` 是延迟镜像，给联系人页做姓名过滤用。
const { keyword, query } = useSearchKeyword();
/**
 * 会话列表**恒为全量**（不再随输入变化）。
 *
 * 这一行就是用户那条要求本身：「在上面输入，列表就不要有变化了」——
 * 把它抽成命名 computed 而不是内联，是为了让护栏能一眼钉住"这里没有过滤"。
 */
const listConversations = computed(() => chat.conversations);

/**
 * 通讯录里的「自己」（用户 2026-09-17）：与好友**同一条渲染路径** —— 进同一个首字母分组
 * （一起排序，不再"钉在最上面混在通讯录里"）、可被搜索、点击看**自己的资料页**（与好友一致，
 * 发消息由资料页按钮触发）。此前是钉在「新的朋友」下面的一行特殊入口，既不排序、
 * 又像永远选中，还有一份独立的"点开直接聊"逻辑。
 */
const selfFriend = computed<Friend | null>(() => selfFriendOf(app.device, app.present));

/**
 * 「这一行是不是我自己」（用户 2026-09-24 #31：通讯录里那行自己要标「（我）」）。
 * 判据复用 `isSelfConversation`（`Friend` 的 `device_id` 就是那条伪会话的 id，
 * 与本文件 `onlineOf` 的用法一致），不再写第四份 `=== device_id`。
 */
function isSelfRow(id: string): boolean {
  return isSelfConversation({ id }, app.device?.device_id);
}

/**
 * device_id → 当前链路类型（取自节点表 `chat.peers` 的 `link` 字段）。
 * 好友记录本身不带链路，连接图标要靠这张表关联 —— 与聊天头、资料页、添加好友页**同源**
 * （都读后端 `Peer.link`，再经 `peerConnectionInfo` 的唯一判据出图标/文案）。
 * 「自己」不在节点表里 ⇒ 关联不到 ⇒ 不画图标（合理：自己没有"到自己的链路"）。
 */
const peerLinkById = computed(() => {
  const m = new Map<string, string | null>();
  for (const p of chat.peers) m.set(p.device_id, p.link ?? null);
  return m;
});
/** 好友表按 id 索引：`v-memo` 依赖里每行都会求值，O(1) 查表替代 O(F) 扫描。 */
const friendById = computed(() => {
  const m = new Map<string, Friend>();
  for (const f of chat.friends) m.set(f.device_id, f);
  return m;
});
function linkOf(id: string): string | null {
  return peerLinkById.value.get(id) ?? null;
}

/** 通讯录里的「人」全集（自己 + 好友）：过滤与下拉共用这一份真源。 */
const allFriends = computed(() =>
  selfFriend.value ? [selfFriend.value, ...chat.friends] : chat.friends,
);

/**
 * **通讯录搜索的下拉候选**（用户 2026-11-20）。
 *
 * 「通讯录界面的搜索…应该是优先只搜索通讯录里面的人名的过滤，
 *   它应该就是一个下拉，不应该回车弹窗。」
 * ⇒ 这一处搜索**只**在通讯录里找人（好友 + 群成员），结果以**下拉**呈现；
 *   **回车不弹任何窗**（弹窗是「消息」页搜索的语义）。
 *
 * 数据源与 `filteredFriends` 同源（好友 + 自己），另加群成员 —— 群里的人
 * 也算"通讯录里的人"，而全库消息检索归搜索结果页管。
 *
 * 点的落点按行语义分流（2026-12-17 用户）：好友/自己 = 资料页（与通讯录列表点击一致）；
 * 群成员行带着「所属群」副标题，点它进的是**那个群聊**（与全局搜索里群成员命中一致）。
 */
interface ContactHit {
  /** 这个人是谁：好友/自己 = device_id，群成员 = 成员 device_id。 */
  deviceId: string;
  /** 显示名（好友昵称 / 群成员昵称）。 */
  name: string;
  /** 副标题：群成员标出所属群，好友没有。 */
  sub?: string;
  kind: "friend" | "member";
  /** 群成员命中时要进入的群会话 id（`group:<gid>`）；好友命中为空。 */
  convId?: string;
}

const MAX_CONTACT_HITS = 20;
/** 下拉是否展开：只在通讯录视图 + 有关键词时。 */
const contactDropOpen = ref(false);
/** 下拉当前高亮项（键盘 ↑↓ 走）。-1 = 没有高亮。 */
const contactActiveIdx = ref(-1);

const contactHits = computed<ContactHit[]>(() => {
  const kw = query.value.trim();
  if (props.view !== "contacts" || !kw) return [];
  const out: ContactHit[] = [];
  // 1) 好友（含"自己"）
  for (const f of allFriends.value) {
    if (pinyinMatch(f.nickname, kw)) out.push({ deviceId: f.device_id, name: f.nickname, kind: "friend" });
    if (out.length >= MAX_CONTACT_HITS) return out;
  }
  // 2) 群成员（群名本身由群聊会话承担，这里只列人）
  const unknownPrefix = t("common.unknownMember");
  for (const g of chat.groups) {
    for (const mid of g.members) {
      const name = chat.nicknameOf(mid);
      // 跳过"未知成员 xxxx"兜底：那不是真人名（与搜索结果页同一口径）。
      if (name.startsWith(unknownPrefix)) continue;
      if (pinyinMatch(name, kw)) {
        out.push({ deviceId: mid, name, sub: g.name, kind: "member", convId: `group:${g.id}` });
        if (out.length >= MAX_CONTACT_HITS) return out;
      }
    }
  }
  return out;
});

/** 最近搜索 + 消息视图的轻量建议（输入即给反馈；点建议直接执行跳转，回车或「查看全部结果」进全局搜索页）。 */
const { recentSearches, removeRecentSearch, clearRecentSearches } = useRecentSearches();
interface ChatSuggestion {
  key: string;
  label: string;
  sub?: string;
  /** 直接执行的动作：人物/会话建议直接进会话，收藏建议直接进收藏详情（与全局搜索同一套语义）。 */
  action: GlobalSearchAction;
}
const MAX_CHAT_SUGGESTIONS = 8;
const suggestContext = computed<GlobalSearchContext>(() => ({
  friends: chat.friends,
  groups: chat.groups,
  nicknameOf: chat.nicknameOf,
  favorites: chat.favorites,
  groupTodoRows: chat.groupTodoRows,
}));
const chatSuggestions = computed<ChatSuggestion[]>(() => {
  if (props.view !== "chats") return [];
  const kw = query.value.trim();
  if (!kw) return [];
  const out: ChatSuggestion[] = [];
  const seen = new Set<string>();
  const push = (s: ChatSuggestion) => {
    if (out.length >= MAX_CHAT_SUGGESTIONS || seen.has(s.key)) return;
    seen.add(s.key);
    out.push(s);
  };
  for (const c of chat.conversations) {
    if (out.length >= 3) break;
    if (pinyinMatch(c.name, kw)) {
      push({
        key: `conv:${c.id}`,
        label: c.name,
        sub: t("search.messagesSection"),
        action: { type: "conversation", convId: c.id, msgId: "" },
      });
    }
  }
  const hits = runGlobalSearch(suggestContext.value, kw);
  for (const h of hitsOfScope(hits, "people").slice(0, 3)) {
    push({
      key: `p:${h.key}`,
      label: h.title,
      sub: h.kind === "group" ? t("search.scope.people") : (h.sub ?? t("search.scope.people")),
      action: h.action,
    });
  }
  for (const h of hitsOfScope(hits, "favorites").slice(0, 2)) {
    push({ key: `f:${h.key}`, label: h.title, sub: t("search.favoritesSection"), action: h.action });
  }
  for (const h of hitsOfScope(hits, "todos").slice(0, 2)) {
    push({ key: `t:${h.key}`, label: h.title, sub: t("search.todosSection"), action: h.action });
  }
  return out;
});
const chatDropCount = computed(() =>
  props.view !== "chats" ? 0 : keyword.value.trim() ? chatSuggestions.value.length : recentSearches.value.length,
);
const chatActiveIdx = ref(-1);

function openSearchPage() {
  const kw = keyword.value.trim();
  if (!kw) return;
  closeContactDrop();
  addRecentSearch(kw);
  emit("search-history", kw);
}

/** 点最近搜索：填回关键词并聚焦（下一步即可从候选里选或回车看全部结果）。 */
function runRecent(term: string) {
  keyword.value = term;
  chatActiveIdx.value = -1;
  void nextTick(() => searchField.value?.focus());
}

/** 点建议：收起下拉并直接执行动作 —— 不再在列表弹窗上再叠一层搜索弹窗。 */
function activateSuggestion(s: ChatSuggestion) {
  closeContactDrop();
  addRecentSearch(keyword.value.trim() || s.label);
  clearSearchKeyword();
  if (s.action.type === "favorite") {
    emit("open-favorite", s.action.favId);
    return;
  }
  emit("open-chat", { convId: s.action.convId, msgId: s.action.msgId });
}

function activateChatDropRow(idx: number) {
  if (!keyword.value.trim()) {
    const term = recentSearches.value[idx];
    if (term) runRecent(term);
    return;
  }
  const s = chatSuggestions.value[idx];
  if (s) activateSuggestion(s);
}

/** 聚焦搜索框：只有空词且有最近搜索时才主动展开；有词时由输入触发（避免清空/失焦后被焦点回调重新弹开）。 */
function onSearchFocus() {
  chatActiveIdx.value = -1;
  if (props.view === "contacts") return;
  if (!keyword.value.trim() && recentSearches.value.length) contactDropOpen.value = true;
}

/**
 * 下拉展开后，点击/聚焦搜索框自己不应被 Reka 当成「点到浮层外面」而关掉。
 *
 * 2026-12-18 用户复现：通讯录点群成员进群后，点消息列表搜索框，最近搜索下拉闪一下就没。
 * 原因：`PopoverAnchor` 不是 `PopoverTrigger`（没有登记进 branches），点击/聚焦搜索框
 * 本身会触发 `interact-outside` → 刚由 focus 打开的最近搜索浮层当场被 dismiss。
 * 只放行「交互目标仍在搜索框外壳内」的情况；点真正的外面照常收起。
 */
function onDropInteractOutside(ev: Event) {
  const target = ev.target as Element | null;
  // 用 DOM 标记判断（模板 ref 在 PopoverAnchor as-child 的插槽里不稳定），子元素（input/清除钮）都算自己人。
  if (target?.closest?.("[data-search-anchor]")) ev.preventDefault();
}

/**
 * 通讯录按首字母分组（用户需求 2026-09-12 第 17 条）：
 * 「以他们的这个字母名字母的首字母，和用一套规则首字母或用户的拼音的首字母去排列
 *  顺序然后去分组，然后这个头像可以小一些……离线、在线的这个还是要有的。
 *  就是它跟那个消息列表可以区别一下。」
 *
 * 首字母来源见 `utils/nameGroup`（内置生成表，跨端一致，不依赖平台 ICU）。
 * 搜索时不做分组：此时用户在找**某个人**，分组只会把结果切碎。
 */
/**
 * 通讯录的**分组浏览态**：始终按首字母分组。
 *
 * 2026-11-20 之前这里在搜索时返回 `[]`（整列被平铺的搜索结果替换）——
 * 那不是「下拉过滤」，而是把用户的浏览上下文整个换掉。
 * 现在搜索结果只出现在搜索框下方的**下拉**里，列表本体保持原样。
 */
const friendGroups = computed(() =>
  groupByInitial(allFriends.value, (f) => f.nickname),
);

/**
 * 加号下拉菜单展开态：点击外部自动收起；并参与全局浮层互斥
 * ——右键消息菜单 / 已读弹层展开时会自动收起它（右键不触发 click，靠点击关闭会漏）。
 * 菜单的开关（点外部/Esc/选中）、焦点移入与归还交给 Reka DropdownMenu；这里只保留互斥注册。
 */
const plusPopup = useExclusivePopup("plus-menu");
const plusOpen = ref(false);

watch(plusPopup.isActive, (mine) => {
  if (!mine && plusOpen.value) plusOpen.value = false;
});
watch(() => props.view, () => {
  plusOpen.value = false;
  plusPopup.release();
  // 切视图时收起通讯录下拉（它属于通讯录视图的搜索），并清空共享搜索词：
  // 关键词是模块级单例，不清会把通讯录里搜人的词带进聊天列表并继续过滤会话。
  closeContactDrop();
  clearSearchKeyword();
});

/**
 * 桌面左列内容切换的淡入（2026-11-04 用户：内容已经切过去、左侧药丸才滞后滑过去）。
 *
 * 内容本身是 `v-if` 硬换的；这次淡入**只动 opacity**，用的是 rail 药丸同一组
 * `--gosslan-nav-switch-*` ⇒ 两边同一帧开始、同一时长结束，中途既不会"内容已完全到位、
 * 药丸还在路上"，也不会重播整块位移。
 * 移动端不做：那里由整页 push/pop（`page-slide`）负责，叠一层淡入只会多一段不同步的动画。
 * 两个类名轮流挂：快速连点时 `animation-name` 一变就重起一段（就地收敛，不排队）。
 */
const viewFadeStep = ref(-1);
const viewFadeClass = computed(() =>
  viewFadeStep.value < 0 ? "" : viewFadeStep.value % 2 === 0 ? "conv-view-fade-a" : "conv-view-fade-b",
);
watch(() => props.view, () => {
  if (app.isMobile) return;
  viewFadeStep.value += 1;
});

function onPlusOpen(open: boolean) {
  plusOpen.value = open;
  if (open) plusPopup.claim();
  else plusPopup.release();
}

/**
 * 清空搜索框（清除按钮的显式出口）。
 * 一并收掉通讯录下拉：词没了，候选列表就没有意义了。
 */
function clearSearchInput() {
  keyword.value = "";
  closeContactDrop();
  // 焦点回到输入框：用户多半是"改一个词重搜"，不是"清空就走"。
  searchField.value?.focus();
}

// 聚焦搜索框（⌘F / Ctrl+F 与 macOS 菜单「会话 → 搜索」共用同一动作）
const searchField = ref<InstanceType<typeof SearchField> | null>(null);
function focusSearch() {
  searchField.value?.select();
}
/**
 * 回车：用当前关键词打开「搜索聊天记录」结果页。
 * 关键词为空时不动作（没有可搜的内容，弹一个空结果页只会让人困惑）。
 */
function onSearchEnter(e: KeyboardEvent) {
  // ⚠️ 先让输入法走：拼音/日文候选里按回车是"选字"，不是"搜索"
  // （macOS WKWebView 上 compositionend 先于 keydown，只看 isComposing 会误判）
  if (ime.isIme(e)) return;
  // 通讯录页：回车是「进下拉里高亮的那一个」，**不弹搜索结果页**
  // （用户 2026-11-20：「通讯录界面的搜索…应该就是一个下拉，不应该回车弹窗」）。
  if (props.view === "contacts") {
    openContactHit();
    return;
  }
  if (chatActiveIdx.value >= 0 && chatActiveIdx.value < chatDropCount.value) {
    activateChatDropRow(chatActiveIdx.value);
    return;
  }
  const kw = keyword.value.trim();
  if (kw) {
    // 进搜索弹窗之前先收起下拉：否则弹窗打开后左栏还会残留一块建议浮层。
    closeContactDrop();
    addRecentSearch(kw);
    emit("search-history", kw);
  }
}

/**
 * 打开下拉里指定的那一条（缺省 = 键盘当前高亮，再缺省 = 第一条）。
 *
 * 落点按行的语义分流（2026-12-17 用户：搜「黄志强」时好友行该看资料、开发群那行该进群聊）：
 * - 好友/自己 ⇒ 资料页（与左列点击同一条链）；
 * - 群成员 ⇒ 进入该成员所属的群聊（副标题已经写明群名，点它就是要进这个群）。
 * 两种都在选择后清掉搜索词，否则跳到目标页后输入框还残留旧词、返回时浮层又弹回来。
 *
 * ⚠️ 行号必须由调用点显式传入：鼠标点击路径过去不传行号，`contactActiveIdx`
 * 只有 ↑↓ 键盘走位才写 ⇒ 恒为 -1 ⇒ `hits[-1]` 回落第一条 —— 点第 3 行开的是第 1 行
 * （2026-11-20 review #1，探针从没覆盖过点击路径所以一直没红）。
 */
function openContactHit(idx?: number) {
  const hits = contactHits.value;
  if (!hits.length) {
    // 无命中按回车：给一次明确反馈，别让人分不清「功能坏了」和「确实没这个人」。
    // （下拉空态里有同样的文案；回车路径看不到下拉打开态，所以补一处 toast。）
    app.toast(t("conv.noMatchContact"));
    return;
  }
  const hit = hits[idx ?? contactActiveIdx.value] ?? hits[0];
  if (!hit) return;
  closeContactDrop();
  clearSearchKeyword();
  if (hit.kind === "member" && hit.convId) {
    // 从通讯录跳群聊用 push（可返回通讯录）；搜索弹窗那条路才 replace 掉 /search。
    emit("open-chat", { convId: hit.convId, msgId: "", fromContacts: true });
    return;
  }
  const friend = allFriends.value.find((f) => f.device_id === hit.deviceId);
  if (friend) emit("open-friend", friend);
}

/** 下拉里的 ↑↓ 键盘走位。 */
function stepContactHit(d: number) {
  const n = contactHits.value.length;
  if (!n) return;
  contactActiveIdx.value = Math.max(0, Math.min(n - 1, contactActiveIdx.value + d));
}

/** SearchField 的方向键：↑↓ 走当前下拉候选，左右仍是输入框自己的 caret 移动。 */
function onSearchNavigate(dir: "up" | "down" | "left" | "right", e: KeyboardEvent) {
  if (dir === "left" || dir === "right") return;
  if (props.view === "chats" && contactDropOpen.value) {
    const n = chatDropCount.value;
    if (!n) return;
    e.preventDefault();
    const base = chatActiveIdx.value < 0 ? 0 : chatActiveIdx.value;
    chatActiveIdx.value = Math.max(0, Math.min(n - 1, base + (dir === "up" ? -1 : 1)));
    return;
  }
  if (dir === "up") {
    e.preventDefault();
    stepContactHit(-1);
  } else if (dir === "down") {
    e.preventDefault();
    stepContactHit(1);
  }
}

/** Esc：先收下拉 / 清词（两级），不是直接离开搜索。 */
function onSearchEscape(e: KeyboardEvent) {
  if (contactDropOpen.value) {
    e.preventDefault();
    closeContactDrop();
    return;
  }
  if (keyword.value) {
    e.preventDefault();
    keyword.value = "";
    closeContactDrop();
  }
}

/** 点下拉外面 / 切视图 / 清关键词 ⇒ 收起下拉。 */
function closeContactDrop() {
  contactDropOpen.value = false;
  contactActiveIdx.value = -1;
}

/**
 * 下拉的开关跟着**关键词**走，不跟着焦点走。
 *
 * ⚠️ 只在 @focus 里开是错的：用户点进搜索框时框里还空（query 为空 ⇒ 不开），
 *   随后打字**没有别的入口**再把它打开 ⇒ 下拉永远不出现（2026-11-20 探针实测：
 *   输入后下拉里 0 个候选）。
 *   ⇒ 改成 watch 关键词：有词就开（通讯录视图），清空就收。
 */
watch(
  () => [props.view, query.value.trim()] as const,
  ([view, kw]) => {
    chatActiveIdx.value = -1;
    // 输入词已被清空（如通讯录选人后 clearSearchKeyword）时，延迟镜像 query 还会滞后一个防抖窗口；
    // 若这正是切视图的那一刻，不能拿旧 query 把下拉重新弹开（用户 2026-12-18：下拉闪一下）。
    if (!keyword.value.trim()) {
      closeContactDrop();
      return;
    }
    if (view === "contacts") {
      if (kw) contactDropOpen.value = true;
      else closeContactDrop();
      return;
    }
    // 消息视图：有关键词展开轻量建议；清空（含 Esc / 跳转后外部清词）就收起，
    // 不再因焦点残留自动弹回最近搜索（只有下一次真正聚焦空框才展开，见 onSearchFocus）。
    if (kw) contactDropOpen.value = true;
    else closeContactDrop();
  },
);

// 最近搜索在浮层里被清空（清历史 / 删掉最后一条）且输入框为空 ⇒ 浮层已无内容可显示，直接收起。
watch(
  () => recentSearches.value.length,
  (n) => {
    if (n === 0 && props.view === "chats" && !keyword.value.trim()) closeContactDrop();
  },
);

// 本组件在桌面端切到「链接」视图时会被 `v-else` 拆掉重挂 ⇒ 订阅必须成对，交给 initScope
const actionScope = createInitScope();
actionScope.onDispose(onAction(APP_ACTION.focusSearch, focusSearch));
onUnmounted(() => {
  actionScope.dispose();
  dropScope.dispose();
  // 搜索词是**模块级单例**（见 useSearchKeyword 注释：跳转后要能从别处清掉它），
  // ⇒ 它跨挂载存活。本组件卸载（桌面端收藏页把左列整个收起）时必须复位，
  // 否则再展开时输入框里留着上一次的词，看着像还在搜。
  clearSearchKeyword();
});

/** 对端在线状态：群聊/机器人返回 null（无在线概念）；单聊查好友表。 */
function isOnline(id: string): boolean | null {
  if (id.startsWith("group:")) return null;
  // 机器人不是设备，没有「在线/离线」（用户 2026-11-17）：传 null 才不显示状态点、
  // 也不会把头像按离线灰掉 —— 机器人头像应当一直亮着。
  if (id.startsWith("bot:")) return null;
  // 「和自己聊天」：自己不是一个"在线/离线"的对端 —— 传 null 才不显示状态点、
  // 也不会把头像按离线灰掉（`ConversationListItem` 把 null 定义为"不显示状态点"）。
  if (isSelfConversation({ id }, app.device?.device_id)) return null;
  return friendById.value.get(id)?.online ?? false;
}

/**
 * 打开会话。
 *
 * 列表里已不存在"列表自身的搜索结果态"（搜索全在「搜索聊天记录」弹窗里做，
 * 见 `useSearchKeyword` 注释）——所以这里就是纯粹地打开会话；
 * 从搜索结果跳转那一步由弹窗自己带着 msgId 调 `chat.locateMessageInConv`。
 */
/** 机器人也进通讯录（用户 2026-11-17）：与好友同一入口，样式专属、点击直接开会话。 */
const botsQuery = useBotsQuery();
const queryClient = useQueryClient();
const botContacts = computed(() =>
  (botsQuery.data.value ?? []).filter((b) => b.status !== "revoked" && b.target?.kind !== "group"),
);
const botScope = createInitScope();
onMounted(() => {
  // 改头像/名字后立刻同步；多个入口失效同键由 QueryClient 合并。
  void api
    .onBotChanged(() => { void invalidateBots(queryClient); })
    .then((off) => botScope.onDispose(off))
    .catch(() => {});
});
onUnmounted(() => { botScope.dispose(); });
function openBotContact(b: BotView) {
  const id = `bot:${b.botId}`;
  if (app.isMobile) app.setMobileView("chat");
  void chat.openConversation(id);
  void pushRoute(router, { name: "conversation", params: { convId: id } });
}

// ---- 通讯录里的机器人：点头像看详情 / 右键删除 / 删除后立即消失（用户 2026-11-18）
const botDetail = ref<BotView | null>(null);
const botDetailOpen = ref(false);
watch(
  () => botsQuery.data.value,
  (bots) => {
    if (!bots || !botDetail.value) return;
    const updated = bots.find((b) => b.botId === botDetail.value?.botId);
    if (updated) botDetail.value = updated;
    else {
      botDetail.value = null;
      botDetailOpen.value = false;
    }
  },
);
const botMenu = ref<{ x: number; y: number; bot: BotView } | null>(null);
const pendingRemoveBot = ref<BotView | null>(null);
const removingBot = ref(false);

function openBotDetail(b: BotView) {
  botDetail.value = b;
  botDetailOpen.value = true;
}
function onBotContext(b: BotView, e: MouseEvent) {
  botMenu.value = { x: e.clientX, y: e.clientY, bot: b };
}
function onAskRemoveBot() {
  pendingRemoveBot.value = botMenu.value?.bot ?? null;
  botMenu.value = null;
}
/** 删除机器人：后端已撤销 + 删记录 + 删会话，这里把列表与当前会话一并收拾干净。 */
async function confirmRemoveBot() {
  const b = pendingRemoveBot.value;
  pendingRemoveBot.value = null;
  if (!b || removingBot.value) return;
  removingBot.value = true;
  try {
    await api.botDelete(b.botId);
    void invalidateBots(queryClient);
    // 后端把会话也删了 ⇒ 正看着它就先回列表，再刷新（否则停在已删会话上）。
    if (chat.activeConv === `bot:${b.botId}`) {
      chat.clearActiveConversation();
      void pushRoute(router, { name: "chats" });
    }
    void chat.refreshConversations();
    app.toast(t("bot.deleted"), "success");
  } catch (e) {
    app.toastError(e, t("bot.deleteFailed"));
  } finally {
    removingBot.value = false;
  }
}
/** 详情页里删的：同步从通讯录列表移除。 */
function onBotDeletedFromDetail(botId: string) {
  void invalidateBots(queryClient);
  if (chat.activeConv === `bot:${botId}`) {
    chat.clearActiveConversation();
    void pushRoute(router, { name: "chats" });
  }
  void chat.refreshConversations();
}

async function openConv(conv: Conversation) {
  if (app.isMobile) app.setMobileView("chat");
  // 先同步写 activeConv（openConversation 第一行），再落路由：路由 watcher 看到已打开就跳过，
  // 不会重复拉一次消息；点下去那一帧面板已经开始平移。
  const opening = chat.openConversation(conv.id);
  void pushRoute(router, { name: "conversation", params: { convId: conv.id } });
  void opening;
}
/**
 * 通讯录点击好友 → **查看资料**（Apple HIG：列表行先预览资料，发消息由资料页的
 * 主按钮发起，避免误触直接进入聊天）。资料页链路仍走父级的 `open-friend`。
 */
function openFriend(f: Friend) {
  emit("open-friend", f);
}

/** 右键/长按菜单的「查看资料」：与左键点击同一落点（资料页）。 */
function openFriendProfileFromMenu() {
  const f = friendMenu.value?.friend;
  closeFriendMenu();
  if (!f) return;
  emit("open-friend", f);
  if (app.isMobile) app.setMobileView("chat");
}

/**
 * 联系人右键菜单的「发起聊天」（用户需求 2026-09-12 晚 #12）。
 * 直接打开与该好友的会话并切到会话视图 —— 与微信「发消息」一致：
 * 不要求先有历史会话（`openConversation` 会以 device_id 为会话 id 打开/新建）。
 */
function startChatWithFriend() {
  const f = friendMenu.value?.friend;
  closeFriendMenu();
  if (!f) return;
  const opening = chat.openConversation(f.device_id);
  void pushRoute(router, { name: "conversation", params: { convId: f.device_id } });
  void opening;
  if (app.isMobile) app.setMobileView("chat");
}

// 新 B：activeConv 被外部（通讯录点人、通知点击、搜索跳转等）改掉时，把选中的会话行
// 滚进可视区。同时盯 props.view：从通讯录点人会先同步写 activeConv（此刻 view 还是
// contacts），等路由落定 view 才翻成 chats、行才渲染出来 —— 那时再滚。
// block:"nearest" 只在行不可见时滚，不打断用户手动浏览；行用 data-conv-row="<id>" 定位。
watch(
  () => [chat.activeConv, props.view] as const,
  ([id, view]) => {
    if (!id || view !== "chats") return;
    nextTick(() => {
      requestAnimationFrame(() => {
        // 同一个 convId 可能同时存在**两份**行：桌面双栏与移动端一级页各挂一处，
        // 不在前台的那份同样有 DOM（只是被 hidden/裁掉）。只取第一个命中会在"第一份恰好
        // 不可见"时静默不滚 ⇒ 这里按"可见的那一份"挑（offsetParent 为 null 即不可见）。
        const rows = document.querySelectorAll<HTMLElement>(`[data-conv-row="${CSS.escape(id)}"]`);
        for (const row of rows) {
          if (row.offsetParent === null) continue;
          row.scrollIntoView({ block: "nearest", behavior: "smooth" });
          break;
        }
      });
    });
  },
);

// ---------------- 右键菜单：删除好友 ----------------
// 参与全局浮层互斥：右键消息、或打开「已读成员」弹层时，本菜单会自动收起
// （右键只触发 contextmenu 不触发 click，仅靠 document click 关闭会漏）。
const friendMenuPopup = useExclusivePopup("friend-menu");
const friendMenu = ref<{ x: number; y: number; friend: Friend } | null>(null);

watch(friendMenuPopup.isActive, (mine) => {
  if (!mine && friendMenu.value) friendMenu.value = null;
});

/**
 * 右键（桌面）/ 长按（移动端）触发。
 *
 * 坐标**原样交给外壳**：`ContextMenu.vue` 用的是 Reka 的零尺寸虚拟锚点，量尺寸、翻转、贴边内收
 * 都由它的 popper wrapper 做（外壳注释里写明了这件事）。原来这里自己按 `mw=150 / mh=90` 两个
 * **猜出来的菜单尺寸**向内收了一遍 —— 那是迁移到 Reka 之前的手算残留，和同文件里
 * `onConvContext`（直接把 x,y 传下去）不一致，而且菜单条目增减时那两个数就漂了
 * （漂了不报错，只是菜单弹开的落点偏离用户点的位置）。
 */
function onFriendContext(f: Friend, x: number, y: number) {
  // 「自己」不弹好友右键菜单：那些动作（删除好友/改备注）对自己无意义；
  // 看资料 = 直接点这一行（与好友一致）。
  if (f.device_id && f.device_id === app.device?.device_id) return;
  friendMenu.value = { x, y, friend: f };
  friendMenuPopup.claim();
}

/** 删除好友：保留聊天记录；对方仍出现在扫描列表，可重新添加。乐观移除，失败回滚。
 *
 *  ⚠️ 必须二次确认：右键菜单此前**单击即删**，而「删除聊天记录」和资料页的「删除好友」
 *  都有确认弹窗——同一类破坏性操作三种行为不一致，右键菜单那条最容易误触。
 *  这里刻意**不做"撤销"**：删除好友在后端不是可本地回滚的操作（对方可能已同步移除，
 *  重新建立关系要走一次好友申请），给一个假的"撤销"比不给更糟。 */
const pendingRemoveFriend = ref<Friend | null>(null);

function onAskDeleteFriend() {
  pendingRemoveFriend.value = friendMenu.value?.friend ?? null;
  closeFriendMenu();
}

async function confirmDeleteFriend() {
  const f = pendingRemoveFriend.value;
  pendingRemoveFriend.value = null;
  if (!f) return;
  try {
    await chat.removeFriend(f.device_id);
    app.toast(t("conv.toast.friendRemoved", { name: f.nickname }), "info");
  } catch (e) {
    app.toastError(e, t("common.deleteFail"));
  }
}

// ---------------- 删除聊天记录（仅本地，二次确认） ----------------
const pendingDelete = ref<Conversation | null>(null);
const historyPreview = ref<HistoryCleanupPreview | null>(null);
const cleanupResult = ref<HistoryCleanupResult | null>(null);
const cleanupError = ref("");
/**
 * 清理确认框的状态机：
 * previewing（核对范围）→ ready（确认）→ clearing（提交中，禁重复）→
 * done（仍有待回收附件，可重试回收）/ 自动关闭；preview-error / clear-error 保留弹窗可重试。
 * 范围一旦预览成功就冻结在 historyPreview（throughId/boundary），失败重试复用同一范围。
 */
type CleanupPhase = "idle" | "previewing" | "ready" | "clearing" | "done" | "preview-error" | "clear-error" | "reclaiming";
const cleanupPhase = ref<CleanupPhase>("idle");
let cleanupSeq = 0;

async function loadHistoryPreview() {
  const conv = pendingDelete.value;
  const seq = ++cleanupSeq;
  historyPreview.value = null;
  cleanupResult.value = null;
  cleanupError.value = "";
  if (!conv) {
    cleanupPhase.value = "idle";
    return;
  }
  cleanupPhase.value = "previewing";
  try {
    const preview = await api.previewHistoryCleanup(conv.id);
    if (seq !== cleanupSeq || pendingDelete.value !== conv) return;
    historyPreview.value = preview;
    cleanupPhase.value = "ready";
  } catch (error) {
    if (seq !== cleanupSeq || pendingDelete.value !== conv) return;
    cleanupPhase.value = "preview-error";
    cleanupError.value = t("conv.historyPreviewFail");
    app.toastError(error, cleanupError.value);
  }
}

watch(pendingDelete, (conv) => {
  if (conv) void loadHistoryPreview();
  else {
    cleanupSeq += 1;
    cleanupPhase.value = "idle";
    cleanupError.value = "";
    historyPreview.value = null;
    cleanupResult.value = null;
  }
});
const pendingDeleteIsSelf = computed(() =>
  isSelfConversation(pendingDelete.value, app.device?.device_id),
);
const cleanupBusy = computed(() => cleanupPhase.value === "clearing" || cleanupPhase.value === "reclaiming");
const cleanupConfirmLabel = computed(() => {
  if (cleanupPhase.value === "preview-error" || cleanupPhase.value === "clear-error") return t("common.retry");
  if (cleanupPhase.value === "done") return t("conv.historyRetryReclaim");
  return t("conv.clearLocal");
});
const cleanupCancelLabel = computed(() =>
  cleanupPhase.value === "done" || cleanupPhase.value === "clear-error" ? t("common.close") : t("common.cancel"),
);
const cleanupConfirmDisabled = computed(() => {
  if (cleanupPhase.value === "previewing" || cleanupPhase.value === "clearing" || cleanupPhase.value === "reclaiming") return true;
  if (cleanupPhase.value === "ready") return !historyPreview.value || historyPreview.value.count === 0;
  if (cleanupPhase.value === "done") return !cleanupResult.value || cleanupResult.value.pendingAttachments === 0;
  return false;
});
/** 保留原因只认后端稳定码；未知新码原样显示便于诊断，不静默吞掉。 */
function retainedReasonLabel(code: string): string {
  switch (code) {
    case "unmanaged": return t("conv.historyRetain.unmanaged");
    case "missing": return t("conv.historyRetain.missing");
    case "favorite": return t("conv.historyRetain.favorite");
    case "other_chat": return t("conv.historyRetain.other_chat");
    case "in_flight": return t("conv.historyRetain.in_flight");
    case "shared": return t("conv.historyRetain.shared");
    default: return code;
  }
}
const retainedReasonLabels = computed(() =>
  (historyPreview.value?.retainedReasons ?? []).map(retainedReasonLabel),
);

/** 清理完成/失败后刷新会话列表与当前会话消息缓存（旧消息不得留在界面/搜索预览里）。 */
async function refreshAfterHistoryCleanup(convId: string | undefined) {
  const jobs: Promise<unknown>[] = [chat.refreshConversations()];
  if (convId) jobs.push(chat.loadMessages(convId));
  await Promise.allSettled(jobs);
}

function historyDoneToast(result: HistoryCleanupResult): string {
  const parts = [t("conv.historyDone", { count: result.removed })];
  if (result.freedBytes > 0) parts.push(t("conv.historyFreed", { bytes: formatBytes(result.freedBytes) }));
  if (result.pendingAttachments > 0) parts.push(t("conv.historyPendingReclaim", { count: result.pendingAttachments }));
  return parts.join(t("common.sep.comma"));
}

/**
 * 真正的清理提交：只使用预览时冻结的 (throughId, boundary) 范围。
 * 提交中禁止重复触发（按钮/关闭/Esc 由 ConfirmDialog busy 锁住，这里再兜底）。
 * 失败保留同一范围供重试（后端按 through_id 幂等续跑，已删批次不会重删）。
 */
async function runHistoryCleanup() {
  const conv = pendingDelete.value;
  const range = historyPreview.value;
  if (!conv || !range || cleanupBusy.value) return;
  cleanupPhase.value = "clearing";
  cleanupError.value = "";
  try {
    const result = await api.clearLocalHistory(conv.id, range.throughId, range.boundary);
    if (pendingDelete.value !== conv) return;
    cleanupResult.value = { ...result };
    await refreshAfterHistoryCleanup(conv.id);
    if (cleanupResult.value.pendingAttachments > 0) {
      cleanupPhase.value = "done";
      app.toast(historyDoneToast(cleanupResult.value), "info");
    } else {
      app.toast(historyDoneToast(cleanupResult.value), "success");
      pendingDelete.value = null;
    }
  } catch (e) {
    if (pendingDelete.value !== conv) return;
    // 另一窗口/后台已把同一范围清掉或推进了边界：旧冻结范围已失效，必须重新预览让用户
    // 面对新范围再次确认（不能拿过期范围反复重试，也不能按当前时间偷偷扩大范围）。
    const detail = e instanceof Error ? e.message : String(e);
    if (detail.includes("STALE_HISTORY_PREVIEW")) {
      app.toastError(e, t("conv.historyPreviewFail"));
      void loadHistoryPreview();
      return;
    }
    cleanupPhase.value = "clear-error";
    cleanupError.value = t("conv.historyClearFail");
    app.toastError(e, cleanupError.value);
    // 中途失败可能已经删掉部分批次：仍刷新一次，界面显示真实剩余，重试复用同一冻结范围。
    void refreshAfterHistoryCleanup(conv.id);
  }
}

/** 待回收附件重试：调用 retry_file_reclaim；累计本次实际释放量，pending 归零才关闭。 */
async function retryHistoryReclaim() {
  const conv = pendingDelete.value;
  if (!conv || !cleanupResult.value || cleanupBusy.value || cleanupPhase.value !== "done") return;
  cleanupPhase.value = "reclaiming";
  cleanupError.value = "";
  try {
    const r = await api.retryFileReclaim();
    if (pendingDelete.value !== conv || !cleanupResult.value) return;
    cleanupResult.value = {
      ...cleanupResult.value,
      freedBytes: cleanupResult.value.freedBytes + r.freedBytes,
      pendingAttachments: r.pendingAttachments,
    };
    await refreshAfterHistoryCleanup(conv.id);
    if (cleanupResult.value.pendingAttachments > 0) {
      cleanupPhase.value = "done";
      app.toast(t("conv.historyPendingReclaim", { count: cleanupResult.value.pendingAttachments }), "info");
    } else {
      app.toast(historyDoneToast(cleanupResult.value), "success");
      pendingDelete.value = null;
    }
  } catch (e) {
    if (pendingDelete.value !== conv) return;
    cleanupPhase.value = "done";
    cleanupError.value = t("conv.historyReclaimFail");
    app.toastError(e, cleanupError.value);
  }
}

/** 确认按钮的多态入口：重试预览 / 重试清理 / 提交清理 / 重试回收。 */
async function onCleanupConfirm() {
  if (cleanupBusy.value) return;
  if (cleanupPhase.value === "preview-error") return loadHistoryPreview();
  if (cleanupPhase.value === "clear-error") return runHistoryCleanup();
  if (cleanupPhase.value === "done") return retryHistoryReclaim();
  if (cleanupPhase.value === "ready") return runHistoryCleanup();
}

/**
 * 会话行右键 / 长按 → 弹统一菜单（用户 2026-09-12 晚 #3：
 * 「取消叉叉，改为统一的右键删除操作」）。菜单里再点「删除」才进入二次确认 ——
 * 与微信一致：右键只是入口，破坏性动作仍要确认。
 */
const convMenuPopup = useExclusivePopup("conv-menu");
const convMenu = ref<{ x: number; y: number; conv: Conversation } | null>(null);

watch(convMenuPopup.isActive, (mine) => {
  if (!mine && convMenu.value) convMenu.value = null;
});

function onConvContext(conv: Conversation, x: number, y: number) {
  pendingDelete.value = null;
  convMenu.value = { x, y, conv };
  convMenuPopup.claim();
}

function closeConvMenu() {
  convMenuPopup.release();
  convMenu.value = null;
}

/** 菜单里的「删除」：关菜单 → 进二次确认（确认文案沿用既有弹窗）。 */
function onAskDeleteConvFromMenu() {
  const c = convMenu.value?.conv;
  closeConvMenu();
  if (!c) return;
  pendingDelete.value = c;
}

/** 菜单里的「置顶/取消置顶」：可直接执行（可逆、非破坏性，无需二次确认）。 */
async function onTogglePinConv() {
  const c = convMenu.value?.conv;
  closeConvMenu();
  if (!c) return;
  const next = !c.pinned;
  try {
    await chat.setConversationPinned(c.id, next);
  } catch (e) {
    app.toastError(e, next ? t("conv.pinFail") : t("conv.unpinFail"));
  }
}

async function onToggleDndConv() {
  const c = convMenu.value?.conv;
  closeConvMenu();
  if (!c?.id.startsWith("group:")) return;
  const groupId = c.id.slice("group:".length);
  const next = !app.groupDnd[groupId];
  try {
    const saved = await app.setGroupDnd(groupId, next);
    if (saved) app.toast(t(next ? "conv.dndOnToast" : "conv.dndOffToast"), "success");
  } catch (e) {
    app.toastError(e, t("conv.dndFail"));
  }
}

function closeFriendMenu() {
  friendMenuPopup.release();
  friendMenu.value = null;
}
useEventListener(document, "click", closeFriendMenu);
</script>

<template>
  <div ref="listRoot" class="flex h-full flex-col bg-[var(--gosslan-list)]">
    <!-- 列表头：桌面为「标题行 + 搜索行」（画板 DesktopChats v2.2），移动端为顶栏 + 搜索行。
         2026-11-06 对稿：此前桌面把标题与搜索合并成一条 52px、与右栏 ChatHeader 对齐成一条
         连续横线，结果画板里那条「消息 / 通讯录」标题整个缺失。按画板恢复两行后，左栏比右栏
         头部高；两栏之间仍由 `.list` 的右边框保持竖向连续分隔线。 -->
    <!-- 移动端一级页顶栏（画板 v2.2，52px）：本人头像 + 页面标题 + 新建。
         与标题栏/设置页共用 `SelfAvatar`；桌面端不走这一块（rail + 标题栏已有各自入口）。 -->
    <div
      v-if="app.isMobile"
      class="flex shrink-0 items-center gap-2.5 border-b border-[var(--gosslan-divider)] pl-3 pr-1.5"
      :style="{ height: 'var(--gosslan-mobile-header-h)' }"
    >
      <button
        type="button"
        class="relative flex h-9 w-9 shrink-0 items-center justify-center"
        :aria-label="t('nav.me.openSettings', { status: app.present ? t('nav.me.online') : t('nav.me.offline') })"
        @click="emit('open-profile')"
      >
        <SelfAvatar class="h-[30px] w-[30px] rounded-full" />
        <span
          class="absolute bottom-0 right-0 h-2.5 w-2.5 rounded-full shadow-[0_0_0_2px_var(--gosslan-list)]"
          :class="app.present ? 'bg-[var(--gosslan-success)]' : 'bg-[var(--gosslan-status-offline)]'"
        ></span>
      </button>
      <h1
        class="min-w-0 flex-1 truncate text-page font-semibold leading-[23px] text-[var(--gosslan-text)]"
        :title="view === 'chats' ? t('nav.chats') : t('nav.contacts')"
      >
        {{ view === "chats" ? t("nav.chats") : t("nav.contacts") }}
      </h1>
      <div class="relative flex shrink-0 items-center">
        <DropdownMenuRoot :open="plusOpen" :modal="false" @update:open="onPlusOpen">
          <DropdownMenuTrigger as-child>
            <button
              class="tap-safe flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-primary-active)] text-[var(--gosslan-on-primary)] transition hover:bg-[var(--gosslan-primary-hover)]"
              :title="t('conv.addTitle')" :aria-label="t('conv.addTitle')"
              @click.stop
            >
              <Icon name="plus" class="h-[19px] w-[19px]" />
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuPortal>
            <DropdownMenuContent align="end" :side-offset="0" :collision-padding="POPOVER_EDGE" class="surface-float gosslan-menu z-[80]">
              <DropdownMenuItem class="gosslan-menu-item" @select="emit('open-add-friend')">
                <Icon name="user-plus" />
                {{ t("common.addFriend") }}
              </DropdownMenuItem>
              <DropdownMenuItem class="gosslan-menu-item" @select="emit('open-group')">
                <Icon name="users-round" />
                {{ t("common.createGroup") }}
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenuPortal>
        </DropdownMenuRoot>
      </div>
    </div>

    <!-- 桌面列表头（画板 DesktopChats v2.2）：50px 标题行（17px 标题 + 32px 新建按钮）
         + 42px 搜索行。此前这里把标题和搜索合并成一条 52px，和右栏 ChatHeader 对齐成一条
         连续分隔线；但画板的左栏就是**两行**（标题行和搜索行分开），标题「消息」不能省。
         左栏因此比右栏头部高，两栏的分隔线仍是竖向连续的一条（`.list` 右边框）。 -->
    <div
      v-if="!app.isMobile"
      class="flex h-[var(--gosslan-list-title-h)] shrink-0 items-center pl-4 pr-3.5"
    >
      <h2
        class="min-w-0 flex-1 truncate text-heading font-semibold leading-[22px] text-[var(--gosslan-text)]"
        :title="view === 'chats' ? t('nav.chats') : t('nav.contacts')"
      >
        {{ view === "chats" ? t("nav.chats") : t("nav.contacts") }}
      </h2>
      <div class="relative flex shrink-0 items-center">
        <!-- 微信式：单个加号，点开下拉（添加好友 / 创建群聊）。
             开关/键盘/点外部由 Reka DropdownMenu 承担；互斥仍走全局 plusPopup。 -->
        <DropdownMenuRoot :open="plusOpen" :modal="false" @update:open="onPlusOpen">
          <DropdownMenuTrigger as-child>
            <!-- 画板：新建入口是主题色实底方块（32×32），不再是灰色图标。 -->
            <button
              class="tap-safe flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-primary-active)] text-[var(--gosslan-on-primary)] transition hover:bg-[var(--gosslan-primary-hover)]"
              :title="t('conv.addTitle')" :aria-label="t('conv.addTitle')"
              @click.stop
            >
              <Icon name="plus" class="h-[19px] w-[19px]" />
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuPortal>
            <!-- 右上角「+」下拉（用户 2026-09-12 晚 #9：「消息页右上角加号的弹出的下拉弹窗，
                 参考微信这边只是暗色模式；亮色就是配色的话，按现有的配色，但是样式参考微信」）
                 ⇒ 结构与外观统一走 `.gosslan-menu*`（与右键菜单同一套）。 -->
            <DropdownMenuContent
              align="end"
              :side-offset="0"
              :collision-padding="POPOVER_EDGE"
              class="surface-float gosslan-menu z-[80]"
            >
              <DropdownMenuItem class="gosslan-menu-item" @select="emit('open-add-friend')">
                <Icon name="user-plus" />
                {{ t("common.addFriend") }}
              </DropdownMenuItem>
              <DropdownMenuItem class="gosslan-menu-item" @select="emit('open-group')">
                <Icon name="users-round" />
                {{ t("common.createGroup") }}
              </DropdownMenuItem>
              <!-- 「和自己聊天」入口已从 + 菜单移除（用户 2026-09-17）：通讯录里已有「自己」
                   （与好友同一条渲染路径、点击看自己的资料页），两个入口重复了。 -->
            </DropdownMenuContent>
          </DropdownMenuPortal>
        </DropdownMenuRoot>
      </div>
    </div>

    <!-- 搜索行（桌面 42px：搜索壳 36px + 4px 下留白，画板 searchWrap `0 12px 4px`）。
         搜索壳高度按既有判据固定 h-9（36px），画板标注 34px —— 差 2px 是判据妥协，
         不为这 2px 去动 composerInteraction.test.ts 的 36/40 白名单。

         ⚠️ 通讯录视图下这里挂一个 **Popover 下拉**（用户 2026-11-20）：
         「通讯录界面的搜索…应该是优先只搜索通讯录里面的人名的过滤，
           它应该就是一个下拉，不应该回车弹窗。」
         ⇒ 结果只出现在下拉里，**列表本体不被替换**（下方浏览态保持分组）。
         「消息」视图下 Popover 不开（那边是回车 → 搜索结果页的语义）。 -->
    <div
      class="flex shrink-0 items-center px-3"
      :class="app.isMobile ? 'py-1.5' : 'h-10 pb-1'"
    >
      <PopoverRoot
        v-model:open="contactDropOpen"
        :modal="false"
      >
        <!-- 搜索框底色必须用 --gosslan-field 而不是 panel：
             暗色下 panel(#1e293b) 与本栏 list(#1e293b) 是同一个值，输入框会"消失"；
             field 在两套主题里都与所在栏拉开一档。 -->
        <PopoverAnchor as-child>
          <div data-search-anchor class="flex min-w-0 flex-1" :style="{ minHeight: 'var(--gosslan-search-h)' }">
            <SearchField
              ref="searchField"
              v-model="keyword"
              class="flex-1"
              :maxlength="MAX_SEARCH_KEYWORD_CHARS"
              :placeholder="
                view === 'chats'
                  ? app.isMobile ? t('conv.searchLong') : t('common.search')
                  : t('common.searchContacts')
              "
              :aria-label="
                view === 'chats'
                  ? app.isMobile ? t('conv.searchLong') : t('common.search')
                  : t('common.searchContacts')
              "
              @enter="onSearchEnter"
              @navigate="onSearchNavigate"
              @escape="onSearchEscape"
              @clear="clearSearchInput"
              @focus="onSearchFocus"
            />
          </div>
        </PopoverAnchor>
        <PopoverPortal>
          <PopoverContent
            data-contact-drop
            side="bottom"
            align="start"
            :side-offset="4"
            :collision-padding="POPOVER_EDGE"
            class="gosslan-menu surface-float z-[70] w-[min(20rem,var(--reka-popper-available-width))] p-1"
            @open-auto-focus.prevent
            @interact-outside="onDropInteractOutside"
          >
            <template v-if="view === 'contacts'">
              <button
                v-for="(h, hi) in contactHits"
                :key="`${h.kind}-${h.deviceId}-${hi}`"
                type="button"
                :data-contact-hit="hi"
                :aria-label="h.sub ? `${h.name} · ${h.sub}` : h.name"
                class="flex w-full items-center gap-2.5 rounded-[var(--gosslan-radius-xs)] px-2 py-1.5 text-left transition"
                :class="hi === contactActiveIdx
                  ? 'gosslan-row-selected'
                  : 'hover:bg-[var(--gosslan-list-hover)]'"
                @click="openContactHit(hi)"
              >
                <AvatarBox :id="h.deviceId" :src="null" class="h-7 w-7" />
                <span class="min-w-0 flex-1">
                  <span class="block truncate text-body" :class="'text-[var(--gosslan-text)]'" :title="h.name"><HighlightText :text="h.name" :keyword="query" /></span>
                  <span
                    v-if="h.sub"
                    class="flex items-center gap-1 truncate text-caption"
                    :class="'text-[var(--gosslan-text-2)]'"
                    :title="h.sub"
                  >
                    <Icon v-if="h.kind === 'member'" name="users" class="h-3 w-3 shrink-0" aria-hidden="true" />
                    <span class="min-w-0 truncate" :title="h.sub"><HighlightText :text="h.sub" :keyword="query" /></span>
                  </span>
                </span>
              </button>
              <p
                v-if="!contactHits.length"
                class="px-2 py-2 text-center text-caption text-[var(--gosslan-text-2)]"
              >{{ t("conv.noMatchContact") }}</p>
            </template>
            <template v-else>
              <template v-if="!keyword.trim() && recentSearches.length">
                <div class="flex items-center justify-between gap-2 px-2 pb-1 text-caption text-[var(--gosslan-text-2)]">
                  <span>{{ t("search.recent") }}</span>
                  <button
                    type="button"
                    class="rounded-[var(--gosslan-radius-xs)] px-1 text-caption text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]"
                    @click="clearRecentSearches"
                  >{{ t("search.clearHistory") }}</button>
                </div>
                <div v-for="(kw, ri) in recentSearches" :key="kw" class="flex items-center gap-1">
                  <button
                    type="button"
                    data-recent-hit
                    class="flex min-w-0 flex-1 items-center gap-2 rounded-[var(--gosslan-radius-xs)] px-2 py-1.5 text-left transition"
                    :class="chatActiveIdx === ri ? 'gosslan-row-selected' : 'hover:bg-[var(--gosslan-list-hover)]'"
                    @click="activateChatDropRow(ri)"
                  >
                    <Icon name="clock" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)]" aria-hidden="true" />
                    <span class="min-w-0 flex-1 truncate text-body text-[var(--gosslan-text)]" :title="kw">{{ kw }}</span>
                  </button>
                  <button
                    type="button"
                    class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-full text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
                    :title="t('search.removeRecent')"
                    :aria-label="t('search.removeRecent')"
                    @click="removeRecentSearch(kw)"
                  >
                    <Icon name="x" class="h-3 w-3" aria-hidden="true" />
                  </button>
                </div>
              </template>
              <template v-else-if="keyword.trim()">
                <button
                  v-for="(s, si) in chatSuggestions"
                  :key="s.key"
                  type="button"
                  data-suggest-hit
                  :aria-label="s.label"
                  class="flex w-full items-center gap-2.5 rounded-[var(--gosslan-radius-xs)] px-2 py-1.5 text-left transition"
                  :class="chatActiveIdx === si ? 'gosslan-row-selected' : 'hover:bg-[var(--gosslan-list-hover)]'"
                  @click="activateChatDropRow(si)"
                >
                  <Icon name="search" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)]" aria-hidden="true" />
                  <span class="min-w-0 flex-1">
                    <span class="block truncate text-body text-[var(--gosslan-text)]" :title="s.label"><HighlightText :text="s.label" :keyword="query" /></span>
                    <span v-if="s.sub" class="block truncate text-caption text-[var(--gosslan-text-2)]" :title="s.sub"><HighlightText :text="s.sub" :keyword="query" /></span>
                  </span>
                </button>
                <button
                  type="button"
                  data-search-all
                  class="mt-0.5 flex w-full items-center gap-2 rounded-[var(--gosslan-radius-xs)] px-2 py-2 text-left text-caption text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]"
                  @click="openSearchPage()"
                >
                  <Icon name="search" class="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                  {{ keyword.trim() || query.trim()
                    ? t("search.searchFor", { kw: (keyword.trim() || query.trim()) })
                    : t("search.searchAll") }}
                </button>
              </template>
            </template>
          </PopoverContent>
        </PopoverPortal>
      </PopoverRoot>
    </div>

    <!-- 底部内边距：移动端底部导航是 `fixed bottom-0`，不给列表留位就会永久盖住最后一行，
         而且滚到底也露不出来（聊天区早有同样的补偿，这里此前漏了）。
         键盘弹出时导航收起，补偿随之换成键盘补量（由外层容器负责）。
         ⚠️ 条高读 `--gosslan-mobile-tabbar-h`（家 = `src/style.css`），与 `ResponsiveLayout` 主内容区
         那份占位同源 —— 这里再抄一个字面量，改一处就会让另一处的最后一行被压住（判据 ㊻）。 -->
    <OverlayScroll
      class="flex-1 select-none"
      :class="[
        viewFadeClass,
        app.isMobile && !app.keyboardOpen ? 'pb-[calc(var(--gosslan-mobile-tabbar-h)+var(--gosslan-inset-bottom))]' : '',
      ]"
    >
      <template v-if="view === 'chats'">
        <!-- 删除会话/好友时行淡出并让下方行平滑补位（规范：删除要有出场）。
             容器只是块级包裹，不参与形态；reduced-motion 下立即移除，状态仍然可见。 -->
        <TransitionGroup name="list-row" tag="div">
          <ConversationListItem
            v-for="c in listConversations"
            :key="c.id"
            v-memo="[c.last_ts, c.last_msg, c.unread, c.avatar, c.name, chat.activeConv === c.id, isOnline(c.id), chat.friends.length, chat.groups.length, dropRowId === c.id, currentLocale()]"
            :conv="c"
            :active="chat.activeConv === c.id"
            :online="isOnline(c.id)"
            :drop-active="dropRowId === c.id"
            @open="openConv"
            @context="onConvContext"
          />
        </TransitionGroup>
        <!-- 空态（用户需求 #7）：「兜底的界面，也不一定是要加好友。如果有好友的情况下，
             就会有一个『发起聊天』，然后去选好友。如果一个好友都没有的话，就是发现好友。」
             ⇒ 有好友时主行动 = 发起聊天（切到通讯录选人），另有次行动 = 发现好友；
                一个好友都没有时主行动 = 发现好友（去搜索添加）。
             搜索无结果时不给这些（那是"换个词"的场景，不是"没人"）。 -->
        <!-- 移动端首启空态（画板 MobileEmpty）：整屏，品牌底盘 + 说明 + 主/次动作 + 发现设备卡 + 三条特性。 -->
        <div
          v-if="app.isMobile && listConversations.length === 0 && !query.trim()"
          class="flex flex-1 flex-col items-center justify-center px-9 pb-10 text-center"
        >
          <div
            data-orb
            class="mb-4 flex h-[68px] w-[68px] items-center justify-center rounded-[var(--gosslan-radius-xl)] bg-[var(--gosslan-panel)] shadow-[inset_0_0_0_1px_var(--gosslan-border)]"
          >
            <!-- 标记位图自带方形蓝底，按同心圆角削角（68−56 每边 6，16−6=10）。 -->
            <img
              data-orb-mark="56"
              :src="appMark"
              class="h-14 w-14 rounded-[var(--gosslan-radius-orb-mark-56)]"
              alt=""
              aria-hidden="true"
              draggable="false"
            />
          </div>
          <h2 class="text-title-lg font-semibold leading-[26px] text-[var(--gosslan-text)]">{{ t("conv.noConversation") }}</h2>
          <p class="mt-2 text-fine leading-[19px] text-[var(--gosslan-text-2)]">
            {{ t("conv.mobileEmptyHint") }}<br />
            <b class="font-medium text-[var(--gosslan-text)]">{{ t("layout.emptySubtitle") }}</b>
          </p>
          <div class="mt-5 w-full max-w-[300px]">
            <PrimaryBtn v-if="chat.friends.length" size="large" class="w-full" @click="emit('update:view', 'contacts')">
              {{ t("conv.startChat") }}
            </PrimaryBtn>
            <PrimaryBtn v-else size="large" class="w-full" @click="emit('open-add-friend')">
              <Icon name="plus" class="h-4 w-4" />
              {{ t("common.addFriend") }}
            </PrimaryBtn>
            <button
              type="button"
              class="mt-1 h-9 w-full text-small font-medium text-[var(--gosslan-accent-ink)]"
              @click="emit('open-group')"
            >
              {{ t("common.createGroup") }}
            </button>
          </div>
          <div
            class="mt-4 flex w-full max-w-[300px] items-center gap-2.5 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-panel)] px-3 py-2.5 text-left shadow-[inset_0_0_0_1px_var(--gosslan-border)]"
          >
            <span
              class="flex h-[30px] w-[30px] shrink-0 items-center justify-center rounded-full bg-[color-mix(in_srgb,var(--gosslan-success)_14%,transparent)] text-[var(--gosslan-success)]"
            >
              <Icon name="radar" class="h-4 w-4" />
            </span>
            <span class="min-w-0 flex-1">
              <span class="block truncate text-small font-medium text-[var(--gosslan-text)]" :title="t('conv.discovering')">{{ t("conv.discovering") }}</span>
              <span class="mt-0.5 flex items-center gap-1 text-caption text-[var(--gosslan-text-2)]">
                <span class="h-1 w-1 rounded-full bg-[var(--gosslan-success)]" aria-hidden="true"></span>
                {{ t("layout.chipDevices", { n: chat.peers.length }) }}
              </span>
            </span>
          </div>
          <div class="mt-5 flex items-center gap-2.5 text-caption text-[var(--gosslan-text-2)]">
            <span>{{ t("layout.chipPureP2p") }}</span>
            <span class="h-2 w-px bg-[var(--gosslan-border)]" aria-hidden="true"></span>
            <span>{{ t("layout.chipE2ee") }}</span>
            <span class="h-2 w-px bg-[var(--gosslan-border)]" aria-hidden="true"></span>
            <span>{{ t("layout.chipServerless") }}</span>
          </div>
        </div>

        <StateBlock
          v-if="listConversations.length === 0 && !(app.isMobile && !query.trim())"
          kind="empty"
          :title="t('conv.noConversation')"
        >
          <!-- 空态下一步（用户 2026-09-12 晚）：**有好友 → 发起聊天**；**一个好友都没有 →
               只有「添加好友」**（原先还并列一个「发现好友」，与本条冲突，已去掉）。
               两个入口都带一句说明文字：空态只陈述"没有会话"会让人不知所措。 -->
          <!-- C3（2026-11-06 裁决）：左栏与中央是同一套 CTA 规格，只是容器不同：
               左栏 narrow 用 PrimaryBtn size=xs，中央用 size=large；文案与层级一致，入口一个不删。 -->
          <template v-if="!query.trim()">
            <PrimaryBtn v-if="chat.friends.length" size="xs" @click="emit('update:view', 'contacts')">
              {{ t("conv.startChat") }}
            </PrimaryBtn>
            <PrimaryBtn v-else size="xs" @click="emit('open-add-friend')">
              {{ t("common.addFriend") }}
            </PrimaryBtn>
            <!-- 好友读取失败时这里不再复述同一句诊断：中央空态已经讲一次（同屏一个状态只出现一次）。 -->
            <span v-if="!chat.friendsError" class="max-w-[220px] text-caption leading-relaxed">
              {{
                chat.friends.length
                  ? t("conv.emptyHintHasFriends")
                  : t("conv.emptyHintNoFriends")
              }}
            </span>
          </template>
        </StateBlock>
      </template>

      <template v-else>
        <!-- 通讯录固定首项：新的朋友（好友申请入口，微信式），点击在右侧打开申请页 -->
        <button
          class="flex h-[56px] w-full cursor-pointer items-center gap-3 px-3 transition-colors"
          :class="props.requestsActive ? 'gosslan-row-selected' : 'hover:bg-[var(--gosslan-list-hover)]'"
          @click="emit('open-requests')"
        >
          <span class="relative shrink-0">
            <span class="flex h-10 w-10 items-center justify-center rounded-[var(--gosslan-avatar-radius)] bg-[var(--gosslan-primary-active)] text-[var(--gosslan-on-primary)]">
              <Icon name="user-plus" class="h-5 w-5" />
            </span>
            <UnreadBadge
              v-if="chat.pendingRequests.length"
              :count="chat.pendingRequests.length"
              class="absolute -right-1 -top-1"
            />
          </span>
          <span class="min-w-0 flex-1 text-left">
            <span class="block truncate text-body leading-5" :class="'text-[var(--gosslan-text)]'" :title="t('conv.newFriends')">{{ t("conv.newFriends") }}</span>
            <span class="block truncate text-meta leading-5" :class="'text-[var(--gosslan-text-2)]'" :title="chat.pendingRequests.length ? t('conv.pendingRequests', { n: chat.pendingRequests.length }) : t('friend.request.empty')">
              {{ chat.pendingRequests.length ? t("conv.pendingRequests", { n: chat.pendingRequests.length }) : t("friend.request.empty") }}
            </span>
          </span>
        </button>
        <!-- 机器人（用户 2026-11-17）：通讯录里单列一组，常亮头像 + 专属标记；点击开会话。 -->
        <template v-if="!query.trim() && botContacts.length">
          <div class="gosslan-sticky-veil sticky top-0 z-10 px-3 py-1 text-caption font-medium text-[var(--gosslan-text-2)]">
            {{ t("bot.contactSection") }}
          </div>
          <!-- 整行 = 开会话；头像单独一个按钮 = 看详情（用户 2026-11-18）；
               右键/长按 = 删除机器人（与会话、好友同一套二次确认）。 -->
          <div
            v-for="b in botContacts"
            :key="b.botId"
            class="flex h-[56px] w-full cursor-pointer items-center gap-3 px-3 transition-colors"
            :class="chat.activeConv === `bot:${b.botId}` ? 'gosslan-row-selected' : 'hover:bg-[var(--gosslan-list-hover)]'"
            role="button"
            tabindex="0"
            :aria-label="b.name"
            @click="openBotContact(b)"
            @keydown.enter.prevent="openBotContact(b)"
            @keydown.space.prevent="openBotContact(b)"
            @contextmenu.prevent="onBotContext(b, $event)"
          >
            <button
              type="button"
              class="tap-safe relative shrink-0 rounded-[var(--gosslan-avatar-radius)] focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-primary"
              :aria-label="t('bot.openDetail', { name: b.name })"
              @click.stop="openBotDetail(b)"
            >
              <AvatarBox
                class="h-10 w-10 ring-2 ring-[var(--gosslan-primary)]"
                :id="`bot:${b.botId}`"
                :src="b.avatar"
              />
              <span
                class="pointer-events-none absolute -bottom-0.5 -right-0.5 flex h-4 w-4 items-center justify-center rounded-full border-2 border-[var(--gosslan-list)] bg-[var(--gosslan-primary-active)] text-micro leading-none text-[var(--gosslan-on-primary)]"
                :title="t('bot.listBadge')"
                aria-hidden="true"
              >{{ t("bot.badgeShort") }}</span>
            </button>
            <span class="min-w-0 flex-1 text-left">
              <span class="block truncate text-body leading-5" :class="'text-[var(--gosslan-text)]'" :title="b.name">{{ b.name }}</span>
              <span class="block truncate text-meta leading-5" :class="'text-[var(--gosslan-text-2)]'" :title="t('bot.listBadge')">{{ t("bot.listBadge") }}</span>
            </span>
          </div>
        </template>
        <!-- 自己（用户 2026-09-17）：不再做成钉在「新的朋友」下面的特殊行 ——
             它作为一条**伪好友**进 `filteredFriends` / `friendGroups`，与好友同一套
             渲染/排序/搜索/点击看资料的路径（见脚本里的 `selfFriend`）。 -->
        <!-- 浏览：按首字母分组，组头 + 小头像行。
             2026-11-20：搜索**不再**替换这个列表 —— 结果在搜索框下方的下拉里，
             列表本体保持浏览态（用户的滚动位置与分组上下文都不被换掉）。 -->
        <template v-if="friendGroups.length">
          <template v-for="g in friendGroups" :key="g.letter">
            <div
              class="gosslan-sticky-veil sticky top-0 z-10 px-3 py-1 text-caption font-medium text-[var(--gosslan-text-2)]"
            >
              {{ g.letter }}
            </div>
            <FriendListItem
              v-for="f in g.items"
              :key="f.device_id"
              v-memo="[f.nickname, f.avatar, f.online, linkOf(f.device_id), props.activeFriendId === f.device_id]"
              :friend="f"
              :link="linkOf(f.device_id)"
              :is-self="isSelfRow(f.device_id)"
              :active="props.activeFriendId === f.device_id"
              compact
              @open="openFriend"
              @context="onFriendContext"
            />
          </template>
        </template>
        <!-- A 档（INV-P36）：读失败与"真的没有好友"是两个值。成功过就以数据为准，
             只有"一次都没读到 + 有失败记录"才画错误档（同 `todoRowsLoadState` 的三态口径）。 -->
        <StateBlock
          v-if="friendsLoadFailed"
          kind="error"
          :title="t('conv.contactsLoadFailed')"
          :detail="t('conv.contactsLoadFailedHint')"
          :retry-label="t('common.retry')"
          @retry="chat.refreshFriends()"
        />
        <StateBlock
          v-else-if="allFriends.length === 0"
          kind="empty"
          :title="t('conv.noFriends')"
        >
          <PrimaryBtn size="xs" @click="emit('open-add-friend')">
            {{ t("common.addFriend") }}
          </PrimaryBtn>
        </StateBlock>
      </template>
    </OverlayScroll>

    <!-- 页脚任务入口（用户 2026-10-25：药丸总挡界面，入口收进列表页脚）。
         放在滚动容器**之外**（不随列表滚走），只在会话/联系人列表这一栏出现。
         移动端 TabBar 是 `fixed bottom-0`，页脚必须整体上抬到它之上，否则会被盖住。 -->
    <div
      class="conv-footer-safe shrink-0 select-none border-t border-[var(--gosslan-divider)] text-caption text-[var(--gosslan-text-2)]"
    >
      <!-- 页脚 = 任务入口 + 右端版本号（用户 2026-11-07 决策：主界面要能一瞟看到当前版本，
           桌面与移动共用这一个落点；「关于」里那份保留）。
           ⚠️ 版本号必须是**纯展示**：`pointer-events-none` ⇒ 不吃点击，也绝不包成「关于」的入口。
           2026-12-17 重做：两个入口收成同规格圆角胶囊按钮（内缩于行内，hover 边界完整不贴边）；
           标题 + 计数是紧邻的一组（计数是小圆角气泡，不再用孤立的「·」拉开距离）；
           侧栏缩窄时按容器宽度优先收字（只留图标 + 计数，tooltip/aria 仍完整），不横向溢出。 -->
      <div class="conv-footer-row flex min-w-0 items-center gap-1 px-1.5 py-0.5">
        <!-- 跨群「我的任务」（ADR-0026 S2）：与「任务中心（传输队列）」并列的页脚入口。
             移动端 TabBar 固定 4 项，所以入口放这里 + 「我的」页菜单；徽标与面板读同一份投影。 -->
        <button
          v-if="app.taskRedesignEnabled"
          type="button"
          data-my-tasks-entry
          class="gosslan-footer-btn tap-safe flex h-[42px] min-w-0 items-center gap-1.5 rounded-[var(--gosslan-radius-md)] px-2 text-left transition hover:bg-[var(--gosslan-list-hover)] hover:text-[var(--gosslan-text)]"
          :aria-label="chat.myTaskBadge > 0 ? t('todo.myTasks.badge', { n: chat.myTaskBadge }) : t('todo.myTasks.entry')"
          :title="chat.myTaskBadge > 0 ? t('todo.myTasks.badge', { n: chat.myTaskBadge }) : t('todo.myTasks.entry')"
          @click="app.openMyTasks()"
        >
          <Icon name="list-todo" class="h-4 w-4 shrink-0" />
          <span class="footer-label min-w-0 truncate font-medium" :title="t('todo.myTasks.entry')">{{ t("todo.myTasks.entry") }}</span>
          <span
            v-if="chat.myTaskBadge > 0"
            data-my-task-count
            class="inline-flex h-5 min-w-5 shrink-0 items-center justify-center rounded-full bg-[var(--gosslan-hover)] px-1.5 text-caption font-semibold tabular-nums text-[var(--gosslan-text)]"
          >
            {{ chat.myTaskBadge }}
          </span>
        </button>
        <button
          type="button"
          data-task-entry
          class="gosslan-footer-btn tap-safe flex h-[42px] min-w-0 items-center gap-1.5 rounded-[var(--gosslan-radius-md)] px-2 text-left transition hover:bg-[var(--gosslan-list-hover)] hover:text-[var(--gosslan-text)] desktop:px-2.5"
          :aria-label="taskCount > 0 ? t('task.open', { n: taskCount }) : t('task.title')"
          :title="taskCount > 0 ? t('task.open', { n: taskCount }) : t('task.title')"
          @click="app.openTaskCenter()"
        >
          <Icon name="arrow-right-left" class="h-4 w-4 shrink-0" />
          <span class="footer-label min-w-0 truncate font-medium" :title="t('task.center')">{{ t("task.center") }}</span>
          <!-- 数字上限见 utils/queueCount.ts：999 本身照常显示，1000 起 `999+`，
               否则四位数会把整行撑开、把「任务中心」挤窄。 -->
          <span
            v-if="taskCount > 0"
            data-task-count
            class="inline-flex h-5 min-w-5 shrink-0 items-center justify-center rounded-full bg-[var(--gosslan-hover)] px-1.5 text-caption font-semibold tabular-nums text-[var(--gosslan-text)]"
          >
            {{ taskCountLabel }}
          </span>
        </button>
        <!-- 中间留白把版本号推到右端；两个入口不再抢 flex-1，hover 背景只包住自己的内容。 -->
        <span class="min-w-0 flex-1" aria-hidden="true"></span>
        <!-- 版本号：11px 最小一档 + 第二档灰（`--gosslan-text-3` 从来没定义过，见
             docs/architecture/refactor-5.0-report.md；要更浅就得新造色档并过对比度账）。
             数据源只有 package.json 一处（与「关于」同一个 import），判据见 appVersion.test.ts。
             四周对称内边距（`p-2`）—— 之前只有右侧 `pr-3`，看起来像单边留白（用户 2026-11-08）；
             与 hover 区之间的 8px 由行上的 `gap-2` 提供，不并进内边距。
             宽度按最长形态（`v` + 三段三位数，共 12ch）+ 左右内边距（1rem）预留：
             `tabular-nums` 下每位等宽，短版本也不会让右边的 hover 区跟着变宽；
             `min-w` 是**下限**不是定宽 ⇒ 容器变宽 / 版本号变长时这块只会变宽、右对齐不变；
             `shrink-0` + `whitespace-nowrap` 保证它永不被压缩、永不换行（用户 2026-11-08）。 -->
        <span
          data-app-version
          class="pointer-events-none min-w-[calc(12ch+1rem)] shrink-0 select-none whitespace-nowrap p-2 text-right text-caption tabular-nums text-[var(--gosslan-text-2)] opacity-70"
          aria-hidden="true"
        >{{ appVersion }}</span>
      </div>
    </div>


    <ConversationContextMenu
      v-if="convMenu"
      :x="convMenu.x"
      :y="convMenu.y"
      :pinned="convMenu.conv.pinned"
      :group-id="convMenu.conv.id.startsWith('group:') ? convMenu.conv.id.slice('group:'.length) : null"
      :dnd="convMenu.conv.id.startsWith('group:') ? !!app.groupDnd[convMenu.conv.id.slice('group:'.length)] : false"
      :self-chat="isSelfConversation({ id: convMenu.conv.id }, app.device?.device_id)"
      @close="closeConvMenu"
      @toggle-pin="onTogglePinConv"
      @toggle-dnd="onToggleDndConv"
      @delete="onAskDeleteConvFromMenu"
    />

    <BotContactMenu
      v-if="botMenu"
      :x="botMenu.x"
      :y="botMenu.y"
      @close="botMenu = null"
      @delete="onAskRemoveBot"
    />

    <BotDetailModal
      :open="botDetailOpen"
      :bot="botDetail"
      @close="botDetailOpen = false"
      @changed="(v) => { botDetail = v; }"
      @deleted="onBotDeletedFromDetail"
    />

    <!-- 二次确认：删除机器人（服务端撤销 + 删会话，链接立即失效） -->
    <ConfirmDialog
      :open="pendingRemoveBot !== null"
      :title="t('bot.contact.deleteTitle')"
      :confirm-label="t('common.delete')"
      @cancel="pendingRemoveBot = null"
      @confirm="confirmRemoveBot"
    >
      <p class="text-body text-[var(--gosslan-text)]">
        {{ t("bot.contact.deleteBody", { name: pendingRemoveBot?.name ?? "" }) }}
      </p>
      <ul class="space-y-1 text-meta text-[var(--gosslan-text-2)]">
        <li>· {{ t("bot.contact.deleteItem1") }}</li>
        <li>· {{ t("bot.contact.deleteItem2") }}</li>
      </ul>
    </ConfirmDialog>

    <FriendContextMenu
      v-if="friendMenu"
      :x="friendMenu.x"
      :y="friendMenu.y"
      @chat="startChatWithFriend"
      @profile="openFriendProfileFromMenu"
      @close="closeFriendMenu"
      @confirm="onAskDeleteFriend"
    />

    <!-- 二次确认：删除好友（保留聊天记录，可重新添加） -->
    <ConfirmDialog
      :open="pendingRemoveFriend !== null"
      :title="t('common.deleteFriend')"
      :confirm-label="t('common.deleteFriend')"
      @cancel="pendingRemoveFriend = null"
      @confirm="confirmDeleteFriend"
    >
      <p class="text-body text-[var(--gosslan-text)]">
        {{ t("conv.removeFriend.bodyPrefix") }}<span class="font-medium text-[var(--gosslan-danger-ink)]">{{ pendingRemoveFriend?.nickname }}</span>{{ t("conv.removeFriend.bodySuffix") }}
      </p>
      <ul class="space-y-1 text-meta text-[var(--gosslan-text-2)]">
        <li>· {{ t("conv.removeFriend.item1") }}</li>
        <li>· {{ t("conv.removeFriend.item2") }}</li>
        <li>· {{ t("conv.removeFriend.item3") }}</li>
      </ul>
    </ConfirmDialog>

    <!-- 二次确认：清空聊天记录（仅本地清理，不影响对方）；范围在预览时冻结 -->
    <ConfirmDialog
      :open="pendingDelete !== null"
      :title="t('conv.delete')"
      :confirm-label="cleanupConfirmLabel"
      :cancel-label="cleanupCancelLabel"
      :danger="cleanupPhase !== 'done'"
      :confirm-disabled="cleanupConfirmDisabled"
      :busy="cleanupBusy"
      @cancel="pendingDelete = null"
      @confirm="onCleanupConfirm"
    >
      <p class="text-body text-[var(--gosslan-text)]">
        <template v-if="pendingDeleteIsSelf">{{ t("conv.deleteSelf.body") }}</template>
        <template v-else>{{ t("conv.delete.bodyPrefix") }}<span class="font-medium text-[var(--gosslan-danger-ink)]">{{ pendingDelete?.name }}</span>{{ t("conv.delete.bodySuffix") }}</template>
      </p>
      <p v-if="cleanupPhase === 'previewing'" class="text-meta text-[var(--gosslan-text-2)]" role="status">
        {{ t("conv.historyPending") }}
      </p>
      <template v-else-if="historyPreview">
        <p class="text-meta text-[var(--gosslan-text-2)]">
          {{ t("conv.historyRange", { count: historyPreview.count, files: historyPreview.attachments }) }}
        </p>
        <p class="text-meta text-[var(--gosslan-text-2)]" data-history-reclaim>
          {{ t("conv.historyReclaim", { bytes: formatBytes(historyPreview.reclaimableBytes) }) }}
        </p>
        <template v-if="historyPreview.retainedAttachments > 0 || retainedReasonLabels.length">
          <p class="text-meta text-[var(--gosslan-text-2)]" data-history-retained>
            {{ t("conv.historyRetained", { count: historyPreview.retainedAttachments }) }}
          </p>
          <ul v-if="retainedReasonLabels.length" class="space-y-1 text-meta text-[var(--gosslan-text-2)]">
            <li v-for="(reason, i) in retainedReasonLabels" :key="`${i}-${reason}`">· {{ reason }}</li>
          </ul>
        </template>
      </template>
      <p v-if="cleanupBusy" class="text-meta text-[var(--gosslan-text-2)]" role="status">
        {{ t("conv.historyBusy") }}
      </p>
      <p v-if="cleanupError" class="break-words text-meta text-[var(--gosslan-danger-ink)]" role="alert">
        {{ cleanupError }}
      </p>
      <div
        v-if="cleanupResult"
        class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-hover)] px-3 py-2 text-meta text-[var(--gosslan-text)]"
        data-history-result
      >
        <p>{{ t("conv.historyDone", { count: cleanupResult.removed }) }}</p>
        <p>{{ t("conv.historyFreed", { bytes: formatBytes(cleanupResult.freedBytes) }) }}</p>
        <p v-if="cleanupResult.pendingAttachments > 0" class="text-[var(--gosslan-warning-text-ink)]">
          {{ t("conv.historyPendingReclaim", { count: cleanupResult.pendingAttachments }) }}
        </p>
      </div>
      <ul v-if="!cleanupResult && cleanupPhase !== 'clear-error'" class="space-y-1 text-meta text-[var(--gosslan-text-2)]">
        <template v-if="!pendingDeleteIsSelf">
          <li>· {{ t("conv.delete.item1") }}</li>
          <li>· {{ t("conv.delete.item2") }}</li>
        </template>
        <li>· {{ t("conv.delete.item3") }}</li>
      </ul>
    </ConfirmDialog>
  

    <!-- 拖拽发送的二次确认（左栏落点；与聊天面板共用同一个组件与状态机） -->
    <DropSendConfirm
      :open="!!dropPending"
      :body="dropBody"
      :items="dropItems"
      @cancel="drop.cancel"
      @confirm="confirmDrop"
    />
  </div>
</template>

<style scoped>
/*
 * 页脚按**容器宽度**（不是视口宽度）自适应 —— 桌面侧栏宽 280–400（ResponsiveLayout 的
 * LIST_W_MIN/MAX，默认 320），移动端整列铺满。
 *
 * 2026-12-17 重设计：
 *   · 行本身左右各留 6px，两个入口是内缩的圆角胶囊（hover 高亮永远落在完整边界内）；
 *   · 标题与计数紧邻成一组（计数是气泡），中间不再塞「·」拉开距离；
 *   · 宽度 < 340px：「我的任务」先收成图标 + 计数气泡（它不是本栏主入口，让位给传输队列）；
 *   · 宽度 < 290px（侧栏拖到最窄 280 附近）：传输队列也收成图标 + 计数气泡；
 *     两者的 tooltip / aria-label 仍完整；版本号继续可见；
 *   · 宽度 < 240px：连版本号也放不下时最后隐藏版本号（保留任务入口）。
 */
.conv-footer-row {
  container-type: inline-size;
}

@container (max-width: 339px) {
  .conv-footer-row [data-my-tasks-entry] .footer-label {
    display: none;
  }
}

@container (max-width: 289px) {
  .conv-footer-row [data-task-entry] .footer-label {
    display: none;
  }
}

@container (max-width: 240px) {
  .conv-footer-row [data-app-version] {
    display: none;
  }
}
</style>
