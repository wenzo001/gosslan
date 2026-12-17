import { afterEach, describe, expect, it, vi } from "vitest";
import { mount } from "@vue/test-utils";
import SearchField from "./SearchField.vue";

afterEach(() => {
  vi.useRealTimers();
  document.body.innerHTML = "";
});

describe("SearchField：统一搜索框行为", () => {
  it("渲染搜索字段语义：type=search / role=searchbox / 占位符 / aria-label / enterkeyhint", () => {
    const w = mount(SearchField, {
      props: { modelValue: "", placeholder: "搜索消息、联系人、收藏、任务" },
    });
    const input = w.get("input");
    expect(input.attributes("type")).toBe("search");
    expect(input.attributes("role")).toBe("searchbox");
    expect(input.attributes("placeholder")).toBe("搜索消息、联系人、收藏、任务");
    expect(input.attributes("aria-label")).toBe("搜索消息、联系人、收藏、任务");
    expect(input.attributes("enterkeyhint")).toBe("search");
    w.unmount();
  });

  it("非组合输入立即同步 update:modelValue", async () => {
    const w = mount(SearchField, { props: { modelValue: "" } });
    const input = w.get("input");
    await input.setValue("abc");
    expect(w.emitted("update:modelValue")).toEqual([["abc"]]);
    w.unmount();
  });

  it("IME 组合期间不更新 v-model，compositionend 才提交最终中文（修拼音半成品误查询）", async () => {
    const w = mount(SearchField, { props: { modelValue: "" } });
    const input = w.get("input");
    await input.trigger("compositionstart");
    (input.element as HTMLInputElement).value = "zhong";
    await input.trigger("input");
    expect(w.emitted("update:modelValue")).toBeUndefined();

    (input.element as HTMLInputElement).value = "中文";
    await input.trigger("compositionend");
    expect(w.emitted("update:modelValue")).toEqual([["中文"]]);
    w.unmount();
  });

  it("组合态 Enter 不发出 enter；组合结束 80ms 窗口内的 Enter 仍按输入法处理，之后才发出", async () => {
    vi.useFakeTimers();
    const w = mount(SearchField, { props: { modelValue: "" } });
    const input = w.get("input");

    await input.trigger("compositionstart");
    await input.trigger("keydown", { key: "Enter" });
    expect(w.emitted("enter")).toBeUndefined();

    await input.trigger("compositionend");
    // WKWebView：compositionend 后紧跟的 keydown Enter 是候选确认，不得触发搜索
    await input.trigger("keydown", { key: "Enter" });
    expect(w.emitted("enter")).toBeUndefined();

    vi.advanceTimersByTime(100);
    await input.trigger("keydown", { key: "Enter" });
    expect(w.emitted("enter")).toHaveLength(1);
    w.unmount();
  });

  it("Esc 与方向键以事件交给调用方（不自行吞掉默认行为）", async () => {
    const w = mount(SearchField, { props: { modelValue: "周彦斌" } });
    const input = w.get("input");
    await input.trigger("keydown", { key: "Escape" });
    await input.trigger("keydown", { key: "ArrowDown" });
    await input.trigger("keydown", { key: "ArrowLeft" });
    expect(w.emitted("escape")).toHaveLength(1);
    expect(w.emitted("navigate")?.map((a) => a[0])).toEqual(["down", "left"]);
    w.unmount();
  });

  it("清空按钮只在有内容时出现；点击后清空并回焦输入框", async () => {
    const w = mount(SearchField, {
      props: { modelValue: "周彦斌", clearLabel: "清空" },
      attachTo: document.body,
    });
    const input = w.get("input");
    const clearBtn = w.get('button[aria-label="清空"]');
    expect(clearBtn.attributes("type")).toBe("button");

    (input.element as HTMLInputElement).blur();
    expect(document.activeElement).not.toBe(input.element);

    await clearBtn.trigger("click");
    expect(w.emitted("update:modelValue")?.at(-1)).toEqual([""]);
    expect(w.emitted("clear")).toHaveLength(1);
    expect(document.activeElement).toBe(input.element);

    await w.setProps({ modelValue: "" });
    expect(w.findAll('button[aria-label="清空"]')).toHaveLength(0);
    w.unmount();
  });
});
