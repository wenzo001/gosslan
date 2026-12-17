<script setup lang="ts">
import { createInitScope } from "@/utils/initScope";
import Icon from "@/components/ui/Icon.vue";
import type { IconName } from "@/components/ui/iconRegistry";
import SegmentedControl from "@/components/ui/SegmentedControl.vue";
import { t } from "@/i18n";
import Spinner from "@/components/ui/Spinner.vue";
import { computed, onBeforeUnmount, ref, watch } from "vue";
import { refDebounced } from "@vueuse/core";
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
import { INPUT_DEFER_MS } from "@/utils/defer";
import { rawErrorMessage } from "@/utils/errors";
import { shareTreeQueryOptions } from "@/utils/shareTreeQuery";
import { storageGet, storageSet } from "@/utils/safeStorage";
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
 * 2026-12-16 界面重做：把「共享目录浏览」与「下载记录」拆成顶层分段控件两页，
 * 主视图只留递归目录树（Apple inset grouped 观感 + GitHub/VSCode 文件树交互），
 * 历史筛选不再挤在树列表上方造成两套内容混在一起。
 */
const view = ref("files");
const viewOptions = computed(() => [
  { value: "files", label: t("share.tabFiles") },
  { value: "history", label: t("share.tabHistory") },
]);
/** 当前键盘/点击聚焦的行（roving tabindex，VSCode 文件树式上下键移动）。 */
const activePath = ref<string | null>(null);
const treeRef = ref<HTMLElement | null>(null);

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

/** 未加载或还有下一页的目录默认可展开；加载完后按真实子项决定箭头。 */
function hasChild(dirPath: string) {
  if (legacyFullTree.value) return legacyFullTree.value.some((e) => e.path.startsWith(`${dirPath}/`));
  if (hasMore(dirPath) || !(dirPath in loadedChildren.value)) return true;
  return loadedChildren.value[dirPath].length > 0;
}

