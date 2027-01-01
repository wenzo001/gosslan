import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { enableAutoUnmount, flushPromises, mount } from "@vue/test-utils";
import { nextTick } from "vue";
import { t } from "@/i18n";
import ForwardModal from "./message/ForwardModal.vue";
import PrimaryBtn from "./ui/PrimaryBtn.vue";
import ConfirmDialog from "./ui/ConfirmDialog.vue";
import DropSendConfirm from "./chat/DropSendConfirm.vue";
import MessageComposer from "./chat/MessageComposer.vue";
import ActionSheet from "./ActionSheet.vue";
import ConversationListItem from "./conversation/ConversationListItem.vue";
import { installEscapeCoordinator } from "@/boot/boot";

const chatState = vi.hoisted(() => ({ current: null as any }));
vi.mock("@/stores/useChatStore", async () => {
  const { reactive } = await import("vue");
  chatState.current = reactive({
    conversations: [] as Array<Record<string, unknown>>,
    groups: [{ id: "b", members: ["a", "b", "c"] }],
    mentionedConvs: new Set<string>(),
    activeAnnouncements: new Map<string, unknown>(),
    openTodoByConv: {} as Record<string, unknown>,
    peerOnlineOf: () => null,
  });
  return { useChatStore: () => chatState.current };
});
vi.mock("@/stores/useAppStore", () => ({
  useAppStore: () => ({ isMobile: false, chatStyle: { fontSize: 14 }, themeColor: "#007aff" }),
}));
vi.mock("@/composables/useMemberProfile", () => ({
  useMemberProfile: () => ({ memberProfile: () => ({ avatar: null }) }),
}));

enableAutoUnmount(afterEach);
beforeEach(() => {
  chatState.current.conversations = [
    { id: "a", kind: "single", name: "Alpha" },
    { id: "group:b", kind: "group", name: "Beta" },
  ];
});
const global = {
  directives: { pressRipple: () => {} },
  stubs: { AvatarBox: true, Icon: true, OverlayScroll: { template: "<div><slot/></div>" } },
};
/** 可外部触发 close 的 BaseModal 替身（真 Reka portal 会把内容挂到 body，wrapper 里取不到）。 */
const passThroughModal = {
  props: ["open", "title"],
  emits: ["close", "confirm"],
  template: '<div><button type="button" data-stub-close @click="$emit(\'close\')">x</button><slot/><slot name="footer"/></div>',
};

it.each([
  { count: 1, mode: undefined, expected: "per-message" },
  { count: 3, mode: "merged" as const, expected: "merged" },
])("selecting recipients never forwards before confirmation ($count messages)", async ({ count, mode, expected }) => {
  const wrapper = mount(ForwardModal, {
    props: { open: true, kind: "text", snippet: "demo", mode, count },
    global: {
      ...global,
      stubs: { ...global.stubs, BaseModal: { template: "<div><slot/><slot name='footer'/></div>" } },
    },
  });
  for (const name of ["Alpha", "Beta"]) {
    wrapper.get(`[title="${name}"]`).element.closest("button")!.click();
    await nextTick();
    expect(wrapper.emitted("pick")).toBeUndefined();
  }
  const confirm = wrapper.getComponent(PrimaryBtn);
  expect(confirm.text().trim()).not.toBe("");
  await Promise.all([confirm.trigger("click"), confirm.trigger("click")]);
  expect(wrapper.emitted("pick")).toEqual([["group:b", expected]]);
  await wrapper.setProps({ open: false });
  await wrapper.setProps({ open: true });
  expect(wrapper.getComponent(PrimaryBtn).props("disabled")).toBe(true);
});

async function clickBackdrop() {
  await flushPromises();
  // Reka installs the document pointer listener on the next task.
  await new Promise((resolve) => setTimeout(resolve, 10));
  const overlay = document.querySelector<HTMLElement>(".gosslan-dialog-overlay")!;
  overlay.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, pointerType: "mouse", button: 0 }));
  overlay.click();
  await flushPromises();
}

it("ordinary confirmation still dismisses on outside click", async () => {
  const wrapper = mount(ConfirmDialog, { props: { open: true, title: "Test", confirmLabel: "OK" }, global });
  await clickBackdrop();
  expect(wrapper.emitted("cancel")).toHaveLength(1);
});

it("file drop keeps pending files on outside click", async () => {
  const wrapper = mount(DropSendConfirm, {
    props: { open: true, body: "Alpha", items: ["a.txt", "b.txt"] },
    global,
  });
  await clickBackdrop();
  expect(wrapper.emitted("cancel")).toBeUndefined();
  expect(wrapper.emitted("confirm")).toBeUndefined();
});

