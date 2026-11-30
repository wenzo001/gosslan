<script setup lang="ts">
/**
 * 消息虚拟列表 —— **@tanstack/vue-virtual** 实现（2026-10-25 迁移）。
 *
 * 迁移前是手写的前缀和 + 二分 + 自建 ResizeObserver；现在几何、可视区间、
 * 动态行测量全部交给 TanStack，应用只保留"产品语义"：
 *   · `pinned`（是否贴底）/ 「回到最新」按钮 / 用户上滚豁免；
 *   · 切会话后的收敛窗口（避免测量风暴来回拽滚动条）；
 *   · 历史 prepend 的锚定（TanStack `anchorTo: "end"` 负责）；
 *   · 跳转落定（`scrollToIndex` 粗定位 + 真实 DOM 轮询校正）；
 *   · 滚动位置读取/恢复（`getScrollTop`/`scrollToOffset`，供会话切换）。
 *
 * 对外 API（props / emits / defineExpose）与迁移前**逐字相同**，ChatWindow 与
 * perf/vlist 不需要改调用点。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import { useEventListener } from "@vueuse/core";
import { useVirtualizer, type VirtualItem, type Virtualizer } from "@tanstack/vue-virtual";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import { classifyItemsChange } from "@/utils/scrollIntent";
import { deferLayoutReadsFor, invalidatePreviewLayout } from "@/composables/usePreviewColumns";
import { computeListBuffer } from "@/utils/listBuffer";
import { gapAtBottom, shouldShowBackToLatest } from "@/utils/backToLatest";
import { advanceBubbleCacheGeneration } from "@/utils/messageHeight";
import { createRemeasurePreservingAnchor } from "@/utils/remeasurePreservingAnchor";

const props = withDefaults(
  defineProps<{
    items: any[];
    estimateHeight: (item: any, index?: number) => number;
    overscan?: number;
    /** 切换会话（末条 key 变化）时是否自动贴底；未读跳转场景由父组件关掉，改走 scrollToIndex */
    autoScrollOnSwap?: boolean;
    /**
     * 布局签名（字号等**真正改变几何**的度量）。变化时清空测量缓存并重测：
     * 宽度/字体变了而继续用旧高度
     * 会让前插/跳转落到错位置。窗口宽度变化由容器 ResizeObserver 现读，不靠父组件传。
     */
    layoutKey?: string;
    /**
     * 当前会话的稳定标识（ChatWindow 传 `activeConv`）。
     *
     * 这是"切会话"的**唯一判据**：此前用"末条 key 变了"代替，结果把「末尾追加一条新消息」
     * 也当成切会话 ⇒ 用户读历史时被一帧拽到底部（2026-10-25 P0，实测 +70,702px）。
     * 同一会话内的整表刷新（重连/重载）不算切换，锚点由 TanStack 保留。
     */
    conversationKey?: string;
    /**
     * 作为**实时日志区域**播报（用户 2026-09-12 HIG 审查）：聊天列表的核心事件是
     * "来了新消息"，但本组件此前没有任何 live region ⇒ 读屏用户**完全听不到新消息**。
     * 打开后容器带 `role="log" aria-live="polite" aria-relevant="additions"`。
     */
    live?: boolean;
  }>(),
  { overscan: 6, autoScrollOnSwap: true, layoutKey: "", conversationKey: "", live: false },
);

const emit = defineEmits<{
  (e: "loadMore"): void;
  (e: "nearBottom", v: boolean): void;
  /**
   * 「回到最新」按钮的可见性：按**现算几何**判定，crossing-only（只在跨越阈值时发一次）。
   *
   * 为什么不复用 `nearBottom`：那个事件在收敛窗口内不更新（见 `computeScrollState`），
   * 而且它的语义是"要不要贴底"。按钮需要的是"此刻到底离底多远"，两者不能混用。
   */
  (e: "offBottom", v: boolean): void;
  /** 精确贴底（gap≤1px），用于清除“N 条新消息”提示；不受 150px nearBottom 容差影响。 */
  (e: "atBottom", v: boolean): void;
}>();

/**
 * 滚动几何的唯一入口 = OverlayScroll 的 **viewport**（2026-11-20 迁移）。
 *
 * host 自己不滚（OS 把内容搬进它建的视口），所以 `scrollTop/scrollHeight/clientHeight`
 * 一律读视口。视口的盒子与 host 完全重合（host 不设 padding）⇒ 所有基于
 * `getBoundingClientRect()` 的行位置算术**逐像素不变**，只是换了个元素读。
 */
const osRef = ref<InstanceType<typeof OverlayScroll> | null>(null);
const container = computed<HTMLElement | null>(() => osRef.value?.scrollElement() ?? null);

/** 消息身份：持久本地 id 优先；其次 msg_id；再次行 id。**绝不回退数组下标**。 */
function keyOf(it: any): string {
  return String(it?.local_id ?? it?.msg_id ?? it?.id ?? "");
}

// ---------------- 自适应缓冲（范围扩展器，O(1)） ----------------
//
// 为什么不是"把 overscan 调大"：条目数缓冲在长行/短行混合时与像素脱钩。
// 实测 400px/帧时 overscan=6 有 45/90 帧白带，overscan=36 才能归零；但同样 36 在
// 800px/帧时把 DOM 拉到 81 行、p95 97ms、单帧 700ms（更差）。⇒ 按速度/视口/平均行高算，
// 并且有硬上限；方向优先给前进侧。
const edgeBuffer = { forward: 0, backward: 0 };
/**
 * 是否把 RO 测量合到一帧：**只在切会话的收敛窗口内**为 true。
 * 平时 false（逐条、绘制前测量）——贴底时也要逐条，否则"加表情先掉 40px 再弹回"
 * （scrollreact 的 8 帧判据就是抓这个）。
 * 必须在 `useVirtualizer` **之前**声明：options 的 computed 在 setup 阶段就会求值，
 * 引用后面才 `let` 的变量会直接 TDZ。
 */
let roBatched = false;
let velocity = 0;
let lastVelocityTop = 0;
let velocityReady = false;

