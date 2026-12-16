<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import { useEventListener } from "@vueuse/core";
import { useVirtualizer } from "@tanstack/vue-virtual";
import { useClipboard } from "@/composables/useClipboard";
import TitleBar from "@/components/TitleBar.vue";
import MobilePageFrame from "@/components/MobilePageFrame.vue";
import { api } from "@/api";
import { t } from "@/i18n";
import Spinner from "@/components/ui/Spinner.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import LogRows from "@/components/LogRows.vue";
import LogDetailPanel from "@/components/LogDetailPanel.vue";
import { detailText } from "@/composables/useErrorText";
import { useAppStore } from "@/stores/useAppStore";
import { useDocumentDark } from "@/composables/useDocumentDark";
import { isMac } from "@/utils/platform";
import { isDialogCancelled, saveDestinationOf } from "@/utils/saveDestination";
import { formatBytes } from "@/utils/format";
import { highlightText } from "@/utils/highlight";
import { INPUT_DEFER_MS } from "@/utils/defer";
import { refDebounced, useMediaQuery } from "@vueuse/core";
import { SIDE_DETAIL_QUERY } from "@/utils/platform";
import { useBackLayer } from "@/composables/useBackLayer";
import { classifyItemsChange } from "@/utils/scrollIntent";
import { createRemeasurePreservingAnchor } from "@/utils/remeasurePreservingAnchor";
import {
  INITIAL_LOG_FOLLOW_LATEST,
  captureLogDetailSnapshot,
  isAtLogTop,
  isLogDetailHidden,
  normalizeLogAnchorOffset,
  reduceLogFollowLatest,
  resolveLogAnchorScrollTop,
  type LogDetailSnapshot,
  type LogScrollAnchor,
} from "@/utils/logViewerState";
import {
  LOG_LEVEL_TEXT,
  MAX_LOG_FILTER_CHARS,
  filterLogLines,
  logLineKey,
  mergeLogRows,
} from "@/utils/logFilter";
import SettingsToggle from "@/components/settings/SettingsToggle.vue";
import { fmtClock, fmtDateTime } from "@/utils/time";
import type { LogEntry } from "@/types";

/**
 * 运行日志查看页。两种形态：
 * - `standalone`（桌面独立窗口）：自己的文档 + 入口，外壳是共用的自绘标题栏
 *   （`TitleBar`，功能名 = 运行日志），关闭走 close_log_window。
 * - 移动端页面：作为全屏覆盖层渲染，返回按钮 emit('back')。
 *
 * 不用 `AuxWindowShell` 的原因：同一个组件要兼两种形态，动态根 class + `TitleBar` 比
 * 套壳再改一遍结构更稳（工具栏里的筛选/刷新/清空等操作两边共用）。
 */
const props = defineProps<{ standalone?: boolean; routeDriven?: boolean }>();
const emit = defineEmits<{ (e: "back"): void }>();
/**
 * toast 出口（复制路径 / 导出诊断包的结果提示）。
 * 日志窗口的文档里 ToastHud 是**显式挂上**的（见 `src/entries/logs.ts`），否则这里点了没反馈。
 */
const app = useAppStore();
/**
 * macOS 桌面独立窗口：补 contentView 20px 圆角（与主窗 / AuxWindowShell 同一命令）。
 * 本组件兼移动端整页与主窗路由形态，只有 `standalone` 才是独立窗口 ⇒ 必须 gate，
 * 否则会把主窗口的 shape 改掉。`dark` 仍订阅：圆角外已透明，但命令保留主题参数。
 */
const dark = useDocumentDark();
function applyShape() {
  if (!props.standalone || !isMac) return;
  void api.applyMacosWindowShape(dark.value).catch(() => {
    /* 非 macOS / 命令不可用：忽略，不影响功能 */
  });
}

/**
 * 移动端全屏日志页参与分层返回：系统返回键回上一步，而不是退出应用。
 * `standalone`（桌面独立日志窗口）不参与 —— 那个窗口由标题栏的关闭键承担关闭语义。
 */
// 路由驱动（主窗口 /me/logs）时由路由历史负责返回；独立日志窗口也不参与。
if (!props.standalone && !props.routeDriven) {
  useBackLayer(
    () => true,
    () => emit("back"),
  );
}

/** 时间正序（旧 → 新）的原始日志；展示与复制都从它派生。 */
const logs = ref<LogEntry[]>([]);
/** 剪贴板写入交给 VueUse（legacy 会回退 execCommand），本组件只管"已复制"提示。 */
const { copiedKey, copyContent } = useClipboard(2000);
/** 首屏读失败且有没内容可展示时，明确区分“没有日志”和“读不到日志”。 */
const loadError = ref("");
/** 展示用：最新在上（倒序），打开即见最近的错误。 */
const displayLogs = computed(() => [...logs.value].reverse());
const autoRefresh = ref(true);
const copied = computed(() => copiedKey.value === "all");
/** 「复制日志路径」的已复制态：与「复制全部」共用同一枚 copiedKey（同一时刻只亮一颗）。 */
const pathCopied = computed(() => copiedKey.value === "logPath");
/** 导出诊断包在途：只用来挡住连点（第二次点击会再开一扇系统对话框）。 */
const exporting = ref(false);

/** 时间窗口过滤：null = 全部；30 / 60 / 120 = 近 N 秒。 */
const timeWindow = ref<number | null>(null);
/** 合并连续完全相同的行（默认开启：BLE 扫描、announce 等每 3s 刷一轮的信息噪音巨大）。 */
const mergeDup = ref(true);
/** 清空两段式确认：第一次点击进入待确认态，再次点击才真正清空。 */
const confirmClear = ref(false);


/** 过滤词。字面**包含**匹配（不区分大小写，不做模糊/正则）—— 见 `@/utils/logFilter`。 */
/** 绑在过滤框上的原值（立即更新）。 */
const filter = ref("");
/**
 * 级别筛选（画板 DesktopLogs 的 chips）：后端只有 info / warn / error 三档
 * （`LOG_LEVEL_TEXT`），不另造级别；`all` = 不过滤。
 */
const levelFilter = ref<"all" | "info" | "warn" | "error">("all");
const levelChips = computed(() => [
  { value: "all" as const, text: t("logs.levelAll"), dot: "" },
  { value: "info" as const, text: LOG_LEVEL_TEXT.info, dot: "bg-[var(--gosslan-primary)]" },
  { value: "warn" as const, text: LOG_LEVEL_TEXT.warn, dot: "bg-[var(--gosslan-warning)]" },
  { value: "error" as const, text: LOG_LEVEL_TEXT.error, dot: "bg-[var(--gosslan-danger)]" },
]);

