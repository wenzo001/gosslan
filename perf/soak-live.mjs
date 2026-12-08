#!/usr/bin/env node
/**
 * 量具十二：常驻趋势采样（长时间运行的内存走势，JSONL 追加）。
 *
 * ## 为什么不是 `check-ui-runtime.mjs --only=leak` 的 25 小时版
 * 2026-12-08 在本机（Windows）跑它的 smoke（2 分钟空闲）时，**探针自身**有 2 条清理断言红：
 * interval 残留 3（基线 0）、以及 updater 的 30 分钟一次性定时器（`updater/schedule.ts`）。
 * 那两条在当前平台是"量具本来就红"，不是产品回归（同样的探针在 macOS 上是绿的）。
 * 拿它跑 25 小时只会得到一份不可判读的日志 ⇒ 这里退一步：只记录**真实应用**整棵进程树的走势，
 * 回答"挂一整天会不会涨"这个产品问题。等探针的 Windows 清理问题修掉，再用官方那条口径。
 *
 * ## 口径
 * - 每 `--interval-s` 秒采一次 `perf/mem-tree.mjs --json`（同一口径：gosslan.exe + 其
 *   msedgewebview2 子进程，按角色分类）；
 * - 每行一条 JSON：`{at, totalMB, byRole, system}`；应用没起时记 `{at, missing:true}`；
 * - 不判绿红、不设阈值（趋势读数不进门禁，同 `perf/README` 的既有规矩）。
 *
 * 用法：
 *   node perf/soak-live.mjs --hours=25 --interval-s=180
 *   node perf/soak-live.mjs --hours=0.05 --interval-s=5 --out=%TEMP%\soak-smoke.jsonl
 * 输出：追加到 `--out`（缺省 `%TEMP%\gosslan-soak-<时间戳>.jsonl`）。
 */
import { execFileSync } from "node:child_process";
import { appendFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import process from "node:process";

const arg = (name, dflt) => {
  const hit = process.argv.find((a) => a.startsWith(`--${name}=`));
  return hit ? hit.slice(name.length + 3) : dflt;
};

const HOURS = Number(arg("hours", "25"));
const INTERVAL_S = Math.max(1, Number(arg("interval-s", "180")));
const OUT =
  arg("out", "") ||
  path.join(os.tmpdir(), `gosslan-soak-${new Date().toISOString().replace(/[:.]/g, "-")}.jsonl`);
const endAt = Date.now() + HOURS * 3600_000;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/**
 * 真实应用的 root pid：`gosslan.exe` 可能同时存在多个（用户应用 + 隔离实例）。
 * 取**最早启动**的那个（用户常驻应用），否则 mem-tree 会因为"同名 root 多个"直接报错，
 * 把这一条采样误记成 missing（2026-12-08 实测）。
 */
function liveRootPid() {
  try {
    const out = execFileSync(
      "powershell.exe",
      ["-NoProfile", "-NonInteractive", "-Command",
        "Get-Process gosslan -ErrorAction SilentlyContinue | Sort-Object StartTime | Select-Object -First 1 -ExpandProperty Id"],
      { encoding: "utf8", timeout: 15_000, windowsHide: true },
    ).trim();
    return /^\d+$/.test(out) ? out : "";
  } catch {
    return "";
  }
}

function sample() {
  const at = new Date().toISOString();
  try {
    const pid = liveRootPid();
    if (!pid) return { at, missing: true, note: "没有 gosslan 进程" };
    const out = execFileSync("node", ["perf/mem-tree.mjs", `--pid=${pid}`, "--json"], {
      encoding: "utf8",
      cwd: process.cwd(),
      timeout: 30_000,
    });
    const j = JSON.parse(out);
    return { at, totalMB: j.totalMedianMB, byRole: j.byRole, system: j.system };
  } catch (e) {
    // 应用没起 / 多开无法归树：如实记成"没量到"，不许写成 0。
    return { at, missing: true, note: String(e.message ?? e).slice(0, 120) };
  }
}

console.log(`soak-live: out=${OUT} hours=${HOURS} interval=${INTERVAL_S}s`);
let n = 0;
while (Date.now() < endAt) {
  const rec = sample();
  appendFileSync(OUT, JSON.stringify(rec) + "\n");
  n += 1;
  if (n % 20 === 0) console.log(`[${rec.at}] ${n} samples, last=${rec.totalMB ?? "missing"} MB`);
  await sleep(INTERVAL_S * 1000);
}
console.log(`soak-live done: ${n} samples -> ${OUT}`);
