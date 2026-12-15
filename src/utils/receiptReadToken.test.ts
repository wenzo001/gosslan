import { test } from "node:test";
import assert from "node:assert/strict";
import { buildThemeTokens, hexToRgb, rgbToOklch, wcagRatio, apcaLc, seedTokens, SEED_TOKENS } from "./themePalette.ts";

function lab(h: string): number[] {
  const o = rgbToOklch(hexToRgb(h));
  const r = (o.H * Math.PI) / 180;
  return [o.L, o.C * Math.cos(r), o.C * Math.sin(r)];
}
function dE(a: string, b: string) {
  const x = lab(a);
  const y = lab(b);
  return Math.hypot(x[0] - y[0], x[1] - y[1], x[2] - y[2]);
}

const SEEDS = [
  "#2f6bff", "#00b578", "#ff6b35", "#8b5cf6", "#e53e3e", "#0ea5e9",
  "#808080", "#7f7f7f", "#a8a8a8", "#4b5563", "#000000", "#ffffff",
  "#fde047", "#facc15", "#fef08a", "#0f766e", "#b45309", "#ec4899", "#65a30d", "#1e293b", "#f97316",
];

test("SEED_TOKENS 含 receipt-read 且 seedTokens 与全量地图一致", () => {
  assert.equal(SEED_TOKENS.length, 13);
  assert.ok((SEED_TOKENS as readonly string[]).includes("--gosslan-receipt-read"));
  for (const mode of ["light", "dark"] as const) {
    for (const seed of SEEDS) {
      assert.equal(seedTokens(seed, mode)["--gosslan-receipt-read"], buildThemeTokens(seed, mode)["--gosslan-receipt-read"]);
    }
  }
});

test("已读回执档矩阵：WCAG/APCA/彩度/与 text-2 的 OKLab 距离全部达标", () => {
  const bad: string[] = [];
  for (const mode of ["light", "dark"] as const) {
    const bg = mode === "light" ? "#ffffff" : "#252628";
    for (const seed of SEEDS) {
      const t = buildThemeTokens(seed, mode);
      const read = t["--gosslan-receipt-read"];
      assert.match(read, /^#[0-9a-f]{6}$/);
      const r = hexToRgb(read);
      const w = wcagRatio(r, hexToRgb(bg));
      const a = Math.abs(apcaLc(r, hexToRgb(bg)));
      const c = rgbToOklch(r).C;
      const d = dE(read, t["--gosslan-text-2"]);
      if (w < 4.5 || a < 45 || c < 0.10 || d < 0.15) {
        bad.push(`${mode} ${seed} ${read} wcag=${w.toFixed(2)} apca=${a.toFixed(1)} C=${c.toFixed(3)} dE=${d.toFixed(3)}`);
      }
    }
  }
  assert.deepEqual(bad, []);
});

test("中性/黑白种子回退到出厂蓝色相且保持有彩", () => {
  for (const mode of ["light", "dark"] as const) {
    const vals = ["#808080", "#000000", "#ffffff"].map((s) => buildThemeTokens(s, mode)["--gosslan-receipt-read"]);
    assert.equal(vals[0], vals[1]);
    assert.equal(vals[0], vals[2]);
    assert.ok(rgbToOklch(hexToRgb(vals[0])).C >= 0.1);
    assert.notEqual(vals[0], buildThemeTokens("#2f6bff", mode)["--gosslan-text-2"]);
  }
});
