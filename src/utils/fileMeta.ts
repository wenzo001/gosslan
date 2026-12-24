/**
 * 从 file / image 消息的**载荷**里解析附件元信息 —— 一份实现，两处共用。
 *
 * 为什么要单独一个模块（AI_RULES §32 单一事实来源）：同一条消息可能在两个位置上被"打开"——
 *   1. 气泡自己（`useMessageFile`）：额外用**传输记录**补齐乐观上屏时还缺的 path/size；
 *   2. **引用块**（`MessageItem.viewQuoted`）：引用的是**另一条**消息，那条的传输记录拿不到，
 *      只能用载荷里已经落下的字段。
 * 两处各写一遍 `JSON.parse` + 字段兜底，就会出现"气泡里能点开、引用里点不动"这类漂移。
 *
 * 返回 `Partial<FileMeta>`：**只给载荷里真的存在且类型正确的字段**，缺省/类型不对一律不填，
 * 让调用方按自己的语境兜底（气泡那侧会用传输记录与 i18n 默认名补，引用那侧没 path 就提示）。
 * 载荷不是对象或不是合法 JSON 时返回 `null`（与 `parseTodo` 等解析器同一种约定）。
 *
 * ⚠️ 本模块必须保持**零 `@/` 依赖**（与 `appActions`/`nameGroup`/`cardText` 同一条规则）：
 * `fileMeta.test.ts` 用 `node --test` 直接 import 它，而 Node 解析不了 Vite 的别名。
 */
import type { FileMeta } from "@/types";

export function isStickerMeta(meta: Partial<FileMeta> | null | undefined): boolean {
  return meta?.sticker === true;
}

/** 显示名 / 接收名的 UTF-8 字节上限：与 Rust `MAX_DISPLAY_NAME_BYTES` 同值，低于 ext4/APFS 的 255。 */
const MAX_DISPLAY_NAME_BYTES = 180;
/** 控制字符（C0/C1）、bidi 覆盖/隔离、零宽连接符、BOM、软连字符等不可见格式字符。 */
const INVISIBLE_CHAR_RE =
  /[\u0000-\u001F\u007F-\u009F\u00AD\u061C\u180E\u200B-\u200F\u202A-\u202E\u2060-\u2064\u2066-\u206F\uFEFF\uFFF9-\uFFFB]|[\u{1BCA0}-\u{1BCA3}\u{1D173}-\u{1D17A}\u{E0001}\u{E0020}-\u{E007F}]/u;

function utf8ByteLength(s: string): number {
  let n = 0;
  for (const ch of s) {
    const cp = ch.codePointAt(0) ?? 0;
    n += cp < 0x80 ? 1 : cp < 0x800 ? 2 : cp < 0x10000 ? 3 : 4;
  }
  return n;
}

/**
 * 显示文件名的**读取侧收口**（与 Rust `normalize_display_name` 同一套语义）：
 *
 * - 只取最后一段（挡住 `/` `\` 穿越；前端可能拿到完整路径）；
 * - 去控制字符、NUL、bidi 覆盖/隔离、零宽连接符、BOM 等不占宽度的字符；
 * - 所有空白（换行/tab/全角空白/连续空格）折叠成一个空格并 trim；空串/`.`/`..` 视为无效；
 * - 超长按 **UTF-8 字节**截到 180 并尽量保住扩展名（ext4/APFS 上限 255 字节；按字符截
 *   180 个汉字仍有 540 字节，落盘会 `ENAMETOOLONG`）。
 *
 * 接收名来自对端：旧版本/恶意对端写进 `content.name` 的名字不能假设发送端已经洗过，
 * 所以 `parseFileMeta`（以及绕过它的展示路径）都必须再过一遍这份收口。
 */
