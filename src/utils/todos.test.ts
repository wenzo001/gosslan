import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { makeTodo } from "./testFixtures/todo.ts";
import {
  TODO_AUTO_ARCHIVE_DAYS,
  TODO_STATUS_BAR,
  TODO_STATUS_CLASS,
  TODO_STATUS_DEFAULT,
  TODO_STATUS_PILL,
  TODO_STATUSES,
  assigneesInGroup,
  canArchiveOrReopenTodo,
  canEditAssignees,
  canUpdateTodo,
  botIdOfAssignee,
  isBotOwnedTodo,
  foldTodos,
  isEffectivelyArchived,
  isTodoTerminalStatus,
  isTodoRelatedOn,
  autoArchiveDaysLeft,
  buildTodoHistory,
  parseTodo,
  todoCategoryName,
  todoTerminalForCreator,
  todoMentionsMe,
  todoCardConcernsMe,
  parseTodoReply,
  parseTodoReplyEvent,
  isTodoReplyDeleteEvent,
  foldTodoReplies,
  todoReplyConcernsMe,
  openTodosForMe,
  putTodoRows,
  MAX_TODO_ROWS_PER_CONV,
  TODO_PRIORITIES,
  TODO_PRIORITY_DEFAULT,
  TODO_MAX_TAGS,
  TODO_TAG_MAX_LEN,
  normalizeTodoTags,
  resolveTodoNumbers,
  TODO_CATEGORIES,
  TODO_CATEGORY_DEFAULT,
  TODO_CATEGORY_LETTER,
  todoCode,
  todoLiveMap,
  todoRowTimeText,
  todoTombstoneIds,
  mergeIncomingTodoRows,
  isTodoRowsLoaded,
  todoRowsLoadState,
} from "./todos.ts";
import type { TodoItem } from "./todos.ts";
import type { MessageRecord } from "../types";
import { enUS, zhCN } from "../i18n/locales.ts";
import type { Translate } from "./time.ts";

function rec(kind: string, msg_id: string, sender: string, content: unknown, seq: number): MessageRecord {
  return {
    id: 0, msg_id, conv_id: "group:g1", sender_id: sender, receiver_id: "g1",
    kind: kind as MessageRecord["kind"], content: JSON.stringify(content), ts: 0, seq, status: "delivered",
  };
}
const def = (id: string, seq: number, extra: Record<string, unknown> = {}) =>
  rec("todo", `m-${id}-${seq}`, "a", { todo_id: id, title: "写周报", assignees: ["a"], status: "todo", creator: "a", deleted: false, ...extra }, seq);

test("parseTodo：畸形载荷返回 null，不抛错", () => {
  const bad = (c: string, k = "todo"): MessageRecord =>
    ({ ...def("x", 1), kind: k as MessageRecord["kind"], content: c });
  assert.equal(parseTodo(bad("{")), null);
  assert.equal(parseTodo(bad("{}")), null);                       // 缺 todo_id
  assert.equal(parseTodo(bad('{"todo_id":""}')), null);
  assert.equal(parseTodo({ ...def("x", 1), kind: "text" }), null);
});

test("parseTodo：未知或缺失的状态回落「待办」（任务不会从列表里消失）", () => {
  const noStatus = parseTodo(rec("todo", "m1", "a", { todo_id: "t1", title: "x" }, 1));
  assert.equal(noStatus?.status, TODO_STATUS_DEFAULT);
  const junk = parseTodo(rec("todo", "m2", "a", { todo_id: "t2", status: "fly" }, 1));
  assert.equal(junk?.status, TODO_STATUS_DEFAULT, "脏状态按待办处理，不整条丢掉");
});

test("折叠：创建后可列出，墓碑（deleted）不列", () => {
  assert.equal(foldTodos([def("t1", 1)]).length, 1);
  assert.equal(foldTodos([def("t1", 1, { deleted: true })]).length, 0);
});

/** 创建时间来自**创建那条记录**（`kind === "todo"`）的 ts；后续更新不改写它。 */
test("createdAt：取创建记录的 ts，且不被后续 todo_update 改写", () => {
  const T0 = 1_700_000_000_000;
  const creation = { ...def("t1", 1, { title: "周报" }), ts: T0 };
  const update = {
    ...def("t1", 5, { title: "周报" }),
    ts: T0 + 5_000,
    kind: "todo_update" as MessageRecord["kind"],
  };
  const [t] = foldTodos([creation, update]);
  assert.equal(t.createdAt, T0, "创建时间 = 创建记录的 ts（不受更新影响）");
  // 顺序无关
  assert.equal(foldTodos([update, creation])[0].createdAt, T0);
  // 没有创建记录（历史脏数据）→ null，详情里不回显这一行
  const [u] = foldTodos([
    { ...def("t2", 2, { title: "x" }), kind: "todo_update" as MessageRecord["kind"] },
  ]);
  assert.equal(u.createdAt, null);
});

const trFrom = (dict: Record<string, string>): Translate => (key, params) => {
  const template = dict[key];
  if (!template) throw new Error(`词典缺 key：${key}`);
  return template.replace(/\{(\w+)\}/g, (_m, name) => String(params?.[name] ?? `{${name}}`));
};
const ROW_NOW = new Date(2026, 0, 1, 12, 0, 30).getTime();
const rowItem = (
  createdAt: number | null,
  doneAt: number | null = null,
  status: TodoItem["status"] = "todo",
) => ({ createdAt, doneAt, status });

test("todoRowTimeText：固定时钟覆盖刚创建/分钟/小时/昨天/跨年，中英只换文案不换数字形状", () => {
  const cases = [
    { name: "刚创建", at: ROW_NOW - 30_000, zh: "刚刚", en: "Just now", absolute: "2026-01-01 12:00" },
    { name: "分钟", at: ROW_NOW - 5 * 60_000, zh: "5 分钟前", en: "5m ago", absolute: "2026-01-01 11:55" },
    { name: "小时", at: ROW_NOW - 3 * 3_600_000, zh: "3 小时前", en: "3h ago", absolute: "2026-01-01 09:00" },
    { name: "昨天", at: new Date(2025, 11, 31, 9, 0, 30).getTime(), zh: "昨天", en: "Yesterday", absolute: "2025-12-31 09:00" },
    { name: "跨年", at: new Date(2025, 11, 30, 9, 0, 30).getTime(), zh: "2025-12-30", en: "2025-12-30", absolute: "2025-12-30 09:00" },
  ];
  for (const c of cases) {
    const zh = todoRowTimeText(rowItem(c.at), trFrom(zhCN), ROW_NOW);
    const en = todoRowTimeText(rowItem(c.at), trFrom(enUS), ROW_NOW);
    assert.equal(zh.created.relative, c.zh, `${c.name}：中文相对文案`);
    assert.equal(en.created.relative, c.en, `${c.name}：英文相对文案`);
    assert.equal(zh.created.absolute, c.absolute, `${c.name}：绝对时间`);
    assert.equal(en.created.absolute, c.absolute, `${c.name}：中英绝对时间必须同形`);
    assert.equal(zh.terminal, null);
    assert.equal(en.terminal, null);
  }
  const future = todoRowTimeText(rowItem(ROW_NOW + 60_000), trFrom(zhCN), ROW_NOW);
  assert.equal(future.created.relative, "刚刚", "跨端时钟略快不显示负分钟");
});

test("todoRowTimeText：完成/做不了显示终态时间，非终态残留 doneAt 不显示", () => {
  const doneAt = ROW_NOW - 2 * 3_600_000;
  for (const status of ["done", "impossible"] as const) {
    const text = todoRowTimeText(rowItem(ROW_NOW - 3_600_000, doneAt, status), trFrom(zhCN), ROW_NOW);
    assert.deepEqual(text.terminal, { absolute: "2026-01-01 10:00" }, `${status} 必须显示终态时间`);
  }
  assert.equal(todoRowTimeText(rowItem(ROW_NOW, doneAt, "doing"), trFrom(zhCN), ROW_NOW).terminal, null);
});

test("todoRowTimeText：旧数据 null 显示未知，非法时间戳不冒充有效时间", () => {
  for (const tr of [trFrom(zhCN), trFrom(enUS)]) {
    const text = todoRowTimeText(rowItem(null, null, "done"), tr, ROW_NOW);
    assert.equal(text.created.absolute, tr("todo.timeUnknown"));
    assert.equal(text.created.relative, "");
    assert.deepEqual(text.terminal, { absolute: tr("todo.timeUnknown") });
  }
  assert.equal(todoRowTimeText(rowItem(Number.NaN), trFrom(zhCN), ROW_NOW).created.absolute, "未知");
});

