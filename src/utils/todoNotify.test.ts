/**
 * 任务事件通知的收件人/正文真值表（ADR-0026 S4）。
 *
 * 守的是“谁该被打扰”：漏发会让责任变更静默，误发会把全群拽进别人的任务；
 * 事件是后端写进载荷的确定性上下文，这里按「事件类型 + 新定义 + 前值」逐项对。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  todoEventActionKey,
  isNewTodoActionEvent,
  todoEventConcernsMe,
  todoEventRecipients,
  todoEventText,
} from "./todoNotify.ts";
import { parseTodo, type TodoEventType, type TodoItem } from "./todos.ts";
import { makeTodo, makeTodoEvent } from "./testFixtures/todo.ts";
import type { MessageRecord } from "@/types";

function item(event: TodoEventType | null, over: Partial<TodoItem> = {}): TodoItem {
  return makeTodo({
    title: "写周报",
    assignees: ["bob"],
    creator: "alice",
    ownerId: "bob",
    reviewerIds: ["carol"],
    ...over,
    event: event
      ? makeTodoEvent(event, {
          actionId: "act-1",
          prevOwnerId: "alice",
          prevAssignees: ["alice"],
        })
      : null,
  });
}

function rec(payload: Record<string, unknown>, sender = "bob"): MessageRecord {
  return {
    id: 0,
    msg_id: "m1",
    conv_id: "group:g1",
    sender_id: sender,
    receiver_id: "g1",
    kind: "todo_update",
    content: JSON.stringify({ todo_id: "t1", title: "写周报", assignees: ["bob"], creator: "alice", status: "doing", ...payload }),
    ts: 1_760_000_000_000,
    seq: 1,
    status: "delivered",
  };
}

test("事件收件人矩阵：责任变化给相关人，普通协作人不被误拉进验收", () => {
  assert.deepEqual(
    [...todoEventRecipients(item("taken"))].sort(),
    ["alice", "bob", "carol"],
    "接手：发起人 + 新负责人 + 验收人（prev 也要算）",
  );
  assert.deepEqual(
    [...todoEventRecipients(item("review_requested"))].sort(),
    ["carol"],
    "提交验收：只给验收人（主负责人是提交者，不通知自己）",
  );
  assert.deepEqual(
    [...todoEventRecipients(item("review_rejected"))].sort(),
    ["alice", "bob", "carol"],
    "退回：主负责人 + 发起人 + 验收人/协作人",
  );
  assert.deepEqual(
    [...todoEventRecipients(item("blocked"))].sort(),
    ["alice", "bob", "carol"],
    "阻塞：决策责任人（发起人）+ 主负责人 + 验收人",
  );
  assert.deepEqual(
    [...todoEventRecipients(item("decided"))].sort(),
    ["alice", "bob", "carol"],
    "决定：主负责人 + 发起人 + 验收人",
  );
  // 改期：主负责人/发起人之外，实际执行的协作人与验收人也要知道。
  assert.deepEqual(
    [...todoEventRecipients(item("due_changed"))].sort(),
    ["alice", "bob", "carol"],
    "改期：发起人 + 主负责人 + 协作人/验收人",
  );
  // 换验收人时被移除的旧验收人也要收到「指派有更新」。
  const reassigned = item("assigned");
  reassigned.event = { ...reassigned.event!, prevReviewerIds: ["dave"] };
  assert.deepEqual(
    [...todoEventRecipients(reassigned)].sort(),
    ["alice", "bob", "carol", "dave"],
    "改派：新旧验收人都算相关人",
  );
  // 改期与移出协作人/替换验收人同批保存时，被移出的旧成员也不能漏通知。
  const dueChanged = item("due_changed", { reviewerIds: ["carol"] });
  dueChanged.event = {
    ...dueChanged.event!,
    prevAssignees: ["bob", "dave"],
    prevReviewerIds: ["erin"],
  };
  assert.deepEqual(
    [...todoEventRecipients(dueChanged)].sort(),
    ["alice", "bob", "carol", "dave", "erin"],
    "改期：旧协作人/旧验收人也是收件人",
  );
  const reviewReplaced = item("review_requested", { reviewerIds: ["carol"] });
  reviewReplaced.event = { ...reviewReplaced.event!, prevReviewerIds: ["erin"] };
  assert.deepEqual(
    [...todoEventRecipients(reviewReplaced)].sort(),
    ["carol"],
    "换验收人：只通知新验收人；旧验收人不收到「等你验收」文案",
  );
  // 没有事件 ⇒ 没有人（旧客户端委托给终态兜底）
  assert.equal(todoEventRecipients(item(null)).size, 0);
});

test("todoEventConcernsMe：只有 todo_update + 事件 + 我在收件人里才为真", () => {
  const payload = {
    owner_id: "bob",
    reviewer_ids: ["carol"],
    event: { action_id: "act-1", event_type: "review_requested", note: "", prev_owner_id: "alice", prev_assignees: [], prev_reviewer_ids: [] },
  };
  assert.equal(todoEventConcernsMe(rec(payload), "carol"), true);
  assert.equal(todoEventConcernsMe(rec(payload), "alice"), false, "发起人不在这条事件的收件人里");
  assert.equal(todoEventConcernsMe(rec(payload), "bob"), false, "操作者不通知自己");
  assert.equal(todoEventConcernsMe({ ...rec(payload), kind: "todo" }, "carol"), false);
  assert.equal(todoEventConcernsMe(rec({}), "carol"), false, "没有事件 ⇒ 不归责任事件管");
});

test("事件正文：按事件类型给 i18n key，并带任务标题", () => {
  const tr = (key: string, params?: Record<string, string | number>) =>
    `${key}|${params?.title ?? ""}`;
  assert.equal(
    todoEventText(item("review_requested"), tr),
    "todo.notify.review_requested|写周报",
  );
  assert.equal(todoEventText(item(null), tr), "");
});

test("去重键：普通编辑沿用同一 actionId 时键不变；旧载荷无 id 用稳定快照键", () => {
  const withId = item("review_requested");
  assert.equal(todoEventActionKey(withId), "act-1");
  const legacyEvent = item("review_requested");
  legacyEvent.event = { ...legacyEvent.event!, actionId: "" };
  assert.equal(todoEventActionKey(legacyEvent), "review_requested|alice|alice|");
});


test("B4 通知门：重复 assign 的载荷 action_id 为空 ⇒ 不是新动作（不通知），首次改派才通知", () => {
  const mk = (actionId: string): MessageRecord => ({
    id: 0,
    status: "sent",
    msg_id: "m-b4-" + actionId,
    conv_id: "group:g1",
    sender_id: "alice",
    receiver_id: "g1",
    kind: "todo_update",
    content: JSON.stringify({
      todo_id: "t1",
      title: "任务",
      assignees: ["bob"],
      status: "doing",
      creator: "alice",
      owner_id: "dave",
      reviewer_ids: ["carol"],
      model: "v2",
      event: {
        action_id: actionId,
        event_type: "reassigned",
        note: "",
        prev_owner_id: "bob",
        prev_assignees: ["bob"],
        prev_reviewer_ids: [],
      },
    }),
    ts: 1,
    seq: 1,
  });
  const first = parseTodo(mk("act-new-1"));
  assert.ok(first);
  assert.equal(isNewTodoActionEvent(first!), true, "首次改派生成新 action_id ⇒ 允许通知");
  const repeated = parseTodo(mk(""));
  assert.ok(repeated);
  assert.equal(isNewTodoActionEvent(repeated!), false, "重复 assign action_id 为空 ⇒ 不通知");
});
