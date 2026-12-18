<script setup lang="ts">
/**
 * 「我的网络」（本机邻域图）：**本机是观察端点**，不是网络中心。
 *
 * ## 与旧版的差别（2026-11-16，按网络拓扑可视化方案阶段 1 改）
 *
 * 旧版把「合成的公网中转 / Mesh 中枢」画成图上的**节点**，于是整张图读成
 * 「中心设备带一圈节点」—— 那是中心化误读。现在：
 *
 * 1. **没有合成节点**：relay / mesh 的对端**就是那个 peer 自己**，边上标路径类型；
 *    中转设备与中间节点身份**不可见** ⇒ 只给文字提示，不画假节点；
 * 2. **本机在侧边（宽屏）/ 底部（窄屏）锚点**，节点向另一侧展开成扇形 ——
 *    「我的观察视角」，不是「本机在中心路由全网」；
 * 3. **路径类型分开**：LAN / 路由 IP / 蓝牙 / 公网中转 / Mesh 多跳 各有各的标签与线型；
 * 4. **未知显式保留**：没有链路证据就是「已发现未建链」，不是离线、不是零跳；
 * 5. **图与列表同源**：同一份语义数据（`src/utils/topologySemantics.ts`），
 *    列表另有筛选与最后更新时间 —— 图给形状，列表给可读与可操作。
 *
 * ## 不变量（方案 §产品表达原则）
 *
 * - 图里**只有**「本机 → Peer」的边：后端没有远端 peer-peer 边，本页也不推断；
 * - 稳定坐标 + 相机归用户：刷新不夺走视角、不让老节点跳位；
 * - 图例、颜色、线型、图标**各自独立**表达路径含义（不靠颜色当唯一信号）。
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from "vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import SearchField from "@/components/ui/SearchField.vue";
import HighlightText from "@/components/ui/HighlightText.vue";
import SegmentedControl from "@/components/ui/SegmentedControl.vue";
import { useMediaQuery } from "@vueuse/core";
import ForceGraph from "force-graph";
import Icon from "@/components/ui/Icon.vue";
import AvatarBox from "@/components/ui/AvatarBox.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
import Spinner from "@/components/ui/Spinner.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import { t } from "@/i18n";
import { REDUCED_MOTION_QUERY } from "@/utils/platform";
import { api } from "@/api";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import { detailText } from "@/composables/useErrorText";
import {
  buildTopologyList,
  buildTopologyPeers,
  applyLayoutOverride,
  parseLayoutOverride,
  filterTopologyList,
  layoutNeighborhood,
  needsIntermediateNotice,
  pathLabelKey,
  type PathKind,
  type TopologyFilter,
  type TopologyListItem,
} from "@/utils/topologySemantics";
import type { Friend, LinkState, Peer } from "@/types";

const emit = defineEmits<{
  (e: "close"): void;
  (e: "open-chat", peerId: string): void;
}>();

const app = useAppStore();
const chat = useChatStore();

const SELF_ID = "__self__";

/** reduce 档只淡入淡出：滑动位移交还给系统偏好（判据见 design-guidelines §11.3.7）。
 *  用媒体查询的**响应式**读数 —— 会话中途开/关"减弱动态"也要跟着换档。 */
const prefersReducedMotion = useMediaQuery(REDUCED_MOTION_QUERY);
const panelTransition = computed(() => (prefersReducedMotion.value ? "topo-panel-fade" : "topo-panel"));

interface TopoNode {
  id: string;
  /** `self` = 本机（观察端点）；`friend` / `peer` = 设备节点。
   *  ⚠️ **没有 `hub`**：合成中转节点已被移除（方案阶段 1 第 1 条）——
   *  中转是**路径类型**，不是设备。 */
  kind: "self" | "friend" | "peer";
  /** first_seen（缺省 0）：布局的**插入序** —— 新节点追加在队尾，老节点不动。 */
  ts?: number;
  label: string;
  avatar?: string | null;
  deviceType?: string;
  /** 本机到它的**当前选路**类型（`unknown` = 没有关系证据）。 */
  pathKind?: PathKind;
  hop?: number;
  rtt?: number | null;
  /** 该节点是否显示文字标签（规模大时按密度稀疏）。 */
  showLabel?: boolean;
  x?: number;
  y?: number;
  vx?: number;
  vy?: number;
  fx?: number;
  fy?: number;
}

interface TopoLink {
  source: string;
  target: string;
  kind: PathKind;
  hop?: number;
}

const convLinks = ref<Record<string, LinkState>>({});
const linksLoading = ref(false);
const refreshing = ref(false);
/** 首帧读取是否还从未完成：为 true 时显示加载态，不把"还没读到"画成空场景。 */
const initialLoading = ref(true);
const selectedId = ref<string | null>(null);
/** 图 / 列表 双视图（方案 §交互：图与列表是**等价入口**，小屏与读屏用户走列表）。 */
const VIEWS = ["graph", "list"] as const;
const view = ref<(typeof VIEWS)[number]>("graph");
/** 列表筛选（**只影响呈现，不改数据**）。 */
const listFilter = ref<TopologyFilter>("all");
/** 列表搜索（只过滤当前列表，不改语义数据）。 */
const listQuery = ref("");
/** 路径摘要的解释是否展开（摘要卡点开说明「这是路径类型，不是本机控制中心」）。 */
const summaryOpen = ref(false);
/** 最后一次**成功**刷新的时刻（数据时间；陈旧状态据此判断）。 */
const updatedAt = ref<number | null>(null);
const cooldown = ref<Record<string, number>>({});
const host = ref<HTMLElement | null>(null);
let graph: ForceGraph<TopoNode, TopoLink> | null = null;
let resizeObs: ResizeObserver | null = null;
let themeObs: MutationObserver | null = null;
let boundHost: HTMLElement | null = null;
let refreshTimer = 0;
let cooldownTimer = 0;
let lastSig = "";
/** force-graph 正在画的那份节点。15s 轮询会重算 graphData（签名没变就不重灌），
 *  命中测试必须对**画布上真正画着**的这份对象做，而不是对新算的 graphData.value ——
 *  后者的节点对象是全新的（x=undefined），拿它测距永远点不中（2026-11-11 实测）。 */
let drawnNodes: TopoNode[] = [];

const friendById = computed(() => new Map(chat.friends.map((f) => [f.device_id, f])));
const onlinePeerIds = computed(() => new Set(chat.peers.map((p) => p.device_id)));
const onlineFriends = computed(() =>
  chat.friends.filter((f) => onlinePeerIds.value.has(f.device_id)),
);
const offlineFriendCount = computed(() => chat.friends.length - onlineFriends.value.length);
const outgoingByPeer = computed(
  () => new Map(chat.outgoingRequests.map((r) => [r.peer_id, r])),
);
const pendingFrom = computed(() => new Set(chat.pendingRequests.map((r) => r.from)));

function linkText(kind?: PathKind | null, hop?: number): string {
  const k = kind ?? "unknown";
  const key = pathLabelKey(k, hop);
  return k === "mesh" ? t(key, { n: hop ?? 0 }) : t(key);
}

/** 纯数据拼装：以 self 为中心；relay 与 hop>0 各挂一个合成中枢。
 *  只产出**规格**（不含坐标）—— 坐标由 buildGraphData 的确定性放射布局给。 */