test("看板活动行接线：创建/终态时间走统一纯函数与 nowTick，不另起每行时钟", () => {
  const board = readFileSync(join(dirname(fileURLToPath(import.meta.url)), "..", "components", "GroupTasksBoard.vue"), "utf8");
  assert.match(board, /import \{ useNowMs \} from "@\/utils\/nowTick"/);
  assert.match(board, /const nowMs = useNowMs\(\)/);
  assert.match(board, /return todoRowTimeText\(x, t, nowMs\.value\)/);
  assert.match(board, /!isEffectivelyArchived\(x, nowMs\.value\)/);
  assert.match(board, /t\("todo\.rowCreated"\)[\s\S]*?rowTimeText\(x\)\.created\.absolute/);
  assert.match(board, /rowTimeText\(x\)\.created\.relative/);
  assert.match(board, /v-if="rowTimeText\(x\)\.terminal"[\s\S]*?t\("todo\.rowTerminal"\)/);
  assert.doesNotMatch(board, /setInterval\(/, "看板不能为每行另起定时器");
});

test("todoRowTimeText：还原清掉终态时间，再次完成显示新的权威时间", () => {
  const createdAt = new Date(2025, 11, 20, 9, 0).getTime();
  const firstDone = new Date(2025, 11, 21, 10, 0).getTime();
  const secondDone = new Date(2026, 0, 1, 10, 0).getTime();
  const created = { ...def("t1", 1), ts: createdAt };
  const update = (seq: number, status: TodoItem["status"], doneAt: number | null, ts: number) => ({
    ...def("t1", seq, { status, done_at: doneAt }),
    kind: "todo_update" as MessageRecord["kind"],
    ts,
  });
  const first = foldTodos([created, update(2, "done", firstDone, firstDone)])[0];
  assert.deepEqual(todoRowTimeText(first, trFrom(zhCN), ROW_NOW).terminal, { absolute: "2025-12-21 10:00" });

  const restored = foldTodos([created, update(2, "done", firstDone, firstDone), update(3, "todo", null, firstDone + 3_600_000)])[0];
  assert.equal(restored.doneAt, null);
  assert.equal(todoRowTimeText(restored, trFrom(zhCN), ROW_NOW).terminal, null, "还原后不能残留上一次完成时间");

  const again = foldTodos([
    created,
    update(2, "done", firstDone, firstDone),
    update(3, "todo", null, firstDone + 3_600_000),
    update(4, "done", secondDone, secondDone),
  ])[0];
  assert.equal(again.createdAt, createdAt, "再次完成不改写创建时间");
  assert.deepEqual(todoRowTimeText(again, trFrom(zhCN), ROW_NOW).terminal, { absolute: "2026-01-01 10:00" });
});

test("状态改动走同一条定义（LWW）：取版本最大的那一份", () => {
  const recs = [def("t1", 1), def("t1", 9, { status: "doing" })];
  assert.equal(foldTodos(recs)[0].status, "doing");
  // 到达顺序无关（离线两端各改一次，合并结果一致）
  assert.equal(foldTodos([def("t1", 9, { status: "doing" }), def("t1", 1)])[0].status, "doing");
});

/**
 * 改动事件走的是 **`todo_update`（Silent）**，创建走 `todo`（Card）——
 * 两种 kind 载荷同构、同属一条 LWW 序列，折叠必须一视同仁。
 *
 * 为什么要拆成两个 kind（只是通知口径，不是合并语义）：若改动也用 Card，
 * 用户每改一次状态，全群就多一条未读 + 一条通知。
 */
test("折叠同时接受 todo 与 todo_update（拆分只为通知口径）", () => {
  const created = def("t1", 1, { title: "旧", status: "todo" });
  const updated = { ...def("t1", 5, { title: "新", status: "doing" }), kind: "todo_update" as MessageRecord["kind"] };
  const [t] = foldTodos([created, updated]);
  assert.equal(t.title, "新", "改动的定义必须参与折叠");
  assert.equal(t.status, "doing");
  // 反向到达也一致
  assert.equal(foldTodos([updated, created])[0].status, "doing");
  assert.equal(foldTodos([updated, created]).length, 1, "两个 kind 是同一条任务，不是两条");
});

test("同 seq 时按 msg_id 取更大者（与 Rust 的 ORDER BY seq DESC, msg_id DESC 同规则）", () => {
  const a = def("t1", 5, { status: "doing" });
  const b = { ...def("t1", 5, { status: "done" }), msg_id: "zzz" };
  assert.equal(foldTodos([a, b])[0].status, "done");
  assert.equal(foldTodos([b, a])[0].status, "done", "换顺序结果必须一致");
});

test("改标题 / 换指派人 / 删除都是同一层的 LWW", () => {
  const recs = [
    def("t1", 1, { title: "旧", assignees: ["a"] }),
    def("t1", 5, { title: "新", assignees: ["alice", "bob"] }),
  ];
  const [t] = foldTodos(recs);
  assert.equal(t.title, "新");
  assert.deepEqual(t.assignees, ["alice", "bob"]);
  assert.equal(foldTodos([...recs, def("t1", 6, { deleted: true })]).length, 0, "删除是最高版本的墓碑");
});

test("排序：按创建版本从新到旧（此前按随机 todo_id 字符串，等于没排序）", () => {
  const out = foldTodos([def("t1", 1), def("t2", 7), def("t3", 3)]);
  assert.deepEqual(out.map((t) => t.number), [0, 0, 0], "没带号的用例不该被凭空发号");
  assert.deepEqual(out.map((t) => t.todoId), ["t2", "t3", "t1"]);
});

/**
 * 「线上**没带**这一格」与「就是这一格」在两版对端之间必须能区分开。
 *
 * 为什么这是真问题而不是洁癖：`4.31.14` 之前的 `TodoPayload` 里根本没有
 * `priority` / `category` / `number` 三个键，而 `serde(default)` 把"没带"读成默认值 ⇒
 * 混合版本群里**老对端改一次状态**，就把这三格抹平（类型回到「普通任务」、
 * 优先级回到「常规」、详情里那枚认领按钮消失、固定编号变成没号）。
 * mesh 没有服务器也没有强制升级 ⇒ 混合版本是常态。
 *
 * 规矩（与 Rust `commands::latest_todo_def` 同一条，两边各自实现、不许只改一边）：
 * ① 没带的键**沿用这条任务已知的值**；显式带的键照常覆盖（所以正常改动一点都不受影响）。
 * ② `number` 是创建那一刻定死的**绝对坐标** ⇒ 只认创建那一条显式带的号；
 *    创建早于 4.31.14、本身没带号时，才退到最新一份显式带的号。
 */
test("老对端的更新不许把优先级与类型抹回默认（没带 ≠ 就是这个默认值）", () => {
  const created = rec(
    "todo",
    "m-new",
    "a",
    {
      todo_id: "t1", title: "旧", assignees: ["a"], status: "todo", creator: "a", deleted: false,
      description: "", images: [], archived: false,
      priority: "high", category: "requirement", number: 7,
    },
    1,
  );
  // 老版本载荷：这三个键**根本不存在**（不是 null，也不是默认值）
  const legacy = rec(
    "todo_update",
    "m-old",
    "b",
    {
      todo_id: "t1", title: "旧", assignees: ["a", "b"], status: "done", creator: "a", deleted: false,
      description: "", images: [], archived: false, done_at: 100,
    },
    2,
  );
  const [t] = foldTodos([created, legacy]);
  assert.equal(t.status, "done", "老对端确实改得动状态");
  assert.deepEqual(t.assignees, ["a", "b"], "它显式带的键照常覆盖");
  assert.equal(t.priority, "high", "没带的这一格不许被抹成「常规」");
  assert.equal(t.category, "requirement", "没带的类型不许被抹成「普通任务」");
  assert.equal(t.number, 7, "编号不许因为一份旧载荷而变成没号");
});

test("关联时间：旧载荷没带不抹、显式 null/空串才清空、脏值算没说", () => {
  const created = rec(
    "todo",
    "m1",
    "a",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "todo", creator: "a", deleted: false,
      description: "", images: [], archived: false, related_on: "2026-11-04",
    },
    1,
  );
  // 老对端不认识这一格：键根本不存在 ⇒ 不许把已填的日期抹成空
  const legacy = rec(
    "todo_update",
    "m2",
    "b",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "doing", creator: "a", deleted: false,
      description: "", images: [], archived: false,
    },
    2,
  );
  const [kept] = foldTodos([created, legacy]);
  assert.equal(kept.relatedOn, "2026-11-04", "没带 `related_on` ≠ 清空");

  // 显式 null / 空串 = 明确清空
  const clearedNull = rec(
    "todo_update",
    "m3",
    "a",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "doing", creator: "a", deleted: false,
      description: "", images: [], archived: false, related_on: null,
    },
    3,
  );
  assert.equal(foldTodos([created, clearedNull])[0].relatedOn, null, "null ⇒ 清空");
  const clearedEmpty = rec(
    "todo_update",
    "m4",
    "a",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "doing", creator: "a", deleted: false,
      description: "", images: [], archived: false, related_on: "",
    },
    4,
  );
  assert.equal(foldTodos([created, clearedEmpty])[0].relatedOn, null, "空串 ⇒ 清空");

  // 读了不出来的脏值算"没说"，继续沿用上一份合法值（与 priority/category 同口径）
  const dirty = rec(
    "todo_update",
    "m5",
    "b",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "doing", creator: "a", deleted: false,
      description: "", images: [], archived: false, related_on: "2026-02-30",
    },
    5,
  );
  assert.equal(foldTodos([created, dirty])[0].relatedOn, "2026-11-04", "脏值不许抹掉已知日期");
});

/**
 * ADR-0026：主负责人 / 验收人 / 截止日 / 责任模型 / 事件也必须区分「没带」与「明确清空」。
 *
 * 这是老客户端兼容的第二道闸：旧结构体没有这些键，它改一次标题就会把它们整片抹掉。
 * 反例自证：删掉 `carryAbsentTodoFields` 里任意一行新字段，下面的沿用断言就会红。
 */
test("责任模型字段：旧载荷没带沿用、显式清空生效", () => {
  const created = rec(
    "todo",
    "m1",
    "a",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "doing", creator: "a", deleted: false,
      description: "", images: [], archived: false, model: "v2", owner_id: "a",
      reviewer_ids: ["b"], due_at: "2026-12-31",
      event: {
        event_type: "review_requested", note: "请验收",
        prev_owner_id: "a", prev_assignees: ["a"], prev_reviewer_ids: [],
      },
    },
    1,
  );
  // 老对端的一次编辑：这五格**键不存在**
  const legacy = rec(
    "todo_update",
    "m2",
    "b",
    {
      todo_id: "t1", title: "改过的标题", assignees: ["a"], status: "doing", creator: "a",
      deleted: false, description: "", images: [], archived: false,
    },
    2,
  );
  const [kept] = foldTodos([created, legacy]);
  assert.equal(kept.ownerId, "a", "没带 owner ⇒ 沿用");
  assert.deepEqual(kept.reviewerIds, ["b"], "没带 reviewer ⇒ 沿用");
  assert.equal(kept.dueAt, "2026-12-31", "没带 due ⇒ 沿用");
  assert.equal(kept.model, "v2", "没带 model ⇒ 沿用（否则旧端编辑一次就退回旧版）");
  assert.equal(kept.event?.type, "review_requested", "没带 event ⇒ 沿用上一条动作上下文");
  assert.equal(kept.event?.note, "请验收");

  // 显式 null / 空数组 = 明确清空；脏日期算没说（沿用）
  const cleared = rec(
    "todo_update",
    "m3",
    "a",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "doing", creator: "a", deleted: false,
      description: "", images: [], archived: false,
      owner_id: null, reviewer_ids: [], due_at: null,
    },
    3,
  );
  const [clearedOut] = foldTodos([created, cleared]);
  assert.equal(clearedOut.ownerId, null, "显式 null ⇒ 清空主负责人");
  assert.deepEqual(clearedOut.reviewerIds, [], "显式 [] ⇒ 清空验收人");
  assert.equal(clearedOut.dueAt, null, "显式 null ⇒ 清空截止日");
  assert.equal(clearedOut.model, "v2", "model 没说 ⇒ 仍然沿用");

  const dirty = rec(
    "todo_update",
    "m4",
    "b",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "doing", creator: "a", deleted: false,
      description: "", images: [], archived: false, due_at: "2026-02-30",
    },
    4,
  );
  assert.equal(foldTodos([created, dirty])[0].dueAt, "2026-12-31", "脏日期不许抹掉已知截止日");
});

test("isTodoRelatedOn：只认真实存在的 YYYY-MM-DD 日历日", () => {
  for (const ok of ["2026-11-04", "2024-02-29", "2000-02-29", "2026-12-31", "2026-01-01"]) {
    assert.equal(isTodoRelatedOn(ok), true, `${ok} 应合法`);
  }
  for (const bad of [
    "", "2026-2-4", "2026/11/04", "2026-11-04 00:00", "2026-11-04T00:00:00Z",
    "2023-02-29", "2026-02-30", "2026-13-01", "2026-00-10", "2026-11-00", "0000-01-01",
    "abcd-ef-gh", null, undefined, 20261104,
  ]) {
    assert.equal(isTodoRelatedOn(bad), false, `${String(bad)} 应不合法`);
  }
});

test("显式带的值仍然覆盖 —— 沿用只针对没带的那几格", () => {
  const created = rec(
    "todo",
    "m1",
    "a",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "todo", creator: "a", deleted: false,
      description: "", images: [], archived: false, priority: "normal", category: "task", number: 3,
    },
    1,
  );
  const explicit = rec(
    "todo_update",
    "m2",
    "a",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "doing", creator: "a", deleted: false,
      description: "", images: [], archived: false, priority: "high", category: "bug",
    },
    2,
  );
  const [t] = foldTodos([created, explicit]);
  assert.equal(t.priority, "high", "新版本用户显式改优先级必须生效");
  assert.equal(t.category, "bug");
  assert.equal(t.status, "doing");
  assert.equal(t.number, 3, "这份更新没带号 ⇒ 用创建那一条的号");

  // 另一面：present 但本端读不出合法值（未来新增的档位）也算"没说这一格"⇒ 沿用已知值，
  // 而不是每来一份新对端载荷就抖回默认值。
  const unknown = rec(
    "todo_update",
    "m3",
    "a",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "done", creator: "a", deleted: false,
      description: "", images: [], archived: false, priority: "later_version_tier", category: "bug",
    },
    3,
  );
  const [u] = foldTodos([created, explicit, unknown]);
  assert.equal(u.priority, "high", "认识不了的值不许把已知的优先级抹回默认");
  assert.equal(u.category, "bug", "认得了的那格照常生效");
  assert.equal(u.status, "done");
});

test("编号只认创建那一条；创建本身没号才退到最新一份带的号", () => {
  const createdWithNumber = rec(
    "todo",
    "m1",
    "a",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "todo", creator: "a", deleted: false,
      description: "", images: [], archived: false, number: 7,
    },
    1,
  );
  // 一份把号写成 0 的更新（老客户端从库里整份重建载荷时就会出现）
  const zeroing = rec(
    "todo_update",
    "m2",
    "a",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "done", creator: "a", deleted: false,
      description: "", images: [], archived: false, number: 0,
    },
    2,
  );
  assert.equal(foldTodos([createdWithNumber, zeroing])[0].number, 7, "创建有号 ⇒ 更新改不动它");

  const legacyCreated = rec(
    "todo",
    "m3",
    "a",
    { todo_id: "t9", title: "x", assignees: ["a"], status: "todo", creator: "a", deleted: false },
    1,
  );
  const newUpdate = rec(
    "todo_update",
    "m4",
    "a",
    {
      todo_id: "t9", title: "x", assignees: ["a"], status: "doing", creator: "a", deleted: false, number: 12,
    },
    2,
  );
  assert.equal(
    foldTodos([legacyCreated, newUpdate])[0].number,
    12,
    "创建早于 4.31.14（本身没号）⇒ 退到最新一份显式带的号，别让这条任务永远没号",
  );
  assert.equal(
    foldTodos([legacyCreated])[0].number,
    0,
    "两个来源都没有 ⇒ 保持 0（不许在读取时凭空发号，那是第二个事实来源）",
  );
});

