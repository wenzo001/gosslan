<script setup lang="ts">
/**
 * 升级说明弹窗：展示当前版本及历史版本更新正文。
 * 正文随界面语言：中文用 CHANGELOG.md，英文优先 releaseNotesEn.ts，缺英文节逐节回退中文。
 * 多版本按节分别交给 MarkdownText（唯一 v-html 落点）渲染，避免拼成巨型 source。
 */
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import BaseModal from "@/components/BaseModal.vue";
import MarkdownText from "@/components/ui/MarkdownText.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import { useAppStore } from "@/stores/useAppStore";
import { t } from "@/i18n";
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
const { locale } = useI18n();

const zhSections = parseReleaseNotes(CHANGELOG_RAW);
const enSections = parseReleaseNotes(EN_CHANGELOG);
const localized = computed<ReleaseNoteSection[]>(() =>
  pickReleaseNotes(zhSections, enSections, locale.value === "en-US" ? "en-US" : "zh-CN"),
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
  [() => props.open, () => props.versions?.join(","), () => locale.value],
  () => {
    if (!props.open) return;
    if (!installs.value.some((s) => s.version === activeVersion.value)) {
      activeVersion.value = installs.value[0]?.version ?? "";
    }
  },
  { immediate: true },
);

function pickVersion(version: string) {
  activeVersion.value = version;
}
</script>

<template>
  <BaseModal
    :open="open"
    :title="title"
    width="max-w-lg"
    :fullscreen="app.isMobile"
    @close="emit('close')"
  >
    <div class="space-y-3 px-[var(--gosslan-scroll-inset)]">
      <div v-if="installs.length === 0" class="py-4 text-body text-[var(--gosslan-text-2)]">
        {{ t("releaseNotes.empty") }}
      </div>
      <template v-else>
        <div
          v-if="installs.length > 1"
          class="flex flex-wrap gap-1.5"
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
            class="tap-safe rounded-full border px-2.5 py-1 text-meta transition focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[var(--gosslan-focus-ring)]"
            :class="activeSection?.version === s.version
              ? 'border-transparent bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]'
              : 'border-[var(--gosslan-border)] text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
            @click="pickVersion(s.version)"
          >
            v{{ s.version }}
          </button>
        </div>
        <div v-if="activeSection" class="space-y-2 pb-1">
          <div class="flex flex-wrap items-baseline gap-x-2 text-meta text-[var(--gosslan-text-2)]">
            <span class="font-medium text-[var(--gosslan-text)]">v{{ activeSection.version }}</span>
            <span>{{ t("releaseNotes.releasedAt", { date: activeSection.date }) }}</span>
            <span
              v-if="activeSection.version === currentVersion"
              class="rounded-full bg-[var(--gosslan-primary-light)] px-2 py-0.5 text-caption text-[var(--gosslan-accent-ink)]"
            >
              {{ t("releaseNotes.current") }}
            </span>
          </div>
          <MarkdownText :source="activeSection.body" />
        </div>
      </template>
      <div
        v-if="app.isMobile"
        class="sticky bottom-0 z-10 mt-3 flex justify-end bg-[var(--gosslan-app-bg)] pb-1 pt-2"
      >
        <PrimaryBtn @click="emit('close')">
          {{ installs.length > 1 || autoMode ? t("releaseNotes.know") : t("releaseNotes.close") }}
        </PrimaryBtn>
      </div>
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
