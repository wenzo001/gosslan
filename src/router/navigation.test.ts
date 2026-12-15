import assert from "node:assert/strict";
import test from "node:test";
import { createMemoryHistory, createRouter } from "vue-router";
import { MAIN_ROUTES } from "./mainRoutes.ts";
import {
  goBackOr,
  openConversation,
  openProfile,
  pushRoute,
  replaceSearchQuery,
  replaceRoute,
  resolveMobileRouteState,
  resolveNavigationDirection,
} from "./navigation.ts";

function makeRouter() {
  return createRouter({ history: createMemoryHistory(), routes: MAIN_ROUTES });
}

test("R2 openConversation：push 到会话路由并保留可选 msgId query", async () => {
  const router = makeRouter();
  await router.push("/chats");
  const r = await openConversation(router, "peer-1", "m-9");
  assert.equal(r.ok, true);
  assert.equal(router.currentRoute.value.name, "conversation");
  assert.equal(router.currentRoute.value.params.convId, "peer-1");
  assert.equal(router.currentRoute.value.query.msgId, "m-9");
  const r2 = await openConversation(router, "peer-2", undefined, { replace: true });
  assert.equal(r2.ok, true);
  assert.equal(router.currentRoute.value.params.convId, "peer-2");
});

test("R2/R4 导航失败（重复 push 同路由）被捕获为 ok=false，不抛错", async () => {
  const router = makeRouter();
  await router.push("/chats");
  const dup = await pushRoute(router, { name: "chats" });
  assert.equal(dup.ok, false);
  assert.equal(router.currentRoute.value.name, "chats");
  const rep = await replaceRoute(router, { name: "contacts" });
  assert.equal(rep.ok, true);
  assert.equal(router.currentRoute.value.name, "contacts");
});

test("R2 openProfile / replaceSearchQuery", async () => {
  const router = makeRouter();
  await openProfile(router, { mobile: true });
  assert.equal(router.currentRoute.value.name, "profile");
  await openProfile(router, { mobile: false });
  assert.equal(router.currentRoute.value.name, "settings");
  await openProfile(router, { mobile: true, friendId: "p-1" });
  assert.equal(router.currentRoute.value.name, "friend");
  assert.equal(router.currentRoute.value.params.friendId, "p-1");
  const r = await replaceSearchQuery(router, { q: "任务", empty: "" });
  assert.equal(r.ok, true);
  assert.equal(router.currentRoute.value.name, "search");
  assert.equal(router.currentRoute.value.query.q, "任务");
  assert.equal(router.currentRoute.value.query.empty, undefined);
});

test("R2 goBackOr：无历史 back 标记时 replace 到 fallback；有标记时调用 back", async () => {
  const router = makeRouter();
  await router.push("/contacts");
  const r = await goBackOr(router, { name: "chats" });
  assert.equal(r.ok, true);
  assert.equal(r.backed, false);
  assert.equal(router.currentRoute.value.name, "chats");

  const originalWindow = globalThis.window;
  const backCalls: number[] = [];
  (router as unknown as { back: () => void }).back = () => {
    backCalls.push(1);
  };
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    value: { history: { state: { back: "/chats" } } },
  });
  try {
    const r2 = await goBackOr(router, { name: "contacts" });
    assert.equal(r2.backed, true);
    assert.equal(backCalls.length, 1);
    assert.equal(router.currentRoute.value.name, "chats", "back 时不改 fallback 路由");
  } finally {
    Object.defineProperty(globalThis, "window", { configurable: true, value: originalWindow });
  }
});

test("R1 resolveMobileRouteState：pane/overlay 派生移动面板", () => {
  assert.equal(resolveMobileRouteState({ meta: { pane: "list" } }, "chat"), "list");
  assert.equal(resolveMobileRouteState({ meta: { pane: "detail" } }, "list"), "chat");
  assert.equal(resolveMobileRouteState({ meta: { pane: "detail", overlay: true } }, "list"), "list");
  assert.equal(resolveMobileRouteState({ meta: { pane: "list", overlay: true } }, "chat"), "chat");
});

test("R4 导航方向：深→浅 back，同深度/同路由参数变化 forward", () => {
  const router = makeRouter();
  const cases: Array<[Record<string, unknown>, Record<string, unknown>, "back" | "forward"]> = [
    [{ depth: 2 }, { depth: 1 }, "back"],
    [{ depth: 1 }, { depth: 1 }, "forward"],
    [{ depth: 0 }, { depth: 1 }, "forward"],
    [{ depth: 0 }, { depth: 0 }, "forward"],
  ];
  for (const [from, to, want] of cases) {
    assert.equal(resolveNavigationDirection(from, to), want);
  }
  // 路由表本身：conversation → chats 是回退方向
  const conv = router.resolve("/chats/peer-1");
  const chats = router.resolve("/chats");
  assert.equal(resolveNavigationDirection(conv.meta, chats.meta), "back");
  assert.equal(conv.meta.pane, "detail");
  assert.equal(chats.meta.pane, "list");
});
