// 聊天显示样式：预设配色（可读性优先）与字号档位。
// 本机偏好持久化（后端 settings.chat_style），同时经 ChatStyle 消息广播给
// 已连接节点：对方设备持久化后按「我的偏好」渲染我发出的消息气泡。

import { adjustHsl, contrastRatio, hslToHex, luma, mixHex, mixToLuma, toHsl } from "./color.ts";

export interface ChatPresetColors {
  mineBubble: string;
  mineText: string;
  otherBubble: string;
  otherText: string;
}

export interface ChatPreset {
  key: string;
  /** i18n 字典 key（如 "chatStyle.preset.classic"），由组件 `t(label)` 翻译显示。 */
  label: string;
  light: ChatPresetColors;
  dark: ChatPresetColors;
}

/** 气泡配色预设：每套均通过明暗双主题下的正文对比度检查（≥ 4.5:1）。
 *  "theme"（跟随主题）为默认：颜色运行时按主题色派生（resolveChatColors），
 *  表中 light/dark 仅作为回退值。
 *  亮色统一采用微信式浅底深字（对方气泡同为浅底，靠色相区分归属）；
 *  暗色统一为实底白字（同 iOS/Telegram 风格，微信暗色也用实底）。 */
export const CHAT_PRESETS: ChatPreset[] = [
  {
    key: "theme",
    label: "chatStyle.preset.theme",
    light: { mineBubble: "#bbd2ef", mineText: "#06182d", otherBubble: "#aab5c2", otherText: "#0f172a" },
    dark: { mineBubble: "#1d4ed8", mineText: "#ffffff", otherBubble: "#1e293b", otherText: "#e2e8f0" },
  },
  {
    key: "classic",
    label: "chatStyle.preset.classic",
    light: { mineBubble: "#bbd2ef", mineText: "#06182d", otherBubble: "#aab5c2", otherText: "#1f2937" },
    dark: { mineBubble: "#1d4ed8", mineText: "#ffffff", otherBubble: "#252e3b", otherText: "#e5e7eb" },
  },
  {
    key: "mint",
    label: "chatStyle.preset.mint",
    light: { mineBubble: "#a4ead0", mineText: "#092a1e", otherBubble: "#aab5c2", otherText: "#1f2937" },
    dark: { mineBubble: "#065f46", mineText: "#ecfdf5", otherBubble: "#252e3b", otherText: "#e5e7eb" },
  },
  {
    key: "amber",
    label: "chatStyle.preset.amber",
    light: { mineBubble: "#eccaae", mineText: "#2d1806", otherBubble: "#aab5c2", otherText: "#1f2937" },
    dark: { mineBubble: "#9a3412", mineText: "#fff7ed", otherBubble: "#252e3b", otherText: "#e5e7eb" },
  },
  {
    key: "celadon",
    label: "chatStyle.preset.celadon",
    light: { mineBubble: "#a4eae1", mineText: "#092a26", otherBubble: "#aab5c2", otherText: "#1f2937" },
    dark: { mineBubble: "#115e59", mineText: "#f0fdfa", otherBubble: "#252e3b", otherText: "#e5e7eb" },
  },
  {
    key: "rose",
    label: "chatStyle.preset.rose",
    light: { mineBubble: "#f1c4dc", mineText: "#2d061a", otherBubble: "#aab5c2", otherText: "#1f2937" },
    dark: { mineBubble: "#9d174d", mineText: "#fdf2f8", otherBubble: "#252e3b", otherText: "#e5e7eb" },
  },
  {
    key: "slate",
    label: "chatStyle.preset.slate",
    light: { mineBubble: "#bed1f0", mineText: "#17191c", otherBubble: "#aab5c2", otherText: "#374151" },
    dark: { mineBubble: "#374151", mineText: "#f9fafb", otherBubble: "#1f2937", otherText: "#d1d5db" },
  },
];

export const CHAT_FONT_SIZES = [
  { key: "xs", label: "chatStyle.fontSize.xs", px: 12 },
  { key: "sm", label: "chatStyle.fontSize.sm", px: 13 },
  { key: "md", label: "chatStyle.fontSize.md", px: 14 },
  { key: "lg", label: "chatStyle.fontSize.lg", px: 16 },
  { key: "xl", label: "chatStyle.fontSize.xl", px: 18 },
] as const;

export type FontSizeKey = (typeof CHAT_FONT_SIZES)[number]["key"];

