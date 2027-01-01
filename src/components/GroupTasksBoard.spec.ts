import { beforeEach, describe, expect, it, vi } from "vitest";
import { computed, h, reactive, ref, type Component } from "vue";
import { flushPromises, mount } from "@vue/test-utils";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import GroupTasksBoard from "./GroupTasksBoard.vue";
import { t } from "@/i18n";
import { storageGet, storageRemove, storageSet } from "@/utils/safeStorage";
import {
  clearAllPendingShipStorage,
  loadPendingShip,
  pendingShipEntryKey,
  readPendingShipMark,
  togglePendingShipMark,
} from "@/utils/todoPendingShip";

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
  deleteTodoReply: vi.fn(async () => undefined),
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
const SettingsSelectStub = {
  props: { modelValue: String, options: Array, selectLabel: String, triggerClass: String },
  emits: ["update:modelValue"],
  setup(props: { modelValue?: string; options?: { value: string; label: string }[]; selectLabel?: string }, { emit }: { emit: (e: string, v: string) => void }) {
    return () =>
      h(
        "select",
        {
          "data-stage-filter": "",
          "aria-label": props.selectLabel,
          value: props.modelValue,
          onChange: (e: Event) => emit("update:modelValue", (e.target as HTMLSelectElement).value),
        },
        (props.options ?? []).map((o) => h("option", { value: o.value }, o.label)),
      );
  },
};
const StateBlockStub = {
  props: { kind: String, title: String, detail: String, retryLabel: String },
  setup(props: { kind?: string; title?: string }) {
    return () => h("div", { "data-state-block": props.kind ?? "", "data-title": props.title ?? "" });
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
  StateBlock: StateBlockStub as unknown as Component,
  SettingsSelect: SettingsSelectStub as unknown as Component,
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

describe("群任务看板体验改进（2026-12-15：主视图/次级筛选/折叠/行内阶段动作/本机待提测）", () => {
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
    clearAllPendingShipStorage();
  });

  it("整张任务卡可点开详情：左侧图标/编号等非按钮区有效，行内动作按钮点击不误开详情", async () => {
    const w = mountBoard();
    await flushPromises();
    expect(w.find("[data-detail-edit]").exists()).toBe(false);

    const row = w.find('[data-todo-row="t1"]');
    const mark = row.find("[data-todo-pending-ship]");
    expect(mark.exists()).toBe(true);

    // 行内真按钮：只执行自己的动作（个人标记），不触发整行打开详情。
    await mark.trigger("click");
    await flushPromises();
    expect(w.find("[data-detail-edit]").exists()).toBe(false);

    // 行列容器本身的空白/非按钮区域（图标、编号、阶段胶囊等）→ 打开详情。
    await row.trigger("click");
    await flushPromises();
    expect(w.find("[data-detail-edit]").exists()).toBe(true);
    w.unmount();
  });

  it("已归档任务行同样整卡可点开详情", async () => {
    chatState.groupTodoRows = {
      "group:g1": [todoMessage({ todo_id: "t3", status: "done", archived: true })],
    };
    const w = mountBoard();
    await flushPromises();
    await w.find('[data-filter="archived"]').trigger("click");
    await flushPromises();
    const row = w.find('[data-todo-row="t3"]');
    expect(row.exists()).toBe(true);
    await row.trigger("click");
    await flushPromises();
    expect(w.find("[data-detail-edit]").exists()).toBe(true);
    w.unmount();
  });

  it("主视图：默认「待我处理」只列与我相关的任务；切「全部任务」列出全部活动任务；已归档单独入口", async () => {
    chatState.groupTodoRows = {
      "group:g1": [
        todoMessage(), // t1 owner=me → 待我处理
        todoMessage({ todo_id: "t2", owner_id: "bob", assignees: ["bob"], creator: "alice" }),
        todoMessage({ todo_id: "t3", status: "done", archived: true }),
      ],
    };
    const w = mountBoard();
    await flushPromises();
    expect(w.find('[data-filter="mine"]').attributes("aria-selected")).toBe("true");
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(true);
    expect(w.find('[data-todo-row="t2"]').exists()).toBe(false);

    await w.find('[data-filter="all"]').trigger("click");
    await flushPromises();
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(true);
    expect(w.find('[data-todo-row="t2"]').exists()).toBe(true);
    expect(w.find('[data-todo-row="t3"]').exists()).toBe(false); // 活动视图不含已归档

    await w.find('[data-filter="archived"]').trigger("click");
    await flushPromises();
    expect(w.find('[data-todo-row="t3"]').exists()).toBe(true);
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(false);
    w.unmount();
  });

  it("切换主视图会复位次级筛选，上一屏的「我创建/阶段/仅我可见分类」不会把新 Tab 筛成空", async () => {
    chatState.groupTodoRows = {
      "group:g1": [
        todoMessage(), // t1 creator=alice owner=me
        todoMessage({ todo_id: "t2", creator: "me", owner_id: "me", status: "done" }),
      ],
    };
    const w = mountBoard();
    await flushPromises();
    await w.find('[data-filter="all"]').trigger("click");
    await flushPromises();
    await w.find("[data-filter-created]").trigger("click");
    await w.find("select[data-stage-filter]").setValue("done");
    await w.find('[data-filter-progress="done"]').trigger("click");
    await flushPromises();
    expect(w.find("[data-filter-created]").attributes("aria-pressed")).toBe("true");
    expect((w.find("select[data-stage-filter]").element as HTMLSelectElement).value).toBe("done");
    expect(w.find('[data-filter-progress="done"]').attributes("aria-pressed")).toBe("true");

    await w.find('[data-filter="mine"]').trigger("click");
    await flushPromises();
    expect(w.find("[data-filter-created]").attributes("aria-pressed")).toBe("false");
    expect((w.find("select[data-stage-filter]").element as HTMLSelectElement).value).toBe("any");
    expect(w.find('[data-filter-progress="done"]').attributes("aria-pressed")).toBe("false");
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(true);
    w.unmount();
  });

  it("次级筛选：我创建的 / 阶段 可叠加；不改变任务本身或共享状态", async () => {
    chatState.groupTodoRows = {
      "group:g1": [
        todoMessage(), // t1 creator=alice owner=me doing
        todoMessage({ todo_id: "t2", creator: "me", owner_id: "me", status: "done" }),
      ],
    };
    const w = mountBoard();
    await flushPromises();
    await w.find('[data-filter="all"]').trigger("click");
    await flushPromises();
    expect(w.findAll("[data-todo-row]").length).toBe(2);

    await w.find("[data-filter-created]").trigger("click");
    await flushPromises();
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(false);
    expect(w.find('[data-todo-row="t2"]').exists()).toBe(true);
    expect(w.find("[data-filter-created]").attributes("aria-pressed")).toBe("true");

    await w.find("[data-filter-created]").trigger("click");
    const stage = w.find("select[data-stage-filter]");
    await stage.setValue("done");
    await flushPromises();
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(false);
    expect(w.find('[data-todo-row="t2"]').exists()).toBe(true);
    expect(chatState.updateTodo).not.toHaveBeenCalled();
    w.unmount();
  });

  it("分组标题可折叠：aria-expanded 随点击切换，折叠后行不渲染但计数仍在；再次点击恢复", async () => {
    const w = mountBoard();
    await flushPromises();
    const toggle = w.find('[data-group-toggle="stage:doing"]');
    expect(toggle.exists()).toBe(true);
    expect(toggle.attributes("aria-expanded")).toBe("true");
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(true);

    await toggle.trigger("click");
    await flushPromises();
    expect(w.find('[data-group-toggle="stage:doing"]').attributes("aria-expanded")).toBe("false");
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(false);
    expect(w.find('[data-group-toggle="stage:doing"]').text()).toContain(t("todo.groupCount", { n: 1 }));

    await w.find('[data-group-toggle="stage:doing"]').trigger("click");
    await flushPromises();
    expect(w.find('[data-group-toggle="stage:doing"]').attributes("aria-expanded")).toBe("true");
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(true);
    w.unmount();
  });

  it("行内阶段动作：有验收人时显示「提交验收」并调用既有动作，不再出现会绕过验收的完成勾号", async () => {
    chatState.groupTodoRows = { "group:g1": [todoMessage({ reviewer_ids: ["bob"] })] };
    const w = mountBoard();
    await flushPromises();
    const action = w.find("[data-todo-row-action]");
    expect(action.exists()).toBe(true);
    expect(action.text()).toContain(t("todo.action.submitReview"));
    expect(w.findAll("button").some((b) => b.attributes("title") === t("todo.complete"))).toBe(false);
    await action.trigger("click");
    await flushPromises();
    expect(chatState.updateTodo).toHaveBeenCalledTimes(1);
    expect(chatState.updateTodo.mock.calls[0][2]).toMatchObject({ action: "submit_review" });
    w.unmount();
  });

  it("行内阶段动作：无权限/无关时隐藏；旧版任务保留直接完成但文案为「完成任务」", async () => {
    chatState.groupTodoRows = {
      "group:g1": [
        todoMessage({ todo_id: "t-other", owner_id: "bob", assignees: ["bob"], creator: "alice", reviewer_ids: ["carol"] }),
        todoMessage({ todo_id: "t-legacy", model: "", status: "doing", owner_id: "me", assignees: ["me"] }),
      ],
    };
    const w = mountBoard();
    await flushPromises();
    await w.find('[data-filter="all"]').trigger("click");
    await flushPromises();
    const other = w.find('[data-todo-row="t-other"]');
    expect(other.find("[data-todo-row-action]").exists()).toBe(false);
    const legacy = w.find('[data-todo-row="t-legacy"]');
    const action = legacy.find("[data-todo-row-action]");
    expect(action.exists()).toBe(true);
    expect(action.text()).toContain(t("todo.completeTask"));
    await action.trigger("click");
    await flushPromises();
    // 旧版任务没有责任模型动作：必须走 status patch，action="complete" 会被后端拒绝。
    expect(chatState.updateTodo.mock.calls[0][2]).toMatchObject({ status: "done" });
    expect(chatState.updateTodo.mock.calls[0][2]).not.toHaveProperty("action");
    w.unmount();
  });

  it("本机个人标记：仅我可见（还没做 / 做完了）、不改共享状态、分类筛选与空态", async () => {
    const w = mountBoard();
    await flushPromises();
    const mark = w.find("[data-todo-pending-ship]");
    expect(mark.exists()).toBe(true);
    expect(mark.attributes("aria-pressed")).toBe("false");
    // 行上动作写「标记为已做完」，而不是含糊的状态词；提示里再带一次「还没做」与隐私说明。
    expect(mark.text()).toContain(t("todo.myProgress.markAction"));
    expect(mark.attributes("title")).toBe(`${t("todo.myProgress.off")} · ${t("todo.myProgress.offTitle")}`);
    const progressGroup = w.find("[data-filter-progress-group]");
    expect(progressGroup.text()).toContain(t("todo.myProgress.groupTitle"));
    expect(progressGroup.find("[data-progress-group-explain]").text()).toBe(t("todo.myProgress.explain"));
    expect(progressGroup.find("[data-progress-group-title]").text()).toContain(t("todo.myProgress.groupTitle"));
    await mark.trigger("click");
    await flushPromises();
    expect(w.find("[data-todo-pending-ship]").attributes("aria-pressed")).toBe("true");
    expect(w.find("[data-todo-pending-ship]").text()).toContain(t("todo.myProgress.on"));
    expect(appState.toast).toHaveBeenLastCalledWith(t("todo.myProgress.markActionTitle"), "success");
    // 选中态用主题强调色，不用成功绿/警告黄（避免看起来像共享任务已完成）
    expect(w.find("[data-todo-pending-ship]").classes().join(" ")).toContain("primary-light");
    expect(storageGet(pendingShipEntryKey("me", "g1", "t1"))).not.toBeNull();
    expect(Object.prototype.hasOwnProperty.call(loadPendingShip(), JSON.stringify(["me", "g1", "t1"]))).toBe(true);
    // 不改变共享任务状态：只做本机存储与提示，不调用 updateTodo。
    expect(chatState.updateTodo).not.toHaveBeenCalled();

    // 过滤：做完了 → 只剩已标记；再点一次取消筛选回到全部
    await w.find('[data-filter-progress="done"]').trigger("click");
    await flushPromises();
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(true);
    expect(w.find('[data-filter-progress="done"]').attributes("aria-pressed")).toBe("true");
    await w.find('[data-filter-progress="done"]').trigger("click");
    await flushPromises();
    expect(w.find('[data-filter-progress="done"]').attributes("aria-pressed")).toBe("false");

    // 取消个人标记：写墓碑（不删键），但绝不调用共享 updateTodo
    await w.find("[data-todo-pending-ship]").trigger("click");
    await flushPromises();
    expect(w.find("[data-todo-pending-ship]").attributes("aria-pressed")).toBe("false");
    expect(w.find("[data-todo-pending-ship]").text()).toContain(t("todo.myProgress.markAction"));
    expect(appState.toast).toHaveBeenLastCalledWith(t("todo.myProgress.cleared"), "success");
    expect(storageGet(pendingShipEntryKey("me", "g1", "t1"))).toBe("0");
    expect(Object.prototype.hasOwnProperty.call(loadPendingShip(), JSON.stringify(["me", "g1", "t1"]))).toBe(false);
    expect(chatState.updateTodo).not.toHaveBeenCalled();

    await w.find('[data-filter-progress="done"]').trigger("click");
    await flushPromises();
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(false);
    const empty = w.find('[data-state-block="empty"]');
    expect(empty.exists()).toBe(true);
    expect(empty.attributes("data-title")).toBe(t("todo.myProgress.emptyDone"));

    // 还没做：未标记的我的任务仍在，并进入「还没做」分类
    await w.find('[data-filter-progress="undone"]').trigger("click");
    await flushPromises();
    expect(w.find('[data-filter-progress="done"]').attributes("aria-pressed")).toBe("false");
    expect(w.find('[data-filter-progress="undone"]').attributes("aria-pressed")).toBe("true");
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(true);
    w.unmount();
  });

  it("新建个人标记对每个相关角色开放：发起人 / 负责人 / 协作人 / 验收人 / 可接手成员；无关与终态不显示（已有标记的撤销另测）", async () => {
    chatState.groupTodoRows = {
      "group:g1": [
        todoMessage({ todo_id: "t-creator", creator: "me", owner_id: "bob", assignees: ["bob"] }),
        todoMessage({ todo_id: "t-owner", creator: "alice", owner_id: "me", assignees: ["me"] }),
        todoMessage({ todo_id: "t-assignee", creator: "alice", owner_id: "bob", assignees: ["me", "bob"] }),
        todoMessage({ todo_id: "t-reviewer", creator: "alice", owner_id: "bob", assignees: ["bob"], reviewer_ids: ["me"] }),
        todoMessage({ todo_id: "t-unclaimed", creator: "alice", owner_id: null, assignees: [], status: "todo" }),
        todoMessage({ todo_id: "t-other", creator: "alice", owner_id: "bob", assignees: ["bob"], reviewer_ids: ["carol"] }),
        todoMessage({ todo_id: "t-done", creator: "me", owner_id: "me", assignees: ["me"], status: "done" }),
      ],
    };
    const w = mountBoard();
    await flushPromises();
    await w.find('[data-filter="all"]').trigger("click");
    await flushPromises();
    for (const id of ["t-creator", "t-owner", "t-assignee", "t-reviewer", "t-unclaimed"]) {
      expect(w.find(`[data-todo-row="${id}"] [data-todo-pending-ship]`).exists(), `${id} 应可打个人标记`).toBe(true);
    }
    expect(w.find('[data-todo-row="t-other"] [data-todo-pending-ship]').exists()).toBe(false);
    expect(w.find('[data-todo-row="t-done"] [data-todo-pending-ship]').exists()).toBe(false);
    w.unmount();
  });

  it("本机个人标记：其它窗口写入经 storage 事件同步；任务行未就绪/读失败时不误删", async () => {
    const w = mountBoard();
    await flushPromises();
    const entryKey = pendingShipEntryKey("me", "g1", "t1");
    expect(w.find("[data-todo-pending-ship]").attributes("aria-pressed")).toBe("false");
    storageSet(entryKey, "1234");
    window.dispatchEvent(new StorageEvent("storage", { key: entryKey }));
    await flushPromises();
    expect(w.find("[data-todo-pending-ship]").attributes("aria-pressed")).toBe("true");
    storageRemove(entryKey);
    window.dispatchEvent(new StorageEvent("storage", { key: null }));
    await flushPromises();
    expect(w.find("[data-todo-pending-ship]").attributes("aria-pressed")).toBe("false");
    w.unmount();

    // 群任务行未就绪 / 读失败：不清理已有本机标记（只有 ready 才按现有列表清理）。
    togglePendingShipMark("me", "g1", "t1", 2000);
    chatState.groupTodoRows = {};
    chatState.groupTodoRowsErrors = { "group:g1": "read failed" };
    const w2 = mountBoard();
    await flushPromises();
    expect(readPendingShipMark("me", "g1", "t1")).toBe(true);
    w2.unmount();
  });

  it("私人标记布局与入口隔离：锁/标题/说明同一容器、我创建独立成项；点标记只写本机，不触发提交/交接/归档", async () => {
    chatState.groupTodoRows = {
      "group:g1": [
        todoMessage({ todo_id: "t1", owner_id: "me", assignees: ["me"], creator: "alice" }),
        todoMessage({ todo_id: "t2", owner_id: "bob", assignees: ["bob"], creator: "me" }),
      ],
    };
    const w = mountBoard();
    await flushPromises();

    const group = w.find("[data-filter-progress-group]");
    const created = w.find("[data-filter-created]");
    expect(created.exists()).toBe(true);
    // 「我创建」在个人标记分组之外（且仍留在筛选行里），两者不是同一个视觉/语义块。
    expect(group.element.contains(created.element)).toBe(false);
    expect(w.find("[data-board-filters]").element.contains(created.element)).toBe(true);
    // 锁图标旁边的组标题、说明、两枚计数胶囊都在同一容器里。
    expect(group.find("[data-progress-group-title]").text()).toContain(t("todo.myProgress.groupTitle"));
    expect(group.find("[data-progress-group-explain]").text()).toBe(t("todo.myProgress.explain"));
    expect(group.findAll("[data-filter-progress]").map((b) => b.attributes("data-filter-progress"))).toEqual([
      "undone",
      "done",
    ]);

    // 点「标记为已做完」：只写本机存储 + 反馈文案，不调用任何共享任务命令。
    const mark = w.find('[data-todo-row="t1"] [data-todo-pending-ship]');
    expect(mark.text()).toContain(t("todo.myProgress.markAction"));
    await mark.trigger("click");
    await flushPromises();
    expect(storageGet(pendingShipEntryKey("me", "g1", "t1"))).not.toBeNull();
    expect(appState.toast).toHaveBeenLastCalledWith(t("todo.myProgress.markActionTitle"), "success");
    expect(chatState.updateTodo).not.toHaveBeenCalled();
    expect(chatState.createTodo).not.toHaveBeenCalled();
    // 行上的正式动作（阶段按钮）与私人标记是两枚独立控件：标记不替代正式提交/交接/归档。
    const action = w.find('[data-todo-row="t1"] [data-todo-row-action]');
    expect(action.exists()).toBe(true);
    expect(action.element).not.toBe(mark.element);
    expect(w.find('[data-todo-row="t1"] [data-todo-more]').exists()).toBe(false);

    // 筛选只改视图：计数与任务真实状态不变（不动 updateTodo）。
    const doneText = w.find('[data-filter-progress="done"]').text();
    const allText = w.find('[data-filter="all"]').text();
    await w.find('[data-filter-progress="done"]').trigger("click");
    await flushPromises();
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(true);
    expect(w.find('[data-todo-row="t2"]').exists()).toBe(false);
    expect(w.find('[data-filter-progress="done"]').text()).toBe(doneText);
    expect(w.find('[data-filter="all"]').text()).toBe(allText);
    expect(chatState.updateTodo).not.toHaveBeenCalled();
    await w.find('[data-filter-progress="done"]').trigger("click");
    await flushPromises();

    // 反向自证：正式阶段动作仍走共享 updateTodo（私人标记没有绕过或吞掉正式入口）。
    await action.trigger("click");
    await flushPromises();
    expect(chatState.updateTodo).toHaveBeenCalledTimes(1);
    w.unmount();
  });

  it("私人标记源码接线：只读写本机待提测存储，不引用共享更新/归档/交接/通知命令", () => {
    const here = dirname(fileURLToPath(import.meta.url));
    const src = readFileSync(join(here, "GroupTasksBoard.vue"), "utf8");
    const start = src.indexOf("function togglePendingShipOf(");
    const end = src.indexOf("// 同设备多窗口", start);
    expect(start).toBeGreaterThan(-1);
    expect(end).toBeGreaterThan(start);
    const body = src.slice(start, end);
    expect(body).toContain("togglePendingShipMark(");
    for (const forbidden of ["chat.", "api.", "updateTodo", "createTodo", "archiveTodo", "notify", "sendTodo"]) {
      expect(body, `私人标记函数里不应出现 ${forbidden}`).not.toContain(forbidden);
    }
    // 反例自证：把正式命令塞回同一函数，上面这组判据必须能抓到。
    expect(`${body}\nchat.updateTodo(...)`).toContain("chat.");
  });

  it("他人完成/归档/删除后：活动集与个人计数按真实状态重算，恢复后本机标记仍在；不把私人标记变成正式完成", async () => {
    chatState.groupTodoRows = {
      "group:g1": [
        todoMessage({ todo_id: "t1", owner_id: "me", assignees: ["me"], creator: "alice", status: "doing" }),
        todoMessage({ todo_id: "t2", owner_id: "me", assignees: ["me"], creator: "alice", status: "doing" }),
        todoMessage({ todo_id: "t3", owner_id: "me", assignees: ["me"], creator: "alice", status: "doing" }),
        todoMessage({ todo_id: "t4", owner_id: "me", assignees: ["me"], creator: "alice", status: "done", archived: true }),
      ],
    };
    const w = mountBoard();
    await flushPromises();
    expect(w.find('[data-filter="mine"]').attributes("aria-selected")).toBe("true");
    for (const id of ["t1", "t2"]) {
      await w.find(`[data-todo-row="${id}"] [data-todo-pending-ship]`).trigger("click");
      await flushPromises();
    }
    expect(w.find('[data-filter="all"]').text()).toContain("3");
    expect(w.find('[data-filter="archived"]').text()).toContain("1");
    expect(w.find('[data-filter-progress="done"]').text()).toContain("2");
    expect(w.find('[data-filter-progress="undone"]').text()).toContain("1");

    // 他人把 t1 正式完成并归档、把 t2 永久删除、t3 保持进行中；t4 原样。
    chatState.groupTodoRows = {
      "group:g1": [
        todoMessage({ todo_id: "t1", owner_id: "me", assignees: ["me"], creator: "alice", status: "done", archived: true }),
        todoMessage({ todo_id: "t3", owner_id: "me", assignees: ["me"], creator: "alice", status: "doing" }),
        todoMessage({ todo_id: "t4", owner_id: "me", assignees: ["me"], creator: "alice", status: "done", archived: true }),
      ],
    };
    await flushPromises();
    expect(w.find('[data-filter="all"]').text()).toContain("1"); // 只剩活动中的 t3
    expect(w.find('[data-filter="archived"]').text()).toContain("2"); // t1 + t4
    expect(w.find('[data-filter-progress="done"]').text()).toContain("0"); // 归档的 t1 不再计入活动集
    expect(w.find('[data-filter-progress="undone"]').text()).toContain("1"); // t3
    expect(w.find('[data-todo-row="t2"]').exists()).toBe(false);
    // 删除后清理该任务的本机标记；仍存在的 t1 标记保留（恢复后继续有效）。
    expect(storageGet(pendingShipEntryKey("me", "g1", "t2"))).toBeNull();
    expect(storageGet(pendingShipEntryKey("me", "g1", "t1"))).not.toBeNull();
    expect(w.find('[data-filter-progress="done"]').text()).not.toContain("2");

    // 恢复 t1（退回待办、取消归档）：活动集与个人计数按有效状态重算，本机标记仍在。
    chatState.groupTodoRows = {
      "group:g1": [
        todoMessage({ todo_id: "t1", owner_id: "me", assignees: ["me"], creator: "alice", status: "doing" }),
        todoMessage({ todo_id: "t3", owner_id: "me", assignees: ["me"], creator: "alice", status: "doing" }),
        todoMessage({ todo_id: "t4", owner_id: "me", assignees: ["me"], creator: "alice", status: "done", archived: true }),
      ],
    };
    await flushPromises();
    expect(w.find('[data-filter="all"]').text()).toContain("2"); // t1 + t3
    expect(w.find('[data-filter="archived"]').text()).toContain("1");
    expect(w.find('[data-filter-progress="done"]').text()).toContain("1"); // t1 仍有本机标记
    expect(w.find('[data-filter-progress="undone"]').text()).toContain("1"); // t3
    expect(w.find('[data-todo-row="t1"] [data-todo-pending-ship]').attributes("aria-pressed")).toBe("true");

    // 先给 t3 打上私人标记（此时它还在进行中）——「做完了」计数立刻 +1，但共享状态不动。
    await w.find('[data-todo-row="t3"] [data-todo-pending-ship]').trigger("click");
    await flushPromises();
    expect(w.find('[data-filter-progress="done"]').text()).toContain("2");
    expect(w.find('[data-filter-progress="undone"]').text()).toContain("0");
    expect(chatState.updateTodo).not.toHaveBeenCalled();

    // 他人把 t3 正式完成（暂不归档）：它按真实共享阶段显示，**已有私人标记仍可见、可撤销**；
    // 只是不再允许新建标记（终态），也不计入「还没做」。
    chatState.groupTodoRows = {
      "group:g1": [
        todoMessage({ todo_id: "t1", owner_id: "me", assignees: ["me"], creator: "alice", status: "doing" }),
        todoMessage({ todo_id: "t3", owner_id: "me", assignees: ["me"], creator: "alice", status: "done" }),
        todoMessage({ todo_id: "t4", owner_id: "me", assignees: ["me"], creator: "alice", status: "done", archived: true }),
      ],
    };
    await flushPromises();
    expect(w.find('[data-filter="all"]').text()).toContain("2"); // t1 + t3（完成未归档仍是活动集）
    expect(w.find('[data-filter-progress="undone"]').text()).toContain("0");
    expect(w.find('[data-filter-progress="done"]').text()).toContain("2"); // t1 + t3 的私人标记
    const doneMark = w.find('[data-todo-row="t3"] [data-todo-pending-ship]');
    expect(doneMark.exists()).toBe(true);
    expect(doneMark.attributes("aria-pressed")).toBe("true");
    expect(doneMark.text()).toContain(t("todo.myProgress.on"));
    // 按真实共享阶段显示（已完成），而不是让私人标记冒充完成。
    expect(w.find('[data-todo-row="t3"]').text()).toContain(t("todo.stage.done"));
    expect(chatState.updateTodo).not.toHaveBeenCalled();

    // 撤销这条「已被他人正式完成」的私人标记：只改本机存储，不发共享更新。
    await doneMark.trigger("click");
    await flushPromises();
    expect(storageGet(pendingShipEntryKey("me", "g1", "t3"))).toBe("0");
    expect(appState.toast).toHaveBeenLastCalledWith(t("todo.myProgress.cleared"), "success");
    expect(chatState.updateTodo).not.toHaveBeenCalled();
    expect(w.find('[data-filter-progress="done"]').text()).toContain("1");
    // t3 已无标记且是终态：不显示「标记为已做完」（不能再新建），共享阶段仍是「已完成」。
    expect(w.find('[data-todo-row="t3"] [data-todo-pending-ship]').exists()).toBe(false);
    expect(w.find('[data-todo-row="t3"]').text()).toContain(t("todo.stage.done"));

    // 角色变化：t1 转交给 bob（不再与我相关）但仍是活动任务。
    // 已有私人标记必须仍能看到并撤销 —— 否则它会留在「做完了」筛选里却无入口清掉。
    chatState.groupTodoRows = {
      "group:g1": [
        todoMessage({ todo_id: "t1", owner_id: "bob", assignees: ["bob"], creator: "alice", status: "doing" }),
        todoMessage({ todo_id: "t3", owner_id: "me", assignees: ["me"], creator: "alice", status: "done" }),
        todoMessage({ todo_id: "t4", owner_id: "me", assignees: ["me"], creator: "alice", status: "done", archived: true }),
      ],
    };
    await w.find('[data-filter="all"]').trigger("click");
    await flushPromises();
    expect(w.find('[data-filter="all"]').text()).toContain("2"); // t1 + t3（t4 归档）
    expect(w.find('[data-filter-progress="done"]').text()).toContain("1"); // 只剩 t1 的私人标记
    const unrelatedMark = w.find('[data-todo-row="t1"] [data-todo-pending-ship]');
    expect(unrelatedMark.exists()).toBe(true);
    expect(unrelatedMark.attributes("aria-pressed")).toBe("true");
    expect(unrelatedMark.text()).toContain(t("todo.myProgress.on"));
    await w.find('[data-filter-progress="done"]').trigger("click");
    await flushPromises();
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(true); // 「做完了」仍按本机标记收进来
    await w.find('[data-todo-row="t1"] [data-todo-pending-ship]').trigger("click");
    await flushPromises();
    expect(storageGet(pendingShipEntryKey("me", "g1", "t1"))).toBe("0");
    expect(appState.toast).toHaveBeenLastCalledWith(t("todo.myProgress.cleared"), "success");
    expect(w.find('[data-filter-progress="done"]').text()).toContain("0");
    // 退出「做完了」筛选：t1 仍在活动列表里，但无关且已无标记 → 不显示「标记为已做完」。
    await w.find('[data-filter-progress="done"]').trigger("click");
    await flushPromises();
    expect(w.find('[data-todo-row="t1"]').exists()).toBe(true);
    expect(w.find('[data-todo-row="t1"] [data-todo-pending-ship]').exists()).toBe(false);
    expect(chatState.updateTodo).not.toHaveBeenCalled();
    expect(chatState.createTodo).not.toHaveBeenCalled();
    w.unmount();
  });

  it("归档虚拟列表：200 条只挂可视+缓冲行，筛选计数仍按完整列表；滚到底/回顶无漏项重复，离开再回恢复锚点", async () => {
    const rows = Array.from({ length: 200 }, (_, i) => ({
      ...todoMessage({
        todo_id: `a${i}`,
        number: i + 1,
        title: `归档长标题 ${i} ` + "很长的标题".repeat(20),
        status: "done",
        archived: true,
        done_at: 1000 + i,
      }),
      seq: i + 1,
      msg_id: `m-${i}`,
    }));
    chatState.groupTodoRows = { "group:g1": rows };
    const { OverlayScroll: _overlayStub, ...realStubs } = stubs;
    const w = mount(GroupTasksBoard, {
      props: { groupId: "g1", open: true },
      global: { stubs: realStubs },
    });
    await flushPromises();
    await w.find('[data-filter="all"]').trigger("click");
    await flushPromises();
    expect(w.find('[data-filter="archived"]').text()).toContain("200");

    await w.find('[data-filter="archived"]').trigger("click");
    await flushPromises();
    const list = w.find("[data-archive-list]");
    expect(list.exists()).toBe(true);
    expect(list.attributes("data-archive-total")).toBe("200");
    const initialMounted = w.findAll("[data-todo-row]");
    // 首屏只挂可视区 + 缓冲行（远少于 200），且顺序从最新一条开始、没有重复。
    expect(initialMounted.length).toBeGreaterThan(0);
    expect(initialMounted.length).toBeLessThan(40);
    const initialIds = initialMounted.map((r) => r.attributes("data-todo-row"));
    expect(new Set(initialIds).size).toBe(initialIds.length);
    expect(initialIds[0]).toBe("a199");
    // 计数/空态仍按完整 200 条；两个筛选胶囊存在且不被虚拟窗口裁掉。
    expect(w.find('[data-filter="archived"]').attributes("aria-selected")).toBe("true");

    // 真实 OverlayScroll 容器：给 happy-dom 补上滚动几何，模拟滚到底。
    const scroller = w.find(".n-scrollbar-container").element as HTMLElement;
    let top = 0;
    Object.defineProperty(scroller, "clientHeight", { configurable: true, get: () => 600 });
    Object.defineProperty(scroller, "scrollHeight", { configurable: true, get: () => 200 * 76 });
    Object.defineProperty(scroller, "scrollTop", {
      configurable: true,
      get: () => top,
      set: (v: number) => {
        top = Math.max(0, Math.min(Number(v) || 0, 200 * 76 - 600));
      },
    });
    scroller.scrollTo = ((opts: ScrollToOptions | number, y?: number) => {
      const next = typeof opts === "number" ? opts : (opts.top ?? y ?? 0);
      scroller.scrollTop = next;
      top = scroller.scrollTop;
    }) as typeof scroller.scrollTo;
    top = 200 * 76;
    scroller.dispatchEvent(new Event("scroll"));
    await flushPromises();
    const bottomIds = w.findAll("[data-todo-row]").map((r) => r.attributes("data-todo-row"));
    expect(bottomIds.length).toBeGreaterThan(0);
    expect(bottomIds.length).toBeLessThan(40);
    expect(new Set(bottomIds).size).toBe(bottomIds.length);
    expect(bottomIds[bottomIds.length - 1]).toBe("a0"); // 最旧的最后一条仍可到达
    expect(list.attributes("data-archive-mounted")).toBe(String(bottomIds.length));
    // 完整归档序号（data-archive-index）不随虚拟窗口移动而错位。
    expect(w.find('[data-todo-row="a0"]').attributes("data-archive-index")).toBe("199");

    // 回到顶部：第一行重新出现，旧行不残留重复。
    top = 0;
    scroller.dispatchEvent(new Event("scroll"));
    await flushPromises();
    const topIds = w.findAll("[data-todo-row]").map((r) => r.attributes("data-todo-row"));
    expect(topIds[0]).toBe("a199");
    expect(new Set(topIds).size).toBe(topIds.length);
    expect(w.find('[data-todo-row="a199"]').attributes("data-archive-index")).toBe("0");

    // 行复用（v-memo）不能吃掉数据更新：同一条 todoId 的标题更新后，已挂载行必须重画。
    chatState.groupTodoRows = {
      "group:g1": rows.map((r, i) =>
        i === 199
          ? { ...r, content: JSON.stringify({ ...JSON.parse(r.content as string), title: "改过的归档标题" }) }
          : r,
      ),
    };
    await flushPromises();
    expect(w.find('[data-todo-row="a199"]').text()).toContain("改过的归档标题");

    // 离开归档再回来：保留归档筛选与滚动锚点（先滚到中段再切走/切回）。
    top = 4000;
    scroller.dispatchEvent(new Event("scroll"));
    await flushPromises();
    const midStart = Number(list.attributes("data-archive-start"));
    expect(midStart).toBeGreaterThan(0);
    await w.find('[data-filter="all"]').trigger("click");
    await flushPromises();
    await w.find('[data-filter="archived"]').trigger("click");
    await flushPromises();
    const back = w.find("[data-archive-list]");
    expect(back.exists()).toBe(true);
    expect(Number(back.attributes("data-archive-start"))).toBeGreaterThan(0);
    expect(w.findAll("[data-todo-row]").length).toBeLessThan(40);
    w.unmount();
  });
});
