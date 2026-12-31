#!/usr/bin/env node
/**
 * F-06 Windows WebView2 production scroll smoke (zero new dependencies).
 *
 * This is deliberately NOT scripts/check-ui-runtime.mjs: that probe starts Vite dev,
 * mounts source components and has no Tauri CSP. This entry launches the shipped release
 * exe, uses its embedded dist assets + Tauri CSP, drives real IPC and reads WebView2 CDP.
 *
 * Windows:
 *   npm run test:ui-scroll:win
 *   npm run test:ui-scroll:win:selfproof   # static/structural negative controls, any OS
 * The default Windows run builds two release exes with fixed CDP ports 9561/9562,
 * then copies them into fresh temporary directories so appDirectoriesOverride isolates all
 * app data. GOSSLAN_SCROLL_EXE_A/B bypass each build for already-built smoke exes.
 * Optional: GOSSLAN_WEBVIEW2_VERSION,
 *           GOSSLAN_SCROLL_MESSAGES/TODOS/FILES, GOSSLAN_SCROLL_TIMEOUT_MS.
 * A non-Windows normal run reports NOT RUN and exits 2; it never claims a pass.
 */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import crypto from "node:crypto";
import { spawn, spawnSync } from "node:child_process";
import { fileURLToPath, pathToFileURL } from "node:url";
import postcss from "postcss";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const SELF = process.argv.includes("--selfproof") || process.argv.includes("--self-check");
const num = (name, fallback) => Number(process.env[name] || fallback);
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const sha256 = (file) => crypto.createHash("sha256").update(fs.readFileSync(file)).digest("hex");

export function windowsPathIsWithin(root, candidate) {
  const key = (value) => {
    let resolved = value;
    try { resolved = fs.realpathSync.native(value); } catch {}
    return path.win32.resolve(resolved).replace(/^\\\\\?\\/i, "").replaceAll("\\", "/").replace(/\/+$/, "").toLowerCase();
  };
  const base = key(root);
  const target = key(candidate);
  return target === base || target.startsWith(`${base}/`);
}

const VISIBLE_MATCHES = `((selector) => [...document.querySelectorAll(selector)].filter(e => { const r=e.getBoundingClientRect(); const s=getComputedStyle(e); return r.width>0 && r.height>0 && s.visibility!=='hidden' && s.display!=='none'; }))`;

export function cspProblems(csp) {
  const directives = new Map(csp.split(";").map((part) => {
    const [name, ...values] = part.trim().toLowerCase().split(/\s+/);
    return [name, values];
  }));
  const problems = [];
  const exact = (name, values) => {
    if (JSON.stringify(directives.get(name)) !== JSON.stringify(values)) {
      problems.push(`${name} must be [${values.join(" ")}]`);
    }
  };
  exact("default-src", ["'none'"]);
  exact("script-src", ["'self'"]);
  exact("style-src", ["'self'"]);
  if (!(directives.get("connect-src") || []).includes("ipc:")) problems.push("connect-src lost real IPC");
  if (csp.includes("unsafe-inline") || csp.includes("unsafe-eval")) problems.push("CSP must not bypass inline/eval");
  return problems;
}

export function indexHtmlProblems(html) {
  const problems = [];
  if (/\/(?:src|node_modules\/\.vite)\//.test(html) || /@vite\/client/.test(html)) {
    problems.push("dist index still references source/dev modules");
  }
  const localScripts = [...html.matchAll(/<script\b[^>]*\bsrc=["']([^"']+)["']/gi)].map((m) => m[1]);
  if (!localScripts.some((u) => /^\/assets\/.*\.js$/.test(u))) problems.push("no hashed dist script entry");
  // Vite may attach extracted CSS from the JS loader rather than index.html; the artifact
  // preflight separately requires and parses dist/assets/*.css.
  return problems;
}

function declarations(css, selector) {
  const merged = new Map();
  postcss.parse(css).walkRules((rule) => {
    if (rule.selector !== selector) return;
    rule.walkDecls((decl) => merged.set(decl.prop, decl.value));
  });
  return [merged];
}

/** Source and shipped CSS must retain the flex height chain; a percent-height rollback is a failure. */
export function flexGeometryProblems(css) {
  const problems = [];
  const has = (selector, prop, value, forbid = false) => {
    const rules = declarations(css, selector);
    const present = rules.some((d) => d.get(prop) === value);
    const violated = forbid ? present : !present;
    if (violated) problems.push(`${selector}: ${prop} ${forbid ? "must not be" : "must be"} ${value}`);
  };
  has(".gosslan-os.n-scrollbar", "display", "flex");
  has(".gosslan-os.n-scrollbar", "flex-direction", "column");
  has(".gosslan-os.n-scrollbar", "min-height", "0");
  has(".gosslan-os.n-scrollbar", "position", "relative");
  has(".gosslan-os.n-scrollbar", "isolation", "isolate");
  has(".gosslan-os .n-scrollbar-container", "display", "flex");
  has(".gosslan-os .n-scrollbar-container", "flex-direction", "column");
  has(".gosslan-os .n-scrollbar-container", "flex", "1 1 auto");
  has(".gosslan-os .n-scrollbar-container", "height", "auto");
  has(".gosslan-os .n-scrollbar-container", "min-height", "inherit");
  has(".gosslan-os .n-scrollbar-container", "max-height", "inherit");
  has(".gosslan-os .n-scrollbar-container", "height", "100%", true);
  has(".gosslan-os .n-scrollbar-content", "flex", "1 0 auto");
  has(".gosslan-os .n-scrollbar-content", "min-height", "100%", true);
  has(".gosslan-os .n-scrollbar-rail", "position", "absolute");
  has(".gosslan-os .n-scrollbar-rail", "z-index", "40");
  has(".gosslan-os .n-scrollbar-rail--vertical .n-scrollbar-rail__scrollbar", "width", "var(--n-scrollbar-width)");
  return problems;
}

function newestMtime(dir) {
  let newest = 0;
  const walk = (p) => {
    for (const e of fs.readdirSync(p, { withFileTypes: true })) {
      const child = path.join(p, e.name);
      if (e.isDirectory()) walk(child);
      else newest = Math.max(newest, fs.statSync(child).mtimeMs);
    }
  };
  walk(dir);
  return newest;
}

export function validateProductionArtifacts({ root = ROOT, exe, dist = path.join(root, "dist") } = {}) {
  const problems = [];
  const config = JSON.parse(fs.readFileSync(path.join(root, "src-tauri/tauri.conf.json"), "utf8"));
  problems.push(...cspProblems(config.app.security.csp));
  if (config.build?.frontendDist !== "../dist") problems.push("Tauri frontendDist must point to ../dist");
  if (config.build?.beforeBuildCommand !== "npm run build") problems.push("Tauri must build the real frontend before packaging");
  const smokeConfig = JSON.parse(fs.readFileSync(path.join(root, "src-tauri/tauri.scroll-smoke.conf.json"), "utf8"));
  if (smokeConfig.app?.appDirectoriesOverride !== "scroll-smoke-data") problems.push("smoke build lost its throwaway app-directory override");
  const index = path.join(dist, "index.html");
  if (!fs.existsSync(index)) return [...problems, "dist/index.html missing; run npm run build"];
  const html = fs.readFileSync(index, "utf8");
  problems.push(...indexHtmlProblems(html));
  const assets = fs.readdirSync(path.join(dist, "assets"));
  const css = assets.filter((f) => f.endsWith(".css"));
  const js = assets.filter((f) => f.endsWith(".js"));
  if (!css.length || !js.length) problems.push("dist/assets has no CSS or JS");
  const builtCss = css.map((file) => fs.readFileSync(path.join(dist, "assets", file), "utf8")).join("\n");
  problems.push(...flexGeometryProblems(builtCss));
  problems.push(...flexGeometryProblems(fs.readFileSync(path.join(root, "src/style.css"), "utf8")));
  if (!exe || !fs.existsSync(exe)) problems.push("release exe missing; build the Windows target first");
  else {
    if (/[\\/](?:debug|target[\\/]debug)[\\/]/i.test(exe)) problems.push("exe must be a release build");
    const exeMtime = fs.statSync(exe).mtimeMs;
    for (const sourceDir of ["src", "src-tauri/src"]) {
      const p = path.join(root, sourceDir);
      if (fs.existsSync(p) && newestMtime(p) > exeMtime + 2000) problems.push(`${sourceDir} changed after release exe; rebuild`);
    }
  }
  return [...new Set(problems)];
}

