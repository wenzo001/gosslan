import assert from "node:assert/strict";
import { test } from "node:test";
import { createStartupPhaseTracker } from "./startupPhases.ts";

test("启动阶段按固定顺序记录，重复标记覆盖同一阶段", () => {
  let now = 100;
  const tracker = createStartupPhaseTracker(() => now);
  now = 110;
  tracker.mark("imported");
  now = 140;
  tracker.mark("coreReady");
  now = 150;
  tracker.mark("routeReady");
  now = 170;
  tracker.mark("imported");
  assert.deepEqual(tracker.snapshot(), [
    { phase: "imported", atMs: 70 },
    { phase: "coreReady", atMs: 40 },
    { phase: "routeReady", atMs: 50 },
  ]);
});

test("时钟回拨不产生负启动耗时", () => {
  let now = 100;
  const tracker = createStartupPhaseTracker(() => now);
  now = 90;
  assert.equal(tracker.mark("routeReady"), 0);
});
