import type { Ref } from "vue";

/**
 * 「点群成员头像，背景聊天的选中会话被改了」——**dev-only 抓现行器**（方案 §2.4）。
 *
 * 为什么要有它：这个现象 4 轮合成探针（独立挂 ChatWindow / 完整挂 ResponsiveLayout、
 * CDP 真实鼠标 + 厚历史栈）都没复现，静态排查也找不到 avatar → `openConversation` 的路径。
 * 在这种情况下猜一个改动去"修"，修中的概率和闭眼改一样 —— 所以先装一个能在真实现场
 * 抓出**是谁写的、从哪一行写的**的东西，等它咬到再动刀。
 *
 * 三条使用约定：
 * 1. **只在 DEV 生效**（`import.meta.env.DEV`）：生产构建里这个模块整段被摇掉，零成本。
 * 2. 常驻记录最近 `ACTIVE_CONV_TRACE_LIMIT` 次写入（环形缓冲）。不需要先开开关 ——
 *    用户复现完直接把 `window.__gosslan_active_conv_log` 贴回来就行（多一步开关
 *    就会变成"忘了开、复现白跑"）。
 * 3. `window.__gosslan_trace_active_conv = true` 时才额外 `console.trace` 打控制台，
 *    因为常驻打栈会把正常切会话的日志淹掉。
 */

/** 一次 `activeConv` 写入的读数。 */
export interface ActiveConvWrite {
  /** 写入后的值。 */
  value: string | null;
  /** 写入前的值（首次为 null）。 */
  prev: string | null;
  /** 写入时刻（ms）。 */
  at: number;
  /** 调用栈（第一行是 "Error"，后面才是真正的写入点）。 */
  stack: string;
}

/** 环形缓冲上限：够覆盖"进群 → 开面板 → 点头像"这一串，又不至于把内存撑大。 */
export const ACTIVE_CONV_TRACE_LIMIT = 60;

/** 用户复现后要贴回来的全局键。 */
export const ACTIVE_CONV_TRACE_KEY = "__gosslan_active_conv_log";

/** 打开它就额外往控制台打调用栈（默认关，避免日常切会话刷屏）。 */
export const ACTIVE_CONV_TRACE_FLAG = "__gosslan_trace_active_conv";

/**
 * 纯函数：把一次写入推进环形缓冲，返回**新数组**（不改入参，便于单测）。
 * 超过上限丢最旧的 —— 用户复现前那一串无关键写入不会把关键那一条挤掉的是"最近 60 条"，
 * 不是"最早 60 条"。
 */
export function pushActiveConvWrite(
  log: readonly ActiveConvWrite[],
  entry: ActiveConvWrite,
  limit = ACTIVE_CONV_TRACE_LIMIT,
): ActiveConvWrite[] {
  const next = [...log, entry];
  return next.length > limit ? next.slice(next.length - limit) : next;
}

/**
 * 装到真实的 `activeConv` ref 上。返回卸载函数（DEV 外用不到，但保留同形返回值，
 * 调用方不必分支）。
 *
 * `watchImpl` 由调用方注入（`useChatStore` 传 vue 的 `watch`）：这份文件因此**不 import vue**
 * —— `node --test` 能直接 import 它来测环形缓冲，不必把 vue 的单文件构建拉进 Node。
 *
 * ⚠️ 读 DEV 必须先取成局部再判，**不许**写成 `import.meta?.env?.DEV`：vite 只替换
 * 文本形态的 `import.meta.env`，带可选链的写法不会被替换 ⇒ 浏览器里 `import.meta.env`
 * 是 undefined，守卫恒假、追踪器静默不装（探针实测：`traceBefore = -1`）。
 * 先 `const env = import.meta.env` 再 `env?.DEV`：vite 认、Node 下也不会抛。
 */
export function installActiveConvTrace(
  activeConv: Ref<string | null>,
  watchImpl: (source: Ref<string | null>, cb: (value: string | null, prev: string | null) => void) => () => void,
): () => void {
  const env = (import.meta as unknown as { env?: { DEV?: boolean } }).env;
  const dev = env?.DEV === true;
  if (!dev || typeof window === "undefined") return () => {};
  const log: ActiveConvWrite[] = [];
  // 先挂上全局键：用户任何时候 `window.__gosslan_active_conv_log` 都读得到（哪怕是空数组，
  // "空"本身也是读数 —— 说明这次复现期间真的没人写）。
  (window as unknown as Record<string, unknown>)[ACTIVE_CONV_TRACE_KEY] = log;
  return watchImpl(activeConv, (value, prev) => {
    const next = pushActiveConvWrite(log, {
      value: value ?? null,
      prev: prev ?? null,
      at: Date.now(),
      stack: new Error("activeConv write").stack ?? "",
    });
    // 原地替换内容而**不换数组引用**：用户手里拿的可能就是这个数组（控制台已经展开过它）。
    log.length = 0;
    log.push(...next);
    if ((window as unknown as Record<string, unknown>)[ACTIVE_CONV_TRACE_FLAG] === true) {
      console.trace("[activeConv write]", value, prev);
    }
  });
}
