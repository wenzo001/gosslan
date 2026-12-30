<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import { t } from "@/i18n";
import { clampMessageIndex, messageNavForKey, moveMessageIndex } from "@/utils/messageFocus";
import Spinner from "@/components/ui/Spinner.vue";
import { safeStorageBackend } from "../utils/safeStorage.ts";
import { computed, nextTick, onBeforeUnmount, onMounted, onScopeDispose, ref, watch } from "vue";
import { addNewMessageNotice, clearNewMessageNotice, getNewMessageNotice } from "@/utils/newMessageNotice";
import { progressAdvanced, progressHasStalled } from "@/utils/transferProgressWatch";
import {
  rememberScrollPosition,
  savedScrollPosition,
  shouldRestoreScroll,
  type SavedScroll,
} from "@/utils/scrollRestore";
import { useRouter } from "vue-router";
import { pushRoute } from "@/router/navigation";
import { useQueryClient } from "@tanstack/vue-query";
import { useBotsQuery } from "@/composables/useBotsQuery";
import { invalidateBots } from "@/utils/botsQuery";
import { useEventListener } from "@vueuse/core";
import { api } from "@/api";
import { isMac } from "@/utils/platform";
import { dropPointToCss } from "@/utils/dropPoint";
import { useAppStore } from "@/stores/useAppStore";
import StateBlock from "@/components/ui/StateBlock.vue";
import { useChatStore } from "@/stores/useChatStore";
import { useOpenProfile } from "@/composables/useOpenProfile";
import { sharedPreviewColumns, sharedPreviewWidth, sharedPreviewFont } from "@/composables/usePreviewColumns";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { createInitScope } from "@/utils/initScope";
import { onOpenTask, takePendingOpenTask } from "@/utils/appActions";
import MessageItem from "@/components/MessageItem.vue";
import BotDetailModal from "@/components/BotDetailModal.vue";
import VirtualList from "@/components/VirtualList.vue";
import ErrorBoundary from "@/components/ui/ErrorBoundary.vue";
import GroupMemberPanel from "@/components/GroupMemberPanel.vue";
import GroupFilesPanel from "@/components/GroupFilesPanel.vue";
import GroupTasksPanel from "@/components/GroupTasksPanel.vue";
import BaseModal from "@/components/BaseModal.vue";
import ConfirmDialog from "@/components/ui/ConfirmDialog.vue";
import DropSendConfirm from "@/components/chat/DropSendConfirm.vue";
import { useDropSend } from "@/composables/useDropSend";
import ChatHeader from "@/components/chat/ChatHeader.vue";
import BackToLatestButton from "@/components/chat/BackToLatestButton.vue";
import MessageComposer from "@/components/chat/MessageComposer.vue";
import ForwardModal from "@/components/message/ForwardModal.vue";
import MergeCardModal from "@/components/message/MergeCardModal.vue";
import { useImagePreviewStore } from "@/stores/useImagePreview";
import { estimateMessageHeight } from "@/utils/messageHeight";
import { computeEnteringId, ENTER_ANIM_MS } from "@/utils/messageEnter";
import { launchAuxWindow, isWindowOpening } from "@/composables/useWindowLauncher";
import { useMentionContext } from "@/composables/useMentionContext";
import { fileToDataUrl } from "@/utils/imageBytes";
import { isStickerMeta, parseFileMeta } from "@/utils/fileMeta";
import { MAX_MERGE_ITEMS, buildMergePayload } from "@/utils/mergeCard";
// 消息行的空列表 prop 必须是共享常量，见 utils/emptyList.ts（量具一 ?row= 三档现量）
import { EMPTY_REACTION_CHIPS, EMPTY_STRING_LIST } from "@/utils/emptyList";
import { foldReactions, hasMyReaction, type ReactionChip } from "@/utils/reactions";
import { foldReminders, type ReminderState } from "@/utils/reminders";
import { foldPinned, isPinned } from "@/utils/pins";
import { foldTodos, parseTodo, todoLiveMap, todoTombstoneIds } from "@/utils/todos";
import { groupSide, isRenderedInTimeline, isTransferKind } from "@/utils/messageKinds";
import {
  forwardSourceConflict,
  reconcileForwardSend,
  runMergedForward,
  runPerMessageForward,
  type ReconcileVerdict,
  type SendAttempt,
  type SendProbe,
} from "@/utils/forwardGuard";
import { recallTargetOf } from "@/utils/recall";
import { shouldShowTimeDivider } from "@/utils/previewMetrics";
import { activePopupKey } from "@/utils/popupRegistry";
import { previewText } from "@/utils/messages";
import { botNameFromMarker } from "@/utils/botMarker";
import { reconcileRenderedMessages } from "@/utils/renderedMessages";
import DangerBtn from "@/components/ui/DangerBtn.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
import {
  isAnnounceDismissed,
  readAnnounceSeen,
  withAnnounceDismissed,
  writeAnnounceSeen,
  type AnnounceSeenMap,
} from "@/utils/announcementDismiss";
import type { BotView, GroupHistoryStatus, LinkState, MessageRecord, MsgKind, TodoFocusRequest } from "@/types";

const emit = defineEmits<{ (e: "open-share"): void }>();

const app = useAppStore();
const router = useRouter();

/** 返回：先退一层路由（回到进入来源），深链进来的才回落到会话列表。 */
function onBackToList() {
  app.setMobileView("list");
  const state = window.history.state as { back?: string | null } | null;
  if (state?.back) router.back();
  else void pushRoute(router, { name: "chats" });
}
const chat = useChatStore();

const listRef = ref<InstanceType<typeof VirtualList> | null>(null);

/**
 * 每会话阅读位置（**消息锚点 + 行内偏移**，不是纯像素）。只服务"离开再回来"：
 * 切 tab（ChatWindow 卸载）、切会话、从设置/资料覆盖层返回。不写进 store ——
 * 它是纯视图状态，重启后位置没有意义。
 *
 * ⚠️ 2026-10-26 用户实测"回去不是当时离开的位置"：动态高度列表按估算布局，
 * 只存 scrollTop 会落到另一条消息（实测 m-scroll-5 → m-scroll-9）。
 * 现在保存上沿消息的 `anchorKey`/`anchorOffset`，恢复按消息身份 + DOM 校正；
 * `top` 只作锚点不在已加载范围时的兜底。缓存上限 50 个会话。
 *
 * ⚠️ 2026-10-25：表必须放在**模块级**（`utils/scrollRestore`），不能长在这个组件的
 * `<script setup>` 里。点对方资料会把 ChatWindow 卸载，组件内的 Map 随实例一起消失
 * ⇒ 返回时查不到任何位置，只能贴底。
 *
 * 用户 2026-10-23 补的三条口径（缺一条都会变成"回来位置不对"）：
 * ① **必须在离开后 3 分钟内回来**才恢复原位；超过就贴底 —— 隔了很久回来还停在一屏旧内容上，
 *    用户还得自己往下滑。3 分钟是拍板值（点进资料/成员页看一眼再回来 10 秒级，够兜住
 *    "顺手回了别的消息又切回来"）；
 * ② **来新消息（未读跳转）就贴底**，位置让给未读；
 * ③ 离开时**本来就在底部** ⇒ 回来也贴底（哪怕只离开 1 秒）：底部是"看最新"的意图，
 *    不是某个像素位置。
 */
const restoreScroll = ref<SavedScroll | null>(null);
/** 恢复流程防重入：补历史会改 messages，watcher 会再次调进来。 */
let restoringScroll = false;

/** 与 VirtualList.keyOf 同一口径：持久本地 id 优先，绝不回退排序下标。 */
function messageKey(m: MessageRecord): string {
  return String(m.local_id ?? m.msg_id ?? m.id ?? "");
}

function saveScrollPosition(convId: string | null | undefined) {
  if (!convId) return;
  const anchor = listRef.value?.getAnchor();
  rememberScrollPosition(convId, {
    top: listRef.value?.getScrollTop() ?? 0,
    at: Date.now(),
    atBottom: nearBottom.value,
    anchorKey: anchor?.key,
    anchorOffset: anchor?.offset,
  });
}
function restoreScrollFor(convId: string | null | undefined) {
  const saved = convId ? savedScrollPosition(convId) : undefined;
  // 有未读跳转时以未读为准（未读是用户最需要看到的位置）。
  const unreadWins = !!chat.unreadJump && chat.unreadJump.convId === convId;
  // 三条口径（过期 / 未读 / 离开时在底部）都在 `utils/scrollRestore` 里，那份带单测。
  restoreScroll.value = shouldRestoreScroll(saved, Date.now(), unreadWins)
    ? (saved ?? null)
    : null;
}

/**
 * 落回离开时那一屏：**消息 key + 行内偏移**，不是 scrollTop。
 *
 * 为什么不能只 `scrollToOffset(top)`：动态高度列表在刚切换/重挂载时按估算布局，
 * 同一个像素会落到另一条消息（实测 m-scroll-5 → m-scroll-9）。锚点恢复后由
 * VirtualList 对真实 DOM 再做 100ms×25 的校正；锚点不在已加载范围时先补历史，
 * 补不到才退回像素兜底。
 */
async function applyRestoredScroll() {
  const saved = restoreScroll.value;
  if (!saved || restoringScroll) return;
  restoringScroll = true;
  const convId = chat.activeConv;
  let applied = false;
  try {
    await nextTick();
    await nextTick();
    if (!convId || chat.activeConv !== convId) return;
    // 子组件还没挂上时**不能把请求扔掉**：旧实现 `listRef.value?.` 空跑后清空，
    // 重挂载首帧就再也恢复不了（表现正是"回来位置不对"）。保留请求，onMounted 再补一次。
    if (!listRef.value) return;
    // 会话缓存被淘汰 / 只重载了最新一页时，锚点可能不在 list 里；逐页补到找到为止。
    // 上限与 locate 同档；store 自己还有 MAX_PAGES 闸门。
    let guard = 0;
    while (
      saved.anchorKey &&
      guard < 5 &&
      messages.value.length > 0 &&
      !messages.value.some((m) => messageKey(m) === saved.anchorKey)
    ) {
      const before = messages.value.length;
      try {
        await chat.loadMoreMessages(convId);
      } catch {
        break;
      }
      if (messages.value.length === before) break;
      guard += 1;
      await nextTick();
    }
    if (chat.activeConv !== convId) return;
    const anchored =
      !!saved.anchorKey &&
      listRef.value.scrollToAnchor(saved.anchorKey, saved.anchorOffset ?? 0, saved.top) === true;
    if (!anchored) listRef.value.scrollToOffset(saved.top);
    listRef.value.setPinned(false);
    applied = true;
  } finally {
    restoringScroll = false;
    if (applied) restoreScroll.value = null;
  }
}

// 子组件挂载完成后再兜一次：切 tab/资料页返回时，数据可能先于 VirtualList 就绪。
onMounted(() => {
  if (restoreScroll.value) void applyRestoredScroll();
});
onBeforeUnmount(() => saveScrollPosition(chat.activeConv));

const conv = computed(() => chat.activeConversation);
const isGroup = computed(() => chat.activeConv?.startsWith("group:") ?? false);
/** 机器人会话是单向通知：用户不能在聊天里回消息 ⇒ 整块输入框不渲染。 */
const isBotChat = computed(() => chat.activeConv?.startsWith("bot:") ?? false);
/** 自聊：会话 id 就是本机 device_id（后端 `send_message` 自聊分流写入 `conv_id = me`）。 */
const isSelfChat = computed(() => chat.activeConv === app.device?.device_id);
/**
 * 时间线上要渲染的消息。
 *
 * ⚠️ **静默类必须在这里被滤掉** —— 这是 `KindClass::Silent`（「不进时间线」）
 * 契约**唯一真正的落地点**。漏掉它的后果是：回一次表情、置顶、撤回，时间线上就多一条
 * `{"target":"...","emoji":"[赞]","add":true}` 的裸 JSON 气泡，而且与正确的聚合视图
 * （气泡下方的 chip / 顶部置顶条）**同时出现**。
 *
 * 后端已经按同一张表分支（不计未读、不进预览），这里补齐渲染侧。
 * `card`（公告 / 投票）一并过滤 —— 公告已有独立的常驻横幅，再进时间线会重复。
 *
 * **例外：`todo`**（2026-09-17 用户要求）—— 任务消息本属 Card，但要在时间线上以
 * 卡片形式展示（不再落到"未知 kind 兜底"里显示原始 JSON）。它进时间线、计未读、弹通知
 * （Card 口径），且卡片里有「查看任务」直接开面板，不会与面板重复。
 */
const EMPTY_MESSAGES: MessageRecord[] = [];
/** 稳定派生列表：Ack 只改目标行，总数组与未变化行引用保持稳定。 */
const messages = ref<MessageRecord[]>([]);
/**
 * 消息列表的键盘可达（Apple HIG：桌面全键盘可操作）。
 *
 * 入口是消息区容器（Tab 到达）：拿到焦点先把焦点落到最新一条；
 * ↑↓/Home/End 在消息间移动（roving；DOM 里只有被程序化聚焦的那条列 tabindex=-1），
 * Shift+F10 / 菜单键 → 浏览器原生 contextmenu 冒泡到 `[data-msg-col]` 的现有处理器，
 * 引用/转发/收藏/撤回等菜单不用另写一套。Esc：从某条消息退回消息区（保留可见的列表焦点框）。
 */
const msgRegionRef = ref<HTMLElement | null>(null);
const keyboardMsgId = ref<string | null>(null);
let suppressRegionAutoFocus = false;
function messageIndexOf(msgId: string | null): number | null {
  if (!msgId) return null;
  const i = messages.value.findIndex((m) => m.msg_id === msgId);
  return i < 0 ? null : i;
}
function focusMessageAt(index: number) {
  const clamped = clampMessageIndex(index, messages.value.length);
  if (clamped === null) return;
  const target = messages.value[clamped];
  keyboardMsgId.value = target.msg_id;
  void listRef.value?.scrollToIndex?.(clamped, "bottom");
  const findRow = () =>
    Array.from(
      msgRegionRef.value?.querySelectorAll<HTMLElement>(
        "[data-msg-id], [data-msg-tip-id]",
      ) ?? [],
    ).find(
      (el) => el.dataset.msgId === target.msg_id || el.dataset.msgTipId === target.msg_id,
    ) ?? null;
  const attempt = (tries: number) => {
    const el = findRow();
    if (el) {
      el.focus({ preventScroll: true });
      return;
    }
    if (tries > 0) requestAnimationFrame(() => attempt(tries - 1));
  };
  void nextTick(() => attempt(12));
}
function onMessagesRegionFocus() {
  if (suppressRegionAutoFocus) {
    suppressRegionAutoFocus = false;
    return;
  }
  focusMessageAt(messages.value.length - 1);
}
/** 鼠标点击消息区间空白处会让容器获得焦点；不能因此把阅读位置跳回最新消息。 */
function onMessagesRegionPointerDown() {
  suppressRegionAutoFocus = true;
  window.setTimeout(() => {
    suppressRegionAutoFocus = false;
  }, 0);
}
function onMessagesKeydown(e: KeyboardEvent) {
  if (e.defaultPrevented || e.isComposing || e.altKey || e.metaKey || e.ctrlKey) return;
  if (e.key === "Escape") {
    const active = document.activeElement as HTMLElement | null;
    if (active && (active.dataset.msgId || active.dataset.msgTipId)) {
      suppressRegionAutoFocus = true;
      msgRegionRef.value?.focus();
      e.preventDefault();
    }
    return;
  }
  const nav = messageNavForKey(e.key);
  if (!nav) return;
  if (messages.value.length === 0) return;
  e.preventDefault();
  const current = messageIndexOf(keyboardMsgId.value);
  const next = moveMessageIndex(current, nav, messages.value.length);
  if (next !== null) focusMessageAt(next);
}
watch(
  () => chat.activeConv,
  () => {
    keyboardMsgId.value = null;
    suppressRegionAutoFocus = false;
  },
);
watch(
  () =>
    [
      chat.messages[chat.activeConv ?? ""] ?? EMPTY_MESSAGES,
      chat.messagesRevision,
    ] as const,
  ([source]) => {
    reconcileRenderedMessages(messages.value, source, (m) => isRenderedInTimeline(m.kind));
  },
  { immediate: true, flush: "sync" },
);

/**
 * 「谁撤的」索引：撤回者身份本来就写在 `kind === "recall"` 那条静默事件行的 `sender_id` 上，
 * 而上面那份 `messages` 把静默行滤掉了 ⇒ 这里读**原始**那份，按当前会话现推一次。
 * 不新增消息字段、不加查询：索引的全部来源就是库里已有的那一行。
 * 已知边界：撤回事件行落在已加载窗口之外时索引缺项 ⇒ 提示行退回通用文案
 * （少说一句，也不骗人说"没人撤过"）。
 */
const recallSources = computed(() => {
  const out: Record<string, string> = {};
  for (const m of chat.messages[chat.activeConv ?? ""] ?? []) {
    if (m.kind !== "recall") continue;
    const target = recallTargetOf(m.content);
    if (target) out[target] = m.sender_id;
  }
  return out;
});

/**
 * 消息是否还没加载完：`loadMessages` 完成前 `messages[convId]` 是 undefined。
 * 用它先渲染骨架 —— 否则切会话会先闪一句"暂无消息"再跳出内容（UI 不能等数据）。
 */
const messagesLoading = computed(
  () => !!chat.activeConv && chat.messages[chat.activeConv] === undefined,
);
/** 消息首屏读失败（空屏时才有意义）；成功后 store 会清空。 */
const messageLoadError = computed(() =>
  chat.activeConv ? (chat.messageLoadErrors[chat.activeConv] ?? "") : "",
);

/**
 * 会话切换时的整列遮罩。
 *
 * 2026-11-09 用户 A/B：已缓存会话也要先透明两帧再淡入，手感会被读成“点了顿一下”。
 * 现在**只给冷会话**用：已缓存直接换行；冷会话没有内容可换，才先用 opacity 压住
 * 骨架/旧列表，等 loadMessages 落地后揭示。整列淡入不再是“切会话”的固定动作。
 */
