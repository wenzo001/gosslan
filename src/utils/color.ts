// 颜色工具：hex/HSL 解析、感知亮度与 WCAG 对比度；主题色的派生阶梯由 themePalette 在 OKLCH 里求解。

import { seedTokens } from "./themePalette.ts";

export function hexToRgb(hex: string): [number, number, number] {
  let h = hex.replace("#", "").trim();
  if (h.length === 3) h = h.split("").map((c) => c + c).join("");
  const n = parseInt(h || "3370ff", 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

export function rgba(hex: string, alpha: number): string {
  const [r, g, b] = hexToRgb(hex);
  return `rgba(${r}, ${g}, ${b}, ${alpha})`;
}

/** 与 mix 同逻辑，但返回 hex（可继续参与后续混合链）。 */
export function mixHex(hex: string, target: [number, number, number], ratio: number): string {
  const [r, g, b] = hexToRgb(hex);
  const ch = (v: number, t: number) => {
    const n = Math.round(v + (t - v) * ratio);
    return Math.max(0, Math.min(255, n)).toString(16).padStart(2, "0");
  };
  return `#${ch(r, target[0])}${ch(g, target[1])}${ch(b, target[2])}`;
}

/** 感知亮度（0-255），用于把颜色压/提到目标亮度而非固定比例混合。 */
export function luma(hex: string): number {
  const [r, g, b] = hexToRgb(hex);
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** 全局兜底选区的着色比例：与 style.css 顶层 `::selection` 的 30% **同值**。 */
export const SELECTION_MIX_PERCENT = 30;

/** 选区与底色的最低对比度：低于这个数，「选中了哪一段」就看不出来（用户 2026-12-09 的原始症状）。 */
export const SELECTION_MIN_SURFACE_CONTRAST = 1.5;

/** 选区与正文的最低对比度：选中之后字还得读得清（AA 正文 4.5 对背景叠色放宽到 3.0）。 */
export const SELECTION_MIN_TEXT_CONTRAST = 3.0;

/** 逐档加深/提亮的候选比例：先试最轻的一档，够用就不再加浓。 */
const SELECTION_MIX_STEPS = [0.3, 0.4, 0.5, 0.6, 0.7] as const;

/**
 * 气泡内 `::selection` 的**实色**（写在气泡根的 `--bubble-selection` 上，见 style.css）。
 *
 * 为什么需要（用户 2026-12-09）：「亮色主题 + 紫色，选中正文哪一段看不清」。
 * 全局选区是 `color-mix(主题色 30%, transparent)`，而亮色下自己的气泡本身就是
 * **主题色实底**（accent 实色 + 白字）—— 同色相叠同色相，选中范围几乎消失。
 *
 * 判据不是"深浅拍脑袋"，而是对三种基准色（主题色 / 黑 / 白）× 五档浓度逐格试算，
 * 取**第一个同时满足**「与底色拉得开（≥1.5）」和「与正文拉得开（≥3.0）」的组合：
 *  · 主题色还能拉开时优先用它（浅灰气泡上是一层主题色，最像"应用自己的选中色"）；
 *  · 同色相气泡（亮色 accent 实底）主题色无效 ⇒ 落到黑/白；
 *  · 深灰气泡压暗拉不开 ⇒ 自动改提亮；
 *  · 全都达不到时取分数最高的一档（宁可低一点，也不能没有）。
 *
 * 文字颜色不跟着变（CSS 里 `color: inherit`），所以正文对比度由这一层算准。
 *
 * 调用方：`useMessageDisplay`（文本气泡 / 卡片）与 `MessageCodeBubble`（代码卡片底色）。
 */
export function selectionColor(bg: string, ink?: string, themeColor?: string): string {
  // 没有正文色时（代码卡片：语法色五花八门）取与底色对比更强的那一端当「正文」，
  // 保证选中后不会正好把最常见的那一档字色压到看不见。
  const text =
    ink ??
    (contrastRatio("#ffffff", bg) >= contrastRatio("#000000", bg) ? "#ffffff" : "#000000");
  const bases = themeColor ? [themeColor, "#000000", "#ffffff"] : ["#000000", "#ffffff"];
  let best = bg;
  let bestScore = -1;
  for (const base of bases) {
    const rgb = hexToRgb(base);
    for (const ratio of SELECTION_MIX_STEPS) {
      const sel = mixHex(bg, rgb, ratio);
      // 两个目标同时要：与底色拉得开（看得见选中）、与正文拉得开（还读得清）。
      // 取两者归一化后的较小值 —— 任何一项不达标，这个候选就不该赢。
      const score = Math.min(
        contrastRatio(sel, bg) / SELECTION_MIN_SURFACE_CONTRAST,
        contrastRatio(text, sel) / SELECTION_MIN_TEXT_CONTRAST,
      );
      if (score >= 1) return sel;
      if (score > bestScore + 1e-9) {
        bestScore = score;
        best = sel;
      }
    }
  }
  return best;
}


/**
 * 把颜色朝 target 混合到指定亮度（双向：提亮/压暗都支持）。
 * 原来只做"朝暗压"——但微信式浅底需要"朝白提"到目标 luma，方向搞反了 ratio 会变负。
 * 通用公式：resultLuma = from*(1-r) + to*r  →  r = (targetLuma - from) / (to - from)
 * ratio 不在 [0,1] 范围内说明朝 target 方向走达不到，原样返回。
 */
export function mixToLuma(hex: string, target: [number, number, number], targetLuma: number): string {
  const from = luma(hex);
  const to = 0.2126 * target[0] + 0.7152 * target[1] + 0.0722 * target[2];
  if (Math.abs(from - targetLuma) < 0.5) return hex;
  const ratio = (targetLuma - from) / (to - from);
  if (ratio < 0 || ratio > 1) return hex;
  return mixHex(hex, target, ratio);
}

/**
 * 按 HSL 派生：保留色相，只调明度（并可给饱和度设上限）。
 * 用途：把主题色派生成「浅底 + 同色相深字」——直接混白/混黑会掉饱和发灰，
 * HSL 里只动 L 才能保住色相的鲜度。
 */
export function adjustHsl(hex: string, opts: { l?: number; sMax?: number }): string {
  const [h, s, l] = toHsl(hex);
  return hslToHex(h, opts.sMax !== undefined ? Math.min(s, opts.sMax) : s, opts.l ?? l);
}

/** hex → HSL：h 为 0-360，s / l 为 0-1。 */
export function toHsl(hex: string): [number, number, number] {
  const [r255, g255, b255] = hexToRgb(hex);
  const r = r255 / 255;
  const g = g255 / 255;
  const b = b255 / 255;
  const max = Math.max(r, g, b);
  const min = Math.min(r, g, b);
  const l = (max + min) / 2;
  const d = max - min;
  if (d === 0) return [0, 0, l];
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
  let h: number;
  if (max === r) h = (g - b) / d + (g < b ? 6 : 0);
  else if (max === g) h = (b - r) / d + 2;
  else h = (r - g) / d + 4;
  return [h * 60, s, l];
}

/** HSL → hex：h 为 0-360，s / l 为 0-1。 */
export function hslToHex(h: number, s: number, l: number): string {
  const c = (1 - Math.abs(2 * l - 1)) * s;
  const hp = (((h % 360) + 360) % 360) / 60;
  const x = c * (1 - Math.abs((hp % 2) - 1));
  let r = 0;
  let g = 0;
  let b = 0;
  if (hp < 1) [r, g, b] = [c, x, 0];
  else if (hp < 2) [r, g, b] = [x, c, 0];
  else if (hp < 3) [r, g, b] = [0, c, x];
  else if (hp < 4) [r, g, b] = [0, x, c];
  else if (hp < 5) [r, g, b] = [x, 0, c];
  else [r, g, b] = [c, 0, x];
  const m = l - c / 2;
  const ch = (v: number) =>
    Math.max(0, Math.min(255, Math.round((v + m) * 255)))
      .toString(16)
      .padStart(2, "0");
  return `#${ch(r)}${ch(g)}${ch(b)}`;
}

function relLuminance(hex: string): number {
  const [r, g, b] = hexToRgb(hex).map((v) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

/** WCAG 对比度（1-21）：正文要求 ≥ 4.5 才达 AA。 */
export function contrastRatio(a: string, b: string): number {
  const la = relLuminance(a);
  const lb = relLuminance(b);
  const [hi, lo] = la > lb ? [la, lb] : [lb, la];
  return (hi + 0.05) / (lo + 0.05);
}

/**
 * 把主题色与字体注入 CSS 变量。
 *
 * 强调色**不再直接写用户原值**：用户可以在取色器里选纯白/纯黑/荧光色，固定混色比例
 * 会派生出"白底白字"。现在交给 `seedTokens` 在 OKLCH 里求解（APCA + WCAG 双约束；
 * 算法与阈值见 docs/design-language/theme-contrast.md；首屏脚本是同一算法的第二份实现）。
 *
 * `dark` 必须传当前实际外观：亮/暗的最差底色与推进方向不同，写的是**当前模式**的那一套
 * 内联值。外观切换时 `useAppStore.applyDarkNow()` 会重跑本函数，因此不需要往 <style> 里塞两套。
 */
export function applyTheme(color: string, fontFamily: string, dark = false) {
  const root = document.documentElement;
  const vars = seedTokens(color, dark ? "dark" : "light");
  for (const [name, value] of Object.entries(vars)) root.style.setProperty(name, value);
  // 默认档不在 JS 里抄一份兜底栈：清掉内联，让 style.css 的 --gosslan-font-family 生效
  //（首屏脚本与骨架走的是同一个 token ⇒ 两边不可能再算出两个不同的"系统默认"）。
  if (fontFamily) root.style.setProperty("--gosslan-font-family", fontFamily);
  else root.style.removeProperty("--gosslan-font-family");
}
