<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import { t } from "@/i18n";
import { computed, defineAsyncComponent, defineComponent, h, ref, onMounted, onUnmounted, watch, watchEffect, type Component } from "vue";
import { useRoute, useRouter, type RouteLocationRaw } from "vue-router";
import { pushRoute, replaceRoute } from "@/router/navigation";
import { navigationDirection } from "@/router/main";
import { goBackOr, resolveMobileRouteState } from "@/router/navigation";
import { motion, useReducedMotion } from "@/utils/motion";
import { motionEase, motionSeconds } from "@/utils/motionTokens";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useEventListener } from "@vueuse/core";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import { api, APP_ACTION, bindMenuEvents, emitAction, NAVIGATE_TO_BOTS, NAVIGATE_TO_CONTACTS, onAction } from "@/api";
import { onOpenConversation } from "@/utils/appActions";
import { launchAuxWindow, useWindowOpening } from "@/composables/useWindowLauncher";
import { useAuxWindowFailureReport } from "@/composables/useAuxWindowFailureReport";
import { useShortcuts } from "@/composables/useShortcuts";
import { createInitScope } from "@/utils/initScope";
import { sameProfileTarget, useOpenProfile } from "@/composables/useOpenProfile";
import NavRail from "@/components/NavRail.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import SelfAvatar from "@/components/SelfAvatar.vue";
import TitleBar from "@/components/TitleBar.vue";
import ConversationList from "@/components/ConversationList.vue";
import ChatWindow from "@/components/ChatWindow.vue";
import UnreadBadge from "@/components/UnreadBadge.vue";
import FriendProfile from "@/components/FriendProfile.vue";
import FriendRequestList from "@/components/conversation/FriendRequestList.vue";
import NavIcon from "@/components/ui/NavIcon.vue";
import AddFriendModal from "@/components/AddFriendModal.vue";
import GroupCreateModal from "@/components/GroupCreateModal.vue";
import ToastHud from "@/components/ToastHud.vue";
import ImageLightbox from "@/components/message/ImageLightbox.vue";
import { useImagePreviewStore } from "@/stores/useImagePreview";
import MobilePageFrame from "@/components/MobilePageFrame.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import type { ExternalLink, Friend, OutgoingFriendRequest, PendingRequest, ProfileTarget } from "@/types";
import appMark from "@/assets/app-mark.png";
import { locateFailureReason } from "@/utils/chatSearch";
import { isAndroid, isIOS, isMac } from "@/utils/platform";
import { storageGet, storageSet } from "../utils/safeStorage.ts";

const AsyncPanelLoading = defineComponent({
  setup: () => () => h(StateBlock, { kind: "loading", title: t("common.loading"), compact: true }),
});
const lazyPanel = (loader: () => Promise<{ default: Component }>) =>
  defineAsyncComponent({ loader, loadingComponent: AsyncPanelLoading, delay: 120 });

const SettingsPanel = lazyPanel(() => import("@/components/SettingsPanel.vue"));
const ChatSearchDialog = lazyPanel(() => import("@/components/search/ChatSearchDialog.vue"));
const ShareDirectory = lazyPanel(() => import("@/components/ShareDirectory.vue"));
const LogViewer = lazyPanel(() => import("@/components/LogViewer.vue"));
const FavoritePanel = lazyPanel(() => import("@/components/FavoritePanel.vue"));
const LinksList = lazyPanel(() => import("@/components/LinksList.vue"));
const ProfileSection = lazyPanel(() => import("@/components/settings/ProfileSection.vue"));
// 拓扑图整包（force-graph）只在打开时加载，不把主 bundle 拖大。
const NetworkTopology = defineAsyncComponent({
  loader: () => import("@/components/NetworkTopology.vue"),
  loadingComponent: AsyncPanelLoading,
  delay: 120,
});

const app = useAppStore();
const chat = useChatStore();
const { resolveProfileTarget } = useOpenProfile();
/** 全局图片预览的宿主（实例只有一个，见模板末尾那处 `<ImageLightbox>`）。 */
const preview = useImagePreviewStore();

/** 局域网里当前可见的节点数（画板标题栏 `LAN · n` 与空态 chips 同源，不另造读数）。 */
const onlineDeviceCount = computed(() => chat.peers.length);

/**
 * 导航状态——**单一数据源**，替代之前分散的 `view` + `favoritesOpen`。
 *
 * 之前的问题：`view = "chats"` 和 `favoritesOpen = true` 可以**同时为真**，
 * 导致 NavRail 聊天按钮和收藏按钮一起高亮（用户反馈 2026-09-20「多选了侧边栏的按钮」）。
 * 现在四个枚举值互斥，NavRail 只读这一个值决定高亮，不会再出现双选中。
 *
 * 收藏关闭后（如用户点其他 rail 按钮 / 打开会话）自动回到 `chats`，
 * 确保左中右三列始终同步。
 */
type NavState = "chats" | "contacts" | "links" | "favorites" | "me";

/**
 * 导航状态 = **路由的派生态**（单一真相源从组件内 ref 移到 URL）。
 *
 * `lastNav` / `lastPane` 只服务整页覆盖层：设置、日志、资料、搜索盖上来时不改变
 * 底层 tab 与面板，返回时回到进入前那一页（用户 2026-09-12 晚 #1 的硬要求）。
 */
const route = useRoute();
const router = useRouter();
const lastNav = ref<NavState>("chats");
const lastPane = ref<"list" | "chat">("list");

function navOfRoute(): NavState {
  const name = String(route.name ?? "");
  if (name === "contacts" || name === "friend" || name === "requests") return "contacts";
  if (name === "favorites" || name === "favorite") return "favorites";
  if (name === "links" || name === "me-links") return "links";
  if (
    name === "me" ||
    name === "profile" ||
    name === "settings" ||
    name === "settings-section" ||
    name === "logs"
  )
    return "me";
  return "chats";
}

const reducedMotion = useReducedMotion();

/**
 * 移动端 Tab 药丸：高频、短距离（同一枚药丸在四个图标间滑动）。
 * 取 `--gosslan-duration-fast`（150ms）—— 240ms 在移动端会让"点了之后还没停稳"，
 * 100ms 又接近瞬移；曲线与全站同一个 `--gosslan-ease`，不再单独养一条弹簧。
 * reduced-motion 下时长归零：药丸直接出现在目标位置，选中态仍然可见。
 */
const tabPillTransition = computed(() =>
  reducedMotion.value
    ? { duration: 0 }
    : {
        type: "tween" as const,
        duration: motionSeconds("--gosslan-duration-fast"),
        ease: motionEase(),
      },
);

const navState = computed<NavState>(() =>
  route.meta.overlay ? lastNav.value : navOfRoute(),
);
watch(
  navState,
  (v) => {
    lastNav.value = v;
    // 任务提醒用来判断“真的在看聊天页”，不能只看 activeConv（人在通讯录/我的页时 activeConv 还在）。
    app.setChatPageActive(v === "chats");
  },
  { immediate: true },
);

/** 移动端面板：详情路由 = chat，列表路由 = list；覆盖层沿用底层。 */
const mobileView = computed<"list" | "chat">(() => resolveMobileRouteState(route, lastPane.value));
watch(
  mobileView,
  (v) => {
    lastPane.value = v;
    app.setMobileView(v);
  },
  { immediate: true },
);

/** 喂给 `ConversationList` 的视图：它只认 chats / contacts。 */
const listView = computed<"chats" | "contacts">(() =>
  navState.value === "contacts" ? "contacts" : "chats",
);
/** 网络拓扑：从「我的」进入的全屏覆盖层（不占底部 Tab）。 */
const topologyOpen = ref(false);
/** 收藏打开时左列隐藏（整页态），links 时换成 LinksList。 */
const favoritesOpen = computed(
  () => route.name === "favorites" || route.name === "favorite",
);
/** 桌面端聊天页保活：切导航不卸载 ChatWindow；移动端离开聊天仍卸载省内存。 */
const keepChatMounted = computed(() => !app.isMobile);
const isLinksView = computed(
  () => route.name === "links" || route.name === "me-links",
);

function goBack(fallback: string) {
  // 深链直达时没有上一跳：用 replace 落到安全目标，别在同一条链上再压一层
  // （否则用户从安全目标再按一次返回又回到那条深链，形成往返循环）。
  void goBackOr(router, fallback);
}

/** 一级 tab 的目标路由。桌面「聊天」保留当前会话，移动端回列表。 */
function routeForTab(nav: NavState): RouteLocationRaw {
  if (nav === "chats") {
    return !app.isMobile && chat.activeConv
      ? { name: "conversation", params: { convId: chat.activeConv } }
      : { name: "chats" };
  }
  if (nav === "contacts") return { name: "contacts" };
  if (nav === "links") return { name: app.isMobile ? "me-links" : "links" };
  if (nav === "favorites") return { name: "favorites" };
  return { name: "me" };
}

/**
 * 移动端「列表 ↔ 详情」平移动画开关。
 *
 * ⚠️ 只在**同一个 tab 内** list↔detail（点会话 / 点好友进详情、再返回）时平移；
 * **底部 tab 切换必须瞬时切换、不做转场**（用户 2026-09-20：「tab 切换不要转场啊，
 * 我要的是从列表点进详情的这种」——上一版按 `mobileView` 无脑动画，切「我的 / 收藏」
 * 也整屏滑，是错的）。
 *
 * 实现：所有 **tab 选择**都走 `selectMobileTab`（它会先在**本帧**关掉 transform 过渡、
 * 让面板瞬时到位，下一帧再恢复）；其余 `mobileView` 改动（`openConversation` /
 * `openFriendProfile` / `openRequests` / 各类返回）直接赋值，于是照常平移。
 */
const paneAnimate = ref(true);

/**
 * 移动端 tab 选择：瞬时切换面板，不做 list↔detail 平移。
 * 双 `requestAnimationFrame` 保证「无过渡」的那一帧真的被绘制过 ——
 * 单 rAF 可能与本次 DOM 改动合并到同一帧，过渡仍会被触发。
 */
function selectMobileTab(nav: NavState, mv: "list" | "chat") {
  paneAnimate.value = false;
  // 先写 store：底栏/主面板本帧就到位，路由随后落库（用户 2026-09-24 #29「切换要瞬间响应」）。
  app.setMobileView(mv);
  // 一级 tab 是平级切换，不进返回历史：Android 返回键在根 tab 上应当退出应用，
  // 而不是在「聊天→通讯录→收藏」之间来回倒带。详情仍用 push（见各 open* 函数）。
  void replaceRoute(router, routeForTab(nav)).finally(() => {
    requestAnimationFrame(() => requestAnimationFrame(() => (paneAnimate.value = true)));
  });
}
/** 正在查看资料的好友（通讯录点击好友 → 展示资料页，而非直接开会话） */
const profileTarget = ref<ProfileTarget | null>(null);
/**
 * 写入资料目标：**身份没变就不换引用**。
 *
 * 直接 `profileTarget.value = resolveProfileTarget(id)` 的代价是整页重绘 —— 节点表每 300ms
 * 换一次引用，而路由 watcher 原先依赖它 ⇒ 每次心跳都造一个新对象喂给 `FriendProfile`
 * （用户 2026-12-02：「详情页面一直在闪」）。展示字段的更新由资料页按 device_id 自己订阅，
 * 这里只负责"换人 / 关系变化"这一种真正需要重建的情形。
 */
