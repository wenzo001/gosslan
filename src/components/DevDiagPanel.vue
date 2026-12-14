<script setup lang="ts">
/**
 * 网络诊断（开发者）。
 *
 * ## 为什么重做（用户 2026-09-13）
 *
 * 旧面板的数据**全是局域网的**：纯蓝牙用户（或"局域网 + 蓝牙同时开"）看到的是
 * `模式：offline`，而蓝牙其实连得好好的；「网卡-候选」表也只有网卡，看不到蓝牙这条链路。
 * 重做后：
 *   · 一条通道一张卡（局域网 / 蓝牙各自说自己的状态），谁在跑一眼看得出，不再"整机 offline"；
 *   · 「候选链路」把网卡与蓝牙放进同一张表，按 `kind` 各自渲染（蓝牙没有 IP/广播概念）；
 *   · 「最近事件」整块移除 —— 诊断事件已合并进**运行日志**（可搜索/可复制/可落盘，
 *     见 Rust `AppState::push_diag_event`），单独一个面板反而两头都查不到。
 *
 * 布局用卡片/列表而不是宽表：桌面与手机（三端）都能读，窄屏不会横向滚动。
 */
import { t } from "@/i18n";
import Spinner from "@/components/ui/Spinner.vue";
import { computed } from "vue";
import { useQuery } from "@tanstack/vue-query";
import Icon from "@/components/ui/Icon.vue";
import type { IconName } from "@/components/ui/iconRegistry";
import BaseModal from "@/components/BaseModal.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import { api } from "@/api";
import { useChatStore } from "@/stores/useChatStore";
import { useAppStore } from "@/stores/useAppStore";
import { errorText } from "@/composables/useErrorText";
import { panelQueryOptions } from "@/utils/panelQuery";
import { fmtClock } from "@/utils/time";
import type { BackgroundDiag, DiscoveryDiag, PeerVersionDiag, RuntimeDiag } from "@/types";

const props = defineProps<{ open: boolean }>();
const emit = defineEmits<{ (e: "close"): void }>();

/**
 * 群文件投递诊断走**事件**不走轮询（10-22 审计 R-28 / D-3）：后端在投递失败时 emit
 * `group-file-log`，内容由 store 留最近 50 行（见 useChatStore 的 groupFileDiag）。
 * 这条快照查询是 `get_discovery_diag` 的同步读数，拿不到那一行失败原因 ——
 * 以前它就挂在「后端发了、前端没接」的例外表上写着"暂无消费者"。
 */
const chat = useChatStore();
const app = useAppStore();

/**
 * 运行时读数（队列积压 / 链路 / 窗口 / 最近一次慢持锁，10-22 审计 R-30 / D-16）。
 * 与主快照分开取：这四张表的 COUNT 要持 db 锁，只在面板打开与点刷新时读一次。
 */
const runtimeQuery = useQuery(
  panelQueryOptions<RuntimeDiag>("runtime", "", () => api.getRuntimeDiag()),
);
const runtime = computed(() => runtimeQuery.data.value ?? null);

/** -1 = 后端没数出来（读失败），界面必须说"未知"而不是"0 条积压"。 */
function rtCount(n: number): string {
  return n < 0 ? "—" : String(n);
}

/**
 * 前台服务读数 → 一句分得清故障的话（ADR-0022 §5）。
 *
 * 三种"没有"不许合成一句"未运行"：桥没接上（后面三格根本是读不到）、服务确实没跑、
 * 服务活着但系统没给前台地位。第三种是最要命的那种 —— 通知栏看着一切正常，
 * 进程却还在 cached 档里，而它只有靠 `types` 这一格才看得见。
 */
function bgServiceText(bg: BackgroundDiag): string {
  if (!bg.ready) return t("diag.rtBgBridgeOff");
  if (!bg.running) return t("diag.rtBgStopped");
  if (bg.types < 0) return t("diag.rtBgUnknown");
  if (bg.types === 0) return t("diag.rtBgNoType");
  return t("diag.rtBgRunning", { types: bg.types });
}