export function runStaticSelfProof() {
  const source = fs.readFileSync(path.join(ROOT, "src/style.css"), "utf8");
  const config = JSON.parse(fs.readFileSync(path.join(ROOT, "src-tauri/tauri.conf.json"), "utf8"));
  const index = fs.existsSync(path.join(ROOT, "dist/index.html"))
    ? fs.readFileSync(path.join(ROOT, "dist/index.html"), "utf8")
    : '<script src="/assets/app.js"></script><link rel="stylesheet" href="/assets/app.css">';
  const mutateRule = (selector, mutate) => {
    const css = postcss.parse(source);
    css.walkRules(selector, (rule) => mutate(rule));
    return css.toString();
  };
  const base = { source, csp: config.app.security.csp, index };
  if (flexGeometryProblems(source).length || cspProblems(base.csp).length || indexHtmlProblems(index).length) {
    throw new Error("positive control failed before negative controls");
  }
  const cases = [
    ["CSP dev-empty environment rejected", () => cspProblems("default-src 'none'; script-src 'self'").length > 0],
    ["CSP unsafe-inline bypass rejected", () => cspProblems(base.csp.replace("style-src 'self'", "style-src 'self' 'unsafe-inline'")).length > 0],
    ["source entry in dist rejected", () => indexHtmlProblems('<script src="/src/main.ts"></script><link rel="stylesheet" href="/assets/app.css">').length > 0],
    ["broken host flex rejected", () => flexGeometryProblems(mutateRule(".gosslan-os.n-scrollbar", (rule) => rule.walkDecls("display", (d) => { d.value = "block"; }))).length > 0],
    ["later host flex override rejected", () => flexGeometryProblems(mutateRule(".gosslan-os.n-scrollbar", (rule) => rule.append({ prop: "display", value: "block" }))).length > 0],
    ["percentage container rollback rejected", () => flexGeometryProblems(mutateRule(".gosslan-os .n-scrollbar-container", (rule) => { rule.walkDecls("flex", (d) => d.remove()); rule.walkDecls("height", (d) => { d.value = "100%"; }); })).length > 0],
    ["content min-height rollback rejected", () => flexGeometryProblems(mutateRule(".gosslan-os .n-scrollbar-content", (rule) => rule.append({ prop: "min-height", value: "100%" }))).length > 0],
    ["rail stacking regression rejected", () => flexGeometryProblems(mutateRule(".gosslan-os .n-scrollbar-rail", (rule) => rule.walkDecls("z-index", (d) => { d.value = "1"; }))).length > 0],
    ["group todo seed assigns a real member", () => groupTodoSeedArgs("group", "self", 0).assignees.join(",") === "self"],
    ["Windows extended paths cannot fake or defeat isolation", () => windowsPathIsWithin("C:\\Temp\\run", "\\\\?\\C:\\Temp\\run\\app\\logs") && !windowsPathIsWithin("C:\\Temp\\run", "C:\\Temp\\run-other\\logs")],
    ["visible selector fragments compose into valid page scripts", () => spawnSync(process.execPath, ["--check", "-"], { input: `const hosts=${VISIBLE_MATCHES}(".vlist-no-anchor");`, encoding: "utf8" }).status === 0],
    ["short window resize uses Win32, not a loosened window ACL", () => {
      const caps = fs.readFileSync(path.join(ROOT, "src-tauri/capabilities/default.json"), "utf8");
      const harness = fs.readFileSync(path.join(ROOT, "scripts/check-ui-scroll-win.mjs"), "utf8");
      return !caps.includes("core:window:allow-set-size") && !/invoke\([^)]*"plugin:window\|set_size"/.test(harness)
        && harness.includes("[GosslanWin]::MoveWindow") && harness.includes("GetClientRect");
    }],
    ["resize script substitutes every placeholder and derives the Win32/CSS ratio from live metrics", () => {
      const ps = resizeScript({ pid: 4321, innerWidth: 360, innerHeight: 640, currentInnerWidth: 1200, currentInnerHeight: 800, scale: 1.25 });
      return !ps.includes("${") && ps.includes("-Id 4321")
        && ps.includes("$scaleX = if (1200 -gt 0) { [double]$c.right / 1200 } else { 1.25 }")
        && ps.includes("$scaleY = if (800 -gt 0) { [double]$c.bottom / 800 } else { 1.25 }")
        && ps.includes("[GosslanWin]::MoveWindow");
    }],
    ["CSP proof actively injects an inline style instead of relying on a removed library", () => {
      const harness = fs.readFileSync(path.join(ROOT, "scripts/check-ui-scroll-win.mjs"), "utf8");
      const probe = harness.match(/const cspProbe = await a\.eval\(`([\s\S]*?)`\);/)?.[1] || "";
      return probe.includes("document.createElement('style')") && probe.includes("__gosslan_csp_probe")
        && probe.includes("window.__scrollSmoke.violations.length === before")
        && harness.includes("report.cspProbe = cspProbe")
        && harness.includes('ledger.add("Tauri CSP blocks runtime inline style');
    }],
    ["rail geometry measured against its own containing block", () => {
      const good = { hostRect: { left: 176, top: 196, right: 624, bottom: 516 }, rail: { left: 614, top: 202, right: 622, bottom: 514, width: 8, z: "40" }, thumb: { left: 614, top: 469, right: 622, bottom: 513, width: 8, height: 44 } };
      return railInsideHost(good)
        && !railInsideHost({ ...good, rail: { ...good.rail, left: 630, right: 638 } })
        && !railInsideHost({ ...good, thumb: { ...good.thumb, bottom: 560, height: 91 } })
        && !railInsideHost({ ...good, rail: { ...good.rail, z: "20" } })
        && !railInsideHost({ ...good, thumb: { ...good.thumb, width: 6 } })
        && !railInsideHost({ ...good, hostRect: undefined });
    }],
  ];
  for (const [name, mutate] of cases) {
    if (!mutate()) throw new Error(`negative control did not fire: ${name}`);
    console.log(`PASS ${name}`);
  }
  const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, "package.json"), "utf8"));
  const workflow = fs.readFileSync(path.join(ROOT, ".github/workflows/build.yml"), "utf8");
  const launcher = fs.readFileSync(path.join(ROOT, "scripts/start-ui-scroll-smoke.ps1"), "utf8");
  const smokeConfig = JSON.parse(fs.readFileSync(path.join(ROOT, "src-tauri/tauri.scroll-smoke.conf.json"), "utf8"));
  const devProbe = fs.readFileSync(path.join(ROOT, "scripts/check-ui-runtime.mjs"), "utf8");
  const smoke = fs.readFileSync(path.join(ROOT, "scripts/check-ui-scroll-win.mjs"), "utf8");
  const buildBody = smoke.match(/function buildSmokeExe\([\s\S]*?\n\}/)?.[0] || "";
  const configDir = fs.mkdtempSync(path.join(os.tmpdir(), "gosslan-smoke-config-selfproof-"));
  let generatedConfigs;
  try {
    generatedConfigs = writeSmokeConfigs(configDir).map((file) => JSON.parse(fs.readFileSync(file, "utf8")));
  } finally {
    fs.rmSync(configDir, { recursive: true, force: true });
  }
  const wiring = [
    ["npm production entry is registered", pkg.scripts["test:ui-scroll:win"] === "node scripts/check-ui-scroll-win.mjs"],
    ["Windows smoke runs independently and gates publishing", (() => {
      const gated = text => {
        const job = text.match(/^  scroll-smoke:\n([\s\S]*?)(?=^  [\w-]+:)/m)?.[1];
        return !!job && !/^    needs:/m.test(job) && !job.includes("matrix.target") &&
          job.includes("npm run test:ui-scroll:win\n") && /^  release:\n[^]*?^    needs: \[build-windows, scroll-smoke\]$/m.test(text);
      };
      const yaml = workflow.replaceAll("\r\n", "\n");
      return gated(yaml) && !gated(yaml.replace("[build-windows, scroll-smoke]", "build-windows"));
    })()],
    ["Windows CI invokes the production entry", /^\s*npm run test:ui-scroll:win\s*$/m.test(workflow) && workflow.includes("gosslan-windows-scroll-smoke")],
    ["launcher isolates instance DB and WebView2 UDF", launcher.includes("GOSSLAN_INSTANCE") && launcher.includes("WEBVIEW2_USER_DATA_FOLDER") && launcher.includes("[int]$CdpPort")],
    ["smoke config and copied exe isolate the whole app directory", smokeConfig.app?.appDirectoriesOverride === "scroll-smoke-data" && buildBody.includes('"--config"') && launcher.includes("Copy-Item -LiteralPath $Exe") && launcher.includes("Start-Process -FilePath $smokeExe")],
    ["dual smoke builds use distinct fixed CDP ports and bounded instance ids", generatedConfigs.every((c, i) => c.app.windows.some((w) => w.label === "main" && w.additionalBrowserArgs.includes(`--remote-debugging-port=${9561 + i}`))) && smoke.includes("buildSmokeExe(configA, exeA)") && smoke.includes("buildSmokeExe(configB, exeB)") && smoke.includes("launch(exeA, runRoot, instanceA, 9561)") && smoke.includes("launch(exeB, runRoot, instanceB, 9562)") && smoke.includes("1 + (process.pid % 500)")],
    ["startup diagnostics and temp cleanup are bounded", launcher.includes("$dataRoot") && launcher.includes("RedirectStandardOutput") && launcher.includes("$exited") && smoke.includes("captureInstanceDiagnostics") && smoke.includes('spawnSync("cmd.exe"') && smoke.includes("5 * 1024 * 1024") && smoke.includes("timeout: 30_000")],
    ["dev probe disclaims production evidence", devProbe.includes("DEV PROBE —— 不是生产态证据") && devProbe.includes("本结果不是生产态/WebView2 证据")],
    ["fresh empty databases boot before conversation rows exist", smoke.includes("async function ready(cdp, requireConversation = false)") && smoke.includes("if (requireConversation)") && smoke.includes("await ready(a, true); await ready(b, true)")],
    ["history paging uses a visible viewport and reports failure state", (smoke.match(/VISIBLE_MATCHES/g) || []).length >= 8 && smoke.includes("timeline did not page back to seeded head") && smoke.includes("JSON.stringify({ state, database, pageText })") && smoke.includes("deltaY: atTop ? 1 : -1200")],
    ["long timeline asserts its real seeded head and tail", smoke.includes('const timelineHead = "SCROLL-FILE-0000.txt"') && smoke.includes("startText: timelineHead") && smoke.includes("endText: timelineTail")],
    ["group files waits for a visible dialog and reports its state", smoke.includes("readFilesModal") && smoke.includes("group files modal not ready") && smoke.includes(".gosslan-dialog-card") && smoke.includes(".gosslan-dialog-card .gosslan-os.max-h-80")],
    ["nested file menu hits a visible row and reports which path opened it", smoke.includes("target row is not inside the scroller viewport") && smoke.includes("menu after real right-click") && smoke.includes("keyboard-path-contextmenu") && smoke.includes("new MouseEvent('contextmenu'") && smoke.includes("no visible group files scroller") && smoke.includes("JSON.stringify({ menuRow, menuVia, lastRect: prevMenu, ...(await menuDump()) })") && smoke.includes("railInsideHost(last)")],
    ["nested file menu is measured only after it settles", smoke.includes("nested file context menu position settled") && smoke.includes("JSON.stringify(now) === JSON.stringify(prevMenu)") && smoke.includes("lastRect: prevMenu")],
    ["nested task detail is measured only after its enter animation settles", smoke.includes("nested task detail geometry settled") && smoke.includes("JSON.stringify(now) === JSON.stringify(priorDialogRects)")],
  ];
  for (const [name, ok] of wiring) {
    if (!ok) throw new Error(`wiring control failed: ${name}`);
    console.log(`PASS ${name}`);
  }
  return cases.length + wiring.length;
}