function applyProfileTarget(next: ProfileTarget | null) {
  if (!sameProfileTarget(profileTarget.value, next)) profileTarget.value = next;
}
/** 桌面端独立设置窗口开不出来时的应用内回退。 */
const settingsFallbackOpen = ref(false);
/**
 * 辅助窗口创建失败的统一上报：认码不认字（`utils/auxWindowFailure`），
 * 人话 + 「立即重启」（走既有 `restart_app`）。降级策略本身不变。
 */
const reportAuxFailure = useAuxWindowFailureReport();
const settingsOpen = computed(
  () =>
    settingsFallbackOpen.value ||
    (app.isMobile &&
      (route.name === "settings" || route.name === "settings-section")),
);
/** 移动端资料页（可编辑资料，复用 ProfileSection）。桌面端无独立资料窗口，回落到设置。 */
const profileOpen = computed(() => app.isMobile && route.name === "profile");
const profileReloadToken = ref(0);
const addFriendOpen = ref(false);
const groupOpen = ref(false);
const shareOpen = ref(false);
// 首次打开才加载。之后保留归档监听、进度、保存路径和失败重试入口。
const shareMounted = ref(false);
watch(shareOpen, () => { shareMounted.value = true; }, { once: true });
const logsOpen = computed(() => app.isMobile && route.name === "logs");

/**
 * 移动端底部 TabBar 是否显示 —— **单一事实来源**，模板里的 TabBar `v-if`
 * 与主内容区那条「底部占位」padding 都读它（两处各写一份就会漂移：
 * 一边隐藏、另一边还留着内边距 → 底部空一大截，用户 2026-09-19）。
 * ⚠️ 占位的**高度**另有单一事实来源 = `--gosslan-mobile-tabbar-h`（定义在 `src/style.css`），
 * 条件与尺寸是两件事，别把其中一个的收敛当成另一个也收敛了。
 *
 * 只在**四个一级 tab** 上显示：聊天 / 通讯录 / 收藏列表（`mobileView === 'list'`）、我的。
 * 进 Chat 详情、收藏详情、设置、日志、链接 等二级页时整个隐藏 —— 收藏不再开特例，
 * 它的列表态是普通 tab，详情态与别的下钻页同一条规则。
 */
/** 搜索是整页覆盖层；底栏要被它盖住，不能还挂在下面接点击。 */
const searchOpen = computed(() => route.name === "search");

const showMobileTabBar = computed(
  () =>
    app.isMobile &&
    !app.keyboardOpen &&
    !app.multiSelectActive &&
    (mobileView.value === "list" || navState.value === "me") &&
    !settingsOpen.value &&
    !logsOpen.value &&
    !searchOpen.value,
);

/** 关闭收藏页。**回到 chats 而不是任意之前的值**——收藏是临时整页，
 * 微信关闭收藏后默认回到聊天列表，不猜用户之前在哪个 tab。 */
function closeFavorites() {
  // 收藏是 tab，关闭走 tab 选择：瞬时切回聊天列表，不做平移（见 `selectMobileTab`）。
  if (app.isMobile) selectMobileTab("chats", "list");
  else void pushRoute(router, { name: "chats" });
}

/** NavRail 切换：写入路由（一级 tab 的唯一出口）。 */
function onUpdateNavState(v: NavState) {
  if (app.isMobile) {
    selectMobileTab(v, v === "links" || v === "favorites" ? "chat" : "list");
    return;
  }
  // 桌面点「聊天」保留当前会话；点「通讯录」回到列表（修 D-B：不再停在旧资料页）。
  void pushRoute(router, routeForTab(v));
}

/**
 * 打开设置。
 * 桌面端：**独立窗口**（用户 2026-09-12 反馈：「PC 端的设置页面可以按照这种布局，
 * 弹一个单独的窗口」——参考图是左侧窄导航 + 右侧内容的设置窗口，不是盖在聊天上的弹窗）。
 * 移动端：整页设置（`SettingsPanel` 的全屏分支，iOS 标准）。
 * 独立窗口不可用时**回退到应用内弹窗**，保证「设置」在任何环境下都打得开。
 */
function openSettings() {
  if (app.isMobile) {
    // 覆盖层路由：不改变底层 tab / 面板（见 `navState` / `mobileView` 的 overlay 分支）。
    void pushRoute(router, { name: "settings" });
    return;
  }
  // 独立窗口：单飞 + 连点防抖（`useWindowLauncher`）。窗口实例唯一性由后端保证。
  void launchAuxWindow("settings", () => api.openSettingsWindow()).catch((e) => {
    // 独立窗口开不出来（能力缺失 / 创建失败）时回退到应用内设置页：
    // 「设置」在任何环境下都必须打得开，宁可退化成弹窗也不能点了没反应。
    // 但**要说清原因**：原来是静默降级，用户只看到"设置变成面板了"。
    reportAuxFailure(e, t("common.operationFail"));
    settingsFallbackOpen.value = true;
  });
}

/** 标题栏「个性化」：进设置窗口的外观分区（与 NavRail 的更新入口同一套 storage 约定）。 */
function openAppearanceSettings() {
  storageSet("gosslan:settings-section", "appearance");
  openSettings();
}

/**
 * 左栏搜索框是否真的可见可聚焦（⌘K / 原生菜单搜索共用同一判据；
 * 标题栏左上角搜索按钮已改为直接弹全局搜索弹窗，不走这里）。
 */
const listSearchVisible = computed(() =>
  app.isMobile
    ? (route.name === "chats" || route.name === "contacts") && !favoritesOpen.value && !isLinksView.value
    : !favoritesOpen.value && !isLinksView.value,
);

/** 标题栏左上角「全局搜索」按钮（2026-12-18 用户）：直接弹出全局搜索弹窗，不聚焦内联搜索框。 */
function openGlobalSearch() {
  topologyOpen.value = false;
  if (route.name !== "search") void pushRoute(router, { name: "search" });
}

/**
 * ⌘K / 原生菜单「搜索」：左栏搜索框可见时聚焦它（复用自己的列表搜索）；
 * 收藏页、链接视图、移动端聊天页等左栏搜索框不存在/被 inert 的页面，直接打开 /search
 * —— 以前这里广播事件没人接，按了没反应。
 */
let focusSearchInAction = false;
function focusSearch() {
  if (topologyOpen.value) return openGlobalSearch();
  if (listSearchVisible.value) {
    // 来自 action 监听时不再回发 action（否则会自己 -> ConversationList -> 自己递归）；
    // 由 ConversationList 自己的监听聚焦左栏搜索框。
    if (!focusSearchInAction) emitAction(APP_ACTION.focusSearch);
    return;
  }
  if (route.name !== "search") void pushRoute(router, { name: "search" });
}

/** APP_ACTION.focusSearch（⌘K / ⌘F / 原生菜单「搜索」）的兜底监听。 */
function onFocusSearchAction() {
  focusSearchInAction = true;
  try {
    focusSearch();
  } finally {
    focusSearchInAction = false;
  }
}

function closeSettings() {
  if (settingsFallbackOpen.value) {
    settingsFallbackOpen.value = false;
    return;
  }
  goBack("/me");
}

/** 打开运行日志：桌面端开独立窗口，移动端跳全屏页面（带返回）。 */
function openLogs() {
  if (app.isMobile) {
    void pushRoute(router, { name: "logs" });
    return;
  }
  void launchAuxWindow("logs", () => api.openLogWindow()).catch((e) =>
    reportAuxFailure(e, t("common.operationFail")),
  );
}

function closeLogs() {
  goBack("/me");
}

/**
 * 打开资料页。
 * 移动端：整页可编辑资料（头像 / 昵称 / 状态），复用 `ProfileSection`，从「我的」下钻进来。
 * 桌面端没有独立的资料窗口——资料就是设置第一项（通用 → 资料），直接进设置即可。
 */
function openProfile() {
  if (app.isMobile) {
    void pushRoute(router, { name: "profile" });
    return;
  }
  openSettings();
}

function closeProfile() {
  goBack("/me");
}

/**
 * 移动端「我的 → 链接」：这是**下钻**，必须 push 一条历史，返回才回得到「我的」。
 * 不能复用一级 tab 的 replace（那会把「我的」这条历史替换掉，返回直接跳去更早的页面）。
 */
function openMobileLinks() {
  app.setMobileView("chat");
  void pushRoute(router, { name: "me-links" });
}

/** 移动端链接页返回：链接是从「我的」下钻进来的，返回即回到「我的」页。 */
function onLinksBack() {
  goBack("/me");
}

/**
 * 在独立窗口里打开一条外部链接（桌面端）。
 *
 * ⚠️ 链接窗口加载的是**远端页面**、且刻意不在 capabilities 里（远端拿不到任何命令权限，
 * 见 Rust `open_link_window`/`link_window_is_not_capability_covered`）。这里只负责触发；
 * 同一窗口再次打开会 `navigate` 到新网址（不会越开越多）。
 */
function openLink(link: ExternalLink) {
  // 移动端没有独立链接窗口（后端 `open_link_window` 在移动端明确返回 Err）⇒
  // 交给系统浏览器，与消息正文里的链接（MessageTextBubble / MarkdownText）同一条出口。
  // 不这么分，Android 上「我的 → 链接 → 点一条」只会得到一句「操作失败」。
  if (app.isMobile) {
    void openUrl(link.url).catch((e) => app.toastError(e, t("links.openFail")));
    return;
  }
  void launchAuxWindow("link", () => api.openLinkWindow(link.url, link.name)).catch((e) =>
    reportAuxFailure(e, t("links.openFail")),
  );
}

/** 按钮 pending 反馈：正在打开时按钮显示忙碌态（冷启动那一下用户能立刻看到"点到了"）。 */
const settingsOpening = useWindowOpening("settings");
const logsOpening = useWindowOpening("logs");
const linksOpening = useWindowOpening("link");

/** 搜索聊天记录结果页：路由承载关键词，关闭即回到进入前那一页。 */
const searchSeed = computed(() => (typeof route.query.q === "string" ? route.query.q : ""));

function openSearchHistory(keyword: string) {
  const q = keyword.trim();
  // 同一关键词重复回车不该再压一条历史（否则返回要按两次才离开搜索）。
  if (route.name === "search" && String(route.query.q ?? "") === q) return;
  void pushRoute(router, { name: "search", query: q ? { q } : {} });
}

function closeSearch() {
  goBack("/chats");
}

/**
 * 搜索结果 → 会话：两种语义共用这一个入口。
 *
 * · 点某一条命中：`msgId` 非空 ⇒ 进会话后**定位到那条消息**（不在已加载窗口里时由
 *   `locateInLoaded` 逐页向前加载，直到找到或到上限）。
 * · 右上角「进入聊天」：`msgId` 为空 ⇒ 只进会话，不定位（载荷约定见搜索组件）。
 *
 * 定位失败必须说清是哪一种：`not-found`（翻到上限也没有，通常已撤回/删除）与
 * `error`（翻页请求失败）给出不同文案；绝不能"跳到会话顶部了事"。
 */
function toastLocateFailure(result: "found" | "not-found" | "error") {
  const reason = locateFailureReason(result);
  if (reason === "missing") app.toast(t("search.locateMissing"), "info");
  else if (reason === "load-error") app.toast(t("search.locateLoadFail"), "error");
}

