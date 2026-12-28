import type { Conversation, MessageRecord } from "@/types";
import { MENTION_AFTER, MENTION_BEFORE } from "./linkify.ts";
import { escapeRe } from "./escapeRe.ts";
import {
  countsTowardUnread,
  isKnownKind,
} from "./messageKinds.ts";
import { mergeSummary } from "./mergeCard.ts";
import { isStickerMeta, parseFileMeta, sanitizeDisplayName } from "./fileMeta.ts";
import { isSupersededProjection } from "./optimistic.ts";
import { localizeQuoteHeader } from "./quote.ts";
import { t } from "../i18n/index.ts";
import { zhCN } from "../i18n/locales.ts";

/**
 * 合并去重并排序消息列表 —— Gossip 密集广播防重复的核心纯函数。
 * 去重键：msg_id（后端以 SHA-256 生成的 message_id 保证全网唯一）。
 * 排序：时间戳升序，同时间戳按 id 升序，保证稳定。
 */
export function mergeMessages(
  existing: MessageRecord[],
  incoming: MessageRecord[],
): MessageRecord[] {
  // 去重键：msg_id（全网唯一）**以及** local_id（持久本地身份）。
  // 后端为乐观消息回传的真实记录会带同一个 local_id、不同的 msg_id（tmp-* → 真实 id）：
  // 只按 msg_id 去重会让"乐观行 + 真实行"同时存在（虚拟列表 key 相同）；
  // 按 local_id 认出来就**原地替换**，并保留更远的投递状态。
  const merged: MessageRecord[] = [...existing];
  const byMsg = new Map<string, number>();
  const byLocal = new Map<string, number>();
  merged.forEach((m, i) => {
    byMsg.set(m.msg_id, i);
    if (m.local_id) byLocal.set(m.local_id, i);
  });
  for (const m of incoming) {
    if (byMsg.has(m.msg_id)) continue;
    // 真实记录**先于**乐观批次落地（rAF 还没跑）：`tmp-*` 必须作废。
    // 不挡这一下的后果不是"多一行"——下面按 local_id 合并会把真实行的 msg_id 换成
    // `tmp-*`（状态被 furthestStatus 保住，但后续 ack 找不到它）。
    if (isSupersededProjection(m, merged)) continue;
    const li = m.local_id ? byLocal.get(m.local_id) : undefined;
    if (li !== undefined) {
      const prev = merged[li];
      merged[li] = {
        ...m,
        content: pickMediaContent(prev, m),
        status: furthestStatus(prev.status, m.status),
      };
      byMsg.delete(prev.msg_id);
      byMsg.set(m.msg_id, li);
      if (m.local_id) byLocal.set(m.local_id, li);
      continue;
    }
    byMsg.set(m.msg_id, merged.length);
    if (m.local_id) byLocal.set(m.local_id, merged.length);
    merged.push(m);
  }
  // 排序以每会话逻辑序号为主，id 兜底，完全不依赖墙上时钟。
  merged.sort((a, b) => a.seq - b.seq || a.id - b.id);
  return merged;
}

/**
 * 对端已读回执 ⇒ 把「我自己发的、`ts` 不晚于该回执」的消息推到 `read`。
 *
 * ⚠️ 这句判据有**三份副本**，必须同一口径：后端 `db/read_receipts.rs::mark_own_messages_read_upto`
 * 是家（它的注释就写着"只排除 read 自己"就是缺陷），另外两处是 `gossip.rs` / `transport.rs` 的调用。
 * 前端这份以前只排除了 `read` ⇒ 一条 **`failed`（本端根本没发出去）** 的话会被后面那条已读
 * 一起点亮成「已读」，而它带着 `tmp-*` id、库里没有 ⇒ 每次重读都被 `appendLocalOnly` 追加回来，
 * 错了再也纠不回来。**排除清单五项：`read`（已是）/ `failed`（没送达不可能被读过）/ `recalled`（撤回不许点亮）/
 * `cancelled` / `partial_cancelled`（2026-10-25：用户按下的取消是终态，迟到回执不许把它点亮）。**
 * `sending` / `delivered` 保留在可推进的一侧（回执比 Ack 更新正是往前推，也是本端状态卡住时唯一的自愈路径）。
 */
const READ_PROMOTE_BLOCKED = ["read", "failed", "recalled", "cancelled", "partial_cancelled"];

export function promoteOnPeerRead(
  list: MessageRecord[],
  myDeviceId: string,
  lastReadTs: number,
): MessageRecord[] {
  if (list.length === 0) return list;
  let changed = false;
  const out = list.map((m) => {
    if (
      m.sender_id !== myDeviceId ||
      m.ts > lastReadTs ||
      READ_PROMOTE_BLOCKED.includes(m.status)
    ) {
      return m;
    }
    changed = true;
    return { ...m, status: "read" as const };
  });
  return changed ? out : list;
}

/** 送达状态推进序：只会前进，不会后退。 */
const DELIVERY_ORDER = ["sent", "delivered", "read"];

/**
 * 气泡角标（回执）会出现的全部状态。
 *
 * `partial_cancelled` 是 2026-10-25 新增的群消息态：一部分成员已收到、剩下的人被用户取消。
 * `unknown` 不是"未来状态"，而是**兜底可见性**：库里出现这份映射不认识的取值时，
 * 以前回执位是空的（读屏也读不到），用户只能靠内容反推。现在它是一颗问号 + 一句
 * 「状态未知」，宁可说不知道，也不假装正常。
 * `hidden` 表示紧挨气泡**不该挂任何回执**（撤回态由气泡本体表达，再挂一个问号才是假状态）。
 */
export type SendState =
  | "sending"
  | "sent"
  | "delivered"
  | "read"
  | "failed"
  | "cancelled"
  | "partial_cancelled"
  | "unknown"
  | "hidden";

/**
 * 把库里的 `messages.status` 归一到回执能表达的状态。
 *
 * 纯函数、可单测；不改变库里的值，只决定"这一格怎么呈现"。
 */
