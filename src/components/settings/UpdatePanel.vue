<script setup lang="ts">
import { computed, ref, watch } from "vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import Spinner from "@/components/ui/Spinner.vue";
import ConfirmDialog from "@/components/ui/ConfirmDialog.vue";
import MarkdownText from "@/components/ui/MarkdownText.vue";
import { t } from "@/i18n";
import type { UpdaterErrorCode, UpdaterState } from "@/updater/service";
// 字节格式化的唯一家（审计 P2 #35）：这里曾有一份口径不同的私有实现（KB 取整、没有 GB 档）。
import { formatBytes } from "@/utils/format";

const props = defineProps<{ state: UpdaterState; supported: boolean }>();
const emit = defineEmits<{
  (e: "check"): void;
  (e: "download"): void;
  (e: "cancel"): void;
  (e: "install"): void;
  (e: "dismiss"): void;
  /** 切换清单/安装包来源：后端只挂那一个端点，随后整包重下。 */
  (e: "switch-source", source: string): void;
}>();

const confirming = ref(false);
/**
 * 用户已经点过「确认安装」，动作还在飞。
 *
 * 2026-11-08 用户直报：点了确认弹窗立刻消失，中间那段"复查版本 / 写安装包"完全没反馈。
 * 现在确认后弹窗**保持打开**并切 loading，只在两个时刻关：
 *   · `installing`（service 在调 `adapter.install()` **之前**就写这个相位 ⇒ 正好是重启前一刻）；
 *   · 复查发现更高版本（`available` + superseded）—— 结论已经落到卡片上，留着弹窗没有信息量。
 * 失败（`error`）**不关**：弹窗里直接给出可读的失败原因，而不是"消失 + 去别处找"。
 */
const installPending = ref(false);
watch(
  () => props.state.phase,
  (phase) => {
    if (phase === "installing" || phase === "up-to-date" || phase === "available") {
      confirming.value = false;
      installPending.value = false;
    } else if (phase === "error") {
      installPending.value = false;
    }
  },
);

const confirmBusy = computed(() => confirming.value && installPending.value && props.state.phase !== "error");
/** 弹窗内的失败原文（与状态行同一个词典，不另造一套措辞）。 */
const confirmError = computed(() =>
  confirming.value && props.state.phase === "error" ? t(errorKey.value) : "",
);

function onConfirm() {
  // 失败后这个键已经是「关闭」：只关框，不重试（重试在卡片上按失败位置给）。
  if (props.state.phase === "error") {
    confirming.value = false;
    installPending.value = false;
    return;
  }
  installPending.value = true;
  emit("install");
}

const progressPercent = computed<number | null>(() => {
  const { downloaded, total } = props.state;
  if (!total || total <= 0) return null;
  return Math.min(100, Math.round((downloaded / total) * 100));
});

const errorKey = computed(() => {
  const code: UpdaterErrorCode = props.state.error ?? "unknown";
  return `settings.updates.error.${code}`;
});

const canCheck = computed(
  () =>
    props.supported &&
    props.state.phase !== "downloading" &&
    props.state.phase !== "installing" &&
    props.state.phase !== "ready",
);

/** 来源文案只走 i18n，界面不拼机器码。unknown/空值回落到「自动」。 */
const SOURCE_LABELS: Record<string, string> = {
  auto: "settings.updates.sourceAuto",
  gitee: "settings.updates.sourceGitee",
  github: "settings.updates.sourceGithub",
  unknown: "settings.updates.sourceAuto",
};
const sourceText = computed(() =>
  t(SOURCE_LABELS[props.state.source] ?? "settings.updates.sourceAuto"),
);
/** 慢速或失败时把「换源」摆到明面上；平时只留一行来源说明。 */
const canOfferSwitch = computed(
  () => props.state.slow || props.state.phase === "error",
);
/**
 * 当前源已经是 Gitee 时，绝不提示「切换到 Gitee」——那是 2026-11-27 用户实测的 bug：
 * 点了「切 Gitee」还是失败，界面却继续让他切 Gitee。目标源永远指向**另一家**。
 */
