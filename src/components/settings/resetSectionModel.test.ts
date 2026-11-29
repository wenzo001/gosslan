import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { enUS, zhCN } from "../../i18n/locales.ts";
import {
  BACKUP_SCOPES,
  CLEANUP_KINDS,
  canConfirmBackupRestore,
  canConfirmCleanupPlan,
  groupKeyConflicts,
  isBackupScope,
  isCleanupKindAvailable,
  type CleanupPlanLike,
  type PartialRestorePreview,
} from "./resetSectionModel.ts";

const panelPath = join(import.meta.dirname, "ResetSection.vue");
const apiPath = join(import.meta.dirname, "..", "..", "api", "index.ts");
const panel = readFileSync(panelPath, "utf8");
const api = readFileSync(apiPath, "utf8");
const appStore = readFileSync(join(import.meta.dirname, "..", "..", "stores", "useAppStore.ts"), "utf8");
const confirmDialog = readFileSync(join(import.meta.dirname, "..", "ui", "ConfirmDialog.vue"), "utf8");

function partialPreview(overrides: Partial<PartialRestorePreview> = {}): PartialRestorePreview {
  return {
    added: 3,
    overwritten: 2,
    skipped: 1,
    conflicts: 4,
    requiredBytes: 1024,
    availableBytes: 2048,
    restartRequired: true,
    identityDependencyMet: true,
    dependenciesMet: true,
    blockedReasons: [],
    unportableRpBindings: 0,
    mediaOmitted: [],
    conflictSamples: ["alice"],
    groupKeys: [
      { groupId: "g-same", resolution: "same", canSupplement: false, reason: "" },
      { groupId: "g-different", resolution: "different", canSupplement: false, reason: "key mismatch" },
      { groupId: "g-unknown", resolution: "unverifiable", canSupplement: false, reason: "missing key" },
    ],
    ...overrides,
  };
}

function cleanupPlan(overrides: Partial<CleanupPlanLike> = {}): CleanupPlanLike {
  return {
    kind: "chats",
    supported: true,
    restartRequired: false,
    tables: ["messages", "conversations"],
    directories: ["cache"],
    preservesFavorites: true,
    platformNotes: ["local only"],
    ...overrides,
  };
}

test("备份范围固定为五种，并把用户选择传给导出 API", () => {
  assert.deepEqual(BACKUP_SCOPES, ["social", "chats", "settings", "favorites", "full"]);
  assert.equal(isBackupScope("social"), true);
  assert.equal(isBackupScope("unknown"), false);
  assert.match(panel, /v-model="backupScope"/, "范围选择没有接回状态");
  assert.match(panel, /api\.exportUserBackup\(backupPass1\.value, dest, backupScope\.value\)/);
  assert.match(api, /exportUserBackup:[\s\S]*?scope: BackupScope = "full"/);
});

test("分层恢复仅在 dependenciesMet=true 时允许确认", () => {
  assert.equal(canConfirmBackupRestore({ scope: "full", preview: null }), true, "旧全量备份没有分层预览也可确认");
  assert.equal(
    canConfirmBackupRestore({ scope: "chats", preview: partialPreview({ dependenciesMet: true }) }),
    true,
  );
  assert.equal(
    canConfirmBackupRestore({
      scope: "chats",
      preview: partialPreview({ dependenciesMet: false, blockedReasons: ["空间不足"] }),
    }),
    false,
    "依赖不满足时必须 fail closed",
  );
  assert.equal(canConfirmBackupRestore({ scope: "favorites", preview: null }), false);
  assert.equal(canConfirmBackupRestore(null), false);
  assert.match(panel, /:confirm-disabled="!canConfirmBackup"/, "禁用状态必须接到确认按钮");
  assert.match(confirmDialog, /<DangerBtn[^>]*:disabled="busy \|\| confirmDisabled"/, "危险确认键必须消费 confirmDisabled");
  assert.match(confirmDialog, /<PrimaryBtn[^>]*:disabled="busy \|\| confirmDisabled"/, "普通确认键必须消费 confirmDisabled");
});

test("恢复预览展示统计、空间、身份依赖与群密钥冲突", () => {
  const preview = partialPreview();
  assert.deepEqual(
    groupKeyConflicts(preview).map((key) => key.groupId),
    ["g-different", "g-unknown"],
  );
  for (const field of ["added", "overwritten", "skipped", "conflicts", "requiredBytes", "availableBytes", "identityDependencyMet", "dependenciesMet"]) {
    assert.ok(panel.includes(`backupPreview.preview.${field}`), `预览缺少 ${field}`);
  }
  assert.match(panel, /restoreGroupKeyConflicts/);
  assert.match(panel, /backup\.preview\.blocked/);
});

