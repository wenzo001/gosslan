// 消息流内预览的统一几何度量。
//
// VirtualList 只在数据变化时按 estimateHeight 排布，不会对真实 DOM 重新测量；
// 所以「MessageItem 实际渲染出来的高度」和「ChatWindow.estimateHeight 估出来的高度」
// 必须来自同一套常量与同一个判断函数，否则两者各自演化就会让相邻消息互相遮挡。
// 截断策略：消息流里固定只显示前 PREVIEW_LINES 行（overflow: hidden、无内部滚动条），
// 完整内容交给独立 Modal —— Modal 的 DOM 不在 VirtualList 内，不影响任何消息高度。

import { fontPx, type FontSizeKey } from "@/utils/chatStyle";
import { parseQuote, quoteBody } from "@/utils/quote";
import { clampImageBox, type ImageBox } from "@/utils/imageAspect";
// 列宽只有一把尺：截断（进 DOM 前切哪一刀）与估算（要不要截、多高）必须同源。
import { columnWidth } from "@/utils/previewTruncate";
// 连续消息合并的时间窗与时间分割线同值：超过它一定有一条分割行，组自然断开（唯一家在这里）。
import { GROUP_GAP_MS } from "@/utils/messageKinds";
import { isLargeEmojiMessage, LARGE_EMOJI_SIZE_EM } from "./emojiOnly.ts";

/** 消息流内**文本**预览行数上限，超出部分只能在 Modal 里看。
 *  ⚠️ 代码块不再共用这个数：用户 2026-11-06 要求代码块「固定几行、余下截断、展开才滚」，
 *  代码自己的上限是 `CODE_PREVIEW_LINES`。 */
export const PREVIEW_LINES = 5;

/**
 * 消息流内**代码块**的折叠行数上限（用户 2026-11-06：只展示固定几行，余下截断，展开才滚）。
 *
 * 取 8 的依据：12.5px × 1.6 = 20px/行，toolbar 32px + pre 上内边距 12px，
 * 折叠态整块 = 32 + 12 + 8×20 = 204px，加操作条 28px = 232px。
 * 产品最小窗口 360×640 时约占 36%，仍给消息正文/时间/操作区留出空间；
 * 9~12 行会让 360×640 下的代码卡片吃掉接近一半消息区，故取区间下限 8。
 *
 * ⚠️ 与 `codeNeedsClamp` / `CODE_CLAMP_HEIGHT` / `codeBlockHeight` 成对：
 * 改这个数会同时改渲染高度与 VirtualList 的估算高度（`messageHeight.ts` 只引常量）。
 */
export const CODE_PREVIEW_LINES = 8;

/** 代码卡片底色：必须比聊天画布亮/暗一档，卡片与尖角才「浮起」有层次。
 *  暗色用 #161b22（比画布 #0f172a 亮一档）。
 *  亮色原为 #f6f8fa——与画布 #fafafa 仅差 2~4 个色阶，实测卡片边界只剩 1px 描边、
 *  尖角完全看不见（尖角填充的就是这个色，贴着画布等于没有尖角）。
 *  与聊天样式里「对方气泡按不透明 chat/list 画布定值」是同一个坑，
 *  故亮色改为一档更深的冷灰。 */
export const CODE_SURFACE = { dark: "#161b22", light: "#eaeef3" } as const;

/** 文本气泡：`leading-normal` = 1.5 倍行距（原 1.625 即 `leading-relaxed`，
 *  2026-09-12 按用户反馈「气泡太高、不如微信和谐」收紧；2026-11-07 按画板回到
 *  36px 内容盒：8px 上下内距 + 20px 行高（20/14 = 1.4286）。
 *  ⚠️ 与 `MessageTextBubble.vue` 的 `leading-[1.4286]` 成对，改一个必须改另一个。 */
const TEXT_LINE_RATIO = 1.4286;
/** 文本气泡：`py-2` 纵向内边距合计 16px（8 + 20 行高的另一半）。 */
const TEXT_BUBBLE_PADDING = 16;
/** MessageItem 给文本气泡统一保留 1px 描边，透明描边也会计入盒模型高度。 */
const TEXT_BUBBLE_BORDER = 2;
/** 文本气泡内长文本操作条：mt-1.5(6) + pt-1.5(6) + border-top(1) + text-meta 行高(16)。 */
const TEXT_ACTION_BAR = 29;

