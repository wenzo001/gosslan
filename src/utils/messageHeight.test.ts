import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { registerHooks } from "node:module";
import { join } from "node:path";
import test from "node:test";
import { pathToFileURL } from "node:url";
import type { MessageRecord } from "@/types";

// Node 的 strip-types 不解析 Vite 别名；只在本测试进程里把 @/ 映射到真实源码。
const SRC = join(import.meta.dirname, "..");
registerHooks({
  resolve(specifier, context, nextResolve) {
    if (!specifier.startsWith("@/")) return nextResolve(specifier, context);
    const base = join(SRC, specifier.slice(2));
    const file = [base, `${base}.ts`, join(base, "index.ts")].find((candidate) => existsSync(candidate))!;
    return nextResolve(pathToFileURL(file).href, context);
  },
});
const {
  BUBBLE_CACHE_MAX,
  advanceBubbleCacheGeneration,
  bubbleCacheEntryCount,
  bubbleCacheKey,
  estimateMessageHeight,
} = await import("./messageHeight.ts");

const message = (overrides: Partial<MessageRecord> = {}) => ({
  msg_id: "m1", local_id: "m1", conv_id: "c1", sender_id: "me", receiver_id: "peer",
  kind: "text", content: "hello", ts: 1, seq: 1, status: "sent",
  ...overrides,
}) as MessageRecord;
const measure = (s: string) => s.length * 10;

test("bubbleCacheKey 覆盖字体、量具世代、列宽、像素宽与量具函数身份", () => {
  const m = message();
  const base = bubbleCacheKey(m, "md", undefined, 35, { width: 320, measure });
  const variants = [
    bubbleCacheKey(m, "lg", undefined, 35, { width: 320, measure }),
    bubbleCacheKey(m, "md", undefined, 34, { width: 320, measure }),
    bubbleCacheKey(m, "md", undefined, 35, { width: 319, measure }),
    bubbleCacheKey(m, "md", undefined, 35, { width: 320, measure: (s) => s.length * 9 }),
  ];
  for (const variant of variants) assert.notEqual(variant, base, "删掉任一布局维度后这条会相等");
  advanceBubbleCacheGeneration();
  assert.notEqual(bubbleCacheKey(m, "md", undefined, 35, { width: 320, measure }), base);
});

test("bubbleCacheKey 覆盖 kind/content/媒体尺寸与 todo live，删除任一维度必须红", () => {
  const text = message();
  assert.notEqual(bubbleCacheKey(text, "md"), bubbleCacheKey(message({ msg_id: "m2" }), "md"));
  assert.notEqual(bubbleCacheKey(text, "md"), bubbleCacheKey(message({ kind: "code" }), "md"));
  assert.notEqual(bubbleCacheKey(text, "md"), bubbleCacheKey(message({ content: "world" }), "md"));
  const image = message({ kind: "image", content: JSON.stringify({ w: 100, h: 200 }) });
  assert.notEqual(bubbleCacheKey(image, "md"), bubbleCacheKey(message({ kind: "image", content: JSON.stringify({ w: 101, h: 200 }) }), "md"));
  assert.notEqual(bubbleCacheKey(image, "md"), bubbleCacheKey(message({ kind: "image", content: JSON.stringify({ w: 100, h: 201 }) }), "md"));
  const file = message({ kind: "file", content: JSON.stringify({ subtype: "image", path: "/a", w: 100, h: 200 }) });
  assert.notEqual(bubbleCacheKey(file, "md"), bubbleCacheKey(message({ kind: "file", content: JSON.stringify({ subtype: "code", path: "/a", w: 100, h: 200 }) }), "md"));
  const todo = message({ kind: "todo", content: JSON.stringify({ todo_id: "t1" }) });
  assert.notEqual(bubbleCacheKey(todo, "md", { images: 1, hasDescription: false }), bubbleCacheKey(todo, "md", { images: 2, hasDescription: false }));
  assert.notEqual(bubbleCacheKey(todo, "md", { images: 1, hasDescription: false }), bubbleCacheKey(todo, "md", { images: 1, hasDescription: true }));
});

test("缓存命中不重量；像素宽/量具/世代变化后重新估算", () => {
  const m = message({ content: "a".repeat(30) });
  let calls = 0;
  const firstMeasure = (s: string) => { calls += 1; return s.length * 10; };
  const ctx = { messages: [m], isGroup: false, selfId: "me", fontSize: "md" as const, textColumns: 35, textPx: { width: 400, measure: firstMeasure } };
  const h1 = estimateMessageHeight(m, 0, ctx);
  assert.equal(estimateMessageHeight(m, 0, ctx), h1);
  assert.equal(calls, 1);
  const h2 = estimateMessageHeight(m, 0, { ...ctx, textPx: { width: 100, measure: firstMeasure } });
  assert.notEqual(h2, h1);
  assert.equal(calls, 2);
  const secondMeasure = (s: string) => { calls += 1; return s.length * 10; };
  estimateMessageHeight(m, 0, { ...ctx, textPx: { width: 100, measure: secondMeasure } });
  assert.equal(calls, 3, "换量具函数必须重新估算");
  advanceBubbleCacheGeneration();
  estimateMessageHeight(m, 0, { ...ctx, textPx: { width: 100, measure: secondMeasure } });
  assert.equal(calls, 4, "量具世代变化必须放弃旧高度");
});

