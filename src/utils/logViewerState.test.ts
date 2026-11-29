import assert from "node:assert/strict";
import test from "node:test";
import {
  INITIAL_LOG_FOLLOW_LATEST,
  captureLogDetailSnapshot,
  isLogDetailHidden,
  isAtLogTop,
  normalizeLogAnchorOffset,
  reduceLogFollowLatest,
  resolveLogAnchorScrollTop,
  type LogDetailSnapshot,
} from "./logViewerState.ts";

const detailRow = (overrides: Partial<LogDetailSnapshot> = {}) => ({
  key: "log-a",
  level: "warn",
  time: "12:34:56",
  target: "<mark>[ble]</mark>",
  message: "<mark>retry</mark> 300ms",
  count: 4,
  lineNumber: 17,
  timestamp: 1_731_999_999_000,
  capturedAt: 1_732_000_000_000,
  ...overrides,
});

test("日志跟随初始态：打开页面跟随顶部最新", () => {
  assert.equal(INITIAL_LOG_FOLLOW_LATEST, true);
});

test("用户离顶后停止跟随；新日志与程序补偿到顶都不改回跟随", () => {
  let following = INITIAL_LOG_FOLLOW_LATEST;
  following = reduceLogFollowLatest(following, { type: "scroll", source: "user", atTop: false });
  assert.equal(following, false);
  following = reduceLogFollowLatest(following, { type: "rows-changed" });
  assert.equal(following, false);
  following = reduceLogFollowLatest(following, { type: "scroll", source: "program", atTop: true });
  assert.equal(following, false, "prepend 锚定补偿不能被当成用户回到顶部");
});

test("只有用户主动到顶且详情关闭才恢复跟随", () => {
  let following = false;
  following = reduceLogFollowLatest(following, { type: "scroll", source: "user", atTop: true });
  assert.equal(following, true);
  following = reduceLogFollowLatest(following, { type: "scroll", source: "user", atTop: false });
  following = reduceLogFollowLatest(following, { type: "scroll", source: "user", atTop: true, detailOpen: true });
  assert.equal(following, false);
});

test("选中详情暂停跟随；关闭详情不会自动恢复，点另一行只替换快照", () => {
  let following = true;
  following = reduceLogFollowLatest(following, { type: "selection", open: true });
  assert.equal(following, false);
  following = reduceLogFollowLatest(following, { type: "selection", open: false });
  assert.equal(following, false, "关闭只结束详情固定，不代替用户主动回顶");
  following = reduceLogFollowLatest(following, { type: "back-to-top", detailOpen: false });
  assert.equal(following, true);
});

test("回到顶部按钮是显式用户动作；详情打开时只滚顶、不开启跟随", () => {
  assert.equal(reduceLogFollowLatest(false, { type: "back-to-top", detailOpen: false }), true);
  assert.equal(reduceLogFollowLatest(false, { type: "back-to-top", detailOpen: true }), false);
});

test("顶部判定容忍 2px 的取整误差，离顶超过容差即停止", () => {
  assert.equal(isAtLogTop(0), true);
  assert.equal(isAtLogTop(2), true);
  assert.equal(isAtLogTop(2.01), false);
  assert.equal(isAtLogTop(Number.NaN), false);
});

test("详情快照冻结原始字段、合并数、行号与捕获时间，且剥掉列表高亮", () => {
  const source = detailRow();
  const snapshot = captureLogDetailSnapshot(source, 17, 1_732_000_000_123);
  assert.deepEqual(snapshot, {
    key: "log-a",
    level: "warn",
    time: "12:34:56",
    target: "[ble]",
    message: "retry 300ms",
    count: 4,
    lineNumber: 17,
    timestamp: 1_731_999_999_000,
    capturedAt: 1_732_000_000_123,
  });
  source.message = "polled / merged / resized replacement";
  source.count = 99;
  source.lineNumber = 1;
  source.capturedAt = 0;
  assert.equal(snapshot.message, "retry 300ms");
  assert.equal(snapshot.count, 4);
  assert.equal(snapshot.lineNumber, 17);
  assert.equal(snapshot.capturedAt, 1_732_000_000_123);
  assert.equal(Object.isFrozen(snapshot), true);
});

test("选中行被筛选或合并隐藏时仍判定为隐藏，详情快照本身不丢失", () => {
  const snapshot = captureLogDetailSnapshot(detailRow(), 17, 1_732_000_000_123);
  assert.equal(isLogDetailHidden(snapshot.key, [{ key: "other" }]), true);
  assert.equal(isLogDetailHidden(snapshot.key, [{ key: "other" }, { key: snapshot.key }]), false);
  assert.equal(snapshot.message, "retry 300ms");
});

test("DOM 锚点先扣掉 OverlayScroll content padding，避免 prepend 后固定漂移 8px", () => {
  const anchor = { key: "b", offset: normalizeLogAnchorOffset(-14, 8) };
  assert.equal(anchor.offset, -22);
  const rows = [{ key: "new" }, { key: "a" }, { key: "b" }];
  const starts = [0, 37, 63];
  const top = resolveLogAnchorScrollTop(rows, anchor, (i) => starts[i]);
  assert.equal(top, 85);
  assert.equal(8 + starts[2] - top, -14, "恢复后的真实 DOM 行内偏移与捕获时一致");
});

test("prepend 锚定按稳定行 key + 行内偏移求目标，不按旧 scrollTop", () => {
  const before = [{ key: "a" }, { key: "b" }, { key: "c" }];
  const after = [{ key: "new-1" }, { key: "new-2" }, ...before];
  const anchor = { key: "b", offset: 13.5 };
  const starts = (keys: { key: string }[]) => {
    const out: number[] = [];
    let top = 0;
    for (const row of keys) {
      out.push(top);
      top += row.key.startsWith("new") ? 37 : 26;
    }
    return out;
  };
  const oldTop = starts(before)[1] - anchor.offset;
  const newTop = starts(after)[3] - anchor.offset;
  assert.notEqual(oldTop, newTop, "前置两行后旧像素坐标会落到另一条日志");
  assert.equal(resolveLogAnchorScrollTop(after, anchor, (i) => starts(after)[i]), newTop);
  assert.equal(resolveLogAnchorScrollTop(after, { key: "gone", offset: 0 }, (i) => starts(after)[i]), null);
});
