<script setup lang="ts">
/**
 * 任务详情的**操作条**（归档 / 恢复 / 编辑 / 删除）。
 *
 * 与 `TodoDetailFields` 同一拆分理由：应用内弹窗与独立窗口右栏共用一份，
 * 权限门控与按钮语义只写一次。宿主负责把 `emit` 接回看板里已有的动作。
 */
import Icon from "@/components/ui/Icon.vue";
import { computed } from "vue";
import { isTodoTerminalStatus, type TodoItem } from "@/utils/todos";
import type { TodoActionPermissions } from "@/utils/todoStage";
import { t } from "@/i18n";
import { useCopyToast } from "@/composables/useCopyToast";
import { todoCopyText } from "@/utils/todoCopy";

const props = defineProps<{
  item: TodoItem;
  /** 该任务当前是否实际处于归档态（显式归档 或 完成满 7 天）。 */
  archived: boolean;
  canArchive: boolean;
  canRestore: boolean;
  canEditStructure: boolean;
  canEditAssignees: boolean;
  canDelete: boolean;
  /** 责任模型动作门控（ADR-0026）；不传 = 不显示新动作（旧版任务/机器人任务）。 */
  actionPerms?: TodoActionPermissions;
}>();

const emit = defineEmits<{
  (e: "archive"): void;
  (e: "restore"): void;
  (e: "edit"): void;
  (e: "remove"): void;
  /** 责任模型动作（take/submit_review/approve/reject/block/decide/close/reopen/complete）。 */
  (e: "action", action: string): void;
}>();

const canShowEdit = computed(() => props.canEditStructure || props.canEditAssignees);
const perms = computed(() => props.actionPerms ?? null);
/** 需要“原因”的动作由宿主弹输入框；这里只上抛动作名。 */
function act(action: string) {
  emit("action", action);
}

const copyWithToast = useCopyToast();

/**
 * 一键复制（用户 2026-11-20）：任务越来越多是交给 AI 去做的，需要一段能直接粘贴的文本。
 *
 * 口径住在 `utils/todoCopy`，别在这里拼：
 *   · 有描述且与标题不同 ⇒ 标题 + 空行 + 描述；
 *   · 没描述、或描述与标题一模一样（用户 2026-11-25）⇒ 只有标题。
 * 不加字段名/前缀（那些是给人看的标签，粘出去反而成了噪声）。
 * 详情里"没描述时回填标题"是**展示层**的事（见 `TodoDetailFields`），这里读的仍是真值。
 */
function copyTask() {
  void copyWithToast(todoCopyText(props.item.title, props.item.description));
}
</script>