export function normalizeSendState(raw: string | null | undefined): SendState {
  switch (raw) {
    case "sending":
    case "sent":
    case "delivered":
    case "read":
    case "failed":
    case "cancelled":
    case "partial_cancelled":
      return raw;
    // 撤回不是送达状态：气泡已经整条换成「已撤回」。
    case "recalled":
      return "hidden";
    default:
      return "unknown";
  }
}

/** 两个送达状态中更靠后的一个；不在推进序上的状态（sending / failed / cancelled）保持原样。 */
export function furthestStatus(status: string, ahead: string): string {
  // 取消是**用户按下的终态**（INV-P26）：任何缓存合并/迟到 Ack 都不许把它翻回送达序。
  // 没有这一条，`furthestStatus("cancelled", "read")` 会答 "read" —— 一条用户亲手停掉的
  // 消息重新长出绿勾，而它在库里永远是 cancelled（下一次重查又跳回取消，界面来回闪）。
  if (status === "cancelled" || status === "partial_cancelled") return status;
  if (ahead === "cancelled" || ahead === "partial_cancelled") return ahead;
  // `sending` 与 `failed` 都不在上面那张表里 ⇒ 两者的 indexOf 都是 -1 ⇒ 查表判不出谁更靠后。
  // 不加这一条，`replaceMessage` 里"取更靠后的状态"会把本端发送失败**吃掉**：
  // 气泡永久停在「发送中」，而重发入口的判据正是 `status === "failed"`。
  // 只对 `sending` 开口 —— 失败是本端事实，但它翻不动对端已经收到的证据（delivered/read）。
  if (ahead === "failed" && status === "sending") return "failed";
  return DELIVERY_ORDER.indexOf(ahead) > DELIVERY_ORDER.indexOf(status) ? ahead : status;
}

/** 媒体消息 `content` 里的本地落盘路径；解析失败按「无路径」处理。 */
function mediaPathOf(content: string): string {
  try {
    const v = JSON.parse(content) as { path?: unknown };
    return typeof v.path === "string" ? v.path : "";
  } catch {
    return "";
  }
}

/**
 * 同一条媒体消息的两份记录，该以谁的 `content` 为准 —— **带 path 的那份优先**。
 *
 * 为什么不能一律"取新的"：群文件的 `path` 是**收完才回填**的（Offer 阶段先落库无 path
 * 的内容，Done 时再 emit/UPDATE 一次带 path 的记录）。两条后到的记录都可能是"回填之前"
 * 的形态：`loadMessages` 的 DB 快照、以及任何比它更早取数的 emit。一律取新 ⇒ 已回填的
 * path 被冲掉，而 `useMessageFile` 在 `path` 为空时**根本不去请求预览** ⇒ 空白气泡。
 * 真机形状：群里连发 9-10 张总有 1-2 张预览不出，单独发同一张必成功。
 */
export function pickMediaContent(
  prev: MessageRecord | undefined,
  incoming: MessageRecord,
): string {
  if (!prev) return incoming.content;
  if (incoming.kind !== "file" && incoming.kind !== "image") return incoming.content;
  if (mediaPathOf(incoming.content)) return incoming.content;
  return mediaPathOf(prev.content) ? prev.content : incoming.content;
}

/**
 * 会话重查（getMessages）的快照可能取自「对方已读 / Ack 落库之前」，直接覆盖会把
 * 界面上已推进的状态退回「发送中」→ 合并时保留两者中更靠后的状态。
 * 媒体行的 `path` 同理：回填后的记录不能被回填前的快照擦掉（见 `pickMediaContent`）。
 */
export function preserveDeliveryStatus(
  fresh: MessageRecord[],
  local: MessageRecord[],
): MessageRecord[] {
  if (local.length === 0) return fresh;
  const known = new Map(local.map((m) => [m.msg_id, m]));
  // 真实记录与乐观行的 msg_id 不同、local_id 相同：状态也要能跨过这次换代。
  const knownLocal = new Map(
    local.filter((m) => !!m.local_id).map((m) => [m.local_id as string, m]),
  );
  return fresh.map((m) => {
    const prev = known.get(m.msg_id) ?? (m.local_id ? knownLocal.get(m.local_id) : undefined);
    const best = prev ? furthestStatus(m.status, prev.status) : m.status;
    const content = pickMediaContent(prev, m);
    if (best === m.status && content === m.content) return m;
    return { ...m, status: best, content };
  });
}

/**
 * `loadMessages` 的 DB 快照只含库里已有的行；两类记录**只存在于内存**：
 * - `tmp-*`：send() 的乐观气泡（invoke 在途 / 已失败待重发）
 * - `file-failed-*`：sendFileTo 失败时插入的 failed 占位
 *
 * 整表覆盖会把它们吞掉 —— 用户看到"刚发的消息凭空消失"，以为失败而重发
 * （重复消息）；invoke 返回后 replaceMessage 又找不到列表项 → 真实记录
 * 也静默丢失（后端不回声 message-received，无第二路径补回）。
 * 把这些本地独有记录按原顺序追加到快照尾部（它们的 seq 是 MAX_SAFE_INTEGER，
 * 理应排在最新一页之后）。见 2026-09-23 审计 1.3。
 */
export function appendLocalOnly(
  fresh: MessageRecord[],
  local: MessageRecord[],
): MessageRecord[] {
  if (local.length === 0) return fresh;
  const freshIds = new Set(fresh.map((m) => m.msg_id));
  const freshLocal = new Set(fresh.map((m) => m.local_id).filter((v): v is string => !!v));
  const localOnly = local.filter(
    (m) =>
      !freshIds.has(m.msg_id) &&
      !(m.local_id && freshLocal.has(m.local_id)) &&
      (m.msg_id.startsWith("tmp-") || m.msg_id.startsWith("file-failed-")),
  );
  return localOnly.length ? [...fresh, ...localOnly] : fresh;
}

/**
 * 一次**文件失败事件**对应的气泡 msg_id：1:1 是 `file-<tid>`，群文件是 `gfile-<tid>`
 * （后端 `transport/group_file.rs` 就这么拼）。
 *
 * 这行看着像句废话，但它是一个**回归过的缺陷**的唯一定义处：`onFileFailed` 曾经只拼 `file-`，
 * 于是群文件失败时内存里那条永远不落状态、界面继续转圈（2026-10-22 审计 R-02 的前端那一半）。
 * 抽成纯函数是为了让"两个前缀都认"这件事**有判别据**（store 里那段接线跑不了单测）。
 */
