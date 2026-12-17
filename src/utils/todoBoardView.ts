/**
 * 群任务看板：视图/次级筛选/行内阶段动作的**纯函数层**（2026-12-15 群任务体验改进）。
 *
 * 口径（与方案一致）：
 *  - 主视图两个：`mine`=「待我处理」（复用 `isTodoBoardMine`，与蓝徽标/我的任务同谓词）、
 *    `all`=「全部任务」（所有未归档任务，不按角色隐藏）；`archived` 走单独入口。
 *  - 次级筛选：`createdOnly`（我创建的）、`stage`（阶段投影 `todoStage`）、
 *    `progress`（本机个人标记的「还没做 / 做完了」分类，不改变共享状态与计数）。
 *  - 行内主动作按阶段/权限给出，复用 `todoActionPermissions`（与详情、后端同一套判据）；
 *    旧版任务保留直接完成但文案明确「完成任务」；终态/无权/归档返回 null（隐藏而不是点了失败）。
 */
import { isTodoBoardMine } from "./todoPredicates.ts";
import { todoStage, type TodoActionPermissions, type TodoStage } from "./todoStage.ts";
import { isTodoTerminalStatus, type TodoItem } from "./todos.ts";

/** 旧版筛选标签的可达语义（用于迁移映射测试与兼容说明）。 */
export type LegacyTodoFilter = "all" | "mine" | "created" | "archived";

/** 主视图（取代旧的 4 个平级筛选标签；`archived` 为独立入口）。 */
export type BoardMainView = "mine" | "all" | "archived";

export interface LegacyFilterMapping {
  view: BoardMainView;
  createdOnly: boolean;
}

/** 旧筛选 → 新主视图 + 次级筛选的逐项映射（`mine`→待我处理；`created`→全部+我创建的）。 */
export function legacyFilterMapping(f: LegacyTodoFilter): LegacyFilterMapping {
  switch (f) {
    case "mine":
      return { view: "mine", createdOnly: false };
    case "created":
      return { view: "all", createdOnly: true };
    case "archived":
      return { view: "archived", createdOnly: false };
    default:
      return { view: "all", createdOnly: false };
  }
}

/** 本机个人标记分类（仅当前用户/设备可见，与共享任务状态无关）。 */
export type PersonalProgress = "all" | "undone" | "done";

export interface ActiveBoardFilter {
  view: "mine" | "all";
  createdOnly: boolean;
  stage: TodoStage | "any";
  progress: PersonalProgress;
  /** 当前用户本机标记为「做完了」的 todoId 集合（无标记传空集）。 */
  pendingIds?: ReadonlySet<string>;
  /** 个人标记档的收窄范围：「还没做」只列可打标任务；「做完了」只留仍与我相关、还能撤销的标记。 */
  personalScope?: (x: TodoItem) => boolean;
  myId: string;
  /** 当前用户是否为本群成员（待接手任务的「待我处理」资格）。 */
  memberCanTake: boolean;
}

export function filterActiveBoardTodos(items: TodoItem[], q: ActiveBoardFilter): TodoItem[] {
  return items.filter((x) => {
    if (q.view === "mine" && !isTodoBoardMine(x, q.myId, { memberCanTake: q.memberCanTake })) return false;
    if (q.createdOnly && (!q.myId || x.creator !== q.myId)) return false;
    if (q.stage !== "any" && todoStage(x) !== q.stage) return false;
    if (q.progress !== "all") {
      const marked = q.pendingIds?.has(x.todoId) ?? false;
      if (q.progress === "done" ? !marked : marked) return false;
      if (q.personalScope && !q.personalScope(x)) return false;
    }
    return true;
  });
}

export type RowQuickActionId = "take" | "submit_review" | "approve" | "complete" | "decide";

export interface RowQuickAction {
  action: RowQuickActionId;
  labelKey: string;
  icon: string;
  tone: "primary" | "success";
}

/**
 * 行尾阶段主动作（取代旧的单一「完成勾号」）：
 *  - v2 待接手（群成员）→ 接手；进行中且有验收人（负责人/协作人）→ 提交验收；
 *    待验收（验收人）→ 通过；阻塞（创建人/管理员）→ 处理决定；
 *    进行中且无验收人（有完成权限）→ 完成；
 *  - 旧版任务（可改状态且非终态）→ 完成任务（文案明确为「完成任务」）。
 * 退回/关闭不放在行内（避免单勾号表达不清），留在详情/更多操作。
 */
export function rowQuickAction(
  x: TodoItem,
  opts: { perms: TodoActionPermissions | null; legacyCanChangeStatus: boolean },
): RowQuickAction | null {
  if (x.model === "v2") {
    const p = opts.perms;
    if (!p) return null;
    const stage = todoStage(x);
    if (stage === "unclaimed" && p.take) {
      return { action: "take", labelKey: "todo.action.take", icon: "check", tone: "primary" };
    }
    if (stage === "doing" && p.submitReview) {
      return { action: "submit_review", labelKey: "todo.action.submitReview", icon: "check-circle2", tone: "primary" };
    }
    if (stage === "review" && p.approve) {
      return { action: "approve", labelKey: "todo.action.approve", icon: "check-circle2", tone: "success" };
    }
    if (stage === "blocked" && p.decide) {
      return { action: "decide", labelKey: "todo.action.decide", icon: "check", tone: "primary" };
    }
    if (stage === "doing" && p.complete && x.reviewerIds.length === 0) {
      return { action: "complete", labelKey: "todo.action.complete", icon: "check", tone: "success" };
    }
    return null;
  }
  if (opts.legacyCanChangeStatus && !isTodoTerminalStatus(x.status)) {
    return { action: "complete", labelKey: "todo.completeTask", icon: "check", tone: "success" };
  }
  return null;
}
