<script setup lang="ts">
import { computed, ref } from "vue";
import OverlayScroll from "@/components/ui/OverlayScroll.vue";
import { useRouter } from "vue-router";
import { pushRoute } from "@/router/navigation";
import BaseModal from "@/components/BaseModal.vue";
import Spinner from "@/components/ui/Spinner.vue";
import StateBlock from "@/components/ui/StateBlock.vue";
import { api } from "@/api";
import { t } from "@/i18n";
import { useAppStore } from "@/stores/useAppStore";
import { useChatStore } from "@/stores/useChatStore";
import {
  CANCEL_ACTIONS,
  FALLBACK_TITLE_KEYS,
  isCancellable,
  operationDetailText,
  operationStatusText,
  type OperationAction,
  type OperationRow,
} from "@/utils/taskCenter";
import { clampProgress } from "@/utils/transferSummary";
import { cancelOutcome, fileCancelKey, messageCancelNotice } from "@/utils/cancelFeedback";
import { fileFailReasonText } from "@/utils/fileFailReason";

/**
 * 统一后台任务中心（负责人 2026-10-23 提的那件："所有有进度、有目标、有完成态的任务都能看见，
 * 并且都能取消；已完成的不显示；状态归一成 排队 / 进行 / 阻塞，让人一眼看懂卡在哪个交互节点，
 * 而且能自己打通"）。
 *
 * 它取代了原来那颗只管文件的「正在传输」药丸（`TransferCenter.vue`）：文件行还在，
 * 只是并进了四份真值同一张表 —— 判定与排序全在 `utils/taskCenter`，这里只画与下发动作。
 *
 * 三条刻意的边界：
 * - **只列未完成**（`completed/cancelled/failed` 由 toast 和气泡上的回执说话）。
 *   用户原话："已经完成的在这个列表里应该是不展示"。
 * - **只给今天就能动的按钮**。`utils/taskCenter` 的 `OperationAction` 每一项都对着一条已存在的
 *   命令；点了什么都不会发生的按钮比不给按钮更糟。
 * - **取消不加二次确认**：这条动作可逆（重新发送即可），而这一轮要的是"打断没有摩擦"。
 *
 * ⚠️ 2026-10-25：浮动药丸整颗移除。入口改为会话列表页脚的「小院儿」后面
 * （用户原话："总是在界面上有点挡住使用"）。开关状态住在 `useAppStore`，
 * 页脚与面板读同一个 store，不靠 props 透传。
 */
const app = useAppStore();
const chat = useChatStore();

/**
 * 任务中心的错误档取哪一路：三路台账**只要有一路带着失败记录**就说明这张表不完整，
 * 此时"没有进行中的任务"这句空态文案是假话（INV-P36）。取第一个原因显示，
 * 三路全好时返回 null ⇒ 空态文案照旧（真正的空不受影响）。
 */
const ledgerError = computed(
  () => chat.transfersError ?? chat.contentTransfersError ?? chat.messageOpsError,
);
// 跳转的权威是路由（见下面 openConversation 里那段注释），所以这一份 router 是必需的。
const router = useRouter();

const rows = computed(() => chat.operations);

function rowTitle(row: OperationRow): string {
  // 消息行没有正文时先按业务 kind 说类型（撤回 / 窗口抖动 / 合并转发…），
  // 再退到传输类别的通用说法。两处都只认 row 上的键，不在这里再推一遍 kind。
  return row.title || t(row.titleKey ?? FALLBACK_TITLE_KEYS[row.kind]);
}

/**
 * 目标（"给谁 / 从谁那儿"）。群历史与合并卡片里的内容没有会话身份时不给这一行 ——
 * 宁可不写，也不要显一个裸 device_id 当名字（成员名口径见 `utils/memberName`）。
 */
function rowTarget(row: OperationRow): string {
  const cid = row.convId;
  if (!cid) return "";
  const name = cid.startsWith("group:")
    ? (chat.groups.find((g) => g.id === cid.slice("group:".length))?.name ?? "")
    : chat.nicknameOf(cid);
  if (!name) return "";
  if (row.kind === "file_receive" || row.kind === "content_fetch") {
    return t("task.from", { name });
  }
  return t("task.to", { name });
}

function statusText(row: OperationRow): string {
  // 映射只此一份（`utils/taskCenter::operationStatusText`），组件不再自己推第二套。
  return operationStatusText(row, t);
}

