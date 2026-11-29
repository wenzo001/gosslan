import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { enUS, zhCN } from "../i18n/locales.ts";

const source = readFileSync(new URL("../components/message/ImageLightbox.vue", import.meta.url), "utf8");

function navBlock(side: "left" | "right"): string {
  const match = new RegExp(`<div v-if="images\\.length" class="absolute ${side}-4[\\s\\S]*?<\\/div>`).exec(source);
  assert.ok(match, `${side} 导航按钮没有覆盖单图场景（不能用 hasMultiple 隐藏）`);
  return match[0];
}

test("灯箱按钮：单图也保留可键盘激活的原生按钮，左右都走统一 go()", () => {
  const prev = navBlock("left");
  const next = navBlock("right");
  assert.match(prev, /<button\s+type="button"/);
  assert.match(next, /<button\s+type="button"/);
  assert.doesNotMatch(prev, /:disabled|\bdisabled\b/);
  assert.doesNotMatch(next, /:disabled|\bdisabled\b/);
  assert.match(prev, /@click\.stop="go\(-1\)"/);
  assert.match(next, /@click\.stop="go\(1\)"/);
  assert.doesNotMatch(source, /%\s*props\.images\.length/, "导航不允许取模回绕");
});

test("灯箱键盘与触屏：方向键和有效滑动都汇入同一个非循环导航函数", () => {
  assert.match(source, /if \(e\.key === "ArrowLeft"\) \{\s*e\.preventDefault\(\);\s*go\(-1\);/);
  assert.match(source, /if \(e\.key === "ArrowRight"\) \{\s*e\.preventDefault\(\);\s*go\(1\);/);
  assert.match(source, /const dir = swipeDirection\([\s\S]*?\);\s*if \(dir !== null\) go\(dir\);/);
  assert.match(source, /lightboxNavigation\(props\.index, delta, props\.images\.length\)/);
  for (const key of ["msg.lightbox.firstImage", "msg.lightbox.lastImage", "msg.lightbox.onlyImage"]) {
    assert.ok(zhCN[key]?.trim(), `zh-CN 缺 ${key}`);
    assert.ok(enUS[key]?.trim(), `en-US 缺 ${key}`);
  }
});

test("灯箱缩略图：选中态增强只画环/柔光/浅底，不改尺寸或缩放", () => {
  const match = /<button\s+v-for="\(img, i\) in images"[\s\S]*?<\/button>/.exec(source);
  assert.ok(match, "找不到缩略图按钮，判据会空转");
  const button = match[0];
  assert.match(button, /h-\[62px\] w-\[90px\]/, "缩略图基准尺寸必须固定");
  assert.match(button, /bg-white\/15 ring-2 ring-\[var\(--gosslan-primary\)\] shadow-\[0_0_0_3px_var\(--gosslan-primary-ring\)\]/);
  const selected = /:class="i === index\s*\?\s*'([^']+)'/.exec(button)?.[1] ?? "";
  assert.ok(selected, "选中态 class 没找到");
  assert.doesNotMatch(selected, /(?:^|\s)(?:hover:|active:)?(?:scale|transform)/, "选中态不能靠缩放/位移制造布局跳动");
  assert.match(button, /:aria-current="i === index \? 'true' : undefined"/);
});
