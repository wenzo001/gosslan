/**
 * 双实例 E2E 的「读应用日志」判据层 —— 唯一事实来源。
 *
 * 事实（`src-tauri/src/logging.rs:128` + `:296-324`，2026-09-26 逐行核对）：
 *   1. 日志按行**追加**写进 `logs/<stem>.log`，跨启动不清档；
 *   2. 每一次 append 前先 `metadata()` 量当前文件，一旦 `> MAX_LOG_FILE_BYTES`（512*1024 = 524288 B）
 *      就 `remove_file(<stem>.old.log)` + `rename(当前 → .old.log)` —— 旧档**被覆盖**，当前档从零开始。
 *   ⇒ 两个后果，都已实测：
 *      a) 任何一行都可能从 `.log` 整体消失、出现在 `.old.log` 里；
 *      b) 更早的 `.old.log` 内容会被**删掉**，所以「数它出现几次、和启动前的次数比」
 *         这种判据会在轮转瞬间**变小**而不是变大。
 *
 * 实测踩到两次，第二次是本轮自己抓出来的：
 *   ① 「等实例打出 boot 完成行」读 `.log` 最后 60 行 ⇒ 10 MB 轮重启时 boot 行刚写进去就随轮转
 *      被挪走 ⇒ 20s 超时 ⇒ 整轮红、fail-fast 连带跳掉后面 9 步。
 *      事后核对：当时 `gosslan-2.log` 共 21 行、boot 行 0 条；boot 行在 `.old.log` 的 4255/4260/4277 行。
 *   ② 只把读取改成「跨 `.log` + `.old.log`」并**不够**：把 `.log` 垫到 524250 B 再跑同一轮，
 *      boot 行落进 `.old.log`、同时那份 `.old.log` 覆盖了上一份 ⇒ 跨档计数从 6 掉到 4，
 *      「比基线大」永远不成立 ⇒ 同样 20s 超时（EXIT=1，实测复现）。
 *
 * 所以真正的修法是**让判据读的那份日志从本次启动起归 harness 所有**：
 *   `stashLogs` 在每次 launch 之前把 `.log` / `.old.log` **整份移进 run 目录**（移动，不删，证据还在），
 *   本轮启动写下的行必然在 `.log` 里；再配 `readLogTail` 的跨档读取兜住「同一次启动内又轮转」那种极端情况。
 *   `bootReady` 仍按「比启动前基线多」判，用来挡住任何残留旧行造成的假绿。
 */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

/** 应用侧的 boot 完成行（`src-tauri/src/lib.rs:252`）。改这行文案要同时改这里。 */
export const BOOT_LINE = "AppState::init 完成";

/** 当前日志文件对应的轮转旧档路径：`x.log` → `x.old.log`（与 logging.rs 的命名一致）。 */
export function rolledLog(file) {
  return file.replace(/\.log$/, ".old.log");
}

function readIfExists(file) {
  return fs.existsSync(file) ? fs.readFileSync(file, "utf8") : "";
}

/**
 * 读某个实例日志的尾部，**把轮转旧档也算进来**（旧档在前、当前档在后，保持时间顺序）。
 * 只解决「行被轮转藏起来」；判断「本次启动是否就绪」必须用 `bootReady` + `stashLogs`。
 */
export function readLogTail(file, n = 400) {
  const tail = (s) => s.split("\n").slice(-n).join("\n");
  const rolled = readIfExists(rolledLog(file));
  const cur = readIfExists(file);
  if (!rolled) return cur ? tail(cur) : "";
  if (!cur) return tail(rolled);
  return `${tail(rolled)}\n${tail(cur)}`;
}

/** 某实例日志（当前档 + 轮转旧档，按时间顺序）的全部行。需要逐行归类（而不是数个数）的判据用这份全量。 */
export function readLogLines(file) {
  return `${readIfExists(rolledLog(file))}\n${readIfExists(file)}`.split("\n");
}

/** 数一条 needle 在「当前 + 旧档」里一共出现几次。两份档之间必须补换行，否则边界两行会黏成一行。 */
export function countLog(file, needle) {
  return readLogLines(file).filter((l) => l.includes(needle)).length;
}

