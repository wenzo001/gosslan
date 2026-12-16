<script setup lang="ts">
/**
 * 任务详情的**操作条**（归档 / 恢复 / 编辑 / 删除）。
 *
 * 与 `TodoDetailFields` 同一拆分理由：应用内弹窗与独立窗口右栏共用一份，
 * 权限门控与按钮语义只写一次。宿主负责把 `emit` 接回看板里已有的动作。
 */
import Icon from "@/components/ui/Icon.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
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
  /** 有动作在飞时禁掉动作按钮（防双击；也给用户“正在处理”的反馈）。 */
  busy?: boolean;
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
/** 归档按钮只在“终态且未归档”时出现；提示语跟着整条操作栏走，不再单独顶在一颗按钮下面。 */
const showArchive = computed(
  () => props.canArchive && isTodoTerminalStatus(props.item.status) && !props.archived,
);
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
  <div class="space-y-1.5">
    <!-- 一二八原则：左边是**动作**（同一时刻只有一个主操作 = 主题色实底），右边是
         工具（复制/编辑/删除 = 图标）。两组各自成行，不再用 flex-1 占位 —— 窄宽度
         换行时占位会单独占一行，把图标推得离边忽远忽近。 -->
    <div class="flex items-start gap-2">
      <div class="flex min-w-0 flex-1 flex-wrap items-center gap-2">
        <!-- 责任模型主操作（ADR-0026 S3）：每行/详情只亮当前阶段该做的那一个。
             原因输入（阻塞/退回/关闭/改截止日）由宿主弹框；这里只上抛动作名。 -->
        <template v-if="perms">
          <PrimaryBtn v-if="perms.take" size="default" shrink :disabled="busy" @click="act('take')">
            {{ t("todo.action.take") }}
          </PrimaryBtn>
          <PrimaryBtn
            v-if="perms.submitReview"
            size="default"
            shrink
            :disabled="busy"
            @click="act('submit_review')"
          >
            {{ t("todo.action.submitReview") }}
          </PrimaryBtn>
          <PrimaryBtn
            v-if="perms.approve"
            size="default"
            shrink
            :disabled="busy"
            @click="act('approve')"
          >
            {{ t("todo.action.approve") }}
          </PrimaryBtn>
          <!-- 退回是“负向决定”，沿用应用里已有的危险描边语汇（不是删除，不做实底红）。 -->
          <button
            v-if="perms.reject"
            type="button"
            class="tap-safe tap-safe-own coarse:min-h-11 coarse:min-w-11 inline-flex items-center justify-center whitespace-nowrap rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-danger)] px-3 py-1.5 text-body text-[var(--gosslan-danger-ink)] transition hover:bg-[var(--gosslan-danger-soft)] disabled:opacity-50"
            :disabled="busy"
            @click="act('reject')"
          >
            {{ t("todo.action.reject") }}
          </button>
          <PrimaryBtn
            v-if="perms.decide"
            size="default"
            shrink
            :disabled="busy"
            @click="act('decide')"
          >
            {{ t("todo.action.decide") }}
          </PrimaryBtn>
          <!-- 未指派+无验收人时 take 与 complete 同真：只保留 take 一个实底主按钮，
               complete 降为次要按钮（仍可点，后端允许从 unclaimed 直接完成）。 -->
          <SecondaryBtn
            v-if="perms.complete && perms.take"
            size="default"
            shrink
            :disabled="busy"
            @click="act('complete')"
          >
            {{ t("todo.action.complete") }}
          </SecondaryBtn>
          <PrimaryBtn
            v-else-if="perms.complete"
            size="default"
            shrink
            :disabled="busy"
            @click="act('complete')"
          >
            {{ t("todo.action.complete") }}
          </PrimaryBtn>
          <SecondaryBtn
            v-if="perms.block"
            size="default"
            shrink
            :disabled="busy"
            @click="act('block')"
          >
            {{ t("todo.action.block") }}
          </SecondaryBtn>
          <SecondaryBtn
            v-if="perms.close"
            size="default"
            shrink
            :disabled="busy"
            @click="act('close')"
          >
            {{ t("todo.action.close") }}
          </SecondaryBtn>
          <SecondaryBtn
            v-if="perms.changeDue"
            size="default"
            shrink
            :disabled="busy"
            @click="act('change_due')"
          >
            {{ t("todo.action.changeDue") }}
          </SecondaryBtn>
          <PrimaryBtn
            v-if="perms.reopen && !archived"
            size="default"
            shrink
            :disabled="busy"
            @click="act('reopen')"
          >
            {{ t("todo.action.reopen") }}
          </PrimaryBtn>
        </template>
        <!-- 底部不再放「完成」按钮（用户 2026-11-04：展开任务后那个一键完成太容易误点）：
             改状态统一由字段区的状态胶囊下拉主动选择，那里已经带权限判断。 -->
        <!-- 进入终态（完成/做不了）之后**手动**归档。
             归档那一档由 `canArchive` 决定 —— 它对**全体群成员**开放（用户 2026-09-24 #37），
             比"改状态"宽；但只在终态给按钮（后端拒绝归档非终态任务）。
             「恢复」仍然要 `canRestore`：它是把状态改回待办，不是"取消归档"。
             v2 的恢复走 `reopen`，文案也统一叫「重新打开」。 -->
        <SecondaryBtn
          v-if="showArchive"
          size="default"
          shrink
          :disabled="busy"
          :title="t('todo.archiveHint')"
          :aria-label="t('todo.archiveAria', { hint: t('todo.archiveHint') })"
          @click="emit('archive')"
        >
          <Icon name="archive" class="h-3.5 w-3.5" aria-hidden="true" />{{ t("todo.archive") }}
        </SecondaryBtn>
        <PrimaryBtn
          v-if="archived && canRestore"
          size="default"
          shrink
          :disabled="busy"
          @click="emit('restore')"
        >
          <Icon name="rotate-ccw" class="h-3.5 w-3.5" aria-hidden="true" />{{
            item.model === "v2" ? t("todo.action.reopen") : t("todo.restore")
          }}
        </PrimaryBtn>
      </div>
      <!-- 工具组：盒模型右缘与字段列右缘共用 `--gosslan-scroll-inset`（父容器负责），
           不再用负外边距把命中盒推出内容列 —— 此前 `-mr-2.5 desktop:-mr-2` 让右侧比左侧
           更贴边（用户 2026-12-16：「详情下面的操作按钮两边的边距」）。图标自身的 8px
           内边距 = 视觉盒，与字段卡右边线在同一套网格里。移动端可见盒抬到 36px。 -->
      <div class="flex shrink-0 items-center gap-0.5 coarse:gap-2">
        <button
          type="button"
          class="tap-safe tap-safe-h4 flex h-9 w-9 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] desktop:h-8 desktop:w-8"
          :title="t('todo.copyTaskHint')"
          :aria-label="t('todo.copyTask')"
          @click="copyTask"
        >
          <Icon name="copy" class="h-4 w-4" />
        </button>
        <button
          v-if="canShowEdit"
          type="button"
          class="tap-safe tap-safe-h4 flex h-9 w-9 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] desktop:h-8 desktop:w-8"
          :title="t('todo.edit')"
          :aria-label="t('todo.edit')"
          @click="emit('edit')"
        >
          <Icon name="pencil" class="h-4 w-4" />
        </button>
        <button
          v-if="canDelete"
          type="button"
          class="tap-safe tap-safe-h4 flex h-9 w-9 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-danger-soft)] hover:text-[var(--gosslan-danger-ink)] desktop:h-8 desktop:w-8"
          :title="t('todo.remove')"
          :aria-label="t('todo.remove')"
          @click="emit('remove')"
        >
          <Icon name="trash2" class="h-4 w-4" />
        </button>
      </div>
    </div>
    <!-- 「归档」不是删除（用户 2026-11-04 #7）：提示语放到整条操作栏下方，
         不再单独挂在归档按钮下面 —— 那会把同一行的按钮与图标顶得高低不齐。 -->
    <p v-if="showArchive" class="text-caption leading-relaxed text-[var(--gosslan-text-2)]">
      {{ t("todo.archiveHint") }}
    </p>
  </div>
</template>
