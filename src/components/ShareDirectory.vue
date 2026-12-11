<script setup lang="ts">
import { createInitScope } from "@/utils/initScope";
import Icon from "@/components/ui/Icon.vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import { t } from "@/i18n";
import Spinner from "@/components/ui/Spinner.vue";
import { computed, ref, watch } from "vue";
import { save } from "@tauri-apps/plugin-dialog";
import { useQuery } from "@tanstack/vue-query";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import { api } from "@/api";
import BaseModal from "@/components/BaseModal.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import SettingsSelect from "@/components/ui/SettingsSelect.vue";
import PrimaryBtn from "@/components/ui/PrimaryBtn.vue";
import SecondaryBtn from "@/components/ui/SecondaryBtn.vue";
import DangerBtn from "@/components/ui/DangerBtn.vue";
import { formatBytes } from "@/utils/format";
import { detailText } from "@/composables/useErrorText";
import { shareTreeQueryOptions } from "@/utils/shareTreeQuery";
import { storageGet, storageSet } from "@/utils/safeStorage";
import { isDialogCancelled, saveDestinationOf } from "@/utils/saveDestination";
import type { ShareArchiveBatch, ShareArchiveEntry, ShareArchivePlan, ShareDownloadEvent, ShareEntry } from "@/types";

const props = defineProps<{ open: boolean }>();
const emit = defineEmits<{ (e: "close"): void }>();

const app = useAppStore();
const chat = useChatStore();

const friendId = computed(() => chat.activeConv ?? "");
const friendName = () => chat.activeConversation?.name ?? "";

/**
 * 对端是否在线（用户 2026-11-20）。
 *
 * 共享目录是**点对点直连**：没有中转可退，对方不在线时请求注定失败 —— 旧行为仍然先发一次，
 * 于是弹窗停在「正在读取共享目录…」等一轮超时，最后给一句笼统的失败。
 * 前置条件既然已知不成立，就**不发起请求**，直接把原因说清（这是本条需求的全部）。
 *
 * 判据与会话列表同一份数据源（好友表里的 online），不另算一套"在线"。
 */
const peerOnline = computed(() => {
  const id = friendId.value;
  if (!id) return false;
  // 「和自己聊天」：自己永远"在线"（同一个进程读自己那份共享目录），
  // 不能因为好友表里没有自己就判离线 —— 那是把一个可用功能误关掉。
  if (id === app.device?.device_id) return true;
  const f = chat.friends.find((x) => x.device_id === id);
  /**
   * ⚠️ 查不到这条好友时**不判离线**（返回 true = 照常读取）。
   *
   * 这是本判据最容易写错的一格：把"不知道"当成"不在线"，会在好友表还没加载完
   * （首屏、窗口刚起）时把功能整个关掉，用户看到的是"对方离线"，而其实只是没查到。
   * 判据只在**明确读到 online === false** 时才截停 —— 与"确定才截停"的原则一致，
   * 不确定就走原路径让后端给答案。
   */
  if (!f) return true;
  // `online` 不是布尔（旧后端 / 载荷缺字段 / 夹具没种）同样算"不知道"：
  // `return f.online` 会返回 undefined ⇒ 假值 ⇒ 被当成离线，等于把未知当成了确定。
  if (typeof f.online !== "boolean") return true;
  return f.online;
});

function depth(p: string) {
  return p.split("/").length - 1;
}

/**
 * 展开的目录路径集合（用户 2026-11-18）。
 *
 * 默认**空集 = 全部折叠**：深层目录第一次打开时不会一次铺满整屏，最外层目录也只显示
 * 一行标题；点一下才展开该层（子目录仍折叠）。
 */
const expanded = ref<Set<string>>(new Set());
const loadedChildren = ref<Record<string, ShareEntry[]>>({});
const loadingDirs = ref<Set<string>>(new Set());
const dirErrors = ref<Record<string, string>>({});
const nextOffsets = ref<Record<string, number>>({});
const hasMoreDirs = ref<Record<string, boolean>>({});
/** 旧端忽略 path/offset 时会回整树；识别到后仍按完整树展示，不破坏兼容。 */
const legacyFullTree = ref<ShareEntry[] | null>(null);
const legacyTruncated = ref(false);
let treeGeneration = 0;

