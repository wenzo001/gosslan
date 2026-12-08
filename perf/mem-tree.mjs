#!/usr/bin/env node
/**
 * 量具十：**整棵进程树**的 WorkingSet 账单（Gosslan 常驻内存的唯一可复跑口径）。
 *
 * 为什么需要它：任务管理器里那一列是"每个进程多大"，而常驻成本是 **gosslan.exe + 它名下
 * 全部 msedgewebview2 子进程** 的合计。2026-12-08 实测：裸加全机 28 个 msedgewebview2 得
 * 2163 MB，按 ParentProcessId 归到 gosslan.exe 名下只有 8 个进程、1008 MB —— 前者是错的
 * 基线（大半是别的 WebView2 应用），后者才是。**口径错了，后面每一句"降了多少 MB"都是假的。**
 *
 * 设计约束：
 *   ① 只读：不改被量对象、不连应用、不要求应用开调试端口；
 *   ② 跨平台：Windows 走 `Win32_Process`（ppid 与 WorkingSetSize 都要），macOS 走 `ps`；
 *   ③ 按角色分类：浏览器 / 渲染 / GPU / 网络 / 存储 / 崩溃处理 / 宿主 —— 降内存要先知道
 *      降的是哪一类，否则"总量降了"可能只是把渲染进程的账挪到了 GPU 进程；
 *   ④ 多次采样取中位：单次读数会把瞬时峰值当趋势（`.workbuddy` 里踩过）；
 *   ⑤ 归因不到兄弟进程：只算 root 的子树，**绝不**把全机同名进程加进来。
 *
 * 用法：
 *   node perf/mem-tree.mjs                      # 3 次采样、2s 间隔，打印人读表
 *   node perf/mem-tree.mjs --json               # 机器读（JSON）
 *   node perf/mem-tree.mjs --root=gosslan.exe --samples=5 --interval-ms=1000
 *   node perf/mem-tree.mjs --root=blank-shell.exe   # 空白 Tauri 窗口的物理下界 F
 *
 * 退出码：0 = 量到了；2 = 没找到 root 进程（**不是 0 MB**，是没量到）。
 */

import { execFileSync } from "node:child_process";
import process from "node:process";

const arg = (name, dflt) => {
  const hit = process.argv.find((a) => a.startsWith(`--${name}=`));
  return hit ? hit.slice(name.length + 3) : dflt;
};
const flag = (name) => process.argv.includes(`--${name}`);

const ROOT_NAME = arg("root", process.platform === "win32" ? "gosslan.exe" : "gosslan");
const ROOT_PID = arg("pid", "");
const SAMPLES = Math.max(1, Number(arg("samples", "3")));
const INTERVAL_MS = Math.max(0, Number(arg("interval-ms", "2000")));
const AS_JSON = flag("json");

const MB = 1024 * 1024;
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** Windows：Win32_Process 一次取全量，再在 Node 侧按 ppid 归树（别在 PS 里写复杂脚本）。 */
function listWindows() {
  // `--pid` 指认时按 pid 取 root：生产安装包进程名是 `gosslan.exe`，但本地 release 构建
  // （`src-tauri/target/release/gosslan.exe`）在 WMI 里可能报成 `gosslan`（无扩展名）——
  // 只按名字过滤会把真 root 漏掉，`--pid` 这条路就永远量不到（2026-12-08 实测）。
  const nameFilter = ROOT_PID
    ? `ProcessId=${Number(ROOT_PID)} OR Name='msedgewebview2.exe'`
    : `Name='${ROOT_NAME}' OR Name='msedgewebview2.exe'`;
  const ps = `
$ErrorActionPreference='Stop'
$ProgressPreference='SilentlyContinue'
$procs = Get-CimInstance Win32_Process -Filter "${nameFilter}" |
  ForEach-Object { [pscustomobject]@{
    pid=[int]$_.ProcessId; ppid=[int]$_.ParentProcessId; name=[string]$_.Name;
    ws=[int64]$_.WorkingSetSize; priv=[int64]$_.PrivatePageCount; cmd=[string]$_.CommandLine } }
$os = Get-CimInstance Win32_OperatingSystem
[pscustomobject]@{
  procs=@($procs);
  totalMB=[int]($os.TotalVisibleMemorySize/1KB);
  freeMB=[int]($os.FreePhysicalMemory/1KB) } | ConvertTo-Json -Depth 4 -Compress`;
  const encoded = Buffer.from(ps, "utf16le").toString("base64");
  const out = execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-EncodedCommand", encoded], {
    encoding: "utf8",
    maxBuffer: 16 * 1024 * 1024,
    windowsHide: true,
  });
  const parsed = JSON.parse(out.trim());
  return {
    procs: (parsed.procs ?? []).map((p) => ({
      pid: p.pid,
      ppid: p.ppid,
      name: p.name,
      ws: p.ws,
      private: p.priv,
      cmd: p.cmd ?? "",
    })),
    system: { totalMB: parsed.totalMB, freeMB: parsed.freeMB },
  };
}

