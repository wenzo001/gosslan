<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import { computed, ref } from "vue";
import { useAppStore } from "@/stores/useAppStore";
import ConfirmDialog from "@/components/ui/ConfirmDialog.vue";
import SettingsGroup from "@/components/settings/SettingsGroup.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
import { open as openDialog, save as saveDialog } from "@tauri-apps/plugin-dialog";
import { api } from "@/api";
import { t } from "@/i18n";
import { formatBytes } from "@/utils/format";
import {
  BACKUP_SCOPES,
  CLEANUP_KINDS,
  canConfirmBackupRestore,
  canConfirmCleanupPlan,
  groupKeyConflicts,
  isCleanupKindAvailable,
  type BackupScope,
  type CleanupKind,
  type PartialRestorePreview,
} from "./resetSectionModel";

const emit = defineEmits<{ (e: "restored"): void }>();

const app = useAppStore();

/**
 * 恢复默认：外观 / 网卡 / 缓存策略回到默认值（不动好友、聊天、昵称与头像）。
 * 后端 reset_settings 与前端 resetDefaults 都只处理非身份偏好。
 */
const confirmRestore = ref(false);

async function restoreDefaults() {
  confirmRestore.value = false;
  try {
    await app.resetDefaults();
    emit("restored");
    app.toast(t("settings.toast.defaultsRestored"), "success");
  } catch (e) {
    app.toastError(e, t("settings.toast.restoreFail"));
  }
}

// ────────────────────────── 用户数据备份 / 恢复 ──────────────────────────
// 导出必须先设口令；恢复先解析预览，确认后由后端重启替换运行中的数据库。
const backupBusy = ref(false);
const backupScope = ref<BackupScope>("full");
const backupPass1 = ref("");
const backupPass2 = ref("");
/** 恢复用口令与导出用口令分开：不再共用同一个 ref（此前改一处另一处会被悄悄改写）。 */
const backupImportPass = ref("");
/** 恢复时选中的文件（预览与确认共用同一条路径）。 */
const backupSourcePath = ref("");
type BackupPreview = {
  snapshotBytes: number;
  dbUserVersion: number;
  friendCount: number;
  messageCount: number;
  conversationCount: number;
  appVersion: string | null;
  scope: BackupScope;
  preview: PartialRestorePreview | null;
  unportableRpBindings: number;
};
const backupPreview = ref<BackupPreview | null>(null);
const backupConfirmOpen = ref(false);

const BACKUP_MIN_PASS = 8;
const backupPassTooShort = computed(() => backupPass1.value.length < BACKUP_MIN_PASS);
const backupPassMismatch = computed(() => backupPass1.value !== backupPass2.value);
const canExportBackup = computed(
  () => !backupBusy.value && !backupPassTooShort.value && !backupPassMismatch.value,
);
const canPreviewBackup = computed(() => !backupBusy.value && backupImportPass.value.length >= BACKUP_MIN_PASS);
const canConfirmBackup = computed(() => canConfirmBackupRestore(backupPreview.value));
const restoreGroupKeyConflicts = computed(() => groupKeyConflicts(backupPreview.value?.preview));

function resetBackup() {
  backupPass1.value = "";
  backupPass2.value = "";
  backupImportPass.value = "";
  backupSourcePath.value = "";
  backupPreview.value = null;
  backupConfirmOpen.value = false;
  backupBusy.value = false;
}

async function onExportBackup() {
  if (!canExportBackup.value) return;
  backupBusy.value = true;
  try {
    const dest = await saveDialog({
      title: t("backup.export.saveTitle"),
      defaultPath: `gosslan-backup-${new Date().toISOString().slice(0, 10)}.gosslanbackup`,
      filters: [{ name: t("backup.fileKind"), extensions: ["gosslanbackup"] }],
    });
    if (!dest) return;
    const r = await api.exportUserBackup(backupPass1.value, dest, backupScope.value);
    app.toast(
      t("backup.export.done", {
        mb: (r.fileBytes / 1024 / 1024).toFixed(1),
        sealedNote:
          r.bindingsKeptSealed > 0
            ? t("backup.export.sealedNote", { sealed: r.bindingsKeptSealed })
            : "",
      }),
      "success",
    );
    resetBackup();
  } catch (e) {
    app.toastError(e, t("backup.export.fail"));
  } finally {
    backupBusy.value = false;
  }
}

