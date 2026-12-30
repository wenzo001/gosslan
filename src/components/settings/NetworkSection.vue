<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import { computed, onBeforeUnmount, reactive, ref, watch } from "vue";
import { api } from "@/api";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import SettingsGroup from "@/components/settings/SettingsGroup.vue";
import SettingsRow from "@/components/settings/SettingsRow.vue";
import SettingsToggle from "@/components/settings/SettingsToggle.vue";
import SettingsSelect from "@/components/ui/SettingsSelect.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
import ConfirmDialog from "@/components/ui/ConfirmDialog.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import { useImeEnterGuard } from "@/composables/useImeEnterGuard";
import { isAndroid } from "@/utils/platform";
import { bleUnavailableReason } from "@/utils/bleAvailability";
import { t } from "@/i18n";
import { detailText } from "@/composables/useErrorText";
import type {RelayConfig, RelayFriendStatus, RelayPolicy, RelayProbe, RoutedEndpoint} from "@/types";

const props = defineProps<{ active: boolean; reloadToken?: number }>();

const app = useAppStore();
const chat = useChatStore();

const selectedIp = ref("0.0.0.0");
/** 同一轮网卡枚举失败只提示一次，切走再回来可重新提示。 */
let ifaceToastShown = false;

// 通道状态来自 store（唯一真相源）—— 另一处（添加好友页）开关也会立刻反映到这里
// `?? []` 是**防御性**写法：万一 store 还没就绪（或热更新留下了旧实例），
// 这里也只是"列表为空"，而不会 `undefined.find` 抛错 —— 后者会让**整个设置页**
// 再也 patch 不动（用户实测的"点设置卡死/过一会儿弹出好几个设置"）。
const channels = computed(() => app.channels ?? []);
const btStatus = computed(() => channels.value.find((c) => c.channel === "bluetooth"));
/**
 * 蓝牙为什么不可用：`compiled-out`（这一版没编进去，自编译者才会遇到）与
 * `no-adapter`（编进去了但硬件/系统不让用，发布包里遇到的都是这一类）。
 * 判据在 `utils/bleAvailability` 一处 —— 两类用户的下一步动作不一样，文案必须分开。
 */
const btUnavailable = computed(() => bleUnavailableReason(btStatus.value));
const lanStatus = computed(() => channels.value.find((c) => c.channel === "lan"));
/**
 * 局域网那一行的说明文案。安卓多一句**带条件的**"后台可收"承诺（ADR-0022）。
 *
 * 为什么只在安卓出现：这句话在桌面上是假的 —— 桌面没有前台服务这一档，
 * 而"锁屏后仍能收到"要用户拿一条常驻通知去换，不该向别的平台顺口承诺。
 * 条件（同局域网 / 未被系统强制停止）写在文案里而不是省略：Doze 与厂商省电
 * 会限制网络，任何"永不掉线"的说法都兑现不了（ADR-0022 §5）。
 */
const lanDesc = computed(() =>
  isAndroid
    ? `${t("settings.network.lan.desc")} ${t("settings.network.lan.bgNote")}`
    : t("settings.network.lan.desc"),
);
/**
 * 局域网那一行的状态文案（10-22 审计 D-10：连接建立缺中间态）。
 *
 * 原来只有两档：`app.online ? "{n} 个节点在线" : "未开启"`。而 `online` 说的是"绑定成功没有"，
 * 用户刚把开关拨到开、`start_network` 还在跑的那一段里它是 false ⇒ **开关已经是开的，
 * 旁边写着「未开启」**。这不是"晚一点更新"，是同一秒里说两件矛盾的事，
 * 也正是"我开了怎么显示没开？再点一下试试"这类操作的来源。
 * 中间档判据用两份事实的并集：通道偏好已启用（用户要它开）或这一次启停还在飞行中。
 */
const lanStateText = computed(() => {
  if (app.online) return t("settings.network.lan.peers", { n: lanStatus.value?.peers ?? 0 });
  if (lanStatus.value?.enabled || app.isChannelPending("lan")) {
    return t("settings.network.lan.connecting");
  }
  return t("settings.network.lan.off");
});
const interfaceOptions = computed(() => [
  { value: "0.0.0.0", label: t("settings.network.interface.auto") },
  ...app.interfaces.map((i) => ({
    value: i.ip,
    label: `${i.name}${t("common.sep.parens", { value: i.ip })}`,
  })),
]);
const relayPolicyOptions = computed(() => [
  { value: "all", label: t("settings.relay.policy.all") },
  { value: "friends", label: t("settings.relay.policy.friends") },
  { value: "allowlist", label: t("settings.relay.policy.allowlist") },
  { value: "off", label: t("settings.relay.policy.off") },
]);

/** 当前策略的一句话说明（放在行描述里，用户不用猜 off/friends 到底转发给谁）。 */
const policyDescription = computed(() => t(`settings.relay.policy.${app.relayPolicy}.desc`));

