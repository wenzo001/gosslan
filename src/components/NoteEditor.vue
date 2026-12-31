<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from "vue";
import Icon from "@/components/ui/Icon.vue";
import { useImagePreviewStore } from "@/stores/useImagePreview";
import { t } from "@/i18n";
import { decodeNote, encodeNote, imageTypes, noteLimit } from "@/utils/noteImages";


const props = defineProps<{ modelValue: string; disabled: boolean; allowImages: boolean; previewSource?: string | null }>();
const emit = defineEmits<{ "update:modelValue": [string]; busy: [boolean] }>();
const parts = computed(() => decodeNote(props.modelValue));
const preview = useImagePreviewStore();
const editor = ref<HTMLElement>();
const picker = ref<HTMLInputElement>();
const error = ref("");
const busy = ref(false);
function endOfNote() {
  const index = parts.value.texts.length - 1;
  const end = parts.value.texts[index].length;
  return { index, start: end, end };
}
let caret = endOfNote();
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
  caret = { index, start: pos, end: pos };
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
async function insert(files: File[]) {
  if (!files.length || busy.value || props.disabled || !props.allowImages) return;
  let { index, start, end } = caret;
  const before = props.modelValue;
  const { texts, images } = decodeNote(before);
  if (index >= texts.length) index = texts.length - 1;
  start = Math.max(0, Math.min(start, texts[index].length));
  end = Math.max(start, Math.min(end, texts[index].length));
  error.value = "";
  if (files.some(file => !imageTypes.includes(file.type))) { error.value = t("errors.image.readFail"); return; }
  if (images.length + files.length > 32 || files.reduce((n, f) => n + f.size, 0) > noteLimit * 0.75) { error.value = t("records.imageLimit"); return; }
  busy.value = true;
  emit("busy", true);
  try {
    const added: string[] = [];
    for (const file of files) {
      const src = await new Promise<string>((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve(String(reader.result));
        reader.onerror = reader.onabort = reject;
        reader.readAsDataURL(file);
      });
      const image = new Image();
      image.src = src;
      await image.decode();
      if (!alive || props.modelValue !== before) return;
      added.push(src);
    }
    texts.splice(index, 1, texts[index].slice(0, start), ...Array<string>(added.length - 1).fill(""), texts[index].slice(end));
    images.splice(index, 0, ...added);
    const body = encodeNote(texts, images);
    if (new TextEncoder().encode(body).length > noteLimit) { error.value = t("records.imageLimit"); return; }
    emit("update:modelValue", body);
    focus(index + added.length, 0);
  } catch {
    error.value = t("errors.image.readFail");
  } finally {
    busy.value = false;
    emit("busy", false);
  }
}
function paste(e: ClipboardEvent) {
  if (e.defaultPrevented || !props.allowImages) return;
  const files = Array.from(e.clipboardData?.files ?? []).filter(file => file.type.startsWith("image/"));
  if (!files.length) return;
  e.preventDefault();
  const fields = Array.from(editor.value?.querySelectorAll("textarea") ?? []);
  const i = fields.findIndex(field => field === e.target);
  if (i >= 0) remember(i, e);
  void insert(files);
}
defineExpose({ paste });
function openImage(i: number) {
  const images = parts.value.images;
  if (!images[i]) return;
  preview.openGallery(
    images.map((dataSrc, index) => ({
      name: t("records.imageAlt", { i: index + 1, n: images.length }),
      dataSrc,
    })),
    i,
    props.previewSource ?? null,
  );
}
function choose(e: Event) {
  const field = e.target as HTMLInputElement;
  void insert(Array.from(field.files ?? []));
  field.value = "";
}
</script>

<template>
  <div ref="editor" class="flex min-w-0 flex-col gap-3" @paste="paste">
    <div v-if="allowImages">
      <button type="button" data-note-picker
        class="flex min-h-16 w-full flex-wrap items-center justify-center gap-x-2 gap-y-1 rounded-[var(--gosslan-radius-md)] border border-dashed border-[var(--gosslan-field-border)] px-3 py-3 text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)] focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[var(--gosslan-focus-ring)]"
        :disabled="disabled || busy" @click="picker?.click()">
        <Icon name="image-plus" class="h-5 w-5" aria-hidden="true" />
        <span class="font-medium">{{ t("records.insertImage") }}</span>
        <span class="text-meta text-[var(--gosslan-text-2)]">{{ t("records.pasteAnywhere") }}</span>
      </button>
      <input ref="picker" hidden multiple type="file" :accept="imageTypes.join(',')" @change="choose" />
    </div>
    <p v-if="error" role="alert" class="text-meta text-[var(--gosslan-danger-ink)]">{{ error }}</p>
    <p v-if="busy" role="status" class="text-meta text-[var(--gosslan-text-2)]">{{ t("records.readingImage") }}</p>
    <template v-for="(text, i) in parts.texts" :key="i">
      <textarea data-draft-body :value="text" :disabled="disabled || busy"
        :rows="parts.images.length ? 2 : 7"
        :aria-label="parts.images.length ? t('records.textPart', { i: i + 1, n: parts.texts.length }) : t('records.body')"
        :placeholder="i ? '' : t('records.body')"
        class="gosslan-field block w-full resize-y px-3 py-2 text-body leading-relaxed outline-none [field-sizing:content] supports-[field-sizing:content]:resize-none"
        :class="parts.images.length ? 'min-h-11' : 'min-h-36'"
        @input="input(i, $event)" @blur="remember(i, $event)"
        @focus="remember(i, $event)" @select="remember(i, $event)" @click="remember(i, $event)" />
      <figure v-if="parts.images[i]" class="flex max-w-full items-start gap-2">
        <button
          type="button"
          data-note-preview
          :aria-label="t('records.previewImage', { i: i + 1, n: parts.images.length })"
          class="block min-w-0 max-w-full cursor-zoom-in rounded-[var(--gosslan-radius-md)] transition hover:opacity-90 focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[var(--gosslan-focus-ring)] coarse:min-h-11 coarse:min-w-11"
          @click="openImage(i)"
        >
          <img
            :src="parts.images[i]"
            :alt="t('records.imageAlt', { i: i + 1, n: parts.images.length })"
            class="block max-h-36 max-w-full rounded-[var(--gosslan-radius-md)] object-contain"
            loading="lazy"
          />
        </button>
        <button type="button" data-remove-image class="tap-safe tap-safe-own flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-[var(--gosslan-danger-soft)] text-[var(--gosslan-danger-ink)] hover:brightness-95 coarse:h-11 coarse:w-11"
          :title="t('common.delete')"
          :disabled="disabled || busy"
          :aria-label="t('records.removeImage', { i: i + 1, n: parts.images.length })"
          @click="remove(i)"><Icon name="trash2" class="h-4 w-4" aria-hidden="true" /></button>
      </figure>
    </template>
  </div>
</template>