async function onOpenSearchHit(payload: { convId: string; msgId: string; fromContacts?: boolean }) {
  if (app.isMobile) app.setMobileView("chat");
  // 先同步打开会话（activeConv 立刻写），路由 watcher 看到已打开就不会重复拉一次。
  const opening = chat.openConversation(payload.convId);
  // 从通讯录下拉进群聊是「从列表进详情」：push 保留通讯录作为返回目标；
  // 搜索结果弹窗/消息页建议才用 replace（离开 /search 覆盖层，不把浮层留在历史里）。
  const navigate = payload.fromContacts ? pushRoute : replaceRoute;
  await navigate(router, { name: "conversation", params: { convId: payload.convId } });
  try {
    await opening;
  } catch (e) {
    // 会话本身都没打开（首屏消息加载失败）：跳不到消息，但要把原因说出来。
    app.toastError(e, t("search.locateLoadFail"));
    return;
  }
  if (!payload.msgId) return; // 「进入聊天」：只进会话，不定位
  toastLocateFailure(await chat.locateInLoaded(payload.convId, payload.msgId));
}

/** 全局搜索 → 收藏：跳到收藏详情页（replace 离开 /search，搜索弹窗随导航自动关闭）。 */
function onOpenFavorite(favId: string) {
  void replaceRoute(router, { name: "favorite", params: { favId } });
}

/**
 * 添加好友页里点「发起聊天」：直接进入与该好友的单聊。
 * 用户 2026-10-23：「如果已经是好友了，点发起聊天应该就是直接进入聊天窗口、可以发消息，
 * 而不是关掉」—— 之前弹窗是关了，人却留在通讯录。
 *
 * ⚠️ 顺序是有原因的：**先等导航落地，再关弹窗**。弹窗那层 `useBackLayer` 释放时会
 * `history.back()` 退掉自己压的同 URL 条目，而 Vue 的 watcher 跑在微任务里、**早于**
 * vue-router 写历史条目 —— 于是"先关弹窗再跳转"时那次 `back()` 排在推送之后执行，
 * 把刚进去的聊天页原路退了回来（症状就是"点了没反应"）。
 * 导航完成后再关，URL 已经变了，`useBackLayer` 的端口据此判定"这条条目现在是合法的
 * 后退目标"，只摘登记、不退历史（移动端返回键于是回到通讯录，而不是退出应用）。
 */
async function openChatFromFriend(peerId: string) {
  if (app.isMobile) app.setMobileView("chat");
  try {
    // ⚠️ 不能先写 activeConv：下面那个 activeConv watcher 会立刻并发推同一条路由，
    // 把这里的 pushRoute 取消掉 ⇒ await 提前返回、finally 提前关弹窗 ⇒ 弹窗的
    // backLayer 在 URL 还没变时 history.back() 把刚推进的聊天页撤销（用户实测
    // 「点发起聊天没跳进去」）。先落路由，再打开会话；此时 watcher 看到 current 已匹配。
    await pushRoute(router, { name: "conversation", params: { convId: peerId } });
    if (chat.activeConv !== peerId) {
      const opening = chat.openConversation(peerId);
      void opening.catch((e: unknown) => {
        app.toastError(e, t("common.operationFail"));
      });
    }
  } finally {
    // 导航被守卫挡掉也要关弹窗，否则弹窗永远关不上。
    addFriendOpen.value = false;
  }
}

function openFriendProfile(f: Friend) {
  applyProfileTarget(resolveProfileTarget(f.device_id));
  if (app.isMobile) app.setMobileView("chat");
  void pushRoute(router, { name: "friend", params: { friendId: f.device_id } });
}

/** 「新的朋友」页：右侧主区展示好友申请列表（微信式） */
const showRequests = computed(() => route.name === "requests");

function openRequests() {
  profileTarget.value = null;
  // ⚠️ 移动端：申请页渲染在**右侧主面板**里，而移动端靠 `mobileView` 平移切换面板 ——
  // 不切过去的话用户还停在会话列表上，表现就是「点了『新的朋友』没反应」
  // （用户 2026-09-12 安卓实测）。与 `openFriendProfile` / `openSearchHistory` 同一处理。
  if (app.isMobile) app.setMobileView("chat");
  void pushRoute(router, { name: "requests" });
}

/** 收起「新的朋友」页：有会话在聊时切回「聊天」tab，
 *  否则会出现右侧在聊、左侧还停在通讯录的错位。 */
function closeRequests() {
  // 移动端返回会话列表（iOS push/pop 语义：申请页是从列表推进去的一层）
  if (app.isMobile) app.setMobileView("list");
  if (app.isMobile) {
    // 申请页的父级是通讯录（不是聊天）：深链直达、无上一跳时也要回得去。
    goBack("/contacts");
    return;
  }
  if (chat.activeConv) void pushRoute(router, { name: "conversation", params: { convId: chat.activeConv } });
  else void pushRoute(router, { name: "contacts" });
}

async function acceptRequest(r: PendingRequest) {
  try {
    await chat.respondRequest(r.from, true);
    app.toast(t("layout.toast.accepted", { name: r.from_nickname }), "success");
  } catch (e) {
    app.toastError(e, t("common.operationFail"));
  }
}
async function rejectRequest(r: PendingRequest) {
  try {
    await chat.respondRequest(r.from, false);
    app.toast(t("layout.toast.rejected"), "info");
  } catch (e) {
    app.toastError(e, t("common.operationFail"));
  }
}
/** 撤回我发出的申请；对方若刚好先同意，后端会明确拒绝并让刷新把终态翻成好友。 */
async function cancelOutgoingRequest(r: OutgoingFriendRequest) {
  try {
    await chat.cancelFriendRequest(r.peer_id);
    app.toast(t("friend.request.withdrawnToast"), "success");
  } catch (e) {
    app.toastError(e, t("common.operationFail"));
    void chat.refreshOutgoingRequests();
  }
}

/** J1-3：失效申请「重新申请」——后端作废旧申请（换新 first_at）后立即重发。 */
async function restartOutgoingRequest(r: OutgoingFriendRequest) {
  try {
    await chat.removeOutgoingRequest(r.peer_id, true);
    app.toast(t("friend.request.resendToast"), "success");
  } catch (e) {
    app.toastError(e, t("common.operationFail"));
    void chat.refreshOutgoingRequests();
  }
}

/** J1-3：移除一条出站申请（失效行 / 已撤回确认行）。 */
async function removeOutgoingRequestRow(r: OutgoingFriendRequest) {
  try {
    await chat.removeOutgoingRequest(r.peer_id, false);
    app.toast(t("friend.request.removedToast"), "success");
  } catch (e) {
    app.toastError(e, t("common.operationFail"));
    void chat.refreshOutgoingRequests();
  }
}

/** 资料页「发消息」：回到消息视图并打开与该好友的会话 */
async function sendMessageTo(id: string) {
  profileTarget.value = null;
  // ⚠️ 视图切换排在一切 await 之前（用户 2026-09-24 #29「切换会话要瞬间响应，数据后台异步加载」）。
  // `openConversation` 第一行就同步写下 `activeConv`，其后才是骨架 + 异步拉消息；
  // 把 `mobileView` 写在 await 之后 ⇒ 移动端点「发消息」要等完两轮 IPC 才翻页，
  // 点下去那一下毫无反应。与 `ConversationList.openConv` 同一顺序。
  if (app.isMobile) app.setMobileView("chat");
  // 「自己」的会话行可能还不存在：先 ensure（后端有 self 分支，会用本机昵称/头像命名），
  // 否则列表里会显示成一串 gosslan-xxxx。
  // ⚠️ 这次 ensure **失败也必须继续往下走**（实测：ensure 一 reject，这个 `await` 就把后面的
  // `openConversation` + 路由推进整段带走 —— 症状是"点自己资料页的『发消息』毫无反应，
  // 而资料页已经被上面那行清空"）。ensure 只是命名优化：会话行还缺时，store 的
  // `openConversation` 自己会再兜底 ensure 一次，所以吞掉错误不会留下半截状态。
  if (id === app.device?.device_id) await api.ensureConversation(id).catch(() => {});
  // 先同步写 activeConv，再落路由：路由 watcher 看到已打开就不会重复拉一次，
  // 同时地址栏/返回链立刻正确。
  const opening = chat.openConversation(id);
  void pushRoute(router, { name: "conversation", params: { convId: id } });
  await opening;
}

async function removeFriend(f: ProfileTarget) {
  profileTarget.value = null;
  try {
    await chat.removeFriend(f.device_id);
    app.toast(t("conv.toast.friendRemoved", { name: f.nickname }), "info");
    // 人已经从好友表删掉：留在 /contacts/:id 会是一张空资料页。
    void pushRoute(router, { name: "contacts" });
  } catch (e) {
    app.toastError(e, t("common.deleteFail"));
  }
}

/** activeConv 变化时同步路由；启动恢复与深链都由 store/路由 watcher 决定。 */
watch(
  () => chat.activeConv,
  (convId) => {
    profileTarget.value = null;
    // 切到 links/favorites 时**不要**被强制拉回 chats——发现页是独立导航目标，
    // 即使有活跃会话也应该让用户继续看发现内容。
    if (convId && navState.value !== "links" && navState.value !== "favorites") {
      const current = route.name === "conversation" ? String(route.params.convId ?? "") : "";
      // 已经停在另一条会话 URL 上时，不把界面切走：启动恢复 / 后台异步打开
      // 都不能覆盖用户刚进入的深链；切会话的调用方（列表、搜索、资料）自己会 push 路由。
      if (current && current !== convId) return;
      if (current !== convId) {
        const target = { name: "conversation", params: { convId } } as const;
        void pushRoute(router, target);
      }
    }
  },
);

/**
 * 导航切换 —— 只决定渲染，不碰子状态值。
 *
 * 每个 navState 自带"记忆"：
 *   chats     → activeConv （当前会话）
 *   contacts  → profileTarget + showRequests （上次点开的好友/申请页）
 *   links     → 独立面板，无子状态
 *   favorites → 独立整页，无子状态
 *
 * 导航切换只改变 navState 这个枚举，右侧内容块的 `v-if/v-else-if` 守卫
 * （已经全部加了 `navState === 'xxx' &&` 前缀）会自动决定显不显示。
 * 值不清除 = 下次切回来自动恢复。
 *
 * 示例流程：
 *   1. 在 chats，activeConv = group:abc → 右侧 ChatWindow
 *   2. 切到 contacts，profileTarget = null → 右侧空态好友列表
 *   3. 点好友张三 → profileTarget = 张三 → 右侧 FriendProfile
 *   4. 切回 chats → activeConv 还在 → 右侧 ChatWindow 恢复
 *   5. 再切到 contacts → profileTarget 还在 → 右侧 FriendProfile 张三
 */

// 冷启动只有一个恢复入口：等 store 初始化后由 store 恢复 last。
// 布局不再猜 convs[0]；深链路由直接让给下面的路由 watcher，避免先查 last 再查深链。
let startupRestoreChecked = false;
watch(
  () => [chat.initialized, route.name] as const,
  ([ready, name]) => {
    if (!ready || startupRestoreChecked) return;
    startupRestoreChecked = true;
    if (name !== "conversation") chat.restoreLastConversation();
  },
  { immediate: true },
);

