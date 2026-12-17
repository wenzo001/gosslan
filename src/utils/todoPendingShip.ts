/**
 * 个人「仅我可见」的本机标记（2026-12-15 群任务体验改进；2026-12-17 文案/交互改为通用的
 * 个人分类：还没做 / 做完了，不再绑定「待提测」流程）。
 *
 * 语义：只是**当前用户在当前设备**的 TodoList 式个人勾选，用于给自己相关的进行中任务分类。
 * 不是共享任务状态：不改 `TodoItem.status`/event/负责人/验收人，
 * 不发群事件、不进通知、不改「待我处理」统计；其他设备看不到该标记。
 *
 * ## 存储形状（2026-12-16 复核后加固）
 * - 每条标记按 `userId + groupId + todoId`（JSON 数组字符串，避免分隔符与 id 冲突）
 *   **独立成键**：`gosslan.todoPendingShip.v2.<JSON 三元组>`，值为标记时间戳；
 *   逐条写入让两个窗口同时修改不同任务时不会整表覆盖。
 * - **撤销写墓碑**（值 `"0"`）：撤销不是删键，而是把该键写成墓碑。墓碑在读取时按
 *   「未标记」处理，且**迁移永不覆盖已存在的逐条键** —— 否则另一窗口手里的旧聚合快照
 *   会把已撤销的标记写回来。
 * - **变更代数**（`gosslan.todoPendingShip.gen`）：任何写操作（标记/撤销/清理）先自增代数；
 *   迁移在每条写入前后都比对代数，发现期间有别的窗口改过就**回滚本次刚写的键并中止**
 *   （保留旧聚合键，下次重试）。localStorage 没有 CAS，这是能在多 WebView 下把
 *   「旧快照复活已撤销标记」这一格堵住的做法。
 *
 * ## 旧数据迁移
 * 读取旧聚合键 `gosslan.todoPendingShip.v1` → 逐条写入（已存在的逐条键一律跳过，
 * 墓碑与既有标记都不覆盖）→ 逐条回读确认 → 才删除旧键；任一写入失败 / 代数变化 /
 * 旧键已被其它窗口删除 ⇒ 立即停止并回滚本次写入，不删旧键；未迁移的标记仍由
 * `loadPendingShip` 从旧键合并返回，迁移期间不丢标记。
 *
 * 清理：账号从本机移除 / 恢复默认时由 `resetDefaults` 清掉全部逐条键、墓碑与旧键；
 * 任务永久删除时按 (groupId, todoId) 清掉对应条目；群离线、成员/任务数据未加载时**不清理**。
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
/** 变更代数键：任何写操作先自增，迁移据此发现并发改动并回滚。 */
export const TODO_PENDING_SHIP_GEN_KEY = "gosslan.todoPendingShip.gen";
/** 墓碑值：解析不出时间戳 ⇒ 读作「未标记」，且迁移不覆盖。 */
export const PENDING_SHIP_TOMBSTONE = "0";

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
  return (
    key === TODO_PENDING_SHIP_LEGACY_KEY ||
    key === TODO_PENDING_SHIP_GEN_KEY ||
    key.startsWith(TODO_PENDING_SHIP_ENTRY_PREFIX)
  );
}

/** 解析单条标记的时间戳值；墓碑 / 坏值返回 null。 */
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

/** 读变更代数（坏值当 0）。 */
export function readPendingShipGeneration(store: SafeStorage = defaultStore): number {
  const raw = store.get(TODO_PENDING_SHIP_GEN_KEY);
  const n = raw == null ? 0 : Number(raw);
  return Number.isFinite(n) && n >= 0 ? Math.trunc(n) : 0;
}

/** 任何写操作前先自增代数；写不进去也返回「本机认为的新值」（尽力而为，不抛）。 */
function bumpGeneration(store: SafeStorage): number {
  const next = readPendingShipGeneration(store) + 1;
  store.set(TODO_PENDING_SHIP_GEN_KEY, String(next));
  return next;
}

/**
 * 把旧聚合键迁移成逐条键。返回是否完成（旧键已删除）。
 *
 * 逐条写入前的三道实时复核（都是**写前**再读一次，不吃旧快照）：
 * 1. 旧聚合键还在（另一窗口可能已完成迁移并删掉它）；
 * 2. 这条标记**此刻仍在旧键里且值没变**（另一窗口可能已撤销/清理它）；
 * 3. 逐条键尚不存在（已有标记或墓碑一律不覆盖）。
 * 写入前后再比对变更代数：期间有别的窗口改过 ⇒ 把本次刚写的键**还原成写前读到的值**
 * 并中止（保留旧键，下次重试）。
 *
 * 已知残余（localStorage 没有 CAS，无法消除）：另一窗口的写恰好落在「最后一次复核」与
 * 「本次写入」之间的微秒窗口时，可能出现撤销被复活或并发标记被还原；墓碑 + 实时复核 +
 * 代数回滚把窗口压到这一格，测试里用可控时序钉住。
 */
let migrationInProgress = false;

