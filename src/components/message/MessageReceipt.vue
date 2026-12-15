<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import { t } from "@/i18n";
import Spinner from "@/components/ui/Spinner.vue";
import { computed } from "vue";
import { useChatStore } from "@/stores/useChatStore";
import { useExclusivePopup } from "@/composables/useExclusivePopup";
import { PopoverContent, PopoverPortal, PopoverRoot, PopoverTrigger } from "reka-ui";
import type { SendState } from "@/composables/useMessageDisplay";
import type { GroupDeliverySummary } from "@/types";
import AvatarBox from "@/components/ui/AvatarBox.vue";
import { POPOVER_EDGE } from "@/utils/popoverBounds";

const props = defineProps<{
  state: SendState;
  title: string;
  /** 群聊：显示实际已读成员头像；单聊显示单个状态图标。 */
  isGroup?: boolean;
  /** 已读该消息的成员 ID（由父组件按消息时间计算）。 */
  readerIds?: string[];
  /** 消息唯一键：作为全局展开互斥的键。 */
  msgKey?: string | number;
  /**
   * 这一格**是否真的能把这条重新发出去**（决定图标是按钮还是静态指示）。
   *
   * 判据不在这里、也不在 `MessageItem` 里各自猜：唯一那份在 `utils/resendChannel`
   * （它按 kind × 是否群 × 本机还有没有附件 决定通道）。缺省 = `undefined` 一律**不可点**，
   * 因为"默认就能点"正是 10-22 审计 R-27/D-2 那格的成因：按钮对所有 kind 都渲染、
   * 而 `retrySend` 只对部分 kind 有出口 ⇒ 点了静默无反应 = 界面在撒谎。
   * 图标本身不删 —— 它是这条消息失败/被取消的唯一可见指示；只是不再假装可点。
   */
  retryable?: boolean;
  /**
   * 群消息的成员级投递摘要（**只来自后端台账**，`get_group_delivery_summaries`）。
   *
   * 为什么不能自己从 `readerIds` / 群成员数推：那份「已读」与「已收到」是两件事
   * （收到 ≠ 读过），而台账才是投递的事实。全送达的消息后端已即时清墓碑 ⇒ 这里是 null。
   */
  delivery?: GroupDeliverySummary | null;
  /**
   * 这一格现在能不能取消发送（2026-10-26 用户：「发送中的话，它也是可以取消的」）。
   *
   * 判据不在这里：唯一那份是 `utils/cancelSend::cancelSendChannelFor`，由 `MessageItem`
   * 算好后传进来（与右键菜单同一个出口、同一个 `doCancelSend`）。缺省 `undefined` = 不给按钮，
   * 理由与 `retryable` 同一条：一颗点了什么都不会发生的按钮，比不给按钮更糟。
   */
  canCancelSend?: boolean;
  /**
   * `sending` 已经停了足够久 ⇒ 它其实在**等对端上线**（离线队列最长留 7 天）。
   * 判据在 `utils/sendWaiting`，由 `MessageItem` 算好传进来；这里只负责换视觉：
   * 不再转圈（转圈＝"正在发"，而它并没有在发）。
   */
  waiting?: boolean;
  /** 超过 7 天仍在等：只换文案/图标颜色，不新增回执层（探针钉死 5 层）。 */
  longWaiting?: boolean;
}>();
const emit = defineEmits<{ (e: "retry"): void; (e: "cancel"): void }>();

/**
 * 「失败」「已取消」「部分送达后被取消」三格都可以长出这颗重发（负责人 2026-10-23：
 * 取消掉的也想再发一次；2026-10-25：群消息部分送达后也要能按成员补发），
 * 但都必须先有真通道。其余状态（sending/sent/delivered/read）本来就没有重试可言。
 */
const canRetry = computed(
  () =>
    (props.state === "failed" ||
      props.state === "cancelled" ||
      props.state === "partial_cancelled") &&
    props.retryable === true,
);

