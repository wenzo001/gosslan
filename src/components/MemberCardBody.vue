<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import AvatarBox from "@/components/ui/AvatarBox.vue";
import { t } from "@/i18n";

/**
 * 群成员资料卡的**内容部分**（只有一张卡里的东西，不含浮层容器）。
 *
 * ## 为什么抽出来
 * 群里能弹这张卡的地方现在有两处：群成员面板（点头像/名字）与**消息气泡头像**
 * （2026-12-02 用户：「点其他人的头像应该是弹小卡片，不要直接跳详情」）。
 * 两处的"能做什么"必须完全一致 —— 各写一份迟早漂移（一边能发起聊天、一边不能）。
 * 容器仍由各处自己决定（面板里是 Reka Popover 的侧边浮窗，消息流里也是），
 * 但卡片长什么样、有哪几个动作，只在这里定义一次。
 *
 * ## 动作口径（与成员面板保持一致）
 * · 「发起聊天」只在对方**已是好友**时出现；不是好友就如实说一句，不画一个点了没反应的按钮。
 * · 「查看资料」是进完整资料页的**唯一**入口 —— 卡片负责快捷动作，资料页负责安全码等核对信息。
 */
defineProps<{
  deviceId: string;
  name: string;
  avatar: string | null;
  online: boolean;
  /** 群主 / 管理员徽标；普通成员为 null。 */
  badge?: "owner" | "admin" | null;
  /** 对方是不是好友（决定「发起聊天」出不出现）。 */
  canStartChat: boolean;
}>();

const emit = defineEmits<{
  (e: "start-chat"): void;
  (e: "view-profile"): void;
}>();
</script>

<template>
  <div
    data-member-popover
    :data-member-id="deviceId"
    class="surface-float gosslan-pop-clamp rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] p-3 shadow-[var(--gosslan-surface-float-shadow)]"
  >
    <div class="flex items-center gap-2.5">
      <AvatarBox class="h-10 w-10 shrink-0" :id="deviceId" :src="avatar" />
      <div class="min-w-0 flex-1">
        <div class="truncate text-body font-semibold" :title="name">{{ name }}</div>
        <div class="mt-0.5 text-caption text-[var(--gosslan-text-2)]">
          {{ online ? t("common.online") : t("common.offline") }}
        </div>
      </div>
      <Icon
        v-if="badge === 'owner'"
        name="crown"
        class="h-4 w-4 shrink-0 text-[var(--gosslan-warning-ink)]"
        :title="t('group.owner')"
      />
      <Icon
        v-else-if="badge === 'admin'"
        name="shield"
        class="h-4 w-4 shrink-0 text-[var(--gosslan-accent-ink)]"
        :title="t('group.admin')"
      />
    </div>
    <button
      v-if="canStartChat"
      type="button"
      data-member-start-chat
      class="tap-safe mt-3 flex w-full items-center justify-center gap-1.5 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-primary)] px-3 py-2 text-body text-[var(--gosslan-on-primary)] transition hover:opacity-90"
      @click="emit('start-chat')"
    >
      <Icon name="message-circle" class="h-4 w-4" />
      {{ t("conv.startChat") }}
    </button>
    <p v-else class="mt-2 text-caption text-[var(--gosslan-text-2)]">{{ t("chat.notFriend") }}</p>
    <!-- 次要动作：卡片不承担"完整资料"的职责（安全码核对、设备信息都在那一页）。 -->
    <button
      type="button"
      data-member-view-profile
      class="tap-safe mt-2 flex w-full items-center justify-center gap-1.5 rounded-[var(--gosslan-radius-md)] px-3 py-2 text-body text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]"
      @click="emit('view-profile')"
    >
      <Icon name="user-round" class="h-4 w-4" />
      {{ t("friend.viewProfile") }}
    </button>
  </div>
</template>