async function pickBackupImport() {
  resetBackup();
  try {
    const picked = await openDialog({
      title: t("backup.import.pickTitle"),
      multiple: false,
      directory: false,
      filters: [{ name: t("backup.fileKind"), extensions: ["gosslanbackup"] }],
    });
    if (!picked || Array.isArray(picked)) return;
    backupSourcePath.value = picked;
  } catch (e) {
    app.toastError(e, t("backup.import.pickFail"));
  }
}

async function onPreviewBackup() {
  if (!canPreviewBackup.value || !backupSourcePath.value) return;
  backupBusy.value = true;
  try {
    backupPreview.value = await api.importUserBackup(backupSourcePath.value, backupImportPass.value);
    backupConfirmOpen.value = true;
  } catch (e) {
    // 口令错/文件坏都回同一个码（后端刻意不区分），照实显示。
    app.toastError(e, t("backup.import.fail"));
  } finally {
    backupBusy.value = false;
  }
}

async function onApplyBackupRestore() {
  if (!canConfirmBackup.value || backupBusy.value) return;
  backupBusy.value = true;
  try {
    await api.applyUserBackupRestore();
    app.toast(t("backup.import.applying"), "info");
    // 重启由后端发起；这里什么都不做，让窗口自然关闭。
  } catch (e) {
    backupBusy.value = false;
    app.toastError(e, t("backup.import.fail"));
  }
}

async function onCancelBackupRestore() {
  backupConfirmOpen.value = false;
  try {
    await api.cancelUserBackupRestore();
  } catch {
    // 取消失败无害：pending 留着，下次重启前还能取消。
  }
  resetBackup();
}

// ────────────────────────── 五类本地数据清理 ──────────────────────────
const cleanupKind = ref<CleanupKind>("chats");
const cleanupPlan = ref<Awaited<ReturnType<typeof api.getCleanupPlan>> | null>(null);
const cleanupConfirmOpen = ref(false);
const cleanupBusy = ref(false);
const visibleCleanupKinds = computed(() =>
  CLEANUP_KINDS.filter((kind) => isCleanupKindAvailable(kind, app.isMobile)),
);
const canConfirmCleanup = computed(() =>
  canConfirmCleanupPlan(cleanupPlan.value, cleanupKind.value, app.isMobile, cleanupBusy.value),
);
const cleanupResources = computed(() => {
  const plan = cleanupPlan.value;
  if (!plan) return [];
  return [
    ...plan.tables.map((value) => ({ kind: "tables" as const, value })),
    ...plan.directories.map((value) => ({ kind: "directories" as const, value })),
  ];
});

function cleanupText(field: "title" | "pain" | "delete" | "keep" | "devices" | "recovery") {
  return t(`settings.cleanup.kind.${cleanupKind.value}.${field}`);
}

async function askCleanup(kind: CleanupKind) {
  if (!isCleanupKindAvailable(kind, app.isMobile) || cleanupBusy.value) return;
  cleanupKind.value = kind;
  cleanupPlan.value = null;
  cleanupBusy.value = true;
  try {
    cleanupPlan.value = await api.getCleanupPlan(kind);
    cleanupConfirmOpen.value = true;
  } catch (e) {
    app.toastError(e, t("settings.cleanup.fail"));
  } finally {
    cleanupBusy.value = false;
  }
}

async function confirmCleanup() {
  if (!canConfirmCleanup.value) return;
  cleanupBusy.value = true;
  try {
    // 五类清理统一走后端白名单与 journal；chats 不再绕回旧 clearAllData。
    await api.executeCleanup(cleanupKind.value);
    if (cleanupKind.value === "settings") await app.resyncFromBackend();
    cleanupConfirmOpen.value = false;
    if (cleanupKind.value !== "social" && cleanupKind.value !== "all") {
      app.toast(t("settings.cleanup.done"), "success");
      emit("restored");
    }
  } catch (e) {
    app.toastError(e, t("settings.cleanup.fail"));
  } finally {
    cleanupBusy.value = false;
  }
}
</script>

