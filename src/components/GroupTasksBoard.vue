<script setup lang="ts">
/**
 * 群任务**看板**（无壳）：应用内弹窗（`GroupTasksPanel`）与独立窗口（`GroupTodosWindow`）
 * 共用这一份，区别只在 `standalone`（窗口形态：撑满高度、内部滚动占满剩余空间）。
 *
 * **观感（用户 2026-09-17：「还是太丑，至少要参考飞书/微信/钉钉」）**：走**微信式极简** ——
 * 无卡片无边框，纯列表行 + 分组小标题 + 分割线，尽量少色块；行内只保留
 * **固定编号 + 标题 + 状态 + 元信息**（描述/图片/所有操作点开**任务详情**看，见 `TodoDetailDialog`），
 * 这样行高统一（不再"行高参差、满屏 pill"）。
 *
 * **归档**：不再自动归档（完成只记 `doneAt`）——「已归档」是顶部标签页里的一档（带计数），
 * 完成后可手动归档（**全体群成员都可以**，用户 2026-09-24 #37），
 * 没手动归档的满 7 天由 `isEffectivelyArchived` 自动归档。
 *
 * **数据来源**：`foldTodos(该群会话的已加载消息)`。任务与群公告同属 `Card` kind ——
 * 不进消息时间线，只在这里折叠展示。⚠️ 只统计**已加载的消息页**（既有架构口径）。
 *
 * **权限**：与后端 `commands::may_change_todo` 一致（`canUpdateTodo` / `canEditAssignees` /
 * `canArchiveOrReopenTodo` 是显示用的镜像）—— 界面只是"不给按钮"，真正的拦截在后端命令里。
 */
import { useNowMs } from "@/utils/nowTick";
import { computed, nextTick, onBeforeUnmount, onMounted, onUnmounted, ref, watch } from "vue";
import { useQueryClient } from "@tanstack/vue-query";
import { useBotsQuery } from "@/composables/useBotsQuery";
import { invalidateBots } from "@/utils/botsQuery";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import { useEventListener, useResizeObserver } from "@vueuse/core";
import {
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuPortal,
  DropdownMenuRoot,
} from "reka-ui";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { isAndroid, isMac } from "@/utils/platform";
import { decideDefaultFilter } from "@/utils/todoFilter";
import {
  advanceSeen,
  countUnseen,
  loadSeen,
  pruneSeen,
  saveSeen,
  seenScopeKey,
  type SeenMap,
} from "@/utils/todoReplySeen";
import { dropPointToCss } from "@/utils/dropPoint";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import { motion, useReducedMotion } from "@/utils/motion";
import { motionEase, motionMs, motionSeconds } from "@/utils/motionTokens";
import { sleep } from "@/utils/defer";
import { useMemberProfile } from "@/composables/useMemberProfile";
import { useMentionContext } from "@/composables/useMentionContext";
import BaseModal from "@/components/BaseModal.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import { useImagePreviewStore } from "@/stores/useImagePreview";
import TodoDetailDialog from "@/components/TodoDetailDialog.vue";
import TodoDetailActions from "@/components/TodoDetailActions.vue";
import TodoDetailFields from "@/components/TodoDetailFields.vue";
import TodoImageThumb from "@/components/TodoImageThumb.vue";
import TodoPickField from "@/components/TodoPickField.vue";
import TodoIconPicker from "@/components/TodoIconPicker.vue";
import TodoAttrDateField from "@/components/TodoAttrDateField.vue";
import TodoAttrTypeField from "@/components/TodoAttrTypeField.vue";
import TodoAttrTagsField from "@/components/TodoAttrTagsField.vue";
import CharCounter from "@/components/ui/CharCounter.vue";
import type { TodoFocusRequest } from "@/types";
import type { TodoTagCandidate } from "@/api";
import {
  TODO_CATEGORIES, TODO_CATEGORY_LABEL_KEY, TODO_CATEGORY_ICON_CLASS, TODO_CATEGORY_PILL, TODO_PRIORITIES, TODO_PRIORITY_LABEL_KEY, TODO_PRIORITY_ICON_CLASS, TODO_PRIORITY_PILL, TODO_SELECTABLE_STATUSES, TODO_STATUS_BAR, TODO_STATUS_CLASS, TODO_STATUS_DEFAULT, TODO_STATUS_LABEL_KEY, TODO_STATUS_PILL, assigneesInGroup, autoArchiveDaysLeft, buildTodoHistory, canArchiveOrReopenTodo, canEditAssignees, canUpdateTodo, foldTodos, foldTodoReplies, foldTodoRepliesByTodo, isBotOwnedTodo, isEffectivelyArchived, isTodoTerminalStatus, parseTodo, todoCategoryName, todoCode, todoRowTimeText, type TodoHistoryEntry, type TodoImage, type TodoItem, type TodoCategory, type TodoPriority, type TodoStatus, TODO_CUSTOM_ICON_DEFAULT, type TodoCustomIcon, } from "@/utils/todos";
import {
  isTodoRowsLoaded,
  todoRowsLoadState,
  MAX_TODO_DESC_CHARS,
  MAX_TODO_IMAGES,
  MAX_TODO_TITLE_CHARS,
} from "@/utils/todos";
import Icon from "@/components/ui/Icon.vue";
import type { IconName } from "@/components/ui/iconRegistry";
import { TODO_CUSTOM_ICON_NAMES } from "@/utils/todoCustomIcons";
import { errorText } from "@/composables/useErrorText";
import { useImeEnterGuard } from "@/composables/useImeEnterGuard";
import { useAutoGrowTextarea } from "@/composables/useAutoGrowTextarea";
import { useCopyToast } from "@/composables/useCopyToast";
import { api } from "@/api";
import { useExclusivePopup } from "@/composables/useExclusivePopup";
import { MAX_TODO_IMAGE_BYTES, TODO_IMAGE_LIMIT_MB } from "@/utils/imageBytes";
import {
  canRollback,
  isLatestReadSeq,
  nextReadSeq,
  settle,
  type SettleState,
} from "@/utils/optimistic";
import { currentLocale, t } from "@/i18n";
import {
  localToday,
  TODO_STAGE_LABEL_KEY,
  TODO_STAGE_PILL,
  todoActionPermissions,
  todoIsOverdue,
  todoStage,
  type TodoStage,
} from "@/utils/todoStage";
import type { TodoActionPermissions } from "@/utils/todoStage";
import { MAX_TODO_NOTE_CHARS } from "@/utils/todos";
import { storageGet, storageRemove, storageSet } from "@/utils/safeStorage";
import { archivedBadge, groupActiveTodos } from "@/utils/todoBoard";
import { isTodoBoardMine } from "@/utils/todoPredicates";
import {
  filterActiveBoardTodos,
  inActivePersonalProgress,
  personalMarkAction,
  rowQuickAction,
  type BoardMainView,
  type PersonalMarkAction,
  type PersonalProgress,
} from "@/utils/todoBoardView";
import {
  isPendingShipStorageKey,
  loadPendingShip,
  pendingShipIdsFor,
  prunePendingShipStorageForGroup,
  prunePendingShipStorageForTodo,
  togglePendingShipMark,
  type PendingShipMap,
} from "@/utils/todoPendingShip";
import { markTodoHelpSeen, readTodoHelpSeen, shouldAutoOpenTodoHelp } from "@/utils/todoHelp";
import GroupTasksHelp from "@/components/GroupTasksHelp.vue";
import DangerBtn from "@/components/ui/DangerBtn.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import { createInitScope, type InitScope } from "@/utils/initScope";
import SettingsSelect from "@/components/ui/SettingsSelect.vue";
import { POPOVER_EDGE } from "@/utils/popoverBounds";

const props = defineProps<{
  groupId: string | null;
  open?: boolean;
  /**
   * 每次「被重新打开」的序号（独立窗口形态用）。同一群重开时组件不重挂，
   * 靠它触发一次默认页签重判；内嵌弹窗形态走 `open` 的翻转，不需要它。
   */
  resetSeq?: number;
  standalone?: boolean;
  /**
   * 独立窗口形态的「左列表 + 右详情」两栏（用户 2026-11-08）。
   * 只在容器够宽时生效：窗口被拖窄会回退单栏（详情仍走原弹窗），
   * 数据仍是这一份 `foldTodos` 结果，不复制第二份状态。
   */
  twoPane?: boolean;
  /** 整页壳里撑满剩余高度，滚动只留给下面的任务列表。 */
  fill?: boolean;
  /**
   * 打开看板时要**直达详情**的那条任务（用户 #23：点时间线上的任务卡片，不是只把看板翻开）。
   * 独立窗口形态没有这个入参（跨文档传参要新造通道，见 `ChatWindow.openTasks` 的注释），
   * 所以只在应用内弹窗/移动端生效。
   */
  /**
   * 打开看板时要落到哪一条、怎么落（用户 #23 / 负责人 2026-10-29）：
   * `detail` 展开详情（底部「查看任务」）、`highlight` 只滚过去闪一下（卡片上半区）。
   * 独立窗口形态不走这个 prop（它通过 `focusTodo()` 这个暴露方法投递）。
   */
  focus?: TodoFocusRequest | null;
}>();

const app = useAppStore();
const reducedMotion = useReducedMotion();
/** 行内相对新旧与自动归档共用共享时钟；30 秒一跳，不为每行各起定时器。 */
const nowMs = useNowMs();

/**
 * 任务行在分组之间移动（改状态/归档）属于"结构性变化"，取 `--gosslan-duration`
 * （桌面 240 / 移动 280），与弹窗、整页转场同一档；曲线走同一个 `--gosslan-ease`。
 * 原来是 stiffness 500 / damping 40 的弹簧，参数不在任何令牌里，改令牌时它不跟。
 * reduced-motion 下时长归零：行直接落到新分组，状态变化本身仍然可见。
 */
const todoLayoutTransition = computed(() =>
  reducedMotion.value
    ? { duration: 0 }
    : {
        type: "tween" as const,
        duration: motionSeconds("--gosslan-duration"),
        ease: motionEase(),
      },
);
const chat = useChatStore();
type TodoUpdatePatch = Parameters<typeof chat.updateTodo>[2];
/** 全局图片预览（#40）：本组件只给数组与来源标记，渲染与切换在那唯一的一份实例里。 */
const preview = useImagePreviewStore();
const { memberProfile, myId } = useMemberProfile();
/** @ 渲染的判定输入：与聊天正文同一份推导（`useMentionContext`），再注入给详情弹窗。 */
const { mentionNames, selfMention } = useMentionContext(() => props.groupId);

const convId = computed(() => (props.groupId ? `group:${props.groupId}` : ""));
const group = computed(() => chat.groups.find((g) => g.id === props.groupId) ?? null);
const groupCreator = computed(() => group.value?.creator ?? "");
/** 本群管理员名单（与群主同权编辑任务，见 `canUpdateTodo` 的管理员档）。 */
const groupAdmins = computed<string[]>(() => group.value?.admins ?? []);
/** 本群成员名单（归档/还原那条窄档的判据：只给本群成员，见 `canArchiveOrReopenTodo`）。 */
const groupMembers = computed<string[]>(() => group.value?.members ?? []);
const currentGroupMember = computed(() => !!myId.value && groupMembers.value.includes(myId.value));
/**
 * 可指派 = 当前群成员。已退群的历史指派人不进候选；保存时再兜底过滤一次。
 *
 * ⚠️ 空表 = **群资料还没加载**，不是"这个群没有成员"：此时候选区为空（用户选不到人），
 * 而 `assigneesInGroup` 对空表是 fail-open（原样返回）—— 两件事刻意不同：
 * 前者是"不给你乱选"，后者是"别把历史指派误删光"。真要收缩成员表，等资料到位再说。
 */
/**
 * 本群机器人（假身份 `bot:<id>`）——机器人发的任务负责人就是它，也要出现在候选里（2026-11-19）。
 * 与 GroupMemberPanel 同源：scope=group 且 target.groupId 匹配本群。
 */
const botsQuery = useBotsQuery();
const queryClient = useQueryClient();
const botScope = createInitScope();
onMounted(() => {
  void api
    .onBotChanged(() => { void invalidateBots(queryClient); })
    .then((off) => botScope.onDispose(off))
    .catch(() => {});
});
const groupBots = computed(() =>
  (botsQuery.data.value ?? []).filter((b) => b.scope === "group" && b.target.groupId === props.groupId),
);
const groupBotAssignees = computed<string[]>(() => groupBots.value.map((b) => `bot:${b.botId}`));

/** bot 假身份显示成机器人名（memberProfile 只认真实 device_id，bot: 会落到「未知成员」）。 */
function displayMemberName(id: string): string {
  if (id.startsWith("bot:")) {
    const botId = id.slice(4);
    return groupBots.value.find((b) => b.botId === botId)?.name ?? t("bot.unknownName", { id: botId });
  }
  return memberProfile(id).name;
}

/**
 * 指派候选人。机器人**只放在机器人任务的候选里**（那条指派被锁定、仅用于显示机器人名）；
 * 真人任务的候选必须排除 bot —— 后端 `bot_assignee_injection_violation` 会拒绝对真人任务
 * 新增 bot 指派人（2026-11-19 安全修），界面若仍列出机器人，用户勾了保存必失败（2026-11-20 审计修）。
 */
const assignableMembers = computed<string[]>(() =>
  draftAssigneeLocked.value
    ? [...groupMembers.value, ...groupBotAssignees.value]
    : [...groupMembers.value],
);

/**
 * 行内状态切换的**乐观覆盖**：`todoId -> 临时状态`。
 *
 * 点下拉/详情里的状态后立刻换组，IPC 回来再摘掉；失败时若这次请求仍是"最新一次"，
 * 就撤回覆盖并弹后端给的具名原因。成功不弹提示（与行内状态菜单的既有口径一致）。
 */
const optimisticStatus = ref<Record<string, TodoStatus>>({});
/** 每条任务自己的状态请求序号：只有最新一次的失败才允许撤回（`utils/optimistic.ts` 的判据）。 */
const statusSeq = new Map<string, number>();

/** 折叠出全部任务（按创建版本从新到旧），再拆成「活动」与「已归档」。 */
/** 取数口：那份**全表读**的任务行，不是有上界的消息缓存（`#154-9`；语义见 store 里 groupTodoRows 的注释）。 */
const todos = computed(() =>
  foldTodos(chat.groupTodoRows[convId.value] ?? []).map((x) => {
    const pending = optimisticStatus.value[x.todoId];
    return pending && pending !== x.status ? { ...x, status: pending } : x;
  }),
);
/**
 * 首屏补读 + 它自己的三态。
 *
 * 面板/独立任务窗都可能先于启动时那次 bulk 读打开 ⇒ 按需补读，读过就不再打 IPC。
 * 这一读是**异步 IPC**：失败时若什么都不画，下面的 `shownCount === 0` 会把
 * 「读失败」显示成「暂无任务」—— 假空态，用户没有任何重试入口。
 * 因此这里自己持有 loading/error：`rowsLoaded` 为假且没有错误 ⇒ 加载中；
 * 有错误 ⇒ 错误块 + 重试。读失败的原因由 store 记在 `groupTodoRowsErrors`
 * （三个入口共用一份单飞），这里只负责呈现。
 *
 * `open` 一起看：同一群关掉再打开时也要重新试一次（尤其上次失败过）。
 */
const rowsState = computed(() =>
  convId.value
    ? todoRowsLoadState(chat.groupTodoRows, chat.groupTodoRowsErrors, convId.value)
    : { status: "ready" as const, error: "" },
);
const rowsLoading = ref(false);
async function loadTodoRows() {
  const id = props.groupId;
  if (!id) return;
  if (isTodoRowsLoaded(chat.groupTodoRows, `group:${id}`)) return;
  rowsLoading.value = true;
  try {
    await chat.ensureGroupTodoRows(`group:${id}`);
  } finally {
    rowsLoading.value = false;
  }
}
/**
 * 历史标签候选池（后端按 `use_count` / `last_used_at` 排序，并顺手清理长期未用的）。
 *
 * 读失败**不弹错**：候选只是"复用入口"，自定义输入仍然可用；为一次辅助数据打断
 * 属性编辑反而更糟（一致性口径：主链路失败才 toast）。
 */
const tagCandidates = ref<TodoTagCandidate[]>([]);
async function loadTagCandidates() {
  if (!props.groupId) return;
  try {
    tagCandidates.value = await api.listGroupTodoTags(props.groupId);
  } catch {
    tagCandidates.value = [];
  }
}

watch(
  [() => props.groupId, () => props.open],
  ([id, open]) => {
    if (id && open !== false) {
      // 成员可能在别处/离线期间退群：打开看板时拉一次最新群资料，指派人候选不拿旧名单。
      void chat.refreshGroups().catch(() => {});
      void loadTodoRows();
      void loadTagCandidates();
    }
  },
  { immediate: true },
);
const activeTodos = computed(() => todos.value.filter((x) => !isEffectivelyArchived(x, nowMs.value)));
const archivedTodos = computed(() => todos.value.filter((x) => isEffectivelyArchived(x, nowMs.value)));
/** todoId -> 在完整归档列表中的序号。只随归档列表变化，**不随可视窗口移动**（虚拟列表行复用时要靠它）。 */
const archiveIndexById = computed(() => {
  const map = new Map<string, number>();
  archivedTodos.value.forEach((x, idx) => map.set(x.todoId, idx));
  return map;
});
// 这里只数**完成**：「做不了」是另一种终态，看板里有自己的分组，不计入「已完成 n/总数」。
const doneCount = computed(() => todos.value.filter((x) => x.status === "done").length);

/**
 * 一条任务的操作流水（详情弹窗用）。数据口与 `todos` 同源（全表读的任务消息行），
 * 只是不过滤 —— 墓碑/每次更新都要在流水里留痕，所以这里不能只喂折叠后的 TodoItem。
 */
function historyFor(x: TodoItem | null): TodoHistoryEntry[] {
  if (!x) return [];
  return buildTodoHistory(x.todoId, chat.groupTodoRows[convId.value] ?? []);
}

/** 类型胶囊上该写的字：自定义档显示用户输入的名字，其余档走 i18n。 */
/**
 * 行首/胶囊那枚图标：custom 档用**用户挑过**的那枚，其余三档用内置映射。
 * 不认识的值（老数据、手工构造的对象）回落 custom 档默认形状 —— 宁可画一枚通用的，
 * 也不要 `undefined` 让图标位置塌成空白（渲染层拿不到"为什么没有图标"这件事）。
 */
function categoryIconOf(x: Pick<TodoItem, "category" | "customIcon">) {
  if (x.category === "custom") return TODO_CUSTOM_ICON_NAMES[x.customIcon] ?? CATEGORY_ICON.custom;
  return CATEGORY_ICON[x.category];
}

function categoryText(x: Pick<TodoItem, "category" | "customCategory">): string {
  const n = todoCategoryName(x);
  return n.text ?? t(n.key);
}

// ---------------- 视图与筛选（主视图：待我处理 / 全部任务；次级：我创建 / 阶段 / 仅我可见的个人分类；已归档单独入口） ----------------

/** 主视图标签（`mine`=待我处理、`all`=全部任务；`archived` 为独立入口）。 */
const MAIN_VIEWS: { key: BoardMainView; labelKey: string }[] = [
  { key: "mine", labelKey: "todo.filter.mine" },
  { key: "all", labelKey: "todo.filter.all" },
  { key: "archived", labelKey: "todo.filter.archived" },
];
const STAGE_FILTER_ORDER: TodoStage[] = ["unclaimed", "doing", "blocked", "review", "done", "closed", "legacy_overdue"];
const STAGE_FILTER_OPTIONS = computed(() => [
  { value: "any" as const, label: t("todo.stageFilter.all") },
  ...STAGE_FILTER_ORDER.map((s) => ({ value: s, label: t(TODO_STAGE_LABEL_KEY[s]) })),
]);
function onStageFilter(v: string | number) {
  stageFilter.value = v === "any" ? "any" : (String(v) as TodoStage);
}

// 默认落在「我的/待我处理」（用户 2026-09-29 需求汇总七：「默认选中关于我的 Tab」）；
// 「我的」里没有任务时退回「全部/全部任务」（用户 2026-11-08）。刻意**不持久化**：这是一次进入的
// 默认视野，不是用户设置的偏好；上一次手动切到哪一档不该决定这一次进来看见什么。
const filter = ref<BoardMainView>("mine");
/** 次级筛选：我创建的（原「我创建」页签迁移；与主视图正交）。 */
const createdOnly = ref(false);
/** 次级筛选：阶段投影（旧版任务按 todoStage 旧版投影匹配）。 */
const stageFilter = ref<TodoStage | "any">("any");
/** 次级筛选：本机个人标记分类（仅我可见：还没做 / 做完了）。 */
const personalProgress = ref<PersonalProgress>("all");

// ---------------- 归档列表虚拟化（Gosslan.md 14） ----------------
//
// 问题：归档 100/200 条时 `v-for` 仍然把每一行都挂进 DOM，只靠 `content-visibility`
// 跳过绘制，第一次打开与连续滚动的布局/挂载成本还在。这里改成**只渲染可视行 + 上下缓冲行**，
// 行高按实测值缓存（首次未知时用估算值），列表总高由上下占位补齐。
//
// 口径（与测试/探针共用）：
// - 筛选/计数/键盘导航都基于完整 `archivedTodos`；虚拟化只决定「挂哪些行」。
// - 行以 todoId 作 key；同一条任务滚出再滚回复用同一个组件实例与实测行高。
// - 定位（focusTodo / 键盘上下键 / 闪一下）先滚动到目标行再聚焦；目标行未挂载也能到达。
// - 滚动/离开归档视图时先收起行菜单；不会把旧菜单绑到另一条任务。
// - 归档视图的滚动位置跨筛选/详情保留；重新进入归档时恢复（超出新列表时夹到末尾）。

/** 未测量行的估算高度（px）；现行归档行（标题单行 + 元信息单行 + py-2.5）约 70～76。 */
const ARCHIVE_ROW_ESTIMATE = 76;
/**
 * 上下各预渲染的缓冲行数：滚动时不至于一眼看到空白，又不把 100/200 行全挂上。
 * 2026-12-29：6 → 3。首屏要挂的行从 ~28 降到 ~19（每行含图标/成员名，冷热打开都在首帧里）；
 * 缓冲 3 行 ≈ 228px 仍远大于一帧滚动的距离，滚动中窗口在绘制前就由 scroll 事件更新。
 */
const ARCHIVE_OVERSCAN_ROWS = 3;
/** 首帧还没量到滚动容器高度时的兜底视口（只影响首屏挂载行数，不影响最终布局）。 */
const ARCHIVE_VIEWPORT_FALLBACK = 600;
const archiveScrollRef = ref<InstanceType<typeof OverlayScroll> | null>(null);
/** 测试里 OverlayScroll 可能被桩替换（没有 expose 的 scrollElement）；取不到就当本环境没有滚动几何。 */
function archiveScroller(): HTMLElement | null {
  const inst = archiveScrollRef.value as unknown as { scrollElement?: () => HTMLElement | null } | null;
  return typeof inst?.scrollElement === "function" ? inst.scrollElement() : null;
}
const archiveViewportTop = ref(0);
const archiveViewportHeight = ref(0);
const archiveHeightsVersion = ref(0);
/** todoId -> 实测行高（含边框；非响应式，靠 `archiveHeightsVersion` 触发重算）。 */
const archiveRowHeights = new Map<string, number>();
/** 进入归档视图时恢复的滚动位置（仅作锚点，不持久化到磁盘）。 */
let savedArchiveScrollTop = 0;
/** 定向跳转到归档任务时，等视图切换/渲染完成后要定位并聚焦的那一条。 */
const pendingArchiveRevealId = ref<string | null>(null);

/** 归档列表的行布局：前缀和 + 每行高度。 */
const archiveMetrics = computed(() => {
  archiveHeightsVersion.value;
  const items = archivedTodos.value;
  const offsets: number[] = [0];
  const heights: number[] = [];
  for (const x of items) {
    const h = archiveRowHeights.get(x.todoId) ?? ARCHIVE_ROW_ESTIMATE;
    heights.push(h);
    offsets.push(offsets[offsets.length - 1] + h);
  }
  return { offsets, heights, total: offsets[offsets.length - 1] ?? 0 };
});

/**
 * 当前应挂载的归档行区间。
 *
 * 视口不在归档视图时返回空区间 —— 否则活动视图滚动也会让本 computed 失效并带来无谓重渲染。
 * `top` 夹到 `total - viewport`：任务被恢复/删除后列表变短，浏览器尚未把 scrollTop 夹回时
 * 不能算出「start=end=length」而只剩一片空白。
 */
const archiveRange = computed(() => {
  const empty = { start: 0, end: 0, padTop: 0, padBottom: 0 };
  if (filter.value !== "archived") return empty;
  const items = archivedTodos.value;
  if (!items.length) return empty;
  const metrics = archiveMetrics.value;
  const viewport = archiveViewportHeight.value > 0 ? archiveViewportHeight.value : ARCHIVE_VIEWPORT_FALLBACK;
  const maxTop = Math.max(0, metrics.total - viewport);
  const top = Math.min(Math.max(0, archiveViewportTop.value), maxTop);
  const overscan = ARCHIVE_OVERSCAN_ROWS * ARCHIVE_ROW_ESTIMATE;
  const from = Math.max(0, top - overscan);
  const to = top + viewport + overscan;
  let start = 0;
  while (start < items.length && metrics.offsets[start + 1] <= from) start += 1;
  let end = start;
  while (end < items.length && metrics.offsets[end] < to) end += 1;
  if (end === start) end = Math.min(items.length, start + 1);
  return {
    start,
    end,
    padTop: metrics.offsets[start] ?? 0,
    padBottom: Math.max(0, metrics.total - (metrics.offsets[end] ?? metrics.total)),
  };
});

