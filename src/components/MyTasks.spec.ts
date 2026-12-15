import { beforeEach, describe, expect, it, vi } from "vitest";
import { h, reactive, type Component } from "vue";
import { flushPromises, mount } from "@vue/test-utils";
import MyTasks from "./MyTasks.vue";
import { t } from "@/i18n";
import { makeTodo } from "@/utils/testFixtures/todo.ts";

const apiMock = vi.hoisted(() => ({
  requestGroupTodoFocus: vi.fn(async () => undefined),
  openGroupTodosWindow: vi.fn(async () => undefined),
}));
const launchAuxWindow = vi.hoisted(() => vi.fn(async () => undefined));
const emitOpenConversation = vi.hoisted(() => vi.fn());
const emitOpenTask = vi.hoisted(() => vi.fn());

vi.mock("@/api", () => ({ api: apiMock }));
vi.mock("@/composables/useWindowLauncher", () => ({ launchAuxWindow }));
vi.mock("@/utils/appActions", () => ({ emitOpenConversation, emitOpenTask }));
vi.mock("@/stores/useAppStore", () => ({ useAppStore: () => appState }));
vi.mock("@/stores/useChatStore", () => ({ useChatStore: () => chatState }));

const appState = reactive({
  myTasksOpen: false,
  isMobile: false,
  device: { device_id: "me", nickname: "我" } as { device_id: string; nickname: string } | null,
  toast: vi.fn(),
  toastError: vi.fn(),
  closeMyTasks: vi.fn(),
  setMobileView: vi.fn(),
});

const chatState = reactive({
  personalTodos: {
    takeover: [] as ReturnType<typeof personal>[],
    review: [] as ReturnType<typeof personal>[],
    decide: [] as ReturnType<typeof personal>[],
    owned: [] as ReturnType<typeof personal>[],
    legacy: [] as ReturnType<typeof personal>[],
    participating: [] as ReturnType<typeof personal>[],
    completed: [] as ReturnType<typeof personal>[],
  },
  conversations: [{ id: "group:g1", kind: "group" }],
  groups: [{ id: "g1", name: "项目群" }],
  groupTodoRows: {} as Record<string, unknown>,
  groupTodoRowsErrors: {} as Record<string, string>,
  refreshOpenTodos: vi.fn(async () => undefined),
  updateTodo: vi.fn(async (_groupId: string, _item: unknown, _patch?: unknown) => undefined),
  openConversation: vi.fn(async () => undefined),
});

function personal(over: Record<string, unknown> = {}) {
  return {
    ...makeTodo({
      todoId: "t1",
      title: "任务一",
      assignees: ["bob"],
      creator: "alice",
      ownerId: null,
      status: "todo",
      dueAt: "2026-12-20",
      ...over,
    }),
    convId: "group:g1",
    groupId: "g1",
  };
}

const stubs: Record<string, Component> = {
  BaseModal: ({
    props: { open: Boolean },
    setup(props: { open: boolean }, { slots }: { slots: { default?: () => unknown } }) {
      return () => (props.open ? h("div", { "data-base-modal": "" }, slots.default?.() as never) : null);
    },
  }) as unknown as Component,
  OverlayScroll: ({
    setup(_: unknown, { slots }: { slots: { default?: () => unknown } }) {
      return () => h("div", { "data-scroll": "" }, slots.default?.() as never);
    },
  }) as unknown as Component,
  Icon: ({
    setup() {
      return () => h("span", { "data-icon": "" });
    },
  }) as unknown as Component,
};

function mountMyTasks() {
  return mount(MyTasks, { global: { stubs } });
}

function rowButtons(w: ReturnType<typeof mountMyTasks>) {
  return w.findAll("button").filter((b) => (b.attributes("aria-label") ?? "").startsWith(t("todo.myTasks.open")));
}
function takeButtons(w: ReturnType<typeof mountMyTasks>) {
  return w.findAll("button").filter((b) => (b.attributes("aria-label") ?? "").startsWith(t("todo.myTasks.take") + ": "));
}