/** 选中的日志行（详情面板跟着它）：宽窗（≥ Tailwind md）贴右侧，窄窗与移动端落底部。 */
const selectedKey = ref<string | null>(null);
/** 点选那一刻的不可变详情；轮询/筛选/合并/缩放都只更新列表，不改这份快照。 */
const selectedSnapshot = ref<LogDetailSnapshot | null>(null);
/** 最新在顶部；初始跟随，之后只由用户主动回顶（且详情关闭）恢复。 */
const following = ref(INITIAL_LOG_FOLLOW_LATEST);
const followStatus = computed(() => following.value
  ? t("logs.followLatest")
  : selectedSnapshot.value
    ? t("logs.detailFixed")
    : t("logs.followPaused"));
/**
 * 详情是"并排在右"还是"落在底部"。
 *
 * 判据是**能不能并排放下**（`SIDE_DETAIL_QUERY` = 660 = 列表 360 + 详情 300），
 * 不是"是不是移动端"：用全站移动断点（767）会让 700~767 的日志窗无谓地退化成底部条
 * （用户 2026-11-26：点一条日志变成整屏详情）。窗口默认是主窗宽 1000 ⇒ 默认并排；
 * 这条只影响用户把窗口拖窄之后。宽度档仍然只有 `platform.ts` 一家，不在这里手抄。
 */
const wide = useMediaQuery(SIDE_DETAIL_QUERY);
function onSelect(key: string) {
  // 再点同一行仍是关闭手势；除此之外，详情只允许被另一行替换或由关闭键结束。
  if (selectedKey.value === key) {
    userScrollUntil = 0;
    clearSelection();
    return;
  }
  const index = mergedRows.value.findIndex((row) => row.key === key);
  const row = mergedRows.value[index];
  if (!row) return;
  userScrollUntil = 0;
  selectedKey.value = key;
  selectedSnapshot.value = captureLogDetailSnapshot(row, index + 1, Date.now());
  following.value = reduceLogFollowLatest(following.value, { type: "selection", open: true });
}
/** 详情面板自己的关闭键（窄窗落在底部时尤其需要，见 LogDetailPanel 的 emit 注释）。 */
function clearSelection() {
  selectedKey.value = null;
  selectedSnapshot.value = null;
  following.value = reduceLogFollowLatest(following.value, { type: "selection", open: false });
}
/**
 * 延迟镜像：过滤 + 每行 4 处高亮都用它。
 * 日志动辄上千行，`rows` 每次重算都要重建上千个 `v-html` 节点；连发粘贴时若每个
 * 字符都算一遍，主线程会被占满 ⇒ 过滤框打字/粘贴一顿一顿（见 utils/defer.ts 说明）。
 */
const deferredFilter = refDebounced(filter, INPUT_DEFER_MS);
const trimmedFilter = computed(() => deferredFilter.value.trim());

/**
 * 展示行（倒序）—— 只补上「已格式化的时间」，匹配判据完全交给 `@/utils/logFilter`。
 * 判据必须与屏幕上渲染的文本一致（「所见即所匹配」），所以时间取 `HH:MM:SS`，
 * 不含未显示的日期部分。
 */
const lines = computed(() =>
  displayLogs.value.map((l) => ({
    // 稳定 key（内容派生，不含数组下标）：每 2s 轮询追加新日志时不改动既有行的 key，
    // 选中高亮与详情面板才不会被冲掉 —— 见 logLineKey 注释与「选中行闪没」修复。
    key: logLineKey(l),
    level: l.level,
    time: fmtClock(l.ts),
    timestamp: l.ts,
    target: l.target,
    message: l.message,
    // 后端把重复行折叠成 `LOG_REPEAT` 汇总后，`repeat` 表示被折叠的次数；
    // 面板显示 `×N` 时 N = repeat + 1（与合并计数共用同一个 count 字段）。
    count: (l.repeat ?? 0) + 1,
  })),
);

/** 命中过滤词的行（保持倒序）。 */
const matched = computed(() => filterLogLines(lines.value, deferredFilter.value));

/**
 * 日志可能几千行，整表 `v-for` 会把主线程按在 DOM 构建上（用户：「日志页打开/过滤一顿一顿」）。
 * 用 TanStack Virtual 只渲染视口附近的行；行高由 `measureElement` 实测（长日志换行后高度不等）。
 * 滚动容器在两种外壳（独立窗 / 移动页）里各有一份，但同一时刻只挂一个 ⇒ 共用一个 ref。
 */
/**
 * ⚠️ `rows` / `mergedRows` 必须声明在 `useVirtualizer` **之前**：virtualizer 的 options 是
 * 一个 `computed`，Vue 开发构建会在 setup 期间立即求值 `count: mergedRows.value.length`；
 * 顺序反过来会抛 `Cannot access 'mergedRows' before initialization`（TDZ），
 * 整个 LogViewer 子树退化成注释节点 ⇒ 开发环境日志窗口白屏（生产构建晚一步求值，看起来正常）。
 */
/** 渲染行：命中处加高亮标记（复用会话搜索同一套 `highlightText`，视觉语言一致）。 */
const rows = computed(() =>
  matched.value
    .filter((l) => levelFilter.value === "all" || l.level === levelFilter.value)
    .map((l) => ({
      key: l.key,
      level: l.level,
      time: highlightText(l.time, trimmedFilter.value),
      levelText: highlightText(LOG_LEVEL_TEXT[l.level] ?? l.level, trimmedFilter.value),
      target: highlightText(`[${l.target}]`, trimmedFilter.value),
      message: highlightText(l.message, trimmedFilter.value),
      timestamp: l.timestamp,
      count: l.count,
    })),
);
/** 合并同类行（判据与理由都在 `utils/logFilter.ts::mergeLogRows`：
 *  归一化掉每次都变的量 + 允许非相邻但限一个时间窗）。关掉 mergeDup 时逐条透传。 */
const mergedRows = computed(() =>
  mergeDup.value ? mergeLogRows(rows.value) : rows.value.map((r) => ({ ...r })),
);

/** 选中行被当前筛选/合并隐藏时只提示，不销毁详情快照。 */
const selectedHidden = computed(() => isLogDetailHidden(selectedKey.value, mergedRows.value));

/**
 * 统一滚动容器（2026-11-20）：滚动的是 OS 建的 viewport，组件根（host）自己不滚。
 * TanStack 的 getScrollElement 必须拿到**真正在滚的那个元素**，否则量不到高度。
 */