async function loadChannels() {
  try {
    await app.refreshRuntime?.();
  } catch {
    /* 通道状态取不到不影响本页其它设置渲染 */
  }
}

watch(
  () => [props.active, props.reloadToken],
  async (_, __, onCleanup) => {
    if (!props.active) return;
    let stale = false;
    onCleanup(() => { stale = true; });
    // 手机端：打开网络设置时才按需拉起蓝牙通道（同上）
    void app.ensureBluetoothOn({ manual: true });
    selectedIp.value = app.boundIp ?? app.preferredIp ?? "0.0.0.0";
    try {
      await app.refreshInterfaces();
      ifaceToastShown = false;
    } catch (e) {
      // 网卡枚举失败不能截断后面的通道/端点加载；同一轮失败只提示一次。
      if (!ifaceToastShown) {
        ifaceToastShown = true;
        app.toastError(e, t("network.refreshFail"));
      }
    }
    if (stale) return;
    await loadChannels();
    if (stale) return;
    await loadEndpoints();
    if (stale) return;
    // 不 await：这一项失败只影响这一块控件的初始值，不该拖住整个网络设置页的打开。
    void loadRelayConfig();
  },
  { immediate: true },
);

/**
 * 局域网开关。
 *
 * ⚠️ 与「添加好友」页**必须走同一条路径**（`app.setChannelEnabled`），并且**以通道状态为准**
 * （`lanStatus.enabled`，来自 `get_channel_status`），不再用 `app.online` 当开关值。
 * 真实缺陷（用户 2026-09-12 安卓实测）：「添加好友里把局域网打开，设置里还是关的」——
 * 因为添加好友页改的是 `channels[lan].enabled`（后端真实运行状态），
 * 而设置页显示的是 `app.online`（另一份快照，没人去刷新它）。
 * 现在 store 的 `setChannelEnabled` 会同时刷新两者，且两处 UI 都读同一份通道状态。
 *
 * 「网卡选择」仍需按 IP 启停（`onInterfaceChange`），因为要指定绑定地址；
 * 那条路径同样以 `loadChannels()` 收尾，所以两个开关不会各说各话。
 *
 * ⚠️ 乐观更新（用户 2026-09-13）：开关值**不再等** `await` 回来才动 ——
 * store 会先按用户意图切状态，成功用后端权威快照收尾、失败回退。
 * 这里只负责 toast 与失败后的重试（以及失败时补一次 `loadChannels()` 对齐真值）。
 */
async function toggleLan() {
  const target = !(lanStatus.value?.enabled ?? app.online);
  try {
    await app.setChannelEnabled("lan", target);
    app.toast(
      target ? t("settings.network.toast.lanOn") : t("settings.network.toast.lanOff"),
      target ? "success" : "info",
    );
    if (target) await chat.refreshPeers();
  } catch (e) {
    app.toastError(e, t("settings.network.toast.lanFail"));
    await loadChannels();
  }
}

function onInterfacePicked(value: string | number) {
  const ip = String(value);
  // 原生 select 只在值真的变了才发 change；Reka 选中当前项也会发 update，这里对齐回原语义。
  if (ip === selectedIp.value) return;
  selectedIp.value = ip;
  void onInterfaceChange();
}

const rebinding = ref(false);

/**
 * 重绑实时事件（10-22 审计 R-33 / D-29 的脱困出口）。
 *
 * 这颗按钮是**真的有用**的，不是装饰：`chat.init()` 开头就是
 * 「先 `chatInitScope?.dispose()`、再注册这一轮」的重复初始化守卫（原本为 HMR 准备），
 * 所以连点不会堆出两套监听 —— 与文件类那颗「看着能点、点了没反应」的红叉正好相反
 * （R-27，同一天改成不可点的失败指示）。
 */
async function rebindEvents() {
  if (rebinding.value) return;
  rebinding.value = true;
  try {
    await chat.init();
    app.toast(
      chat.eventBridgeOk ? t("chat.eventBridgeRetryDone") : t("chat.eventBindFail"),
      chat.eventBridgeOk ? "success" : "error",
    );
  } catch (e) {
    app.toastError(e, t("chat.eventBindFail"));
  } finally {
    rebinding.value = false;
  }
}

/**
 * 网络启停的唯一在飞闸（10-22 审计 D-12）。
 *
 * 「换网卡」与「重新连接」走的是**同一条**真 stop→start 路径，所以它们共用一个闸，
 * 不是各自一个 —— 两个布尔会允许"换网卡进行中同时点重连"，而那正是要防的交叠。
 */
const netBusy = ref(false);

/**
 * 原地重启网络（10-22 审计 D-11：设置面板此前没有任何幂等的「重连 / 重启 / 重扫」入口，
 * 用户遇到"对方在线却连不上"只能关开开关或重启应用）。
 *
 * 幂等靠两层：上面的 `netBusy` 挡交叠，绑定地址沿用**这一行选择器当前选中的网卡**
 * （默认 0.0.0.0 = 自动），不改变用户的任何偏好 —— 它不是"重新配置"，是"照原样再来一次"。
 */
