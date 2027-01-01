import assert from "node:assert/strict";
import { test } from "node:test";
import { isIgnorableWindowError } from "./windowErrorFilter.ts";

test("ResizeObserver 循环通知噪声被忽略，真实脚本错误仍会上报", () => {
  assert.equal(isIgnorableWindowError("ResizeObserver loop completed with undelivered notifications."), true);
  assert.equal(isIgnorableWindowError("ResizeObserver loop limit exceeded"), true);
  assert.equal(isIgnorableWindowError("Script error."), false);
  assert.equal(isIgnorableWindowError("TypeError: cannot read properties of undefined"), false);
  assert.equal(isIgnorableWindowError(""), false);
  assert.equal(isIgnorableWindowError(undefined), false);
});
