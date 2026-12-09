import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  contrastRatio,
  hexToRgb,
  mixHex,
  SELECTION_MIN_SURFACE_CONTRAST,
  SELECTION_MIN_TEXT_CONTRAST,
  SELECTION_MIX_PERCENT,
  selectionColor,
} from "./color.ts";
import { CHAT_PRESETS, resolveChatColors } from "./chatStyle.ts";

const read = (...parts: string[]) => readFileSync(join(import.meta.dirname, "..", ...parts), "utf8");

/**
 * 代码卡片的两套底色。刻意从源码里抠而不是 import `previewMetrics`：
 * 那个模块用了 `@/` 别名，`node --test` 加载不了（同 `chatStyle.test.ts` 顶部的说明）。
 * 抠不到就直接红 —— 别拿两份硬编码的色值互相"对账"。
 */
const CODE_SURFACES = (() => {
  const src = read("utils", "previewMetrics.ts");
  const m = /CODE_SURFACE = \{ dark: "(#[0-9a-fA-F]{6})", light: "(#[0-9a-fA-F]{6})" \}/.exec(src);
  assert.ok(m, "previewMetrics.ts 里找不到 CODE_SURFACE 字面量 —— 判据锚点要跟着改");
  return { dark: m[1], light: m[2] };
})();

/**
 * 主题色样本：设置页 6 个预置 + 默认蓝 + 极亮/极暗（取色器允许用户选纯白、纯黑）。
 * 矩阵必须覆盖它们：换主题色不该再出现「某个颜色下选中看不见」。
 */
const THEME_COLORS = [
  "#2f6bff",
  "#00b578",
  "#ff6b35",
  "#8b5cf6",
  "#e53e3e",
  "#0ea5e9",
  "#f59e0b",
  "#ffffff",
  "#000000",
];

/**
 * 2026-12-09 用户实测：亮色 + 紫色主题下，在自己的气泡里拖选一段文字，选中色与气泡同色相、
 * 几乎看不见。根因不是「没写 ::selection」，而是全局那条「主题色 30%」叠在**主题色实底**气泡上。
 *
 * 这条矩阵把「每一套聊天预设 × 亮/暗 × 每个主题色」都真算一遍，两个目标同时判：
 * ① 选区与气泡底 ≥1.5（看得见）；② 选区与正文 ≥3.0（读得清）。
 * 只要有一种组合退回原来的同色相叠色，这里就红。
 */
test("选区矩阵：聊天预设 × 亮暗 × 主题色，选中范围与正文都达标", () => {
  for (const preset of CHAT_PRESETS) {
    for (const dark of [false, true]) {
      for (const themeColor of THEME_COLORS) {
        const colors = resolveChatColors(preset.key, themeColor, dark);
        const tag = `${preset.key}/${dark ? "dark" : "light"}/${themeColor}`;
        for (const [bg, ink, side] of [
          [colors.mineBubble, colors.mineText, "mine"],
          [colors.otherBubble, colors.otherText, "other"],
        ]) {
          // 走真实调用口径：组件把主题色一起传进来（浅灰气泡上优先用主题色那层）。
          const sel = selectionColor(bg, ink, themeColor);
          const surface = contrastRatio(sel, bg);
          const text = contrastRatio(ink, sel);
          assert.ok(
            surface >= SELECTION_MIN_SURFACE_CONTRAST,
            `${tag} ${side}：选中区与气泡底只有 ${surface.toFixed(2)}:1 ⇒ 看不出选中了哪一段`,
          );
          assert.ok(
            text >= SELECTION_MIN_TEXT_CONTRAST,
            `${tag} ${side}：选中后正文只有 ${text.toFixed(2)}:1 ⇒ 选完反而读不清`,
          );
        }
      }
    }
  }
});

