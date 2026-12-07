/**
 * 运行日志的过滤逻辑（纯函数，便于单测）。
 *
 * 抽出来的理由：这层是"精准匹配"这个**用户可见承诺**的落点。若哪天有人把字面包含
 * 改成模糊/分词匹配，过滤器会开始返回用户没预期的行 —— 但界面看不出来，只有测试能拦住。
 */

/** 过滤框关键词上限：本地过滤、后端无对应规则，只是"别把整篇日志粘进过滤框"的输入护栏。 */
export const MAX_LOG_FILTER_CHARS = 200;

/** 日志级别 → 展示文本（对应后端 `Level{Info,Warn,Error}`）。 */
export const LOG_LEVEL_TEXT: Record<string, string> = {
  info: "INFO",
  warn: "WARN",
  error: "ERROR",
};

export interface LogLineInput {
  /** **已格式化**的时间（HH:MM:SS）。刻意由调用方传入：时区格式化不可单测，过滤逻辑要能。 */
  time: string;
  level: string;
  target: string;
  message: string;
}

/**
 * 一行日志在界面上**真实渲染出来**的文本 —— 过滤的唯一判据。
 *
 * 「所见即所匹配」：判据必须与屏幕上的文本一致，否则会出现「这一行被保留了，
 * 但整行没有任何高亮」的困惑（例如把未显示的日期部分也纳入匹配）。
 * 顺序与模板中的渲染顺序一致：时间 · 级别 · target · 消息。
 */
export function logLineText(line: LogLineInput): string {
  return `${line.time} ${LOG_LEVEL_TEXT[line.level] ?? line.level} ${line.target} ${line.message}`;
}

/**
 * 一行日志的**稳定 key**（给虚拟列表 / 选中态用）。
 *
 * 为什么不能用数组下标：日志面板每 2 秒轮询一次，只要有新日志插入，倒序数组里每一行的
 * 下标都会偏移。若 key 含下标，选中行记住的旧 key 在新一轮渲染里就找不到 ⇒ 选中高亮与
 * 详情面板瞬间消失 —— 用户「点一条想复制，新日志一来就闪没了，一直复制不了」的根因。
 *
 * key 只由这一行自身的**内容**决定（毫秒时间戳 + 级别 + target + 消息），与它在数组里的
 * 位置无关 ⇒ 新日志追加不会改动既有行的 key，选中态能在轮询之间稳定保持。
 * 分隔符用 \u0000（日志正文不会出现），避免内容里恰好含 "|" 时撞键。
 */
export function logLineKey(line: { ts: number; level: string; target: string; message: string }): string {
  return `${line.ts}\u0000${line.level}\u0000${line.target}\u0000${line.message}`;
}

/**
 * 是否命中过滤词。
 *
 * 语义刻意收紧为**字面包含**：
 * - 两端**不**做模糊/分词/首字母匹配 —— 用户输入什么就找什么（"精准匹配"）；
 * - 大小写不敏感（能同时搜到小写 target 与大写 `ERROR`，是过滤框的通行预期）；
 * - 空串（含纯空白）视为不过滤。
 */
export function matchesLogQuery(line: LogLineInput, query: string): boolean {
  const q = query.trim().toLowerCase();
  return q === "" || logLineText(line).toLowerCase().includes(q);
}

/** 过滤日志行，保持输入顺序（调用方已按展示顺序排好）。 */
export function filterLogLines<T extends LogLineInput>(lines: T[], query: string): T[] {
  return lines.filter((l) => matchesLogQuery(l, query));
}

// ---------------- 合并重复（用户看到的「×N」） ----------------

/** 可参与合并的行：`time` 是已格式化的 `HH:MM:SS`，`target`/`message` 允许带高亮标记。 */
export interface MergeableLogRow {
  level: string;
  time: string;
  target: string;
  message: string;
  /**
   * 这一行**自身**代表的出现次数（后端 `LOG_REPEAT` 汇总还原的 `repeat + 1`）。
   * 缺省 1；合并时按基数为每条行累加，而不是一律 +1，否则被折叠过的行只显示 ×1。
   */
  count?: number;
}

/** 剥掉 v-html 的高亮标记，回到屏幕上真正可读的那串字。 */
export const stripTags = (s: string): string => s.replace(/<[^>]+>/g, "");

/**
 * 合并用的比较键：先把"每次都变的那部分"折成占位符。
 *
 * 为什么非做不可：日志里最啰嗦的那几类行（BLE 退避的剩余毫秒、分片序号、`msg_id` /
 * `seq` / 字节数）**几乎每行都带一个变化量**，逐字比较等于永不合并 —— 用户看到的
 * 「×N」就是这么消失的（2026-09-26 实测，逻辑本身从没被删过）。
 * 规则刻意只做两件事，宁可少折也不许把不同事件折成同一类：
 *  - 16 位以上的十六进制串 → `<id>`（设备 id / msg_id / 密钥指纹）
 *  - 连续数字 → `<n>`（毫秒、字节、分片号、seq、端口）
 */
export function logMergeKey(row: MergeableLogRow): string {
  const message = stripTags(row.message)
    .replace(/[0-9a-fA-F]{16,}/g, "<id>")
    .replace(/\d+/g, "<n>");
  return `${row.level}|${stripTags(row.target)}|${message}`;
}

/** `HH:MM:SS` → 当天秒数。解析不了返回 null：宁可少合并，也不在渲染路径上抛错。 */
function secondsOfDay(time: string): number | null {
  const m = /^(\d{1,2}):(\d{2}):(\d{2})/.exec(stripTags(time));
  if (!m) return null;
  const h = Number(m[1]);
  const mi = Number(m[2]);
  const s = Number(m[3]);
  if (h > 23 || mi > 59 || s > 59) return null;
  return h * 3600 + mi * 60 + s;
}

/** 环形秒差：跨午夜时 `23:59:59` 与 `00:00:01` 差 2 秒，不是 86398 秒。 */
function circularSecondGap(a: number, b: number): number {
  const d = Math.abs(a - b);
  return Math.min(d, 86400 - d);
}

/**
 * 把同类行收成「第一条 + count」。与旧实现（组件里的相邻逐字比较）有两处必要差别：
 *  1. 比归一化后的键，不是逐字原文；
 *  2. 允许**非相邻**，但限制在 `windowSec` 秒内 —— 完全不限窗口会把几小时前那次同类
 *     失败并进这一波，等于谎报"只发生了一次"。
 *
 * 输出保持**首次出现**的位置与原文（也就是显示的是第一条自带的数字 + `×N`，
 * 这与各家日志聚合器一样是取舍，不是把每次的值都显示出来）。
 */
export function mergeLogRows<T extends MergeableLogRow>(
  rows: T[],
  windowSec = 5,
): (T & { count: number })[] {
  const out: (T & { count: number })[] = [];
  const open = new Map<string, { idx: number; t0: number }>();
  for (const r of rows) {
    const key = logMergeKey(r);
    const t = secondsOfDay(r.time);
    // 行自带的基数（后端 repeat 还原），默认 1。
    const base = r.count !== undefined && r.count > 0 ? r.count : 1;
    const prev = open.get(key);
    if (prev !== undefined && t !== null && circularSecondGap(t, prev.t0) <= windowSec) {
      out[prev.idx].count += base;
      continue;
    }
    out.push({ ...r, count: base });
    if (t !== null) open.set(key, { idx: out.length - 1, t0: t });
  }
  return out;
}
