<script setup lang="ts">
/**
 * 收藏面板（仿 PC 微信）。
 *
 * ## 布局
 * PC 微信的收藏是「左列表 + 右详情」：左边一条条摘要，点一条在右边看全文 / 大图 / 文件卡片；
 * 顶部有搜索，下面有类型筛选（全部 / 文本 / 图片 / 文件）。移动端没有横向空间，
 * 退化成"列表 → 详情"两级（详情里给返回）。
 *
 * ## 数据来源与"为什么不用 useMessageFile"
 * 数据是 `chat.favorites`（后端 `favorites` 表），与消息列表无关 —— 收藏是**独立存储**：
 * 原消息删了、会话删了、缓存清了，收藏里的内容都还在（媒体在收藏时被复制到收藏目录）。
 * 因此图片预览走 `utils/favoritePreview`（按**收藏 id** 读副本），打开/另存走
 * `utils/localFile` 的**路径**入参。`useMessageFile` 是按 msg_id 反查消息表的，
 * 原消息没了就什么都读不到 —— 恰好是收藏要覆盖的场景。
 *
 * ## 浮层规则
 * 收藏页是**普通整页**（不再是 `BaseModal` Dialog），所以行菜单（`ContextMenu`）、图片查看
 * （普通全屏 `<button>`）、转发（`ForwardModal`，唯一的 Dialog）都可以直接压在它上面，互不冲突
 * —— 转发不再需要"先收面板再开"（那是旧版两个 Dialog 不能共存的约束）。
 * `ForwardModal` 必须写在页面根节点的**同级**：页面由 `v-if` 挂载，转发弹窗写进页面容器里
 * 会随页面一起卸载。
 */
import { computed, inject, nextTick, onMounted, onUnmounted, ref, watch } from "vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import SearchField from "@/components/ui/SearchField.vue";
import { refDebounced } from "@vueuse/core";
import { routeLocationKey, routerKey } from "vue-router";
import { pushRoute, replaceRoute } from "@/router/navigation";
import { DropdownMenuItem, DropdownMenuSeparator } from "reka-ui";
import { t } from "@/i18n";
import Spinner from "@/components/ui/Spinner.vue";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import { useImagePreviewStore } from "@/stores/useImagePreview";
import { useBackLayer } from "@/composables/useBackLayer";
import ContextMenu from "@/components/ContextMenu.vue";
import ForwardModal from "@/components/message/ForwardModal.vue";
import BackArrow from "@/components/ui/BackArrow.vue";
import DangerBtn from "@/components/ui/DangerBtn.vue";
import BaseModal from "@/components/BaseModal.vue";
import CharCounter from "@/components/ui/CharCounter.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import ClampedText from "@/components/ui/ClampedText.vue";
import NoteEditor from "./NoteEditor.vue";
import { decodeNote, noteLimit, noteText } from "@/utils/noteImages";
import HighlightText from "@/components/ui/HighlightText.vue";
import { detailText } from "@/composables/useErrorText";
import { useClipboard } from "@/composables/useClipboard";
import { fmtConversationTime } from "@/utils/time";
import { INPUT_DEFER_MS } from "@/utils/defer";
import { RECORD_TITLE_LIMIT, MAX_LIST_FILTER_KEYWORD_CHARS } from "@/utils/validation";
import { formatBytes } from "@/utils/format";
import { FILE_KIND_ICON_NAMES, extBadgeLabel, fileKindOf, fileKindStyle } from "@/utils/fileKind";
import { openLocalFile, saveLocalFile } from "@/utils/localFile";
import { dropFavoritePreview, favoritePreviewUrl, loadFavoritePreview, clearFavoritePreviews } from "@/utils/favoritePreview";
import { favoritePreviewCandidates, resetFavoritePreviewQueue } from "@/utils/favoritePreviewQueue";
import { mergeItemLine, mergeSummary, parseMergePayload } from "@/utils/mergeCard";
import { isStickerMeta, parseFileMeta } from "@/utils/fileMeta";
import { isForwardableKind, isKnownKind, isTransferKind, kindClass } from "@/utils/messageKinds";
import { isWindows } from "@/utils/platform";
import { cardCopyText } from "@/utils/cardText";
import {
  TODO_STATUS_LABEL_KEY, TODO_STATUS_PILL, isTodoStatus, type TodoImage, type TodoStatus, } from "@/utils/todos";
import TodoImageThumb from "@/components/TodoImageThumb.vue";
import Icon from "@/components/ui/Icon.vue";
import type { FavoriteEntry, FileMeta, MsgKind, SelfRecordImportStatus } from "@/types";
import {
  RECORD_TABS,
  compareRecordOrder,
  initialRecordDraft,
  isRecordEditConflict,
  isRecordNotFound,
  isUnfavoriteAction,
  latestRecordDraft,
  matchesRecordTab,
  recordOrigin,
  recordSearchCorpus,
  sourceLabelKey,
  type RecordDraft,
  type RecordTab,
} from "@/utils/personalRecords";
import { api } from "@/api";
import { storageGet, storageRemove, storageSet } from "@/utils/safeStorage";
import { createInitScope } from "@/utils/initScope";

const emit = defineEmits<{ (e: "close"): void }>();

const app = useAppStore();
const route = inject(routeLocationKey, null);
const router = inject(routerKey, null);
const chat = useChatStore();
/** 看图只有一个入口：统一的预览能力（桌面走单例窗口、移动走壳层覆盖层，让位逻辑在 store 里）。 */
const preview = useImagePreviewStore();
const { copyContent } = useClipboard();

/** 头部标题：选中某条收藏时显示该条标题（文本也要给正文，不能一律落到「文件」），否则显示收藏总数/标题。 */
const favTitle = computed(() => (active.value ? rowTitle(active.value) : headerTitle.value));

/** 统一返回：详情态先退回列表，列表态再关闭整个收藏层（与框架返回键一致）。 */
function onFavBack() {
  // 预览开着时先收预览（与任务详情/合并卡片同一套「只收最上面那层」；
  // `closeIfFrom` 保证只有这份相册确实是收藏给出去的才收，不误伤别的入口）。
  if (active.value) preview.closeIfFrom(favSource(active.value.id));
  if (router && route?.name === "favorite") {
    const back = (window.history.state as { back?: string | null } | null)?.back;
    if (back) router.back();
    else void replaceRoute(router, { name: "favorites" });
    return;
  }
  if (active.value) active.value = null;
  else emit("close");
}

/** 右侧详情当前看的那条（null = 未选中）。移动端用它切换两级视图。
 *  ⚠️ 必须声明在下面两个 `useBackLayer` **之前**：它们用 `watch(..., { immediate: true })`
 *  在 setup 里就同步求值，移动端 `app.isMobile` 为真时会立刻读 `active`；声明在后就是
 *  TDZ 崩溃（实测：移动端打开收藏页直接 `Cannot access 'active' before initialization`）。 */
const active = ref<FavoriteEntry | null>(null);
/** `active` 是否来自“当前已加载的列表行”（用于转发确认时区分“列表里被删了”与“深链按需取回”）。 */
const activeFromList = ref(true);

// 主窗口有路由：详情/列表的返回由 router 承载（/favorites/:favId → /favorites → 来源 tab）。
// 探针或没有 router 的挂载才保留手工栈；两条 active 互斥，层级天然正确。
if (!router) {
  useBackLayer(
    () => app.isMobile && active.value !== null,
    () => {
      active.value = null;
    },
  );
  useBackLayer(
    () => app.isMobile && active.value === null,
    () => emit("close"),
  );
}

type FilterKey = "all" | "text" | "image" | "file" | "card";
/** 类型筛选（与 PC 微信一致：全部 / 文本 / 图片 / 文件；卡片类是我们自己的：待办/投票/公告）。 */
const FILTERS: { key: FilterKey; label: string }[] = [
  { key: "all", label: "favorite.filterAll" },
  { key: "text", label: "favorite.filterText" },
  { key: "image", label: "favorite.filterImage" },
  { key: "file", label: "favorite.filterFile" },
  { key: "card", label: "favorite.filterCard" },
];

const loading = ref(false);
const failed = ref(false);
/** 至少完成过一次读取（成败都算）：无效 favId 的判据必须等它，否则启动瞬间会误杀合法深链。 */
const loadedOnce = ref(false);
const loadError = ref("");
/** 搜索关键词（在标题 / 正文 / 文件名里找）。 */
const keyword = ref("");
/**
 * 搜索用的是**防抖之后**的值：这个 computed 每行还要 `JSON.parse` 一次内容快照，
 * 收藏上百条时按原值每键重算一次就是输入框掉字的来源（120ms 与其它搜索框同一口径）。
 */
const query = refDebounced(keyword, INPUT_DEFER_MS);
const filterKind = ref<FilterKey>("all");
/** 图片缩略图：收藏 id → objectURL（按需加载；删除时释放）。 */
const thumbs = ref<Record<string, string>>({});
const menu = ref<{ x: number; y: number; item: FavoriteEntry } | null>(null);
/** 待确认的移除动作：取消收藏（自聊已收藏）或显式删除记录。 */
const pendingRemove = ref<{ item: FavoriteEntry; intent: "unfavorite" | "delete" } | null>(null);
const menuReturnFocus = ref<HTMLElement | null>(null);
const removeReturnFocus = ref<HTMLElement | null>(null);
const forward = ref<FavoriteEntry | null>(null);
const forwardBusy = ref(false);
const forwardError = ref("");

const origin = ref<RecordTab>("all");
const sources = RECORD_TABS;
const originOf = recordOrigin;
const noteEditor = ref<InstanceType<typeof NoteEditor> | null>(null);
const readingImage = ref(false);
const activeNote = computed(() => {
  const f = active.value;
  if (!f) return null;
  if (f.edit?.body) return decodeNote(f.edit.body);
  return originOf(f) === "note" ? decodeNote(f.content) : null;
});
function readable(f: FavoriteEntry, text: string) {
  return originOf(f) === "note" || (!!f.edit?.body && text === f.edit.body) ? noteText(text, t("msg.image")) : text;
}
function hasPictures(f: FavoriteEntry) {
  if (f.kind !== "text" && f.kind !== "code") return false;
  const body = f.edit?.body || f.content;
  return (originOf(f) === "note" || body === f.edit?.body) && decodeNote(body).images.length > 0;
}
/**
 * 当前已加载的个人记录（服务端 keyset 分页 + 已附 `edit`/`available`）。
 *
 * 排序键与后端同一口径（编辑稿 `editedAt` 优先，否则 `favorited_at`；同值按 `id DESC` 破平局，
 * 见 `compareRecordOrder`），所以本地排序不会把跨页顺序打乱。
 */
const items = computed(() => [...chat.favorites].sort(compareRecordOrder));

/** 个人记录列表滚动容器：滚到底自动取下一页（同时提供显式「加载更多」按钮兜底/无障碍）。 */
const listScroll = ref<InstanceType<typeof OverlayScroll> | null>(null);
/** 当前筛选/搜索（也是请求后端分页的查询；轮询/事件刷新必须带上它）。 */
function currentQuery() {
  // 用输入框当前值而不是防抖后的 `query`：编辑保存后的重置会立刻把 keyword 清空再 load()，
  // 若读 `query` 会拿到 120ms 前的旧关键词，先按旧词拉一页再被迟到的防抖覆盖。
  return { origin: origin.value, kind: filterKind.value, keyword: keyword.value.trim() };
}
/** 是否有任何筛选/搜索在用：决定空结果是「还没有个人记录」还是「没有匹配的收藏」。 */
const hasActiveFilter = computed(
  () => origin.value !== "all" || filterKind.value !== "all" || !!keyword.value.trim(),
);
/** 当前条件下的总条数（后端 total；无分页元数据的替身回退到已加载条数）。 */
const totalCount = computed(() => chat.favoriteTotal ?? items.value.length);

