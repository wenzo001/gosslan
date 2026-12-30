<script setup lang="ts">
/**
 * 独立「设置」窗口的内容（桌面端 label="settings"，由 Rust `open_settings_window` 创建）。
 *
 * 布局照用户给的参考图：**左侧窄导航 + 右侧内容**（微信 4.0 设置窗口）——
 * 用户 2026-09-12 反馈：「PC 端的设置页面可以按照这种布局，弹一个单独的窗口」。
 *
 * 与 `SettingsPanel` 的关系：两者复用**同一批分区组件**（ProfileSection … ResetSection），
 * 只有外壳不同（这里是窗口内的左右两栏，那里是移动端整页/卡片弹窗）。
 * 这样「设置长什么样」只有一份实现，不会三处漂移。
 */
import { computed, onMounted, onUnmounted, ref, watch } from "vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import { useRoute, useRouter } from "vue-router";
import { pushRoute, replaceRoute } from "@/router/navigation";
import { useEventListener } from "@vueuse/core";
import {
  DESKTOP_LEGACY_LANDING,
  DESKTOP_NAV,
  DESKTOP_ROUTE_TITLE_BY_KEY,
  resolveDesktopRouteKey,
  type RouteSectionKey,
} from "@/utils/settingsManifest";
import AuxWindowShell from "@/components/window/AuxWindowShell.vue";
import DevDiagPanel from "@/components/DevDiagPanel.vue";
import { SETTINGS_ICONS } from "@/utils/settingsIcons";
import ProfileSection from "@/components/settings/ProfileSection.vue";
import AppearanceSection from "@/components/settings/AppearanceSection.vue";
import ChatStyleSection from "@/components/settings/ChatStyleSection.vue";
import GeneralSection from "@/components/settings/GeneralSection.vue";
import NotificationSection from "@/components/settings/NotificationSection.vue";
import FilesSection from "@/components/settings/FilesSection.vue";
import NetworkSection from "@/components/settings/NetworkSection.vue";
import StorageSection from "@/components/settings/StorageSection.vue";
import SecuritySection from "@/components/settings/SecuritySection.vue";
import IntegrationsSection from "@/components/settings/IntegrationsSection.vue";
import AboutSection from "@/components/settings/AboutSection.vue";
import ResetSection from "@/components/settings/ResetSection.vue";
import Icon from "@/components/ui/Icon.vue";
import type { IconName } from "@/components/ui/iconRegistry";
import { t } from "@/i18n";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import { api } from "@/api";
import { updater } from "@/updater/instance";
import { storageGet, storageRemove, storageSet } from "@/utils/safeStorage";
import { version } from "../../package.json";

type SectionKey = RouteSectionKey;

const route = useRoute();
const router = useRouter();
const app = useAppStore();
const chat = useChatStore();

/**
 * 后端每次状态跃迁都把「实际来源 / 自动切源短码」同步进本窗口的 UI 服务。
 * `restore` 只在 idle 时改相位，来源两格不受相位门控（见 `updater/service.ts`）——
 * 否则 GitHub 连不上自动落到 Gitee 之后，设置页的来源标签还写着 GitHub。
 */
watch(
  () => chat.updaterStatus,
  (st) => {
    if (st) updater.restore(st);
  },
);

/**
 * 当前分区 = 路由参数（可深链、可返回），不再是组件内 ref。
 * 解析器把移动端专属键（`notification` / `chatStyle`）映射到桌面内容所在的路由键，
 * 未知键统一回落到默认分区 —— 任何深链都能落到真实内容，不会停在空页。
 */
const sectionResolution = computed(() =>
  resolveDesktopRouteKey(String(route.params.key ?? "profile")),
);
/** 旧路由键（files / storage / security）落到导航里真实存在的那一页。 */
const section = computed<SectionKey>(
  () => DESKTOP_LEGACY_LANDING[sectionResolution.value.key] ?? sectionResolution.value.key,
);

watch(
  () => [
    route.params.key,
    sectionResolution.value.key,
    sectionResolution.value.aliased,
    sectionResolution.value.fallback,
  ] as const,
  () => {
    const res = sectionResolution.value;
    const canonical = DESKTOP_LEGACY_LANDING[res.key];
    if (!res.aliased && !res.fallback && !canonical) return;
    if (res.aliased || res.fallback) {
      app.toast(
        t("settings.toast.sectionFallback", {
          section: t(DESKTOP_ROUTE_TITLE_BY_KEY[res.key]),
        }),
        "info",
      );
    }
    void replaceRoute(router, { name: "settings-section", params: { key: canonical ?? res.key } });
  },
  { immediate: true },
);