/** 按扩展名选文件图标（Apple/Finder 式类型识别，避免全部文件长一个样）。 */
function fileIcon(name: string): IconName {
  const ext = name.includes(".") ? name.split(".").pop()!.toLowerCase() : "";
  if (["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "heic", "avif", "ico"].includes(ext)) return "file-image";
  if (["mp4", "mov", "mkv", "webm", "avi", "m4v"].includes(ext)) return "file-video";
  if (["mp3", "wav", "flac", "aac", "ogg", "m4a"].includes(ext)) return "file-audio";
  if (["zip", "rar", "7z", "tar", "gz", "bz2", "xz", "tgz"].includes(ext)) return "file-archive";
  if (ext === "json") return "file-json";
  if (["xls", "xlsx", "csv", "tsv"].includes(ext)) return "file-spreadsheet";
  if (["js", "ts", "tsx", "jsx", "vue", "rs", "py", "java", "go", "c", "cpp", "h", "css", "html", "sh", "yaml", "yml", "toml", "xml"].includes(ext)) return "file-code";
  return "file-text";
}

function rowTabIndex(e: ShareEntry) {
  return (activePath.value ?? visibleEntries.value[0]?.path) === e.path ? 0 : -1;
}
function focusRow(path: string) {
  activePath.value = path;
  const rows = treeRef.value?.querySelectorAll<HTMLElement>('[role="treeitem"]');
  rows?.forEach((row) => {
    if (row.dataset.sharePath === path) row.focus();
  });
}
/** 行点击：目录展开/收起，文件只做选中（下载必须点行尾按钮，防误触）。 */
function onRowClick(e: ShareEntry) {
  activePath.value = e.path;
  if (e.is_dir && hasChild(e.path)) void toggleDir(e.path);
}
/**
 * VSCode / GitHub 文件树式键盘交互：
 * ↑↓ 移动、Home/End 首尾、→ 展开或进首个子项、← 收起或回父目录、
 * Enter 目录切换 / 文件下载、Space 目录切换。内层按钮（下载/加载更多）事件不拦截。
 */
function onTreeKeydown(ev: KeyboardEvent) {
  const target = ev.target as HTMLElement | null;
  const row = target?.closest<HTMLElement>('[role="treeitem"]');
  if (!target || !row || target !== row) return;
  const path = row.dataset.sharePath ?? "";
  const list = visibleEntries.value;
  const idx = list.findIndex((e) => e.path === path);
  const entry = list[idx];
  if (!entry) return;
  const move = (i: number) => {
    const next = list[i];
    if (!next) return;
    ev.preventDefault();
    focusRow(next.path);
  };
  if (ev.key === "ArrowDown") return move(idx + 1);
  if (ev.key === "ArrowUp") return move(idx - 1);
  if (ev.key === "Home") return move(0);
  if (ev.key === "End") return move(list.length - 1);
  if (ev.key === "ArrowRight") {
    if (!entry.is_dir) return;
    ev.preventDefault();
    if (!isExpanded(path)) {
      if (hasChild(path)) void toggleDir(path);
    } else {
      const child = list[idx + 1];
      if (child && depth(child.path) > depth(path)) focusRow(child.path);
    }
    return;
  }
  if (ev.key === "ArrowLeft") {
    ev.preventDefault();
    if (entry.is_dir && isExpanded(path)) {
      void toggleDir(path);
      return;
    }
    if (depth(path) > 0) {
      const parent = list
        .filter((e) => e.is_dir && path.startsWith(`${e.path}/`))
        .sort((a, b) => b.path.length - a.path.length)[0];
      if (parent) focusRow(parent.path);
    }
    return;
  }
  if (ev.key === "Enter") {
    ev.preventDefault();
    if (entry.is_dir) {
      if (hasChild(path)) void toggleDir(path);
    } else void download(entry);
    return;
  }
  if (ev.key === " ") {
    ev.preventDefault();
    if (entry.is_dir && hasChild(path)) void toggleDir(path);
  }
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
  activePath.value = null;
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
  archiveError.value = "";
  // 已结束的结果面板跟着旧会话收掉；准备中/下载中的归档属于全局传输，切人会话也要继续跑完。
  if (archivePhase.value === "done" || archivePhase.value === "failed") resetArchiveResult();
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
/** 可见行：按父目录递归展开，保证树顺序（子项紧跟自己的父目录，而不是全堆在根条目之后）。 */
const visibleEntries = computed<ShareEntry[]>(() => {
  const open = expanded.value;
  if (legacyFullTree.value) {
    return legacyFullTree.value.filter((e) => {
      const parts = e.path.split("/");
      for (let i = 1; i < parts.length; i++) {
        if (!open.has(parts.slice(0, i).join("/"))) return false;
      }
      return true;
    });
  }
  const out: ShareEntry[] = [];
  const visit = (rows: readonly ShareEntry[]) => {
    for (const e of rows) {
      out.push(e);
      if (!e.is_dir || !open.has(e.path)) continue;
      const children = loadedChildren.value[e.path];
      if (children) visit(children);
    }
  };
  visit(loadedChildren.value[""] ?? snapshot.value?.entries ?? []);
  return out;
});
watch(visibleEntries, (list) => {
  if (activePath.value && !list.some((e) => e.path === activePath.value)) activePath.value = null;
});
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
/**
 * 2026-12-16：macOS 26.3+/27 的 AppKit 会让 `+[NSSavePanel savePanel]` 返回 NULL，
 * `rfd` / tauri-plugin-dialog 因此会直接把主线程 panic 掉（用户 dev 真机实测）。
 * 归档改为直接落到应用的「文件接收目录」（与单文件共享下载、聊天收文件同一处），
 * 不再弹系统保存对话框；完成后面板给出真实保存路径与「打开所在文件夹」。
 */
type ArchivePhase = "preparing" | "downloading" | "done" | "failed";
const archivePhase = ref<ArchivePhase | null>(null);
const archiveOwnerId = ref("");
const archiveRootPath = ref("");
const archiveFileName = ref("");
const archiveSavedPath = ref("");
const archiveError = ref("");
const archiveSlow = ref(false);
const archiveTransfer = computed(() => chat.transfers.find((row) => row.id === archiveTransferId.value) ?? null);
const archiveInFlight = computed(() => archivePhase.value === "preparing" || archivePhase.value === "downloading");
function folderDownloadBusyAt(path: string) {
  return (archiveBusy.value || archiveInFlight.value)
    && archiveOwnerId.value === snapshot.value?.friendId
    && archiveRootPath.value === path;
}
const archiveProgress = computed(() => {
  const row = archiveTransfer.value;
  if (!row) return 0;
  return Math.max(0, Math.min(1, row.progress ?? 0));
});
let archiveListenScope: ReturnType<typeof createInitScope> | null = null;
let archiveSlowTimer: ReturnType<typeof setTimeout> | undefined;
let archiveHardTimer: ReturnType<typeof setTimeout> | undefined;
let archiveTransferWaitTimer: ReturnType<typeof setTimeout> | undefined;
const ARCHIVE_SLOW_HINT_MS = 15_000;
const ARCHIVE_WAIT_LIMIT_MS = 11 * 60 * 1000;
const ARCHIVE_TRANSFER_WAIT_MS = 90_000;

function clearArchiveSlowTimer() {
  if (archiveSlowTimer) clearTimeout(archiveSlowTimer);
  archiveSlowTimer = undefined;
  archiveSlow.value = false;
}
function clearTransferWaitTimer() {
  if (archiveTransferWaitTimer) clearTimeout(archiveTransferWaitTimer);
  archiveTransferWaitTimer = undefined;
}
function clearArchiveTimers() {
  clearArchiveSlowTimer();
  if (archiveHardTimer) clearTimeout(archiveHardTimer);
  archiveHardTimer = undefined;
  clearTransferWaitTimer();
}
/** 已收到「对方受理」但 FileOffer 还没到：90 秒内没拿到真实传输行就判失败，不让面板永远卡住。 */
function armTransferWaitTimer() {
  if (archiveTransferWaitTimer || archiveTransfer.value) return;
  archiveTransferWaitTimer = setTimeout(() => {
    archiveTransferWaitTimer = undefined;
    if (archivePhase.value === "downloading" && !archiveTransfer.value) {
      archiveTransferId.value = "";
      const message = t("share.archiveError.transferTimeout");
      failArchive(message);
      app.toast(message, "error");
    }
  }, ARCHIVE_TRANSFER_WAIT_MS);
}
function enterArchiveDownloading() {
  if (archivePhase.value === "preparing") archivePhase.value = "downloading";
  clearArchiveSlowTimer();
  if (archiveTransfer.value) clearTransferWaitTimer();
  else armTransferWaitTimer();
}
function disposeArchiveListener() {
  archiveListenScope?.dispose();
  archiveListenScope = null;
}
/**
 * 已知归档错误码 → 友好文案键；未命中返回 null。
 * ⚠️ 必须拿**原始错误串**判断：`detailText()` 会剥掉 `code=...` 前缀，剥完就认不出码了。
 */
function archiveErrorKey(raw: string): string | null {
  const text = raw || "";
  if (text.includes("SHARE_ARCHIVE_CAPABILITY_UNKNOWN")) return t("share.archiveError.capabilityUnknown");
  if (text.includes("plan_expired")) return t("share.archiveError.planExpired");
  if (text.includes("plan_not_complete") || text.includes("plan_binding_mismatch")) return t("share.archiveError.planInvalid");
  if (text.includes("archive_busy")) return t("share.archiveError.busy");
  if (text.includes("source_changed")) return t("share.archiveError.sourceChanged");
  if (text.includes("archive_timeout")) return t("share.archiveError.timeout");
  if (text.includes("file_limit") || text.includes("archive_size_limit")) return t("share.archiveError.tooLarge");
  if (text.includes("root_unavailable")) return t("share.archiveError.rootUnavailable");
  if (text.includes("share_dir_not_set")) return t("share.archiveError.shareDirNotSet");
  if (text.includes("invalid_relative_path")) return t("share.archiveError.invalidPath");
  if (text.includes("ledger_write_failed") || text.includes("archive_task_failed")) return t("share.archiveError.writeFailed");
  return null;
}
/** 后端原始错误串 → 可上屏文案；没有对应项时只保留中文短句，英文技术串回落通用提示。 */
function archiveErrorText(raw: string): string {
  return archiveErrorKey(raw) ?? (/[\u4e00-\u9fa5]/.test(raw) ? raw : t("share.archiveFail"));
}
/** 归档计划预览里的 io_error 原因：已知码翻译，OS/IO 原始英文串不外泄。 */
function archivePlanErrorText(error: string | null): string {
  if (!error) return t("share.archiveError");
  return archiveErrorKey(error) ?? t("share.archiveError");
}
/** 抛出的异常 → 可上屏文案：优先认原始串里的码，其次用 detailText 归一化后的人话。 */
function archiveErrorFrom(err: unknown): string {
  const raw = rawErrorMessage(err);
  const human = detailText(err, { log: true });
  return archiveErrorKey(raw) ?? (human || raw || t("share.archiveFail"));
}
function resetArchiveResult() {
  clearArchiveTimers();
  disposeArchiveListener();
  archivePhase.value = null;
  archiveOwnerId.value = "";
  archiveRootPath.value = "";
  archiveFileName.value = "";
  archiveSavedPath.value = "";
  archiveError.value = "";
  archiveTransferId.value = "";
  archiveBusy.value = false;
}
function failArchive(message: string) {
  clearArchiveTimers();
  disposeArchiveListener();
  // 失败发生在切走会话之后：不在别的会话里留一个「重试」会把对方路径发给当前好友。
  if (archiveOwnerId.value && snapshot.value?.friendId !== archiveOwnerId.value) {
    resetArchiveResult();
    return;
  }
  archivePhase.value = "failed";
  archiveError.value = message;
}
function finishArchive(savedPath: string) {
  clearArchiveTimers();
  disposeArchiveListener();
  archivePhase.value = "done";
  archiveSavedPath.value = savedPath;
  archiveError.value = "";
  app.toast(
    t("share.toast.archiveSaved", { path: savedPath || archiveFileName.value || t("share.archiveTitle") }),
    "success",
  );
  void loadHistory();
}
function startArchiveTimers() {
  clearArchiveTimers();
  archiveSlowTimer = setTimeout(() => {
    if (archivePhase.value === "preparing") archiveSlow.value = true;
  }, ARCHIVE_SLOW_HINT_MS);
  archiveHardTimer = setTimeout(() => {
    if (archivePhase.value === "preparing") {
      archiveTransferId.value = "";
      const message = t("share.archiveError.timeout");
      failArchive(message);
      app.toast(message, "error");
    }
  }, ARCHIVE_WAIT_LIMIT_MS);
}
async function listenCommit(planId: string, ownerId: string) {
  disposeArchiveListener();
  const scope = createInitScope();
  archiveListenScope = scope;
  const unlisten = await api.onShareArchiveCommit((event) => {
    if (event.planId !== planId || event.from !== ownerId) return;
    if (archivePhase.value === null || archivePhase.value === "done" || archivePhase.value === "failed") return;
    if (event.accepted) {
      enterArchiveDownloading();
      disposeArchiveListener();
      return;
    }
    archiveTransferId.value = "";
    const message = archiveErrorText(event.error ?? "");
    failArchive(message);
    app.toast(`${t("share.toast.archiveFail")}${t("common.sep.colon")}${message}`, "error");
  });
  scope.onDispose(unlisten);
}
watch(
  () => `${archiveTransfer.value?.id ?? ""}:${archiveTransfer.value?.status ?? ""}:${archivePhase.value ?? ""}`,
  () => {
    const row = archiveTransfer.value;
    if (!row || archivePhase.value === null || archivePhase.value === "done" || archivePhase.value === "failed") return;
    if (archivePhase.value === "preparing") archivePhase.value = "downloading";
    clearArchiveSlowTimer();
    clearTransferWaitTimer();
    if (row.status === "done") {
      const savedPath = row.path ?? "";
      archiveTransferId.value = "";
      finishArchive(savedPath);
      return;
    }
    if (row.status === "failed" || row.status === "rejected") {
      archiveTransferId.value = "";
      failArchive(t("share.archiveFail"));
      return;
    }
    if (row.status === "cancelled") {
      archiveTransferId.value = "";
      failArchive(t("share.archiveCancelled"));
    }
  },
);
async function openArchiveFolder() {
  try {
    await api.openDownloadsDir();
  } catch (err) {
    app.toastError(err, t("share.archiveOpenFail"));
  }
}
const archiveReason = computed(() => {
  const status = archivePlan.value?.status;
  return status ? t(`share.archiveReason.${status}`) : "";
});
const EXCLUSION_REASON_KEYS: Record<string, string> = {
  symlink: "share.exclusion.symlink",
  hidden: "share.exclusion.hidden",
  special: "share.exclusion.special",
  depth: "share.exclusion.depth",
  // 后端用 snake_case 的 unsafe_name；词典键是 camelCase，原先写 `t(\`share.exclusion.${reason}\`)` 会查不到。
  unsafe_name: "share.exclusion.unsafeName",
  non_utf8_name: "share.exclusion.nonUtf8Name",
};
function exclusionReason(reason: string) {
  const key = EXCLUSION_REASON_KEYS[reason];
  return key ? t(key) : reason;
}
const historyRole = ref<"owner" | "downloader">("owner");
const historyStatus = ref("all");
const historyQuery = ref("");
const deferredHistoryQuery = refDebounced(historyQuery, INPUT_DEFER_MS);
const historyRoleOptions = computed(() => [
  { value: "owner", label: t("share.historyOwner") },
  { value: "downloader", label: t("share.historyDownloader") },
]);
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
const entriesLoading = ref<Record<string, boolean>>({});
const entriesErrors = ref<Record<string, string>>({});
async function toggleHistoryEntries(event: ShareDownloadEvent) {
  const id = event.eventId;
  if (expandedEventId.value === id) {
    expandedEventId.value = null;
    return;
  }
  expandedEventId.value = id;
  if (historyEntries.value[id] || entriesLoading.value[id]) return;
  entriesLoading.value = { ...entriesLoading.value, [id]: true };
  entriesErrors.value = { ...entriesErrors.value, [id]: "" };
  try {
    const rows = await api.getShareDownloadEntries(id);
    historyEntries.value = { ...historyEntries.value, [id]: rows };
  } catch (err) {
    entriesErrors.value = { ...entriesErrors.value, [id]: detailText(err, { log: true }) };
  } finally {
    const next = { ...entriesLoading.value };
    delete next[id];
    entriesLoading.value = next;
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
      historyStatus.value === "all" ? undefined : historyStatus.value, deferredHistoryQuery.value || undefined,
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
watch(deferredHistoryQuery, () => { void loadHistory(); });
watch(() => props.open, (open) => {
  if (!open) return;
  view.value = "files";
  // 上次没确认就关窗的旧计划不跨次保留（2 分钟后计划本身也会过期）；已完成/失败的结果面板继续保留，
  // 用户重新打开弹窗还能看到保存路径或直接点「重试」，直到自己点「完成/关闭」或切换会话。
  if (archivePhase.value === null) {
    archivePlan.value = null;
    archiveError.value = "";
  }
  void loadHistory();
}, { immediate: true });
onBeforeUnmount(() => {
  clearArchiveTimers();
  disposeArchiveListener();
});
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
  // 上一次已完成/失败的归档面板不跟新的下载意图叠在一起。
  if (archivePhase.value === "done" || archivePhase.value === "failed") resetArchiveResult();
  if (!privacyAcknowledged.value) {
    pendingArchivePath.value = path;
    archiveRootPath.value = path;
    showPrivacy.value = true;
    return;
  }
  archiveBusy.value = true;
  archiveError.value = "";
  archivePlan.value = null;
  archiveOwnerId.value = owner;
  archiveRootPath.value = path;
  try {
    // complete 也只落预览，必须由用户明确确认后才提交归档计划。
    const plan = await api.requestShareArchivePlan(owner, path);
    if (snapshot.value?.friendId !== owner) return;
    archivePlan.value = plan;
  } catch (err) {
    if (snapshot.value?.friendId !== owner) return;
    const raw = rawErrorMessage(err);
    if (raw.includes("SHARE_ARCHIVE_UNSUPPORTED")) {
      archivePlan.value = null;
      app.toast(t("share.toast.legacyBatch"), "info");
      await legacyDownloadDir({ name: path || friendName(), path, is_dir: true, size: 0 });
    } else {
      archiveError.value = archiveErrorFrom(err);
    }
  } finally { archiveBusy.value = false; }
}
async function downloadBatch(batch: ShareArchiveBatch) {
  const plan = archivePlan.value;
  if (!plan || archiveBusy.value || archiveInFlight.value) return;
  const exact = entries.value.find((entry) => entry.path === batch.path);
  // 新端明确告诉批次是目录还是文件；旧端缺字段时按已加载树兜底判断。
  const isFile = batch.isDir === false || (batch.isDir !== true && !!exact && !exact.is_dir);
  if (isFile) {
    archivePlan.value = null;
    await download(exact ?? { name: batch.name, path: batch.path, is_dir: false, size: 0 });
    return;
  }
  if (batch.path === plan.rootPath) {
    archivePlan.value = null;
    await legacyDownloadDir(exact ?? { name: batch.name, path: batch.path, is_dir: true, size: 0 });
    return;
  }
  await requestArchivePlan(batch.path);
}
async function confirmArchive() {
  const plan = archivePlan.value;
  if (!plan || plan.status !== "complete" || plan.fileCount === 0 || archiveBusy.value || archiveInFlight.value) return;
  archiveBusy.value = true;
  const baseName = plan.rootPath.split("/").filter(Boolean).pop() || friendName() || "shared";
  try {
    await listenCommit(plan.planId, plan.ownerId);
    archivePlan.value = null;
    archiveError.value = "";
    archiveSavedPath.value = "";
    archiveOwnerId.value = plan.ownerId;
    archiveRootPath.value = plan.rootPath;
    archiveFileName.value = `${baseName}.zip`;
    archiveTransferId.value = "";
    archiveSlow.value = false;
    archivePhase.value = "preparing";
    startArchiveTimers();
    const committed = await api.commitShareArchive(plan.ownerId, plan);
    // 早到的拒绝应答已经把状态落到 failed；此时不再把 transferId 挂上去。
    if (!archiveInFlight.value) return;
    archiveTransferId.value = committed.transferId;
    chat.refreshTransfers();
  } catch (err) {
    archivePlan.value = null;
    archiveTransferId.value = "";
    failArchive(archiveErrorFrom(err));
    app.toastError(err, t("share.toast.archiveFail"));
  } finally {
    archiveBusy.value = false;
  }
}
async function retryArchive() {
  const path = archiveRootPath.value;
  resetArchiveResult();
  view.value = "files";
  await requestArchivePlan(path);
  if (archivePlan.value?.status === "complete" && archivePlan.value.fileCount > 0) await confirmArchive();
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
  <BaseModal :open="open" :title="t('share.title', { name: friendName() })" width="max-w-2xl" @close="emit('close')">
    <template #header>
      <div class="space-y-3">
        <div class="flex items-center justify-between gap-3">
          <p class="min-w-0 text-meta leading-5 text-[var(--gosslan-text-2)]">{{ t("share.desc") }}</p>
          <button
            class="tap-safe flex h-8 w-8 shrink-0 items-center justify-center rounded-full text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-hover)] hover:text-[var(--gosslan-text)] disabled:opacity-40"
            :disabled="!peerOnline"
            :title="t('share.refresh')"
            :aria-label="t('share.refreshAria')"
            @click="load"
          >
            <Spinner v-if="loading" size-class="h-4 w-4" decorative />
            <Icon v-else name="refresh-cw" class="h-4 w-4" />
          </button>
        </div>
        <!-- 2026-12-16 重做：共享目录与下载记录拆成顶层分段控件，互不叠加。 -->
        <SegmentedControl v-model="view" :options="viewOptions" size="sm" :aria-label="t('share.tabsAria')" />
      </div>
    </template>

    <div class="space-y-3">
      <div v-if="view === 'files' && truncated && entries.length > 0" class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-warning-soft)] px-3 py-2 text-caption text-[var(--gosslan-warning-text-ink)]" role="status">
        {{ t("share.truncated", { count: entries.length }) }}
      </div>

      <!-- 离线：说明白"为什么没有列表"（点对点直连，没有中转可退），而不是让用户等一个必然失败的读取。
           有旧清单时保留它（那是上次在线读到的），只在上方提示一行并禁用下载。 -->
      <div
        v-if="view === 'files' && !peerOnline"
        class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-warning-soft)] px-3 py-2 text-caption text-[var(--gosslan-warning-text-ink)]"
        role="status"
      >
        {{ entries.length > 0 ? t("share.offlineBanner") : t("share.offlineHint") }}
      </div>

    <!-- 下载记录页：与共享目录树分段互斥，进入弹窗默认看共享目录。 -->
    <div v-if="view === 'history'" class="space-y-3">
      <SegmentedControl v-model="historyRole" :options="historyRoleOptions" size="xs" :aria-label="t('share.history')" />
      <div class="flex gap-2">
        <SettingsSelect
          v-model="historyStatus"
          :options="historyStatusOptions"
          :select-label="t('share.filterStatus')"
          trigger-class="h-9 min-w-0 flex-1"
          class="min-w-0 flex-1"
        />
        <div class="relative min-w-0 flex-1">
          <Icon name="search" class="pointer-events-none absolute left-3 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-[var(--gosslan-text-2)]" aria-hidden="true" />
          <input
            v-model="historyQuery"
            class="h-9 w-full min-w-0 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-field-border)] bg-[var(--gosslan-field)] pl-9 pr-3 text-meta outline-none transition focus:border-[var(--gosslan-primary)]"
            :placeholder="t('share.filterPath')"
            :aria-label="t('share.filterPath')"
          />
        </div>
      </div>
      <div v-if="historyLoading" class="flex items-center gap-2 py-1 text-meta text-[var(--gosslan-text-2)]">
        <Spinner size-class="h-3.5 w-3.5" decorative />
        {{ t("share.loading") }}
      </div>
      <div v-if="historyError" class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-danger-soft)] px-3 py-2 text-meta text-[var(--gosslan-danger-ink)]" role="alert">
        {{ t("errors.toastJoined", { prefix: t("share.historyLoadFail"), detail: historyError }) }}
      </div>
      <div v-if="pendingHistoryDelete" class="rounded-[var(--gosslan-radius-lg)] bg-[var(--gosslan-warning-soft)] p-3 text-meta" role="alert">
        <div class="mb-1 font-medium">{{ t("share.historyDeleteTitle") }}</div>
        <p class="mb-3 text-[var(--gosslan-text-2)]">{{ t("share.historyDeleteBody", { path: pendingHistoryDelete.rootPath || "/" }) }}</p>
        <div class="flex justify-end gap-2">
          <SecondaryBtn size="xs" :disabled="historyDeleting" @click="cancelRemoveHistory">{{ t("common.cancel") }}</SecondaryBtn>
          <DangerBtn size="xs" :disabled="historyDeleting" @click="confirmRemoveHistory">{{ t("share.historyDeleteConfirm") }}</DangerBtn>
        </div>
      </div>
      <StateBlock v-if="!historyLoading && !historyError && history.length === 0" compact kind="empty" :title="t('share.historyEmpty')" />
      <div v-if="history.length > 0" class="overflow-hidden rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)]">
        <div v-for="event in history" :key="event.eventId" class="border-b border-[var(--gosslan-divider)] px-3 py-2.5 text-meta last:border-b-0">
          <div class="flex items-start gap-2">
            <span class="mt-0.5 flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-hover)] text-[var(--gosslan-text-2)]" aria-hidden="true">
              <Icon name="file-archive" class="h-4 w-4" />
            </span>
            <div class="min-w-0 flex-1">
              <div class="truncate font-medium" :title="event.rootPath">{{ event.rootPath || "/" }}</div>
              <div class="mt-0.5 truncate text-caption text-[var(--gosslan-text-2)]" :title="t('share.historyPeer', { nickname: event.peerNickname, size: formatBytes(event.size), status: t(`share.status.${event.status}`) })">{{ t("share.historyPeer", { nickname: event.peerNickname, size: formatBytes(event.size), status: t(`share.status.${event.status}`) }) }}</div>
            </div>
            <div class="flex shrink-0 items-center gap-0.5">
              <button
                type="button"
                class="tap-safe flex h-7 items-center gap-1 rounded-[var(--gosslan-radius-sm)] px-2 text-caption text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]"
                :aria-expanded="expandedEventId === event.eventId"
                @click="toggleHistoryEntries(event)"
              >
                <Icon name="chevron-right" class="h-3.5 w-3.5 transition-transform duration-[var(--gosslan-duration-fast)] motion-reduce:transition-none" :class="expandedEventId === event.eventId ? 'rotate-90' : ''" />
                {{ expandedEventId === event.eventId ? t("share.hideEntries") : t("share.showEntries") }}
              </button>
              <button v-if="event.status === 'completed_unconfirmed'" type="button" class="tap-safe h-7 rounded-[var(--gosslan-radius-sm)] px-2 text-caption text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]" @click="requestRemoveHistory(event)">{{ t("share.abandonReceipt") }}</button>
              <button v-else type="button" class="tap-safe h-7 rounded-[var(--gosslan-radius-sm)] px-2 text-caption text-[var(--gosslan-danger-ink)] transition hover:bg-[var(--gosslan-hover)]" @click="requestRemoveHistory(event)">{{ t("common.delete") }}</button>
            </div>
          </div>
          <div v-if="expandedEventId === event.eventId" class="ml-9 mt-2 rounded-[var(--gosslan-radius-md)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-bg)] p-2">
            <div v-if="entriesLoading[event.eventId]" class="flex items-center gap-2 text-caption text-[var(--gosslan-text-2)]">
              <Spinner size-class="h-3 w-3" decorative />
              {{ t("share.loading") }}
            </div>
            <div v-else-if="entriesErrors[event.eventId]" class="text-caption text-[var(--gosslan-danger-ink)]" role="alert">{{ entriesErrors[event.eventId] }}</div>
            <ul v-else-if="historyEntries[event.eventId]?.length" class="max-h-44 space-y-0.5 overflow-auto">
              <li v-for="item in historyEntries[event.eventId]" :key="item.path" class="flex items-center justify-between gap-3 rounded-[var(--gosslan-radius-sm)] px-1.5 py-0.5 text-caption">
                <span class="flex min-w-0 items-center gap-1.5">
                  <Icon :name="item.isDir ? 'folder' : fileIcon(item.path)" class="h-3.5 w-3.5 shrink-0" :class="item.isDir ? 'text-[var(--gosslan-warning-ink)]' : 'text-[var(--gosslan-text-2)]'" />
                  <span class="min-w-0 truncate" :title="item.path">{{ item.path }}</span>
                </span>
                <span class="shrink-0 tabular-nums text-[var(--gosslan-text-2)]">{{ item.isDir ? t("share.folder") : formatBytes(item.size) }}</span>
              </li>
            </ul>
            <div v-else class="text-caption text-[var(--gosslan-text-2)]">{{ t("share.historyEntriesEmpty") }}</div>
          </div>
        </div>
      </div>
    </div>

    <div v-if="view === 'files' && showPrivacy" class="rounded-[var(--gosslan-radius-lg)] bg-[var(--gosslan-warning-soft)] p-3 text-meta" role="dialog" :aria-label="t('share.privacyTitle')">
      <div class="mb-1 font-medium">{{ t("share.privacyTitle") }}</div>
      <p class="mb-2 text-[var(--gosslan-text-2)]">{{ t("share.privacyBody") }}</p>
      <PrimaryBtn size="xs" @click="acknowledgePrivacy">{{ t("share.privacyAccept") }}</PrimaryBtn>
    </div>
    <div v-if="view === 'files' && archiveError && archivePhase === null" class="flex items-start justify-between gap-2 rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-danger-soft)] px-3 py-2 text-caption text-[var(--gosslan-danger-ink)]" role="alert">
      <span class="min-w-0 break-words">{{ archiveError }}</span>
      <button type="button" class="tap-safe shrink-0 rounded-[var(--gosslan-radius-sm)] px-1.5 underline" @click="archiveError = ''">{{ t("common.close") }}</button>
    </div>
    <div v-if="view === 'files' && archivePlan" class="rounded-[var(--gosslan-radius-lg)] bg-[var(--gosslan-warning-soft)] p-3 text-meta" role="region" :aria-label="t('share.archiveTitle')">
      <template v-if="archivePlan.status === 'complete'">
        <template v-if="archivePlan.fileCount === 0">
          <div class="mb-1 font-medium">{{ t("share.archiveEmptyTitle") }}</div>
          <p class="mb-2 text-[var(--gosslan-text-2)]">{{ t("share.archiveEmpty") }}</p>
          <div class="flex justify-end">
            <SecondaryBtn size="xs" @click="archivePlan = null">{{ t("common.close") }}</SecondaryBtn>
          </div>
        </template>
        <template v-else>
          <div class="mb-1 font-medium">{{ t("share.archiveConfirmTitle") }}</div>
          <p class="mb-1 text-[var(--gosslan-text-2)]">{{ t("share.archiveSummary", { count: archivePlan.fileCount, size: formatBytes(archivePlan.totalBytes) }) }}</p>
          <p class="mb-2 text-caption text-[var(--gosslan-text-2)]">{{ t("share.archiveSaveHint") }}</p>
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
      </template>
      <template v-else-if="archivePlan.status === 'io_error'">
        <div class="mb-1 font-medium">{{ t("share.archiveErrorTitle") }}</div>
        <p class="mb-2 text-[var(--gosslan-text-2)]">{{ archivePlanErrorText(archivePlan.error) }}</p>
        <div class="flex justify-end">
          <SecondaryBtn size="xs" @click="archivePlan = null">{{ t("common.close") }}</SecondaryBtn>
        </div>
      </template>
      <template v-else>
        <div class="mb-1 font-medium">{{ t("share.batchTitle") }}</div>
        <p class="mb-2 text-[var(--gosslan-text-2)]">{{ t("share.batchReason", { reason: archiveReason, count: archivePlan.fileCount }) }}</p>
        <div class="mb-2 flex flex-wrap gap-1.5">
          <SecondaryBtn v-for="batch in archivePlan.batches" :key="batch.path" size="xs" :disabled="archiveBusy" @click="downloadBatch(batch)">{{ batch.name }}</SecondaryBtn>
        </div>
        <p v-if="archivePlan.batches.length === 0" class="mb-2 text-[var(--gosslan-text-2)]">{{ t("share.batchEmpty") }}</p>
        <div class="flex justify-end">
          <button type="button" class="tap-safe rounded-[var(--gosslan-radius-sm)] px-2 py-1 text-caption text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)]" @click="archivePlan = null">{{ t("common.close") }}</button>
        </div>
      </template>
    </div>

    <div
      v-if="archivePhase"
      data-share-archive-progress
      :data-phase="archivePhase"
      class="rounded-[var(--gosslan-radius-lg)] p-3 text-meta"
      :class="archivePhase === 'failed' ? 'bg-[var(--gosslan-danger-soft)]' : 'bg-[var(--gosslan-hover)]'"
      :role="archivePhase === 'failed' ? 'alert' : 'status'"
    >
      <template v-if="archivePhase === 'preparing'">
        <div class="flex items-center justify-between gap-2">
          <span class="flex min-w-0 flex-1 items-center gap-2">
            <Spinner size-class="h-3.5 w-3.5" decorative />
            <span class="min-w-0 break-words">{{ archiveSlow ? t("share.archivePreparingSlow") : t("share.archivePreparing") }}</span>
          </span>
          <span v-if="archiveFileName" class="max-w-[45%] shrink-0 truncate font-mono text-caption text-[var(--gosslan-text-2)]" :title="archiveFileName">{{ archiveFileName }}</span>
        </div>
        <p class="mt-1.5 text-caption text-[var(--gosslan-text-2)]">{{ t("share.archiveBackgroundHint") }}</p>
      </template>
      <template v-else-if="archivePhase === 'downloading'">
        <div class="mb-1 flex items-center justify-between gap-2">
          <span>{{ archiveTransfer ? t("share.archiveProgress", { percent: Math.round(archiveProgress * 100), received: formatBytes(Math.round((archiveTransfer?.size ?? 0) * archiveProgress)), total: formatBytes(archiveTransfer?.size ?? 0) }) : t("share.archivePreparing") }}</span>
          <span class="font-mono text-[var(--gosslan-text-2)]">{{ Math.round(archiveProgress * 100) }}%</span>
        </div>
        <div class="h-1.5 overflow-hidden rounded-full bg-[var(--gosslan-border)]" role="progressbar" :aria-valuemin="0" :aria-valuemax="100" :aria-valuenow="Math.round(archiveProgress * 100)">
          <div class="h-full origin-left bg-[var(--gosslan-primary)] transition-transform" :style="{ transform: `scaleX(${archiveProgress})` }"></div>
        </div>
        <p class="mt-1.5 text-caption text-[var(--gosslan-text-2)]">{{ t("share.archiveBackgroundHint") }}</p>
      </template>
      <template v-else-if="archivePhase === 'done'">
        <div class="flex items-start gap-2">
          <Icon name="check-circle2" class="mt-0.5 h-4 w-4 shrink-0 text-[var(--gosslan-accent-ink)]" />
          <div class="min-w-0 flex-1">
            <div class="font-medium">{{ t("share.archiveSavedTitle") }}</div>
            <p class="mt-0.5 break-all text-caption text-[var(--gosslan-text-2)]">{{ archiveSavedPath || archiveFileName }}</p>
          </div>
        </div>
        <div class="mt-2 flex justify-end gap-2">
          <SecondaryBtn size="xs" @click="openArchiveFolder">{{ t("share.archiveOpenFolder") }}</SecondaryBtn>
          <PrimaryBtn size="xs" @click="resetArchiveResult">{{ t("share.archiveDone") }}</PrimaryBtn>
        </div>
      </template>
      <template v-else>
        <div class="flex items-start gap-2">
          <Icon name="alert-circle" class="mt-0.5 h-4 w-4 shrink-0 text-[var(--gosslan-danger-ink)]" />
          <div class="min-w-0 flex-1">
            <div class="font-medium">{{ t("share.archiveFailTitle") }}</div>
            <p class="mt-0.5 break-words text-caption text-[var(--gosslan-text-2)]">{{ archiveError || t("share.archiveFail") }}</p>
          </div>
        </div>
        <div class="mt-2 flex justify-end gap-2">
          <SecondaryBtn size="xs" @click="resetArchiveResult">{{ t("common.close") }}</SecondaryBtn>
          <PrimaryBtn size="xs" @click="retryArchive">{{ t("share.archiveRetry") }}</PrimaryBtn>
        </div>
      </template>
    </div>

    <div
      v-if="view === 'files' && error"
      class="rounded-[var(--gosslan-radius-md)] bg-[var(--gosslan-danger-soft)] px-3 py-2 text-caption text-[var(--gosslan-danger-ink)]"
      role="alert"
    >
      {{ t("errors.toastJoined", { prefix: t("share.loadFail"), detail: error }) }}
      <button v-if="entries.length > 0" type="button" class="ml-2 underline" @click="load">{{ t("common.retry") }}</button>
    </div>

    <!-- 递归目录树：Apple inset grouped 容器 + GitHub/VSCode 文件树交互
         （树行 roving tabindex、↑↓/Home/End/→/← 导航、缩进参考线、单枚 chevron 旋转、
         行尾轻量下载动作、文件按扩展名识别图标）。外层 BaseModal 已有滚动，不再嵌套第二层滚动。 -->
    <div
      v-if="view === 'files'"
      class="overflow-hidden rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-divider)] bg-[var(--gosslan-panel)]"
    >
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
        v-else
        ref="treeRef"
        role="tree"
        :aria-label="t('share.treeAria')"
        class="py-1"
        @keydown="onTreeKeydown"
      >
        <div
          v-for="e in visibleEntries"
          :key="e.path"
          role="treeitem"
          :data-share-path="e.path"
          :aria-level="depth(e.path) + 1"
          :aria-expanded="e.is_dir ? isExpanded(e.path) : undefined"
          :aria-selected="activePath === e.path"
          :tabindex="rowTabIndex(e)"
          class="group tap-safe relative mx-1 flex h-8 items-center gap-1.5 rounded-[var(--gosslan-radius-sm)] pr-1.5 text-meta outline-none transition-colors duration-[var(--gosslan-duration-fast)] focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-[var(--gosslan-focus-ring)] coarse:h-11"
          :class="activePath === e.path ? 'bg-[var(--gosslan-hover)]' : 'hover:bg-[var(--gosslan-hover)]'"
          :style="{ paddingLeft: `${8 + depth(e.path) * 16}px` }"
          @focus="activePath = e.path"
          @click="onRowClick(e)"
        >
          <!-- 祖先层级参考线（VSCode/树形结构）：与父级 chevron 中心对齐、逐行连成竖线。 -->
          <span
            v-for="level in depth(e.path)"
            :key="level"
            class="pointer-events-none absolute inset-y-0 w-px bg-[var(--gosslan-divider)]"
            :style="{ left: `${16 + (level - 1) * 16}px` }"
            aria-hidden="true"
          ></span>
          <!-- 目录一条分支、文件一条分支：各自内部自洽，避免同条件下另起一条 v-if 链。 -->
          <template v-if="e.is_dir">
            <span
              class="flex h-4 w-4 shrink-0 items-center justify-center text-[var(--gosslan-text-2)]"
              :title="isExpanded(e.path) ? t('share.collapseDir') : t('share.expandDir')"
              aria-hidden="true"
            >
              <Spinner v-if="loadingDirs.has(e.path)" size-class="h-3.5 w-3.5" decorative />
              <Icon
                v-else-if="hasChild(e.path)"
                name="chevron-right"
                class="h-3.5 w-3.5 transition-transform duration-[var(--gosslan-duration-fast)] motion-reduce:transition-none"
                :class="isExpanded(e.path) ? 'rotate-90' : ''"
              />
            </span>
            <Icon :name="isExpanded(e.path) ? 'folder-open' : 'folder'" class="h-4 w-4 shrink-0 text-[var(--gosslan-warning-ink)]" />
            <span data-share-entry class="min-w-0 flex-1 truncate select-none" :title="dirErrors[e.path] || e.name">{{ e.name }}</span>
            <Icon v-if="dirErrors[e.path]" name="alert-circle" class="h-3.5 w-3.5 shrink-0 text-[var(--gosslan-danger-ink)]" :title="dirErrors[e.path]" />
            <!-- 整目录下载：ZIP 归档，真实字节进度由 file-progress 驱动。 -->
            <span v-if="dirTasks.get(e.path)" class="shrink-0 text-caption tabular-nums text-[var(--gosslan-text-2)]">
              {{ t("share.dirProgress", { done: dirTasks.get(e.path)!.done, total: dirTasks.get(e.path)!.total }) }}
            </span>
            <button
              v-if="isExpanded(e.path) && hasMore(e.path)"
              type="button"
              data-share-load-more
              :data-path="e.path"
              class="tap-safe shrink-0 rounded-[var(--gosslan-radius-sm)] px-2 py-1 text-caption text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-pressed)] disabled:opacity-50"
              :disabled="loadingDirs.has(e.path) || !peerOnline"
              @click.stop="loadDir(e.path, true)"
            >
              <Spinner v-if="loadingDirs.has(e.path)" size-class="h-3.5 w-3.5" decorative />
              <span v-else>{{ t("share.loadMore") }}</span>
            </button>
            <button
              type="button"
              class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-pressed)] hover:text-[var(--gosslan-accent-ink)] disabled:opacity-50"
              :disabled="dirTasks.has(e.path) || !peerOnline || archiveBusy || archiveInFlight"
              :title="t('share.downloadDir')"
              :aria-label="t('share.downloadDir')"
              @click.stop="downloadDir(e)"
            >
              <Spinner v-if="dirTasks.has(e.path) || folderDownloadBusyAt(e.path)" size-class="h-3.5 w-3.5" decorative />
              <Icon v-else name="download" class="h-4 w-4" />
            </button>
          </template>
          <template v-else>
            <span class="h-4 w-4 shrink-0" aria-hidden="true"></span>
            <Icon :name="fileIcon(e.name)" class="h-4 w-4 shrink-0 text-[var(--gosslan-text-2)]" />
            <span class="min-w-0 flex-1 truncate select-none" :title="e.name">{{ e.name }}</span>
            <span class="shrink-0 text-caption tabular-nums text-[var(--gosslan-text-2)]">{{ formatBytes(e.size) }}</span>
            <button
              type="button"
              class="tap-safe flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--gosslan-radius-md)] text-[var(--gosslan-text-2)] transition hover:bg-[var(--gosslan-pressed)] hover:text-[var(--gosslan-accent-ink)] disabled:opacity-50"
              :disabled="!peerOnline"
              :title="t('common.download')"
              :aria-label="t('common.download')"
              @click.stop="download(e)"
            >
              <Icon name="download" class="h-4 w-4" />
            </button>
          </template>
        </div>
      </div>
      <button
        v-if="hasMore('')"
        type="button"
        data-share-load-more-root
        class="tap-safe flex w-full items-center justify-center gap-1.5 border-t border-[var(--gosslan-divider)] px-3 py-2 text-caption text-[var(--gosslan-accent-ink)] transition hover:bg-[var(--gosslan-hover)] disabled:opacity-50"
        :disabled="loadingDirs.has('') || !peerOnline"
        @click="loadDir('', true)"
      >
        <Spinner v-if="loadingDirs.has('')" size-class="h-3.5 w-3.5" decorative />
        <span v-else>{{ t("share.loadMore") }}</span>
      </button>
    </div>
    </div>
  </BaseModal>
</template>
