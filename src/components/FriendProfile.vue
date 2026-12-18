<script setup lang="ts">
import Icon from "@/components/ui/Icon.vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
/**
 * 好友资料页（用户 2026-09-12 晚 #14：「用户详情页的样式也参考微信。信息还是现有的」）。
 *
 * 微信 macOS 的资料页结构：顶部头像 + 昵称（+ 状态徽标），紧跟着几行**小字段**
 * （微信号 / 地区这类）；下面按分组罗列（朋友资料 / 更多信息），
 * 最底部是**图标在上、文字在下**的动作按钮（发消息 / 语音聊天 / 视频聊天）。
 * 这里照这个结构重排，但**字段沿用本应用现有的**（设备 ID / 安全码 / IP / 端口 / E2EE）——
 * 通信工具的身份核对面是公钥派生的安全码，不是微信号，凭空照搬反而误导。
 */
import { api } from "@/api";
import type { LinkState } from "@/types";
import { t } from "@/i18n";
import {
  addressText,
  deviceTypeKey,
  linkLabelKey,
  linkLabelParams,
} from "@/utils/peerConnectionInfo";
import { computed, ref, watch } from "vue";
import { useRouter } from "vue-router";
import { pushRoute } from "@/router/navigation";
import { useAppStore } from "@/stores/useAppStore";
import { useStableValue } from "@/composables/useStableValue";
import { selfFriendOf } from "@/utils/selfChat";
import { readSafetyVerified, writeSafetyVerified, trimSafetyVerified } from "@/utils/safetyVerification";
import { safeStorageBackend } from "@/utils/safeStorage";
import { fmtDateTime } from "@/utils/time";
import { useChatStore } from "@/stores/useChatStore";
import { useClipboard } from "@/composables/useClipboard";
import { detailText } from "@/composables/useErrorText";
import BaseModal from "@/components/BaseModal.vue";
import BackArrow from "@/components/ui/BackArrow.vue";
import DangerBtn from "@/components/ui/DangerBtn.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
import type { ProfileTarget } from "@/types";
import AvatarBox from "@/components/ui/AvatarBox.vue";

const props = defineProps<{ friend: ProfileTarget }>();
const emit = defineEmits<{
  (e: "send-message", id: string): void;
  (e: "remove", f: ProfileTarget): void;
}>();

const app = useAppStore();
const router = useRouter();

/** 返回来源页；桌面端与移动端同一套（修 D-B：桌面资料页不再无路可退）。 */
function goBack() {
  app.setMobileView("list");
  const state = window.history.state as { back?: string | null } | null;
  if (state?.back) router.back();
  else void pushRoute(router, { name: "contacts" });
}
const chat = useChatStore();
const isFriend = computed(() => props.friend.isFriend);
const isSelf = computed(() => props.friend.device_id === app.device?.device_id);
const incomingRequest = computed(() => chat.pendingRequests.find((request) => request.from === props.friend.device_id) ?? null);
const outgoingRequest = computed(() => chat.outgoingRequests.find((request) => request.peer_id === props.friend.device_id) ?? null);
const relationBusy = ref(false);
const relationError = ref("");
let relationActionId = 0;
watch(
  () => props.friend.device_id,
  () => {
    relationActionId += 1;
    relationBusy.value = false;
    relationError.value = "";
  },
);

async function runRelationAction(action: () => Promise<void>) {
  if (relationBusy.value) return;
  const actionId = ++relationActionId;
  relationBusy.value = true;
  relationError.value = "";
  try {
    await action();
  } catch (error) {
    if (actionId === relationActionId) relationError.value = detailText(error);
    app.toastError(error, t("common.operationFail"));
  } finally {
    if (actionId === relationActionId) relationBusy.value = false;
  }
}

function addFriend() {
  void runRelationAction(async () => {
    await chat.sendFriendRequest(props.friend.device_id);
    app.toast(t("friend.add.toast.sent"), "success");
  });
}

function acceptRequest() {
  void runRelationAction(async () => {
    await chat.respondRequest(props.friend.device_id, true);
    app.toast(t("friend.add.toast.accepted"), "success");
  });
}