// 通知点击跳转：好友申请通知 → 切换到联系人视图
function onNavigateToContacts() {
  if (app.isMobile) app.setMobileView("list");
  void pushRoute(router, { name: "contacts" });
}

/**
 * 通知点击跳转：机器人消息 → 打开设置里的「关于」（机器人面板在那儿）。
 *
 * 为什么走设置而不是会话：机器人消息落在**收件箱**，没有会话 id 可路由。
 * 桌面端设置是独立窗口 ⇒ 先把窗口拉起来再定位分区；窗口开不出来时回落到应用内。
 */
function onNavigateToBots() {
  if (app.isMobile) {
    void pushRoute(router, { name: "settings-section", params: { key: "about" } });
    return;
  }
  // 桌面端设置是**独立窗口** ⇒ 复用 `openSettings()`（它已走 launchAuxWindow 的
  // 单飞 + 防抖；这里再自己写一份就成了第二处裸调用 ⇒ 连点会开两次窗）。
  // ⚠️ 独立窗口没法定位到某个分区 ⇒ 那一格靠「设置 › 关于」里看得到机器人面板来兜。
  openSettings();
}

/**
 * 通知点击跳转：打开**通知里那条消息所在的会话**（2026-12-01）。
 *
 * store 那边（`handleNotificationClick`）只负责 `openConversation`（改 activeConv + 拉消息），
 * 够不到路由；而下面那条 `activeConv → 路由` 的 watcher 有深链保护（已经在别的会话 URL 上
 * 就不切），于是 URL 会停在旧会话 —— 之后任何一次数据刷新（groups/friends/initialized）
 * 都会让 `路由 → 会话` 的 watcher 按旧 URL 把会话拉回去。用户实测症状：
 * 「点系统通知 → 先跳到对方窗口 → 又跳回群里」。所以这里补上显式导航，让两边一致。
 */
function onNavigateToConversation(payload: { convId: string }) {
  if (app.isMobile) app.setMobileView("chat");
  const current = route.name === "conversation" ? String(route.params.convId ?? "") : "";
  if (current === payload.convId) return;
  void pushRoute(router, { name: "conversation", params: { convId: payload.convId } });
}

// ---------------- 应用级动作：原生菜单与键盘快捷键共用 ----------------
// macOS 的菜单栏（src-tauri/src/menu.rs）与下面的快捷键都只"发出意图"，
// 真正的动作在这里执行 —— 保证两条路径行为完全一致。
function onAddFriendAction() {
  addFriendOpen.value = true;
  if (app.isMobile) app.setMobileView("list");
}
useShortcuts();

/**
 * 路由对象是否存在。只认首轮数据读过之后的事实；会话 id 可以是好友的 device_id
 * （还没建会话行），所以好友与自己的 id 也算合法，群会话按 `group:<id>` 匹配群表。
 * 不认识的 id 绝不能交给 `openConversation` —— 那会走 `ensureConversation` 凭空建一条空会话。
 */
function isKnownConversation(id: string): boolean {
  if (!id) return false;
  if (chat.conversations.some((c) => c.id === id)) return true;
  if (chat.friends.some((f) => f.device_id === id)) return true;
  if (id === app.device?.device_id) return true;
  return id.startsWith("group:") && chat.groups.some((g) => `group:${g.id}` === id);
}

/**
 * 路由 → 会话/资料状态。
 *
 * 页面级层级现在由路由的历史条目承载（聊天页、我的页、资料页不再各压一条 `useBackLayer`），
 * 所以系统返回键先退路由；只有浮层（弹窗/菜单/灯箱）仍走 `useBackLayer` 的手工栈。
 * 深链进入 `/chats/:id` 时没有「点会话」那一下，这里负责补上打开动作。
 *
 * 必须先等 `chat.initialized`：启动早期好友/会话表还是空的，提前打开既会误判，
 * 也会让未知 id 被 `ensureConversation` 建成一条真实空会话。
 *
 * ⚠️ 这条 watcher **只认路由本身的变化**（2026-12-02 拆开）：
 * 原先它把 `chat.friends` / `chat.groups` 也挂在依赖里，于是**任何一次数据刷新**
 * 都会重跑整段回调 —— 包括「会话已切、URL 还没跟上」那几百毫秒的窗口
 * （点通知进来时 `openConversation` 要等消息加载完才发导航意图）。
 * 那窗口里它会按**旧 URL** 把会话拉回去，于是列表里的选中项先跳到通知那条、
 * 又跳回原来那条，再跳回来（用户 2026-12-02 实测「点通知进应用，列表选中项复跳一下」）。
 * 数据刷新那一半现在归下面那条 watcher，它只更新资料页展示，不碰会话。
 */
watch(
  () => [
    route.name,
    route.params.convId,
    route.params.friendId,
    route.query.msgId,
  ],
  async () => {
    if (!chat.initialized) return;
    if (route.name === "conversation") {
      const convId = String(route.params.convId ?? "");
      if (!isKnownConversation(convId)) return;
      if (chat.activeConv !== convId) await chat.openConversation(convId);
      const msgId = typeof route.query.msgId === "string" ? route.query.msgId : "";
      if (convId && msgId) {
        try {
          toastLocateFailure(await chat.locateMessageInConv(convId, msgId));
        } catch (e) {
          app.toastError(e, t("search.locateLoadFail"));
        }
      }
    } else if (route.name === "friend") {
      const id = String(route.params.friendId ?? "");
      applyProfileTarget(resolveProfileTarget(id));
    } else if (route.name === "contacts") {
      // 通讯录一级列表 = 没有打开任何资料页（修 D-B：点 rail「通讯录」不再停在上一个好友）。
      profileTarget.value = null;
    }
  },
  { immediate: true },
);

/**
 * 数据刷新 → 资料页展示（好友关系、共同群、申请状态）。
 *
 * **只更新资料页，不碰会话**：会话由「路由 → 会话」那条 watcher 按路由驱动，
 * 这里一旦也去 `openConversation`，就会在「store 已切、URL 未跟上」的窗口里
 * 把会话拉回旧 URL（选中项复跳，2026-12-02）。
 */
watch(
  () => [chat.friends, chat.groups, chat.pendingRequests, chat.outgoingRequests, chat.initialized],
  () => {
    if (!chat.initialized) return;
    if (route.name !== "friend") return;
    const id = String(route.params.friendId ?? "");
    applyProfileTarget(resolveProfileTarget(id));
  },
);

/**
 * 深链对象校验：首轮数据读过之后才判，避免启动瞬间把合法深链误判成无效。
 * 无效 = URL 指向一个不存在的会话 / 好友；给出提示并落到对应的一级页，
 * 不允许界面停在「URL 有 id、主区却是空态」的半截状态。
 */
watch(
  () => [chat.initialized, route.name, route.params.convId, route.params.friendId] as const,
  ([ready, name, convId, friendId]) => {
    if (!ready) return;
    if (name === "friend") {
      if (!chat.friendsLoaded || !chat.groupsLoaded) return;
      const id = String(friendId ?? "");
      if (!resolveProfileTarget(id)) {
        app.toast(t("layout.routeMissing"), "info");
        void replaceRoute(router, { name: "contacts" });
      }
      return;
    }
    if (name !== "conversation") return;
    const id = String(convId ?? "");
    if (isKnownConversation(id)) return;
    // 判“不存在”必须两边的表都成功读过：群看会话+群表，单聊看会话+好友表。
    const canJudge = id.startsWith("group:")
      ? chat.conversationsLoaded && chat.groupsLoaded
      : chat.conversationsLoaded && chat.friendsLoaded;
    if (!canJudge) return;
    app.toast(t("layout.routeMissing"), "info");
    void replaceRoute(router, { name: "chats" });
  },
  { immediate: true },
);

// 平台归一 + 桌面深链动作：
// - 移动端 `/links` 是旧路径，归一成 `/me/links`（页面身份只有一份）；
// - 桌面没有「我的」页 / 资料页 / 全屏日志页：设置与日志落到**独立窗口动作**，
//   资料复用设置窗口（其默认分区就是 profile），不是静默跳回聊天（修 D-E）。
watch(
  () => [app.isMobile, route.name] as const,
  ([mobile, name]) => {
    if (mobile) {
      if (name === "links") void replaceRoute(router, { name: "me-links" });
      return;
    }
    if (name === "me") {
      void replaceRoute(router, { name: "chats" });
      return;
    }
    if (name === "me-links") {
      void replaceRoute(router, { name: "links" });
      return;
    }
    if (name === "profile" || name === "settings" || name === "settings-section") {
      openSettings();
      void replaceRoute(router, { name: "chats" });
      return;
    }
    if (name === "logs") {
      openLogs();
      void replaceRoute(router, { name: "chats" });
    }
  },
  { immediate: true },
);

/**
 * 返回快捷键（桌面）：Esc / ⌘[ / Ctrl+[ / Alt+←。
 * 有弹层时让弹层先处理（Reka 自己听 Esc），这里不抢。
 */
function isTypingTarget(target: EventTarget | null): boolean {
  const el = target as HTMLElement | null;
  if (!el) return false;
  return el.isContentEditable || ["INPUT", "TEXTAREA", "SELECT"].includes(el.tagName);
}
function onBackKey(e: KeyboardEvent) {
  if (e.isComposing) return;
  if (document.querySelector("[role='dialog'][data-state='open'], [role='menu'][data-state='open'], [data-reka-popper-content-wrapper]")) return;
  const mod = e.metaKey || e.ctrlKey;
  const isBackKey = e.key === "Escape" || (mod && e.key === "[") || (e.altKey && e.key === "ArrowLeft");
  if (!isBackKey) return;
  if (e.key === "Escape" && isTypingTarget(e.target)) return;
  const name = String(route.name ?? "");
  const root = ["chats", "contacts", "favorites", "links", "me"].includes(name);
  if (root) return;
  e.preventDefault();
  // 每条二级路由显式给出安全落点：联系人详情回通讯录（不是聊天），
  // 收藏详情回收藏列表，「我的」子页回「我的」——不猜、不统一回聊天。
  const fallback: Record<string, string> = {
    conversation: "/chats",
    friend: "/contacts",
    requests: "/contacts",
    favorite: "/favorites",
    search: "/chats",
    "me-links": "/me",
    profile: "/me",
    settings: "/me",
    "settings-section": "/me",
    logs: "/me",
  };
  goBack(fallback[name] ?? "/chats");
}
useEventListener(window, "keydown", onBackKey);

const appActionScope = createInitScope();

// 这些"整页内容"里的任何一个盖上来，聊天就不再可见 ⇒ 同步给 store（判已读/发回执要用）。
// 为什么放在这里、且必须是 watchEffect：它立即执行一次，所以**必须**在所有浮层 ref 声明之后
// （放在前面会撞上 const 的 TDZ）。只有布局层知道这些浮层开没开，store 只保留一个布尔。
watchEffect(() => {
    app.setMobileChatObscured(
      app.isMobile &&
        (settingsOpen.value ||
          logsOpen.value ||
          profileOpen.value ||
          showRequests.value ||
          profileTarget.value !== null ||
          shareOpen.value),
    );
});

