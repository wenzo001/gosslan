/**
 * 个人记录 store 行为（T2/Vitest）：分类归属、取消收藏只清 favorited、显式删除后重拉不复活、
 * 自聊/笔记不占人工收藏额度、收藏自聊记录时复用同一条（保留编辑稿）。
 *
 * 这里直接跑真实的 `createContactsModule`（不是把 store 整个 mock 掉）：面板只看状态，
 * 真正决定「取消收藏后记录还在不在」「额度算谁」的是这一层。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { computed, ref } from "vue";
import type { FavoriteEntry, FavoritePageRequest, FavoritePageResponse } from "@/types";
import type { ChatContext } from "./runtime";
import { parseFileMeta } from "@/utils/fileMeta";

const apiMock = vi.hoisted(() => ({
  listFavorites: vi.fn(),
  listRecordEdits: vi.fn(),
  listFavoritesPage: vi.fn(),
  getFavoriteRecord: vi.fn(),
  addFavorite: vi.fn(),
  removeFavorite: vi.fn(),
  unfavoritePersonalRecord: vi.fn(),
}));
vi.mock("@/api", () => ({ api: apiMock }));

import { createContactsModule } from "./contacts";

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

const selfFav = entry({ id: "selfFav", msg_id: "ms1", conv_id: "me", sender_id: "me", content: "自聊已收藏", origin: "self", favorited: true });
const selfPlain = entry({ id: "selfPlain", msg_id: "ms2", conv_id: "me", sender_id: "me", content: "自聊未收藏", origin: "self", favorited: false });
const fav = entry({ id: "fav", msg_id: "mf1", conv_id: "conv-1", sender_id: "peer-1", content: "聊天收藏" });
const note = entry({ id: "note", msg_id: "note-1", conv_id: "", sender_id: "me", content: "笔记正文", origin: "note", favorited: false });

function makeModule() {
  const toast = vi.fn();
  const state = {
    app: { toast, toastError: vi.fn() },
    refreshGuard: { begin: vi.fn(() => 1), isCurrent: vi.fn(() => true) },
    peers: ref([]),
    friends: ref([]),
    friendsLoaded: ref(false),
    friendsError: ref(null),
    rawPendingRequests: ref([]),
    rawOutgoingRequests: ref([]),
    keyRotations: ref({}),
    rememberSeenNames: vi.fn(),
    myDeviceId: computed(() => "me"),
  };
  const ctx = { state, api: { refreshConversations: vi.fn() } } as unknown as ChatContext;
  return { mod: createContactsModule(ctx), toast };
}

let serverList: FavoriteEntry[] = [];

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
  return [f.content, f.edit?.title ?? "", f.edit?.body ?? "", fileName]
    .join(" ")
    .toLowerCase()
    .includes(kw);
}
/** 伪造后端 `list_favorites_page`：排序 / 过滤 / keyset 游标语义与 SQL 一致。 */
function serverPage(req: FavoritePageRequest = {}): FavoritePageResponse {
  const origin = req.origin ?? "all";
  const kind = req.kind ?? "all";
  const kw = (req.keyword ?? "").trim().toLowerCase();
  const all = serverList
    .filter((f) => matchesPageFilter(f, origin, kind, kw))
    .sort((a, b) => sortKeyOf(b) - sortKeyOf(a) || b.id.localeCompare(a.id));
  const limit = req.limit ?? 50;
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
    manualCount: serverList.filter((f) => f.origin !== "self" && f.origin !== "note").length,
  };
}