async function reconnectNetwork() {
  if (netBusy.value) return;
  netBusy.value = true;
  try {
    await app.stopNetwork();
    // 不在这里另立一份"该用哪个 IP"的判断：store 的自动拉起那边已经有 `boundIp ?? preferredIp`
    // （`useAppStore.ts:493`），再抄一遍就是第二个会各自漂移的平行判据。
    await app.startNetwork(selectedIp.value);
    await chat.refreshPeers();
    app.toast(t("settings.network.toast.reconnected"), "success");
  } catch (e) {
    app.toastError(e, t("settings.network.toast.interfaceFail"));
  }
  try {
    await loadChannels();
  } finally {
    netBusy.value = false;
  }
}

/** 选择网卡：未开启 → 直接以该网卡开启并扫描；已开启 → 切换到新网卡重新扫描。 */
async function onInterfaceChange() {
  // 必须串行：下面那条「换网卡」是真的 `stopNetwork()` → `startNetwork(ip)`。
  // 连点两次会交叠成 stop₁→stop₂→start₁→start₂，而 `bind_with_retry` 只重试 6×250ms、
  // 盖不住 TIME_WAIT ⇒ 观感就是"网络时好时坏 / 点了没反应"（10-22 审计 D-12）。
  if (netBusy.value) return;
  netBusy.value = true;
  const ip = selectedIp.value;
  try {
    if (app.online) {
      if (app.boundIp === ip) return;
      await app.stopNetwork();
      await app.startNetwork(ip);
      app.toast(t("settings.network.toast.interfaceSwitched", { ip }), "success");
    } else {
      await app.startNetwork(ip);
      app.toast(t("settings.network.toast.lanOn"), "success");
    }
    await chat.refreshPeers();
  } catch (e) {
    app.toastError(e, t("settings.network.toast.interfaceFail"));
  }
  try {
    await loadChannels();
  } finally {
    netBusy.value = false;
  }
}

/**
 * 蓝牙通道开关。
 *
 * ⚠️ 乐观更新（用户 2026-09-13）：store 会先按用户意图切开关，再去启停蓝牙运行时 ——
 * `ble::start` 要等 CoreBluetooth 回报状态（最多 3s）、`ble::stop` 要等扫描任务退出（最多 2s），
 * 所以"等返回再动开关"必然表现为"点一下过好一会儿才开/才关"。
 * 这里只负责 toast，以及**打开失败**时的权限申请 + 重试一次。
 */
async function toggleBluetooth() {
  const cur = btStatus.value?.enabled ?? false;
  const target = !cur;
  try {
    await app.setChannelEnabled("bluetooth", target);
    app.toast(cur ? t("settings.network.toast.btOff") : t("settings.network.toast.btOn"), cur ? "info" : "success");
  } catch (e) {
    if (!target) {
      app.toastError(e, t("settings.network.toast.btFail"));
      await loadChannels();
      return;
    }
    // 打开失败**最常见的**原因是 Android 缺「附近的设备」运行时权限：
    // 先申请（系统弹框）再自动重试一次，而不是让用户自己去设置里翻。
    // ⚠️ 但硬件层面不可用（没有适配器 / 本构建没编进去）时**绝不申请权限** ——
    //    那个弹框解决不了"没有硬件"，只会让用户以为授权后就能用（用户 2026-11-20）。
    if (btStatus.value?.available === false) {
      app.toastError(e, t("settings.network.toast.btFail"));
      await loadChannels();
      return;
    }
    let retried = false;
    try {
      await api.requestBlePermissions();
      await app.setChannelEnabled("bluetooth", true);
      app.toast(t("settings.network.toast.btOn"), "success");
      retried = true;
    } catch (e2) {
      app.toastError(e2, t("settings.network.toast.btFail"));
    }
    if (!retried) {
      // 用户拒绝过权限：给一条能照着做的提示（系统设置里的路径）
      app.toast(t("settings.network.toast.btPermissionHint"), "info");
    }
    await loadChannels();
  }
}

/** 熔断行上的「重新启用」：复用开关的权限/失败处理（显式命令会清掉后端的 hold）。 */
function reEnableBluetooth() {
  void toggleBluetooth();
}

// ---- 跨网段（Routed）端点配置 ----
const endpoints = ref<RoutedEndpoint[]>([]);
const newAddress = ref("");