const topologyInput = computed(() => ({
  peers: chat.peers,
  friends: chat.friends,
  convLinks: convLinks.value,
}));
const topoPeers = computed(() => buildTopologyPeers(topologyInput.value));

/** 图的节点与边：**只有**「本机 → Peer」**（后端没有远端 peer-peer 边，本页也不推断）。
 *  relay / mesh 的对端就是那个 peer 自己 —— **没有合成中转节点**。 */
const topoSpec = computed<{ nodes: TopoNode[]; links: TopoLink[] }>(() => {
  const nodes: TopoNode[] = [
    {
      id: SELF_ID,
      kind: "self",
      label: app.device?.nickname || t("topology.me"),
      avatar: app.device?.avatar ?? null,
      deviceType: app.device?.device_type,
    },
  ];
  const links: TopoLink[] = [];
  for (const p of topoPeers.value.peers) {
    nodes.push({
      id: p.id,
      kind: p.isFriend ? "friend" : "peer",
      label: p.label,
      avatar: p.avatar,
      deviceType: p.deviceType,
      pathKind: p.pathKind,
      hop: p.hop,
      rtt: p.rttMs ?? undefined,
      ts: p.firstSeen,
    });
    links.push({ source: SELF_ID, target: p.id, kind: p.pathKind, hop: p.hop || undefined });
  }
  return { nodes, links };
});
const stats = computed(() => ({
  online: topoPeers.value.summary.observed,
  friends: topoPeers.value.summary.friends,
  relay: topoPeers.value.summary.relayed,
  mesh: topoPeers.value.summary.mesh,
}));

/** 列表全量条目：在线设备 + 离线好友（**同源**：与图共用 `topologyInput`）。 */
const allListItems = computed<TopologyListItem[]>(() => buildTopologyList(topologyInput.value));
/** 列表条目：先按筛选分段，再按关键词过滤（只影响呈现，不改数据）。 */
const listItems = computed<TopologyListItem[]>(() => {
  const filtered = filterTopologyList(allListItems.value, listFilter.value);
  const k = listQuery.value.trim().toLowerCase();
  if (!k) return filtered;
  return filtered.filter(
    (i) => i.label.toLowerCase().includes(k) || i.id.toLowerCase().includes(k),
  );
});
const filterCounts = computed(() => ({
  all: allListItems.value.length,
  friends: allListItems.value.filter((i) => i.isFriend).length,
  offline: allListItems.value.filter((i) => i.offline).length,
}));
const viewOptions = computed(() =>
  VIEWS.map((v) => ({
    value: v,
    label: t(v === "graph" ? "topology.view.graph" : "topology.view.list"),
  })),
);
const filterOptions = computed(() => [
  { value: "all", label: t("topology.filter.all"), badge: filterCounts.value.all },
  { value: "friends", label: t("topology.filter.friends"), badge: filterCounts.value.friends },
  { value: "offline", label: t("topology.filter.offline"), badge: filterCounts.value.offline },
]);
function setView(v: string) {
  if (v === "graph" || v === "list") view.value = v;
}
function setListFilter(v: string) {
  if (v === "all" || v === "friends" || v === "offline") listFilter.value = v as TopologyFilter;
}
/** 列表一次渲染多少行（1000 个设备全渲染太重 ⇒ 先给一段，再「显示更多」）。 */
const LIST_PAGE = 120;
const listShown = ref(LIST_PAGE);
const listVisible = computed(() => listItems.value.slice(0, listShown.value));
watch([listFilter, listQuery], () => {
  listShown.value = LIST_PAGE;
});
/** 数据是否可能已过期（最近一次刷新失败 ⇒ 保留上次成功视图但要说明）。 */
const stale = computed(() => loadError.value !== null);

function updatedAtText(): string {
  if (!updatedAt.value) return t("topology.never");
  const d = new Date(updatedAt.value);
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  const ss = String(d.getSeconds()).padStart(2, "0");
  return t("topology.updatedAt", { time: `${hh}:${mm}:${ss}` });
}

const selectedNode = computed(() => {
  if (!selectedId.value) return null;
  return topoSpec.value.nodes.find((n) => n.id === selectedId.value) ?? null;
});
const selectedFriend = computed<Friend | null>(() => {
  const n = selectedNode.value;
  return n && n.kind === "friend" ? friendById.value.get(n.id) ?? null : null;
});
const selectedPeer = computed<Peer | null>(() => {
  const n = selectedNode.value;
  return n && (n.kind === "friend" || n.kind === "peer")
    ? chat.peers.find((p) => p.device_id === n.id) ?? null
    : null;
});

type TopoPalette = ReturnType<typeof buildPalette>;

/** 主题令牌缓存：drawNode 每节点每帧都跑，getComputedStyle 不能跟着跑。
 *  键取 html 的 class + **内联 style 原文** —— applyTheme 换主题/主色改的是内联
 *  变量，只看 class 会拿到旧主色（2026-11-11 review 发现）。 */
let paletteCache: { key: string; value: TopoPalette } | null = null;

function buildPalette() {
  const cs = getComputedStyle(document.documentElement);
  const v = (name: string, fallback: string) => cs.getPropertyValue(name).trim() || fallback;
  return {
    primary: v("--gosslan-primary", "#3b82f6"),
    primaryInk: v("--gosslan-on-primary", "#ffffff"),
    panel: v("--gosslan-panel", "#ffffff"),
    text: v("--gosslan-text", "#111827"),
    text2: v("--gosslan-text-2", "#6b7280"),
    border: v("--gosslan-border", "#e5e7eb"),
    warn: v("--gosslan-warning", "#f59e0b"),
    font: getComputedStyle(document.body).fontFamily || "system-ui, sans-serif",
  };
}

function palette(): TopoPalette {
  const root = document.documentElement;
  const key = `${root.className}|${root.getAttribute("style") ?? ""}`;
  if (paletteCache?.key === key) return paletteCache.value;
  const value = buildPalette();
  paletteCache = { key, value };
  return value;
}

/** 路径的画法全部跟随当前主题令牌；线型本身也区分路径（不靠颜色当唯一信号）。 */
function linkPaint(kind: TopoLink["kind"] | undefined): { color: string; dash: number[] | null; width: number } {
  const p = palette();
  switch (kind ?? "unknown") {
    case "lan":
      return { color: p.primary, dash: null, width: 1.6 };
    case "routed":
      return { color: p.text2, dash: [5, 4], width: 1.4 };
    case "bluetooth":
      return { color: p.warn, dash: [2, 3], width: 1.5 };
    case "relay":
      return { color: p.warn, dash: [8, 4], width: 1.6 };
    case "mesh":
      return { color: p.warn, dash: [8, 3, 2, 3], width: 1.4 };
    default:
      return { color: p.text2, dash: [2, 4], width: 1 };
  }
}