export function sanitizeDisplayName(raw: string): string {
  const base = raw.split(/[\\/]/).pop() ?? "";
  let cleaned = "";
  let pendingSpace = false;
  for (const ch of base) {
    // ⚠️ 空白判定必须排在控制符之前：`\n`/`\t`/`\r` 也是 Cc 控制字符，先按控制符删掉
    // 会把 "a\nb" 变成 "ab" 而不是 "a b"。
    if (/\s/u.test(ch)) {
      if (cleaned) pendingSpace = true;
      continue;
    }
    if (INVISIBLE_CHAR_RE.test(ch)) continue;
    if (pendingSpace) {
      cleaned += " ";
      pendingSpace = false;
    }
    cleaned += ch;
  }
  cleaned = cleaned.trim();
  if (!cleaned || cleaned === "." || cleaned === "..") return "";
  if (utf8ByteLength(cleaned) <= MAX_DISPLAY_NAME_BYTES) return cleaned;
  // 保住最后一段扩展名（≤24 字节，与 Rust 同口径）；其余按 UTF-8 字节预算截断。
  const dot = cleaned.lastIndexOf(".");
  let ext = "";
  if (dot > 0) {
    const candidate = cleaned.slice(dot);
    if (candidate.length > 1 && utf8ByteLength(candidate) <= 25 && !candidate.slice(1).includes(".")) {
      ext = candidate;
    }
  }
  const stemFull = ext ? cleaned.slice(0, cleaned.length - ext.length) : cleaned;
  let budget = MAX_DISPLAY_NAME_BYTES - utf8ByteLength(ext);
  let stem = "";
  for (const ch of stemFull) {
    const n = utf8ByteLength(ch);
    if (n > budget) break;
    budget -= n;
    stem += ch;
  }
  stem = stem.trimEnd();
  if (stem) return `${stem}${ext}`;
  // 兜底：连一个字符都放不下时只按字节截正文，不拼半截扩展名。
  let out = "";
  let left = MAX_DISPLAY_NAME_BYTES;
  for (const ch of cleaned) {
    const n = utf8ByteLength(ch);
    if (n > left) break;
    left -= n;
    out += ch;
  }
  return out.trimEnd();
}

export function parseFileMeta(content: string): Partial<FileMeta> | null {
  let payload: unknown;
  try {
    payload = JSON.parse(content);
  } catch {
    return null;
  }
  if (!payload || typeof payload !== "object" || Array.isArray(payload)) return null;
  const p = payload as Record<string, unknown>;
  const out: Partial<FileMeta> = {};
  if (typeof p.name === "string" && p.name) {
    // 读库/展示边界再收一次：控制符/bidi/零宽/超长/路径前缀都不直接上屏或当文件名。
    const name = sanitizeDisplayName(p.name);
    if (name) out.name = name;
  }
  if (typeof p.path === "string" && p.path) out.path = p.path;
  if (typeof p.size === "number" && Number.isFinite(p.size)) out.size = p.size;
  if (typeof p.subtype === "string" && p.subtype) out.subtype = p.subtype;
  if (p.sticker === true) out.sticker = true;
  // sha256（= content store 的 cid）只有新格式消息才有
  if (typeof p.sha256 === "string" && p.sha256) out.sha256 = p.sha256;
  // 图片像素尺寸：后端从本机文件头读出；只接受正整数，坏值当没有（回退 288）。
  if (typeof p.w === "number" && Number.isFinite(p.w) && p.w > 0) out.w = Math.round(p.w);
  if (typeof p.h === "number" && Number.isFinite(p.h) && p.h > 0) out.h = Math.round(p.h);
  return out;
}

/**
 * 气泡「展示 / 另存 / 转发」的路径来源 —— **唯一判定**。
 *
 * 台账路径优先：收到的文件真正落盘的位置只在 `file_transfers.path` 里。
 * 台账还没到（乐观上屏 / 群文件首帧）时，**只有本机发出的消息**可以用载荷里的 `path`
 * —— 载荷是**对端**写的，回退它等于让对端指定本机要读/发哪个文件（SEC-01 的同一威胁）。
 * 对端来的消息此时返回空串，调用方按"尚未就绪"处理。
 */
export function displayPathFor(
  transferPath: string | null | undefined,
  payloadPath: string | null | undefined,
  isMine: boolean,
): string {
  if (transferPath) return transferPath;
  return isMine ? (payloadPath ?? "") : "";
}
