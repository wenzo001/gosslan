<script setup lang="ts">
import { t } from "@/i18n";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import SearchField from "@/components/ui/SearchField.vue";
import HighlightText from "@/components/ui/HighlightText.vue";
import { computed, ref, watch } from "vue";
import { INPUT_DEFER_MS } from "@/utils/defer";
import { refDebounced } from "@vueuse/core";
import { useChatStore } from "@/stores/useChatStore";
import { MAX_LIST_FILTER_KEYWORD_CHARS } from "@/utils/validation";
import { pinyinMatch } from "@/utils/pinyinMatch";
import BaseModal from "@/components/BaseModal.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import type { MsgKind } from "@/types";
import AvatarBox from "@/components/ui/AvatarBox.vue";

const props = defineProps<{
  open: boolean;
  /** 转发的消息类型（决定预览文案）。 */
  kind: MsgKind;
  /** 预览片段（截断后）。 */
  snippet: string;
  /**
   * 待转发的条数。`> 1` 即"多选批量转发"。
   *
   * 批量时**转发方式由调用方预先定好**（见下面的 `mode`）：多选操作条上直接是
   * 「逐条转发 / 合并转发」两个按钮（用户 2026-09-21：「不要先转发再选合并转发还是逐条转发」）。
   */
  count?: number;
  /** 预先指定转发方式，仍须确认接收人。 */
  mode?: "per-message" | "merged";
  /**
   * 提交中：锁定确认按钮与关闭（取消/Esc/遮罩），保证一次确认只触发一次 pick。
   * 失败后由父组件复位为 false（弹窗保持打开、已选目标仍保留），用户可重试或改选。
   */
  busy?: boolean;
  /** 提交失败原因（父级传入，弹窗内 aria-live 展示；成功时父级关闭弹窗）。 */
  error?: string;
}>();
const emit = defineEmits<{
  (e: "close"): void;
  (e: "pick", convId: string, mode: "per-message" | "merged"): void;
}>();

/** 是否多选批量转发。 */
const multi = computed(() => (props.count ?? 0) > 1);
/** 批量、且调用方**没**给方式 ⇒ 才需要"先选会话再选方式"（见 `mode`）。 */
const needsModeChoice = computed(() => multi.value && !props.mode);
/** 多选时选中的目标会话（未选中时底部两个按钮不可点）。 */
const picked = ref<string | null>(null);
// 每次打开都清空选择：上一轮的选中态留到下一轮会让"点了转发直接发出去"。
// 关闭/重开时才清 picked；emit 之后不清，失败保留弹窗时已选目标仍在。
const locked = ref(false);
watch(
  () => props.open,
  () => {
    picked.value = null;
    locked.value = false;
    keyword.value = "";
  },
);
// 父级把 busy 复位为 false（失败）或给出错误后，允许同一目标再次确认（重试）。
watch(
  () => props.busy,
  (busy) => { if (!busy) locked.value = false; },
);
watch(
  () => props.error,
  (error) => { if (error) locked.value = false; },
);

function confirmForward(mode: "per-message" | "merged") {
  // 同步 latch + busy 双重闸：双击/连点只 emit 一次（父级异步 busy 还没回来也拦得住）。
  if (props.busy || locked.value) return;
  const target = selected.value;
  if (!target) return;
  locked.value = true;
  emit("pick", target.id, mode);
}

/** 提交中不吃关闭（Esc/遮罩/✕/取消都由这里统一拦下），避免请求还在飞把弹窗关了。 */
function requestClose() {
  if (props.busy) return;
  emit("close");
}

const chat = useChatStore();
const selected = computed(() => chat.conversations.find(c => c.id === picked.value));
const keyword = ref("");
/** 延迟镜像：过滤会话列表用（连发粘贴时避免每个字符重渲染整列，见 utils/defer.ts 说明）。 */
const query = refDebounced(keyword, INPUT_DEFER_MS);

const filtered = computed(() => {
  const kw = query.value.trim();
  if (!kw) return chat.conversations;
  return chat.conversations.filter((c) => pinyinMatch(c.name, kw));
});

// 穷举所有 MsgKind：新增 kind 时这里会编译报错，逼你决定它的展示文案 ——
// 比运行期回落到「消息」两个字更容易发现遗漏。
const KIND_LABELS: Record<MsgKind, string> = {
  text: t("common.text"),
  code: t("common.code"),
  image: t("common.image"),
  file: t("common.file"),
  system: t("common.system"),
  // 静默事件（表情回应）不该出现在转发列表里；给个中性文案兜底，
  // 真正的拦截在转发入口（不在时间线上渲染，就没有转发菜单可点）。
  reaction: t("msg.reactionMore"),
  recall: t("msg.recall"),
  render: t("msg.renderAsText"),
  recalled: t("msg.recalled"),
  // 静默事件：不在时间线上渲染，就不会有转发入口。给中性文案兜底。
  pin: t("msg.pin"),
  announcement: t("group.announce"),
  announcement_delete: t("group.announce"),
  todo: t("todo.title"),
  todo_update: t("todo.title"),
  // 静默事件：任务详情回复不进时间线、没有转发入口，中性文案兜底。
  todo_reply: t("todo.repliesTitle"),
  poll: t("poll.title"),
  poll_vote: t("poll.title"),
  merge: t("merge.title"),
  // 静默事件：不进时间线、没有转发入口，中性文案兜底。
  remind: t("msg.remind"),
  remind_ack: t("msg.remindAck"),
};
const kindLabel = computed(() => KIND_LABELS[props.kind] ?? t("msg.message"));
</script>