const draft = ref<RecordDraft | null>(null);
const saving = ref(false);
/** 乐观锁冲突：另一窗口已写入新版本。草稿保留在编辑器里，可重载最新版（原草稿进备份）。 */
const conflict = ref(false);
/** 记录已被另一窗口显式删除：草稿保留，可另存为新笔记。 */
const recordMissing = ref(false);
/** 重新载入最新版前暂存的本机草稿（内存 + safeStorage 持久化，可一键恢复）。 */
const draftBackup = ref<{ title: string; body: string } | null>(null);
let initialDraft = "";

function draftBackupKey(id: string): string {
  return `gosslan.record-draft.${id}`;
}
function readDraftBackup(id: string | null): { title: string; body: string } | null {
  if (!id) return null;
  const raw = storageGet(draftBackupKey(id));
  if (!raw) return null;
  try {
    const parsed = JSON.parse(raw) as { title?: unknown; body?: unknown };
    if (typeof parsed.title !== "string" || typeof parsed.body !== "string") return null;
    return { title: parsed.title, body: parsed.body };
  } catch {
    return null;
  }
}
function storeDraftBackup(id: string | null, value: { title: string; body: string }) {
  draftBackup.value = value;
  if (!id) return;
  // 走 safeStorage 唯一出口：存储不可用/配额满时只少一份跨窗口备份，内存里那份仍可恢复。
  storageSet(draftBackupKey(id), JSON.stringify(value));
}
function clearDraftBackup(id: string | null) {
  draftBackup.value = null;
  if (!id) return;
  storageRemove(draftBackupKey(id));
}

function editRecord(f?: FavoriteEntry) {
  const saved = f?.edit;
  // 文本/代码用原文当正文；图片/文件/合并/卡片用可读标题、正文留空（不把 JSON 载荷灌进正文）。
  draft.value = {
    id: f?.id ?? null,
    ...initialRecordDraft(f, saved, f ? rowTitle(f) : ""),
  };
  initialDraft = JSON.stringify(draft.value);
  conflict.value = false;
  recordMissing.value = false;
  draftBackup.value = readDraftBackup(f?.id ?? null);
}
function closeDraft() {
  draft.value = null;
  readingImage.value = false;
  conflict.value = false;
  recordMissing.value = false;
  draftBackup.value = null;
}
function discardDraft() {
  if (saving.value) return;
  if (JSON.stringify(draft.value) === initialDraft || window.confirm(t("records.discard"))) closeDraft();
}
async function saveDraft() {
  if (!draft.value || saving.value) return;
  if (readingImage.value) return;
  const { id, title, body, revision } = draft.value;
  if (new TextEncoder().encode(body).length > noteLimit) {
    app.toast(t("records.imageLimit"), "error");
    return;
  }
  saving.value = true;
  conflict.value = false;
  recordMissing.value = false;
  try {
    const key = await api.savePersonalRecord(id, title, body, revision);
    clearDraftBackup(id);
    closeDraft();
    // 编辑/新建后回到「全部 + 无搜索」的首页：刚编辑的记录按 editedAt 排最前，必须能看到。
    await resetAndLoad();
    const record = items.value.find(f => f.id === key);
    if (record) {
      selectItem(record);
    } else {
      // 刚编辑的记录可能不在第一页（深链打开、或排序键未如预期前移）：按 id 单条取回并选中，
      // 不能默默停在旧详情/列表上。
      const fetched = await chat.fetchFavoriteRecord(key).catch(() => null);
      if (fetched) selectItem(fetched);
    }
  } catch (error) {
    // 任何失败都保留草稿：冲突/记录被删给可恢复入口，其余交给 toast + 重试。
    if (isRecordEditConflict(error)) conflict.value = true;
    else if (isRecordNotFound(error)) recordMissing.value = true;
    else app.toastError(error, t("records.saveError"));
  } finally {
    saving.value = false;
  }
}

/** 冲突后重载最新版本：先把本机草稿备份下来，再换成服务端最新稿（revision 随之更新）。 */
async function reloadLatest() {
  if (!draft.value || saving.value || readingImage.value) return;
  const id = draft.value.id;
  const localDraft = { title: draft.value.title, body: draft.value.body };
  // 冲突来源可能是另一窗口的编辑：按 id 单条取最新稿（深链/被当前筛选排除的记录也能重载），
  // 不再依赖“它恰好还在已加载的页里”。这里**直接读后端**，不能走 store 的本地缓存：
  // 冲突正是因为本地页里的编辑稿已经旧了。
  let f: FavoriteEntry | null;
  try {
    f = id ? await api.getFavoriteRecord(id) : null;
  } catch (error) {
    app.toastError(error, t("records.reloadFailed"));
    return;
  }
  if (!id) return;
  if (!f) {
    // 记录已被显式删除：保留草稿，转为「另存为新笔记」的恢复入口。
    recordMissing.value = true;
    conflict.value = false;
    return;
  }
  const latest = f.edit;
  if (!latest) {
    app.toast(t("records.reloadFailed"), "error");
    return;
  }
  storeDraftBackup(id, localDraft);
  draft.value = { id, ...latestRecordDraft(f, latest, rowTitle(f)) };
  initialDraft = JSON.stringify(draft.value);
  conflict.value = false;
  recordMissing.value = false;
  if (active.value?.id === id) {
    active.value = f;
    activeFromList.value = false;
  }
  app.toast(t("records.draftKept"), "info");
}

/** 把备份的本机草稿放回编辑器（revision 仍是重载后的最新版，保存会显式覆盖最新版）。 */
function restoreDraft() {
  if (!draft.value || !draftBackup.value || saving.value || readingImage.value) return;
  draft.value = { ...draft.value, title: draftBackup.value.title, body: draftBackup.value.body };
  clearDraftBackup(draft.value.id);
  conflict.value = false;
  recordMissing.value = false;
  app.toast(t("records.draftRestored"), "info");
}

/** 记录被另一窗口删除：把保留的草稿另存为新笔记（新 id / revision 0）。 */
async function saveDraftAsNew() {
  if (!draft.value || saving.value || readingImage.value) return;
  const previousId = draft.value.id;
  draft.value = { ...draft.value, id: null, revision: 0 };
  recordMissing.value = false;
  conflict.value = false;
  draftBackup.value = null;
  // 原记录已不存在：旧备份没有恢复目标，落成新笔记后由正常保存流程清掉。
  if (previousId) {
    storageRemove(draftBackupKey(previousId));
  }
  await saveDraft();
}

/** 收藏详情是页面级路由：/favorites/:favId。桌面与移动共用，返回由路由承载。 */
const routeFavId = computed(() =>
  route?.name === "favorite" ? String(route.params.favId ?? "") : "",
);

/** 正在按 id 解析深链目标（同一 id 不重复发 IPC）。 */
let resolvingRouteId = "";

/**
 * 深链目标不在已加载页里（第 N 页 / 被当前筛选排除）：按 id 单条取回。
 * 明确不存在才回列表并提示；读取失败保留地址（不把“读不到”误判成“不存在”）。
 */
async function resolveRouteRecord(id: string) {
  if (!router || resolvingRouteId === id) return;
  resolvingRouteId = id;
  try {
    const rec = await chat.fetchFavoriteRecord(id);
    if (routeFavId.value !== id) return;
    if (rec) {
      active.value = rec;
      activeFromList.value = false;
      return;
    }
    app.toast(t("favorite.notFound"), "info");
    void replaceRoute(router, { name: "favorites" });
  } catch {
    // 读取失败：保留地址，下次列表变化/重试时再解析。
  } finally {
    if (resolvingRouteId === id) resolvingRouteId = "";
  }
}

watch(
  routeFavId,
  (id) => {
    if (route?.name === "favorites") active.value = null;
    // 切到另一条深链目标：先清掉旧详情，等列表/单条取回到位（避免短暂显示上一条）。
    else if (id && active.value?.id !== id) active.value = null;
  },
  { immediate: true },
);

/**
 * 路由 ↔ 详情同步：
 *  · 目标在当前已加载页里 ⇒ 直接用列表行（含最新编辑稿/available）；
 *  · 不在页里（深链/翻页外/被筛选排除）⇒ 等首轮读取完成后按 id 单条取回，不判死刑；
 *  · 只有单条取回明确为 null 才回收藏列表并提示（保持地址与选中真相一致）。
 * 读取失败时不跳（保留重试入口），避免把「读不到」误判成「不存在」。
 */
watch(
  [routeFavId, items, loadedOnce, failed],
  () => {
    if (!router || !route || route.name !== "favorite") return;
    const id = routeFavId.value;
    if (!id) return;
    const found = items.value.find((f) => f.id === id);
    if (found) {
      active.value = found;
      activeFromList.value = true;
      return;
    }
    if (!loadedOnce.value || failed.value) return;
    void resolveRouteRecord(id);
  },
  { immediate: true },
);

/** 页头标题（有收藏数时显示条数，否则显示「收藏」）。 */
const headerTitle = computed(() =>
  totalCount.value ? t("favorite.count", { n: totalCount.value }) : t("favorite.title"),
);

async function load() {
  // 只有首轮读取用整页 Spinner；筛选/搜索/编辑/删除后的刷新保留页面（尤其是搜索框，
  // 否则防抖一触发整页卸载输入框、焦点与后续键入全丢）。请求回来前保留旧页，随后整体替换。
  const initialLoad = !loadedOnce.value;
  if (initialLoad) loading.value = true;
  failed.value = false;
  try {
    await chat.refreshFavorites(currentQuery());
    loadError.value = "";
    void nextTick(() => listScroll.value?.scrollToTop?.());
  } catch (e) {
    failed.value = true;
    loadError.value = detailText(e);
  } finally {
    loading.value = false;
    loadedOnce.value = true;
  }
}

/**
 * 筛选/搜索/编辑/删除后重置到「当前查询的首页」：分页游标作废，列表从第一条重新加载。
 * 筛选变化由 watcher 触发；编辑保存后的整体重置走 `resetAndLoad`（避免 watcher 重复打）。
 */
let suppressAutoReload = false;
watch([origin, filterKind, query], () => {
  if (suppressAutoReload) return;
  void load();
});

/** 保存编辑后重置到「全部 + 无搜索」首页，只发一次加载。 */
async function resetAndLoad() {
  suppressAutoReload = true;
  origin.value = "all";
  keyword.value = "";
  filterKind.value = "all";
  await nextTick();
  suppressAutoReload = false;
  await load();
}

/** 滚到底自动取下一页（页面较短时用户点底部「加载更多」按钮）。 */
async function loadMore() {
  if (chat.favoritesLoadingMore || !chat.favoriteHasMore) return;
  await chat.loadMoreFavorites();
}
function onListScroll() {
  const scroller = listScroll.value;
  if (!scroller || typeof scroller.isAtBottom !== "function") return;
  if (scroller.isAtBottom(160)) void loadMore();
}

/**
 * 自聊旧历史补录进度（后端后台分批跑）：
 * 打开面板时订阅 `personal-records-changed`，并在事件之外再兜一层轮询：
 * `running=true` 或还有非失败项（`pending > failed`）时继续；`pending` 包含历史失败项，
 * 所以 `!running && pending > 0 && pending === failed` 是「只剩失败项」—— 停止自动轮询、
 * 提示可重试（重试 = 调 listFavorites 重新排程失败项），绝不无限轮询。
 */