function isExpanded(p: string) {
  return expanded.value.has(p);
}
function hasMore(path: string) {
  if (legacyFullTree.value) return false;
  if (path in hasMoreDirs.value) return hasMoreDirs.value[path];
  return path === "" && (snapshot.value?.truncated ?? false);
}
function nextOffset(path: string) {
  if (path in nextOffsets.value) return nextOffsets.value[path];
  return path === "" ? (snapshot.value?.entries.length ?? 0) : 0;
}
async function loadDir(path: string, append = false) {
  const owner = snapshot.value?.friendId;
  if (!owner || legacyFullTree.value || loadingDirs.value.has(path) || (append && !hasMore(path))) return;
  const generation = treeGeneration;
  const offset = append ? nextOffset(path) : 0;
  loadingDirs.value = new Set(loadingDirs.value).add(path);
  dirErrors.value = { ...dirErrors.value, [path]: "" };
  try {
    const tree = await api.requestShareTree(owner, path, offset);
    if (snapshot.value?.friendId !== owner || generation !== treeGeneration) return;
    if (tree.path !== path || tree.offset !== offset) {
      legacyFullTree.value = tree.entries;
      legacyTruncated.value = tree.truncated;
      loadedChildren.value = {};
      return;
    }
    const previous = append ? (loadedChildren.value[path] ?? (path === "" ? snapshot.value?.entries ?? [] : [])) : [];
    const merged = [...previous];
    const seen = new Set(merged.map((entry) => entry.path));
    for (const entry of tree.entries) {
      if (seen.has(entry.path)) continue;
      seen.add(entry.path);
      merged.push(entry);
    }
    loadedChildren.value = { ...loadedChildren.value, [path]: merged };
    nextOffsets.value = { ...nextOffsets.value, [path]: offset + tree.entries.length };
    hasMoreDirs.value = { ...hasMoreDirs.value, [path]: tree.truncated };
  } catch (err) {
    if (snapshot.value?.friendId === owner && generation === treeGeneration) dirErrors.value = { ...dirErrors.value, [path]: detailText(err, { log: true }) };
  } finally {
    if (generation === treeGeneration) {
      const next = new Set(loadingDirs.value);
      next.delete(path);
      loadingDirs.value = next;
    }
  }
}
async function toggleDir(p: string) {
  const next = new Set(expanded.value);
  if (next.has(p)) next.delete(p);
  else {
    next.add(p);
    if (!(p in loadedChildren.value)) void loadDir(p);
  }
  expanded.value = next;
}

/** 可见行：保留「所有祖先目录都已展开」的条目。O(n·depth)，只在展开态变化时重算。 */
const visibleEntries = computed<ShareEntry[]>(() => {
  const open = expanded.value;
  return entries.value.filter((e) => {
    const parts = e.path.split("/");
    // 顶层（无父目录）永远可见
    for (let i = 1; i < parts.length; i++) {
      if (!open.has(parts.slice(0, i).join("/"))) return false;
    }
    return true;
  });
});

/** 未加载或还有下一页的目录默认可展开；加载完后按真实子项决定箭头。 */
function hasChild(dirPath: string) {
  if (legacyFullTree.value) return legacyFullTree.value.some((e) => e.path.startsWith(`${dirPath}/`));
  if (hasMore(dirPath) || !(dirPath in loadedChildren.value)) return true;
  return loadedChildren.value[dirPath].length > 0;
}
/** 目录下所有文件（递归）；新协议仅在旧端整树降级路径使用。 */
function filesUnder(dirPath: string) {
  const all = legacyFullTree.value ?? entries.value;
  const exact = all.find((e) => !e.is_dir && e.path === dirPath);
  if (exact) return [exact];
  return all.filter((e) => !e.is_dir && (dirPath === "" || e.path.startsWith(`${dirPath}/`)));
}

/** 整目录下载的进度（按目录 path 记；同时只允许少量并发，避免把对端打满）。 */
type DirTask = { done: number; total: number; failed: number };
const dirTasks = ref<Map<string, DirTask>>(new Map());
const DIR_CONCURRENCY = 2;
const DIR_PROGRESS_TICK = 10;

function setDirTask(path: string, task: DirTask) {
  const next = new Map(dirTasks.value);
  next.set(path, { ...task });
  dirTasks.value = next;
}
function clearDirTask(path: string) {
  const next = new Map(dirTasks.value);
  next.delete(path);
  dirTasks.value = next;
}

/**
 * 树的缓存按好友分键（见 utils/shareTreeQuery）：切会话时旧树只会写回旧好友的 key，
 * 不再需要手写 `StaleGuard`；`snapshot.friendId` 随数据一起缓存，是「这棵树是谁的」的唯一答案。
 */
const treeQuery = useQuery(
  computed(() => {
    // 捕获调用时的好友 id：即便 queryFn 延后执行，数据也只会写回它自己的 key。
    const fid = friendId.value;
    return {
      ...shareTreeQueryOptions(fid, api.requestShareTree),
      // 离线时**连读都不读**（见 peerOnline 的注释）：不发这次注定失败的 IPC，
      // 也就不会有"先转圈再失败"的那一串状态。
      enabled: props.open && !!fid && peerOnline.value,
    };
  }),
);
const snapshot = computed(() => treeQuery.data.value ?? null);
function resetTreeState() {
  treeGeneration += 1;
  expanded.value = new Set();
  loadedChildren.value = {};
  loadingDirs.value = new Set();
  dirErrors.value = {};
  nextOffsets.value = {};
  hasMoreDirs.value = {};
  legacyFullTree.value = null;
  legacyTruncated.value = false;
}
// 组件跨会话不销毁：切到另一个好友时，展开态与下载进度必须跟着清掉（2026-11-20 审计修）。
// 树数据本身按 friendId 分键是一对的，但本地 UI 状态按 path 索引，切人后会串台。
watch(friendId, () => {
  resetTreeState();
  dirTasks.value = new Map();
  archivePlan.value = null;
  pendingArchivePath.value = null;
  showPrivacy.value = false;
});
watch(snapshot, (next) => {
  if (!next) return;
  resetTreeState();
  if (next.offset === undefined) {
    legacyFullTree.value = next.entries;
    legacyTruncated.value = next.truncated;
  }
}, { immediate: true });
const entries = computed<ShareEntry[]>(() => legacyFullTree.value ?? [
  ...(loadedChildren.value[""] ?? snapshot.value?.entries ?? []),
  ...Object.entries(loadedChildren.value).filter(([path]) => path !== "").flatMap(([, rows]) => rows),
]);
/** 只有旧端无法继续分页时才显示截断警告；新端的“还有下一页”用加载更多按钮。 */
const truncated = computed(() => legacyTruncated.value);
const loading = computed(
  // ⚠️ 必须带上 peerOnline：query 被 disable 时 TanStack 的 `isPending` 仍为 true，
  // 不门住就会在"离线不读"的分支上永远转圈 —— 比原来的超时更糟。
  () => peerOnline.value && !!friendId.value && (treeQuery.isPending.value || treeQuery.isFetching.value),
);
const error = computed(() =>
  treeQuery.error.value ? detailText(treeQuery.error.value, { log: true }) : null,
);

