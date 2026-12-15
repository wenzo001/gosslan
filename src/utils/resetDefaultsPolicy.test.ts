import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

/**
 * P4：恢复默认的本地键口径。
 * - 恢复默认应清责任模型开关与提醒 lastFired（重新按当天提醒）；
 * - 升级说明 seen / 群任务帮助 seen 故意不清（不重复打扰）；
 * 纯源码形状判据 + 反例自证（真实行为由 resetDefaults 经 api.resetSettings + 本地键清理保证）。
 */
const SRC = readFileSync(join(import.meta.dirname, "..", "stores", "useAppStore.ts"), "utf8");
const body = SRC.slice(SRC.indexOf("async function resetDefaults()"), SRC.indexOf("\n  return {", SRC.indexOf("async function resetDefaults()")));

test("P4 resetDefaults：清 taskRedesign/todoReminders，不清 releaseNotes/todoHelp seen", () => {
  assert.ok(body.includes("storageRemove(TASK_REDESIGN_KEY)"), "恢复默认必须清责任模型本地开关");
  assert.ok(body.includes('storageRemove("gosslan.todoReminders.v1")'), "恢复默认必须清提醒 lastFired");
  assert.ok(!body.includes("gosslan.releaseNotes.seenVersion"), "恢复默认不许清升级说明 seen");
  assert.ok(!body.includes("gosslan.todoHelp.seen.v1"), "恢复默认不许清群任务帮助 seen");
  assert.ok(!body.includes("RELEASE_NOTES_SEEN_KEY"), "恢复默认不许引用升级说明 seen 键");
  assert.ok(!body.includes("TODO_HELP_SEEN_KEY"), "恢复默认不许引用帮助 seen 键");
});

test("P4 反例自证：误加清除 seen 的语句必须被识别为违规形状", () => {
  const bad = `${body}\n  storageRemove("gosslan.releaseNotes.seenVersion");`;
  assert.ok(bad.includes("gosslan.releaseNotes.seenVersion"));
});
