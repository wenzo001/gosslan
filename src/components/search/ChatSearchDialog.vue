<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import SearchField from "@/components/ui/SearchField.vue";
import SegmentedControl from "@/components/ui/SegmentedControl.vue";
import Spinner from "@/components/ui/Spinner.vue";
/**
 * 「搜索聊天记录」结果页（用户需求 2026-09-12 晚）：
 * 「搜索并点击回车后，弹出一个框。样式参考微信，但配色/圆角按本项目的约束标准。」
 *
 * 布局对齐微信 macOS 的「搜索聊天记录」窗口：
 *   · 顶部：关键词输入框（带清除）+「发送人 / 日期」两个筛选入口；
 *   · 左栏：命中的会话（头像 / 名称 / 最新命中时间 / 命中片段 / 共 N 条相关聊天记录）；
 *   · 右栏：选中会话的命中消息 + 顶部「共 N 条与"关键词"的聊天记录」+「进入聊天 >」。
 *
 * 与「会话列表搜索框」的分工：列表里那点输入是**即时过滤**（联系人 + 内容命中的会话摘要，
 * 每会话一条），回车才进这里 —— 这里是**逐条命中**的结果页，可以一直往下看、可以筛选、
 * 可以跳到那一条。微信也是这个分工（输入即提示，回车进结果页）。
 *
 * 配色/圆角/间距一律用项目 token（`--gosslan-*`）与 `.gosslan-menu*`/`SettingsGroup` 同族样式，
 * 不引入微信的具体色值 —— 这是用户明确要求「按本项目约束标准」的部分。
 */
import { computed, inject, nextTick, onBeforeUnmount, ref, watch } from "vue";
import { routeLocationKey, routerKey } from "vue-router";
import { replaceSearchQuery } from "@/router/navigation";
import { useQuery } from "@tanstack/vue-query";
import { useDebounceFn } from "@vueuse/core";
import {
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuPortal,
  DropdownMenuRoot,
  DropdownMenuTrigger,
} from "reka-ui";
import { api } from "@/api";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import { useImeEnterGuard } from "@/composables/useImeEnterGuard";
import { clearSearchKeyword } from "@/composables/useSearchKeyword";
import { addRecentSearch, useRecentSearches } from "@/composables/useRecentSearches";
import { currentLocale, t } from "@/i18n";
import BaseModal from "@/components/BaseModal.vue";
import MessageAvatar from "@/components/message/MessageAvatar.vue";
import HighlightText from "@/components/ui/HighlightText.vue";
import { highlightText } from "@/utils/highlight";
import { fmtTimeDivider } from "@/utils/time";
import {
  SEARCH_DATE_PRESETS,
  dateRangeFor,
  hitSnippet,
  hitTargetAt,
  senderOptionsFrom,
  totalHits,
  type SearchDatePreset,
  type SenderOption,
} from "@/utils/chatSearch";
import { chatSearchQueryOptions, type ChatSearchParams } from "@/utils/chatSearchQuery";
import { MAX_SEARCH_KEYWORD_CHARS } from "@/utils/validation";
import StateBlock from "@/components/ui/StateBlock.vue";
import { detailText } from "@/composables/useErrorText";
import type { ChatSearchGroup, ChatSearchMessage } from "@/types";
import { previewBody } from "@/utils/messages";
import { POPOVER_EDGE } from "@/utils/popoverBounds";
import {
  runGlobalSearch,
  runGlobalSearchAsync,
  hitsOfScope,
  type GlobalSearchContext,
  type GlobalSearchHit,
} from "@/utils/globalSearch";

const props = defineProps<{ open: boolean; initialKeyword?: string; routeDriven?: boolean }>();
const emit = defineEmits<{
  (e: "close"): void;
  /** 跳到命中的那一条（父组件负责开会话 + 定位） */
  (e: "open-conversation", payload: { convId: string; msgId: string }): void;
  /** 新 A：全局搜索命中收藏 → 父组件跳到 /favorites/:favId（离开 /search 即关弹窗） */
  (e: "open-favorite", favId: string): void;
}>();

/**
 * 搜索结果里一行显示的文本（INV-P24 第 2 条）。
 *
 * ⚠️ 这里**绝不能**直接铺 `content`：SQL 检索的是载荷原文，而图片 / 文件 / 合并转发 /
 * 任务 / 投票 / 公告这六种 kind 的载荷就是 JSON —— 以前只把"本机不认识的 kind"换成了
 * 占位文案（887477e），认识的那六种照样把 `{"title":"…","sha256":"…"}` 摆给用户看
 * （用户 2026-10-09：「搜索列表显示的都是 json」）。
 * 现在与气泡、会话列表、系统通知共用 `previewBody` 那唯一一份「kind → 人话」。
 *
 * 第三个参数传 0 = **不截断**：会话列表要截 30 字，而这里要在正文里定位关键词
 * （`hitSnippet` 与 `highlightText` 都按关键词找），截了就没得定位了。
 */
function cellText(m?: ChatSearchMessage): string {
  if (!m) return "";
  return previewBody(m.kind, m.content, 0);
}

const app = useAppStore();
const chat = useChatStore();
const route = inject(routeLocationKey, null);
const router = inject(routerKey, null);
/** 输入法守卫：拼音候选里按回车是选字，不该被当成"重新搜索"（与发送键同一套判定） */
const ime = useImeEnterGuard();

/**
 * 关键词是 `/search?q=` 的可恢复状态：刷新、分享、前进后退都应回到同一个查询。
 * 用 replace 而不是 push —— 输入过程中的每次防抖落库都不该各占一条历史。
 */
function syncKeywordToRoute() {
  if (!props.routeDriven || !router || route?.name !== "search") return;
  const kw = keyword.value.trim();
  const current = typeof route.query.q === "string" ? route.query.q : "";
  if (current === kw) return;
  const query = { ...route.query };
  if (kw) query.q = kw;
  else delete query.q;
  void replaceSearchQuery(router, query);
}

const keyword = ref("");
/**
 * 防抖后的关键词 —— 它才是 query key 的一部分：
 * 输入连打时不会每个字符都扫一遍库，回车 / 打开弹窗则直接跳到当前值（不经过防抖）。
 */
const debouncedKeyword = ref("");
const activeConvId = ref<string | null>(null);

/** 最近搜索（本机最多 8 条，可清空）；空关键词时在左栏初始态展示。 */
const { recentSearches, removeRecentSearch, clearRecentSearches } = useRecentSearches();

/** 结果范围：默认「全部」（宽范围），用户可收窄到某一类（Apple Scope bar）。 */
type SearchScope = "all" | "messages" | "people" | "favorites" | "todos";
const scope = ref<SearchScope>("all");

/** 筛选条件。筛选项与日期都走后端（命中总数必须按当前筛选算，不能只筛已加载的那几条）。 */
const senderFilter = ref<string | null>(null);
const datePreset = ref<SearchDatePreset>("all");
const senderMenuOpen = ref(false);
const dateMenuOpen = ref(false);

/**
 * 发送人候选：**始终取自"不带发送人筛选"的那次结果**。
 * 否则一旦选了某个人，候选里就只剩他自己，用户无法切换（这是设计，不是漏考虑）。
 */
