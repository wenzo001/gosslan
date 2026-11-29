import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import test from "node:test";
import {
  REMEASURE_DEBOUNCE_MS,
  REMEASURE_SCROLLBAR_DEAD_ZONE_PX,
  createRemeasurePreservingAnchor,
} from "./remeasurePreservingAnchor.ts";

function harness(pinned = false) {
  const events: string[] = [];
  const timers = new Map<ReturnType<typeof setTimeout>, () => void>();
  const controller = createRemeasurePreservingAnchor({
    getWidth: () => 800,
    readAnchor: () => { events.push("capture"); return { key: "m1", offset: -12.5, top: 400 }; },
    isPinned: () => pinned,
    invalidate: () => events.push("invalidate"),
    measure: () => events.push("measure"),
    restoreAnchor: (anchor) => events.push(`anchor:${anchor.key}:${anchor.offset}`),
    restoreBottom: () => events.push("bottom"),
    after: () => events.push("after"),
    setTimer: (callback, ms) => {
      assert.equal(ms, REMEASURE_DEBOUNCE_MS);
      const timer = Symbol("timer") as unknown as ReturnType<typeof setTimeout>;
      timers.set(timer, callback);
      return timer;
    },
    clearTimer: (timer) => { timers.delete(timer); },
  });
  return {
    controller, events, timers,
    flush() {
      const jobs = [...timers.values()];
      timers.clear();
      for (const job of jobs) job();
    },
  };
}

test("首帧只建基线；≤24px 滚动条死区不重测，真实宽度变化才触发", () => {
  const h = harness();
  h.controller.observeWidth(800);
  h.controller.observeWidth(824);
  h.controller.observeWidth(800);
  assert.equal(h.timers.size, 0);
  assert.equal(REMEASURE_SCROLLBAR_DEAD_ZONE_PX, 24);
  h.controller.observeWidth(825);
  assert.equal(h.timers.size, 1, "真实布局变化必须进入 160ms 防抖");
});

test("先存锚点，160ms 后 invalidate→measure→恢复，顺序不可换", () => {
  const h = harness();
  h.controller.observeWidth(800);
  h.controller.observeWidth(700);
  assert.deepEqual(h.events, ["capture"], "锚点必须在变化前读取");
  h.flush();
  assert.deepEqual(h.events, ["capture", "invalidate", "measure", "anchor:m1:-12.5", "after"]);
});

test("window resize 与容器 RO 共用 trailing，连续事件只测/恢复一次", () => {
  const h = harness();
  h.controller.observeWidth(800);
  h.controller.schedule(); // window resize 先到
  h.controller.observeWidth(700); // RO 随后
  h.controller.schedule();
  assert.equal(h.timers.size, 1, "两个来源各排一个 timer 会双恢复");
  assert.equal(h.events.filter((event) => event === "capture").length, 1);
  h.flush();
  assert.equal(h.events.filter((event) => event === "measure").length, 1);
  assert.equal(h.events.filter((event) => event.startsWith("anchor:")).length, 1);
});

test("贴底态只恢复底部，不叠阅读锚点", () => {
  const h = harness(true);
  h.controller.schedule();
  h.flush();
  assert.deepEqual(h.events, ["capture", "invalidate", "measure", "bottom", "after"]);
});

test("卸载取消待测任务，不得在组件消失后 measure/restore", () => {
  const h = harness();
  h.controller.schedule();
  h.controller.cancel();
  h.flush();
  assert.deepEqual(h.events, ["capture"]);
});

test("VirtualList 接线：两个来源共用公共恢复器，缓存世代同步失效", () => {
  const src = readFileSync(join(import.meta.dirname, "..", "components", "VirtualList.vue"), "utf8");
  assert.match(src, /createRemeasurePreservingAnchor\(\{/);
  assert.match(src, /invalidatePreviewLayout\(\);\s*advanceBubbleCacheGeneration\(\);/);
  assert.match(src, /function onWindowResize\(\) \{\s*suppressTransient\(\);\s*remeasure\.schedule\(\);/);
  assert.match(src, /remeasure\.observeWidth\(el\.clientWidth\);/);
  assert.match(src, /remeasure\.cancel\(\);/);
  assert.doesNotMatch(src, /resizeTimer|resizeAnchor/, "旧的第二套 window resize 恢复器必须删掉");
  const broken = src.replace("remeasure.schedule();", "");
  assert.doesNotMatch(broken, /function onWindowResize\(\) \{\s*suppressTransient\(\);\s*remeasure\.schedule\(\);/, "反例：摘掉 window 接线后仍命中");
});