/**
 * 切会话**首帧**的 overscan 预算（双向各 2 行，而不是 props 的 6）。
 *
 * 为什么（2026-11-26 用户实测「点列表切换，右边要顿一下」）：切换那一帧实际渲染
 * **22 行**、`h` 只有 431px —— 视口内约 10 行，
 * 另外 12 行全是 `overscan 6 × 双向`。而这一帧用户**还没滚**，预渲染的 12 行
 * 纯属白付：每行 `MessageItem` 挂载 ≈ 11~20ms ⇒ 130~240ms。
 *
 * ⚠️ 必须在 **pre-flush**（items 变化那一帧之前）设上：等 post 的 `onItemsChanged`
 * 再设，那一帧已经按 6 双向渲染完了 —— 削的就是那一帧。
 * ⚠️ 同样必须在 `useVirtualizer` **之前**声明（同 `roBatched` 的理由：TDZ）。
 *
 * ⚠️ **恢复不能定时**（第一版是"240ms 后恢复"，用户第三次实测打脸）：240ms 恰好落在
 * 切换后主线程还在忙的窗口里，而"恢复"本身要改 virtualizer 的 options ⇒ 又把那 12 行
 * **再挂一遍**。实测就是切换首帧 5~10 行、两帧后 12~20 行，中间那 150~400ms
 * 全是这次"恢复"付的 —— 一次切换变成两次全量渲染。
 * 现在的口径：**用户一动手（滚轮/触摸/按住滑块）才恢复**（`onUserInput`），
 * 没动手就一直按 2 行预渲染（本来也用不着）。代价：切换后第一次滚动那一帧会补挂
 * 那几行预渲染 —— 但那一帧本来就要挂新进入视口的行，是同一笔开销。
 */
const TIGHT_OVERSCAN = 2;
const tightOverscan = ref(false);
/** 用户开始操作 ⇒ 立刻回到完整预渲染（只改 options，不主动触发滚动）。 */
function restoreOverscanNow() {
  if (tightOverscan.value) tightOverscan.value = false;
}

/** 非响应式：TanStack 在 range 变化时会重新调用它，读到的是本帧最新值。 */
function rangeExtractor(range: {
  startIndex: number;
  endIndex: number;
  count: number;
  overscan: number;
  lanes?: number;
}): number[] {
  // ⚠️ 自定义 extractor **替换**库的默认实现，默认里那份 `overscan` 必须自己补回来：
  // 漏了它等于 overscan=0（实测：首帧只有 11 行、200px/帧时白带 16/90）。
  const base = range.overscan * Math.max(range.lanes ?? 1, 1);
  const start = Math.max(0, range.startIndex - base - edgeBuffer.backward);
  const end = Math.min(range.count - 1, range.endIndex + base + edgeBuffer.forward);
  const out: number[] = [];
  for (let i = start; i <= end; i++) out.push(i);
  return out;
}

/** 每帧只做一次 O(1) 算术；绝不在滚动处理器里遍历条目。 */
function updateBufferFromScroll(top: number) {
  const el = container.value;
  if (!el) return;
  const delta = top - lastVelocityTop;
  lastVelocityTop = top;
  // 一次超过两屏的位移是跳转（原生恢复 / 外部写 scrollTop），不是甩动：
  // 把 7 万 px 当成速度会让缓冲瞬间顶到上限并一直留着一屏多余的行。
  velocity = Math.abs(delta) > el.clientHeight * 2 ? 0 : velocity * 0.55 + delta * 0.45;
  const total = virtualizer.value.getTotalSize();
  const avg = props.items.length > 0 ? total / props.items.length : 0;
  const next = computeListBuffer({
    viewport: el.clientHeight,
    velocity,
    avgRow: avg,
    overscan: props.overscan,
  });
  if (next.forward !== edgeBuffer.forward || next.backward !== edgeBuffer.backward) {
    edgeBuffer.forward = next.forward;
    edgeBuffer.backward = next.backward;
  }
}

/** 程序化跳转/换会话后速度必须归零，否则会拿上一段的甩动速度去预渲染一大片。 */
function resetBuffer() {
  velocity = 0;
  velocityReady = false;
  lastVelocityTop = container.value?.scrollTop ?? 0;
  edgeBuffer.forward = 0;
  edgeBuffer.backward = 0;
}

/** 收敛窗口内合批测量；窗口结束恢复逐条（绘制前）。 */
function setRoBatched(next: boolean) {
  if (roBatched === next) return;
  roBatched = next;
  const v = virtualizer.value;
  if (v) v.options.useAnimationFrameWithResizeObserver = next;
}

/**
 * TanStack 的关键选项：
 * - `anchorTo: "end"`：count/edge key 变化时按"当前视口里那一条"重算偏移 ⇒
 *   历史 prepend 不再需要手写 `prevFirstKey`，且不会把用户正在读的那屏顶走。
 * - `followOnAppend: false`：追加贴底由本组件的 `pinned`/`schedulePin` 独占（用户上滚后不被抢）；
 *   实测回调里还会按总高增量同步跟一次（见 `measureElement`），避免贴底晚一帧。
 * - `rangeExtractor`：按速度/视口/平均行高扩展预渲染范围（见 `edgeBuffer`），替代固定条目 overscan。
 * - `measureElement` 默认按真实 border-box 高度测；这里换成"高度 <= 0 时不用 0 覆盖"
 *   的版本 —— 隐藏/未布局的行测到 0 会把后续 top 全塌到顶部。
 * - options 里显式读 `props.items`：数组被**同长度替换**时也要触发 setOptions，
 *   否则 anchor 逻辑看不到新的首尾 key。
 */
