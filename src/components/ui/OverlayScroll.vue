<script setup lang="ts">
/**
 * 统一滚动容器：原生 DOM 滚动 + ResizeObserver 自量几何。
 *
 * 不引入会向 document.head 注入 <style> 的滚动组件：生产 CSP 是 style-src 'self'，
 * 运行时样式标签会被拒绝。布局全部来自 src/style.css；这里只把 thumb 的尺寸/位置
 * 写成必要的动态 style 属性。保留 n-scrollbar-* 类名，既有调用点和外部探针无需迁移。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, useAttrs, watch } from "vue";
import { MIN_SCROLLBAR_THUMB_SIZE, scrollbarAxisGeometry } from "@/utils/scrollbarGeometry";

const props = withDefaults(
  defineProps<{
    /** 只在需要时滚动（默认 y）。x 轴仅 axis="both" 时开。 */
    axis?: "y" | "both";
    /** 滑块粗细分档；视觉带宽由 --n-scrollbar-width 覆盖。 */
    size?: "thin" | "normal" | "thick";
    /** 无障碍属性落在真正滚动的 container 上，不是宿主。 */
    role?: "group" | "log" | "region" | "list" | "listbox" | "grid" | "tree" | "dialog" | "alert" | "status" | "none";
    ariaLive?: "off" | "assertive" | "polite";
    ariaRelevant?: "additions" | "additions removals" | "additions text" | "all" | "removals" | "removals additions" | "removals text" | "text" | "text additions" | "text removals";
    /** 追加到滚动内容盒的内联样式（内边距已自动移植）。 */
    contentStyle?: Record<string, string>;
  }>(),
  { axis: "y", size: "thin" },
);

const emit = defineEmits<{ (e: "scroll"): void }>();
const attrs = useAttrs();

const hostRef = ref<HTMLElement | null>(null);
const containerRef = ref<HTMLElement | null>(null);
const contentRef = ref<HTMLElement | null>(null);
const verticalRailRef = ref<HTMLElement | null>(null);
const verticalThumbRef = ref<HTMLElement | null>(null);
const horizontalRailRef = ref<HTMLElement | null>(null);
const horizontalThumbRef = ref<HTMLElement | null>(null);

type Axis = "y" | "x";
type ScrollToOptions = {
  top?: number;
  left?: number;
  behavior?: ScrollBehavior;
  /** 组件内部快捷位置；bottom/top 作用于纵轴。 */
  position?: "bottom" | "top";
};

const emptyGeometry = () => scrollbarAxisGeometry({
  viewportSize: 0,
  contentSize: 0,
  position: 0,
  trackSize: 0,
});
const vertical = ref(emptyGeometry());
const horizontal = ref(emptyGeometry());

/** 原生滚动元素：几何读取与对外 API 的唯一入口。 */
function scrollElement(): HTMLElement | null {
  return containerRef.value;
}

// ---------------- 几何同步 ----------------

let resizeObserver: ResizeObserver | null = null;
let contentObserver: MutationObserver | null = null;
let observedContentChildren = new Set<Element>();
let syncRaf = 0;

function sync() {
  const el = scrollElement();
  if (!el) return;
  vertical.value = scrollbarAxisGeometry({
    viewportSize: el.clientHeight,
    contentSize: el.scrollHeight,
    position: el.scrollTop,
    trackSize: verticalRailRef.value?.clientHeight ?? Math.max(0, el.clientHeight - 4),
    minThumbSize: MIN_SCROLLBAR_THUMB_SIZE,
  });
  horizontal.value = scrollbarAxisGeometry({
    viewportSize: el.clientWidth,
    contentSize: el.scrollWidth,
    position: el.scrollLeft,
    trackSize: horizontalRailRef.value?.clientWidth ?? Math.max(0, el.clientWidth - 4),
    minThumbSize: MIN_SCROLLBAR_THUMB_SIZE,
  });
}

function scheduleSync() {
  if (syncRaf) return;
  syncRaf = requestAnimationFrame(() => {
    syncRaf = 0;
    sync();
  });
}

/** 横向内容的直接子盒可能溢出 content 自身；只观察 both 模式的直接子盒。 */
function observeHorizontalChildren() {
  if (!resizeObserver || !contentRef.value) return;
  const next = new Set(contentRef.value.children);
  for (const child of observedContentChildren) {
    if (!next.has(child)) resizeObserver.unobserve(child);
  }
  for (const child of next) {
    if (!observedContentChildren.has(child)) resizeObserver.observe(child);
  }
  observedContentChildren = next;
}