test("没带类型的老载荷不许点亮认领按钮的判据（缺格沿用之后仍然读得到 requirement）", () => {
  const created = rec(
    "todo",
    "m1",
    "a",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "todo", creator: "a", deleted: false,
      category: "requirement",
    },
    1,
  );
  const legacy = rec(
    "todo_update",
    "m2",
    "b",
    { todo_id: "t1", title: "x", assignees: ["a"], status: "done", creator: "a", deleted: false },
    2,
  );
  const [t] = foldTodos([created, legacy]);
  assert.equal(t.category, "requirement", "抹平类型会连带让认领按钮消失，所以这一格单独钉一条");
});

/**
 * 跨语言契约：后端取"最新一条定义"那一步也必须区分**"没带这一格"**与**"就是这一格"**。
 *
 * 为什么这条必须有：`latest_todo_def` 是服务端**判权的唯一输入**（三条窄道逐字比对类型与优先级）。
 * 前端折出来沿用了、后端却拿 `serde(default)` 抹平后的值去比 ⇒ 同一句规矩两个家各说一份，
 * 而表现只是"某些人少了几个按钮"，界面上查不出根因（本仓反复栽过的那一形状）。
 *
 * 这条只钉"后端那几步还在不在"；后端的行为由 Rust 用例
 * `latest_todo_def_carries_fields_the_newest_payload_never_stated` 自己判。
 */
test("跨语言：后端也必须沿用没说的三格（与前端 carryAbsentTodoFields 同规矩）", () => {
  const here = dirname(fileURLToPath(import.meta.url));
  const src = readFileSync(join(here, "../../src-tauri/src/commands/group_files.rs"), "utf8");
  const problems = (text: string): string[] => {
    const out: string[] = [];
    for (const key of ["priority", "category", "number", "custom_icon"]) {
      if (!text.includes(`.get("${key}")`)) out.push(`没按"键在不在"读 ${key} ⇒ serde(default) 会把没带抹成默认值`);
      if (!text.includes(`carry_${key}`)) out.push(`没有把 ${key} 沿用下去的那一步`);
    }
    if (!text.includes("created_number")) out.push('没有"编号只认创建那一条"这一步');
    return out;
  };
  assert.deepEqual(problems(src), [], "后端这几步必须都还在（两个家要一起改，别只改前端）");
  // 阳性对照：各拿掉一步，判据都必须报出问题 —— 否则这条本身就是空转的
  assert.ok(problems(src.replace('.get("category")', '.get("?")')).length > 0, "拿掉读键那步必须报");
  assert.ok(problems(src.replaceAll("carry_priority", "xx")).length > 0, "拿掉沿用那步必须报");
  assert.ok(problems(src.replaceAll("created_number", "xx")).length > 0, "拿掉创建号优先那步必须报");
});


test("多个任务互不干扰；非任务消息被忽略", () => {
  const out = foldTodos([def("t1", 1), def("t2", 2)]);
  assert.equal(out.length, 2);
  const text: MessageRecord = { ...def("t3", 1), kind: "text", content: "hi" };
  assert.equal(foldTodos([text]).length, 0);
});

test("状态取值表：五态且缺省是待办（与 protocol.rs 的 TODO_STATUSES 对齐）", () => {
  assert.deepEqual([...TODO_STATUSES], ["todo", "doing", "overdue", "impossible", "done"]);
  assert.equal(TODO_STATUS_DEFAULT, "todo");
});

test("impossible 与 done 同属终态；终态之外的三态不是", () => {
  assert.equal(isTodoTerminalStatus("done"), true);
  assert.equal(isTodoTerminalStatus("impossible"), true);
  for (const s of ["todo", "doing", "overdue", "", "DONE", null]) {
    assert.equal(isTodoTerminalStatus(s), false, `${JSON.stringify(s)} 不是终态`);
  }
});

/**
 * 状态配色**只有一处口径**（用户 2026-09-17 视觉走查：同一个「延期」在看板里是橙、
 * 在成员面板里是红 —— 各抄一份必然漂移）。断言「延期」落在 warning 档且不得再用 danger，
 * 并断言三张表覆盖同一组状态（漏一个就会在界面上"没有样式"）。
 */
test("状态配色口径统一：延期用 warning，不得再出现 danger", () => {
  const maps = [
    ["TODO_STATUS_CLASS", TODO_STATUS_CLASS],
    ["TODO_STATUS_PILL", TODO_STATUS_PILL],
    ["TODO_STATUS_BAR", TODO_STATUS_BAR],
  ] as const;
  for (const [name, map] of maps) {
    assert.ok(map.overdue.includes("warning"), `${name}.overdue 必须是 warning 档，实际 ${map.overdue}`);
    assert.ok(!map.overdue.includes("danger"), `${name}.overdue 不得用 danger（延期是待关注，不是错误）`);
    assert.deepEqual(
      Object.keys(map).sort(),
      [...TODO_STATUSES].sort(),
      `${name} 的状态集合必须与 TODO_STATUSES 一致`,
    );
  }
});

/**
 * 列表色条必须**只引用 token**（用户 2026-09-24 #37 的配色要求"美观合适"，
 * 而这条是它能同时成立在深色模式下的唯一方式）：写死 `#xxxxxx` 的话，
 * 浅色下好看的那支色在深色下会糊进面板底。
 */
test("状态色条只用 token，不写死色值", () => {
  for (const [status, cls] of Object.entries(TODO_STATUS_BAR)) {
    assert.match(cls, /^bg-\[var\(--gosslan-[a-z0-9-]+\)\]$/, `${status} 的色条必须是单个 token 背景`);
  }
});

/**
 * 授权矩阵 —— **必须与 Rust `commands::may_update_todo` 的用例表逐项一致**。
 * 后端是权威（真正的拦截在命令层），这份是界面显示用的镜像；两边都各自有一条用例表，
 * 改口径时两处一起改（`src-tauri/src/commands.rs` 的 `todo_update_permission_matrix`）。
 */
test("授权矩阵：创建者与群主全权 / 被指派人不能改结构 / 无关成员什么都不行", () => {
  const item = { creator: "alice", assignees: ["bob", "carol"] };
  // 创建者：改状态、改结构都行
  assert.ok(canUpdateTodo(item, "alice", "owner", false));
  assert.ok(canUpdateTodo(item, "alice", "owner", true));
  // 被指派人：能改状态，不能改结构（标题 / 删除）
  assert.ok(canUpdateTodo(item, "bob", "owner", false));
  assert.equal(canUpdateTodo(item, "bob", "owner", true), false, "被指派人不得改标题 / 删除");
  // 群主：**改什么都行**（用户 2026-09-20「群主不能编辑群任务」）
  assert.ok(canUpdateTodo(item, "owner", "owner", true));
  assert.ok(canUpdateTodo(item, "owner", "owner", false));
  // 无关成员：什么都不行
  assert.equal(canUpdateTodo(item, "dave", "owner", false), false);
  assert.equal(canUpdateTodo(item, "dave", "owner", true), false);
});

test("管理员档：与群主同权改任务，无关成员仍被拒（管理员 feature）", () => {
  const item = { creator: "alice", assignees: ["bob"] };
  const admins = ["admin"];
  // 管理员：改状态、改结构都行（与群主同权）。
  assert.ok(canUpdateTodo(item, "admin", "owner", false, admins));
  assert.ok(canUpdateTodo(item, "admin", "owner", true, admins));
  assert.ok(canEditAssignees(item, "admin", "owner", admins));
  assert.ok(canArchiveOrReopenTodo(item, "admin", "owner", ["alice", "bob"], admins));
  // 管理员档没有外溢：不在名单里的 dave 仍然什么都不行。
  assert.equal(canUpdateTodo(item, "dave", "owner", true, admins), false);
  assert.equal(canEditAssignees(item, "dave", "owner", admins), false);
  // 不传管理员名单（旧调用）⇒ 退回群主-only，admin 不再是管理者。
  assert.equal(canUpdateTodo(item, "admin", "owner", true), false);
});

/**
 * 成员窄档（用户 2026-09-24 #37 + 同日追加：「归档和被归档的数据还原，任何人都可以操作，
 * 其他权限不变」）—— **必须与 Rust `commands::may_change_todo` 的用例表逐项一致**
 * （`todo_member_lanes_are_narrow_and_member_only`）。
 *
 * 界面按这份决定"给不给按钮"，真正的拦截在命令层；两边都收口意味着：
 * 无关成员 **只**多得到归档与还原这两个动作，改状态 / 改标题 / 删除仍然一律被拒
 * —— 所以这里同时断言"放宽没有外溢"。
 */
test("成员窄档：归档与还原对全体群成员开放，改状态/改结构仍然不行", () => {
  const item = { creator: "alice", assignees: ["bob"] };
  const members = ["alice", "bob", "carol", "dave"];
  // 无关成员 dave：归档/还原可以（就是这条放宽），改状态/改结构仍然不行。
  assert.ok(canArchiveOrReopenTodo(item, "dave", "owner", members));
  assert.equal(canUpdateTodo(item, "dave", "owner", false), false, "放宽不得外溢到改状态");
  assert.equal(canUpdateTodo(item, "dave", "owner", true), false, "放宽不得外溢到改结构");
  // 不是本群成员的第三人：连归档都不给。
  assert.equal(
    canArchiveOrReopenTodo(item, "erin", "owner", members),
    false,
    "归档/还原是群内动作，不给外人",
  );
  // 群主与被指派人本来就在前两档里（放宽与它们不冲突）。
  assert.ok(canArchiveOrReopenTodo(item, "owner", "owner", members));
  assert.ok(canArchiveOrReopenTodo(item, "bob", "owner", members));
  // device_id 还没拿到的那一帧（启动早期）不得误判成"是成员"。
  assert.equal(canArchiveOrReopenTodo(item, "", "owner", members), false, "空 actor 不算群成员");
});

/**
 * 新字段解析（2026-09-17 优化）：描述 / 图片 / 归档 / 完成时间。
 * 旧载荷（没有这些字段）必须仍能解析 —— 缺省为空串 / 空数组 / 未归档 / null。
 */
test("parseTodo：旧载荷缺新字段时回落安全默认值", () => {
  const [t] = foldTodos([def("t1", 1)]);
  assert.equal(t.description, "");
  assert.deepEqual(t.images, []);
  assert.equal(t.archived, false);
  assert.equal(t.relatedOn, null, "旧载荷没有 related_on ⇒ 读成 null，不是报错");
  assert.deepEqual(t.tags, [], "旧载荷没有 tags ⇒ 读成空数组，不是报错");
  assert.equal(t.doneAt, null);
});

/**
 * 标签的**兼容携带**（用户 2026-11-05 第 5 条）：老版本对端重建载荷时不认识 `tags`，
 * 不能因为"键不存在"就把已挂标签抹光；显式空数组才是清空。
 */
test("foldTodos：缺 tags 键沿用、空数组清空（老版本兼容）", () => {
  const created = rec(
    "todo",
    "m1",
    "a",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "todo", creator: "a", deleted: false,
      description: "", images: [], archived: false, tags: ["bug", "登录"],
    },
    1,
  );
  const legacy = rec(
    "todo_update",
    "m2",
    "b",
    {
      todo_id: "t1", title: "x", assignees: ["a"], status: "doing", creator: "a", deleted: false,
      description: "", images: [], archived: false,
    },
    2,
  );
  assert.deepEqual(
    foldTodos([created, legacy])[0].tags,
    ["bug", "登录"],
    "没带 `tags` ≠ 清空（反例：删掉 carryAbsentTodoFields 里的 tags 这一行，这条就红）",
  );

  const cleared = rec(
    "todo_update",
    "m3",
    "a",
    { todo_id: "t1", title: "x", assignees: ["a"], status: "doing", creator: "a", deleted: false, description: "", images: [], archived: false, tags: [] },
    3,
  );
  assert.deepEqual(foldTodos([created, cleared])[0].tags, [], "显式空数组 = 明确清空");
});

