import { test } from "node:test";
import assert from "node:assert/strict";
import { createSafeStorage, type SafeStorage, type StorageLike } from "./safeStorage.ts";
import {
  PENDING_SHIP_TOMBSTONE,
  TODO_PENDING_SHIP_ENTRY_PREFIX,
  TODO_PENDING_SHIP_GEN_KEY,
  TODO_PENDING_SHIP_LEGACY_KEY,
  clearAllPendingShipStorage,
  isPendingShipMarked,
  isPendingShipStorageKey,
  loadPendingShip,
  migratePendingShipStorage,
  parsePendingShip,
  parsePendingShipEntryKey,
  parsePendingShipKey,
  parsePendingShipValue,
  pendingShipEntryKey,
  pendingShipIdsFor,
  pendingShipKey,
  prunePendingShipForGroup,
  prunePendingShipForTodo,
  prunePendingShipStorageForGroup,
  prunePendingShipStorageForTodo,
  readPendingShipGeneration,
  readPendingShipMark,
  togglePendingShip,
  togglePendingShipMark,
  type PendingShipMap,
} from "./todoPendingShip.ts";

test("键含 userId + groupId + todoId（JSON 数组，分隔符无冲突）", () => {
  const key = pendingShipKey("u1", "g1", "t:1|x");
  assert.deepEqual(JSON.parse(key), ["u1", "g1", "t:1|x"]);
  assert.deepEqual(parsePendingShipKey(key), { userId: "u1", groupId: "g1", todoId: "t:1|x" });
  // 反例：分隔符拼接会歧义；空字段/缺项一律非法。
  assert.equal(parsePendingShipKey(JSON.stringify(["", "g1", "t1"])), null);
  assert.equal(parsePendingShipKey(JSON.stringify(["u1", "g1"])), null);
  assert.equal(parsePendingShipKey("not json"), null);
  assert.equal(parsePendingShipKey('{"userId":"u1"}'), null);
});

test("parsePendingShip：坏 JSON / 坏值容错为空或丢弃，不抛", () => {
  assert.deepEqual(parsePendingShip(null), {});
  assert.deepEqual(parsePendingShip("oops"), {});
  assert.deepEqual(parsePendingShip("[]"), {});
  const good = pendingShipKey("u1", "g1", "t1");
  const badKey = "plain-key";
  const parsed = parsePendingShip(JSON.stringify({ [good]: 123, [badKey]: 5, another: "x" }));
  assert.deepEqual(parsed, { [good]: 123 });
  assert.deepEqual(parsePendingShip(JSON.stringify({ [good]: 0 })), {});
  assert.deepEqual(parsePendingShip(JSON.stringify({ [good]: -1 })), {});
  assert.deepEqual(parsePendingShip(JSON.stringify({ [good]: "123" })), {});
});

test("togglePendingShip：勾选/撤销且不改入参；无效键不改变表", () => {
  const empty: PendingShipMap = {};
  const marked = togglePendingShip(empty, "u1", "g1", "t1", 1000);
  assert.deepEqual(empty, {}, "不改入参");
  assert.equal(isPendingShipMarked(marked, "u1", "g1", "t1"), true);
  assert.equal(marked[pendingShipKey("u1", "g1", "t1")], 1000);
  const cleared = togglePendingShip(marked, "u1", "g1", "t1", 2000);
  assert.equal(isPendingShipMarked(cleared, "u1", "g1", "t1"), false);
  assert.deepEqual(cleared, {});
  assert.equal(togglePendingShip(marked, "", "g1", "t1", 1), marked);
  assert.equal(togglePendingShip(marked, "u1", "", "t1", 1), marked);
  assert.equal(togglePendingShip(marked, "u1", "g1", "", 1), marked);
});

test("用户与群隔离：只列当前用户当前群的 todoId，其他用户不串", () => {
  const map: PendingShipMap = {
    [pendingShipKey("me", "g1", "t1")]: 1,
    [pendingShipKey("me", "g1", "t2")]: 2,
    [pendingShipKey("me", "g2", "t3")]: 3,
    [pendingShipKey("other", "g1", "t4")]: 4,
  };
  assert.deepEqual([...pendingShipIdsFor(map, "me", "g1")].sort(), ["t1", "t2"]);
  assert.deepEqual([...pendingShipIdsFor(map, "other", "g1")], ["t4"]);
  assert.equal(pendingShipIdsFor(map, "me", "g9").size, 0);
  assert.equal(isPendingShipMarked(map, "other", "g1", "t1"), false);
});

