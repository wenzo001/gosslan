import { test } from "node:test";
import assert from "node:assert/strict";
import { makeTodo, makeTodoEvent } from "./testFixtures/todo.ts";
import {
  canCreatePersonalMark,
  filterActiveBoardTodos,
  inActivePersonalProgress,
  legacyFilterMapping,
  personalMarkAction,
  rowQuickAction,
} from "./todoBoardView.ts";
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
  // 做完了：只保留本机打了个人标记的任务（与共享任务状态无关）。
  // b 是「他人完成、与我无关」的任务，c 是旧版「逾期」任务：只要本机有标记就都计入，
  // 不再被「还能不能新建标记 / 是否仍与我相关」收窄（否则撤销入口会消失在筛选之外）。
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
  // 还没做：只保留「可新建个人标记」且未标记的任务（范围外/已标记都排除）。
  // a：与我相关且进行中 → 计入；b：他人完成且与我无关 → 排除；c：已标记 → 排除。
  assert.deepEqual(
    filterActiveBoardTodos(list, {
      ...base,
      createdOnly: false,
      stage: "any",
      progress: "undone",
      pendingIds: new Set(["c"]),
    }).map((x) => x.todoId),
    ["a"],
  );
  // 做完了**不**按角色收窄：任务转交/移除我的角色、或被他人正式完成后，
  // 本机标记仍留在「做完了」里，且行上仍能看到撤销入口（与行内动作同一判据）。
  assert.deepEqual(
    filterActiveBoardTodos(list, {
      ...base,
      createdOnly: false,
      stage: "any",
      progress: "done",
      pendingIds: new Set(["a", "b"]),
    }).map((x) => x.todoId),
    ["a", "b"],
  );
  // 空 myId 时 createdOnly 不给任何人命中（身份未就绪不误判）
  assert.equal(
    filterActiveBoardTodos(list, { view: "all", createdOnly: true, stage: "any", progress: "all", myId: "", memberCanTake: false }).length,
    0,
  );
});

test("私人标记三个判据互相独立：新建看相关+未终态，撤销只看已有标记，活动筛选只看标记", () => {
  // 1) 新建：与我相关（创建人/负责人/协作者/验收人/可接手成员）且未到终态。
  const mineDoing = item({ todoId: "mine", ownerId: "me", status: "doing" });
  const mineDone = item({ todoId: "mine-done", ownerId: "me", status: "done" });
  const mineClosed = item({ todoId: "mine-closed", ownerId: "me", status: "impossible" });
  const unrelatedDoing = item({ todoId: "other", creator: "alice", ownerId: "bob", assignees: ["bob"], status: "doing" });
  const unclaimed = item({ todoId: "unclaimed", creator: "alice", ownerId: null, assignees: [], status: "todo" });
  assert.equal(canCreatePersonalMark(mineDoing, "me", { memberCanTake: false }), true);
  assert.equal(canCreatePersonalMark(mineDone, "me", { memberCanTake: false }), false);
  assert.equal(canCreatePersonalMark(mineClosed, "me", { memberCanTake: false }), false);
  assert.equal(canCreatePersonalMark(unrelatedDoing, "me", { memberCanTake: true }), false);
  // 待接手：群成员（memberCanTake）可新建；非成员不可。
  assert.equal(canCreatePersonalMark(unclaimed, "me", { memberCanTake: true }), true);
  assert.equal(canCreatePersonalMark(unclaimed, "me", { memberCanTake: false }), false);
  // 身份未就绪不误判。
  assert.equal(canCreatePersonalMark(mineDoing, "", { memberCanTake: true }), false);

  // 2) 行内动作：已有标记 → 撤销，哪怕任务已终态、已不再与我相关、或我已不是群成员。
  for (const x of [mineDoing, mineDone, mineClosed, unrelatedDoing, unclaimed]) {
    assert.equal(
      personalMarkAction(x, { marked: true, myId: "me", memberCanTake: false }),
      "unmark",
      `${x.todoId} 已有私人标记时必须仍可撤销`,
    );
  }
  // 没有标记时才回到「能否新建」；不能新建就不显示（不留点了必失败的按钮）。
  assert.equal(personalMarkAction(mineDoing, { marked: false, myId: "me", memberCanTake: false }), "mark");
  assert.equal(personalMarkAction(mineDone, { marked: false, myId: "me", memberCanTake: false }), "none");
  assert.equal(personalMarkAction(unrelatedDoing, { marked: false, myId: "me", memberCanTake: true }), "none");
  assert.equal(personalMarkAction(unclaimed, { marked: false, myId: "me", memberCanTake: true }), "mark");

  // 3) 活动筛选/计数：做完了=有标记（不再看相关/阶段）；还没做=未标记且可新建。
  const mk = (marked: boolean) => ({ marked, myId: "me", memberCanTake: true });
  assert.equal(inActivePersonalProgress(mineDone, "done", mk(true)), true);
  assert.equal(inActivePersonalProgress(mineDone, "undone", mk(true)), false);
  assert.equal(inActivePersonalProgress(unrelatedDoing, "done", mk(true)), true);
  assert.equal(inActivePersonalProgress(unrelatedDoing, "undone", mk(true)), false);
  assert.equal(inActivePersonalProgress(unrelatedDoing, "done", mk(false)), false);
  assert.equal(inActivePersonalProgress(unrelatedDoing, "undone", mk(false)), false);
  assert.equal(inActivePersonalProgress(mineDoing, "done", mk(false)), false);
  assert.equal(inActivePersonalProgress(mineDoing, "undone", mk(false)), true);
  assert.equal(inActivePersonalProgress(unclaimed, "undone", mk(false)), true);
});

