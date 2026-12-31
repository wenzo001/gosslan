/**
 * 个人记录面板行为（T2/Vitest，happy-dom）：
 * - 全部 / 收藏 / 笔记 / 发给自己 四类按 origin/favorited 过滤；已收藏的自聊记录只在「全部」出现一次；
 * - 取消收藏只清 favorited（记录留在发给自己），显式删除才删记录；删除后重拉不复活；
 * - 新建/编辑：非文本初始稿合理；冲突保留草稿 + 重载最新版 + 恢复我的草稿；保存失败保留草稿；
 * - 搜索同时命中编辑稿与原文；
 * - 自聊旧记录补录：pending 时轮询/事件刷新；只剩失败项时停止自动轮询并给重试入口。
 *
 * store 的真实逻辑另见 stores/chat/contacts.favorites.spec.ts；这里把 store 用同语义替身包一层，
 * 只判面板的渲染、交互与 API 调用。
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, h, nextTick, reactive, type Component } from "vue";
import { flushPromises, mount, type VueWrapper } from "@vue/test-utils";
import FavoritePanel from "./FavoritePanel.vue";
import { t } from "@/i18n";
import type { FavoriteEdit, FavoriteEntry, FavoritePageCursor, FavoritePageRequest, FavoritePageResponse } from "@/types";
import { NAV_ICONS } from "@/components/ui/navIcons";
import { ICON_COMPONENTS } from "@/components/ui/iconRegistry";
import { storageKeys, storageRemove } from "@/utils/safeStorage";
import { parseFileMeta } from "@/utils/fileMeta";
import { recordSearchCorpus } from "@/utils/personalRecords";
import { encodeNote } from "@/utils/noteImages";

const apiMock = vi.hoisted(() => ({
  listFavorites: vi.fn(),
  listRecordEdits: vi.fn(),
  listFavoritesPage: vi.fn(),
  getFavoriteRecord: vi.fn(),
  addFavorite: vi.fn(),
  removeFavorite: vi.fn(),
  unfavoritePersonalRecord: vi.fn(),
  savePersonalRecord: vi.fn(),
  selfRecordImportStatus: vi.fn(),
  onPersonalRecordsChanged: vi.fn(),
  forwardFavoriteSticker: vi.fn(),
}));
vi.mock("@/api", () => ({ api: apiMock }));
vi.mock("reka-ui", async () => {
  const { defineComponent, h } = await import("vue");
  const DropdownMenuItem = defineComponent({
    name: "DropdownMenuItem",
    emits: ["select"],
    setup(_, { slots, emit, attrs }) {
      return () => h("button", { ...attrs, "data-menu-item": "", onClick: () => emit("select") }, slots.default?.());
    },
  });
  const DropdownMenuSeparator = defineComponent({
    name: "DropdownMenuSeparator",
    setup: () => () => h("hr"),
  });
  return { DropdownMenuItem, DropdownMenuSeparator };
});
vi.mock("@/composables/useBackLayer", () => ({ useBackLayer: vi.fn() }));
vi.mock("@/composables/useClipboard", () => ({ useClipboard: () => ({ copyContent: vi.fn() }) }));
vi.mock("@/utils/favoritePreview", () => ({
  dropFavoritePreview: vi.fn(),
  favoritePreviewUrl: vi.fn(() => null),
  loadFavoritePreview: vi.fn(async () => ({ url: null })),
  clearFavoritePreviews: vi.fn(),
}));
vi.mock("@/utils/favoritePreviewQueue", () => ({
  favoritePreviewCandidates: () => [],
  resetFavoritePreviewQueue: () => ({ queue: [], seen: new Set(), inFlight: new Set() }),
}));
vi.mock("@/utils/localFile", () => ({ openLocalFile: vi.fn(), saveLocalFile: vi.fn() }));
vi.mock("@/router/navigation", () => ({ pushRoute: vi.fn(), replaceRoute: vi.fn() }));

const appState = reactive({
  isMobile: false,
  dark: false,
  toast: vi.fn(),
  toastError: vi.fn(),
  setMobileView: vi.fn(),
});
const previewState = { openGallery: vi.fn(), closeIfFrom: vi.fn() };
vi.mock("@/stores/useAppStore", () => ({ useAppStore: () => appState }));
vi.mock("@/stores/useImagePreview", () => ({ useImagePreviewStore: () => previewState }));

/** 模拟后端库（listFavorites 的快照 + listRecordEdits 的编辑稿）。 */
const server = {
  list: [] as FavoriteEntry[],
  edits: {} as Record<string, FavoriteEdit>,
};
let recordsChangedCb: (() => void) | null = null;
/** 假 store 的分页状态（与真实 contacts store 同语义）：当前查询 + 游标。 */
let pageQuery: FavoritePageRequest = {};
let pageCursor: FavoritePageCursor | null = null;

const PAGE_SIZE = 50;
/** 模拟 `list_favorites_page` 的 SQL：排序键 / 分类 / 类型 / 搜索 / keyset 游标。 */
function allRecords(): FavoriteEntry[] {
  return server.list.map((f) => (server.edits[f.id] ? { ...f, edit: server.edits[f.id] } : { ...f }));
}
function sortKeyOf(f: FavoriteEntry): number {
  return f.edit?.editedAt ?? f.favorited_at;
}
function matchesPageFilter(f: FavoriteEntry, origin: string, kind: string, kw: string): boolean {
  const o = f.origin === "self" || f.origin === "note" ? f.origin : "favorite";
  const originOk =
    origin === "all" ||
    (origin === "favorites" && (o === "favorite" || f.favorited === true)) ||
    (origin === "notes" && o === "note") ||
    (origin === "self" && o === "self");
  const kindOk =
    kind === "all" ||
    (kind === "text" && ["text", "code", "merge"].includes(f.kind)) ||
    (kind === "card" && ["todo", "poll", "announcement"].includes(f.kind)) ||
    (kind === "image" && f.kind === "image") ||
    (kind === "file" && f.kind === "file");
  if (!originOk || !kindOk) return false;
  if (!kw) return true;
  const fileName =
    f.kind === "file" || f.kind === "image" ? (parseFileMeta(f.content)?.name ?? "") : "";
  return recordSearchCorpus(f, f.content, fileName).join(" ").toLowerCase().includes(kw);
}
function serverPage(req: FavoritePageRequest = {}): FavoritePageResponse {
  const origin = req.origin ?? "all";
  const kind = req.kind ?? "all";
  const kw = (req.keyword ?? "").trim().toLowerCase();
  const all = allRecords()
    .filter((f) => matchesPageFilter(f, origin, kind, kw))
    .sort((a, b) => sortKeyOf(b) - sortKeyOf(a) || b.id.localeCompare(a.id));
  const limit = req.limit ?? PAGE_SIZE;
  let start = 0;
  if (req.cursor) {
    const at = all.findIndex((f) => f.id === req.cursor?.id);
    start = at >= 0 ? at + 1 : all.length;
  }
  const items = all.slice(start, start + limit).map((f) => ({ ...f }));
  const hasMore = start + limit < all.length;
  const last = items[items.length - 1];
  return {
    items,
    nextCursor: hasMore && last ? { sortTs: sortKeyOf(last), id: last.id } : null,
    hasMore,
    total: all.length,
    manualCount: allRecords().filter((f) => f.origin !== "self" && f.origin !== "note").length,
  };
}

