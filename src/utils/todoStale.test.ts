import { test } from "node:test";
import assert from "node:assert/strict";
import { isStaleTodoEvent } from "./todoStale.ts";

const MAX = 10 * 60 * 1000;

test("B5 isStaleTodoEvent：live 不被发送方时钟偏差误伤（慢/快 1 小时均不陈旧）", () => {
  const now = 1_000_000_000;
  // 对端时钟慢 1 小时：rec.ts 比本机早 1 小时
  assert.equal(isStaleTodoEvent({ recvTs: now - 3_600_000, localNow: now, delivery: "live", maxAgeMs: MAX }), false);
  // 对端时钟快 1 小时：rec.ts 比本机晚 1 小时（差值负数）
  assert.equal(isStaleTodoEvent({ recvTs: now + 3_600_000, localNow: now, delivery: "live", maxAgeMs: MAX }), false);
});

test("B5 isStaleTodoEvent：backfill 离线补发 2 小时前事件仍被过滤", () => {
  const now = 1_000_000_000;
  assert.equal(isStaleTodoEvent({ recvTs: now - 7_200_000, localNow: now, delivery: "backfill", maxAgeMs: MAX }), true);
  assert.equal(isStaleTodoEvent({ recvTs: now - 60_000, localNow: now, delivery: "backfill", maxAgeMs: MAX }), false);
});

test("B5 isStaleTodoEvent：缺 delivery 的旧事件保持旧逻辑", () => {
  const now = 1_000_000_000;
  assert.equal(isStaleTodoEvent({ recvTs: now - 3_600_000, localNow: now, maxAgeMs: MAX }), true);
  assert.equal(isStaleTodoEvent({ recvTs: now - 60_000, localNow: now, delivery: null, maxAgeMs: MAX }), false);
});

test("B5 isStaleTodoEvent：backfill 用发送方原始时间判断（本机 recvTs 是刚收到的时间）", () => {
  const now = 1_000_000_000;
  // 补发到达时 recvTs 被写成 now，但原始发送时间已是 2 小时前 ⇒ 应判陈旧。
  assert.equal(
    isStaleTodoEvent({
      recvTs: now,
      originTs: now - 7_200_000,
      localNow: now,
      delivery: "backfill",
      maxAgeMs: MAX,
    }),
    true,
  );
  assert.equal(
    isStaleTodoEvent({
      recvTs: now,
      originTs: now - 60_000,
      localNow: now,
      delivery: "backfill",
      maxAgeMs: MAX,
    }),
    false,
  );
});