export function transferFailureMsgIds(transferId: string): string[] {
  return [`file-${transferId}`, `gfile-${transferId}`];
}

/**
 * 乐观气泡（`tmp-*`）→ 真实记录的替换 —— `send()` 返回时唯一该走的一步。
 *
 * ## 为什么不能是裸 splice 就地替换
 * 群发送有**两条路径会把同一条真实记录送进同一个列表**：后端为跨窗口同步加的自 emit
 * （`commands/window.rs::send_group_payload`，2026-09-26 起），以及 `invoke` 的返回值。
 * 自 emit 常常先到 ⇒ 真实记录已经落在列表里，随后那次"把乐观行换成真实记录"的 splice
 * 就变成**再插一份同 `msg_id`** —— 用户看到的"刚发的消息显示两条"，而切一次会话
 * （从库里重读，库里只有一行）又自己好了。⇒ 这里必须按 `msg_id` 认，不能按位置换。
 *
 * 返回新列表；`list` 里找不到那条乐观行时返回 `null`，由调用方走"挂在批量队列里等落地"
 * 那条路（见 `applyReplacements`，那条路本身经过 upsert，不会产生重复）。
 */

/** 在「会话 → 消息列表」里按 msg_id 找**第一条**命中（msg_id 全局唯一，跨会话只可能中一条）。 */
export function findFirstMessageById(
  lists: Record<string, MessageRecord[]>,
  ids: Iterable<string>,
): { convId: string; index: number; rec: MessageRecord } | null {
  const wanted = new Set(ids);
  for (const [convId, list] of Object.entries(lists)) {
    const index = list.findIndex((m) => wanted.has(m.msg_id));
    if (index >= 0) return { convId, index, rec: list[index] };
  }
  return null;
}

/**
 * 不可变地把某个会话里第 `index` 条换成 `rec`：原列表与其余会话**都不动**。
 *
 * 为什么单独有这一个：store 里同一件事此前有**两种写法**（有的直接 `messages.value[convId] = …`，
 * 有的 `messages.value = { ...messages.value, [convId]: next }`）。两种都能跑，但"到底改了谁"
 * 在源码里读不出来；收成一处之后，`findFirstMessageById` + `replaceMessageAt` 这一对可以被单测驱动。
 */
export function replaceMessageAt(
  lists: Record<string, MessageRecord[]>,
  convId: string,
  index: number,
  rec: MessageRecord,
): Record<string, MessageRecord[]> {
  const list = lists[convId] ?? [];
  const next = list.slice();
  next[index] = rec;
  return { ...lists, [convId]: next };
}

/**
 * **会话内**按 msg_id 找一条并打补丁（不可变）。
 *
 * 与 [`findFirstMessageById`] 的区别是**语义**，不是写法：这里"哪个会话"由调用方给
 * （`convIdOfMessage` 或已知的 convId），所以**只在那一个会话里找**。
 * 仓库里两处这样的接线（`onMessageAcked` 的送达提升、重发时的原地回退）都靠这条边界保证
 * "别把另一个会话里同 id 的行也改了"——把边界藏进 helper 会让这一点读不出来。
 */
export function patchMessageInConv(
  lists: Record<string, MessageRecord[]>,
  convId: string | null | undefined,
  msgId: string,
  patch: (rec: MessageRecord) => MessageRecord,
): { lists: Record<string, MessageRecord[]>; rec: MessageRecord } | null {
  if (!convId) return null;
  const list = lists[convId];
  if (!list) return null;
  const index = list.findIndex((m) => m.msg_id === msgId);
  if (index < 0) return null;
  const rec = patch(list[index]);
  return { lists: replaceMessageAt(lists, convId, index, rec), rec };
}

/** Ack 专用：只替换目标行，根表与目标数组引用不变。 */
export function patchMessageInConvLocal(
  lists: Record<string, MessageRecord[]>,
  convId: string | null | undefined,
  msgId: string,
  patch: (rec: MessageRecord) => MessageRecord,
): MessageRecord | null {
  if (!convId) return null;
  const list = lists[convId];
  if (!list) return null;
  const index = list.findIndex((m) => m.msg_id === msgId);
  if (index < 0) return null;
  const rec = patch(list[index]);
  list[index] = rec;
  return rec;
}

export function replaceOptimistic(
  list: MessageRecord[],
  tmpMsgId: string,
  next: MessageRecord,
): MessageRecord[] | null {
  // 乐观行按 msg_id 找；若调用方给的 tmpMsgId 对不上（例如重载后 msg_id 变了），
  // 再用持久 local_id 认一次 —— 不能因为身份换代就把"发送中"永久留在列表里。
  const i = list.findIndex(
    (m) => m.msg_id === tmpMsgId || (!!next.local_id && m.local_id === next.local_id),
  );
  if (i < 0) return null;
  const existingIdx = list.findIndex(
    (m, k) =>
      k !== i &&
      (m.msg_id === next.msg_id || (!!next.local_id && m.local_id === next.local_id)),
  );
  if (existingIdx < 0) {
    return [...list.slice(0, i), { ...next, status: furthestStatus(list[i].status, next.status) }, ...list.slice(i + 1)];
  }
  // 真实记录已经在了：把那一条并进最终形态，并**摘掉**乐观行（顺序保持原样）。
  const existing = list[existingIdx];
  const kept: MessageRecord = {
    ...next,
    content: pickMediaContent(existing, next),
    status: furthestStatus(existing.status, next.status),
  };
  return list
    .map((m, k) => (k === existingIdx ? kept : m))
    .filter((_, k) => k !== i);
}

