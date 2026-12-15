import { test } from "node:test";
import assert from "node:assert/strict";
import { isTodoCanTakeInGroup, isTodoBoardMine, isTodoRelatedToMe } from "./todoPredicates.ts";
import { openTodosForMe } from "./todos.ts";
import type { TodoItem } from "./todos.ts";

function t(over: Partial<TodoItem> = {}): TodoItem {
  return {
    todoId: "x1",
    title: "任务",
    assignees: [],
    status: "doing",
    creator: "creator",
    priority: "normal",
    category: "task",
    customCategory: "",
    customIcon: "tag",
    description: "",
    images: [],
    archived: false,
    number: 0,
    relatedOn: null,
    tags: [],
    doneAt: null,
    createdAt: 1,
    model: "v2",
    ownerId: "owner",
    reviewerIds: [],
    dueAt: null,
    event: null,
    ...over,
  } as TodoItem;
}

test("B2 isTodoRelatedToMe：creator/owner/assignee/reviewer 命中；待接手需显式 memberCanTake", () => {
  const plain = t();
  assert.equal(isTodoRelatedToMe(plain, "creator"), true);
  assert.equal(isTodoRelatedToMe(plain, "owner"), true);
  assert.equal(isTodoRelatedToMe(plain, "other"), false);
  assert.equal(isTodoRelatedToMe(plain, ""), false);

  const unclaimed = t({ status: "todo", ownerId: null });
  assert.equal(isTodoRelatedToMe(unclaimed, "member", { memberCanTake: false }), false);
  assert.equal(isTodoRelatedToMe(unclaimed, "member", { memberCanTake: true }), true);
  assert.equal(isTodoRelatedToMe(unclaimed, "creator", { memberCanTake: true }), true);
  // 旧版任务永远不算待接手
  const legacy = t({ status: "todo", ownerId: null, model: "legacy" });
  assert.equal(isTodoRelatedToMe(legacy, "member", { memberCanTake: true }), false);
});

test("B2 openTodosForMe：默认口径不变；memberCanTake=true 且成员群内才计入 v2 待接手", () => {
  const unclaimed = t({ todoId: "u", status: "todo", ownerId: null, creator: "someone" });
  const initial = [unclaimed];
  assert.equal(openTodosForMe(initial, "member").length, 0);
  assert.equal(openTodosForMe(initial, "member", Date.now(), { memberCanTake: true }).length, 1);
  assert.equal(openTodosForMe(initial, "someone", Date.now(), { memberCanTake: true }).length, 1);
  assert.equal(openTodosForMe(initial, "", Date.now(), { memberCanTake: true }).length, 0);
});

test("B2 isTodoCanTakeInGroup / isTodoBoardMine", () => {
  const unclaimed = Object.assign(t({ status: "todo", ownerId: null }), { groupId: "g1" });
  assert.equal(isTodoCanTakeInGroup(unclaimed, "m1", new Set(["g1"])), true);
  assert.equal(isTodoCanTakeInGroup(unclaimed, "m1", new Set(["g2"])), false);
  assert.equal(isTodoCanTakeInGroup(unclaimed, "", new Set(["g1"])), false);
  assert.equal(isTodoBoardMine(t(), "owner", { memberCanTake: true }), true);
});

test("B2 看板谓词与 openTodosForMe 成员口径数量一致（同群同任务）", () => {
  const items = [
    t({ todoId: "a", status: "todo", ownerId: null }),
    t({ todoId: "b", ownerId: "m1" }),
    t({ todoId: "c", creator: "m1" }),
    t({ todoId: "d", model: "legacy", status: "todo", ownerId: null, creator: "x" }),
  ];
  const board = items.filter((x) => isTodoBoardMine(x, "m1", { memberCanTake: true })).length;
  const store = openTodosForMe(items, "m1", Date.now(), { memberCanTake: true }).length;
  assert.equal(board, store);
  assert.equal(board, 3);
});
