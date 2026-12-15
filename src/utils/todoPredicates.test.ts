import { test } from "node:test";
import assert from "node:assert/strict";
import { isTodoCanTakeInGroup, isTodoBoardMine, isTodoRelatedToMe } from "./todoPredicates.ts";
import { openTodosForMe } from "./todos.ts";
import { makeTodo } from "./testFixtures/todo.ts";

const t = (over: Parameters<typeof makeTodo>[0] = {}) => makeTodo({ creator: "creator", ownerId: "owner", ...over });
const NOW = new Date(2026, 0, 15, 12, 0, 0).getTime();

test("B2 isTodoRelatedToMe：creator/owner/assignee/reviewer 命中；待接手需显式 memberCanTake", () => {
  const plain = t();
  assert.equal(isTodoRelatedToMe(plain, "creator"), true);
  assert.equal(isTodoRelatedToMe(plain, "owner"), true);
  assert.equal(isTodoRelatedToMe(plain, "other"), false);
  assert.equal(isTodoRelatedToMe(plain, ""), false);

  const unclaimed = makeTodo({ status: "todo", ownerId: null });
  assert.equal(isTodoRelatedToMe(unclaimed, "member", { memberCanTake: false }), false);
  assert.equal(isTodoRelatedToMe(unclaimed, "member", { memberCanTake: true }), true);
  assert.equal(isTodoRelatedToMe(unclaimed, "creator", { memberCanTake: true }), true);
  // 旧版任务永远不算待接手
  const legacy = makeTodo({ status: "todo", ownerId: null, model: "" });
  assert.equal(isTodoRelatedToMe(legacy, "member", { memberCanTake: true }), false);
});

test("B2 openTodosForMe：默认口径不变；memberCanTake=true 且成员群内才计入 v2 待接手", () => {
  const unclaimed = makeTodo({ todoId: "u", status: "todo", ownerId: null, creator: "someone" });
  const initial = [unclaimed];
  assert.equal(openTodosForMe(initial, "member").length, 0);
  assert.equal(openTodosForMe(initial, "member", NOW, { memberCanTake: true }).length, 1);
  assert.equal(openTodosForMe(initial, "someone", NOW, { memberCanTake: true }).length, 1);
  assert.equal(openTodosForMe(initial, "", NOW, { memberCanTake: true }).length, 0);
});

test("B2 isTodoCanTakeInGroup / isTodoBoardMine", () => {
  const unclaimed = Object.assign(makeTodo({ status: "todo", ownerId: null }), { groupId: "g1" });
  assert.equal(isTodoCanTakeInGroup(unclaimed, "m1", new Set(["g1"])), true);
  assert.equal(isTodoCanTakeInGroup(unclaimed, "m1", new Set(["g2"])), false);
  assert.equal(isTodoCanTakeInGroup(unclaimed, "", new Set(["g1"])), false);
  assert.equal(isTodoBoardMine(t(), "owner", { memberCanTake: true }), true);
});

test("B2 看板谓词与 openTodosForMe 成员口径数量一致（同群同任务）", () => {
  const items = [
    makeTodo({ todoId: "a", status: "todo", ownerId: null }),
    makeTodo({ todoId: "b", ownerId: "m1" }),
    makeTodo({ todoId: "c", creator: "m1" }),
    makeTodo({ todoId: "d", model: "", status: "todo", ownerId: null, creator: "x" }),
  ];
  const board = items.filter((x) => isTodoBoardMine(x, "m1", { memberCanTake: true })).length;
  const store = openTodosForMe(items, "m1", NOW, { memberCanTake: true }).length;
  assert.equal(board, store);
  assert.equal(board, 3);
});
