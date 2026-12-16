<script setup lang="ts">
/**
 * 设置 → 第三方接入：已授权的外部应用清单 + 逐项撤销（Phase 2）。
 * 后端只回公钥面（无密钥）；撤销置本地撤销态，服务端解绑仍由 RP 账号页负责。
 */
import { computed, onMounted, ref } from "vue";
import DangerBtn from "@/components/ui/DangerBtn.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
import ConfirmDialog from "@/components/ui/ConfirmDialog.vue";
import SettingsGroup from "@/components/settings/SettingsGroup.vue";
import { useDeviceAuthStore } from "@/stores/useDeviceAuthStore";
import { useAppStore } from "@/stores/useAppStore";
import { useImeEnterGuard } from "@/composables/useImeEnterGuard";
import { deviceAuthStatusKey } from "@/utils/deviceAuth";
import { t } from "@/i18n";

const store = useDeviceAuthStore();
const app = useAppStore();
const ime = useImeEnterGuard();
const linkDraft = ref("");
const linking = ref(false);

/** 破坏性操作（撤销/移除）统一走确认弹窗，替代原来的「再点一次文字变问号」内联确认。 */
const confirmAction = ref<{
  kind: "revoke" | "remove";
  rpOrigin: string;
  clientId: string;
  name: string;
} | null>(null);
const confirmBusy = ref(false);
const confirmTitle = computed(() =>
  confirmAction.value?.kind === "revoke"
    ? t("deviceAuth.revokeConfirmTitle", { name: confirmAction.value.name })
    : t("deviceAuth.removeConfirmTitle", { name: confirmAction.value?.name ?? "" }),
);
const confirmBody = computed(() =>
  confirmAction.value?.kind === "revoke"
    ? t("deviceAuth.revokeConfirmBody")
    : t("deviceAuth.removeConfirm"),
);
const confirmLabel = computed(() =>
  confirmAction.value?.kind === "revoke" ? t("deviceAuth.revoke") : t("deviceAuth.remove"),
);

onMounted(() => {
  void store.loadBindings().catch((e) => app.toastError(e, t("deviceAuth.appsLoadFail")));
});

/** 手动粘贴授权链接（浏览器未交接深链时的兜底）；后端校验后弹强制确认页。 */
async function onHandleLink() {
  const url = linkDraft.value.trim();
  if (!url || linking.value) return;
  linking.value = true;
  try {
    await store.handleLink(url);
    linkDraft.value = "";
  } catch (e) {
    app.toastError(e, t("deviceAuth.linkFail"));
  } finally {
    linking.value = false;
  }
}

/**
 * 撤销：本地立即生效，随后尽力通知 RP。
 *
 * 结局要分开说 —— 尤其「本机已撤销、但没通知到对方」：
 * 对方服务端可能还认这把公钥，只说"已撤销"会骗用户以为彻底解绑了。
 *
 * `wasRevoked` = 这一行本来就是撤销态 ⇒ 这是「重发通知」，不是新的撤销。
 */
async function onRevoke(rpOrigin: string, clientId: string, wasRevoked = false) {
  try {
    const out = await store.revoke(rpOrigin, clientId);
    if (!out.revoked) {
      app.toast(t("deviceAuth.revokeNotFound"), "info");
      return;
    }
    if (!out.rpNotified) {
      app.toast(t("deviceAuth.revokeLocalOnly"), "info");
      return;
    }
    app.toast(t(wasRevoked ? "deviceAuth.revokeRenotified" : "deviceAuth.revoked"), "success");
  } catch (e) {
    app.toastError(e, t("deviceAuth.revokeFail"));
  }
}

/** 移除：确认后从本机删除绑定记录（幂等结果区分「已删除」与「本机没有该记录」）。 */
async function performRemove(rpOrigin: string, clientId: string) {
  try {
    const removed = await store.remove(rpOrigin, clientId);
    app.toast(t(removed ? "deviceAuth.removed" : "deviceAuth.revokeNotFound"), removed ? "success" : "info");
  } catch (e) {
    app.toastError(e, t("deviceAuth.removeFail"));
  }
}

function askRevoke(name: string, rpOrigin: string, clientId: string) {
  confirmAction.value = { kind: "revoke", rpOrigin, clientId, name };
}
function askRemove(name: string, rpOrigin: string, clientId: string) {
  confirmAction.value = { kind: "remove", rpOrigin, clientId, name };
}
async function runConfirmAction() {
  const action = confirmAction.value;
  if (!action || confirmBusy.value) return;
  confirmBusy.value = true;
  try {
    if (action.kind === "revoke") await onRevoke(action.rpOrigin, action.clientId);
    else await performRemove(action.rpOrigin, action.clientId);
  } finally {
    confirmBusy.value = false;
    confirmAction.value = null;
  }
}