// 详情行（卡在哪一句 + 试了几次 + 还差几个人）同样只有一个家：
// `utils/taskCenter::operationDetailText` —— 长失败原因在这里换行，不进状态槽。
const detailText = (row: OperationRow): string => operationDetailText(row, t);

const busy = ref<string | null>(null);
/** 打开会话的请求令牌：后点的动作作废旧结果（IPC 不能 abort，但 UI 必须有终态）。 */
let openSeq = 0;

/**
 * 向真源补读一次清单（`refreshGroups/refreshConversations/refreshFriends` 都是现成出口，
 * 不在这里另写一份读法）。预算 3 秒：读不到就带着现有快照继续 —— 这一发不许变成永久挂起。
 * 每条各自吞掉异常：`Promise.all` 整体 reject 会冒到调用点的 catch，把一次刷新失败
 * 说成「操作失败」那种没头没尾的话。
 */
async function readListsFromSource(needGroups: boolean) {
  const jobs = needGroups
    ? [chat.refreshGroups().catch(() => {}), chat.refreshConversations().catch(() => {})]
    : [chat.refreshConversations().catch(() => {}), chat.refreshFriends().catch(() => {})];
  await withTimeout(Promise.all(jobs), 3000);
}

/**
 * 这两格失败过去只有屏幕上那一句，日志里什么都没有 ⇒ "去会话报错"这种报告只能靠猜。
 * 把判定输入写进应用日志（走 `boot.ts` 那条既有前端日志通道），下一次能直接分清
 * 是"没到达"还是"真源里确实没有这个会话"。
 */
function noteJumpFailure(which: string, cid: string, rowVisible: boolean, groupVisible: boolean) {
  void api
    .logFrontendError(
      "task-open",
      `${which} cid=${cid} active=${chat.activeConv ?? "null"} ` +
        `rowVisible=${rowVisible} groupVisible=${groupVisible}`,
    )
    .catch(() => {});
}

/** 给不可 abort 的 IPC 包一层超时：超时返回 "timeout"，底层结果被忽略。 */
function withTimeout<T>(p: Promise<T>, ms: number): Promise<T | "timeout"> {
  return new Promise<T | "timeout">((resolve, reject) => {
    const timer = window.setTimeout(() => resolve("timeout"), ms);
    p.then(
      (v) => {
        window.clearTimeout(timer);
        resolve(v);
      },
      (e) => {
        window.clearTimeout(timer);
        reject(e);
      },
    );
  });
}
const actionLabel: Record<OperationAction, string> = {
  cancel: "task.cancel",
  cancel_message: "task.cancel",
  cancel_update: "task.cancel",
  redownload_update: "task.redownloadUpdate",
  cancel_content: "task.cancel",
  retry_content: "task.retryNow",
  resend_message: "task.resendMessage",
  sync_history_now: "task.syncNow",
  cancel_history: "task.cancel",
  open_conversation: "task.openChat",
};

/** 返回一行要走的取消动作（判定真源在 utils/taskCenter，这里只取具体动作来分派）。 */
function cancelActionOf(row: OperationRow): OperationAction | null {
  return row.actions.find((a) => CANCEL_ACTIONS.includes(a as OperationAction)) ?? null;
}
/** 有取消动作的行 —— 全部取消只作用于这一份，列表里"只能重试/去会话"的行不受影响。 */
const cancellableRows = computed(() => rows.value.filter(isCancellable));

async function runAction(row: OperationRow, action: OperationAction) {
  if (busy.value) return;
  busy.value = `${row.id}|${action}`;
  try {
    if (action === "cancel") await cancelFile(row);
    else if (action === "cancel_message") await cancelMessage(row);
    else if (action === "cancel_update") await cancelUpdate();
    else if (action === "redownload_update") await redownloadUpdate();
    else if (action === "cancel_content") await cancelContent(row);
    else if (action === "retry_content") await retryContent(row);
    else if (action === "resend_message") await resendMessage(row);
    else if (action === "sync_history_now") await chat.syncGroupHistoryNow(row.id.slice("group:".length));
    else if (action === "cancel_history") await chat.cancelGroupHistory(row.id.slice("group:".length));
    else if (action === "open_conversation") await openConversation(row);
  } catch (e) {
    app.toastError(e, t("task.actionFail"));
  } finally {
    busy.value = null;
  }
}

