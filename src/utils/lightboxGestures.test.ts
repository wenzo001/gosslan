import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import {
  MAX_SCALE,
  MIN_SCALE,
  clampScale,
  keepThumbVisible,
  lightboxNavigation,
  pinchScale,
  swipeDirection,
  thumbScrollLeft,
  wheelScrollDelta,
} from "./lightboxGestures.ts";

test("缩放夹取：上下限与非法值", () => {
  assert.equal(clampScale(1), 1);
  assert.equal(clampScale(0.2), MIN_SCALE, "不允许缩到比适应屏幕更小");
  assert.equal(clampScale(99), MAX_SCALE);
  assert.equal(clampScale(Number.NaN), MIN_SCALE, "NaN 不能让界面炸掉");
  assert.equal(clampScale(Number.POSITIVE_INFINITY), MAX_SCALE);
});

test("双指缩放按距离比例（不是位移之和）", () => {
  // 距离翻倍 ⇒ 倍率翻倍
  assert.equal(pinchScale(100, 200, 1), 2);
  // 距离减半 ⇒ 倍率减半（不小于下限）
  assert.equal(pinchScale(100, 50, 2), 1);
  // 从已有倍率继续放大
  assert.equal(pinchScale(100, 100, 3), 3);
  // 超过上限被夹住
  assert.equal(pinchScale(50, 500, 4), MAX_SCALE);
  // 起点两指几乎重叠 ⇒ 保持原倍率（否则会随机跳到极值）
  assert.equal(pinchScale(3, 300, 1.5), 1.5);
  assert.equal(pinchScale(Number.NaN, 300, 1.5), 1.5);
});

test("滑动切图：阈值、主轴与边界意图", () => {
  // 正常左划 ⇒ 下一张
  assert.equal(swipeDirection(-120, 10, 1), 1);
  // 正常右划 ⇒ 上一张
  assert.equal(swipeDirection(120, 10, 1), -1);
  // 位移不够 ⇒ 不动
  assert.equal(swipeDirection(-30, 0, 1), null);
  // 斜着划（垂直占优）⇒ 不动
  assert.equal(swipeDirection(-100, -140, 1), null);
  // 放大状态下横向拖动是"看局部"，不能切图
  assert.equal(swipeDirection(-200, 0, 2), null);
  // 边界仍返回意图方向，交给统一导航函数提示；单图也一样。
  assert.equal(swipeDirection(200, 0, 1), -1);
  assert.equal(swipeDirection(-200, 0, 1), 1);
  // 非有限值不处理
  assert.equal(swipeDirection(Number.NaN, 0, 1), null);
});

test("缩略图滚轮：纵向滚轮转横向，并按行/页归一化", () => {
  assert.equal(wheelScrollDelta(0, 120, 0, 800), 120);
  assert.equal(wheelScrollDelta(-150, 120, 0, 800), -150, "横向主轴优先");
  assert.equal(wheelScrollDelta(0, 3, 1, 800), 48);
  assert.equal(wheelScrollDelta(0, 1, 2, 800), 800);
  assert.equal(wheelScrollDelta(0, 0, 0, 800), 0);
  assert.equal(wheelScrollDelta(Number.NaN, 120, 0, 800), 120, "坏轴不掩盖另一条有效轴");
  assert.equal(wheelScrollDelta(Number.NaN, Number.NaN, 0, 800), 0);
});

test("缩略图滚动：夹在两端，不把越界滚轮传给图片缩放", () => {
  assert.equal(thumbScrollLeft(100, 120, 500), 220);
  assert.equal(thumbScrollLeft(450, 120, 500), 500);
  assert.equal(thumbScrollLeft(20, -120, 500), 0);
  assert.equal(thumbScrollLeft(20, 120, 0), 0);
});

test("当前缩略图：切图后自动滚入可视区，已在视口内不抖动", () => {
  const base = { current: 100, max: 500, padding: 12 };
  assert.equal(keepThumbVisible({ ...base, current: 50, thumbStart: 20, thumbEnd: 110, viewportStart: 100, viewportEnd: 500 }), 0);
  assert.equal(keepThumbVisible({ ...base, thumbStart: 450, thumbEnd: 540, viewportStart: 100, viewportEnd: 500 }), 152);
  assert.equal(keepThumbVisible({ ...base, thumbStart: 150, thumbEnd: 240, viewportStart: 100, viewportEnd: 500 }), 100);
});

/**
 * 挂载即定位（用户 2026-11-30 实报）：独立预览窗是"取到相册后才挂载 `<ImageLightbox>`"，
 * 挂载那一刻 `index` 已经是最终值，`open/index` 的 watcher 一次都不会触发 ⇒
 * 缩略图条停在最前面、选中框在屏幕外。行为由 `--only=lightbox` 的真浏览器探针背书；
 * 这里钉接线形状，避免"删掉 onMounted 那一次"时整套单测仍然全绿。
 */
test("预览窗挂载即定位：首帧也要把当前缩略图滚进来", () => {
  const src = readFileSync(new URL("../components/message/ImageLightbox.vue", import.meta.url), "utf8");
  assert.match(src, /function revealActiveThumb/, "revealActiveThumb 被删了，判据要跟着改");
  assert.match(
    src,
    /onMounted\(\(\) => \{\s*if \(props\.open\) void revealActiveThumb\(\);\s*\}\);/,
    "挂载路径不再补一次定位 ⇒ 预览窗首帧的缩略图条会停在最前面",
  );
});

test("灯箱导航：非循环，第一张/最后一张/单图各有边界反馈", () => {
  assert.deepEqual(lightboxNavigation(0, 1, 3), { next: 1, boundary: null });
  assert.deepEqual(lightboxNavigation(2, -1, 3), { next: 1, boundary: null });
  assert.deepEqual(lightboxNavigation(0, -1, 3), { next: null, boundary: "first" });
  assert.deepEqual(lightboxNavigation(2, 1, 3), { next: null, boundary: "last" });
  assert.deepEqual(lightboxNavigation(0, -1, 1), { next: null, boundary: "single" });
  assert.deepEqual(lightboxNavigation(0, 1, 1), { next: null, boundary: "single" });
  assert.deepEqual(lightboxNavigation(0, 1, 0), { next: null, boundary: null });
  // 防御脏下标：夹到合法端点，但仍不回绕。
  assert.deepEqual(lightboxNavigation(-4, -1, 3), { next: null, boundary: "first" });
  assert.deepEqual(lightboxNavigation(99, 1, 3), { next: null, boundary: "last" });
});