function fmtTime(ms: number | null): string {
  return ms ? new Date(ms).toLocaleString() : "";
}
</script>

<template>
  <SettingsGroup :title="t('deviceAuth.appsTitle')" :footer="t('deviceAuth.appsHint')">
    <!-- 手动粘贴授权链接：浏览器没有把深链交接给 Gosslan 时的兜底入口。 -->
    <div class="settings-card-row">
      <label class="block">
        <span class="mb-1 block text-caption text-[var(--gosslan-text-2)]">{{ t("deviceAuth.linkLabel") }}</span>
        <div class="flex flex-wrap items-center gap-2">
          <input
            v-model="linkDraft"
            type="text"
            class="gosslan-selectable h-9 min-w-0 flex-1 basis-56 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-field-border)] bg-[var(--gosslan-field)] px-3 text-body outline-none transition focus:border-[var(--gosslan-primary)]"
            :placeholder="t('deviceAuth.linkPlaceholder')"
            @keydown.enter.prevent="ime.enter(onHandleLink, $event)"
            @compositionstart="ime.onStart"
            @compositionend="ime.onEnd"
          />
          <PrimaryBtn shrink :disabled="linking || !linkDraft.trim()" @click="onHandleLink">
            {{ t("deviceAuth.linkSubmit") }}
          </PrimaryBtn>
        </div>
      </label>
    </div>

    <p
      v-if="!store.bindings.length"
      class="settings-card-row border-t border-[var(--gosslan-divider)] text-meta text-[var(--gosslan-text-2)]"
    >
      {{ t("deviceAuth.appsEmpty") }}
    </p>
    <div
      v-for="b in store.bindings"
      :key="b.rp_origin + b.client_id"
      class="settings-card-row flex flex-wrap items-center gap-x-3 gap-y-2 border-t border-[var(--gosslan-divider)]"
    >
      <div class="min-w-0 flex-1 basis-48">
        <div class="truncate text-body font-medium text-[var(--gosslan-text)]" :title="b.display_name">{{ b.display_name }}</div>
        <div class="truncate font-mono text-caption text-[var(--gosslan-text-2)]" :title="b.rp_origin">{{ b.rp_origin }}</div>
        <div class="mt-0.5 flex flex-wrap items-center gap-x-2 text-caption text-[var(--gosslan-text-2)]">
          <span :class="b.status === 'active' ? 'text-[var(--gosslan-success-ink)]' : ''">
            {{ t(deviceAuthStatusKey(b.status)) }}
          </span>
          <span v-if="b.last_used_at">{{ t("deviceAuth.lastUsed", { time: fmtTime(b.last_used_at) }) }}</span>
        </div>
      </div>
      <div class="ml-auto flex shrink-0 items-center gap-1.5">
        <DangerBtn
          v-if="b.status === 'active'"
          size="xs"
          shrink
          @click="askRevoke(b.display_name, b.rp_origin, b.client_id)"
        >
          {{ t("deviceAuth.revoke") }}
        </DangerBtn>
        <!-- 撤销态也给「重发通知」：第一次通知可能因网络失败没送到，用户需要能补发一次。 -->
        <SecondaryBtn
          v-else-if="b.status === 'revoked'"
          size="xs"
          shrink
          @click="onRevoke(b.rp_origin, b.client_id, true)"
        >
          {{ t("deviceAuth.revokeRenotify") }}
        </SecondaryBtn>
        <!-- 「移除」对**所有状态**可见：中间态/失败态/脏值/撤销态都能彻底结束。 -->
        <SecondaryBtn
          size="xs"
          shrink
          @click="askRemove(b.display_name, b.rp_origin, b.client_id)"
        >
          {{ t("deviceAuth.remove") }}
        </SecondaryBtn>
      </div>
    </div>
  </SettingsGroup>

  <!-- 撤销 / 移除的确认弹窗：破坏性操作给出明确后果与「取消」出口，不再靠再点一次按钮。 -->
  <ConfirmDialog
    :open="!!confirmAction"
    :title="confirmTitle"
    :body="confirmBody"
    :confirm-label="confirmLabel"
    :busy="confirmBusy"
    danger
    @cancel="confirmAction = null"
    @confirm="runConfirmAction"
  />
</template>