/** CodeBlock 在消息流里以「无描边的气泡卡片」呈现（描边会与气泡尖角露出拼接感，故去掉），
 *  因此高度里不含边框。独立的全文弹窗不走这里的估算。 */
/** CodeBlock：toolbar 固定 32px。 */
const CODE_TOOLBAR = 32;
/** CodeBlock：pre 上下各 12px 内边距。 */
const CODE_PADDING = 12;
/** CodeBlock：12.5px × 行距 1.6 = 20px / 行。 */
const CODE_LINE_HEIGHT = 20;
/** 代码块下方操作条：mt-1(4) + py-1(8) + leading-4(16)。 */
const CODE_ACTION_BAR = 28;
/** 一个视觉行的半角列数（气泡 max-w 68%（`--gosslan-msg-max`，上限 560px）
 *  实测 ≈35 个半角字符 / 14px 正文；78% 时代是 40）。
 *  改 MessageItem 的气泡宽度上限时，这里必须同步（偏小只会多留白，偏大会遮挡下一条）。 */
const COLUMNS_PER_LINE = 35;
/** COLUMNS_PER_LINE 对应的基准字号；字号变大时每行放不下的字符按比例减少。 */
const BASE_FONT_PX = 14;

/** 折叠态代码**首帧**的列数兜底（挂载后由 `usePreviewColumns` 换成实测值）。
 *  最宽气泡 560px − pre 左右内边距 28px = 532px；12.5px 等宽字符 ≈ 7.5px ⇒ ≈70 列。
 *  刻意取"最宽情形"：首帧宁可真被裁掉一列，也不要先给一个"只有四行"的短预览再跳长。 */
export const CODE_PREVIEW_COLUMNS = 70;

/** 全角字符（CJK 及常用全角标点、emoji）按 2 个半角列计，其余按 1 列。
 *  ⚠️ 实现唯一来源是 `utils/previewTruncate.ts` 的 `columnWidth`（本文件顶部已导入）：
 *  截断切哪一刀与这里算几行必须同一个口径，抄第二份迟早会分叉。 */

/** pre-wrap / whitespace-pre-wrap 下的视觉行数：每个逻辑行按列数折行后累加。 */
export function visualLineCount(content: string, columnsPerLine: number): number {
  let lines = 0;
  for (const line of content.split("\n")) {
    lines += Math.max(1, Math.ceil(columnWidth(line) / columnsPerLine));
  }
  return lines;
}

// ---------------- 文本 ----------------

/** 一屏能放多少个半角列（按当前正文字号换算）。
 *  `MessageTextBubble` 用它做**截断预算的初值**：字号档位一变，估算端与渲染端一起变。 */
export function textColumns(fontSize: FontSizeKey): number {
  return Math.max(12, Math.round((COLUMNS_PER_LINE * BASE_FONT_PX) / fontPx(fontSize)));
}

/**
 * 估算用的**生效列数**（2026-11-22）：有实测列数（`usePreviewColumns` 的会话级共享值）就用它，
 * 没有退回固定模型。渲染端与估算端从此用同一个数 ⇒ 行数判定两边一致，
 * 虚拟列表不再背着「估算比实测多一行」的账切会话。
 */
export function effectiveTextColumns(fontSize: FontSizeKey, measured?: number): number {
  return typeof measured === "number" && measured >= 12 ? measured : textColumns(fontSize);
}

/** 是否需要截断：渲染端与估算端共用它，保证「有没有第 6 行」两边判断一致。
 *  ⚠️ 只看**正文** —— 被 clamp 的就是正文那个 div，引用头不在其中。
 *  把引用头当成一行正文算进来，正文正好 5 行的引用消息会凭空多出一条「展开」操作条，
 *  点开弹出的全文和气泡里显示的一模一样。 */
export function textNeedsClamp(content: string, fontSize: FontSizeKey, measured?: number): boolean {
  return visualLineCount(quoteBody(content), effectiveTextColumns(fontSize, measured)) > PREVIEW_LINES;
}

