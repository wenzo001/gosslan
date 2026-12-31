import { noteSearchText } from "./noteImages.ts";
import { t } from "@/i18n";
import type { FavoriteEntry, Friend, Group } from "@/types";
import type { TodoRowsByConv } from "@/utils/todos";
import { parseTodo } from "@/utils/todos";
import { pinyinMatch } from "@/utils/pinyinMatch";
import { parseFileMeta } from "@/utils/fileMeta";
import { previewBody } from "@/utils/messages";
import { recordOrigin, recordSearchCorpus, sourceLabelKey } from "@/utils/personalRecords";

/**
 * 全局搜索的**作用域提供者注册表**（方案 §2.5）。
 *
 * 为什么要有这一层：头部那颗搜索按钮的语义已经从「只搜聊天记录」扩成「全局搜索」。
 * 每加一类可搜对象（人员 / 收藏 / 任务 / 共享文件 / 日志）就去改 `ChatSearchDialog` 里
 * 那一串 `computed`，会让"搜索面板"变成所有数据源的汇编处 —— 谁都能往里塞，谁也说不清
 * 一共几类、各自的口径是什么。这里把它收敛成注册表：**一类一个 provider**，
 * 面板只负责把命中按 scope 分组渲染与派发动作。
 *
 * 新增一类的成本 = 写一个 `GlobalSearchProvider` 并 push 进 `GLOBAL_SEARCH_PROVIDERS`，
 * 面板不用改（渲染层按 scope 取分组；动作只认下面三种 `GlobalSearchAction`）。
 *
 * ⚠️ 消息（messages）**不是** provider：它走的是后端 SQL 的逐句命中 + 分页 + 发送人/日期
 * 筛选（`chatSearchQuery`），形态是"异步 + 可筛选 + 两栏结果页"，与这里"本地同步 + 限量"
 * 的命中列表不是一回事。硬塞进来会让 provider 接口长出 `await` 与筛选参数，得不偿失。
 */

/** 命中项能派发的动作。面板据此 emit 给父级，父级只认这几种。 */
export type GlobalSearchAction =
  /** 进某个会话并定位到某条消息（`msgId` 为空 = 只进会话）。 */
  | { type: "conversation"; convId: string; msgId: string }
  /** 进收藏详情 `/favorites/:favId`。 */
  | { type: "favorite"; favId: string };

/** 一条命中。`scope` 就是产出它的 provider key，渲染层靠它分组。 */
export interface GlobalSearchHit {
  scope: string;
  /** 同一分区内的稳定身份（v-for 的 key，不许用下标）。 */
  key: string;
  title: string;
  sub?: string;
  /**
   * 细分类型（人员那一类用来画「好友 / 群成员 / 群聊」徽标）。
   * 不参与分组，只给渲染层做二次区分。
   */
  kind?: string;
  action: GlobalSearchAction;
}

/** provider 能读到的全部数据源。由面板一次性装好传进来（provider 自己不碰 store）。 */
export interface GlobalSearchContext {
  friends: Friend[];
  groups: Group[];
  /** device_id → 可显示名（群成员只有 id）。 */
  nicknameOf: (id: string) => string;
  favorites: FavoriteEntry[];
  /**
   * 可选：后端**全范围**个人记录搜索（SQL 覆盖原文、编辑稿标题/正文、文件名）。
   *
   * 分页后 `favorites` 只代表当前已加载的页，不能当作全量搜索源；提供这一项时
   * `runGlobalSearchAsync` 会用它返回的命中替换同步 favorites 命中（失败/未提供则退回同步）。
   */
  searchFavorites?: (keyword: string) => Promise<FavoriteEntry[]>;
  /** 每个群的任务行（后端全表读，与任务看板同一个取数口）。 */
  groupTodoRows: TodoRowsByConv;
}

export interface GlobalSearchProvider {
  /** 分组键，也用于 i18n 与探针定位。 */
  key: string;
  /** 分组标题的 i18n 键。 */
  labelKey: string;
  /** 分组标题的图标（`iconRegistry` 里的 kebab 名）。 */
  icon: string;
  /** 这一类最多给几条命中（本地搜索，必须有上界，否则大群一搜就是几千行）。 */
  limit: number;
  search(ctx: GlobalSearchContext, keyword: string): GlobalSearchHit[];
}

/** 关键词统一口径：去首尾空白、忽略大小写。空串 = 不搜。 */
function normalize(keyword: string): string {
  return keyword.trim().toLowerCase().replace(/\s+/g, " ");
}

/** 子串命中（大小写不敏感）。用于标题/描述这类"整句"文本。 */
function contains(text: string, kw: string): boolean {
  return !!text && text.toLowerCase().includes(kw);
}