const virtualizer = useVirtualizer(
  computed(() => {
    void props.items;
    void props.items.length;
    void props.overscan;
    void tightOverscan.value;
    return {
      count: props.items.length,
      getScrollElement: () => container.value,
      estimateSize: (i: number) => props.estimateHeight(props.items[i], i),
      overscan: tightOverscan.value ? Math.min(props.overscan, TIGHT_OVERSCAN) : props.overscan,
      rangeExtractor,
      getItemKey: (i: number) => keyOf(props.items[i]),
      anchorTo: "end" as const,
      // 追加贴底由本组件的 `pinned`/`schedulePin` 独占：开着库的 follow 会在
      // 切会话/高度收敛期间再写一次 scrollTop，与自研收敛窗口抢滚动条。
      followOnAppend: false,
      // `anchorTo:"end"` 还带一条"在底部时每次实测都按总高度增量同步写 scrollTop"的路径；
      // 它按**每次 RO 条目**各写一次，切会话/图片改高时 6 条实测就是 6 次方向相反的写入
      // （探针实测 reversals 5，阈值 3）。把阈值设成 -1 关掉这条路径：贴底由本组件的
      // `measureElement`（同步跟 delta）+ `schedulePin`（rAF 兜底）负责 —— 单一所有者，
      // 也仍然保留 prepend 的按键锚定。
      scrollEndThreshold: -1,
      indexAttribute: "data-index",
      // 平时 false：RO 在**绘制前**逐条测，避免"先按估算画一帧"的白带
      // （实测 400px/帧 45/90 → 19/90，800px/帧 83/90 → 33/90）。
      // 只在切会话的收敛窗口内由 `setRoBatched(true)` 合批：那一阵有 6+ 条实测同时到达，
      // 逐条写 scrollTop 会出现方向反转（vlist 探针 reversals 5，阈值 3）；安静后恢复逐条。
      useAnimationFrameWithResizeObserver: roBatched,
      measureElement: (
        element: HTMLElement,
        entry: ResizeObserverEntry | undefined,
        instance: Virtualizer<HTMLElement, HTMLElement>,
      ): number => {
        const size =
          entry?.borderBoxSize?.[0]?.blockSize ??
          element.getBoundingClientRect().height;
        const raw = Number(element.getAttribute("data-index"));
        const index = Number.isFinite(raw) ? raw : 0;
        const key = keyOf(props.items[index]);
        const prev = instance.itemSizeCache.get(key);
        if (!Number.isFinite(size) || size <= 0) {
          // 隐藏 / 未布局：保留上一次实测或估算值，绝不把 0 写进测量表。
          if (typeof prev === "number" && prev > 0) return prev;
          return props.estimateHeight(props.items[index], index);
        }
        // 与旧 `commitHeight` 同一口径：保留两位小数（半像素白线），但 <=1px 的变化不重排。
        // TanStack 默认对每次 RO 都写缓存 ⇒ 亚像素抖动会让 totalSize 每帧变一次，
        // 贴底态就会每帧重写 scrollTop（走查实测切会话出现 5 次方向反转）。
        const rounded = Math.round(size * 100) / 100;
        if (typeof prev === "number" && Math.abs(prev - rounded) <= 1) return prev;
        // 贴底态的**同步**跟随：RO 回调发生在布局后、绘制前；此刻写 scrollTop 增量，
        // 这一帧就是贴着底的。交给 `schedulePin`（rAF）会晚一帧 —— scrollreact 实测
        // 首帧 gap 40px（用户看到的就是"加表情先掉一下再弹回"）。
        // 只跟总高度增量，不重写 scrollHeight：Vue 还没把新总高 patch 上去。
        const el = container.value;
        if (pinned && !recentScrollUp() && Date.now() >= pinHoldUntil) {
          const oldSize = typeof prev === "number" ? prev : props.estimateHeight(props.items[index], index);
          const delta = rounded - oldSize;
          // 新追加、且完全在视口下方的行：它的高度变化还没进入“用户看到的底部”，
          // 先补 scrollTop 会把视口往上拽 39px，随后 append 的贴底再把它推回去 ⇒ 一帧闪烁。
          // 贴底跟随由 append 的贴底负责；这里只补视口内/上方的行。
          let belowViewport = false;
          let aboveViewport = false;
          if (el) {
            const cr = el.getBoundingClientRect();
            const nr = element.getBoundingClientRect();
            const rowTop = nr.top - cr.top;
            const rowBottom = nr.bottom - cr.top;
            belowViewport = rowTop >= el.clientHeight - 0.5;
            aboveViewport = rowBottom <= 0.5;
          }
          // 贴底时：
          // · 变高（delta>0）跟着底部走，除非整行还在视口下方（append 的贴底负责）；
          // · 变矮（delta<0）只补“整行在视口上方”的行；视口内/底部的变矮交给贴底跟随，
          //   否则会先往上拽、再被 append 推回（实测 39px 来回闪）。
          const shouldFollow = delta > 0 ? !belowViewport : aboveViewport;
          if (el && shouldFollow && Math.abs(delta) > 0.5) {
            setScrollTop(el.scrollTop + delta);
          }
        }
        return rounded;
      },
    };
  }),
);

const virtualItems = computed(() => virtualizer.value.getVirtualItems());
const totalSize = computed(() => virtualizer.value.getTotalSize());

/** 行测量入口：高度 <= 0 时不写缓存（隐藏/未布局）。 */
function measureRowRef(el: unknown) {
  if (!(el instanceof HTMLElement)) return;
  if (el.getBoundingClientRect().height <= 0) return;
  virtualizer.value.measureElement(el);
}

/** 滚出屏幕的行不再需要实测值：缓存超过上限就整体重测（按会话 × 1000 条留足余量）。 */
const MAX_MEASURED_KEYS = 6_000;
function boundMeasureCache() {
  if (virtualizer.value.itemSizeCache.size > MAX_MEASURED_KEYS) {
    virtualizer.value.measure();
  }
}

// ---------------- 滚动状态机（贴底 / 「回到最新」按钮 / 用户上滚豁免） ----------------
let raf = 0;
let pinned = true;
/**
 * 「回到最新」按钮此刻该不该出现（按几何现算，与 `pinned` 分开维护）。
 * 初始 false：首帧还没量，先不给按钮（避免"贴着底部却先闪一下按钮"）。
 */
let offBottom = false;
let atBottom = true;
let prevScrollTop = 0;
let lastScrollUpAt = 0;
let suppressNearBottomUntil = 0;
let settleTimer = 0;
let pinHoldUntil = 0;
let pinHoldHardUntil = 0;
const SWAP_SETTLE_QUIET_MS = 120;
const SWAP_SETTLE_MAX_MS = 900;
let pinRaf = 0;
/** 置位：下一次 computeScrollState 把 scrollTop 下降视为程序化滚动，不计用户上滚。 */
let programmaticTop = false;

/** 距底部 150px 内视为底部：容忍高度估算与实测的抖动 */
const NEAR_BOTTOM_THRESHOLD = 150;

