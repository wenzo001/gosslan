/**
 * P1-06 转发结果与撤回竞态（真实挂载 ChatWindow，happy-dom）：
 * - 逐条发送中第二条被撤回/删除/内容变化 ⇒ 第二条不得发送；
 * - 明确失败项保留、成功项移出，重试只发失败项；
 * - 结果未知先按 local_id 查本地发送记录：查到=已发出，查不到=明确失败，查询失败/群文件无身份=保守不重试；
 * - 合并转发只发一次、发送前校验；未知结果同样不得整批重发。
 *
 * 用 shallow 挂真实 ChatWindow，只替身子组件与 Tauri/store 依赖；转发编排本身是组件真代码。
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { enableAutoUnmount, flushPromises, mount, type VueWrapper } from "@vue/test-utils";
import { nextTick, reactive, ref } from "vue";
import { t } from "@/i18n";
import type { MessageRecord } from "@/types";

const chatState = vi.hoisted(() => ({ current: null as any }));
vi.mock("@/stores/useChatStore", async () => {
  const { reactive: r } = await import("vue");
  chatState.current = r({
    activeConv: "group:g1",
    activeConversation: { id: "group:g1", kind: "group", name: "Group One", avatar: null },
    messages: {} as Record<string, MessageRecord[]>,
    messagesRevision: 0,
    conversations: [] as any[],
    groups: [] as any[],
    friends: [] as any[],
    peers: [] as any[],
    nicknameOf: (id: string) => id,
    groupReaderIds: () => [],
    groupReadsErrors: {},
    groupDeliveryErrors: {},
    activeAnnouncements: new Map(),
    openTodoByConv: {},
    groupTodoRows: [],
    unreadJump: null,
    messageLoadErrors: {},
    historyLoadErrors: {},
    groupHistorySync: {},
    groupHistoryGaps: {},
    groupHistoryStarting: false,
    locateRequest: null,
    clearLocateRequest: vi.fn(),
    locateMessageInConv: vi.fn(async () => "found"),
    loadMessages: vi.fn(async () => {}),
    loadMoreMessages: vi.fn(async () => {}),
    clearHistoryError: vi.fn(),
    refreshGroups: vi.fn(),
    refreshGroupDeliveries: vi.fn(),
    ensureGroupTodoRows: vi.fn(),
    send: vi.fn(),
    sendFileTo: vi.fn(),
    sendGroupFileTo: vi.fn(),
    sendImage: vi.fn(),
    forwardStickerTo: vi.fn(),
    sendReaction: vi.fn(),
    sendDmReaction: vi.fn(),
    addFavorite: vi.fn(),
    addFavorites: vi.fn(),
    deleteMessages: vi.fn(),
    pinMessage: vi.fn(),
    recallMessage: vi.fn(),
    syncFriendKeys: vi.fn(),
    syncGroupHistoryNow: vi.fn(),
    shakeConversation: vi.fn(),
    removeFriend: vi.fn(),
    deleteAnnouncement: vi.fn(),
    openConversation: vi.fn(),
  });
  return { useChatStore: () => chatState.current };
});

const appState = reactive({
  device: { device_id: "me", nickname: "Me" },
  isMobile: false,
  chatStyle: { fontSize: 14 },
  themeColor: "#007aff",
  chatVisible: true,
  keyboardOpen: false,
  boardDropActive: false,
  mobileView: "chat",
  dark: false,
  toast: vi.fn(),
  toastError: vi.fn(),
  setMobileView: vi.fn(),
  setMultiSelectActive: vi.fn(),
});
vi.mock("@/stores/useAppStore", () => ({ useAppStore: () => appState }));
vi.mock("@/stores/useImagePreview", () => ({ useImagePreviewStore: () => ({ closeIfFrom: vi.fn() }) }));
vi.mock("vue-router", () => ({ useRouter: () => ({ back: vi.fn(), push: vi.fn(), replace: vi.fn() }) }));
vi.mock("@/router/navigation", () => ({ pushRoute: vi.fn(async () => {}), replaceRoute: vi.fn(async () => {}) }));
vi.mock("@tanstack/vue-query", () => ({ useQueryClient: () => ({ invalidateQueries: vi.fn() }) }));
vi.mock("@/composables/useBotsQuery", () => ({
  useBotsQuery: () => ({ data: ref([]), refetch: vi.fn(async () => ({ data: [] })) }),
}));
vi.mock("@/composables/useOpenProfile", () => ({
  useOpenProfile: () => ({ openProfile: vi.fn(), openProfileAndWait: vi.fn(async () => false) }),
}));
vi.mock("@/composables/usePreviewColumns", () => ({
  sharedPreviewColumns: ref(80),
  sharedPreviewWidth: ref(0),
  sharedPreviewFont: ref(""),
}));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: vi.fn(async () => []) }));
vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({ onDragDropEvent: vi.fn(async () => () => {}) }),
}));
vi.mock("@/composables/useDropSend", () => ({
  useDropSend: () => ({
    pending: ref(null),
    body: ref(""),
    items: ref([]),
    stage: vi.fn(async () => {}),
    cancel: vi.fn(),
    confirm: vi.fn(),
    sendFiles: vi.fn(async () => {}),
  }),
}));
vi.mock("@/composables/useWindowLauncher", () => ({
  launchAuxWindow: vi.fn(async () => {}),
  isWindowOpening: () => false,
}));
vi.mock("@/composables/useMentionContext", () => ({
  useMentionContext: () => ({ mentionNames: ref([]), selfMention: ref(false) }),
}));

const apiMock = vi.hoisted(() => ({
  getLatestMessages: vi.fn(),
  onBotChanged: vi.fn(async () => () => {}),
  getConvLink: vi.fn(async () => null),
  importPickedFile: vi.fn(async (p: string) => p),
  normalizeHeicPath: vi.fn(async (p: string) => p),
  openGroupTodosWindow: vi.fn(async () => null),
  requestGroupTodoFocus: vi.fn(async () => null),
}));
vi.mock("@/api", () => ({ api: apiMock }));

import ChatWindow from "./ChatWindow.vue";

enableAutoUnmount(afterEach);

const VirtualListStub = {
  name: "VirtualList",
  props: ["items"],
  emits: ["load-more", "near-bottom", "at-bottom", "off-bottom"],
  setup: () => ({
    getAnchor: () => null,
    getScrollTop: () => 0,
    recentScrollUp: () => false,
    scrollToBottom: () => {},
    scrollToIndex: () => {},
    setPinned: () => {},
  }),
  template:
    '<div><div v-for="(item, index) in items" :key="item.msg_id"><slot :item="item" :index="index" /></div></div>',
};
const ErrorBoundaryStub = { name: "ErrorBoundary", template: "<div><slot /></div>" };
const MessageItemStub = {
  name: "MessageItem",
  props: ["message"],
  emits: ["multi-select", "toggle-select", "forward"],
  template: '<div :data-msg-id="message.msg_id"><slot /></div>',
};
const ForwardModalStub = {
  name: "ForwardModal",
  props: ["open", "kind", "snippet", "count", "mode", "busy", "error"],
  emits: ["close", "pick"],
  template: '<div data-forward-modal><span data-forward-error>{{ error }}</span></div>',
};

const convId = "group:g1";

function msg(over: Partial<MessageRecord> & { msg_id: string; content: string }): MessageRecord {
  return {
    id: 1,
    conv_id: convId,
    sender_id: "peer",
    receiver_id: "g1",
    kind: "text",
    ts: 1,
    seq: 1,
    status: "sent",
    ...over,
  };
}

function fileMsg(msgId: string, path = "/tmp/a.txt"): MessageRecord {
  return msg({
    msg_id: msgId,
    content: JSON.stringify({ name: "a.txt", path, size: 3, subtype: "file" }),
    kind: "file",
  });
}

function mountedSendReturn(convIdArg: string, content: string, kind: string): MessageRecord {
  return {
    id: 99,
    msg_id: "real-" + content,
    conv_id: convIdArg,
    sender_id: "me",
    receiver_id: convIdArg,
    kind: kind as MessageRecord["kind"],
    content,
    ts: 1,
    seq: 1,
    status: "sent",
  };
}

function recallInStore(msgId: string) {
  const list = chatState.current.messages[chatState.current.activeConv] ?? [];
  chatState.current.messages[chatState.current.activeConv] = list.map((m: MessageRecord) =>
    m.msg_id === msgId ? { ...m, kind: "recalled" as const, content: "" } : m,
  );
  chatState.current.messagesRevision += 1;
}

function deleteFromStore(msgId: string) {
  const list = chatState.current.messages[chatState.current.activeConv] ?? [];
  chatState.current.messages[chatState.current.activeConv] = list.filter((m: MessageRecord) => m.msg_id !== msgId);
  chatState.current.messagesRevision += 1;
}

function changeContentInStore(msgId: string, content: string) {
  const list = chatState.current.messages[chatState.current.activeConv] ?? [];
  chatState.current.messages[chatState.current.activeConv] = list.map((m: MessageRecord) =>
    m.msg_id === msgId ? { ...m, content } : m,
  );
  chatState.current.messagesRevision += 1;
}

async function mountChat(): Promise<VueWrapper> {
  const wrapper = mount(ChatWindow, {
    shallow: true,
    global: {
      directives: { pressRipple: () => {} },
      stubs: {
        VirtualList: VirtualListStub,
        ErrorBoundary: ErrorBoundaryStub,
        MessageItem: MessageItemStub,
        ForwardModal: ForwardModalStub,
      },
    },
  });
  await flushPromises();
  await nextTick();
  return wrapper;
}

/** 进入多选并选好指定消息（顺序按聊天内顺序），再点逐条/合并转发打开确认弹窗。 */
async function openBatchForward(wrapper: VueWrapper, ids: string[], mode: "per-message" | "merged" = "per-message") {
  const items = wrapper.findAllComponents({ name: "MessageItem" });
  const byId = new Map(items.map((i) => [i.props("message").msg_id as string, i]));
  const [first, ...rest] = ids;
  byId.get(first)!.vm.$emit("multi-select", first);
  await nextTick();
  for (const id of rest) {
    byId.get(id)!.vm.$emit("toggle-select", id);
    await nextTick();
  }
  const label = mode === "per-message" ? t("multi.forwardPerMessage") : t("multi.forwardMerged");
  await wrapper.get(`button[title="${label}"]`).trigger("click");
  await nextTick();
  expect(wrapper.findComponent({ name: "ForwardModal" }).exists()).toBe(true);
}

