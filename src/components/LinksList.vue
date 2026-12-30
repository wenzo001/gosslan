<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
/**
 * 左栏「链接」视图：用户配置的外部链接列表 + 增 / 改 / 删（用户 2026-09-17）。
 *
 * 点某条链接 → 交给父级（`ResponsiveLayout`）在**独立窗口**里加载它
 * （窗口隔离、不授予远端页面任何命令权限，见 Rust `open_link_window`）。
 *
 * 数据只在主窗口用（左列），所以走独立命令而不是 `Settings` + `settings-changed`：
 * 后端能返回真实校验错误，用户不会"以为保存了"。校验口径在前端也有一份（`utils/externalLinks`）。
 */
import { computed, ref } from "vue";
import { useMutation, useQuery, useQueryClient } from "@tanstack/vue-query";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { useAppStore } from "@/stores/useAppStore";
import { useBackLayer } from "@/composables/useBackLayer";
import MobilePageFrame from "@/components/MobilePageFrame.vue";
import BaseModal from "@/components/BaseModal.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import Spinner from "@/components/ui/Spinner.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import CharCounter from "@/components/ui/CharCounter.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
import { detailText } from "@/composables/useErrorText";
import { useImeEnterGuard } from "@/composables/useImeEnterGuard";
import { api } from "@/api";
import { t } from "@/i18n";
import { saveLocalFile } from "@/utils/localFile";
import { copyText } from "@/utils/crashReport";
import { panelKey, panelQueryOptions } from "@/utils/panelQuery";
import {
  MAX_EXTERNAL_LINKS,
  MAX_LINK_NAME_CHARS,
  classifyRefreshFailure,
  createSingleFlight,
  describeLinkSource,
  isValidExternalUrl,
  summarizeImportPreview,
  validateLinkInput,
  type LinkSourceView,
} from "@/utils/externalLinks";
import type {
  ExternalLink,
  ExternalLinkImportPreview,
  ExternalLinkImportResult,
} from "@/types";

const props = defineProps<{ opening?: boolean; routeDriven?: boolean }>();
const emit = defineEmits<{
  (e: "open", link: ExternalLink): void;
  /** 移动端覆盖层返回（回到「我的」页）。桌面端内嵌时不会触发。 */
  (e: "back"): void;
}>();

const app = useAppStore();

/**
 * 读侧交给 Query（策略见 `utils/panelQuery`）：全局只有一份链接表、没有可分键的主体
 * ⇒ id 传空串，键就是 `["links",""]`。旧实现自己维护 `loading`/`loadError` + try/finally。
 */
const linksQuery = useQuery(
  panelQueryOptions<ExternalLink[]>("links", "", () => api.listExternalLinks()),
);
const links = computed(() => linksQuery.data.value ?? []);
/**
 * 「从网址导入」的来源（独立键）：链接固定保存，只有用户再次导入网址才会换。
 * 没有来源（从没导入过 / 只用文件导入）⇒ 界面不出现来源条与刷新键。
 */
const sourceQuery = useQuery(
  panelQueryOptions<string | null>("links", "source", () => api.getExternalLinksImportSource()),
);
const importSource = computed(() => sourceQuery.data.value ?? "");
/** 首帧与每次重拉都算「加载中」，与旧实现的 `loading` 同义。 */
const loading = computed(() => linksQuery.isFetching.value);
/** 首屏读失败才说「读失败」；有旧快照时保留上一次读数，不把整屏换成错误页。 */
const loadError = computed(() =>
  linksQuery.error.value && !linksQuery.data.value
    ? detailText(linksQuery.error.value)
    : "",
);

/** 当前草稿（`id === null` = 新增）。 */
const draft = ref<{ id: string | null; name: string; url: string } | null>(null);
/** 新增/编辑弹窗与导入弹窗各自独立：一个弹窗只干一件事（用户 2026-10-23）。 */
const dialogOpen = ref(false);
const importOpen = ref(false);
const urlImport = ref("");
/**
 * JSON 导入的预览确认（规则 3）：选择文件后先只读预览，用户确认才真正写库。
 * 删除只会发生在 `confirmImportFile`，取消 = 零写入。
 */