/** 近 ms 毫秒内用户是否向上滚动过（父组件贴底前应检查）。 */
function recentScrollUp(ms = 1200): boolean {
  return Date.now() - lastScrollUpAt < ms;
}

/**
 * "视口上方那一行变高"要不要自动补 scrollTop。
 *
 * 与 TanStack 默认规则同形（首次测量：top 在视口上方；重测：整行完全在视口上方），
 * 外加两条产品口径：用户刚上滚 1.2s 内不抢；贴底态交给 `schedulePin` 统一钉底。
 */
virtualizer.value.shouldAdjustScrollPositionOnItemSizeChange = (
  item: VirtualItem,
  _delta: number,
  inst: Virtualizer<HTMLElement, HTMLElement>,
) => {
  const offset = inst.scrollOffset ?? 0;
  // **收敛窗口内**（切会话/整表替换的测量风暴）仍由应用独占贴底：那一阵会有几十条行同时改高，
  // 库逐条补偿会写出方向反转（`vlist` 的"切换会话后滚动位置收敛"就是抓这个的）。
  // 窗口外：完全在视口上方的行**一律补**（防浏览器把 scrollTop 夹到新最大值 —— 见下）。
  if (Date.now() < pinHoldUntil) return false;
  // **整行完全在视口上方** ⇒ 一律补，**贴底与否都补**（2026-10-27 实测修正）。
  //
  // 旧版在这里 `if (pinned) return false;`，把补偿全交给 `measureElement` 的同步跟写。
  // 但那条只跟"视口内/上方增长"，收缩时只补"整行在视口上方"……而一旦 `pinned` 为真，
  // 这条判据**也不再被调用** ⇒ 上方行收缩时两条路都不补，于是浏览器把 scrollTop 夹到新的
  // 最大值：用户停在离底 60px，内容收缩 84px ⇒ 直接被夹到底部（实测 gapAtSet 60 → gapPre 0，
  // 且静置期**零 JS 写入**，纯 clamp）。这正是用户报的"停稳后自己跳回底部"。
  // 其余情况（跨上沿/视口内/下方）仍交给 `measureElement` 的同步跟写：
  //   · 贴底：增长跟底、收缩只补整行在上方；
  //   · 非贴底：不动。
  return item.start + item.size <= offset;
};

/** 统一入口写 scrollTop：标记为程序化滚动，避免被当成用户上滚。 */
function setScrollTop(v: number) {
  const el = container.value;
  if (!el) return;
  programmaticTop = true;
  el.scrollTop = v;
}

/**
 * 贴底态切换的**唯一出口**：同步 `nearBottom`，并切换 RO 测量批次策略。
 * - 阅读（false）：逐条、绘制前测量 ⇒ 不给"估算高度"任何被画出去的机会；
 * - 贴底（true）：一帧合批 ⇒ 多条实测不会在同一帧里来回改 scrollTop。
 * 直接改运行时 options（库在 RO 回调里现读），不重建虚拟器、不触发 anchor 重算。
 */
function setPinning(next: boolean) {
  if (pinned === next) return;
  pinned = next;
  emit("nearBottom", next);
}

function suppressTransient() {
  suppressNearBottomUntil = Math.max(suppressNearBottomUntil, Date.now() + 300);
}

/**
 * 收敛窗口：切换会话后不逐次贴底，等高度安静下来再统一贴一次。
 * 用户 2026-10-22 实测：切到群聊时滚动区小幅快速抖动一阵才停。
 */
function armSettleHold() {
  setRoBatched(true);
  const now = Date.now();
  if (!pinHoldHardUntil) pinHoldHardUntil = now + SWAP_SETTLE_MAX_MS;
  pinHoldUntil = Math.min(pinHoldHardUntil, now + SWAP_SETTLE_QUIET_MS);
  if (settleTimer) {
    window.clearTimeout(settleTimer);
    settleTimer = 0;
  }
  settleTimer = window.setTimeout(() => {
    settleTimer = 0;
    pinHoldUntil = 0;
    pinHoldHardUntil = 0;
    // 收口这一刻同时结束瞬态窗口：否则 computeScrollState 会再排一个 pin 定时器，
    // 两个定时器各写一次 scrollTop（走查实测 1000 条切会话出现 5 次方向反转）。
    suppressNearBottomUntil = 0;
    // 窗口结束：恢复逐条测量（绘制前），再按当前几何/上滚记录决定贴底。
    // 顺序是语义：先按当前几何/上滚记录更新 pinned，再决定要不要贴底。
    // 反过来会在"用户已在静默期上翻"时用旧的 pinned=true 抢回滚动条。
    setRoBatched(false);
    computeScrollState();
    pinToBottom();
  }, Math.max(0, pinHoldUntil - now) + 16);
}

/** 贴底也按帧合并：一次重测风暴只写一次 scrollTop。 */
function schedulePin() {
  if (pinRaf) return;
  pinRaf = requestAnimationFrame(() => {
    pinRaf = 0;
    const el = container.value;
    if (!el) return;
    if (el.scrollTop < prevScrollTop - 1 && !programmaticTop
      && el.scrollHeight - el.scrollTop - el.clientHeight > 1) {
      lastScrollUpAt = Date.now();
      setPinning(false);
      computeScrollState();
      return;
    }
    if (pinned && !recentScrollUp() && el.scrollHeight - el.scrollTop - el.clientHeight > 1) {
      setScrollTop(el.scrollHeight);
    }
    computeScrollState();
  });
}

/** 若处于贴底吸附态，把视口钉到当前真实底部。 */
function pinToBottom() {
  const el = container.value;
  if (el && pinned && !recentScrollUp() && el.scrollHeight - el.scrollTop - el.clientHeight > 1) {
    setScrollTop(el.scrollHeight);
  }
}