const logOs = ref<InstanceType<typeof OverlayScroll> | null>(null);
const logScroll = computed<HTMLElement | null>(() => logOs.value?.scrollElement() ?? null);
const virtualizer = useVirtualizer(computed(() => ({
  count: mergedRows.value.length,
  getScrollElement: () => logScroll.value,
  estimateSize: () => 26,
  overscan: 12,
  getItemKey: (index: number) => mergedRows.value[index]?.key ?? index,
  // 与 VirtualList 同一公共原语：prepend 先按当前可见行锚定，应用再用 key+offset 精补。
  anchorTo: "end" as const,
  followOnAppend: false,
  // 顶部跟随由本组件独占；关掉库在底部实测时顺带写 scrollTop 的路径。
  scrollEndThreshold: -1,
})));
const virtualRows = computed(() => virtualizer.value.getVirtualItems()
  .map((v) => ({ ...v, key: String(v.key), row: mergedRows.value[v.index] }))
  .filter((v): v is typeof v & { row: NonNullable<typeof v.row> } => !!v.row));
/** Vue 的模板 ref 会给 `Element | 组件实例`；TanStack 只接受真实元素，这里收窄一次。 */
function measureRow(el: Element | { $el?: Element } | null) {
  const node = el instanceof Element ? el : el?.$el;
  // 隐藏/未布局的行会测到 0：写进测量表会让后续 top 全塌到顶部（与消息列表同一失败方向）。
  if (node && node.getBoundingClientRect().height > 0) virtualizer.value.measureElement(node);
}
const totalSize = computed(() => virtualizer.value.getTotalSize());

// ---------------- 顶部跟随 / prepend 稳定锚定 ----------------
const USER_SCROLL_INTENT_MS = 280;
const scrollTopProbe = ref(0);
/**
 * 回顶按钮显隐**独立于** `following`：打开详情会把 `following` 永久钉 false（有意——读详情时
 * 新日志不该把列表顶走）。若按钮跟着 `following` 走，开着详情滚到顶它也不消失，与"快到顶就没了"
 * 的预期冲突。这里按实际 scrollTop 的几何位置判断：近顶隐藏、离远显示，中间带保持（滞后防抖）。
 */
const BACK_TO_TOP_HIDE_PX = 48;
const backToTopVisible = ref(false);
const backToTopShowThreshold = computed(
  () => Math.max(logScroll.value?.clientHeight ?? 0, 1) * 0.35 + 120,
);
function syncBackToTopVisibility(top: number) {
  if (top <= BACK_TO_TOP_HIDE_PX) backToTopVisible.value = false;
  else if (top >= backToTopShowThreshold.value) backToTopVisible.value = true;
  // 中间带：保持现状，避免阈值边界反复横跳。
}
const scrollAnchor = ref<LogScrollAnchor | null>(null);
let pendingAnchor: LogScrollAnchor | null = null;
let anchorRaf = 0;
let anchorAttempts = 0;
/** 最近一次程序写入的目标；同值 scroll 事件只补偿几何，不改跟随意图。 */
let programmaticTarget: number | null = null;
/** 数据/测量引发的短窗口；没有真实输入时，期间的 scroll 一律视为几何补偿。 */
let programmaticGeometryUntil = 0;
/** 真实输入后的短暂窗口；连续滚动/惯性每次都顺延，程序写入优先豁免。 */
let userScrollUntil = 0;

function readScrollAnchor(): (LogScrollAnchor & { top: number }) | null {
  const el = logScroll.value;
  if (!el) return null;
  const viewportTop = el.getBoundingClientRect().top;
  const content = el.querySelector<HTMLElement>(".n-scrollbar-content");
  // OverlayScroll 把 host 的 py-2 搬进 content；虚拟器 start 不含这段 padding。
  // 锚点偏移统一换成虚拟内容坐标，恢复后真实行内偏移才会逐像素不变。
  const contentInsetTop = content ? parseFloat(getComputedStyle(content).paddingTop) || 0 : 0;
  const rendered = Array.from(el.querySelectorAll<HTMLElement>("[data-log-key]"))
    .map((node) => {
      const rect = node.getBoundingClientRect();
      return {
        key: node.getAttribute("data-log-key") ?? "",
        top: rect.top - viewportTop,
        bottom: rect.bottom - viewportTop,
      };
    })
    .sort((a, b) => a.top - b.top);
  const hit = rendered.find((row) => row.bottom > 1) ?? rendered[0];
  if (hit?.key) {
    return {
      key: hit.key,
      offset: normalizeLogAnchorOffset(hit.top, contentInsetTop),
      top: el.scrollTop,
    };
  }
  const item = virtualizer.value.getVirtualItemForOffset(el.scrollTop);
  return item
    ? { key: String(item.key), offset: item.start - el.scrollTop, top: el.scrollTop }
    : null;
}

function setProgrammaticScrollTop(top: number) {
  const el = logScroll.value;
  if (!el) return;
  const max = Math.max(0, el.scrollHeight - el.clientHeight);
  const target = Math.min(max, Math.max(0, top));
  if (Math.abs(el.scrollTop - target) > 0.25) {
    programmaticTarget = target;
    el.scrollTop = target;
  } else {
    programmaticTarget = null;
  }
  scrollTopProbe.value = el.scrollTop;
}

function cancelAnchorRestore() {
  if (anchorRaf) cancelAnimationFrame(anchorRaf);
  anchorRaf = 0;
  anchorAttempts = 0;
  pendingAnchor = null;
}

function restoreAnchorFrame() {
  anchorRaf = 0;
  const anchor = pendingAnchor;
  const el = logScroll.value;
  if (!anchor || !el) {
    pendingAnchor = null;
    return;
  }
  const target = resolveLogAnchorScrollTop(
    mergedRows.value,
    anchor,
    (index) => virtualizer.value.getOffsetForIndex(index, "start")?.[0],
  );
  if (target === null) {
    pendingAnchor = null;
    return;
  }
  setProgrammaticScrollTop(target);
  anchorAttempts += 1;
  // 新 prepend 的行会边渲染边实测；连续几帧把同一 key+offset 补到稳定，期间不改 following。
  if (anchorAttempts < 10) anchorRaf = requestAnimationFrame(restoreAnchorFrame);
  else pendingAnchor = null;
}

function scheduleAnchorRestore(anchor: LogScrollAnchor) {
  cancelAnchorRestore();
  pendingAnchor = anchor;
  scrollAnchor.value = anchor;
  anchorRaf = requestAnimationFrame(restoreAnchorFrame);
}