// ---- 公网中转（盲管道，ADR-0020）----
// 界面文案必须讲清这条链路的定位，因为它最容易被误解成"开了就一律走公网"：
// 只有局域网连不上时它才会被用上（选路 LAN 恒优先），关掉开关则一条电路都不建。
const relayCfg = reactive<RelayConfig>({ enabled: false, server: "", token: "" });
/** 已落库的那一份，只用来判"有没有改动"；显示源始终是 `relayCfg`。 */
const relayLoaded = ref<RelayConfig | null>(null);
const relayBusy = ref(false);
/**
 * A 档（INV-P36）：中继地址/令牌读失败的原因。设置页**不白屏也不静默骗人** ——
 * 空表单会被读成"还没配"，因此这一格必须有内联错误档 + 只重读本节的重试；
 * 失败期间 `relayLoaded` 保持 null ⇒ `relayDirty` 不成立 ⇒ 保存不会被误点成"把空值写回去"。
 */
const relayLoadError = ref<string | null>(null);

// ---- 逐好友的真实中转阶段（只读诊断；不把"服务器测通"当成"好友已连上"）----
const relayFriendStatuses = ref<RelayFriendStatus[]>([]);
const relayStatusError = ref<string | null>(null);
const statusRetry = ref(0);
watch(
  () => [props.active, relayLoaded.value, statusRetry.value],
  (_, __, onCleanup) => {
    relayStatusError.value = null;
    relayFriendStatuses.value = [];
    if (!props.active || !relayLoaded.value?.enabled) return;
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    onCleanup(() => {
      stopped = true;
      clearTimeout(timer);
    });
    async function poll() {
      try {
        const statuses = await api.getRelayStatuses();
        if (stopped) return;
        relayFriendStatuses.value = statuses;
        relayStatusError.value = null;
      } catch (e) {
        if (stopped) return;
        relayStatusError.value = detailText(e, { log: true });
      }
      timer = setTimeout(poll, 3_000);
    }
    void poll();
  },
);

function relayFriendName(peerId: string): string {
  return chat.friends?.find((f) => f.device_id === peerId)?.nickname || peerId;
}

function relayStageText(s: RelayFriendStatus): string {
  return t(`settings.network.relayServer.peerStage.${s.stage}`);
}

function relayLastSuccess(s: RelayFriendStatus): string {
  if (!s.lastSuccessAt) return "";
  try {
    return new Date(s.lastSuccessAt).toLocaleString();
  } catch {
    return String(s.lastSuccessAt);
  }
}

async function loadRelayConfig() {
  try {
    const cfg = await api.getRelayConfig();
    Object.assign(relayCfg, cfg);
    relayLoaded.value = { ...cfg };
    relayLoadError.value = null;
  } catch (e) {
    // 读不到就留空值 + 明确提示：设置页**不许**因为一个 IPC 失败而白屏或静默骗人
    // （空表单会被读成"还没配"，所以必须说一声它其实是被后端挡了）。
    relayLoadError.value = detailText(e, { log: true });
    app.toastError(e, t("settings.network.relayServer.toast.loadFailed"));
  }
}

const relayDirty = computed(
  () =>
    !!relayLoaded.value &&
    JSON.stringify(relayLoaded.value) !== JSON.stringify({ ...relayCfg }),
);

const ime = useImeEnterGuard();

async function saveRelayConfig() {
  if (relayBusy.value || relayProbing.value || !relayDirty.value) return;
  const requested = relayCfg.server;
  relayBusy.value = true;
  try {
    // 后端返回**规范化后**的值（裸 IP 会被补成 `ip:59993`），直接回显：
    // 用户因此看到"实际会连哪儿"，而不是他手打的原始串。
    const saved = await api.saveRelayConfig(relayCfg.enabled, relayCfg.server, relayCfg.token);
    Object.assign(relayCfg, saved);
    relayLoaded.value = { ...saved };
    relayProbe.value = null; // 上一份结论属于上一个地址，留着就是骗人
    app.toast(t("settings.network.relayServer.toast.saved"), "success");
  } catch (e) {
    // 错误文案是后端给出的中文判据（地址格式 / 口令含空格 / 口令过长），原样显示。
    app.toastError(e, t("settings.network.relayServer.toast.saveFailed"));
    return;
  } finally {
    relayBusy.value = false;
  }
  // 存好之后**立刻真拨一次**（开了关才测：没开就没有一条电路，测了也是误导）。
  // 刻意放在 save 的 try 之外：探测失败绝不能让用户以为"没保存成功"。
  if (relayCfg.enabled) void runRelayProbe(requested);
}

/** 最近一次真拨的结论；`null` = 还没测过（不预设任何"应该能连"的暗示）。 */
const relayProbe = ref<RelayProbe | null>(null);
const relayProbing = ref(false);
/** 口令输入框是否明文显示（默认掩码，理由见模板里的注释）。 */
const tokenVisible = ref(false);