const importStatus = ref<SelfRecordImportStatus | null>(null);
const selfImportRetrying = ref(false);
const importActive = computed(() => {
  const s = importStatus.value;
  return !!s && s.pending > 0 && (s.running || s.pending > s.failed);
});
const importBlocked = computed(() => {
  const s = importStatus.value;
  return !!s && !s.running && s.pending > 0 && s.pending === s.failed;
});
const importPending = computed(() => selfImportRetrying.value || importActive.value);
let selfImportTimer: ReturnType<typeof setTimeout> | null = null;
let selfImportInFlight = false;
/** 重试后短暂强制轮询（覆盖分页读取排程失败项到 running 翻 true 之间的竞态）。 */
let selfImportRetryBoost = 0;
let disposed = false;
/** 订阅/轮询的卸载全部交给 initScope：迟到拿到的 unlisten 会被就地执行。 */
const importScope = createInitScope();
importScope.onDispose(() => {
  disposed = true;
  if (selfImportTimer !== null) {
    clearTimeout(selfImportTimer);
    selfImportTimer = null;
  }
});

function scheduleSelfImportPoll(delay = 1200) {
  if (disposed || selfImportTimer !== null) return;
  selfImportTimer = setTimeout(() => {
    selfImportTimer = null;
    void pollSelfImport();
  }, delay);
}

async function pollSelfImport(force = false) {
  if (disposed || selfImportInFlight) return;
  if (typeof api.selfRecordImportStatus !== "function") return;
  selfImportInFlight = true;
  try {
    const status = await api.selfRecordImportStatus();
    if (disposed) return;
    importStatus.value = status;
    const boosted = force || selfImportRetryBoost > 0;
    if (selfImportRetryBoost > 0) selfImportRetryBoost -= 1;
    // 失败项重试的短窗口之外，只有「在跑」或「还有能推进的项」才继续。
    if (status.pending > 0 && (status.running || status.pending > status.failed || boosted)) {
      try {
        await chat.refreshFavorites(currentQuery());
      } catch {
        // 读失败不打断面板；下一轮轮询/事件再试。
      }
      if (!disposed) scheduleSelfImportPoll();
    }
  } catch {
    // 状态读取失败（非 Tauri 环境/命令失败）不影响面板主流程。
  } finally {
    selfImportInFlight = false;
  }
}

/** 失败项重试：分页读取（list_favorites_page）会重新排程失败名单；随后短暂强制轮询直到进度变化。 */
async function retrySelfImport() {
  if (selfImportRetrying.value || disposed) return;
  selfImportRetrying.value = true;
  selfImportRetryBoost = 3;
  try {
    await chat.refreshFavorites(currentQuery());
  } catch {
    // 本次读取失败也照常拉状态轮询：后端可能已在重试。
  } finally {
    selfImportRetrying.value = false;
  }
  void pollSelfImport(true);
}

async function onRecordsChanged() {
  if (disposed) return;
  try {
    await chat.refreshFavorites(currentQuery());
  } catch {
    // ignore; 轮询会继续兜底
  }
  void pollSelfImport();
}

// 每次进入页面都重拉：页面不在时用户可能在别处收藏过（消息菜单），缓存旧快照会少条目。
// 组件由 v-if 挂载，挂载即代表"刚打开"，各 ref 初始都是 null（干净状态），直接拉一次即可。
onMounted(() => {
  void load();
  void pollSelfImport();
  const subscribe = api.onPersonalRecordsChanged;
  if (typeof subscribe === "function") {
    try {
      void Promise.resolve(subscribe.call(api, () => void onRecordsChanged()))
        .then((off) => {
          importScope.onDispose(() => off());
        })
        .catch(() => {});
    } catch {
      // 非 Tauri 环境/测试替身没有事件通道：靠轮询兜底。
    }
  }
});

// 面板关闭（组件卸载）：停掉补录轮询与事件订阅，并放掉本面板用过的预览 objectURL。
// 为什么必须在这里：`dropFavoritePreview` 原先只在"删单条收藏"时调用，而关面板
// 只是卸载组件、缓存仍挂在模块上 ⇒ 看过一屏收藏图再关掉，那几十 MB 一直留着
// （收藏的图往往是原图大小，这是这份独立缓存最大的泄漏面）。
// 判据：面板由 `v-else-if` 挂载 ⇒ 关闭必然走卸载，onUnmounted 是唯一不漏的挂钩点。
onUnmounted(() => {
  importScope.dispose();
  clearFavoritePreviews();
});

/** 单条收藏里参与搜索的文本。 */
function searchText(f: FavoriteEntry): string {
  if (f.kind === "text" || f.kind === "code") return f.content;
  if (f.kind === "merge") {
    const p = parseMergePayload(f.content);
    if (!p) return mergeSummary(f.content);
    return [p.title, ...p.items.map((i) => `${i.sender} ${mergeItemLine(i)}`)].join(" ");
  }
  // 卡片类（待办/投票/公告）：按用户 2026-09-21 的"无害改法"放进了收藏，搜索也要覆盖
  const card = cardText(f);
  if (card !== null) return card;
  return metaOf(f)?.name ?? "";
}

/**
 * 卡片类收藏（待办/投票/群公告）的**标题行**（列表行与详情标题共用）。
 * 完整文字形态走 `cardCopyText`（与消息右键的「复制」同一份实现，见 utils/cardText）。
 */
function cardText(f: FavoriteEntry): string | null {
  const full = cardCopyText(f.kind, f.content);
  if (!full) return null;
  // 去掉「群任务：」这类前缀与换行，给列表一行干净的标题
  const first = full.split("\n")[0] ?? "";
  const cut = first.indexOf("：");
  return (cut >= 0 ? first.slice(cut + 1) : first).trim() || t("favorite.untitled");
}

/**
 * 搜索 + 筛选后的列表。
 *
 * P1-08 起排序/分类/类型/搜索都先由后端 SQL 在**全量**记录上完成（keyset 分页），这里只对
 * 已加载的当前页做同一口径的防御性复筛：语料 = 原文 `content` + 编辑稿标题/正文 + 文件展示名，
 * 与后端 `list_favorites_page` 的 SQL 一致 —— 不能只认前端“人话摘要”，否则会把后端
 * 依据 content 命中的卡片/合并转发记录误过滤掉（静默漏项）。
 */
const filtered = computed(() => {
  const kw = query.value.trim().toLowerCase();
  const byKind = (f: FavoriteEntry) => {
    if (filterKind.value === "all") return true;
    // 合并转发按"文本"归类：它的内容就是一段文字记录（筛选里没有单独的"聊天记录"档）
    if (filterKind.value === "text") return f.kind === "text" || f.kind === "code" || f.kind === "merge";
    // 卡片类：待办/投票/群公告（与 forwardable/favoritable 的白名单同一判据）
    if (filterKind.value === "card") return kindClass(f.kind) === "card";
    return f.kind === filterKind.value;
  };
  return items.value.filter((f) => {
    if (!matchesRecordTab(f, origin.value)) return false;
    if (!byKind(f)) return false;
    if (!kw) return true;
    // 原文快照、文件名、编辑稿标题与正文都参与匹配（编辑稿不回写原文，但两边都能搜到）。
    const fileName =
      f.kind === "file" || f.kind === "image" ? (parseFileMeta(f.content)?.name ?? "") : "";
    return recordSearchCorpus(f, f.content, fileName).join(" ").toLowerCase().includes(kw);
  });
});

/** 收藏里的 content 快照（图片/文件是 `{name,path,size,subtype}` 那段 JSON）。 */
function metaOf(f: FavoriteEntry): FileMeta | null {
  if (f.kind !== "image" && f.kind !== "file") return null;
  // 走唯一一份 `parseFileMeta`：名字经过读取侧清洗（控制/bidi/零宽/折叠空白/字节上限），
  // 类型不对/空名/畸形载荷与消息气泡同口径。收藏清单里的 `f.content` 可能来自对端/旧版本。
  const m = parseFileMeta(f.content);
  if (!m) return null;
  return {
    name: m.name ?? t("common.file"),
    path: m.path ?? f.media_path ?? "",
    size: m.size ?? f.media_size,
    subtype: m.subtype ?? (f.kind === "image" ? "image" : "file"),
  };
}

function displayName(f: FavoriteEntry): string {
  return metaOf(f)?.name ?? t("common.file");
}

/** 列表行的标题（PC 微信那种"一行标题 + 一行摘要"）。 */
function rowTitle(f: FavoriteEntry): string {
  const edit = f.edit;
  if (edit?.title || edit?.body) return edit.title || readable(f, edit.body).slice(0, 60);
  // 未知 kind（对端 Gosslan 比本机新）的载荷是 JSON：既不能原样显示，也不能落到
  // `displayName()` 的兜底 —— 那等于给一条不认识的东西编一个"文件"身份。
  if (!isKnownKind(f.kind)) return t("msg.preview.unsupported");
  // 卡片类（待办/投票/公告）：用户 2026-09-21 的"无害改法"放进收藏 ⇒ 这里要能正常显示
  const card = cardText(f);
  if (card !== null) return card.slice(0, 40) || t("favorite.untitled");
  if (f.kind === "text" || f.kind === "code") {
    const one = readable(f, f.content).replace(/\s+/g, " ").trim();
    return one.slice(0, 40) || t("favorite.untitled");
  }
  if (f.kind === "merge") return parseMergePayload(f.content)?.title || t("merge.title");
  return displayName(f);
}

/**
 * 详情面板里那条收藏的"卡片文字形态"（待办=标题、投票=问题、公告=文本）；非卡片类为空。
 * 与列表行共用同一份 `cardText`，避免两处漂移。
 */
const activeCardText = computed(() => (active.value ? cardText(active.value) : null));

/** 卡片收藏的完整载荷（待办/投票/公告）；非卡片类为空对象。 */
const activeCardPayload = computed<Record<string, unknown>>(() => {
  const f = active.value;
  if (!f || kindClass(f.kind) !== "card") return {};
  try {
    const p = JSON.parse(f.content) as unknown;
    return p && typeof p === "object" ? (p as Record<string, unknown>) : {};
  } catch {
    return {};
  }
});

/**
 * 卡片收藏里带的图片（目前只有待办载荷有 `images`，每项是 `TodoImage`，字节按 sha256/cid 取）。
 * ⚠️ 收藏**详情**此前只渲染了卡片的文字 ⇒ 群任务的图片不显示（用户 2026-09-21：
 * 「收藏的详情里群任务图片不显示，你要做就做完整」）。这里复用 `TodoImageThumb`
 * —— 它自带 cid 读取 + 退避重试，与聊天里任务卡的表现完全一致。
 */
const activeCardImages = computed<TodoImage[]>(() => {
  const imgs = activeCardPayload.value.images;
  if (!Array.isArray(imgs)) return [];
  return imgs.filter(
    (x): x is TodoImage => !!x && typeof x === "object" && typeof (x as TodoImage).sha256 === "string",
  );
});

/** 待办的描述（没有就空串）；投票用不到。 */
const activeCardDesc = computed(() => {
  const d = activeCardPayload.value.description;
  return typeof d === "string" ? d.trim() : "";
});

/** 待办的状态胶囊（没有 status 字段时为空）。 */
const activeCardStatus = computed(() =>
  active.value && active.value.kind === "todo" && isTodoStatus(activeCardPayload.value.status)
    ? (activeCardPayload.value.status as TodoStatus)
    : null,
);

