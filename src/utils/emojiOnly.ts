// 纯表情消息判定（用户 2026-12-18）：
// 普通表情（[名字] token，不是表情包）整条消息只有 1~3 枚表情且没有文字时，聊天里放大渲染；
// 超过 3 枚、或混了任何文字（含引用/链接/未知方括号），一律保持原文本行内渲染。
//
// 零 Vite/别名依赖：渲染端（MessageTextBubble）、高度估算端（previewMetrics）与 Node 判据共用这一份口径。

import { EMOJI_META } from "../data/emojis.ts";
import { escapeRe } from "./escapeRe.ts";

export const LARGE_EMOJI_MAX = 3;
/** 放大渲染的单个表情边长（em，跟随消息正文字号档位；与 style.css `.emoji-img--large` 成对）。 */
export const LARGE_EMOJI_SIZE_EM = 3;

const NAMES = EMOJI_META.map((m) => m.name).sort((a, b) => b.length - a.length);
const TOKEN_RE = new RegExp(`\\[(${NAMES.map(escapeRe).join("|")})\\]`, "g");

/**
 * 纯表情消息的 token 列表；不满足「只有表情 + 空白，且 1~3 枚」返回 null。
 *
 * - 空白（空格/换行）不算文字：`[微笑] [色]` 仍按纯表情放大；渲染端用固定间距排成一行。
 * - 4 枚及以上返回 null（用户口径：超过 3 个按原来的文本渲染）。
 * - 任何非表情非空白字符（含 `[图片]` 这类未知 token、引用头文字）返回 null。
 */
export function pureEmojiTokens(text: string | null | undefined, max = LARGE_EMOJI_MAX): string[] | null {
  if (!text) return null;
  const trimmed = text.trim();
  if (!trimmed || !trimmed.includes("[")) return null;
  const out: string[] = [];
  let last = 0;
  for (const m of trimmed.matchAll(TOKEN_RE)) {
    const start = m.index ?? 0;
    if (start > last && trimmed.slice(last, start).trim() !== "") return null;
    out.push(m[0]);
    if (out.length > max) return null;
    last = start + m[0].length;
  }
  if (last === 0) return null;
  if (last < trimmed.length && trimmed.slice(last).trim() !== "") return null;
  return out;
}

/** 这条正文是否走「纯表情放大」分支（1~3 枚且无文字）。 */
export function isLargeEmojiMessage(text: string | null | undefined): boolean {
  return pureEmojiTokens(text) !== null;
}
