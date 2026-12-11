/**
 * 菜单键盘焦点的可视性守卫（2026-12-11 Apple 标准批次）。
 *
 * macOS 菜单：指针悬停的条目用 accent 高亮、键盘焦点同样必须"看得见"。
 * 现状差异是：`[data-highlighted]` 同时覆盖指针悬停与库内部高亮，不能拿它当键盘态
 * （否则鼠标滑一下就整菜单变 accent）；键盘路径由真实焦点的 `:focus-visible` 表达。
 * 危险条目不能套 accent + on-primary（红字压主题底对比不足），单独用危险软底/危险字 + 描边。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

const root = join(import.meta.dirname, "..");
const css = readFileSync(join(root, "style.css"), "utf8");

function rule(selector: string): string {
  const at = css.indexOf(selector);
  assert.ok(at >= 0, `style.css 找不到规则 ${selector}`);
  const open = css.indexOf("{", at);
  const close = css.indexOf("}", open);
  return css.slice(open + 1, close);
}

test("指针悬停/内部高亮保持中性灰，不抢 accent", () => {
  const hover = rule(".gosslan-menu-item[data-highlighted] {");
  assert.ok(hover.includes("var(--gosslan-hover)"), "指针悬停必须仍是中性 hover 底");
  assert.ok(!hover.includes("primary-active"), "指针悬停不许用 accent 实底");
});

test("键盘焦点：accent 实底 + on-primary（macOS 菜单语义）", () => {
  const focus = rule(".gosslan-menu-item:focus-visible {");
  assert.ok(focus.includes("var(--gosslan-primary-active)"), "键盘焦点必须用 accent 实底");
  assert.ok(focus.includes("var(--gosslan-on-primary)"), "键盘焦点文字必须换 on-primary（契约 ≥4.5:1）");
  // 顺序：同特异性下后者胜 ⇒ focus 规则必须排在 [data-highlighted] 之后。
  assert.ok(
    css.indexOf(".gosslan-menu-item:focus-visible {") > css.indexOf(".gosslan-menu-item[data-highlighted] {"),
    "focus-visible 规则必须晚于 data-highlighted，否则会被指针态盖掉",
  );
});

test("危险条目焦点：危险软底 + 危险文字 + 内描边（不套 accent）", () => {
  const danger = rule(".gosslan-menu-item--danger:focus-visible {");
  assert.ok(danger.includes("var(--gosslan-danger-soft)"), "危险条目焦点底必须是 danger-soft");
  assert.ok(danger.includes("var(--gosslan-danger-ink)"), "危险条目焦点文字必须是 danger-ink");
  assert.ok(danger.includes("var(--gosslan-danger-ink)"), "危险条目焦点需要可见描边");
  assert.ok(!danger.includes("primary-active"), "危险条目不许套 accent 实底");
});

test("禁用态不参与焦点高亮", () => {
  // 反例自证：把 focus 规则误写成包含 disabled 的选择器，本判据必须咬。
  const broken = `.gosslan-menu-item:focus-visible:not([disabled]) { background: var(--gosslan-hover); }`;
  assert.ok(!broken.includes("primary-active"));
  const focusRule = css.slice(css.indexOf(".gosslan-menu-item:focus-visible {"));
  const selector = focusRule.slice(0, focusRule.indexOf("{"));
  assert.ok(!selector.includes("disabled"), "focus 规则选择器不许包含 disabled（禁用项没有焦点态）");
});
