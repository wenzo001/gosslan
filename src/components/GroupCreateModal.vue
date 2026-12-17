<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import SearchField from "@/components/ui/SearchField.vue";
import HighlightText from "@/components/ui/HighlightText.vue";
import { t } from "@/i18n";
import { computed, ref, watch } from "vue";
import { useRouter } from "vue-router";
import { pushRoute } from "@/router/navigation";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import BaseModal from "@/components/BaseModal.vue";
import { useSubmitGuard } from "@/composables/useSubmitGuard";
import { useImeEnterGuard } from "@/composables/useImeEnterGuard";
import { groupNameSchema, MAX_GROUP_NAME_CHARS } from "@/utils/validation";
import { pinyinMatch } from "@/utils/pinyinMatch";
import CharCounter from "@/components/ui/CharCounter.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import Spinner from "@/components/ui/Spinner.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import AvatarBox from "@/components/ui/AvatarBox.vue";

const props = defineProps<{ open: boolean }>();
const emit = defineEmits<{ (e: "close"): void }>();

const app = useAppStore();
const router = useRouter();
const chat = useChatStore();
const name = ref("");
const selected = ref<string[]>([]);
const friendQuery = ref("");
/** 建群是在途提交只放行一次：双击不会建出两个群。 */
const { busy: creating, run: runCreate } = useSubmitGuard();
const ime = useImeEnterGuard();

watch(
  () => props.open,
  (v) => {
    if (v) {
      name.value = "";
      selected.value = [];
      friendQuery.value = "";
      void chat.refreshFriends();
    }
  },
);

/**
 * 好友列表的读取三态：未读到过 ⇒ loading，失败且无旧名单 ⇒ error，
 * 读到过 ⇒ 列表（空就是真的空，不是"还没读"）。旧名单在手时不因刷新失败而清空。
 */
const friendsState = computed<"loading" | "error" | "empty" | "ready">(() => {
  if (chat.friends.length > 0) return "ready";
  if (chat.friendsError) return "error";
  if (!chat.friendsLoaded) return "loading";
  return "empty";
});
const selectedSet = computed(() => new Set(selected.value));
// 已有搜索词时不能因为好友数变少就把输入框藏掉：过滤仍会生效，用户却无法清空。
const showFriendSearch = computed(() => chat.friends.length > 6 || friendQuery.value.trim().length > 0);
const filteredFriends = computed(() => {
  const k = friendQuery.value.trim().toLowerCase();
  if (!k) return chat.friends;
  return chat.friends.filter(
    (f) => pinyinMatch(f.nickname, k) || f.device_id.toLowerCase().includes(k),
  );
});

function toggle(id: string) {
  const i = selected.value.indexOf(id);
  if (i >= 0) selected.value.splice(i, 1);
  else selected.value.push(id);
}

async function create() {
  const parsed = groupNameSchema.safeParse(name.value);
  if (!parsed.success) {
    // 报**实际违反的那条**：超长过去也被说成"请输入群名称"（原因说错了）。
    const issue = parsed.error.issues[0];
    app.toast(t(issue ? issue.message : "group.toast.nameEmpty", { max: MAX_GROUP_NAME_CHARS }), "error");
    return;
  }
  if (selected.value.length === 0) {
    app.toast(t("group.toast.noMember"), "error");
    return;
  }
  // 双击/重复点击只会发一次 createGroup（校验在拿到提交权之前做，不占着 busy）。
  await runCreate(async () => {
    try {
      const g = await chat.createGroup(parsed.data, selected.value);
      app.toast(t("group.toast.created", { name: g.name }), "success");
      // 「打开会话」的入口一律是两步：store + 路由（`navState` 由路由现算，只写 store 的话
      // 站在收藏/联系人那一屏就看不见换屏）。与 TaskCenter / ConversationList 同一口径。
      chat.openConversation(`group:${g.id}`);
      try {
        // ⚠️ 关弹窗必须排在导航落地之后：`BaseModal` 默认那层返回键在释放时会 `history.back()`，
        //   而 Vue 的 watcher 早于 vue-router 写历史条目 ⇒ 先关会把刚进来的群聊页原路退回
        //   （负责人 2026-10-26 在任务中心实报的那格，同一族；修见 `TaskCenter.openConversation`）。
        await pushRoute(router, { name: "conversation", params: { convId: `group:${g.id}` } });
      } finally {
        emit("close");
      }
    } catch (e) {
      app.toastError(e, t("group.toast.createFail"));
    }
  });
}
</script>