onMounted(() => {
  // 本文档确实有那份覆盖层（见 store 里 `overlayMounted` 的长注释）：
  // 独立窗口投递失败时，只有这里能接住。
  preview.overlayMounted = true;
  // mitt 不自动清理，而菜单那 4 条 `listen()` 要等一次 IPC 往返 ⇒ 两半都登记进 initScope。
  // 手写句柄漏的是后半：往返回来时本轮已拆，`unlistenMenu` 还停在 null ⇒ 4 条监听永久挂着。
  appActionScope.onDispose(onAction(NAVIGATE_TO_CONTACTS, onNavigateToContacts));
  appActionScope.onDispose(onAction(NAVIGATE_TO_BOTS, onNavigateToBots));
  appActionScope.onDispose(onOpenConversation(onNavigateToConversation));
  appActionScope.onDispose(onAction(APP_ACTION.openSettings, openSettings));
  appActionScope.onDispose(onAction(APP_ACTION.addFriend, onAddFriendAction));
  appActionScope.onDispose(onAction(APP_ACTION.openLogs, openLogs));
  appActionScope.onDispose(onAction(APP_ACTION.focusSearch, onFocusSearchAction));
  // 原生菜单（仅 macOS）；非 macOS 平台该 Promise 仍会 resolve，只是收不到事件
  void bindMenuEvents().then((fns) => {
    for (const fn of fns) appActionScope.onDispose(fn);
  });
});
onUnmounted(() => {
  preview.overlayMounted = false;
  appActionScope.dispose();
});

// ---------------- 桌面端：列表栏宽度拖拽（rail 64px 固定，列表 280~400px，默认 320px，持久化） ----------------
const RAIL_W = 64;
const LIST_W_MIN = 280;
const LIST_W_MAX = 400;
const LIST_W_DEFAULT = 320;
// 键名要具名：散在调用里的裸字面量没有任何判据能看到它（appearance.test.ts 只
// 交叉核对首屏脚本与 `*_KEY` 常量两边），改名/打错会静默丢掉用户的栏宽偏好。
const LIST_W_KEY = "gosslan-list-w";
const listW = ref(
  Math.min(LIST_W_MAX, Math.max(LIST_W_MIN, Number(storageGet(LIST_W_KEY)) || LIST_W_DEFAULT)),
);
const resizing = ref(false);
/**
 * 抓取偏移：把手命中区整体落在 main 一侧（见模板注释），按下点不在交界线上，
 * 不记这个偏移的话第一次 pointermove 会把列表宽度瞬移到鼠标位置（最多 +8px 跳一下）。
 */
const resizeGrabDX = ref(0);