/** 投票的选项（只读展示）。 */
const activePollOptions = computed<string[]>(() => {
  const opts = activeCardPayload.value.options;
  return Array.isArray(opts) ? opts.filter((x): x is string => typeof x === "string") : [];
});

/** 列表行的摘要（标题之外再给一行，便于在列表里分辨）。 */
function rowSubtitle(f: FavoriteEntry): string {
  if (f.edit?.body) {
    const body = noteText(f.edit.body, t("msg.image")).replace(/\s+/g, " ").trim();
    if (f.edit.title) return body.slice(0, 100);
    return body.length > 60 ? `…${body.slice(60, 120)}` : "";
  }
  // 与 rowTitle 同一判据：不认识就不给任何"看起来像内容"的东西（载荷是 JSON）
  if (!isKnownKind(f.kind)) return "";
  const card = cardText(f);
  if (card !== null) return card.length > 40 ? `…${card.slice(40, 100)}` : "";
  if (f.kind === "text" || f.kind === "code") {
    const one = readable(f, f.content).replace(/\s+/g, " ").trim();
    return one.length > 40 ? `…${one.slice(40, 100)}` : "";
  }
  if (f.kind === "merge") return mergeSummary(f.content);
  const size = metaOf(f)?.size ?? f.media_size;
  return size > 0 ? formatBytes(size) : "";
}

function kindIcon(f: FavoriteEntry) {
  if (f.kind === "todo") return "list-todo";
  if (f.kind === "poll") return "bar-chart3";
  if (f.kind === "announcement") return "megaphone";
  if (f.kind === "merge") return "scroll-text";
  if (f.kind === "image" || f.kind === "file") return FILE_KIND_ICON_NAMES[fileKindOf(displayName(f))];
  return f.kind === "code" ? "code" : "align-left";
}

function kindStyle(f: FavoriteEntry) {
  if (f.kind === "image" || f.kind === "file") {
    // 与群文件面板同一份配色实现（`utils/fileKind::fileKindStyle`）
    return fileKindStyle(displayName(f), app.dark);
  }
  return {
    backgroundColor: "color-mix(in srgb, var(--gosslan-text-2) 12%, transparent)",
    color: "var(--gosslan-text-2)",
  };
}

/** 行数据一次算好：旧模板每行要调 8 次 rowTitle/rowSubtitle/kindStyle/kindIcon。 */
const rows = computed(() =>
  filtered.value.map((f) => ({
    f,
    title: rowTitle(f),
    subtitle: rowSubtitle(f),
    icon: kindIcon(f),
    style: kindStyle(f),
  })),
);

function senderName(f: FavoriteEntry): string {
  return chat.nicknameOf(f.sender_id);
}

/** 合并转发的详情行（在收藏详情里直接展开，不再套一层弹窗）。 */
const activeMergeItems = computed(() => {
  const f = active.value;
  if (!f || f.kind !== "merge") return [];
  return parseMergePayload(f.content)?.items ?? [];
});

/**
 * 图片缩略图按需加载：只对"副本还在这台机器上"的图片收藏读字节。
 *
 * 两条约束（审计 P2）：① **并发上限** —— 一次性对几百张图发起 IPC 会把主线程压住；
 * ② 回包只**写自己那一格**（`thumbs.value[id] = url`），不再整体替换对象 ——
 * 旧写法每次回包都让 `thumbs` 换引用，watch 重跑 + 全表重渲 ⇒ O(n²) 次 patch。
 */
const PREVIEW_CONCURRENCY = 3;
let previewQueue: FavoriteEntry[] = [];
let previewSeen = new Set<string>();
const previewInFlight = new Set<string>();
let previewsInFlight = 0;
let previewScopeKey = "";

function pumpPreviews() {
  while (previewsInFlight < PREVIEW_CONCURRENCY && previewQueue.length > 0) {
    const f = previewQueue.shift();
    if (!f) break;
    previewsInFlight += 1;
    previewInFlight.add(f.id);
    void loadFavoritePreview(f.id, displayName(f))
      .then((r) => {
        if (r.url) thumbs.value[f.id] = r.url;
      })
      .finally(() => {
        previewsInFlight -= 1;
        previewInFlight.delete(f.id);
        pumpPreviews();
      });
  }
}

watch(
  [filtered, thumbs],
  ([list]) => {
    const scopeKey = list.map((f) => f.id).join("\u0000");
    if (scopeKey !== previewScopeKey) {
      const reset = resetFavoritePreviewQueue(previewQueue, previewSeen, previewInFlight);
      previewQueue = reset.queue;
      previewSeen = reset.seen;
      previewScopeKey = scopeKey;
    }
    // 只扫描当前筛选结果；已发 IPC 的在途计数不归零，切回来也不会重复发。
    const images = list.filter((f) => f.kind === "image" && f.available);
    for (const f of favoritePreviewCandidates(images, thumbs.value, previewSeen)) {
      previewSeen.add(f.id);
      previewQueue.push(f);
    }
    pumpPreviews();
  },
  { immediate: true },
);

function openMenuAt(e: MouseEvent, f: FavoriteEntry) {
  menuReturnFocus.value = e.currentTarget instanceof HTMLElement ? e.currentTarget : null;
  // 右键：菜单落在**鼠标处**；移动端「⋯」的 clientX/Y 往往是 0，只能按按钮位置算。
  if (e.type === "contextmenu") {
    menu.value = { x: e.clientX, y: e.clientY, item: f };
    return;
  }
  const rect = (e.currentTarget as HTMLElement | null)?.getBoundingClientRect();
  menu.value = rect
    ? { x: rect.right - 176, y: rect.bottom + 4, item: f }
    : { x: e.clientX, y: e.clientY, item: f };
}

/** 选中一条：写入 /favorites/:favId（桌面右栏与移动详情都由路由恢复）。 */
function selectItem(f: FavoriteEntry) {
  active.value = f;
  activeFromList.value = true;
  if (router && route && (route.name === "favorites" || route.name === "favorite")) {
    const target = { name: "favorite", params: { favId: f.id } } as const;
    // 列表→详情用 push（返回能回到列表）；详情内换一条用 replace，切几次都不会
    // 在历史里留下「上一条、上上一条」，返回仍是干净的列表。
    if (route.name === "favorite") void replaceRoute(router, target);
    else void pushRoute(router, target);
  }
}

/**
 * 这一条收藏的「复制」是不是**复制文件本体**（而不是复制文字）。
 *
 * 文字类（text / code / merge / card）到处都能复制；媒体类走系统剪贴板的「文件列表」
 * （CF_HDROP）—— **只有 Windows 有**。⇒ 非 Windows 上媒体收藏不显示「复制」：
 * 给一个注定失败的按钮、再吃一句「当前平台暂不支持」，是把平台差异漏给用户。
 */
function copiesAsFile(kind: string): boolean {
  if (kind === "text" || kind === "code" || kind === "merge") return false;
  return kindClass(kind) !== "card";
}

/** 详情页那条收藏的「复制」按钮该不该显示（媒体类只在 Windows 有文件剪贴板）。 */
const canCopyActive = computed(() => {
  const f = active.value;
  if (!f) return false;
  return !copiesAsFile(f.kind) || isWindows;
});

async function copyItem(f: FavoriteEntry) {
  menu.value = null;
  try {
    if (f.kind === "text" || f.kind === "code") {
      await copyContent("favorite", readable(f, f.edit?.body || f.content));
      app.toast(t("common.copied"), "success");
      return;
    }    if (f.kind === "merge") {
      // 合并转发的"复制"＝复制展开后的文字记录（复制一段 JSON 对用户没有意义）
      const p = parseMergePayload(f.content);
      const text = p
        ? [p.title, ...p.items.map((i) => `${i.sender}${t("common.sep.colon")}${mergeItemLine(i)}`)].join("\n")
        : mergeSummary(f.content);
      await copyContent("favorite", text);
      app.toast(t("common.copied"), "success");
      return;
    }
    if (kindClass(f.kind) === "card") {
      // 卡片收藏的"复制"= 它的完整文字形态（与消息右键的「复制」同一份实现）
      const text = cardCopyText(f.kind, f.content);
      if (!text) {
        app.toast(t("favorite.copyFail"), "error");
        return;
      }
      await copyContent("favorite", text);
      app.toast(t("common.copied"), "success");
      return;
    }
    if (!f.media_path || !f.available) {
      app.toast(t("favorite.mediaGone"), "error");
      return;
    }
    await api.copyFileToClipboard(f.media_path);
    app.toast(t("common.copied"), "success");
  } catch (e) {
    app.toastError(e, t("favorite.copyFail"));
  }
}

/** 这份相册属于哪一条收藏：预览在来源页关闭时按它自收（见 store 的 `closeIfFrom`）。 */
function favSource(id: string) {
  return `fav:${id}`;
}

/** 缩略图加载失败：多半是 blobLru 逐出时 revoke 了这个 URL（P2-12）。
 *  删掉死字符串，下面的 watch 会看到"没有缩略图"并按缓存未命中重新加载。 */
function refreshThumb(f: FavoriteEntry) {
  if (!thumbs.value[f.id]) return;
  const next = { ...thumbs.value };
  delete next[f.id];
  thumbs.value = next;
}

async function previewImage(f: FavoriteEntry) {
  if (!f.available) {
    app.toast(t("favorite.mediaGone"), "error");
    return;
  }
  // 不能直接信 `thumbs[f.id]`：blobLru 逐出时会 revoke 那个 URL，死字符串仍是 truthy。
  // 先向缓存要"现在有效的 URL"，没有才重新加载（灯箱同理）。
  const url = favoritePreviewUrl(f.id) ?? (await loadFavoritePreview(f.id, displayName(f))).url;
  if (!url) {
    app.toast(t("favorite.mediaGone"), "error");
    return;
  }
  // 收藏不再自己攒一层查看器（§12）：看图交给统一能力，桌面走单例预览窗口、移动走壳层覆盖层。
  // 传的是**收藏 id** 而不是刚才那个 objectURL —— objectURL 只在本文档有效，
  // 独立预览窗口拿到只会是破图；窗口按 id 自己 `read_favorite_preview`（用户 2026-11-06：
  // "所有预览图片还是用这个窗口"）。上面那次 `url` 取值仍然保留：它是"这张还在不在"的探路，
  // 顺便把字节预热进缓存，窗口那边基本是秒回。
  preview.openGallery([{ name: displayName(f), favoriteId: f.id }], 0, favSource(f.id));
}

/**
 * 卡片收藏（群任务）里的那组图：整组交给统一预览，于是**可以左右翻**
 * （以前收藏详情只能看被点的那一张，且要点一下"查看"按钮才看得到）。
 * 形状与任务详情一致：`{ cid: sha256, name }`，字节由预览侧按 cid 取。
 */
function openCardImage(i: number) {
  const f = active.value;
  if (!f || activeCardImages.value.length === 0) return;
  preview.openGallery(
    activeCardImages.value.map((im) => ({ cid: im.sha256, name: im.name })),
    i,
    favSource(f.id),
  );
}

/** 笔记里的图与其它收藏图共用全局预览（桌面单例窗口 / 移动端壳层覆盖层）。 */
function openNoteImage(i: number) {
  const f = active.value;
  const images = activeNote.value?.images ?? [];
  if (!f || !images[i]) return;
  preview.openGallery(
    images.map((dataSrc, index) => ({
      name: t("records.imageAlt", { i: index + 1, n: images.length }),
      dataSrc,
    })),
    i,
    favSource(f.id),
  );
}