function forwardModal(wrapper: VueWrapper) {
  return wrapper.findComponent({ name: "ForwardModal" });
}

async function confirmForward(wrapper: VueWrapper, target = "peer", mode: "per-message" | "merged" = "per-message") {
  forwardModal(wrapper).vm.$emit("pick", target, mode);
  await nextTick();
}

function sentContents(fn: ReturnType<typeof vi.fn>) {
  return fn.mock.calls.map((c: any[]) => c[1]);
}

beforeEach(() => {
  appState.toast.mockReset();
  appState.toastError.mockReset();
  appState.setMultiSelectActive.mockReset();
  for (const fn of Object.values(apiMock)) fn.mockReset();
  apiMock.onBotChanged.mockImplementation(async () => () => {});
  apiMock.getConvLink.mockResolvedValue(null);
  apiMock.getLatestMessages.mockReset();
  apiMock.getLatestMessages.mockResolvedValue([]);

  const c = chatState.current;
  c.activeConv = convId;
  c.activeConversation = { id: convId, kind: "group", name: "Group One", avatar: null };
  c.groups = [
    { id: "g1", name: "Group One", creator: "me", members: ["me", "peer"] },
    { id: "g2", name: "Group Two", creator: "me", members: ["me", "peer"] },
  ];
  c.conversations = [
    { id: convId, kind: "group", name: "Group One" },
    { id: "group:g2", kind: "group", name: "Group Two" },
    { id: "peer", kind: "single", name: "Peer" },
  ];
  c.messages = { [convId]: [] };
  c.messagesRevision = 0;
  c.groupReadsErrors = {};
  c.groupDeliveryErrors = {};
  c.groupHistorySync = {};
  c.groupHistoryGaps = {};
  c.messageLoadErrors = {};
  c.historyLoadErrors = {};
  c.unreadJump = null;
  c.activeAnnouncements = new Map();
  c.openTodoByConv = {};
  c.send.mockReset();
  c.send.mockImplementation(async (conv: string, content: string, kind: string, _m: any, _r: any, _l: any, probe: any) => {
    if (probe) probe.localId = `lid:${content}`;
    return mountedSendReturn(conv, content, kind);
  });
  c.sendFileTo.mockReset();
  c.sendFileTo.mockImplementation(async () => "tid");
  c.sendGroupFileTo.mockReset();
  c.sendGroupFileTo.mockImplementation(async () => "tid");
  c.forwardStickerTo.mockReset();
  c.forwardStickerTo.mockImplementation(async () => "tid");
});

