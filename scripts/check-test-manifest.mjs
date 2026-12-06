#!/usr/bin/env node
/**
 * 测试清单守卫（test manifest guard）—— 挡住「测试静默不跑」。
 *
 * ## 为什么要有这个脚本
 *
 * 本项目的前端断言、Rust 用例、非空转护栏各有几百条（条数由各自的输出打印 —— 抄在这里
 * 一定腐烂）。但**没有任何东西
 * 保证它们真的被执行**。已经真实发生过一次（见 `scripts/verify-guards.py` 里
 * 「`cargo test --features bluetooth <名>` 一个测试都不会跑、退出码 0」那条记录）：
 *
 *   · `bluetooth` 是**非默认 feature**（`src-tauri/Cargo.toml` 的 `[features]`）。
 *     漏掉 `--features bluetooth` ⇒ BLE 相关模块根本不编译 ⇒ 那 20 条用例
 *     连同被测代码一起消失，而 `cargo test` **全绿**。
 *   · 前端 `npm test` 用的是 **glob 模式**（`src` 下任意深度的 `.test.ts`）。新增测试文件天然
 *     被覆盖；剩下的风险是"glob 被改窄"，由 `checkFrontend()` 反向判。
 *
 * 两种都是「退出码 0 的空转」——最危险的那类故障：没有任何信号。
 *
 * ## 为什么是「比对名字」而不是「比对数量」
 *
 * 数量阈值（比如 `>= 503`）会产生反向激励：为了凑数而保留已经没有价值的测试，
 * 而删除一个过时测试反而要改阈值。名字比对没有这个问题：
 *
 *   · 缺名（基线里有、实际没跑） → **FAIL** —— 这正是「静默跳过」，必须拦。
 *   · 多名（基线里没有、实际跑了）→ **WARN** —— 新测试跑得好好的，不是故障；
 *     打印出来提示跑 `--update` 把基线补齐即可（补齐后它才进入保护范围）。
 *
 * 判据方向刻意不对称：只对「少了」红脸，不对「多了」红脸。
 *
 * ## 基线必须按平台分开（否则会误报，把真失败淹掉）
 *
 * 有一部分用例是**平台门控**的 —— 本仓库实测：
 *
 *   · `transport/bluetooth_peripheral.rs`（macOS 外设）     5 条用例
 *   · `transport/bluetooth_peripheral_windows.rs`（Windows）2 条用例
 *
 * 这两个文件是 `#[cfg(all(feature = "bluetooth", target_os = "…"))]`。于是
 * **macOS 上的基线拿到 Windows 用，那 5 条会被判成「静默跳过」** —— 纯误报。
 * `scripts/verify-guards.py` 的 `platforms` 字段就是为同一个坑加的，它的注释写着：
 *
 *   > 正确做法是**显式跳过并说清楚**，而不是留一堆假失败把真失败淹掉。
 *
 * 所以基线按平台分文件：`test-baseline.<macos|windows|linux>.txt`。
 * 拿到本平台没有基线时**不猜、不退化**，直接报错让你用 `--update` 生成。
 *
 * ## 「多了只 WARN」留下的那只眼，由跨平台完整性核对补上
 *
 * 判据方向不对称是有代价的：一条用例只要**没进本平台基线**，它在本平台消失就不会红。
 * 于是 mac 侧每次 `--update` 自己跟上、win 侧越拉越远，Windows 基线烂到只剩并集的一部分，
 * 而那部分之外的用例从此"在 Windows 上被门控掉也没人知道"（mac 那条腿照跑照绿）。
 * 所以还有一条 **不依赖 cargo** 的判据：任一平台基线都不许比"各平台基线的并集"少一条
 * 说不出理由的用例 —— 理由只能是**源码里现算出来的平台门控**
 * （模块声明与测试函数头上两类），解析不出平台约束的 cfg 一律要求"每个平台都得有"。
 * 本平台基线仍只认 `--update`（观测优先）；跨平台用 `--sync-baselines` 按同一套门控推。
 *
 * ## 2026-12-03：这条判据自己空转过（已修）
 *
 * 上面那条"跨平台完整性核对"曾经**自己判自己绿**，而它本该抓的那条洞真实存在。
 * 三处独立缺陷叠加：
 *
 *   1. **模块门控按名字匹配**。旧实现是"用例路径里有没有这一段模块名"，于是
 *      `macos_window.rs` 那句 `#[cfg(all(test, target_os = "macos"))] mod tests`
 *      （模块名就叫 `tests`）把全仓**任何**含 `::tests::` 的用例都豁免了
 *      ⇒ Windows 缺的 1236 条全被判成"有平台理由"。现已改成**路径前缀精确匹配**，
 *      并还原 `include!` 的文本粘贴语义（`db/favorites_tests.rs` 的顶层项落在 `db`，
 *      真名是 `db::tests::…` 而不是 `db::favorites_tests::tests::…`）。
 *   2. **cfg 语义只认 `target_os`**。`any()` / `all()` / `not()` 都没按 Rust 语义求值，
 *      嵌套括号还会被 `[^)]*` 提前截断 ⇒ `#[cfg(any(target_os = "android", test))]`
 *      （"Android **或**测试构建"）被当成纯 Android 门控，9 条在 Windows 上真实运行的
 *      `android_update_core::tests::*` 被误判；`#[cfg(all(desktop, any(…)))]` 这类
 *      `desktop`/`mobile` 伪平台（本仓 176 处）也没被识别。
 *      现已改为**递归下降解析成布尔树再求值**（见 `parseCfg` / `evalCfg`），
 *      并对括号做配平。
 *   3. **求值时原地修改共享的 Set**。`all` 的交集用 `acc.delete(o)` 就地改，
 *      会改到叶子自己的集合 ⇒ `any(target_os="macos", test)` 被算成 "macos"
 *      而非"全体平台"。现已改成纯函数式（每次运算产出新 Set）。
 *
 * 现场数据（2026-12-03，Windows）：修复前 `cargo test --features bluetooth --lib`
 * 实跑 1881 条全绿，而 `test-baseline.windows.txt` 只登记 648 条 —— 也就是说
 * **那 1236 条即使在 Windows 上被门控掉，也不会有任何东西报红**。
 * 同日 `docs/protocol-invariants.md` 的 105 处 Rust 钩子因此"解析失败"，
 * `npm run verify` 在第 3 步就 fail-fast、后面 23 步从未跑过。
 *
 * 修完后的实测口径（2026-12-03，Windows）：
 *   · 仓库里 50 条不同的 cfg 表达式 ⇒ 解析结果与 Rust 语义**逐条一致**（0 不一致）
 *   · 与编译器的实际产物交叉核对：9 条 Windows 专属 + 43 条 macOS 专属，
 *     每条都有**各自真实所在**的门控背书（0 条靠撞名蒙对）
 *   · `--update` 与 `--sync-baselines` **双向幂等**：1884 ↔ 1918，零丢失、零多余
 *
 * ## 用法
 *
 *     node scripts/check-test-manifest.mjs                  # 全部检查
 *     node scripts/check-test-manifest.mjs --only frontend  # 只查前端（秒级，无需编译）
 *     node scripts/check-test-manifest.mjs --only rust      # 只查 Rust（需编译）
 *     node scripts/check-test-manifest.mjs --update          # 用当前实际名单重写**本平台**基线
 *     node scripts/check-test-manifest.mjs --sync-baselines  # 按源码门控推出**其它平台**的基线
 *
 * 退出码：0 = 通过；1 = 有测试静默消失了。
 */