beforeEach(() => {
  serverList = [];
  apiMock.listFavorites.mockReset();
  apiMock.listRecordEdits.mockReset();
  apiMock.listFavoritesPage.mockReset();
  apiMock.getFavoriteRecord.mockReset();
  apiMock.addFavorite.mockReset();
  apiMock.removeFavorite.mockReset();
  apiMock.unfavoritePersonalRecord.mockReset();
  apiMock.listFavorites.mockImplementation(async () => serverList.map((f) => ({ ...f })));
  apiMock.listRecordEdits.mockResolvedValue({});
  apiMock.listFavoritesPage.mockImplementation(async (req: FavoritePageRequest = {}) => serverPage(req));
  apiMock.getFavoriteRecord.mockImplementation(async (id: string) =>
    serverList.find((f) => f.id === id) ? { ...serverList.find((f) => f.id === id)! } : null,
  );
  apiMock.removeFavorite.mockResolvedValue(undefined);
  apiMock.unfavoritePersonalRecord.mockResolvedValue(undefined);
});

describe("个人记录 store", () => {
  it("refreshFavorites 走分页接口：编辑稿随页返回并原样保留，不再全量拉 list_record_edits", async () => {
    serverList = [
      { ...fav, edit: { title: "改过的标题", body: "编辑稿正文", revision: 2, editedAt: 50 } },
      selfFav,
      note,
    ];
    const { mod } = makeModule();
    await mod.refreshFavorites();
    expect(mod.favorites.value).toHaveLength(3);
    expect(mod.favorites.value.find((f) => f.id === "fav")?.edit).toEqual({
      title: "改过的标题", body: "编辑稿正文", revision: 2, editedAt: 50,
    });
    expect(mod.favorites.value.find((f) => f.id === "selfFav")?.edit).toBeUndefined();
    expect(apiMock.listFavoritesPage).toHaveBeenCalledWith(
      expect.objectContaining({ origin: "all", kind: "all", keyword: "", cursor: null, limit: 50 }),
    );
    expect(apiMock.listFavorites).not.toHaveBeenCalled();
    expect(apiMock.listRecordEdits).not.toHaveBeenCalled();
    expect(mod.favoriteTotal.value).toBe(3);
    expect(mod.favoriteManualCount.value).toBe(1); // 只算聊天收藏，自聊/笔记不占额度
  });

  it("对已自动收录的自聊记录点收藏：复用同一条，只打开 favorited，并保留编辑稿", async () => {
    const withEdit = { ...selfPlain, edit: { title: "我的标题", body: "我的正文", revision: 1, editedAt: 9 } };
    serverList = [withEdit];
    apiMock.addFavorite.mockResolvedValue({ ...withEdit, favorited: true, edit: undefined });
    const { mod } = makeModule();
    await mod.refreshFavorites();
    const added = await mod.addFavorite("ms2", "me");
    expect(added).toBe(true); // 这次是「收藏成功」，不是「已在收藏中」
    expect(mod.favorites.value).toHaveLength(1); // 全部里只有一条，不新增重复记录
    expect(mod.favorites.value[0].favorited).toBe(true);
    expect(mod.favorites.value[0].edit?.title).toBe("我的标题"); // 本地编辑稿不被 add_favorite 的回包覆盖
    expect(apiMock.addFavorite).toHaveBeenCalledWith("ms2", "me");
  });

  it("聊天收藏已存在时 addFavorite 仍返回 false（「已在收藏中」）", async () => {
    serverList = [fav];
    apiMock.addFavorite.mockResolvedValue(fav);
    const { mod } = makeModule();
    await mod.refreshFavorites();
    expect(await mod.addFavorite("mf1", "conv-1")).toBe(false);
    expect(mod.favorites.value).toHaveLength(1);
  });

  it("人工额度只算聊天收藏：1000 条已满时自聊仍可收藏，普通消息被额度拦下", async () => {
    const many = Array.from({ length: 1000 }, (_, i) =>
      entry({ id: `fav-${i}`, msg_id: `mf-${i}`, conv_id: "conv-1", favorited: true, favorited_at: i + 1 }),
    );
    serverList = [...many, selfPlain, note];
    apiMock.addFavorite.mockImplementation(async (msgId: string) => {
      const found = serverList.find((f) => f.msg_id === msgId);
      if (!found) throw new Error("missing");
      return { ...found, favorited: true };
    });
    const { mod, toast } = makeModule();
    await mod.refreshFavorites();
    expect(await mod.addFavorite("ms2", "me")).toBe(true); // 自聊不占人工额度
    expect(toast).not.toHaveBeenCalledWith(expect.stringContaining("1000"), "error");
    expect(await mod.addFavorite("mf-new", "conv-1")).toBe(false); // 普通收藏在 1000 条上限处被拦下
    expect(apiMock.addFavorite).toHaveBeenCalledTimes(1);
    expect(toast).toHaveBeenCalledWith(expect.stringContaining("1000"), "error");
  });

  it("批量收藏自聊：不受人工额度限制，整批都尝试", async () => {
    const many = Array.from({ length: 1000 }, (_, i) =>
      entry({ id: `fav-${i}`, msg_id: `mf-${i}`, conv_id: "conv-1", favorited: true, favorited_at: i + 1 }),
    );
    const s1 = entry({ id: "s1", msg_id: "ms1", conv_id: "me", sender_id: "me", origin: "self", favorited: false });
    const s2 = entry({ id: "s2", msg_id: "ms2", conv_id: "me", sender_id: "me", origin: "self", favorited: false });
    serverList = [...many, s1, s2];
    apiMock.addFavorite.mockImplementation(async (msgId: string) => ({ ...serverList.find((f) => f.msg_id === msgId)!, favorited: true }));
    const { mod } = makeModule();
    await mod.refreshFavorites();
    const r = await mod.addFavorites(["ms1", "ms2"], "me");
    expect(r).toEqual({ added: 2, already: 0, failed: 0 });
    expect(apiMock.addFavorite).toHaveBeenCalledTimes(2);
  });

  it("取消收藏自聊记录：只清 favorited，记录仍在（不调用 removeFavorite）", async () => {
    serverList = [selfFav, selfPlain, fav];
    apiMock.unfavoritePersonalRecord.mockImplementation(async (id: string) => {
      const found = serverList.find((f) => f.id === id);
      if (found && found.origin === "self") found.favorited = false;
    });
    const { mod } = makeModule();
    await mod.refreshFavorites();
    await mod.unfavoritePersonalRecord("selfFav");
    expect(apiMock.unfavoritePersonalRecord).toHaveBeenCalledWith("selfFav");
    expect(apiMock.removeFavorite).not.toHaveBeenCalled();
    expect(mod.favorites.value.find((f) => f.id === "selfFav")).toMatchObject({ origin: "self", favorited: false });
    expect(mod.favorites.value).toHaveLength(3); // 自聊记录没有被删掉
    expect(mod.favorites.value.some((f) => f.id === "selfFav")).toBe(true);
  });

  it("显式删除记录后：本地立即移除，刷新列表也不会复活（后端墓碑/排除标记的镜像）", async () => {
    serverList = [selfPlain, fav];
    apiMock.removeFavorite.mockImplementation(async (id: string) => {
      // 后端 delete_favorite 写 removed=1 墓碑，补录/重扫不会把它加回来 ⇒ 之后的 list 不含该 id。
      serverList = serverList.filter((f) => f.id !== id);
    });
    const { mod } = makeModule();
    await mod.refreshFavorites();
    await mod.removeFavorite("selfPlain");
    expect(apiMock.removeFavorite).toHaveBeenCalledWith("selfPlain");
    expect(mod.favorites.value.some((f) => f.id === "selfPlain")).toBe(false);
    await mod.refreshFavorites();
    expect(mod.favorites.value.some((f) => f.id === "selfPlain")).toBe(false); // 重新拉取后已删除记录不得复活
    expect(mod.favorites.value.map((f) => f.id)).toEqual(["fav"]);
  });

  it("1000 条记录按 keyset 游标逐页加载：不重不漏、total 稳定、编辑稿记录排最前", async () => {
    const base = 1_700_000_000_000;
    const many = Array.from({ length: 1000 }, (_, i) =>
      entry({
        id: `fav-${String(i).padStart(4, "0")}`,
        msg_id: `mf-${i}`,
        conv_id: "conv-1",
        favorited_at: base + i,
      }),
    );
    // 最旧的一条带编辑稿：editedAt 优先于 favorited_at，应排在最前。
    many[0] = { ...many[0], edit: { title: "最旧但刚编辑", body: "正文", revision: 2, editedAt: base + 999_999 } };
    serverList = many;
    const { mod } = makeModule();
    await mod.refreshFavorites();
    expect(mod.favorites.value).toHaveLength(50);
    expect(mod.favoriteTotal.value).toBe(1000);
    expect(mod.favoriteHasMore.value).toBe(true);
    expect(mod.favorites.value[0].id).toBe("fav-0000");
    expect(mod.favorites.value[0].edit?.title).toBe("最旧但刚编辑");

    let guard = 0;
    while (mod.favoriteHasMore.value) {
      await mod.loadMoreFavorites();
      guard += 1;
      expect(guard).toBeLessThan(30); // 50 条/页 × 20 页
    }
    const ids = mod.favorites.value.map((f) => f.id);
    expect(ids).toHaveLength(1000);
    expect(new Set(ids).size).toBe(1000); // 不重复
    expect(ids[0]).toBe("fav-0000"); // 编辑稿排最前
    expect(ids[1]).toBe("fav-0999"); // 其余按 favorited_at DESC
    expect(ids[ids.length - 1]).toBe("fav-0001");
    // 首页一次请求 + 19 次游标续页；每次续页都带 cursor 而不是 offset。
    expect(apiMock.listFavoritesPage).toHaveBeenCalledTimes(20);
    expect(apiMock.listFavoritesPage.mock.calls[1][0]).toMatchObject({
      origin: "all",
      kind: "all",
      keyword: "",
      limit: 50,
      // 首页最后一行是 fav-0951（fav-0000 因编辑稿排在最前，其余按 favorited_at DESC）。
      cursor: { sortTs: base + 951, id: "fav-0951" },
    });
    expect(apiMock.listFavoritesPage.mock.calls[1][0]).not.toHaveProperty("offset");
  });

  it("分类/搜索查询传给后端分页；首页刷新会作废在途的旧页回包", async () => {
    serverList = [
      fav,
      selfFav,
      selfPlain,
      { ...note, edit: { title: "笔记标题", body: "笔记正文", revision: 1, editedAt: 60 } },
    ];
    const { mod } = makeModule();
    await mod.refreshFavorites({ origin: "notes", kind: "all", keyword: "笔记" });
    expect(apiMock.listFavoritesPage).toHaveBeenLastCalledWith(
      expect.objectContaining({ origin: "notes", kind: "all", keyword: "笔记", cursor: null }),
    );
    expect(mod.favorites.value.map((f) => f.id)).toEqual(["note"]);
    expect(mod.favoriteTotal.value).toBe(1);
    // manualCount 是全库人工收藏数，不受当前筛选影响（额度判断不能跟着筛选缩水）。
    expect(mod.favoriteManualCount.value).toBe(1); // 只有 fav；自聊（即使已收藏）与笔记不占人工额度

    // 旧“加载更多”回包晚到：期间首页已重置为全部，旧页不得追加进新列表。
    let releaseMore!: (page: FavoritePageResponse) => void;
    serverList = [
      ...Array.from({ length: 120 }, (_, i) =>
        entry({ id: `p-${String(i).padStart(3, "0")}`, msg_id: `pm-${i}`, favorited_at: 1000 - i }),
      ),
      { ...note },
    ];
    await mod.refreshFavorites();
    expect(mod.favorites.value).toHaveLength(50);
    apiMock.listFavoritesPage.mockImplementationOnce(
      () => new Promise<FavoritePageResponse>((resolve) => { releaseMore = resolve; }),
    );
    const more = mod.loadMoreFavorites();
    // 页面切换（新首页刷新）在旧页回包之前完成
    apiMock.listFavoritesPage.mockImplementationOnce(async (req: FavoritePageRequest = {}) => serverPage(req));
    await mod.refreshFavorites({ origin: "notes" });
    releaseMore({
      items: [{ ...fav, id: "stale-old-page" }],
      nextCursor: null,
      hasMore: false,
      total: 120,
      manualCount: 120,
    });
    await more;
    expect(mod.favorites.value.some((f) => f.id === "stale-old-page")).toBe(false);
    expect(mod.favorites.value.map((f) => f.id)).toEqual(["note"]);
  });

  it("深链目标不在已加载页：fetchFavoriteRecord 按 id 单条取回，已加载的则不重复 IPC", async () => {
    const many = Array.from({ length: 120 }, (_, i) =>
      entry({ id: `d-${String(i).padStart(3, "0")}`, msg_id: `dm-${i}`, favorited_at: 1000 - i }),
    );
    // 编辑稿时间早于其它记录的收藏时间：它仍排在最后一页（页外）。
    many[119] = { ...many[119], edit: { title: "最旧记录编辑稿", body: "x", revision: 1, editedAt: 500 } };
    serverList = many;
    const { mod } = makeModule();
    await mod.refreshFavorites();
    // 已加载页内：不发 getFavoriteRecord
    expect((await mod.fetchFavoriteRecord("d-000"))?.id).toBe("d-000");
    expect(apiMock.getFavoriteRecord).not.toHaveBeenCalled();
    // 未加载的第 120 条：按 id 单条取回（含 edit）
    const target = await mod.fetchFavoriteRecord("d-119");
    expect(apiMock.getFavoriteRecord).toHaveBeenCalledWith("d-119");
    expect(target?.id).toBe("d-119");
    expect(target?.edit?.title).toBe("最旧记录编辑稿");
    // 明确不存在返回 null
    expect(await mod.fetchFavoriteRecord("no-such-id")).toBeNull();
  });

  it("旧后端只提供 listFavorites + listRecordEdits 时回退到兼容路径（同一排序/搜索/分页口径）", async () => {
    const base = 1_700_000_000_000;
    const many = Array.from({ length: 60 }, (_, i) =>
      entry({ id: `old-${String(i).padStart(3, "0")}`, msg_id: `om-${i}`, favorited_at: base + i }),
    );
    many[0] = { ...many[0], edit: { title: "最旧但刚编辑", body: "正文", revision: 2, editedAt: base + 999 } };
    many[59] = { ...many[59], content: "旧接口全量搜到的词" };
    serverList = many;
    const saved = apiMock.listFavoritesPage;
    (apiMock as unknown as { listFavoritesPage?: unknown }).listFavoritesPage = undefined;
    try {
      const { mod } = makeModule();
      await mod.refreshFavorites();
      expect(apiMock.listFavorites).toHaveBeenCalled();
      expect(apiMock.listRecordEdits).toHaveBeenCalled();
      expect(mod.favorites.value).toHaveLength(50);
      expect(mod.favorites.value[0].id).toBe("old-000");
      expect(mod.favorites.value[0].edit?.title).toBe("最旧但刚编辑");
      expect(mod.favoriteHasMore.value).toBe(true);
      await mod.loadMoreFavorites();
      expect(mod.favorites.value).toHaveLength(60);
      expect(new Set(mod.favorites.value.map((f) => f.id)).size).toBe(60);

      await mod.refreshFavorites({ keyword: "全量搜到" });
      expect(mod.favorites.value.map((f) => f.id)).toEqual(["old-059"]);
    } finally {
      apiMock.listFavoritesPage = saved;
    }
  });
});