/**
 * **反例自证 2（前端侧）**：同一个标签重复挂到同一任务，必须被归一化去重。
 * 删掉 `normalizeTodoTags` 里的 `out.some(...)` 这一行，下面的 deepEqual 立即红。
 *
 * **反例自证 3（大小写）**：`["Bug", "bug", "BUG"]` 必须只留首次写法 `Bug`。
 * 把大小写判等（`toLowerCase()`）去掉，会归成三枚，第二条断言立即红。
 */
test("normalizeTodoTags：去空白 / 去重 / 超长与超量截断", () => {
  assert.deepEqual(
    normalizeTodoTags([" bug ", "bug", "UI", "", "bug"]),
    ["bug", "UI"],
    "重复标签必须只留第一次出现的那枚",
  );
  assert.deepEqual(
    normalizeTodoTags(["Bug", "bug", "BUG"]),
    ["Bug"],
    "大小写不敏感去重：保留首次出现的写法（去掉 toLowerCase 判等这条立刻红）",
  );
  assert.deepEqual(normalizeTodoTags(["a".repeat(TODO_TAG_MAX_LEN + 1), "ok"]), ["ok"], "超长标签被丢掉");
  const many = Array.from({ length: TODO_MAX_TAGS + 3 }, (_, i) => `t${i}`);
  assert.equal(normalizeTodoTags(many).length, TODO_MAX_TAGS, "超过条数上限只留前 N 个");
});

test("parseTodo：新字段（描述 / 图片 / 归档 / done_at）被读取", () => {
  const img = { id: "sha1", name: "a.png", size: 10, sha256: "sha1", subtype: "png" };
  const recs = [
    def("t1", 1, { description: "第一行\n第二行", images: [img], archived: true, done_at: 1700000000000, related_on: "2026-11-04", tags: ["bug"] }),
  ];
  const [t] = foldTodos(recs);
  assert.equal(t.description, "第一行\n第二行");
  assert.deepEqual(t.images, [img]);
  assert.equal(t.archived, true);
  assert.equal(t.relatedOn, "2026-11-04");
  assert.deepEqual(t.tags, ["bug"]);
  assert.equal(t.doneAt, 1700000000000);
});

test("parseTodo：畸形图片项被过滤（没有 sha256 的丢掉）", () => {
  const recs = [def("t1", 1, { images: [{ name: "无指纹" }, { sha256: "ok" }, "junk"] })];
  const [t] = foldTodos(recs);
  assert.equal(t.images.length, 1);
  assert.equal(t.images[0].sha256, "ok");
});

/**
 * 归档口径：显式 archived 立即归档；完成（done）后超过 7 天才自动归档；
 * 未完成的旧任务永不自动归档（没有截止时间，不做"过期即归档"）。
 */
test("isEffectivelyArchived：显式归档 / 完成满 7 天自动归档 / 未完成不归档", () => {
  const DAY = 86400000;
  const now = 1_800_000_000_000;
  // 显式归档：不论状态、不论时间
  assert.equal(isEffectivelyArchived({ status: "doing", archived: true, doneAt: null }, now), true);
  // 完成但未满 7 天：不归档
  assert.equal(
    isEffectivelyArchived({ status: "done", archived: false, doneAt: now - 6 * DAY }, now),
    false,
  );
  // 完成满 7 天：自动归档
  assert.equal(
    isEffectivelyArchived(
      { status: "done", archived: false, doneAt: now - TODO_AUTO_ARCHIVE_DAYS * DAY },
      now,
    ),
    true,
  );
  // 未完成即使 doneAt 是很久以前也不归档（防御脏数据）
  assert.equal(isEffectivelyArchived({ status: "todo", archived: false, doneAt: now - 99 * DAY }, now), false);
  // 完成但没有 doneAt（旧载荷）：不自动归档，需要显式 archived
  assert.equal(isEffectivelyArchived({ status: "done", archived: false, doneAt: null }, now), false);
});

/**
 * 行内那句「X 天后自动归档」的天数（用户 2026-11-04 #5）。
 *
 * 判据与 `isEffectivelyArchived` 必须同源：同一时刻"还剩几天"与"是否已归档"不能打架，
 * 否则文案会说「1 天后」而它其实已经不在活动列表里。所以这里直接拿同一个边界
 * （`TODO_AUTO_ARCHIVE_DAYS`）两侧各测一档。
 */
test("autoArchiveDaysLeft：按常量现算剩余天数，已归档/非终态/无完成时间都不显示", () => {
  const DAY = 86400000;
  const now = 1_800_000_000_000;
  // 刚完成：整档天数
  assert.equal(
    autoArchiveDaysLeft({ status: "done", archived: false, doneAt: now }, now),
    TODO_AUTO_ARCHIVE_DAYS,
  );
  // 差 1 天到归档：剩 1 天
  assert.equal(
    autoArchiveDaysLeft(
      { status: "impossible", archived: false, doneAt: now - (TODO_AUTO_ARCHIVE_DAYS - 1) * DAY },
      now,
    ),
    1,
  );
  // 不足一天：按 1 天算（不显示 0）
  assert.equal(
    autoArchiveDaysLeft(
      { status: "done", archived: false, doneAt: now - (TODO_AUTO_ARCHIVE_DAYS * DAY - 3_600_000) },
      now,
    ),
    1,
  );
  // 到点即归档：边界那一侧与 `isEffectivelyArchived` 必须一致（前者 null、后者 true）
  const edge = { status: "done" as const, archived: false, doneAt: now - TODO_AUTO_ARCHIVE_DAYS * DAY };
  assert.equal(autoArchiveDaysLeft(edge, now), null);
  assert.equal(isEffectivelyArchived(edge, now), true);
  // 显式归档 / 非终态 / 没有权威完成时间：都不显示
  assert.equal(autoArchiveDaysLeft({ status: "done", archived: true, doneAt: now }, now), null);
  assert.equal(autoArchiveDaysLeft({ status: "doing", archived: false, doneAt: now }, now), null);
  assert.equal(autoArchiveDaysLeft({ status: "done", archived: false, doneAt: null }, now), null);
});

/**
 * 改指派人口径（用户 2026-09-17）：创建者 / 群主 / 当前被指派人 都能改指派人；
 * 无关成员不行。与后端 `may_update_todo` 的 `edits_assignees` 分支一致。
 */
test("canEditAssignees：创建者 / 群主 / 被指派人可改，他人不可", () => {
  const item = { creator: "alice", assignees: ["bob"] };
  assert.ok(canEditAssignees(item, "alice", "owner"));
  assert.ok(canEditAssignees(item, "owner", "owner"));
  assert.ok(canEditAssignees(item, "bob", "owner"));
  assert.equal(canEditAssignees(item, "dave", "owner"), false);
});

/** 显式 @ 指派 = 被 @：按 device id 精确匹配，昵称不参与。 */
test("todoMentionsMe：命中/未命中指派人；非任务消息永不为真", () => {
  const t = def("t1", 1, { assignees: ["bob", "carol"] });
  assert.equal(todoMentionsMe(t, "bob"), true);
  assert.equal(todoMentionsMe(t, "alice"), false);
  assert.equal(todoMentionsMe(t, ""), false, "没有本机 id 时不为真");
  // `todo_update` 同构，也要能识别（改指派人把我加进去 = 点名我）
  const upd = { ...t, kind: "todo_update" as MessageRecord["kind"] };
  assert.equal(todoMentionsMe(upd, "carol"), true);
  const text: MessageRecord = { ...t, kind: "text", content: "@bob hi" };
  assert.equal(todoMentionsMe(text, "bob"), false, "文本消息不走任务提及");
});

/**
 * 「我创建的任务被完成」判定（用户 2026-09-17：任务完成要给创建人提示）。
 * 只认终态（完成/做不了）、`creator==我`、未删除；其余一律 null（不打扰）。
 */
test("todoTerminalForCreator：完成与做不了都提示创建人", () => {
  const impossible = { ...def("t1", 5, { status: "impossible", creator: "me" }), kind: "todo_update" as MessageRecord["kind"] };
  const done = { ...def("t2", 5, { status: "done", creator: "me" }), kind: "todo_update" as MessageRecord["kind"] };
  assert.deepEqual(todoTerminalForCreator(impossible, "me"), { status: "impossible", title: "写周报" });
  assert.deepEqual(todoTerminalForCreator(done, "me"), { status: "done", title: "写周报" });
  assert.equal(todoTerminalForCreator(done, ""), null, "没有本机 id → 不提示");
  assert.equal(todoTerminalForCreator(def("t3", 1, { status: "done", creator: "me" }), "me"), null, "创建消息不算终态事件");
  // 已终态任务的普通编辑会沿用上一条“进入终态”事件（action_id 被后端清掉）：
  // 不能再把它当一次新的完成通知（2026-12-15 流程审计）。
  const carriedCompleted = {
    ...def("t4", 5, {
      status: "done",
      creator: "me",
      event: { event_type: "completed", note: "", prev_owner_id: "a", prev_assignees: [], prev_reviewer_ids: [] },
    }),
    kind: "todo_update" as MessageRecord["kind"],
  };
  assert.equal(todoTerminalForCreator(carriedCompleted, "me"), null, "沿用终态事件的普通编辑不重复提示");
  // 老端完成不走 event：若它带着上一条非终态事件（如 review_requested）把状态改成终态，
  // 仍应作为一次真正的终态迁移提示创建人。
  const legacyCompletion = {
    ...def("t5", 6, {
      status: "done",
      creator: "me",
      event: { event_type: "review_requested", note: "", prev_owner_id: "a", prev_assignees: [], prev_reviewer_ids: [] },
    }),
    kind: "todo_update" as MessageRecord["kind"],
  };
  assert.deepEqual(todoTerminalForCreator(legacyCompletion, "me"), { status: "done", title: "写周报" });
});

/**
 * 群任务**建卡**的通知闸门（用户 2026-11-02 拍板：只打扰「创建人 + 被指派人」）。
 *
 * 过去的形状是：`todo` 属 Card 类 ⇒ `countsTowardUnread` 放行 ⇒ 群里任何人建一条任务，
 * **全群每个人**都弹一条系统通知，唯一过滤只有"这条不是我自己发的"。
 *
 * 三条"照旧为真"的兜底是**故意**的：本判据只管建卡，认不出来的东西一律放行 ——
 * 宁可多打扰一条，也不静默吞掉内容（与 `kindClass` 对未知 kind 回落 bubble 同向）。
 * 少了这三条反控，"顺手把所有通知都拦掉"这种写法也会绿。
 */
test("todoCardConcernsMe：建卡只放行创建人与被指派人；其余情形照旧通知", () => {
  assert.equal(
    todoCardConcernsMe(def("t1", 1, { creator: "me", assignees: ["bob"] }), "me"),
    true,
    "创建人该被通知",
  );
  assert.equal(
    todoCardConcernsMe(def("t2", 1, { creator: "boss", assignees: ["me"] }), "me"),
    true,
    "被指派人该被通知（派活给我就该知道）",
  );
  assert.equal(
    todoCardConcernsMe(def("t3", 1, { creator: "boss", assignees: ["bob"] }), "me"),
    false,
    "别人建、也没派给我 ⇒ 不该弹通知（这一条就是过去那个全群打扰的回归）",
  );
  // 反控一：非建卡不归本判据管
  const upd = {
    ...def("t4", 1, { creator: "boss", assignees: ["bob"] }),
    kind: "todo_update" as MessageRecord["kind"],
  };
  assert.equal(todoCardConcernsMe(upd, "me"), true, "todo_update 仍由「终态提示创建人」那一格决定");
  // 反控二：普通消息永不被这一格拦掉
  const text: MessageRecord = { ...def("t5", 1), kind: "text", content: "hi" };
  assert.equal(todoCardConcernsMe(text, "me"), true, "普通消息不该被任务判据拦");
  // 反控三：畸形载荷 / 启动早期没有本机 id ⇒ 照旧
  assert.equal(todoCardConcernsMe({ ...def("t6", 1), content: "{" }, "me"), true, "读不出载荷时不许静默吞掉通知");
  assert.equal(
    todoCardConcernsMe(def("t7", 1, { creator: "boss", assignees: ["bob"] }), ""),
    true,
    "本机 id 还没就绪时照旧通知（宁可多一条）",
  );
});

