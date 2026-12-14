<script setup lang="ts">
/**
 * 跨群「我的任务」面板（ADR-0026 S2）。
 *
 * 职责边界：只读 `chat.personalTodos` 这一份**唯一投影**（与入口徽标同源），
 * 动作只调 store 的命令（接手 = `updateTodo(...,{action:"take"})`）。
 * 不在这里重算阶段/分组 —— 那会长出第二个家。
 */
import { computed, ref, watch } from "vue";
import BaseModal from "@/components/BaseModal.vue";
import Icon from "@/components/ui/Icon.vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import { api } from "@/api";
import { launchAuxWindow } from "@/composables/useWindowLauncher";
import { emitOpenTask } from "@/utils/appActions";
import { t } from "@/i18n";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import {
  TODO_STAGE_LABEL_KEY,
  todoIsOverdue,
  todoMyRole,
  todoStage,
  type PersonalTodoItem,
  type TodoRole,
} from "@/utils/todoStage";

const app = useAppStore();
const chat = useChatStore();

const ROLE_LABEL_KEY: Record<TodoRole, string> = {
  creator: "todo.myTasks.role.creator",
  owner: "todo.myTasks.role.owner",
  collaborator: "todo.myTasks.role.collaborator",
  reviewer: "todo.myTasks.role.reviewer",
};

const showCompleted = ref(false);
const takingId = ref<string | null>(null);

const buckets = computed(() => chat.personalTodos);
const completed = computed(() => buckets.value.completed);

interface Section {
  key: "takeover" | "owned" | "review" | "decide" | "participating" | "legacy";
  titleKey: string;
  hintKey?: string;
  items: PersonalTodoItem[];
}

const sections = computed<Section[]>(() => {
  const b = buckets.value;
  return (
    [
      { key: "takeover", titleKey: "todo.myTasks.takeover", hintKey: "todo.myTasks.takeoverHint", items: b.takeover },
      { key: "review", titleKey: "todo.myTasks.review", items: b.review },
      { key: "decide", titleKey: "todo.myTasks.decide", items: b.decide },
      { key: "owned", titleKey: "todo.myTasks.owned", items: b.owned },
      { key: "participating", titleKey: "todo.myTasks.participating", items: b.participating },
      { key: "legacy", titleKey: "todo.myTasks.legacy", hintKey: "todo.myTasks.legacyHint", items: b.legacy },
    ] as Section[]
  ).filter((s) => s.items.length > 0);
});

/** 任务行读过了没有：键存在 = 这个群读到过（空数组也算），与 `utils/todos::isTodoRowsLoaded` 同口径。 */
/** 没有任何群时不算“还没读到”（否则零群用户打开面板会一直转圈）。 */
const hasGroups = computed(() => chat.conversations.some((c) => c.kind === "group"));
const rowsLoaded = computed(
  () => !hasGroups.value || Object.keys(chat.groupTodoRows).length > 0,
);
const errorText = computed(() => Object.values(chat.groupTodoRowsErrors).find(Boolean) ?? "");
const loading = computed(() => !rowsLoaded.value && !errorText.value);
watch(
  () => app.myTasksOpen,
  (open) => {
    if (!open) return;
    showCompleted.value = false;
    // 面板打开时补读一次全表任务行：冷启动可能还没读、或上次读取失败。
    void chat.refreshOpenTodos();
  },
);

function retry() {
  void chat.refreshOpenTodos();
}

function groupName(item: PersonalTodoItem): string {
  return chat.groups.find((g) => g.id === item.groupId)?.name || t("todo.myTasks.unknownGroup");
}

function stageText(item: PersonalTodoItem): string {
  return t(TODO_STAGE_LABEL_KEY[todoStage(item)]);
}

function roleText(item: PersonalTodoItem): string {
  const role = todoMyRole(item, app.device?.device_id ?? "");
  return role ? t(ROLE_LABEL_KEY[role]) : "";
}

function overdue(item: PersonalTodoItem): boolean {
  return todoIsOverdue(item);
}

/**
 * 打开一条任务：桌面走独立群任务窗（落到详情）；移动端走应用内任务面板所在的会话。
 * 失败要 toast —— “点了没反应”是本仓最忌讳的形状。
 */
async function openItem(item: PersonalTodoItem) {
  try {
    if (app.isMobile) {
      await chat.openConversation(item.convId);
      // 与会话内任务卡片/通知点击同一落点：打开应用内任务面板并落到详情。
      emitOpenTask({ convId: item.convId, todoId: item.todoId });
      app.closeMyTasks();
      return;
    }
    // 与 ChatWindow.openTasks 同一套：先投递展开目标（单飞合并时也不会丢），再走启动器。
    void api.requestGroupTodoFocus(item.groupId, item.todoId, "detail").catch(() => {});
    await launchAuxWindow("tasks", () =>
      api.openGroupTodosWindow(item.groupId, item.todoId, "detail"),
    );
    app.closeMyTasks();
  } catch {
    app.toast(t("todo.myTasks.openFail"), "error");
  }
}

async function take(item: PersonalTodoItem) {
  if (takingId.value) return;
  takingId.value = item.todoId;
  try {
    await chat.updateTodo(item.groupId, item, { action: "take" });
    app.toast(t("todo.myTasks.taken"), "success");
  } catch (e) {
    app.toastError(e, t("todo.myTasks.takeFail"));
  } finally {
    takingId.value = null;
  }
}
</script>