async function openItem(f: FavoriteEntry) {
  const meta = metaOf(f);
  if (!f.media_path || !meta || !f.available) {
    app.toast(t("favorite.mediaGone"), "error");
    return;
  }
  // 平台差异（Android 改走另存为）统一在 utils/localFile，与消息气泡同一条路径。
  try {
    await openLocalFile(f.media_path, meta.name);
  } catch (e) {
    app.toastError(e, t("favorite.openFail"));
  }
}

async function saveItem(f: FavoriteEntry) {
  const meta = metaOf(f);
  if (!f.media_path || !meta || !f.available) {
    app.toast(t("favorite.mediaGone"), "error");
    return;
  }
  try {
    const r = await saveLocalFile(f.media_path, meta.name);
    if (r === "done") app.toast(t("favorite.saved"), "success");
  } catch (e) {
    app.toastError(e, t("favorite.saveFail"));
  }
}

/** 以 store 里的当前记录为准：编辑稿/收藏状态可能在本面板之外更新过。 */
const forwardEntry = computed<FavoriteEntry | null>(() => {
  const f = forward.value;
  if (!f) return null;
  return chat.favorites.find((x) => x.id === f.id) ?? f;
});
const forwardKind = computed<MsgKind>(() => forwardEntry.value?.kind ?? "text");
const forwardSnippet = computed(() => {
  const f = forwardEntry.value;
  if (!f) return "";
  if (f.kind === "text" || f.kind === "code") return readable(f, f.edit?.body || f.content).slice(0, 200);
  return isTransferKind(f.kind) ? displayName(f) : searchText(f).slice(0, 200);
});

function startForward(f: FavoriteEntry) {
  menu.value = null;
  forwardError.value = "";
  forward.value = f;
  // 收藏页已是普通页面（不是 Dialog），转发弹窗直接压在它上面即可，
  // 不再需要先关页面（旧版是为了避开「BaseModal 与 ForwardModal 两个 Dialog 不能共存」）。
}

function closeForward() {
  if (forwardBusy.value) return;
  forward.value = null;
  forwardError.value = "";
}

async function doForward(convId: string) {
  // 06：提交中锁死，双击/重复 pick 只发一次；失败保留弹窗与已选目标（成功才关闭）。
  if (forwardBusy.value) return;
  const shown = forward.value;
  if (!shown) return;
  // 确认时重新校验来源：记录可能已被另一窗口显式删除，或附件副本已不可用。
  // 已加载列表里的行优先；深链取回详情（不在当前页）用 active；列表里已找不到时按 id
  // 重新取一条（分页后“不在已加载页”不等于“不存在”，但要能分辨“已被删除”）。
  let f: FavoriteEntry | null = chat.favorites.find((x) => x.id === shown.id) ?? null;
  if (!f && active.value?.id === shown.id && !activeFromList.value) f = active.value;
  if (!f) {
    try {
      f = await chat.fetchFavoriteRecord(shown.id);
    } catch {
      f = null;
    }
  }
  if (!f) {
    // 失败保留确认窗与错误档：记录虽已被另一窗口删除，让用户看到原因后再自行关闭。
    forwardError.value = t("favorite.notFound");
    app.toast(t("favorite.notFound"), "info");
    return;
  }
  if (!chat.conversations.some((c) => c.id === convId)) {
    forwardError.value = t("msg.forwardTargetGone");
    app.toast(t("msg.forwardTargetGone"), "info");
    return;
  }
  const meta = isTransferKind(f.kind) ? parseFileMeta(f.content) : null;
  const sticker = !!meta && isStickerMeta(meta);
  if (isTransferKind(f.kind) && (!f.available || (!sticker && !f.media_path))) {
    forwardError.value = t("favorite.mediaGone");
    app.toast(t("favorite.mediaGone"), "error");
    return;
  }
  forwardBusy.value = true;
  forwardError.value = "";
  try {
    // 媒体（文件 + 图片）都按收藏夹里的独立副本重发；判据只在 `isTransferKind` 一处。
    // ⚠️ 这里**不传 msgId**：收藏的 media_path 是收藏夹自己的副本，不是原消息那条路径，
    // 后端「路径必须归这条消息」的闸会把它当成越权拒掉（那条闸只适用于"转发原消息"）。
    if (isTransferKind(f.kind)) {
      if (sticker) {
        // 贴纸成功时后端返回 transfer id；失败会 reject（此处 catch）或被替身返回空值，
        // 空值同样不能当成功关窗（P1-05）。
        const sent = await api.forwardFavoriteSticker(convId, f.id);
        if (!sent) {
          forwardError.value = t("chat.toast.forwardFail");
          return;
        }
      } else {
        if (!f.media_path) {
          forwardError.value = t("favorite.mediaGone");
          app.toast(t("favorite.mediaGone"), "error");
          return;
        }
        // 收藏副本路径是 `{favoriteId}.{ext}`；显示名必须取 content.name 里的原名。
        // ⚠️ 不能用 `metaOf(f)?.name`：它在缺 name 时会补成本地化的「文件 / File」，
        // 那会被当成线上文件名发给对方。只认真实原名；没有就让后端回落到副本 basename。
        const displayName = parseFileMeta(f.content)?.name;
        // ⚠️ 文件/图片转发：sendFileTo / sendGroupFileTo 失败时自己 toast 并返回 null（不抛），
        // 所以必须检查真实返回值 —— 否则没发出去也会走到关窗（P1-05 根因）。
        let sent: string | null;
        if (convId.startsWith("group:")) {
          sent = await chat.sendGroupFileTo(convId.slice(6), f.media_path, undefined, displayName);
        } else {
          sent = await chat.sendFileTo(convId, f.media_path, undefined, undefined, displayName);
        }
        if (!sent) {
          // 具体失败原因已由 media 封装 toast；这里只补弹窗内的错误档并保留内容/已选目标。
          forwardError.value = t("chat.toast.forwardFail");
          return;
        }
      }
    } else {
      // 文本/代码/合并等：chat.send 失败按抛出处理（不进上面的 null 分支），成功才关窗。
      await chat.send(convId, (f.kind === "text" || f.kind === "code") ? readable(f, f.edit?.body || f.content) : f.content, f.kind);
    }
    // 成功才收弹窗（预览显示什么就发什么；失败保留原选择便于重试）。
    forward.value = null;
  } catch (e) {
    forwardError.value = detailText(e);
    app.toastError(e, t("chat.toast.forwardFail"));
  } finally {
    forwardBusy.value = false;
  }
}

async function locate(f: FavoriteEntry) {
  menu.value = null;
  // 会话可能随「删除聊天记录」一起没了：`locateMessageInConv` 内部会 `openConversation`
  // → 会话不在列表时会**新建**一条（ensureConversation），用户只是点了个跳转，
  // 侧栏却凭空多出一个空会话。所以先判存在性。
  if (!chat.conversations.some((c) => c.id === f.conv_id)) {
    app.toast(t("favorite.msgGone"), "info");
    return;
  }
  // ⚠️ 先收起本页并翻到会话，再发起定位（与 `ResponsiveLayout.onOpenSearchHit` 同一顺序，
  // 用户 2026-09-24 #29「切换要瞬间响应」）。`locateMessageInConv` 会从最新一页往前
  // **逐页翻到 MAX_PAGES** 才可能报"没找到"，把它整个 await 在翻页之前 =
  // 点一条收藏后收藏页原地卡住几轮读库；找不到时如实 toast，人已经在会话里。
  if (app.isMobile) app.setMobileView("chat");
  if (!router) emit("close");
  // locateMessageInConv 内部会同步写 activeConv；先发起它再落路由，
  // 路由 watcher 看到已打开就不会重复加载。
  const locating = chat.locateMessageInConv(f.conv_id, f.msg_id);
  if (router) void pushRoute(router, { name: "conversation", params: { convId: f.conv_id } });
  const r = await locating;
  if (r !== "found") app.toast(t("favorite.msgGone"), "info");
}

function askUnfavorite(f: FavoriteEntry) {
  removeReturnFocus.value = menuReturnFocus.value;
  menu.value = null;
  pendingRemove.value = { item: f, intent: "unfavorite" };
}

/** 显式删除整条记录（自聊已收藏时也用它，区别于「取消收藏」）。 */
function askDelete(f: FavoriteEntry) {
  removeReturnFocus.value = menuReturnFocus.value;
  menu.value = null;
  pendingRemove.value = { item: f, intent: "delete" };
}

/** 主按钮：自聊已收藏 → 取消收藏；其余 → 删除记录。 */
function askRemove(f: FavoriteEntry) {
  menuReturnFocus.value = null;
  removeReturnFocus.value = null;
  if (isUnfavoriteAction(f)) askUnfavorite(f);
  else askDelete(f);
}

/** 关闭移除确认后把焦点送回打开它的行/「⋯」；行被删了就落到下一条可见行。 */
function returnRemoveFocus() {
  const target = removeReturnFocus.value;
  removeReturnFocus.value = null;
  const next = target?.isConnected ? target : document.querySelector<HTMLElement>("[data-record-id]");
  if (next) void nextTick(() => next.focus({ preventScroll: true }));
}

function closeRemove() {
  pendingRemove.value = null;
  void nextTick(returnRemoveFocus);
}

async function confirmRemove() {
  const pending = pendingRemove.value;
  pendingRemove.value = null;
  if (!pending) return;
  const { item: f, intent } = pending;
  try {
    if (intent === "unfavorite") {
      // 只清 favorited：记录仍留在「发给自己」与「全部」，不销毁自聊归属。
      await chat.unfavoritePersonalRecord(f.id);
      app.toast(t("records.unfavorited"), "success");
    } else {
      await chat.removeFavorite(f.id);
      // 顺手释放预览缓存：objectURL 不 revoke 会一直占着那份字节的内存。
      dropFavoritePreview(f.id);
      const rest = { ...thumbs.value };
      delete rest[f.id];
      thumbs.value = rest;
      clearDraftBackup(f.id);
      if (active.value?.id === f.id) {
        active.value = null;
        if (router && route?.name === "favorite") void replaceRoute(router, { name: "favorites" });
      }
      app.toast(t("favorite.deleted"), "success");
    }
    // 取消/删除后重置到当前筛选的首页（游标作废）：列表与后端一致；
    // 显式删除后的补录/重扫不得让记录复活。
    try {
      await chat.refreshFavorites(currentQuery());
    } catch {
      // 刷新失败不影响本次操作的成功提示；下次打开会重读。
    }
    if (intent === "unfavorite" && active.value?.id === f.id) {
      // 自聊记录取消收藏后仍在：详情同步成最新状态；若被当前筛选排除，保留当前阅读位置。
      active.value =
        chat.favorites.find((x) => x.id === f.id) ?? { ...f, favorited: false };
      activeFromList.value = !!chat.favorites.find((x) => x.id === f.id);
    }
    void pollSelfImport();
  } catch (e) {
    app.toastError(e, intent === "unfavorite" ? t("records.unfavoriteFail") : t("favorite.deleteFail"));
  } finally {
    void nextTick(returnRemoveFocus);
  }
}
</script>