test("任务永久删除：按 (groupId, todoId) 清掉所有用户的标记，其他任务/群保留", () => {
  const map: PendingShipMap = {
    [pendingShipKey("me", "g1", "t1")]: 1,
    [pendingShipKey("other", "g1", "t1")]: 1,
    [pendingShipKey("me", "g1", "t2")]: 2,
    [pendingShipKey("me", "g2", "t1")]: 3,
  };
  const next = prunePendingShipForTodo(map, "g1", "t1");
  assert.deepEqual(next, {
    [pendingShipKey("me", "g1", "t2")]: 2,
    [pendingShipKey("me", "g2", "t1")]: 3,
  });
  // 无变化返回原引用（调用方据此决定是否写存储）。
  const same = prunePendingShipForTodo(next, "g1", "nope");
  assert.equal(same, next);
});

test("按组清理：只丢「已不存在任务」的标记，无变化返回原引用", () => {
  const map: PendingShipMap = {
    [pendingShipKey("me", "g1", "keep")]: 1,
    [pendingShipKey("me", "g1", "gone")]: 2,
    [pendingShipKey("me", "g2", "gone")]: 3,
  };
  const next = prunePendingShipForGroup(map, "g1", new Set(["keep"]));
  assert.deepEqual(next, {
    [pendingShipKey("me", "g1", "keep")]: 1,
    [pendingShipKey("me", "g2", "gone")]: 3,
  });
  const same = prunePendingShipForGroup(next, "g1", new Set(["keep", "x"]));
  assert.equal(same, next);
});

/* ---------------- 逐条存储 / 迁移 / 并发 / 故障（2026-12-15 收尾） ---------------- */

type Faults = {
  failSet?: (key: string) => boolean;
  failRemove?: (key: string) => boolean;
  /** 在真正读**之前**触发（用来在「读旧键」与「写逐条键」之间插入另一窗口的动作）。 */
  onGet?: (key: string) => void;
  onSet?: (key: string, value: string) => void;
  onRemove?: (key: string) => void;
};

function memoryBackend(initial: Record<string, string> = {}) {
  const map = new Map<string, string>(Object.entries(initial));
  const backend: StorageLike = {
    getItem: (key) => (map.has(key) ? map.get(key)! : null),
    setItem: (key, value) => {
      map.set(key, value);
    },
    removeItem: (key) => {
      map.delete(key);
    },
    get length() {
      return map.size;
    },
    key: (index) => [...map.keys()][index] ?? null,
  };
  const store = createSafeStorage(backend);
  return { map, backend, store };
}

function wrapStore(base: SafeStorage, faults: Faults = {}): SafeStorage {
  return {
    get: (key) => {
      faults.onGet?.(key);
      return base.get(key);
    },
    set: (key, value) => {
      faults.onSet?.(key, value);
      if (faults.failSet?.(key)) return false;
      return base.set(key, value);
    },
    remove: (key) => {
      faults.onRemove?.(key);
      if (faults.failRemove?.(key)) return false;
      return base.remove(key);
    },
    keys: (prefix) => base.keys?.(prefix) ?? [],
  };
}

test("逐条存储：两个窗口修改不同任务互不覆盖（旧整表写回会丢）", () => {
  const { store } = memoryBackend();
  // 两个窗口各自先读到同一份空表（旧实现各自基于这份旧表整表写回 ⇒ 后者覆盖前者）
  const snapA = loadPendingShip(store);
  const snapB = loadPendingShip(store);
  assert.deepEqual(snapA, {});
  assert.deepEqual(snapB, {});

  const a = togglePendingShipMark("me", "g1", "t1", 1000, store);
  const b = togglePendingShipMark("me", "g1", "t2", 1001, store);
  assert.deepEqual(a, { marked: true, wasMarked: false, persisted: true });
  assert.deepEqual(b, { marked: true, wasMarked: false, persisted: true });

  const all = loadPendingShip(store);
  assert.deepEqual(Object.keys(all).sort(), [
    pendingShipKey("me", "g1", "t1"),
    pendingShipKey("me", "g1", "t2"),
  ]);
  // 只写了自己的那条键，不是整表
  assert.equal(store.get(pendingShipEntryKey("me", "g1", "t1")), "1000");
  assert.equal(store.get(pendingShipEntryKey("me", "g1", "t2")), "1001");
});

