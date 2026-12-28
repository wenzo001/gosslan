<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import { t } from "@/i18n";
import Spinner from "@/components/ui/Spinner.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { useQuery, useQueryClient } from "@tanstack/vue-query";
import { useBotsQuery } from "@/composables/useBotsQuery";
import { invalidateBots } from "@/utils/botsQuery";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import BaseModal from "@/components/BaseModal.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
import ConfirmDialog from "@/components/ui/ConfirmDialog.vue";
import SearchField from "@/components/ui/SearchField.vue";
import ClampedText from "@/components/ui/ClampedText.vue";
import HighlightText from "@/components/ui/HighlightText.vue";
import { useMemberProfile } from "@/composables/useMemberProfile";
import { adoptRemoteDraft } from "@/utils/draftGuard";
import { DropdownMenuItem } from "reka-ui";
import ContextMenu from "@/components/ContextMenu.vue";
import {
  TODO_STATUSES, TODO_STATUS_CLASS, TODO_STATUS_LABEL_KEY, foldTodos, isEffectivelyArchived, todoRowsLoadState, } from "@/utils/todos";
import { useNowMs } from "@/utils/nowTick";
import { errorText } from "@/composables/useErrorText";
import { useImeEnterGuard } from "@/composables/useImeEnterGuard";
import { useAutoGrowTextarea } from "@/composables/useAutoGrowTextarea";
import { MAX_ANNOUNCEMENT_CHARS, MAX_GROUP_NAME_CHARS } from "@/utils/validation";
import { pinyinMatch } from "@/utils/pinyinMatch";
import CharCounter from "@/components/ui/CharCounter.vue";
import type { Friend } from "@/types";
import AvatarBox from "@/components/ui/AvatarBox.vue";
import BotSetupWizard from "@/components/BotSetupWizard.vue";
import BotDetailModal from "@/components/BotDetailModal.vue";
import { api } from "@/api";
import type { BotView } from "@/types";
import { createInitScope, type InitScope } from "@/utils/initScope";
import {
  groupProtectionEventAffects,
  groupProtectionKey,
  groupManagementAllowed,
  groupProtectionView,
  invalidateGroupProtection,
  type GroupProtectionView,
} from "@/utils/groupProtection";
import { PANEL_QUERY_POLICY } from "@/utils/panelQuery";
import SettingsToggle from "@/components/settings/SettingsToggle.vue";
import MemberCardPopover from "@/components/MemberCardPopover.vue";

// ⚠️ defineProps 必须在所有读取 props 的逻辑**之前**（审计 P1）：
// 此前 watch(..., {immediate:true}) 在 defineProps 之前执行 ⇒ setup 期间 TDZ ReferenceError
// ⇒ 整个群成员面板打不开。
const props = defineProps<{
  open: boolean;
  groupId: string | null;
  /** 群任务窗口正在打开（桌面端）：按钮要给出"这一下点到了"的反馈。 */
  tasksOpening?: boolean;
}>();
/**
 * 群公告编辑弹窗（默认关闭）。面板头部只保留一行摘要 + 修改/清除入口 ——
 * 弹窗里专注编辑（Apple HIG: 模态只承载一件短任务），面板本身不被编辑区撑高；
 * 矮窗时成员列表仍有空间。
 */
const announceEditOpen = ref(false);
/** 清除公告的二次确认弹窗（全群不可恢复的破坏性操作）。 */
const announceClearOpen = ref(false);
const clearingAnnouncement = ref(false);
/** 群机器人向导（仅群主/管理员看得到入口，后端还会再挡一道）。 */
const botWizardOpen = ref(false);
/**
 * 矮窗紧凑档（用户 2026-12-01：「窗口高度不高的时候群成员列表直接都没了」）。
 *
 * 本面板是「固定头部 + 可滚内容 + 固定底部」三段 flex：头（群名 / 免打扰 / 公告）
 * 与尾（任务卡 / 两个按钮 / 提示）都不滚，窗口一矮就把中间那段挤成 0 —— 成员列表整个
 * 消失（截图里只剩一个头像的一角）。所以按**视口高度**切一档：头尾各收一圈
 * （免打扰副标题、发布提示、底部说明各少一行，公告少一行，间距与内边距减半），
 * 把省下来的高度让给成员列表。宽屏/高窗维持原样，不做全局缩水。
 */
const DENSE_MAX_HEIGHT = 760;
const denseHeight = ref(false);
function syncDenseHeight() {
  if (typeof window === "undefined") return;
  denseHeight.value = window.innerHeight <= DENSE_MAX_HEIGHT;
}
onMounted(() => {
  syncDenseHeight();
  window.addEventListener("resize", syncDenseHeight);
});
onUnmounted(() => window.removeEventListener("resize", syncDenseHeight));
/** 本群机器人列表 + 详情弹窗（群主/管理员可点进去改配置/删除）。 */
const botsQuery = useBotsQuery(() => props.open);
const queryClient = useQueryClient();
const botScope = createInitScope();
onMounted(() => {
  void api
    .onBotChanged(() => { void invalidateBots(queryClient); })
    .then((off) => botScope.onDispose(off))
    .catch(() => {});
});
onUnmounted(() => { botScope.dispose(); });

/**
 * 当前群的保护级别（只读小徽标，不阻塞发送、管理或任何弹窗流程）。
 *
 * · 按群分键 + enabled 跟 open/groupId：打开、切群各拉一次；staleTime 0 让每次重开都按
 *   当前库重读，A 群的慢响应只会写回 A 群的键；
 * · 关面板 / 换群时清掉上一群缓存；读取中不显示结论（`isFetching` ⇒ null），避免重开或
 *   失效重拉时先用旧的 v2 闪一下再改成 legacy；
 * · 读失败（含已有旧缓存时的刷新失败）走 `groupProtectionView` ⇒ 「保护级别未知」，
 *   绝不把上次的 v2 留在屏幕上；未知值也不冒充 v2；
 * · 面板开着时订阅 `groups-updated`（后端接受新签名状态 / 群资料变化后发出，载荷是群 id），
 *   只失效当前群这一格；关着时不订阅，非 Tauri 预览里 listen reject 静默跳过。
 */