const switchTarget = computed<"gitee" | "github">(() =>
  props.state.source === "gitee" ? "github" : "gitee",
);
const switchHintText = computed(() =>
  props.state.source === "gitee"
    ? t("settings.updates.giteeFailedHint")
    : t("settings.updates.slowHint"),
);
const switchButtonLabel = computed(() =>
  switchTarget.value === "gitee"
    ? t("settings.updates.switchToGitee")
    : t("settings.updates.switchToGithub"),
);

const showUpdateCard = computed(
  () =>
    props.state.info !== null &&
    (props.state.phase === "available" ||
      props.state.phase === "downloading" ||
      props.state.phase === "ready" ||
      props.state.phase === "error"),
);

const statusText = computed(() => {
  switch (props.state.phase) {
    case "checking":
      return t("settings.updates.checking");
    case "available":
      return t("settings.updates.available", { version: props.state.info?.version ?? "" });
    case "downloading":
      return t("settings.updates.downloading");
    case "ready":
      return t("settings.updates.ready");
    case "installing":
      return t("settings.updates.installing");
    case "up-to-date":
      return t("settings.updates.uptodate");
    case "error":
      return t(errorKey.value);
    default:
      return t("settings.updates.idle");
  }
});

const progressLabel = computed(() => {
  const { downloaded, total } = props.state;
  return total
    ? t("settings.updates.progress", { done: formatBytes(downloaded), total: formatBytes(total) })
    : t("settings.updates.progressUnknown", { done: formatBytes(downloaded) });
});

function formatDate(seconds: number | null | undefined): string {
  if (!seconds) return "";
  return new Date(seconds * 1000).toLocaleDateString();
}
</script>

