export const BACKUP_SCOPES = ["social", "chats", "settings", "favorites", "full"] as const;
export type BackupScope = (typeof BACKUP_SCOPES)[number];

export const CLEANUP_KINDS = ["free_space", "chats", "social", "settings", "all"] as const;
export type CleanupKind = (typeof CLEANUP_KINDS)[number];

export type GroupKeyPreview = {
  groupId: string;
  resolution: "none" | "backupOnly" | "localOnly" | "same" | "different" | "unverifiable";
  canSupplement: boolean;
  reason: string;
};

export type PartialRestorePreview = {
  added: number;
  overwritten: number;
  skipped: number;
  conflicts: number;
  requiredBytes: number;
  availableBytes: number;
  restartRequired: boolean;
  identityDependencyMet: boolean;
  dependenciesMet: boolean;
  blockedReasons: string[];
  unportableRpBindings: number;
  mediaOmitted: string[];
  conflictSamples: string[];
  groupKeys: GroupKeyPreview[];
};

export type RestorePreviewLike = {
  scope: BackupScope;
  preview: PartialRestorePreview | null;
};

export type CleanupPlanLike = {
  kind: CleanupKind;
  supported: boolean;
  restartRequired: boolean;
  tables: string[];
  directories: string[];
  preservesFavorites: boolean;
  platformNotes: string[];
};

export function isBackupScope(value: string): value is BackupScope {
  return (BACKUP_SCOPES as readonly string[]).includes(value);
}

export function isCleanupKind(value: string): value is CleanupKind {
  return (CLEANUP_KINDS as readonly string[]).includes(value);
}

/**
 * 全量备份保留旧的整库恢复语义；分层备份必须等服务端明确声明依赖满足。
 * 这里 fail closed：缺预览、缺 dependenciesMet 或范围无法识别时都不允许确认。
 */
export function canConfirmBackupRestore(preview: RestorePreviewLike | null | undefined): boolean {
  if (!preview || !isBackupScope(preview.scope)) return false;
  if (preview.scope === "full") return true;
  return preview.preview?.dependenciesMet === true;
}

/** 移动端不提供“删除全部本地数据”，只引导到系统设置。 */
export function isCleanupKindAvailable(kind: CleanupKind, isMobile: boolean): boolean {
  return kind !== "all" || !isMobile;
}

/** 计划必须属于当前入口、受平台支持且入口在当前平台可用。 */
export function canConfirmCleanupPlan(
  plan: CleanupPlanLike | null | undefined,
  kind: CleanupKind,
  isMobile: boolean,
  busy: boolean,
): boolean {
  return !!plan && plan.kind === kind && plan.supported && isCleanupKindAvailable(kind, isMobile) && !busy;
}

export function groupKeyConflicts(preview: PartialRestorePreview | null | undefined): GroupKeyPreview[] {
  if (!preview) return [];
  return preview.groupKeys.filter((key) => key.resolution === "different" || key.resolution === "unverifiable");
}