/**
 * 乐观记录（`tmp-*` msg_id）经 rAF 批量队列落地，而 invoke 可能先返回真实记录；
 * 此时按 msg_id 就地替换会落空，真实记录一旦被丢弃气泡就永久停在「发送中」。
 * 挂起的替换在批次落地这一唯一入口处完成。
 *
 * `currentStatuses` 是批次落地前各 msg_id 的状态快照；替换时用 furthestStatus
 * 与之比较，防止已推进到 read 的记录被一个 stale 的 pendingReplace 退回 delivered。
 */
export function applyReplacements(
  batch: MessageRecord[],
  replacements: Map<string, MessageRecord>,
  currentStatuses?: Map<string, string>,
): MessageRecord[] {
  if (replacements.size === 0) return batch;
  return batch.map((m) => {
    const next = replacements.get(m.msg_id);
    if (!next) return m;
    replacements.delete(m.msg_id);
    if (currentStatuses) {
      const cur = currentStatuses.get(m.msg_id);
      if (cur) return { ...next, status: furthestStatus(cur, next.status) };
    }
    return next;
  });
}

/**
 * 这批消息**涉及到的那些会话**里，各 msg_id 当前的送达状态。
 *
 * `touched` 必须是这批自己的 conv_id 集合：整份缓存遍历是每帧一次的开销，
 * 而一条消息的对照状态只可能来自它自己那条会话。跨会话重名（理论上不该发生，
 * msg_id 由后端哈希生成）时，全表那份 Map 取的是**对象遍历顺序里最后胜出的那个**，
 * 本身就是不确定的；按会话取才是确定答案。
 */
export function statusSnapshotFor(
  messages: Record<string, MessageRecord[]>,
  touched: Iterable<string>,
): Map<string, string> {
  const out = new Map<string, string>();
  for (const cid of touched) {
    for (const m of messages[cid] ?? []) out.set(m.msg_id, m.status);
  }
  return out;
}

/** 同上，按会话给出「这条会话里已经有哪些 msg_id」——未读增量只统计本地真正新增的消息。 */
export function existingIdsFor(
  messages: Record<string, MessageRecord[]>,
  touched: Iterable<string>,
): Map<string, Set<string>> {
  const out = new Map<string, Set<string>>();
  for (const cid of touched) {
    out.set(cid, new Set((messages[cid] ?? []).map((m) => m.msg_id)));
  }
  return out;
}

/**
 * 把一个**已经由后端落库**的终态盖到所有缓存了这条消息的会话上（含没在看的会话）。
 *
 * 为什么原地改而不回库查：调用方是那种「事件本身就带终态事实」的监听（`message-failed`
 * —— outbox 清扫先把 `messages.status` 写成 failed 再 emit）。为一条状态行重拉一整页
 * 是一次 IPC + 整列表重建，而事实已经在参数里了。
 * 不改会话列表的 `unread`/预览：那一行讲的不是"来了一条新消息"。
 *
 * @returns 被改动了几行（0 = 本地没有这条消息的缓存，什么都不做）
 */
export function markStatusInCache(
  messages: Record<string, MessageRecord[]>,
  msgId: string | readonly string[],
  status: string,
): number {
  // 5.15.47：收 `string | 多个 id`。文件那两族的气泡 id 是**两个前缀**
  // （`file-<tid>` / `gfile-<tid>`，见 `transferFailureMsgIds`），调用方一次传进来，
  // 免得又在自己那边把前缀拼一遍（那是 R-02 回归过的形状）。
  const ids = typeof msgId === "string" ? [msgId] : msgId;
  const wanted = new Set(ids);
  let changed = 0;
  for (const list of Object.values(messages)) {
    for (const m of list) {
      if (!wanted.has(m.msg_id) || m.status === status) continue;
      m.status = status;
      changed++;
    }
  }
  return changed;
}

/**
 * 把一条**已由后端落库**的失败事实（`status = failed` + `fail_code`）盖到所有缓存了它的会话。
 *
 * 为什么不用 `markStatusInCache`：`message-failed` 的载荷从 5.16.91 起带**刚落库的码**，
 * 界面要当场说出原因（`useMessageDisplay` 读 `message.fail_code` 查 `fileFailReason`）。
 * 只改 `status` 的话，气泡退回"发送失败"这句没有信息量的话，直到重启后回库读。
 *
 * 与 `markStatusInCache` 同口径：只动这一行状态，不碰会话摘要 / 未读（那一行讲的不是
 * "来了一条新消息"）。幂等：状态与码都没变就跳过。
 *
 * @returns 被改动过的行数（0 = 本地没有这条消息的缓存）
 */
export function markFailureInCache(
  messages: Record<string, MessageRecord[]>,
  msgId: string,
  failCode: string,
): number {
  let changed = 0;
  for (const list of Object.values(messages)) {
    for (const m of list) {
      if (m.msg_id !== msgId) continue;
      if (m.status === "failed" && m.fail_code === failCode) continue;
      m.status = "failed";
      m.fail_code = failCode;
      changed++;
    }
  }
  return changed;
}

/**
 * 从 peers 列表同步好友昵称/头像到 friends 和单聊 conversations。
 * 纯函数，便于测试；调用方为 useChatStore.onPeers。
 */
export function syncProfileFromPeers(
  friends: { device_id: string; nickname: string; avatar: string | null }[],
  conversations: { id: string; kind: string; name: string; avatar: string | null }[],
  peers: { device_id: string; nickname: string; avatar: string | null }[],
): void {
  const peerMap = new Map(peers.map((p) => [p.device_id, p]));
  for (const f of friends) {
    const peer = peerMap.get(f.device_id);
    if (peer) {
      f.nickname = peer.nickname;
      f.avatar = peer.avatar;
    }
  }
  for (const c of conversations) {
    if (c.kind !== "single") continue;
    const peer = peerMap.get(c.id);
    if (peer) {
      c.name = peer.nickname;
      c.avatar = peer.avatar;
    }
  }
}