const protectionQuery = useQuery(
  computed(() => {
    const gid = props.groupId;
    return {
      queryKey: groupProtectionKey(gid ?? ""),
      queryFn: () => api.getGroupProtectionLevel(gid as string),
      enabled: props.open && !!gid,
      ...PANEL_QUERY_POLICY,
      refetchOnWindowFocus: false,
    };
  }),
);
const protectionView = computed<GroupProtectionView | null>(() => {
  if (!props.open || !props.groupId) return null;
  return groupProtectionView({
    fetching: protectionQuery.isFetching.value,
    failed: protectionQuery.isError.value,
    data: protectionQuery.data.value,
  });
});
const protectionLabel = computed(() => {
  switch (protectionView.value) {
    case "v2":
      return t("group.protection.v2");
    case "legacy":
      return t("group.protection.legacy");
    case "unknown":
      return t("group.protection.unknown");
    default:
      return "";
  }
});
const protectionHint = computed(() => {
  switch (protectionView.value) {
    case "v2":
      return t("group.protection.v2Hint");
    case "legacy":
      return t("group.protection.legacyHint");
    case "unknown":
      return t("group.protection.unknownHint");
    default:
      return "";
  }
});
let protectionScope: InitScope | null = null;
watch(
  () => (props.open && props.groupId ? props.groupId : null),
  (gid, prevGid) => {
    protectionScope?.dispose();
    protectionScope = null;
    // 关闭面板 / 换群：丢掉上一群的缓存 ⇒ 重开时不会先拿旧缓存显示一次 v2 再重拉。
    if (prevGid && prevGid !== gid) {
      queryClient.removeQueries({ queryKey: groupProtectionKey(prevGid) });
    }
    if (!gid) return;
    const scope = createInitScope();
    protectionScope = scope;
    void api
      .onGroupsUpdated((changed) => {
        if (groupProtectionEventAffects(changed, props.groupId)) {
          void invalidateGroupProtection(queryClient, props.groupId);
        }
      })
      .then((unlisten) => scope.onDispose(unlisten))
      .catch(() => {
        /* 非 Tauri 环境：面板重开仍会按 staleTime 0 重拉 */
      });
  },
  { immediate: true },
);
onUnmounted(() => protectionScope?.dispose());

const groupBots = computed(() =>
  (botsQuery.data.value ?? []).filter((b) => b.scope === "group" && b.target.groupId === props.groupId),
);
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
function openBotDetail(bot: BotView) {
  botDetail.value = bot;
  botDetailOpen.value = true;
}
const emit = defineEmits<{
  (e: "close"): void;
  (e: "open-tasks"): void;
  /** N6-2：「@他」—— 由父组件关面板并把 @token 插进输入框（面板自己不碰编辑器）。 */
  (e: "mention", id: string): void;
  /** N6-2：「查看资料」—— 复用聊天头那条 `openSenderProfile`（本机/好友/在线节点同一套解析）。 */
  (e: "open-profile", id: string): void;
  /** 成员浮窗「发起聊天」：父组件关闭面板并打开该好友会话。 */
  (e: "start-chat", id: string): void;
}>();

const app = useAppStore();
const chat = useChatStore();
const { memberProfile, myId } = useMemberProfile();
const group = computed(() => chat.groups.find((g) => g.id === props.groupId) ?? null);
const groupDnd = computed(() => !!props.groupId && !!app.groupDnd[props.groupId]);
const groupDndPending = ref(false);
async function toggleGroupDnd(enabled: boolean) {
  if (!props.groupId || groupDndPending.value) return;
  groupDndPending.value = true;
  try {
    const saved = await app.setGroupDnd(props.groupId, enabled);
    if (saved) app.toast(t(enabled ? "conv.dndOnToast" : "conv.dndOffToast"), "success");
  } catch (e) {
    app.toastError(e, t("conv.dndFail"));
  } finally {
    groupDndPending.value = false;
  }
}

/**
 * 任务分区的一行摘要：各状态计数 + 完成数。
 *
 * 口径与看板**逐字相同**（用户 #23：三处消费者两种算法，弹窗标题写 (9) 而进去只看到 6 条）：
 * 同一个 `foldTodos`，再按 `isEffectivelyArchived` 滤掉已归档 —— 这里显示的是
 * "进去那一屏能看到的条数"，不是"这个群历史上发过多少条任务"。
 * 所以 `total` 恒等于各状态之和（两边同一次过滤，不会一个含归档一个不含）。
 */
// 打开时按需补读那份全表任务行（与看板、任务面板共用同一个取数口，见 store 的 groupTodoRows）
watch(
  () => [props.open, props.groupId] as const,
  ([open, id]) => {
    if (open && id) void chat.ensureGroupTodoRows(`group:${id}`);
  },
  { immediate: true },
);

const todoConvId = computed(() => (props.groupId ? `group:${props.groupId}` : ""));
/** 读到过没有 / 读失败原因 —— 摘要区同样不许把"还没读到"或"读失败"写成「暂无任务」。 */
const todoRowsState = computed(() =>
  todoConvId.value
    ? todoRowsLoadState(chat.groupTodoRows, chat.groupTodoRowsErrors, todoConvId.value)
    : { status: "ready" as const, error: "" },
);
const todoRowsLoaded = computed(() => todoRowsState.value.status === "ready");
const todoRowsError = computed(() => todoRowsState.value.error);
const nowMs = useNowMs();
const todoSummary = computed(() => {
  const rows = props.groupId ? chat.groupTodoRows[`group:${props.groupId}`] ?? [] : [];
  const items = foldTodos(rows).filter((x) => !isEffectivelyArchived(x, nowMs.value));
  const byStatus: Record<string, number> = {};
  for (const it of items) byStatus[it.status] = (byStatus[it.status] ?? 0) + 1;
  return { total: items.length, done: byStatus.done ?? 0, byStatus };
});
function retryTodoRows() {
  if (todoConvId.value) void chat.ensureGroupTodoRows(todoConvId.value);
}
/** 当前用户是否为群主（可见「任免管理员 / 转让群主」操作） */
const isOwner = computed(() => !!group.value && group.value.creator === myId.value);
/** 当前用户是否为管理员（群主任命，≤3）。 */
const isAdmin = computed(() => !!group.value && group.value.admins.includes(myId.value));
/** 可管理入口按后端实际治理口径；读取失败时群主也关闭，刷新中不因临时 null 卸载控件。 */
const canManage = computed(() =>
  groupManagementAllowed({
    isOwner: isOwner.value,
    isAdmin: isAdmin.value,
    failed: protectionQuery.isError.value,
    data: protectionQuery.data.value,
  }),
);
/** 现任管理员数（任免按钮据此判断是否已达上限）。 */
const adminCount = computed(() => group.value?.admins.length ?? 0);
/** 群主且未满 3 个 ⇒ 还能再任命。 */
const canAppointAdmin = computed(() => isOwner.value && adminCount.value < 3);
/** 展示「添加成员」面板 */
const showAdd = ref(false);
/** 添加成员弹窗内的搜索与在途项（防连点 + 视觉反馈）。 */
const addFriendQuery = ref("");
const addingMemberId = ref<string | null>(null);
const confirmBusy = ref(false);
/** 待确认的破坏性操作（转让群主 / 移除成员 / 退出群聊）。null = 无弹窗。
 *  「移除成员」是**对别人生效**的操作，一次点击就执行不合适（HIG：让用户容易从错误中恢复）。 */
const pendingConfirm = ref<
  | null
  | { kind: "transfer"; targetId: string; name: string }
  | { kind: "remove"; targetId: string; name: string }
  | { kind: "removeBot"; botId: string; name: string }
  | { kind: "leave"; name: string }
>(null);

