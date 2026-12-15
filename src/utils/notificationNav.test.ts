import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  OPEN_CONVERSATION,
  OPEN_TASK,
  emitOpenConversation,
  emitOpenTask,
  onOpenConversation,
  onOpenTask,
  takePendingOpenTask,
} from "./appActions.ts";

/**
 * 通知点击的落点（用户 2026-12-01，Windows 实测）：
 * 「我在群里 → 别人给我发消息 → 窗口关着 → 点系统通知 → 先跳到他的窗口，然后又跳回群里」。
 *
 * 根因是**只改了会话、没改路由**：`handleNotificationClick` 在 store 里，够不到路由；而布局
 * 那条 `activeConv → 路由` 的 watcher 有深链保护（已在别的会话 URL 上就不切），于是 URL 停在
 * 旧会话，之后任何一次数据刷新都会让 `路由 → 会话` 的 watcher 按旧 URL 把会话拉回去。
 *
 * 这一份钉的是"通知点击必须显式导航"这条接线；真实落点由 `--only=notifnav` 段量
 * （撤掉 emit 那行，那两条判据会红 —— 已实测）。
 */

const read = (rel: string) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), "utf8");
const notifSrc = read("../stores/chat/notifications.ts");
const layoutSrc = read("../layouts/ResponsiveLayout.vue");

test("带载荷的导航总线：emit / on 成对，且载荷含 convId + msgId", () => {
  const seen: unknown[] = [];
  const off = onOpenConversation((p) => seen.push(p));
  emitOpenConversation("bob", "m1");
  off();
  emitOpenConversation("carol", ""); // 解绑之后不该再收到
  assert.deepEqual(seen, [{ convId: "bob", msgId: "m1" }], "订阅必须收到一次载荷，解绑后为零");
  assert.equal(OPEN_CONVERSATION, "open-conversation");
});

test("任务通知点击：独立的 open-task 载荷总线（convId + todoId）", () => {
  const seen: unknown[] = [];
  const off = onOpenTask((p) => seen.push(p));
  emitOpenTask({ convId: "group:g1", todoId: "todo-1" });
  off();
  emitOpenTask({ convId: "group:g1", todoId: "todo-2" });
  assert.deepEqual(seen, [{ convId: "group:g1", todoId: "todo-1" }]);
  assert.equal(OPEN_TASK, "gosslan:open-task");
});

test("待打开任务目标会保留到消费：ChatWindow 未挂载/切会话途中 emit 不丢", () => {
  emitOpenTask({ convId: "group:g9", todoId: "todo-9" });
  assert.equal(takePendingOpenTask("group:other"), null, "会话不匹配时不能把目标吃掉");
  assert.deepEqual(takePendingOpenTask("group:g9"), { convId: "group:g9", todoId: "todo-9" });
  assert.equal(takePendingOpenTask("group:g9"), null, "消费一次即清空");
});

test("通知点击：openConversation 之后必须 emit 显式导航", () => {
  const at = notifSrc.indexOf("async function handleNotificationClick");
  const body = notifSrc.slice(at, at + 1600);
  const open = body.indexOf("openConversation(convId)");
  const emit = body.indexOf("emitOpenConversation(convId");
  assert.ok(open > 0, "handleNotificationClick 里找不到 openConversation（锚点漂了）");
  assert.ok(emit > open, "必须在 openConversation 之后 emit 导航意图（顺序反了会在旧会话上先推一次）");
});

test("通知点击：导航意图不能等消息加载完（否则旧 URL 会把会话拉回去）", () => {
  const at = notifSrc.indexOf("async function handleNotificationClick");
  const body = notifSrc.slice(at, at + 1600);
  const open = body.indexOf("openConversation(convId)");
  const emit = body.indexOf("emitOpenConversation(convId");
  assert.ok(open > 0 && emit > open, "锚点漂了");
  // ⚠️ 2026-12-02：`openConversation` 第一行就同步写了 `activeConv`，消息加载却要几百毫秒。
  // 那段「会话已切、URL 还停在旧会话」的窗口里，任何一次数据刷新都会让布局那条
  // 「路由 → 会话」的 watcher 按旧 URL 把会话拉回去 ⇒ 列表选中项复跳（用户实报）。
  // 所以 emit（= 让 URL 跟上）必须**紧跟**在切会话之后，中间不能夹 await。
  const between = body.slice(open, emit);
  assert.ok(
    !/\bawait\b/.test(between),
    "openConversation 与 emit 之间夹了 await ⇒ 「会话已切、URL 未跟上」的窗口被放大（选中项复跳）",
  );
});

test("布局层订阅这个意图并 push 到该会话（已在该会话则不重复 push）", () => {
  assert.match(
    layoutSrc,
    /function onNavigateToConversation\(payload: \{ convId: string \}\)/,
    "布局必须有 onNavigateToConversation",
  );
  const at = layoutSrc.indexOf("function onNavigateToConversation");
  const body = layoutSrc.slice(at, at + 700);
  assert.match(body, /pushRoute\(router, \{ name: "conversation", params: \{ convId: payload\.convId \} \}\)/, "必须 push 到目标会话");
  assert.match(body, /route\.params\.convId/, "同一条会话上要早退（避免重复 push 触发导航错误）");
  assert.match(layoutSrc, /onOpenConversation\(onNavigateToConversation\)/, "订阅必须登记到 appActionScope（卸载要解绑）");
});

test("反例自证：撤掉 emit，上面第二条必须红", () => {
  const mutated = notifSrc.replace("emitOpenConversation(convId, msgId ?? \"\");", "");
  assert.notEqual(mutated, notifSrc, "反例自证：emit 那行没被替换到，锚点已漂");
  const at = mutated.indexOf("async function handleNotificationClick");
  const body = mutated.slice(at, at + 1600);
  assert.ok(!body.includes("emitOpenConversation(convId"), "撤掉后判据竟然还绿 ⇒ 这条判据在空转");
});