/** 引用块排版：`text-meta leading-4`（行高 16px）+ `py-1`(8) + `mb-1.5`(6)。
 *  ⚠️ 与 MessageTextBubble 引用块的类名成对，改一类必须改另一类。 */
const QUOTE_LINE_HEIGHT = 16;
const QUOTE_CHROME = 8 + 6;
/** 引用头字号固定 12px，**不随正文字号档位变**，所以它单独一套列宽。 */
const QUOTE_FONT_PX = 12;

/** 引用块高度（无引用时为 0）。按 12px 的列宽折行，长片段会占多行。 */
function quoteHeaderHeight(header: string): number {
  if (!header) return 0;
  // 引用块左右 px-2 比正文 px-3 各少 4px，可用宽度略宽；这里不额外补偿，
  // 宁可多估一行（多估只是留白，少估会让相邻消息互相遮挡）。
  const cols = Math.round((COLUMNS_PER_LINE * BASE_FONT_PX) / QUOTE_FONT_PX);
  return visualLineCount(header, cols) * QUOTE_LINE_HEIGHT + QUOTE_CHROME;
}

/** 文本气泡高度（含引用块 + 截断态的操作条）；正文截断后恒为 5 行，不再随内容增高。 */
export interface TextPixelMetrics {
  /** 正文能用的**像素宽**（`usePreviewColumns.sharedPreviewWidth`）。 */
  width: number;
  /** 字符串像素宽的量具（canvas `measureText`，字体与渲染端一致）。 */
  measure: (s: string) => number;
}

/**
 * 像素级行数（2026-11-22）：Σ ceil(该行像素宽 / 内容宽)。
 *
 * 为什么不用栅格（`visualLineCount`）：栅格把 CJK 计 2 列、列宽按数字字形计 —— 真实字体里
 * 数字字形只有 CJK 的 ~57%，CJK 长文被系统性多算一行（探针实测：14 行种子文本全部 +20px、
 * 合计 -280px）。截断**判定**仍走栅格（渲染端 clamp 用同一把尺，两边一致）；只有
 * **未截断**正文的自然行数走像素 —— 那是渲染端按真实字形换行的世界。
 */
export function pixelLineCount(
  content: string,
  px: TextPixelMetrics,
): number {
  if (!(px.width > 0)) return 0;
  let lines = 0;
  for (const line of content.split("\n")) {
    if (!line) { lines += 1; continue; }
    const w = px.measure(line);
    lines += Math.max(1, Math.ceil(w / px.width));
  }
  return lines;
}

export function textBubbleHeight(
  content: string,
  fontSize: FontSizeKey,
  measured?: number,
  px?: TextPixelMetrics,
  /** 纯表情放大（1~3 枚、无文字）与 `MessageTextBubble` 共用同一判定；机器人消息传 false。 */
  allowLargeEmoji = true,
): number {
  const { header, body } = parseQuote(content);
  const needsClamp = textNeedsClamp(content, fontSize, measured);
  if (allowLargeEmoji && !header && !needsClamp && isLargeEmojiMessage(content)) {
    // 纯表情不挂气泡（用户 2026-12-18）：无内边距/描边/底色，整条高度就是 3em 表情本体（flex 单行）。
    return fontPx(fontSize) * LARGE_EMOJI_SIZE_EM;
  }
  const lineH = fontPx(fontSize) * TEXT_LINE_RATIO;
  let bodyLines: number;
  if (needsClamp) {
    bodyLines = PREVIEW_LINES;
  } else if (px && px.width > 0) {
    bodyLines = Math.max(1, pixelLineCount(body, px));
  } else {
    bodyLines = visualLineCount(body, effectiveTextColumns(fontSize, measured));
  }
  const bodyH = (needsClamp ? PREVIEW_LINES * lineH + TEXT_ACTION_BAR : bodyLines * lineH);
  return TEXT_BUBBLE_BORDER + TEXT_BUBBLE_PADDING + quoteHeaderHeight(header) + bodyH;
}

// ---------------- 代码 ----------------

