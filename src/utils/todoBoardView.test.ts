import { test } from "node:test";
import assert from "node:assert/strict";
import { makeTodo, makeTodoEvent } from "./testFixtures/todo.ts";
import { filterActiveBoardTodos, legacyFilterMapping, rowQuickAction } from "./todoBoardView.ts";
import { todoActionPermissions } from "./todoStage.ts";

const item = (over: Parameters<typeof makeTodo>[0] = {}) =>
  makeTodo({ creator: "alice", ownerId: "bob", ...over });

test("旧筛选迁移映射：我的→待我处理；全部→全部任务；我创建→全部+我创建；已归档→独立入口", () => {
  assert.deepEqual(legacyFilterMapping("mine"), { view: "mine", createdOnly: false });
  assert.deepEqual(legacyFilterMapping("all"), { view: "all", createdOnly: false });
  assert.deepEqual(legacyFilterMapping("created"), { view: "all", createdOnly: true });
  assert.deepEqual(legacyFilterMapping("archived"), { view: "archived", createdOnly: false });
});

test("主视图：待我处理复用 isTodoBoardMine（含成员可接手的 v2 待接手）；全部任务不按角色隐藏", () => {
  const mineOwned = item({ todoId: "a", ownerId: "me" });
  const others = item({ todoId: "b", ownerId: "bob", creator: "alice" });
  const unclaimed = item({ todoId: "c", status: "todo", ownerId: null, creator: "alice" });
  const legacyUnclaimed = item({ todoId: "d", status: "todo", ownerId: null, model: "", creator: "alice" });
  const all = [mineOwned, others, unclaimed, legacyUnclaimed];
  const base = { createdOnly: false, stage: "any" as const, progress: "all" as const, myId: "me", memberCanTake: true };
  assert.deepEqual(
    filterActiveBoardTodos(all, { ...base, view: "mine" }).map((x) => x.todoId),
    ["a", "c"],
  );
  // 非成员不能接手：待接手不算待我处理
  assert.deepEqual(
    filterActiveBoardTodos(all, { ...base, view: "mine", memberCanTake: false }).map((x) => x.todoId),
    ["a"],
  );
  assert.deepEqual(
    filterActiveBoardTodos(all, { ...base, view: "all" }).map((x) => x.todoId),
    ["a", "b", "c", "d"],
  );
});

test("次级筛选：我创建的 / 阶段 / 个人进度（可叠加，不改变任务本身）", () => {
  const a = item({ todoId: "a", creator: "me", ownerId: "bob", status: "doing" });
  const b = item({ todoId: "b", creator: "alice", ownerId: "bob", status: "done" });
  const legacy = item({ todoId: "c", creator: "me", ownerId: "bob", model: "", status: "overdue" });
  const list = [a, b, legacy];
  const base = { view: "all" as const, myId: "me", memberCanTake: false };
  assert.deepEqual(
    filterActiveBoardTodos(list, { ...base, createdOnly: true, stage: "any", progress: "all" }).map((x) => x.todoId),
    ["a", "c"],
  );
  assert.deepEqual(
    filterActiveBoardTodos(list, { ...base, createdOnly: false, stage: "done", progress: "all" }).map((x) => x.todoId),
    ["b"],
  );
  assert.deepEqual(
    filterActiveBoardTodos(list, { ...base, createdOnly: true, stage: "doing", progress: "all" }).map((x) => x.todoId),
    ["a"],
  );
  assert.deepEqual(
    filterActiveBoardTodos(list, { ...base, createdOnly: false, stage: "legacy_overdue", progress: "all" }).map((x) => x.todoId),
    ["c"],
  );
  // 做完了：只保留本机打了个人标记的任务（与共享任务状态无关）
  assert.deepEqual(
    filterActiveBoardTodos(list, {
      ...base,
      createdOnly: false,
      stage: "any",
      progress: "done",
      pendingIds: new Set(["b", "c"]),
    }).map((x) => x.todoId),
    ["b", "c"],
  );
  // 还没做：只保留「可打个人标记」且未标记的任务（范围外/已标记都排除）
  assert.deepEqual(
    filterActiveBoardTodos(list, {
      ...base,
      createdOnly: false,
      stage: "any",
      progress: "undone",
      pendingIds: new Set(["c"]),
      personalScope: (x) => x.todoId !== "b",
    }).map((x) => x.todoId),
    ["a"],
  );
  // 做完了也必须收窄到仍与我相关的标记：否则任务转交/移除我的角色后，
  // 它仍留在「做完了」里，但行上的撤销入口已经隐藏，用户清不掉。
  assert.deepEqual(
    filterActiveBoardTodos(list, {
      ...base,
      createdOnly: false,
      stage: "any",
      progress: "done",
      pendingIds: new Set(["b", "c"]),
      personalScope: (x) => x.todoId !== "b",
    }).map((x) => x.todoId),
    ["c"],
  );
  // 空 myId 时 createdOnly 不给任何人命中（身份未就绪不误判）
  assert.equal(
    filterActiveBoardTodos(list, { view: "all", createdOnly: true, stage: "any", progress: "all", myId: "", memberCanTake: false }).length,
    0,
  );
});