function computeScrollState() {
  const el = container.value;
  if (!el) return;
  const settling = Date.now() < suppressNearBottomUntil;
  const top = el.scrollTop;
  noteTopAnchor();
  if (!velocityReady) {
    lastVelocityTop = top;
    velocityReady = true;
  } else if (top !== lastVelocityTop) {
    updateBufferFromScroll(top);
  }
  if (!programmaticTop && el.scrollTop < prevScrollTop - 1
    && el.scrollHeight - el.scrollTop - el.clientHeight > 1) {
    lastScrollUpAt = Date.now();
    // ⚠️ 静默期也必须立刻解除吸附：否则用户在上翻、而 settleTimer 到期时
    // `pinToBottom()` 还会按"旧的 pinned=true"把人拽回底部（2026-10-25 实测：
    // 扫描页在 settle 窗口内滚到 10% 被一帧拉回底部，整轮读数作废）。
    setPinning(false);
  }
  programmaticTop = false;
  prevScrollTop = el.scrollTop;
  const nearBottom = el.scrollHeight - el.scrollTop - el.clientHeight < NEAR_BOTTOM_THRESHOLD;
  // ⚠️ 必须在 `if (settling) return` **之前**更新：收敛窗口只是"先别贴底/先别翻页"，
  // 它不该冻结按钮的可见性。否则用户滚回底部后按钮仍留在原地、压住最新那条图片
  //（用户 2026-11-05 报的"点击区域有时候不生效"，截图里按钮 tooltip 正压在图上）。
  const gap = gapAtBottom(el);
  const bottom = gap <= 1;
  if (bottom !== atBottom) {
    atBottom = bottom;
    emit("atBottom", bottom);
  }
  const off = shouldShowBackToLatest(gap);
  if (off !== offBottom) {
    offBottom = off;
    emit("offBottom", off);
  }
  if (settling) {
    // 收敛窗口由 `armSettleHold` 独占收口；只有"没有 settle 窗口"的瞬态
    //（scrollToBottom / scrollToIndex / resize）才在这里补一个定时器。
    if (!settleTimer && !pinHoldUntil) {
      settleTimer = window.setTimeout(() => {
        settleTimer = 0;
        pinHoldUntil = 0;
        pinHoldHardUntil = 0;
        suppressNearBottomUntil = 0;
        computeScrollState();
        pinToBottom();
      }, suppressNearBottomUntil - Date.now() + 30);
    }
    return;
  }
  if (nearBottom !== pinned) {
    setPinning(nearBottom);
  }
  if (el.scrollTop < 60) emit("loadMore");
}

function onScroll() {
  if (raf) return;
  raf = requestAnimationFrame(() => {
    raf = 0;
    computeScrollState();
  });
}
/**
 * 真实用户输入 ⇒ 放弃"待落定"。判据必须是输入事件而不是 scroll：
 * 程序化滚动也会触发 scroll，用 scroll 判断会把自动位移当成用户滚动。
 */
function onUserInput() {
  if (pendingJump) pendingJump = null;
  // 收紧只服务于「切换首帧」：用户真的开始操作了就把完整预渲染还回来（见 `tightOverscan`）。
  restoreOverscanNow();
}

function onResize() {
  suppressTransient();
  computeScrollState();
}

// ---------------- 定位 ----------------
function scrollToBottom() {
  const el = container.value;
  if (!el) return;
  setPinning(true);
  suppressTransient();
  // 收敛窗口内（切会话后的测量风暴）把贴底交给 settleTimer 统一做一次；
  // 父组件在 nextTick 后补的那一次也走这里，避免与实测修正各写一次。
  if (Date.now() < pinHoldUntil) {
    armSettleHold();
    return;
  }
  resetBuffer();
  if (el.scrollHeight - el.scrollTop - el.clientHeight > 1) {
    setScrollTop(el.scrollHeight);
  }
}

/**
 * 「跳到指定消息」的待落定状态：先按虚拟器粗定位，再按真实 DOM 位置轮询校正。
 * 待落定记 **key** 而不是下标（prepend 会让下标整体位移）。
 */
let pendingJump: {
  key: string;
  align: "top" | "bottom";
  /** 落点：锚点行上沿相对视口顶的偏移（px，可为负）。缺省 = align 的 8px 边距。 */
  offset?: number;
  tries: number;
  until: number;
} | null = null;
let jumpTimer = 0;

function pollJump() {
  if (jumpTimer) return;
  jumpTimer = window.setInterval(() => {
    if (!pendingJump) {
      window.clearInterval(jumpTimer);
      jumpTimer = 0;
      return;
    }
    applyJump();
  }, 100);
}

function applyJump() {
  const j = pendingJump;
  const el = container.value;
  if (!j || !el) return;
  if (Date.now() > j.until) {
    pendingJump = null;
    return;
  }
  const node = el.querySelector<HTMLElement>(`[data-vlist-key="${CSS.escape(j.key)}"]`);
  if (!node) return;
  const cRect = el.getBoundingClientRect();
  const nRect = node.getBoundingClientRect();
  // 锚点恢复用保存的行内偏移（可为负）；未读/引用定位缺省 8px 边距。
  const desiredTop =
    typeof j.offset === "number"
      ? cRect.top + j.offset
      : j.align === "top"
        ? cRect.top + 8
        : cRect.top + el.clientHeight - nRect.height - 8;
  const delta = nRect.top - desiredTop;
  if (Math.abs(delta) < 0.5) return;
  setScrollTop(Math.max(0, el.scrollTop + delta));
  computeScrollState();
  j.tries += 1;
  if (j.tries > 10) pendingJump = null;
}

function scrollToIndex(index: number, align: "top" | "bottom" = "top") {
  const el = container.value;
  if (!el || props.items.length === 0) return;
  setPinning(false);
  suppressTransient();
  const i = Math.max(0, Math.min(index, props.items.length - 1));
  resetBuffer();
  pendingJump = {
    key: keyOf(props.items[i]),
    align,
    tries: 0,
    until: Date.now() + 1500,
  };
  virtualizer.value.scrollToIndex(i, {
    align: align === "bottom" ? "end" : "start",
    behavior: "instant",
  });
  // 库的定位写入不经过 setScrollTop；标一次程序化，避免紧随的 scroll 事件被当成用户上滚。
  programmaticTop = true;
  void nextTick(() => applyJump());
  pollJump();
}

// ---------------- 数据变化 ----------------
let prevEdges: { first: string; last: string } | null = null;
/**
 * 「视口上沿那一行」的**持续读数**（库内 `start − scrollTop`）。
 *
 * 为什么不在前插的 watcher 里现采：pre-flush 时 `props.items` 已经换了、测量表还没跟上，
 * 现采会拿到错的 key/offset（实测 offset 采成 −1072、后续页 key 甚至找不到）。
 * 改为在 `computeScrollState`（每帧滚动/写入后都会跑）里持续更新，前插时直接用**变化前**那一份。
 */