function rejectRequest() {
  void runRelationAction(async () => {
    await chat.respondRequest(props.friend.device_id, false);
    app.toast(t("friend.add.toast.rejected"), "success");
  });
}

function cancelRequest() {
  void runRelationAction(async () => {
    await chat.cancelFriendRequest(props.friend.device_id);
    app.toast(t("friend.add.toast.withdrawn"), "success");
  });
}

function restartRequest() {
  void runRelationAction(async () => {
    await chat.removeOutgoingRequest(props.friend.device_id, true);
    app.toast(t("friend.request.resendToast"), "success");
  });
}
/**
 * 资料页的**实时视图**。
 *
 * ## 为什么不再直接拿 `props.friend` 渲染（2026-12-02）
 * `props.friend` 是进页面那一刻的快照（`{...friend}`），而节点表每 300ms 推一次。
 * 原来靠"父层每次重算一个新对象"来刷新在线状态 ⇒ 每次心跳都整页重绘，用户看到的是闪烁。
 * 现在身份仍来自 props（路由决定看谁），**会变的展示字段按 device_id 从 store 现取**：
 *
 * · `friends[]` 的引用稳定、`online` 是就地更新 ⇒ 只有在线位真变化才触发重绘；
 * · `peers` 每拍换引用 —— 它只喂给下面的稳定窗口，**不进渲染依赖**，所以不引起重绘。
 */
const friendRow = computed(
  () => chat.friends.find((item) => item.device_id === props.friend.device_id) ?? null,
);
const peerRow = computed(
  () => chat.peers.find((item) => item.device_id === props.friend.device_id) ?? null,
);
const nickname = computed(() => {
  if (isSelf.value) return selfFriendOf(app.device, app.present)?.nickname ?? props.friend.nickname;
  return friendRow.value?.nickname ?? props.friend.nickname;
});
const avatar = computed(() => {
  if (isSelf.value) return selfFriendOf(app.device, app.present)?.avatar ?? props.friend.avatar;
  return friendRow.value?.avatar ?? props.friend.avatar;
});
/** 设备类型：只读好友行（引用稳定）。`peerRow` 每拍换引用，读它会让整页跟着每拍重绘。 */
const deviceType = computed(() => friendRow.value?.device_type ?? props.friend.device_type);
const appVersion = computed(() => friendRow.value?.peer_app_version ?? props.friend.peer_app_version);
const versionNewer = computed(
  () => friendRow.value?.peer_version_newer ?? props.friend.peer_version_newer,
);
/**
 * 在线状态：**上线立刻说，离线等 2 秒确认**。
 *
 * 广播丢一拍、或多路径切换的瞬间，快照里会短暂缺这个节点 ⇒ 不加区分地跟会让头像
 * 来回灰一下（用户看到的是"一直在闪"）。延迟只作用于"变离线"这一侧：
 * 真正掉线时多等 2 秒没有代价，而漏报上线会让用户以为对方不在。
 */
const onlineRaw = computed(() => {
  if (isSelf.value) return true;
  if (friendRow.value) return friendRow.value.online;
  // 非好友（附近设备 / 群成员）：在节点表里就是在线；群里本来就不掌握在线状态的，不猜。
  if (props.friend.onlineKnown === false) return false;
  return peerRow.value !== null;
});
const onlineShown = useStableValue(() => onlineRaw.value, {
  stableMs: 2000,
  signature: (value) => (value ? "1" : "0"),
  urgent: (value) => value === true,
});
/**
 * **安全码**：本机与这位好友之间那串双方一致的数字，供带外核对。
 *
 * 这里**刻意不再用「device_id 尾 8 位」**当核对码。尾码只反映对方**自称**的 ID，
 * 而 ID 在广播里是明文 —— 冒充者伪造同一个 device_id 就能得出同样的尾码，
 * 看着"对得上"却毫无防护作用，比不给还危险。
 * 安全码由双方的公钥派生，冒充者手里的密钥不同，算出来必然不同。
 *
 * `null` = 还缺对方公钥（尚未通过 Hello/announce 学到）：如实显示"暂时算不出"，
 * **不拿 device_id 凑一个**，凑出来的码在真正的攻击下会误导用户。
 */
const safetyNumber = ref<string | null>(null);
const safetyFailed = ref(false);