describe("P1-06 逐条转发：发送前逐条再校验来源", () => {
  it("第一条等待期间第二条被撤回：第二条不得发送，成功的第一条保留", async () => {
    chatState.current.messages[convId] = [
      msg({ msg_id: "m1", content: "one" }),
      msg({ msg_id: "m2", content: "two" }),
    ];
    let releaseFirst!: () => void;
    const firstPending = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    chatState.current.send.mockImplementation(async (conv: string, content: string, kind: string, _m: any, _r: any, _l: any, probe: any) => {
      if (probe) probe.localId = `lid:${content}`;
      if (content === "one") await firstPending;
      return mountedSendReturn(conv, content, kind);
    });
    const wrapper = await mountChat();
    await openBatchForward(wrapper, ["m1", "m2"]);
    await confirmForward(wrapper);

    // 第一条已经在飞：此时撤回第二条。
    expect(chatState.current.send).toHaveBeenCalledTimes(1);
    recallInStore("m2");
    await nextTick();
    releaseFirst();
    await flushPromises();
    await nextTick();

    expect(sentContents(chatState.current.send)).toEqual(["one"]);
    expect(chatState.current.send).toHaveBeenCalledTimes(1);
    expect(apiMock.getLatestMessages).not.toHaveBeenCalled();
    // 没有可重试项：弹窗收起，并明确告知有消息已不可转发。
    expect(forwardModal(wrapper).exists()).toBe(false);
    expect(appState.toast).toHaveBeenCalledWith(t("favorite.msgGone"), "info");
  });

  it("第一条等待期间第二条被删除：第二条不得发送", async () => {
    chatState.current.messages[convId] = [
      msg({ msg_id: "m1", content: "one" }),
      msg({ msg_id: "m2", content: "two" }),
    ];
    let releaseFirst!: () => void;
    const firstPending = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    chatState.current.send.mockImplementation(async (conv: string, content: string, kind: string, _m: any, _r: any, _l: any, probe: any) => {
      if (probe) probe.localId = `lid:${content}`;
      if (content === "one") await firstPending;
      return mountedSendReturn(conv, content, kind);
    });
    const wrapper = await mountChat();
    await openBatchForward(wrapper, ["m1", "m2"]);
    await confirmForward(wrapper);
    deleteFromStore("m2");
    await nextTick();
    releaseFirst();
    await flushPromises();
    await nextTick();
    expect(sentContents(chatState.current.send)).toEqual(["one"]);
  });

  it("第一条等待期间第二条内容变化：第二条不得发送", async () => {
    chatState.current.messages[convId] = [
      msg({ msg_id: "m1", content: "one" }),
      msg({ msg_id: "m2", content: "two" }),
    ];
    let releaseFirst!: () => void;
    const firstPending = new Promise<void>((resolve) => {
      releaseFirst = resolve;
    });
    chatState.current.send.mockImplementation(async (conv: string, content: string, kind: string, _m: any, _r: any, _l: any, probe: any) => {
      if (probe) probe.localId = `lid:${content}`;
      if (content === "one") await firstPending;
      return mountedSendReturn(conv, content, kind);
    });
    const wrapper = await mountChat();
    await openBatchForward(wrapper, ["m1", "m2"]);
    await confirmForward(wrapper);
    changeContentInStore("m2", "two-edited");
    await nextTick();
    releaseFirst();
    await flushPromises();
    await nextTick();
    expect(sentContents(chatState.current.send)).toEqual(["one"]);
  });

  it("确认前来源已撤回：整批都不发送", async () => {
    chatState.current.messages[convId] = [
      msg({ msg_id: "m1", content: "one" }),
      msg({ msg_id: "m2", content: "two" }),
    ];
    const wrapper = await mountChat();
    await openBatchForward(wrapper, ["m1", "m2"]);
    recallInStore("m2");
    await nextTick();
    await confirmForward(wrapper);
    expect(chatState.current.send).not.toHaveBeenCalled();
    expect(forwardModal(wrapper).props("error")).toBeTruthy();
  });
});