function onScroll() {
  const el = logScroll.value;
  if (!el) return;
  const top = el.scrollTop;
  scrollTopProbe.value = top;
  // 几何显隐与是否程序滚动无关：回顶按钮的程序定位也要让按钮消失，故放在 early-return 之前。
  syncBackToTopVisibility(top);
  if (programmaticTarget !== null && Math.abs(top - programmaticTarget) <= 1) {
    programmaticTarget = null;
    if (!pendingAnchor) scrollAnchor.value = readScrollAnchor();
    return;
  }
  const now = performance.now();
  const userActive = now <= userScrollUntil;
  if (!userActive && (pendingAnchor !== null || now <= programmaticGeometryUntil)) {
    // 内容增长引发的 clamp、TanStack 锚定与我们的补偿都不是用户意图。
    if (!pendingAnchor) scrollAnchor.value = readScrollAnchor();
    return;
  }
  programmaticTarget = null;
  userScrollUntil = now + USER_SCROLL_INTENT_MS;
  following.value = reduceLogFollowLatest(following.value, {
    type: "scroll",
    source: "user",
    atTop: isAtLogTop(top),
    detailOpen: selectedSnapshot.value !== null,
  });
  if (!pendingAnchor) scrollAnchor.value = readScrollAnchor();
}

function onUserScrollIntent() {
  cancelAnchorRestore();
  userScrollUntil = performance.now() + USER_SCROLL_INTENT_MS;
}
function onPointerScrollIntent(event: PointerEvent) {
  // 只认真实滚动轨道；点日志行是选择，不是滚动意图。
  if (event.target instanceof Element && event.target.closest(".n-scrollbar-rail")) onUserScrollIntent();
}
function onKeyScrollIntent(event: KeyboardEvent) {
  if (["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "].includes(event.key)) {
    onUserScrollIntent();
  }
}
function backToTop() {
  userScrollUntil = 0;
  following.value = reduceLogFollowLatest(following.value, {
    type: "back-to-top",
    detailOpen: selectedSnapshot.value !== null,
  });
  cancelAnchorRestore();
  setProgrammaticScrollTop(0);
}

// 过滤条件（词或级别）一变，旧滚动位置可能已越界（新结果更短）⇒ 回到顶部，否则视口落在空白区。
// 这是程序定位：不调用跟随状态机，不能因为筛选后刚好在顶部就恢复跟随。
watch([trimmedFilter, levelFilter], () => {
  cancelAnchorRestore();
  // 过滤改变的是"行内容与换行高度"：旧实测值不能套到新结果上（宽度没变也可能换行变了）。
  programmaticGeometryUntil = performance.now() + 180;
  programmaticTarget = 0;
  virtualizer.value.measure();
  virtualizer.value.scrollToOffset(0);
  scrollTopProbe.value = logScroll.value?.scrollTop ?? 0;
});

let prevEdges: { first: string; last: string } | null = null;
watch([logs, mergeDup], () => {
  programmaticGeometryUntil = performance.now() + 180;
  const keys = mergedRows.value.map((row) => row.key);
  const change = classifyItemsChange(prevEdges, keys);
  prevEdges = keys.length > 0 ? { first: keys[0], last: keys[keys.length - 1] } : null;
  if (following.value) {
    cancelAnchorRestore();
    return;
  }
  // 必须在 DOM patch 前读旧视口；新日志 prepend 后按原可见行 + 行内偏移恢复。
  const anchor = change.kind === "none" ? null : readScrollAnchor();
  if (anchor) {
    if (anchorRaf) cancelAnimationFrame(anchorRaf);
    anchorRaf = 0;
    pendingAnchor = anchor;
    scrollAnchor.value = anchor;
  }
}, { flush: "pre" });

watch(mergedRows, () => {
  if (following.value) setProgrammaticScrollTop(0);
  else if (pendingAnchor) scheduleAnchorRestore(pendingAnchor);
}, { flush: "post" });

// 实测高度变化可能让同一锚点再位移；只在跟随或确有锚点恢复时写位置。
watch(totalSize, () => {
  programmaticGeometryUntil = performance.now() + 120;
  if (following.value) setProgrammaticScrollTop(0);
  else if (pendingAnchor) scheduleAnchorRestore(pendingAnchor);
});

// 宽度变化（拖窗/详情从右侧移到底部）复用公共恢复器：顶部跟随或同 key+offset 阅读位。
const remeasure = createRemeasurePreservingAnchor({
  getWidth: () => logScroll.value?.clientWidth ?? 0,
  readAnchor: readScrollAnchor,
  isPinned: () => following.value,
  invalidate: () => {},
  measure: () => {
    programmaticGeometryUntil = performance.now() + 180;
    virtualizer.value.measure();
  },
  restoreAnchor: scheduleAnchorRestore,
  restoreBottom: () => setProgrammaticScrollTop(0),
});
watch(wide, () => remeasure.schedule());
let logResizeObserver: ResizeObserver | null = null;
function observeLogWidth() {
  const el = logScroll.value;
  if (!el) return;
  logResizeObserver?.disconnect();
  remeasure.observeWidth(el.clientWidth);
  logResizeObserver = new ResizeObserver(() => remeasure.observeWidth(el.clientWidth));
  logResizeObserver.observe(el);
}

async function load() {
  // 窗口被隐藏/最小化时不必每 2s 拉一次：`get_logs` 会快照整份日志（几千条时是可观的
  // 克隆 + 序列化开销），而用户根本看不到。重新可见时下面的 visibilitychange 会立刻补一次。
  if (typeof document !== "undefined" && document.hidden) return;
  try {
    logs.value = await api.getLogs(timeWindow.value);
    loadError.value = "";
  } catch (e) {
    // 有旧内容时保持现状（下次轮询重试）；一屏都没有才把“读失败”说出来。
    if (logs.value.length === 0) loadError.value = detailText(e);
  }
}

let timer: ReturnType<typeof setInterval> | null = null;
function syncTimer() {
  if (timer) {
    clearInterval(timer);
    timer = null;
  }
  if (autoRefresh.value) {
    timer = setInterval(load, 2000);
  }
}

onMounted(() => {
  void load();
  syncTimer();
  observeLogWidth();
  scrollTopProbe.value = logScroll.value?.scrollTop ?? 0;
  applyShape();
});
watch(dark, applyShape);
// 窗口重新可见时立刻补一次（否则要等下一个 2s 周期，看到的是过期日志）。挂载即终身 ⇒ 交给库。
useEventListener(document, "visibilitychange", onVisibility);
function onVisibility() {
  if (!document.hidden) void load();
}
onUnmounted(() => {
  window.clearTimeout(confirmTimer);
  if (timer) clearInterval(timer);
  cancelAnchorRestore();
  logResizeObserver?.disconnect();
  logResizeObserver = null;
  remeasure.cancel();
});