function openSection(key: SectionKey) {
  void pushRoute(router, { name: "settings-section", params: { key } });
}

/** 只有"上一跳仍在设置分区里"才显示/响应返回；从主窗口刚打开时 back 指向别处。 */
const canGoBack = ref(false);
function syncBackState() {
  const back = (window.history.state as { back?: string | null } | null)?.back ?? "";
  canGoBack.value =
    typeof back === "string" &&
    (back.includes("#/settings/") || back.includes("/settings/"));
}
function goBackSection() {
  if (canGoBack.value) router.back();
  else void replaceRoute(router, { name: "settings-section", params: { key: "profile" } });
}
const removeAfterEach = router.afterEach(syncBackState);
onUnmounted(removeAfterEach);
syncBackState();

/** 各分区按需加载：恢复默认等改动后 bump 令牌触发重载（与 SettingsPanel 同一套语义）。 */
const reloadToken = ref(0);
const devDiagOpen = ref(false);

/** 导航项：图标 + 文案。`icon` 用组件引用，避免在模板里写一长串 v-if。 */
/**
 * 导航项按 **iOS 设置的概念**排序（2026-09-12 用户反馈「分类不合理」后重排）：
 * 个人资料 → 通用 → 通知 → 外观 → 网络与连接 → 文件与共享 → 存储 → 第三方接入 → 关于 → 重置。
 *
 * ⚠️ 教训：导航项的**标签必须与它打开的分区内容一致**。此前 `general` 这一项
 * 写着「通知」，点开却是「语言 + 通知 + 共享目录」—— 用户看到"通知里第一项是语言、
 * 第三项是共享目录"，这就是分类错误。现在每一项只放它字面意思里的东西：
 *   · 通用（iOS「通用」）＝ 语言与地区；
 *   · 通知（iOS「通知」）＝ 允许通知 + 显示预览（消息正文）；
 *   · 文件与共享 ＝ 接收文件目录 + 共享目录（都是"文件放哪儿/给谁看"）；
 *   · 外观 ＝ 显示模式 + 主题色 + 字体（**不含通知**：通知是上面独立的一项。
 *     用户 2026-09-21：「桌面版的外观和通知里只有外观啊，为啥叫外观和通知」——
 *     根因是这一项复用了**移动端分组**的标签 `settings.group.appearance`（那个分组里
 *     真的装着「外观 / 聊天气泡 / 通知」三条，所以名字是对的），桌面端该用条目名「外观」）。
 *
 * ⚠️ 「关于」与「重置」必须**分成两项**（用户 2026-09-21：「桌面版的关于和重置里没有重置」）：
 *   此前这一项叫「关于与重置」，点开却只有 `AboutSection`（iOS 把「还原」放「通用」里的做法
 *   被搬到了这里）—— 标签说"与重置"、内容里没有重置，正是上面那条教训的翻版。
 *   现在标签也用**条目名**（`settings.item.about` / `settings.group.reset`，与移动端列表同一批键），
 *   与各自分区内的第一组标题一一对应（`settingsStructure` 守卫钉住）。
 *
 * 2026-11-17：第三方接入（已授权应用 / 外部分享 / RP 密钥备份）从「关于」拆出独立 tab。
 *
 * 2026-11-07 用户「3 可以」：桌面左栏 = **10 个分区，与移动端同名同序**
 * （个人资料 / 通用 / 外观 / 聊天气泡 / 通知 / 网络 / 文件与存储 / 第三方接入 / 关于 / 重置）。
 * 原「4 容器」归并层退役：每个导航项就是它自己那一页；桌面独有的「文件」与「安全」
 * 仍留在各自归属的页里（文件 → 文件与存储；安全 → 关于），不另立导航项。
 */
const navItems = computed<{ key: SectionKey; label: string; icon: IconName }[]>(() =>
  DESKTOP_NAV.map((item) => ({
    key: item.key,
    label: t(item.labelKey),
    icon: SETTINGS_ICONS[item.iconKey],
  })),
);

/**
 * 侧栏分组：10 项归到 3 个组标题下（左栏的视觉分段）。
 * 分组只影响视觉，不改变任何一页的归属；标题与移动端分组共用同一批文案键。
 */
