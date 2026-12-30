/**
 * IPC 事件契约守卫：**Rust 发的事件必须有人听，前端听的事件必须有人发**。
 *
 * ## 为什么需要它
 * 真实缺陷（用户实测）：在独立「设置」窗口里改语言/主题，主窗口**一点变化都没有** ——
 * 因为设置窗口与主窗口是两个 WebView、各有自己的 store，改完之后**没有任何事件通知对方**。
 * 同一类问题还有：`group-message-acked` 一直有 Rust 侧在发，前端却从没监听
 * （群消息气泡的"已送达"只能等别的刷新才更新）。
 *
 * 这类缺陷**编译通过、测试全绿、界面看着正常**，只有真的去点才发现 ——
 * 正是最该由机器盯住的一类。反向也要查：前端监听了一个永远不发的事件，
 * 说明某处功能被悄悄摘掉了（或事件名拼错）。
 *
 * 事件名可以是**字符串字面量**（`emit("x", …)`）或**常量**（`emit(MENU_SETTINGS, …)`），
 * 两种都要认 —— 只认字面量的话，菜单事件会被误判成"没人发"。
 */
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { readCommandsSrc, stripRustComments } from "../../scripts/rustSrc.ts";

const ROOT = join(import.meta.dirname, "..", "..");
const RUST_SRC = join(ROOT, "src-tauri", "src");
const API_FILE = join(ROOT, "src", "api", "index.ts");

/**
 * 已知的"故意不接"的事件：**每条都必须写清理由**，否则就是漏接。
 * 加新条目时请先问自己：真的不需要 UI 反应，还是只是还没接？
 */
const ALLOWED_EMIT_WITHOUT_LISTENER: Record<string, string> = {
  // 2026-11-03：中继文件收件回执**只做可观测**（用户口径：先不把"没回执"写成判据）。
  // 后端收到回执只记 `code=RELAY_FILE_RECEIPT` 日志 + 广播本事件；任务中心暂不接消费者。
  // 接上的那天必须同时删掉这条（见下方「例外清单不得包含已被监听的事件」）。
  "relay-file-receipt": "只做可观测：回执仅落日志，任务中心尚未接入消费者",
  // Block 1 Case B：身份锚无法比对（friends 行 ed25519/x25519 双 NULL）时，后端**同时**
  // 往对话里插一条可见的系统消息（"有一条消息未送达（对方身份未验证）…"，走
  // `message-received`）—— 用户看得到结论，不会静默丢。本事件只用于诊断聚合/将来做提示，
  // 现在没有第二份 UI 反应可接。
  "message-undelivered": "可见性由后端插入的系统消息承担（message-received）；事件仅作可观测",
};

/** 只发给特定窗口、由该窗口自己监听的事件不算漏接（这里是菜单事件，前端已监听）。 */
const IGNORED_PREFIXES = ["menu://"];


/** 从一份 Rust 源码里取出「后端真的在发」的事件名（纯函数 ⇒ 能被 fixtures 直接喂）。 */
function emittedNamesFrom(src: string, consts: Map<string, string>): Set<string> {
  const out = new Set<string>();
  // emit("name"            / emit(CONST
  for (const m of stripRustComments(src).matchAll(/\bemit\w*\(\s*(?:"([^"]+)"|([A-Z][A-Z0-9_]*))/g)) {
    const name = m[1] ?? consts.get(m[2] ?? "");
    if (name) out.add(name);
  }
  return out;
}

function collectRustFiles(dir: string, out: string[] = []): string[] {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) collectRustFiles(full, out);
    else if (entry.name.endsWith(".rs") && !isTestSourceFile(entry.name)) out.push(full);
  }
  return out;
}

/**
 * 测试分册不算「后端在发」。
 *
 * 判据是「每个 Rust 事件都有前端消费者」——只有生产码会发事件。而测试里常有
 * `assert!(!body.contains("emit("))` 这类**字符串断言**，正则从字符串里会截出假事件名
 * （2026-10-31 A10 加的那条就截出过 `'), '`，把整步前端测试判红）。
 */
function isTestSourceFile(name: string): boolean {
  return name === "lib_tests.rs" || name === "tests.rs" || name.endsWith("_tests.rs");
}

/** Rust 侧 `const NAME: &str = "value";` 的映射（事件名常用常量）。 */
function collectStringConsts(files: string[]): Map<string, string> {
  const map = new Map<string, string>();
  for (const f of files) {
    const src = stripRustComments(readFileSync(f, "utf8"));
    for (const m of src.matchAll(/const\s+([A-Z][A-Z0-9_]*)\s*:\s*&str\s*=\s*"([^"]+)"/g)) {
      map.set(m[1], m[2]);
    }
  }
  return map;
}

/** Rust 侧实际发出的事件名（`emit` / `emit_to`，字面量或常量）。 */
function rustEmittedEvents(): Set<string> {
  const files = collectRustFiles(RUST_SRC);
  const consts = collectStringConsts(files);
  const out = new Set<string>();
  for (const f of files) {
    for (const name of emittedNamesFrom(readFileSync(f, "utf8"), consts)) out.add(name);
  }
  return out;
}

