/**
 * 系统通知正文（纯函数，便于单测）。
 *
 * 抽出来是因为它同时受「条数」和「显示正文隐私开关」两个维度影响，
 * 分支一旦写错（例如隐私开关只挡了单条、没挡多条）会在锁屏上泄内容。
 */

import type { Translate } from "./time";
import type { MessageRecord } from "@/types";

/** 通知去抖队列里的一项：同一会话在窗口期内合并成一条。 */
export interface QueuedNotice {
  count: number;
  /** 合并窗口内的第一条消息；通知点击要定位到它，而不是只打开会话。 */
  first: MessageRecord;
  last: MessageRecord;
  directlyMentionsMe: boolean;
  urgent: boolean;
}

/**
 * 把一批"已经取出、这一轮却没能发出"的通知**放回**队列（权限查询失败时的回滚）。
 *
 * 为什么必须有（审计阶段 4 · 4.2）：`flushNotifications` 是**先 `clear()` 再 await 权限**，
 * 那条 IPC 一旦 reject，原先没有任何 catch ⇒ 这批通知直接从内存里消失，用户少收一条通知
 * 且毫无线索。放回是安全的：失败点在任何通知**发出之前**，所以不存在重复提醒。
 *
 * 合并规则与入队时一致（同会话累加条数、`last` 取更新的那条），否则放回会把窗口期内
 * 新到的一条覆盖成旧的，通知正文与未读跳转都会指错消息。
 */
export function mergeNoticesInto(
  queue: Map<string, QueuedNotice>,
  entries: readonly QueuedNotice[],
): void {
  for (const en of entries) {
    const cid = en.last.conv_id;
    const cur = queue.get(cid);
    if (!cur) {
      queue.set(cid, { ...en });
      continue;
    }
    cur.count += en.count;
    if (en.first.ts < cur.first.ts) cur.first = en.first;
    cur.directlyMentionsMe ||= en.directlyMentionsMe;
    cur.urgent ||= en.urgent;
    if (en.last.ts > cur.last.ts) cur.last = en.last;
  }
}

export function noticePassesGroupDnd(
  convId: string,
  groupDnd: Record<string, boolean>,
  directlyMentionsMe: boolean,
  urgent: boolean,
): boolean {
  if (!convId.startsWith("group:")) return true;
  const groupId = convId.slice("group:".length);
  return !groupDnd[groupId] || directlyMentionsMe || urgent;
}

export interface NotificationBodyInput {
  /** 通知是否显示消息正文（隐私开关）。 */
  showContent: boolean;
  /** 本次要通知的消息条数（>1 表示合并提示）。 */
  count: number;
  /** 发送者昵称（仅 showContent 时用到）。 */
  sender: string;
  /** 单条消息的正文预览（仅 showContent && count === 1 时用到）。 */
  preview: string;
}

export function notificationBody(
  input: NotificationBodyInput,
  tr: Translate,
): string {
  if (input.showContent) {
    // 多条时只报"某人等 N 条"，不逐条铺正文（通知中心会把它拉成一长串）。
    return input.count > 1
      ? tr("notify.senderCount", { sender: input.sender, n: input.count })
      : input.preview;
  }
  // 隐私：关掉正文后只提示「收到新消息」，锁屏 / 通知中心不泄内容 ——
  // 这两个键**不含**任何参数，所以 sender/preview 没有第二条路能进通知正文。
  return input.count > 1 ? tr("notify.count", { n: input.count }) : tr("notify.one");
}