/** 三档各一句人话（`kind` 是机器可读串，文案在 i18n 里，不拿中文去匹配）。 */
const relayProbeLine = computed(() => {
  if (relayProbing.value) return t("settings.network.relayServer.checking");
  const p = relayProbe.value;
  if (!p) return "";
  const head = t(`settings.network.relayServer.probe.${p.kind}`);
  // 技术细节挂在同一行：抄给"部署服务器的那个人"看时，只有这句有用。
  const detail = `${t("settings.network.relayServer.probe.triedLabel")} ${p.tried}·${p.detail}`;
  return `${head}${t("common.sep.parens", { value: detail })}`;
});

// 只在明确保存后允许回填探测到的端口。手工测试不写设置，编辑或离开使旧探测失效。
let probeVersion = 0;
watch(relayCfg, () => {
  probeVersion++;
  relayProbe.value = null;
}, { flush: "sync" });
onBeforeUnmount(() => { probeVersion++; });

async function runRelayProbe(savedInput?: string) {
  if (relayProbing.value || relayBusy.value || !relayCfg.server.trim() || !relayCfg.token.trim()) return;
  const version = probeVersion;
  relayProbing.value = true;
  try {
    // 保存会把裸 IP 规范化为带端口地址。探测仍用保存前的输入，以便尝试候选端口。
    const r = await api.checkRelayServer(savedInput ?? relayCfg.server, relayCfg.token);
    if (version !== probeVersion || !props.active) return;
    if (savedInput && r.kind === "held" && r.server && r.server !== relayCfg.server) {
      const saved = await api.saveRelayConfig(relayCfg.enabled, r.server, relayCfg.token);
      if (version !== probeVersion) return;
      Object.assign(relayCfg, saved);
      relayLoaded.value = { ...saved };
      app.toast(`${t("settings.network.relayServer.toast.probePortFixed")} ${r.server}`, "success");
    }
    relayProbe.value = r;
  } catch (e) {
    if (version !== probeVersion) return;
    relayProbe.value = null;
    app.toastError(e, t("settings.network.relayServer.probe.failed"));
  } finally {
    relayProbing.value = false;
  }
}

async function loadEndpoints() {
  endpoints.value = await api.listRoutedEndpoints();
}

async function addEndpoint() {
  const addr = newAddress.value.trim();
  if (!addr) return;
  try {
    endpoints.value = await api.addRoutedEndpoint(addr);
    newAddress.value = "";
    app.toast(t("settings.network.routed.toast.added"), "success");
  } catch (e) {
    app.toastError(e, t("settings.network.routed.toast.addFailed"));
  }
}

/** 移除跨网段地址需要确认（破坏性操作：HIG feedback/alerts 要求警告 + 取消）。 */
const confirmRemoveEndpoint = ref<string | null>(null);

function askRemoveEndpoint(address: string) {
  confirmRemoveEndpoint.value = address;
}

async function confirmRemoveEndpointNow() {
  const address = confirmRemoveEndpoint.value;
  confirmRemoveEndpoint.value = null;
  if (!address) return;
  try {
    endpoints.value = await api.removeRoutedEndpoint(address);
    app.toast(t("settings.network.routed.toast.removed"), "info");
  } catch (e) {
    app.toastError(e, t("settings.network.routed.toast.removeFailed"));
  }
}
</script>