let topAnchor: { key: string; offset: number } | null = null;
/** pre-flush 捕获的变化前锚点；post-flush 的库内读数可能已被第一次错误写入覆盖。 */
let pendingPrependAnchor: { key: string; offset: number } | null = null;

/** 上一次 items 变化时属于哪个会话（切会话检测，见 `conversationKey`）。 */
let prevItemsConv: string | null = null;

let keysCacheArr: any[] | null = null;
let keysCache: string[] = [];
function keysOfItems(): string[] {
  const arr = props.items;
  if (
    arr === keysCacheArr
    && arr.length === keysCache.length
    && keyOf(arr[0]) === keysCache[0]
    && keyOf(arr[arr.length - 1]) === keysCache[keysCache.length - 1]
  ) return keysCache;
  const out = new Array<string>(arr.length);
  for (let i = 0; i < arr.length; i++) out[i] = keyOf(arr[i]);
  keysCacheArr = arr;
  keysCache = out;
  return out;
}

function itemsEdgeSource() {
  // 消息数组会原地 splice；只监听数组引用会漏掉前插与追加。
  return [props.items.length, props.items[0], props.items[props.items.length - 1]] as const;
}

function onItemsChanged() {
  // 收敛窗口内**任何** items 变化都顺延：切会话后的测量风暴常常伴随父组件连续替换数组；
  // 漏掉这一条，120ms 安静期会在风暴中途结束、随后逐次贴底。
  if (Date.now() < pinHoldHardUntil) armSettleHold();
  const keys = keysOfItems();
  const change = classifyItemsChange(prevEdges, keys);
  prevEdges = keys.length > 0 ? { first: keys[0], last: keys[keys.length - 1] } : null;
  boundMeasureCache();

  const conv = props.conversationKey ?? "";
  const convSwitch = prevItemsConv !== null && prevItemsConv !== "" && conv !== prevItemsConv;
  prevItemsConv = conv;

  // 只有“整会话替换/切会话”才进入瞬态窗口；append、ack、同 key 的数组替换不续期。
  // 否则一次建任务会被后续的 todo_update/ack 反复续到 300ms，settle 到期再写一次。
  if (convSwitch || change.kind === "swap") suppressTransient();

  if (convSwitch) {
    // 切会话是**唯一**允许重置贴底意图的时机。autoScrollOnSwap=false 的两种调用
    // （恢复上次位置 / 未读跳转）保持 pinned=false，由父组件的 scrollToOffset/scrollToIndex 落位。
    setPinning(props.autoScrollOnSwap);
    pendingJump = null;
    if (jumpTimer) {
      window.clearInterval(jumpTimer);
      jumpTimer = 0;
    }
    resetBuffer();
    programmaticTop = true;
    lastScrollUpAt = 0;
    if (props.autoScrollOnSwap) {
      // **同帧落位**（2026-10-27 实测修正）：`onItemsChanged` 是 post-flush —— 此刻 DOM 已经是
      // 新会话、但还没绘制，所以这一次写就落在用户看到的第一帧上。旧版只 `armSettleHold()`，
      // 把落位留给 ~120ms 后的收口，于是第一帧仍停在上一条会话的位置，随后跨帧跳到新会话底部
      // （探针实测跨帧跳 356px / 291px，正是用户报的"切换时闪一下"）。
      scrollToBottom();
      armSettleHold();
    }
    pendingPrependAnchor = null;
    return;
  }

  // 追加 / 前插 / 同会话整表刷新：**一律不重写 pinned、不贴底**。
  // 追加贴底只由 ChatWindow 的 `(isMine || nearBottom) && !recentScrollUp()` 决定；
  // 已在底部的会话由 `watch(totalSize)` → `schedulePin()` 跟随（pinned 仍为真）。
  // 这里只留一条"同会话整替换需要顺延收敛窗口"的防御：测量风暴期间不要逐次贴底。
  if (change.kind === "swap" && Date.now() < pinHoldHardUntil) armSettleHold();

  // 前插：post-flush 此刻 spacer 已是新高度 ⇒ 把库刚才被 clamp 的那一笔按同一目标重发一次。
  if (change.kind === "prepend" && pendingPrependAnchor) {
    reissuePrependAnchor(pendingPrependAnchor.key, pendingPrependAnchor.offset);
  }
  pendingPrependAnchor = null;

}

// **pre-flush** 先立收敛窗口：`onItemsChanged` 是 post，而 `watch(totalSize)` 在渲染期就会跑；
// 只靠 post 钩子的话，换会话那一帧会先被 totalSize 的贴底写一次（实测 4502→4607），
// 随后实测修正再写一次 ⇒ 十几像素的来回抖。
watch(
  itemsEdgeSource,
  () => {
    // 切会话的第一帧就要用收紧的 overscan（见 `tightOverscan` 那段注释）：
    // `prevItemsConv` 在 post 的 `onItemsChanged` 里才更新，所以这里读到的是**上一个会话**，
    // 比较即可判出"这一帧是不是切换帧"。必须在任何 early return 之前做 —— 收敛窗口里
    // 反复 armSettleHold 的那些帧同样需要收紧。
    if ((props.conversationKey ?? "") !== prevItemsConv) {
      tightOverscan.value = true;
      // 这一帧要挂的每一行都会在 usePreviewColumns 里读样式；开窗把它们合批到当前
      // patch 后的同一个微任务（窗口外逐行同步测量，正常打字/收消息的行为不变）。
      deferLayoutReadsFor(240);
    }
    if (Date.now() < pinHoldHardUntil) {
      armSettleHold();
      return;
    }
    if (!prevEdges) return;
    const keys = keysOfItems();
    const change = classifyItemsChange(prevEdges, keys);
    const anchor = change.kind === "prepend" ? topAnchor : null;
    pendingPrependAnchor = anchor ? { key: anchor.key, offset: anchor.offset } : null;
    if (change.kind === "swap") {
      // 同会话重载也可能走到这里；真正"切会话"由 onItemsChanged 的 conversationKey 判定。
      programmaticTop = true;
    }
  },
  { flush: "pre" },
);

