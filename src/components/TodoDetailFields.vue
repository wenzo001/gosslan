<script setup lang="ts">
/**
 * 任务详情的**字段区**（描述 / 图片 / 属性 / 操作记录）。
 *
 * 详情现在有两个宿主（用户 2026-11-08：群任务窗口改「左列表 + 右详情常驻」）：
 * 应用内仍是 `TodoDetailDialog` 弹窗，独立窗口是 `GroupTasksBoard` 右栏。
 * 两个宿主共用这一份字段渲染 ⇒ 属性顺序、权限门控、@ 渲染都只有一处，
 * 不会出现「窗口里改了、弹窗里没改」的第二份实现。
 *
 * 纯展示 + 意图上抛：真正的改状态/归档/编辑/删除都在 `GroupTasksBoard`。
 */
import Icon from "@/components/ui/Icon.vue";
import ConfirmDialog from "@/components/ui/ConfirmDialog.vue";
import ClampedText from "@/components/ui/ClampedText.vue";
import CharCounter from "@/components/ui/CharCounter.vue";
import { computed, ref, watch } from "vue";
import { useImagePreviewStore } from "@/stores/useImagePreview";
import MentionText from "@/components/message/MentionText.vue";
import TodoImageThumb from "@/components/TodoImageThumb.vue";
import TodoPickField from "@/components/TodoPickField.vue";
import TodoIconPicker from "@/components/TodoIconPicker.vue";
import TodoAttrDateField from "@/components/TodoAttrDateField.vue";
import TodoAttrTypeField from "@/components/TodoAttrTypeField.vue";
import TodoAttrTagsField from "@/components/TodoAttrTagsField.vue";
import {
  TODO_CATEGORIES,
  TODO_CATEGORY_LABEL_KEY,
  TODO_CATEGORY_PILL,
  TODO_PRIORITIES,
  TODO_PRIORITY_LABEL_KEY,
  TODO_PRIORITY_PILL,
  TODO_SELECTABLE_STATUSES,
  TODO_STATUS_LABEL_KEY,
  TODO_STATUS_PILL,
  TODO_CUSTOM_ICON_DEFAULT,
  TODO_EVENT_LABEL_KEY,
  MAX_TODO_REPLY_CHARS,
  type TodoCategory,
  type TodoCustomIcon,
  type TodoEventType,
  type TodoHistoryChange,
  type TodoHistoryEntry,
  type TodoItem,
  type TodoPriority,
  type TodoReply,
  type TodoStatus,
} from "@/utils/todos";
import type { TodoTagCandidate } from "@/api";
import { fmtTodoTime } from "@/utils/time";
import {
  localToday,
  TODO_STAGE_LABEL_KEY,
  TODO_STAGE_PILL,
  todoIsOverdue,
  todoStage,
} from "@/utils/todoStage";
import { t } from "@/i18n";
import { useImeEnterGuard } from "@/composables/useImeEnterGuard";
import { useAutoGrowTextarea } from "@/composables/useAutoGrowTextarea";
import { useCopyToast } from "@/composables/useCopyToast";
import { useAppStore } from "@/stores/useAppStore";

const props = defineProps<{
  item: TodoItem;
  canChangeStatus: boolean;
  canEditAttributes: boolean;
  canClaim: boolean;
  tagCandidates?: TodoTagCandidate[];
  nameOf: (id: string) => string;
  mentionNames?: string[];
  selfMention?: { name: string; label: string } | null;
  history?: TodoHistoryEntry[];
  /**
   * 这份相册属于哪条任务（`task:<todoId>`）。由宿主给：应用内弹窗要按来源收掉预览，
   * 右栏点击切换任务时也要按同一个 key 收，两处必须同一个来源口径。
   */
  sourceKey: string | null;
  /** 本任务的回复（平铺、旧→新，用户 2026-11-13）；由宿主从 groupTodoRows 折叠注入。 */
  replies?: TodoReply[];
  /**
   * 本次打开时"上次没看过"的那几条回复 id（用户 2026-11-20：点开之后回复要稍微明显一点）。
   * 只影响观感：宿主在打开详情的那一刻按已读游标算一次，随后清空，不参与任何判定。
   */
  highlightReplyIds?: string[];
  /** 能否回复（任意群成员）；由宿主按成员资格判定。 */
  canReply?: boolean;
  /** 本机 device_id（标记"我"的回复）。 */
  selfId?: string;
  /** 关联来源任务（linked_from 指向的那条）；null = 无关联。 */
  linkedFromTodo?: TodoItem | null;
  /** 以本任务为来源新建的任务（被关联任务）。 */
  linkedToTodos?: TodoItem[];
}>();
const app = useAppStore();