const listSwitching = ref(false);
let listRevealRaf = 0;
let listRevealTimer = 0;
function revealListAfterLayout() {
  if (listRevealRaf) cancelAnimationFrame(listRevealRaf);
  // 兜底：双 `requestAnimationFrame` 在窗口不可见 / WebView2 节流 / 渲染线程繁忙时
  // 可能**一直不跑** ⇒ 列表永久停在 `opacity-0`。用户看到的就是
  // 「点进去刷了一下，然后整个聊天区空白，只剩输入框」（2026-11-26 线上反馈）。
  // 宁可早一帧揭示，也不要空着 —— 列表本身有骨架过渡，早显示不会更难看。
  if (listRevealTimer) window.clearTimeout(listRevealTimer);
  listRevealTimer = window.setTimeout(() => {
    listRevealTimer = 0;
    listSwitching.value = false;
  }, 1_200);
  listRevealRaf = requestAnimationFrame(() => {
    listRevealRaf = requestAnimationFrame(() => {
      listRevealRaf = 0;
      if (listRevealTimer) window.clearTimeout(listRevealTimer);
      listRevealTimer = 0;
      listSwitching.value = false;
    });
  });
}
watch(
  () => chat.activeConv,
  () => {
    // 已缓存：不遮罩，直接换。冷会话才压住，等下面那条 messagesLoading watcher 揭示。
    if (!messagesLoading.value) {
      if (listRevealRaf) cancelAnimationFrame(listRevealRaf);
      listRevealRaf = 0;
      listSwitching.value = false;
      return;
    }
    listSwitching.value = true;
  },
);
watch([messagesLoading, messageLoadError, () => messages.value.length], ([loading, error, count]) => {
  if (loading) {
    // 切到未缓存的会话：先压住，等数据真的到了再揭示（否则会在骨架阶段就把列表亮出来）
    if (listRevealRaf) cancelAnimationFrame(listRevealRaf);
    listRevealRaf = 0;
    listSwitching.value = true;
    return;
  }
  if (count > 0 || error) revealListAfterLayout();
  else listSwitching.value = false;
});
onBeforeUnmount(() => {
  if (listRevealRaf) cancelAnimationFrame(listRevealRaf);
  if (listRevealTimer) window.clearTimeout(listRevealTimer);
  if (historyLoadingTimer) window.clearTimeout(historyLoadingTimer);
  if (highlightTimer) window.clearTimeout(highlightTimer);
});
function retryMessages() {
  if (chat.activeConv) void chat.loadMessages(chat.activeConv);
}

const online = computed(() => {
  if (!conv.value || conv.value.kind !== "single") return false;
  return chat.friends.some((f) => f.device_id === conv.value!.id && f.online);
});

/** 独立窗口抖动的会话内灰字：发送方看到「已发送」，接收方看到「谁发的」。 */
const nudgeText = computed(() => {
  const n = chat.nudgeNotice;
  if (!n || n.convId !== chat.activeConv) return "";
  return n.from === app.device?.device_id
    ? t("chat.nudge.sent")
    : t("chat.nudge.received", { name: chat.nicknameOf(n.from) });
});
/** 单聊对方的设备类型（"desktop"/"mobile"，空串 = 未知）。群聊不显示。 */
const deviceType = computed(() => {
  if (!conv.value || conv.value.kind !== "single") return "";
  return chat.friends.find((f) => f.device_id === conv.value!.id)?.device_type ?? "";
});
/**
 * 对方 Gosslan 的线格式版本比本机高 ⇒ 头部一个标记（整句说明在联系人详情）。
 * 结论由后端算好随好友记录带下来；对方没报版本（老实例）时恒为 false。
 */
const peerVersionNewer = computed(() => {
  if (!conv.value || conv.value.kind !== "single") return false;
  return chat.friends.find((f) => f.device_id === conv.value!.id)?.peer_version_newer ?? false;
});

/**
 * 单聊顶部的「好友身份密钥已更换、等待确认」候选。
 *
 * 后端在对端用**新私钥自验签的 Hello** 通过、但新公钥与 friends 表绑定值不一致时登记
 * （典型场景：对方卸载重装应用，身份密钥重建 ⇒ 消息/文件全发不过去）。
 * 群聊与自聊不存在这个问题。自验签只证明「持有新私钥」，是不是本人必须用户带外确认，
 * 所以这里给两个出口：确认是本人 → 同步新密钥；无法确认 → 删除好友（替代旧的"删了重加"）。
 */
const keyRotation = computed(() => {
  const id = chat.activeConv;
  if (!id || isGroup.value || isSelfChat.value) return null;
  return chat.keyRotations[id] ?? null;
});
const syncKeysOpen = ref(false);
const syncingKeys = ref(false);
/**
 * 当前群会话的「群历史同步中」读数（负责人 2026-10-16 需求：新进群的人自动拿到群里的
 * 聊天与群任务；后端一页一页搬，每搬完一页喊一声，见 Rust `network/group_history.rs`）。
 *
 * 不是群会话、或这一群没在同步 ⇒ `null` ⇒ 横幅**不占位**（与群公告条同一口径：
 * 没有事由不该常驻一条横幅）。
 */
const groupHistory = computed(() => {
  const id = chat.activeConv;
  if (!id || !id.startsWith("group:")) return null;
  return chat.groupHistorySync[id.slice("group:".length)] ?? null;
});
/**
 * 「启动中」空窗（审计 2026-11-13 P3 #35）：IPC 在飞、首条进度事件还没到 ⇒ 横幅与
 * 转圈都还不存在。按钮 busy 必须立刻为真，否则用户读数就是"按了一枚没反应的图标"⇒ 连点。
 * 登记与同群去重在 store（`chat.syncGroupHistoryNow`），这里只读当前群那一格。
 */
const historyStartPending = computed(() => {
  const id = chat.activeConv;
  if (!id || !id.startsWith("group:")) return false;
  return !!chat.groupHistoryStarting[id.slice("group:".length)];
});
/** 按钮 busy = 进度横幅存在 **或** 启动空窗登记在 —— 两个来源的并，缺一就回到空窗。 */
const groupHistoryBusy = computed(() => !!groupHistory.value || historyStartPending.value);
/**
 * 后端折算好的这一群历史同步状态（以 `group_history` 那份盘上状态为准）。
 *
 * 会话摘要与群列表都带这个字段；刚打开、会话行还没进列表时退回群列表那一份。
 * `null` = 老后端没有该字段 ⇒ 下面回退到本地缺口表（离线补充）。
 */
const groupHistoryStatus = computed<GroupHistoryStatus | null>(() => {
  const id = chat.activeConv;
  if (!id || !id.startsWith("group:")) return null;
  const gid = id.slice("group:".length);
  return (
    chat.conversations.find((c) => c.id === id)?.history_status
    ?? chat.groups.find((g) => g.id === gid)?.history_status
    ?? null
  );
});
/**
 * 「从群里补齐历史」的露出判据：**只有 `done` 视为已补全而隐藏**。
 *
 * 为什么不再按"本地有没有缺口"决定：`groupHistoryGaps` 是内存 + 本地持久化的旧判据，
 * 重启、异常退出、以及老成员从没跑过这套同步时都会把它读成"无缺口" ⇒ 入口消失，
 * 用户手里那份半截历史就再也补不回来。
 *  - `none`（从未同步过）**必须露出**：升级前就在群里的老成员正是这一类，
 *    不能把"没人要求过同步"当成"已经补全"。
 *  - `pending` / `running` / `stopped` / `gap` 都露出；`stopped` 的语义是"可以恢复"。
 *  - 本地 `groupHistoryGaps` 只作为**离线补充**：后端字段缺失（老后端）时仍按它判断，
 *    避免入口凭空消失。
 */
const showSyncHistory = computed(() => {
  const id = chat.activeConv;
  if (!id || !id.startsWith("group:")) return false;
  if (groupHistoryBusy.value) return true;
  const status = groupHistoryStatus.value;
  if (status) return status !== "done";
  return !!chat.groupHistoryGaps[id.slice("group:".length)];
});
/**
 * 群历史同步「已经多久没有进展」的观察（10-22 审计 D-9 的一半）。
 *
 * 阈值不是拍的：后端每取一页自带期限 `GROUP_HISTORY_PAGE_TIMEOUT_MS = 20_000`
 * （`src-tauri/src/network/group_history.rs:51`），所以**两个页期限 = 40s** 里 `synced`
 * 一次都没动，就意味着按后端自己的界它也推进不下去了 —— 这时说"没进展"是诚实的。
 * 这条跨语言关系由 `utils/transferProgressWatch.test.ts` 现读两侧源码文本对账钉住
 * （"与后端同一口径"这种话不能只写在注释里）。
 *
 * ⚠️ 另一半「停止」这轮**没做**：协议里没有 cancel 帧（`group_file.rs` 那段注释记着），
 * 本地一停只是丢掉后续页，对方仍会把这一段发完 —— 那是半个功能，要先定语义再动。
 */
const GROUP_HISTORY_NO_PROGRESS_MS = 40_000;
const lastHistorySyncAt = ref(0);
const historyNoProgress = ref(false);
let historyWatchTimer: ReturnType<typeof setInterval> | null = null;

function stopHistoryWatch() {
  if (historyWatchTimer !== null) {
    clearInterval(historyWatchTimer);
    historyWatchTimer = null;
  }
}

watch(
  // 三个都要进键：换群 ⇒ 重新起表；`synced` 变 ⇒ 一次进展；`phase` 离 running ⇒ 收表。
  () => {
    const p = groupHistory.value;
    return p ? `${p.group_id}|${p.synced}|${p.phase}` : "";
  },
  (next, prev) => {
    if (!next || next.split("|")[2] !== "running") {
      stopHistoryWatch();
      lastHistorySyncAt.value = 0;
      historyNoProgress.value = false;
      return;
    }
    const [gid, syncedRaw] = next.split("|");
    const prevParts = prev ? prev.split("|") : [];
    const prevSynced = prevParts[1] === undefined ? null : Number(prevParts[1]);
    const changedGroup = !prevParts.length || prevParts[0] !== gid;
    const advanced = progressAdvanced(
      prevSynced === null || Number.isNaN(prevSynced) ? null : prevSynced,
      Number(syncedRaw),
    );
    if (changedGroup || advanced || lastHistorySyncAt.value === 0) {
      lastHistorySyncAt.value = Date.now();
      historyNoProgress.value = false;
    }
    if (historyWatchTimer === null) {
      historyWatchTimer = setInterval(() => {
        historyNoProgress.value = progressHasStalled(
          Date.now(),
          lastHistorySyncAt.value,
          GROUP_HISTORY_NO_PROGRESS_MS,
        );
      }, 5_000);
    }
  },
  { immediate: true },
);

// 视图层组件会被路由换掉（移动端整页切换就是这个组件重建）⇒ 计时器必须跟着走
onScopeDispose(stopHistoryWatch);

/**
 * 提示条那句话的**唯一**写法。正文与 `title` 必须同源：`truncate` 把句子截掉时，
 * 全文要能在 `title` 里读到 —— 那是 `utils/designGuards.test.ts` 里
 * 「被截断的文本必须有 title」那条判据，写两份就会有一份漂移。
 */
const groupHistoryText = computed(() => {
  const p = groupHistory.value;
  if (!p) return "";
  const base =
    p.total > 0
      ? t("chat.groupHistory.syncing", { synced: p.synced, total: p.total })
      : t("chat.groupHistory.syncingUnknown", { synced: p.synced });
  // 没进展时把这句话追加在后面（不是替换）：`synced/total` 那两个数仍然是有用信息，
  // 用户需要同时看到"停在哪"和"停了多久"。
  return historyNoProgress.value
    ? `${base} · ${t("chat.groupHistory.noProgress", { secs: Math.round(GROUP_HISTORY_NO_PROGRESS_MS / 1000) })}`
    : base;
});
/** 有总数才画进度条；未知总数只保留转圈，不编一个假百分比。 */
const groupHistoryPercent = computed<number | null>(() => {
  const p = groupHistory.value;
  if (!p || p.total <= 0) return null;
  return Math.min(100, Math.round((p.synced / p.total) * 100));
});
async function confirmSyncKeys() {
  const id = chat.activeConv;
  if (!id || syncingKeys.value) return;
  syncingKeys.value = true;
  try {
    await chat.syncFriendKeys(id);
    syncKeysOpen.value = false;
  } catch (e) {
    app.toastError(e, t("friend.keyRotated.syncFail"));
  } finally {
    syncingKeys.value = false;
  }
}
/** 横幅上的「删除好友」：复用既有二次确认弹窗文案（与资料页/右键菜单同一破坏性口径）。 */
const removeKeyPeerOpen = ref(false);
async function confirmRemoveKeyPeer() {
  const id = chat.activeConv;
  const name = keyRotation.value?.nickname ?? "";
  removeKeyPeerOpen.value = false;
  if (!id) return;
  try {
    await chat.removeFriend(id);
    app.toast(t("conv.toast.friendRemoved", { name }), "info");
  } catch (e) {
    app.toastError(e, t("common.deleteFail"));
  }
}

/** 会话当前链路（最近一条消息的链路 + 跳数）。单聊显示，群聊不显示。 */
const linkState = ref<LinkState | null>(null);
async function refreshLinkState() {
  const id = chat.activeConv;
  if (!id || id.startsWith("group:")) {
    linkState.value = null;
    return;
  }
  const next = await api.getConvLink(id);
  // ⚠️ 过期守卫（审计阶段 4 · 4.1-3）：`getConvLink` 是 IPC，慢响应可能晚于用户切会话。
  // 没有这道判断时，上一个对端的链路会被写进**当前**聊天头 —— 与下方注释立的契约
  // （"提示必须和现在这条链路一致"）直接冲突，表现是"连着 Wi-Fi 却显示蓝牙/中继"。
  if (id !== chat.activeConv) return;
  linkState.value = next;
}
watch(
  () => {
    // 活跃对端的**实时链路**也要参与依赖：链路从蓝牙/中继切回局域网时，
    // peers-updated 会带上新的 link，聊天头必须立刻改成「直连」，
    // 而不是等用户再发一条消息。
    const peerLink = chat.peers.find((p) => p.device_id === chat.activeConv)?.link ?? null;
    return [chat.activeConv, peerLink] as const;
  },
  refreshLinkState,
  { immediate: true },
);

/**
 * 当前单聊是否真的走在蓝牙链路上（用户 2026-09-13 要求：蓝牙聊天框要说明传输速度）。
 *
 * 判据取**在线节点表的实时链路**（`peer.link`，由后端 `fill_peer_links` 按真实链路填），
 * 而不是上面的 `linkState` —— 后者是"最近一条消息走的路径"的快照，链路可能早就切了。
 * 提示必须和"现在这条链路"一致，否则会在 Wi-Fi 链路上误导用户。
 */
const btLink = computed(() => {
  if (!conv.value || conv.value.kind !== "single") return false;
  return chat.peers.find((p) => p.device_id === conv.value!.id)?.link === "bluetooth";
});
/** 速度提示可关闭：按会话各记一次（切走再回来重新提示，因为换会话就是换链路场景）。 */
const btHintDismissed = ref(false);
watch(
  () => chat.activeConv,
  () => {
    btHintDismissed.value = false;
  },
);
/**
 * 切会话：清掉"跟着输入框走的发送上下文"（引用 / 转发草稿）。
 *
 * 为什么必须显式清：这两项只在"发送成功"或"用户点取消"时才被清空，
 * 切会话时留着就会出现 —— 在 B 会话看到 A 的引用条，发出去的消息还带着 A 的消息片段。
 * 这是会把内容发错会话的缺陷，不是观感问题。
 * 输入框里的**文字**由 MessageComposer 自己按 convId 存取草稿（`composerDrafts`）：
 * 切走时保存、切回时恢复，不再靠整体重建来清空（那会把用户写了一半的内容也清掉）。
 */
// startMemberChat 发起聊天期间为 true：让下面的 activeConv watcher 跳过早关会话面板，
// 改由 startMemberChat 在 router.push 落定后关（否则 useBackLayer 抢跑 history.back 退回导航）。
let startingChatFromPanel = false;
watch(
  () => chat.activeConv,
  (_next, prev) => {
    quote.value = null;
    forward.value = null;
    // 切会话必须退出多选：已选集合里是对**上一个会话**的消息，留着会让"已选 N 条"
    // 与实际可见内容对不上（批量删除/转发会作用到看不见的消息上）。
    exitMultiSelect();
    // ⚠️ 会话级浮层也要一起收尾（审计阶段 4 · 4.1-7）：上面那三样是"会把内容发错会话"才修的，
    // 而这五样是"会把内容**看成**别的会话的" —— 点系统通知会直接换掉 activeConv 而不经任何
    // UI 收尾（`useChatStore.handleNotificationClick`），于是"挂着 A 群的文件/成员/任务面板、
    // 标题却是 B"是真的会发生的路径，不是理论。lightbox/公告视图同理。
    // 「从成员面板发起聊天」例外：activeConv 是 startMemberChat 有意改的，会话面板
    // 由它在 router.push 落定后关（见其 finally）。这里若抢先关，BaseModal 的
    // useBackLayer 会在 vue-router 写 URL 前 history.back()，把刚推进的会话路由退掉。
    if (!startingChatFromPanel) {
      membersOpen.value = false;
      filesOpen.value = false;
      tasksOpen.value = false;
      taskFocus.value = null;
    }
    // 拖进来还没确认的那批也一起作废：切了会话就不该再"发给刚才那个人"。
    drop.cancel();
    // 预览是全局那一份（#40），所以按**来源**收：只有"这份相册是上一个会话给的"才关掉。
    // 无条件 close() 会把"从任务详情点开的图"跟着切会话一起弄没。
    if (prev) preview.closeIfFrom(`conv:${prev}`);
    announceViewOpen.value = false;
  },
);
// 移动端「返回会话列表」是**布局层**改 `app.mobileView` 的导航动作：移动端不卸载 ChatWindow
// （那一支的挂载条件只看 `navState === 'chats' && activeConv`；桌面 keep-alive 是另一支），
// 也不会触发上面那个 activeConv watcher —— 于是多选态一直挂着。而 `app.multiSelectActive`
// 同时是底部 TabBar 的显示条件之一，用户看到的就是"返回之后 TabBar 永久消失，而它正是唯一的导航出口"（审计阶段 4 · 4.1-4）。
// 在这里收尾 = 离开聊天视图即放弃选择，与"切会话退出多选"同一口径；不改 TabBar 的判据
// （它为什么把 multiSelectActive 算进去没有取证，动等于改别处的既有意图）。
watch(
  () => app.mobileView,
  (v) => {
    if (v !== "chat" && multiSelect.value) exitMultiSelect();
  },
);
const isPeerFriend = computed(() => {
  if (!conv.value || conv.value.kind !== "single") return true;
  if (conv.value.id === app.device?.device_id) return true; // 自聊：自己就是「好友」
  return chat.friends.some((f) => f.device_id === conv.value!.id);
});


/** 字符串像素宽的量具（2026-11-22）：canvas measureText，字体串来自渲染端抄送。 */
let pxCanvas: HTMLCanvasElement | null = null;
let pxFontCache = "";
function measureTextPx(text: string): number {
  if (!pxCanvas) pxCanvas = document.createElement("canvas");
  const ctx = pxCanvas.getContext("2d");
  if (!ctx) return 0;
  const font = sharedPreviewFont.value;
  if (font !== pxFontCache) {
    ctx.font = font;
    pxFontCache = font;
  }
  return ctx.measureText(text).width;
}

/** 与 MessageItem 共用 previewMetrics 常量：估算高度 = 真实渲染高度。 */
function estimateHeight(m: MessageRecord, index?: number): number {
  return estimateMessageHeight(m, index, {
    messages: messages.value,
    isGroup: isGroup.value,
    selfId: app.device?.device_id,
    senderKeyOf,
    fontSize: app.chatStyle.fontSize,
    // 实测列数 + 像素级行数输入（usePreviewColumns 的会话级共享值）：估算与渲染同一个数
    // ⇒ 行数判定一致，虚拟列表不再背着「估算比实测多一行」的账
    // （2026-11-22 切会话跳变 410px 的根因：栅格把 CJK 计 2 列而数字字形只有 CJK 的 ~57%）。
    textColumns: sharedPreviewColumns.value || undefined,
    textPx:
      sharedPreviewWidth.value > 0 && sharedPreviewFont.value
        ? { width: sharedPreviewWidth.value, measure: (text: string) => measureTextPx(text) }
        : undefined,
    // 任务卡片的实时尺寸（面板里补的图/描述）——与渲染端读同一张折叠表。
    todoLive: (todoId) => {
      const item = todoLive.value.get(todoId);
      return item ? { images: item.images.length, hasDescription: item.description.length > 0 } : undefined;
    },
  });
}

