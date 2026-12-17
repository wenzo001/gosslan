import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const root = join(import.meta.dirname, "..", "..");

test("添加好友页：已是好友那一行变成「发起聊天」并接到父层开聊", () => {
  const modal = readFileSync(join(root, "src/components/AddFriendModal.vue"), "utf8");
  assert.match(
    modal,
    /\(e: "chat", peerId: string\): void/,
    "AddFriendModal 必须声明 chat 事件",
  );
  assert.match(
    modal,
    /@click="emit\('chat', p\.device_id\)"/,
    "已是好友那一行必须发 chat(peerId)，不能只显示静态「已加好友」",
  );
  assert.match(modal, /t\("conv\.startChat"\)/, "按钮文案必须是「发起聊天」");

  const layout = readFileSync(join(root, "src/layouts/ResponsiveLayout.vue"), "utf8");
  assert.match(layout, /@chat="openChatFromFriend"/, "父层必须接住 chat 事件");
  assert.match(
    layout,
    /function openChatFromFriend\(peerId: string\)/,
    "父层必须有关掉弹窗并开聊的入口",
  );
  assert.match(layout, /app\.setMobileView\("chat"\)/, "移动端必须切到聊天视图");
  assert.match(
    layout,
    /pushRoute\(router, \{ name: "conversation", params: \{ convId: peerId \} \}\)/,
    "必须把 URL 落到该会话",
  );
  assert.match(layout, /chat\.openConversation\(peerId\)/, "必须真的打开该 peer 的会话");
});

test("发起聊天：必须先落路由再写 activeConv（否则 watcher 并发取消导航，弹窗提前关被回退）", () => {
  const layout = readFileSync(join(root, "src/layouts/ResponsiveLayout.vue"), "utf8");
  const at = layout.indexOf("async function openChatFromFriend");
  assert.ok(at > 0, "openChatFromFriend 不见了");
  const end = layout.indexOf("\n}", at);
  const body = layout.slice(at, end);
  const ordered = (src: string) => {
    const push = src.indexOf('await pushRoute(router, { name: "conversation", params: { convId: peerId } })');
    const open = src.indexOf("chat.openConversation(peerId)");
    return push >= 0 && open > push;
  };
  assert.ok(ordered(body), "必须先 await pushRoute，再 chat.openConversation(peerId)");
  // 反例自证：旧的「先 openConversation 再 pushRoute」形状必须判红
  assert.equal(
    ordered('const opening = chat.openConversation(peerId);\nawait pushRoute(router, { name: "conversation", params: { convId: peerId } });'),
    false,
    "顺序调换后判据仍成立 ⇒ 在空转",
  );
});

test("加好友发送失败必须退回可重试态（不能停在「完成」冷却里）", () => {
  const modal = readFileSync(join(root, "src/components/AddFriendModal.vue"), "utf8");
  const at = modal.indexOf("async function add(peerId: string)");
  assert.ok(at > 0, "add() 不见了");
  const end = modal.indexOf("\n}", at);
  const body = modal.slice(at, end);
  const catchAt = body.indexOf("catch (e)");
  assert.ok(catchAt > 0, "add() 没有失败分支");
  const fail = body.slice(catchAt);
  assert.match(fail, /delete next\[peerId\]/, "失败必须清掉该 peer 的冷却标记");
  assert.match(fail, /clearTimeout/, "失败必须清掉冷却定时器");
  assert.match(fail, /toastError/, "失败必须让用户看得见");
  assert.match(
    fail,
    /cooldownTimers\.get\(peerId\) === timer/,
    "只清本次尝试的冷却：慢请求迟到的失败不能清掉用户新一轮尝试的「完成」态",
  );
  // 反例自证：把冷却清理删掉，判据必须不成立
  const gutted = fail.replace(/const next = \{ \.\.\.cooldown\.value \};[\s\S]*?cooldown\.value = next;/, "");
  assert.notEqual(gutted, fail, "锚点漂了");
  assert.ok(!/delete next\[peerId\]/.test(gutted), "删掉冷却清理后判据还绿 ⇒ 在空转");
});