test("清理计划必须匹配入口、受支持且未忙碌才能确认", () => {
  assert.deepEqual(CLEANUP_KINDS, ["free_space", "chats", "social", "settings", "all"]);
  assert.equal(canConfirmCleanupPlan(cleanupPlan(), "chats", false, false), true);
  assert.equal(canConfirmCleanupPlan(cleanupPlan({ kind: "social" }), "chats", false, false), false);
  assert.equal(canConfirmCleanupPlan(cleanupPlan({ supported: false }), "chats", false, false), false);
  assert.equal(canConfirmCleanupPlan(cleanupPlan(), "chats", false, true), false);
  assert.equal(canConfirmCleanupPlan(null, "chats", false, false), false);
});

test("移动端隐藏 all，并明确引导到系统设置", () => {
  assert.equal(isCleanupKindAvailable("all", false), true);
  assert.equal(isCleanupKindAvailable("all", true), false);
  assert.equal(isCleanupKindAvailable("chats", true), true);
  assert.match(panel, /CLEANUP_KINDS\.filter\(\(kind\) => isCleanupKindAvailable\(kind, app\.isMobile\)\)/);
  assert.match(panel, /v-if="app\.isMobile"[\s\S]*?settings\.cleanup\.mobileAll/);
});

test("五类清理统一调用 executeCleanup，chats 不再走旧 clearAllData", () => {
  assert.match(panel, /await api\.executeCleanup\(cleanupKind\.value\)/);
  assert.match(panel, /cleanupKind\.value === "settings"\) await app\.resyncFromBackend\(\)/, "设置清理后本窗口必须重拉默认值");
  assert.doesNotMatch(panel, /chat\.clearAllData\(/, "chats 清理绕过了后端白名单与 journal");
  assert.match(api, /executeCleanup: \(kind: CleanupKind\) => invoke<void>\("execute_cleanup", \{ kind \}\)/);
});

test("中英词典完整覆盖五档备份范围、五类清理与恢复预览", () => {
  for (const dict of [zhCN, enUS]) {
    for (const scope of BACKUP_SCOPES) {
      for (const field of ["title", "description", "dependency"]) {
        assert.ok(dict[`backup.scope.${scope}.${field}`], `缺少 backup.scope.${scope}.${field}`);
      }
    }
    for (const kind of CLEANUP_KINDS) {
      for (const field of ["title", "pain", "delete", "keep", "devices", "recovery"]) {
        assert.ok(dict[`settings.cleanup.kind.${kind}.${field}`], `缺少 settings.cleanup.kind.${kind}.${field}`);
      }
    }
    for (const key of [
      "backup.preview.added",
      "backup.preview.overwritten",
      "backup.preview.skipped",
      "backup.preview.conflicts",
      "backup.preview.space",
      "backup.preview.identityMet",
      "backup.preview.identityMissing",
      "backup.preview.groupKeys",
      "backup.preview.mediaOmitted",
      "backup.preview.blocked",
      "settings.cleanup.mobileAll",
      "settings.restore.item.profileKept",
    ]) {
      assert.ok(dict[key], `缺少 ${key}`);
    }
  }
});

test("恢复默认设置保留昵称与头像", () => {
  const start = appStore.indexOf("async function resetDefaults()");
  assert.ok(start >= 0, "找不到 resetDefaults");
  const end = appStore.indexOf("\n  async function", start + 1);
  const body = appStore.slice(start, end > start ? end : undefined);
  assert.match(body, /await api\.resetSettings\(\)/);
  assert.match(body, /groupDnd\.value\s*=\s*\{\}/, "恢复默认必须清空逐群免打扰，避免 persistSettings 把旧值写回");
  assert.doesNotMatch(body, /defaultNickname|updateProfile|device\.value\.(nickname|avatar)/, "恢复默认不得重置或广播资料");
  assert.match(panel, /settings\.restore\.item\.profileKept/);
});

test("新增备份与清理文案中的字面 @ 必须按 vue-i18n 链接语法转义", () => {
  for (const dict of [zhCN, enUS]) {
    for (const [key, value] of Object.entries(dict)) {
      if (!key.startsWith("backup.") && !key.startsWith("settings.cleanup.")) continue;
      const withoutEscapedAt = value.replace(/\{'@'\}/g, "");
      assert.ok(!withoutEscapedAt.includes("@"), `${key} 含未转义的字面 @`);
    }
  }
});
