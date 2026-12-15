/**
 * B5：任务事件通知的陈旧判定（纯函数）。
 * - delivery === "live"：实时到达，不拿发送方 rc.ts 与本机时钟比（对端时钟偏移会误伤）；
 * - delivery === "backfill"：离线补发/历史回放，按持久化 rec.ts 窗口过滤轰炸；
 * - 缺省（旧事件/旧后端）：保持原有 rec.ts 窗口逻辑，向后兼容。
 */
export type MessageDelivery = "live" | "backfill";

export interface StaleTodoEventInput {
  recvTs: number;
  localNow: number;
  delivery?: MessageDelivery | null;
  maxAgeMs: number;
}

export function isStaleTodoEvent({ recvTs, localNow: now, delivery, maxAgeMs }: StaleTodoEventInput): boolean {
  if (delivery === "live") return false;
  return now - recvTs > maxAgeMs;
}
