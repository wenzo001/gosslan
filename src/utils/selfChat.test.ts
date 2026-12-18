import { test } from "node:test";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import assert from "node:assert/strict";
import { isSelfConversation, isSelfMessage, selfFriendOf } from "./selfChat.ts";
// `import type` 会被 Node 的类型剥离整句删掉 ⇒ 别名 "@/types" 不需要运行时解析。
import type { DeviceInfo } from "@/types";

const ME = "gosslan-aaa";

test("isSelfConversation：只有 id == 自己 才算自聊", () => {
  assert.ok(isSelfConversation({ id: ME }, ME));
  assert.equal(isSelfConversation({ id: "gosslan-bbb" }, ME), false);
  assert.equal(isSelfConversation({ id: "group:g1" }, ME), false);
  assert.equal(isSelfConversation(null, ME), false);
  assert.equal(isSelfConversation({ id: ME }, undefined), false, "device_id 还没拿到时不能误判");
});

test("isSelfMessage：收发双方相同（普通单聊里自己发的消息不会被误判）", () => {
  assert.ok(isSelfMessage({ sender_id: ME, receiver_id: ME }));
  assert.equal(isSelfMessage({ sender_id: ME, receiver_id: "gosslan-bbb" }), false, "自己发给好友 ≠ 自聊");
  assert.equal(isSelfMessage({ sender_id: "gosslan-bbb", receiver_id: ME }), false);
  assert.equal(isSelfMessage({ sender_id: "", receiver_id: "" }), false, "空 id 不算");
});

/**
 * 「我自己」那行/那份资料页的唯一构造点（从 `ConversationList` 收上来的）。
 * 钉的是两处最容易各写一遍各漏一遍的地方：没有 device_id 时**不给一条假的朋友**，
 * 以及 `online` 由调用方传（通讯录用 `app.present`，不是设备表里那个恒 true 的自身在线位）。
 */
test("selfFriendOf：设备信息 → 一条可按好友路径渲染的『自己』", () => {
  const device = (over: Partial<DeviceInfo> = {}): DeviceInfo => ({
    device_id: ME,
    nickname: "我",
    avatar: null,
    device_type: "desktop",
    tcp_port: 17777,
    online: true,
    x25519_pubkey: "x",
    ed25519_pubkey: "e",
    ...over,
  });

  assert.equal(selfFriendOf(null, true), null, "设备信息还没拿到 ⇒ 不给一行假的『自己』");
  assert.equal(selfFriendOf(undefined, true), null);
  assert.equal(selfFriendOf(device({ device_id: "" }), true), null, "没有 device_id 就不是自聊行");

  const me = selfFriendOf(device({ avatar: "data:image/svg+xml;base64,aaa" }), false);
  assert.ok(me);
  assert.equal(me!.device_id, ME, "id 必须就是那条伪会话的 id（四处判据靠它）");
  assert.equal(me!.nickname, "我");
  assert.equal(me!.device_type, "desktop");
  assert.equal(me!.avatar, "data:image/svg+xml;base64,aaa");
  assert.equal(me!.online, false, "在线状态由调用方给，不能抄设备表里那个恒 true 的自身在线位");
  assert.equal(selfFriendOf(device(), true)!.online, true);
});

/**
 * 2026-12-10 用户需求：自聊（给自己发）也要能发图片/文件。
 *
 * 这是**入口级**静态判据：组件没有被单测地基挂起来，而漏掉任何一处 gate 的表现都是
 * "粘贴/拖入/点附件没反应"——正是这次要修掉的东西。落库那一半由后端
 * `commands/files.rs::persist_self_file` 的形状判据守着（不许建传输/补发/广播）。
 */
/**
 * 2026-12-17 用户反馈：自聊删一条记录时提示「（对方仍可见）」——自聊没有"对方"；
 * 且自聊记录应当右键直接有「删除」入口（不必绕进多选）。
 */
