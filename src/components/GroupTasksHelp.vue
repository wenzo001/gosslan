<script setup lang="ts">
/**
 * 群任务帮助卡片（看板内可收起，不是第二层模态）。
 * 放在 GroupTasksBoard 左列头部与页签之间：不进入列表键盘作用域，加载/空/错误态都可见。
 */
import { nextTick, onMounted, ref } from "vue";
import Icon from "@/components/ui/Icon.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import { t } from "@/i18n";

const props = withDefaults(defineProps<{ autoFocus?: boolean }>(), { autoFocus: false });
const emit = defineEmits<{ (e: "close"): void }>();
const root = ref<HTMLElement | null>(null);
const heading = ref<HTMLElement | null>(null);

onMounted(async () => {
  await nextTick();
  root.value?.scrollIntoView({ block: "nearest" });
  // 首次自动展开不抢焦点/不打断列表键盘导航；只有用户手动点 ? 展开才聚焦标题。
  if (props.autoFocus) heading.value?.focus({ preventScroll: true });
});
</script>

<template>
  <section
    id="group-tasks-help-card"
    ref="root"
    role="region"
    aria-labelledby="group-tasks-help-title"
    class="mx-[var(--gosslan-scroll-inset)] mb-2 max-h-[45%] min-h-0 shrink overflow-y-auto rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] bg-[var(--gosslan-card)] p-3 text-meta text-[var(--gosslan-text)]"
    @keydown.esc.stop.prevent="emit('close')"
  >
    <div class="flex items-start justify-between gap-2">
      <div class="min-w-0">
        <h3 id="group-tasks-help-title" ref="heading" tabindex="-1" class="text-body font-semibold focus:outline-none">
          {{ t("todo.help.title") }}
        </h3>
        <p class="mt-0.5 text-caption text-[var(--gosslan-text-2)]">
          {{ t("todo.help.subtitle") }}
        </p>
      </div>
      <button
        type="button"
        class="tap-safe tap-safe-own coarse:h-11 coarse:w-11 flex h-8 w-8 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]"
        :title="t('todo.help.close')"
        :aria-label="t('todo.help.close')"
        @click="emit('close')"
      >
        <Icon name="x" class="h-4 w-4" />
      </button>
    </div>

    <div class="mt-2 max-h-[40vh] space-y-2 overflow-y-auto pr-1">
      <div
        role="group"
        :aria-label="t('todo.help.flowAria')"
        class="rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] p-2 text-caption"
      >
        <div class="flex flex-wrap items-center gap-1">
          <span class="rounded-full bg-[var(--gosslan-primary-light)] px-2 py-0.5 font-medium text-[var(--gosslan-accent-ink)]">
            {{ t("todo.help.flow.create") }}
          </span>
          <span aria-hidden="true" class="text-[var(--gosslan-text-2)]">→</span>
          <span class="rounded-full border border-[var(--gosslan-border)] px-2 py-0.5">
            {{ t("todo.help.flow.doing") }}
          </span>
          <span aria-hidden="true" class="text-[var(--gosslan-text-2)]">→</span>
          <span class="rounded-full border border-[var(--gosslan-border)] px-2 py-0.5">
            {{ t("todo.help.flow.review") }}
          </span>
          <span aria-hidden="true" class="text-[var(--gosslan-text-2)]">→</span>
          <span class="rounded-full border border-[var(--gosslan-border)] px-2 py-0.5">
            {{ t("todo.help.flow.done") }}
          </span>
        </div>
        <ul class="mt-1.5 space-y-1 text-[var(--gosslan-text-2)]">
          <li>{{ t("todo.help.flow.rejectLine") }}</li>
          <li>{{ t("todo.help.flow.blockLine") }}</li>
          <li>{{ t("todo.help.flow.closeLine") }}</li>
        </ul>
      </div>
      <p class="text-[var(--gosslan-text-2)]">{{ t("todo.help.past") }}</p>
      <p>{{ t("todo.help.now") }}</p>
      <p class="text-[var(--gosslan-text-2)]">{{ t("todo.help.legacy") }}</p>
      <p class="text-caption text-[var(--gosslan-text-2)]">{{ t("todo.help.roles") }}</p>
    </div>

    <div class="mt-2 flex justify-end border-t border-[var(--gosslan-divider)] pt-2">
      <PrimaryBtn size="dense" @click="emit('close')">{{ t("todo.help.know") }}</PrimaryBtn>
    </div>
  </section>
</template>
