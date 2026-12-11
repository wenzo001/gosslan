import { test } from "node:test";
import assert from "node:assert/strict";
import { clampMessageIndex, messageNavForKey, moveMessageIndex } from "./messageFocus.ts";

test("messageNavForKey：只认 ↑↓/Home/End，修饰键由调用方先拦住", () => {
  assert.equal(messageNavForKey("ArrowUp"), "prev");
  assert.equal(messageNavForKey("ArrowDown"), "next");
  assert.equal(messageNavForKey("Home"), "first");
  assert.equal(messageNavForKey("End"), "last");
  for (const other of ["Enter", " ", "Escape", "Tab", "a", "PageUp"]) {
    assert.equal(messageNavForKey(other), null, `${other} 不该触发消息导航`);
  }
});

test("clampMessageIndex：夹到 [0, len-1]，空列表给 null", () => {
  assert.equal(clampMessageIndex(0, 3), 0);
  assert.equal(clampMessageIndex(2, 3), 2);
  assert.equal(clampMessageIndex(-5, 3), 0);
  assert.equal(clampMessageIndex(9, 3), 2);
  assert.equal(clampMessageIndex(1.7, 3), 1);
  assert.equal(clampMessageIndex(0, 0), null);
});

test("moveMessageIndex：容器刚聚焦时 ↑ 去最新、↓ 去最早（macOS 列表口径）", () => {
  assert.equal(moveMessageIndex(null, "prev", 5), 4, "↑ 应落到最新一条");
  assert.equal(moveMessageIndex(null, "last", 5), 4);
  assert.equal(moveMessageIndex(null, "next", 5), 0, "↓ 应落到最早一条");
  assert.equal(moveMessageIndex(null, "first", 5), 0);
  assert.equal(moveMessageIndex(null, "prev", 0), null, "空列表不移动");
});

test("moveMessageIndex：逐条移动不越界；Home/End 直接跳首末", () => {
  assert.equal(moveMessageIndex(0, "prev", 5), 0, "首条再 ↑ 留在首条（不循环）");
  assert.equal(moveMessageIndex(4, "next", 5), 4, "末条再 ↓ 留在末条（不循环）");
  assert.equal(moveMessageIndex(2, "prev", 5), 1);
  assert.equal(moveMessageIndex(2, "next", 5), 3);
  assert.equal(moveMessageIndex(2, "first", 5), 0);
  assert.equal(moveMessageIndex(2, "last", 5), 4);
});