/**
 * 「全部取消」：一次性下发所有可取消行的取消命令（用户 2026-11-19：任务太多，一个个取消很累）。
 *
 * 与单条取消的两处刻意差别：
 * - **加二次确认**：批量影响面大得多，误触代价高（单条可逆、不确认的约定只对单条成立）。
 * - **并发 + 逐条计数**：allSettled 让一条失败不拖累其它；最后只弹一条汇总 toast，而不是 N 条。
 * 每条实际下发复用现有单条 cancel 函数，口径（刷新台账、alreadyDone 判断）不另起一套。
 */
const cancellingAll = ref(false);
const confirmCancelAll = ref(false);
let cancelAllTimer = 0;

function armCancelAllConfirm() {
  if (cancellingAll.value) return;
  confirmCancelAll.value = true;
  window.clearTimeout(cancelAllTimer);
  cancelAllTimer = window.setTimeout(() => (confirmCancelAll.value = false), 3000);
}

async function cancelAll() {
  if (cancellingAll.value) return;
  if (!confirmCancelAll.value) {
    armCancelAllConfirm();
    return;
  }
  confirmCancelAll.value = false;
  window.clearTimeout(cancelAllTimer);
  const targets = [...cancellableRows.value];
  if (targets.length === 0) return;
  cancellingAll.value = true;
  let ok = 0;
  let failed = 0;
  try {
    // capture 每行点取消前的 wasSent 口径（与单条 cancelFile 同一判据），避免刷新后退化。
    const results = await Promise.allSettled(
      targets.map(async (row) => {
        const action = cancelActionOf(row);
        // quiet=true：批量场景抑制每条的 toast，最后统一弹一条汇总。
        if (action === "cancel") await cancelFile(row, true);
        else if (action === "cancel_message") await cancelMessage(row, true);
        else if (action === "cancel_update") await cancelUpdate(true);
        else if (action === "cancel_content") await cancelContent(row, true);
        else if (action === "cancel_history") await chat.cancelGroupHistory(row.id.slice("group:".length));
      }),
    );
    for (const r of results) r.status === "fulfilled" ? ok++ : failed++;
    await chat.refreshTransfers();
    app.toast(
      t("task.cancelAllDone", {
        ok,
        failed: failed > 0 ? t("task.cancelAllFailed", { n: failed }) : "",
      }),
      failed > 0 ? "info" : "success",
    );
  } finally {
    cancellingAll.value = false;
  }
}

/**
 * 取消一条**还没送出去的消息**（B4 的命令，2026-10-24 接进任务中心）。
 *
 * 2026-10-25：后端改成**结构化结果**（群消息可能只取消了剩余成员）。这里不再用
 * "cancelled / already_delivered" 两句二元判断 —— 文案映射只有一份，在
 * `utils/cancelFeedback.messageCancelNotice`，与气泡菜单共用。
 */
async function cancelMessage(row: OperationRow, quiet = false) {
  if (!row.convId) return;
  const res = await api.cancelMessage(row.convId, row.id);
  await chat.refreshTransfers();
  if (quiet) return;
  const notice = messageCancelNotice(res);
  app.toast(t(notice.key, notice.params ?? {}), notice.kind);
}

/**
 * 取消一条文件传输（发送与接收都走这条）。
 *
 * 后端返回的是**台账口径**：`alreadyDone` = 它已经到终态了（那一下没改成任何东西）。
 * 在这里说清楚而不是静默刷新 —— 用户点了"取消"却看到行还在，需要知道那是为什么。
 */
async function cancelFile(row: OperationRow, quiet = false) {
  // 先记下"点取消的那一刻是不是已经写出去了"：取消之后刷新的行会变成 cancelled，
  // 那时再读就永远是"没有 waiting_ack"——措辞会退化成一句"已取消"（用户 2026-10-25 指出的）。
  const wasSent = row.blockedReason === "waiting_ack";
  const res = await api.cancelFileTransfer(row.id);
  await chat.refreshTransfers();
  if (quiet) return;
  // 四个分支的唯一判据在 `utils/cancelFeedback`（同一个事实同一句话，不在这里另推一遍）。
  const outcome = cancelOutcome(res);
  app.toast(t(fileCancelKey(outcome, wasSent)), outcome === "notified" ? "success" : "info");
}