function configureContentObserver() {
  contentObserver?.disconnect();
  contentObserver = null;
  observedContentChildren = new Set();
  if (props.axis !== "both" || typeof MutationObserver === "undefined" || !contentRef.value) return;
  observeHorizontalChildren();
  contentObserver = new MutationObserver(() => {
    observeHorizontalChildren();
    scheduleSync();
  });
  contentObserver.observe(contentRef.value, { childList: true });
}

// ---------------- 滚动显隐 ----------------

const scrolling = ref(false);
const SCROLL_VISIBLE_MS = 1000;
let hideTimer = 0;

function markScrolling() {
  if (!scrolling.value) scrolling.value = true;
  if (hideTimer) window.clearTimeout(hideTimer);
  hideTimer = window.setTimeout(() => {
    hideTimer = 0;
    scrolling.value = false;
  }, SCROLL_VISIBLE_MS);
}

function onScroll() {
  sync();
  markScrolling();
  emit("scroll");
}

// ---------------- 内边距移植 ----------------

type Pad = { t: number; r: number; b: number; l: number };
const pad = ref<Pad>({ t: 0, r: 0, b: 0, l: 0 });
const PAD_CLASS = "gosslan-os--pads";
let capturing = false;
let captureRaf = 0;
let lastWidth = 0;

function readPad(cs: CSSStyleDeclaration): Pad {
  return {
    t: parseFloat(cs.paddingTop) || 0,
    r: parseFloat(cs.paddingRight) || 0,
    b: parseFloat(cs.paddingBottom) || 0,
    l: parseFloat(cs.paddingLeft) || 0,
  };
}

/** 先摘清零类读真实 padding，同帧写回 content 并恢复宿主清零类。 */
function capturePadding() {
  const el = hostRef.value;
  if (!el || capturing) return;
  capturing = true;
  try {
    if (el.classList.contains(PAD_CLASS)) el.classList.remove(PAD_CLASS);
    const next = readPad(getComputedStyle(el));
    pad.value = next;
    if (next.t || next.r || next.b || next.l) el.classList.add(PAD_CLASS);
  } finally {
    lastWidth = el.clientWidth;
    capturing = false;
  }
}

function scheduleCapture() {
  if (captureRaf) return;
  captureRaf = requestAnimationFrame(() => {
    captureRaf = 0;
    capturePadding();
    scheduleSync();
  });
}

const mergedContentStyle = computed<Record<string, string>>(() => {
  const p = pad.value;
  const out: Record<string, string> = { ...(props.contentStyle ?? {}) };
  if (p.t || p.r || p.b || p.l) out.padding = `${p.t}px ${p.r}px ${p.b}px ${p.l}px`;
  return out;
});

const hasPad = computed(() => !!(pad.value.t || pad.value.r || pad.value.b || pad.value.l));

watch(() => attrs.class, () => scheduleCapture());
watch(
  () => props.axis,
  () => void nextTick(() => {
    configureContentObserver();
    sync();
  }),
);

// ---------------- 轨道翻页与滑块拖拽 ----------------

let railClickSwallow: ((e: MouseEvent) => void) | null = null;
/**
 * 轨道在 CSS 里是 `pointer-events:none`（点击命中下层内容），但 pointerdown 由宿主
 * capture 接管。只阻止 pointerdown 并不会在所有内核里自动取消同一次手势合成的 click：
 * 会话行会收到 click、切会话，其 smooth scrollIntoView 可能把刚启动的轨道翻页抵消回 0。
 * 这里对这次轨道手势的一次 click 做 capture 吞掉，并在同步事件序列结束后自动撤销。
 */
function swallowNextRailClick() {
  if (railClickSwallow) {
    window.removeEventListener("click", railClickSwallow, true);
    railClickSwallow = null;
  }
  const swallow = (event: MouseEvent) => {
    event.preventDefault();
    event.stopImmediatePropagation();
    window.removeEventListener("click", swallow, true);
    if (railClickSwallow === swallow) railClickSwallow = null;
  };
  railClickSwallow = swallow;
  window.addEventListener("click", swallow, true);
  window.setTimeout(() => {
    window.removeEventListener("click", swallow, true);
    if (railClickSwallow === swallow) railClickSwallow = null;
  }, 0);
}

