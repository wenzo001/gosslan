/**
 * 系统外观的唯一口径（2026-12-11 Apple 标准批次）。
 *
 * HIG `dark-mode.md › Best practices`：「**Avoid offering an app-specific appearance setting.**
 * ... they may think your app is broken because it doesn't respond to their systemwide appearance
 * choice.」因此应用不再提供「跟随系统 / 浅色 / 深色」三态开关，**完全跟随系统**。
 *
 * 保留两个存储键常量只为清理历史数据（旧版本写过显式模式；现在一律忽略并删除）。
 * 首屏脚本 `src/boot/theme-boot.js` 无法 import 本模块，它单独实现同一件事；
 * 两边一致性由 `systemAppearance.test.ts` 的源码判据钉住。
 */

/** 旧版外观三态的存储键（只用于清理，不再读写）。 */
export const APPEARANCE_STORAGE_KEY = "gosslan.appearance";

/** 更旧版本（≤2.0.3）的深色布尔键（只用于清理，不再读写）。 */
export const LEGACY_DARK_STORAGE_KEY = "gosslan.dark";

/** 系统当前是否深色。拿不到 `matchMedia`（极旧 WebView）时按浅色 —— 宁可少做一次深色，也不瞎猜成深色闪一下。 */
export function systemPrefersDark(): boolean {
  try {
    return typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(prefers-color-scheme: dark)").matches
      : false;
  } catch {
    return false;
  }
}
