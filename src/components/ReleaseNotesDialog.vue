<script setup lang="ts">
/**
 * 升级说明弹窗：展示当前版本及历史版本更新正文。
 * 正文随界面语言：中文用 CHANGELOG.md，英文优先 releaseNotesEn.ts，缺英文节逐节回退中文。
 * 多版本按节分别交给 MarkdownText（唯一 v-html 落点）渲染，避免拼成巨型 source。
 */
import { computed, nextTick, ref, watch } from "vue";
import BaseModal from "@/components/BaseModal.vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import MarkdownText from "@/components/ui/MarkdownText.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import { useAppStore } from "@/stores/useAppStore";
import { currentLocale, t } from "@/i18n";
import { parseReleaseNotes, pickReleaseNotes, type ReleaseNoteSection } from "@/utils/releaseNotes";
import { CHANGELOG_RAW } from "@/data/releaseNotesSource";
import { EN_CHANGELOG } from "@/data/releaseNotesEn";

const props = withDefaults(
  defineProps<{
    open: boolean;
    /** 需要展示的版本（新→旧）。缺省时：showHistory=true 展示全部可用版本，否则仅 currentVersion。 */
    versions?: string[];
    currentVersion: string;
    autoMode?: boolean;
    showHistory?: boolean;
  }>(),
  { versions: undefined, autoMode: false, showHistory: false },
);
const emit = defineEmits<{ (e: "close"): void }>();

const app = useAppStore();

const zhSections = parseReleaseNotes(CHANGELOG_RAW);
const enSections = parseReleaseNotes(EN_CHANGELOG);
const localized = computed<ReleaseNoteSection[]>(() =>
  pickReleaseNotes(zhSections, enSections, currentLocale() === "en-US" ? "en-US" : "zh-CN"),
);
const availableVersions = computed(() => localized.value.map((s) => s.version));

const installs = computed<ReleaseNoteSection[]>(() => {
  const map = new Map(localized.value.map((s) => [s.version, s]));
  const wanted =
    props.versions && props.versions.length > 0
      ? props.versions
      : props.showHistory
        ? availableVersions.value
        : [props.currentVersion];
  return wanted.map((v) => map.get(v)).filter((s): s is ReleaseNoteSection => !!s);
});

const activeVersion = ref("");
const activeSection = computed<ReleaseNoteSection | null>(
  () => installs.value.find((s) => s.version === activeVersion.value) ?? installs.value[0] ?? null,
);
const title = computed(() =>
  props.autoMode ? t("releaseNotes.titleAuto", { version: props.currentVersion }) : t("releaseNotes.title"),
);

watch(
  [() => props.open, () => props.versions?.join(","), () => currentLocale()],
  () => {
    if (!props.open) return;
    if (!installs.value.some((s) => s.version === activeVersion.value)) {
      activeVersion.value = installs.value[0]?.version ?? "";
    }
  },
  { immediate: true },
);

const mobileScroll = ref<HTMLElement | null>(null);
const bodyScroll = ref<InstanceType<typeof OverlayScroll> | null>(null);

function pickVersion(version: string) {
  if (version === activeVersion.value) return;
  activeVersion.value = version;
  // 切换版本回到正文顶部：高度固定后滚动位置不该继承上一版的阅读进度。
  void nextTick(() => bodyScroll.value?.scrollToTop());
  void nextTick(() => { if (mobileScroll.value) mobileScroll.value.scrollTop = 0; });
}
</script>

<template>
  <BaseModal
    :open="open"
    :title="title"
    width="max-w-lg"
    :fullscreen="app.isMobile"
    :contained="app.isMobile"
    @close="emit('close')"
  >
    <!-- 定高窗口（2026-12-17 用户反馈「切版本高度会跳」）：
         桌面端给固定内容高度（随视口收缩但**不随正文长短变化**），版本页签与版本信息固定，
         只有正文区域滚动；内容少时正文仍从顶部起排，下面留稳定空白，整张卡片高度不变。
         移动端整屏天然定高：根节点吃满剩余高度，同样只让正文滚。 -->
    <div
      class="flex min-h-0 flex-col gap-3"
      :class="app.isMobile
        ? 'min-h-0 flex-1 px-[var(--gosslan-scroll-inset)]'
        : 'h-[min(360px,calc(100vh-240px))]'"
    >
      <div v-if="installs.length === 0" class="flex flex-1 items-center justify-center py-4 text-body text-[var(--gosslan-text-2)]">
        {{ t("releaseNotes.empty") }}
      </div>
      <template v-else>
        <div
          v-if="installs.length > 1"
          class="flex shrink-0 gap-1.5"
          :class="app.isMobile ? 'overflow-x-auto' : 'flex-wrap'"
          role="tablist"
          :aria-label="t('releaseNotes.history')"
        >
          <button
            v-for="s in installs"
            :key="s.version"
            type="button"
            role="tab"
            :aria-selected="activeSection?.version === s.version"
            :aria-current="activeSection?.version === s.version ? 'true' : undefined"
            class="tap-safe shrink-0 coarse:min-h-11 rounded-full border px-2.5 py-1 text-meta transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[var(--gosslan-focus-ring)]"
            :class="activeSection?.version === s.version
              ? 'border-transparent bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]'
              : 'border-[var(--gosslan-border)] text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
            @click="pickVersion(s.version)"
          >
            v{{ s.version }}
          </button>
        </div>
        <div v-if="activeSection" class="flex min-h-0 flex-1 flex-col gap-2">
          <div class="flex shrink-0 flex-wrap items-baseline gap-x-2 text-meta text-[var(--gosslan-text-2)]">
            <span class="font-medium text-[var(--gosslan-text)]">v{{ activeSection.version }}</span>
            <span>{{ t("releaseNotes.releasedAt", { date: activeSection.date }) }}</span>
            <span
              v-if="activeSection.version === currentVersion"
              class="rounded-full bg-[var(--gosslan-primary-light)] px-2 py-0.5 text-caption text-[var(--gosslan-accent-ink)]"
            >
              {{ t("releaseNotes.current") }}
            </span>
          </div>
          <div v-if="app.isMobile" ref="mobileScroll"
            class="min-h-0 flex-1 touch-pan-y overflow-y-auto overscroll-contain pb-3"
            @touchmove.stop.passive>
            <MarkdownText :source="activeSection.body" />
          </div>
          <template v-else>
            <OverlayScroll ref="bodyScroll" class="min-h-0 flex-1">
              <div class="pb-1">
                <MarkdownText :source="activeSection.body" />
              </div>
            </OverlayScroll>
          </template>
        </div>
      </template>
    </div>
    <template #footer>
      <div class="flex justify-end">
        <PrimaryBtn @click="emit('close')">
          {{ installs.length > 1 || autoMode ? t("releaseNotes.know") : t("releaseNotes.close") }}
        </PrimaryBtn>
      </div>
    </template>
  </BaseModal>
</template>
