import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { defineComponent, ref } from "vue";
import { enableAutoUnmount, flushPromises, shallowMount } from "@vue/test-utils";
import { t } from "@/i18n";

const mocks = vi.hoisted(() => ({
  preview: vi.fn(),
  clear: vi.fn(),
  retry: vi.fn(),
  toast: vi.fn(),
  toastError: vi.fn(),
  refreshConversations: vi.fn(async () => {}),
  loadMessages: vi.fn(async () => {}),
}));

const previewValue = {
  throughId: 42,
  boundary: 7,
  count: 12,
  attachments: 4,
  reclaimableBytes: 8 * 1024 * 1024,
  retainedAttachments: 2,
  retainedReasons: ["favorite", "other_chat"],
};

vi.mock("@/api", () => ({
  api: {
    previewHistoryCleanup: mocks.preview,
    clearLocalHistory: mocks.clear,
    retryFileReclaim: mocks.retry,
    onBotChanged: vi.fn(async () => () => {}),
    botDelete: vi.fn(async () => {}),
  },
  APP_ACTION: {},
  onAction: vi.fn(() => () => {}),
}));

vi.mock("@/stores/useChatStore", async () => {
  const { reactive: r } = await import("vue");
  const state = r({
    conversations: [
      { id: "a", kind: "single", name: "Alpha", avatar: null, last_msg: "hello", last_ts: 1, pinned: false, unread: 0 },
    ],
    friends: [],
    friendsLoaded: true,
    friendsError: null,
    groups: [],
    groupTodoRows: {},
    favorites: [],
    operations: [],
    peers: [],
    pendingRequests: [],
    myTaskBadge: 0,
    activeConv: null,
    nicknameOf: (id: string) => id,
    refreshConversations: mocks.refreshConversations,
    loadMessages: mocks.loadMessages,
  });
  return { useChatStore: () => state };
});

vi.mock("@/stores/useAppStore", () => ({
  useAppStore: () => ({
    isMobile: false,
    device: { device_id: "me", nickname: "Me" },
    present: true,
    groupDnd: {},
    keyboardOpen: false,
    taskRedesignEnabled: true,
    setGroupDnd: vi.fn(async () => true),
    setMobileView: vi.fn(),
    openMyTasks: vi.fn(),
    openTaskCenter: vi.fn(),
    toast: mocks.toast,
    toastError: mocks.toastError,
  }),
}));

vi.mock("vue-router", () => ({ useRouter: () => ({ push: vi.fn(), replace: vi.fn() }) }));
vi.mock("@/router/navigation", () => ({ pushRoute: vi.fn(async () => {}) }));
vi.mock("@tanstack/vue-query", () => ({ useQueryClient: () => ({ invalidateQueries: vi.fn() }) }));
vi.mock("@/composables/useBotsQuery", () => ({ useBotsQuery: () => ({ data: ref([]) }) }));
vi.mock("@/utils/botsQuery", () => ({ invalidateBots: vi.fn() }));
vi.mock("@/composables/useSearchKeyword", () => ({
  clearSearchKeyword: vi.fn(),
  useSearchKeyword: () => ({ keyword: ref(""), query: ref("") }),
}));
vi.mock("@/composables/useRecentSearches", () => ({
  addRecentSearch: vi.fn(),
  useRecentSearches: () => ({ recentSearches: ref<string[]>([]), removeRecentSearch: vi.fn(), clearRecentSearches: vi.fn() }),
}));
vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({ onDragDropEvent: async () => () => {} }),
}));
vi.mock("@/composables/useDropSend", async () => {
  const { computed } = await import("vue");
  return {
    useDropSend: () => ({
      pending: ref(null),
      body: computed(() => ""),
      items: computed(() => []),
      stage: vi.fn(async () => {}),
      confirm: vi.fn(),
      cancel: vi.fn(),
      sendFiles: vi.fn(async () => {}),
    }),
  };
});

import ConversationList from "./ConversationList.vue";
import { clearSearchKeyword } from "@/composables/useSearchKeyword";

enableAutoUnmount(afterEach);

const ConfirmStub = defineComponent({
  name: "ConfirmDialog",
  props: ["open", "title", "confirmLabel", "cancelLabel", "danger", "confirmDisabled", "busy"],
  emits: ["confirm", "cancel"],
  template: `
    <div v-if="open" data-confirm-stub :data-busy="String(!!busy)" :data-danger="String(!!danger)" :data-label="confirmLabel" :data-cancel-label="cancelLabel">
      <button type="button" data-confirm :disabled="confirmDisabled || busy" @click="$emit('confirm')">{{ confirmLabel }}</button>
      <button type="button" data-cancel :disabled="busy" @click="$emit('cancel')">{{ cancelLabel }}</button>
      <slot />
    </div>
  `,
});

async function mountList() {
  const wrapper = shallowMount(ConversationList, {
    props: { view: "chats" },
    global: {
      stubs: { ConfirmDialog: ConfirmStub, DropSendConfirm: true },
      directives: { pressRipple: () => {} },
    },
  });
  await flushPromises();
  return wrapper;
}

function openCleanup(wrapper: Awaited<ReturnType<typeof mountList>>) {
  const state = (wrapper.vm.$ as unknown as { setupState: Record<string, unknown> }).setupState;
  // script setup 的 ref 在 setupState（proxyRefs）上已是解包值，赋值即写回 ref。
  state.pendingDelete = { id: "a", kind: "single", name: "Alpha", unread: 0 };
}