// ---------------- 与我相关的未完成任务（蓝色徽标的唯一判据，用户 2026-09-26） ----------------
// 口径原话："除了完成和归档的其他数据都统计成一个蓝色的数值" ⇒ 排除的只有**完成**与**归档**两态，
// 其余状态（待办/进行中/延期）都要算进来。判据只写这一份，会话列表与任务图标共用。

const todoFixture = (
  over: Partial<TodoItem> & Pick<TodoItem, "todoId">,
): TodoItem =>
  makeTodo({
    title: "",
    assignees: [],
    status: TODO_STATUS_DEFAULT,
    creator: "other",
    priority: TODO_PRIORITY_DEFAULT,
    category: TODO_CATEGORY_DEFAULT,
    number: 0,
    ownerId: null,
    model: "",
    createdAt: null,
    ...over,
  });

test("徽标只数「与我相关且还活着」：完成与归档都排掉，待办/进行中/延期都算", () => {
  const items: TodoItem[] = [
    todoFixture({ todoId: "a", assignees: ["me"] }),
    todoFixture({ todoId: "b", assignees: ["me"], status: "doing" }),
    todoFixture({ todoId: "c", assignees: ["me"], status: "overdue" }),
    todoFixture({ todoId: "d", assignees: ["me"], status: "done" }), // 完成 → 不计
    todoFixture({ todoId: "e", assignees: ["me"], archived: true }), // 手动归档 → 不计
    todoFixture({ todoId: "f", creator: "me" }), // 我创建的 → 算相关
    todoFixture({ todoId: "g", assignees: ["x"], creator: "x" }), // 与我无关 → 不计
    // 责任模型（ADR-0026）：主负责人/验收人也算“与我相关的未完成”
    todoFixture({ todoId: "h", assignees: ["x"], creator: "x", ownerId: "me", model: "v2" }),
    todoFixture({ todoId: "i", assignees: ["x"], creator: "x", reviewerIds: ["me"], model: "v2" }),
  ];
  assert.deepEqual(
    openTodosForMe(items, "me").map((t) => t.todoId),
    ["a", "b", "c", "f", "h", "i"],
  );
});

test("管理员能处理的阻塞任务也进会话徽标（与「我的任务」待决策桶同口径）", () => {
  const blocked = todoFixture({
    todoId: "blocked",
    assignees: ["x"],
    creator: "x",
    ownerId: "y",
    model: "v2",
    event: {
      actionId: "act-1",
      type: "blocked",
      note: "等决定",
      prevOwnerId: "y",
      prevAssignees: ["x"],
      prevReviewerIds: [],
    },
  });
  assert.deepEqual(openTodosForMe([blocked], "admin"), [], "未声明管理员身份时不算");
  assert.deepEqual(
    openTodosForMe([blocked], "admin", Date.now(), { adminCanDecide: true }).map((t) => t.todoId),
    ["blocked"],
  );
});

test("归档优先于状态：未完成但已归档的任务也不进徽标（用户说的「除了归档」）", () => {
  const items = [todoFixture({ todoId: "z", assignees: ["me"], status: "doing", archived: true })];
  assert.deepEqual(openTodosForMe(items, "me"), []);
});

test("本机 id 还没拿到时返回空 —— 身份未就绪不许点亮一个假数字", () => {
  const items = [todoFixture({ todoId: "a", assignees: [""], creator: "" })];
  assert.deepEqual(openTodosForMe(items, ""), []);
});

test("做不了（impossible）是终态：与完成一样不进徽标、可归档/自动归档", () => {
  const DAY = 86400000;
  const now = 1_800_000_000_000;
  // 不计入未完成徽标（即使指派给我 / 我是创建人）
  assert.deepEqual(
    openTodosForMe(
      [
        todoFixture({ todoId: "a", assignees: ["me"], status: "impossible" }),
        todoFixture({ todoId: "b", creator: "me", status: "impossible" }),
      ],
      "me",
    ),
    [],
  );
  // 显式归档 / 满 7 天自动归档，与完成同口径
  assert.equal(isEffectivelyArchived({ status: "impossible", archived: true, doneAt: null }, now), true);
  assert.equal(
    isEffectivelyArchived({ status: "impossible", archived: false, doneAt: now - 6 * DAY }, now),
    false,
  );
  assert.equal(
    isEffectivelyArchived(
      { status: "impossible", archived: false, doneAt: now - TODO_AUTO_ARCHIVE_DAYS * DAY },
      now,
    ),
    true,
  );
});

test("自定义类型：载荷字段被折叠读取，老对端没说这一格时沿用不抹掉", () => {
  const create = rec("todo", "m1", "a", {
    todo_id: "t1", title: "定制流程", assignees: ["a"], creator: "a",
    status: "todo", category: "custom", custom_category: "复盘会", number: 7,
  }, 1);
  const folded1 = foldTodos([create]);
  assert.equal(folded1[0].category, "custom");
  assert.equal(folded1[0].customCategory, "复盘会");
  assert.deepEqual(todoCategoryName(folded1[0]), { key: "", text: "复盘会" });
  // 老对端改了一次状态：载荷不带 category/custom_category（absent）⇒ 类型与名字都沿用
  const oldPeerUpdate = rec("todo_update", "m2", "a", {
    todo_id: "t1", title: "定制流程", assignees: ["a"], creator: "a",
    status: "doing",
  }, 2);
  const folded2 = foldTodos([create, oldPeerUpdate]);
  assert.equal(folded2[0].category, "custom", "没说类型 ⇒ 沿用 custom，不许回落任务");
  assert.equal(folded2[0].customCategory, "复盘会", "自定义名随类型一起沿用");
  // 显式切回内置档：名字读不到也无所谓（服务端会清空），显示走枚举文案
  const back = rec("todo_update", "m3", "a", {
    todo_id: "t1", title: "定制流程", assignees: ["a"], creator: "a",
    status: "doing", category: "task", custom_category: "", number: 7,
  }, 3);
  const folded3 = foldTodos([create, oldPeerUpdate, back]);
  assert.equal(folded3[0].category, "task");
  assert.deepEqual(todoCategoryName(folded3[0]), { key: "todo.category.task", text: null });
});

test("buildTodoHistory：创建/改状态/归档/还原/删除/指派进出按时间还原，且只含这一条任务", () => {
  const upd = (seq: number, sender: string, extra: Record<string, unknown>, kind = "todo_update"): MessageRecord =>
    rec(kind, `mu${seq}`, sender, {
      todo_id: "t1", title: "写周报", assignees: ["a"], creator: "a",
      status: "todo", ...extra,
    }, seq);
  const other = upd(9, "a", { todo_id: "t2", status: "done" });
  // 每帧显式带上当前状态：只改一个字段时其余字段必须与上一帧相同，否则就不是单字段变更。
  const records = [
    upd(1, "a", {}, "todo"),
    upd(2, "b", { status: "doing" }),
    upd(3, "a", { status: "doing", priority: "high" }),
    upd(4, "a", { status: "doing", priority: "high", assignees: ["a", "c"] }),
    upd(5, "c", { status: "doing", priority: "high", assignees: ["a"] }),
    upd(6, "b", { status: "impossible", priority: "high", assignees: ["a"] }),
    upd(7, "b", { status: "impossible", priority: "high", assignees: ["a"], archived: true }),
    upd(8, "a", { status: "todo", priority: "high", assignees: ["a"], archived: false }),
    upd(10, "a", { status: "todo", priority: "high", assignees: ["a"], deleted: true }),
    other,
  ];
  const h = buildTodoHistory("t1", records);
  const kinds = h.map((e) => e.changes.map((c) => c.kind));
  assert.deepEqual(kinds, [
    ["created"],
    ["status"],
    ["priority"],
    ["assignees_add"],
    ["assignees_remove"],
    ["status"], // todo → impossible（普通状态变更，不是还原）
    ["archived"],
    ["restored"], // 终态 → 待办
    ["deleted"],
  ]);
  // 操作人按事件 sender_id 记录（全员操作都看得到，不只创建人）
  assert.equal(h[1].actor, "b");
  assert.equal(h[3].changes[0].ids?.[0], "c");
  // 指派进出与状态参数
  assert.equal(h[1].changes[0].to, "doing");
  assert.equal(h[5].changes[0].to, "impossible");
  // 别的任务的事件不混进来
  assert.equal(buildTodoHistory("t1", [other]).length, 0);
  assert.equal(buildTodoHistory("t2", [other])[0].changes[0].kind, "created");
});

test("buildTodoHistory：乱序输入按 (seq,msg_id) 排，图片-only 更新不产生噪声条目", () => {
  const mk = (seq: number, msgId: string, extra: Record<string, unknown>, kind = "todo_update"): MessageRecord =>
    rec(kind, msgId, "a", {
      todo_id: "t1", title: "x", assignees: ["a"], creator: "a", status: "todo", ...extra,
    }, seq);
  const records = [
    mk(3, "m3", { status: "done" }),
    mk(1, "m1", {}, "todo"),
    mk(2, "m2", { images: [{ sha256: "img1" }] }),
  ];
  const h = buildTodoHistory("t1", records);
  assert.deepEqual(h.map((e) => e.changes[0].kind), ["created", "status"]);
});

test("buildTodoHistory：责任模型变更（负责人/验收人/截止/事件）也要进流水", () => {
  const event = (type: string, note = "") => ({
    event_type: type,
    note,
    prev_owner_id: null,
    prev_assignees: [],
    prev_reviewer_ids: [],
  });
  const mk = (seq: number, extra: Record<string, unknown>, kind = "todo_update"): MessageRecord =>
    rec(kind, `mh${seq}`, "a", {
      todo_id: "t1", title: "x", assignees: ["a"], creator: "a", status: "doing",
      model: "v2", owner_id: "a", reviewer_ids: ["b"], due_at: "2026-12-31",
      event: event("review_requested"),
      ...extra,
    }, seq);
  const records = [
    mk(1, {}, "todo"),
    mk(2, {
      owner_id: "c",
      reviewer_ids: ["d"],
      due_at: "2027-01-01",
      event: event("review_approved", "验收通过"),
    }),
  ];
  const h = buildTodoHistory("t1", records);
  assert.deepEqual(
    h[1].changes.map((c) => c.kind),
    ["owner", "reviewers_add", "reviewers_remove", "due", "event"],
  );
  const owner = h[1].changes.find((c) => c.kind === "owner");
  assert.deepEqual({ from: owner?.from, to: owner?.to }, { from: "a", to: "c" });
  const due = h[1].changes.find((c) => c.kind === "due");
  assert.deepEqual({ from: due?.from, to: due?.to }, { from: "2026-12-31", to: "2027-01-01" });
  const ev = h[1].changes.find((c) => c.kind === "event");
  assert.deepEqual({ from: ev?.from, to: ev?.to, note: ev?.note }, {
    from: "review_requested",
    to: "review_approved",
    note: "验收通过",
  });
});

test("buildTodoHistory：旧端整份重建缺新字段时沿用，不伪造责任变更", () => {
  const created = rec("todo", "mh-old-1", "a", {
    todo_id: "t1", title: "旧", assignees: ["a"], creator: "a", status: "doing",
    model: "v2", owner_id: "a", reviewer_ids: ["b"], due_at: "2026-12-31",
    event: {
      action_id: "act-1", event_type: "review_requested", note: "",
      prev_owner_id: "a", prev_assignees: [], prev_reviewer_ids: [],
    },
  }, 1);
  // 旧客户端：只改标题，新字段整片键缺失
  const legacy = rec("todo_update", "mh-old-2", "b", {
    todo_id: "t1", title: "改过的标题", assignees: ["a"], creator: "a", status: "doing",
    deleted: false, description: "", images: [], archived: false,
  }, 2);
  const h = buildTodoHistory("t1", [created, legacy]);
  assert.deepEqual(
    h[1].changes.map((c) => c.kind),
    ["title"],
    "旧端一次编辑只该产生 title；缺格沿用后不得冒出负责人/验收人/截止/事件变更",
  );
});