test("同一任务多窗口更新：每次读真实存储，两个窗口收敛到同一状态", () => {
  const { store } = memoryBackend();
  const winA = wrapStore(store);
  const winB = wrapStore(store);
  const r1 = togglePendingShipMark("me", "g1", "t1", 1000, winA);
  assert.equal(r1.marked, true);
  // 另一个窗口即使持有旧的本地视图，也按持久化状态判断（wasMarked=true）并撤销
  const r2 = togglePendingShipMark("me", "g1", "t1", 1001, winB);
  assert.deepEqual(r2, { marked: false, wasMarked: true, persisted: true });
  assert.equal(readPendingShipMark("me", "g1", "t1", winA), false);
  assert.equal(readPendingShipMark("me", "g1", "t1", winB), false);
  assert.deepEqual(loadPendingShip(winA), {});
  assert.deepEqual(loadPendingShip(winB), {});
});

test("旧聚合表兼容迁移：逐条落盘、可撤销、按用户隔离，全部确认后才删旧键", () => {
  const legacy = JSON.stringify({
    [pendingShipKey("me", "g1", "t1")]: 100,
    [pendingShipKey("other", "g1", "t2")]: 200,
    [pendingShipKey("me", "g2", "t3")]: 300,
    "bad-key": 999,
    [pendingShipKey("me", "g1", "zero")]: 0,
  });
  const { store, map } = memoryBackend({ [TODO_PENDING_SHIP_LEGACY_KEY]: legacy });
  const loaded = loadPendingShip(store);
  assert.equal(isPendingShipMarked(loaded, "me", "g1", "t1"), true);
  assert.equal(isPendingShipMarked(loaded, "other", "g1", "t2"), true);
  assert.equal(isPendingShipMarked(loaded, "me", "g2", "t3"), true);
  assert.equal(map.has(TODO_PENDING_SHIP_LEGACY_KEY), false, "迁移完成后删旧键");
  assert.deepEqual([...pendingShipIdsFor(loaded, "me", "g1")], ["t1"], "按用户/群隔离");
  assert.equal(store.get(pendingShipEntryKey("me", "g1", "t1")), "100");

  // 迁移后撤销 me 的标记，不影响 other 用户的同群任务
  const r = togglePendingShipMark("me", "g1", "t1", 500, store);
  assert.deepEqual(r, { marked: false, wasMarked: true, persisted: true });
  assert.equal(readPendingShipMark("me", "g1", "t1", store), false);
  assert.equal(readPendingShipMark("other", "g1", "t2", store), true);
});

test("迁移多窗口同时首次执行：逐条写入幂等，旧键被另一窗口先删时不回写旧快照、不丢标记", () => {
  const legacy = JSON.stringify({
    [pendingShipKey("me", "g1", "t1")]: 100,
    [pendingShipKey("me", "g1", "t2")]: 200,
    [pendingShipKey("me", "g1", "t3")]: 300,
  });
  const { store, map } = memoryBackend({ [TODO_PENDING_SHIP_LEGACY_KEY]: legacy });
  const windowB = wrapStore(store);
  let injected = false;
  const windowA = wrapStore(store, {
    onSet: () => {
      if (injected) return;
      injected = true;
      // 模拟另一窗口在 A 写入第一条逐条键后完成整次迁移并删旧键
      migratePendingShipStorage(windowB);
    },
  });
  migratePendingShipStorage(windowA);
  // A 在下一个待写条目前读到旧键已消失 ⇒ 不再写旧快照；B 已写全量
  assert.equal(map.has(TODO_PENDING_SHIP_LEGACY_KEY), false);
  const loaded = loadPendingShip(store);
  assert.deepEqual(Object.keys(loaded).sort(), [
    pendingShipKey("me", "g1", "t1"),
    pendingShipKey("me", "g1", "t2"),
    pendingShipKey("me", "g1", "t3"),
  ]);
});