function drawNode(node: TopoNode, ctx: CanvasRenderingContext2D, scale: number) {
  const p = palette();
  // force-graph 每次 graphData 更新都会按节点数自动 re-zoom（k = F/∛n，只剩自己时 k≈4）。
  // 节点几何**全部除以 scale**：屏幕上恒为设计尺寸（18/12/11px），不随自动缩放膨胀 ——
  // 否则只有一个节点时 self 会被画成 ~144px 大圆，把空态提示压在身上（2026-11-11 用户实报）。
  const s = Math.max(Number(scale) || 1, 0.1);
  const r = (node.kind === "self" ? 18 : nodeRadius.value) / s;
  const x = node.x ?? 0;
  const y = node.y ?? 0;
  const isPeer = node.kind === "peer";
  ctx.save();
  {
    if (node.kind === "self") {
      // 本机 = **观察端点**：一圈描边标出「这是我在看」，不再用那团中心光晕
      // （光晕读起来像「中心枢纽」—— 方案 §产品表达原则第 1 条）。
      ctx.strokeStyle = p.primary;
      ctx.lineWidth = 2 / s;
      ctx.setLineDash([3 / s, 3 / s]);
      ctx.beginPath();
      ctx.arc(x, y, r + 5 / s, 0, Math.PI * 2);
      ctx.stroke();
      ctx.setLineDash([]);
    }
    // 好友：主色实心；非好友：空心描边（与好友在形状上就分得开，暗色下也不靠对比色硬撑）；
    // 本机：主色实心 + 外圈虚线（观察端点）。
    ctx.fillStyle = isPeer ? p.panel : p.primary;
    ctx.beginPath();
    ctx.arc(x, y, r, 0, Math.PI * 2);
    ctx.fill();
    if (isPeer) {
      ctx.strokeStyle = p.text2;
      ctx.lineWidth = 1.5 / s;
    } else {
      ctx.strokeStyle = p.panel;
      ctx.lineWidth = 2 / s;
    }
    ctx.stroke();
    ctx.fillStyle = isPeer ? p.text2 : p.primaryInk;
    ctx.font = `600 ${(node.kind === "self" ? 13 : 10) / s}px ${p.font}`;
    ctx.textAlign = "center";
    ctx.textBaseline = "middle";
    ctx.fillText((node.label || "?").slice(0, 1).toUpperCase(), x, y + 0.5 / s);
  }
  // 名称与链路徽标：只画两层小字；**密度大时只标一部分**（其余是纯点），
  // 否则 1000 个设备的图面会被文字淹没、也拖慢绘制。
  const labelY = y + r + 10 / s;
  if (node.kind === "self" || node.showLabel !== false) {
    ctx.textAlign = "center";
    ctx.textBaseline = "top";
    ctx.font = `500 ${10 / scale}px ${p.font}`;
    ctx.fillStyle = p.text;
    ctx.fillText(clip(node.label, 10), x, labelY);
    if (node.kind !== "self") {
      ctx.font = `${9 / scale}px ${p.font}`;
      ctx.fillStyle = linkPaint(node.pathKind).color;
      ctx.fillText(linkText(node.pathKind, node.hop), x, labelY + 12 / scale);
    }
  }
  ctx.restore();
}

function clip(s: string, n: number): string {
  return s.length > n ? s.slice(0, n - 1) + "…" : s;
}

/**
 * 自己做的命中测试（不依赖 force-graph 的 hover 影子画布）。
 *
 * 库的节点点击要等 `hoverObj`，而 hoverObj 来自一块 **800ms 节流** 的影子画布：
 * 数据一变（peer 上线、conv link 回来）颜色索引会重排，影子画布在下一轮重绘前
 * 还拿着上一代颜色 ⇒ `lookup` 认不出节点，点上去是背景（2026-11-10 探针实测
 * 约 50% 复现，且"画布像素有颜色、hover 仍为空"）。这里用 `screen2GraphCoords`
 * 直接按节点当前坐标找最近的圆，拖动（>6px）不算点击。
 *
 * 同时**摘掉了库的 onNodeClick/onBackgroundClick**：那两个仍走 hoverObj，
 * 悬停失效时会异步补一发 `onBackgroundClick`，把我们刚选中的卡片又清掉。
 */
let pointerDownAt: { x: number; y: number } | null = null;

function hitRadius(node: TopoNode, k: number): number {
  return (node.kind === "self" ? 24 : 15) / (k || 1);
}

function nodeAt(ev: PointerEvent): TopoNode | null {
  const el = host.value;
  if (!el || !graph) return null;
  const r = el.getBoundingClientRect();
  const pt = graph.screen2GraphCoords(ev.clientX - r.left, ev.clientY - r.top);
  const k = graph.zoom();
  let best: TopoNode | null = null;
  let bestDist = Infinity;
  for (const n of drawnNodes) {
    const d = Math.hypot((n.x ?? 0) - pt.x, (n.y ?? 0) - pt.y);
    if (d <= hitRadius(n, k) && d < bestDist) {
      best = n;
      bestDist = d;
    }
  }
  return best;
}

function onHostPointerDown(ev: PointerEvent) {
  pointerDownAt = ev.button === 0 ? { x: ev.clientX, y: ev.clientY } : null;
  // 命中节点 ⇒ 这一拖是**拖节点**（不是平移画布）；本机不许拖（它是观察端点）。
  draggingNode = ev.button === 0 ? nodeAt(ev) : null;
  if (draggingNode?.kind === "self") draggingNode = null;
  dragMoved = false;
}

function graphPointOf(ev: PointerEvent): { x: number; y: number } | null {
  const el = host.value;
  if (!el || !graph) return null;
  const r = el.getBoundingClientRect();
  return graph.screen2GraphCoords(ev.clientX - r.left, ev.clientY - r.top);
}

function onHostPointerMove(ev: PointerEvent) {
  const moved = pointerDownAt && Math.hypot(ev.clientX - pointerDownAt.x, ev.clientY - pointerDownAt.y) > 6;
  if (draggingNode && moved) {
    // 拖节点：直接改坐标并钉住（fx/fy）—— 不触发相机归用户。
    const pt = graphPointOf(ev);
    if (pt) {
      dragMoved = true;
      draggingNode.fx = pt.x;
      draggingNode.fy = pt.y;
      draggingNode.x = pt.x;
      draggingNode.y = pt.y;
      // ForceGraph 自带 rAF 重绘循环：fx/fy 改了下一帧就生效，无需手动 refresh。
    }
    return;
  }
  // 按住空白拖超过 6px = 平移画布 ⇒ 相机从此归用户（数据刷新不再自动归位）。
  if (moved) userAdjustedCamera = true;
  if (host.value) host.value.style.cursor = nodeAt(ev) ? "pointer" : "";
}

/** 保存拖拽后的布局（失败不炸页面，给一条可见提示）。 */
async function persistLayout() {
  try {
    await api.topologyLayoutSave(JSON.stringify(layoutOverrides.value));
  } catch (e) {
    app.toastError(e, t("topology.layoutSaveFailed"));
  }
}

/** 恢复默认布局：清掉偏好并重排。 */
async function resetLayout() {
  try {
    await api.topologyLayoutReset();
    layoutOverrides.value = {};
    syncGraph(true);
    app.toast(t("topology.layoutResetDone"), "success");
  } catch (e) {
    app.toastError(e, t("topology.layoutResetFailed"));
  }
}

function onHostWheel() {
  userAdjustedCamera = true;
}

function onHostTouchStart(ev: TouchEvent) {
  if (ev.touches.length > 1) userAdjustedCamera = true;
}