describe("P1-06 逐条转发：部分成功只保留/重试明确失败项", () => {
  it("成功项移出选择，明确失败项保留；再次确认只发失败项", async () => {
    chatState.current.messages[convId] = [
      msg({ msg_id: "m1", content: "one" }),
      msg({ msg_id: "m2", content: "two" }),
      msg({ msg_id: "m3", content: "three" }),
    ];
    let failTwo = true;
    chatState.current.send.mockImplementation(async (conv: string, content: string, kind: string, _m: any, _r: any, _l: any, probe: any) => {
      if (probe) probe.localId = `lid:${content}`;
      if (content === "two" && failTwo) {
        if (probe) probe.error = "code=SEND_LOCAL_WRITE_FAILED 写库失败";
        throw new Error("code=SEND_LOCAL_WRITE_FAILED 写库失败");
      }
      return mountedSendReturn(conv, content, kind);
    });
    apiMock.getLatestMessages.mockResolvedValue([]); // 本地没有 local_id 对应记录 ⇒ 明确失败
    const wrapper = await mountChat();
    await openBatchForward(wrapper, ["m1", "m2", "m3"]);
    await confirmForward(wrapper);
    await flushPromises();
    await nextTick();

    expect(sentContents(chatState.current.send)).toEqual(["one", "two", "three"]);
    expect(apiMock.getLatestMessages).toHaveBeenCalledTimes(1); // 只对失败项对账
    expect(forwardModal(wrapper).exists()).toBe(true);
    expect(forwardModal(wrapper).props("count")).toBe(1); // 只剩失败项
    expect(forwardModal(wrapper).props("error")).toBe(t("msg.forwardPartial", { ok: 2, fail: 1 }));

    // 重试：只发失败项 m2，成功项 m1/m3 不再重发。
    failTwo = false;
    await confirmForward(wrapper);
    await flushPromises();
    await nextTick();
    expect(sentContents(chatState.current.send)).toEqual(["one", "two", "three", "two"]);
    expect(forwardModal(wrapper).exists()).toBe(false);
  });
});

