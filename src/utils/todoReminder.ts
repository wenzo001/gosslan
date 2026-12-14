/**
 * 群任务**截止提醒**的纯判据（ADR-0026 S5）。
 *
 * 规则（用户 2026-12-14 拍板，按“可配置项”的默认值落地）：
 *   - 默认**截止前一天**提醒当前主负责人；
 *   - **逾期后每天最多一次**（同一任务、同一本机日期只发一次）；
 *   - 只在应用进程存活期间由本地定时器触发；下次启动做一次补偿（不写 Android 原生调度）。
 *
 * 为什么全做成纯函数：调度器只负责“什么时候问”和“怎么发”；“哪些任务该提醒、
 * 今天是否已经提醒过、逾期几天”必须可单测，不能靠临时算。
 */
import { isEffectivelyArchived, isTodoTerminalStatus } from "./todos.ts";
import { localToday, type PersonalTodoItem } from "./todoStage.ts";

/** 默认提醒时刻（本机时间，09:00）。首期不做设置项，口径写在这里。 */
export const TODO_REMINDER_HOUR = 9;

export type TodoReminderKind = "due_soon" | "due_today" | "overdue";

export interface TodoDueReminder {
  todoId: string;
  convId: string;
  groupId: string;
  title: string;
  dueAt: string;
  kind: TodoReminderKind;
  /** 仅 `overdue` 有意义：已经逾期几天（>=1）。 */
  daysOverdue?: number;
}

/** 本机日期 → `{y,m,d}`（月份 1-based）。 */
function parts(iso: string): { y: number; m: number; d: number } | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(iso);
  if (!m) return null;
  return { y: Number(m[1]), m: Number(m[2]), d: Number(m[3]) };
}

/** 本机日历日加减天数（用 Date 的本地日期，不做 UTC 换算）。 */
export function addLocalDays(iso: string, days: number): string {
  const p = parts(iso);
  if (!p) return iso;
  const d = new Date(p.y, p.m - 1, p.d);
  d.setDate(d.getDate() + days);
  const mm = `${d.getMonth() + 1}`.padStart(2, "0");
  const dd = `${d.getDate()}`.padStart(2, "0");
  return `${d.getFullYear()}-${mm}-${dd}`;
}

/** 两个本机日历日相差几天（a - b；用 UTC 中午算，避开夏令时的那一小时）。 */
export function daysBetweenLocal(a: string, b: string): number {
  const pa = parts(a);
  const pb = parts(b);
  if (!pa || !pb) return 0;
  const ua = Date.UTC(pa.y, pa.m - 1, pa.d);
  const ub = Date.UTC(pb.y, pb.m - 1, pb.d);
  return Math.round((ua - ub) / 86400000);
}

/** 本机当前小时（0-23）。 */
export function localHour(now: number = Date.now()): number {
  return new Date(now).getHours();
}

/** 上次提醒记录：`todoId -> 本机日期`（同一天不再提醒）。 */
export type TodoReminderState = Record<string, string>;

/**
 * 算出“此刻该发”的提醒（每任务每天最多一条）。
 *
 * 只提醒**当前主负责人**（ADR-0026：主负责人推进任务；发起人/验收人不被截止日打扰）。
 * 终态/已归档/旧版任务不提醒 —— 旧版任务没有责任模型，截止日不参与派生。
 */
