<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import BackArrow from "@/components/ui/BackArrow.vue";
import MessageAvatar from "@/components/message/MessageAvatar.vue";
import UnreadBadge from "@/components/UnreadBadge.vue";
import { computed } from "vue";
import LinkIcon from "@/components/ui/LinkIcon.vue";
import { linkIconName, type LinkIconName } from "@/utils/peerConnectionInfo";
import type { Conversation, LinkState } from "@/types";
import { t } from "@/i18n";
import Spinner from "@/components/ui/Spinner.vue";

const props = defineProps<{
  conv: Conversation | null;
  isGroup: boolean;
  /** 与自己的会话（会话 id = 本机 device_id）：没有对端，不显示共享目录入口。 */
  isSelf?: boolean;
  online: boolean;
  memberCount: number;
  /** 单聊对方的设备类型（"desktop" / "mobile"，空串 = 未知/不显示）。 */
  deviceType?: string;
  /**
   * 对方 Gosslan 的线格式版本比本机高（INV-P24 的"可解释状态"）。
   *
   * 判定**不在这里做**：结论由后端 `protocol::peer_protocol_is_newer` 算好随好友记录带下来。
   * 头部只放一个不抢戏的标记（说明在联系人详情里整句写），对方没报版本时一定是 false。
   */
  peerVersionNewer?: boolean;
  /** 会话当前链路（最近一条消息的链路 + 跳数）。单聊显示。 */
  linkState?: LinkState | null;
  /** 移动端：显示返回列表的箭头。 */
  showBack?: boolean;
  /**
   * 「外面还有多少条没看」= 未读总数（用户 2026-09-24：进聊天页后 TabBar 隐藏，
   * 返回箭头上要提示别的新消息）。
   *
   * 数字**不在头部算**：调用方传 `chat.totalUnread`，与底部 TabBar、桌面导航栏、
   * 托盘/Dock 角标共用同一份判据（`channelState.test.ts` 钉过这条）。
   */
  unreadTotal?: number;
  /** 群任务窗口正在打开（按钮 pending 反馈；桌面端开独立窗口时才可能为真）。 */
  tasksOpening?: boolean;
  /**
   * 这一群此刻正在搬历史（自动那一趟或手动点出来的同一趟都算）。
   *
   * 读数来自 store 的 `groupHistorySync`，**不在这里判**：头部自己再记一份"我点了"
   * 就会出现"自动那趟在跑、按钮却还亮着"。
   */
  historySyncing?: boolean;
  /** 「与我相关的未完成任务」数（蓝色徽标）。0 就不画；判定在 store 的 `openTodoByConv`。 */
  openTasks?: number;
  /**
   * 「从群里补齐历史」是否显示。只在**确有缺口**（同步失败/被停止，或正在补）时出现：
   * 老群与已经补全的群不该常驻一颗会全量重扫的按钮。读数由调用方从 store 现算。
   */
  showSyncHistory?: boolean;
}>();
const emit = defineEmits<{
  (e: "back"): void;
  (e: "open-profile"): void;
  (e: "open-members"): void;
  (e: "open-files"): void;
  (e: "open-tasks"): void;
  (e: "open-share"): void;
  (e: "sync-history"): void;
}>();

/** 机器人是单向通知，没有「共享目录」（用户 2026-11-17）。 */
const isBot = computed(() => props.conv?.id.startsWith("bot:") ?? false);
const unreadOutside = computed(() => props.unreadTotal ?? 0);
/** 蓝色徽标的数字。与会话列表那枚同源（`chat.openTodoByConv`），不在这再算一遍。 */
const openTasks = computed(() => props.openTasks ?? 0);
const backLabel = computed(() =>
  unreadOutside.value > 0
    ? t("chat.header.backUnread", { n: unreadOutside.value })
    : t("chat.header.back"),
);

/** 连接图标名走 `peerConnectionInfo` 的唯一判据（与好友列表/资料页同源）；文案仍用聊天头自己那套 key。 */
function linkIcon(path: string, hop: number): { icon: LinkIconName; label: string } {
  const icon = linkIconName({ link: path, hop });
  let label: string;
  if (hop > 0) label = t("chat.header.linkRelay", { n: hop });
  else if (path === "bluetooth") label = t("chat.header.linkBluetooth");
  else if (path === "relay") label = t("chat.header.linkRelayServer");
  else if (path === "routed") label = t("chat.header.linkRouted");
  else label = t("chat.header.linkLan");
  return { icon, label };
}
</script>

