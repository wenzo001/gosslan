import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import { ACTIVE_CONV_TRACE_LIMIT, pushActiveConvWrite, type ActiveConvWrite } from "./activeConvTrace.ts";

/**
 * 问题 1「点群成员头像，背景聊天的选中会话被改了」的**现场抓取器**（方案 §2.4）。
 *
 * 这一份钉两件事：
 * ① 环形缓冲本身的行为（纯函数，真跑）：超过上限丢**最旧**的那条，不改入参；
 * ② 抓取器的安装点与守卫（源码形状）：`useChatStore` 真的把它装到了 `activeConv` 上，
 *    且 util 里有 DEV 守卫 —— 少了守卫，生产构建会把每次切会话的调用栈都攒在内存里。
 *
 * 形状对了但行为坏了，由运行时探针（`check-ui-runtime.mjs` 的 groupadmin 段）兜底：
 * 那段量"点头像前后 activeConv 写入次数"，两个数相等才算没写。
 */

const read = (rel: string) => readFileSync(fileURLToPath(new URL(rel, import.meta.url)), "utf8");

const entry = (value: string | null, prev: string | null = null): ActiveConvWrite => ({
  value,
  prev,
  at: 1_760_000_000_000,
  stack: "Error: test",
});

test("环形缓冲：按写入顺序追加，最新一条在最后", () => {
  const log = pushActiveConvWrite([], entry("a"));
  const next = pushActiveConvWrite(log, entry("b", "a"));
  assert.deepEqual(next.map((e) => e.value), ["a", "b"]);
});

test("环形缓冲：超过上限丢最旧的一条（不是丢最新、也不是整体清空）", () => {
  let log: ActiveConvWrite[] = [];
  for (let i = 0; i < ACTIVE_CONV_TRACE_LIMIT + 5; i += 1) log = pushActiveConvWrite(log, entry(`c${i}`));
  assert.equal(log.length, ACTIVE_CONV_TRACE_LIMIT);
  assert.equal(log[0]?.value, "c5", "最旧的 5 条必须被挤掉");
  assert.equal(log.at(-1)?.value, `c${ACTIVE_CONV_TRACE_LIMIT + 4}`, "最新那条必须在");
});

test("环形缓冲：不改入参（调用方手里的数组不能被偷改）", () => {
  const original = [entry("a")];
  const snapshot = [...original];
  pushActiveConvWrite(original, entry("b", "a"));
  assert.deepEqual(original, snapshot, "入参数组必须原样");
});

test("上限可注入：给 2 就只留 2 条（证明 limit 参数真的生效）", () => {
  const log = pushActiveConvWrite([entry("a"), entry("b")], entry("c", "b"), 2);
  assert.deepEqual(log.map((e) => e.value), ["b", "c"]);
});

test("安装点：useChatStore 真的把追踪器装到了 activeConv 上（且注入 vue 的 watch）", () => {
  const storeSrc = read("../stores/useChatStore.ts");
  assert.match(
    storeSrc,
    /installActiveConvTrace\(activeConv, watch\)/,
    "useChatStore 必须把它装在 activeConv 上并注入 watch（不然抓不到任何写入）",
  );
  const utilSrc = read("./activeConvTrace.ts");
  assert.match(utilSrc, /import type \{ Ref \} from "vue"/, "util 只许 type-only 引 vue（否则 node --test 引不动）");
  assert.ok(
    !/^import \{[^}]*\bwatch\b[^}]*\} from "vue";?$/m.test(utilSrc),
    "util 不许值引 vue 的 watch（改成注入式就是为了让单测能在纯 Node 里跑）",
  );
});

test("DEV 守卫：生产构建里必须早退（否则每次切会话都攒调用栈）", () => {
  const utilSrc = read("./activeConvTrace.ts");
  assert.match(utilSrc, /import\.meta[\s\S]{0,80}?env\?\.DEV === true/, "必须有 import.meta.env.DEV 守卫");
  assert.match(utilSrc, /if \(!dev \|\| typeof window === "undefined"\) return/, "守卫不成立时必须直接返回");
});

test("反例自证：把 DEV 守卫去掉，上面那条判据必须红", () => {
  const utilSrc = read("./activeConvTrace.ts");
  const noGuard = utilSrc.replace(
    /if \(!dev \|\| typeof window === "undefined"\) return \(\) => \{\};/,
    "",
  );
  assert.notEqual(noGuard, utilSrc, "反例自证：守卫那行没被替换到，锚点已漂");
  assert.ok(
    !/if \(!dev \|\| typeof window === "undefined"\) return \(\) => \{\};/.test(noGuard),
    "去掉守卫后判据竟然还绿 ⇒ 这条判据在空转",
  );
});
