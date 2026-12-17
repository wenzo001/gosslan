import { afterEach, describe, expect, it, vi } from "vitest";
import { defineComponent, h, nextTick, ref } from "vue";
import { mount } from "@vue/test-utils";
import { useAutoGrowTextarea, type AutoGrowTextareaOptions } from "./useAutoGrowTextarea";

afterEach(() => {
  vi.restoreAllMocks();
  document.body.innerHTML = "";
});

async function mountAuto(options: AutoGrowTextareaOptions, initial = "") {
  const value = ref(initial);
  const elRef = ref<HTMLTextAreaElement | null>(null);
  const C = defineComponent({
    setup() {
      useAutoGrowTextarea(elRef, () => value.value, options);
      return () => h("textarea", { ref: elRef });
    },
  });
  const wrapper = mount(C, { attachTo: document.body });
  // flush: "post" 的 ref 监听在下一个微任务才跑完挂载（生产里由 Vue 调度器自动 flush）。
  await nextTick();
  const ta = wrapper.get("textarea").element as HTMLTextAreaElement;
  vi.spyOn(window, "getComputedStyle").mockReturnValue({
    fontSize: "14px",
    lineHeight: "20px",
    paddingTop: "8px",
    paddingBottom: "8px",
    borderTopWidth: "1px",
    borderBottomWidth: "1px",
  } as CSSStyleDeclaration);
  let contentHeight = 0;
  Object.defineProperty(ta, "scrollHeight", {
    configurable: true,
    get: () => contentHeight,
  });
  const resizeWith = (h: number) => {
    contentHeight = h;
    ta.dispatchEvent(new Event("input"));
  };
  const resizeValue = async (text: string) => {
    value.value = text;
    await nextTick();
    await nextTick();
  };
  return { wrapper, ta, value, resizeWith, resizeValue };
}

describe("useAutoGrowTextarea：多行输入统一自增高", () => {
  it("内容不满 minRows 时保持最小高度；超出 maxRows 后封顶并内部滚动", async () => {
    const { wrapper, ta, resizeWith } = await mountAuto({ minRows: 2, maxRows: 4 });

    // 行高 20 ×2 + 上下 padding 16 + 上下边框 2 = 58px
    resizeWith(10);
    expect(ta.style.height).toBe("58px");
    expect(ta.style.overflowY).toBe("hidden");

    // 行高 20 ×4 + 18 = 98px
    resizeWith(500);
    expect(ta.style.height).toBe("98px");
    expect(ta.style.maxHeight).toBe("98px");
    expect(ta.style.overflowY).toBe("auto");

    // scrollHeight 不含边框，高度 = 70 + 上下边框 2 = 72px
    resizeWith(70);
    expect(ta.style.height).toBe("72px");
    expect(ta.style.overflowY).toBe("hidden");
    wrapper.unmount();
  });

  it("maxRows 为 Infinity 时永不封顶、也不产生内部滚动（统一自增高的可选档）", async () => {
    const { wrapper, ta, resizeWith } = await mountAuto({ minRows: 3, maxRows: Number.POSITIVE_INFINITY });
    resizeWith(500);
    expect(ta.style.height).toBe("502px");
    expect(ta.style.maxHeight).toBe("none");
    expect(ta.style.overflowY).toBe("hidden");
    wrapper.unmount();
  });

  it("程序化回填内容（不触发 input）也会按 value 重新量高", async () => {
    const { wrapper, ta, resizeWith, resizeValue } = await mountAuto({ minRows: 2, maxRows: 3 }, "");
    resizeWith(10);
    expect(ta.style.height).toBe("58px");

    resizeWith(120);
    await resizeValue("第一行\n第二行\n第三行\n第四行\n第五行");
    // 20 ×3 + 18 = 78px（封顶）
    expect(ta.style.height).toBe("78px");
    expect(ta.style.overflowY).toBe("auto");
    wrapper.unmount();
  });
});