// ---------------- J1-4a：安全码核对标记（本机） ----------------
/**
 * 「我已与对方比对一致」的本机标记（safeStorage，不参与任何信任判断）。
 * 勾选 = 留痕（带时刻）；撤销 = 删掉。换设备/清数据后标记自然消失 ——
 * 核对这件事本来就只发生在那台设备的屏幕前。
 */
const safetyVerifiedAt = ref<number | null>(null);

function loadSafetyVerified(id: string) {
  const cache = readSafetyVerified(safeStorageBackend);
  safetyVerifiedAt.value = cache[id] ?? null;
}

function toggleSafetyVerified() {
  const id = props.friend.device_id;
  const cache = readSafetyVerified(safeStorageBackend);
  if (safetyVerifiedAt.value !== null) {
    delete cache[id];
    safetyVerifiedAt.value = null;
  } else {
    cache[id] = Date.now();
    safetyVerifiedAt.value = cache[id];
  }
  // ⚠️ 两个分支都要写回（2026-11-21 修）：撤销那条以前只 `delete cache[id]` 改内存，
  // 没落盘 ⇒ 关掉资料页再打开，「已核对」徽章照旧在 —— 而用户刚刚亲手取消了它。
  // 信任标记的失效方向必须是"取消即取消"。
  writeSafetyVerified(safeStorageBackend, trimSafetyVerified(cache) ?? cache);
}

let safetyRequestId = 0;
watch(
  () => [props.friend.device_id, props.friend.isFriend] as const,
  async ([id, friend]) => {
    const requestId = ++safetyRequestId;
    safetyNumber.value = null;
    safetyFailed.value = false;
    loadSafetyVerified(id);
    if (!friend || id === app.device?.device_id) return;
    try {
      const next = await api.getSafetyNumber(id);
      if (requestId !== safetyRequestId || props.friend.device_id !== id) return;
      safetyNumber.value = next;
    } catch {
      if (requestId !== safetyRequestId || props.friend.device_id !== id) return;
      safetyFailed.value = true;
    }
  },
  { immediate: true },
);

/** 首段（用于头部的快速一瞥）：完整 6 段太长，不适合放在小字段里。 */
const safetyFirstGroup = computed(() => safetyNumber.value?.split(" ")[0] ?? null);

const { copyContent } = useClipboard();

async function copySafetyNumber() {
  if (!safetyNumber.value) return;
  await copyContent("safety", safetyNumber.value);
  app.toast(t("friend.profile.safetyCopied"), "success");
}
/** 中继跳数：与聊天头部那颗链路徽标**同一来源**（`get_conv_link`），不另造一份。 */
const convLink = ref<LinkState | null>(null);
let convLinkRequestId = 0;
watch(
  () => [props.friend.device_id, props.friend.isFriend] as const,
  async ([id, friend]) => {
    const requestId = ++convLinkRequestId;
    if (!friend || !id) {
      convLink.value = null;
      return;
    }
    const next = await api.getConvLink(id).catch(() => null);
    if (requestId !== convLinkRequestId || props.friend.device_id !== id) return;
    convLink.value = next;
  },
  { immediate: true },
);
/**
 * 连接信息的稳定窗口（用户 2026-12-02 拍板 2–3 秒）。
 *
 * 多路径并存时后端按「局域网 > 跨网段 > 中继 > 蓝牙」重算最佳链路，值本身是离散状态；
 * 每 300ms 跟着快照换，就是那一行字在两种连接方式之间来回跳（用户读成"页面在闪"）。
 * 这里只让**连续成立 2.5 秒**的组合进界面 —— 真断链也只是晚 2.5 秒说，不会说错。
 */