// ---------------- 图片相册预览（点击图片 → 打开本会话全部图片，可左右切换） ----------------
/**
 * 会话内图片列表（kind=image，或 kind=file 且 subtype=image），**打开预览时才构建**。
 *
 * ⚠️ 这里刻意**不用 computed**（用户 2026-09-12 要求「不要有任何阻断渲染的操作」）：
 * 原先它是 computed，于是**每次消息变化都会重扫全部消息并对每条文件消息 JSON.parse**
 * —— 而消息变化发生在每收一条、每改一次状态（送达/已读回执）时；单会话缓存上限是
 * 10 页 × 100 条 = 1000 条，等于每条消息都要付一次 O(n) 扫描 + 解析。
 * 而这份列表**只在打开图片预览时用得到**，且打开期间图片集合不会变
 * （新图片到达时用户正在看图，让他下次打开再看到即可）。
 * 因此改为**命令式快照**：只在 `openImageAt` 里构建一次并存入 ref，
 * 热路径（消息流）不再有任何全表扫描。
 */
interface LightboxImage {
  msgId: string;
  name: string;
  dataSrc: string | null;
}

function buildLightboxImages(): LightboxImage[] {
  return messages.value
    .filter((m) => {
      if (m.kind === "image") return true;
      if (m.kind === "file") {
        try {
          return (JSON.parse(m.content) as { subtype?: string }).subtype === "image";
        } catch {
          return false;
        }
      }
      return false;
    })
    .map((m) => {
      let name = "image.png";
      let dataSrc: string | null = null;
      if (m.content.startsWith("data:")) {
        dataSrc = m.content; // 旧格式：base64 data URL 直接作为 src
      } else {
        // 读取侧清洗（parseFileMeta → sanitizeDisplayName）：图片灯箱显示/另存的名字与气泡同口径。
        name = parseFileMeta(m.content)?.name ?? "image.png";
      }
      return { msgId: m.msg_id, name, dataSrc };
    });
}

function openImageAt(msgId: string) {
  const items = buildLightboxImages();
  const idx = items.findIndex((x) => x.msgId === msgId);
  if (idx < 0) return;
  // 交给全局那一份实例（#40）：本窗口只负责**构建数组**，渲染与左右切换在
  // `ResponsiveLayout` 里那个唯一的 `<ImageLightbox>`。`source` 带上会话 id ⇒
  // 切会话时只收掉"这个会话给出的"预览（见下面 activeConv 那个 watcher）。
  const convId = chat.activeConv ?? "";
  preview.openGallery(items, idx, convId ? `conv:${convId}` : null);
}

// ---------------- 群：成员面板 + 改名 ----------------
const membersOpen = ref(false);
/** 输入框实例：只为了 N6-2「@他」——成员面板关掉后把 @token 插进正文。 */
const composerRef = ref<{ insertMention?: (m: { id: string; name: string }) => void } | null>(null);

/**
 * 输入区实测高度（含 `env(safe-area-inset-bottom)` 与 pt-2）。
 *
 * 2026-11-07 用户要求：输入区与消息区必须是**同一整块画布**（外层不许有色底/分割线/
 * 第二层底），输入卡悬浮在画布上。既然悬浮，它就是覆盖层而不是占位块 ——
 * 这段高度必须由实测驱动三处让位，缺一处就会出现"内容被输入框盖住"：
 *  ① 消息区的 `padding-bottom`（末条消息滚不到输入框底下）；
 *  ② 「回到最新」按钮与抖动提示的 bottom。
 * 不用 CSS 常量：字体档位、附件行高、移动端安全区都会让实际高度变化。
 */
const composerShell = ref<HTMLElement | null>(null);
const composerH = ref(0);
let composerShellRO: ResizeObserver | null = null;
// 不能只在 onMounted 时取一次元素：机器人会话没有输入框（v-if="!isBotChat"），
// 若首开的是机器人会话，这里拿到 null 就永不观察 ⇒ 之后切回群聊/单聊输入框出现时
// composerH 仍是 0 ⇒ 悬浮输入卡盖住末条消息（用户 2026-11-17 截图）。
// 改成监听元素本身：出现就观察、消失就清零、高度变化随 ResizeObserver 更新。
watch(composerShell, (el) => {
  composerShellRO?.disconnect();
  composerShellRO = null;
  if (!el) { composerH.value = 0; return; }
  if (!composerShell.value) return; // 让 TS narrow：下方 observe 用判据要求的原形状
  const sync = () => {
    composerH.value = Math.ceil(composerShell.value?.getBoundingClientRect().height ?? 0);
  };
  sync();
  composerShellRO = new ResizeObserver(sync);
  composerShellRO.observe(composerShell.value);
}, { immediate: true });
onBeforeUnmount(() => {
  composerShellRO?.disconnect();
  composerShellRO = null;
});
/** ToastHud 在会话页按输入卡实测高度避让（见 ToastHud.vue 的 `.hud-above-composer`）。 */
watch(
  composerH,
  (h) => {
    document.documentElement.style.setProperty("--gosslan-chat-composer-h", `${h}px`);
  },
  { immediate: true },
);

/** 成员面板右键「@他」：先关面板、等一帧再插（面板的退场动画/焦点归还完成后编辑器才拿得到焦点）。 */
function onMemberMention(id: string) {
  const name = mentionMembers.value.find((m) => m.id === id)?.name ?? id;
  membersOpen.value = false;
  void nextTick(() => composerRef.value?.insertMention?.({ id, name }));
}

/**
 * 成员面板里的「查看资料」（卡片按钮与右键菜单共用）。
 *
 * ⚠️ **必须等导航落地再关面板**（2026-12-02 用户实测「点查看资料没跳、还在群聊天里」）：
 * 面板是 BaseModal，关闭时会把压入的同 URL 历史条目 `history.back()` 掉；
 * 关得太早（路由还没写进历史）那次 back 就把刚推进的资料页原路退回。
 * 与 `startMemberChat` / `ResponsiveLayout.openChatFromFriend` 同一条纪律。
 * 没有真的导航（对方无法解析）时**不关面板**，把选择权留在列表上。
 */
async function onMemberProfile(id: string) {
  if (id.startsWith("bot:")) {
    membersOpen.value = false;
    void openSenderProfile(id);
    return;
  }
  const navigated = await openProfileAndWait(id);
  if (navigated) membersOpen.value = false;
}
const filesOpen = ref(false);
const tasksOpen = ref(false);
/**
 * 群机器人代发消息的展示身份（用户 2026-11-17）。
 *
 * 机器人以「本机身份」入线（线格式不动），正文带 `【机器人名】` 前缀。这里按前缀 +
 * 本群机器人列表还原出机器人身份，交给 MessageItem 渲染成「对方」：气泡靠左、
 * 头像与昵称用机器人的。识别不到就原样退回（不会把普通消息误判）。
 */
function botSenderOf(
  m: MessageRecord,
): { id: string; name: string; avatar: string | null; markdown: boolean } | null {
  // ⚠️ 这里**曾经**只认本机发的消息（`m.sender_id === app.device.device_id`）——
  // 因为「这条是机器人发的」标记原先只落在主人本地的 `local_id` 里、**不进线格式**，
  // 别人拿不到，于是群里其他人一律看成主人发的（用户 2026-12-03 实报：两边看到的不一样）。
  // 2026-12-03 起标记随群消息过线（后端 `protocol::BotMark`），所以**每个接收端**
  // 都认得出它 —— 机器人代发的消息在哪儿都是机器人发的。
  if (!isGroup.value) return null;
  // ① 首选消息自带的持久标记（`bot:<botId>` / markdown 用 `bot-md:<botId>`）：
  //    机器人被删/退群后历史仍可归因，且富文本标记随消息走（与单聊机器人一致）。
  const lid = m.local_id ?? "";
  const isMd = lid.startsWith("bot-md:");
  // 标记形如 `bot:<botId>#<unique>[#<nameB64>]`（unique 只为保证 local_id 唯一）；
  // 旧记录既没有 `#`，也没有名字段。
  const markerRaw = isMd ? lid.slice("bot-md:".length) : lid.startsWith("bot:") ? lid.slice("bot:".length) : null;
  const markerId = markerRaw ? markerRaw.split("#")[0] : null;
  // ② 兼容旧消息（没有持久标记）：退回正文前缀 `【机器人名】`。
  //    旧消息即便机器人已删/退群，仍按机器人身份显示——此前「列表里找不到就 return null」
  //    会让历史气泡回落成「我发的」。前缀是机器人专用格式，普通消息不会这样开头。
  const mt = /^【([^】]{1,60})】/.exec(m.content ?? "");
  if (!markerId && !mt) return null;
  const name0 = mt ? mt[1].trim() : "";
  const b = markerId
    ? groupBots.value.find((x) => x.botId === markerId)
    : groupBots.value.find((x) => x.name.trim() === name0);
  // 名字：**当前机器人** → 标记里的快照名 → 正文前缀（历史快照）→ 通用「机器人」。
  // 快照名这一档是给**群友**准备的：机器人是主人的私产，他们本机没有它的资料，
  // 少了这一档就只能看见一个泛泛的「机器人」，两端显示的名字就不一样
  // （用户 2026-12-03：「应该是我和所有的群友看到的应该是一样的」）。
  const markerName = markerRaw ? botNameFromMarker(markerRaw) : "";
  const name = b?.name ?? (markerName || name0 || t("bot.listBadge"));
  // id 必须稳定（头像种子 + 分组键）：持久标记 > 当前记录 id > 历史名字派生（机器人已删时）。
  //    三种来源都加 `bot:` 前缀，复用既有头像/分组逻辑；历史名字派生对同一机器人恒定。
  const id = markerId ? `bot:${markerId}` : b ? `bot:${b.botId}` : `bot:name:${name0}`;
  return { id, name, avatar: b?.avatar ?? null, markdown: isMd };
}


const activeGroupId = computed(() =>
  isGroup.value && chat.activeConv ? chat.activeConv.slice(6) : null,
);
const botsQuery = useBotsQuery(() => !!activeGroupId.value);
const queryClient = useQueryClient();
const groupBots = computed(() =>
  (botsQuery.data.value ?? []).filter((b) => b.target?.kind === "group" && b.target?.groupId === activeGroupId.value),
);
// 改了机器人资料后，同窗所有 ["bots"] 入口一起失效；QueryClient 合并并发重拉。
const botScope = createInitScope();
onMounted(() => {
  void api
    .onBotChanged(() => { void invalidateBots(queryClient); })
    .then((off) => botScope.onDispose(off))
    .catch(() => {});
});
onBeforeUnmount(() => { botScope.dispose(); });
/**
 * A 档（INV-P36）：已读名单读失败 ≠ 没人读过。失败时 `groupReads` 是空的 ⇒ 气泡上那一排绿勾
 * 会全部消失；消息本身照常显示，但**这一格必须说出来**，否则界面在用一次 IO 失败断言
 * 「群里没人读过」。按群取（同一个群的所有气泡共用一句提示 + 一次重试）。
 */
const groupReadsLoadFailed = computed(() =>
  activeGroupId.value ? (chat.groupReadsErrors[activeGroupId.value] ?? null) : null,
);
/**
 * 投递台账摘要读失败（审计 2026-11-13 P2 #33，与 groupReadsLoadFailed 同范式）：
 * 角标保留旧计数，但必须说出「可能过期」并给重试 —— 否则一次 IO 失败就让界面把
 * 上一轮的投递台账当成最新事实。按会话取（同一个群的所有气泡共用一句提示 + 一次重试）。
 */
const groupDeliveryLoadFailed = computed(() => {
  const id = chat.activeConv;
  return id && id.startsWith("group:") ? (chat.groupDeliveryErrors[id] ?? null) : null;
});
/** 错误档上的「重试」：重拉当前群的投递摘要（成功清标记、再失败重新记，见 store）。 */
function retryGroupDeliveries() {
  const id = chat.activeConv;
  if (id) void chat.refreshGroupDeliveries(id);
}
/** 全局图片预览（#40：实例只有 `ResponsiveLayout` 里那一个，这里只负责给出数组）。 */
const preview = useImagePreviewStore();

/** 当前群的任务窗口是否正在打开（按钮 pending 反馈）。 */
// 一扇固定 label 的窗口 ⇒ pending 状态与"当前是哪个群"无关（切群不换窗口，只换内容）。
const tasksOpening = computed(() => isWindowOpening("tasks"));
/** 当前会话「与我相关的未完成任务」数（任务图标上的蓝色徽标）。
 *  数据只有一份，在 `chat.openTodoByConv`（判定见 `utils/todos::openTodosForMe`）；
 *  这里只做取值，不在组件里重新折一遍任务。 */
const openTasksForActive = computed(() => {
  const id = chat.activeConv;
  return id ? (chat.openTodoByConv[id] ?? 0) : 0;
});

/**
 * 从任务卡片点进来时要落到哪条、怎么落（null = 只是打开看板）。
 *
 * `seq` 每次点击都递增：同一张卡片连点两次也一定重新触发（只传 id 的话第二次 watch 不响，
 * 用户以为按钮坏了 —— 2026-09-24 的老洞）。`mode` 只决定到了之后干什么：
 * `detail` 展开详情（底部「查看任务」）、`highlight` 滚过去闪一下（卡片上半区）。
 */
const taskFocus = ref<TodoFocusRequest | null>(null);
let taskFocusSeq = 0;
/**
 * 打开群任务：桌面端开**独立窗口**（每群一个），移动端/窗口创建失败回退到应用内弹窗。
 * 与设置/日志同一套单飞 + 防抖（`launchAuxWindow`），窗口实例唯一性由后端 `ensure_aux_window` 保证。
 *
 * `todoId`（用户 #23 与 #39）两条呈现路径都覆盖：
 * 应用内弹窗走 prop（`taskFocus`）；桌面端独立窗口走后端那条「暂存 + 定向事件」——
 * 新建的窗口在挂载时 `take_group_todo_focus` 取走（事件那时没有监听者，只发事件就是
 * "第一次点没反应"），本来就开着的窗口靠事件被叫醒后再取同一个暂存。
 * 窗口本身是**固定 label 的一扇**（`tasks`）：群由后端那份当前上下文决定，切群 = 换内容。
 * 之所以这样：用户 2026-09-24 要"不传参数也能先把 WebView 建好、用时瞬间激活"，
 * 而每群一扇的动态 label 在预热时不知道该建哪一扇。
 */
/**
 * 点消息头像：好友 → 与通讯录同一个 `/contacts/:friendId` 资料页；
 * 群里还没加好友的成员没有好友资料，退到群成员面板（那里有名字/在线/管理入口）。
 */
/**
 * 点消息头像 / 人员列表里的头像或名字 ⇒ 跳到那个人的资料。
 *
 * 逻辑已抽到 `composables/useOpenProfile.ts`（**全应用一个入口**）：
 * 别人要用不必再一层层 `emit("open-profile")` 往上接 ⇒ 不会再有「点了没反应」的地方。
 */
const { openProfile, openProfileAndWait } = useOpenProfile({
  // 对方不是好友 ⇒ 群里打开群成员面板（单聊里由 composable 如实说一句）
  onUnknown: () => {
    if (isGroup.value) membersOpen.value = true;
  },
});
/** 机器人详情（点机器人消息头像/会话里点机器人进这里，不是好友资料页）。 */
const botDetail = ref<BotView | null>(null);
const botDetailOpen = ref(false);
watch(
  () => botsQuery.data.value,
  (bots) => {
    if (!bots || !botDetail.value) return;
    const updated = bots.find((b) => b.botId === botDetail.value?.botId);
    if (updated) botDetail.value = updated;
    else {
      botDetail.value = null;
      botDetailOpen.value = false;
    }
  },
);

async function openSenderProfile(senderId: string) {
  // 机器人消息 sender_id = `bot:<bot_id>`（本机假身份，见 commands/bots.rs）。
  // ⚠️ 必须先拦：否则会走 openProfile 的「不是好友」兜底 ⇒ 弹个没用的提示。
  if (senderId.startsWith("bot:")) {
    const botId = senderId.slice("bot:".length);
    try {
      const bots = botsQuery.data.value ?? (await botsQuery.refetch()).data ?? [];
      const found = bots.find((b) => b.botId === botId) ?? null;
      botDetail.value = found;
      botDetailOpen.value = !!found;
      if (!found) app.toast(t("bot.notFound"), "info");
    } catch (e) {
      app.toastError(e, t("bot.listFailed"));
    }
    return;
  }
  openProfile(senderId);
}

async function startMemberChat(id: string) {
  if (app.isMobile) app.setMobileView("chat");
  // 告诉 activeConv watcher：这次切会话是有意发起聊天，会话面板由我在导航落定后关，
  // 别抢先关 —— 否则 BaseModal 的 useBackLayer 会在 vue-router 写 URL 前 history.back()，
  // 把刚推进的会话路由原路退回（症状：点了没反应、人还停在群聊）。
  startingChatFromPanel = true;
  const opening = chat.openConversation(id);
  void opening.catch((e: unknown) => app.toastError(e, t("common.operationFail")));
  try {
    await pushRoute(router, { name: "conversation", params: { convId: id } });
  } finally {
    // 导航落定后再关面板：URL 已变，useBackLayer 只摘登记、不 history.back()。
    startingChatFromPanel = false;
    membersOpen.value = false;
    filesOpen.value = false;
    tasksOpen.value = false;
    taskFocus.value = null;
  }
}

function openTasks(todoId?: string, mode: "detail" | "highlight" = "detail") {
  const gid = activeGroupId.value;
  if (!gid) return;
  taskFocus.value = todoId ? { id: todoId, seq: ++taskFocusSeq, mode } : null;
  if (app.isMobile) {
    tasksOpen.value = true;
    return;
  }
  // ⚠️ 投递展开目标必须**独立于** `launchAuxWindow`：那条启动器有单飞 + 连点防抖，
  // 判定"这次不算新打开"时根本不会调用 `open_group_todos_window` ⇒ 第二张卡片带的
  // todoId 就地消失，表现还是"点了没反应"。命令本身是幂等的（覆盖同一个暂存位）。
  if (todoId) {
    void api.requestGroupTodoFocus(gid, todoId, mode).catch(() => {
      /* 只丢"自动定位"这一点便利：窗口照开，用户点进去就行，不为它弹窗 */
    });
  }
  void launchAuxWindow("tasks", () => api.openGroupTodosWindow(gid, todoId, mode)).catch(
    (e) => {
      app.toastError(e, t("common.operationFail"));
      tasksOpen.value = true; // 独立窗口开不出来 → 回退到应用内弹窗
    },
  );
}
// 通知点击落到任务（ADR-0026 S4）：移动端没有独立任务窗，由 store 发这个应用内意图，
// 这里收到时目标会话已经打开（`handleNotificationClick` 先 await openConversation）。
const offOpenTask = onOpenTask((p) => {
  if (p.convId !== chat.activeConv) return;
  takePendingOpenTask(p.convId);
  openTasks(p.todoId, "detail");
});
/**
 * 消费「待打开任务」：通知/我的任务可能在 ChatWindow 挂载前或切群途中发出 emit，
 * 监听者还不存在时会丢；emitOpenTask 同时把目标存在总线里，这里在挂载与切群后补消费一次。
 */