function load() {
  // 离线时刷新是空动作（query 被 disable）—— 明确不装样子。
  if (!peerOnline.value) return;
  resetTreeState();
  void treeQuery.refetch();
}

/** 超限/超深时明确展示分批目录；旧对端走逐文件批量，不让用户碰死路。 */
const archivePlan = ref<ShareArchivePlan | null>(null);
const archiveBusy = ref(false);
const archiveTransferId = ref("");
const archiveDestination = ref("");
const archiveSaving = ref(false);
const archiveSaveFailed = ref(false);
const archiveTransfer = computed(() => chat.transfers.find((row) => row.id === archiveTransferId.value) ?? null);
const archiveInFlight = computed(() =>
  !!archiveDestination.value && !["failed", "cancelled", "rejected"].includes(archiveTransfer.value?.status ?? ""),
);
const archiveProgress = computed(() => {
  const row = archiveTransfer.value;
  if (!row) return 0;
  return Math.max(0, Math.min(1, row.progress ?? 0));
});
async function saveArchiveTransfer() {
  const row = archiveTransfer.value;
  const destination = archiveDestination.value;
  const transferId = archiveTransferId.value;
  if (!row?.path || row.status !== "done" || !destination || archiveSaving.value) return;
  archiveSaving.value = true;
  archiveSaveFailed.value = false;
  try {
    await api.copyFile(row.path, destination);
    app.toast(t("share.toast.archiveSaved", { path: destination }), "success");
    if (archiveTransferId.value === transferId) {
      archiveDestination.value = "";
      archiveTransferId.value = "";
    }
  } catch (err) {
    archiveSaveFailed.value = true;
    app.toastError(err, t("share.toast.archiveSaveFail"));
  } finally {
    archiveSaving.value = false;
  }
}
function abandonArchiveSave() {
  archiveDestination.value = "";
  archiveTransferId.value = "";
  archiveSaveFailed.value = false;
}
watch(
  () => archiveTransfer.value?.status,
  async (status) => {
    const row = archiveTransfer.value;
    if (status === "failed" || status === "cancelled" || status === "rejected") {
      abandonArchiveSave();
      return;
    }
    if (status === "done") {
      if (!row?.path) {
        archiveSaveFailed.value = true;
        return;
      }
      await saveArchiveTransfer();
    }
  },
);
const archiveReason = computed(() => {
  const status = archivePlan.value?.status;
  return status ? t(`share.archiveReason.${status}`) : "";
});
function exclusionReason(reason: string) {
  if (reason === "symlink" || reason === "hidden" || reason === "special" || reason === "depth" || reason === "unsafe_name") {
    return t(`share.exclusion.${reason}`);
  }
  return reason;
}
const historyRole = ref<"owner" | "downloader">("owner");
const historyStatus = ref("all");
const historyQuery = ref("");
const historyStatusOptions = computed(() => [
  {
    value: "all",
    label: t("share.allStatuses"),
  },
  { value: "confirmed", label: t("share.statusConfirmed") },
  { value: "completed_unconfirmed", label: t("share.statusUnconfirmed") },
  { value: "sent", label: t("share.statusSent") },
  { value: "rejected", label: t("share.statusRejected") },
  { value: "failed", label: t("share.statusFailed") },
  { value: "cancelled", label: t("share.statusCancelled") },
  { value: "abandoned", label: t("share.statusAbandoned") },
]);
const history = ref<ShareDownloadEvent[]>([]);
const historyLoading = ref(false);
const historyDeleting = ref(false);
const historyError = ref<string | null>(null);
const pendingHistoryDelete = ref<ShareDownloadEvent | null>(null);
const expandedEventId = ref<string | null>(null);
const historyEntries = ref<Record<string, ShareArchiveEntry[]>>({});
const entriesLoadingId = ref<string | null>(null);
const entriesError = ref("");
async function toggleHistoryEntries(event: ShareDownloadEvent) {
  if (expandedEventId.value === event.eventId) {
    expandedEventId.value = null;
    return;
  }
  expandedEventId.value = event.eventId;
  entriesError.value = "";
  if (historyEntries.value[event.eventId] || entriesLoadingId.value) return;
  entriesLoadingId.value = event.eventId;
  try {
    historyEntries.value = { ...historyEntries.value, [event.eventId]: await api.getShareDownloadEntries(event.eventId) };
  } catch (err) {
    entriesError.value = detailText(err, { log: true });
  } finally {
    entriesLoadingId.value = null;
  }
}
let historyRequestSeq = 0;
const PRIVACY_KEY = "gosslan.shareArchivePrivacy.v1";
const privacyAcknowledged = ref(false);
privacyAcknowledged.value = storageGet(PRIVACY_KEY) === "1";
const showPrivacy = ref(false);
const pendingArchivePath = ref<string | null>(null);
function acknowledgePrivacy() {
  privacyAcknowledged.value = true;
  storageSet(PRIVACY_KEY, "1");
  showPrivacy.value = false;
  const path = pendingArchivePath.value;
  pendingArchivePath.value = null;
  if (path !== null) void requestArchivePlan(path);
}
async function loadHistory() {
  const seq = ++historyRequestSeq;
  historyLoading.value = true;
  historyError.value = null;
  try {
    // 历史是本地全量视图：owner 不按当前会话过滤，downloader 也不传对端过滤。
    const rows = await api.listShareDownloads(
      historyRole.value, undefined,
      historyStatus.value === "all" ? undefined : historyStatus.value, historyQuery.value || undefined,
    );
    if (seq === historyRequestSeq) history.value = rows;
  } catch (err) {
    // 失败只更新错误行，不清空上一份成功数据。
    if (seq === historyRequestSeq) historyError.value = detailText(err, { log: true });
  } finally {
    if (seq === historyRequestSeq) historyLoading.value = false;
  }
}
watch([historyRole, historyStatus], () => { void loadHistory(); });
watch(historyQuery, () => { void loadHistory(); });
watch(() => props.open, (open) => { if (open) void loadHistory(); }, { immediate: true });
function requestRemoveHistory(event: ShareDownloadEvent) {
  pendingHistoryDelete.value = event;
}
function cancelRemoveHistory() {
  pendingHistoryDelete.value = null;
}
async function confirmRemoveHistory() {
  const event = pendingHistoryDelete.value;
  if (!event || historyDeleting.value) return;
  historyDeleting.value = true;
  try {
    if (event.status === "completed_unconfirmed") await api.abandonShareDownloadReceipt(event.eventId);
    else await api.deleteShareDownloadEvent(event.eventId);
    pendingHistoryDelete.value = null;
    await loadHistory();
  } catch (err) {
    app.toastError(err, t("share.historyDeleteFail"));
  } finally { historyDeleting.value = false; }
}
async function requestArchivePlan(path: string) {
  const owner = snapshot.value?.friendId;
  if (!owner || archiveBusy.value || archiveInFlight.value) return;
  if (!privacyAcknowledged.value) {
    pendingArchivePath.value = path;
    showPrivacy.value = true;
    return;
  }
  archiveBusy.value = true;
  try {
    // complete 也只落预览，必须由用户明确确认后才提交归档计划。
    const plan = await api.requestShareArchivePlan(owner, path);
    if (snapshot.value?.friendId !== owner) return;
    archivePlan.value = plan;
  } catch (err) {
    if (snapshot.value?.friendId !== owner) return;
    const text = detailText(err, { log: true });
    if (text.includes("SHARE_ARCHIVE_UNSUPPORTED")) {
      archivePlan.value = null;
      app.toast(t("share.toast.legacyBatch"), "info");
      await legacyDownloadDir({ name: path || friendName(), path, is_dir: true, size: 0 });
    } else app.toastError(err, t("share.toast.downloadFail"));
  } finally { archiveBusy.value = false; }
}
async function downloadBatch(batch: ShareArchiveBatch) {
  const plan = archivePlan.value;
  if (!plan || archiveBusy.value || archiveInFlight.value) return;
  const exact = entries.value.find((entry) => entry.path === batch.path);
  if (batch.path === plan.rootPath || (exact && !exact.is_dir)) {
    archivePlan.value = null;
    await legacyDownloadDir(exact ?? { name: batch.name, path: batch.path, is_dir: true, size: 0 });
    return;
  }
  await requestArchivePlan(batch.path);
}
async function confirmArchive() {
  const plan = archivePlan.value;
  if (!plan || plan.status !== "complete" || archiveBusy.value || archiveInFlight.value) return;
  archiveBusy.value = true;
  const commitScope = createInitScope();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let commitAttempted = false;
  try {
    const baseName = plan.rootPath.split("/").filter(Boolean).pop() || friendName() || "shared";
    const picked: unknown = await save({
      defaultPath: `${baseName}.zip`,
      filters: [{ name: "ZIP", extensions: ["zip"] }],
    });
    const destination = saveDestinationOf(picked);
    if (!destination) return;
    archiveDestination.value = destination;
    let settled = false;
    let finish!: (value: { accepted: boolean; timedOut?: boolean; error?: string | null }) => void;
    const response = new Promise<{ accepted: boolean; timedOut?: boolean; error?: string | null }>((resolve) => { finish = resolve; });
    const unlisten = await api.onShareArchiveCommit((event) => {
      if (settled || event.planId !== plan.planId || event.from !== plan.ownerId) return;
      settled = true;
      if (timer) clearTimeout(timer);
      finish({ accepted: event.accepted, error: event.error });
    });
    commitScope.onDispose(unlisten);
    timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      finish({ accepted: false, timedOut: true });
    }, 15_000);
    commitAttempted = true;
    const committed = await api.commitShareArchive(plan.ownerId, plan);
    archiveTransferId.value = committed.transferId;
    chat.refreshTransfers();
    const result = await response;
    archivePlan.value = null;
    void loadHistory();
    if (result.timedOut) app.toast(t("share.toast.archiveQueued"), "info");
    else if (!result.accepted) {
      abandonArchiveSave();
      throw new Error(result.error ?? "archive_rejected");
    } else app.toast(t("share.toast.archiveQueued"), "success");
  } catch (err) {
    if (!commitAttempted) abandonArchiveSave();
    if (!isDialogCancelled(err)) app.toastError(err, t("share.toast.archiveFail"));
  } finally {
    if (timer) clearTimeout(timer);
    commitScope.dispose();
    archiveBusy.value = false;
  }
}
async function downloadDir(e: ShareEntry) {
  const owner = snapshot.value?.friendId;
  if (!owner || !peerOnline.value || archiveBusy.value || archiveInFlight.value || dirTasks.value.has(e.path)) return;
  await requestArchivePlan(e.path);
}
async function legacyDownloadDir(e: ShareEntry) {
  const owner = snapshot.value?.friendId;
  if (!owner || !peerOnline.value || dirTasks.value.has(e.path)) return;
  const files = filesUnder(e.path);
  if (files.length === 0) { app.toast(t("share.toast.dirEmpty"), "info"); return; }
  const task: DirTask = { done: 0, total: files.length, failed: 0 };
  setDirTask(e.path, task);
  let cursor = 0;
  const worker = async () => {
    while (cursor < files.length) {
      const f = files[cursor++];
      try {
        await api.downloadSharedFile(owner, f.path, true);
      } catch {
        task.failed += 1;
      }
      task.done += 1;
      // 进度不必每一条都触发重渲染（大目录会把主线程刷爆）。
      if (task.done % DIR_PROGRESS_TICK === 0 || task.done === task.total) setDirTask(e.path, task);
    }
  };
  try {
    await Promise.all(
      Array.from({ length: Math.min(DIR_CONCURRENCY, files.length) }, () => worker()),
    );
    chat.refreshTransfers();
    if (task.failed === 0) {
      app.toast(t("share.toast.dirQueued", { n: files.length }), "success");
    } else {
      app.toast(
        t("share.toast.dirPartial", { ok: files.length - task.failed, fail: task.failed }),
        "error",
      );
    }
  } finally {
    clearDirTask(e.path);
  }
}