// ---------------- 看板取数的那一份源（#154-9） ----------------
//
// 修掉的缺陷：徽标走后端全表读（`getGroupTodoMessages`），而看板 / 任务面板 / 成员面板折的是
// `chat.messages[convId]` —— 那份消息缓存有**两道**上界（`PAGE_SIZE × MAX_PAGES = 1000 条/会话`、
// `MAX_CACHED_CONVS = 8` 个会话），所以"任务还在徽标里、看板却再也列不出它"是可达状态
// （store 自己在 refreshConversations 的注释里就写了"用内存里已有的消息算不行"）。
// 这一组钉的是那份**全表源**的语义：谁覆盖谁、"没任务"与"没读过"必须分得开、乐观更新落在哪。

test("putTodoRows：点到的每个会话都建档；后端没回的会话是空数组，不是「没读过」", () => {
  const out = putTodoRows({}, ["group:g1", "group:g2"], [def("t1", 1)]);
  assert.equal(isTodoRowsLoaded(out, "group:g1"), true);
  assert.equal(isTodoRowsLoaded(out, "group:g2"), true, "这次读点到过它 ⇒ 必须能区分「确实没有任务」");
  assert.deepEqual(out["group:g2"], []);
  assert.equal(out["group:g1"].length, 1);
  assert.equal(isTodoRowsLoaded(out, "group:g3"), false, "没读过的会话不许被顺手建成「已加载」");
});

test("putTodoRows：整表读覆盖旧值，重复行不许累加", () => {
  const first = putTodoRows({}, ["group:g1"], [def("t1", 1)]);
  const again = putTodoRows(first, ["group:g1"], [def("t1", 1)]);
  assert.equal(again["group:g1"].length, 1, "同一份读重复落两次只有一份行");
  const cleared = putTodoRows(again, ["group:g1"], []);
  assert.deepEqual(cleared["group:g1"], [], "后端说不存在 ⇒ 必须清空，不能留住旧行");
});

test("putTodoRows：每个会话的任务行有上限，保留最新一段（P2-13）", () => {
  const all = Array.from({ length: MAX_TODO_ROWS_PER_CONV + 5 }, (_, i) => def(`t${i}`, i + 1));
  const out = putTodoRows({}, ["group:g1"], all);
  const rows = out["group:g1"];
  assert.equal(rows.length, MAX_TODO_ROWS_PER_CONV, "行数封顶");
  assert.equal(rows[0].msg_id, all[5].msg_id, "丢掉最旧的 5 条");
  assert.equal(rows[rows.length - 1].msg_id, all[all.length - 1].msg_id, "最新的保留");
});

test("mergeIncomingTodoRows：增量追加后仍受同一上限约束（P2-13）", () => {
  const base = Array.from({ length: MAX_TODO_ROWS_PER_CONV }, (_, i) => def(`t${i}`, i + 1));
  const out = mergeIncomingTodoRows({ "group:g1": base }, [def("new", MAX_TODO_ROWS_PER_CONV + 1)]);
  const rows = out["group:g1"];
  assert.equal(rows.length, MAX_TODO_ROWS_PER_CONV, "追加不越界");
  assert.equal(rows[0].msg_id, base[1].msg_id, "最旧的一条被挤掉");
  assert.equal(rows[rows.length - 1].msg_id, `m-new-${MAX_TODO_ROWS_PER_CONV + 1}`, "新事件在尾部");
});

test("乐观更新落在同一份源上：只刷已加载的会话，未加载的不建键", () => {
  const loaded = putTodoRows({}, ["group:g1"], [def("t1", 1)]);
  // 回填式重发：同一条 msg_id 换内容 ⇒ 刷新那一份，不许折出两条
  const refreshed = mergeIncomingTodoRows(loaded, [{ ...def("t1", 1, { status: "doing" }) }]);
  const rowsAfter = refreshed["group:g1"];
  assert.equal(rowsAfter.length, 1, "同 msg_id 是刷新不是追加");
  assert.equal(foldTodos(rowsAfter)[0].status, "doing", "刷新必须真的换掉内容");
  // 新一条定义（新 msg_id）⇒ 追加，看板立刻看得见
  const created = mergeIncomingTodoRows(loaded, [def("t9", 7)]);
  assert.equal(created["group:g1"].length, 2, "新任务落在已加载的会话里要立刻看得见");
  const cold = mergeIncomingTodoRows({}, [def("t8", 1)]);
  assert.equal(isTodoRowsLoaded(cold, "group:g1"), false, "未加载的会话建了键就等于拿局部快照冒充全量");
});

// ---------------- 任务详情回复（用户 2026-11-13） ----------------

const reply = (todoId: string, replyId: string, seq: number, extra: Record<string, unknown> = {}) =>
  rec("todo_reply", `m-${replyId}-${seq}`, "b", { todo_id: todoId, reply_id: replyId, parent_reply_id: null, text: "收到", ...extra }, seq);

test("parseTodoReply：畸形/缺格返回 null，作者取 sender_id（不信载荷自报）", () => {
  assert.equal(parseTodoReply(rec("todo_reply", "m1", "b", { todo_id: "t1", reply_id: "r1", text: "hi" }, 1))?.author, "b");
  assert.equal(parseTodoReply(rec("todo_reply", "m2", "b", { todo_id: "t1", reply_id: "r1", text: "   " }, 1)), null, "空正文不是一条回复");
  assert.equal(parseTodoReply(rec("todo_reply", "m3", "b", { todo_id: "t1", text: "hi" }, 1)), null, "缺 reply_id");
  assert.equal(parseTodoReply(rec("todo", "m4", "b", { todo_id: "t1", reply_id: "r1", text: "hi" }, 1)), null, "非回复 kind");
});

test("foldTodoReplies：按 reply_id 去重、(seq,msg_id) 正序，只收本任务", () => {
  const recs = [reply("t1", "r2", 5), reply("t1", "r1", 2), reply("t1", "r1", 2), reply("t2", "r9", 3)];
  assert.deepEqual(foldTodoReplies(recs, "t1").map((r) => r.replyId), ["r1", "r2"], "去重 + 旧→新 + 不串任务");
});

test("回复删除墓碑：parseTodoReply 忽略墓碑，parseTodoReplyEvent 认 deleted 标记", () => {
  const tomb = rec("todo_reply", "m-del", "b", { todo_id: "t1", reply_id: "r1", parent_reply_id: null, text: "", deleted: true }, 3);
  assert.equal(parseTodoReply(tomb), null, "墓碑不是一条可见回复");
  assert.deepEqual(parseTodoReplyEvent(tomb), {
    replyId: "r1", todoId: "t1", parentReplyId: null, text: "", author: "b", ts: 0, seq: 3, msgId: "m-del", deleted: true,
  });
  assert.equal(isTodoReplyDeleteEvent(tomb), true);
  assert.equal(isTodoReplyDeleteEvent(reply("t1", "r1", 2)), false, "普通回复不是墓碑");
  assert.equal(isTodoReplyDeleteEvent(def("t1", 1)), false, "非 todo_reply 不是墓碑");
  assert.equal(parseTodoReplyEvent(rec("todo_reply", "m-bad", "b", { todo_id: "t1", reply_id: "r1", text: "" }, 1)), null, "非墓碑空正文仍判畸形");
});

test("foldTodoReplies：作者自己的墓碑隐藏原回复；伪造者墓碑无效；乱序墓碑也生效", () => {
  const normal = reply("t1", "r1", 2, { text: "发错了" });
  const keep = reply("t1", "r2", 3, { text: "这条留着" });
  const ownTomb = rec("todo_reply", "m-del-r1", "b", { todo_id: "t1", reply_id: "r1", text: "", deleted: true }, 4);
  assert.deepEqual(foldTodoReplies([normal, keep, ownTomb], "t1").map((r) => r.replyId), ["r2"], "自己的墓碑隐藏自己的回复");
  assert.deepEqual(
    foldTodoReplies([normal, keep, rec("todo_reply", "m-forged", "c", { todo_id: "t1", reply_id: "r1", text: "", deleted: true }, 4)], "t1").map((r) => r.replyId),
    ["r1", "r2"],
    "别人发同 reply_id 的墓碑不能删作者的回复",
  );
  assert.deepEqual(
    foldTodoReplies([ownTomb, normal, keep], "t1").map((r) => r.replyId),
    ["r2"],
    "墓碑先于原回复到达（乱序）也生效",
  );
  const otherTask = reply("t2", "r1", 5);
  assert.equal(foldTodoReplies([normal, ownTomb, otherTask], "t2").length, 1, "墓碑只作用于本任务");
});

test("删除墓碑落同一份任务行源：实时删可见 + 墓碑不被分池裁掉", () => {
  const loaded = putTodoRows({}, ["group:g1"], [def("t1", 1), reply("t1", "r1", 2)]);
  assert.equal(foldTodoReplies(loaded["group:g1"], "t1").length, 1);
  const del = rec("todo_reply", "m-del", "b", { todo_id: "t1", reply_id: "r1", text: "", deleted: true }, 3);
  const merged = mergeIncomingTodoRows(loaded, [del]);
  assert.equal(foldTodoReplies(merged["group:g1"], "t1").length, 0, "增量墓碑立刻隐藏回复");
  // 超过回复池上限时，墓碑仍按回复归池保留在尾部（否则删掉的回复会重新出现）
  const flood = Array.from({ length: MAX_TODO_ROWS_PER_CONV }, (_, i) => reply("t1", `r${i + 2}`, i + 4));
  const rows = putTodoRows({}, ["group:g1"], [def("t1", 1), reply("t1", "r1", 2), ...flood, del])["group:g1"];
  assert.equal(rows.includes(del), true, "墓碑按回复归池并保留在尾部");
  assert.equal(foldTodoReplies(rows, "t1").some((r) => r.replyId === "r1"), false, "墓碑在主回复池尾裁后仍生效");
  assert.equal(foldTodos(rows).length, 1, "墓碑不挤掉任务定义");
});

test("todoReplyConcernsMe：只通知创建人 + 被指派人；未知/读不出/未就绪 ⇒ 抑制（fail-closed，bug #7）", () => {
  const task = foldTodos([def("t1", 1, { creator: "a", assignees: ["a", "c"] })])[0];
  const find = (id: string) => (id === "t1" ? task : undefined);
  const r = reply("t1", "r1", 2);
  assert.equal(todoReplyConcernsMe(r, "a", find), true, "创建人");
  assert.equal(todoReplyConcernsMe(r, "c", find), true, "被指派人");
  assert.equal(todoReplyConcernsMe(r, "b", find), false, "无关成员不通知");
  // fail-closed（用户 2026-11-14 拍板）：查不到定义 ⇒ 抑制，宁可不发也不误发全群。
  // 反例锚点：改回旧的"查不到放行"这一条就红。
  assert.equal(todoReplyConcernsMe(r, "z", () => undefined), false, "查不到任务 ⇒ 抑制（任务行未加载/迟到）");
  assert.equal(todoReplyConcernsMe(r, "", find), false, "myId 未就绪 ⇒ 抑制");
  assert.equal(todoReplyConcernsMe({ ...r, content: "{broken" }, "a", find), false, "载荷读不出 ⇒ 抑制");
  assert.equal(
    todoReplyConcernsMe(rec("todo_reply", "m-del", "b", { todo_id: "t1", reply_id: "r1", text: "", deleted: true }, 20), "a", find),
    false,
    "删除墓碑不通知关联人",
  );
  assert.equal(todoReplyConcernsMe(def("t1", 1), "a", find), true, "非回复 kind 不受这条闸管辖");
});

test("回复通知 × 全表源：未加载的会话 ⇒ 抑制；已加载且相关 ⇒ 正常通知（bug #7 端到端口径）", () => {
  const rows = putTodoRows({}, ["group:g1"], [def("t1", 1, { creator: "a", assignees: ["a"] })]);
  // 与 stores/chat/notifications.ts 的注入同形：从 groupTodoRows 折定义再查
  const findIn = (convId: string) => (id: string) =>
    foldTodos(rows[convId] ?? []).find((x) => x.todoId === id);
  const r = reply("t1", "r1", 2);
  assert.equal(todoReplyConcernsMe(r, "a", findIn("group:other")), false, "任务行未加载 ⇒ 抑制，不发全群");
  assert.equal(todoReplyConcernsMe(r, "a", findIn("group:g1")), true, "已加载且我是创建人 ⇒ 正常通知");
  assert.equal(todoReplyConcernsMe(r, "b", findIn("group:g1")), false, "已加载但无关 ⇒ 不通知");
});