watch(itemsEdgeSource, onItemsChanged, { flush: "post" });

// 布局签名（字号）变化：清测量缓存，按消息身份/底部恢复，下一次渲染重新实测。
watch(
  () => props.layoutKey,
  () => {
    const el = container.value;
    const atBottom = !!el && el.scrollHeight - el.scrollTop - el.clientHeight <= 1;
    const anchor = el ? getAnchor() : null;
    suppressTransient();
    // 字号变了 ⇒ 行里共享的「内容宽 + 字体」世代作废，下一批行必须重新量。
    invalidatePreviewLayout();
    advanceBubbleCacheGeneration();
    virtualizer.value.measure();
    // 真实度量变化（字号）：按身份而不是像素恢复 —— 底部就回底部，否则回到同一消息同一偏移。
    void nextTick(() => {
      if (atBottom) {
        scrollToBottom();
      } else if (anchor) {
        scrollToAnchor(anchor.key, anchor.offset, anchor.top);
      }
    });
  },
  { flush: "post" },
);

// 总高度变化（实测修正估算 / 追加消息）后：贴底态钉住。
watch(totalSize, () => {
  if (Date.now() < pinHoldUntil) {
    armSettleHold();
    return;
  }
  schedulePin();
});

/** 外部显式设定贴底态（未读跳转/引用定位后置 false，点击回到最新置 true）。 */
function setPinned(v: boolean) {
  setPinning(v);
}

function getScrollTop(): number {
  return container.value?.scrollTop ?? 0;
}

/**
 * 视口上沿那条消息的稳定身份 + 行内偏移（会话离开时保存）。
 *
 * 取「第一条底边进入视口」的行：它可能跨过视口上沿（offset 为负），也可能刚好在顶部。
 * 恢复时把**同一条消息**的同一条顶边放回同一偏移，才是"回到当时那一屏"；
 * 只存 scrollTop 在动态高度列表里会落到别的消息（见 `utils/scrollRestore` 的说明）。
 */
function getAnchor(): { key: string; offset: number; top: number } | null {
  const el = container.value;
  if (!el) return null;
  const cr = el.getBoundingClientRect();
  const rows = Array.from(el.querySelectorAll<HTMLElement>("[data-vlist-key]"))
    .map((n) => {
      const r = n.getBoundingClientRect();
      return { key: n.getAttribute("data-vlist-key") ?? "", top: r.top - cr.top, bottom: r.bottom - cr.top };
    })
    .sort((a, b) => a.top - b.top);
  const hit = rows.find((r) => r.bottom > 1) ?? rows[0];
  if (!hit || !hit.key) return null;
  return { key: hit.key, offset: Math.round(hit.top * 100) / 100, top: el.scrollTop };
}

/**
 * 按「消息 key + 行内偏移」恢复位置（锚点恢复）。
 *
 * TanStack 的 `scrollToIndex` 在行未实测时用的是估算高度，落点会偏；所以这里先用它把目标
 * 滚进渲染窗口，再复用 `pendingJump` 的 100ms 轮询按**真实 DOM** 校正（与未读/引用定位同一条链）。
 * 锚点不在当前已加载的 items 里时退回像素 `fallbackTop`（调用方负责先补历史）。
 */
function scrollToAnchor(key: string, offset: number, fallbackTop: number): boolean {
  const el = container.value;
  if (!el || !key) {
    scrollToOffset(fallbackTop);
    return false;
  }
  const i = props.items.findIndex((it) => keyOf(it) === key);
  if (i < 0) {
    scrollToOffset(fallbackTop);
    return false;
  }
  setPinning(false);
  suppressTransient();
  resetBuffer();
  pendingJump = { key, align: "top", offset, tries: 0, until: Date.now() + 2500 };
  // 不用库的 `scrollToIndex`：它会在后续帧继续把目标对齐到 8px，和这里的锚点偏移
  // （可能是 -21.5px）互相覆盖，表现为 pendingJump 试满 10 次后停在错的位置。
  // 直接按估算起点滚过去，再由 pendingJump 按真实 DOM 校到**行内偏移**。
  virtualizer.value.cancelScroll();
  const targetOffset = virtualizer.value.getOffsetForIndex(i, "start")?.[0];
  if (typeof targetOffset !== "number") {
    scrollToOffset(fallbackTop);
    return false;
  }
  setScrollTop(Math.max(0, targetOffset - offset));
  computeScrollState();
  void nextTick(() => applyJump());
  pollJump();
  return true;
}

/**
 * 取「视口上沿那一行」的库内身份 + 行内偏移。
 * 不用 `getAnchor()` 读 DOM：实测 pre-flush 会采成 −1072（应 −32）。
 */
/** 更新「视口上沿那一行」的读数（O(log n)，不读 DOM）。 */
function noteTopAnchor() {
  const el = container.value;
  if (!el) return;
  const item = virtualizer.value.getVirtualItemForOffset(el.scrollTop);
  if (item) topAnchor = { key: String(item.key), offset: item.start - el.scrollTop };
}

/**
 * 前插后的**同帧重发**（2026-10-27；第十版曾改成"等 sizer 静定"，当天晚些时候已回退到这一版）。
 *
 * 为什么前七版都绕不出来：Vue 适配器的 options watcher 是 **pre-flush** ⇒ 库的 `anchorTo:"end"`
 * 在**spacer 高度还没 patch 上去**时就写了位置，所以那一笔必然被浏览器 clamp（实测目标 25355、
 * 落在 17010）。这不是"算错"，是**时序**。
 *
 * 应用自己的 `onItemsChanged` 是 **post-flush** —— 此刻 spacer 已经是新高度、库的目标也是新测量。
 * 所以这里只做一件事：在原位置**再发一次**同一个目标（不轮询、不猜残差、不改所有权）。
 * 库已经摆对时残差 ≤2px ⇒ 零写入。
 *
 * ⚠️ **第十版为什么被撤**：当时依据"同一夹具在 Safari 里读到 `keptKey=false`"改成了"等 `getTotalSize()`
 * 连续两帧不变再发"。后来在**真 WKWebView**（出货渲染器）里做正控 —— 把本函数整段 `return`，
 * 那台夹具的锚点格**仍然是绿的** ⇒ 它没有分辨力，那次 Safari 读数归因不明。再拿本版（立即重发）
 * 在真 `ChatWindow` + 真 store 的 App 内格上跑：三页前插 drift −0.5 / 0 / 0，全绿。
 * ⇒ 多等两帧的静定门没有任何一格能证明它有用，按"证据不足不该修"撤掉。
 * 若将来在真机再看到 clamp，**先回来读这段**，并用 `perf/wk-a8app.mjs`（App 内格）复现再改。
 */