function consumePendingOpenTask() {
  const p = takePendingOpenTask(chat.activeConv ?? "");
  if (p) openTasks(p.todoId, "detail");
}
onMounted(() => nextTick(consumePendingOpenTask));
watch(() => chat.activeConv, () => nextTick(consumePendingOpenTask));
watch(() => activeGroupId.value, () => nextTick(consumePendingOpenTask));
onScopeDispose(offOpenTask);
const memberCount = computed(() => {
  const gid = activeGroupId.value;
  if (!gid) return 0;
  return chat.groups.find((g) => g.id === gid)?.members.length ?? 0;
});

/**
 * 表情回应的折叠结果：**在会话层算一次**再按 msg_id 分发。
 * 放到 MessageItem 里各自算会让每条消息都遍历整份消息列表（O(n²)）——
 * 群聊一屏几十条时这是实打实的卡顿。
 */
const reactionMap = computed(() => {
  const convId = chat.activeConv;
  if (!convId) return new Map<string, ReactionChip[]>();
  return foldReactions(chat.messages[convId] ?? [], app.device?.device_id ?? "");
});

/**
 * 强提醒状态折叠：与 reactionMap 同构，**会话层算一次**，按原消息 msg_id 分发给 MessageItem。
 * 输入必须是未过滤时间线的全量列表（remind / remind_ack 是静默 kind，不在 messages 里渲染）。
 */
const reminderMap = computed(() => {
  const convId = chat.activeConv;
  if (!convId) return new Map<string, ReminderState>();
  return foldReminders(chat.messages[convId] ?? []);
});

/**
 * 强提醒到达时的**窗口抖动**开关：由 store 的 `shakeSignal` 驱动（只有收到强提醒、且用户
 * 正在看该会话时才自增）。挂在整块聊天容器上（见模板根节点）。
 */
const shaking = ref(false);
let shakeRaf = 0;
watch(
  () => chat.shakeSignal,
  () => {
    // 重新触发：先置回 false，下一帧再置 true —— 只增删 class 的话，上一次动画没结束就不会重放。
    shaking.value = false;
    if (shakeRaf) cancelAnimationFrame(shakeRaf);
    shakeRaf = requestAnimationFrame(() => {
      shakeRaf = 0;
      shaking.value = true;
    });
  },
);
onBeforeUnmount(() => {
  if (shakeRaf) cancelAnimationFrame(shakeRaf);
});
/** 只认根容器自己的 animationend（子元素一次性动画会冒泡上来，误关会截断抖动）。 */
function onShakeAnimEnd(e: AnimationEvent) {
  if (e.target === e.currentTarget) shaking.value = false;
}

/**
 * 时间线上每张任务卡片的**当前**展示数据（`todo_id` → 折叠结果里那一条）。
 *
 * 为什么必须单独算：卡片气泡读的是**创建那条 `todo` 消息的载荷**，而之后的每次改动都走
 * `todo_update`（静默事件、不进时间线）⇒ 卡片自己的载荷**永远停在创建那一刻**，
 * 而新建任务恒为「待办」，于是"干完了的任务在聊天里还挂着待办"（用户 #23）。
 * 同一句道理管着编号：改成「缺陷」后卡片不该还写着 `R`（用户 2026-09-30 规则 3「只换字母、
 * 数字不变」）。2026-10-25 用户又补了同一形状的另一面：任务面板里补的图片/标题/描述，
 * 聊天卡片也必须跟着变 —— 所以整条 `TodoItem` 都进这张表，卡片不再读创建快照。
 * 判据仍只有 `foldTodos` 一份（与看板、成员面板同一折叠结果），这里只是把它换成
 * 按 `todo_id` 查表的形式（`todoLiveMap`）。与 `reactionMap` 同构：**会话层算一次**，
 * 放进气泡里各自折叠就是 O(n²)。
 */
const todoLiveRows = computed(() => {
  const convId = chat.activeConv;
  if (!convId) return [];
  // **与看板同一份源**：`groupTodoRows` 是后端整表读（不限行数级），而消息缓存有两道上界
  // （1000 条/会话、8 个会话）⇒ 卡片以前折缓存，长会话里会与看板各说一套。
  // 还没读到过（新群、首屏前）才退回消息缓存：那时它就是唯一一份。
  return chat.groupTodoRows[convId] ?? chat.messages[convId] ?? [];
});
const todoLive = computed(() => todoLiveMap(foldTodos(todoLiveRows.value)));
/** 已删除的任务（墓碑）：卡片据此显示「已删除」并停用入口，不再伪装成一条活任务。 */
const todoDeletedIds = computed(() => todoTombstoneIds(todoLiveRows.value));

/**
 * 当前生效的群公告：按 **(seq, msg_id)** 取最大的那条发布事件。
 *
 * 不按墙上时间 —— 只有群主能发，而群主的 Lamport 时钟单调，自己两条公告不可能同 seq，
 * tie-break 只是防御。`announcement_delete`（墓碑，静默类）指向的公告视为不存在。
 * 折叠形状与 `foldPinned` 完全同构（那边有单测），故此处不再单开一份测试。
 */
const announcement = computed(() => {
  const convId = chat.activeConv;
  if (!convId?.startsWith("group:")) return null;
  // store 里的 `activeAnnouncements` 由后端一条 SQL 折好（公告 + 墓碑），前端不再每次
  // 消息变动都把整段历史 JSON.parse 一遍。key 兼容带/不带 `group:` 前缀两种后端形态。
  const a =
    chat.activeAnnouncements.get(convId) ?? chat.activeAnnouncements.get(convId.slice(6));
  if (!a) return null;
  return { seq: 0, msgId: a.msgId, text: a.text };
});

/** 只有群主能发布/删除公告（后端同样校验；前端隐藏入口是为了不让用户白点一次）。
 *  发布/修改入口在「成员管理」弹窗（用户 2026-09-17：公告与群名/成员一起管）。 */
const canPublishAnnouncement = computed(() => {
  const id = app.device?.device_id;
  const g = chat.groups.find((x) => x.id === activeGroupId.value);
  return !!id && !!g && (g.creator === id || g.admins.includes(id));
});

// ---------------- 公告横幅的「本机已看过」（用户 2026-09-29 需求汇总八） ----------------

/**
 * `groupId -> 这条群在本机收起的那条公告 msgId`。
 *
 * 整份表读进**一个** ref（不是"每次切会话重读一次 localStorage"）：这样收起后横幅立刻消失
 * 靠的是响应式，而切会话时不需要同步任何东西 —— 少一处"读时机"就少一处会漏的地方。
 */
const announceSeen = ref<AnnounceSeenMap>(readAnnounceSeen(safeStorageBackend));

/** 横幅可见性 = 有公告 **且** 这条没在本机收起过。 */
const announcementVisible = computed(() => {
  const ann = announcement.value;
  const gid = activeGroupId.value;
  if (!ann || !gid) return false;
  return !isAnnounceDismissed(announceSeen.value, gid, ann.msgId);
});

/**
 * 收起**这一条**（用户那句「看完可临时关闭，公告更新/更换后再弹」）。
 *
 * 记的是 `msgId` 而不是时间戳：群主改公告 = 发一条新消息 = 新 `msgId` ⇒ 下一次折叠出来的
 * 那条与记下的不相等，横幅自然回来，不需要任何"过期"逻辑。
 */
function dismissAnnouncement() {
  const ann = announcement.value;
  const gid = activeGroupId.value;
  if (!ann || !gid) return;
  const next = withAnnounceDismissed(announceSeen.value, gid, ann.msgId);
  announceSeen.value = next;
  writeAnnounceSeen(safeStorageBackend, next);
  app.toast(t("group.announceDismissed"), "info");
}

// ---------------- 公告全文查看 + 删除（用户 2026-09-17） ----------------

/** 点横幅正文 = 打开**全文弹窗**（此前是 toast —— 长公告截断后 toast 也看不全）。 */
const announceViewOpen = ref(false);

/** 删除两段式确认：第一次点进入待确认态，再次点击才真正删（会同步到全群、不可恢复）。 */
const announceDeleteArmed = ref(false);

async function deleteAnnouncement() {
  const gid = activeGroupId.value;
  const ann = announcement.value;
  if (!gid || !ann) return;
  try {
    await chat.deleteAnnouncement(gid, ann.msgId);
    announceDeleteArmed.value = false;
    announceViewOpen.value = false;
    app.toast(t("group.announceDeleted"), "success");
  } catch (e) {
    app.toastError(e, t("group.announceDeleteFail"));
  }
}

/** 当前被置顶的消息 id（按置顶版本从新到旧）。与回应同理：会话层算一次。 */
const pinnedIds = computed(() => {
  const convId = chat.activeConv;
  if (!convId) return [];
  return foldPinned(chat.messages[convId] ?? []);
});

/** 置顶条要展示的条目：只保留还能在本机找到的消息（已被清空历史的就不列了）。 */
const pinnedItems = computed(() => {
  const convId = chat.activeConv;
  if (!convId) return [];
  const list = chat.messages[convId] ?? [];
  // 先建 Map 再逐个取：原来对每个置顶 id 都 `find` 一遍，是 O(置顶数 × 消息数)。
  const byId = new Map(list.map((m) => [m.msg_id, m] as const));
  return pinnedIds.value
    .map((id) => byId.get(id))
    .filter((m): m is NonNullable<typeof m> => !!m)
    .map((m) => ({ id: m.msg_id, text: previewText(m) }));
});

/** 模板里逐行判「这条置顶了吗」：数组 `includes` 是 O(置顶数)，Set 是 O(1)。 */
const pinnedIdSet = computed(() => new Set(pinnedIds.value));

/**
 * 一行里能显示几条置顶。**移动端只给 1 条** —— 一行放三个的话每个都被压成
 * 省略号，等于三个都读不出来；桌面给 3 条。超出部分走 `+N` 展开。
 */
const visiblePinned = computed(() =>
  app.isMobile ? pinnedItems.value.slice(0, 1) : pinnedItems.value.slice(0, 3),
);
/** 「+N」的就地展开态（切换会话时收起，避免把上一次的展开带过来）。 */
const pinsExpanded = ref(false);
watch(() => chat.activeConv, () => {
  pinsExpanded.value = false;
});

/** 点置顶条：跳到那条消息（复用既有的定位机制）。 */
function gotoPinned(msgId: string) {
  const convId = chat.activeConv;
  if (!convId) return;
  void chat.locateMessageInConv(convId, msgId);
}

/** 切换置顶。菜单里的文案由 isPinned 决定。 */
function togglePin(msgId: string) {
  const convId = chat.activeConv;
  if (!convId?.startsWith("group:")) return;
  const next = !isPinned(chat.messages[convId] ?? [], msgId);
  void chat.pinMessage(convId.slice(6), msgId, next).catch((e) => {
    app.toastError(e, t("msg.pinFail"));
  });
}

/**
 * 点 chip：已点过则取消，否则添加。群与 1:1 都开放（用户 2026-09-29 需求汇总第三条）。
 *
 * 「和自己聊天」那一格刻意**不给入口**（canReact 里排掉）：后端那条自聊通路只认 text/code，
 * 让按钮亮着再报一句"暂不支持图片或文件"是把用户往错的方向支使。要放开得先改那条命令。
 */
function toggleReaction(msgId: string, emoji: string) {
  const convId = chat.activeConv;
  if (!convId) return;
  const mine = hasMyReaction(
    chat.messages[convId] ?? [],
    msgId,
    emoji,
    app.device?.device_id ?? "",
  );
  const add = !mine;
  const send = convId.startsWith("group:")
    ? chat.sendReaction(convId.slice(6), msgId, emoji, add)
    : chat.sendDmReaction(convId, msgId, emoji, add);
  void send.catch((e) => {
    app.toastError(e, t("msg.reactionFail"));
  });
}

/** 本会话能不能加回应：群、好友单聊都行，自聊不行（见 toggleReaction 上那句）。 */
const canReact = computed(() => isGroup.value || (isPeerFriend.value && !isSelfChat.value));

// ---------------- 群聊 @ ----------------
/** @ 选择选项（不含自己）：名字与消息流昵称同源（nicknameOf），插入的 @名字 必须能和渲染端对上。 */
const mentionMembers = computed(() => {
  const gid = activeGroupId.value;
  const g = gid ? chat.groups.find((x) => x.id === gid) : null;
  if (!g) return [];
  const me = app.device?.device_id;
  return g.members.filter((id) => id !== me).map((id) => ({ id, name: chat.nicknameOf(id) }));
});
/**
 * @ 渲染的**判定输入**（成员名单 + "我自己是谁"）抽到 `useMentionContext`。
 * 语义一直单源在 `utils/linkify`，缺的是输入的单一来源：任务卡与任务详情现在也要渲染
 * 同一句话里的 @，两处各算一次迟早分叉（那两个坑的具体形状记在 composable 里：
 * 自己那一项必须取本机昵称、「所有人」要补进名单）。
 */
const { mentionNames, selfMention } = useMentionContext(() => activeGroupId.value);

/**
 * 当前会话第一条未读在**本列表（已过滤）**里的下标。
 * store 侧算它时用的就是上面这个 `messages` 的同一条判据（`isRenderedInTimeline`），
 * 所以这里直接拿来用，不再二次换算 —— 坐标系只有一份（审计阶段 4 · 4.1-1）。
 */
const unreadIndex = computed(() => {
  const uj = chat.unreadJump;
  if (!uj || uj.convId !== chat.activeConv) return -1;
  return uj.index;
});

/**
 * 这一条在连续消息组里的位置 —— 与 `messageHeight` 的估算共用 `messageKinds.groupSide`。
 * 渲染端只负责把这个结果交给 MessageItem（间距 / 圆角 / 是否显示身份信息都由它决定）。
 */
/** 分组用的「发送者键」：机器人消息用它自己的 id，否则会和我自己的消息并成一组（丢头像/昵称）。 */
function senderKeyOf(m: MessageRecord): string {
  return botSenderOf(m)?.id ?? m.sender_id;
}
function groupSideAt(index: number) {
  const cur = messages.value[index];
  if (!cur) return "single" as const;
  const prev = index > 0 ? messages.value[index - 1] : null;
  const next = messages.value[index + 1] ?? null;
  const unread = unreadIndex.value;
  return groupSide({
    kind: cur.kind,
    senderId: senderKeyOf(cur),
    ts: cur.ts,
    prev: prev ? { kind: prev.kind, senderId: senderKeyOf(prev), ts: prev.ts } : null,
    next: next ? { kind: next.kind, senderId: senderKeyOf(next), ts: next.ts } : null,
    breakAbove: shouldShowTimeDivider(cur.ts, prev?.ts) || index === unread,
    breakBelow: !!next && (shouldShowTimeDivider(next.ts, cur.ts) || index + 1 === unread),
  });
}

// ---------------- 滚动 ----------------
const nearBottom = ref(true);
const exactAtBottom = ref(true);
const newMessageNotice = ref(getNewMessageNotice(chat.activeConv ?? ""));
/**
 * 「回到最新」按钮可见性：来自 VirtualList 的 `offBottom`（现算几何，跨阈值才发一次）。
 * 与 `nearBottom`（要不要贴底）分开 —— 后者在收敛窗口里会故意滞后（见 VirtualList 注释）。
 */
const showBackToLatest = ref(false);

// ---------------- 新消息进入动效 ----------------
/**
 * 正在进入的那条 `msg_id`。资格由 `computeEnteringId()` 现算，不交给 CSS 挂载时机 ——
 * 虚拟列表滚动回收 / 切会话 / prepend 历史都会重建 DOM，挂在挂载时机上会让翻旧消息逐行重放淡入。
 * 只有一个在飞的定时器：每条新追加都重置它，到点整体清空 ⇒ 不留常驻定时器。
 */
const enteringIds = ref<Set<string | number>>(new Set());
let enterTimer: ReturnType<typeof setTimeout> | null = null;
onScopeDispose(() => {
  if (enterTimer) clearTimeout(enterTimer);
  enterTimer = null;
});

function markEntering(msgId: string | number) {
  enteringIds.value = new Set([msgId]);
  if (enterTimer) clearTimeout(enterTimer);
  // 多留 40ms：动画还没收尾就摘类名，肉眼会看见跳一下
  enterTimer = setTimeout(() => {
    enterTimer = null;
    enteringIds.value = new Set();
  }, ENTER_ANIM_MS + 40);
}

// 打开会话/未读定位：优先跳到第一条未读（该消息贴视口顶部），无未读则贴底。
// 跳转后显式解除贴底：防止总高度重测的钉底把用户从未读位置拽回底部。
// unreadJump.index = -1 表示「有未读但消息还在加载、索引未知」，此时不动滚动。
watch(
  () => chat.unreadJump,
  async (uj) => {
    if (!uj || uj.convId !== chat.activeConv) return;
    if (uj.index < 0) return;
    await nextTick();
    await nextTick();
    listRef.value?.scrollToIndex(uj.index, "top");
    listRef.value?.setPinned(false);
  },
  { immediate: true },
);

// 区分 append（末尾新增）、prepend（开头插入历史）与切会话：
// - append 且（自己发的 / 已在底部）→ 贴底；prepend 不滚动（VirtualList 锚定保持位置）；
// - 切会话时重置跟踪，首屏定位交给 unreadJump / VirtualList 的 swap 逻辑，
//   不做 append 式贴底（否则缓存会话切换时会先被拽到底部，再跳未读，来回闪）。
let lastMsgId: string | number | null = null;
watch(
  () => [chat.activeConv, messages.value.length] as const,
  async ([convId], old) => {
    const [oldConvId, oldLen] = old ?? [null, 0];
    if (convId !== oldConvId) {
      // 这里还是旧会话的 DOM（消息尚未换），是保存"离开时看到的那一屏"的唯一时机。
      saveScrollPosition(oldConvId);
      if (oldConvId && oldConvId !== convId) clearNewMessageNotice(oldConvId);
      restoreScrollFor(convId);
      newMessageNotice.value = getNewMessageNotice(convId ?? "");
      lastMsgId = messages.value.at(-1)?.msg_id ?? null;
      // 有保存位置：等新消息到达后恢复；期间 VirtualList 的 swap 贴底被关掉。
      if (restoreScroll.value !== null) return;
      // 首次加载（0→N）且没有未读跳转 → 打开即贴底；有未读则等 unreadJump 定位
      if (oldLen === 0 && !(chat.unreadJump && chat.unreadJump.convId === convId)) {
        await nextTick();
        listRef.value?.scrollToBottom();
      }
      return;
    }

    if (restoreScroll.value !== null) {
      lastMsgId = messages.value.at(-1)?.msg_id ?? null;
      await applyRestoredScroll();
      return;
    }

    if (oldLen === 0) {
      if (!(chat.unreadJump && chat.unreadJump.convId === convId)) {
        await nextTick();
        listRef.value?.scrollToBottom();
      }
      lastMsgId = messages.value.at(-1)?.msg_id ?? null;
      return;
    }

    const newLast = messages.value.at(-1);
    const newLastId = newLast?.msg_id ?? null;
    const prevLastId = lastMsgId;
    const isAppend = newLastId !== null && newLastId !== lastMsgId;
    lastMsgId = newLastId;

    if (isAppend) {
      // 自己发的消息无论 nearBottom 都贴底；对方的消息仅在用户已在底部附近时贴底。
      // 用户 1.2s 内主动向上滚动过则不打扰（否则新消息会反复把人拽回底部）
      const isMine = newLast?.sender_id === app.device?.device_id;
      const willBeVisible = (isMine || exactAtBottom.value) && !listRef.value?.recentScrollUp?.();
      if (!isMine && !willBeVisible) {
        const first = messages.value[oldLen];
        const firstId = first?.msg_id ?? first?.id;
        if (firstId !== undefined && firstId !== null) {
          addNewMessageNotice(convId ?? "", String(firstId), messages.value.length - oldLen);
          newMessageNotice.value = getNewMessageNotice(convId ?? "");
        }
      } else if (willBeVisible && convId) {
        clearNewMessageNotice(convId);
        newMessageNotice.value = null;
      }
      // 进入动画与贴底用**同一个**可见性判定：看不见的行不做动效，也不许被拽回底部
      const entering = computeEnteringId({
        prevLastId,
        nextLastId: newLastId,
        prevLen: oldLen,
        nextLen: messages.value.length,
        willBeVisible,
      });
      if (entering) markEntering(entering);
      if (willBeVisible) {
        await nextTick();
        listRef.value?.scrollToBottom();
      }
    }
  },
);