test("自聊删除语义：文案不出现「对方」，右键/长按直接有删除入口", () => {
  const root = join(import.meta.dirname, "..");
  const read = (rel: string) => readFileSync(join(root, rel), "utf8");

  const menu = read("components/message/MessageContextMenu.vue");
  const item = read("components/MessageItem.vue");
  const win = read("components/ChatWindow.vue");
  const convList = read("components/ConversationList.vue");
  const convMenu = read("components/conversation/ConversationContextMenu.vue");
  const zh = read("i18n/locales/zh-cn.ts");
  const en = read("i18n/locales/en-us.ts");

  // 1) 自聊消息右键直接删除入口（桌面菜单 + 移动长按面板同源）
  assert.match(menu, /canDelete\?: boolean/);
  assert.match(menu, /v-if="canDelete"[\s\S]{0,200}@select="emit\('delete'\)"/);
  assert.match(item, /:can-delete="isSelfMsg"/);
  assert.match(item, /@delete="doDeleteSelf"/);
  const deleteFn = item.slice(item.indexOf("function doDeleteSelf()"), item.indexOf("function doDeleteSelf()") + 240);
  assert.match(deleteFn, /closeActionSheet\(\)/, "自聊删除入口必须收起长按面板");
  assert.match(deleteFn, /emit\("delete"\)/);
  assert.match(item, /v-if="isSelfMsg"[\s\S]{0,260}@click="doDeleteSelf"/, "移动端长按面板也必须给自聊删除入口");

  // 2) 上层二次确认 + 按自聊分支选文案（不能把单聊/群聊的「对方仍可见」套给自聊）
  assert.match(win, /@delete="askDeleteSingle\(item\.msg_id\)"/);
  assert.match(win, /pendingDeleteOne/);
  assert.match(win, /t\(isSelfChat\.value \? "multi\.deletedSelf" : "multi\.deleted", \{ n \}\)/);
  assert.match(win, /t\(isSelfChat \? 'multi\.deleteConfirmSelf' : 'multi\.deleteConfirm', \{ n: selectedCount \}\)/);
  assert.match(win, /t\('msg\.deleteConfirm'\)/);

  // 3) 左栏会话右键删除自聊记录：菜单提示与确认弹窗也不再提「对方」
  assert.match(convMenu, /selfChat \? t\("conv\.deleteSelf\.hint"\) : t\("conv\.delete\.hint"\)/);
  assert.match(convList, /pendingDeleteIsSelf[\s\S]{0,120}conv\.deleteSelf\.body/);
  assert.match(convList, /:self-chat="isSelfConversation\(\{ id: convMenu\.conv\.id \}, app\.device\?\.device_id\)"/);

  // 4) 中英文案：自聊键存在且不带「对方 / other side」
  for (const key of ["multi.deletedSelf", "multi.deleteConfirmSelf", "msg.delete", "msg.deleteConfirm", "conv.deleteSelf.hint", "conv.deleteSelf.body"]) {
    assert.ok(zh.includes(`"${key}"`), `zh-cn 缺 ${key}`);
    assert.ok(en.includes(`"${key}"`), `en-us 缺 ${key}`);
  }
  const zhSelfToast = /"multi\.deletedSelf":\s*"([^"]*)"/.exec(zh)?.[1] ?? "";
  assert.ok(zhSelfToast && !/对方/.test(zhSelfToast), `自聊删除提示不能出现「对方」：${zhSelfToast}`);
  assert.match(zh, /"multi\.deleted": "已删除 \{n\} 条（对方仍可见）"/, "单聊/群聊的非自聊文案保持原样");

  // 反例自证：把自聊 toast 改回无条件 multi.deleted 必须被上面第 2 条锚点抓到
  const broken = win.replace(/t\(isSelfChat\.value \? "multi\.deletedSelf" : "multi\.deleted", \{ n \}\)/g, 't("multi.deleted", { n })');
  assert.notEqual(broken, win, "反例锚点没命中：自聊 toast 选择写法变了");
  assert.ok(!/t\(isSelfChat\.value \? "multi\.deletedSelf" : "multi\.deleted", \{ n \}\)/.test(broken));
});

test("自聊资料页保留「发消息」入口：自己也要能跟自己聊", () => {
  const root = join(import.meta.dirname, "..");
  const profile = readFileSync(join(root, "components", "FriendProfile.vue"), "utf8");
  assert.match(
    profile,
    /<PrimaryBtn\s+v-if="isFriend \|\| isSelf"[\s\S]{0,220}@click="emit\('send-message', friend\.device_id\)"/,
    "自聊资料页必须有「发消息」主按钮（isSelf 时 resolveProfileTarget 的 isFriend 为 false）",
  );
  // 反例自证：退回只认 isFriend 必须被同一条判据抓到（用户 2026-12-18 截图：自己资料页没有发起聊天）。
  const broken = profile.replace('v-if="isFriend || isSelf"', 'v-if="isFriend"');
  assert.notEqual(broken, profile, "反例锚点没命中：发消息按钮条件变了");
  assert.ok(
    !/<PrimaryBtn\s+v-if="isFriend \|\| isSelf"[\s\S]{0,220}@click="emit\('send-message', friend\.device_id\)"/.test(broken),
    "退回只认 isFriend 后判据仍绿 ⇒ 锚点空转",
  );
});

test("自聊不显示共享目录入口：没有对端，不存在看自己共享文件夹这回事", () => {
  const root = join(import.meta.dirname, "..");
  const header = readFileSync(join(root, "components", "chat", "ChatHeader.vue"), "utf8");
  const win = readFileSync(join(root, "components", "ChatWindow.vue"), "utf8");
  assert.match(header, /isSelf\?: boolean/, "ChatHeader 必须接收自聊标记");
  assert.match(
    header,
    /v-if="!isGroup && !isBot && !isSelf"/,
    "共享目录入口必须对群聊/机器人/自聊都隐藏",
  );
  assert.match(win, /:is-self="isSelfChat"/, "ChatWindow 必须把自聊判据传给 ChatHeader");
  // 反例自证：去掉 !isSelf 后判据必须红
  const broken = header.replace('v-if="!isGroup && !isBot && !isSelf"', 'v-if="!isGroup && !isBot"');
  assert.notEqual(broken, header, "反例锚点没命中：共享目录条件变了");
  assert.ok(!/v-if="!isGroup && !isBot && !isSelf"/.test(broken), "去掉自聊判断后判据仍绿 ⇒ 锚点空转");
});

test("自聊允许发图片/文件：输入框、粘贴、附件、拖入都不许再按 selfChat 拦", () => {
  const root = join(import.meta.dirname, "..");
  const composer = readFileSync(join(root, "components", "chat", "MessageComposer.vue"), "utf8");
  assert.ok(!composer.includes("selfChatTextOnly"), "输入框不许再把自聊图片/文件拦成提示");
  assert.ok(!/v-if="!isSelfChat"/.test(composer), "附件按钮不许对自聊隐藏");

  const chat = readFileSync(join(root, "components", "ChatWindow.vue"), "utf8");
  assert.ok(
    chat.includes("if (!convId || (!isPeerFriend.value && !isSelfChat.value)) return;"),
    "粘贴图片入口必须放行自聊",
  );
  assert.ok(
    chat.includes("if (!isGroup.value && !isPeerFriend.value && !isSelfChat.value) return;"),
    "附件按钮入口必须放行自聊",
  );
  assert.ok(
    chat.includes("(isGroup.value || isPeerFriend.value || isSelfChat.value) && !app.boardDropActive"),
    "拖入入口必须放行自聊",
  );
});

