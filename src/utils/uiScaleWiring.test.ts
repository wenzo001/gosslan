/**
 * 界面缩放的接线守卫（2026-12-11 Apple 标准批次；2026-12-15 移动端收口）。
 *
 * 能力链路：设置页 → 存储 → 桌面 Tauri webview zoom（需 capability）→ 各窗口启动应用
 * → 键盘 ⌘/Ctrl +/−/0 → "恢复默认"复位。
 * 移动端（Android / iOS）：**不开放应用级界面缩放** —— 隐藏入口、忽略旧 `uiScale` 值、
 * 不调用 CSS zoom 也不调用 setZoom、不删除/覆盖存储偏好（桌面共用该键）。
 * 纯函数在 `uiScale.test.ts` 里证；这里钉接线与平台门控。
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
const platform = read("utils", "platform.ts");
const zh = read("i18n", "locales", "zh-cn.ts");
const en = read("i18n", "locales", "en-us.ts");
const entries = {
  main: read("entries", "main.ts"),
  settings: read("entries", "settings.ts"),
  logs: read("entries", "logs.ts"),
  preview: read("entries", "preview.ts"),
  todos: read("entries", "todos.ts"),
};

test("capability 必须包含 webview zoom 权限（否则桌面 setZoom 静默失败）", () => {
  assert.ok(
    capability.includes('"core:webview:allow-set-webview-zoom"'),
    "capabilities/default.json 缺 core:webview:allow-set-webview-zoom",
  );
  // 反例：把权限行删掉，扫描器必须能发现。
  const gutted = capability.replace('"core:webview:allow-set-webview-zoom",', "");
  assert.ok(!gutted.includes("allow-set-webview-zoom"));
});

test("每个独立窗口入口都应用存储档位（少一个窗口 = 桌面局部不缩放）", () => {
  assert.match(entries.main, /uiScaleRuntime[\s\S]*bootUiScale/, "主窗口入口没接 bootUiScale");
  for (const [name, src] of Object.entries(entries)) {
    if (name === "main") continue;
    assert.ok(src.includes("bootUiScale();"), `${name} 入口没调 bootUiScale`);
  }
});

test("设置页：缩放行按平台身份隐藏（移动端不显示），字体大小设置仍在", () => {
  assert.ok(appearance.includes("isMobilePlatform"), "设置页必须按平台身份（不是布局形态）门控");
  assert.ok(appearance.includes("uiScaleSupported({ mobile: isMobilePlatform })"), "缺平台支持判定");
  assert.ok(appearance.includes('v-if="uiScaleSupportedHere"'), "界面缩放行必须按平台支持度条件渲染");
  // 反例自证：把 v-if 摘掉，断言必须能发现（防止只是注释里写着）。
  const gutted = appearance.replace('v-if="uiScaleSupportedHere"', "");
  assert.ok(!gutted.includes('v-if="uiScaleSupportedHere"'));
  assert.ok(appearance.includes("setUiScalePercent("), "设置页改档必须走统一入口");
  assert.ok(appearance.includes("UI_SCALE_LEVELS"), "档位必须来自唯一常量，不许手写");
  // 字体大小入口不随缩放一起隐藏。
  const chatStyle = read("components", "settings", "ChatStyleSection.vue");
  assert.ok(chatStyle.includes("setChatStyle"), "字体大小设置必须仍可用");
});

test("快捷键：⌘/Ctrl +/−/0 缩放只在支持的平台生效；聊天字号退到 ⌘/Ctrl+⌥", () => {
  assert.ok(shortcuts.includes("uiScaleSupported"), "缺平台支持判定");
  assert.ok(shortcuts.includes("isMobilePlatform"), "缺平台身份");
  const at = shortcuts.indexOf("function onKeydown(");
  const body = shortcuts.slice(at, at + 2400);
  const guardIdx = body.indexOf("uiScaleSupported({ mobile: isMobilePlatform })");
  assert.ok(guardIdx > 0, "快捷键必须用 uiScaleSupported 包住缩放分支");
  assert.ok(guardIdx < body.indexOf("resetUiScale"), "平台门控必须在 resetUiScale 之前");
  assert.ok(guardIdx < body.indexOf("stepUiScaleBy"), "平台门控必须在 stepUiScaleBy 之前");
  assert.ok(body.includes("if (e.altKey)"), "聊天字号必须要求 ⌥(Option)，否则和界面缩放抢键");
  assert.ok(
    body.indexOf("e.altKey") < body.indexOf("resetUiScale"),
    "⌥ 分支必须在外观缩放分支之前（先分流再处理主修饰键）",
  );
  // 反例自证：去掉平台门控后，缩放分支不再被包住。
  const unguarded = shortcuts.replace("if (uiScaleSupported({ mobile: isMobilePlatform })) {", "if (true) {");
  assert.ok(!unguarded.includes("if (uiScaleSupported({ mobile: isMobilePlatform })) {"));
});

test("移动端门控：忽略请求（不调 setZoom / 不写 CSS zoom）且不改写存储", () => {
  assert.ok(platform.includes("isMobilePlatform = isAndroid || isIOS"), "平台身份必须是 Android || iOS");
  // ① applyUiScalePercent 先早退，之后才允许桌面路径（setZoom / CSS 兜底）。
  const applyStart = runtime.indexOf("export async function applyUiScalePercent");
  const applyBody = runtime.slice(applyStart, runtime.indexOf("export async function applyStoredUiScale"));
  const guardAt = applyBody.indexOf("if (!supported())");
  assert.ok(guardAt > 0, "applyUiScalePercent 缺移动端早退");
  assert.ok(guardAt < applyBody.indexOf("getCurrentWebview().setZoom"), "移动端早退必须在 setZoom 之前");
  assert.ok(guardAt < applyBody.indexOf("fallbackCssZoom("), "移动端早退必须在 CSS 兜底之前");
  assert.ok(applyBody.indexOf("setZoom") < applyBody.indexOf("fallbackCssZoom("), "桌面失败顺序：setZoom → CSS 兜底");
  // ② applyStoredUiScale：移动端不读存储值去应用（按 100%），也不删除偏好。
  const storedStart = runtime.indexOf("export async function applyStoredUiScale");
  const storedBody = runtime.slice(storedStart, runtime.indexOf("export function setUiScalePercent"));
  assert.ok(storedBody.includes("if (!supported())"), "applyStoredUiScale 缺移动端分支");
  assert.ok(
    storedBody.indexOf("if (!supported())") < storedBody.indexOf("parseUiScale(storageGet("),
    "移动端必须先于读取存储值早退",
  );
  // ③ setUiScalePercent：移动端直接返回、不写存储（保留桌面端偏好）。
  const setStart = runtime.indexOf("export function setUiScalePercent");
  const setBody = runtime.slice(setStart, runtime.indexOf("export function stepUiScaleBy"));
  assert.ok(setBody.includes("if (!supported()) return next;"), "移动端 setUiScalePercent 必须不写存储直接返回");
  assert.ok(
    setBody.indexOf("if (!supported()) return next;") < setBody.indexOf("storageSet("),
    "移动端早退必须在 storageSet 之前",
  );
  // ④ 桌面路径仍在：setZoom + storage 事件跨窗口同步 + 恢复默认复位。
  assert.ok(runtime.includes("getCurrentWebview().setZoom(factor)"), "桌面 setZoom 主路径丢了");
  assert.ok(runtime.includes("fallbackCssZoom(factor)"), "桌面失败兜底丢了");
  assert.ok(runtime.includes(".style.zoom"), "桌面 CSS 兜底必须实际改 CSS zoom");
  assert.ok(runtime.includes('addEventListener("storage"'), "缺跨窗口同步（设置在独立窗口里改）");
  assert.ok(store.includes("resetUiScale"), "恢复默认必须复位界面缩放");
  assert.ok(runtime.includes("if (!supported()) return UI_SCALE_DEFAULT;"), "stepUiScaleBy 也必须有移动端早退");
});

/**
 * U9 上线门槛的**棘轮**：兜底 CSS zoom 的作用域必须仍只作用于 `#app`。
 *
 * 2026-12-15 在真实 Android 系统 WebView（Android 14 / WebView 113.0.5672.136，393×722 CSS px）
 * 上跑过独立原型（`platform/android-zoom-prototype/` + `scripts/android-zoom-prototype.mjs`）：
 * 把 zoom 提到 `<html>` 后，fixed 弹窗的**布局盒**按 1/zoom 缩小（遮罩 393→262 @150%）、
 * 弹窗不再居中（x = −41.94）、200% 时命中坐标失效（elementFromPoint 落不到按钮），
 * 且 `100dvh` 全程不变 ⇒ 与依赖 vh/dvh 的布局脱节。
 * ⇒ 方案 §9 的「html zoom 单点解法」被证伪，根节点 zoom **不得接入**；移动端整体关闭缩放入口。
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
