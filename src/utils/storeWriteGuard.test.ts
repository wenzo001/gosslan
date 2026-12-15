import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";

/**
 * P1 守卫：组件/布局/composable 禁止直写 `app.* =` / `chat.* =`（Pinia 状态只能经 action 改写）。
 * 排除 stores/ 自身、测试与类型声明。带反例自证。
 */
export function directStoreWrites(source: string): string[] {
  const stripped = source
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/(^|[^:])\/\/[^\n]*/g, "$1");
  const hits: string[] = [];
  const lines = stripped.split("\n");
  for (let i = 0; i < lines.length; i += 1) {
    const m = /\b(app|chat)\.[A-Za-z_]\w*\s*=(?!=)/.exec(lines[i]);
    if (m) hits.push(`${i + 1}: ${lines[i].trim().slice(0, 100)}`);
  }
  return hits;
}

function walk(dir: string, acc: string[] = []): string[] {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = join(dir, e.name);
    if (e.isDirectory()) walk(p, acc);
    else if (/\.(vue|ts)$/.test(e.name)) acc.push(p);
  }
  return acc;
}

test("P1：非 store 源码无 app/chat 直接状态赋值", () => {
  const root = join(import.meta.dirname, "..");
  const offenders: string[] = [];
  for (const f of walk(root)) {
    const rel = f.slice(root.length + 1).replaceAll("\\", "/");
    if (rel.startsWith("stores/")) continue;
    if (/\.(test|spec)\.ts$/.test(rel) || rel.endsWith(".d.ts")) continue;
    const hits = directStoreWrites(readFileSync(f, "utf8"));
    if (hits.length) offenders.push(`${rel} -> ${hits.join(" | ")}`);
  }
  assert.deepEqual(offenders, []);
});

test("P1 反例自证：直写判红；比较/action/注释不误报", () => {
  assert.equal(directStoreWrites('if (app.isMobile) app.mobileView = "chat";').length, 1);
  assert.equal(directStoreWrites('chat.activeConv = null;').length, 1);
  assert.equal(directStoreWrites('const ok = app.mobileView === "chat";').length, 0);
  assert.equal(directStoreWrites('app.setMobileView("chat");').length, 0);
  assert.equal(directStoreWrites('// app.mobileView = "chat"').length, 0);
  assert.equal(directStoreWrites('/* app.mobileView = "chat" */').length, 0);
});
