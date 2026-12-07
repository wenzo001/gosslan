import assert from "node:assert/strict";
import { test } from "node:test";
import { heartbeatIntervalForLevel } from "./heartbeatPacing.ts";

test("二档起心跳降频，一档/退出档必须恢复 1 s", () => {
  assert.equal(heartbeatIntervalForLevel(0), 1000, "观察档必须 1 s");
  assert.equal(heartbeatIntervalForLevel(1), 1000, "退出到一档必须恢复 1 s");
  assert.equal(heartbeatIntervalForLevel(2), 5000, "二档降频到 5 s");
  assert.equal(heartbeatIntervalForLevel(3), 5000, "三档维持 5 s");
});