class Cdp {
  constructor(ws) { this.ws = ws; this.id = 0; this.pending = new Map(); this.events = []; }
  static async connect(port, timeoutMs) {
    const deadline = Date.now() + timeoutMs;
    let target;
    let lastError = "no page target";
    while (Date.now() < deadline) {
      try {
        const list = await fetch(`http://127.0.0.1:${port}/json/list`).then((r) => r.json());
        const pages = list.filter((t) => t.type === "page" && !t.url.startsWith("devtools:"));
        target = pages.find((t) => {
          try { return /(?:\/index\.html)?\/?$/.test(new URL(t.url).pathname); }
          catch { return false; }
        }) ?? pages[0];
        if (target?.webSocketDebuggerUrl) break;
        lastError = "CDP responded without a main page target";
      } catch (e) { lastError = e.message; }
      await sleep(250);
    }
    if (!target?.webSocketDebuggerUrl) throw new Error(`CDP ${port} unavailable: ${lastError}`);
    const ws = new WebSocket(target.webSocketDebuggerUrl);
    await new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("CDP WebSocket open timeout")), 10_000);
      ws.addEventListener("open", () => { clearTimeout(timer); resolve(); }, { once: true });
      ws.addEventListener("error", () => { clearTimeout(timer); reject(new Error("CDP WebSocket failed")); }, { once: true });
    });
    const cdp = new Cdp(ws);
    ws.addEventListener("message", (event) => {
      const msg = JSON.parse(event.data);
      if (msg.id && cdp.pending.has(msg.id)) {
        const { resolve, reject, timer } = cdp.pending.get(msg.id);
        clearTimeout(timer); cdp.pending.delete(msg.id);
        if (msg.error) reject(new Error(`${msg.error.message} (${msg.error.code})`));
        else resolve(msg.result);
      } else if (msg.method && cdp.events.length < 200) cdp.events.push(msg);
    });
    await cdp.send("Runtime.enable");
    await cdp.send("Page.enable");
    cdp.targetId = target.id;
    cdp.targetUrl = target.url;
    return cdp;
  }
  send(method, params = {}) {
    const id = ++this.id;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => { this.pending.delete(id); reject(new Error(`CDP timeout: ${method}`)); }, 45_000);
      this.pending.set(id, { resolve, reject, timer });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }
  async eval(expression) {
    const out = await this.send("Runtime.evaluate", { expression, returnByValue: true, awaitPromise: true });
    if (out.exceptionDetails) throw new Error(out.exceptionDetails.exception?.description || out.exceptionDetails.text);
    return out.result.value;
  }
  close() { this.ws.close(); }
}

function powershell(script) {
  const r = spawnSync("powershell", ["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", script], { encoding: "utf8", windowsHide: true, timeout: 30_000 });
  if (r.status !== 0) throw new Error(`PowerShell failed: ${r.stderr || r.stdout}`);
  return r.stdout.trim();
}

/**
 * 把主窗口的**客户区**调到指定逻辑尺寸（等价于用户拖窗口边）。
 *
 * ⚠️ 刻意不走 `plugin:window|set_size`：那条命令被生产 ACL 拒了
 * （`src-tauri/capabilities/default.json` 只有 set-focus / minimize / maximize 那一族，
 * 没有 `core:window:allow-set-size`，因为应用自己从不允许渲染进程改窗口尺寸）。
 * 本 smoke 的价值恰恰是**在真实 ACL 下**跑，为了让探针能缩放窗口而放宽应用权限，
 * 等于把被测面换掉。所以尺寸从窗口外部调：Win32 量出非客户区差，再 MoveWindow。
 *
 * ⚠️ 整段用**一个模板字面量**拼：上一版逐行用双引号字符串，`${innerWidth}` 这类占位符
 * 在双引号 JS 串里不会展开，PowerShell 把它当成 `${innerWidth}` 这个**变量**读成 0，
 * 于是窗口被"调到 16x39"（实测 `moved 16x39 at scale ${scale}`），只因为应用自己的
 * 最小尺寸 360x640 兜住才没把界面压坏。判据见 `resize script substitutes every placeholder`。
 */
export function resizeScript({ pid, innerWidth, innerHeight, currentInnerWidth, currentInnerHeight, scale }) {
  // ⚠️ 不能直接用 devicePixelRatio 乘目标尺寸：Win32 坐标在 DPI-unaware 的 PowerShell 里是
  // 虚拟化后的逻辑单位，而在 125% 显示缩放下 WebView 的 innerWidth 仍按 CSS 像素计。
  // 2026-12-31 在本机 125% 下实测：目标 360x640 被 move 成 464x838，innerWidth/Height 变成
  // 450x802（正是 360x1.25 / 640x1.25）⇒ 之后等“窄窗”的判据必超时。改为用当前
  // GetClientRect 与当前 innerWidth/innerHeight 的比值现场换算；它同时覆盖 100%、125%
  // 与 PowerShell DPI 感知差异，不再把 devicePixelRatio 当 Win32 缩放系数。
  return `Add-Type -TypeDefinition 'using System;using System.Runtime.InteropServices;
public class GosslanWin { [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out Rect r);
[DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out Rect c);
[DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int ht, bool repaint);
[StructLayout(LayoutKind.Sequential)] public struct Rect { public int left, top, right, bottom; } }'
$ErrorActionPreference = 'Stop'
$h = (Get-Process -Id ${pid} -ErrorAction Stop).MainWindowHandle
if ($h -eq [IntPtr]::Zero) { throw 'process has no main window handle' }
$r = New-Object GosslanWin+Rect
[void][GosslanWin]::GetWindowRect($h, [ref]$r)
$c = New-Object GosslanWin+Rect
[void][GosslanWin]::GetClientRect($h, [ref]$c)
$scaleX = if (${currentInnerWidth} -gt 0) { [double]$c.right / ${currentInnerWidth} } else { ${scale} }
$scaleY = if (${currentInnerHeight} -gt 0) { [double]$c.bottom / ${currentInnerHeight} } else { ${scale} }
$w = [int]([math]::Round(${innerWidth} * $scaleX) + ($r.right - $r.left) - $c.right)
$ht = [int]([math]::Round(${innerHeight} * $scaleY) + ($r.bottom - $r.top) - $c.bottom)
if (-not [GosslanWin]::MoveWindow($h, $r.left, $r.top, $w, $ht, $true)) { throw 'MoveWindow failed' }
Write-Output ('moved ' + $w + 'x' + $ht + ' at scale ' + $scaleX + 'x' + $scaleY + ' (dpr ${scale})')`;
}

async function resizeMainWindow(cdp, pid, innerWidth, innerHeight) {
  const scale = await cdp.eval("devicePixelRatio") || 1;
  const current = await cdp.eval("({ w: innerWidth, h: innerHeight })");
  return powershell(resizeScript({ pid, innerWidth, innerHeight, currentInnerWidth: current.w, currentInnerHeight: current.h, scale }));
}

function writeSmokeConfigs(dir) {
  const base = JSON.parse(fs.readFileSync(path.join(ROOT, "src-tauri/tauri.scroll-smoke.conf.json"), "utf8"));
  return [9561, 9562].map((port) => {
    const config = structuredClone(base);
    const main = config.app.windows.find((window) => window.label === "main");
    if (!main?.additionalBrowserArgs || !/--remote-debugging-port=\d+/.test(main.additionalBrowserArgs)) throw new Error("smoke config must define a numeric CDP port");
    main.additionalBrowserArgs = main.additionalBrowserArgs.replace(/--remote-debugging-port=\d+/, `--remote-debugging-port=${port}`);
    const file = path.join(dir, `smoke-${port}.json`);
    fs.writeFileSync(file, JSON.stringify(config, null, 2) + "\n");
    return file;
  });
}

function buildSmokeExe(config, destination) {
  console.log(`Building release smoke exe with ${config} (real dist, throwaway app directory)...`);
  const result = spawnSync("npm.cmd", ["run", "tauri", "--", "build", "--features", "bluetooth", "--no-bundle", "--target", "x86_64-pc-windows-msvc", "--config", config], {
    cwd: ROOT, stdio: "inherit", shell: true, timeout: 30 * 60_000,
  });
  if (result.error || result.status !== 0) throw new Error(`Windows smoke build failed: ${result.error?.message || `exit ${result.status}`}`);
  fs.copyFileSync(path.join(ROOT, "src-tauri/target/x86_64-pc-windows-msvc/release/gosslan.exe"), destination);
}

async function launch(exe, runRoot, instance, port) {
  const launcher = path.join(ROOT, "scripts/start-ui-scroll-smoke.ps1");
  const command = `& '${launcher.replaceAll("'", "''")}' -Exe '${exe.replaceAll("'", "''")}' -RunRoot '${runRoot.replaceAll("'", "''")}' -Instance ${instance} -CdpPort ${port}`;
  const out = powershell(command);
  return JSON.parse(out);
}

