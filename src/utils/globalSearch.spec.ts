/**
 * 全局搜索的收藏/个人记录分区：编辑稿与原文同时可搜；自聊已收藏只出现一次；标题优先编辑稿。
 * （T2/Vitest：globalSearch 走 `@/` 别名，node --test 载不进来。）
 */
import { describe, expect, it } from "vitest";
import type { FavoriteEntry } from "@/types";
import { t } from "@/i18n";
import {
  favoriteHitsFromEntries,
  hitsOfScope,
  runGlobalSearch,
  runGlobalSearchAsync,
  type GlobalSearchContext,
} from "./globalSearch";

function entry(over: Partial<FavoriteEntry> = {}): FavoriteEntry {
  return {
    id: "r1",
    msg_id: "m1",
    conv_id: "conv-1",
    sender_id: "peer-1",
    kind: "text",
    content: "原文",
    ts: 1,
    favorited_at: 2,
    media_path: null,
    media_size: 0,
    available: true,
    origin: "favorite",
    favorited: true,
    ...over,
  };
}

const edited = entry({
  id: "fav",
  msg_id: "m-fav",
  content: "收藏时的原文甲乙",
  edit: { title: "编辑后的标题丙丁", body: "编辑后的正文戊己", revision: 1, editedAt: 9 },
});
const file = entry({
  id: "file",
  msg_id: "m-file",
  kind: "file",
  content: JSON.stringify({ name: "季度报告.pdf", path: "/tmp/9f1c-uuid.pdf", size: 2048, subtype: "file" }),
  media_path: "/tmp/9f1c-uuid.pdf",
  edit: { title: "我的报告", body: "报告笔记", revision: 1, editedAt: 8 },
});
const selfFav = entry({
  id: "selfFav", msg_id: "m-self", conv_id: "me", sender_id: "me", origin: "self", favorited: true, content: "给自己的原文庚辛",
});
const note = entry({
  id: "note", msg_id: "note-1", conv_id: "", sender_id: "me", kind: "text", origin: "note", favorited: false,
  content: "笔记正文", edit: { title: "笔记标题", body: "笔记正文", revision: 1, editedAt: 7 },
});

const ctx: GlobalSearchContext = {
  friends: [],
  groups: [],
  nicknameOf: (id) => (id === "me" ? "我" : "好友"),
  favorites: [edited, file, selfFav, note],
  groupTodoRows: {},
};

function hits(keyword: string) {
  return hitsOfScope(runGlobalSearch(ctx, keyword), "favorites");
}

describe("全局搜索 · 个人记录", () => {
  it("搜索同时命中编辑稿标题、编辑稿正文与收藏原文", () => {
    expect(hits("丙丁").map((h) => h.key)).toEqual(["fav:fav"]);
    expect(hits("戊己").map((h) => h.key)).toEqual(["fav:fav"]);
    expect(hits("甲乙").map((h) => h.key)).toEqual(["fav:fav"]); // 编辑稿存在时原文仍可被搜到
  });

  it("命中标题优先编辑稿标题；无编辑稿标题的文件用原文件名，不用副本路径 uuid", () => {
    expect(hits("丙丁")[0].title).toBe("编辑后的标题丙丁");
    expect(hits("季度")[0].title).toBe("我的报告");
    const plainFile: GlobalSearchContext = {
      ...ctx,
      favorites: [entry({
        id: "file2", msg_id: "m-file2", kind: "file",
        content: JSON.stringify({ name: "年度总结.docx", path: "/tmp/aaaa-bbbb.docx", size: 10, subtype: "file" }),
        media_path: "/tmp/aaaa-bbbb.docx",
      })],
    };
    const hit = hitsOfScope(runGlobalSearch(plainFile, "年度总结"), "favorites");
    expect(hit).toHaveLength(1);
    expect(hit[0].title).toBe("年度总结.docx");
    expect(hit[0].title).not.toContain("aaaa");
  });

  it("笔记可搜标题与正文，命中来源标注为笔记", () => {
    expect(hits("笔记标题")).toHaveLength(1);
    expect(hits("笔记正文")[0].title).toBe("笔记标题");
    expect(hits("笔记标题")[0].sub).toContain(t("records.notes"));
  });

  it("已收藏的自聊记录只出现一次，来源仍是「发给自己」", () => {
    const found = hits("庚辛");
    expect(found.map((h) => h.key)).toEqual(["fav:selfFav"]); // 全部/全局搜索不重复挂同一条
    expect(found[0].sub).toContain(t("records.self"));
  });

  it("不匹配的编辑稿/原文不会误命中", () => {
    expect(hits("完全不存在zzz")).toEqual([]);
  });
});

