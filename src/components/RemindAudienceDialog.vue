<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
/**
 * 群聊强提醒 · 受众选择弹窗（第一版不默认全群）。
 *
 * 从当前群成员里多选（排除自己），至少选 1 人才能确认；确认时把 device_id 名单
 * 交给上层写进 remind 载荷的 `actors`。资料名字/头像/在线点统一走
 * `useMemberProfile`，与群成员面板一致。
 */
import { computed, ref, watch } from "vue";
import BaseModal from "@/components/BaseModal.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import { useChatStore } from "@/stores/useChatStore";
import { useMemberProfile } from "@/composables/useMemberProfile";
import { t } from "@/i18n";
import AvatarBox from "@/components/ui/AvatarBox.vue";

const props = defineProps<{
  open: boolean;
  /** 群 id（不含 "group:" 前缀，上层已切好）。 */
  groupId: string;
}>();
const emit = defineEmits<{
  (e: "close"): void;
  (e: "picked", actors: string[]): void;
}>();

const chat = useChatStore();
const { memberProfile, myId } = useMemberProfile();

const group = computed(() => chat.groups.find((g) => g.id === props.groupId));
/** 候选受众：群成员排除自己。 */
const candidates = computed(() =>
  (group.value?.members ?? []).filter((id) => id !== myId.value),
);

const selected = ref<Set<string>>(new Set());

// 每次打开都重置选择，避免上次的勾选残留
watch(
  () => props.open,
  (on) => {
    if (on) selected.value = new Set();
  },
);

function toggle(id: string) {
  const next = new Set(selected.value);
  if (next.has(id)) next.delete(id);
  else next.add(id);
  selected.value = next;
}

function confirm() {
  if (selected.value.size === 0) return;
  emit("picked", [...selected.value]);
}
</script>

<template>
  <BaseModal :open="open" :title="t('remind.audienceTitle')" @close="emit('close')">
    <p class="mb-2 text-meta text-[var(--gosslan-text-2)]">
      {{ t("remind.audienceHint") }}
    </p>
    <OverlayScroll class="gosslan-scroll max-h-72">
      <button
        v-for="id in candidates"
        :key="id"
        type="button"
        class="flex w-full items-center gap-3 rounded-[var(--gosslan-radius-md)] px-3 py-2 text-left transition hover:bg-[var(--gosslan-hover)] active:bg-[var(--gosslan-hover)]"
        @click="toggle(id)"
      >
        <!-- 每一位**候选人**自己的脸：`SelfAvatar` 是"本机本人"那一个（种子固定取 store 里的
             device_id），喂它的 prop 只有 `previewSrc` —— 原先这里传的是 `:src` 与 `:size`，
             两个都不是它的 prop：Vue 把它们当普通属性落到根元素上，于是 ① 没有尺寸类 ⇒ 盒子塌成
             零尺寸（这一列根本没有头像），② 即便有尺寸也是**每个人的脸都画成本机自己**
             （2026-10-29 审计 DUP-08 顺手抓到的真缺陷）。正确出口是那个通用的盒子。 -->
        <AvatarBox class="h-9 w-9 shrink-0" :id="id" :src="memberProfile(id).avatar" />
        <span
          class="min-w-0 flex-1 truncate text-body text-[var(--gosslan-text)]"
          :title="memberProfile(id).name"
        >
          {{ memberProfile(id).name }}
        </span>
        <span
          v-if="selected.has(id)"
          class="flex h-5 w-5 items-center justify-center rounded-full bg-[var(--gosslan-primary-active)] text-[var(--gosslan-on-primary)]"
        >
          <Icon name="check" class="h-3.5 w-3.5" />
        </span>
        <span v-else class="h-5 w-5 rounded-full border border-[var(--gosslan-divider)]" />
      </button>
    </OverlayScroll>
    <template #footer>
      <div class="flex items-center justify-between gap-2">
        <span class="text-meta text-[var(--gosslan-text-2)]">
          {{ t("remind.audienceCount", { n: selected.size }) }}
        </span>
        <div class="flex gap-2">
          <SecondaryBtn size="large" @click="emit('close')">
            {{ t("common.cancel") }}
          </SecondaryBtn>
          <PrimaryBtn size="large" :disabled="selected.size === 0" @click="confirm">
            {{ t("remind.audienceConfirm") }}
          </PrimaryBtn>
        </div>
      </div>
    </template>
  </BaseModal>
</template>
