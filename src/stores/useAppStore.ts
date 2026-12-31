import { acceptHMRUpdate, defineStore } from "pinia";
import { computed, ref } from "vue";
import { api, type SettingsChanged } from "@/api";
import { isPermissionGranted, requestPermission } from "@tauri-apps/plugin-notification";
import { applyTheme } from "@/utils/color";
import { sleep } from "@/utils/defer";
import { raceWithFallback } from "@/utils/raceWithFallback";
import { toastErrorText } from "@/composables/useErrorText";
import { useDebounceFn } from "@vueuse/core";
import { createInitScope, type InitScope } from "@/utils/initScope";
import { NARROW_LAYOUT_QUERY, isAndroid, isIOS, isMobilePlatform, resolveMobileLayout } from "@/utils/platform";
import { resolveKeyboardState, type KeyboardBaseline } from "@/utils/keyboardInsets";
import {
  APPEARANCE_STORAGE_KEY,
  LEGACY_DARK_STORAGE_KEY,
  isAppearanceMode,
  readStoredAppearance,
  resolveDark,
  type AppearanceMode,
} from "@/utils/appearance";
import {
  CHAT_STYLE_FONT_MIGRATION_VERSION,
  clampFontSize,
  defaultChatStyle,
  fontPx,
  migrateChatStyleFontSize,
  parsePeerStyle,
  type ChatStyleConfig,
} from "@/utils/chatStyle";
import {
  t,
  applyPreference,
  currentLocale,
  currentPreference,
  isLanguagePreference,
  type LanguagePreference,
} from "@/i18n";
import { isMac } from "@/utils/platform";
import { pushToast, type ToastAction, type ToastKind } from "@/utils/toastManager";
import type { AppSettings, ChannelStatus, DeviceInfo, InterfaceInfo, PreviousRunReport, RelayPolicy, RuntimeSnapshot } from "@/types";
import { decideBleAutostart } from "@/utils/crashLoop";
import { safeStorageBackend, storageGet, storageRemove, storageSet } from "../utils/safeStorage.ts";
import { clearAllPendingShipStorage } from "@/utils/todoPendingShip";

export type { AppearanceMode };

const THEME_KEY = "gosslan.themeColor";
const FONT_KEY = "gosslan.fontFamily";
const CHAT_STYLE_KEY = "gosslan.chatStyle";
/**
 * 字号口径迁移标记（带版本号）：v1 把移动端旧默认 14 抬到 16、把低于下限的
 * 12/13 抬到 14。只写一次，避免每次启动都把用户手动选的 14 再抬成 16。
 * 桌面启动不写标记 —— 等真正进入移动布局时再迁移。
 */
const CHAT_STYLE_FONT_MIGRATION_KEY = "gosslan.chatStyleFontMigration";

/** 启动时（store 尚未建立 `isMobile`）先按同一套平台判据算一次布局，供默认字号使用。 */
function bootIsMobile(): boolean {
  return (
    typeof window !== "undefined" &&
    resolveMobileLayout({ android: isAndroid, ios: isIOS, narrow: window.matchMedia(NARROW_LAYOUT_QUERY).matches })
  );
}

/** 移动端把字号夹到 14px 下限；桌面端原样返回。 */
function clampChatStyle(style: ChatStyleConfig, mobile: boolean): ChatStyleConfig {
  const fontSize = clampFontSize(style.fontSize, mobile);
  return fontSize === style.fontSize ? style : { ...style, fontSize };
}

/**
 * 启动时 localStorage 里的**原始**样式。迁移需要看到迁移前的档位
 * （12/13 与旧默认 14 的去向不同），所以不能先用 `clampChatStyle` 把它抹平。
 */
let bootLocalRawChatStyle: ChatStyleConfig | null = null;

/** 从 localStorage 读取聊天样式（启动先本地，后端返回后覆盖）。 */
function loadLocalChatStyle(): ChatStyleConfig {
  const raw = storageGet(CHAT_STYLE_KEY);
  if (raw) {
    bootLocalRawChatStyle = parsePeerStyle(raw);
    return clampChatStyle(bootLocalRawChatStyle, bootIsMobile());
  }
  return defaultChatStyle(bootIsMobile());
}

/**
 * 上一轮 `app.init()` 的注册容器（与 `useChatStore` 同一套理由，见 `utils/initScope`）：
 * 句柄必须在**模块作用域**，因为 `acceptHMRUpdate` 换的是整个 store 实例 —— 放在 setup 里的
 * 状态对"下一轮 init"是一片空白，拆不到上一轮注册的东西。
 * 后果是系统外观 / 键盘高度 / 移动布局这几个监听每次热替换叠一份，写的是同一个值但各跑一遍
 * IPC（跟随系统时切一次外观，落库会被连写 N 次）。
 * 各窗口是独立 JS 上下文 ⇒ 模块级变量天然按窗口分开，不会互相拆掉对方的监听。
 */
let appInitScope: InitScope | null = null;

