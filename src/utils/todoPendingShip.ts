/**
 * 个人「待提测」本机标记（2026-12-15 群任务体验改进）。
 *
 * 语义：只是**当前用户在当前设备**的 TodoList 式勾选 —— “我已完成自己的开发工作，
 * 尚未提交提测/发版”。不是共享任务状态：不改 `TodoItem.status`/event/负责人/验收人，
 * 不发群事件、不进通知、不改「待我处理」统计；其他设备看不到该标记。
 *
 * 存储：`safeStorage`（localStorage 唯一安全出口）。每条标记按
 * `userId + groupId + todoId`（JSON 数组字符串，避免分隔符与 id 冲突）**独立成键**，
 * 值为标记时间戳；只存存在性与时间戳，不复制标题/正文。逐条写入让两个窗口同时修改
 * 不同任务时不会整表覆盖（旧版 `gosslan.todoPendingShip.v1` 聚合表只作迁移来源）。
 *
 * 旧数据迁移：读取旧聚合键 → 逐条写入逐条键 → 逐条回读确认全部持久化 → 才删除旧键。
 * 任何一次写入失败都保留旧键，并由 `loadPendingShip` 合并返回，避免迁移期间丢标记；
 * 多窗口同时首次迁移时逐条写入同值幂等，且旧键已被其它窗口删除后不再用旧快照写回。
 *
 * 清理：账号从本机移除 / 恢复默认时由 `resetDefaults` 清掉全部逐条键与旧键；任务永久
 * 删除时按 (groupId, todoId) 清掉对应条目；群离线、成员/任务数据未加载时**不清理**。
 */
import {
  storageGet,
  storageKeys,
  storageRemove,
  storageSet,
  type SafeStorage,
} from "./safeStorage.ts";

/** 旧版聚合键（仅作迁移来源；迁移完成后删除）。 */
export const TODO_PENDING_SHIP_LEGACY_KEY = "gosslan.todoPendingShip.v1";
/** 向后兼容旧名字：仍指旧聚合键。 */
export const TODO_PENDING_SHIP_KEY = TODO_PENDING_SHIP_LEGACY_KEY;
/** 逐条键前缀：`前缀 + JSON.stringify([userId, groupId, todoId])`。 */
export const TODO_PENDING_SHIP_ENTRY_PREFIX = "gosslan.todoPendingShip.v2.";

/** key = JSON.stringify([userId, groupId, todoId])；value = 标记时间戳（ms）。 */
export type PendingShipMap = Record<string, number>;

export interface PendingShipParts {
  userId: string;
  groupId: string;
  todoId: string;
}

export interface PendingShipWriteResult {
  /** 写入/删除后实际生效的标记状态。 */
  marked: boolean;
  /** 本次操作前的持久化状态（用于提示文案）。 */
  wasMarked: boolean;
  /** 存储操作是否成功；失败时调用方按未变更处理。 */
  persisted: boolean;
}

const defaultStore: SafeStorage = {
  get: storageGet,
  set: storageSet,
  remove: storageRemove,
  keys: storageKeys,
};

/** 兼容只实现读写删的注入存储：缺枚举能力时按无键处理（不抛）。 */
function listStoreKeys(store: SafeStorage, prefix: string): string[] {
  return store.keys ? store.keys(prefix) : [];
}

export function pendingShipKey(userId: string, groupId: string, todoId: string): string {
  return JSON.stringify([userId, groupId, todoId]);
}