/** 一键复制：时间正序（便于按因果排查）。 */
async function copyAll() {
  const text = logs.value
    .map((l) => `[${fmtDateTime(l.ts)}] [${LOG_LEVEL_TEXT[l.level] ?? l.level}] [${l.target}] ${l.message}`)
    .join("\n");
  await copyContent("all", text);
}

/**
 * 「复制日志路径」：把**本轮那一份**的真实路径写进剪贴板。
 * 路径只能由后端给（多实例时文件名带序号，前端自己拼 = 让用户去复制别人的日志）；
 * 拿不到路径必须说出来 —— 剪贴板那一步没有可信的布尔返回（见 useClipboard 的说明），
 * 所以可反馈的部分只有"取路径失败"这一头。
 */
async function copyLogPath() {
  let path = "";
  try {
    path = (await api.getLogLocations()).current;
  } catch (e) {
    app.toastError(e, t("logs.pathCopyFail"));
    return;
  }
  if (!path) {
    app.toast(t("logs.pathCopyFail"), "error");
    return;
  }
  await copyContent("logPath", path);
  app.toast(t("logs.pathCopied"), "success");
}

/** 在系统文件管理器里打开日志目录（本轮日志 + 崩溃现场都在此处）。 */
async function openLogDir() {
  try {
    await api.openLogsDir();
  } catch (e) {
    app.toastError(e, t("logs.openDirFail"));
  }
}

/**
 * 「导出诊断包」：先把落点交给**用户**（系统保存对话框），再让后端脱敏落盘。
 *
 * Rust 不替用户决定写到哪、空串直接判错 ⇒ 没有落点就没有导出这一步。
 * 取消**不算失败**：桌面 `save()` 返回 null，Android 是 reject("FilePicker cancelled")，
 * 两种形状都由 `saveDestinationOf` / `isDialogCancelled` 认（见 utils/saveDestination.ts）。
 */
async function exportBundle() {
  if (exporting.value) return;
  exporting.value = true;
  try {
    const { save } = await import("@tauri-apps/plugin-dialog");
    const picked = await save({ defaultPath: `gosslan-diagnostics-${Date.now()}.txt` });
    const destination = saveDestinationOf(picked);
    if (!destination) return;
    const r = await api.exportDiagnosticsBundle(destination);
    app.toast(
      t("logs.exportDone", {
        files: r.files,
        redactions: r.redactions,
        size: formatBytes(r.bytes),
      }),
      "success",
    );
  } catch (e) {
    if (isDialogCancelled(e)) return;
    app.toastError(e, t("logs.exportFail"));
  } finally {
    exporting.value = false;
  }
}

/** 「再点一次确认清空」的自动复位定时器（卸载时要清，见 onUnmounted）。 */
let confirmTimer = 0;

function onClear() {
  if (!confirmClear.value) {
    confirmClear.value = true;
    window.clearTimeout(confirmTimer);
    confirmTimer = window.setTimeout(() => (confirmClear.value = false), 3000);
    return;
  }
  confirmClear.value = false;
  void api
    .clearLogs()
    .then(load)
    .catch((e) => app.toastError(e, t("logs.clearFail")));
}

/**
 * 返回（**仅移动端整页形态**）。
 * 桌面独立窗口的关闭由共用标题栏的关闭键承担（→ `window_close` → 该窗口 `close()`）。
 */
function close() {
  emit("back");
}

</script>