watch(
  () => props.open,
  (v) => {
    // 两个方向都要复位「添加成员」弹窗：面板关掉时它不该继续挂在上面。
    showAdd.value = false;
    addFriendQuery.value = "";
    // 公告弹窗/确认弹窗同样两个方向都复位：面板被外部关掉（切会话、路由变化）时若只依赖
    // 打开时复位，它们会变成孤儿弹窗留在新画面上，甚至按换过之后的 groupId 提交。
    announceEditOpen.value = false;
    announceClearOpen.value = false;
    pendingConfirm.value = null;
    if (v && props.groupId) void chat.refreshGroups();
  },
);
// 添加成员弹窗通过任何方式关闭（按钮 / Esc / 点遮罩 / 加完自动关）都清掉搜索词；
// 否则下次打开还带着上次的过滤，列表的「没有符合的好友」会让人以为候选丢了。
watch(showAdd, (visible) => {
  if (!visible) addFriendQuery.value = "";
});

// ---------------- 群名称（用户 2026-09-17：改名并入本弹窗，一个弹窗管两件事） ----------------

/** 编辑中的群名（打开面板时预填当前名）。 */
const nameDraft = ref("");
/**
 * 草稿的**基线**：上一次与远端对齐时的名字。
 * `nameDraft !== nameBaseline` 就意味着"用户正在改、还没保存"（用户 2026-11-25）。
 */
const nameBaseline = ref("");
const renaming = ref(false);

// 打开面板 / 换一个群：无条件预填（上一次没保存的草稿不带到别的群）。
//
// ⚠️ 不能把 `group.name` 放进同一个 watch 的源（原来就是 `[props.open, group.name]`）：
// 这样的 getter **每次都返回一个新数组**，而 `watch` 判的是引用 ⇒ 群列表只要刷新一次
// （有人在线上线、有人加群、`groups_updated` 广播）回调就执行，把用户正在输入的内容
// 写回远端旧值 —— 用户实测：加了个 emoji 还没保存，群里有人在线就变回原名。
watch(
  () => [props.open, props.groupId] as const,
  ([open]) => {
    if (!open) return;
    const name = group.value?.name ?? "";
    nameDraft.value = name;
    nameBaseline.value = name;
  },
  { immediate: true },
);

// 远端名字真的变了（别人改名 / 群列表刷新收敛）：只跟随"用户没动过"的草稿。
watch(
  () => group.value?.name,
  (name) => {
    if (!props.open) return;
    const r = adoptRemoteDraft({
      draft: nameDraft.value,
      baseline: nameBaseline.value,
      remote: name ?? "",
    });
    nameDraft.value = r.draft;
    nameBaseline.value = r.baseline;
  },
);

const ime = useImeEnterGuard();

async function saveName() {
  const gid = props.groupId;
  const name = nameDraft.value.trim();
  if (!gid || !name || name === group.value?.name) return;
  renaming.value = true;
  try {
    await chat.renameGroup(gid, name);
    // 保存成功 = 这一轮编辑结束：草稿与基线一起收敛到刚提交的值。
    // （后端若做了规整/截断，随后那次 refreshGroups 会让远端 watch 再对齐一次。）
    nameDraft.value = name;
    nameBaseline.value = name;
    app.toast(t("chat.toast.groupRenamed"), "success");
  } catch (e) {
    app.toastError(e, t("chat.toast.renameFail"));
  } finally {
    renaming.value = false;
  }
}

// ---------------- 群公告（用户 2026-09-17：发布/修改并入本弹窗） ----------------
// 横幅只在**有公告**时出现；没有公告时聊天区不再常驻一条空横幅，发布入口收进这里。

const announceDraft = ref("");
const announceEl = ref<HTMLTextAreaElement | null>(null);
useAutoGrowTextarea(announceEl, () => (announceEditOpen.value ? announceDraft.value : ""), {
  minRows: 3,
  maxRows: 8,
});
/** 公告草稿的基线（与群名同理：编辑中不许被公告列表刷新覆盖）。 */
const announceBaseline = ref("");
const publishing = ref(false);
/** 当前生效的公告（后端全量折叠，store 缓存成 map）。 */
const currentAnnouncement = computed(() =>
  props.groupId ? (chat.activeAnnouncements.get(props.groupId) ?? null) : null,
);
// 公告被别的管理员清除/替换掉时，针对旧公告打开的「清除确认」不能留到新公告出现再自动弹出。
watch(currentAnnouncement, (ann) => {
  if (!ann) announceClearOpen.value = false;
});

// 打开面板 / 换群：预填当前公告（与群名同一口径，force 语义）。
watch(
  () => [props.open, props.groupId] as const,
  ([open]) => {
    if (!open) return;
    const text = currentAnnouncement.value?.text ?? "";
    announceDraft.value = text;
    announceBaseline.value = text;
  },
  { immediate: true },
);

// 公告真的变了（别人发布/修改）：用户没动过就跟随，动过就保住他写的正文。
watch(
  () => currentAnnouncement.value?.text,
  (text) => {
    if (!props.open) return;
    const r = adoptRemoteDraft({
      draft: announceDraft.value,
      baseline: announceBaseline.value,
      remote: text ?? "",
    });
    announceDraft.value = r.draft;
    announceBaseline.value = r.baseline;
  },
);

const announceUnchanged = computed(
  () => announceDraft.value.trim() === (currentAnnouncement.value?.text ?? ""),
);

function resetAnnounceDraft() {
  const text = currentAnnouncement.value?.text ?? "";
  announceDraft.value = text;
  announceBaseline.value = text;
}

function openAnnounceEditor() {
  resetAnnounceDraft();
  announceEditOpen.value = true;
}

function closeAnnounceEditor() {
  if (publishing.value) return;
  announceEditOpen.value = false;
  resetAnnounceDraft();
}

async function publishAnnouncement() {
  const gid = props.groupId;
  const text = announceDraft.value.trim();
  if (!gid || !text || publishing.value || announceUnchanged.value) return;
  publishing.value = true;
  try {
    await chat.publishAnnouncement(gid, text);
    announceDraft.value = text;
    announceBaseline.value = text;
    announceEditOpen.value = false;
    app.toast(t("group.announceDone"), "success");
  } catch (e) {
    // 失败保留草稿与弹窗，用户可以直接重试。
    app.toastError(e, t("group.announceFail"));
  } finally {
    publishing.value = false;
  }
}

async function clearAnnouncement() {
  const gid = props.groupId;
  const ann = currentAnnouncement.value;
  if (!gid || clearingAnnouncement.value) return;
  if (!ann) {
    announceClearOpen.value = false;
    return;
  }
  clearingAnnouncement.value = true;
  try {
    await chat.deleteAnnouncement(gid, ann.msgId);
    announceClearOpen.value = false;
    announceEditOpen.value = false;
    resetAnnounceDraft();
    app.toast(t("group.announceDeleted"), "success");
  } catch (e) {
    app.toastError(e, t("group.announceDeleteFail"));
  } finally {
    clearingAnnouncement.value = false;
  }
}

/** 成员资料解析统一走 useMemberProfile（本机/好友表/在线节点），此处不再重复实现。 */

/**
 * 成员行：每条成员 id 只解析一次资料。
 * 旧模板在每行里调用 `memberProfile(id)` 11 次（头像、在线、名字、两个按钮的 title…），
 * 每次内部还要扫好友表/节点表 ⇒ 50 人群 = 每帧几百次线性扫描。这里一次算好整表。
 */