const chatState = reactive({
  favorites: [] as FavoriteEntry[],
  favoriteTotal: 0,
  favoriteManualCount: 0,
  favoriteHasMore: false,
  favoritesLoading: false,
  favoritesLoadingMore: false,
  favoritesLoaded: false,
  favoritesError: null as string | null,
  // 聊天消息（收藏转发不应读取它：原消息撤回/删除后，收藏仍按自己的私有快照与副本转发）。
  messages: {} as Record<string, Array<Record<string, unknown>>>,
  conversations: [{ id: "conv-1", kind: "single" as const, name: "好友" }] as Array<{
    id: string;
    kind: "single" | "group";
    name: string;
  }>,
  nicknameOf: (id: string) => (id === "me" || id === "self" ? "我" : "好友"),
  refreshFavorites: vi.fn<(query?: FavoritePageRequest) => Promise<void>>(async () => {}),
  loadMoreFavorites: vi.fn<() => Promise<void>>(async () => {}),
  fetchFavoriteRecord: vi.fn<(id: string) => Promise<FavoriteEntry | null>>(async () => null),
  removeFavorite: vi.fn(async (id: string) => {
    await apiMock.removeFavorite(id);
    chatState.favorites = chatState.favorites.filter((f) => f.id !== id);
  }),
  unfavoritePersonalRecord: vi.fn(async (id: string) => {
    await apiMock.unfavoritePersonalRecord(id);
    chatState.favorites = chatState.favorites.map((f) => (f.id === id ? { ...f, favorited: false } : f));
  }),
  send: vi.fn(async () => undefined),
  sendFileTo: vi.fn(async (): Promise<string | null> => null),
  sendGroupFileTo: vi.fn(async (): Promise<string | null> => null),
  locateMessageInConv: vi.fn(async () => "found" as const),
});
vi.mock("@/stores/useChatStore", () => ({ useChatStore: () => chatState }));

function entry(over: Partial<FavoriteEntry> = {}): FavoriteEntry {
  return {
    id: "r1",
    msg_id: "m1",
    conv_id: "conv-1",
    sender_id: "peer-1",
    kind: "text",
    content: "原文",
    ts: 1,
    favorited_at: 2,
    media_path: null,
    media_size: 0,
    available: true,
    origin: "favorite",
    favorited: true,
    ...over,
  };
}

const fav = entry({ id: "fav", msg_id: "mf1", content: "收藏原文甲乙" });
const selfFav = entry({ id: "selfFav", msg_id: "ms1", conv_id: "me", sender_id: "me", content: "自聊已收藏", origin: "self", favorited: true });
const selfPlain = entry({ id: "selfPlain", msg_id: "ms2", conv_id: "me", sender_id: "me", content: "自聊未收藏", origin: "self", favorited: false });
const note = entry({ id: "note", msg_id: "note-1", conv_id: "", sender_id: "me", content: "笔记正文", origin: "note", favorited: false });
const fileEntry = entry({
  id: "file1", msg_id: "mf2", kind: "file",
  content: JSON.stringify({ name: "季度报告.pdf", path: "/tmp/uuid.pdf", size: 2048, subtype: "file" }),
  media_path: "/tmp/uuid.pdf", media_size: 2048,
});

// ---------------- 子组件替身（只保留面板判据需要的 DOM 形状） ----------------
const ButtonStub = defineComponent({
  inheritAttrs: false,
  setup(_, { slots, attrs }) {
    return () => h("button", attrs, slots.default?.());
  },
});
const BaseModalStub = defineComponent({
  name: "BaseModal",
  props: { open: Boolean, preventOutsideClose: Boolean, title: String },
  emits: ["close"],
  setup(props, { slots }) {
    return () =>
      props.open
        ? h("div", { role: "dialog", "data-base-modal": "" }, [slots.default?.(), h("div", { "data-footer": "" }, slots.footer?.())])
        : null;
  },
});
const SearchFieldStub = defineComponent({
  name: "SearchField",
  props: { modelValue: { type: String, default: "" }, placeholder: String, maxlength: Number },
  emits: ["update:modelValue"],
  setup(props, { emit }) {
    return () =>
      h("input", {
        "data-search-field": "",
        value: props.modelValue,
        placeholder: props.placeholder,
        onInput: (e: Event) => emit("update:modelValue", (e.target as HTMLInputElement).value),
      });
  },
});
const IconStub = defineComponent({
  name: "Icon",
  props: { name: { type: String, default: "" } },
  setup(props) {
    return () => h("span", { "data-icon": props.name });
  },
});
const TextStub = (name: string, prop: string) =>
  defineComponent({
    name,
    props: { [prop]: { type: String, default: "" } },
    setup(props) {
      return () => h("span", (props as Record<string, unknown>)[prop] as string);
    },
  });
const ContextMenuStub = defineComponent({
  name: "ContextMenu",
  setup(_, { slots }) {
    return () => h("div", { "data-menu": "" }, slots.default?.());
  },
});
const ForwardModalStub = defineComponent({
  name: "ForwardModal",
  props: { open: Boolean, kind: String, snippet: String, busy: Boolean, error: String },
  emits: ["pick", "close"],
  setup(props) {
    return () =>
      props.open
        ? h("div", { "data-forward-modal": "", "data-forward-error": props.error ?? "" }, props.error ?? "")
        : null;
  },
});

/** 列表滚动容器替身：暴露 isAtBottom / scrollToTop 并转发原生 scroll，供“滚到底自动翻页”用例。 */
const OverlayScrollStub = defineComponent({
  name: "OverlayScroll",
  emits: ["scroll"],
  setup(_, { slots, emit, expose }) {
    expose({ isAtBottom: () => true, scrollToTop: () => {} });
    return () =>
      h("div", { "data-scroll": "", onScroll: () => emit("scroll") }, slots.default?.());
  },
});

const stubs: Record<string, Component> = {
  OverlayScroll: OverlayScrollStub,
  SearchField: SearchFieldStub,
  BaseModal: BaseModalStub,
  Icon: IconStub,
  HighlightText: TextStub("HighlightText", "text"),
  ClampedText: TextStub("ClampedText", "text"),
  StateBlock: defineComponent({
    name: "StateBlock",
    props: { title: String, detail: String, kind: String },
    setup(props) {
      return () => h("div", { "data-state": props.kind ?? "", "data-state-title": props.title ?? "" }, props.title ?? "");
    },
  }),
  CharCounter: defineComponent({ name: "CharCounter", props: { text: String, max: Number }, setup: () => () => h("span") }),
  TodoImageThumb: defineComponent({ name: "TodoImageThumb", setup: () => () => h("span") }),
  BackArrow: defineComponent({ name: "BackArrow", setup: () => () => h("span") }),
  Spinner: defineComponent({ name: "Spinner", setup: () => () => h("span") }),
  ContextMenu: ContextMenuStub,
  ForwardModal: ForwardModalStub,
  PrimaryBtn: ButtonStub,
  SecondaryBtn: ButtonStub,
  DangerBtn: ButtonStub,
};

