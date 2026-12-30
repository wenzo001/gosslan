<script setup lang="ts">
import HighlightText from "@/components/ui/HighlightText.vue";
import { t } from "@/i18n";
import { localizeLastMsg } from "@/utils/messages";
import { fmtConversationTime } from "@/utils/time";
import { computed } from "vue";
import { useChatStore } from "@/stores/useChatStore";
import { useAppStore } from "@/stores/useAppStore";
import { isSelfConversation } from "@/utils/selfChat";
import { useMemberProfile } from "@/composables/useMemberProfile";
import { usePressMenu } from "@/composables/usePressMenu";
import { haptic } from "@/utils/haptics";
import UnreadBadge from "@/components/UnreadBadge.vue";
import Icon from "@/components/ui/Icon.vue";
import type { Conversation } from "@/types";
import AvatarBox from "@/components/ui/AvatarBox.vue";
import GroupAvatar from "@/components/ui/GroupAvatar.vue";

const props = defineProps<{
  conv: Conversation;
  active: boolean;
  /** 单聊查好友表；群聊无在线概念，传 null 表示不显示状态点。 */
  online: boolean | null;
  /**
   * 拖着文件停在本行上（左栏也接拖拽发送，负责人 2026-10-29）：高亮表示"松手就发给这个会话"。
   * 能不能接收由父组件判（好友单聊 / 群聊），本组件只负责画。
   */
  dropActive?: boolean;
}>();
const emit = defineEmits<{
  (e: "open", conv: Conversation): void;
  /**
   * 右键 / 移动端长按：上报坐标，由父组件弹出统一菜单。
   * 用户 2026-09-12 晚 #3：「选中框上的『删除好友』的叉叉感觉很丑……取消叉叉，
   * 改为统一的右键删除操作。即每一个选项都做成单击右键弹出菜单，再点击『删除』。」
   * ⇒ 原先的悬停叉叉按钮已删除，删除入口只保留右键菜单（移动端用长按等价入口，
   *   这正是本项目 hover 揭示必须有触屏兜底的既有护栏要求）。
   */
  (e: "context", conv: Conversation, x: number, y: number): void;
}>();

const chat = useChatStore();
const app = useAppStore();

/**
 * 「这一行是不是我自己」——与通讯录那一行**同一个键、同一个判据**（用户 2026-09-29：
 * 「聊天列表我自己后面也加一个『我』，和好友列表同步」）。判据必须复用
 * `utils/selfChat.isSelfConversation`：仓库里那条测试明令各处不许再写一遍 `=== device_id`。
 */
/** 机器人会话（`bot:<id>`，本机假身份）：无在线状态、头像常亮带主色环。 */
const isBot = computed(() => props.conv.id.startsWith("bot:"));

const selfSuffix = computed(() =>
  isSelfConversation({ id: props.conv.id }, app.device?.device_id) ? t("friend.selfSuffix") : "",
);
/** 看得见的那份名字与读屏那一份**共用同一个 computed**（`FriendListItem` 的同一条纪律）：
 *  分两处各拼一次的话，迟早出现"屏幕上带（我）、读屏听不到"或反过来。 */
const unread = computed(() => props.conv.unread > 0);
const displayName = computed(() => props.conv.name + selfSuffix.value);
const { memberProfile } = useMemberProfile();

/** 该群当前是否有生效的公告（数据源：`list_active_group_announcements` 的全量折叠，
 *  store 缓存成 map —— 不能从 `chat.messages` 折叠，那是 ~4 个会话的 LRU）。 */
const hasAnnouncement = computed(() =>
  props.conv.id.startsWith("group:")
    ? chat.activeAnnouncements.has(props.conv.id.slice("group:".length))
    : false,
);

/**
 * 打开会话：先给一下「选择」触觉（切会话属于离散选择变化，对应 iOS 的
 * UISelectionFeedbackGenerator），再抛事件。触觉只在支持的平台生效。
 */
function openConv(conv: Conversation) {
  // 长按刚弹出菜单的那一次 click 要吃掉：否则同一次手势会「弹菜单 + 开会话」同时发生
  if (press.consumeSuppressedClick()) return;
  haptic("selection");
  emit("open", conv);
}