const previewOpen = ref(false);
const previewPath = ref("");
const previewData = ref<ExternalLinkImportPreview | null>(null);
const previewCounts = computed(() =>
  summarizeImportPreview(
    previewData.value ?? { added: [], updated: [], removed: [] },
  ),
);

/**
 * 三条写命令（增 / 改 / 删）后端都返回**整份数组** ⇒ 成功时直接写回读缓存，
 * 与旧实现「把返回值回填同一个 ref」同义，且不再多发一次 list 命令。
 * 三条共用一个 mutation ⇒ 一个 `isPending` 就是旧的 `saving`。
 */
type LinkWrite =
  | { kind: "add"; name: string; url: string }
  | { kind: "update"; id: string; name: string; url: string }
  | { kind: "remove"; id: string };

const FAIL_KEY = {
  add: "links.addFail",
  update: "links.updateFail",
  remove: "links.removeFail",
} as const;

const queryClient = useQueryClient();
const writeLink = useMutation({
  mutationFn: (v: LinkWrite): Promise<ExternalLink[]> => {
    if (v.kind === "add") return api.addExternalLink(v.name, v.url);
    if (v.kind === "update") return api.updateExternalLink(v.id, v.name, v.url);
    return api.removeExternalLink(v.id);
  },
  onSuccess: (data) => {
    queryClient.setQueryData(panelKey("links", ""), data);
  },
  onError: (e, v) => {
    app.toastError(e, t(FAIL_KEY[v.kind]));
  },
});
const saving = computed(() => writeLink.isPending.value);

// 移动端链接页是覆盖层下钻页。路由驱动时历史条目已经承担返回，再压一层会「返回两次」；
// 无 router 的探针挂载才用内部栈。
if (!props.routeDriven) {
  useBackLayer(
    () => app.isMobile,
    () => emit("back"),
  );
}

function startAdd() {
  draft.value = { id: null, name: "", url: "" };
  dialogOpen.value = true;
}
function startEdit(l: ExternalLink) {
  draft.value = { id: l.id, name: l.name, url: l.url };
  dialogOpen.value = true;
}
function closeDialog() {
  draft.value = null;
  dialogOpen.value = false;
}
function openImport() {
  // 预填当前来源：用户想换链接时直接改这一格即可，不用重新背一遍旧网址。
  urlImport.value = importSource.value;
  importOpen.value = true;
}
function closeImport() {
  urlImport.value = "";
  importOpen.value = false;
}

const ime = useImeEnterGuard();

function saveDraft() {
  const d = draft.value;
  if (!d || saving.value) return;
  if (!d.id && links.value.length >= MAX_EXTERNAL_LINKS) {
    app.toast(t("links.err.tooMany", { n: MAX_EXTERNAL_LINKS }), "error");
    return;
  }
  const err = validateLinkInput(d, links.value, d.id ?? undefined);
  if (err) {
    app.toast(t(`links.err.${err}`, { n: MAX_LINK_NAME_CHARS }), "error");
    return;
  }
  writeLink.mutate(
    d.id
      ? { kind: "update", id: d.id, name: d.name, url: d.url }
      : { kind: "add", name: d.name, url: d.url },
    {
      onSuccess: () => {
        draft.value = null;
        dialogOpen.value = false;
      },
    },
  );
}

function remove(l: ExternalLink) {
  writeLink.mutate({ kind: "remove", id: l.id });
}

// ---------------- JSON 导入 / 导出 ----------------

const transferBusy = ref<"" | "export" | "file" | "url">("");