type MemberRow = {
  id: string;
  name: string;
  avatar?: string | null;
  online: boolean;
  isBot: boolean;
  bot?: BotView;
};
const memberRows = computed<MemberRow[]>(() => {
  const rows: MemberRow[] = (group.value?.members ?? []).map((id) => {
    const p = memberProfile(id);
    return { id, name: p.name, avatar: p.avatar ?? null, online: p.online, isBot: false };
  });
  // 群机器人**混排**在成员里（用户 2026-11-18）：头像/名字与成员一致，右下角「机」字区分，
  // 不再单列一块（两种列表、两套操作）。
  for (const b of groupBots.value) {
    rows.push({ id: `bot:${b.botId}`, name: b.name, avatar: b.avatar ?? null, online: true, isBot: true, bot: b });
  }
  // 在线优先（用户 2026-12-01：「在线的优先放在上面，不在线的在下面」）。
  // `Array#sort` 是稳定排序 ⇒ 同一档（都在线 / 都离线）内部保持原有次序：群主、管理员、
  // 机器人这些相对位置不会每次刷新都跳。机器人恒 online，所以它们排在人类在线成员之后。
  rows.sort((a, b) => Number(b.online) - Number(a.online));
  return rows;
});

/** 同一时刻只开一个成员资料浮窗；Reka 负责外点/Esc/再次点击关闭。 */
const activeMemberId = ref<string | null>(null);
function onMemberPopoverOpenChange(id: string, open: boolean) {
  activeMemberId.value = open ? id : null;
}
function toggleMemberPopover(id: string) {
  activeMemberId.value = activeMemberId.value === id ? null : id;
}
function canStartMemberChat(id: string): boolean {
  return chat.friends.some((f) => f.device_id === id);
}
function startMemberChat(id: string) {
  activeMemberId.value = null;
  // 不在此 emit("close")：父组件 ChatWindow.startMemberChat 会等会话导航落定后再关
  // 面板。若这里抢先关，useBackLayer 释放时的 history.back() 会把刚推进的会话路由原路
  // 退回（症状：点了没反应、人还停在群聊）—— 与 ResponsiveLayout.openChatFromFriend
  // 同款修复。普通关闭按钮 / Esc 仍走各自的 emit("close")，不受影响。
  emit("start-chat", id);
}

watch(
  () => [props.open, props.groupId] as const,
  ([open]) => {
    if (!open) activeMemberId.value = null;
  },
);

/** N6-2（2026-11-01 用户拍板）：成员行右键 →「@他」「查看资料」。
 *  面板只把意图交给父组件：@ 需要写输入框、资料需要走既有的 `openSenderProfile`，
 *  面板自己不该持有编辑器引用（否则面板与输入框会互相耦合）。 */
const ctx = ref<{ id: string; name: string; x: number; y: number } | null>(null);

function onContextMenu(row: { id: string; name: string }, e: MouseEvent) {
  e.preventDefault();
  e.stopPropagation();
  if (e.clientX === 0 && e.clientY === 0) {
    const rect = (e.currentTarget as HTMLElement | null)?.getBoundingClientRect();
    if (rect) {
      ctx.value = { id: row.id, name: row.name, x: rect.left + 24, y: rect.bottom - 4 };
      return;
    }
  }
  ctx.value = { id: row.id, name: row.name, x: e.clientX, y: e.clientY };
}

/** 「@他」：先关面板再上报（父组件在关面板之后再插 token，焦点才落得回输入框）。 */
function mentionMember(id: string) {
  ctx.value = null;
  emit("close");
  emit("mention", id);
}

/**
 * 「查看资料」：**只上抛意图，不自己关面板**。
 *
 * 关闭必须等父组件把资料页导航落地之后再做：面板是 BaseModal，释放时会
 * `history.back()` 掉自己压的条目；先关再跳的话那次 back 排在导航之后，
 * 把刚推进的资料页原路退回（用户 2026-12-02 实测「点查看资料没跳、还在群聊天里」）。
 */
function viewProfile(id: string) {
  ctx.value = null;
  emit("open-profile", id);
}

/** 可用于加入该群的好友 = 好友 - 已是成员 - 自己 */
const addableFriends = computed(() => {
  const members = new Set(group.value?.members ?? []);
  return chat.friends.filter((f) => !members.has(f.device_id) && f.device_id !== myId.value);
});
// 搜索框只要已有搜索词就不能隐藏：否则好友数掉到 6 以内时，过滤还在生效、清空输入框的入口却没了。
const showAddSearch = computed(() => addableFriends.value.length > 6 || addFriendQuery.value.trim().length > 0);
const filteredAddableFriends = computed(() => {
  const k = addFriendQuery.value.trim().toLowerCase();
  if (!k) return addableFriends.value;
  return addableFriends.value.filter(
    (f) => pinyinMatch(f.nickname, k) || f.device_id.toLowerCase().includes(k),
  );
});

async function addMember(f: Friend) {
  if (!props.groupId || addingMemberId.value) return;
  addingMemberId.value = f.device_id;
  try {
    await chat.addGroupMember(props.groupId, f.device_id);
    app.toast(t("group.toast.added", { name: f.nickname }), "success");
    // 用户 2026-12-01：加完**立刻**关弹窗，成员列表在原面板上就地更新（addGroupMember 已做
    // 乐观插入 + 权威刷新，memberRows 直接跟着小组件重算）。失败则保持打开，方便直接重试。
    showAdd.value = false;
    addFriendQuery.value = "";
  } catch (e) {
    app.toastError(e, t("group.toast.addFail"));
  } finally {
    addingMemberId.value = null;
  }
}

/** 移除成员：先弹确认，再由 `confirmAction` 执行（复用本组件既有机制）。 */
function askRemoveMember(id: string) {
  pendingConfirm.value = { kind: "remove", targetId: id, name: memberProfile(id).name };
}

/**
 * 「移除」机器人（用户 2026-11-18）：与详情页的删除同一条链路（服务端撤销 + 清本地 +
 * 删记录），只是入口搬到成员行的「移除」按钮上 —— 群里看它就是一个成员，用户不会
 * 先去点开头像再找删除。
 */
function askRemoveBot(bot: BotView) {
  pendingConfirm.value = { kind: "removeBot", botId: bot.botId, name: bot.name };
}

/** 任命管理员（仅群主， additive 低风险 ⇒ 直接执行 + toast，与「加人」同档）。 */
async function appointAdmin(id: string) {
  if (!props.groupId) return;
  try {
    await chat.appointAdmin(props.groupId, id);
    app.toast(t("group.toast.adminAppointed", { name: memberProfile(id).name }), "success");
  } catch (e) {
    app.toastError(e, t("group.toast.adminAppointFail"));
  }
}

/** 撤销管理员（仅群主，可逆 ⇒ 直接执行 + toast）。 */
async function removeAdmin(id: string) {
  if (!props.groupId) return;
  try {
    await chat.removeAdmin(props.groupId, id);
    app.toast(t("group.toast.adminRemoved", { name: memberProfile(id).name }), "success");
  } catch (e) {
    app.toastError(e, t("group.toast.adminRemoveFail"));
  }
}

