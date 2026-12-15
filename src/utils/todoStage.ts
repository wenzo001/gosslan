/**
 * 群任务的**阶段投影**与「我的任务」分组 —— 纯函数层（ADR-0026 §4）。
 *
 * 为什么单独一层：`status` 保持五态（旧客户端兼容），而「待接手 / 待验收 / 待决策」
 * 这些阶段是**投影**，不是新的生命周期枚举。前端所有消费者（个人任务、徽标、看板行、
 * 通知、按钮门控）必须读同一份投影；否则「徽标说 3、列表只有 2」这类漂移会再次出现
 * （INV-P30：前端派生状态只有一个家）。
 *
 * 旧版任务（`model !== "v2"`）不参与责任模型：它们照旧按指派/创建关系出现在
 * 「旧版我参与的」，**不进入待接手/验收/决策**（ADR-0026 决策 6）。
 */
import {
  isEffectivelyArchived,
  isBotOwnedTodo,
  isTodoTerminalStatus,
  type TodoItem,
} from "./todos.ts";

export type TodoStage =
  | "unclaimed"
  | "doing"
  | "blocked"
  | "review"
  | "done"
  | "closed"
  | "legacy_overdue";

/** 阶段在界面上的 i18n key（唯一映射；组件不许自己拼）。 */
export const TODO_STAGE_LABEL_KEY: Record<TodoStage, string> = {
  unclaimed: "todo.stage.unclaimed",
  doing: "todo.stage.doing",
  blocked: "todo.stage.blocked",
  review: "todo.stage.review",
  done: "todo.stage.done",
  closed: "todo.stage.closed",
  legacy_overdue: "todo.stage.legacyOverdue",
};

/**
 * 阶段 → 胶囊配色（soft 底 + `*-ink` 字，与 `TODO_STATUS_PILL` 同一套家风）。
 *
 * 只用于详情顶部摘要：待接手/待验收是“等人”，用 warning；阻塞/待决策是“卡住”，用 danger；
 * 进行中走主色浅底；终态走成功/中性。颜色永远配文字（阶段名），不单靠颜色表意。
 */
export const TODO_STAGE_PILL: Record<TodoStage, string> = {
  unclaimed: "bg-[var(--gosslan-warning-soft)] text-[var(--gosslan-warning-text-ink)]",
  doing:
    "bg-[color-mix(in_srgb,var(--gosslan-primary)_14%,transparent)] text-[var(--gosslan-accent-ink)]",
  review: "bg-[var(--gosslan-warning-soft)] text-[var(--gosslan-warning-text-ink)]",
  blocked: "bg-[var(--gosslan-danger-soft)] text-[var(--gosslan-danger-ink)]",
  done: "bg-[var(--gosslan-success-soft)] text-[var(--gosslan-success-ink)]",
  closed: "bg-[var(--gosslan-hover)] text-[var(--gosslan-text-2)]",
  legacy_overdue: "bg-[var(--gosslan-warning-soft)] text-[var(--gosslan-warning-text-ink)]",
};

/** 当前下一步该谁行动（`kind` 决定文案与按钮；`id` 是具体人，没给就是“任何群成员”）。 */
export type TodoNextActor =
  | { kind: "any_member" }
  | { kind: "creator"; id: string }
  | { kind: "reviewer"; id: string }
  | { kind: "owner"; id: string | null }
  | null;

/** 我在一条任务里的责任（一人可兼多个：按此顺序取第一个命中，界面只展示一个主责任）。 */
export type TodoRole = "creator" | "owner" | "collaborator" | "reviewer";

type StageInput = Pick<
  TodoItem,
  "status" | "ownerId" | "reviewerIds" | "model" | "event" | "creator" | "assignees"
>;

/** 一条任务当前处于哪个阶段（ADR-0026 §4 的唯一实现）。 */
export function todoStage(item: StageInput): TodoStage {
  if (item.status === "done") return "done";
  if (item.status === "impossible") return "closed";
  // 「延期」只有旧版任务才当阶段；v2 任务即使被旧端写成 overdue，仍按 owner/event 派生
  //（否则旧端一次状态编辑就会把待验收/待决策动作全锁死）。
  if (item.status === "overdue" && item.model !== "v2") return "legacy_overdue";
  // 旧版任务不参与责任模型：哪怕没有 owner 也不是「待接手」。
  if (item.model !== "v2") return "doing";
  const ev = item.event?.type;
  if (ev === "blocked") return "blocked";
  if (ev === "review_requested" && item.reviewerIds.length > 0) return "review";
  if (!item.ownerId) return "unclaimed";
  return "doing";
}