/** 代码内容（inline code 消息 / 代码附件）是否需要截断（按视觉行，长行折行也算）。 */
export function codeNeedsClamp(content: string): boolean {
  return visualLineCount(content, COLUMNS_PER_LINE) > CODE_PREVIEW_LINES;
}

/**
 * 折叠态被截掉的**逻辑行数**（操作条上的「还有 N 行」用它；短块为 0）。
 *
 * 用逻辑行而不是视觉行，是为了和头部的「JavaScript · 99 行」同一口径：
 * 视觉行受宽度影响（同一段代码 360px 下比 1280px 多折两三倍），
 * 会读出「99 行 / 还有 190 行」这种自相矛盾的数字。
 */
export function codePreviewRemainingLines(content: string): number {
  return Math.max(0, content.split("\n").length - CODE_PREVIEW_LINES);
}

/** 完整代码块（未截断）自身高度：toolbar + 上下内边距 + 若干行（消息流里的卡片无描边）。 */
function codeBlockNaturalHeight(lines: number): number {
  return CODE_TOOLBAR + CODE_PADDING * 2 + lines * CODE_LINE_HEIGHT;
}

/**
 * 折叠容器高度 = toolbar + pre **上**内边距 + 正好 CODE_PREVIEW_LINES 个整行
 * = 32 + 12 + 8×20 = 204px。
 *
 * 不能带下内边距：`overflow: hidden` 会把内容盒里的下内边距一起算进裁切区，
 * 实测 preH=172 时只露 7.4 行（第 8 行被裁出笔尖）。
 * 所以折叠态在 `.code-pre--clip` 里把 `padding-bottom` 归零 —— 内容盒恰好 160px = 8 行，
 * 第 9 行从裁切线下方开始，整行不可见（配合底部淡出遮罩 + 「还有 N 行」）。
 *
 * 折叠态**没有**内部滚动容器（`overflow-y: hidden`）：滚轮/触控事件必须冒泡给外层消息列表。
 * 展开态（全文弹窗）才允许在代码区内部滚动。
 */
export const CODE_CLAMP_HEIGHT = CODE_TOOLBAR + CODE_PADDING + CODE_PREVIEW_LINES * CODE_LINE_HEIGHT;

/** 代码块占位高度 = 预览区（截断时为固定 CODE_PREVIEW_LINES 行）+ 常驻操作条（复制 / 展开显示）。 */
export function codeBlockHeight(content: string): number {
  const preview = codeNeedsClamp(content)
    ? CODE_CLAMP_HEIGHT
    : codeBlockNaturalHeight(visualLineCount(content, COLUMNS_PER_LINE));
  return preview + CODE_ACTION_BAR;
}

/**
 * 截断态代码块的整体占位高度。
 * 附件代码在文件内容读出前无法预知行数，只能按截断态估——宁可少几行留白，也不让消息重叠。
 */
export const CLAMPED_CODE_BLOCK_HEIGHT = CODE_CLAMP_HEIGHT + CODE_ACTION_BAR;

// ---------------- 图片 ----------------

/**
 * 图片气泡的**高度上限**，同时是三个用途的同一个数：
 * ① `<img>` 的 `max-height`；② 加载完成前骨架预留的高度；③ 虚拟列表对图片行的估算。
 *
 * 图片容器**定宽** 208px（`w-52`，用户 2026-09-12「图片发出来之后大小应该是固定的」）。
 * 2026-10-26 起 `content` 会带可选 `w`/`h`（后端从本机文件头读出，无协议/DB 变更），
 * 此时渲染高 = `min(本常量, 208 × h/w)`（见 `imageBubbleHeight`）⇒ 预留与真实一致、零跳变。
 * 老消息没有尺寸时仍按本常量预留（`真实高 = min(288, 208 × h/w)` 只能解码后知道，
 * 横图会收缩一次）——这是兼容路径，不再是唯一路径。
 *
 * ⚠️ 与 `MessageImageBubble.vue` 的骨架 / `<img>` **成对**：那边已从本常量取高度，
 * 所以这里改动会同时改到渲染；不要再在任何组件里写回 `h-*` / `max-h-*` 字面量
 * （由 designGuards ㉞ 与运行时探针 `--only=imgskel` 两段一起盯着）。
 */
