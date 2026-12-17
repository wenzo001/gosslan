<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import { computed } from "vue";
import { DropdownMenuItem, DropdownMenuSeparator } from "reka-ui";
import { t } from "@/i18n";
import type { MsgKind } from "@/types";
import {
  isForwardableKind,
  isFavoritableKind,
  isMultiSelectable,
  kindClass,
} from "@/utils/messageKinds";
import ContextMenu from "@/components/ContextMenu.vue";

const props = defineProps<{
  /** 仅自己的消息才显示撤回（其他人的消息后端也不接受） */
  canRecall?: boolean;
  /** 自己的代码/文本消息：显示“以纯文本/代码块显示”。 */
  canRender?: boolean;
  renderTo?: "code" | "text";
  /** 群聊才可置顶 */
  canPin?: boolean;
  /** 当前是否已置顶（决定文案） */
  pinned?: boolean;
  /** 文件消息正在发送中 —— 显示"取消发送"菜单项 */
  canCancelSend?: boolean;
  /**
   * 文件消息：本地真有一份（且这个平台有文件管理器）—— 显示「在文件夹中显示」。
   *
   * 用户 2026-11-21：「聊天里的文件，右键可以打开文件所在的文件夹，跟微信类似」。
   * 判据在 `useMessageFile.canRevealFile`（本地有 path + 非移动端），菜单只读结论：
   * 没落盘时不给**灰项**（灰项会让人以为"点了没反应"，群文件面板早就是这条口径）。
   */
  canRevealFile?: boolean;
  /** 自己发的、可提醒的消息 —— 显示「强提醒」入口 */
  canRemind?: boolean;
  canAddSticker?: boolean;
  /** 自聊消息：只有本机一份记录，右键直接给「删除」（不必先绕进多选）。 */
  canDelete?: boolean;
  x: number;
  y: number;
  kind: MsgKind;
  /** 本条消息引用的原消息 id（没有引用时为空）—— 决定是否给「定位到引用消息」入口。 */
  quotedId?: string;
  /**
   * 右键那一刻的选区文本快照（桌面端「复制选中内容」）。
   * 空串 = 没有有效选区 ⇒ 不显示该入口；**不在这里重新读 `window.getSelection()`**：
   * 菜单获得焦点后浏览器可能已经改写/收起选区。
   */
  selectedText?: string;
}>();
const emit = defineEmits<{
  (e: "close"): void;
  /** 只复制右键时的选区文本（不是整条消息）。 */
  (e: "copy-selection"): void;
  (e: "copy-text"): void;
  (e: "copy-image"): void;
  (e: "save-image"): void;
  (e: "save-file"): void;
  (e: "copy-file"): void;
  /** 在系统文件管理器里定位这份文件（不打开它）。 */
  (e: "reveal-file"): void;
  (e: "quote"): void;
  /** 跳到本条消息引用的那条原消息（与微信一致：引用跳转也在菜单里）。 */
  (e: "locate-quote"): void;
  (e: "recall"): void;
  (e: "render"): void;
  (e: "pin"): void;
  (e: "forward"): void;
  (e: "favorite"): void;
  (e: "add-sticker"): void;
  (e: "cancel-send"): void;
  /** 对本条消息发起强提醒（群聊由 MessageItem 再弹受众选择）。 */
  (e: "remind"): void;
  /** 进入多选模式（微信式批量操作：转发/收藏/删除） */
  (e: "multi-select"): void;
  /** 直接删除这一条（自聊场景，由上层做二次确认）。 */
  (e: "delete"): void;
}>();

/**
 * 转发 / 收藏的判据都从 `utils/messageKinds` 取（**唯一一份**）——
 * 消息右键菜单、长按面板、收藏详情操作条三处的动作集合因此不会漂移。
 */
const forwardable = isForwardableKind;
const favoritable = isFavoritableKind;

/** 菜单第一段（复制 / 保存）有没有内容 —— 决定它下面那条分隔线画不画。 */
const hasCopyOps = computed(
  () =>
    props.kind === "text" ||
    props.kind === "code" ||
    props.kind === "image" ||
    props.kind === "file" ||
    kindClass(props.kind) === "card",
);

