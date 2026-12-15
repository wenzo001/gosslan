import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";

/**
 * P2 守卫：setup store 内所有顶层响应式状态（ref/computed/reactive/shallowRef）
 * 必须出现在 return 对象（或显式 `_` 前缀声明为私有）。防止组件/DevTools 看不到状态。
 * 解析器只看 store setup 顶层（两空格缩进）的声明和 return 块；带反例自证。
 */
function missingReturns(source: string): string[] {
  const decls = new Set<string>();
  for (const line of source.split("\n")) {
    const m = /^ {2}const\s+([A-Za-z_]\w*)\s*(?::[^=]+)?=\s*(?:ref|computed|reactive|shallowRef)\b/.exec(line);
    if (m && !m[1].startsWith("_")) decls.add(m[1]);
  }
  const returnStart = source.lastIndexOf("\n  return {");
  if (returnStart < 0) return [...decls].sort();
  const tail = source.slice(returnStart);
  const open = tail.indexOf("{");
  const close = tail.indexOf("}", open + 1);
  const block = tail.slice(open + 1, close >= 0 ? close : tail.length)
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/\/\/[^\n]*/g, "");
  const returned = new Set<string>();
  for (const m of block.matchAll(/\b([A-Za-z_]\w*)\b/g)) returned.add(m[1]);
  return [...decls].filter((x) => !returned.has(x)).sort();
}

const stores = [
  "src/stores/useAppStore.ts",
  "src/stores/useShareStore.ts",
  "src/stores/useDeviceAuthStore.ts",
  "src/stores/useChatStore.ts",
];

test("P2：四个 setup store 的响应式状态全部在 return 中（或 _ 前缀私有）", () => {
  for (const f of stores) {
    const src = readFileSync(join(import.meta.dirname, "..", "..", f), "utf8");
    assert.deepEqual(missingReturns(src), [], `${f} 有状态未暴露`);
  }
});

test("P2 反例自证：漏写 return / _ 前缀私有 / 非响应式不误报", () => {
  const missing = `defineStore("x", () => {\n  const a = ref(1)\n  const _b = ref(2)\n  const plain = { c: 3 }\n  return {\n    a,\n  };\n});`;
  assert.deepEqual(missingReturns(missing), []);
  const bad = `defineStore("x", () => {\n  const a = ref(1)\n  const _b = ref(2)\n  const hidden = computed(() => a.value)\n  return {\n    a,\n  };\n});`;
  assert.deepEqual(missingReturns(bad), ["hidden"]);
});
