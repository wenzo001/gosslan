<script setup lang="ts">
/**
 * 搜索/过滤结果的统一关键词高亮（2026-12-17 用户：收藏、消息列表搜索、通讯录搜索等
 * 一切带过滤搜索的地方都要让用户看见「哪里匹配上了」）。
 *
 * 视觉与 `utils/highlight::highlightText`（聊天搜索结果 / 日志过滤）同一套 token：
 * `--gosslan-primary-light` 底 + 正文色，亮暗与主题色都能读；用语义 `<mark>`，
 * 不只靠颜色表达命中。不拼 HTML、不走 `v-html`。
 *
 * 表情图片默认关闭：文件路径、设备名、地址里的 `[名字]` 是字面量，不能被替换成表情。
 * 只有消息/笔记正文这类真正的表情语境显式传 `emoji`。
 */
import { splitEmoji } from "@/utils/emoji";
import { computed } from "vue";
import { highlightSegments, type HighlightSegment } from "@/utils/highlight";

const props = withDefaults(
  defineProps<{
    text?: string | null;
    keyword?: string | null;
    /** 把已知的 `[表情名]` token 渲染成图片（仅限正文语境）。 */
    emoji?: boolean;
  }>(),
  { text: "", keyword: "", emoji: false },
);

type Part =
  | { kind: "text"; runs: HighlightSegment[] }
  | { kind: "emoji"; value: string; url: string; hit: boolean };

const parts = computed<Part[]>(() => {
  const text = props.text ?? "";
  const keyword = props.keyword ?? "";
  if (!props.emoji) {
    return [{ kind: "text", runs: highlightSegments(text, keyword) }];
  }
  // Match on the full text first; splitEmoji's segments are then mapped onto
  // those hit ranges. Matching each segment separately would miss a keyword
  // that crosses a text/emoji boundary, e.g. "c[微" in "abc[微笑]def".
  const ranges: { start: number; end: number }[] = [];
  let offset = 0;
  for (const run of highlightSegments(text, keyword)) {
    if (run.hit) ranges.push({ start: offset, end: offset + run.text.length });
    offset += run.text.length;
  }
  let cursor = 0;
  return splitEmoji(text).map((part): Part => {
    const start = cursor;
    const end = start + part.value.length;
    cursor = end;
    if (part.kind === "emoji") {
      return {
        kind: "emoji",
        value: part.value,
        url: part.url,
        hit: ranges.some((range) => range.start < end && range.end > start),
      };
    }
    const runs: HighlightSegment[] = [];
    let at = start;
    for (const range of ranges) {
      if (range.end <= start || range.start >= end) continue;
      const from = Math.max(range.start, start);
      const to = Math.min(range.end, end);
      if (from > at) runs.push({ text: text.slice(at, from), hit: false });
      if (to > from) runs.push({ text: text.slice(from, to), hit: true });
      at = to;
    }
    if (at < end) runs.push({ text: text.slice(at, end), hit: false });
    return { kind: "text", runs };
  });
});
</script>

<template>
  <span>
    <template v-for="(part, i) in parts" :key="i">
      <template v-if="part.kind === 'emoji'">
        <img :src="part.url" :alt="part.value"
          class="inline-block h-[1.25em] w-[1.25em] align-text-bottom"
          :class="{ 'rounded bg-[var(--gosslan-primary-light)]': part.hit }" />
      </template>
      <template v-else>
        <template v-for="(p, j) in part.runs" :key="j">
          <mark v-if="p.hit" class="rounded-[var(--gosslan-radius-xs)] bg-[var(--gosslan-primary-light)] px-0.5 text-[var(--gosslan-text)]">{{ p.text }}</mark>
          <template v-else>{{ p.text }}</template>
        </template>
      </template>
    </template>
  </span>
</template>