it("file drop survives window blur and a second outside click", async () => {
  const wrapper = mount(DropSendConfirm, {
    props: { open: true, body: "Alpha", items: ["a.txt", "b.txt"] },
    global,
  });
  window.dispatchEvent(new Event("blur"));
  await clickBackdrop();
  await clickBackdrop();
  expect(wrapper.emitted("cancel")).toBeUndefined();
  expect(wrapper.emitted("confirm")).toBeUndefined();
});

it("Esc cancels pending files exactly once", async () => {
  const wrapper = mount(DropSendConfirm, {
    props: { open: true, body: "Alpha", items: ["a.txt", "b.txt"] },
    global,
  });
  await flushPromises();
  document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  await flushPromises();
  expect(wrapper.emitted("cancel")).toHaveLength(1);
  expect(wrapper.emitted("confirm")).toBeUndefined();
});

it("Esc on the drag confirm cancels once and never closes the window underneath", async () => {
  const closeWindow = vi.fn();
  const dispose = installEscapeCoordinator(closeWindow);
  try {
    const wrapper = mount(DropSendConfirm, {
      props: { open: true, body: "Alpha", items: ["a.txt", "b.txt"] },
      global,
    });
    await flushPromises();
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await flushPromises();
    await Promise.resolve();
    expect(wrapper.emitted("cancel")).toHaveLength(1);
    expect(wrapper.emitted("confirm")).toBeUndefined();
    expect(closeWindow).not.toHaveBeenCalled();
  } finally {
    dispose();
  }
});

it("Esc coordinator: an open layer owns the key even when it unmounts synchronously; the next Esc closes the window", async () => {
  // 旧实现用 setTimeout(0) 再看 DOM：菜单在 document 冒泡阶段同步卸载后，宏任务里已找不到
  // 浮层节点 ⇒ 同一次 Esc 又把窗口关了。这里用「同步移除 role=menu」复现该时序。
  const closeWindow = vi.fn();
  const dispose = installEscapeCoordinator(closeWindow);
  const menu = document.createElement("div");
  menu.setAttribute("role", "menu");
  document.body.appendChild(menu);
  const removeOnEsc = (e: KeyboardEvent) => {
    if (e.key === "Escape") menu.remove();
  };
  document.addEventListener("keydown", removeOnEsc);
  try {
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await Promise.resolve();
    expect(menu.isConnected).toBe(false);
    expect(closeWindow).not.toHaveBeenCalled();

    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await Promise.resolve();
    expect(closeWindow).toHaveBeenCalledTimes(1);
  } finally {
    document.removeEventListener("keydown", removeOnEsc);
    menu.remove();
    dispose();
  }
});

it("Esc coordinator waits for later window handlers, ignores repeat/IME, and closes only when unconsumed", async () => {
  const closeWindow = vi.fn();
  const dispose = installEscapeCoordinator(closeWindow);
  // 组件级 window 监听在 boot 之后注册：它 consume 的这一发不能再关窗口。
  const consume = (e: KeyboardEvent) => {
    if (e.key === "Escape") e.preventDefault();
  };
  window.addEventListener("keydown", consume);
  try {
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await Promise.resolve();
    expect(closeWindow).not.toHaveBeenCalled();
    window.removeEventListener("keydown", consume);

    // 长按 Esc 的 repeat 不跨层：既不被组件消费，也不关窗口
    const repeat = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true, repeat: true });
    document.body.dispatchEvent(repeat);
    await Promise.resolve();
    expect(closeWindow).not.toHaveBeenCalled();

    // 输入法选词时的 Esc 归输入法，窗口保留
    const ime = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    Object.defineProperty(ime, "keyCode", { value: 229 });
    document.body.dispatchEvent(ime);
    await Promise.resolve();
    expect(closeWindow).not.toHaveBeenCalled();

    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    await Promise.resolve();
    expect(closeWindow).toHaveBeenCalledTimes(1);
  } finally {
    window.removeEventListener("keydown", consume);
    dispose();
  }
});

it("selecting a recipient still never forwards when that target disappears before confirmation", async () => {
  const wrapper = mount(ForwardModal, {
    props: { open: true, kind: "text", snippet: "demo" },
    global: {
      ...global,
      stubs: { ...global.stubs, BaseModal: { template: "<div><slot/><slot name='footer'/></div>" } },
    },
  });
  await wrapper.get('[title="Alpha"]').trigger("click");
  expect(wrapper.getComponent(PrimaryBtn).props("disabled")).toBe(false);
  // 目标失效：群解散/切账号后会话从列表消失
  chatState.current.conversations = chatState.current.conversations.filter((c: { id: string }) => c.id !== "a");
  await nextTick();
  expect(wrapper.getComponent(PrimaryBtn).props("disabled")).toBe(true);
  await wrapper.getComponent(PrimaryBtn).trigger("click");
  expect(wrapper.emitted("pick")).toBeUndefined();
});

