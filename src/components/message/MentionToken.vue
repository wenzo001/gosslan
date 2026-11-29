<script setup lang="ts">
defineProps<{
  self?: boolean;
  foreground?: string | null;
  background?: string | null;
}>();
</script>

<template>
  <span
    class="mention-token"
    :class="{ 'mention-token--self': self }"
    :style="self ? undefined : { color: foreground || undefined, background: background || undefined }"
  ><slot /></span>
</template>
