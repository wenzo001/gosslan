import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { LARGE_EMOJI_MAX, isLargeEmojiMessage, pureEmojiTokens } from "./emojiOnly.ts";
import { EMOJI_META } from "../data/emojis.ts";

const emoji = (i: number) => `[${EMOJI_META[i].name}]`;

test("纯表情判定：1~3 枚且无文字才放大", () => {
  assert.equal(LARGE_EMOJI_MAX, 3);
  assert.deepEqual(pureEmojiTokens(emoji(0)), [emoji(0)]);
  assert.deepEqual(pureEmojiTokens(`${emoji(0)} ${emoji(1)}\n${emoji(2)}`), [emoji(0), emoji(1), emoji(2)]);
  assert.deepEqual(pureEmojiTokens(`  ${emoji(0)}  `), [emoji(0)]);
  assert.equal(isLargeEmojiMessage(`${emoji(0)}${emoji(1)}${emoji(2)}`), true);
});

test("超过 3 枚 / 混文字 / 未知方括号 / 空内容：全部保持原文本渲染", () => {
  const four = `${emoji(0)}${emoji(1)}${emoji(2)}${emoji(3)}`;
  assert.equal(pureEmojiTokens(four), null);
  assert.equal(isLargeEmojiMessage(four), false);
  assert.equal(pureEmojiTokens(`${emoji(0)}你好`), null);
  assert.equal(pureEmojiTokens(`你好${emoji(0)}`), null);
  assert.equal(pureEmojiTokens(`${emoji(0)},`), null);
  assert.equal(pureEmojiTokens(`${emoji(0)}[图片]`), null);
  assert.equal(pureEmojiTokens("[不存在的表情]"), null);
  assert.equal(pureEmojiTokens("plain text"), null);
  assert.equal(pureEmojiTokens(""), null);
  assert.equal(pureEmojiTokens("   "), null);
  assert.equal(pureEmojiTokens(null), null);
  // 引用头是文字 ⇒ 不算纯表情（即使正文只有一枚表情）
  assert.equal(pureEmojiTokens(`「引用 ${emoji(0)}」\n${emoji(0)}`), null);
});

test("接线：MessageTextBubble 走放大分支，样式与高度估算共用同一口径", () => {
  const root = join(import.meta.dirname, "..");
  const bubble = readFileSync(join(root, "components", "message", "MessageTextBubble.vue"), "utf8");
  const css = readFileSync(join(root, "style.css"), "utf8");
  const metrics = readFileSync(join(root, "utils", "previewMetrics.ts"), "utf8");

  assert.match(bubble, /pureEmojiTokens\(props\.content\)/, "气泡必须用同一份纯表情判定");
  assert.match(bubble, /props\.isBot \|\| props\.clamped \|\| parsed\.value\.quote/, "机器人/截断/引用不参与放大");
  assert.match(bubble, /data-large-emoji=""/, "放大分支要有可测锚点");
  assert.match(bubble, /emoji-img emoji-img--large/, "放大分支必须挂放大类");
  assert.match(
    bubble,
    /const bareEmojiStyle: CSSProperties = \{[\s\S]*?background: "transparent"[\s\S]*?border: "0 none"[\s\S]*?borderRadius: "0"[\s\S]*?padding: "0"/,
    "纯表情不挂气泡：透明底/无描边/无圆角/无内边距",
  );
  assert.match(bubble, /v-if="!largeEmoji">\s*<BubbleTail v-if="tail"/, "放大表情不画气泡尖角（同时保留群聊 tail 开关守卫的锚点）");
  assert.match(bubble, /:class="mine \? 'justify-end' : 'justify-start'"/, "大表情自身按 mine 对齐（回应条更宽时不跑偏）");
  const item = readFileSync(join(root, "components", "MessageItem.vue"), "utf8");
  assert.match(item, /data-bare-emoji="isLargeEmojiText \? '1' : undefined"/, "裸表情外壳要有可测锚点");
  assert.match(
    item,
    /isLargeEmojiText\s*\?\s*'pb-0 pt-1'\s*:\s*\['px-3',/,
    "裸表情的回应条：无横向内边距、底部不留空、顶部只留 4px",
  );
  assert.match(item, /isLargeEmojiMessage\(displayContent\.value\)/, "MessageItem 也必须知道纯表情消息");
  assert.match(item, /isGroup \|\| isTip\.value \|\| isLargeEmojiText\.value\) return null/, "纯表情不挂尾巴/皮肤");
  assert.match(item, /if \(isLargeEmojiText\.value\) return false;/, "纯表情无底栏描边");
  assert.match(item, /isSticker\.value \|\| isLargeEmojiText\.value\) return "transparent"/, "纯表情回应底栏无色面");
  assert.match(
    css,
    /\.emoji-img--large\s*\{[\s\S]*?width:\s*3em;[\s\S]*?height:\s*3em;[\s\S]*?transform:\s*none;/,
    "放大样式：3em 布局盒、不走 transform（与估高成对）",
  );
  assert.match(
    metrics,
    /const needsClamp = textNeedsClamp\(content, fontSize, measured\);[\s\S]*?allowLargeEmoji && !header && !needsClamp && isLargeEmojiMessage\(content\)/,
    "高度估算必须认同一判定，并在截断态跳过放大分支（与渲染端 clamped 守卫同步）",
  );
  assert.match(metrics, /return fontPx\(fontSize\) \* LARGE_EMOJI_SIZE_EM;/, "无气泡：估高直接就是 3em 表情本体");

  // 反例自证：模板摘掉放大分支标记后，接线判据必须红。
  const broken = bubble.replace('data-large-emoji=""', "");
  assert.notEqual(broken, bubble, "反例锚点没命中：放大分支标记变了");
  assert.ok(!/data-large-emoji=""/.test(broken), "摘掉锚点后判据仍绿 ⇒ 锚点空转");
});
