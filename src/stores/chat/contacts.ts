/**
 * 联系人：附近节点探测、好友名单、好友申请、密钥轮换、收藏。
 *
 * 职责边界：只读写"人的名录"与申请状态；会话行刷新通过 `conversations.refreshConversations`。
 */
import { ref } from "vue";
import { api } from "@/api";
import { mergePeerList } from "@/utils/peerMerge";
import { markFriendsOnlineFrom } from "@/utils/friendOnline";
import { detailText } from "@/composables/useErrorText";
import { t } from "@/i18n";
import type { FavoriteEntry, FavoritePageCursor, FavoritePageResponse, FriendKeyRotation } from "@/types";
import type { ChatContext } from "./runtime";
import {
  compareRecordOrder,
  countManualFavorites,
  matchesRecordTab,
  recordOrigin,
  recordSearchCorpus,
  recordSortTs,
} from "@/utils/personalRecords";
import { parseFileMeta } from "@/utils/fileMeta";

/** 个人记录分页查询（与 `FavoritePanel` 的「全部/收藏/笔记/发给自己」+ 类型筛选 + 搜索一致）。 */
export interface FavoritesQuery {
  origin?: "all" | "favorites" | "notes" | "self";
  kind?: "all" | "text" | "image" | "file" | "card";
  keyword?: string;
}