test("行内动作：按阶段/权限给出唯一主动作（v2 复用 todoActionPermissions）", () => {
  const perms = (x: ReturnType<typeof item>, actor: string) =>
    todoActionPermissions(x, actor, { isMember: true });

  // 待接手（成员）→ 接手
  const unclaimed = item({ status: "todo", ownerId: null, creator: "alice" });
  assert.equal(rowQuickAction(unclaimed, { perms: perms(unclaimed, "me"), legacyCanChangeStatus: false })?.action, "take");

  // 进行中 + 有验收人（负责人）→ 提交验收
  const doingReview = item({ reviewerIds: ["carol"], ownerId: "me" });
  const r1 = rowQuickAction(doingReview, { perms: perms(doingReview, "me"), legacyCanChangeStatus: false });
  assert.equal(r1?.action, "submit_review");
  assert.equal(r1?.labelKey, "todo.action.submitReview");

  // 进行中 + 无验收人 → 完成
  const doingPlain = item({ reviewerIds: [], ownerId: "me", status: "doing" });
  const r2 = rowQuickAction(doingPlain, { perms: perms(doingPlain, "me"), legacyCanChangeStatus: false });
  assert.equal(r2?.action, "complete");
  assert.equal(r2?.labelKey, "todo.action.complete");

  // 待验收（验收人）→ 通过
  const review = item({
    ownerId: "bob",
    reviewerIds: ["me"],
    event: makeTodoEvent("review_requested"),
  });
  assert.equal(rowQuickAction(review, { perms: perms(review, "me"), legacyCanChangeStatus: false })?.action, "approve");

  // 阻塞（创建人/管理员）→ 处理决定；普通成员 → 无按钮
  const blocked = item({ creator: "me", ownerId: "bob", event: makeTodoEvent("blocked") });
  assert.equal(rowQuickAction(blocked, { perms: perms(blocked, "me"), legacyCanChangeStatus: false })?.action, "decide");
  assert.equal(rowQuickAction(blocked, { perms: perms(blocked, "stranger"), legacyCanChangeStatus: false }), null);

  // 有验收人但无提交权（非负责人/协作人）→ 不给绕过验收的完成按钮
  assert.equal(rowQuickAction(doingReview, { perms: perms(doingReview, "stranger"), legacyCanChangeStatus: false }), null);

  // 终态 → 无快捷动作
  const done = item({ status: "done", ownerId: "me" });
  assert.equal(rowQuickAction(done, { perms: perms(done, "me"), legacyCanChangeStatus: false }), null);
  assert.equal(rowQuickAction(item(), { perms: null, legacyCanChangeStatus: false }), null);
});

test("旧版任务：保留直接完成但文案明确「完成任务」；无改状态权限/终态不出现", () => {
  const legacyDoing = item({ model: "", status: "doing" });
  const a = rowQuickAction(legacyDoing, { perms: null, legacyCanChangeStatus: true });
  assert.equal(a?.action, "complete");
  assert.equal(a?.labelKey, "todo.completeTask");
  assert.equal(rowQuickAction(legacyDoing, { perms: null, legacyCanChangeStatus: false }), null);
  const legacyDone = item({ model: "", status: "done" });
  assert.equal(rowQuickAction(legacyDone, { perms: null, legacyCanChangeStatus: true }), null);
});
