import { test } from "node:test";
import assert from "node:assert/strict";
import { escHtml, highlightSegments, highlightText } from "./highlight.ts";

test("escHtml 转义 HTML 元字符（XSS 第一道防线）", () => {
  assert.equal(escHtml(`<img src=x onerror="alert(1)">`), "&lt;img src=x onerror=&quot;alert(1)&quot;&gt;");
  assert.equal(escHtml("a & b"), "a &amp; b");
});

test("无关键词 → 只转义，不加任何标记", () => {
  assert.equal(highlightText("plain text", ""), "plain text");
  assert.equal(highlightText("<b>hi</b>", ""), "&lt;b&gt;hi&lt;/b&gt;");
});

test("命中处包 <mark>（日志过滤的「颜色标识」就靠它）", () => {
  const out = highlightText("mesh +conn peer=abc", "conn");
  assert.match(out, /<mark[^>]*>conn<\/mark>/);
  assert.ok(out.startsWith("mesh +"), "未命中部分原样保留");
});

test("命中底色/文字走 token，不许再写死 Tailwind 调色板（U-2 全站唯一 accent）", () => {
  const out = highlightText("命中", "命中");
  // 反例自证：把 class 改回 `bg-yellow-200 dark:bg-yellow-800/50` 这条就红。
  assert.ok(out.includes("var(--gosslan-primary-light)"), "底色必须取 --gosslan-primary-light");
  // 文字用正文色（--gosslan-text），不用 accent-ink：实测 accent-ink 在 12% 底上亮 4.35 / 暗 3.69，
  // 低于 4.5（见 check-ui-runtime stage6mobile 的分档读数）。
  assert.ok(out.includes("var(--gosslan-text)"), "文字必须取 --gosslan-text");
  assert.ok(!/bg-yellow|yellow-\d|#[0-9a-f]{3,6}/i.test(out), `不得写死颜色：${out}`);
});

test("大小写不敏感，且**每一处**都标记（不是只标第一处）", () => {
  const out = highlightText("ERROR error Error", "error");
  assert.equal(out.match(/<mark/g)?.length, 3);
});

test("正则元字符按字面处理（关键词不会被当成模式）", () => {
  // `.` 若被当正则会匹配任意字符 → 「1x2」也会命中；这里必须不命中
  assert.equal(highlightText("1x2", "1.2").includes("<mark"), false);
  assert.equal(highlightText("1.2", "1.2").includes("<mark"), true);
  // `[mesh]` 若被当字符集 → 「m」也会命中
  assert.equal(highlightText("mmm", "[mesh]").includes("<mark"), false);
  // 半开括号不能让正则构造抛错
  assert.doesNotThrow(() => highlightText("a(b", "("));
});

test("关键词命中 HTML 实体名时不破坏转义（用户 2026-09-16）", () => {
  // 旧实现先 escHtml 再替换：`&` 已变成 `&amp;`，搜 `amp` 会连实体一起标记，
  // 产出 `&<mark>amp</mark>;`，渲染出来是字面的 `&amp;`。
  const out = highlightText("example & more", "amp");
  assert.equal(out.match(/<mark/g)?.length, 1, "只该标记 example 里的 amp");
  assert.ok(out.includes("&amp; more"), `实体必须保持完整：${out}`);
  assert.ok(!out.includes("&<mark"), `不得在实体内部标记：${out}`);
  // lt / gt / quot 同理
  assert.ok(highlightText("a < b", "lt").includes("&lt;"));
  assert.ok(highlightText('say "hi"', "quot").includes("&quot;"));
});

test("highlightSegments：与 highlightText 同一匹配口径，切出命中片段供模板渲染", () => {
  const seg = highlightSegments("Foo bar FOO", "foo");
  assert.deepEqual(seg, [
    { text: "Foo", hit: true },
    { text: " bar ", hit: false },
    { text: "FOO", hit: true },
  ]);
  assert.deepEqual(highlightSegments("plain", "  "), [{ text: "plain", hit: false }]);
  assert.deepEqual(highlightSegments("", "x"), []);
  assert.deepEqual(highlightSegments("1x2", "1.2"), [{ text: "1x2", hit: false }]);
  // 片段拼接后必须与原文完全一致（不丢空格、不重复命中）
  const text = "收藏 image-e5d1 1 文本";
  assert.equal(highlightSegments(text, "1").map((x) => x.text).join(""), text);
});

test("文本里的 HTML 先被转义，再标记 —— 不产生可执行标记", () => {
  const out = highlightText("<script>x</script>", "script");
  assert.ok(out.includes("<mark"), "关键词仍应被标记");
  assert.ok(!out.includes("<script"), "原始标签不得原样出现在结果里");
  assert.ok(!out.includes("</script"), "闭合标签同样不得原样出现");
});