/** 转让群主（仅当前群主）：把管理权交给指定成员，避免换机后群无法管理。 */
function transferOwner(id: string) {
  if (!props.groupId) return;
  const p = memberProfile(id);
  pendingConfirm.value = { kind: "transfer", targetId: id, name: p.name };
}

/** 退出群聊（群主须先转让，后端会拒绝并给出提示）。 */
function leaveGroup() {
  if (!props.groupId) return;
  const name = group.value?.name ?? t("group.thisGroup");
  pendingConfirm.value = { kind: "leave", name };
}

/** 破坏性确认弹窗（ConfirmDialog）的文案：动作名、标题、正文与确认键都跟真实动作一致。 */
const confirmCopy = computed(() => {
  const a = pendingConfirm.value;
  if (!a) return { title: "", body: "", action: "" };
  if (a.kind === "transfer") {
    return {
      title: t("group.confirmTransfer.title"),
      body: t("group.confirmTransfer.body", { name: a.name }),
      action: t("group.confirmTransfer.action"),
    };
  }
  if (a.kind === "remove") {
    return {
      title: t("group.confirmRemove.title"),
      body: t("group.confirmRemove.body", { name: a.name }),
      action: t("group.confirmRemove.action"),
    };
  }
  if (a.kind === "removeBot") {
    return {
      title: t("group.confirmRemoveBot.title"),
      body: t("group.confirmRemoveBot.body", { name: a.name }),
      action: t("group.confirmRemoveBot.action"),
    };
  }
  return {
    title: t("group.confirmLeave.title"),
    body: t("group.confirmLeave.body", { name: a.name }),
    action: t("group.confirmLeave.action"),
  };
});

/** 确认弹窗的「确定」：按类型执行真实的破坏性操作（busy 期间两键与 Esc 都禁用）。 */
async function confirmAction() {
  const a = pendingConfirm.value;
  if (!a || !props.groupId || confirmBusy.value) return;
  confirmBusy.value = true;
  try {
    if (a.kind === "transfer") {
      await chat.transferGroupCreator(props.groupId, a.targetId);
      app.toast(t("group.toast.transferred", { name: a.name }), "success");
    } else if (a.kind === "remove") {
      await chat.removeGroupMember(props.groupId, a.targetId);
      app.toast(t("group.toast.removed", { name: a.name }), "success");
    } else if (a.kind === "removeBot") {
      await api.botDelete(a.botId);
      void invalidateBots(queryClient);
      app.toast(t("bot.deleted"), "success");
      // 会话列表里那扇 bot 会话由后端一并删除，这里让主窗口刷新一次。
      void chat.refreshConversations();
    } else {
      await chat.leaveGroup(props.groupId);
      app.toast(t("group.toast.left"), "success");
      emit("close");
    }
    pendingConfirm.value = null;
  } catch (e) {
    const key = a.kind === "transfer"
      ? "group.toast.transferFail"
      : a.kind === "remove"
        ? "group.toast.removeFail"
        : a.kind === "removeBot"
          ? "bot.deleteFailed"
          : "group.toast.leaveFail";
    app.toastError(e, t(key));
  } finally {
    confirmBusy.value = false;
  }
}
</script>