/** 移动端默认字号：iOS Body 档 16px（桌面端仍用 14px 的 `md`）。 */
export const MOBILE_DEFAULT_FONT_SIZE: FontSizeKey = "lg";
/** 移动端用户可调下限：14px（`md`），再小就不符合 HIG 正文可读性。 */
export const MOBILE_MIN_FONT_SIZE: FontSizeKey = "md";

/** 本机聊天样式偏好（持久化 & 广播）。 */
export interface ChatStyleConfig {
  preset: string;
  fontSize: FontSizeKey;
}

export const DEFAULT_CHAT_STYLE: ChatStyleConfig = { preset: "theme", fontSize: "md" };

/** 平台相关默认值：移动端 16px，桌面端 14px。 */
export function defaultChatStyle(mobile: boolean): ChatStyleConfig {
  return { preset: DEFAULT_CHAT_STYLE.preset, fontSize: mobile ? MOBILE_DEFAULT_FONT_SIZE : DEFAULT_CHAT_STYLE.fontSize };
}

/** 该字号在档位表里的下标（未知值按下限处理）。 */
export function fontSizeIndex(size: FontSizeKey): number {
  const i = CHAT_FONT_SIZES.findIndex((f) => f.key === size);
  return i >= 0 ? i : CHAT_FONT_SIZES.findIndex((f) => f.key === DEFAULT_CHAT_STYLE.fontSize);
}

/** 把移动端字号夹到可调下限（桌面端原样返回）。 */
export function clampFontSize(size: FontSizeKey, mobile: boolean): FontSizeKey {
  if (!mobile) return size;
  const min = fontSizeIndex(MOBILE_MIN_FONT_SIZE);
  return fontSizeIndex(size) < min ? MOBILE_MIN_FONT_SIZE : size;
}

/** 字号口径迁移版本号（v1）。调用方用持久化标记保证这个版本只迁移一次。 */
export const CHAT_STYLE_FONT_MIGRATION_VERSION = 1;

/**
 * 存量字号迁移（v1，仅移动端；桌面端原样返回）。
 *
 *   · 旧默认 `md`（14px）→ 新默认 `lg`（16px）；
 *   · 低于移动端下限的 `xs`（12px）/ `sm`（13px）→ `md`（14px）；
 *   · 用户已手动调到 `lg`（16px）/ `xl`（18px）的保持不动。
 *
 * ⚠️ 这个映射**不能反复套用**：12px 第一遍会落到 14px，第二遍又会被当成
 * "旧默认 14"抬到 16px。调用方必须用带版本号的标记位保证只跑一次
 * （`useAppStore` 读 `CHAT_STYLE_FONT_MIGRATION_VERSION` 判断）。
 */
export function migrateChatStyleFontSize(style: ChatStyleConfig, mobile: boolean): ChatStyleConfig {
  if (!mobile) return style;
  const next: Partial<Record<FontSizeKey, FontSizeKey>> = { xs: "md", sm: "md", md: "lg" };
  const fontSize = next[style.fontSize] ?? style.fontSize;
  return fontSize === style.fontSize ? style : { ...style, fontSize };
}

export function findPreset(key: string | undefined | null): ChatPreset {
  return CHAT_PRESETS.find((p) => p.key === key) ?? CHAT_PRESETS[0];
}

/** 暗色画布色（与 .dark 下的 --gosslan-bg 一致）：自己的气泡朝它压暗，融入夜色。 */
const DARK_BG_RGB: [number, number, number] = [15, 23, 42];
/** 纯黑：只降亮度不改色相，用于把过亮的白字压成柔和的浅色。 */
const BLACK_RGB: [number, number, number] = [0, 0, 0];
/** 暗色下自己气泡的目标亮度（0-255）：亮色实底在深背景上刺眼，压到这个档位。 */
const DARK_MINE_BUBBLE_LUMA = 74;
/** 暗色下自己气泡文字的目标亮度：纯白 #ffffff 在暗底上过曝，压一档更耐看。 */
const DARK_MINE_TEXT_LUMA = 212;
/** 亮色下对方气泡＝浅冷灰，按不透明 chat/list 画布定值。
 *  与己方 accent 实底的分离、对两档画布的对比与文字可读性，
 *  都由 `tokenContrast.test.ts` 直接读取真实 token 验证。
 *  1.3 这条护栏要的是**可归属性**，不是"能看见一点灰"。 */
const LIGHT_OTHER_BUBBLE = "#aab5c2";

/**
 * 暗色下柔化「我的气泡」：气泡压暗并混入深色画布，文字同步去掉纯白。
 * 只处理自己发出的气泡（对方气泡本身已是深色，不动）。
 * 已经够暗的气泡（如石墨灰）mixToLuma 会原样返回，不会被压得消失。
 */