/**
 * 把区间拆成**原始值** computed：渲染只订阅这四个数，而不是每滚一像素就变的 archiveRange 对象。
 *
 * 为什么必须拆：`archiveRange` 每次 `archiveViewportTop` 变化都会返回一个新对象 ⇒ 模板里
 * 只要读了 `archiveRange.start` 之类的字段，整块看板（包括已挂载的 28 行）每滚动一帧就重渲染一次。
 * 实测 200 条归档时单帧 30～60ms，偶发超 100ms。拆成 primitive 后，Vue 的 computed 在值不变时
 * 不会通知下游（`start`/`end` 只在跨过行边界时才变），滚动中间帧只更新滚动条滑块。
 */
const archiveStart = computed(() => archiveRange.value.start);
const archiveEnd = computed(() => archiveRange.value.end);
const archivePadTop = computed(() => archiveRange.value.padTop);
const archivePadBottom = computed(() => archiveRange.value.padBottom);

/** 当前真正挂载的归档行（完整列表的一个连续切片）。 */
const archiveVisibleRows = computed(() =>
  filter.value === "archived"
    ? archivedTodos.value.slice(archiveStart.value, archiveEnd.value)
    : [],
);

/**
 * 把滚动容器当前几何同步进虚拟化状态。
 *
 * 可视高度**始终**同步（滚动容器在活动视图也挂着、高度相同）：否则冷打开归档时首帧只能用
 * fallback 视口算窗口，等 `watch(filter)` 下一拍量到真实高度再渲染一次 —— 多一整轮挂载/布局。
 * 滚动位置只在归档视图同步，避免把活动列表的 scrollTop 错当成归档锚点。
 */
function syncArchiveViewport() {
  const scroller = archiveScroller();
  if (!scroller) return;
  const height = Math.max(0, scroller.clientHeight);
  if (Math.abs(height - archiveViewportHeight.value) > 0.25) archiveViewportHeight.value = height;
  if (filter.value !== "archived") return;
  const top = Math.max(0, scroller.scrollTop);
  if (Math.abs(top - archiveViewportTop.value) > 0.25) archiveViewportTop.value = top;
  savedArchiveScrollTop = top;
}

/** 滚动容器 content 坐标里「第 0 条归档行」的起点（含提示条/内边距）；用于定位与锚点校正。 */
function archiveListStart(scroller: HTMLElement): number {
  const first = boardRoot.value?.querySelector<HTMLElement>("[data-archive-row]");
  const id = first?.dataset.archiveRow;
  if (!first || !id) return 0;
  const idx = archivedTodos.value.findIndex((x) => x.todoId === id);
  if (idx < 0) return 0;
  const offset = archiveMetrics.value.offsets[idx] ?? 0;
  return first.getBoundingClientRect().top - scroller.getBoundingClientRect().top + scroller.scrollTop - offset;
}

/**
 * 定位到某条归档行（必要时先滚过去，等它挂载）。返回时目标行已在视口内。
 *
 * 用 `behavior: "auto"`：键盘方向键的焦点跟随要求确定性；闪烁的动画自己负责观感。
 */
async function revealArchiveRow(id: string, center = true): Promise<boolean> {
  const scroller = archiveScroller();
  if (!scroller) return false;
  const items = archivedTodos.value;
  const idx = items.findIndex((x) => x.todoId === id);
  if (idx < 0) return false;
  const metrics = archiveMetrics.value;
  const height = metrics.heights[idx] ?? ARCHIVE_ROW_ESTIMATE;
  const viewport = scroller.clientHeight || ARCHIVE_VIEWPORT_FALLBACK;
  const listStart = archiveListStart(scroller);
  const rowTop = listStart + (metrics.offsets[idx] ?? 0);
  const rowBottom = rowTop + height;
  const viewTop = scroller.scrollTop;
  const viewBottom = viewTop + viewport;
  if (rowTop >= viewTop && rowBottom <= viewBottom) return true;
  const top = center ? rowTop - Math.max(0, (viewport - height) / 2) : rowTop;
  scroller.scrollTo({ top: Math.max(0, top), behavior: "auto" });
  archiveViewportTop.value = Math.max(0, scroller.scrollTop);
  archiveViewportHeight.value = scroller.clientHeight || viewport;
  savedArchiveScrollTop = archiveViewportTop.value;
  await nextTick();
  return true;
}

/** 归档视图重新出现时恢复上次的滚动锚点；超出新列表高度时夹到末尾。 */
function restoreArchiveScroll() {
  const scroller = archiveScroller();
  if (!scroller) return;
  const viewport = scroller.clientHeight || ARCHIVE_VIEWPORT_FALLBACK;
  const maxTop = Math.max(0, archiveMetrics.value.total - viewport);
  const target = Math.min(Math.max(0, savedArchiveScrollTop), maxTop);
  if (Math.abs(scroller.scrollTop - target) > 0.5) scroller.scrollTo({ top: target, behavior: "auto" });
  archiveViewportTop.value = Math.max(0, scroller.scrollTop);
  archiveViewportHeight.value = scroller.clientHeight || viewport;
  savedArchiveScrollTop = archiveViewportTop.value;
}

/** 行高实测缓存：真实高度与缓存/估算不同才触发重算，避免 ResizeObserver 自激。 */
function measureArchiveRow(el: Element) {
  if (filter.value !== "archived") return;
  const node = el as HTMLElement;
  const id = node.dataset.archiveRow;
  if (!id) return;
  const height = node.getBoundingClientRect().height;
  if (!(height > 0)) return;
  const prev = archiveRowHeights.get(id);
  if (prev !== undefined && Math.abs(prev - height) < 0.5) return;
  const oldHeight = prev ?? ARCHIVE_ROW_ESTIMATE;
  // 实测高度与估算一致（或与缓存一致）：只记缓存，不用触发 offsets/total 重算。
  if (Math.abs(oldHeight - height) < 0.5) {
    if (prev === undefined) archiveRowHeights.set(id, height);
    return;
  }
  let scrollAdjust = 0;
  const scroller = archiveScroller();
  if (scroller && archiveViewportTop.value > 0) {
    const idx = archivedTodos.value.findIndex((x) => x.todoId === id);
    if (idx >= 0) {
      const metrics = archiveMetrics.value;
      const rowBottom = archiveListStart(scroller) + (metrics.offsets[idx] ?? 0) + oldHeight;
      // 只有完全在视口上方的行变高/变矮才需要补偿 scrollTop；
      // 视口内/下方的行按实际高度继续排布即可，锚点仍在原处。
      if (rowBottom <= scroller.scrollTop) scrollAdjust = height - oldHeight;
    }
  }
  archiveRowHeights.set(id, height);
  archiveHeightsVersion.value += 1;
  if (scrollAdjust && scroller) {
    scroller.scrollTop += scrollAdjust;
    archiveViewportTop.value = Math.max(0, scroller.scrollTop);
    savedArchiveScrollTop = archiveViewportTop.value;
  }
}

const archiveObservedRows = new Map<string, Element>();
let archiveRowObserver: ResizeObserver | null = null;
let archiveViewportObserver: ResizeObserver | null = null;
let observedArchiveScroller: HTMLElement | null = null;
let archiveMeasureRaf = 0;

/**
 * 把「观察新挂载行 + 实测行高」推迟到下一帧：冷打开先让首屏按估算行高直接画出来，
 * 测量与必要的二次排版不挡在点击反馈/首屏可操作之前（测量完会按实际高度修正并保住锚点）。
 */
function scheduleArchiveRowSync() {
  if (typeof requestAnimationFrame !== "function") {
    if (filter.value === "archived") attachArchiveViewportObserver();
    syncArchiveRowObserver();
    return;
  }
  if (archiveMeasureRaf) return;
  archiveMeasureRaf = requestAnimationFrame(() => {
    archiveMeasureRaf = 0;
    if (filter.value === "archived") attachArchiveViewportObserver();
    syncArchiveRowObserver();
  });
}

/** 只观察当前挂载的归档行；行卸载即 unobserve，避免把离屏/已删除节点留在观察表里。 */
function syncArchiveRowObserver() {
  const root = boardRoot.value;
  const mounted = new Map<string, Element>();
  if (root && filter.value === "archived") {
    for (const el of root.querySelectorAll<HTMLElement>("[data-archive-row]")) {
      const id = el.dataset.archiveRow;
      if (id) mounted.set(id, el);
    }
  }
  for (const [id, el] of archiveObservedRows) {
    if (mounted.get(id) === el) continue;
    archiveRowObserver?.unobserve(el);
    archiveObservedRows.delete(id);
  }
  for (const [id, el] of mounted) {
    if (archiveObservedRows.get(id) !== el) {
      archiveRowObserver?.observe(el);
      archiveObservedRows.set(id, el);
      // 只量**新挂载**的行：已观察行的尺寸变化由 ResizeObserver 负责。
      // 以前这里每跨一个行边界就把 28 行全部 getBoundingClientRect 一遍（强制同步布局）。
      measureArchiveRow(el);
    }
  }
}

/** 监听滚动容器尺寸（窗口缩放/两栏拖拽/字体缩放都会改变可视高度）。 */
function attachArchiveViewportObserver() {
  if (typeof ResizeObserver === "undefined") return;
  const el = archiveScroller();
  if (el === observedArchiveScroller) return;
  archiveViewportObserver?.disconnect();
  archiveViewportObserver = null;
  observedArchiveScroller = el;
  if (!el) return;
  archiveViewportObserver = new ResizeObserver(() => syncArchiveViewport());
  archiveViewportObserver.observe(el);
  syncArchiveViewport();
}

/** 归档视图滚动：更新虚拟窗口，并保留锚点（行菜单由 window capture 监听统一收起）。 */
function onBoardScroll() {
  if (filter.value !== "archived") return;
  syncArchiveViewport();
}

// 切换主视图时复位次级筛选：「我创建 / 阶段 / 仅我可见分类」是上一屏的叠加条件，
// 跟到新 Tab 会把列表筛成空。切主视图回到该视图的干净默认视野。
watch(filter, (next, prev) => {
  if (next === prev) return;
  createdOnly.value = false;
  stageFilter.value = "any";
  personalProgress.value = "all";
});

// 切换主视图：离开归档前记住滚动位置；进入归档后恢复并处理待定位任务。
watch(filter, async (next, prev) => {
  if (prev === "archived") {
    const scroller = archiveScroller();
    if (scroller) savedArchiveScrollTop = Math.max(0, scroller.scrollTop);
  }
  closeRowMenu();
  await nextTick();
  if (next === "archived") {
    attachArchiveViewportObserver();
    restoreArchiveScroll();
    const pendingId = pendingArchiveRevealId.value;
    if (pendingId) {
      pendingArchiveRevealId.value = null;
      await revealArchiveRow(pendingId, true);
    }
    await nextTick();
    scheduleArchiveRowSync();
  } else {
    syncArchiveRowObserver();
  }
});

// 可渲染区间/数据变化后同步观察表（新挂载行测量、卸载行摘除）。
watch(
  [archiveStart, archiveEnd, () => archivedTodos.value],
  () => {
    void nextTick(scheduleArchiveRowSync);
  },
);

// 菜单所属行滚出已挂载区间（例如滚动缓冲/数据变化/缩窄窗口）⇒ 立即收起，不绑到别的任务。
watch(archiveVisibleRows, (rows) => {
  if (filter.value !== "archived" || !rowMenuId.value) return;
  if (!rows.some((x) => x.todoId === rowMenuId.value)) closeRowMenu();
});

onMounted(() => {
  if (typeof ResizeObserver !== "undefined") {
    archiveRowObserver = new ResizeObserver((entries) => {
      for (const entry of entries) measureArchiveRow(entry.target);
    });
  }
  void nextTick(() => {
    attachArchiveViewportObserver();
    if (filter.value === "archived") scheduleArchiveRowSync();
  });
});

// ---------------- 本机个人标记（仅当前用户/设备可见；不改变共享任务状态/通知/事件） ----------------
const pendingShipMap = ref<PendingShipMap>(loadPendingShip());
const pendingShipSet = computed(() => pendingShipIdsFor(pendingShipMap.value, myId.value, props.groupId ?? ""));
function pendingShipOf(x: TodoItem): boolean {
  return pendingShipSet.value.has(x.todoId);
}
/**
 * 行上个人标记控件的动作（新建 / 撤销 / 不显示）：判据在 `todoBoardView.personalMarkAction`。
 * 撤销只看本机是否已有标记 —— 任务被他人完成（暂未归档）、转交或我失去角色后仍能看到并撤销；
 * 新建仍要求与我相关且任务未终态。
 */
function pendingShipActionOf(x: TodoItem): PersonalMarkAction {
  if (!myId.value || !props.groupId) return "none";
  return personalMarkAction(x, {
    marked: pendingShipOf(x),
    myId: myId.value,
    memberCanTake: currentGroupMember.value,
  });
}
function togglePendingShipOf(x: TodoItem) {
  // 已有标记 → 撤销（不要求仍与我相关/未终态）；没有标记 → 仅在可新建时标记。
  if (!props.groupId || pendingShipActionOf(x) === "none") return;
  const result = togglePendingShipMark(myId.value, props.groupId, x.todoId, Date.now());
  // 不论成败都从持久化层重读：同设备其他窗口可能刚改过（同一任务并发也收敛到同一结果）。
  pendingShipMap.value = loadPendingShip();
  if (!result.persisted) {
    app.toast(t("todo.myProgress.saveFail"), "error");
    return;
  }
  // 反馈必须说清「只在本机」：标记不是正式提交/交接，别人看不到。
  app.toast(t(result.marked ? "todo.myProgress.markActionTitle" : "todo.myProgress.cleared"), "success");
}
// 同设备多窗口：沿用 localStorage 的同源 storage 事件刷新（不新建通用同步框架）。
useEventListener(window, "storage", (e: StorageEvent) => {
  if (isPendingShipStorageKey(e.key)) pendingShipMap.value = loadPendingShip();
});
// 任务永久删除（其他端删除也会让本机折叠结果里消失）：仅当本群任务行**确实就绪**（非加载中/非读失败）
// 时才清理本群指向已不存在任务的标记；群离线/成员或任务数据未加载时保留标记。
watch(
  [() => rowsState.value.status, todos, () => myId.value, () => props.groupId],
  ([status]) => {
    if (status !== "ready" || !props.groupId) return;
    const existing = new Set(todos.value.map((x) => x.todoId));
    if (prunePendingShipStorageForGroup(props.groupId, existing)) {
      pendingShipMap.value = loadPendingShip();
    }
  },
  { immediate: true },
);

/** 阶段分组折叠（只看当前看板会话；默认全部展开；用户主动折叠后保留本次会话）。 */
const collapsedGroups = ref<string[]>([]);
function isGroupCollapsed(key: string): boolean {
  return collapsedGroups.value.includes(key);
}
function toggleGroupCollapsed(key: string) {
  collapsedGroups.value = isGroupCollapsed(key)
    ? collapsedGroups.value.filter((k) => k !== key)
    : [...collapsedGroups.value, key];
}
/**
 * 分组展开/收起的高度过渡（2026-12-16：用户「点击折叠 触感界面反馈不和谐」）。
 *
 * 用 Vue `<Transition :css="false">` + Web Animations：CSS 过渡不了 `height: auto`，
 * 而「行瞬间卸载、组头以下整块跳一下」正是不和谐的来源。时长/曲线读令牌
 * （`motionMs` / `motionEase`），减弱动态效果或无布局（测试环境）直接 done()。
 * 收起期间行保留到高度收完再卸载（现有单测 mock 了 reducedMotion=true，仍同步卸载）。
 */
const groupAnims = new WeakMap<Element, Animation>();
function animateGroup(el: Element, from: number, to: number, fadeIn: boolean, done: () => void) {
  const ms = reducedMotion.value ? 0 : motionMs("--gosslan-duration-fast");
  const target = el as HTMLElement;
  const prev = groupAnims.get(target);
  if (prev) {
    prev.onfinish = null;
    prev.oncancel = null;
    prev.cancel();
    groupAnims.delete(target);
  }
  if (!ms || (from <= 0 && to <= 0)) {
    target.style.overflow = "";
    target.style.height = "";
    done();
    return;
  }
  target.style.overflow = "hidden";
  const ease = motionEase();
  const anim = target.animate(
    [
      { height: `${from}px`, opacity: fadeIn && from <= 0 ? 0 : 1 },
      { height: `${to}px`, opacity: to <= 0 ? 0 : 1 },
    ],
    { duration: ms, easing: `cubic-bezier(${ease.join(", ")})` },
  );
  groupAnims.set(target, anim);
  const finish = () => {
    groupAnims.delete(target);
    target.style.overflow = "";
    target.style.height = "";
    done();
  };
  // 用具名事件属性而不是 addEventListener：在同一个块里接手与清理（且不需要额外解绑配对）。
  anim.onfinish = finish;
  anim.oncancel = finish;
}
function enterGroup(el: Element, done: () => void) {
  animateGroup(el, 0, (el as HTMLElement).scrollHeight, true, done);
}
function leaveGroup(el: Element, done: () => void) {
  animateGroup(el, (el as HTMLElement).getBoundingClientRect().height, 0, false, done);
}
/**
 * 本次打开是否已经判过默认页签 —— 保证「只在打开时判一次」。
 *
 * 判的时机必须是**数据到齐之后**（`firstScreenLoading` 落下来）：提前判会拿空的「我的」
 * 先选中「全部」，等任务回来再跳回「我的」，用户看到的是选中态闪一下。
 * 判过之后用户手动切到哪一档都不再被拉回，哪怕某一刻「我的」恰好被清空。
 */
const filterSettled = ref(false);

/**
 * 行内状态菜单：同一时间只开一个（行是 v-for，不能每行一个 bool）。
 *
 * ⚠️ 菜单**必须 Portal 到 body**（用户 2026-09-24：下拉被遮挡）。挂在行里时被两层东西裁掉：
 * 列表卡片自己的 `overflow-hidden`（画圆角用的）和外面那层 `overflow-y-auto` 滚动容器。
 * 现在由 Reka DropdownMenu 的 Portal + 虚拟锚点（入口右缘/下缘）负责翻转与贴边；
 * 本仓只留互斥注册与「滚动就收起」（虚拟锚点是入口当时的坐标，会跟丢）。
 */
const rowMenuId = ref<string | null>(null);
/** 同一个入口位置有两种菜单（用户 2026-11-05）：状态胶囊开「切状态」，行尾 ⋯ 开「归档」。 */
const rowMenuKind = ref<"status" | "more">("status");
/** Teleport 出去之后拿不到"是哪条任务"，所以目标项自己也要留一份。 */
const rowMenuTodo = ref<TodoItem | null>(null);
/** 虚拟锚点：入口右缘 + 下缘。翻转/贴边由 Reka 的 floating-ui 负责，不再手算 top/bottom。 */
const rowMenuPos = ref<{ x: number; y: number; width: number } | null>(null);
const ROW_MENU_W = 128; // 8rem

function openRowMenu(x: TodoItem, anchor: HTMLElement, kind: "status" | "more" = "status") {
  const rect = anchor.getBoundingClientRect();
  rowMenuTodo.value = x;
  rowMenuId.value = x.todoId;
  rowMenuKind.value = kind;
  rowMenuPos.value = {
    x: rect.right,
    y: rect.bottom,
    width: Math.max(96, Math.min(ROW_MENU_W, window.innerWidth - 16)),
  };
  claimRowMenu();
}
function toggleRowMenu(x: TodoItem, e: MouseEvent, kind: "status" | "more" = "status") {
  // 同一个入口再点一次才收起；两个不同入口之间互斥（不会同时开两个菜单）。
  if (rowMenuId.value === x.todoId && rowMenuKind.value === kind) {
    closeRowMenu();
    return;
  }
  const el = e.currentTarget as HTMLElement | null;
  if (el) openRowMenu(x, el, kind);
}
function closeRowMenu() {
  rowMenuId.value = null;
  rowMenuKind.value = "status";
  rowMenuTodo.value = null;
  rowMenuPos.value = null;
  releaseRowMenu();
}

const rowMenuAnchor = computed(() => {
  const p = rowMenuPos.value;
  if (!p) return undefined;
  return {
    getBoundingClientRect: () => ({
      width: 0,
      height: 0,
      x: p.x,
      y: p.y,
      left: p.x,
      right: p.x,
      top: p.y,
      bottom: p.y,
    }),
  };
});

/** 接入全局浮层互斥：右键菜单 / 表情面板 / 已读弹层与它同一时刻只能开一个。 */
const {
  isActive: rowMenuOpen,
  claim: claimRowMenu,
  release: releaseRowMenu,
} = useExclusivePopup("todo-row-menu");
watch(rowMenuOpen, (mine) => {
  if (!mine && rowMenuId.value !== null) closeRowMenu();
});

/** 滚动 / 改窗口 ⇒ 收起（虚拟锚点是入口当时的坐标，会跟丢）。 */
function onScrollOrResize() {
  if (rowMenuId.value) closeRowMenu();
}
// 这两条交给库（组件作用域自动摘挂）：`scroll` 不冒泡 ⇒ 必须 capture，`resize` 不需要 ——
// 一真一假这一对正是手写时最容易只改一侧的地方，而库把同一个 options 用于注册与注销。
useEventListener(window, "scroll", onScrollOrResize, true);
useEventListener(window, "resize", onScrollOrResize);
onUnmounted(() => {
  closeRowMenu();
  botScope.dispose();
  if (archiveMeasureRaf && typeof cancelAnimationFrame === "function") cancelAnimationFrame(archiveMeasureRaf);
  archiveMeasureRaf = 0;
  archiveRowObserver?.disconnect();
  archiveViewportObserver?.disconnect();
  archiveRowObserver = null;
  archiveViewportObserver = null;
  observedArchiveScroller = null;
  archiveObservedRows.clear();
});

function isAssignedToMe(x: TodoItem): boolean {
  // 「我的」= 与我责任相关（指派/主负责人/验收人）+ 当前群成员可见的 v2 待接手，
  // 与蓝徽标/「我的任务」同一谓词（B2 二次确认口径）。「我创建」页签仍单独判断。
  return isTodoBoardMine(x, myId.value, { memberCanTake: currentGroupMember.value });
}
function isCreatedByMe(x: TodoItem): boolean {
  return !!myId.value && x.creator === myId.value;
}

/** 活动任务按当前主视图 + 次级筛选过滤（已归档走 archivedTodos，不经过这里）。 */
const filteredActive = computed(() =>
  filterActiveBoardTodos(activeTodos.value, {
    view: filter.value === "archived" ? "all" : filter.value,
    createdOnly: createdOnly.value,
    stage: stageFilter.value,
    progress: personalProgress.value,
    pendingIds: pendingShipSet.value,
    myId: myId.value,
    memberCanTake: currentGroupMember.value,
  }),
);

/** 按状态/阶段分组（空组不占位）——只对**筛选后的活动任务**分组；口径统一在 todoBoard.ts。 */
const grouped = computed(() => groupActiveTodos(filteredActive.value, { taskRedesignEnabled: app.taskRedesignEnabled }));
/** 折叠后的可见分组（折叠组不参与列表渲染 / 键盘上下选中 / 右栏回落）。 */
const visibleGroups = computed(() => grouped.value.filter((g) => !isGroupCollapsed(g.key)));
function archivedPill(x: TodoItem): string {
  return archivedBadge(x, { taskRedesignEnabled: app.taskRedesignEnabled }).pill;
}
function archivedLabel(x: TodoItem): string {
  return t(archivedBadge(x, { taskRedesignEnabled: app.taskRedesignEnabled }).labelKey);
}

/** 各视图/筛选的条数（主视图标签、次级筛选、归档入口上的计数）。 */
const counts = computed(() => {
  const personal = (x: TodoItem, progress: "done" | "undone") =>
    inActivePersonalProgress(x, progress, {
      marked: pendingShipSet.value.has(x.todoId),
      myId: myId.value,
      memberCanTake: currentGroupMember.value,
    });
  return {
    all: activeTodos.value.length,
    mine: activeTodos.value.filter(isAssignedToMe).length,
    created: activeTodos.value.filter(isCreatedByMe).length,
    archived: archivedTodos.value.length,
    // 个人筛选/计数与筛选列表同一判据（todoBoardView.inActivePersonalProgress）：
    // 「做完了」= 活动集里已有本机标记的（不要求仍可新建）；「还没做」= 仍可新建且未标记的。
    personalDone: activeTodos.value.filter((x) => personal(x, "done")).length,
    personalUndone: activeTodos.value.filter((x) => personal(x, "undone")).length,
  };
});

/**
 * 行首那串**固定编号**（`R12` / `B2345`）—— 口径整份在 `utils/todos.ts` 的 `todoCode`，这里只取用。
 *
 * 这一格以前数的是"当前显示顺序"1..N：切一次筛选或换一次分组，同一条任务的号就变了，
 * 而口头引用要的恰恰是"同一条永远同一个号"（用户 2026-09-30 规则 2/8）⇒ 位置序号不能当编号，
 * 整块换成折叠结果里的固定号。看板算**紧凑界面**：数字超过 4 位只显后四位（规则 5），
 * 悬停那句必须说明"这不是全码"（规则 6）；全码在详情弹窗那格给。
 * 旧版本对端建的任务没有号 ⇒ 这一格留空（占位仍留着，免得标题列左右跳），不补号。
 */
function codeLabel(x: TodoItem): string {
  return todoCode(x.category, x.number)?.label ?? "";
}

/** 悬停说明：被缩短时必须带上"只显后四位"那句；没缩短时直接给完整编号。 */
function codeTip(x: TodoItem): string {
  const c = todoCode(x.category, x.number);
  if (!c) return "";
  return c.shortened ? t("todo.codeShortTip", { full: c.full }) : t("todo.codeAria", { code: c.full });
}

/** 当前视图的条数（空态分流用）。 */
const shownCount = computed(() =>
  filter.value === "archived" ? archivedTodos.value.length : filteredActive.value.length,
);