// 会话切换后消息可能以同样的条数被整体替换（length 不变）⇒ 上面那条按 length 的 watch 不触发。
// 这里按**数组身份**补一条：只要有待恢复位置且新消息已经到了，就落到保存的像素处。
watch(
  () => [chat.activeConv, messages.value] as const,
  async ([convId]) => {
    if (!convId || restoreScroll.value === null || messages.value.length === 0) return;
    await applyRestoredScroll();
  },
  { flush: "post" },
);

// ---------------- 发送 ----------------
async function onSend({
  content,
  kind,
  mentionIds,
  lang,
}: {
  content: string;
  kind: MsgKind;
  mentionIds?: string[];
  lang?: string | null;
}) {
  const convId = chat.activeConv;
  if (!convId || (!isPeerFriend.value && !isSelfChat.value)) return;
  try {
    await chat.send(convId, content, kind, mentionIds, undefined, lang);
  } catch (e) {
    app.toastError(e, t("msg.sendFailed"));
  }
}

/** 粘贴图片：走 save_outgoing_image → 文件传输，data URL 不进入 SQLite。 */
async function onSendImage(file: File) {
  // ⚠️ 会话必须在**任何 await 之前**取：粘贴发生在哪个会话，图片就该发到哪个会话。
  // 旧实现是 Composer 先 await 完 FileReader 再 emit，这里读到的 `activeConv`
  // 已经是"读取期间被切走之后"的那个会话 ⇒ 图片发给了另一个人（审计阶段 4 · 4.1-5）。
  const convId = chat.activeConv;
  if (!convId || (!isPeerFriend.value && !isSelfChat.value)) return;
  try {
    // 读取与落盘都在这一侧做；`sendImage` 内部只把**发送**两段包了 try，
    // `save_outgoing_image` 的 reject（超 8MiB / 非法 MIME / 解码失败）以前会一路无人
    // 接手 —— 用户看到的就是"按了 Ctrl+V 什么也没发生"。
    const dataUrl = await fileToDataUrl(file);
    // 保留剪贴板/原图文件名（chromium 复制文件时会带原名）；裸位图没有名字时由后端给人读回落名。
    await chat.sendImage(convId, dataUrl, file.name || undefined);
  } catch (e) {
    app.toastError(e, t("msg.sendFailed"));
  }
}

// ---------------- 窗口抖动（仿 QQ） ----------------
/** 工具栏抖动按钮：发独立 nudge，不锚定任何消息，对方窗口随即抖动。 */
async function onShake() {
  const convId = chat.activeConv;
  if (!convId || !isPeerFriend.value || isGroup.value || isSelfChat.value) return;
  try {
    await chat.shakeConversation(convId);
  } catch (e) {
    app.toastError(e, t("chat.shake.failed"));
  }
}

// ---------------- 引用 / 转发 ----------------
/** 待引用消息（MessageItem 右键"引用"设置，随发送或手动取消清除）。 */
const quote = ref<{ sender: string; snippet: string; msgId: string | number } | null>(null);

/** 转发弹窗状态（MessageItem 右键"转发"设置）。文件消息带本地路径，转发即重发文件。 */
const forward = ref<{ kind: MsgKind; content: string; snippet: string; filePath?: string; msgId?: string } | null>(null);

/** 引用原消息未加载：任务引用冷加载后打开任务面板，其它消息仍走时间线定位。 */
async function resolveQuotedMessage(id: string) {
  const convId = chat.activeConv;
  if (!convId) return;
  let orig = messages.value.find((m) => String(m.msg_id ?? m.id) === id) ?? null;
  if (!orig && isGroup.value) {
    await chat.ensureGroupTodoRows(convId);
    if (chat.activeConv !== convId) return;
    orig = chat.groupTodoRows[convId]?.find((m) => String(m.msg_id ?? m.id) === id) ?? null;
  }
  const todo = orig ? parseTodo(orig) : null;
  if (todo) {
    openTasks(todo.todoId, "highlight");
    return;
  }
  await locateMessage(id);
}

/** 点击引用块定位原消息：滚动 + 短暂高亮 */
const highlightId = ref<string | number | null>(null);
let highlightTimer = 0;
/**
 * `id` 用 String 比较：msg_id 是字符串，但历史数据/乐观记录里可能是数字 id，
 * 宽松比较能同时覆盖"引用定位"与"搜索定位"两条来源。
 *
 * ⚠️ 目标**不在已加载范围**时要先向上翻历史（与搜索定位同一口径，见下面的 `locateRequest`）：
 * 引用的往往是几十上百条之前的消息，而列表只加载了最近一页 ⇒ 直接找会找不到、只弹一句
 * "原消息在更早的历史里"，用户看到的就是"定位不对/点了没反应"（用户 2026-09-21）。
 */
async function locateMessage(id: string | number) {
  const convId = chat.activeConv;
  if (!convId) return;
  const target = String(id);
  const find = () => messages.value.findIndex((m) => String(m.msg_id ?? m.id) === target);
  let idx = find();
  let guard = 0;
  let loaded = false;
  try {
    while (idx < 0 && guard < 20) {
      guard += 1;
      const before = messages.value.length;
      await chat.loadMoreMessages(convId);
      if (chat.activeConv !== convId) return;
      if (messages.value.length === before) break; // 没有更早的历史了
      loaded = true;
      idx = find();
    }
  } catch {
    // 翻页失败已有顶部可重试提示（store 记录）；定位这条路径只需停下并说清原因，
    // 不再把异常抛进事件处理器变成 unhandled rejection。
    app.toast(t("chat.history.loadFail"), "info");
    return;
  }
  if (chat.activeConv !== convId) return;
  if (idx < 0) {
    app.toast(t("chat.toast.originalEarlier"), "info");
    return;
  }
  // ⚠️ 刚翻过页 ⇒ **必须等历史渲染进列表再滚**：`loadMoreMessages` 返回时 DOM 还是旧布局，
  //    此刻滚过去会被旧 scrollHeight 夹住 ⇒ 落点偏（用户 2026-09-21：「定位还是错的」，
  //    引用的往往是几十条之前的消息，走的正是这条路径）。与搜索定位同一口径：两次 nextTick。
  if (loaded) {
    await nextTick();
    await nextTick();
  }
  listRef.value?.scrollToIndex(idx, "top");
  listRef.value?.setPinned(false);
  highlightId.value = id;
  window.clearTimeout(highlightTimer);
  highlightTimer = window.setTimeout(() => (highlightId.value = null), 1600);
}

function locateFirstNewMessage() {
  const notice = newMessageNotice.value;
  if (!notice) return;
  clearNewMessageNotice(notice.convId);
  newMessageNotice.value = null;
  void locateMessage(notice.firstMsgId);
}

// 搜索命中定位：store 侧已把会话打开并（必要时逐页）把目标消息加载进来，
// 这里只负责滚动 + 高亮，然后立即清掉请求，避免下次切会话时重复触发。
watch(
  () => chat.locateRequest,
  async (req) => {
    if (!req || req.convId !== chat.activeConv) return;
    await nextTick();
    await nextTick();
    locateMessage(req.msgId);
    chat.clearLocateRequest();
  },
  { immediate: true },
);

/**
 * 单条转发。
 *
 * 确认之后才走到这里（ForwardModal 只选目标，不发送）。失败时**保留选择与弹窗**：
 * 错误写进 `forwardError` 由弹窗展示，父级不关弹窗，用户可原目标重试或改选/取消。
 */
async function doForward(convId: string) {
  const f = forward.value;
  if (!f || forwarding.value) return;
  // 确认时按当前会话消息重新校验源：原消息撤回/被删/内容变化后旧请求立即失效。
  if (f.msgId && !messages.value.some(m => m.msg_id === f.msgId && m.kind === f.kind && m.content === f.content)) {
    forwardError.value = t("favorite.msgGone");
    app.toast(forwardError.value, "info");
    return;
  }
  forwarding.value = true;
  forwardError.value = "";
  try {
    // 媒体（文件 + 图片）按本地路径重发一遍；判据只在 `isTransferKind` 一处。
    if (isTransferKind(f.kind)) {
      if (isStickerMeta(parseFileMeta(f.content)) && f.msgId) {
        const sent = await chat.forwardStickerTo(convId, String(f.msgId));
        if (sent === null) {
          forwardError.value = t("chat.toast.forwardFail");
          return;
        }
        forward.value = null;
        return;
      }
      // 文件转发＝按本地路径把文件重发一遍（内容 JSON 只是元信息，直接转发会指向本机路径）。
      // 显示名取原消息 content.name：路径很可能是托管副本 `file-<uuid>`，不能拿它当文件名。
      if (!f.filePath) {
        forwardError.value = t("chat.toast.fileNotForward");
        app.toast(forwardError.value, "info");
        return;
      }
      const displayName = parseFileMeta(f.content)?.name;
      if (convId.startsWith("group:")) {
        const sent = await chat.sendGroupFileTo(convId.slice(6), f.filePath, f.msgId, displayName);
        if (sent === null) {
          forwardError.value = t("chat.toast.forwardFail");
          return;
        }
      } else {
        const sent = await chat.sendFileTo(convId, f.filePath, f.msgId, undefined, displayName);
        if (sent === null) {
          forwardError.value = t("chat.toast.forwardFail");
          return;
        }
      }
    } else {
      await chat.send(convId, f.content, f.kind);
    }
    // 成功才关闭弹窗（父级持有 `forward`；失败保留弹窗与已选目标）。
    forward.value = null;
  } catch (e) {
    forwardError.value = t("chat.toast.forwardFail");
    app.toastError(e, t("chat.toast.forwardFail"));
  } finally {
    forwarding.value = false;
  }
}

/**
 * 转发弹窗的落地入口：**单条**走原有路径，**多选**按用户选的模式走批量。
 *
 * 为什么用一个入口而不是两个 `@pick`：弹窗只有一个，来源却有两处（单条转发 / 多选转发），
 * 各绑一个 handler 就得在模板里写 `forward ? a : b` 这种判据 —— 而判据一旦写错，
 * 表现是"多选转发只发了第一条"（`forward` 恰好也非空时）。这里只判一次。
 */
function onForwardPick(convId: string, mode: "per-message" | "merged") {
  if (forwarding.value) return;
  forwardError.value = "";
  // 确认时重新校验目标：群解散/退群/切账号后旧会话从列表消失，不能再按旧 id 发出去。
  if (!chat.conversations.some((c) => c.id === convId)) {
    forwardError.value = t("msg.forwardTargetGone");
    app.toast(forwardError.value, "error");
    return;
  }
  if (forwardSelection.value) return doBatchForward(convId, mode);
  return doForward(convId);
}

/**
 * 收藏一条消息。
 *
 * 页面只负责"提示"，内容与媒体副本全在后端决定（见 `add_favorite`）：
 * 前端连 content 都不传，避免收藏夹里存进一份与消息记录不一致的副本。
 * 返回值区分"新收藏"与"早就收过" —— 重复点收藏不该静默无反应，用户会以为没生效。
 */
async function doFavorite(msgId: string) {
  const convId = chat.activeConv;
  if (!convId) return;
  try {
    const added = await chat.addFavorite(msgId, convId);
    app.toast(t(added ? "favorite.added" : "favorite.already"), added ? "success" : "info");
  } catch (e) {
    app.toastError(e, t("favorite.addFail"));
  }
}

// ---------------- 多选（微信式批量操作：转发 / 收藏 / 删除） ----------------
/**
 * 多选态与已选集合放在**会话层**（这里是唯一持有整条消息列表的地方）。
 *
 * 为什么不放在 `MessageItem` 里：VirtualList 会回收滚出视口的行，每条消息各自的 `ref`
 * 一旦被回收，勾选态就丢了；而"已选 N 条"的计数、底部操作条、批量动作也都需要同一份状态。
 */
const multiSelect = ref(false);
const selectedIds = ref<Set<string>>(new Set());
const selectedCount = computed(() => selectedIds.value.size);
/** 转发提交中：锁定确认按钮/弹窗关闭，双击或连点只发一次。 */
const forwarding = ref(false);
/** 最近一次确认的失败原因（保留在弹窗里，成功关闭时清空）。 */
const forwardError = ref("");
/** 多选转发：已选内容先存下来，选完会话再决定逐条还是合并。 */
const forwardSelection = ref<MessageRecord[] | null>(null);
/**
 * 多选转发时**已经在操作条上定好**的转发方式（`null` = 还没定，走弹窗里的老流程）。
 * 与 `forwardSelection` 同生命周期：关掉弹窗/转发完就一起清掉。
 */
const forwardMode = ref<"per-message" | "merged" | null>(null);
/** 合并转发详情弹窗的载荷（null = 未打开）。 */
/** 打开的合并转发卡片详情：content 是快照载荷；senderId 是**卡片发送者**，
 *  卡片里的图片按需拉取（ADR-0019 Phase 3）就以他为对端 —— 多数情况他就是字节持有者
 *  （自己转发的图自己有）。不做全网广播式查找（会把"拥有即授权"变成对全在线节点扫描）。 */
const openMerge = ref<{ content: string; senderId: string } | null>(null);
/** 批量删除的二次确认（本地删除不可逆）。 */
const confirmBatchDelete = ref(false);
/** 自聊右键/长按「删除」的单条二次确认（记下 msg_id + 所属会话，确认时不被切换会话带偏）。 */
const pendingDeleteOne = ref<{ msgId: string; convId: string } | null>(null);

function enterMultiSelect(msgId: string) {
  // 微信：从某条消息进入多选时**那一条默认已选中**（否则用户还得再点一下）
  multiSelect.value = true;
  selectedIds.value = new Set([msgId]);
  quote.value = null; // 多选与"引用草稿"是两种意图，不要叠在一起
  app.setMultiSelectActive(true); // 移动端据此隐藏底部 Tab 栏
}

function exitMultiSelect() {
  multiSelect.value = false;
  selectedIds.value = new Set();
  forwardSelection.value = null;
  forwardMode.value = null;
  forwardError.value = "";
  confirmBatchDelete.value = false;
  app.setMultiSelectActive(false);
}

/**
 * ESC 退出多选（用户 2026-09-21：「我按 ESC 没取消选中啊」——多选是一键进入的，就该能一键退出）。
 *
 * 挂 window 而不是容器：多选态下焦点可能在选中覆盖层按钮、气泡里的链接或输入框里，
 * 容器收不到这个键。监听常驻、只在多选态动作，所以不影响其它页面。
 *
 * 三层"不抢"的判据：① 已经有人处理过（`defaultPrevented`，如引用菜单）；
 * ② 别的浮层正开着（右键菜单/表情面板走 `popupRegistry`，转发与删除确认是本组件的两个弹窗）
 * —— 那一次 ESC 归它们，再按一次才退多选；③ 本来就 0 条选中也照样退（"退出"是纯 UI 动作）。
 */
function onGlobalKey(e: KeyboardEvent) {
  if (e.key !== "Escape" || e.defaultPrevented || !multiSelect.value) return;
  if (activePopupKey() !== null || forward.value || confirmBatchDelete.value || pendingDeleteOne.value !== null) return;
  // 这一发 Esc 归多选态：调用 preventDefault，桌面窗口的 Esc 协调器据此不再关窗口。
  e.preventDefault();
  exitMultiSelect();
}

// 键盘挂法交给 VueUse（组件作用域自动解绑）：这条是"挂载即终身、气泡相位、无条件摘挂"那一类，
// 手写配对少一处 ⇒ 见报告 §6.72 的三条边界。
useEventListener(window, "keydown", onGlobalKey);

function toggleSelect(msgId: string) {
  const next = new Set(selectedIds.value);
  if (next.has(msgId)) next.delete(msgId);
  else next.add(msgId);
  selectedIds.value = next;
}

/** 已选消息，**按会话内顺序**（勾选顺序不该影响合并卡片里的先后）。 */
const selectedMessages = computed(() => messages.value.filter((m) => selectedIds.value.has(m.msg_id)));

/** 合并转发卡片里"谁说的"：自己用本机昵称，别人用好友/群成员昵称。 */
function senderOf(rec: MessageRecord): string {
  const myId = app.device?.device_id;
  if (myId && rec.sender_id === myId) return app.device?.nickname || t("common.me");
  return chat.nicknameOf(rec.sender_id);
}

/** 文件消息的本地路径（内容 JSON 里的 `path`；乐观消息可能还没有）。 */
function filePathOf(rec: MessageRecord): string {
  try {
    return (JSON.parse(rec.content) as { path?: string }).path ?? "";
  } catch {
    return "";
  }
}

/**
 * 逐条转发一条：**媒体（图片 / 文件）按本地路径重走传输链路**，其余按内容重发。
 *
 * 图片必须和文件走同一条路子，不能只做 `file` 分支：两者的 `content` 都只是**元信息**
 * （`{name,size,subtype,path,…}`），其中的 `path` 是**本机**落盘路径。把 content 原样
 * 复制进新消息，接收方拿到的就是一条指向别人磁盘的路径 —— 后端 `resolve_media_path`
 * 的安全校验必然判 Gone，图片于是显示成「已被清理」/空白（用户 2026-09-17 报的
 * "图片多选的预览有问题"）。重走传输链路则由后端重建元信息：
 * `classify_file_subtype(name)` 判回 `kind="image"`，path 换成**接收方自己的**落盘路径。
 */