function onHostPointerUp(ev: PointerEvent) {
  const down = pointerDownAt;
  pointerDownAt = null;
  const dragged = draggingNode;
  draggingNode = null;
  if (!down || ev.button !== 0) return;
  if (dragged) {
    if (dragMoved) {
      // 落盘：只记这一个节点的最终坐标（不依赖 pointermove 的中间态）。
      layoutOverrides.value = {
        ...layoutOverrides.value,
        [dragged.id]: { x: dragged.x ?? 0, y: dragged.y ?? 0 },
      };
      void persistLayout();
    } else {
      /**
       * ⚠️ 按住没动 = **点击这个节点**（2026-11-22 修，探针抓到的真缺陷）。
       *
       * 这里以前是无条件 `return` —— 而 `pointerdown` 只要落在节点上就会把
       * `draggingNode` 置上（为了支持"拖节点"），于是**每一次点节点都走进这一支、
       * 直接返回** ⇒ `selectedId` 永远不被赋值 ⇒ 详情卡永远不弹。
       * 探针的读数正是这个形状：`asideCount: 0`（整页一个 aside 都没渲染过），
       * 而节点本体、命中测试、图例全都正常。
       */
      selectedId.value = dragged.id;
    }
    dragMoved = false;
    return;
  }
  if (Math.hypot(ev.clientX - down.x, ev.clientY - down.y) > 6) return;
  selectedId.value = nodeAt(ev)?.id ?? null;
}

async function refreshLinks() {
  if (linksLoading.value) return;
  linksLoading.value = true;
  try {
    const ids = chat.friends
      .filter((f) => onlinePeerIds.value.has(f.device_id))
      .map((f) => f.device_id);
    const pairs = await Promise.all(
      ids.map(async (id) => {
        try {
          const ls = await api.getConvLink(id);
          return [id, ls] as const;
        } catch {
          return [id, null] as const;
        }
      }),
    );
    convLinks.value = Object.fromEntries(pairs.filter(([, v]) => v)) as Record<string, LinkState>;
  } finally {
    linksLoading.value = false;
  }
}

/** 名单读取失败要**说出来**（INV-P36 同族）：把 IO 失败画成"没有发现其他节点"
 *  是假陈述 —— 用户会以为真的没人在线。只在列表为空时升横幅；有旧数据时数据说话。 */
const loadError = ref<string | null>(null);

async function refreshAll() {
  if (refreshing.value) return;
  refreshing.value = true;
  loadError.value = null;
  try {
    const [peers, friends] = await Promise.allSettled([chat.refreshPeers(), chat.refreshFriends()]);
    if (peers.status === "rejected") {
      loadError.value = detailText(peers.reason, { log: true });
    } else if (friends.status === "rejected") {
      loadError.value = detailText(friends.reason, { log: true });
    }
    await refreshLinks();
    // 数据时间：**只有成功**才更新（失败时旧视图要标「可能已过期」，不能装作是新的）。
    if (!loadError.value) updatedAt.value = Date.now();
  } finally {
    refreshing.value = false;
    initialLoading.value = false;
  }
}

function addFriend(peerId: string) {
  if ((cooldown.value[peerId] ?? 0) > Date.now()) return;
  cooldown.value = { ...cooldown.value, [peerId]: Date.now() + 3000 };
  window.clearTimeout(cooldownTimer);
  cooldownTimer = window.setTimeout(() => {
    const next = { ...cooldown.value };
    for (const k of Object.keys(next)) if (next[k] <= Date.now()) delete next[k];
    cooldown.value = next;
  }, 3200);
  // 对方已经先发来申请时，这颗键的文案是「同意申请」—— 动作也必须真的同意，
  // 不能再发一条申请（否则两边互相申请，谁也不成好友）。
  const accepting = reqPending(peerId);
  const action = accepting ? chat.respondRequest(peerId, true) : chat.sendFriendRequest(peerId);
  action
    .then(() => app.toast(t(accepting ? "friend.add.toast.accepted" : "friend.add.toast.sent"), "success"))
    .catch((e) => app.toastError(e, t("msg.sendFailed")));
}

/**
 * 邻域布局：**本机是观察端点**（宽屏在左、窄屏在底），设备节点向另一侧展开成扇形。
 *
 * 坐标由纯函数 `layoutNeighborhood` 算（`src/utils/topologySemantics.ts`）——
 * 那里有判据钉着三件事：本机在锚点上、扇形朝另一侧、新节点加入时老节点不动。
 * 这里只负责把算出来的坐标钉到节点对象上（fx/fy 钉死 ⇒ 没有力模拟动画）。
 */
function applyLayout(nodes: TopoNode[], w: number, h: number) {
  const l = layoutNeighborhood(
    nodes.map((n) => ({ id: n.id, ts: n.ts ?? 0, self: n.kind === "self" })),
    w,
    h,
  );
  // 用户拖过的节点用覆盖坐标（阶段 2）；没拖过的仍走确定性分档网格。
  const points = applyLayoutOverride(l, layoutOverrides.value, SELF_ID);
  for (const n of nodes) {
    const p = points.get(n.id);
    if (!p) continue;
    n.fx = p.x;
    n.fy = p.y;
    n.x = p.x;
    n.y = p.y;
  }
  // 规模自适应（方案 §超多节点：有界渲染）：
  // · 节点半径跟着格子走 ⇒ 档位越高点越小，密集时也不互相压死；
  // · 标签按密度稀疏 ⇒ 1000 个设备时只标一小部分，其余是纯点（图面不被文字淹没）。
  nodeRadius.value = Math.max(3.5, Math.min(11, l.cell * 0.32));
  const peerNodes = nodes.filter((n) => n.kind !== "self");
  labelEvery.value = Math.max(1, Math.ceil(peerNodes.length / 18));
  peerNodes.forEach((n, i) => {
    n.showLabel = i % labelEvery.value === 0;
  });
}

/** 节点对象按 id **持久化**：graphData 重算时复用同一对象（只改字段），d3 就不会
 *  重新初始化坐标 —— 这是"增量更新、老节点不大动"的根基。 */
const nodeStore = new Map<string, TopoNode>();

/**
 * 用户拖拽过的节点坐标（阶段 2）。**只存覆盖**，不存整张图 ——
 * 新节点仍按确定性分档网格出现，老节点没拖过就仍稳定。
 * 落盘走 settings 表（本机偏好，**不进网络协议**）。
 */
const layoutOverrides = ref<Record<string, { x: number; y: number }>>({});
/** 当前正在拖的节点（null = 拖的是画布）。 */
let draggingNode: TopoNode | null = null;
/** 拖拽中是否真的移动过（>6px）—— 用来区分「点节点」和「拖节点」。 */
let dragMoved = false;

/** 当前节点半径（随档位自适应）。 */
const nodeRadius = ref(11);
/** 标签稀疏度：每 labelEvery 个节点标一个名字。 */
const labelEvery = ref(1);