/**
 * 「出现动画」只在这条消息**第一次带着状态图标出现**时播一次 —— 新发出的消息此刻就是
 * `sending`。历史消息（sent/delivered/read）随虚拟列表滚进视野时按同一份 DOM 重挂，
 * 若也弹一次，滑动列表就会一路闪；所以这里**在挂载时快照**，之后状态怎么变都不重启
 * （CSS 动画只随节点插入触发，改 `state` 不会重播）。
 */
const appear = props.state === "sending";

const chat = useChatStore();
const readerIds = computed(() => props.readerIds ?? []);
const visibleReaders = computed(() => readerIds.value.slice(0, 3));
const extraReaders = computed(() => readerIds.value.slice(3));

/**
 * 群消息的「谁收到」摘要 —— 计数原文来自台账，这里只做**呈现**（不重算、不推断）。
 *
 * 优先级是语义：还有人没收到（pending）就是说进度；都收尾了才说失败/取消。
 * 全部送达时后端已经把墓碑清掉 ⇒ `delivery` 为 null，这一格什么都不显示
 * （正常消息旁边不该永远挂一串「5/5」）。
 */
const deliveryTotal = computed(() => {
  const d = props.delivery;
  return d ? d.delivered + d.pending + d.cancelled + d.failed : 0;
});
const deliveryText = computed(() => {
  const d = props.delivery;
  if (!d || deliveryTotal.value === 0) return "";
  if (d.pending > 0) return t("msg.delivery.pending", { delivered: d.delivered, total: deliveryTotal.value });
  if (d.failed > 0) return t("msg.delivery.failed", { failed: d.failed });
  if (d.cancelled > 0) {
    return d.delivered > 0
      ? t("msg.delivery.cancelled", { delivered: d.delivered, cancelled: d.cancelled })
      : t("msg.delivery.allCancelled", { cancelled: d.cancelled });
  }
  // 只剩 delivered 行：这不是"正常全部送达"（那台账已被清空），而是
  // 「已取消/已判失败，但对方后来其实收到了」——那条迟到 Ack 留下的证据必须看得见。
  if (d.delivered > 0) return t("msg.delivery.deliveredOnly", { delivered: d.delivered });
  return "";
});
const deliveryTitle = computed(() => {
  const d = props.delivery;
  if (!d) return "";
  return t("msg.delivery.detail", {
    delivered: d.delivered,
    pending: d.pending,
    cancelled: d.cancelled,
    failed: d.failed,
  });
});

/**
 * 「已读成员」弹层：接入全局浮层互斥（同一时刻只允许一个弹层展开）。
 * 点另一条消息的已读头像会自动收起上一条，虚拟列表回收行时也不会残留；
 * 与右键菜单/表情面板同属一套机制，互相之间也会自动收起。
 * 模板里用到 `readersOpen`，故解构出来（模板不会自动解包嵌套在对象里的 ref）。
 */
const {
  isActive: readersOpen,
  claim: claimReaders,
  release: releaseReaders,
} = useExclusivePopup(`readers:${props.msgKey ?? ""}`);

/**
 * Reka Popover 的受控开关：定位/翻转/外点/Esc 由 floating-ui + DismissableLayer 接管。
 * `readersOpen` 仍是全局浮层互斥的唯一状态 —— 别的浮层抢占时它变 false，Popover 随之收起。
 */
function onReadersOpenChange(open: boolean) {
  if (open) claimReaders();
  else releaseReaders();
}

