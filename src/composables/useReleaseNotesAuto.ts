/**
 * 主窗口升级说明自动弹出编排（薄层）：启动只读本地状态做轻量判定；
 * 升级候选且未被阻塞时才动态加载正文；seen 只在用户主动关闭自动弹窗后写入。
 */
import { nextTick, onUnmounted, ref, watch } from "vue";
import { useDeviceAuthStore } from "@/stores/useDeviceAuthStore";
import { useShareStore } from "@/stores/useShareStore";
import { storageGet, storageRemove, storageSet, type SafeStorage } from "@/utils/safeStorage";
import {
  canShowReleaseNotesNow,
  decideReleaseNotesAutoShow,
  parseReleaseNotes,
  resolveReleaseNotesStartup,
  seenOnReleaseNotesClose,
} from "@/utils/releaseNotes";
import { hasLegacyAppData, readSeenVersion, writeSeenVersion } from "@/utils/releaseNotesStorage";

export interface ReleaseNotesAutoOptions {
  crash: () => boolean;
  mismatch: () => boolean;
  stall: () => boolean;
  currentVersion: string;
}

export function useReleaseNotesAuto(opts: ReleaseNotesAutoOptions) {
  const open = ref(false);
  const versions = ref<string[]>([]);
  const autoShowing = ref(false);
  let timer: ReturnType<typeof setTimeout> | null = null;
  let done = false;
  let retryListenerBound = false;
  let loading = false;
  let disposed = false;
  let dialogObserver: MutationObserver | undefined;
  let preemptRetriesLeft = 1;
  let pendingMarkSeen: string | null = null;
  let pendingVersions: string[] | null = null;

  const deviceAuth = useDeviceAuthStore();
  const share = useShareStore();
  const storage: SafeStorage = { get: storageGet, set: storageSet, remove: storageRemove };

  function blockedNow(): boolean {
    const dialogOpen = typeof document !== "undefined" && !!document.querySelector('[role="dialog"]');
    return !canShowReleaseNotesNow({
      crash: opts.crash(),
      mismatch: opts.mismatch(),
      stall: opts.stall(),
      deviceAuthPending: !!deviceAuth.pending,
      sharePending: !!share.pending,
      dialogOpen,
      visible: typeof document !== "undefined" ? document.visibilityState === "visible" : true,
      focused: typeof document !== "undefined" ? document.hasFocus() : true,
    });
  }

  function clearRetryListeners() {
    dialogObserver?.disconnect();
    dialogObserver = undefined;
    if (!retryListenerBound || typeof window === "undefined") return;
    window.removeEventListener("focus", onRetryEvent);
    document.removeEventListener("visibilitychange", onRetryEvent);
    retryListenerBound = false;
  }

  function onRetryEvent() {
    if (!retryListenerBound || done || disposed || autoShowing.value || loading) return;
    if (blockedNow()) {
      waitForUnblocked();
      return;
    }
    clearRetryListeners();
    void attemptShow();
  }

  // A startup dialog can close without a window focus/visibility change.
  // Observe only while waiting for an actual dialog to leave the DOM.
  function waitForUnblocked() {
    if (typeof window === "undefined" || disposed || done) return;
    if (!retryListenerBound) {
      retryListenerBound = true;
      window.addEventListener("focus", onRetryEvent);
      document.addEventListener("visibilitychange", onRetryEvent);
    }
    if (!dialogObserver && document.querySelector('[role="dialog"]')) {
      dialogObserver = new MutationObserver(() => {
        if (document.querySelector('[role="dialog"]')) return;
        dialogObserver?.disconnect();
        dialogObserver = undefined;
        onRetryEvent();
      });
      dialogObserver.observe(document.body, { childList: true, subtree: true });
    }
  }

  /** 用户主动关闭（按钮/Esc/遮罩/Android 返回键）：自动弹窗此时才写 seen。 */
  function close() {
    if (autoShowing.value) {
      const seen = seenOnReleaseNotesClose("user", pendingMarkSeen ?? "");
      if (seen) writeSeenVersion(storage, seen);
      pendingMarkSeen = null;
      pendingVersions = null;
      autoShowing.value = false;
      done = true;
    }
    open.value = false;
    versions.value = [];
  }

  /** 展示后被抢占（崩溃/版本不匹配/设备认证/分享/失焦）：收起且不标 seen，本启动周期最多重试一次。 */
  function hideAuto() {
    if (!autoShowing.value) return;
    open.value = false;
    versions.value = [];
    autoShowing.value = false;
    if (preemptRetriesLeft > 0) {
      preemptRetriesLeft -= 1;
      waitForUnblocked();
    } else {
      done = true;
      pendingVersions = null;
      pendingMarkSeen = null;
    }
  }

  async function attemptShow(): Promise<void> {
    if (done || disposed || loading || autoShowing.value) return;
    if (blockedNow()) {
      waitForUnblocked();
      return;
    }
    loading = true;
    try {
      if (!pendingVersions) {
        const { loadReleaseNotesData } = await import("@/data/releaseNotesLoader");
        if (disposed) return;
        const { CHANGELOG_RAW } = await loadReleaseNotesData();
        if (disposed) return;
        const decision = decideReleaseNotesAutoShow({
          currentVersion: opts.currentVersion,
          storedSeen: readSeenVersion(storage),
          legacyDataPresent: hasLegacyAppData(storage),
          sections: parseReleaseNotes(CHANGELOG_RAW),
        });
        if (!decision.show) {
          if (decision.markSeen) writeSeenVersion(storage, decision.markSeen);
          done = true;
          return;
        }
        pendingVersions = decision.versions;
        pendingMarkSeen = decision.markSeen;
      }
      // 竞态收口：动态加载正文/解析 releaseNotes 期间，权限框（设备认证/分享）、
      // Crash/版本/卡顿、已有 dialog、窗口失焦或隐藏都可能出现；加载完成后必须
      // 再判一次阻塞条件，绝不把“加载期间被挡住”当成已展示（更不能写 seen）。
      if (blockedNow()) {
        waitForUnblocked();
        return;
      }
      clearRetryListeners();
      versions.value = pendingVersions;
      autoShowing.value = true;
      open.value = true;
    } catch (e) {
      console.error("[release-notes] 自动弹窗检查失败（忽略）", e);
    } finally {
      loading = false;
    }
  }

  async function maybeShow(initFailed: boolean): Promise<void> {
    if (initFailed || done) return;
    await nextTick();
    await new Promise<void>((resolve) => {
      timer = setTimeout(resolve, 600);
    });
    timer = null;
    if (done || disposed) return;
    const startup = resolveReleaseNotesStartup({
      currentVersion: opts.currentVersion,
      storedSeen: readSeenVersion(storage),
      legacyDataPresent: hasLegacyAppData(storage),
    });
    if (startup.action === "none") {
      done = true;
      return;
    }
    if (startup.action === "mark-seen") {
      if (startup.markSeen) writeSeenVersion(storage, startup.markSeen);
      done = true;
      return;
    }
    await attemptShow();
  }

  watch(
    [() => opts.crash(), () => opts.mismatch(), () => opts.stall(), () => deviceAuth.pending, () => share.pending],
    () => {
      if (autoShowing.value && blockedNow()) hideAuto();
      else if (!autoShowing.value) onRetryEvent();
    },
  );

  function onVisibilityOrFocusChange() {
    if (!autoShowing.value || typeof document === "undefined") return;
    if (document.visibilityState !== "visible" || !document.hasFocus()) hideAuto();
  }

  if (typeof window !== "undefined" && typeof document !== "undefined") {
    window.addEventListener("blur", onVisibilityOrFocusChange);
    document.addEventListener("visibilitychange", onVisibilityOrFocusChange);
    onUnmounted(() => {
      disposed = true;
      if (timer) clearTimeout(timer);
      clearRetryListeners();
      window.removeEventListener("blur", onVisibilityOrFocusChange);
      document.removeEventListener("visibilitychange", onVisibilityOrFocusChange);
    });
  } else {
    onUnmounted(() => {
      disposed = true;
      if (timer) clearTimeout(timer);
    });
  }

  return { open, versions, autoShowing, maybeShow, close };
}
