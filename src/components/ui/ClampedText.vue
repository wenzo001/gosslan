<script setup lang="ts">
/**
 * 长文本默认按行折叠（2026-12-17 用户：全局长文本在渲染时默认折叠）。
 *
 * 口径：
 *   · 只按「当前排到第几行」判断，不按窗口宽度猜字数；行数走 `CLAMP_LINES` 三档
 *     （compact=3 / standard=5 / primary=7，按内容重要程度由调用方指定）。
 *   · 折叠态用 CSS `-webkit-line-clamp`：超出部分自然以省略号收尾；
 *     内容没超行数时不显示任何按钮，不占额外高度。
 *   · 尾部提供蓝色「展开 / 收起」操作（Apple HIG：渐进披露，明确的状态名 + 可逆）；
 *     按钮带 `aria-expanded`，点它不冒泡给父级（卡片/列表行不会误触）。
 *   · 通过 `text` 属性监听内容变化（slot 也可用）、ResizeObserver 监听宽度变化，
 *     窄窗换行变多时自动重新判断是否该显示展开按钮。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import Icon from "@/components/ui/Icon.vue";
import { t } from "@/i18n";
import { CLAMP_LINES, exceedsClampLines, type ClampImportance } from "@/utils/clampedText";

const props = withDefaults(
  defineProps<{
    text: string;
    /** 内容重要程度 → 折叠行数：compact=3 / standard=5 / primary=7。 */
    importance?: ClampImportance;
    /** 文本节点额外 class（配色等）；字体与行距写在组件根上会自然继承。 */
    contentClass?: string;
  }>(),
  { importance: "standard", contentClass: "" },
);

const lines = computed(() => CLAMP_LINES[props.importance]);
const expanded = ref(false);
const overflows = ref(false);
const contentRef = ref<HTMLElement | null>(null);
let ro: ResizeObserver | null = null;
let raf = 0;

function measure() {
  const el = contentRef.value;
  if (!el) return;
  const cs = getComputedStyle(el);
  const fontSize = Number.parseFloat(cs.fontSize) || 14;
  const lh = Number.parseFloat(cs.lineHeight) || fontSize * 1.5;
  // 折叠态 scrollHeight 仍是完整内容高度（Chromium/WebKit 均如此）；展开态同样等于全文高度，
  // 所以同一把尺在两种状态下都能判断「内容是否超过 N 行」，不用来回切换 class 量两次。
  const over = exceedsClampLines(el.scrollHeight, lh, lines.value);
  overflows.value = over;
  if (!over) expanded.value = false;
}

function scheduleMeasure() {
  if (raf) cancelAnimationFrame(raf);
  raf = requestAnimationFrame(() => {
    raf = 0;
    measure();
  });
}

watch(
  () => props.text,
  () => {
    // 同一个组件实例会跟着详情/收藏选中项复用：新内容必须重新从折叠态开始，
    // 不能把上一条长文本的「展开」带过去（否则换一条长内容直接铺满）。
    expanded.value = false;
    void nextTick(scheduleMeasure);
  },
);
watch(
  () => props.importance,
  () => {
    expanded.value = false;
    void nextTick(scheduleMeasure);
  },
);

onMounted(() => {
  void nextTick(scheduleMeasure);
  if (typeof ResizeObserver !== "undefined" && contentRef.value) {
    ro = new ResizeObserver(scheduleMeasure);
    ro.observe(contentRef.value);
  }
});
onBeforeUnmount(() => {
  if (raf) cancelAnimationFrame(raf);
  ro?.disconnect();
  ro = null;
});

function toggle() {
  expanded.value = !expanded.value;
}
</script>

<template>
  <div class="flex min-w-0 flex-col">
    <div
      ref="contentRef"
      :class="[
        'clamped-content break-words whitespace-pre-wrap',
        !expanded ? 'clamped-lines' : '',
        contentClass,
      ]"
      :style="!expanded ? { '--clamp-lines': String(lines) } : undefined"
    >
      <slot>{{ text }}</slot>
    </div>
    <button
      v-if="overflows"
      type="button"
      data-clamped-toggle
      class="tap-safe mt-1 inline-flex min-h-6 shrink-0 items-center gap-0.5 self-end rounded-[var(--gosslan-radius-sm)] px-1 text-meta font-medium text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]"
      :aria-expanded="expanded"
      @click.stop="toggle"
      @dblclick.stop
    >
      {{ expanded ? t("common.collapse") : t("common.expandShort") }}
      <Icon
        name="chevron-down"
        class="h-3 w-3 transition-transform"
        :class="expanded ? 'rotate-180' : ''"
        aria-hidden="true"
      />
    </button>
  </div>
</template>

<style scoped>
.clamped-lines {
  display: -webkit-box;
  -webkit-box-orient: vertical;
  -webkit-line-clamp: var(--clamp-lines);
  overflow: hidden;
}
</style>