function softenMineForDark(c: ChatPresetColors): ChatPresetColors {
  return {
    ...c,
    mineBubble: mixToLuma(c.mineBubble, DARK_BG_RGB, DARK_MINE_BUBBLE_LUMA),
    mineText: mixToLuma(c.mineText, BLACK_RGB, DARK_MINE_TEXT_LUMA),
  };
}



/** 亮色「accent 实底 + 白字」：白字对比 ≥ **4.8** 的主题色原样返回；
 *  不够深的（琥珀/天蓝/绿）保持色相与饱和、只压明度到刚好达标，不掺灰也不换色相。
 *  ⚠️ 门槛取 4.8 而不是 4.5：@mention 高亮色要在同一实底上再取 ≥4.5，
 *  若气泡底与白字只剩 4.50，任何带色相的高亮都到不了 4.5（只剩纯白可选），
 *  所以给实底留 0.3 的余量。用户要的是 accent 实色，而 #f59e0b 这类亮 accent
 *  白字只有 2.2，不改明度就只能连 AA 一起放弃。守卫在 `chatStyle.test.ts`。 */
function solidAccentForWhite(themeColor: string): string {
  const min = 4.8;
  if (contrastRatio("#ffffff", themeColor) >= min) return themeColor;
  const [h, s, l0] = toHsl(themeColor);
  let l = l0;
  let out = themeColor;
  while (l > 0.12 && contrastRatio("#ffffff", out) < min) {
    l = Math.max(0.12, l - 0.02);
    out = hslToHex(h, s, l);
  }
  return out;
}

/**
 * 解析某预设的实际气泡配色。"theme" 预设按主题色运行时派生：
 * 亮色/暗色都是**主题色实底 + 白字**（用户 2026-11-06「4 可以」：
 * 单聊无头像列 + 自己气泡 accent 实色白字）；暗色再走 softenMineForDark 压暗。
 * 对方气泡 = 浅灰底 + 深字（亮色）/ 深灰底 + 浅字（暗色）。
 */
export function resolveChatColors(key: string, themeColor: string, dark: boolean): ChatPresetColors {
  const preset = findPreset(key);
  if (preset.key !== "theme") return dark ? softenMineForDark(preset.dark) : preset.light;

  // 亮色：accent 实底 + 白字。
  // 白字对比度不总是够（例如琥珀 #f59e0b 白字只有 2.2），所以保持色相/饱和、
  // 只把明度压到「白字 ≥ 4.5」为止；原本就够深的主题色（默认蓝）原样不动。
  const light: ChatPresetColors = {
    mineBubble: solidAccentForWhite(themeColor),
    mineText: "#ffffff",
    otherBubble: LIGHT_OTHER_BUBBLE,
    otherText: "#0f172a",
  };
  // 暗色：主题色实底 + 白字，再走柔化压暗。
  const darkBase: ChatPresetColors = {
    mineBubble: themeColor,
    mineText: "#ffffff",
    otherBubble: "#1e293b",
    otherText: "#e2e8f0",
  };
  return dark ? softenMineForDark(darkBase) : light;
}

/** 语气色（danger / warning）在亮暗两档的实值；与 `style.css` 的 token 同值，测试会对账。
 *  注意 warning 这里对应的是**图标档** `--gosslan-warning-ink`；文字档另有
 *  `--gosslan-warning-text-ink`（2026-11-08 求解器重算后与图标档同值 #724200 / #ffc690）。
 *  2026-11-08 起 `--gosslan-danger-ink` 也由求解器统一重算（亮 #950023 / 暗 #ffc2c0），
 *  这里跟着搬 —— 两处不一致时 chatStyle.test.ts 的"逐值相等"会红。 */
export const UI_TONE_INKS = {
  danger: { light: "#950023", dark: "#ffc2c0" },
  warning: { light: "#724200", dark: "#ffc690" },
} as const;

/**
 * 在给定底色上取一个**可读**的语气色。
 *
 * 用途：自己的卡片改成 `mineBubble` 底之后，`--gosslan-danger-ink`
 * 在深色实底（暗色主题）上可能只有 2~3:1。这里保留原色相，朝黑/白逐步混到 WCAG 4.5；
 * 原色已经达标就原样返回。纯函数，7 × 2 主题矩阵可在 Node 里逐格断言。
 */