/** macOS / Linux：ps 的 rss 单位是 KB。 */
function listPosix() {
  const out = execFileSync("ps", ["-axo", "pid=,ppid=,rss=,comm=,args="], { encoding: "utf8", maxBuffer: 16 * 1024 * 1024 });
  const procs = [];
  for (const line of out.split("\n")) {
    const m = /^\s*(\d+)\s+(\d+)\s+(\d+)\s+(\S+)\s*(.*)$/.exec(line);
    if (!m) continue;
    const name = m[4].split("/").pop();
    if (name !== ROOT_NAME && name !== "msedgewebview2") continue;
    procs.push({ pid: Number(m[1]), ppid: Number(m[2]), name, ws: Number(m[3]) * 1024, private: null, cmd: m[5] ?? "" });
  }
  return { procs, system: null };
}

/** Chromium 子进程的角色，从命令行里读（这是唯一稳定的来源：进程名全都一样）。 */
function roleOf(p) {
  if (p.cmd.includes("--type=renderer")) return "renderer";
  if (p.cmd.includes("--type=gpu-process")) return "gpu";
  if (p.cmd.includes("--type=crashpad-handler")) return "crashpad";
  if (p.cmd.includes("--type=utility")) {
    if (p.cmd.includes("NetworkService")) return "network";
    if (p.cmd.includes("StorageService")) return "storage";
    return "utility";
  }
  return p.name === ROOT_NAME ? "host" : "browser";
}

/** 只取 root 的子树：先找 root，再 BFS。找不到 ⇒ null（没量到，不是 0）。 */
function treeOf(procs) {
  const roots = ROOT_PID
    ? procs.filter((p) => p.pid === Number(ROOT_PID))
    : procs.filter((p) => p.name === ROOT_NAME);
  if (!roots.length) return null;
  // 同名 root 有多个（多开实例 / 另一个 WebView2 应用）⇒ 必须由调用方用 --pid 指认，
  // 否则"合计"是两个应用的账加在一起 —— 那正是第一次踩过的坑（全机 28 个进程 2163 MB）。
  if (!ROOT_PID && roots.length > 1) {
    const pids = roots.map((p) => p.pid).join(", ");
    throw new Error(`同名 root 有 ${roots.length} 个（pid=${pids}）⇒ 请用 --pid=<pid> 指认一棵树，别把两个应用的账加在一起`);
  }
  const byParent = new Map();
  for (const p of procs) {
    if (!byParent.has(p.ppid)) byParent.set(p.ppid, []);
    byParent.get(p.ppid).push(p);
  }
  const seen = new Set();
  const tree = [];
  const queue = [...roots];
  while (queue.length) {
    const p = queue.shift();
    if (seen.has(p.pid)) continue;
    seen.add(p.pid);
    tree.push(p);
    for (const kid of byParent.get(p.pid) ?? []) queue.push(kid);
  }
  return tree;
}