const senderOptions = ref<SenderOption[]>([]);
/** 已选发送人的显示名：关键词变了、候选项暂时没回来时仍能正确显示筛选条件。 */
const senderChosenName = ref<string | null>(null);

/** 「发送人」按钮上的文字：未筛选显示"发送人"，已筛选显示那个人的名字。 */
const senderName = computed(
  () =>
    senderChosenName.value ??
    senderOptions.value.find((o) => o.id === senderFilter.value)?.name ??
    null,
);

/**
 * 检索结果交给 TanStack Query（旧实现手写 `seq` + `searching` + `searchError` + 防抖）：
 * · 关键词 / 发送人 / 日期三件都在 key 里 ⇒ 旧响应只会写回它自己的键，连打时不可能覆盖新结果；
 * · `enabled` 跟 open + 非空关键词 ⇒ 关着或不搜时不打 IPC；
 * · 换筛选时旧结果继续显示（keepPreviousData），失败有 error 状态可渲染。
 */
const searchParams = computed<ChatSearchParams>(() => ({
  keyword: debouncedKeyword.value,
  senderId: senderFilter.value,
  preset: datePreset.value,
}));

const searchQuery = useQuery(
  computed(() => ({
    ...chatSearchQueryOptions(searchParams.value, (p) => {
      const range = dateRangeFor(p.preset);
      return api.searchChatHistory({
        keyword: p.keyword,
        senderId: p.senderId,
        sinceMs: range.sinceMs,
        untilMs: range.untilMs,
      });
    }),
    enabled: props.open && debouncedKeyword.value.length > 0,
  })),
);

/**
 * 发送人候选项的 facet 查询：只在已选发送人时才启用，始终按「不带发送人筛选」取。
 * 否则选了发送人再改关键词，菜单里会一直留着旧关键词的发送人和计数。
 */
const senderFacetParams = computed<ChatSearchParams>(() => ({
  keyword: debouncedKeyword.value,
  senderId: null,
  preset: datePreset.value,
}));
const senderFacetQuery = useQuery(
  computed(() => ({
    ...chatSearchQueryOptions(senderFacetParams.value, (p) => {
      const range = dateRangeFor(p.preset);
      return api.searchChatHistory({
        keyword: p.keyword,
        senderId: p.senderId,
        sinceMs: range.sinceMs,
        untilMs: range.untilMs,
      });
    }),
    enabled: props.open && !!debouncedKeyword.value && senderFilter.value !== null,
  })),
);

/** 渲染用的结果：关着 / 关键词空 / 检索失败都不铺旧数据（旧实现失败时会清空 groups）。 */
const groups = computed<ChatSearchGroup[]>(() => {
  if (!props.open || !keyword.value.trim() || !debouncedKeyword.value) return [];
  if (searchQuery.isError.value) return [];
  return searchQuery.data.value ?? [];
});

/**
 * 全局搜索的数据源（方案 §2.5 的 provider 注册表）。
 *
 * 面板这里**只装数据 + 派发动作**，"某一类怎么匹配"全在 `utils/globalSearch.ts` 的 provider 里：
 * 加一类可搜对象（任务已成为第三个）只改注册表，不改这里的分区结构。
 *
 * 消息**不在这条链上**：它是后端 SQL 的逐句命中 + 分页 + 发送人/日期筛选，形态不同，
 * 仍走上面的 `chatSearchQuery`（详见 `globalSearch.ts` 顶部注释）。
 */
const searchContext = computed<GlobalSearchContext>(() => ({
  friends: chat.friends,
  groups: chat.groups,
  nicknameOf: chat.nicknameOf,
  favorites: chat.favorites,
  groupTodoRows: chat.groupTodoRows,
  // P1-08：个人记录分页后 `chat.favorites` 只是当前已加载的页；全局搜索必须走后端
  // 全范围 SQL（覆盖原文、编辑稿标题/正文、文件名），不能只搜到加载过的那几条。
  searchFavorites: (keyword) =>
    api
      .listFavoritesPage({ keyword, origin: "all", kind: "all", limit: 20 })
      .then((page) => page.items),
}));

/** 同步命中（人员/任务 + 已加载页的收藏）：后端全范围结果回来前作为即时回退。
 *  跟消息检索共用同一个防抖关键词：连打时本地分区不再每个字符重算，两边刷新节奏一致。 */
const syncGlobalHits = computed<GlobalSearchHit[]>(() => {
  if (!props.open || !debouncedKeyword.value.trim()) return [];
  return runGlobalSearch(searchContext.value, debouncedKeyword.value);
});

/**
 * 后端全范围搜索的命中（P1-08）。
 *
 * `keyword` 标签防串词：关键词一变先清空，旧请求的回包（seq 不匹配）不落地；
 * 到达后由 `globalHits` 整体替换同步结果 —— 人员/任务仍来自同步 provider，
 * 个人记录来自 SQL 全量搜索，既不会重复，也不会因为只加载了前几页而漏项。
 */
const asyncGlobalHits = ref<{ keyword: string; hits: GlobalSearchHit[] } | null>(null);
let globalSearchSeq = 0;
watch(
  [() => props.open, debouncedKeyword],
  async ([open, kw]) => {
    const seq = ++globalSearchSeq;
    const keyword = (kw ?? "").trim();
    asyncGlobalHits.value = null;
    if (!open || !keyword) return;
    // 非 Tauri / 测试替身没有分页接口时保持同步回退（不能把“搜不了”显示成“没有命中”）。
    if (typeof api.listFavoritesPage !== "function") return;
    try {
      const hits = await runGlobalSearchAsync(searchContext.value, keyword);
      if (seq !== globalSearchSeq) return;
      asyncGlobalHits.value = { keyword, hits };
    } catch {
      // runGlobalSearchAsync 已兜底为同步命中；这里只防御意外异常，保留回退路径。
    }
  },
  { immediate: true },
);

/** 本次关键词下全部本地命中（按 provider 顺序拼接，供各分区取自己那份）。 */
const globalHits = computed<GlobalSearchHit[]>(() => {
  const kw = debouncedKeyword.value.trim();
  if (!props.open || !kw) return [];
  const remote = asyncGlobalHits.value;
  if (remote && remote.keyword === kw) return remote.hits;
  return syncGlobalHits.value;
});

/**
 * 人名命中（2026-11-19 用户需求：搜人名去聊天，汉字支持全拼/首字母）。
 *
 * 与消息命中并列、不混在一起：左栏顶部单独一块「联系人 / 群成员」，点一下直接进聊天
 * （convId 用对端 device_id 或 group:<gid>，msgId 留空 = 只进会话不定位）。复用父级
 * onOpenSearchHit → openConversation 的现成跳转链，没有历史会话也能由 ensureConversation 补建。
 *
 * 匹配规则（好友昵称 / 群名 / 群成员显示名 + 拼音）在 `globalSearch.ts` 的 people provider 里，
 * 这里只把统一命中项折回本面板渲染用的形状。
 */
