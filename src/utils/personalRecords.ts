import { noteSearchText } from "./noteImages.ts";
/**
 * 个人记录（收藏 / 笔记 / 发给自己）的分类与编辑稿规则 —— 前端唯一一份判据。
 *
 * 为什么从组件里抽出来：分类（全部/收藏/笔记/发给自己）、「取消收藏还是删除记录」、
 * 人工收藏额度、编辑器初始稿与搜索语料，在面板和单测里必须同一口径。放在组件里
 * 只能靠源码正则去猜；抽成纯函数后 node --test 能直接喂真实字段组合。
 *
 * 数据来源是后端 `favorites` 表：`origin` 表示独立归属（favorite / self / note），
 * `favorited` 表示是否进入「收藏」分类；两者分离，自聊记录被主动收藏后仍保留 self 归属。
 */
import type { FavoriteEdit, FavoriteEntry, FavoriteOrigin } from "@/types";

/** 个人记录入口的四个分类。 */
export type RecordTab = "all" | "favorites" | "notes" | "self";

/** 顶部分类条（顺序固定：全部 / 收藏 / 笔记 / 发给自己）。 */
export const RECORD_TABS: readonly { key: RecordTab; label: string }[] = [
  { key: "all", label: "favorite.filterAll" },
  { key: "favorites", label: "records.favorites" },
  { key: "notes", label: "records.notes" },
  { key: "self", label: "records.self" },
];

/** 归属判据：缺省（旧后端/旧夹具）按聊天收藏处理，绝不凭 conv_id/sender_id 猜。 */
export function recordOrigin(f: Pick<FavoriteEntry, "origin">): FavoriteOrigin {
  return f.origin === "self" || f.origin === "note" ? f.origin : "favorite";
}

/** 列表里展示的「来源」文案键。 */
export function sourceLabelKey(f: Pick<FavoriteEntry, "origin">): string {
  const origin = recordOrigin(f);
  if (origin === "note") return "records.notes";
  if (origin === "self") return "records.self";
  return "records.favorites";
}

/**
 * 列表排序键：有编辑稿时取 `editedAt`，否则 `favorited_at`。
 * 与后端 `list_favorites_page` 的 `COALESCE(p.edited_at, f.favorited_at)` 同一口径 ——
 * 前端本地排序、分页测试与 SQL 必须用同一个键，否则跨页会出现“看着该在前面的记录落到下一页”。
 */
export function recordSortTs(
  f: Pick<FavoriteEntry, "edit" | "favorited_at">,
): number {
  return f.edit?.editedAt ?? f.favorited_at;
}

/**
 * 稳定全序比较器：`(sortTs DESC, id DESC)`，与后端 keyset 游标 `(sort_ts, id)` 完全一致。
 * 同值必须用 id 破平局，不能依赖数组顺序（分页后每页独立排序，平局会错位）。
 */
export function compareRecordOrder(
  a: Pick<FavoriteEntry, "id" | "edit" | "favorited_at">,
  b: Pick<FavoriteEntry, "id" | "edit" | "favorited_at">,
): number {
  return (
    recordSortTs(b) - recordSortTs(a) ||
    (a.id < b.id ? 1 : a.id > b.id ? -1 : 0)
  );
}

/**
 * 分类判据。
 *
 * - 全部：每条记录只出现一次（自聊记录即使被收藏也仍是同一条，不重复挂）；
 * - 收藏：聊天收藏 + 主动收藏的自聊记录（`favorited`）；
 * - 笔记：独立笔记（`origin === "note"`）；
 * - 发给自己：全部自聊记录（`origin === "self"`，不论是否收藏）。
 */
export function matchesRecordTab(
  f: Pick<FavoriteEntry, "origin" | "favorited">,
  tab: RecordTab,
): boolean {
  if (tab === "all") return true;
  const origin = recordOrigin(f);
  if (tab === "favorites") return origin === "favorite" || f.favorited === true;
  if (tab === "notes") return origin === "note";
  return origin === "self";
}

