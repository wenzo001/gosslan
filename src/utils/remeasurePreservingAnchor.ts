/** 虚拟列表真实宽度变化：先存阅读锚点，防抖后 measure，再只恢复一次。 */
export const REMEASURE_DEBOUNCE_MS = 160;
export const REMEASURE_SCROLLBAR_DEAD_ZONE_PX = 24;

export interface RemeasureAnchor {
  key: string;
  offset: number;
  top: number;
}

interface RemeasureOptions {
  getWidth: () => number;
  readAnchor: () => RemeasureAnchor | null;
  isPinned: () => boolean;
  /** 共享布局读数（列宽/字体/量具世代）与实测缓存必须一起失效。 */
  invalidate: () => void;
  measure: () => void;
  restoreAnchor: (anchor: RemeasureAnchor) => void;
  restoreBottom: () => void;
  after?: () => void;
  debounceMs?: number;
  deadZonePx?: number;
  setTimer?: (callback: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearTimer?: (timer: ReturnType<typeof setTimeout>) => void;
}

export function createRemeasurePreservingAnchor(options: RemeasureOptions) {
  const debounceMs = options.debounceMs ?? REMEASURE_DEBOUNCE_MS;
  const deadZone = options.deadZonePx ?? REMEASURE_SCROLLBAR_DEAD_ZONE_PX;
  const setTimer = options.setTimer ?? ((callback, ms) => setTimeout(callback, ms));
  const clearTimer = options.clearTimer ?? ((timer) => clearTimeout(timer));
  let lastWidth = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let anchor: RemeasureAnchor | null = null;

  const cancel = () => {
    if (timer !== null) clearTimer(timer);
    timer = null;
    anchor = null;
  };

  const flush = () => {
    timer = null;
    const saved = anchor;
    anchor = null;
    options.invalidate();
    options.measure();
    // 贴底与阅读锚点互斥；window resize 与容器 RO 共用同一个 trailing，绝不双恢复。
    if (options.isPinned()) options.restoreBottom();
    else if (saved?.key) options.restoreAnchor(saved);
    options.after?.();
  };

  const schedule = () => {
    if (!anchor) anchor = options.readAnchor();
    if (timer !== null) clearTimer(timer);
    timer = setTimer(flush, debounceMs);
  };

  return {
    /** 首帧只建基线；≤24px 的滚动条出现/消失不重测，避免高度↔滚动条反馈环。 */
    observeWidth(width: number) {
      if (!Number.isFinite(width) || width <= 0) return;
      if (lastWidth === 0) {
        lastWidth = width;
        return;
      }
      if (Math.abs(width - lastWidth) <= deadZone) return;
      lastWidth = width;
      schedule();
    },
    /** 窗口 resize 与容器 RO 的同一入口；连续事件合并成一次恢复。 */
    schedule,
    flush,
    cancel,
  };
}
