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
import { emitOpenConversation, emitOpenTask } from "@/utils/appActions";
import { t } from "@/i18n";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import {
  TODO_STAGE_LABEL_KEY,
  localToday,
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
const showParticipating = ref(false);
const takingId = ref<string | null>(null);

const buckets = computed(() => chat.personalTodos);
const completed = computed(() => buckets.value.completed);
const participating = computed(() => buckets.value.participating);

interface Section {
  key: "takeover" | "owned" | "review" | "decide" | "legacy";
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
      { key: "legacy", titleKey: "todo.myTasks.legacy", hintKey: "todo.myTasks.legacyHint", items: b.legacy },
    ] as Section[]
  ).filter((s) => s.items.length > 0);
});

/** 任务行读过了没有：键存在 = 这个群读到过（空数组也算），与 `utils/todos::isTodoRowsLoaded` 同口径。 */
/** 没有任何群时不算“还没读到”（否则零群用户打开面板会一直转圈）。 */
const groupConvIds = computed(() =>
  chat.conversations.filter((c) => c.kind === "group").map((c) => c.id),
);
/** 当前每个群的任务行都读到过才算 ready（只亮了一个群就显示会缺数据/误报空）。 */
const rowsLoaded = computed(
  () =>
    groupConvIds.value.length === 0 ||
    groupConvIds.value.every((id) => chat.groupTodoRows[id] !== undefined),
);
const errorText = computed(() => Object.values(chat.groupTodoRowsErrors).find(Boolean) ?? "");
const loading = computed(() => !rowsLoaded.value && !errorText.value);
/** 三个可见区（行动分组 / 我参与的 / 已完成）都空才算空态。 */
const allEmpty = computed(
  () => sections.value.length === 0 && participating.value.length === 0 && completed.value.length === 0,
);
watch(
  () => app.myTasksOpen,
  (open) => {
    if (!open) return;
    showCompleted.value = false;
    showParticipating.value = false;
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
function dueLabel(item: PersonalTodoItem): string {
  if (!item.dueAt) return "";
  if (overdue(item)) return t("todo.myTasks.overdue");
  if (item.dueAt === localToday()) return t("todo.myTasks.dueToday");
  return t("todo.myTasks.due", { date: item.dueAt });
}

/** U4：行按钮可访问名包含可见的关键次行信息（群名/阶段/角色/截止），不只标题。 */
function rowAriaLabel(item: PersonalTodoItem, opts: { role?: boolean; due?: boolean } = {}): string {
  const parts = [t("todo.myTasks.open"), groupName(item), item.title || t("todo.untitled"), stageText(item)];
  if (opts.role) {
    const role = roleText(item);
    if (role) parts.push(role);
  }
  if (opts.due) {
    const due = dueLabel(item);
    if (due) parts.push(due);
  }
  return parts.join(" · ");
}

/**
 * 打开一条任务：桌面走独立群任务窗（落到详情）；移动端走应用内任务面板所在的会话。
 * 失败要 toast —— “点了没反应”是本仓最忌讳的形状。
 */
async function openItem(item: PersonalTodoItem) {
  try {
    if (app.isMobile) {
      // 与会话内任务卡片/通知点击同一落点：先显式进入聊天页并等路由/会话落定，
      // 再投递任务目标（ChatWindow 挂载前 emit 会由 pending 队列兜住）。
      // 不能只靠 activeConv watcher：目标群已经是 activeConv 时它不会触发（从「我的」页
      // 点当前群的任务会表现为点了没反应）。
      app.setMobileView("chat");
      const opening = chat.openConversation(item.convId);
      emitOpenConversation(item.convId, "");
      await opening;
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
      :fullscreen="app.isMobile"
      @close="app.closeMyTasks()"
    >
      <StateBlock
        v-if="loading"
        kind="loading"
        compact
        :title="t('todo.myTasks.loading')"
      />
      <StateBlock
        v-else-if="errorText && allEmpty"
        kind="error"
        compact
        :title="t('todo.myTasks.loadFail')"
        :detail="t('todo.myTasks.loadFailHint')"
        :retry-label="t('common.retry')"
        @retry="retry"
      />
      <template v-else>
        <!-- 部分群读取失败：不把整块已有数据换成错误页，但要让失败可见且能重试。 -->
        <div
          v-if="errorText"
          class="mb-3 flex items-center gap-2 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-danger-soft)] px-3 py-2 text-caption text-[var(--gosslan-danger-ink)]"
        >
          <span class="min-w-0 flex-1">{{ t("todo.myTasks.loadFailHint") }}</span>
          <button
            type="button"
            class="tap-safe shrink-0 rounded-[var(--gosslan-radius-sm)] px-2 py-0.5 font-medium text-[var(--gosslan-danger-ink)] transition hover:bg-[var(--gosslan-hover)]"
            @click="retry"
          >
            {{ t("common.retry") }}
          </button>
        </div>
        <StateBlock
          v-if="allEmpty"
          kind="empty"
          compact
          :title="t('todo.myTasks.empty')"
          :detail="t('todo.myTasks.emptyHint')"
        />
        <OverlayScroll
          v-else
          size="thin"
          class="gosslan-scroll"
          :class="app.isMobile ? 'min-h-0 flex-1' : 'max-h-[60vh]'"
        >
          <div class="space-y-5 pb-2">
            <section v-for="s in sections" :key="s.key">
              <!-- Apple 分组列表：小节标题在卡片外，计数右对齐，卡片内行分隔线内缩。 -->
              <div class="mb-1.5 flex items-baseline justify-between gap-2 px-1">
                <h3 class="text-caption font-semibold text-[var(--gosslan-text-2)]">{{ t(s.titleKey) }}</h3>
                <span class="shrink-0 text-caption tabular-nums text-[var(--gosslan-text-2)]">{{ s.items.length }}</span>
              </div>
              <p v-if="s.hintKey" class="mb-1.5 px-1 text-caption leading-relaxed text-[var(--gosslan-text-2)]">
                {{ t(s.hintKey) }}
              </p>
              <ul class="overflow-hidden rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)]">
                <li
                  v-for="(item, idx) in s.items"
                  :key="`${item.convId}:${item.todoId}`"
                  class="relative flex min-h-11 items-center gap-2 px-3 transition hover:bg-[var(--gosslan-hover)]"
                >
                  <div v-if="idx > 0" class="pointer-events-none absolute inset-x-3 top-0 h-px bg-[var(--gosslan-divider)]"></div>
                  <!-- 标题第一行（主信息），群名/阶段/角色/截止放第二行：跨群列表里
                       先扫到“要做什么”，再看“在哪个群/谁负责/何时到期”。 -->
                  <button
                    type="button"
                    class="tap-safe flex min-h-11 min-w-0 flex-1 items-center gap-2 py-2 text-left"
                    :aria-label="rowAriaLabel(item, { role: true, due: true })"
                    @click="openItem(item)"
                  >
                    <span class="min-w-0 flex-1">
                      <span
                        class="block truncate text-body font-medium text-[var(--gosslan-text)]"
                        :title="item.title || t('todo.untitled')"
                      >
                        {{ item.title || t("todo.untitled") }}
                      </span>
                      <span class="mt-0.5 flex flex-wrap items-center gap-x-1.5 gap-y-0.5 text-caption text-[var(--gosslan-text-2)]">
                        <span class="max-w-[45%] truncate" :title="groupName(item)">{{ groupName(item) }}</span>
                        <span aria-hidden="true">·</span>
                        <span>{{ stageText(item) }}</span>
                        <template v-if="roleText(item)">
                          <span aria-hidden="true">·</span>
                          <span>{{ roleText(item) }}</span>
                        </template>
                        <template v-if="item.dueAt">
                          <span aria-hidden="true">·</span>
                          <span
                            :class="overdue(item)
                              ? 'font-medium text-[var(--gosslan-danger-ink)]'
                              : item.dueAt === localToday()
                                ? 'text-[var(--gosslan-warning-text-ink)]'
                                : ''"
                          >
                            {{ dueLabel(item) }}
                          </span>
                        </template>
                      </span>
                    </span>
                  </button>
                  <PrimaryBtn
                    v-if="s.key === 'takeover'"
                    size="xs"
                    shrink
                    :disabled="!!takingId"
                    :aria-label="`${t('todo.myTasks.take')}: ${item.title || t('todo.untitled')}`"
                    @click="take(item)"
                  >
                    {{ takingId === item.todoId ? t("todo.myTasks.taking") : t("todo.myTasks.take") }}
                  </PrimaryBtn>
                  <Icon name="chevron-right" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)] opacity-45" />
                </li>
              </ul>
            </section>

            <!-- 「我参与的」是被动视图：默认折叠，不和“现在要我做什么”抢位置。 -->
            <section v-if="participating.length > 0">
              <button
                type="button"
                class="tap-safe flex min-h-11 w-full items-center justify-between gap-2 rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)] px-3 py-2 text-left transition hover:bg-[var(--gosslan-hover)]"
                :aria-expanded="showParticipating"
                @click="showParticipating = !showParticipating"
              >
                <span class="text-meta font-medium text-[var(--gosslan-text)]">{{ t("todo.myTasks.participating") }}</span>
                <span class="flex items-center gap-1.5 text-caption tabular-nums text-[var(--gosslan-text-2)]">
                  {{ participating.length }}
                  <Icon
                    :name="showParticipating ? 'chevron-down' : 'chevron-right'"
                    class="h-3.5 w-3.5 shrink-0"
                  />
                </span>
              </button>
              <ul
                v-if="showParticipating"
                class="mt-1.5 overflow-hidden rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)]"
              >
                <li
                  v-for="(item, idx) in participating"
                  :key="`${item.convId}:${item.todoId}`"
                  class="relative flex min-h-11 items-center gap-2 px-3 transition hover:bg-[var(--gosslan-hover)]"
                >
                  <div v-if="idx > 0" class="pointer-events-none absolute inset-x-3 top-0 h-px bg-[var(--gosslan-divider)]"></div>
                  <button
                    type="button"
                    class="tap-safe flex min-h-11 min-w-0 flex-1 items-center gap-2 py-2 text-left"
                    :aria-label="rowAriaLabel(item, { role: true, due: true })"
                    @click="openItem(item)"
                  >
                    <span class="min-w-0 flex-1">
                      <span
                        class="block truncate text-body text-[var(--gosslan-text)]"
                        :title="item.title || t('todo.untitled')"
                      >
                        {{ item.title || t("todo.untitled") }}
                      </span>
                      <span class="mt-0.5 flex flex-wrap items-center gap-x-1.5 gap-y-0.5 text-caption text-[var(--gosslan-text-2)]">
                        <span class="max-w-[45%] truncate" :title="groupName(item)">{{ groupName(item) }}</span>
                        <span aria-hidden="true">·</span>
                        <span>{{ stageText(item) }}</span>
                        <template v-if="roleText(item)">
                          <span aria-hidden="true">·</span>
                          <span>{{ roleText(item) }}</span>
                        </template>
                        <template v-if="item.dueAt">
                          <span aria-hidden="true">·</span>
                          <span :class="overdue(item) ? 'font-medium text-[var(--gosslan-danger-ink)]' : ''">
                            {{ dueLabel(item) }}
                          </span>
                        </template>
                      </span>
                    </span>
                    <Icon name="chevron-right" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)] opacity-45" />
                  </button>
                </li>
              </ul>
            </section>

            <section v-if="completed.length > 0">
              <button
                type="button"
                class="tap-safe flex min-h-11 w-full items-center justify-between gap-2 rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)] px-3 py-2 text-left transition hover:bg-[var(--gosslan-hover)]"
                :aria-expanded="showCompleted"
                @click="showCompleted = !showCompleted"
              >
                <span class="text-meta font-medium text-[var(--gosslan-text)]">{{ t("todo.myTasks.completed") }}</span>
                <span class="flex items-center gap-1.5 text-caption tabular-nums text-[var(--gosslan-text-2)]">
                  {{ t("todo.myTasks.completedCount", { n: completed.length }) }}
                  <Icon :name="showCompleted ? 'chevron-down' : 'chevron-right'" class="h-3.5 w-3.5 shrink-0" />
                </span>
              </button>
              <ul
                v-if="showCompleted"
                class="mt-1.5 overflow-hidden rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)]"
              >
                <li
                  v-for="(item, idx) in completed"
                  :key="`${item.convId}:${item.todoId}`"
                  class="relative flex min-h-11 items-center gap-2 px-3 transition hover:bg-[var(--gosslan-hover)]"
                >
                  <div v-if="idx > 0" class="pointer-events-none absolute inset-x-3 top-0 h-px bg-[var(--gosslan-divider)]"></div>
                  <button
                    type="button"
                    class="tap-safe flex min-h-11 min-w-0 flex-1 items-center gap-2 py-2 text-left"
                    :aria-label="rowAriaLabel(item)"
                    @click="openItem(item)"
                  >
                    <span class="min-w-0 flex-1">
                      <span
                        class="block truncate text-body text-[var(--gosslan-text-2)]"
                        :title="item.title || t('todo.untitled')"
                      >
                        {{ item.title || t("todo.untitled") }}
                      </span>
                      <span class="mt-0.5 flex flex-wrap items-center gap-x-1.5 gap-y-0.5 text-caption text-[var(--gosslan-text-2)]">
                        <span class="max-w-[45%] truncate" :title="groupName(item)">{{ groupName(item) }}</span>
                        <span aria-hidden="true">·</span>
                        <span>{{ stageText(item) }}</span>
                      </span>
                    </span>
                    <Icon name="chevron-right" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)] opacity-45" />
                  </button>
                </li>
              </ul>
            </section>
          </div>
        </OverlayScroll>
      </template>
    </BaseModal>
  </div>
</template>