/**
 * 「立即重取」向那一个对端再要一份内容。入参取自内容台账本行（`peerId/cid/name/size`），
 * 不在界面上重算一遍 —— 台账在刷新后可能已经没有这条（刚刚传完了），那种情况只说"已经好了"。
 */
async function retryContent(row: OperationRow) {
  const src = chat.contentTransfers.find((c) => c.cid === row.id);
  if (!src) {
    await chat.refreshTransfers();
    app.toast(t("task.alreadyGone"), "info");
    return;
  }
  const ok = await api.requestContentByCid(src.peerId, src.cid, src.name, src.size);
  app.toast(t(ok ? "msg.refetchRequested" : "msg.refetchUnsupported"), ok ? "info" : "error");
  await chat.refreshTransfers();
}

/**
 * 重发一条**已经判死的静默动作**（表情回应 / 撤回，5.16.92）。
 *
 * 这两种 kind 不进时间线，失败后没有气泡可点 ⇒ 任务中心是唯一入口。命令返回的
 * `status` 由后端说了算（对方仍然不支持时会再次判死），所以这里只刷新快照、
 * 不猜结论；再次判死时用 `fail_code` 的同一张人话表说原因。
 */
async function resendMessage(row: OperationRow) {
  if (!row.convId) return;
  const rec = await api.resendMessage(row.convId, row.id);
  if (rec.status === "failed" && rec.fail_code) {
    app.toast(fileFailReasonText(rec.fail_code, t), "error");
  }
  await chat.refreshTransfers();
}

/**
 * 取消一单**按 cid 拉取的内容**（2026-10-25 Stage 4）。
 *
 * 与文件取消同一套口径：`alreadyDone` = 这一单已经收完/早判死（那一下什么都没改）；
 * `ledgerCommitted=false` = 本机停了手但台账没落地，刷新后它可能还挂在列表里 ——
 * 那时说"已取消"就是比事实更满。取消后内容是 `Rejected(Cancelled)` 终态，
 * 建链的自动重取**不会**再把它拉回来。
 */
async function cancelContent(row: OperationRow, quiet = false) {
  const res = await api.cancelContentFetch(row.id);
  await chat.refreshTransfers();
  if (quiet) return;
  if (res.alreadyDone || !res.cancelled) {
    app.toast(t("task.contentCancelDone"), "info");
    return;
  }
  if (!res.ledgerCommitted) {
    app.toast(t("transfer.cancelLedgerPending"), "info");
    return;
  }
  app.toast(t("task.contentCancelOk"), "success");
}

/**
 * 取消更新下载（B5）。与文件取消同一句口径："这一单现在算不算被取消了"由后端状态说话：
 * 取消之后立刻补拉 `updater_status` —— 事件也会来，但同一帧里补拉一次能让这一行**当场**
 * 消失/变成已取消，不必等下一帧。
 */
async function cancelUpdate(quiet = false) {
  await api.updaterCancel();
  await chat.refreshUpdaterStatus();
  if (!quiet) app.toast(t("task.cancelDone"), "success");
}

/**
 * 跨重启恢复出来的更新意图（#34）：重新查清单 → 整包重下。
 *
 * 两步都只调**已经存在**的命令：`check()` 走 `updater_check`（后端重新拿官方 `Update`
 * 并放进全局会话），`download()` 走 `updater_download`。不做字节续传 —— 官方更新器
 * 整块内存下载、验签后一次返回，没有续传 API；后端在开始下载时把 `resumable` 清掉，
 * 这一行当场从「待重新下载」变成「下载中」。
 *
 * ⚠️ 这里刻意用动态 import：`main.ts` 为防止模块求值期异常绕过首屏错误处理，
 * 不静态 import updater。任务中心也不能把它拖进启动模块图 —— 只在用户点按钮时取同一份单例。
 */
async function redownloadUpdate() {
  const { updater } = await import("@/updater/instance");
  await updater.check(true);
  if (!updater.state.info) {
    // 离线 / 清单损坏 / 这一版已经不在清单上：不假装开始下载，也不清掉持久意图。
    app.toast(t("task.updateResumeFailed"), "error");
    return;
  }
  await updater.download();
  await chat.refreshUpdaterStatus();
}

