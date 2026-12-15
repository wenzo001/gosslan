import { beforeEach, describe, expect, it, vi } from "vitest";
import { computed, h, reactive, ref, type Component } from "vue";
import { flushPromises, mount } from "@vue/test-utils";
import GroupTasksBoard from "./GroupTasksBoard.vue";
import { t } from "@/i18n";
import { storageRemove } from "@/utils/safeStorage";

const apiMock = vi.hoisted(() => ({
  onBotChanged: vi.fn(async () => () => {}),
  listGroupTodoTags: vi.fn(async () => []),
  sendTodoImage: vi.fn(async () => undefined),
  importPickedFile: vi.fn(async () => null),
  readClipboardFilePaths: vi.fn(async () => []),
  saveTodoImageBytes: vi.fn(async () => null),
  todoImageMeta: vi.fn(async () => ({})),
  botList: vi.fn(async () => []),
}));

vi.mock("@/api", () => ({ api: apiMock }));
vi.mock("@tanstack/vue-query", () => ({ useQueryClient: () => ({}) }));
vi.mock("@/utils/botsQuery", () => ({ invalidateBots: vi.fn() }));
vi.mock("@/composables/useBotsQuery", () => ({ useBotsQuery: () => ({ data: ref([]) }) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(async () => null) }));
vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: vi.fn(async () => () => {}),
  }),
}));
vi.mock("@/utils/nowTick", () => ({ useNowMs: () => ref(1_768_464_000_000) }));
vi.mock("@/utils/motion", async () => {
  const { defineComponent, h: hh, ref: r } = await import("vue");
  const tags: Record<string, unknown> = {};
  const motion = new Proxy(tags, {
    get: (target, tag: string) => {
      if (!target[tag]) {
        target[tag] = defineComponent({
          inheritAttrs: false,
          setup(_props, { attrs, slots }) {
            return () => hh(tag, attrs, slots.default?.() as never);
          },
        });
      }
      return target[tag];
    },
  });
  return { motion, useReducedMotion: () => r(true) };
});
vi.mock("@/composables/useMemberProfile", () => ({
  useMemberProfile: () => ({
    memberProfile: (id: string) => ({ name: id, avatar: null, online: false }),
    myId: computed(() => appState.device?.device_id ?? ""),
  }),
}));
vi.mock("@/composables/useMentionContext", () => ({
  useMentionContext: () => ({
    mentionNames: computed(() => []),
    selfMention: computed(() => null),
  }),
}));
vi.mock("@/stores/useImagePreview", () => ({
  useImagePreviewStore: () => ({ open: false, source: null, close: vi.fn(), openGallery: vi.fn() }),
}));
vi.mock("@/stores/useAppStore", () => ({ useAppStore: () => appState }));
vi.mock("@/stores/useChatStore", () => ({ useChatStore: () => chatState }));

const appState = reactive({
  device: { device_id: "me", nickname: "我" },
  isMobile: false,
  taskRedesignEnabled: true,
  boardDropActive: false,
  toast: vi.fn(),
  toastError: vi.fn(),
  setBoardDropActive: vi.fn(),
});
const chatState = reactive({
  groups: [{ id: "g1", name: "项目群", creator: "alice", admins: [], members: ["me", "bob", "alice"] }],
  groupTodoRows: {} as Record<string, unknown[]>,
  groupTodoRowsErrors: {} as Record<string, string>,
  refreshGroups: vi.fn(async () => undefined),
  ensureGroupTodoRows: vi.fn(async () => undefined),
  todosLoadedOnce: vi.fn(() => true),
  createTodo: vi.fn(async () => null),
  updateTodo: vi.fn(async (_groupId: string, _todo: unknown, _patch?: unknown) => undefined),
  sendTodoReply: vi.fn(async () => undefined),
});

function todoMessage(over: Record<string, unknown> = {}) {
  return {
    id: 1,
    msg_id: "m1",
    conv_id: "group:g1",
    sender_id: "alice",
    receiver_id: "g1",
    kind: "todo",
    content: JSON.stringify({
      todo_id: "t1",
      title: "任务一",
      assignees: ["me"],
      status: "doing",
      creator: "alice",
      priority: "normal",
      category: "task",
      number: 1,
      description: "",
      images: [],
      archived: false,
      model: "v2",
      owner_id: "me",
      reviewer_ids: [],
      due_at: "2026-12-20",
      created_at: 1000,
      ...over,
    }),
    ts: 1000,
    seq: 1,
    status: "sent",
  };
}