/** 群成员显示名的兜底前缀（「未知成员 xxxx」不是真人名，拼音命中它只会列出一堆无名成员）。 */
const UNKNOWN_MEMBER_PREFIX = () => t("common.unknownMember");

/** 会话显示名：群走群名，单聊走昵称。 */
function conversationName(ctx: GlobalSearchContext, convId: string): string {
  if (convId.startsWith("group:")) {
    const gid = convId.slice("group:".length);
    return ctx.groups.find((g) => g.id === gid)?.name ?? "";
  }
  return ctx.nicknameOf(convId);
}

/**
 * 人员：好友（昵称）、群（群名）、群成员（显示名）。支持汉字全拼与首字母。
 *
 * 口径与「会话列表搜索框」一致（同一个 `pinyinMatch`），所以同一个词在两处命中的是同一个人
 * —— 用户不该在列表里搜得到、在全局搜索里搜不到。
 */
const peopleProvider: GlobalSearchProvider = {
  key: "people",
  labelKey: "search.peopleSection",
  icon: "user-round",
  limit: 20,
  search(ctx, keyword) {
    const kw = normalize(keyword);
    if (!kw) return [];
    const out: GlobalSearchHit[] = [];
    for (const f of ctx.friends) {
      if (out.length >= this.limit) return out;
      if (!pinyinMatch(f.nickname, kw)) continue;
      out.push({
        scope: this.key,
        key: `friend:${f.device_id}`,
        title: f.nickname,
        kind: "friend",
        action: { type: "conversation", convId: f.device_id, msgId: "" },
      });
    }
    for (const g of ctx.groups) {
      if (out.length >= this.limit) return out;
      if (pinyinMatch(g.name, kw)) {
        out.push({
          scope: this.key,
          key: `group:${g.id}`,
          title: g.name,
          sub: t("search.peopleGroupChat"),
          kind: "group",
          action: { type: "conversation", convId: `group:${g.id}`, msgId: "" },
        });
        continue;
      }
      const unknown = UNKNOWN_MEMBER_PREFIX();
      for (const mid of g.members) {
        if (out.length >= this.limit) return out;
        const name = ctx.nicknameOf(mid);
        if (name.startsWith(unknown)) continue;
        if (!pinyinMatch(name, kw)) continue;
        out.push({
          scope: this.key,
          key: `member:${g.id}:${mid}`,
          title: name,
          sub: g.name,
          kind: "member",
          action: { type: "conversation", convId: `group:${g.id}`, msgId: "" },
        });
      }
    }
    return out;
  },
};

/**
 * 收藏：文本/代码取 content，卡片类取 `previewBody` 的人话，图片/文件再拼上文件名。
 *
 * 与 `FavoritePanel` 的列表文案同一口径 —— 否则会出现"列表里写着『图片 3.2MB』、
 * 搜索却只认 JSON 里的 path"这种自相矛盾。
 */
/**
 * 把一批个人记录映射成收藏分区的命中。
 *
 * 提取成独立函数是 P1-08 的单一真源：同步回退（已加载页）与后端全范围搜索
 * （`assumeMatched=true`，SQL 已经按同一语料筛过）共用标题/来源/动作口径，
 * 避免“同步列表能搜到的标题格式”和“后端搜到的标题格式”分叉。
 */
export function favoriteHitsFromEntries(
  ctx: GlobalSearchContext,
  favorites: readonly FavoriteEntry[],
  keyword: string,
  options: { assumeMatched?: boolean; limit?: number } = {},
): GlobalSearchHit[] {
  const kw = normalize(keyword);
  if (!kw) return [];
  const limit = options.limit ?? 20;
  const out: GlobalSearchHit[] = [];
  for (const f of favorites) {
    if (out.length >= limit) break;
    // 文件名取收藏载荷 `content.name`（用户原始文件名）；`media_path` 是 `{收藏id}.{ext}` 副本路径，
    // 拿它的 basename 当索引/标题既搜不到原名，又会把 `[文件]` 以外的 uuid 泄漏给用户（2026-12-18）。
    const fileName =
      f.kind === "file" || f.kind === "image" ? (parseFileMeta(f.content)?.name ?? "") : "";
    const plain = (value: string) => f.origin === "note" ? noteSearchText(value) : value;
    const original = previewBody(f.kind, f.content, 0);
    // 编辑稿标题/正文与原文快照同时入索引：改完标题/正文立刻能搜到，原文也仍可被搜到。
    const body = f.edit?.title || noteSearchText(f.edit?.body ?? "").slice(0, 100) || plain(original);
    if (
      !options.assumeMatched &&
      !recordSearchCorpus(f, original, fileName).some((text) => contains(text, kw))
    ) {
      continue;
    }
    const origin = recordOrigin(f);
    out.push({
      scope: "favorites",
      key: `fav:${f.id}`,
      // 编辑稿标题优先于文件名；笔记没有附件名，直接落到编辑稿标题/正文。
      title: f.edit?.title || fileName || body || t("favorite.untitled"),
      sub: [t(sourceLabelKey(f)), origin === "note" ? "" : ctx.nicknameOf(f.sender_id)]
        .filter(Boolean)
        .join(" · ") || undefined,
      action: { type: "favorite", favId: f.id },
    });
  }
  return out;
}

