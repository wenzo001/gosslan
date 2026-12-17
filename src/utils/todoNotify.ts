/**
 * 群任务**事件通知**的纯判据（ADR-0026 S4）。
 *
 * 职责边界：只回答两件事 ——
 *   ① 这条 `todo_update` 的收件人里有没有我；
 *   ② 通知正文该说哪一句（事件类型 + 标题）。
 * 真正的去重/免打扰/合并/点击落点仍在 `stores/chat/notifications.ts`。
 *
 * 为什么需要它：通知必须在**收到消息那一刻**就判定（客户端对比前后定义在离线补发/
 * 乱序/多端并发下不可靠）。事件由后端写进 `TodoPayload.event`，这里只按
 * 「事件类型 + 新定义 + 事件里带的前值」算收件人，结果才是确定性的。
 */
import type { MessageRecord } from "@/types";
import { parseTodo, type TodoItem } from "./todos.ts";

/** 一条任务事件通知的收件人集合（不含操作者；操作者由调用方按 sender 排除）。 */
export function todoEventRecipients(item: TodoItem): Set<string> {
  const out = new Set<string>();
  const event = item.event;
  if (!event) return out;
  const add = (...ids: Array<string | null | undefined>) => {
    for (const id of ids) if (id) out.add(id);
  };
  const reviewers = item.reviewerIds;
  const assignees = item.assignees;
  switch (event.type) {
    case "taken":
    case "assigned":
    case "reassigned":
      // 发起人 + 新旧主负责人 + 受影响协作人。
      add(item.creator, item.ownerId, event.prevOwnerId);
      add(...assignees, ...event.prevAssignees);
      add(...reviewers);
      add(...event.prevReviewerIds);
      break;
    case "due_changed":
      add(item.creator, item.ownerId, event.prevOwnerId);
      // 改期可能和改派/改验收人同批保存：被移出的旧协作人/旧验收人也要知道。
      add(...assignees, ...reviewers);
      add(...event.prevAssignees, ...event.prevReviewerIds);
      break;
    case "blocked":
      // 决策责任是发起人；主负责人要在场。
      // 验收人也要在场（确认框文案承诺“负责人和验收人都会收到通知”）。
      add(item.creator, item.ownerId, ...assignees, ...reviewers);
      break;
    case "decided":
      add(item.ownerId, item.creator, event.prevOwnerId);
      add(...assignees, ...reviewers);
      break;
    case "review_requested":
      // 只通知当前验收人：被替换掉的旧验收人不再通知，否则会收到
      // 「有任务等你验收」这句与实际身份不符的文案。
      add(...reviewers);
      break;
    case "review_approved":
    case "review_rejected":
      add(item.ownerId, item.creator);
      add(...reviewers, ...assignees);
      break;
    case "completed":
    case "closed":
      add(item.creator, item.ownerId);
      add(...reviewers, ...assignees);
      break;
    case "reopened":
      add(item.creator, item.ownerId);
      add(...reviewers, ...assignees);
      break;
  }
  return out;
}

/**
 * 这条消息是否该通知“我”（任务事件版）。
 *
 * fail-closed：kind 不是 `todo_update`、载荷读不出、没有事件、我不在收件人里 ⇒ false。
 * 操作者（sender）由调用方在更外层排除，这里再兜一层（防调用点漏掉）。
 */
export function todoEventConcernsMe(
  rec: MessageRecord,
  myId: string,
): boolean {
  if (!myId || rec.sender_id === myId) return false;
  if (rec.kind !== "todo_update") return false;
  const item = parseTodo(rec);
  if (!item || !item.event) return false;
  return todoEventRecipients(item).has(myId);
}

/**
 * 通知去重键：优先用后端生成的 `actionId`；旧事件载荷没有 id 时用
 * 「类型 + 前值快照 + 原因」拼一个稳定键（普通编辑沿用时键不变，不会重放通知）。
 */
/**
 * 这条载荷是不是一次**新动作**（只有新动作才允许触发任务事件通知）。
 * 后端普通编辑/空改动 assign 会清空 action_id；历史载荷没有 action_id 也按“不是新动作”处理，
 * 通知入口只认 actionId 非空（避免把旧事件/重复保存重放成通知）。
 */
export function isNewTodoActionEvent(item: Pick<TodoItem, "event">): boolean {
  return !!item.event?.actionId;
}

export function todoEventActionKey(item: Pick<TodoItem, "event">): string {
  const e = item.event;
  if (!e) return "";
  if (e.actionId) return e.actionId;
  return [e.type, e.prevOwnerId ?? "", e.prevAssignees.join(","), e.note].join("|");
}

/** 事件 → 通知正文里那句“发生了什么”。调用方把 `tr` 传进来（纯函数不依赖 i18n 全局）。 */
export function todoEventText(
  item: Pick<TodoItem, "title" | "event">,
  tr: (key: string, params?: Record<string, string | number>) => string,
): string {
  const type = item.event?.type;
  const title = item.title || tr("todo.untitled");
  if (!type) return "";
  return tr(`todo.notify.${type}`, { title });
}
