import { getCurrentScope, onScopeDispose, shallowRef, watch, type Ref } from "vue";

/**
 * 给"每拍都在换引用"的数据加一层**稳定窗口**：只有新值连续成立 `stableMs` 才提交到界面。
 *
 * ## 为什么需要它（2026-12-02 用户报「资料页一直在闪」）
 * 后端节点表在 300ms 合并窗口里最多推 3 次/秒（`state.rs::spawn_peer_emitter`），
 * 链路表每次重算都会让 `peers` 换引用。连接方式 / IP / 端口这些字段本身是**离散状态**，
 * 但在多路径（局域网 + 中继）并存时会在两条之间抖动 —— 界面上就是那一行字反复变、
 * 行高跟着跳，用户读到的不是"更新"，是"页面在闪"。
 *
 * 这里不做任何业务判断，只回答一件事：**这个值已经稳定了多久**。
 * 判据留在调用方（哪个字段值得等、等多久），本函数只管计时与提交。
 *
 * ## 三条容易写错的地方
 * 1. **同一状态反复到达时不能重置计时**。快照每 300ms 推一次相同的值，若每次都重置，
 *    2.5 秒的窗口永远不会结束、新值永远提交不了。所以只在新签名与上一次观察不同时才重排。
 * 2. **抖回已展示的值要立刻取消计时**，否则窗口到点会把旧值再写一遍（触发一次无意义的重绘）。
 * 3. **`urgent` 是给"必须马上说"的状态留的出口**：上线要立刻看见，离线可以等 2 秒确认
 *    —— 两者用同一个窗口会导致上线慢半拍，或离线闪一下就消失。
 */
export interface StableValueOptions<T> {
  /** 新值需要连续成立多久才提交（毫秒）。默认 2500（用户拍板 2–3 秒）。 */
  stableMs?: number;
  /** 判定"同一个状态"的依据。默认 `JSON.stringify`：字段少、纯值，够用且不用维护字段表。 */
  signature?: (value: T) => string;
  /** 命中即立刻提交，不等窗口（例如在线状态由离线翻成在线）。第二个参数是**当前已展示的值**。 */
  urgent?: (value: T, previous: T) => boolean;
}

function defaultSignature<T>(value: T): string {
  try {
    return JSON.stringify(value) ?? "";
  } catch {
    // 循环引用不该让整页崩掉：退回"每次都算变化"，最差也只是退回未加窗口的行为。
    return String(Math.random());
  }
}

export function useStableValue<T>(
  source: () => T,
  options: StableValueOptions<T> = {},
): Ref<T> {
  const stableMs = options.stableMs ?? 2500;
  const signature = options.signature ?? defaultSignature;

  const initial = source();
  const stable = shallowRef<T>(initial) as Ref<T>;
  /** 已经提交到界面的那个值的签名。 */
  let committed = signature(initial);
  /** 最近一次观察到的签名（用来判断"是不是同一个状态又推了一遍"）。 */
  let seen = committed;
  let timer: ReturnType<typeof setTimeout> | null = null;

  function cancel() {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
  }

  function commit(value: T, sig: string) {
    stable.value = value;
    committed = sig;
  }

  watch(
    source,
    (value) => {
      const sig = signature(value);
      // 同一个状态被快照重复推来：让当前窗口继续跑，不要每 300ms 把计时清零。
      if (sig === seen) return;
      seen = sig;
      cancel();
      // 抖回界面上已经显示的值：什么都不用做（此刻取消计时即可）。
      if (sig === committed) return;
      if (options.urgent?.(value, stable.value)) {
        commit(value, sig);
        return;
      }
      timer = setTimeout(() => {
        timer = null;
        commit(value, sig);
      }, stableMs);
    },
    { flush: "sync" },
  );

  // 组件/作用域销毁时留下一个活着的定时器，等于让旧实例在卸载后还能写一次值。
  if (getCurrentScope()) onScopeDispose(cancel);

  return stable;
}
