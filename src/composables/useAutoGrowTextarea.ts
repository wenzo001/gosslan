import { nextTick, onScopeDispose, watch, type Ref } from "vue";

export interface AutoGrowTextareaOptions {
  /** 最少显示几行（为空也保持该高度）。 */
  minRows?: number;
  /** 最多长到几行；超过后改为内部滚动。不传（或 Infinity）= 不限高、永不出内部滚动（整页只剩外层滚动）。 */
  maxRows?: number;
}

/**
 * 多行输入统一自增高（2026-12-17 输入框统一）：
 *   · 所有多行输入走同一套 2–6 行（长文本按字段配置）区间：先长到内容高度，超过 maxRows 后内部滚动；
 *   · 用固定行高 + padding + 边框现算边界，字号/行高随设计令牌变化时仍然对得上；
 *   · 通过 watch(源码值) 覆盖程序化回填（打开草稿、切换会话恢复内容）后不触发 input 的情况。
 *
 * 守卫：useAutoGrowTextarea.spec.ts / designGuards.test.ts（53 / TD-02）。
 */
export function useAutoGrowTextarea(
  elRef: Ref<HTMLTextAreaElement | null>,
  valueSource?: () => string | null | undefined,
  options: AutoGrowTextareaOptions = {},
) {
  const minRows = options.minRows ?? 2;
  const maxRows = options.maxRows ?? 6;
  let el: HTMLTextAreaElement | null = null;

  function resize() {
    if (!el) return;
    const cs = getComputedStyle(el);
    const fontSize = Number.parseFloat(cs.fontSize) || 14;
    const lineHeight = Number.parseFloat(cs.lineHeight) || fontSize * 1.5;
    const paddingY =
      (Number.parseFloat(cs.paddingTop) || 0) + (Number.parseFloat(cs.paddingBottom) || 0);
    const borderY =
      (Number.parseFloat(cs.borderTopWidth) || 0) + (Number.parseFloat(cs.borderBottomWidth) || 0);
    const minH = Math.round(lineHeight * minRows + paddingY + borderY);
    const capped = Number.isFinite(maxRows);
    const maxH = capped ? Math.round(lineHeight * maxRows + paddingY + borderY) : Number.POSITIVE_INFINITY;
    el.style.height = "auto";
    const contentH = el.scrollHeight + borderY;
    const next = Math.min(maxH, Math.max(minH, contentH));
    el.style.height = `${next}px`;
    el.style.maxHeight = capped ? `${maxH}px` : "none";
    el.style.overflowY = capped && contentH > maxH ? "auto" : "hidden";
  }

  function onWindowResize() {
    resize();
  }

  function attach(next: HTMLTextAreaElement | null) {
    if (el === next) return;
    if (el) {
      el.removeEventListener("input", resize);
      window.removeEventListener("resize", onWindowResize);
    }
    el = next;
    if (!el) return;
    el.addEventListener("input", resize);
    window.addEventListener("resize", onWindowResize);
    resize();
  }

  watch(elRef, (v) => attach(v), { immediate: true, flush: "post" });
  if (valueSource) {
    watch(
      () => valueSource(),
      () => void nextTick(resize),
      { flush: "post" },
    );
  }
  onScopeDispose(() => {
    if (el) {
      el.removeEventListener("input", resize);
      window.removeEventListener("resize", onWindowResize);
    }
    el = null;
  });
}
