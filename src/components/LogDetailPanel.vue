<script setup lang="ts">
import { computed } from "vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import { t } from "@/i18n";
import { LOG_LEVEL_TEXT, stripTags } from "@/utils/logFilter";
import Icon from "@/components/ui/Icon.vue";
import { useCopyToast } from "@/composables/useCopyToast";
import { fmtDateTime } from "@/utils/time";
import type { LogDetailSnapshot } from "@/utils/logViewerState";

/**
 * 选中日志行的详情（画板 `DesktopLogs` 的 detail 区）。
 *
 * 桌面宽窗贴**右侧**，窄窗与移动端落**底部**（画板宽度 760 下就是底部条）；
 * 位置只由 `placement` 决定，内容与桌面/移动两套外壳共用这一份，避免两份详情各写一遍。
 */
const props = withDefaults(defineProps<{
  row: LogDetailSnapshot;
  placement: "side" | "bottom";
  /** 选中行被当前筛选/合并隐藏；只提示，不影响快照内容。 */
  hidden?: boolean;
}>(), { hidden: false });

/**
 * 收起详情。
 *
 * 为什么要有：原先只能"再点一次同一行"才取消选中 —— 窄窗落在底部时，面板横跨整屏、
 * 又没有任何关闭入口，用户的原话是「变成整屏详情了，还没有返回功能」（2026-11-26）。
 * 位置由父级决定（清 `selectedKey`），本组件只发信号。
 */
const emit = defineEmits<{ close: [] }>();

const levelText = computed(() => LOG_LEVEL_TEXT[props.row.level] ?? props.row.level);
/** 行内的 target/message 带高亮标记（v-html），详情里是纯文本 ⇒ 先剥标记再渲染。 */
const target = computed(() => stripTags(props.row.target));
const message = computed(() => stripTags(props.row.message));
const pillClass = computed(() => (props.row.level === "error"
  ? "bg-[var(--gosslan-danger-soft)] text-[var(--gosslan-danger-ink)]"
  : props.row.level === "warn"
    ? "bg-[var(--gosslan-warning-soft)] text-[var(--gosslan-warning-text-ink)]"
    : "bg-[var(--gosslan-list)] text-[var(--gosslan-text-2)]"));

/**
 * 单条日志的可粘贴文本（用户 2026-11-20：有时只想要这一条去贴）。
 *
 * 顺序与左侧行一致：`时间 等级 [target] 正文`。详情里的 target/message 已剥掉
 * 高亮标签（`stripTags`），复制出去就是纯文本，不会带 `<mark>` 之类的残留。
 */
const asText = computed(() =>
  `${props.row.time} ${levelText.value} [${target.value}] ${message.value}`,
);
const copyWithToast = useCopyToast();
function copyRow() {
  void copyWithToast(asText.value);
}
</script>

<template>
  <!-- 统一滚动容器（2026-11-20）：滚动交给它，面板本体只管外观与摆放。 -->
  <OverlayScroll
    class="gosslan-selectable shrink-0 bg-[var(--gosslan-app-bg)]"
    :class="placement === 'side'
      ? 'gosslan-os--detail-side border-l border-[var(--gosslan-divider)] px-3.5 py-3'
      : 'gosslan-os--detail-bottom max-h-[40%] border-t border-[var(--gosslan-divider)] px-3.5 py-2.5'"
    :data-log-detail="placement"
    :data-log-detail-key="row.key"
    :data-log-detail-line="row.lineNumber"
    :data-log-detail-count="row.count"
    :data-log-detail-timestamp="row.timestamp"
    :data-log-detail-captured-at="row.capturedAt"
    :data-log-detail-hidden="hidden ? 'true' : 'false'"
  >
    <div class="flex items-center gap-2">
      <span
        class="shrink-0 rounded-[var(--gosslan-radius-sm)] px-1.5 py-0.5 text-caption font-semibold"
        :class="pillClass"
        data-log-detail-level
      >{{ levelText }}</span>
      <span
        class="min-w-0 flex-1 truncate font-mono text-caption text-[var(--gosslan-text-2)]"
        :title="`${target} · ${row.time}`"
      >{{ target }} · {{ row.time }}</span>
      <span
        v-if="row.count > 1"
        class="shrink-0 text-caption text-[var(--gosslan-text-2)]"
        :title="t('logs.mergedCount', { n: row.count })"
        data-log-detail-count-badge
      >×{{ row.count }}</span>
      <button
        type="button"
        class="tap-safe flex h-6 w-6 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]"
        :title="t('logs.copy')"
        :aria-label="t('logs.copy')"
        data-log-detail-copy
        @click="copyRow"
      >
        <Icon name="copy" class="h-3.5 w-3.5" />
      </button>
      <button
        type="button"
        class="tap-safe flex h-6 w-6 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]"
        :title="t('common.close')"
        :aria-label="t('common.close')"
        data-log-detail-close
        @click="emit('close')"
      >
        <Icon name="x" class="h-3.5 w-3.5" />
      </button>
    </div>
    <div
      v-if="hidden"
      class="mt-2 rounded-[var(--gosslan-radius-sm)] bg-[var(--gosslan-warning-soft)] px-2 py-1 text-caption text-[var(--gosslan-warning-text-ink)]"
      data-log-detail-hidden-notice
    >{{ t("logs.detailHidden") }}</div>
    <div class="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 text-micro text-[var(--gosslan-text-2)]">
      <span data-log-detail-line-number>{{ t("logs.detailLine", { n: row.lineNumber }) }}</span>
      <span :title="t('logs.detailTimestamp', { time: fmtDateTime(row.timestamp) })">
        {{ fmtDateTime(row.timestamp) }}
      </span>
      <span data-log-detail-captured-time>
        {{ t("logs.detailCapturedAt", { time: fmtDateTime(row.capturedAt) }) }}
      </span>
    </div>
    <div
      class="mt-2 whitespace-pre-wrap break-all font-mono text-caption leading-relaxed text-[var(--gosslan-text)]"
      data-log-detail-message
    >{{ message }}</div>
  </OverlayScroll>
</template>