test("迁移遇到存储失败：保留旧键且标记仍可见；故障恢复后重试成功并清旧键", () => {
  const legacy = JSON.stringify({
    [pendingShipKey("me", "g1", "t1")]: 100,
    [pendingShipKey("me", "g1", "t2")]: 200,
  });
  const { store, map } = memoryBackend({ [TODO_PENDING_SHIP_LEGACY_KEY]: legacy });
  let failOn = pendingShipEntryKey("me", "g1", "t2");
  const faulty = wrapStore(store, { failSet: (key) => key === failOn });
  const loaded = loadPendingShip(faulty);
  assert.equal(isPendingShipMarked(loaded, "me", "g1", "t1"), true);
  assert.equal(isPendingShipMarked(loaded, "me", "g1", "t2"), true, "迁移半途失败也不能丢标记");
  assert.equal(map.has(TODO_PENDING_SHIP_LEGACY_KEY), true, "没全部写好不许删旧键");
  // 在旧键未迁完时撤销其中一条：旧键里的对应项要同步移除，不能回退成已标记
  const off = togglePendingShipMark("me", "g1", "t1", 500, faulty);
  assert.equal(off.marked, false);
  assert.equal(readPendingShipMark("me", "g1", "t1", faulty), false);
  // 故障恢复后重试：t2 迁到逐条键，旧键删除；t1 保持撤销
  failOn = "";
  const again = loadPendingShip(faulty);
  assert.equal(isPendingShipMarked(again, "me", "g1", "t1"), false);
  assert.equal(isPendingShipMarked(again, "me", "g1", "t2"), true);
  assert.equal(map.has(TODO_PENDING_SHIP_LEGACY_KEY), false);
});

test("跨窗口同步键判定：逐条键/旧键/clear(null) 都命中；无关键不命中", () => {
  assert.equal(isPendingShipStorageKey(pendingShipEntryKey("u", "g", "t")), true);
  assert.equal(isPendingShipStorageKey(TODO_PENDING_SHIP_LEGACY_KEY), true);
  assert.equal(isPendingShipStorageKey(null), true);
  assert.equal(isPendingShipStorageKey("gosslan.todoHelp.seen.v1"), false);
  assert.equal(isPendingShipStorageKey(TODO_PENDING_SHIP_ENTRY_PREFIX + "not-json"), true);
});

test("删除与重置清理：按群/任务精确清理，保留其它用户任务与无关键", () => {
  const { store, map } = memoryBackend({ "gosslan.other": "keep" });
  togglePendingShipMark("me", "g1", "t1", 1, store);
  togglePendingShipMark("other", "g1", "t1", 2, store);
  togglePendingShipMark("me", "g1", "t2", 3, store);
  togglePendingShipMark("me", "g2", "t1", 4, store);

  // 永久删除 g1/t1：清掉该任务所有用户标记，其余保留
  assert.equal(prunePendingShipStorageForTodo("g1", "t1", store), true);
  assert.equal(readPendingShipMark("me", "g1", "t1", store), false);
  assert.equal(readPendingShipMark("other", "g1", "t1", store), false);
  assert.equal(readPendingShipMark("me", "g1", "t2", store), true);
  assert.equal(readPendingShipMark("me", "g2", "t1", store), true);

  // 群行就绪：只清该群已不存在的任务，其它群与其它用户保留
  togglePendingShipMark("me", "g1", "gone", 5, store);
  assert.equal(prunePendingShipStorageForGroup("g1", new Set(["t2"]), store), true);
  assert.equal(readPendingShipMark("me", "g1", "gone", store), false);
  assert.equal(readPendingShipMark("me", "g1", "t2", store), true);
  assert.equal(readPendingShipMark("me", "g2", "t1", store), true);
  // 恢复默认/账号移除：清空全部逐条键与旧键，但不动其它模块键
  store.set(TODO_PENDING_SHIP_LEGACY_KEY, JSON.stringify({ [pendingShipKey("x", "gx", "tx")]: 9 }));
  assert.equal(clearAllPendingShipStorage(store), true);
  assert.deepEqual(loadPendingShip(store), {});
  assert.equal(map.get("gosslan.other"), "keep");
  assert.equal([...map.keys()].some((k) => k.startsWith(TODO_PENDING_SHIP_ENTRY_PREFIX)), false);
});