const NAV_GROUPS: { labelKey: string; keys: RouteSectionKey[] }[] = [
  {
    labelKey: "settings.group.preferences",
    keys: ["profile", "general", "appearance", "chatStyle", "notifications"],
  },
  { labelKey: "settings.group.networkData", keys: ["network", "storageFiles", "reset"] },
  { labelKey: "settings.group.extensionsAbout", keys: ["integrations", "about"] },
];

/** 窗口标题跟随当前分区（Apple HIG settings › Desktop：窗口标题反映当前可见 pane）。 */
const windowTitle = computed(
  () => `${t("settings.title")} — ${t(DESKTOP_ROUTE_TITLE_BY_KEY[section.value])}`,
);
const navByKey = computed(() => new Map(navItems.value.map((item) => [item.key, item])));
const navGroups = computed(() =>
  NAV_GROUPS.map((group) => ({
    labelKey: group.labelKey,
    items: group.keys.map((key) => navByKey.value.get(key)!).filter(Boolean),
  })),
);

/** 内容头一句话说明（画板每个分区标题下有一行描述）。 */
const SECTION_DESC: Record<RouteSectionKey, string> = {
  profile: "settings.window.desc.profile",
  general: "settings.window.desc.general",
  notifications: "settings.window.desc.notification",
  appearance: "settings.window.desc.appearance",
  chatStyle: "settings.window.desc.chatStyle",
  network: "settings.window.desc.network",
  files: "settings.window.desc.storageFiles",
  storage: "settings.window.desc.storageFiles",
  storageFiles: "settings.window.desc.storageFiles",
  security: "settings.window.desc.about",
  integrations: "settings.window.desc.integrations",
  about: "settings.window.desc.about",
  reset: "settings.window.desc.reset",
};

/**
 * 侧边栏升级按钮的一次性导航键：主窗口写入，本窗口 mount/focus 时消费。
 * 只传一个导航意图。⚠️「不跨 WebView 共享 updater 状态」这句在 B5 之后**不再成立**：
 * 导航仍然只传意图，但更新**状态**现在由后端统一持有（`updater_status` / `updater-status`），
 * 两个窗口看到的是同一份事实。
 */
const SETTINGS_SECTION_KEY = "gosslan:settings-section";
/** 上一次停留的分区（重开设置窗口时恢复，Apple HIG settings › Desktop）。 */
const LAST_SECTION_KEY = "gosslan:settings-last-section";

function consumePendingSection(): boolean {
  const key = storageGet(SETTINGS_SECTION_KEY);
  if (!key) return false;
  storageRemove(SETTINGS_SECTION_KEY);
  // 跨端/遗留键也要接住：解析器给出真实落点，未知键回落默认分区并提示，绝不静默丢弃。
  const res = resolveDesktopRouteKey(key);
  if (res.aliased || res.fallback) {
    app.toast(
      t("settings.toast.sectionFallback", {
        section: t(DESKTOP_ROUTE_TITLE_BY_KEY[res.key]),
      }),
      "info",
    );
  }
  void pushRoute(router, { name: "settings-section", params: { key: res.key } });
  // 显式跳转意图也是「最近停留的分区」；目标与当前相同时 watch 不会触发，这里直接落盘。
  storageSet(LAST_SECTION_KEY, DESKTOP_LEGACY_LANDING[res.key] ?? res.key);
  if (res.key === "about" && updater.state.phase === "idle") void updater.check(true);
  return true;
}

/** 记得当前分区，供下次打开恢复。 */
watch(section, (key) => storageSet(LAST_SECTION_KEY, key));

/**
 * 恢复上次停留的分区（Apple HIG settings › Desktop）。
 *
 * 只在当前仍是默认入口（profile）时恢复：显式深链到其它分区（如侧栏更新入口直达
 * 「关于」且没有走 pending storage）优先，不能被旧记录覆盖。返回是否真的发起了跳转。
 */
function restoreLastSection(): boolean {
  if (section.value !== "profile") return false;
  const saved = storageGet(LAST_SECTION_KEY);
  if (!saved) return false;
  const res = resolveDesktopRouteKey(saved);
  if (res.fallback) return false;
  const target = DESKTOP_LEGACY_LANDING[res.key] ?? res.key;
  if (target === section.value) return false;
  void replaceRoute(router, { name: "settings-section", params: { key: target } });
  return true;
}