<template>
  <!-- 桌面独立窗口：自绘标题栏（功能名 + 最小化/关闭）承载关闭语义，工具栏含全部操作。 -->
  <div
    v-if="standalone"
    class="flex h-screen flex-col overflow-hidden bg-[var(--gosslan-app-bg)] font-gosslan text-[var(--gosslan-text)] ring-1 ring-inset ring-[var(--gosslan-window-ring)]"
  >
    <TitleBar
      :title="t('logs.title')"
      :show-maximize="false"
      :close-to-tray="false"
    />

    <!-- 顶部工具栏（画板 46px）：左侧实时状态 + 行数，右侧纯图标动作。
         B1（2026-11-06）：功能名已在 TitleBar 上，内容区不再重复打印。 -->
    <div
      class="flex shrink-0 items-center gap-2 border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-app-bg)] px-3.5"
      :style="{ height: 'var(--gosslan-toolbar-h)' }"
    >
      <span
        class="inline-flex h-5 shrink-0 items-center gap-1.5 rounded-full px-2 text-micro"
        :class="autoRefresh
          ? 'bg-[var(--gosslan-success-soft)] text-[var(--gosslan-success-ink)]'
          : 'bg-[var(--gosslan-list)] text-[var(--gosslan-text-2)]'"
      >
        <span
          class="h-1.5 w-1.5 rounded-full"
          :class="autoRefresh ? 'bg-[var(--gosslan-success)]' : 'bg-[var(--gosslan-status-offline)]'"
        ></span>
        {{ autoRefresh ? t("logs.live") : t("logs.paused") }}
      </span>
      <span class="shrink-0 text-caption text-[var(--gosslan-text-2)]">
        {{ t("logs.count", { n: logs.length }) }}
      </span>

      <div class="ml-auto flex items-center gap-0.5">
        <!-- 自动刷新开关（画板 filters 行右侧）：与移动端同一枚 aria-pressed 出口。 -->
        <button
          class="tap-safe flex h-7 items-center gap-1 rounded-[var(--gosslan-radius-sm)] px-1.5 text-caption transition hover:bg-[var(--gosslan-hover)]"
          :class="autoRefresh ? 'text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)]'"
          :title="t('logs.autoRefresh')"
          :aria-label="t('logs.autoRefresh')"
          :aria-pressed="autoRefresh"
          @click="autoRefresh = !autoRefresh; syncTimer()"
        >
          <Spinner v-if="autoRefresh" size-class="h-3.5 w-3.5" decorative />
          <Icon name="refresh-cw" v-else class="h-3.5 w-3.5" />
        </button>
        <button
          class="tap-safe flex h-7 w-7 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]"
          :title="t('logs.refresh')"
          :aria-label="t('logs.refresh')"
          @click="load"
        >
          <Icon name="refresh-cw" class="h-4 w-4" />
        </button>
        <button
          class="tap-safe flex h-7 w-7 items-center justify-center rounded-[var(--gosslan-radius-sm)] transition hover:bg-[var(--gosslan-hover)]"
          :class="copied
            ? 'bg-[var(--gosslan-success-solid)] text-[var(--gosslan-on-primary)]'
            : 'bg-[var(--gosslan-primary-active)] text-[var(--gosslan-on-primary)] hover:bg-[var(--gosslan-primary-hover)]'"
          :title="t('logs.copy')"
          :aria-label="copied ? t('logs.copied') : t('logs.copy')"
          @click="copyAll"
        >
          <Icon name="copy" class="h-4 w-4" />
        </button>
        <button
          class="tap-safe flex h-7 w-7 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]"
          :title="t('logs.openDir')"
          :aria-label="t('logs.openDir')"
          @click="openLogDir"
        >
          <Icon name="folder-open" class="h-4 w-4" />
        </button>
        <button
          class="tap-safe flex h-7 w-7 items-center justify-center rounded-[var(--gosslan-radius-sm)] transition hover:bg-[var(--gosslan-hover)]"
          :class="confirmClear ? 'text-[var(--gosslan-danger-ink)]' : 'text-[var(--gosslan-text-2)]'"
          :title="t('logs.clear')"
          :aria-label="confirmClear ? t('logs.clearConfirm') : t('logs.clear')"
          @click="onClear"
        >
          <Icon name="trash2" class="h-4 w-4" />
        </button>
        <!-- 读屏播报：只播「用户动作的结果」（复制成功 / 清空待确认）。
             日志正文**刻意不加 aria-live**：它是持续追加的，实时区会把读屏刷屏。 -->
        <span class="sr-only" role="status" aria-live="polite">
          {{ copied || pathCopied ? t("logs.copied") : confirmClear ? t("logs.clearConfirm") : "" }}
        </span>
      </div>
    </div>

    <!-- 过滤区（画板把时间窗 / 合并 / 搜索收进同一排） -->
    <div
      class="flex shrink-0 items-center gap-1 border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-caption)] px-3.5 py-1.5"
    >
      <!-- 级别筛选 chips（画板 DesktopLogs）：后端只有 info/warn/error，不另造级别。 -->
      <button
        v-for="c in levelChips"
        :key="c.value"
        class="tap-safe flex items-center gap-1 rounded-[var(--gosslan-radius-sm)] px-2 py-0.5 text-caption transition"
        :class="levelFilter === c.value ? 'bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
        :data-log-level="c.value"
        :aria-pressed="levelFilter === c.value"
        @click="levelFilter = c.value"
      >
        <span v-if="c.dot" class="h-1.5 w-1.5 rounded-full" :class="c.dot"></span>{{ c.text }}
      </button>
      <span class="mx-1 h-3 w-px shrink-0 bg-[var(--gosslan-divider)]"></span>
      <span class="shrink-0 text-caption text-[var(--gosslan-text-2)]">{{ t("logs.window") }}</span>
      <button
        class="tap-safe rounded-[var(--gosslan-radius-sm)] px-2 py-0.5 text-caption transition"
        :class="timeWindow === null ? 'bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
        @click="timeWindow = null; void load()"
      >{{ t("logs.windowAll") }}</button>
      <button
        class="tap-safe rounded-[var(--gosslan-radius-sm)] px-2 py-0.5 text-caption transition"
        :class="timeWindow === 30 ? 'bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
        @click="timeWindow = 30; void load()"
      >30s</button>
      <button
        class="tap-safe rounded-[var(--gosslan-radius-sm)] px-2 py-0.5 text-caption transition"
        :class="timeWindow === 60 ? 'bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
        @click="timeWindow = 60; void load()"
      >{{ t("logs.window1m") }}</button>
      <button
        class="tap-safe rounded-[var(--gosslan-radius-sm)] px-2 py-0.5 text-caption transition"
        :class="timeWindow === 120 ? 'bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
        @click="timeWindow = 120; void load()"
      >{{ t("logs.window2m") }}</button>
      <span class="mx-1 h-3 w-px shrink-0 bg-[var(--gosslan-divider)]"></span>
      <!-- B2（2026-11-06）：合并重复是「持续生效的开关」，不是「切一下就走的时间窗」。
           和 4 个时间窗 chip 拆成两种形状：文字标签 + 同款 SettingsToggle。 -->
      <span class="shrink-0 text-caption text-[var(--gosslan-text-2)]">{{ t("logs.mergeButton") }}</span>
      <SettingsToggle v-model="mergeDup" :label="t('logs.mergeButton')" />
      <!-- 过滤：字面包含匹配，命中处高亮。搜索框吃剩余宽度。 -->
      <div class="ml-auto flex min-w-0 max-w-[260px] flex-1 items-center gap-1.5 rounded-[var(--gosslan-radius-sm)] bg-[var(--gosslan-field)] px-2 ring-1 ring-[var(--gosslan-field-border)]">
        <Icon name="search" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)]" />
        <input
          v-model="filter"
          type="text"
          :maxlength="MAX_LOG_FILTER_CHARS"
          enterkeyhint="search"
          autocapitalize="off"
          autocorrect="off"
          spellcheck="false"
          class="min-w-0 flex-1 border-0 bg-transparent py-1 text-caption text-[var(--gosslan-text)] placeholder:text-[var(--gosslan-placeholder)]"
          :placeholder="t('logs.filterPlaceholder')"
          :aria-label="t('logs.filter')"
        />
        <button
          v-if="trimmedFilter"
          class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
          :title="t('logs.filterClear')"
          :aria-label="t('logs.filterClear')"
          @click="filter = ''"
        >
          <Icon name="x" class="h-3.5 w-3.5" />
        </button>
      </div>
    </div>

    <!-- 日志区：宽窗（≥ Tailwind md）右侧常驻详情面板；窄窗退回画板的底部详情条。 -->
    <div class="flex min-h-0 flex-1">
      <div class="relative min-h-0 min-w-0 flex-1">
        <OverlayScroll
          ref="logOs"
          class="gosslan-scroll gosslan-selectable min-h-0 flex-1 py-2 font-mono text-caption leading-relaxed"
          :data-log-follow="following ? 'latest' : 'paused'"
          :data-log-anchor-key="scrollAnchor?.key ?? ''"
          :data-log-scroll-top="Math.round(scrollTopProbe * 100) / 100"
          @scroll="onScroll"
          @wheel.passive="onUserScrollIntent"
          @touchstart.passive="onUserScrollIntent"
          @pointerdown.capture="onPointerScrollIntent"
          @keydown="onKeyScrollIntent"
        >
          <StateBlock
            v-if="logs.length === 0 && loadError"
            kind="error"
            :title="t('logs.loadFail')"
            :detail="loadError"
            :retry-label="t('common.retry')"
            @retry="load()"
          />
          <StateBlock v-else-if="logs.length === 0" kind="empty" :title="t('logs.empty')" />
          <StateBlock v-else-if="mergedRows.length === 0" kind="empty" :title="t('logs.filterEmpty')" />
          <!-- 虚拟行模板只有一份（`LogRows.vue`）：桌面与移动两种外壳在同一时刻只挂一个，
               行内容、级别配色与 `v-memo` 判据必须完全一致（2026-10-29 审计 DUP-05）。 -->
          <LogRows
            v-else
            :items="virtualRows"
            :total-size="totalSize"
            :measure="measureRow"
            :selected-key="selectedKey"
            @select="onSelect"
          />
        </OverlayScroll>
        <button
          v-if="backToTopVisible"
          type="button"
          class="tap-safe absolute right-3 top-3 z-10 flex h-8 items-center gap-1.5 rounded-full border border-[var(--gosslan-divider)] bg-[var(--gosslan-app-bg)] px-3 text-caption text-[var(--gosslan-accent-ink)] shadow-[var(--gosslan-shadow-control)] transition hover:bg-[var(--gosslan-hover)]"
          data-log-back-to-top
          @click="backToTop"
        >
          <Icon name="arrow-up-circle" class="h-4 w-4" />
          {{ t("logs.backToTop") }}
        </button>
      </div>
      <LogDetailPanel
        v-if="selectedSnapshot && wide"
        :row="selectedSnapshot"
        :hidden="selectedHidden"
        placement="side"
        @close="clearSelection"
      />
    </div>
    <LogDetailPanel
      v-if="selectedSnapshot && !wide"
      :row="selectedSnapshot"
      :hidden="selectedHidden"
      placement="bottom"
      @close="clearSelection"
    />

    <!-- 底部状态条（画板 34px）：刷新状态 / 可见行数 / 路径与诊断包。
         路径与诊断包都只读后端给的真实落点，前端不拼路径、不猜目录。 -->
    <div
      class="flex h-9 shrink-0 items-center gap-1.5 border-t border-[var(--gosslan-divider)] bg-[var(--gosslan-app-bg)] px-3.5 text-micro text-[var(--gosslan-text-2)]"
    >
      <span>{{ autoRefresh ? t("logs.autoRefresh") + " · 2s" : t("logs.paused") }}</span>
      <span class="text-[var(--gosslan-text-2)]">·</span>
      <span data-log-follow-status>{{ followStatus }}</span>
      <span class="text-[var(--gosslan-text-2)]">·</span>
      <span>{{ t("logs.statusCount", { n: mergedRows.length, total: logs.length }) }}</span>
      <div class="ml-auto flex items-center gap-3">
        <button
          type="button"
          class="tap-safe transition hover:text-[var(--gosslan-text)]"
          :title="t('logs.copyPath')"
          @click="copyLogPath"
        >{{ pathCopied ? t("logs.copied") : t("logs.copyPath") }}</button>
        <button
          type="button"
          class="tap-safe transition hover:text-[var(--gosslan-text)] disabled:opacity-60"
          :title="exporting ? t('logs.exporting') : t('logs.export')"
          :disabled="exporting"
          @click="exportBundle"
        >{{ exporting ? t("logs.exporting") : t("logs.export") }}</button>
      </div>
    </div>
  </div>

  <!-- 移动端整页：MobilePageFrame 统一头部（返回 + 标题）；工具栏操作进 #actions，
       日志列表自管滚动（frame 的 scroll=false）。 -->
  <Transition v-else name="page-slide">
    <MobilePageFrame mode="overlay" :scroll="false" :title="t('logs.title')" @back="close">
      <template #actions>
        <span class="shrink-0 text-meta text-[var(--gosslan-text-2)]">
          {{ t("logs.count", { n: logs.length }) }}
        </span>
        <button
          class="tap-safe flex h-8 items-center gap-1.5 rounded-[var(--gosslan-radius-sm)] px-2 text-meta transition hover:bg-[var(--gosslan-hover)]"
          :class="autoRefresh ? 'text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)]'"
          :title="t('logs.autoRefresh')"
          :aria-label="t('logs.autoRefresh')"
          :aria-pressed="autoRefresh"
          @click="autoRefresh = !autoRefresh; syncTimer()"
        >
          <Spinner v-if="autoRefresh" size-class="h-3.5 w-3.5" decorative />
          <Icon name="refresh-cw" v-else class="h-3.5 w-3.5" />
          <span class="hidden sm:inline">{{ t("logs.autoRefresh") }}</span>
        </button>
        <button
          class="tap-safe flex h-8 items-center gap-1.5 rounded-[var(--gosslan-radius-sm)] px-2 text-meta text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
          :title="t('logs.refresh')"
          :aria-label="t('logs.refresh')"
          @click="load"
        >
          <Icon name="refresh-cw" class="h-3.5 w-3.5" />
          <span class="hidden sm:inline">{{ t("logs.refresh") }}</span>
        </button>
        <button
          class="tap-safe flex h-8 items-center gap-1.5 rounded-[var(--gosslan-radius-sm)] px-2 text-meta transition hover:bg-[var(--gosslan-hover)]"
          :class="confirmClear ? 'text-[var(--gosslan-danger-ink)]' : 'text-[var(--gosslan-text-2)]'"
          :title="t('logs.clear')"
          :aria-label="t('logs.clear')"
          @click="onClear"
        >
          <Icon name="trash2" class="h-3.5 w-3.5" />
          <span class="hidden sm:inline">{{ confirmClear ? t("logs.clearConfirm") : t("logs.clear") }}</span>
        </button>
        <span class="sr-only" role="status" aria-live="polite">
          {{ copied ? t("logs.copied") : confirmClear ? t("logs.clearConfirm") : "" }}
        </span>
        <button
          class="tap-safe flex h-8 items-center gap-1.5 rounded-[var(--gosslan-radius-sm)] px-2 text-meta transition"
          :class="copied ? 'bg-[var(--gosslan-success-solid)] text-[var(--gosslan-on-primary)]' : 'bg-[var(--gosslan-primary-active)] text-[var(--gosslan-on-primary)] hover:bg-[var(--gosslan-primary-hover)]'"
          :title="t('logs.copy')"
          :aria-label="t('logs.copy')"
          @click="copyAll"
        >
          <Icon name="copy" class="h-3.5 w-3.5" />
          <span>{{ copied ? t("logs.copied") : t("logs.copy") }}</span>
        </button>
      </template>

      <div
        class="flex shrink-0 items-center gap-1 border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-caption)] px-3 py-1"
        data-log-levels
      >
        <!-- 级别筛选 chips（移动端单独一行：390 宽下与时间窗挤同一行会把后面几枚按钮顶出视口）。 -->
        <button
          v-for="c in levelChips"
          :key="c.value"
          class="tap-safe flex items-center gap-1 rounded-[var(--gosslan-radius-sm)] px-2 py-0.5 text-caption transition"
          :class="levelFilter === c.value ? 'border border-[var(--gosslan-primary)] bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
          :data-log-level="c.value"
          :aria-pressed="levelFilter === c.value"
          @click="levelFilter = c.value"
        >
          <span v-if="c.dot" class="h-1.5 w-1.5 rounded-full" :class="c.dot"></span>{{ c.text }}
        </button>
        <span class="ml-auto shrink-0 text-micro text-[var(--gosslan-text-2)]" data-log-follow-status>
          {{ followStatus }}
        </span>
      </div>
      <div
        class="flex shrink-0 items-center gap-1 border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-caption)] px-3 py-1"
      >
        <span class="shrink-0 text-caption text-[var(--gosslan-text-2)]">{{ t("logs.window") }}</span>
        <button
          class="tap-safe rounded-[var(--gosslan-radius-sm)] px-2 py-0.5 text-caption transition"
          :class="timeWindow === null ? 'border border-[var(--gosslan-primary)] bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
          @click="timeWindow = null; void load()"
        >{{ t("logs.windowAll") }}</button>
        <button
          class="tap-safe rounded-[var(--gosslan-radius-sm)] px-2 py-0.5 text-caption transition"
          :class="timeWindow === 30 ? 'border border-[var(--gosslan-primary)] bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
          @click="timeWindow = 30; void load()"
        >30s</button>
        <button
          class="tap-safe rounded-[var(--gosslan-radius-sm)] px-2 py-0.5 text-caption transition"
          :class="timeWindow === 60 ? 'border border-[var(--gosslan-primary)] bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
          @click="timeWindow = 60; void load()"
        >{{ t("logs.window1m") }}</button>
        <button
          class="tap-safe rounded-[var(--gosslan-radius-sm)] px-2 py-0.5 text-caption transition"
          :class="timeWindow === 120 ? 'border border-[var(--gosslan-primary)] bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'"
          @click="timeWindow = 120; void load()"
        >{{ t("logs.window2m") }}</button>
        <span class="mx-1 h-3 w-px shrink-0 bg-[var(--gosslan-divider)]"></span>
        <!-- B2（2026-11-06）：与桌面同形 —— 文字标签 + SettingsToggle，不再和 chip 同款。 -->
        <span class="shrink-0 text-caption text-[var(--gosslan-text-2)]">{{ t("logs.mergeButton") }}</span>
        <SettingsToggle v-model="mergeDup" :label="t('logs.mergeButton')" />
      </div>

      <div class="flex shrink-0 items-center gap-2 border-b border-[var(--gosslan-divider)] px-3 py-1.5">
        <Icon name="search" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-text-2)]" />
        <input
          v-model="filter"
          type="text"
          :maxlength="MAX_LOG_FILTER_CHARS"
          enterkeyhint="search"
          autocapitalize="off"
          autocorrect="off"
          spellcheck="false"
          class="min-w-0 flex-1 rounded-[var(--gosslan-radius-sm)] border border-transparent bg-transparent text-body placeholder:text-[var(--gosslan-placeholder)] outline-none transition focus:border-transparent"
          :placeholder="t('logs.filterPlaceholder')"
          :aria-label="t('logs.filter')"
        />
        <span v-if="trimmedFilter" class="shrink-0 text-meta text-[var(--gosslan-text-2)]">
          {{ t("logs.filterCount", { n: mergedRows.length, total: logs.length }) }}
        </span>
        <button
          v-if="trimmedFilter"
          class="tap-safe flex h-6 w-6 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
          :title="t('logs.filterClear')"
          :aria-label="t('logs.filterClear')"
          @click="filter = ''"
        >
          <Icon name="x" class="h-3.5 w-3.5" />
        </button>
      </div>

      <div class="relative min-h-0 min-w-0 flex-1">
        <OverlayScroll
          ref="logOs"
          class="gosslan-scroll gosslan-selectable h-full py-2 font-mono text-body leading-relaxed"
          :data-log-follow="following ? 'latest' : 'paused'"
          :data-log-anchor-key="scrollAnchor?.key ?? ''"
          :data-log-scroll-top="Math.round(scrollTopProbe * 100) / 100"
          @scroll="onScroll"
          @wheel.passive="onUserScrollIntent"
          @touchstart.passive="onUserScrollIntent"
          @pointerdown.capture="onPointerScrollIntent"
          @keydown="onKeyScrollIntent"
        >
          <StateBlock
            v-if="logs.length === 0 && loadError"
            kind="error"
            :title="t('logs.loadFail')"
            :detail="loadError"
            :retry-label="t('common.retry')"
            @retry="load()"
          />
          <StateBlock v-else-if="logs.length === 0" kind="empty" :title="t('logs.empty')" />
          <StateBlock v-else-if="mergedRows.length === 0" kind="empty" :title="t('logs.filterEmpty')" />
          <LogRows
            v-else
            :items="virtualRows"
            :total-size="totalSize"
            :measure="measureRow"
            :selected-key="selectedKey"
            @select="onSelect"
          />
        </OverlayScroll>
        <button
          v-if="backToTopVisible"
          type="button"
          class="tap-safe absolute right-3 top-3 z-10 flex h-8 items-center gap-1.5 rounded-full border border-[var(--gosslan-divider)] bg-[var(--gosslan-app-bg)] px-3 text-caption text-[var(--gosslan-accent-ink)] shadow-[var(--gosslan-shadow-control)] transition hover:bg-[var(--gosslan-hover)]"
          data-log-back-to-top
          @click="backToTop"
        >
          <Icon name="arrow-up-circle" class="h-4 w-4" />
          {{ t("logs.backToTop") }}
        </button>
      </div>
      <!-- 移动端：详情落底部（窄窗回退，画板 detail 的同一份内容）。 -->
      <LogDetailPanel
        v-if="selectedSnapshot"
        :row="selectedSnapshot"
        :hidden="selectedHidden"
        placement="bottom"
        @close="clearSelection"
      />
    </MobilePageFrame>
  </Transition>
</template>
