/**
 * 界面缩放的接线守卫（2026-12-11 Apple 标准批次）。
 *
 * 能力链路很长：设置页 → 存储 → Tauri webview zoom（需 capability）→ 各窗口启动应用
 * → 键盘 ⌘/Ctrl +/−/0 → "恢复默认"复位。任何一环漏接，界面上都只是"点了没反应"。
 * 纯函数在 `uiScale.test.ts` 里证；这里钉接线与兜底路径。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const root = join(import.meta.dirname, "..");
const read = (...p: string[]) => readFileSync(join(root, ...p), "utf8");
const capability = read("..", "src-tauri", "capabilities", "default.json");
const runtime = read("utils", "uiScaleRuntime.ts");
const appearance = read("components", "settings", "AppearanceSection.vue");
const shortcuts = read("composables", "useShortcuts.ts");
const store = read("stores", "useAppStore.ts");
const zh = read("i18n", "locales", "zh-cn.ts");
const en = read("i18n", "locales", "en-us.ts");
const entries = {
  main: read("entries", "main.ts"),
  settings: read("entries", "settings.ts"),
  logs: read("entries", "logs.ts"),
  preview: read("entries", "preview.ts"),
  todos: read("entries", "todos.ts"),
};

test("capability 必须包含 webview zoom 权限（否则 setZoom 静默失败）", () => {
  assert.ok(
    capability.includes('"core:webview:allow-set-webview-zoom"'),
    "capabilities/default.json 缺 core:webview:allow-set-webview-zoom",
  );
  // 反例：把权限行删掉，扫描器必须能发现。
  const gutted = capability.replace('"core:webview:allow-set-webview-zoom",', "");
  assert.ok(!gutted.includes("allow-set-webview-zoom"));
});

test("每个独立窗口入口都应用存储档位（少一个窗口 = 局部不缩放）", () => {
  assert.match(entries.main, /uiScaleRuntime[\s\S]*bootUiScale/, "主窗口入口没接 bootUiScale");
  for (const [name, src] of Object.entries(entries)) {
    if (name === "main") continue;
    assert.ok(src.includes("bootUiScale();"), `${name} 入口没调 bootUiScale`);
  }
});

test("设置页有界面大小行，且走 setUiScalePercent", () => {
  assert.ok(appearance.includes("settings.appearance.uiScale"), "设置页缺界面大小行");
  assert.ok(appearance.includes("setUiScalePercent("), "设置页没走统一写入口");
  assert.ok(appearance.includes("UI_SCALE_LEVELS"), "档位必须来自唯一常量，不许手写");
});

test("键盘：⌘/Ctrl +/−/0 是界面缩放；聊天字号退到 ⌘/Ctrl+⌥", () => {
  assert.ok(shortcuts.includes("resetUiScale"), "⌘/Ctrl+0 必须复位界面缩放");
  assert.ok(shortcuts.includes("stepUiScaleBy"), "⌘/Ctrl +/− 必须逐档缩放");
  const at = shortcuts.indexOf("function onKeydown(");
  const body = shortcuts.slice(at, at + 1600);
  assert.ok(body.includes("if (e.altKey)"), "聊天字号必须要求 ⌥(Option)，否则和界面缩放抢键");
  assert.ok(
    body.indexOf("e.altKey") < body.indexOf("resetUiScale"),
    "⌥ 分支必须在外观缩放分支之前（先分流再处理主修饰键）",
  );
});

test("兜底与复位：Android 走 CSS zoom、恢复默认回 100%", () => {
  assert.ok(runtime.includes("isAndroid"), "缺 Android 分支");
  assert.ok(runtime.includes("fallbackCssZoom"), "缺 CSS zoom 兜底");
  assert.ok(runtime.includes(".style.zoom"), "兜底必须实际改 CSS zoom");
  assert.ok(runtime.includes('addEventListener("storage"'), "缺跨窗口同步（设置在独立窗口里改）");
  assert.ok(store.includes("resetUiScale"), "恢复默认必须复位界面缩放");
  // 反例：删掉全部兜底调用，扫描器必须发现。
  const gutted = runtime.replaceAll("fallbackCssZoom(factor);", "");
  assert.notEqual(gutted, runtime);
  assert.ok(!gutted.includes("fallbackCssZoom(factor);"));
});

/**
 * U9 上线门槛的**棘轮**：兜底 CSS zoom 的作用域必须仍只作用于 `#app`。
 *
 * 2026-12-15 在真实 Android 系统 WebView（Android 14 / WebView 113.0.5672.136，393×722 CSS px）
 * 上跑过独立原型（`platform/android-zoom-prototype/` + `scripts/android-zoom-prototype.mjs`）：
 * 把 zoom 提到 `<html>` 后，fixed 弹窗的**布局盒**按 1/zoom 缩小（遮罩 393→262 @150%）、
 * 弹窗不再居中（x = −41.94）、200% 时命中坐标失效（elementFromPoint 落不到按钮），
 * 且 `100dvh` 全程不变 ⇒ 与依赖 vh/dvh 的布局脱节。
 * ⇒ 方案 §9 的「html zoom 单点解法」被证伪，根节点 zoom **不得接入**；退路要另做设计。
 */
test("U9 门槛：兜底 CSS zoom 仍只作用于 #app（根节点 zoom 未通过 Android WebView 原型）", () => {
  assert.ok(
    runtime.includes('getElementById("app")'),
    "兜底 zoom 的作用域必须仍是 #app（根节点 zoom 在 Android WebView 上被原型证伪）",
  );
  assert.ok(
    !runtime.includes("document.documentElement"),
    "根节点 zoom 未经重新评审不得接入：Android WebView 原型已证伪（几何/命中/dvh 全线不成立）",
  );
  // 反例自证：把作用域换成 documentElement，守卫必须发现。
  const flipped = runtime.replace('document.getElementById("app")', "document.documentElement");
  assert.ok(flipped.includes("document.documentElement"));
  assert.ok(!flipped.includes('getElementById("app")'));
});

test("文案中英同步", () => {
  for (const [name, src] of [["zh", zh], ["en", en]] as const) {
    assert.match(src, /"settings\.appearance\.uiScale":\s*"[^"]+"/, `${name} 缺界面大小标题`);
    assert.match(src, /"settings\.appearance\.uiScale\.desc":\s*"[^"]+"/, `${name} 缺界面大小说明`);
  }
});
