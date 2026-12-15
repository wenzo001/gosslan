import { describe, expect, it } from "vitest";
import { mount } from "@vue/test-utils";
import GroupTasksHelp from "./GroupTasksHelp.vue";

describe("GroupTasksHelp（T2/T4 行为测试）", () => {
  it("自动展开（autoFocus=false）不抢焦点；手动展开（autoFocus=true）聚焦标题", async () => {
    const host = document.createElement("div");
    document.body.appendChild(host);
    const auto = mount(GroupTasksHelp, { attachTo: host, props: { autoFocus: false } });
    await Promise.resolve();
    await Promise.resolve();
    expect(document.activeElement?.id).not.toBe("group-tasks-help-title");
    auto.unmount();

    const host2 = document.createElement("div");
    document.body.appendChild(host2);
    const manual = mount(GroupTasksHelp, { attachTo: host2, props: { autoFocus: true } });
    await Promise.resolve();
    await Promise.resolve();
    expect(document.activeElement?.id).toBe("group-tasks-help-title");
    manual.unmount();
    host.remove();
    host2.remove();
  });

  it("关闭按钮 / 知道了 / 卡片内 Esc 都 emit close；region 带 aria-labelledby", async () => {
    const w = mount(GroupTasksHelp);
    expect(w.find("[role=region]").attributes("aria-labelledby")).toBe("group-tasks-help-title");
    await w.find("button[aria-label]").trigger("click");
    const buttons = w.findAll("button");
    await buttons[buttons.length - 1].trigger("click");
    await w.find("[role=region]").trigger("keydown.esc");
    expect(w.emitted("close")?.length).toBe(3);
  });
});