async function download(e: ShareEntry) {
  // ⚠️ 用数据自带的 `friendId`，不是点击那一刻的 `chat.activeConv`：
  // 弹窗开着时 activeConv 会被**程序化路径**换掉（点系统通知 → `openConversation`），
  // 那一刻点下载会把"A 的树里的一行"发给 B —— 后端按 B 的共享目录校验路径，
  // 结果是莫名"下载失败"，或更糟：拿到 B 上同名的另一个文件。
  const owner = snapshot.value?.friendId;
  if (!owner) return;
  // 同 downloadDir：离线不发起（点了也只会失败）。
  if (!peerOnline.value) return;
  try {
    await api.downloadSharedFile(owner, e.path);
    app.toast(t("share.toast.downloading", { name: e.name }), "success");
    chat.refreshTransfers();
  } catch (err) {
    app.toastError(err, t("share.toast.downloadFail"));
  }
}

</script>

<template>
  <BaseModal :open="open" :title="t('share.title', { name: friendName() })" width="max-w-lg" @close="emit('close')">
    <div class="mb-2 flex items-center justify-between">
      <span class="text-meta text-[var(--gosslan-text-2)]">{{ t("share.desc") }}</span>
      <button
        class="tap-safe flex h-7 w-7 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] disabled:opacity-40"
        :disabled="!peerOnline"
        :title="t('share.refresh')"
        :aria-label="t('share.refreshAria')"
        @click="load"
      >
        <Spinner v-if="loading" size-class="h-4 w-4" decorative />
        <Icon name="refresh-cw" v-else class="h-4 w-4" />
      </button>
    </div>

    <div v-if="truncated && entries.length > 0" class="mb-2 rounded-[var(--gosslan-radius-sm)] bg-[var(--gosslan-warning-soft)] px-2 py-1 text-caption text-[var(--gosslan-warning-text-ink)]" role="status">
      {{ t("share.truncated", { count: entries.length }) }}
    </div>

    <!-- 离线：说明白"为什么没有列表"（点对点直连，没有中转可退），而不是让用户等一个必然失败的读取。
         有旧清单时保留它（那是上次在线读到的），只在上方提示一行并禁用下载。 -->
    <div
      v-if="!peerOnline"
      class="mb-2 rounded-[var(--gosslan-radius-sm)] bg-[var(--gosslan-warning-soft)] px-2 py-1 text-caption text-[var(--gosslan-warning-text-ink)]"
      role="status"
    >
      {{ entries.length > 0 ? t("share.offlineBanner") : t("share.offlineHint") }}
    </div>

    <div class="mb-2 flex gap-2" role="tablist" :aria-label="t('share.history')">
      <button type="button" class="rounded-[var(--gosslan-radius-sm)] px-2 py-1 text-meta hover:bg-[var(--gosslan-hover)]" :class="historyRole === 'owner' ? 'bg-[var(--gosslan-hover)]' : ''" @click="historyRole = 'owner'">{{ t("share.historyOwner") }}</button>
      <button type="button" class="rounded-[var(--gosslan-radius-sm)] px-2 py-1 text-meta hover:bg-[var(--gosslan-hover)]" :class="historyRole === 'downloader' ? 'bg-[var(--gosslan-hover)]' : ''" @click="historyRole = 'downloader'">{{ t("share.historyDownloader") }}</button>
    </div>
    <div class="mb-2 flex gap-2">
      <SettingsSelect
        v-model="historyStatus"
        :options="historyStatusOptions"
        :select-label="t('share.filterStatus')"
        trigger-class="min-w-0 flex-1"
        class="min-w-0 flex-1"
      />
      <input v-model="historyQuery" class="h-9 min-w-0 flex-1 rounded-[var(--gosslan-radius-sm)] border border-[var(--gosslan-field-border)] bg-[var(--gosslan-field)] px-3 text-meta" :placeholder="t('share.filterPath')" :aria-label="t('share.filterPath')" />
    </div>
    <div v-if="historyLoading" class="py-1 text-meta text-[var(--gosslan-text-2)]">{{ t("share.loading") }}</div>
    <div v-if="historyError" class="py-2 text-meta text-[var(--gosslan-danger-ink)]" role="alert">
      {{ t("errors.toastJoined", { prefix: t("share.historyLoadFail"), detail: historyError }) }}
    </div>
    <div v-if="pendingHistoryDelete" class="my-2 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-warning-soft)] p-3 text-meta" role="alert">
      <div class="mb-1 font-medium">{{ t("share.historyDeleteTitle") }}</div>
      <p class="mb-2 text-[var(--gosslan-text-2)]">{{ t("share.historyDeleteBody", { path: pendingHistoryDelete.rootPath || "/" }) }}</p>
      <DangerBtn size="xs" class="mr-2" :disabled="historyDeleting" @click="confirmRemoveHistory">{{ t("share.historyDeleteConfirm") }}</DangerBtn>
      <SecondaryBtn size="xs" :disabled="historyDeleting" @click="cancelRemoveHistory">{{ t("common.cancel") }}</SecondaryBtn>
    </div>
    <div v-if="!historyLoading && !historyError && history.length === 0" class="py-2 text-meta text-[var(--gosslan-text-2)]">{{ t("share.historyEmpty") }}</div>
    <div v-for="event in history" :key="event.eventId" class="border-b border-[var(--gosslan-border)] py-2 text-meta">
      <div class="flex items-center gap-2">
        <div class="min-w-0 flex-1">
          <div class="truncate" :title="event.rootPath">{{ event.rootPath || "/" }}</div>
          <div class="text-[var(--gosslan-text-2)]">{{ t("share.historyPeer", { nickname: event.peerNickname, size: formatBytes(event.size), status: t(`share.status.${event.status}`) }) }}</div>
        </div>
        <button type="button" class="shrink-0 text-[var(--gosslan-accent-ink)]" @click="toggleHistoryEntries(event)">
          {{ expandedEventId === event.eventId ? t("share.hideEntries") : t("share.showEntries") }}
        </button>
        <button v-if="event.status === 'completed_unconfirmed'" type="button" class="text-[var(--gosslan-accent-ink)]" @click="requestRemoveHistory(event)">{{ t("share.abandonReceipt") }}</button>
        <button v-else type="button" class="text-[var(--gosslan-danger-ink)]" @click="requestRemoveHistory(event)">{{ t("common.delete") }}</button>
      </div>
      <div v-if="expandedEventId === event.eventId" class="mt-2 rounded-[var(--gosslan-radius-sm)] bg-[var(--gosslan-hover)] p-2">
        <div v-if="entriesLoadingId === event.eventId" class="text-[var(--gosslan-text-2)]">{{ t("share.loading") }}</div>
        <div v-else-if="entriesError" class="text-[var(--gosslan-danger-ink)]" role="alert">{{ entriesError }}</div>
        <ul v-else-if="historyEntries[event.eventId]?.length" class="max-h-40 space-y-1 overflow-auto">
          <li v-for="item in historyEntries[event.eventId]" :key="item.path" class="flex justify-between gap-3">
            <span class="min-w-0 truncate" :title="item.path">{{ item.path }}</span>
            <span class="shrink-0 text-[var(--gosslan-text-2)]">{{ item.isDir ? t("share.folder") : formatBytes(item.size) }}</span>
          </li>
        </ul>
        <div v-else class="text-[var(--gosslan-text-2)]">{{ t("share.historyEntriesEmpty") }}</div>
      </div>
    </div>

    <div v-if="showPrivacy" class="my-2 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-warning-soft)] p-3 text-meta" role="dialog" :aria-label="t('share.privacyTitle')">
      <div class="mb-1 font-medium">{{ t("share.privacyTitle") }}</div>
      <p class="mb-2 text-[var(--gosslan-text-2)]">{{ t("share.privacyBody") }}</p>
      <PrimaryBtn size="xs" @click="acknowledgePrivacy">{{ t("share.privacyAccept") }}</PrimaryBtn>
    </div>
    <div v-if="archivePlan" class="my-2 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-warning-soft)] p-3 text-meta" role="region" :aria-label="t('share.archiveTitle')">
      <template v-if="archivePlan.status === 'complete'">
        <div class="mb-1 font-medium">{{ t("share.archiveConfirmTitle") }}</div>
        <p class="mb-2 text-[var(--gosslan-text-2)]">{{ t("share.archiveSummary", { count: archivePlan.fileCount, size: formatBytes(archivePlan.totalBytes) }) }}</p>
        <div class="mb-1 font-medium">{{ t("share.excludedTitle", { count: archivePlan.excluded.length }) }}</div>
        <p v-if="archivePlan.excluded.length === 0" class="mb-2 text-[var(--gosslan-text-2)]">{{ t("share.excludedNone") }}</p>
        <ul v-else class="mb-2 max-h-24 overflow-auto text-[var(--gosslan-text-2)]">
          <li v-for="item in archivePlan.excluded" :key="item.path" class="truncate" :title="`${item.path} (${exclusionReason(item.reason)})`">
            {{ t("share.excludedItem", { path: item.path, reason: exclusionReason(item.reason) }) }}
          </li>
        </ul>
        <PrimaryBtn size="xs" class="mr-2" :disabled="archiveBusy" @click="confirmArchive">{{ t("share.archiveConfirm") }}</PrimaryBtn>
        <SecondaryBtn size="xs" :disabled="archiveBusy" @click="archivePlan = null">{{ t("common.cancel") }}</SecondaryBtn>
      </template>
      <template v-else-if="archivePlan.status === 'io_error'">
        <div class="mb-1 font-medium">{{ t("share.archiveErrorTitle") }}</div>
        <p class="mb-2 text-[var(--gosslan-text-2)]">{{ archivePlan.error || t("share.archiveError") }}</p>
        <button type="button" class="rounded-[var(--gosslan-radius-sm)] px-3 py-1" @click="archivePlan = null">{{ t("common.close") }}</button>
      </template>
      <template v-else>
        <div class="mb-1 font-medium">{{ t("share.batchTitle") }}</div>
        <p class="mb-2 text-[var(--gosslan-text-2)]">{{ t("share.batchReason", { reason: archiveReason, count: archivePlan.fileCount }) }}</p>
        <SecondaryBtn v-for="batch in archivePlan.batches" :key="batch.path" size="xs" class="mr-2 mb-1" :disabled="archiveBusy" @click="downloadBatch(batch)">{{ batch.name }}</SecondaryBtn>
        <p v-if="archivePlan.batches.length === 0" class="mb-2 text-[var(--gosslan-text-2)]">{{ t("share.batchEmpty") }}</p>
        <button type="button" class="ml-1 text-[var(--gosslan-accent-ink)]" @click="archivePlan = null">{{ t("common.close") }}</button>
      </template>
    </div>

    <div
      v-if="archiveDestination"
      data-share-archive-progress
      class="my-2 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-hover)] p-3 text-meta"
      role="status"
    >
      <div class="mb-1 flex items-center justify-between gap-2">
        <span>{{ archiveSaving ? t("share.archiveSaving") : !archiveTransfer ? t("share.archivePending") : t("share.archiveProgress", { percent: Math.round(archiveProgress * 100), received: formatBytes(Math.round((archiveTransfer?.size ?? 0) * archiveProgress)), total: formatBytes(archiveTransfer?.size ?? 0) }) }}</span>
        <span class="font-mono text-[var(--gosslan-text-2)]">{{ Math.round(archiveProgress * 100) }}%</span>
      </div>
      <div class="h-1.5 overflow-hidden rounded-full bg-[var(--gosslan-border)]" role="progressbar" :aria-valuemin="0" :aria-valuemax="100" :aria-valuenow="Math.round(archiveProgress * 100)">
        <div class="h-full origin-left bg-[var(--gosslan-primary)] transition-transform" :style="{ transform: `scaleX(${archiveProgress})` }"></div>
      </div>
      <div v-if="!archiveTransfer || archiveSaveFailed" class="mt-2 flex items-center justify-between gap-2" role="alert">
        <span :class="archiveSaveFailed ? 'text-[var(--gosslan-danger-ink)]' : 'text-[var(--gosslan-text-2)]'">{{ archiveSaveFailed ? t("share.toast.archiveSaveFail") : t("share.archivePending") }}</span>
        <span class="flex shrink-0 gap-2">
          <button v-if="archiveSaveFailed" type="button" data-share-archive-retry-save class="underline" :disabled="archiveSaving" @click="saveArchiveTransfer">{{ t("common.retry") }}</button>
          <button type="button" data-share-archive-abandon-save class="underline" :disabled="archiveSaving" @click="abandonArchiveSave">{{ t("share.archiveAbandonSave") }}</button>
        </span>
      </div>
    </div>

    <div
      v-if="error"
      class="mb-2 rounded-[var(--gosslan-radius-sm)] bg-[var(--gosslan-danger-soft)] px-2 py-1 text-caption text-[var(--gosslan-danger-ink)]"
      role="alert"
    >
      {{ t("errors.toastJoined", { prefix: t("share.loadFail"), detail: error }) }}
      <button v-if="entries.length > 0" type="button" class="ml-2 underline" @click="load">{{ t("common.retry") }}</button>
    </div>

    <OverlayScroll class="max-h-80">
      <!-- 首次读取：此前这里**什么都不画**，弹窗里一片空白 ⇒ 用户分不清"在读"与"对方没有文件"。
           有旧清单时不换成整块状态（保留仍可用的数据，只在上面提示一行）。 -->
      <StateBlock
        v-if="!peerOnline && entries.length === 0"
        compact
        kind="empty"
        :title="t('share.offlineTitle')"
        :detail="t('share.offlineHint')"
      />
      <StateBlock
        v-else-if="loading && entries.length === 0"
        compact
        kind="loading"
        :title="t('share.loading')"
      />
      <StateBlock
        v-else-if="error && entries.length === 0"
        compact
        kind="error"
        :title="t('share.loadFail')"
        :detail="error"
        :retry-label="t('common.retry')"
        @retry="load()"
      />
      <StateBlock
        v-else-if="entries.length === 0"
        compact
        kind="empty"
        :title="t('share.empty')"
      />

      <div
        v-for="e in visibleEntries"
        :key="e.path"
        class="flex items-center gap-2 rounded-[var(--gosslan-radius-sm)] px-2 transition hover:bg-[var(--gosslan-hover)]"
        :style="{ paddingLeft: `${12 + depth(e.path) * 16}px`, height: '36px' }"
      >
        <!-- 目录一条分支、文件一条分支：各自内部自洽，避免同条件下另起一条 v-if 链。 -->
        <template v-if="e.is_dir">
          <button
            v-if="hasChild(e.path)"
            type="button"
            class="tap-safe flex h-6 w-6 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-sm)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)]"
            :aria-label="isExpanded(e.path) ? t('share.collapseDir') : t('share.expandDir')"
            :title="isExpanded(e.path) ? t('share.collapseDir') : t('share.expandDir')"
            @click="toggleDir(e.path)"
          >
            <Spinner v-if="loadingDirs.has(e.path)" size-class="h-3.5 w-3.5" decorative />
            <Icon v-else :name="isExpanded(e.path) ? 'chevron-down' : 'chevron-right'" class="h-4 w-4" />
          </button>
          <span v-else class="w-6 shrink-0" aria-hidden="true"></span>
          <Icon name="folder" class="h-4 w-4 shrink-0 text-[var(--gosslan-warning-ink)]" />
          <button
            type="button"
            class="min-w-0 flex-1 truncate text-left text-body"
            :title="dirErrors[e.path] || e.name"
            @click="hasChild(e.path) ? toggleDir(e.path) : undefined"
          >{{ e.name }}</button>
          <button
            v-if="isExpanded(e.path) && hasMore(e.path)"
            type="button"
            data-share-load-more
            :data-path="e.path"
            class="tap-safe shrink-0 rounded-[var(--gosslan-radius-sm)] px-2 py-1 text-caption text-[var(--gosslan-accent-ink)] hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
            :disabled="loadingDirs.has(e.path) || !peerOnline"
            @click.stop="loadDir(e.path, true)"
          >
            <Spinner v-if="loadingDirs.has(e.path)" size-class="h-3.5 w-3.5" decorative />
            <span v-else>{{ t("share.loadMore") }}</span>
          </button>
          <Icon v-if="dirErrors[e.path]" name="alert-circle" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-danger-ink)]" :title="dirErrors[e.path]" />
          <!-- 整目录下载：ZIP 归档，真实字节进度由 file-progress 驱动。 -->
          <span v-if="dirTasks.get(e.path)" class="shrink-0 text-caption text-[var(--gosslan-text-2)]">
            {{ t("share.dirProgress", { done: dirTasks.get(e.path)!.done, total: dirTasks.get(e.path)!.total }) }}
          </span>
          <button
            type="button"
            class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
            :disabled="dirTasks.has(e.path) || !peerOnline || archiveBusy || archiveInFlight"
            :title="t('share.downloadDir')" :aria-label="t('share.downloadDir')"
            @click.stop="downloadDir(e)"
          >
            <Spinner v-if="dirTasks.has(e.path) || archiveBusy || archiveInFlight" size-class="h-3.5 w-3.5" decorative />
            <Icon v-else name="download" class="h-4 w-4" />
          </button>
        </template>
        <template v-else>
          <span class="w-6 shrink-0" aria-hidden="true"></span>
          <span class="min-w-0 flex-1 truncate text-body" :title="e.name">{{ e.name }}</span>
          <span class="shrink-0 text-caption text-[var(--gosslan-text-2)]">{{ formatBytes(e.size) }}</span>
          <button
            type="button"
            class="tap-safe flex h-7 w-7 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
            :disabled="!peerOnline"
            :title="t('common.download')" :aria-label="t('common.download')"
            @click="download(e)"
          >
            <Icon name="download" class="h-4 w-4" />
          </button>
        </template>
      </div>
      <button
        v-if="hasMore('')"
        type="button"
        data-share-load-more-root
        class="tap-safe mx-2 my-1 rounded-[var(--gosslan-radius-sm)] px-3 py-1.5 text-caption text-[var(--gosslan-accent-ink)] hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
        :disabled="loadingDirs.has('') || !peerOnline"
        @click="loadDir('', true)"
      >
        <Spinner v-if="loadingDirs.has('')" size-class="h-3.5 w-3.5" decorative />
        <span v-else>{{ t("share.loadMore") }}</span>
      </button>
    </OverlayScroll>
  </BaseModal>
</template>