const LIST_RESIZE_KEY_STEP = 8;
const LIST_RESIZE_KEY_STEP_LARGE = 32;
function setListWidth(next: number, persist = false) {
  listW.value = Math.min(LIST_W_MAX, Math.max(LIST_W_MIN, Math.round(next)));
  if (persist) storageSet(LIST_W_KEY, String(listW.value));
}
function onResizeStart(e: PointerEvent) {
  // 只认鼠标左键：中键/右键拖拽不该改变列表宽度（右键还会弹系统菜单）
  if (e.button !== 0) return;
  resizing.value = true;
  resizeGrabDX.value = e.clientX - (RAIL_W + listW.value);
  (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  document.body.style.cursor = "col-resize";
  document.body.style.userSelect = "none";
}
function onResizeMove(e: PointerEvent) {
  if (!resizing.value) return;
  setListWidth(e.clientX - RAIL_W - resizeGrabDX.value);
}
/**
 * 结束拖拽。除了正常抬手，还要覆盖：指针被系统抢走（`lostpointercapture`）、
 * 指针移出窗口后在其他窗口抬起（收不到 pointerup）——那样 `body` 会残留
 * `col-resize` 与全局 `user-select: none`，用户会以为"界面卡住/选不中字了"。
 */
function onResizeEnd() {
  if (!resizing.value) return;
  resizing.value = false;
  document.body.style.cursor = "";
  document.body.style.userSelect = "";
  storageSet(LIST_W_KEY, String(listW.value));
}
/** 双击分隔条复位默认宽（与任务看板分栏同一直觉，Apple 分栏「重置」惯例）。 */
function resetListWidth() {
  setListWidth(LIST_W_DEFAULT, true);
}
/** 键盘可达：聚焦分隔条后左右箭头微调（Shift 大步）、Home/End 到两端。 */
function onResizeKeydown(e: KeyboardEvent) {
  // Alt/Meta/Ctrl 组合键属于全局快捷键（Alt+← 是返回上层）：不能在分隔条上
  // 既改了栏宽又顺手导航。Shift 是文档约定的大步进，仍放行。
  if (e.altKey || e.ctrlKey || e.metaKey) return;
  const step = e.shiftKey ? LIST_RESIZE_KEY_STEP_LARGE : LIST_RESIZE_KEY_STEP;
  if (e.key === "ArrowLeft") setListWidth(listW.value - step, true);
  else if (e.key === "ArrowRight") setListWidth(listW.value + step, true);
  else if (e.key === "Home") setListWidth(LIST_W_MIN, true);
  else if (e.key === "End") setListWidth(LIST_W_MAX, true);
  else return;
  e.preventDefault();
}
// 拖拽中布局切到移动端/组件卸载会移除被捕获的节点；lostpointercapture 不保证
// 还能送到已摘掉的元素上 ⇒ 这里兜底清掉全局 body 样式，避免光标/选区永久卡住。
onUnmounted(() => {
  if (!resizing.value) return;
  resizing.value = false;
  document.body.style.cursor = "";
  document.body.style.userSelect = "";
});

/**
 * 移动布局下整页覆盖层（MobilePageFrame overlay）的顶部让位：
 * Windows/Linux 窄窗仍保留自绘标题栏（z-[85]），而覆盖层是 z-[60] 的 fixed inset-0，
 * 不让开的话标题栏会压住覆盖层头部与返回键。Android/iOS/macOS 移动布局没有标题栏，让位为 0。
 */
const mobileHidesTitleBar = computed(
  () => app.isMobile && (isAndroid || isIOS || isMac),
);
const mobileOverlayTop = computed(() =>
  app.isMobile && !mobileHidesTitleBar.value ? "var(--gosslan-title-h)" : "0px",
);
</script>

<template>
    <!-- ⚠️ 根容器**不要**加圆角（曾经是 rounded-[var(--gosslan-radius-lg)]）：
        窗口形状由系统 / 窗口外壳负责——Windows 由 DWM（`shadow:true`，Win11 自动圆角，**最大化时不再圆角**）、
        macOS 由 `macos_window.rs::apply_rounded_corners` 在 contentView layer 上裁 20px（与
        `--gosslan-radius-xl` 同源）。应用再画一层圆角就会与外壳边界错位：容器圆角之外那圈露出
        body 底色（亮色 #f1f2f6 ≈ 白），表现为「窗口角上有一道白缝」，关闭键 hover 成红色后尤其刺眼，
        最大化时四角全会出现。圆角交给窗口外壳 = 曲线唯一、严丝合缝。 -->
    <div
    class="relative flex w-full flex-col overflow-hidden bg-[var(--gosslan-caption)] font-gosslan text-[var(--gosslan-text)]"
    :class="app.isMobile
      ? 'h-dvh'
      : 'h-screen ring-1 ring-inset ring-[var(--gosslan-window-ring)]'"
    :style="{ '--gosslan-mobile-overlay-top': mobileOverlayTop }"
  >
    <!-- 移动端顶部安全区：只有不显示自绘标题栏的平台/布局（Android/iOS/macOS 移动档）
         才需要让出系统状态栏；Windows/Linux 窄窗仍保留自绘 TitleBar，不能再叠 24px safe-top。 -->
    <div v-if="mobileHidesTitleBar" class="safe-top shrink-0"></div>

    <!-- 顶部 caption：横贯整个窗口（盖在 rail + list + chat 三列之上），微信 4.0 顶部是整条浅灰拖拽条 -->
    <!--
      窄窗（含高倍界面缩放）在 Windows/Linux 上仍必须保留自绘标题栏：
      这两条平台的窗口没有系统标题栏，若跟着移动布局一起隐藏，用户会失去最小化/最大化/关闭的
      唯一可见入口（Alt+F4 不是可发现的操作）。macOS 窄窗仍按用户要求隐藏（三颗键交给 AppKit，
      进入移动布局时一并收起，2026-10-24）；Android/iOS 本来就没有标题栏。
    -->
    <TitleBar :is-mobile="mobileHidesTitleBar">
      <!-- 主窗口标题栏右侧功能组（画板 DesktopChats）。辅助窗口不传插槽 ⇒ 完全保持原样。
           本人头像与在线点从 rail 移到这里：同一份身份状态只出现一次。 -->
      <template v-if="!app.isMobile" #right>
        <!-- LAN 徽标是**按钮**（2026-11-10 用户）：桌面没有「我的」页那一栏，点标题栏这枚
             LAN · N 就是网络拓扑的入口（移动端入口仍在「我的」列表里）。
             aria-label 带上在线数：可见文本是 "LAN · N"，读屏不该比可见信息更少。 -->
        <button
          type="button"
          class="tap-safe flex h-5 items-center gap-1.5 rounded-full bg-[var(--gosslan-field)] px-2 text-caption font-medium tabular-nums text-[var(--gosslan-text-2)] transition hover:text-[var(--gosslan-text)]"
          :title="t('topology.title')"
          :aria-label="`${t('topology.title')} · ${t('topology.online', { n: onlineDeviceCount })}`"
          @click="topologyOpen = true"
        >
          <span class="h-1.5 w-1.5 rounded-full bg-[var(--gosslan-success)]" aria-hidden="true"></span>
          LAN · {{ onlineDeviceCount }}
        </button>
        <button
          type="button"
          class="tap-safe flex h-[30px] w-[30px] items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]"
          :title="t('titlebar.search')" :aria-label="t('titlebar.search')"
          @click="openGlobalSearch"
        >
          <Icon name="search" class="h-[19px] w-[19px]" />
        </button>
        <button
          type="button"
          class="tap-safe flex h-[30px] w-[30px] items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]"
          :title="t('titlebar.personalize')" :aria-label="t('titlebar.personalize')"
          @click="openAppearanceSettings"
        >
          <Icon name="sliders-horizontal" class="h-[19px] w-[19px]" />
        </button>
        <button
          type="button"
          class="tap-safe relative flex h-[var(--gosslan-caption-avatar)] w-[var(--gosslan-caption-avatar)] shrink-0 items-center justify-center"
          :title="app.present ? t('nav.me.online') : t('nav.me.offline')"
          :aria-label="t('nav.me.openSettings', { status: app.present ? t('nav.me.online') : t('nav.me.offline') })"
          @click="openProfile"
        >
          <SelfAvatar class="h-[var(--gosslan-caption-avatar)] w-[var(--gosslan-caption-avatar)] rounded-full" />
          <span
            class="absolute bottom-0 right-[-1px] h-[9px] w-[9px] rounded-full shadow-[0_0_0_2px_var(--gosslan-caption)]"
            :class="app.present ? 'bg-[var(--gosslan-success)]' : 'bg-[var(--gosslan-status-offline)]'"
          ></span>
        </button>
      </template>
    </TitleBar>

    <!-- 系统级提示占位行（自愈横幅等）：**占独立一行**，不浮在内容上。
         用户 2026-11-06 截图：「界面刚才无响应」横幅压住了左栏搜索行与右栏首行，
         且旧定位 `top:16px` 横切 caption，标题只剩上半截露在横幅上方。
         放在 caption 之后、三列之前：拖动条仍可拖，横幅自身也不会再被容器裁切。 -->
    <slot name="banner" />

    <!-- 桌面：rail（左）| 列表（中）| 聊天（右）三列；移动端按 mobileView 抽屉切换。
         把可拖拽的列表宽 `listW` 暴露成 CSS 变量：会话列表用内联 width，
         收藏页的左列在 `FavoritePanel` 里（拿不到这个 ref），靠 `var(--gosslan-list-w)` 共享同一宽度
         （`style.css` 里已有同名 token，默认 250px 兜底）。 -->
    <div class="relative flex min-h-0 flex-1 overflow-hidden" :style="{ '--gosslan-list-w': `${listW}px` }">
    <!-- 左侧导航栏：顶格到 caption 之下，浅灰与 caption 一体 -->
    <NavRail
      :nav-state="navState"
      :settings-opening="settingsOpening"
      :logs-opening="logsOpening"
      @update:nav-state="onUpdateNavState"
      @open-settings="openSettings"
      @open-logs="openLogs"
    />

    <!-- 会话列表：桌面宽度可拖拽调（默认250px，持久化）；移动端整屏抽屉。
         收藏是**整页**（参考 PC 微信：点收藏后左侧不再显示聊天/通讯录列表），
         所以桌面端收藏打开时把这一列整个收起，主区（收藏页）顶到 rail 右边。
         ⚠️ 移动端 translate 与下方 main 镜像对称（同用「'list' 且非收藏」作为列表态判据）。
         收藏打开时 aside 必须滑走，否则会盖住 main 上的 FavoritePanel 看不见
         （用户 2026-09-19 Android 实测）—— 本分支把 z 序**反过来**（main z-20 在 aside z-10 之上），
         收藏/详情永远盖住列表，所以只滑 30% 做视差即可、不必整列滑出。
         —— 列表 ↔ 详情用 iOS push/pop：两个面板**一起平移**（列表左移、详情从右滑入），
         而**不是** `hidden` 硬切 —— 硬切在滑动窗口里会露出根节点底色，且只有单边在动，
         观感像"网页换页"（用户 2026-09-20「会话列表点进聊天没转场、好友点资料也没有」）。
         离屏面板用 `inert` 摘掉焦点与交互（键盘 Tab 不进不可见面板）。 -->
    <aside
      v-if="app.isMobile || (!favoritesOpen && !isLinksView)"
      class="h-full shrink-0 overflow-hidden bg-[var(--gosslan-list)]"
      :class="app.isMobile
        ? 'absolute inset-y-0 left-0 z-10 w-full ' +
          // 平移与裁剪共用一套时长/缓动（style.css `.pane-parallax`）：两者的进度必须同一根时钟，
          // 否则裁剪边会在转场中途与聊天列左缘错开，重新漏出旧列表。
          (paneAnimate ? 'pane-parallax ' : '') +
          (mobileView === 'list' && !favoritesOpen ? 'translate-x-0 ' : '-translate-x-[30%] ') +
          // 被 main（z-20）盖住时整层退出合成；转场过程中同时按平移进度裁剪，
          // 避免旧列表从边缘露出（用户 2026-11-09 安卓端：
          // 转场那 ~280ms 里旧的整屏列表从底部残余一下）。见 style.css `.pane-under-chat`。
          (mobileView === 'chat' || favoritesOpen
            ? 'pane-under-chat' + (paneAnimate ? '' : ' pane-under-chat--instant')
            : '')
        : ''"
      :inert="app.isMobile && mobileView === 'chat'"
      :style="app.isMobile ? undefined : { width: `${listW}px` }"
    >
      <ConversationList
        :view="listView"
        :active-friend-id="profileTarget?.device_id ?? null"
        :requests-active="showRequests"
        @update:view="onUpdateNavState($event)"
        @open-add-friend="addFriendOpen = true"
        @open-group="groupOpen = true"
        @open-friend="openFriendProfile"
        @open-requests="openRequests"
        @open-profile="openProfile"
        @search-history="openSearchHistory"
        @open-chat="onOpenSearchHit"
        @open-favorite="onOpenFavorite"
      />
    </aside>

    <!-- 拖拽分隔条：命中区**整体落在 main 一侧**（`-mr-2` 抵消 8px 布局宽度，净占位 0），
         不再用 `-mx-1` 向两侧各探 4px —— 那样会盖住左列滚动条带最右 4px，
         用户点滚动条只会触发左右拖拽（2026-11-08 实测）。滚动条带永远归滚动条。
         平时透明，悬停/拖拽时高亮。收藏打开时这一列已收起，这条跟着消失
         （收藏页另有下面那条，见下）。 -->
    <div
      v-if="!app.isMobile && !favoritesOpen && !isLinksView"
      role="separator"
      aria-orientation="vertical"
      tabindex="0"
      :aria-valuenow="listW"
      :aria-valuemin="LIST_W_MIN"
      :aria-valuemax="LIST_W_MAX"
      :aria-label="t('layout.listResize')"
      :title="t('layout.listResize')"
      class="group relative z-30 hidden w-2 shrink-0 cursor-col-resize touch-none select-none outline-none before:absolute before:inset-y-0 before:left-0 before:-right-2 before:content-[''] focus-visible:bg-[var(--gosslan-primary-light)] desktop:md:block"
      :class="resizing ? '-mr-2 bg-[var(--gosslan-primary-light)]' : '-mr-2 hover:bg-[var(--gosslan-hover)]'"
      @pointerdown="onResizeStart"
      @pointermove="onResizeMove"
      @pointerup="onResizeEnd"
      @pointercancel="onResizeEnd"
      @lostpointercapture="onResizeEnd"
      @dblclick="resetListWidth"
      @keydown="onResizeKeydown"
    >
      <span
        class="pointer-events-none absolute inset-y-0 left-0 w-px transition-colors"
        :class="resizing ? 'bg-[var(--gosslan-primary)]' : 'bg-[var(--gosslan-divider)] group-hover:bg-[var(--gosslan-primary)]'"
      ></span>
    </div>

    <!-- 收藏页（整页态）的拖拽条：它的左列渲染在 `FavoritePanel` 里（不是上面的 `<aside>`），
         所以要单独挂一条 —— 绝对定位到「rail + listW」处（main 的左缘就是 rail 右缘），
         复用同一份 `listW` 与拖拽逻辑。这样收藏页的左列宽度与会话列表完全一致、且同样可拖
         （用户 2026-09-20：「宽度和其他页面不一样，而且不能拖动调整」）。
         左缘**正好压在交界线**上、整条向 main 一侧铺开（不再 `- 4`）：
         否则会盖住收藏左列的滚动条带（同日实测的同一根因）。 -->
    <div
      v-if="!app.isMobile && favoritesOpen"
      role="separator"
      aria-orientation="vertical"
      tabindex="0"
      :aria-valuenow="listW"
      :aria-valuemin="LIST_W_MIN"
      :aria-valuemax="LIST_W_MAX"
      :aria-label="t('layout.listResize')"
      :title="t('layout.listResize')"
      class="group absolute inset-y-0 z-30 w-2 cursor-col-resize touch-none select-none outline-none before:absolute before:inset-y-0 before:left-0 before:-right-2 before:content-[''] focus-visible:bg-[var(--gosslan-primary-light)]"
      :class="resizing ? 'bg-[var(--gosslan-primary-light)]' : 'hover:bg-[var(--gosslan-hover)]'"
      :style="{ left: `${RAIL_W + listW}px` }"
      @pointerdown="onResizeStart"
      @pointermove="onResizeMove"
      @pointerup="onResizeEnd"
      @pointercancel="onResizeEnd"
      @lostpointercapture="onResizeEnd"
      @dblclick="resetListWidth"
      @keydown="onResizeKeydown"
    >
      <span
        class="pointer-events-none absolute inset-y-0 left-0 w-px transition-colors"
        :class="resizing ? 'bg-[var(--gosslan-primary)]' : 'bg-[var(--gosslan-divider)] group-hover:bg-[var(--gosslan-primary)]'"
      ></span>
    </div>

    <!-- 右侧聊天区：面板色差替代分割线；移动端聊天区与列表**一起**平移（iOS push/pop 观感），
         用 transform 而非 hidden。详情在上层（z-20）：列表→详情时从右滑入、列表在下层左移 30%；
         详情→列表时反向。这样滑动窗口里始终有内容，不会露出根节点底色。
         离屏时用 `inert` 摘掉焦点与交互（键盘用户 Tab 不进不可见面板）。
         ⚠️ 主区**一律直角**，不加 `rounded-tl`（用户 2026-09-20：「最右边栏的左上角都有个圆角」）——
         之前主区在非整页态带 `rounded-tl`，会在每个页面主区左上角留一个缺角。 -->
    <main
      class="flex h-full min-w-0 flex-1 flex-col bg-[var(--gosslan-chat)]"
      :class="[
        app.isMobile
          ? 'absolute inset-y-0 left-0 z-20 w-full ' +
            (paneAnimate ? 'transition-transform duration-[var(--gosslan-duration)] ease-[var(--gosslan-ease)] ' : '') +
            (mobileView === 'chat' || favoritesOpen ? 'translate-x-0' : 'translate-x-full')
          : '',
      ]"
      :inert="app.isMobile && mobileView === 'list' && !favoritesOpen"
    >
      <!-- 这条底部 padding 是给 fixed 定位的 TabBar 留的占位，只有 TabBar 真正**显示**时才需要。
           ⚠️ 这里与下面 TabBar 的 v-if **共用同一个 `showMobileTabBar`**（不要再各写一份条件）：
           两边一旦不一致，TabBar 已隐藏时 pb 还白留着 → 底部空一大截（用户 2026-09-19）。
           ⚠️ 条高读 `--gosslan-mobile-tabbar-h`，**不许在这里手写字面量**：`ConversationList` 的列表占位读同一个令牌，
           两处各抄一份就会漂移（改一处、最后一行被压住），判据 ㊻ 守着这一条。 -->
      <div
        class="min-h-0 flex flex-1 flex-col desktop:md:pb-0"
        :class="showMobileTabBar ? 'pb-[calc(var(--gosslan-mobile-tabbar-h)+var(--gosslan-inset-bottom))]' : ''"
        :style="app.isMobile && app.keyboardInset > 0
          ? { paddingBottom: `${app.keyboardInset + 8}px` }
          : undefined"
      >
        <!-- 发现页（navState='discover'）：纯内容，无额外头部。
             切换入口藏在内容右上角（FavoritePanel 里点 Compass 切链接，反之亦然）。 -->
        <!-- 聊天页保活（2026-11-09）：桌面端切到通讯录/收藏/设置时**不卸载** ChatWindow，
             回来时列表位置、测量表、输入草稿都还在，避免整块重建。移动端离开聊天仍卸载省内存。
             `v-show` 只负责显隐；真正决定挂不挂的是 `v-if`。 -->
        <ChatWindow
          v-if="keepChatMounted || (navState === 'chats' && chat.activeConv)"
          v-show="navState === 'chats' && !!chat.activeConv"
          @open-share="shareOpen = true"
        />
        <!-- 非聊天页分支：聊天页保活时这里只渲染其它页面/空态，不会与 ChatWindow 同时可见。 -->
        <template v-if="navState !== 'chats' || !chat.activeConv">
        <!-- 我的页面（navState='me'） -->
        <template v-if="navState === 'me'">
          <!-- 与聊天/通讯录列表**同族**：列表底 `--gosslan-list`、行悬停 `--gosslan-list-hover`、
               行间内缩分隔线。此前是白底 + `--gosslan-hover` + 无分隔线，和别的列表对不上
               （用户 2026-09-20：「我的也是一样的问题」）。 -->
          <OverlayScroll class="h-full bg-[var(--gosslan-list)]"><div class="flex h-full flex-col">
            <!-- 头部：头像 + 昵称（点进去编辑资料） -->
            <button
              class="flex w-full shrink-0 items-center gap-3 border-b border-[var(--gosslan-divider)] px-4 py-4 text-left transition hover:bg-[var(--gosslan-list-hover)]"
              :aria-label="t('nav.profile')"
              @click="openProfile()"
            >
              <!-- 没上传头像时同样是那套 emoji 小动物（用户 2026-10-07：「它是一个蓝色的
                   一个图标，跟那个头像没有同步」）。原来这里画的是 lucide 的 `UserCircle`
                   ⇒ 同一个账号在导航栏是 emoji、在「我的」页是个蓝灰人形。 -->
              <SelfAvatar class="h-14 w-14 shrink-0 rounded-full" />
              <div class="flex min-w-0 flex-1 flex-col">
                <span class="truncate text-base font-medium" :title="app.device?.nickname || app.device?.device_id || t('nav.me')">{{ app.device?.nickname || app.device?.device_id || t("nav.me") }}</span>
                <span class="truncate text-meta text-[var(--gosslan-text-2)]" :title="app.device?.device_id">{{ app.device?.device_id || "" }}</span>
              </div>
            </button>
            <!-- 菜单列表。不再重复放「资料」：上方头像本身已是资料入口（用户 2026-09-20）。
                 顺序：设置 → 网络拓扑 → 链接 → 日志（链接在日志上面，用户 2026-09-20）。
                 图标与桌面 NavRail 一致用 lucide 线性图标，不再用 📋 emoji（用户 2026-09-20「日志图标好奇怪」）。 -->
            <div class="flex flex-col">
              <!-- 跨群「我的任务」（ADR-0026 S2）：TabBar 固定 4 项，一级入口收进「我的」页。 -->
              <button v-if="app.taskRedesignEnabled" class="flex items-center gap-3 px-4 py-3.5 text-left transition hover:bg-[var(--gosslan-list-hover)]" @click="app.openMyTasks()">
                <Icon name="list-todo" class="h-5 w-5 text-[var(--gosslan-text-2)]" />
                <span class="flex-1 text-body">{{ t("todo.myTasks.entry") }}</span>
                <span v-if="chat.myTaskBadge > 0" class="text-caption tabular-nums text-[var(--gosslan-text-2)]">
                  {{ chat.myTaskBadge }}
                </span>
              </button>
              <div
                v-if="app.taskRedesignEnabled"
                class="ml-12 h-px shrink-0 bg-[var(--gosslan-divider)]"
              ></div>
              <button class="flex items-center gap-3 px-4 py-3.5 text-left transition hover:bg-[var(--gosslan-list-hover)]" @click="openSettings()">
                <Icon name="settings" class="h-5 w-5 text-[var(--gosslan-text-2)]" />
                <span class="flex-1 text-body">{{ t("nav.settings") }}</span>
              </button>
              <!-- 行间内缩分隔线（从文本列起 = px-4 + 20 图标 + gap-3 = 48px ⇒ ml-12），
                   与聊天/通讯录列表同款；末行不加。
                   ⚠️ 放成**兄弟节点**而不是塞进 `<button>` 里：`<div>` 不是 phrasing content，
                   塞进 button 是非法 HTML。 -->
              <div class="ml-12 h-px shrink-0 bg-[var(--gosslan-divider)]"></div>
              <!-- 网络拓扑（2026-11-10 用户）：可视化自己 / 直连 / 中转 / 好友关系。 -->
              <button class="flex items-center gap-3 px-4 py-3.5 text-left transition hover:bg-[var(--gosslan-list-hover)]" @click="topologyOpen = true">
                <Icon name="network" class="h-5 w-5 text-[var(--gosslan-text-2)]" />
                <span class="flex-1 text-body">{{ t("topology.title") }}</span>
              </button>
              <div class="ml-12 h-px shrink-0 bg-[var(--gosslan-divider)]"></div>
              <button class="flex items-center gap-3 px-4 py-3.5 text-left transition hover:bg-[var(--gosslan-list-hover)]" @click="openMobileLinks">
                <NavIcon name="links" variant="rail" class="text-[var(--gosslan-text-2)]" />
                <span class="flex-1 text-body">{{ t("nav.links") }}</span>
              </button>
              <div class="ml-12 h-px shrink-0 bg-[var(--gosslan-divider)]"></div>
              <button class="flex items-center gap-3 px-4 py-3.5 text-left transition hover:bg-[var(--gosslan-list-hover)]" @click="openLogs()">
                <Icon name="scroll-text" class="h-5 w-5 text-[var(--gosslan-text-2)]" />
                <span class="flex-1 text-body">{{ t("nav.logs") }}</span>
              </button>
            </div>
          </div></OverlayScroll>
        </template>
        <!-- 收藏页：桌面端在右栏整页渲染（左列表 + 右详情两栏）；
             移动端作为普通底部 tab（保留 tab 栏），点具体收藏才在 FavoritePanel 内部新开详情页。
             ⚠️ 这里必须是 `v-else-if`（接到上面「我的」那条 `v-if="navState === 'me'"`），
             否则「我的」页会和链尾的兜底空态（「选择一个会话开始聊天」）**同时渲染**——
             两条互不相干的条件链各自命中，用户会看到「我的」下面还挂着一个空会话页（用户 2026-09-20）。 -->
        <FavoritePanel v-else-if="favoritesOpen && !app.isMobile" @close="closeFavorites" />
        <FavoritePanel v-else-if="app.isMobile && navState === 'favorites'" />
        <LinksList v-else-if="!app.isMobile && isLinksView" :opening="linksOpening" @open="openLink" />
        <!-- 新的朋友页：右侧展示好友申请列表（微信式） -->
        <div v-else-if="navState === 'contacts' && showRequests" class="flex h-full flex-col">
          <div class="flex shrink-0 items-center border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-chat)] px-4" :style="{ height: 'var(--gosslan-header-h)' }">
            <span class="text-title font-medium">{{ t("conv.newFriends") }}</span>
          </div>
          <OverlayScroll class="gosslan-scroll min-h-0 flex-1 bg-[var(--gosslan-chat)] py-2">
            <FriendRequestList
              :requests="chat.pendingRequests"
              :outgoing="chat.outgoingRequests"
              :open="true"
              @close="closeRequests"
              @accept="acceptRequest"
              @reject="rejectRequest"
              @cancel="cancelOutgoingRequest"
              @restart="restartOutgoingRequest"
              @remove="removeOutgoingRequestRow"
            />
          </OverlayScroll>
        </div>
        <FriendProfile
          v-else-if="navState === 'contacts' && profileTarget !== null"
          :friend="profileTarget"
          @send-message="sendMessageTo"
          @remove="removeFriend"
        />
        <div
          v-else
          data-empty-state
          class="relative flex h-full select-none flex-col items-center justify-center px-6 text-center text-[var(--gosslan-text-2)]"
        >
          <!-- 品牌底盘：画板 DesktopChats 的 68px 奶油方块 + 应用标记（放大到 44px）。
               只出现在**未选会话**的空态；移动端这块不在列表页，不会挤占头部。 -->
          <div
            data-orb
            class="mb-5 flex h-[68px] w-[68px] items-center justify-center rounded-[var(--gosslan-radius-xl)] bg-[var(--gosslan-orb-bg)] shadow-[inset_0_0_0_1px_var(--gosslan-orb-ring)]"
          >
            <!-- 品牌标记直接复用第 2 段生成的单一应用图标源（不在这里再手绘第二份 mark）。
                 标记位图自带方形蓝底，必须按「内圆角 = 外圆角 − 间距」削角（68−44 每边 12，
                 16−12=4），否则圆角底盘里会露出直角（2026-11-07 用户反馈）。 -->
            <img data-orb-mark="44" :src="appMark" class="h-11 w-11 rounded-[var(--gosslan-radius-orb-mark-44)]" alt="" aria-hidden="true" draggable="false" />
          </div>
          <h3 class="text-display font-semibold leading-[28px] tracking-[-0.01em] text-[var(--gosslan-text)]">
            {{ navState === "contacts" ? t("layout.selectContact") : t("layout.selectConversation") }}
          </h3>
          <p class="mt-2 text-fine leading-[19px]">
            {{ t("layout.emptySubtitle") }}<br />
            <b class="font-semibold text-[var(--gosslan-text)]">{{ t("layout.tagline") }}</b>
          </p>
          <!-- 空态要给**下一步**，不只陈述状态（HIG：empty state should guide）。
               用户 2026-09-12 晚 #13：「聊天界面如果没有聊天信息的话，这一块左右两边有点割裂。
               他们的样式能不能统一一点？主要的功能是：1. 如果你有好友，就有一个『发起聊天』；
               2. 如果你没有好友列表，就只有一个『添加好友』的按钮。这个按钮在会话框页面和
               聊天列表页面，你可以做一个文字说明兜底，或者在样式上做一个空状态就行了。」
               ⇒ 与左侧会话列表**同一口径**：有好友 → 发起聊天（跳通讯录选人）；
                 无好友 → 添加好友；两种情况都配同一句说明文字。
               ⚠️ 通讯录页不能用「发起聊天」：那里 `navState` 已经是 contacts，
                 点它等于把同一个值再赋一次，按钮看起来活着、实际什么都不发生。
                 通讯录的空态给「添加好友」，这是这一页真正可执行的下一步。 -->
          <div class="mt-5 flex flex-col items-center gap-2">
            <template v-if="navState === 'contacts'">
              <PrimaryBtn size="large" @click="addFriendOpen = true">
                <Icon name="plus" class="h-4 w-4" />
                {{ t("common.addFriend") }}
              </PrimaryBtn>
              <div class="text-meta opacity-70">{{ t("layout.contactHint") }}</div>
            </template>
            <template v-else>
              <PrimaryBtn
                v-if="chat.friends.length"
                size="large"
                @click="onUpdateNavState('contacts')"
              >
                <Icon name="plus" class="h-4 w-4" />
                {{ t("conv.startChat") }}
              </PrimaryBtn>
              <PrimaryBtn v-else size="large" @click="addFriendOpen = true">
                <Icon name="plus" class="h-4 w-4" />
                {{ t("common.addFriend") }}
              </PrimaryBtn>
              <div class="text-meta opacity-70">
                {{
                  chat.friends.length
                    ? t("conv.emptyHintHasFriends")
                    : chat.friendsError
                      ? t("conv.contactsLoadFailedHint")
                      : t("conv.emptyHintNoFriends")
                }}
              </div>
            </template>
          </div>

          <!-- 状态 chip：读数与标题栏同一个来源（局域网可见节点数），不是装饰数字。 -->
          <div class="mt-6 flex flex-wrap justify-center gap-2 text-caption font-semibold">
            <span
              class="flex items-center gap-1.5 rounded-full bg-[var(--gosslan-panel)] px-2.5 py-1 shadow-[inset_0_0_0_1px_var(--gosslan-border)]"
            >
              <span class="h-1.5 w-1.5 rounded-full bg-[var(--gosslan-primary)]" aria-hidden="true"></span>
              {{ t("layout.chipDevices", { n: onlineDeviceCount }) }}
            </span>
            <span
              class="flex items-center gap-1.5 rounded-full bg-[var(--gosslan-panel)] px-2.5 py-1 shadow-[inset_0_0_0_1px_var(--gosslan-border)]"
            >
              <span class="h-1.5 w-1.5 rounded-full bg-[var(--gosslan-success)]" aria-hidden="true"></span>
              {{ t("layout.chipE2ee") }}
            </span>
            <span
              class="flex items-center gap-1.5 rounded-full bg-[var(--gosslan-panel)] px-2.5 py-1 shadow-[inset_0_0_0_1px_var(--gosslan-border)]"
            >
              <span class="h-1.5 w-1.5 rounded-full bg-[var(--gosslan-danger)]" aria-hidden="true"></span>
              {{ t("layout.chipServerless") }}
            </span>
          </div>

          <!-- 快捷键提示（画板右下角）。非 macOS 换成 Ctrl 组合，不展示平台用不了的 ⌘。 -->
          <div class="absolute bottom-4 right-[18px] hidden items-center gap-1.5 text-caption text-[var(--gosslan-text-2)] opacity-70 desktop:md:flex">
            <Icon name="info" class="h-3 w-3" />
            {{ isMac ? t("layout.shortcutHintMac") : t("layout.shortcutHint") }}
          </div>
        </div>
        </template>
      </div>
    </main>
    </div>

    <!-- 移动端底部导航：4 按钮（聊天 / 通讯录 / 收藏 / 我的）；软键盘弹出时收起（避免浮在键盘上方遮挡输入）。
         显示条件**统一走 `showMobileTabBar`**（与上面内容区的 pb 占位同源，不要再各写一份）：
         只在**四个一级 tab** 上显示 —— 聊天/通讯录列表（`mobileView === 'list'`）、收藏、我的；
         进 Chat 详情 / 收藏详情 / 设置 / 日志 / 链接 等二级页时整个隐藏（二级页不该有一级页的 TabBar）。
         收藏列表是普通一级 tab；只有点进单条收藏（`/favorites/:favId`）才按下钻页处理。 -->
    <nav
      v-if="showMobileTabBar"
      :aria-label="t('nav.primary')"
      class="safe-bottom surface-chrome absolute bottom-0 left-0 right-0 z-40 flex items-center justify-around border-t border-[var(--gosslan-border)]"
    >
      <button
        class="relative flex flex-1 flex-col items-center justify-center gap-0.5 py-1.5"
        :class="navState === 'chats' ? 'text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)]'"
        :aria-current="navState === 'chats' ? 'page' : undefined"
        @click="selectMobileTab('chats', 'list')"
      >
        <span class="nav-glyph-pill relative" :data-active="navState === 'chats'">
          <motion.span
            v-if="navState === 'chats'"
            layout-id="tab-active"
            class="pointer-events-none absolute inset-0 rounded-full bg-[color-mix(in_srgb,var(--gosslan-primary)_13%,transparent)]"
            :transition="tabPillTransition"
          />
          <NavIcon name="chats" :active="navState === 'chats'" variant="tab" />
          <UnreadBadge
            v-if="chat.totalUnread > 0"
            :count="chat.totalUnread"
            class="absolute -right-2.5 -top-1"
          />
        </span>
        <span class="text-caption">{{ t("nav.chats") }}</span>
      </button>
      <button
        class="relative flex flex-1 flex-col items-center justify-center gap-0.5 py-1.5"
        :class="navState === 'contacts' ? 'text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)]'"
        :aria-current="navState === 'contacts' ? 'page' : undefined"
        @click="selectMobileTab('contacts', 'list')"
      >
        <span class="nav-glyph-pill relative" :data-active="navState === 'contacts'">
          <motion.span
            v-if="navState === 'contacts'"
            layout-id="tab-active"
            class="pointer-events-none absolute inset-0 rounded-full bg-[color-mix(in_srgb,var(--gosslan-primary)_13%,transparent)]"
            :transition="tabPillTransition"
          />
          <NavIcon name="contacts" :active="navState === 'contacts'" variant="tab" />
          <UnreadBadge
            v-if="chat.pendingRequests.length"
            :count="chat.pendingRequests.length"
            class="absolute -right-2.5 -top-1"
          />
        </span>
        <span class="text-caption">{{ t("nav.contacts") }}</span>
      </button>
      <!-- 收藏：移动端 rail hidden desktop:md:flex（看不到），TabBar 保留入口。
           桌面端 NavRail 也有星标按钮，风格一致。 -->
      <button
        class="relative flex flex-1 flex-col items-center justify-center gap-0.5 py-1.5"
        :class="navState === 'favorites' ? 'text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)]'"
        :aria-current="navState === 'favorites' ? 'page' : undefined"
        @click="selectMobileTab('favorites', 'chat')"
      >
        <span class="nav-glyph-pill relative" :data-active="navState === 'favorites'">
          <motion.span
            v-if="navState === 'favorites'"
            layout-id="tab-active"
            class="pointer-events-none absolute inset-0 rounded-full bg-[color-mix(in_srgb,var(--gosslan-primary)_13%,transparent)]"
            :transition="tabPillTransition"
          />
          <NavIcon name="favorites" :active="navState === 'favorites'" variant="tab" />
        </span>
        <span class="text-caption">{{ t("nav.favorites") }}</span>
      </button>
      <!-- 我的：设置 / 链接 / 运行日志收进「我的」页的菜单（TabBar 最多 4 项）。
           本分支用「我的」tab 取代了旧的「更多」弹出 sheet（用户 2026-09-20 的改版：
           设置/链接/日志都进「我的」，不再需要二级 sheet）。 -->
      <button
        class="relative flex flex-1 flex-col items-center justify-center gap-0.5 py-1.5"
        :class="navState === 'me' ? 'text-[var(--gosslan-accent-ink)]' : 'text-[var(--gosslan-text-2)]'"
        :aria-current="navState === 'me' ? 'page' : undefined"
        @click="selectMobileTab('me', 'chat')"
      >
        <span class="nav-glyph-pill relative" :data-active="navState === 'me'">
          <motion.span
            v-if="navState === 'me'"
            layout-id="tab-active"
            class="pointer-events-none absolute inset-0 rounded-full bg-[color-mix(in_srgb,var(--gosslan-primary)_13%,transparent)]"
            :transition="tabPillTransition"
          />
          <Icon name="user-circle" class="nav-glyph h-5 w-5" :stroke-width="navState === 'me' ? 2.35 : 1.9" />
        </span>
        <span class="text-caption">{{ t("nav.me") }}</span>
      </button>
    </nav>

    <!-- 弹窗：设置仅打开时挂载，共享目录首次打开后保留。lazyPanel 的 defineAsyncComponent 在组件
         首次渲染时就会触发 chunk 加载；旧写法无条件渲染、只靠 :open 隐藏，导致首屏就把设置/
         分享一并拉下来。关闭态没有可交互内容；打开时的挂载路径由 search/share/overlay/
         settingsmobile 探针覆盖。
         ChatSearchDialog 例外：2026-12-31 加 v-if 后 `--only=search` 的 full-app 用例失败
         （路由已切到 /favorites/:id，但页面仍残留一个显示“搜索失败”的搜索弹窗）；根因未定位
         前保持既有挂载方式，不用调整探针来掩盖问题。 -->
    <SettingsPanel v-if="settingsOpen" :open="settingsOpen" :route-driven="app.isMobile" @close="closeSettings" />
    <!-- 搜索聊天记录结果页（会话列表搜索框回车打开） -->
    <ChatSearchDialog
      :open="searchOpen"
      :initial-keyword="searchSeed"
      route-driven
      @close="closeSearch"
      @open-conversation="onOpenSearchHit"
      @open-favorite="onOpenFavorite"
    />

    <AddFriendModal :open="addFriendOpen" @close="addFriendOpen = false" @chat="openChatFromFriend" />
    <GroupCreateModal :open="groupOpen" @close="groupOpen = false" />
    <ShareDirectory v-if="shareMounted" :open="shareOpen" @close="shareOpen = false" />

    <!-- 移动端运行日志页：全屏覆盖、带返回（桌面端走独立窗口，见 open_log_window） -->
    <Transition :name="navigationDirection === 'back' ? 'page-slide-back' : 'page-slide'">
      <LogViewer v-if="app.isMobile && logsOpen" route-driven @back="closeLogs" />
    </Transition>

    <!-- 移动端链接页：从「我的」下钻进来的全屏覆盖层（桌面端在左列渲染） -->
    <Transition :name="navigationDirection === 'back' ? 'page-slide-back' : 'page-slide'">
      <LinksList v-if="app.isMobile && isLinksView" :opening="linksOpening" route-driven @open="openLink" @back="onLinksBack" />
    </Transition>

    <!-- 移动端资料页：可编辑资料，从「我的」下钻进来（桌面端回落到设置） -->
    <Transition :name="navigationDirection === 'back' ? 'page-slide-back' : 'page-slide'">
      <MobilePageFrame
        v-if="app.isMobile && profileOpen"
        mode="overlay"
        :scroll="false"
        :title="t('nav.profile')"
        @back="closeProfile"
      >
        <!-- 页面级内边距与设置一级/二级页同口径（p-4）。⚠️ 这一层当天改过两回：
             先按「资料卡走满宽」删掉 p-4，用户随后回报「个人资料周围没有边距」并拍板恢复
             —— 满宽那版是拿**卡片内部**的按钮排布说的，不是要卡片贴屏幕边。
             别再删这一层：卡片的圆角与描边需要页边距才看得出来。 -->
        <OverlayScroll class="gosslan-scroll min-h-0 flex-1 py-4">
          <ProfileSection :active="profileOpen" :reload-token="profileReloadToken" />
        </OverlayScroll>
      </MobilePageFrame>
    </Transition>

    <!-- 全局图片预览：**整个应用只有这一个实例**（用户 2026-09-24 #40）。
         状态在 `useImagePreviewStore`，任何功能都按 `{items, startIndex, source}` 调它，
         不再各自挂一份 `<ImageLightbox>` 各抄一遍数组。
         桌面端由**独立预览窗口**（`preview.html`，全局单例）显示，`inWindow` 为真时
         这份覆盖层让位（不要两份同时画同一张图）。移动端没有多窗口能力，仍走这里。 -->
    <ImageLightbox
      :images="preview.images"
      v-model:index="preview.index"
      :open="preview.open && !preview.inWindow"
      :origin="preview.origin"
      @close="preview.close()"
    />

    <!-- 网络拓扑：全屏覆盖层；发消息时关掉它并切到聊天。 -->
    <NetworkTopology
      v-if="topologyOpen"
      @close="topologyOpen = false"
      @open-chat="(id) => { topologyOpen = false; void chat.openConversation(id); if (app.isMobile) app.setMobileView('chat'); }"
    />

    <!-- Toast：主窗口与独立窗口共用的 HUD（见 `ToastHud.vue` 的说明）。 -->
    <ToastHud />
  </div>
</template>
