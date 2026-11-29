export const MIN_SCROLLBAR_THUMB_SIZE = 24;

export type ScrollbarGeometryInput = {
  viewportSize: number;
  contentSize: number;
  position: number;
  trackSize: number;
  minThumbSize?: number;
};

export type ScrollbarGeometry = {
  overflow: number;
  thumbSize: number;
  thumbOffset: number;
  visible: boolean;
};

function nonNegativeFinite(value: number): number {
  return Number.isFinite(value) ? Math.max(0, value) : 0;
}

export function scrollbarAxisGeometry(input: ScrollbarGeometryInput): ScrollbarGeometry {
  const viewportSize = nonNegativeFinite(input.viewportSize);
  const contentSize = nonNegativeFinite(input.contentSize);
  const position = nonNegativeFinite(input.position);
  const trackSize = nonNegativeFinite(input.trackSize);
  const overflow = Math.max(0, contentSize - viewportSize);
  if (overflow === 0 || trackSize === 0) {
    return { overflow, thumbSize: trackSize, thumbOffset: 0, visible: false };
  }

  const minimum = Math.min(trackSize, nonNegativeFinite(input.minThumbSize ?? MIN_SCROLLBAR_THUMB_SIZE));
  const proportionalSize = (viewportSize / contentSize) * trackSize;
  const thumbSize = Math.min(trackSize, Math.max(minimum, proportionalSize));
  const travel = Math.max(0, trackSize - thumbSize);
  const thumbOffset = Math.min(travel, Math.max(0, (position / overflow) * travel));
  return { overflow, thumbSize, thumbOffset, visible: true };
}