function applyImport(res: ExternalLinkImportResult) {
  queryClient.setQueryData(panelKey("links", ""), res.links);
  const parts: string[] = [];
  if (res.added > 0) parts.push(t("links.importAdd", { n: res.added }));
  if (res.updated > 0) parts.push(t("links.importUpdate", { n: res.updated }));
  if (res.removed > 0) parts.push(t("links.importRemove", { n: res.removed }));
  let text = parts.length
    ? t("links.importDone", { summary: parts.join(" · ") })
    : t("links.importNothing");
  if (res.invalid > 0) text += ` · ${t("links.importInvalid", { n: res.invalid })}`;
  app.toast(text, parts.length ? "success" : "info");
}

async function exportLinks() {
  if (transferBusy.value) return;
  transferBusy.value = "export";
  let tempPath = "";
  try {
    tempPath = await api.exportExternalLinks();
    const done = await saveLocalFile(tempPath, "gosslan-links.json");
    if (done === "done") app.toast(t("links.exportDone"), "success");
  } catch (e) {
    app.toastError(e, t("links.exportReport"));
  } finally {
    if (tempPath) void api.cleanupExternalLinksExport(tempPath).catch(() => {});
    transferBusy.value = "";
  }
}

/** 选择文件 → **只预览**：不写库，把新增/更新/删除清单交给用户确认。 */
async function importFile() {
  if (transferBusy.value) return;
  try {
    const picked = await openDialog({
      multiple: false,
      directory: false,
      filters: [{ name: "JSON", extensions: ["json"] }],
    });
    const rawPath = Array.isArray(picked) ? picked[0] : picked;
    if (!rawPath) return;
    transferBusy.value = "file";
    const localPath = await api.importPickedFile(String(rawPath), "links.json");
    previewPath.value = localPath;
    previewData.value = await api.previewExternalLinksFile(localPath);
    importOpen.value = false;
    previewOpen.value = true;
  } catch (e) {
    previewPath.value = "";
    previewData.value = null;
    app.toastError(e, t("links.importReport"));
  } finally {
    transferBusy.value = "";
  }
}

function closePreview() {
  previewOpen.value = false;
  previewPath.value = "";
  previewData.value = null;
}

/** 用户在预览里点「确认导入」后才真正写库（删除也只在这一步发生）。 */
async function confirmImportFile() {
  if (transferBusy.value || !previewPath.value || !previewCounts.value.hasChanges) return;
  transferBusy.value = "file";
  try {
    applyImport(await api.importExternalLinksFile(previewPath.value));
    closePreview();
  } catch (e) {
    app.toastError(e, t("links.importReport"));
  } finally {
    transferBusy.value = "";
  }
}

async function importFromUrl() {
  if (transferBusy.value) return;
  const url = urlImport.value.trim();
  if (!isValidExternalUrl(url)) {
    app.toast(t("links.err.url"), "error");
    return;
  }
  transferBusy.value = "url";
  try {
    applyImport(await api.importExternalLinksFromUrl(url));
    // 后端已把来源落到设置里；这一句只是让界面立刻显示新来源（不必等下次重开）。
    void sourceQuery.refetch();
    closeImport();
  } catch (e) {
    app.toastError(e, t("links.importReport"));
  } finally {
    transferBusy.value = "";
  }
}

// ---------------- 固定来源的「刷新」 ----------------

/** 刷新进行中（按钮要同时显示文案「刷新中…」，不能只转圈）。 */
const refreshBusy = ref(false);
/** 刷新失败的页面内落点：来源条下方一行，带完整原因与原地重试；toast 只报结论（A1 修正）。 */
const refreshError = ref<ReturnType<typeof classifyRefreshFailure> | null>(null);

/**
 * 用固定来源再拉一次最新数据：成功**静默**（不弹提示、不切页面），失败才提示。
 *
 * - `createSingleFlight`：连点 / 并发调用共用同一次网络请求，第二次不会发出去；
 * - 失败时**不动** `["links",""]` 缓存 ⇒ 上一次成功的数据继续在列表里，可原地重试；
 * - 失败原因按错误码分成「链接失效 / 网络不可达 / 格式变化 / 未识别」四档话术。
 */