<template>
  <div class="flex flex-wrap items-center gap-2">
    <!-- 责任模型主操作（ADR-0026 S3）：每行/详情只亮当前阶段该做的那一个。
         原因输入（阻塞/退回/关闭）由宿主弹框；这里的按钮只负责上抛动作名。 -->
    <template v-if="perms">
      <button
        v-if="perms.take"
        type="button"
        class="tap-safe rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-primary-active)] px-3 py-1.5 text-body text-[var(--gosslan-on-primary)] transition hover:opacity-90"
        @click="act('take')"
      >
        {{ t("todo.action.take") }}
      </button>
      <button
        v-if="perms.submitReview"
        type="button"
        class="tap-safe rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-primary-active)] px-3 py-1.5 text-body text-[var(--gosslan-on-primary)] transition hover:opacity-90"
        @click="act('submit_review')"
      >
        {{ t("todo.action.submitReview") }}
      </button>
      <button
        v-if="perms.approve"
        type="button"
        class="tap-safe rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-primary-active)] px-3 py-1.5 text-body text-[var(--gosslan-on-primary)] transition hover:opacity-90"
        @click="act('approve')"
      >
        {{ t("todo.action.approve") }}
      </button>
      <button
        v-if="perms.reject"
        type="button"
        class="tap-safe rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-danger)] px-3 py-1.5 text-body text-[var(--gosslan-danger-ink)] transition hover:bg-[var(--gosslan-danger-soft)]"
        @click="act('reject')"
      >
        {{ t("todo.action.reject") }}
      </button>
      <button
        v-if="perms.decide"
        type="button"
        class="tap-safe rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-primary-active)] px-3 py-1.5 text-body text-[var(--gosslan-on-primary)] transition hover:opacity-90"
        @click="act('decide')"
      >
        {{ t("todo.action.decide") }}
      </button>
      <button
        v-if="perms.block"
        type="button"
        class="tap-safe rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-3 py-1.5 text-body text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
        @click="act('block')"
      >
        {{ t("todo.action.block") }}
      </button>
      <button
        v-if="perms.close"
        type="button"
        class="tap-safe rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-3 py-1.5 text-body text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
        @click="act('close')"
      >
        {{ t("todo.action.close") }}
      </button>
      <button
        v-if="perms.changeDue"
        type="button"
        class="tap-safe rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-3 py-1.5 text-body text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
        @click="act('change_due')"
      >
        {{ t("todo.action.changeDue") }}
      </button>
      <button
        v-if="perms.reopen && !archived"
        type="button"
        class="tap-safe rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-3 py-1.5 text-body text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
        @click="act('reopen')"
      >
        {{ t("todo.action.reopen") }}
      </button>
      <button
        v-if="perms.complete"
        type="button"
        class="tap-safe rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-primary-active)] px-3 py-1.5 text-body text-[var(--gosslan-on-primary)] transition hover:opacity-90"
        @click="act('complete')"
      >
        {{ t("todo.action.complete") }}
      </button>
    </template>
    <!-- 底部不再放「完成」按钮（用户 2026-11-04：展开任务后那个一键完成太容易误点）：
         改状态统一由字段区的状态胶囊下拉主动选择，那里已经带权限判断。 -->
    <!-- 进入终态（完成/做不了）之后**手动**归档。
         归档那一档由 `canArchive` 决定 —— 它对**全体群成员**开放（用户 2026-09-24 #37），
         比"改状态"宽；但只在终态给按钮（后端拒绝归档非终态任务）。
         「恢复」仍然要 `canRestore`：它是把状态改回待办，不是"取消归档"。 -->
    <!-- 「归档」不是删除（用户 2026-11-04 #7）：按钮下面挂一句副文案说明可从「已归档」找回。 -->
    <div
      v-if="canArchive && isTodoTerminalStatus(item.status) && !archived"
      class="flex flex-col items-start gap-0.5"
    >
      <button
        type="button"
        class="tap-safe flex items-center gap-1 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-hover)] px-3 py-1.5 text-body text-[var(--gosslan-text-2)] transition hover:text-[var(--gosslan-text)]"
        @click="emit('archive')"
      >
        <Icon name="archive" class="h-3.5 w-3.5" />{{ t("todo.archive") }}
      </button>
      <span class="text-caption text-[var(--gosslan-text-2)]">{{ t("todo.archiveHint") }}</span>
    </div>
    <button
      v-if="archived && canRestore"
      type="button"
      class="tap-safe flex items-center gap-1 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-hover)] px-3 py-1.5 text-body text-[var(--gosslan-text-2)] transition hover:text-[var(--gosslan-text)]"
      @click="emit('restore')"
    >
      <Icon name="rotate-ccw" class="h-3.5 w-3.5" />{{ t("todo.restore") }}
    </button>

    <span class="flex-1"></span>

    <button
      type="button"
      class="tap-safe flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
      :title="t('todo.copyTaskHint')"
      :aria-label="t('todo.copyTask')"
      @click="copyTask"
    >
      <Icon name="copy" class="h-4 w-4" />
    </button>
    <button
      v-if="canShowEdit"
      type="button"
      class="tap-safe flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
      :title="t('todo.edit')"
      :aria-label="t('todo.edit')"
      @click="emit('edit')"
    >
      <Icon name="pencil" class="h-4 w-4" />
    </button>
    <button
      v-if="canDelete"
      type="button"
      class="tap-safe flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-danger-soft)] hover:text-[var(--gosslan-danger-ink)]"
      :title="t('todo.remove')"
      :aria-label="t('todo.remove')"
      @click="emit('remove')"
    >
      <Icon name="trash2" class="h-4 w-4" />
    </button>
  </div>
</template>