function reissuePrependAnchor(key: string, offset: number) {
  const el = container.value;
  if (!el) return;
  const idx = props.items.findIndex((it) => keyOf(it) === key);
  if (idx < 0) return;
  const target = virtualizer.value.getOffsetForIndex(idx, "start")?.[0];
  if (typeof target !== "number") return;
  const desired = Math.max(0, target - offset);
  if (Math.abs(el.scrollTop - desired) > 2) setScrollTop(desired);
}

function scrollToOffset(offset: number) {
  const el = container.value;
  if (!el) return;
  suppressTransient();
  resetBuffer();
  const max = Math.max(0, el.scrollHeight - el.clientHeight);
  setScrollTop(Math.min(Math.max(0, offset), max));
  computeScrollState();
}

/**
 * 窗口 resize 与容器 RO 共用一个防抖恢复器：第一次事件先存锚点，160ms 安静后
 * 失效共享布局/气泡缓存 → measure → 贴底或恢复同一消息。两个来源不会各恢复一次。
 * RO 宽度保留 ≤24px 滚动条死区；主题只改颜色，不走测量；字号由 layoutKey 管。
 */
const remeasure = createRemeasurePreservingAnchor({
  getWidth: () => container.value?.clientWidth ?? 0,
  readAnchor: getAnchor,
  isPinned: () => pinned,
  invalidate: () => {
    invalidatePreviewLayout();
    advanceBubbleCacheGeneration();
  },
  measure: () => virtualizer.value.measure(),
  restoreAnchor: (anchor) => {
    void nextTick(() => {
      let attempts = 0;
      const correct = () => {
        reissuePrependAnchor(anchor.key, anchor.offset);
        const el = container.value;
        const node = el?.querySelector<HTMLElement>(`[data-vlist-key="${CSS.escape(anchor.key)}"]`);
        if (el && node) {
          const delta = node.getBoundingClientRect().top - el.getBoundingClientRect().top - anchor.offset;
          if (Math.abs(delta) > 0.5) setScrollTop(Math.max(0, el.scrollTop + delta));
        }
        if (++attempts < 3) requestAnimationFrame(correct);
      };
      requestAnimationFrame(correct);
    });
  },
  restoreBottom: scrollToBottom,
  after: computeScrollState,
});
function onWindowResize() {
  suppressTransient();
  remeasure.schedule();
}
useEventListener(window, "resize", onWindowResize);

/** 容器尺寸：真实宽度变化走公共恢复器；高度变化只补 nearBottom/瞬态。 */
let containerResizeObserver: ResizeObserver | null = null;
function observeContainerSize() {
  const el = container.value;
  if (!el) return;
  containerResizeObserver?.disconnect();
  containerResizeObserver = new ResizeObserver(() => {
    remeasure.observeWidth(el.clientWidth);
    if (el.clientHeight > 0) onResize();
  });
  containerResizeObserver.observe(el);
}

onMounted(() => {
  prevEdges = props.items.length > 0
    ? { first: keyOf(props.items[0]), last: keyOf(props.items[props.items.length - 1]) }
    : null;
  prevItemsConv = props.conversationKey ?? "";
  const el0 = container.value;
  if (el0) remeasure.observeWidth(el0.clientWidth);
  resetBuffer();
  onResize();
  observeContainerSize();
  computeScrollState();
});

onBeforeUnmount(() => {
  containerResizeObserver?.disconnect();
  containerResizeObserver = null;
  if (raf) cancelAnimationFrame(raf);
  remeasure.cancel();
  if (settleTimer) window.clearTimeout(settleTimer);
  if (pinRaf) cancelAnimationFrame(pinRaf);
  if (jumpTimer) {
    window.clearInterval(jumpTimer);
    jumpTimer = 0;
  }
});

defineExpose({
  scrollToBottom,
  scrollToIndex,
  scrollToAnchor,
  getAnchor,
  recentScrollUp,
  setPinned,
  getScrollTop,
  scrollToOffset,
  isAtBottom: () => {
    const el = container.value;
    return !!el && gapAtBottom(el) <= 1;
  },
});
</script>

<template>
  <!-- 滚动交给统一容器（轨道不可见 / hover 才显 / 不占布局宽度，见 ui/OverlayScroll.vue）。
       `overflow-y-auto` 不能再写（会和 OS 抢滚动条 ⇒ 双份滚动条）；
       `pb-6` 照旧留在容器上 —— OS 会把宿主的 padding **搬进** viewport 并让它盖住宿主的
       padding 盒（内容盒因此与原生逐像素一致：clientHeight 含 24px padding、
       内容盒少 24px、scrollHeight 多 24px）。这条不能改成"占位块"：
       那样留白就跑到滚动内容里去了（贴底时末行下面会多出一截 24px）。 -->
  <OverlayScroll
    ref="osRef"
    size="thin"
    class="vlist-no-anchor h-full pr-[var(--gosslan-os-lane)]"
    :role="live ? 'log' : undefined"
    :aria-live="live ? 'polite' : undefined"
    :aria-relevant="live ? 'additions' : undefined"
    @scroll="onScroll"
    @wheel.passive="onUserInput"
    @touchstart.passive="onUserInput"
    @pointerdown.passive="onUserInput"
  >
    <div :style="{ height: `${totalSize}px`, position: 'relative' }">
      <div
        v-for="v in virtualItems"
        :key="String(v.key)"
        :data-index="v.index"
        :data-vlist-index="v.index"
        :data-vlist-key="keyOf(items[v.index])"
        :style="{
          position: 'absolute',
          top: 0,
          left: 0,
          right: 0,
          transform: `translateY(${v.start}px)`,
        }"
        :ref="measureRowRef"
      >
        <slot :item="items[v.index]" :index="v.index" />
      </div>
    </div>
  </OverlayScroll>
</template>
