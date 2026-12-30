import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { computed, reactive, ref } from "vue";
import type { MessageRecord } from "@/types";

const apiMock = vi.hoisted(() => ({
  notifyDesktop: vi.fn(async () => true),
  requestAttention: vi.fn(async () => undefined),
  focusWindow: vi.fn(async () => undefined),
  shakeWindow: vi.fn(async () => undefined),
  onTrayOpenUnread: vi.fn(async () => () => {}),
  onBotInboxUpdated: vi.fn(async () => () => {}),
  botList: vi.fn(async () => []),
}));

const nativeWindow = vi.hoisted(() => ({
  label: "main",
  isVisible: vi.fn(async () => true),
  isFocused: vi.fn(async () => true),
  isMinimized: vi.fn(async () => false),
}));

vi.mock("@/api", () => ({
  api: apiMock,
  emitAction: vi.fn(),
  NAVIGATE_TO_BOTS: "bots",
  NAVIGATE_TO_CONTACTS: "contacts",
}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => nativeWindow,
}));
vi.mock("@tauri-apps/plugin-notification", () => ({
  createChannel: vi.fn(async () => undefined),
  removeChannel: vi.fn(async () => undefined),
  sendNotification: vi.fn(),
  Importance: { High: 4 },
  Visibility: { Public: 1 },
}));
vi.mock("@/utils/appActions", () => ({
  emitOpenConversation: vi.fn(),
  emitOpenTask: vi.fn(),
}));
vi.mock("@/composables/useWindowLauncher", () => ({
  launchAuxWindow: vi.fn(async () => undefined),
}));

import { createNotificationsModule } from "./notifications";
import { storageGet, storageSet } from "@/utils/safeStorage";
import { makeTodo } from "@/utils/testFixtures/todo.ts";