describe("P1-06 结果未知：先查本地记录，绝不重复发送", () => {
  it("invoke 抛错但本地已入账（按 local_id 查到）：视为成功，不进入重试", async () => {
    chatState.current.messages[convId] = [msg({ msg_id: "m1", content: "one" })];
    chatState.current.send.mockImplementation(async (_conv: string, content: string, _kind: string, _m: any, _r: any, _l: any, probe: any) => {
      if (probe) {
        probe.localId = `lid:${content}`;
        probe.error = "ipc lost";
      }
      throw new Error("ipc lost");
    });
    apiMock.getLatestMessages.mockResolvedValue([
      { ...msg({ msg_id: "real-one", content: "one" }), local_id: "lid:one" },
    ]);
    const wrapper = await mountChat();
    await openBatchForward(wrapper, ["m1"]);
    await confirmForward(wrapper);
    await flushPromises();
    await nextTick();

    expect(apiMock.getLatestMessages).toHaveBeenCalledWith("peer", expect.any(Number));
    expect(chatState.current.send).toHaveBeenCalledTimes(1);
    expect(forwardModal(wrapper).exists()).toBe(false);
    expect(appState.toastError).not.toHaveBeenCalled();
  });

  for (const mode of ["per-message", "merged"] as const) {
    const label = mode === "per-message" ? "逐条" : "合并";
    it(`${label}转发：本地记录查不到但查询本身失败 ⇒ 状态未知，不重试`, async () => {
      chatState.current.messages[convId] = [msg({ msg_id: "m1", content: "one" })];
      chatState.current.send.mockImplementation(async (_conv: string, content: string, _kind: string, _m: any, _r: any, _l: any, probe: any) => {
        if (probe) {
          probe.localId = `lid:${mode}:${content}`;
          probe.error = "ipc lost";
        }
        throw new Error("ipc lost");
      });
      apiMock.getLatestMessages.mockRejectedValue(new Error("db busy"));
      const wrapper = await mountChat();
      await openBatchForward(wrapper, ["m1"], mode);
      await confirmForward(wrapper, "peer", mode);
      await flushPromises();
      await nextTick();

      expect(chatState.current.send).toHaveBeenCalledTimes(1);
      expect(apiMock.getLatestMessages).toHaveBeenCalledTimes(1);
      expect(forwardModal(wrapper).exists()).toBe(false); // 不留可再次确认的整批入口
      expect(appState.toast).toHaveBeenCalledWith(t("msg.stateUnknown"), "error");
    });
  }

  it("未知结果与明确失败同批：只保留明确失败项，未知项不被重试", async () => {
    chatState.current.messages[convId] = [
      msg({ msg_id: "m1", content: "one" }),
      msg({ msg_id: "m2", content: "two" }),
    ];
    let failTwo = true;
    chatState.current.send.mockImplementation(async (_conv: string, content: string, _kind: string, _m: any, _r: any, _l: any, probe: any) => {
      if (probe) {
        probe.localId = `lid:${content}`;
        probe.error = "ipc lost";
      }
      if (content === "one") throw new Error("ipc lost");
      if (content === "two" && failTwo) throw new Error("ipc lost");
      return mountedSendReturn("peer", content, "text");
    });
    // m1 的对账查询失败 ⇒ 未知；m2 的查询成功且查不到 ⇒ 明确失败。
    apiMock.getLatestMessages
      .mockRejectedValueOnce(new Error("db busy"))
      .mockResolvedValueOnce([])
      .mockResolvedValue([]);
    const wrapper = await mountChat();
    await openBatchForward(wrapper, ["m1", "m2"]);
    await confirmForward(wrapper);
    await flushPromises();
    await nextTick();

    expect(chatState.current.send).toHaveBeenCalledTimes(2);
    expect(forwardModal(wrapper).exists()).toBe(true);
    expect(forwardModal(wrapper).props("count")).toBe(1);
    expect(String(forwardModal(wrapper).props("error"))).toContain(t("msg.stateUnknown"));

    failTwo = false;
    await confirmForward(wrapper);
    await flushPromises();
    await nextTick();
    // 绝不重发 m1（one）；只重试明确失败的 m2（two）。
    expect(sentContents(chatState.current.send)).toEqual(["one", "two", "two"]);
    expect(forwardModal(wrapper).exists()).toBe(false);
  });

  it("群文件失败但没有可信判定（无 local_id 且错误无码）⇒ 保守不重试并提示状态未知", async () => {
    chatState.current.messages[convId] = [fileMsg("m1")];
    chatState.current.sendGroupFileTo.mockImplementation(async (_gid: string, _path: string, _msgId: string, _name: any, probe: any) => {
      if (probe) probe.error = "ipc timeout";
      return null;
    });
    const wrapper = await mountChat();
    await openBatchForward(wrapper, ["m1"]);
    await confirmForward(wrapper, "group:g2");
    await flushPromises();
    await nextTick();

    expect(chatState.current.sendGroupFileTo).toHaveBeenCalledTimes(1);
    expect(apiMock.getLatestMessages).not.toHaveBeenCalled();
    expect(forwardModal(wrapper).exists()).toBe(false);
    expect(appState.toast).toHaveBeenCalledWith(t("msg.stateUnknown"), "error");
  });

  it("群文件明确错误码（写库前拒绝）⇒ 保留为失败项并允许重试", async () => {
    chatState.current.messages[convId] = [fileMsg("m1")];
    let failFirst = true;
    chatState.current.sendGroupFileTo.mockImplementation(async (_gid: string, _path: string, _msgId: string, _name: any, probe: any) => {
      if (failFirst) {
        failFirst = false;
        if (probe) probe.error = "code=FILE_NOT_FOUND 文件不存在或不可读";
        return null;
      }
      return "tid";
    });
    const wrapper = await mountChat();
    await openBatchForward(wrapper, ["m1"]);
    await confirmForward(wrapper, "group:g2");
    await flushPromises();
    await nextTick();
    expect(chatState.current.sendGroupFileTo).toHaveBeenCalledTimes(1);
    expect(forwardModal(wrapper).exists()).toBe(true);
    expect(forwardModal(wrapper).props("count")).toBe(1);

    await confirmForward(wrapper, "group:g2");
    await flushPromises();
    await nextTick();
    expect(chatState.current.sendGroupFileTo).toHaveBeenCalledTimes(2);
    expect(forwardModal(wrapper).exists()).toBe(false);
  });
});

