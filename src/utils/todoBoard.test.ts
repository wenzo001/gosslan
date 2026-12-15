import { test } from "node:test";
import assert from "node:assert/strict";
import { boardGroupOf, groupActiveTodos, archivedBadge } from "./todoBoard.ts";
import { makeTodo } from "./testFixtures/todo.ts";

test("B1 boardGroupOf：v2 灰度开按阶段分组，旧任务/灰度关按五态", () => {
  const review = makeTodo({ status: "doing", event: { actionId: "", type: "review_requested", note: "", prevOwnerId: null, prevAssignees: [], prevReviewerIds: [] }, reviewerIds: ["u2"] });
  const blocked = makeTodo({ status: "doing", event: { actionId: "", type: "blocked", note: "", prevOwnerId: null, prevAssignees: [], prevReviewerIds: [] } });
  const unclaimed = makeTodo({ status: "todo", ownerId: null, event: null });
  assert.equal(boardGroupOf(review, { taskRedesignEnabled: true }).key, "review");
  assert.equal(boardGroupOf(blocked, { taskRedesignEnabled: true }).key, "blocked");
  assert.equal(boardGroupOf(unclaimed, { taskRedesignEnabled: true }).key, "unclaimed");
  assert.equal(boardGroupOf(review, { taskRedesignEnabled: false }).key, "doing");
  const legacy = makeTodo({ model: "", status: "todo", ownerId: null });
  assert.equal(boardGroupOf(legacy, { taskRedesignEnabled: true }).key, "todo");
  assert.equal(boardGroupOf(legacy, { taskRedesignEnabled: true }).isStage, false);
});

test("B1 groupActiveTodos：v2 阶段组与旧五态组并存且不丢任务", () => {
  const review = makeTodo({ todoId: "t2", status: "doing", event: { actionId: "", type: "review_requested", note: "", prevOwnerId: null, prevAssignees: [], prevReviewerIds: [] }, reviewerIds: ["u2"] });
  const legacy = makeTodo({ todoId: "t3", model: "", status: "todo", ownerId: null });
  const groups = groupActiveTodos([review, legacy], { taskRedesignEnabled: true });
  assert.deepEqual(groups.map((g) => g.key), ["stage:review", "status:todo"]);
  assert.equal(groups[0].labelKey, "todo.stage.review");
  assert.equal(groups[1].labelKey, "todo.status.todo");
  assert.equal(groups.flatMap((g) => g.items).length, 2);
});

test("B1 archivedBadge：v2 归档显示已关闭/已完成，旧任务保持五态", () => {
  const closed = makeTodo({ status: "impossible" });
  const done = makeTodo({ status: "done" });
  assert.equal(archivedBadge(closed, { taskRedesignEnabled: true }).labelKey, "todo.stage.closed");
  assert.equal(archivedBadge(done, { taskRedesignEnabled: true }).labelKey, "todo.stage.done");
  assert.equal(archivedBadge(closed, { taskRedesignEnabled: false }).labelKey, "todo.status.impossible");
  const legacy = makeTodo({ model: "", status: "done" });
  assert.equal(archivedBadge(legacy, { taskRedesignEnabled: true }).labelKey, "todo.status.done");
});