function snapshot() {
  const raw = process.platform === "win32" ? listWindows() : listPosix();
  const tree = treeOf(raw.procs);
  if (!tree) return null;
  return {
    at: new Date().toISOString(),
    tree: tree.map((p) => ({ pid: p.pid, role: roleOf(p), wsMB: +(p.ws / MB).toFixed(1), privateMB: p.private == null ? null : +(p.private / MB).toFixed(1) })),
    totalMB: +(tree.reduce((a, p) => a + p.ws, 0) / MB).toFixed(1),
    system: raw.system
      ? {
          totalMB: raw.system.totalMB,
          freeMB: raw.system.freeMB,
          usedPct: +(((raw.system.totalMB - raw.system.freeMB) / raw.system.totalMB) * 100).toFixed(1),
        }
      : null,
  };
}

const median = (xs) => {
  const s = [...xs].sort((a, b) => a - b);
  const mid = Math.floor(s.length / 2);
  return s.length % 2 ? s[mid] : (s[mid - 1] + s[mid]) / 2;
};

const samples = [];
for (let i = 0; i < SAMPLES; i++) {
  if (i > 0 && INTERVAL_MS) await sleep(INTERVAL_MS);
  const s = snapshot();
  if (!s) {
    console.error(`✗ 没找到 ${ROOT_NAME} 进程 —— 这不是「0 MB」，是**没量到**（应用没起？名字不对？用 --root= 指定）`);
    process.exit(2);
  }
  samples.push(s);
  if (!AS_JSON) console.error(`  sample ${i + 1}/${SAMPLES}: ${s.totalMB} MB / ${s.tree.length} 进程`);
}

// 按 pid 对齐取中位；pid 换了一轮（应用重启）时该行只统计出现过的样本。
const byPid = new Map();
for (const s of samples) {
  for (const p of s.tree) {
    if (!byPid.has(p.pid)) byPid.set(p.pid, { pid: p.pid, role: p.role, ws: [], priv: [] });
    const row = byPid.get(p.pid);
    row.ws.push(p.wsMB);
    if (p.privateMB != null) row.priv.push(p.privateMB);
  }
}
const rows = [...byPid.values()]
  .map((r) => ({
    pid: r.pid,
    role: r.role,
    medianMB: +median(r.ws).toFixed(1),
    minMB: +Math.min(...r.ws).toFixed(1),
    maxMB: +Math.max(...r.ws).toFixed(1),
    samples: r.ws.length,
    medianPrivateMB: r.priv.length ? +median(r.priv).toFixed(1) : null,
  }))
  .sort((a, b) => b.medianMB - a.medianMB);

const totalMedian = +median(samples.map((s) => s.totalMB)).toFixed(1);
const byRole = {};
for (const r of rows) byRole[r.role] = +((byRole[r.role] ?? 0) + r.medianMB).toFixed(1);

const result = {
  root: ROOT_NAME,
  procs: rows.length,
  samples: samples.map((s) => ({ at: s.at, totalMB: s.totalMB })),
  totalMedianMB: totalMedian,
  byRole,
  rows,
  system: samples[samples.length - 1].system,
};

if (AS_JSON) {
  console.log(JSON.stringify(result, null, 2));
} else {
  console.log(`\nroot=${ROOT_NAME}  进程 ${rows.length} 个  采样 ${SAMPLES} 次  中位合计 ${totalMedian} MB`);
  console.log("role        pid      中位WS      min      max     私有提交");
  for (const r of rows) {
    console.log(
      `${r.role.padEnd(10)} ${String(r.pid).padEnd(7)} ${String(r.medianMB + " MB").padStart(9)} ` +
        `${String(r.minMB).padStart(8)} ${String(r.maxMB).padStart(8)} ${r.medianPrivateMB == null ? "        -" : String(r.medianPrivateMB + " MB").padStart(10)}`
    );
  }
  const roles = Object.entries(byRole).sort((a, b) => b[1] - a[1]);
  console.log(`\n按角色：${roles.map(([k, v]) => `${k} ${v} MB`).join(" · ")}`);
  const sys = result.system;
  if (sys) console.log(`系统：${sys.totalMB} MB / 空闲 ${sys.freeMB} MB（已用 ${sys.usedPct}%）`);
}

// 写盘：给"改前改后同机同构建"留一份可直接 diff 的读数。
if (arg("json-out", "")) {
  const fs = await import("node:fs");
  fs.writeFileSync(arg("json-out"), JSON.stringify(result, null, 2));
}