/**
 * 诊断快照就是「打开拉一份、点刷新再拉一份」的纯读面板 ⇒ 交给 Query（策略见 utils/panelQuery）。
 * 旧写法自己维护 `loading`/`loadError` 两个 ref 加 try/finally；现在单飞、失败补一次、
 * 重开重拉都由库管，本组件只留「错误什么时候该说出口」这条业务口径。
 *
 * 全局只有一份读数、没有可分键的主体 ⇒ id 传空串，键就是 `["diag", ""]`。
 * 一次命令拿全（通道 + 候选）：避免两个命令各拿一份、数据对不上。
 */
const diagQuery = useQuery(
  panelQueryOptions<DiscoveryDiag>("diag", "", () => api.getDiscoveryDiag()),
);
const diag = computed(() => diagQuery.data.value ?? null);
/** 首帧与每次刷新都算「加载中」（按钮禁用 + 图标转），与旧实现的 `loading` 同义。 */
const loading = computed(() => diagQuery.isFetching.value);
/** 首屏读失败才说「读失败」；有旧快照时保留上一次读数，不把整屏换成错误页。 */
const loadError = computed(() =>
  diagQuery.error.value && !diag.value
    ? errorText(diagQuery.error.value, t("diag.loadFail"))
    : "",
);

function refresh() {
  // refetch 自带单飞：连点两次不会发出两条命令（旧实现会）。
  void diagQuery.refetch();
}

/** 局域网是否在跑（只有它决定"局域网发现"那一块显不显示）。 */
const lanOn = computed(() => !!diag.value && diag.value.mode !== "offline");
const bt = computed(() => diag.value?.bluetooth ?? null);

/** 蓝牙总状态文案的 i18n key：未编译 / 不可用 / 未开启 / 已开启。 */
const btStateKey = computed(() => {
  const b = bt.value;
  if (!b || !b.feature_compiled) return "diag.notCompiled";
  if (b.running) return "diag.on";
  return b.available ? "diag.off" : "diag.na";
});

/** 蓝牙扫描节奏文案（前台/后台）。 */
const btCadenceKey = computed(() =>
  bt.value?.activity === "active" ? "diag.btCadenceActive" : "diag.btCadenceIdle",
);

function fmtTs(ts: number): string {
  if (!ts) return t("diag.btScanNever");
  // 固定 24 小时制：跨 WebView 的区域设置不同，toLocaleTimeString 会给出不同形状。
  return fmtClock(ts);
}

/** 候选链路的图标：蓝牙 / 网卡。 */
function iconFor(kind: string): IconName {
  return kind === "bluetooth" ? "bluetooth" : "wifi";
}

/** 版本行的主语：昵称优先，昵称空了退回 device_id（不显示空串）。 */
function peerLabel(p: PeerVersionDiag): string {
  return p.nickname || p.device_id;
}

/** 对端声明的版本一句话。**没声明就说"未声明"**，不替老版本猜一个号。 */
function peerVersionText(p: PeerVersionDiag): string {
  if (p.protocol_version === null && !p.app_version) return t("diag.peerNotDeclared");
  return t("diag.peerVersionLine", {
    p: p.protocol_version ?? "?",
    a: p.app_version || "-",
  });
}

/** 对端线格式版本比本机高 ⇒ 这一帧我们大概率看不懂（INV-P24 要求这个事实可见）。 */
function peerIsNewer(p: PeerVersionDiag): boolean {
  return p.protocol_version !== null && p.protocol_version > (diag.value?.protocol_version ?? 0);
}

/**
 * 一条连接的活性读数距今多久。
 *
 * `null` 要说成"从没"而不是"0"：0 在语义上是"刚刚"，而这一格的整个用处就是区分
 * "这台从没读到过对端的帧"与"很久没读到"（半开链路是后者，新建连接是前者）。
 */
function ageText(ms: number | null): string {
  if (ms === null) return t("diag.connNever");
  if (ms < 1000) return `${Math.round(ms)}ms`;
  return `${(ms / 1000).toFixed(1)}s`;
}
</script>

