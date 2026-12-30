<script setup lang="ts">
/**
 * 统一的二次确认框：标题 + 正文/条目 + 取消/确认（危险动作实底红）。
 *
 * 存在的理由：2026-10-18 盘点发现 10 处 `BaseModal` 各自手写同一套页脚，
 * 尺寸、hover、取消键与危险键顺序逐处重复；这里把「怎么说」留给调用方（默认插槽可覆盖正文），
 * 「怎么确认」收成一份：busy 时两键都禁用，防止重复提交。
 */
import BaseModal from "@/components/BaseModal.vue";
import DangerBtn from "@/components/ui/DangerBtn.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import { t } from "@/i18n";
import Spinner from "@/components/ui/Spinner.vue";

const props = withDefaults(
  defineProps<{
    open: boolean;
    preventOutsideClose?: boolean;
    title: string;
    confirmLabel: string;
    /** 取消键文案（默认 common.cancel）；清理完成/失败终态可改成「关闭」。 */
    cancelLabel?: string;
    body?: string;
    items?: string[];
    note?: string;
    danger?: boolean;
    busy?: boolean;
    busyLabel?: string;
    confirmDisabled?: boolean;
  }>(),
  { body: "", items: () => [], note: "", danger: true, busy: false, busyLabel: "", confirmDisabled: false, cancelLabel: "" },
);

const emit = defineEmits<{ (e: "cancel"): void; (e: "confirm"): void }>();

function onCancel() {
  // busy 期间 Esc/返回/✕ 也不许把弹窗关掉：动作还在飞，关掉只会让用户以为取消了。
  if (!props.busy) emit("cancel");
}

/** Return 触发的确认：禁用态下不生效（等价于点那颗禁用的按钮）。 */
function onEnterConfirm() {
  if (!props.busy && !props.confirmDisabled) emit("confirm");
}
</script>

<template>
  <!-- 危险操作不设默认键（必须显式点击那颗红按钮）；普通确认支持 Return。 -->
  <BaseModal
    :open="open"
    :title="title"
    :prevent-outside-close="preventOutsideClose"
    :confirm-on-enter="!danger && !preventOutsideClose"
    @close="onCancel"
    @confirm="onEnterConfirm"
  >
    <div class="space-y-3">
      <slot>
        <p v-if="body" class="text-body leading-relaxed text-[var(--gosslan-text)]">{{ body }}</p>
        <ul v-if="items.length" class="space-y-1 text-meta text-[var(--gosslan-text-2)]">
          <li v-for="(item, i) in items" :key="i">· {{ item }}</li>
        </ul>
        <p v-if="note" class="text-meta text-[var(--gosslan-text-2)]">{{ note }}</p>
      </slot>
    </div>
    <!-- 操作按钮统一走 BaseModal footer（固定底部、与标题/内容同一 16px 基线） -->
    <template #footer>
      <!-- 调用方可整段接管页脚（如清理确认的「重试回收 / 关闭」多态操作）；不传时走统一两键。 -->
      <slot name="footer">
      <div class="flex justify-end gap-2">
        <SecondaryBtn size="large" :disabled="busy" @click="onCancel">
          {{ cancelLabel || t("common.cancel") }}
        </SecondaryBtn>
        <DangerBtn v-if="danger" size="large" :disabled="busy || confirmDisabled" @click="emit('confirm')">
          <span class="inline-flex items-center gap-1.5">
            <Spinner v-if="busy" size-class="h-4 w-4" decorative />
            {{ busy && busyLabel ? busyLabel : confirmLabel }}
          </span>
        </DangerBtn>
        <PrimaryBtn v-else size="large" :disabled="busy || confirmDisabled" @click="emit('confirm')">
          <span class="inline-flex items-center gap-1.5">
          <Spinner v-if="busy" size-class="h-4 w-4" decorative />
          {{ busy && busyLabel ? busyLabel : confirmLabel }}
          </span>
        </PrimaryBtn>
      </div>
      </slot>
    </template>
  </BaseModal>
</template>