const BaseModalStub = {
  props: { open: Boolean },
  setup(props: { open: boolean }, { slots }: { slots: Record<string, (() => unknown) | undefined> }) {
    return () =>
      props.open
        ? h(
            "div",
            { "data-modal": "" },
            [
              slots.default?.(),
              slots.footer?.(),
            ].filter(Boolean) as never,
          )
        : null;
  },
};
const buttonStub = (name: string) => ({
  name,
  setup(_: unknown, { slots, attrs }: { slots: { default?: () => unknown }; attrs: Record<string, unknown> }) {
    return () => h("button", { "data-btn": name, ...attrs }, slots.default?.() as never);
  },
});
const TodoDetailDialogStub = {
  props: { open: Boolean },
  emits: ["edit", "close"],
  setup(props: { open: boolean }, { emit }: { emit: (e: string) => void }) {
    return () =>
      props.open
        ? h("button", { "data-detail-edit": "", onClick: () => emit("edit") }, "edit")
        : null;
  },
};
const DateFieldStub = {
  props: { modelValue: String, label: String },
  emits: ["update:modelValue"],
  setup(props: { modelValue: string; label?: string }, { emit }: { emit: (e: string, v: string) => void }) {
    return () =>
      h("input", {
        "data-date-label": props.label ?? "",
        value: props.modelValue,
        onInput: (e: Event) => emit("update:modelValue", (e.target as HTMLInputElement).value),
      });
  },
};
const passthroughStub = {
  setup(_: unknown, { slots }: { slots: { default?: () => unknown } }) {
    return () => h("div", {}, slots.default?.() as never);
  },
};

const stubs: Record<string, Component> = {
  BaseModal: BaseModalStub as unknown as Component,
  TodoDetailDialog: TodoDetailDialogStub as unknown as Component,
  TodoDetailActions: passthroughStub as unknown as Component,
  TodoDetailFields: passthroughStub as unknown as Component,
  TodoAttrDateField: DateFieldStub as unknown as Component,
  TodoPickField: passthroughStub as unknown as Component,
  TodoAttrTypeField: passthroughStub as unknown as Component,
  TodoAttrTagsField: passthroughStub as unknown as Component,
  TodoIconPicker: passthroughStub as unknown as Component,
  TodoImageThumb: passthroughStub as unknown as Component,
  CharCounter: passthroughStub as unknown as Component,
  OverlayScroll: passthroughStub as unknown as Component,
  StateBlock: passthroughStub as unknown as Component,
  GroupTasksHelp: passthroughStub as unknown as Component,
  Icon: passthroughStub as unknown as Component,
  PrimaryBtn: buttonStub("primary") as unknown as Component,
  SecondaryBtn: buttonStub("secondary") as unknown as Component,
  DangerBtn: buttonStub("danger") as unknown as Component,
};

function mountBoard() {
  return mount(GroupTasksBoard, {
    props: { groupId: "g1", open: true },
    global: { stubs },
  });
}

async function openDraftForEdit(w: ReturnType<typeof mountBoard>) {
  const row = w.find('[data-todo-row="t1"] button');
    expect(row.exists()).toBe(true);
  await row.trigger("click");
  await flushPromises();
  const edit = w.find("[data-detail-edit]");
  expect(edit.exists()).toBe(true);
  await edit.trigger("click");
  await flushPromises();
}