/** 当前下一步责任人：阶段投影的另一个面，通知与列表行共用。 */
export function todoNextActor(item: StageInput): TodoNextActor {
  switch (todoStage(item)) {
    case "unclaimed":
      return { kind: "any_member" };
    case "blocked":
      return { kind: "creator", id: item.creator };
    case "review":
      return { kind: "reviewer", id: item.reviewerIds[0] ?? "" };
    case "doing":
      return { kind: "owner", id: item.ownerId };
    case "legacy_overdue":
    case "done":
    case "closed":
      return null;
  }
}

/** 我在一条任务里的主责任（创建者 > 主负责人 > 协作人 > 验收人）。 */
export function todoMyRole(item: StageInput, myId: string): TodoRole | null {
  if (!myId) return null;
  if (item.creator === myId) return "creator";
  if (item.ownerId === myId) return "owner";
  if (item.assignees.includes(myId)) return "collaborator";
  if (item.reviewerIds.includes(myId)) return "reviewer";
  return null;
}

export interface TodoActionPermissions {
  take: boolean;
  submitReview: boolean;
  approve: boolean;
  reject: boolean;
  block: boolean;
  decide: boolean;
  close: boolean;
  reopen: boolean;
  /** 修改截止日期（仅 owner/creator/admin；需原因，走 `change_due` 动作）。 */
  changeDue: boolean;
  /** 无验收任务可直接完成（有验收人的任务必须走验收流程）。 */
  complete: boolean;
}

/**
 * 动作按钮的**显示门控**（后端 `apply_todo_action` 仍是权威；这里只是“别给点了会被拒的按钮”）。
 *
 * 与后端同一张表（ADR-0026 §5）：阶段 × 角色。任何一边改了规则，两边必须同批改，
 * 否则会出现“按钮在、点了被拒”或“能做的却没按钮”。
 */
export function todoActionPermissions(
  item: StageInput,
  actor: string,
  opts: { isMember: boolean; isAdmin?: boolean },
): TodoActionPermissions {
  const none: TodoActionPermissions = {
    take: false,
    submitReview: false,
    approve: false,
    reject: false,
    block: false,
    decide: false,
    close: false,
    reopen: false,
    changeDue: false,
    complete: false,
  };
  if (!actor || item.model !== "v2" || isBotOwnedTodo(item)) return none;
  const stage = todoStage(item);
  const terminal = stage === "done" || stage === "closed";
  const isCreator = item.creator === actor;
  const isOwner = item.ownerId === actor;
  const isAssignee = item.assignees.includes(actor);
  const isReviewer = item.reviewerIds.includes(actor);
  const isAdmin = !!opts.isAdmin;
  return {
    take: stage === "unclaimed" && opts.isMember,
    submitReview:
      stage === "doing" && (isOwner || isAssignee) && item.reviewerIds.length > 0,
    approve: stage === "review" && isReviewer,
    reject: stage === "review" && isReviewer,
    block:
      (stage === "doing" || stage === "unclaimed") &&
      (isOwner || isAssignee || isCreator || isAdmin),
    decide: stage === "blocked" && (isCreator || isAdmin),
    close: !terminal && (isCreator || isOwner || isAdmin),
    reopen: terminal && opts.isMember,
    // 待验收/待决策阶段改期会换掉当前阶段事件（后端禁止；blocked 改期走 decide）。
    changeDue:
      (stage === "doing" || stage === "unclaimed") && (isCreator || isOwner || isAdmin),
    complete:
      (stage === "doing" || stage === "unclaimed") &&
      item.reviewerIds.length === 0 &&
      opts.isMember,
  };
}

/** 本机时区的今天（`YYYY-MM-DD`）。用本地日历日比较，避免跨时区把截止日算错一天。 */
export function localToday(now: number = Date.now()): string {
  const d = new Date(now);
  const m = `${d.getMonth() + 1}`.padStart(2, "0");
  const day = `${d.getDate()}`.padStart(2, "0");
  return `${d.getFullYear()}-${m}-${day}`;
}

/**
 * 是否已逾期：非终态 + 有截止日 + 本机今天 > 截止日。
 * （旧版 `status==="overdue"` 不在这里判 —— 那是遗留展示，见 `todoStage`。）
 */
export function todoIsOverdue(
  item: Pick<TodoItem, "status" | "dueAt">,
  now: number = Date.now(),
): boolean {
  if (isTodoTerminalStatus(item.status) || !item.dueAt) return false;
  return localToday(now) > item.dueAt;
}

/** 「我的任务」的一个分组条目：任务本身 + 它属于哪个群（跨群视图必须带会话身份）。 */
export interface PersonalTodoItem extends TodoItem {
  /** `group:<groupId>`；与消息层的 conv_id 同形。 */
  convId: string;
  groupId: string;
}

