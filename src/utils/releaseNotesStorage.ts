/**
 * 升级说明 seen 状态的本地持久化（只走 safeStorage / 注入的 SafeStorage）。
 */
import type { SafeStorage } from "./safeStorage.ts";
import { isValidSemver } from "./releaseNotes.ts";

export const RELEASE_NOTES_SEEN_KEY = "gosslan.releaseNotes.seenVersion";

/** 旧版已存在的本地 UI 键：首版没有 seen 键时用于判断“老用户”。只读探测，不写任何东西。 */
export const LEGACY_APP_DATA_KEYS = [
  "gosslan.lastConv",
  "gosslan.themeColor",
  "gosslan.fontFamily",
  "gosslan.chatStyle",
  "gosslan.appearance",
  "gosslan.dark",
] as const;

export function readSeenVersion(storage: SafeStorage): string | null {
  try {
    const raw = storage.get(RELEASE_NOTES_SEEN_KEY);
    if (!raw) return null;
    const trimmed = String(raw).trim();
    return isValidSemver(trimmed) ? trimmed : null;
  } catch {
    return null;
  }
}

/** 只接受合法 semver；非法输入不写入并返回 false。 */
export function writeSeenVersion(storage: SafeStorage, version: string): boolean {
  if (!isValidSemver(version)) return false;
  try {
    return storage.set(RELEASE_NOTES_SEEN_KEY, version);
  } catch {
    return false;
  }
}

/** 只读探测旧版本已存在的本地 UI 键；异常一律按 false（fail-safe：宁可这次不弹，也不误打扰新用户）。 */
export function hasLegacyAppData(storage: SafeStorage): boolean {
  try {
    if (storage.get(RELEASE_NOTES_SEEN_KEY) !== null) return false;
    return LEGACY_APP_DATA_KEYS.some((key) => storage.get(key) !== null);
  } catch {
    return false;
  }
}