export function collectTodoDueReminders(
  items: readonly PersonalTodoItem[],
  myId: string,
  lastFired: TodoReminderState,
  now: number = Date.now(),
  memberGroupIds?: ReadonlySet<string>,
): TodoDueReminder[] {
  if (!myId) return [];
  if (localHour(now) < TODO_REMINDER_HOUR) return [];
  const today = localToday(now);
  const tomorrow = addLocalDays(today, 1);
  const out: TodoDueReminder[] = [];
  for (const item of items) {
    if (memberGroupIds && !memberGroupIds.has(item.groupId)) continue;
    if (item.ownerId !== myId) continue;
    if (item.model !== "v2" || !item.dueAt) continue;
    if (isTodoTerminalStatus(item.status) || isEffectivelyArchived(item, now)) continue;
    if (!parts(item.dueAt)) continue;
    if (lastFired[item.todoId] === today) continue;
    if (item.dueAt === today) {
      out.push({
        todoId: item.todoId,
        convId: item.convId,
        groupId: item.groupId,
        title: item.title,
        dueAt: item.dueAt,
        kind: "due_today",
      });
    } else if (item.dueAt === tomorrow) {
      out.push({
        todoId: item.todoId,
        convId: item.convId,
        groupId: item.groupId,
        title: item.title,
        dueAt: item.dueAt,
        kind: "due_soon",
      });
    } else if (item.dueAt < today) {
      out.push({
        todoId: item.todoId,
        convId: item.convId,
        groupId: item.groupId,
        title: item.title,
        dueAt: item.dueAt,
        kind: "overdue",
        daysOverdue: Math.max(1, daysBetweenLocal(today, item.dueAt)),
      });
    }
    // 其余日期不提醒（更远/无意义）。
  }
  return out.sort((a, b) => {
    const ao = a.daysOverdue ?? 0;
    const bo = b.daysOverdue ?? 0;
    if (ao !== bo) return bo - ao;
    return a.dueAt < b.dueAt ? -1 : a.dueAt > b.dueAt ? 1 : 0;
  });
}

/** 清掉已不存在/已完成任务的提醒记录（防长会话无限增长）。 */
export function pruneTodoReminderState(
  state: TodoReminderState,
  items: readonly PersonalTodoItem[],
): TodoReminderState {
  const alive = new Set<string>();
  for (const item of items) {
    if (item.model === "v2" && item.dueAt && !isTodoTerminalStatus(item.status)) {
      alive.add(item.todoId);
    }
  }
  const out: TodoReminderState = {};
  for (const [id, date] of Object.entries(state)) if (alive.has(id)) out[id] = date;
  return out;
}

/**
 * 提醒正文。`showContent=false` 时只说“有任务到期”，不泄漏标题/群名（与通知隐私开关同口径）。
 */
export function todoReminderText(
  reminder: TodoDueReminder,
  groupName: string,
  showContent: boolean,
  tr: (key: string, params?: Record<string, string | number>) => string,
): string {
  if (!showContent) return tr("todo.reminder.bodyHidden");
  if (reminder.kind === "due_soon") {
    return tr("todo.reminder.bodyDueSoon", {
      group: groupName,
      title: reminder.title || tr("todo.untitled"),
      date: reminder.dueAt,
    });
  }
  if (reminder.kind === "due_today") {
    return tr("todo.reminder.bodyDueToday", {
      group: groupName,
      title: reminder.title || tr("todo.untitled"),
      date: reminder.dueAt,
    });
  }
  return tr("todo.reminder.bodyOverdue", {
    group: groupName,
    title: reminder.title || tr("todo.untitled"),
    n: reminder.daysOverdue ?? 1,
  });
}

/** 同一群的到期任务集（按群聚合发一条通知，避免多条任务同时到期时刷屏）。 */
export interface TodoReminderGroup {
  convId: string;
  groupId: string;
  /** 已按“逾期天数多 → 截止日早”排好；点击落到第一条。 */
  reminders: TodoDueReminder[];
}

/** 按群聚合（保持 `collectTodoDueReminders` 的排序：组内首条是最该先处理的）。 */
export function groupTodoDueReminders(
  list: readonly TodoDueReminder[],
): TodoReminderGroup[] {
  const map = new Map<string, TodoReminderGroup>();
  for (const r of list) {
    const hit = map.get(r.convId);
    if (hit) hit.reminders.push(r);
    else map.set(r.convId, { convId: r.convId, groupId: r.groupId, reminders: [r] });
  }
  return [...map.values()];
}

/**
 * 聚合后的正文：单条沿用原来的“截止/逾期”句；多条说“有 N 条任务需要处理（最近：标题）”。
 * 点击只会落到组内第一条（通知只有一种点击落点），不假装能一次打开多条。
 */
export function todoReminderGroupText(
  group: TodoReminderGroup,
  groupName: string,
  showContent: boolean,
  tr: (key: string, params?: Record<string, string | number>) => string,
): string {
  if (!showContent) return tr("todo.reminder.bodyHidden");
  if (group.reminders.length === 1) {
    return todoReminderText(group.reminders[0], groupName, true, tr);
  }
  return tr("todo.reminder.bodyGroup", {
    group: groupName,
    n: group.reminders.length,
    title: group.reminders[0].title || tr("todo.untitled"),
  });
}