async function forwardOne(convId: string, m: MessageRecord): Promise<SendAttempt> {
  // 每条都带一份对账探针：失败时据此判断“明确失败 / 已入账 / 未知”（P1-06）。
  const probe: SendProbe = { convId, transport: "unknown" };
  if (isTransferKind(m.kind)) {
    if (isStickerMeta(parseFileMeta(m.content))) {
      probe.transport = "sticker";
      const sent = await chat.forwardStickerTo(convId, m.msg_id, probe);
      return sent !== null ? { ok: true, probe } : { ok: false, probe, error: probe.error };
    }
    const path = filePathOf(m);
    if (!path) {
      app.toast(t(m.kind === "image" ? "chat.toast.imageNotForward" : "chat.toast.fileNotForward"), "info");
      // 本地就判定没有可发路径：写库前拒绝，属于明确失败（可重试）。
      probe.transport = convId.startsWith("group:") ? "group-file" : "file";
      probe.definite = true;
      return { ok: false, probe };
    }
    // 显示名取原消息 content.name（路径是 sent/downloads 托管副本，basename 可能是 uuid）。
    const displayName = parseFileMeta(m.content)?.name;
    // `msg_id` 随行：后端用它要求「这条路径归这条消息」（与单条转发、右键菜单同一个闸）。
    // 此前只在这条批量路径上漏传 ⇒ 同一份越权判据在两条入口上宽严不一（2026-10-29 审计 DUP-02）。
    if (convId.startsWith("group:")) {
      probe.transport = "group-file";
      const sent = await chat.sendGroupFileTo(convId.slice(6), path, m.msg_id, displayName, probe);
      return sent !== null ? { ok: true, probe } : { ok: false, probe, error: probe.error };
    }
    probe.transport = "file";
    const sent = await chat.sendFileTo(convId, path, m.msg_id, undefined, displayName, probe);
    return sent !== null ? { ok: true, probe } : { ok: false, probe, error: probe.error };
  }
  probe.transport = "text";
  try {
    await chat.send(convId, m.content, m.kind, undefined, undefined, undefined, probe);
    return { ok: true, probe };
  } catch (e) {
    return { ok: false, probe, error: e };
  }
}

/**
 * 失败发送的本地对账（P1-06）：按 `local_id` 查目标会话的本地发送记录。
 * 查到 = 后端其实已经入账（invoke 只是回包丢了）⇒ 不能再发；查不到 = 明确失败；
 * 查询本身失败 = 未知 ⇒ 保守不重试（见 `forwardGuard.ts`）。
 *
 * ⚠️ 必须用 `getLatestMessages`（取最新一页）而不是 `getMessages`：后者按 seq 升序从最旧开始，
 * 长会话里新发出的那条根本不在第一页，会把“已入账”误判成“没发出去”再重发一次。
 */
async function reconcileForward(probe: SendProbe): Promise<ReconcileVerdict> {
  return reconcileForwardSend(probe, async (targetConv, localId) => {
    const rows = await api.getLatestMessages(targetConv, 500);
    return rows.find((r) => r.local_id === localId) ?? null;
  });
}

/**
 * 多选转发：**转发方式先选**（操作条上就是「逐条转发 / 合并转发」两个按钮），
 * 进弹窗只剩"选会话"这一步。
 *
 * 用户 2026-09-21：「桌面版的合并转发和逐条转发放在外面，不要先转发再选合并转发还是逐条转发」
 * —— 旧流程是 [转发] → 弹窗 → 选会话 → 再选方式，四步；现在方式在条上直选，弹窗直接落定。
 */
function startBatchForward(mode: "per-message" | "merged") {
  if (!selectedCount.value) return;
  forwardError.value = "";
  forwardMode.value = mode;
  forwardSelection.value = selectedMessages.value;
}

/**
 * 多选转发：`per-message` = 逐条（媒体会真的重发）；`merged` = 合并成一张聊天记录卡片
 * （媒体只带元信息，见 `buildMergePayload` 的说明）。
 */
async function doBatchForward(convId: string, mode: "per-message" | "merged") {
  const items = forwardSelection.value ?? [];
  if (!items.length || forwarding.value) return;
  // 确认时先整批校验一次（沿用既有语义）：任一来源已撤回/删除/变化 ⇒ 整批不发，保留选择让用户重新确认。
  // 之后循环里每条发送前还会再校验一次，覆盖“第一条等待期间第二条被撤回”的竞态。
  if (items.some((m) => forwardSourceConflict(m, messages.value))) {
    forwardError.value = t("favorite.msgGone");
    app.toast(forwardError.value, "info");
    return;
  }
  if (mode === "merged" && items.length > MAX_MERGE_ITEMS) {
    forwardError.value = t("multi.tooMany", { n: MAX_MERGE_ITEMS });
    app.toast(forwardError.value, "error");
    return;
  }
  forwarding.value = true;
  forwardError.value = "";
  try {
    if (mode === "merged") {
      const title = isGroup.value
        ? t("merge.titleGroup")
        : t("merge.titleSingle", { name: chat.activeConversation?.name ?? "" });
      // 合并卡片只发一次：发送前由 runMergedForward 逐条重验来源，载荷在校验通过后才构建。
      const result = await runMergedForward({
        convId,
        items,
        getCurrentMessages: () => messages.value,
        send: async () => {
          const probe: SendProbe = { convId, transport: "text" };
          try {
            const payload = buildMergePayload(items, title, senderOf);
            await chat.send(convId, payload, "merge", undefined, undefined, undefined, probe);
            return { ok: true, probe };
          } catch (e) {
            probe.error = e;
            return { ok: false, probe, error: e };
          }
        },
        reconcile: reconcileForward,
      });
      if (result.status === "sent") {
        exitMultiSelect();
        return;
      }
      if (result.status === "skipped") {
        forwardError.value = t("favorite.msgGone");
        app.toast(forwardError.value, "info");
        return;
      }
      if (result.status === "failed") {
        // 明确失败：保留选择与弹窗，允许原目标重试（只重发这一张卡片）。
        forwardError.value = t("chat.toast.forwardFail");
        if (result.error) app.toastError(result.error, forwardError.value);
        else app.toast(forwardError.value, "error");
        return;
      }
      // 未知结果：已只发送过一次，绝不再把“可重试”的弹窗留在界面上；收起选择并说明状态未知。
      exitMultiSelect();
      app.toast(t("msg.stateUnknown"), "error");
      return;
    }

    // 逐条转发：每条实际发送前重新校验来源；中途失败不回滚已成功的条目，也绝不整批重发。
    // 成功项移出选择；明确失败项保留（弹窗保持打开，重试只发这些）；未知项保守不重试。
    const { sent, failed, skipped, unknown, firstError } = await runPerMessageForward({
      convId,
      items,
      getCurrentMessages: () => messages.value,
      sendOne: (m) => forwardOne(convId, m),
      reconcile: reconcileForward,
    });
    const leftovers = [
      skipped.length ? t("favorite.msgGone") : "",
      unknown.length ? t("msg.stateUnknown") : "",
    ].filter(Boolean);

    if (failed.length > 0) {
      forwardSelection.value = failed;
      forwardMode.value = mode;
      selectedIds.value = new Set(failed.map((m) => m.msg_id));
      const partial = t("msg.forwardPartial", { ok: sent.length, fail: failed.length });
      // 未知/已跳过的条目不在重试选择里；把原因一并写进弹窗的错误档，避免用户误以为只剩失败项。
      forwardError.value = leftovers.length
        ? `${partial}${t("common.sep.semicolon")}${leftovers.join(t("common.sep.comma"))}`
        : partial;
      if (firstError) app.toastError(firstError, partial);
      else app.toast(partial, "error");
      return;
    }

    // 没有明确失败项：全部成功/已入账/已跳过/未知，都不该再留重试入口。
    exitMultiSelect();
    if (unknown.length > 0) {
      app.toast(t("msg.stateUnknown"), "error");
    } else if (skipped.length > 0) {
      app.toast(t("favorite.msgGone"), "info");
    }
  } catch (e) {
    forwardError.value = t("chat.toast.forwardFail");
    app.toastError(e, t("chat.toast.forwardFail"));
  } finally {
    forwarding.value = false;
  }
}

/** 批量收藏：逐条落库（后端幂等），结果按"新增 / 已在收藏 / 失败"分别报出来。 */
async function batchFavorite() {
  const convId = chat.activeConv;
  if (!convId || !selectedCount.value) return;
  const ids = selectedMessages.value.map((m) => m.msg_id);
  try {
    const r = await chat.addFavorites(ids, convId);
    const parts = [t("multi.favoriteDone", { n: r.added })];
    if (r.already) parts.push(t("multi.favoriteAlready", { n: r.already }));
    if (r.failed) parts.push(t("multi.favoriteFailed", { n: r.failed }));
    app.toast(parts.join(t("common.sep.comma")), r.failed ? "error" : "success");
    exitMultiSelect();
  } catch (e) {
    app.toastError(e, t("favorite.addFail"));
  }
}

/** 批量删除（本地删除，微信语义：对方那边照常保留）。 */
async function doBatchDelete() {
  confirmBatchDelete.value = false;
  const convId = chat.activeConv;
  if (!convId || !selectedCount.value) return;
  const ids = selectedMessages.value.map((m) => m.msg_id);
  try {
    const n = await chat.deleteMessages(convId, ids);
    // 自聊只有本机一份记录，没有「对方仍可见」；别把单聊/群聊的提示套过来。
    app.toast(t(isSelfChat.value ? "multi.deletedSelf" : "multi.deleted", { n }), "success");
    exitMultiSelect();
  } catch (e) {
    app.toastError(e, t("multi.deleteFail"));
  }
}

/** 自聊消息右键/长按「删除」：先二次确认，再按同样本地删除路径落库。 */
function askDeleteSingle(msgId: string) {
  const convId = chat.activeConv;
  if (!convId) return;
  pendingDeleteOne.value = { msgId, convId };
}

async function confirmDeleteSingle() {
  const pending = pendingDeleteOne.value;
  pendingDeleteOne.value = null;
  if (!pending) return;
  try {
    const n = await chat.deleteMessages(pending.convId, [pending.msgId]);
    app.toast(t(isSelfChat.value ? "multi.deletedSelf" : "multi.deleted", { n }), "success");
  } catch (e) {
    app.toastError(e, t("multi.deleteFail"));
  }
}

/** 统一发送文件：自动路由（直连优先，弱网/无直连自动中继），无需用户选择。 *  群聊会话走群文件链路（send_group_file：Offer → Chunk → Done → CompleteAck）。 */
async function sendOneFile(convId: string, picked: string) {
  if (convId.startsWith("group:")) {
    const gid = convId.slice(6);
    if (!gid) return;
    await chat.sendGroupFileTo(gid, picked);
  } else {
    await chat.sendFileTo(convId, picked);
  }
}

async function attachFile() {
  const convId = chat.activeConv;
  if (!convId) return;
  if (!isGroup.value && !isPeerFriend.value && !isSelfChat.value) return;
  // multiple: true → 支持一次选多个文件（用户 2026-09-19：「只能一个一个发」）
  const pickedRaw = await openDialog({ multiple: true });
  // Tauri plugin-dialog 的 open 在 multiple=true 时返回 string[]，false 时返回 string；
  // 统一成数组处理，单次/多次走同一条发送逻辑。
  const pickedList: string[] = Array.isArray(pickedRaw) ? pickedRaw : pickedRaw ? [pickedRaw] : [];
  if (pickedList.length === 0) return;
  // 🟦 并发限制 2：Android ART heap 通常只有 256MB，一个 10MB 文件 import + sha256 + send
  // 全链路同时占 ~40MB，并发 3 很容易 OOM（真机：5 张图一起发直接 FATAL OutOfMemoryError）。
  // 并发 2 是 WhatsApp/Telegram 国产 Android 版的保守值，iOS 版可以并发 4+（512MB+ heap）。
  const CONCURRENCY = 2;
  let cursor = 0;
  const workers = Array.from(
    { length: Math.min(CONCURRENCY, pickedList.length) },
    async () => {
      while (cursor < pickedList.length) {
        const i = cursor++;
        try {
          // ⚠️ Android 的选择器给的是 `content://` URI，直接丢给后端发送必然失败
          //（`std::fs` 打不开 URI）—— 这个命令在安卓上把它复制进缓存并返回真实路径，桌面端原样返回。
          const local = await api.importPickedFile(pickedList[i]);
          await sendOneFile(convId, local);
        } catch (e) {
          // 单个失败不阻塞其余 — 后端 send_file 会把失败消息写入 failed 状态
          // （见 useChatStore.sendFileTo 的 catch），用户能看到哪一条失败了。
          console.error(`[attachFile] #${i} failed:`, e);
        }
      }
    },
  );
  await Promise.allSettled(workers);
}

// ---------------- 拖拽文件发送 ----------------
// 用 Tauri 的**原生**拖拽事件，而不是 HTML5 drag：WebView 里的 HTML5 drag 拿不到真实文件路径
// （File 对象没有 path），而 Tauri 的 drag-drop 直接给绝对路径，正好接上 sendPastedFiles。
const chatPanelRef = ref<HTMLElement | null>(null);
const fileDragOver = ref(false);
const dragDropScope = createInitScope();
/**
 * 拖着文件停在面板上时待确认的那批（负责人 2026-10-29：多文件/单文件都要先弹窗确认）。
 * `files` 是后端 stat 出来的（大小/是否目录），确认框直接照它渲染。
 */
/**
 * 拖拽发送的整条链路（读元数据 → 冻住发给谁 → 确认 → 逐条发）住在 `useDropSend`：
 * 左栏的会话列表用的是同一份，两处各写一遍迟早会长出两套行为。
 */
const drop = useDropSend();
/** 模板只解包**顶层** ref ⇒ 这三个必须解构出来（直接写 `drop.body` 会拿到 ComputedRef）。 */
const dropPending = drop.pending;
const dropBody = drop.body;
const dropItems = drop.items;
/** 这一批拖入正在读元数据/归一化 HEIC（此时 pending 还没落值）⇒ 后续拖入不覆盖。 */
let dropStaging = false;

/**
 * 拖拽位置是否落在**整个聊天面板**上（含标题栏）。
 * 量纲换算只在 `utils/dropPoint` 一处 —— macOS 给的是点（不除 DPR），Windows 是物理像素（除）。
 */
function isOverChatPanel(pos: { x: number; y: number }) {
  const el = chatPanelRef.value;
  if (!el) return false;
  const r = el.getBoundingClientRect();
  const { x, y } = dropPointToCss(pos, { mac: isMac, dpr: window.devicePixelRatio || 1 });
  return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
}

/** 准入条件与附件按钮一致：好友单聊 / 群聊 / 自聊都允许拖进来发；且群任务表单没在接拖放。 */
function canDropInto() {
  // 群任务表单的图片投放区命中时，拖放归它（否则同一份文件既进任务又被当聊天附件发出去）
  return !!chat.activeConv && (isGroup.value || isPeerFriend.value || isSelfChat.value) && !app.boardDropActive;
}

onMounted(() => {
  // 从别的 tab / 覆盖层回来：组件重新挂载，消息可能已在缓存里（没有 length/数组变化）
  // ⇒ 主动恢复一次保存的位置；没有保存位置就是普通首开。
  restoreScrollFor(chat.activeConv);
  if (messages.value.length > 0) void applyRestoredScroll();
  if (app.isMobile) return; // 拖拽是桌面端行为
  void getCurrentWebview()
    .onDragDropEvent((event) => {
      const p = event.payload;
      if (p.type === "enter" || p.type === "over") {
        fileDragOver.value = canDropInto() && isOverChatPanel(p.position);
        return;
      }
      if (p.type === "drop") {
        const droppedHere = fileDragOver.value;
        fileDragOver.value = false;
        if (!droppedHere || p.paths.length === 0) return;
        void stageDroppedFiles(p.paths);
        return;
      }
      fileDragOver.value = false; // leave
    })
    .then((un) => dragDropScope.onDispose(un));
});

onBeforeUnmount(() => dragDropScope.dispose());

/**
 * 拖进来的文件先**停在确认框**上（负责人 2026-10-29：拖拽发送必须有弹窗提醒 + 二次确认）。
 * 落点与文案在这里定（"发给当前会话"），其余在全仓唯一的 `useDropSend` 里。
 */
async function normalizeHeicPaths(paths: string[]): Promise<string[]> {
  const normalized: string[] = [];
  for (const path of paths) {
    try {
      normalized.push(await api.normalizeHeicPath(path));
    } catch (e) {
      app.toastError(e, t("chat.composer.heicConvertFail"));
    }
  }
  return normalized;
}

function stageDroppedFiles(paths: string[]) {
  // 确认框还开着（或上一批正在读元数据）时，第二次拖入不得静默替换待发送清单与目标。
  if (dropStaging || dropPending.value) return;
  const convId = chat.activeConv;
  if (!convId) return;
  // 目标与文案在拖入那一刻冻结：HEIC 转换/读元数据期间切会话不能改投另一个聊天。
  const body = isGroup.value
    ? t("chat.dropConfirmGroup", { name: conv.value?.name ?? "", n: memberCount.value })
    : t("chat.dropConfirmPeer", { name: conv.value?.name ?? "" });
  dropStaging = true;
  void normalizeHeicPaths(paths).then(async (normalized) => {
    if (normalized.length === 0) return;
    await drop.stage(normalized, { convId, body });
  }).catch(() => {
    /* 读元数据失败由 stage 自己处理/提示；这里只保证不留下卡住的 staging 标志 */
  }).finally(() => {
    dropStaging = false;
  });
}

/** 输入框粘贴文件（资源管理器复制后 Ctrl+V，微信式）：按真实路径直接走发送链路。 */
function sendPastedFiles(paths: string[]) {
  const convId = chat.activeConv;
  if (!convId) return;
  void normalizeHeicPaths(paths).then((normalized) => {
    if (normalized.length > 0) void drop.sendFiles(convId, normalized);
  });
}

/**
 * 拖拽确认发送前再校验一次冻结的接收目标：目标会话已失效（退群/解好友/切账号）时
 * 不发送、不改投当前聊天，保留待发送清单并提示重新选择/取消。
 */
function confirmDrop() {
  const batch = drop.pending.value;
  if (!batch) return;
  if (!chat.conversations.some((c) => c.id === batch.target.convId)) {
    app.toast(t("msg.forwardTargetGone"), "error");
    return;
  }
  drop.confirm();
}

/**
 * 头部那颗低调的「从群里补齐历史消息」按钮（负责人 2026-10-16 追加：老成员也要能自己点一下）。
 *
 * 这里只做两件事：确认当前确实是一个群会话、把群 id 交给 store。裁决文案与提示都在 store 里 ——
 * 组件里再写一份就会有两套话术，而这个文件里已经有一份横幅文案了（`groupHistoryText`）。
 */
async function onSyncGroupHistory() {
  const id = chat.activeConv;
  if (!id || !id.startsWith("group:")) return;
  try {
    await chat.syncGroupHistoryNow(id.slice("group:".length));
  } catch (e) {
    app.toastError(e, t("chat.groupHistory.error"));
  }
}

/** 当前会话的翻页失败原因（store 记录；失败不再变成 unhandled rejection）。 */
const historyError = computed(() => chat.historyLoadErrors[chat.activeConv ?? ""] ?? "");
const historyBusy = ref(false);
const historyShowLoading = ref(false);
let historyLoadingTimer = 0;
/** 失败后的自动重试退避：滚动触顶每帧都会 emit，不挡就会对着同一个坏 IPC 打满。 */
let historyRetryAt = 0;