/**
 * 首屏取数还没结束 ⇒ 显示"正在加载"，**不许**显示空态。
 *
 * 两半判据合在这里：
 * - 独立窗口：`loadGroupTodos`（群名/成员/会话）还没结算；
 * - 两种形态都要的：那份**全表任务行**还没读到（`loadTodoRows` 的 IPC 在飞）。
 *
 * 后者曾经只在窗口形态判，理由是"主窗口里那份看板的数据来自已加载的会话消息"——
 * 从 #154-9 把取数口换成 `groupTodoRows` 之后这句话就不再成立：应用内弹窗
 * 同样会先打一次 IPC，不判它就会先闪一下「暂无任务」的假空态。
 */
const loadingFirstScreen = computed(
  () => !!props.groupId && !!props.standalone && !chat.todosLoadedOnce(props.groupId),
);
const firstScreenLoading = computed(
  () => loadingFirstScreen.value || rowsLoading.value || rowsState.value.status === "loading",
);
/** 首屏读失败的可读文案（成功读到过就不会有这条；失败重试成功时 store 会清掉）。 */
const rowsErrorText = computed(() =>
  rowsState.value.status === "error"
    ? errorText(rowsState.value.error, t("todo.loadFail"))
    : "",
);

/**
 * 打开时判一次默认页签（用户 2026-11-08）：
 * - 面板关着不判：关着的时候数据照样会变（同步、收到新任务），那时提前落定会让
 *   下一次打开沿用上一次的判断（甚至把「我的」已清空的情况锁在「我的」）；
 * - 数据没到齐不判（`firstScreenLoading`），**读失败也不判**（`rowsState` 不是 ready）——
 *   否则一次失败会被当成"「我的」是空的"，等重试成功再被锁在「全部」；
 * - **身份没回来也不判**（`myId` 为空）：那样会先把「我的」数成 0、锁死在「全部」，
 *   身份到位后也不再重判（5.20.0 发布版上用户实际看到的就是这一格）；
 * - 「我的」一条都没有 ⇒ 退回「全部」；「全部」也空就交给空态呈现（`todo.empty`）；
 * - 判过就锁住（`filterSettled`）：之后用户手动切到哪一档都不再被拉回。
 *
 * 判定本身在 `utils/todoFilter.ts`（纯函数，带单测）——这里只负责把真值填进去。
 */
watch(
  [
    () => props.open !== false,
    () => !firstScreenLoading.value && rowsState.value.status === "ready",
    () => counts.value.mine,
    () => myId.value !== "",
  ],
  ([open, dataReady, mine, selfKnown]) => {
    const next = decideDefaultFilter({
      open,
      dataReady,
      mineCount: mine,
      selfKnown,
      settled: filterSettled.value,
    });
    if (!next) return;
    filterSettled.value = true;
    filter.value = next;
  },
  { immediate: true },
);

/**
 * 关掉时把「已判过」复位（用户 2026-11-18：逻辑只在**点开时**执行一次）。
 *
 * 独立窗口每次都是新实例，天然满足；内嵌弹窗形态常驻，不复位的话第二次打开
 * 仍停在上次的页签（而不是按当前「我的」是否为空重判）。手动切页签时 `open` 不变，
 * 所以不会被拉回。
 */
watch(
  () => props.open,
  (open) => {
    if (open === false) filterSettled.value = false;
  },
);

/**
 * 「又一次打开」的显式信号（独立窗口：关窗=隐藏，同群重开不重挂看板）。
 * 数据通常已在 ⇒ 立刻按当前「我的」重判；还没就绪就交给上面那条 watch。
 */
watch(
  () => props.resetSeq,
  (seq, prev) => {
    if (seq == null || seq === prev) return;
    filterSettled.value = false;
    if (!firstScreenLoading.value && rowsState.value.status === "ready") {
      filter.value = counts.value.mine === 0 ? "all" : "mine";
      filterSettled.value = true;
    }
  },
);

/**
 * 行首那两枚图标的字形（用户 2026-10-09：「任务列表的前面可以加一些小图标，
 * 显示出优先级 类型各种不同的区别，形象表达直观理解」）。
 *
 * ⚠️ **三档一律画**，不许给"缺省那一档"留空 —— 2026-09-30 在类型角标上已经证明过一次：
 * 刻意不画的那档才是最难认的。区分度放在**形状**上，颜色只负责把「紧急」与「缺陷」提出来
 * （两张配色表都在 `utils/todos.ts`，与文字/胶囊那两族同一家风）。
 *
 * 状态**不在这里画**：列表本来就按状态分组，加上左缘色条与右侧胶囊已经说了三遍。
 */
// 2026-10-12 形象化：紧急=闪电（一眼看到）、常规=一横、不急=双下箭头；
// 区分靠形状，颜色仍只有「紧急」抢主色（两张配色表见 utils/todos.ts）。
const PRIORITY_ICON: Record<TodoPriority, IconName> = {
  high: "zap",
  normal: "minus",
  low: "chevrons-down",
};
const CATEGORY_ICON: Record<TodoCategory, IconName> = {
  task: "list-todo",
  requirement: "lightbulb",
  bug: "bug",
  // 自定义类型没有专属语义 ⇒ 通用「标签」图标，语义中性。
  custom: "tag",
};

function statusText(s: TodoStatus): string {
  return t(TODO_STATUS_LABEL_KEY[s]);
}
/** 阶段投影的文案（ADR-0026；旧版任务没有 stage，用旧状态分组就够）。 */
function stageText(x: TodoItem): string {
  return x.model === "v2" ? t(TODO_STAGE_LABEL_KEY[todoStage(x)]) : "";
}

/** 指派人名（顿号连接；空 = 未指派）。 */
function assigneeNames(x: TodoItem): string {
  return x.assignees.map((a) => displayMemberName(a)).join(t("common.sep.list"));
}
/**
 * 活动行里“指派”只列**非主负责人**的协作者：新模型默认第一位指派人就是主负责人，
 * 同一行再写一遍「指派 张三」是纯重复（Apple：一处信息只出现一次）。
 * 负责人不是指派人的情况（无主/外部负责人）仍会列全部指派人。
 */
function rowAssignees(x: TodoItem): string[] {
  return x.model === "v2" && x.ownerId
    ? x.assignees.filter((id) => id !== x.ownerId)
    : x.assignees;
}
function rowAssigneeNames(x: TodoItem): string {
  return rowAssignees(x).map((a) => displayMemberName(a)).join(t("common.sep.list"));
}

/**
 * 终态行那句「X 天后自动归档」。
 *
 * 此前自动归档是**完全不可见**的规则：用户看到一条完成的任务，不知道为什么过几天它
 * 就从活动列表里消失了（用户 2026-11-04 #5）。天数必须按 `TODO_AUTO_ARCHIVE_DAYS`
 * 现算（`autoArchiveDaysLeft` 与 `isEffectivelyArchived` 同一份口径），不写死 7：
 * 改一次常量，文案与真实归档时刻才会一起动。已归档的行不显示（那里已经没有"几天后"）。
 */
function autoArchiveTip(x: TodoItem): string {
  const n = autoArchiveDaysLeft(x, nowMs.value);
  return n === null ? "" : t('todo.autoArchiveIn', { n });
}

/** 活动行的创建/终态时间只走这一个纯函数；nowMs 让相对文案随时间自己更新。 */
function rowTimeText(x: TodoItem) {
  return todoRowTimeText(x, t, nowMs.value);
}

// ---------------- 权限（显示用的镜像，后端才是权威） ----------------
function canChangeStatus(x: TodoItem): boolean {
  return canUpdateTodo(x, myId.value, groupCreator.value, false, groupAdmins.value, myMembership.value);
}
/** 行内阶段主动作：复用 `todoActionPermissions`（与详情/后端同一套判据）；不再给单一「完成勾号」。
 *  旧版任务保留直接完成，但文案明确为「完成任务」（见 todoBoardView.rowQuickAction）。 */
function rowActionOf(x: TodoItem) {
  if (x.model === "v2") {
    return rowQuickAction(x, { perms: actionPermsOf(x), legacyCanChangeStatus: false });
  }
  return rowQuickAction(x, { perms: null, legacyCanChangeStatus: canChangeStatus(x) });
}
/** 执行行内动作：需要原因/改派的动作（decide）走统一原因框；其余直接走 performAction。 */
function runRowAction(x: TodoItem) {
  const a = rowActionOf(x);
  if (!a) return;
  // 旧版任务没有责任模型动作：行内「完成任务」走普通 status patch，
  // 不能把 action="complete" 发给后端（会被 apply_todo_action 的 v2 门拒绝）。
  if (x.model !== "v2" && a.action === "complete") {
    void setStatus(x, "done");
    return;
  }
  if (a.action === "decide") {
    requestActionFor(x, "decide");
    return;
  }
  void performAction(x, a.action, "");
}
/** 「我是不是本群成员」—— 删除已归档那一条窄档的判据（后端 `MemberLane.is_member` 的镜像）。 */
const myMembership = computed(() => !!myId.value && groupMembers.value.includes(myId.value));

/**
 * 归档行 `v-memo` 的「环境版本」：行内除了 `x` 之外还会读这些状态 ——
 * 成员显示名（好友昵称 / 在线自报 / 最后一次见到的名字 / 本机资料）、当前语言（`t`）、
 * 当前用户与群成员资格（还原 / 删除按钮）、机器人名、灰度开关。
 * 它们真正变化时已挂载行才重画；滚动移动窗口、或后台轮询换了数组但显示内容没变时**不**重画。
 *
 * 名称按**实际解析出的名字**拼接（而不是数组/Map 身份）：`chat.peers` 之类轮询会换数组，
 * 但名字没变时 computed 结果不变 ⇒ 不触发整屏重画（这是除了"每滚动一帧重画"之外的第二处抖动源）。
 */
const archiveRowEnv = computed(() => {
  const ids = new Set<string>();
  if (myId.value) ids.add(myId.value);
  for (const x of archivedTodos.value) {
    if (x.creator) ids.add(x.creator);
    for (const a of x.assignees) ids.add(a);
  }
  // 用 memberProfile(id).name 而不是直接 chat.nicknameOf：前者就是行内真正渲染名字的入口
  // （内部仍走 nicknameOf 的唯一判据，并订阅同一批响应式来源）；测试也会替换这个入口。
  const names = Array.from(ids, (id) => `${id}=${memberProfile(id).name}`).sort().join("|");
  return [
    currentLocale(),
    names,
    myId.value,
    groupCreator.value,
    groupAdmins.value.join(","),
    myMembership.value ? "1" : "0",
    app.taskRedesignEnabled ? "1" : "0",
    groupBots.value.map((b) => `${b.botId}:${b.name}`).join(","),
  ].join("~");
});
/**
 * 能否删除这条任务：结构改动仍要创建者/群主；**已归档**的按用户 2026-10-27 的裁定
 * 对全体群成员开放（与后端 `delete_archived_change` 同一条窄档）。
 */
function canDeleteArchived(x: TodoItem): boolean {
  return isEffectivelyArchived(x, nowMs.value) && myMembership.value;
}
function canDelete(x: TodoItem): boolean {
  return canEditStructure(x) || canDeleteArchived(x);
}
function canEditStructure(x: TodoItem): boolean {
  return canUpdateTodo(x, myId.value, groupCreator.value, true, groupAdmins.value, myMembership.value);
}
function canEditAssigneesOf(x: TodoItem): boolean {
  return canEditAssignees(x, myId.value, groupCreator.value, groupAdmins.value, myMembership.value);
}
/**
 * 「归档」这一档对**全体群成员**开放（用户 2026-09-24 #37），
 * 但只在终态（完成 / 做不了）给入口（后端对非终态任务的归档请求是明确拒绝，不是静默丢弃）。
 *
 * ⚠️ 这一句是归档入口**唯一**的门控（用户 2026-11-05 #1）：行尾 ⋯ 的 `v-if` 直接用它，
 * 菜单项不再自带一套判据 —— 两处各判一次，改了一处就会出现"按钮在、点了被拒"的静默失效。
 * 门控被拿掉时由 `taskRowHierarchy.test.ts` 的判据拦下（含反例自证）。
 */
function canArchive(x: TodoItem): boolean {
  return isTodoTerminalStatus(x.status) && canArchiveOrReopenTodo(x, myId.value, groupCreator.value, groupMembers.value, groupAdmins.value);
}
/**
 * 「还原」= 把终态（完成 / 做不了）退回「待办」（后端 `resolve_done_archive` 据此一并清掉
 * 归档位与完成时间）。与归档同一条成员窄档 ⇒ 同样开放给全体群成员（用户 2026-09-24 追加：
 * 「归档和被归档的数据还原，任何人都可以操作，其他权限不变」）。
 * 判据带上"当前是终态"：非终态的行不配还原，后端也不认那是还原。
 */
function canReopen(x: TodoItem): boolean {
  return isTodoTerminalStatus(x.status) && canArchiveOrReopenTodo(x, myId.value, groupCreator.value, groupMembers.value, groupAdmins.value);
}
/**
 * 「认领」只开给**需求**（用户 2026-09-29），四条前提与后端 `claim_only_change` 一一对应：
 * 类型是需求、自己还不在名单里、这条没归档、自己是本群成员。
 * 这里只是**给不给按钮** —— 拦截在命令层，界面判错也不会变成权限漏洞。
 */
function canClaim(x: TodoItem): boolean {
  return (
    x.category === "requirement" &&
    // v2 只走「接手」动作（claim 只加 assignees、不设 owner、不生成事件）；
    // 保留旧版任务的认领行为。
    x.model !== "v2" &&
    !x.archived &&
    // 机器人任务指派人被锁死，认领必被后端 LOCKED 拒 ⇒ 不给按钮（2026-11-19）
    !isBotOwnedTodo(x) &&
    !!myId.value &&
    !x.assignees.includes(myId.value) &&
    groupMembers.value.includes(myId.value)
  );
}
/** 群主/管理员（责任模型动作的兜底权限；与后端 `is_admin` 同口径）。 */
const isGroupAdmin = computed(
  () =>
    !!myId.value &&
    (groupCreator.value === myId.value || groupAdmins.value.includes(myId.value)),
);
function actionPermsOf(x: TodoItem): TodoActionPermissions {
  if (!app.taskRedesignEnabled) {
    // 灰度关闭只收起新入口/新表单字段/提醒，**不收起推进已有 v2 任务所需的动作**：
    // 否则 review/blocked/unclaimed 的在途任务会没有通过/退回/决定/接手入口而变成死路
    //（ADR §6 的回滚承诺是“不卡住已有任务”，不是“把已进入新流程的活冻结”）。
    // 旧五态菜单仍在本机可见（见行尾与详情），两套入口都能把任务推进到终态。
    return todoActionPermissions(x, myId.value, {
      isMember: myMembership.value,
      isAdmin: isGroupAdmin.value,
    });
  }
  return todoActionPermissions(x, myId.value, {
    isMember: myMembership.value,
    isAdmin: isGroupAdmin.value,
  });
}

// ---------------- 责任模型动作（ADR-0026 S3） ----------------
/** 需要“写原因”的动作：先弹输入框，确认后才发命令。 */
const actionPrompt = ref<{
  todo: TodoItem;
  action: "block" | "reject" | "close" | "change_due" | "decide";
  note: string;
  dueAt: string;
  ownerId: string;
  /** 打开弹框时的基线：decide 只回传用户真正改过的字段，避免旧值覆盖并发更新/退群负责人。 */
  origDueAt: string;
  origOwnerId: string;
  /** B3：只改截止日时暂存表单其余字段，确认原因框后一次性原子提交。 */
  pendingBasePatch?: TodoUpdatePatch;
  pendingImagePaths?: string[];
} | null>(null);
const actionPromptTitleKey = computed(() => {
  const a = actionPrompt.value?.action;
  if (a === "reject") return "todo.action.rejectTitle";
  if (a === "close") return "todo.action.closeTitle";
  if (a === "change_due") return "todo.action.changeDueTitle";
  if (a === "decide") return "todo.action.decideTitle";
  return "todo.action.blockTitle";
});
/** 确认键沿用触发它的动作名（Apple：按钮说清会发生什么，不用泛泛的「确认」）。 */
const actionConfirmKey = computed(() => {
  const a = actionPrompt.value?.action;
  if (a === "reject") return "todo.action.reject";
  if (a === "close") return "todo.action.close";
  if (a === "change_due") return "todo.action.changeDue";
  if (a === "decide") return "todo.action.decide";
  if (a === "block") return "todo.action.block";
  return "todo.actionConfirm";
});
/** 一句“按下去会发生什么”，避免用户在原因框里猜后果。 */
const actionPromptHintKey = computed(() => {
  const a = actionPrompt.value?.action;
  if (a === "reject") return "todo.action.rejectHint";
  if (a === "close") return "todo.action.closeHint";
  if (a === "change_due") return "todo.action.changeDueHint";
  if (a === "decide") return "todo.action.decideHint";
  return "todo.action.blockHint";
});
/** 处理决定允许只改派/改期而不写说明；其余动作必须写原因。 */
const actionReasonRequired = computed(() => actionPrompt.value?.action !== "decide");
const actionReasonLabelKey = computed(() =>
  actionPrompt.value?.action === "decide" ? "todo.action.decideNoteLabel" : "todo.actionReasonLabel",
);
const actionReasonPlaceholderKey = computed(() =>
  actionPrompt.value?.action === "decide"
    ? "todo.action.decideNotePlaceholder"
    : "todo.actionReasonPlaceholder",
);
const promptOwnerOptions = computed(() => {
  const out: { value: string; label: string }[] = [
    { value: "", label: t("todo.ownerUnset") },
  ];
  for (const id of draftHumanMembers.value) out.push({ value: id, label: displayMemberName(id) });
  return out;
});
const promptOwnerCurrent = computed(() => {
  const id = actionPrompt.value?.ownerId ?? "";
  return id ? displayMemberName(id) : t("todo.ownerUnset");
});
const actionBusy = ref(false);
/** U6：请求在飞时禁用取消/关闭并吞掉 Esc/遮罩，防在飞误关丢输入。 */
function closeActionPrompt() {
  if (!actionBusy.value) actionPrompt.value = null;
}
function requestDetailAction(action: string) {
  if (detailItem.value) requestActionFor(detailItem.value, action);
}
/** 行内与详情共用的动作入口：需要原因/改派说明的弹原因框，其余直接 performAction。 */
function requestActionFor(x: TodoItem, action: string) {
  if (action === "block" || action === "reject" || action === "close") {
    actionPrompt.value = {
      todo: x,
      action,
      note: "",
      dueAt: "",
      ownerId: "",
      origDueAt: "",
      origOwnerId: "",
    };
    return;
  }
  if (action === "change_due") {
    actionPrompt.value = {
      todo: x,
      action,
      note: "",
      dueAt: x.dueAt ?? "",
      ownerId: "",
      origDueAt: x.dueAt ?? "",
      origOwnerId: "",
    };
    return;
  }
  // 处理决定：可写决定说明、改派负责人、调整截止日期（与后端 decide 的入参一致）。
  if (action === "decide") {
    const currentOwner = x.ownerId ?? "";
    // 负责人已退群：预置为「未指定」（否则默认确认会被后端成员校验拦下）；
    // 用户不动它就等于清掉已离群负责人，动它就改派。基线仍是旧 id，所以会被当成 dirty 发送。
    const ownerInGroup = !currentOwner || groupMembers.value.includes(currentOwner);
    actionPrompt.value = {
      todo: x,
      action,
      note: "",
      dueAt: x.dueAt ?? "",
      ownerId: ownerInGroup ? currentOwner : "",
      origDueAt: x.dueAt ?? "",
      origOwnerId: currentOwner,
    };
    return;
  }
  void performAction(x, action, "");
}
async function performAction(
  x: TodoItem,
  action: string,
  note: string,
  patch?: TodoUpdatePatch,
): Promise<boolean> {
  if (!props.groupId || actionBusy.value) return false;
  actionBusy.value = true;
  try {
    const { dueAt, ownerId, ...rest } = patch ?? {};
    await chat.updateTodo(props.groupId, x, {
      action,
      eventNote: note.trim() || undefined,
      ...rest,
      ...(dueAt !== undefined ? { dueAt } : {}),
      ...(ownerId !== undefined ? { ownerId } : {}),
    });
    app.toast(t("todo.actionDone"), "success");
    return true;
  } catch (e) {
    app.toastError(e, t("todo.actionFail"));
    return false;
  } finally {
    actionBusy.value = false;
  }
}
async function confirmActionPrompt() {
  const p = actionPrompt.value;
  if (!p) return;
  const note = p.note.trim();
  if (actionReasonRequired.value && !note) {
    app.toast(t("todo.actionNeedReason"), "info");
    return;
  }
  if (p.action === "change_due" && p.dueAt === (p.todo.dueAt ?? "")) {
    app.toast(t("todo.actionNeedDue"), "info");
    return;
  }
  const patch =
    p.action === "change_due"
      ? { ...(p.pendingBasePatch ?? {}), dueAt: p.dueAt }
      : p.action === "decide"
        ? {
            ...(p.ownerId !== p.origOwnerId ? { ownerId: p.ownerId } : {}),
            ...(p.dueAt !== p.origDueAt ? { dueAt: p.dueAt } : {}),
          }
        : undefined;
  // 失败时保留弹框与输入（原因/改派/日期），用户改一下可重试；只有成功才关。
  const ok = await performAction(
    p.todo,
    p.action,
    note,
    patch,
  );
  if (ok) {
    actionPrompt.value = null;
    if (p.action === "change_due" && p.pendingBasePatch) {
      draft.value = null;
      if (props.groupId) {
        for (const path of p.pendingImagePaths ?? []) {
          try {
            await api.sendTodoImage(props.groupId, p.todo.todoId, path);
          } catch (e) {
            app.toastError(e, t("todo.imageSendFail"));
          }
        }
      }
    }
  }
}

// ---------------- 任务详情（点行打开） ----------------
/** 只存 id，详情项从折叠结果**实时查**：改完状态立刻反映，任务被删则自动关闭。 */
const detailId = ref<string | null>(null);
const detailItem = computed(
  () => (detailId.value ? (todos.value.find((x) => x.todoId === detailId.value) ?? null) : null),
);
const detailArchived = computed(() => (detailItem.value ? isEffectivelyArchived(detailItem.value, nowMs.value) : false));
/**
 * 详情流水的**唯一一份**计算结果。
 *
 * `historyFor` 每次都要扫全量任务行（`buildTodoHistory` 按 todoId 过滤），
 * 直接写在模板里意味着父组件每重渲染一次就扫一遍 —— 两栏形态下右栏常驻，
 * 任何状态变化都会走到这里。computed 只在 `detailItem` 或任务行变化时重算。
 */
const detailHistory = computed(() => historyFor(detailItem.value));

// ---------------- 任务回复 + 关联任务（用户 2026-11-13） ----------------
/** 详情任务的回复（平铺、旧→新）：与任务定义同一取数口 groupTodoRows，折叠只一份。 */
const detailReplies = computed(() =>
  detailItem.value
    ? foldTodoReplies(chat.groupTodoRows[convId.value] ?? [], detailItem.value.todoId)
    : [],
);

// ---------------- 回复未读（用户 2026-11-20） ----------------
/**
 * 卡片上的「N 条新回复」+ 打开后把那几条画得明显一点。
 *
 * 已读游标**只在本机**（见 `utils/todoReplySeen` 头部：跨设备要加表，属评审档）；
 * 这里持有的是响应式副本，改动后立刻落盘，两个窗口（主窗 / 群任务窗）共用同一份
 * localStorage ⇒ 在一个窗口看过，另一个窗口的角标也会消失。
 */
const replySeen = ref<SeenMap>(loadSeen());
/** 一次遍历折出全表回复（逐行调用 foldTodoReplies 是 O(行数 × 记录数)，见 todos.ts）。 */
const repliesByTodo = computed(() => foldTodoRepliesByTodo(chat.groupTodoRows[convId.value] ?? []));
/** 每行的未读数：只在 >0 时进表（模板里 `get` 判空，不给每行留一个 0）。 */
const unseenReplyCounts = computed(() => {
  const out = new Map<string, number>();
  for (const x of todos.value) {
    const list = repliesByTodo.value.get(x.todoId);
    if (!list?.length) continue;
    const key = seenScopeKey(convId.value, x.todoId);
    const n = countUnseen(list, replySeen.value[key] ?? 0, myId.value || undefined);
    if (n > 0) out.set(x.todoId, n);
  }
  return out;
});
/** 本次打开的任务里"上次没看过"的回复 id（进详情的当下算一次，切换任务时重算）。 */
const highlightReplyIds = ref<string[]>([]);
/** 来源任务（linked_from 指向的那条）；查不到（被删/未加载）⇒ null。 */
const detailLinkedFrom = computed(() => {
  const src = detailItem.value?.linkedFrom;
  return src ? (todos.value.find((x) => x.todoId === src) ?? null) : null;
});
/** 以本任务为来源新建的任务（被关联任务）。 */
const detailLinkedTo = computed(() =>
  detailItem.value ? todos.value.filter((x) => x.linkedFrom === detailItem.value!.todoId) : [],
);
/** 任意群成员可回复。 */
const canReplyDetail = computed(() => myMembership.value);

