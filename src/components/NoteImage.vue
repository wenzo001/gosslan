<script setup lang="ts">
import { ref, watch } from "vue";
import BaseModal from "@/components/BaseModal.vue";
import { t } from "@/i18n";

const props = defineProps<{ src: string; index: number; count: number; compact?: boolean }>();
const expanded = ref(false);
watch(() => props.src, () => { expanded.value = false; });
</script>

<template>
  <button type="button" data-note-preview
    :aria-label="t('records.previewImage', { i: index + 1, n: count })"
    class="block min-w-0 max-w-full cursor-zoom-in coarse:min-h-11 coarse:min-w-11 rounded-[var(--gosslan-radius-md)] transition hover:opacity-90 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[var(--gosslan-focus-ring)]"
    @click="expanded = true">
    <img :src="src" :alt="t('records.imageAlt', { i: index + 1, n: count })"
      :class="compact ? 'max-h-36 max-w-full' : 'max-h-72 max-w-full'"
      class="block rounded-[var(--gosslan-radius-md)] object-contain" loading="lazy" />
  </button>
  <BaseModal v-if="expanded" open width="max-w-5xl"
    :title="t('records.imageAlt', { i: index + 1, n: count })" @close="expanded = false">
    <img data-note-expanded :src="src" :alt="t('records.imageAlt', { i: index + 1, n: count })" class="mx-auto block max-h-[75dvh] w-full object-contain" />
  </BaseModal>
</template>