import { execFileSync } from "node:child_process";
import { existsSync, globSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import assert from "node:assert/strict";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";
import { windowsTestLinkEnv } from "./lib/windows-test-env.mjs";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const TAURI = path.join(ROOT, "src-tauri");

/** Node 的平台名 → Rust 的 `target_os`（基线文件名用它）。 */
const RUST_OS = { darwin: "macos", win32: "windows", linux: "linux" }[process.platform];
if (!RUST_OS) {
  console.error(`✗ 未知平台 ${process.platform}：本脚本只认 darwin / win32 / linux。`);
  console.error("  新平台请先确认基线该怎么分（见文件头「基线必须按平台分开」）。");
  process.exit(1);
}
const BASELINE = path.join(TAURI, `test-baseline.${RUST_OS}.txt`);

/** Rust 侧固定用这一组参数 —— 与 CI / verify 入口必须一致。 */
const RUST_ARGS = ["test", "--features", "bluetooth", "--lib", "--", "--list"];

const argv = process.argv.slice(2);
const only = (() => {
  const i = argv.indexOf("--only");
  return i >= 0 ? argv[i + 1] : null;
})();
const update = argv.includes("--update");
const syncBaselines = argv.includes("--sync-baselines");
const selfTest = argv.includes("--self-test");

if (only && only !== "frontend" && only !== "rust") {
  console.error(`✗ --only 只接受 frontend / rust，收到「${only}」`);
  process.exit(1);
}

const runFrontend = !only || only === "frontend";
const runRust = !only || only === "rust";

/** 路径统一成 posix 形式：本仓库的清单与基线一律用正斜杠（CI 在 macOS/Linux 上跑）。 */
const posix = (p) => p.split(path.sep).join("/");

/** 递归收集 `src` 下所有 `.test.ts`。 */
function collectFrontendTests(dir, acc = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) collectFrontendTests(p, acc);
    // ⚠️ 必须转成正斜杠再比：`package.json` 里登记的是 `src/utils/x.test.ts` 这种 posix 路径，
    // 而 Windows 上 `path.relative()` 给出的是 `src\utils\x.test.ts` ⇒ 直接比对会把**每一个**
    // 文件都判成"未登记"（现象：本机 `npm run verify` 第一步就红，而 CI 的 macOS 腿是绿的，
    // 因为那里的分隔符恰好一致）。2026-09-17 修。
    else if (e.name.endsWith(".test.ts")) acc.push(posix(path.relative(ROOT, p)));
  }
  return acc;
}

/**
 * 前端：`package.json` 的 test 脚本里的 glob 模式 ⋈ 磁盘上真实存在的测试文件。
 *
 * 2026-10-21 从「登记制」翻成「覆盖制」：`npm test` 以前是**手工枚举**的一长串路径，
 * 新增 .test.ts 忘了加进去就不会被执行、而 npm test 依然全绿（退出码 0 的空转）。
 * Node 22 起 `node --test` 原生支持 glob 参数 ⇒ 枚举这整类故障从机制上消失。
 * 剩下的反向风险是「glob 被改窄」：某人把 `src` 全深度收成 `src/utils`，
 * 磁盘上的文件就静静不跑了。所以判据反过来 —— **磁盘上每个 .test.ts 都必须被
 * scripts.test 里的某个 glob 覆盖**。
 *
 * 只报「磁盘有、没被覆盖」（会被静默跳过）。反向（glob 写了但匹配不到文件）
 * `node --test` 自己会报错，不必在这里重复拦。
 */