async function sendDetailReply(
  text: string,
  parentReplyId: string | undefined,
  ack: (ok: boolean) => void,
) {
  if (!detailItem.value || !props.groupId) {
    ack(false);
    return;
  }
  try {
    await chat.sendTodoReply(props.groupId, detailItem.value.todoId, text, parentReplyId);
    ack(true); // 成功才让字段区清草稿（bug #6）
  } catch (e) {
    app.toastError(e, t("todo.replyFail"));
    ack(false); // 失败保留草稿，用户不用重打一遍
  }
}
async function deleteDetailReply(replyId: string) {
  if (!detailItem.value || !props.groupId) return;
  try {
    await chat.deleteTodoReply(props.groupId, detailItem.value.todoId, replyId);
    app.toast(t("todo.replyDeleted"), "success");
  } catch (e) {
    app.toastError(e, t("todo.replyDeleteFail"));
  }
}
/** 跳到关联任务详情（来源或被关联）：复用 focusTodo 的筛选切换 + 定位。 */
function openLinkedTodo(todoId: string) {
  focusTodo(todoId, "detail");
}
/** 基于当前任务新建一条关联任务：打开新建草稿并带上来源。 */
function createLinkedFromDetail() {
  if (!detailItem.value) return;
  startCreate(detailItem.value.todoId);
}

function openDetail(x: TodoItem) {
  // 两栏形态里右栏常驻：换选另一条时，把上一条按来源打开的相册收掉，
  // 否则右栏已经换了任务、大图还停在旧任务那几张。
  if (detailId.value && detailId.value !== x.todoId) preview.closeIfFrom(`task:${detailId.value}`);
  // 未读：进详情这一刻先按**旧游标**算出"哪几条是新的"（高亮用），再把游标推到最新。
  // 顺序不能反 —— 先推游标再算，就永远算不出新的了。
  const key = seenScopeKey(convId.value, x.todoId);
  const list = repliesByTodo.value.get(x.todoId) ?? [];
  const prev = replySeen.value[key] ?? 0;
  highlightReplyIds.value = list
    .filter((r) => r.ts > prev && r.author !== myId.value)
    .map((r) => r.replyId);
  if (list.length) {
    const next = advanceSeen(prev, list);
    if (next !== prev) {
      replySeen.value = pruneSeen({ ...replySeen.value, [key]: next });
      saveSeen(replySeen.value);
    }
  }
  detailId.value = x.todoId;
  // 详情里的标签候选要反映"别端刚用过"的最新计数，打开时重读一次（失败不影响编辑）。
  void loadTagCandidates();
}
function closeDetail() {
  detailId.value = null;
  // 关掉详情就不再高亮：下次打开要按那时的游标重新算，别把上一次的结论带过去。
  highlightReplyIds.value = [];
}

/**
 * 整张任务卡都是「打开详情」的命中区（2026-12-17 用户：以前只有标题那一块按钮能点，
 * 左侧优先级/类型/编号、右侧阶段胶囊和行间留白点了都没反应）。
 *
 * 真正的按钮/链接/表单控件各管各的（它们已经 `@click.stop`；这里再兜一层，
 * 将来新增控件漏写 stop 也不会被行点击误开详情）。
 */
function onTodoRowClick(ev: MouseEvent, x: TodoItem) {
  const target = ev.target as HTMLElement | null;
  if (target?.closest("button, a, input, select, textarea, [role='menu']")) return;
  openDetail(x);
}

/**
 * 落到某条任务的详情。**两种触发共用这一个动作**（用户 #23 与 #39）：
 * 应用内弹窗由下面的 watch 触发（ChatWindow 传 prop），独立窗口由根组件调
 * （挂载时取一次性暂存、或收到定向事件后再取）。
 *
 * 查不到就**什么都不做**（任务被删 / 折叠结果里没有它）—— 看板照常在后面，
 * 不弹"找不到"也不空指针。归档态要先切到「已归档」那一档，否则详情背后的列表
 * 根本不是它所在的那一屏。
 */
let pendingFocus: { id: string; mode: "detail" | "highlight" } | null = null;
function focusTodo(id: string, mode: "detail" | "highlight" = "detail") {
  helpFocusRequested.value = true;
  const x = todos.value.find((t) => t.todoId === id);
  if (!x) {
    // 任务行可能还在路上（冷启动/换群/通知先到）：先记下，行到了再落详情。
    pendingFocus = { id, mode };
    return;
  }
  pendingFocus = null;
  const archivedTarget = isEffectivelyArchived(x);
  const enteringArchive = archivedTarget && filter.value !== "archived";
  filter.value = archivedTarget ? "archived" : "all";
  // 定向跳转必须先清掉次级筛选，否则目标任务可能被「我创建/阶段/仅我可见分类」隐藏。
  createdOnly.value = false;
  stageFilter.value = "any";
  personalProgress.value = "all";
  // 定向跳转是"用户已经指明了要看哪一屏"，不是默认视野 ⇒ 锁住，别让随后落定的默认页签把它拽回去。
  filterSettled.value = true;
  if (mode === "highlight") {
    void flashTodoRow(id);
    return;
  }
  // 两栏/归档视图下，详情里的任务可能落在当前虚拟窗口之外：等视图切换完成后先定位
  // 到目标行（必要时先滚动让它挂载），再让详情与选中态落定。
  if (archivedTarget) {
    if (enteringArchive) {
      // 由 filter watcher 在归档行挂出后消费（那时 `archiveScroller` 才存在）。
      pendingArchiveRevealId.value = id;
    } else {
      // 已经在归档视图里跳到另一条未挂载行：没有 filter 切换可等，直接滚过去再挂载。
      // 否则右侧详情已打开，左侧虚拟窗口里却没有对应高亮行（通知/搜索直达的缺口）。
      void (async () => {
        await nextTick();
        await nextTick();
        await revealArchiveRow(id, true);
        await nextTick();
        const rows = boardRoot.value?.querySelectorAll<HTMLElement>("[data-todo-row]");
        Array.from(rows ?? []).find((r) => r.dataset.todoRow === id)?.focus();
      })();
    }
  }
  openDetail(x);
  // 已经在归档视图里再跳到另一条归档任务（任务卡/通知/关联任务）：视图没切换，
  // filter watcher 不会跑 —— 这里补一次「先滚动挂载，再让详情保持选中」。
  if (archivedTarget && !enteringArchive) {
    void nextTick().then(() => revealArchiveRow(id, true));
  }
}
defineExpose({ focusTodo });
watch(
  () => todos.value,
  (list) => {
    const p = pendingFocus;
    if (!p) return;
    if (!list.some((t) => t.todoId === p.id)) return;
    pendingFocus = null;
    focusTodo(p.id, p.mode);
  },
);
watch(
  () => props.groupId,
  () => {
    pendingFocus = null;
  },
);

/** 正在闪的那一行（1600ms 后清掉，比 2×0.8s 的动画略长；同一行连点会重置计时）。 */
const flashRowId = ref<string | null>(null);
let flashTimer: ReturnType<typeof setTimeout> | undefined;
const boardRoot = ref<HTMLElement | null>(null);
/** 容器实测宽度（两栏判据，不靠窗口 media query：看板在弹窗里也会被壳挤窄）。 */
const rootWidth = ref(0);
useResizeObserver(boardRoot, (entries) => {
  rootWidth.value = Math.round(entries[0]?.contentRect.width ?? boardRoot.value?.clientWidth ?? 0);
});
/**
 * 两栏只在独立窗口 + 容器 ≥700px 时启用：780 窗口内容宽约 748，
 * 左栏 410 + 右栏 338 够用；再窄就回退单栏（详情仍走原弹窗），
 * 避免右栏被挤到不可用。
 */
const twoPaneMode = computed(() => !!props.twoPane && rootWidth.value >= 700);