function deferred<T>() {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makeHarness() {
  const app = reactive({
    device: { device_id: "me", nickname: "我" },
    isMobile: false,
    notifyEnabled: true,
    notifyShowContent: true,
    groupDnd: {} as Record<string, boolean>,
    taskRedesignEnabled: true,
    todoReminderEnabled: true,
    chatVisible: true,
    chatPageActive: true,
    remindSound: true,
    remindVibrate: true,
    toast: vi.fn(),
    toastError: vi.fn(),
    ensureNotifyPermission: vi.fn(async () => true),
    setMobileView: vi.fn(),
    closeMyTasks: vi.fn(),
  });
  const activeConv = ref<string | null>("group:g2");
  const groups = ref([
    { id: "g1", name: "G1", members: ["me", "bob"] },
    { id: "g2", name: "G2", members: ["me", "bob"] },
  ]);
  const groupTodoRows = ref<Record<string, unknown>>({});
  const totalUnread = computed(() => 0);
  const state = {
    app,
    activeConv,
    totalUnread,
    groups,
    myDeviceId: computed(() => "me"),
    nicknameOf: (id: string) => id,
    groupTodoRows,
    conversations: ref([]),
  };
  const api = {
    send: vi.fn(async () => undefined),
    openConversation: vi.fn(async () => undefined),
    locateInLoaded: vi.fn(async () => "ok"),
  };
  const mod = createNotificationsModule({ state, api } as never);
  return { app, activeConv, groups, state, api, mod };
}

function todoEventRec(over: Partial<MessageRecord> & { actionId?: string; type?: string } = {}): MessageRecord {
  const { actionId = "act-1", type = "review_requested", ...rest } = over;
  return {
    id: 0,
    msg_id: `m-${actionId}-${Math.random()}`,
    conv_id: "group:g1",
    sender_id: "bob",
    receiver_id: "g1",
    kind: "todo_update",
    content: JSON.stringify({
      todo_id: "t1",
      title: "写周报",
      assignees: ["bob"],
      status: "doing",
      creator: "alice",
      owner_id: "bob",
      reviewer_ids: ["me"],
      model: "v2",
      event: {
        action_id: actionId,
        event_type: type,
        note: "",
        prev_owner_id: "bob",
        prev_assignees: ["bob"],
        prev_reviewer_ids: [],
      },
    }),
    ts: Date.now(),
    seq: 1,
    status: "delivered",
    ...rest,
  };
}

describe("notifications 行为（T4/B5）", () => {
  let harness: ReturnType<typeof makeHarness>;

  beforeEach(() => {
    vi.useFakeTimers();
    vi.setSystemTime(new Date(2026, 11, 15, 10, 0, 0));
    Object.defineProperty(document, "hidden", { configurable: true, value: false });
    vi.spyOn(document, "hasFocus").mockReturnValue(true);
    nativeWindow.isVisible.mockResolvedValue(true);
    nativeWindow.isFocused.mockResolvedValue(true);
    nativeWindow.isMinimized.mockResolvedValue(false);
    apiMock.notifyDesktop.mockClear();
    apiMock.notifyDesktop.mockResolvedValue(true);
    apiMock.requestAttention.mockClear();
    storageSet("gosslan.todoReminders.v1", "{}");
    harness = makeHarness();
  });

  afterEach(() => {
    harness.mod.cancelNotificationTimers();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("任务事件 actionId 去重：同一 action_id 经多路径到达只通知一次", async () => {
    harness.mod.maybeNotify(todoEventRec({ actionId: "act-dup" }));
    harness.mod.maybeNotify(todoEventRec({ actionId: "act-dup" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(1);
    expect(harness.mod.taskDiag.value.eventsDeduped).toBe(1);
    expect(harness.mod.taskDiag.value.eventsNotified).toBe(1);
  });

  it("窗口隐藏/正在关闭：通知立即发出，不被 1.5s 去抖定时器吞掉", async () => {
    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    harness.mod.maybeNotify(todoEventRec({
      msg_id: "hidden-close-1",
      conv_id: "bob",
      receiver_id: "me",
      kind: "text",
      content: "hello",
    }));
    await vi.advanceTimersByTimeAsync(0);
    expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(1);
  });

  it("群免打扰：未 @我且非紧急的任务事件被拦截（不进系统通知）", async () => {
    harness.app.groupDnd = { g1: true };
    harness.mod.maybeNotify(todoEventRec({ actionId: "act-dnd" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(apiMock.notifyDesktop).not.toHaveBeenCalled();
  });

  it("正在查看该会话且前台可见：不发系统通知，改应用内 toast", async () => {
    harness.activeConv.value = "group:g1";
    harness.mod.maybeNotify(todoEventRec({ actionId: "act-viewing" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(harness.app.toast).toHaveBeenCalledTimes(1);
    expect(apiMock.notifyDesktop).not.toHaveBeenCalled();
  });

  it("权限查询失败：本批通知退回队列并自动重排，重试成功后不丢通知", async () => {
    harness.app.ensureNotifyPermission = vi
      .fn()
      .mockRejectedValueOnce(new Error("ipc down"))
      .mockResolvedValueOnce(true);
    harness.mod.maybeNotify(todoEventRec({ actionId: "act-retry" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(harness.app.ensureNotifyPermission).toHaveBeenCalledTimes(1);
    expect(apiMock.notifyDesktop).not.toHaveBeenCalled();

    await vi.advanceTimersByTimeAsync(3000);
    expect(harness.app.ensureNotifyPermission).toHaveBeenCalledTimes(2);
    expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(1);
  });

  it("正在查看但窗口隐藏或失焦：不改走 toast，仍进系统通知（hidden/focus 边界）", async () => {
    harness.activeConv.value = "group:g1";
    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    harness.mod.maybeNotify(todoEventRec({ actionId: "act-hidden" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(harness.app.toast).not.toHaveBeenCalled();
    expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(1);

    Object.defineProperty(document, "hidden", { configurable: true, value: false });
    vi.spyOn(document, "hasFocus").mockReturnValue(false);
    harness.mod.maybeNotify(todoEventRec({ actionId: "act-blur" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(harness.app.toast).not.toHaveBeenCalled();
    expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(2);
  });

  it("DOM 焦点残留：关闭到托盘后收消息，恢复再关闭，两轮均有系统通知与托盘提醒", async () => {
    harness.activeConv.value = "bob";
    const incoming = (msg_id: string) =>
      harness.mod.maybeNotify(todoEventRec({ msg_id, conv_id: "bob", receiver_id: "me", kind: "text", content: "hello" }));
    for (const round of [1, 2]) {
      nativeWindow.isVisible.mockResolvedValue(false);
      incoming(`hidden-${round}`);
      await vi.advanceTimersByTimeAsync(1500);
      expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(round);
      expect(apiMock.notifyDesktop).toHaveBeenLastCalledWith(
        expect.any(String), expect.any(String), "bob", { msgId: `hidden-${round}` },
      );
      expect(apiMock.requestAttention).toHaveBeenCalledTimes(round);
      nativeWindow.isVisible.mockResolvedValue(true);
      incoming(`visible-${round}`);
      await vi.advanceTimersByTimeAsync(1500);
      expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(round);
      expect(apiMock.requestAttention).toHaveBeenCalledTimes(round);
    }
  });

  it("会话仍选中但用户切到别的页面时，群消息不能被当作正在阅读", async () => {
    harness.activeConv.value = "group:g1";
    harness.app.chatPageActive = false;
    harness.mod.maybeNotify(todoEventRec({ kind: "text", content: "hello" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(1);
    expect(apiMock.requestAttention).toHaveBeenCalledTimes(1);
  });

  it("通知总开关关闭：非查看会话的任务事件不进系统通知也不 toast", async () => {
    harness.app.notifyEnabled = false;
    harness.mod.maybeNotify(todoEventRec({ actionId: "act-off" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(harness.app.toast).not.toHaveBeenCalled();
    expect(apiMock.notifyDesktop).not.toHaveBeenCalled();
  });

  it("通知权限被拒：任务事件不发系统通知（不重复请求也不丢到 toast）", async () => {
    harness.app.ensureNotifyPermission = vi.fn(async () => false);
    harness.mod.maybeNotify(todoEventRec({ actionId: "act-denied" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(harness.app.ensureNotifyPermission).toHaveBeenCalledTimes(1);
    expect(apiMock.notifyDesktop).not.toHaveBeenCalled();
    expect(harness.app.toast).not.toHaveBeenCalled();
  });

  it("群免打扰 + 事件 @我（我是被指派人）：仍允许系统通知", async () => {
    harness.app.groupDnd = { g1: true };
    const rec = todoEventRec({ actionId: "act-dnd-mention", type: "review_requested" });
    const content = JSON.parse(String(rec.content)) as Record<string, unknown>;
    content.assignees = ["me"];
    rec.content = JSON.stringify(content);
    harness.mod.maybeNotify(rec);
    await vi.advanceTimersByTimeAsync(1500);
    expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(1);
  });

  it("截止提醒单飞：权限查询挂起期间的重复触发不重复请求、不重复通知", async () => {
    const gate = deferred<boolean>();
    harness.app.ensureNotifyPermission = vi.fn(() => gate.promise);
    const item = {
      ...makeTodo({
        title: "明天到期",
        assignees: ["me"],
        creator: "alice",
        ownerId: "me",
        dueAt: "2026-12-16",
      }),
      convId: "group:g1",
      groupId: "g1",
    };
    const stop = harness.mod.startTodoReminders(() => [item], () => "G1");
    expect(harness.app.ensureNotifyPermission).toHaveBeenCalledTimes(1);
    // 首轮仍在飞：模拟回到前台触发第二轮 check，必须被 checkInFlight 挡下
    document.dispatchEvent(new Event("visibilitychange"));
    expect(harness.app.ensureNotifyPermission).toHaveBeenCalledTimes(1);
    gate.resolve(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(1);
    expect(harness.mod.taskDiag.value.remindersSent).toBe(1);
    stop();
  });

  it("正在查看会话时截止提醒跳过且不记已提醒（切走后仍可提醒）", async () => {
    harness.activeConv.value = "group:g1";
    const item = {
      ...makeTodo({
        title: "明天到期",
        assignees: ["me"],
        creator: "alice",
        ownerId: "me",
        dueAt: "2026-12-16",
      }),
      convId: "group:g1",
      groupId: "g1",
    };
    const stop = harness.mod.startTodoReminders(() => [item], () => "G1");
    await vi.advanceTimersByTimeAsync(0);
    expect(harness.mod.taskDiag.value.remindersSkippedViewing).toBe(1);
    expect(apiMock.notifyDesktop).not.toHaveBeenCalled();
    expect(storageGet("gosslan.todoReminders.v1")).toBe("{}");
    stop();
  });

  it("权限被拒：不提交系统通知，但桌面托盘/任务栏提醒仍触发一次", async () => {
    harness.app.ensureNotifyPermission = vi.fn(async () => false);
    harness.activeConv.value = "group:g2";
    harness.mod.maybeNotify(todoEventRec({ msg_id: "denied-desktop", conv_id: "bob", receiver_id: "me", kind: "text", content: "hello" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(apiMock.notifyDesktop).not.toHaveBeenCalled();
    expect(apiMock.requestAttention).toHaveBeenCalledTimes(1);
    expect(harness.app.toast).not.toHaveBeenCalled();
  });

  it("权限被拒但正在阅读当前会话：系统通知与托盘/任务栏提醒都不发", async () => {
    harness.app.ensureNotifyPermission = vi.fn(async () => false);
    harness.activeConv.value = "bob";
    harness.mod.maybeNotify(todoEventRec({ msg_id: "denied-viewing", conv_id: "bob", receiver_id: "me", kind: "text", content: "hello" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(apiMock.notifyDesktop).not.toHaveBeenCalled();
    expect(apiMock.requestAttention).not.toHaveBeenCalled();
    expect(harness.app.toast).not.toHaveBeenCalled();
  });

  it("系统通知提交失败（返回 false 或抛错）不阻塞托盘/任务栏提醒", async () => {
    harness.activeConv.value = "group:g2";
    apiMock.notifyDesktop.mockResolvedValueOnce(false as never);
    harness.mod.maybeNotify(todoEventRec({ msg_id: "notify-false", conv_id: "bob", receiver_id: "me", kind: "text", content: "hello" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(1);
    expect(apiMock.requestAttention).toHaveBeenCalledTimes(1);

    apiMock.notifyDesktop.mockRejectedValueOnce(new Error("notify down") as never);
    harness.mod.maybeNotify(todoEventRec({ msg_id: "notify-throw", conv_id: "bob", receiver_id: "me", kind: "text", content: "world" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(2);
    expect(apiMock.requestAttention).toHaveBeenCalledTimes(2);
  });

  it("托盘提醒失败不阻塞已经提交的系统通知", async () => {
    harness.activeConv.value = "group:g2";
    apiMock.requestAttention.mockRejectedValueOnce(new Error("tray down") as never);
    harness.mod.maybeNotify(todoEventRec({ msg_id: "tray-throw", conv_id: "bob", receiver_id: "me", kind: "text", content: "hello" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(1);
    expect(apiMock.requestAttention).toHaveBeenCalledTimes(1);
  });

  it("任务事件在原生窗口隐藏（DOM 残留焦点）时不误走 toast，仍发通知与托盘提醒", async () => {
    harness.activeConv.value = "group:g1";
    nativeWindow.isVisible.mockResolvedValue(false);
    harness.mod.maybeNotify(todoEventRec({ actionId: "act-hidden-native" }));
    await vi.advanceTimersByTimeAsync(1500);
    expect(harness.app.toast).not.toHaveBeenCalled();
    expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(1);
    expect(apiMock.requestAttention).toHaveBeenCalledTimes(1);
  });

  it("截止提醒在原生窗口隐藏（DOM 残留焦点）时不误判为正在阅读", async () => {
    harness.activeConv.value = "group:g1";
    nativeWindow.isVisible.mockResolvedValue(false);
    const item = {
      ...makeTodo({
        title: "明天到期",
        assignees: ["me"],
        creator: "alice",
        ownerId: "me",
        dueAt: "2026-12-16",
      }),
      convId: "group:g1",
      groupId: "g1",
    };
    const stop = harness.mod.startTodoReminders(() => [item], () => "G1");
    await vi.advanceTimersByTimeAsync(0);
    expect(harness.mod.taskDiag.value.remindersSkippedViewing).toBe(0);
    expect(harness.mod.taskDiag.value.remindersSent).toBe(1);
    expect(apiMock.notifyDesktop).toHaveBeenCalledTimes(1);
    stop();
  });
});