interface PeopleHit {
  convId: string;
  name: string;
  /** 群成员命中时标注所属群，便于区分同名的人。 */
  sub?: string;
  kind: "friend" | "member" | "group";
}
const peopleHits = computed<PeopleHit[]>(() =>
  hitsOfScope(globalHits.value, "people").flatMap((h) =>
    h.action.type === "conversation"
      ? [{
        convId: h.action.convId,
        name: h.title,
        sub: h.sub,
        kind: (h.kind ?? "friend") as PeopleHit["kind"],
      }]
      : [],
  ),
);

/**
 * 人名命中的**类型徽标**（用户 2026-11-20：「我没法判断这条 15 是这个用户的窗口，
 * 还是说那个消息的哪些消息窗口」）。
 *
 * 光靠头像分不出来（用户名和关键词长得一样），所以每行挂一枚**说清身份**的徽标：
 * 好友 / 群成员 / 群聊。消息命中那一侧则由分区标题 + 「共 N 条」计数区分。
 */
function peopleKindLabel(kind: PeopleHit["kind"]): string {
  if (kind === "friend") return t("search.kindFriend");
  if (kind === "member") return t("search.kindMember");
  return t("search.kindGroup");
}

/**
 * 点人名结果：直接开对应会话（msgId 留空 = 只进会话，复用现成跳转链）。
 */
function openPerson(hit: PeopleHit) {
  addRecentSearch(keyword.value.trim());
  emit("open-conversation", { convId: hit.convId, msgId: "" });
  // 搜索"用完了"：左栏搜索框里的词要清掉（用户 2026-11-20：「搜索界面关掉之后，
  // 聊天界面搜索框里的搜索词应该是清掉的」——留着会让人以为还在搜这个）。
  clearSearchKeyword();
  if (!props.routeDriven) emit("close");
}

/**
 * 收藏命中（新 A：全局搜索覆盖收藏）。
 *
 * 数据源是 `chat.favorites`（后端 favorites 表，与消息列表独立存储）。可搜文本与
 * FavoritePanel 同一口径：文本/代码取 content，卡片类取 previewBody 的人话，图片/文件
 * 取文件名 —— 这条口径住在 `globalSearch.ts` 的 favorites provider 里，面板只渲染。
 * 点击直达收藏详情 /favorites/:favId（emit open-favorite，父组件 router.replace
 * 离开 /search ⇒ searchOpen 变 false ⇒ 弹窗随导航自动关，与人员/消息跳转同范式）。
 */
interface FavoriteHit {
  id: string;
  title: string;
  sub?: string;
}
const favoriteHits = computed<FavoriteHit[]>(() =>
  hitsOfScope(globalHits.value, "favorites").flatMap((h) =>
    h.action.type === "favorite" ? [{ id: h.action.favId, title: h.title, sub: h.sub }] : [],
  ),
);

/** 点收藏结果：进收藏详情页（父组件 router.replace 到 /favorites/:id，弹窗随导航关闭）。 */
function openFavorite(favId: string) {
  addRecentSearch(keyword.value.trim());
  emit("open-favorite", favId);
  clearSearchKeyword();
  if (!props.routeDriven) emit("close");
}

/**
 * 任务命中（全局搜索的第三个数据源）。
 *
 * 只读 `chat.groupTodoRows`（后端全表读，徽标/看板/成员面板同一个取数口），命中直接进任务
 * 所在群并定位到那条任务行 —— 与消息命中同一条跳转链（emit open-conversation + msgId），
 * 因此不需要新的动作类型。
 */
interface TodoHit {
  convId: string;
  msgId: string;
  title: string;
  sub?: string;
}
const todoHits = computed<TodoHit[]>(() =>
  hitsOfScope(globalHits.value, "todos").flatMap((h) =>
    h.action.type === "conversation"
      ? [{ convId: h.action.convId, msgId: h.action.msgId, title: h.title, sub: h.sub }]
      : [],
  ),
);

/** 点任务命中：进该任务所在群并定位到这一条（与点消息命中同一条跳转路径）。 */
function openTodo(hit: TodoHit) {
  addRecentSearch(keyword.value.trim());
  emit("open-conversation", { convId: hit.convId, msgId: hit.msgId });
  clearSearchKeyword();
  if (!props.routeDriven) emit("close");
}

/** 搜索中提示：首轮（isPending）和"换条件重拉"（isFetching）都要显示。 */
const searching = computed(
  () =>
    props.open &&
    !!debouncedKeyword.value &&
    (searchQuery.isPending.value || searchQuery.isFetching.value),
);

/** 检索失败的可见出口；有结果时保持结果，空屏时换成错误+重试。 */
const searchError = computed(() =>
  searchQuery.isError.value
    ? detailText(searchQuery.error.value)
    : "",
);

const activeGroup = computed(
  () => groups.value.find((g) => g.conv_id === activeConvId.value) ?? groups.value[0] ?? null,
);

/**
 * 键盘选结果（原生感走查 N2）。Esc / 点遮罩关闭是 `BaseModal` 用的 Reka `Dialog` 自带的，
 * 这里不重复实现。`activeIdx` 是当前高亮的那一条命中；回车打开它 —— 关键词还没搜过时
 * 回车仍是"立刻重搜"（保留原语义：输入时 150ms 防抖，回车是"我确定现在就查"）。
 */
const activeIdx = ref(0);
/** 已出结果的那个关键词（trim 后）；与输入框当前值不等 ⇒ 回车=立刻重搜。 */
const searched = ref("");
/** 统一滚动容器（2026-11-20）：滚动的是 viewport，组件根不滚。 */
const listOs = ref<InstanceType<typeof OverlayScroll> | null>(null);
const listRef = computed<HTMLElement | null>(() => listOs.value?.scrollElement() ?? null);

function stepHit(d: number) {
  const n = activeGroup.value?.messages.length ?? 0;
  if (!n) return;
  activeIdx.value = Math.max(0, Math.min(n - 1, activeIdx.value + d));
  listRef.value
    ?.querySelector(`[data-hit="${activeIdx.value}"]`)
    ?.scrollIntoView({ block: "nearest" });
}
const total = computed(() => totalHits(groups.value));
const searchFieldRef = ref<InstanceType<typeof SearchField> | null>(null);

/** 当前展示的数据对应的关键词：占位旧数据期间不把新词和旧计数拼在一起。 */
const resultKeyword = computed(() => searched.value || keyword.value.trim());
/** 本地分区（人/收藏/任务）命中的关键词：它们跟 `debouncedKeyword` 走，不等消息检索返回。 */
const localKeyword = computed(() => debouncedKeyword.value.trim());

/** 范围分段的计数徽标（超过 99 用 99+，移动端不把分段控件撑爆）。 */
function badgeText(n: number): string | undefined {
  if (n <= 0) return undefined;
  return n > 99 ? "99+" : String(n);
}
const scopeOptions = computed(() => [
  { value: "all", label: t("search.scope.all") },
  { value: "messages", label: t("search.scope.messages"), badge: badgeText(total.value) },
  { value: "people", label: t("search.scope.people"), badge: badgeText(peopleHits.value.length) },
  { value: "favorites", label: t("search.scope.favorites"), badge: badgeText(favoriteHits.value.length) },
  { value: "todos", label: t("search.scope.todos"), badge: badgeText(todoHits.value.length) },
]);
const showMessagePane = computed(() => scope.value === "all" || scope.value === "messages");
const showFilters = computed(() => scope.value === "all" || scope.value === "messages");
const hasLocalHits = computed(
  () => peopleHits.value.length + favoriteHits.value.length + todoHits.value.length > 0,
);
const hasAnyResults = computed(() => hasLocalHits.value || groups.value.length > 0);
const emptyTitle = computed(() => {
  if (!keyword.value.trim() || searching.value || searchError.value) return "";
  if (scope.value === "messages") return groups.value.length ? "" : t('search.empty');
  if (scope.value === "people") return peopleHits.value.length ? "" : t('search.emptyAll');
  if (scope.value === "favorites") return favoriteHits.value.length ? "" : t('search.emptyAll');
  if (scope.value === "todos") return todoHits.value.length ? "" : t('search.emptyAll');
  return hasAnyResults.value ? "" : t('search.emptyAll');
});