async function stopInstance(proc) {
  if (!proc?.pid) return;
  // Graceful app exit also closes auxiliary windows. /T is the bounded fallback for a hung GUI.
  powershell(`try { taskkill /PID ${proc.pid} /T /F | Out-Null } catch { try { Stop-Process -Id ${proc.pid} -Force -ErrorAction Stop } catch {} }`);
}

async function invoke(cdp, command, args = {}) {
  const result = await cdp.eval(`(async () => { try { return { ok: true, value: await window.__TAURI_INTERNALS__.invoke(${JSON.stringify(command)}, ${JSON.stringify(args)}) }; } catch (error) { return { ok: false, error: typeof error === "string" ? error : String(error?.message ?? error) }; } })()`);
  if (!result.ok) throw new Error(`${command} failed: ${result.error}`);
  return result.value;
}

async function waitFor(fn, label, timeoutMs = 60_000) {
  const deadline = Date.now() + timeoutMs;
  let last;
  while (Date.now() < deadline) {
    try { const value = await fn(); if (value) return value; } catch (e) { last = e; }
    await sleep(300);
  }
  throw new Error(`timeout waiting for ${label}${last ? `: ${last.message}` : ""}`);
}

const INIT_SCRIPT = `
window.__scrollSmoke = { violations: [], errors: [], resources: [] };
document.addEventListener('securitypolicyviolation', e => window.__scrollSmoke.violations.push({
  directive: e.effectiveDirective, blocked: e.blockedURI, source: e.sourceFile, line: e.lineNumber
}));
window.addEventListener('error', e => window.__scrollSmoke.errors.push(String(e.message)));
window.addEventListener('unhandledrejection', e => window.__scrollSmoke.errors.push(String(e.reason)));
`;

async function ready(cdp, requireConversation = false) {
  await cdp.send("Page.addScriptToEvaluateOnNewDocument", { source: INIT_SCRIPT });
  await cdp.send("Page.reload", { ignoreCache: true });
  await waitFor(() => cdp.eval("!!(window.__scrollSmoke && window.__TAURI_INTERNALS__ && !window.__gosslan_boot_failed)"), "production app boot", 45_000);
  await waitFor(() => cdp.eval("!!document.querySelector('.n-scrollbar')"), "conversation list shell", 45_000);
  if (requireConversation) {
    await waitFor(() => cdp.eval("!!document.querySelector('[data-conv-row]')"), "seeded conversation row", 45_000);
  }
}

function groupTodoSeedArgs(groupId, assigneeId, index) {
  return {
    groupId, title: `SCROLL-TODO-${String(index).padStart(4, "0")} 任务看板首尾可达`,
    assignees: [assigneeId], description: "任务详情嵌套浮层滚动验收。".repeat(80), images: null,
    category: null, customCategory: null, customIcon: null, relatedOn: null, tags: [], linkedFrom: null,
  };
}

async function seedPeer(groupName, messages, todos, files, runRoot, timeoutMs, portA, portB) {
  const a = await Cdp.connect(portA, 30_000);
  const b = await Cdp.connect(portB, 30_000);
  try {
    await ready(a); await ready(b);
    const [da, db] = await Promise.all([invoke(a, "get_device_info"), invoke(b, "get_device_info")]);
    if (!da.device_id || !db.device_id || da.device_id === db.device_id) throw new Error("device identities are not isolated");
    for (const cdp of [a, b]) {
      const lan = (await invoke(cdp, "list_interfaces")).find((i) => i.is_lan && i.ip && i.ip !== "0.0.0.0");
      if (lan) await invoke(cdp, "start_network", { bindIp: lan.ip }).catch(() => {});
    }
    await waitFor(async () => (await invoke(a, "get_peers")).some((p) => p.device_id === db.device_id), "peer A discovers B", timeoutMs);
    await waitFor(async () => (await invoke(b, "get_peers")).some((p) => p.device_id === da.device_id), "peer B discovers A", timeoutMs);
    await invoke(a, "send_friend_request", { peerId: db.device_id });
    await waitFor(async () => (await invoke(b, "get_pending_requests")).some((p) => p.from === da.device_id), "friend request", timeoutMs);
    await invoke(b, "respond_friend_request", { peerId: da.device_id, accept: true });
    await waitFor(async () => (await invoke(a, "get_friends")).some((p) => p.device_id === db.device_id), "friend A", timeoutMs);
    await waitFor(async () => (await invoke(b, "get_friends")).some((p) => p.device_id === da.device_id), "friend B", timeoutMs);
    const group = await invoke(a, "create_group", { name: groupName, members: [db.device_id] });
    await invoke(a, "distribute_group_key", { groupId: group.id });
    await waitFor(async () => (await invoke(b, "get_groups")).some((g) => g.id === group.id), "group key delivery", timeoutMs);
    const fileDir = path.join(runRoot, "seed-files");
    fs.mkdirSync(fileDir, { recursive: true });
    for (let i = 0; i < files; i++) {
      const file = path.join(fileDir, `SCROLL-FILE-${String(i).padStart(4, "0")}.txt`);
      fs.writeFileSync(file, `F-06 group file ${i}\n`);
      await invoke(a, "send_group_file", { groupId: group.id, path: file, scope: "chat", todoId: null, msgId: null });
    }
    for (let i = 0; i < todos; i++) {
      await invoke(a, "send_group_todo", groupTodoSeedArgs(group.id, da.device_id, i));
    }
    for (let i = 0; i < messages; i++) {
      await invoke(a, "send_group_message", {
        groupId: group.id,
        content: `SCROLL-MSG-${String(i).padStart(4, "0")} ${"长会话滚动验收 ".repeat(6)}`,
        kind: "text", mentions: [], localId: `scroll-msg-${i}`, lang: null,
      });
    }
    const seededFiles = await invoke(a, "list_group_files", { groupId: group.id });
    if (seededFiles.length < files) throw new Error(`IPC file seed only produced ${seededFiles.length}/${files}`);
    // The seed intentionally bypasses stores. Reload the production entry so the UI reads
    // the committed DB through its normal boot path; no source module or DOM fixture is injected.
    await ready(a, true); await ready(b, true);
    return { a, b, group, deviceA: da.device_id, deviceB: db.device_id, seededFiles: seededFiles.length };
  } catch (e) {
    a.close(); b.close(); throw e;
  }
}

const PAGE_READ = `(() => {
  const host = document.querySelector(${JSON.stringify(".vlist-no-anchor")});
  if (!host) return { present: false };
  const el = host.querySelector('.n-scrollbar-container') || host;
  const rail = host.querySelector('.n-scrollbar-rail--vertical');
  const thumb = rail && rail.querySelector('.n-scrollbar-rail__scrollbar');
  const r = el.getBoundingClientRect();
  const rr = rail && rail.getBoundingClientRect();
  const tr = thumb && thumb.getBoundingClientRect();
  return {
    present: true, top: el.scrollTop, scrollH: el.scrollHeight, clientH: el.clientHeight,
    scrollW: el.scrollWidth, clientW: el.clientWidth, nativeW: el.offsetWidth - el.clientWidth,
    nativeH: el.offsetHeight - el.clientHeight,
    hostDisplay: getComputedStyle(host).display, hostIsolation: getComputedStyle(host).isolation,
    containerDisplay: getComputedStyle(el).display, containerFlex: getComputedStyle(el).flex,
    rect: { left:r.left, top:r.top, right:r.right, bottom:r.bottom, width:r.width, height:r.height },
    rail: rr ? { left:rr.left, top:rr.top, right:rr.right, bottom:rr.bottom, width:rr.width, z:getComputedStyle(rail).zIndex } : null,
    thumb: tr ? { left:tr.left, top:tr.top, right:tr.right, bottom:tr.bottom, width:tr.width, height:tr.height } : null,
    docW: document.documentElement.scrollWidth, viewW: innerWidth, viewH: innerHeight
  };
})()`;

async function shot(cdp, file) {
  const out = await cdp.send("Page.captureScreenshot", { format: "png" });
  fs.writeFileSync(file, Buffer.from(out.data, "base64"));
}

/**
 * 滑块几何的参照系：rail 是 `position:absolute`，它的包含块是**宿主** `.n-scrollbar` 的
 * padding box（`style.css` 里 `.gosslan-os.n-scrollbar { position: relative }`），不是内部
 * 真正滚动的 container。宿主带内边距（弹窗列表的 `.gosslan-scroll` 16px）时两者不等宽，
 * 拿 container 的矩形当参照会把「滚动条落在宿主自己的内边距里」误报成「跑到容器外面」。
 * 反例自证见 `runStaticSelfProof` 的 `railInsideHost` 用例。
 */
export function railInsideHost(g) {
  if (!g?.rail || !g?.thumb || !g?.hostRect) return false;
  const { rail, thumb, hostRect } = g;
  return rail.z === "40"
    && rail.left >= hostRect.left - 1 && rail.right <= hostRect.right + 1
    && rail.top >= hostRect.top - 1 && rail.bottom <= hostRect.bottom + 1
    && thumb.width >= 7 && thumb.height >= 23
    && thumb.top >= rail.top - 1 && thumb.bottom <= rail.bottom + 1;
}

/**
 * 滚动容器**找不到/不溢出**时的现场证据（页面内执行）。
 *
 * 2026-12-16：短窗任务看板那一格此前只抛 `timeout waiting for … scroller`，
 * 报告里 27 条检查全绿却整体 FAIL —— 既读不出「任务行在不在、预期容器为什么不合格」，
 * 也分不清是产品没有可滚动列表、面板开在别的 WebView、还是探针选择器失效。
 * 这里一次性把这些判别事实都取回来：窗口尺寸 / is-mobile / 当前窗口 label（面板在主窗口还是
 * 独立任务窗）、`.gosslan-dialog-page` 与 `.gosslan-os` 计数、每个候选滚动区的
 * scrollHeight/clientHeight/可见尺寸、任务行数量与首尾种子任务是否在列表里。
 */