// 定位 / 点外部关闭 / Esc / 键盘导航交给统一外壳 `ContextMenu`（Reka DropdownMenu，#4 全局统一样式）。
</script>

<template>
  <!-- 聊天气泡右键菜单（用户 2026-09-12 晚 #11：「聊天气泡的右键菜单也参考微信样式」）。
       外观与分组统一走 `.gosslan-menu*`：先「内容操作」（复制 / 保存），
       再分隔线，后「转发 / 引用 / 收藏 / 强提醒」—— 与微信把"内容操作"和"消息流转"分组的习惯一致。
       本应用没有 翻译 / 搜一搜 这些能力，就不放空条目。 -->
  <ContextMenu :x="x" :y="y" @close="emit('close')">
    <!-- 选区复制（桌面端）：只复制右键那一刻选中的文字，与下面的「复制消息」严格区分。
         没有有效选区时整条不渲染；移动端不经过这个菜单（系统原生菜单负责复制选区）。 -->
    <DropdownMenuItem
      v-if="selectedText && selectedText.trim()"
      class="gosslan-menu-item"
      @select="emit('copy-selection')"
    >
      <Icon name="text-select" />
      {{ t("msg.copySelection") }}
    </DropdownMenuItem>
    <template v-if="kind === 'text' || kind === 'code'">
      <DropdownMenuItem class="gosslan-menu-item" @select="emit('copy-text')">
        <Icon name="copy" />
        {{ t("msg.copyMessage") }}
      </DropdownMenuItem>
    </template>
    <template v-if="kind === 'image'">
      <DropdownMenuItem class="gosslan-menu-item" @select="emit('copy-image')">
        <Icon name="copy" />
        {{ t("common.copyImage") }}
      </DropdownMenuItem>
      <DropdownMenuItem class="gosslan-menu-item" @select="emit('save-image')">
        <Icon name="save" />
        {{ t("common.saveImage") }}
      </DropdownMenuItem>
    </template>
    <!-- 文件：保存（另存为）+ 复制（文件本体写 CF_HDROP，可在资源管理器/聊天框直接粘贴） -->
    <template v-if="kind === 'file'">
      <DropdownMenuItem class="gosslan-menu-item" @select="emit('save-file')">
        <Icon name="save" />
        {{ t("common.save") }}
      </DropdownMenuItem>
      <DropdownMenuItem class="gosslan-menu-item" @select="emit('copy-file')">
        <Icon name="copy" />
        {{ t("common.copyFile") }}
      </DropdownMenuItem>
      <!-- 「在文件夹中显示」（微信同款入口，2026-11-21 用户拍板）：
           文件已经在盘上（收到的在接收目录、自己发的在原位置）⇒ 直接带用户在文件管理器里
           定位到它，不另建"文件库"视图。没有本地文件时整条不渲染（见 canRevealFile）。 -->
      <DropdownMenuItem v-if="canRevealFile" class="gosslan-menu-item" @select="emit('reveal-file')">
        <Icon name="folder-open" />
        {{ t("common.revealInFolder") }}
      </DropdownMenuItem>
    </template>

    <!-- 卡片类（待办/投票/群公告）：复制的是它的**文字形态**（与收藏页的「复制」同一份实现，
         见 `utils/cardText`）。此前这里只给 text/code ⇒ 群任务卡片**没有复制入口**，
         而收藏页却有一份 —— 用户 2026-09-21：「群任务也不能复制啊，收藏咋还有复制呢」。 -->
    <DropdownMenuItem
      v-if="kindClass(kind) === 'card'"
      class="gosslan-menu-item"
      @select="emit('copy-text')"
    >
      <Icon name="copy" />
      {{ t("msg.copyMessage") }}
    </DropdownMenuItem>

    <!-- ⚠️ 分隔线必须**跟着自己那一段有没有内容**走：卡片类消息既没有「复制/保存」也没有
         「多选」（待办卡片），无条件画线就会在菜单上下各留一条孤零零的横线
         （用户 2026-09-21：「不支持复制和多选，菜单上下各有一个横线」）。 -->
    <DropdownMenuSeparator v-if="hasCopyOps" class="gosslan-menu-sep" />

    <!-- 取消发送：文件消息正在发时才出现，danger 样式 -->
    <DropdownMenuItem
      v-if="canCancelSend"
      class="gosslan-menu-item gosslan-menu-item--danger"
      @select="emit('cancel-send')"
    >
      <Icon name="stop-circle" />
      {{ t("msg.cancelSend") }}
    </DropdownMenuItem>

    <DropdownMenuItem v-if="canPin" class="gosslan-menu-item" @select="emit('pin')">
      <Icon :name="pinned ? 'pin-off' : 'pin'" />
      {{ pinned ? t("msg.unpin") : t("msg.pin") }}
    </DropdownMenuItem>
    <DropdownMenuItem v-if="canRecall" class="gosslan-menu-item gosslan-menu-item--danger" @select="emit('recall')">
      <Icon name="undo2" />
      {{ t("msg.recall") }}
    </DropdownMenuItem>
    <DropdownMenuItem v-if="canRender" class="gosslan-menu-item" @select="emit('render')">
      <Icon :name="renderTo === 'code' ? 'code2' : 'file-text'" />
      {{ renderTo === "code" ? t("msg.renderAsCode") : t("msg.renderAsText") }}
    </DropdownMenuItem>
    <DropdownMenuItem class="gosslan-menu-item" @select="emit('quote')">
      <Icon name="corner-up-left" />
      {{ t("common.quote") }}
    </DropdownMenuItem>
    <!-- 定位到引用消息：与微信一致 —— **这条消息引用了谁，就从菜单跳过去**。
         引用块本身也仍可点（微信同样如此），这里只是把入口补进菜单（用户 2026-09-21）。 -->
    <DropdownMenuItem v-if="quotedId" class="gosslan-menu-item" @select="emit('locate-quote')">
      <Icon name="corner-up-left" />
      {{ t("msg.locateQuote") }}
    </DropdownMenuItem>
    <DropdownMenuItem v-if="forwardable(kind)" class="gosslan-menu-item" @select="emit('forward')">
      <Icon name="share2" />
      {{ t("common.forward") }}
    </DropdownMenuItem>
    <!-- 收藏：微信的收藏是"内容留存"，放在消息流转（转发）之后，不与复制/保存混在一起 -->
    <DropdownMenuItem v-if="favoritable(kind)" class="gosslan-menu-item" @select="emit('favorite')">
      <Icon name="star" />
      {{ t("favorite.add") }}
    </DropdownMenuItem>
    <DropdownMenuItem v-if="canAddSticker" class="gosslan-menu-item" @select="emit('add-sticker')">
      <Icon name="smile" />
      {{ t("sticker.addFromMessage") }}
    </DropdownMenuItem>
    <!-- 强提醒：对自己发的消息点名提醒对方（私聊默认对方；群聊由外层再选受众） -->
    <DropdownMenuItem v-if="canRemind" class="gosslan-menu-item" @select="emit('remind')">
      <Icon name="bell-ring" />
      {{ t("remind.menuEntry") }}
    </DropdownMenuItem>
    <!-- 分隔线同上面那条：只有真的会出现「多选」或自聊「删除」时才画 -->
    <DropdownMenuSeparator v-if="isMultiSelectable(kind) || canDelete" class="gosslan-menu-sep" />
    <!-- 多选：微信放在菜单末尾（进入后是可批量转发/收藏/删除的模式）。
         待办卡片不进批量操作（见 isMultiSelectable），所以不给这个入口。 -->
    <DropdownMenuItem v-if="isMultiSelectable(kind)" class="gosslan-menu-item" @select="emit('multi-select')">
      <Icon name="list-checks" />
      {{ t("multi.enter") }}
    </DropdownMenuItem>
    <!-- 自聊：没有「对方仍可见」的语义，右键直接给删除（仍由 ChatWindow 二次确认）。 -->
    <DropdownMenuItem
      v-if="canDelete"
      class="gosslan-menu-item gosslan-menu-item--danger"
      @select="emit('delete')"
    >
      <Icon name="trash2" />
      {{ t("msg.delete") }}
    </DropdownMenuItem>
  </ContextMenu>
</template>