/**
 * `kind` → 一行**人话**正文 —— 会话列表摘要、系统通知、置顶条与搜索结果页共用的唯一一份。
 *
 * 存在的理由与 `protocol::preview_text` 同一句：JSON 载荷的 kind 若不给人话，就会把
 * 「界面上显示了一串 JSON」暴露给用户（用户 2026-09-17）。
 *
 * `textLimit` **只管** text / system 这类"载荷本身就是正文"的分支：
 * 会话列表要截 30 字，而搜索结果页要在正文里定位关键词，截了就没得定位 ⇒ 传 0 不截。
 * 卡片类分支不受它影响 —— 它们返回的是载荷里那一句（标题 / 问题 / 正文），本来就不是整段 JSON。
 *
 * ⚠️ 标签是**用户可见文案**，一律走 `t()`；而 Rust `protocol::preview_text` 写进库的
 * `last_msg` 仍是中文常量 ⇒ zh-CN 词典里对应的值必须与那份字面量一字不差
 * （`messageKinds.test.ts` 机器比对），否则 `localizeLastMsg` 认不出历史摘要。
 */
export const PREVIEW_LABEL_KEYS = {
  file: "msg.file",
  image: "msg.image",
  sticker: "sticker.preview",
  code: "msg.code",
  merge: "msg.preview.merge",
  todo: "msg.preview.todo",
  todoReply: "msg.preview.todoReply",
  poll: "msg.preview.poll",
  announcement: "msg.preview.announcement",
  reaction: "msg.preview.reaction",
  recall: "msg.preview.recall",
  pin: "msg.preview.pin",
  remind: "msg.preview.remind",
  remindAck: "msg.preview.remindAck",
  unsupported: "msg.preview.unsupported",
} as const;

export function previewBody(kind: string, content: string, textLimit = 30): string {
  switch (kind) {
    case "file": {
      // 2026-12-18：附件摘要/搜索结果必须直接看到文件名，不能只剩一个 `[文件]` 标签。
      // 名字已经过 `parseFileMeta` → `sanitizeDisplayName` 的读取侧收口（控制/bidi/零宽/超长）。
      const name = parseFileMeta(content)?.name;
      return name ? `${t(PREVIEW_LABEL_KEYS.file)} ${name}` : t(PREVIEW_LABEL_KEYS.file);
    }
    case "image": {
      // 同上：`meta.name` 是清洗后的显示名，旧行/对端写坏的字符不会进入摘要。
      const meta = parseFileMeta(content);
      if (isStickerMeta(meta)) return t(PREVIEW_LABEL_KEYS.sticker);
      return meta?.name ? `${t(PREVIEW_LABEL_KEYS.image)} ${meta.name}` : t(PREVIEW_LABEL_KEYS.image);
    }
    case "code":
      return t(PREVIEW_LABEL_KEYS.code);
    // 合并转发：卡片是 JSON，截前 30 字符会得到 '{"title":"群聊的聊天记录"' 这种东西。
    case "merge":
      return mergeSummary(content);
    case "todo":
    case "todo_update": {
      // 待办载荷是 JSON，直接吐出来就是「聊天列表/通知显示了一串 JSON」的毛病（用户 2026-09-17）。
      // 这里只取标题，回落到标签，让列表与通知都干净。
      try {
        const p = JSON.parse(content) as { title?: unknown };
        if (typeof p.title === "string" && p.title) return `${t(PREVIEW_LABEL_KEYS.todo)} ${p.title}`;
      } catch {
        /* 落到回落值 */
      }
      return t(PREVIEW_LABEL_KEYS.todo);
    }
    case "todo_reply": {
      // 任务详情回复：载荷是 JSON，取回复正文（截断到 textLimit），回落到标签。
      // 回复是 Silent（不进时间线），但会经通知例外发给任务关联人 ⇒ 通知正文不能露 JSON。
      try {
        const p = JSON.parse(content) as { text?: unknown };
        if (typeof p.text === "string" && p.text) {
          const text = textLimit > 0 ? p.text.slice(0, textLimit) : p.text;
          return `${t(PREVIEW_LABEL_KEYS.todoReply)} ${text}`;
        }
      } catch {
        /* 落到回落值 */
      }
      return t(PREVIEW_LABEL_KEYS.todoReply);
    }
    case "poll":
    case "poll_vote": {
      // 投票载荷是 JSON：取问题，回落标签。
      try {
        const p = JSON.parse(content) as { question?: unknown };
        if (typeof p.question === "string" && p.question) return `${t(PREVIEW_LABEL_KEYS.poll)} ${p.question}`;
      } catch {
        /* 落到回落值 */
      }
      return t(PREVIEW_LABEL_KEYS.poll);
    }
    case "announcement": {
      // 公告正文本身就是给用户看的 ⇒ 取正文；删公告是墓碑事件，只显示标签。
      try {
        const p = JSON.parse(content) as { text?: unknown };
        if (typeof p.text === "string" && p.text) return `${t(PREVIEW_LABEL_KEYS.announcement)} ${p.text}`;
      } catch {
        /* 落到回落值 */
      }
      return t(PREVIEW_LABEL_KEYS.announcement);
    }
    case "announcement_delete":
      return t(PREVIEW_LABEL_KEYS.announcement);
    // 以下都是**静默类**，照理到不了预览（两侧都按 non-notifying 过滤）；这里兜一层，
    // 防"某一侧的过滤条件日后变了"再把 JSON 露出去。与 Rust `protocol::preview_text` 一致。
    case "reaction":
      return t(PREVIEW_LABEL_KEYS.reaction);
    case "recall":
    case "recalled":
      return t(PREVIEW_LABEL_KEYS.recall);
    case "pin":
      return t(PREVIEW_LABEL_KEYS.pin);
    case "remind":
      return t(PREVIEW_LABEL_KEYS.remind);
    case "remind_ack":
      return t(PREVIEW_LABEL_KEYS.remindAck);
    default: {
      // ⚠️ 表里**没有**的 kind（对端版本比本机新）绝不能原样截断 —— 那是"界面上出现一串
      // JSON 字符串"的最后一环（INV-P24 第 2 条）。判据与文案都与 Rust `preview_text` 同源，
      // 由 `messageKinds.test.ts` 机器比对。已知但无专门文案的（text / system）按 `textLimit` 截。
      if (!isKnownKind(kind)) return t(PREVIEW_LABEL_KEYS.unsupported);
      // 引用消息的正文首行是 `「引用 …」`：历史数据的标记是中文，渲染时换成当前语言。
      const localized = localizeQuoteHeader(content);
      return textLimit > 0 ? localized.slice(0, textLimit) : localized;
    }
  }
}