/**
 * 按「同一行里若干 key=value 字段」数行 —— 字段之间的其它内容和顺序都忽略。
 *
 * ⚠️ 为什么需要它（2026-11-18 的实测回归）：群聊轮 #103/#122 的判据把
 * `msg=<id> mentions=1` 当成**相邻子串**去数，而产品 2026-11-09 在两者之间插了
 * `kind=text`（`gossip.rs` 的「群消息@输入」行）⇒ 产品一个字没错、日志里
 * mentions/targets 三态全对，判据却**恒红 4 条**。
 * 产品的日志字段随时可能增删/重排，判据只该认自己真正关心的那几项。
 *
 * @param prefix 行内必含的前缀（用来定位是哪族日志），如 `群消息@输入 msg=<id>`
 * @param fields 必须**逐字相等**的 token 映射，如 `{ mentions: "1", targets: "none" }`
 */
export function countLogFields(file, prefix, fields) {
  const keys = Object.keys(fields);
  let n = 0;
  for (const line of readLogLines(file)) {
    if (!line.includes(prefix)) continue;
    const toks = new Map(
      Array.from(line.matchAll(/([a-z_]+)=(\S+)/g), (m) => [m[1], m[2]]),
    );
    if (keys.every((k) => toks.get(k) === fields[k])) n++;
  }
  return n;
}

/**
 * 把某实例现有的日志（含轮转旧档）**移动**到 run 目录留证，原位置清空。
 * 每次 launch 前调用一次 ⇒ 本轮启动写下的行必然在 `.log` 里，判据不再和轮转时间赛跑。
 * 是移动不是删除：文件内容逐字节进 `runDir`，事后照样能在报告目录里翻。
 */
/**
 * 跨盘安全搬文件（EXDEV 兜底）：rename 成功就完事；跨卷（appdata 在 C:、run 目录在 D:）
 * 时退化成 copy + unlink —— 语义仍等价于 rename（目标存在则覆盖）。
 * 2026-11-18 Windows 腿实测：裸 renameSync 在 C:→D: 一律 EXDEV ⇒ E2E 整层速败。
 */