const linkSnapshot = computed(() => {
  const peer = peerRow.value;
  return {
    link: peer?.link ?? convLink.value?.path ?? null,
    ip: peer?.ip ?? null,
    tcp_port: peer?.tcp_port ?? null,
    hop: convLink.value?.hop ?? 0,
  };
});
const stableLink = useStableValue(() => linkSnapshot.value, {
  stableMs: 2500,
  signature: (value) =>
    `${value.link ?? ""}|${value.ip ?? ""}|${value.tcp_port ?? ""}|${value.hop}`,
  // 首次建链（未知 → 已知）立即显示；之后的链路切换才走窗口。
  urgent: (value, previous) => previous.link === null && value.link !== null,
});
/** 连接信息：**按链路类型说各自的事实**（见 utils/peerConnectionInfo.ts 的约定）。 */
const linkInfo = computed(() => ({
  ...stableLink.value,
  online: onlineShown.value,
  device_type: deviceType.value,
}));
/** 头部那行"怎么连上他"：蓝牙说"蓝牙直连"，局域网给 ip:port，中继说"经 N 跳"。 */
const address = computed(() => {
  const info = linkInfo.value;
  const label = t(linkLabelKey(info), linkLabelParams(info));
  const addr = addressText(info);
  return addr ? `${label} · ${addr}` : label;
});
/** 地址行：蓝牙/中继**不显示**（蓝牙上没有 IP，中继没有直连地址）。 */
const addressLine = computed(() => addressText(linkInfo.value));

const confirmRemove = ref(false);
</script>

