/** 只把真正移动的帧纳入分位数；触边尝试单列，空样本不报告帧时间。 */
export async function measureScroll(
  el: Pick<HTMLElement, "scrollTop">, nextFrame: () => Promise<unknown>,
  steps: number, stepPx: number, fromBottom: boolean,
) {
  const frames: number[] = [];
  let scrolledPx = 0;
  let boundarySteps = 0;
  const start = performance.now();
  for (let i = 0; i < steps; i++) {
    const before = el.scrollTop;
    const t = performance.now();
    el.scrollTop = before + (fromBottom ? -stepPx : stepPx);
    // 原生滚动会同步夹到边界。不要把下一帧的虚拟列表锚点校正算成主动移动。
    const moved = Math.abs(el.scrollTop - before);
    if (!moved) {
      boundarySteps = steps - i;
      break;
    }
    scrolledPx += moved;
    await nextFrame();
    frames.push(performance.now() - t);
  }
  const wallMs = performance.now() - start;
  frames.sort((a, b) => a - b);
  const pct = (p: number) => frames.length
    ? +frames[Math.min(frames.length - 1, Math.floor(frames.length * p))]!.toFixed(1)
    : null;
  return {
    steps: frames.length, boundarySteps, scrolledPx, wallMs: Math.round(wallMs),
    avgFrameMs: frames.length ? +(wallMs / frames.length).toFixed(1) : null,
    p50: pct(0.5), p95: pct(0.95), maxFrameMs: pct(1),
    longFramesOver50ms: frames.filter((f) => f > 50).length,
  };
}
