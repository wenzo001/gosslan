/**
 * 看板分组与归档徽标的统一投影（B1）：
 * v2 且责任模型灰度开启时按阶段（unclaimed/doing/blocked/review/done/closed）分组；
 * 旧版任务或灰度关闭时继续按五态 status 分组，避免同一状态两套说法。
 */
import {
  TODO_STATUS_BAR,
  TODO_STATUS_LABEL_KEY,
  TODO_STATUS_PILL,
  type TodoItem,
  type TodoStatus,
} from "./todos.ts";
import { TODO_STAGE_LABEL_KEY, TODO_STAGE_PILL, todoStage, type TodoStage } from "./todoStage.ts";

export const BOARD_STAGE_ORDER: readonly TodoStage[] = [
  "unclaimed",
  "doing",
  "blocked",
  "review",
  "done",
  "closed",
];

/** 阶段组标题复用五态的颜色/图标语汇（语义色不新造）。 */
export const BOARD_STAGE_TONE: Record<TodoStage, TodoStatus> = {
  unclaimed: "todo",
  doing: "doing",
  blocked: "overdue",
  review: "overdue",
  done: "done",
  closed: "impossible",
  legacy_overdue: "overdue",
};

export const BOARD_STAGE_ICON: Record<TodoStage, "circle" | "circle-dot" | "clock" | "alert-circle" | "check-circle2" | "x-circle"> = {
  unclaimed: "circle",
  doing: "circle-dot",
  blocked: "alert-circle",
  review: "clock",
  done: "check-circle2",
  closed: "x-circle",
  legacy_overdue: "clock",
};

export type BoardGroupKey = TodoStage | TodoStatus;

export interface BoardGroupOfResult {
  key: BoardGroupKey;
  isStage: boolean;
}

export function boardGroupOf(item: TodoItem, opts: { taskRedesignEnabled: boolean }): BoardGroupOfResult {
  if (opts.taskRedesignEnabled && item.model === "v2") {
    return { key: todoStage(item), isStage: true };
  }
  return { key: item.status, isStage: false };
}

export interface BoardGroup {
  key: string;
  isStage: boolean;
  tone: TodoStatus;
  icon: string;
  labelKey: string;
  items: TodoItem[];
}

export interface BoardStageMeta {
  labelKey: string;
  pill: string;
  bar: string;
  tone: TodoStatus;
}

export function groupActiveTodos(items: TodoItem[], opts: { taskRedesignEnabled: boolean }): BoardGroup[] {
  const groups: BoardGroup[] = [];
  const push = (key: string, isStage: boolean, tone: TodoStatus, icon: string, labelKey: string, list: TodoItem[]) => {
    if (list.length) groups.push({ key, isStage, tone, icon, labelKey, items: list });
  };
  if (opts.taskRedesignEnabled) {
    for (const stage of BOARD_STAGE_ORDER) {
      const tone = BOARD_STAGE_TONE[stage];
      const list = items.filter((x) => boardGroupOf(x, opts).isStage && boardGroupOf(x, opts).key === stage);
      push(`stage:${stage}`, true, tone, BOARD_STAGE_ICON[stage], TODO_STAGE_LABEL_KEY[stage], list);
    }
  }
  for (const status of ["todo", "doing", "overdue", "impossible", "done"] as const) {
    const list = items.filter((x) => {
      const g = boardGroupOf(x, opts);
      return !g.isStage && g.key === status;
    });
    push(`status:${status}`, false, status, STATUS_ICON_FALLBACK[status], TODO_STATUS_LABEL_KEY[status], list);
  }
  return groups;
}

/** 与组件既有 STATUS_ICON 一致的兜底映射（避免把图标表复制成两份）。 */
const STATUS_ICON_FALLBACK: Record<TodoStatus, string> = {
  todo: "circle",
  doing: "circle-dot",
  overdue: "clock",
  impossible: "x-circle",
  done: "check-circle2",
};

/** 归档行徽标：v2 且灰度开时显示阶段（已关闭/已完成），旧任务/灰度关保持五态。 */
export function archivedBadge(item: TodoItem, opts: { taskRedesignEnabled: boolean }): { labelKey: string; pill: string } {
  if (opts.taskRedesignEnabled && item.model === "v2") {
    const stage = todoStage(item);
    return { labelKey: TODO_STAGE_LABEL_KEY[stage], pill: TODO_STAGE_PILL[stage] };
  }
  return { labelKey: TODO_STATUS_LABEL_KEY[item.status], pill: TODO_STATUS_PILL[item.status] };
}

/** 旧版/灰度关闭时的状态色条（单元测试用于确认映射不变）。 */
export function statusBarOf(status: TodoStatus): string {
  return TODO_STATUS_BAR[status];
}