export function readableToneOn(bg: string, ink: string, min = 4.5): string {
  if (contrastRatio(ink, bg) >= min) return ink;
  const target: [number, number, number] = luma(bg) > 150 ? [0, 0, 0] : [255, 255, 255];
  let best = ink;
  for (let i = 1; i <= 20; i += 1) {
    best = mixHex(ink, target, i / 20);
    if (contrastRatio(best, bg) >= min) return best;
  }
  return best;
}

export function fontPx(size: FontSizeKey): number {
  return CHAT_FONT_SIZES.find((f) => f.key === size)?.px ?? 14;
}

/**
 * @提及 高亮文字色（微信式"蓝字提及"）：从主题色派生，但不直接用主题色——
 * 老坑：text-primary 在浅蓝气泡上对比只有 2.94。亮色取主题色深调、暗色取亮调，
 * 对传入的气泡底逐步压深/提亮直到 WCAG ≥ 4.5。bubbleBg 传实际渲染的底色
 * （气泡 inline style 的 background / 输入框面板的近似底），预设差异天然被覆盖。
 * 返回空串表示极端底色下无解，调用方回退 inherit（退化为加粗+浅底，即旧行为）。
 *
 * 2026-11-07 修正：亮色自己气泡改为 accent 实底后，"只看明暗模式"已经不够 ——
 * 深底上必须往**亮**调走才够 4.5。现在按 `bubbleBg` 的 luma 选方向（<140 视为深底）。
 *
 * bubbleBg 省略或为空（inline style 与 DOM 都读不到真实底色）时不做试算，按默认
 * 普通底（亮色深调 / 暗色亮调）返回：这是主题内非 accent 底色的安全档。
 * 反过来若由调用方自带兜底色，就等于把主题 token 的值抄进组件（此前两处抄的还是不同的值）。
 */
export function mentionHighlightColor(
  themeColor: string,
  dark: boolean,
  bubbleBg?: string,
): string {
  const deep = [0.32, 0.28, 0.24, 0.2, 0.16, 0.12];
  const bright = [0.82, 0.86, 0.9, 0.94, 0.97, 0.985];
  const sMax = dark ? 0.75 : 0.85;
  if (!bubbleBg) {
    // 底色未知：按"主题内的普通底色"取深调（亮色）/亮调（暗色）。
    const levels = dark ? bright : deep;
    return adjustHsl(themeColor, { l: levels[levels.length - 1], sMax });
  }
  // 2026-11-07 起亮色自己气泡是 accent 实底（深底）：方向必须看底色明暗，
  // 否则在深蓝底上继续往深压永远到不了 4.5（会返回空串 ⇒ 回退 inherit）。
  const levelSet = dark || luma(bubbleBg) < 140 ? bright : deep;
  for (const l of levelSet) {
    const fg = adjustHsl(themeColor, { l, sMax });
    if (contrastRatio(fg, bubbleBg) >= 4.5) return fg;
  }
  return "";
}


/**
 * @提及的**淡底色**：与 [`mentionHighlightColor`] 同一族的另一半。
 *
 * 以前这行配方在两处各写一遍（气泡 `MessageTextBubble.vue` / 全文弹窗 `MessageContentModal.vue`）
 * —— 那是同一个配方，改一处漏一处就是"同一句话在两个地方色块深浅不一样"。
 * 两处的前景色来源**不同且必须不同**（气泡按气泡底色算对比度、弹窗按面板底色算），
 * 所以这里只收"已知前景色之后怎么调出底色"这一段。
 *
 * ⚠️ 与 `style.css` 里 `mark.gosslan-mention` 那条 12% **不是同一件事**：那条是"没拿到内联
 * 样式时"的静态兜底，要在明暗两套主题下都站得住；这里是按当前底色算过对比度之后的派生值。
 */
export const MENTION_BG_PERCENT = 16;

export function mentionHighlightBg(fg: string | null | undefined): string | undefined {
  return fg ? `color-mix(in srgb, ${fg} ${MENTION_BG_PERCENT}%, transparent)` : undefined;
}

/** 解析对端广播来的样式 JSON（坏数据回退默认）。 */
export function parsePeerStyle(raw: string): ChatStyleConfig {
  try {
    const v = JSON.parse(raw) as Partial<ChatStyleConfig>;
    const validKeys = CHAT_FONT_SIZES.map((f) => f.key);
    return {
      preset: typeof v.preset === "string" ? v.preset : DEFAULT_CHAT_STYLE.preset,
      fontSize: validKeys.includes(v.fontSize as FontSizeKey)
        ? (v.fontSize as FontSizeKey)
        : DEFAULT_CHAT_STYLE.fontSize,
    };
  } catch {
    return DEFAULT_CHAT_STYLE;
  }
}