test("坏数据与存储失败：不抛、不误改，失败返回 persisted=false 且状态保持真实", () => {
  // 坏旧键不删（不破坏未知数据）、不产生标记
  const { store, map } = memoryBackend({ [TODO_PENDING_SHIP_LEGACY_KEY]: "{broken" });
  assert.deepEqual(loadPendingShip(store), {});
  assert.equal(map.get(TODO_PENDING_SHIP_LEGACY_KEY), "{broken");

  // 逐条坏值被忽略；坏前缀键不命中
  store.set(pendingShipEntryKey("me", "g1", "bad"), "not-a-number");
  store.set(TODO_PENDING_SHIP_ENTRY_PREFIX + "oops", "123");
  togglePendingShipMark("me", "g1", "good", 5, store);
  assert.deepEqual(Object.keys(loadPendingShip(store)), [pendingShipKey("me", "g1", "good")]);
  assert.equal(parsePendingShipValue("0"), null);
  assert.equal(parsePendingShipValue("-3"), null);
  assert.equal(parsePendingShipEntryKey(pendingShipEntryKey("me", "g1", "good"))?.todoId, "good");

  // 写入失败：不新增标记，persisted=false
  const failSet = wrapStore(store, { failSet: (k) => k.startsWith(TODO_PENDING_SHIP_ENTRY_PREFIX) });
  const r1 = togglePendingShipMark("me", "g1", "new", 6, failSet);
  assert.deepEqual(r1, { marked: false, wasMarked: false, persisted: false });
  assert.equal(readPendingShipMark("me", "g1", "new", store), false);

  // 撤销失败（墓碑写不进去）：原标记保持，persisted=false（不会出现界面显示撤销但存储还在）
  const failTombstone = wrapStore(store, {
    failSet: (k) => k === pendingShipEntryKey("me", "g1", "good"),
  });
  const r2 = togglePendingShipMark("me", "g1", "good", 7, failTombstone);
  assert.deepEqual(r2, { marked: true, wasMarked: true, persisted: false });
  assert.equal(readPendingShipMark("me", "g1", "good", store), true);

  // 存储整体不可用：读为空表、写/删失败都不抛
  const dead = createSafeStorage(null);
  assert.deepEqual(loadPendingShip(dead), {});
  assert.deepEqual(dead.keys?.("x") ?? [], []);
  const r3 = togglePendingShipMark("me", "g1", "t1", 8, dead);
  assert.deepEqual(r3, { marked: false, wasMarked: false, persisted: false });
  assert.equal(clearAllPendingShipStorage(dead), true);
});

/* ---------------- 撤销保护：墓碑 + 变更代数（2026-12-16 复核） ---------------- */

test("撤销写墓碑：键留着、读作未标记、再次标记覆盖墓碑；迁移不覆盖已存在的逐条键", () => {
  const { store } = memoryBackend();
  togglePendingShipMark("me", "g1", "t1", 100, store);
  const entryKey = pendingShipEntryKey("me", "g1", "t1");
  assert.equal(store.get(entryKey), "100");

  const off = togglePendingShipMark("me", "g1", "t1", 200, store);
  assert.deepEqual(off, { marked: false, wasMarked: true, persisted: true });
  assert.equal(store.get(entryKey), PENDING_SHIP_TOMBSTONE, "撤销写墓碑而不是删键");
  assert.equal(readPendingShipMark("me", "g1", "t1", store), false);
  assert.deepEqual(loadPendingShip(store), {});

  const on = togglePendingShipMark("me", "g1", "t1", 300, store);
  assert.deepEqual(on, { marked: true, wasMarked: false, persisted: true });
  assert.equal(store.get(entryKey), "300", "再次标记覆盖墓碑");

  // 迁移不覆盖已存在的逐条键：墓碑不被旧聚合快照复活
  const { store: s2 } = memoryBackend({
    [TODO_PENDING_SHIP_LEGACY_KEY]: JSON.stringify({ [pendingShipKey("me", "g1", "t1")]: 999 }),
    [pendingShipEntryKey("me", "g1", "t1")]: PENDING_SHIP_TOMBSTONE,
  });
  assert.equal(isPendingShipMarked(loadPendingShip(s2), "me", "g1", "t1"), false, "墓碑不被旧快照复活");
  assert.equal(s2.get(pendingShipEntryKey("me", "g1", "t1")), PENDING_SHIP_TOMBSTONE);
});