<template>
  <BaseModal :open="open" :title="t('group.create.title')" @close="emit('close')">
    <div class="space-y-4">
      <div>
        <div class="mb-1.5 flex items-baseline justify-between gap-2">
          <label for="group-create-name" class="text-body font-medium text-[var(--gosslan-text)]">{{ t("group.name") }}</label>
          <CharCounter :text="name" :max="MAX_GROUP_NAME_CHARS" />
        </div>
        <input
          id="group-create-name"
          v-model="name"
          class="gosslan-field h-10 w-full px-3 py-1.5 text-body outline-none"
          :placeholder="t('group.namePlaceholder')"
          :aria-label="t('group.name')"
          :maxlength="MAX_GROUP_NAME_CHARS"
          enterkeyhint="done"
          @keydown.enter="ime.enter(create, $event)"
          @compositionstart="ime.onStart"
          @compositionend="ime.onEnd"
        />
      </div>

      <div>
        <div class="mb-1.5 flex items-baseline justify-between gap-2">
          <span class="text-body font-medium text-[var(--gosslan-text)]">{{ t("group.selectMembers") }}</span>
          <span v-if="selected.length" class="text-meta text-[var(--gosslan-accent-ink)]" aria-live="polite">
            {{ t("group.selectedCount", { n: selected.length }) }}
          </span>
        </div>
        <SearchField
          v-if="showFriendSearch"
          v-model="friendQuery"
          class="mb-2 w-full"
          :placeholder="t('group.searchMembers')"
          :aria-label="t('group.searchMembers')"
        />
        <OverlayScroll class="gosslan-scroll max-h-56 rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-divider)]">
          <StateBlock
            v-if="friendsState === 'loading'"
            kind="loading"
            compact
            :title="t('group.loadingFriends')"
          />
          <StateBlock
            v-else-if="friendsState === 'error'"
            kind="error"
            compact
            :title="t('group.create.loadFail')"
            :detail="chat.friendsError || ''"
            :retry-label="t('common.retry')"
            @retry="chat.refreshFriends()"
          />
          <StateBlock
            v-else-if="friendsState === 'empty'"
            kind="empty"
            compact
            :title="t('group.noFriends')"
          />
          <StateBlock
            v-else-if="filteredFriends.length === 0"
            kind="empty"
            compact
            :title="t('group.noMatchFriends')"
          />
          <div v-else class="space-y-0.5 p-1">
            <!-- 选择行必须是**真按钮**：`div @click` 触屏/鼠标能用，键盘 Tab 不到、回车没反应，
                 读屏也只会念成一段普通文本。`aria-pressed` 表达"选中/未选中"开关语义。 -->
            <button
              v-for="f in filteredFriends"
              :key="f.device_id"
              type="button"
              class="flex min-h-11 w-full cursor-pointer items-center gap-2.5 rounded-[var(--gosslan-radius-md)] px-2 py-2 text-left transition hover:bg-[var(--gosslan-hover)]"
              :class="selectedSet.has(f.device_id) ? 'bg-[var(--gosslan-primary-light)]' : ''"
              :aria-pressed="selectedSet.has(f.device_id)"
              @click="toggle(f.device_id)"
            >
              <span
                class="flex h-[18px] w-[18px] shrink-0 items-center justify-center rounded-[var(--gosslan-radius-xs)] border transition"
                :class="selectedSet.has(f.device_id)
                  ? 'border-[var(--gosslan-primary)] bg-[var(--gosslan-primary-active)]'
                  : 'border-[var(--gosslan-field-border)] bg-[var(--gosslan-field)]'"
                aria-hidden="true"
              >
                <Icon
                  v-if="selectedSet.has(f.device_id)"
                  name="check"
                  class="h-3 w-3 text-[var(--gosslan-on-primary)]"
                />
              </span>
              <AvatarBox class="h-8 w-8" :id="f.device_id" :src="f.avatar" />
              <span class="min-w-0 flex-1 truncate text-body text-[var(--gosslan-text)]" :title="f.nickname"><HighlightText :text="f.nickname" :keyword="friendQuery" /></span>
              <span class="shrink-0 text-meta text-[var(--gosslan-text-2)]">{{ f.online ? t("common.online") : t("common.offline") }}</span>
            </button>
          </div>
        </OverlayScroll>
      </div>
    </div>

    <template #footer>
      <div class="space-y-2">
        <p class="text-caption leading-relaxed text-[var(--gosslan-text-2)]">{{ t("group.create.hint") }}</p>
        <PrimaryBtn
          size="large"
          class="w-full"
          :disabled="selected.length === 0 || !name.trim() || creating"
          @click="create"
        >
          <Spinner v-if="creating" size-class="h-4 w-4" decorative />
          {{ creating ? t("group.creating") : t("common.createGroup") }}
        </PrimaryBtn>
      </div>
    </template>
  </BaseModal>
</template>
