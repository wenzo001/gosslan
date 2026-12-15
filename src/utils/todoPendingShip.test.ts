import { test } from "node:test";
import assert from "node:assert/strict";
import {
  isPendingShipMarked,
  parsePendingShip,
  parsePendingShipKey,
  pendingShipIdsFor,
  pendingShipKey,
  prunePendingShipForGroup,
  prunePendingShipForTodo,
  togglePendingShip,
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
