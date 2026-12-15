/**
 * 群任务帮助：首次自动展开判定 + 本地 seen 存储（展开即记）。
 * 纯逻辑可被 node --test 直接导入；不依赖 Pinia store。
 */
import type { SafeStorage } from "./safeStorage.ts";

export const TODO_HELP_SEEN_KEY = "gosslan.todoHelp.seen.v1";

export interface TodoHelpAutoInput {
  /** 内嵌面板形态的 open prop（独立窗口不传 open） */
  open: boolean;
  standalone: boolean;
  groupId: string | null;
  /** 本地是否已记录 seen */
  seen: boolean;
  /** 用户从任务卡/通知/我的任务直达某条任务（focus?.seq 存在或 focusTodo() 被调用） */
  hasFocusTarget: boolean;
  /** 正在新建/编辑草稿 */
  draft: boolean;
  /** 看板处于全局加载错误态 */
  loadError: boolean;
  visible: boolean;
  focused: boolean;
}

/**
 * 首次自动展开条件（全部满足才展开）：
 * - 宿主就绪：独立窗 groupId 就绪；内嵌面板 open === true；
 * - 未看过（!seen）；
 * - 没有 focus 目标任务（不遮挡目标任务，也不标 seen）；
 * - 不处于草稿新建态、不处于加载错误态；
 * - 页面/窗口可见且聚焦（避免在系统权限框/切后台时标 seen）。
 * 加载中（firstScreenLoading）不做阻塞：帮助不依赖任务数据。
 */
export function shouldAutoOpenTodoHelp(input: TodoHelpAutoInput): boolean {
  const hostReady = input.standalone ? !!input.groupId : input.open;
  return (
    hostReady &&
    !!input.groupId &&
    !input.seen &&
    !input.hasFocusTarget &&
    !input.draft &&
    !input.loadError &&
    input.visible &&
    input.focused
  );
}

export function readTodoHelpSeen(storage: SafeStorage): boolean {
  try {
    return storage.get(TODO_HELP_SEEN_KEY) === "1";
  } catch {
    return false;
  }
}

/** 展开即记：自动展开与手动点 ? 展开都立即写 seen。 */
export function markTodoHelpSeen(storage: SafeStorage): boolean {
  try {
    return storage.set(TODO_HELP_SEEN_KEY, "1");
  } catch {
    return false;
  }
}
