<script setup lang="ts">
/**
 * 群任务帮助**弹窗**（BaseModal 形态）。
 *
 * 2026-12-17 用户要求：帮助应是弹窗，而不是占用群任务列表内容区展开的卡片
 * （原内联卡片会把列表挤到很短，短窗/窄屏更明显）。这里只保留弹窗内容，
 * 关闭按钮/Esc/焦点陷阱/焦点归还全部由 BaseModal 提供；移动端用整页形态。
 */
import BaseModal from "@/components/BaseModal.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import Icon from "@/components/ui/Icon.vue";
import { useAppStore } from "@/stores/useAppStore";
import { t } from "@/i18n";

defineProps<{ open: boolean }>();
const emit = defineEmits<{ (e: "close"): void }>();
const app = useAppStore();
</script>

<template>
  <BaseModal
    :open="open"
    :title="t('todo.help.title')"
    width="max-w-md"
    :fullscreen="app.isMobile"
    @close="emit('close')"
  >
    <div
      id="group-tasks-help-card"
      class="space-y-2 text-meta text-[var(--gosslan-text)]"
      :class="app.isMobile ? 'px-[var(--gosslan-scroll-inset)]' : ''"
    >
      <p class="text-caption text-[var(--gosslan-text-2)]">{{ t("todo.help.subtitle") }}</p>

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

      <div
        role="note"
        class="rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] p-2 text-caption"
      >
        <div class="flex items-center gap-1.5 font-medium text-[var(--gosslan-text)]">
          <Icon name="lock" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)]" aria-hidden="true" />
          {{ t("todo.help.personalMarkTitle") }}
        </div>
        <p class="mt-1 leading-relaxed text-[var(--gosslan-text-2)]">{{ t("todo.help.personalMark") }}</p>
      </div>
    </div>

    <template #footer>
      <div class="flex justify-end">
        <PrimaryBtn size="dense" shrink @click="emit('close')">{{ t("todo.help.know") }}</PrimaryBtn>
      </div>
    </template>
  </BaseModal>
</template>
