<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import Spinner from "@/components/ui/Spinner.vue";
import { computed, ref, useAttrs } from "vue";
import { isImeKey } from "@/utils/ime";
import { t } from "@/i18n";

/**
 * 全应用统一的搜索/过滤输入框。
 *
 * 之前 8 处各写一套：底色有 field / app-bg，高度有 28/36/40，清空按钮 4 种样式
 * （有的还不回焦点），Esc / Enter / IME 守卫也各接各的。这里收成唯一实现：
 *   · 外观：外壳 `.gosslan-field`（静息/悬停/聚焦/错误四态都画在这一层 1px 边框上），
 *     内层 input 挂 `.gosslan-field-input`（不画自己的边线与焦点框）；
 *   · 行为：输入法组合态下的 Enter 让路给输入法（与 useImeEnterGuard 同一份 isImeKey）；
 *     Enter / Esc / 方向键以事件抛给调用方决定（SearchField 不抢默认行为）；
 *   · 清空：有内容才出按钮，点击后把焦点还给输入框（Apple text-fields 的 Clear button）。
 */
defineOptions({ inheritAttrs: false });

const props = withDefaults(
  defineProps<{
    modelValue: string;
    placeholder?: string;
    ariaLabel?: string;
    /** sm=32 紧凑工具条；md=36 默认搜索；lg=44 移动端主搜索 */
    size?: "sm" | "md" | "lg";
    maxlength?: number;
    clearLabel?: string;
    /** 检索在途：尾部显示小 spinner（不替换结果区）。 */
    loading?: boolean;
    showClear?: boolean;
  }>(),
  {
    placeholder: "",
    ariaLabel: "",
    size: "md",
    maxlength: 200,
    clearLabel: "",
    loading: false,
    showClear: true,
  },
);

const emit = defineEmits<{
  (e: "update:modelValue", v: string): void;
  (e: "enter", event: KeyboardEvent): void;
  (e: "escape", event: KeyboardEvent): void;
  (e: "navigate", direction: "up" | "down" | "left" | "right", event: KeyboardEvent): void;
  (e: "clear"): void;
}>();

const attrs = useAttrs();
const rootClass = computed(() => attrs.class);
/** class/style 属于外壳（布局边距等），其余透传到真正的 input（data-* / aria-* 等）。 */
const inputAttrs = computed(() => {
  const { class: _class, style: _style, ...rest } = attrs;
  return rest;
});

const inputRef = ref<HTMLInputElement | null>(null);
const composing = ref(false);
let compositionEndedAt = 0;

const sizeClass = computed(() =>
  props.size === "sm" ? "h-8 gap-1.5 px-2.5" : props.size === "lg" ? "h-11 gap-2 px-3" : "h-9 gap-2 px-3",
);
const iconClass = computed(() => (props.size === "sm" ? "h-3.5 w-3.5" : "h-4 w-4"));
const clearIconClass = computed(() => (props.size === "sm" ? "h-3 w-3" : "h-3.5 w-3.5"));

function onInput(e: Event) {
  // 输入法组合中（拼音尚未落字）不往 v-model 同步：否则敲到 "zhong" 停一下就会拿半成品
  // 去查后端 / 本地，结果区先闪一次空结果再重查。与 Vue v-model 的 composition 行为一致。
  if (composing.value) return;
  emit("update:modelValue", (e.target as HTMLInputElement).value);
}

function onCompositionStart() {
  composing.value = true;
}

function onCompositionEnd(e: CompositionEvent) {
  composing.value = false;
  compositionEndedAt = Date.now();
  // 组合结束才把最终落字（中文/候选结果）同步出去。
  emit("update:modelValue", (e.target as HTMLInputElement).value);
}

const NAV_KEYS: Record<string, "up" | "down" | "left" | "right"> = {
  ArrowUp: "up",
  ArrowDown: "down",
  ArrowLeft: "left",
  ArrowRight: "right",
};

function onKeydown(e: KeyboardEvent) {
  if (e.key === "Escape") {
    emit("escape", e);
    return;
  }
  const nav = NAV_KEYS[e.key];
  if (nav) {
    emit("navigate", nav, e);
    return;
  }
  if (e.key !== "Enter") return;
  // 先判输入法，再抛 Enter；组合态里回车是选字，不能触发搜索/打开结果。
  if (isImeKey(e, composing.value, compositionEndedAt, Date.now())) return;
  emit("enter", e);
}

/** 清空：先清值再回焦点（用户多半是"改一个词重搜"，不是清空就走）。 */
function clear() {
  emit("update:modelValue", "");
  emit("clear");
  inputRef.value?.focus();
}

function focus() {
  inputRef.value?.focus();
}

function select() {
  inputRef.value?.focus();
  inputRef.value?.select();
}

defineExpose({ focus, select });
</script>

<template>
  <div
    class="gosslan-field flex min-w-0 items-center"
    :class="[sizeClass, rootClass]"
    :aria-busy="props.loading ? 'true' : undefined"
  >
    <Icon name="search" :class="iconClass" class="shrink-0 text-[var(--gosslan-text-2)]" aria-hidden="true" />
    <input
      ref="inputRef"
      v-bind="inputAttrs"
      :value="props.modelValue"
      type="search"
      role="searchbox"
      enterkeyhint="search"
      autocomplete="off"
      autocorrect="off"
      autocapitalize="off"
      spellcheck="false"
      :maxlength="props.maxlength"
      :placeholder="props.placeholder"
      :aria-label="props.ariaLabel || props.placeholder"
      class="gosslan-field-input w-full flex-1"
      :class="props.size === 'sm' ? 'text-small' : 'text-body'"
      @input="onInput"
      @keydown="onKeydown"
      @compositionstart="onCompositionStart"
      @compositionend="onCompositionEnd"
    />
    <Spinner
      v-if="props.loading"
      size-class="h-3.5 w-3.5"
      decorative
      class="shrink-0 text-[var(--gosslan-text-2)]"
    />
    <button
      v-if="props.showClear && props.modelValue"
      type="button"
      class="gosslan-field-clear tap-safe"
      :title="props.clearLabel || t('search.clear')"
      :aria-label="props.clearLabel || t('search.clear')"
      @mousedown.prevent
      @click="clear"
    >
      <Icon name="x" :class="clearIconClass" aria-hidden="true" />
    </button>
  </div>
</template>