export function createContactsModule(ctx: ChatContext) {
  const {
    app,
    refreshGuard,
    peers,
    friends,
    friendsLoaded,
    friendsError,
    rawPendingRequests,
    rawOutgoingRequests,
    keyRotations,
    rememberSeenNames,
  } = ctx.state;
  const { refreshConversations } = ctx.api;

  // ---------------- 刷新 ----------------
  /**
   * 后发先至守卫（审计阶段 4 · 4.2）。下面这些 `refresh*` 全是 `x.value = await api.foo()`，
   * 而调用点大量是 `void refreshX()`（群操作成对调两个、好友申请通过、gossip 更新…），
   * IPC 又没有顺序保证 ⇒ 旧快照完全可能后回来，把未读、排序、在线状态整体回退。
   * 同文件的 `refreshTransfers` 已经为这个坑单独修过一次（那次是"进度条永久钉在 0%"），
   * 这里把同一个不变量收成一份实现，并按**被写的状态**分 key —— 不按函数分：
   * `refreshPeers` 与 `searchNearbyPeers` 写的是同一个 `peers`，必须互相作废。
   */

  async function refreshPeers() {
    const tok = refreshGuard.begin("peers");
    const list = await api.getPeers();
    if (!refreshGuard.isCurrent("peers", tok)) return;
    // 整表直写会换掉数组与里面每个对象 ⇒ 凡读过 peers 的渲染全部失效（见 utils/peerMerge）。
    const merged = mergePeerList(peers.value, list);
    if (merged) peers.value = merged;
    rememberSeenNames(list);
  }
  /** 按需探测：群发一次 who_has 后返回周围在线节点（添加好友时调用）。 */
  async function searchNearbyPeers() {
    const tok = refreshGuard.begin("peers");
    const list = await api.searchNearbyPeers();
    // 被更新的一次探测抢走时：不写 peers、也不标注 online（online 是本结果的派生值，
    // 用旧探测结果标会把更新的状态盖回去），但**照常返回**给调用方它要的那份列表。
    if (!refreshGuard.isCurrent("peers", tok)) return peers.value;
    const merged = mergePeerList(peers.value, list);
    if (merged) peers.value = merged;
    rememberSeenNames(list);
    markFriendsOnlineFrom(friends.value, list);
    return peers.value;
  }
  async function refreshFriends() {
    const tok = refreshGuard.begin("friends");
    try {
      const list = await api.getFriends();
      if (!refreshGuard.isCurrent("friends", tok)) return;
      friends.value = list;
      friendsLoaded.value = true;
      friendsError.value = null;
    } catch (e) {
      if (!refreshGuard.isCurrent("friends", tok)) return;
      // 失败**不清空**上一次读到的名单：把"读不到"画成"没有了"就是假陈述。
      friendsError.value = detailText(e, { log: true });
      void app.toastError(e, t("conv.contactsLoadFailed"));
    }
  }
  async function refreshPending() {
    const tok = refreshGuard.begin("pending");
    const list = await api.getPendingRequests();
    if (!refreshGuard.isCurrent("pending", tok)) return;
    rawPendingRequests.value = list;
  }
  /** 我发出的申请：等待中 / 已撤回（终态由后端落库，不靠事件猜）。 */
  async function refreshOutgoingRequests() {
    const tok = refreshGuard.begin("outgoing");
    const list = await api.getOutgoingFriendRequests();
    if (!refreshGuard.isCurrent("outgoing", tok)) return;
    rawOutgoingRequests.value = list;
  }
  /** 重新拉取待确认的好友密钥轮换（后端只保留好友条目，内存态）。 */
  async function refreshKeyRotations() {
    try {
      const list = await api.getFriendKeyRotations();
      const next: Record<string, FriendKeyRotation> = {};
      for (const r of list) next[r.device_id] = r;
      keyRotations.value = next;
    } catch {
      // 老后端没有这个命令时静默（兼容），不影响聊天主流程。
    }
  }
  /** 用户确认是本人后同步好友的新身份密钥；成功后候选由后端事件移除。 */
  async function syncFriendKeys(peerId: string) {
    await api.syncFriendKeys(peerId);
    delete keyRotations.value[peerId];
    keyRotations.value = { ...keyRotations.value };
    await refreshFriends();
    await refreshConversations();
    app.toast(t("friend.keysSynced"), "success");
  }
  async function sendFriendRequest(peerId: string) {
    await api.sendFriendRequest(peerId);
    await refreshOutgoingRequests();
  }
  /**
   * 取消还没被处理的好友申请。
   *
   * 乐观把这一行翻成「已撤回（未确认）」再调后端：用户点完立刻有反馈；
   * 后端回执到达 / 对方已经同意，都会通过 `refreshOutgoingRequests` 把真实终态拉回来。
   * 失败（例如对方刚好先同意了）就回滚并让调用方 toast。
   */
  async function cancelFriendRequest(peerId: string) {
    const prev = rawOutgoingRequests.value;
    rawOutgoingRequests.value = prev.map((r) =>
      r.peer_id === peerId ? { ...r, status: "withdrawn", withdraw_confirmed: false } : r,
    );
    try {
      await api.cancelFriendRequest(peerId);
    } catch (e) {
      rawOutgoingRequests.value = prev;
      throw e;
    }
    await refreshOutgoingRequests();
  }
  /**
   * J1-3（旅程走查 2026-11-20，用户 2026-11-21 拍板）：移除一条出站申请
   * （「已失效」行 / 已撤回确认行）。`restart=true` = 移除后立即以全新
   * first_at 重新申请（后端换协议身份 ⇒ 失效时钟重置）。
   * 乐观：remove 直接从列表消失；restart 把那一行翻回 waiting、first_at 置为
   * 现在；失败回滚并上抛（调用方 toast）。
   */
  async function removeOutgoingRequest(peerId: string, restart: boolean) {
    const prev = rawOutgoingRequests.value;
    rawOutgoingRequests.value = restart
      ? prev.map((r) =>
          r.peer_id === peerId
            ? { ...r, status: "waiting", withdraw_confirmed: false, first_at: Date.now() }
            : r,
        )
      : prev.filter((r) => r.peer_id !== peerId);
    try {
      await api.removeOutgoingFriendRequest(peerId, restart);
    } catch (e) {
      rawOutgoingRequests.value = prev;
      throw e;
    }
    await refreshOutgoingRequests();
  }
  /** 乐观交互：立即移出申请列表，失败回滚（调用方负责 toast）。 */
  async function respondRequest(peerId: string, accept: boolean) {
    const prev = rawPendingRequests.value;
    rawPendingRequests.value = prev.filter((r) => r.from !== peerId);
    try {
      await api.respondFriendRequest(peerId, accept);
    } catch (e) {
      rawPendingRequests.value = prev; // 回滚
      throw e;
    }
    if (accept) {
      await refreshFriends();
      await refreshConversations();
    }
  }

  /** 乐观交互：立即从联系人移除，失败按项加回（不整份覆盖，保留并发新增的好友）。保留聊天记录（后端行为）。 */
  async function removeFriend(peerId: string) {
    const removed = friends.value.find((f) => f.device_id === peerId);
    friends.value = friends.value.filter((f) => f.device_id !== peerId);
    // 后端 remove_friend 会同步删掉密钥轮换候选；乐观一并清，否则聊天顶部的
    // 换钥横幅要等 friend-removed 事件往返后才消失。
    const prevRotation = keyRotations.value[peerId];
    if (prevRotation) {
      const nextRotations = { ...keyRotations.value };
      delete nextRotations[peerId];
      keyRotations.value = nextRotations;
    }
    try {
      await api.removeFriend(peerId);
    } catch (e) {
      // 按项逆操作（审计 P2）：把移除的**那一条**好友加回当前态，不整份恢复快照——
      // 并发期间新增/变更的其他好友不被盖掉。keyRotations 本就按键恢复。
      if (removed && !friends.value.some((f) => f.device_id === peerId)) {
        friends.value = [...friends.value, removed];
      }
      if (prevRotation) {
        keyRotations.value = { ...keyRotations.value, [peerId]: prevRotation };
      }
      throw e;
    }
  }

  // ---------------- 个人记录 / 收藏 ----------------
  // 为什么放 store 而不是收藏面板的本地 ref：个人记录**跨会话、全局可见**（面板只是一个视图），
  // 且"收藏 / 取消收藏"从消息菜单与面板两处发起 —— 状态藏在面板里，另一处就看不到变化。
  //
  // P1-08：`favorites` 只保存**当前查询已加载的页**（服务端按「编辑稿 editedAt 优先，否则
  // favorited_at」的 keyset 分页，附编辑稿与当前页的 available）。不再一次全量拉取
  // `listFavorites + listRecordEdits`，前端也不再对全量做排序/筛选/搜索 —— 这些都在 SQL 里。
  // 全局搜索走 `list_favorites_page(keyword)` 全范围搜索，不依赖这里恰好加载了全部记录。
  const favorites = ref<FavoriteEntry[]>([]);
  /** 当前查询命中的总条数（用于「个人记录（N）」与“还有多少”）。 */
  const favoriteTotal = ref(0);
  /** 聊天收藏总数（不含自聊自动收录与笔记）；人工收藏额度只算这一项。 */
  const favoriteManualCount = ref(0);
  const favoriteHasMore = ref(false);
  const favoritesLoading = ref(false);
  const favoritesLoadingMore = ref(false);
  const favoritesLoaded = ref(false);
  const favoritesError = ref<string | null>(null);
  /** 每页条数（后端上限 200）。 */
  const FAVORITE_PAGE_SIZE = 50;
  /** 收藏是本机唯一没有天然上界的可变长集合；给一个宽松上限防止无限增长。 */
  const MAX_FAVORITES = 1000;
  /** 首页刷新代次：在途的旧首页 / 旧“加载更多”回包据此作废。 */
  let favoritesEpoch = 0;
  let favoritesCursor: FavoritePageCursor | null = null;
  /** 最近一次首页请求的查询；`loadMoreFavorites` 必须沿用同一查询，否则会串页。 */
  let favoritesQuery: Required<FavoritesQuery> = { origin: "all", kind: "all", keyword: "" };

  function normalizeFavoritesQuery(query?: FavoritesQuery): Required<FavoritesQuery> {
    return {
      origin: query?.origin ?? "all",
      kind: query?.kind ?? "all",
      keyword: (query?.keyword ?? "").trim(),
    };
  }

  function legacyKindMatches(kind: string, filter: string): boolean {
    if (filter === "all") return true;
    if (filter === "text") return kind === "text" || kind === "code" || kind === "merge";
    if (filter === "card") return kind === "announcement" || kind === "todo" || kind === "poll";
    return kind === filter;
  }

  /**
   * 兼容回退：只实现了旧接口（`list_favorites` + `list_record_edits`）的后端/测试替身。
   * 排序、分类、类型、搜索与分页仍按同一口径在本地计算（只在接口缺失时走这里，
   * 真实后端永远走 `list_favorites_page` 的 SQL 全范围分页）。
   */
  async function loadLegacyFavoritesPage(
    query: Required<FavoritesQuery>,
    cursor: FavoritePageCursor | null,
  ): Promise<FavoritePageResponse> {
    const [list, edits] = await Promise.all([api.listFavorites(), api.listRecordEdits()]);
    const kw = query.keyword.trim().toLowerCase();
    const filtered = list
      .map((f) => (edits[f.id] ? { ...f, edit: edits[f.id] } : f))
      .filter((f) => matchesRecordTab(f, query.origin))
      .filter((f) => legacyKindMatches(f.kind, query.kind))
      .filter((f) => {
        if (!kw) return true;
        const fileName =
          f.kind === "file" || f.kind === "image" ? (parseFileMeta(f.content)?.name ?? "") : "";
        return recordSearchCorpus(f, f.content, fileName).join(" ").toLowerCase().includes(kw);
      })
      .sort(compareRecordOrder);
    let start = 0;
    if (cursor) {
      const at = filtered.findIndex((f) => f.id === cursor.id);
      start = at >= 0 ? at + 1 : filtered.length;
    }
    const items = filtered.slice(start, start + FAVORITE_PAGE_SIZE);
    const hasMore = start + FAVORITE_PAGE_SIZE < filtered.length;
    const last = items[items.length - 1];
    return {
      items,
      nextCursor: hasMore && last ? { sortTs: recordSortTs(last), id: last.id } : null,
      hasMore,
      total: filtered.length,
      manualCount: countManualFavorites(list),
    };
  }

  /** 人工收藏额度只算聊天收藏：自聊自动收录与笔记都不占额度。 */
  function manualCount(): number {
    return favoritesLoaded.value
      ? favoriteManualCount.value
      : countManualFavorites(favorites.value);
  }

  /**
   * 拉取个人记录第一页并**替换**当前列表（筛选/搜索/编辑/删除后重置到第一页）。
   *
   * `query` 省略 = 回到默认（全部、无搜索）。面板的轮询/事件刷新必须显式传当前筛选，
   * 否则会把用户正在看的筛选结果悄悄冲掉。
   */
  async function refreshFavorites(query?: FavoritesQuery) {
    favoritesQuery = normalizeFavoritesQuery(query);
    const epoch = ++favoritesEpoch;
    // 「收藏 / 取消收藏」从消息菜单与面板两处发起 ⇒ 旧回包不能把新状态盖回去。
    const tok = refreshGuard.begin("favorites");
    favoritesError.value = null;
    favoritesLoading.value = true;
    try {
      const page =
        typeof api.listFavoritesPage === "function"
          ? await api.listFavoritesPage({
              origin: favoritesQuery.origin,
              kind: favoritesQuery.kind,
              keyword: favoritesQuery.keyword,
              cursor: null,
              limit: FAVORITE_PAGE_SIZE,
            })
          : await loadLegacyFavoritesPage(favoritesQuery, null);
      if (epoch !== favoritesEpoch || !refreshGuard.isCurrent("favorites", tok)) return;
      favorites.value = page.items;
      favoriteTotal.value = page.total;
      favoriteManualCount.value = page.manualCount;
      favoriteHasMore.value = page.hasMore;
      favoritesCursor = page.nextCursor;
      favoritesLoaded.value = true;
    } catch (e) {
      if (epoch === favoritesEpoch) favoritesError.value = detailText(e);
      throw e;
    } finally {
      if (epoch === favoritesEpoch) favoritesLoading.value = false;
    }
  }

  /**
   * 沿 keyset 游标追加下一页（面板滚到底 / 点「加载更多」）。失败只记在 `favoritesError`，
   * 已加载的行保留，可再次调用重试同一条游标（游标不前进）。
   */
  async function loadMoreFavorites() {
    if (favoritesLoading.value || favoritesLoadingMore.value) return;
    if (!favoriteHasMore.value || !favoritesCursor) return;
    const epoch = favoritesEpoch;
    const cursor = favoritesCursor;
    favoritesLoadingMore.value = true;
    favoritesError.value = null;
    try {
      const page =
        typeof api.listFavoritesPage === "function"
          ? await api.listFavoritesPage({
              origin: favoritesQuery.origin,
              kind: favoritesQuery.kind,
              keyword: favoritesQuery.keyword,
              cursor,
              limit: FAVORITE_PAGE_SIZE,
            })
          : await loadLegacyFavoritesPage(favoritesQuery, cursor);
      if (epoch !== favoritesEpoch) return; // 期间首页已重置（筛选/搜索/编辑/删除）⇒ 丢弃旧页
      // 防御性去重：后端 keyset 已保证不重不漏；但两页之间若有人编辑导致排序键移动，
      // 至少不让同一条记录在列表里出现两次。
      const seen = new Set(favorites.value.map((f) => f.id));
      favorites.value = [
        ...favorites.value,
        ...page.items.filter((f) => !seen.has(f.id)),
      ];
      favoriteTotal.value = page.total;
      favoriteManualCount.value = page.manualCount;
      favoriteHasMore.value = page.hasMore;
      favoritesCursor = page.nextCursor;
      favoritesLoaded.value = true;
    } catch (e) {
      if (epoch === favoritesEpoch) favoritesError.value = detailText(e);
    } finally {
      if (epoch === favoritesEpoch) favoritesLoadingMore.value = false;
    }
  }

  /**
   * 按 id 取一条记录（含编辑稿/可用性）：先看当前已加载页，找不到再单条向后台取。
   * 深链 `/favorites/:favId` 的目标可能在第 N 页，不能因为“没加载到”就判不存在。
   * 明确不存在返回 null；读取失败原样抛出（调用方区分“没有”与“读不到”）。
   */
  async function fetchFavoriteRecord(id: string): Promise<FavoriteEntry | null> {
    const local = favorites.value.find((f) => f.id === id);
    if (local) return local;
    return api.getFavoriteRecord(id);
  }

  /**
   * 收藏一条消息。返回 `true` = 这次是**新增**，`false` = 早就在收藏里了。
   *
   * 内容与媒体副本一律由后端决定（前端只给 msg_id/conv_id，详见 `add_favorite` 的命令说明）。
   * 判断"是否新增"用**条目 id 是否已在列表里**而不是条数变化：列表可能压根还没加载过
   * （length 为 0），拿长度比会把重复收藏误报成新增。
   */
  async function addFavorite(msgId: string, convId: string): Promise<boolean> {
    // 自聊消息（含已自动收录、尚未收藏的那条）只开 favorited 位，不新增人工收藏额度。
    const selfMessage =
      convId === ctx.state.myDeviceId.value ||
      favorites.value.some((f) => f.msg_id === msgId && recordOrigin(f) === "self");
    if (!selfMessage && manualCount() >= MAX_FAVORITES) {
      app.toast(t("favorite.limitReached", { max: MAX_FAVORITES }), "error");
      return false;
    }
    const rec = await api.addFavorite(msgId, convId);
    const existing = favorites.value.find((f) => f.id === rec.id);
    if (existing) {
      // 自聊记录被主动收藏：同一个 id 从 favorited=false 变 true，对用户是「这次收藏成功」，
      // 不是「已在收藏中」；保留本地编辑稿（add_favorite 不回传 edit）。
      const wasFavorited = existing.favorited === true;
      favorites.value = favorites.value.map((f) =>
        f.id === rec.id ? { ...f, ...rec, edit: f.edit } : f,
      );
      return !wasFavorited && rec.favorited === true;
    }
    // 只有当前列表是「全部 + 无搜索」时才直接前插（新收藏按 editedAt/favorited_at 应排最前）；
    // 若面板正处于某个筛选/搜索结果里，交给它下一次刷新——不能把不匹配筛选的记录混进列表。
    if (
      favoritesQuery.origin === "all" &&
      favoritesQuery.kind === "all" &&
      !favoritesQuery.keyword
    ) {
      favorites.value = [rec, ...favorites.value];
      favoriteTotal.value += 1;
      if (recordOrigin(rec) === "favorite") favoriteManualCount.value += 1;
    }
    return true;
  }

  /** 取消收藏。幂等：已经不在了也不报错（可能另一个窗口刚删过）。 */
  async function removeFavorite(id: string) {
    const target = favorites.value.find((f) => f.id === id);
    await api.removeFavorite(id);
    favorites.value = favorites.value.filter((f) => f.id !== id);
    if (target) {
      favoriteTotal.value = Math.max(0, favoriteTotal.value - 1);
      if (recordOrigin(target) === "favorite" && favoriteManualCount.value > 0) {
        favoriteManualCount.value -= 1;
      }
    }
  }

  /**
   * 取消收藏：只对「发给自己」记录清 favorited，记录仍留在「发给自己」与「全部」。
   * 对其它来源（理论上不会走到）等同显式删除，本地状态与后端 `keep_self` 语义保持一致。
   */
  async function unfavoritePersonalRecord(id: string) {
    const target = favorites.value.find((f) => f.id === id);
    await api.unfavoritePersonalRecord(id);
    if (target && recordOrigin(target) === "self") {
      favorites.value = favorites.value.map((f) => (f.id === id ? { ...f, favorited: false } : f));
    } else {
      favorites.value = favorites.value.filter((f) => f.id !== id);
    }
  }

  /**
   * 批量收藏（多选 → 收藏）。逐条调后端，最后刷一次列表。
   *
   * 为什么串行而不是 `Promise.all`：图片/文件类收藏每条都要把媒体**复制一份**到收藏目录，
   * 并发 100 个文件拷贝只会把磁盘和 db 锁打满；串行慢一点但稳，且每条的结果可数。
   * 单条失败**不中断整批**（已成功的不该被回滚），但失败条数如实返回给调用方报出来。
   */
  async function addFavorites(
    msgIds: string[],
    convId: string,
  ): Promise<{ added: number; already: number; failed: number }> {
    let added = 0;
    let already = 0;
    let failed = 0;
    // 自聊批量收藏只开 favorited 位，不受人工额度限制。
    const selfConv = convId === ctx.state.myDeviceId.value;
    const room = selfConv ? msgIds.length : MAX_FAVORITES - manualCount();
    if (!selfConv && room <= 0) {
      app.toast(t("favorite.limitReached", { max: MAX_FAVORITES }), "error");
      return { added, already, failed };
    }
    const ids = msgIds.slice(0, room);
    if (ids.length < msgIds.length) {
      app.toast(t("favorite.limitReached", { max: MAX_FAVORITES }), "error");
    }
    for (const id of ids) {
      try {
        if (await addFavorite(id, convId)) added += 1;
        else already += 1;
      } catch {
        failed += 1;
      }
    }
    await refreshFavorites();
    return { added, already, failed };
  }

  return {
    refreshPeers,
    searchNearbyPeers,
    refreshFriends,
    refreshPending,
    refreshOutgoingRequests,
    refreshKeyRotations,
    syncFriendKeys,
    sendFriendRequest,
    cancelFriendRequest,
    removeOutgoingRequest,
    respondRequest,
    removeFriend,
    favorites,
    favoriteTotal,
    favoriteManualCount,
    favoriteHasMore,
    favoritesLoading,
    favoritesLoadingMore,
    favoritesLoaded,
    favoritesError,
    refreshFavorites,
    loadMoreFavorites,
    fetchFavoriteRecord,
    addFavorite,
    removeFavorite,
    unfavoritePersonalRecord,
    addFavorites,
  };
}
