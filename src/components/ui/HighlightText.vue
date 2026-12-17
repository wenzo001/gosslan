<script setup lang="ts">
/**
 * 搜索/过滤结果的统一关键词高亮（2026-12-17 用户：收藏、消息列表搜索、通讯录搜索等
 * 一切带过滤搜索的地方都要让用户看见「哪里匹配上了」）。
 *
 * 视觉与 `utils/highlight::highlightText`（聊天搜索结果 / 日志过滤）同一套 token：
 * `--gosslan-primary-light` 底 + 正文色，亮暗与主题色都能读；用语义 `<mark>`，
 * 不只靠颜色表达命中。不拼 HTML、不走 `v-html`。
 */
import { computed } from "vue";
import { highlightSegments } from "@/utils/highlight";

const props = withDefaults(
  defineProps<{
    text?: string | null;
    keyword?: string | null;
  }>(),
  { text: "", keyword: "" },
);

const parts = computed(() => highlightSegments(props.text ?? "", props.keyword ?? ""));
</script>

<template>
  <span>
    <template v-for="(p, i) in parts" :key="i">
      <mark
        v-if="p.hit"
        class="rounded-[var(--gosslan-radius-xs)] bg-[var(--gosslan-primary-light)] px-0.5 text-[var(--gosslan-text)]"
      >{{ p.text }}</mark>
      <template v-else>{{ p.text }}</template>
    </template>
  </span>
</template>