/** 单条标记的完整存储键。 */
export function pendingShipEntryKey(userId: string, groupId: string, todoId: string): string {
  return TODO_PENDING_SHIP_ENTRY_PREFIX + pendingShipKey(userId, groupId, todoId);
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

/** 解析逐条存储键（要求固定前缀且后缀是合法三元组）。 */
export function parsePendingShipEntryKey(key: string): PendingShipParts | null {
  if (!key.startsWith(TODO_PENDING_SHIP_ENTRY_PREFIX)) return null;
  return parsePendingShipKey(key.slice(TODO_PENDING_SHIP_ENTRY_PREFIX.length));
}

/** 是否为「待提测」相关存储键（含 `storage` 事件的 null = clear）。 */
export function isPendingShipStorageKey(key: string | null): boolean {
  if (key === null) return true;
  return key === TODO_PENDING_SHIP_LEGACY_KEY || key.startsWith(TODO_PENDING_SHIP_ENTRY_PREFIX);
}

/** 解析单条标记的时间戳值；坏值返回 null。 */
export function parsePendingShipValue(raw: string | null | undefined): number | null {
  if (raw == null) return null;
  if (raw.trim() === "") return null;
  const n = Number(raw);
  if (!Number.isFinite(n) || n <= 0) return null;
  return n;
}

/** 容错解析旧聚合表：坏字段丢弃，非法 JSON → 空表（不抛）。 */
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

/** 旧聚合值必须是合法对象才算可迁移；损坏数据保留原样不删。 */
function parseLegacyForMigration(raw: string): PendingShipMap | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
  return parsePendingShip(raw);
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

/** 切换勾选；返回新表（不修改入参）。旧纯函数保留供迁移/兼容测试使用。 */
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

/**
 * 把旧聚合键迁移成逐条键。返回是否完成（旧键已删除）。
 * - 全部逐条键写入并回读确认后才删旧键；
 * - 任一写入失败/旧键被另一窗口先删（旧快照可能已过期）⇒ 立即停止，不删旧键、
 *   不把旧快照继续写回；未迁移的标记仍由 `loadPendingShip` 从旧键合并返回。
 */
export function migratePendingShipStorage(store: SafeStorage = defaultStore): boolean {
  const raw = store.get(TODO_PENDING_SHIP_LEGACY_KEY);
  if (raw == null) return false;
  const legacy = parseLegacyForMigration(raw);
  if (!legacy) return false;
  for (const [jsonKey, at] of Object.entries(legacy)) {
    const entryKey = TODO_PENDING_SHIP_ENTRY_PREFIX + jsonKey;
    if (parsePendingShipValue(store.get(entryKey)) != null) continue;
    // 另一窗口可能已完成迁移并删旧键（且用户可能已撤销某条）：不要用旧快照写回。
    if (store.get(TODO_PENDING_SHIP_LEGACY_KEY) == null) return false;
    if (!store.set(entryKey, String(at))) return false;
  }
  for (const jsonKey of Object.keys(legacy)) {
    if (parsePendingShipValue(store.get(TODO_PENDING_SHIP_ENTRY_PREFIX + jsonKey)) == null) {
      return false;
    }
  }
  return store.remove(TODO_PENDING_SHIP_LEGACY_KEY);
}

/** 读取全部有效标记（逐条键 + 迁移未完成时合并旧聚合键）。 */
export function loadPendingShip(store: SafeStorage = defaultStore): PendingShipMap {
  migratePendingShipStorage(store);
  const out: PendingShipMap = {};
  const legacyRaw = store.get(TODO_PENDING_SHIP_LEGACY_KEY);
  if (legacyRaw != null) {
    for (const [k, at] of Object.entries(parsePendingShip(legacyRaw))) out[k] = at;
  }
  for (const key of listStoreKeys(store, TODO_PENDING_SHIP_ENTRY_PREFIX)) {
    const p = parsePendingShipEntryKey(key);
    if (!p) continue;
    const at = parsePendingShipValue(store.get(key));
    if (at == null) continue;
    out[pendingShipKey(p.userId, p.groupId, p.todoId)] = at;
  }
  return out;
}

/** 读取单条标记（不触发全表解析；兼容旧键未迁移完成的回退）。 */
export function readPendingShipMark(
  userId: string,
  groupId: string,
  todoId: string,
  store: SafeStorage = defaultStore,
): boolean {
  if (!userId || !groupId || !todoId) return false;
  if (parsePendingShipValue(store.get(pendingShipEntryKey(userId, groupId, todoId))) != null) return true;
  const legacyRaw = store.get(TODO_PENDING_SHIP_LEGACY_KEY);
  if (legacyRaw == null) return false;
  return Object.prototype.hasOwnProperty.call(parsePendingShip(legacyRaw), pendingShipKey(userId, groupId, todoId));
}

/**
 * 切换一条标记（只读写这一条键，不整表覆盖）。写入/删除后回读校验；失败返回 persisted=false
 * 且 marked 保持真实存储状态（调用方据此提示失败并重读）。
 */
export function togglePendingShipMark(
  userId: string,
  groupId: string,
  todoId: string,
  now: number,
  store: SafeStorage = defaultStore,
): PendingShipWriteResult {
  if (!userId || !groupId || !todoId) return { marked: false, wasMarked: false, persisted: false };
  migratePendingShipStorage(store);
  const wasMarked = readPendingShipMark(userId, groupId, todoId, store);
  const entryKey = pendingShipEntryKey(userId, groupId, todoId);
  if (wasMarked) {
    // 清逐条键；迁移未完成（旧键仍在）时同步从旧聚合表移除，避免旧键回退显示已撤销标记。
    if (store.get(entryKey) != null && !store.remove(entryKey)) {
      return { marked: true, wasMarked, persisted: false };
    }
    const legacyRaw = store.get(TODO_PENDING_SHIP_LEGACY_KEY);
    if (legacyRaw != null) {
      const map = parsePendingShip(legacyRaw);
      const jsonKey = pendingShipKey(userId, groupId, todoId);
      if (Object.prototype.hasOwnProperty.call(map, jsonKey)) {
        delete map[jsonKey];
        if (!store.set(TODO_PENDING_SHIP_LEGACY_KEY, JSON.stringify(map))) {
          return { marked: true, wasMarked, persisted: false };
        }
      }
    }
    const marked = readPendingShipMark(userId, groupId, todoId, store);
    return { marked, wasMarked, persisted: !marked };
  }
  const stamp = Number.isFinite(now) && now > 0 ? Math.trunc(now) : Date.now();
  if (!store.set(entryKey, String(stamp))) {
    return { marked: false, wasMarked, persisted: false };
  }
  const marked = readPendingShipMark(userId, groupId, todoId, store);
  return { marked, wasMarked, persisted: marked };
}

/** 任务永久删除：只删除该群该任务对应的逐条键（及旧键中对应条目）。 */
export function prunePendingShipStorageForTodo(
  groupId: string,
  todoId: string,
  store: SafeStorage = defaultStore,
): boolean {
  if (!groupId || !todoId) return false;
  let changed = false;
  for (const key of listStoreKeys(store, TODO_PENDING_SHIP_ENTRY_PREFIX)) {
    const p = parsePendingShipEntryKey(key);
    if (!p || p.groupId !== groupId || p.todoId !== todoId) continue;
    if (store.remove(key)) changed = true;
  }
  const legacyRaw = store.get(TODO_PENDING_SHIP_LEGACY_KEY);
  if (legacyRaw != null) {
    const map = parsePendingShip(legacyRaw);
    let touched = false;
    for (const jsonKey of Object.keys(map)) {
      const p = parsePendingShipKey(jsonKey);
      if (p && p.groupId === groupId && p.todoId === todoId) {
        delete map[jsonKey];
        touched = true;
      }
    }
    if (touched && store.set(TODO_PENDING_SHIP_LEGACY_KEY, JSON.stringify(map))) changed = true;
  }
  return changed;
}

/**
 * 群任务行已就绪时，只删除该群指向已不存在任务的标记（按用户隔离保留其它用户/群/任务）。
 * 调用方必须先确认 rowsState === "ready"；离线/加载中/读失败不得调用。
 */
export function prunePendingShipStorageForGroup(
  groupId: string,
  existingTodoIds: ReadonlySet<string>,
  store: SafeStorage = defaultStore,
): boolean {
  if (!groupId) return false;
  let changed = false;
  for (const key of listStoreKeys(store, TODO_PENDING_SHIP_ENTRY_PREFIX)) {
    const p = parsePendingShipEntryKey(key);
    if (!p || p.groupId !== groupId || existingTodoIds.has(p.todoId)) continue;
    if (store.remove(key)) changed = true;
  }
  const legacyRaw = store.get(TODO_PENDING_SHIP_LEGACY_KEY);
  if (legacyRaw != null) {
    const map = parsePendingShip(legacyRaw);
    let touched = false;
    for (const jsonKey of Object.keys(map)) {
      const p = parsePendingShipKey(jsonKey);
      if (p && p.groupId === groupId && !existingTodoIds.has(p.todoId)) {
        delete map[jsonKey];
        touched = true;
      }
    }
    if (touched && store.set(TODO_PENDING_SHIP_LEGACY_KEY, JSON.stringify(map))) changed = true;
  }
  return changed;
}

/** 清空本机全部「待提测」标记（恢复默认 / 账号从本机移除时调用）。 */
export function clearAllPendingShipStorage(store: SafeStorage = defaultStore): boolean {
  let ok = true;
  for (const key of listStoreKeys(store, TODO_PENDING_SHIP_ENTRY_PREFIX)) {
    if (!store.remove(key)) ok = false;
  }
  if (store.get(TODO_PENDING_SHIP_LEGACY_KEY) != null && !store.remove(TODO_PENDING_SHIP_LEGACY_KEY)) {
    ok = false;
  }
  return ok;
}