function axisParts(axis: Axis) {
  const el = scrollElement();
  const rail = axis === "y" ? verticalRailRef.value : horizontalRailRef.value;
  const thumb = axis === "y" ? verticalThumbRef.value : horizontalThumbRef.value;
  const geometry = axis === "y" ? vertical.value : horizontal.value;
  return { el, rail, thumb, geometry };
}

/** capture 阶段覆盖轨道带；触点落在 thumb 上时交给专用拖拽处理器。 */
function onRailPointerDown(e: PointerEvent) {
  if (e.button !== 0 || e.pointerType === "touch") return;
  for (const axis of (props.axis === "both" ? ["y", "x"] : ["y"]) as Axis[]) {
    const { el, rail, thumb, geometry } = axisParts(axis);
    if (!el || !rail || !geometry.visible) continue;
    const rr = rail.getBoundingClientRect();
    const pointer = axis === "y" ? e.clientY : e.clientX;
    const start = axis === "y" ? rr.top : rr.left;
    const end = axis === "y" ? rr.bottom : rr.right;
    const cross = axis === "y" ? e.clientX : e.clientY;
    const crossStart = axis === "y" ? rr.left : rr.top;
    const crossEnd = axis === "y" ? rr.right : rr.bottom;
    if (cross < crossStart || cross > crossEnd || pointer < start || pointer > end) continue;
    if (thumb) {
      const tr = thumb.getBoundingClientRect();
      const thumbStart = axis === "y" ? tr.top : tr.left;
      const thumbEnd = axis === "y" ? tr.bottom : tr.right;
      if (pointer >= thumbStart && pointer <= thumbEnd) return;
    }
    const travel = Math.max(
      0,
      axis === "y" ? rr.height - geometry.thumbSize : rr.width - geometry.thumbSize,
    );
    if (travel <= 0) return;
    e.preventDefault();
    e.stopPropagation();
    swallowNextRailClick();
    const ratio = Math.min(1, Math.max(0, (pointer - start - geometry.thumbSize / 2) / travel));
    const target = ratio * geometry.overflow;
    el.scrollTo({
      ...(axis === "y" ? { top: target } : { left: target }),
      behavior: "smooth",
    });
    return;
  }
}

type DragState = {
  axis: Axis;
  pointerId: number;
  startPointer: number;
  startScroll: number;
  overflow: number;
  travel: number;
};
let drag: DragState | null = null;

function onThumbPointerDown(e: PointerEvent, axis: Axis) {
  if (e.button !== 0) return;
  const { el, rail, thumb, geometry } = axisParts(axis);
  if (!el || !rail || !thumb || !geometry.visible) return;
  const length = axis === "y" ? rail.clientHeight : rail.clientWidth;
  const travel = Math.max(0, length - geometry.thumbSize);
  if (travel <= 0) return;
  e.preventDefault();
  e.stopPropagation();
  thumb.setPointerCapture(e.pointerId);
  drag = {
    axis,
    pointerId: e.pointerId,
    startPointer: axis === "y" ? e.clientY : e.clientX,
    startScroll: axis === "y" ? el.scrollTop : el.scrollLeft,
    overflow: geometry.overflow,
    travel,
  };
  window.addEventListener("pointermove", onDragMove);
  window.addEventListener("pointerup", endDrag);
  window.addEventListener("pointercancel", endDrag);
  markScrolling();
}

function onDragMove(e: PointerEvent) {
  if (!drag || e.pointerId !== drag.pointerId) return;
  const el = scrollElement();
  if (!el) return;
  e.preventDefault();
  const pointer = drag.axis === "y" ? e.clientY : e.clientX;
  const next = drag.startScroll + ((pointer - drag.startPointer) / drag.travel) * drag.overflow;
  el.scrollTo({
    ...(drag.axis === "y"
      ? { top: Math.max(0, Math.min(drag.overflow, next)) }
      : { left: Math.max(0, Math.min(drag.overflow, next)) }),
    behavior: "auto",
  });
  sync();
}

function endDrag(e?: PointerEvent) {
  if (!drag || (e && e.pointerId !== drag.pointerId)) return;
  const current = drag;
  drag = null;
  window.removeEventListener("pointermove", onDragMove);
  window.removeEventListener("pointerup", endDrag);
  window.removeEventListener("pointercancel", endDrag);
  const thumb = current.axis === "y" ? verticalThumbRef.value : horizontalThumbRef.value;
  if (thumb?.hasPointerCapture(current.pointerId)) thumb.releasePointerCapture(current.pointerId);
}

// ---------------- 生命周期 ----------------