<template>
  <!-- 群管理面板比一般弹窗内容多（群名/公告/成员/添加/转让），用更宽的一档：
       默认 max-w-md 会挤成"瘦高"一条（用户 2026-09-17）。 -->
  <BaseModal :open="open" width="max-w-lg" :title="group ? t('group.manageTitle', { n: group.members.length }) : t('group.members')" @close="emit('close')">
    <template #header>
    <div v-if="group" :class="denseHeight ? 'space-y-2' : 'space-y-3'" data-group-header>
      <!-- 群名称：群主可改（用户 2026-09-17：改名并入本弹窗）。
           非群主**只读文本** —— 没权限就不给一个灰掉的输入框（改不了还长得像能改）。 -->
      <div>
        <div class="mb-1.5 flex items-center justify-between gap-2">
          <div class="flex min-w-0 items-center gap-2">
            <span class="text-meta text-[var(--gosslan-text-2)]">{{ t("group.rename.title") }}</span>
            <!-- 保护级别：只读小徽标（不阻塞发送/管理）；读失败显示「未知」，绝不冒充 v2。 -->
            <span
              v-if="protectionView"
              data-group-protection
              :data-protection-level="protectionView"
              :title="protectionHint"
              class="inline-flex shrink-0 items-center rounded-full border px-2 py-0.5 text-micro leading-none"
              :class="protectionView === 'v2'
                ? 'border-[var(--gosslan-primary)] bg-[var(--gosslan-primary-light)] text-[var(--gosslan-accent-ink)]'
                : 'border-[var(--gosslan-divider)] bg-[var(--gosslan-bg)] text-[var(--gosslan-text-2)]'"
            >{{ protectionLabel }}</span>
          </div>
          <!-- 只读那一档不给读数：非群主改不了，报"多少/上限"是凭空噪声。 -->
          <CharCounter v-if="canManage" :text="nameDraft" :max="MAX_GROUP_NAME_CHARS" />
        </div>
        <div v-if="protectionView === 'unknown'" class="text-caption text-[var(--gosslan-text-2)]">
          <p>{{ protectionHint }}</p>
          <button type="button" class="tap-safe text-[var(--gosslan-accent-ink)]"
            @click="protectionQuery.refetch()">{{ t("group.protection.recheck") }}</button>
        </div>
        <div v-if="canManage" class="flex items-center gap-2">
          <input
            v-model="nameDraft"
            :maxlength="MAX_GROUP_NAME_CHARS"
            class="gosslan-field h-10 w-full px-3 py-1.5 text-body outline-none"
            :placeholder="t('group.namePlaceholder')"
            :aria-label="t('group.name')"
            :disabled="renaming"
            @keydown.enter="ime.enter(saveName, $event)"
            @compositionstart="ime.onStart"
            @compositionend="ime.onEnd"
          />
          <PrimaryBtn
            size="dense"
            shrink
            :disabled="renaming || !nameDraft.trim() || nameDraft.trim() === group.name"
            @click="saveName"
            >
            {{ t("common.save") }}
          </PrimaryBtn>
        </div>
        <p v-else class="px-3 py-2 text-body text-[var(--gosslan-text)]">{{ group.name }}</p>
      </div>

      <div
        class="flex items-center justify-between gap-4 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-bg)] px-3"
        :class="denseHeight ? 'py-1.5' : 'py-2'"
      >
        <div class="min-w-0">
          <div class="text-body text-[var(--gosslan-text)]">{{ t("conv.dndOn") }}</div>
          <!-- 矮窗不铺副标题：这一行只是解释「仅抑制本机普通群通知」，不承重。 -->
          <div v-if="!denseHeight" class="mt-0.5 text-meta text-[var(--gosslan-text-2)]">{{ t("conv.dnd.hint") }}</div>
        </div>
        <SettingsToggle
          :model-value="groupDnd"
          :label="t('conv.dndOn')"
          :pending="groupDndPending"
          @update:model-value="toggleGroupDnd"
        />
      </div>

      <!-- 群公告：**群主/管理员有修改与清除入口，其他成员只读正文**（用户 2026-09-29 需求汇总八：
           "群详情中可查看公告"）。修改不再在面板内展开输入区（会挤掉成员列表），
           改为打开独立弹窗；修改旁提供「清除」入口（二次确认后同步全群）。 -->
      <div>
        <template v-if="isOwner || isAdmin">
          <div class="flex min-w-0 items-center gap-2">
            <span class="shrink-0 text-meta text-[var(--gosslan-text-2)]">{{ t("group.announce") }}</span>
            <span
              class="min-w-0 flex-1 truncate text-body text-[var(--gosslan-text)]"
              :title="currentAnnouncement?.text || ''"
            >{{ currentAnnouncement?.text || t("group.announceEmpty") }}</span>
            <button
              type="button"
              data-announce-toggle
              class="tap-safe shrink-0 rounded-[var(--gosslan-radius-md)] px-2 py-1 text-meta text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]"
              @click="openAnnounceEditor"
            >
              {{ currentAnnouncement ? t("group.announceEdit") : t("group.announcePublish") }}
            </button>
            <button
              v-if="currentAnnouncement"
              type="button"
              data-announce-clear
              class="tap-safe shrink-0 rounded-[var(--gosslan-radius-md)] px-2 py-1 text-meta text-[var(--gosslan-danger-ink)] transition hover:bg-[var(--gosslan-danger-soft)] disabled:opacity-50"
              :disabled="clearingAnnouncement"
              :title="t('group.announceClearTitle')"
              :aria-label="t('group.announceClearTitle')"
              @click="announceClearOpen = true"
            >
              {{ t("common.clear") }}
            </button>
          </div>
        </template>
        <template v-else>
          <div class="mb-1.5 flex items-baseline justify-between gap-2">
            <span class="text-meta text-[var(--gosslan-text-2)]">{{ t("group.announce") }}</span>
          </div>
          <!-- 公告是面板里的次级信息：默认最多 3 行，超出折叠，展开按钮在尾部。 -->
          <ClampedText
            v-if="currentAnnouncement?.text"
            :text="currentAnnouncement.text"
            importance="compact"
            class="gosslan-selectable px-3 py-2 text-body text-[var(--gosslan-text)]"
          >
            {{ currentAnnouncement.text }}
          </ClampedText>
          <p v-else class="px-3 py-2 text-body text-[var(--gosslan-text-2)]">{{ t("group.announceEmpty") }}</p>
        </template>
      </div>
    </div>
    </template>

    <div v-if="group" data-member-list>
      <!-- 当前成员：移除成员后该行淡出，余下成员平滑补位（规范：删除要有出场） -->
      <TransitionGroup name="list-row" tag="div" class="space-y-0.5">
        <div
          v-for="row in memberRows"
          :key="row.id"
          data-member-row
          :data-member-id="row.id"
          class="flex items-center gap-2 rounded-[var(--gosslan-radius-md)] px-2 py-1"
          @contextmenu="onContextMenu(row, $event)"
        >
          <!-- 成员卡：内容抽到 `MemberCardBody`，与群消息头像共用一份（2026-12-02）。 -->
          <MemberCardPopover
            v-if="!row.isBot"
            :open="activeMemberId === row.id"
            :device-id="row.id"
            :name="row.name"
            :avatar="row.avatar ?? null"
            :online="row.online"
            :badge="group.creator === row.id ? 'owner' : group.admins.includes(row.id) ? 'admin' : null"
            :can-start-chat="canStartMemberChat(row.id)"
            side="right"
            @update:open="(open) => onMemberPopoverOpenChange(row.id, open)"
            @start-chat="startMemberChat(row.id)"
            @view-profile="viewProfile(row.id)"
          >
            <button
              type="button"
              data-member-avatar
              class="relative shrink-0 rounded-full"
              :aria-label="t('group.member.viewProfile', { name: row.name })"
            >
              <AvatarBox
                class="h-8 w-8"
                :class="!row.online ? 'grayscale opacity-70' : ''"
                :id="row.id"
                :src="row.avatar ?? null"
              />
              <span
                class="absolute bottom-0 right-0 h-2.5 w-2.5 rounded-full border-2 border-[var(--gosslan-panel)]"
                :class="row.online ? 'bg-[var(--gosslan-success)]' : 'bg-[var(--gosslan-status-offline)]'"
                aria-hidden="true"
              ></span>
            </button>
          </MemberCardPopover>
          <!-- 机器人不进成员卡：点它打开机器人详情（口径不变）。 -->
          <button
            v-else
            type="button"
            data-member-avatar
            class="relative shrink-0 rounded-full"
            :aria-label="t('bot.openDetail', { name: row.name })"
            @click="openBotDetail(row.bot!)"
          >
            <AvatarBox class="h-8 w-8" :id="row.id" :src="row.avatar ?? null" />
            <span
              class="pointer-events-none absolute -bottom-0.5 -right-0.5 flex h-4 w-4 items-center justify-center rounded-full border-2 border-[var(--gosslan-panel)] bg-[var(--gosslan-primary-active)] text-micro leading-none text-[var(--gosslan-on-primary)]"
              :title="t('bot.listBadge')"
              aria-hidden="true"
            >{{ t("bot.badgeShort") }}</span>
          </button>
          <div class="flex min-w-0 flex-1 items-center gap-1.5">
            <button
              type="button"
              class="truncate text-left text-body font-medium hover:underline"
              :title="row.name"
              :aria-label="row.isBot ? t('bot.openDetail', { name: row.name }) : t('group.member.viewProfile', { name: row.name })"
              @click="row.isBot ? openBotDetail(row.bot!) : toggleMemberPopover(row.id)"
            >
              {{ row.name }}
            </button>
            <Icon name="crown" v-if="group.creator === row.id" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-warning-ink)]" :title="t('group.owner')" :label="t('group.owner')" />
            <Icon name="shield" v-else-if="group.admins.includes(row.id)" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-accent-ink)]" :title="t('group.admin')" :label="t('group.admin')" />
            <span v-if="row.id === myId" class="shrink-0 text-caption text-[var(--gosslan-text-2)]">{{ t("group.me") }}</span>
            <span class="shrink-0 text-caption text-[var(--gosslan-text-2)]">
              {{ row.isBot ? t("bot.listBadge") : row.online ? t("common.online") : t("common.offline") }}
            </span>
          </div>
          <!-- 管理操作：转让群主**仅群主**；任免管理员**仅群主**；踢人群主/管理员皆可。
               三者都不能操作自己，踢人/任免还不能操作群主本人（群主是最终权威）。 -->
          <button
            v-if="!row.isBot && isOwner && row.id !== myId"
            class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-warning-soft)] hover:text-[var(--gosslan-warning-ink)]"
            :title="t('group.transferOwner', { name: row.name })" :aria-label="t('group.transferOwner', { name: row.name })"
            @click="transferOwner(row.id)"
          >
            <Icon name="arrow-right-left" class="h-3.5 w-3.5" />
          </button>
          <button
            v-if="!row.isBot && isOwner && row.id !== myId && row.id !== group.creator && group.admins.includes(row.id)"
            class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-warning-soft)] hover:text-[var(--gosslan-warning-ink)]"
            :title="t('group.removeAdmin', { name: row.name })" :aria-label="t('group.removeAdmin', { name: row.name })"
            @click="removeAdmin(row.id)"
          >
            <Icon name="shield-alert" class="h-3.5 w-3.5" />
          </button>
          <button
            v-else-if="!row.isBot && canAppointAdmin && row.id !== myId && row.id !== group.creator"
            class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-accent-ink)]"
            :title="t('group.appointAdmin', { name: row.name })" :aria-label="t('group.appointAdmin', { name: row.name })"
            @click="appointAdmin(row.id)"
          >
            <Icon name="shield" class="h-3.5 w-3.5" />
          </button>
          <!-- 机器人也走这个入口（用户 2026-11-18）：对它来说「移除」= 删除机器人。 -->
          <button
            v-if="canManage && (row.isBot || (row.id !== myId && row.id !== group.creator))"
            class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-danger-soft)] hover:text-[var(--gosslan-danger-ink)]"
            :title="row.isBot ? t('bot.action.delete') : t('group.removeMember', { name: row.name })"
            :aria-label="row.isBot ? t('bot.action.delete') : t('group.removeMember', { name: row.name })"
            @click="row.isBot ? askRemoveBot(row.bot!) : askRemoveMember(row.id)"
          >
            <Icon name="user-minus" class="h-3.5 w-3.5" />
          </button>
        </div>
        </TransitionGroup>
        <StateBlock
          v-if="group.members.length === 0"
          kind="empty"
          compact
          :title="t('group.noMembers')"
        />
    </div>
    <StateBlock
      v-else
      kind="empty"
      compact
      :title="t('group.notFound')"
    />

    <template #footer>
    <div v-if="group" class="space-y-3" data-group-footer>
      <!-- 群任务分区：只给"有几项、各什么状态"+入口，完整列表在 GroupTasksPanel
           （成员面板已经装了成员列表 + 添加成员，再塞一张任务清单会把两个用途挤在一起） -->
      <div
        class="rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)]"
        :class="denseHeight ? 'p-2' : 'p-2.5'"
      >
        <div class="flex items-center justify-between gap-2">
          <div class="flex min-w-0 items-center gap-1.5 text-body font-medium">
            <Icon name="list-checks" class="h-4 w-4 shrink-0 text-[var(--gosslan-text-2)]" aria-hidden="true" />
            <span class="truncate" :title="t('todo.title')">{{ t("todo.title") }}</span>
            <span v-if="todoSummary.total" class="shrink-0 text-caption font-normal text-[var(--gosslan-text-2)]">
              {{ t("todo.doneCount", { n: todoSummary.done, total: todoSummary.total }) }}
            </span>
          </div>
          <button
            class="tap-safe flex shrink-0 items-center gap-1 rounded-[var(--gosslan-radius-md)] px-2 py-1 text-meta text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]"
            :aria-busy="tasksOpening || undefined"
            @click="emit('open-tasks')"
          >
            <!-- 与聊天头部那颗按钮同一份反馈：桌面端这一下是去开**独立窗口**，
                 窗口建出来之前必须让人看见"点到了、在开"（见 `ChatHeader.vue` 的说明）。 -->
            <Spinner v-if="tasksOpening" size-class="h-3.5 w-3.5" decorative />
            {{ todoSummary.total ? t("todo.viewAll") : t("todo.create") }}
          </button>
        </div>
        <div v-if="todoSummary.total" class="flex flex-wrap items-center gap-x-2.5 gap-y-1 text-caption" :class="denseHeight ? 'mt-1' : 'mt-1.5'">
          <span
            v-for="s in TODO_STATUSES"
            v-show="todoSummary.byStatus[s]"
            :key="s"
            :class="TODO_STATUS_CLASS[s]"
          >
            {{ t(TODO_STATUS_LABEL_KEY[s]) }} {{ todoSummary.byStatus[s] }}
          </span>
        </div>
        <StateBlock
          v-else-if="todoRowsLoaded"
          inline
          kind="empty"
          :title="t('todo.empty')"
          class="mt-1.5"
        />
        <StateBlock
          v-else-if="todoRowsError"
          inline
          kind="error"
          :title="errorText(todoRowsError, t('todo.loadFail'))"
          :retry-label="t('common.retry')"
          class="mt-1.5"
          @retry="retryTodoRows"
        />
        <StateBlock v-else inline kind="loading" :title="t('todo.loading')" class="mt-1.5" />
      </div>

      <!-- 添加成员（群主/管理员）：**独立弹窗**（用户 2026-12-01）。
           旧实现是在这个 footer 里原地展开一列候选好友 —— 面板本身是「成员列表 + 任务 + 操作」
           三块叠在一起，再塞一列候选就把高度撑爆：面板样式被挤坏、候选列也滚不动。
           改成另开一个弹窗：点一条即加、加完立刻关，成员列表回原面板就地更新。 -->
      <template v-if="canManage">
        <div :class="denseHeight ? 'space-y-1.5' : 'space-y-2'">
          <button
            class="flex w-full items-center justify-center gap-1.5 rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-bg)] text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]"
            :class="denseHeight ? 'py-1.5 text-meta' : 'py-2 text-body'"
            @click="showAdd = true"
          >
            <Icon name="plus" class="h-4 w-4" aria-hidden="true" />
            {{ t("group.addMember") }}
          </button>
          <!-- 添加群机器人（同样只有群主/管理员能操作） -->
          <button
            class="flex w-full items-center justify-center gap-1.5 rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-bg)] text-[var(--gosslan-text)] transition hover:bg-[var(--gosslan-hover)]"
            :class="denseHeight ? 'py-1.5 text-meta' : 'py-2 text-body'"
            @click="botWizardOpen = true"
          >
            <Icon name="sparkles" class="h-4 w-4 text-[var(--gosslan-accent-ink)]" aria-hidden="true" />
            {{ t("bot.wizard.addGroup") }}
          </button>
        </div>

        <BotSetupWizard
          :open="botWizardOpen"
          scope="group"
          :group-id="groupId"
          :group-name="group?.name ?? null"
          @close="botWizardOpen = false"
          @created="() => { void invalidateBots(queryClient); }"
        />
        <BotDetailModal
          :open="botDetailOpen"
          :bot="botDetail"
          @close="botDetailOpen = false"
          @deleted="() => { botDetailOpen = false; botDetail = null; void invalidateBots(queryClient); }"
          @changed="(b: BotView) => { botDetail = b; void invalidateBots(queryClient); }"
        />