/** 消息摘要（会话列表展示）：正文截 30 字，卡片取载荷里那一句人话。 */
export function previewText(rec: MessageRecord): string {
  return previewBody(rec.kind, rec.content);
}

/**
 * 库里 `last_msg` 的**渲染期本地化** —— 历史会话摘要不跟着语言切换的根因在这里。
 *
 * `last_msg` 是 Rust 写库时按中文常量生成的（`protocol::preview_text`），前端拿到的
 * 历史摘要因此永远是中文。这里只在渲染时把**已知的前缀标签**换成当前语言，不改库、
 * 不回写，也不碰用户正文：
 *   - 只认「整句等于标签」或「标签 + 空格 + 内容」，正文恰好以 `[文件]` 开头不会被动；
 *   - `[聊天记录] N 条` 是唯一带计数的整句，单独认（否则“条”会留在英文界面里）；
 *   - 认不出的（普通文本 / 已是当前语言标签）原样返回。
 */
export function localizeLastMsg(text: string | null | undefined): string {
  if (!text) return "";
  const [countBefore, countAfter] = zhCN["msg.preview.mergeCount"].split("{n}");
  const counted = new RegExp(`^${escapeRe(countBefore)}(\\d+)${escapeRe(countAfter)}$`).exec(text);
  if (counted) return t("msg.preview.mergeCount", { n: Number(counted[1]) });
  for (const key of Object.values(PREVIEW_LABEL_KEYS)) {
    const label = zhCN[key];
    if (!text.startsWith(label)) continue;
    const rest = text.slice(label.length);
    if (rest && !rest.startsWith(" ")) continue;
    // 旧版写进 last_msg 的文件/图片名未经读取侧清洗（可能带 bidi 覆盖、控制符、零宽或超长）。
    // 摘要属于会话列表的常驻可见面，换语言时一并按当前显示名校验收口；只处理带空格分隔
    // 的 Rust 生成摘要，不误伤恰好以标签开头的普通正文。
    if (rest && (key === PREVIEW_LABEL_KEYS.file || key === PREVIEW_LABEL_KEYS.image)) {
      const name = sanitizeDisplayName(rest.slice(1));
      return name ? `${t(key)} ${name}` : t(key);
    }
    return t(key) + rest;
  }
  return localizeQuoteHeader(text);
}

/**
 * 一段**纯文本**里是否出现了 `@名字`（边界规则与 linkify 的高亮同源）。
 *
 * 单独导出是为了让**发送侧**也能复用同一套判断：输入框里手打的 `@周工` 不会被
 * 成员选择器变成 token，只能靠名字回解成 id；如果那里另写一份正则，就会出现
 * 「发送方认为 @ 了、接收方名单里却没有」这类两边不同步的缺陷。
 */
export function textMentionsName(text: string, name: string): boolean {
  const n = name.trim();
  if (!n) return false;
  return new RegExp(`${MENTION_BEFORE}@${escapeRe(n)}${MENTION_AFTER}`).test(text);
}

/**
 * 该消息是否 @ 了指定昵称（仅文本消息参与判断）。
 * 边界语义与 linkify 的 @提及高亮**共用** MENTION_BEFORE / MENTION_AFTER 两个常量，
 * 不允许在这里另写一份：两套边界一旦分叉，表现就是「气泡里高亮成蓝块、却没有红点和通知」。
 * 名字后的边界保证 @张三 不会误吞 @张三丰；前导边界见 MENTION_BEFORE（`]` 也算）。
 *
 * ⚠️ 这条是**兜底路径**，不是主路径：昵称可变、可重名，按名字判必然带错。
 *    主路径见 `messageMentionsMe`（按设备 id）。
 */
export function messageMentionsName(rec: MessageRecord, name: string): boolean {
  if (rec.kind !== "text") return false;
  return textMentionsName(rec.content, name);
}

/**
 * 「@所有人」在正文里的字面形式。
 *
 * 恒为中文三个字，**不随发送方界面语言变化**：它是一条落到消息正文里、要靠字面匹配
 * 才认得出的文本，而不是本地化文案。若按界面语言发成 `@All`，中文界面的成员就认不出来，
 * 红点与高亮会一起失效。
 */
export const MENTION_ALL_TOKEN = "所有人";

/**
 * 预编译的 @所有人 判定正则。模板是常量，没有理由每收到一条群消息就重新编译一次
 * （消息摄入是热路径）。无 `g` 标志 ⇒ `.test()` 不带 lastIndex 状态，可安全复用。
 */
const MENTION_ALL_RE = new RegExp(`${MENTION_BEFORE}@${MENTION_ALL_TOKEN}${MENTION_AFTER}`);

/**
 * 该消息是否 @ 了所有人。
 *
 * 与 `messageMentionsName` 同源：边界规则完全一致（@ 前须行首/空白，后须空白/标点/行尾），
 * 所以 `@所有人甲乙` 不会误命中。仅文本消息参与判断，与既有 @提及 口径一致。
 */
export function messageMentionsAll(rec: MessageRecord): boolean {
  if (rec.kind !== "text") return false;
  return MENTION_ALL_RE.test(rec.content);
}

/**
 * 这条文本消息点到「我」了没有 —— 「有人@我」红点的**唯一**判定入口。
 *
 * 为什么不能只按昵称判（这是修掉的缺陷本身）：昵称既**可变**（改名后，历史上那些
 * `@旧名字` 就不再指向这个人）又**不唯一**（群里两个人可以同名）。绑定到名字上，
 * 表现就是「明明 @ 了我却没红点」和「没 @ 我却亮了」两种，而根因都在链路里没有
 * 「被 @ 的是谁」这个信息 —— 现在有了：`mention_ids`。
 *
 * ⚠️ 三态不许合并成两态：
 *  - **数组**（含空数组）⇒ 发送方明确回答了「我 @ 了这些人」，以 id 为准，**不再看昵称**。
 *    空数组是"谁都没 @"这个肯定回答，不是"不知道"。
 *  - **缺失 / null** ⇒ 发送方是不认识这个字段的旧版本，或这条是从库里读回来的历史行。
 *    退回昵称判定 —— 新字段只能让新版本更准，不许让老对端的消息变暗（INV-P24 降级口径）。
 *
 * 「@所有人」始终走字面量那条路：它是发给全群的中文字面量（不随界面语言变），
 * 发送方不会、也不该把它塞进 id 名单（那样等于把整份成员表写进每一条消息）。
 *
 * ⚠️ 这里修的是**判定**（红点/通知）。气泡里高亮的是**字符**：`@旧名字` 那三个字确实是
 *    当时发出去的内容，改不了也不该改，所以改名后高亮可能落在旧名字上。
 */
