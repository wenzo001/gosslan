import { stripTags } from "./logFilter.ts";

/** 日志最新在顶部：初始即跟随，之后只有用户主动回顶且详情关闭才恢复。 */
export const INITIAL_LOG_FOLLOW_LATEST = true;
/** 与 OverlayScroll 的几何取整一致：2px 内仍视为顶部。 */
export const LOG_TOP_TOLERANCE_PX = 2;

export interface LogDetailRow {
  key: string;
  level: string;
  time: string;
  target: string;
  message: string;
  count: number;
}

/** 点选那一刻的不可变详情；后续轮询、筛选、合并与缩放都不得改写它。 */
export interface LogDetailSnapshot extends Readonly<LogDetailRow> {
  readonly lineNumber: number;
  /** 原始日志 Unix 毫秒时间戳。 */
  readonly timestamp: number;
  /** 用户点选、创建这份详情的时刻。 */
  readonly capturedAt: number;
}

export interface LogDetailSource extends LogDetailRow {
  timestamp: number;
}

/** 列表带高亮标记，详情与复制必须回到原始纯文本。 */
export function captureLogDetailSnapshot(
  row: LogDetailSource,
  lineNumber: number,
  capturedAt: number,
): LogDetailSnapshot {
  return Object.freeze({
    key: row.key,
    level: row.level,
    time: stripTags(row.time),
    target: stripTags(row.target),
    message: stripTags(row.message),
    count: row.count,
    lineNumber,
    timestamp: row.timestamp,
    capturedAt,
  });
}

export type LogFollowEvent =
  | { type: "scroll"; source: "user" | "program"; atTop: boolean; detailOpen?: boolean }
  | { type: "rows-changed" }
  | { type: "selection"; open: boolean }
  | { type: "back-to-top"; detailOpen: boolean };

/**
 * 跟随状态的唯一纯状态机。
 *
 * `program` 与数据变化都不改意图：新日志 prepend 的锚定补偿也会产生 scroll 事件，
 * 若把它当作用户回顶，会在用户离顶后突然恢复跟随。关闭详情同样不代替用户回顶。
 */
export function reduceLogFollowLatest(following: boolean, event: LogFollowEvent): boolean {
  switch (event.type) {
    case "scroll":
      if (event.source === "program") return following;
      return event.atTop && !event.detailOpen;
    case "selection":
      return event.open ? false : following;
    case "back-to-top":
      return !event.detailOpen;
    case "rows-changed":
      return following;
  }
}

export function isAtLogTop(scrollTop: number, tolerance = LOG_TOP_TOLERANCE_PX): boolean {
  return Number.isFinite(scrollTop) && scrollTop <= tolerance;
}

/** key 不在当前可见合并行里 = 被筛选/合并隐藏；详情仍由快照持有。 */
export function isLogDetailHidden(
  selectedKey: string | null,
  rows: readonly { key: string }[],
): boolean {
  return selectedKey !== null && !rows.some((row) => row.key === selectedKey);
}

export interface LogScrollAnchor {
  /** 当前视口上沿那条日志的稳定 key。 */
  key: string;
  /** 该行上沿相对视口顶的虚拟内容坐标（可为负；不含 OverlayScroll 的 padding）。 */
  offset: number;
}

/** DOM 行偏移 → 虚拟器坐标；OverlayScroll 的 content padding 不属于 item.start。 */
export function normalizeLogAnchorOffset(rowTop: number, contentInsetTop = 0): number {
  return Math.round((rowTop - contentInsetTop) * 100) / 100;
}

/**
 * prepend 后按「同一行 + 同一行内偏移」求 scrollTop，而不是复用旧像素坐标。
 * 找不到锚点（被筛选/清掉）时返回 null，由调用方决定是否保持像素兜底。
 */
export function resolveLogAnchorScrollTop(
  rows: readonly { key: string }[],
  anchor: LogScrollAnchor,
  offsetForIndex: (index: number) => number | undefined,
): number | null {
  const index = rows.findIndex((row) => row.key === anchor.key);
  if (index < 0) return null;
  const start = offsetForIndex(index);
  if (typeof start !== "number" || !Number.isFinite(start)) return null;
  return Math.max(0, start - anchor.offset);
}