describe("MyTasks 行为（T4）", () => {
  beforeEach(() => {
    appState.myTasksOpen = false;
    appState.isMobile = false;
    appState.device = { device_id: "me", nickname: "我" };
    appState.toast.mockReset();
    appState.toastError.mockReset();
    appState.closeMyTasks.mockReset();
    appState.setMobileView.mockReset();
    chatState.personalTodos = {
      takeover: [],
      review: [],
      decide: [],
      owned: [],
      legacy: [],
      participating: [],
      completed: [],
    };
    chatState.conversations = [{ id: "group:g1", kind: "group" }];
    chatState.groups = [{ id: "g1", name: "项目群" }];
    chatState.groupTodoRows = { "group:g1": [] };
    chatState.groupTodoRowsErrors = {};
    chatState.refreshOpenTodos.mockReset();
    chatState.refreshOpenTodos.mockResolvedValue(undefined);
    chatState.updateTodo.mockReset();
    chatState.updateTodo.mockResolvedValue(undefined);
    chatState.openConversation.mockReset();
    chatState.openConversation.mockResolvedValue(undefined);
    apiMock.requestGroupTodoFocus.mockReset();
    apiMock.requestGroupTodoFocus.mockResolvedValue(undefined);
    launchAuxWindow.mockReset();
    launchAuxWindow.mockResolvedValue(undefined);
    emitOpenConversation.mockReset();
    emitOpenTask.mockReset();
  });

  it("面板打开触发一次全表补读；读取失败显示错误块，点重试再次 refreshOpenTodos", async () => {
    chatState.groupTodoRowsErrors = { g1: "boom" };
    const w = mountMyTasks();
    expect(chatState.refreshOpenTodos).not.toHaveBeenCalled();
    appState.myTasksOpen = true;
    await flushPromises();
    expect(chatState.refreshOpenTodos).toHaveBeenCalledTimes(1);
    const retry = w.findAll("button").find((b) => b.text().includes(t("common.retry")));
    expect(retry).toBeTruthy();
    await retry!.trigger("click");
    expect(chatState.refreshOpenTodos).toHaveBeenCalledTimes(2);
    w.unmount();
  });

  it("桌面打开任务：投递详情目标 → 启动独立任务窗 → 关闭面板；失败弹 openFail", async () => {
    chatState.personalTodos.takeover = [personal()];
    const w = mountMyTasks();
    appState.myTasksOpen = true;
    await flushPromises();
    const row = rowButtons(w)[0];
    expect(row).toBeTruthy();
    await row.trigger("click");
    await flushPromises();
    expect(apiMock.requestGroupTodoFocus).toHaveBeenCalledWith("g1", "t1", "detail");
    expect(launchAuxWindow).toHaveBeenCalledTimes(1);
    expect(appState.closeMyTasks).toHaveBeenCalledTimes(1);

    launchAuxWindow.mockRejectedValueOnce(new Error("window failed"));
    await row.trigger("click");
    await flushPromises();
    expect(appState.toast).toHaveBeenCalledWith(t("todo.myTasks.openFail"), "error");
    w.unmount();
  });

  it("接手：单飞只发一次 updateTodo，成功后 toast；失败 toastError 并恢复可再次接手", async () => {
    chatState.personalTodos.takeover = [personal({ todoId: "t-take" })];
    let release!: () => void;
    const gate = new Promise<void>((res) => {
      release = res;
    });
    chatState.updateTodo.mockReturnValueOnce(gate as never);
    const w = mountMyTasks();
    appState.myTasksOpen = true;
    await flushPromises();
    let btn = takeButtons(w)[0];
    await btn.trigger("click");
    await btn.trigger("click");
    expect(chatState.updateTodo).toHaveBeenCalledTimes(1);
    expect(chatState.updateTodo).toHaveBeenCalledWith("g1", expect.objectContaining({ todoId: "t-take" }), {
      action: "take",
    });
    release();
    await flushPromises();
    expect(appState.toast).toHaveBeenCalledWith(t("todo.myTasks.taken"), "success");

    chatState.updateTodo.mockRejectedValueOnce(new Error("forbidden"));
    btn = takeButtons(w)[0];
    await btn.trigger("click");
    await flushPromises();
    expect(appState.toastError).toHaveBeenCalled();
    expect(btn.attributes("disabled")).toBeUndefined();
    chatState.updateTodo.mockResolvedValueOnce(undefined);
    await btn.trigger("click");
    await flushPromises();
    expect(chatState.updateTodo).toHaveBeenCalledTimes(3);
    w.unmount();
  });

  it("全表读取失败后点重试：成功回填后错误块消失并显示任务行", async () => {
    chatState.groupTodoRowsErrors = { g1: "boom" };
    const w = mountMyTasks();
    appState.myTasksOpen = true;
    await flushPromises();
    expect(w.text()).toContain(t("todo.myTasks.loadFail"));
    const retry = w.findAll("button").find((b) => b.text().includes(t("common.retry")));
    expect(retry).toBeTruthy();
    chatState.refreshOpenTodos.mockImplementationOnce(async () => {
      chatState.groupTodoRowsErrors = {};
      chatState.groupTodoRows = { "group:g1": [] };
      chatState.personalTodos.takeover = [personal({ todoId: "t-retry" })];
    });
    await retry!.trigger("click");
    await flushPromises();
    expect(w.text()).not.toContain(t("todo.myTasks.loadFail"));
    expect(rowButtons(w).length).toBe(1);
    w.unmount();
  });

  it("移动端打开：切聊天视图 → 打开会话 → 等落定后投递任务焦点 → 关面板", async () => {
    appState.isMobile = true;
    chatState.personalTodos.owned = [personal({ todoId: "t-mobile", ownerId: "me" })];
    let release!: () => void;
    chatState.openConversation.mockReturnValueOnce(
      new Promise<void>((res) => {
        release = res;
      }) as never,
    );
    const w = mountMyTasks();
    appState.myTasksOpen = true;
    await flushPromises();
    const row = rowButtons(w)[0];
    await row.trigger("click");
    expect(appState.setMobileView).toHaveBeenCalledWith("chat");
    expect(emitOpenConversation).toHaveBeenCalledWith("group:g1", "");
    expect(emitOpenTask).not.toHaveBeenCalled();
    release();
    await flushPromises();
    expect(emitOpenTask).toHaveBeenCalledWith({ convId: "group:g1", todoId: "t-mobile" });
    expect(appState.closeMyTasks).toHaveBeenCalled();
    w.unmount();
  });
});