test("并发时序：另一窗口迁移后撤销，本窗口的旧快照不得把标记写回（含反例自证）", () => {
  const legacy = JSON.stringify({ [pendingShipKey("me", "g1", "t1")]: 100 });
  const { store } = memoryBackend({ [TODO_PENDING_SHIP_LEGACY_KEY]: legacy });
  const windowB = wrapStore(store);
  let injected = false;
  // A 在「最后一次复核」与「真正写入」之间被 B 插队：B 完成迁移，用户随即撤销该标记。
  const windowA = wrapStore(store, {
    onSet: (key) => {
      if (injected || !key.startsWith(TODO_PENDING_SHIP_ENTRY_PREFIX)) return;
      injected = true;
      const off = togglePendingShipMark("me", "g1", "t1", 200, windowB);
      assert.equal(off.marked, false, "前置：B 已把这条撤销");
    },
  });
  assert.equal(migratePendingShipStorage(windowA), false, "检测到并发改动必须中止");
  assert.equal(readPendingShipMark("me", "g1", "t1", store), false, "旧快照不得复活已撤销的标记");
  assert.deepEqual(loadPendingShip(store), {});

  // 反例自证：同样的时序，若撤销是「删键」且迁移不看墓碑/代数，旧快照会把标记写回来。
  const { store: naive } = memoryBackend({ [TODO_PENDING_SHIP_LEGACY_KEY]: legacy });
  const stale = parsePendingShip(legacy);
  // 另一窗口：先按朴素迁移写逐条键并删旧键，再「删键」撤销
  for (const [jsonKey, at] of Object.entries(stale)) {
    naive.set(TODO_PENDING_SHIP_ENTRY_PREFIX + jsonKey, String(at));
  }
  naive.remove(TODO_PENDING_SHIP_LEGACY_KEY);
  naive.remove(pendingShipEntryKey("me", "g1", "t1"));
  // 持有旧快照的窗口继续写（朴素实现只判「值是否可解析」）
  for (const [jsonKey, at] of Object.entries(stale)) {
    if (parsePendingShipValue(naive.get(TODO_PENDING_SHIP_ENTRY_PREFIX + jsonKey)) == null) {
      naive.set(TODO_PENDING_SHIP_ENTRY_PREFIX + jsonKey, String(at));
    }
  }
  assert.equal(
    parsePendingShipValue(naive.get(pendingShipEntryKey("me", "g1", "t1"))) != null,
    true,
    "反例：没有墓碑/代数保护时旧快照会复活标记",
  );
});

test("变更代数：迁移途中别的窗口改过 ⇒ 还原本次刚写的键并保留旧键，别窗口的写入不受影响", () => {
  const legacy = JSON.stringify({
    [pendingShipKey("me", "g1", "t1")]: 100,
    [pendingShipKey("me", "g1", "t2")]: 200,
  });
  const { store, map } = memoryBackend({ [TODO_PENDING_SHIP_LEGACY_KEY]: legacy });
  let injected = false;
  const windowA = wrapStore(store, {
    onSet: (key) => {
      if (injected || !key.startsWith(TODO_PENDING_SHIP_ENTRY_PREFIX)) return;
      injected = true;
      // 另一窗口的写：自增代数 + 写自己的那条键（不触发迁移，纯模拟并发写）
      store.set(TODO_PENDING_SHIP_GEN_KEY, String(readPendingShipGeneration(store) + 1));
      store.set(pendingShipEntryKey("me", "g1", "other"), "300");
    },
  });
  assert.equal(migratePendingShipStorage(windowA), false, "代数变化必须中止迁移");
  assert.equal(map.has(TODO_PENDING_SHIP_LEGACY_KEY), true, "中止时保留旧键");
  assert.equal(store.get(pendingShipEntryKey("me", "g1", "t1")), null, "还原本次刚写的键");
  assert.equal(readPendingShipMark("me", "g1", "other", store), true, "别窗口的写入不受影响");
  // 旧键仍在 ⇒ 标记仍可见（迁移下次重试）
  assert.equal(isPendingShipMarked(loadPendingShip(store), "me", "g1", "t1"), true);
});