const favoritesProvider: GlobalSearchProvider = {
  key: "favorites",
  labelKey: "search.favoritesSection",
  icon: "star",
  limit: 20,
  search(ctx, keyword) {
    return favoriteHitsFromEntries(ctx, ctx.favorites, keyword, { limit: this.limit });
  },
};

/**
 * 任务：搜「任务创建行」的标题与描述，命中直接进任务所在群并定位到那一条。
 *
 * 只读 `groupTodoRows`（后端全表读，与徽标/看板同一个取数口），不另开"全局任务搜索"接口：
 * 同一份数据在两个家会出现"徽标有、搜索没有"的分叉。
 *
 * 状态（完成/做不了）不在这里折叠 —— 命中的是"这条任务存在过"，点进去看的是它会话里的
 * 上下文，折叠后的终态在那边天然可见；这里折叠反而要多读一遍 todo_update/todo_reply 行。
 */
const todosProvider: GlobalSearchProvider = {
  key: "todos",
  labelKey: "search.todosSection",
  icon: "list-todo",
  limit: 20,
  search(ctx, keyword) {
    const kw = normalize(keyword);
    if (!kw) return [];
    const out: GlobalSearchHit[] = [];
    for (const [convId, rows] of Object.entries(ctx.groupTodoRows)) {
      if (out.length >= this.limit) break;
      for (const rec of rows) {
        if (out.length >= this.limit) break;
        if (rec.kind !== "todo") continue;
        const def = parseTodo(rec);
        if (!def) continue;
        if (!contains(def.title, kw) && !contains(def.description, kw)) continue;
        out.push({
          scope: this.key,
          key: `todo:${rec.msg_id}`,
          title: def.title || t("todo.untitled"),
          sub: conversationName(ctx, convId) || undefined,
          action: { type: "conversation", convId, msgId: rec.msg_id },
        });
      }
    }
    return out;
  },
};

/**
 * 注册表。顺序 = 面板里的分区顺序（先人、再收藏、再任务）。
 * 新增一类：写一个 provider 加到这里，面板零改动。
 */
export const GLOBAL_SEARCH_PROVIDERS: GlobalSearchProvider[] = [
  peopleProvider,
  favoritesProvider,
  todosProvider,
];

/** 一次跑完全部 provider，按 provider 顺序拼接（同一条命中只在自己的 scope 里）。 */
export function runGlobalSearch(ctx: GlobalSearchContext, keyword: string): GlobalSearchHit[] {
  if (!normalize(keyword)) return [];
  const out: GlobalSearchHit[] = [];
  for (const p of GLOBAL_SEARCH_PROVIDERS) out.push(...p.search(ctx, keyword));
  return out;
}

/**
 * 全局搜索的异步版本（P1-08）：人员/任务仍走同步 provider；个人记录改由
 * `ctx.searchFavorites` 做**全量**搜索（后端 SQL，覆盖原文/编辑稿/文件名），
 * 不再受“前端只加载了前几页”限制。
 *
 * - 未提供 `searchFavorites` 或后端搜索失败 ⇒ 原样退回同步命中（已加载页），不假装没有结果；
 * - 成功 ⇒ 用后端命中**替换**同步 favorites 命中（避免重复，也避免旧页结果混入）。
 */
export async function runGlobalSearchAsync(
  ctx: GlobalSearchContext,
  keyword: string,
): Promise<GlobalSearchHit[]> {
  const kw = normalize(keyword);
  if (!kw) return [];
  const local = runGlobalSearch(ctx, keyword);
  if (!ctx.searchFavorites) return local;
  try {
    const entries = await ctx.searchFavorites(kw);
    const remote = favoriteHitsFromEntries(ctx, entries, keyword, { assumeMatched: true, limit: 20 });
    return [...local.filter((h) => h.scope !== "favorites"), ...remote];
  } catch {
    return local;
  }
}

/** 取某个 scope 的命中（面板按分区渲染时用）。 */
export function hitsOfScope(hits: GlobalSearchHit[], scope: string): GlobalSearchHit[] {
  return hits.filter((h) => h.scope === scope);
}