/** 前端 `listen<…>("name", …)` 监听的事件名。 */
function frontendListenedEvents(): Set<string> {
  const src = readFileSync(API_FILE, "utf8");
  const out = new Set<string>();
  for (const m of src.matchAll(/listen(?:<[^>]*>)?\(\s*"([^"]+)"/g)) out.add(m[1]);
  return out;
}

/// 扫描器的"水分判据"：一份喂料同时含真发送与各种注释里的假形态，
/// 结果必须**只**有真的那几个 —— 单向断言（只查"注释不算"）会被"整段都被抹掉"
/// 这种过度剥离糊过去，所以正反两面都钉在这里。
test("事件扫描器不被注释骗，也不误伤代码（含串内 // 与生命周期、嵌套块注释）", () => {
  const sample = [
    'app.emit("real-line", &p); // 行尾注释里写 emit("phantom-trailing") 也不算',
    '// emit("phantom-line") —— 解释"为什么不能把那三个字符连左括号写全"的那条注释',
    '/// 文档里提 emit("phantom-doc") 一样不是发送',
    '/* emit("phantom-block") */',
    '/* 外层 /* 内层 emit("phantom-nested") */ 还在注释里 */',
    'let s = "字符串里的 // 不是注释"; app.emit("real-after-string", &p);',
    'let r = r#"原始串里的 // 和 " 都不算注释"#; app.emit("real-after-raw", &p);',
    // 原始串里引号数**为奇数**：不认识 `r#"` 的扫描器会从第一个 `"` 起两两配对配错相位，
    // 于是串里那个 `//` 落到"代码"里，把整行（含真 emit）当行注释吃掉 ⇒ **少报真事件**。
    // ⚠️ 这条的变异点在 `skipString` 里那一句 `const raw = /^r#*"/`，**不在**外层那段：
    // 外层 `/^r#*"/.test(...)` 与 `skipString` 内部的 raw 识别是**冗余的两处**，
    // 单独改坏外层那处它会被 `skipString` 的回落救回来（实测整组仍绿）——
    // 所以"改了外层会不会红"这种直觉在这里是错的，别拿它当护栏存在与否的证据。
    'let q = r#"引号 " 和斜杠 // 都在原始串里"#; app.emit("real-after-raw-odd-quote", &p);',
    "fn probe<'a>(x: &'a str) { app.emit(\"real-with-lifetime\", x) }",
  ].join("\n");
  const found = [...emittedNamesFrom(sample, new Map())].sort();
  assert.deepEqual(found, [
    "real-after-raw",
    "real-after-raw-odd-quote",
    "real-after-string",
    "real-line",
    "real-with-lifetime",
  ]);
  // ⚠️ 这条顺带钉住扫描器的**已知边界**：只认"事件名是第一个实参"的形态
  // （`emit("x")` / `emit_filter("x")`）。本仓 `emit_to` 用了 0 次 ⇒ 不为此扩正则。
  // 注意：**下面那条 `[]` 断言自己不会响**（它断言的就是"扫不到"）—— 会响的是紧随其后的绊线。
  assert.deepEqual([...emittedNamesFrom('app.emit_to(w, "not-scanned", p);', new Map())], []);
  // 绊线：把"边界只写在注释里"换成"边界会红"。哪天 Rust 侧真的开始用 emit_to(target, "x")，
  // 扫描器会**静默少报**事件 ⇒ 契约测试把真实事件当成"前端独有的监听"放过。
  // 这条断言存在的意义就是让那种改动必须显式处理（扩正则 + 同步改上面那条 `[]` 夹具）。
  const emitToSites = collectRustFiles(RUST_SRC).filter((f) =>
    /\bemit_to\s*\(/.test(stripRustComments(readFileSync(f, "utf8"))),
  );
  assert.deepEqual(
    emitToSites,
    [],
    "Rust 侧出现了 emit_to(...)：扫描器只认「事件名是第一个实参」，会静默少报。" +
      "要么扩 `emittedNamesFrom` 的正则并同步改上面那条 `[]` 夹具，要么改回 `emit`",
  );
  // 反向对照：样例里必须**仍然含有**假形态 —— 否则哪天有人把 `stripRustComments` 的调用删掉，
  // 这条测试也不会红（"证明有效的夹具退化成不证明"是本项目反复付过钱的形状）。
  const raw = [
    ...sample.matchAll(/\bemit\w*\(\s*(?:"([^"]+)"|([A-Z][A-Z0-9_]*))/g),
  ].map((m) => m[1]);
  assert.ok(
    raw.some((x) => x !== undefined && x.startsWith("phantom-")),
    "夹具失效：不剥注释时扫不到任何 phantom-* ⇒ 样例里的假形态该补回来了",
  );
});

test("事件扫描的扫描面只含生产码：测试分册里的 `contains(\"emit(\")` 不许被当成发送", () => {
  // 正向：这三类分册名必须被认成测试
  for (const n of ["lib_tests.rs", "tests.rs", "lib_friend_identity_tests.rs"]) {
    assert.equal(isTestSourceFile(n), true, `${n} 是测试分册，应当排除`);
  }
  // 反向：生产码不许被误排除（否则扫描面缩水、真正没人听的 emit 就漏了）
  for (const n of ["lib.rs", "transport.rs", "gossip.rs"]) {
    assert.equal(isTestSourceFile(n), false, `${n} 是生产码，不许排除`);
  }
  // 真实树：当前扫描面一个测试分册都不许有（2026-10-31 就是 `'), '` 从测试串里冒出来的）
  const scanned = collectRustFiles(RUST_SRC).map((f) => f.split("/").pop() ?? "");
  assert.deepEqual(
    scanned.filter((n) => isTestSourceFile(n)),
    [],
    "扫描面混进了测试分册：里面的 `contains(\"emit(\")` 会被正则截成假事件名",
  );
});

test("清空数据必须广播 data-cleared（否则主界面毫无反应）", () => {
  const source = readFileSync(join(RUST_SRC, "commands", "favorites.rs"), "utf8");
  assert.ok(
    source.includes("s.notify_data_cleared(Some(window.label()));"),
    "data-cleared 广播被摘掉：设置窗口清完数据后，主窗口不会刷新",
  );
});

test("每个 Rust 事件都必须有前端消费者，或写在例外清单里并说明理由", () => {
  const emitted = rustEmittedEvents();
  const listened = frontendListenedEvents();
  assert.ok(emitted.size > 10, `应该扫到后端事件，实际 ${emitted.size} 个`);

  const orphans = [...emitted].filter(
    (name) =>
      !listened.has(name) &&
      !IGNORED_PREFIXES.some((p) => name.startsWith(p)) &&
      !(name in ALLOWED_EMIT_WITHOUT_LISTENER),
  );
  assert.deepEqual(
    orphans,
    [],
    `以下事件后端在发、前端却没人听（界面不会更新）：${orphans.join(", ")}\n` +
      `要么接上消费者，要么加进 ALLOWED_EMIT_WITHOUT_LISTENER 并写清理由。`,
  );
});

test("前端监听的事件必须真的有人发（避免死监听/拼错事件名）", () => {
  const emitted = rustEmittedEvents();
  const listened = frontendListenedEvents();
  assert.ok(listened.size > 10, `应该扫到前端监听，实际 ${listened.size} 个`);

  const dead = [...listened].filter(
    (name) => !emitted.has(name) && !IGNORED_PREFIXES.some((p) => name.startsWith(p)),
  );
  assert.deepEqual(
    dead,
    [],
    `以下事件前端在听、后端却从来不发（多半是拼错或功能被摘掉了）：${dead.join(", ")}`,
  );
});

test("例外清单不得包含已被监听的事件（挂账说谎会让真漏接隐身）", () => {
  // 真实教训（2026-09-19 审计）：`file-failed`/`file-cancelled` 早就在 bindEvents 里
  // 接了，例外表却还挂着「待接」——白名单失修会让 review 的人对整张表失去信任，
  // 真漏接混在里面也查不出来。接上消费者的那一刻必须同时把条目删掉。
  const listened = frontendListenedEvents();
  const stale = Object.keys(ALLOWED_EMIT_WITHOUT_LISTENER).filter((name) => listened.has(name));
  assert.deepEqual(
    stale,
    [],
    `以下事件已在 bindEvents 监听，却仍挂在例外清单里：${stale.join(", ")} —— 请删掉条目`,
  );
});

test("设置变更必须带补丁 + 不回发给发起窗口（否则每窗口全量重拉 + 事件乒乓）", () => {
  const state = readFileSync(join(RUST_SRC, "state.rs"), "utf8");
  // ① 必须是"按窗口过滤"的发送：emit_filter 才能排除发起窗口
  assert.match(
    state,
    /emit_filter\(\s*EVENT_SETTINGS_CHANGED/,
    "settings-changed 必须用 emit_filter 发送（emit 是无差别广播，会把事件回发给发起窗口）",
  );
  assert.match(
    state,
    /event_target_label\(target\)\s*!=\s*origin/,
    "过滤条件必须是『目标窗口 ≠ 发起窗口』（否则发起窗口会被自己的旧快照回灌）",
  );
  // ② 载荷必须带"变了哪些键 + 那些键的新值"
  assert.match(state, /pub struct SettingsPatch/, "必须有带载荷的 SettingsPatch");
  assert.match(state, /pub changed: Vec<String>/, "载荷必须说明变了哪些键");
  assert.match(state, /pub settings: serde_json::Value/, "载荷必须带上新值（否则接收方还是要全量重拉）");
});

test("每个改设置的后端命令都必须传 origin（否则发起窗口收到自己的事件）", () => {
  const calls: string[] = [];
  for (const f of collectRustFiles(RUST_SRC)) {
    const src = readFileSync(f, "utf8");
    // 只认 `state.notify_settings_changed(...)` 这种真实调用（注释里的 `AppState::…` 不算）
    for (const m of src.matchAll(/state\.notify_settings_changed\(([^;]*?)\);/gs)) calls.push(m[1]);
  }
  assert.ok(calls.length >= 6, `应至少找到 6 个调用点，实际 ${calls.length} —— 解析器失效了？`);
  const bad = calls.filter((c) => !/Some\(/.test(c));
  assert.deepEqual(
    bad,
    [],
    `以下调用没传 origin（会把 settings-changed 回发给发起窗口）：${bad.join(" | ")}`,
  );
});

test("我的在线状态 = 任一通道在跑（两个都关才是离线，用户规则）", () => {
  const commands = readCommandsSrc();
  assert.match(
    commands,
    /let present = any_channel_running \|\| relay_connected/,
    "present 必须由『任一通道在跑，或中继链路已连通』算出（用 running 而不是 enabled —— 开关开了但起不来不该算在线；LAN 关闭时仅中继运行也要算在线）",
  );
  const state = readFileSync(join(RUST_SRC, "state.rs"), "utf8");
  assert.match(state, /pub present: bool/, "运行状态快照必须带 present");
  const profile = readFileSync(
    join(ROOT, "src", "components", "settings", "ProfileSection.vue"),
    "utf8",
  );
  assert.ok(profile.includes("app.present"), "设置里『我的状态』必须读 present（不是 online）");
  // 2026-11-06 改版：本人头像与在线点从 rail 移到主窗口标题栏（同一份状态只画一次）。
  // 判据跟着头像走，仍然只认 `app.present`（任一通道 running），不接受 `online`。
  const layout = readFileSync(join(ROOT, "src", "layouts", "ResponsiveLayout.vue"), "utf8");
  assert.ok(layout.includes("app.present"), "标题栏本人头像的状态点必须读 present");
  const rail = readFileSync(join(ROOT, "src", "components", "NavRail.vue"), "utf8");
  assert.doesNotMatch(rail, /<SelfAvatar\b/, "rail 不再重复渲染本人头像（同一身份只出现一次）");
  const net = readFileSync(
    join(ROOT, "src", "components", "settings", "NetworkSection.vue"),
    "utf8",
  );
  assert.ok(
    net.includes("app.online"),
    "局域网节点数那类 LAN 专属文案仍应读 online（它是『局域网在跑』，两件事不能混）",
  );
});

test("运行状态只能有一个快照 + 一个带载荷的事件（②）", () => {
  const state = readFileSync(join(RUST_SRC, "state.rs"), "utf8");
  assert.match(
    state,
    /emit_filter\(\s*EVENT_RUNTIME_CHANGED/,
    "runtime-changed 必须用 emit_filter 排除发起窗口（它从命令返回值里已经拿到了快照）",
  );
  assert.match(state, /pub struct RuntimeSnapshot/, "必须有唯一的运行状态快照结构");
  assert.match(
    state,
    /snapshot: RuntimeSnapshot/,
    "事件必须**带快照**：无载荷的话接收方只能再全量重拉一遍（就是『两份状态』的温床）",
  );
  const commands = readCommandsSrc();
  assert.ok(
    !commands.includes("pub async fn get_channel_status(") &&
      !commands.includes("pub fn get_network_status("),
    "半份状态的命令（get_channel_status / get_network_status）必须已删除",
  );
  assert.match(commands, /pub async fn build_runtime_snapshot\(/, "必须有唯一的采集点");
  const apiSrc = readFileSync(API_FILE, "utf8");
  // 只认"真的在 invoke 它们"（注释里提旧名字是为了说明为什么删，不算调用）
  assert.ok(
    !apiSrc.includes('"get_channel_status"') && !apiSrc.includes('"get_network_status"'),
    "前端不得再调那两个半份命令",
  );
  assert.match(
    apiSrc,
    /listen<RuntimeSnapshot>\("runtime-changed"/,
    "前端必须按快照载荷监听 runtime-changed",
  );
});

test("清空数据必须广播（回归：设置里清了聊天记录，主界面毫无反应）", () => {
  const src = readCommandsSrc();
  const at = src.indexOf("pub async fn clear_all_data");
  assert.ok(at > 0, "找不到 clear_all_data");
  assert.match(
    src.slice(at),
    /notify_data_cleared\(/,
    "clear_all_data 末尾必须广播 data-cleared（否则另一个窗口的主界面不会变）",
  );
  assert.ok(
    frontendListenedEvents().has("data-cleared"),
    "前端必须监听 data-cleared（主窗口据此重建会话/消息/申请列表）",
  );
});

test("普通清理不得删收藏，且确认界面必须把收藏列在『将保留』里（审计 A3）", () => {
  const src = readCommandsSrc();
  const at = src.indexOf("pub async fn clear_all_data");
  assert.ok(at > 0, "找不到 clear_all_data");
  // 函数体只取到下一条命令为止 —— 同一个文件里 `add_favorite` / `remove_favorite`
  // 合法地写着 favorites，切到文件末尾会让这条判据永远红或永远绿（取决于谁先命中）。
  const next = src.indexOf("#[tauri::command", at + 1);
  const body = stripRustComments(src.slice(at, next > at ? next : undefined));
  // 阳性对照：先证明这段切片里真的看得见清库清单，再谈"里面没有 favorites"。
  // 少了这一格，切片写错（空串）会让下面两条 doesNotMatch 全部白过。
  assert.match(body, /"messages"/, "切片没拿到 clear_all_data 的删表清单，判据在空转");
  assert.match(body, /"content_transfers"/, "切片在 content_transfers 之前就被截断了");
  assert.doesNotMatch(body, /"favorites"/, "普通清理的删表清单里不许出现 favorites 表");
  assert.doesNotMatch(body, /favorites_dir/, "普通清理不许再整份清掉收藏副本目录");
  // 界面口径必须一起改：确认框的"不受影响"那一栏要真的列出收藏（两种语言都要）
  const zh = readFileSync(join(ROOT, "src", "i18n", "locales", "zh-cn.ts"), "utf8");
  const en = readFileSync(join(ROOT, "src", "i18n", "locales", "en-us.ts"), "utf8");
  const panel = readFileSync(join(ROOT, "src", "components", "settings", "ResetSection.vue"), "utf8");
  assert.match(zh, /"settings\.cleanup\.kind\.chats\.keep"/, "zh-cn 少了聊天清理的『保留』说明");
  assert.match(en, /"settings\.cleanup\.kind\.chats\.keep"/, "en-us 少了聊天清理的『保留』说明");
  assert.match(
    panel,
    /cleanupText\("keep"\)/,
    "收藏没有渲染在确认框的『将保留』那一栏里（用户看不到，就等于没告知）",
  );
});

test("settingsDirty 那套回灌守卫不得复活（发起窗口已收不到自己的事件）", () => {
  const store = readFileSync(join(ROOT, "src", "stores", "useAppStore.ts"), "utf8");
  // 只认"真的用了"（赋值/调用），注释里提到名字不算 —— 说明为什么删掉的那段注释本身也有价值
  assert.ok(
    !/\bsettingsDirty\s*=/.test(store) && !store.includes("shouldResyncFromBackend"),
    "发起窗口不再收到自己的设置事件 ⇒ settingsDirty/shouldResyncFromBackend 应保持删除状态；" +
      "若确实要复活，必须先解释为什么 emit_filter 的排除不够用",
  );
});

test("设置变更事件两端都在（回归：改语言/主题后另一个窗口不刷新）", () => {
  const emitted = rustEmittedEvents();
  const listened = frontendListenedEvents();
  assert.ok(
    emitted.has("settings-changed"),
    "后端必须广播 settings-changed（否则设置窗口改完，主窗口不会变）",
  );
  assert.ok(listened.has("settings-changed"), "前端必须监听 settings-changed");
});

// ---------------- 0-A3：IPC 面的两条收口判据 ----------------

/** 递归收集前端源文件（.ts / .vue），跳过测试文件。 */
function frontendFiles(dir: string, out: string[] = []): string[] {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) frontendFiles(full, out);
    else if (/\.(ts|vue)$/.test(entry.name) && !/\.test\.ts$/.test(entry.name)) out.push(full);
  }
  return out;
}

/** 前端 `invoke("cmd"` 里出现过的命令名（覆盖带泛型与动态 `await import` 两种写法）。 */
function invokedCommands(): Set<string> {
  const out = new Set<string>();
  for (const f of frontendFiles(join(ROOT, "src"))) {
    const src = readFileSync(f, "utf8");
    for (const m of src.matchAll(/\binvoke(?:<[^()]*>)?\(\s*"([a-z_0-9]+)"/g)) out.add(m[1]);
  }
  return out;
}

/** `lib.rs` 的 `generate_handler![...]` 注册表（编译器实际暴露的命令面）。 */
function registeredCommands(): string[] {
  const src = readFileSync(join(RUST_SRC, "lib.rs"), "utf8");
  const marker = src.includes("app_invoke_handler![") ? "app_invoke_handler![" : "generate_handler![";
  const start = src.indexOf(marker);
  assert.ok(start > 0, "lib.rs 里找不到命令注册入口 —— 这条判据会空转");
  let depth = 0;
  let i = start + marker.length;
  for (; i < src.length; i++) {
    if (src[i] === "[") depth++;
    else if (src[i] === "]") {
      depth--;
      if (depth === 0) break;
    }
  }
  const block = src.slice(start, i);
  return [...block.matchAll(/\b(?:commands|startup_error)::([a-z0-9_]+)\s*,/g)].map((m) => m[1]);
}

/**
 * 注册了、但前端一次都不调的命令 —— **逐条写明理由**。
 *
 * **今天这张表是空的，而且必须一直是空的**：0-A3 曾挂过 5 条
 * （`recall_message` · `resend_message` · `cancel_send` · `send_group_poll` ·
 * `cast_group_poll_vote`），用户 2026-09-25 拍板删除 ⇒ 现在"注册但不接界面"零容忍，
 * 新增一条没接界面的命令直接红。
 *
 * 真要留一条隐形接口，就得在这里写清"为什么不能接界面"，并想清楚谁为它负责。
 */
const DEAD_COMMANDS: Record<string, string> = {
  // 5.15.44：`get_topology` 按负责人拍板删除（接线 or 删掉，选了删掉）⇒ 这张表回到空。
  // 群文件父记录一次性对账（2026-12）：**故意不接界面** —— 它改的是历史台账，
  // 必须先 dry-run 核命中数、确认后才执行，且回滚要人工传回同一份 id 清单。
  // 接进 UI 会把它变成"用户随手能按的数据修复"，这是运维动作不是产品功能；
  // 入口只经 IPC（`invoke`）由维护者显式调用，行为收敛在
  // `db::reconcile_stale_group_file_parents` 一个地方。
  reconcile_group_file_parents: "一次性维护入口：先 dry-run 再人工执行/回滚，不接界面",
  rollback_group_file_parents: "一次性维护入口：回滚上面那一次对账，不接界面",
};

test("IPC 只能从 src/api 门面走（回归：组件里裸 invoke，其中 6 条命令在 api 上根本没有包装）", () => {
  const gate = join(ROOT, "src", "api", "index.ts");
  const offenders: string[] = [];
  for (const f of frontendFiles(join(ROOT, "src"))) {
    if (f === gate) continue;
    const src = readFileSync(f, "utf8");
    // 静态 import 与动态 import 都算：`await import("@tauri-apps/api/core")` 同样绕过了门面
    if (src.includes("@tauri-apps/api/core")) offenders.push(f.replace(ROOT + "/", ""));
  }
  assert.deepEqual(
    offenders,
    [],
    `以下文件绕过了 src/api 门面直接 invoke（契约面只能从一个地方读）：${offenders.join(", ")}`,
  );
  // 反向自检：门面本身必须真的在用 invoke，否则这条判据会因为"门面也空了"而假绿
  assert.ok(readFileSync(gate, "utf8").includes("invoke<"), "api/index.ts 里没有任何 invoke ⇒ 判据空转");
});

test("注册表与前端调用面必须逐条对账（新增不接界面的命令要红）", () => {
  const registered = registeredCommands();
  const invoked = invokedCommands();
  assert.ok(registered.length > 100, `注册表只解析出 ${registered.length} 条 —— 解析器坏了，判据空转`);
  assert.ok(invoked.size > 100, `前端只扫出 ${invoked.size} 条调用 —— 扫描器坏了，判据空转`);

  const dead = registered.filter((n) => !invoked.has(n)).sort();
  const expected = Object.keys(DEAD_COMMANDS).sort();
  const newDead = dead.filter((n) => !expected.includes(n));
  const resurrected = expected.filter((n) => !dead.includes(n));
  assert.deepEqual(
    newDead,
    [],
    `新增了注册但前端从不调用的命令：${newDead.join(", ")} —— 要么接上界面，要么删掉；` +
      "确实要留成隐形接口才把它加进 DEAD_COMMANDS 并写清理由",
  );
  assert.deepEqual(
    resurrected,
    [],
    `DEAD_COMMANDS 里这些条目已经被调用了：${resurrected.join(", ")} —— 挂账过期会让真漏接隐身，请删条目`,
  );
  // 前端调用了一定要注册：漏注册是运行期才炸的错
  const unregistered = [...invoked].filter((n) => !registered.includes(n)).sort();
  assert.deepEqual(unregistered, [], `前端调用了但没注册的命令：${unregistered.join(", ")}`);
});

/**
 * `RuntimeDiag` 的字段面两侧必须逐字对得上（10-22 审计 R-30 那条"注释里写着逐字对应、
 * 却没有任何机器凭据"的补票）。
 *
 * 为什么这条值得有：Rust 侧 `#[serde(rename_all = "camelCase")]` 是唯一的重命名处，
 * TS 那份 interface 是手抄的。少一个字段 ⇒ 面板读到 `undefined`，`undefined / undefined`
 * 在界面上和"0 条积压"长得一样 —— 属于"量具说谎"那一族，靠类型检查抓不到（Rust 不看 TS）。
 */
function toCamelCase(name: string): string {
  return name.replace(/_([a-z0-9])/g, (_, c: string) => c.toUpperCase());
}

/** 从 Rust 源码里抠出一个 struct 的 `pub` 字段名（不做 AST：这个文件只需要"两边是不是同一批名字"）。 */
function rustPubFields(src: string, structName: string): string[] {
  const at = src.indexOf(`pub struct ${structName} {`);
  assert.ok(at >= 0, `Rust 里找不到 \`pub struct ${structName}\` ⇒ 它改名或挪走了，这条判据要跟着改`);
  const body = src.slice(at, src.indexOf("}", at));
  return [...body.matchAll(/^\s*pub\s+([a-z0-9_]+)\s*:/gm)].map((m) => m[1]);
}

/** 同样从 TS 里抠 interface 的键名。 */
function tsInterfaceKeys(src: string, iface: string): string[] {
  const at = src.indexOf(`export interface ${iface} {`);
  assert.ok(at >= 0, `TS 里找不到 \`export interface ${iface}\` ⇒ 同上`);
  const body = src.slice(at, src.indexOf("}", at));
  return [...body.matchAll(/^\s{2}([A-Za-z][A-Za-z0-9]*)\s*:/gm)].map((m) => m[1]);
}

test("RuntimeDiag：Rust 字段与 TS interface 必须逐字对应（camelCase 换算现算）", () => {
  assert.equal(toCamelCase("db_hold_note"), "dbHoldNote", "换算器自己的正控");
  assert.equal(toCamelCase("notify_waiters_max"), "notifyWaitersMax");

  const rust = rustPubFields(stripRustComments(readCommandsSrc()), "RuntimeDiag").map(toCamelCase).sort();
  const ts = tsInterfaceKeys(readFileSync(join(ROOT, "src", "types.ts"), "utf8"), "RuntimeDiag").sort();
  // 分母下限：任何一侧解析失败都会给出空数组，而"两边都空"是相等的 ⇒ 必须另钉一条下限。
  assert.ok(rust.length >= 10, `Rust 侧只解析到 ${rust.length} 个字段 ⇒ 解析器没吃到东西`);
  assert.deepEqual(ts, rust, `TS 的 RuntimeDiag 与 Rust 那份不一致（缺 ${rust.filter((f) => !ts.includes(f))} / 多 ${ts.filter((f) => !rust.includes(f))}）`);
});

/**
 * `BackgroundDiag`（安卓后台连接的前台服务读数，ADR-0022）同样两头手抄 ⇒ 同一条判据。
 *
 * 它不在 `commands.rs` 那份视图里（结构体住在 `android_background.rs`），所以单独一条；
 * 少一个字段 ⇒ 面板读到 `undefined`，而 `undefined` 在界面上和"服务没在跑"长得一样 ——
 * 那一行存在的全部意义就是把"没跑 / 没前台地位 / 桥没接上"分开，被一个 undefined 抹平最坏。
 */
test("BackgroundDiag：Rust 字段与 TS interface 必须逐字对应", () => {
  const rustSrc = readFileSync(join(ROOT, "src-tauri", "src", "android_background.rs"), "utf8");
  const rust = rustPubFields(stripRustComments(rustSrc), "BackgroundDiag").map(toCamelCase).sort();
  const ts = tsInterfaceKeys(readFileSync(join(ROOT, "src", "types.ts"), "utf8"), "BackgroundDiag").sort();
  assert.deepEqual(rust, ["lastError", "ready", "running", "types"], `Rust 侧解析异常：${rust}`);
  assert.deepEqual(ts, rust, `TS 的 BackgroundDiag 与 Rust 那份不一致（缺 ${rust.filter((f) => !ts.includes(f))} / 多 ${ts.filter((f) => !rust.includes(f))}）`);
});

/**
 * `message-status-changed` 的载荷形状（审计第 4 项）：必须是 `MessageStatusChanged`
 * 结构体（`{msg_id, status}`），不许退回裸 msg_id 字符串。
 *
 * 为什么值得单独钉：前端按 `e.payload.msg_id` 解包。退回裸字符串时**编译不报、
 * 事件名契约（上面那两条）也不报** —— `undefined` 静默传进 store，全缓存补丁
 * 变成"什么都没改"，症状正是这一格修前的样子（后台会话状态永不更新）。
 */
function statusChangedPayloads(src: string): string[] {
  const out: string[] = [];
  const stripped = stripRustComments(src);
  for (const m of stripped.matchAll(/\bemit\w*\(\s*"message-status-changed"/g)) {
    // 载荷窗口：事件名之后到语句末尾的分号。结构体字面量里没有分号，
    // 取到下一个 `;` 足够覆盖本仓全部写法（含跨行的结构体载荷）。
    const rest = stripped.slice((m.index ?? 0) + m[0].length);
    const end = rest.indexOf(";");
    out.push(rest.slice(0, end < 0 ? rest.length : end));
  }
  return out;
}

test("message-status-changed 的载荷必须是 MessageStatusChanged 结构（审计第 4 项）", () => {
  // 夹具：新形状认得；旧形状（裸字符串）必须被报出来。
  const modern = [
    "let _ = app.emit(",
    '    "message-status-changed",',
    "    &crate::state::MessageStatusChanged { msg_id: msg_id.clone(), status: None },",
    ");",
  ].join("\n");
  const legacy = 'let _ = app.emit("message-status-changed", &msg_id);';
  const violations = (s: string) => statusChangedPayloads(s).filter((p) => !p.includes("MessageStatusChanged"));
  assert.deepEqual(violations(modern), [], "新形状不该被报");
  assert.equal(violations(legacy).length, 1, "旧形状（裸字符串）必须被报 ⇒ 否则这条判据量不到回归");

  // 真实树：所有 emit 点都走结构体载荷。
  const bad: string[] = [];
  let sites = 0;
  for (const f of collectRustFiles(RUST_SRC)) {
    for (const p of statusChangedPayloads(readFileSync(f, "utf8"))) {
      sites += 1;
      if (!p.includes("MessageStatusChanged")) bad.push(f);
    }
  }
  assert.ok(sites >= 10, `应扫到全部 emit 点（取消/补发/删好友/文件/群文件），实际 ${sites} 个 ⇒ 解析器失效了？`);
  assert.deepEqual(bad, [], "有 emit 点退回了非结构体载荷：前端按 {msg_id, status} 解包会静默拿到 undefined");
});

/**
 * `message-failed` 的载荷形状（5.16.91）：必须是 `MessageFailedInfo` 结构体
 * （`{msg_id, fail_code}`），不许退回裸 msg_id 字符串。
 *
 * 为什么值得单独钉：前端按 `e.payload.msg_id` / `e.payload.fail_code` 解包。退回裸字符串时
 * **编译不报、事件名契约也不报** —— `undefined` 静默传进 store，`markFailureInCache`
 * 变成"什么都没改"（气泡永远停在"发送中"）；`fail_code` 缺失则让原因退回一句没有信息量
 * 的空话，而库里明明存着码。与 `message-status-changed` 同型（审计第 4 项那一族）。
 */
function failedPayloads(src: string): string[] {
  const out: string[] = [];
  const stripped = stripRustComments(src);
  for (const m of stripped.matchAll(/\bemit\w*\(\s*"message-failed"/g)) {
    const rest = stripped.slice((m.index ?? 0) + m[0].length);
    const end = rest.indexOf(";");
    out.push(rest.slice(0, end < 0 ? rest.length : end));
  }
  return out;
}

test("message-failed 的载荷必须是 MessageFailedInfo 结构（5.16.91）", () => {
  // 夹具：新形状认得；旧形状（裸字符串）必须被报出来。
  const modern = [
    "let _ = state.app.emit(",
    '    "message-failed",',
    "    &MessageFailedInfo { msg_id: msg_id.clone(), fail_code: code },",
    ");",
  ].join("\n");
  const legacy = 'let _ = state.app.emit("message-failed", &msg_id);';
  const violations = (s: string) => failedPayloads(s).filter((p) => !p.includes("MessageFailedInfo"));
  assert.deepEqual(violations(modern), [], "新形状不该被报");
  assert.equal(violations(legacy).length, 1, "旧形状（裸字符串）必须被报 ⇒ 否则这条判据量不到回归");

  // 真实树：所有 emit 点都走结构体载荷。
  const bad: string[] = [];
  let sites = 0;
  for (const f of collectRustFiles(RUST_SRC)) {
    for (const p of failedPayloads(readFileSync(f, "utf8"))) {
      sites += 1;
      if (!p.includes("MessageFailedInfo")) bad.push(f);
    }
  }
  // 5.16.92：从 2 处涨到 5 处 —— 清扫器两处（单聊 + 群）之外，能力协商判死也有三处
  // （`send_message`、`resend_message`、`flush_outbox`）。这五处都必须带结构体载荷，
  // 否则前端按 `{msg_id, fail_code}` 解包会静默拿到 undefined。
  assert.equal(
    sites,
    5,
    `message-failed 应恰好 5 处（清扫器两处 + 能力判死三处），实际 ${sites} 个 ⇒ 解析器失效了？`,
  );
  assert.deepEqual(bad, [], "有 emit 点退回了非结构体载荷：前端按 {msg_id, fail_code} 解包会静默拿到 undefined");

  // 前端一侧：接口形状与载荷逐字对应（少一个字段 ⇒ 气泡原因恒为空）。
  const api = readFileSync(API_FILE, "utf8");
  assert.ok(
    api.includes('listen<MessageFailedInfo>("message-failed"'),
    "前端必须按 MessageFailedInfo 解包（退回 listen<string> 会静默拿到 undefined）",
  );
  const types = readFileSync(join(ROOT, "src", "types.ts"), "utf8");
  assert.ok(
    /export interface MessageFailedInfo \{\s*msg_id: string;\s*fail_code: string;\s*\}/.test(types),
    "TS 的 MessageFailedInfo 必须与 Rust 载荷逐字同形（{msg_id, fail_code}）",
  );
});