<template>
  <div class="space-y-5">
    <SettingsGroup :title="t('settings.group.reset')">
      <button
        type="button"
        class="settings-card-row flex w-full items-center justify-center gap-2 text-body text-[var(--gosslan-text)] transition hover:bg-[var(--gosslan-hover)]"
        @click="confirmRestore = true"
      >
        <Icon name="rotate-ccw" class="h-4 w-4" />
        {{ t("settings.reset.restore") }}
      </button>
    </SettingsGroup>

    <SettingsGroup
      :title="t('backup.title')"
      :footer="t('backup.export.coversAuthorized')"
    >
      <div class="settings-card-inset space-y-3">
        <p class="text-caption leading-relaxed text-[var(--gosslan-text-2)]">
          {{ t("backup.export.hint") }}
        </p>

        <fieldset class="space-y-2">
          <legend class="mb-1 text-caption font-medium text-[var(--gosslan-text-2)]">
            {{ t("backup.scope.title") }}
          </legend>
          <label
            v-for="scope in BACKUP_SCOPES"
            :key="scope"
            class="flex cursor-pointer gap-3 rounded-[var(--gosslan-radius-md)] border p-2 transition"
            :class="backupScope === scope
              ? 'border-[var(--gosslan-primary)] bg-[var(--gosslan-primary-soft)]'
              : 'border-[var(--gosslan-border)] bg-[var(--gosslan-surface-chrome)] hover:bg-[var(--gosslan-hover)]'"
          >
            <input v-model="backupScope" type="radio" :value="scope" class="sr-only" />
            <!-- 可见的单选指示点：选中态不只靠底色/描边颜色（HIG accessibility：不要只用颜色传达状态）。 -->
            <span
              aria-hidden="true"
              class="mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center rounded-full border"
              :class="backupScope === scope
                ? 'border-[var(--gosslan-primary)]'
                : 'border-[var(--gosslan-field-border)]'"
            >
              <span
                v-if="backupScope === scope"
                class="h-2 w-2 rounded-full bg-[var(--gosslan-primary)]"
              ></span>
            </span>
            <span class="min-w-0 flex-1">
              <span class="block text-body font-medium text-[var(--gosslan-text)]">
                {{ t(`backup.scope.${scope}.title`) }}
              </span>
              <span class="mt-0.5 block text-caption leading-relaxed text-[var(--gosslan-text-2)]">
                {{ t(`backup.scope.${scope}.description`) }}
              </span>
              <span class="mt-1 block text-caption leading-relaxed text-[var(--gosslan-text-2)]">
                {{ t(`backup.scope.${scope}.dependency`) }}
              </span>
            </span>
          </label>
        </fieldset>

        <div class="space-y-2">
          <div class="text-caption font-medium text-[var(--gosslan-text-2)]">
            {{ t("backup.export.title") }}
          </div>
          <label class="block">
            <span class="mb-1 block text-caption text-[var(--gosslan-text-2)]">{{ t("backup.export.passHint") }}</span>
            <input
              v-model="backupPass1"
              type="password"
              class="h-10 w-full rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-field-border)] bg-[var(--gosslan-field)] px-3 text-body outline-none focus:border-[var(--gosslan-primary)]"
              :aria-label="t('backup.export.passHint')"
              autocomplete="new-password"
            />
          </label>
          <label class="block">
            <span class="mb-1 block text-caption text-[var(--gosslan-text-2)]">{{ t("backup.export.passAgain") }}</span>
            <input
              v-model="backupPass2"
              type="password"
              class="h-10 w-full rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-field-border)] bg-[var(--gosslan-field)] px-3 text-body outline-none focus:border-[var(--gosslan-primary)]"
              :aria-label="t('backup.export.passAgain')"
              autocomplete="new-password"
            />
          </label>
          <p v-if="backupPassTooShort" class="text-caption text-[var(--gosslan-danger-ink)]">
            {{ t("backup.passShort", { min: BACKUP_MIN_PASS }) }}
          </p>
          <p v-else-if="backupPassMismatch" class="text-caption text-[var(--gosslan-danger-ink)]">
            {{ t("backup.passMismatch") }}
          </p>
          <div class="flex justify-end">
            <PrimaryBtn size="dense" :disabled="!canExportBackup" @click="onExportBackup">
              {{ t("backup.export.btn") }}
            </PrimaryBtn>
          </div>
        </div>

        <div class="h-px bg-[var(--gosslan-divider)]" />
        <div class="space-y-2">
          <div class="text-caption font-medium text-[var(--gosslan-text-2)]">
            {{ t("backup.import.title") }}
          </div>
          <div class="flex items-center gap-2">
            <span
              class="min-w-0 flex-1 truncate text-caption text-[var(--gosslan-text-2)]"
              :title="backupSourcePath"
            >{{ backupSourcePath || t("backup.import.noFile") }}</span>
            <SecondaryBtn size="dense" :disabled="backupBusy" @click="pickBackupImport">
              {{ t("backup.import.pick") }}
            </SecondaryBtn>
          </div>
          <label class="block">
            <span class="mb-1 block text-caption text-[var(--gosslan-text-2)]">{{ t("backup.import.passLabel") }}</span>
            <input
              v-model="backupImportPass"
              type="password"
              class="h-10 w-full rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-field-border)] bg-[var(--gosslan-field)] px-3 text-body outline-none focus:border-[var(--gosslan-primary)]"
              :aria-label="t('backup.import.passLabel')"
              autocomplete="off"
            />
          </label>
          <div class="flex justify-end">
            <PrimaryBtn
              size="dense"
              :disabled="!canPreviewBackup || !backupSourcePath"
              @click="onPreviewBackup"
            >
              {{ t("backup.import.previewBtn") }}
            </PrimaryBtn>
          </div>
          <p class="text-caption leading-relaxed text-[var(--gosslan-text-2)]">
            {{ t("backup.import.hint") }}
          </p>
        </div>
      </div>
    </SettingsGroup>

    <SettingsGroup
      :title="t('settings.cleanup.title')"
      :footer="t('settings.cleanup.footer')"
    >
      <div class="settings-card-inset space-y-2">
        <p class="text-caption leading-relaxed text-[var(--gosslan-text-2)]">
          {{ t("settings.cleanup.intro") }}
        </p>
        <button
          v-for="kind in visibleCleanupKinds"
          :key="kind"
          type="button"
          class="settings-card-row flex w-full items-center gap-3 text-left transition hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
          :disabled="cleanupBusy"
          @click="askCleanup(kind)"
        >
          <Icon name="trash2" class="h-4 w-4 shrink-0 text-[var(--gosslan-danger-ink)]" />
          <span class="min-w-0 flex-1">
            <span class="block text-body text-[var(--gosslan-text)]">
              {{ t(`settings.cleanup.kind.${kind}.title`) }}
            </span>
            <span class="mt-0.5 block text-caption leading-relaxed text-[var(--gosslan-text-2)]">
              {{ t(`settings.cleanup.kind.${kind}.pain`) }}
            </span>
          </span>
          <Icon name="chevron-right" class="h-4 w-4 shrink-0 text-[var(--gosslan-text-2)]" />
        </button>
        <p
          v-if="app.isMobile"
          class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-surface-chrome)] p-2 text-caption leading-relaxed text-[var(--gosslan-text-2)]"
        >
          {{ t("settings.cleanup.mobileAll") }}
        </p>
      </div>
    </SettingsGroup>

    <p class="settings-group-caption text-center text-caption leading-relaxed text-[var(--gosslan-text-2)]">
      {{ t("settings.reset.footnote") }}
    </p>

    <ConfirmDialog
      :open="confirmRestore"
      :title="t('settings.restore.title')"
      :body="t('settings.restore.warning')"
      :items="[
        t('settings.restore.item.appearance'),
        t('settings.restore.item.network'),
        t('settings.restore.item.profileKept'),
      ]"
      :note="t('settings.restore.note')"
      :confirm-label="t('settings.reset.restore')"
      @cancel="confirmRestore = false"
      @confirm="restoreDefaults"
    />

    <ConfirmDialog
      :open="cleanupConfirmOpen"
      :title="cleanupText('title')"
      :confirm-label="t('settings.cleanup.confirm')"
      :busy="cleanupBusy"
      :confirm-disabled="!canConfirmCleanup"
      danger
      @cancel="cleanupConfirmOpen = false"
      @confirm="confirmCleanup"
    >
      <div class="space-y-3">
        <p class="text-body leading-relaxed text-[var(--gosslan-text)]">
          {{ t("settings.cleanup.warning") }}
        </p>

        <section class="space-y-1">
          <h4 class="text-meta font-semibold text-[var(--gosslan-danger-ink)]">
            {{ t("settings.cleanup.delete") }}
          </h4>
          <p class="text-meta leading-relaxed text-[var(--gosslan-text-2)]">{{ cleanupText("delete") }}</p>
          <ul v-if="cleanupResources.length" class="space-y-0.5 text-meta text-[var(--gosslan-text-2)]">
            <li v-for="resource in cleanupResources" :key="`${resource.kind}:${resource.value}`" class="break-all">
              · <code>{{ resource.value === "*"
                ? resource.kind === "tables"
                  ? t("settings.cleanup.resource.allTables")
                  : t("settings.cleanup.resource.allDirectories")
                : resource.value }}</code>
            </li>
          </ul>
        </section>

        <section class="space-y-1">
          <h4 class="text-meta font-semibold text-[var(--gosslan-text)]">
            {{ t("settings.cleanup.keep") }}
          </h4>
          <p class="text-meta leading-relaxed text-[var(--gosslan-text-2)]">{{ cleanupText("keep") }}</p>
        </section>

        <section class="space-y-1">
          <h4 class="text-meta font-semibold text-[var(--gosslan-text)]">
            {{ t("settings.cleanup.devices") }}
          </h4>
          <p class="text-meta leading-relaxed text-[var(--gosslan-text-2)]">{{ cleanupText("devices") }}</p>
        </section>

        <section class="space-y-1">
          <h4 class="text-meta font-semibold text-[var(--gosslan-text)]">
            {{ t("settings.cleanup.recovery") }}
          </h4>
          <p class="text-meta leading-relaxed text-[var(--gosslan-text-2)]">{{ cleanupText("recovery") }}</p>
          <p v-if="cleanupPlan?.restartRequired" class="text-meta text-[var(--gosslan-danger-ink)]">
            {{ t("settings.cleanup.restart") }}
          </p>
        </section>

        <ul v-if="cleanupPlan?.platformNotes.length" class="space-y-1 text-meta text-[var(--gosslan-text-2)]">
          <li v-for="note in cleanupPlan.platformNotes" :key="note">· {{ note }}</li>
        </ul>
        <p v-if="cleanupPlan && !cleanupPlan.supported" class="text-meta text-[var(--gosslan-danger-ink)]">
          {{ t("settings.cleanup.unsupported") }}
        </p>
      </div>
    </ConfirmDialog>

    <ConfirmDialog
      :open="backupConfirmOpen"
      :title="t('backup.confirm.title')"
      :confirm-label="t('backup.confirm.confirmBtn')"
      :confirm-disabled="!canConfirmBackup"
      :busy="backupBusy"
      danger
      @confirm="onApplyBackupRestore"
      @cancel="onCancelBackupRestore"
    >
      <div class="space-y-3">
        <p class="whitespace-pre-line text-body leading-relaxed text-[var(--gosslan-text)]">
          {{ t("backup.confirm.body", {
            friends: backupPreview?.friendCount ?? 0,
            messages: backupPreview?.messageCount ?? 0,
            ver: backupPreview?.dbUserVersion ?? 0,
          }) }}
        </p>

        <template v-if="backupPreview?.preview">
          <div class="grid grid-cols-2 gap-2 text-meta">
            <div class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-surface-float)] p-2">
              <div class="text-[var(--gosslan-text-2)]">{{ t("backup.preview.added") }}</div>
              <div class="font-semibold text-[var(--gosslan-text)]">{{ backupPreview.preview.added }}</div>
            </div>
            <div class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-surface-float)] p-2">
              <div class="text-[var(--gosslan-text-2)]">{{ t("backup.preview.overwritten") }}</div>
              <div class="font-semibold text-[var(--gosslan-text)]">{{ backupPreview.preview.overwritten }}</div>
            </div>
            <div class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-surface-float)] p-2">
              <div class="text-[var(--gosslan-text-2)]">{{ t("backup.preview.skipped") }}</div>
              <div class="font-semibold text-[var(--gosslan-text)]">{{ backupPreview.preview.skipped }}</div>
            </div>
            <div class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-surface-float)] p-2">
              <div class="text-[var(--gosslan-text-2)]">{{ t("backup.preview.conflicts") }}</div>
              <div class="font-semibold text-[var(--gosslan-text)]">{{ backupPreview.preview.conflicts }}</div>
            </div>
          </div>

          <p class="text-meta leading-relaxed text-[var(--gosslan-text-2)]">
            {{ t("backup.preview.space", {
              required: formatBytes(backupPreview.preview.requiredBytes),
              available: formatBytes(backupPreview.preview.availableBytes),
            }) }}
          </p>
          <p
            class="text-meta leading-relaxed"
            :class="backupPreview.preview.identityDependencyMet
              ? 'text-[var(--gosslan-text-2)]'
              : 'text-[var(--gosslan-danger-ink)]'"
          >
            {{ backupPreview.preview.identityDependencyMet
              ? t("backup.preview.identityMet")
              : t("backup.preview.identityMissing") }}
          </p>
          <p class="text-meta leading-relaxed text-[var(--gosslan-text-2)]">
            {{ t("backup.preview.groupKeys", { count: restoreGroupKeyConflicts.length }) }}
          </p>
          <ul v-if="restoreGroupKeyConflicts.length" class="space-y-1 text-meta text-[var(--gosslan-danger-ink)]">
            <li v-for="key in restoreGroupKeyConflicts" :key="key.groupId" class="break-all">
              · <code>{{ key.groupId }}</code> — {{ t(`backup.preview.groupKey.${key.resolution}`) }}
              <span v-if="key.reason" class="text-[var(--gosslan-text-2)]">({{ key.reason }})</span>
            </li>
          </ul>
          <p v-if="backupPreview.preview.unportableRpBindings > 0" class="text-meta text-[var(--gosslan-text-2)]">
            {{ t("backup.preview.unportableRpBindings", { count: backupPreview.preview.unportableRpBindings }) }}
          </p>
          <p v-if="backupPreview.preview.mediaOmitted.length > 0" class="text-meta text-[var(--gosslan-warning-text-ink)]">
            {{ t("backup.preview.mediaOmitted", { count: backupPreview.preview.mediaOmitted.length }) }}
          </p>
          <div v-if="!backupPreview.preview.dependenciesMet" class="space-y-1 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-danger-soft)] p-2">
            <p class="text-meta font-semibold text-[var(--gosslan-danger-ink)]">
              {{ t("backup.preview.blocked") }}
            </p>
            <ul class="space-y-0.5 text-meta text-[var(--gosslan-danger-ink)]">
              <li v-for="reason in backupPreview.preview.blockedReasons" :key="reason">· {{ reason }}</li>
            </ul>
          </div>
        </template>

        <p v-if="backupPreview?.preview?.restartRequired || backupPreview?.scope === 'full'" class="text-meta text-[var(--gosslan-text-2)]">
          {{ t("backup.confirm.restart") }}
        </p>
        <p class="text-meta leading-relaxed text-[var(--gosslan-text-2)]">
          {{ t("backup.confirm.note") }}
        </p>
      </div>
    </ConfirmDialog>
  </div>
</template>