test("回归：先私人标记、再由他人正式完成（暂不归档）后，标记仍可撤销且计入「做完了」", () => {
  const marked = item({ todoId: "t", creator: "alice", ownerId: "me", assignees: ["me"], status: "doing" });
  const markedIds = new Set(["t"]);
  assert.equal(personalMarkAction(marked, { marked: true, myId: "me", memberCanTake: true }), "unmark");
  // 他人把它正式完成（尚未归档）：todoStage=done；仍是活动集成员。
  const doneByOther = item({ todoId: "t", creator: "alice", ownerId: "me", assignees: ["me"], status: "done" });
  assert.equal(canCreatePersonalMark(doneByOther, "me", { memberCanTake: true }), false, "终态后不再允许新建");
  assert.equal(personalMarkAction(doneByOther, { marked: true, myId: "me", memberCanTake: true }), "unmark");
  assert.equal(inActivePersonalProgress(doneByOther, "done", { marked: true, myId: "me", memberCanTake: true }), true);
  assert.equal(inActivePersonalProgress(doneByOther, "undone", { marked: true, myId: "me", memberCanTake: true }), false);
  const active = [doneByOther];
  assert.deepEqual(
    filterActiveBoardTodos(active, {
      view: "all",
      createdOnly: false,
      stage: "any",
      progress: "done",
      pendingIds: markedIds,
      myId: "me",
      memberCanTake: true,
    }).map((x) => x.todoId),
    ["t"],
  );
  assert.equal(
    filterActiveBoardTodos(active, {
      view: "all",
      createdOnly: false,
      stage: "any",
      progress: "undone",
      pendingIds: markedIds,
      myId: "me",
      memberCanTake: true,
    }).length,
    0,
  );
  // 即使完成后角色被移走（不再与我相关），已有标记依旧可撤销、仍计入「做完了」。
  const doneUnrelated = item({ todoId: "t", creator: "alice", ownerId: "bob", assignees: ["bob"], reviewerIds: [], status: "done" });
  assert.equal(personalMarkAction(doneUnrelated, { marked: true, myId: "me", memberCanTake: false }), "unmark");
  assert.equal(inActivePersonalProgress(doneUnrelated, "done", { marked: true, myId: "me", memberCanTake: false }), true);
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
