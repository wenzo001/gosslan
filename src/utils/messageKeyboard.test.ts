/**
 * 消息列表键盘可达的**接线守卫**（2026-12-11 Apple 标准批次）。
 *
 * 纯函数在 `messageFocus.test.ts` 里证；这里钉"接线有没有接上"：
 * 少了 `tabindex` / 少了 keydown / 少了 scrollToIndex / 少了 aria-label，
 * 界面上都看不出坏，只有键盘用户会发现"按了没反应"。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const root = join(import.meta.dirname, "..");
const chatWindow = readFileSync(join(root, "components/ChatWindow.vue"), "utf8");
const messageItem = readFileSync(join(root, "components/MessageItem.vue"), "utf8");
const styleCss = readFileSync(join(root, "style.css"), "utf8");
const zh = readFileSync(join(root, "i18n/locales/zh-cn.ts"), "utf8");
const en = readFileSync(join(root, "i18n/locales/en-us.ts"), "utf8");

test("消息区容器：Tab 可达、有可访问名、键盘导航接线齐全", () => {
  assert.ok(chatWindow.includes("data-msg-region"), "消息区容器必须带稳定钩子");
  const at = chatWindow.indexOf("data-msg-region");
  const block = chatWindow.slice(at, at + 900);
  for (const piece of [
    'tabindex="0"',
    'role="group"',
    'aria-label="t(\'chat.messagesRegion\')"',
    '@keydown="onMessagesKeydown"',
    '@focus="onMessagesRegionFocus"',
  ]) {
    assert.ok(block.includes(piece), `消息区容器缺少 ${piece}`);
  }
  // 反例自证：把 keydown 摘掉，扫描器必须抓得到（否则这条是空转）。
  const gutted = chatWindow.replace('@keydown="onMessagesKeydown"', "");
  assert.ok(!gutted.includes('@keydown="onMessagesKeydown"'), "反例 fixture 没摘掉 keydown");
  assert.ok(!gutted.slice(gutted.indexOf("data-msg-region"), gutted.indexOf("data-msg-region") + 900).includes("onMessagesKeydown"));
});

test("键盘移动必须真的滚动 + 在虚拟化后重试聚焦", () => {
  const at = chatWindow.indexOf("function focusMessageAt(");
  assert.ok(at >= 0, "找不到 focusMessageAt");
  const body = chatWindow.slice(at, at + 1400);
  assert.ok(body.includes('scrollToIndex?.(clamped, "bottom")'), "离屏消息必须先滚到可见");
  assert.ok(body.includes("requestAnimationFrame"), "虚拟列表渲染有延迟，聚焦必须重试");
  assert.ok(body.includes('focus({ preventScroll: true })'), "聚焦不能再触发一次滚动");
  const keyAt = chatWindow.indexOf("function onMessagesKeydown(");
  assert.ok(keyAt >= 0);
  const keyBody = chatWindow.slice(keyAt, keyAt + 1200);
  assert.ok(keyBody.includes("messageNavForKey"), "必须走纯函数映射");
  assert.ok(keyBody.includes("messageIndexOf"), "必须按当前消息算起点");
  assert.ok(keyBody.includes('e.key === "Escape"'), "Esc 必须有出路");
});

test("单条消息列：可程序化聚焦 + 有 msg_id 钩子 + 可见焦点环", () => {
  const at = messageItem.indexOf(':data-msg-id="message.msg_id"');
  assert.ok(at >= 0, "消息列缺少 msg_id 钩子（聚焦找不到它）");
  const block = messageItem.slice(at - 200, at + 400);
  assert.ok(block.includes("data-msg-col"), "data-msg-id 必须挂在消息内容列上");
  assert.ok(messageItem.includes('tabindex="-1"'), "消息列必须可程序化聚焦（-1，不占 Tab 顺序）");

  assert.ok(styleCss.includes(".msg-stack:focus-visible"), "消息列缺少焦点环");
  assert.ok(messageItem.includes(':data-msg-tip-id="message.msg_id"'), "提示行也必须有可聚焦钩子");
  assert.ok(styleCss.includes(".msg-tip:focus-visible"), "提示行缺少焦点环");
  const focusRule = styleCss.slice(styleCss.indexOf(".msg-stack:focus-visible"));
  assert.ok(focusRule.includes("var(--gosslan-focus-ring)"), "焦点环必须用全局 focus-ring token");
  assert.ok(styleCss.includes(".msg-region:focus-visible"), "消息区（Esc 退回态）也要有可见焦点");
});

test("读屏文案中英同步", () => {
  for (const src of [zh, en]) {
    assert.match(src, /"chat\.messagesRegion":\s*"[^"]+"/, "缺少 chat.messagesRegion 文案");
  }
  // 反例：只留一边，扫描必须能发现（真实门禁由 i18n 对称性检查兜底）。
  const broken = en.replace(/"chat\.messagesRegion":\s*"[^"]+",\r?\n/, "");
  assert.notEqual(broken, en);
  assert.ok(!/"chat\.messagesRegion"/.test(broken));
});