<template>
  <SettingsGroup
    :title="t('settings.group.network')"
    :footer="t('settings.group.network.footer')"
  >
    <SettingsRow :label="t('settings.network.lan')" :description="lanDesc">
      <div class="flex items-center gap-2">
        <span class="text-meta" :class="app.online ? 'text-[var(--gosslan-success-ink)]' : 'text-[var(--gosslan-text-2)]'">
          {{ lanStateText }}
        </span>
        <!-- 开关值取通道状态（唯一真相源），与「添加好友」页同一份 -->
        <SettingsToggle
          :label="t('settings.network.lan')"
          :model-value="!!lanStatus?.enabled"
          :pending="app.isChannelPending('lan')"
          @update:model-value="toggleLan"
        />
      </div>
    </SettingsRow>

    <SettingsRow :label="t('settings.network.interface')">
      <SettingsSelect
        :model-value="selectedIp"
        :options="interfaceOptions"
        :select-label="t('settings.network.interface')"
        trigger-class="w-[180px] max-w-full"
        @update:model-value="onInterfacePicked"
      />
    </SettingsRow>

    <!-- 幂等的「重新连接」入口（10-22 审计 D-11）：此前设置页只有开关，
         "对方显示在线却连不上"这种局面唯一的自救办法是关开开关或重启应用。
         这颗按钮与换网卡共用同一个在飞闸（`netBusy`），连点只会有一次真的跑。 -->
    <SettingsRow
      :label="t('settings.network.reconnect')"
      :description="t('settings.network.reconnect.desc')"
    >
      <SecondaryBtn
        shrink
        :aria-busy="netBusy ? 'true' : 'false'"
        :disabled="netBusy"
        @click="reconnectNetwork"
      >
        {{ t("settings.network.reconnect.action") }}
      </SecondaryBtn>
    </SettingsRow>

    <!-- 实时事件链路（10-22 审计 R-33 / D-29）。这类故障过去**只在坏的那一瞬间可见**：
         bindEvents 失败只弹一次性 toast，之后这个界面与一切正常的界面完全一样，
         用户分不清"对方没发"和"我这收不到"。状态常驻在这里，出口也常驻在这里。
         文案本身就在 description 里（不靠颜色/符号单独表达状态，无障碍口径 §14.3）。 -->
    <SettingsRow
      :label="t('settings.network.eventBridge')"
      :description="chat.eventBridgeOk ? t('chat.eventBridgeOk') : t('chat.eventBridgeDown')"
      :description-min-lines="2"
    >
      <SecondaryBtn
        shrink
        :aria-busy="rebinding ? 'true' : 'false'"
        :disabled="rebinding"
        @click="rebindEvents"
      >
        {{ t("chat.eventBridgeRetry") }}
      </SecondaryBtn>
    </SettingsRow>

    <SettingsRow
      :label="t('settings.network.bluetooth')"
      :description="app.isMobile
        ? t('settings.network.bluetooth.alwaysOn')
        : (btUnavailable ? t(btUnavailable === 'compiled-out'
            ? 'settings.network.bluetooth.unavailable'
            : 'settings.network.bluetooth.noAdapter') : undefined)"
      :last="!app.bleAutostartHeld"
    >
      <div class="flex items-center gap-2">
        <span class="text-meta text-[var(--gosslan-text-2)]">
          {{ btStatus?.available ? (btStatus.enabled ? t("settings.network.bluetooth.on") : t("settings.network.bluetooth.off")) : t("settings.network.bluetooth.na") }}
        </span>
        <!-- 手机端**不给开关**（用户 2026-09-12 要求：像 BitChat 那样默认就开、不用设置）：
             只要应用在跑，它就是 mesh 的一个中继节点；被系统回收就自然停止。
             桌面端保留开关（有线/局域网是主路径，蓝牙是可选通道）。 -->
        <SettingsToggle
          v-if="!app.isMobile"
          :label="t('settings.network.bluetooth')"
          :model-value="!!btStatus?.enabled"
          :pending="app.isChannelPending('bluetooth')"
          :disabled="!btStatus?.available"
          @update:model-value="toggleBluetooth"
        />
      </div>
    </SettingsRow>

    <!-- 崩溃循环熔断：上一轮在蓝牙模块崩溃 ⇒ 本次没有自动开启。原因文本由后端给，
         界面不自己拼第二份口径；点右侧只走**手动**入口（会清掉后端的 hold）。 -->
    <SettingsRow
      v-if="app.bleAutostartHeld"
      :label="t('settings.network.bluetooth.held')"
      :description="app.bleAutostartHeld"
      last
    >
      <SecondaryBtn shrink @click="reEnableBluetooth">
        {{ t("settings.network.bluetooth.reEnable") }}
      </SecondaryBtn>
    </SettingsRow>
  </SettingsGroup>

  <SettingsGroup
    :title="t('settings.network.routed')"
    :footer="t('settings.network.routed.desc')"
  >
    <!-- 已配置端点列表 -->
    <div
      v-for="ep in endpoints"
      :key="ep.address"
      class="settings-card-row flex items-center gap-2"
    >
      <span class="min-w-0 flex-1 truncate font-mono text-body text-[var(--gosslan-text)]" :title="ep.address">
        {{ ep.address }}
      </span>
      <button
        type="button"
        class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-danger-soft)] hover:text-[var(--gosslan-danger-ink)]"
        :aria-label="t('settings.network.routed.remove')"
        :title="t('settings.network.routed.remove')"
        @click="askRemoveEndpoint(ep.address)"
      >
        <Icon name="trash2" class="h-3.5 w-3.5" />
      </button>
    </div>
    <div v-if="endpoints.length" class="ml-4 h-px bg-[var(--gosslan-divider)]" />

    <!-- 空状态 -->
    <StateBlock
      v-if="!endpoints.length"
      inline
      kind="empty"
      :title="t('settings.network.routed.empty')"
      class="settings-card-row"
    />

    <!-- 添加 -->
    <div class="settings-card-row flex items-center gap-2">
      <input
        v-model="newAddress"
        type="text"
        :aria-label="t('settings.network.routed.placeholder')"
        :placeholder="t('settings.network.routed.placeholder')"
        class="gosslan-field h-9 min-w-0 flex-1 px-3 py-1 text-body outline-none placeholder:text-[var(--gosslan-placeholder)]"
        @keydown.enter="ime.enter(addEndpoint, $event)"
        @compositionstart="ime.onStart"
        @compositionend="ime.onEnd"
      />
      <PrimaryBtn shrink @click="addEndpoint">
        {{ t("settings.network.routed.add") }}
      </PrimaryBtn>
    </div>
  </SettingsGroup>

  <!-- 公网中转（ADR-0020）：一台用户自己部署的哑管道，只在局域网连不上时补一条链路。
       刻意不做"实时连接状态"指示灯 —— 状态在那台机器上是内存里的配对表，客户端这边
       能确定的只有"配了什么"和"有没有电路"，硬做一个绿灯只会给出错误的安心感。 -->
  <SettingsGroup
    :title="t('settings.network.relayServer')"
    :footer="t('settings.network.relayServer.desc')"
  >
    <SettingsRow :label="t('settings.network.relayServer.enable')">
      <SettingsToggle
        :model-value="relayCfg.enabled"
        :disabled="relayBusy"
        :label="t('settings.network.relayServer.enable')"
        @update:model-value="(v: boolean) => (relayCfg.enabled = v)"
      />
    </SettingsRow>

    <div
      v-if="relayLoadError"
      class="flex flex-wrap items-center justify-between gap-2 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-3 py-2"
      role="alert"
    >
      <span class="text-meta text-[var(--gosslan-danger-ink)]">
        {{ t("settings.network.relayServer.loadFailed") }}
      </span>
      <SecondaryBtn size="xs" shrink @click="loadRelayConfig()">
        {{ t("common.retry") }}
      </SecondaryBtn>
    </div>

    <SettingsRow :label="t('settings.network.relayServer.server')">
      <input
        v-model="relayCfg.server"
        :disabled="relayBusy"
        type="text"
        inputmode="url"
        autocomplete="off"
        spellcheck="false"
        :aria-label="t('settings.network.relayServer.server')"
        :placeholder="t('settings.network.relayServer.serverPlaceholder')"
        class="gosslan-field h-9 w-44 min-w-0 px-3 py-1 text-right font-mono text-body outline-none placeholder:text-[var(--gosslan-placeholder)]"
        @keydown.enter="ime.enter(saveRelayConfig, $event)"
        @compositionstart="ime.onStart"
        @compositionend="ime.onEnd"
      />
    </SettingsRow>

    <SettingsRow
      :label="t('settings.network.relayServer.token')"
      :description="t('settings.network.relayServer.tokenHint')"
    >
      <div class="flex items-center gap-1.5">
        <!--
          默认掩码。`INTEGRATION.md` 要求 7 列的是"不写日志 / 不进上报 / 不出现在诊断截图里"，
          这三条后端都成立（日志只记长度，见 `save_relay_config` 与 `check_relay_server`）。
          但**用户为求助截图设置页**是最常见的一张截图，所以这一格按敏感信息处理：
          默认掩码 + 显式"显示"。刻意不做"只写不可读"——那会让"我到底填的哪个口令"变成
          只能重填才知道，而口令本身就在服务器部署文件里，藏它没有意义。
        -->
        <input
          v-model="relayCfg.token"
          :disabled="relayBusy"
          :type="tokenVisible ? 'text' : 'password'"
          autocomplete="off"
          spellcheck="false"
          :aria-label="t('settings.network.relayServer.token')"
          :placeholder="t('settings.network.relayServer.tokenPlaceholder')"
          class="gosslan-field h-9 w-44 min-w-0 px-3 py-1 text-right font-mono text-body outline-none placeholder:text-[var(--gosslan-placeholder)]"
          @keydown.enter="ime.enter(saveRelayConfig, $event)"
          @compositionstart="ime.onStart"
          @compositionend="ime.onEnd"
        />
        <button
          class="shrink-0 rounded-[var(--gosslan-radius-sm)] px-1.5 py-1 text-meta text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
          :aria-pressed="tokenVisible"
          :aria-label="tokenVisible
            ? t('settings.network.relayServer.token.hide')
            : t('settings.network.relayServer.token.show')"
          @click="tokenVisible = !tokenVisible"
        >
          {{ tokenVisible ? t("settings.network.relayServer.token.hide") : t("settings.network.relayServer.token.show") }}
        </button>
      </div>
    </SettingsRow>

    <SettingsRow
      :label="t('settings.network.relayServer.save')"
      :description="relayProbeLine || t('settings.network.relayServer.saveHint')"
    >
      <div class="flex items-center gap-2">
        <!-- 「测一下」：服务器可能是**后**部署的，所以重测不该要求用户先改一遍字段。
             ⚠️ 2026-10-24：配置是异步读回来的 ⇒ 这一格不能 `v-if`（读回 `enabled` 时
             按钮突然长出来，整张卡与下面的行都会跳一下，正是用户说的「点进去样式会变」）。
             改成**始终占位**、未启用时 `invisible` + disabled：高度与宽度在首帧就定死。 -->
        <SecondaryBtn
          shrink
          :class="relayCfg.enabled ? '' : 'invisible'"
          :disabled="!relayCfg.enabled || relayBusy || relayProbing || !relayCfg.server.trim() || !relayCfg.token.trim()"
          :aria-hidden="relayCfg.enabled ? undefined : 'true'"
          :tabindex="relayCfg.enabled ? undefined : -1"
          @click="runRelayProbe()"
        >
          {{ t("settings.network.relayServer.check") }}
        </SecondaryBtn>
        <PrimaryBtn
          shrink
          :disabled="relayBusy || relayProbing || !relayDirty"
          @click="saveRelayConfig"
        >
          {{ t("settings.network.relayServer.save") }}
        </PrimaryBtn>
      </div>
    </SettingsRow>
  </SettingsGroup>

    <!-- 逐好友中转阶段（只展示本机真实观测；不把"服务器可连"当"好友已连通"） -->
    <SettingsGroup
      v-if="relayLoaded?.enabled"
      :title="t('settings.network.relayServer.peerStatus.title')"
      :footer="t('settings.network.relayServer.peerStatus.hint')"
    >
      <div
        v-if="relayStatusError"
        class="flex flex-wrap items-center justify-between gap-2 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] px-3 py-2"
        role="alert"
      >
        <span class="text-meta text-[var(--gosslan-danger-ink)]">
          {{ t("settings.network.relayServer.peerStatus.loadFailed") }}
        </span>
        <SecondaryBtn size="xs" shrink @click="statusRetry++">
          {{ t("common.retry") }}
        </SecondaryBtn>
      </div>
      <StateBlock
        v-if="!relayFriendStatuses.length && !relayStatusError"
        inline
        kind="empty"
        :title="t('settings.network.relayServer.peerStatus.empty')"
        class="settings-card-row"
      />
      <div
        v-for="s in relayFriendStatuses"
        :key="s.peerId"
        class="settings-card-row flex flex-col gap-0.5 py-1.5"
      >
        <div class="flex min-w-0 items-center justify-between gap-2">
          <span class="min-w-0 flex-1 truncate text-body text-[var(--gosslan-text)]" :title="s.peerId">
            {{ relayFriendName(s.peerId) }}
          </span>
          <span
            class="shrink-0 text-meta"
            :class="s.relayConnected ? 'text-[var(--gosslan-success-ink)]' : 'text-[var(--gosslan-text-2)]'"
          >
            {{ relayStageText(s) }}
          </span>
        </div>
        <div class="flex flex-wrap items-center gap-x-2 text-meta text-[var(--gosslan-text-2)]">
          <span v-if="s.attempts > 0">{{ t("settings.network.relayServer.peerStatus.attempts", { n: s.attempts }) }}</span>
          <span v-if="s.lastSuccessAt">{{ t("settings.network.relayServer.peerStatus.lastSuccess", { time: relayLastSuccess(s) }) }}</span>
          <span v-if="s.actualPath && s.actualPath !== 'relay'">
            {{ t("settings.network.relayServer.peerStatus.actualPath", { path: t(`peer.link.${s.actualPath}`) }) }}
          </span>
        </div>
        <span v-if="s.detail" class="truncate text-meta text-[var(--gosslan-text-2)]" :title="s.detail">
          {{ s.detail }}
        </span>
      </div>
    </SettingsGroup>

    <!-- 中继授权（P2 / M4）——「我愿不愿意替别人转发消息」是本机策略，不读远端自报 -->
    <SettingsGroup :title="t('settings.relay.title')" :footer="t('settings.relay.footer')">
      <SettingsRow :label="t('settings.relay.policy')" :description="policyDescription">
        <SettingsSelect
          :model-value="app.relayPolicy"
          :options="relayPolicyOptions"
          :select-label="t('settings.relay.policy')"
          @update:model-value="(v) => app.setRelayPolicy(v as RelayPolicy)"
        />
      </SettingsRow>

      <!-- 白名单：只在 allowlist 模式下出现，平时不占地方 -->
      <template v-if="app.relayPolicy === 'allowlist'">
        <StateBlock
          v-if="!chat.friends.length"
          inline
          kind="empty"
          :title="t('settings.relay.allowlist.empty')"
          class="settings-card-row"
        />
        <div v-for="f in chat.friends" :key="f.device_id" class="settings-card-row flex items-center gap-3">
          <span class="min-w-0 flex-1 truncate text-body text-[var(--gosslan-text)]" :title="f.nickname">
            {{ f.nickname }}
          </span>
          <SettingsToggle
            size="sm"
            :model-value="app.relayAllowlist.includes(f.device_id)"
            :label="t('settings.relay.allowlist.toggle', { name: f.nickname })"
            @update:model-value="app.toggleRelayAllowlist(f.device_id)"
          />
        </div>
      </template>
    </SettingsGroup>

    <ConfirmDialog
      :open="!!confirmRemoveEndpoint"
      :title="t('settings.network.routed.removeTitle')"
      :body="t('settings.network.routed.removeConfirm')"
      :confirm-label="t('settings.network.routed.remove')"
      @cancel="confirmRemoveEndpoint = null"
      @confirm="confirmRemoveEndpointNow"
    />
</template>