<template>
  <BaseModal :open="props.open" :title="t('diag.title')" width="max-w-3xl" @close="emit('close')">
    <!-- 一页只有一层滚动条（用户 2026-11-07 / 2026-11-08 两次点名）：
         滚动全部交给 BaseModal 内容区的 `.gosslan-scroll`，**子列表也不许再套**
         （此前对端版本 / 蓝牙退避 / 连接活性 / 群文件日志四处各带 `max-h-48 + overflow-y-auto`，
         滚轮停在子列表上只滚那半屏，下面的内容得像剥洋葱一样一格一格滑）。
         去掉限高后靠数据源自带的上界兜底：群文件日志只留最近 50 行（`media.ts` 的
         `GROUP_FILE_DIAG_MAX`），其余三处是设备 / 连接数，天然有限。 -->
    <div class="space-y-5 text-meta leading-relaxed">
      <!-- 刷新 -->
      <div class="flex items-center justify-between">
        <button
          class="inline-flex items-center gap-1.5 rounded-[var(--gosslan-radius-sm)] px-2.5 py-1 transition hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
          :disabled="loading"
          @click="refresh"
        >
          <Spinner v-if="loading" size-class="h-3.5 w-3.5" decorative />
          <Icon v-else name="refresh-cw" class="h-3.5 w-3.5" />
          {{ loading ? t("diag.refreshing") : t("diag.refresh") }}
        </button>
      </div>

      <template v-if="diag">
        <!-- ① 通道状态：一条通道一张卡（蓝牙用户不再被判 offline） -->
        <section>
          <h4 class="mb-1.5 font-semibold text-body">{{ t("diag.channels") }}</h4>
          <div class="grid gap-2 desktop:sm:grid-cols-2">
            <!-- 局域网 -->
            <div class="rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] p-3">
              <div class="mb-2 flex items-center gap-1.5 text-body font-medium">
                <Icon name="wifi" class="h-3.5 w-3.5 opacity-70" />
                {{ t("diag.lan") }}
                <span
                  class="ml-auto rounded-full px-2 py-0.5 text-micro"
                  :class="lanOn
                    ? 'bg-[var(--gosslan-success-soft)] text-[var(--gosslan-success-ink)]'
                    : 'bg-[var(--gosslan-hover)] text-[var(--gosslan-text-2)]'"
                >
                  {{ lanOn ? t("diag.on") : t("diag.off") }}
                </span>
              </div>
              <div class="space-y-0.5">
                <div class="flex justify-between gap-3">
                  <span class="opacity-60">{{ t("diag.mode") }}</span>
                  <span>{{ diag.mode === "offline" ? "-" : diag.mode }}</span>
                </div>
                <div class="flex justify-between gap-3">
                  <span class="opacity-60">{{ t("diag.boundIp") }}</span>
                  <span class="truncate font-mono" :title="diag.bound_ip">{{ diag.bound_ip || "-" }}</span>
                </div>
                <div class="flex justify-between gap-3">
                  <span class="opacity-60">{{ t("diag.selectedInterface") }}</span>
                  <span class="truncate" :title="diag.selected_interface">{{ diag.selected_interface || t("diag.auto") }}</span>
                </div>
                <div class="flex justify-between gap-3">
                  <span class="opacity-60">{{ t("diag.selectedIp") }}</span>
                  <span class="truncate font-mono" :title="diag.selected_ip || diag.bound_ip">{{ diag.selected_ip || diag.bound_ip || "-" }}</span>
                </div>
                <div class="flex justify-between gap-3">
                  <span class="opacity-60">{{ t("diag.tcpListen") }}</span>
                  <span class="truncate font-mono" :title="diag.tcp_listen">{{ diag.tcp_listen || "-" }}</span>
                </div>
                <div class="flex justify-between gap-3">
                  <span class="opacity-60">{{ t("diag.udpPort") }}</span>
                  <span class="font-mono">{{ diag.udp_port || "-" }}</span>
                </div>
              </div>
            </div>

            <!-- 蓝牙 -->
            <div class="rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-border)] p-3">
              <div class="mb-2 flex items-center gap-1.5 text-body font-medium">
                <Icon name="bluetooth" class="h-3.5 w-3.5 opacity-70" />
                {{ t("diag.bt") }}
                <span
                  class="ml-auto max-w-[60%] truncate rounded-full px-2 py-0.5 text-micro"
                  :class="bt?.running
                    ? 'bg-[var(--gosslan-success-soft)] text-[var(--gosslan-success-ink)]'
                    : 'bg-[var(--gosslan-hover)] text-[var(--gosslan-text-2)]'"
                  :title="t(btStateKey)"
                >
                  {{ t(btStateKey) }}
                </span>
              </div>
              <div v-if="bt" class="space-y-0.5">
                <div class="flex justify-between gap-3">
                  <span class="opacity-60">{{ t("diag.btCadence") }}</span>
                  <span>{{ t(btCadenceKey, { n: Math.round(bt.scan_interval_ms / 1000) }) }}</span>
                </div>
                <div class="flex justify-between gap-3">
                  <span class="opacity-60">{{ t("diag.btWindow") }}</span>
                  <span>{{ t("diag.seconds", { n: Math.round(bt.scan_window_ms / 1000) }) }}</span>
                </div>
                <div class="flex justify-between gap-3">
                  <span class="opacity-60">{{ t("diag.btLastScan") }}</span>
                  <span>{{ fmtTs(bt.last_scan_ts) }}</span>
                </div>
                <div class="flex justify-between gap-3">
                  <span class="opacity-60">&nbsp;</span>
                  <span>{{ t("diag.btScanResult", { total: bt.last_scan_total, matched: bt.last_scan_matched }) }}</span>
                </div>
                <div class="flex justify-between gap-3">
                  <span class="opacity-60">{{ t("diag.btPeers") }}</span>
                  <span>{{ bt.peers }}</span>
                </div>
                <div class="flex justify-between gap-3">
                  <span class="opacity-60">{{ t("diag.btBackoff") }}</span>
                  <span>{{ bt.backoff.length }}</span>
                </div>
              </div>
            </div>
          </div>
        </section>

        <!-- ② 候选链路：网卡 + 蓝牙同一张表，按 kind 各自渲染 -->
        <section>
          <h4 class="mb-1.5 font-semibold text-body">{{ t("diag.candidates") }}</h4>
          <div class="space-y-1">
            <div
              v-for="c in diag.candidates"
              :key="c.kind + c.name + c.ip"
              class="flex items-start gap-2 rounded-[var(--gosslan-radius-md)] border px-2.5 py-2"
              :class="c.selected
                ? 'border-[var(--gosslan-primary)] bg-[var(--gosslan-primary-light)]'
                : 'border-[var(--gosslan-border)]'"
            >
              <Icon :name="iconFor(c.kind)" class="mt-0.5 h-3.5 w-3.5 shrink-0 opacity-70" />
              <div class="min-w-0 flex-1">
                <div class="flex flex-wrap items-center gap-x-2 gap-y-0.5">
                  <span class="font-medium">{{ c.name }}</span>
                  <span class="rounded-full bg-[var(--gosslan-hover)] px-1.5 py-0.5 text-micro text-[var(--gosslan-text-2)]">
                    {{ c.kind === "bluetooth" ? t("diag.kindBt") : t("diag.kindLan") }}
                  </span>
                  <span v-if="c.selected" class="text-micro font-medium text-[var(--gosslan-accent-ink)]">
                    {{ t("diag.chosen") }}
                  </span>
                </div>
                <div class="mt-0.5 break-all font-mono text-caption text-[var(--gosslan-text-2)]">
                  <template v-if="c.kind === 'bluetooth'">{{ c.detail }}</template>
                  <template v-else>
                    {{ c.ip }}
                    · {{ t("diag.broadcast") }} {{ c.broadcast || "-" }}
                    · {{ t("diag.score", { n: c.score }) }}
                    <template v-if="c.is_rfc1918"> · {{ t("diag.privateNet") }}</template>
                    <template v-if="c.is_virtual"> · {{ t("diag.virtual") }}</template>
                  </template>
                </div>
              </div>
            </div>
          </div>
        </section>

        <!-- ③ 局域网发现（局域网没开就不占地方，明确说清"不影响蓝牙"） -->
        <section>
          <h4 class="mb-1.5 font-semibold text-body">{{ t("diag.discovery") }}</h4>
          <div v-if="lanOn" class="space-y-0.5">
            <div class="flex justify-between gap-3">
              <span class="opacity-60">{{ t("diag.broadcastTarget") }}</span>
              <span class="truncate font-mono" :title="diag.broadcast_target">{{ diag.broadcast_target || "-" }}</span>
            </div>
            <div class="flex justify-between gap-3">
              <span class="opacity-60">{{ t("diag.multicastGroup") }}</span>
              <span class="truncate font-mono" :title="diag.multicast_group">{{ diag.multicast_group || "-" }}</span>
            </div>
            <div class="flex justify-between gap-3">
              <span class="opacity-60">multicast_if：</span>
              <span
                class="truncate font-mono"
                :title="diag.multicast_if_result"
                :class="diag.multicast_if_result.startsWith('ok') || diag.multicast_if_result === 'not_set'
                  ? ''
                  : 'text-[var(--gosslan-danger-ink)]'"
              >
                {{ diag.multicast_if_result || "-" }}
              </span>
            </div>
            <div class="flex justify-between gap-3">
              <span class="opacity-60">join_multicast：</span>
              <span
                class="truncate font-mono"
                :title="diag.multicast_join_result"
                :class="diag.multicast_join_result.startsWith('ok') ? '' : 'text-[var(--gosslan-danger-ink)]'"
              >
                {{ diag.multicast_join_result || "-" }}
              </span>
            </div>
          </div>
          <p v-else class="opacity-50">{{ t("diag.lanOff") }}</p>
        </section>

        <!-- ④ 蓝牙失败退避明细（"为什么这一轮没拨它"的唯一可查之处） -->
        <section v-if="bt?.feature_compiled">
          <h4 class="mb-1.5 font-semibold text-body">
            {{ t("diag.btBackoffList", { n: bt.backoff.length }) }}
          </h4>
          <p v-if="bt.backoff.length === 0" class="opacity-50">{{ t("diag.btBackoffEmpty") }}</p>
          <div v-else class="space-y-0.5 font-mono text-caption">
            <div v-for="b in bt.backoff" :key="b.id" class="flex gap-3">
              <span class="min-w-0 flex-1 truncate opacity-70" :title="b.id">{{ b.id }}</span>
              <span class="shrink-0">{{ t("diag.btBackoffItem", { n: b.failures, s: Math.round(b.remaining_ms / 1000) }) }}</span>
            </div>
          </div>
          <div v-if="bt.no_dial > 0" class="mt-1 opacity-60">
            {{ t("diag.btNoDial") }}{{ bt.no_dial }}
          </div>
        </section>

        <!-- ⑤ 版本互通：跨版本问题时第一眼要看"谁老、谁根本没报版本" -->
        <section>
          <h4 class="mb-1.5 font-semibold text-body">{{ t("diag.versions") }}</h4>
          <div class="opacity-70">
            {{ t("diag.localVersion", { p: diag.protocol_version, a: diag.app_version }) }}
          </div>
          <p v-if="diag.peer_versions.length === 0" class="mt-1 opacity-50">
            {{ t("diag.peerVersionsEmpty") }}
          </p>
          <div v-else class="mt-1 space-y-0.5 font-mono text-caption">
            <div v-for="p in diag.peer_versions" :key="p.device_id" class="flex gap-3">
              <span class="min-w-0 flex-1 truncate opacity-70" :title="p.device_id">
                {{ peerLabel(p) }}
              </span>
              <span
                class="shrink-0"
                :class="peerIsNewer(p) ? 'text-[var(--gosslan-danger-ink)]' : ''"
              >
                {{ peerVersionText(p) }}
                <template v-if="peerIsNewer(p)"> · {{ t("diag.peerNewer") }}</template>
              </span>
            </div>
          </div>
        </section>

        <!-- ⑥ 连接活性：按连接两列各说各话（写出成功 ≠ 读到帧），排查"对端整段没帧"这一类的第一现场 -->
        <section>
          <h4 class="mb-1.5 font-semibold text-body">{{ t("diag.connHealth") }}</h4>
          <p class="mb-1 opacity-60">{{ t("diag.connHealthHint") }}</p>
          <p v-if="diag.conn_health.length === 0" class="opacity-50">
            {{ t("diag.connHealthEmpty") }}
          </p>
          <div v-else class="space-y-1 font-mono text-caption">
            <div
              v-for="c in diag.conn_health"
              :key="c.conn_id"
              class="flex flex-wrap items-baseline gap-x-3 gap-y-0.5"
            >
              <span class="min-w-0 flex-1 truncate opacity-70" :title="c.conn_id">
                {{ c.device_id }} · {{ c.path_kind }} {{ c.endpoint }}
              </span>
              <span class="shrink-0" :title="String(c.last_write_seen_ms)">
                {{ t("diag.connWrite") }} {{ ageText(c.write_age_ms) }}
              </span>
              <span
                class="shrink-0"
                :class="c.read_age_ms === null ? 'text-[var(--gosslan-danger-ink)]' : ''"
                :title="String(c.last_read_seen_ms)"
              >
                {{ t("diag.connRead") }} {{ ageText(c.read_age_ms) }}
              </span>
              <span
                class="shrink-0"
                :class="c.healthy ? 'text-[var(--gosslan-success-ink)]' : 'text-[var(--gosslan-danger-ink)]'"
              >
                {{ c.healthy ? t("diag.connHealthy") : t("diag.connUnhealthy") }}
              </span>
            </div>
          </div>
        </section>

        <!-- ⑦ 群文件投递诊断（10-22 审计 R-28 / D-3）：后端一直有 emit，前端此前没人接 ⇒
             界面上只有「K 人失败」这个数，原因永远看不到。 -->
        <section>
          <h4 class="mb-1.5 font-semibold text-body">{{ t("diag.groupFileLog") }}</h4>
          <p v-if="chat.groupFileDiag.length === 0" class="opacity-50">
            {{ t("diag.groupFileLogEmpty") }}
          </p>
          <div v-else class="mt-1 space-y-0.5 font-mono text-caption">
            <div v-for="(d, i) in chat.groupFileDiag" :key="`${d.ts}-${i}`" class="flex gap-3">
              <span class="shrink-0 opacity-60">{{ fmtClock(d.ts) }}</span>
              <span class="min-w-0 flex-1 break-all">{{ d.line }}</span>
            </div>
          </div>
        </section>

        <!-- ⑧ 运行时队列与 DB 锁（10-22 审计 R-30 / D-16）：这几项后端一直算得出来，
             此前只活在 `RUNTIME_SNAPSHOT` 那行日志里 ⇒ 用户说"卡住了"时界面零入口，
             分不清是队列积压、链路没了还是 db 在排队。按需读一次，不轮询。 -->
        <section>
          <h4 class="mb-1.5 font-semibold text-body">{{ t("diag.runtime") }}</h4>
          <p v-if="!runtime" class="opacity-50">{{ t("diag.runtimeUnavailable") }}</p>
          <dl v-else class="grid grid-cols-[1fr_auto] gap-x-4 gap-y-0.5 text-caption">
            <dt class="opacity-70">{{ t("diag.rtSending") }}</dt>
            <dd class="text-right tabular-nums">{{ rtCount(runtime.sendingMsgs) }}</dd>
            <dt class="opacity-70">{{ t("diag.rtOutbox") }}</dt>
            <dd class="text-right tabular-nums">{{ rtCount(runtime.outbox) }}</dd>
            <dt class="opacity-70">{{ t("diag.rtGroupOutbox") }}</dt>
            <dd class="text-right tabular-nums">{{ rtCount(runtime.groupOutbox) }}</dd>
            <dt class="opacity-70">{{ t("diag.rtFileOutbox") }}</dt>
            <dd class="text-right tabular-nums">{{ rtCount(runtime.fileOutbox) }}</dd>
            <dt class="opacity-70">{{ t("diag.rtLinks") }}</dt>
            <dd class="text-right tabular-nums">{{ rtCount(runtime.links) }}</dd>
            <dt class="opacity-70">{{ t("diag.rtPeers") }}</dt>
            <dd class="text-right tabular-nums">{{ rtCount(runtime.peers) }}</dd>
            <dt class="opacity-70">{{ t("diag.rtWindows") }}</dt>
            <dd class="text-right tabular-nums">
              {{ t("diag.rtHidden", { n: runtime.hiddenWindows }) }} / {{ runtime.windows }}
            </dd>
            <!-- 在飞"等点击"线程 / 上限（审计 R-08）：贴上限说明用户的通知正在积压，
                 到顶后新通知仍会发、只是不再挂线程等点击跳转。 -->
            <dt class="opacity-70">{{ t("diag.rtNotifyWaiters") }}</dt>
            <dd class="text-right tabular-nums">
              {{ runtime.notifyWaiters }} / {{ runtime.notifyWaitersMax }}
            </dd>
            <!-- 安卓后台连接的前台服务（ADR-0022）：这一族的失效**全是静默的**
                 （类型被系统拒 / 后台启动被拒 / 桥没接上），症状都只是"锁屏后收不到消息"。
                 桌面 `background` 是 null ⇒ 整行不出现，而不是显示一个假的"未运行"。 -->
            <template v-if="runtime.background">
              <dt class="opacity-70">{{ t("diag.rtBackground") }}</dt>
              <dd class="text-right">{{ bgServiceText(runtime.background) }}</dd>
              <template v-if="runtime.background.lastError">
                <dt class="opacity-70">{{ t("diag.rtBgError") }}</dt>
                <dd class="text-right font-mono">{{ runtime.background.lastError }}</dd>
              </template>
            </template>
          </dl>
          <!-- 慢持锁那行由后端锁观测的唯一读者留档；没有 = 本轮确实没出现过 ≥阈值的持锁。 -->
          <p
            v-if="runtime?.dbHoldNote"
            class="mt-1 font-mono text-caption text-[var(--gosslan-danger-ink)]"
          >
            {{ runtime.dbHoldNote }}
          </p>
          <p v-else-if="runtime" class="mt-1 opacity-50">{{ t("diag.rtNoSlowHold") }}</p>
        </section>

        <!-- ⑨ 群任务责任模型：灰度开关（本机）+ 通知/提醒计数（S6）。
             计数只在本进程内累计、重启清零；不记任务正文，可安全截图。 -->
        <section>
          <h4 class="mb-1.5 font-semibold text-body">{{ t("diag.taskRedesign") }}</h4>
          <div class="mb-2 flex items-center justify-between gap-3">
            <span class="opacity-70">{{ t("diag.taskRedesignSwitch") }}</span>
            <button
              type="button"
              class="rounded-full px-2.5 py-0.5 text-caption font-medium transition"
              :class="app.taskRedesignEnabled
                ? 'bg-[var(--gosslan-success-soft)] text-[var(--gosslan-success-ink)]'
                : 'bg-[var(--gosslan-hover)] text-[var(--gosslan-text-2)]'"
              @click="app.setTaskRedesignEnabled(!app.taskRedesignEnabled)"
            >
              {{ app.taskRedesignEnabled ? t("diag.taskRedesignOn") : t("diag.taskRedesignOff") }}
            </button>
          </div>
          <dl class="grid grid-cols-[1fr_auto] gap-x-4 gap-y-0.5 text-caption">
            <dt class="opacity-70">{{ t("diag.taskDiagEventsNotified") }}</dt>
            <dd class="text-right tabular-nums">{{ chat.taskDiag.eventsNotified }}</dd>
            <dt class="opacity-70">{{ t("diag.taskDiagEventsDeduped") }}</dt>
            <dd class="text-right tabular-nums">{{ chat.taskDiag.eventsDeduped }}</dd>
            <dt class="opacity-70">{{ t("diag.taskDiagEventsStale") }}</dt>
            <dd class="text-right tabular-nums">{{ chat.taskDiag.eventsStaleSkipped }}</dd>
            <dt class="opacity-70">{{ t("diag.taskDiagRemindersSent") }}</dt>
            <dd class="text-right tabular-nums">{{ chat.taskDiag.remindersSent }}</dd>
            <dt class="opacity-70">{{ t("diag.taskDiagRemindersGrouped") }}</dt>
            <dd class="text-right tabular-nums">{{ chat.taskDiag.remindersGrouped }}</dd>
            <dt class="opacity-70">{{ t("diag.taskDiagRemindersDnd") }}</dt>
            <dd class="text-right tabular-nums">{{ chat.taskDiag.remindersSkippedDnd }}</dd>
            <dt class="opacity-70">{{ t("diag.taskDiagRemindersViewing") }}</dt>
            <dd class="text-right tabular-nums">{{ chat.taskDiag.remindersSkippedViewing }}</dd>
          </dl>
        </section>
      </template>

      <!-- 三态同一出口：这两格此前是本文件里唯一手写的加载块与错误块（错误文案自带
           "读取失败"前缀，所以整句进 title，不再拆 detail，避免同一句话出现两次）。 -->
      <StateBlock v-else-if="loading" compact kind="loading" :title="t('diag.loading')" />
      <StateBlock
        v-else-if="loadError"
        compact
        kind="error"
        :title="loadError"
        :retry-label="t('common.retry')"
        @retry="refresh"
      />

    </div>
  </BaseModal>
</template>