it("submitting locks confirm and close, keeps the picked target on failure, and allows a retry", async () => {
  const wrapper = mount(ForwardModal, {
    props: { open: true, kind: "text", snippet: "demo" },
    global: { ...global, stubs: { ...global.stubs, BaseModal: passThroughModal } },
  });
  await wrapper.get('[title="Alpha"]').trigger("click");
  const confirm = wrapper.getComponent(PrimaryBtn);
  await Promise.all([confirm.trigger("click"), confirm.trigger("click")]);
  expect(wrapper.emitted("pick")).toEqual([["a", "per-message"]]);

  // 父级进入提交中：按钮禁用、关闭被拦下、已选目标仍保留
  await wrapper.setProps({ busy: true });
  expect(wrapper.getComponent(PrimaryBtn).props("disabled")).toBe(true);
  await wrapper.getComponent(PrimaryBtn).trigger("click");
  expect(wrapper.emitted("pick")).toHaveLength(1);
  await wrapper.get("[data-stub-close]").trigger("click");
  await nextTick();
  expect(wrapper.emitted("close")).toBeUndefined();
  expect(wrapper.get('[title="Alpha"]').element.closest("button")!.getAttribute("aria-pressed")).toBe("true");

  // 失败：busy 复位 + error；选中目标仍在，可再次确认（只发一次）
  await wrapper.setProps({ busy: false, error: "forward failed" });
  expect(wrapper.text()).toContain("forward failed");
  expect(wrapper.getComponent(PrimaryBtn).props("disabled")).toBe(false);
  await wrapper.getComponent(PrimaryBtn).trigger("click");
  expect(wrapper.emitted("pick")).toEqual([["a", "per-message"], ["a", "per-message"]]);

  // 提交结束后取消/关闭恢复可用
  await wrapper.get("[data-stub-close]").trigger("click");
  expect(wrapper.emitted("close")).toHaveLength(1);

  // 父级关闭弹窗时选中态才被清空（重新打开不能复用上次目标）
  await wrapper.setProps({ open: false });
  await wrapper.setProps({ open: true, busy: false, error: "" });
  expect(wrapper.getComponent(PrimaryBtn).props("disabled")).toBe(true);
});

it("Esc in code-message mode cancels the code block and never closes the window", async () => {
  const closeWindow = vi.fn();
  const dispose = installEscapeCoordinator(closeWindow);
  try {
    const wrapper = mount(MessageComposer, { attachTo: document.body, props: { convId: "a" }, global });
    await flushPromises();
    await wrapper.get(`button[aria-label="${t("chat.composer.code")}"]`).trigger("click");
    expect(wrapper.text()).toContain(t("chat.composer.codeCancel"));
    const editor = wrapper.get<HTMLElement>(".gosslan-composer-editor").element;
    editor.focus();
    const ev = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    editor.dispatchEvent(ev);
    await flushPromises();
    await Promise.resolve();
    expect(ev.defaultPrevented).toBe(true);
    expect(wrapper.text()).not.toContain(t("chat.composer.codeCancel"));
    expect(closeWindow).not.toHaveBeenCalled();
  } finally {
    dispose();
  }
});

it("modals without a description do not leave a dangling aria-describedby", async () => {
  const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
  try {
    const wrapper = mount(ConfirmDialog, { props: { open: true, title: "Test", confirmLabel: "OK" }, global });
    await flushPromises();
    const dialog = document.querySelector('[role="dialog"]');
    expect(dialog).not.toBeNull();
    expect(dialog!.hasAttribute("aria-describedby")).toBe(false);
    expect(
      warn.mock.calls.some((args) => String(args[0]).includes("Missing `Description`")),
    ).toBe(false);
    wrapper.unmount();
  } finally {
    warn.mockRestore();
  }
});

it("action sheets without a description do not leave a dangling aria-describedby", async () => {
  const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
  try {
    const wrapper = mount(ActionSheet, { props: { open: true, title: "Actions" }, global });
    await flushPromises();
    const sheet = document.querySelector('[role="dialog"]');
    expect(sheet).not.toBeNull();
    expect(sheet!.hasAttribute("aria-describedby")).toBe(false);
    expect(
      warn.mock.calls.some((args) => String(args[0]).includes("Missing `Description`")),
    ).toBe(false);
    wrapper.unmount();
  } finally {
    warn.mockRestore();
  }
});

it("composer blank card and toolbar space focus the editor, attachment action stays independent", async () => {
  const wrapper = mount(MessageComposer, { attachTo: document.body, props: { convId: "a" }, global });
  await flushPromises();
  const editor = wrapper.get<HTMLElement>(".gosslan-composer-editor").element;
  const attach = wrapper.get<HTMLButtonElement>(`button[aria-label="${t("chat.composer.sendFile")}"]`);
  attach.element.focus();
  await attach.trigger("click");
  expect(wrapper.emitted("attach")).toHaveLength(1);
  expect(document.activeElement === editor).toBe(false);
  for (const space of [wrapper.get(".gosslan-composer").element, attach.element.parentElement!]) {
    editor.blur();
    space.dispatchEvent(new MouseEvent("click", { bubbles: true, button: 0 }));
    await nextTick();
    expect(document.activeElement === editor).toBe(true);
  }
  expect(wrapper.emitted("attach")).toHaveLength(1);
});