<template>
  <div class="settings-card-row">
    <div class="flex items-start justify-between gap-3">
      <div class="min-w-0">
        <p class="text-body text-[var(--gosslan-text)]">
          {{ t("settings.updates.current", { version: state.currentVersion }) }}
        </p>
        <p
          class="mt-0.5 text-caption leading-relaxed text-[var(--gosslan-text-2)]"
          role="status"
          aria-live="polite"
        >
          {{ statusText }}
        </p>
      </div>
      <button
        v-if="canCheck"
        type="button"
        class="tap-safe inline-flex shrink-0 items-center gap-1.5 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-3 py-1.5 text-meta transition hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
        :disabled="state.phase === 'checking'"
        @click="emit('check')"
      >
        <Spinner v-if="state.phase === 'checking'" size-class="h-3.5 w-3.5" decorative />
        {{ t("settings.updates.check") }}
      </button>
    </div>

    <p v-if="!supported" class="mt-2 text-caption leading-relaxed text-[var(--gosslan-text-2)]">
      {{ t("settings.updates.mobile") }}
    </p>

    <!-- 更新来源：清单与安装包必须同源。三个按钮都是「重新查那一个端点 + 整包重下」，
         不提供只换包不换清单的半套切换（那种组合会被后端同源校验挡下）。 -->
    <div v-if="supported" class="mt-2 flex flex-wrap items-center gap-x-2 gap-y-1">
      <span class="text-caption text-[var(--gosslan-text-2)]" role="status" aria-live="polite">
        {{ t("settings.updates.source", { source: sourceText }) }}
      </span>
      <button
        v-for="src in ['auto', 'gitee', 'github']"
        :key="src"
        type="button"
        class="tap-safe rounded-[var(--gosslan-radius-md)] border px-2 py-0.5 text-meta transition hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
        :class="state.source === src
          ? 'border-[var(--gosslan-primary)] text-[var(--gosslan-accent-ink)]'
          : 'border-[var(--gosslan-border)] text-[var(--gosslan-text-2)]'"
        :disabled="state.phase === 'installing'"
        :aria-label="t('settings.updates.switchTo', { source: t(SOURCE_LABELS[src]) })"
        @click="emit('switch-source', src)"
      >
        {{ t(SOURCE_LABELS[src]) }}
      </button>
      <!-- 选了就记住：用户 2026-11-15「这个就是缓存下来，下次默认用那个对应的渠道去更新」。 -->
      <span class="text-caption text-[var(--gosslan-text-2)]">
        {{ t("settings.updates.sourceRemembered") }}
      </span>
    </div>

    <!-- 慢速/失败给的是「提醒 + 可点的换源」，不是偷偷把在飞的整包丢掉；
         换源永远由用户点，按钮目标指向**当前源之外**的那一家。 -->
    <p
      v-if="canOfferSwitch"
      class="mt-2 rounded-[var(--gosslan-radius-xs)] bg-[var(--gosslan-hover)] px-2 py-1.5 text-caption leading-relaxed text-[var(--gosslan-text)]"
      role="status"
      aria-live="polite"
    >
      {{ switchHintText }}
    </p>
    <button
      v-if="canOfferSwitch"
      type="button"
      class="tap-safe mt-2 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-2.5 py-1 text-meta text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
      @click="emit('switch-source', switchTarget)"
    >
      {{ switchButtonLabel }}
    </button>

    <div
      v-if="showUpdateCard"
      class="settings-card-inset mt-3 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] bg-[var(--gosslan-bg)]"
    >
      <p class="text-body font-medium text-[var(--gosslan-text)]">
        {{ t("settings.updates.available", { version: state.info?.version ?? "" }) }}
      </p>
      <p v-if="state.info?.publishedAt" class="mt-0.5 text-caption text-[var(--gosslan-text-2)]">
        {{ t("settings.updates.published", { date: formatDate(state.info.publishedAt) }) }}
      </p>
      <div v-if="state.phase === 'downloading'" class="mt-3">
        <div
          class="h-1.5 overflow-hidden rounded-full bg-[var(--gosslan-hover)]"
          role="progressbar"
          :aria-valuemin="0"
          :aria-valuemax="100"
          :aria-valuenow="progressPercent ?? undefined"
          :aria-label="t('settings.updates.downloading')"
        >
          <!-- 进度用 scaleX 而不是动 width（§14.6）：width 每帧都要重排，
               和同一屏里的其它传输进度条（ChatWindow / MessageFileBubble）口径一致。 -->
          <div
            v-if="progressPercent !== null"
            class="h-full origin-left rounded-full bg-[var(--gosslan-primary)] transition-transform duration-[var(--gosslan-duration-fade)] ease-[var(--gosslan-ease)]"
            :style="{ transform: `scaleX(${progressPercent / 100})` }"
          ></div>
          <div v-else class="h-full w-1/3 animate-none rounded-full bg-[var(--gosslan-primary)] opacity-60"></div>
        </div>
        <p class="mt-1 text-caption tabular-nums text-[var(--gosslan-text-2)]">
          {{ progressLabel }}
        </p>
      </div>

      <!-- 下载中途失败：说清已下多少、重试会从头开始（负责人 2026-10-29「下载到一半也要处理」）。 -->
      <p
        v-if="state.phase === 'error' && state.downloaded > 0"
        class="mt-2 text-caption leading-relaxed text-[var(--gosslan-text-2)]"
      >
        {{ t("settings.updates.halfDownloaded", { done: formatBytes(state.downloaded) }) }}
      </p>
      <!-- 装之前复查发现更高版本：手里那份已被丢弃，说清楚为什么又要重下。 -->
      <p
        v-if="state.notice === 'superseded'"
        class="mt-2 rounded-[var(--gosslan-radius-xs)] bg-[var(--gosslan-hover)] px-2 py-1.5 text-caption leading-relaxed text-[var(--gosslan-text)]"
      >
        {{ t("settings.updates.superseded", { version: state.info?.version ?? "" }) }}
      </p>

      <!-- 装之前先说清"会退出并重启"；点确认才真的安装（负责人 2026-10-29：改成弹窗提醒）。 -->
      <div v-if="state.phase !== 'installing'" class="mt-3 flex flex-wrap items-center gap-2">
        <button
          v-if="state.phase === 'available' || (state.phase === 'error' && state.info)"
          type="button"
          class="tap-safe rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-primary-active)] px-3 py-1.5 text-meta text-[var(--gosslan-on-primary)] transition hover:opacity-90"
          @click="emit('download')"
        >
          {{ state.phase === "error" ? t("settings.updates.retry") : t("settings.updates.download") }}
        </button>
        <button
          v-if="state.phase === 'downloading'"
          type="button"
          class="tap-safe rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-3 py-1.5 text-meta transition hover:bg-[var(--gosslan-hover)]"
          @click="emit('cancel')"
        >
          {{ t("settings.updates.cancel") }}
        </button>
        <button
          v-if="state.phase === 'ready'"
          type="button"
          class="tap-safe rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-primary-active)] px-3 py-1.5 text-meta text-[var(--gosslan-on-primary)] transition hover:opacity-90"
          @click="confirming = true"
        >
          {{ t("settings.updates.install") }}
        </button>
        <button
          v-if="state.phase !== 'downloading' && state.phase !== 'ready'"
          type="button"
          class="tap-safe rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-3 py-1.5 text-meta transition hover:bg-[var(--gosslan-hover)]"
          @click="emit('dismiss')"
        >
          {{ t("settings.updates.later") }}
        </button>
      </div>

      <!-- 更新说明放在操作按钮**之后**（2026-11-27 用户口径）：说明可以不看，
           不能为了看说明才滚到最下面才点得到下载/安装。说明自己 144px 内滚动。 -->
      <p v-if="state.info?.notes" class="mt-3 text-caption font-medium text-[var(--gosslan-text-2)]">
        {{ t("settings.updates.notes") }}
      </p>
      <!-- 说明是 Markdown（我们自己的 CHANGELOG 片段）⇒ 渲染成标题/列表/粗体，
           不再原样显示 `###` 与 `**`。内容来自网络 ⇒ `MarkdownText` 里过白名单消毒。 -->
      <OverlayScroll
        v-if="state.info?.notes"
        size="thin"
        class="mt-1 max-h-36"
      >
        <MarkdownText
          :source="state.info.notes"
          class="text-caption leading-relaxed text-[var(--gosslan-text-2)]"
        />
      </OverlayScroll>
    </div>

    <p v-if="state.phase === 'installing'" class="mt-2 flex items-center gap-1.5 text-caption text-[var(--gosslan-text-2)]">
      <Spinner size-class="h-3.5 w-3.5" decorative />
      {{ t("settings.updates.installing") }}
    </p>

    <!-- 2026-11-08：确认后**不立刻关**。busy 期间两键禁用、Esc/✕/遮罩都吞掉，
         直到 service 写 `installing`（真正重启前一刻）才关；失败则留在框里给出原因。 -->
    <ConfirmDialog
      :open="confirming"
      :title="t('settings.updates.install')"
      :confirm-label="state.phase === 'error' ? t('common.close') : t('settings.updates.confirm')"
      :danger="false"
      :busy="confirmBusy"
      :busy-label="t('settings.updates.installing')"
      @cancel="confirming = false"
      @confirm="onConfirm"
    >
      <p v-if="confirmError" class="text-body leading-relaxed text-[var(--gosslan-text)]" role="alert">
        {{ confirmError }}
      </p>
      <p v-else class="text-body leading-relaxed text-[var(--gosslan-text)]">
        {{ t("settings.updates.confirmInstall") }}
      </p>
      <p class="text-meta text-[var(--gosslan-text-2)]">{{ t("settings.updates.confirmNote") }}</p>
    </ConfirmDialog>
  </div>
</template>
