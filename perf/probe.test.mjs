import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import test from "node:test";
import { measureScroll } from "./measureScroll.ts";
import { fileURLToPath } from "node:url";
import { WebSocketServer } from "ws";
import { assertProbeSelfcheck, PROBE_SELFCHECK_EXPRESSION, selectProbePage, waitForProbe } from "./probe.mjs";

const ROOT = fileURLToPath(new URL("..", import.meta.url));
const target = (url) => ({ type: "page", url, webSocketDebuggerUrl: "ws://127.0.0.1:1/devtools/page/x" });

function run(script, env = {}, args = []) {
  const child = spawn(process.execPath, [script, ...args], { cwd: ROOT, env: { ...process.env, ...env } });
  let stdout = "";
  let stderr = "";
  child.stdout.on("data", (chunk) => { stdout += chunk; });
  child.stderr.on("data", (chunk) => { stderr += chunk; });
  const done = new Promise((resolve, reject) => {
    child.on("error", reject);
    child.on("close", (code) => resolve({ code, stdout, stderr }));
  });
  return { child, done };
}

async function cdpServer(t, { targets = [], selfcheck = null, answerReady = true, port = 0 } = {}) {
  const expressions = [];
  const server = createServer(async (req, res) => {
    if (req.url === "/json") {
      res.setHeader("content-type", "application/json");
      res.end(JSON.stringify(targets));
    } else {
      res.end("{}"); // /json/new
    }
  });
  const wss = new WebSocketServer({ server });
  wss.on("connection", (ws) => {
    ws.on("message", (raw) => {
      const message = JSON.parse(raw.toString());
      if (message.method !== "Runtime.evaluate") return;
      expressions.push(message.params.expression);
      const ready = message.params.expression.includes("window.__perf.scrollTest");
      const value = ready ? answerReady : selfcheck;
      ws.send(JSON.stringify({ id: message.id, result: { result: { value } } }));
    });
  });
  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  t.after(() => { wss.close(); server.close(); });
  const actualPort = server.address().port;
  for (const page of targets) page.webSocketDebuggerUrl = `ws://127.0.0.1:${actualPort}/devtools/page/x`;
  return { port: actualPort, expressions };
}

test("选择器只认精确夹具路径，近似 URL 与重名目标失败关闭", () => {
  const exact = target("http://127.0.0.1:5199/perf/vlist.html?n=10");
  assert.equal(selectProbePage([
    target("http://x/perf/vlist.html.copy"), target("http://x/perf/not-vlist.html"), exact,
  ]), exact);
  assert.throws(() => selectProbePage([exact, target("http://x/perf/vlist.html?n=20")]), /不唯一/);
});

test("等待超时必须抛错，不得返回未就绪状态继续采样", async () => {
  const started = Date.now();
  await assert.rejects(waitForProbe(() => false, { timeoutMs: 40 }), /等待超时/);
  assert.ok(Date.now() - started < 1000, "超时没有有界退出");
  assert.equal(await waitForProbe(() => true, { timeoutMs: 40 }), true);
});

test("自检失败立即拒绝后续采样，true 才放行", () => {
  assert.throws(() => assertProbeSelfcheck({ scrollerReal: false, virtualizationOK: true }), /自检失败/);
  assert.throws(() => assertProbeSelfcheck({ scrollerReal: true, virtualizationOK: false }), /自检失败/);
  assert.throws(() => assertProbeSelfcheck(null), /自检失败/);
  assert.equal(assertProbeSelfcheck({ scrollerReal: true, virtualizationOK: true }).scrollerReal, true);
});