const emit = defineEmits<{
  (e: "status", status: TodoStatus): void;
  (e: "priority", priority: TodoPriority): void;
  (e: "relatedOn", value: string): void;
  (e: "tags", tags: string[]): void;
  (e: "category", category: TodoCategory, customName?: string): void;
  (e: "icon", icon: TodoCustomIcon): void;
  (e: "claim"): void;
  /** 发一条回复；parentReplyId 给了 = 回复某条回复（平铺引用，不嵌套）。
   *  ack 由宿主在发送落定后回调：true=成功（此时才清草稿），false=失败（草稿保留，bug #6）。 */
  (e: "reply", text: string, parentReplyId: string | undefined, ack: (ok: boolean) => void): void;
  /** 删除自己的某条回复（仅作者本人可见入口，后端同样校验作者）。 */
  (e: "delete-reply", replyId: string): void;
  /** 跳到某条关联任务（来源或被关联）。 */
  (e: "open-linked", todoId: string): void;
  /** 基于本任务新建一条关联任务。 */
  (e: "create-linked"): void;
}>();

/** 详情里“指派”只列非主负责人：负责人已在顶部摘要，重复列一遍只是噪声（同活动行口径）。 */
const detailAssignees = computed(() => {
  const all = props.item.assignees ?? [];
  return props.item.model === "v2" && props.item.ownerId
    ? all.filter((id) => id !== props.item.ownerId)
    : all;
});
const assignees = computed(() =>
  detailAssignees.value.map((id) => props.nameOf(id)).join(t("common.sep.list")),
);

function statusText(s: TodoStatus): string {
  return t(TODO_STATUS_LABEL_KEY[s]);
}

/**
 * 三格（状态 / 优先级 / 类型）的候选表。
 *
 * 文案走 i18n ⇒ 必须是 computed：写成模块级常量的话，用户在设置里切语言之后
 * 菜单里还是旧文案（这类"只有切换后才露出来"的破绽最难被查）。
 */
const statusOptions = computed(() =>
  TODO_SELECTABLE_STATUSES.map((s) => ({ value: s, label: statusText(s) })),
);
const priorityOptions = computed(() =>
  TODO_PRIORITIES.map((p) => ({ value: p, label: t(TODO_PRIORITY_LABEL_KEY[p]) })),
);
const categoryOptions = computed(() =>
  TODO_CATEGORIES.map((c) => ({ value: c, label: t(TODO_CATEGORY_LABEL_KEY[c]) })),
);

/**
 * 类型胶囊当前文案：custom 档显示用户输入的名字，其余档走 i18n。
 * 自定义名的输入缓冲已经收进 `TodoAttrTypeField` 的面板里（同一块弹出面板），
 * 这里不再持有一份 draft —— 两处各存一份就会出现"面板里改了、胶囊上还是旧名"。
 */
const categoryCurrent = computed(() => {
  const x = props.item;
  if (x.category === "custom") {
    return x.customCategory || t(TODO_CATEGORY_LABEL_KEY.custom);
  }
  return t(TODO_CATEGORY_LABEL_KEY[x.category]);
});

/**
 * 属性区（关联时间 / 类型 / 标签）默认**收起成一行摘要**（用户 2026-11-20：
 * 「关联时间类型和标签太占据高度，最关心的是标题、描述、回复、图片」）。
 *
 * 摘要不是"藏起来"：当前值全部摆在这一行里（不展开也能扫一眼），
 * 展开才出现三个编辑器。空值显式写「未设置」而不是留白 —— 留白会被读成"还没加载"。
 */
const attrsOpen = ref(false);
const attrsSummary = computed(() => {
  // ⚠️ 每个 `t("…")` 各自一行：i18n 的死文案扫描器按"引号成对"抠字面量，
  // 同一行里若先出现 `join(" ")` 这种单字符字面量（它低于扫描器的 2 字符下限），
  // 收尾引号会与 key 的开引号配成一对，把在用的 key 误判成死文案（2026-11-20 实测红过）。
  const tagsText = props.item.tags.length
    ? props.item.tags.map((x) => `#${x}`).join(" ")
    : t("todo.attrNoTags");
  const dateText = props.item.relatedOn || t("todo.attrUnset");
  // 截止日期不在这里重复：它是顶部责任摘要的一部分，只出现一次。
  return [categoryCurrent.value, dateText, tagsText].filter(Boolean).join(" · ");
});

