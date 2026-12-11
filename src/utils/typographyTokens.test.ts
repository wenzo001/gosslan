/**
 * 字号体系唯一口径（2026-12-11 Apple 标准批次）。
 *
 * 现状：全站曾经两套词汇并存 —— 裸 `text-xs`/`text-sm`（Tailwind 默认 12/14px）
 * 与语义档 `text-meta`/`text-body`。同一语义出现 11/12/14 三种字号，行高也两套
 * （裸档自带 16/20px，语义档继承），层级不可控。现在：
 *   · 语义档成为唯一入口：caption 11/16、meta 12/16、body 14/20；
 *   · 裸档在**生产源码**里禁止出现（新代码一律语义档）；
 *   · 迁移按"像素级一致"做：text-xs → meta（12/16）、text-sm → body（14/20）。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join } from "node:path";

const root = join(import.meta.dirname, "..");
const srcRoot = join(root);
const tailwind = readFileSync(join(srcRoot, "..", "tailwind.config.js"), "utf8");

function productionFiles(dir: string): string[] {
  const out: string[] = [];
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) {
      out.push(...productionFiles(p));
      continue;
    }
    if (!/\.(vue|ts)$/.test(name)) continue;
    if (name.endsWith(".test.ts") || name.endsWith(".d.ts")) continue;
    out.push(p);
  }
  return out;
}

test("字号刻度就是契约里的 11/16、12/16、14/20", () => {
  for (const [key, size, leading] of [
    ["caption", "11px", "16px"],
    ["meta", "12px", "16px"],
    ["body", "14px", "20px"],
  ] as const) {
    const m = new RegExp(`${key}: \\["${size}", \\{ lineHeight: "${leading}" \\}\\]`).exec(tailwind);
    assert.ok(m, `tailwind 的 ${key} 必须是 ${size}/${leading}（行高统一，别退回 inherit）`);
  }
});

test("生产源码里不许再出现裸 text-xs / text-sm（新代码一律语义档）", () => {
  const offenders: string[] = [];
  for (const file of productionFiles(srcRoot)) {
    const src = readFileSync(file, "utf8");
    for (const m of src.matchAll(/\btext-(xs|sm)\b/g)) {
      const line = src.slice(0, m.index).split("\n").length;
      offenders.push(`${file.replace(srcRoot, "src")}:${line} → ${m[0]}`);
    }
  }
  assert.deepEqual(
    offenders,
    [],
    `还有裸字号（改用 text-meta / text-body）：\n${offenders.slice(0, 20).join("\n")}`,
  );

  // 反例自证：在内存里把一处修复改回裸档，扫描器必须抓到（否则这条是空转）。
  const probe = `class="text-xs"`;
  const found = [...probe.matchAll(/\btext-(xs|sm)\b/g)];
  assert.equal(found.length, 1, "反例 fixture 没被识别");
});

test("语义档的来源只有 tailwind config 一份（组件里不许再写任意 px 字号工具类）", () => {
  // `text-[13px]` 这类会被 Tailwind JIT 生成，但绕开了语义档 ⇒ 只允许在 whitespace/布局类里出现的字面量。
  const offenders: string[] = [];
  for (const file of productionFiles(srcRoot)) {
    const src = readFileSync(file, "utf8");
    for (const m of src.matchAll(/text-\[(\d+(?:\.\d+)?)px\]/g)) {
      const line = src.slice(0, m.index).split("\n").length;
      offenders.push(`${file.replace(srcRoot, "src")}:${line} → ${m[0]}`);
    }
  }
  assert.deepEqual(offenders, [], `出现任意 px 字号（请用语义档）：\n${offenders.slice(0, 20).join("\n")}`);
});
