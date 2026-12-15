/**
 * T5：TodoItem / TodoEventCtx 测试夹具工厂（仅测试引用；带 `.fixture` 语义不入生产依赖）。
 */
import type { TodoEventCtx, TodoItem } from "../todos.ts";

export function makeTodo(over: Partial<TodoItem> = {}): TodoItem {
  return {
    todoId: "t1",
    title: "task",
    assignees: [],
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
    ownerId: "alice",
    reviewerIds: [],
    dueAt: null,
    model: "v2",
    event: null,
    ...over,
  };
}

export function makeTodoEvent(
  type: TodoEventCtx["type"],
  over: Partial<TodoEventCtx> = {},
): TodoEventCtx {
  return {
    actionId: "",
    type,
    note: "",
    prevOwnerId: null,
    prevAssignees: [],
    prevReviewerIds: [],
    ...over,
  };
}
