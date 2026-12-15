import { test } from "node:test";
import assert from "node:assert/strict";
import {
  UI_SCALE_DEFAULT,
  UI_SCALE_LEVELS,
  isUiScalePercent,
  parseUiScale,
  stepUiScale,
  uiScaleFactor,
  uiScaleLabel,
  uiScaleSupported,
} from "./uiScale.ts";

test("档位就是 90/100/110/125/150/175/200（增删要同时改测试与设置页）", () => {
  assert.deepEqual([...UI_SCALE_LEVELS], [90, 100, 110, 125, 150, 175, 200]);
  assert.equal(UI_SCALE_DEFAULT, 100);
});

test("parseUiScale：非法/缺失一律回 100%（不把脏数据带进 zoom）", () => {
  for (const raw of [null, undefined, "", "abc", "0", "1000", "-10", "99.5"]) {
    assert.equal(parseUiScale(raw), 100, `${String(raw)} 应回默认`);
  }
  assert.equal(parseUiScale("90"), 90);
  assert.equal(parseUiScale("150"), 150);
  assert.equal(parseUiScale("200"), 200);
});

test("isUiScalePercent 只认精确档位", () => {
  for (const v of [90, 100, 110, 125, 150, 175, 200]) assert.equal(isUiScalePercent(v), true);
  for (const v of [95, 120, 250, 0, NaN, "100", null]) assert.equal(isUiScalePercent(v), false);
});

test("stepUiScale：逐档移动、到边界原地", () => {
  assert.equal(stepUiScale(100, 1), 110);
  assert.equal(stepUiScale(100, -1), 90);
  assert.equal(stepUiScale(90, -1), 90);
  assert.equal(stepUiScale(200, 1), 200);
  assert.equal(stepUiScale(125, 1), 150);
  assert.equal(stepUiScale(125, -1), 110);
});

test("uiScaleFactor / label", () => {
  assert.equal(uiScaleFactor(100), 1);
  assert.equal(uiScaleFactor(150), 1.5);
  assert.equal(uiScaleLabel(175), "175%");
});

test("uiScaleSupported：仅桌面平台支持应用级缩放（移动端不开放）", () => {
  assert.equal(uiScaleSupported({ mobile: false }), true);
  assert.equal(uiScaleSupported({ mobile: true }), false);
});