function scrollerDiagnosticsExpr(selector, options = {}) {
  const startText = options.startText ?? null;
  const endText = options.endText ?? null;
  return `(() => {
    const vis = (e) => { const r = e.getBoundingClientRect(); const s = getComputedStyle(e); return r.width > 0 && r.height > 0 && s.visibility !== 'hidden' && s.display !== 'none'; };
    const rectOf = (e) => { const r = e.getBoundingClientRect(); return { left: r.left, top: r.top, width: r.width, height: r.height }; };
    const describe = (e) => ({ rect: rectOf(e), scrollHeight: e.scrollHeight, clientHeight: e.clientHeight, scrollWidth: e.scrollWidth, clientWidth: e.clientWidth, overflowY: getComputedStyle(e).overflowY, visible: vis(e), className: String(e.className || '').slice(0, 200) });
    const selectorMatches = [...document.querySelectorAll(${JSON.stringify(selector)})];
    const hosts = [...document.querySelectorAll('.gosslan-os')];
    const dialogPages = [...document.querySelectorAll('.gosslan-dialog-page')];
    const dialogs = [...document.querySelectorAll('[role=dialog]')];
    const rows = [...document.querySelectorAll('[data-todo-row]')];
    const bodyText = document.body ? document.body.innerText : '';
    const meta = window.__TAURI_INTERNALS__ && window.__TAURI_INTERNALS__.metadata;
    const windowLabel = (meta && meta.currentWindow && meta.currentWindow.label) || null;
    return {
      window: { innerWidth, innerHeight, isMobile: document.documentElement.classList.contains('is-mobile'), windowLabel, webviewLabel: (meta && meta.currentWebview && meta.currentWebview.label) || null },
      panel: { inDialogPage: dialogPages.some(vis), dialogPageCount: dialogPages.length, dialogCount: dialogs.length, standaloneWindow: windowLabel !== null && windowLabel !== 'main' },
      counts: { selectorMatches: selectorMatches.length, visibleSelectorMatches: selectorMatches.filter(vis).length, gosslanOs: hosts.length, visibleGosslanOs: hosts.filter(vis).length, todoRows: rows.length, visibleTodoRows: rows.filter(vis).length },
      selectorCandidates: selectorMatches.map(describe),
      scrollHosts: hosts.map(describe),
      dialogPages: dialogPages.map(describe),
      todoRowSample: rows.slice(0, 5).map((r) => (r.innerText || '').slice(0, 160)),
      seeded: {
        startText: ${JSON.stringify(startText)},
        startPresent: ${JSON.stringify(startText)} ? bodyText.includes(${JSON.stringify(startText ?? "")}) : null,
        endText: ${JSON.stringify(endText)},
        endPresent: ${JSON.stringify(endText)} ? bodyText.includes(${JSON.stringify(endText ?? "")}) : null,
      },
      bodyTextHead: bodyText.slice(0, 1500),
    };
  })()`;
}

async function checkScroller(cdp, ledger, artifactDir, label, selector, options = {}) {
  const readExpr = `(() => {
    const matches = ${VISIBLE_MATCHES}(${JSON.stringify(selector)});
    const root = ${options.lastDialog ? "matches[matches.length - 1]" : "matches[0]"};
    if (!root) return { present:false };
    const host = root.matches('.n-scrollbar') ? root : (root.querySelector('.n-scrollbar') || root.closest('.n-scrollbar') || root);
    const el = host.querySelector('.n-scrollbar-container') || host;
    const rail = host.querySelector('.n-scrollbar-rail--vertical');
    const thumb = rail && rail.querySelector('.n-scrollbar-rail__scrollbar');
    const r = el.getBoundingClientRect(), rr = rail && rail.getBoundingClientRect(), tr = thumb && thumb.getBoundingClientRect();
    const hb = host.getBoundingClientRect(), cb = host.querySelector('.n-scrollbar-content');
    return { present:true, top:el.scrollTop, scrollH:el.scrollHeight, clientH:el.clientHeight,
      scrollW:el.scrollWidth, clientW:el.clientWidth, nativeW:el.offsetWidth-el.clientWidth,
      nativeH:el.offsetHeight-el.clientHeight, hostDisplay:getComputedStyle(host).display,
      hostIsolation:getComputedStyle(host).isolation, containerDisplay:getComputedStyle(el).display,
      containerFlex:getComputedStyle(el).flex, rect:{left:r.left,top:r.top,right:r.right,bottom:r.bottom,width:r.width,height:r.height},
      hostRect:{left:hb.left,top:hb.top,right:hb.right,bottom:hb.bottom,width:hb.width,height:hb.height},
      hostPadRight:parseFloat(getComputedStyle(host).paddingRight)||0,
      contentPadRight:cb?parseFloat(getComputedStyle(cb).paddingRight)||0:null,
      rail:rr?{left:rr.left,top:rr.top,right:rr.right,bottom:rr.bottom,width:rr.width,z:getComputedStyle(rail).zIndex}:null,
      thumb:tr?{left:tr.left,top:tr.top,right:tr.right,bottom:tr.bottom,width:tr.width,height:tr.height}:null,
      docW:document.documentElement.scrollWidth,viewW:innerWidth,viewH:innerHeight };
  })()`;
  try {
    await waitFor(() => cdp.eval(readExpr).then((r) => r.present && (!options.overflow || r.scrollH > r.clientH + 4)), `${label} scroller`, 30_000);
  } catch (error) {
    // 运行时超时必须记成**一条明确的失败检查**（否则报告会出现「27/27 全绿但步骤 FAIL」的误读），
    // 并把现场证据（DOM 快照 + 截图）落进 artifact，供下一轮判定根因。
    const snapshot = await cdp.eval(scrollerDiagnosticsExpr(selector, options)).catch((e) => ({ diagnosticsFailed: String(e && e.message ? e.message : e) }));
    ledger.add(`${label}: scroller present and overflowing`, false, snapshot);
    try { await shot(cdp, path.join(artifactDir, `${label}-timeout.png`)); } catch { /* 截图失败不掩盖主因 */ }
    try { fs.writeFileSync(path.join(artifactDir, `${label}-timeout.json`), JSON.stringify(snapshot, null, 2)); } catch { /* 同上 */ }
    throw new Error(`${error.message}; diagnostics=${JSON.stringify(snapshot).slice(0, 6000)}`);
  }
  const before = await cdp.eval(readExpr);
  ledger.add(`${label}: flex height chain is active`, before.hostDisplay === "flex" && before.containerDisplay === "flex" && before.hostIsolation === "isolate", before);
  ledger.add(`${label}: no unexpected horizontal scrollbar`, before.scrollW <= before.clientW + 1 && before.nativeW <= 1 && before.nativeH <= 1 && before.docW <= before.viewW + 1, before);
  await cdp.eval(`(() => { const m=${VISIBLE_MATCHES}(${JSON.stringify(selector)}); const h=${options.lastDialog ? "m[m.length-1]" : "m[0]"}; const e=h.querySelector('.n-scrollbar-container')||h; e.scrollTop=0; e.dispatchEvent(new Event('scroll',{bubbles:true})); })()`);
  await sleep(500);
  const first = await cdp.eval(readExpr);
  ledger.add(`${label}: first edge reachable`, first.top <= 1, first.top);
  if (options.startText) {
    const visible = await cdp.eval(`(() => { const root=document.querySelector(${JSON.stringify(selector)})||document; const e=[...root.querySelectorAll('*')].find(x=>x.children.length===0 && x.textContent.includes(${JSON.stringify(options.startText)})); if(!e)return false; const r=e.getBoundingClientRect(); const s=e.closest('.n-scrollbar-container'); if(!s)return false; const q=s.getBoundingClientRect(); return r.bottom<=q.bottom+1 && r.top>=q.top-1 && r.left>=q.left-1 && r.right<=q.right+1; })()`);
    ledger.add(`${label}: seeded head is visible`, visible, options.startText);
  }
  const point = await cdp.eval(`(() => { const m=${VISIBLE_MATCHES}(${JSON.stringify(selector)}); const h=${options.lastDialog ? "m[m.length-1]" : "m[0]"}; const e=h.querySelector('.n-scrollbar-container')||h; const r=e.getBoundingClientRect(); return {x:r.left+r.width/2,y:r.top+Math.min(r.height/2,160)}; })()`);
  await cdp.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: point.x, y: point.y, deltaX: 0, deltaY: 700 });
  await sleep(500);
  const wheeled = await cdp.eval(readExpr);
  ledger.add(`${label}: WebView2 wheel moves the real container`, wheeled.top > first.top + 80, { first: first.top, wheeled: wheeled.top });
  await cdp.eval(`(() => { const m=${VISIBLE_MATCHES}(${JSON.stringify(selector)}); const h=${options.lastDialog ? "m[m.length-1]" : "m[0]"}; const e=h.querySelector('.n-scrollbar-container')||h; e.scrollTop=e.scrollHeight; e.dispatchEvent(new Event('scroll',{bubbles:true})); })()`);
  await sleep(700);
  const last = await cdp.eval(readExpr);
  ledger.add(`${label}: last edge reachable`, Math.abs(last.top + last.clientH - last.scrollH) <= 3, { top: last.top, clientH: last.clientH, scrollH: last.scrollH });
  if (options.endText) {
    const visible = await cdp.eval(`(() => { const root=document.querySelector(${JSON.stringify(selector)})||document; const e=[...root.querySelectorAll('*')].find(x=>x.children.length===0 && x.textContent.includes(${JSON.stringify(options.endText)})); if(!e)return false; const r=e.getBoundingClientRect(); const s=e.closest('.n-scrollbar-container'); if(!s)return false; const q=s.getBoundingClientRect(); return r.bottom<=q.bottom+1 && r.top>=q.top-1 && r.left>=q.left-1 && r.right<=q.right+1; })()`);
    ledger.add(`${label}: seeded tail is visible`, visible, options.endText);
  }
  ledger.add(`${label}: rail/thumb geometry stays inside container`, railInsideHost(last), last);
  await shot(cdp, path.join(artifactDir, `${label.replaceAll(/[^a-z0-9_-]+/gi, "_")}.png`));
  return { before, first, wheeled, last };
}