/**
 * 主按钮是不是「取消收藏」。
 *
 * 只有「发给自己 + 已收藏」是取消收藏（只清 favorited，保留自聊记录）；其余都是显式删除记录。
 * 自聊记录即使已收藏，也要能通过显式删除（行菜单）真正删掉。
 */
export function isUnfavoriteAction(f: Pick<FavoriteEntry, "origin" | "favorited">): boolean {
  return recordOrigin(f) === "self" && f.favorited === true;
}

/** 人工收藏额度只算聊天收藏：自聊与笔记不占额度。 */
export function isManualFavorite(f: Pick<FavoriteEntry, "origin">): boolean {
  return recordOrigin(f) === "favorite";
}

export function countManualFavorites(
  list: readonly Pick<FavoriteEntry, "origin">[],
): number {
  return list.filter(isManualFavorite).length;
}

/** 编辑器里的草稿（`id: null` = 尚未落库的新笔记）。 */
export interface RecordDraft {
  id: string | null;
  title: string;
  body: string;
  revision: number;
}

/**
 * 打开编辑器时的初始稿。
 *
 * - 已有编辑稿：原样载入（含 revision，保存时用于乐观锁）；
 * - 文本/代码且无编辑稿：正文预填原文快照，标题留空；
 * - 非文本（图片/文件/合并/卡片/未知 kind）且无编辑稿：标题预填可读标题，
 *   正文留空 —— **绝不**把内容 JSON / 路径灌进笔记正文。
 */
export function initialRecordDraft(
  f: FavoriteEntry | null | undefined,
  edit: FavoriteEdit | undefined,
  readableTitle: string,
): { title: string; body: string; revision: number } {
  if (f && edit) return { title: edit.title, body: edit.body, revision: edit.revision };
  if (!f) return { title: "", body: "", revision: 0 };
  const textual = f.kind === "text" || f.kind === "code";
  return {
    title: textual ? "" : (readableTitle || ""),
    body: textual ? f.content : "",
    revision: 0,
  };
}

/**
 * 重新载入最新版后编辑器应显示的稿子（与初始稿同一口径，但必定基于服务端最新编辑稿）。
 * 保留服务端 revision，下一次保存以它为基准，不会再次撞上同一个冲突。
 */
export function latestRecordDraft(
  f: FavoriteEntry,
  edit: FavoriteEdit | undefined,
  readableTitle: string,
): { title: string; body: string; revision: number } {
  return initialRecordDraft(f, edit, readableTitle);
}

/**
 * 搜索语料：原文快照 + 文件名 + 编辑稿标题/正文。
 * 列表搜索与全局搜索共用，保证「改完标题/正文立刻能搜到」且原文仍可被搜到。
 */
export function recordSearchCorpus(
  f: Pick<FavoriteEntry, "edit" | "origin">,
  original: string,
  fileName: string,
): string[] {
  const searchable = (value: string) => f.origin === "note" ? noteSearchText(value) : value;
  const body = f.edit?.body ?? "";
  return [searchable(original), fileName, f.edit?.title ?? "", noteSearchText(body)].filter(Boolean);
}

function errorTextOf(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (error && typeof error === "object" && "message" in error) {
    return String((error as { message?: unknown }).message ?? "");
  }
  return String(error ?? "");
}

/** 后端 `save_personal_record` 的乐观锁冲突（`Err("RECORD_EDIT_CONFLICT")`）。 */
export function isRecordEditConflict(error: unknown): boolean {
  return /(?:^|\b)RECORD_EDIT_CONFLICT(?:\b|$)/.test(errorTextOf(error));
}

/** 后端 `save_personal_record` 找不到记录（被另一窗口显式删除）。 */
export function isRecordNotFound(error: unknown): boolean {
  return /(?:^|\b)RECORD_NOT_FOUND(?:\b|$)/.test(errorTextOf(error));
}