describe("ConversationList 左栏视图切换", () => {
  it("通讯录 ↔ 聊天切换时清空共享搜索词（搜索词不会串台过滤会话）", async () => {
    const wrapper = await mountList();
    const clear = vi.mocked(clearSearchKeyword);
    clear.mockClear();
    await wrapper.setProps({ view: "contacts" });
    await flushPromises();
    expect(clear).toHaveBeenCalledTimes(1);
  });
});

describe("ConversationList 清理确认（05）", () => {
  beforeEach(() => {
    mocks.preview.mockReset();
    mocks.clear.mockReset();
    mocks.retry.mockReset();
    mocks.toast.mockReset();
    mocks.toastError.mockReset();
    mocks.refreshConversations.mockClear();
    mocks.loadMessages.mockClear();
    mocks.preview.mockResolvedValue(previewValue);
  });

  it("shows counted scope, estimated reclaim and retained reasons, then confirms with the frozen range", async () => {
    const wrapper = await mountList();
    openCleanup(wrapper);
    await flushPromises();
    expect(mocks.preview).toHaveBeenCalledWith("a");
    const dialog = wrapper.get("[data-confirm-stub]");
    expect(dialog.text()).toContain("12");
    expect(dialog.text()).toContain("8.0 MB");
    expect(dialog.text()).toContain(t("conv.historyRetain.favorite"));
    expect(dialog.text()).toContain(t("conv.historyRetain.other_chat"));
    expect(dialog.attributes("data-label")).toBe(t("conv.clearLocal"));
    expect(dialog.get("[data-confirm]").attributes("disabled")).toBeUndefined();

    mocks.clear.mockResolvedValue({ removed: 12, freedBytes: 8 * 1024 * 1024, pendingAttachments: 0 });
    await dialog.get("[data-confirm]").trigger("click");
    await flushPromises();
    expect(mocks.clear).toHaveBeenCalledWith("a", 42, 7);
    expect(mocks.loadMessages).toHaveBeenCalledWith("a");
    expect(mocks.refreshConversations).toHaveBeenCalled();
    expect(wrapper.find("[data-confirm-stub]").exists()).toBe(false);
    expect(mocks.toast).toHaveBeenCalledWith(expect.stringContaining("12"), "success");
  });

  it("blocks double submit while clearing, keeps pending attachments, and retries only the reclaim", async () => {
    let resolveClear!: (v: unknown) => void;
    mocks.clear.mockImplementationOnce(() => new Promise((r) => { resolveClear = r; }));
    mocks.retry.mockResolvedValueOnce({ freedBytes: 2 * 1024 * 1024, pendingAttachments: 0 });
    const wrapper = await mountList();
    openCleanup(wrapper);
    await flushPromises();
    const confirm = wrapper.get("[data-confirm]");
    await Promise.all([confirm.trigger("click"), confirm.trigger("click")]);
    expect(mocks.clear).toHaveBeenCalledTimes(1);
    expect(wrapper.get("[data-confirm-stub]").attributes("data-busy")).toBe("true");
    expect(wrapper.get("[data-cancel]").attributes("disabled")).toBeDefined();

    resolveClear({ removed: 12, freedBytes: 6 * 1024 * 1024, pendingAttachments: 1 });
    await flushPromises();
    expect(mocks.refreshConversations).toHaveBeenCalled();
    const dialog = wrapper.get("[data-confirm-stub]");
    expect(dialog.text()).toContain("6.0 MB");
    expect(dialog.text()).toContain("1");
    expect(dialog.attributes("data-label")).toBe(t("conv.historyRetryReclaim"));

    await dialog.get("[data-confirm]").trigger("click");
    await flushPromises();
    expect(mocks.retry).toHaveBeenCalledTimes(1);
    expect(wrapper.find("[data-confirm-stub]").exists()).toBe(false);
    expect(mocks.toast).toHaveBeenLastCalledWith(expect.stringContaining("8.0 MB"), "success");
  });

  it("keeps the frozen range and allows retry after clear failure, and after preview failure", async () => {
    mocks.preview.mockRejectedValueOnce(new Error("preview failed"));
    const wrapper = await mountList();
    openCleanup(wrapper);
    await flushPromises();
    let dialog = wrapper.get("[data-confirm-stub]");
    expect(dialog.attributes("data-label")).toBe(t("common.retry"));
    expect(dialog.text()).toContain(t("conv.historyPreviewFail"));
    mocks.preview.mockResolvedValueOnce(previewValue);
    await dialog.get("[data-confirm]").trigger("click");
    await flushPromises();
    dialog = wrapper.get("[data-confirm-stub]");
    expect(dialog.attributes("data-label")).toBe(t("conv.clearLocal"));

    mocks.clear.mockRejectedValueOnce(new Error("clear failed"));
    mocks.clear.mockResolvedValueOnce({ removed: 12, freedBytes: 0, pendingAttachments: 0 });
    await dialog.get("[data-confirm]").trigger("click");
    await flushPromises();
    dialog = wrapper.get("[data-confirm-stub]");
    expect(dialog.text()).toContain(t("conv.historyClearFail"));
    expect(dialog.attributes("data-label")).toBe(t("common.retry"));
    // 失败重试复用预览时冻结的 throughId/boundary，不重新预览
    const previewCalls = mocks.preview.mock.calls.length;
    await dialog.get("[data-confirm]").trigger("click");
    await flushPromises();
    expect(mocks.preview.mock.calls.length).toBe(previewCalls);
    expect(mocks.clear).toHaveBeenCalledTimes(2);
    expect(mocks.clear).toHaveBeenLastCalledWith("a", 42, 7);
    expect(wrapper.find("[data-confirm-stub]").exists()).toBe(false);
  });
});
