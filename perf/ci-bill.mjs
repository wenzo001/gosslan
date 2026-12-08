#!/usr/bin/env node
/**
 * 量具十一：CI 的**五段账单**（queue / setup / build / test / post）。
 *
 * 为什么需要它：用户口径是"CI 大约要 45 分钟"，而 2026-12-08 实测最近一次成功的
 * Verify 是 **915s（15m15s）**、最近一次 tag run 是 26.7 分钟。**差异不是小事**：
 * 45 分钟里可能有一大半是排队（macOS arm64 容量，历史上排过 34 分钟），而"排队"
 * 优化不了代码；把 queue 和算力混在一起，任何"提速 100 倍"都是假的。
 *
 * 口径：GitHub Actions API 的 run / job / step 的 started_at/completed_at。
 *   queue = job.started_at − run.created_at（每个 job 各记，取最大 = 起跑延迟的上界）
 *   setup = "Set up job" / checkout / setup-node / 工具链 / 缓存 / `npm ci`
 *   build = 步骤名含「构建前端」/「编译」/「build」的那一步（npm ci 与 build 常被合成一步，
 *           所以这里可能把安装算进 build；**这是 API 粒度，不是分类错误**，脚本会标注）
 *   test  = 步骤名含「跑门禁」/「护栏非空转」/「门禁」/「lint」/「审计」
 *   post  = "Post …" 与 "Complete job"
 *
 * ⚠️ 边界：step 级时间戳的精度是秒；同一步里 `npm ci` + `npm run build` 分不开；
 *   拿不到日志（匿名 403），所以只能按步骤名分类 —— 分类规则写在代码里、改规则要改这里。
 *
 * 用法：
 *   node perf/ci-bill.mjs                 # 最近一次**成功**的 Verify run
 *   node perf/ci-bill.mjs --run=47957912113
 *   node perf/ci-bill.mjs --json          # 机器读
 *   node perf/ci-bill.mjs --limit=20      # 失败 run 也列出来（默认只挑成功的那次）
 *
 * 退出码：0 = 量到了；2 = 拿不到数据（gh 没登录 / 仓库读不到）。
 */

import { execFileSync } from "node:child_process";
import process from "node:process";

const arg = (name, dflt) => {
  const hit = process.argv.find((a) => a.startsWith(`--${name}=`));
  return hit ? hit.slice(name.length + 3) : dflt;
};
const AS_JSON = process.argv.includes("--json");
const RUN_ID = arg("run", "");
const LIMIT = Number(arg("limit", "20"));

function gh(path) {
  try {
    return JSON.parse(execFileSync("gh", ["api", path], { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 }));
  } catch (e) {
    console.error(`✗ 拿不到数据（gh api ${path}）：${String(e.stderr ?? e.message).slice(0, 300)}`);
    process.exit(2);
  }
}

const repo = execFileSync("git", ["remote", "get-url", "origin"], { encoding: "utf8" }).trim()
  .replace(/^.*[:/]([^/:]+\/[^/]+?)(?:\.git)?$/, "$1");

let runId = RUN_ID;
if (!runId) {
  const runs = gh(`repos/${repo}/actions/workflows/verify.yml/runs?per_page=${LIMIT}`).workflow_runs ?? [];
  const ok = runs.find((r) => r.conclusion === "success");
  if (!ok) {
    console.error(`✗ 最近 ${LIMIT} 次 Verify 里没有一次成功 —— 那不是"没有基线"，是**红的**（先修红再谈提速）`);
    process.exit(2);
  }
  runId = String(ok.id);
}
const run = gh(`repos/${repo}/actions/runs/${runId}`);
const jobs = gh(`repos/${repo}/actions/runs/${runId}/jobs?per_page=100`).jobs ?? [];

const t = (s) => (s ? Date.parse(s) : null);
const dur = (a, b) => (a != null && b != null ? (b - a) / 1000 : null);

const SETUP = /^(Set up job|Run actions\/|Run dtolnay|Run Swatinem|Run android-actions|安装依赖|安装 NDK|设置 NDK|Run taiki-e|Run actions\/setup-python)/;
const BUILD = /(构建前端|编译|npm run build|npm ci)/;
const TEST = /(跑门禁|护栏非空转|门禁|静态检查|Python（|Shell（|Markdown（|cargo-deny|cargo-audit|Windows 加载失败诊断)/;
const POST = /^(Post |Complete job)/;

function segmentOf(stepName) {
  if (POST.test(stepName)) return "post";
  if (TEST.test(stepName)) return "test";
  if (BUILD.test(stepName)) return "build";
  if (SETUP.test(stepName)) return "setup";
  return "other";
}

const runStart = t(run.created_at);
const rows = jobs.map((j) => {
  const seg = { queue: 0, setup: 0, build: 0, test: 0, post: 0, other: 0 };
  seg.queue = Math.max(0, (t(j.started_at) ?? runStart) - runStart) / 1000;
  for (const s of j.steps ?? []) {
    const d = dur(t(s.started_at), t(s.completed_at));
    if (d == null) continue;
    seg[segmentOf(s.name)] += d;
  }
  return {
    name: j.name,
    conclusion: j.conclusion,
    totalS: Math.round(dur(t(j.started_at), t(j.completed_at)) ?? 0),
    ...Object.fromEntries(Object.entries(seg).map(([k, v]) => [k, +v.toFixed(1)])),
  };
});

const runTotal = Math.round(dur(runStart, t(run.updated_at)) ?? 0);
const sum = (k) => Math.round(rows.reduce((a, r) => a + r[k], 0));
const totals = { queue: sum("queue"), setup: sum("setup"), build: sum("build"), test: sum("test"), post: sum("post"), other: sum("other") };
// 关键路径 = 最长的那个 job（wall clock 不是各段之和：job 之间是并行的）。
const critical = rows.reduce((a, b) => (b.totalS > a.totalS ? b : a), rows[0] ?? { name: "-", totalS: 0 });

if (AS_JSON) {
  console.log(JSON.stringify({ repo, runId: Number(runId), runCreatedAt: run.created_at, runTotalS: runTotal, totals, critical, jobs: rows }, null, 2));
} else {
  console.log(`repo=${repo} run=${runId}  event=${run.event}  起跑 ${run.created_at}  墙钟 ${runTotal}s（${(runTotal / 60).toFixed(1)} min）`);
  console.log(`\njob                                   结论      总时长   queue   setup   build    test    post`);
  for (const r of [...rows].sort((a, b) => b.totalS - a.totalS)) {
    const pad = (n) => String(n).padStart(7);
    console.log(`${r.name.slice(0, 38).padEnd(38)} ${String(r.conclusion).padEnd(9)}${pad(r.totalS)}${pad(r.queue)}${pad(r.setup)}${pad(r.build)}${pad(r.test)}${pad(r.post)}`);
  }
  console.log(`\n合计（并行 job 相加，不等于墙钟）：queue ${totals.queue}s · setup ${totals.setup}s · build ${totals.build}s · test ${totals.test}s · post ${totals.post}s`);
  console.log(`关键路径：${critical.name}  ${critical.totalS}s  ⇒ 墙钟的下界就是它（其余 job 都在它影子里）`);
  console.log(`⚠️ 45 分钟口径若与这里的数字不符，先查是不是排队/冷缓存那一档（history: macos arm64 排过 34 min）`);
}