// ---------------- 操作记录（纯展示；diff 在 utils/todos.ts 的 buildTodoHistory） ----------------
const historyEntries = computed<TodoHistoryEntry[]>(() => props.history ?? []);
/** 一条改动的人类文案（i18n 现算，切语言后弹窗里直接跟着变）。 */
function changeText(c: TodoHistoryChange): string {
  const nameOf = props.nameOf;
  const statusName = (s?: string) => (s ? t(TODO_STATUS_LABEL_KEY[s as TodoStatus] ?? `?${s}`) : "");
  const priorityName = (s?: string) =>
    s ? t(TODO_PRIORITY_LABEL_KEY[s as TodoPriority] ?? `?${s}`) : "";
  const categoryName = (s: string | undefined, custom: string | undefined): string => {
    if (!s) return "";
    if (s === "custom") return custom || t(TODO_CATEGORY_LABEL_KEY.custom);
    return t(TODO_CATEGORY_LABEL_KEY[s as TodoCategory] ?? `?${s}`);
  };
  switch (c.kind) {
    case "created": return t("todo.history.created");
    case "title": return t("todo.history.changeTitle");
    case "description": return t("todo.history.description");
    case "status":
      return t("todo.history.status", { from: statusName(c.from), to: statusName(c.to) });
    case "priority":
      return t("todo.history.priority", { from: priorityName(c.from), to: priorityName(c.to) });
    case "category":
      return t("todo.history.category", {
        from: categoryName(c.from, c.fromCustom),
        to: categoryName(c.to, c.toCustom),
      });
    case "assignees_add":
      return t("todo.history.assigneesAdd", {
        names: (c.ids ?? []).map(nameOf).join(t("common.sep.list")),
      });
    case "assignees_remove":
      return t("todo.history.assigneesRemove", {
        names: (c.ids ?? []).map(nameOf).join(t("common.sep.list")),
      });
    case "owner":
      return t("todo.history.owner", {
        from: c.from ? nameOf(c.from) : t("todo.ownerUnset"),
        to: c.to ? nameOf(c.to) : t("todo.ownerUnset"),
      });
    case "reviewers_add":
      return t("todo.history.reviewersAdd", {
        names: (c.ids ?? []).map(nameOf).join(t("common.sep.list")),
      });
    case "reviewers_remove":
      return t("todo.history.reviewersRemove", {
        names: (c.ids ?? []).map(nameOf).join(t("common.sep.list")),
      });
    case "due":
      return t("todo.history.due", {
        from: c.from || t("todo.dueUnset"),
        to: c.to || t("todo.dueUnset"),
      });
    case "event": {
      const label = c.to
        ? t(TODO_EVENT_LABEL_KEY[c.to as TodoEventType] ?? `?${c.to}`)
        : "";
      return c.note
        ? t("todo.history.eventWithNote", { event: label, note: c.note })
        : label;
    }
    case "archived": return t("todo.history.archived");
    case "restored": return t("todo.history.restored");
    case "deleted": return t("todo.history.deleted");
    default: return "";
  }
}
/** 操作记录一行的纯文本（供折叠组件判断是否超过 3 行）。 */
function historyLine(entry: TodoHistoryEntry): string {
  return entry.changes.map((c) => changeText(c)).join(" · ");
}

/**
 * 图片点开大图（用户 2026-09-21：「任务详情里图片不能点击预览」）。
 *
 * 渲染用的是**全局那一份**预览实例（用户 2026-09-24 #40：看图是一个公共能力，
 * 不再是每个面板各挂一个 `ImageLightbox`），本组件只给数组 + 宿主给的来源标记。
 * 相册条目按 **cid** 而不是 `msg_id` 解析 —— 待办描述图片的载荷里只有 sha256（= content store cid）。
 */
const gallery = computed(() => props.item.images.map((im) => ({ cid: im.sha256, name: im.name })));
const preview = useImagePreviewStore();
function openAt(i: number) {
  preview.openGallery(gallery.value, i, props.sourceKey);
}

// ---------------- 任务回复（用户 2026-11-13） ----------------
// 平铺楼层（旧→新），parentReplyId 只画一层"A 回复 B"引用，不嵌套渲染（用户明确不要无限递归）。
const replyDraft = ref("");
const replyEl = ref<HTMLTextAreaElement | null>(null);
useAutoGrowTextarea(replyEl, () => replyDraft.value, { minRows: 2, maxRows: 6 });
// 回车发送必须让路给输入法（与任务描述编辑器同一个守卫，判据 53）。
const ime = useImeEnterGuard();
// 双击描述整段复制（与详情标题同口径，见 useCopyToast）。
const copyWithToast = useCopyToast();
/** 正在回复的那条回复的 reply_id；null = 直接回复任务。 */
const replyTarget = ref<string | null>(null);
/** 在途回复：ack 回来前不许第二次提交（双击 / 回车重入只放行一次）。 */
const replySending = ref(false);
let replyRequestSeq = 0;
// 切任务必须重置草稿、回复目标与在途态（bug #6）：右栏/弹窗复用同一个组件实例，
// 不重置的话，A 任务写了一半的回复会带进 B 任务，目标还可能指向 B 里不存在的回复；
// 旧任务的 ack 返回也不能再清掉新任务的在途/草稿状态。
watch(
  () => props.item.todoId,
  () => {
    replyRequestSeq += 1;
    replyDraft.value = "";
    replyTarget.value = null;
    replySending.value = false;
  },
);
const repliesList = computed(() => props.replies ?? []);

/**
 * 本次打开时"上次没看过"的回复（用户 2026-11-20：点开之后那几条要稍微明显一点）。
 *
 * 只给浅底，不做红点/闪烁 —— 这是"我看到有新内容了"的提示，不是错误。
 * 用 `--gosslan-primary-light` 而不是软色：两种外观下它都与所在面板拉开一档，
 * 且不会和"失败/警告"的语义色混淆。
 */
