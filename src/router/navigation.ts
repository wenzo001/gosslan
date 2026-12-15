/**
 * R2：导航意图收口。
 *
 * 统一处理 router.push/replace 的 Promise、导航失败（重复导航/被守卫取消）记录与
 * “先 await 路由落历史、再关浮层”的时序；跨层调用优先走这里的具名函数。
 */
import {
  isNavigationFailure,
  type RouteLocationRaw,
  type Router,
} from "vue-router";

export interface NavResult {
  ok: boolean;
  failure?: unknown;
}

function reportFailure(tag: string, failure: unknown): NavResult {
  if (isNavigationFailure(failure)) {
    console.warn(`[nav] ${tag} navigation failure`, failure.type, failure.message);
  } else if (failure) {
    console.warn(`[nav] ${tag} navigation error`, failure);
  }
  return { ok: false, failure };
}

export async function pushRoute(
  router: Router,
  to: RouteLocationRaw,
  tag = "push",
): Promise<NavResult> {
  try {
    const failure = await router.push(to);
    if (isNavigationFailure(failure)) return reportFailure(tag, failure);
    return { ok: true };
  } catch (e) {
    return reportFailure(tag, e);
  }
}

export async function replaceRoute(
  router: Router,
  to: RouteLocationRaw,
  tag = "replace",
): Promise<NavResult> {
  try {
    const failure = await router.replace(to);
    if (isNavigationFailure(failure)) return reportFailure(tag, failure);
    return { ok: true };
  } catch (e) {
    return reportFailure(tag, e);
  }
}

export async function openConversation(
  router: Router,
  convId: string,
  msgId?: string,
  opts: { replace?: boolean; tag?: string } = {},
): Promise<NavResult> {
  const to: RouteLocationRaw = {
    name: "conversation",
    params: { convId },
    ...(msgId ? { query: { msgId } } : {}),
  };
  return opts.replace
    ? replaceRoute(router, to, opts.tag ?? "openConversation")
    : pushRoute(router, to, opts.tag ?? "openConversation");
}

export async function openProfile(
  router: Router,
  opts: { mobile: boolean; friendId?: string; tag?: string },
): Promise<NavResult> {
  const tag = opts.tag ?? "openProfile";
  if (opts.friendId) {
    return pushRoute(router, { name: "friend", params: { friendId: opts.friendId } }, tag);
  }
  return pushRoute(router, { name: opts.mobile ? "profile" : "settings" }, tag);
}

export async function replaceSearchQuery(
  router: Router,
  query: Record<string, unknown>,
  tag = "replaceSearchQuery",
): Promise<NavResult> {
  const clean: Record<string, string> = {};
  for (const [k, v] of Object.entries(query)) {
    if (typeof v === "string" && v !== "") clean[k] = v;
    else if (Array.isArray(v)) {
      const first = v.find((x): x is string => typeof x === "string" && x !== "");
      if (first) clean[k] = first;
    }
  }
  return replaceRoute(router, { name: "search", query: clean }, tag);
}

/**
 * R4/R7 边界：有历史条目才 back（否则深链进来会退出应用）；没有就走 fallback。
 * 返回 true 表示发生了返回动作，false 表示走了 fallback 导航。
 */
export async function goBackOr(
  router: Router,
  fallback: RouteLocationRaw,
  tag = "goBackOr",
): Promise<NavResult & { backed: boolean }> {
  const state =
    typeof window !== "undefined"
      ? (window.history.state as { back?: string | null } | null)
      : null;
  if (state && state.back) {
    router.back();
    return { ok: true, backed: true };
  }
  const res = await replaceRoute(router, fallback, tag);
  return { ...res, backed: false };
}

/** R1：移动端面板状态仅由 route.meta.pane + overlay 派生（布局 watcher 写回 store）。 */
export function resolveMobileRouteState(
  route: { meta?: { pane?: unknown; overlay?: unknown } },
  lastPane: "list" | "chat",
): "list" | "chat" {
  if (route.meta?.overlay) return lastPane;
  return route.meta?.pane === "detail" ? "chat" : "list";
}

/** R4：导航方向（深→浅 = back，同深度/变浅 = forward；同路由参数变化深度相等 ⇒ forward）。 */
export function resolveNavigationDirection(
  fromMeta: { depth?: unknown } | undefined,
  toMeta: { depth?: unknown } | undefined,
): "forward" | "back" {
  const toDepth = Number(toMeta?.depth ?? 0);
  const fromDepth = Number(fromMeta?.depth ?? 0);
  return toDepth < fromDepth ? "back" : "forward";
}
