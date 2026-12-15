import { describe, expect, it } from "vitest";
import { mount } from "@vue/test-utils";
import { createPinia } from "pinia";
import MessageReceipt from "./MessageReceipt.vue";

function mountReceipt(props: Record<string, unknown>) {
  return mount(MessageReceipt, {
    props: {
      state: "sending",
      title: "",
      isGroup: false,
      msgKey: "spec-1",
      ...props,
    } as never,
    global: { plugins: [createPinia()] },
  });
}

describe("MessageReceipt（T2/T4 单聊五态渲染）", () => {
  it("sending 带取消键时渲染取消按钮并可 emit", async () => {
    const w = mountReceipt({ canCancelSend: true });
    const cancel = w.find("[data-cancel-send]");
    expect(cancel.exists()).toBe(true);
    await cancel.trigger("click");
    expect(w.emitted("cancel")?.length).toBe(1);
    w.unmount();
  });

  it("delivered 与 read 都有双勾层，但已读层用专用 token 且有加粗 + 圆点", async () => {
    const w = mountReceipt({ state: "read" });
    const read = w.find('[data-receipt-state="read"]');
    expect(read.exists()).toBe(true);
    expect(read.find("svg").attributes("stroke-width")).toBe("2.4");
    expect(read.html()).toContain("--gosslan-receipt-read");
    expect(read.find(".rounded-full").exists()).toBe(true);
    w.unmount();
  });

  it("failed + retryable 渲染重发按钮并 emit retry", async () => {
    const w = mountReceipt({ state: "failed", canRetry: true, retryable: true });
    const btn = w.find('button[aria-label]');
    expect(btn.exists()).toBe(true);
    await btn.trigger("click");
    expect(w.emitted("retry")?.length).toBe(1);
    w.unmount();
  });
});