function readerName(id: string) {
  return chat.nicknameOf(id);
}
/**
 * 那颗"重发"键的悬浮文案 = **原因 + 动作**（`title` 传进来的是结局与原因，见
 * `useMessageDisplay` 的 `receiptTitle` 与 DB 的 `messages.fail_code`）。
 *
 * 为什么两样分开写：`aria-label` 是这颗粒的**名字**（读屏用户按到它时要知道"这会干什么"，
 * 而"对方已不在好友列表"不是动作，把它放进名字里等于让读屏用户在一堆不同长句里找按钮）；
 * `title` 是**补充说明**，正好放原因。此前失败那一格的 tooltip 只有「重新发送」，
 * 库里明明记着为什么失败却没处说 —— 而"能重发的失败"恰恰是最常见的那一档。
 */
const retryTitle = computed(() =>
  props.title ? `${props.title} · ${t("msg.resend")}` : t("msg.resend"),
);
function readerAvatar(id: string): string | null {
  const friend = chat.friends.find((item) => item.device_id === id);
  if (friend?.avatar) return friend.avatar;
  return chat.peers.find((item) => item.device_id === id)?.avatar ?? null;
}
</script>

<template>
  <!-- 群聊：状态指示（失败/取消/部分送达/未知） + 已读成员头像 + 展开完整列表 -->
  <div v-if="isGroup" class="relative flex shrink-0 items-center gap-1 pb-1.5">
    <!-- 成员级投递摘要（台账口径）：还有人没收到时说进度；失败/取消说结论。
         全部送达时后端已清墓碑 ⇒ 这里为空，正常消息旁边不挂常驻数字。 -->
    <span
      v-if="deliveryText"
      data-delivery
      class="whitespace-nowrap text-caption leading-none tabular-nums text-[var(--gosslan-text-2)]"
      :title="deliveryTitle"
    >{{ deliveryText }}</span>
    <!-- 群消息没有 1:1 那套单勾/双勾，但失败、取消、部分送达、未知都是真实状态，
         此前这一格**什么都不显示**（只渲染已读头像）⇒ 群里的失败消息看起来像已发出。
         2026-10-25 用户口径：失败/停止用**红色圆形感叹号**（AlertCircle），一眼就是
         "没发出去、已经停了"；不会自动重试，只有点这一下才会重新发送。 -->
    <button
      v-if="(state === 'failed' || state === 'cancelled' || state === 'partial_cancelled') && canRetry"
      class="tap-safe tap-safe-lg flex h-5 w-5 items-center justify-center rounded-[var(--gosslan-radius-xs)] transition hover:bg-[var(--gosslan-hover)]"
      :class="state === 'partial_cancelled' ? 'text-[var(--gosslan-warning-ink)]' : 'text-[var(--gosslan-danger-ink)]'"
      :title="retryTitle" :aria-label="t('msg.resend')"
      @click="emit('retry')"
    >
      <Icon name="alert-circle" class="h-4 w-4" stroke-width="2.5" />
    </button>
    <span
      v-else-if="state === 'failed'"
      class="flex h-5 w-5 items-center justify-center text-[var(--gosslan-danger-ink)]"
      role="img" :title="title" :aria-label="title"
    >
      <Icon name="alert-circle" class="h-4 w-4" stroke-width="2.5" />
    </span>
    <span
      v-else-if="state === 'partial_cancelled'"
      class="flex h-5 w-5 items-center justify-center text-[var(--gosslan-warning-ink)]"
      role="img" :title="title" :aria-label="title"
    >
      <Icon name="alert-circle" class="h-4 w-4" stroke-width="2.5" />
    </span>
    <span
      v-else-if="state === 'cancelled'"
      class="flex h-5 w-5 items-center justify-center text-[var(--gosslan-danger-ink)]"
      role="img" :title="title" :aria-label="title"
    >
      <Icon name="alert-circle" class="h-4 w-4" stroke-width="2.5" />
    </span>
    <span
      v-else-if="state === 'unknown'"
      class="flex h-5 w-5 items-center justify-center text-[var(--gosslan-text-2)]"
      role="img" :title="title" :aria-label="title"
    >
      <Icon name="help-circle" class="h-4 w-4" stroke-width="2.5" />
    </span>
    <PopoverRoot v-if="readerIds.length > 0" :open="readersOpen" @update:open="onReadersOpenChange">
      <PopoverTrigger as-child>
        <button
          class="tap-safe -space-x-1 flex items-center rounded-full p-0.5 transition hover:bg-[var(--gosslan-hover)]"
          :title="t('msg.readBy', { n: readerIds.length })"
          :aria-label="t('msg.readByView', { n: readerIds.length })"
        >
          <AvatarBox
            v-for="id in visibleReaders"
            :key="id"
            class="h-4 w-4 border border-[var(--gosslan-panel)] text-caption"
            round="full"
            :id="id"
            :src="readerAvatar(id)"
          />
          <span
            v-if="extraReaders.length > 0"
            class="ml-1 rounded-full bg-[var(--gosslan-hover)] px-1 text-caption text-[var(--gosslan-text-2)]"
          >
            +{{ extraReaders.length }}
          </span>
        </button>
      </PopoverTrigger>
      <PopoverPortal>
        <PopoverContent
          side="bottom"
          align="end"
          :side-offset="6"
          :collision-padding="POPOVER_EDGE"
          hide-when-detached
          class="gosslan-popover-in z-[80] border-0 bg-transparent p-0 shadow-none"
        >
          <div
            data-readers-popover
            class="gosslan-pop-clamp surface-float rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] p-1.5 text-meta shadow-[var(--gosslan-surface-float-shadow)]"
          >
            <div class="px-2 py-1 text-[var(--gosslan-text-2)]">{{ t("msg.readMembers", { n: readerIds.length }) }}</div>
            <div
              v-for="id in readerIds"
              :key="id"
              class="flex items-center gap-2 rounded-[var(--gosslan-radius-xs)] px-2 py-1 hover:bg-[var(--gosslan-hover)]"
            >
              <AvatarBox
                class="h-5 w-5 text-caption"
                round="full"
                :id="id"
                :src="readerAvatar(id)"
              />
              <span class="max-w-28 truncate" :title="readerName(id)">{{ readerName(id) }}</span>
            </div>
          </div>
        </PopoverContent>
      </PopoverPortal>
    </PopoverRoot>
  </div>
  <!-- 单聊：回执图标固定在气泡左侧（视觉上贴近对话人头像方向）。
       ♿ 回执是**纯图标**状态（转圈/空心圆/绿勾/红叉），读屏下原本什么也读不到 ——
       发送中 / 已送达 / 已读 是聊天最核心的状态，必须给可访问名。
       ⚠️ `role="img"` 只能加在**只包静态图标**的元素上：ARIA 的 `img` 会应用
       *Children Presentational*，把后代的角色/名字/动作**从无障碍树里抹掉**。
       此前它套在含「重发」按钮的外层 ⇒ 读屏用户**点不到重发**（失败消息无法重发）。
       现在：按钮是兄弟节点，`role="img"` 只包状态图标。 -->
  <!-- 单聊回执图标：借鉴 Telegram 的状态视觉语言
       （单勾=已发到链路、双勾=对方已收到、双勾变主题色=对方已读）。
       ♿ 回执是纯图标状态，aria-label 提供语义。 -->
  <span v-else class="flex shrink-0 items-center pb-1.5">
    <!-- 失败：红色圆形感叹号（用户 2026-10-25：比红叉更像"这条没发出去并且已经停了"）。
         语义不变：不会自动重试，只有主动点这一下才会重新发送；不操作就永远停在失败态。 -->
    <button
      v-if="state === 'failed' && canRetry"
      class="tap-safe tap-safe-lg flex h-5 w-5 items-center justify-center rounded-[var(--gosslan-radius-xs)] text-[var(--gosslan-danger-ink)] transition hover:bg-[var(--gosslan-danger-soft)]"
      :title="retryTitle" :aria-label="t('msg.resend')"
      @click="emit('retry')"
    >
      <Icon name="alert-circle" class="h-4 w-4" stroke-width="2.5" />
    </button>
    <!-- 没有真通道的失败：同一颗红色感叹号退化成**纯指示**，读屏仍能报出"发送失败"。 -->
    <span
      v-else-if="state === 'failed'"
      class="flex h-5 w-5 items-center justify-center text-[var(--gosslan-danger-ink)]"
      role="img"
      :title="title"
      :aria-label="title"
    >
      <Icon name="alert-circle" class="h-4 w-4" stroke-width="2.5" />
    </span>
    <!-- 已取消：自己按下的取消也是"停在这里"的状态，按同一套视觉给红色感叹号；
         能算出真通道时同样可以再发一次（判据在 `utils/resendChannel`）。 -->
    <button
      v-else-if="canRetry"
      class="tap-safe tap-safe-lg flex h-5 w-5 items-center justify-center rounded-[var(--gosslan-radius-xs)] transition hover:bg-[var(--gosslan-hover)]"
      :class="state === 'partial_cancelled' ? 'text-[var(--gosslan-warning-ink)]' : 'text-[var(--gosslan-danger-ink)]'"
      :title="retryTitle" :aria-label="t('msg.resend')"
      @click="emit('retry')"
    >
      <Icon name="alert-circle" class="h-4 w-4" stroke-width="2.5" />
    </button>
    <span
      v-else-if="state === 'cancelled'"
      class="flex h-5 w-5 items-center justify-center text-[var(--gosslan-danger-ink)]"
      role="img"
      :title="title"
      :aria-label="title"
    >
      <Icon name="alert-circle" class="h-4 w-4" stroke-width="2.5" />
    </span>
    <span
      v-else-if="state === 'partial_cancelled'"
      class="flex h-5 w-5 items-center justify-center text-[var(--gosslan-warning-ink)]"
      role="img"
      :title="title"
      :aria-label="title"
    >
      <Icon name="alert-circle" class="h-4 w-4" stroke-width="2.5" />
    </span>
    <!-- 状态未知：兜底可见性。以前这份映射不认识的取值会走 default 空串 ⇒ 图标位全空，
         读屏也读不到；用户只能猜"是不是发出去了"。 -->
    <span
      v-else-if="state === 'unknown'"
      class="flex h-5 w-5 items-center justify-center text-[var(--gosslan-text-2)]"
      role="img"
      :title="title"
      :aria-label="title"
    >
      <Icon name="help-circle" class="h-4 w-4" stroke-width="2.5" />
    </span>
    <!-- 四种收发状态（发送中 / 等对端上线 / 已送达 / 已读）**常驻叠在同一个固定尺寸占位里**，
         切换只做透明度交叉淡入 —— 不重建节点、不改 key、不重播缩放。
         ⚠️ 此前这里是 `<Transition name="receipt-swap" mode="out-in"> + :key="state"`：
         每次状态变化先把旧节点摘掉（占位宽度塌成 0 ⇒ 气泡左右跳），再挂新节点并重播
         `scale(0.55)` 的进场动画 ⇒ 用户看到的"缩一下再弹回来"。
         缩放只留给**第一次出现**（`appear`，随组件挂载触发一次；状态变化不会重启它）。 -->
    <span
      v-else
      data-receipt
      class="receipt-slot relative flex h-4 w-4 shrink-0 items-center justify-center"
      :class="{ 'receipt-slot-appear': appear }"
      role="img" :title="title" :aria-label="title"
    >
      <!-- sending：单勾右下角叠一个小 spinner —— 表达"已经在发但还没到位"。
           TG 用的是纯 spinner，但纯 spinner 在气泡上很不显眼（小 + 灰）；
           加一个勾让用户一眼就知道这不是空状态。 -->
      <!-- 等对端上线：**静态**时钟，不转圈。转圈是"正在发"的语言，而这条此刻
           谁也没在发 —— 它在离线队列里等（日志里的 peer_offline(hold_7d)）。
           仍然保留勾：内容本身是完整的，只是还没送出去。 -->
      <span
        class="receipt-layer" :data-active="state === 'sending' && !!waiting"
        data-receipt-state="sending-waiting"
        aria-hidden="true"
      >
        <span class="relative flex items-center">
          <Icon name="check" class="h-3.5 w-3.5 text-[var(--gosslan-text-2)]" />
          <Icon
            name="clock3"
            class="absolute -right-1 -bottom-0.5 h-2.5 w-2.5"
            :class="longWaiting ? 'text-[var(--gosslan-warning)]' : 'text-[var(--gosslan-text-2)]'"
          />
        </span>
      </span>
      <span
        class="receipt-layer" :data-active="state === 'sending' && !waiting"
        data-receipt-state="sending" aria-hidden="true"
      >
        <span class="relative flex items-center">
          <Icon name="check" class="h-3.5 w-3.5 text-[var(--gosslan-text-2)]" />
          <Spinner class="absolute -right-1 -bottom-0.5 text-[var(--gosslan-text-2)]" size-class="h-2.5 w-2.5" decorative />
        </span>
      </span>
      <!-- sent：单勾（灰色）—— 已经发出但还没到对方设备。我们 P2P 链路下 sent 到 delivered
           之间几乎没有停留（写出去 = 对方收到），所以这状态通常一闪而过。 -->
      <span
        class="receipt-layer" :data-active="state === 'sent'"
        data-receipt-state="sent" aria-hidden="true"
      >
        <Icon name="check" class="h-3.5 w-3.5 text-[var(--gosslan-text-2)]" />
      </span>
      <!-- delivered：双勾灰色（较轻描边 1.75）—— 对方设备已收到但还没打开看。 -->
      <span
        class="receipt-layer" :data-active="state === 'delivered'"
        data-receipt-state="delivered" aria-hidden="true"
      >
        <Icon name="check-check" class="h-4 w-4 text-[var(--gosslan-text-2)]" stroke-width="1.75" />
      </span>
      <!-- read：已读专用档 --gosslan-receipt-read（有彩跟主题色更饱和；灰/近灰回退系统蓝）
           + 加粗双勾 + 右上角 3px 圆点，不只靠颜色（灰度/色弱下也能与送达区分）。
           不用 success：绿色在深色模式下容易跟"在线"状态混淆。 -->
      <span
        class="receipt-layer" :data-active="state === 'read'"
        data-receipt-state="read" aria-hidden="true"
      >
        <Icon name="check-check" class="h-4 w-4 text-[var(--gosslan-receipt-read)]" stroke-width="2.4" />
        <span
          class="absolute right-0 top-0 h-[3px] w-[3px] rounded-full bg-[var(--gosslan-receipt-read)]"
          aria-hidden="true"
        ></span>
      </span>
    </span>
    <!-- 发送中的取消键。⚠️ 必须是上面那个 `role="img"` 图标的**兄弟节点**，不能塞进它内部：
         ARIA 的 img 会应用 Children Presentational，把后代的角色/动作整棵抹掉 ——
         这颗键当年就是这么让读屏用户按不到「重发」的（见本文件上面那段无障碍注释）。
         取消口此前只在右键/长按菜单里，用户看不见"这条还拦得下来"。 -->
    <button
      v-if="state === 'sending' && canCancelSend"
      class="tap-safe tap-safe-lg ml-1 flex h-5 w-5 items-center justify-center rounded-[var(--gosslan-radius-xs)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
      :title="t('msg.cancelSend')" :aria-label="t('msg.cancelSend')"
      data-cancel-send
      @click="emit('cancel')"
    >
      <Icon name="x" class="h-3.5 w-3.5" stroke-width="2.5" />
    </button>
  </span>
</template>
