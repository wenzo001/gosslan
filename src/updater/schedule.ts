import { isAndroid, isIOS } from "../utils/platform.ts";
import { shouldRunThrottled } from "../utils/defer.ts";
import type { UpdaterPhase, UpdaterService } from "./service";

export const ONLINE_CHECK_INTERVAL_MS = 30 * 60_000;
export const OFFLINE_CHECK_INTERVAL_MS = 6 * 60 * 60_000;
export const WAKE_CHECK_MIN_GAP_MS = 5 * 60_000;

/** 公网可达时积极检查；明确离线后退避，避免无意义请求。 */
export function autoUpdateDelayMs(reachable: boolean | null): number {
  return reachable === false ? OFFLINE_CHECK_INTERVAL_MS : ONLINE_CHECK_INTERVAL_MS;
}

/** 已有更新卡片/下载任务时不再反复检查，免得闪烁或清掉用户正在看的进度。 */
export function shouldAutoCheck(phase: UpdaterPhase): boolean {
  return phase === "idle" || phase === "up-to-date" || phase === "error";
}

/**
 * 主窗口的持续低优先级检查：启动后查一次，公网可达时每 30 分钟递归检查，
 * 明确离线时退避到 6 小时；窗口重新聚焦或网络恢复时补查。
 *
 * 检查本身只读更新清单，不下载、不安装；移动端仍不进入桌面更新器。
 */
export function scheduleAutoUpdateCheck(
  service: UpdaterService,
  delayMs = 8_000,
  onlineIntervalMs = ONLINE_CHECK_INTERVAL_MS,
  offlineIntervalMs = OFFLINE_CHECK_INTERVAL_MS,
): () => void {
  if (isAndroid || isIOS) return () => {};
  if (typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return () => {};

  let disposed = false;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let lastStartedAt = 0;

  const clearTimer = () => {
    if (timer !== null) clearTimeout(timer);
    timer = null;
  };
  const schedule = (ms: number) => {
    clearTimer();
    if (!disposed) timer = setTimeout(() => void run(false), ms);
  };
  const run = async (fromWake: boolean) => {
    if (disposed) return;
    if (!shouldAutoCheck(service.state.phase)) {
      schedule(onlineIntervalMs);
      return;
    }
    const now = Date.now();
    if (fromWake && !shouldRunThrottled(now, lastStartedAt, WAKE_CHECK_MIN_GAP_MS)) return;
    lastStartedAt = now;
    await service.check(false);
    schedule(service.lastCheckReachable() === false ? offlineIntervalMs : onlineIntervalMs);
  };
  const onWake = () => {
    if (disposed || !shouldAutoCheck(service.state.phase)) return;
    const now = Date.now();
    if (!shouldRunThrottled(now, lastStartedAt, WAKE_CHECK_MIN_GAP_MS)) return;
    clearTimer();
    void run(true);
  };

  schedule(delayMs);
  window.addEventListener("focus", onWake);
  window.addEventListener("online", onWake);
  return () => {
    disposed = true;
    clearTimer();
    window.removeEventListener("focus", onWake);
    window.removeEventListener("online", onWake);
  };
}