const wrappers: VueWrapper[] = [];
async function mountPanel() {
  const w = mount(FavoritePanel, { global: { stubs } });
  wrappers.push(w);
  await flushPromises();
  await nextTick();
  return w;
}
const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const rowIds = (w: VueWrapper) => w.findAll("[data-record-id]").map((el) => el.attributes("data-record-id"));
async function clickTab(w: VueWrapper, key: string) {
  await w.find(`[data-record-origin="${key}"]`).trigger("click");
  await flushPromises();
  await nextTick();
}
async function search(w: VueWrapper, text: string) {
  await w.find("[data-search-field]").setValue(text);
  await sleep(220);
  await flushPromises();
  await nextTick();
}
async function selectRow(w: VueWrapper, id: string) {
  await w.find(`[data-record-id="${id}"]`).trigger("click");
  await nextTick();
}
async function openEditor(w: VueWrapper) {
  await w.find("[data-edit-record]").trigger("click");
  await nextTick();
}
function draftValues(w: VueWrapper) {
  return {
    title: (w.find("[data-draft-title]").element as HTMLInputElement).value,
    body: (w.find("[data-draft-body]").element as HTMLTextAreaElement).value,
  };
}
async function setDraft(w: VueWrapper, title: string, body: string) {
  await w.find("[data-draft-title]").setValue(title);
  await w.find("[data-draft-body]").setValue(body);
  await nextTick();
}

// ---- 06 转发确认窗：真实点开面板的转发入口，再通过弹窗的 pick 事件确认目标 ----
function forwardModal(w: VueWrapper) {
  return w.findComponent({ name: "ForwardModal" });
}
async function openForward(w: VueWrapper, recordId = "file1") {
  await selectRow(w, recordId);
  await w.find("[data-record-forward]").trigger("click");
  await nextTick();
  expect(forwardModal(w).exists()).toBe(true);
  expect(forwardModal(w).props("open")).toBe(true);
}
async function pickForward(w: VueWrapper, convId = "conv-1") {
  forwardModal(w).vm.$emit("pick", convId);
  await nextTick();
}

beforeEach(() => {
  server.list = [];
  server.edits = {};
  recordsChangedCb = null;
  pageQuery = {};
  pageCursor = null;
  chatState.favorites = [];
  chatState.favoriteTotal = 0;
  chatState.favoriteManualCount = 0;
  chatState.favoriteHasMore = false;
  chatState.favoritesLoading = false;
  chatState.favoritesLoadingMore = false;
  chatState.favoritesLoaded = false;
  chatState.favoritesError = null;
  chatState.messages = {};
  chatState.conversations = [{ id: "conv-1", kind: "single" as const, name: "好友" }];
  chatState.refreshFavorites.mockClear();
  chatState.loadMoreFavorites.mockClear();
  chatState.fetchFavoriteRecord.mockClear();
  chatState.removeFavorite.mockClear();
  chatState.unfavoritePersonalRecord.mockClear();
  chatState.send.mockClear();
  chatState.sendFileTo.mockClear();
  chatState.sendGroupFileTo.mockClear();
  previewState.openGallery.mockClear();
  appState.toast.mockReset();
  appState.toastError.mockReset();
  for (const fn of Object.values(apiMock)) fn.mockReset();
  apiMock.listFavorites.mockImplementation(async () => server.list.map((f) => ({ ...f })));
  apiMock.listRecordEdits.mockImplementation(async () => ({ ...server.edits }));
  apiMock.listFavoritesPage.mockImplementation(async (req: FavoritePageRequest = {}) => serverPage(req));
  apiMock.getFavoriteRecord.mockImplementation(async (id: string) =>
    allRecords().find((f) => f.id === id) ?? null,
  );
  chatState.refreshFavorites.mockImplementation(async (query?: FavoritePageRequest) => {
    pageQuery = { origin: "all", kind: "all", keyword: "", ...(query ?? {}) };
    const page = await apiMock.listFavoritesPage({ ...pageQuery, cursor: null, limit: PAGE_SIZE });
    chatState.favorites = page.items;
    chatState.favoriteTotal = page.total;
    chatState.favoriteManualCount = page.manualCount;
    chatState.favoriteHasMore = page.hasMore;
    pageCursor = page.nextCursor;
    chatState.favoritesLoaded = true;
    chatState.favoritesError = null;
  });
  chatState.loadMoreFavorites.mockImplementation(async () => {
    if (!chatState.favoriteHasMore || !pageCursor) return;
    chatState.favoritesLoadingMore = true;
    try {
      const page: FavoritePageResponse = await apiMock.listFavoritesPage({
        ...pageQuery,
        cursor: pageCursor,
        limit: PAGE_SIZE,
      });
      const seen = new Set(chatState.favorites.map((f) => f.id));
      chatState.favorites = [
        ...chatState.favorites,
        ...page.items.filter((f) => !seen.has(f.id)),
      ];
      chatState.favoriteTotal = page.total;
      chatState.favoriteManualCount = page.manualCount;
      chatState.favoriteHasMore = page.hasMore;
      pageCursor = page.nextCursor;
    } finally {
      chatState.favoritesLoadingMore = false;
    }
  });
  chatState.fetchFavoriteRecord.mockImplementation(async (id: string) => {
    const local = chatState.favorites.find((f) => f.id === id);
    if (local) return local;
    return apiMock.getFavoriteRecord(id);
  });
  apiMock.removeFavorite.mockImplementation(async (id: string) => {
    server.list = server.list.filter((f) => f.id !== id);
  });
  apiMock.unfavoritePersonalRecord.mockImplementation(async (id: string) => {
    const f = server.list.find((x) => x.id === id);
    if (f) f.favorited = false;
  });
  apiMock.selfRecordImportStatus.mockResolvedValue({ running: false, pending: 0, failed: 0 });
  apiMock.onPersonalRecordsChanged.mockImplementation((cb: () => void) => {
    recordsChangedCb = cb;
    return Promise.resolve(() => {});
  });
  apiMock.forwardFavoriteSticker.mockResolvedValue(undefined);
  // 草稿备份走 safeStorage（localStorage 的唯一安全出口）；清理只动本功能命名空间。
  for (const key of storageKeys("gosslan.record-draft.")) storageRemove(key);
});

afterEach(() => {
  while (wrappers.length) wrappers.pop()?.unmount();
  vi.restoreAllMocks();
});

describe("01 个人记录入口：分类与排序", () => {
  it("按 origin/favorited 区分全部/收藏/笔记/发给自己；已收藏的自聊记录只在「全部」出现一次", async () => {
    server.list = [fav, selfFav, selfPlain, note];
    const w = await mountPanel();
    expect(w.find('[data-record-origin="all"]').attributes("aria-pressed")).toBe("true");
    // 同 favorited_at 时按 id 降序（与后端 keyset 的 (sort_ts, id) 全序一致）。
    expect(rowIds(w)).toEqual(["selfPlain", "selfFav", "note", "fav"]);
    expect(new Set(rowIds(w)).size).toBe(4);

    await clickTab(w, "favorites");
    expect(rowIds(w)).toEqual(["selfFav", "fav"]); // 收藏 = 聊天收藏 + 显式收藏的自聊记录
    await clickTab(w, "notes");
    expect(rowIds(w)).toEqual(["note"]);
    await clickTab(w, "self");
    expect(rowIds(w)).toEqual(["selfPlain", "selfFav"]); // 发给自己 = 全部自聊记录（含已收藏）
    await clickTab(w, "all");
    expect(rowIds(w).filter((id) => id === "selfFav")).toHaveLength(1); // 「全部」里只出现一次
  });

  it("默认按最近编辑排序，行上显示来源与时间", async () => {
    const now = Date.now();
    server.list = [
      entry({ id: "old", msg_id: "m-old", content: "旧收藏", favorited_at: now - 10_000 }),
      entry({ id: "edited", msg_id: "m-ed", content: "被编辑", favorited_at: now - 20_000 }),
      selfPlain,
    ];
    server.edits = { edited: { title: "最近改过", body: "新正文", revision: 2, editedAt: now } };
    const w = await mountPanel();
    expect(rowIds(w)[0]).toBe("edited"); // 最近编辑的记录排最前
    const editedRow = w.find('[data-record-id="edited"]');
    expect(editedRow.text()).toContain(t("records.favorites")); // 行上显示来源
    expect(w.find('[data-record-id="selfPlain"]').text()).toContain(t("records.self"));
  });
});

