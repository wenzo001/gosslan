/**
 * 消息列表的键盘导航（纯函数，便于真值表测试）。
 *
 * 口径按 macOS 列表：↑/↓ 在当前会话的消息间移动，Home/End 到首/末；
 * 容器刚拿到焦点时，↑ 落到最新一条（列表底部），↓ 落到最早一条。
 * 焦点移动的真实 DOM 操作在 `ChatWindow`；这里只回答"下一个下标是谁"。
 */
export type MessageNav = "prev" | "next" | "first" | "last";

/** 把按键映射成导航动作；带修饰键的一律不抢（⌘/Ctrl/Alt 留给全局快捷键）。 */
export function messageNavForKey(key: string): MessageNav | null {
  switch (key) {
    case "ArrowUp":
      return "prev";
    case "ArrowDown":
      return "next";
    case "Home":
      return "first";
    case "End":
      return "last";
    default:
      return null;
  }
}

/** 夹到 [0, length-1]；空列表返回 null（调用方据此不做任何事）。 */
export function clampMessageIndex(index: number, length: number): number | null {
  if (length <= 0) return null;
  return Math.min(length - 1, Math.max(0, Math.trunc(index)));
}

/**
 * 计算移动后的下标。`current === null` = 焦点还没落在某条消息上
 * （容器刚获得焦点）：↑/End 去最新一条，↓/Home 去最早一条。
 */
export function moveMessageIndex(
  current: number | null,
  nav: MessageNav,
  length: number,
): number | null {
  if (length <= 0) return null;
  const last = length - 1;
  if (current === null) {
    if (nav === "prev" || nav === "last") return last;
    return 0;
  }
  const from = clampMessageIndex(current, length)!;
  switch (nav) {
    case "prev":
      return clampMessageIndex(from - 1, length);
    case "next":
      return clampMessageIndex(from + 1, length);
    case "first":
      return 0;
    case "last":
      return last;
  }
}
