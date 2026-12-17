<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
/**
 * 会话行右键菜单（用户 2026-09-12 晚 #3 / #10：
 * 「取消叉叉，改为统一的右键删除操作。即每一个选项都做成单击右键弹出菜单，再点击『删除』」
 * 「消息列表的删除的右单击右键删除的这个弹出菜单样式参考微信」）。
 *
 * 微信 macOS 的会话菜单含置顶/免打扰/独立窗口等。本应用已具备**置顶**（纯本地偏好，
 * 不广播不同步），因此菜单为：置顶/取消置顶 → 删除聊天记录（危险项放最后并标红，
 * 与微信一致），下方给一句说明（只删本机、不影响对方），避免误删恐慌。
 * 外观走 `style.css` 的 `.gosslan-menu*` 统一类（#4）；键盘/焦点/关闭由 Reka DropdownMenu 承担。
 */
import { DropdownMenuItem, DropdownMenuSeparator } from "reka-ui";
import { t } from "@/i18n";
import ContextMenu from "@/components/ContextMenu.vue";

defineProps<{ x: number; y: number; pinned: boolean; groupId?: string | null; dnd?: boolean; selfChat?: boolean }>();
const emit = defineEmits<{
  (e: "close"): void;
  (e: "toggle-pin"): void;
  (e: "toggle-dnd"): void;
  (e: "delete"): void;
}>();
</script>

<template>
  <ContextMenu :x="x" :y="y" @close="emit('close')">
    <DropdownMenuItem class="gosslan-menu-item" @select="emit('toggle-pin')">
      <Icon :name="pinned ? 'pin-off' : 'pin'" />
      {{ pinned ? t("conv.unpin") : t("conv.pin") }}
    </DropdownMenuItem>
    <div class="gosslan-menu-hint">{{ t("conv.pin.hint") }}</div>
    <template v-if="groupId">
      <DropdownMenuItem class="gosslan-menu-item" @select="emit('toggle-dnd')">
        <Icon name="bell-ring" />
        {{ dnd ? t("conv.dndOff") : t("conv.dndOn") }}
      </DropdownMenuItem>
      <div class="gosslan-menu-hint">{{ t("conv.dnd.hint") }}</div>
    </template>
    <DropdownMenuSeparator class="gosslan-menu-sep" />
    <DropdownMenuItem
      class="gosslan-menu-item gosslan-menu-item--danger"
      @select="emit('delete')"
    >
      <Icon name="trash2" />
      {{ t("conv.delete") }}
    </DropdownMenuItem>
    <div class="gosslan-menu-hint">{{ selfChat ? t("conv.deleteSelf.hint") : t("conv.delete.hint") }}</div>
  </ContextMenu>
</template>