describe("P1-06 合并转发：只发一次、发送前校验、未知不重发", () => {
  it("确认后只发送一次合并卡片；重复确认/双击不会多发", async () => {
    chatState.current.messages[convId] = [
      msg({ msg_id: "m1", content: "one" }),
      msg({ msg_id: "m2", content: "two" }),
    ];
    let release!: () => void;
    const pending = new Promise<void>((resolve) => {
      release = resolve;
    });
    chatState.current.send.mockImplementation(async (conv: string, content: string, kind: string, _m: any, _r: any, _l: any, probe: any) => {
      if (probe) probe.localId = "lid:merge";
      await pending;
      return mountedSendReturn(conv, content, kind);
    });
    const wrapper = await mountChat();
    await openBatchForward(wrapper, ["m1", "m2"], "merged");
    await confirmForward(wrapper, "peer", "merged");
    // 提交中再次确认：被 busy 闸挡住。
    forwardModal(wrapper).vm.$emit("pick", "peer", "merged");
    await nextTick();
    expect(chatState.current.send).toHaveBeenCalledTimes(1);
    expect(chatState.current.send.mock.calls[0][2]).toBe("merge");
    release();
    await flushPromises();
    await nextTick();
    expect(chatState.current.send).toHaveBeenCalledTimes(1);
    expect(forwardModal(wrapper).exists()).toBe(false);
  });

  it("确认前来源被撤回：不发送合并卡片", async () => {
    chatState.current.messages[convId] = [
      msg({ msg_id: "m1", content: "one" }),
      msg({ msg_id: "m2", content: "two" }),
    ];
    const wrapper = await mountChat();
    await openBatchForward(wrapper, ["m1", "m2"], "merged");
    recallInStore("m2");
    await nextTick();
    await confirmForward(wrapper, "peer", "merged");
    expect(chatState.current.send).not.toHaveBeenCalled();
    expect(forwardModal(wrapper).props("error")).toBe(t("favorite.msgGone"));
  });

  it("合并发送 invoke 抛错但本地已入账：核对到记录即视为成功，不重发", async () => {
    chatState.current.messages[convId] = [
      msg({ msg_id: "m1", content: "one" }),
      msg({ msg_id: "m2", content: "two" }),
    ];
    chatState.current.send.mockImplementation(async (_conv: string, _content: string, _kind: string, _m: any, _r: any, _l: any, probe: any) => {
      if (probe) {
        probe.localId = "lid:merge";
        probe.error = "ipc lost";
      }
      throw new Error("ipc lost");
    });
    apiMock.getLatestMessages.mockResolvedValue([
      { ...msg({ msg_id: "real-merge", content: "{}", kind: "merge" }), local_id: "lid:merge" },
    ]);
    const wrapper = await mountChat();
    await openBatchForward(wrapper, ["m1", "m2"], "merged");
    await confirmForward(wrapper, "peer", "merged");
    await flushPromises();
    await nextTick();
    expect(apiMock.getLatestMessages).toHaveBeenCalledWith("peer", expect.any(Number));
    expect(chatState.current.send).toHaveBeenCalledTimes(1);
    expect(forwardModal(wrapper).exists()).toBe(false);
  });

  it("合并发送明确失败（本地无记录）：保留选择可重试，且只发一次每次", async () => {
    chatState.current.messages[convId] = [
      msg({ msg_id: "m1", content: "one" }),
      msg({ msg_id: "m2", content: "two" }),
    ];
    let fail = true;
    chatState.current.send.mockImplementation(async (conv: string, content: string, kind: string, _m: any, _r: any, _l: any, probe: any) => {
      if (probe) probe.localId = "lid:merge";
      if (fail) {
        if (probe) probe.error = "code=SEND_LOCAL_WRITE_FAILED 写库失败";
        throw new Error("code=SEND_LOCAL_WRITE_FAILED 写库失败");
      }
      return mountedSendReturn(conv, content, kind);
    });
    apiMock.getLatestMessages.mockResolvedValue([]);
    const wrapper = await mountChat();
    await openBatchForward(wrapper, ["m1", "m2"], "merged");
    await confirmForward(wrapper, "peer", "merged");
    await flushPromises();
    await nextTick();
    expect(forwardModal(wrapper).exists()).toBe(true);
    expect(String(forwardModal(wrapper).props("error"))).toBeTruthy();
    expect(chatState.current.send).toHaveBeenCalledTimes(1);

    fail = false;
    await confirmForward(wrapper, "peer", "merged");
    await flushPromises();
    await nextTick();
    expect(chatState.current.send).toHaveBeenCalledTimes(2);
    expect(forwardModal(wrapper).exists()).toBe(false);
  });
});