export function messageMentionsMe(
  rec: MessageRecord,
  me: { id: string; name: string },
): boolean {
  if (rec.kind !== "text") return false;
  if (messageMentionsAll(rec)) return true;
  const ids = rec.mention_ids;
  if (Array.isArray(ids)) {
    // 我的 id 为空时直接判不中：不能让"身份尚未就绪"这一格靠空串匹配到名单里的空串
    return !!me.id && ids.includes(me.id);
  }
  return textMentionsName(rec.content, me.name);
}

export function messageDirectlyMentionsMe(
  rec: MessageRecord,
  me: { id: string; name: string },
): boolean {
  if (rec.kind !== "text" || messageMentionsAll(rec)) return false;
  const ids = rec.mention_ids;
  if (Array.isArray(ids)) return !!me.id && ids.includes(me.id);
  return textMentionsName(rec.content, me.name);
}

/**
 * 计算「消息缓存该保留哪些会话」：活跃会话必留，其余按 LRU 保留最近使用的至多 `maxConvs` 个。
 *
 * 纯函数，供 useChatStore 的消息缓存上界使用；调用方负责删除未保留的键。
 * 单独抽出来的原因：这是「会不会把用户正在看的会话淘汰掉」的唯一判定点，必须有单测锁定。
 */
/**
 * 「有人@我」红点的**摄入判定**（从 `useChatStore` 里抽出来的纯函数，规则一字未改）。
 *
 * 三条规则，一条都不能松：
 *  - **只算群聊**（单聊不需要这个提醒）；
 *  - **自己发的不算**；
 *  - **正开着、且用户真的在看的那个会话不算** —— 这条与未读同源，也是 2026-09-28 拿真无障碍树
 *    读不出结论的原因（读到 `E2E-Group，5 条未读` 而没有 @ 那句，分不清"该亮没亮"与"正开着所以不算"）。
 *    ⚠️ **"开着"不等于"看着"**：桌面端启动时会自动打开最近的那个会话
 *    （`ResponsiveLayout.vue` 那条 watch，行为对齐微信桌面版），窗口也常在后台或被整页浮层盖住。
 *    那种时刻 @ 进来，若按"开着"就抑制红点，用户回来只看到「N 条未读」、看不出自己被 @ 过 ——
 *    而已读那条用的正是更严的"真在看"口径 ⇒ 两条规则必须共用它，不许各取一半
 *    （入参 `activeVisible` 就是那个口径由调用方传进来的那一份，见 `useChatStore` 的
 *    `chatViewerLooking`）。
 * 入参只吃**本地真正新增**的那批（重复投递已在调用方剔掉），所以重递不会反复点亮。
 *
 * `alsoMentionsMe` 是注入点：任务卡"指派给我"那条判定住在 `todos.ts`，
 * 让它由调用方传进来，这里就不引第二条依赖（也才能在没有 store 的情况下测到这一半）。
 */
export function freshMentionedConvs(
  freshByConv: Map<string, MessageRecord[]>,
  activeConvId: string | null,
  me: { id: string; name: string },
  opts: { alsoMentionsMe?: (rec: MessageRecord) => boolean; activeVisible?: boolean } = {},
): string[] {
  const out: string[] = [];
  for (const [cid, fresh] of freshByConv) {
    if (cid === activeConvId && opts.activeVisible !== false) continue;
    if (!cid.startsWith("group:")) continue;
    for (const rec of fresh) {
      if (rec.sender_id === me.id) continue;
      // 「@所有人」与「点名」走的是同一个入口（`messageMentionsMe` 内部两条路），这里不再各判一次。
      if (messageMentionsMe(rec, me) || opts.alsoMentionsMe?.(rec)) {
        out.push(cid);
        break;
      }
    }
  }
  return out;
}

export function selectCachedConversations(
  lruOrder: string[],
  activeId: string | null | undefined,
  maxConvs: number,
): Set<string> {
  const keep = new Set<string>(lruOrder.slice(-maxConvs));
  // 活跃会话可能不在 LRU 里（例如从系统通知直接打开、尚未 touch 过）→ 必须补上
  if (activeId) keep.add(activeId);
  return keep;
}

/**
 * 会话列表排序：**置顶优先，其次按最后消息时间倒序**。
 *
 * 这是全应用唯一的会话排序口径 —— 列表渲染、新消息合入、切换置顶都必须走它。
 * 分散成多处 `sort` 会让「置顶了但被新消息挤下去」这类不一致在不同路径上分别出现。
 */
export function sortConversations(list: Conversation[]): Conversation[] {
  return [...list].sort((a, b) => {
    if (a.pinned !== b.pinned) return a.pinned ? -1 : 1;
    return (b.last_ts ?? 0) - (a.last_ts ?? 0);
  });
}

/**
 * 会话快照落地：**以后端为准**，但不许把"已经本地乐观清零的未读"点亮回来。
 *
 * 为什么需要它（`StaleGuard` 挡不住的那一半）：本仓有一族同形缺陷是"后发的请求先回来"，
 * `StaleGuard` 已经管住了那一类。这里挡的是另一类 —— **同一份请求，数据本身是旧的**：
 * t=400 发起 `getConversations()`，t=500 用户打开会话并乐观清零（`useChatStore` 里那条
 * 「所有异步操作尽量乐观更新」的口径），t=600 那份带着 `unread = 3` 的快照才落地
 * ⇒ 红点自己亮回来、排序也跟着回退，就是用户报的「我没点它怎么又红了」。
 *
 * 只豁免 `unread` 这一个字段：`last_msg` / `last_ts` / `pinned` / 名称头像 一律以快照为准
 * （它们没有"本地已推进"的状态会被覆盖）。方向也刻意只做这一侧：
 * **快照晚于清零时必须照抄后端** —— 那才是"清零之后又来了新消息"的正常情形，
 * 反过来豁免就会把真未读永久压掉（比红点多亮一下严重得多）。
 */
