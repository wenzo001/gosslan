/**
 * 浏览器噪声型 window error 的过滤判据。
 *
 * ResizeObserver 在回调里改布局、同帧内又触发下一轮通知时，Chromium/WebView 会把
 * `ResizeObserver loop completed with undelivered notifications.`（Safari 旧版为
 * `ResizeObserver loop limit exceeded`）派发到 window error。它不代表脚本异常，
 * 也不影响功能；继续上报只会把真正的 FRONTEND_ERROR 挤出日志。
 */
const RESIZE_OBSERVER_NOISE =
  /^ResizeObserver loop (?:completed with undelivered notifications\.?|limit exceeded\.?)$/;

export function isIgnorableWindowError(message: unknown): boolean {
  return typeof message === "string" && RESIZE_OBSERVER_NOISE.test(message.trim());
}
