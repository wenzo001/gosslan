/**
 * 阶段投影 / 我的任务分组的真值表（ADR-0026 §4）。
 *
 * 这些判据守的是“同一条任务只落进一个分组、且分组的优先级就是用户下一步该做什么”。
 * 如果哪天有人把「待我接手」放宽到旧版任务、或让一人多角色重复出现，这里会红。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  buildPersonalBuckets,
  countPersonalActionItems,
  localToday,
  TODO_STAGE_LABEL_KEY,
  TODO_STAGE_PILL,
  todoIsOverdue,
  todoActionPermissions,
  todoMyRole,
  todoNextActor,
  todoStage,
  type PersonalTodoItem,
} from "./todoStage.ts";
import type { TodoEventCtx, TodoItem } from "./todos.ts";

function item(partial: Partial<TodoItem> = {}): TodoItem {
  return {
    todoId: "t1",
    title: "任务",
    assignees: [],
    status: "doing",
    creator: "alice",
    priority: "normal",
    category: "task",
    customCategory: "",
    customIcon: "tag",
    description: "",
    images: [],
    archived: false,
    number: 1,
    relatedOn: null,
    tags: [],
    doneAt: null,
    createdAt: 1,
    linkedFrom: null,
    ownerId: "alice",
    reviewerIds: [],
    dueAt: null,
    model: "v2",
    event: null,
    ...partial,
  };
}

function event(type: TodoEventCtx["type"], note = ""): TodoEventCtx {
  return { type, note, prevOwnerId: null, prevAssignees: [], prevReviewerIds: [] };
}

function personal(partial: Partial<TodoItem> = {}, convId = "group:g1"): PersonalTodoItem {
  return { ...item(partial), convId, groupId: convId.slice("group:".length) };
}

test("阶段派生：五态 + 责任字段 + 事件只产出一个阶段", () => {
  assert.equal(todoStage(item({ status: "done" })), "done");
  assert.equal(todoStage(item({ status: "impossible" })), "closed");
  assert.equal(todoStage(item({ status: "overdue", model: "" })), "legacy_overdue");
  assert.equal(
    todoStage(item({ status: "overdue" })),
    "doing",
    "v2 任务被旧端写成 overdue 时仍按责任模型派生阶段（否则验收/决策动作会被锁死）",
  );
  // 旧版任务：没有 owner 也不是待接手
  assert.equal(todoStage(item({ model: "", ownerId: null })), "doing");
  // 新责任模型：无主 = 待接手
  assert.equal(todoStage(item({ ownerId: null })), "unclaimed");
  // 有 owner = 进行中
  assert.equal(todoStage(item({ ownerId: "bob" })), "doing");
  // 阻塞优先于 owner（阶段说的是“现在要谁做什么”）
  assert.equal(todoStage(item({ ownerId: "bob", event: event("blocked") })), "blocked");
  // 提交验收且确实有验收人 = 待验收；验收人被清空时回落到 doing
  assert.equal(
    todoStage(item({ ownerId: "bob", reviewerIds: ["carol"], event: event("review_requested") })),
    "review",
  );
  assert.equal(
    todoStage(item({ ownerId: "bob", reviewerIds: [], event: event("review_requested") })),
    "doing",
  );
  // 终态压过一切事件（旧客户端可能把 done 与旧事件一起写回）
  assert.equal(todoStage(item({ status: "done", event: event("blocked") })), "done");
});

test("每个阶段都有文案与胶囊配色（阶段胶囊不会渲染成空白/无色）", () => {
  for (const s of ["unclaimed", "doing", "blocked", "review", "done", "closed", "legacy_overdue"] as const) {
    assert.ok(TODO_STAGE_LABEL_KEY[s], `${s} 缺阶段文案 key`);
    assert.ok(TODO_STAGE_PILL[s], `${s} 缺阶段胶囊配色`);
  }
});

test("下一步责任人：无主=任何成员、阻塞=发起人、待验收=验收人、进行中=主负责人", () => {
  assert.deepEqual(todoNextActor(item({ ownerId: null })), { kind: "any_member" });
  assert.deepEqual(todoNextActor(item({ ownerId: "bob", event: event("blocked") })), {
    kind: "creator",
    id: "alice",
  });
  assert.deepEqual(
    todoNextActor(item({ ownerId: "bob", reviewerIds: ["carol"], event: event("review_requested") })),
    { kind: "reviewer", id: "carol" },
  );
  assert.deepEqual(todoNextActor(item({ ownerId: "bob" })), { kind: "owner", id: "bob" });
  assert.equal(todoNextActor(item({ status: "done" })), null);
});

test("我的责任：创建者/主负责人/协作人/验收人的优先级", () => {
  assert.equal(todoMyRole(item(), "alice"), "creator");
  assert.equal(todoMyRole(item({ creator: "dave" }), "alice"), "owner");
  assert.equal(
    todoMyRole(item({ creator: "dave", ownerId: "bob", assignees: ["alice"] }), "alice"),
    "collaborator",
  );
  assert.equal(
    todoMyRole(item({ creator: "dave", ownerId: "bob", reviewerIds: ["alice"] }), "alice"),
    "reviewer",
  );
  assert.equal(todoMyRole(item(), "nobody"), null);
  assert.equal(todoMyRole(item(), ""), null, "身份没就绪时不许猜");
});

test("逾期只看本机日历日 + 非终态", () => {
  const now = Date.now();
  const today = localToday(now);
  assert.equal(todoIsOverdue({ status: "doing", dueAt: "2000-01-01" }, now), true);
  assert.equal(todoIsOverdue({ status: "doing", dueAt: "2999-01-01" }, now), false);
  assert.equal(todoIsOverdue({ status: "doing", dueAt: today }, now), false, "当天不算逾期");
  assert.equal(todoIsOverdue({ status: "done", dueAt: "2000-01-01" }, now), false);
  assert.equal(todoIsOverdue({ status: "doing", dueAt: null }, now), false);
});

test("我的任务分组：一条任务只进一个桶，优先级=下一步该做什么", () => {
  const items: PersonalTodoItem[] = [
    personal({ todoId: "take", ownerId: null }),
    personal({ todoId: "owned", ownerId: "alice", creator: "bob", event: event("assigned") }),
    personal({
      todoId: "review",
      ownerId: "bob",
      creator: "dave",
      reviewerIds: ["alice"],
      event: event("review_requested"),
    }),
    personal({ todoId: "decide", ownerId: "bob", event: event("blocked") }),
    personal({ todoId: "done", status: "done", doneAt: 2 }),
    personal({ todoId: "legacy", model: "", ownerId: null, assignees: ["alice"] }),
    personal({ todoId: "unrelated", creator: "bob", ownerId: "bob", assignees: ["dave"] }),
  ];
  const buckets = buildPersonalBuckets({ items, myId: "alice", now: 2000 });
  assert.deepEqual(
    buckets.takeover.map((x) => x.todoId),
    ["take"],
  );
  assert.deepEqual(
    buckets.owned.map((x) => x.todoId),
    ["owned"],
  );
  assert.deepEqual(
    buckets.review.map((x) => x.todoId),
    ["review"],
  );
  assert.deepEqual(
    buckets.decide.map((x) => x.todoId),
    ["decide"],
    "发起人 + 阻塞 ⇒ 等我决策（即使主负责人也是我，也不重复出现）",
  );
  assert.deepEqual(
    buckets.completed.map((x) => x.todoId),
    ["done"],
  );
  assert.deepEqual(
    buckets.legacy.map((x) => x.todoId),
    ["legacy"],
    "旧版任务不进待接手",
  );
  assert.equal(countPersonalActionItems(buckets), 5);
  // 同一条任务不许出现在两个桶里（用户：一人兼任多个角色也不重复卡片）
  const all = [
    ...buckets.takeover,
    ...buckets.owned,
    ...buckets.review,
    ...buckets.decide,
    ...buckets.legacy,
    ...buckets.completed,
  ].map((x) => x.todoId);
  assert.equal(new Set(all).size, all.length, "一条任务最多出现在一个分组");
});

test("待接手只给仍是群成员的人；已归档/已完成不占行动区", () => {
  const items = [
    personal({ todoId: "other-group", ownerId: null }, "group:g2"),
    personal({ todoId: "archived", ownerId: null, archived: true }),
  ];
  const buckets = buildPersonalBuckets({
    items,
    myId: "alice",
    memberGroupIds: new Set(["g1"]),
    now: 2000,
  });
  assert.deepEqual(buckets.takeover.map((x) => x.todoId), []);
  assert.equal(countPersonalActionItems(buckets), 0);
});

test("待接手对全体群成员可见；协作人进入「我参与的」但不占待办徽标", () => {
  const outsiderTake = personal({ todoId: "take", ownerId: null, creator: "bob", assignees: ["dave"] });
  const collab = personal({ todoId: "collab", ownerId: "bob", creator: "dave", assignees: ["alice"] });
  const buckets = buildPersonalBuckets({
    items: [outsiderTake, collab],
    myId: "alice",
    memberGroupIds: new Set(["g1"]),
    now: 2000,
  });
  assert.deepEqual(buckets.takeover.map((x) => x.todoId), ["take"]);
  assert.deepEqual(buckets.participating.map((x) => x.todoId), ["collab"]);
  assert.equal(countPersonalActionItems(buckets), 1, "被动参与不计入待处理徽标");
});

test("群主/管理员即使不是发起人，也能在「等我决策」看到阻塞任务", () => {
  const blocked = personal({
    todoId: "blocked",
    ownerId: "bob",
    creator: "dave",
    event: event("blocked"),
  });
  const asAdmin = buildPersonalBuckets({
    items: [blocked],
    myId: "alice",
    memberGroupIds: new Set(["g1"]),
    adminGroupIds: new Set(["g1"]),
    now: 2000,
  });
  assert.deepEqual(asAdmin.decide.map((x) => x.todoId), ["blocked"]);
  const asPlainMember = buildPersonalBuckets({
    items: [blocked],
    myId: "alice",
    memberGroupIds: new Set(["g1"]),
    now: 2000,
  });
  assert.deepEqual(asPlainMember.decide, []);
});

test("动作门控：阶段 × 角色（与后端 apply_todo_action 同一张表）", () => {
  const doing = item({ ownerId: "alice", assignees: ["bob"], reviewerIds: ["carol"] });
  const own = todoActionPermissions(doing, "alice", { isMember: true });
  assert.equal(own.submitReview, true, "主负责人可以提交验收");
  assert.equal(own.complete, false, "有验收人时不能直接完成");
  assert.equal(own.close, true, "主负责人可以关闭");
  const collab = todoActionPermissions(doing, "bob", { isMember: true });
  assert.equal(collab.submitReview, true, "协作人也可以提交验收");
  assert.equal(collab.close, false, "协作人不能关闭");

  const review = item({
    ownerId: "alice",
    reviewerIds: ["carol"],
    event: event("review_requested"),
  });
  assert.equal(todoActionPermissions(review, "carol", { isMember: true }).approve, true);
  assert.equal(todoActionPermissions(review, "bob", { isMember: true }).approve, false);

  const blocked = item({ ownerId: "bob", event: event("blocked") });
  assert.equal(todoActionPermissions(blocked, "alice", { isMember: true }).decide, true);
  assert.equal(todoActionPermissions(blocked, "bob", { isMember: true }).decide, false);
  assert.equal(
    todoActionPermissions(blocked, "bob", { isMember: true }).complete,
    false,
    "待决策不能直接完成（否则绕过发起人的决定）",
  );
  assert.equal(
    todoActionPermissions(blocked, "alice", { isMember: true }).changeDue,
    false,
    "待决策期间改截止日走 decide（避免换掉 blocked 阶段事件）",
  );
  assert.equal(
    todoActionPermissions(doing, "alice", { isMember: true }).changeDue,
    true,
    "进行中任务的主负责人可以改截止日",
  );

  const unclaimed = item({ ownerId: null });
  assert.equal(todoActionPermissions(unclaimed, "bob", { isMember: true }).take, true);
  assert.equal(todoActionPermissions(unclaimed, "bob", { isMember: false }).take, false);

  const done = item({ status: "done" });
  assert.equal(todoActionPermissions(done, "bob", { isMember: true }).reopen, true);

  const legacy = item({ model: "", ownerId: null });
  assert.deepEqual(todoActionPermissions(legacy, "alice", { isMember: true }), {
    take: false, submitReview: false, approve: false, reject: false,
    block: false, decide: false, close: false, reopen: false, changeDue: false,
    complete: false,
  });
  const bot = item({ assignees: ["bot:b1"] });
  assert.equal(todoActionPermissions(bot, "alice", { isMember: true }).take, false);
});