/** 群里有人 @ 我且未读（打开会话即清除）：微信式红色标签，显示在摘要前。 */
const mentioned = computed(() => chat.mentionedConvs.has(props.conv.id));
/** 「与我相关的未完成任务」数（`ListChecks` 图标 + 蓝色数字，见模板那段注释）。
 *  判定与聊天头那颗任务图标共用 `store.openTodoByConv`
 *  这一份，两个地方各数一次就是两份真源。单聊没有群任务 ⇒ 恒为 0。 */
const openTasks = computed(() =>
  props.conv.kind === "group" ? (chat.openTodoByConv[props.conv.id] ?? 0) : 0,
);

/**
 * 这一行的 accessible name。**必须把三件事都念出来**：未读数、有人 @ 我、与我相关的开放任务数。
 *
 * 为什么不是"让读屏自己读子节点"：`role=button` 一旦带 `aria-label`，后代就被折叠掉。
 * 2026-09-26 用系统无障碍控件树实测过：原来只写群名时，行里那两枚徽标的数字**完全不在树里**
 * ⇒ 读屏用户看得到"验收群"却不知道有几条没读、有活没干完。数字在屏幕上看得见 ≠ 读得到。
 */
const rowAriaLabel = computed(() => {
  const parts = [
    props.conv.unread > 0
      ? t("conv.unread", { name: displayName.value, n: props.conv.unread })
      : displayName.value,
  ];
  // 在线/离线：状态点只画在屏幕上，读屏拿不到（审计 P4 的残余那一格）。
  // `null` = 不知道（不画角标）⇒ 也不念，避免把"未知"读成"离线"。
  if (props.online !== null) parts.push(t(props.online ? "common.online" : "common.offline"));
  if (mentioned.value) parts.push(t("msg.mentioned"));
  if (openTasks.value > 0) parts.push(t("todo.openForMe", { n: openTasks.value }));
  return parts.join(t("common.sep.comma"));
});

function onContextMenu(conv: Conversation, e: MouseEvent) {
  e.preventDefault();
  e.stopPropagation();
  // 键盘唤起（Shift+F10 / 菜单键）时 clientX/Y 为 0 ⇒ 菜单会被贴到窗口左上角，
  // 而不是这一行。此时改用**行的矩形**定位（取行底部左缘），与鼠标右键体验一致。
  const fromKeyboard = e.clientX === 0 && e.clientY === 0;
  if (fromKeyboard) {
    const rect = (e.currentTarget as HTMLElement | null)?.getBoundingClientRect();
    if (rect) {
      emit("context", conv, rect.left + 24, rect.bottom - 4);
      return;
    }
  }
  emit("context", conv, e.clientX, e.clientY);
}

/**
 * 移动端没有 contextmenu：长按 500ms 视为同一个菜单入口。
 * 计时器/容差/click 抑制只有一份实现（`composables/usePressMenu`），
 * 原来这里与 `FriendListItem` 各抄了一份逐字相同的状态机。
 */
const press = usePressMenu<Conversation>((conv, x, y) => emit("context", conv, x, y));

/** 群头像的成员（资料解析统一走 useMemberProfile：本机/好友/节点，离线好友照常显示）。
 *  必须保持响应式：好友/群数据是异步加载的，非响应式会在启动时算死成占位块且不再更新。
 *  每张脸的种子是**成员的设备 id**，保证同一成员在单聊列表、群头像簇与消息流里是同一张脸。
 *
 *  形状（几个人摆成什么样）在 `utils/groupAvatar.ts` 里算 —— 那里是纯函数，可单测。 */
const groupMembers = computed(() => {
  if (props.conv.kind !== "group") return [];
  const groupId = props.conv.id.replace(/^group:/, "");
  const memberIds = chat.groups.find((g) => g.id === groupId)?.members ?? [];
  return memberIds.map((id) => ({ id, avatar: memberProfile(id).avatar }));
});
</script>

