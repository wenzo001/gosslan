import assert from "node:assert/strict";
import test from "node:test";
import { priorRetrySummary } from "./e2e/retryLog.mjs";

test("只排除完成前的延迟汇总，完成后重投、跨日和未知格式不能漏报", () => {
  const cutoff = Date.parse("2026-12-31T14:19:05.462Z");
  const line = "2026-12-31 14:19:16 info [content] code=LOG_REPEAT repeat=2 first=14:18:46 last=14:18:50 [dev] 2026-12-31 14:18:46 info [content] 建链自动重试未完成内容 cid=abc";
  assert.ok(priorRetrySummary(line, cutoff));
  assert.ok(!priorRetrySummary(line.replace("14:18:50", "14:19:06"), cutoff));
  assert.ok(!priorRetrySummary(line.replace("14:18:50", "00:00:02"), cutoff));
  assert.ok(!priorRetrySummary(line.replace("last=", "unknown="), cutoff));
  assert.ok(!priorRetrySummary("建链自动重试未完成内容 cid=abc", cutoff));
});