export function applyConversationSnapshot(
  prev: Conversation[],
  snapshot: Conversation[],
  clearedAt: ReadonlyMap<string, number>,
  snapshotIssuedAt: number,
): Conversation[] {
  if (clearedAt.size === 0) return sortConversations(snapshot);
  const previous = new Map(prev.map((c) => [c.id, c] as const));
  return sortConversations(
    snapshot.map((row) => {
      const cleared = clearedAt.get(row.id);
      if (cleared === undefined || cleared <= snapshotIssuedAt) return row;
      const before = previous.get(row.id);
      if (!before) return row;
      return before.unread === row.unread ? row : { ...row, unread: before.unread };
    }),
  );
}

/**
 * 丢掉过期的"已清零"水位。
 *
 * 窗口外的一律无效：一次在飞的 `getConversations()` 再慢也不会慢过这个窗口，
 * 留着只会让这个 Map 跟着会话数无界增长。
 */
export function pruneUnreadClears(
  clearedAt: Map<string, number>,
  now: number,
  windowMs: number,
): void {
  for (const [id, at] of clearedAt) {
    if (now - at > windowMs) clearedAt.delete(id);
  }
}

/**
 * 将一批新消息应用到会话列表：更新 last_msg/last_ts、累计未读（活跃会话不计），
 * 再按 `sortConversations` 重排。纯函数，便于测试与复用。
 */
export function applyIncomingToConversations(
  conversations: Conversation[],
  activeConvId: string | null,
  incomingByConv: Map<string, MessageRecord[]>,
  selfSenderId = "",
): Conversation[] {
  const next: Conversation[] = conversations.map((c) => ({ ...c }));
  for (const [convId, rawMsgs] of incomingByConv) {
    // ⚠️ 静默类不参与未读与预览 —— 与后端 `is_non_notifying_kind` 同一口径。
    // 漏掉它的后果：别人回个表情，你的会话列表未读 +1、预览变成一段 JSON、
    // 会话还被顶到最前（后端 DB 里未读是 0，两边从此不一致）。
    // ⚠️ 判据用 `countsTowardUnread`，**不是** `!isSilentKind` —— 与后端
    // `protocol.rs::is_non_notifying_kind` 必须同一口径，那边明写 system 归"不计未读、
    // 不改会话预览、不弹通知"（2026-09-23 审计 4.2 复核发现的漂移，现已收敛到这一份判据）。
    // 静默类（表情回应/撤回）不在此记账的理由不变；漏掉它的后果也一样具体：
    // 别人回个表情，你的会话列表未读 +1、预览变成一段 JSON、会话还被顶到最前
    // （后端 DB 里未读是 0，两边从此不一致）。
    // 静默类不参与未读与预览；**失败态**也不参与 —— 一条没送出去的乐观行
    // 若把会话摘要顶上去，用户会在列表里看到一条"发不出去却已成最新消息"的幽灵。
    // 真实失败行不会走这条通道（失败只由 `message-status-changed` 改状态），
    // 所以这里只可能挡住前端自己造的 `failed` 投影。
    const msgs = rawMsgs.filter((m) => countsTowardUnread(m.kind) && m.status !== "failed");
    if (msgs.length === 0) continue;
    const last = msgs[msgs.length - 1];
    const conv = next.find((c) => c.id === convId);
    if (!conv) continue;
    conv.last_msg = previewText(last);
    conv.last_ts = last.ts;
    // 自己发的那条**不计未读**，但上面两行仍要跑：后端给自己的消息写库时未读就是 0
    // （`commands/window.rs` 的 `touch_conversation(..., 0)`），前端照加就等于两边永久不一致。
    // 判据取"是不是本机发的"而不是 kind —— 群文件/公告/任务都走自 emit，按 kind 挡会漏。
    const notMine = selfSenderId ? msgs.filter((m) => m.sender_id !== selfSenderId) : msgs;
    if (convId !== activeConvId) conv.unread += notMine.length;
  }
  return sortConversations(next);
}

/**
 * 「以下是未读消息」分割线该画在**已渲染时间线列表**的哪个下标（返回 -1 = 没有可画的行）。
 *
 * ⚠️ 入参刻意是"过滤后的时间线"而不是原始 `messages[convId]`：`unread` 是后端的计数，
 * 分割线却要落在用户看得见的那些行里 —— 这两件事必须在**同一个坐标系**里换算。
 * 旧实现拿原始列表算下标、到过滤后列表里用，而两个集合的差异是**双向**的
 * （静默行占下标不占未读；`announcement`/`poll` 占未读却不显示），所以偏差方向随机
 * （审计阶段 4 · 4.1-1）。
 *
 * 从末尾倒数时还要跳过「显示但**不**计未读」的行（`system`）：它占下标不占未读，
 * 不跳就会把已读行算成未读。
 *
 * 残余误差（已知、不在本函数解决）：`announcement`/`poll` 计未读但不在传进来的列表里，
 * 所以未读中含这类行时分割线会偏上几行。偏差方向单一、且不超过 `unread`，
 * 比"两个方向随机偏"安全；要精确得让后端按可见性给数（协议改动）。
 */
export function unreadAnchorIndex(
  rendered: readonly { kind: string }[],
  unread: number,
): number {
  if (rendered.length === 0 || unread <= 0) return -1;
  let seen = 0;
  let anchor = -1;
  for (let i = rendered.length - 1; i >= 0; i--) {
    if (!countsTowardUnread(rendered[i].kind)) continue;
    seen += 1;
    anchor = i;
    if (seen >= unread) break;
  }
  return anchor;
}