const newReplyIds = computed(() => new Set(props.highlightReplyIds ?? []));
function isNewReply(replyId: string): boolean {
  return newReplyIds.value.has(replyId);
}
function replyAuthor(id: string): string {
  return props.nameOf(id);
}
/** 某条回复的父回复作者名（用于"A 回复 B"）；无父或父已不在列表 ⇒ 空串。 */
function parentAuthorOf(r: TodoReply): string {
  if (!r.parentReplyId) return "";
  const parent = repliesList.value.find((x) => x.replyId === r.parentReplyId);
  return parent ? props.nameOf(parent.author) : "";
}
const replyTargetAuthor = computed(() => {
  if (!replyTarget.value) return "";
  const parent = repliesList.value.find((x) => x.replyId === replyTarget.value);
  return parent ? props.nameOf(parent.author) : "";
});
function startReplyTo(replyId: string) {
  replyTarget.value = replyId;
}
function cancelReplyTo() {
  replyTarget.value = null;
}
/** 只有自己的回复才显示删除入口（与后端「仅作者可删」同一条判据）。 */
function isOwnReply(r: TodoReply): boolean {
  return !!props.selfId && r.author === props.selfId;
}
const pendingDeleteReply = ref<TodoReply | null>(null);
function confirmDeleteReply() {
  const r = pendingDeleteReply.value;
  pendingDeleteReply.value = null;
  if (r && repliesList.value.some((x) => x.replyId === r.replyId)) {
    emit("delete-reply", r.replyId);
  }
}
// 被回复的那条回复消失（自己删掉或被对端剔除）后，回复目标必须跟着收掉，
// 否则草稿会继续挂在一条不存在的回复上。
watch(repliesList, (list) => {
  if (replyTarget.value && !list.some((x) => x.replyId === replyTarget.value)) {
    replyTarget.value = null;
  }
  if (pendingDeleteReply.value && !list.some((x) => x.replyId === pendingDeleteReply.value!.replyId)) {
    pendingDeleteReply.value = null;
  }
});
function submitReply() {
  if (replySending.value) return;
  const raw = replyDraft.value;
  const text = raw.trim();
  if (!text) return;
  const target = replyTarget.value;
  const todoId = props.item.todoId;
  const requestId = ++replyRequestSeq;
  replySending.value = true;
  // 发送成功才清草稿（bug #6）：旧的"emit 后立刻清"会在失败时丢稿。
  // ack(false) 草稿原样保留；期间切了任务或用户继续输入，也不动当前草稿。
  emit("reply", text, target ?? undefined, (ok) => {
    if (requestId !== replyRequestSeq) return;
    replySending.value = false;
    if (ok && props.item.todoId === todoId && replyDraft.value === raw) {
      replyDraft.value = "";
      replyTarget.value = null;
    }
  });
}
</script>

