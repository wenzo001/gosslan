import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

/**
 * 用户 2026-12-01：「自定义表情 gif hover 应该动起来」。
 *
 * 根因是**取错了字节**：列表缩略图走 `readStickerPreview(id, true)`，后端给的是 PNG 首帧，
 * 一张静态图再怎么 hover 也不会动。要动必须补读原图（`thumb=false`）并按 `sticker.mime`
 * 建 blob。这里钉住"补读原图"这条路径，运行时由 `--only=stickers` 段量实际调用。
 */

const read = (rel: string) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), "utf8");
const pickerSrc = read("../components/EmojiPicker.vue");

test("hover 预览会补读原图（thumb=false + 用 sticker.mime 建 blob）", () => {
  assert.match(
    pickerSrc,
    /loadStickerPreview\(sticker\.id, false, sticker\.mime \|\| "image\/gif"\)/,
    "hover 预览必须按原图（thumb=false）加载，并把 mime 传给 blob",
  );
  // 缩略图那一档保持不动：列表里 48 张图不能每张都拉原图。
  assert.match(
    pickerSrc,
    /loadStickerPreview\(sticker\.id, true, "image\/png"\)/,
    "网格缩略图仍走首帧 PNG（不要把列表改成拉原图）",
  );
});

test("预览优先用动画副本，拿不到才回落首帧", () => {
  assert.match(pickerSrc, /const stickerAnimUrls = ref<Record<string, string>>\(\{\}\)/, "必须有动画副本表");
  assert.match(
    pickerSrc,
    /stickerAnimUrls\.value\[s\.id\] \?\? stickerUrls\.value\[s\.id\]/,
    "previewSrc 必须先取动画副本、再回落静态首帧",
  );
  // 模板要绑定 previewSrc（写回 stickerUrls 就又不通了）。
  assert.match(pickerSrc, /<img :src="previewSrc"/, "预览 <img> 必须绑定 previewSrc");
});

test("动画副本随贴纸删除一起清掉（不留悬空 blob 键）", () => {
  const prune = pickerSrc.slice(pickerSrc.indexOf("for (const id of Object.keys(stickerUrls.value))"));
  const body = prune.slice(0, prune.indexOf("}\n  }"));
  assert.match(body, /delete stickerAnimUrls\.value\[id\]/, "剔除贴纸时动画副本也要删");
});
