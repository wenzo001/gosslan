interface KindMessage {
  msg_id: string;
  kind: string;
}

/** 在原数组中对齐可见消息；Ack 只替换目标行，其它行与总列表引用不动。 */
export function reconcileRenderedMessages<T extends KindMessage>(
  rendered: T[],
  source: readonly T[],
  isRendered: (row: T) => boolean,
): void {
  const next = source.filter(isRendered);
  let prefix = 0;
  while (prefix < rendered.length && prefix < next.length && rendered[prefix] === next[prefix]) prefix += 1;
  let suffix = 0;
  while (
    suffix < rendered.length - prefix &&
    suffix < next.length - prefix &&
    rendered[rendered.length - 1 - suffix] === next[next.length - 1 - suffix]
  ) suffix += 1;

  // 只碰变化区间。长度变化时旧实现会 splice(0, rendered.length, ...next)，把一次静默插删
  // 升级成整表替换；保留数组身份和前后未变行，让 Vue 不必重建整个时间线。
  if (prefix === next.length && prefix === rendered.length) return;
  if (prefix === rendered.length) rendered.push(...next.slice(prefix, next.length - suffix));
  else if (prefix === next.length) rendered.length = next.length;
  else rendered.splice(prefix, rendered.length - prefix - suffix, ...next.slice(prefix, next.length - suffix));
}