test("mergeIncomingTodoRows：实时回复也落同一份源（否则详情要等整表重读才看得见）", () => {
  const loaded = putTodoRows({}, ["group:g1"], [def("t1", 1)]);
  const merged = mergeIncomingTodoRows(loaded, [reply("t1", "r1", 2)]);
  assert.equal(merged["group:g1"].length, 2, "回复追加进已加载会话");
  assert.equal(foldTodoReplies(merged["group:g1"], "t1").length, 1, "详情立刻折得出这条回复");
  assert.equal(foldTodos(merged["group:g1"]).length, 1, "回复不被当成任务定义折进看板");
  const cold = mergeIncomingTodoRows({}, [reply("t1", "r1", 2)]);
  assert.equal(isTodoRowsLoaded(cold, "group:g1"), false, "未加载会话不因回复建键");
});

// ---------------- 分池尾裁：回复挤不掉定义（bug #2） ----------------
//
// 修掉的形状：定义与回复共用一道 500 行尾裁，一条任务的大量回复把定义挤出窗口
// ⇒ 徽标有数、看板却空。分池后两池各封顶，互不挤掉。

test("putTodoRows：大量回复挤不掉任务定义（分池，bug #2）", () => {
  const definition = def("t1", 1);
  const n = MAX_TODO_ROWS_PER_CONV + 50;
  const replies = Array.from({ length: n }, (_, i) => reply("t1", `r${i}`, i + 2));
  const input = [definition, ...replies];
  const rows = putTodoRows({}, ["group:g1"], input)["group:g1"];
  // 定义仍在：看板折得出（这正是本轮修的形状）
  assert.equal(foldTodos(rows).length, 1, "定义不能被回复挤出窗口");
  assert.equal(foldTodos(rows)[0].todoId, "t1");
  // 回复池独立封顶：保留最新一段
  const folded = foldTodoReplies(rows, "t1");
  assert.equal(folded.length, MAX_TODO_ROWS_PER_CONV, "回复池独立封顶");
  assert.equal(folded[folded.length - 1].replyId, `r${n - 1}`, "保留最新的回复");
  // 相对顺序保持：裁剪结果是输入的子序列（后端升序返回、增量追加在尾部）
  let at = 0;
  for (const r of rows) {
    while (at < input.length && input[at] !== r) at += 1;
    assert.ok(at < input.length, "裁剪结果必须是输入的子序列（保序）");
    at += 1;
  }
  // 反例自证：旧的"共用尾裁"在同一夹具上确实丢定义 ⇒ 夹具不空转；
  // 把 capTodoRows 改回 rows.slice(-MAX_TODO_ROWS_PER_CONV)，上面"定义仍在"即红。
  const sharedTrim = input.slice(-MAX_TODO_ROWS_PER_CONV);
  assert.equal(foldTodos(sharedTrim).length, 0, "反例前提：共用尾裁会把定义挤掉");
});

test("mergeIncomingTodoRows：增量回复洪水同样挤不掉定义（bug #2 增量路径）", () => {
  const loaded = putTodoRows({}, ["group:g1"], [def("t1", 1)]);
  const batch = Array.from({ length: MAX_TODO_ROWS_PER_CONV + 10 }, (_, i) => reply("t1", `r${i}`, i + 2));
  const rows = mergeIncomingTodoRows(loaded, batch)["group:g1"];
  assert.equal(foldTodos(rows).length, 1, "增量回复超量后定义仍在");
  assert.equal(foldTodoReplies(rows, "t1").length, MAX_TODO_ROWS_PER_CONV, "回复池封顶");
});

test("putTodoRows：定义池超量裁定义、回复池不受牵连（分池的对称口径，bug #2）", () => {
  const defs = Array.from({ length: MAX_TODO_ROWS_PER_CONV + 5 }, (_, i) => def(`t${i}`, i + 1));
  const replies = [reply("t0", "r1", MAX_TODO_ROWS_PER_CONV + 10)];
  const rows = putTodoRows({}, ["group:g1"], [...defs, ...replies])["group:g1"];
  assert.equal(foldTodos(rows).length, MAX_TODO_ROWS_PER_CONV, "定义池保留最新 500 条");
  assert.equal(foldTodoReplies(rows, "t0").length, 1, "回复不被定义挤掉");
});

test("两份源不再等价：消息缓存里已经没有这个会话时，全表那份仍折得出任务（这就是本轮修的形状）", () => {
  const rows = putTodoRows({}, ["group:g1"], [def("t1", 1), def("t2", 2)]);
  const pageCache: Record<string, MessageRecord[]> = {}; // 翻过 8 个会话之后整块被逐出
  assert.equal(foldTodos(pageCache["group:g1"] ?? []).length, 0, "旧取数口在这里折不出任务");
  assert.equal(foldTodos(rows["group:g1"]).length, 2, "看板该走的这一份折得出");
});

// 排序键的现状锁（#154 第 10 条另一半）：以前注释写"按创建版本从新到旧"，实现按的是
// **最新定义的 seq**。这条断言钉住真实语义 —— 一条老任务被改一次就会排到新任务前面。
// 这不是"新行为"，是把已有行为写成可执行的说法（改注释的同时留下判据，否则下一次又会漂）。
test("foldTodos 的排序键是最新定义的 seq，不是创建时间", () => {
  const oldCreated = def("t-old", 1); // 先创建：创建那条 seq=1
  const oldUpdated = rec(
    "todo_update",
    "m-old-update",
    "a",
    { todo_id: "t-old", title: "写周报", assignees: ["a"], status: "doing", creator: "a", deleted: false },
    9,
  ); // 后被改动：最新定义 seq=9
  const newCreated = def("t-new", 5); // 后创建、没被改过：seq=5

  const ids = foldTodos([oldCreated, newCreated, oldUpdated]).map((t) => t.todoId);
  assert.deepEqual(
    ids,
    ["t-old", "t-new"],
    "改动过的老任务必须排在新创建的任务前 —— 排序键是 seq（最近改动），不是创建顺序",
  );
});

// ── 群任务固定编号（#N）───────────────────────────────────────────────
// 夹具只填被读到的字段：`parseTodo` 只看 kind / content / seq / msg_id。
function numRec(msgId: string, seq: number, content: string, kind = "todo") {
  return { kind, msg_id: msgId, seq, content, conv_id: "group:g1", ts: 1, sender_id: "a" } as never as MessageRecord;
}

test("编号从载荷带进折叠结果：创建那条带几号就是几号", () => {
  const rows = foldTodos([numRec("m1", 5, '{"todo_id":"t1","title":"甲","number":3}')]);
  assert.equal(rows[0]?.number, 3);
});

test("旧版对端建的载荷没有 number ⇒ 折叠成 0（不显示编号，也不按顺序补一个）", () => {
  const rows = foldTodos([numRec("m1", 5, '{"todo_id":"t1","title":"甲"}')]);
  assert.equal(rows[0]?.number, 0);
});

/// 「编辑/归档不改号」的全部实现就是这一条：后续定义（todo_update）带的是同一个号，
/// 折叠按 LWW 取最新那份 ⇒ 显示号仍是 3。要是谁把号改写成"按顺序数"，这条会红。
test("改状态之后编号不变：最新定义带的是原号", () => {
  const rows = foldTodos([
    numRec("m1", 5, '{"todo_id":"t1","title":"甲","number":3}'),
    numRec("m2", 9, '{"todo_id":"t1","title":"甲","number":3,"status":"done","archived":true}', "todo_update"),
  ]);
  assert.equal(rows.length, 1);
  assert.equal(rows[0]?.number, 3);
  assert.equal(rows[0]?.status, "done");
});

test("撞号时两端算出同一套号：todo_id 小的保住原号，其余让到**最大号之后**（已显示的号一个都不动）", () => {
  const a = resolveTodoNumbers([{ todoId: "t-b", number: 1 }, { todoId: "t-a", number: 1 }, { todoId: "t-c", number: 2 }]);
  // t-a < t-b ⇒ t-a=1；撞号的 t-b 让到最大号之后 = 3；**没撞号的 t-c 保持 2**
  // （旧实现是"顺延"：t-b=2、t-c 被推到 3 —— 那正是用户 2026-10-27 报的「别人一建任务，我的号就变」）
  assert.equal(a.get("t-a"), 1);
  assert.equal(a.get("t-c"), 2, "没撞号的号不许被推走");
  assert.equal(a.get("t-b"), 3, "撞号的那条让到最大号之后");
  // 纯函数 ⇒ 换一个成员拿到同一批定义（顺序不同）结果一致
  const b = resolveTodoNumbers([{ todoId: "t-c", number: 2 }, { todoId: "t-a", number: 1 }, { todoId: "t-b", number: 1 }]);
  assert.deepEqual([...b.entries()].sort(), [...a.entries()].sort());
});

test("同一号撞了三个人：只动多的那两条，且让号不互相踩", () => {
  const m = resolveTodoNumbers([
    { todoId: "t-3", number: 1 },
    { todoId: "t-1", number: 1 },
    { todoId: "t-2", number: 1 },
    { todoId: "t-9", number: 2 },
  ]);
  assert.equal(m.get("t-1"), 1, "组内 todo_id 最小的保住原号");
  assert.equal(m.get("t-9"), 2, "另一个原号不动");
  const losers = [m.get("t-2"), m.get("t-3")].sort();
  assert.deepEqual(losers, [3, 4], "两条让号必须是最大号之后的两个不同号");
});

test("别人的新任务到达后，已经显示过的号一个都不漂移（用户 2026-10-27 实测）", () => {
  const before = foldTodos([
    numRec("m1", 1, '{"todo_id":"t1","title":"甲","number":1}'),
    numRec("m2", 2, '{"todo_id":"t2","title":"乙","number":2}'),
    numRec("m3", 3, '{"todo_id":"t3","title":"丙","number":3}'),
  ]);
  const numOf = (rows: ReturnType<typeof foldTodos>, id: string) => rows.find((x) => x.todoId === id)?.number;
  // 对端离线时也建了一条 #2（它没见过我们的 #2/#3）⇒ 同步过来之后
  const after = foldTodos([
    numRec("m1", 1, '{"todo_id":"t1","title":"甲","number":1}'),
    numRec("m2", 2, '{"todo_id":"t2","title":"乙","number":2}'),
    numRec("m3", 3, '{"todo_id":"t3","title":"丙","number":3}'),
    numRec("m4", 4, '{"todo_id":"t4","title":"丁","number":2}'),
  ]);
  for (const id of ["t1", "t2", "t3"]) {
    assert.equal(numOf(after, id), numOf(before, id), `${id} 的号在别人建任务之后不许变`);
  }
  assert.equal(numOf(after, "t4"), 4, "撞号的那条（新来的）让到最大号之后");
});

// ── 编号的**显示口径**（字母 + 数字；用户 2026-09-30 那八条，全文见 INV-P29）──────
test("实时表带上「当前是否归档」——看板与聊天卡片用同一份判定", (t) => {
  const now = new Date(2026, 0, 15, 12, 0, 0).getTime();
  t.mock.timers.enable({ apis: ["Date"], now });
  const rows = foldTodos([
    def("live", 1),
    { ...def("done", 2, { status: "done" as const }), content: JSON.stringify({ todo_id: "done", title: "x", number: 2, status: "done", done_at: now }) },
    { ...def("old", 3, { status: "done" as const }), content: JSON.stringify({ todo_id: "old", title: "x", number: 3, status: "done", done_at: now - 8 * 24 * 3600_000 }) },
    { ...def("arch", 4), content: JSON.stringify({ todo_id: "arch", title: "x", number: 4, archived: true, status: "done" }) },
  ]);
  const m = todoLiveMap(rows);
  assert.equal(m.get("live")?.archived, false, "进行中的任务不是归档态");
  assert.equal(m.get("done")?.archived, false, "刚完成还没满 7 天 ⇒ 不是归档态");
  assert.equal(m.get("old")?.archived, true, "完成满 7 天 ⇒ 自动归档（看板的「全部」不列它，卡片要能说清楚）");
  assert.equal(m.get("arch")?.archived, true, "显式归档");
});