/** 触顶加载更早的历史消息。 */
async function onLoadMore() {
  const convId = chat.activeConv;
  if (!convId || historyBusy.value || Date.now() < historyRetryAt) return;
  historyBusy.value = true;
  historyLoadingTimer = window.setTimeout(() => {
    historyShowLoading.value = true;
  }, 180);
  try {
    await chat.loadMoreMessages(convId);
  } catch {
    // 原因已由 store 写进 historyLoadErrors；这里只负责退避，顶部会出现「重试」。
    historyRetryAt = Date.now() + 1500;
  } finally {
    historyBusy.value = false;
    historyShowLoading.value = false;
    if (historyLoadingTimer) {
      window.clearTimeout(historyLoadingTimer);
      historyLoadingTimer = 0;
    }
  }
}

/** 顶部「重试」：清掉失败标记与退避，立刻再翻一页。 */
function retryHistory() {
  const convId = chat.activeConv;
  if (!convId) return;
  chat.clearHistoryError(convId);
  historyRetryAt = 0;
  void onLoadMore();
}
</script>

<template>
  <div
    ref="chatPanelRef"
    data-lang-menu-boundary
    class="relative flex h-full flex-col bg-[var(--gosslan-chat)]"
    :class="{ 'gosslan-shake': shaking }"
    @animationend="onShakeAnimEnd"
  >
    <ChatHeader
      :conv="conv"
      :is-group="isGroup"
      :is-self="isSelfChat"
      :online="online"
      :device-type="deviceType"
      :peer-version-newer="peerVersionNewer"
      :link-state="linkState"
      :member-count="memberCount"
      :show-back="app.isMobile"
      :unread-total="chat.totalUnread"
      @back="onBackToList"
      @open-profile="conv && openSenderProfile(conv.id)"
      @open-members="membersOpen = true"
      @open-files="filesOpen = true"
      :history-syncing="groupHistoryBusy"
      :show-sync-history="showSyncHistory"
      :tasks-opening="tasksOpening"
            :open-tasks="openTasksForActive"
      @open-tasks="openTasks()"
      @sync-history="onSyncGroupHistory"
      @open-share="emit('open-share')"
    />

    <!-- 好友身份密钥变更横幅（对方卸载重装等合法换钥）：候选只在后端通过**新私钥 Hello
         自验签**后登记，但自验签只证明"持有新私钥"，是不是本人必须用户带外确认。
         两个出口都在聊天界面就地解决，替代旧的"删掉好友重新加、还得重启"：
         确认是本人 → 同步新密钥（覆盖 friends 绑定 + 清内存旧绑定，下一次 Hello 即恢复）；
         无法确认 → 删除好友。候选由后端登记/清除（删好友/对方解除关系自动消失），前端只读。 -->
    <div
      v-if="keyRotation"
      class="mx-2 mt-1 flex shrink-0 items-start gap-2 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-warning-soft)] bg-[color-mix(in_srgb,var(--gosslan-warning)_8%,transparent)] px-3 py-2"
    >
      <Icon name="shield-alert" class="mt-0.5 h-4 w-4 shrink-0 text-[var(--gosslan-warning-ink)]" aria-hidden="true" />
      <div class="min-w-0 flex-1">
        <p class="text-meta leading-snug text-[var(--gosslan-text)]">
          {{ t("friend.keyRotated.banner", { name: keyRotation.nickname }) }}
        </p>
        <div class="mt-1.5 flex flex-wrap gap-2">
          <button
            type="button"
            class="tap-safe inline-flex items-center gap-1 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-primary-active)] px-2.5 py-1 text-meta text-[var(--gosslan-on-primary)] transition hover:bg-[var(--gosslan-primary-hover)]"
            @click="syncKeysOpen = true"
          >
            <Icon name="key-round" class="h-3 w-3" aria-hidden="true" />
            {{ t("friend.keyRotated.sync") }}
          </button>
          <button
            type="button"
            class="tap-safe inline-flex items-center gap-1 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-2.5 py-1 text-meta text-[var(--gosslan-danger-ink)] transition hover:bg-[var(--gosslan-hover)]"
            @click="removeKeyPeerOpen = true"
          >
            <Icon name="trash2" class="h-3 w-3" aria-hidden="true" />
            {{ t("friend.keyRotated.remove") }}
          </button>
        </div>
      </div>
    </div>

    <!-- 群历史同步中（新成员入群后后端自动补，见 Rust network/group_history.rs）。
         刻意做成一条细横幅：不弹窗、不挡输入框、不收键盘焦点 —— 需求要的是
         "可以有提示"且"别让用户感觉到卡顿"，所以这一条既不能是模态，也不能每秒重画。
         `role=status` + `aria-live=polite`：读数在变，但读屏软件不会打断用户在做的事。 -->
    <div
      v-if="groupHistory"
      class="mx-2 mt-1 flex shrink-0 items-center gap-2 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-3 py-1.5"
      role="status"
      aria-live="polite"
    >
      <Spinner
        class="text-[var(--gosslan-accent-ink)]"
        size-class="h-3.5 w-3.5"
        decorative
      />
      <div class="min-w-0 flex-1">
        <p
          class="truncate text-meta leading-snug text-[var(--gosslan-text-2)]"
          :title="groupHistoryText"
        >
          {{ groupHistoryText }}
        </p>
        <div
          v-if="groupHistoryPercent !== null"
          class="mt-1 h-1 overflow-hidden rounded-full bg-[var(--gosslan-hover)]"
          role="progressbar"
          :aria-valuemin="0"
          :aria-valuemax="100"
          :aria-valuenow="groupHistoryPercent"
          :aria-label="groupHistoryText"
        >
          <div
            class="h-full origin-left rounded-full bg-[var(--gosslan-primary)] transition-transform duration-[var(--gosslan-duration-fade)] ease-[var(--gosslan-ease)]"
            :style="{ transform: `scaleX(${(groupHistoryPercent ?? 0) / 100})` }"
          ></div>
        </div>
      </div>
    </div>

    <!-- 群公告条：**有公告且这条没在本机收起过**才出现（用户 2026-09-17 要"没有公告不该
         常驻一条空横幅"；2026-09-29 再要"看完能临时关掉，等公告更新了再回来"）。
         浅警告底 + 描边 + 圆角，点正文开全文弹窗，右侧 ✕ 只收起、不删公告。 -->
    <div
      v-if="isGroup && announcementVisible"
      data-announcement-banner
      class="mx-2 mt-1 flex shrink-0 items-center gap-1.5 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-warning-soft)] bg-[color-mix(in_srgb,var(--gosslan-warning)_8%,transparent)] px-2 py-1"
    >
      <Icon name="megaphone" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-warning-ink)]" aria-hidden="true" />
      <button
        class="tap-safe min-w-0 flex-1 truncate rounded-[var(--gosslan-radius-sm)] px-1 py-0.5 text-left text-meta leading-4 text-[var(--gosslan-text)] transition hover:bg-[var(--gosslan-hover)]"
        :title="announcement?.text"
        @click="announceViewOpen = true"
      >
        {{ announcement?.text }}
      </button>
      <button
        type="button"
        class="tap-safe -mr-0.5 flex h-6 w-6 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]"
        :title="t('group.announceDismiss')"
        :aria-label="t('group.announceDismiss')"
        @click="dismissAnnouncement"
      >
        <Icon name="x" class="h-3 w-3" aria-hidden="true" />
      </button>
    </div>

    <!-- 置顶条：钉钉/飞书同款位置（头部下方）。
         条数的**边界按端给**：移动端一行放不下三个（每个都会被压成省略号），只显示最近 1 条；
         桌面最多 3 条。超出部分用 `+N` 就地展开成纵向列表（带滚动上限），
         而不是挤在同一行 —— 否则置顶一多，置顶条自己就把消息区吃掉了。 -->
    <div
      v-if="isGroup && pinnedItems.length"
      class="flex shrink-0 flex-col border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-chat)]"
    >
      <div class="flex items-center gap-2 px-4 py-1.5">
        <Icon name="pin" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)]" aria-hidden="true" />
        <div
          v-for="p in visiblePinned"
          :key="p.id"
          class="group/pin flex min-w-0 flex-1 items-center gap-1 rounded-[var(--gosslan-radius-sm)] px-1.5 text-left text-meta transition hover:bg-[var(--gosslan-hover)]"
        >
          <button
            type="button"
            class="tap-safe flex min-w-0 flex-1 items-center py-0.5 text-[var(--gosslan-text-2)] transition group-hover/pin:text-[var(--gosslan-text)]"
            :title="p.text"
            @click="gotoPinned(p.id)"
          >
            <span class="min-w-0 flex-1 truncate" :title="p.text">{{ p.text }}</span>
          </button>
          <!-- 就地取消置顶：不必先跳到原消息再右键（用户明确要求）。
               ⚠️ 它是那颗跳转按钮的**同级兄弟**，不再嵌在里面（roadmap N19）：button 里再放一个
               可聚焦的交互元素在 HTML 里不合法，而此前它是个 `span role="button"` 且**没有 tabindex** ⇒
               键盘既 Tab 不到也回车不了。揭示改走 `.kb-reveal`（常驻布局、按 opacity 藏、
               聚焦即显形），触屏热区仍由 tap-safe 撑开（N15 那条）。 -->
          <button
            type="button"
            data-pin-unpin
            class="tap-safe kb-reveal flex h-4 w-4 shrink-0 items-center justify-center rounded-full text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-pressed)]"
            :title="t('msg.unpin')"
            :aria-label="t('msg.unpin')"
            @click.stop="togglePin(p.id)"
          >
            <Icon name="x" class="h-3 w-3" aria-hidden="true" />
          </button>
        </div>
        <button
          v-if="pinnedItems.length > visiblePinned.length"
          class="tap-safe shrink-0 rounded-[var(--gosslan-radius-sm)] px-1.5 py-0.5 text-caption text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]"
          @click="pinsExpanded = !pinsExpanded"
        >
          {{ pinsExpanded ? t("msg.pinCollapse") : `+${pinnedItems.length - visiblePinned.length}` }}
        </button>
      </div>
      <!-- 展开态：纵向列出全部置顶，带高度上限（置顶再多也不会吃掉消息区） -->
      <OverlayScroll v-if="pinsExpanded" size="thin" class="max-h-32 px-4 pb-1.5">
        <div
          v-for="p in pinnedItems"
          :key="`all-${p.id}`"
          class="flex w-full items-center gap-2 rounded-[var(--gosslan-radius-sm)] px-1.5 text-left text-meta transition hover:bg-[var(--gosslan-hover)]"
        >
          <button
            type="button"
            class="tap-safe flex min-w-0 flex-1 items-center py-1 text-[var(--gosslan-text-2)] transition hover:text-[var(--gosslan-text)]"
            :title="p.text"
            @click="gotoPinned(p.id)"
          >
            <span class="min-w-0 flex-1 truncate" :title="p.text">{{ p.text }}</span>
          </button>
          <!-- 展开态这一份与上面折叠态那颗是**同一个动作**，所以形状必须一致（roadmap N19）：
               原先这里也是一枚 `<X role="button">` 塞在按钮里 —— 它在展开态是**常显**的，
               比折叠态更容易被误认为"能用键盘点"，但同样没有 tabindex，键盘够不着。 -->
          <button
            type="button"
            class="tap-safe flex h-4 w-4 shrink-0 items-center justify-center rounded-full text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-pressed)]"
            :title="t('msg.unpin')"
            :aria-label="t('msg.unpin')"
            @click.stop="togglePin(p.id)"
          >
            <Icon name="x" class="h-3 w-3" aria-hidden="true" />
          </button>
        </div>
      </OverlayScroll>
    </div>

    <!-- 蓝牙链路速度提示（用户 2026-09-13 要求）：蓝牙分片载荷受 20 字节 MTU 限制，
         实测吞吐约 1 KB/s，一张 500 KB 的图片要几分钟。让用户在大文件开始**之前**
         就有预期，而不是看着进度条一直不动以为卡死。可关闭，切换会话后重新提示。 -->
    <div
      v-if="btLink && !btHintDismissed"
      class="flex shrink-0 items-center gap-2 border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-warning-soft)] px-4 py-1.5 text-meta leading-[18px] text-[var(--gosslan-warning-text-ink)]"
    >
      <Icon name="bluetooth" class="h-3.5 w-3.5 shrink-0" />
      <span class="min-w-0 flex-1">{{ t("chat.bt.slowHint") }}</span>
      <button
        class="tap-safe shrink-0 rounded-[var(--gosslan-radius-sm)] px-1.5 py-0.5 transition hover:bg-[var(--gosslan-hover)]"
        :title="t('chat.bt.dismiss')"
        :aria-label="t('chat.bt.dismiss')"
        @click="btHintDismissed = true"
      >
        <Icon name="x" class="h-3.5 w-3.5" />
      </button>
    </div>

    <!-- A 档（INV-P36）：已读名单读不出来时，气泡上的绿勾是**未知**而不是"没人读"。
         消息照常显示，只在列表上方补一行说明 + 重试。 -->
    <div
      v-if="groupReadsLoadFailed"
      class="mx-4 mt-2 flex items-center justify-between gap-3 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-3 py-1.5 text-meta"
      role="alert"
    >
      <span class="min-w-0 flex-1 text-[var(--gosslan-text-2)]">{{ t("chat.groupReadsLoadFailed") }}</span>
      <button
        class="tap-safe shrink-0 text-[var(--gosslan-text)] underline"
        :title="t('common.retry')"
        @click="chat.refreshGroups()"
      >
        {{ t("common.retry") }}
      </button>
    </div>
    <!-- 投递台账摘要读失败（审计 P2 #33）：角标保留旧计数，但必须说「可能过期」+ 重试。
         与已读名单那条同一形状：消息照常显示，只在列表上方补一行说明。 -->
    <div
      v-if="groupDeliveryLoadFailed"
      class="mx-4 mt-2 flex items-center justify-between gap-3 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-3 py-1.5 text-meta"
      role="alert"
    >
      <span class="min-w-0 flex-1 text-[var(--gosslan-text-2)]">{{ t("chat.groupDeliveryLoadFailed") }}</span>
      <button
        class="tap-safe shrink-0 text-[var(--gosslan-text)] underline"
        :title="t('common.retry')"
        @click="retryGroupDeliveries"
      >
        {{ t("common.retry") }}
      </button>
    </div>
    <!-- 消息区（虚拟滚动，仅纵向）：与头部同底色，无缝衔接。
         `paddingBottom = composerH`：输入卡是**悬浮覆盖层**，这段让位保证末条消息能滚到
         输入卡上方而不是被压在它底下（高度由 ResizeObserver 实测，字体档位/附件/安全区都会变）。 -->
    <div
      data-msg-area
      class="relative min-h-0 flex-1 overflow-hidden bg-[var(--gosslan-chat)]"
      :style="{ paddingBottom: composerH + 'px' }"
    >
      <!-- 加载骨架：切会话时**立即**渲染（store 的 loadMessages 完成前 messages[convId] 是 undefined）。
           没有它就会先闪一句"暂无消息，打个招呼吧"再跳出内容——既不准又显得卡。
           规则：UI 先出、数据后到（详见 docs/design-guidelines.md §9）。
           ⚠️ 2026-10-25：骨架必须与**真实行**同形 —— 单聊两方都没有头像列、群里只有对方
           在组首显示头像 + 昵称（见 `MessageItem` 的 `avatarCol` / `showNickname`）；
           旧骨架三行全带头像，切到真内容时整块布局会跳一次。
           ✅ 2026-11-06：骨架改静态灰块 + 一次 240ms 淡入（不再循环脉冲，
           循环会让「正在加载」变成持续噪声）。锚点 `data-msg-skeleton` 同时供
           `check-ui-runtime --only=scrollswitch` 判「隐藏期间是不是纯色」，
           改类名/结构时不要摘掉它（designGuards SK-01 会盯着）。 -->
      <div
        v-if="messagesLoading"
        data-msg-skeleton
        class="gosslan-skeleton-in flex flex-col gap-2 px-4 py-4"
        aria-hidden="true"
      >
        <template v-if="isGroup">
          <div class="flex items-start gap-2">
            <div class="h-[var(--gosslan-msg-avatar)] w-[var(--gosslan-msg-avatar)] shrink-0 rounded-[var(--gosslan-avatar-radius)] bg-[var(--gosslan-hover)]"></div>
            <div class="flex min-w-0 flex-col gap-1.5">
              <div class="h-2.5 w-16 rounded-[var(--gosslan-radius-xs)] bg-[var(--gosslan-hover)]"></div>
              <div class="h-8 w-44 rounded-[var(--gosslan-bubble-radius)] bg-[var(--gosslan-hover)]"></div>
            </div>
          </div>
          <div class="flex justify-end">
            <div class="h-8 w-56 rounded-[var(--gosslan-bubble-radius)] bg-[var(--gosslan-hover)]"></div>
          </div>
          <div class="flex items-start gap-2">
            <div class="h-[var(--gosslan-msg-avatar)] w-[var(--gosslan-msg-avatar)] shrink-0 rounded-[var(--gosslan-avatar-radius)] bg-[var(--gosslan-hover)]"></div>
            <div class="h-8 w-32 rounded-[var(--gosslan-bubble-radius)] bg-[var(--gosslan-hover)]"></div>
          </div>
        </template>
        <template v-else>
          <div class="h-8 w-40 rounded-[var(--gosslan-bubble-radius)] bg-[var(--gosslan-hover)]"></div>
          <div class="flex justify-end">
            <div class="h-8 w-56 rounded-[var(--gosslan-bubble-radius)] bg-[var(--gosslan-hover)]"></div>
          </div>
          <div class="h-8 w-32 rounded-[var(--gosslan-bubble-radius)] bg-[var(--gosslan-hover)]"></div>
        </template>
      </div>
      <StateBlock
        v-else-if="messageLoadError"
        kind="error"
        :title="t('chat.loadFail')"
        :detail="messageLoadError"
        :retry-label="t('common.retry')"
        @retry="retryMessages"
      />
      <StateBlock
        v-else-if="messages.length === 0"
        kind="empty"
        :title="isBotChat ? t('bot.emptyChat') : t('chat.empty')"
      />
      <ErrorBoundary v-else>
        <div
          ref="msgRegionRef"
          data-msg-region
          class="msg-region relative h-full min-h-0"
          tabindex="0"
          role="group"
          :aria-label="t('chat.messagesRegion')"
          @focus="onMessagesRegionFocus"
          @pointerdown="onMessagesRegionPointerDown"
          @keydown="onMessagesKeydown"
        >
        <VirtualList
          ref="listRef"
          class="h-full transition-opacity duration-[var(--gosslan-duration-fast)] ease-[var(--gosslan-ease)]"
        :class="listSwitching ? 'opacity-0' : 'opacity-100'"
        :items="messages"
        live
        :auto-scroll-on-swap="restoreScroll === null && !(chat.unreadJump && chat.unreadJump.convId === chat.activeConv)"
        :estimate-height="estimateHeight"
        :conversation-key="chat.activeConv ?? ''"
        :layout-key="app.chatStyle.fontSize"
        @load-more="onLoadMore"
        @near-bottom="nearBottom = $event"
        @at-bottom="(value) => { exactAtBottom = value; if (value && chat.activeConv) { clearNewMessageNotice(chat.activeConv); newMessageNotice = null; } }"
        @off-bottom="showBackToLatest = $event"
      >
        <template #default="{ item, index }">
          <MessageItem
            :message="item"
            :enter="enteringIds.has(item.msg_id)"
            :prev="index > 0 ? messages[index - 1] : null"
            :is-group="isGroup"
            :group-side="groupSideAt(index)"
            :sender-name="botSenderOf(item)?.name || (isGroup ? chat.nicknameOf(item.sender_id) : '')"
            :bot-sender="botSenderOf(item)"
            :recaller-id="recallSources[item.msg_id]"
            :group-reader-ids="isGroup && activeGroupId ? chat.groupReaderIds(activeGroupId, item.ts) : EMPTY_STRING_LIST"
            :show-unread-divider="index === unreadIndex"
            :highlight-id="highlightId"
            :mention-names="mentionNames"
            :self-mention="selfMention"
            :reactions="reactionMap.get(item.msg_id) ?? EMPTY_REACTION_CHIPS"
            :reminder="reminderMap.get(item.msg_id) ?? null"
            :pinned="pinnedIdSet.has(item.msg_id)"
            :can-react="canReact"
            :select-mode="multiSelect"
            :selected="selectedIds.has(item.msg_id)"
            @quote="quote = $event"
            @react="toggleReaction(item.msg_id, $event)"
            @pin="togglePin(item.msg_id)"
            @forward="forward = $event; forwardError = ''"
            @favorite="doFavorite(item.msg_id)"
            @multi-select="enterMultiSelect(item.msg_id)"
            @delete="askDeleteSingle(item.msg_id)"
            @toggle-select="toggleSelect(item.msg_id)"
            @open-merge="openMerge = $event"
            @locate="locateMessage"
            @resolve-quote="resolveQuotedMessage"
            @open-image="openImageAt"
            @open-tasks="openTasks"
            @open-profile="openSenderProfile"
            @start-chat="startMemberChat"
            :todo-live="todoLive"
            :todo-deleted-ids="todoDeletedIds"
          />
        </template>
        </VirtualList>

        <!-- 翻页失败：顶部一条可重试提示（不占列表高度，不打断滚动） -->
        <div
          v-if="historyError"
          class="surface-float absolute inset-x-0 top-2 z-10 mx-auto flex w-fit max-w-[90%] items-center gap-2 rounded-full px-3 py-1.5 text-meta text-[var(--gosslan-text-2)]"
          role="status"
        >
          <span class="truncate" :title="t('chat.history.loadFail')">{{ t("chat.history.loadFail") }}</span>
          <button class="font-medium text-[var(--gosslan-accent-ink)]" @click="retryHistory">
            {{ t("common.retry") }}
          </button>
          <button
            class="opacity-60 hover:opacity-100"
            :aria-label="t('common.close')"
            @click="chat.clearHistoryError(chat.activeConv ?? '')"
          >
            ✕
          </button>
        </div>
        <!-- 翻页进行中：只在超过 180ms 才出现，避免快 IPC 闪一下 -->
        <div
          v-else-if="historyShowLoading"
          class="surface-float absolute inset-x-0 top-2 z-10 mx-auto w-fit rounded-full px-3 py-1 text-meta text-[var(--gosslan-text-2)]"
          role="status"
        >
          {{ t("chat.history.loading") }}
        </div>
        </div>
      </ErrorBoundary>

      <!-- 窗口抖动：会话内临时灰字（不落库、不进虚拟列表，5s 后由 store 清掉） -->
      <div
        v-if="nudgeText"
        class="surface-float pointer-events-none absolute left-1/2 z-10 -translate-x-1/2 rounded-full px-3 py-1.5 text-meta text-[var(--gosslan-text-2)]"
        :style="{ bottom: `calc(${composerH}px + 1rem)` }"
      >
        {{ nudgeText }}
      </div>

      <!-- 回到最新（离开底部时出现）：水平居中、紧贴消息区底部上方；纯圆 + 向下箭头，无文字。
           无障碍标签走 i18n（aria-label/title），不硬编码中文。
           可见性由 VirtualList 的**现算几何**驱动（`showBackToLatest`），不再跟 `nearBottom`
           的陈旧值走；不贴底时 `pointer-events: none` + 不可见，且命中区只覆盖按钮本体
           （不挂 tap-safe、没有 ::after 扩热区）—— 用户 2026-11-05 报的「点图片有时不生效」
           就是这颗按钮在收敛窗口里残留可点、压住了图片。 -->
      <BackToLatestButton
        :visible="showBackToLatest"
        :bottom-offset="composerH"
        @press="showBackToLatest = false; listRef?.scrollToBottom()"
      />
      <button
        v-if="newMessageNotice"
        type="button"
        data-new-messages
        :data-count="newMessageNotice.count"
        class="surface-float absolute left-1/2 z-10 flex -translate-x-1/2 items-center gap-1.5 rounded-full px-3 py-1.5 text-meta text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)] active:scale-[0.97]"
        :style="{ bottom: `calc(${composerH}px + 3.5rem)` }"
        :aria-label="t('chat.newMessages', { n: newMessageNotice.count })"
        @click="locateFirstNewMessage"
      >
        <Icon name="arrow-down" class="h-3.5 w-3.5" aria-hidden="true" />
        {{ t("chat.newMessages", { n: newMessageNotice.count }) }}
      </button>
    </div>

    <!-- 输入区：浅灰底上放一个白底圆角卡片，无顶部分割线。
         移动端底部只留 safe-area-inset-bottom（手机圆角/Home Indicator 区域），
         不要多余 padding — TabBar 在 ChatWindow 打开时已隐藏（mobileView='chat'），
         之前 pb-3 留了 12px 但没有 safe-area-inset，手机底部输入框会被圆角区域压住。 -->
    <!-- Material 3 规范：组件外最小 padding 8dp (pt-2)，safe-area 下额外 8px breathing room
         （Chrome 135 edge-to-edge 推荐的最小值，Android 15+ 强制 edge-to-edge 后手势导航条必留）。 -->
    <!-- 2026-11-07 用户口径（推翻 2026-11-05 的"给外壳一层 --gosslan-bg 色底"）：
         「输入框背后与左右空隙必须跟消息区是同一整块」—— 外壳不涂任何色，
         画布由父级（根 `bg-[var(--gosslan-chat)]`）提供，
         输入卡自己才是那张浮起来的卡片。2026-11-05 之所以涂色，是为了避免
         "亮色下露一条纯白长条"；现在外壳透明 + 输入卡自带 1px 描边与圆角，
         那条白条正是"第二层底"，按用户口径必须去掉。 -->
    <!-- 悬浮外壳：**同一块画布**（`bg-transparent`，不设 border-top / shadow / 第二层底），
         输入卡自己才是那张浮起来的卡片。外层绝对定位压住消息区底部，高度由
         `composerShell` 的 ResizeObserver 实测供消息区让位（见 script 里的 `composerH`）。
         2026-11-07 用户口径：「像这种有内边距的，有滚动条、没有滚动条应该是一样的宽度」——
         这条外壳的宽度也只由 `inset-x-0` 决定，不随滚动条出现而变。 -->
    <div
      v-if="!isBotChat"
      ref="composerShell"
      data-composer-shell
      class="absolute inset-x-0 bottom-0 z-20 bg-transparent px-4 pt-2"
      :style="{
        // 键盘弹起时底部安全区已经被 IME 占用：再留 `--gosslan-inset-bottom` 就是那段
        // 「输入卡和键盘之间空一大截」（用户 2026-11-09 安卓截图）。只留 8px 呼吸位。
        // ⚠️ 非键盘态必须是 **16px**（＝左右 `px-4`）：用户 2026-11-20 指出「左/右/底三边距
        // 要相等」—— 底只留 8px 时，输入卡离底比离左右更近，整张卡看着往上飘。
        paddingBottom: app.keyboardOpen ? '8px' : 'calc(var(--gosslan-inset-bottom) + 16px)',
      }"
    >
      <!-- 多选态：输入区被操作条**替换**（微信同款）。
           高度固定 4rem，与 Composer 的最小高度一致 —— 否则进出多选时消息区高度跳变，
           虚拟列表会跟着滚一下。 -->
      <div
        v-if="multiSelect"
        class="flex h-16 items-center justify-between gap-2 rounded-[var(--gosslan-bubble-radius)] bg-[var(--gosslan-panel)] px-3"
      >
        <SecondaryBtn @click="exitMultiSelect">
          {{ t("common.cancel") }}
        </SecondaryBtn>
        <span class="text-body text-[var(--gosslan-text-2)]">
          {{ t("multi.selected", { n: selectedCount }) }}
        </span>
        <div class="flex items-center gap-1">
          <button
            class="tap-safe flex items-center gap-1 rounded-[var(--gosslan-radius-md)] px-2.5 py-1.5 text-body text-[var(--gosslan-text)] transition hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
            :disabled="!selectedCount"
            :title="t('multi.forwardPerMessage')"
            :aria-label="t('multi.forwardPerMessage')"
            @click="startBatchForward('per-message')"
          >
            <Icon name="share2" class="h-4 w-4" aria-hidden="true" />
            <span class="hidden sm:inline">{{ t("multi.forwardPerMessage") }}</span>
          </button>
          <button
            class="tap-safe flex items-center gap-1 rounded-[var(--gosslan-radius-md)] px-2.5 py-1.5 text-body text-[var(--gosslan-text)] transition hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
            :disabled="!selectedCount"
            :title="t('multi.forwardMerged')"
            :aria-label="t('multi.forwardMerged')"
            @click="startBatchForward('merged')"
          >
            <Icon name="layers" class="h-4 w-4" aria-hidden="true" />
            <span class="hidden sm:inline">{{ t("multi.forwardMerged") }}</span>
          </button>
          <button
            class="tap-safe flex items-center gap-1 rounded-[var(--gosslan-radius-md)] px-2.5 py-1.5 text-body text-[var(--gosslan-text)] transition hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
            :disabled="!selectedCount"
            @click="batchFavorite"
          >
            <Icon name="star" class="h-4 w-4" aria-hidden="true" />
            {{ t("multi.favorite") }}
          </button>
          <button
            class="tap-safe flex items-center gap-1 rounded-[var(--gosslan-radius-md)] px-2.5 py-1.5 text-body text-[var(--gosslan-danger-ink)] transition hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
            :disabled="!selectedCount"
            @click="confirmBatchDelete = true"
          >
            <Icon name="trash2" class="h-4 w-4" aria-hidden="true" />
            {{ t("multi.delete") }}
          </button>
        </div>
      </div>
      <MessageComposer
        v-else-if="isGroup || isPeerFriend || isSelfChat"
        ref="composerRef"
        :conv-id="chat.activeConv"
        :quote="quote"
        :mention-members="mentionMembers"
        :shake-enabled="!isGroup && !isSelfChat && isPeerFriend"
        @send="onSend"
        @send-image="onSendImage"
        @attach="attachFile"
        @paste-files="sendPastedFiles"
        @shake="onShake"
        @close-quote="quote = null"
      />
      <div
        v-else
        class="flex min-h-16 items-center justify-center rounded-[var(--gosslan-bubble-radius)] bg-[var(--gosslan-panel)] px-4 text-center text-body text-[var(--gosslan-text-2)]"
      >
        {{ t("chat.notFriend") }}
      </div>
    </div>

    <!-- 群成员面板 -->
    <GroupMemberPanel
      :open="membersOpen"
      :group-id="activeGroupId"
      @close="membersOpen = false"
      @mention="onMemberMention"
      @open-profile="onMemberProfile"
      @start-chat="startMemberChat"
      @open-tasks="membersOpen = false; openTasks()"
      :tasks-opening="tasksOpening"
    />

    <!-- 发布/修改群公告已并入「成员管理」弹窗（用户 2026-09-17：公告与群名/成员一起管）；
         这里只保留公告**全文查看 + 删除**（点横幅正文打开）。 -->

    <!-- 公告全文：点横幅正文打开（此前是 toast，长公告看不全） -->
    <BaseModal
      :open="announceViewOpen && !!announcement"
      :title="t('group.announce')"
      @close="announceViewOpen = false"
    >
      <template v-if="announcement">
        <p class="gosslan-selectable whitespace-pre-wrap break-words text-body leading-relaxed text-[var(--gosslan-text)]">
          {{ announcement.text }}
        </p>
        <!-- 群主：删除（两段式确认，渲染在弹窗内 ⇒ 不会被遮罩挡住） -->
        <div v-if="canPublishAnnouncement" class="mt-5 flex items-center justify-end gap-2 border-t border-[var(--gosslan-divider)] pt-3">
          <button
            v-if="!announceDeleteArmed"
            class="tap-safe flex items-center gap-1 rounded-[var(--gosslan-radius-md)] px-3 py-1.5 text-body text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-danger-soft)] hover:text-[var(--gosslan-danger-ink)]"
            @click="announceDeleteArmed = true"
          >
            <Icon name="trash2" class="h-3.5 w-3.5" />
            {{ t("group.announceDeleteTitle") }}
          </button>
          <template v-else>
            <span class="mr-auto text-meta text-[var(--gosslan-danger-ink)]">{{ t("group.announceDeleteBody") }}</span>
            <SecondaryBtn @click="announceDeleteArmed = false">
              {{ t("common.cancel") }}
            </SecondaryBtn>
            <DangerBtn @click="deleteAnnouncement">
              {{ t("common.delete") }}
            </DangerBtn>
          </template>
        </div>
      </template>
    </BaseModal>

    <!-- 同步好友新身份密钥：安全敏感动作，必须二次确认（自验签 ≠ 已证明是本人）。
         候选消失（对方已被删/已同步）时弹窗自动关不住内容，用 v-if 保证不悬空提交。
         `danger=false`：这不是删除，主按钮用主题色；`busy` 期间两键与 Esc 都禁用。 -->
    <ConfirmDialog
      :open="syncKeysOpen && !!keyRotation"
      :title="t('friend.keyRotated.syncTitle')"
      :confirm-label="t('friend.keyRotated.confirmSync')"
      :body="keyRotation ? t('friend.keyRotated.syncBody', { name: keyRotation.nickname }) : ''"
      :items="[t('friend.keyRotated.syncItem1'), t('friend.keyRotated.syncItem2')]"
      :danger="false"
      :busy="syncingKeys"
      @cancel="syncKeysOpen = false"
      @confirm="confirmSyncKeys"
    />

    <!-- 删除好友（换钥横幅的第二个出口）：沿用 friend.remove.* 既有文案口径。
         正文里昵称要点成危险色 ⇒ 走默认插槽，页脚仍由 ConfirmDialog 统一。 -->
    <ConfirmDialog
      :open="removeKeyPeerOpen && !!keyRotation"
      :title="t('friend.remove.title')"
      :confirm-label="t('common.deleteFriend')"
      @cancel="removeKeyPeerOpen = false"
      @confirm="confirmRemoveKeyPeer"
    >
      <template v-if="keyRotation">
        <p class="text-body">
          {{ t("friend.remove.bodyPrefix") }}<span class="font-medium text-[var(--gosslan-danger-ink)]">{{ keyRotation.nickname }}</span>{{ t("friend.remove.bodySuffix") }}
        </p>
        <ul class="space-y-1 text-meta text-[var(--gosslan-text-2)]">
          <li>· {{ t("friend.remove.item1") }}</li>
          <li>· {{ t("friend.remove.item2") }}</li>
        </ul>
      </template>
    </ConfirmDialog>

    <!-- 群文件列表 -->
    <GroupFilesPanel
      :open="filesOpen"
      :group-id="activeGroupId"
      @close="filesOpen = false"
      @locate="(id) => { filesOpen = false; void locateMessage(id); }"
    />

    <!-- 群任务（Card kind：不进时间线，只在这个面板里折叠展示） -->
    <GroupTasksPanel
      :open="tasksOpen"
      :group-id="activeGroupId"
      :focus="taskFocus"
      @close="tasksOpen = false; taskFocus = null"
    />

    <!-- 转发弹窗 -->
    <ForwardModal
      v-if="forward || forwardSelection"
      :open="true"
      :kind="forward?.kind ?? 'text'"
      :snippet="forward?.snippet ?? ''"
      :count="forwardSelection?.length ?? 0"
      :mode="forwardMode ?? undefined"
      :busy="forwarding"
      :error="forwardError"
      @close="forward = null; forwardSelection = null; forwardMode = null; forwardError = ''"
      @pick="onForwardPick"
    />

    <!-- 合并转发卡片详情 -->
    <MergeCardModal
      :open="!!openMerge"
      :content="openMerge?.content ?? ''"
      :sender-id="openMerge?.senderId ?? ''"
      @close="openMerge = null"
    />

    <!-- 批量删除的二次确认：本地删除不可逆（微信也是"删除后无法恢复"） -->
    <ConfirmDialog
      :open="confirmBatchDelete"
      :title="t('multi.delete')"
      :confirm-label="t('common.delete')"
      :body="t(isSelfChat ? 'multi.deleteConfirmSelf' : 'multi.deleteConfirm', { n: selectedCount })"
      @cancel="confirmBatchDelete = false"
      @confirm="doBatchDelete"
    />

    <!-- 自聊右键/长按「删除」的单条二次确认 -->
    <ConfirmDialog
      :open="pendingDeleteOne !== null"
      :title="t('msg.delete')"
      :confirm-label="t('common.delete')"
      :body="t('msg.deleteConfirm')"
      @cancel="pendingDeleteOne = null"
      @confirm="confirmDeleteSingle"
    />


    <!-- 拖拽文件到面板：**松手先弹确认**（负责人 2026-10-29），确认后才走发送链路。
         覆盖整个面板（含标题栏），所以挂在根节点上、`inset` 铺满；
         用 Tauri 的原生拖拽事件（HTML5 drag 拿不到真实路径）。
         pointer-events-none：提示层不能吃掉拖拽/点击事件。 -->
    <div
      v-if="fileDragOver"
      class="pointer-events-none absolute inset-2 z-30 flex items-center justify-center rounded-[var(--gosslan-radius-lg)] border-2 border-dashed border-[var(--gosslan-primary)] bg-[var(--gosslan-primary-light)]"
    >
      <span
        class="surface-float rounded-[var(--gosslan-radius-md)] px-3 py-2 text-body text-[var(--gosslan-text)]"
      >
        {{ isGroup ? t("chat.dropToGroup") : t("chat.dropToSend") }}
      </span>
    </div>

    <!-- 拖拽发送的二次确认（与左栏会话列表共用同一个组件与同一份状态机） -->
    <DropSendConfirm
      :open="!!dropPending"
      :body="dropBody"
      :items="dropItems"
      @cancel="drop.cancel"
      @confirm="confirmDrop"
    />

    <!-- 图片相册预览（会话内全部图片，左右箭头 / 键盘 ←→ 切换） -->

    <!-- 机器人详情（配置 / 免打扰 / 立即取件 / 删除）—— 点机器人消息头像进这里 -->
    <BotDetailModal
      :open="botDetailOpen"
      :bot="botDetail"
      @close="botDetailOpen = false"
      @deleted="botDetailOpen = false; botDetail = null"
      @changed="(b: BotView) => (botDetail = b)"
    />
  </div>
</template>
