import { describe, expect, it } from "vitest";
import { mount } from "@vue/test-utils";
import { defineComponent, h } from "vue";
import { createPinia } from "pinia";
import GroupTasksHelp from "./GroupTasksHelp.vue";
import BaseModal from "@/components/BaseModal.vue";

const BaseModalStub = defineComponent({
  name: "BaseModal",
  props: { open: Boolean, title: String, width: String, fullscreen: Boolean },
  emits: ["close"],
  setup(props, { slots }) {
    return () =>
      props.open
        ? h("div", { role: "dialog", "data-modal": "" }, [
            h("h3", {}, props.title ?? ""),
            slots.default?.(),
            slots.footer?.(),
          ])
        : null;
  },
});

function mountHelp(open: boolean) {
  return mount(GroupTasksHelp, {
    props: { open },
    global: {
      plugins: [createPinia()],
      stubs: { BaseModal: BaseModalStub },
    },
  });
}

describe("GroupTasksHelp（弹窗形态）", () => {
  it("以 BaseModal 弹窗呈现标题与正文，不再是行内卡片", () => {
    const w = mountHelp(true);
    const modal = w.findComponent(BaseModal);
    expect(modal.props("open")).toBe(true);
    expect(modal.props("title")).toBeTruthy();
    expect(w.find('[role="dialog"]').exists()).toBe(true);
    expect(w.find('[role="dialog"] #group-tasks-help-card').exists()).toBe(true);
    expect(w.find('[role="group"]').attributes("aria-label")).toBeTruthy();
    w.unmount();
  });

  it("知道了按钮 emit close", async () => {
    const w = mountHelp(true);
    const buttons = w.findAll("button");
    await buttons[buttons.length - 1].trigger("click");
    expect(w.emitted("close")?.length).toBe(1);
    w.unmount();
  });

  it("open=false 不渲染弹窗内容", () => {
    const w = mountHelp(false);
    expect(w.find('[role="dialog"]').exists()).toBe(false);
    expect(w.find("#group-tasks-help-card").exists()).toBe(false);
    w.unmount();
  });
});