export function migratePendingShipStorage(store: SafeStorage = defaultStore): boolean {
  // 同一 JS 上下文里的重入（测试注入 / 事件回调）不再嵌套迁移，交给外层完成；
  // 真正的多 WebView 并发由逐条键、实时复核与代数保护处理。
  if (migrationInProgress) return false;
  migrationInProgress = true;
  try {
    const raw = store.get(TODO_PENDING_SHIP_LEGACY_KEY);
    if (raw == null) return false;
    const legacy = parseLegacyForMigration(raw);
    if (!legacy) return false;
    const gen0 = readPendingShipGeneration(store);
    const genChanged = () => readPendingShipGeneration(store) !== gen0;
    const written: { key: string; value: string; previous: string | null }[] = [];
    const rollback = () => {
      for (const w of written) {
        // 只还原**仍是我们写的那份**；别窗口已经改过就留着它的值。
        if (store.get(w.key) !== w.value) continue;
        if (w.previous == null) store.remove(w.key);
        else store.set(w.key, w.previous);
      }
    };
    const abort = () => {
      // 旧聚合键已经被别的窗口删掉 ⇒ 迁移已经由它完成，本次写的是同值的逐条键，
      // 即使代数后来被别人推进也不能回滚，否则会把另一窗口已迁好的标记删掉。
      if (store.get(TODO_PENDING_SHIP_LEGACY_KEY) != null) rollback();
      return false;
    };
    for (const [jsonKey, at] of Object.entries(legacy)) {
      const entryKey = TODO_PENDING_SHIP_ENTRY_PREFIX + jsonKey;
      const liveRaw = store.get(TODO_PENDING_SHIP_LEGACY_KEY);
      if (liveRaw == null) return abort();
      const live = parsePendingShip(liveRaw);
      // 这条已被撤销/清理，或值已变：以实时状态为准，不写旧快照。
      if (!Object.prototype.hasOwnProperty.call(live, jsonKey) || live[jsonKey] !== at) continue;
      if (store.get(entryKey) != null) continue; // 已有标记或墓碑：不覆盖
      if (genChanged()) return abort();
      const previous = store.get(entryKey);
      if (previous != null) continue;
      const value = String(at);
      if (!store.set(entryKey, value)) return abort();
      written.push({ key: entryKey, value, previous });
      if (genChanged()) return abort();
    }
    const finalRaw = store.get(TODO_PENDING_SHIP_LEGACY_KEY);
    if (finalRaw == null) return abort();
    for (const jsonKey of Object.keys(parsePendingShip(finalRaw))) {
      if (store.get(TODO_PENDING_SHIP_ENTRY_PREFIX + jsonKey) == null) return abort();
    }
    if (genChanged()) return abort();
    return store.remove(TODO_PENDING_SHIP_LEGACY_KEY);
  } finally {
    migrationInProgress = false;
  }
}

/** 读取全部有效标记（逐条键 + 迁移未完成时合并旧聚合键；墓碑会抹掉旧键里的同一条）。 */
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
    const raw = store.get(key);
    if (raw == null) continue;
    const at = parsePendingShipValue(raw);
    const jsonKey = pendingShipKey(p.userId, p.groupId, p.todoId);
    // 墓碑 / 坏值 = 明确的「未标记」：连旧聚合键里的同一条一起抹掉，绝不复活。
    if (at == null) delete out[jsonKey];
    else out[jsonKey] = at;
  }
  return out;
}

/** 读取单条标记（不触发全表解析；逐条键存在即以其为准，墓碑不再回退旧键）。 */
export function readPendingShipMark(
  userId: string,
  groupId: string,
  todoId: string,
  store: SafeStorage = defaultStore,
): boolean {
  if (!userId || !groupId || !todoId) return false;
  const entryRaw = store.get(pendingShipEntryKey(userId, groupId, todoId));
  if (entryRaw != null) return parsePendingShipValue(entryRaw) != null;
  const legacyRaw = store.get(TODO_PENDING_SHIP_LEGACY_KEY);
  if (legacyRaw == null) return false;
  return Object.prototype.hasOwnProperty.call(parsePendingShip(legacyRaw), pendingShipKey(userId, groupId, todoId));
}

/**
 * 切换一条标记（只读写这一条键，不整表覆盖）。撤销写墓碑而不是删键；写入后回读校验；
 * 失败返回 persisted=false 且 marked 保持真实存储状态（调用方据此提示失败并重读）。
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
  bumpGeneration(store);
  if (wasMarked) {
    // 撤销 = 写墓碑（不删键）：别的窗口手里的旧聚合快照因此无法把这条复活。
    if (!store.set(entryKey, PENDING_SHIP_TOMBSTONE)) {
      return { marked: true, wasMarked, persisted: false };
    }
    // 迁移未完成（旧键仍在）时同步从旧聚合表移除，双保险。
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

/** 任务永久删除：只删除该群该任务对应的逐条键（含墓碑）与旧键中对应条目。 */
export function prunePendingShipStorageForTodo(
  groupId: string,
  todoId: string,
  store: SafeStorage = defaultStore,
): boolean {
  if (!groupId || !todoId) return false;
  let changed = false;
  bumpGeneration(store);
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
  bumpGeneration(store);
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
  bumpGeneration(store);
  for (const key of listStoreKeys(store, TODO_PENDING_SHIP_ENTRY_PREFIX)) {
    if (!store.remove(key)) ok = false;
  }
  if (store.get(TODO_PENDING_SHIP_LEGACY_KEY) != null && !store.remove(TODO_PENDING_SHIP_LEGACY_KEY)) {
    ok = false;
  }
  return ok;
}