function buildGraphData(): { nodes: TopoNode[]; links: TopoLink[] } {
  const spec = topoSpec.value;
  const w = host.value?.clientWidth ?? 800;
  const h = host.value?.clientHeight ?? 600;
  // 布局：分档网格（k×k）。**全部设备都进图**（常规 50~100、极限 500~1000 都装得下，
  // 格子随档位变小）；节点半径与标签密度随档位自适应（见 applyLayout / drawNode）。
  const nodes = spec.nodes.map((sp) => {
    let n = nodeStore.get(sp.id);
    if (!n) {
      n = sp;
      nodeStore.set(sp.id, n);
    } else {
      Object.assign(n, sp);
    }
    return n;
  });
  for (const id of [...nodeStore.keys()]) {
    if (!spec.nodes.some((sp) => sp.id === id)) nodeStore.delete(id);
  }
  const links = spec.links.map((l) => ({ ...l }));
  applyLayout(nodes, w, h);
  return { nodes, links };
}

function topoSig(): string {
  const d = topoSpec.value;
  return d.nodes.map((n) => `${n.id}:${n.kind}:${n.label}`).join(",")
    + "|"
    + d.links.map((l) => `${l.source}>${l.target}:${l.kind}:${l.hop ?? ""}`).join(",");
}

/** 用户一旦自己缩放/平移过，相机就**永远归用户** —— 数据刷新不再自动归位
 *  （2026-11-11 用户："正在放大缩小的时候一刷新又回到原点"）。 */
let userAdjustedCamera = false;

function buildGraph() {
  if (!host.value || graph) return;
  const data = buildGraphData();
  drawnNodes = data.nodes;
  graph = new ForceGraph<TopoNode, TopoLink>(host.value)
    .backgroundColor("rgba(0,0,0,0)")
    .nodeId("id")
    .nodeCanvasObject(drawNode)
    .linkColor((l) => linkPaint(l.kind).color)
    .linkWidth((l) => linkPaint(l.kind).width)
    .linkLineDash((l) => linkPaint(l.kind).dash)
    .linkDirectionalParticles((l) => (l.kind === "lan" || l.kind === "bluetooth" ? 2 : 0))
    .linkDirectionalParticleWidth(1.4)
    .linkDirectionalParticleSpeed(0.004)
    // 节点全部钉死（fx/fy）⇒ 引擎无事可做：不预热、不冷却，更新落点即终态。
    .cooldownTicks(0)
    .warmupTicks(0)
    .graphData(data);
  guardCamera();
  lastSig = topoSig();
}

/** 抵消库的"按节点数自动 re-zoom"（k=4/∛n，onFinishUpdate 里触发）：
 *  用户没动过相机时把 k 钉回 1 —— 布局本来就是按屏幕像素给的。
 *  用户动过就不碰（数据更新也不夺走用户的缩放/平移）。 */
function guardCamera() {
  if (!graph || userAdjustedCamera) return;
  graph.zoom(1, 0);
}

function syncGraph(force = false) {
  if (!graph) return;
  // 15s 轮询会把 convLinks 整个换新；内容没变还重灌 graphData 会让引擎空转。
  // 按拓扑签名去重，只在真变了才重灌（对象持久化 ⇒ 老节点坐标不动，新节点就地出现）。
  // force=true 用于 resize：尺寸变了布局半径就得重算，签名没变也要重排。
  const sig = topoSig();
  if (!force && sig === lastSig) return;
  lastSig = sig;
  const data = buildGraphData();
  drawnNodes = data.nodes;
  graph.graphData(data);
  guardCamera();
}

watch(
  () => [chat.peers.map((p) => `${p.device_id}:${p.link ?? ""}`).join("|"), chat.friends.length],
  () => {
    syncGraph();
    void refreshLinks();
  },
);
watch(convLinks, () => syncGraph());
// 切回「图」时画布尺寸才恢复（列表视图下它是隐藏的）⇒ 必须重排一次，
// 否则节点坐标还是列表期间那个尺寸算出来的。
watch(view, async (v) => {
  if (v !== "graph") return;
  await nextTick();
  sizeGraphToHost();
  syncGraph(true);
});

function sizeGraphToHost() {
  const el = host.value;
  if (!el || !graph) return;
  const w = el.clientWidth;
  const h = el.clientHeight;
  // 构造时容器可能还没拿到 flex 后的高度，force-graph 会退回 window 尺寸
  // —— 那样画布比图区高出一个页头，底部节点被视口裁掉。这里按真实图区再钉一次。
  if (w > 0 && h > 0) graph.width(w).height(h);
  // 布局是按**当前图区尺寸**现算的像素坐标，缩放恒为 1；尺寸变化由下一次
  // buildGraphData（任一数据签名变化）或 resize 事件里的重排消化，不再 zoomToFit。
}

onMounted(() => {
  // 先加载用户拖拽过的节点坐标（本机偏好，settings 表）—— 必须在 buildGraph 之前，
  // 否则首帧会用默认布局，加载完再跳一次（用户会看到节点"闪一下"）。
  void api.topologyLayoutLoad().then((raw) => {
    const parsed = parseLayoutOverride(raw);
    if (Object.keys(parsed).length === 0) return;
    layoutOverrides.value = parsed;
    syncGraph(true);
  }).catch(() => {
    /* 读不到偏好就走默认布局（不影响主流程） */
  });
  buildGraph();
  sizeGraphToHost();
  boundHost = host.value;
  boundHost?.addEventListener("pointerdown", onHostPointerDown);
  boundHost?.addEventListener("pointermove", onHostPointerMove);
  boundHost?.addEventListener("pointerup", onHostPointerUp);
  boundHost?.addEventListener("wheel", onHostWheel, { passive: true });
  boundHost?.addEventListener("touchstart", onHostTouchStart, { passive: true });
  if (typeof ResizeObserver !== "undefined" && host.value) {
    resizeObs = new ResizeObserver(() => {
      sizeGraphToHost();
      syncGraph(true);
    });
    resizeObs.observe(host.value);
  }
  // 主题 / 主色 / 暗色切换要重绘画布：Canvas 的颜色是建图时读进缓存的，
  // 不监听根节点属性就会停留在旧主题（用户切主题后图不变）。
  if (typeof MutationObserver !== "undefined") {
    themeObs = new MutationObserver(() => {
      paletteCache = null;
      syncGraph(true);
    });
    themeObs.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["class", "style", "data-theme"],
    });
  }
  void refreshAll();
  refreshTimer = window.setInterval(() => void refreshAll(), 15_000);
});
onBeforeUnmount(() => {
  boundHost?.removeEventListener("pointerdown", onHostPointerDown);
  boundHost?.removeEventListener("pointermove", onHostPointerMove);
  boundHost?.removeEventListener("pointerup", onHostPointerUp);
  boundHost?.removeEventListener("wheel", onHostWheel);
  boundHost?.removeEventListener("touchstart", onHostTouchStart);
  boundHost = null;
  resizeObs?.disconnect();
  resizeObs = null;
  themeObs?.disconnect();
  themeObs = null;
  window.clearInterval(refreshTimer);
  window.clearTimeout(cooldownTimer);
  graph?._destructor?.();
  graph = null;
});

const cooling = (id: string) => (cooldown.value[id] ?? 0) > Date.now();
const reqPending = (id: string) => pendingFrom.value.has(id);
const reqSent = (id: string) => outgoingByPeer.value.has(id);

const selectedRole = computed(() => {
  const n = selectedNode.value;
  if (!n) return "";
  if (n.kind === "self") return t("topology.role.self");
  return n.kind === "friend" ? t("topology.role.friend") : t("topology.role.peer");
});
</script>