/** 读屏播报：搜索中 / 结果数（常驻 live region，不随 v-if 挂载）。 */
const statusText = computed(() => {
  if (!keyword.value.trim()) return "";
  if (searching.value) return t("search.searching");
  if (searchError.value) return t("search.fail");
  return t("search.statusResults", {
    n: total.value + peopleHits.value.length + favoriteHits.value.length + todoHits.value.length,
  });
});

/** 本地命中按当前范围拼成可键盘遍历的扁平列表（默认全部优先走消息的两栏键盘模型）。 */
const localRows = computed<Array<() => void>>(() => {
  const rows: Array<() => void> = [];
  if (scope.value === "all" || scope.value === "people") {
    for (const p of peopleHits.value) rows.push(() => openPerson(p));
  }
  if (scope.value === "all" || scope.value === "favorites") {
    for (const f of favoriteHits.value) rows.push(() => openFavorite(f.id));
  }
  if (scope.value === "all" || scope.value === "todos") {
    for (const td of todoHits.value) rows.push(() => openTodo(td));
  }
  return rows;
});
const localNavMode = computed(
  () =>
    scope.value === "people" ||
    scope.value === "favorites" ||
    scope.value === "todos" ||
    (scope.value === "all" && groups.value.length === 0),
);
const localActive = ref(-1);
/** 各分区的本地行在扁平列表里的起始下标（用于高亮与滚动定位）。 */
function localOffset(which: "people" | "favorites" | "todos"): number {
  if (scope.value !== "all" || which === "people") return 0;
  if (which === "favorites") return peopleHits.value.length;
  return peopleHits.value.length + favoriteHits.value.length;
}
function stepLocal(d: number) {
  const n = localRows.value.length;
  if (!n) return;
  const base = localActive.value < 0 ? (d > 0 ? -1 : n) : localActive.value;
  localActive.value = Math.max(0, Math.min(n - 1, base + d));
  listRef.value
    ?.querySelector(`[data-local-row="${localActive.value}"]`)
    ?.scrollIntoView({ block: "nearest" });
}
watch([scope, debouncedKeyword], () => {
  localActive.value = -1;
});
watch(() => activeGroup.value?.conv_id, () => {
  activeIdx.value = 0;
});

/** 正在做打开时的状态复位：这期间 keyword watcher 不该再排防抖。 */
const opening = ref(false);

/**
 * 每次成功拿到**当前键**的结果时同步交互状态。
 * 占位数据（上一个键的结果）不算：否则选完发送人再切回"全部"时，
 * 会把筛选后的结果误记成发送人候选来源。
 */
watch(
  () => [searchQuery.data.value, searchQuery.isPlaceholderData.value, searchQuery.status.value] as const,
  ([data, isPlaceholder, status]) => {
    if (!props.open || !debouncedKeyword.value) return;
    if (status !== "success" || isPlaceholder || !data) return;
    // `searched` 记的是**这份数据对应的**关键词：用户继续打字后回车应当重新检索，
    // 而不是打开上一轮的高亮项。
    searched.value = debouncedKeyword.value;
    activeIdx.value = 0;
    // 选中态：保持当前选中；若它已不在结果里，落到第一条
    if (!data.some((g) => g.conv_id === activeConvId.value)) {
      activeConvId.value = data[0]?.conv_id ?? null;
    }
    if (senderFilter.value === null) senderOptions.value = senderOptionsFrom(data);
  },
  { immediate: true },
);

/** 已选发送人时：发送人候选项从「不带发送人筛选」的 facet 结果刷新（避免旧关键词的名单残留）。 */
watch(
  () => [senderFacetQuery.data.value, senderFacetQuery.isPlaceholderData.value, senderFacetQuery.status.value] as const,
  ([data, isPlaceholder, status]) => {
    if (!props.open || senderFilter.value === null) return;
    if (status !== "success" || isPlaceholder || !data) return;
    senderOptions.value = senderOptionsFrom(data);
  },
  { immediate: true },
);

/** 立即检索（回车 / 重试）：已出结果的关键词也要重扫一次（原语义保留）。 */
function forceSearch() {
  const kw = keyword.value.trim();
  if (!kw) return;
  addRecentSearch(kw);
  pushKeyword.cancel();
  syncKeywordToRoute();
  if (debouncedKeyword.value !== kw) {
    debouncedKeyword.value = kw; // key 一变，Query 自己发请求
    return;
  }
  void searchQuery.refetch();
}

/** 回车：按当前范围走 —— 本地范围打开本地高亮/第一条；消息范围打开高亮命中；否则立刻重搜。 */
function onEnter(e: KeyboardEvent) {
  if (ime.isIme(e)) return;
  const kw = keyword.value.trim();
  if (!kw) return;
  // 本地命中跟已防抖关键词走：刚敲完还没落防抖时，不能把上一轮的行当成本次结果打开。
  const fresh = debouncedKeyword.value.trim() === kw;
  if (localNavMode.value) {
    if (fresh && localRows.value.length) {
      e.preventDefault();
      localRows.value[localActive.value >= 0 ? localActive.value : 0]();
      return;
    }
    forceSearch();
    return;
  }
  if (showMessagePane.value && fresh && searched.value === kw && activeGroup.value?.messages.length) {
    e.preventDefault();
    openHit(activeIdx.value);
    return;
  }
  forceSearch();
}

/** 方向键：↑↓ 走当前范围内的结果；←→ 留给单行输入框移动光标（不抢用户改错字的键）。 */
function onSearchNavigate(dir: "up" | "down" | "left" | "right", e: KeyboardEvent) {
  if (dir === "left" || dir === "right") return;
  const delta = dir === "up" ? -1 : 1;
  if (localNavMode.value && localRows.value.length) {
    e.preventDefault();
    stepLocal(delta);
    return;
  }
  if (showMessagePane.value) {
    e.preventDefault();
    stepHit(delta);
  }
}

/** Esc：有关键词时先清关键词（保留弹窗）；再按一次才由 BaseModal 关闭。 */
function onSearchEscape(e: KeyboardEvent) {
  if (!keyword.value) return;
  e.preventDefault();
  e.stopPropagation();
  keyword.value = "";
}

/**
 * 打开并**定位到**某一条命中（点击右栏那一行 / 回车 / 旧「进入聊天」路径都走到这里）。
 *
 * 每条命中都带自己的 `msg_id`：同一会话里因为不同关键词搜出十几条时，点哪条就必须落哪条，
 * 不能像以前那样只能靠右上角「进入聊天」进会话。
 */