const refreshSource = createSingleFlight(async () => {
  const url = importSource.value;
  if (!url) return;
  refreshBusy.value = true;
  refreshError.value = null;
  try {
    const res = await api.importExternalLinksFromUrl(url);
    queryClient.setQueryData(panelKey("links", ""), res.links);
  } catch (e) {
    const fail = classifyRefreshFailure(e);
    // 完整原因落在来源条下方；toast 只给结论句，避免 390 下折行遮页头（A1 修正 2026-11-06）。
    refreshError.value = fail;
    app.toast(t("links.refreshFail"), "error");
  } finally {
    refreshBusy.value = false;
  }
});

/** 来源链接可复制（界面上截断显示，完整值在 title 与剪贴板里）。 */
async function copySource() {
  const ok = await copyText(importSource.value);
  app.toast(t(ok ? "links.sourceCopied" : "links.sourceCopyFail"), ok ? "success" : "error");
}

// ---------------- 来源标识（规则 1 / 5） ----------------

function sourceView(l: ExternalLink): LinkSourceView {
  return describeLinkSource(l.source, importSource.value);
}

/**
 * 每行来源的第二行文案：用户添加 / 远程来源 + 地址 / 文件导入 + 文件名。
 * `url:` 且不是当前导入来源 ⇒ 旧来源（保留在本地，但不再被任何来源同步）。
 */
function sourceText(l: ExternalLink): string {
  const v = sourceView(l);
  if (v.kind === "user") return t("links.source.user");
  if (v.kind === "json") {
    return v.address ? t("links.source.jsonWith", { file: v.address }) : t("links.source.json");
  }
  if (v.stale) {
    return v.address ? t("links.source.oldWith", { url: v.address }) : t("links.source.old");
  }
  return v.address ? t("links.source.urlWith", { url: v.address }) : t("links.source.url");
}

/**
 * 站点徽标与域名（Gosslan.md 15：每行显示站点图标、标题和域名）。
 *
 * ⚠️ 不向站点请求远程图标：生产 CSP `img-src 'self' blob: data:` 本来就不允许跨站图片，
 * 而且请求站点图标会把「本机打开了哪些链接」泄露给每个站点。用站点首字母做离线徽标，
 * 域名另起一列显示；标题仍是用户自己起的名称（`l.name`）。
 */
function siteHost(l: ExternalLink): string {
  try {
    return new URL(l.url).hostname;
  } catch {
    return "";
  }
}

function siteGlyph(l: ExternalLink): string {
  const host = siteHost(l);
  return Array.from(host).find((ch) => /[\p{L}\p{N}]/u.test(ch))?.toUpperCase() ?? "?";
}

/** 站点徽标底色只做稳定区分，不承载状态语义。 */
function siteTone(l: ExternalLink): string {
  const host = siteHost(l);
  let sum = 0;
  for (const ch of host) sum = (sum + ch.codePointAt(0)!) % 5;
  return [
    "bg-[var(--gosslan-primary-light)] text-[var(--gosslan-accent-ink)]",
    "bg-[var(--gosslan-hover)] text-[var(--gosslan-text)]",
    "bg-[var(--gosslan-card)] text-[var(--gosslan-text-2)]",
    "bg-[var(--gosslan-bg)] text-[var(--gosslan-text)]",
    "bg-[var(--gosslan-panel)] text-[var(--gosslan-text-2)]",
  ][sum]!;
}
</script>

