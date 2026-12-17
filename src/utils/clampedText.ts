/**
 * 长文本默认折叠的**行数档位**（2026-12-17 用户：全局长文本默认折叠，按重要程度定行数）。
 *
 * 只按「当前占了几行」截断，不按窗口宽度猜字符数；超出的部分由 CSS 省略号收尾，
 * 尾部蓝色「展开 / 收起」由 `ui/ClampedText.vue` 统一提供。
 */
export const CLAMP_LINES = {
  /** 次级信息：操作记录、合并转发条目、日志摘要、搜索片段等。 */
  compact: 3,
  /** 常规正文：回复、评论、待办补充描述、卡片文字等。 */
  standard: 5,
  /** 主要内容：任务描述、收藏正文等需要优先给足上下文的地方。 */
  primary: 7,
} as const;

export type ClampImportance = keyof typeof CLAMP_LINES;

/**
 * 内容高度是否超过 `maxLines` 行（留 1px 子像素取整余量）。
 * 纯函数：组件只负责把 `scrollHeight` / 计算行高 / 档位行数喂进来。
 */
export function exceedsClampLines(
  contentHeight: number,
  lineHeight: number,
  maxLines: number,
): boolean {
  if (
    !Number.isFinite(contentHeight) ||
    !Number.isFinite(lineHeight) ||
    lineHeight <= 0 ||
    maxLines <= 0
  ) {
    return false;
  }
  return contentHeight > lineHeight * maxLines + 1;
}