<template>
  <div class="fixed inset-x-0 bottom-0 top-[var(--gosslan-window-safe-top)] z-[70] flex flex-col bg-[var(--gosslan-chat)]">
    <!-- 顶栏：返回 / 标题 / 视图与工具。让顶只让**刘海那一段**（--gosslan-inset-top）：
         桌面的自绘 caption 已经由外壳的 top-[window-safe-top] 让过了，这里再读
         --gosslan-safe-top（= max(caption, 刘海)）会把 caption 高度算第二遍，
         桌面上返回键上方多出一条死间距（2026-11-11 用户实报）。
         窄屏时工具组折到第二行，标题与返回键始终完整可见（不靠挤压）。 -->
    <header
      class="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-2 border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] px-[var(--gosslan-scroll-inset)]"
      :style="{ paddingTop: 'var(--gosslan-inset-top)', minHeight: 'calc(var(--gosslan-header-h) + var(--gosslan-inset-top))' }"
    >
      <button
        class="tap-safe -ml-1 flex h-9 w-9 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text)] transition hover:bg-[var(--gosslan-hover)]"
        :title="t('topology.back')"
        :aria-label="t('topology.back')"
        @click="emit('close')"
      >
        <Icon name="arrow-left" class="h-5 w-5" aria-hidden="true" />
      </button>
      <div class="min-w-0 flex-1">
        <div class="truncate text-title font-semibold text-[var(--gosslan-text)]" :title="t('topology.title')">{{ t("topology.title") }}</div>
        <!-- 头部原来三行（标题 / 副标题 / 统计）挤成一团（用户 2026-11-16）⇒
             收成**两行**：第二行「副标题 + 统计 + 时间」并排，窄屏只留副标题。 -->
        <div
          class="flex min-w-0 items-baseline gap-x-2 text-caption text-[var(--gosslan-text-2)]"
          data-topo-stats
          :class="stale ? 'text-[var(--gosslan-warning-ink)]' : ''"
          :title="`${t('topology.online', { n: stats.online })} · ${t('topology.friends', { n: stats.friends })}`"
        >
          <span class="truncate" data-topo-subtitle :title="t('topology.subtitle')">{{ t("topology.subtitle") }}</span>
          <span class="hidden shrink-0 sm:inline">·</span>
          <span class="hidden shrink-0 sm:inline">{{ t("topology.online", { n: stats.online }) }} · {{ t("topology.friends", { n: stats.friends }) }}</span>
          <span class="shrink-0">·</span>
          <span class="shrink-0">{{ stale ? t("topology.stale") : updatedAtText() }}</span>
        </div>
      </div>
      <!-- 恢复默认布局（阶段 2）：只清本机偏好，不动任何数据/协议。
           这是**图视图专属**操作：放在标题与右侧工具组之间、**不放进工具组**
           （工具组里的条件渲染会让「图/列表」与刷新键在切换视图时整体左右挪位——
           2026-12-18 用户实报；标题是 flex-1，吸收它的出现/消失，工具组坐标不变）。 -->
      <SecondaryBtn
        v-if="view === 'graph'"
        variant="outline"
        size="xs"
        shrink
        data-topo-reset
        class="shrink-0"
        :title="t('topology.layoutResetHint')"
        :aria-label="t('topology.layoutResetHint')"
        @click="resetLayout"
      >
        <Icon name="rotate-ccw" class="h-3.5 w-3.5" aria-hidden="true" />
        <span class="hidden sm:inline">{{ t("topology.layoutReset") }}</span>
      </SecondaryBtn>
      <div data-topo-tools class="flex w-full shrink-0 items-center justify-end gap-2 sm:w-auto">
        <!-- 图 / 列表：等价入口（方案 §交互：小屏、键盘与读屏用户走列表）。
             ⚠️ 顶栏工具组里只放**两种视图都存在**的按钮：任何 `v-if="view === ..."` 的按钮
             塞在这里都会让「图/列表」与刷新键在切换时左右挪位（2026-12-18 用户实报）。 -->
        <SegmentedControl
          :model-value="view"
          :options="viewOptions"
          size="sm"
          :aria-label="t('topology.view.label')"
          class="shrink-0"
          @update:model-value="setView"
        />
        <button
          class="tap-safe flex h-8 w-8 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
          :aria-label="t('topology.refresh')"
          :title="t('topology.refresh')"
          :aria-busy="refreshing || linksLoading ? 'true' : 'false'"
          :disabled="refreshing"
          @click="refreshAll"
        >
          <Spinner v-if="refreshing || linksLoading" size-class="h-4 w-4" decorative />
          <Icon v-else name="refresh-cw" class="h-4 w-4" aria-hidden="true" />
        </button>
      </div>
    </header>

    <div class="relative min-h-0 flex-1">
      <!-- 图区（切到列表时用 v-show 保留画布，尺寸变化由 watcher 重排）。 -->
      <div
        v-show="view === 'graph'"
        ref="host"
        class="absolute inset-0"
        role="img"
        :aria-label="t('topology.graphAria', { n: topoPeers.peers.length })"
      ></div>

      <!-- 首帧加载态：还没读到任何名单前不显示"还没有发现其他节点"（那会把加载画成空场）。 -->
      <div
        v-if="initialLoading && chat.peers.length === 0"
        class="pointer-events-none absolute inset-0 flex items-center justify-center px-6"
      >
        <StateBlock
          kind="loading"
          compact
          class="pointer-events-auto rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] px-5 py-3"
          :title="t('topology.loading')"
        />
      </div>

      <!-- 刷新失败但手上还有旧视图：顶部给出可重试的时效提示，不把旧数据装作新的。 -->
      <div
        v-if="loadError && chat.peers.length > 0"
        class="pointer-events-none absolute inset-x-0 top-2 z-[5] flex justify-center px-4"
      >
        <div
          class="pointer-events-auto flex max-w-[420px] items-start gap-2 rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] px-3 py-2 text-caption text-[var(--gosslan-warning-ink)]"
          role="alert"
        >
          <Icon name="alert-circle" class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
          <div class="min-w-0 flex-1">
            <div class="font-medium">{{ t("topology.stale") }}</div>
            <div class="mt-0.5 leading-relaxed text-[var(--gosslan-text-2)]">{{ t("topology.staleHint") }}</div>
          </div>
          <SecondaryBtn variant="outline" size="xs" shrink :disabled="refreshing" @click="refreshAll">
            {{ t("common.retry") }}
          </SecondaryBtn>
        </div>
      </div>

      <!-- 列表视图：与图**同源**（同一份语义数据），加筛选、搜索与可执行动作。 -->
      <OverlayScroll v-if="view === 'list'" class="absolute inset-0 p-3" data-topo-list>
        <div class="mx-auto flex max-w-3xl flex-col gap-3">
          <div class="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
            <SegmentedControl
              :model-value="listFilter"
              :options="filterOptions"
              size="sm"
              :aria-label="t('topology.filters.label')"
              class="sm:w-auto"
              @update:model-value="setListFilter"
            />
            <SearchField
              v-model="listQuery"
              class="w-full sm:w-64"
              :placeholder="t('topology.searchPlaceholder')"
              :aria-label="t('topology.searchPlaceholder')"
            />
          </div>
          <div
            v-if="listVisible.length"
            class="overflow-hidden rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)]"
          >
            <ul class="divide-y divide-[var(--gosslan-divider)]">
              <li
                v-for="item in listVisible"
                :key="item.id"
                class="flex min-h-14 items-center gap-3 px-3 py-2.5 transition hover:bg-[var(--gosslan-hover)]"
              >
                <AvatarBox class="h-9 w-9 shrink-0" :id="item.id" :src="item.avatar" />
                <div class="min-w-0 flex-1">
                  <div class="flex min-w-0 items-center gap-1.5">
                    <span class="truncate text-body text-[var(--gosslan-text)]" :title="item.label"><HighlightText :text="item.label" :keyword="listQuery" /></span>
                    <span
                      class="shrink-0 rounded-full px-1.5 py-0.5 text-caption leading-none"
                      :class="item.isFriend
                        ? 'bg-[var(--gosslan-primary-light)] text-[var(--gosslan-accent-ink)]'
                        : 'bg-[var(--gosslan-bg)] text-[var(--gosslan-text-2)]'"
                    >
                      {{ item.isFriend ? t("topology.role.friend") : t("topology.role.peer") }}
                    </span>
                  </div>
                  <div
                    class="mt-0.5 truncate text-caption text-[var(--gosslan-text-2)]"
                    :title="item.offline ? t('topology.offlineState') : linkText(item.pathKind, item.hop)"
                  >
                    <span :class="item.offline ? 'opacity-70' : ''">
                      {{ item.offline ? t("topology.offlineState") : linkText(item.pathKind, item.hop) }}
                    </span>
                  </div>
                </div>
                <PrimaryBtn v-if="item.isFriend && !item.offline" size="xs" shrink @click="emit('open-chat', item.id)">
                  {{ t("topology.action.chat") }}
                </PrimaryBtn>
                <SecondaryBtn
                  v-else-if="!item.isFriend && !item.offline"
                  variant="outline"
                  size="xs"
                  shrink
                  :disabled="reqSent(item.id) || cooling(item.id)"
                  @click="addFriend(item.id)"
                >
                  {{ reqPending(item.id)
                    ? t("topology.action.accept")
                    : reqSent(item.id)
                      ? t("topology.action.requested")
                      : t("topology.action.add") }}
                </SecondaryBtn>
              </li>
            </ul>
          </div>
          <StateBlock
            v-else
            kind="empty"
            compact
            :title="t('topology.list.empty')"
            class="rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] py-6"
          />
          <button
            v-if="listItems.length > listShown"
            type="button"
            class="tap-safe w-full rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] py-2 text-caption text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
            @click="listShown += LIST_PAGE"
          >
            {{ t("topology.list.more", { n: listItems.length - listShown }) }}
          </button>
        </div>
      </OverlayScroll>

      <!-- 路径摘要（**图外**）：公网中转 / Mesh 是**路径类型**，不是设备清单；
           展开后说明「中间节点当前不可见」与「这不是本机控制中心」。 -->
      <div
        v-if="view === 'graph'"
        class="absolute left-3 top-3 max-w-[260px] rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] px-3 py-2 text-caption text-[var(--gosslan-text-2)]"
        data-topo-summary
      >
        <button
          type="button"
          class="flex w-full items-center gap-1.5 text-left text-[var(--gosslan-text)]"
          :aria-expanded="summaryOpen"
          @click="summaryOpen = !summaryOpen"
        >
          <Icon :name="summaryOpen ? 'chevron-down' : 'chevron-right'" class="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span class="font-medium">{{ t("topology.summary.title") }}</span>
        </button>
        <div class="mt-1.5 flex flex-col gap-0.5">
          <span v-if="stats.relay">{{ t("topology.summary.relay", { n: stats.relay }) }}</span>
          <span v-if="stats.mesh">{{ t("topology.summary.mesh", { n: stats.mesh }) }}</span>
          <span v-if="!stats.relay && !stats.mesh">{{ t("topology.summary.none") }}</span>
        </div>
        <p v-if="summaryOpen" class="mt-2 border-t border-[var(--gosslan-divider)] pt-2 leading-relaxed">
          {{ t("topology.summary.explain") }}
        </p>
      </div>

      <!-- 图例：节点种类 + 路径类型（**没有「中转节点」这一项** —— 中转不是设备）。
           线型与文案都在，颜色只是辅助（不靠颜色当唯一信号）。 -->
      <div
        v-if="view === 'graph'"
        data-topo-legend
        class="pointer-events-none absolute bottom-3 left-3 grid grid-cols-2 gap-x-3 gap-y-1.5 rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] px-3 py-2 text-caption text-[var(--gosslan-text-2)]"
      >
        <span class="flex items-center gap-1.5"><i class="inline-block h-2.5 w-2.5 rounded-full border border-dashed border-[var(--gosslan-primary)]"></i>{{ t("topology.legend.self") }}</span>
        <span class="flex items-center gap-1.5"><i class="inline-block h-2.5 w-2.5 rounded-full bg-[var(--gosslan-primary)]"></i>{{ t("topology.legend.friend") }}</span>
        <span class="flex items-center gap-1.5"><i class="inline-block h-2.5 w-2.5 rounded-full border border-[var(--gosslan-text-2)] bg-[var(--gosslan-panel)]"></i>{{ t("topology.legend.peer") }}</span>
        <span class="flex items-center gap-1.5"><i class="inline-block h-0.5 w-4 bg-[var(--gosslan-primary)]"></i>{{ t("topology.link.lan") }}</span>
        <span class="flex items-center gap-1.5"><i class="inline-block h-0.5 w-4 border-t border-dashed border-[var(--gosslan-text-2)]"></i>{{ t("topology.link.routed") }}</span>
        <span class="flex items-center gap-1.5"><i class="inline-block h-0.5 w-4 border-t border-dotted border-[var(--gosslan-warning)]"></i>{{ t("topology.link.bluetooth") }}</span>
        <span class="flex items-center gap-1.5"><i class="inline-block h-0.5 w-4 border-t-2 border-dashed border-[var(--gosslan-warning)]"></i>{{ t("topology.link.relay") }}</span>
        <span class="flex items-center gap-1.5"><i class="inline-block h-0.5 w-4 border-t border-dotted border-[var(--gosslan-text-2)]"></i>{{ t("topology.link.hop", { n: 2 }) }}</span>
      </div>

      <!-- 空态/失败态：失败优先 —— 名单读不到时说"读不到 + 重试"（INV-P36 同族），
           把 IO 失败画成"没有发现其他节点"是假陈述；真·空场才给空态提示。
           两者都放在**自己节点下方**（center + 64px），别盖住居中的 self 节点
           （2026-11-11 用户：只有一个节点时文字压住了自己）。外层不吃指针，
           StateBlock / 刷新按钮自己恢复可点。 -->
      <div
        v-if="!initialLoading && chat.peers.length === 0 && loadError"
        class="pointer-events-none absolute inset-x-0 top-[calc(50%+64px)] flex justify-center px-6"
      >
        <StateBlock
          kind="error"
          compact
          class="pointer-events-auto max-w-[340px] rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] px-4 py-3"
          :title="loadError"
          :detail="t('topology.loadFailedHint')"
          :retry-label="t('common.retry')"
          @retry="refreshAll"
        />
      </div>
      <div
        v-else-if="!initialLoading && chat.peers.length === 0"
        class="pointer-events-none absolute inset-x-0 top-[calc(50%+64px)] flex justify-center px-6"
      >
        <div class="pointer-events-auto max-w-[300px] rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] px-3 py-2.5 text-center text-caption leading-relaxed text-[var(--gosslan-text-2)]">
          {{ t("topology.empty") }}
          <button
            type="button"
            class="tap-safe mt-2 inline-flex min-h-7 items-center justify-center rounded-[var(--gosslan-radius-md)] px-2.5 py-1 text-meta font-medium text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]"
            @click="refreshAll"
          >
            {{ t("topology.refresh") }}
          </button>
        </div>
      </div>

      <div v-if="view === 'graph' && offlineFriendCount > 0" class="pointer-events-none absolute bottom-3 right-3 text-caption text-[var(--gosslan-text-2)] opacity-70">
        {{ t("topology.offline", { n: offlineFriendCount }) }}
      </div>

      <!-- 节点详情：桌面右栏 / 移动端底部卡 -->
      <transition :name="panelTransition">
        <aside
          v-if="selectedNode"
          class="absolute inset-x-0 bottom-0 z-10 flex max-h-[72vh] flex-col border-t border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)] pb-[var(--gosslan-inset-bottom)] md:inset-y-0 md:left-auto md:right-0 md:max-h-none md:w-[300px] md:border-l md:border-t-0 md:pb-0"
          :aria-label="selectedNode.label"
        >
          <OverlayScroll class="gosslan-scroll min-h-0 flex-1">
            <div class="p-4">
              <div class="flex items-start gap-3">
                <AvatarBox class="h-12 w-12" :id="selectedNode.id" :src="selectedNode.avatar" />
                <div class="min-w-0 flex-1">
                  <div class="truncate text-body font-semibold text-[var(--gosslan-text)]" :title="selectedNode.label">{{ selectedNode.label }}</div>
                  <span
                    class="mt-1 inline-flex rounded-full bg-[var(--gosslan-bg)] px-2 py-0.5 text-caption text-[var(--gosslan-text-2)]"
                    data-topo-role
                  >{{ selectedRole }}</span>
                </div>
                <button
                  class="tap-safe -mr-1 flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
                  :aria-label="t('common.close')"
                  @click="selectedId = null"
                >
                  <Icon name="x" class="h-4 w-4" aria-hidden="true" />
                </button>
              </div>

              <dl class="mt-3 overflow-hidden rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-bg)] text-caption">
                <template v-if="selectedNode.kind === 'friend' && selectedFriend">
                  <div class="flex justify-between gap-3 border-b border-[var(--gosslan-divider)] px-3 py-2">
                    <dt class="shrink-0 text-[var(--gosslan-text-2)]">{{ t("topology.field.link") }}</dt>
                    <dd class="min-w-0 truncate text-right text-[var(--gosslan-text)]" :title="linkText(selectedNode.pathKind, selectedNode.hop)">{{ linkText(selectedNode.pathKind, selectedNode.hop) }}</dd>
                  </div>
                  <div v-if="selectedPeer?.rtt_ms != null" class="flex justify-between gap-3 border-b border-[var(--gosslan-divider)] px-3 py-2">
                    <dt class="shrink-0 text-[var(--gosslan-text-2)]">{{ t("topology.field.rtt") }}</dt>
                    <dd class="tabular-nums text-[var(--gosslan-text)]">{{ selectedPeer.rtt_ms }} ms</dd>
                  </div>
                  <div class="flex justify-between gap-3 border-b border-[var(--gosslan-divider)] px-3 py-2">
                    <dt class="shrink-0 text-[var(--gosslan-text-2)]">{{ t("topology.field.device") }}</dt>
                    <dd class="min-w-0 truncate text-right text-[var(--gosslan-text)]" :title="selectedFriend.device_type || selectedNode.deviceType || '—'">{{ selectedFriend.device_type || selectedNode.deviceType || "—" }}</dd>
                  </div>
                  <div v-if="selectedFriend.peer_app_version" class="flex justify-between gap-3 border-b border-[var(--gosslan-divider)] px-3 py-2">
                    <dt class="shrink-0 text-[var(--gosslan-text-2)]">{{ t("topology.field.version") }}</dt>
                    <dd class="tabular-nums text-[var(--gosslan-text)]">{{ selectedFriend.peer_app_version }}</dd>
                  </div>
                </template>
                <div class="flex justify-between gap-3 px-3 py-2">
                  <dt class="shrink-0 text-[var(--gosslan-text-2)]">{{ t("topology.field.updated") }}</dt>
                  <dd :class="stale ? 'text-[var(--gosslan-warning-ink)]' : 'text-[var(--gosslan-text)]'">{{ stale ? t("topology.stale") : updatedAtText() }}</dd>
                </div>
              </dl>

              <!-- 公网中转 / Mesh 多跳：**中间节点身份当前不可见**（后端只给跳数）——
                   说出来，免得「看不见中转」被当成「没有中转」。 -->
              <p
                v-if="selectedNode.kind !== 'self' && needsIntermediateNotice(selectedNode.pathKind ?? 'unknown')"
                class="mt-3 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-bg)] px-3 py-2 text-caption leading-relaxed text-[var(--gosslan-text-2)]"
                data-topo-intermediate
              >
                {{ selectedNode.pathKind === "relay" ? t("topology.relayHint") : t("topology.meshHint") }}
              </p>

              <div v-if="selectedNode.kind !== 'self'" class="mt-4 flex gap-2">
                <PrimaryBtn v-if="selectedNode.kind === 'friend'" size="large" class="flex-1" @click="emit('open-chat', selectedNode.id)">
                  <Icon name="message-circle" class="h-4 w-4" aria-hidden="true" />
                  {{ t("topology.action.chat") }}
                </PrimaryBtn>
                <SecondaryBtn
                  v-if="selectedNode.kind === 'peer'"
                  variant="outline"
                  size="large"
                  class="flex-1"
                  :disabled="reqSent(selectedNode.id) || cooling(selectedNode.id)"
                  @click="addFriend(selectedNode.id)"
                >
                  {{ reqPending(selectedNode.id)
                    ? t("topology.action.accept")
                    : reqSent(selectedNode.id)
                      ? t("topology.action.requested")
                      : t("topology.action.add") }}
                </SecondaryBtn>
              </div>
            </div>
          </OverlayScroll>
        </aside>
      </transition>
    </div>
  </div>
</template>

<style scoped>
.topo-panel-enter-active,
.topo-panel-leave-active,
.topo-panel-fade-enter-active,
.topo-panel-fade-leave-active {
  transition: transform 180ms var(--gosslan-ease), opacity 180ms var(--gosslan-ease);
}
.topo-panel-enter-from,
.topo-panel-leave-to {
  opacity: 0;
  transform: translateY(12px);
}
.topo-panel-fade-enter-active,
.topo-panel-fade-leave-active {
  transition: opacity 120ms linear;
}
.topo-panel-fade-enter-from,
.topo-panel-fade-leave-to {
  opacity: 0;
}
@media (min-width: 768px) {
  .topo-panel-enter-from,
  .topo-panel-leave-to {
    transform: translateX(12px);
  }
}
</style>