<template>
  <!-- 统一框架头部：标题 + 新增按钮（右上角）由 MobilePageFrame 提供；
       移动端是覆盖层带返回键，桌面端内嵌在左列（无返回键，标题栏保留）。
       `:scroll="false"`：整页只有**一层**滚动条（下面那个 `.gosslan-list-scroll`）。
       若让框架内容区也 `overflow-y-auto`（默认），它自带 `scrollbar-gutter: stable both-edges`，
       左侧空带会把内层列表整体右推半个滚动条宽（实测 8px），头部却不在那层里 ⇒
       「头部按钮与列表内容不在同一条竖线」（2026-11-08 探针读数 headerContentL=12 / row 内容线 20）。 -->
  <MobilePageFrame
    :mode="app.isMobile ? 'overlay' : 'inline'"
    :header="true"
    :show-back="app.isMobile"
    :title="t('links.title')"
    :scroll="false"
    @back="emit('back')"
  >
    <!-- 刷新放在标题栏右侧：小尺寸、不挤正文；进行中时按钮上直接写「刷新中…」。 -->
    <template #actions>
      <button
        v-if="importSource"
        type="button"
        data-probe="links-refresh"
        class="tap-safe flex h-7 items-center gap-1 rounded-[var(--gosslan-radius-sm)] px-1.5 text-caption text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] disabled:opacity-60"
        :title="t('links.refreshHint')"
        :aria-label="refreshBusy ? t('links.refreshing') : t('links.refresh')"
        :disabled="refreshBusy"
        :aria-busy="refreshBusy || undefined"
        @click="refreshSource()"
      >
        <Spinner v-if="refreshBusy" size-class="h-3.5 w-3.5" decorative />
        <Icon name="refresh-cw" v-else class="h-3.5 w-3.5" />
        <span>{{ refreshBusy ? t("links.refreshing") : t("links.refresh") }}</span>
      </button>
    </template>

    <!-- 工具栏：Apple 按钮层级 —— 主操作「添加」实底、次要「导入 / 备份」走 outline 档，
         三个入口同一行紧凑排布（左栏最窄 200px 也不挤标题）。 -->
    <div class="flex shrink-0 flex-wrap items-center gap-1 border-b border-[var(--gosslan-divider)] px-3 py-1.5">
      <PrimaryBtn size="xs" shrink @click="startAdd">
        <Icon name="plus" class="h-3.5 w-3.5" aria-hidden="true" />
        {{ t("links.add") }}
      </PrimaryBtn>
      <SecondaryBtn
        size="xs"
        shrink
        variant="outline"
        :title="t('links.importHint')"
        :disabled="!!transferBusy"
        @click="openImport"
      >
        <Icon name="upload" class="h-3.5 w-3.5" aria-hidden="true" />
        {{ t("links.import") }}
      </SecondaryBtn>
      <SecondaryBtn
        v-if="links.length > 0"
        size="xs"
        shrink
        variant="outline"
        :title="t('links.exportHint')"
        :disabled="!!transferBusy"
        :aria-busy="transferBusy === 'export' || undefined"
        @click="exportLinks"
      >
        <Spinner v-if="transferBusy === 'export'" size-class="h-3.5 w-3.5" decorative />
        <Icon v-else name="download" class="h-3.5 w-3.5" aria-hidden="true" />
        {{ t("links.export") }}
      </SecondaryBtn>
    </div>

    <!-- 固定来源条：导入后一直留在这里（重启/切页都在），完整网址可复制、可悬停查看。 -->
    <div
      v-if="importSource"
      data-probe="links-source"
      class="flex shrink-0 items-center gap-1.5 border-b border-[var(--gosslan-divider)] px-3 py-1"
      :title="importSource"
    >
      <span class="shrink-0 text-caption text-[var(--gosslan-text-2)]">{{ t("links.sourceLabel") }}</span>
      <span class="min-w-0 flex-1 truncate text-caption text-[var(--gosslan-text)]" :title="importSource">{{ importSource }}</span>
      <button
        type="button"
        data-probe="links-copy"
        class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
        :title="t('links.sourceCopy')"
        :aria-label="t('links.sourceCopy')"
        @click="copySource"
      >
        <Icon name="copy" class="h-3.5 w-3.5" />
      </button>
    </div>

    <!-- 刷新失败的原因落点：就在来源行下方，不弹窗、不跳页；重试只重发同一次刷新。 -->
    <div
      v-if="refreshError"
      data-probe="links-refresh-error"
      class="flex shrink-0 items-start gap-1.5 border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-danger-soft)] px-3 py-1.5"
    >
      <span class="min-w-0 flex-1 text-caption leading-relaxed text-[var(--gosslan-danger-ink)]">
        {{ t(refreshError.key, refreshError.params) }}
      </span>
      <button
        type="button"
        class="tap-safe shrink-0 rounded-[var(--gosslan-radius-sm)] px-1.5 py-0.5 text-caption text-[var(--gosslan-danger-ink)] underline-offset-2 transition hover:underline disabled:opacity-60"
        :disabled="refreshBusy"
        @click="refreshSource()"
      >{{ t("common.retry") }}</button>
    </div>

    <OverlayScroll class="gosslan-list-scroll min-h-0 flex-1 pb-2">
      <!-- 新增 / 编辑：只负责一条链接的名称与网址。 -->
      <BaseModal
        :open="dialogOpen"
        :title="draft?.id ? t('links.edit') : t('links.addTitle')"
        @close="closeDialog"
      >
        <div v-if="draft" class="space-y-2">
          <div class="flex items-baseline gap-2">
            <input
              v-model="draft.name"
              type="text"
              enterkeyhint="done"
              :maxlength="MAX_LINK_NAME_CHARS"
              :placeholder="t('links.namePlaceholder')"
              :aria-label="t('links.namePlaceholder')"
              class="gosslan-field h-9 min-w-0 flex-1 px-3 py-1 text-body outline-none"
              @keydown.enter="ime.enter(saveDraft, $event)"
              @compositionstart="ime.onStart"
              @compositionend="ime.onEnd"
            />
            <CharCounter :text="draft.name" :max="MAX_LINK_NAME_CHARS" />
          </div>
          <input
            v-model="draft.url"
            type="text"
            enterkeyhint="done"
            :placeholder="t('links.urlPlaceholder')"
            :aria-label="t('links.urlPlaceholder')"
            class="gosslan-field h-9 w-full px-3 py-1 text-body outline-none"
            @keydown.enter="ime.enter(saveDraft, $event)"
            @compositionstart="ime.onStart"
            @compositionend="ime.onEnd"
          />
        </div>
        <template #footer>
          <div v-if="draft" class="flex justify-end gap-2">
            <SecondaryBtn @click="closeDialog">
              {{ t("common.cancel") }}
            </SecondaryBtn>
            <PrimaryBtn :disabled="saving" @click="saveDraft">
              {{ t("common.save") }}
            </PrimaryBtn>
          </div>
        </template>
      </BaseModal>

      <!-- 导入：只负责导入，文件与网址两种来源都在这一个弹窗里。 -->
      <BaseModal :open="importOpen" :title="t('links.importTitle')" @close="closeImport">
        <div class="space-y-4">
          <div>
            <div class="mb-1.5 text-meta text-[var(--gosslan-text-2)]">{{ t("links.importFile") }}</div>
            <button
              type="button"
              class="tap-safe flex w-full items-center justify-center gap-2 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] bg-[var(--gosslan-bg)] px-3 py-2 text-body text-[var(--gosslan-text)] transition hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
              :disabled="!!transferBusy"
              @click="importFile"
            >
              <Spinner v-if="transferBusy === 'file'" size-class="h-4 w-4" decorative />
              <Icon name="file-json" v-else class="h-4 w-4" />
              {{ t("links.importFileAction") }}
            </button>
            <p class="mt-1.5 text-caption leading-relaxed text-[var(--gosslan-text-2)]">
              {{ t("links.importFileHint") }}
            </p>
          </div>

          <div class="h-px bg-[var(--gosslan-divider)]"></div>

          <div>
            <div class="mb-1.5 text-meta text-[var(--gosslan-text-2)]">{{ t("links.importUrl") }}</div>
            <div class="flex items-center gap-2">
              <input
                v-model="urlImport"
                type="url"
                inputmode="url"
                enterkeyhint="go"
                autocomplete="off"
                :placeholder="t('links.importUrlPlaceholder')"
                :aria-label="t('links.importUrlPlaceholder')"
                class="gosslan-field h-9 min-w-0 flex-1 px-3 py-1 text-body outline-none"
                @keydown.enter="ime.enter(importFromUrl, $event)"
                @compositionstart="ime.onStart"
                @compositionend="ime.onEnd"
              />
              <PrimaryBtn :disabled="!!transferBusy || !urlImport.trim()" @click="importFromUrl">
                <span class="inline-flex items-center gap-1">
                <Spinner v-if="transferBusy === 'url'" size-class="h-3.5 w-3.5" decorative />
                {{ t("links.importUrlAction") }}
                </span>
              </PrimaryBtn>
            </div>
            <p class="mt-1.5 text-caption leading-relaxed text-[var(--gosslan-text-2)]">
              {{ t("links.importUrlHint") }}
            </p>
          </div>

          <p class="text-caption leading-relaxed text-[var(--gosslan-text-2)]">
            {{ t("links.importMergeHint") }}
          </p>
        </div>
        <template #footer>
          <div class="flex justify-end">
            <SecondaryBtn @click="closeImport">
              {{ t("common.cancel") }}
            </SecondaryBtn>
          </div>
        </template>
      </BaseModal>

      <!-- JSON 导入预览确认：先看「将新增 / 更新 / 删除」清单，确认后才写库。 -->
      <BaseModal
        :open="previewOpen"
        :title="t('links.previewTitle')"
        @close="closePreview"
      >
        <div v-if="previewData" class="space-y-3" data-probe="links-preview">
          <p class="text-body text-[var(--gosslan-text)]">
            {{
              t("links.previewSummary", {
                added: previewCounts.added,
                updated: previewCounts.updated,
                removed: previewCounts.removed,
              })
            }}
          </p>
          <p v-if="previewData.skipped > 0" class="text-caption text-[var(--gosslan-text-2)]">
            {{ t("links.previewSkipped", { n: previewData.skipped }) }}
          </p>
          <p v-if="!previewCounts.hasChanges" class="text-caption text-[var(--gosslan-text-2)]">
            {{ t("links.previewNothing") }}
          </p>

          <details v-if="previewCounts.added > 0" class="text-caption text-[var(--gosslan-text-2)]">
            <summary class="cursor-pointer select-none">
              {{ t("links.previewAdd", { n: previewCounts.added }) }}
            </summary>
            <ul class="mt-1 space-y-1 pl-4">
              <li
                v-for="c in previewData.added"
                :key="`a:${c.url}`"
                class="truncate"
                :title="`${c.name} — ${c.url}`"
              >
                {{ c.name }} — {{ c.url }}
              </li>
            </ul>
          </details>
          <details v-if="previewCounts.updated > 0" class="text-caption text-[var(--gosslan-text-2)]">
            <summary class="cursor-pointer select-none">
              {{ t("links.previewUpdate", { n: previewCounts.updated }) }}
            </summary>
            <ul class="mt-1 space-y-1 pl-4">
              <li
                v-for="c in previewData.updated"
                :key="`u:${c.url}`"
                class="truncate"
                :title="`${c.name} — ${c.url}`"
              >
                {{ c.name }} — {{ c.url }}
              </li>
            </ul>
          </details>
          <details v-if="previewCounts.removed > 0" class="text-caption text-[var(--gosslan-text-2)]">
            <summary class="cursor-pointer select-none">
              {{ t("links.previewRemove", { n: previewCounts.removed }) }}
            </summary>
            <ul class="mt-1 space-y-1 pl-4">
              <li
                v-for="c in previewData.removed"
                :key="`r:${c.url}`"
                class="truncate"
                :title="`${c.name} — ${c.url}`"
              >
                {{ c.name }} — {{ c.url }}
              </li>
            </ul>
          </details>

          <p class="text-caption leading-relaxed text-[var(--gosslan-text-2)]">
            {{ t("links.previewProtected") }}
          </p>
        </div>
        <template #footer>
          <div v-if="previewData" class="flex justify-end gap-2">
            <SecondaryBtn @click="closePreview">
              {{ t("common.cancel") }}
            </SecondaryBtn>
            <PrimaryBtn
              data-probe="links-preview-confirm"
              :disabled="!previewCounts.hasChanges || transferBusy === 'file'"
              @click="confirmImportFile"
            >
              {{ t("links.previewConfirm") }}
            </PrimaryBtn>
          </div>
        </template>
      </BaseModal>

      <StateBlock v-if="loading" kind="loading" compact :title="t('links.loading')" />
      <StateBlock
        v-else-if="loadError"
        kind="error"
        compact
        :title="t('links.loadFail')"
        :detail="loadError"
        :retry-label="t('common.retry')"
        @retry="linksQuery.refetch()"
      />
      <StateBlock
        v-else-if="!links.length && !draft"
        kind="empty"
        compact
        :title="t('links.empty')"
      />

      <!-- 链接行：点名称打开独立窗口；右侧编辑 / 删除常显（触屏友好）。
           行样式与聊天 / 通讯录 / 收藏列表**同款**：满宽不圆角 + `--gosslan-list-hover` 悬停
           + 行间内缩分隔线（用户 2026-09-20：「链接列表的也修一下」）。 -->
      <div
        v-for="l in links"
        :key="l.id"
        class="relative flex items-center gap-0.5 px-3 py-1.5 transition hover:bg-[var(--gosslan-list-hover)]"
      >
        <button
          class="tap-safe flex min-w-0 flex-1 items-center gap-2.5 rounded-[var(--gosslan-radius-sm)] px-1 py-1.5 text-left"
          :class="opening ? 'opacity-60' : ''"
          :aria-busy="opening"
          :title="l.url"
          @click="emit('open', l)"
        >
          <span
            data-probe="links-row-site-icon"
            class="flex h-8 w-8 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-meta font-semibold"
            :class="siteTone(l)"
            aria-hidden="true"
          >
            {{ siteGlyph(l) }}
          </span>
          <span class="min-w-0 flex-1">
            <span class="block truncate text-body font-medium text-[var(--gosslan-text)]" :title="l.name">
              {{ l.name }}
            </span>
            <span class="mt-0.5 flex min-w-0 items-center gap-1.5 text-caption text-[var(--gosslan-text-2)]">
              <span
                data-probe="links-row-domain"
                class="min-w-0 max-w-[58%] truncate"
                :title="siteHost(l)"
              >{{ siteHost(l) }}</span>
              <span aria-hidden="true" class="shrink-0 opacity-60">·</span>
              <span
                data-probe="links-row-source"
                class="min-w-0 flex-1 truncate"
                :title="sourceText(l)"
              >{{ sourceText(l) }}</span>
            </span>
          </span>
        </button>
        <button
          class="tap-safe flex h-8 w-8 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]"
          :title="t('links.edit')"
          :aria-label="t('links.edit')"
          @click="startEdit(l)"
        >
          <Icon name="pencil" class="h-3.5 w-3.5" aria-hidden="true" />
        </button>
        <button
          class="tap-safe flex h-8 w-8 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-danger-soft)] hover:text-[var(--gosslan-danger-ink)]"
          :title="t('links.remove')"
          :aria-label="t('links.remove')"
          @click="remove(l)"
        >
          <Icon name="trash2" class="h-3.5 w-3.5" aria-hidden="true" />
        </button>
        <!-- 行间内缩分隔线：从文本列起（px-3 + 按钮 px-1 + 32 图标瓦片 + gap-2.5 = 58px） -->
        <div class="pointer-events-none absolute bottom-0 left-[58px] right-0 h-px bg-[var(--gosslan-divider)]"></div>
      </div>
    </OverlayScroll>
  </MobilePageFrame>
</template>