<template>
  <div class="space-y-4">
    <!-- 责任摘要（ADR-0026）：当前阶段、主负责人、验收人、截止日与“为什么卡住/被退回”
         全部收进顶部这一块。此前它们散在下方元信息里，用户要滚过优先级/属性/状态才看到
         当前该谁做什么 —— 信息在，但不在第一眼。旧版任务不显示这一块。 -->
    <div
      v-if="item.model === 'v2'"
      data-todo-stage-summary
      class="rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-bg)] px-2.5 py-2"
    >
      <div class="flex flex-wrap items-center gap-x-2 gap-y-1 text-meta">
        <span
          class="inline-flex items-center rounded-full px-2 py-0.5 text-caption font-medium leading-none"
          :class="TODO_STAGE_PILL[todoStage(item)]"
        >
          {{ t(TODO_STAGE_LABEL_KEY[todoStage(item)]) }}
        </span>
        <span class="inline-flex items-baseline gap-1">
          <span class="text-[var(--gosslan-text-2)]">{{ t("todo.ownerLabel") }}</span>
          <span class="font-medium text-[var(--gosslan-text)]">
            {{ item.ownerId ? nameOf(item.ownerId) : t("todo.ownerUnset") }}
          </span>
        </span>
        <span v-if="item.reviewerIds.length" class="inline-flex flex-wrap items-baseline gap-1">
          <span class="text-[var(--gosslan-text-2)]">{{ t("todo.reviewersLabel") }}</span>
          <span
            v-for="rid in item.reviewerIds"
            :key="rid"
            class="font-medium text-[var(--gosslan-text)]"
          >{{ nameOf(rid) }}</span>
        </span>
        <span
          class="inline-flex items-baseline gap-1"
          :class="todoIsOverdue(item)
            ? 'font-medium text-[var(--gosslan-danger-ink)]'
            : item.dueAt === localToday()
              ? 'font-medium text-[var(--gosslan-warning-text-ink)]'
              : ''"
        >
          <span class="text-[var(--gosslan-text-2)]">{{ t("todo.dueLabel") }}</span>
          <span v-if="item.dueAt" class="font-medium tabular-nums">{{ item.dueAt }}</span>
          <span v-else class="text-[var(--gosslan-text-2)]">{{ t("todo.dueUnset") }}</span>
          <template v-if="todoIsOverdue(item)"> · {{ t("todo.myTasks.overdue") }}</template>
          <template v-else-if="item.dueAt === localToday()"> · {{ t("todo.myTasks.dueToday") }}</template>
        </span>
      </div>
      <div
        v-if="item.event?.note"
        class="mt-1.5 flex flex-wrap items-baseline gap-x-1.5 text-meta leading-relaxed"
      >
        <span class="font-medium text-[var(--gosslan-text)]">
          {{ t(TODO_EVENT_LABEL_KEY[item.event.type]) }}
        </span>
        <span class="text-[var(--gosslan-text-2)]" aria-hidden="true">·</span>
        <span class="gosslan-selectable min-w-0 break-words text-[var(--gosslan-text)]">
          {{ item.event.note }}
        </span>
      </div>
    </div>

    <!-- 优先级三档（默认「常规」）。可用的人 = 发起人 / 关联人 / 群主：
         与「改状态」同一档，所以复用同一个 `canChangeStatus` 入参，不另起一套判权。
         状态与优先级共用 `TodoPickField` —— 观感与键盘行为只有一份，
         也修掉了原生 select 在暗夜模式下的"浅底 + 近白字"（见该组件头部注释）。 -->
    <TodoPickField
      :label="t('todo.priorityLabel')"
      :hint="t('todo.priorityHint')"
      :model-value="item.priority ?? 'normal'"
      :current="t(TODO_PRIORITY_LABEL_KEY[item.priority ?? 'normal'])"
      :current-class="TODO_PRIORITY_PILL[item.priority ?? 'normal']"
      :options="priorityOptions"
      :disabled="!canChangeStatus"
      @update:model-value="(v: string) => emit('priority', v as TodoPriority)"
    />
    <!-- 关联时间 / 类型 / 标签：**默认收成一行摘要**（见 script 里 attrsSummary 的说明）。
         展开后三者共用 `TodoAttrField` 外壳（同标签排布、同高度、同圆角、同一块 280px 面板）。
         ⚠️ 判权是 `canEditAttributes`（群成员皆可），**不再要求进编辑态** —— 用户 2026-11-05 纠正过。 -->
    <div class="overflow-hidden rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-divider)]">
      <button
        type="button"
        class="flex w-full items-center gap-2 px-2.5 py-1.5 text-left transition-colors hover:bg-[var(--gosslan-hover)]"
        :aria-expanded="attrsOpen"
        :title="t('todo.attrsToggle')"
        @click="attrsOpen = !attrsOpen"
      >
        <Icon name="sliders-horizontal" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)]" />
        <span class="min-w-0 flex-1 truncate text-caption text-[var(--gosslan-text-2)]" :title="attrsSummary">
          {{ attrsSummary }}
        </span>
        <Icon
          name="chevron-down"
          class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)] transition-transform"
          :class="attrsOpen ? 'rotate-180' : ''"
        />
      </button>
      <div v-if="attrsOpen" class="space-y-3 border-t border-[var(--gosslan-divider)] px-2.5 py-2.5">
        <TodoAttrDateField
          :label="t('todo.relatedOnLabel')"
          :hint="t('todo.relatedOnHint')"
          :model-value="item.relatedOn ?? ''"
          :disabled="!canEditAttributes"
          @update:model-value="(v: string) => emit('relatedOn', v)"
        />
        <TodoAttrTypeField
          :label="t('todo.categoryLabel')"
          :hint="t('todo.categoryHint')"
          :model-value="item.category ?? 'task'"
          :current="categoryCurrent"
          :current-class="TODO_CATEGORY_PILL[item.category ?? 'task']"
          :options="categoryOptions"
          :custom-value="item.customCategory ?? ''"
          :disabled="!canEditAttributes"
          @update:model-value="(v: string, name?: string) => emit('category', v as TodoCategory, name)"
        />
        <!-- 图标那一格与自定义名同档展开。这一份与看板草稿共用 `TodoIconPicker`：
             两个编辑器各写一排按钮就会开始不一致（同一判据两个家）。 -->
        <div v-if="canEditAttributes && item.category === 'custom'" class="-mt-2">
          <TodoIconPicker
            :model-value="item.customIcon ?? TODO_CUSTOM_ICON_DEFAULT"
            @update:model-value="(v: TodoCustomIcon) => emit('icon', v)"
          />
        </div>
        <TodoAttrTagsField
          :label="t('todo.tagsLabel')"
          :hint="t('todo.tagsHintInline')"
          :model-value="item.tags"
          :candidates="tagCandidates ?? []"
          :disabled="!canEditAttributes"
          @update:model-value="(v: string[]) => emit('tags', v)"
        />
      </div>
    </div>
    <!-- 认领：只在这一格出现 —— 需求 + 自己还不在名单里（+ 本群成员，由 canClaim 判）。
         按下之后走的是"改指派人"那条既有命令，不新增接口，也不新增一次同步。 -->
    <div v-if="canClaim" class="flex items-center justify-between gap-2">
      <span class="text-meta text-[var(--gosslan-text-2)]">{{ t("todo.claimHint") }}</span>
      <button
        type="button"
        class="tap-safe inline-flex h-7 items-center gap-1 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-primary)] px-2.5 text-meta text-[var(--gosslan-accent-ink)] transition hover:opacity-80"
        :aria-label="t('todo.claim')"
        @click="emit('claim')"
      >
        <Icon name="user-plus" class="h-3.5 w-3.5" aria-hidden="true" />
        {{ t("todo.claim") }}
      </button>
    </div>
    <!-- 状态：**显式两步**（用户 2026-09-17：「一不小心就把状态改了」）。
         此前是一排 4 个分段按钮、一点即写库，而且与看板顶部的**筛选**分段控件长得一样，
         用户当成"切视图"就顺手点了。现在当前状态是一个胶囊（看清现状），改动要点开菜单再选，
         当前项置灰不可点 —— 误触代价从"改错状态"变成"多看一眼"。
         菜单形状与优先级 / 类型 两格同一份（`TodoPickField`）。 -->
    <TodoPickField
      v-if="item.model !== 'v2' || !app.taskRedesignEnabled"
      :label="t('todo.statusLabel')"
      :hint="t('todo.statusChange')"
      :model-value="item.status"
      :current="statusText(item.status)"
      :current-class="TODO_STATUS_PILL[item.status]"
      :options="statusOptions"
      :disabled="!canChangeStatus"
      @update:model-value="(v: string) => emit('status', v as TodoStatus)"
    />
    <!-- 元信息：**只留创建时间 + 关联人**两行（用户 2026-11-20）。
         创建人 / 完成时间在这里与下方「群操作记录」重复（那块本来就记了"谁在什么时候做了什么"），
         同一件事两处写会让读者对不上；要查过程就去操作记录看。 -->
    <div class="gosslan-selectable space-y-1 text-meta text-[var(--gosslan-text-2)]">
      <div v-if="item.createdAt">{{ t("todo.createdAt", { time: fmtTodoTime(item.createdAt) }) }}</div>
      <div v-if="detailAssignees.length" :title="assignees">
        <span>{{ t("todo.assigneesLabel") }}</span>
        <span
          v-for="id in detailAssignees"
          :key="id"
          class="ml-1 rounded-full px-1.5 py-0.5"
          :class="id === props.selfId ? 'mention-token--self' : 'bg-[var(--gosslan-hover)]'"
          >{{ props.nameOf(id) }}</span>
        </div>
      <!-- 旧版任务没有责任模型语义：只在详情里标一句「责任待确认」，不把它们塞进
           待接手/验收流程。v2 的阶段/负责人/验收人/截止日/当前原因已在顶部摘要。 -->
      <div
        v-if="item.model !== 'v2' && !item.ownerId"
        class="text-caption text-[var(--gosslan-text-2)]"
      >{{ t("todo.legacyResponsibility") }}</div>
      <!-- 关联时间不在这里回显：它已经是上方可编辑属性（`TodoAttrDateField`），
           再抄一行只读文本会出现"同一条信息两个家"。 -->
    </div>

    <!-- 关联任务（用户 2026-11-13）：来源 + 被关联任务各自独立管理，这里只做溯源与导航。 -->
    <div class="space-y-1.5">
      <div class="flex items-center justify-between gap-2">
        <span class="text-meta text-[var(--gosslan-text-2)]">{{ t("todo.linkedTitle") }}</span>
        <button
          type="button"
          class="tap-safe inline-flex items-center gap-1 rounded-[var(--gosslan-radius-md)] px-2 py-1 text-meta text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]"
          @click="emit('create-linked')"
        >
          <Icon name="plus" class="h-3.5 w-3.5" aria-hidden="true" />
          {{ t("todo.createLinked") }}
        </button>
      </div>
      <button
        v-if="linkedFromTodo"
        type="button"
        class="flex w-full items-center gap-1.5 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-2.5 py-1.5 text-left text-meta transition hover:bg-[var(--gosslan-hover)]"
        @click="emit('open-linked', linkedFromTodo.todoId)"
      >
        <Icon name="link2" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)]" aria-hidden="true" />
        <span class="shrink-0 text-[var(--gosslan-text-2)]">{{ t("todo.linkedFrom") }}</span>
        <span class="gosslan-selectable min-w-0 flex-1 truncate text-[var(--gosslan-text)]" :title="linkedFromTodo.title">{{ linkedFromTodo.title }}</span>
      </button>
      <button
        v-for="lt in linkedToTodos ?? []"
        :key="lt.todoId"
        type="button"
        class="flex w-full items-center gap-1.5 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-2.5 py-1.5 text-left text-meta transition hover:bg-[var(--gosslan-hover)]"
        @click="emit('open-linked', lt.todoId)"
      >
        <Icon name="link2" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)]" aria-hidden="true" />
        <span class="shrink-0 text-[var(--gosslan-text-2)]">{{ t("todo.linkedTo") }}</span>
        <span class="gosslan-selectable min-w-0 flex-1 truncate text-[var(--gosslan-text)]" :title="lt.title">{{ lt.title }}</span>
      </button>
      <p v-if="!linkedFromTodo && !(linkedToTodos && linkedToTodos.length)" class="text-meta text-[var(--gosslan-text-2)]">
        {{ t("todo.noLinked") }}
      </p>
    </div>

    <!-- 图片：点缩略图看大图（交给全局那一份预览实例，见 script 里的说明）。
         用户 2026-11-20：图要摆在描述**上方** —— 先看图再读字，与聊天里的顺序一致。 -->
    <div v-if="item.images.length">
      <div class="mb-1.5 text-meta text-[var(--gosslan-text-2)]">{{ t("todo.imagesLabel") }}</div>
      <div class="flex flex-wrap gap-1.5">
        <TodoImageThumb
          v-for="(img, i) in item.images"
          :key="img.sha256"
          :image="img"
          clickable
          @open="openAt(i)"
        />
      </div>
    </div>

    <!-- 描述：主要阅读内容 → 最多 7 行，超出默认折叠（行数判定，不按窗口宽度猜）。 -->
    <div>
      <div class="mb-1.5 text-meta text-[var(--gosslan-text-2)]">{{ t("todo.description") }}</div>
      <ClampedText
        v-if="item.description"
        :text="item.description"
        importance="primary"
        class="gosslan-selectable text-meta leading-relaxed text-[var(--gosslan-text)]"
        @dblclick="copyWithToast(item.description)"
      >
        <!-- 与聊天里的同一条 @ 走同一份渲染件（§9）：判定单源在 utils/linkify。 -->
        <MentionText
          :text="item.description"
          :mention-names="mentionNames"
          :self-mention="selfMention"
        />
      </ClampedText>
      <!-- 没填描述时**回填标题**（用户 2026-11-20）：详情里不该出现一段空白。
           ⚠️ 回填只发生在展示层 —— 编辑态的 `draft.description` 仍然是空的，
           否则「没描述」会被悄悄写成一条与标题重复的描述，下次一键复制就重复了两遍。 -->
      <ClampedText
        v-else
        :text="item.title"
        importance="compact"
        class="gosslan-selectable text-meta leading-relaxed text-[var(--gosslan-text)]"
        :title="t('todo.noDescription')"
      >
        {{ item.title }}
      </ClampedText>
    </div>

    <!-- 任务回复（用户 2026-11-13）：平铺楼层（旧→新），"谁回复谁"只引用一层，不嵌套渲染。 -->
    <div class="border-t border-[var(--gosslan-divider)] pt-3">
      <div class="mb-1.5 text-meta text-[var(--gosslan-text-2)]">
        {{ t("todo.repliesTitle") }}<span v-if="repliesList.length">{{ t("todo.repliesCount", { n: repliesList.length }) }}</span>
      </div>
      <ul v-if="repliesList.length" class="gosslan-selectable space-y-2.5">
        <li
          v-for="r in repliesList"
          :key="r.replyId"
          class="text-meta leading-relaxed"
          :class="isNewReply(r.replyId) ? '-mx-2 rounded-[var(--gosslan-radius-sm)] bg-[var(--gosslan-primary-light)] px-2 py-1' : ''"
        >
          <div class="flex items-baseline gap-2">
            <span class="shrink-0 font-medium text-[var(--gosslan-text)]">{{ replyAuthor(r.author) }}</span>
            <span v-if="parentAuthorOf(r)" class="shrink-0 text-[var(--gosslan-text-2)]">
              {{ t("todo.replyTo", { name: parentAuthorOf(r) }) }}
            </span>
            <span class="shrink-0 tabular-nums text-[var(--gosslan-text-2)]">{{ fmtTodoTime(r.ts) }}</span>
            <span v-if="canReply" class="ml-auto flex shrink-0 items-center gap-2">
              <button
                v-if="isOwnReply(r)"
                type="button"
                class="shrink-0 text-meta text-[var(--gosslan-danger-ink)] transition hover:opacity-80"
                :title="t('todo.deleteReply')"
                :aria-label="t('todo.deleteReply')"
                @click="pendingDeleteReply = r"
              >
                {{ t("common.delete") }}
              </button>
              <button
                type="button"
                class="shrink-0 text-meta text-[var(--gosslan-accent-ink)] transition hover:opacity-80"
                @click="startReplyTo(r.replyId)"
              >
                {{ t("todo.replyAction") }}
              </button>
            </span>
          </div>
          <!-- 回复：常规正文 → 最多 5 行，超出默认折叠；尾部蓝色「展开 / 收起」。 -->
          <ClampedText :text="r.text" importance="standard" class="text-[var(--gosslan-text)]">
            {{ r.text }}
          </ClampedText>
        </li>
      </ul>
      <p v-else class="text-meta text-[var(--gosslan-text-2)]">{{ t("todo.noReplies") }}</p>

      <!-- 回复输入：任意群成员可回；回复某条回复时顶部显示"回复 @X"，可取消。 -->
      <div v-if="canReply" class="mt-2.5 space-y-1.5">
        <div v-if="replyTarget" class="flex items-center gap-2 text-meta text-[var(--gosslan-text-2)]">
          <span>{{ t("todo.replyingTo", { name: replyTargetAuthor }) }}</span>
          <button
            type="button"
            class="tap-safe inline-flex items-center justify-center rounded-[var(--gosslan-radius-sm)] p-0.5 transition hover:bg-[var(--gosslan-hover)]"
            :aria-label="t('todo.cancelReplyTo')"
            @click="cancelReplyTo"
          >
            <Icon name="x" class="h-3 w-3" aria-hidden="true" />
          </button>
        </div>
        <!-- 字数读数收进发送按钮下方（与按钮同列、右对齐）：
             它比两行输入框矮，不额外占一行 ⇒ 不顶下面模块，也没有突兀留白；
             CharCounter 自己带幽灵占位，输入首字时零位移。 -->
        <div class="flex items-end gap-2">
          <textarea
            ref="replyEl"
            v-model="replyDraft"
            rows="2"
            :maxlength="MAX_TODO_REPLY_CHARS"
            class="gosslan-field gosslan-selectable w-full resize-none px-3 py-2 text-body outline-none"
            :placeholder="t('todo.replyPlaceholder')"
            :aria-label="t('todo.replyPlaceholder')"
            aria-keyshortcuts="Meta+Enter Control+Enter"
            @keydown.meta.enter.prevent="ime.enter(submitReply, $event)"
            @keydown.ctrl.enter.prevent="ime.enter(submitReply, $event)"
            @compositionstart="ime.onStart"
            @compositionend="ime.onEnd"
          ></textarea>
          <div class="flex shrink-0 flex-col items-end gap-1">
            <button
              type="button"
              class="tap-safe rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-primary-active)] px-3 py-2 text-body text-[var(--gosslan-on-primary)] transition hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-40"
              :disabled="!replyDraft.trim() || replySending"
              :title="t('common.submitShortcut')"
              @click="submitReply"
            >
              {{ t("todo.replySend") }}
            </button>
            <CharCounter :text="replyDraft" :max="MAX_TODO_REPLY_CHARS" />
          </div>
        </div>
      </div>
    </div>

    <ConfirmDialog
      :open="pendingDeleteReply !== null"
      :title="t('todo.deleteReplyTitle')"
      :body="t('todo.deleteReplyBody')"
      :confirm-label="t('common.delete')"
      @cancel="pendingDeleteReply = null"
      @confirm="confirmDeleteReply"
    />

    <!-- 全员操作记录：这条任务从创建到当前的全部改动流水（diff 来自事件日志，见 buildTodoHistory）。
         ⚠️ 这里**不写** `max-h-*` + `overflow-y-auto`（用户 2026-10-14：「操作记录不要在内置滚动条」）：
         这块滚动交给宿主自己的滚动区，再套一条就成"外层一条、里面一条"。 -->
    <div v-if="historyEntries.length" class="border-t border-[var(--gosslan-divider)] pt-3">
      <div class="mb-1.5 text-meta text-[var(--gosslan-text-2)]">{{ t("todo.history.sectionTitle") }}</div>
      <ul class="gosslan-selectable space-y-1">
        <li
          v-for="(entry, i) in [...historyEntries].reverse()"
          :key="entry.msgId + ':' + i"
          class="flex items-baseline gap-2 text-meta leading-relaxed"
        >
          <span class="shrink-0 tabular-nums text-[var(--gosslan-text-2)]">{{ fmtTodoTime(entry.ts) }}</span>
          <span class="shrink-0 font-medium text-[var(--gosslan-text)]">{{ nameOf(entry.actor) }}</span>
          <!-- 操作记录是次级信息 → 最多 3 行，超出默认折叠。 -->
          <ClampedText
            :text="historyLine(entry)"
            importance="compact"
            class="min-w-0 flex-1 text-[var(--gosslan-text-2)]"
          >
            <span v-for="(c, j) in entry.changes" :key="c.kind + j">
              <span v-if="j > 0" class="mx-0.5 text-[var(--gosslan-text-2)]">·</span>{{ changeText(c) }}
            </span>
          </ClampedText>
        </li>
      </ul>
    </div>
  </div>
</template>
