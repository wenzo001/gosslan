/**
 * 个人记录分类 / 取消收藏 / 人工额度 / 初始稿 / 搜索语料 / 冲突判定的纯函数判据。
 *
 * 这些规则此前散在 FavoritePanel 与 store 里，且用 `conv_id === myDeviceId` 猜来源；
 * 现在后端有独立 `origin` 与 `favorited`，这里把每条组合钉死，面板与 store 共用同一份实现。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  RECORD_TABS,
  compareRecordOrder,
  countManualFavorites,
  initialRecordDraft,
  isManualFavorite,
  isRecordEditConflict,
  isRecordNotFound,
  isUnfavoriteAction,
  latestRecordDraft,
  matchesRecordTab,
  recordOrigin,
  recordSearchCorpus,
  recordSortTs,
  sourceLabelKey,
  type RecordTab,
} from "./personalRecords.ts";
import type { FavoriteEdit, FavoriteEntry } from "@/types";
import { encodeNote } from "./noteImages.ts";

function entry(over: Partial<FavoriteEntry>): FavoriteEntry {
  return {
    id: "r1",
    msg_id: "m1",
    conv_id: "conv-1",
    sender_id: "peer-1",
    kind: "text",
    content: "原文快照",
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

const fav = entry({ id: "fav", origin: "favorite", favorited: true, content: "收藏原文" });
const selfFav = entry({ id: "selfFav", origin: "self", favorited: true, msg_id: "ms1", conv_id: "me", content: "自聊已收藏" });
const selfPlain = entry({ id: "selfPlain", origin: "self", favorited: false, msg_id: "ms2", conv_id: "me", content: "自聊未收藏" });
const note = entry({ id: "note", origin: "note", favorited: false, msg_id: "note-1", conv_id: "", sender_id: "me", content: "笔记正文" });
const all = [fav, selfFav, selfPlain, note];

test("四个分类的标签顺序固定：全部 / 收藏 / 笔记 / 发给自己", () => {
  assert.deepEqual(
    RECORD_TABS.map((t) => t.key),
    ["all", "favorites", "notes", "self"],
  );
  assert.deepEqual(
    RECORD_TABS.map((t) => t.label),
    ["favorite.filterAll", "records.favorites", "records.notes", "records.self"],
  );
});

test("分类按 origin/favorited 判定，不靠 conv_id 猜", () => {
  const ids = (tab: RecordTab) => all.filter((f) => matchesRecordTab(f, tab)).map((f) => f.id);
  assert.deepEqual(ids("all"), ["fav", "selfFav", "selfPlain", "note"], "全部：每条一次，自聊已收藏不重复");
  assert.deepEqual(ids("favorites"), ["fav", "selfFav"], "收藏：聊天收藏 + 显式收藏的自聊记录");
  assert.deepEqual(ids("notes"), ["note"], "笔记：只有 origin=note");
  assert.deepEqual(ids("self"), ["selfFav", "selfPlain"], "发给自己：全部自聊记录，含未收藏/已收藏");
  // 自聊记录被显式收藏后仍归属 self，只在「全部」出现一次；同时能被「收藏」与「发给自己」找到。
  assert.equal(ids("all").filter((id) => id === "selfFav").length, 1, "已收藏的自聊记录在全部里只出现一次");
  assert.ok(matchesRecordTab(selfFav, "favorites") && matchesRecordTab(selfFav, "self"));
  // 自聊记录识别不依赖 conv_id / sender_id：即便它们被改脏，origin 仍是唯一归属。
  assert.ok(matchesRecordTab(entry({ origin: "self", favorited: false, conv_id: "conv-x", sender_id: "peer-x" }), "self"));
});

test("旧数据缺 origin 时按聊天收藏处理，不误判为自聊/笔记", () => {
  const legacy = { favorited: true } as Pick<FavoriteEntry, "origin" | "favorited">;
  assert.equal(recordOrigin(legacy as Pick<FavoriteEntry, "origin">), "favorite");
  assert.equal(matchesRecordTab(legacy, "favorites"), true);
  assert.equal(matchesRecordTab(legacy, "notes"), false);
  assert.equal(matchesRecordTab(legacy, "self"), false);
  assert.equal(sourceLabelKey(legacy as Pick<FavoriteEntry, "origin">), "records.favorites");
  assert.equal(sourceLabelKey(selfFav), "records.self");
  assert.equal(sourceLabelKey(note), "records.notes");
});

test("取消收藏只针对「发给自己 + 已收藏」；其余是显式删除记录", () => {
  assert.equal(isUnfavoriteAction(selfFav), true, "自聊已收藏 → 取消收藏");
  assert.equal(isUnfavoriteAction(selfPlain), false, "自聊未收藏 → 删除记录");
  assert.equal(isUnfavoriteAction(fav), false, "聊天收藏 → 删除记录");
  assert.equal(isUnfavoriteAction(note), false, "笔记 → 删除记录");
  // 取消收藏只清 favorited：记录本身仍在，发给自己分类仍找得到，全部里仍只一次。
  const afterUnfavorite = { ...selfFav, favorited: false };
  assert.ok(matchesRecordTab(afterUnfavorite, "self"), "取消收藏后仍保留在「发给自己」");
  assert.ok(!matchesRecordTab(afterUnfavorite, "favorites"), "取消收藏后退出「收藏」分类");
  assert.deepEqual(
    all.map((f) => f.id).filter((id) => id === afterUnfavorite.id),
    ["selfFav"],
    "取消收藏不产生第二条记录",
  );
});

test("人工收藏额度只数 origin=favorite：自聊与笔记不占额度", () => {
  assert.equal(isManualFavorite(fav), true);
  assert.equal(isManualFavorite(selfFav), false);
  assert.equal(isManualFavorite(note), false);
  assert.equal(countManualFavorites(all), 1);
  assert.equal(countManualFavorites([]), 0);
  // 反例：把自聊/笔记也算进额度会让 1000 条额度被自动收录挤爆。
  const wrong = all.filter((f) => f.origin !== "note");
  assert.equal(wrong.length, 3, "反例分母：除笔记外三条");
  assert.notEqual(countManualFavorites(wrong), wrong.length, "自聊已收藏不得计入人工额度");
});

test("编辑器初始稿：文本取原文；非文本取可读标题且正文留空（不灌 JSON）；编辑稿优先", () => {
  const textDraft = initialRecordDraft(entry({ kind: "text", content: "一段原文" }), undefined, "可读标题");
  assert.deepEqual(textDraft, { title: "", body: "一段原文", revision: 0 });

  const codeDraft = initialRecordDraft(entry({ kind: "code", content: "const a = 1;" }), undefined, "code.ts");
  assert.deepEqual(codeDraft, { title: "", body: "const a = 1;", revision: 0 });

  const fileContent = JSON.stringify({ name: "季度报告.pdf", path: "/tmp/a.pdf", size: 2048, subtype: "file" });
  const fileDraft = initialRecordDraft(entry({ kind: "file", content: fileContent, media_path: "/tmp/a.pdf" }), undefined, "季度报告.pdf");
  assert.deepEqual(fileDraft, { title: "季度报告.pdf", body: "", revision: 0 }, "文件不把载荷 JSON 灌进正文");
  assert.ok(!fileDraft.body.includes("path"), "正文里不得出现副本路径/JSON 字段");

  const imageDraft = initialRecordDraft(entry({ kind: "image", content: JSON.stringify({ name: "图.png" }) }), undefined, "图.png");
  assert.deepEqual(imageDraft, { title: "图.png", body: "", revision: 0 });

  const mergeDraft = initialRecordDraft(entry({ kind: "merge", content: "{\"title\":\"聊天记录\"}" }), undefined, "聊天记录");
  assert.deepEqual(mergeDraft, { title: "聊天记录", body: "", revision: 0 });

  const todoDraft = initialRecordDraft(entry({ kind: "todo", content: "{\"title\":\"任务\"}" }), undefined, "任务");
  assert.deepEqual(todoDraft, { title: "任务", body: "", revision: 0 });

  const edit: FavoriteEdit = { title: "我的标题", body: "我的正文", revision: 3, editedAt: 99 };
  for (const kind of ["text", "code", "image", "file", "merge", "todo"] as const) {
    const draft = initialRecordDraft(entry({ kind, content: fileContent }), edit, "可读标题");
    assert.deepEqual(draft, { title: "我的标题", body: "我的正文", revision: 3 }, `${kind} 都要载入已有编辑稿`);
  }

  assert.deepEqual(initialRecordDraft(undefined, undefined, ""), { title: "", body: "", revision: 0 }, "新建笔记是空白稿");
  // 重载最新版：即使已有本地编辑稿，也以服务端最新稿与 revision 为基准。
  const latest = latestRecordDraft(entry({ kind: "file", content: fileContent }), edit, "季度报告.pdf");
  assert.deepEqual(latest, { title: "我的标题", body: "我的正文", revision: 3 });
});

test("搜索语料同时包含原文快照、文件名、编辑稿标题与正文", () => {
  const edit: FavoriteEdit = { title: "改过的标题", body: "编辑稿独有词", revision: 2, editedAt: 10 };
  const corpus = recordSearchCorpus(
    entry({ kind: "file", content: "{\"name\":\"原件.pdf\"}", edit }),
    "收藏时的原文小字",
    "原件.pdf",
  );
  assert.deepEqual(corpus, ["收藏时的原文小字", "原件.pdf", "改过的标题", "编辑稿独有词"]);
  assert.ok(corpus.some((s) => s.includes("原文小字")), "原文仍可被搜到");
  assert.ok(corpus.some((s) => s.includes("编辑稿独有词")), "编辑稿正文可被搜到");
  assert.ok(corpus.some((s) => s.includes("改过的标题")), "编辑稿标题可被搜到");
  assert.deepEqual(recordSearchCorpus(entry({ edit: undefined }), "原文", ""), ["原文"]);
});

test("笔记搜索语料只含可读正文，不含图片编码或占位符", () => {
  const img = "data:image/png;base64,QUJD";
  const body = encodeNote(["Before", "After"], [img]);
  const noteRecord = entry({ origin: "note", content: body });
  const corpus = recordSearchCorpus(noteRecord, body, "");
  assert.ok(corpus.some((text) => text.includes("Before After")));
  assert.ok(!corpus.join(" ").includes("QUJD"), "图片 base64 不得成为搜索词");
  assert.ok(!corpus.join(" ").includes("gosslanNote"), "信封字段不得成为搜索词");
  assert.ok(!corpus.join(" ").includes("图片"), "本地搜索与 SQL 一样不搜索图片占位符");

  const edited = { ...noteRecord, edit: { title: "", body: encodeNote(["Edited", "tail"], [img]), revision: 2, editedAt: 10 } };
  const editedCorpus = recordSearchCorpus(edited, body, "");
  assert.ok(editedCorpus.some((text) => text.includes("Edited tail")));
  assert.ok(!editedCorpus.join(" ").includes("QUJD"));
});

test("排序键：编辑稿 editedAt 优先，否则 favorited_at；同键按 id 降序（与后端 keyset 一致）", () => {
  const base = 1000;
  const olderEdited = entry({
    id: "a",
    favorited_at: base + 1,
    edit: { title: "t", body: "b", revision: 1, editedAt: base + 50 },
  });
  const newerPlain = entry({ id: "b", favorited_at: base + 20 });
  const tieEdited = entry({
    id: "c",
    favorited_at: base + 2,
    edit: { title: "t", body: "b", revision: 1, editedAt: base + 50 },
  });
  assert.equal(recordSortTs(olderEdited), base + 50, "有编辑稿时不看 favorited_at");
  assert.equal(recordSortTs(newerPlain), base + 20);
  const sorted = [newerPlain, olderEdited, tieEdited].sort(compareRecordOrder).map((f) => f.id);
  // editedAt=base+50 的两条按 id 降序（c > a），再是未编辑的 newerPlain。
  assert.deepEqual(sorted, ["c", "a", "b"]);
  // 反例自证：把比较器换成“只按时间”时，乱序输入的平局项顺序会变（id 破平局不能省）。
  const timeOnly = [olderEdited, tieEdited].sort((x, y) => recordSortTs(y) - recordSortTs(x)).map((f) => f.id);
  assert.deepEqual(timeOnly, ["a", "c"], "只按时间会保留输入顺序，与 a/c 的 id 降序相反");
  assert.notDeepEqual(
    timeOnly,
    [olderEdited, tieEdited].sort(compareRecordOrder).map((f) => f.id),
    "id 破平局必须改变平局结果，否则比较器与“只按时间”等价",
  );
});

test("冲突/记录缺失能按后端错误串识别，其它保存错误不误判", () => {
  assert.equal(isRecordEditConflict(new Error("RECORD_EDIT_CONFLICT")), true);
  assert.equal(isRecordEditConflict("RECORD_EDIT_CONFLICT"), true);
  assert.equal(isRecordEditConflict(new Error("code=RECORD_EDIT_CONFLICT 记录已在别处更新")), true);
  assert.equal(isRecordEditConflict("RECORD_NOT_FOUND"), false);
  assert.equal(isRecordEditConflict(new Error("磁盘已满")), false);
  assert.equal(isRecordNotFound(new Error("RECORD_NOT_FOUND")), true);
  assert.equal(isRecordNotFound("RECORD_EDIT_CONFLICT"), false);
  assert.equal(isRecordNotFound(undefined), false);
  // 反例：把 RECORD_EDIT_CONFLICT 当作普通失败会丢掉「重载最新版」入口；这里钉住两者不混。
  assert.notEqual(isRecordEditConflict("RECORD_NOT_FOUND"), isRecordNotFound("RECORD_NOT_FOUND"));
});