/** 代码卡片两套底色（亮/暗）同样要过这条尺子：语法色不可预知，至少保证选中区本身可辨。 */
test("代码卡片：亮/暗两套底色上的选中区都拉得开", () => {
  for (const [tone, bg] of Object.entries(CODE_SURFACES)) {
    const sel = selectionColor(bg);
    assert.ok(
      contrastRatio(sel, bg) >= SELECTION_MIN_SURFACE_CONTRAST,
      `代码卡片 ${tone}：选中区与底色只有 ${contrastRatio(sel, bg).toFixed(2)}:1`,
    );
  }
});

/**
 * 反例自证：**旧配方**（主题色 30% 叠在主题色实底气泡上）必须真的不达标，
 * 否则上面那条矩阵守的是别的东西 —— 用户报的那个症状就复现不出来了。
 */
test("反例自证：主题色 30% 叠在同色相实底气泡上确实看不见", () => {
  const bg = resolveChatColors("theme", "#8b5cf6", false).mineBubble;
  const legacy = mixHex(bg, hexToRgb("#8b5cf6"), 0.3);
  assert.ok(
    contrastRatio(legacy, bg) < SELECTION_MIN_SURFACE_CONTRAST,
    "旧配方居然达标 ⇒ 反例不再成立，用户报的「看不清」复现不出来，矩阵盯错了对象",
  );
  const now = selectionColor(bg, "#ffffff", "#8b5cf6");
  assert.ok(
    contrastRatio(now, bg) >= SELECTION_MIN_SURFACE_CONTRAST,
    "新配方在同一种气泡上没有把选中区拉开",
  );
});

/**
 * 接线：颜色算出来没人用等于没修。三处必须同时成立：
 *  · 气泡（文本/卡片）把自己的实色写进 inline `--bubble-selection`；
 *  · 代码卡片同样写；
 *  · style.css 的 `.msg-shell ::selection` 铺这个变量，且**全局兜底那条仍在**
 *    （面板、输入框、全文弹窗没有这个变量，不能连它们一起弄丢）。
 */
test("选区颜色的接线：气泡/代码卡片 inline 赋值 + CSS 只负责铺", () => {
  const display = read("composables", "useMessageDisplay.ts");
  const codeBubble = read("components", "message", "MessageCodeBubble.vue");
  const css = read("style.css");

  assert.match(display, /"--bubble-selection":\s*selectionColor\(/, "文本气泡没有写 --bubble-selection");
  assert.match(
    display,
    /vars\["--bubble-selection"\]\s*=\s*selectionColor\(/,
    "自己的卡片（长文本/文件/合并）没有写 --bubble-selection",
  );
  assert.match(codeBubble, /'--bubble-selection':\s*selectionInk/, "代码卡片没有写 --bubble-selection");
  assert.match(
    css,
    /\.msg-shell ::selection\s*{[^}]*background:\s*var\(--bubble-selection,/,
    "style.css 没有气泡内的选区覆盖规则（或没吃 --bubble-selection）",
  );
  assert.match(
    css,
    /::selection\s*{[^}]*background:\s*color-mix\(\s*in srgb,\s*var\(--gosslan-primary\)\s*30%/,
    "全局兜底 ::selection 被删了 ⇒ 面板/输入框/全文弹窗的选中态没人管",
  );
  // 比例只有一份口径：常量与 style.css 的 30% 必须同值，改一边不能静默漂。
  assert.ok(
    css.includes(`var(--gosslan-primary) ${SELECTION_MIX_PERCENT}%`),
    `style.css 的全局选区比例与 SELECTION_MIX_PERCENT(${SELECTION_MIX_PERCENT}) 不一致`,
  );

  // 正控：把 inline 赋值砍掉，第一条必须当场红。
  const gutted = display.replace('"--bubble-selection": selectionColor(', '"--bubble-selection-x": selectionColor(');
  assert.notEqual(gutted, display, "变异没落进去 ⇒ 锚点写法变了");
  assert.doesNotMatch(gutted, /"--bubble-selection":\s*selectionColor\(/, "砍掉赋值后仍然命中 ⇒ 判据在空集上恒绿");
});