<template>
  <!-- 微信 4.0：行高 ~64px、贴边；选中态按 macOS 语义：窗口聚焦 accent 实底 + on-primary，失焦回中性灰
       （样式唯一来源是 style.css 的 `.gosslan-row-selected`：中性底 + accent 引导条，文字保持正常层级颜色）。 -->
  <!-- 键盘可达（HIG "Full Keyboard Access"）：整行 role=button + tabindex，Enter/Space 激活。
       焦点环复用 style.css 的全局 :focus-visible 规则，无需额外样式。
       说明：删除键是本行的子元素，严格 ARIA 不建议在 role=button 里嵌交互元素；
       这里可接受——本行是 div[role=button] 而非真 <button>（真 button 才会把后代
       强制视为 presentational），后代仍留在无障碍树中，读屏能分别读到两者。 -->
  <div
    role="button"
    tabindex="0"
    :data-conv-row="conv.id"
    class="group/conv relative flex h-[var(--gosslan-row-h-mobile)] cursor-pointer items-center gap-2.5 px-[var(--gosslan-row-pad-x)] transition-colors desktop:h-[var(--gosslan-row-h-desktop)]"
    :class="[active
      ? 'gosslan-row-selected'
      : 'hover:bg-[var(--gosslan-list-hover)]',
      !active && unread ? 'bg-[color-mix(in_srgb,var(--gosslan-primary)_9%,transparent)]' : '',
      dropActive ? 'conv-row-drop' : '']"
    :aria-label="rowAriaLabel"
    @click="openConv(conv)"
    @keydown.enter.prevent="openConv(conv)"
    @keydown.space.prevent="openConv(conv)"
    @contextmenu="onContextMenu(conv, $event)"
    @touchstart.passive="press.onStart(conv, $event)"
    @touchmove.passive="press.onMove"
    @touchend.passive="press.clear"
    @touchcancel.passive="press.clear"
  >
    <!-- 头像裁剪只发生在 GroupAvatar 内层；未读徽标是这层的兄弟（不参与裁剪）。
         `isolate` 把 z-20 关在头像这一格里，既盖得住群标/头像，又不会越级盖过菜单与弹窗。 -->
    <div class="relative isolate shrink-0" data-avatar-anchor>
      <!-- 群聊：交叠的「簇」（人少就把脸放大铺满，不留空角）；单聊：单头像 -->
      <GroupAvatar
        v-if="conv.kind === 'group' && groupMembers.length"
        :members="groupMembers"
      />
      <AvatarBox
        v-else
        class="h-[var(--gosslan-row-avatar)] w-[var(--gosslan-row-avatar)]"
        :class="[
          online === false ? 'grayscale opacity-70' : '',
          isBot ? 'ring-2 ring-[var(--gosslan-primary)]' : '',
        ]"
        :id="conv.id"
        :src="conv.avatar"
      />
      <!-- 机器人标识：与群消息头像/群成员同款角标（白边 + 主色底）——用户 2026-11-18 统一。 -->
      <span
        v-if="isBot"
        class="pointer-events-none absolute -bottom-0.5 -right-0.5 flex h-4 w-4 items-center justify-center rounded-full border-2 border-[var(--gosslan-list)] bg-[var(--gosslan-primary-active)] text-micro leading-none text-[var(--gosslan-on-primary)]"
        :title="t('bot.listBadge')"
      >{{ t("bot.badgeShort") }}</span>
      <!-- 在线标识：群聊不显示；离线标灰半透 -->
      <span
        v-if="online !== null && !isBot"
        class="absolute bottom-0 right-[-1px] h-2.5 w-2.5 rounded-full shadow-[0_0_0_2px_var(--gosslan-list)]"
        :class="online ? 'bg-[var(--gosslan-success)]' : 'bg-[var(--gosslan-status-offline)]'"
      ></span>
      <!-- 未读小红点：正常显示 -->
      <UnreadBadge v-if="conv.unread > 0" :count="conv.unread" class="pointer-events-none absolute -right-1 -top-1 z-20" />
    </div>
    <div class="min-w-0 flex-1 overflow-hidden">
      <div class="flex items-center justify-between gap-2">
        <!-- 名字会被截断（`truncate`），必须给 title：否则悬停看不到完整名字。
             整行的 aria-label 只服务读屏，不产生 tooltip。 -->
        <span
          data-conv-name
          class="truncate text-title leading-[20px] desktop:text-row desktop:leading-[19px]"
          :class="unread ? 'font-semibold text-[var(--gosslan-text)]' : active ? 'font-medium text-[var(--gosslan-text)]' : 'text-[var(--gosslan-text)]'"
          :title="displayName"
        >
          <!-- 置顶标识（微信同款位置：名字左侧）。纯本地偏好，对方不可见。 -->
          <Icon
            v-if="conv.pinned"
            name="pin"
            class="mr-1 inline-block h-3 w-3 shrink-0 -rotate-45 align-[-1px]"
            :class="'text-[var(--gosslan-text-2)]'"
            aria-hidden="true"
          /><!-- 群公告标识：该群有当前生效的公告（用户 2026-09-17：会话列表上提醒一下） -->
          <Icon
            v-if="hasAnnouncement"
            name="megaphone"
            class="mr-1 inline-block h-3 w-3 shrink-0 align-[-1px]"
            :class="'text-[var(--gosslan-warning-ink)]'"
            :aria-label="t('conv.announceBadge')"
          />{{ displayName }}
        </span>
        <!-- 右半边这一簇 = 任务数 + 时间（原来两件事各自是 `justify-between` 的一个孩子，
             名字短时任务数会**漂到行中间**，看着像没归属 —— 2026-09-29 拿真图量出来的）。
             头像右上角那枚是**未读红点**，两枚叠在同一个挂点上会互相遮，而且颜色不同承担的
             意思不同（红=有消息没看，蓝=有活没干完）。
             §10「不要两个数字都长得一样」⇒ 数字前面带一枚 `ListChecks` 图标：未读是"圆里一个数"，
             任务是"图标 + 数"。数字本身仍走全应用唯一的 `UnreadBadge`（designGuards 禁手写副本，
             那 1.5px 光学补偿必须跟尺寸同生死），这里只加图标、不复制胶囊。
             `data-todo-chip` 是给运行时探针认这一族的稳定钩子（改形状会静默少判一枚 ⇒ 见
             `scripts/check-ui-runtime.mjs` 的 `todoShape`）。 -->
        <span class="flex shrink-0 items-center gap-2">
          <span
            v-if="openTasks > 0"
            data-todo-chip
            class="flex items-center gap-[3px]"
            :title="t('todo.openForMe', { n: openTasks })"
          >
            <Icon
              name="list-checks"
              class="h-3.5 w-3.5"
              :class="'text-[var(--gosslan-accent-ink)]'"
              aria-hidden="true"
            />
            <UnreadBadge :count="openTasks" tone="info" />
          </span>
          <span
            class="shrink-0 whitespace-nowrap text-caption"
            :class="'text-[var(--gosslan-text-2)]'"
          >
            {{ fmtConversationTime(conv.last_ts, t) }}
          </span>
        </span>
      </div>
      <div class="mt-px flex items-center justify-between gap-1.5">
        <span
          class="truncate text-fine leading-[17px]"
          :class="unread ? 'font-medium text-[var(--gosslan-text)]' : 'text-[var(--gosslan-text-2)]'"
          :title="conv.last_msg ? localizeLastMsg(conv.last_msg) : t('msg.noMessage')"
        >
          <span v-if="mentioned" class="font-medium" :class="'text-[var(--gosslan-danger-ink)]'">{{ t("msg.mentioned") }}</span
          ><HighlightText :text="conv.last_msg ? localizeLastMsg(conv.last_msg) : t('msg.noMessage')" emoji />
        </span>
      </div>
    </div>
    <!-- 微信式行间细分隔线：从文本列起（头像后缩进），最后一行不显（由容器裁边） -->
    <!-- 画板 divider 左缩进 66px = 头像 42 + 间距 10 + 行左内距 14，随上面三处一起变。 -->
    <div class="absolute bottom-0 left-[66px] right-0 h-px bg-[var(--gosslan-divider)]"></div>
    <!-- 删除入口**不再有悬停叉叉**（用户 2026-09-12 晚 #3：「选中框上的叉叉感觉很丑……
         取消叉叉，改为统一的右键删除操作」）：删除走本行的右键菜单（由父组件渲染），
         移动端用长按等价入口（见本组件 `onTouchStart`，满足 hover 兜底护栏）。
         顺带消除了"选中态要不要常显叉叉"这个历史难题。 -->
  </div>
</template>