/**
 * 跳到那个会话：移动端先翻回聊天那一屏，否则 `openConversation` 换了会话也看不见。
 *
 * 用户 2026-10-25：「任务气泡里的去会话，我也去不了某个会话」。旧实现的硬拦是
 * `conversations/friends/groups` 里必须已经有目标，否则直接 toast —— 而"会话行还没补建"
 * 恰恰是最常见的合法状态。现在分四种情况：
 *  · 会话行已存在（哪怕好友已删）→ 直接打开；
 *  · 单聊、无会话行、但仍是好友 → 由 `openConversation` 里的 `ensureConversation` 补建；
 *  · 单聊、无会话行、且已不是好友 → 明确提示，**不**补建幽灵会话；
 *  · 群、无群且无会话行 → 明确提示（已解散/已退出）。
 *
 * ⚠️ 这四条判定只在**向真源补读过一次**之后才允许下结论（负责人 2026-10-26：
 * 「群明明在，点去会话却弹『没能打开会话』」）。旧写法等的是 `groupsLoaded` 这类旗标，
 * 而任务中心自己从不加载群清单 ⇒ 旗标可以永远是 false：等满 3 秒（那一下像点了没反应），
 * 再拿一份空快照去判"不存在"，把**我看不见**说成**它不存在**。
 * 现在：快照没到位就去 `refreshGroups/refreshConversations/refreshFriends` 读一次；
 * 打开之后仍然"既没有会话行也没有在册群"也再读一次才定性；两格失败各自留一行日志输入，
 * 下一次报"去会话失败"能直接从日志分清是哪一种，不用再靠猜。
 */
async function openConversation(row: OperationRow) {
  const cid = row.convId;
  if (!cid) {
    app.toast(t("task.openChatMissing"), "info");
    return;
  }
  const groupId = cid.startsWith("group:") ? cid.slice("group:".length) : null;
  const seq = ++openSeq;
  const listsReady = () =>
    groupId ? chat.groupsLoaded : chat.conversationsLoaded && chat.friendsLoaded;
  if (!listsReady()) await readListsFromSource(groupId !== null);
  if (seq !== openSeq) return;
  const convExists = chat.conversations.some((c) => c.id === cid);
  if (listsReady()) {
    if (groupId) {
      if (!convExists && !chat.groups.some((g) => g.id === groupId)) {
        app.toast(t("task.openChatMissing"), "info");
        return;
      }
    } else if (!convExists && !chat.friends.some((f) => f.device_id === cid)) {
      app.toast(t("task.openChatNotFriend"), "info");
      return;
    }
  }
  // ★ 跳转的**权威是路由，不是 store**：`ChatWindow` 读 `chat.activeConv`，但"哪一屏可见"由
  //   `navState = navOfRoute()` 现算（ResponsiveLayout）。只写 activeConv 的后果是负责人实报的那格：
  //   「去会话不报错，但没跳到对应会话；手动进去之后那条消息倒是高亮的」—— store 那一半做了
  //   （消息加载 + locate 标记），屏幕没换，因为他当时站在收藏/联系人那一屏。
  //   所以这里与 `ConversationList.openConv` 同一套两步：先起 `openConversation`（它第一行同步写
  //   activeConv），紧接着落路由 —— 路由 watcher 看到已打开就跳过，不会重复拉一次消息。
  //   移动端也不再手写 `app.mobileView`：那个值是这条路由的派生（`route.meta.pane`），手写会被
  //   路由的 watcher 覆盖，留一份权威就够了。
  const opening = chat.openConversation(cid);
  try {
    // ★ 顺序在这里还有一层，与上面两半无关：`BaseModal` 默认注册返回层（`backLayer: true`），
    //   弹窗打开时压了一条**同 URL** 的历史条目，关它时 `useBackLayer` 会 `history.back()`。
    //   Vue 的 watcher 跑在微任务里、早于 vue-router 写历史条目 ⇒ "先关弹窗再跳转"时那次 back()
    //   排在推送之后执行，把人退回原来那一屏 —— 负责人 2026-10-26 实报的「不报错了但屏幕没换」
    //   就是这一发（同族先例与修法：`ResponsiveLayout.openChatFromFriend`、`useBackLayer.ts` 顶部）。
    //   等导航落定再关：URL 已变，那次 back 自己只摘登记、不退历史。
    await pushRoute(router, { name: "conversation", params: { convId: cid } });
  } finally {
    // 导航被守卫挡掉也要关，否则任务中心永远挂在那一屏上。
    app.closeTaskCenter();
  }
  // 打开本身有超时：IPC 不能被真正 abort，但 UI 必须有终态，不能无限转圈。
  const opened = await withTimeout(opening, 5000);
  if (seq !== openSeq) return;
  if (opened === "timeout") {
    app.toast(t("task.openChatTimeout"), "info");
    return;
  }
  // 核对"确实打开了"：只看 activeConv 不够（`openConversation` 会先写它），
  // 还要有可高亮的会话行 / 在册群 —— 否则界面看起来就是"点了没反应"。
  let rowVisible = chat.conversations.some((c) => c.id === cid);
  let groupVisible = groupId !== null && chat.groups.some((g) => g.id === groupId);
  if (chat.activeConv === cid && !rowVisible && !groupVisible) {
    // 会话确实切过去了，只是清单里看不见 ⇒ 唯一可能是这份快照旧。再读一次真源，
    // 读回来还看不见才是"它真的不在了"。
    await readListsFromSource(groupId !== null);
    if (seq !== openSeq) return;
    rowVisible = chat.conversations.some((c) => c.id === cid);
    groupVisible = groupId !== null && chat.groups.some((g) => g.id === groupId);
  }
  if (chat.activeConv !== cid) {
    noteJumpFailure("active-mismatch", cid, rowVisible, groupVisible);
    app.toast(t("task.openChatFail"), "error");
    return;
  }
  if (!rowVisible && !groupVisible) {
    // 已经到达那个会话，但真源里既没有会话行也没有在册群 —— 那是"这个会话不在了"，
    // 不是"打不开"：措辞与级别都要按前者说（error 留给真的没到达）。
    noteJumpFailure("not-in-source", cid, rowVisible, groupVisible);
    app.toast(t("task.openChatMissing"), "info");
    return;
  }
  // 尽量定位到任务对应的那条消息（1:1 文件行是 `file-<transfer_id>`，消息行是 msg_id）。
  if (row.locateMsgId) {
    const located = await chat.locateInLoaded(cid, row.locateMsgId);
    if (seq !== openSeq) return;
    if (located === "not-found") app.toast(t("task.locateNotFound"), "info");
    else if (located === "error") app.toast(t("task.locateFail"), "error");
  }
}
</script>