async function clickButtonByTitle(cdp, titles) {
  const clicked = await cdp.eval(`(() => { const wanted=${JSON.stringify(titles)}; const b=[...document.querySelectorAll('button')].find(x=>wanted.includes(x.title) && x.getBoundingClientRect().width>0 && x.getBoundingClientRect().height>0 && getComputedStyle(x).visibility!=='hidden'); if(!b)return false; b.click(); return true; })()`);
  if (!clicked) throw new Error(`visible button not found by title: ${titles.join(" / ")}`);
}

async function openGroup(cdp, groupName) {
  await cdp.eval(`(() => { const row=[...document.querySelectorAll('[data-conv-row]')].find(x=>x.textContent.includes(${JSON.stringify(groupName)}) && x.getBoundingClientRect().width>0 && x.getBoundingClientRect().height>0); if(!row)throw new Error('seeded group row missing'); row.click(); })()`);
  await waitFor(() => cdp.eval(`document.body.innerText.includes(${JSON.stringify(groupName)}) && ${VISIBLE_MATCHES}('.vlist-no-anchor').length>0`), "group timeline", 45_000);
  await sleep(1000);
}

async function pageToSeededHead(cdp, selector, text, convId) {
  const read = `(() => {
    const hosts=${VISIBLE_MATCHES}(${JSON.stringify(selector)});
    const h=hosts[0]; if(!h)return {visible:false,reason:'no visible host',hostCount:0};
    const e=h.querySelector('.n-scrollbar-container')||h;
    const target=[...document.querySelectorAll('*')].find(x=>x.children.length===0 && x.textContent.includes(${JSON.stringify(text)}));
    const r=target?.getBoundingClientRect(), q=e.getBoundingClientRect();
    return {visible:!!target && target.closest('.n-scrollbar-container')===e && r.bottom<=q.bottom+1 && r.top>=q.top-1 && r.left>=q.left-1 && r.right<=q.right+1,
      hostCount:hosts.length,top:e.scrollTop,scrollH:e.scrollHeight,clientH:e.clientHeight,
      target:target?{top:r.top,bottom:r.bottom,left:r.left,right:r.right}:null,viewport:{top:q.top,bottom:q.bottom,left:q.left,right:q.right}};
  })()`;
  let state = await cdp.eval(read);
  if (!state.hostCount) throw new Error(`timeline has no visible host: ${JSON.stringify(state)}`);
  const point = await cdp.eval(`(() => { const h=${VISIBLE_MATCHES}(${JSON.stringify(selector)})[0]; const r=h.getBoundingClientRect(); return {x:r.left+r.width/2,y:r.top+Math.min(r.height/2,160)}; })()`);
  await cdp.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: point.x, y: point.y, deltaX: 0, deltaY: -700 });
  await sleep(200);
  const deadline = Date.now() + 30_000;
  while (Date.now() < deadline) {
    state = await cdp.eval(read);
    if (state.visible) return;
    const atTop = state.top <= 1;
    await cdp.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: point.x, y: point.y, deltaX: 0, deltaY: atTop ? 1 : -1200 });
    if (atTop) {
      await sleep(50);
      await cdp.send("Input.dispatchMouseEvent", { type: "mouseWheel", x: point.x, y: point.y, deltaX: 0, deltaY: -1201 });
    }
    await sleep(150);
  }
  let database;
  try {
    const count = await invoke(cdp, "get_message_count", { convId });
    const firstPage = await invoke(cdp, "get_messages", { convId, limit: 500, offset: 0 });
    database = { count, firstPageCount: firstPage.length, hasTarget: firstPage.some((m) => String(m.content).includes(text)), first: firstPage[0]?.content };
  } catch (error) { database = { error: String(error?.message ?? error) }; }
  const pageText = await cdp.eval("document.body.innerText.slice(0, 4000)");
  throw new Error(`timeline did not page back to seeded head ${text}: ${JSON.stringify({ state, database, pageText })}`);
}