test("墓碑集合按 LWW 取最新定义：删了就是删了，后面又有新定义则不算", () => {
  const create = numRec("m1", 1, '{"todo_id":"t1","title":"甲","number":1}');
  const del = numRec("m2", 2, '{"todo_id":"t1","title":"甲","number":1,"deleted":true}', "todo_update");
  assert.deepEqual([...todoTombstoneIds([create])], [], "没删过就不在集合里");
  assert.deepEqual([...todoTombstoneIds([create, del])], ["t1"], "墓碑覆盖后进集合");
  // 乱序到达也要按 (seq, msg_id) 判最新，而不是按数组顺序
  assert.deepEqual([...todoTombstoneIds([del, create])], ["t1"], "顺序无关");
  // 更晚的一份非删除定义（理论上不该出现，但 LWW 规则必须自洽）⇒ 不算墓碑
  const later = numRec("m3", 3, '{"todo_id":"t1","title":"甲","number":1,"deleted":false}', "todo_update");
  assert.deepEqual([...todoTombstoneIds([create, del, later])], [], "更晚的非删除定义胜出");
});

test("三档类型各有一个字母，且字母表与取值表一一映射", () => {
  assert.deepEqual(TODO_CATEGORY_LETTER, { requirement: "R", bug: "B", task: "T", custom: "C" });
  // 一一映射（两个方向都不许撞）：加第四种类型时这张表必须补齐，否则两条断言之一会红
  assert.equal(new Set(TODO_CATEGORIES.map((c) => TODO_CATEGORY_LETTER[c])).size, TODO_CATEGORIES.length);
  assert.equal(new Set(Object.values(TODO_CATEGORY_LETTER)).size, TODO_CATEGORIES.length);
  for (const c of TODO_CATEGORIES) assert.ok(TODO_CATEGORY_LETTER[c], `${c} 没有字母`);
});

test("编号 ≤4 位时原样显示，超过 4 位只留后四位并标出被缩短", () => {
  const short = todoCode("bug", 12);
  assert.deepEqual(short, { full: "B12", label: "B12", shortened: false }, "没超位时 label 必须与 full 逐字相同");
  const edge = todoCode("requirement", 9_999);
  assert.equal(edge?.shortened, false, "4 位是边界内，不许缩短");
  const first = todoCode("requirement", 10_000);
  assert.deepEqual(first, { full: "R10000", label: "R0000", shortened: true }, "刚好越界那一个数也要缩短");
  const big = todoCode("bug", 12_345);
  assert.deepEqual(big, { full: "B12345", label: "B2345", shortened: true });
});

test("没号（旧对端建的）与不认识的类型都不出码：宁可空白也不补一个会漂移的号", () => {
  assert.equal(todoCode("task", 0), null);
  assert.equal(todoCode("task", undefined), null);
  assert.equal(todoCode("task", -3), null);
  assert.equal(todoCode(undefined, 5), null);
  assert.equal(todoCode("story" as never, 5), null, "载荷里来了本端不认识的类型 ⇒ 不猜字母");
});

test("改类型只换字母、数字一字不动（规则 3）", () => {
  const rows = foldTodos([
    numRec("m1", 5, '{"todo_id":"t1","title":"甲","number":12,"category":"requirement"}'),
    numRec("m2", 9, '{"todo_id":"t1","number":12,"category":"bug"}', "todo_update"),
  ]);
  const code = todoCode(rows[0]?.category, rows[0]?.number);
  assert.equal(code?.full, "B12", "字母跟着**当前**类型走");
  assert.equal(rows[0]?.number, 12, "数字不许因为换类型被重新分配");
});

test("优先级怎么改都不进编号（规则 4）", () => {
  const rows = foldTodos([
    numRec("m1", 5, '{"todo_id":"t1","title":"甲","number":8,"priority":"normal"}'),
    numRec("m2", 9, '{"todo_id":"t1","number":8,"priority":"high"}', "todo_update"),
    numRec("m3", 12, '{"todo_id":"t1","number":8,"priority":"low"}', "todo_update"),
  ]);
  assert.equal(todoCode(rows[0]?.category, rows[0]?.number)?.full, "T8");
});

test("多人同时发起撞了号：折叠给的两套码互不相同，且顺序无关", () => {
  const recs = [
    numRec("m1", 3, '{"todo_id":"t-b","title":"乙","number":5,"category":"bug"}'),
    numRec("m2", 4, '{"todo_id":"t-a","title":"甲","number":5,"category":"requirement"}'),
  ];
  const codes = (list: MessageRecord[]) => {
    const rows = foldTodos(list);
    return rows.map((x) => `${x.todoId}=${todoCode(x.category, x.number)?.full}`);
  };
  assert.deepEqual(codes(recs), ["t-a=R5", "t-b=B6"]);
  // 另一个成员先看到哪一条不影响结果（纯函数 + 同一批定义 ⇒ 同一套号）
  assert.deepEqual(codes([...recs].reverse()), codes(recs));
  assert.equal(new Set(codes(recs)).size, 2, "码必须互不相同，否则口头引用还是会对不上");
});

// 会话层那张实时表：卡片的状态与字母**同源**，两个面不许只修一半（见 channelState 那条守卫）
test("实时表给的是当前状态 + 当前类型算出的码，不是创建快照", () => {
  const rows = foldTodos([
    numRec("m1", 5, '{"todo_id":"t1","title":"甲","number":4,"category":"requirement","status":"todo"}'),
    numRec("m2", 9, '{"todo_id":"t1","number":4,"category":"bug","status":"done"}', "todo_update"),
  ]);
  const live = todoLiveMap(rows);
  assert.equal(live.get("t1")?.status, "done");
  assert.equal(live.get("t1")?.code?.full, "B4", "字母要跟着当前类型；卡片不查这张表就会写着创建时的 R");
  // 无号那条 ⇒ code 是 null（不是 undefined、也不是补出来的号），卡片据此退回自己的快照
  const noNum = todoLiveMap(foldTodos([numRec("m3", 2, '{"todo_id":"t9","title":"丙"}')]));
  assert.equal(noNum.get("t9")?.code, null);
});

test("没有撞号时恒等：已显示的号不会因为来了新任务而漂移", () => {
  const m = resolveTodoNumbers([{ todoId: "t1", number: 1 }, { todoId: "t2", number: 2 }, { todoId: "t3", number: 7 }, { todoId: "old", number: 0 }]);
  assert.equal(m.get("t1"), 1);
  assert.equal(m.get("t2"), 2);
  assert.equal(m.get("t3"), 7);
  assert.equal(m.has("old"), false);
});

// ── 任务优先级（三档：紧急 / 常规 / 不急）───────────────────────────
test("优先级从载荷带进折叠结果", () => {
  const rows = foldTodos([numRec("m1", 5, '{"todo_id":"t1","title":"甲","priority":"high"}')]);
  assert.equal(rows[0]?.priority, "high");
});

test("载荷缺 priority 或值不认识 ⇒ 回落「常规」（不是空白、也不是没优先级）", () => {
  assert.equal(foldTodos([numRec("m1", 5, '{"todo_id":"t1","title":"甲"}')])[0]?.priority, "normal");
  assert.equal(
    foldTodos([numRec("m2", 5, '{"todo_id":"t2","title":"乙","priority":"urgent"}')])[0]?.priority,
    "normal",
  );
});

test("优先级表就是那三档、缺省在表内（改这张表要同时改 Rust 那张）", () => {
  assert.deepEqual([...TODO_PRIORITIES], ["high", "normal", "low"]);
  assert.ok((TODO_PRIORITIES as readonly string[]).includes(TODO_PRIORITY_DEFAULT));
});

test("改派别人之后，新被指派人也能改优先级（判权与「谁能改状态」同一档）", () => {
  const rows = foldTodos([numRec("m1", 5, '{"todo_id":"t1","title":"甲","assignees":["b"],"priority":"low"}')]);
  const it = rows[0]!;
  assert.equal(it.priority, "low");
  assert.equal(canUpdateTodo(it, "b", "g", false), true); // 关联人
  assert.equal(canUpdateTodo(it, "z", "g", false), false); // 路人（既非发起人也不是群主）
});

// ── 任务行首屏三态 ──────────────────────────────────────────────
// 缺陷形状：异步读还没开始/失败时，看板按 `foldTodos([])` 显示「暂无任务」——
// 把"读失败"说成"没有任务"，用户既看不出出错，也没有重试入口。
test("首屏三态：读到过 = ready；没读到有记录 = error；没读到没记录 = loading（不许落到空态）", () => {
  const rows = { "group:a": [] };
  assert.equal(todoRowsLoadState(rows, {}, "group:a").status, "ready");
  assert.equal(todoRowsLoadState({}, { "group:b": "db locked" }, "group:b").status, "error");
  assert.equal(todoRowsLoadState({}, { "group:b": "db locked" }, "group:b").error, "db locked");
  assert.equal(todoRowsLoadState({}, {}, "group:c").status, "loading");
  // 键存在即"读到过"：空数组是合法的"这个群确实没有任务"，不是还没读
  assert.equal(todoRowsLoadState({ "group:d": [] }, {}, "group:d").status, "ready");
});

test("群任务指派收敛：只保留当前成员；群资料未加载时不误删", () => {
  assert.deepEqual(assigneesInGroup(["me", "gone", "keep"], ["me", "keep"]), ["me", "keep"]);
  assert.deepEqual(assigneesInGroup(["me", "gone"], []), ["me", "gone"], "成员表未加载时不能把历史指派清空");
  assert.deepEqual(assigneesInGroup(["me", "gone"], ["me"]), ["me"]);
  assert.deepEqual(assigneesInGroup([], ["me"]), []);
});

test("首屏三态：成功读到过之后，残留的失败记录不能把内容盖成错误态", () => {
  const rows = { "group:a": [] };
  const state = todoRowsLoadState(rows, { "group:a": "上一次失败" }, "group:a");
  assert.deepEqual(state, { status: "ready", error: "" });
});

// ---------------- 机器人指派人 + 真人任务全员可编辑（2026-11-19）----------------

test("botIdOfAssignee / isBotOwnedTodo：识别 bot: 假身份", () => {
  assert.equal(botIdOfAssignee("bot:b1"), "b1");
  assert.equal(botIdOfAssignee("bot:"), null, "空 botId 不算");
  assert.equal(botIdOfAssignee("alice"), null, "真人 device_id 不算");
  assert.equal(isBotOwnedTodo({ assignees: ["bot:b1"] }), true);
  assert.equal(isBotOwnedTodo({ assignees: ["alice", "bot:b1"] }), true);
  assert.equal(isBotOwnedTodo({ assignees: ["alice"] }), false);
});

test("真人任务：全体群成员可编辑（含结构），非成员仍不行", () => {
  const item = { creator: "alice", assignees: ["alice"] };
  assert.ok(canUpdateTodo(item, "bob", "owner", true, [], true), "成员改标题/删除");
  assert.ok(canUpdateTodo(item, "bob", "owner", false, [], true), "成员改状态/指派");
  assert.ok(canEditAssignees(item, "bob", "owner", [], true), "成员改指派人");
  assert.equal(canUpdateTodo(item, "outsider", "owner", false, [], false), false, "非成员不可改");
});

test("机器人任务：不随真人任务全放开，普通成员不能改结构/指派", () => {
  const item = { creator: "gateway", assignees: ["bot:b1"] };
  assert.equal(canUpdateTodo(item, "bob", "owner", true, [], true), false, "机器人任务结构锁死");
  assert.equal(canEditAssignees(item, "bob", "owner", [], true), false, "机器人任务指派锁死");
  // 但创建者那台网关仍可改（后端 creator = 网关 device_id）。
  assert.ok(canUpdateTodo(item, "gateway", "owner", true, [], true));
});

test("assigneesInGroup 放行合法 bot: 假身份，否则机器人指派人被误删", () => {
  const out = assigneesInGroup(["bot:b1", "alice", "ghost"], ["alice"]);
  assert.deepEqual(out, ["bot:b1", "alice"], "bot 保留、真人成员保留、非成员剔除");
});
