export interface NewMessageNotice {
  convId: string;
  firstMsgId: string;
  count: number;
}

const notices = new Map<string, NewMessageNotice>();

export function addNewMessageNotice(convId: string, firstMsgId: string, count: number): void {
  if (!convId || !firstMsgId || !Number.isFinite(count) || count <= 0) return;
  const current = notices.get(convId);
  notices.set(convId, {
    convId,
    firstMsgId: current?.firstMsgId ?? firstMsgId,
    count: (current?.count ?? 0) + Math.trunc(count),
  });
}

export function getNewMessageNotice(convId: string): NewMessageNotice | null {
  return notices.get(convId) ?? null;
}

export function clearNewMessageNotice(convId: string): void {
  notices.delete(convId);
}