function openHit(idx: number) {
  const target = hitTargetAt(activeGroup.value, idx);
  if (!target) return;
  // 鼠标点的那一行也同步成键盘高亮，免得弹窗还没关时视觉焦点停在上一次的位置。
  activeIdx.value = Math.max(0, Math.min((activeGroup.value?.messages.length ?? 1) - 1, idx));
  addRecentSearch(keyword.value.trim());
  emit("open-conversation", target);
  // 同 openPerson：用完搜索就收工，左栏搜索框的词清掉。
  clearSearchKeyword();
  // 路由驱动时，父级会把 /search 替换成 /chats/:id，关闭由那次导航完成。
  // 这里再 emit close 会并发触发一次 router.back()，与 replace 抢历史（可能退回来源页）。
  if (!props.routeDriven) emit("close");
}

/** 失败出口上的重试：当前键重拉（与旧 `runSearch()` 同一语义）。 */
function retrySearch() {
  void searchQuery.refetch();
}

/** 关键词防抖：输入即搜（微信也是输入就出结果），150ms 足够合并连打又不觉得延迟。 */
const pushKeyword = useDebounceFn((kw: string) => {
  // 到点时复查一次：这 150ms 里弹窗可能已经被关掉（关窗会清空关键词）
  if (props.open) debouncedKeyword.value = kw;
  syncKeywordToRoute();
}, 150);

watch(keyword, () => {
  pushKeyword.cancel();
  if (!props.open || opening.value) return;
  const kw = keyword.value.trim();
  if (!kw) {
    // 清空关键词：结果与选中立即清掉，筛选条件保留（用户只是想换个词）
    debouncedKeyword.value = "";
    searched.value = "";
    activeConvId.value = null;
    activeIdx.value = 0;
    localActive.value = -1;
    syncKeywordToRoute();
    return;
  }
  pushKeyword(kw);
});

/**
 * 外部 URL 变化（浏览器前进/后退、分享链接被再次导航）要反映到输入框与结果。
 * 自己写 URL 时 `syncKeywordToRoute` 已经先比过值，这里会直接跳过，不会打成环。
 * 筛选条件不写进 URL ⇒ 换关键词时重置，避免「地址栏只说 q，结果却还带着旧发送人筛选」。
 */
watch(
  () => props.initialKeyword,
  (raw) => {
    if (!props.open || !props.routeDriven) return;
    const next = (raw ?? "").trim();
    if (next === keyword.value.trim()) return;
    opening.value = true;
    try {
      keyword.value = next;
      debouncedKeyword.value = next;
      senderFilter.value = null;
      senderChosenName.value = null;
      datePreset.value = "all";
      scope.value = "all";
      senderOptions.value = [];
      activeConvId.value = null;
      activeIdx.value = 0;
      localActive.value = -1;
      searched.value = "";
      pushKeyword.cancel();
    } finally {
      opening.value = false;
    }
  },
);

onBeforeUnmount(() => pushKeyword.cancel());

/** 打开时：带入关键词并立即检索一次（回车进来应马上看到结果）。 */
watch(
  () => props.open,
  async (open) => {
    if (!open) {
      // 关闭即清空：下次打开是干净的一次（也顺带避免残留关键词/筛选影响判断）
      keyword.value = "";
      debouncedKeyword.value = "";
      senderFilter.value = null;
      senderChosenName.value = null;
      datePreset.value = "all";
      scope.value = "all";
      senderOptions.value = [];
      activeConvId.value = null;
      activeIdx.value = 0;
      localActive.value = -1;
      searched.value = "";
      senderMenuOpen.value = false;
      dateMenuOpen.value = false;
      pushKeyword.cancel();
      return;
    }
    // 复位这几个值会触发 keyword watcher。打开时的检索由下面这一次 `debouncedKeyword`
    // 赋值负责，复位期间先挂起 watcher，否则每次打开都白排一次防抖、多打一次全表扫描。
    opening.value = true;
    try {
      keyword.value = (props.initialKeyword ?? "").trim();
      senderFilter.value = null;
      senderChosenName.value = null;
      datePreset.value = "all";
      scope.value = "all";
      debouncedKeyword.value = keyword.value;
      senderOptions.value = [];
      activeConvId.value = null;
      activeIdx.value = 0;
      localActive.value = -1;
      searched.value = "";
      await nextTick();
    } finally {
      opening.value = false;
    }
    searchFieldRef.value?.focus();
    // 新 A：收藏可能还没加载过（用户从没进过收藏页）⇒ 全局搜收藏前先拉一次。
    // 只在空表时拉，避免覆盖已有缓存 / 探针夹具种的数据；失败静默（搜索照常，只是没收藏命中）。
    if (chat.favorites.length === 0) void chat.refreshFavorites().catch(() => {});
    // 任务同理：`groupTodoRows` 只在徽标/看板那条路上被填过。第一次打开全局搜索时补读一次
    // （后端一次调用拿全部群，不是每群一发）；已有数据就不重拉，失败同样静默。
    if (Object.keys(chat.groupTodoRows).length === 0) void chat.refreshOpenTodos?.();
  },
);

function chooseSender(id: string | null, name?: string) {
  senderMenuOpen.value = false;
  // 再点一次当前已选项 = 取消筛选（不用绕回「全部发送人」）
  const next = id !== null && senderFilter.value === id ? null : id;
  senderFilter.value = next;
  senderChosenName.value = next
    ? (name ?? senderOptions.value.find((o) => o.id === next)?.name ?? null)
    : null;
}

function choosePreset(p: SearchDatePreset) {
  dateMenuOpen.value = false;
  datePreset.value = datePreset.value === p && p !== "all" ? "all" : p;
}

/** 清空发送人/日期筛选（保留关键词与范围）。 */
function clearFilters() {
  senderFilter.value = null;
  senderChosenName.value = null;
  datePreset.value = "all";
}

/** 点最近搜索：填回关键词并立即检索。 */
function runRecent(kw: string) {
  keyword.value = kw;
  forceSearch();
}

function setScope(v: string) {
  scope.value = v as SearchScope;
}

/** 两个筛选菜单互斥：打开一个就收起另一个（旧实现是在按钮的 @click 里手写）。 */
function onSenderOpen(open: boolean) {
  senderMenuOpen.value = open;
  if (open) dateMenuOpen.value = false;
}
function onDateOpen(open: boolean) {
  dateMenuOpen.value = open;
  if (open) senderMenuOpen.value = false;
}

/**
 * 右上角「进入聊天」：只进会话，**不定位到具体消息**（与点命中的「跳转到该消息」区分）。
 * `msgId: ""` 是这条语义的载荷约定，父级据此跳过定位。
 */
function enterChat() {
  const g = activeGroup.value;
  if (!g) return;
  addRecentSearch(keyword.value.trim());
  emit("open-conversation", { convId: g.conv_id, msgId: "" });
  clearSearchKeyword();
  if (!props.routeDriven) emit("close");
}

/** 单聊不重复显示发送者名字（微信同款）；群聊才显示"谁说的"。 */
function showSender(group: ChatSearchGroup): boolean {
  return group.kind === "group";
}
</script>

