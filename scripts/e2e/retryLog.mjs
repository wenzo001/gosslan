// 汇总行的外层时间是写盘时间。last 才是最后一次事件的 UTC 时间，日期取内层首条原文。
export function priorRetrySummary(line, cutoffMs) {
  const m = line.match(/code=LOG_REPEAT repeat=\d+ first=(\d\d:\d\d:\d\d) last=(\d\d:\d\d:\d\d) .*?(\d{4}-\d\d-\d\d) /);
  if (!m) return false;
  const last = Date.parse(m[3] + "T" + m[2] + "Z") + (m[2] < m[1] ? 86400000 : 0);
  return last <= cutoffMs;
}
