<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from "vue";
import { t } from "@/i18n";
import { decodeNote, encodeNote, imageTypes, noteLimit } from "@/utils/noteImages";


const props = defineProps<{ modelValue: string; disabled: boolean; allowImages: boolean }>();
const emit = defineEmits<{ "update:modelValue": [string]; busy: [boolean] }>();
const parts = computed(() => decodeNote(props.modelValue));
const editor = ref<HTMLElement>();
const picker = ref<HTMLInputElement>();
const error = ref("");
const busy = ref(false);
let caret = { index: 0, start: 0, end: 0 };
let alive = true;
onBeforeUnmount(() => { alive = false; });
watch(() => parts.value.texts.length, (count) => {
  if (caret.index >= count) {
    const last = Math.max(0, count - 1);
    const length = parts.value.texts[last]?.length ?? 0;
    caret = { index: last, start: length, end: length };
  }
});
function remember(index: number, e: Event) {
  const field = e.target as HTMLTextAreaElement;
  caret = { index, start: field.selectionStart, end: field.selectionEnd };
}
function focus(index: number, pos: number) {
  void nextTick(() => {
    const field = editor.value?.querySelectorAll("textarea")[index];
    field?.focus();
    field?.setSelectionRange(pos, pos);
  });
}
function input(i: number, e: Event) {
  remember(i, e);
  const texts = [...parts.value.texts];
  texts[i] = (e.target as HTMLTextAreaElement).value;
  emit("update:modelValue", encodeNote(texts, parts.value.images));
  error.value = "";
}
function remove(i: number) {
  error.value = "";
  const texts = [...parts.value.texts];
  const images = [...parts.value.images];
  const pos = texts[i].length;
  texts.splice(i, 2, texts[i] + texts[i + 1]);
  images.splice(i, 1);
  emit("update:modelValue", encodeNote(texts, images));
  focus(i, pos);
}
async function insert(file?: File) {
  if (!file || busy.value || props.disabled || !props.allowImages) return;
  let { index, start, end } = caret;
  const before = props.modelValue;
  const { texts, images } = decodeNote(before);
  if (index >= texts.length) index = texts.length - 1;
  start = Math.max(0, Math.min(start, texts[index].length));
  end = Math.max(start, Math.min(end, texts[index].length));
  error.value = "";
  if (!imageTypes.includes(file.type)) { error.value = t("errors.image.readFail"); return; }
  if (images.length >= 32 || file.size > noteLimit * 0.75) { error.value = t("records.imageLimit"); return; }
  busy.value = true;
  emit("busy", true);
  try {
    const src = await new Promise<string>((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => resolve(String(reader.result));
      reader.onerror = reader.onabort = reject;
      reader.readAsDataURL(file);
    });
    const image = new Image();
    image.src = src;
    await image.decode();
    if (!alive || props.modelValue !== before || texts[index] === undefined) return;
    texts.splice(index, 1, texts[index].slice(0, start), texts[index].slice(end));
    images.splice(index, 0, src);
    const body = encodeNote(texts, images);
    if (new TextEncoder().encode(body).length > noteLimit) { error.value = t("records.imageLimit"); return; }
    emit("update:modelValue", body);
    focus(index + 1, 0);
  } catch {
    error.value = t("errors.image.readFail");
  } finally {
    busy.value = false;
    emit("busy", false);
  }
}
function paste(i: number, e: ClipboardEvent) {
  const file = e.clipboardData?.files[0];
  if (!props.allowImages || !file?.type.startsWith("image/")) return;
  e.preventDefault();
  remember(i, e);
  void insert(file);
}
function choose(e: Event) {
  const field = e.target as HTMLInputElement;
  void insert(field.files?.[0]);
  field.value = "";
}
</script>

<template>
  <div ref="editor" class="rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)] p-2">
    <div v-if="allowImages" class="flex items-center justify-between gap-2">
      <button type="button" class="tap-safe min-h-9 px-2 font-medium text-[var(--gosslan-primary)] coarse:min-h-11"
        :disabled="disabled || busy" @click="picker?.click()">{{ t("records.insertImage") }}</button>
      <input ref="picker" hidden type="file" :accept="imageTypes.join(',')" @change="choose" />
    </div>
    <p v-if="error" role="alert" class="text-meta text-[var(--gosslan-danger-ink)]">{{ error }}</p>
    <p v-if="busy" role="status" class="text-meta text-[var(--gosslan-text-2)]">{{ t("records.readingImage") }}</p>
    <template v-for="(text, i) in parts.texts" :key="i">
      <textarea data-draft-body :value="text" :disabled="disabled || busy"
        :rows="parts.images.length ? 2 : 9"
        :aria-label="parts.images.length ? t('records.textPart', { i: i + 1, n: parts.texts.length }) : t('records.body')"
        :placeholder="i ? '' : t('records.body')"
        class="block w-full resize-y bg-transparent p-2 [field-sizing:content] coarse:min-h-11"
        @input="input(i, $event)" @paste="paste(i, $event)" @blur="remember(i, $event)"
        @focus="remember(i, $event)" @select="remember(i, $event)" @click="remember(i, $event)" />
      <figure v-if="parts.images[i]" class="flex items-start gap-2">
        <img :src="parts.images[i]" :alt="t('records.imageAlt', { i: i + 1, n: parts.images.length })" class="max-h-72 min-w-0 flex-1 rounded-[var(--gosslan-radius-md)] object-contain" />
        <button type="button" class="tap-safe min-h-11 min-w-11 text-[var(--gosslan-danger-ink)]"
          :disabled="disabled || busy"
          :aria-label="t('records.removeImage', { i: i + 1, n: parts.images.length })"
          @click="remove(i)">{{ t("common.delete") }}</button>
      </figure>
    </template>
  </div>
</template>
