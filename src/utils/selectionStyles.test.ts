/**
 * 选中态与窗口聚焦态的唯一口径（2026-12-11 Apple 标准批次）。
 *
 * 背景：暗色下 `--gosslan-list-active`（#2e2f31）曾与面板/浮层底（#2e2f31）同值，
 * 选中行等于不存在；修完 @ 列表后还有 4 处同类。现在统一为 macOS 语义：
 *   · 窗口聚焦 ⇒ accent 实底 + on-primary（HIG focus-and-selection）；
 *   · 窗口失焦 ⇒ 中性选中（list-active），与 macOS 侧栏一致。
 * 本文件把「语义类 + 两态切换 + 各调用点」一起钉住；改坏任何一处都会红。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { contrastRatio } from "./color.ts";
import { parseTokenScopes, resolveToken } from "./tokenContrast.ts";

const root = join(import.meta.dirname, "..");
const styleCss = readFileSync(join(root, "style.css"), "utf8");
const bootSrc = readFileSync(join(root, "boot/boot.ts"), "utf8");


const rowSources = {
  conversation: readFileSync(join(root, "components/conversation/ConversationListItem.vue"), "utf8"),
  friend: readFileSync(join(root, "components/conversation/FriendListItem.vue"), "utf8"),
  list: readFileSync(join(root, "components/ConversationList.vue"), "utf8"),
  search: readFileSync(join(root, "components/search/ChatSearchDialog.vue"), "utf8"),
  favorite: readFileSync(join(root, "components/FavoritePanel.vue"), "utf8"),
  share: readFileSync(join(root, "components/SharePanel.vue"), "utf8"),
};

function cssRule(selector: string): string {
  const at = styleCss.indexOf(selector);
  assert.ok(at >= 0, `style.css 里找不到 ${selector} —— 语义类被删/改名了`);
  const open = styleCss.indexOf("{", at);
  const close = styleCss.indexOf("}", open);
  return styleCss.slice(open + 1, close);
}

test("选中语义类：聚焦 accent、失焦中性，颜色都走 token", () => {
  const active = cssRule(".gosslan-row-selected {");
  // 2026-12-11 用户实测：整行 accent 实底在亮/暗里都太突兀（自定义主题色下更像色板）。
  // 改成「中性选中底 + 3px accent 引导条」：文字保持正常层级色，识别靠条与底色。
  assert.ok(active.includes("var(--gosslan-list-active)"), "选中底必须是中性 list-active");
  assert.ok(active.includes("var(--gosslan-list-active-text)"), "选中文字用 list-active-text（契约 ≥4.5:1）");
  assert.ok(active.includes("inset 3px 0 0 var(--gosslan-accent-ink)"), "必须有 3px accent 引导条提供非文字线索");
  assert.ok(!active.includes("var(--gosslan-primary-active)"), "不许再用整行 accent 实底（用户实测太突兀）");

  const inactive = cssRule("html.app-window-inactive .gosslan-row-selected {");
  assert.ok(inactive.includes("box-shadow: none"), "失焦选中去掉引导条（macOS 侧栏的纯中性选中）");
  assert.ok(!inactive.includes("primary"), "失焦态不许留 accent 痕迹");
});

test("暗色 list-active 必须能从面板/浮层底里分辨出来（这就是原 bug 的形状）", () => {
  const scopes = parseTokenScopes(styleCss);
  const dark = scopes.dark;
  const light = scopes.light;
  const active = resolveToken("--gosslan-list-active", dark)!;
  const panel = resolveToken("--gosslan-panel", dark)!;
  const float = resolveToken("--gosslan-surface-float", dark)!;
  const toHex = (c: { r: number; g: number; b: number }) => {
    const [r, g, b] = [c.r, c.g, c.b].map((n) => Math.round(n).toString(16).padStart(2, "0"));
    return `#${r}${g}${b}`;
  };
  for (const [name, bg] of [
    ["panel", panel],
    ["surface-float", float],
  ] as const) {
    const ratio = contrastRatio(toHex(active), toHex(bg));
    // 失焦选中是**刻意安静**的一档（聚焦时是 accent 实底）；这里守的是"不能退回 1.00:1 的隐形"。
    assert.ok(ratio >= 1.2, `暗色失焦选中行 vs ${name} 只有 ${ratio.toFixed(2)}:1（< 1.2:1 等于没选中）`);
  }
  // 亮色不回归：light 的选中行对面板仍有可辨差异（2026-12-11 之前就成立，值不改）。
  const lightRatio = contrastRatio(
    toHex(resolveToken("--gosslan-list-active", light)!),
    toHex(resolveToken("--gosslan-panel", light)!),
  );
  assert.ok(lightRatio >= 1.1, `亮色选中行 vs 面板只剩 ${lightRatio.toFixed(2)}:1`);
});

test("所有选中行都走唯一语义类，不许再各写 list-active 背景", () => {
  for (const [name, src] of Object.entries(rowSources)) {
    assert.ok(src.includes("gosslan-row-selected"), `${name} 的选中行没接语义类`);
  }
  // 反例自证：把唯一语义类换回旧写法，扫描器必须抓到（否则这条是空转）。
  const gutted = rowSources.search.replaceAll("gosslan-row-selected", "bg-[var(--gosslan-list-active)]");
  assert.notEqual(gutted, rowSources.search);
  assert.ok(!gutted.includes("gosslan-row-selected"), "反例 fixture 没换掉语义类");

  // 正树：组件里不允许再出现 list-active 的背景工具类（@ 列表的强调色在上一批已改）。
  for (const [name, src] of Object.entries(rowSources)) {
    assert.ok(
      !src.includes("bg-[var(--gosslan-list-active)]"),
      `${name} 还在用 list-active 当选中底 ⇒ 暗色下与浮层同色，
       必须改成 gosslan-row-selected（窗口聚焦/失焦两态由 CSS 统一）`,
    );
  }
});

test("Windows 高对比：选中/菜单键盘焦点交给系统 Highlight 色", () => {
  const forced = styleCss.slice(styleCss.indexOf("@media (forced-colors: active)"));
  assert.ok(forced.includes(".gosslan-row-selected"), "高对比下选中行必须有系统色分支");
  assert.ok(forced.includes("HighlightText"), "高对比下选中文字必须用系统 HighlightText");
  assert.ok(forced.includes(".gosslan-menu-item:focus-visible"), "高对比下菜单键盘焦点也要走系统色");
});

test("窗口聚焦态：所有窗口都装一次，失焦时才切 html 类", () => {
  assert.ok(bootSrc.includes("installWindowFocusState()"), "boot.ts 没装窗口聚焦态");
  const at = bootSrc.indexOf("export function installWindowFocusState()");
  assert.ok(at >= 0, "找不到 installWindowFocusState 实现");
  const body = bootSrc.slice(at, bootSrc.indexOf("\n}", at));
  assert.ok(body.includes('classList.toggle("app-window-inactive"'), "必须切 html 的 app-window-inactive");
  assert.ok(body.includes("document.hasFocus()"), "判定必须用 document.hasFocus()");
  assert.ok(
    bootSrc.indexOf("installWindowFocusState();") > bootSrc.indexOf("createWindowApp"),
    "必须在 createWindowApp 入口安装（五个窗口共用同一处）",
  );
  // 安装点在 createWindowApp 体内（事件监听只该有一份）。
  const createAt = bootSrc.indexOf("export function createWindowApp");
  const mountAt = bootSrc.indexOf("installWindowFocusState();");
  const createEnd = bootSrc.indexOf("\n}", createAt);
  assert.ok(mountAt > createAt && mountAt < createEnd, "安装点必须落在 createWindowApp 内");
});