<template>
  <!-- 移动端用 `fullscreen`（整页、带安全区与返回键），桌面用卡片弹窗 —— **body 只写一份**，
       外壳差异交给 BaseModal（见其 `fullscreen` 注释）。 -->
  <BaseModal
    :open="open"
    :title="t('search.title')"
    :fullscreen="app.isMobile"
    :back-layer="!props.routeDriven"
    contained
    width="max-w-3xl"
    @close="emit('close')"
  >
    <div class="flex min-h-0 flex-1 flex-col" :class="app.isMobile ? 'px-[var(--gosslan-scroll-inset)]' : ''">
    <!-- 读屏状态播报（常驻节点，不挂 v-if） -->
    <p class="sr-only" role="status" aria-live="polite">{{ statusText }}</p>

    <!-- 搜索框 + 筛选 -->
    <div class="flex shrink-0 flex-wrap items-center gap-2" role="search">
      <SearchField
        ref="searchFieldRef"
        v-model="keyword"
        class="min-w-[160px] flex-1"
        :maxlength="MAX_SEARCH_KEYWORD_CHARS"
        :placeholder="t('search.placeholder')"
        :aria-label="t('search.placeholder')"
        aria-controls="search-results"
        @enter="onEnter"
        @navigate="onSearchNavigate"
        @escape="onSearchEscape"
      />

      <!-- 发送人 / 日期：与微信同位置、同语义（点开一个小菜单选，不做日历控件）。
           菜单的开关/键盘/点外部由 Reka DropdownMenu 承担；两个筛选互斥，靠 onSenderOpen/onDateOpen。
           仅消息范围显示（联系人/收藏/任务不受消息筛选影响）。 -->
      <template v-if="showFilters">
        <DropdownMenuRoot :open="senderMenuOpen" :modal="false" @update:open="onSenderOpen">
          <DropdownMenuTrigger as-child>
            <button
              class="gosslan-filter-chip"
              :class="senderFilter ? 'gosslan-filter-chip--on' : ''"
            >
              <Icon v-if="senderFilter" name="check" class="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              {{ senderName ?? t("search.sender") }}
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuPortal>
            <DropdownMenuContent
              align="end"
              :side-offset="0"
              :collision-padding="POPOVER_EDGE"
              class="surface-float gosslan-menu z-[80]"
            >
              <DropdownMenuItem class="gosslan-menu-item" @select="chooseSender(null)">
                <Icon v-if="senderFilter === null" name="check" class="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span v-else class="h-3.5 w-3.5 shrink-0" aria-hidden="true"></span>
                {{ t("search.sender.all") }}
              </DropdownMenuItem>
              <DropdownMenuItem
                v-for="o in senderOptions"
                :key="o.id"
                class="gosslan-menu-item"
                @select="chooseSender(o.id, o.name)"
              >
                <Icon v-if="senderFilter === o.id" name="check" class="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span v-else class="h-3.5 w-3.5 shrink-0" aria-hidden="true"></span>
                <span class="min-w-0 flex-1 truncate" :title="o.name">{{ o.name }}</span>
                <span class="text-[var(--gosslan-text-2)]">{{ o.count }}</span>
              </DropdownMenuItem>
              <div v-if="!senderOptions.length" class="gosslan-menu-hint">{{ t("search.sender.empty") }}</div>
            </DropdownMenuContent>
          </DropdownMenuPortal>
        </DropdownMenuRoot>

        <DropdownMenuRoot :open="dateMenuOpen" :modal="false" @update:open="onDateOpen">
          <DropdownMenuTrigger as-child>
            <button
              class="gosslan-filter-chip"
              :class="datePreset !== 'all' ? 'gosslan-filter-chip--on' : ''"
            >
              <Icon v-if="datePreset !== 'all'" name="check" class="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
              {{ datePreset === "all" ? t("search.date") : t(`search.date.${datePreset}`) }}
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuPortal>
            <DropdownMenuContent
              align="end"
              :side-offset="0"
              :collision-padding="POPOVER_EDGE"
              class="surface-float gosslan-menu z-[80]"
            >
              <DropdownMenuItem
                v-for="p in SEARCH_DATE_PRESETS"
                :key="p"
                class="gosslan-menu-item"
                @select="choosePreset(p)"
              >
                <Icon v-if="datePreset === p" name="check" class="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
                <span v-else class="h-3.5 w-3.5 shrink-0" aria-hidden="true"></span>
                {{ t(`search.date.${p}`) }}
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenuPortal>
        </DropdownMenuRoot>

        <button
          v-if="senderFilter || datePreset !== 'all'"
          type="button"
          class="tap-safe shrink-0 rounded-[var(--gosslan-radius-md)] px-2 py-1 text-caption text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]"
          @click="clearFilters"
        >
          {{ t("search.clearFilters") }}
        </button>
      </template>
    </div>

    <!-- 范围分段：默认「全部」（宽范围），可收窄到某一类结果（Apple Scope bar）。 -->
    <div class="mt-2 flex min-w-0 shrink-0 items-center">
      <SegmentedControl
        class="min-w-0 flex-1"
        :model-value="scope"
        :options="scopeOptions"
        size="xs"
        :aria-label="t('search.scopeAria')"
        @update:model-value="setScope"
      />
    </div>

    <!-- 结果：左会话 / 右命中消息（微信同款两栏） -->
    <div
      id="search-results"
      class="mt-3 flex min-h-0 flex-1 flex-col overflow-hidden rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-divider)] desktop:md:h-[52vh] desktop:md:flex-none desktop:md:flex-row"
    >
      <!-- 左栏 -->
      <OverlayScroll
        class="gosslan-scroll max-h-[38%] w-full shrink-0 border-b border-[var(--gosslan-divider-strong)] desktop:md:max-h-none desktop:md:w-[260px] desktop:md:border-b-0 desktop:md:border-r"
        :style="showMessagePane ? undefined : { width: '100%', maxHeight: 'none', flex: '1 1 0%', borderRightWidth: '0px' }"
      ><div class="flex flex-col">
        <!-- 初始态：提示 + 最近搜索（可删单条 / 清空全部） -->
        <template v-if="!keyword.trim()">
          <p class="px-3 pb-2 pt-3 text-center text-meta leading-relaxed text-[var(--gosslan-text-2)]">
            {{ t("search.hint") }}
          </p>
          <template v-if="recentSearches.length">
            <p class="flex shrink-0 items-center justify-between gap-2 px-3 pb-1 pt-2 text-caption font-medium text-[var(--gosslan-text-2)]">
              <span class="inline-flex items-center gap-1.5">
                <Icon name="clock" class="h-3.5 w-3.5 shrink-0" />
                {{ t("search.recent") }}
              </span>
              <button
                type="button"
                class="tap-safe rounded-[var(--gosslan-radius-sm)] px-1 text-caption text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]"
                @click="clearRecentSearches"
              >
                {{ t("search.clearHistory") }}
              </button>
            </p>
            <div v-for="kw in recentSearches" :key="kw" class="flex items-center gap-1 px-1">
              <button
                type="button"
                class="gosslan-result-row flex min-h-9 min-w-0 flex-1 items-center gap-2 rounded-[var(--gosslan-radius-md)] px-2 py-1.5 text-left text-body text-[var(--gosslan-text)] transition hover:bg-[var(--gosslan-list-hover)] coarse:min-h-11"
                @click="runRecent(kw)"
              >
                <Icon name="clock" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)]" aria-hidden="true" />
                <span class="min-w-0 flex-1 truncate" :title="kw">{{ kw }}</span>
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
        </template>

        <!-- 错误出口：有结果时保留结果，错误在结果上方说明 -->
        <StateBlock
          v-if="searchError && keyword.trim()"
          kind="error"
          compact
          :title="t('search.fail')"
          :detail="searchError"
          :retry-label="t('common.retry')"
          @retry="retrySearch"
        />
        <!-- 首次检索在途：还没有任何结果时才占位；已有结果时保留旧结果、只在右栏头部显示进度 -->
        <StateBlock
          v-if="searching && !hasAnyResults && keyword.trim() && !searchError"
          kind="loading"
          compact
          :title="t('search.searching')"
        />
        <!-- 空态：按当前范围给结论（消息范围与全局空态分开提示） -->
        <StateBlock v-if="emptyTitle" kind="empty" compact :title="emptyTitle" />

        <!-- 消息会话分区（默认全部下第一位：消息是全局搜索的首要意图） -->
        <template v-if="groups.length">
          <template v-if="showMessagePane">
            <p
              v-if="groups.length"
              class="flex shrink-0 items-center gap-1.5 px-3 pb-1 pt-2 text-caption font-medium text-[var(--gosslan-text-2)]"
            >
              <Icon name="message-circle" class="h-3.5 w-3.5 shrink-0" />
              {{ t("search.messagesSection") }}
              <span class="text-[var(--gosslan-text-2)]">{{ t("search.messagesCount", { n: total }) }}</span>
            </p>
            <button
              v-for="g in groups"
              :key="g.conv_id"
              type="button"
              :aria-current="activeGroup?.conv_id === g.conv_id ? 'true' : undefined"
              class="gosslan-result-row flex items-start gap-2.5 px-3 py-2.5 text-left transition coarse:min-h-11"
              :class="activeGroup?.conv_id === g.conv_id
                ? 'gosslan-row-selected'
                : 'hover:bg-[var(--gosslan-list-hover)]'"
              @click="activeConvId = g.conv_id"
            >
              <MessageAvatar :id="g.conv_id" :name="g.name" :avatar="g.avatar" />
              <span class="min-w-0 flex-1">
                <span class="flex items-baseline gap-2">
                  <span class="min-w-0 flex-1 truncate text-body font-medium" :class="'text-[var(--gosslan-text)]'" :title="g.name">{{ g.name }}</span>
                  <span class="shrink-0 text-caption" :class="'text-[var(--gosslan-text-2)]'">{{ fmtTimeDivider(g.latest_ts, t, currentLocale()) }}</span>
                </span>
                <span
                  class="mt-0.5 block truncate text-meta"
                  :class="'text-[var(--gosslan-text-2)]'"
                  :title="cellText(g.messages[0])"
                  v-html="highlightText(hitSnippet(cellText(g.messages[0]), resultKeyword), resultKeyword)"
                ></span>
                <span class="mt-0.5 block text-caption" :class="'text-[var(--gosslan-text-2)]'">
                  {{ t("search.groupCount", { n: g.total }) }}
                </span>
              </span>
            </button>
            <div class="mx-3 my-1 border-t border-[var(--gosslan-divider)]"></div>
          </template>
        </template>

        <!-- 人名命中（好友 / 群成员 / 群名）：支持汉字全拼与首字母。点一下直接进聊天。
             分区标题带**图标**（user-round），与「聊天记录」区（message-circle）一眼可分。 -->
        <template v-if="peopleHits.length">
          <template v-if="scope === 'all' || scope === 'people'">
            <p class="flex shrink-0 items-center gap-1.5 px-3 pb-1 pt-2 text-caption font-medium text-[var(--gosslan-text-2)]">
              <Icon name="user-round" class="h-3.5 w-3.5 shrink-0" />
              {{ t("search.peopleSection") }}
              <span class="text-[var(--gosslan-text-2)]">{{ peopleHits.length }}</span>
            </p>
            <button
              v-for="(p, pi) in peopleHits"
              :key="`${p.kind}-${p.convId}-${pi}`"
              type="button"
              :data-people-hit="pi"
              :data-local-row="localOffset('people') + pi"
              class="gosslan-result-row flex items-center gap-2.5 px-3 py-2 text-left transition coarse:min-h-11"
              :class="localActive === localOffset('people') + pi
                ? 'gosslan-row-selected'
                : 'hover:bg-[var(--gosslan-list-hover)]'"
              :title="p.sub ? t('search.peopleTitle', { name: p.name, sub: p.sub }) : p.name"
              :aria-label="`${t('search.peopleOpen')}${p.name}`"
              @click="openPerson(p)"
            >
              <MessageAvatar :id="p.convId" :name="p.name" />
              <span class="min-w-0 flex-1">
                <span class="flex items-center gap-1.5">
                  <span class="min-w-0 flex-1 truncate text-body text-[var(--gosslan-text)]" :title="p.name" v-html="highlightText(p.name, localKeyword)"></span>
                  <!-- 类型徽标：这行是「一个人」而不是「一条消息」 -->
                  <span
                    class="shrink-0 rounded-full bg-[var(--gosslan-hover)] px-1.5 py-px text-micro text-[var(--gosslan-text-2)]"
                    :title="p.sub ? t('search.peopleTitle', { name: p.name, sub: p.sub }) : peopleKindLabel(p.kind)"
                  >{{ peopleKindLabel(p.kind) }}</span>
                </span>
                <span v-if="p.sub" class="block truncate text-caption text-[var(--gosslan-text-2)]" :title="p.sub"><HighlightText :text="p.sub" :keyword="localKeyword" /></span>
              </span>
            </button>
            <div class="mx-3 my-1 border-t border-[var(--gosslan-divider)]"></div>
          </template>
        </template>
        <!-- 收藏命中（新 A：全局搜索覆盖收藏）：与人员 / 消息并列，点一下进收藏详情。 -->
        <template v-if="favoriteHits.length">
          <template v-if="scope === 'all' || scope === 'favorites'">
            <p class="flex shrink-0 items-center gap-1.5 px-3 pb-1 pt-2 text-caption font-medium text-[var(--gosslan-text-2)]">
              <Icon name="star" class="h-3.5 w-3.5 shrink-0" />
              {{ t("search.favoritesSection") }}
              <span class="text-[var(--gosslan-text-2)]">{{ favoriteHits.length }}</span>
            </p>
            <button
              v-for="(f, fi) in favoriteHits"
              :key="f.id"
              type="button"
              :data-favorite-hit="fi"
              :data-local-row="localOffset('favorites') + fi"
              class="gosslan-result-row flex items-center gap-2.5 px-3 py-2 text-left transition coarse:min-h-11"
              :class="localActive === localOffset('favorites') + fi
                ? 'gosslan-row-selected'
                : 'hover:bg-[var(--gosslan-list-hover)]'"
              :title="f.title"
              :aria-label="`${t('search.favoriteOpen')}${f.title}`"
              @click="openFavorite(f.id)"
            >
              <Icon name="star" class="h-4 w-4 shrink-0 text-[var(--gosslan-text-2)]" />
              <span class="min-w-0 flex-1">
                <span class="block truncate text-body text-[var(--gosslan-text)]" :title="f.title" v-html="highlightText(f.title, localKeyword)"></span>
                <span v-if="f.sub" class="block truncate text-caption text-[var(--gosslan-text-2)]" :title="f.sub"><HighlightText :text="f.sub" :keyword="localKeyword" /></span>
              </span>
            </button>
            <div class="mx-3 my-1 border-t border-[var(--gosslan-divider)]"></div>
          </template>
        </template>
        <!-- 任务命中（全局搜索的第三个数据源）：与人员 / 收藏 / 消息并列，点一下进群并定位到这条任务。 -->
        <template v-if="todoHits.length">
          <template v-if="scope === 'all' || scope === 'todos'">
            <p class="flex shrink-0 items-center gap-1.5 px-3 pb-1 pt-2 text-caption font-medium text-[var(--gosslan-text-2)]">
              <Icon name="list-todo" class="h-3.5 w-3.5 shrink-0" />
              {{ t("search.todosSection") }}
              <span class="text-[var(--gosslan-text-2)]">{{ todoHits.length }}</span>
            </p>
            <button
              v-for="(td, ti) in todoHits"
              :key="td.msgId"
              type="button"
              :data-todo-hit="ti"
              :data-local-row="localOffset('todos') + ti"
              class="gosslan-result-row flex items-center gap-2.5 px-3 py-2 text-left transition coarse:min-h-11"
              :class="localActive === localOffset('todos') + ti
                ? 'gosslan-row-selected'
                : 'hover:bg-[var(--gosslan-list-hover)]'"
              :title="td.sub ? t('search.todoTitle', { name: td.title, sub: td.sub }) : td.title"
              :aria-label="`${t('search.todoOpen')}${td.title}`"
              @click="openTodo(td)"
            >
              <Icon name="list-todo" class="h-4 w-4 shrink-0 text-[var(--gosslan-text-2)]" />
              <span class="min-w-0 flex-1">
                <span class="block truncate text-body text-[var(--gosslan-text)]" :title="td.title" v-html="highlightText(td.title, localKeyword)"></span>
                <span v-if="td.sub" class="block truncate text-caption text-[var(--gosslan-text-2)]" :title="td.sub"><HighlightText :text="td.sub" :keyword="localKeyword" /></span>
              </span>
            </button>
            <div class="mx-3 my-1 border-t border-[var(--gosslan-divider)]"></div>
          </template>
        </template>
      </div></OverlayScroll>

      <!-- 右栏（仅消息范围显示；其它范围左栏独占整宽） -->
      <div v-if="showMessagePane" class="flex min-w-0 flex-1 flex-col">
        <div class="flex h-10 shrink-0 items-center gap-2 border-b border-[var(--gosslan-divider)] px-4">
          <!-- 右栏是「**某个人/群的消息**」这一侧 ⇒ 头部自报身份：
               ① 当前会话名（用户 2026-11-20：搜 15 时分不清这些消息是谁说的）；
               ② 该会话的命中条数（不是全库总数 —— 全库总数在左栏分区标题上）。 -->
          <span
            v-if="activeGroup"
            class="min-w-0 shrink-0 max-w-[45%] truncate text-body font-medium text-[var(--gosslan-text)]"
            :title="activeGroup.name"
          >{{ activeGroup.name }}</span>
          <span
            v-if="searching"
            class="inline-flex shrink-0 items-center gap-1 text-caption text-[var(--gosslan-text-2)]"
            role="status"
          >
            <Spinner decorative size-class="h-3 w-3" />
            {{ t("search.searching") }}
          </span>
          <span
            class="min-w-0 flex-1 truncate text-caption text-[var(--gosslan-text-2)]"
            :title="keyword.trim() ? (searchError ? t('search.fail') : t('search.header', { n: activeGroup?.total ?? 0, kw: resultKeyword })) : t('search.hint')"
          >
            {{ keyword.trim() ? (searchError ? t("search.fail") : t("search.header", { n: activeGroup?.total ?? 0, kw: resultKeyword })) : t("search.hint") }}
          </span>
          <button
            v-if="activeGroup"
            data-search-enter-chat
            class="tap-safe flex shrink-0 items-center gap-1 text-body text-[var(--gosslan-accent-ink)] transition hover:opacity-80"
            :title="t('search.enterChatHint')"
            :aria-label="t('search.enterChatHint')"
            @click="enterChat"
          >
            {{ t("search.enterChat") }}
            <Icon name="chevron-right" class="h-3.5 w-3.5" />
          </button>
        </div>
        <OverlayScroll ref="listOs" class="gosslan-scroll min-h-0 flex-1 py-3">
          <p
            v-if="activeGroup?.messages.length"
            class="px-2 pb-2 text-caption text-[var(--gosslan-text-2)]"
          >
            {{ t("search.hitHint") }}
          </p>
          <!-- 每一条命中都是独立按钮：点哪条就打开会话并定位到那条消息（同会话多条各自独立）。
               以前只有右上角「进入聊天」一个入口，且它固定跳高亮项 ⇒ 用户只能进会话、找不到具体那条。 -->
          <button
            v-for="(m, hi) in activeGroup?.messages ?? []"
            :key="m.msg_id"
            type="button"
            :id="`search-hit-${hi}`"
            :data-hit="hi"
            :data-msg="m.msg_id"
            @click="openHit(hi)"
            :aria-current="hi === activeIdx ? 'true' : undefined"
            :title="t('search.jumpToHit')"
            class="gosslan-result-row flex w-full gap-2.5 rounded-[var(--gosslan-radius-md)] px-2 py-2.5 text-left transition coarse:min-h-11"
            :class="hi === activeIdx
              ? 'bg-[var(--gosslan-hover)]'
              : 'hover:bg-[var(--gosslan-list-hover)]'"
          >
            <MessageAvatar :id="m.sender_id" :name="m.sender_name" />
            <div class="min-w-0 flex-1">
              <div class="flex items-baseline gap-2">
                <span
                  v-if="activeGroup && showSender(activeGroup)"
                  class="min-w-0 truncate text-meta text-[var(--gosslan-text-2)]"
                  :title="m.sender_name"
                >
                  {{ m.sender_name }}
                </span>
                <span class="ml-auto shrink-0 text-caption text-[var(--gosslan-text-2)]">{{ fmtTimeDivider(m.ts, t, currentLocale()) }}</span>
              </div>
              <div
                class="mt-0.5 line-clamp-3 gosslan-selectable whitespace-pre-wrap break-words text-body leading-relaxed text-[var(--gosslan-text)]"
                v-html="highlightText(cellText(m), resultKeyword)"
              ></div>
            </div>
          </button>
          <p
            v-if="activeGroup && activeGroup.total > activeGroup.messages.length"
            class="py-3 text-center text-caption text-[var(--gosslan-text-2)]"
          >
            {{ t("search.more", { n: activeGroup.total - activeGroup.messages.length }) }}
          </p>
        </OverlayScroll>
      </div>
    </div>
    </div>
  </BaseModal>
</template>
