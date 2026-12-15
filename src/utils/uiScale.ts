/**
 * 界面缩放（Apple 标准的"文字/界面大小"能力；桌面等价于浏览器缩放）。
 *
 * 为什么不是"只调字号 token"：本仓字号是 px 语义档，单独调字号会让行高/图标/命中区不同步；
 * 缩放整个 WebView 与 macOS「显示设置 → 更大文字」及浏览器 ⌘+/− 的心智一致，
 * 且所有窗口（主窗/设置/日志/预览/待办）一起生效。
 *
 * 纯函数住这里（可测）；真正调用 Tauri/写 DOM 的在 `uiScaleRuntime.ts`。
 * 档位：90–200%。默认 100%。键盘：⌘/Ctrl +/−/0（聊天字号改到 ⌘/Ctrl+⌥ +/−）。
 */
export const UI_SCALE_LEVELS = [90, 100, 110, 125, 150, 175, 200] as const;
export type UiScalePercent = (typeof UI_SCALE_LEVELS)[number];

export const UI_SCALE_STORAGE_KEY = "gosslan.uiScale";
export const UI_SCALE_DEFAULT: UiScalePercent = 100;

export function isUiScalePercent(v: unknown): v is UiScalePercent {
  return typeof v === "number" && (UI_SCALE_LEVELS as readonly number[]).includes(v);
}

/** 存储值 → 合法档位；非法/缺失一律回默认（100%）。 */
export function parseUiScale(raw: string | null | undefined): UiScalePercent {
  const n = raw == null ? NaN : Number.parseInt(raw, 10);
  return isUiScalePercent(n) ? n : UI_SCALE_DEFAULT;
}

/** 百分比 → WebView zoom factor（1 = 100%）。 */
export function uiScaleFactor(percent: UiScalePercent): number {
  return percent / 100;
}

/**
 * 该平台是否支持应用级界面缩放。
 *
 * 移动端（Android / iOS）不开放整页缩放：CSS zoom 在 Android WebView 上已被原型证伪，
 * 原生缩放桥接不在本轮范围（产品决定：移动端隐藏入口、忽略旧持久值、保留字体大小设置）。
 * 入参用对象而不是布尔，是为了让调用方显式传平台身份（`isMobilePlatform`），
 * 不要误传布局形态 `app.isMobile`。
 */
export function uiScaleSupported(p: { mobile: boolean }): boolean {
  return !p.mobile;
}

/** 上下调一档，夹在首末档（到边界原地不动）。 */
export function stepUiScale(current: UiScalePercent, dir: 1 | -1): UiScalePercent {
  const idx = UI_SCALE_LEVELS.indexOf(current);
  const next = UI_SCALE_LEVELS[Math.min(UI_SCALE_LEVELS.length - 1, Math.max(0, idx + dir))];
  return next ?? current;
}

/** 菜单/文案展示用（不参与计算）。 */
export function uiScaleLabel(percent: UiScalePercent): string {
  return `${percent}%`;
}