test("50k 上限保持 FIFO 淘汰，不随消息数量无限增长", () => {
  assert.equal(BUBBLE_CACHE_MAX, 50_000);
  for (let i = 0; i <= BUBBLE_CACHE_MAX; i += 1) {
    estimateMessageHeight(message({ msg_id: `cap-${i}`, kind: "future-kind" as never }), undefined, {
      messages: [], isGroup: false, fontSize: "md",
    });
  }
  assert.equal(bubbleCacheEntryCount(), BUBBLE_CACHE_MAX);
});

test("纯表情估高：1~3 枚按 3em 放大且不挂气泡，4 枚/混排/引用/机器人回落原文本高度", async () => {
  const { textBubbleHeight } = await import("./previewMetrics.ts");
  const { fontPx } = await import("./chatStyle.ts");
  const one = textBubbleHeight("[微笑]", "md");
  const three = textBubbleHeight("[微笑][微笑][微笑]", "md");
  const four = textBubbleHeight("[微笑][微笑][微笑][微笑]", "md");
  const mixed = textBubbleHeight("[微笑]你好", "md");
  const quotedEmoji = textBubbleHeight("「引用 [微笑]」\n[微笑]", "md");
  const quotedText = textBubbleHeight("「引用 [微笑]」\n哈哈", "md");
  const wrappedEmoji = "[微笑]\n\n\n\n\n[微笑]";
  assert.equal(one, three, "1 枚和 3 枚都是同一档放大高度（单行）");
  assert.equal(one, fontPx("md") * 3, "放大且无气泡：整条高度就是 3em 表情本体（不含内边距/描边）");
  assert.ok(one > four, `放大表情本体应高于 4 枚行内文本：one=${one}, four=${four}`);
  assert.ok(one > mixed, `放大应高于混排文本：one=${one}, mixed=${mixed}`);
  assert.equal(quotedEmoji, quotedText, "带引用头文字算混排，不放大（与普通单行文本同高）");
  assert.equal(
    textBubbleHeight(wrappedEmoji, "md"),
    textBubbleHeight(wrappedEmoji, "md", undefined, undefined, false),
    "超过预览行数被截断的纯表情必须与渲染端一样回落到普通截断气泡高度",
  );

  const ctx = { messages: [], isGroup: true, selfId: "me", fontSize: "md" as const };
  const emojiM = message({ msg_id: "emoji-only-1", content: "[微笑]", conv_id: "c1", sender_id: "peer" });
  const botM = message({ msg_id: "bot-emoji-1", content: "[微笑]", conv_id: "bot:x", sender_id: "bot:x" });
  const emojiH = estimateMessageHeight(emojiM, undefined, ctx);
  const botH = estimateMessageHeight(botM, undefined, ctx);
  assert.ok(emojiH > botH, `机器人消息不参与放大估高：emoji=${emojiH}, bot=${botH}`);
  assert.ok(Math.abs((emojiH - botH) - (one - four)) <= 0.01, "放大与行内文本的估高差应正好等于气泡高度差");
});

test("bot 标记原地变化必须换缓存键（local_id 后来带上 bot: 标记时不能沿用旧的放大高度）", async () => {
  const { bubbleCacheKey } = await import("./messageHeight.ts");
  const m = message({ msg_id: "emoji-bot-cache", local_id: "plain", conv_id: "c1", sender_id: "me", content: "[微笑]" });
  const before = bubbleCacheKey(m, "md");
  const h = estimateMessageHeight(m, undefined, { messages: [], isGroup: false, fontSize: "md" });
  m.local_id = "bot:abc#evt";
  const after = bubbleCacheKey(m, "md");
  assert.notEqual(after, before, "同一对象仅 local_id 变为 bot 标记时，缓存键也必须变化");
  const hBot = estimateMessageHeight(m, undefined, { messages: [], isGroup: false, fontSize: "md" });
  assert.ok(hBot < h, `判成机器人后不再按大表情估高：before=${h}, after=${hBot}`);
});

test("估高对运行期缺 conv_id/sender_id 的夹具不抛错（bot 判定按普通消息回落）", async () => {
  const m = message({
    msg_id: "missing-identity-fields", local_id: null, content: "[微笑]",
    conv_id: undefined as unknown as string, sender_id: undefined as unknown as string,
  });
  assert.doesNotThrow(() => bubbleCacheKey(m, "md"));
  assert.doesNotThrow(() => estimateMessageHeight(m, undefined, { messages: [], isGroup: false, fontSize: "md" }));
});

test("生产缓存确实调用公共键与 trimOldest（删接线会红）", () => {
  const src = readFileSync(join(import.meta.dirname, "messageHeight.ts"), "utf8");
  assert.match(src, /const key = bubbleCacheKey\(m, fontSize, live, textColumns, textPx\);/);
  assert.match(src, /trimOldest\(bubbleCache, BUBBLE_CACHE_MAX\)/);
  const broken = src.replace("const key = bubbleCacheKey(m, fontSize, live, textColumns, textPx);", "const key = m.msg_id;");
  assert.doesNotMatch(broken, /const key = bubbleCacheKey\(m, fontSize, live, textColumns, textPx\);/, "反例没落进去 ⇒ 接线判据空转");
});
