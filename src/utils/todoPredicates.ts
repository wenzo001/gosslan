/**
 * 「与我相关 / 看板我的 / 可接手」统一谓词（B2）。
 * 默认 memberCanTake=false（旧调用保持原口径）；只有明确传入 true 才计入群内 v2 待接手任务。
 */
import type { TodoItem } from "./todos.ts";
import { todoStage } from "./todoStage.ts";

export interface TodoPredicateOpts {
  memberCanTake?: boolean;
}

export function isTodoRelatedToMe(x: TodoItem, myId: string, opts: TodoPredicateOpts = {}): boolean {
  if (!myId) return false;
  if (
    x.creator === myId ||
    x.ownerId === myId ||
    (x.assignees ?? []).includes(myId) ||
    (x.reviewerIds ?? []).includes(myId)
  ) {
    return true;
  }
  return opts.memberCanTake === true && x.model === "v2" && todoStage(x) === "unclaimed";
}

/** 看板「我的」页签与 isTodoRelatedToMe 同义；调用方按当前群成员关系传 memberCanTake。 */
export function isTodoBoardMine(x: TodoItem, myId: string, opts: TodoPredicateOpts = {}): boolean {
  return isTodoRelatedToMe(x, myId, opts);
}

export function isTodoCanTakeInGroup(
  x: TodoItem & { groupId?: string },
  myId: string,
  memberGroupIds: Set<string>,
): boolean {
  if (!myId) return false;
  const gid = x.groupId ?? "";
  return x.model === "v2" && todoStage(x) === "unclaimed" && gid !== "" && memberGroupIds.has(gid);
}