async function closeTop(cdp) {
  await cdp.send("Input.dispatchKeyEvent", { type: "keyDown", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
  await cdp.send("Input.dispatchKeyEvent", { type: "keyUp", key: "Escape", code: "Escape", windowsVirtualKeyCode: 27 });
  await sleep(400);
}

async function captureInstanceDiagnostics(instances, artifactDir) {
  const captured = [];
  for (const inst of instances.filter(Boolean)) {
    const dir = path.join(artifactDir, `instance-${inst.instance}`);
    fs.mkdirSync(dir, { recursive: true });
    for (const key of ["stdout", "stderr"]) {
      const source = inst[key];
      if (source && fs.existsSync(source)) fs.copyFileSync(source, path.join(dir, path.basename(source)));
    }
    const logs = path.join(inst.dataRoot || path.dirname(inst.exe), "logs");
    if (fs.existsSync(logs)) {
      const logDir = path.join(dir, "logs");
      fs.mkdirSync(logDir, { recursive: true });
      for (const entry of fs.readdirSync(logs, { withFileTypes: true })) {
        if (!entry.isFile()) continue;
        const source = path.join(logs, entry.name);
        if (fs.statSync(source).size <= 5 * 1024 * 1024) fs.copyFileSync(source, path.join(logDir, entry.name));
      }
    }
    let process = "";
    try {
      process = powershell(`Get-Process -Id ${inst.pid} -ErrorAction SilentlyContinue | Select-Object Id,ProcessName,HasExited,ExitCode | ConvertTo-Json -Compress`);
    } catch (e) { process = String(e); }
    captured.push({ instance: inst.instance, pid: inst.pid, exited: inst.exited, exitCode: inst.exitCode, process, logs });
  }
  return captured;
}

async function runtimeSmoke(exeA, exeB, report, artifactDir, ledger) {
  const runRoot = fs.mkdtempSync(path.join(os.tmpdir(), "gosslan-ui-scroll-"));
  const instanceA = 1 + (process.pid % 500);
  const instanceB = instanceA + 1;
  let pa, pb, seeded;
  try {
    pa = await launch(exeA, runRoot, instanceA, 9561);
    pb = await launch(exeB, runRoot, instanceB, 9562);
    const portA = pa.cdpPort;
    const portB = pb.cdpPort;
    report.instances = [pa, pb];
    console.log("smoke: instances launched");
    const exited = report.instances.filter((inst) => inst.exited);
    if (exited.length) throw new Error(`smoke instance exited during startup: ${JSON.stringify(exited)}`);
    const [browserA, browserB] = await Promise.all([
      waitFor(() => fetch(`http://127.0.0.1:${portA}/json/version`).then((r) => r.json()).catch(() => null), "WebView2 A version endpoint", 30_000),
      waitFor(() => fetch(`http://127.0.0.1:${portB}/json/version`).then((r) => r.json()).catch(() => null), "WebView2 B version endpoint", 30_000),
    ]);
    report.cdpEndpoints = [browserA, browserB];
    report.webview2 = { ...(report.webview2 || {}), browser: browserA?.Browser, protocol: browserA?.["Protocol-Version"] };
    console.log("smoke: both WebView2 endpoints ready");
    ledger.add("both fixed WebView2 CDP endpoints respond", !!browserA?.Browser && !!browserB?.Browser, report.cdpEndpoints.map((b) => b?.Browser));
    if (process.env.GOSSLAN_WEBVIEW2_VERSION && ![browserA?.Browser, browserB?.Browser].every((version) => String(version || "").includes(process.env.GOSSLAN_WEBVIEW2_VERSION))) {
      throw new Error(`WebView2 version mismatch: wanted ${process.env.GOSSLAN_WEBVIEW2_VERSION}, got ${browserA?.Browser} / ${browserB?.Browser}`);
    }
    report.webview2Processes = [portA, portB].map((port) => powershell(`Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" | Where-Object { $_.CommandLine -like '*--remote-debugging-port=${port}*' } | Select-Object -First 1 -ExpandProperty CommandLine`));
    report.webview2Process = report.webview2Processes[0];
    const timeoutMs = num("GOSSLAN_SCROLL_TIMEOUT_MS", 600_000);
    const messageCount = num("GOSSLAN_SCROLL_MESSAGES", 140);
    const todoCount = num("GOSSLAN_SCROLL_TODOS", 72);
    const fileCount = num("GOSSLAN_SCROLL_FILES", 64);
    seeded = await seedPeer("F06-SCROLL-GROUP", messageCount, todoCount, fileCount, runRoot, timeoutMs, portA, portB);
    console.log("smoke: IPC seed complete");
    Object.assign(report, { groupId: seeded.group.id, deviceA: seeded.deviceA, deviceB: seeded.deviceB, seededFiles: seeded.seededFiles });
    const a = seeded.a;
    const [locations, locationsB] = await Promise.all([invoke(a, "get_log_locations"), invoke(seeded.b, "get_log_locations")]);
    report.dataLocations = [locations, locationsB];
    const isolatedDb = path.join(path.dirname(locations.dir), `gosslan-${instanceA}.db`);
    const isolatedDbB = path.join(path.dirname(locationsB.dir), `gosslan-${instanceB}.db`);
    report.isolatedDb = [isolatedDb, isolatedDbB];
    const insideThrowawayRoot = [locations.dir, locationsB.dir].every((p) => windowsPathIsWithin(runRoot, p));
    ledger.add("all app data stays inside the throwaway run directory", insideThrowawayRoot, [locations.dir, locationsB.dir]);
    ledger.add("both instances use separate database files", fs.existsSync(isolatedDb) && fs.existsSync(isolatedDbB) && isolatedDb !== isolatedDbB, report.isolatedDb);
    ledger.add("real IPC: distinct instance identities and group/file seeds", seeded.deviceA !== seeded.deviceB && seeded.seededFiles >= fileCount, { deviceA: seeded.deviceA, deviceB: seeded.deviceB, files: seeded.seededFiles });
    ledger.add("WebView2 runs with each isolated per-instance UDF", report.webview2Processes.every((command, i) => String(command || "").includes([pa, pb][i].userDataDir)), report.webview2Processes);
    // 2026-12-31：Naive UI 移除后，启动期不再有库注入的 <style> 来“顺便”触发
    // securitypolicyviolation；若仍只读 violations 数组，空数组会让这条 CSP 判据
    // 失去意义甚至恒假。这里由探针主动插一个内联 <style>，等事件落账后再判。
    const cspProbe = await a.eval(`(async () => {
      const before = window.__scrollSmoke.violations.length;
      const s = document.createElement('style');
      s.id = '__gosslan_csp_probe';
      s.textContent = '#__gosslan_csp_probe{color:red}';
      document.head.appendChild(s);
      for (let i = 0; i < 20 && window.__scrollSmoke.violations.length === before; i += 1) {
        await new Promise((resolve) => setTimeout(resolve, 25));
      }
      const added = window.__scrollSmoke.violations.slice(before);
      s.remove();
      return { added, total: window.__scrollSmoke.violations.length };
    })()`);
    report.cspProbe = cspProbe;
    const csp = await a.eval("window.__scrollSmoke.violations");
    report.cspViolations = csp;
    ledger.add("Tauri CSP blocks runtime inline style (not a dev empty policy)", csp.some((v) => String(v.directive).startsWith("style-src") && v.blocked === "inline"), csp.slice(0, 5));
    ledger.add("production boot has no frontend exception", (await a.eval("window.__scrollSmoke.errors")).length === 0, await a.eval("window.__scrollSmoke.errors"));
    const externalCss = await a.eval("[...document.styleSheets].filter(s=>s.href && /\\/assets\\/.*\\.css/.test(s.href)).length");
    ledger.add("production external dist CSS is loaded", externalCss > 0, externalCss);
    const resources = await a.eval("performance.getEntriesByType('resource').map(e=>e.name)");
    report.productionResources = resources;
    ledger.add("runtime resources come from dist, not Vite source", resources.length > 0 && resources.every((u) => !/\/(?:src|node_modules\/\.vite)\//.test(u) && !u.includes("@vite/client")), resources.slice(0, 12));

    await openGroup(a, "F06-SCROLL-GROUP");
    const timelineHead = "SCROLL-FILE-0000.txt";
    const timelineTail = `SCROLL-MSG-${String(messageCount - 1).padStart(4, "0")}`;
    await pageToSeededHead(a, ".vlist-no-anchor", timelineHead, `group:${seeded.group.id}`);
    await checkScroller(a, ledger, artifactDir, "long-session", ".vlist-no-anchor", { overflow: true, startText: timelineHead, endText: timelineTail });

    await clickButtonByTitle(a, ["Group Files", "群文件"]);
    const readFilesModal = () => a.eval(`(() => {
      const dialogs=${VISIBLE_MATCHES}('.gosslan-dialog-card');
      const scrollers=dialogs.flatMap(d=>[...d.querySelectorAll('.gosslan-os')]).filter(e=>{const r=e.getBoundingClientRect();return r.width>0&&r.height>0});
      return {ready:dialogs.some(d=>d.innerText.includes('SCROLL-FILE-0000.txt')),
        dialogs:dialogs.map(d=>{const r=d.getBoundingClientRect();return {text:d.innerText.slice(0,1200),rect:{left:r.left,top:r.top,right:r.right,bottom:r.bottom}}}),
        scrollers:scrollers.map(e=>{const r=e.getBoundingClientRect();return {top:e.scrollTop,scrollH:e.scrollHeight,clientH:e.clientHeight,rect:{left:r.left,top:r.top,right:r.right,bottom:r.bottom}}}),
        errors:window.__scrollSmoke?.errors??[],bodyText:document.body.innerText.slice(0,2000)};
    })()`);
    let filesModal;
    try {
      await waitFor(async () => (filesModal = await readFilesModal()).ready, "group files modal", 30_000);
    } catch (error) {
      throw new Error(`group files modal not ready: ${JSON.stringify(filesModal)}`);
    }
    try {
      await checkScroller(a, ledger, artifactDir, "group-files", ".gosslan-dialog-card .gosslan-os.max-h-80", { overflow: true, startText: `SCROLL-FILE-${String(fileCount - 1).padStart(4, "0")}.txt`, endText: "SCROLL-FILE-0000.txt" });
    } catch (error) {
      filesModal = await readFilesModal();
      throw new Error(`${error.message}; modal=${JSON.stringify(filesModal)}`);
    }
    const menuRow = await a.eval(`(() => {
      const host=${VISIBLE_MATCHES}('.gosslan-dialog-card .gosslan-os.max-h-80')[0];
      if(!host) return { ok:false, reason:'no visible group files scroller' };
      const vp=(host.querySelector('.n-scrollbar-container')||host).getBoundingClientRect();
      const row=[...host.querySelectorAll('.n-scrollbar-content > div')].find(x=>x.textContent.includes('SCROLL-FILE-0000.txt'));
      if(!row) return { ok:false, reason:'seeded tail row absent from the list' };
      const r=row.getBoundingClientRect();
      const top=Math.max(r.top,vp.top), bottom=Math.min(r.bottom,vp.bottom), left=Math.max(r.left,vp.left), right=Math.min(r.right,vp.right);
      if(bottom-top<8||right-left<24) return { ok:false, reason:'target row is not inside the scroller viewport', row:{left:r.left,top:r.top,right:r.right,bottom:r.bottom}, viewport:{left:vp.left,top:vp.top,right:vp.right,bottom:vp.bottom} };
      return { ok:true, x:Math.round(left+24), y:Math.round(top+(bottom-top)/2), row:{left:r.left,top:r.top,right:r.right,bottom:r.bottom}, viewport:{left:vp.left,top:vp.top,right:vp.right,bottom:vp.bottom} };
    })()`);
    const menuCount = () => a.eval(`[...document.querySelectorAll('.gosslan-menu')].filter(x=>x.getBoundingClientRect().width>0).length`);
    const menuDump = () => a.eval(`({ menus:[...document.querySelectorAll('.gosslan-menu')].map(x=>{const q=x.getBoundingClientRect();return {w:q.width,h:q.height,state:x.dataset.state??null}}), rows:[...document.querySelectorAll('.gosslan-dialog-card .gosslan-os.max-h-80 .n-scrollbar-content > div')].length, errors:(window.__scrollSmoke?.errors??[]).slice(0,5) })`);
    if (!menuRow.ok) {
      ledger.add("nested overlay is not clipped by the modal/window", false, menuRow);
    } else {
      let menuVia = "cdp-right-click";
      await a.send("Input.dispatchMouseEvent", { type: "mouseMoved", x: menuRow.x, y: menuRow.y });
      await a.send("Input.dispatchMouseEvent", { type: "mousePressed", button: "right", buttons: 2, clickCount: 1, x: menuRow.x, y: menuRow.y });
      await a.send("Input.dispatchMouseEvent", { type: "mouseReleased", button: "right", buttons: 0, clickCount: 1, x: menuRow.x, y: menuRow.y });
      let opened = false;
      try { await waitFor(menuCount, "menu after real right-click", 5_000); opened = true; } catch { opened = false; }
      if (!opened) {
        // 退到本仓**真实支持**的键盘唤起（`onContextMenu`：clientX/Y 全 0 ⇒ 按行矩形定位）。
        // 走哪条路记进 payload，不静默替换 —— 否则"鼠标右键打不开"这类回归会被键盘路径永久掩盖。
        menuVia = "keyboard-path-contextmenu";
        await a.eval(`(() => { const host=${VISIBLE_MATCHES}('.gosslan-dialog-card .gosslan-os.max-h-80')[0]; const row=host&&[...host.querySelectorAll('.n-scrollbar-content > div')].find(x=>x.textContent.includes('SCROLL-FILE-0000.txt')); if(!row)throw new Error('target row vanished before the keyboard fallback'); row.dispatchEvent(new MouseEvent('contextmenu',{bubbles:true,cancelable:true})); })()`);
        try { await waitFor(menuCount, "nested file context menu", 10_000); }
        catch (error) { throw new Error(`${error.message}: ${JSON.stringify({ menuRow, menuVia, ...(await menuDump()) })}`); }
      }
      const menuRect = () => a.eval(`(() => { const e=[...document.querySelectorAll('.gosslan-menu')].find(x=>x.getBoundingClientRect().width>0); if(!e)return null; const r=e.getBoundingClientRect(); return {left:r.left,top:r.top,right:r.right,bottom:r.bottom,viewW:innerWidth,viewH:innerHeight,z:getComputedStyle(e).zIndex}; })()`);
      // Floating UI 的第一帧把 popper 摆在 (0,0) 再贴到锚点：只等"有宽度"会量到那一帧，
      // 读数就成了 {left:0,top:-156}（实测），而截图里菜单是正常贴在光标处的。
      // 所以判据量的是**贴稳之后**的矩形：连续两次读数完全一致才算落位。
      let prevMenu = null;
      let menu;
      try {
        menu = await waitFor(async () => { const now = await menuRect(); const settled = now && prevMenu && JSON.stringify(now) === JSON.stringify(prevMenu); prevMenu = now; return settled ? now : false; }, "nested file context menu position settled", 10_000);
      } catch (error) {
        throw new Error(`${error.message}: ${JSON.stringify({ menuRow, menuVia, lastRect: prevMenu, ...(await menuDump()) })}`);
      }
      ledger.add("nested overlay is not clipped by the modal/window", menu.left >= 0 && menu.top >= 0 && menu.right <= menu.viewW + 1 && menu.bottom <= menu.viewH + 1 && Number(menu.z) >= 70, { ...menu, menuVia, menuRow });
      await shot(a, path.join(artifactDir, "nested-file-menu.png"));
    }
    await closeTop(a); await closeTop(a);

    report.shortResize = await resizeMainWindow(a, pa.pid, 360, 640);
    try {
      await waitFor(() => a.eval("document.documentElement.classList.contains('is-mobile') && innerWidth<=767 && innerHeight<=700"), "short desktop window/mobile layout", 20_000);
    } catch (error) {
      throw new Error(`${error.message}: ${JSON.stringify({ resize: report.shortResize, inner: await a.eval("({w:innerWidth,h:innerHeight,dpr:devicePixelRatio,mobile:document.documentElement.classList.contains('is-mobile')})") })}`);
    }
    report.shortWindow = await a.eval("({width:innerWidth,height:innerHeight,mobile:document.documentElement.classList.contains('is-mobile')})");
    await clickButtonByTitle(a, ["Group Tasks", "群任务"]);
    await waitFor(() => a.eval(`${VISIBLE_MATCHES}('[data-todo-row]').length>0`), "embedded task board", 45_000);
    // 首次进入群任务会自动弹出「帮助」弹窗（BaseModal，窄窗移动布局下为整页形态）。它是模态层，
    // 盖在列表上会吃掉真实滚轮事件（2026-12-17 实测：截图确认帮助弹窗铺满 360×640 视口，
    // 下方列表的 wheel 判据读到 first=0 wheeled=0）。这里先按用户路径确认它以弹窗形态出现并关掉，
    // 再验证任务列表本身的滚动 —— 不是把弹窗绕过或预写 seen。
    const helpDialogOpen = () =>
      a.eval(`${VISIBLE_MATCHES}('[role=dialog]').some(d => !!d.querySelector('#group-tasks-help-card'))`);
    let helpOpened = false;
    try {
      await waitFor(helpDialogOpen, "group tasks first-run help dialog", 10_000);
      helpOpened = true;
    } catch {
      /* 下方 ledger 明确记录，不静默跳过 */
    }
    ledger.add("group tasks first-run help opens as dialog", helpOpened, { helpOpened });
    if (helpOpened) {
      await closeTop(a);
      await waitFor(async () => !(await helpDialogOpen()), "group tasks help dialog closed", 5_000);
    }
    await checkScroller(a, ledger, artifactDir, "task-board-short-window", ".gosslan-dialog-page .gosslan-os", { overflow: true, startText: `SCROLL-TODO-${String(todoCount - 1).padStart(4, "0")}`, endText: "SCROLL-TODO-0000" });
    await a.eval(`(() => { const b=${VISIBLE_MATCHES}('[data-todo-row]')[0]?.querySelector('button'); if(!b)throw new Error('todo row button missing'); b.click(); })()`);
    await waitFor(() => a.eval(`${VISIBLE_MATCHES}('[role=dialog]').length>=2`), "nested task detail", 15_000);
    // 第二层详情有入场过渡。2026-12-31 在 360x642 下实测：刚出现时读到的 rect 会比落定态
    // 多出约 8px 底部溢出（截图与落定后的滚动判据都显示卡片最终在视口内）——若立刻读几何会
    // 把动画中间态误报成越界。这里与“嵌套菜单等落定再量”同一口径：连续两次读数相同才判。
    const dialogRects = () => a.eval(`${VISIBLE_MATCHES}('[role=dialog]').map(e=>{const r=e.getBoundingClientRect();return {left:r.left,top:r.top,right:r.right,bottom:r.bottom,viewW:innerWidth,viewH:innerHeight,scrollH:e.scrollHeight,clientH:e.clientHeight}})`);
    let priorDialogRects = null;
    const dialogs = await waitFor(async () => {
      const now = await dialogRects();
      const settled = priorDialogRects && JSON.stringify(now) === JSON.stringify(priorDialogRects);
      priorDialogRects = now;
      return settled ? now : false;
    }, "nested task detail geometry settled", 5_000);
    ledger.add("short window: nested task detail remains inside viewport", dialogs.length >= 2 && dialogs.every((r) => r.left >= -1 && r.top >= -1 && r.right <= r.viewW + 1 && r.bottom <= r.viewH + 1), dialogs);
    await checkScroller(a, ledger, artifactDir, "task-detail-short-window", "[role=dialog]", { overflow: true, lastDialog: true });
    await shot(a, path.join(artifactDir, "nested-task-detail.png"));
    report.notRun = [
      "Android/iOS soft-keyboard inset and physical keyboard occlusion (Windows desktop has no mobile keyboard)",
      "physical high-resolution/line-mode mouse wheel (CDP mouseWheel is pixel mode only)",
      "Windows ARM64 runtime and multi-monitor DPI",
    ];
    await resizeMainWindow(a, pa.pid, 1000, 680);
  } finally {
    console.log("smoke: stopping instances");
    if (seeded) { seeded.a.close(); seeded.b.close(); }
    await stopInstance(pa); await stopInstance(pb);
    console.log("smoke: capturing diagnostics");
    report.diagnostics = await captureInstanceDiagnostics([pa, pb], artifactDir);
    console.log("smoke: cleaning temp directory");
    const cleanup = spawnSync("cmd.exe", ["/d", "/s", "/c", `rd /s /q "${runRoot}"`], {
      windowsHide: true, encoding: "utf8", timeout: 30_000,
    });
    if (cleanup.error || cleanup.status !== 0) console.log(`smoke temp cleanup deferred: ${cleanup.error?.message || `exit ${cleanup.status}`}`);
  }
}

class Ledger {
  constructor() { this.checks = []; }
  add(name, ok, actual) {
    this.checks.push({ name, ok: !!ok, actual });
    console.log(`${ok ? "PASS" : "FAIL"} ${name}${ok ? "" : ` :: ${JSON.stringify(actual)}`}`);
  }
}

async function main() {
  if (SELF) {
    const count = runStaticSelfProof();
    console.log(`PASS static/structural self-proof: ${count}/${count} controls (negative examples + wiring)`);
    return;
  }
  if (process.platform !== "win32") {
    console.log("NOT RUN: Windows WebView2 GUI smoke requires windows-latest or a Windows desktop session.");
    console.log("Run npm run test:ui-scroll:win:selfproof for the platform-independent negative controls.");
    process.exitCode = 2;
    return;
  }
  const artifactDir = path.join(ROOT, `test-results/ui-scroll-win/run-${new Date().toISOString().replaceAll(/[:.]/g, "-")}`);
  fs.mkdirSync(artifactDir, { recursive: true });
  const exeA = process.env.GOSSLAN_SCROLL_EXE_A || path.join(artifactDir, "smoke-a.exe");
  const exeB = process.env.GOSSLAN_SCROLL_EXE_B || path.join(artifactDir, "smoke-b.exe");
  const ledger = new Ledger();
  const report = {
    status: "NOT RUN", platform: process.platform, node: process.version, exe: [exeA, exeB],
    checks: ledger.checks, notRun: [],
  };
  try {
    if (!process.env.GOSSLAN_SCROLL_EXE_A || !process.env.GOSSLAN_SCROLL_EXE_B) {
      const [configA, configB] = writeSmokeConfigs(artifactDir);
      report.smokeConfigs = [configA, configB].map((file) => ({ file, sha256: sha256(file) }));
      if (!process.env.GOSSLAN_SCROLL_EXE_A) buildSmokeExe(configA, exeA);
      if (!process.env.GOSSLAN_SCROLL_EXE_B) buildSmokeExe(configB, exeB);
    }
    const problems = [...validateProductionArtifacts({ exe: exeA }), ...validateProductionArtifacts({ exe: exeB })];
    if (problems.length) throw new Error(`production artifact preflight failed:\n- ${problems.join("\n- ")}`);
    report.exeSha256 = [sha256(exeA), sha256(exeB)];
    ledger.add("dual smoke builds produce distinct executables", report.exeSha256[0] !== report.exeSha256[1], report.exeSha256);
    report.distIndexSha256 = sha256(path.join(ROOT, "dist/index.html"));
    report.distAssets = fs.readdirSync(path.join(ROOT, "dist/assets")).sort().map((f) => ({ file: f, sha256: sha256(path.join(ROOT, "dist/assets", f)) }));
    report.csp = JSON.parse(fs.readFileSync(path.join(ROOT, "src-tauri/tauri.conf.json"), "utf8")).app.security.csp;
    const version = powershell(`(Get-Item -LiteralPath '${exeA.replaceAll("'", "''")}').VersionInfo.FileVersion`);
    report.webview2 = { fileVersion: version };
    await runtimeSmoke(exeA, exeB, report, artifactDir, ledger);
    report.status = ledger.checks.every((c) => c.ok) ? "PASS" : "FAIL";
  } catch (e) {
    report.status = "FAIL"; report.error = e.stack || String(e);
    console.error(`FAIL ${report.error}`);
    process.exitCode = 1;
  } finally {
    fs.writeFileSync(path.join(artifactDir, "report.json"), JSON.stringify(report, null, 2) + "\n");
    console.log(`${report.status}: ${ledger.checks.filter((c) => c.ok).length}/${ledger.checks.length} checks; report=${path.join(artifactDir, "report.json")}`);
    if (report.status !== "PASS") process.exitCode = 1;
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href) await main();