</template>

      <!-- 退出群聊：群主须先转让后再退出（后端会拒绝群主直接退群） -->
      <button
        v-if="!isOwner"
        class="flex w-full items-center justify-center gap-1.5 rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] py-2 text-body text-[var(--gosslan-danger-ink)] transition hover:bg-[var(--gosslan-danger-soft)]"
        @click="leaveGroup"
      >
        <Icon name="log-out" class="h-4 w-4" />
        {{ t("group.leave") }}
      </button>
      <!-- 矮窗省掉这两句说明：它们只是操作提示，不承重；高度让给成员列表。 -->
      <p v-if="!denseHeight && !canManage" class="text-caption text-[var(--gosslan-text-2)]">
        {{ protectionView === "legacy" ? t("group.manageHint") : t("group.protection.ownerHint") }}
      </p>
      <p v-else-if="!denseHeight" class="text-caption text-[var(--gosslan-text-2)]">
        {{ t("group.leaveHint") }}
      </p>
    </div>
    </template>
  </BaseModal>

  <!-- N6-2 成员行右键菜单：整表一个实例，用 `ctx` 记住是那一行 -->
  <ContextMenu v-if="ctx" :x="ctx.x" :y="ctx.y" @close="ctx = null">
    <DropdownMenuItem class="gosslan-menu-item" @select="mentionMember(ctx.id)">
      <Icon name="at-sign" class="h-3.5 w-3.5" />
      {{ t("group.mentionMember") }}
    </DropdownMenuItem>
    <DropdownMenuItem class="gosslan-menu-item" @select="viewProfile(ctx.id)">
      <Icon name="user-round" class="h-3.5 w-3.5" />
      {{ t("friend.openProfile", { name: ctx.name }) }}
    </DropdownMenuItem>
  </ContextMenu>

  <!-- 修改 / 发布群公告：独立弹窗（不在面板头部展开输入区，不挤占成员列表高度）。 -->
  <BaseModal
    :open="announceEditOpen"
    width="max-w-lg"
    :title="currentAnnouncement ? t('group.announceEditTitle') : t('group.announcePublishTitle')"
    @close="closeAnnounceEditor"
  >
    <div class="space-y-3">
      <p class="text-meta leading-relaxed text-[var(--gosslan-text-2)]">{{ t("group.announceModalHint") }}</p>
      <div>
        <div class="mb-1.5 flex items-baseline justify-between gap-2">
          <label for="group-announce-input" class="text-meta text-[var(--gosslan-text-2)]">{{ t("group.announce") }}</label>
          <!-- 公告是会被**整段替换**的字段：粘一条超长的进来、maxlength 静默砍掉尾巴，
               发出去的公告就少了半段而人不知道。读数只在编辑这一档出现。 -->
          <CharCounter :text="announceDraft" :max="MAX_ANNOUNCEMENT_CHARS" />
        </div>
        <textarea
          id="group-announce-input"
          ref="announceEl"
          v-model="announceDraft"
          :maxlength="MAX_ANNOUNCEMENT_CHARS"
          rows="4"
          data-announce-input
          aria-keyshortcuts="Meta+Enter Control+Enter"
          class="gosslan-field w-full resize-none px-3 py-2 text-body outline-none"
          :placeholder="t('group.announcePlaceholder')"
          :aria-label="t('group.announce')"
          @keydown.meta.enter.prevent="ime.enter(publishAnnouncement, $event)"
          @keydown.ctrl.enter.prevent="ime.enter(publishAnnouncement, $event)"
          @compositionstart="ime.onStart"
          @compositionend="ime.onEnd"
        ></textarea>
      </div>
      <p class="text-caption text-[var(--gosslan-text-2)]">{{ t("group.announceEnterHint") }}</p>
    </div>
    <template #footer>
      <div class="flex justify-end gap-2">
        <SecondaryBtn variant="outline" size="large" :disabled="publishing" @click="closeAnnounceEditor">
          {{ t("common.cancel") }}
        </SecondaryBtn>
        <PrimaryBtn
          size="large"
          :disabled="publishing || !announceDraft.trim() || announceUnchanged"
          @click="publishAnnouncement"
        >
          <Spinner v-if="publishing" size-class="h-4 w-4" decorative />
          {{ currentAnnouncement ? t("group.announceSave") : t("group.announcePublish") }}
        </PrimaryBtn>
      </div>
    </template>
  </BaseModal>

  <ConfirmDialog
    :open="announceClearOpen && !!currentAnnouncement"
    :title="t('group.announceClearTitle')"
    :body="t('group.announceDeleteBody')"
    :confirm-label="t('common.clear')"
    :busy="clearingAnnouncement"
    @cancel="announceClearOpen = false"
    @confirm="clearAnnouncement"
  />

  <!-- 添加成员：独立弹窗（原因见 footer 那段注释）。
       点一条即加、加完立刻关（`addMember` 成功后 `showAdd = false`），成员列表回原面板就地更新。 -->
  <BaseModal
    :open="showAdd && !!group"
    width="max-w-md"
    :title="t('group.addMember')"
    @close="showAdd = false"
  >
    <div v-if="group" data-add-member-list>
      <p class="mb-2 text-caption text-[var(--gosslan-text-2)]">{{ t("group.selectFriends") }}</p>
      <SearchField
        v-if="showAddSearch"
        v-model="addFriendQuery"
        class="mb-2 w-full"
        :placeholder="t('group.searchMembers')"
        :aria-label="t('group.searchMembers')"
      />
      <div class="space-y-0.5">
        <!-- 真按钮（不是 `div @click`）：键盘要能 Tab 到并回车添加 -->
        <button
          v-for="f in filteredAddableFriends"
          :key="f.device_id"
          type="button"
          data-add-member-row
          class="flex min-h-11 w-full items-center gap-2 rounded-[var(--gosslan-radius-md)] px-2 py-2 text-left transition hover:bg-[var(--gosslan-hover)] disabled:opacity-60"
          :title="f.nickname"
          :aria-label="`${t('group.addMember')} ${f.nickname}`"
          :disabled="addingMemberId !== null"
          @click="addMember(f)"
        >
          <AvatarBox class="h-8 w-8 shrink-0" :id="f.device_id" :src="f.avatar" />
          <span class="min-w-0 flex-1 truncate text-body text-[var(--gosslan-text)]" :title="f.nickname"><HighlightText :text="f.nickname" :keyword="addFriendQuery" /></span>
          <Spinner v-if="addingMemberId === f.device_id" size-class="h-3.5 w-3.5" decorative />
          <Icon v-else name="plus" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)]" aria-hidden="true" />
        </button>
        <StateBlock
          v-if="addableFriends.length === 0"
          kind="empty"
          compact
          :title="t('group.allInGroup')"
          class="py-3"
        />
        <StateBlock
          v-else-if="filteredAddableFriends.length === 0"
          kind="empty"
          compact
          :title="t('group.noMatchFriends')"
          class="py-3"
        />
      </div>
    </div>
    <template #footer>
      <div class="flex justify-end">
        <SecondaryBtn variant="outline" size="large" @click="showAdd = false">
          {{ t("common.close") }}
        </SecondaryBtn>
      </div>
    </template>
  </BaseModal>

  <!-- 破坏性操作二次确认（统一走 ConfirmDialog：busy 期间两键与 Esc 都禁用，动作名与按钮一致） -->
  <ConfirmDialog
    :open="!!pendingConfirm"
    :title="confirmCopy.title"
    :body="confirmCopy.body"
    :confirm-label="confirmCopy.action"
    :busy="confirmBusy"
    @cancel="pendingConfirm = null"
    @confirm="confirmAction"
  />
</template>
