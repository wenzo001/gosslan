/**
 * 个人「待提测」本机标记（2026-12-15 群任务体验改进）。
 *
 * 语义：只是**当前用户在当前设备**的 TodoList 式勾选 —— “我已完成自己的开发工作，
 * 尚未提交提测/发版”。不是共享任务状态：不改 `TodoItem.status`/event/负责人/验收人，
 * 不发群事件、不进通知、不改「待我处理」统计；其他设备看不到该标记。
 *
 * 存储：`safeStorage`（localStorage 唯一安全出口）。键含 `userId + groupId + todoId`
 * （JSON 数组字符串，避免分隔符与 id 字符冲突），只存存在性与时间戳，不复制标题/正文。
 * 账号从本机移除 / 恢复默认时由 `resetDefaults` 清掉整键；任务永久删除时按组清理。
 * 群离线、成员/任务数据未加载时**不清理**（保留标记）。
 */
import { storageGet, storageSet } from "./safeStorage.ts";

export const TODO_PENDING_SHIP_KEY = "gosslan.todoPendingShip.v1";

/** key = JSON.stringify([userId, groupId, todoId])；value = 标记时间戳（ms）。 */
export type PendingShipMap = Record<string, number>;

export function pendingShipKey(userId: string, groupId: string, todoId: string): string {
  return JSON.stringify([userId, groupId, todoId]);
}

export interface PendingShipParts {
  userId: string;
  groupId: string;
  todoId: string;
}

export function parsePendingShipKey(key: string): PendingShipParts | null {
  try {
    const v = JSON.parse(key) as unknown;
    if (!Array.isArray(v) || v.length !== 3) return null;
    const [userId, groupId, todoId] = v;
    if (typeof userId !== "string" || typeof groupId !== "string" || typeof todoId !== "string") return null;
    if (!userId || !groupId || !todoId) return null;
    return { userId, groupId, todoId };
  } catch {
    return null;
  }
}

/** 容错解析：坏字段丢弃，非法 JSON → 空表（不抛）。 */
export function parsePendingShip(raw: string | null | undefined): PendingShipMap {
  if (!raw) return {};
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return {};
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
  const out: PendingShipMap = {};
  for (const [k, v] of Object.entries(parsed as Record<string, unknown>)) {
    if (!parsePendingShipKey(k)) continue;
    if (typeof v !== "number" || !Number.isFinite(v) || v <= 0) continue;
    out[k] = v;
  }
  return out;
}

export function isPendingShipMarked(
  map: PendingShipMap,
  userId: string,
  groupId: string,
  todoId: string,
): boolean {
  if (!userId || !groupId || !todoId) return false;
  return Object.prototype.hasOwnProperty.call(map, pendingShipKey(userId, groupId, todoId));
}

/** 当前用户 + 当前群下被标记的 todoId 集合（供筛选与行内状态）。 */
export function pendingShipIdsFor(map: PendingShipMap, userId: string, groupId: string): Set<string> {
  const out = new Set<string>();
  if (!userId || !groupId) return out;
  for (const key of Object.keys(map)) {
    const p = parsePendingShipKey(key);
    if (p && p.userId === userId && p.groupId === groupId) out.add(p.todoId);
  }
  return out;
}

/** 切换勾选；返回新表（不修改入参）。 */
export function togglePendingShip(
  map: PendingShipMap,
  userId: string,
  groupId: string,
  todoId: string,
  now: number,
): PendingShipMap {
  if (!userId || !groupId || !todoId) return map;
  const key = pendingShipKey(userId, groupId, todoId);
  const next: PendingShipMap = { ...map };
  if (Object.prototype.hasOwnProperty.call(next, key)) delete next[key];
  else next[key] = now;
  return next;
}

/** 任务永久删除：清掉该群该 todoId 的所有用户标记；无变化返回原引用。 */
export function prunePendingShipForTodo(map: PendingShipMap, groupId: string, todoId: string): PendingShipMap {
  let changed = false;
  const next: PendingShipMap = {};
  for (const [key, at] of Object.entries(map)) {
    const p = parsePendingShipKey(key);
    if (p && p.groupId === groupId && p.todoId === todoId) {
      changed = true;
      continue;
    }
    next[key] = at;
  }
  return changed ? next : map;
}

/**
 * 已知某群任务行已就绪（非加载中/非读失败）时，清掉本群指向已不存在任务的标记。
 * 只在 rowsState === ready 时调用 —— 离线/加载中/读失败一律保留标记。
 */
export function prunePendingShipForGroup(
  map: PendingShipMap,
  groupId: string,
  existingTodoIds: ReadonlySet<string>,
): PendingShipMap {
  let changed = false;
  const next: PendingShipMap = {};
  for (const [key, at] of Object.entries(map)) {
    const p = parsePendingShipKey(key);
    if (p && p.groupId === groupId && !existingTodoIds.has(p.todoId)) {
      changed = true;
      continue;
    }
    next[key] = at;
  }
  return changed ? next : map;
}

export function loadPendingShip(): PendingShipMap {
  return parsePendingShip(storageGet(TODO_PENDING_SHIP_KEY));
}

export function savePendingShip(map: PendingShipMap): void {
  storageSet(TODO_PENDING_SHIP_KEY, JSON.stringify(map));
}
