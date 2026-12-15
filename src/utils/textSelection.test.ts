import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";

const { Window } = await import("happy-dom");
const win = new Window();
Object.assign(globalThis, {
  Element: win.Element,
  HTMLInputElement: win.HTMLInputElement,
  HTMLTextAreaElement: win.HTMLTextAreaElement,
});
const { isEditableTextTarget } = await import("./textSelection.ts");

function node(tag: string, attrs: Record<string, string> = {}, childTag?: string): HTMLElement {
  const el = win.document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) el.setAttribute(key, value);
  if (childTag) el.appendChild(win.document.createElement(childTag));
  return el as unknown as HTMLElement;
}

test("空输入框、文本域与可编辑内容放行系统右键菜单", () => {
  assert.equal(isEditableTextTarget(node("input")), true);
  assert.equal(isEditableTextTarget(node("textarea")), true);
  assert.equal(isEditableTextTarget(node("div", { contenteditable: "true" }, "span")), true);
  assert.equal(isEditableTextTarget(node("div", { contenteditable: "plaintext-only" })), true);
  assert.equal(isEditableTextTarget(node("div", { contenteditable: "" })), true);
});

test("只读、禁用、显式不可编辑与非编辑区域仍拦截", () => {
  assert.equal(isEditableTextTarget(node("input", { readonly: "" })), false);
  assert.equal(isEditableTextTarget(node("textarea", { disabled: "" })), false);
  assert.equal(isEditableTextTarget(node("div", { contenteditable: "false" })), false);
  assert.equal(isEditableTextTarget(node("div")), false);
  assert.equal(isEditableTextTarget(null), false);
});

test("全局右键兜底必须先放行可编辑控件", () => {
  const app = readFileSync(join(import.meta.dirname, "..", "App.vue"), "utf8");
  const guard = app.slice(app.indexOf("function suppressContextMenu"), app.indexOf("useEventListener(window, \"contextmenu\""));
  assert.ok(guard.includes("isEditableTextTarget(e.target)"));
  assert.ok(guard.indexOf("isEditableTextTarget(e.target)") < guard.indexOf("e.preventDefault()"));
});