<template>
  <!-- 普通整页内容（桌面端内嵌右栏、移动端作为底部 tab）。
       详情是「点具体收藏」才新开的一页：移动端用 fixed 全屏覆盖层（盖住底部 tab 栏），
       桌面端仍是左列表 + 右详情的两栏。详情页的 chevron 返回由下方移动端头部提供，
       不再各自画返回键（用户 2026-09-20）。 -->
  <div class="flex h-full min-h-0 flex-col">

    <div
      v-if="loading"
      class="flex flex-1 items-center justify-center gap-2 text-body text-[var(--gosslan-text-2)]"
    >
      <Spinner size-class="h-4 w-4" decorative />
      {{ t("favorite.loading") }}
    </div>

    <StateBlock
      v-else-if="failed"
      kind="error"
      :title="t('favorite.loadFail')"
      :detail="loadError"
      :retry-label="t('common.retry')"
      @retry="load()"
    />

    <div v-else-if="items.length === 0 && !hasActiveFilter" class="m-auto flex flex-col items-center gap-3">
      <StateBlock kind="empty" :title="t('favorite.empty')" />
      <p v-if="importPending" data-record-importing class="text-caption text-[var(--gosslan-text-2)]">
        {{ t("records.importing", { n: importStatus?.pending ?? 0 }) }}
      </p>
      <div
        v-else-if="importBlocked"
        data-record-import-blocked
        class="flex flex-wrap items-center gap-2 text-caption text-[var(--gosslan-text-2)]"
      >
        <span>{{ t("records.importBlocked") }}</span>
        <button
          type="button"
          data-record-import-retry
          class="tap-safe rounded-[var(--gosslan-radius-sm)] px-1.5 py-0.5 text-[var(--gosslan-accent-ink)] hover:bg-[var(--gosslan-hover)]"
          @click="retrySelfImport"
        >
          {{ t("common.retry") }}
        </button>
      </div>
      <PrimaryBtn data-create-note @click="editRecord()">{{ t("records.new") }}</PrimaryBtn>
    </div>

    <div v-else class="flex min-h-0 flex-1 flex-col">
      <!-- 两栏：左列表（搜索+筛选+列表）+ 右详情；窄屏退化成两级（列表 ↔ 详情）。
           PC 微信收藏里搜索/筛选就收在左栏列表上方，不单独占一整条横栏。
           ⚠️ 整页**铺满、外层不留外边距**：`p-3` 会在左栏（列表底）外露出一圈白边，
           且左栏顶部缩进 12px，左上角就不是圆角了（用户 2026-09-20）。
           搜索框 / 筛选自己留内边距，列表行仍满宽。 -->
      <div class="flex min-h-0 min-w-0 flex-1">
        <!-- 左栏 = 列表底 `--gosslan-list`（与聊天/通讯录/搜索列表同族）：
             此前用 main 的白色 `--gosslan-chat` 打底，整栏发白，和其它列表不一致（用户 2026-09-20）。 -->
        <!-- ⚠️ `desktop:sm:flex-none` 不能省：`flex-1` 把 `flex-basis` 设成 0%，会让下面的 width 失效、
             左列被拉伸成「和详情各占一半」，宽度就和别处的列表列对不上了（用户 2026-09-20）。
             宽度走 `var(--gosslan-list-w)`（= 布局里可拖拽的列表宽），与聊天/通讯录列表一致。 -->
        <!-- ⚠️ 只在**移动端**才在选中后收起左列（两级：列表 ↔ 详情）：桌面端详情的返回头部是
             `v-if="app.isMobile"`，收起左列后**没有返回入口**、没法再选下一条，所以桌面端保持两栏。
             ⚠️ 更正（用户 2026-09-20 指出）：早先这条注释把「这里怎么有圆角」的根因写成这个，是**错的** ——
             那个圆角来自主区 `<main>` 自身的 `rounded-tl`，与是否收起左列无关，已单独删除。 -->
        <!-- ⚠️ 这里**不加** `desktop:sm:border-r`：两栏靠底色分栏（列表底 vs 详情白），与聊天/通讯录页一致；
             加一条竖线反而是别的页面没有的东西（用户 2026-09-20：「收藏页两栏中间多个分割线」）。 -->
        <div
          class="min-h-0 min-w-0 bg-[var(--gosslan-list)] desktop:sm:flex desktop:sm:w-[var(--gosslan-list-w)] desktop:sm:flex-none desktop:sm:flex-col"
          :class="app.isMobile && active ? 'hidden' : 'flex flex-1 flex-col'"
        >
          <div class="flex shrink-0 flex-col gap-2 px-3 pt-2">
            <!-- 桌面端返回/关闭：收藏是整页，必须给显式出口（修 D-C；移动端用底部 tab 返回）。 -->
            <div v-if="!app.isMobile" class="flex items-center gap-1.5">
              <button
                class="tap-safe flex h-8 w-8 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
                :title="t('common.back')"
                :aria-label="t('common.back')"
                @click="emit('close')"
              >
                <BackArrow />
              </button>
              <span class="text-title font-semibold text-[var(--gosslan-text)]">{{ t("nav.favorites") }}</span>
            </div>
            <!-- 统一搜索框：输入框本体仍与列表内容同一条左缘（探针按 input 左缘对账）。 -->
            <PrimaryBtn data-create-note @click="editRecord()">{{ t("records.new") }}</PrimaryBtn>
            <div class="flex flex-wrap gap-1">
              <button v-for="tab in sources" :data-record-origin="tab.key" :key="tab.key" class="tap-safe rounded-full px-2 py-1 text-caption"
                :class="origin === tab.key ? 'bg-[var(--gosslan-primary-light)] text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)]'"
                :aria-pressed="origin === tab.key" @click="origin = tab.key">{{ t(tab.label) }}</button>
            </div>
            <p v-if="importPending" data-record-importing class="text-caption text-[var(--gosslan-text-2)]">
              {{ t("records.importing", { n: importStatus?.pending ?? 0 }) }}
            </p>
            <div
              v-else-if="importBlocked"
              data-record-import-blocked
              class="flex flex-wrap items-center gap-2 text-caption text-[var(--gosslan-text-2)]"
            >
              <span>{{ t("records.importBlocked") }}</span>
              <button
                type="button"
                data-record-import-retry
                class="tap-safe rounded-[var(--gosslan-radius-sm)] px-1.5 py-0.5 text-[var(--gosslan-accent-ink)] hover:bg-[var(--gosslan-hover)]"
                @click="retrySelfImport"
              >
                {{ t("common.retry") }}
              </button>
            </div>
            <SearchField
              v-model="keyword"
              class="w-full"
              :maxlength="MAX_LIST_FILTER_KEYWORD_CHARS"
              :placeholder="t('favorite.searchPlaceholder')"
              :aria-label="t('favorite.searchPlaceholder')"
            />
            <!-- 类型筛选：Apple 分段控件外观；保留 button[aria-pressed] 语义（探针按此读数）。 -->
            <div class="flex shrink-0 items-center gap-0.5 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-bg)] p-0.5">
              <button
                v-for="f in FILTERS"
                :data-record-format="f.key"
                :key="f.key"
                type="button"
                class="tap-safe min-h-7 flex-1 whitespace-nowrap rounded-[var(--gosslan-radius-sm)] px-2 py-1 text-center text-caption transition"
                :class="filterKind === f.key
                  ? 'bg-[var(--gosslan-primary-active)] font-medium text-[var(--gosslan-on-primary)] shadow-[var(--gosslan-shadow-control)]'
                  : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
                :aria-pressed="filterKind === f.key"
                @click="filterKind = f.key"
              >
                {{ t(f.label) }}
              </button>
            </div>
          </div>
          <OverlayScroll ref="listScroll" class="gosslan-list-scroll min-h-0 min-w-0 flex-1" @scroll="onListScroll">
          <!-- 每行：行本身是 <button>（可聚焦、可回车），移动端的「⋯」放在**兄弟层**用绝对定位
               —— 不能嵌在行按钮里（<button> 套 <button> 是非法 HTML，浏览器会把它拆出去，
               表现是"⋯ 点了没反应"或整行都被点）。 -->
          <!-- 取消收藏后行淡出、下方行平滑补位（规范：删除要有出场）。
               用无 tag 的 TransitionGroup，避免多一层包裹影响行内绝对定位。 -->
          <TransitionGroup name="list-row">
          <div v-for="row in rows" :key="row.f.id" class="relative min-w-0 overflow-hidden">
            <button
              :data-record-id="row.f.id"
              class="flex w-full min-w-0 items-start gap-2.5 overflow-hidden px-3 py-2.5 text-left transition"
              :class="active?.id === row.f.id
                ? 'gosslan-row-selected'
                : 'hover:bg-[var(--gosslan-list-hover)]'"
              @click="selectItem(row.f)"
              @contextmenu.prevent="openMenuAt($event, row.f)"
            >
              <span
                class="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)]"
                :style="row.style"
              >
                <Icon :name="row.icon" class="h-4 w-4" />
              </span>
              <span class="min-w-0 max-w-full flex-1" :class="app.isMobile ? 'pr-7' : ''">
                <span
                  class="block max-w-full truncate text-body font-medium"
                  :class="'text-[var(--gosslan-text)]'"
                  :title="row.title"
                >
                  <HighlightText :text="row.title" :keyword="query" emoji />
                </span>
                <!-- Apple 列表两行式：标题 + 一行元信息（时间 · 大小/摘要），不再堆三行。 -->
                <span
                  class="mt-0.5 flex min-w-0 items-center gap-1.5 truncate text-caption text-[var(--gosslan-text-2)]"
                  :title="row.subtitle ? row.subtitle : undefined"
                >
                  <span class="shrink-0">{{ t(sourceLabelKey(row.f)) }}</span>
                  <span aria-hidden="true" class="opacity-60">·</span>
                  <span class="shrink-0 tabular-nums">{{ fmtConversationTime(row.f.edit?.editedAt ?? row.f.favorited_at, t) }}</span>
                  <template v-if="row.subtitle">
                    <span aria-hidden="true" class="opacity-60">·</span>
                    <span class="min-w-0 truncate" :title="row.subtitle">
                      <HighlightText :text="row.subtitle" :keyword="query" emoji />
                    </span>
                  </template>
                  <template v-if="!row.f.available">
                    <span aria-hidden="true" class="opacity-60">·</span>
                    <span class="shrink-0">{{ t("favorite.mediaGone") }}</span>
                  </template>
                </span>
              </span>
            </button>
            <!-- 行间细分隔线：从文本列起（图标后缩进 = px-3 + 32 图标 + gap-2.5），
                 与聊天/通讯录列表同款（用户 2026-09-20：收藏列表的风格要和别的列表统一）。 -->
            <div class="pointer-events-none absolute bottom-0 left-[54px] right-0 h-px bg-[var(--gosslan-divider)]"></div>
            <button
              v-if="app.isMobile"
              type="button"
              class="tap-safe absolute right-1 top-2 z-10 flex h-7 w-7 items-center justify-center rounded-[var(--gosslan-radius-sm)] bg-[var(--gosslan-list)] text-[var(--gosslan-text-2)]"
              :aria-label="t('favorite.more')"
              @click.stop="openMenuAt($event, row.f)"
            >
              <Icon name="more-horizontal" class="h-4 w-4" />
            </button>
          </div>
          </TransitionGroup>
          <!-- 分页：滚到底自动加载下一页；这里给显式「加载更多」按钮兜底（短列表/键盘/读屏）
               与失败重试（失败时游标不前进，再点即重试同一页）。 -->
          <div
            v-if="chat.favoriteHasMore || chat.favoritesLoadingMore || (chat.favoritesError && filtered.length > 0)"
            data-record-load-more-wrap
            class="flex flex-col items-center gap-1 px-3 py-3"
          >
            <p
              v-if="chat.favoritesError && filtered.length > 0"
              data-record-load-error
              role="alert"
              class="text-caption text-[var(--gosslan-danger-ink)]"
            >
              {{ t("favorite.loadMoreFail") }}
            </p>
            <button
              v-if="chat.favoriteHasMore"
              type="button"
              data-record-load-more
              :disabled="chat.favoritesLoadingMore"
              class="tap-safe rounded-[var(--gosslan-radius-md)] px-3 py-1.5 text-caption text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)] disabled:opacity-60"
              @click="loadMore"
            >
              {{ chat.favoritesLoadingMore ? t("favorite.loadingMore") : t("favorite.loadMore") }}
            </button>
          </div>
          <StateBlock v-if="filtered.length === 0" kind="empty" :title="t('favorite.noMatch')" />
        </OverlayScroll>
        </div>

        <!-- 右侧详情：全文 / 大图 / 文件卡片 + 底部操作条（PC 微信的收藏详情同样如此）。
             操作条**钉在详情底部**而不是跟在正文后面：正文长短不一，跟排会忽上忽下；
             且旧版内联按钮排一半带图标一半不带，flex-wrap 一换行就参差不齐
             （用户 2026-09-17："这个操作的样式不行"）。
             移动端：列表是普通一级 tab；点具体收藏才进详情，详情和聊天/联系人详情一样
             是二级页（底栏隐藏），所以用 `inset-0` 整页覆盖，不再给底栏留缺口。 -->
        <!-- 转场：只有移动端详情是「新开的一页」，才走 page-slide；桌面端是内嵌右栏，不转场。 -->
        <Transition :name="app.isMobile ? 'page-slide' : ''">
        <div
          v-if="active"
          :class="app.isMobile
            ? 'fixed inset-0 z-[60] flex flex-col bg-[var(--gosslan-bg)] pt-[var(--gosslan-inset-top)]'
            : 'flex min-h-0 min-w-0 flex-1 flex-col'"
        >
          <!-- 移动端详情头部：与 MobilePageFrame **完全一致**的框架返回键
               （同款 BackArrow / h-8 w-8 热区 / panel 底 / px-3）。
               此前自绘了 stroke-width=2 + 圆角端点 + bg-bg，与其他转场页的返回箭头不一致
               （用户 2026-09-20「头部标题的返回箭头也不一样」，统一走 BackArrow 按平台适配）。 -->
          <header
            v-if="app.isMobile"
            class="flex shrink-0 items-center gap-2 border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] px-3"
            :style="{ height: 'var(--gosslan-header-h)' }"
          >
            <button
              class="tap-safe flex h-8 w-8 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
              :title="t('common.back')"
              :aria-label="t('common.back')"
              @click="onFavBack"
            >
              <BackArrow />
            </button>
            <span class="min-w-0 truncate text-title font-semibold text-[var(--gosslan-text)]" :title="favTitle"><HighlightText :text="favTitle" :keyword="query" emoji /></span>
          </header>

          <OverlayScroll class="gosslan-scroll min-h-0 flex-1 py-4 pb-[max(var(--gosslan-inset-bottom),0.75rem)]">
            <div class="mb-3 flex min-w-0 items-center gap-1.5 text-caption text-[var(--gosslan-text-2)]">
              <span class="truncate font-medium text-[var(--gosslan-text)]" :title="senderName(active)">{{ senderName(active) }}</span>
              <span aria-hidden="true" class="opacity-60">·</span>
              <span class="shrink-0">{{ t("favorite.from", { time: fmtConversationTime(active.favorited_at, t) }) }}</span>
            </div>

            <div class="mb-3 flex flex-wrap items-center justify-between gap-2">
              <strong v-if="active.edit?.title" class="break-all"><HighlightText :text="active.edit.title" :keyword="query" emoji /></strong>
              <SecondaryBtn data-edit-record @click="editRecord(active)">{{ t("records.edit") }}</SecondaryBtn>
            </div>
            <!-- 本人编辑稿与收藏时的原文分开读：编辑稿不回写聊天/快照；笔记的正文即编辑稿（后端同事务跟随）。 -->
            <div v-if="activeNote" class="gosslan-selectable mb-4 flex max-w-3xl flex-col items-start gap-4 text-body leading-relaxed">
              <template v-for="(text, i) in activeNote.texts" :key="i">
                <HighlightText v-if="text" class="max-w-full whitespace-pre-wrap break-words" :text="text" :keyword="query" emoji />
                <button
                  v-if="activeNote.images[i]"
                  type="button"
                  data-note-preview
                  :aria-label="t('records.previewImage', { i: i + 1, n: activeNote.images.length })"
                  class="block min-w-0 max-w-full cursor-zoom-in rounded-[var(--gosslan-radius-md)] transition hover:opacity-90 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[var(--gosslan-focus-ring)] coarse:min-h-11 coarse:min-w-11"
                  @click="openNoteImage(i)"
                >
                  <img
                    :src="activeNote.images[i]"
                    :alt="t('records.imageAlt', { i: i + 1, n: activeNote.images.length })"
                    class="block max-h-72 max-w-full rounded-[var(--gosslan-radius-md)] object-contain"
                    loading="lazy"
                  />
                </button>
              </template>
            </div>
            <template v-if="originOf(active) !== 'note'">
            <p v-if="active.edit" class="mb-2 border-t border-[var(--gosslan-divider)] pt-3 text-caption text-[var(--gosslan-text-2)]">{{ t("records.original") }}</p>
            <ClampedText
              v-if="active.kind === 'text' || active.kind === 'code'"
              :text="String(active.content ?? '')"
              importance="primary"
              class="gosslan-selectable rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)] p-4 text-body leading-relaxed text-[var(--gosslan-text)]"
            >
              <HighlightText :text="String(active.content ?? '')" :keyword="query" emoji />
            </ClampedText>

            <!-- ⚠️ 这里**不能**用 `w-full` + `object-contain`：`w-full` 把 img 元素框撑成整栏宽
                 （实测 910×288），而 `object-contain` 把真实像素缩成 423×288 居中；
                 元素上的圆角在**元素框角**上、离内容角 245px，一个像素都裁不到。
                 结果就是预览图自带的那圈近黑角（源图字节 alpha 全 255、四角 ≈rgb(36,36,36)，
                 是截图工具把"圆角窗口 + 深色底"一起拍进去了）原样露出来 ——
                 用户 2026-11-05「收藏页缩略图四个圆角处是黑的」。
                 修法：让元素框**贴着内容**（去掉 `w-full`、`mx-auto` 居中），
                 于是 `rounded` 的裁剪面与内容角重合，圆角裁剪只有这一处。
                 ⚠️ 半径必须比源图自带圆角**大一档**：源图暗垫圆角 ≈1.5% 宽（423px 显示宽上 ≈6.3px），
                 md（8px）只比它大 1.7px，源图自己的抗锯齿 + 2000→423 重采样的模糊带仍会露出来
                 （实测四角残留 69/109）；lg（12px）把这条带整圈切掉（实测 0.8/1.9）。
                 亮/暗主题都不需要额外垫底：裁掉的部分露出的是详情栏自己的底色。
                 「源图自带暗垫 / 自带圆角」属外部素材问题（不是回归），比例边界与判据见
                 docs/design-language/README.md 附录 B。 -->
            <img
              v-else-if="active.kind === 'image'"
              :src="thumbs[active.id] ?? ''"
              class="mx-auto block max-h-72 max-w-full cursor-zoom-in rounded-[var(--gosslan-radius-lg)] object-contain"
              :alt="displayName(active)"
              :title="t('favorite.viewImage')"
              role="button"
              tabindex="0"
              @error="refreshThumb(active)"
              @click="previewImage(active)"
              @keydown.enter.prevent="previewImage(active)"
            />

            <div v-else-if="active.kind === 'merge'" class="space-y-2 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)] p-4">
              <div class="text-meta text-[var(--gosslan-text-2)]"><HighlightText :text="mergeSummary(active.content)" :keyword="query" emoji /></div>
              <div class="space-y-2">
                <div v-for="(it, i) in activeMergeItems" :key="i" class="space-y-0.5">
                  <div class="text-caption text-[var(--gosslan-text-2)]"><HighlightText :text="it.sender" :keyword="query" /></div>
                  <ClampedText
                    :text="it.kind === 'text' || it.kind === 'code' ? String(it.content ?? '') : mergeItemLine(it)"
                    importance="compact"
                    class="gosslan-selectable text-body text-[var(--gosslan-text)]"
                  >
                    <HighlightText
                      v-if="it.kind === 'text' || it.kind === 'code'"
                      :text="String(it.content ?? '')"
                      :keyword="query"
                      emoji
                    />
                    <HighlightText v-else :text="mergeItemLine(it)" :keyword="query" emoji />
                  </ClampedText>
                </div>
              </div>
            </div>

            <!-- 卡片类（待办/投票/群公告）：收藏**详情**按卡片自己的文字形态渲染。
                 ⚠️ 必须排在下面"文件"的 `v-else` 之前 —— 否则卡片会落到文件分支，
                 把 JSON 载荷当文件名/后缀显示（用户 2026-09-21：「收藏的卡片收藏详情里不显示」）。 -->
            <div
              v-else-if="activeCardText !== null"
              class="rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)] p-4"
            >
              <div class="flex items-start gap-2">
                <Icon
                  :name="kindIcon(active)"
                  class="mt-0.5 h-4 w-4 shrink-0 text-[var(--gosslan-text-2)]"
                  aria-hidden="true"
                />
                <div class="min-w-0 flex-1">
                  <ClampedText
                    :text="activeCardText ?? ''"
                    importance="standard"
                    class="gosslan-selectable text-body leading-relaxed text-[var(--gosslan-text)]"
                  >
                    <HighlightText :text="activeCardText ?? ''" :keyword="query" emoji />
                  </ClampedText>
                  <!-- 待办的描述（卡片信息补全：之前只渲染了标题） -->
                  <ClampedText
                    v-if="activeCardDesc"
                    :text="activeCardDesc"
                    importance="standard"
                    class="gosslan-selectable mt-1 text-meta leading-relaxed text-[var(--gosslan-text-2)]"
                  >
                    <HighlightText :text="activeCardDesc" :keyword="query" emoji />
                  </ClampedText>
                  <!-- 投票选项（只读） -->
                  <ul v-if="activePollOptions.length" class="gosslan-selectable mt-1.5 space-y-0.5">
                    <li
                      v-for="(o, i) in activePollOptions"
                      :key="i"
                      class="break-words text-meta leading-relaxed text-[var(--gosslan-text-2)]"
                    >
                      <ClampedText :text="o" importance="compact" class="gosslan-selectable">
                  <HighlightText :text="o" :keyword="query" emoji />
                      </ClampedText>
                    </li>
                  </ul>
                  <!-- 群任务图片：与聊天里任务卡**同一组件**（按 cid 取字节 + 退避重试）。
                       用户 2026-09-21：「收藏的详情里群任务图片不显示，你要做就做完整」。 -->
                  <div v-if="activeCardImages.length" class="mt-2 flex flex-wrap gap-1.5">
                    <TodoImageThumb
                      v-for="(img, i) in activeCardImages"
                      :key="img.sha256"
                      :image="img"
                      clickable
                      @open="openCardImage(i)"
                    />
                  </div>
                </div>
              </div>
              <div class="mt-1.5 flex items-center gap-2 text-caption text-[var(--gosslan-text-2)]">
                <span
                  v-if="activeCardStatus"
                  class="inline-flex h-5 items-center justify-center rounded-full px-2 font-medium leading-none"
                  :class="TODO_STATUS_PILL[activeCardStatus]"
                >
                  {{ t(TODO_STATUS_LABEL_KEY[activeCardStatus]) }}
                </span>
                <span v-else>{{ t(`favorite.cardKind.${active.kind}`) }}</span>
              </div>
            </div>

            <div v-else class="min-w-0 overflow-hidden rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)] p-4">
              <div class="max-w-full truncate text-body font-medium text-[var(--gosslan-text)]" :title="displayName(active)">
                <HighlightText :text="displayName(active)" :keyword="query" />
              </div>
              <div class="mt-1 text-caption text-[var(--gosslan-text-2)]">
                {{ extBadgeLabel(displayName(active), t("common.file")) }} ·
                {{ formatBytes(metaOf(active)?.size ?? active.media_size) }}
              </div>
            </div>
            </template>
          </OverlayScroll>

          <!-- 底部操作条：Apple 工具栏样式 —— 面板底、顶部细分隔，图标在上、短标签在下，
               等宽分布，每项 44pt 命中高度；放不下时横向滚动兜底，绝不折行。 -->
          <div class="flex shrink-0 items-stretch gap-0.5 overflow-x-auto border-t border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] px-2 pb-[max(var(--gosslan-inset-bottom),0.5rem)] pt-1.5">
            <button
              v-if="canCopyActive"
              class="tap-safe flex min-h-11 min-w-14 flex-1 flex-col items-center justify-center gap-0.5 rounded-[var(--gosslan-radius-md)] px-2 py-1.5 text-caption text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
              @click="copyItem(active)"
            >
              <Icon name="copy" class="h-4 w-4" aria-hidden="true" />
              <span class="whitespace-nowrap">{{ t(hasPictures(active) ? "records.copyText" : "favorite.copy") }}</span>
            </button>
            <button
              v-if="isForwardableKind(active.kind)"
              data-record-forward
              class="tap-safe flex min-h-11 min-w-14 flex-1 flex-col items-center justify-center gap-0.5 rounded-[var(--gosslan-radius-md)] px-2 py-1.5 text-caption text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
              @click="startForward(active)"
            >
              <Icon name="share2" class="h-4 w-4" aria-hidden="true" />
              <span class="whitespace-nowrap">{{ t(hasPictures(active) ? "records.forwardText" : "favorite.forward") }}</span>
            </button>
            <button
              v-if="active.kind === 'image'"
              class="tap-safe flex min-h-11 min-w-14 flex-1 flex-col items-center justify-center gap-0.5 rounded-[var(--gosslan-radius-md)] px-2 py-1.5 text-caption text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
              @click="previewImage(active)"
            >
              <Icon name="image-icon" class="h-4 w-4" aria-hidden="true" />
              <span class="whitespace-nowrap">{{ t("favorite.viewImage") }}</span>
            </button>
            <button
              v-if="active.kind === 'file'"
              class="tap-safe flex min-h-11 min-w-14 flex-1 flex-col items-center justify-center gap-0.5 rounded-[var(--gosslan-radius-md)] px-2 py-1.5 text-caption text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
              @click="openItem(active)"
            >
              <Icon name="folder-open" class="h-4 w-4" aria-hidden="true" />
              <span class="whitespace-nowrap">{{ t("favorite.open") }}</span>
            </button>
            <button
              v-if="active.kind === 'image' || active.kind === 'file'"
              class="tap-safe flex min-h-11 min-w-14 flex-1 flex-col items-center justify-center gap-0.5 rounded-[var(--gosslan-radius-md)] px-2 py-1.5 text-caption text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
              @click="saveItem(active)"
            >
              <Icon name="download" class="h-4 w-4" aria-hidden="true" />
              <span class="whitespace-nowrap">{{ t("favorite.saveAs") }}</span>
            </button>
            <button
              class="tap-safe flex min-h-11 min-w-14 flex-1 flex-col items-center justify-center gap-0.5 rounded-[var(--gosslan-radius-md)] px-2 py-1.5 text-caption text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
              v-if="originOf(active) !== 'note'"
              @click="locate(active)"
            >
              <Icon name="corner-up-left" class="h-4 w-4" aria-hidden="true" />
              <span class="whitespace-nowrap">{{ t("favorite.locate") }}</span>
            </button>
            <button
              class="tap-safe flex min-h-11 min-w-14 flex-1 flex-col items-center justify-center gap-0.5 rounded-[var(--gosslan-radius-md)] px-2 py-1.5 text-caption transition"
              :class="isUnfavoriteAction(active)
                ? 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'
                : 'text-[var(--gosslan-danger-ink)] hover:bg-[var(--gosslan-danger-soft)]'"
              :data-record-remove="isUnfavoriteAction(active) ? 'unfavorite' : 'delete'"
              @click="askRemove(active)"
            >
              <Icon :name="isUnfavoriteAction(active) ? 'bookmark-minus' : 'trash2'" class="h-4 w-4" aria-hidden="true" />
              <span class="whitespace-nowrap">{{ t(isUnfavoriteAction(active) ? "records.unfavorite" : "favorite.delete") }}</span>
            </button>
          </div>
        </div>
        </Transition>
        <div v-if="!active" class="hidden flex-1 flex-col items-center justify-center gap-3 text-[var(--gosslan-text-2)] desktop:sm:flex">
          <span class="flex h-14 w-14 items-center justify-center rounded-[var(--gosslan-radius-xl)] bg-[var(--gosslan-panel)] shadow-[inset_0_0_0_1px_var(--gosslan-border)]">
            <Icon name="notebook-pen" class="h-6 w-6 opacity-60" aria-hidden="true" />
          </span>
          <span class="text-meta">{{ t("favorite.pickOne") }}</span>
        </div>
      </div>

    </div>

    <BaseModal v-if="pendingRemove" open
      :title="t(pendingRemove.intent === 'unfavorite' ? 'records.unfavorite' : 'favorite.delete')"
      @close="closeRemove">
        <p :data-record-remove-confirm="pendingRemove.intent" class="text-body leading-relaxed text-[var(--gosslan-text)]">
          {{ t(pendingRemove.intent === "unfavorite" ? "records.unfavoriteConfirm" : "favorite.deleteConfirm") }}
        </p>
      <template #footer>
        <div class="flex justify-end gap-2" data-record-remove-actions>
          <SecondaryBtn size="large" @click="closeRemove">
            {{ t("common.cancel") }}
          </SecondaryBtn>
          <PrimaryBtn
            v-if="pendingRemove.intent === 'unfavorite'"
            size="large"
            data-confirm-unfavorite
            @click="confirmRemove"
          >
            {{ t("records.unfavorite") }}
          </PrimaryBtn>
          <DangerBtn v-else size="large" data-confirm-delete @click="confirmRemove">
            {{ t("common.delete") }}
          </DangerBtn>
        </div>
      </template>
    </BaseModal>

    <!-- 行菜单：复制 / 转发 / 跳回原消息 / 删除（桌面右键与移动 ⋯ 共用一份实现） -->
    <BaseModal v-if="draft" open prevent-outside-close width="max-w-2xl" @paste="noteEditor?.paste($event)" :title="t(draft.id ? 'records.edit' : 'records.new')" @close="discardDraft">
      <div class="flex flex-col gap-3">
        <input v-model="draft.title" data-draft-title :disabled="saving || readingImage" :maxlength="RECORD_TITLE_LIMIT" :aria-label="t('records.title')" :placeholder="t('records.title')" class="gosslan-field h-10 px-3 outline-none" />
        <CharCounter :text="draft.title" :max="RECORD_TITLE_LIMIT" />
        <NoteEditor ref="noteEditor" v-model="draft.body" allow-images :preview-source="active ? favSource(active.id) : null" :disabled="saving" @busy="readingImage = $event" />
        <!-- 冲突/记录被删都不清草稿：给出可恢复提示与明确入口，不无提示覆盖。 -->
        <p
          v-if="conflict"
          role="alert"
          data-record-conflict
          class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-danger-soft)] p-3 text-meta leading-relaxed text-[var(--gosslan-text)]"
        >
          {{ t("records.conflict") }}
        </p>
        <p
          v-else-if="recordMissing"
          role="alert"
          data-record-missing
          class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-danger-soft)] p-3 text-meta leading-relaxed text-[var(--gosslan-text)]"
        >
          {{ t("records.notFoundHint") }}
        </p>
        <p
          v-else-if="draftBackup"
          role="status"
          data-record-draft-backup
          class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-hover)] p-3 text-meta leading-relaxed text-[var(--gosslan-text)]"
        >
          {{ t("records.draftKept") }}
        </p>
      </div>
      <template #footer>
        <div class="flex flex-wrap items-center justify-between gap-2">
          <div class="flex flex-wrap gap-2">
            <PrimaryBtn v-if="conflict" data-reload-latest :disabled="saving || readingImage" @click="reloadLatest">
              {{ t("records.reloadLatest") }}
            </PrimaryBtn>
            <PrimaryBtn v-else-if="recordMissing" data-save-as-new :disabled="saving || readingImage" @click="saveDraftAsNew">
              {{ t("records.saveAsNew") }}
            </PrimaryBtn>
            <SecondaryBtn v-else-if="draftBackup" data-restore-draft :disabled="saving || readingImage" @click="restoreDraft">
              {{ t("records.restoreDraft") }}
            </SecondaryBtn>
          </div>
          <div class="flex justify-end gap-2">
            <SecondaryBtn :disabled="saving" @click="discardDraft">{{ t("common.cancel") }}</SecondaryBtn>
            <PrimaryBtn data-save-record :disabled="saving || readingImage || conflict || recordMissing || (!draft.title.trim() && !draft.body.trim())" @click="saveDraft">
              {{ t("common.save") }}
            </PrimaryBtn>
          </div>
        </div>
      </template>
    </BaseModal>
    <ContextMenu v-if="menu" :x="menu.x" :y="menu.y" @close="menu = null">
      <DropdownMenuItem
        v-if="!copiesAsFile(menu.item.kind) || isWindows"
        class="gosslan-menu-item"
        @select="copyItem(menu.item)"
      >
        <Icon name="copy" />
        {{ t(hasPictures(menu.item) ? "records.copyText" : "favorite.copy") }}
      </DropdownMenuItem>
      <DropdownMenuItem data-menu-forward class="gosslan-menu-item" @select="startForward(menu.item)">
        <Icon name="share2" />
        {{ t(hasPictures(menu.item) ? "records.forwardText" : "favorite.forward") }}
      </DropdownMenuItem>
      <DropdownMenuItem v-if="originOf(menu.item) !== 'note'" class="gosslan-menu-item" @select="locate(menu.item)">
        <Icon name="corner-up-left" />
        {{ t("favorite.locate") }}
      </DropdownMenuItem>
      <DropdownMenuSeparator class="gosslan-menu-sep" />
      <DropdownMenuItem
        v-if="isUnfavoriteAction(menu.item)"
        class="gosslan-menu-item"
        data-menu-unfavorite
        @select="askUnfavorite(menu.item)"
      >
        <Icon name="bookmark-minus" />
        {{ t("records.unfavorite") }}
      </DropdownMenuItem>
      <DropdownMenuItem
        class="gosslan-menu-item gosslan-menu-item--danger"
        data-menu-delete
        @select="askDelete(menu.item)"
      >
        <Icon name="trash2" />
        {{ t("favorite.delete") }}
      </DropdownMenuItem>
    </ContextMenu>
  </div>

  <!-- 转发弹窗：必须是根节点的同级，不能放进页面容器（页面一关会被一起卸载） -->
  <ForwardModal
    :open="!!forward"
    :kind="forwardKind"
    :snippet="forwardSnippet"
    :busy="forwardBusy"
    :error="forwardError"
    @close="closeForward"
    @pick="doForward"
  />
</template>