<template>
  <!-- 微信 4.0 头部：~56px 浅灰底，与消息区无缝衔接，无分割线；右侧 通话 / 更多 / 共享 -->
  <div
    class="flex shrink-0 items-center justify-between border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-chat)] px-4"
    :style="{ height: 'var(--gosslan-header-h)' }"
  >
    <div class="flex min-w-0 items-center gap-1.5">
      <button
        v-if="showBack"
        class="tap-safe relative -ml-2 mr-1 flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
        :title="backLabel"
        :aria-label="backLabel"
        @click="emit('back')"
      >
        <BackArrow />
        <!-- 徽标用全应用唯一的 `UnreadBadge`（designGuards 禁止再手写一份），
             挂点由调用方给 —— 组件自己的注释明令不要把定位写进去。 -->
        <UnreadBadge v-if="unreadOutside > 0" :count="unreadOutside" class="absolute -right-1.5 -top-1" />
      </button>
      <!-- 单聊标题栏头像：与消息行头像同源（`MessageAvatar`），点它进入对方资料页。
           群聊不显示——群没有单一"对方"，成员入口在右侧。 -->
      <button
        v-if="!isGroup && conv"
        type="button"
        class="tap-safe -ml-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-avatar-radius)] transition hover:opacity-85"
        :title="t('chat.header.openProfile', { name: conv.name })"
        :aria-label="t('chat.header.openProfile', { name: conv.name })"
        @click="emit('open-profile')"
      >
        <MessageAvatar :id="conv.id" :name="conv.name" :avatar="conv.avatar" size="28px" />
      </button>
      <span class="truncate text-heading font-medium leading-6 desktop:text-title" :title="conv?.name || t('chat.header.conversation')">{{ conv?.name || t("chat.header.conversation") }}<template v-if="isGroup && memberCount > 0"> ({{ memberCount }})</template></span>
      <span
        v-if="!isGroup && deviceType"
        class="inline-flex shrink-0 items-center text-[var(--gosslan-text-2)]"
        :title="deviceType === 'mobile' ? t('chat.header.deviceMobile') : t('chat.header.deviceDesktop')"
        :aria-label="deviceType === 'mobile' ? t('chat.header.deviceMobile') : t('chat.header.deviceDesktop')"
      >
        <Icon name="smartphone" v-if="deviceType === 'mobile'" class="h-4 w-4" />
        <Icon name="monitor" v-else class="h-4 w-4" />
      </span>
      <!-- 对方版本比本机新：头部只给一个标记（完整说明在联系人详情），
           真正看不懂的那条消息由 `UnsupportedKindBubble` 就地解释 —— 三处口径一致。 -->
      <span
        v-if="!isGroup && peerVersionNewer"
        class="inline-flex shrink-0 items-center text-[var(--gosslan-warning-ink)]"
        :title="t('peer.newerShort')"
        :aria-label="t('peer.newerShort')"
      >
        <Icon name="arrow-up-circle" class="h-4 w-4" />
      </span>
      <!-- 链路徽标只在**对方在线**时显示。
           用户 2026-09-12 反馈：「现在这个用户是离线的，但是聊天框后面居然有一个『桥接 1』
           的图标，这个是错误的。」根因：`conv_link` 是"最近一条消息走的路径"的**快照**，
           由发送侧乐观写入（无直连时记 hop=1），而对方离线后这个快照并不会自动消失 ⇒
           徽标把"历史路径"读成了"当前链路"。语义上它是**当前可达路径**，
           所以必须与 `online` 绑定（离线时路径不存在，什么都不该显示）。 -->
      <span
        v-if="!isGroup && online && linkState"
        class="inline-flex shrink-0 items-center gap-0.5 text-[var(--gosslan-text-2)]"
        :title="linkIcon(linkState.path, linkState.hop).label"
        :aria-label="linkIcon(linkState.path, linkState.hop).label"
      >
        <LinkIcon :name="linkIcon(linkState.path, linkState.hop).icon" class="h-4 w-4" />
        <span v-if="linkState.hop > 0" class="text-caption font-medium leading-none">{{ linkState.hop }}</span>
      </span>
    </div>
    <div class="flex shrink-0 items-center gap-0.5">
      <!-- 只保留有真实功能的入口；不放没有实现的功能按钮（音视频通话/更多已移除） -->
      <button
        v-if="isGroup"
        class="tap-safe flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
        :title="t('chat.header.members')" :aria-label="t('chat.header.members')"
        @click="emit('open-members')"
      >
        <Icon name="users" class="h-[18px] w-[18px]" />
      </button>
      <!-- 群文件：把该群共享过的文件汇总成一份清单（此前只能顺着聊天记录往回翻） -->
      <button
        v-if="isGroup"
        class="tap-safe flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
        :title="t('chat.header.files')" :aria-label="t('chat.header.files')"
        @click="emit('open-files')"
      >
        <Icon name="folder-open" class="h-[18px] w-[18px]" />
      </button>
      <!-- 群任务：桌面端开独立窗口（每群一个），移动端开应用内面板。任意成员都能看，
           能改什么由面板按权限决定。 -->
      <button
        v-if="isGroup"
        class="tap-safe relative flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
        :aria-busy="tasksOpening"
        :title="t('chat.header.tasks')"
        :aria-label="openTasks > 0 ? t('todo.openForMe', { n: openTasks }) : t('chat.header.tasks')"
        @click="emit('open-tasks')"
      >
        <!-- 正在开独立窗口时**换成转圈**，不是把图标调暗：`opacity-60` 在一个 18px 的图标上
             几乎看不出来，而用户等的是"这一扇窗什么时候出来"（用户 2026-09-24：
             "弹窗弹出很慢，我还以为没点了，点了好几下一会才弹出来"）。
             连点会被启动器的单飞/防抖吃掉，所以"看起来没反应"必须靠这里补上。 -->
        <Spinner v-if="tasksOpening" size-class="h-[18px] w-[18px]" decorative />
        <Icon name="list-checks" v-else class="h-[18px] w-[18px]" />
        <!-- 与我相关的未完成任务（蓝）。数字同时进 aria-label：只靠颜色区分"有活没干完"
             对读屏用户等于没有提醒。 -->
        <UnreadBadge v-if="openTasks > 0" :count="openTasks" tone="info" class="absolute -right-1.5 -top-1" />
      </button>
      <!-- 群历史补齐：任何成员都能点，语义是"再问群里最全的那个人要一趟"。
           刻意排在最后、并比其它入口暗一档（负责人 2026-10-16：「按钮可以不要太明显，但要有这个功能」），
           而它**不是**装饰：老成员手里只有几条老版本同步来的记录时，只有这一格能把缺的那几条补回来
           —— 自动那一趟只服务"本机第一次知道这个群"，那道闸是刻意的（升级后不许满屏开始拉）。
           自己已经最全的人点它 = 全量重扫一遍、每一行都认成重复 ⇒ 一条不动，这由
           `group_history_db_tests` 里那两条重放用例判。跑起来时图标换成转圈：
           搬运在后台，这里只负责"我按下之后它真的在动"。 -->
      <button
        v-if="isGroup && showSyncHistory"
        class="tap-safe flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] opacity-70 transition hover:bg-[var(--gosslan-hover)] hover:opacity-100"
        :disabled="historySyncing"
        :aria-busy="historySyncing"
        :title="t('chat.header.syncHistory')" :aria-label="t('chat.header.syncHistory')"
        @click="emit('sync-history')"
      >
        <Spinner v-if="historySyncing" size-class="h-[18px] w-[18px]" decorative />
        <Icon name="cloud-download" v-else class="h-[18px] w-[18px]" />
      </button>
      <!-- 群管理只有一个入口（用户 2026-09-29 需求汇总四："右上角入口、编辑按钮的弹窗内容
           重复，只保留一个清晰入口"）：以前这里有「成员」和「✏️ 改名」两枚按钮，而后者
           做的事就是**打开同一个弹窗**（`@rename` 在调用方写的是 `membersOpen = true`），
           而那个弹窗里本来就有改名输入框 + 保存按钮 ⇒ 同一件事两个入口、还多一枚图标。
           改名能力没有消失，只是不再在这里重复一次。 -->
      <button
        v-if="!isGroup && !isBot && !isSelf"
        class="tap-safe flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
        :title="t('chat.header.share')" :aria-label="t('chat.header.share')"
        @click="emit('open-share')"
      >
        <Icon name="folder-open" class="h-[18px] w-[18px]" />
      </button>
    </div>
  </div>
</template>