test("perf 量具选择器与当前 VirtualList/OverlayScroll DOM 对齐（防旧口径空转）", () => {
  // 2026-12-31：旧 .overflow-y-auto 已不存在；若量具未迁移，自检会找不到当前滚动视口，
  // 旧 README 的“满帧”其实是空闲帧。这里同时钉 probe 表达式与 vlist 夹具的选择器。
  assert.match(PROBE_SELFCHECK_EXPRESSION, /#perf-root \.n-scrollbar-container/);
  assert.ok(!PROBE_SELFCHECK_EXPRESSION.includes("#perf-root .overflow-y-auto"));
  const vlist = readFileSync(new URL("./vlist.ts", import.meta.url), "utf8");
  assert.match(vlist, /#perf-root \.n-scrollbar-container/);
  assert.ok(!vlist.includes("#perf-root .overflow-y-auto"), "vlist 夹具仍指向已退役的旧滚动容器");
  assert.match(vlist, /await measureScroll\(el, nextFrame, steps, stepPx, fromBottom\)/);
  assert.ok(!vlist.includes("offsetsRebuilds"), "offsetsRebuilds 是旧前缀和口径，已从当前量具移除");
  const overlay = readFileSync(new URL("../src/components/ui/OverlayScroll.vue", import.meta.url), "utf8");
  assert.match(overlay, /class="n-scrollbar-container"/, "OverlayScroll 的实际滚动视口类名变了，需同步迁移量具");
});

test("Node 契约：重名目标令 probe 非零退出且不连接 WebSocket", async (t) => {
  const pages = [target("http://x/perf/vlist.html?n=1"), target("http://x/perf/vlist.html?n=2")];
  const { port } = await cdpServer(t, { targets: pages });
  const result = await run("perf/probe.mjs", { PROBE_READY_TIMEOUT_MS: "100" }, [String(port)]).done;
  assert.equal(result.code, 1);
  assert.match(result.stderr, /不唯一/);
  assert.equal(result.stdout, "");
});

test("Node 契约：目标页等待超时令 run 非零退出", async (t) => {
  const { port } = await cdpServer(t, { targets: [] });
  const result = await run("perf/run.mjs", { PROBE_READY_TIMEOUT_MS: "80" }).done;
  assert.equal(result.code, 1);
  assert.match(result.stderr, /等待超时/);
  assert.equal(result.stdout, "");
});

async function skipIfPortOccupied(t) {
  try {
    await fetch("http://127.0.0.1:9223/json/version", { signal: AbortSignal.timeout(100) });
    t.skip("9223 已被真实浏览器占用");
  } catch { /* 端口可用 */ }
}

test("Node 契约：页面未就绪超时令 run 非零退出", async (t) => {
  await skipIfPortOccupied(t);
  const { expressions } = await cdpServer(t, {
    port: 9223, targets: [target("http://127.0.0.1:5199/perf/vlist.html")], answerReady: false,
  });
  const result = await run("perf/run.mjs", { PROBE_READY_TIMEOUT_MS: "80" }).done;
  assert.equal(result.code, 1);
  assert.match(result.stderr, /等待超时/);
  assert.ok(expressions.length > 0);
  assert.equal(result.stdout, "");
});

test("Node 契约：自检失败时 run 在 scrollTest/calibrate 之前非零退出", async (t) => {
  await skipIfPortOccupied(t);
  const { expressions } = await cdpServer(t, {
    port: 9223, targets: [target("http://127.0.0.1:5199/perf/vlist.html")],
    selfcheck: { scrollerReal: false, virtualizationOK: true },
  });
  const result = await run("perf/run.mjs", { PROBE_READY_TIMEOUT_MS: "500" }).done;
  assert.equal(result.code, 1);
  assert.match(result.stderr, /自检失败/);
  assert.equal(result.stdout, "");
  assert.equal(expressions.some((expression) => expression.includes("scrollTest(") || expression.includes("calibrate(")), false, "自检失败后仍开始采数");
});

test("WebKit 夹具：真实 scrollTop 写读 + 虚拟化双自检，失败先于 A/B/C 采样", () => {
  const html = readFileSync(new URL("./wk-check.html", import.meta.url), "utf8");
  assert.match(html, /el\.scrollTop = 1234;/);
  assert.match(html, /Math\.round\(el\.scrollTop\) === 1234/);
  assert.match(html, /rows >= 3 && rows < 200/);
  assert.ok(html.indexOf("if (!scrollerReal || !virtualizationOK)") < html.indexOf('stage = "A 前插锚点"'), "自检失败后仍进入采样阶段");
});

test("触边只累计真实位移，双向均不把空闲帧计入样本", async () => {
  for (const limit of [0, 80000, 239999, 240000, 240001]) {
    for (const up of [true, false]) {
      let top = up ? limit : 0;
      let frames = 0;
      const el = {
        get scrollTop() { return top; },
        set scrollTop(value) { top = Math.min(limit, Math.max(0, value)); },
      };
      const r = await measureScroll(el, async () => { frames++; }, 300, 800, up);
      assert.equal(r.scrolledPx, Math.min(limit, 240000));
      assert.equal(r.steps, Math.ceil(r.scrolledPx / 800));
      assert.equal(frames, r.steps);
      assert.equal(r.boundarySteps, 300 - frames);
      assert.equal(r.p95 === null, limit === 0);
    }
  }
});