onMounted(() => {
  // B5：本窗口的 UI 服务与新开窗口是两份，而下载任务是**全局单例** ⇒
  // 先按后端那份补一次（相位/已下字节/总字节/目标版本），否则重开设置会看到"检查更新"，
  // 而后台其实还在下。`restore` 只在本窗口仍是 idle 时生效，不会盖掉本窗口更细的进度。
  void api
    .updaterStatus()
    .then((st) => updater.restore(st))
    .catch(() => {
      /* 移动端/命令不可用：保持 idle，界面照旧只有"检查更新" */
    });
  // 显式跳转意图（如侧栏更新入口直达「关于」）优先于「恢复上次分区」。
  const hadPending = consumePendingSection();
  const restoring = !hadPending && restoreLastSection();
  // 首次打开也把当前分区落盘（不为退出时没触发过 watch 而保留旧值）；
  // 正在跳转时让 watch(section) 在路由落地后写真实落点。
  if (!hadPending && !restoring) storageSet(LAST_SECTION_KEY, section.value);
  window.addEventListener("focus", consumePendingSection);
});
onUnmounted(() => window.removeEventListener("focus", consumePendingSection));

/**
 * Esc 关闭设置窗口（桌面惯例）。
 * 标题栏上有关闭键（自绘 chrome），但设置页是一个"看两眼就走"的页面，
 * Esc 是用户预期存在的最短路径。失败（非 Tauri 环境）时静默忽略。
 */
function onKeydown(e: KeyboardEvent) {
  // 分区历史返回：Alt+← / ⌘[ / Ctrl+[。与主窗口同一套返回语义。
  const mod = e.metaKey || e.ctrlKey;
  if ((e.altKey && e.key === "ArrowLeft") || (mod && e.key === "[")) {
    e.preventDefault();
    goBackSection();
    return;
  }
  if (e.key !== "Escape") return;
  // 有弹层（如清除数据二次确认）时先让弹层处理，避免一层 Esc 连窗口一起关掉。
  if (document.querySelector("[role='dialog']")) return;
  // 这一发 Esc 归设置窗口自己：标记已消费，boot.ts 的 Esc 协调器不再发第二次关闭。
  // 设置窗口是「关即销毁」的子窗：closeSettingsWindow 与标题栏的 window_close 最终都调
  // 本窗口的 close()（只关自己，不影响主窗）。
  e.preventDefault();
  void api.closeSettingsWindow().catch(() => {});
}
useEventListener(window, "keydown", onKeydown);
</script>

