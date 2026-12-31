// 压测前断言：虚拟化是否真的生效（渲染行数 << 总数、clientHeight 明显小于 scrollHeight）。
// 用法：node perf/probe.mjs 9223
import { pathToFileURL } from "node:url";

const CDP_PORT = process.argv[2] ?? "9223";
const CDP = `http://127.0.0.1:${CDP_PORT}`;
const EVAL_TIMEOUT_MS = Number(process.env.PROBE_EVAL_TIMEOUT_MS ?? 30_000);
const READY_TIMEOUT_MS = Number(process.env.PROBE_READY_TIMEOUT_MS ?? 20_000);
const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** 只认精确的夹具路径；includes 会把 /perf/vlist.html.copy 也选进来。重名目标必须失败关闭。 */
export function selectProbePage(targets, fixture = "vlist.html") {
  const matches = targets.filter((target) => {
    if (target?.type !== "page" || typeof target.url !== "string") return false;
    try {
      const url = new URL(target.url);
      return (url.protocol === "http:" || url.protocol === "https:") && url.pathname === `/perf/${fixture}`;
    } catch {
      return false;
    }
  });
  if (matches.length > 1) throw new Error(`${fixture} 目标页不唯一（${matches.length} 个），拒绝采样`);
  return matches[0] ?? null;
}

/** 有界等待：到期必须抛错，调用方不得带着未就绪的量具继续采数据。 */
export async function waitForProbe(ready, { timeoutMs = READY_TIMEOUT_MS, label = "量具就绪" } = {}) {
  const deadline = Date.now() + Math.max(0, timeoutMs);
  while (true) {
    const value = await ready();
    if (value) return value;
    const left = deadline - Date.now();
    if (left <= 0) throw new Error(`${label}等待超时（${timeoutMs}ms），拒绝采样`);
    await delay(Math.min(500, left));
  }
}

/** 自检失败不是业务红：它证明量具没连上，后面的所有读数都作废。 */
export function assertProbeSelfcheck(selfcheck) {
  const ok = !!selfcheck && selfcheck.scrollerReal === true && selfcheck.virtualizationOK === true;
  if (!ok) throw new Error(`量具自检失败：${JSON.stringify(selfcheck)}，拒绝采样`);
  return selfcheck;
}

export const PROBE_SELFCHECK_EXPRESSION = `(() => {
  // VirtualList 现在由 OverlayScroll 承载；真正的滚动视口是 .n-scrollbar-container。
  // 旧的 .overflow-y-auto 在 2026-11 迁移后已不存在，继续用它会让「没滚动」被读成满帧。
  const el = document.querySelector("#perf-root .n-scrollbar-container");
  if (!el) return { error: "找不到滚动容器", scrollerReal: false, virtualizationOK: false };
  if (!window.__perf) return { error: "window.__perf 未就绪", scrollerReal: false, virtualizationOK: false };
  const rows = () => el.querySelectorAll("[data-vlist-key]").length;
  el.scrollTop = 1234;
  const scrollerReal = Math.round(el.scrollTop) === 1234;
  el.scrollTop = 0;
  return {
    n: window.__perf.n,
    renderedRows: rows(),
    clientHeight: el.clientHeight,
    scrollHeight: el.scrollHeight,
    scrollerReal,
    virtualizationOK: rows() > 0 && rows() < 200,
  };
})()`;

async function main() {
  const response = await fetch(`${CDP}/json`, { signal: AbortSignal.timeout(EVAL_TIMEOUT_MS) });
  if (!response.ok) throw new Error(`CDP /json HTTP ${response.status}`);
  const page = selectProbePage(await response.json());
  if (!page) throw new Error("找不到 vlist.html 目标页");
  const ws = new WebSocket(page.webSocketDebuggerUrl);
  let id = 0;
  const pending = new Map();
  ws.addEventListener("message", (event) => {
    const message = JSON.parse(event.data);
    if (message.id && pending.has(message.id)) {
      pending.get(message.id)(message);
      pending.delete(message.id);
    }
  });
  await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("CDP WebSocket 连接超时")), EVAL_TIMEOUT_MS);
    ws.addEventListener("open", () => { clearTimeout(timer); resolve(); }, { once: true });
    ws.addEventListener("error", () => { clearTimeout(timer); reject(new Error("CDP WebSocket 连接失败")); }, { once: true });
  });
  const evalJs = (expression) => new Promise((resolve, reject) => {
    const mid = ++id;
    const timer = setTimeout(() => {
      if (pending.delete(mid)) reject(new Error(`Runtime.evaluate 超时（${EVAL_TIMEOUT_MS}ms），拒绝采样`));
    }, EVAL_TIMEOUT_MS);
    pending.set(mid, (message) => {
      clearTimeout(timer);
      if (message.error) reject(new Error(JSON.stringify(message.error)));
      else if (message.result?.exceptionDetails) reject(new Error(JSON.stringify(message.result.exceptionDetails)));
      else resolve(message.result?.result?.value);
    });
    ws.send(JSON.stringify({ id: mid, method: "Runtime.evaluate", params: { expression, awaitPromise: true, returnByValue: true } }));
  });

  try {
    await waitForProbe(() => evalJs("!!window.__perf"), { label: "window.__perf" });
    const out = await evalJs(PROBE_SELFCHECK_EXPRESSION);
    assertProbeSelfcheck(out);
    console.log(JSON.stringify(out, null, 2));
  } finally {
    ws.close();
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error) => {
    console.error(`❌ ${error.message}`);
    process.exitCode = 1;
  });
}