export interface PersonalTodoBuckets {
  /** 待我接手（新责任模型的无主任务，且我是该群成员）。 */
  takeover: PersonalTodoItem[];
  /** 我负责推进（主负责人是我，进行中/阻塞）。 */
  owned: PersonalTodoItem[];
  /** 等我验收。 */
  review: PersonalTodoItem[];
  /** 等我决策（我是发起人且任务阻塞）。 */
  decide: PersonalTodoItem[];
  /** 旧版任务里与我相关的未完成项（保持升级连续性；不进待接手）。 */
  legacy: PersonalTodoItem[];
  /** 我参与的已完成 / 已关闭（默认折叠；含已归档窗口内数据）。 */
  completed: PersonalTodoItem[];
  /**
   * 我参与但当前不需要我行动的任务（v2：我是创建者/协作人/验收人，但不在
   * 待接手/验收/决策/负责的当前动作位）。展示为独立分组，不占“待我处理”徽标。
   */
  participating: PersonalTodoItem[];
}

export interface PersonalBucketsInput {
  items: readonly PersonalTodoItem[];
  myId: string;
  /**
   * 我当前仍是成员的群 id 集合。不传 = 视作全部是成员（纯函数测试用）；
   * 生产必须传，否则“已被移出群的人仍能看到待接手”会变成信息泄漏。
   */
  memberGroupIds?: ReadonlySet<string>;
  /** 我是群主/管理员的群：blocked 任务的决定责任后端允许群主/管理员代行，桶也要看得见。 */
  adminGroupIds?: ReadonlySet<string>;
  now?: number;
}

/**
 * 跨群「我的任务」分组（唯一投影）。
 *
 * 每条任务**只会落进一个分组**（用户 2026-12-14：一人兼任多个角色时不许重复卡片）：
 * 待接手 > 等我验收 > 等我决策 > 我负责 > 旧版 > 已完成。这个优先级就是“我现在
 * 最该做哪一步”：同一人既是发起人又是主负责人时，阻塞态先显示“等我决策”；
 * 验收人是自己时先显示“等我验收”。
 */
export function buildPersonalBuckets(input: PersonalBucketsInput): PersonalTodoBuckets {
  const now = input.now ?? Date.now();
  const buckets: PersonalTodoBuckets = {
    takeover: [],
    owned: [],
    review: [],
    decide: [],
    legacy: [],
    completed: [],
    participating: [],
  };
  const member = (item: PersonalTodoItem): boolean =>
    input.memberGroupIds ? input.memberGroupIds.has(item.groupId) : true;
  for (const item of input.items) {
    // 已退群：所有分组都不再展示该群任务（防信息泄漏）。
    if (input.memberGroupIds && !input.memberGroupIds.has(item.groupId)) continue;
    const role = todoMyRole(item, input.myId);
    if (isTodoTerminalStatus(item.status)) {
      if (!role) continue;
      buckets.completed.push(item);
      continue;
    }
    if (isEffectivelyArchived(item, now)) continue;
    // 「待我接手」= 任何群成员都能看到的无主任务（不必事先是创建者/指派人/验收人）。
    if (item.model === "v2" && todoStage(item) === "unclaimed") {
      if (member(item)) buckets.takeover.push(item);
      continue;
    }
    // 群主/管理员即使不是发起人，也能在后端 decide；待决策桶必须与后端权限同源。
    if (
      item.model === "v2" &&
      todoStage(item) === "blocked" &&
      (item.creator === input.myId || input.adminGroupIds?.has(item.groupId))
    ) {
      buckets.decide.push(item);
      continue;
    }
    if (!role) continue;
    if (item.model !== "v2") {
      buckets.legacy.push(item);
      continue;
    }
    const stage = todoStage(item);
    if (stage === "review" && item.reviewerIds.includes(input.myId)) {
      buckets.review.push(item);
      continue;
    }
    if (item.ownerId === input.myId) {
      buckets.owned.push(item);
      continue;
    }
    buckets.participating.push(item);
  }
  const byDue = (a: PersonalTodoItem, b: PersonalTodoItem): number => {
    const ad = a.dueAt ?? "9999-99-99";
    const bd = b.dueAt ?? "9999-99-99";
    if (ad !== bd) return ad < bd ? -1 : 1;
    return (b.createdAt ?? 0) - (a.createdAt ?? 0);
  };
  buckets.takeover.sort(byDue);
  buckets.owned.sort(byDue);
  buckets.review.sort(byDue);
  buckets.decide.sort(byDue);
  buckets.legacy.sort(byDue);
  buckets.participating.sort(byDue);
  buckets.completed.sort((a, b) => (b.doneAt ?? 0) - (a.doneAt ?? 0));
  return buckets;
}

/** 徽标数字 = 默认视图里“需要我行动”的条目数（已完成只在折叠区，不计数）。 */
export function countPersonalActionItems(buckets: PersonalTodoBuckets): number {
  return (
    buckets.takeover.length +
    buckets.owned.length +
    buckets.review.length +
    buckets.decide.length +
    buckets.legacy.length
  );
}