it("composer blank click restores the remembered caret and leaves tool buttons alone", async () => {
  const wrapper = mount(MessageComposer, { attachTo: document.body, props: { convId: "a" }, global });
  await flushPromises();
  const card = wrapper.get<HTMLElement>(".gosslan-composer").element;
  const editor = wrapper.get<HTMLElement>(".gosslan-composer-editor").element;
  const attach = wrapper.get<HTMLButtonElement>(`button[aria-label="${t("chat.composer.sendFile")}"]`);
  editor.textContent = "hello world";
  editor.focus();
  const range = document.createRange();
  range.setStart(editor.firstChild!, 3);
  range.collapse(true);
  const sel = window.getSelection()!;
  sel.removeAllRanges();
  sel.addRange(range);
  document.dispatchEvent(new Event("selectionchange"));

  // 焦点被工具按钮拿走（等价于刚点过附件但未发送），再点输入卡空白
  attach.element.focus();
  await nextTick();
  const down = new MouseEvent("mousedown", { bubbles: true, cancelable: true, button: 0 });
  card.dispatchEvent(down);
  expect(down.defaultPrevented).toBe(true);
  card.dispatchEvent(new MouseEvent("click", { bubbles: true, button: 0 }));
  await nextTick();
  expect(document.activeElement).toBe(editor);
  expect(window.getSelection()?.anchorOffset).toBe(3);

  // 按钮上的 mousedown 不被空白聚焦逻辑拦截（点击仍走按钮自己的动作）
  const btnDown = new MouseEvent("mousedown", { bubbles: true, cancelable: true, button: 0 });
  attach.element.dispatchEvent(btnDown);
  expect(btnDown.defaultPrevented).toBe(false);
});

it("group avatar layers cannot cover unread count and reading clears the badge", async () => {
  const conv = {
    id: "group:b", kind: "group" as const, name: "Beta", avatar: null, last_msg: null,
    last_ts: null, pinned: false, unread: 124,
  };
  const wrapper = mount(ConversationListItem, { props: { conv, active: false, online: null }, global });
  const badge = wrapper.get(".unread-badge");
  const avatar = wrapper.get("[data-group-avatar]");
  expect(badge.text()).toBe("99+");
  expect(avatar.element.contains(badge.element)).toBe(false);
  // happy-dom has no paint engine. Test the actual rendered stacking context or a layer above the z-10 group chip.
  const isolated = avatar.classes().some((name) => ["isolate", "z-0"].includes(name));
  const raised = badge.classes().some((name) => /^z-\[?(\d+)\]?$/.test(name) && Number(name.replace(/\D/g, "")) > 10);
  expect(isolated || raised).toBe(true);
  // 12：徽标必须在头像裁剪层之外，且祖上没有 overflow-hidden/clip（不会被裁圆角）。
  const anchor = wrapper.get("[data-avatar-anchor]");
  expect(anchor.classes()).toContain("isolate");
  let node: Element | null = badge.element.parentElement;
  while (node && node !== wrapper.element) {
    expect(node.classList.contains("overflow-hidden") || node.classList.contains("overflow-clip")).toBe(false);
    node = node.parentElement;
  }
  // 层叠：徽标 z-20 压过头像内群标 z-10；isolate 把 z 关在头像格内，不会越级盖过菜单/弹窗。
  const chip = wrapper.get("[data-group-avatar] span").element;
  const z = (el: Element) => Number((/z-(\[)?(\d+)/.exec(el.className) ?? [])[2] ?? 0);
  expect(z(badge.element)).toBeGreaterThan(z(chip));
  expect(z(badge.element)).toBeGreaterThan(0);
  // 高 DPI 可验证判据：徽标尺寸/位置全部是 CSS px + 相对定位，不依赖位图或固定 DPR 像素。
  expect(badge.classes()).toEqual(expect.arrayContaining(["h-4", "min-w-4", "absolute", "-right-1", "-top-1", "z-20"]));
  await wrapper.setProps({ conv: { ...conv, unread: 0 } });
  expect(wrapper.find(".unread-badge").exists()).toBe(false);
  for (const [n, text] of [[1, "1"], [10, "10"], [99, "99"], [100, "99+"]] as const) {
    await wrapper.setProps({ conv: { ...conv, unread: n } });
    expect(wrapper.get(".unread-badge").text()).toBe(text);
  }
});