describe("01/02 搜索：编辑稿与原文同时命中", () => {
  it("搜索同时命中编辑稿标题、正文与收藏原文；列表与详情显示编辑稿", async () => {
    server.list = [fav];
    server.edits = { fav: { title: "我的新标题", body: "编辑稿独有词", revision: 1, editedAt: Date.now() } };
    const w = await mountPanel();
    await search(w, "编辑稿独有词");
    expect(rowIds(w)).toEqual(["fav"]); // 编辑稿正文可搜
    await search(w, "我的新标题");
    expect(rowIds(w)).toEqual(["fav"]); // 编辑稿标题可搜
    await search(w, "收藏原文甲乙");
    expect(rowIds(w)).toEqual(["fav"]); // 原文快照仍可搜
    await search(w, "不存在的词zzz");
    expect(rowIds(w)).toEqual([]);
    await search(w, "");
    await selectRow(w, "fav");
    expect(w.text()).toContain("我的新标题");
    expect(w.text()).toContain("编辑稿独有词");
    expect(w.text()).toContain(t("records.original"));
    expect(w.text()).toContain("收藏原文甲乙");
  });
});

describe("P1-08 分页：加载更多、筛选/搜索/编辑/删除后重置、全范围搜索", () => {
  function many(n: number): FavoriteEntry[] {
    const now = Date.now();
    return Array.from({ length: n }, (_, i) =>
      entry({
        id: `rec-${String(i).padStart(4, "0")}`,
        msg_id: `msg-${i}`,
        content: `第 ${i} 条记录`,
        favorited_at: now - i * 1000,
      }),
    );
  }

  it("只渲染第一页；滚到底/点「加载更多」按游标追加下一页，不重不漏，全部加载后按钮消失", async () => {
    server.list = many(120);
    const w = await mountPanel();
    expect(rowIds(w)).toHaveLength(50);
    expect(w.find("[data-record-load-more]").exists()).toBe(true);
    expect(chatState.favoriteTotal).toBe(120); // 总数来自后端 total（移动端标题用它显示「个人记录（N）」）

    // 滚动到底自动加载下一页（无需点按钮）
    await w.find("[data-scroll]").trigger("scroll");
    await flushPromises();
    await nextTick();
    let ids = rowIds(w);
    expect(ids).toHaveLength(100);
    expect(ids[49]).toBe("rec-0049");
    expect(ids[50]).toBe("rec-0050");
    expect(new Set(ids).size).toBe(100); // 跨页不重复
    // 第二页请求必须带上一页的 keyset 游标，而不是 offset。
    expect(apiMock.listFavoritesPage).toHaveBeenNthCalledWith(
      2,
      expect.objectContaining({
        cursor: { sortTs: expect.any(Number), id: "rec-0049" },
        origin: "all",
        kind: "all",
        keyword: "",
        limit: 50,
      }),
    );

    // 再点显式按钮加载最后一页
    await w.find("[data-record-load-more]").trigger("click");
    await flushPromises();
    await nextTick();
    ids = rowIds(w);
    expect(ids).toHaveLength(120);
    expect(new Set(ids).size).toBe(120);
    expect(ids[119]).toBe("rec-0119");
    expect(w.find("[data-record-load-more]").exists()).toBe(false);
  });

  it("搜索走后端全范围：只在第 3 页的记录也能搜到；清空搜索后重置到第一页", async () => {
    const list = many(120);
    list[119] = { ...list[119], content: "第三页才有的专属词" };
    server.list = list;
    const w = await mountPanel();
    expect(rowIds(w)).toHaveLength(50);

    await search(w, "专属词");
    expect(rowIds(w)).toEqual(["rec-0119"]);
    expect(apiMock.listFavoritesPage).toHaveBeenLastCalledWith(
      expect.objectContaining({ keyword: "专属词", cursor: null, origin: "all", kind: "all" }),
    );

    await search(w, "");
    expect(rowIds(w)).toHaveLength(50);
    expect(rowIds(w)[0]).toBe("rec-0000");
    expect(apiMock.listFavoritesPage).toHaveBeenLastCalledWith(
      expect.objectContaining({ keyword: "", cursor: null }),
    );
  });

  it("筛选切换传 origin/kind 给后端并重置到第一页；无匹配时停在列表视图而不是全局空态", async () => {
    server.list = many(120).map((f, i) =>
      i % 2 === 0 ? { ...f, origin: "self" as const, favorited: false } : f,
    );
    const w = await mountPanel();
    await w.find("[data-record-load-more]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(rowIds(w)).toHaveLength(100);

    await clickTab(w, "self");
    expect(rowIds(w)).toHaveLength(50); // 筛选后重置为首页
    expect(apiMock.listFavoritesPage).toHaveBeenLastCalledWith(
      expect.objectContaining({ origin: "self", cursor: null }),
    );
    // 类型筛选同样重置并传给后端
    await w.find('[data-record-format="image"]').trigger("click");
    await flushPromises();
    await nextTick();
    expect(apiMock.listFavoritesPage).toHaveBeenLastCalledWith(
      expect.objectContaining({ origin: "self", kind: "image", cursor: null }),
    );
    expect(rowIds(w)).toEqual([]);
    // 列表头部仍在（分类按钮可点）且显示“没有匹配的收藏”，不是「还没有个人记录」全局空态。
    expect(w.find('[data-record-origin="all"]').exists()).toBe(true);
    expect(w.find('[data-state-title]').text()).toContain(t("favorite.noMatch"));
  });

  it("编辑保存后重置到「全部 + 无搜索」第一页，刚编辑的记录排最前", async () => {
    server.list = many(120);
    const w = await mountPanel();
    await w.find("[data-record-load-more]").trigger("click");
    await flushPromises();
    await nextTick();
    await selectRow(w, "rec-0051");
    await openEditor(w);
    await setDraft(w, "改过的标题", "改过的正文");
    apiMock.savePersonalRecord.mockImplementation(async (id, title, body, revision) => {
      server.edits[id as string] = {
        title,
        body,
        revision: revision + 1,
        editedAt: Date.now() + 1000,
      };
      return id as string;
    });
    await w.find("[data-save-record]").trigger("click");
    await flushPromises();
    await nextTick();
    const ids = rowIds(w);
    expect(ids).toHaveLength(50); // 编辑后回到首页
    expect(ids[0]).toBe("rec-0051");
    expect(w.find("[data-record-id='rec-0051']").text()).toContain("改过的标题");
  });

  it("删除后重置到当前筛选首页，总数随后端更新", async () => {
    server.list = many(120);
    const w = await mountPanel();
    await w.find("[data-record-load-more]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(rowIds(w)).toHaveLength(100);

    await selectRow(w, "rec-0001");
    await w.find('[data-record-remove="delete"]').trigger("click");
    await nextTick();
    await w.find("[data-confirm-delete]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(apiMock.removeFavorite).toHaveBeenCalledWith("rec-0001");
    expect(rowIds(w)).toHaveLength(50);
    expect(rowIds(w)).not.toContain("rec-0001");
    expect(chatState.favoriteTotal).toBe(119);
  });
});

describe("01 取消收藏 / 显式删除", () => {
  it("自聊已收藏：主按钮是取消收藏，只清 favorited，记录保留在发给自己；不调用 removeFavorite", async () => {
    server.list = [selfFav, selfPlain, fav];
    const w = await mountPanel();
    await selectRow(w, "selfFav");
    expect(w.find('[data-record-remove="unfavorite"]').exists()).toBe(true);
    expect(w.find('[data-record-remove="unfavorite"]').text()).toContain(t("records.unfavorite"));
    await w.find('[data-record-remove="unfavorite"]').trigger("click");
    await nextTick();
    expect(w.find('[role=dialog] [data-record-remove-confirm="unfavorite"]').exists()).toBe(true);
    expect(w.text()).toContain(t("records.unfavoriteConfirm"));
    await w.find("[data-confirm-unfavorite]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(apiMock.unfavoritePersonalRecord).toHaveBeenCalledTimes(1);
    expect(apiMock.unfavoritePersonalRecord).toHaveBeenCalledWith("selfFav");
    expect(apiMock.removeFavorite).not.toHaveBeenCalled();
    expect(chatState.favorites.find((f) => f.id === "selfFav")).toMatchObject({ origin: "self", favorited: false });
    expect(chatState.favorites.some((f) => f.id === "selfFav")).toBe(true); // 取消收藏不删除记录
    // 收藏分类里没有它；发给自己里仍有它；全部仍只有一条。
    await clickTab(w, "favorites");
    expect(rowIds(w)).toEqual(["fav"]);
    await clickTab(w, "self");
    expect(rowIds(w)).toEqual(["selfPlain", "selfFav"]);
    await clickTab(w, "all");
    expect(rowIds(w)).toContain("selfFav");
    expect(rowIds(w).filter((id) => id === "selfFav")).toHaveLength(1);
    expect(appState.toast).toHaveBeenCalledWith(t("records.unfavorited"), "success");
  });

  it("聊天收藏与未收藏的自聊记录：主按钮是删除记录，走 removeFavorite", async () => {
    server.list = [fav, selfPlain];
    const w = await mountPanel();
    await selectRow(w, "fav");
    expect(w.find('[data-record-remove="delete"]').exists()).toBe(true);
    await w.find('[data-record-remove="delete"]').trigger("click");
    await nextTick();
    await w.find("[data-confirm-delete]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(apiMock.removeFavorite).toHaveBeenCalledWith("fav");
    expect(apiMock.unfavoritePersonalRecord).not.toHaveBeenCalled();
    expect(rowIds(w)).toEqual(["selfPlain"]);
  });

  it("自聊已收藏时仍可在行菜单显式删除整条记录（区别于取消收藏）", async () => {
    server.list = [selfFav, fav];
    const w = await mountPanel();
    await w.find('[data-record-id="selfFav"]').trigger("contextmenu");
    await nextTick();
    expect(w.find("[data-menu]").exists()).toBe(true);
    await w.find("[data-menu-delete]").trigger("click");
    await nextTick();
    expect(w.find('[role=dialog] [data-record-remove-confirm="delete"]').exists()).toBe(true);
    await w.findComponent(BaseModalStub).vm.$emit("close");
    await nextTick();
    expect(apiMock.removeFavorite).not.toHaveBeenCalled();
    expect(w.find("[data-confirm-delete]").exists()).toBe(false);
    await w.find('[data-record-id="selfFav"]').trigger("contextmenu");
    await nextTick();
    expect(w.find("[data-menu]").exists()).toBe(true);
    await w.find("[data-menu-delete]").trigger("click");
    await nextTick();
    await w.find("[data-confirm-delete]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(apiMock.removeFavorite).toHaveBeenCalledWith("selfFav");
    expect(apiMock.unfavoritePersonalRecord).not.toHaveBeenCalled();
    expect(rowIds(w)).toEqual(["fav"]);
    // 再拉一次列表也不复活（后端墓碑 + 删除后 refresh）
    await chatState.refreshFavorites();
    await nextTick();
    expect(rowIds(w)).toEqual(["fav"]); // 已删除记录重新拉取后不复活
  });

  it("删除后重新拉取（模拟补录/重扫）不复活", async () => {
    server.list = [selfPlain, fav];
    const w = await mountPanel();
    await selectRow(w, "selfPlain");
    await w.find('[data-record-remove="delete"]').trigger("click");
    await nextTick();
    await w.find("[data-confirm-delete]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(rowIds(w)).toEqual(["fav"]);
    await chatState.refreshFavorites();
    await nextTick();
    expect(rowIds(w)).toEqual(["fav"]); // 删除后的记录不得被补录/重扫复活
  });
});

describe("02 新建 / 编辑 / 冲突", () => {
  it("笔记图片点击只调用全局预览入口，不再自建放大弹窗", async () => {
    const src = "data:image/png;base64,QUJD";
    server.list = [entry({
      id: "note-img",
      msg_id: "note-img",
      conv_id: "",
      sender_id: "me",
      kind: "text",
      content: encodeNote(["前", "后"], [src]),
      origin: "note",
      favorited: false,
    })];
    const w = await mountPanel();
    await selectRow(w, "note-img");
    await w.find("[data-note-preview]").trigger("click");
    expect(previewState.openGallery).toHaveBeenCalledTimes(1);
    expect(previewState.openGallery).toHaveBeenCalledWith(
      [{ name: t("records.imageAlt", { i: 1, n: 1 }), dataSrc: src }],
      0,
      "fav:note-img",
    );
    expect(w.find("[data-note-expanded]").exists()).toBe(false);

    await openEditor(w);
    previewState.openGallery.mockClear();
    await w.find('[role="dialog"] [data-note-preview]').trigger("click");
    expect(previewState.openGallery).toHaveBeenCalledWith(
      [{ name: t("records.imageAlt", { i: 1, n: 1 }), dataSrc: src }],
      0,
      "fav:note-img",
    );
    expect(w.findAll('[role="dialog"]').length).toBe(1);
  });

  it("非文本记录编辑出图片后，复制/转发不显示文字通道标签", async () => {
    const src = "data:image/png;base64,QUJD";
    server.list = [entry({
      id: "merge-img-edit",
      msg_id: "m-merge-img",
      kind: "merge",
      content: JSON.stringify({ title: "合并", items: [] }),
      edit: { title: "", body: encodeNote(["第一段", "第二段"], [src]), revision: 2, editedAt: 5 },
    })];
    const w = await mountPanel();
    await selectRow(w, "merge-img-edit");
    expect(w.text()).not.toContain(t("records.copyText"));
    expect(w.text()).not.toContain(t("records.forwardText"));
    expect(w.text()).toContain(t("favorite.copy"));
    expect(w.text()).toContain(t("favorite.forward"));
  });

  it("新建笔记：空白稿；保存只提交一次，保存后选中并读回", async () => {
    server.list = [];
    const w = await mountPanel();
    await w.find("[data-create-note]").trigger("click");
    await nextTick();
    expect(draftValues(w)).toEqual({ title: "", body: "" });
    await setDraft(w, "我的标题", "我的正文");
    apiMock.savePersonalRecord.mockImplementation(async (id, title, body, revision) => {
      expect(id).toBeNull();
      expect(revision).toBe(0);
      const key = "note-new";
      server.list = [entry({ id: key, msg_id: key, conv_id: "", sender_id: "me", kind: "text", content: body, origin: "note", favorited: false }), ...server.list];
      server.edits = { [key]: { title, body, revision: 1, editedAt: Date.now() } };
      return key;
    });
    await w.find("[data-save-record]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(apiMock.savePersonalRecord).toHaveBeenCalledTimes(1);
    expect(apiMock.savePersonalRecord).toHaveBeenCalledWith(null, "我的标题", "我的正文", 0);
    expect(w.find('[role="dialog"]').exists()).toBe(false); // 保存成功后关闭编辑器
    expect(rowIds(w)).toEqual(["note-new"]);
    expect(w.text()).toContain("我的标题");
  });

  it("非文本（文件）初始稿：标题是可读文件名，正文留空，不把载荷 JSON 灌进正文", async () => {
    server.list = [fileEntry];
    const w = await mountPanel();
    await selectRow(w, "file1");
    await openEditor(w);
    const v = draftValues(w);
    expect(v.title).toBe("季度报告.pdf");
    expect(v.body).toBe("");
    expect(v.body).not.toContain("path");
    expect(v.body).not.toContain("{");
  });

  it("编辑稿不回写原文：保存提交编辑稿内容，原文快照仍留在详情里", async () => {
    server.list = [fav];
    server.edits = { fav: { title: "原编辑标题", body: "原编辑正文", revision: 1, editedAt: 10 } };
    const w = await mountPanel();
    await selectRow(w, "fav");
    await openEditor(w);
    expect(draftValues(w)).toEqual({ title: "原编辑标题", body: "原编辑正文" });
    await setDraft(w, "我改的标题", "我改的正文");
    apiMock.savePersonalRecord.mockImplementation(async (id, title, body, revision) => {
      server.edits[id as string] = { title, body, revision: revision + 1, editedAt: Date.now() };
      return id as string;
    });
    await w.find("[data-save-record]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(apiMock.savePersonalRecord).toHaveBeenCalledWith("fav", "我改的标题", "我改的正文", 1);
    expect(w.text()).toContain("我改的标题");
    expect(w.text()).toContain("我改的正文");
    expect(w.text()).toContain("收藏原文甲乙"); // 原文快照不变
  });

  it("保存冲突：保留草稿、提示冲突、禁用保存；重载最新版后仍可恢复我的草稿再保存", async () => {
    server.list = [fav];
    server.edits = { fav: { title: "旧标题", body: "旧正文", revision: 1, editedAt: 10 } };
    apiMock.savePersonalRecord.mockRejectedValueOnce(new Error("RECORD_EDIT_CONFLICT"));
    const w = await mountPanel();
    await selectRow(w, "fav");
    await openEditor(w);
    await setDraft(w, "我的新标题", "我的新正文");
    await w.find("[data-save-record]").trigger("click");
    await flushPromises();
    await nextTick();

    expect(apiMock.savePersonalRecord).toHaveBeenCalledWith("fav", "我的新标题", "我的新正文", 1);
    expect(w.find('[role="dialog"]').exists()).toBe(true); // 冲突后编辑器不关闭
    expect(draftValues(w)).toEqual({ title: "我的新标题", body: "我的新正文" }); // 草稿原样保留
    expect(w.find("[data-record-conflict]").exists()).toBe(true);
    expect(w.find("[data-record-conflict]").text()).toContain(t("records.conflict"));
    expect(w.find("[data-save-record]").attributes("disabled")).toBeDefined();
    expect(w.find("[data-reload-latest]").exists()).toBe(true);
    expect(appState.toastError).not.toHaveBeenCalled();

    // 另一窗口已写入 revision 2：重载最新版 → 编辑器换成最新稿，旧草稿进备份。
    server.edits = { fav: { title: "别处标题", body: "别处正文", revision: 2, editedAt: 20 } };
    await w.find("[data-reload-latest]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(draftValues(w)).toEqual({ title: "别处标题", body: "别处正文" });
    expect(w.find("[data-record-conflict]").exists()).toBe(false);
    expect(w.find("[data-record-draft-backup]").exists()).toBe(true);
    expect(w.find("[data-restore-draft]").exists()).toBe(true);
    expect(w.find("[data-save-record]").attributes("disabled")).toBeUndefined();

    // 恢复我的草稿：以最新 revision 为基准保存（显式覆盖，不是静默覆盖）。
    await w.find("[data-restore-draft]").trigger("click");
    await nextTick();
    expect(draftValues(w)).toEqual({ title: "我的新标题", body: "我的新正文" });
    apiMock.savePersonalRecord.mockImplementation(async (id, title, body, revision) => {
      server.edits[id as string] = { title, body, revision: revision + 1, editedAt: 30 };
      return id as string;
    });
    await w.find("[data-save-record]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(apiMock.savePersonalRecord).toHaveBeenLastCalledWith("fav", "我的新标题", "我的新正文", 2);
    expect(w.find('[role="dialog"]').exists()).toBe(false);
    expect(w.text()).toContain("我的新标题");
  });

  it("普通保存失败也保留草稿与未保存状态（toast 报错，编辑器不关）", async () => {
    server.list = [fav];
    apiMock.savePersonalRecord.mockRejectedValueOnce(new Error("磁盘已满"));
    const w = await mountPanel();
    await selectRow(w, "fav");
    await openEditor(w);
    await setDraft(w, "没保存上的标题", "没保存上的正文");
    await w.find("[data-save-record]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(w.find('[role="dialog"]').exists()).toBe(true);
    expect(draftValues(w)).toEqual({ title: "没保存上的标题", body: "没保存上的正文" });
    expect(appState.toastError).toHaveBeenCalledWith(expect.anything(), t("records.saveError"));
  });

  it("记录被另一窗口删除（RECORD_NOT_FOUND）：草稿保留并可另存为新笔记", async () => {
    server.list = [fav];
    server.edits = { fav: { title: "原标题", body: "原正文", revision: 1, editedAt: 10 } };
    apiMock.savePersonalRecord.mockRejectedValueOnce(new Error("RECORD_NOT_FOUND"));
    const w = await mountPanel();
    await selectRow(w, "fav");
    await openEditor(w);
    await setDraft(w, "我的标题", "我的正文");
    await w.find("[data-save-record]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(w.find("[data-record-missing]").exists()).toBe(true);
    expect(draftValues(w)).toEqual({ title: "我的标题", body: "我的正文" });
    // 另一窗口确实删了记录：直接提供「另存为新笔记」恢复草稿。
    server.list = [];
    server.edits = {};
    expect(w.find("[data-save-as-new]").exists()).toBe(true);
    apiMock.savePersonalRecord.mockImplementation(async (id, title, body, revision) => {
      expect(id).toBeNull();
      expect(revision).toBe(0);
      server.list = [entry({ id: "note-recovered", msg_id: "note-recovered", conv_id: "", sender_id: "me", content: body, origin: "note", favorited: false })];
      server.edits = { "note-recovered": { title, body, revision: 1, editedAt: Date.now() } };
      return "note-recovered";
    });
    await w.find("[data-save-as-new]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(apiMock.savePersonalRecord).toHaveBeenLastCalledWith(null, "我的标题", "我的正文", 0);
    expect(rowIds(w)).toEqual(["note-recovered"]);
  });
});

describe("01 自聊旧记录补录：事件/轮询与失败重试", () => {
  it("事件 personal-records-changed 到达时刷新列表", async () => {
    server.list = [];
    const w = await mountPanel();
    await flushPromises();
    expect(chatState.refreshFavorites).toHaveBeenCalledTimes(1);
    expect(typeof recordsChangedCb).toBe("function");
    server.list = [selfPlain];
    apiMock.selfRecordImportStatus.mockResolvedValue({ running: false, pending: 0, failed: 0 });
    recordsChangedCb?.();
    await flushPromises();
    await nextTick();
    expect(chatState.refreshFavorites.mock.calls.length).toBeGreaterThanOrEqual(2);
    expect(rowIds(w)).toEqual(["selfPlain"]);
  });

  it("pending 时轮询刷新直到收敛，并显示补录进度", async () => {
    server.list = [];
    apiMock.selfRecordImportStatus
      .mockResolvedValueOnce({ running: true, pending: 1, failed: 0 })
      .mockResolvedValue({ running: false, pending: 0, failed: 0 });
    const w = await mountPanel();
    await flushPromises();
    await nextTick();
    expect(w.find("[data-record-importing]").exists()).toBe(true);
    expect(w.find("[data-record-importing]").text()).toContain(t("records.importing", { n: 1 }));
    // 打开时 load 拉一次；看到 pending>0 的轮询又拉一次（补录中的列表随之刷新）。
    expect(chatState.refreshFavorites.mock.calls.length).toBeGreaterThanOrEqual(2);
    await sleep(1350);
    await flushPromises();
    await nextTick();
    expect(apiMock.selfRecordImportStatus.mock.calls.length).toBeGreaterThanOrEqual(2); // 轮询确实继续到下一次
    expect(w.find("[data-record-importing]").exists()).toBe(false); // 收敛为 0 后不再显示进度
  });

  it("只剩失败项（!running 且 pending === failed）时停止自动轮询并给重试入口；重试调用 listFavorites 恢复轮询", async () => {
    server.list = [];
    apiMock.selfRecordImportStatus.mockResolvedValue({ running: false, pending: 2, failed: 2 });
    const w = await mountPanel();
    await flushPromises();
    await nextTick();
    expect(w.find("[data-record-import-blocked]").exists()).toBe(true);
    expect(w.find("[data-record-import-blocked]").text()).toContain(t("records.importBlocked"));
    expect(w.find("[data-record-import-retry]").exists()).toBe(true);
    expect(w.find("[data-record-importing]").exists()).toBe(false); // 不再显示「正在补录」的假进度
    const statusCalls = apiMock.selfRecordImportStatus.mock.calls.length;
    const refreshCalls = chatState.refreshFavorites.mock.calls.length;
    await sleep(1400);
    await flushPromises();
    expect(apiMock.selfRecordImportStatus.mock.calls.length).toBe(statusCalls); // 卡在失败项时不得无限轮询
    expect(chatState.refreshFavorites.mock.calls.length).toBe(refreshCalls); // 也不得自动反复拉列表

    // 重试：分页读取会重新排程失败项；状态翻成收敛后轮询停止并最终清掉提示。
    apiMock.listFavoritesPage.mockImplementation(async (req: FavoritePageRequest = {}) => {
      queueMicrotask(() => {
        apiMock.selfRecordImportStatus.mockResolvedValue({ running: false, pending: 0, failed: 0 });
      });
      return serverPage(req);
    });
    await w.find("[data-record-import-retry]").trigger("click");
    await flushPromises();
    await nextTick();
    expect(chatState.refreshFavorites.mock.calls.length).toBeGreaterThan(refreshCalls); // 重试必须重新拉分页
    await sleep(1400);
    await flushPromises();
    await nextTick();
    expect(w.find("[data-record-import-blocked]").exists()).toBe(false); // 重试后收敛则提示消失
  });
});

describe("03 导航与空态图标", () => {
  it("navIcons：个人记录 = notebook-pen，外部链接 = app-window（与旧 bookmark / link2 区分）", () => {
    expect(NAV_ICONS.favorites).toBe("notebook-pen");
    expect(NAV_ICONS.links).toBe("app-window");
    expect(ICON_COMPONENTS["notebook-pen"]).toBeTruthy();
    expect(ICON_COMPONENTS["app-window"]).toBeTruthy();
    expect(ICON_COMPONENTS["bookmark-minus"]).toBeTruthy();
  });

  it("右侧空态用笔记本图标（notebook-pen），不再用 bookmark", async () => {
    server.list = [fav];
    const w = await mountPanel();
    expect(w.find('[data-icon="notebook-pen"]').exists()).toBe(true);
    expect(w.find('[data-icon="bookmark"]').exists()).toBe(false);
  });
});

describe("06 转发：收藏副本按真实发送结果关闭确认窗", () => {
  const groupConv = { id: "group:g1", kind: "group" as const, name: "项目群" };
  const stickerEntry = entry({
    id: "sticker1",
    msg_id: "ms9",
    kind: "image",
    content: JSON.stringify({ name: "开心.png", path: "/tmp/sticker.png", size: 32, subtype: "image", sticker: true }),
    media_path: "/tmp/sticker.png",
    media_size: 32,
  });

  it("单聊文件转发返回 null（失败）不关窗：保留内容、错误档并释放 busy", async () => {
    server.list = [fileEntry];
    chatState.sendFileTo.mockResolvedValueOnce(null);
    const w = await mountPanel();
    await openForward(w);
    await pickForward(w, "conv-1");
    await flushPromises();
    await nextTick();

    expect(chatState.sendFileTo).toHaveBeenCalledTimes(1);
    expect(chatState.sendFileTo).toHaveBeenCalledWith("conv-1", "/tmp/uuid.pdf", undefined, undefined, "季度报告.pdf");
    expect(chatState.sendGroupFileTo).not.toHaveBeenCalled();
    expect(forwardModal(w).exists()).toBe(true);
    expect(forwardModal(w).props("error")).toBe(t("chat.toast.forwardFail"));
    expect(forwardModal(w).props("busy")).toBe(false);
    expect(forwardModal(w).props("snippet")).toContain("季度报告.pdf");
  });

  it("群聊文件转发返回 null（失败）不关窗：保留内容与错误档", async () => {
    server.list = [fileEntry];
    chatState.conversations = [...chatState.conversations, groupConv];
    chatState.sendGroupFileTo.mockResolvedValueOnce(null);
    const w = await mountPanel();
    await openForward(w);
    await pickForward(w, "group:g1");
    await flushPromises();
    await nextTick();

    expect(chatState.sendGroupFileTo).toHaveBeenCalledTimes(1);
    expect(chatState.sendGroupFileTo).toHaveBeenCalledWith("g1", "/tmp/uuid.pdf", undefined, "季度报告.pdf");
    expect(chatState.sendFileTo).not.toHaveBeenCalled();
    expect(forwardModal(w).exists()).toBe(true);
    expect(forwardModal(w).props("error")).toBe(t("chat.toast.forwardFail"));
    expect(forwardModal(w).props("snippet")).toContain("季度报告.pdf");
  });

  it("确认前附件副本消失（available=false）：不发文件、不关窗，提示媒体不可用", async () => {
    server.list = [fileEntry];
    const w = await mountPanel();
    await openForward(w);
    chatState.favorites = chatState.favorites.map((f) =>
      f.id === "file1" ? { ...f, available: false } : f,
    );
    await nextTick();
    await pickForward(w, "conv-1");
    await flushPromises();
    await nextTick();

    expect(chatState.sendFileTo).not.toHaveBeenCalled();
    expect(chatState.sendGroupFileTo).not.toHaveBeenCalled();
    expect(forwardModal(w).exists()).toBe(true);
    expect(forwardModal(w).props("error")).toBe(t("favorite.mediaGone"));
  });

  it("确认前附件路径消失（media_path=null）：不发文件、不关窗，提示媒体不可用", async () => {
    server.list = [fileEntry];
    const w = await mountPanel();
    await openForward(w);
    chatState.favorites = chatState.favorites.map((f) =>
      f.id === "file1" ? { ...f, media_path: null } : f,
    );
    await nextTick();
    await pickForward(w, "conv-1");
    await flushPromises();
    await nextTick();

    expect(chatState.sendFileTo).not.toHaveBeenCalled();
    expect(forwardModal(w).exists()).toBe(true);
    expect(forwardModal(w).props("error")).toBe(t("favorite.mediaGone"));
  });

  it("确认前收藏记录被另一窗口删除：不发文件、不关窗，提示记录不存在", async () => {
    server.list = [fileEntry];
    const w = await mountPanel();
    await openForward(w);
    chatState.favorites = chatState.favorites.filter((f) => f.id !== "file1");
    // 分页后“不在已加载列表”不等于不存在：确认时会按 id 重新取一条。另一窗口真实删除后，
    // 后台库同样查不到它，才应提示记录不存在。
    server.list = server.list.filter((f) => f.id !== "file1");
    await nextTick();
    await pickForward(w, "conv-1");
    await flushPromises();
    await nextTick();

    expect(chatState.sendFileTo).not.toHaveBeenCalled();
    expect(chatState.sendGroupFileTo).not.toHaveBeenCalled();
    expect(forwardModal(w).props("open")).toBe(true);
    expect(forwardModal(w).props("error")).toBe(t("favorite.notFound"));
    expect(appState.toast).toHaveBeenCalledWith(t("favorite.notFound"), "info");
  });

  it("原聊天里已找不到该消息（撤回/删除）时，收藏快照仍按自己的副本转发", async () => {
    server.list = [fav];
    chatState.messages = {}; // 原会话里这条消息已不在
    chatState.send.mockResolvedValueOnce(undefined as never);
    const w = await mountPanel();
    await openForward(w, "fav");
    await pickForward(w, "conv-1");
    await flushPromises();
    await nextTick();

    expect(chatState.send).toHaveBeenCalledWith("conv-1", "收藏原文甲乙", "text");
    expect(forwardModal(w).props("open")).toBe(false);
  });

  it("单聊文件转发返回真实 id（成功）才关闭确认窗", async () => {
    server.list = [fileEntry];
    chatState.sendFileTo.mockResolvedValueOnce("tid-1");
    const w = await mountPanel();
    await openForward(w);
    await pickForward(w, "conv-1");
    await flushPromises();
    await nextTick();

    expect(chatState.sendFileTo).toHaveBeenCalledTimes(1);
    expect(forwardModal(w).props("open")).toBe(false);
  });

  it("提交中重复 pick 只发送一次，成功后只关闭一次", async () => {
    server.list = [fileEntry];
    let release!: (id: string) => void;
    chatState.sendFileTo.mockImplementationOnce(
      () => new Promise<string>((resolve) => { release = resolve; }),
    );
    const w = await mountPanel();
    await openForward(w);
    await pickForward(w, "conv-1");
    await pickForward(w, "conv-1");
    await nextTick();
    expect(chatState.sendFileTo).toHaveBeenCalledTimes(1);
    expect(forwardModal(w).props("busy")).toBe(true);

    release("tid-1");
    await flushPromises();
    await nextTick();
    expect(chatState.sendFileTo).toHaveBeenCalledTimes(1);
    expect(forwardModal(w).props("open")).toBe(false);
  });

  it("失败后保留弹窗与已选目标，原目标重试成功后才关闭", async () => {
    server.list = [fileEntry];
    chatState.sendFileTo.mockResolvedValueOnce(null).mockResolvedValueOnce("tid-1");
    const w = await mountPanel();
    await openForward(w);
    await pickForward(w, "conv-1");
    await flushPromises();
    await nextTick();
    expect(forwardModal(w).exists()).toBe(true);
    expect(forwardModal(w).props("error")).toBe(t("chat.toast.forwardFail"));

    await pickForward(w, "conv-1");
    await flushPromises();
    await nextTick();
    expect(chatState.sendFileTo).toHaveBeenCalledTimes(2);
    expect(chatState.sendFileTo).toHaveBeenNthCalledWith(
      2,
      "conv-1",
      "/tmp/uuid.pdf",
      undefined,
      undefined,
      "季度报告.pdf",
    );
    expect(forwardModal(w).props("open")).toBe(false);
  });

  it("贴纸转发返回成功 id 才关闭；返回空值/抛错保留确认窗", async () => {
    server.list = [stickerEntry];
    apiMock.forwardFavoriteSticker.mockResolvedValueOnce("sid-1");
    const w = await mountPanel();
    await openForward(w, "sticker1");
    await pickForward(w, "conv-1");
    await flushPromises();
    await nextTick();
    expect(apiMock.forwardFavoriteSticker).toHaveBeenCalledWith("conv-1", "sticker1");
    expect(chatState.sendFileTo).not.toHaveBeenCalled();
    expect(forwardModal(w).props("open")).toBe(false);

    // 重新打开一条：后端 reject ⇒ 保留弹窗与错误档。
    await w.find("[data-record-forward]").trigger("click");
    await nextTick();
    apiMock.forwardFavoriteSticker.mockRejectedValueOnce(new Error("code=STICKER_SOURCE_GONE 收藏媒体已被清理"));
    await pickForward(w, "conv-1");
    await flushPromises();
    await nextTick();
    expect(forwardModal(w).exists()).toBe(true);
    expect(forwardModal(w).props("error")).toBeTruthy();

    // 空返回值同样不能当成功。
    apiMock.forwardFavoriteSticker.mockResolvedValueOnce(undefined as unknown as string);
    await pickForward(w, "conv-1");
    await flushPromises();
    await nextTick();
    expect(forwardModal(w).exists()).toBe(true);
    expect(forwardModal(w).props("error")).toBe(t("chat.toast.forwardFail"));
  });

  it("文本转发：chat.send 抛错保持确认窗与错误档；成功才关闭（不误伤抛错契约）", async () => {
    server.list = [fav];
    chatState.send.mockRejectedValueOnce(new Error("code=SEND_LOCAL_WRITE_FAILED 写库失败"));
    const w = await mountPanel();
    await openForward(w, "fav");
    await pickForward(w, "conv-1");
    await flushPromises();
    await nextTick();

    expect(chatState.send).toHaveBeenCalledTimes(1);
    expect(chatState.send).toHaveBeenCalledWith("conv-1", "收藏原文甲乙", "text");
    expect(chatState.sendFileTo).not.toHaveBeenCalled();
    expect(forwardModal(w).exists()).toBe(true);
    expect(forwardModal(w).props("error")).toBeTruthy();
    expect(appState.toastError).toHaveBeenCalled();

    chatState.send.mockResolvedValueOnce(undefined as never);
    await pickForward(w, "conv-1");
    await flushPromises();
    await nextTick();
    expect(chatState.send).toHaveBeenCalledTimes(2);
    expect(forwardModal(w).props("open")).toBe(false);
  });
});