onMounted(() => {
  // 子组件先于父组件 mounted：同步移植 padding，父组件立即贴底时几何已经正确。
  capturePadding();
  sync();
  void nextTick(() => {
    capturePadding();
    sync();
    const host = hostRef.value;
    const container = containerRef.value;
    const content = contentRef.value;
    if (!host || !container || !content || typeof ResizeObserver === "undefined") return;
    lastWidth = host.clientWidth;
    resizeObserver = new ResizeObserver(() => {
      if (capturing) return;
      const width = host.clientWidth;
      if (width > 0 && Math.abs(width - lastWidth) > 1) {
        lastWidth = width;
        scheduleCapture();
      }
      scheduleSync();
    });
    resizeObserver.observe(host);
    resizeObserver.observe(container);
    resizeObserver.observe(content);
    configureContentObserver();
    scheduleSync();
  });
});

onBeforeUnmount(() => {
  if (hideTimer) window.clearTimeout(hideTimer);
  hideTimer = 0;
  if (captureRaf) cancelAnimationFrame(captureRaf);
  captureRaf = 0;
  if (syncRaf) cancelAnimationFrame(syncRaf);
  syncRaf = 0;
  endDrag();
  contentObserver?.disconnect();
  contentObserver = null;
  resizeObserver?.disconnect();
  resizeObserver = null;
});

// ---------------- 对外滚动 API ----------------

function scrollToBottom() {
  scrollTo({ position: "bottom" });
}

function scrollToTop() {
  scrollTo({ position: "top" });
}

function scrollTo(options: ScrollToOptions) {
  const el = scrollElement();
  if (!el) return;
  const bottom = Math.max(0, el.scrollHeight - el.clientHeight);
  const top = options.position === "bottom" ? bottom : options.position === "top" ? 0 : options.top;
  el.scrollTo({ top, left: options.left, behavior: options.behavior });
}

function scrollBy(options: { top?: number; left?: number; behavior?: ScrollBehavior }) {
  scrollElement()?.scrollBy(options);
}

/** 内容尺寸变化后可手动同步；正常路径由 ResizeObserver 自动驱动。 */
function syncScrollbar() {
  sync();
}

function isAtBottom(tolerance = 2): boolean {
  const el = scrollElement();
  if (!el) return true;
  return el.scrollHeight - el.scrollTop - el.clientHeight <= tolerance;
}

defineExpose({
  scrollElement,
  scrollToBottom,
  scrollToTop,
  scrollTo,
  scrollBy,
  sync: syncScrollbar,
  isAtBottom,
});
</script>

<template>
  <div
    ref="hostRef"
    class="gosslan-os n-scrollbar"
    :class="[`gosslan-os--${size}`, { 'is-scrolling': scrolling, 'gosslan-os--pads': hasPad }]"
    @pointerdown.capture="onRailPointerDown"
  >
    <div
      ref="containerRef"
      class="n-scrollbar-container"
      :role="role"
      :aria-live="ariaLive"
      :aria-relevant="ariaRelevant"
      @scroll="onScroll"
    >
      <div ref="contentRef" class="n-scrollbar-content" :style="mergedContentStyle">
        <slot />
      </div>
    </div>

    <div
      ref="verticalRailRef"
      class="n-scrollbar-rail n-scrollbar-rail--vertical n-scrollbar-rail--vertical--right"
      :class="{ 'n-scrollbar-rail--visible': vertical.visible }"
      aria-hidden="true"
    >
      <div
        ref="verticalThumbRef"
        class="n-scrollbar-rail__scrollbar"
        :style="{ height: `${vertical.thumbSize}px`, top: `${vertical.thumbOffset}px` }"
        @pointerdown="onThumbPointerDown($event, 'y')"
        @lostpointercapture="endDrag"
      />
    </div>

    <div
      v-if="axis === 'both'"
      ref="horizontalRailRef"
      class="n-scrollbar-rail n-scrollbar-rail--horizontal n-scrollbar-rail--horizontal--bottom"
      :class="{ 'n-scrollbar-rail--visible': horizontal.visible }"
      aria-hidden="true"
    >
      <div
        ref="horizontalThumbRef"
        class="n-scrollbar-rail__scrollbar"
        :style="{ width: `${horizontal.thumbSize}px`, left: `${horizontal.thumbOffset}px` }"
        @pointerdown="onThumbPointerDown($event, 'x')"
        @lostpointercapture="endDrag"
      />
    </div>
  </div>
</template>