<template>
  <!-- 入口已迁到会话列表页脚（`ConversationList.vue` 的「小院儿」后面），
       这里只剩面板本身：不再有浮动药丸、拖动或四角吸附。
       `data-task-open` 是探针锚点：先证明组件读到的是同一份 store，再判弹窗。 -->
  <div data-task-open :data-open="String(app.taskCenterOpen)">
    <BaseModal :open="app.taskCenterOpen" :title="t('task.title')" width="max-w-md" @close="app.closeTaskCenter()">
    <!-- A 档（INV-P36）：三路台账各自可能读失败。全部为空且**有失败记录**时不许说
         "没有进行中的任务" —— 那是把 IO 失败断言成用户的数据状态。给一次只重读本面板的重试。 -->
    <StateBlock
      v-if="rows.length === 0 && ledgerError"
      kind="error"
      compact
      :title="ledgerError"
      :detail="t('task.loadFailedHint')"
      :retry-label="t('common.retry')"
      @retry="chat.refreshTransfers()"
    />
      <StateBlock
      v-else-if="rows.length === 0"
      kind="empty"
      compact
      :title="t('task.empty')"
    />
    <template v-else>
      <!-- 全部取消：只作用于有取消动作的行；二次确认防误触（单条取消仍不确认，见顶部约定）。 -->
      <div v-if="cancellableRows.length > 0" class="mb-2 flex justify-end">
        <button
          type="button"
          class="tap-safe rounded-[var(--gosslan-radius-md)] border px-2.5 py-1 text-meta transition"
          :class="confirmCancelAll
            ? 'border-[var(--gosslan-danger)] bg-[var(--gosslan-danger-soft)] text-[var(--gosslan-danger-ink)]'
            : 'border-[var(--gosslan-border)] text-[var(--gosslan-danger-ink)] hover:bg-[var(--gosslan-hover)]'"
          :disabled="cancellingAll || !!busy"
          :aria-label="confirmCancelAll
            ? t('task.cancelAllConfirm', { n: cancellableRows.length })
            : t('task.cancelAll')"
          @click="cancelAll"
        >
          <span v-if="cancellingAll" class="inline-flex items-center gap-1">
            <Spinner size-class="h-3 w-3" decorative />
            {{ t("task.cancelAllWorking") }}
          </span>
          <span v-else>
            {{ confirmCancelAll
              ? t("task.cancelAllConfirm", { n: cancellableRows.length })
              : t("task.cancelAll") }}
          </span>
        </button>
      </div>
      <OverlayScroll size="thin" class="gosslan-scroll max-h-[55vh]"><ul class="space-y-2">
      <li
        v-for="row in rows"
        :key="row.id"
        class="rounded-[var(--gosslan-radius-lg)] border border-[var(--gosslan-border)] px-3 py-2"
      >
        <div class="flex items-baseline justify-between gap-3">
          <span class="min-w-0 flex-1 truncate text-body text-[var(--gosslan-text)]" :title="rowTitle(row)">
            {{ rowTitle(row) }}
          </span>
          <span
            class="shrink-0 text-meta tabular-nums"
            :class="
              row.state === 'blocked'
                ? 'text-[var(--gosslan-warning-text-ink)]'
                : 'text-[var(--gosslan-text-2)]'
            "
          >
            {{ statusText(row) }}
          </span>
        </div>
        <p
          v-if="rowTarget(row)"
          class="mt-1 truncate text-meta text-[var(--gosslan-text-2)]"
          :title="rowTarget(row)"
        >
          {{ rowTarget(row) }}
        </p>
        <!-- 进度条：读不到总数时画一条**没有刻度的**脉冲条，而不是 0%（把"不知道"
             画成 0% 是谎）。 -->
        <div class="mt-2 h-1 overflow-hidden rounded-full bg-[var(--gosslan-border)]">
          <div
            v-if="row.progress !== null"
            class="h-full origin-left rounded-full bg-[var(--gosslan-primary)] transition-transform duration-[var(--gosslan-duration-fade)]"
            :style="{ transform: `scaleX(${clampProgress(row.progress)})` }"
          />
          <div
            v-else
            class="h-full w-1/3 animate-pulse rounded-full bg-[var(--gosslan-primary)] opacity-50 motion-reduce:animate-none"
          />
        </div>
        <!-- 详情行：判死行（SEND_* 失败码）的整句原因跟状态同色（2026-11-11 用户：
             「调」成橙色），别降级成灰字 —— 那句是这一行最重要的信息。 -->
        <p
          v-if="detailText(row)"
          class="mt-1 text-meta leading-relaxed"
          :class="
            row.blockedReason?.startsWith('SEND_')
              ? 'font-medium text-[var(--gosslan-warning-text-ink)]'
              : 'text-[var(--gosslan-text-2)]'
          "
        >
          {{ detailText(row) }}
        </p>
        <div v-if="row.actions.length > 0" class="mt-2 flex flex-wrap justify-end gap-2">
          <button
            v-for="act in row.actions"
            :key="act"
            type="button"
            class="tap-safe rounded-[var(--gosslan-radius-md)] border px-2.5 py-1 text-meta transition"
            :class="
              act === 'cancel' || act === 'cancel_message' || act === 'cancel_update'
                ? 'border-[var(--gosslan-border)] text-[var(--gosslan-danger-ink)] hover:bg-[var(--gosslan-hover)]'
                : 'border-[var(--gosslan-border)] text-[var(--gosslan-text-2)] hover:bg-[var(--gosslan-hover)]'
            "
            :disabled="busy === `${row.id}|${act}`"
            :aria-label="`${t(actionLabel[act])}${t('common.sep.colon')}${rowTitle(row)}`"
            @click="runAction(row, act)"
          >
            <span v-if="busy === `${row.id}|${act}`" class="inline-flex items-center gap-1">
              <Spinner size-class="h-3 w-3" decorative />
            </span>
            {{ t(actionLabel[act]) }}
          </button>
        </div>
      </li>
      </ul></OverlayScroll>
    </template>
    <p v-if="rows.length > 0" class="mt-3 text-meta leading-relaxed text-[var(--gosslan-text-2)]">
      {{ t("task.note") }}
    </p>
  </BaseModal>
  </div>
</template>
