import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { CLAMP_LINES, exceedsClampLines } from "./clampedText.ts";

test("长文本行数档位：按重要程度固定 3 / 5 / 7 行", () => {
  assert.equal(CLAMP_LINES.compact, 3, "次级信息 3 行");
  assert.equal(CLAMP_LINES.standard, 5, "常规正文 5 行");
  assert.equal(CLAMP_LINES.primary, 7, "主要内容 7 行");
  // 三档必须递增（否则「重要内容折叠更狠」是配置写反了）
  assert.ok(CLAMP_LINES.compact < CLAMP_LINES.standard && CLAMP_LINES.standard < CLAMP_LINES.primary);
});

test("超行判定按整行高度：正好 N 行不折叠，超过 N 行才折叠（留 1px 子像素余量）", () => {
  const lh = 20;
  assert.equal(exceedsClampLines(20 * 3, lh, 3), false, "正好 3 行不算超");
  assert.equal(exceedsClampLines(20 * 3 + 1, lh, 3), false, "1px 取整余量不算超");
  assert.equal(exceedsClampLines(20 * 3 + 2, lh, 3), true, "超过 3 行必须折叠");
  assert.equal(exceedsClampLines(20 * 5, lh, 5), false);
  assert.equal(exceedsClampLines(20 * 8, lh, 7), true);
  // 异常读数失败关闭（宁可不显示展开按钮，也不要误报）
  assert.equal(exceedsClampLines(Number.NaN, lh, 3), false);
  assert.equal(exceedsClampLines(100, 0, 3), false);
  assert.equal(exceedsClampLines(100, lh, 0), false);
});

test("ClampedText 换文本后重置展开态（新内容必须默认折叠）", () => {
  const src = readFileSync(new URL("../components/ui/ClampedText.vue", import.meta.url), "utf8");
  const textWatch = src.slice(
    src.indexOf("watch(\n  () => props.text,"),
    src.indexOf("watch(\n  () => props.importance,"),
  );
  assert.ok(textWatch.length > 0, "props.text 的 watcher 锚点已漂");
  assert.match(textWatch, /expanded\.value = false/, "换文本时必须收起上一条内容的展开态");
});