<template>
  <BaseModal :open="open" :title="t('msg.forwardTo')" @close="requestClose">
    <div class="space-y-3">
      <!-- 引用预览：多选时换成"已选 N 条"（逐条内容不适合塞进一行预览） -->
      <div class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-hover)] px-3 py-2 text-meta text-[var(--gosslan-text-2)]">
        <template v-if="multi">
          <span class="align-middle">{{ t("multi.forwardPreview", { n: props.count ?? 0 }) }}</span>
        </template>
        <template v-else>
          <span class="mr-1 rounded-[var(--gosslan-radius-xs)] bg-[var(--gosslan-panel)] px-1.5 py-0.5 text-caption text-[var(--gosslan-text)]">{{ kindLabel }}</span>
          <span class="align-middle"><HighlightText :text="snippet" emoji /></span>
        </template>
      </div>

      <SearchField
        v-model="keyword"
        class="w-full"
        :maxlength="MAX_LIST_FILTER_KEYWORD_CHARS"
        :placeholder="t('msg.searchConversation')"
        :aria-label="t('msg.searchConversation')"
      />

      <OverlayScroll class="gosslan-scroll max-h-64 select-none">
        <!-- 选中态用**内缩**环（ring-inset）：Tailwind 的 ring 默认画在元素**外面**，
             而本行在 `overflow-y-auto` 的滚动容器里 —— 外扩的 1px 会被容器裁掉左右两边
             （`overflow-y: auto` 会把 `overflow-x` 一并算成 auto），上下则压到相邻的 52px 行上，
             看着就是"描边串行"（用户 2026-09-17 报的选中态 UI bug）。 -->
        <button
          v-for="c in filtered"
          :key="c.id"
          class="flex h-[52px] w-full items-center gap-3 rounded-[var(--gosslan-radius-md)] px-2 text-left transition"
          :class="[
            picked === c.id ? 'bg-[var(--gosslan-hover)] ring-1 ring-inset ring-[var(--gosslan-primary-ring)]' : 'hover:bg-[var(--gosslan-hover)]',
            // 多选时点会话只是**选中目标**（模式在底部两个按钮上选），不再立即转发
            multi ? 'cursor-pointer' : '',
          ]"
          :aria-pressed="picked === c.id"
          :disabled="busy"
          @click="!busy && (picked = c.id)"
        >
          <span
            v-if="c.kind === 'group'"
            class="flex h-9 w-9 shrink-0 items-center justify-center rounded-[var(--gosslan-avatar-radius)] bg-[var(--gosslan-rail-active)] text-meta text-[var(--gosslan-text-2)]"
          >
            {{ t("common.group") }}
          </span>
          <AvatarBox v-else class="h-9 w-9 shrink-0 text-body" :id="c.id" :src="c.avatar" />
          <span class="min-w-0 flex-1 truncate text-body text-[var(--gosslan-text)]" :title="c.name"><HighlightText :text="c.name" :keyword="query" /></span>
        </button>
        <StateBlock v-if="filtered.length === 0" kind="empty" compact :title="t('msg.noMatch')" />
      </OverlayScroll>

      <p v-if="selected" class="break-words text-meta" aria-live="polite">
        {{ t("msg.forwardTo") }} · {{ selected.kind === "group" ? t("common.group") : "" }} {{ selected.name }}
      </p>
      <p v-if="busy" class="text-meta text-[var(--gosslan-text-2)]" role="status" aria-live="polite">
        {{ t("msg.forwardPending") }}
      </p>
      <p v-if="error" class="break-words text-meta text-[var(--gosslan-danger-ink)]" role="alert">
        {{ error }}
      </p>
      <div class="flex justify-end gap-2">
        <SecondaryBtn v-if="needsModeChoice" size="large" :disabled="!selected || busy" @click="confirmForward('per-message')">
          {{ t("multi.forwardPerMessage") }}
        </SecondaryBtn>
        <PrimaryBtn v-if="needsModeChoice" size="large" :disabled="!selected || busy" @click="confirmForward('merged')">
          {{ t("multi.forwardMerged") }}
        </PrimaryBtn>
        <PrimaryBtn v-else size="large" :disabled="!selected || busy" @click="confirmForward(mode ?? 'per-message')">
          {{ busy ? t("msg.forwardPending") : t("msg.confirmForward") }}
        </PrimaryBtn>
      </div>
    </div>
  </BaseModal>
</template>