describe("GroupTasksBoard.saveDraft 原子保存（T4/B3）", () => {
  beforeEach(() => {
    appState.taskRedesignEnabled = true;
    appState.isMobile = false;
    appState.toast.mockReset();
    appState.toastError.mockReset();
    chatState.groups = [{ id: "g1", name: "项目群", creator: "alice", admins: [], members: ["me", "bob", "alice"] }];
    chatState.groupTodoRows = { "group:g1": [todoMessage()] };
    chatState.groupTodoRowsErrors = {};
    chatState.refreshGroups.mockReset();
    chatState.refreshGroups.mockResolvedValue(undefined);
    chatState.updateTodo.mockReset();
    chatState.updateTodo.mockResolvedValue(undefined);
    chatState.createTodo.mockReset();
    chatState.createTodo.mockResolvedValue(null);
    apiMock.listGroupTodoTags.mockReset();
    apiMock.listGroupTodoTags.mockResolvedValue([]);
    apiMock.sendTodoImage.mockReset();
    apiMock.sendTodoImage.mockResolvedValue(undefined);
    storageRemove("gosslan.todoHelp.seen.v1");
  });

  it("只改截止日：先弹原因框不落库；确认后一次原子提交（含其余字段与 dueAt）并关闭草稿", async () => {
    const w = mountBoard();
    await flushPromises();
    await openDraftForEdit(w);

    const due = w.findAll("input[data-date-label]")[0];
    expect(due.exists()).toBe(true);
    await due.setValue("2026-12-25");
    const save = w.findAll("button").find((b) => b.text().includes(t("todo.save")));
    expect(save).toBeTruthy();
    await save!.trigger("click");
    await flushPromises();

    expect(chatState.updateTodo).not.toHaveBeenCalled();
    const reason = w.findAll("textarea").find((x) => x.attributes("aria-label") === t("todo.actionReasonLabel"));
    expect(reason).toBeTruthy();
    await reason!.setValue("客户延期");
    const confirm = w.findAll("button").find((b) => b.text().includes(t("todo.action.changeDue")));
    expect(confirm).toBeTruthy();
    await confirm!.trigger("click");
    await flushPromises();

    expect(chatState.updateTodo).toHaveBeenCalledTimes(1);
    const [gid, todo, patch] = chatState.updateTodo.mock.calls[0] as unknown as [string, unknown, Record<string, unknown>];
    expect(gid).toBe("g1");
    expect((todo as { todoId: string }).todoId).toBe("t1");
    expect(patch).toMatchObject({
      action: "change_due",
      eventNote: "客户延期",
      dueAt: "2026-12-25",
      title: "任务一",
      assignees: ["me"],
      description: "",
      priority: "normal",
      category: "task",
    });
    expect(appState.toast).toHaveBeenCalledWith(t("todo.actionDone"), "success");
    expect(w.findAll("button").some((b) => b.text().includes(t("todo.save")))).toBe(false);
    w.unmount();
  });

  it("原因框取消：不落库、保留草稿（已改截止日仍在）", async () => {
    const w = mountBoard();
    await flushPromises();
    await openDraftForEdit(w);
    const due = w.findAll("input[data-date-label]")[0];
    await due.setValue("2026-12-26");
    const save = w.findAll("button").find((b) => b.text().includes(t("todo.save")));
    await save!.trigger("click");
    await flushPromises();
    expect(chatState.updateTodo).not.toHaveBeenCalled();
    const cancels = w.findAll("button").filter((b) => b.text().includes(t("common.cancel")));
    expect(cancels.length).toBeGreaterThan(0);
    await cancels[cancels.length - 1].trigger("click");
    await flushPromises();
    expect(chatState.updateTodo).not.toHaveBeenCalled();
    const dueAfter = w.findAll("input[data-date-label]")[0];
    expect((dueAfter.element as HTMLInputElement).value).toBe("2026-12-26");
    expect(w.findAll("button").some((b) => b.text().includes(t("todo.save")))).toBe(true);
    w.unmount();
  });

  it("确认失败：保留原因框与草稿、toastError；再次确认成功才落库并关闭", async () => {
    chatState.updateTodo.mockRejectedValueOnce(new Error("permission denied"));
    const w = mountBoard();
    await flushPromises();
    await openDraftForEdit(w);
    const due = w.findAll("input[data-date-label]")[0];
    await due.setValue("2026-12-27");
    await w.findAll("button").find((b) => b.text().includes(t("todo.save")))!.trigger("click");
    await flushPromises();
    const reason = w.findAll("textarea").find((x) => x.attributes("aria-label") === t("todo.actionReasonLabel"))!;
    await reason.setValue("原因");
    const confirm = w.findAll("button").find((b) => b.text().includes(t("todo.action.changeDue")))!;
    await confirm.trigger("click");
    await flushPromises();
    expect(chatState.updateTodo).toHaveBeenCalledTimes(1);
    expect(appState.toastError).toHaveBeenCalled();
    expect(w.findAll("textarea").some((x) => x.attributes("aria-label") === t("todo.actionReasonLabel"))).toBe(true);
    expect(w.findAll("button").some((b) => b.text().includes(t("todo.save")))).toBe(true);

    chatState.updateTodo.mockResolvedValueOnce(undefined);
    await w.findAll("button").find((b) => b.text().includes(t("todo.action.changeDue")))!.trigger("click");
    await flushPromises();
    expect(chatState.updateTodo).toHaveBeenCalledTimes(2);
    expect(w.findAll("button").some((b) => b.text().includes(t("todo.save")))).toBe(false);
    w.unmount();
  });

  it("清空标题保存：提示必填、不落库、保留草稿与保存按钮", async () => {
    const w = mountBoard();
    await flushPromises();
    await openDraftForEdit(w);
    const titleInput = w.find("input:not([data-date-label])");
    await titleInput.setValue("   ");
    await w.findAll("button").find((b) => b.text().includes(t("todo.save")))!.trigger("click");
    await flushPromises();
    expect(chatState.updateTodo).not.toHaveBeenCalled();
    expect(appState.toast).toHaveBeenCalledWith(t("todo.needTitle"), "error");
    expect(w.findAll("button").some((b) => b.text().includes(t("todo.save")))).toBe(true);
    w.unmount();
  });

  it("只改截止日但无改期权限：截止日字段锁定（disabled）且不弹原因框", async () => {
    // owner 不是我、creator 不是我、不是群主/管理员 ⇒ changeDue 权限为 false ⇒ 截止日字段锁定
    chatState.groupTodoRows = {
      "group:g1": [todoMessage({ owner_id: "bob", assignees: ["bob"] })],
    };
    const w = mountBoard();
    await flushPromises();
    await openDraftForEdit(w);
    const due = w.findAll("input[data-date-label]")[0];
    expect((due.element as HTMLInputElement).disabled).toBe(true);
    expect(w.findAll("textarea").some((x) => x.attributes("aria-label") === t("todo.actionReasonLabel"))).toBe(false);
    w.unmount();
  });

  it("编辑期间任务被删：保存被拦、提示已删除、不落库并保留草稿", async () => {
    const w = mountBoard();
    await flushPromises();
    await openDraftForEdit(w);
    const titleInput = w.find("input:not([data-date-label])");
    expect(titleInput.exists()).toBe(true);
    await titleInput.setValue("任务一改");
    chatState.groupTodoRows = { "group:g1": [] };
    await w.findAll("button").find((b) => b.text().includes(t("todo.save")))!.trigger("click");
    await flushPromises();
    expect(chatState.updateTodo).not.toHaveBeenCalled();
    expect(appState.toast).toHaveBeenCalledWith(t("todo.alreadyDeleted"), "error");
    expect(w.findAll("button").some((b) => b.text().includes(t("todo.save")))).toBe(true);
    w.unmount();
  });

  it("只改标题（非截止日）：直接保存，不弹原因框", async () => {
    const w = mountBoard();
    await flushPromises();
    await openDraftForEdit(w);
    const titleInput = w.find("input:not([data-date-label])");
    expect(titleInput.exists()).toBe(true);
    await titleInput.setValue("任务一改");
    await w.findAll("button").find((b) => b.text().includes(t("todo.save")))!.trigger("click");
    await flushPromises();
    expect(chatState.updateTodo).toHaveBeenCalledTimes(1);
    const patch = chatState.updateTodo.mock.calls[0][2] as unknown as Record<string, unknown>;
    expect(patch.title).toBe("任务一改");
    expect(patch.action).toBeUndefined();
    expect(w.findAll("textarea").some((x) => x.attributes("aria-label") === t("todo.actionReasonLabel"))).toBe(false);
    w.unmount();
  });
});