describe("全局搜索 · 个人记录全范围（P1-08 异步路径）", () => {
  const remote = entry({
    id: "remote",
    msg_id: "m-remote",
    content: "线上原文",
    edit: { title: "远程命中标题", body: "远程命中正文", revision: 1, editedAt: 20 },
  });

  it("后端全范围搜索能命中不在已加载页里的记录，并整体替换同步收藏命中（不重复）", async () => {
    const asyncCtx: GlobalSearchContext = {
      ...ctx,
      searchFavorites: async (keyword) => {
        // 模拟后端 SQL 全量搜索：已加载的 ctx.favorites 只代表第一页，remote 在页外。
        if (keyword === "丙丁") return [edited];
        if (keyword === "远程标题") return [remote];
        return [];
      },
    };
    // 同步路径（只有已加载页）看不到 remote —— 证明命中确实来自后端全范围搜索。
    expect(hitsOfScope(runGlobalSearch(asyncCtx, "远程标题"), "favorites")).toEqual([]);
    const found = hitsOfScope(await runGlobalSearchAsync(asyncCtx, "远程标题"), "favorites");
    expect(found.map((h) => h.key)).toEqual(["fav:remote"]);
    expect(found[0].title).toBe("远程命中标题");
    expect(found[0].sub).toContain(t("records.favorites"));

    // 后端命中了已加载页里的同一条：只能出现一次（替换同步结果，不叠加）。
    const deduped = hitsOfScope(await runGlobalSearchAsync(asyncCtx, "丙丁"), "favorites");
    expect(deduped.map((h) => h.key)).toEqual(["fav:fav"]);
    expect(deduped).toHaveLength(1);

    // 人员/任务等其它分区仍由同步 provider 提供，不受替换影响。
    const withPeople: GlobalSearchContext = {
      ...asyncCtx,
      friends: [{ device_id: "p1", nickname: "小明", avatar: null, device_type: "desktop", online: true }],
      searchFavorites: async () => [remote],
    };
    const all = await runGlobalSearchAsync(withPeople, "小明");
    expect(hitsOfScope(all, "people").map((h) => h.key)).toEqual(["friend:p1"]);
    // 后端搜索以关键词返回 remote：后端已按同一语料筛过，前端不得再按摘要文案二次过滤掉。
    expect(hitsOfScope(all, "favorites").map((h) => h.key)).toEqual(["fav:remote"]);
  });

  it("后端搜索不可用/失败时退回同步收藏命中，不把“搜不了”显示成“没有命中”", async () => {
    const failing: GlobalSearchContext = {
      ...ctx,
      searchFavorites: async () => {
        throw new Error("backend down");
      },
    };
    const found = hitsOfScope(await runGlobalSearchAsync(failing, "丙丁"), "favorites");
    expect(found.map((h) => h.key)).toEqual(["fav:fav"]);
    // 未提供 searchFavorites：与同步结果完全一致。
    const noRemote = hitsOfScope(await runGlobalSearchAsync(ctx, "丙丁"), "favorites");
    expect(noRemote.map((h) => h.key)).toEqual(["fav:fav"]);
  });

  it("favoriteHitsFromEntries：assumeMatched 由后端判定命中，不再二次按标题摘要过滤", () => {
    // 关键词只出现在文件载荷的 `path` 里：后端按 content 命中，但前端人话摘要/文件名都不含它。
    const hidden = entry({
      id: "hidden",
      msg_id: "m-hidden",
      kind: "file",
      content: JSON.stringify({
        name: "报告.pdf",
        path: "/tmp/后端关键字.pdf",
        size: 1,
        subtype: "file",
      }),
      media_path: "/tmp/后端关键字.pdf",
      edit: { title: "不带关键词的标题", body: "不带关键词的正文", revision: 1, editedAt: 1 },
    });
    expect(favoriteHitsFromEntries(ctx, [hidden], "后端关键字")).toEqual([]);
    expect(favoriteHitsFromEntries(ctx, [hidden], "后端关键字", { assumeMatched: true })
      .map((h) => h.key)).toEqual(["fav:hidden"]);
  });
});