/** 忙等一下（Stop-Process 后句柄释放的窗口期）。 */
function busyWait(ms = 200) {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

/**
 * 可重试的"占用类"错误码。
 *
 * ⚠️ Windows 上 `copyFileSync` 覆盖一个**被本进程/其他进程打开**的文件时，Node 有时把它
 * 报成 `UNKNOWN`（errno -4094），而不是 EBUSY/EPERM —— 2026-12-09 长跑第 43 轮就栽在这：
 * 测试全绿之后的"恢复用户原有实例库"在 `gosslan-1.db-shm` 上抛 UNKNOWN，整轮被记成失败。
 * 句柄释放窗口只有几秒，所以把它并进重试集；非占用类错误仍原样上抛。
 */
const RETRYABLE_CODES = new Set(["EBUSY", "EPERM", "EACCES", "UNKNOWN"]);
function isBusyLike(e) {
  return RETRYABLE_CODES.has(e?.code) || e?.errno === -4094;
}

/**
 * 对每个文件系统操作套占用重试；非占用类错误（含 EXDEV）原样上抛给调用方分流。
 * ⚠️ `fs.rmSync({force:true})` 的 force 只忽略 ENOENT，不忽略 EBUSY/EPERM ——
 *    所以 copy + unlink 这一步必须自己重试，否则跨盘兜底在占用窗口期照样整层速败。
 */
export function withBusyRetry(op, tries) {
  for (let i = 0; ; i++) {
    try { return op(); } catch (e) {
      if (isBusyLike(e) && i < tries) {
        busyWait(200 * (i + 1));
        continue;
      }
      throw e;
    }
  }
}

export function moveFile(src, dst, tries = 5) {
  for (let i = 0; ; i++) {
    try {
      fs.renameSync(src, dst);
      return;
    } catch (e) {
      if (e.code === "EXDEV") {
        // 跨卷：copy + unlink 三步都要走重试（目标写入、源删除都可能撞占用窗口）。
        // 中途失败清掉可能留下的半截目标文件（best-effort），不静默吞。
        try {
          withBusyRetry(() => fs.copyFileSync(src, dst), tries);
          withBusyRetry(() => fs.rmSync(src, { force: true }), tries);
        } catch (copyErr) {
          try { fs.rmSync(dst, { force: true }); } catch {}
          throw copyErr;
        }
        return;
      }
      // EBUSY/EPERM/UNKNOWN：句柄刚释放的窗口期（2026-11-19 实测 Stop-Process 后立刻搬必撞上；
      // 2026-12-09 实测 Windows 覆盖被打开的文件还可能报 UNKNOWN）
      if (isBusyLike(e) && i < tries) {
        busyWait();
        continue;
      }
      throw e;
    }
  }
}

export function stashLogs(file, runDir, tag) {
  fs.mkdirSync(runDir, { recursive: true });
  const moved = [];
  for (const f of [file, rolledLog(file)]) {
    if (!fs.existsSync(f)) continue;
    const to = path.join(runDir, `instance-${tag}.stashed-${path.basename(f)}`);
    moveFile(f, to);
    moved.push(to);
  }
  return moved;
}

/** 启动前取基线（配合 stashLogs 用：清档之后必然是 0）。 */
export const bootBaseline = (file, needle = BOOT_LINE) => countLog(file, needle);

/**
 * 「本次启动是否已经打出 boot 完成行」。
 * `baseline` 必须是**同一趟 launch 前**（且已 stashLogs）取到的次数，只有次数变大才算就绪。
 */
export function bootReady(file, baseline, needle = BOOT_LINE) {
  return countLog(file, needle) > baseline;
}

/** bootstrap 的独立现场文件路径：`x.log` → `x-crash.log`（与 logging.rs 的 crash_file_in 同名同目录）。 */
export function crashLogOf(file) {
  return file.replace(/\.log$/, "-crash.log");
}

/**
 * 本次进程（按 pid 归属）在 bootstrap 通道里已经走到的最后路标 —— 只用于等待时解释进度与超时归因。
 *
 * 为什么需要它：`BOOT_LINE` 在 `finish_boot` 里写，而它之前的 WebView2/主窗创建与
 * `AppState::init` 都在同一启动段内；负载高的机器上这段实测能到 28s / 43s（2026-12-21 本轮现场，
 * 见 `gosslan-N-crash.log` 的 `启动尝试`/`BOOT_WINDOW_BUILD_START`/`----- 启动`/`BOOT_WINDOW_READY`）。
 * bootstrap 通道从 `Logger::new` 之前就开始落盘（`<stem>-crash.log`），所以等待方能在超时信息里
 * 说清"卡在哪一步/是进程没了还是还在造窗口"，而不是只报一个超时。
 *
 * ⚠️ 这不是就绪判据：就绪仍只认 `bootReady`（`BOOT_LINE`）。这里只读来写诊断。
 */
export function bootPhase(file, pid = null) {
  const lines = readIfExists(crashLogOf(file)).split("\n");
  let start = -1;
  for (let i = lines.length - 1; i >= 0; i--) {
    if (!lines[i].includes("启动尝试")) continue;
    if (pid == null || lines[i].includes(`pid=${pid}`)) { start = i; break; }
  }
  if (start < 0) return "bootstrap 无本次启动尝试";
  let stage = "启动尝试已写（等事件循环）";
  let at = "";
  for (let i = start; i < lines.length; i++) {
    const l = lines[i];
    if (i > start && l.includes("启动尝试")) break; // 下一次启动的行不属于本 pid
    const stamp = /@(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)/.exec(l)?.[1]
      ?? /^----- 启动 (\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)/.exec(l)?.[1] ?? "";
    if (l.includes("BOOT_WINDOW_BUILD_START")) {
      stage = "BOOT_WINDOW_BUILD_START（事件循环已起，等主窗/WebView2）"; at = stamp;
    } else if (l.startsWith("----- 启动 ")) {
      stage = "Logger 已建立（AppState::init 进行中）"; at = stamp;
    } else if (l.includes("BOOT_WINDOW_READY")) {
      stage = "BOOT_WINDOW_READY（等 boot 完成行）"; at = stamp;
    }
  }
  return `${stage}${at ? ` @ ${at}` : ""}`;
}

/**
 * 本次 launch 之后，该实例在 bootstrap 通道里写下的所有 `启动尝试 pid=`（按出现顺序去重）。
 *
 * 为什么收尾要读它：应用自己重启（`restart::request_restart` / 看门狗强制 re-exec）会
 * spawn 一个新 pid 再退出旧 pid；harness `procs` 里那个 ChildProcess 随之失效，
 * `stopOne/stopAll` 只知道旧 pid ⇒ 真正在跑的新进程杀不到、下一次 launch 撞 `PORT_IN_USE`。
 * `baselineBytes` 是 launch 前 `crashLogOf(file)` 的字节数（文件不存在按 0）：
 * 只认这份基线之后的行，避免把上一轮/上一次启动的 pid 当成本次。
 */
export function bootLaunchPids(file, baselineBytes = 0) {
  let buf;
  try { buf = fs.readFileSync(crashLogOf(file)); } catch { return []; }
  const tail = buf.subarray(Math.max(0, Math.min(baselineBytes, buf.length))).toString("utf8");
  const pids = [];
  for (const m of tail.matchAll(/启动尝试[^\n]*?\bpid=(\d+)/g)) {
    const pid = Number(m[1]);
    if (!pids.includes(pid)) pids.push(pid);
  }
  return pids;
}

// ── 自证：判据本身必须能红，且反向不空转 ────────────────────────────
// 夹具全在临时目录里造，不碰任何真实 appdata。
const bootLine = () => `${BOOT_LINE}（设置/目录/局域网就绪）`;
const filler = (n) => Array.from({ length: n }, (_, i) => `[x] 2026-01-01 00:00:0${i % 9} info [discovery] diag/line ${i}`);

/** 造一份「当前档 / 轮转旧档」布局，返回当前档路径。 */
function layout(dir, { curBoot, oldBoot, curLines = 3, oldLines = 3 }) {
  fs.mkdirSync(dir, { recursive: true });
  const cur = path.join(dir, "gosslan-9.log");
  const old = rolledLog(cur);
  fs.writeFileSync(cur, [...(curBoot ? [bootLine()] : []), ...filler(curLines)].join("\n"));
  fs.writeFileSync(old, [...(oldBoot ? [bootLine()] : []), ...filler(oldLines)].join("\n"));
  return cur;
}

/** 模拟一次真实轮转：当前档整份变成新旧档（旧档被覆盖），当前档只剩轮转之后写的行。 */
function rotate(cur, afterLines) {
  const curText = fs.readFileSync(cur, "utf8");
  fs.writeFileSync(rolledLog(cur), curText);
  fs.writeFileSync(cur, filler(afterLines).join("\n"));
}

/**
 * 跑一轮自证，返回失败列表（空 = 绿）。
 * harness 每轮启动前都会先跑它：判据被改坏时以「判据坏了」退出，而不是让人去猜一个 20s 超时是谁的错。
 */
export function selfcheckLogtail(tmpRoot = path.join(os.tmpdir(), `gosslan-logtail-${Date.now()}`)) {
  const fails = [];
  const ok = (name, cond, expect, actual) => {
    if (!cond) fails.push(`${name} —— 期望 ${expect}，实际 ${actual}`);
  };
  try {
    fs.mkdirSync(tmpRoot, { recursive: true });

    // ① 钉住今天真实那条红：只看当前档最后 60 行时，boot 行一旦被轮转走就永远看不见。
    //    这条不是"新判据的要求"，是**夹具必须真的在复现 bug**，否则后面几条绿都算自欺。
    {
      const dir = path.join(tmpRoot, "a");
      const cur = layout(dir, { curBoot: false, oldBoot: true, oldLines: 0 });
      const oldWay = fs.readFileSync(cur, "utf8").split("\n").slice(-60).join("\n").includes(BOOT_LINE);
      ok("夹具①旧写法必须真的看不见 boot 行（否则夹具没在复现 bug）",
        oldWay === false, "false（看不见）", String(oldWay));
    }

    // ② 钉住第二次实测到的红：光靠"跨档数次数 + 比基线"仍会失败，因为轮转把上一份 .old.log 覆盖了
    //    ⇒ 计数会**变小**。这条存在，是为了禁止未来谁把 stashLogs 删掉却以为读取端已经够了。
    {
      const dir = path.join(tmpRoot, "b");
      const cur = layout(dir, { curBoot: true, oldBoot: true });
      const base = countLog(cur, BOOT_LINE); // 启动前：当前 1 + 旧档 1 = 2
      rotate(cur, 3);                        // 本次 boot 行写进当前档后立刻轮转
      ok("夹具②不 stash 只比基线时必须判不出就绪（实测过的第二种红）",
        bootReady(cur, base, BOOT_LINE) === false, "false（计数被覆盖掉了）",
        String(bootReady(cur, base, BOOT_LINE)));
    }

    // ③ 正解：同一格布局，先 stashLogs 把旧档移走 ⇒ 本次 boot 行只能在当前档 ⇒ 就绪判得出。
    {
      const dir = path.join(tmpRoot, "c");
      const run = path.join(dir, "run");
      const cur = layout(dir, { curBoot: true, oldBoot: true });
      const moved = stashLogs(cur, run, "B");
      ok("夹具③stash 必须把两份档都移走（原位置不留半成品）",
        moved.length === 2 && !fs.existsSync(cur) && !fs.existsSync(rolledLog(cur)),
        "2 份都移走", `${moved.length} 份`);
      // 读之前先确认拿到了两个路径：否则 stash 被改成空操作时这里会**抛异常**而不是报断言红。
      if (moved.length === 2) {
        ok("夹具③stash 必须逐字节保住证据",
          fs.readFileSync(moved[0], "utf8").includes(BOOT_LINE), "旧内容仍可查", "读不到");
      }
      ok("夹具③stash 后基线必须是 0", bootBaseline(cur, BOOT_LINE) === 0, "0", String(bootBaseline(cur, BOOT_LINE)));
      fs.appendFileSync(cur, `\n${bootLine()}\n`); // 本次启动真的打了 boot 行
      ok("夹具③stash 后本轮 boot 行必须判得出就绪", bootReady(cur, 0, BOOT_LINE), "true", "false");
    }

    // ④ 反空转：本轮还没启动（stash 之后当前档是空的）⇒ 不许假绿。
    {
      const dir = path.join(tmpRoot, "d");
      const cur = layout(dir, { curBoot: true, oldBoot: true });
      stashLogs(cur, path.join(dir, "run"), "A");
      ok("夹具④stash 后本轮没启动时必须不就绪", bootReady(cur, 0, BOOT_LINE) === false,
        "false", "true");
    }

    // ⑤ 反空转：完全没有 boot 行 ⇒ 不许就绪；同时读取端必须跨档（同一次启动内轮转也要看得见）。
    {
      const dir = path.join(tmpRoot, "e");
      const cur = layout(dir, { curBoot: false, oldBoot: false, oldLines: 5 });
      ok("夹具⑤完全没有 boot 行时必须不就绪", bootReady(cur, 0, BOOT_LINE) === false, "false", "true");
      layout(dir, { curBoot: true, oldBoot: false });
      rotate(cur, 2);
      ok("夹具⑤readLogTail 必须跨到轮转旧档", readLogTail(cur, 400).includes(BOOT_LINE), "true", "false");
      ok("夹具⑤跨档计数不许把边界两行黏成一行", countLog(cur, BOOT_LINE) === 1, "1",
        String(countLog(cur, BOOT_LINE)));
      fs.writeFileSync(rolledLog(cur), `${filler(2).join("\n")}\n`); // 旧档清干净，只测当前档这一行
      fs.writeFileSync(cur, `${bootLine()}${bootLine()}\n`); // 同一行里塞两条（无换行分隔）
      ok("夹具⑤同一行内的两条只能算一条（按行判，不按 substring 判）",
        countLog(cur, BOOT_LINE) === 1, "1", String(countLog(cur, BOOT_LINE)));
    }

    // ⑥ bootstrap 进度归因（只写诊断，不替代 bootReady）：按 pid 找本次启动段；
    //    跨过下一次 `启动尝试` 的行不能算到上一个 pid 头上；不存在的 pid 必须明说。
    {
      const dir = path.join(tmpRoot, "f");
      fs.mkdirSync(dir, { recursive: true });
      const cur = path.join(dir, "gosslan-1.log");
      fs.writeFileSync(cur, "");
      const crash = crashLogOf(cur);
      const seg = (pid, extra = []) => [
        `>>> 启动尝试：进程已起，logger 尚未建立（bootstrap 已绑定现场路径） pid=${pid}  @2026-01-01 00:00:01 版本 0`,
        ...extra,
      ].join("\n");
      fs.writeFileSync(crash, `${seg(111, [">>> >>> code=BOOT_WINDOW_BUILD_START 事件循环启动  @2026-01-01 00:00:01"])}\n`);
      ok("夹具⑥只到 BUILD_START 时必须说清在等主窗/WebView2",
        bootPhase(cur, 111).includes("BOOT_WINDOW_BUILD_START"), "包含 BOOT_WINDOW_BUILD_START", bootPhase(cur, 111));
      ok("夹具⑥bootstrap 行不是 boot 完成行（不能把诊断当就绪）",
        bootReady(cur, 0, BOOT_LINE) === false, "false", String(bootReady(cur, 0, BOOT_LINE)));
      fs.appendFileSync(crash, `${[
        "----- 启动 2026-01-01 00:00:20 版本 0 · windows-x86_64 · release · 设备 [dev:test] · 运行 aa",
        ">>> >>> code=BOOT_WINDOW_READY 主窗口与 WebView2 已创建  @2026-01-01 00:00:21 版本 0",
      ].join("\n")}\n`);
      ok("夹具⑥Logger/BOOT_WINDOW_READY 后进度必须前进到 READY",
        bootPhase(cur, 111).includes("BOOT_WINDOW_READY"), "包含 BOOT_WINDOW_READY", bootPhase(cur, 111));
      fs.appendFileSync(crash, `${seg(222, ["----- 启动 2026-01-01 00:00:30 版本 0 · 运行 bb"])}\n`);
      ok("夹具⑥下一次启动的行不许算到上一个 pid 头上",
        bootPhase(cur, 111).includes("BOOT_WINDOW_READY") && bootPhase(cur, 222).includes("Logger 已建立"),
        "111=READY / 222=Logger 已建立", `111=${bootPhase(cur, 111)} / 222=${bootPhase(cur, 222)}`);
      ok("夹具⑥未知 pid 必须明说没有本次启动尝试",
        bootPhase(cur, 333).includes("无本次启动尝试"), "无本次启动尝试", bootPhase(cur, 333));
    }

    // ⑦ 应用自重启（看门狗 re-exec）后的 pid 归属：launch 基线之前的不算，之后的按顺序全收。
    {
      const dir = path.join(tmpRoot, "g");
      fs.mkdirSync(dir, { recursive: true });
      const cur = path.join(dir, "gosslan-2.log");
      fs.writeFileSync(cur, "");
      const crash = crashLogOf(cur);
      const tryLine = (pid) => `>>> 启动尝试：进程已起，logger 尚未建立（bootstrap 已绑定现场路径） pid=${pid}  @2026-01-01 00:00:01 版本 0`;
      fs.writeFileSync(crash, `${[
        tryLine(111),
        "----- 启动 2026-01-01 00:00:20 版本 0 · windows-x86_64 · release",
      ].join("\n")}\n`);
      const base = fs.statSync(crash).size;
      fs.appendFileSync(crash, `${[
        tryLine(222),
        ">>> >>> code=RESTART_TIMEOUT 重启未在 3s 内完成（主线程可能卡住）⇒ 强制 re-exec",
        tryLine(333),
      ].join("\n")}\n`);
      ok("夹具⑦launch 基线之前的 pid 不算本次",
        JSON.stringify(bootLaunchPids(cur, base)) === JSON.stringify([222, 333]),
        "[222,333]", JSON.stringify(bootLaunchPids(cur, base)));
      ok("夹具⑦从文件头读时能看到全部启动 pid",
        JSON.stringify(bootLaunchPids(cur, 0)) === JSON.stringify([111, 222, 333]),
        "[111,222,333]", JSON.stringify(bootLaunchPids(cur, 0)));
      ok("夹具⑦没有 bootstrap 文件时返回空、不抛错",
        bootLaunchPids(path.join(dir, "nope.log"), 0).length === 0,
        "[]", JSON.stringify(bootLaunchPids(path.join(dir, "nope.log"), 0)));
    }
  } finally {
    fs.rmSync(tmpRoot, { recursive: true, force: true });
  }
  return fails;
}