<template>
  <div data-my-tasks :data-open="String(app.myTasksOpen)">
    <BaseModal
      :open="app.myTasksOpen"
      :title="t('todo.myTasks.title')"
      width="max-w-lg"
      @close="app.closeMyTasks()"
    >
      <StateBlock
        v-if="loading"
        kind="loading"
        compact
        :title="t('todo.myTasks.loading')"
      />
      <StateBlock
        v-else-if="errorText && sections.length === 0 && completed.length === 0"
        kind="error"
        compact
        :title="t('todo.myTasks.loadFail')"
        :detail="t('todo.myTasks.loadFailHint')"
        :retry-label="t('common.retry')"
        @retry="retry"
      />
      <template v-else>
        <p
          v-if="errorText && (sections.length > 0 || completed.length > 0)"
          class="mb-2 text-caption text-[var(--gosslan-danger-ink)]"
        >
          {{ t("todo.myTasks.loadFailHint") }}
        </p>
        <StateBlock
          v-if="sections.length === 0 && completed.length === 0"
          kind="empty"
          compact
          :title="t('todo.myTasks.empty')"
          :detail="t('todo.myTasks.emptyHint')"
        />
        <OverlayScroll v-else size="thin" class="gosslan-scroll max-h-[60vh]">
          <div class="space-y-4 pb-1">
            <section v-for="s in sections" :key="s.key">
              <div class="mb-1 flex items-baseline gap-2 px-1">
                <h3 class="text-meta font-medium text-[var(--gosslan-text)]">{{ t(s.titleKey) }}</h3>
                <span class="text-caption tabular-nums text-[var(--gosslan-text-2)] opacity-70">{{ s.items.length }}</span>
              </div>
              <p v-if="s.hintKey" class="mb-1 px-1 text-caption text-[var(--gosslan-text-2)]">
                {{ t(s.hintKey) }}
              </p>
              <ul class="space-y-1">
                <li
                  v-for="item in s.items"
                  :key="`${item.convId}:${item.todoId}`"
                  class="flex items-center gap-2 rounded-[var(--gosslan-radius-md)] px-1.5 py-1.5 transition hover:bg-[var(--gosslan-hover)]"
                >
                  <button
                    type="button"
                    class="tap-safe min-w-0 flex-1 text-left"
                    :aria-label="`${t('todo.myTasks.open')}: ${item.title || t('todo.untitled')}`"
                    @click="openItem(item)"
                  >
                    <div class="flex min-w-0 items-center gap-1.5">
                      <span class="shrink-0 text-caption text-[var(--gosslan-text-2)]">{{ groupName(item) }}</span>
                      <span
                        class="min-w-0 flex-1 truncate text-body font-medium text-[var(--gosslan-text)]"
                        :title="item.title || t('todo.untitled')"
                      >
                        {{ item.title || t("todo.untitled") }}
                      </span>
                    </div>
                    <div class="mt-0.5 flex flex-wrap items-center gap-x-1.5 gap-y-0.5 text-caption text-[var(--gosslan-text-2)]">
                      <span>{{ stageText(item) }}</span>
                      <span aria-hidden="true">·</span>
                      <span>{{ roleText(item) }}</span>
                      <template v-if="item.dueAt">
                        <span aria-hidden="true">·</span>
                        <span :class="overdue(item) ? 'text-[var(--gosslan-danger-ink)]' : ''">
                          {{ overdue(item) ? t("todo.myTasks.overdue") : t("todo.myTasks.due", { date: item.dueAt }) }}
                        </span>
                      </template>
                    </div>
                  </button>
                  <PrimaryBtn
                    v-if="s.key === 'takeover'"
                    size="xs"
                    shrink
                    :disabled="takingId === item.todoId"
                    :aria-label="t('todo.myTasks.take')"
                    @click="take(item)"
                  >
                    {{ takingId === item.todoId ? t("todo.myTasks.taking") : t("todo.myTasks.take") }}
                  </PrimaryBtn>
                  <Icon name="chevron-right" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)] opacity-60" />
                </li>
              </ul>
            </section>

            <section v-if="completed.length > 0">
              <button
                type="button"
                class="tap-safe flex w-full items-center gap-1.5 rounded-[var(--gosslan-radius-md)] px-1 py-1.5 text-left text-meta font-medium text-[var(--gosslan-text)] transition hover:bg-[var(--gosslan-hover)]"
                :aria-expanded="showCompleted"
                @click="showCompleted = !showCompleted"
              >
                <Icon :name="showCompleted ? 'chevron-down' : 'chevron-right'" class="h-3.5 w-3.5 shrink-0" />
                <span>{{ t("todo.myTasks.completed") }}</span>
                <span class="text-caption tabular-nums text-[var(--gosslan-text-2)] opacity-70">
                  {{ t("todo.myTasks.completedCount", { n: completed.length }) }}
                </span>
              </button>
              <ul v-if="showCompleted" class="mt-1 space-y-1">
                <li
                  v-for="item in completed"
                  :key="`${item.convId}:${item.todoId}`"
                  class="flex items-center gap-2 rounded-[var(--gosslan-radius-md)] px-1.5 py-1.5 transition hover:bg-[var(--gosslan-hover)]"
                >
                  <button
                    type="button"
                    class="tap-safe min-w-0 flex-1 text-left"
                    @click="openItem(item)"
                  >
                    <div class="flex min-w-0 items-center gap-1.5">
                      <span class="shrink-0 text-caption text-[var(--gosslan-text-2)]">{{ groupName(item) }}</span>
                      <span
                        class="min-w-0 flex-1 truncate text-body text-[var(--gosslan-text-2)]"
                        :title="item.title || t('todo.untitled')"
                      >
                        {{ item.title || t("todo.untitled") }}
                      </span>
                    </div>
                    <div class="mt-0.5 text-caption text-[var(--gosslan-text-2)]">{{ stageText(item) }}</div>
                  </button>
                  <Icon name="chevron-right" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)] opacity-60" />
                </li>
              </ul>
            </section>
          </div>
        </OverlayScroll>
      </template>
    </BaseModal>
  </div>
</template>
