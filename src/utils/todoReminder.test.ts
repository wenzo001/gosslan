/**
 * 截止提醒的纯判据真值表（ADR-0026 S5）。
 *
 * 守的是“什么时候提醒、提醒谁、一天只提醒一次”：漏提醒会让截止日形同虚设；
 * 重复提醒/提醒不相关的人则是比不提醒更糟的打扰。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  addLocalDays,
  collectTodoDueReminders,
  daysBetweenLocal,
  groupTodoDueReminders,
  pruneTodoReminderState,
  todoReminderGroupText,
  todoReminderText,
  type TodoDueReminder,
} from "./todoReminder.ts";
import { localToday, type PersonalTodoItem } from "./todoStage.ts";
import type { TodoItem } from "./todos.ts";

function item(over: Partial<TodoItem> = {}): PersonalTodoItem {
  return {
    todoId: "t1",
    title: "写周报",
    assignees: ["me"],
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
    ownerId: "me",
    reviewerIds: [],
    dueAt: null,
    model: "v2",
    event: null,
    convId: "group:g1",
    groupId: "g1",
    ...over,
  };
}

/** 本机某天的 10:00（提醒时刻之后）。 */
function at(iso: string, hour = 10): number {
  const [y, m, d] = iso.split("-").map(Number);
  return new Date(y, m - 1, d, hour, 0, 0).getTime();
}

test("日期工具：本地日历日加减与差值", () => {
  assert.equal(addLocalDays("2026-12-31", 1), "2027-01-01");
  assert.equal(addLocalDays("2024-02-28", 1), "2024-02-29");
  assert.equal(daysBetweenLocal("2026-12-14", "2026-12-13"), 1);
  assert.equal(daysBetweenLocal("2026-12-14", "2026-12-14"), 0);
});

test("提醒只给当前主负责人：截止前一天、逾期每日一次、当天不提醒", () => {
  const today = localToday(at("2026-12-14"));
  const now = at(today);
  const before = item({ todoId: "dueSoon", dueAt: addLocalDays(today, 1) });
  const overdue = item({ todoId: "overdue", dueAt: addLocalDays(today, -2) });
  const dueToday = item({ todoId: "today", dueAt: today });
  const out = collectTodoDueReminders([before, overdue, dueToday], "me", {}, now);
  assert.deepEqual(
    out.map((r) => [r.todoId, r.kind, r.daysOverdue]),
    [
      ["overdue", "overdue", 2],
      ["today", "due_today", undefined],
      ["dueSoon", "due_soon", undefined],
    ],
    "逾期按天数从多到少，其次截止日；当天也提醒（启动补偿能覆盖截止日）",
  );
});

test("已退群的任务不提醒（与「我的任务」同一份成员收口）", () => {
  const today = localToday(at("2026-12-14"));
  const it = item({ todoId: "x", dueAt: addLocalDays(today, 1), groupId: "g2", convId: "group:g2" });
  const out = collectTodoDueReminders([it], "me", {}, at(today), new Set(["g1"]));
  assert.equal(out.length, 0);
});

test("每天最多一次：本机日期已提醒过就跳过", () => {
  const today = localToday(at("2026-12-14"));
  const now = at(today);
  const it = item({ todoId: "x", dueAt: addLocalDays(today, 1) });
  assert.equal(collectTodoDueReminders([it], "me", { x: today }, now).length, 0);
  assert.equal(
    collectTodoDueReminders([it], "me", { x: addLocalDays(today, -1) }, now).length,
    1,
    "昨天提醒过 ⇒ 今天仍可提醒",
  );
});

test("不提醒：非主负责人 / 旧版 / 终态 / 已归档 / 未到 09:00", () => {
  const today = localToday(at("2026-12-14"));
  assert.equal(
    collectTodoDueReminders(
      [
        item({ todoId: "a", ownerId: "bob", dueAt: addLocalDays(today, 1) }),
        item({ todoId: "b", model: "", dueAt: addLocalDays(today, 1) }),
        item({ todoId: "c", status: "done", doneAt: at(today), dueAt: addLocalDays(today, 1) }),
        item({ todoId: "d", archived: true, dueAt: addLocalDays(today, 1) }),
      ],
      "me",
      {},
      at(today),
    ).length,
    0,
  );
  const it = item({ todoId: "e", dueAt: addLocalDays(today, 1) });
  assert.equal(collectTodoDueReminders([it], "me", {}, at(today, 8)).length, 0, "08:00 不提醒");
  assert.equal(collectTodoDueReminders([it], "me", {}, at(today, 9)).length, 1, "09:00 起提醒");
});

test("去重状态只保留仍需要提醒的任务", () => {
  const today = localToday(at("2026-12-14"));
  const state = { keep: today, gone: today, done: today };
  const out = pruneTodoReminderState(state, [
    item({ todoId: "keep", dueAt: addLocalDays(today, 1) }),
    item({ todoId: "done", status: "done", doneAt: at(today), dueAt: addLocalDays(today, 1) }),
  ]);
  assert.deepEqual(out, { keep: today });
});

test("提醒正文遵守通知隐私开关", () => {
  const r: TodoDueReminder = {
    todoId: "x",
    convId: "group:g1",
    groupId: "g1",
    title: "写周报",
    dueAt: "2026-12-15",
    kind: "due_soon",
  };
  const tr = (key: string, params?: Record<string, string | number>) =>
    `${key}|${params?.group ?? ""}|${params?.title ?? ""}|${params?.date ?? params?.n ?? ""}`;
  assert.equal(todoReminderText(r, "研发群", false, tr), "todo.reminder.bodyHidden|||");
  assert.equal(
    todoReminderText(r, "研发群", true, tr),
    "todo.reminder.bodyDueSoon|研发群|写周报|2026-12-15",
  );
  assert.equal(
    todoReminderText({ ...r, kind: "overdue", daysOverdue: 3 }, "研发群", true, tr),
    "todo.reminder.bodyOverdue|研发群|写周报|3",
  );
});

test("按群聚合：同群多条只发一条，点击落到最该先处理的那条", () => {
  const base = {
    convId: "group:g1",
    groupId: "g1",
    dueAt: "2026-12-15",
    kind: "due_soon" as const,
  };
  const groups = groupTodoDueReminders([
    { ...base, todoId: "a", title: "A" },
    { ...base, todoId: "b", title: "B" },
    { ...base, convId: "group:g2", groupId: "g2", todoId: "c", title: "C" },
  ]);
  assert.equal(groups.length, 2);
  assert.deepEqual(groups[0].reminders.map((r) => r.todoId), ["a", "b"]);

  const tr = (key: string, params?: Record<string, string | number>) =>
    `${key}|${params?.group ?? ""}|${params?.n ?? ""}|${params?.title ?? ""}`;
  assert.equal(
    todoReminderGroupText(groups[0], "研发群", true, tr),
    "todo.reminder.bodyGroup|研发群|2|A",
  );
  assert.equal(
    todoReminderGroupText(groups[1], "产品群", true, tr),
    "todo.reminder.bodyDueSoon|产品群||C",
    "单条沿用原句，不套聚合文案",
  );
});
