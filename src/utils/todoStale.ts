/**
 * B5：任务事件通知的陈旧判定（纯函数）。
 * - delivery === "live"：实时到达，不拿发送方 rc.ts 与本机时钟比（对端时钟偏移会误伤）；
 * - delivery === "backfill"：离线补发/历史回放，按持久化 rec.ts 窗口过滤轰炸；
 * - 缺省（旧事件/旧后端）：保持原有 rec.ts 窗口逻辑，向后兼容。
 */
export type MessageDelivery = "live" | "backfill";

export interface StaleTodoEventInput {
  recvTs: number;
  /** 发送方原始时间（入站事件携带）；缺省时回退 recvTs（旧后端兼容）。 */
  originTs?: number | null;
  localNow: number;
  delivery?: MessageDelivery | null;
  maxAgeMs: number;
}

export function isStaleTodoEvent({
  recvTs,
  originTs,
  localNow: now,
  delivery,
  maxAgeMs,
}: StaleTodoEventInput): boolean {
  if (delivery === "live") return false;
  const refTs =
    delivery === "backfill" &&
    typeof originTs === "number" &&
    Number.isFinite(originTs) &&
    originTs > 0
      ? originTs
      : recvTs;
  return now - refTs > maxAgeMs;
}
