import { useEventListener } from "@vueuse/core";
import { emitAction } from "@/utils/appActions";
import { isMac, isMobilePlatform } from "@/utils/platform";
import { matchAppShortcut } from "@/utils/shortcuts";
import { useAppStore } from "@/stores/useAppStore";
import { CHAT_FONT_SIZES } from "@/utils/chatStyle";
import { resetUiScale, stepUiScaleBy } from "@/utils/uiScaleRuntime";
import { uiScaleSupported } from "@/utils/uiScale";

/**
 * 应用级键盘快捷键。
 *
 * 为什么需要：macOS 有原生菜单栏（src-tauri/src/menu.rs）负责 ⌘, / ⌘N / ⌘F 的可见性，
 * 但 Windows / Linux 用的是自绘标题栏、没有菜单栏 —— 快捷键在那里必须自己接。
 * 而且菜单属于"锦上添花"：它初始化失败时应用照常运行，此时快捷键仍应可用。
 *
 * 设计要点：
 *   —— 只处理**带修饰键**的组合，绝不动 ⌘C / ⌘V / ⌘A / ⌘X（那是系统的编辑键，
 *      且已由 macOS 的「编辑」菜单提供，抢过来只会破坏复制粘贴）；
 *   —— 触发的是**应用级动作**而不是直接改组件状态，与原生菜单走同一条路径；
 *   —— 命中判定抽成 `matchAppShortcut` 纯函数（见 utils/shortcuts.ts），
 *      这里只负责「翻译按键 → 动作」并 dispatch；
 *   —— ⌘/Ctrl + "=" / "-" / "0" 是**标准界面缩放**（Apple/浏览器口径，90–200%，全窗口）。
 *      聊天消息字号退到 ⌘/Ctrl + ⌥(Option) + "=" / "-"（它只影响消息内容，不是界面缩放）。
 */

export function useShortcuts() {
  const app = useAppStore();

  /** 在 小/标准/大 三档间上下移动，返回新字号；到边界时原地不动。 */
  function shiftFontSize(dir: 1 | -1) {
    const keys = CHAT_FONT_SIZES.map((f) => f.key);
    const idx = keys.indexOf(app.chatStyle.fontSize);
    const next = keys[Math.min(keys.length - 1, Math.max(0, idx + dir))];
    if (next && next !== app.chatStyle.fontSize) app.setChatStyle({ fontSize: next });
  }

  function onKeydown(e: KeyboardEvent) {
    const mod = isMac ? e.metaKey : e.ctrlKey;
    if (!mod || e.isComposing) return;

    // ⌘/Ctrl + ⌥ = 聊天消息字号（动态字体精神；只影响消息文本，不影响整个界面）。
    if (e.altKey) {
      // macOS 的 Option 会把 e.key 变成 ≠ / – 等字符，必须优先用物理键 code。
      const plus = e.code === "Equal" || e.code === "NumpadAdd" || e.key === "=" || e.key === "+";
      const minus = e.code === "Minus" || e.code === "NumpadSubtract" || e.key === "-";
      if (plus) {
        e.preventDefault();
        shiftFontSize(1);
      } else if (minus) {
        e.preventDefault();
        shiftFontSize(-1);
      }
      return;
    }

    // ⌘/Ctrl + "=" / "-" / "0" = 标准界面缩放（与浏览器/Safari 同语义）；移动端不开放此快捷键。
    if (uiScaleSupported({ mobile: isMobilePlatform })) {
      if (e.key === "0" && !e.shiftKey) {
        e.preventDefault();
        resetUiScale();
        return;
      }
      if (e.key === "=" || e.key === "+") {
        e.preventDefault();
        stepUiScaleBy(1);
        return;
      }
      if (e.key === "-") {
        e.preventDefault();
        stepUiScaleBy(-1);
        return;
      }
    }

    const action = matchAppShortcut({
      mod,
      alt: e.altKey,
      shift: e.shiftKey,
      isComposing: e.isComposing,
      key: e.key,
    });
    if (!action) return;
    e.preventDefault();
    emitAction(action);
  }

  useEventListener(window, "keydown", onKeydown);
}