<template>
  <div class="flex h-full flex-col bg-[var(--gosslan-chat)]">
    <!-- 返回条：资料页占据整个内容区，**桌面端也必须有显式返回入口**（修 D-B） -->
    <div
      class="flex items-center gap-2 border-b border-[var(--gosslan-divider)] bg-[var(--gosslan-chat)] px-2"
      :style="{ height: 'var(--gosslan-header-h)' }"
    >
      <button
        class="tap-safe flex h-8 w-8 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
        :title="t('common.back')" :aria-label="t('common.back')"
        @click="goBack"
      >
        <BackArrow />
      </button>
      <span class="truncate text-title font-semibold text-[var(--gosslan-text)]" :title="nickname">{{ nickname }}</span>
    </div>

    <OverlayScroll class="gosslan-scroll flex-1 py-6">
      <div class="mx-auto w-full max-w-[560px]">
        <!-- Apple 联系人式头部：居中大头像 + 姓名 + 在线/连接信息，主操作「发消息」紧随其下。 -->
        <div class="flex flex-col items-center px-2 pt-1 text-center">
          <div class="relative shrink-0">
            <AvatarBox
              class="h-20 w-20 shrink-0 text-2xl font-medium"
              :class="!onlineShown ? 'grayscale opacity-70' : ''"
              :id="friend.device_id"
              :src="avatar"
            />
            <span
              v-if="friend.onlineKnown"
              class="absolute bottom-1 right-1 h-3.5 w-3.5 rounded-full border-2 border-[var(--gosslan-chat)]"
              :class="onlineShown ? 'bg-[var(--gosslan-success)]' : 'bg-[var(--gosslan-status-offline)]'"
            ></span>
          </div>
          <h2 class="mt-3 max-w-full truncate text-display font-semibold text-[var(--gosslan-text)]" :title="nickname">
            {{ nickname }}
          </h2>
          <div
            v-if="friend.onlineKnown"
            class="mt-1 inline-flex items-center gap-1.5 text-caption"
            :class="onlineShown ? 'text-[var(--gosslan-success-ink)]' : 'text-[var(--gosslan-text-2)]'"
          >
            <span
              class="h-1.5 w-1.5 rounded-full"
              :class="onlineShown ? 'bg-[var(--gosslan-success)]' : 'bg-[var(--gosslan-status-offline)]'"
            ></span>
            {{ onlineShown ? t("common.online") : t("common.offline") }}
          </div>
          <!-- 连接方式 + 安全码首段（一行，完整值在下面资料卡里） -->
          <div
            v-if="isFriend && !isSelf"
            class="mt-1.5 flex max-w-full items-center gap-2 truncate text-caption leading-relaxed text-[var(--gosslan-text-2)]"
            :title="safetyFirstGroup ? `${address} · ${safetyFirstGroup}` : address"
          >
            <span class="truncate" :title="address">
              {{ t("peer.link.label") }}{{ t("common.sep.colon") }}<span class="font-mono">{{ address }}</span>
            </span>
            <span class="h-3 w-px shrink-0 bg-[var(--gosslan-divider)]"></span>
            <span class="truncate" :title="safetyNumber ?? undefined">
              {{ t("friend.profile.safetyFirst") }}{{ t("common.sep.colon") }}<span class="font-mono">{{ safetyFirstGroup ?? t("common.notSet") }}</span><span v-if="safetyFirstGroup" class="opacity-60">…</span>
            </span>
          </div>
          <PrimaryBtn
            v-if="isFriend || isSelf"
            size="large"
            shrink
            class="mt-4"
            @click="emit('send-message', friend.device_id)"
          >
            <Icon name="message-circle" class="h-4 w-4" />
            {{ t("common.sendMessage") }}
          </PrimaryBtn>
        </div>

        <!-- 单张合并卡：去掉两个 section 标题 + 收紧 py-3 → py-2.5。
             重要性排序：昵称 → 连接方式 → 设备 → 端口/IP → 安全码 → device_id → E2EE。
             原来两张卡（朋友资料 + 更多信息）共 5 行标题 + 4 条分割线 + mt-7 + mt-6，
             现在一张卡，总高度砍半。 -->
        <section class="mt-4">
          <div class="overflow-hidden rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)]">
            <!-- 昵称来源明说清楚：好友表保存的是远端昵称，不是本地另起的名字。 -->
            <div class="flex items-start justify-between gap-4 px-4 py-2.5 text-body">
              <span class="shrink-0 text-[var(--gosslan-text-2)]">{{ t("friend.profile.nickname") }}</span>
              <span class="min-w-0 break-all text-right">
                {{ nickname }}
                <span v-if="isFriend && !isSelf" class="mt-0.5 block text-meta text-[var(--gosslan-text-2)]">
                  {{ t("friend.profile.nicknameHint") }}
                </span>
              </span>
            </div>
            <div class="mx-4 h-px bg-[var(--gosslan-divider)]"></div>
            <!-- 安全码（防中间人核心，放在最上面让它显眼，但不再占两大块）。「自己」不适用 -->
            <template v-if="isFriend && !isSelf">
            <div class="flex items-start justify-between gap-3 px-4 py-2.5">
              <div class="min-w-0 flex-1">
                <div class="flex items-center gap-2">
                  <span class="text-body text-[var(--gosslan-text-2)]">{{ t("friend.profile.safety") }}</span>
                  <button
                    v-if="safetyNumber"
                    class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
                    :title="t('friend.profile.safetyCopy')" :aria-label="t('friend.profile.safetyCopy')"
                    @click="copySafetyNumber"
                  >
                    <Icon name="copy" class="h-3 w-3" />
                  </button>
                </div>
                <div
                  v-if="safetyNumber"
                  class="mt-0.5 font-mono text-emphasis tracking-wide text-[var(--gosslan-text)]"
                  :title="safetyNumber"
                >
                  {{ safetyNumber }}
                </div>
                <div v-else class="mt-0.5 text-meta text-[var(--gosslan-text-2)]">
                  {{ safetyFailed ? t("friend.profile.safetyFail") : t("friend.profile.safetyUnavailable") }}
                </div>
                <!-- J1-4a（旅程走查 2026-11-20，用户拍板）：核对标记 —— 看过、比过、留个痕。
                     纯本机记录（safeStorage），不参与任何信任判断；只有拿到安全码才显示。 -->
                <div v-if="safetyNumber" class="mt-1.5 flex items-center gap-1.5 text-caption">
                  <template v-if="safetyVerifiedAt === null">
                    <button
                      class="tap-safe text-[var(--gosslan-text-2)] underline-offset-2 transition hover:text-[var(--gosslan-text)] hover:underline"
                      :title="t('friend.profile.safetyVerifiedHint')"
                      @click="toggleSafetyVerified"
                    >
                      {{ t("friend.profile.safetyVerifyBtn") }}
                    </button>
                  </template>
                  <template v-else>
                    <span
                      class="flex items-center gap-0.5 text-[var(--gosslan-accent-ink)]"
                      :title="t('friend.profile.safetyVerifiedHint')"
                    >
                      <Icon name="check-circle2" class="h-3 w-3" />
                      {{ t("friend.profile.safetyVerifiedAt", { date: fmtDateTime(safetyVerifiedAt) }) }}
                    </span>
                    <button
                      class="tap-safe text-[var(--gosslan-text-2)] underline-offset-2 transition hover:underline"
                      :aria-label="t('common.undo')"
                      @click="toggleSafetyVerified"
                    >
                      {{ t("common.undo") }}
                    </button>
                  </template>
                </div>
              </div>
            </div>
            <!-- 分隔线属于安全码行：只有安全码真的渲染了才画它。
                 放到 template 外会让「自己/非好友」在昵称分隔线下再叠一条 h-px，视觉变 2px。 -->
            <div class="mx-4 h-px bg-[var(--gosslan-divider)]"></div>
            </template>
            <div class="flex items-center justify-between gap-4 px-4 py-2.5 text-body">
              <span class="shrink-0 text-[var(--gosslan-text-2)]">{{ t("friend.profile.deviceType") }}</span>
              <span>{{ t(deviceTypeKey(deviceType)) }}</span>
            </div>
            <!-- 版本行：只在"知道点什么"时出现。老实例（两个字段都没报）整行不显示 ——
                 不猜版本、也不用"未知"占位糊一面墙。 -->
            <template v-if="appVersion || versionNewer">
              <div class="mx-4 h-px bg-[var(--gosslan-divider)]"></div>
              <div class="flex items-start justify-between gap-4 px-4 py-2.5 text-body">
                <span class="shrink-0 text-[var(--gosslan-text-2)]">{{ t("friend.profile.version") }}</span>
                <span class="text-right">
                  <span>{{ appVersion || t("friend.profile.versionUnknown") }}</span>
                  <!-- 这才是 INV-P24 要的"可解释状态"：说清差异、说清该升级哪一台 -->
                  <span
                    v-if="versionNewer"
                    class="mt-0.5 block text-meta text-[var(--gosslan-warning-text-ink)]"
                  >
                    {{ t("friend.profile.versionNewerHint") }}
                  </span>
                </span>
              </div>
            </template>
            <template v-if="addressLine">
              <div class="mx-4 h-px bg-[var(--gosslan-divider)]"></div>
              <div class="flex items-center justify-between gap-4 px-4 py-2.5 text-body">
                <span class="shrink-0 text-[var(--gosslan-text-2)]">{{ t("friend.profile.ip") }}</span>
                <span class="truncate font-mono text-meta gosslan-selectable cursor-text" :title="addressLine">{{ addressLine }}</span>
              </div>
            </template>
            <template v-if="linkInfo.tcp_port">
              <div class="mx-4 h-px bg-[var(--gosslan-divider)]"></div>
              <div class="flex items-center justify-between gap-4 px-4 py-2.5 text-body">
                <span class="shrink-0 text-[var(--gosslan-text-2)]">{{ t("friend.profile.port") }}</span>
                <span class="font-mono text-meta">{{ linkInfo.tcp_port }}</span>
              </div>
            </template>
            <div class="mx-4 h-px bg-[var(--gosslan-divider)]"></div>
            <div class="flex items-start justify-between gap-4 px-4 py-2.5 text-body">
              <span class="shrink-0 pt-0.5 text-[var(--gosslan-text-2)]">{{ t("friend.profile.deviceId") }}</span>
              <span class="break-all text-right font-mono text-meta gosslan-selectable cursor-text">{{ friend.device_id }}</span>
            </div>
            <template v-if="isFriend">
            <div class="mx-4 h-px bg-[var(--gosslan-divider)]"></div>
            <div class="flex items-center justify-between gap-4 px-4 py-2.5 text-body">
              <span class="shrink-0 text-[var(--gosslan-text-2)]">{{ t("friend.profile.e2ee") }}</span>
              <span class="text-right text-meta text-[var(--gosslan-success-ink)]">{{ t("friend.profile.e2eeOn") }}</span>
            </div>
            </template>
          </div>
        </section>

        <section v-if="!isFriend && friend.commonGroups.length" class="mt-4">
          <div class="overflow-hidden rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)]">
            <div class="px-4 py-2.5">
              <div class="text-body text-[var(--gosslan-text)]">{{ t("friend.profile.commonGroups") }}</div>
              <div class="mt-0.5 text-meta text-[var(--gosslan-text-2)]">{{ t("friend.profile.commonGroupsHint") }}</div>
              <div class="mt-2 flex flex-wrap gap-1.5">
                <span
                  v-for="group in friend.commonGroups"
                  :key="group.id"
                  class="rounded-full bg-[var(--gosslan-hover)] px-2 py-1 text-meta text-[var(--gosslan-text-2)]"
                >
                  {{ group.name }}
                </span>
              </div>
            </div>
          </div>
        </section>

        <section v-if="!isFriend && !isSelf" class="mt-4">
          <div class="rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)] p-4">
            <p v-if="incomingRequest" class="text-body text-[var(--gosslan-text)]">{{ t("friend.request.wantsToAdd") }}</p>
            <p v-else-if="outgoingRequest?.status === 'waiting'" class="text-body text-[var(--gosslan-text-2)]">{{ t("friend.request.waiting") }}</p>
            <p v-else-if="outgoingRequest?.status === 'withdrawn'" class="text-body text-[var(--gosslan-text-2)]">{{ t("friend.request.withdrawn") }}</p>
            <p v-else class="text-body text-[var(--gosslan-text-2)]">{{ t("friend.profile.nonFriendHint") }}</p>
            <p v-if="relationError" class="mt-2 text-meta text-[var(--gosslan-danger-ink)]">{{ relationError }}</p>
            <div class="mt-3 flex flex-wrap justify-center gap-2">
              <template v-if="incomingRequest">
                <PrimaryBtn size="large" :disabled="relationBusy" @click="acceptRequest">{{ t("common.agree") }}</PrimaryBtn>
                <SecondaryBtn size="large" :disabled="relationBusy" @click="rejectRequest">{{ t("common.reject") }}</SecondaryBtn>
              </template>
              <template v-else-if="outgoingRequest?.status === 'waiting'">
                <SecondaryBtn size="large" :disabled="relationBusy" @click="cancelRequest">{{ t("friend.request.cancel") }}</SecondaryBtn>
              </template>
              <template v-else-if="outgoingRequest?.status === 'withdrawn'">
                <PrimaryBtn size="large" :disabled="relationBusy" @click="restartRequest">{{ t("friend.add.addAgain") }}</PrimaryBtn>
              </template>
              <PrimaryBtn v-else size="large" :disabled="relationBusy" @click="addFriend">{{ t("friend.add.add") }}</PrimaryBtn>
            </div>
          </div>
        </section>

        <!-- 破坏性操作独立成组（Apple 设置/联系人标准）：不放在头部抢主操作，居中一行红字。 -->
        <div v-if="isFriend && !isSelf" class="mt-4 pb-4">
          <div class="overflow-hidden rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] bg-[var(--gosslan-panel)]">
            <button
              class="tap-safe flex min-h-11 w-full items-center justify-center gap-1.5 px-4 py-2.5 text-body font-medium text-[var(--gosslan-danger-ink)] transition hover:bg-[var(--gosslan-danger-soft)]"
              @click="confirmRemove = true"
            >
              <Icon name="user-minus" class="h-4 w-4" />
              {{ t("common.deleteFriend") }}
            </button>
          </div>
        </div>
      </div>
    </OverlayScroll>

    <!-- 删除好友二次确认 -->
    <BaseModal v-if="isFriend" :open="confirmRemove" :title="t('friend.remove.title')" @close="confirmRemove = false">
      <div class="space-y-3">
        <p class="text-body">
          {{ t("friend.remove.bodyPrefix") }}<span class="font-medium text-[var(--gosslan-danger-ink)]">{{ nickname }}</span>{{ t("friend.remove.bodySuffix") }}
        </p>
        <ul class="space-y-1 text-meta text-[var(--gosslan-text-2)]">
          <li>· {{ t("friend.remove.item1") }}</li>
          <li>· {{ t("friend.remove.item2") }}</li>
        </ul>
      </div>
      <template #footer>
        <div class="flex justify-end gap-2">
          <SecondaryBtn size="large" @click="confirmRemove = false">
            {{ t("common.cancel") }}
          </SecondaryBtn>
          <DangerBtn size="large" @click="confirmRemove = false; emit('remove', friend)">
            {{ t("common.delete") }}
          </DangerBtn>
        </div>
      </template>
    </BaseModal>
  </div>
</template>
