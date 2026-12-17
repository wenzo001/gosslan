import { beforeEach, describe, expect, it, vi } from "vitest";
import { storageRemove, storageSet } from "@/utils/safeStorage";

const STORAGE_KEY = "gosslan:recent-searches";

beforeEach(() => {
  storageRemove(STORAGE_KEY);
  vi.resetModules();
});

async function loadModule() {
  return import("./useRecentSearches");
}

describe("useRecentSearches：最近搜索存储", () => {
  it("去重置顶，最多保留 8 条", async () => {
    const m = await loadModule();
    const { recentSearches } = m.useRecentSearches();
    for (let i = 1; i <= 10; i += 1) m.addRecentSearch(`词${i}`);
    expect(recentSearches.value).toHaveLength(8);
    expect(recentSearches.value[0]).toBe("词10");
    expect(recentSearches.value[7]).toBe("词3");

    m.addRecentSearch("词5");
    expect(recentSearches.value[0]).toBe("词5");
    expect(recentSearches.value.filter((x) => x === "词5")).toHaveLength(1);
  });

  it("空串 / 纯空白不记录；单条删除与清空都持久化", async () => {
    const m = await loadModule();
    const { recentSearches, removeRecentSearch } = m.useRecentSearches();
    m.addRecentSearch("   ");
    expect(recentSearches.value).toEqual([]);

    m.addRecentSearch("甲");
    m.addRecentSearch("乙");
    removeRecentSearch("甲");
    expect(recentSearches.value).toEqual(["乙"]);

    vi.resetModules();
    const reloaded = await loadModule();
    expect(reloaded.useRecentSearches().recentSearches.value).toEqual(["乙"]);

    reloaded.clearRecentSearches();
    expect(reloaded.useRecentSearches().recentSearches.value).toEqual([]);
  });

  it("存储里是坏 JSON 时安全回落为空列表（不抛错）", async () => {
    storageSet(STORAGE_KEY, "{not-json");
    const m = await loadModule();
    expect(m.useRecentSearches().recentSearches.value).toEqual([]);
  });

  it("坏条目（非字符串）会被过滤，只保留合法非空项", async () => {
    storageSet(STORAGE_KEY, JSON.stringify(["有效", 42, null, "  ", " 再有效 "]));
    const m = await loadModule();
    expect(m.useRecentSearches().recentSearches.value).toEqual(["有效", "再有效"]);
  });
});