function checkFrontend() {
  const pkg = JSON.parse(readFileSync(path.join(ROOT, "package.json"), "utf8"));
  // 只取 glob 形状的 token，并剥掉 shell 引号 —— package.json 里写成
  // `"src/**/*.test.ts"`（带引号，防止 sh 自己展开后与 node 的 glob 语义分叉）。
  const patterns = pkg.scripts.test
    .split(/\s+/)
    .map((t) => t.replace(/^["']|["']$/g, ""))
    .filter((t) => t.includes("*"));
  // ⚠️ 必须转成正斜杠再比：Windows 上 `fs.globSync` 给反斜杠、而 glob 模式里是
  // 正斜杠 ⇒ 直接比对会把**每一个**文件都判成"未覆盖"（2026-09-17 同一个坑，
  // 见 collectFrontendTests 里的注释）。
  const covered = new Set();
  for (const p of patterns) {
    for (const m of globSync(p, { cwd: ROOT })) covered.add(posix(String(m)));
  }
  const onDisk = [
    ...collectFrontendTests(path.join(ROOT, "src")),
    ...collectFrontendTests(path.join(ROOT, "scripts")),
  ];
  const skipped = onDisk.filter((f) => !covered.has(f));

  if (skipped.length === 0) {
    console.log(`✓ 前端测试清单：磁盘 ${onDisk.length} 个文件全部被 glob 覆盖（不会静默跳过）`);
    return true;
  }
  console.error(`✗ 前端有 ${skipped.length} 个测试文件在磁盘上，但没被 package.json 的 test 脚本覆盖；`);
  console.error("  它们不会被执行，而 `npm test` 依然全绿：");
  for (const f of skipped) console.error(`    · ${f}`);
  console.error("  修法：把 scripts.test 里的 glob 模式放宽到覆盖它们（例如 src/**/*.test.ts）。");
  return false;
}

/** 解析 `cargo test -- --list` 的输出：`<用例名>: test`。 */
function rustTestNames() {
  // Windows 上裸跑必须自带测试壳的清单环境，否则 `cargo test` 编出来的
  // libtest 壳在加载期就 `0xc0000139`（与 verify.mjs 用同一份构造逻辑）。
  const env = windowsTestLinkEnv({ root: ROOT });
  const out = execFileSync("cargo", RUST_ARGS, {
    cwd: TAURI,
    encoding: "utf8",
    stdio: ["ignore", "pipe", "pipe"],
    maxBuffer: 64 * 1024 * 1024,
    ...(env ? { env: { ...process.env, ...env } } : {}),
  });
  return out
    .split("\n")
    .map((l) => l.match(/^(.+): test$/)?.[1])
    .filter(Boolean)
    .sort();
}

/**
 * Rust：基线名单 ⋈ 实际 `--list`。
 *
 * 缺名必须红 —— 那意味着某个 feature 没开、某个 `mod` 没挂进 `mod.rs`、
 * 或某个 `#[cfg]` 没满足，被测代码连同测试一起消失了。
 */
/** 递归列出目录下所有 .rs 文件（跳过 target）。 */
function rustFiles(dir, acc = []) {
  for (const e of readdirSync(dir, { withFileTypes: true })) {
    if (e.name === "target" || e.name === ".git") continue;
    const full = path.join(dir, e.name);
    if (e.isDirectory()) rustFiles(full, acc);
    else if (e.name.endsWith(".rs")) acc.push(full);
  }
  return acc;
}

let _fnNamesCache = null;
/** 全仓 Rust 源码里出现过的 `fn <名字>`（含 `pub fn` / `async fn` / `unsafe fn`）。 */
function declaredFnNames() {  if (_fnNamesCache) return _fnNamesCache;
  const set = new Set();
  for (const f of rustFiles(path.join(TAURI, "src"))) {
    const src = readFileSync(f, "utf8");
    // 标识符类放宽到「非空白、非括号、非逗号」：Rust 允许中文函数名
    // （本仓就有 `gossip_group不受好友检查影响`），用 `\w` 会把它误报成陈旧条目。
    for (const m of src.matchAll(/\bfn\s+([^\s(<,;]+)/g)) set.add(m[1]);
  }
  _fnNamesCache = set;
  return set;
}

/**
 * 平台门控扫描 —— 回答「这条用例在某个平台上**会不会**编译」。
 *
 * 只认两处的 cfg：① 模块声明（`mod X` / `include!("x.rs")`）② 测试函数头上。
 * 判据方向刻意保守：**解析不出平台约束的 cfg 一律当作"每个平台都要有"**，
 * 于是猜错的后果是"多要求一条"（响亮地红）而不是"少要求一条"（静默的洞）。
 */
const ALL_OS = ["macos", "windows", "linux", "android"];

/**
 * 项目自定义 cfg（`src-tauri/build.rs` 里声明）：
 *   · `desktop` = 非 Android（macOS / Windows / Linux）
 *   · `mobile`  = Android
 * 这两个在仓库里用了 176 次（`cfg(desktop)` 147 次），不认它们 ⇒ 大量平台归属判错。
 */
const DESKTOP_OS = ["macos", "windows", "linux"];
const MOBILE_OS = ["android"];

/**
 * 从 expr 里取出**第一个平衡括号对**的内容。
 *
 * ⚠️ 为什么不能用 `/any\s*\(([^)]*)\)/` 这类正则：`[^)]*` 遇到**嵌套**括号就提前截断。
 * 仓库里有真实用例 `#[cfg(all(desktop, any(target_os = "macos", windows, target_os = "linux")))]`
 * —— 正则会把 `desktop` 和 `any(target_os = "macos"` 当成分支，把 `windows` 落到错误的分支，
 * 于是这条门控被算成"只允许 macos"（2026-12-03 实测：这条误判让 3 条 Windows 专属用例
 * 在 `--sync-baselines` 时被误删）。所以这里必须自己做括号配平。
 */
function balancedInner(expr) {
  const open = expr.indexOf("(");
  if (open < 0) return null;
  let depth = 0;
  for (let i = open; i < expr.length; i++) {
    if (expr[i] === "(") depth++;
    else if (expr[i] === ")") {
      depth--;
      if (depth === 0) return expr.slice(open + 1, i);
    }
  }
  return null;
}

/** 按**顶层**逗号切分（嵌套括号里的逗号不算分隔符）。 */
function splitTopLevel(inner) {
  const parts = [];
  let depth = 0;
  let cur = "";
  for (const ch of inner) {
    if (ch === "(") depth++;
    if (ch === ")") depth--;
    if (ch === "," && depth === 0) {
      parts.push(cur.trim());
      cur = "";
      continue;
    }
    cur += ch;
  }
  if (cur.trim()) parts.push(cur.trim());
  return parts;
}

/**
 * cfg 表达式 → 允许的平台集合。
 *
 * ## 语义按 Rust 的 `cfg` 求值
 *
 *   · `any(A, B)` = A ∪ B（并集）
 *   · `all(A, B)` = A ∩ B（交集）
 *   · `not(A)`    = 补集
 *   · `target_os = "x"` → 该平台；裸 `windows` / `unix` / `desktop` / `mobile` 同理
 *   · **与平台无关的条件**（`feature = "…"`、`debug_assertions`、`target_arch = "…"`）
 *     不约束平台（叶子求值为"全体平台"）。
 *   · 裸 `test` 表示"编译期测试构建" ⇒ 该叶子也是"全体平台"
 *     （`#[cfg(any(target_os = "android", test))]` 的意思是"Android **或**测试构建"，
 *     不是"Android 专属"；旧实现把它当成纯 Android 门控 ⇒ 9 条在 Windows 上
 *     真实运行的 `android_update_core::tests::*` 被误判为 android 专属）。
 *
 * ## 为什么必须"先解析成树、再求值"
 *
 * 文本扫描的老毛病（2026-12-03 自审实测：50 条真实 cfg 里有 17 条算错）：
 *   · `#[cfg(any(target_os = "macos", target_os = "windows", target_os = "android"))]`
 *     只能取到第一个 `target_os` ⇒ 这条门控被算成"只允许 macos"
 *     ⇒ Windows 专属用例被误判成 macOS 专属。
 *   · `#[cfg(all(not(target_os = "macos"), not(target_os = "android")))]`
 *     里的 not 在 all 内部，手工切片极易丢掉另一半。
 *
 * 所以这里用**递归下降**把表达式解析成一棵布尔树，再统一求值：
 *   叶子 → 平台集合（与平台无关 ⇒ 全体平台）
 *   any  → 子树并集；all → 子树交集；not → 子树补集
 *
 * ## 求值必须纯函数式
 *
 * `evalCfg` 里任何一步都产出**新 Set**，绝不就地 `acc.delete/add` ——
 * 原地修改会改到叶子自己的集合（共享引用污染），实测会把
 * `any(target_os="macos", test)` 算成 "macos" 而不是"全体平台"。
 */
function platformsAllowed(expr) {
  const tree = parseCfg(expr);
  return evalCfg(tree);
}

/**
 * 递归下降解析 cfg 表达式 → 布尔树。
 * 节点形状：`{ op: "leaf"|"any"|"all"|"not", ... }`。
 */
function parseCfg(expr, depth = 0) {
  if (depth > 12) return { op: "leaf", platforms: new Set(ALL_OS) };
  const e = expr.trim();

  // 找**最外层**的布尔算子（not / any / all）：从左往右扫，跳过标识符内部。
  let op = null;
  let kwStart = -1;
  let parenIdx = -1;
  for (let i = 0; i < e.length; i++) {
    const ch = e[i];
    if (ch === "(" || ch === ")" || ch === ",") continue;
    // 算子前面不能是标识符字符（避免把 `notebook` 里的 `not` 当算子）。
    if (i > 0 && /[A-Za-z0-9_]/.test(e[i - 1])) continue;
    const m = /^(not|any|all)\s*\(/.exec(e.slice(i));
    if (m) {
      op = m[1];
      kwStart = i;
      parenIdx = i + m[1].length + e.slice(i + m[1].length).match(/^\s*/)[0].length;
      break;
    }
  }

  if (!op) return { op: "leaf", platforms: leafPlatforms(e) };

  const inner = balancedInner(e.slice(parenIdx));
  if (inner === null) return { op: "leaf", platforms: new Set(ALL_OS) };

  if (op === "not") {
    // `not(X)` 之外，同层可能还有别的条件（`all(not(a), not(b))` 里第二个 not 是兄弟节点）。
    // 这里把 not 的**内容**作为一个子树；它的兄弟条件由上层 splitTopLevel 负责。
    return { op: "not", child: parseCfg(inner, depth + 1) };
  }

  const branches = splitTopLevel(inner).map((b) => parseCfg(b, depth + 1));
  return { op, branches };
}

/** 叶子：单个条件（可能含多个 target_os / 裸平台词）。 */
function leafPlatforms(expr) {
  const positive = new Set();
  for (const m of expr.matchAll(/target_os\s*=\s*"(\w+)"/g)) positive.add(m[1]);
  // 裸平台词：`windows` / `unix` / `desktop` / `mobile`。
  // 判别前先把 `target_os = "…"` 整段抹掉，否则 `"windows"` 这个**值**会被当成裸词。
  const stripped = expr
    .replace(/target_os\s*=\s*"\w+"/g, " ")
    .replace(/feature\s*=\s*"\w+"/g, " ")
    .replace(/target_arch\s*=\s*"\w+"/g, " ");
  const bare = (tok) => new RegExp(`(^|[^a-z_])${tok}([^a-z_]|$)`).test(stripped);
  if (bare("unix")) ["macos", "linux", "android"].forEach((o) => positive.add(o));
  if (bare("windows")) positive.add("windows");
  if (bare("desktop")) DESKTOP_OS.forEach((o) => positive.add(o));
  if (bare("mobile")) MOBILE_OS.forEach((o) => positive.add(o));
  // 与平台无关（feature / debug_assertions / target_arch / 裸 test）⇒ 不约束平台。
  if (positive.size === 0) return new Set(ALL_OS);
  return new Set(ALL_OS.filter((o) => positive.has(o)));
}

/**
 * 布尔树 → 平台集合。
 *
 * ⚠️ 刻意写成**纯函数式**（每次运算都产出新 Set，绝不就地 `acc.delete/add`）。
 * 早先的 `acc` 原地修改版本有共享引用污染：`all` 的交集会改到叶子自己的集合，
 * 而 `any` 的并集在分支共享引用时会静默丢元素
 * （2026-12-03 自审实测：`any(target_os="macos", test)` 被算成 "macos"，
 * 应为"全体平台"—— `test` 分支表示"测试构建"，在所有平台都成立）。
 */
function evalCfg(node) {
  if (node.op === "leaf") return new Set(node.platforms);
  if (node.op === "not") {
    const sub = evalCfg(node.child);
    return new Set(ALL_OS.filter((o) => !sub.has(o)));
  }
  const sets = node.branches.map((br) => evalCfg(br));
  if (node.op === "all") {
    // 交集：逐个收窄，任何一步为空则后面也空。
    return sets.reduce((acc, s) => new Set([...acc].filter((o) => s.has(o))), new Set(ALL_OS));
  }
  // 并集
  return sets.reduce((acc, s) => new Set([...acc, ...s]), new Set());
}

let _gateCache = null;
let _modulePathCache = null;

/**
 * 每个源文件里**顶层项**所属的模块路径（数组形式，如 `["db"]`）。
 *
 * ## 为什么必须算这个
 *
 * 模块门控要回答的是"这条用例在不在**那个**门控模块里"，所以必须知道用例的真实模块路径。
 * 本仓的 `include!` 是**文本粘贴**（不是 `mod`），于是：
 *
 *   · `db.rs` 里 `include!("db/favorites_tests.rs")` ⇒ 那个文件里的顶层项落在 **`db`** 作用域，
 *     不是 `db::favorites_tests`。真名是 `db::tests::…`（favorites_tests.rs 内部自己声明了
 *     `mod tests`）。
 *   · `network/transport/tests.rs` 里 `include!("gossip_tests.rs")` ⇒ 落在 `network::transport::tests`。
 *
 * ## 规则
 *   · `mod X;`      → `X.rs` / `X/mod.rs` 是独立模块，路径 = 父路径 + X
 *   · `mod X { … }` → 内联模块，路径 = 父路径 + X
 *   · `include!("x.rs")` → 文本粘贴，x.rs 的顶层项落在**当前**路径
 */
function modulePaths() {
  if (_modulePathCache) return _modulePathCache;
  const result = new Map();
  const visited = new Set();

  function walk(file, modPath) {
    if (visited.has(file)) return;
    visited.add(file);
    result.set(file, modPath);
    const lines = readFileSync(file, "utf8").split("\n");
    // 内联 `mod X { … }` 的栈：块内的一切（含 include!）都多一层 X。
    const stack = [];
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      const cur = [...modPath, ...stack];

      const inc = line.match(/^\s*include!\(\s*"([^"]+)\.rs"/);
      if (inc) {
        walk(path.resolve(path.dirname(file), `${inc[1]}.rs`), cur);
        continue;
      }

      const decl = line.match(/^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;/);
      if (decl) {
        const name = decl[1];
        // `#[path = "…"]` 覆盖默认路径。
        let target = null;
        for (let j = i - 1; j >= 0 && j >= i - 4; j--) {
          const pm = lines[j].match(/#\[path\s*=\s*"([^"]+)"\]/);
          if (pm) {
            target = path.resolve(path.dirname(file), pm[1]);
            break;
          }
        }
        if (!target) {
          const siblings = readdirSync(path.dirname(file));
          if (siblings.includes(`${name}.rs`)) target = path.join(path.dirname(file), `${name}.rs`);
          else if (siblings.includes(name)) target = path.join(path.dirname(file), name, "mod.rs");
        }
        if (target && target.endsWith(".rs")) walk(target, [...cur, name]);
        continue;
      }

      const inline = line.match(/^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*\{/);
      if (inline) {
        stack.push(inline[1]);
        continue;
      }
      // 内联 mod 块结束。
      if (stack.length) {
        const opens = (line.match(/\{/g) || []).length;
        const closes = (line.match(/\}/g) || []).length;
        if (closes > opens) stack.pop();
      }
    }
  }

  walk(path.join(TAURI, "src", "lib.rs"), []);
  _modulePathCache = result;
  return result;
}

/**
 * 每行**所在**的内联 mod 路径（不含该行自己声明的那个 mod）。
 *
 * ## 为什么需要它
 *
 * 门控可能挂在**嵌套**的内联模块上，例如
 * `#[cfg(test)] mod tests { … #[cfg(target_os = "macos")] mod macos_readings { … } }`。
 * 旧实现只在 `#[cfg(...)]` 那一行推进内联 mod 栈，而 `mod tests {` 这一行自身不带 cfg
 * ⇒ 它永远进不了栈 ⇒ 嵌套门控 `macos_readings` 的 prefix 少了外层 `tests`，
 * `gateExcluding` 按路径前缀精确匹配时就认不出来。后果是 `--sync-baselines` 会把
 * macOS 专属用例写进 Windows 基线（2026-12-06 实锤），随后 Windows 上「基线有、实际没跑」必红。
 *
 * ## 为什么按缩进而不是数花括号
 *
 * `cargo fmt --check` 是 CI 硬门禁，内联 mod 的声明与其父块缩进严格对齐；
 * 遇到缩进不大于栈顶的行即视作离开该块。数花括号会被字符串/注释里的 `{`、`}` 带偏
 * （本仓大量 `format!` / JSON 字面量），缩进不受其影响。
 */
function enclosingInlineMods(lines) {
  const stack = []; // { name, indent }
  const out = new Array(lines.length);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (line.trim() === "") {
      out[i] = stack.map((s) => s.name);
      continue;
    }
    const indent = line.match(/^[ \t]*/)[0].replace(/\t/g, "    ").length;
    while (stack.length && indent <= stack[stack.length - 1].indent) stack.pop();
    out[i] = stack.map((s) => s.name);
    const inline = line.match(/^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*\{/);
    if (inline) stack.push({ name: inline[1], indent });
  }
  return out;
}

/**
 * 从一段源码行现算门控（[`platformGates`] 的单文件纯函数版）。
 *
 * 抽成纯函数是为了让 `--self-test` 能喂**人造源码行**：夹具若落盘到 `src-tauri/**`，
 * 就会成为真实测试清单的一部分，反而污染基线；而门控解析逻辑本身与文件在不在磁盘无关。
 */
function gatesFromLines(relPath, lines, basePath = []) {
  const gates = [];
  // 每行所在的内联 mod 路径（含嵌套）。旧实现只在本行带 cfg 时才推进栈，
  // 于是 `mod tests {` 这类自身不带 cfg 的外层永远缺位（见 enclosingInlineMods 注释）。
  const enclosing = enclosingInlineMods(lines);
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (!/^\s*#\[cfg\(/.test(line)) continue;
    const allowed = platformsAllowed(line);
    if (!allowed) continue;
    const cur = [...basePath, ...enclosing[i]];
    // cfg 与声明之间还夹着别的属性（`#[test]` / `#[tokio::test]` / doc 注释）——
    // 不先把它们剥掉，`^\s*fn` 永远匹配不上，于是"函数级门控"这条腿是空的（我自己踩过）。
    const next = [lines[i + 1], lines[i + 2], lines[i + 3]]
      .filter(Boolean)
      .join("\n")
      .replace(/^\s*(?:#\[[^\n]*\]\s*|\/\/[/!]?[^\n]*\n)+/, "");
    const mod = next.match(/^\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)/);
    const inc = next.match(/^\s*include!\(\s*"([^"]+)\.rs"/);
    const fn = next.match(/^\s*(?:async\s+|unsafe\s+|pub(?:\([^)]*\))?\s+)*fn\s+([^\s(<,;]+)/);
    if (mod) gates.push({ kind: "module", prefix: [...cur, mod[1]], allowed, evidence: `${relPath}:${i + 1}` });
    else if (inc) gates.push({ kind: "module", prefix: [...cur], allowed, evidence: `${relPath}:${i + 1}` });
    else if (fn) gates.push({ kind: "fn", key: fn[1], prefix: cur, allowed, evidence: `${relPath}:${i + 1}` });
  }
  return gates;
}

/**
 * 从源码现算的门控表：
 *   · `kind: "module"` → `prefix` = 该门控模块的**完整模块路径**（数组）
 *   · `kind: "fn"`     → `key` = 函数名，`prefix` = 该函数所属模块的路径
 *
 * 刻意不维护手写名单 —— 名单会漏、门控会改；判据必须自己去源码里找那几处。
 */
function platformGates() {
  if (_gateCache) return _gateCache;
  const gates = [];
  const modulePath = modulePaths();
  for (const f of rustFiles(path.join(TAURI, "src"))) {
    const lines = readFileSync(f, "utf8").split("\n");
    const basePath = modulePath.get(f) ?? [];
    gates.push(...gatesFromLines(posix(path.relative(TAURI, f)), lines, basePath));
  }
  _gateCache = gates;
  return gates;
}

/**
 * 这条用例名在 os 上是否被门控挡在外面（附带挡它的那条证据）。
 *
 * ## 为什么必须按**路径前缀**匹配，不能按"路径里有没有这个模块名"
 *
 * 旧实现是 `segs.slice(0, -1).includes(g.key)` —— 只要用例路径**任意一段**等于模块名就算命中。
 * 而 `src-tauri/src/macos_window.rs` 有一句 `#[cfg(all(test, target_os = "macos"))] mod tests`，
 * 它的模块名就是 `tests` ⇒ 全仓**任何**路径含 `::tests::` 的用例都被这条 macOS 门控"豁免"。
 * 后果：跨平台完整性核对把 Windows 缺的 1236 条全判成"有平台理由"，判据 100% 空转；
 * Windows 基线于是从 1839 条烂到 648 条，而那 648 条之外用例在 Windows 上被门控掉也无人知晓
 * （2026-12-03 实测：`cargo test --features bluetooth --lib` 在 Windows 上跑 1881 条全绿，
 * 但基线只登记 648 条）。
 *
 * 现在改成：**测试名的前 N 段必须恰好等于该门控模块的完整路径**。
 */
function gateExcluding(name, os, gates = platformGates()) {
  const segs = name.split("::");
  const fn = segs[segs.length - 1];
  for (const g of gates) {
    if (g.allowed.has(os)) continue;
    if (g.kind === "fn") {
      if (g.key === fn) return g;
    } else {
      const n = g.prefix.length;
      if (n === 0) continue;
      if (segs.slice(0, n).join("::") === g.prefix.join("::")) return g;
    }
  }
  return null;
}

/**
 * 门控扫描的**自证夹具** —— 证明嵌套内联 mod 的归属解析不是空转。
 *
 * ## 守的是什么回归
 *
 * `platformGates` 曾经只在带 `#[cfg]` 的行推进内联 mod 栈；`mod tests {` 自身不带 cfg、
 * 永不入栈 ⇒ `#[cfg(target_os = "macos")] mod platform_probe` 被登记成 `platform_probe`
 * （真名多一层 `tests::`）。`gateExcluding` 按**完整路径前缀**精确匹配 ⇒ 认不出这条门控
 * ⇒ `--sync-baselines` 会把 macOS 专有用例写进 Windows 基线，随后 Windows 上
 * 「基线有、实际没跑」必红（2026-12-06 实锤）。
 *
 * ## 为什么两个方向都要断言
 *
 * 只断言"macOS 用例有门控背书"的话，一个把**所有**用例都判成有门控的坏夹具也能通过。
 * 所以同一段人造源码里再放一条**无门控**的嵌套用例，要求它仍然"没有平台理由"。
 *
 * 夹具用**行数组**喂给纯函数，不落盘 —— 落到 `src-tauri/**` 会变成真实测试清单的一部分。
 */
function runSelfTest() {
  const lines = [
    "#[cfg(test)]",
    "mod tests {",
    '    #[cfg(target_os = "macos")]',
    "    mod platform_probe {",
    "        #[test]",
    "        fn mac_only() {}",
    "    }",
    "",
    "    #[test]",
    "    fn ungated_probe() {}",
    "}",
  ];
  const gates = gatesFromLines("fixture/nested.rs", lines);

  const macGate = gates.find(
    (g) => g.kind === "module" && g.prefix.join("::") === "tests::platform_probe",
  );
  assert.ok(macGate, "嵌套内联 mod 的门控路径必须带上外层 tests");
  assert.deepEqual(
    [...macGate.allowed].sort(),
    ["macos"],
    "platform_probe 的平台门控应只允许 macos",
  );
  assert.equal(
    gates.some((g) => g.kind === "module" && g.prefix.join("::") === "platform_probe"),
    false,
    "不能把嵌套模块登记成顶层 platform_probe",
  );

  // 与 checkBaselinesAreComplete 同一个谓词：并集里有、Windows 基线没有、且没有门控背书。
  // Windows 基线**两条都不登记**，这样两个方向才互不掩盖：
  //   · mac_only 被门控排除 ⇒ 不能进 unjustified（正向：门控真的被认出来了）；
  //   · ungated_probe 没有门控 ⇒ 必须进 unjustified（反向：没有把无门控用例也放行）。
  const union = ["tests::platform_probe::mac_only", "tests::ungated_probe"];
  const windowsBaseline = [];
  const unjustified = union.filter(
    (n) => !windowsBaseline.includes(n) && !gateExcluding(n, "windows", gates),
  );
  assert.deepEqual(
    unjustified,
    ["tests::ungated_probe"],
    "macOS 专属嵌套用例必须有门控背书；无门控的嵌套用例不能被误判成有平台理由",
  );

  // 门控只对 macOS 生效：在 macOS 上那条用例不该被排除。
  assert.equal(gateExcluding("tests::platform_probe::mac_only", "macos", gates), null);

  console.log(
    "✓ self-test：嵌套门控归属 / Windows 门控背书 / 无门控反例 3 条正反控全部通过",
  );
}

/**
 * 跨平台**完整性**核对：任何一份平台基线都不许比"其它平台基线的并集"少一条
 * 说不出理由的用例。
 *
 * 为什么必须有这条：`added`（本平台实际多跑）只能 WARN —— 新测试跑得好好的不该红。
 * 于是历史上 Windows 基线烂成了 mac 的 487/690：那 200 多条"实际会跑但没登记"的名字
 * 在 Windows 上永远只出 WARN，**有人把它们在 Windows 侧门控掉了也不会红**
 * （mac 那条腿照跑照绿）。缺名红脸只能管住"已登记的那部分"，
 * 没登记的这部分需要一个与平台无关的判据 —— 就是这条。
 *
 * 它不需要 cargo，所以在任何平台上都能查出另一条腿上的洞。
 */
function checkBaselinesAreComplete() {
  const files = readdirSync(TAURI).filter((x) => /^test-baseline\..+\.txt$/.test(x));
  if (files.length < 2) {
    console.log(`✓ 跨平台基线完整性：只有 ${files.length} 份基线，无可对比（新平台接进来即生效）`);
    return true;
  }
  const read = (f) =>
    readFileSync(path.join(TAURI, f), "utf8").split("\n").map((s) => s.trim()).filter(Boolean);
  const byOs = new Map(files.map((f) => [f.match(/^test-baseline\.(.+)\.txt$/)[1], read(f)]));
  const union = [...new Set([...byOs.values()].flat())];
  let ok = true;
  for (const [os, names] of byOs) {
    const have = new Set(names);
    const unjustified = union.filter((n) => !have.has(n) && !gateExcluding(n, os));
    if (unjustified.length === 0) continue;
    ok = false;
    console.error(`✗ 基线 ${path.join("src-tauri", `test-baseline.${os}.txt`)} 比并集少 ${unjustified.length} 条，且说不出平台理由：`);
    for (const n of unjustified.slice(0, 40)) console.error(`    · ${n}`);
    if (unjustified.length > 40) console.error(`    …（另 ${unjustified.length - 40} 条）`);
    console.error(`  这些用例在别的平台基线里存在、却没有一条 target_os 门控能解释它们为何不在 ${os} 上。`);
    console.error(`  成因：只 --update 了本平台基线，另一条腿留下空洞 ⇒ 它在本平台"多跑只 WARN"，`);
    console.error(`        将来真被门控掉时不会有任何人看见。`);
    console.error(`  修法：本平台跑 --update；跨平台跑 \`node scripts/check-test-manifest.mjs --sync-baselines\`。`);
  }
  if (ok) {
    const exempt = [...byOs.entries()].map(([os, names]) => {
      const have = new Set(names);
      return `${os}:${names.length}+${union.filter((n) => !have.has(n)).length}`;
    });
    console.log(`✓ 跨平台基线完整性：差额全部有源码门控背书（${exempt.join("，")}）`);
  }
  return ok;
}

/**
 * 用本平台实际名单 + 源码门控，把**其它平台**的基线推出来。
 * 本平台自己仍然只认 `--update`（观测优先于推断）。
 */
function syncOtherBaselines(actual) {
  const files = readdirSync(TAURI).filter((x) => /^test-baseline\..+\.txt$/.test(x));
  // 池子 = 本平台实际名单 ∪ 所有已有基线。只用实际名单会把"只在别的平台上才有的用例"
  // 顺手删掉（它们在本平台从来没被列出来过），那条腿反而更空。
  const pool = [
    ...new Set([
      ...actual,
      ...files
        .flatMap((f) => readFileSync(path.join(TAURI, f), "utf8").split("\n"))
        .map((s) => s.trim())
        .filter(Boolean),
    ]),
  ];
  for (const f of files) {
    const os = f.match(/^test-baseline\.(.+)\.txt$/)[1];
    if (os === RUST_OS) continue;
    const keep = pool.filter((n) => !gateExcluding(n, os)).sort();
    const dropped = pool.filter((n) => gateExcluding(n, os));
    writeFileSync(path.join(TAURI, f), keep.join("\n") + "\n");
    console.log(
      `✓ 已按源码门控推出 ${path.join("src-tauri", f)}：${keep.length} 条（排除 ${dropped.length} 条，池子 ${pool.length} 条）`,
    );
    for (const n of dropped) {
      const g = gateExcluding(n, os);
      const where = g.kind === "fn" ? `fn ${g.key}` : `模块 ${g.prefix.join("::")}`;
      console.log(`    · 排除 ${n} —— ${where} 门控 [${[...g.allowed].join("|")}] 见 ${g.evidence}`);
    }
  }
}

/**
 * 每份平台基线里的每个名字，其函数名必须仍在源码里存在。
 *
 * 为什么这能与"平台差异"分开：平台门控的用例**函数还在**（只是本平台不编译）⇒ 不报；
 * 被删掉或改名的用例**函数已经没了** ⇒ 一定是基线烂了，删它没有争议。
 * 这条在任何平台上都会把所有平台的基线全查一遍，所以"只在 Windows 上才能发现的问题"
 * 第一次变得在 mac 上就能拦住。
 */
function checkNamesStillExist() {
  const declared = declaredFnNames();
  const stale = [];
  for (const f of readdirSync(TAURI).filter((x) => /^test-baseline\..+\.txt$/.test(x))) {
    for (const line of readFileSync(path.join(TAURI, f), "utf8").split("\n")) {
      const name = line.trim();
      if (!name) continue;
      const fn = name.split("::").pop();
      if (!declared.has(fn)) stale.push(`${f}: ${name}`);
    }
  }
  if (stale.length > 0) {
    console.error(`✗ 基线里有 ${stale.length} 个名字在源码中已不存在（陈旧条目，不是平台差异）：`);
    for (const n of stale) console.error(`    · ${n}`);
    console.error("  成因：删掉或改名的测试没同步所有平台的基线文件。");
    console.error("  修法：从对应文件里删掉这些行（本平台可直接 --update；跨平台要手工删）。");
    return false;
  }
  // 同一个函数名在不同平台基线里必须带**同一个模块路径**。
  // 现场（2026-09-25，我自己造的）：往 Windows 基线手工补两条用例时按记忆写成
  // `db::tests::…`，真路径是 `db::cascade_tests::…` —— 函数名存在所以上面那条查不出来，
  // 而 CI 上它变成"基线里有、本平台没跑"，又是那种"红得像代码坏了"的形状。
  const byPlatform = new Map();
  for (const f of readdirSync(TAURI).filter((x) => /^test-baseline\..+\.txt$/.test(x))) {
    for (const line of readFileSync(path.join(TAURI, f), "utf8").split("\n")) {
      const name = line.trim();
      if (!name) continue;
      const fn = name.split("::").pop();
      const pathPart = name.slice(0, name.length - fn.length);
      const seen = byPlatform.get(fn) || new Map();
      byPlatform.set(fn, seen);
      for (const prev of seen.keys()) {
        if (prev !== pathPart) {
          console.error(`✗ 用例 ${fn} 在不同平台基线里的模块路径不一致：${prev} vs ${pathPart}（${f}）`);
          console.error("  手工补基线时请按 `--update` 打出的**整条名字**复制，模块前缀不能凭记忆写。");
          return false;
        }
      }
      seen.set(pathPart, true);
    }
  }
  const files = readdirSync(TAURI).filter((x) => /^test-baseline\..+\.txt$/.test(x));
  console.log(`✓ 基线名字与模块路径跨平台一致（核对 ${files.length} 份基线）`);
  return true;
}


function checkRust() {
  let actual;
  try {
    actual = rustTestNames();
  } catch (e) {
    console.error("✗ 无法取得 Rust 测试名单（cargo 失败）：");
    console.error(`  ${e.stderr || e.message}`);
    return false;
  }

  if (syncBaselines) {
    syncOtherBaselines(actual.sort());
    // 写完立刻用同一条判据复核 —— 推出来的东西必须当场能被自己判一遍。
    return checkBaselinesAreComplete();
  }

  if (update) {
    writeFileSync(BASELINE, actual.join("\n") + "\n");
    console.log(
      `✓ 已更新 ${path.relative(ROOT, BASELINE)}（${actual.length} 条用例，平台 ${RUST_OS}）`,
    );
    return true;
  }

  if (!existsSync(BASELINE)) {
    // ⚠️ 这里**故意不自动创建**：若在缺失时静默生成基线，等于"没有基线也算通过"，
    // 正是本脚本要消灭的那类空转（新平台第一次跑会假绿）。
    //
    // 但新平台（如 Windows 首次接入 CI）没法在别的机器上生成自己的基线 ——
    // 于是这里把与**已有基线**的差集打出来：差集通常只有几条（平台互斥的 #[cfg]），
    // 小到能塞进一条 CI 注解，照着它就能手工构造出本平台的基线。
    console.error(`✗ 本平台（${RUST_OS}）没有基线文件：${path.relative(ROOT, BASELINE)}`);
    console.error("  基线必须按平台分开（macOS 外设 / Windows 外设是互斥的 #[cfg]）——");
    console.error("  拿别的平台的基线来比会把平台门控的用例误判成「静默跳过」。");
    console.error("");
    console.error(`  引导：本次实际名单共 ${actual.length} 条。与已有基线的差集如下 ——`);
    const others = readdirSync(TAURI)
      .filter((f) => /^test-baseline\..+\.txt$/.test(f))
      .map((f) => ({
        file: f,
        names: readFileSync(path.join(TAURI, f), "utf8")
          .split("\n")
          .map((s) => s.trim())
          .filter(Boolean),
      }));
    if (others.length === 0) {
      console.error("  （没有任何已有基线可参照，直接跑 --update 生成）");
    }
    const actualSet2 = new Set(actual);
    for (const o of others) {
      const oSet = new Set(o.names);
      const onlyHere = actual.filter((n) => !oSet.has(n));
      const onlyThere = o.names.filter((n) => !actualSet2.has(n));
      console.error("");
      console.error(`  vs ${o.file}（${o.names.length} 条）：`);
      console.error(`    + 只在本平台实际名单里（${onlyHere.length}）—— 本平台专属用例：`);
      for (const n of onlyHere) console.error(`        ${n}`);
      console.error(`    - 只在对方基线里（${onlyThere.length}）—— 对方平台专属用例：`);
      for (const n of onlyThere) console.error(`        ${n}`);
      console.error(`    ⇒ 本平台基线 = 对方基线 ${onlyThere.length ? `去掉上面 ${onlyThere.length} 条` : ""}` +
        `${onlyThere.length && onlyHere.length ? "、" : ""}${onlyHere.length ? `加上上面 ${onlyHere.length} 条` : ""}` +
        `${!onlyThere.length && !onlyHere.length ? "（两者完全相同）" : ""}`);
    }
    console.error("");
    console.error("  构造好之后跑 `node scripts/check-test-manifest.mjs --only rust` 复核。");
    return false;
  }

  const baseline = readFileSync(BASELINE, "utf8").split("\n").map((l) => l.trim()).filter(Boolean).sort();
  const actualSet = new Set(actual);
  const baselineSet = new Set(baseline);

  // 跨平台基线的"名字还在不在"核对 —— 这条与平台无关，所以在任何平台上都能查出
  // 另一条腿上的**陈旧条目**（Windows 基线没人手工同步，历史上就是这么烂掉的：
  // 删掉/改名一个测试，mac 侧 --update 自动跟上，win 侧留着一堆不存在的名字，
  // 于是那条腿只能靠"缺名=静默跳过"报一堆误判，把真正的漏跑淹掉）。
  const missing = baseline.filter((n) => !actualSet.has(n));
  const added = actual.filter((n) => !baselineSet.has(n));

  let ok = true;
  // 跨平台基线的"名字还在不在"核对 —— 这条与平台无关，所以在任何平台上都能查出
  // 另一条腿上的**陈旧条目**：删掉/改名一个测试时，mac 侧 `--update` 自动跟上，
  // 而 win 侧留着一堆不存在的名字，于是那条腿把"漏跑"与"基线烂了"混成同一种红，
  // 只能靠人猜（历史上正是来回跑了两轮 CI）。
  ok = checkNamesStillExist() && ok;

  if (missing.length > 0) {
    ok = false;
    console.error(`✗ 基线里的 ${missing.length} 条用例**没有跑**（静默跳过）：`);
    for (const n of missing) console.error(`    · ${n}`);
    console.error("  常见原因：漏了 `--features bluetooth`、模块没挂进 mod.rs、");
    console.error("           #[cfg] 条件不满足（例如平台门控）。");
  }

  if (added.length > 0) {
    console.warn(`⚠ 有 ${added.length} 条新用例不在基线里（它们**会跑**，只是尚未纳入保护）：`);
    for (const n of added) console.warn(`    · ${n}`);
    console.warn("  跑 `node scripts/check-test-manifest.mjs --update` 把它们纳入。");
  }

  // 「缺名」与「多名」同时出现，最常见的成因是**换了平台**（平台门控的 #[cfg] 变了）：
  // 一部分用例在本平台不编译、另一部分只在平台编译。这时直接给出可照做的结论，
  // 免得再猜一轮 —— 2026-09-16 引导 Windows 基线时就是这么来回跑了两轮 CI 的。
  if (missing.length > 0 && added.length > 0) {
    console.error("");
    console.error(
      `  ⇒ 若这是**平台差异**（而不是漏跑）：本平台基线 = 当前基线 ` +
        `去掉上面 ${missing.length} 条、加上上面 ${added.length} 条 ⇒ ` +
        `${baseline.length - missing.length + added.length} 条。`,
    );
  }

  if (ok) {
    console.log(
      `✓ Rust 测试清单：基线 ${baseline.length} 条全部在跑` +
        (added.length ? `（另有 ${added.length} 条新用例待纳入）` : ""),
    );
  }
  return ok;
}

// 自证夹具先跑：门控解析退化成"什么都认不出"时，下面的跨平台完整性会假装全绿。
function runSelfTestOrExit() {
  try {
    runSelfTest();
  } catch (e) {
    console.error(`✗ 门控扫描自证失败：${e.message}`);
    process.exit(1);
  }
}
if (selfTest) {
  runSelfTestOrExit();
  process.exit(0);
}
runSelfTestOrExit();

const results = [];
// 跨平台完整性这条**不需要 cargo**，所以放在最外面：任何 `--only` 子集、以及
// cargo 编不过的场合，它都照样睁着眼（放进 checkRust 里就会被"编译失败"提前挡掉）。
if (!syncBaselines) results.push(checkBaselinesAreComplete());
if (runFrontend) results.push(checkFrontend());
if (runRust) results.push(checkRust());

if (results.every(Boolean)) {
  console.log("\n测试清单守卫通过。");
  process.exit(0);
}
console.error("\n测试清单守卫失败：有测试静默消失了。");
process.exit(1);
