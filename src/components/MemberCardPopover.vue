<script setup lang="ts">
import { PopoverContent, PopoverPortal, PopoverRoot, PopoverTrigger } from "reka-ui";
import MemberCardBody from "@/components/MemberCardBody.vue";
import { POPOVER_EDGE } from "@/utils/popoverBounds";

/**
 * 成员资料浮窗：Reka 负责定位 / 外点关闭 / Esc / 滚动分离，卡片内容见 `MemberCardBody`。
 *
 * `open` 受控是**故意的**：群成员面板同一时刻只允许开一张卡（否则点第二个头像，
 * 第一张还挂在那儿）。调用方持有 `activeMemberId`，本组件只转发开合意图。
 */
withDefaults(
  defineProps<{
    open: boolean;
    deviceId: string;
    name: string;
    avatar: string | null;
    online: boolean;
    badge?: "owner" | "admin" | null;
    canStartChat: boolean;
    side?: "top" | "right" | "bottom" | "left";
    align?: "start" | "center" | "end";
  }>(),
  { badge: null, side: "right", align: "start" },
);

const emit = defineEmits<{
  (e: "update:open", value: boolean): void;
  (e: "start-chat"): void;
  (e: "view-profile"): void;
}>();
</script>

<template>
  <PopoverRoot :open="open" @update:open="emit('update:open', $event)">
    <PopoverTrigger as-child>
      <slot />
    </PopoverTrigger>
    <PopoverPortal>
      <PopoverContent
        :side="side"
        :align="align"
        :side-offset="6"
        :collision-padding="POPOVER_EDGE"
        hide-when-detached
        class="gosslan-popover-in z-[80] w-56 border-0 bg-transparent p-0 shadow-none"
      >
        <MemberCardBody
          :device-id="deviceId"
          :name="name"
          :avatar="avatar"
          :online="online"
          :badge="badge"
          :can-start-chat="canStartChat"
          @start-chat="emit('start-chat')"
          @view-profile="emit('view-profile')"
        />
      </PopoverContent>
    </PopoverPortal>
  </PopoverRoot>
</template>