export const useAppStore = defineStore("app", () => {
  const device = ref<DeviceInfo | null>(null);
  const interfaces = ref<InterfaceInfo[]>([]);
  const online = ref(false);
  /**
   * **我自己的在线状态**：任一通道在跑 = 在线；两个都关才是离线（用户 2026-09-12 定的规则）。
   *
   * 与 `online` 的区别：`online` 只表示"局域网在跑"，而手机端蓝牙是自动开启的
   * —— 没连 Wi-Fi 但蓝牙在跑时，用户也应该显示"在线"。
   */
  const present = ref(false);
  const boundIp = ref<string | null>(null);
  /** 上次选择的网卡（持久化偏好；离线时作为设置页默认项）。 */
  const preferredIp = ref<string | null>(null);
  const shareDir = ref<string | null>(null);

  /** 外观模式（用户意图）。跟随系统时 dark 由系统偏好解析而来。 */
  const appearance = ref<AppearanceMode>(readStoredAppearance(safeStorageBackend));
  /**
   * 系统当前是否为深色。**在 store 创建时就同步取值**，而不是等到 init —— 
   * 这样第一次 applyDarkNow()（可能发生在 init 之前）就已经拿到正确的系统值。
   */
  const systemDark = ref<boolean>(
    typeof window !== "undefined" && typeof window.matchMedia === "function"
      ? window.matchMedia("(prefers-color-scheme: dark)").matches
      : false,
  );
  /**
   * 当前**实际**外观。解析规则在 utils/appearance.ts（纯函数 + 有测试，
   * 且与 index.html 骨架里的那份内联实现同源、由测试对照）。
   * 刻意做成 computed：既有代码里大量 `app.dark` 读取处无需任何改动即可继续工作，
   * 写入则统一走 applyAppearance()。
   */
  const dark = computed<boolean>(() => resolveDark(appearance.value, systemDark.value));
  const themeColor = ref<string>(storageGet(THEME_KEY) || "#2f6bff");
  const fontFamily = ref<string>(storageGet(FONT_KEY) || "");

  /** 本机聊天显示样式（气泡配色 / 字号 / 紧凑模式），即点即存并广播同步。 */
  const chatStyle = ref<ChatStyleConfig>(loadLocalChatStyle());
  /** 后端设置快照里的原始样式（迁移优先看它，其次才回落到启动时的本地值）。 */
  let loadedChatStyleRaw: ChatStyleConfig | null = null;
  /** 本轮是否已处理过迁移（含"标记已是最新"），避免 resize 反复跑。 */
  let chatStyleMigrationChecked = false;
  /** 后端设置快照是否已应用 —— 读设置之前不迁移，免得被随后到达的旧快照覆盖。 */
  let settingsLoaded = false;
  /** 对端样式表（device_id -> 样式 JSON）：按「发送者自己的偏好」渲染其消息气泡。 */
  const peerStyles = ref<Record<string, string>>({});

  /**
   * 拖放正落在「群任务」表单的图片投放区上（用户 2026-09-17）。
   *
   * 为什么要在 store 里：Tauri 的 `onDragDropEvent` 是 **webview 级**事件 ——
   * 主窗口的 ChatWindow 也在监听拖放（往聊天里发文件）。群任务表单打开时它的
   * 投放区命中了拖放，就必须让 ChatWindow 的监听让位，否则同一份文件既进任务
   * 又被当聊天附件发出去。ChatWindow 的 `canDropInto` 读这个标志让位。
   */
  const boardDropActive = ref(false);
  function setBoardDropActive(v: boolean) {
    boardDropActive.value = v;
  }

  // ---------------- 通知偏好 ----------------
  /** 桌面通知开关（后端持久化；默认开）。 */
  const notifyEnabled = ref<boolean>(true);
  /** 通知是否显示消息正文（隐私开关；默认显示）。 */
  const notifyShowContent = ref<boolean>(true);
  /** 群任务截止提醒开关（ADR-0026 S5；默认开，与通知总开关分开）。 */
  const todoReminderEnabled = ref<boolean>(true);
  /**
   * 责任模型新入口的**本机灰度开关**（S6；默认开）。
   *
   * 只控制本机的新入口（我的任务入口/角色字段/动作按钮/截止提醒），不删数据、不改协议：
   * 关掉后界面回到旧式操作面，已写入的 v2 字段仍被读取（不会写坏）。
   * 存在本地而不是设置表：灰度按设备放量，不要求跨端一致；也没必要为回滚动设置契约。
   */
  const TASK_REDESIGN_KEY = "gosslan.taskRedesign.v1";
  const taskRedesignEnabled = ref<boolean>(storageGet(TASK_REDESIGN_KEY) !== "0");
  function setTaskRedesignEnabled(v: boolean) {
    taskRedesignEnabled.value = v;
    storageSet(TASK_REDESIGN_KEY, v ? "1" : "0");
  }
  /** 强提醒声音（默认开；系统静音/勿扰时由系统通知通道决定不响）。 */
  const remindSound = ref<boolean>(true);
  /** 强提醒振动（默认开；仅支持振动的平台生效）。 */
  const remindVibrate = ref<boolean>(true);
  /**
   * 权限缓存三态：`null` 从没问过 / `false` 问过且**被拒** / `true` 已授权。
   *
   * 为什么不能只有 `false` 一个值（审计阶段 4 · 4.2）：原先"没问过"和"被拒了"都是 `false`，
   * 于是每次通知批次都要重跑 `isPermissionGranted()` + `requestPermission()` 两次 IPC，
   * 被拒的系统下每 1.5s 问一遍。设置页的开关走 `force` 参数重新申请（见 `setNotifyEnabled`），
   * 所以"缓存被拒"不会把用户后来在系统设置里改判的路径堵死。
   */
  let notifyPermission: boolean | null = null;

  /**
   * 请求通知权限。`force=true` 用于**用户动作上下文**（点开关）：忽略缓存重新申请，
   * 否则"先被拒、后来在系统设置里放开"的场景会永远拿到缓存的 false。
   */
  async function ensureNotifyPermission(force = false): Promise<boolean> {
    if (!force && notifyPermission !== null) return notifyPermission;
    let granted = await isPermissionGranted();
    if (!granted) granted = (await requestPermission()) === "granted";
    notifyPermission = granted;
    return granted;
  }

  /**
   * 打开/关闭桌面通知。
   * 打开时先请求权限（在用户点开关这个上下文里，而不是等某条消息到达时才弹）；
   * 被拒绝则保持关闭并明确告知，不写脏状态。
   */
  async function setNotifyEnabled(v: boolean) {
    if (v) {
      // 用户主动点开关 ⇒ 必须真的去问一次（force），不能被"上次被拒"的缓存挡掉
      const ok = await ensureNotifyPermission(true);
      if (!ok) {
        toast(t("notify.permissionDenied"), "error");
        return;
      }
    }
    notifyEnabled.value = v;
    void persistSettings();
  }

  function setNotifyShowContent(v: boolean) {
    notifyShowContent.value = v;
    void persistSettings();
  }

  function setTodoReminderEnabled(v: boolean) {
    todoReminderEnabled.value = v;
    void persistSettings();
  }

  function setRemindSound(v: boolean) {
    remindSound.value = v;
    void persistSettings();
  }

  function setRemindVibrate(v: boolean) {
    remindVibrate.value = v;
    void persistSettings();
  }

  const groupDnd = ref<Record<string, boolean>>({});
  async function setGroupDnd(groupId: string, enabled: boolean) {
    const previous = groupDnd.value;
    groupDnd.value = { ...previous, [groupId]: enabled };
    const saved = await persistSettings();
    if (!saved) groupDnd.value = previous;
    return saved;
  }

  // ---------------- 中继授权（P2 / M4） ----------------
  /**
   * 我愿不愿意替别人转发消息（多跳中继）。
   *
   * 默认 `all` = **与今天的行为完全一致**（多跳转发一直是无条件的）。默认不做成 `off`：
   * 跨跳投递依赖中间节点转发，默认关掉会让已有拓扑静默丢消息（用户明确要求
   * "现有局域网聊天不能搞坏"）。想限制中继的用户在设置页显式选择。
   */
  const relayPolicy = ref<RelayPolicy>("all");
  /** 白名单（`allowlist` 策略用）：只替这些设备转发。 */
  const relayAllowlist = ref<string[]>([]);

  function setRelayPolicy(p: RelayPolicy) {
    relayPolicy.value = p;
    void persistSettings();
  }

  function toggleRelayAllowlist(deviceId: string) {
    relayAllowlist.value = relayAllowlist.value.includes(deviceId)
      ? relayAllowlist.value.filter((x) => x !== deviceId)
      : [...relayAllowlist.value, deviceId];
    void persistSettings();
  }

  // ---------------- 语言 ----------------
  /** 语言偏好（system / zh-CN / en-US，后端持久化；默认跟随系统）。 */
  const language = ref<LanguagePreference>(currentPreference());

  /**
   * 把解析后的语言推给后端重建 macOS 菜单栏（原生控件的文案不归 WebView 管）。
   * 前端是"跟随系统"规则的唯一真相，所以由这里推，而不是后端自己检测。
   *
   * 这里**继续**静默：失败只影响菜单栏那几行文案，语言偏好本身由 `persistSettings`
   * 落库（它失败会 toast），所以不必为同一件事弹两次提示。
   */
  function pushUiLanguage() {
    void api.setUiLanguage(currentLocale()).catch(() => {
      /* 非 macOS 平台为空实现；偶发 IPC 失败不影响使用 */
    });
  }

  /** 切换语言偏好：立即生效（i18n 响应式更新）+ 持久化到后端。 */
  function setLanguage(p: LanguagePreference) {
    applyPreference(p);
    language.value = p;
    pushUiLanguage();
    void persistSettings();
  }

  // 轻量 toast：渲染/计时/去重/限流交给 Reka Toast（见 utils/toastManager 与 ToastHud）。
  function toast(text: string, type: ToastKind = "info") {
    pushToast(text, type);
  }

  /**
   * 带一个按钮的提示：按钮文案 + 动作都由调用方给（目前只给"辅助窗口创建失败"用）。
   * 复用 `pushToast` 的去重/限流，不另造一套。
   */
  function toastAction(text: string, type: ToastKind, action: ToastAction) {
    pushToast(text, type, action);
  }

  /**
   * 错误提示统一出口：**结论 + 一句人话原因**（如「发送失败 · 对方不是好友」）。
   *
   * A1 修正（2026-11-06）：失败必须给出具体原因，不能只报失败；但 toast 只有一行，
   * 原文超过约 20 个汉字宽时退回结论句，原因留给页面内错误档。
   * 技术串（错误码 / URL / 堆栈 / err 对象）只经 `toastErrorText(..., { log: true })` 进 console，
   * 绝不上屏。所有 `catch` 里的错误提示都应走这里（见 utils/errors.ts）。
   */
  function toastError(e: unknown, prefix: string) {
    toast(toastErrorText(e, prefix, { log: true }), "error");
  }

  /**
   * 响应式布局状态。**建 store 时就先判一次**，不等 init()：
   * 首帧渲染早于 init，而 init 里任何一步 IPC 抛错都不该把移动端留在默认 false 上
   * —— 那等于"手机上永久挂着桌面三栏"（#27）。判据在 `platform.ts::resolveMobileLayout`
   * （平台优先、宽度兜底），init 里的 `applyIsMobile()` 会再确认一次并写 `html.is-mobile`。
   */
  const isMobile = ref(
    typeof window === "undefined"
      ? false
      : resolveMobileLayout({
          android: isAndroid,
          ios: isIOS,
          narrow: window.matchMedia(NARROW_LAYOUT_QUERY).matches,
        }),
  );
  const mobileView = ref<"list" | "chat">("list");
  /** R1/P1：mobileView 只允许经此 action 改写（页面/布局不得直写 store 状态）。 */
  function setMobileView(v: "list" | "chat") {
    mobileView.value = v;
  }
  /**
   * 桌面端当前主内容是否在聊天页（由 ResponsiveLayout 的 navState 同步）。
   * 任务提醒用它区分“真的在看该群”与“停在其他页面但 activeConv 恰好还是该群”。
   */
  const chatPageActive = ref<boolean>(true);
  function setChatPageActive(v: boolean) {
    chatPageActive.value = v;
  }
  /**
   * 移动端此刻是否有"整页内容盖住了聊天"（设置页 / 运行日志 / 新的朋友 / 好友资料 / 分享面板）。
   *
   * 由 `ResponsiveLayout` 统一维护（它才知道这些浮层开没开）。**判"已读"必须看它**：
   * 用户实测（2026-09-12）：在聊天界面点进了「设置」（整页浮层），此时对方发来消息，
   * 自己根本没看到，却已经判成已读、把回执发回去了。
   */
  const mobileChatObscured = ref(false);
  /** `ResponsiveLayout` 用：把"聊天被整页浮层盖住"这件事同步给 store。 */
  function setMobileChatObscured(v: boolean) {
    mobileChatObscured.value = v;
  }

  /**
   * 是否处于**多选模式**（聊天页的批量操作）。
   *
   * 为什么放 store：移动端底部 Tab 栏要据此隐藏（微信多选时也不显示 Tab 栏 ——
   * 否则操作条会叠在 4rem 的 Tab 栏之上，两个条挤在一起），而 Tab 栏在
   * `ResponsiveLayout` 里、多选态在 `ChatWindow` 里，两边只能靠 store 沟通。
   */
  const multiSelectActive = ref(false);
  function setMultiSelectActive(v: boolean) {
    multiSelectActive.value = v;
  }
  /**
   * 后台任务面板的开关（2026-10-25：入口从浮动药丸迁到会话列表页脚）。
   *
   * 为什么放 store 而不是模块级 ref：页脚与 `TaskCenter` 都走同一个 pinia 实例，
   * 探针、多窗口与 HMR 都不会各自拿到一份"看不见的第二个开关"。
   */
  const taskCenterOpen = ref(false);
  function openTaskCenter() {
    taskCenterOpen.value = true;
  }
  function closeTaskCenter() {
    taskCenterOpen.value = false;
  }
  /**
   * 跨群「我的任务」面板开关（ADR-0026 S2）。
   *
   * 与 `taskCenterOpen` 同一形态：开关住 store，页脚、「我的」页与面板本体共用
   * 同一个 pinia 实例；不另开第二个“看不见的开关”。
   */
  const myTasksOpen = ref(false);
  function openMyTasks() {
    myTasksOpen.value = true;
  }
  function closeMyTasks() {
    myTasksOpen.value = false;
  }
  /**
   * **聊天视图此刻是否真的可见** —— 判已读/发已读回执的唯一判据。
   *
   * 桌面端恒 `true`（聊天气泡就在主窗口里，没有页层级概念）；
   * 移动端要求：当前页是聊天 **且** 没有整页浮层盖在上面。
   * 注意：`document.hidden`（应用切到后台）由调用方另行判断 —— 它不进 computed（不是响应式）。
   */
  const chatVisible = computed(
    () => !isMobile.value || (mobileView.value === "chat" && !mobileChatObscured.value),
  );
  /** 移动端软键盘是否弹出（视口被压缩超过阈值即认为弹出）：用于收起底部导航，避免浮在键盘上方。 */
  const keyboardOpen = ref(false);
  /**
   * 被软键盘盖住的高度（px）。**这是"键盘遮挡输入框"的真正补量**：
   *
   * - Android（WebView 走 adjustResize）：`window.innerHeight` 会随键盘一起缩，
   *   所以补量必须是 **0** —— 再补一次就是把输入框往键盘上方顶、中间多出一段空隙
   *   （用户 2026-11-09 安卓截图：输入卡和键盘之间空一大截）。这里仍需要把
   *   `keyboardOpen` 置真（收起底栏、去掉安全区留白），判据是布局高度比基线矮了 >120px。
   * - iOS（键盘只缩视觉视口，布局视口不变）：差值≈键盘高度 ⇒ 用它给聊天区加底部
   *   内边距，输入框才会浮在键盘之上，而不是被压在键盘下面。
   *
   * 之前的实现两种平台共用「差值≥80 就补」，Android 在 resize 之后又被补了一次，
   * 于是输入卡与键盘之间多出安全区那一段。平台拆分逻辑在 `utils/keyboardInsets.ts`（有单测）。
   */
  const keyboardInset = ref(0);

  function watchKeyboard(): () => void {
    const vv = window.visualViewport;
    if (!vv) return () => {};
    let baseline: KeyboardBaseline = { base: 0, baseWidth: 0 };
    const onChange = () => {
      const next = resolveKeyboardState(
        {
          innerHeight: window.innerHeight,
          innerWidth: window.innerWidth,
          vvHeight: vv.height,
          vvOffsetTop: vv.offsetTop,
        },
        baseline,
        isAndroid,
        // 桌面拖窗口也会让布局高度缩 >120px，但桌面没有软键盘：
        // 传平台身份让 `resolveKeyboardState` 直接返回「未弹起」（2026-12-18 用户实报底距跳变）。
        isMobilePlatform,
      );
      baseline = { base: next.base, baseWidth: next.baseWidth };
      keyboardInset.value = next.inset;
      keyboardOpen.value = next.open;
    };
    vv.addEventListener("resize", onChange);
    vv.addEventListener("scroll", onChange);
    onChange();
    return () => {
      vv.removeEventListener("resize", onChange);
      vv.removeEventListener("scroll", onChange);
    };
  }

  function applyThemeNow() {
    // 亮/暗的最差底色与推进方向不同 ⇒ 必须把当前实际外观一起交给调色板求解。
    applyTheme(themeColor.value, fontFamily.value, dark.value);
  }

  /**
   * 连续拖色时把重算合并到**一帧一次**。
   *
   * 求解器一次 ~2.9ms（`buildThemeTokens` 实测），颜色选择器的 `input` 事件按帧率来
   * （拖动时 60/s）⇒ 裸调等于把主线程的 17% 丢在算色上，拖动会掉帧。
   * 只对连续输入生效：点色板格子这种离散操作必须**同步**落地（见 `setThemeColor`）。
   */
  let themeFrame = 0;
  function applyThemeNextFrame() {
    if (themeFrame) return;
    themeFrame = requestAnimationFrame(() => {
      themeFrame = 0;
      applyThemeNow();
    });
  }
  /** 同步落地前先把排着的那一帧撤掉，避免同一轮里算两遍、也避免旧值覆盖新值。 */
  function flushThemeFrame() {
    if (!themeFrame) return;
    cancelAnimationFrame(themeFrame);
    themeFrame = 0;
    applyThemeNow();
  }

  /**
   * 切换亮暗：先翻类名，再**重算整套主题色**。
   *
   * 派生阶梯（hover/active/on-primary/accent-ink）现在由算法按外观求解，写在 <html> 的内联样式上；
   * 只翻类名不重算，暗色会继承亮色那一套内联值 —— 症状正是"深色下按钮还是浅色档"。
   */
  function applyDarkNow() {
    document.documentElement.classList.toggle("dark", dark.value);
    if (isAndroid) {
      const host = window as Window & { GosslanSystemBars?: { setDark: (value: boolean) => void } };
      host.GosslanSystemBars?.setDark(dark.value);
    }
    applyThemeNow();
  }

  /** 聊天字号落到全局 CSS 变量（消息气泡 / 输入框引用）。 */
  function applyChatStyleNow() {
    document.documentElement.style.setProperty("--gosslan-msg-size", `${fontPx(chatStyle.value.fontSize)}px`);
  }

  /**
   * 移动端存量字号迁移（v1）：带版本标记，只跑一次。
   *
   * 规则见 `migrateChatStyleFontSize`：旧默认 14→16；低于下限的 12/13→14；
   * 已手动调到 16/18 的保持不动。桌面端不参与（默认仍是 14），也不写标记
   * —— 否则一次桌面启动就会把"以后切到移动端"的那次迁移永久跳过。
   *
   * @param source 快照/本地读到的**原始**样式；缺省时退回当前 store 值。
   * @returns 是否刚完成迁移（调用方据此把迁移后的值落库一次）。
   */
  function runChatStyleFontMigration(source: ChatStyleConfig | null): boolean {
    if (chatStyleMigrationChecked) return false;
    if (!isMobile.value) return false;
    const stored = Number.parseInt(storageGet(CHAT_STYLE_FONT_MIGRATION_KEY) ?? "", 10);
    if (Number.isFinite(stored) && stored >= CHAT_STYLE_FONT_MIGRATION_VERSION) {
      chatStyleMigrationChecked = true;
      return false;
    }
    chatStyleMigrationChecked = true;
    storageSet(CHAT_STYLE_FONT_MIGRATION_KEY, String(CHAT_STYLE_FONT_MIGRATION_VERSION));
    const migrated = clampChatStyle(migrateChatStyleFontSize(source ?? chatStyle.value, true), true);
    if (migrated.fontSize !== chatStyle.value.fontSize) {
      chatStyle.value = migrated;
      applyChatStyleNow();
    }
    return true;
  }

  /** 持久化全部偏好到后端 SQLite（重启后恢复，不依赖 WebView localStorage）。 */
  /**
   * 通道状态（局域网/蓝牙）**唯一真相源**。
   *
   * 用户实测的 bug：在「添加好友」页打开局域网通道，回到设置里却显示"已关闭" ——
   * 因为两处各自持有一份通道状态快照，而移动端设置页会**一直挂载**，
   * `active` 不变就不再重新拉取，于是显示过期状态。放进 store 后，
   * 任何一处开关都更新同一份状态，两边不可能再不一致。
   */
  const channels = ref<ChannelStatus[]>([]);
  /** 最近一次运行状态快照（`ble`/`peerCount` 这类只有快照才有的字段从这里读）。 */
  const runtime = ref<RuntimeSnapshot | null>(null);
  /** 上一轮崩溃报告（启动时异步拉取；**不阻塞** init）。 */
  const previousExit = ref<PreviousRunReport | null>(null);
  /** 本次启动是否因"上次在蓝牙模块崩溃"暂停自动开启（权威快照字段）。 */
  const bleAutostartHeld = computed(() => runtime.value?.bleAutostartHeld ?? null);
  let previousReportPromise: Promise<PreviousRunReport | null> | null = null;

  /**
   * 通道开关的「正在切换」标记（key = 通道名），只给 UI 一个 loading 态用。
   *
   * 开关是**乐观更新**的（用户 2026-09-13 的规则）：点下去立刻按用户意图切，
   * 再去后端真正启停。这个标记**不参与**开关的取值 —— 取值永远是"用户意图或权威快照"，
   * 否则又会变成"等后端"的老毛病。
   */
  const channelPending = ref<Record<string, boolean>>({});
  function markChannelPending(channel: string, pending: boolean) {
    const next = { ...channelPending.value };
    if (pending) next[channel] = true;
    else delete next[channel];
    channelPending.value = next;
  }
  const isChannelPending = (channel: string) => !!channelPending.value[channel];

  /**
   * 应用一份运行状态快照（**唯一入口**）。
   *
   * `channels` / `online` / `boundIp` 三份 UI 状态以前由两个命令 + 两个事件分别维护，
   * 于是"同一件事两份状态"必然不同步（用户实测：添加好友里开了局域网、设置里还显示关）。
   * 现在它们**只能**从这一份 `RuntimeSnapshot` 写入 —— 想改状态就必须先改后端。
   */
  function applyRuntimeSnapshot(snap: RuntimeSnapshot | null | undefined) {
    if (!snap) return;
    if (Array.isArray(snap.channels)) channels.value = snap.channels;
    online.value = !!snap.online;
    present.value = !!snap.present;
    boundIp.value = snap.boundIp ?? null;
    runtime.value = snap;
  }

  /** 拉一次运行状态（窗口初始化 / 手动刷新）。失败保持现状，不清空界面。 */
  async function refreshRuntime() {
    try {
      applyRuntimeSnapshot(await api.getRuntimeSnapshot());
    } catch {
      /* 后端暂不可用：保持现状 */
    }
  }

  /**
   * 等上一轮报告最多 `ms` 毫秒；超时给 `null`（调用方按 **fail-closed** 处理）。
   *
   * 只给蓝牙自动开启用：那条路径在启动后 2 s 才跑，可以等一小会儿；
   * 但绝不能把启动本身拖住 —— `init` 只启动 promise，不 await 它。
   */
  async function waitPreviousExit(ms: number): Promise<PreviousRunReport | null> {
    if (previousExit.value) return previousExit.value;
    const p = previousReportPromise;
    if (!p) return null;
    // 先胜即清计时器：旧裸 Promise.race 在 p 先胜时不清 setTimeout，会空触发一次。
    return await raceWithFallback(p, ms, null);
  }

  /**
   * 按需拉起蓝牙通道（幂等、绝不抛错）。
   *
   * 「像 BitChat 一样默认就开」在**体验**上仍然成立：首次安装 bt_enabled 缺省为开，这里就会
   * 把它拉起来；区别只是**启动时不碰 BLE**，等用户真正打开「添加好友」/网络设置时才拉起 ——
   * 这样即使 BLE 启动路径里还有崩溃点，也不会表现为"打开应用就闪退"（安卓的入口强制
   * panic=abort，一旦 panic 就是整进程消失、连日志都难拿）。
   *
   * ⚠️ **必须尊重用户偏好**（用户 2026-09-14 桌面实测：关掉蓝牙、退出重进又被打开）：
   * 判据用 preferred（持久化偏好）而**不是** enabled/running（此刻在不在跑）。应用刚启动时
   * 通道必然没在跑，若拿 running 判就会把"用户明确关掉"重新打开。
   */
  let bluetoothEnsureTried = false;
  async function ensureBluetoothOn(opts: { manual?: boolean } = {}) {
    if (bluetoothEnsureTried) return;
    try {
      // 快照还没到（首次安装 / 极早的调用）时先拉一次，别把"尚未加载"误判成"用户关了"。
      if (!channels.value.some((c) => c.channel === "bluetooth")) await refreshRuntime();
      const ch = channels.value.find((c) => c.channel === "bluetooth");
      // 拿不到通道状态 ⇒ 不置位，留给下一次调用（打开「添加好友」/网络设置）重试。
      if (!ch) return;
      if (!opts.manual) {
        // 崩溃循环熔断（用户 2026-10-25 拍板）：上一轮崩在蓝牙、或报告读不到（fail-closed）
        // ⇒ 本次自动路径不拉起。**不置 `bluetoothEnsureTried`**：手动入口仍要能走。
        let report = previousExit.value;
        if (!report) report = await waitPreviousExit(800);
        const decision = decideBleAutostart({
          manual: false,
          heldReason: runtime.value?.bleAutostartHeld ?? null,
          report,
          reportUnreadable: report === null,
        });
        if (!decision.start) {
          void api
            .logFrontendError("ble-held", `code=BLE_AUTOSTART_HELD reason=${decision.reason}`)
            .catch(() => {});
          return;
        }
      }
      bluetoothEnsureTried = true;
      // 用户明确关掉 ⇒ 永远不要自动拉起（本 bug 的修复点）。
      if (!ch.preferred) return;
      if (ch.running) return;
      // 硬件/构建层面就不可用 ⇒ 直接不试（用户 2026-11-20：「蓝牙硬件有问题就该直接不可用」）。
      // 旧行为是照样发两次 setChannelEnabled 再等 2s —— 注定失败的空转，且日志里像"后端坏了"。
      // `available` 缺字段（旧后端）时不拦：那可能是"还不知道"，拦住就成了误判。
      if (ch.available === false) return;
      // ⚠️ 这里**不申请任何权限**：本函数会被"启动后 2s"那条自动路径调用，而
      //   「移动端启动路径不申请任何权限、不碰任何平台专有代码」是硬规则（见 `init()` 末尾）。
      //   权限一律**按需**：真正要用蓝牙的入口（「添加好友」/ 网络设置）会先显式
      //   `api.requestBlePermissions()`（见 `AddFriendModal` / `NetworkSection`）。
      //   启动这条只负责"权限已经给了就自动开"；没给就保持关闭，等用户去用蓝牙时再问 ——
      //   否则首启会连弹两次权限框，而且第一次弹在**首次布局**前后，会把视口读坏
      //   （用户 2026-09-21：安卓首启弹框后首页变成桌面三栏布局）。
      for (let attempt = 0; attempt < 2; attempt++) {
        if (channels.value.find((c) => c.channel === "bluetooth")?.running) return;
        try {
          applyRuntimeSnapshot(await api.setChannelEnabled("bluetooth", true));
          return;
        } catch {
          await sleep(2000);
        }
      }
    } catch {
      /* 失败就保持关闭：界面会显示"已关闭"，用户可手动再试 */
    }
  }

  /**
   * 开关某条通道。**错误交给调用方**去 toast（各处文案不同）。
   *
   * ## 乐观更新（用户 2026-09-13：「所有的这种操作都是以乐观更新优先响应用户需求」）
   *
   * 顺序固定为：**先按用户意图改状态 → 再让后端执行 → 成功用权威快照收尾 / 失败回退并抛错**。
   * 期间挂 `channelPending` 标记，UI 可以在开关上转一个小圈（失败由调用方 toast）。
   *
   * 为什么这条路径**必须**乐观：蓝牙启停不是毫秒级的 ——
   * `ble::start` 里 `start_peripheral` 要等 CoreBluetooth 回报状态（`peripheral::STATE_WAIT = 3s`），
   * `ble::stop` 要等扫描任务退出（`STOP_TIMEOUT = 2s`）再逐条拆链路。
   * 原来 `await` 完才改开关 ⇒ 用户点一下要干等 2~3 秒开关才动，体感就是"点了很卡、
   * 过好一会儿才开/才关"（用户 2026-09-13 Mac 实测）。
   *
   * ⚠️ 必须同时刷新 **通道状态** 与 **网络状态**：局域网这一件事有两份前端表示
   * （`channels[lan].enabled` 来自快照，`online` 也来自快照）。
   * 只刷新前者的话，「添加好友」页把局域网打开后，**设置页的开关仍然是关的**
   * —— 用户 2026-09-12 安卓实测报告的"两处不同步"就是这个。
   * 现在两处 UI 都只认这一条路径（设置页也改用通道状态），所以不可能再各说各话。
   */
  async function setChannelEnabled(channel: "lan" | "bluetooth", enabled: boolean) {
    // 回退用的现场：**改之前**的权威状态（不是"上一次乐观值"）
    const prev = { channels: channels.value, online: online.value, boundIp: boundIp.value, runtime: runtime.value };
    // ① 乐观：当帧就按用户意图切，开关立刻响应
    channels.value = prev.channels.map((c) => (c.channel === channel ? { ...c, enabled } : c));
    if (channel === "lan") online.value = enabled;
    markChannelPending(channel, true);
    try {
      // ② 后端返回的快照才是权威（其它窗口也靠它同步）：成功就用它收尾，不再多拉一次
      applyRuntimeSnapshot(await api.setChannelEnabled(channel, enabled));
    } catch (e) {
      // ③ 失败：回退到调用前的状态，错误交给调用方 toast
      channels.value = prev.channels;
      online.value = prev.online;
      boundIp.value = prev.boundIp;
      runtime.value = prev.runtime;
      throw e;
    } finally {
      markChannelPending(channel, false);
    }
  }

  /**
   * ⚠️ 这里**以前**有一套 `settingsDirty` / `lastLocalWriteAt` / grace 窗口守卫，专门用来
   * 防"本窗口写完设置后又被自己发出的 `settings-changed` 事件回灌旧快照"（症状：点了主题又跳回去）。
   * 现在不需要了：后端用 `emit_filter` **不把事件回发给发起窗口**，本窗口永远收不到自己写的那次变更
   * （见 `state::notify_settings_changed` / `SettingsPatch`）。少一套需要长期维护的状态机。
   */
  async function persistSettings() {
    try {
      await api.saveSettings({
        themeColor: themeColor.value,
        fontFamily: fontFamily.value,
        // darkMode = 解析后的**结果**（跟随系统时按系统偏好算出来），保留写入以兼容旧读取方；
        // appearanceMode = 用户的**意图**，重启后据此恢复。
        darkMode: dark.value,
        appearanceMode: appearance.value,
        notifyEnabled: notifyEnabled.value,
        notifyShowContent: notifyShowContent.value,
        todoReminderEnabled: todoReminderEnabled.value,
        remindSound: remindSound.value,
        remindVibrate: remindVibrate.value,
        groupDnd: JSON.stringify(groupDnd.value),
        language: language.value,
        relayPolicy: relayPolicy.value,
        relayAllowlist: JSON.stringify(relayAllowlist.value),
        bindIp: boundIp.value ?? preferredIp.value,
        chatStyle: JSON.stringify(chatStyle.value),
        peerStyles: null, // 对端样式表由后端维护，前端只读
      });
    } catch (e) {
      // 界面已经按用户意图生效了，所以**不**回滚（打断比丢设置更糟）；但也**不能一声不响**：
      // 这样改完重启就变回旧值，用户此前拿不到任何线索（审计 B1-F4）。
      // 连写不会叠屏：`pushToast` 按 kind+文案复用同一个 id（见 utils/toastManager）。
      toast(t("settings.toast.saveFailed"), "error");
      console.warn("[settings] 设置未能落库：界面已生效，重启后可能回退", e);
      // toast 只有"当时在场的人"看得见，而 `console.warn` 到不了日志文件（本仓不把前端 console 转进后端日志）
      // ⇒ 事后用户说「重启后设置变回去了」时，诊断包里这一笔是空的。留痕走后端日志通道（蓝牙那格同形状）。
      void api.logFrontendError("settings-save-failed", `code=SETTINGS_PERSIST_FAILED err=${String(e)}`).catch(() => {});
      return false;
    }
    return true;
  }

  /**
   * 高频写入的**去抖持久化**：视觉立即生效，落库合并到 300ms 内一次。
   *
   * 为什么需要：颜色选择器（`<input type="color">`）拖动时每个像素变化都发一次
   * `input`，原实现每次都走一遍 `persistSettings()`（一个 IPC + 一条 SQLite 写）。
   * 连发粘贴的场景里同类问题是"每次按键一次 IPC" —— 主线程被 IPC 往返占住，
   * 输入框自己的渲染就掉帧。去抖后：拖动/连发期间只写最后一次，停手 300ms 内必落库。
   *
   * 读者注意：`persistSettings` 在**执行时**读当前 store 值，所以即使它与其它
   * 直接调用交错，后写的那一次总是最新值，不会把旧值写回去。
   *
   * `useDebounceFn` 的 `flush()` 只在真有待写入时执行（无待执行是空操作）——
   * 下面 `beforeunload`/`visibilitychange` 那两条落库出口吃的就是这一条，
   * 已由 `defer.test.ts` 的真值表钉住（库换语义 ⇒ 测试红）。
   */
  const persistSoon = useDebounceFn(() => void persistSettings(), 300);

  /** 主题翻转帧禁用全站过渡；连续切换时只保留最后一个定时器，避免旧定时器提前摘类。 */
  let themeSwitchTimer = 0;
  function markThemeSwitching(root: HTMLElement) {
    root.classList.add("theme-switching");
    if (themeSwitchTimer) window.clearTimeout(themeSwitchTimer);
    themeSwitchTimer = window.setTimeout(() => {
      themeSwitchTimer = 0;
      root.classList.remove("theme-switching");
    }, 250);
  }

  /**
   * 切换外观的**唯一**写入口：改模式 → 落 localStorage → 应用到 DOM → 持久化。
   * `theme-switching` 用来在变量整体翻转的那一帧禁用全站过渡（否则会看到渐变色闪一下）。
   */
  function applyAppearance(mode: AppearanceMode) {
    appearance.value = mode;
    storageSet(APPEARANCE_STORAGE_KEY, mode);
    markThemeSwitching(document.documentElement);
    applyDarkNow();
    void persistSettings();
  }

  /** 设置页的三选一：跟随系统 / 浅色 / 深色。 */
  function setAppearance(mode: AppearanceMode) {
    applyAppearance(mode);
  }

  /**
   * 导航栏的快捷切换（太阳 / 月亮）：在当前**实际**外观上取反，并写成显式选择。
   * 刻意不回落到"跟随系统"—— 快捷开关的语义就是"我现在就要另一个外观"。
   */
  function toggleDark() {
    applyAppearance(dark.value ? "light" : "dark");
  }

  /**
   * 跟随系统：监听系统外观变化。
   * 只有 appearance === "system" 时才需要改界面；强制模式下系统怎么变都不该影响用户的选择。
   */
  function watchSystemAppearance(): () => void {
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    systemDark.value = mq.matches;
    const onChange = (e: MediaQueryListEvent) => {
      systemDark.value = e.matches;
      if (appearance.value !== "system") return;
      const root = document.documentElement;
      markThemeSwitching(root);
      applyDarkNow();
      void persistSettings(); // 解析结果变了，顺手把 darkMode 刷新到位
    };
    mq.addEventListener("change", onChange);
    return () => mq.removeEventListener("change", onChange);
  }

  /**
   * 改主题色。
   *
   * `continuous = true` 表示**连续输入**（拖动颜色选择器），此时去抖写库；
   * 点色板格子是离散操作，**立即写库** —— 这样"点一下"之后数据库马上就是新值，
   * 任何并发到来的 `settings-changed` 也读不到旧值（后端不会把事件回发给发起窗口）。
   */
  function setThemeColor(c: string, continuous = false) {
    themeColor.value = c;
    storageSet(THEME_KEY, c);
    // 拖动时按帧合并（一道 ~2.9ms 的求解不该跟着 60Hz 的 input 跑）；点选时同步落地。
    if (continuous) applyThemeNextFrame();
    else {
      flushThemeFrame();
      applyThemeNow();
    }
    if (continuous) persistSoon();
    else void persistSettings();
  }

  function setFontFamily(f: string) {
    fontFamily.value = f;
    storageSet(FONT_KEY, f);
    applyThemeNow();
    void persistSettings();
  }

  /** 聊天样式即点即改：立即生效 → 本地 + 后端持久化 → 广播给已连接节点。 */
  function setChatStyle(patch: Partial<ChatStyleConfig>) {
    chatStyle.value = clampChatStyle({ ...chatStyle.value, ...patch }, isMobile.value);
    storageSet(CHAT_STYLE_KEY, JSON.stringify(chatStyle.value));
    applyChatStyleNow();
    void persistSettings();
    void api.broadcastChatStyle(JSON.stringify(chatStyle.value)).catch(() => {
      /* 无连接节点时静默：下次变更或对端上线后不重复（样式以本地为准，对端旧值不影响） */
    });
  }

  /** 对端广播样式到达：更新表（后端已持久化，前端仅刷新内存）。 */
  function applyPeerStyle(deviceId: string, styleJson: string) {
    peerStyles.value = { ...peerStyles.value, [deviceId]: styleJson };
  }

  /**
   * 把一份「设置快照」应用到本窗口（主题 / 外观 / 语言 / 通知 / 中继 / 气泡样式 / 网卡）。
   *
   * 抽出来是为了让「启动时应用」与「另一个窗口改了设置后重新应用」走**同一段代码** ——
   * 两处各写一份必然漂移（真实缺陷：在设置窗口改语言/主题，主窗口一点不变）。
   */
  /**
   * 应用一份设置快照。
   *
   * `partial = true` 表示这是 `settings-changed` 带来的**补丁**：只含变了的键，
   * 因此**缺的键一律不能动**（不能拿 undefined 去覆盖本地值）。默认 `false` = 完整快照，
   * 与历史行为逐字一致。
   */
  function applySettingsSnapshot(s: AppSettings, opts: { partial?: boolean } = {}) {
    const has = (k: keyof AppSettings) => !opts.partial || k in s;
    // 防御：快照可能为 null/undefined（IPC 边界、窗口正在销毁、旧 store 实例被调用）。
    // 真实缺陷（用户 2026-09-12 Mac 4.1.5 实测）：设置窗口日志里出现
    // `[前端 rejection] null is not an object (evaluating 'g.themeColor')` ——
    // 就是这里读属性时快照为 null；而**一次渲染期异常会让那一页再也 patch 不动**，
    // 表现出来正是"点设置顿顿的、过一会儿才突然弹出来"。
    if (!s) return;
      if (s.themeColor) themeColor.value = s.themeColor;
      if (s.fontFamily != null) fontFamily.value = s.fontFamily;
      // 外观：优先用「用户意图」(appearanceMode)；旧记录只有布尔 darkMode → 视为一次显式选择。
      if (has("appearanceMode") && isAppearanceMode(s.appearanceMode)) {
        appearance.value = s.appearanceMode;
        storageSet(APPEARANCE_STORAGE_KEY, s.appearanceMode);
      } else if (has("darkMode") && s.darkMode != null) {
        appearance.value = s.darkMode ? "dark" : "light";
        storageSet(APPEARANCE_STORAGE_KEY, appearance.value);
      }
      // 通知偏好（null = 未设置，按默认 true 处理）
      if (s.notifyEnabled != null) notifyEnabled.value = s.notifyEnabled;
      if (s.notifyShowContent != null) notifyShowContent.value = s.notifyShowContent;
      if (s.todoReminderEnabled != null) todoReminderEnabled.value = s.todoReminderEnabled;
      if (s.remindSound != null) remindSound.value = s.remindSound;
      if (s.remindVibrate != null) remindVibrate.value = s.remindVibrate;
      if (has("groupDnd")) {
        try {
          const value = JSON.parse(s.groupDnd ?? "{}") as unknown;
          groupDnd.value = value && typeof value === "object" && !Array.isArray(value)
            ? Object.fromEntries(Object.entries(value).filter(([, enabled]) => typeof enabled === "boolean")) as Record<string, boolean>
            : {};
        } catch {
          groupDnd.value = {};
        }
      }
      // 语言（null/脏值 = 默认跟随系统）
      if (has("language") && isLanguagePreference(s.language)) applyPreference(s.language);
      // 中继授权（脏值一律回落默认 all —— 与后端 RelayConfig::parse 同口径）
      if (s.relayPolicy === "off" || s.relayPolicy === "friends" || s.relayPolicy === "allowlist" || s.relayPolicy === "all") {
        relayPolicy.value = s.relayPolicy;
      }
      if (s.relayAllowlist) {
        try {
          const list = JSON.parse(s.relayAllowlist) as unknown;
          if (Array.isArray(list)) relayAllowlist.value = list.filter((x): x is string => typeof x === "string");
        } catch {
          relayAllowlist.value = [];
        }
      }
      // ⚠️ 只有"这份快照确实带了 language"时才回推原生菜单栏。
      // 以前无条件调用 ⇒ 每次收到设置事件都会走 `set_ui_language()`，而那条命令当时也会
      // 再发一次 `settings-changed` ⇒ 两个窗口互相触发，形成高频 IPC 环（事件乒乓）。
      if (has("language")) {
        language.value = currentPreference();
        pushUiLanguage();
      }
      // `bindIp` 必须判"键在不在"：局部补丁里没有它时，把 preferredIp 写成 undefined
      // 会让"选中的网卡"当场消失。
      if (has("bindIp")) preferredIp.value = s.bindIp;
      if (has("chatStyle") && s.chatStyle) {
        loadedChatStyleRaw = parsePeerStyle(s.chatStyle);
        chatStyle.value = clampChatStyle(loadedChatStyleRaw, isMobile.value);
      }
      if (s.peerStyles) {
        try {
          peerStyles.value = JSON.parse(s.peerStyles) as Record<string, string>;
        } catch {
          peerStyles.value = {};
        }
      }
      // 副作用（改 CSS 变量 / 类名）只在相关键真的变了时跑：补丁路径下这是常态，
      // 每次设置事件都全量重刷一遍样式纯属浪费。
      if (!opts.partial || has("themeColor") || has("fontFamily") || has("darkMode") || has("appearanceMode")) {
        // `applyDarkNow()` 内部已经先翻 `.dark` 类再 `applyThemeNow()`；
        // 再单独调一次只会把同一道求解算两遍（~2.9ms × 2）。
        applyDarkNow();
      }
      if (!opts.partial || has("chatStyle") || has("peerStyles")) applyChatStyleNow();
  }

  /** 「另一个窗口改了设置」→ 完整重拉一次（只用于"恢复默认"这类**全量**变更）。 */
  async function resyncFromBackend() {
    const [st, dev, share] = await Promise.allSettled([
      api.getSettings(),
      api.getDeviceInfo(),
      api.getShareDir(),
    ]);
    if (st.status === "fulfilled") applySettingsSnapshot(st.value);
    if (dev.status === "fulfilled") device.value = dev.value;
    if (share.status === "fulfilled") shareDir.value = share.value;
  }

  /**
   * 应用「另一个窗口改了设置」的补丁。
   *
   * 设计要点（对应 `SettingsPatch`）：
   * · **默认零 IPC**：`patch.settings` 里已经带了所有能直接应用的键值，
   *   以前每次事件都要 `get_settings + get_device_info + get_share_dir` 三连拉，现在不再需要；
   * · **只有"不在 Settings 形状里"的键**才做定向重拉（资料 / 目录，出现频率极低）；
   * · `changed` 含 `"*"` 表示"恢复默认"（值被整体删掉了，逐键送 patch 容易漏）⇒ 完整重拉一次。
   */
  async function applySettingsPatch(patch: SettingsChanged | null | undefined) {
    if (!patch || !Array.isArray(patch.changed) || patch.changed.length === 0) return;
    if (patch.changed.includes("*")) {
      await resyncFromBackend();
      return;
    }
    if (patch.settings) applySettingsSnapshot(patch.settings as AppSettings, { partial: true });
    if (patch.changed.includes("nickname") || patch.changed.includes("avatar")) {
      try {
        device.value = await api.getDeviceInfo();
      } catch {
        /* 定向重拉失败不致命：下次任何一次刷新都会纠正 */
      }
    }
    if (patch.changed.includes("shareDir")) {
      try {
        shareDir.value = await api.getShareDir();
      } catch {
        /* 同上 */
      }
    }
  }

  async function init() {
    // 重复初始化守卫：先拆掉上一轮注册的一切（IPC 监听 / DOM 监听 / 定时器）再注册本轮。
    // 原先只在开头解绑了 settings-changed 一条，其余四条**只增不减**。
    appInitScope?.dispose();
    const scope = createInitScope();
    appInitScope = scope;
    // 上一轮报告：**不 await**。启动路径不能为一次日志读取等待；需要它的只有
    // 蓝牙自动开启（2 s 后）与崩溃横幅（首屏之后）。失败按 fail-closed 处理蓝牙。
    previousExit.value = null;
    previousReportPromise = api
      .getPreviousExit()
      .then((r) => {
        previousExit.value = r;
        return r;
      })
      .catch((e) => {
        console.error("[app] 上一轮崩溃报告读取失败（本次蓝牙按 fail-closed 处理）", e);
        return null;
      });
    // 平台标记：供 CSS 按平台差异化（如 macOS 恢复系统 overlay 滚动条）
    if (typeof document !== "undefined") {
      document.documentElement.classList.toggle("platform-mac", isMac);
    }
    const mq = window.matchMedia(NARROW_LAYOUT_QUERY);
    /**
     * 布局是否走移动端 —— 判据见 `platform.ts::resolveMobileLayout`（**平台优先，宽度兜底**）。
     *
     * ⚠️ 为什么不能"init 里读一次 matchMedia"就完事：真实事故（用户 2026-09-21，Android 首次启动）
     * 里，启动时的系统权限弹框盖在 WebView 的**首次布局**上，那一次读到了兜底视口宽度（980px 档）
     * ⇒ 手机上判成"桌面" ⇒ 首页渲染成三栏布局，而且**一直错下去**（"变窄"那次过渡早于监听注册）。
     * 所以：① 平台优先（安卓/iOS 恒为移动布局，它们是竖屏锁定的）；② 再把 change / resize
     * （首次布局落定、转屏、拖窗口都会触发）与首帧后的一次重判挂上兜底。
     *
     * ⚠️ 为什么这条不用 VueUse 的 `useMediaQuery`（2026-10-19 读了 14.4.0 的实现再判）：它只把
     * `change` 事件接成一个布尔 `ComputedRef`，**没有 resize 兜底、也没有首帧后重判** —— 而那两条
     * 正是上面那个事故要求的；它内部用 `useEventListener`，只在**有活动 effectScope** 时才自动摘，
     * 而 `init()` 是 store setup 之外再跑的函数（可以重复调用，靠 `appInitScope` 手工配对），
     * 接进去等于每重跑一次 init 就多一份永不摘的监听。 ⇒ **保留自研**。
     */
    const applyIsMobile = () => {
      isMobile.value = resolveMobileLayout({ android: isAndroid, ios: isIOS, narrow: mq.matches });
      // 同一个结论再写一份到 `<html>`：CSS 侧的布局级断点要用它挡掉
      // 「WebView 首帧读到兜底视口宽度」那一档 —— 否则 JS 说移动、CSS 说桌面，
      // 手机上会同时出现「桌面导航栏回来了」和「抽屉按 980px 铺满」。
      document.documentElement.classList.toggle("is-mobile", isMobile.value);
      let dirty = false;
      // 旧字号口径迁移（v1）只跑一次；设置快照到达前先不动，免得被随后到达的旧值覆盖。
      if (settingsLoaded && runChatStyleFontMigration(loadedChatStyleRaw ?? bootLocalRawChatStyle)) {
        dirty = true;
      }
      // 判据落定/变化时都夹到移动端下限（旧版本存过 12/13px 的用户）。
      const clamped = clampChatStyle(chatStyle.value, isMobile.value);
      if (clamped !== chatStyle.value) {
        chatStyle.value = clamped;
        dirty = true;
      }
      if (dirty) {
        storageSet(CHAT_STYLE_KEY, JSON.stringify(chatStyle.value));
        if (settingsLoaded) void persistSettings();
      }
      // 无论 store 是否变化，都把当前值写回内联变量：设置面板读的是 store，
      // 气泡/输入框读的是 `--gosslan-msg-size`，两者必须始终同源
      // （此前只夹了 store、漏写变量，窄窗口来回切后会停在 12/13px）。
      applyChatStyleNow();
    };
    applyIsMobile();
    mq.addEventListener("change", applyIsMobile);
    window.addEventListener("resize", applyIsMobile);
    scope.onDispose(() => {
      mq.removeEventListener("change", applyIsMobile);
      window.removeEventListener("resize", applyIsMobile);
    });
    requestAnimationFrame(applyIsMobile);
    /*
     * 窗口卸载/隐藏前把待写入的偏好落库（去抖窗口内退出也不丢最后一次改动）。
     * 这两条原来写在 **store setup** 里且用匿名函数 ⇒ 永远摘不掉：`init()` 重跑、
     * HMR 换 store 都会往上叠一份，而每一份的闭包绑的是各自那一份 `persistSoon`
     * （旧那份的 debounce 计时器已经没人管了）。挪进本轮 scope，和上面那两条 DOM 监听同一个口径。
     */
    const flushOnHide = () => {
      if (document.visibilityState === "hidden") persistSoon.flush();
    };
    const flushOnUnload = () => persistSoon.flush();
    window.addEventListener("beforeunload", flushOnUnload);
    document.addEventListener("visibilitychange", flushOnHide);
    scope.onDispose(() => {
      window.removeEventListener("beforeunload", flushOnUnload);
      document.removeEventListener("visibilitychange", flushOnHide);
    });
    // 从后端恢复持久化偏好（外观 / 网卡 / 聊天样式），优先于 localStorage
    const s = await api.getSettings();
    applySettingsSnapshot(s);
    settingsLoaded = true;
    // 字号口径迁移必须在**权威快照到达之后**跑：桌面启动不标记，等真正进入
    // 移动布局时再迁；移动端迁移一次后立即落库，后续启动靠版本标记跳过。
    if (runChatStyleFontMigration(loadedChatStyleRaw ?? bootLocalRawChatStyle)) {
      storageSet(CHAT_STYLE_KEY, JSON.stringify(chatStyle.value));
      void persistSettings();
    }
    // 把**解析后**的语言推给后端。为什么不能只靠上面那个 `if (has("language"))`：
    // 从未改过语言的用户（默认跟随系统）库里根本没有 `language` 这个键，那条分支不会走，
    // 于是后端永远不知道界面是中文 —— 而 Rust 侧自己生成的文案（群成员变更 / 文件下载 /
    // 托盘提示 / 窗口标题）都按它选语言，Windows 上的环境变量兜底恒为英文。
    // 用户 2026-09-16 实测：「加群的提示怎么是英文？」
    pushUiLanguage();

    // 「另一个窗口改了设置」→ 重新拉取并应用（独立设置窗口 ↔ 主窗口必须同步外观/语言/资料）
    scope.onDispose(
      await api.onSettingsChanged((patch) => {
        void applySettingsPatch(patch);
      }),
    );

    // 「运行状态变了」（任何一处开了/关了通道）⇒ 重拉通道状态与在线状态。
    // 这一步是"外面开了、里面还是关的"的正解：两处 UI 都只读后端这一份真相。
    scope.onDispose(
      await api.onRuntimeChanged((snap) => {
        applyRuntimeSnapshot(snap);
      }),
    );

    // 注册系统外观监听（跟随系统模式下，用户在系统设置里切换要即时生效，不必重启）
    scope.onDispose(watchSystemAppearance());
    scope.onDispose(watchKeyboard());

    await refreshEnvironment();
    // Android 首次启动申请「附近的设备」等运行时权限（系统弹框）。
    // ⚠️ 延迟到首帧之后且不 await：用户红线是"不能有任何阻断渲染的操作" ——
    // 权限弹框该在界面已经画出来之后再出现。
    // 首帧之后自动确保蓝牙通道开启（用户规则：有蓝牙就默认开，不要手动开关）。
    // 放在 2s 之后：此刻界面已经画出来，且**不再位于启动关键路径**上；
    // 失败只记日志/保持关闭（`ensureBluetoothOn` 自身幂等、绝不抛）。
    const bluetoothTimer = window.setTimeout(() => void ensureBluetoothOn(), 2000);
    scope.onDispose(() => clearTimeout(bluetoothTimer));

    // ⚠️ 移动端**启动路径不申请任何权限、不碰任何平台专有代码**。
    //    原因：安卓 release 包"打开就闪退"极可能发生在这类调用里（JNI/Kotlin 路径），
    //    而 Tauri 的安卓入口强制 panic=abort ⇒ 一旦 panic 就是整进程消失。
    //    权限申请改为**按需**：打开「添加好友」或网络设置时才申请（见 ensureBluetoothOn）。


    // 自动启动在后台异步执行：init 读取时可能尚未完成，导致 online=false
    // 而实际网络已经在运行。延迟刷新一次以修正 UI 状态。
    const runtimeTimer = setTimeout(() => void refreshRuntime(), 500);
    scope.onDispose(() => clearTimeout(runtimeTimer));
  }

  /** 恢复默认：只重置非身份偏好，昵称/头像与设备身份明确保留。 */
  async function resetDefaults() {
    await api.resetSettings();
    themeColor.value = "#2f6bff";
    fontFamily.value = "";
    appearance.value = "system";
    notifyEnabled.value = true;
    notifyShowContent.value = true;
    todoReminderEnabled.value = true;
    remindSound.value = true;
    remindVibrate.value = true;
    applyPreference("system");
    language.value = "system";
    pushUiLanguage();
    // 中继授权也回到默认（后端 reset_settings 已清掉这两个键）
    relayPolicy.value = "all";
    relayAllowlist.value = [];
    preferredIp.value = null;
    boundIp.value = null;
    chatStyle.value = defaultChatStyle(isMobile.value);
    peerStyles.value = {};
    groupDnd.value = {};
    storageRemove(THEME_KEY);
    storageRemove(FONT_KEY);
    storageRemove(APPEARANCE_STORAGE_KEY);
    storageRemove(LEGACY_DARK_STORAGE_KEY);
    storageRemove(CHAT_STYLE_KEY);
    // P4：责任模型恢复默认开并清本地开关；提醒 lastFired 清掉以便按当天重新提醒。
    // 升级说明/群任务帮助的 seen 键故意不清（恢复默认不应重新打扰用户弹窗）。
    taskRedesignEnabled.value = true;
    storageRemove(TASK_REDESIGN_KEY);
    storageRemove("gosslan.todoReminders.v1");
    // 个人「待提测」本机标记：恢复默认/账号从本机移除时清除对应标记。
    clearAllPendingShipStorage();
    // 界面缩放也是"外观"的一部分：恢复默认时回 100%（存储清理 + 立刻应用）。
    void import("@/utils/uiScaleRuntime").then((m) => m.resetUiScale());
    applyThemeNow();
    applyDarkNow();
    applyChatStyleNow();
    void persistSettings();
  }

  async function updateProfile(nickname: string, avatar: string | null) {
    device.value = await api.updateProfile(nickname, avatar);
  }

  /**
   * 起局域网监听（指定绑定地址；网卡选择那条路径用）。
   *
   * **乐观更新**（同 `setChannelEnabled` 的规则）：先把在线状态 / 绑定 IP / 局域网通道
   * 切到"已开"，再去真正绑定端口；失败回退并抛出（调用方 toast）。
   * 绑定端口本身是毫秒级的，但这里**没有理由**让 UI 等一次 IPC ——
   * 而且这条路径也要把 `channels[lan]` 一起改掉，否则设置页的开关会滞后（两处不同步的老毛病）。
   */
  async function startNetwork(bindIp: string) {
    const prev = {
      online: online.value,
      boundIp: boundIp.value,
      preferredIp: preferredIp.value,
      channels: channels.value,
      runtime: runtime.value,
      present: present.value,
    };
    online.value = true;
    boundIp.value = bindIp;
    channels.value = prev.channels.map((c) => (c.channel === "lan" ? { ...c, enabled: true } : c));
    markChannelPending("lan", true);
    try {
      // 命令的返回值就是新快照：后端 `notify_runtime_changed` 刻意**不回发给发起窗口**
      // （它在返回值里已经拿到了），丢弃它 ⇒ 本窗口的 `present`/`runtime` 停更，
      // 用户看到的就是"局域网开关都关了，头像还是在线"（审计阶段 4 · 4.2）。
      applyRuntimeSnapshot(await api.startNetwork(bindIp));
      preferredIp.value = bindIp;
      void persistSettings();
    } catch (e) {
      online.value = prev.online;
      boundIp.value = prev.boundIp;
      preferredIp.value = prev.preferredIp;
      channels.value = prev.channels;
      runtime.value = prev.runtime;
      present.value = prev.present;
      throw e;
    } finally {
      markChannelPending("lan", false);
    }
  }

  /** 停局域网监听。乐观更新同上：先切成"已关"，再真正停；失败回退并抛出。 */
  async function stopNetwork() {
    const prev = {
      online: online.value,
      boundIp: boundIp.value,
      channels: channels.value,
      runtime: runtime.value,
      present: present.value,
    };
    online.value = false;
    boundIp.value = null;
    channels.value = prev.channels.map((c) => (c.channel === "lan" ? { ...c, enabled: false } : c));
    markChannelPending("lan", true);
    try {
      applyRuntimeSnapshot(await api.stopNetwork());
      void persistSettings();
    } catch (e) {
      online.value = prev.online;
      boundIp.value = prev.boundIp;
      channels.value = prev.channels;
      runtime.value = prev.runtime;
      present.value = prev.present;
      throw e;
    } finally {
      markChannelPending("lan", false);
    }
  }

  /**
   * 设置共享目录。
   * 乐观更新（用户 2026-09-12 要求「异步操作尽量乐观更新」）：本地先生效（设置页立即显示
   * 新目录），再落库；失败回滚并抛出，由调用方 toast。目录来自系统选择器，用户已确认动作，
   * 等一次 IPC 才回显没有意义。
   */
  async function setShareDir(path: string) {
    const prev = shareDir.value;
    shareDir.value = path;
    try {
      await api.setShareDir(path);
    } catch (e) {
      shareDir.value = prev;
      throw e;
    }
  }

  /**
   * 刷新**会变的环境数据**：设备信息 / 网卡与 IP / 共享目录 / 在线状态。
   *
   * 为什么单独抽出来：独立「设置」窗口现在是**常驻**的（关闭只是隐藏，见
   * `commands.rs` 的 `AUX_WINDOWS_RESIDENT`），窗口不会重新加载 ⇒ 用户切了 Wi-Fi、
   * 换了共享目录之后再打开设置，看到的会是**上次的快照**。所以设置窗口在重新获得焦点时
   * 调一次这里（偏好类数据不在此列 —— 那是 `settings-changed` 事件负责同步的）。
   *
   * 四项互不依赖 ⇒ **并行**拉取（原先串行 await，启动要多等 3 个 IPC 往返；
   * 用户 2026-09-12 要求「不要有任何阻断渲染的操作」）。
   * 用 `allSettled` 而不是 `all`：任一项失败（例如网卡枚举在权限受限时抛错）
   * 不该把设备信息 / 共享目录一起弄丢 —— 逐项取成功值、失败保持默认。
   */
  async function refreshEnvironment() {
    const [dev, ifaces, share, snap] = await Promise.allSettled([
      api.getDeviceInfo(),
      api.listInterfaces(),
      api.getShareDir(),
      api.getRuntimeSnapshot(),
    ]);
    if (dev.status === "fulfilled") device.value = dev.value;
    if (ifaces.status === "fulfilled") interfaces.value = ifaces.value;
    if (share.status === "fulfilled") shareDir.value = share.value;
    if (snap.status === "fulfilled") applyRuntimeSnapshot(snap.value);
  }

  async function refreshInterfaces() {
    interfaces.value = await api.listInterfaces();
  }

  return {
    channels,
    runtime,
    previousExit,
    bleAutostartHeld,
    waitPreviousExit,
    refreshRuntime,
    ensureBluetoothOn,
    setChannelEnabled,
    /** 通道开关是否正在等后端确认（乐观更新期间给开关加 loading 态用）。 */
    isChannelPending,
    channelPending,
    device,
    interfaces,
    online,
    present,
    boundIp,
    preferredIp,
    shareDir,
    dark,
    systemDark,
    /** 外观模式（用户意图）：system | light | dark */
    appearance,
    setAppearance,
    notifyEnabled,
    notifyShowContent,
    todoReminderEnabled,
    taskRedesignEnabled,
    remindSound,
    remindVibrate,
    setNotifyEnabled,
    setNotifyShowContent,
    setTodoReminderEnabled,
    setTaskRedesignEnabled,
    setRemindSound,
    setRemindVibrate,
    groupDnd,
    setGroupDnd,
    ensureNotifyPermission,
    language,
    setLanguage,
    relayPolicy,
    relayAllowlist,
    setRelayPolicy,
    toggleRelayAllowlist,
    themeColor,
    fontFamily,
    chatStyle,
    boardDropActive,
    setBoardDropActive,
    peerStyles,
    isMobile,
    mobileView,
    setMobileView,
    chatPageActive,
    setChatPageActive,
    mobileChatObscured,
    setMobileChatObscured,
    multiSelectActive,
    setMultiSelectActive,
    taskCenterOpen,
    openTaskCenter,
    closeTaskCenter,
    myTasksOpen,
    openMyTasks,
    closeMyTasks,
    chatVisible,
    keyboardOpen,
    keyboardInset,
    init,
    toggleDark,
    updateProfile,
    startNetwork,
    stopNetwork,
    setShareDir,
    refreshInterfaces,
    refreshEnvironment,
    setThemeColor,
    setFontFamily,
    setChatStyle,
    applyPeerStyle,
    resetDefaults,
    resyncFromBackend,
    toast,
    toastError,
    toastAction,
  };
});

// Vite HMR：**改了 store 必须让新 store 生效**。
//
// 踩坑（用户实测"点设置卡、过一会儿弹出好几个设置、主题延迟切换"）：Pinia 的 store 是
// 缓存过的单例，**不接 HMR 就一直是旧实例** —— 我这一轮给 store 新增了 `channels` /
// `channels`/`setChannelEnabled`，而用户长时间运行的 dev 会话里还是旧 store ⇒ 设置页里
// `app.setChannelEnabled is not a function`、`channels.value.find` 抛错 ⇒ **整页渲染卡死**
// （一个分区渲染抛错，Vue 之后再也 patch 不动这个页面）。加上这一行之后，
// 以后改 store 都不必重启 dev。
if (import.meta.hot) import.meta.hot.accept(acceptHMRUpdate(useAppStore, import.meta.hot));
