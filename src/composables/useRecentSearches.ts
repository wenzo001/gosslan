import { readonly, ref } from "vue";
import { storageGet, storageSet } from "@/utils/safeStorage";

/**
 * 最近搜索（本机，最多 8 条）：
 *   · Apple searching.md：展示搜索历史前要考虑隐私，并且必须提供清空入口；
 *     这里只在用户真正提交搜索/打开命中时记录，不记录逐字输入；
 *   · 模块级单例：搜索页与左栏搜索框共用同一份历史（两处展示要一致）。
 */
const STORAGE_KEY = "gosslan:recent-searches";
const MAX_RECENT = 8;
const recent = ref<string[]>([]);
let loaded = false;

function load() {
  if (loaded) return;
  loaded = true;
  try {
    const raw = storageGet(STORAGE_KEY);
    if (!raw) return;
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) return;
    recent.value = parsed
      .filter((x): x is string => typeof x === "string")
      .map((x) => x.trim())
      .filter(Boolean)
      .slice(0, MAX_RECENT);
  } catch {
    recent.value = [];
  }
}

function persist() {
  // safeStorage 内部已吞掉 SecurityError/QuotaExceededError：写入失败只会让历史仅本次生效。
  storageSet(STORAGE_KEY, JSON.stringify(recent.value));
}

function ensureLoaded() {
  if (!loaded) load();
  return recent.value;
}

export function useRecentSearches() {
  ensureLoaded();
  return {
    recentSearches: readonly(recent),
    addRecentSearch,
    removeRecentSearch,
    clearRecentSearches,
  };
}

/** 记录一次已提交的搜索：去重后置顶，最多 MAX_RECENT 条。 */
export function addRecentSearch(keyword: string): void {
  ensureLoaded();
  const kw = keyword.trim();
  if (!kw) return;
  recent.value = [kw, ...recent.value.filter((x) => x !== kw)].slice(0, MAX_RECENT);
  persist();
}

export function removeRecentSearch(keyword: string): void {
  ensureLoaded();
  const next = recent.value.filter((x) => x !== keyword);
  if (next.length === recent.value.length) return;
  recent.value = next;
  persist();
}

export function clearRecentSearches(): void {
  ensureLoaded();
  if (!recent.value.length) return;
  recent.value = [];
  persist();
}