<template>
  <!-- 自绘标题栏 + 内容（`AuxWindowShell` 与群任务窗口共用，标题栏与主窗口同一套：
       `decorations:false` 之后顶部 caption 与内容同底色，不再有系统标题栏那条接缝）。 -->
  <AuxWindowShell :title="windowTitle">
  <div class="flex min-h-0 flex-1 overflow-hidden bg-[var(--gosslan-bg)]">
    <!-- 左：窄导航。
         间距刻意**左右对称**（`px-2` + 项内 `px-2.5`）：用户 2026-09-12 反馈
         「右边的箭头两边都不够对称」——参考图里那一列的对齐问题就出在
         左内边距与右侧留白/箭头位置不匹配。这里导航项为纯文字+图标（无展开箭头），
         一旦将来加展开子项，用同一个 `pr-2.5` 承接箭头即可保持对称。 -->
    <nav class="surface-chrome flex w-[var(--gosslan-settings-nav-w)] shrink-0 flex-col gap-3 border-r border-[var(--gosslan-divider)] px-2.5 py-[var(--gosslan-card-pad)]">
      <!-- 桌面 10 分区导航不需要可见返回；⌘[ / Alt+← 键盘返回仍保留。 -->
      <div v-for="group in navGroups" :key="group.labelKey">
        <p class="px-2.5 pb-1 text-micro text-[var(--gosslan-text-2)]">{{ t(group.labelKey) }}</p>
        <button
          v-for="item in group.items"
          :key="item.key"
          type="button"
          class="tap-safe flex h-8 w-full items-center gap-2 rounded-[var(--gosslan-radius-md)] px-2.5 text-left text-body transition"
          :aria-current="section === item.key ? 'true' : undefined"
          :class="section === item.key
            ? 'bg-[var(--gosslan-primary-light)] font-medium text-[var(--gosslan-accent-ink)]'
            : 'text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)]'"
          @click="openSection(item.key)"
        >
          <Icon :name="item.icon" class="h-4 w-4 shrink-0" />
          <span class="min-w-0 flex-1 truncate" :title="item.label">{{ item.label }}</span>
        </button>
      </div>
      <!-- 侧栏底部：仅版本号。Apple HIG 建议不在侧栏底部放关键操作/信息；
           原「已自动保存」对中继配置、备份导出等需显式保存/确认的页并不成立，已移除。 -->
      <div class="mt-auto border-t border-[var(--gosslan-divider)] px-2.5 pt-2.5 text-micro leading-relaxed text-[var(--gosslan-text-2)]">
        <div>Gosslan v{{ version }}</div>
      </div>
    </nav>

    <!-- 右：内容区（独立滚动，切换导航不改变窗口尺寸） -->
    <div class="flex min-w-0 flex-1 flex-col bg-[var(--gosslan-panel)]">
      <header class="shrink-0 px-[var(--gosslan-scroll-inset)] pb-1 pt-[var(--gosslan-section-gap)]">
        <h2 class="text-title font-semibold text-[var(--gosslan-text)]">
          {{ t(DESKTOP_ROUTE_TITLE_BY_KEY[section]) }}
        </h2>
        <p class="mt-0.5 text-caption text-[var(--gosslan-text-2)]">{{ t(SECTION_DESC[section]) }}</p>
      </header>
      <!-- 滚动条**常驻**（`overflow-y-scroll` 而不是 `auto`）：WKWebView 只在真的出现滚动条时
           才兑现 `scrollbar-gutter: stable both-edges` 的两侧预留，不滚的分区（「关于」）因此比
           标题/会滚的分区各多出 8px，肉眼就是"关于页边距变小"（2026-11-07 用户第三次报）。
           让滚动条常驻 ⇒ 两类分区走同一档几何；空轨道与有滚动条时同一底色，看不出差别。
           不要改成 `auto`，也不要在分区里补 padding（SC-01 / 运行时几何判据守着）。 -->
      <OverlayScroll class="gosslan-scroll min-h-0 flex-1 pb-2">
      <!-- 面板容器常驻（`relative` 给退场层定位）：切换分区时**不改 mode**（默认同时挂载），
           新面板立即在流里占住最终高度，旧面板绝对定位叠着淡出 ⇒ 容器高度不塌、
           不重播 enter、也不做整块位移（§11.3.7）。 -->
      <div class="relative">
        <Transition name="settings-swap">
          <div :key="section">
            <div v-if="section === 'profile'" class="space-y-5">
              <ProfileSection :active="true" :reload-token="reloadToken" />
            </div>
            <div v-else-if="section === 'general'" class="space-y-5">
              <GeneralSection />
            </div>
            <div v-else-if="section === 'appearance'" class="space-y-5">
              <AppearanceSection />
            </div>
            <div v-else-if="section === 'chatStyle'" class="space-y-5">
              <ChatStyleSection />
            </div>
            <div v-else-if="section === 'notifications'" class="space-y-5">
              <NotificationSection />
            </div>
            <div v-else-if="section === 'network'" class="space-y-5">
              <NetworkSection :active="true" :reload-token="reloadToken" />
            </div>
            <div v-else-if="section === 'storageFiles'" class="space-y-5">
              <!-- 存储 + 文件同属「文件与存储」（重置是同一分类下的另一页）。 -->
              <StorageSection :active="true" :reload-token="reloadToken" />
              <FilesSection :active="true" :reload-token="reloadToken" />
            </div>
            <div v-else-if="section === 'integrations'" class="space-y-5">
              <IntegrationsSection />
            </div>
            <div v-else-if="section === 'about'" class="space-y-5">
              <!-- 安全并入关于（用户 2026-10-25：桌面不再单独一组）。 -->
              <SecuritySection />
              <AboutSection @dev-open="devDiagOpen = true" />
            </div>
            <div v-else-if="section === 'reset'" class="space-y-5">
              <ResetSection @restored="reloadToken++" />
            </div>
          </div>
        </Transition>
      </div>
      </OverlayScroll>
    </div>
  </div>

  <!-- 开发者诊断面板（隐藏入口：连续点击设备指纹 7 次） -->
  <DevDiagPanel :open="devDiagOpen" @close="devDiagOpen = false" />
  </AuxWindowShell>
</template>