export const IMAGE_BUBBLE_HEIGHT = 288;

/** 图片气泡的固定内容宽（与 `MessageImageBubble` 的 `w-52` 同一份）。 */
export const IMAGE_BUBBLE_WIDTH = 208;

export { STICKER_BUBBLE_MAX, stickerBubbleBox } from "@/utils/imageAspect";

/**
 * 有真实像素尺寸时的预留高度：与 CSS 的 `w-52` 定宽 + `object-contain` 同口径。
 * 旧消息没有 w/h、或图片格式读不出尺寸时回退 `IMAGE_BUBBLE_HEIGHT`（288）。
 */
export function imageBubbleHeight(w?: number | null, h?: number | null): number {
  if (!w || !h || w <= 0 || h <= 0) return IMAGE_BUBBLE_HEIGHT;
  return imageBubbleBox(w, h).height;
}

/** 任意宽高比的最大安全档：超过就裁切（宽:高 3:1 / 1:3），原图仍可点开看全。 */
export const IMAGE_MAX_ASPECT = 3;

/**
 * 缩略图的外框尺寸 + 是否裁切（`clampImageBox` 的零依赖规则 + 本文件的定宽/定高）。
 * 极端长图不再渲染成一条细线；普通比例保持真实比例 contain。
 */
export function imageBubbleBox(w?: number | null, h?: number | null): ImageBox {
  if (!w || !h || w <= 0 || h <= 0) {
    return { width: IMAGE_BUBBLE_WIDTH, height: IMAGE_BUBBLE_HEIGHT, cover: false };
  }
  return clampImageBox(w, h, IMAGE_BUBBLE_WIDTH, IMAGE_BUBBLE_HEIGHT, IMAGE_MAX_ASPECT);
}

/**
 * 图片**终态**占位块的高度（加载失败 / 本地媒体已被存储清理）：紧凑一档。
 *
 * 与上面的区别是"后面还有一张图要来"：终态不会，为一张永远等不来的图撑 288px 灰块
 * 是最差的选项。估算端仍按 IMAGE_BUBBLE_HEIGHT 给图片行 ⇒ 这里是**高估** ⇒ 只留白、
 * 不遮挡（本文件顶部那条契约说的就是方向）。
 */
export const IMAGE_PLACEHOLDER_HEIGHT = 128;

// ---------------- 消息行的成对判定 ----------------

/**
 * 时间分割行的间隔阈值（与上一条相差 ≥ 5 分钟才插一行时间）—— **这一族只有一个家**。
 *
 * 为什么连**判定**都要共用、而不是各引一个数：分割行自己占 `messageHeight.TIME_DIVIDER`(32px)，
 * 所以「这一条带不带分割行」同时决定渲染与估算。本文件顶部那条契约（两边必须来自
 * 同一套常量与同一个判断函数）点的就是这一格 —— 两边各写一遍
 * `!prev || ts - prev.ts >= 阈值` 时，任何一边改阈值或改空值口径都会让相邻消息互相遮挡，
 * 而且只在"间隔恰好跨过阈值"的那几条消息上出现，是最难复现的一种。
 *
 * 空值口径收在 `shouldShowTimeDivider` 里：只有 `prevTs == null` 才算首条。
 * **不许**写成 `!prevTs` —— 那会把 `ts === 0` 的消息当成首条，少画一行也少估 32px。
 */
export const TIME_DIVIDER_GAP = GROUP_GAP_MS;

/** 这一条前面要不要放时间分割行：没有上一条，或与上一条间隔达到阈值。 */
export function shouldShowTimeDivider(ts: number, prevTs: number | null | undefined): boolean {
  return prevTs == null || ts - prevTs >= TIME_DIVIDER_GAP;
}

/*
 * 昵称行的判定（`shouldShowNickname`）不在这里，在 `utils/messageKinds.ts`。
 * 理由是量具：本文件要 `@/utils/chatStyle` 与 `@/utils/quote`，而 `node --test
 * --experimental-strip-types` 解析不了 `@/` 别名 ⇒ 放这儿就只能做文本判据，
 * 放 messageKinds（零 import）就能真跑一张行为真值表。两条都是"渲染端与估高端共用"的成对判定。
 */