// ---------------- 两栏左列宽度：可拖拽 + 持久化（用户 2026-11-11：左栏太窄） ----------------
// 默认 480（旧固定 410 偏窄）；拖动范围 [340, 容器宽−340]，保证右栏详情始终 ≥340 可用。
// 偏好存 localStorage（独立窗口是常驻单例，宽度该跟着用户走）；窗口拖窄时渲染宽度自动夹回
// 可用范围，但**不改持久化值**——下次拉宽仍恢复用户偏好。
const PANE_MIN_LEFT = 340;
const PANE_MIN_RIGHT = 340;
const PANE_DEFAULT_LEFT = 480;
const PANE_DIVIDER_W = 7;
const PANE_STORAGE_KEY = "gosslan.tasksPane.leftWidth";
const paneLeftWidth = ref(PANE_DEFAULT_LEFT);
const paneDragging = ref(false);
const paneMaxLeft = computed(() => Math.max(PANE_MIN_LEFT, rootWidth.value - PANE_MIN_RIGHT - PANE_DIVIDER_W));
function clampPaneWidth(w: number): number {
  return Math.min(Math.max(Math.round(w), PANE_MIN_LEFT), paneMaxLeft.value);
}
/** 实际渲染宽度：恒夹在可用范围内（窗口拖窄右栏不被挤死）。 */
const paneLeftPx = computed(() => clampPaneWidth(paneLeftWidth.value));
/** U8：窄窗/两栏左列 <520/移动端单栏进入 v2 紧凑行（旧任务行保持原样）。 */
const compactBoardRows = computed(() =>
  app.isMobile || (twoPaneMode.value ? paneLeftPx.value < 520 : rootWidth.value > 0 && rootWidth.value < 520),
);
function compactV2Row(x: TodoItem): boolean {
  return compactBoardRows.value && app.taskRedesignEnabled && x.model === "v2";
}
const saved = Number(storageGet(PANE_STORAGE_KEY));
if (Number.isFinite(saved) && saved > 0) paneLeftWidth.value = saved;
function persistPaneWidth() {
  // safeStorage 永不抛（隐私模式/配额写满都吞掉）：写不到只影响"下次恢复偏好"，本次拖动照常。
  storageSet(PANE_STORAGE_KEY, String(paneLeftWidth.value));
}
let paneDragStartX = 0;
let paneDragStartW = 0;
function onPanePointerDown(e: PointerEvent) {
  if (e.button !== 0) return;
  paneDragging.value = true;
  paneDragStartX = e.clientX;
  paneDragStartW = paneLeftPx.value;
  // 指针捕获：拖出分隔条外（甚至快过渲染）事件仍回到这条，跟手不丢。
  (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  document.body.style.cursor = "col-resize";
  document.body.style.userSelect = "none";
}
function onPanePointerMove(e: PointerEvent) {
  if (!paneDragging.value) return;
  paneLeftWidth.value = clampPaneWidth(paneDragStartW + (e.clientX - paneDragStartX));
}
function onPanePointerUp(e: PointerEvent) {
  if (!paneDragging.value) return;
  paneDragging.value = false;
  try {
    (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId);
  } catch {
    /* 已自动释放 */
  }
  document.body.style.cursor = "";
  document.body.style.userSelect = "";
  persistPaneWidth();
}
// 拖拽中 Esc 关弹窗 / 容器变窄退出两栏时，分隔条节点会被摘掉，浏览器不一定再把
// lostpointercapture 送到已卸载的节点 ⇒ 自己兜底清掉全局 body 样式。
onBeforeUnmount(() => {
  if (!paneDragging.value) return;
  paneDragging.value = false;
  document.body.style.cursor = "";
  document.body.style.userSelect = "";
});
watch(twoPaneMode, (on) => {
  if (on || !paneDragging.value) return;
  paneDragging.value = false;
  document.body.style.cursor = "";
  document.body.style.userSelect = "";
});
/** 双击分隔条复位默认宽（与图片窗"双击还原"同一直觉）。 */
function resetPaneWidth() {
  paneLeftWidth.value = PANE_DEFAULT_LEFT;
  persistPaneWidth();
}
/** 键盘可达：聚焦分隔条后左右箭头微调（Shift 大步），Home/End 到两端。 */
function onPaneKeydown(e: KeyboardEvent) {
  // 与主窗口分栏同口径：Alt+← 是全局返回，不能既改宽度又离开当前页。
  if (e.altKey || e.ctrlKey || e.metaKey) return;
  const step = e.shiftKey ? 64 : 16;
  if (e.key === "ArrowLeft") paneLeftWidth.value = clampPaneWidth(paneLeftWidth.value - step);
  else if (e.key === "ArrowRight") paneLeftWidth.value = clampPaneWidth(paneLeftWidth.value + step);
  else if (e.key === "Home") paneLeftWidth.value = PANE_MIN_LEFT;
  else if (e.key === "End") paneLeftWidth.value = paneMaxLeft.value;
  else return;
  e.preventDefault();
  persistPaneWidth();
}
const paneCode = computed(() =>
  detailItem.value ? todoCode(detailItem.value.category, detailItem.value.number)?.full ?? "" : "",
);
/**
 * 当前视图里**看得见**的行，按屏幕顺序（分组 → 状态 → 行）。
 *
 * 只此一份：键盘上下、筛选后回填、选中态判据都读它。三处各写一份"当前列表"，
 * 迟早会出现"右栏跟的是筛选前那条、左列高亮的是筛选后那条"（用户 2026-11-08 报的就是这个）。
 */
const visibleTodos = computed(() =>
  filter.value === "archived" ? archivedTodos.value : visibleGroups.value.flatMap((g) => g.items),
);
/** 右栏当前那条是否还在左列里 —— 不在就是"右边有内容、左边没有对应行"，必须当场纠正。 */
const selectedInView = computed(
  () => !!detailId.value && visibleTodos.value.some((x) => x.todoId === detailId.value),
);

/**
 * 行的选中态：**只在两栏形态**成立（单栏时详情是弹窗，左列被盖住，高亮没有对照物）。
 * 配方按画板 `.task.sel`：主色淡底一层；hover 另给中性 tint，二者同层不叠加 ——
 * 选中行上悬停仍是主色淡底，不会变成"两层颜色"或"选中被 hover 盖掉"。
 */
function isRowSelected(id: string): boolean {
  return twoPaneMode.value && detailId.value === id;
}
function rowBgClass(id: string): string {
  return isRowSelected(id)
    ? "bg-[var(--gosslan-primary-light)] hover:bg-[var(--gosslan-primary-light)]"
    : "hover:bg-[var(--gosslan-hover)]";
}

/**
 * 两栏进窗时右栏常驻，且**任何时候**都要与左列当前视图对得上：
 * - 没有选中 → 落到当前筛选的第一条；
 * - 有选中但筛选/切标签后它不在结果里 → 回落到第一条（画板没画空态优先的规则，
 *   选"回落"：右栏常驻的意义就是"总有东西可看"）；
 * - 当前视图一条都不剩 → 清掉选中，右栏显示空态（`todo.paneEmpty`）。
 */
watch(
  [
    twoPaneMode,
    filter,
    () => visibleTodos.value.map((x) => x.todoId).join("|"),
  ],
  () => {
    if (!twoPaneMode.value || selectedInView.value) return;
    const first = visibleTodos.value[0];
    if (first) openDetail(first);
    else closeDetail();
  },
  { immediate: true },
);

/**
 * 键盘上下切选中（用户 2026-11-08：「左边点击、右边显示详情，却没有选中态」）。
 *
 * 只接管 ↑/↓：Enter / Space 仍是行内按钮自己的语义，Tab 也照旧走焦点顺序。
 * 移动后把焦点带到新行 —— 否则第二下方向键会落回 document，键盘切一条就断了。
 */
async function onListKeydown(e: KeyboardEvent) {
  if (!twoPaneMode.value || (e.key !== "ArrowDown" && e.key !== "ArrowUp")) return;
  const rows = visibleTodos.value;
  if (!rows.length) return;
  e.preventDefault();
  const at = rows.findIndex((x) => x.todoId === detailId.value);
  const next = at < 0 ? 0 : Math.min(Math.max(at + (e.key === "ArrowDown" ? 1 : -1), 0), rows.length - 1);
  const target = rows[next];
  if (target.todoId === detailId.value) return;
  openDetail(target);
  // 归档列表只挂可视行：目标行还在窗口外时先滚到它、等它挂载，再把焦点送进去。
  if (filter.value === "archived") await revealArchiveRow(target.todoId, true);
  await nextTick();
  // 同 `flashTodoRow`：按 dataset 找行，不把 id 拼进选择器。
  const all = boardRoot.value?.querySelectorAll<HTMLElement>("[data-todo-row]");
  const row = all ? Array.from(all).find((r) => r.dataset.todoRow === target.todoId) : undefined;
  row?.querySelector<HTMLElement>("button")?.focus();
}

/**
 * 滚到这一行并闪一下 —— 卡片上半区点进来的落点。
 *
 * 行本身按 `data-todo-row` 找，不拼选择器（todoId 虽然被后端夹成字母数字-下划线，
 * 但拼串进 querySelector 是没必要的那种"以后再出一次事故"）。找不到就什么都不做：
 * 任务可能在别台设备被删了，静默比弹错好。
 */
async function flashTodoRow(id: string) {
  // 归档行可能尚未挂载：先按完整列表算位置、滚过去，等它进入虚拟窗口。
  // 刚从别的视图切到归档时，先等两拍：让归档虚拟列表按新视图挂载、并让 filter watcher
  // 的锚点恢复先跑完，再定位目标（否则会在旧内容高度上 scrollTo，被浏览器夹回 0）。
  if (filter.value === "archived") {
    await nextTick();
    await nextTick();
    await revealArchiveRow(id, true);
  }
  await nextTick(); // 先让 filter 切换后的行挂上
  const rows = boardRoot.value?.querySelectorAll<HTMLElement>("[data-todo-row]");
  const row = rows ? Array.from(rows).find((r) => r.dataset.todoRow === id) : undefined;
  if (!row) return;
  // 归档行已经由 revealArchiveRow 定位；再 scrollIntoView 可能让虚拟窗口二次抖动。
  if (filter.value !== "archived") {
    row.scrollIntoView({ block: "center", behavior: reducedMotion.value ? "auto" : "smooth" });
  }
  if (flashTimer) clearTimeout(flashTimer);
  flashRowId.value = null;
  await nextTick(); // 先摘掉再加回，连点同一条才会重新播动画
  flashRowId.value = id;
  flashTimer = setTimeout(() => {
    flashRowId.value = null;
    flashTimer = undefined;
  }, 1_600);
}

/**
 * 应用内弹窗那条路：`focus` 一变就落到那条任务（用户 #23 / 2026-10-29 的上半区）。
 *
 * 判据是 `[open, seq]` **一起看**：
 * - `seq` 而不是只看 id ⇒ 同一张卡片连点两次也一定重新触发（id 不变时 watch 不响，
 *   用户以为按钮坏了 —— 这是 2026-09-24 那条老洞，当时靠 `open` 翻转兜的底）；
 * - `open` 也必须在依赖里 ⇒ 面板关着的时候把它打开，是"开的那一帧"再触发一次，
 *   否则点卡片后要再点一次才生效。
 */
watch(
  [() => props.open, () => props.focus?.seq],
  ([open, seq]) => {
    if (open === false || !seq) return;
    const f = props.focus;
    if (!f) return;
    focusTodo(f.id, f.mode);
  },
  { immediate: true },
);

// ---------------- 新建 / 编辑（内联表单，不开第二层弹窗） ----------------
const draft = ref<{
  todoId: string | null;
  title: string;
  assignees: string[];
  /** 草稿内的状态：**只在编辑时**可改（新建恒为「待办」，`send_group_todo` 不收状态）。
   *  表单里的改动要到「保存」才写库，所以这里用分段控件没有"误触改状态"的问题。 */
  status: TodoStatus;
  /** 草稿内的类型（含 custom 档；自定义名放 customCategory）。 */
  category: TodoCategory;
  customCategory: string;
  /** 草稿内挑的自定义类型图标（仅 custom 档送后端）。 */
  customIcon: TodoCustomIcon;
  /** 草稿内的优先级。 */
  priority: TodoPriority;
  /** 草稿内的关联时间：`YYYY-MM-DD`；空串 = 没填（清空发空串，父层按"明确清空"处理）。 */
  relatedOn: string;
  /** 草稿内的任务标签（多选；移除只解除关联，不动历史候选池）。 */
  tags: string[];
  description: string;
  images: TodoImage[];
  /** 本次编辑新选中的图片本地路径，按 sha256 索引（仅需随字节管线投递，不进定义元数据）。
   *  用 sha256 而不是下标：删掉一张**已有**图片时，下标会与新图错位（把新图的待投递路径误删）。 */
  imagePaths: Record<string, string>;
  /** 关联来源任务（用户 2026-11-13）：基于某条任务新建时记其 todo_id；编辑沿用原值。 */
  linkedFrom: string | null;
  /**
   * 主负责人（ADR-0026）：`null` = 新建时的“自动（第一位指派人）”；
   * `""` = 明确不设（待接手）；设备 id = 指定。编辑态从当前值初始化。
   */
  ownerId: string | null;
  /** 验收人：空串 = 不设；首期 UI 只选 1 位。 */
  reviewerId: string;
  /** 截止日期：`YYYY-MM-DD`；空串 = 不设。 */
  dueAt: string;
} | null>(null);
const saving = ref(false);

/**
 * 表单里的大图预览（点缩略图打开）。渲染用的是**全局那一份**实例（#40），
 * 这里只留"这份相册属于草稿"的标记：草稿的相册与已保存任务的相册来源不同，
 * 而关表单时只能收掉**自己给出去**的那一份预览。
 */
const draftGallery = computed(() =>
  (draft.value?.images ?? []).map((im) => ({ cid: im.sha256, name: im.name })),
);
const draftSource = computed(() => (draft.value ? `draft:${draft.value.todoId ?? "new"}` : null));
/** 预览正开着、且就是这份草稿给的 ⇒ 收掉它而不是收表单（见 `closeDraft`）。 */
const draftPreviewOpen = computed(
  () => preview.open && draftSource.value !== null && preview.source === draftSource.value,
);
function openDraftImage(i: number) {
  preview.openGallery(draftGallery.value, i, draftSource.value);
}

/** 关表单：预览开着时**只收预览、不关表单** —— HeadlessUI 的 Dialog 把「面板之外的任何点击」
 *  都当成关闭信号，而预览在桌面端是**独立窗口**、移动端是 Teleport 到 body 的覆盖层，
 *  两种宿主都在面板外面；不挡一下的话，在预览里点「保存」，底下的表单会连编辑内容一起
 *  关掉（与 `TodoDetailDialog.onDialogClose` 同款处理）。 */
function closeDraft() {
  if (draftPreviewOpen.value) {
    preview.close();
    return;
  }
  draft.value = null;
}

/** 当前草稿能否改标题：新建随便改；编辑时只有创建者/群主能改（被指派人只能改指派人）。 */
const draftCanEditTitle = computed(() => {
  const d = draft.value;
  if (!d) return true;
  if (!d.todoId) return true;
  const cur = todos.value.find((x) => x.todoId === d.todoId);
  return cur ? canEditStructure(cur) : false;
});

function startCreate(linkedFrom?: string) {
  draft.value = {
    todoId: null,
    title: "",
    assignees: myId.value ? [myId.value] : [],
    status: TODO_STATUS_DEFAULT,
    category: "task",
    customCategory: "",
    customIcon: TODO_CUSTOM_ICON_DEFAULT,
    priority: "normal",
    relatedOn: "",
    tags: [],
    description: "",
    images: [],
    imagePaths: {},
    linkedFrom: linkedFrom ?? null,
    ownerId: null,
    reviewerId: "",
    dueAt: "",
  };
}
function startEdit(x: TodoItem) {
  // 历史指派人保留在草稿里（可能已退群）：模板会以「已退群」标签显示，用户可显式移除；
  // 只改标题时不该悄悄改动指派。机器人任务必须把 bot: 指派人保进来，否则保存必被 LOCKED 拒。
  const keep = isBotOwnedTodo(x)
    ? [...groupMembers.value, ...groupBotAssignees.value]
    : [...groupMembers.value, ...x.assignees];
  draft.value = {
    todoId: x.todoId,
    title: x.title,
    assignees: assigneesInGroup(x.assignees, keep),
    status: x.status,
    category: x.category,
    customCategory: x.customCategory ?? "",
    customIcon: x.customIcon ?? TODO_CUSTOM_ICON_DEFAULT,
    priority: x.priority,
    relatedOn: x.relatedOn ?? "",
    tags: [...x.tags],
    description: x.description,
    images: [...x.images],
    imagePaths: {},
    linkedFrom: x.linkedFrom,
    ownerId: x.ownerId ?? "",
    reviewerId: x.reviewerIds[0] ?? "",
    dueAt: x.dueAt ?? "",
  };
}
/**
 * 草稿类型切换：`TodoAttrTypeField` 在面板内拿到自定义名后一起回传。
 * 非 custom 档清掉自定义名（与保存时 `customCategory = ""` 的落库口径一致）。
 */
function setDraftCategory(c: TodoCategory, customName?: string) {
  const d = draft.value;
  if (!d) return;
  d.category = c;
  d.customCategory = c === "custom" ? (customName ?? "").trim() : "";
}
function setDraftPriority(p: TodoPriority) {
  const d = draft.value;
  if (!d) return;
  d.priority = p;
}
/** 草稿里三格的候选/当前文案（TodoPickField 要 computed 文案，这里直接读响应式 draft）。 */
const draftPriorityOptions = computed(() =>
  TODO_PRIORITIES.map((p) => ({ value: p, label: t(TODO_PRIORITY_LABEL_KEY[p]) })),
);
const draftCategoryOptions = computed(() =>
  TODO_CATEGORIES.map((c) => ({ value: c, label: t(TODO_CATEGORY_LABEL_KEY[c]) })),
);
const draftPriorityLabel = computed(() =>
  draft.value ? t(TODO_PRIORITY_LABEL_KEY[draft.value.priority]) : "",
);
const draftCategoryLabel = computed(() => {
  const d = draft.value;
  if (!d) return "";
  return d.category === "custom" && d.customCategory.trim()
    ? d.customCategory.trim()
    : t(TODO_CATEGORY_LABEL_KEY[d.category]);
});
/** 详情里点「编辑」：关详情、展开内联表单。 */
function editFromDetail(x: TodoItem) {
  closeDetail();
  startEdit(x);
}
/** 正在编辑的任务是机器人发的 ⇒ 指派人锁定（负责人恒为机器人，不可取消/换人）。 */
const draftAssigneeLocked = computed(() => !!draft.value && isBotOwnedTodo(draft.value));
/** 这条草稿本身是不是责任模型任务（旧版任务/机器人任务保持旧语义）。 */
const draftIsV2 = computed(() => {
  const d = draft.value;
  if (!d) return false;
  if (d.assignees.some((id) => id.startsWith("bot:"))) return false;
  // 编辑旧版任务时不能“假装能补负责人”：看不到这些字段，保存也不会落库。
  if (!d.todoId) return true;
  const cur = todos.value.find((x) => x.todoId === d.todoId);
  return cur?.model === "v2";
});
/** 灰度开关关闭时，责任字段/动作入口整体收起（回到旧式操作面）。 */
const draftV2 = computed(() => app.taskRedesignEnabled && draftIsV2.value);
/** 当前正在编辑的那条任务（新建时为 null）。 */
const draftCurrent = computed<TodoItem | null>(() => {
  const d = draft.value;
  return d?.todoId ? (todos.value.find((x) => x.todoId === d.todoId) ?? null) : null;
});
/**
 * 编辑表单的责任字段/截止日是否锁定：
 *  - 终态：任何责任字段都改不了（后端动作/assign 会拒），只允许改结构/指派；
 *  - 待验收/待决策：改负责人/验收人会丢当前阶段（后端已改成分流：验收人可换、只改负责人
 *    保留阶段），但表单无法表达「换验收人 vs 只改负责人」的差别；为防误操作，这里先锁定
 *    负责人/验收人，提示走动作（待决策的改派/改期在 decide 框里；待验收请先退回/通过）。
 *  - 截止日：待验收/待决策期间后端禁止改期；其余任务只有 owner/creator/admin 才能改
 *    （与 changeDue 动作同权限，避免“能编辑、保存被拒”）。
 */
const draftStageNow = computed(() => {
  const cur = draftCurrent.value;
  return cur && cur.model === "v2" ? todoStage(cur) : null;
});
const draftRoleLocked = computed(() => {
  const s = draftStageNow.value;
  return s === "done" || s === "closed";
});
/**
 * 验收人字段的额外锁定：后端禁止非创建者/管理员把仍在群里的验收人移除
 * （防止绕过验收闭环）。当前合同里若还有在群验收人且当前用户无权移除，
 * 表单就不能提供一个点了必被拒的下拉。
 */
const draftReviewerRemovalRestricted = computed(() => {
  const cur = draftCurrent.value;
  if (!cur) return false;
  // 群资料未加载时无法判断验收人是否仍在群：先不锁定，加载完再按真实名册收紧。
  if (!group.value) return false;
  const hasActiveReviewer = cur.reviewerIds.some((id) => groupMembers.value.includes(id));
  if (!hasActiveReviewer) return false;
  const me = myId.value;
  return !me || !(cur.creator === me || isGroupAdmin.value);
});
const draftReviewerLocked = computed(
  () => draftRoleLocked.value || draftReviewerRemovalRestricted.value,
);
const draftDueLocked = computed(() => {
  const cur = draftCurrent.value;
  const s = draftStageNow.value;
  if (!cur || cur.model !== "v2" || !s) return false;
  if (s === "review" || s === "blocked" || s === "done" || s === "closed") return true;
  return !actionPermsOf(cur).changeDue;
});
const draftRoleLockedHintKey = "todo.roleLockedTerminal";
const draftDueLockedHintKey = computed(() => {
  const s = draftStageNow.value;
  if (s === "done" || s === "closed") return "todo.dueLockedTerminal";
  if (s === "review" || s === "blocked") return "todo.dueLockedActive";
  return "todo.action.dueForbidden";
});
/** 负责人/验收人候选：机器人假身份不能当人工责任角色。 */
const draftHumanMembers = computed(() =>
  assignableMembers.value.filter((id) => !id.startsWith("bot:")),
);
/** 草稿里保留的「已退群/不在候选」历史指派：不列出供点选，但明确告知仍保持原样。 */
const draftHistoricalAssignees = computed(() => {
  const out: string[] = [];
  const d = draft.value;
  if (d) {
    for (const id of d.assignees) {
      if (!assignableMembers.value.includes(id) && !out.includes(id)) out.push(id);
    }
  }
  return out;
});
/**
 * 负责人/验收人用**单行菜单**选，不再铺两墙成员胶囊：
 * 一个 10 人群的表单里，两排成员胶囊（各 11 项）会把「谁负责/何时截止」推到首屏之外。
 * 菜单形状与状态/优先级同一份（`TodoPickField`），选择项 = 不指定 + 当前群成员。
 */
const OWNER_AUTO = "__auto__";
const ownerPickOptions = computed(() => {
  const d = draft.value;
  if (!d) return [];
  const out: { value: string; label: string }[] = [];
  // 「自动 = 第一位指派人」只在新建时有意义；编辑时负责人已是一个确定值。
  if (!d.todoId) out.push({ value: OWNER_AUTO, label: t("todo.formOwnerAuto") });
  out.push({ value: "", label: t("todo.formOwnerNone") });
  for (const id of draftHumanMembers.value) out.push({ value: id, label: displayMemberName(id) });
  return out;
});
const ownerPickValue = computed(() => {
  const d = draft.value;
  if (!d) return "";
  return d.ownerId === null ? OWNER_AUTO : (d.ownerId ?? "");
});
const ownerPickCurrent = computed(() => {
  const d = draft.value;
  if (!d) return "";
  if (d.ownerId === null) return t("todo.formOwnerAuto");
  return d.ownerId ? displayMemberName(d.ownerId) : t("todo.formOwnerNone");
});
const reviewerPickOptions = computed(() => {
  const out: { value: string; label: string }[] = [{ value: "", label: t("todo.formReviewerNone") }];
  for (const id of draftHumanMembers.value) out.push({ value: id, label: displayMemberName(id) });
  return out;
});
const reviewerPickCurrent = computed(() => {
  const d = draft.value;
  if (!d) return "";
  return d.reviewerId ? displayMemberName(d.reviewerId) : t("todo.formReviewerNone");
});
function setDraftOwner(value: string) {
  const d = draft.value;
  if (!d) return;
  d.ownerId = value === OWNER_AUTO ? null : value;
}
function setDraftReviewer(value: string) {
  const d = draft.value;
  if (d) d.reviewerId = value;
}

function toggleAssignee(id: string) {
  const d = draft.value;
  if (!d) return;
  const selected = d.assignees.includes(id);
  // 只允许移除已有项（含历史退群者）；新增只能在当前可指派列表里选。
  if (!selected && !assignableMembers.value.includes(id)) return;
  // 机器人任务：指派人锁定，任何点击都不改（后端也有同款 LOCKED 校验，这里只是显示层的即时反馈）。
  if (draftAssigneeLocked.value) {
    app.toast(t("todo.botAssigneeLocked"), "info");
    return;
  }
  d.assignees = selected ? d.assignees.filter((a) => a !== id) : [...d.assignees, id];
}

/**
 * 选图并写入「元数据 + 待投递路径」：元数据随定义跨端同步，字节另走群文件管线。
 *
 * 桌面与 Android **都**走这条路：点「添加图片」直接弹选图器（用户 2026-09-29 改口：
 * 「点击添加图片还是以前的上传图片逻辑，下面的聚焦框按现有逻辑」）。Android 尤其必须如此 ——
 * WebView 的 paste 事件拿不到位图，选图是它唯一的加图入口。见 `onAddImageButton`。
 */
async function addImage() {
  const d = draft.value;
  if (!d) return;
  const picked = await openDialog({
    multiple: true,
    filters: [{ name: t("todo.imageFilter"), extensions: ["png", "jpg", "jpeg", "gif", "webp", "bmp"] }],
  });
  const paths = Array.isArray(picked) ? picked : picked ? [picked] : [];
  await addImageFromPaths(paths);
}

/**
 * 桌面端「点击 → 进入可粘贴/可拖入状态」的唯一动作（用户 2026-09-29 明确要的交互）。
 * 点击只负责**聚焦图片区**（`tabindex="-1"`）并点亮提示；粘贴本身要看到焦点在图片区
 * （见 `onDocPaste`，用户 2026-10-25：标题框里按 Ctrl+V 不许把截图收进来）。
 */
function armImageZone() {
  if (isAndroid) {
    void addImage();
    return;
  }
  pasteArmed.value = true;
  dropZoneRef.value?.focus({ preventScroll: true });
}

/** 焦点离开图片区 ⇒ 熄灭提示（点击区内的缩略图按钮不算离开）。 */
function onImageZoneBlur(e: FocusEvent) {
  const next = e.relatedTarget as Node | null;
  if (!next || !dropZoneRef.value?.contains(next)) pasteArmed.value = false;
}

/**
 * 「添加图片」那一下：**弹选图器**（用户 2026-09-29：「点击添加图片还是以前的上传图片逻辑」），
 * 同时把下面的图片区点亮 —— 点亮才谈得上"也可以 ⌘V 粘贴 / 拖进来"。
 * 下面那个框自己单独点**仍然只聚焦、不弹选择器**（`armImageZone`，同一句需求里他确认过）。
 */
function onAddImageButton() {
  pasteArmed.value = true;
  dropZoneRef.value?.focus({ preventScroll: true });
  void addImage();
}

/** 公共入口：把若干本地图片路径加进草稿（**Android 选图 / 桌面粘贴 / 桌面拖入**三条路汇这里）。 */
async function addImageFromPaths(paths: string[]) {
  const d = draft.value;
  if (!d) return;
  let limitHit = false;
  for (const p of paths) {
    // 上限判点只在这里：三条入口都汇到这个函数（用户 2026-10-25：最多 20 张）。
    if (d.images.length >= MAX_TODO_IMAGES) {
      limitHit = true;
      break;
    }
    try {
      // Android 给 content://，先落成本地路径；桌面原样返回。
      const local = await api.importPickedFile(p);
      const meta = await api.todoImageMeta(local);
      // 单张上限的**唯一前端判点**：三条入口都汇到这里，所以不必在各入口各写一遍
      // （权威闸在后端 `todo_image_size_guard`，同一个常量由 `imageBytes.test.ts` 比对）。
      if (meta.size > MAX_TODO_IMAGE_BYTES) {
        app.toast(t("todo.imageTooLarge", { mb: TODO_IMAGE_LIMIT_MB }), "error");
        continue;
      }
      d.images.push(meta);
      d.imagePaths[meta.sha256] = local;
    } catch (e) {
      app.toastError(e, t("todo.imagePickFail"));
    }
  }
  if (limitHit) app.toast(t("todo.imageLimit", { n: MAX_TODO_IMAGES }), "error");
}

// ---------------- 图片的粘贴与拖入（用户 2026-09-17；2026-09-29 把"点击"改成只聚焦） ----------------
// 只在草稿弹窗打开期间挂监听；关闭即全部退订并复位标志。

const dropZoneRef = ref<HTMLElement | null>(null);
/** 图片区是否已被点击「点亮」（等待粘贴）。纯视觉状态，不参与粘贴能否发生的判断。 */
const pasteArmed = ref(false);
/** 拖拽正悬停在图片区上（决定高亮与那句提示）。 */
const imageDragOver = ref(false);
// 草稿开/关各起一轮订阅；用 scope 而不是裸变量，是为了让「退订发生在 IPC 往返途中」时
// 迟到的卸载函数仍会被执行（否则拖放监听留在 webview 上，继续翻 boardDropActive，
// 而 ChatWindow 正是读那个标志决定「拖进来的文件算任务还是算聊天附件」）。
let dropScope: InitScope | null = null;

/** 图片区提示：桌面端**粘贴 + 拖入**（点击不再弹选择器，只把这一块点亮）；**Android 只有点击**
 *  （粘贴与拖放都不订阅，见下方 watch）。
 *  ⚠️ 按**平台**（`isAndroid`）判，不是按 `app.isMobile` —— 后者是 `max-width:767px` 的视口宽度，
 *  窄桌面窗口也会命中，会误把桌面当移动端、把粘贴/拖入一起关掉（用户 2026-09-20「桌面端也不能粘贴文件」）。 */
const imageHintText = computed(() => {
  if (isAndroid) return t("todo.imageHintMobile", { n: MAX_TODO_IMAGES });
  if (imageDragOver.value) return t("todo.imageDropHere");
  const mb = TODO_IMAGE_LIMIT_MB;
  return pasteArmed.value
    ? t("todo.imageArmed", { mb, n: MAX_TODO_IMAGES })
    : t("todo.imageHint", { mb, n: MAX_TODO_IMAGES });
});

/**
 * 拖拽位置是否落在图片区上。
 * 量纲换算只在 `utils/dropPoint` 一处（macOS 的点不除 DPR，Windows 的物理像素要除）——
 * 这里原先也写着"Tauri 给的是物理像素"，在 Mac 上等于把命中区缩小一半。
 */
function hitDropZone(pos: { x: number; y: number }): boolean {
  const el = dropZoneRef.value;
  if (!el) return false;
  const r = el.getBoundingClientRect();
  const { x, y } = dropPointToCss(pos, { mac: isMac, dpr: window.devicePixelRatio || 1 });
  return x >= r.left && x <= r.right && y >= r.top && y <= r.bottom;
}

/** 图片扩展名（与文件选择器的 filters 一致）。 */
const IMAGE_PATH_RE = /\.(png|jpe?g|gif|webp|bmp)$/i;

/**
 * 粘贴：把剪贴板里的**图片**加进图片区。**文本粘贴不受影响**（没抓到图片就不 preventDefault）。
 *
 * 两条来源都要覆盖（与 `MessageComposer.onPaste` 同一套口径）：
 *   ① 位图（截图）：先 `clipboardData.files`，拿不到再退 `items.getAsFile()`；
 *   ② 资源管理器里复制的**图片文件**：Windows 走 CF_HDROP，`files` 里是个 **type 为空**的
 *      占位 File —— 只按 `image/` 过滤会一个都不剩，必须靠 `read_clipboard_file_paths`
 *      拿真实路径（用户 2026-09-20「桌面端也不能粘贴文件」）。
 * ⚠️ 位图 File 必须在任何 await 之前**同步**抓下来（paste 返回后 clipboardData 会被清空）。
 * ⚠️ 能力按**平台**（`isAndroid`）判，不按 `app.isMobile`（见 `imageHintText` 的说明）。
 *
 * ⚠️ 2026-10-25 用户实测：在「标题」输入框里按 Ctrl+V，剪贴板里的截图被加进了图片区。
 * 粘贴是挂在 `document` 上的，所以必须自己判**焦点在图片区**：只有用户点过图片区
 * （`armImageZone` / 「添加图片」都会把焦点移进去）之后，图片才归这里；
 * 标题/描述/其它任何控件聚焦时，带图片的粘贴一律放行给它们（不 `preventDefault`）。
 */
function onDocPaste(e: ClipboardEvent) {
  if (!draft.value || isAndroid) return;
  const zone = dropZoneRef.value;
  if (!zone || document.activeElement !== zone) return;
  // 已到上限就**先拦**：onDocPaste 在 addImageFromPaths 之前还要把位图字节落盘一次，
  // 放到后面判会让第 21 张起仍然写一次盘再丢掉（白写 + 用户看不出为什么没加上）。
  if (draft.value.images.length >= MAX_TODO_IMAGES) {
    e.preventDefault();
    app.toast(t("todo.imageLimit", { n: MAX_TODO_IMAGES }), "error");
    return;
  }
  const cd = e.clipboardData;
  if (!cd) return;
  const files = Array.from(cd.files ?? []);
  let image: File | null = files.find((f) => f.type.startsWith("image/")) ?? null;
  if (!image) {
    for (const it of Array.from(cd.items ?? [])) {
      if (it.kind === "file" && it.type.startsWith("image/")) {
        image = it.getAsFile();
        if (image) break;
      }
    }
  }
  const hasFiles = Array.from(cd.types ?? []).includes("Files");

  if (image) {
    e.preventDefault();
    const bitmap = image;
    void (async () => {
      try {
        // 剪贴板字节**原样交给后端落盘**（不画到 canvas、不重编码）—— 用户 2026-09-29 要求
        // 「图片应该是原始的」，这条链上唯一的有损风险就是"顺手在这里压一下"。
        const buf = await bitmap.arrayBuffer();
        const path = await api.saveTodoImageBytes(new Uint8Array(buf));
        await addImageFromPaths([path]);
      } catch (err) {
        app.toastError(err, t("todo.imagePasteFail"));
      }
    })();
    return;
  }

  // 没有位图、但剪贴板里是「文件」（复制的图片文件）：走真实路径。
  if (hasFiles) {
    e.preventDefault();
    void (async () => {
      try {
        const paths = await api.readClipboardFilePaths();
        const imgs = paths.filter((p) => IMAGE_PATH_RE.test(p));
        if (imgs.length) await addImageFromPaths(imgs);
      } catch {
        /* 非 Windows / 拿不到路径：静默（文本粘贴已放行） */
      }
    })();
  }
}

/**
 * 拖入：**加图 + 抑制聊天那侧的接收**（用户 2026-09-29 汇总里明确"支持拖拽图片进入"）。
 *
 * ⚠️ 那个 `app.boardDropActive` 不是可有可无的装饰：草稿弹窗叠在聊天窗口上，`ChatWindow` 监的是
 * **同一路** webview 拖放事件。不置起它，落在图片区的那一下会**顺路把文件当聊天附件发出去**
 * （不可撤回），而不是"只加进任务"。
 */
async function subscribeImageDrop() {
  if (dropScope) return;
  const scope = createInitScope();
  dropScope = scope;
  try {
    const un = await getCurrentWebview().onDragDropEvent((event) => {
      if (!draft.value) return;
      const p = event.payload;
      if (p.type === "enter" || p.type === "over") {
        const hit = hitDropZone(p.position);
        imageDragOver.value = hit;
        app.setBoardDropActive(hit);
        return;
      }
      if (p.type === "drop") {
        const hit = hitDropZone(p.position);
        app.setBoardDropActive(false);
        imageDragOver.value = false;
        if (hit && p.paths.length) void addImageFromPaths(p.paths);
        return;
      }
      app.setBoardDropActive(false); // leave
      imageDragOver.value = false;
    });
    scope.onDispose(un);
  } catch {
    /* 非 Tauri 环境（纯 vite dev）忽略 */
    dropScope = null;
  }
}
function unsubscribeImageDrop() {
  dropScope?.dispose();
  dropScope = null;
  app.setBoardDropActive(false);
  imageDragOver.value = false;
}

/**
 * 描述框按内容长高（用户 2026-11-09），但**必须封顶**（用户 2026-12-17）：
 * 旧形状是 `rows=3` + 内部滚动；后来改成不限高，结果输多少字都把弹窗往下顶，
 * 底部按钮被推走。现在最小 6 行、最多长到 8 行，再长就在框内滚动。
 */
const draftDescEl = ref<HTMLTextAreaElement | null>(null);
useAutoGrowTextarea(draftDescEl, () => draft.value?.description, { minRows: 6, maxRows: 8 });
const actionNoteEl = ref<HTMLTextAreaElement | null>(null);
useAutoGrowTextarea(actionNoteEl, () => actionPrompt.value?.note, { minRows: 3, maxRows: 6 });

// 草稿弹窗开/关：接上 / 退订粘贴与拖入（**Android 两者都不订阅**；按平台判，不按视口宽度）。
watch(
  () => !!draft.value,
  (open) => {
    // 每次开关表单都回到"没点亮"的那一句提示（上一次草稿的状态不该留下）
    pasteArmed.value = false;
    imageDragOver.value = false;
    if (isAndroid) return;
    if (open) {
      document.addEventListener("paste", onDocPaste);
      void subscribeImageDrop();
    } else {
      document.removeEventListener("paste", onDocPaste);
      unsubscribeImageDrop();
    }
  },
);
onBeforeUnmount(() => {
  document.removeEventListener("paste", onDocPaste);
  unsubscribeImageDrop();
});
function removeImage(idx: number) {
  const d = draft.value;
  if (!d) return;
  const [img] = d.images.splice(idx, 1);
  // 只有"本次新加"的图片有本地路径；删掉已有图片时这里没有对应键，delete 是空操作。
  if (img) delete d.imagePaths[img.sha256];
}

const ime = useImeEnterGuard();
// 双击右栏详情标题整段复制（与弹窗标题、描述同口径，见 useCopyToast）。
const copyWithToast = useCopyToast();

async function saveDraft() {
  // 保存按钮与标题框 Enter 共用这一条：在途时重入会重复建/改同一条任务。
  if (saving.value) return;
  const d = draft.value;
  if (!d || !props.groupId) return;
  const title = d.title.trim();
  if (!title) {
    app.toast(t("todo.needTitle"), "error");
    return;
  }
  // 保留历史指派（可能已退群），只有用户显式移除才会消失；当前可指派列表里没有的
  // 新 id 才被收口（正常 UI 造不出来，防陈旧草稿/脚本）。
  const historicalAssignees = d.todoId
    ? (todos.value.find((x) => x.todoId === d.todoId)?.assignees ?? [])
    : [];
  const assignees = assigneesInGroup(d.assignees, [
    ...assignableMembers.value,
    ...historicalAssignees,
  ]);
  if (assignees.length === 0) {
    app.toast(t("todo.needAssignee"), "error");
    return;
  }
  // 自定义类型必须带名字（后端也会拒；前端先拦，避免一次失败往返）。
  if (d.category === "custom" && !d.customCategory.trim()) {
    app.toast(t("todo.categoryCustomNeedName"), "error");
    return;
  }
  const customCategory = d.category === "custom" ? d.customCategory.trim() : "";
  // 图标与名字同一档：非 custom 档送空串由后端清空，custom 档送白名单内的键。
  const customIcon = d.category === "custom" ? d.customIcon : "";
  saving.value = true;
  try {
    let todoId: string;
    if (d.todoId) {
      const cur = todos.value.find((x) => x.todoId === d.todoId);
      if (!cur) {
        // 编辑期间任务被其他端删除：不能拿兜底 item 继续发（后端会因墓碑跳过校验并返回成功，
        // 界面 toast「已更新」但任务仍是墓碑）。直接中止并保留草稿。
        app.toast(t("todo.alreadyDeleted"), "error");
        return;
      }
      // 责任模型（ADR-0026）：只有当前是 v2、且这次确实改到负责人/验收人/截止日时，
      // 才带 `action:"assign"`（让后端生成事件，S4 的通知才有依据）。旧版/机器人任务不碰。
      const rolePatch: {
        ownerId?: string;
        reviewerIds?: string[];
        dueAt?: string;
        action?: string;
      } = {};
      if (cur && cur.model === "v2") {
        const stage = todoStage(cur);
        const nextOwner = d.ownerId ?? "";
        const nextReviewer = d.reviewerId;
        const nextDue = d.dueAt;
        const ownerChanged = nextOwner !== (cur.ownerId ?? "");
        const reviewerChanged = nextReviewer !== (cur.reviewerIds[0] ?? "");
        const dueChanged = nextDue !== (cur.dueAt ?? "");
        const assigneesChanged =
          assignees.length !== cur.assignees.length ||
          assignees.some((id, i) => id !== cur.assignees[i]);
        // 多验收人（后端允许 ≤10，首期表单只编辑第一位）：改动第一位时保留其余验收人，
        // 清空才表示全部移除 —— 不再静默把后面的验收人裁掉。
        const nextReviewers = nextReviewer
          ? [nextReviewer, ...cur.reviewerIds.slice(1).filter((id) => id !== nextReviewer)]
          : [];
        if (dueChanged && !ownerChanged && !reviewerChanged) {
          // 只改截止日：走 `change_due`（需原因 + owner/creator/admin 权限）。
          // B3：不先保存其余字段；把表单 patch 暂存在原因框，确认后一次原子提交，
          // 取消/失败都不落库且保留草稿。
          const perms = actionPermsOf(cur);
          if (!perms.changeDue) {
            app.toast(t("todo.action.dueForbidden"), "error");
            return;
          }
          actionPrompt.value = {
            todo: cur,
            action: "change_due",
            note: "",
            dueAt: nextDue,
            ownerId: "",
            origDueAt: cur.dueAt ?? "",
            origOwnerId: "",
            pendingBasePatch: {
              title,
              assignees,
              description: d.description,
              images: d.images,
              priority: d.priority,
              category: d.category,
              customCategory,
              customIcon,
              relatedOn: d.relatedOn,
              tags: d.tags,
            },
            pendingImagePaths: Object.values(d.imagePaths),
          };
          return;
        } else {
          if (ownerChanged) rolePatch.ownerId = nextOwner;
          if (reviewerChanged) rolePatch.reviewerIds = nextReviewers;
          if (dueChanged) rolePatch.dueAt = nextDue;
          // 只改了协作人（指派）也要发 assign：让新协作人收到「任务指派有更新」通知
          //（ADR §5：assign 可改 owner/assignees/reviewers/due 并按 diff 生成事件）。
          // 待验收/待决策期间不新造 assign 事件（否则会覆盖当前阶段事件）；此时指派变更
          // 作为普通字段保存，阶段/事件原样保留。
          if (
            assigneesChanged &&
            app.taskRedesignEnabled &&
            (stage === "doing" || stage === "unclaimed")
          ) {
            rolePatch.action = "assign";
          }
          if (Object.keys(rolePatch).length > 0) rolePatch.action = "assign";
        }
      }
      await chat.updateTodo(
        props.groupId,
        cur,
        {
          title, assignees, description: d.description, images: d.images,
          // v2 的终态/阶段只走动作（避免编辑表单绕过验收/关闭原因）；旧版任务仍可改状态。
          ...(cur?.model === "v2" ? {} : { status: d.status }),
          priority: d.priority, category: d.category, customCategory, customIcon,
          // 空串 = 明确清空（不能让 store 的 `??` 把它当成"没传"）
          relatedOn: d.relatedOn,
          tags: d.tags,
          ...rolePatch,
        },
      );
      todoId = d.todoId;
      app.toast(t("todo.updateDone"), "success");
    } else {
      // 机器人任务保持旧规则：不送人工责任字段（避免“先选了负责人、再选机器人”被后端拒）。
      const botDraft = d.assignees.some((id) => id.startsWith("bot:"));
      const rec = await chat.createTodo(
        props.groupId, title, assignees, d.description, d.images, d.category, customCategory, customIcon,
        // 新建时空串 = 不填（后端 Option 收到 null/undefined 就是没填）
        d.relatedOn || undefined,
        d.tags,
        // 关联来源（基于某条任务新建时带上；普通新建为 null）。
        d.linkedFrom ?? undefined,
        // 责任模型（ADR-0026）：不指定负责人 = 自动取第一位指派人；空串才是“故意无主”。
        botDraft ? undefined : (d.ownerId ?? undefined),
        botDraft ? undefined : d.reviewerId ? [d.reviewerId] : undefined,
        botDraft ? undefined : d.dueAt || undefined,
      );
      const parsed = parseTodo(rec);
      todoId = parsed?.todoId ?? "";
      app.toast(t("todo.createDone"), "success");
      // 新建的是**活动**任务：若当时停在「已归档」，切回「全部」才看得到刚建的那条。
      if (filter.value === "archived") filter.value = "all";
    }
    // 投递新增图片字节（scope="todo"：不进时间线、不弹气泡）。
    for (const path of Object.values(d.imagePaths)) {
      try {
        await api.sendTodoImage(props.groupId, todoId, path);
      } catch (e) {
        app.toastError(e, t("todo.imageSendFail"));
      }
    }
    draft.value = null;
  } catch (e) {
    app.toastError(e, t(d.todoId ? "todo.updateFail" : "todo.createFail"));
  } finally {
    saving.value = false;
  }
}

/** 改状态（详情里的状态菜单、快捷完成、恢复都走它）。
 *
 * 成功后**关掉详情**：状态一变，任务就换分组了 —— 详情负责"看"，动作是"改 + 回列表看结果"。
 * 归档/恢复/完成的口径由此保持一致（用户 2026-09-17：「改『完成』也关闭弹窗保持一致」）。
 */
async function setStatus(x: TodoItem, status: string) {
  if (!props.groupId) return;
  // 责任模型（ADR-0026）：终态转移必须走动作，才能生成事件（S4 通知与历史都靠它）。
  // - 完成：有验收人 ⇒ 拒绝；无验收人 ⇒ `complete` 动作；
  // - 做不了/关闭：必须写原因 ⇒ 弹原因框走 `close` 动作。
  if (x.model === "v2") {
    if (isTodoTerminalStatus(x.status) && (status === "todo" || status === "doing")) {
      // 终态回退 = 重新打开（清归档位、退群负责人清理、生成 reopened 事件）。
      await performAction(x, "reopen", "");
      return;
    }
    if (status === "done") {
      if (x.reviewerIds.length > 0) {
        app.toast(t("todo.needReviewApproval"), "info");
        return;
      }
      await performAction(x, "complete", "");
      return;
    }
    if (status === "impossible") {
      actionPrompt.value = {
        todo: x,
        action: "close",
        note: "",
        dueAt: "",
        ownerId: "",
        origDueAt: "",
        origOwnerId: "",
      };
      return;
    }
  }
  if (status === x.status) {
    closeDetail();
    return;
  }
  const seq = nextReadSeq(statusSeq.get(x.todoId));
  statusSeq.set(x.todoId, seq);
  let state: SettleState = "pending";
  // 先乐观换状态（列表分组立刻动），IPC 回来再按真实结果结算。
  optimisticStatus.value = { ...optimisticStatus.value, [x.todoId]: status as TodoStatus };
  try {
    await chat.updateTodo(props.groupId, x, { status });
    state = settle(state, "succeeded");
    if (!isLatestReadSeq(statusSeq.get(x.todoId), seq)) return;
    const next = { ...optimisticStatus.value };
    delete next[x.todoId];
    optimisticStatus.value = next;
    closeDetail();
  } catch (e) {
    if (canRollback(state) && isLatestReadSeq(statusSeq.get(x.todoId), seq)) {
      const next = { ...optimisticStatus.value };
      delete next[x.todoId];
      optimisticStatus.value = next;
    }
    app.toastError(e, t("todo.updateFail"));
  }
}
/** 标记完成：只改状态（后端在**首次**完成时记权威 `doneAt`）。完成**不再**自动归档。 */
/** 只动优先级这一格：其余字段由 store 从这条任务当前那份带回，所以改档不会顺手重写描述/指派人/状态。 */
async function setPriority(item: TodoItem, p: TodoPriority) {
  const gid = props.groupId;
  if (!gid) return; // 群 id 还没到位时这条压根不该发（与 setStatus 同一口径）
  try {
    await chat.updateTodo(gid, item, { priority: p });
    app.toast(t("todo.updateDone"), "success");
  } catch (e) {
    app.toastError(e, t("todo.updateFail"));
  }
}
/**
 * 只动类型这一格（与 setPriority 同款：其余字段由 store 从这条任务当前那份带回）。
 * `customName` 仅 c="custom" 时有意义；切回内置档时传空串，由后端把残留自定义名清掉。
 */
async function setCategory(item: TodoItem, c: TodoCategory, customName?: string) {
  const gid = props.groupId;
  if (!gid) return;
  if (c === "custom" && !(customName ?? "").trim()) {
    app.toast(t("todo.categoryCustomNeedName"), "error");
    return;
  }
  try {
    await chat.updateTodo(gid, item, {
      category: c,
      customCategory: c === "custom" ? (customName ?? "").trim() : "",
    });
    app.toast(t("todo.updateDone"), "success");
  } catch (e) {
    app.toastError(e, t("todo.updateFail"));
  }
}
async function setIcon(item: TodoItem, icon: TodoCustomIcon) {
  const gid = props.groupId;
  if (!gid) return;
  try {
    // 只发这一格：其余字段后端按"没说就沿用库里的"处理（与自定义名同一套 carry 规矩）。
    await chat.updateTodo(gid, item, { customIcon: icon });
    app.toast(t("todo.updateDone"), "success");
  } catch (e) {
    app.toastError(e, t("todo.updateFail"));
  }
}

/**
 * 只动「关联时间」这一格。`""` = 用户点了面板里的清除，与"没说"（`undefined`）不同：
 * store 用 `patch.relatedOn !== undefined` 决定是"发空串"还是"沿用旧值"。
 * 权限：后端 `attributes_only` 窄档对**全体群成员**放行，前端不额外加编辑态门控。
 */
async function setRelatedOn(item: TodoItem, value: string) {
  const gid = props.groupId;
  if (!gid) return;
  try {
    await chat.updateTodo(gid, item, { relatedOn: value });
    app.toast(t("todo.updateDone"), "success");
  } catch (e) {
    app.toastError(e, t("todo.updateFail"));
  }
}

/**
 * 只动「任务标签」这一格（多选整组覆盖，不做增量协议）。
 *
 * 移除某标签在这里就是"从数组里去掉它并写回" —— 后端 `apply_todo_tags` 只删关联行，
 * 历史候选池的 `use_count` / `last_used_at` 不动（用户 2026-11-05 的删除语义）。
 * 写成功后重读候选：刚落库的标签要立刻出现在"最近使用"里，计数也顺手刷新。
 */
async function setTagsFor(item: TodoItem, tags: string[]) {
  const gid = props.groupId;
  if (!gid) return;
  try {
    await chat.updateTodo(gid, item, { tags });
    app.toast(t("todo.updateDone"), "success");
    void loadTagCandidates();
  } catch (e) {
    app.toastError(e, t("todo.updateFail"));
  }
}

/**
 * 认领 = 把「原名单 + 我自己」发回去这一步，**没有**新命令、新字段、新同步帧：
 * 后端 `assignees` 就是改状态的判权依据，加进去之后那些权限自动跟着来。
 * 顺序也照后端那条窄档的要求写死（追加在末尾），否则会被判成"改指派人"而落回创建者那一档。
 */
async function claim(item: TodoItem) {
  const gid = props.groupId;
  if (!gid || !myId.value) return;
  try {
    // 认领也是一次显式指派编辑：沿用当前成员表，不把已退群的历史指派继续写回去。
    const assignees = assigneesInGroup(item.assignees, assignableMembers.value).concat(myId.value);
    await chat.updateTodo(gid, item, { assignees });
    app.toast(t("todo.claimed", { name: memberProfile(myId.value).name }), "success");
  } catch (e) {
    app.toastError(e, t("todo.updateFail"));
  }
}

/** 完成之后**手动**归档（用户 2026-09-17）：显式 `archived=true`。
 *  `archived` 不是 status 字段，所以单独一条（成功后同样关掉详情）。 */
async function archiveTodo(x: TodoItem) {
  if (!props.groupId) return;
  try {
    await chat.updateTodo(props.groupId, x, { archived: true });
    closeDetail();
  } catch (e) {
    app.toastError(e, t("todo.updateFail"));
  }
}
/** 从归档恢复：状态回到待办，后端据此清掉 archived/done_at（= 重新打开）。 */
async function restoreTodo(x: TodoItem) {
  // 责任模型任务走 `reopen` 动作（清归档位 + 生成事件；负责人退群时由后端清掉）。
  if (x.model === "v2") {
    await performAction(x, "reopen", "");
    return;
  }
  await setStatus(x, "todo");
}

// ---------------- 删除（破坏性且广播给全群 ⇒ 二次确认） ----------------
const pendingDelete = ref<TodoItem | null>(null);
/**
 * 正在播"删除出场"的行。看板的行本身走 motion-v 的共享 layout 动画（位置会动），
 * 再叠一层 TransitionGroup 会和它抢 transform；所以这里用**淡出后再生效**的方式：
 * 先给行挂 `.todo-row-leaving`，等一个出场档再真正改数据。
 * reduce 下等待为 0：行立即消失，删除结果仍然可见。
 */
const leavingRowId = ref<string | null>(null);

async function confirmDelete() {
  const x = pendingDelete.value;
  pendingDelete.value = null;
  if (!x || !props.groupId) return;
  const wait = reducedMotion.value ? 0 : motionMs("--gosslan-duration-exit-fast");
  leavingRowId.value = x.todoId;
  if (wait > 0) await sleep(wait);
  try {
    await chat.updateTodo(props.groupId, x, { deleted: true });
    app.toast(t("todo.removeDone"), "success");
    // 任务永久删除：清掉本机「待提测」标记里这一条。
    if (prunePendingShipStorageForTodo(props.groupId, x.todoId)) {
      pendingShipMap.value = loadPendingShip();
    }
    if (detailId.value === x.todoId) closeDetail();
  } catch (e) {
    app.toastError(e, t("todo.removeFail"));
  } finally {
    leavingRowId.value = null;
  }
}

// 关闭面板时丢掉未保存的草稿/确认/详情，并把筛选复位：下次打开是一张干净的面板
// （独立窗口里 `open` 恒为 undefined ⇒ 该 watch 永不触发，窗口内的筛选会被保留，符合预期。）
watch(
  () => props.open,
  (v) => {
    if (!v) {
      // 预览是全局那一份（#40）：面板整体关掉时按**来源**收掉自己给出去的那一份，
      // 且必须在清 `draft`/`detailId` **之前**取到 key（清完就认不出来源了）。
      const keys = [draftSource.value, detailId.value ? `task:${detailId.value}` : null];
      draft.value = null;
      pendingDelete.value = null;
      detailId.value = null;
      closeRowMenu();
      for (const k of keys) if (k) preview.closeIfFrom(k);
      filter.value = "mine";
      createdOnly.value = false;
      stageFilter.value = "any";
      personalProgress.value = "all";
      filterSettled.value = false;
    }
  },
);

// ---------------- 群任务帮助（? / 首次自动弹出 + 展开即记） ----------------
const todoHelpStorage = { get: storageGet, set: storageSet, remove: storageRemove };
const helpOpen = ref(false);
const helpSeen = ref(readTodoHelpSeen(todoHelpStorage));
const helpFocusRequested = ref(false);
const helpPageVisible = ref(typeof document === "undefined" ? true : document.visibilityState === "visible");
const helpPageFocused = ref(typeof document === "undefined" ? true : document.hasFocus());
const helpHasFocusTarget = computed(() => !!props.focus?.seq || helpFocusRequested.value);

function openHelp() {
  helpOpen.value = true;
  // 展开即记：自动展开与手动点 ? 展开都立即写 seen。
  if (!helpSeen.value) {
    helpSeen.value = true;
    markTodoHelpSeen(todoHelpStorage);
  }
}

function closeHelp() {
  helpOpen.value = false;
}

function toggleHelp() {
  if (helpOpen.value) closeHelp();
  else openHelp();
}

function maybeAutoOpenHelp() {
  if (helpOpen.value || props.open === false) return;
  if (typeof document !== "undefined") {
    helpPageVisible.value = document.visibilityState === "visible";
    helpPageFocused.value = document.hasFocus();
  }
  if (
    shouldAutoOpenTodoHelp({
      open: props.open === true,
      standalone: !!props.standalone,
      groupId: props.groupId,
      seen: helpSeen.value,
      hasFocusTarget: helpHasFocusTarget.value,
      draft: !!draft.value,
      loadError: !!rowsErrorText.value,
      visible: helpPageVisible.value,
      focused: helpPageFocused.value,
    })
  ) {
    openHelp();
  }
}

watch(
  [
    () => props.open,
    () => props.resetSeq,
    () => props.groupId,
    () => !!draft.value,
    () => rowsErrorText.value,
    () => helpHasFocusTarget.value,
  ],
  () => {
    void nextTick(() => maybeAutoOpenHelp());
  },
  { immediate: true },
);

watch(
  () => props.open,
  (v) => {
    if (v === false) helpOpen.value = false;
  },
);
watch(
  () => props.resetSeq,
  (seq, prev) => {
    if (seq != null && seq !== prev) helpOpen.value = false;
  },
);

function onHelpWindowActivity() {
  if (typeof document === "undefined") return;
  helpPageVisible.value = document.visibilityState === "visible";
  helpPageFocused.value = document.hasFocus();
  if (helpPageVisible.value && helpPageFocused.value) maybeAutoOpenHelp();
}
onMounted(() => {
  window.addEventListener("focus", onHelpWindowActivity);
  window.addEventListener("blur", onHelpWindowActivity);
  document.addEventListener("visibilitychange", onHelpWindowActivity);
  maybeAutoOpenHelp();
});
onBeforeUnmount(() => {
  window.removeEventListener("focus", onHelpWindowActivity);
  window.removeEventListener("blur", onHelpWindowActivity);
  document.removeEventListener("visibilitychange", onHelpWindowActivity);
});
</script>

<template>
  <div
    ref="boardRoot"
    class="flex"
    :class="[standalone || fill ? 'h-full min-h-0' : '', twoPaneMode ? 'flex-row' : 'flex-col']"
  >
    <!-- 两栏：左列宽度可拖拽（默认 480，范围 [340, 容器宽−340]，见 paneLeftPx）。
         单栏形态用 `contents` 让下面的头部/工具行/列表继续直接参与外层 flex，不新增一层布局。 -->
    <div
      class="flex min-h-0 flex-col"
      :class="twoPaneMode ? 'shrink-0' : 'contents'"
      :style="twoPaneMode ? { width: paneLeftPx + 'px' } : undefined"
    >
    <!-- 头部：统计 + 新建。
         横向内距**常驻**：下面内容区是 `.gosslan-scroll`（自带 16px 基线），头部若只在
         fullscreen 才补，卡片弹窗/独立窗口里就会比列表少这 16px（用户 2026-11-07：
         「标题/按钮/列表左右不对齐」）。同一条基线分形态写两套，本身就是错。 -->
    <div class="flex items-center justify-between gap-2 px-[var(--gosslan-scroll-inset)] pb-2">
      <div class="min-w-0 flex-1 truncate text-meta text-[var(--gosslan-text-2)]" :title="t('todo.title')">
        <template v-if="todos.length">{{ t("todo.doneCount", { n: doneCount, total: todos.length }) }}</template>
        <template v-else>{{ t("todo.title") }}</template>
      </div>
      <div class="flex shrink-0 items-center gap-1">
        <button
          type="button"
          class="tap-safe tap-safe-own coarse:h-11 coarse:w-11 flex h-9 w-9 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]"
          :title="t('todo.help.title')"
          :aria-label="t('todo.help.title')"
          :aria-expanded="helpOpen"
          aria-haspopup="dialog"
          aria-controls="group-tasks-help-card"
          @click="toggleHelp()"
        >
          <Icon name="help-circle" class="h-4 w-4" />
        </button>
        <button
          v-if="!draft"
          class="tap-safe tap-safe-own coarse:h-11 flex shrink-0 items-center gap-1 rounded-[var(--gosslan-radius-md)] px-2.5 py-1.5 text-body text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]"
          @click="startCreate()"
        >
          <Icon name="plus" class="h-4 w-4" />
          {{ t("todo.create") }}
        </button>
      </div>
    </div>

    <!-- 群任务帮助：弹窗形态（BaseModal），不占群任务列表内容区；首次仍自动弹出一次。 -->
    <GroupTasksHelp :open="helpOpen" @close="closeHelp()" />

    <!-- 工具行：主视图（待我处理 / 全部任务 / 已归档）macOS 分段控件观感（2026-12-16 按 Apple 标准重做层级）。
         旧形态是"底边下划线 + 满宽 hairline"，紧贴下一条筛选线 ⇒ 两行层级读不出来、右侧大片空荡。
         现在：外层轨道 14px（--gosslan-radius-lg）+ 4px 内距 ⇒ 内段圆角 10px（--gosslan-radius-md，同心），
         激活段用 panel 抬升 + 轻阴影；中性色与行内彩色状态胶囊区分开（分段表达"当前视图"）。
         保留 role=tablist/tab 与 aria-selected（无障碍/探针口径不变）；overflow-x-auto 供 ≤340 窄列横向滚动，
         不产生纵向溢出（SC-04）。 -->
    <div
      v-if="todos.length"
      class="mx-[var(--gosslan-scroll-inset)] flex shrink-0 items-center gap-1 overflow-x-auto rounded-[var(--gosslan-radius-lg)] bg-[var(--gosslan-card)] p-1"
      role="tablist"
    >
      <button
        v-for="f in MAIN_VIEWS"
        :key="f.key"
        type="button"
        role="tab"
        :data-filter="f.key"
        class="tap-safe tap-safe-own coarse:h-11 flex h-8 shrink-0 grow basis-0 items-center justify-center gap-1.5 whitespace-nowrap rounded-[var(--gosslan-radius-md)] px-2 text-meta transition-colors"
        :class="filter === f.key
          ? 'bg-[var(--gosslan-panel)] font-semibold text-[var(--gosslan-text)] shadow-[var(--gosslan-shadow-control)]'
          : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]'"
        :aria-selected="filter === f.key"
        @click="filter = f.key"
      >
        {{ t(f.labelKey) }}
        <span
          class="text-caption font-normal tabular-nums"
          :class="filter === f.key ? 'text-[var(--gosslan-text-2)]' : ''"
        >{{
          f.key === "mine" ? counts.mine : f.key === "all" ? counts.all : counts.archived
        }}</span>
      </button>
    </div>

    <!-- 次级筛选行（仅活动视图）：与主视图分段控件拉开一层——更小一档（caption + h-8 描边胶囊），
         两个开关在左、阶段下拉靠右（ml-auto），让这一行不再只挤在左侧显得空荡。
         不改变任务状态、共享流程分组或待处理计数；空态由列表区按筛选条件给出。
         2026-12-16：撤掉第二条满宽 hairline —— 用间距 + 下方独立面板卡区分层级（苹果少用硬分割线）。 -->
    <div
      v-if="todos.length && filter !== 'archived'"
      data-board-filters
      class="flex shrink-0 flex-wrap items-center gap-x-1.5 gap-y-2.5 px-[var(--gosslan-scroll-inset)] pt-2"
    >
      <button
        type="button"
        data-filter-created
        class="tap-safe tap-safe-own coarse:h-11 inline-flex h-8 shrink-0 items-center gap-1 rounded-full border px-2.5 text-caption transition"
        :class="createdOnly
          ? 'border-transparent bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]'
          : 'border-[var(--gosslan-border)] bg-[var(--gosslan-card)] text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]'"
        :aria-pressed="createdOnly"
        @click="createdOnly = !createdOnly"
      >
        {{ t("todo.filter.created") }}
        <span class="tabular-nums">{{ counts.created }}</span>
      </button>
      <!-- 仅我可见的个人分类：锁图标 + 明确说出「仅我可见」，避免被当成共享的完成/交接状态。
           两个胶囊互斥单选；再点一次回到全部。颜色走主题强调色，不用成功绿（避免暗示任务已完成）。 -->
      <div
        data-filter-progress-group
        role="group"
        :aria-label="`${t('todo.myProgress.label')} · ${t('todo.myProgress.localOnly')}`"
        class="flex w-full flex-col gap-1.5 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] bg-[var(--gosslan-hover)] p-2"
      >
        <!-- 锁、组标题与说明同组：标题单独一行（窄栏也先读标题，再读两个动作）。 -->
        <span
          data-progress-group-title
          class="inline-flex items-center gap-1 px-0.5 text-caption font-medium text-[var(--gosslan-text)]"
          :title="t('todo.myProgress.localOnlyTitle')"
        >
          <Icon name="lock" class="h-3 w-3 shrink-0" aria-hidden="true" />
          {{ t("todo.myProgress.groupTitle") }}
        </span>
        <div class="flex flex-wrap items-center gap-1.5">
          <button
            v-for="p in (['undone', 'done'] as const)"
            :key="p"
            type="button"
            :data-filter-progress="p"
            class="tap-safe tap-safe-own coarse:h-11 inline-flex h-8 shrink-0 items-center gap-1 rounded-full border px-2.5 text-caption transition"
            :class="personalProgress === p
              ? 'border-transparent bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]'
              : 'border-[var(--gosslan-border)] bg-[var(--gosslan-card)] text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]'"
            :aria-pressed="personalProgress === p"
            :title="t(p === 'undone' ? 'todo.myProgress.undoneTitle' : 'todo.myProgress.doneTitle')"
            @click="personalProgress = personalProgress === p ? 'all' : p"
          >
            {{ t(p === "undone" ? "todo.myProgress.undone" : "todo.myProgress.done") }}
            <span class="tabular-nums">{{ p === "undone" ? counts.personalUndone : counts.personalDone }}</span>
          </button>
        </div>
        <span data-progress-group-explain class="px-0.5 text-caption leading-relaxed text-[var(--gosslan-text-2)]">
          {{ t("todo.myProgress.explain") }}
        </span>
      </div>
      <div class="ml-auto flex shrink-0 items-center gap-1.5 text-caption text-[var(--gosslan-text-2)]">
        <span>{{ t("todo.stageFilter.label") }}</span>
        <SettingsSelect
          :model-value="stageFilter"
          :options="STAGE_FILTER_OPTIONS"
          :select-label="t('todo.stageFilter.label')"
          trigger-class="tap-safe-own h-8 px-2.5 text-caption coarse:h-11"
          @update:model-value="onStageFilter"
        />
      </div>
    </div>

    <!-- 内容区：弹窗形态由 BaseModal 自己滚；窗口形态撑满剩余空间。
         2026-12-16：用户指出列表顶部与上面模块零间隙 ⇒ 内容区补 pt-3（12px）与底部 pb-4 呼吸；
         层级由间距 + 独立面板卡承担，不再靠紧贴的 hairline。
         2026-12-17：群任务帮助改为 BaseModal 弹窗后不再占用列表内容区（此前内联卡片在短窗
         会把列表挤到几乎 0 高），列表保持 `min-h-0 flex-1` 弹性占满全部剩余空间。 -->
    <OverlayScroll
      ref="archiveScrollRef"
      class="gosslan-scroll pt-3 pb-4"
      :class="standalone || fill ? 'min-h-0 flex-1' : ''"
      @scroll="onBoardScroll"
      @keydown="onListKeydown"
    >
      <!-- 首屏还在路上：**必须**是"正在加载"而不是空态。窗口现在先挂载、数据后台取
           （用户 2026-09-24 报"弹窗弹出很慢"），没有这一档的话首帧会理直气壮地显示
           「暂无任务」—— 那是假空态，比慢更糟。两种形态都判：应用内弹窗同样要先读
           那份全表任务行（见 `loadingFirstScreen` 的注释）。 -->
      <StateBlock v-if="firstScreenLoading" kind="loading" :title="t('todo.loading')" />
      <!-- 首屏读失败：空态会把"读失败"说成"没有任务"，且没有任何恢复入口 ⇒
           这里给错误 + 重试（原因来自 store 的 groupTodoRowsErrors）。 -->
      <StateBlock
        v-else-if="rowsErrorText"
        kind="error"
        :title="rowsErrorText"
        :retry-label="t('common.retry')"
        @retry="loadTodoRows"
      />
      <!-- 空态（按当前筛选分流） -->
      <StateBlock
        v-else-if="shownCount === 0 && !draft"
        kind="empty"
        :title="filter === 'archived'
          ? t('todo.archivedEmpty')
          : personalProgress === 'undone'
            ? t('todo.myProgress.emptyUndone')
            : personalProgress === 'done'
              ? t('todo.myProgress.emptyDone')
              : filter === 'all' && !createdOnly && stageFilter === 'any'
                ? t('todo.empty')
                : t('todo.filterEmpty')"
      />

      <!-- 列表卡片：给条目一个**独立的面** —— 此前行是透明的、直接坐在窗口底色上，看起来
           "背景和任务条目混在一起"（用户 2026-09-17）。配方与设置页的分组卡片一致
           （圆角 + 描边 + panel 底），条目就有明确承载面了。 -->
      <div
        v-else
        class="overflow-hidden rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)]"
      >
      <!-- 已归档：扁平列表 + 说明；恢复在详情里 -->
      <template v-if="filter === 'archived'">
        <p class="border-b border-[var(--gosslan-divider)] px-3 py-2 text-caption leading-relaxed text-[var(--gosslan-text-2)]">
          {{ t("todo.archivedHint") }}
        </p>
        <!-- 虚拟列表：只挂可视行 + 上下缓冲行（见脚本顶部 ARCHIVE_* 注释）。
             上下占位把未挂载行的总高度补齐，滚动条长度与条目位置仍按完整归档列表计算；
             行以 todoId 作 key，滚出再滚回复用同一实例与实测行高。 -->
        <div
          v-if="archiveVisibleRows.length"
          data-archive-list
          :data-archive-total="archivedTodos.length"
          :data-archive-mounted="archiveVisibleRows.length"
          :data-archive-start="archiveStart"
          :data-archive-end="archiveEnd"
          :style="{ paddingTop: `${archivePadTop}px`, paddingBottom: `${archivePadBottom}px` }"
        >
        <div
          tabindex="0"
          role="button"
          @keydown.enter.self.prevent="($event.currentTarget as HTMLElement).click()"
          @keydown.space.self.prevent="($event.currentTarget as HTMLElement).click()"
          v-for="x in archiveVisibleRows"
          :key="x.todoId"
          v-memo="[
            x,
            archiveRowEnv,
            archiveIndexById.get(x.todoId),
            archiveIndexById.get(x.todoId) === archivedTodos.length - 1,
            isRowSelected(x.todoId),
            flashRowId === x.todoId,
            leavingRowId === x.todoId,
          ]"
          :data-todo-row="x.todoId"
          :data-archive-row="x.todoId"
          :data-archive-index="archiveIndexById.get(x.todoId)"
          :class="[
            {
              'todo-row-flash': flashRowId === x.todoId,
              'todo-row-leaving': leavingRowId === x.todoId,
              'border-b-0': archiveIndexById.get(x.todoId) === archivedTodos.length - 1,
            },
            rowBgClass(x.todoId),
          ]"
          :aria-current="isRowSelected(x.todoId) ? 'true' : undefined"
          class="relative flex cursor-pointer items-center gap-2.5 border-b border-[var(--gosslan-divider)] px-3 py-2.5 transition"
          @click="onTodoRowClick($event, x)"
        >
          <!-- 状态色条（用户 2026-09-24 #37）：与活动列表同一套语言，色值走 `TODO_STATUS_BAR` 唯一映射 -->
          <span
            class="absolute inset-y-0 left-0 w-0.5"
            :class="TODO_STATUS_BAR[x.status]"
            aria-hidden="true"
          ></span>
          <span
            class="w-9 shrink-0 font-mono text-caption tabular-nums text-[var(--gosslan-text-2)]"
            :title="codeTip(x)"
          >{{ codeLabel(x) }}</span>
          <button type="button" class="min-w-0 flex-1 text-left" @click.stop="openDetail(x)">
            <div class="truncate text-body font-medium text-[var(--gosslan-text-2)]" :title="x.title">
              {{ x.title }}
            </div>
            <!-- 已归档那一档用**同一套**层级（名字加字重、标签退次级），只是标题整行本来就压暗：
                 一条规则两处写，不留"活动行改了、归档行没改"这种第二份真相。 -->
            <div class="mt-0.5 flex flex-wrap items-center gap-x-1.5 text-caption text-[var(--gosslan-text-2)]">
              <span v-if="x.creator">
                {{ t("todo.rowCreator") }}
                <span class="font-medium text-[var(--gosslan-text)]">{{ memberProfile(x.creator).name }}</span>
              </span>
              <span v-if="x.assignees.length" :title="assigneeNames(x)">
                {{ t("todo.rowAssignee") }}
                <span
                  v-for="id in x.assignees"
                  :key="id"
                  class="rounded-full px-1.5 py-0.5"
                  :class="id === myId ? 'mention-token--self' : 'bg-[var(--gosslan-hover)] text-[var(--gosslan-text)]'"
                >{{ memberProfile(id).name }}</span>
              </span>
            </div>
          </button>
          <!-- 类型角标：**三档一律画**（用户 2026-09-30 实测反馈「暗夜模式下有 bug，
               而且在列表上没有明显标识、不好区分」）。
               以前只有「需求 / 缺陷」画、「任务」刻意不画，理由是"每行都挂一个灰标签会把区分淹掉"——
               实际结果是**反向的**：没有标签那一档才是最难认的，扫一眼只能靠猜。
               「任务」用中性档（hover 底 + text-2），彩色只留给需求/缺陷 ⇒ 噪声没有涨上去。 -->
          <span
            class="shrink-0 inline-flex max-w-[7rem] items-center gap-1 truncate h-5 rounded-full px-2 text-caption leading-none"
            :class="TODO_CATEGORY_PILL[x.category]"
            :title="categoryText(x)"
          >
            <Icon
              :name="categoryIconOf(x)"
              class="h-3 w-3 shrink-0"
              :class="TODO_CATEGORY_ICON_CLASS[x.category]"
              :stroke-width="2.2"
              aria-hidden="true"
            />
            <span class="truncate" :title="categoryText(x)">{{ categoryText(x) }}</span>
          </span>
          <span class="shrink-0 inline-flex h-5 items-center justify-center rounded-full px-2 text-caption font-medium leading-none" :class="archivedPill(x)">
            {{ archivedLabel(x) }}
          </span>
          <!-- 快捷「还原」：以前只在详情里（用户 2026-09-24：归档要有还原按钮，
               且和归档一样对全体群成员开放）。点一下 = 把这条从归档里拎回「待办」。 -->
          <button
            v-if="canReopen(x)"
            type="button"
            class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-full text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]"
            :title="t('todo.restore')"
            :aria-label="t('todo.restore')"
            @click.stop="restoreTodo(x)"
          >
            <Icon name="rotate-ccw" class="h-4 w-4" />
          </button>
          <!-- 删除已归档（用户 2026-10-27：「已归档的可以加一个删除功能」，全体群成员都能删）。
               走的是与详情同一条二次确认 + 墓碑广播，不另开路径；未归档任务这一格不出现
               （那边的删除仍是创建者/群主的结构改动，只留在详情里）。 -->
          <button
            v-if="canDeleteArchived(x)"
            type="button"
            class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-full text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-danger-soft)] hover:text-[var(--gosslan-danger-ink)]"
            :title="t('todo.remove')"
            :aria-label="t('todo.remove')"
            @click.stop="pendingDelete = x"
          >
            <Icon name="trash2" class="h-4 w-4" />
          </button>
        </div>
        </div>
      </template>

      <!-- 活动任务：按状态分组（空组不占位） -->
      <template v-else>
        <div v-for="g in grouped" :key="g.key" :data-group-key="g.key">
          <!-- 分组小标题：内缩的圆角条（外层卡片 14px，内缩 6px ⇒ 内圆角 14−6=8 = radius-sm，同心）。
               2026-12-16：此前是满宽色带，上角被卡片圆角斜切、与第一行零间距 ⇒ 改为内缩自绘圆角条，
               并与下方列表留出真实间距（`pb-1`）。计数不随折叠隐藏；折叠状态只保留当前会话。
               按压只换底色（`data-no-press` 挡住全站 button:active scale(0.97)，整条缩放很晃）；
               折叠图标用单枚 chevron 旋转（不再两个字形硬切）。
               ⚠️ 不再画左缘状态色条（2026-12-16 用户：分组头内缩后与任务行色条不再对齐，
               小色块变成纯噪声）：状态由左侧同色状态图标 + 分组标题表达，Apple 式图标/文字层级已足够。
               折叠指示按 Apple DisclosureGroup 惯例放行尾（左：状态图标 + 标题 + 计数，右：chevron），
               整条左右都有信息重心，不再一条空荡的胶囊。 -->
          <div class="px-1.5 pt-1.5 pb-1">
            <button
              type="button"
              data-no-press
              class="flex w-full items-center gap-1.5 rounded-[var(--gosslan-radius-sm)] bg-[var(--gosslan-bg)] px-2.5 py-1.5 text-left transition-colors duration-[var(--gosslan-duration-fast)] hover:bg-[var(--gosslan-hover)] active:bg-[var(--gosslan-pressed)]"
              :data-group-toggle="g.key"
              :aria-expanded="!isGroupCollapsed(g.key)"
              :title="isGroupCollapsed(g.key) ? t('todo.groupExpand') : t('todo.groupCollapse')"
              @click="toggleGroupCollapsed(g.key)"
            >
              <Icon
                :name="g.icon as any"
                class="h-4 w-4 shrink-0"
                :class="TODO_STATUS_CLASS[g.tone]"
                :stroke-width="1.9"
                aria-hidden="true"
              />
              <span class="text-meta font-medium text-[var(--gosslan-text)]">{{ t(g.labelKey) }}</span>
              <span class="select-none text-caption tabular-nums text-[var(--gosslan-text-2)]">{{ t("todo.groupCount", { n: g.items.length }) }}</span>
              <Icon
                name="chevron-down"
                class="ml-auto h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)] transition-transform duration-[var(--gosslan-duration-fast)] motion-reduce:transition-none"
                :class="isGroupCollapsed(g.key) ? '-rotate-90' : ''"
                :stroke-width="2"
                aria-hidden="true"
              />
            </button>
          </div>

          <!-- 任务行：固定编号 + 标题/元信息（点开详情）+ 状态 + 阶段动作；折叠组不渲染行（收起动画完毕后卸载） -->
          <Transition :css="false" @enter="enterGroup" @leave="leaveGroup">
          <div v-if="!isGroupCollapsed(g.key)">
          <motion.div
            v-for="x in g.items"
            :key="x.todoId"
            :layout="!reducedMotion"
            :layout-id="`todo:${x.todoId}`"
            :transition="todoLayoutTransition"
            :data-todo-row="x.todoId"
            :class="[{ 'todo-row-flash': flashRowId === x.todoId, 'todo-row-leaving': leavingRowId === x.todoId }, rowBgClass(x.todoId)]"
            :aria-current="isRowSelected(x.todoId) ? 'true' : undefined"
            class="relative flex cursor-pointer items-center gap-2.5 border-b border-[var(--gosslan-divider)] px-3 py-2.5 transition last:border-b-0"
            @click="onTodoRowClick($event, x)"
          >
            <!-- 状态色条：整行左缘一道 2px（判据与颜色都在 `TODO_STATUS_BAR` 一处，
                 与分组头、状态胶囊同族）。底色会盖掉 hover/选中态、四色同屏也花，所以只做一条。 -->
            <span
              class="absolute inset-y-0 left-0 w-0.5"
              :class="TODO_STATUS_BAR[x.status]"
              aria-hidden="true"
            ></span>
            <!-- 行首两枚：**优先级 + 类型**（用户 2026-10-09 要的那排小图标）。
                 两枚各占一个 `<span>` 是为了让原生 tooltip 分别落在自己那枚上 ——
                 `<svg>` 上的 `title` 属性在部分内核里不出提示，而合并成一句又要新造词条。
                 图标本身 `aria-hidden`：它说的这件事文字层已经说了（悬停有词、详情里两格都在），
                 读屏再念一遍"向上箭头"只是噪声。
                 ⚠️ 类型会在这里出现两次（图标 + 编号首字母 T/R/B）：字母是**口头引用的编号**，
                 INV-P29 要求它在，不能为了不留重复而拿掉；图标管扫一眼、字母管对账。 -->
            <span class="flex w-8 shrink-0 items-center gap-1">
              <span :title="t(TODO_PRIORITY_LABEL_KEY[x.priority])">
                <Icon
                  :name="PRIORITY_ICON[x.priority]"
                  class="h-3.5 w-3.5 shrink-0"
                  :class="TODO_PRIORITY_ICON_CLASS[x.priority]"
                  :stroke-width="2.2"
                  aria-hidden="true"
                />
              </span>
              <span :title="categoryText(x)">
                <Icon
                  :name="categoryIconOf(x)"
                  class="h-3.5 w-3.5 shrink-0"
                  :class="TODO_CATEGORY_ICON_CLASS[x.category]"
                  :stroke-width="2.2"
                  aria-hidden="true"
                />
              </span>
            </span>
            <span
              class="w-9 shrink-0 font-mono text-caption tabular-nums text-[var(--gosslan-text-2)]"
              :title="codeTip(x)"
            >{{ codeLabel(x) }}</span>
            <button type="button" class="min-w-0 flex-1 text-left" @click.stop="openDetail(x)">
              <!-- 完成态**不再划删除线**（用户 2026-09-24 #37：「完成的不要加横线，像删除一样」）：
                   完成是这条任务的结论，划掉会让它读成"作废"。状态由左缘色条 + 右侧胶囊 +
                   分组头三处一起说清楚，不靠划线。 -->
              <!-- 回复未读（2026-11-20）：有"我还没看过的别人的回复"时，标题右侧挂一枚计数。
                   点开详情即清（游标推到最新），详情里那几条会带浅底高亮。 -->
              <div class="flex min-w-0 items-center gap-1.5">
                <div
                  class="truncate text-body font-medium text-[var(--gosslan-text)]"
                  :title="x.title"
                >
                  {{ x.title }}
                </div>
                <span
                  v-if="unseenReplyCounts.get(x.todoId)"
                  class="shrink-0 rounded-full bg-[var(--gosslan-primary-active)] px-1.5 text-caption font-medium leading-4 text-[var(--gosslan-on-primary)]"
                  :title="t('todo.unreadReplies', { n: unseenReplyCounts.get(x.todoId) ?? 0 })"
                >{{ unseenReplyCounts.get(x.todoId) }}</span>
              </div>
              <!-- 一行里的层级（用户 2026-09-29 需求汇总七：「重点信息不清晰，要突出发起人和指派人，
                   其他文字弱化」）：**名字**用主文本色 + 中等字重，**标签**留在次级色。
                   行内不写整句（「由 X 发起」那种）—— 11px 下整句读不出主次，标签+名字两段才分得开。
                   详情弹窗里仍用完整句子（那里字号够，读得出）⇒ 同一件事两处写法不同是刻意的。 -->
              <div class="mt-0.5 flex flex-wrap items-center gap-x-1.5 text-caption text-[var(--gosslan-text-2)]">
                <span v-if="(x.creator && !compactV2Row(x)) || (compactV2Row(x) && !x.ownerId && x.creator)">
                  {{ t("todo.rowCreator") }}
                  <span class="font-medium text-[var(--gosslan-text)]">{{ memberProfile(x.creator).name }}</span>
                </span>
                <span v-if="rowAssignees(x).length && !compactV2Row(x)" :title="rowAssigneeNames(x)">
                  {{ t("todo.rowAssignee") }}
                  <span
                    v-for="id in rowAssignees(x)"
                    :key="id"
                    class="rounded-full px-1.5 py-0.5"
                    :class="id === myId ? 'mention-token--self' : 'bg-[var(--gosslan-hover)] text-[var(--gosslan-text)]'"
                  >{{ memberProfile(id).name }}</span>
                </span>
                <!-- 责任模型（ADR-0026）：负责人 / 验收人 / 截止日。阶段胶囊在行尾（见下），
                     这里不再重复写一遍 —— 同一行里“阶段”只出现一次。 -->
                <span v-if="x.ownerId" :title="t('todo.ownerLabel')">
                  {{ t("todo.ownerLabel") }}
                  <span class="font-medium text-[var(--gosslan-text)]">{{ memberProfile(x.ownerId).name }}</span>
                </span>
                <span v-if="x.reviewerIds.length && !compactV2Row(x)" :title="t('todo.reviewersLabel')">
                  {{ t("todo.reviewersLabel") }}
                  <span
                    v-for="rid in x.reviewerIds"
                    :key="rid"
                    class="font-medium text-[var(--gosslan-text)]"
                  >{{ memberProfile(rid).name }}</span>
                </span>
                <span
                  v-if="x.dueAt"
                  :class="todoIsOverdue(x) ? 'font-medium text-[var(--gosslan-danger-ink)]' : ''"
                  :title="t('todo.dueLabel')"
                >
                  {{ t("todo.dueLabel") }} <span class="tabular-nums">{{ x.dueAt }}</span>
                  <template v-if="todoIsOverdue(x)"> · {{ t("todo.myTasks.overdue") }}</template>
                  <template v-else-if="x.dueAt === localToday()"> · {{ t("todo.myTasks.dueToday") }}</template>
                </span>
                <!-- 创建时间直接给绝对年月日时分，再配一句相对新旧；终态额外显示权威完成时间。
                     新旧只靠文字，不靠颜色；null（旧数据）统一显示“未知”。 -->
                <span v-if="!compactV2Row(x)" class="tabular-nums">
                  {{ t("todo.rowCreated") }}
                  <span class="text-[var(--gosslan-text)]">{{ rowTimeText(x).created.absolute }}</span>
                  <template v-if="rowTimeText(x).created.relative"> · {{ rowTimeText(x).created.relative }}</template>
                </span>
                <template v-if="rowTimeText(x).terminal">
                  <span v-if="!compactV2Row(x)" class="tabular-nums">
                    {{ t("todo.rowTerminal") }}
                    <span class="text-[var(--gosslan-text)]">{{ rowTimeText(x).terminal?.absolute }}</span>
                  </span>
                </template>
                <!-- 关联时间：只到年月日，原样显示 `YYYY-MM-DD`（不补时分，避免把"日历日"读成"某天 00:00"） -->
                <span v-if="x.relatedOn && !compactV2Row(x)" :title="t('todo.relatedOnLabel')">
                  {{ t("todo.rowRelatedOn") }}
                  <span class="font-medium tabular-nums text-[var(--gosslan-text)]">{{ x.relatedOn }}</span>
                </span>
                <!-- 自动归档可见（#5）：终态任务还有几天从活动列表消失；天数按
                     `TODO_AUTO_ARCHIVE_DAYS` 现算，已归档的行不显示（见 autoArchiveTip）。 -->
                <span v-if="autoArchiveTip(x) && !compactV2Row(x)" class="tabular-nums">{{ autoArchiveTip(x) }}</span>
              </div>
            </button>
            <!-- 行尾状态位：v2 任务显示**阶段**（待接手/待验收/待决策/进行中/已完成/已关闭），
                 不再同时挂一枚五态 status 胶囊 —— 两套状态并排会互相打架（验收中却写“进行中”）。
                 旧版任务保留原五态胶囊与可点菜单（用户 2026-09-17 / 2026-11-04 #2 的交互）。
                 可点击的暗示给足三种：hover 抬起 + 手型光标 + aria-haspopup/aria-expanded。 -->
            <div class="relative shrink-0">
              <template v-if="x.model === 'v2' && app.taskRedesignEnabled">
                <span
                  class="inline-flex h-5 shrink-0 items-center justify-center rounded-full px-2 text-caption font-medium leading-none"
                  :class="TODO_STAGE_PILL[todoStage(x)]"
                  :title="t('todo.stageLabel')"
                >
                  {{ stageText(x) }}
                </span>
              </template>
              <template v-else>
                <button
                  v-if="canChangeStatus(x)"
                  type="button"
                  class="tap-safe tap-safe-own coarse:h-11 inline-flex h-5 shrink-0 cursor-pointer items-center justify-center gap-1 rounded-full px-2 text-caption font-medium leading-none transition hover:opacity-90"
                  :class="TODO_STATUS_PILL[x.status]"
                  :title="t('todo.statusLabel')"
                  :aria-label="t('todo.statusLabel')"
                  aria-haspopup="menu"
                  :aria-expanded="rowMenuId === x.todoId && rowMenuKind === 'status'"
                  @click.stop="toggleRowMenu(x, $event, 'status')"
                >
                  {{ statusText(x.status) }}
                  <Icon name="chevron-down" class="h-3 w-3" />
                </button>
                <span
                  v-else
                  class="inline-flex h-5 shrink-0 items-center justify-center rounded-full px-2 text-caption font-medium leading-none"
                  :class="TODO_STATUS_PILL[x.status]"
                >
                  {{ statusText(x.status) }}
                </span>
              </template>
              <!-- 菜单不在这里：它 Teleport 到 body（被卡片 overflow-hidden 与滚动容器
                   两层裁过，见脚本里 `openRowMenu` 上方的注释）-->
            </div>
            <!-- 仅我可见的个人标记：给「关于我的、进行中的任务」做私人分类（还没做 / 做完了）。
                 不改共享状态/通知/待处理计数；锁图标 + 「仅我可见」文案 + 提示明确它是本地私记，
                 颜色走主题强调色而不是成功绿（避免误解为任务已完成/已交接）。 -->
            <button
              v-if="pendingShipActionOf(x) !== 'none'"
              type="button"
              data-todo-pending-ship
              class="tap-safe tap-safe-own coarse:h-11 inline-flex h-7 shrink-0 items-center gap-1 rounded-full px-2 text-caption transition"
              :class="pendingShipOf(x)
                ? 'bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]'
                : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]'"
              :aria-pressed="pendingShipOf(x)"
              :aria-label="pendingShipOf(x)
                ? t('todo.myProgress.onAria', { title: x.title })
                : t('todo.myProgress.offAria', { title: x.title })"
              :title="pendingShipOf(x)
                ? `${t('todo.myProgress.marked')} · ${t('todo.myProgress.onTitle')}`
                : `${t('todo.myProgress.off')} · ${t('todo.myProgress.offTitle')}`"
              @click.stop="togglePendingShipOf(x)"
            >
              <Icon name="lock" class="h-3 w-3 shrink-0" aria-hidden="true" />
              <span>{{ pendingShipOf(x) ? t("todo.myProgress.on") : t("todo.myProgress.markAction") }}</span>
            </button>
            <!-- 行内阶段主动作（取代单一「完成勾号」）：按阶段/权限显示 接手 / 提交验收 / 通过 / 处理决定 / 完成；
                 旧版任务显示「完成任务」。无权/终态/归档不渲染（不出现点了必失败的按钮）。 -->
            <button
              v-if="rowActionOf(x)"
              type="button"
              data-todo-row-action
              class="tap-safe tap-safe-own coarse:h-11 inline-flex h-7 shrink-0 items-center gap-1 rounded-full px-2 text-caption font-medium transition"
              :class="rowActionOf(x)!.tone === 'primary'
                ? 'bg-[var(--gosslan-primary)] text-[var(--gosslan-on-primary)] hover:opacity-90'
                : 'bg-[var(--gosslan-success-solid)] text-[var(--gosslan-on-primary)] hover:opacity-90'"
              :title="t(rowActionOf(x)!.labelKey)"
              :aria-label="`${t(rowActionOf(x)!.labelKey)}: ${x.title}`"
              @click.stop="runRowAction(x)"
            >
              <Icon :name="rowActionOf(x)!.icon as any" class="h-3.5 w-3.5" aria-hidden="true" />
              <span>{{ t(rowActionOf(x)!.labelKey) }}</span>
            </button>
            <!-- 「更多」次级菜单（用户 2026-11-05 #1/#2）：归档原先与 ✓完成 是行尾两枚
                 同尺寸同色的圆钮。完成后那一行落到「已完成」分组，同一坐标上换成归档 ——
                 触屏没有 hover，肌肉记忆的第二下就把它归档了。现在归档收进这个 ⋯ 菜单
                 （多一步才落地），触发器换成矮的 ⋯、不再是 28px 圆钮；「完成」仍是绿色
                 强调的 ✓，两者在图标、颜色、位置上都能分辨。
                 只在终态（完成 / 做不了）出现：非终态没有可归档的东西，后端也会拒绝 ——
                 不显示而不是"显示后点了没反应"（见 `canArchive` 的门控注释）。 -->
            <button
              v-if="canArchive(x)"
              type="button"
              data-todo-more
              class="tap-safe tap-safe-w flex h-7 w-5 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]"
              :title="t('todo.moreActions')"
              :aria-label="t('todo.moreActions')"
              aria-haspopup="menu"
              :aria-expanded="rowMenuId === x.todoId && rowMenuKind === 'more'"
              @click.stop="toggleRowMenu(x, $event, 'more')"
            >
              <Icon name="more-horizontal" class="h-4 w-4" />
            </button>
          </motion.div>
          </div>
          </Transition>
        </div>
      </template>
      </div>
    </OverlayScroll>
    </div>

    <!-- 两栏分隔条：拖拽改左列宽（用户 2026-11-11）。指针捕获保证拖出条外仍跟手；
         双击复位默认宽；聚焦后左右箭头微调（Shift 大步）、Home/End 到两端。仅两栏形态出现。
         竖线落在条中央，hover/拖动借主色，与左列原 border-r 同一条视觉分割。
         视觉线保持 1px，命中区只向右栏侧扩 16px（7 + 16 = 23px）：左侧是左栏 6px 滚动条，
         向左右对称扩会把它盖住。 -->
    <div
      v-if="twoPaneMode"
      data-pane-divider
      role="separator"
      aria-orientation="vertical"
      tabindex="0"
      :aria-valuenow="paneLeftPx"
      :aria-valuemin="PANE_MIN_LEFT"
      :aria-valuemax="paneMaxLeft"
      :aria-label="t('todo.paneResize')"
      :title="t('todo.paneResize')"
      class="group relative z-20 w-[7px] shrink-0 cursor-col-resize touch-none select-none outline-none before:absolute before:inset-y-0 before:left-0 before:-right-4 before:content-[''] focus-visible:bg-[var(--gosslan-primary-light)]"
      :class="paneDragging ? 'bg-[var(--gosslan-primary-light)]' : 'hover:bg-[var(--gosslan-hover)]'"
      @pointerdown="onPanePointerDown"
      @pointermove="onPanePointerMove"
      @pointerup="onPanePointerUp"
      @pointercancel="onPanePointerUp"
      @lostpointercapture="onPanePointerUp"
      @dblclick="resetPaneWidth"
      @keydown="onPaneKeydown"
    >
      <span
        class="absolute inset-y-0 left-1/2 w-px -translate-x-1/2 transition-colors"
        :class="paneDragging ? 'bg-[var(--gosslan-primary)]' : 'bg-[var(--gosslan-divider)] group-hover:bg-[var(--gosslan-primary)]'"
      ></span>
    </div>

    <!-- 右栏：详情常驻（仅两栏形态）。字段区/操作条与弹窗共用
         `TodoDetailFields` / `TodoDetailActions`，不复制第二套详情实现。 -->
    <div v-if="twoPaneMode" class="flex min-h-0 min-w-0 flex-1 flex-col">
      <template v-if="detailItem">
        <div class="flex shrink-0 items-center gap-2 border-b border-[var(--gosslan-divider)] px-[var(--gosslan-scroll-inset)] py-2.5">
          <span
            v-if="paneCode"
            class="shrink-0 font-mono text-caption tabular-nums text-[var(--gosslan-text-2)]"
            :title="codeTip(detailItem)"
          >{{ paneCode }}</span>
          <h3
            class="gosslan-selectable min-w-0 flex-1 truncate text-body font-medium text-[var(--gosslan-text)]"
            :title="detailItem.title"
            @dblclick="copyWithToast(detailItem.title)"
          >{{ detailItem.title }}</h3>
        </div>
        <OverlayScroll class="gosslan-scroll min-h-0 flex-1 px-[var(--gosslan-scroll-inset)] py-3">
          <TodoDetailFields
            :item="detailItem"
            :can-change-status="canChangeStatus(detailItem)"
            :can-edit-attributes="myMembership"
            :can-claim="canClaim(detailItem)"
            :tag-candidates="tagCandidates"
            :name-of="displayMemberName"
            :mention-names="mentionNames"
            :self-mention="selfMention"
            :history="detailHistory"
            :source-key="`task:${detailItem.todoId}`"
            :replies="detailReplies"
            :highlight-reply-ids="highlightReplyIds"
            :can-reply="canReplyDetail"
            :self-id="myId"
            :linked-from-todo="detailLinkedFrom"
            :linked-to-todos="detailLinkedTo"
            @status="(s: TodoStatus) => detailItem && setStatus(detailItem, s)"
            @priority="(p: TodoPriority) => detailItem && setPriority(detailItem, p)"
            @category="(c: TodoCategory, name?: string) => detailItem && setCategory(detailItem, c, name)"
            @icon="(i: TodoCustomIcon) => detailItem && setIcon(detailItem, i)"
            @related-on="(v: string) => detailItem && setRelatedOn(detailItem, v)"
            @tags="(tags: string[]) => detailItem && setTagsFor(detailItem, tags)"
            @claim="detailItem && claim(detailItem)"
            @reply="(text, parentReplyId, ack) => sendDetailReply(text, parentReplyId, ack)"
            @delete-reply="deleteDetailReply"
            @open-linked="openLinkedTodo"
            @create-linked="createLinkedFromDetail"
          />
        </OverlayScroll>
        <div class="shrink-0 border-t border-[var(--gosslan-divider)] px-[var(--gosslan-scroll-inset)] py-2.5">
          <TodoDetailActions
            :item="detailItem"
            :archived="detailArchived"
            :can-archive="canArchive(detailItem)"
            :can-restore="canReopen(detailItem)"
            :can-edit-structure="canEditStructure(detailItem)"
            :can-edit-assignees="canEditAssigneesOf(detailItem)"
            :can-delete="canDelete(detailItem)"
            :action-perms="actionPermsOf(detailItem)"
            :busy="actionBusy"
            @archive="detailItem && archiveTodo(detailItem)"
            @restore="detailItem && restoreTodo(detailItem)"
            @edit="detailItem && editFromDetail(detailItem)"
            @remove="detailItem && (pendingDelete = detailItem)"
            @action="requestDetailAction"
          />
        </div>
      </template>
      <StateBlock v-else kind="empty" :title="t('todo.paneEmpty')" />
    </div>
  </div>

  <!-- 任务详情：描述/图片 + 状态与编辑等全部操作（单栏形态；两栏时右栏常驻，不再弹窗） -->
  <TodoDetailDialog
    :open="!!detailItem && !twoPaneMode"
    :item="detailItem"
    :history="detailHistory"
    :archived="detailArchived"
    :can-change-status="detailItem ? canChangeStatus(detailItem) : false"
    :can-archive="detailItem ? canArchive(detailItem) : false"
    :can-restore="detailItem ? canReopen(detailItem) : false"
    :can-edit-structure="detailItem ? canEditStructure(detailItem) : false"
    :can-delete="detailItem ? canDelete(detailItem) : false"
    :can-edit-assignees="detailItem ? canEditAssigneesOf(detailItem) : false"
    :can-claim="detailItem ? canClaim(detailItem) : false"
    :action-perms="detailItem ? actionPermsOf(detailItem) : undefined"
    :busy="actionBusy"
    :can-edit-attributes="myMembership"
    :tag-candidates="tagCandidates"
    :name-of="displayMemberName"
    :mention-names="mentionNames"
    :self-mention="selfMention"
    :replies="detailReplies"
    :highlight-reply-ids="highlightReplyIds"
    :can-reply="canReplyDetail"
    :self-id="myId"
    :linked-from-todo="detailLinkedFrom"
    :linked-to-todos="detailLinkedTo"
    @close="closeDetail"
    @status="(s: TodoStatus) => detailItem && setStatus(detailItem, s)"
    @priority="(p: TodoPriority) => detailItem && setPriority(detailItem, p)"
    @category="(c: TodoCategory, name?: string) => detailItem && setCategory(detailItem, c, name)"
    @icon="(i: TodoCustomIcon) => detailItem && setIcon(detailItem, i)"
    @related-on="(v: string) => detailItem && setRelatedOn(detailItem, v)"
    @tags="(tags: string[]) => detailItem && setTagsFor(detailItem, tags)"
    @claim="detailItem && claim(detailItem)"
    @reply="(text, parentReplyId, ack) => sendDetailReply(text, parentReplyId, ack)"
    @delete-reply="deleteDetailReply"
    @open-linked="openLinkedTodo"
    @create-linked="createLinkedFromDetail"
    @archive="detailItem && archiveTodo(detailItem)"
    @restore="detailItem && restoreTodo(detailItem)"
    @edit="detailItem && editFromDetail(detailItem)"
    @remove="detailItem && (pendingDelete = detailItem)"
    @action="requestDetailAction"
  />

  <!-- 新建 / 编辑：表单弹窗（与「任务详情」同一套分区与字段样式）。
       放进弹窗而不是内联：① 列表不再被表单推来推去；② 表单打开时看板被遮罩挡住，
       不会再出现"新建任务时还能操作列表筛选"的错乱（用户 2026-09-17）。 -->
  <BaseModal
    :open="!!draft"
    :title="draft?.todoId ? t('todo.edit') : t('todo.create')"
    width="max-w-2xl"
    @close="closeDraft()"
  >
    <div v-if="draft" class="space-y-4">
      <!-- 标题 -->
      <div>
        <div class="mb-1.5 flex items-baseline justify-between gap-2">
          <span class="text-meta text-[var(--gosslan-text-2)]">{{ t("todo.titleLabel") }}</span>
          <CharCounter :text="draft.title" :max="MAX_TODO_TITLE_CHARS" />
        </div>
        <input
          v-model="draft.title"
          :maxlength="MAX_TODO_TITLE_CHARS"
          :disabled="!draftCanEditTitle"
          class="gosslan-field h-10 w-full px-3 py-1.5 text-body outline-none disabled:opacity-60"
          :placeholder="t('todo.titlePlaceholder')"
          :aria-label="t('todo.titleLabel')"
          @keydown.enter="ime.enter(saveDraft, $event)"
          @compositionstart="ime.onStart"
          @compositionend="ime.onEnd"
        />
      </div>

      <!-- 指派（**权限依据**，至少一人） -->
      <div>
        <div class="mb-1.5 text-meta text-[var(--gosslan-text-2)]">{{ t("todo.pickMembers") }}</div>
        <div class="flex flex-wrap gap-1.5">
          <button
            v-for="id in assignableMembers"
            :key="id"
            type="button"
            class="flex items-center gap-1.5 rounded-[var(--gosslan-radius-md)] border px-2 py-1 text-meta transition"
            :class="
              draft.assignees.includes(id)
                ? 'border-[var(--gosslan-primary)] text-[var(--gosslan-accent-ink)]'
                : 'border-[var(--gosslan-border)] text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'
            "
            :aria-pressed="draft.assignees.includes(id)"
            :aria-disabled="draftAssigneeLocked"
            :title="draftAssigneeLocked ? t('todo.botAssigneeLocked') : undefined"
            @click="toggleAssignee(id)"
          >
            <Icon name="check" v-if="draft.assignees.includes(id)" class="h-3.5 w-3.5" />
            {{ displayMemberName(id) }}
            <span v-if="id.startsWith('bot:')" class="text-caption text-[var(--gosslan-text-2)]">
              · {{ t("todo.botAssigneeTag") }}
            </span>
          </button>
        </div>
        <p
          v-if="draftHistoricalAssignees.length > 0"
          class="mt-1 text-caption text-[var(--gosslan-text-2)]"
        >
          {{ t("todo.assigneesLeftHint", { n: draftHistoricalAssignees.length }) }}
        </p>
      </div>

      <!-- 责任模型（ADR-0026）：主负责人 / 验收人 / 截止日期。
           只对真人任务开放；机器人任务（指派人含 bot:）与旧版任务不显示这些字段。
           单行菜单选人（与状态/优先级同形）；不再铺两墙成员胶囊。 -->
      <div v-if="draftV2" class="space-y-2.5">
        <TodoPickField
          :label="t('todo.formOwnerLabel')"
          :model-value="ownerPickValue"
          :current="ownerPickCurrent"
          current-class="bg-[var(--gosslan-hover)] text-[var(--gosslan-text)]"
          :options="ownerPickOptions"
          :disabled="draftRoleLocked"
          @update:model-value="setDraftOwner"
        />
        <TodoPickField
          :label="t('todo.formReviewerLabel')"
          :model-value="draft.reviewerId"
          :current="reviewerPickCurrent"
          current-class="bg-[var(--gosslan-hover)] text-[var(--gosslan-text)]"
          :options="reviewerPickOptions"
          :disabled="draftReviewerLocked"
          @update:model-value="setDraftReviewer"
        />
        <TodoAttrDateField
          v-model="draft.dueAt"
          :label="t('todo.formDueLabel')"
          :hint="t('todo.formDueHint')"
          :disabled="draftDueLocked"
        />
        <p v-if="draftRoleLocked" class="text-caption text-[var(--gosslan-text-2)]">
          {{ t(draftRoleLockedHintKey) }}
        </p>
        <p v-else-if="draftReviewerLocked" class="text-caption text-[var(--gosslan-text-2)]">
          {{ t("todo.reviewerLockedActive") }}
        </p>
        <p v-else-if="draftDueLocked" class="text-caption text-[var(--gosslan-text-2)]">
          {{ t(draftDueLockedHintKey) }}
        </p>
      </div>
      <p
        v-else-if="!draftIsV2 && draftAssigneeLocked"
        class="text-caption text-[var(--gosslan-text-2)]"
      >
        {{ t("todo.botEditHint") }}
      </p>
      <p v-else-if="draft.todoId && !draftIsV2" class="text-caption text-[var(--gosslan-text-2)]">
        {{ t("todo.legacyEditHint") }}
      </p>

      <!-- 关联时间（可选）：与详情弹窗**同一格控件**（`TodoAttrDateField`，自绘日历面板，
           宽度/圆角/阴影与标签下拉一致）。v-model 拿到 `YYYY-MM-DD`，清空时是空串 ⇒ 后端按"明确清空"处理。 -->
      <TodoAttrDateField
        v-model="draft.relatedOn"
        :label="t('todo.relatedOnLabel')"
        :hint="t('todo.relatedOnHint')"
      />

      <!-- 状态：仅**旧版任务编辑**时出现。v2 的阶段由负责人/验收人/动作事件派生，
           终态只能走动作按钮（绕过验收/关闭原因的口子在这里焊死）；旧版任务保留五态编辑。 -->
      <div v-if="draft.todoId && !draftIsV2">
        <div class="mb-1.5 text-meta text-[var(--gosslan-text-2)]">{{ t("todo.statusLabel") }}</div>
        <div class="flex gap-1 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-bg)] p-0.5">
          <button
            v-for="s in TODO_SELECTABLE_STATUSES"
            :key="s"
            type="button"
            class="tap-safe flex-1 whitespace-nowrap rounded-[var(--gosslan-radius-sm)] py-1.5 text-meta transition"
            :class="
              draft.status === s
                ? 'bg-[var(--gosslan-panel)] font-medium text-[var(--gosslan-text)] shadow-[var(--gosslan-shadow-control)]'
                : 'text-[var(--gosslan-text-2)] hover:text-[var(--gosslan-text)]'
            "
            :aria-pressed="draft.status === s"
            @click="draft.status = s"
          >
            <span :class="draft.status === s ? TODO_STATUS_CLASS[s] : ''">{{ statusText(s) }}</span>
          </button>
        </div>
      </div>

      <!-- 优先级 + 类型：优先级与状态仍共用 `TodoPickField`；类型换成与详情弹窗
           同一个 `TodoAttrTypeField`（关联时间/标签也在这一套壳里，同高同圆角同面板）。
           「自定义…」的名字输入已经收进面板，不再在字段下方另起一行。 -->
      <TodoPickField
        :label="t('todo.priorityLabel')"
        :model-value="draft.priority"
        :current="draftPriorityLabel"
        :current-class="TODO_PRIORITY_PILL[draft.priority]"
        :options="draftPriorityOptions"
        @update:model-value="(v: string) => setDraftPriority(v as TodoPriority)"
      />
      <div>
        <TodoAttrTypeField
          :label="t('todo.categoryLabel')"
          :hint="t('todo.categoryHint')"
          :model-value="draft.category"
          :current="draftCategoryLabel"
          :current-class="TODO_CATEGORY_PILL[draft.category]"
          :options="draftCategoryOptions"
          :custom-value="draft.customCategory"
          @update:model-value="(v: string, name?: string) => setDraftCategory(v as TodoCategory, name)"
        />
        <!-- 图标那一格与名字同一档展开（用户 2026-10-14 同一条需求的两半）。
             与详情弹窗共用 `TodoIconPicker`：两份编辑器不许各写一排按钮。 -->
        <div v-if="draft.category === 'custom'" class="mt-2 pl-1">
          <TodoIconPicker v-model="draft.customIcon" :aria-label="t('todo.pickIcon')" />
        </div>
      </div>

      <!-- 任务标签：自定义输入 + 历史候选复用，与类型/关联时间同一套属性控件。 -->
      <TodoAttrTagsField
        v-model="draft.tags"
        :label="t('todo.tagsLabel')"
        :hint="t('todo.tagsHintInline')"
        :candidates="tagCandidates"
      />

      <!-- 描述 -->
      <div>
        <div class="mb-1.5 flex items-baseline justify-between gap-2">
          <span class="text-meta text-[var(--gosslan-text-2)]">{{ t("todo.descriptionLabel") }}</span>
          <CharCounter :text="draft.description" :max="MAX_TODO_DESC_CHARS" />
        </div>
        <textarea
          ref="draftDescEl"
          v-model="draft.description"
          :maxlength="MAX_TODO_DESC_CHARS"
          rows="6"
          class="gosslan-field min-h-[8.5rem] w-full resize-none px-3 py-2 text-body outline-none"
          :placeholder="t('todo.descriptionPlaceholder')"
          :aria-label="t('todo.descriptionLabel')"
          aria-keyshortcuts="Meta+Enter Control+Enter"
          @keydown.meta.enter.prevent="ime.enter(saveDraft, $event)"
          @keydown.ctrl.enter.prevent="ime.enter(saveDraft, $event)"
          @compositionstart="ime.onStart"
          @compositionend="ime.onEnd"
        ></textarea>
      </div>

      <!-- 图片（用户 2026-09-29 定的交互）：桌面端**点击只负责"点亮/聚焦"，然后 ⌘V/Ctrl+V 粘贴，
           或把图片拖进来**——点击不再弹文件选择器；Android 没有剪贴板图片 ⇒ 点击仍是选图。
           虚线框 = 可拖入的目标（拖拽悬停时高亮）；点亮态只换描边色，不加尺寸（避免聚焦那一下文字跳位）。 -->
      <div>
        <div class="mb-1.5 flex items-center justify-between">
          <span class="text-meta text-[var(--gosslan-text-2)]">{{ t("todo.imagesLabel") }}</span>
          <button
            type="button"
            class="tap-safe flex items-center gap-1 rounded-[var(--gosslan-radius-sm)] px-1.5 py-0.5 text-caption text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]"
            @click="onAddImageButton"
          >
            <Icon name="image-plus" class="h-3.5 w-3.5" />
            {{ t("todo.addImage") }}
          </button>
        </div>
        <!-- 高亮（imageDragOver）与 drop 都由 webview 级的 `onDragDropEvent` 驱动
             （见脚本里的 subscribeImageDrop）：Tauri 开着 dragDropEnabled 时 HTML5 拖放事件
             会被拦掉，所以这里不写 @drop 之类的 HTML5 拖放属性。 -->
        <div
          ref="dropZoneRef"
          tabindex="-1"
          data-todo-image-zone
          class="rounded-[var(--gosslan-radius-md)] border transition focus:outline-none"
          :class="isAndroid
            ? 'border-[var(--gosslan-border)]'
            : imageDragOver || pasteArmed
              ? 'border-dashed border-[var(--gosslan-primary)] bg-[var(--gosslan-hover)]'
              : 'border-dashed border-[var(--gosslan-border)]'"
          @focus="pasteArmed = true"
          @blur="onImageZoneBlur"
        >
          <button
            v-if="draft.images.length === 0"
            type="button"
            class="w-full cursor-pointer rounded-[var(--gosslan-radius-md)] px-3 py-6 text-center text-caption leading-relaxed text-[var(--gosslan-text-2)] transition hover:text-[var(--gosslan-text)]"
            @click="armImageZone"
          >
            {{ imageHintText }}
          </button>
          <div v-else class="flex flex-wrap gap-1.5 p-2">
            <div v-for="(img, i) in draft.images" :key="img.sha256" class="group relative">
              <TodoImageThumb :image="img" clickable @open="openDraftImage(i)" />
              <button
                type="button"
                class="tap-safe absolute -right-1.5 -top-1.5 flex h-4 w-4 items-center justify-center rounded-full bg-[var(--gosslan-danger)] text-white opacity-90 transition hover:opacity-100"
                :aria-label="t('common.delete')"
                @click="removeImage(i)"
              >
                <Icon name="x" class="h-3 w-3" />
              </button>
            </div>
          </div>
        </div>
      </div>

      <!-- 操作 -->
      <div class="flex items-center justify-between gap-2 border-t border-[var(--gosslan-divider)] pt-3">
        <span class="text-caption text-[var(--gosslan-text-2)]">{{ t("todo.draftEnterHint") }}</span>
        <div class="flex items-center gap-2">
          <SecondaryBtn @click="closeDraft()">
            {{ t("common.cancel") }}
          </SecondaryBtn>
          <PrimaryBtn size="default" class="disabled:opacity-50" :disabled="saving" @click="saveDraft">
            {{ t("todo.save") }}
          </PrimaryBtn>
        </div>
      </div>
    </div>
  </BaseModal>

  <!-- 删除二次确认：会广播给全群、不可撤销。渲染在详情之后 ⇒ 叠在它上面。 -->
  <BaseModal
    :open="!!pendingDelete"
    :title="t('todo.remove')"
    @close="pendingDelete = null"
  >
    <p v-if="pendingDelete" class="text-body leading-relaxed text-[var(--gosslan-text)]">
      {{ t("todo.removeConfirm", { title: pendingDelete.title }) }}
    </p>
    <template #footer>
      <div v-if="pendingDelete" class="flex justify-end gap-2">
        <SecondaryBtn @click="pendingDelete = null">
          {{ t("common.cancel") }}
        </SecondaryBtn>
        <DangerBtn @click="confirmDelete">
          {{ t("common.delete") }}
        </DangerBtn>
      </div>
    </template>
    </BaseModal>

  <!-- 责任模型动作的原因输入（阻塞 / 退回 / 关闭必须写清原因，ADR-0026 §5）。
       与删除确认同一层：渲染在详情之后 ⇒ 叠在它上面。 -->
  <BaseModal
    :open="!!actionPrompt"
    :title="t(actionPromptTitleKey)"
    width="max-w-md"
    @close="closeActionPrompt"
  >
    <div v-if="actionPrompt" class="space-y-3">
      <p class="truncate text-body text-[var(--gosslan-text)]" :title="actionPrompt.todo.title">
        {{ actionPrompt.todo.title }}
      </p>
      <p class="text-meta leading-relaxed text-[var(--gosslan-text-2)]">
        {{ t(actionPromptHintKey) }}
      </p>
      <TodoPickField
        v-if="actionPrompt.action === 'decide'"
        :label="t('todo.action.decideOwnerLabel')"
        :model-value="actionPrompt.ownerId"
        :current="promptOwnerCurrent"
        current-class="bg-[var(--gosslan-hover)] text-[var(--gosslan-text)]"
        :options="promptOwnerOptions"
        @update:model-value="(v: string) => actionPrompt && (actionPrompt.ownerId = v)"
      />
      <TodoAttrDateField
        v-if="actionPrompt.action === 'change_due' || actionPrompt.action === 'decide'"
        v-model="actionPrompt.dueAt"
        :label="t('todo.formDueLabel')"
        :hint="t('todo.formDueHint')"
      />
      <div>
        <div class="mb-1.5 flex items-center gap-1.5 text-meta text-[var(--gosslan-text-2)]">
          <span>{{ t(actionReasonLabelKey) }}</span>
          <span
            v-if="actionReasonRequired"
            class="text-caption text-[var(--gosslan-danger-ink)]"
          >{{ t("todo.actionRequired") }}</span>
        </div>
        <textarea
          ref="actionNoteEl"
          v-model="actionPrompt.note"
          rows="3"
          :maxlength="MAX_TODO_NOTE_CHARS"
          :aria-label="t(actionReasonLabelKey)"
          :aria-required="actionReasonRequired"
          aria-keyshortcuts="Meta+Enter Control+Enter"
          :disabled="actionBusy"
          class="gosslan-field w-full resize-none px-3 py-2 text-body outline-none"
          :placeholder="t(actionReasonPlaceholderKey)"
          @keydown.meta.enter.prevent="ime.enter(confirmActionPrompt, $event)"
          @keydown.ctrl.enter.prevent="ime.enter(confirmActionPrompt, $event)"
          @compositionstart="ime.onStart"
          @compositionend="ime.onEnd"
        ></textarea>
        <div class="mt-1 flex justify-end">
          <CharCounter :text="actionPrompt.note" :max="MAX_TODO_NOTE_CHARS" />
        </div>
      </div>
    </div>
    <template #footer>
      <div v-if="actionPrompt" class="flex justify-end gap-2">
        <SecondaryBtn :disabled="actionBusy" @click="closeActionPrompt">
          {{ t("common.cancel") }}
        </SecondaryBtn>
        <PrimaryBtn
          :disabled="
            actionBusy ||
            (actionReasonRequired && !actionPrompt.note.trim()) ||
            (actionPrompt.action === 'change_due' &&
              actionPrompt.dueAt === (actionPrompt.todo.dueAt ?? ''))
          "
          :title="t('common.submitShortcut')"
          @click="confirmActionPrompt"
        >
          {{ t(actionConfirmKey) }}
        </PrimaryBtn>
      </div>
    </template>
  </BaseModal>

  <!-- 行内状态菜单：虚拟锚点由入口右缘/下缘给出，Reka 负责 Portal、翻转与点外部。
       挂在行里时它被两层东西裁掉 —— 列表卡片的 `overflow-hidden`（画圆角用）与外面那层
       `overflow-y-auto`（用户 2026-09-24：「换状态下拉被遮挡」）。z-[70] 与「已读成员」
       弹层同档：压在弹窗之上、大图预览（z-[80]）之下。 -->
  <DropdownMenuRoot
    v-if="rowMenuTodo && rowMenuPos"
    :open="true"
    :modal="false"
    @update:open="(open) => { if (!open) closeRowMenu(); }"
  >
    <DropdownMenuPortal>
      <DropdownMenuContent
        :reference="rowMenuAnchor"
        side="bottom"
        align="end"
        :side-offset="4"
        :collision-padding="POPOVER_EDGE"
        class="gosslan-menu surface-float z-[70]"
        :style="{ width: `${rowMenuPos.width}px` }"
      >
        <template v-if="rowMenuKind === 'status'">
          <DropdownMenuItem
            v-for="s in TODO_SELECTABLE_STATUSES"
            :key="s"
            class="gosslan-menu-item"
            :class="s === rowMenuTodo.status ? 'font-medium text-[var(--gosslan-accent-ink)]' : ''"
            :disabled="s === rowMenuTodo.status"
            :aria-current="s === rowMenuTodo.status ? 'true' : undefined"
            @select="rowMenuTodo && setStatus(rowMenuTodo, s)"
          >
            {{ statusText(s) }}
          </DropdownMenuItem>
        </template>
        <!-- 归档是这一份菜单里的**唯一**动作（用户 2026-11-05）：入口由 `canArchive` 在渲染层
             门控，所以进到这里就一定可点；`data-todo-archive-item` 是探针的唯一钩子。 -->
        <DropdownMenuItem
          v-else
          data-todo-archive-item
          class="gosslan-menu-item flex items-center gap-1.5"
          @select="rowMenuTodo && archiveTodo(rowMenuTodo)"
        >
          <Icon name="archive" class="h-3.5 w-3.5 shrink-0" />
          {{ t("todo.archive") }}
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenuPortal>
  </DropdownMenuRoot>
</template>
