/**
 * 界面缩放的运行时（Tauri WebView + 存储 + 跨窗口同步）。
 *
 * 主路径：`getCurrentWebview().setZoom(factor)` —— 与浏览器 ⌘+/− 同语义，图标/间距/命中区
 * 一起缩放；需要 capability `core:webview:allow-set-webview-zoom`。
 * 兜底：Android WebView 上该 API 可能不可用 ⇒ 退回 CSS `zoom`（Chromium 支持，见 fallbackCssZoom）。
 *
 * 存储：`safeStorage`（设备本地偏好，不入备份/不参与身份）。设置窗改动后，其它窗口靠
 * `storage` 事件同步（同源 localStorage 的跨文档事件）。
 */
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { isMobilePlatform } from "@/utils/platform";
import { storageGet, storageSet } from "@/utils/safeStorage";
import {
  UI_SCALE_DEFAULT,
  UI_SCALE_STORAGE_KEY,
  parseUiScale,
  stepUiScale,
  uiScaleFactor,
  uiScaleSupported,
  type UiScalePercent,
} from "@/utils/uiScale";

/** 记录当前实际生效的档位（跨窗口同步/步进都读它，不重复解析存储）。 */
let current: UiScalePercent | null = null;
const uiScaleListeners = new Set<(percent: UiScalePercent) => void>();

/** 界面缩放实际生效档位变化（本窗口快捷键/设置/恢复默认/跨窗口 storage 事件都会通知）。 */
export function onUiScaleChanged(listener: (percent: UiScalePercent) => void): () => void {
  uiScaleListeners.add(listener);
  return () => {
    uiScaleListeners.delete(listener);
  };
}

function notifyUiScaleChanged(percent: UiScalePercent) {
  for (const listener of [...uiScaleListeners]) {
    try {
      listener(percent);
    } catch {
      // 单个订阅者异常不能阻断缩放应用或其它订阅者。
    }
  }
}

function supported(): boolean {
  return uiScaleSupported({ mobile: isMobilePlatform });
}

function appRoot(): HTMLElement | null {
  return typeof document === "undefined" ? null : document.getElementById("app");
}

function fallbackCssZoom(factor: number) {
  const el = appRoot();
  if (!el) return;
  el.style.zoom = factor === 1 ? "" : String(factor);
}

function clearCssZoom() {
  const el = appRoot();
  if (el) el.style.zoom = "";
}

/**
 * 应用一个档位。失败顺序：WebView zoom → CSS zoom。
 *
 * 移动端（Android / iOS）不开放应用级缩放：忽略请求、不写 DOM、也不调用 setZoom
 * （产品决定；Wry Android 的 zoom 是 no-op、CSS zoom 已被原型证伪）。
 */
export async function applyUiScalePercent(percent: UiScalePercent): Promise<void> {
  if (!supported()) {
    current = percent;
    clearCssZoom();
    notifyUiScaleChanged(percent);
    return;
  }
  current = percent;
  notifyUiScaleChanged(percent);
  const factor = uiScaleFactor(percent);
  try {
    await getCurrentWebview().setZoom(factor);
    clearCssZoom();
  } catch {
    fallbackCssZoom(factor);
  }
}

/**
 * 读取存储并应用（每个窗口启动时调用一次）。
 *
 * 移动端按 100% 运行且**不写回/不删除** `gosslan.uiScale`（保留桌面端共用偏好）。
 */
export async function applyStoredUiScale(): Promise<void> {
  if (!supported()) {
    await applyUiScalePercent(UI_SCALE_DEFAULT);
    return;
  }
  await applyUiScalePercent(parseUiScale(storageGet(UI_SCALE_STORAGE_KEY)));
}

/** 设置页改档：先落存储再应用；其它窗口收到 storage 事件后自行应用。移动端不写存储。 */
export function setUiScalePercent(percent: UiScalePercent): UiScalePercent {
  const next = parseUiScale(String(percent));
  if (!supported()) return next;
  storageSet(UI_SCALE_STORAGE_KEY, String(next));
  void applyUiScalePercent(next);
  return next;
}

/** 键盘步进（⌘/Ctrl +/−）：从当前生效档位走一档。 */
export function stepUiScaleBy(dir: 1 | -1): UiScalePercent {
  if (!supported()) return UI_SCALE_DEFAULT;
  const base = current ?? parseUiScale(storageGet(UI_SCALE_STORAGE_KEY));
  return setUiScalePercent(stepUiScale(base, dir));
}

/** ⌘/Ctrl+0：回到 100%。 */
export function resetUiScale(): void {
  setUiScalePercent(UI_SCALE_DEFAULT);
}

/** 跨窗口同步 + 当前窗口的存储事件监听（只在有 window 的环境装）。 */
export function installUiScaleSync(): void {
  if (typeof window === "undefined" || typeof window.addEventListener !== "function") return;
  window.addEventListener("storage", (event) => {
    if (event.key !== UI_SCALE_STORAGE_KEY) return;
    void applyUiScalePercent(parseUiScale(event.newValue));
  });
}

/** 每个窗口入口调用一次：应用存储档位 + 装跨窗口同步。 */
export function bootUiScale(): void {
  installUiScaleSync();
  void applyStoredUiScale();
}
